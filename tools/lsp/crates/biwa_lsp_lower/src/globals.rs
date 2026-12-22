use std::cell::OnceCell;

use biwa_lsp_lexer::SyntaxKind;
use biwac_ast::{
    ArgDecl, ArgDeclList, AttrArg, AttrBody, AttrValue, Attribute, Attrs, EnumDef, FnDef, Globals,
    ImplBlock, ImportDecl, MethodArgDeclList, MethodDef, ModAst, ModDecl, NativeCode, NativeFnDef,
    NativeMethodDef, NativeTypeAlias, NovelScene, StructDef, StructMemberDecl, TraitDef,
    TraitItemArgs, TraitItemDecl, TypeAlias, TypeDef, VariantDecl, VariantFieldsDecl, Visibility,
    symbols::globals::{GenArgDeclItem, GenArgsDecl},
};
use biwac_base::{IdentInterner, ModId, ModPath};
use biwac_span::{GenDefId, LocalGenDefId, Span};

use crate::cursor::{Children, SyntaxNode, elem_kind, intern_ident_token, node_span, token_span};
use crate::error::LowerError;
use crate::novel::lower_novel_stmts;
use crate::path_ty::{lower_ident_path, lower_optional_return_type, lower_type_repr};
use crate::stmt::lower_fn_body;

/// 宣言の先頭の属性 (`Attribute` ノード) を読む。
fn lower_attrs(
    mod_id: ModId,
    interner: &mut IdentInterner,
    children: &mut Children,
    errors: &mut Vec<LowerError>,
) -> Attrs {
    let mut attrs = Vec::new();
    while let Some(node) = children.eat_node(SyntaxKind::Attribute) {
        let mut c = Children::of(&node);
        c.eat_token(SyntaxKind::LBracket);
        c.eat_token(SyntaxKind::LBracket);
        let Some(name_tok) = c.eat_token(SyntaxKind::Ident) else {
            continue;
        };
        let name = intern_ident_token(mod_id, interner, &name_tok);
        let body = if c.eat_token(SyntaxKind::Eq).is_some() {
            match attr_value(mod_id, &mut c, errors) {
                Some(v) => AttrBody::Value(v),
                None => continue,
            }
        } else if c.eat_token(SyntaxKind::LParen).is_some() {
            let mut args = Vec::new();
            while let Some(arg) = c.eat_node(SyntaxKind::AttrArg) {
                let mut a = Children::of(&arg);
                let Some(key_tok) = a.eat_token(SyntaxKind::Ident) else {
                    continue;
                };
                let key = intern_ident_token(mod_id, interner, &key_tok);
                let val = if a.eat_token(SyntaxKind::Eq).is_some() {
                    attr_value(mod_id, &mut a, errors)
                } else {
                    None
                };
                args.push(AttrArg {
                    key,
                    val,
                    span: node_span(mod_id, &arg),
                });
                c.eat_token(SyntaxKind::Comma);
            }
            AttrBody::List(args)
        } else {
            AttrBody::Word
        };
        attrs.push(Attribute {
            name,
            body,
            span: node_span(mod_id, &node),
        });
    }
    Attrs::new(attrs)
}

fn attr_value(mod_id: ModId, c: &mut Children, errors: &mut Vec<LowerError>) -> Option<AttrValue> {
    let tok = match c.next_elem()? {
        rowan::NodeOrToken::Token(t) => t,
        rowan::NodeOrToken::Node(_) => return None,
    };
    match crate::expr::lower_literal_token(mod_id, &tok, errors)? {
        biwac_ast::Literal::Integer(l) => Some(AttrValue::Integer(l)),
        biwac_ast::Literal::String(l) => Some(AttrValue::String(l)),
        biwac_ast::Literal::Bool(l) => Some(AttrValue::Bool(l)),
        _ => None,
    }
}

/// native 実装の `{{ .. }}` (`DoubleLBrace NativeBody DoubleRBrace`) を読む。
/// 中身と、その範囲 (実コンパイラの `DslLiteral` と同じ) を返す。
fn lower_native_body(mod_id: ModId, children: &mut Children) -> Option<(String, Span)> {
    children.eat_token(SyntaxKind::DoubleLBrace)?;
    let body = children.eat_token(SyntaxKind::NativeBody);
    children.eat_token(SyntaxKind::DoubleRBrace);
    let body = body?;
    Some((body.text().to_string(), token_span(mod_id, &body)))
}

/// 関数 (または関連関数) の定義。本体が `{{ .. }}` なら native 実装。
enum FnOrNative<F, N> {
    Code(F),
    Native(N),
}

/// 宣言の先頭の `Visibility` ノードを読む。無ければ `Private`。
///
/// 書けない場所 (variant など) の可視性もこれで読み飛ばす
/// (エラーは biwa_lsp_parser が積んである)。
fn lower_opt_visibility(mod_id: ModId, children: &mut Children) -> Visibility {
    let Some(node) = children.eat_node(SyntaxKind::Visibility) else {
        return Visibility::Private;
    };
    let span = node_span(mod_id, &node);
    let scope = Children::of(&node)
        .into_kinds()
        .into_iter()
        .find(|k| matches!(k, SyntaxKind::KwSuper | SyntaxKind::KwPackage));
    match scope {
        Some(SyntaxKind::KwSuper) => Visibility::Super(span),
        Some(_) => Visibility::Package(span),
        None => Visibility::Public(span),
    }
}

/// `[T, U: A && B]` (宣言。使用時の型引数指定 `GenericsArgList` とは別物)。
fn lower_generics_arg_decl<I>(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> GenArgsDecl<I> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    children.eat_token(SyntaxKind::LBracket);

    let mut genargs = Vec::new();
    while let Some(item_node) = children.eat_node(SyntaxKind::GenericsArgItem) {
        let mut item_children = Children::of(&item_node);
        if let Some(id_tok) = item_children.eat_token(SyntaxKind::Ident) {
            let id = intern_ident_token(mod_id, interner, &id_tok);
            let mut bounds = Vec::new();
            if item_children.eat_token(SyntaxKind::Colon).is_some() {
                loop {
                    let Some(ty_node) = item_children.next_node() else {
                        break;
                    };
                    if let Some(t) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                        bounds.push(t);
                    }
                    if item_children.eat_token(SyntaxKind::AmpAmp).is_none() {
                        break;
                    }
                }
            }
            genargs.push(GenArgDeclItem::<I> {
                id,
                def_id: OnceCell::new(),
                bounds,
            });
        }
        if children.eat_token(SyntaxKind::Comma).is_none() {
            break;
        }
    }
    children.eat_token(SyntaxKind::RBracket);

    GenArgsDecl { genargs, span }
}

fn lower_plain_arg_decl_list(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> ArgDeclList {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    children.eat_token(SyntaxKind::LParen);

    let mut args = Vec::new();
    let mut variadic = None;
    while let Some(id_tok) = children.eat_token(SyntaxKind::Ident) {
        let id = intern_ident_token(mod_id, interner, &id_tok);
        children.eat_token(SyntaxKind::Colon);
        if let Some(ty_node) = children.eat_node(SyntaxKind::TypeRepr) {
            if let Some(typ) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                let arg_span = Span::merge(&id.span, &typ.span);
                args.push(ArgDecl {
                    typ,
                    id,
                    span: arg_span,
                    var_id: OnceCell::new(),
                });
            }
        }
        // 最後の引数の型の後ろの `...` は可変長引数。
        if let Some(tok) = children.eat_token(SyntaxKind::Ellipsis) {
            variadic = Some(token_span(mod_id, &tok));
            break;
        }
        if children.eat_token(SyntaxKind::Comma).is_none() {
            break;
        }
    }
    children.eat_token(SyntaxKind::RParen);

    ArgDeclList {
        args,
        variadic,
        span,
    }
}

fn lower_method_arg_decl_list(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<MethodArgDeclList> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    children.eat_token(SyntaxKind::LParen);
    let self_tok = children.eat_token(SyntaxKind::KwSelf)?;
    let self_span = token_span(mod_id, &self_tok);
    children.eat_token(SyntaxKind::Comma);

    let mut args = Vec::new();
    let mut variadic = None;
    while let Some(id_tok) = children.eat_token(SyntaxKind::Ident) {
        let id = intern_ident_token(mod_id, interner, &id_tok);
        children.eat_token(SyntaxKind::Colon);
        if let Some(ty_node) = children.eat_node(SyntaxKind::TypeRepr) {
            if let Some(typ) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                let arg_span = Span::merge(&id.span, &typ.span);
                args.push(ArgDecl {
                    typ,
                    id,
                    span: arg_span,
                    var_id: OnceCell::new(),
                });
            }
        }
        // 最後の引数の型の後ろの `...` は可変長引数。
        if let Some(tok) = children.eat_token(SyntaxKind::Ellipsis) {
            variadic = Some(token_span(mod_id, &tok));
            break;
        }
        if children.eat_token(SyntaxKind::Comma).is_none() {
            break;
        }
    }
    children.eat_token(SyntaxKind::RParen);

    Some(MethodArgDeclList {
        self_span,
        args,
        variadic,
        span,
    })
}

fn lower_fn_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<FnOrNative<FnDef, NativeFnDef>> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwFn);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<LocalGenDefId>(mod_id, interner, &n, errors));

    let args_node = children.eat_node(SyntaxKind::FunctionArgDecl)?;
    let args = lower_plain_arg_decl_list(mod_id, interner, &args_node, errors);
    let rtype = lower_optional_return_type(mod_id, interner, &mut children, &args.span, errors)?;

    if children.peek_kind() == Some(SyntaxKind::DoubleLBrace) {
        let (native, native_span) = lower_native_body(mod_id, &mut children)?;
        return Some(FnOrNative::Native(NativeFnDef {
            vis,
            id,
            def_id: OnceCell::new(),
            args,
            rtype,
            native,
            native_span,
            span,
            attrs,
            genargs,
        }));
    }

    let body_node = children.eat_node(SyntaxKind::BlockStmt)?;
    let (stmts, expr, _) = lower_fn_body(mod_id, interner, &body_node, errors);

    Some(FnOrNative::Code(FnDef {
        vis,
        id,
        def_id: OnceCell::new(),
        args,
        stmts,
        expr,
        rtype,
        span,
        attrs,
        genargs,
    }))
}

fn lower_method_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<FnOrNative<MethodDef, NativeMethodDef>> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwFn);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<LocalGenDefId>(mod_id, interner, &n, errors));

    let args_node = children.eat_node(SyntaxKind::MethodArgDecl)?;
    let args = lower_method_arg_decl_list(mod_id, interner, &args_node, errors)?;
    let rtype = lower_optional_return_type(mod_id, interner, &mut children, &args.span, errors)?;

    if children.peek_kind() == Some(SyntaxKind::DoubleLBrace) {
        let (native, native_span) = lower_native_body(mod_id, &mut children)?;
        return Some(FnOrNative::Native(NativeMethodDef {
            vis,
            def_id: OnceCell::new(),
            id,
            args,
            rtype,
            native,
            native_span,
            span,
            attrs,
            genargs,
        }));
    }

    let body_node = children.eat_node(SyntaxKind::BlockStmt)?;
    let (stmts, expr, _) = lower_fn_body(mod_id, interner, &body_node, errors);

    Some(FnOrNative::Code(MethodDef {
        vis,
        def_id: OnceCell::new(),
        id,
        args,
        stmts,
        expr,
        rtype,
        span,
        attrs,
        genargs,
    }))
}

fn lower_struct_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<StructDef> {
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwStruct);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<GenDefId>(mod_id, interner, &n, errors));

    children.eat_token(SyntaxKind::LBrace);
    let mut members = Vec::new();
    loop {
        let member_vis = lower_opt_visibility(mod_id, &mut children);
        let Some(member_tok) = children.eat_token(SyntaxKind::Ident) else {
            break;
        };
        children.eat_token(SyntaxKind::Colon);
        if let Some(ty_node) = children.eat_node(SyntaxKind::TypeRepr) {
            if let Some(typ) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                let member_id = intern_ident_token(mod_id, interner, &member_tok);
                members.push(StructMemberDecl {
                    vis: member_vis,
                    id: member_id,
                    typ,
                });
            }
        }
        if children.eat_token(SyntaxKind::Comma).is_none() {
            break;
        }
    }
    children.eat_token(SyntaxKind::RBrace);

    Some(StructDef {
        vis,
        id,
        def_id: OnceCell::new(),
        members,
        genargs,
        attrs,
    })
}

/// `type X = <type>;` / `type X[T] = <type>;` / native の型 `type X = {{ .. }};`
fn lower_type_alias_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<TypeDef> {
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwType);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let ident = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<GenDefId>(mod_id, interner, &n, errors));

    children.eat_token(SyntaxKind::Eq);
    if children.peek_kind() == Some(SyntaxKind::DoubleLBrace) {
        let (native, native_span) = lower_native_body(mod_id, &mut children)?;
        children.eat_token(SyntaxKind::Semi);
        return Some(TypeDef::NativeTypeAlias(NativeTypeAlias {
            vis,
            ident,
            def_id: OnceCell::new(),
            genargs,
            native,
            native_span,
            attrs,
        }));
    }
    let right_node = children.eat_node(SyntaxKind::TypeRepr)?;
    let right = lower_type_repr(mod_id, interner, &right_node, errors)?;
    children.eat_token(SyntaxKind::Semi);

    Some(TypeDef::TypeAlias(TypeAlias {
        vis,
        ident,
        def_id: OnceCell::new(),
        genargs,
        right,
        attrs,
    }))
}

// ── enum ─────────────────────────────────────────────────────────────────────
// `docs/enum-and-match.md`

fn lower_enum_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<EnumDef> {
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwEnum);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<GenDefId>(mod_id, interner, &n, errors));

    children.eat_token(SyntaxKind::LBrace);
    let mut variants = Vec::new();
    while let Some(v_node) = children.eat_node(SyntaxKind::VariantDecl) {
        if let Some(v) = lower_variant_decl(mod_id, interner, &v_node, errors) {
            variants.push(v);
        }
        if children.eat_token(SyntaxKind::Comma).is_none() {
            break;
        }
    }
    children.eat_token(SyntaxKind::RBrace);

    Some(EnumDef {
        vis,
        id,
        def_id: OnceCell::new(),
        variants,
        genargs,
        attrs,
    })
}

/// `Red` (unit) / `Rgb(Int, Int, Int)` (tuple) / `Named { name: String }` (struct)
fn lower_variant_decl(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<VariantDecl> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    // variant には可視性を書けない (エラーは biwa_lsp_parser が積んである)。読み捨てる。
    lower_opt_visibility(mod_id, &mut children);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let fields = match children.peek_kind() {
        Some(SyntaxKind::LParen) => {
            children.eat_token(SyntaxKind::LParen);
            let mut typs = Vec::new();
            while let Some(ty_node) = {
                lower_opt_visibility(mod_id, &mut children);
                children.eat_node(SyntaxKind::TypeRepr)
            } {
                if let Some(t) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                    typs.push(t);
                }
                if children.eat_token(SyntaxKind::Comma).is_none() {
                    break;
                }
            }
            children.eat_token(SyntaxKind::RParen);

            // タプル形式のフィールド名は `_0`, `_1` … 正規化する。
            // biwac_parser もパーサ (interner を持つ側) で同じことをしている
            // (`docs/enum-and-match.md`: 「タプル形式のフィールド名はパーサが付ける」)。
            let named = typs
                .into_iter()
                .enumerate()
                .map(|(i, ty)| {
                    let name = interner.get_or_insert(&format!("_{i}"));
                    let ty_span = ty.span.clone();
                    (
                        biwac_ast::Ident {
                            id: name,
                            span: ty_span,
                        },
                        ty,
                    )
                })
                .collect();
            VariantFieldsDecl::Tuple(named)
        }
        Some(SyntaxKind::LBrace) => {
            children.eat_token(SyntaxKind::LBrace);
            let mut members = Vec::new();
            while let Some(member_tok) = {
                lower_opt_visibility(mod_id, &mut children);
                children.eat_token(SyntaxKind::Ident)
            } {
                children.eat_token(SyntaxKind::Colon);
                if let Some(ty_node) = children.eat_node(SyntaxKind::TypeRepr) {
                    if let Some(t) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                        members.push((intern_ident_token(mod_id, interner, &member_tok), t));
                    }
                }
                if children.eat_token(SyntaxKind::Comma).is_none() {
                    break;
                }
            }
            children.eat_token(SyntaxKind::RBrace);
            VariantFieldsDecl::Struct(members)
        }
        _ => VariantFieldsDecl::Unit,
    };

    Some(VariantDecl {
        id,
        def_id: OnceCell::new(),
        fields,
        span,
    })
}

// ── trait ────────────────────────────────────────────────────────────────────
// `docs/trait.md` (第1段)

fn lower_trait_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<TraitDef> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwTrait);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<GenDefId>(mod_id, interner, &n, errors));

    children.eat_token(SyntaxKind::LBrace);
    let mut items = Vec::new();
    let mut assoc_tys = Vec::new();
    loop {
        match children.peek_kind() {
            None | Some(SyntaxKind::RBrace) => break,
            Some(SyntaxKind::TraitAssocTyDecl) => {
                let n = children.eat_node(SyntaxKind::TraitAssocTyDecl)?;
                let mut c = Children::of(&n);
                c.eat_token(SyntaxKind::KwType);
                if let Some(id_tok) = c.eat_token(SyntaxKind::Ident) {
                    let id = intern_ident_token(mod_id, interner, &id_tok);
                    let mut bounds = Vec::new();
                    if c.eat_token(SyntaxKind::Colon).is_some() {
                        while let Some(ty_node) = c.eat_node(SyntaxKind::TypeRepr) {
                            if let Some(ty) = lower_type_repr(mod_id, interner, &ty_node, errors) {
                                bounds.push(ty);
                            }
                            if c.eat_token(SyntaxKind::AmpAmp).is_none() {
                                break;
                            }
                        }
                    }
                    assoc_tys.push(biwac_ast::TraitAssocTyDecl {
                        id,
                        bounds,
                        span: node_span(mod_id, &n),
                    });
                }
            }
            Some(SyntaxKind::TraitItemDecl) => {
                let n = children.eat_node(SyntaxKind::TraitItemDecl)?;
                if let Some(item) = lower_trait_item_decl(mod_id, interner, &n, errors) {
                    items.push(item);
                }
            }
            _ => {
                children.next_elem();
            }
        }
    }
    children.eat_token(SyntaxKind::RBrace);

    Some(TraitDef {
        vis,
        id,
        def_id: OnceCell::new(),
        self_gen: OnceCell::new(),
        items,
        assoc_tys,
        genargs,
        attrs,
        span,
    })
}

/// trait の項目。`self` を取ればメソッド形式 (`MethodArgDecl`)、
/// 取らなければ関連関数形式 (`FunctionArgDecl`) — どちらの CST ノードが
/// 現れたかで判定できる (biwa_lsp_parser 側が `is_method_def` で先読み済み)。
fn lower_trait_item_decl(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<TraitItemDecl> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    // trait の項目には可視性を書けない (エラーは biwa_lsp_parser が積んである)。
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwFn);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    let genargs = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<LocalGenDefId>(mod_id, interner, &n, errors));

    let args = if let Some(n) = children.eat_node(SyntaxKind::MethodArgDecl) {
        TraitItemArgs::Method(lower_method_arg_decl_list(mod_id, interner, &n, errors)?)
    } else if let Some(n) = children.eat_node(SyntaxKind::FunctionArgDecl) {
        TraitItemArgs::Assoc(lower_plain_arg_decl_list(mod_id, interner, &n, errors))
    } else {
        errors.push(LowerError::new(
            "expected an argument list in this trait item",
            span,
        ));
        return None;
    };
    let args_span = match &args {
        TraitItemArgs::Assoc(a) => a.span.clone(),
        TraitItemArgs::Method(a) => a.span.clone(),
    };

    let rtype = lower_optional_return_type(mod_id, interner, &mut children, &args_span, errors)?;
    children.eat_token(SyntaxKind::Semi);

    Some(TraitItemDecl {
        id,
        def_id: OnceCell::new(),
        args,
        rtype,
        genargs,
        attrs,
        span,
    })
}

fn lower_import_decl(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<Globals> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwImport);
    let path_node = children.eat_node(SyntaxKind::IdentPath)?;
    let path = lower_ident_path(mod_id, interner, &path_node)?;
    // `import a::*;` の `*` は IdentPath の中の `Star` トークンとして残っている。
    let glob = path_node
        .children_with_tokens()
        .any(|e| elem_kind(&e) == SyntaxKind::Star);

    if children.eat_token(SyntaxKind::KwAs).is_some() {
        children.eat_token(SyntaxKind::Ident);
        errors.push(LowerError::new(
            "import aliases (`as`) have no representation in the compiler AST yet; \
             the alias was dropped",
            span.clone(),
        ));
    }
    children.eat_token(SyntaxKind::Semi);

    Some(Globals::Import(ImportDecl {
        vis,
        path,
        glob,
        span,
    }))
}

/// `<visibility>? mod <ident> ;`
fn lower_mod_decl(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
) -> Option<Globals> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwMod);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);
    children.eat_token(SyntaxKind::Semi);

    Some(Globals::Mod(ModDecl { vis, id, span }))
}

fn lower_impl_block(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<Globals> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let _attrs = lower_attrs(mod_id, interner, &mut children, errors);
    lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwImpl);

    let genargs_decl = children
        .eat_node(SyntaxKind::GenericsArgDecl)
        .map(|n| lower_generics_arg_decl::<LocalGenDefId>(mod_id, interner, &n, errors));

    let self_ty_node = children.eat_node(SyntaxKind::TypeRepr)?;
    let self_typ = lower_type_repr(mod_id, interner, &self_ty_node, errors)?;

    // `impl Ty: Trait { .. }` (`docs/trait.md`)。
    let trait_typ = if children.eat_token(SyntaxKind::Colon).is_some() {
        children
            .eat_node(SyntaxKind::TypeRepr)
            .and_then(|n| lower_type_repr(mod_id, interner, &n, errors))
    } else {
        None
    };

    children.eat_token(SyntaxKind::LBrace);

    let mut assoc_fns = Vec::new();
    let mut methods = Vec::new();
    let mut native_assoc_fns = Vec::new();
    let mut native_methods = Vec::new();
    let mut assoc_tys = Vec::new();

    loop {
        match children.peek_kind() {
            None | Some(SyntaxKind::RBrace) => break,
            Some(SyntaxKind::FunctionDef) => {
                let n = children.eat_node(SyntaxKind::FunctionDef)?;
                match lower_fn_def(mod_id, interner, &n, errors) {
                    Some(FnOrNative::Code(f)) => assoc_fns.push(f),
                    Some(FnOrNative::Native(f)) => native_assoc_fns.push(f),
                    None => {}
                }
            }
            Some(SyntaxKind::MethodDef) => {
                let n = children.eat_node(SyntaxKind::MethodDef)?;
                match lower_method_def(mod_id, interner, &n, errors) {
                    Some(FnOrNative::Code(m)) => methods.push(m),
                    Some(FnOrNative::Native(m)) => native_methods.push(m),
                    None => {}
                }
            }
            Some(SyntaxKind::ImplAssocTyDef) => {
                let n = children.eat_node(SyntaxKind::ImplAssocTyDef)?;
                let mut c = Children::of(&n);
                c.eat_token(SyntaxKind::KwType);
                let id_tok = c.eat_token(SyntaxKind::Ident);
                c.eat_token(SyntaxKind::Eq);
                let ty = c
                    .eat_node(SyntaxKind::TypeRepr)
                    .and_then(|t| lower_type_repr(mod_id, interner, &t, errors));
                if let (Some(id_tok), Some(typ)) = (id_tok, ty) {
                    assoc_tys.push(biwac_ast::ImplAssocTyDef {
                        id: intern_ident_token(mod_id, interner, &id_tok),
                        typ,
                        index: OnceCell::new(),
                        span: node_span(mod_id, &n),
                    });
                }
            }
            _ => {
                // `Error` ノードなどエラー回復の残骸。読み飛ばす。
                children.next_elem();
            }
        }
    }
    children.eat_token(SyntaxKind::RBrace);

    Some(Globals::ImplBlock(ImplBlock {
        impl_id: OnceCell::new(),
        assoc_fns,
        methods,
        native_assoc_fns,
        native_methods,
        genargs_decl,
        self_typ,
        trait_typ,
        assoc_tys,
        span,
    }))
}

fn lower_scene_def(
    mod_id: ModId,
    interner: &mut IdentInterner,
    node: &SyntaxNode,
    errors: &mut Vec<LowerError>,
) -> Option<Globals> {
    let span = node_span(mod_id, node);
    let mut children = Children::of(node);
    let attrs = lower_attrs(mod_id, interner, &mut children, errors);
    let vis = lower_opt_visibility(mod_id, &mut children);
    children.eat_token(SyntaxKind::KwScene);
    let id_tok = children.eat_token(SyntaxKind::Ident)?;
    let id = intern_ident_token(mod_id, interner, &id_tok);

    // `scene a = b --> c;`: 本体を持たず、右辺の scene のパスの列だけを持つ (biwac_parser と同じ形)。
    if children.eat_token(SyntaxKind::Eq).is_some() {
        let mut parts = Vec::new();
        while let Some(path_node) = children.eat_node(SyntaxKind::IdentPath) {
            let path = lower_ident_path(mod_id, interner, &path_node)?;
            parts.push(biwac_ast::Exprs::Primary(biwac_ast::Primary::Variable(
                biwac_ast::Variable::Path(path),
            )));
            children.eat_token(SyntaxKind::SceneArrow);
        }
        let empty = Span::new(mod_id, id.span.end(), id.span.end());
        return Some(Globals::NovelScene(NovelScene {
            vis,
            id,
            def_id: OnceCell::new(),
            args: biwac_ast::ArgDeclList {
                args: Vec::new(),
                variadic: None,
                span: empty.clone(),
            },
            rtype: biwac_ast::RetTypRepr::Void(empty),
            stmts: Vec::new(),
            span,
            attrs,
            chain: Some(parts),
        }));
    }

    let args_node = children.eat_node(SyntaxKind::FunctionArgDecl)?;
    let args = lower_plain_arg_decl_list(mod_id, interner, &args_node, errors);
    let rtype = lower_optional_return_type(mod_id, interner, &mut children, &args.span, errors)?;

    children.eat_token(SyntaxKind::DoubleLBrace);
    let body_node = children.eat_node(SyntaxKind::NovelModeBody);
    let stmts = match &body_node {
        Some(n) => lower_novel_stmts(mod_id, interner, n, errors),
        None => vec![],
    };
    children.eat_token(SyntaxKind::DoubleRBrace);

    Some(Globals::NovelScene(NovelScene {
        vis,
        id,
        def_id: OnceCell::new(),
        args,
        rtype,
        stmts,
        span,
        attrs,
        chain: None,
    }))
}

/// `Root` ノードを 1 モジュール分の `biwac_ast::ModAst` に直す。
///
/// 対応できない構文要素は `errors` に積んで読み飛ばす。1 箇所が
/// 表現できないからといって、そのファイル全体の lowering を諦めることはしない。
pub fn lower_module(
    mod_id: ModId,
    modpath: ModPath,
    interner: &mut IdentInterner,
    root: &SyntaxNode,
) -> (ModAst, Vec<LowerError>) {
    let mut errors = Vec::new();
    let mut globals = Vec::new();
    let mut children = Children::of(root);

    while let Some(elem) = children.peek() {
        match elem_kind(&elem) {
            SyntaxKind::ImportDecl => {
                let n = children.eat_node(SyntaxKind::ImportDecl).expect("peeked");
                if let Some(g) = lower_import_decl(mod_id, interner, &n, &mut errors) {
                    globals.push(g);
                }
            }
            SyntaxKind::ModDecl => {
                let n = children.eat_node(SyntaxKind::ModDecl).expect("peeked");
                if let Some(g) = lower_mod_decl(mod_id, interner, &n) {
                    globals.push(g);
                }
            }
            SyntaxKind::FunctionDef => {
                let n = children.eat_node(SyntaxKind::FunctionDef).expect("peeked");
                match lower_fn_def(mod_id, interner, &n, &mut errors) {
                    Some(FnOrNative::Code(f)) => globals.push(Globals::FnDef(f)),
                    Some(FnOrNative::Native(f)) => globals.push(Globals::NativeFnDef(f)),
                    None => {}
                }
            }
            SyntaxKind::StructDef => {
                let n = children.eat_node(SyntaxKind::StructDef).expect("peeked");
                if let Some(s) = lower_struct_def(mod_id, interner, &n, &mut errors) {
                    globals.push(Globals::TypeDef(TypeDef::Struct(s)));
                }
            }
            SyntaxKind::EnumDef => {
                let n = children.eat_node(SyntaxKind::EnumDef).expect("peeked");
                if let Some(e) = lower_enum_def(mod_id, interner, &n, &mut errors) {
                    globals.push(Globals::TypeDef(TypeDef::Enum(e)));
                }
            }
            SyntaxKind::TraitDef => {
                let n = children.eat_node(SyntaxKind::TraitDef).expect("peeked");
                if let Some(t) = lower_trait_def(mod_id, interner, &n, &mut errors) {
                    globals.push(Globals::TraitDef(t));
                }
            }
            SyntaxKind::TypeAliasDef => {
                let n = children.eat_node(SyntaxKind::TypeAliasDef).expect("peeked");
                if let Some(t) = lower_type_alias_def(mod_id, interner, &n, &mut errors) {
                    globals.push(Globals::TypeDef(t));
                }
            }
            SyntaxKind::ImplBlock => {
                let n = children.eat_node(SyntaxKind::ImplBlock).expect("peeked");
                if let Some(g) = lower_impl_block(mod_id, interner, &n, &mut errors) {
                    globals.push(g);
                }
            }
            SyntaxKind::SceneDef => {
                let n = children.eat_node(SyntaxKind::SceneDef).expect("peeked");
                if let Some(g) = lower_scene_def(mod_id, interner, &n, &mut errors) {
                    globals.push(g);
                }
            }
            SyntaxKind::NativeCodeDef => {
                let n = children
                    .eat_node(SyntaxKind::NativeCodeDef)
                    .expect("peeked");
                let mut c = Children::of(&n);
                let attrs = lower_attrs(mod_id, interner, &mut c, &mut errors);
                lower_opt_visibility(mod_id, &mut c);
                if let Some((native, native_span)) = lower_native_body(mod_id, &mut c) {
                    globals.push(Globals::NativeCode(NativeCode {
                        native,
                        native_span,
                        attrs,
                    }));
                }
            }
            _ => {
                // トップレベルの `Error` ノードなど。読み飛ばす。
                children.next_elem();
            }
        }
    }

    (ModAst { modpath, globals }, errors)
}
