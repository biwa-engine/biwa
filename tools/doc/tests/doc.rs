//! `tests/fixtures/sample` を読んだ結果を確かめる。

use std::path::{Path, PathBuf};

use biwadoc::model::{Inner, Item, ItemKind, Package, Type, Variant, Visibility};
use biwadoc::{Options, Warning, document_package};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample")
}

fn doc(private: bool) -> (Package, Vec<Warning>) {
    document_package(&fixture(), Options { private }).expect("documents the fixture")
}

fn item<'a>(pkg: &'a Package, id: &str) -> &'a Item {
    pkg.index
        .get(id)
        .unwrap_or_else(|| panic!("`{id}` is not in the index: {:?}", pkg.index.keys()))
}

fn docs(pkg: &Package, id: &str) -> Option<String> {
    item(pkg, id).docs.clone()
}

#[test]
fn package_metadata() {
    let (pkg, _) = doc(false);
    assert_eq!(pkg.name, "sample");
    assert_eq!(pkg.version, "0.3.0");
    assert_eq!(pkg.root, "sample");
    assert_eq!(pkg.format_version, biwadoc::model::FORMAT_VERSION);
    assert!(!pkg.includes_private);
    assert!(pkg.external_packages.contains_key("std"));
}

#[test]
fn module_docs_come_from_inner_doc_comments() {
    let (pkg, _) = doc(false);
    assert_eq!(
        docs(&pkg, "sample").as_deref(),
        Some("The sample package.\n\nIt exercises **every** place a doc comment can go.")
    );
    // `mod shapes;` の前の `///` ではなく、shapes.biwa の `//!`。
    assert_eq!(docs(&pkg, "sample::shapes").as_deref(), Some("Shapes."));
}

#[test]
fn outer_doc_comments_attach_to_the_next_item() {
    let (pkg, _) = doc(false);
    // 属性の前と後ろの `///` をつなぐ。
    assert_eq!(
        docs(&pkg, "sample::Point").as_deref(),
        Some("A point.\n\nSecond paragraph.\nAfter the attribute.")
    );
    assert_eq!(item(&pkg, "sample::Point").attrs, vec!["serialize"]);
    assert_eq!(
        docs(&pkg, "sample::Point::{field}::x").as_deref(),
        Some("The x coordinate.")
    );
    assert_eq!(docs(&pkg, "sample::Point::{field}::y"), None);
    assert_eq!(
        docs(&pkg, "sample::Point::new").as_deref(),
        Some("Makes a point.")
    );
    assert_eq!(
        docs(&pkg, "sample::Shape::Empty").as_deref(),
        Some("Nothing.")
    );
    assert_eq!(
        docs(&pkg, "sample::Shape::Rect::{field}::w").as_deref(),
        Some("The width.")
    );
    assert_eq!(
        docs(&pkg, "sample::Area::area").as_deref(),
        Some("Computes the area.")
    );
    assert_eq!(
        docs(&pkg, "sample::Container::Item").as_deref(),
        Some("The element type.")
    );
    assert_eq!(docs(&pkg, "sample::Handle").as_deref(), Some("A handle."));
    assert_eq!(docs(&pkg, "sample::add").as_deref(), Some("Adds."));
    // `////` は普通のコメント。
    assert!(
        pkg.index
            .values()
            .filter_map(|i| i.docs.as_deref())
            .all(|d| !d.contains("Not a doc comment"))
    );
}

#[test]
fn fields_and_methods_with_the_same_name_have_different_ids() {
    let (pkg, _) = doc(false);
    assert_eq!(item(&pkg, "sample::Point::x").kind, ItemKind::Function);
    assert_eq!(
        item(&pkg, "sample::Point::{field}::x").kind,
        ItemKind::Field
    );
}

#[test]
fn private_items_are_left_out_by_default() {
    let (pkg, _) = doc(false);
    for id in [
        "sample::Point::{field}::hidden",
        "sample::Point::secret",
        "sample::internal_helper",
        "sample::internal",
        "sample::inner",
        "sample::inner::Hidden",
        "sample::not_public",
    ] {
        assert!(
            !pkg.index.contains_key(id),
            "`{id}` should not be documented"
        );
    }
}

#[test]
fn private_items_are_included_with_the_option() {
    let (pkg, _) = doc(true);
    assert!(pkg.includes_private);
    assert_eq!(
        item(&pkg, "sample::Point::secret").visibility,
        Visibility::Package
    );
    assert_eq!(
        item(&pkg, "sample::Point::{field}::hidden").visibility,
        Visibility::Private
    );
    item(&pkg, "sample::internal::visible_only_with_private");
    // 自分の場所で載るので、re-export は展開せずリンクにする。
    item(&pkg, "sample::inner::Hidden");
    assert!(!pkg.index.contains_key("sample::Hidden"));
    let Inner::Module(root) = &item(&pkg, "sample").inner else {
        panic!()
    };
    assert!(
        root.reexports
            .iter()
            .any(|r| r.target.as_deref() == Some("sample::inner::Hidden"))
    );
}

#[test]
fn reexports_from_a_private_module_are_inlined() {
    let (pkg, _) = doc(false);
    let hidden = item(&pkg, "sample::Hidden");
    // 元の doc の後ろに re-export の doc を足す。
    assert_eq!(
        hidden.docs.as_deref(),
        Some("Hidden in a private module.\n\nExtra docs from the re-export.")
    );
    // 中のものの Id も、外から見える場所のパスになる。
    assert_eq!(
        docs(&pkg, "sample::Hidden::hello").as_deref(),
        Some("Hello.")
    );
    // glob も展開する。
    assert_eq!(
        docs(&pkg, "sample::globbed").as_deref(),
        Some("From a glob.")
    );

    let Inner::Module(root) = &item(&pkg, "sample").inner else {
        panic!()
    };
    assert!(root.items.contains(&"sample::Hidden".to_string()));
    assert!(root.items.contains(&"sample::globbed".to_string()));
}

#[test]
fn reexports_from_a_public_module_are_links() {
    let (pkg, _) = doc(false);
    assert!(!pkg.index.contains_key("sample::Circle"));
    let Inner::Module(root) = &item(&pkg, "sample").inner else {
        panic!()
    };
    let r = &root.reexports[0];
    assert_eq!(r.name.as_deref(), Some("Circle"));
    assert_eq!(r.path, "shapes::Circle");
    assert_eq!(r.target.as_deref(), Some("sample::shapes::Circle"));
    assert!(!r.glob);
    assert_eq!(
        r.docs.as_deref(),
        Some("A re-export of a public module's item stays a link.")
    );
}

#[test]
fn impls_are_attached_to_types_and_traits() {
    let (pkg, _) = doc(false);
    let Inner::Struct(point) = &item(&pkg, "sample::Point").inner else {
        panic!()
    };
    assert_eq!(point.impls.len(), 2);
    assert_eq!(point.impls[0].header(), "impl[T] Point[T]");
    assert_eq!(
        point.impls[0].items,
        vec!["sample::Point::new", "sample::Point::x"]
    );
    assert_eq!(point.impls[1].header(), "impl[T] Point[T]: Area");
    assert_eq!(
        point.impls[1].items,
        vec!["sample::Point::{impl Area}::area"]
    );
    assert_eq!(
        docs(&pkg, "sample::Point::{impl Area}::area").as_deref(),
        Some("The area of a point.")
    );

    let Inner::Trait(area) = &item(&pkg, "sample::Area").inner else {
        panic!()
    };
    let headers: Vec<String> = area.implementors.iter().map(|i| i.header()).collect();
    assert_eq!(
        headers,
        vec![
            "impl Circle: package::Area",
            "impl[T] Point[T]: Area",
            "impl Int: Area"
        ]
    );
    // 型がこのパッケージに無い impl の関数は、impl を書いたモジュールの下。
    assert_eq!(
        area.implementors[2].items,
        vec!["sample::{impl Area for Int}::area"]
    );
    item(&pkg, "sample::{impl Area for Int}::area");
}

#[test]
fn signatures_are_formatted_on_one_line() {
    let (pkg, _) = doc(false);
    let sig = |id: &str| item(&pkg, id).signature.clone().unwrap_or_default();
    assert_eq!(sig("sample::Point"), "pub struct Point[T]");
    assert_eq!(sig("sample::add"), "pub fn add(a: Int, b: Int) -> Int");
    assert_eq!(
        sig("sample::sum"),
        "pub fn sum(f: fn(Int, Int) -> Int, xs: Int...) -> Int"
    );
    assert_eq!(
        sig("sample::Point::new"),
        "pub fn new(x: Int, y: T) -> Self"
    );
    assert_eq!(sig("sample::Area::area"), "fn area(self) -> Float");
    assert_eq!(sig("sample::Container::Item"), "type Item: Area");
    assert_eq!(
        sig("sample::Handle"),
        "pub type Handle = Option[Point[Int]]"
    );
    assert_eq!(sig("sample::Raw"), "pub type Raw");
    assert_eq!(sig("sample::Shape::Rect"), "Rect { w: Int, h: Int }");
    assert_eq!(sig("sample::Point::{field}::x"), "pub x: Int");
}

#[test]
fn types_are_structured_and_resolved() {
    let (pkg, _) = doc(false);
    let Inner::Function(sum) = &item(&pkg, "sample::sum").inner else {
        panic!()
    };
    assert!(sum.params[1].variadic);
    assert!(matches!(&sum.params[0].ty, Type::Fn { params, .. } if params.len() == 2));

    // 依存パッケージの型は、import をたどってそのパッケージの Id にする。
    let Inner::Function(first) = &item(&pkg, "sample::Container::first").inner else {
        panic!()
    };
    assert!(first.declaration && first.has_self);
    let Some(Type::Path { id, args, .. }) = &first.ret else {
        panic!()
    };
    assert_eq!(id.as_deref(), Some("std::option::Option"));
    assert_eq!(args[0].render(), "Self::Item");

    // 同じパッケージの型。
    let Inner::Field(y) = &item(&pkg, "sample::Point::{field}::y").inner else {
        panic!()
    };
    assert_eq!(y.ty, Type::Generic { name: "T".into() });
    let Inner::Variant(Variant::Tuple { types }) = &item(&pkg, "sample::Shape::Round").inner else {
        panic!()
    };
    assert!(matches!(&types[0], Type::Path { id: Some(id), .. } if id == "sample::shapes::Circle"));

    let Inner::TypeAlias(raw) = &item(&pkg, "sample::Raw").inner else {
        panic!()
    };
    assert!(raw.native && raw.ty.is_none());
}

#[test]
fn misplaced_doc_comments_are_warned_about() {
    let (_, warnings) = doc(false);
    let messages: Vec<String> = warnings
        .iter()
        .map(|w| format!("{}:{}", w.line, w.message))
        .collect();
    let has = |line: usize, text: &str| {
        warnings
            .iter()
            .any(|w| w.line == line && w.message.contains(text))
    };
    assert!(has(5, "`mod`"), "{messages:#?}");
    assert!(has(34, "not attached"), "{messages:#?}");
    assert!(has(48, "impl block"), "{messages:#?}");
    assert!(has(114, "`//!`"), "{messages:#?}");
    assert_eq!(warnings.len(), 4, "{messages:#?}");
}

#[test]
fn json_round_trips() {
    let (pkg, _) = doc(false);
    let json = serde_json::to_string(&pkg).unwrap();
    let back: Package = serde_json::from_str(&json).unwrap();
    assert_eq!(back, pkg);
}

#[test]
fn markdown_tree() {
    let (pkg, _) = doc(false);
    let files = biwadoc::markdown::render(&pkg);
    let mut paths: Vec<String> = files
        .iter()
        .map(|(p, _)| p.to_string_lossy().replace('\\', "/"))
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            "sample/enum.Shape.md",
            "sample/fn.add.md",
            "sample/fn.globbed.md",
            "sample/fn.sum.md",
            "sample/index.md",
            "sample/shapes/index.md",
            "sample/shapes/struct.Circle.md",
            "sample/struct.Hidden.md",
            "sample/struct.Point.md",
            "sample/trait.Area.md",
            "sample/trait.Container.md",
            "sample/type.Handle.md",
            "sample/type.Raw.md",
        ]
    );
    let page = |p: &str| {
        files
            .iter()
            .find(|(path, _)| path.to_string_lossy().replace('\\', "/") == p)
            .map(|(_, t)| t.clone())
            .unwrap()
    };
    let index = page("sample/index.md");
    assert!(index.contains("- [`shapes`](shapes/index.md): Shapes.\n"));
    assert!(index.contains(
        "- `pub import shapes::Circle;`: [`sample::shapes::Circle`](shapes/struct.Circle.md)\n"
    ));
    assert!(index.contains("- [`Point`](struct.Point.md): A point.\n"));
    let area = page("sample/trait.Area.md");
    assert!(area.contains("- [`impl[T] Point[T]: Area`](struct.Point.md)\n"));
    assert!(area.contains("- `impl Int: Area`\n"));
    let point = page("sample/struct.Point.md");
    assert!(point.contains("```biwa\n[[serialize]]\npub struct Point[T]\n```\n"));
    assert!(point.contains("### `pub x: Int`\n\nThe x coordinate.\n"));
    // A trait impl item without docs shows the docs of the trait's item.
    let circle = page("sample/shapes/struct.Circle.md");
    assert!(circle.contains("#### `fn area(self) -> Float`\n\nComputes the area.\n"));
}
