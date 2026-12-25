//! 整形の規則 (`docs/formatter.md`) のテスト。

use biwafmt::{FormatError, Settings, format_source};

fn fmt_w(src: &str, indent_width: usize) -> String {
    format_source(src, &Settings { indent_width }).unwrap_or_else(|e| panic!("{e}\n---\n{src}"))
}

fn fmt(src: &str) -> String {
    fmt_w(src, 4)
}

/// 整形結果が期待どおりで、もう一度かけても変わらないこと。
fn check(src: &str, expected: &str) {
    let out = fmt(src);
    assert_eq!(expected, out, "\n--- got ---\n{out}");
    assert_eq!(expected, fmt(&out), "not idempotent");
}

#[test]
fn reindents_blocks() {
    check(
        "fn f() {\n  if a {\n  b();\n  }\n}\n",
        "fn f() {\n    if a {\n        b();\n    }\n}\n",
    );
}

#[test]
fn indent_width_from_settings() {
    assert_eq!(
        "fn f() {\n  g();\n}\n",
        fmt_w("fn f() {\n        g();\n}\n", 2)
    );
}

#[test]
fn spaces_inside_a_line() {
    check(
        "fn  f( x :Int,y: Int )->Int{x+y}\n",
        "fn f(x: Int, y: Int) -> Int { x + y }\n",
    );
    check("fn f() {}\n", "fn f() {}\n");
    check(
        "pub(package) fn f[T](x: Vec[T]) {}\n",
        "pub(package) fn f[T](x: Vec[T]) {}\n",
    );
    check(
        "fn f() { let x = -a; let y = !b; }\n",
        "fn f() { let x = -a; let y = !b; }\n",
    );
    check("fn f() { g(xs...); }\n", "fn f() { g(xs...); }\n");
    check("fn f() { a::b::c(); }\n", "fn f() { a::b::c(); }\n");
}

#[test]
fn fn_literal_has_no_space_before_paren() {
    check(
        "fn f() { g(fn (x: Int) { x }); }\n",
        "fn f() { g(fn(x: Int) { x }); }\n",
    );
}

#[test]
fn attributes_are_tight() {
    check(
        "[[native(arch = \"wasm\")]]\nfn f() {{\n  (i32.const 1)\n}}\n",
        "[[native(arch=\"wasm\")]]\nfn f() {{\n  (i32.const 1)\n}}\n",
    );
}

#[test]
fn struct_literal_and_blocks_are_padded() {
    check(
        "fn f() -> S { S {a = 1, b = 2} }\n",
        "fn f() -> S { S { a = 1, b = 2 } }\n",
    );
}

#[test]
fn adjacent_braces_keep_a_space() {
    // `}}` / `{{` にすると別のトークンになる。
    check(
        "fn f() -> Int { if a { 1 } else { if b { 2 } else { 3 } } }\n",
        "fn f() -> Int { if a { 1 } else { if b { 2 } else { 3 } } }\n",
    );
}

#[test]
fn trailing_comment_has_one_space() {
    check(
        "fn f() {\n    g();    // c   \n}\n",
        "fn f() {\n    g(); // c\n}\n",
    );
}

#[test]
fn adds_trailing_comma_to_multiline_lists() {
    check(
        "struct S {\n    a: Int,\n    b: Int\n}\n",
        "struct S {\n    a: Int,\n    b: Int,\n}\n",
    );
    check(
        "fn f() {\n    g(\n        a,\n        b\n    );\n}\n",
        "fn f() {\n    g(\n        a,\n        b,\n    );\n}\n",
    );
}

#[test]
fn keeps_no_trailing_comma_when_the_closer_follows_the_last_item() {
    check(
        "fn f() {\n    g(a,\n        b);\n}\n",
        "fn f() {\n    g(a,\n        b);\n}\n",
    );
}

#[test]
fn no_trailing_comma_after_varargs() {
    check(
        "fn f(\n    a: Int,\n    xs: Int...\n) {}\n",
        "fn f(\n    a: Int,\n    xs: Int...\n) {}\n",
    );
}

#[test]
fn removes_trailing_comma_in_one_line_lists() {
    check("fn f() { g(a, b,); }\n", "fn f() { g(a, b); }\n");
    check(
        "fn f() { match x { A => { a(); }, B => {}, } }\n",
        "fn f() { match x { A => { a(); }, B => {} } }\n",
    );
}

#[test]
fn match_arms_with_blocks_get_commas() {
    check(
        "fn f() {\n    match x {\n        A => {\n            a();\n        }\n        B => b(),\n        C => {}\n    }\n}\n",
        "fn f() {\n    match x {\n        A => {\n            a();\n        },\n        B => b(),\n        C => {},\n    }\n}\n",
    );
}

#[test]
fn leading_dot_moves_to_the_end_of_the_previous_line() {
    check(
        "fn f() -> B {\n    B::new()\n        .a(1) // one\n        .b(2)\n}\n",
        "fn f() -> B {\n    B::new().\n        a(1). // one\n        b(2)\n}\n",
    );
}

#[test]
fn chain_continuation_is_one_level_deeper() {
    check(
        "fn f() -> B {\n    B::new().\n    a(1).\n            b(2)\n}\n",
        "fn f() -> B {\n    B::new().\n        a(1).\n        b(2)\n}\n",
    );
}

#[test]
fn chain_started_on_an_opener_line_stays_at_the_bracket_level() {
    check(
        "fn f() -> B {\n    x.child(Box::new().\n        a(1).\n        b(2)).\n        c()\n}\n",
        "fn f() -> B {\n    x.child(Box::new().\n        a(1).\n        b(2)).\n        c()\n}\n",
    );
}

#[test]
fn chain_after_a_closer_line_is_one_level_deeper() {
    check(
        "fn f() -> B {\n    g(fn(x: Int) {\n        h(x);\n    }).\n    a()\n}\n",
        "fn f() -> B {\n    g(fn(x: Int) {\n        h(x);\n    }).\n        a()\n}\n",
    );
}

#[test]
fn several_openers_on_one_line_add_one_level() {
    check(
        "fn f() {\n    g(h(\n            a,\n        ));\n}\n",
        "fn f() {\n    g(h(\n        a,\n    ));\n}\n",
    );
}

#[test]
fn binary_operator_at_line_end_continues() {
    check(
        "fn f() -> Bool {\n    a &&\n    b\n}\n",
        "fn f() -> Bool {\n    a &&\n        b\n}\n",
    );
}

#[test]
fn comment_lines_follow_the_next_line() {
    check(
        "fn f() {\n// a\n    g();\n        // b\n}\n",
        "fn f() {\n    // a\n    g();\n    // b\n}\n",
    );
}

#[test]
fn blank_lines_are_kept_except_around_braces_and_inside_expressions() {
    check(
        "\n\nfn f() {\n\n    a();\n\n\n    b();\n\n}\n\n\nfn g() {\n    h(\n        x,\n\n\n        y,\n    );\n}\n\n\n",
        "fn f() {\n    a();\n\n\n    b();\n}\n\n\nfn g() {\n    h(\n        x,\n\n        y,\n    );\n}\n",
    );
}

#[test]
fn removes_trailing_whitespace_and_tabs() {
    check("fn f() {\n\tg();   \n}\n", "fn f() {\n    g();\n}\n");
}

#[test]
fn else_if_chain() {
    check(
        "fn f(x: Int) -> Int {\nif x == 0 { 1 } else if x == 1 {\n2\n} else {\n3\n}\n}\n",
        "fn f(x: Int) -> Int {\n    if x == 0 { 1 } else if x == 1 {\n        2\n    } else {\n        3\n    }\n}\n",
    );
}

#[test]
fn native_body_is_shifted_with_its_opener() {
    check(
        "impl A {\n  [[native(arch=\"wasm\")]]\n  fn f() -> Int {{\n    (i32.const 1)\n      (drop)\n  }}\n}\n",
        "impl A {\n    [[native(arch=\"wasm\")]]\n    fn f() -> Int {{\n      (i32.const 1)\n        (drop)\n    }}\n}\n",
    );
}

#[test]
fn prose_keeps_text_beyond_the_indentation() {
    // 深さ 1 の地の文は、行頭の 4 文字までがインデント。それより多い空白と行末の空白は本文。
    check(
        "scene s(g: G) -> G {{\n  一行目。  \n        字下げ $red(\"x\") >>\n}}\n",
        "scene s(g: G) -> G {{\n    一行目。  \n        字下げ $red(\"x\") >>\n}}\n",
    );
}

#[test]
fn prose_indentation_follows_blocks() {
    check(
        "scene s(g: G) -> G {{\n#if a {\nなか\n      浅い\n          もっと\n}\n  @biwa せりふ\n}}\n",
        "scene s(g: G) -> G {{\n    #if a {\n        なか\n        浅い\n          もっと\n    }\n    @biwa せりふ\n}}\n",
    );
}

#[test]
fn prose_with_indent_width_2() {
    // 幅 2 では、深さ 1 のインデントは 2 文字。4 文字の行の残り 2 文字は本文。
    assert_eq!(
        "scene s(g: G) -> G {{\n    字下げ\n  ふつう\n}}\n",
        fmt_w("scene s(g: G) -> G {{\n    字下げ\n ふつう\n}}\n", 2)
    );
}

#[test]
fn command_continuation_lines_are_reindented() {
    check(
        "scene s(g: G) -> G {{\n    #g.play(\n  a,\n  b)\n    テキスト\n}}\n",
        "scene s(g: G) -> G {{\n    #g.play(\n        a,\n        b)\n    テキスト\n}}\n",
    );
}

#[test]
fn syntax_errors_are_not_formatted() {
    assert!(matches!(
        format_source("fn f( {\n", &Settings::default()),
        Err(FormatError::Syntax(_))
    ));
}

#[test]
fn crlf_is_normalized() {
    assert_eq!("fn f() {}\n", fmt("fn f() {}\r\n"));
}

#[test]
fn scene_else_if_chain() {
    check(
        "scene s(g: G) -> G {{\n#if a {\nいち\n}   else   if f(\n  b) {\nに\n  // c\n\n} else {\n            さん\n}\n}}\n",
        "scene s(g: G) -> G {{\n    #if a {\n        いち\n    } else if f(\n        b) {\n        に\n        // c\n    } else {\n            さん\n    }\n}}\n",
    );
}

#[test]
fn block_opened_on_a_continuation_line_is_based_on_the_statement() {
    check(
        "fn f() {\n    if g(\n        a) {\n        h();\n    }\n}\n",
        "fn f() {\n    if g(\n        a) {\n        h();\n    }\n}\n",
    );
}
