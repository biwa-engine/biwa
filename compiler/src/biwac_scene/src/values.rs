//! scene の値と連結 (`docs/scene-chain.md`)。
//!
//! 名前解決の後・型推論の前に HIR を書き換える。
//!
//! - **scene の名前を値として使う位置** (自パッケージの scene への `VarIdKind::Fn`) を、
//!   lang item `scene_new(id, version, <scene の本体>)` の呼び出しに置き換える。scene の値の型は `Scene[S]` になり、
//!   scene を関数として直接呼ぶ (`s(g)`) と「関数ではない」型エラーになる (scene を実行できるのは `-->` と Window だけ)。
//! - **`a --> b`** (`BinOperator::SceneChain`) を lang item `scene_chain(a, b)` の呼び出しに置き換える。
//!
//! id は `<パッケージ>::<モジュール>::<scene の名前>`。版は scene のソースの文字列 (行コメントを除き、空白をまとめたもの) の
//! ハッシュで、空白やコメントを変えただけでは変わらない。呼び出している関数の変更は含めない。

use std::cell::OnceCell;
use std::collections::HashMap;

use biwac_base::{IdentInterner, ModPath, SourceHolder};
use biwac_hir::{
    AssocValDefKind, BlockExpr, BlockStmt, Call, Expr, ExprId, ExprVal, FnBody, Hir, Literal,
    Primary, Stmt, ValDefKind, VarIdKind, Variable, VariantCtorFields,
};
use biwac_lang_item::{LangItem, LangItemTable};
use biwac_span::{Span, ValDefId};

/// 1 つの scene の id と版。ビルドの一覧 (`.biwa_build/<arch>/scenes.json`) にも書く。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneVersion {
    pub id: String,
    pub version: u32,
}

/// scene の値と `-->` を lang item の呼び出しに置き換え、自パッケージの scene の id と版を返す。
///
/// lang item が揃っていない (std を持たないテストのフィクスチャなど) ときは何もしない。
///
/// `ext_scenes` は依存パッケージの scene (driver がメタデータから集める)。依存の scene も値にできる。
///
/// 連結で定義した scene (`scene a = b --> c;`。`hir.scene_chains`) は、使う位置で `scene_chain(scene_new(b), scene_new(c))` に展開する。
/// 循環と、scene でない右辺はエラーにする。
pub fn lower_scene_values(
    hir: &mut Hir,
    lang_items: &LangItemTable,
    srcs: &SourceHolder,
    pkg_name: &str,
    interner: &IdentInterner,
    ext_scenes: Vec<(ValDefId, SceneVersion)>,
) -> (Vec<SceneVersion>, Vec<crate::SceneError>) {
    // 自パッケージの scene の id と版。
    let mut scenes: HashMap<ValDefId, SceneVersion> = HashMap::new();
    for (def_id, val) in &hir.vals {
        if let ValDefKind::NovelScene(scene) = val {
            let name = interner.get_str(&scene.name.id).unwrap_or("?");
            let span = &scene.signature.span;
            let source = srcs.mods.get(&span.module());
            let module = source.map(|s| module_path(&s.modu)).unwrap_or_default();
            let id = scene_id(pkg_name, &module, name);
            let text = source
                .and_then(|s| s.src.get(span.begin()..span.end()))
                .unwrap_or("");
            scenes.insert(
                *def_id,
                SceneVersion {
                    id,
                    version: version_of(text),
                },
            );
        }
    }

    let own = sorted(scenes.clone());
    scenes.extend(ext_scenes);

    // 連結で定義した scene を、葉の scene の列に平たくする。
    let mut errors = Vec::new();
    let mut chains: HashMap<ValDefId, Vec<ValDefId>> = HashMap::new();
    let mut ids: Vec<ValDefId> = hir.scene_chains.keys().copied().collect();
    // 誤りを出す順を決める (宣言の順)。
    ids.sort_by_key(|id| hir.scene_chains[id].span.begin());
    for id in ids {
        let mut visiting = Vec::new();
        match flatten_chain(id, hir, &scenes, &mut visiting, interner) {
            Ok(leaves) => {
                chains.insert(id, leaves);
            }
            Err(e) => errors.push(e),
        }
    }

    let (Some(scene_new), Some(scene_chain)) = (
        lang_items.get(&LangItem::SceneNew).map(ValDefId::new),
        lang_items.get(&LangItem::SceneChain).map(ValDefId::new),
    ) else {
        return (own, errors);
    };
    let fns = LangFns {
        scene_new,
        scene_chain,
        chains,
    };

    for val in hir.vals.values_mut() {
        match val {
            ValDefKind::Fn(f) => rewrite_body(&mut f.body, &scenes, &fns),
            ValDefKind::NovelScene(s) => rewrite_body(&mut s.body, &scenes, &fns),
            ValDefKind::Native(_) => {}
        }
    }
    for ty in hir.tys.values_mut() {
        for list in ty.vals.values_mut() {
            for pair in list.vals.values_mut() {
                if let AssocValDefKind::Fn(f) = &mut pair.val_content {
                    rewrite_body(&mut f.body, &scenes, &fns);
                }
            }
        }
    }

    (own, errors)
}

/// 連結で定義した scene `id` を、葉の scene の列にする。`visiting` は今たどっている連結 (循環の検出)。
fn flatten_chain(
    id: ValDefId,
    hir: &Hir,
    scenes: &HashMap<ValDefId, SceneVersion>,
    visiting: &mut Vec<ValDefId>,
    interner: &IdentInterner,
) -> Result<Vec<ValDefId>, crate::SceneError> {
    let def = &hir.scene_chains[&id];
    let name = interner.get_str(&def.name.id).unwrap_or("?").to_string();
    if visiting.contains(&id) {
        return Err(crate::SceneError::ChainCycle {
            name,
            span: def.span.clone(),
        });
    }
    visiting.push(id);
    let mut out = Vec::new();
    for part in &def.parts {
        let target = match &part.expr {
            ExprVal::Primary(Primary::Variable(Variable {
                id: VarIdKind::Fn(t),
                ..
            })) => Some(*t),
            _ => None,
        };
        match target {
            Some(t) if scenes.contains_key(&t) => out.push(t),
            Some(t) if hir.scene_chains.contains_key(&t) => {
                out.extend(flatten_chain(t, hir, scenes, visiting, interner)?)
            }
            _ => {
                return Err(crate::SceneError::ChainPartNotAScene {
                    name,
                    span: part.span(),
                });
            }
        }
    }
    visiting.pop();
    Ok(out)
}

/// scene の id (`<パッケージ>::<モジュール>::<名前>`。ルートのモジュールなら `<パッケージ>::<名前>`)。
pub fn scene_id(pkg_name: &str, module: &str, name: &str) -> String {
    if module.is_empty() {
        format!("{pkg_name}::{name}")
    } else {
        format!("{pkg_name}::{module}::{name}")
    }
}

fn sorted(scenes: HashMap<ValDefId, SceneVersion>) -> Vec<SceneVersion> {
    let mut out: Vec<SceneVersion> = scenes.into_values().collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn module_path(path: &ModPath) -> String {
    match path {
        ModPath::Main | ModPath::Lib => String::new(),
        ModPath::Mod(segments) => segments.join("::"),
    }
}

/// scene のソースから版を作る。行コメント (`//` から行末) を除き、空白をまとめてから FNV-1a でハッシュする。
/// Biwa の `Uint` に収まるよう 31 bit にする。
pub fn version_of(text: &str) -> u32 {
    let mut normalized = String::with_capacity(text.len());
    for line in text.lines() {
        let code = strip_line_comment(line);
        for word in code.split_whitespace() {
            if !normalized.is_empty() {
                normalized.push(' ');
            }
            normalized.push_str(word);
        }
    }
    let mut hash: u32 = 0x811c_9dc5;
    for b in normalized.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash & 0x7fff_ffff
}

/// 文字列リテラルの外にある `//` から後ろを捨てる。
fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            b'/' if !in_string && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

struct LangFns {
    scene_new: ValDefId,
    scene_chain: ValDefId,
    /// 連結で定義した scene → 葉の scene の列。
    chains: HashMap<ValDefId, Vec<ValDefId>>,
}

/// 1 つの関数の本体を書き換える。新しい式の id は、本体の中で使われている最大の id の次から振る。
fn rewrite_body(body: &mut FnBody, scenes: &HashMap<ValDefId, SceneVersion>, fns: &LangFns) {
    let mut max = 0usize;
    for stmt in &body.stmts {
        visit_stmt(stmt, &mut |id| max = max.max(id.value()));
    }
    if let Some(expr) = &body.expr {
        visit_expr(expr, &mut |id| max = max.max(id.value()));
    }
    let mut cx = Cx {
        next: max + 1,
        scenes,
        fns,
    };
    for stmt in &mut body.stmts {
        cx.stmt(stmt);
    }
    if let Some(expr) = &mut body.expr {
        cx.expr(expr);
    }
}

struct Cx<'a> {
    next: usize,
    scenes: &'a HashMap<ValDefId, SceneVersion>,
    fns: &'a LangFns,
}

impl Cx<'_> {
    fn new_expr(&mut self, primary: Primary) -> Expr {
        let id = ExprId::new(self.next);
        self.next += 1;
        Expr {
            expr: ExprVal::Primary(primary),
            id,
        }
    }

    fn call(&mut self, callee: ValDefId, args: Vec<Expr>, span: Span) -> Expr {
        let callee = self.new_expr(Primary::Variable(Variable {
            id: VarIdKind::Fn(callee),
            span: span.clone(),
        }));
        let varargs_id = ExprId::new(self.next);
        self.next += 1;
        self.new_expr(Primary::Call(Call {
            callee: Box::new(callee),
            args,
            span,
            spread: None,
            varargs_id,
            target: OnceCell::new(),
            varargs: OnceCell::new(),
        }))
    }

    /// 葉の scene `def_id` の値 `scene_new(id, version, <本体>)`。
    fn scene_value(&mut self, def_id: ValDefId, span: &Span) -> Expr {
        let scene = self.scenes[&def_id].clone();
        let id = self.new_expr(Primary::Literal(Literal::String(
            biwac_ast::StringLiteral {
                val: scene.id,
                span: span.clone(),
            },
        )));
        let version = self.new_expr(Primary::Literal(Literal::Integer(
            biwac_ast::IntegerLiteral {
                val: u64::from(scene.version),
                span: span.clone(),
            },
        )));
        let body = self.new_expr(Primary::Variable(Variable {
            id: VarIdKind::Fn(def_id),
            span: span.clone(),
        }));
        self.call(self.fns.scene_new, vec![id, version, body], span.clone())
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Block(b) => self.block_stmt(b),
            Stmt::Expr(e) => self.expr(&mut e.expr),
            Stmt::Return(r) => self.expr(&mut r.expr),
            Stmt::If(i) => {
                self.expr(&mut i.cond);
                self.block_stmt(&mut i.then);
                if let Some(els) = &mut i.els {
                    self.block_stmt(els);
                }
            }
            Stmt::While(w) => {
                self.expr(&mut w.cond);
                self.block_stmt(&mut w.stmts);
            }
            Stmt::For(f) => {
                self.expr(&mut f.iterable);
                self.block_stmt(&mut f.stmts);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::Match(m) => {
                self.expr(&mut m.scrutinee);
                for arm in &mut m.arms {
                    self.block_stmt(&mut arm.body);
                }
            }
            Stmt::VarDecl(v) => self.expr(&mut v.init),
            Stmt::Assign(a) => {
                self.primary(&mut a.dst);
                self.expr(&mut a.src);
            }
            Stmt::NovelSyscall(s) => self.expr(&mut s.call),
        }
    }

    fn block_stmt(&mut self, block: &mut BlockStmt) {
        for stmt in &mut block.stmts {
            self.stmt(stmt);
        }
    }

    fn block_expr(&mut self, block: &mut BlockExpr) {
        for stmt in &mut block.stmts {
            self.stmt(stmt);
        }
        self.expr(&mut block.expr);
    }

    /// 子を先に書き換えてから、自分を書き換える。
    fn expr(&mut self, expr: &mut Expr) {
        match &mut expr.expr {
            ExprVal::Primary(p) => self.primary(p),
            ExprVal::Unary(u) => self.expr(&mut u.right),
            ExprVal::Binary(b) => {
                self.expr(&mut b.left);
                self.expr(&mut b.right);
            }
            ExprVal::Cast(c) => self.expr(&mut c.expr),
        }

        // `a --> b` → `scene_chain(a, b)`
        if let ExprVal::Binary(b) = &expr.expr
            && b.op == biwac_ast::BinOperator::SceneChain
        {
            let span = expr.span();
            let ExprVal::Binary(b) = std::mem::replace(
                &mut expr.expr,
                ExprVal::Primary(Primary::Literal(placeholder(&span))),
            ) else {
                unreachable!()
            };
            let call = self.call(self.fns.scene_chain, vec![*b.left, *b.right], span);
            *expr = Expr {
                expr: call.expr,
                id: expr.id,
            };
            return;
        }

        // 連結で定義した scene の名前 → `scene_chain(scene_chain(scene_new(a), scene_new(b)), scene_new(c))`
        if let ExprVal::Primary(Primary::Variable(v)) = &expr.expr
            && let VarIdKind::Fn(def_id) = v.id
            && let Some(leaves) = self.fns.chains.get(&def_id).cloned()
        {
            let span = v.span.clone();
            let mut acc: Option<Expr> = None;
            for leaf in leaves {
                let value = self.scene_value(leaf, &span);
                acc = Some(match acc {
                    None => value,
                    Some(prev) => self.call(self.fns.scene_chain, vec![prev, value], span.clone()),
                });
            }
            if let Some(value) = acc {
                *expr = Expr {
                    expr: value.expr,
                    id: expr.id,
                };
            }
            return;
        }

        // scene の名前 → `scene_new(id, version, <scene の本体>)`
        if let ExprVal::Primary(Primary::Variable(v)) = &expr.expr
            && let VarIdKind::Fn(def_id) = v.id
            && let Some(scene) = self.scenes.get(&def_id)
        {
            let span = v.span.clone();
            let id = self.new_expr(Primary::Literal(Literal::String(
                biwac_ast::StringLiteral {
                    val: scene.id.clone(),
                    span: span.clone(),
                },
            )));
            let version = self.new_expr(Primary::Literal(Literal::Integer(
                biwac_ast::IntegerLiteral {
                    val: u64::from(scene.version),
                    span: span.clone(),
                },
            )));
            // 本体は、元の式 (scene を関数として指す変数) をそのまま使う。同じ id を引き継ぐと
            // 型推論の表で外側の呼び出しと衝突するので、新しい id にする。
            let body = self.new_expr(Primary::Variable(Variable {
                id: VarIdKind::Fn(def_id),
                span: span.clone(),
            }));
            let call = self.call(self.fns.scene_new, vec![id, version, body], span);
            *expr = Expr {
                expr: call.expr,
                id: expr.id,
            };
        }
    }

    fn primary(&mut self, primary: &mut Primary) {
        match primary {
            Primary::Call(call) => {
                self.expr(&mut call.callee);
                for arg in &mut call.args {
                    self.expr(arg);
                }
            }
            Primary::Variable(_) => {}
            Primary::Match(m) => {
                self.expr(&mut m.scrutinee);
                for arm in &mut m.arms {
                    self.block_expr(&mut arm.body);
                }
            }
            Primary::VariantCtor(v) => match &mut v.fields {
                VariantCtorFields::Unit => {}
                VariantCtorFields::Positional(exprs) => {
                    for e in exprs {
                        self.expr(e);
                    }
                }
                VariantCtorFields::Named(fields) => {
                    for (_, e) in fields {
                        self.expr(e);
                    }
                }
            },
            Primary::MemberAccess(m) => self.expr(&mut m.left),
            Primary::IfExpr(i) => {
                self.expr(&mut i.cond);
                self.block_expr(&mut i.then);
                self.block_expr(&mut i.els);
            }
            Primary::Block(b) => self.block_expr(b),
            Primary::Literal(Literal::Struct(s)) => {
                for (_, m) in &mut s.members {
                    self.expr(m);
                }
            }
            Primary::Literal(_) => {}
            Primary::Lambda(l) => {
                for stmt in &mut l.stmts {
                    self.stmt(stmt);
                }
                if let Some(e) = &mut l.expr {
                    self.expr(e);
                }
            }
        }
    }
}

/// 書き換えの間だけ置く、仮の値。
fn placeholder(span: &Span) -> Literal {
    Literal::Integer(biwac_ast::IntegerLiteral {
        val: 0,
        span: span.clone(),
    })
}

// ---- 読むだけの走査 (最大の式の id を求める) ----

fn visit_stmt(stmt: &Stmt, f: &mut impl FnMut(ExprId)) {
    match stmt {
        Stmt::Block(b) => b.stmts.iter().for_each(|s| visit_stmt(s, f)),
        Stmt::Expr(e) => visit_expr(&e.expr, f),
        Stmt::Return(r) => visit_expr(&r.expr, f),
        Stmt::If(i) => {
            visit_expr(&i.cond, f);
            i.then.stmts.iter().for_each(|s| visit_stmt(s, f));
            if let Some(els) = &i.els {
                els.stmts.iter().for_each(|s| visit_stmt(s, f));
            }
        }
        Stmt::While(w) => {
            visit_expr(&w.cond, f);
            w.stmts.stmts.iter().for_each(|s| visit_stmt(s, f));
        }
        Stmt::For(fs) => {
            // 展開先の 2 つの呼び出しも、型を記録するための番号を持っている。
            f(fs.iter_call_id);
            f(fs.next_call_id);
            visit_expr(&fs.iterable, f);
            fs.stmts.stmts.iter().for_each(|s| visit_stmt(s, f));
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
        Stmt::Match(m) => {
            visit_expr(&m.scrutinee, f);
            for arm in &m.arms {
                arm.body.stmts.iter().for_each(|s| visit_stmt(s, f));
            }
        }
        Stmt::VarDecl(v) => visit_expr(&v.init, f),
        Stmt::Assign(a) => {
            // 左辺は式ではないが、型を記録するための番号を持っている。
            f(a.dst_id);
            visit_primary(&a.dst, f);
            visit_expr(&a.src, f);
        }
        Stmt::NovelSyscall(s) => visit_expr(&s.call, f),
    }
}

fn visit_block_expr(b: &BlockExpr, f: &mut impl FnMut(ExprId)) {
    b.stmts.iter().for_each(|s| visit_stmt(s, f));
    visit_expr(&b.expr, f);
}

fn visit_expr(expr: &Expr, f: &mut impl FnMut(ExprId)) {
    f(expr.id);
    match &expr.expr {
        ExprVal::Primary(p) => visit_primary(p, f),
        ExprVal::Unary(u) => visit_expr(&u.right, f),
        ExprVal::Binary(b) => {
            visit_expr(&b.left, f);
            visit_expr(&b.right, f);
        }
        ExprVal::Cast(c) => visit_expr(&c.expr, f),
    }
}

fn visit_primary(primary: &Primary, f: &mut impl FnMut(ExprId)) {
    match primary {
        Primary::Call(c) => {
            // 可変長引数に渡す列の型を記録するための番号も持っている。
            f(c.varargs_id);
            visit_expr(&c.callee, f);
            c.args.iter().for_each(|a| visit_expr(a, f));
        }
        Primary::Variable(_)
        | Primary::Literal(Literal::Integer(_))
        | Primary::Literal(Literal::Float(_))
        | Primary::Literal(Literal::String(_))
        | Primary::Literal(Literal::Bool(_)) => {}
        Primary::Literal(Literal::Struct(s)) => {
            s.members.iter().for_each(|(_, m)| visit_expr(m, f))
        }
        Primary::Match(m) => {
            visit_expr(&m.scrutinee, f);
            m.arms.iter().for_each(|a| visit_block_expr(&a.body, f));
        }
        Primary::VariantCtor(v) => match &v.fields {
            VariantCtorFields::Unit => {}
            VariantCtorFields::Positional(es) => es.iter().for_each(|e| visit_expr(e, f)),
            VariantCtorFields::Named(fs) => fs.iter().for_each(|(_, e)| visit_expr(e, f)),
        },
        Primary::MemberAccess(m) => visit_expr(&m.left, f),
        Primary::IfExpr(i) => {
            visit_expr(&i.cond, f);
            visit_block_expr(&i.then, f);
            visit_block_expr(&i.els, f);
        }
        Primary::Block(b) => visit_block_expr(b, f),
        Primary::Lambda(l) => {
            l.stmts.iter().for_each(|s| visit_stmt(s, f));
            if let Some(e) = &l.expr {
                visit_expr(e, f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_ignore_whitespace_and_comments_but_not_code() {
        let a = version_of("scene s(g: G) -> G {{\n    こんにちは >>\n}}");
        let b = version_of("scene s(g: G) -> G {{\n\n        こんにちは   >>   // 挨拶\n}}");
        let c = version_of("scene s(g: G) -> G {{\n    こんばんは >>\n}}");
        assert_eq!(a, b);
        assert_ne!(a, c);
        // 文字列の中の `//` はコメントではない。
        assert_ne!(version_of(r#"#g.go("a//b")"#), version_of(r#"#g.go("a")"#));
        assert!(a <= 0x7fff_ffff);
    }
}
