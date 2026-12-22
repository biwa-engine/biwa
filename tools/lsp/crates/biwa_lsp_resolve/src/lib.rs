//! `biwac_name_resolver` / `biwac_type_inferrer` を編集中のバッファに対して
//! 走らせるための土台。
//!
//! ディスク上のパッケージ全体を [`biwac_package_loader::Pkg`] でロードし、
//! 開いているファイルに対応するモジュールだけをエディタ上の生きた内容
//! (`biwa_lsp_lower` で lower した [`biwac_ast::ModAst`]) に差し替えてから、
//! `biwac_name_resolver::NameResolver` に通す。名前解決が成功したら、
//! その `Hir` をそのまま `biwac_type_inferrer::TyCtx` に渡して型推論も行う
//! (依存パッケージのメタデータは名前解決のために既に読み込み済みなので、
//! ほぼ結線するだけでよい — `biwac_driver` の
//! `load_analyze_and_codegen_single_package` と同じ配線)。
//!
//! ロードには [`package::LspSourceParser`] (biwa-lsp 自身の lossless /
//! エラー耐性パーサ) を `biwac_package_loader::SourceParser` として差し込む。
//! 実コンパイラの `biwac_lexer`/`biwac_parser` は構文エラーで即失敗するため、
//! それをそのまま使うとパッケージ内のどこか 1 箇所の構文エラーだけで
//! 名前解決そのものが始まらなくなる。`LspSourceParser` は常に salvage された
//! `ModAst` を返すので、開いていないファイルに構文エラーがあっても
//! パッケージ全体のロード・名前解決は続けられる。
//!
//! 名前解決はパッケージ単位でしか行えない (`biwac_name_resolver` のコメント参照)
//! ため、この関数はディスク上の他ファイルもまとめて読み直す。
//! エディタで開いているが保存していない他ファイルの変更は反映されない。

mod classify;
mod diagnostics;
mod package;
mod type_diagnostics;

pub use classify::{Classification, ResolvedKind};
pub use diagnostics::Diagnostic;

use std::path::Path;
use std::sync::Arc;

pub struct DocumentResolution {
    pub diagnostics: Vec<Diagnostic>,
    pub classifications: Vec<Classification>,
}

/// `doc_path` にあるファイルを名前解決する。
///
/// `doc_src` は改行を `\n` に揃えたもの ([`biwac_base::normalize_newlines`]) でなければならない。
/// ディスクから読む他のモジュールも `biwac_package_loader` が同じく正規化する。
/// 返す診断・分類のオフセットは正規化後の `doc_src` に対するものなので、
/// LSP の位置へは正規化後の `doc_src` で直すこと。
///
/// # 既知の制約
/// - `doc_path` の祖先ディレクトリに `biwa-package.json` が見つからなければ
///   `Err` になる (パッケージの外で単体のファイルとして開いている場合)。
/// - 依存パッケージは `<pkg_root>/.biwa_build/deps/<name>/.biwa_build/wasm/`
///   に事前にビルド済みでなければならない。
/// - 直接依存だけを見る (推移的依存の閉包は辿らない)。
///
/// 名前解決・型推論はコンパイラの実装をそのまま呼ぶ。編集中の壊れた入力ではコンパイラが想定しない形の
/// AST が渡りうるので、そこでの panic はここで受け止めて `Err` にする (サーバごと落とさない)。
pub fn resolve_document(doc_path: &Path, doc_src: &str) -> Result<DocumentResolution, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        resolve_document_inner(doc_path, doc_src)
    }))
    .unwrap_or_else(|panic| {
        let reason = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic");
        Err(format!("the analysis panicked: {reason}"))
    })
}

fn resolve_document_inner(doc_path: &Path, doc_src: &str) -> Result<DocumentResolution, String> {
    let pkg_root = package::find_package_root(doc_path).ok_or_else(|| {
        format!(
            "no {} found above {}",
            biwac_base::METADATA_FILE_NAME,
            doc_path.display()
        )
    })?;

    let mut interner = biwac_base::IdentInterner::default();
    let mut srcs = biwac_base::SourceHolder::default();

    let metadata = biwac_metadata_loader::try_load_package_metadata(pkg_root.clone())
        .map_err(|e| format!("failed to load {}: {e:?}", biwac_base::METADATA_FILE_NAME))?;

    let external_packages = package::load_external_packages(&pkg_root, &metadata, &mut interner)?;

    // `LspSourceParser` (biwa-lsp 自身の lossless / エラー耐性パーサ) を使う。
    // 実コンパイラの `biwac_lexer`/`biwac_parser` (既定の `BiwacSourceParser`)
    // だと構文エラーのあるファイルが 1 つでもあるとパッケージ全体のロードが
    // 失敗し、名前解決そのものが始まらなくなってしまう。
    // モジュール木の形の誤り (宣言されていないファイルなど) では止めず、
    // 読めた分で解析を続ける (`try_load_tolerant`)。誤りは開いているファイルの
    // 診断として出す (`loader_diagnostics`)。
    let (mut pkg, load_errors) = biwac_package_loader::Pkg::try_load_tolerant::<
        package::LspSourceParser,
    >(&metadata, &mut interner, &mut srcs, pkg_root.clone())
    .map_err(|e| format!("failed to load package sources: {:?}", e.errs))?;

    let target_modpath = package::doc_modpath(&pkg_root, doc_path).ok_or_else(|| {
        format!(
            "{} is not under {}/src",
            doc_path.display(),
            pkg_root.display()
        )
    })?;

    // `[[serialize]]` の impl を生成するときの std へのパスの頭 (`biwac_package_loader` と同じ)。
    let std_path = if metadata.metadata.name.value() == "std" {
        "package"
    } else {
        "std"
    };
    let Some(doc_mod_id) =
        package::substitute_module(&mut pkg, &target_modpath, &mut interner, doc_src, std_path)
    else {
        // 開いているファイルがどこからも `mod` 宣言されていなければ、
        // モジュール木に無いので解析できない。そのことだけを診断として出す。
        return match package::undeclared_message(&pkg_root, doc_path, &load_errors) {
            Some(message) => Ok(DocumentResolution {
                diagnostics: vec![Diagnostic {
                    start: 0,
                    end: 0,
                    message,
                }],
                classifications: Vec::new(),
            }),
            None => Err(format!(
                "module for {} not found in package tree",
                doc_path.display()
            )),
        };
    };
    let loader_diagnostics = package::loader_diagnostics(&load_errors, doc_mod_id);

    // 選択されていない arch の native を落としてから解決する
    // (同名の arch 違い native がシンボル衝突するため)。
    pkg.walk_modules_mut(|module| {
        biwac_attribute::retain_for_target(&mut module.ast, package::TARGET, &interner);
    });

    let pkg_name = interner.get_or_insert(metadata.metadata.name.value());

    // 型推論 (`biwac_type_inferrer::TyCtx`) が要る依存パッケージのメタデータ。
    // `external_packages` は次で `NameResolver::new` に消費されるので、
    // ここで先に (`biwac_driver` の `load_analyze_and_codegen_single_package`
    // と同じ形で) 控えておく。名前で引けるかを問わない型推論では
    // `direct` の区別を落として推移閉包すべてを渡す。
    let ext_pkgs_for_ty: Vec<(
        biwac_base::PackageId,
        Arc<biwac_dependency_metadata::DepMetadata>,
    )> = external_packages
        .iter()
        .map(|p| (p.pkg_id, Arc::clone(&p.meta)))
        .collect();

    // 依存パッケージの scene の id と版 (`biwac_driver` と同じ。依存の scene も値にできる)。
    let ext_scenes: Vec<(biwac_span::ValDefId, biwac_scene::SceneVersion)> = external_packages
        .iter()
        .flat_map(|p| {
            let pkg_name = interner.get_str(&p.ident).unwrap_or("?").to_string();
            p.meta
                .scenes(p.pkg_id)
                .into_iter()
                .map(move |(def_id, name, modu, raw)| {
                    let id =
                        biwac_scene::scene_id(&pkg_name, &biwac_scene::module_path(&modu), name);
                    (
                        def_id,
                        biwac_scene::SceneVersion {
                            id,
                            version: biwac_scene::version_of(raw),
                        },
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();

    let resolver =
        biwac_name_resolver::NameResolver::new(&metadata, external_packages, pkg_name, &mut pkg)
            .map_err(|e| format!("{e:?}"))?;

    // `try_resolve` は `&mut Pkg` を受け取るだけで所有権は返さない。
    // 失敗しても `pkg` の `OnceCell` はそこまで解決できた分だけ埋まった状態で
    // 手元に残るので、成功・失敗にかかわらず同じ `pkg` から分類できる
    // (診断だけがエラーの有無で変わる)。
    //
    // メソッド呼び出しの分類 (`.foo()` が実際どのメソッドか) だけは
    // `biwac_ast`/`Pkg` 側に対応する情報が無く、型推論が埋める
    // `biwac_hir::Call::target` からしか分からないので、
    // 型推論に成功したときだけ別枠で集めて `classifications` に混ぜる。
    let (diagnostics, method_classifications) = match resolver.try_resolve(&mut interner) {
        Ok(biwac_name_resolver::ResolveOutput {
            mut hir,
            lang_items,
            ..
        }) => {
            // scene のシグネチャを確かめ、scene の名前の値と `-->` を lang item の呼び出しに置き換える
            // (`biwac_driver` と同じく型推論の前。置き換えないと scene の値の型が `Scene[S]` にならない)。
            let mut scene_errors = biwac_scene::check(&hir, &lang_items, &interner)
                .err()
                .unwrap_or_default();
            let (_, chain_errors) = biwac_scene::lower_scene_values(
                &mut hir,
                &lang_items,
                &srcs,
                metadata.metadata.name.value(),
                &interner,
                ext_scenes,
            );
            scene_errors.extend(chain_errors);
            let scene_diagnostics: Vec<Diagnostic> = scene_errors
                .iter()
                .filter_map(|e| {
                    let span = e.span()?;
                    (span.module() == doc_mod_id).then(|| Diagnostic {
                        start: span.begin(),
                        end: span.end(),
                        message: e.message(),
                    })
                })
                .collect();
            if !scene_diagnostics.is_empty() {
                // 型推論は scene の値が置き換わっている前提なので、誤りがあれば進まない。
                (scene_diagnostics, Vec::new())
            } else {
                // 名前解決が成功したら、その Hir をそのまま型推論に渡す。
                // 依存パッケージはすでに名前解決のために読み込み済みなので、
                // ここは実質つなぐだけでよい (`biwac_driver` と同じ結線)。
                match biwac_type_inferrer::TyCtx::new(
                    hir,
                    lang_items,
                    ext_pkgs_for_ty,
                    &mut interner,
                )
                .infer()
                {
                    Ok(hir) => {
                        let methods = classify::classify_resolved_methods(&hir, doc_mod_id);
                        (Vec::new(), methods)
                    }
                    Err(e) => (
                        type_diagnostics::extract(&e, doc_mod_id, &interner),
                        Vec::new(),
                    ),
                }
            }
        }
        Err(errors) => (
            diagnostics::extract(&errors, doc_mod_id, &interner),
            Vec::new(),
        ),
    };

    let mut diagnostics = diagnostics;
    diagnostics.extend(loader_diagnostics);
    // `[[serialize]]` の生成コード (`doc_src` の後ろに足したもの) を指す診断は、
    // 編集中のバッファには位置が無いので、生成元の最初の `[[serialize]]` に付け替える。
    let generated_at = doc_src.find("[[serialize]]").unwrap_or(0);
    for d in &mut diagnostics {
        if d.end > doc_src.len() {
            d.message = format!("in the code generated for `[[serialize]]`: {}", d.message);
            d.start = generated_at;
            d.end = generated_at + "[[serialize]]".len().min(doc_src.len() - generated_at);
        }
    }

    let mut classifications = classify::classify(&pkg, doc_mod_id);
    classifications.extend(method_classifications);
    classifications.sort_by_key(|c| c.start);

    Ok(DocumentResolution {
        diagnostics,
        classifications,
    })
}
