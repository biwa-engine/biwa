//! パスの解決 (v1: CST だけで、同じパッケージの中の宣言・import・依存パッケージの名前)。
//!
//! 名前の引き方はコンパイラと同じ順にする (`docs/useful-import-patterns-impl-status.md` §4.2):
//! モジュールの子 → 明示した import → glob → パッケージ名。可視性は見ない。

use biwa_lsp_lexer::SyntaxKind;

use crate::package::{DefIdx, DefKind, ModIdx, Pkg, Seg, name_token};

/// パスが指すもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// このパッケージの宣言。
    Def(DefIdx),
    /// このパッケージの型の中のもの (`Option::Some`、`Self::Item` など)。
    Member(DefIdx, Vec<String>),
    /// 依存パッケージのもの (パッケージ名から始まるパス)。
    External(Vec<String>),
}

const MAX_DEPTH: usize = 16;

impl Pkg {
    /// モジュール `m` に書いたパスを解決する。
    pub fn resolve(&self, m: ModIdx, segs: &[Seg]) -> Option<Target> {
        self.resolve_at(m, segs, 0)
    }

    fn resolve_at(&self, m: ModIdx, segs: &[Seg], depth: usize) -> Option<Target> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (first, rest) = segs.split_first()?;
        let mut cur = match first {
            Seg::Package => Target::Def(self.modules[self.root()].def),
            Seg::Super => {
                let mut mm = self.modules[m].parent?;
                let mut rest = rest;
                while let Some((Seg::Super, r)) = rest.split_first() {
                    mm = self.modules[mm].parent?;
                    rest = r;
                }
                return self.walk(Target::Def(self.modules[mm].def), rest, depth);
            }
            Seg::SelfType => return None,
            Seg::Name(n) => self.lookup_first(m, n, depth)?,
        };
        cur = self.walk(cur, rest, depth)?;
        Some(cur)
    }

    fn walk(&self, mut cur: Target, rest: &[Seg], depth: usize) -> Option<Target> {
        for seg in rest {
            cur = self.step(cur, seg.text(), depth)?;
        }
        Some(cur)
    }

    fn lookup_first(&self, m: ModIdx, name: &str, depth: usize) -> Option<Target> {
        if let Some(t) = self.lookup_in_module(m, name, depth) {
            return Some(t);
        }
        if self.deps.contains_key(name) {
            return Some(Target::External(vec![name.to_string()]));
        }
        None
    }

    fn step(&self, cur: Target, name: &str, depth: usize) -> Option<Target> {
        match cur {
            Target::Def(d) => match self.defs[d].kind {
                DefKind::Module(mm) => self.lookup_in_module(mm, name, depth),
                _ => Some(Target::Member(d, vec![name.to_string()])),
            },
            Target::Member(d, mut v) => {
                v.push(name.to_string());
                Some(Target::Member(d, v))
            }
            Target::External(mut v) => {
                v.push(name.to_string());
                Some(Target::External(v))
            }
        }
    }

    /// モジュール `m` の中の名前 (子 → 明示した import → glob)。
    pub fn lookup_in_module(&self, m: ModIdx, name: &str, depth: usize) -> Option<Target> {
        if depth > MAX_DEPTH {
            return None;
        }
        let module = &self.modules[m];
        if let Some(&d) = module.items.iter().find(|&&d| self.defs[d].name == name) {
            return Some(Target::Def(d));
        }
        for i in &module.imports {
            if !i.glob && i.name.as_deref() == Some(name) {
                return self.resolve_at(m, &i.path, depth + 1);
            }
        }
        // 依存パッケージの glob の中身は、v1 では読まない。
        for i in module.imports.iter().filter(|i| i.glob) {
            let Some(Target::Def(d)) = self.resolve_at(m, &i.path, depth + 1) else {
                continue;
            };
            match self.defs[d].kind {
                DefKind::Module(mm) => {
                    if let Some(t) = self.lookup_in_module(mm, name, depth + 1) {
                        return Some(t);
                    }
                }
                DefKind::Enum if self.variant_names(d).iter().any(|v| v == name) => {
                    return Some(Target::Member(d, vec![name.to_string()]));
                }
                _ => {}
            }
        }
        None
    }

    pub fn variant_names(&self, d: DefIdx) -> Vec<String> {
        let Some(node) = &self.defs[d].node else {
            return Vec::new();
        };
        node.children()
            .filter(|c| c.kind() == SyntaxKind::VariantDecl)
            .filter_map(|v| name_token(&v).map(|t| t.text().to_string()))
            .collect()
    }
}
