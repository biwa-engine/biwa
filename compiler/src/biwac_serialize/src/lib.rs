//! `[[serialize]]` を付けた struct / enum の `Serialize` / `Deserialize` の impl を生成する (`docs/serialize.md`)。
//!
//! 生成するのは Biwa のソースの文字列である。パッケージの読み込み (`biwac_package_loader`) が、
//! それをモジュールのソースの末尾に足してから構文解析し直す。以降の段 (名前解決・型推論・単相化) は
//! 手で書いた impl と区別しない。生成したコードは、形式 (`Serializer` / `Deserializer` の trait) を型引数
//! (`BiwaW` / `BiwaR`) で受け取り、std の `serialize` モジュールの自由関数 (`struct_begin`・`read_next_field`・`Slot` など)
//! を絶対パスで呼ぶ。trait のメソッドを直接呼ばないので、利用者の import に依らない。
//!
//! 生成したコードの誤り (フィールドの型が `Serialize` を満たさないなど) は、モジュールの末尾の生成したコードの位置で報告される。

use biwac_ast::{Globals, ModAst, TypeDef, VariantFieldsDecl};
use biwac_base::IdentInterner;

/// 属性の名前。
pub const ATTR: &str = "serialize";

/// `ast` の `[[serialize]]` の型の impl を生成する。対象が無ければ `None`。
///
/// `std_path` は std を指すパスの頭 (std の中なら `package`、それ以外は `std`)。
pub fn generate(ast: &ModAst, interner: &IdentInterner, std_path: &str) -> Option<String> {
    let g = Gen {
        interner,
        p: std_path,
    };
    let mut out = String::new();
    for global in &ast.globals {
        let Globals::TypeDef(def) = global else {
            continue;
        };
        match def {
            TypeDef::Struct(s) if s.attrs.has(ATTR, interner) => {
                let name = g.name(&s.id.id);
                let params = g.params(s.genargs.as_ref());
                let fields: Vec<Field> = s
                    .members
                    .iter()
                    .map(|m| Field {
                        name: g.name(&m.id.id),
                        ty: g.ty(&m.typ),
                    })
                    .collect();
                out.push_str(&g.struct_impls(&name, &params, &fields));
            }
            TypeDef::Enum(e) if e.attrs.has(ATTR, interner) => {
                let name = g.name(&e.id.id);
                let params = g.params(e.genargs.as_ref());
                let variants: Vec<Variant> = e
                    .variants
                    .iter()
                    .map(|v| Variant {
                        name: g.name(&v.id.id),
                        shape: match &v.fields {
                            VariantFieldsDecl::Unit => Shape::Unit,
                            VariantFieldsDecl::Tuple(fs) => {
                                Shape::Tuple(fs.iter().map(|(_, t)| g.ty(t)).collect())
                            }
                            VariantFieldsDecl::Struct(fs) => Shape::Named(
                                fs.iter()
                                    .map(|(id, t)| Field {
                                        name: g.name(&id.id),
                                        ty: g.ty(t),
                                    })
                                    .collect(),
                            ),
                        },
                    })
                    .collect();
                out.push_str(&g.enum_impls(&name, &params, &variants));
            }
            _ => {}
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

struct Variant {
    name: String,
    shape: Shape,
}

/// フィールドの名前と、その型をソースに戻したもの。
#[derive(Clone)]
struct Field {
    name: String,
    ty: String,
}

enum Shape {
    Unit,
    /// 型の列。
    Tuple(Vec<String>),
    Named(Vec<Field>),
}

impl Shape {
    /// ペイロード (位置で書くものの名前は `_0`, `_1`, ..)。
    fn fields(&self) -> Vec<Field> {
        match self {
            Shape::Unit => Vec::new(),
            Shape::Tuple(tys) => tys
                .iter()
                .enumerate()
                .map(|(i, ty)| Field {
                    name: format!("_{i}"),
                    ty: ty.clone(),
                })
                .collect(),
            Shape::Named(fields) => fields.clone(),
        }
    }
}

struct Gen<'a> {
    interner: &'a IdentInterner,
    p: &'a str,
}

impl Gen<'_> {
    fn name(&self, id: &biwac_base::InternedIdent) -> String {
        self.interner.get_str(id).unwrap_or("?").to_string()
    }

    /// パスとジェネリック引数をソースに戻す (`a::B[C]`)。
    fn path_with_args(
        &self,
        path: &biwac_ast::Path,
        genargs: &Option<Vec<biwac_ast::TypRepr>>,
    ) -> String {
        let mut s = match &path.abs_header {
            Some(biwac_ast::symbols::AbsolutePathHeader::Package(_)) => "package::".to_string(),
            Some(biwac_ast::symbols::AbsolutePathHeader::Super { depth, .. }) => {
                "super::".repeat(*depth)
            }
            Some(biwac_ast::symbols::AbsolutePathHeader::SelfTyp(_)) => "Self::".to_string(),
            None => String::new(),
        };
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|seg| self.name(&seg.ident.id))
            .collect();
        s.push_str(&segs.join("::"));
        if let Some(args) = genargs {
            let args: Vec<String> = args.iter().map(|a| self.ty(a)).collect();
            s.push_str(&format!("[{}]", args.join(", ")));
        }
        s
    }

    /// 型をソースに戻す。
    fn ty(&self, t: &biwac_ast::TypRepr) -> String {
        use biwac_ast::{PrimTyp, TypReprVal};
        match &t.val {
            TypReprVal::Primitive(p) => match p {
                PrimTyp::Uint => "Uint",
                PrimTyp::Int => "Int",
                PrimTyp::Float => "Float",
                PrimTyp::Bool => "Bool",
            }
            .to_string(),
            TypReprVal::SelfTyp => "Self".to_string(),
            TypReprVal::SelfProj(p) => {
                let mut s = "Self".to_string();
                for name in &p.names {
                    s.push_str("::");
                    s.push_str(self.interner.get_str(&name.id).unwrap_or(""));
                }
                s
            }
            TypReprVal::Defined(d) => self.path_with_args(&d.path, &d.genargs),
            // 直列化できない (`dyn` は `Serialize` を実装しない) ので、生成したコードの型検査が報告する。
            TypReprVal::Dyn(d) => format!("dyn {}", self.path_with_args(&d.path, &d.genargs)),
            TypReprVal::Fn(f) => {
                let args: Vec<String> = f.args.iter().map(|a| self.ty(a)).collect();
                match &f.rty {
                    Some(r) => format!("fn({}) -> {}", args.join(", "), self.ty(r)),
                    None => format!("fn({})", args.join(", ")),
                }
            }
        }
    }

    fn params(
        &self,
        genargs: Option<&biwac_ast::symbols::globals::GenArgsDecl<biwac_span::GenDefId>>,
    ) -> Vec<String> {
        genargs
            .map(|g| g.genargs.iter().map(|a| self.name(&a.id.id)).collect())
            .unwrap_or_default()
    }

    /// `impl[T: <bound>, ..] Name[T, ..]: <trait>` の頭。
    fn header(&self, name: &str, params: &[String], tr: &str) -> String {
        let p = self.p;
        if params.is_empty() {
            format!("impl {name}: {p}::serialize::{tr}")
        } else {
            let bounds: Vec<String> = params
                .iter()
                .map(|t| format!("{t}: {p}::serialize::{tr}"))
                .collect();
            format!(
                "impl[{}] {name}[{}]: {p}::serialize::{tr}",
                bounds.join(", "),
                params.join(", ")
            )
        }
    }

    fn self_ty(&self, name: &str, params: &[String]) -> String {
        if params.is_empty() {
            name.to_string()
        } else {
            format!("{name}[{}]", params.join(", "))
        }
    }

    fn result_ty(&self, name: &str, params: &[String]) -> String {
        let p = self.p;
        format!(
            "{p}::result::Result[{}, {p}::serialize::DeserializeError]",
            self.self_ty(name, params)
        )
    }

    /// `fn serialize[BiwaW: <Serializer>](self, biwa_w: BiwaW)` の頭。
    fn serialize_fn(&self) -> String {
        let p = self.p;
        format!("  fn serialize[BiwaW: {p}::serialize::Serializer](self, biwa_w: BiwaW) {{\n")
    }

    /// `fn deserialize[BiwaR: <Deserializer>](biwa_r: BiwaR) -> Result[..]` の頭。
    fn deserialize_fn(&self, name: &str, params: &[String]) -> String {
        let p = self.p;
        format!(
            "  fn deserialize[BiwaR: {p}::serialize::Deserializer](biwa_r: BiwaR) -> {} {{\n",
            self.result_ty(name, params)
        )
    }

    fn struct_impls(&self, name: &str, params: &[String], fields: &[Field]) -> String {
        let p = self.p;
        let mut s = String::new();
        // Serialize
        s.push_str(&format!(
            "\n// ---- `[[serialize]]` が生成した impl (`{name}`) ----\n{} {{\n{}    {p}::serialize::struct_begin(biwa_w, \"{name}\", {});\n",
            self.header(name, params, "Serialize"),
            self.serialize_fn(),
            fields.len()
        ));
        for Field { name: f, .. } in fields {
            s.push_str(&format!(
                "    {p}::serialize::struct_field(biwa_w, \"{f}\");\n    {p}::serialize::write(biwa_w, self.{f});\n"
            ));
        }
        s.push_str(&format!(
            "    {p}::serialize::struct_end(biwa_w);\n  }}\n}}\n"
        ));
        // Deserialize
        s.push_str(&format!(
            "{} {{\n{}    {p}::serialize::read_struct_begin(biwa_r, \"{name}\");\n",
            self.header(name, params, "Deserialize"),
            self.deserialize_fn(name, params)
        ));
        s.push_str(&self.read_fields(name, fields, "    ", "_"));
        s.push_str(&format!("    {p}::serialize::read_struct_end(biwa_r);\n"));
        s.push_str(&self.require_fields(name, fields, "    ", "_"));
        let init: Vec<String> = fields
            .iter()
            .map(|f| format!("{0} = biwa_s__{0}.take()", f.name))
            .collect();
        s.push_str(&format!(
            "    if {p}::serialize::read_failed(biwa_r) {{ {p}::serialize::read_err(biwa_r) }} else {{ {p}::serialize::read_ok(biwa_r, {name} {{ {} }}) }}\n  }}\n}}\n",
            init.join(", ")
        ));
        s
    }

    /// フィールドを名前で読んで枠 (`biwa_s<tag>_<名前>`) に入れる。知らないフィールドは読み飛ばす。
    ///
    /// 変数の名前には `tag` を付ける (Biwa は関数の中で同じ名前の変数を 2 度宣言できないので、バリアントごとに分ける)。
    fn read_fields(&self, _owner: &str, fields: &[Field], indent: &str, tag: &str) -> String {
        let p = self.p;
        let mut s = String::new();
        for Field { name: f, ty } in fields {
            // 型を書く: `fill` の `T: Deserialize` は呼ぶ時点で型が決まっている必要がある。
            s.push_str(&format!(
                "{indent}let biwa_s{tag}_{f}: {p}::serialize::Slot[{ty}] = {p}::serialize::Slot::new();\n"
            ));
        }
        // if read_field_is(r, "a") { .. } else { if .. { .. } else { read_skip(r); } }
        let mut chain = format!("{p}::serialize::read_skip(biwa_r);");
        for Field { name: f, .. } in fields.iter().rev() {
            chain = format!(
                "if {p}::serialize::read_field_is(biwa_r, \"{f}\") {{ biwa_s{tag}_{f}.fill(biwa_r); }} else {{ {chain} }}"
            );
        }
        s.push_str(&format!(
            "{indent}while {p}::serialize::read_next_field(biwa_r) {{\n{indent}  {chain}\n{indent}}}\n"
        ));
        s
    }

    /// 足りないフィールドを誤りにする。
    fn require_fields(&self, owner: &str, fields: &[Field], indent: &str, tag: &str) -> String {
        fields
            .iter()
            .map(|f| {
                format!(
                    "{indent}biwa_s{tag}_{0}.require(biwa_r, \"{owner}\", \"{0}\");\n",
                    f.name
                )
            })
            .collect()
    }

    fn enum_impls(&self, name: &str, params: &[String], variants: &[Variant]) -> String {
        let p = self.p;
        let mut s = String::new();
        // Serialize
        s.push_str(&format!(
            "\n// ---- `[[serialize]]` が生成した impl (`{name}`) ----\n{} {{\n{}    match self {{\n",
            self.header(name, params, "Serialize"),
            self.serialize_fn()
        ));
        for v in variants {
            let fields = v.shape.fields();
            let pattern = match &v.shape {
                Shape::Unit => format!("{name}::{}", v.name),
                Shape::Tuple(tys) => format!(
                    "{name}::{}({})",
                    v.name,
                    (0..tys.len())
                        .map(|i| format!("biwa_v_{i}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Shape::Named(named) => format!(
                    "{name}::{} {{ {} }}",
                    v.name,
                    named
                        .iter()
                        .map(|f| format!("{0} = biwa_v{0}", f.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            let mut body = format!(
                "{p}::serialize::variant_begin(biwa_w, \"{name}\", \"{}\", {});",
                v.name,
                fields.len()
            );
            for Field { name: f, .. } in &fields {
                body.push_str(&format!(
                    " {p}::serialize::struct_field(biwa_w, \"{f}\"); {p}::serialize::write(biwa_w, biwa_v{f});"
                ));
            }
            body.push_str(&format!(" {p}::serialize::variant_end(biwa_w);"));
            s.push_str(&format!("      {pattern} => {{ {body} }},\n"));
        }
        s.push_str("    }\n  }\n}\n");
        // Deserialize
        s.push_str(&format!(
            "{} {{\n{}    {p}::serialize::read_variant_begin(biwa_r, \"{name}\");\n",
            self.header(name, params, "Deserialize"),
            self.deserialize_fn(name, params)
        ));
        // バリアントごとに `if read_variant_is(r, "A") { .. return .. }` を並べる。
        // 入れ子の if 式にすると、総称の enum で戻り値の型が呼び出しまで伝わらない。`return` は戻り値の型で検査される。
        s.push_str(&format!(
            "    if {p}::serialize::read_failed(biwa_r) {{ return {p}::serialize::read_err(biwa_r); }}\n"
        ));
        for (k, v) in variants.iter().enumerate() {
            let tag = format!("{k}");
            let fields = v.shape.fields();
            let owner = format!("{name}::{}", v.name);
            let value = match &v.shape {
                Shape::Unit => owner.clone(),
                Shape::Tuple(_) => format!(
                    "{owner}({})",
                    fields
                        .iter()
                        .map(|f| format!("biwa_s{tag}_{}.take()", f.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Shape::Named(named) => format!(
                    "{owner} {{ {} }}",
                    named
                        .iter()
                        .map(|f| format!("{0} = biwa_s{tag}_{0}.take()", f.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            s.push_str(&format!(
                "    if {p}::serialize::read_variant_is(biwa_r, \"{}\") {{\n{}      {p}::serialize::read_variant_end(biwa_r);\n{}      if {p}::serialize::read_failed(biwa_r) {{ return {p}::serialize::read_err(biwa_r); }}\n      return {p}::serialize::read_ok(biwa_r, {value});\n    }}\n",
                v.name,
                self.read_fields(&owner, &fields, "      ", &tag),
                self.require_fields(&owner, &fields, "      ", &tag),
            ));
        }
        s.push_str(&format!(
            "    {p}::serialize::read_variant_end(biwa_r);\n    {p}::serialize::read_unknown_variant(biwa_r, \"{name}\")\n  }}\n}}\n"
        ));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use biwac_base::{ModId, ModPath};

    fn parse(src: &str, interner: &mut IdentInterner) -> ModAst {
        let id = ModId::new_in_self(0);
        let tokens = biwac_lexer::lex(interner, id, src).expect("lex");
        biwac_parser::Parser::new(id, ModPath::Main, tokens, interner)
            .try_parse()
            .expect("parse")
    }

    #[test]
    fn generated_impls_parse_and_name_fields_and_variants() {
        let src = r#"
[[serialize]]
struct State[T] { n: Int, items: Vec[T], name: package::string::String }

[[serialize]]
enum Shape { Empty, Pair(Int, Float), Named { label: String, on: Bool } }

struct NotMarked { n: Int }
"#;
        let mut interner = IdentInterner::default();
        let ast = parse(src, &mut interner);
        let generated = generate(&ast, &interner, "std").expect("something is generated");
        // 生成したものは、元のソースの後ろに足して構文解析できる。
        let whole = format!("{src}\n{generated}");
        parse(&whole, &mut interner);

        assert!(
            generated
                .contains("impl[T: std::serialize::Serialize] State[T]: std::serialize::Serialize")
        );
        assert!(generated.contains("Slot[Vec[T]]"));
        assert!(generated.contains("Slot[package::string::String]"));
        assert!(generated.contains("std::serialize::struct_field(biwa_w, \"items\")"));
        assert!(
            generated
                .contains("fn serialize[BiwaW: std::serialize::Serializer](self, biwa_w: BiwaW)")
        );
        assert!(generated.contains("Shape::Pair(biwa_v_0, biwa_v_1)"));
        assert!(generated.contains("std::serialize::read_variant_is(biwa_r, \"Named\")"));
        assert!(!generated.contains("NotMarked"));
    }

    #[test]
    fn nothing_is_generated_without_the_attribute() {
        let mut interner = IdentInterner::default();
        let ast = parse("struct A { n: Int }", &mut interner);
        assert!(generate(&ast, &interner, "std").is_none());
    }
}
