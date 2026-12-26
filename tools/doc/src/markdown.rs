//! JSON の形 ([`model::Package`]) から Markdown の木を作る。
//!
//! 並べ方は rustdoc と同じ: モジュールごとのディレクトリに `index.md`、
//! 型・trait・関数ごとに `struct.Foo.md` などのページ。フィールド・variant・impl の関数は、
//! その型のページの中に並べる。デザインの情報は持たない (素の Markdown)。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::{Id, Inner, Item, ItemKind, Package};

/// 作るファイル (出力先のディレクトリからの相対パスと中身)。
pub fn render(pkg: &Package) -> Vec<(PathBuf, String)> {
    let mut pages = Pages::default();
    pages.assign_module(pkg, &pkg.root, PathBuf::from(&pkg.name));
    let mut out = Vec::new();
    for (id, path) in &pages.order {
        let item = &pkg.index[id];
        let text = if item.kind == ItemKind::Module {
            module_page(pkg, &pages, item, path, id == &pkg.root)
        } else {
            item_page(pkg, &pages, item, path)
        };
        out.push((path.clone(), text));
    }
    out
}

/// 項目の Id → その項目が載るページ。
#[derive(Default)]
struct Pages {
    page_of: HashMap<Id, PathBuf>,
    /// ページを持つ項目 (作る順)。
    order: Vec<(Id, PathBuf)>,
}

impl Pages {
    fn assign_module(&mut self, pkg: &Package, id: &Id, dir: PathBuf) {
        let Some(item) = pkg.index.get(id) else {
            return;
        };
        let page = dir.join("index.md");
        if self.page_of.contains_key(id) {
            return;
        }
        self.page_of.insert(id.clone(), page.clone());
        self.order.push((id.clone(), page));
        let Inner::Module(m) = &item.inner else {
            return;
        };
        for child in &m.items {
            let Some(c) = pkg.index.get(child) else {
                continue;
            };
            if c.kind == ItemKind::Module {
                self.assign_module(pkg, child, dir.join(&c.name));
            } else if let Some(prefix) = c.kind.page_prefix() {
                let page = dir.join(format!("{prefix}.{}.md", c.name));
                if self.page_of.contains_key(child) {
                    continue;
                }
                self.page_of.insert(child.clone(), page.clone());
                self.order.push((child.clone(), page.clone()));
                for member in members(pkg, c) {
                    self.page_of.entry(member).or_insert_with(|| page.clone());
                }
            }
        }
    }

    /// `from` のページから `id` の載るページへの相対リンク。
    fn link(&self, from: &Path, id: &str) -> Option<String> {
        let to = self.page_of.get(id)?;
        Some(relative(from, to))
    }
}

/// 型・trait のページの中に載る項目 (フィールド・variant・impl の関数など)。
fn members(pkg: &Package, item: &Item) -> Vec<Id> {
    let mut out = Vec::new();
    let push_impls = |impls: &[crate::model::Impl], out: &mut Vec<Id>| {
        for i in impls {
            out.extend(i.items.iter().cloned());
        }
    };
    match &item.inner {
        Inner::Struct(s) => {
            out.extend(s.fields.iter().cloned());
            push_impls(&s.impls, &mut out);
        }
        Inner::Enum(e) => {
            for v in &e.variants {
                out.push(v.clone());
                if let Some(Item {
                    inner: Inner::Variant(crate::model::Variant::Struct { fields }),
                    ..
                }) = pkg.index.get(v)
                {
                    out.extend(fields.iter().cloned());
                }
            }
            push_impls(&e.impls, &mut out);
        }
        Inner::TypeAlias(t) => push_impls(&t.impls, &mut out),
        Inner::Trait(t) => out.extend(t.items.iter().cloned()),
        _ => {}
    }
    out
}

fn relative(from: &Path, to: &Path) -> String {
    let from_dir: Vec<_> = from
        .parent()
        .map(|p| p.components().collect())
        .unwrap_or_default();
    let to_parts: Vec<_> = to.components().collect();
    let common = from_dir
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = Vec::new();
    for _ in common..from_dir.len() {
        parts.push("..".to_string());
    }
    for c in &to_parts[common..] {
        parts.push(c.as_os_str().to_string_lossy().into_owned());
    }
    parts.join("/")
}

/// doc の最初の段落を 1 行にしたもの (一覧の要約)。
fn summary(docs: Option<&str>) -> Option<String> {
    let docs = docs?;
    let para: Vec<&str> = docs
        .lines()
        .skip_while(|l| l.trim().is_empty())
        .take_while(|l| !l.trim().is_empty())
        .map(str::trim)
        .collect();
    if para.is_empty() {
        None
    } else {
        Some(para.join(" "))
    }
}

fn kind_title(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Module => "Module",
        ItemKind::Struct => "Struct",
        ItemKind::Enum => "Enum",
        ItemKind::Variant => "Variant",
        ItemKind::Field => "Field",
        ItemKind::Trait => "Trait",
        ItemKind::TypeAlias => "Type alias",
        ItemKind::Function => "Function",
        ItemKind::AssocType => "Associated type",
    }
}

fn code(s: &str) -> String {
    // 中に ` があっても崩れないようにする。
    if s.contains('`') {
        format!("`` {s} ``")
    } else {
        format!("`{s}`")
    }
}

fn push_docs(out: &mut String, docs: Option<&str>) {
    if let Some(d) = docs
        && !d.trim().is_empty()
    {
        out.push_str(d.trim_end());
        out.push_str("\n\n");
    }
}

fn push_source(out: &mut String, item: &Item) {
    if let Some(s) = &item.source {
        out.push_str(&format!("Source: `{}:{}`\n\n", s.file, s.line));
    }
}

fn module_page(pkg: &Package, pages: &Pages, item: &Item, path: &Path, is_root: bool) -> String {
    let mut out = String::new();
    if is_root {
        out.push_str(&format!("# Package `{}`\n\n", pkg.name));
        if !pkg.version.is_empty() {
            out.push_str(&format!("Version: {}\n\n", pkg.version));
        }
        if let Some(d) = &pkg.description {
            out.push_str(&format!("{d}\n\n"));
        }
    } else {
        out.push_str(&format!("# Module `{}`\n\n", item.id));
    }
    push_docs(&mut out, item.docs.as_deref());
    let Inner::Module(m) = &item.inner else {
        return out;
    };

    let section = |out: &mut String, title: &str, kind: ItemKind| {
        let items: Vec<&Item> = m
            .items
            .iter()
            .filter_map(|i| pkg.index.get(i))
            .filter(|i| i.kind == kind)
            .collect();
        if items.is_empty() {
            return;
        }
        out.push_str(&format!("## {title}\n\n"));
        for i in items {
            let name = code(&i.name);
            let entry = match pages.link(path, &i.id) {
                Some(l) => format!("[{name}]({l})"),
                None => name,
            };
            match summary(i.docs.as_deref()) {
                Some(s) => out.push_str(&format!("- {entry}: {s}\n")),
                None => out.push_str(&format!("- {entry}\n")),
            }
        }
        out.push('\n');
    };
    section(&mut out, "Modules", ItemKind::Module);
    if !m.reexports.is_empty() {
        out.push_str("## Re-exports\n\n");
        for r in &m.reexports {
            let decl = format!(
                "{}import {}{};",
                r.visibility.prefix(),
                r.path,
                if r.glob {
                    "::*".to_string()
                } else if r.name.as_deref() != r.path.rsplit("::").next() {
                    format!(" as {}", r.name.as_deref().unwrap_or_default())
                } else {
                    String::new()
                }
            );
            let mut line = format!("- {}", code(&decl));
            if let Some(t) = &r.target {
                match pages.link(path, t) {
                    Some(l) => line.push_str(&format!(": [{}]({l})", code(t))),
                    None => line.push_str(&format!(": {}", code(t))),
                }
            }
            out.push_str(&line);
            out.push('\n');
            if let Some(s) = summary(r.docs.as_deref()) {
                out.push_str(&format!("  {s}\n"));
            }
        }
        out.push('\n');
    }
    section(&mut out, "Structs", ItemKind::Struct);
    section(&mut out, "Enums", ItemKind::Enum);
    section(&mut out, "Traits", ItemKind::Trait);
    section(&mut out, "Type aliases", ItemKind::TypeAlias);
    section(&mut out, "Functions", ItemKind::Function);
    out
}

fn signature_block(out: &mut String, item: &Item) {
    let mut lines: Vec<String> = item
        .attrs
        .iter()
        // `lang` はコンパイラの内部の印なので出さない。
        .filter(|a| !a.starts_with("lang"))
        .map(|a| format!("[[{a}]]"))
        .collect();
    if let Some(s) = &item.signature {
        lines.push(s.clone());
    }
    if lines.is_empty() {
        return;
    }
    out.push_str("```biwa\n");
    for l in lines {
        out.push_str(&l);
        out.push('\n');
    }
    out.push_str("```\n\n");
}

/// 型のページの中の項目 1 つ (見出しは `level` 段)。
///
/// `fallback_docs` は、項目自身に doc が無いときに代わりに出すもの (trait impl の項目なら trait の側の doc)。
fn member(out: &mut String, pkg: &Package, id: &str, level: usize, fallback_docs: Option<&str>) {
    let Some(item) = pkg.index.get(id) else {
        return;
    };
    let title = item.signature.clone().unwrap_or_else(|| item.name.clone());
    out.push_str(&format!("{} {}\n\n", "#".repeat(level), code(&title)));
    push_docs(out, item.docs.as_deref().or(fallback_docs));
    if let Inner::Variant(crate::model::Variant::Struct { fields }) = &item.inner {
        for f in fields {
            if let Some(fi) = pkg.index.get(f) {
                let t = fi.signature.clone().unwrap_or_else(|| fi.name.clone());
                out.push_str(&format!("- {}\n", code(&t)));
                if let Some(d) = fi.docs.as_deref().filter(|d| !d.trim().is_empty()) {
                    // フィールドの doc は項目の下に字下げして全部出す (段落が複数あってもよい)。
                    out.push('\n');
                    for l in d.trim_end().lines() {
                        if l.trim().is_empty() {
                            out.push('\n');
                        } else {
                            out.push_str(&format!("  {l}\n"));
                        }
                    }
                    out.push('\n');
                }
            }
        }
        if !fields.is_empty() {
            out.push('\n');
        }
    }
}

/// trait impl の項目 `id` に対応する、trait の側の項目の doc。
fn trait_item_docs<'a>(pkg: &'a Package, imp: &crate::model::Impl, id: &str) -> Option<&'a str> {
    let Some(crate::model::Type::Path {
        id: Some(trait_id), ..
    }) = &imp.trait_
    else {
        return None;
    };
    let name = &pkg.index.get(id)?.name;
    pkg.index
        .get(&format!("{trait_id}::{name}"))?
        .docs
        .as_deref()
}

fn impls_section(out: &mut String, pkg: &Package, impls: &[crate::model::Impl]) {
    let (inherent, traits): (Vec<_>, Vec<_>) = impls.iter().partition(|i| i.trait_.is_none());
    if !inherent.is_empty() {
        out.push_str("## Implementations\n\n");
        for i in inherent {
            out.push_str(&format!("### {}\n\n", code(&i.header())));
            for id in &i.items {
                member(out, pkg, id, 4, None);
            }
        }
    }
    if !traits.is_empty() {
        out.push_str("## Trait implementations\n\n");
        for i in traits {
            out.push_str(&format!("### {}\n\n", code(&i.header())));
            for id in &i.items {
                member(out, pkg, id, 4, trait_item_docs(pkg, i, id));
            }
        }
    }
}

fn item_page(pkg: &Package, pages: &Pages, item: &Item, path: &Path) -> String {
    let mut out = format!("# {} `{}`\n\n", kind_title(item.kind), item.id);
    signature_block(&mut out, item);
    push_source(&mut out, item);
    push_docs(&mut out, item.docs.as_deref());
    match &item.inner {
        Inner::Struct(s) => {
            if !s.fields.is_empty() {
                out.push_str("## Fields\n\n");
                for f in &s.fields {
                    member(&mut out, pkg, f, 3, None);
                }
            }
            impls_section(&mut out, pkg, &s.impls);
        }
        Inner::Enum(e) => {
            if !e.variants.is_empty() {
                out.push_str("## Variants\n\n");
                for v in &e.variants {
                    member(&mut out, pkg, v, 3, None);
                }
            }
            impls_section(&mut out, pkg, &e.impls);
        }
        Inner::TypeAlias(t) => impls_section(&mut out, pkg, &t.impls),
        Inner::Trait(t) => {
            let (types, fns): (Vec<&Id>, Vec<&Id>) = t.items.iter().partition(|i| {
                pkg.index
                    .get(*i)
                    .is_some_and(|i| i.kind == ItemKind::AssocType)
            });
            if !types.is_empty() {
                out.push_str("## Associated types\n\n");
                for i in types {
                    member(&mut out, pkg, i, 3, None);
                }
            }
            if !fns.is_empty() {
                out.push_str("## Functions\n\n");
                for i in fns {
                    member(&mut out, pkg, i, 3, None);
                }
            }
            if !t.implementors.is_empty() {
                out.push_str("## Implementors\n\n");
                for i in &t.implementors {
                    let header = code(&i.header());
                    let target = match &i.for_ {
                        crate::model::Type::Path { id: Some(id), .. } => pages.link(path, id),
                        _ => None,
                    };
                    match target {
                        Some(l) => out.push_str(&format!("- [{header}]({l})\n")),
                        None => out.push_str(&format!("- {header}\n")),
                    }
                }
                out.push('\n');
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_links() {
        assert_eq!(
            relative(
                Path::new("std/game/index.md"),
                Path::new("std/game/ui/struct.W.md")
            ),
            "ui/struct.W.md"
        );
        assert_eq!(
            relative(
                Path::new("std/game/ui/index.md"),
                Path::new("std/option/enum.Option.md")
            ),
            "../../option/enum.Option.md"
        );
        assert_eq!(
            relative(Path::new("std/index.md"), Path::new("std/index.md")),
            "index.md"
        );
    }
}
