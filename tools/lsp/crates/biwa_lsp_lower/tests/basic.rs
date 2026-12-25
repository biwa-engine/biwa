use biwa_lsp_parser::parse;
use biwac_ast::{Exprs, Globals, Primary, Stmt, TypeDef};
use biwac_base::{IdentInterner, ModId, ModPath};

fn lower(src: &str) -> (biwac_ast::ModAst, Vec<biwa_lsp_lower::LowerError>) {
    let parse_result = parse(src);
    let root = parse_result.syntax();
    let mut interner = IdentInterner::new();
    biwa_lsp_lower::lower_module(ModId::new_in_self(0), ModPath::Main, &mut interner, &root)
}

#[test]
fn lowers_function_with_binary_expr_tail() {
    let (ast, errors) = lower("fn add(x: Int, y: Int) -> Int { x + y }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected FnDef, got {:?}", ast.globals[0]);
    };
    assert_eq!(f.args.args.len(), 2);
    assert!(f.stmts.is_empty());
    assert!(matches!(f.expr, Some(Exprs::Binary(_))));
}

#[test]
fn lowers_struct_def() {
    let (ast, errors) = lower("struct Point { x: Int, y: Int, }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    let Globals::TypeDef(TypeDef::Struct(s)) = &ast.globals[0] else {
        panic!("expected struct def, got {:?}", ast.globals[0]);
    };
    assert_eq!(s.members.len(), 2);
}

#[test]
fn lowers_import_decl() {
    let (ast, errors) = lower("import foo::bar::Baz;");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    assert!(matches!(ast.globals[0], Globals::Import(_)));
}

#[test]
fn import_alias_is_dropped_with_an_error() {
    let (ast, errors) = lower("import foo::Bar as B;");
    // パスの取り込み自体は成功するが、エイリアスは biwac_ast に表現が無いので
    // エラーとして記録されたうえで捨てられる。
    assert_eq!(ast.globals.len(), 1);
    assert!(matches!(ast.globals[0], Globals::Import(_)));
    assert!(!errors.is_empty());
}

#[test]
fn lowers_impl_block_with_assoc_fn_and_method() {
    let src = r#"
impl Point {
  fn new(x: Int, y: Int) -> Point {
    Point { x = x, y = y }
  }
  fn scale(self, n: Int) -> Int {
    self.x * n
  }
}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    let Globals::ImplBlock(imp) = &ast.globals[0] else {
        panic!("expected impl block, got {:?}", ast.globals[0]);
    };
    assert_eq!(imp.assoc_fns.len(), 1);
    assert_eq!(imp.methods.len(), 1);

    // `Point { x = x, y = y }` は struct literal として tail に来る。
    assert!(matches!(
        imp.assoc_fns[0].expr,
        Some(Exprs::Primary(Primary::Literal(_)))
    ));

    // `self.x * n` は `self.x` (MemberAccess) を左辺に持つ二項式になる。
    let Some(Exprs::Binary(bin)) = &imp.methods[0].expr else {
        panic!("expected binary expr tail in `scale`");
    };
    let Exprs::Primary(Primary::MemberAccess(member_access)) = &*bin.left else {
        panic!(
            "expected `self.x` member access on the left of `*`, got {:?}",
            bin.left
        );
    };
    assert!(matches!(
        *member_access.left,
        Exprs::Primary(Primary::Variable(biwac_ast::Variable::SelfVar(_)))
    ));
}

#[test]
fn lowers_if_else_as_statement_and_expression() {
    let (ast, errors) = lower(
        r#"
fn f(x: Int) -> Int {
  let y = if x > 0 { x } else { 0 - x };
  if x > 0 {
    y = y;
  } else {
    y = y;
  }
  y
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    assert_eq!(f.stmts.len(), 2);
    assert!(matches!(f.stmts[0], Stmt::VarDecl(_)));
    assert!(matches!(f.stmts[1], Stmt::If(_)));
    assert!(matches!(f.expr, Some(Exprs::Primary(Primary::Variable(_)))));
}

#[test]
fn desugars_else_if_chain_in_expression_position() {
    // 注意: biwa-lsp-parser の `parse_statement_or_expr` はブロック内の `if` を
    // 常に `IfStmt` (文形) としてパースし、ブロックの「最後の要素だから式として
    // 扱う」という判定を持たない。そのため `fn f() -> Int { if .. {..} else {..} }`
    // のように if を素のまま tail に置く書き方は、今の CST では式としての
    // `IfExpr` にならない (これも biwa-lsp-parser 側の既知のギャップ)。
    // `let` の右辺に置けば `parse_expression` 経由で `IfExpr` になるので、
    // ここではその形で else-if の畳み込みを確認する。
    let (ast, errors) = lower(
        r#"
fn sign(x: Int) -> Int {
  let r = if x > 0 { 1 } else if x < 0 { 0 - 1 } else { 0 };
  r
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    assert_eq!(f.stmts.len(), 1);
    let Stmt::VarDecl(v) = &f.stmts[0] else {
        panic!("expected a var decl, got {:?}", f.stmts[0]);
    };
    let Exprs::Primary(Primary::IfExpr(outer)) = &v.init else {
        panic!("expected an if-expression initializer, got {:?}", v.init);
    };
    // `else if` は `else { if .. }` として畳み込まれているはず。
    assert!(matches!(
        *outer.els.expr,
        Exprs::Primary(Primary::IfExpr(_))
    ));
}

#[test]
fn unsupported_constructs_are_salvaged_with_errors_not_a_hard_failure() {
    // 単項 `+` は biwac_ast に無い。
    // その式だけ lowering に失敗して tail が None になるが、
    // モジュール全体の lowering は止まらない (後続の Globals も読める)。
    let (ast, errors) = lower(
        r#"
fn broken() -> Int { +1 }
struct StillParses { a: Int }
"#,
    );
    assert!(!errors.is_empty());
    assert_eq!(ast.globals.len(), 2);
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    assert!(f.expr.is_none());
    assert!(matches!(
        ast.globals[1],
        Globals::TypeDef(TypeDef::Struct(_))
    ));
}

#[test]
fn lowers_type_alias_def() {
    let (ast, errors) = lower("type MyInt = Int;");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    let Globals::TypeDef(TypeDef::TypeAlias(alias)) = &ast.globals[0] else {
        panic!("expected a type alias, got {:?}", ast.globals[0]);
    };
    assert!(matches!(
        alias.right.val,
        biwac_ast::TypReprVal::Primitive(biwac_ast::PrimTyp::Int)
    ));
}

#[test]
fn lowers_type_alias_with_generics_and_genarg_type() {
    let (ast, errors) = lower("type Boxed[T] = Box[T];");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::TypeDef(TypeDef::TypeAlias(alias)) = &ast.globals[0] else {
        panic!("expected a type alias");
    };
    assert!(alias.genargs.is_some());
    assert!(matches!(alias.right.val, biwac_ast::TypReprVal::Defined(_)));
}

#[test]
fn lowers_fn_type() {
    let (ast, errors) = lower("struct S { f: fn(Int, Bool) -> Int, g: fn(Int), }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::TypeDef(TypeDef::Struct(s)) = &ast.globals[0] else {
        panic!("expected struct def, got {:?}", ast.globals[0]);
    };
    let fn_typ = |i: usize| match &s.members[i].typ.val {
        biwac_ast::TypReprVal::Fn(f) => f.clone(),
        other => panic!("expected a fn type, got {other:?}"),
    };
    let f = fn_typ(0);
    assert_eq!(f.args.len(), 2);
    assert!(f.rty.is_some());
    // 戻り値を省略した関数型は Void を返す。
    let g = fn_typ(1);
    assert_eq!(g.args.len(), 1);
    assert!(g.rty.is_none());
}

#[test]
fn omitted_arrow_lowers_to_void_return_type() {
    let (ast, errors) = lower("fn nothing() {}");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected a fn def");
    };
    assert!(matches!(f.rtype, biwac_ast::RetTypRepr::Void(_)));
}

#[test]
fn explicit_void_named_type_is_a_defined_type_not_the_void_variant() {
    // 実コンパイラに `Void` というキーワードは無いので、`-> Void` は
    // 「`Void` という名前の型を参照する」普通の戻り値注釈になる
    // (未解決な名前だが、それは名前解決の仕事であって構文エラーではない)。
    let (ast, errors) = lower("fn f() -> Void { 1 }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected a fn def");
    };
    let biwac_ast::RetTypRepr::Typ(t) = &f.rtype else {
        panic!("expected an explicit return type, got {:?}", f.rtype);
    };
    assert!(matches!(t.val, biwac_ast::TypReprVal::Defined(_)));
}

#[test]
fn lowers_fn_call_and_method_chain() {
    let (ast, errors) = lower(
        r#"
fn f() -> Int {
  make().scale(2).finish()
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    // `x.m(..)` は「メンバアクセス `x.m` の呼び出し」になる。
    fn method_call(e: &Exprs) -> (&Exprs, usize) {
        let Exprs::Primary(Primary::Call(call)) = e else {
            panic!("expected a call, got {e:?}");
        };
        let Exprs::Primary(Primary::MemberAccess(m)) = &*call.callee else {
            panic!("expected a call on a member access, got {:?}", call.callee);
        };
        (&m.left, call.args.len())
    }
    let (outer_left, outer_argc) = method_call(f.expr.as_ref().unwrap());
    assert_eq!(outer_argc, 0);
    let (inner_left, inner_argc) = method_call(outer_left);
    assert_eq!(inner_argc, 1);
    let Exprs::Primary(Primary::Call(make)) = inner_left else {
        panic!("expected `make()`, got {inner_left:?}");
    };
    assert!(matches!(*make.callee, Exprs::Primary(Primary::Variable(_))));
}

#[test]
fn lowers_call_on_any_expression() {
    // 呼び先がパスでない呼び出し (`make()(1)`) は `Primary::Call` になる。
    let (ast, errors) = lower(
        r#"
fn f() -> Int {
  make()(1)
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    let Some(Exprs::Primary(Primary::Call(call))) = &f.expr else {
        panic!("expected a call tail, got {:?}", f.expr);
    };
    assert_eq!(call.args.len(), 1);
    assert!(matches!(*call.callee, Exprs::Primary(Primary::Call(_))));
}

#[test]
fn lowers_fn_literal() {
    let (ast, errors) = lower(
        r#"
fn f() -> Int {
  fn(x, y: Int) -> Int { x + y }(1, 2)
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    let Some(Exprs::Primary(Primary::Call(call))) = &f.expr else {
        panic!("expected a call tail, got {:?}", f.expr);
    };
    let Exprs::Primary(Primary::FnLiteral(lit)) = &*call.callee else {
        panic!("expected a fn literal callee, got {:?}", call.callee);
    };
    assert_eq!(lit.args.len(), 2);
    assert!(lit.args[0].typ.is_none());
    assert!(lit.args[1].typ.is_some());
    assert!(lit.rtype.is_some());
    assert!(lit.expr.is_some());
}

#[test]
fn lowers_enum_def() {
    let (ast, errors) = lower(
        r#"
enum Color {
  Red,
  Rgb(Int, Int, Int),
  Named { name: String, alpha: Int },
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    let Globals::TypeDef(TypeDef::Enum(e)) = &ast.globals[0] else {
        panic!("expected an enum def, got {:?}", ast.globals[0]);
    };
    assert_eq!(e.variants.len(), 3);
    assert!(matches!(
        e.variants[0].fields,
        biwac_ast::VariantFieldsDecl::Unit
    ));
    let biwac_ast::VariantFieldsDecl::Tuple(tuple_fields) = &e.variants[1].fields else {
        panic!("expected tuple fields");
    };
    assert_eq!(tuple_fields.len(), 3);
    let biwac_ast::VariantFieldsDecl::Struct(struct_fields) = &e.variants[2].fields else {
        panic!("expected struct fields");
    };
    assert_eq!(struct_fields.len(), 2);
}

#[test]
fn lowers_match_statement_and_expression() {
    let (ast, errors) = lower(
        r#"
fn describe(c: Color) -> Int {
  match c {
    Color::Red => { }
    Color::Rgb(r, g, b) => { }
    Color::Named { name = n, alpha } => { }
    _ => { }
  }
  let n = match c {
    Color::Red => 0,
    Color::Rgb(r, g, b) => r,
    _ => 0,
  };
  n
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    let Stmt::Match(match_stmt) = &f.stmts[0] else {
        panic!("expected a match statement, got {:?}", f.stmts[0]);
    };
    assert_eq!(match_stmt.arms.len(), 4);
    assert!(matches!(
        match_stmt.arms[3].pattern,
        biwac_ast::Pattern::Wildcard(_)
    ));
    let biwac_ast::Pattern::Variant(variant_pat) = &match_stmt.arms[1].pattern else {
        panic!("expected a variant pattern");
    };
    assert!(matches!(
        variant_pat.fields,
        biwac_ast::PatternFields::Tuple(ref v) if v.len() == 3
    ));
    let biwac_ast::Pattern::Variant(named_pat) = &match_stmt.arms[2].pattern else {
        panic!("expected a variant pattern");
    };
    let biwac_ast::PatternFields::Struct(struct_fields) = &named_pat.fields else {
        panic!("expected struct fields");
    };
    assert_eq!(struct_fields.len(), 2);

    let Stmt::VarDecl(v) = &f.stmts[1] else {
        panic!("expected a var decl, got {:?}", f.stmts[1]);
    };
    let Exprs::Primary(Primary::Match(match_expr)) = &v.init else {
        panic!("expected a match expression initializer");
    };
    assert_eq!(match_expr.arms.len(), 3);
}

#[test]
fn lowers_trait_def_and_impl_with_trait() {
    let (ast, errors) = lower(
        r#"
trait Gyao {
  fn gyao(self) -> Int;
  fn guee(aaa: Int) -> Self;
}

impl Nyoee: Gyao {
  fn gyao(self) -> Int { 1 }
  fn guee(aaa: Int) -> Self { Nyoee { x = aaa } }
}
"#,
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 2);
    let Globals::TraitDef(trait_def) = &ast.globals[0] else {
        panic!("expected a trait def, got {:?}", ast.globals[0]);
    };
    assert_eq!(trait_def.items.len(), 2);
    assert!(matches!(
        trait_def.items[0].args,
        biwac_ast::TraitItemArgs::Method(_)
    ));
    assert!(matches!(
        trait_def.items[1].args,
        biwac_ast::TraitItemArgs::Assoc(_)
    ));

    let Globals::ImplBlock(impl_block) = &ast.globals[1] else {
        panic!("expected an impl block, got {:?}", ast.globals[1]);
    };
    assert!(impl_block.trait_typ.is_some());
    assert_eq!(impl_block.methods.len(), 1);
    assert_eq!(impl_block.assoc_fns.len(), 1);
}

#[test]
fn lowers_generics_bounds() {
    let (ast, errors) = lower("struct Bbb[T: Gyao] { t: T }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::TypeDef(TypeDef::Struct(s)) = &ast.globals[0] else {
        panic!("expected a struct def");
    };
    let genargs = s.genargs.as_ref().expect("expected generics decl");
    assert_eq!(genargs.genargs.len(), 1);
    assert_eq!(genargs.genargs[0].bounds.len(), 1);
}

#[test]
fn self_type_in_return_position_lowers_to_self_typ_variant() {
    let src = r#"
impl Duration {
  fn ms(ms: Uint) -> Self {
    Self { ms = ms }
  }
}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::ImplBlock(imp) = &ast.globals[0] else {
        panic!("expected impl block, got {:?}", ast.globals[0]);
    };
    let f = &imp.assoc_fns[0];

    // `-> Self` は `TypReprVal::Defined` (単なる識別子) ではなく
    // 専用の `SelfTyp` バリアントでなければならない。
    let biwac_ast::RetTypRepr::Typ(rtype) = &f.rtype else {
        panic!("expected an explicit return type");
    };
    assert!(matches!(rtype.val, biwac_ast::TypReprVal::SelfTyp));

    // `Self { ms = ms }` は struct literal で、path の header が
    // `AbsolutePathHeader::SelfTyp` になり、segments は空。
    let Some(Exprs::Primary(Primary::Literal(biwac_ast::Literal::Struct(lit)))) = &f.expr else {
        panic!("expected a struct literal tail, got {:?}", f.expr);
    };
    assert!(lit.path.segments.is_empty());
    assert!(matches!(
        lit.path.abs_header,
        Some(biwac_ast::AbsolutePathHeader::SelfTyp(_))
    ));
}

#[test]
fn self_colon_colon_call_lowers_to_fn_call_with_self_typ_header() {
    let src = r#"
impl Foo {
  fn make() -> Foo {
    Self::make()
  }
}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::ImplBlock(imp) = &ast.globals[0] else {
        panic!("expected impl block, got {:?}", ast.globals[0]);
    };
    let Some(Exprs::Primary(Primary::Call(call))) = &imp.assoc_fns[0].expr else {
        panic!("expected a call tail, got {:?}", imp.assoc_fns[0].expr);
    };
    let Exprs::Primary(Primary::Variable(biwac_ast::Variable::Path(path))) = &*call.callee else {
        panic!("expected a path callee, got {:?}", call.callee);
    };
    assert!(matches!(
        path.abs_header,
        Some(biwac_ast::AbsolutePathHeader::SelfTyp(_))
    ));
    assert_eq!(path.segments.len(), 1);
}

#[test]
fn lowers_novel_scene_body_statements() {
    let src = r#"
scene main(g: MyGame) -> MyGame {{
    #let biwa = add(1, 2)
    Hello!
    こんにちは $blue(bold("biwa")) です。 >>
    #if biwa {
        yes
    }
    #biwa = 3
    #endscene g
}}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 1);
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected NovelScene, got {:?}", ast.globals[0]);
    };

    // #let biwa = add(1, 2)
    assert!(matches!(scene.stmts[0], biwac_ast::NovelStmt::VarDecl(_)));

    // プレーンなテキスト行が続く (行ごとに分かれていてもよい)。
    let has_plain_text = scene.stmts.iter().any(|s| {
        matches!(
            s,
            biwac_ast::NovelStmt::ContentPush(biwac_ast::NovelContent::Text { .. })
        )
    });
    assert!(has_plain_text, "expected at least one Text content push");

    // `$blue(...)` の埋め込み式。
    let has_embedded_expr = scene.stmts.iter().any(|s| {
        matches!(
            s,
            biwac_ast::NovelStmt::ContentPush(biwac_ast::NovelContent::Expr { .. })
        )
    });
    assert!(
        has_embedded_expr,
        "expected an embedded-expression content push"
    );

    // `>>`
    let has_wait = scene
        .stmts
        .iter()
        .any(|s| matches!(s, biwac_ast::NovelStmt::ContentFlushAndWait(_)));
    assert!(has_wait, "expected a ContentFlushAndWait");

    // #if biwa { yes }
    let if_stmt = scene
        .stmts
        .iter()
        .find_map(|s| match s {
            biwac_ast::NovelStmt::If(i) => Some(i),
            _ => None,
        })
        .expect("expected a NovelIfStmt");
    assert_eq!(if_stmt.then.stmts.len(), 1);
    assert!(if_stmt.els.is_none());
    assert!(matches!(
        if_stmt.then.stmts[0],
        biwac_ast::NovelStmt::ContentPush(biwac_ast::NovelContent::Text { .. })
    ));

    // #biwa = 3
    assert!(
        scene
            .stmts
            .iter()
            .any(|s| matches!(s, biwac_ast::NovelStmt::Assign(_)))
    );

    // #endscene g
    assert!(matches!(
        scene.stmts.last(),
        Some(biwac_ast::NovelStmt::NovelEndScene(_))
    ));
}

#[test]
fn lowers_novel_scene_chara_line_is_skipped() {
    let src = "scene s(g: G) -> G {{\n@biwa\nこんにちは\n}}\n";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected NovelScene");
    };
    // `@biwa` 行自体は捨てられるが、次の行の地の文は残る。
    assert!(
        scene.stmts.iter().any(|s| matches!(
            s,
            biwac_ast::NovelStmt::ContentPush(biwac_ast::NovelContent::Text { .. })
        )),
        "expected the raw text line after @biwa to survive, got {:?}",
        scene.stmts
    );
}

#[test]
fn bare_self_type_used_as_a_value_is_dropped_not_panicking() {
    // 実コンパイラの文法上ありえない書き方 (`Self` 単独を式として使う) だが、
    // biwa-lsp-parser は許容範囲が広いので CST は作れてしまう。
    // Path の segments が空のまま Variable として渡ると `Path::span()` が
    // パニックしうるので、lowering の時点で安全に落とさなければならない。
    let (_ast, errors) = lower("fn f() -> Bool { Self }");
    assert!(!errors.is_empty(), "expected a lowering error, got none");
}

// ── 可視性・`mod` 宣言・`super::` (issue #8 の段階 1) ───────────────────────────

fn parse_errors(src: &str) -> Vec<String> {
    parse(src).errors.into_iter().map(|e| e.message).collect()
}

#[test]
fn lowers_visibility_and_mod_decl() {
    use biwac_ast::Visibility;
    let src = r#"
pub mod a;
mod b;
pub(super) fn f() {}
pub(package) struct S { pub x: Int, y: Int }
impl S {
  pub fn new() -> S { S { x = 0, y = 0 } }
  pub(super) fn get(self) -> Int { self.x }
}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(parse_errors(src).is_empty(), "{:?}", parse_errors(src));

    let Globals::Mod(a) = &ast.globals[0] else {
        panic!("{:?}", ast.globals[0])
    };
    assert!(matches!(a.vis, Visibility::Public(_)));
    let Globals::Mod(b) = &ast.globals[1] else {
        panic!("{:?}", ast.globals[1])
    };
    assert!(matches!(b.vis, Visibility::Private));
    let Globals::FnDef(f) = &ast.globals[2] else {
        panic!("{:?}", ast.globals[2])
    };
    assert!(matches!(f.vis, Visibility::Super(_)));
    let Globals::TypeDef(TypeDef::Struct(s)) = &ast.globals[3] else {
        panic!()
    };
    assert!(matches!(s.vis, Visibility::Package(_)));
    assert!(matches!(s.members[0].vis, Visibility::Public(_)));
    assert!(matches!(s.members[1].vis, Visibility::Private));
    let Globals::ImplBlock(i) = &ast.globals[4] else {
        panic!()
    };
    assert!(matches!(i.assoc_fns[0].vis, Visibility::Public(_)));
    assert!(matches!(i.methods[0].vis, Visibility::Super(_)));
}

#[test]
fn rejects_visibility_where_not_allowed() {
    for (src, place) in [
        ("enum E { pub A }", "enum variant"),
        ("enum E { A(pub Int) }", "field of an enum variant"),
        ("trait T { pub fn t(self); }", "item of a trait"),
        (
            "trait T { fn t(self); } impl Int: T { pub fn t(self) {} }",
            "item of a trait impl",
        ),
        ("pub impl Int {}", "impl block"),
    ] {
        let errors = parse_errors(src);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("visibility is not allowed") && e.contains(place)),
            "{src}: {errors:?}"
        );
    }
}

#[test]
fn lowers_super_path() {
    let (ast, errors) = lower("import super::super::a::B;\nfn f() -> super::T { super::g() }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::Import(i) = &ast.globals[0] else {
        panic!()
    };
    assert!(matches!(
        i.path.abs_header,
        Some(biwac_ast::AbsolutePathHeader::Super { depth: 2, .. })
    ));
    assert_eq!(i.path.segments.len(), 2);
    let Globals::FnDef(f) = &ast.globals[1] else {
        panic!()
    };
    let biwac_ast::RetTypRepr::Typ(t) = &f.rtype else {
        panic!()
    };
    let biwac_ast::TypReprVal::Defined(d) = &t.val else {
        panic!()
    };
    assert!(matches!(
        d.path.abs_header,
        Some(biwac_ast::AbsolutePathHeader::Super { depth: 1, .. })
    ));
}

// ── glob import と re-export (issue #18) ─────────────────────────────────────

#[test]
fn lowers_glob_and_reexport() {
    use biwac_ast::Visibility;
    let src = "import a::b;\npub import a::b;\nimport a::*;\npub(package) import super::*;\n";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(parse_errors(src).is_empty(), "{:?}", parse_errors(src));
    let imports: Vec<_> = ast
        .globals
        .iter()
        .map(|g| match g {
            Globals::Import(i) => i,
            g => panic!("{g:?}"),
        })
        .collect();
    let shape: Vec<(bool, usize, bool)> = imports
        .iter()
        .map(|i| {
            (
                !matches!(i.vis, Visibility::Private),
                i.path.segments.len(),
                i.glob,
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            (false, 2, false),
            (true, 2, false),
            (false, 1, true),
            (true, 0, true)
        ]
    );
    assert!(matches!(imports[3].vis, Visibility::Package(_)));
}

// ── 演算子 (`docs/operators.md`) ─────────────────────────────────────────────

/// 式を括弧付きの文字列にする。優先順位と結合を見るのに使う。
fn render(e: &Exprs) -> String {
    match e {
        Exprs::Binary(b) => format!("({} {} {})", render(&b.left), b.op, render(&b.right)),
        Exprs::Unary(u) => format!("({}{})", u.op, render(&u.right)),
        Exprs::Cast(c) => format!("({} as {:?})", render(&c.expr), c.typ.val),
        Exprs::Primary(Primary::Literal(biwac_ast::Literal::Integer(i))) => i.val.to_string(),
        Exprs::Primary(Primary::Literal(biwac_ast::Literal::Bool(b))) => {
            if b.val { "T" } else { "F" }.to_string()
        }
        other => panic!("unexpected expression: {other:#?}"),
    }
}

fn tail_of(src: &str) -> String {
    let (ast, errors) = lower(&format!("fn f() -> Int {{ {src} }}"));
    assert!(errors.is_empty(), "{src}: unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    render(f.expr.as_ref().expect("a tail expression"))
}

#[test]
fn operators_follow_the_compiler_precedence() {
    assert_eq!("(T || (F && T))", tail_of("TRUE || FALSE && TRUE"));
    assert_eq!("((1 < 2) && (!(!F)))", tail_of("1 < 2 && !!FALSE"));
    assert_eq!("(1 | (2 ^ (3 & 4)))", tail_of("1 | 2 ^ 3 & 4"));
    assert_eq!("((1 << (2 + 3)) & 4)", tail_of("1 << 2 + 3 & 4"));
    assert_eq!("((1 >> 2) >> 3)", tail_of("1 >> 2 >> 3"));
    assert_eq!("((1 & 2) == 0)", tail_of("1 & 2 == 0"));
    assert_eq!("((-1) as Primitive(Uint))", tail_of("-1 as Uint"));
    assert_eq!("(1 + (2 as Primitive(Float)))", tail_of("1 + 2 as Float"));
    assert_eq!(
        "((1 as Primitive(Int)) as Primitive(Float))",
        tail_of("1 as Int as Float")
    );
}

#[test]
fn chained_comparisons_are_parse_errors() {
    for src in [
        "fn f() -> Bool { 1 < 2 < 3 }",
        "fn f() -> Bool { 1 == 2 != 3 }",
        "fn f() -> Bool { 1 < 2 == TRUE }",
    ] {
        let errs = parse_errors(src);
        assert!(
            errs.iter().any(|e| e.contains("cannot be chained")),
            "{src}: {errs:?}"
        );
    }
    assert!(parse_errors("fn f() -> Bool { (1 < 2) == TRUE }").is_empty());
}

#[test]
fn lowers_compound_assignments() {
    let (ast, errors) = lower(
        "fn f() { x += 1; x -= 1; x *= 2; x /= 2; x %= 3; x &= 1; x |= 2; x ^= 3; x <<= 1; x >>= 1; x = 0; a.b += 1; }",
    );
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    let ops: Vec<String> = f
        .stmts
        .iter()
        .map(|s| match s {
            Stmt::Assign(a) => a.op.map(|o| o.to_string()).unwrap_or("=".into()),
            other => panic!("not an assignment: {other:#?}"),
        })
        .collect();
    assert_eq!(
        ops,
        ["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "=", "+"]
    );
}

#[test]
fn lowers_operators_in_scene_code() {
    use biwac_ast::{NovelContent, NovelStmt};
    let src = "scene s(g: G) -> G {{\n    #n <<= 1\n    #if a && !b {\n        $(8 >> 1)>>\n    }\n    #endscene g\n}}\n";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected a scene, got {:?}", ast.globals[0]);
    };
    let Some(NovelStmt::Assign(a)) = scene.stmts.first() else {
        panic!("expected an assignment: {:#?}", scene.stmts);
    };
    assert_eq!(a.op.map(|o| o.to_string()).as_deref(), Some("<<"));
    let Some(NovelStmt::If(i)) = scene.stmts.get(1) else {
        panic!("expected an if: {:#?}", scene.stmts);
    };
    // `$(8 >> 1)` は右シフトの式、行末の `>>` は待ち。
    let pushed: Vec<_> = i
        .then
        .stmts
        .iter()
        .filter_map(|s| match s {
            NovelStmt::ContentPush(NovelContent::Expr { expr, .. }) => Some(render(expr)),
            _ => None,
        })
        .collect();
    assert_eq!(pushed, ["(8 >> 1)"]);
    assert!(
        i.then
            .stmts
            .iter()
            .any(|s| matches!(s, NovelStmt::ContentFlushAndWait(_)))
    );
}

// ── scene の連結 `-->` (`docs/scene-chain.md`) ───────────────────────────────

fn path_name(e: &Exprs) -> String {
    match e {
        Exprs::Primary(Primary::Variable(biwac_ast::Variable::Path(p))) => {
            format!("{:?}", p.segments.len())
        }
        other => panic!("not a path: {other:#?}"),
    }
}

#[test]
fn scene_chain_expression_is_the_weakest_and_left_associative() {
    let (ast, errors) = lower("fn f() { run(a --> b --> c); }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected fn def");
    };
    let Some(Stmt::Expr(e)) = f.stmts.first() else {
        panic!("expected an expression statement");
    };
    let Exprs::Primary(Primary::Call(call)) = &e.expr else {
        panic!("expected a call");
    };
    // (a --> b) --> c
    let Exprs::Binary(outer) = &call.args[0] else {
        panic!("expected a binary expression: {:#?}", call.args[0]);
    };
    assert_eq!(outer.op, biwac_ast::BinOperator::SceneChain);
    assert!(matches!(&*outer.left, Exprs::Binary(b) if b.op == biwac_ast::BinOperator::SceneChain));

    // `||` より弱い。
    assert_eq!("((T || F) --> 1)", tail_of("TRUE || FALSE --> 1"));
    // `-->` は空白が無くても 1 つの記号 (`-` と `->` に切らない)。
    assert_eq!("(1 --> 2)", tail_of("1-->2"));
}

#[test]
fn lowers_scene_goto_statement() {
    use biwac_ast::NovelStmt;
    let src = "scene s(g: G) -> G {{\n    #if done(g) {\n        #--> s2 --> s3\n    }\n    #endscene g\n}}\n";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected a scene");
    };
    let Some(NovelStmt::If(i)) = scene.stmts.first() else {
        panic!("expected an if: {:#?}", scene.stmts);
    };
    let Some(NovelStmt::SceneGoto(g)) = i.then.stmts.first() else {
        panic!("expected `#-->`: {:#?}", i.then.stmts);
    };
    assert!(matches!(&g.expr, Exprs::Binary(b) if b.op == biwac_ast::BinOperator::SceneChain));
}

#[test]
fn lowers_scene_defined_by_a_chain() {
    let (ast, errors) =
        lower("scene story = prologue --> chapter::one --> ending;\nstruct After {}");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(ast.globals.len(), 2, "{:#?}", ast.globals);
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected a scene");
    };
    let parts = scene.chain.as_ref().expect("a chain");
    let lens: Vec<String> = parts.iter().map(path_name).collect();
    assert_eq!(lens, ["1", "2", "1"]);
    assert!(scene.stmts.is_empty());
}

#[test]
fn lowers_for_break_and_continue() {
    let (ast, errors) = lower("fn f() { for x in v { if x { break; } continue; } }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected a function");
    };
    let [Stmt::For(for_stmt)] = f.stmts.as_slice() else {
        panic!("expected a for statement: {:#?}", f.stmts);
    };
    assert!(matches!(
        for_stmt.stmts.stmts.as_slice(),
        [Stmt::If(_), Stmt::Continue(_)]
    ));
}

#[test]
fn lowers_associated_types() {
    let src = "trait It { type Item; type Iter: A && B; fn next(self) -> Self::Iter::Item; }\n\
               impl X: It { type Item = Int; type Iter = Y; fn next(self) -> Int { 1 } }";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::TraitDef(t) = &ast.globals[0] else {
        panic!("expected a trait");
    };
    assert_eq!(t.assoc_tys.len(), 2);
    assert_eq!(t.assoc_tys[1].bounds.len(), 2);
    let biwac_ast::RetTypRepr::Typ(rty) = &t.items[0].rtype else {
        panic!("no return type");
    };
    assert!(
        matches!(&rty.val, biwac_ast::TypReprVal::SelfProj(p) if p.names.len() == 2),
        "{rty:?}"
    );
    let Globals::ImplBlock(i) = &ast.globals[1] else {
        panic!("expected an impl");
    };
    assert_eq!(i.assoc_tys.len(), 2);
}

#[test]
fn lowers_novel_for_break_and_continue() {
    use biwac_ast::NovelStmt;
    let src = "scene s(g: G) -> G {{\n    #for x in items() {\n        #if x {\n            #continue\n        }\n        #break\n    }\n    #endscene g\n}}\n";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected a scene");
    };
    let Some(NovelStmt::For(f)) = scene.stmts.first() else {
        panic!("expected a for: {:#?}", scene.stmts);
    };
    assert!(matches!(
        f.body.stmts.as_slice(),
        [NovelStmt::If(_), NovelStmt::Break(_)]
    ));
}

#[test]
fn lowers_variadic_arguments_and_spreads() {
    let src = "fn f(a: Int, xs: Int...) -> Int { g(a, xs...) }\n\
               impl X { fn m(self, ys: Y...) {} }\n\
               fn h() { let k: fn(Int, String...) -> Int = f; let l = fn(zs: Int...) { 1 }; }";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected a function");
    };
    assert_eq!(f.args.args.len(), 2);
    assert!(f.args.variadic.is_some());
    let Some(Exprs::Primary(Primary::Call(call))) = f.expr.as_ref() else {
        panic!("expected a call: {:#?}", f.expr);
    };
    assert_eq!(call.args.len(), 2);
    assert!(call.spread.is_some());

    let Globals::ImplBlock(i) = &ast.globals[1] else {
        panic!("expected an impl");
    };
    assert!(i.methods[0].args.variadic.is_some());

    let Globals::FnDef(h) = &ast.globals[2] else {
        panic!("expected a function");
    };
    let [Stmt::VarDecl(k), Stmt::VarDecl(l)] = h.stmts.as_slice() else {
        panic!("expected two lets: {:#?}", h.stmts);
    };
    let biwac_ast::TypDecl::Typ(typ) = &k.typ else {
        panic!("no type annotation: {:?}", k.typ);
    };
    assert!(
        matches!(&typ.val, biwac_ast::TypReprVal::Fn(t) if t.variadic && t.args.len() == 2),
        "{typ:?}"
    );
    assert!(
        matches!(&l.init, Exprs::Primary(Primary::FnLiteral(lit)) if lit.variadic.is_some()),
        "{:?}",
        l.init
    );
}

#[test]
fn lowers_spread_in_novel_command() {
    let src = "scene s(g: G) -> G {{\n    #let v = vec(\n        1,\n        xs...)\n    #endscene g\n}}\n";
    let (_ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[test]
fn lowers_dyn_types() {
    let src = "fn f(s: dyn Shape, c: dyn Conv[Int]) -> dyn Shape { s as dyn Shape }\n\
               struct H { v: Vec[dyn Shape] }";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected a function");
    };
    assert!(
        matches!(&f.args.args[0].typ.val, biwac_ast::TypReprVal::Dyn(d) if d.genargs.is_none()),
        "{:?}",
        f.args.args[0].typ
    );
    assert!(
        matches!(&f.args.args[1].typ.val, biwac_ast::TypReprVal::Dyn(d) if d.genargs.as_ref().is_some_and(|g| g.len() == 1)),
        "{:?}",
        f.args.args[1].typ
    );
    assert!(matches!(
        &f.rtype,
        biwac_ast::RetTypRepr::Typ(t) if matches!(t.val, biwac_ast::TypReprVal::Dyn(_))
    ));
}

#[test]
fn lowers_dyn_in_novel_command() {
    let src = "scene s(g: G) -> G {{\n    #let d: dyn Shape = sq\n    #endscene g\n}}\n";
    let (_ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[test]
fn lowers_select_in_scene() {
    let src = "scene s(g: G) -> G {{\n    どっち?\n    #select {\n        \"はい\" => {\n            a >>\n            #--> next\n        }\n        // コメント\n        label(1) => {\n            b >>\n        }\n    }\n    c >>\n    #endscene g\n}}\n";
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let biwac_ast::Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected a scene");
    };
    let select = scene
        .stmts
        .iter()
        .find_map(|s| match s {
            biwac_ast::NovelStmt::Select(s) => Some(s),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no select statement: {:#?}", scene.stmts));
    assert_eq!(select.arms.len(), 2);
    assert_eq!(select.arms[0].body.stmts.len(), 3);
}

#[test]
fn lowers_attributes_and_native_items() {
    let src = r#"[[lang="array"]]
[[native(arch="wasm")]]
pub(package) type Array[T] = {{
  (array (mut i32))
}};

[[native(arch="wasm")]]
fn sys_now() -> Uint {{
  call $sys_now
}}

[[native(arch="wasm")]]
{{
  (import "env" "x" (func $x))
}}

[[serialize]]
pub struct P { x: Int }

impl P {
  [[native(arch="wasm")]]
  fn raw(self) -> Uint {{
    local.get 0
  }}
}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::TypeDef(TypeDef::NativeTypeAlias(array)) = &ast.globals[0] else {
        panic!("expected a native type, got {:?}", ast.globals[0]);
    };
    // 中身は実コンパイラの `DslLiteral` と同じく `{{` の直後から `}}` の直前まで。
    assert_eq!(array.native, "\n  (array (mut i32))\n");
    assert_eq!(array.attrs.iter().count(), 2);
    let Globals::NativeFnDef(f) = &ast.globals[1] else {
        panic!("expected a native fn, got {:?}", ast.globals[1]);
    };
    assert_eq!(f.native, "\n  call $sys_now\n");
    assert!(matches!(ast.globals[2], Globals::NativeCode(_)));
    let Globals::TypeDef(TypeDef::Struct(p)) = &ast.globals[3] else {
        panic!("expected a struct");
    };
    assert_eq!(p.attrs.iter().count(), 1);
    let Globals::ImplBlock(imp) = &ast.globals[4] else {
        panic!("expected an impl block");
    };
    assert_eq!(imp.native_methods.len(), 1);
}

#[test]
fn match_with_bare_arms_and_nested_if_is_a_tail_expression() {
    let src = r#"
fn f(o: Option[Int], c: Bool) -> Int {
  match o {
    Some(v) => {
      if c { v } else { if v > 0 { 1 } else { 2 } }
    },
    None => 0,
  }
}
"#;
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected FnDef");
    };
    assert!(f.stmts.is_empty());
    assert!(matches!(f.expr, Some(Exprs::Primary(Primary::Match(_)))));
}

#[test]
fn value_match_in_a_statement_block_is_an_expression_statement() {
    let src = r#"
fn f(r: Result[Int, Int]) {
  while c() {
    match r {
      Ok(v) => push(v),
      Err(e) => fail(e),
    };
  }
}
"#;
    let (_ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[test]
fn lowers_return_statements() {
    let (ast, errors) = lower("fn f(x: Int) -> Int { if x > 0 { return 1; } 0 }");
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::FnDef(f) = &ast.globals[0] else {
        panic!("expected FnDef");
    };
    let Stmt::If(i) = &f.stmts[0] else {
        panic!("expected an if statement");
    };
    assert!(matches!(i.then.stmts[0], Stmt::Return(_)));
}

/// std と example のすべてのファイルが、構文エラーも lowering の誤りも無く読める
/// (実コンパイラが読めるものはここでも読める)。
#[test]
fn std_and_example_sources_parse_and_lower_cleanly() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let mut files = Vec::new();
    for dir in ["library/std/src", "examples/example/src"] {
        collect_biwa_files(&root.join(dir), &mut files);
    }
    assert!(
        !files.is_empty(),
        "no sources found under {}",
        root.display()
    );
    let mut problems = Vec::new();
    for path in files {
        let src = biwac_base::normalize_newlines(std::fs::read_to_string(&path).unwrap());
        let parsed = parse(&src);
        for e in &parsed.errors {
            problems.push(format!("{}:{}: {}", path.display(), e.start, e.message));
        }
        let (_ast, errors) = lower(&src);
        for e in errors {
            problems.push(format!("{}: {e:?}", path.display()));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn collect_biwa_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_biwa_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "biwa") {
            out.push(path);
        }
    }
}

/// scene の `#if .. } else if .. } else { .. }` は、`else { #if .. }` の入れ子に組み直す
/// (`biwac_novel_parser` と同じ形)。
#[test]
fn lowers_novel_else_if_chain() {
    let src = r#"
scene main(g: MyGame) -> MyGame {{
    #if a {
        x
    } else if f(
        b) {
        y
    } else {
        z
    }
    #endscene g
}}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let (ast, errors) = lower(src);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let Globals::NovelScene(scene) = &ast.globals[0] else {
        panic!("expected NovelScene, got {:?}", ast.globals[0]);
    };
    let biwac_ast::NovelStmt::If(first) = &scene.stmts[0] else {
        panic!("expected if, got {:?}", scene.stmts[0]);
    };
    let els = first.els.as_ref().expect("else");
    let [biwac_ast::NovelStmt::If(second)] = els.stmts.as_slice() else {
        panic!("else should hold one if: {els:?}");
    };
    let last = second.els.as_ref().expect("final else");
    assert!(!last.stmts.iter().any(|s| matches!(s, biwac_ast::NovelStmt::If(_))));
}

/// `}` の行には `else` しか書けない。
#[test]
fn text_after_a_novel_closing_brace_is_an_error() {
    let src = "scene main(g: MyGame) -> MyGame {{\n    #if a {\n        x\n    } ほげ\n    #endscene g\n}}\n";
    assert!(!parse(src).errors.is_empty());
}
