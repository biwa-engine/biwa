//! `$` 埋め込み式の読み取り。
//!
//! 生テキストの断片と式にどう切り分けられるかを、AST の形で見る。

use biwac_ast::NovelStmt;
use biwac_base::{IdentInterner, ModId};
use biwac_span::Span;

use crate::{NovelParseError, NovelSourceStream};

/// scene の DSL 本文を読み、statement の列にする。
fn parse(src: &str) -> Result<Vec<NovelStmt>, NovelParseError> {
    let mut interner = IdentInterner::new();
    let span = Span::new(ModId::new_in_self(0), 0, src.len());
    NovelSourceStream::new(src, span, &mut interner, 4).parse()
}

/// 出力されるテキストと式を、見分けやすい形に潰す。
///
/// 式は中身まで見ずに `$` として扱う。
/// 切り分けの位置が合っているかだけをこのテストで確かめたい。
fn shape(src: &str) -> Vec<String> {
    parse(src)
        .expect("should parse")
        .into_iter()
        .filter_map(|s| match s {
            NovelStmt::ContentPush(biwac_ast::NovelContent::Text { text, .. }) => {
                Some(format!("text({text})"))
            }
            NovelStmt::ContentPush(biwac_ast::NovelContent::Expr { .. }) => {
                Some("expr".to_string())
            }
            NovelStmt::ContentFlushAndWait(_) => Some("wait".to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn plain_text_is_one_write() {
    assert_eq!(vec!["text(こんにちは\n)"], shape("こんにちは\n"));
}

#[test]
fn wait_only_line_writes_nothing() {
    assert_eq!(vec!["wait"], shape(">>\n"));
}

#[test]
fn embedded_expression_splits_the_line() {
    assert_eq!(
        vec!["text(私は)", "expr", "text(です。\n)"],
        shape("私は$name()です。\n")
    );
}

#[test]
fn parenthesized_form() {
    assert_eq!(
        vec!["text(HP は )", "expr", "text( です。\n)"],
        shape("HP は $(player.hp) です。\n")
    );
}

#[test]
fn method_chain() {
    assert_eq!(
        vec!["expr", "text(\n)"],
        shape("$blue(bold(italic(\"琵琶\")))\n")
    );
    assert_eq!(vec!["expr", "text(\n)"], shape("$a.b().c()\n"));
    assert_eq!(vec!["expr", "text(\n)"], shape("$(x).y()\n"));
}

#[test]
fn parens_inside_a_string_do_not_close_the_expression() {
    // `")"` の中の括弧を数えると、ここで範囲が壊れる。
    assert_eq!(vec!["expr", "text( です\n)"], shape("$f(\")\") です\n"));
}

#[test]
fn escaped_dollar_is_literal() {
    assert_eq!(vec!["text(100$ です\n)"], shape("100\\$ です\n"));
}

#[test]
fn backslash_before_anything_else_is_kept() {
    assert_eq!(vec!["text(a\\b\n)"], shape("a\\b\n"));
}

#[test]
fn wait_after_an_expression() {
    assert_eq!(
        vec!["text(私は)", "expr", "text(です。\n)", "wait"],
        shape("私は$name()です。>>\n")
    );
}

#[test]
fn broken_forms_are_rejected() {
    // 呼び出しで終わらない
    assert!(matches!(
        parse("$player.hp です\n"),
        Err(NovelParseError::EmbeddedExpressionMustEndWithCall { .. })
    ));
    // 括弧が閉じない
    assert!(matches!(
        parse("$f(\"x\" です\n"),
        Err(NovelParseError::EmbeddedExpressionNotClosed { .. })
    ));
    // `$` の後ろが式でない
    assert!(matches!(
        parse("100$ です\n"),
        Err(NovelParseError::EmbeddedExpressionExpected { .. })
    ));
}

// ---- 行コメントと文字列 ----
//
// どこからがコメントかは行を頭から走査して決める (`crate::scan`)。
// 状態を持たずに最初の `//` で切ると、文字列の中で割れる。

#[test]
fn a_comment_marker_inside_an_embedded_string_is_not_a_comment() {
    assert_eq!(
        vec!["expr", "text(\n)"],
        shape("$gray(\"// コメントも書けるよ\")\n")
    );
}

#[test]
fn a_real_comment_after_an_embedded_string_still_ends_the_line() {
    assert_eq!(
        vec!["expr", "text(\n)"],
        shape("$gray(\"// not\") // ここはコメント\n")
    );
}

#[test]
fn a_quote_in_prose_does_not_open_a_string() {
    // 地の文の `"` はただの文字である。文字列と見てしまうと、
    // 後ろの `//` がコメントだと分からなくなる。
    assert_eq!(
        vec!["text(彼は \"そうだ\" と言った\n)"],
        shape("彼は \"そうだ\" と言った // コメント\n")
    );
}

#[test]
fn a_comment_marker_inside_a_command_string_is_not_a_comment() {
    // `#` 行は行全体がコードなので、文字列の中だけが守られる。
    assert_eq!(vec!["text(ok\n)"], shape("#let x = \"//\"\nok\n"));
}

// ---- 文字列リテラルのエスケープ ----

/// 埋め込み式の中に 1 つだけある文字列リテラルの値を取り出す。
fn embedded_string(src: &str) -> String {
    use biwac_ast::{Exprs, Literal, Primary};

    for stmt in parse(src).expect("should parse") {
        let NovelStmt::ContentPush(biwac_ast::NovelContent::Expr { expr, .. }) = stmt else {
            continue;
        };
        let Exprs::Primary(Primary::Call(call)) = expr else {
            continue;
        };
        if let Some(Exprs::Primary(Primary::Literal(Literal::String(s)))) = call.args.first() {
            return s.val.clone();
        }
    }
    panic!("no string literal in an embedded expression: {src:?}");
}

#[test]
fn escapes_are_expanded_in_an_embedded_string() {
    // `"` を含む文字列が書けるようになった。
    assert_eq!(embedded_string("$gray(\"a\\\"b\")\n"), "a\"b");
    // 対応表は biwac_base にあり、通常コード側の字句解析と共有している。
    assert_eq!(embedded_string("$gray(\"a\\nb\")\n"), "a\nb");
    assert_eq!(embedded_string("$gray(\"a\\\\b\")\n"), "a\\b");
    assert_eq!(embedded_string("$gray(\"a\\tb\")\n"), "a\tb");
    // `//` も `'` もそのまま書ける。
    assert_eq!(embedded_string("$gray(\"// it's\")\n"), "// it's");
}

#[test]
fn an_escaped_quote_does_not_end_the_embedded_expression() {
    // `\"` で閉じてしまうと、式の範囲が手前で切れて地の文に漏れる。
    assert_eq!(
        vec!["expr", "text( です。\n)"],
        shape("$gray(\"a\\\"b\") です。\n")
    );
}

#[test]
fn an_unknown_escape_is_rejected() {
    // 黙って `\` を残すと、あとから `\u` のような形を足したときに
    // 既存のコードの意味が変わってしまう。
    assert!(matches!(
        parse("$gray(\"\\u{1F600}\")\n"),
        Err(NovelParseError::UnknownEscape { found: 'u', .. })
    ));
}

// ---- 浮動小数リテラル ----

/// 埋め込み式の関数呼び出しの引数を、リテラルの種類と値の文字列にして取り出す。
fn embedded_args(src: &str) -> Vec<String> {
    use biwac_ast::{Exprs, Literal, Primary};

    for stmt in parse(src).expect("should parse") {
        let NovelStmt::ContentPush(biwac_ast::NovelContent::Expr { expr, .. }) = stmt else {
            continue;
        };
        let Exprs::Primary(Primary::Call(call)) = expr else {
            continue;
        };
        return call
            .args
            .iter()
            .map(|a| match a {
                Exprs::Primary(Primary::Literal(Literal::Float(f))) => format!("float({})", f.val),
                Exprs::Primary(Primary::Literal(Literal::Integer(i))) => format!("int({})", i.val),
                _ => "other".to_string(),
            })
            .collect();
    }
    panic!("no call in an embedded expression: {src:?}");
}

#[test]
fn float_literals_in_code() {
    // scene の中のコード (`$` や `#`) でも `cx(10.0)` のように浮動小数が書ける。
    assert_eq!(
        embedded_args("$f(10.5, 3, 0.25)\n"),
        ["float(10.5)", "int(3)", "float(0.25)"]
    );
    // `#` 行でも読める。
    assert!(parse("#let x = f(54.6875)\nok\n").is_ok());
}

#[test]
fn a_dot_not_followed_by_a_digit_is_not_part_of_a_number() {
    // `1.` の後が数字でなければ浮動小数ではない (メソッド呼び出しなどの区切りのまま)。
    assert_eq!(embedded_args("$f(1)\n"), ["int(1)"]);
    assert!(parse("$f(1).g()\n").is_ok());
}

// ---- 関数型と、任意の式の呼び出し ----

#[test]
fn a_call_on_a_call_in_code_line() {
    use biwac_ast::{Exprs, Primary};

    let stmts = parse("#let n = pick(TRUE)(1)\n").expect("should parse");
    let found = stmts.iter().any(|s| {
        matches!(
            s,
            NovelStmt::VarDecl(v)
                if matches!(&v.init, Exprs::Primary(Primary::Call(_)))
        )
    });
    assert!(found, "expected a call on a call: {stmts:#?}");
}

#[test]
fn a_fn_type_in_code_line() {
    assert!(parse("#let f: fn(Int) -> Int = add_one\n").is_ok());
}

#[test]
fn text_after_an_embedded_call_is_not_an_argument_list() {
    // 埋め込み式は最初の呼び出しの `)` で終わる。
    // 直後の `(..)` は地の文であって、呼び出しの引数ではない。
    assert_eq!(
        vec!["expr", "text((ことのは びわ)\n)"],
        shape("$name()(ことのは びわ)\n")
    );
}

#[test]
fn a_fn_literal_in_code_line() {
    use biwac_ast::{Exprs, Primary};

    let stmts = parse("#let f = fn(x) { x * 2 }\n").expect("should parse");
    let found = stmts.iter().any(|s| {
        matches!(
            s,
            NovelStmt::VarDecl(v)
                if matches!(&v.init, Exprs::Primary(Primary::FnLiteral(_)))
        )
    });
    assert!(found, "expected a fn literal: {stmts:#?}");
}

/// scene の `$` の式でも、同じ優先順位の二項演算子は左結合である (issue #33)。
mod binary_operator_associativity {
    use biwac_ast::{BinOperator, Exprs, Literal, NovelContent, NovelStmt, Primary};

    /// `$(<expr>)` を読み、式を括弧付きの文字列にする。
    fn parse_expr(expr: &str) -> String {
        let stmts = super::parse(&format!("$({expr})\n")).expect("should parse");
        let expr = stmts
            .iter()
            .find_map(|s| match s {
                NovelStmt::ContentPush(NovelContent::Expr { expr, .. }) => Some(expr),
                _ => None,
            })
            .expect("an embedded expression");
        render(expr)
    }

    fn render(e: &Exprs) -> String {
        match e {
            Exprs::Binary(b) => {
                let op = b.op;
                format!("({} {op} {})", render(&b.left), render(&b.right))
            }
            Exprs::Unary(u) => format!("({}{})", u.op, render(&u.right)),
            Exprs::Cast(c) => format!("({} as {:?})", render(&c.expr), c.typ.val),
            Exprs::Primary(Primary::Literal(Literal::Integer(i))) => i.val.to_string(),
            Exprs::Primary(Primary::Literal(Literal::Bool(b))) => {
                if b.val { "T" } else { "F" }.to_string()
            }
            other => panic!("unexpected expression: {other:#?}"),
        }
    }

    #[test]
    fn scene_chain_associates_to_the_left_with_the_lowest_precedence() {
        assert_eq!("((1 --> 2) --> 3)", parse_expr("1 --> 2 --> 3"));
        assert_eq!("((1 == 2) --> (3 - 4))", parse_expr("1 == 2 --> 3 - 4"));
    }

    #[test]
    fn operators_of_the_same_precedence_associate_to_the_left() {
        assert_eq!("((10 - 3) - 2)", parse_expr("10 - 3 - 2"));
        assert_eq!("((10 - 2) + 3)", parse_expr("10 - 2 + 3"));
        assert_eq!("((100 / 10) / 5)", parse_expr("100 / 10 / 5"));
        assert_eq!("((20 % 7) * 3)", parse_expr("20 % 7 * 3"));
    }

    #[test]
    fn operators_follow_the_same_precedence_as_ordinary_code() {
        assert_eq!("(T || (F && T))", parse_expr("TRUE || FALSE && TRUE"));
        assert_eq!("((1 < 2) && (!F))", parse_expr("1 < 2 && !FALSE"));
        assert_eq!("(1 | (2 ^ (3 & 4)))", parse_expr("1 | 2 ^ 3 & 4"));
        assert_eq!("((1 << (2 + 3)) & 4)", parse_expr("1 << 2 + 3 & 4"));
        assert_eq!("((1 & 2) == 0)", parse_expr("1 & 2 == 0"));
        assert_eq!("((-1) as Primitive(Uint))", parse_expr("-1 as Uint"));
        assert_eq!(
            "(1 + (2 as Primitive(Float)))",
            parse_expr("1 + 2 as Float")
        );
    }

    #[test]
    fn comparisons_cannot_be_chained() {
        for src in ["1 == 2 != 3", "1 < 2 < 3", "1 < 2 == TRUE"] {
            let e = super::parse(&format!("$({src})\n")).expect_err(src);
            assert!(
                matches!(e, super::NovelParseError::ChainedComparison { .. }),
                "{src}: {e:?}"
            );
        }
    }

    #[test]
    fn precedence_and_parentheses_are_kept() {
        assert_eq!(
            "((10 - (2 * 3)) + (8 / 4))",
            parse_expr("10 - 2 * 3 + 8 / 4")
        );
        assert_eq!("(10 - (3 - 2))", parse_expr("10 - (3 - 2)"));
    }
}

/// 地の文の待ち `>>` と、式の中の右シフト `>>` は紛れない。
///
/// 待ちは地の文の行末でだけ意味を持ち、埋め込み式は必ず `)` で終わるので、
/// 行末の `>>` が式の中に入ることはない。
mod wait_and_shift {
    use super::shape;

    #[test]
    fn shift_inside_an_embedded_expression_is_not_a_wait() {
        assert_eq!(vec!["expr", "text(\n)"], shape("$(8 >> 1)\n"));
        assert_eq!(vec!["text(a)", "expr", "text(b\n)"], shape("a$(8 >> 1)b\n"));
    }

    #[test]
    fn wait_right_after_an_embedded_shift() {
        assert_eq!(vec!["expr", "text(\n)", "wait"], shape("$(8 >> 1)>>\n"));
        assert_eq!(vec!["expr", "text( \n)", "wait"], shape("$(8 >> 1) >>\n"));
    }
}

/// コマンド行 (`#`) の複合代入と論理演算。
mod command_line_operators {
    use biwac_ast::NovelStmt;

    #[test]
    fn compound_assignments() {
        for (src, op) in [
            ("# x += 1\n", "+"),
            ("# x >>= 1\n", ">>"),
            ("# x <<= 2\n", "<<"),
            ("# a.b |= 4\n", "|"),
            ("# x = 1\n", "="),
        ] {
            let stmts = super::parse(src).expect(src);
            let Some(NovelStmt::Assign(a)) = stmts.first() else {
                panic!("{src}: not an assignment: {stmts:#?}");
            };
            assert_eq!(
                a.op.map(|o| o.to_string()).unwrap_or("=".into()),
                op,
                "{src}"
            );
        }
    }

    #[test]
    fn logical_operators_in_an_if_condition() {
        let stmts = super::parse("# if a && !b || c >> 1 == 0 {\nx\n}\n").expect("should parse");
        assert!(
            matches!(stmts.first(), Some(NovelStmt::If(_))),
            "{stmts:#?}"
        );
    }
}

// ---- 空行 ----
//
// 空行は区切りのためだけにあり、改行として表示しない。
// 空白の数 (インデントより多いか少ないか) で結果が変わってはいけない。

#[test]
fn blank_lines_are_ignored() {
    let expected = vec!["text(a\n)", "text(b\n)"];
    assert_eq!(expected, shape("    a\n\n    b\n"));
    assert_eq!(expected, shape("    a\n  \n    b\n"));
    assert_eq!(expected, shape("    a\n    \n    b\n"));
    assert_eq!(expected, shape("    a\n        \t\n    b\n"));
    assert_eq!(expected, shape("    a\n\n\n\n    b\n"));
}

#[test]
fn the_rest_of_the_opening_line_is_not_a_blank_line_of_text() {
    // 本文は `{{` の直後から始まる。`{{` の後ろに空白が残っていても、
    // 最初の行は空行として無視される (example の prologue の先頭に空行が出ていた原因)。
    assert_eq!(vec!["text(Hello\n)"], shape("    \n    Hello\n"));
    assert_eq!(vec!["text(Hello\n)"], shape("\n    Hello\n"));
}

#[test]
fn blank_lines_inside_an_if_block_are_ignored() {
    let stmts =
        parse("    #if x {\n        a\n\n        \n        b\n    }\n").expect("should parse");
    let [NovelStmt::If(if_stmt)] = stmts.as_slice() else {
        panic!("expected one if statement: {stmts:?}");
    };
    assert_eq!(if_stmt.then.stmts.len(), 2, "{:?}", if_stmt.then.stmts);
}

#[test]
fn a_command_continues_over_blank_and_comment_lines() {
    // 継続トークン (`(` `,`) の後ろの空行・コメント行は飛ばして、次の行を続きとして読む。
    for src in [
        "    #f(\n        1,\n\n        2)\n    a\n",
        "    #f(\n        1,\n            \n        2)\n    a\n",
        "    #f(\n        1,\n        // c\n        2)\n    a\n",
        "    #f(\n\n        1,\n        2)\n    a\n",
    ] {
        let stmts = parse(src).expect("should parse");
        let [NovelStmt::Expr(e), NovelStmt::ContentPush(_)] = stmts.as_slice() else {
            panic!("expected a call and one line of text for {src:?}: {stmts:?}");
        };
        let biwac_ast::Exprs::Primary(biwac_ast::Primary::Call(call)) = &e.expr else {
            panic!("expected a call: {e:?}");
        };
        assert_eq!(call.args.len(), 2, "{src:?}");
    }
}

#[test]
fn an_argument_list_that_never_closes_is_an_error() {
    // 以前は `f(1,` のまま閉じたことになり、続く行が地の文になっていた。
    assert!(matches!(
        parse("    #f(\n        1,\n"),
        Err(NovelParseError::InvalidLineEnd { .. })
    ));
    assert!(matches!(
        parse("    #f(1\n    a\n"),
        Err(NovelParseError::InvalidLineEnd { .. })
    ));
}

// ---- 行末コメント ----
//
// 行コメントは行の終わりまでを消すだけで、行 (の改行) は消さない。

#[test]
fn a_trailing_comment_keeps_the_line_break() {
    assert_eq!(vec!["text(a\n)", "text(b\n)"], shape("    a // c\n    b\n"));
    // コメントの前の空白は本文ではない。
    assert_eq!(vec!["text(a\n)"], shape("    a    // c\n"));
    // `>>` の後ろでも同じ。
    assert_eq!(vec!["text(a \n)", "wait"], shape("    a >> // c\n"));
}

#[test]
fn a_wait_only_line_with_a_comment_writes_nothing() {
    assert_eq!(vec!["wait"], shape("    >> // c\n"));
}

// ---- #for / #break / #continue ----

#[test]
fn parses_for_in_scene_code() {
    let stmts = parse("    #for x in items() {\n        #if x {\n            #continue\n        }\n        $(x)\n        #break\n    }\n")
        .expect("should parse");
    let [NovelStmt::For(f)] = stmts.as_slice() else {
        panic!("expected one for statement: {stmts:?}");
    };
    assert!(matches!(
        f.body.stmts.as_slice(),
        [
            NovelStmt::If(_),
            NovelStmt::ContentPush(_),
            NovelStmt::ContentPush(_),
            NovelStmt::Break(_)
        ]
    ));
}

#[test]
fn an_unclosed_for_is_an_error() {
    assert!(parse("    #for x in items() {\n        a\n").is_err());
}

#[test]
fn spread_and_variadic_in_commands() {
    // 展開 `xs...` は最後の実引数で、その後ろに `,` は書けない。
    let stmts = parse("#let v = vec(1,\n    xs...)\n").expect("should parse");
    let [NovelStmt::VarDecl(v)] = stmts.as_slice() else {
        panic!("expected one let: {stmts:?}");
    };
    let biwac_ast::Exprs::Primary(biwac_ast::Primary::Call(call)) = &v.init else {
        panic!("expected a call: {:?}", v.init);
    };
    assert_eq!(call.args.len(), 2);
    assert!(call.spread.is_some());
    assert!(parse("#let v = vec(xs...,)\n").is_err());

    // 関数型と無名関数の可変長引数。
    assert!(parse("#let f: fn(Int...) -> Int = sum\n").is_ok());
    assert!(parse("#let f = fn(xs: Int...) { 1 }\n").is_ok());
    assert!(parse("#let f = fn(xs: Int..., y: Int) { 1 }\n").is_err());
}

#[test]
fn dyn_types_in_commands() {
    let stmts = parse("#let s: dyn Shape = sq\n").expect("should parse");
    let [NovelStmt::VarDecl(v)] = stmts.as_slice() else {
        panic!("expected one let: {stmts:?}");
    };
    let biwac_ast::TypDecl::Typ(ty) = &v.typ else {
        panic!("expected a type annotation: {v:?}");
    };
    assert!(matches!(ty.val, biwac_ast::TypReprVal::Dyn(_)), "{ty:?}");
    assert!(parse("#let c: dyn Conv[Int] = sq\n").is_ok());
    assert!(parse("#let x = s as dyn Shape\n").is_ok());
    assert!(parse("#let x: dyn = s\n").is_err());
}

// ---- #select ----

#[test]
fn select_with_arms() {
    let stmts = parse(
        "    もっと知りたい?\n    #select {\n        \"はい\" => {\n            いいね。 >>\n            #--> next\n        }\n        // コメント\n\n        label(\"いいえ\") => {\n            残念。 >>\n        }\n    }\n    終わり\n",
    )
    .expect("should parse");
    let select = stmts
        .iter()
        .find_map(|s| match s {
            NovelStmt::Select(s) => Some(s),
            _ => None,
        })
        .expect("a select statement");
    assert_eq!(select.arms.len(), 2);
    assert!(matches!(
        select.arms[0].body.stmts.as_slice(),
        [
            NovelStmt::ContentPush(_),
            NovelStmt::ContentFlushAndWait(_),
            NovelStmt::SceneGoto(_)
        ]
    ));
    assert!(matches!(
        select.arms[1].body.stmts.as_slice(),
        [NovelStmt::ContentPush(_), NovelStmt::ContentFlushAndWait(_)]
    ));
    // select の後ろの地の文は select の外。
    assert!(matches!(stmts.last(), Some(NovelStmt::ContentPush(_))));
}

#[test]
fn select_errors() {
    // 腕に `#` は付けない。
    assert!(
        parse("    #select {\n        #\"はい\" => {\n            a\n        }\n    }\n").is_err()
    );
    // 腕でない行。
    assert!(parse("    #select {\n        はい\n    }\n").is_err());
    // 腕が無い。
    assert!(parse("    #select {\n    }\n").is_err());
    // 閉じていない。
    assert!(parse("    #select {\n        \"a\" => {\n            a\n        }\n").is_err());
    // `select` は予約語。
    assert!(parse("    #let select = 1\n").is_err());
}

/// `#if` の `else` / `else if`。`else` は閉じの `}` と同じ行に書く。
mod if_else {
    use super::*;

    /// 文の列を、`if` の入れ子が分かる形に潰す。
    fn outline(stmts: &[NovelStmt]) -> String {
        stmts
            .iter()
            .filter_map(|s| match s {
                NovelStmt::If(i) => Some(format!(
                    "if[{}]{}",
                    outline(&i.then.stmts),
                    i.els
                        .as_ref()
                        .map(|e| format!("else[{}]", outline(&e.stmts)))
                        .unwrap_or_default()
                )),
                NovelStmt::ContentPush(biwac_ast::NovelContent::Text { text, .. }) => {
                    Some(text.trim_end().to_string())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    fn parse_outline(src: &str) -> String {
        outline(&parse(src).unwrap_or_else(|e| panic!("{e:#?}")))
    }

    #[test]
    fn else_block() {
        assert_eq!(
            "if[a]else[b],c",
            parse_outline("#if x {\n    a\n} else {\n    b\n}\nc\n")
        );
    }

    #[test]
    fn else_if_chain() {
        assert_eq!(
            "if[a]else[if[b]else[if[c]else[d]]]",
            parse_outline(
                "#if x {\n    a\n} else if y {\n    b\n} else if z {\n    c\n} else {\n    d\n}\n"
            )
        );
    }

    #[test]
    fn else_if_without_final_else() {
        assert_eq!(
            "if[a]else[if[b]],c",
            parse_outline("#if x {\n    a\n} else if y {\n    b\n}\nc\n")
        );
    }

    /// `else if` の条件式も、継続トークンで次の行へ続けられる。
    #[test]
    fn else_if_condition_continues_over_lines() {
        assert_eq!(
            "if[a]else[if[b]]",
            parse_outline("#if x {\n    a\n} else if f(\n    y) {\n    b\n}\n")
        );
    }

    /// 入れ子の深さに合わせて地の文のインデントを読み飛ばす (`else` の中も `then` と同じ深さ)。
    /// ここでは scene の直下が深さ 1 なので、ブロックの中は 8 文字まで。
    #[test]
    fn prose_indentation_inside_else() {
        assert_eq!(
            "if[a]else[if[b]else[  c]]",
            parse_outline("#if x {\n    a\n} else if y {\n    b\n} else {\n          c\n}\n")
        );
    }

    #[test]
    fn nothing_but_else_after_the_closing_brace() {
        assert!(parse("#if x {\n    a\n} ほげ\n").is_err());
        assert!(parse("#if x {\n    a\n} else {\n    b\n} c\n").is_err());
    }

    /// `else` は `}` と同じ行に書く。次の行の `else` は地の文になる。
    #[test]
    fn else_on_its_own_line_is_prose() {
        assert_eq!("if[a],else {", parse_outline("#if x {\n    a\n}\nelse {\n"));
    }
}

/// 地の文の行頭は、`indent_width` × 深さまでの空白だけを読み飛ばす。それより多い空白は本文になる。
#[test]
fn indentation_beyond_the_indent_width_is_text() {
    let texts = |src: &str, width: usize| -> Vec<String> {
        let mut interner = IdentInterner::new();
        let span = Span::new(ModId::new_in_self(0), 0, src.len());
        NovelSourceStream::new(src, span, &mut interner, width)
            .parse()
            .expect("should parse")
            .into_iter()
            .filter_map(|s| match s {
                NovelStmt::ContentPush(biwac_ast::NovelContent::Text { text, .. }) => Some(text),
                _ => None,
            })
            .collect()
    };
    assert_eq!(vec!["字下げ\n"], texts("    字下げ\n", 4));
    assert_eq!(vec!["  字下げ\n"], texts("    字下げ\n", 2));
    assert_eq!(vec!["字下げ\n"], texts("  字下げ\n", 2));
}
