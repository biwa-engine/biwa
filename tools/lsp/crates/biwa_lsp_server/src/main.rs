mod semantic_tokens;

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

use biwa_lsp_highlight::{HighlightToken, TokenType, highlight};
use semantic_tokens::{
    TOKEN_TYPES_LEGEND, build_line_index, encode_semantic_tokens, offset_to_line_col,
};

struct Backend {
    client: Client,
    // ファイル URI → テキスト内容 (改行は `\n` に正規化済み。`normalize_document_text` 参照)
    documents: Arc<RwLock<HashMap<Url, String>>>,
    // ファイル URI → 直近の名前解決結果 (publish_diagnostics で更新し、
    // semantic_tokens_full が読み直す。パッケージ全体のロード・解決は
    // 決して安くないので、リクエストのたびに 2 回走らせない)。
    resolutions: Arc<RwLock<HashMap<Url, biwa_lsp_resolve::DocumentResolution>>>,
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, _params: InitializeParams) -> Result<InitializeResult> {
        Ok(InitializeResult {
            server_info: Some(ServerInfo {
                name: "biwa-lsp".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
            capabilities: ServerCapabilities {
                // テキスト変更をフルで受け取る
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: SemanticTokensLegend {
                                token_types: TOKEN_TYPES_LEGEND
                                    .iter()
                                    .map(|s| SemanticTokenType::new(s))
                                    .collect(),
                                token_modifiers: vec![],
                            },
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            range: None,
                            work_done_progress_options: Default::default(),
                        },
                    ),
                ),
                // 整形は biwafmt。設定はエディタのタブ幅ではなく `biwa-package.json` の `"format"` を見る。
                document_formatting_provider: Some(OneOf::Left(true)),
                ..Default::default()
            },
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        // 「今動いているバイナリはどれか」をすぐ確認できるように、実行ファイルの
        // パスと更新時刻を出す (再ビルド後に古いバイナリを掴んでいないかの確認用)。
        let exe_info = std::env::current_exe()
            .ok()
            .map(|p| {
                let modified = std::fs::metadata(&p)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .map(|t| format!("{t:?}"))
                    .unwrap_or_else(|| "unknown".to_string());
                format!("{} (modified: {modified})", p.display())
            })
            .unwrap_or_else(|| "unknown".to_string());

        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "biwa-lsp v{} initialized, binary: {exe_info}",
                    env!("CARGO_PKG_VERSION")
                ),
            )
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let text = normalize_document_text(params.text_document.text);
        self.documents
            .write()
            .await
            .insert(uri.clone(), text.clone());
        self.publish_diagnostics(&uri, &text).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        // FULL sync なので常に最後の change がドキュメント全体
        if let Some(change) = params.content_changes.into_iter().last() {
            let text = normalize_document_text(change.text);
            self.documents
                .write()
                .await
                .insert(uri.clone(), text.clone());
            self.publish_diagnostics(&uri, &text).await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.documents
            .write()
            .await
            .remove(&params.text_document.uri);
        self.resolutions
            .write()
            .await
            .remove(&params.text_document.uri);
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = &params.text_document.uri;
        let docs = self.documents.read().await;
        let Some(src) = docs.get(uri) else {
            self.client
                .log_message(
                    MessageType::WARNING,
                    format!("semanticTokens/full: {uri} is not an open document (no cached text)"),
                )
                .await;
            return Ok(None);
        };

        let mut highlight_tokens = highlight(src);
        if let Some(resolution) = self.resolutions.read().await.get(uri) {
            apply_resolved_classifications(&mut highlight_tokens, &resolution.classifications);
        }
        let data = encode_semantic_tokens(src, &highlight_tokens);
        self.client
            .log_message(
                MessageType::LOG,
                format!(
                    "semanticTokens/full: {uri} -> {} highlight tokens, {} encoded",
                    highlight_tokens.len(),
                    data.len()
                ),
            )
            .await;

        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        let uri = &params.text_document.uri;
        let docs = self.documents.read().await;
        let Some(src) = docs.get(uri) else {
            return Ok(None);
        };
        let settings = match uri.to_file_path() {
            Ok(path) => match biwafmt::settings_for(&path) {
                Ok(s) => s,
                Err(e) => {
                    self.client
                        .log_message(MessageType::WARNING, format!("formatting: {e}"))
                        .await;
                    return Ok(None);
                }
            },
            Err(()) => biwafmt::Settings::default(),
        };
        match biwafmt::format_source(src, &settings) {
            Ok(out) if out == *src => Ok(Some(vec![])),
            Ok(out) => Ok(Some(vec![TextEdit {
                range: Range {
                    start: Position::new(0, 0),
                    end: end_position(src),
                },
                new_text: out,
            }])),
            Err(e) => {
                // 構文エラーのあるファイルは整形しない (診断は別に出ている)。
                self.client
                    .log_message(
                        MessageType::INFO,
                        format!("formatting skipped for {uri}: {e}"),
                    )
                    .await;
                Ok(None)
            }
        }
    }
}

/// テキストの末尾の位置 (LSP の行と UTF-16 の桁)。
fn end_position(src: &str) -> Position {
    let line = src.matches('\n').count();
    let last = src.rsplit('\n').next().unwrap_or("");
    Position::new(line as u32, last.encode_utf16().count() as u32)
}

impl Backend {
    /// パースエラーと名前解決エラーを合わせて Diagnostics として publish する。
    async fn publish_diagnostics(&self, uri: &Url, src: &str) {
        let parse_result = biwa_lsp_highlight::parse_for_diagnostics(src);
        let line_starts = build_line_index(src);
        let mut diagnostics: Vec<Diagnostic> = parse_result
            .errors
            .iter()
            .map(|e| to_lsp_diagnostic(&line_starts, src, e.start, e.end, &e.message))
            .collect();

        // 名前解決はパッケージ全体を読み直す重い処理で、`biwa-package.json` が
        // 見つからない場合など走らせようがないこともある。そうした場合は
        // 構文だけの診断・ハイライトに静かにフォールバックする。
        match uri.to_file_path() {
            Ok(path) => {
                match biwa_lsp_resolve::resolve_document(&path, src) {
                    Ok(resolution) => {
                        diagnostics.extend(resolution.diagnostics.iter().map(|d| {
                            to_lsp_diagnostic(&line_starts, src, d.start, d.end, &d.message)
                        }));
                        self.resolutions
                            .write()
                            .await
                            .insert(uri.clone(), resolution);
                    }
                    Err(reason) => {
                        self.resolutions.write().await.remove(uri);
                        self.client
                            .log_message(
                                MessageType::INFO,
                                format!("name resolution skipped for {uri}: {reason}"),
                            )
                            .await;
                    }
                }
            }
            Err(()) => {
                self.resolutions.write().await.remove(uri);
            }
        }

        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "publishDiagnostics: {uri} -> {} error(s)",
                    diagnostics.len()
                ),
            )
            .await;

        self.client
            .publish_diagnostics(uri.clone(), diagnostics, None)
            .await;
    }
}

/// エディタから届いたテキストの改行を `\n` に揃える。
///
/// LSP の仕様では `\r\n`・`\r`・`\n` のどれも行の区切りで、
/// 実コンパイラもソースを読み込んだ直後に同じ規則で正規化する
/// (`biwac_base::normalize_newlines`)。以降の字句解析・名前解決・
/// 位置の変換はすべて正規化後のテキストに対して行う。
///
/// 正規化しても (行, UTF-16 の桁) は変わらない (行末の `\r` が消えるか、
/// `\r` が同じ幅の `\n` になるだけ) ので、正規化後のテキストで計算した
/// LSP の位置はエディタ上の元のテキストの位置としてそのまま正しい。
/// 逆に、正規化後のバイトオフセットを元のテキストに当てはめてはいけない。
///
/// 今は FULL sync なので、届いたテキスト全体をここで正規化すれば足りる。
/// incremental sync にするなら、届く範囲 (Range) は元のテキストの
/// (行, 桁) なので、正規化後のテキストにそのまま当てはめてよいが、
/// 差し替える文字列も正規化し、`\r` + `\n` が境目で
/// 1 つの改行にくっつく場合を扱う必要がある。
fn normalize_document_text(text: String) -> String {
    biwac_base::normalize_newlines(text)
}

fn to_lsp_diagnostic(
    line_starts: &[usize],
    src: &str,
    start: usize,
    end: usize,
    message: &str,
) -> Diagnostic {
    let (start_line, start_col) = offset_to_line_col(line_starts, src, start);
    let (end_line, end_col) = offset_to_line_col(line_starts, src, end);
    Diagnostic {
        range: Range {
            start: Position::new(start_line, start_col),
            end: Position::new(end_line, end_col),
        },
        severity: Some(DiagnosticSeverity::ERROR),
        message: message.to_string(),
        source: Some("biwa-lsp".to_string()),
        ..Default::default()
    }
}

/// 名前解決による識別子の分類で、構文だけで決めた token_type を上書きする。
/// span が完全一致するものだけを対象にする
/// (`biwa_lsp_resolve::Classification` は識別子 1 つぶんの span しか出さない)。
fn apply_resolved_classifications(
    tokens: &mut [HighlightToken],
    classifications: &[biwa_lsp_resolve::Classification],
) {
    use std::collections::HashMap;

    let overrides: HashMap<(usize, usize), TokenType> = classifications
        .iter()
        .map(|c| ((c.start, c.end), resolved_kind_to_token_type(c.kind)))
        .collect();

    for tok in tokens.iter_mut() {
        if let Some(tt) = overrides.get(&(tok.start, tok.end)) {
            tok.token_type = *tt;
        }
    }
}

fn resolved_kind_to_token_type(kind: biwa_lsp_resolve::ResolvedKind) -> TokenType {
    match kind {
        biwa_lsp_resolve::ResolvedKind::Function => TokenType::Function,
        biwa_lsp_resolve::ResolvedKind::Method => TokenType::Method,
        biwa_lsp_resolve::ResolvedKind::Parameter => TokenType::Parameter,
        biwa_lsp_resolve::ResolvedKind::Type => TokenType::Type,
        biwa_lsp_resolve::ResolvedKind::Interface => TokenType::Interface,
        biwa_lsp_resolve::ResolvedKind::Namespace => TokenType::Namespace,
    }
}

/// `biwa-lsp --check <file>...`: エディタを通さずに、各ファイルの診断 (構文と名前解決・型) を出す。
/// 診断が 1 つでもあれば終了コード 1。
fn check(paths: &[String]) -> std::process::ExitCode {
    let mut total = 0;
    for path in paths {
        let src = match std::fs::read_to_string(path) {
            Ok(src) => biwac_base::normalize_newlines(src),
            Err(e) => {
                eprintln!("{path}: {e}");
                total += 1;
                continue;
            }
        };
        let line_starts = build_line_index(&src);
        let mut found: Vec<(usize, usize, String)> =
            biwa_lsp_highlight::parse_for_diagnostics(&src)
                .errors
                .iter()
                .map(|e| (e.start, e.end, e.message.clone()))
                .collect();
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        match biwa_lsp_resolve::resolve_document(&abs, &src) {
            Ok(resolution) => found.extend(
                resolution
                    .diagnostics
                    .iter()
                    .map(|d| (d.start, d.end, d.message.clone())),
            ),
            Err(reason) => println!("{path}: name resolution skipped: {reason}"),
        }
        for (start, end, message) in &found {
            let d = to_lsp_diagnostic(&line_starts, &src, *start, *end, message);
            println!(
                "{path}:{}:{}: {}",
                d.range.start.line + 1,
                d.range.start.character + 1,
                d.message
            );
        }
        total += found.len();
    }
    if total == 0 {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        return check(&args[1..]);
    }
    serve();
    std::process::ExitCode::SUCCESS
}

#[tokio::main]
async fn serve() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(|client| Backend {
        client,
        documents: Arc::new(RwLock::new(HashMap::new())),
        resolutions: Arc::new(RwLock::new(HashMap::new())),
    });

    Server::new(stdin, stdout, socket).serve(service).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 構文エラーの診断の位置が、改行コードによらず同じになること。
    #[test]
    fn diagnostics_do_not_depend_on_line_endings() {
        // 3 行目の `let = ;` が構文エラー。
        let lf = "fn f() {\n  let a = 1;\n  let = ;\n}\n";

        let ranges = |raw: &str| {
            let src = normalize_document_text(raw.to_string());
            let line_starts = build_line_index(&src);
            let errors = biwa_lsp_highlight::parse_for_diagnostics(&src).errors;
            errors
                .iter()
                .map(|e| to_lsp_diagnostic(&line_starts, &src, e.start, e.end, &e.message).range)
                .collect::<Vec<_>>()
        };

        let expected = ranges(lf);
        assert!(!expected.is_empty(), "the fixture must have a syntax error");
        // エラー回復で後続の行 (行末・末尾) にも診断が出る。最初のものは 3 行目。
        assert_eq!(expected[0].start.line, 2, "{expected:?}");
        assert_eq!(expected, ranges(&lf.replace('\n', "\r\n")), "CRLF");
        assert_eq!(expected, ranges(&lf.replace('\n', "\r")), "CR");
    }
}
