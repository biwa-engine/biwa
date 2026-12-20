//! 単相化された MIR から WAT (WebAssembly のテキスト形式) を生成する。
//!
//! # なぜテキストか
//!
//! `[[native(arch="wasm")]]` の本体が WAT で書かれているためである。
//! バイナリを直接組み立てると、native の本体を差し込むために
//! WAT のパーサを別途持つことになる。テキストなら同じ土俵で連結できる。
//!
//! # 値の表現
//!
//! | biwa | wasm |
//! |---|---|
//! | `Int` | `i32` |
//! | `Float` | `f32` |
//! | `Bool` | `i32` (0/1) |
//! | `Void` | 値なし |
//! | struct | `(ref null $S)` — WasmGC の struct |
//! | native 型 | その native 本体に書かれた wasm 型 |
//! | 関数型 `fn(A) -> B` | `(ref null $F)` — 型付き関数参照。`$F` は `(func (param A) (result B))` |
//! | `Array[T]` (lang item `array`) | `(ref null $A)` — WasmGC の配列。`$A` は `(array (mut T))` で、単相化ごとに 1 つ |
//!
//! 関数型の値は `ref.func` で作り、`call_ref` で呼ぶ。
//! 関数型の定義は struct と同じ再帰グループに置く (互いに参照しうるため)。
//! 再帰グループの中の型は、グループの外で同じ形に書いた型とは別物になる
//! (iso-recursive な同一性)。そこで値として参照される関数は、
//! シグニチャを `(type $F)` で明示してその型を名乗らせる。
//!
//! 線形メモリは、文字列リテラルの静的プールと、ホストへ渡すバイト列のスクラッチ領域にだけ使う。
//! 値のヒープは WasmGC が持ち、シャドースタックは要らない
//! (biwa に `&` が無く、local のアドレスを取る手段が無いため)。

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use biwac_base::InternedIdent;
use biwac_hir::{FnTy, Ty, TyKind};
use biwac_mir::{
    AggregateKind, BasicBlock, BinOp, Body, Callee, Const, InstanceKey, Local, MirItem, MonoMir,
    MonoTyDefKind, NativeItem, Operand, Place, PlaceElem, Rvalue, StatementKind, TerminatorKind,
    TyInstanceKey, UnOp,
};
use biwac_span::TyDefId;

use crate::arch::wasm::structure::{Structured, structure};
use crate::mangle::Mangler;

/// 静的プールの終わり (スクラッチ領域の始まり) を持つ global の名前。
///
/// `__biwa_static_end` として export もする。std の native は `global.get $__biwa_static_end` で読む。
/// `[0, STATIC_END)` は文字列リテラルの UTF-8 で、読み取り専用の約束である。
const STATIC_END_GLOBAL: &str = "__biwa_static_end";

/// スクラッチ領域の始まりの整列 (後で i32 / f32 を書き込むときのため)。
const SCRATCH_ALIGN: u32 = 8;

/// ランタイムが起動時に呼ぶ関数 (`fn main()`) の名前。
const ENTRYPOINT_NAME: &str = "__biwa_entrypoint";

#[derive(Debug)]
pub enum WasmError {
    /// エントリポイントが無い。
    NoEntryPoint,
    /// この型を wasm の型に落とせない。
    UnsupportedType { ty: String },
    /// 呼び先の実体が見つからない。
    MissingInstance { name: String },
    /// 制御フローを構造化できなかった。
    Structure(String),
}

impl std::fmt::Display for WasmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoEntryPoint => write!(f, "no entry point to generate wasm from"),
            Self::UnsupportedType { ty } => {
                write!(f, "`{ty}` cannot be represented in wasm yet")
            }
            Self::MissingInstance { name } => {
                write!(f, "the instance `{name}` was not monomorphized")
            }
            Self::Structure(m) => write!(f, "{m}"),
        }
    }
}

/// 単相化されたプログラム全体から WAT を作る。
pub fn emit(
    mono: &MonoMir,
    mangler: &Mangler,
    host_exports: &biwac_host_export::HostExportTable,
    lang_items: &biwac_lang_item::LangItemTable,
) -> Result<String, WasmError> {
    let array = lang_items
        .get(&biwac_lang_item::LangItem::Array)
        .map(TyDefId::new);
    let string_static = lang_items
        .get(&biwac_lang_item::LangItem::StringStatic)
        .map(biwac_span::ValDefId::new);
    Emitter::new(mono, mangler, host_exports, array, string_static).run()
}

struct Emitter<'a> {
    mono: &'a MonoMir,
    mangler: &'a Mangler<'a>,
    /// `[[host_export="..."]]` が付いた関数。export を出すのに使う。
    host_exports: &'a biwac_host_export::HostExportTable,
    /// 実体 → wasm の関数名。
    fn_names: HashMap<InstanceKey, String>,
    /// 具体型 → wasm の型名 (struct と enum の親型)。
    ty_names: HashMap<TyInstanceKey, String>,
    /// (enum の実体, バリアント番号) → 子型の名前。
    variant_ty_names: HashMap<(TyInstanceKey, u32), String>,
    /// 具体型 → native 本体に書かれた wasm 型 (native type alias のみ)。
    native_tys: HashMap<TyInstanceKey, String>,
    /// `Array[T]` の実体 → wasm の配列型の名前。並びは発見順 (出力を決定的にするため)。
    array_tys: Vec<(TyInstanceKey, String)>,
    /// 文字列リテラルの (線形メモリ上の先頭, バイト長, コードポイント数)。
    strings: Vec<(u32, u32, u32)>,
    /// 静的プールの終わり (スクラッチの始まり)。[`SCRATCH_ALIGN`] に揃えてある。
    static_end: u32,
    /// 文字列リテラルを作る関数 (lang item `string_static`) の wasm での名前。
    string_static: Option<String>,
    /// 関数型 → wasm の関数型の名前。並びは出現順 (出力を決定的にするため)。
    fn_tys: Vec<(FnTy, String)>,
    /// `ref.func` で参照した関数。`(elem declare func ..)` に並べる。
    ///
    /// wasm は、本体の外 (要素セグメントなど) で宣言された関数にしか
    /// `ref.func` を許さない。
    referenced_fns: RefCell<BTreeSet<String>>,
    /// trait object の型 → wasm の型名の頭 (`__dyn.d<i>`)。並びは `MonoMir::dyn_tys` と同じ。
    dyn_names: Vec<(Ty, String)>,
}

/// trait object の元の値として、`Int` / `Uint` / `Bool` を入れる箱の型 (`anyref` に入れるため)。
const BOX_I32: &str = "__box.i32";
/// trait object の元の値として、`Float` を入れる箱の型。
const BOX_F32: &str = "__box.f32";

/// enum のタグを入れるフィールドの名前。
///
/// biwa の識別子は `$` で始まらないので、利用者のフィールドと衝突しない。
const ENUM_TAG_FIELD: &str = "$__tag";

impl<'a> Emitter<'a> {
    fn new(
        mono: &'a MonoMir,
        mangler: &'a Mangler<'a>,
        host_exports: &'a biwac_host_export::HostExportTable,
        array: Option<TyDefId>,
        string_static: Option<biwac_span::ValDefId>,
    ) -> Self {
        // 名前は実体の索引を添えて一意にする。
        // 同じシンボルでもジェネリック引数が違えば別の関数になるためである。
        let fn_names: HashMap<InstanceKey, String> = mono
            .instances
            .iter()
            .enumerate()
            .map(|(i, inst)| {
                let base = mangler.get_value_mangled(&inst.key.def_id);
                (inst.key.clone(), format!("{base}.i{i}"))
            })
            .collect();

        let mut ty_names = HashMap::new();
        let mut native_tys = HashMap::new();
        let mut array_tys = Vec::new();
        // enum のバリアントごとの子型の名前。(実体, バリアント番号) で引く。
        let mut variant_ty_names: HashMap<(TyInstanceKey, u32), String> = HashMap::new();
        for (i, def) in mono.types.iter().enumerate() {
            match &def.kind {
                MonoTyDefKind::Struct { .. } => {
                    let base = mangler.get_type_mangled(&def.key.def_id);
                    ty_names.insert(def.key.clone(), format!("{base}.t{i}"));
                }
                MonoTyDefKind::Enum { variants } => {
                    // 親型はタグだけを持つ。値はバリアントごとの子型が持つ。
                    let base = mangler.get_type_mangled(&def.key.def_id);
                    let parent = format!("{base}.t{i}");
                    for (n, _) in variants.iter().enumerate() {
                        variant_ty_names
                            .insert((def.key.clone(), n as u32), format!("{parent}.v{n}"));
                    }
                    ty_names.insert(def.key.clone(), parent);
                }
                // `Array[T]` は native 型として宣言されるが、本体は使わない。
                // 要素の型ごとに配列型を作る。
                MonoTyDefKind::Native { .. } if Some(def.key.def_id) == array => {
                    array_tys.push((def.key.clone(), format!("__arr.a{i}")));
                }
                MonoTyDefKind::Native { code } => {
                    native_tys.insert(def.key.clone(), code.trim().to_string());
                }
            }
        }

        // 文字列は 1 バイト境界で詰める。読み取り専用の定数置き場なので整列は要らない。
        // 同じ内容のリテラルは単相化で 1 つにまとまっている (`StringPool`)。
        let mut strings = Vec::new();
        let mut offset = 0u32;
        for (_, s) in mono.strings.iter() {
            let len = s.len() as u32;
            strings.push((offset, len, s.chars().count() as u32));
            offset += len;
        }
        let static_end = offset.div_ceil(SCRATCH_ALIGN) * SCRATCH_ALIGN;

        let string_static = string_static.and_then(|def_id| {
            mono.instances
                .iter()
                .find(|i| i.key.def_id == def_id && i.key.args.is_empty())
                .map(|i| fn_names[&i.key].clone())
        });

        // 関数型を集める。値の型として現れうる場所 (型の定義のフィールド、
        // 関数の引数・local・戻り値) と、値として参照される関数のシグニチャである。
        let mut fn_tys: Vec<FnTy> = Vec::new();
        for def in &mono.types {
            match &def.kind {
                MonoTyDefKind::Struct { members } => {
                    for (_, ty) in members {
                        collect_fn_tys(ty, &mut fn_tys);
                    }
                }
                MonoTyDefKind::Enum { variants } => {
                    for v in variants {
                        for (_, ty) in &v.fields {
                            collect_fn_tys(ty, &mut fn_tys);
                        }
                    }
                }
                MonoTyDefKind::Native { .. } => {}
            }
        }
        for (key, _) in &array_tys {
            for ty in &key.args {
                collect_fn_tys(ty, &mut fn_tys);
            }
        }
        for inst in &mono.instances {
            match &inst.item {
                MirItem::Body(b) => {
                    for local in &b.locals {
                        collect_fn_tys(&local.ty, &mut fn_tys);
                    }
                    for_each_fn_def(b, |def_id, genargs| {
                        let key = InstanceKey::new(def_id, genargs.clone());
                        if let Some(inst) = mono.instances.iter().find(|i| i.key == key) {
                            push_fn_ty(instance_fn_ty(&inst.item), &mut fn_tys);
                        }
                    });
                }
                MirItem::Native(n) => {
                    for ty in n.self_ty.iter().chain(n.args.iter()).chain([&n.rty]) {
                        collect_fn_tys(ty, &mut fn_tys);
                    }
                }
            }
        }
        for d in &mono.dyn_tys {
            for (args, rty) in &d.methods {
                for ty in args.iter().chain([rty]) {
                    collect_fn_tys(ty, &mut fn_tys);
                }
            }
        }
        let fn_tys = fn_tys
            .into_iter()
            .enumerate()
            .map(|(i, f)| (f, format!("__fn.f{i}")))
            .collect();
        let dyn_names = mono
            .dyn_tys
            .iter()
            .enumerate()
            .map(|(i, d)| (d.ty.clone(), format!("__dyn.d{i}")))
            .collect();

        Self {
            mono,
            mangler,
            host_exports,
            fn_names,
            ty_names,
            variant_ty_names,
            native_tys,
            array_tys,
            strings,
            static_end,
            string_static,
            fn_tys,
            referenced_fns: RefCell::new(BTreeSet::new()),
            dyn_names,
        }
    }

    fn run(self) -> Result<String, WasmError> {
        let entry = self.mono.entry.ok_or(WasmError::NoEntryPoint)?;

        let mut out = String::new();
        out.push_str("(module\n");

        // --- 前置のネイティブコード (ホスト関数の import) ---
        //
        // import の名前空間は std とエンジンが合意するもので、
        // コンパイラは中身を見ずにそのまま置く。
        for native in &self.mono.module_natives {
            for line in native.lines() {
                let line = line.trim_end();
                if line.trim().is_empty() {
                    continue;
                }
                let _ = writeln!(out, "  {line}");
            }
        }
        out.push('\n');

        // --- 線形メモリ ---
        //
        // `[0, static_end)` は文字列リテラルの静的プール (読み取り専用の約束)。
        // その後ろはスクラッチ領域で、std が syscall に渡すバイト列を一時的に書く (`memory.grow` で伸びる)。
        // ホストはここから `(ptr, len)` で UTF-8 を読む。memory はリテラルが無くてもいつも出す。
        //
        // 静的プールの後ろに 1 ページ以上の余白を残しておく。
        let pages = (self.static_end / 65536) + 1;
        let _ = writeln!(out, "  (memory (export \"memory\") {pages})");
        let _ = writeln!(
            out,
            "  (global ${STATIC_END_GLOBAL} i32 (i32.const {}))",
            self.static_end
        );
        let _ = writeln!(
            out,
            "  (export \"{STATIC_END_GLOBAL}\" (global ${STATIC_END_GLOBAL}))"
        );
        for ((offset, _, _), (_, s)) in self.strings.iter().zip(self.mono.strings.iter()) {
            let _ = writeln!(out, "  (data (i32.const {offset}) \"{}\")", escape_data(s));
        }
        out.push('\n');

        // --- 型 ---
        //
        // 相互に参照しうるので 1 つの再帰グループにまとめる。
        let defs: Vec<_> = self
            .mono
            .types
            .iter()
            .filter(|d| {
                matches!(
                    d.kind,
                    MonoTyDefKind::Struct { .. } | MonoTyDefKind::Enum { .. }
                )
            })
            .collect();
        if !defs.is_empty()
            || !self.fn_tys.is_empty()
            || !self.array_tys.is_empty()
            || !self.dyn_names.is_empty()
        {
            out.push_str("  (rec\n");
            // trait object: vtable の各項目の関数型、vtable、`{ 元の値, vtable }` の組。
            if !self.dyn_names.is_empty() {
                let _ = writeln!(out, "    (type ${BOX_I32} (struct (field i32)))");
                let _ = writeln!(out, "    (type ${BOX_F32} (struct (field f32)))");
            }
            for (d, (_, name)) in self.mono.dyn_tys.iter().zip(&self.dyn_names) {
                let mut vt_fields = String::new();
                for (k, (args, rty)) in d.methods.iter().enumerate() {
                    let mut sig = " (param anyref)".to_string();
                    for a in args {
                        let _ = write!(sig, " (param {})", self.wasm_ty(a)?);
                    }
                    if !Self::is_void(rty) {
                        let _ = write!(sig, " (result {})", self.wasm_ty(rty)?);
                    }
                    let _ = writeln!(out, "    (type ${name}.m{k} (func{sig}))");
                    let _ = write!(vt_fields, " (field (ref ${name}.m{k}))");
                }
                let _ = writeln!(out, "    (type ${name}.vt (struct{vt_fields}))");
                let _ = writeln!(
                    out,
                    "    (type ${name} (struct (field anyref) (field (ref ${name}.vt))))"
                );
            }
            for (fty, name) in &self.fn_tys {
                let _ = writeln!(out, "    (type ${name} (func{}))", self.fn_sig(fty)?);
            }
            for (key, name) in &self.array_tys {
                let elem = key.args.first().ok_or_else(|| WasmError::UnsupportedType {
                    ty: "Array without an element type (this is a compiler bug)".to_string(),
                })?;
                let _ = writeln!(
                    out,
                    "    (type ${name} (array (mut {})))",
                    self.wasm_ty(elem)?
                );
            }
            for def in &defs {
                let name = &self.ty_names[&def.key];
                match &def.kind {
                    MonoTyDefKind::Struct { members } => {
                        let mut fields = String::new();
                        for (member, ty) in members {
                            let wty = self.wasm_ty(ty)?;
                            let field = self.field_name(*member);
                            let _ = write!(fields, " (field {field} (mut {wty}))");
                        }
                        let _ = writeln!(out, "    (type ${name} (struct{fields}))");
                    }
                    // enum は WasmGC の部分型で表す。
                    //
                    // 親型はタグだけを持ち、バリアントごとの子型が payload を足す。
                    // 判別は親型経由で `struct.get` すればよく、
                    // 取り出しは `ref.cast` で子型に落としてから読む。
                    // payload を anyref に詰めないので Int や Float を箱に入れずに済む。
                    MonoTyDefKind::Enum { variants } => {
                        let _ = writeln!(
                            out,
                            "    (type ${name} (sub (struct (field {ENUM_TAG_FIELD} (mut i32)))))"
                        );
                        for (n, variant) in variants.iter().enumerate() {
                            let child = &self.variant_ty_names[&(def.key.clone(), n as u32)];
                            let mut fields = format!(" (field {ENUM_TAG_FIELD} (mut i32))");
                            for (field, ty) in &variant.fields {
                                let wty = self.wasm_ty(ty)?;
                                let field = self.field_name(*field);
                                let _ = write!(fields, " (field {field} (mut {wty}))");
                            }
                            let _ =
                                writeln!(out, "    (type ${child} (sub ${name} (struct{fields})))");
                        }
                    }
                    MonoTyDefKind::Native { .. } => unreachable!(),
                }
            }
            out.push_str("  )\n\n");
        }

        // --- 関数 ---
        for inst in &self.mono.instances {
            let body = self.emit_instance(inst)?;
            out.push_str(&body);
            out.push('\n');
        }

        // --- trait object の vtable ---
        out.push_str(&self.emit_vtables()?);

        // `ref.func` で参照する関数の宣言。
        let referenced = self.referenced_fns.borrow();
        if !referenced.is_empty() {
            let names: Vec<String> = referenced.iter().map(|n| format!("${n}")).collect();
            let _ = writeln!(out, "  (elem declare func {})", names.join(" "));
            out.push('\n');
        }

        // --- ランタイムが名前で呼ぶもの ---
        // `fn main()` だけである。scene も最初の `Game` の作り方も、関数の値として UI に渡される。
        let entry_name = &self.fn_names[&self.mono.instances[entry].key];
        let _ = writeln!(out, "  (export \"{ENTRYPOINT_NAME}\" (func ${entry_name}))");

        // `[[host_export="..."]]` が付いた関数。
        //
        // 対象は `monomorphize_program` が roots に加えているので、
        // 到達性による除去は受けていないはずである。
        // それでも見つからない場合は静かに無視せず、要因を追えるよう名前を残す。
        for (def_id, name) in self.host_exports.iter() {
            let Some(inst) = self.mono.instances.iter().find(|i| i.key.def_id == def_id) else {
                return Err(WasmError::MissingInstance {
                    name: name.to_string(),
                });
            };
            let fn_name = &self.fn_names[&inst.key];
            let _ = writeln!(out, "  (export \"{name}\" (func ${fn_name}))");
        }

        // runtime との約束の版 (`super::ABI_VERSION`)。runtime は読み込むときにこれを照合する。
        let abi: String = super::ABI_VERSION
            .to_le_bytes()
            .iter()
            .map(|b| format!("\\{b:02x}"))
            .collect();
        let _ = writeln!(out, "  (@custom \"{}\" \"{abi}\")", super::ABI_SECTION);

        out.push_str(")\n");
        Ok(out)
    }

    // ---- 型 ----

    fn wasm_ty(&self, ty: &Ty) -> Result<String, WasmError> {
        Ok(match &ty.kind {
            TyKind::Int | TyKind::Uint | TyKind::Bool => "i32".to_string(),
            TyKind::Float => "f32".to_string(),
            TyKind::Defined(dt) => {
                let key = TyInstanceKey {
                    def_id: dt.def_id,
                    args: dt.genargs.clone(),
                };
                if let Some(name) = self.ty_names.get(&key) {
                    format!("(ref null ${name})")
                } else if let Some((_, name)) = self.array_tys.iter().find(|(k, _)| *k == key) {
                    format!("(ref null ${name})")
                } else if let Some(native) = self.native_tys.get(&key) {
                    native.clone()
                } else if let Some(prim) = prim_of(&dt.def_id) {
                    prim.to_string()
                } else {
                    return Err(WasmError::UnsupportedType {
                        ty: format!("ty#{}", dt.def_id.value()),
                    });
                }
            }
            TyKind::Void => {
                return Err(WasmError::UnsupportedType {
                    ty: "Void".to_string(),
                });
            }
            // null 許容にする。struct のフィールドや local の初期値に要るため
            // (非 null の参照型は既定値を持たない)。
            TyKind::Fn(f) => format!("(ref null ${})", self.fn_ty_name(f)?),
            TyKind::Dyn(_) => format!("(ref null ${})", self.dyn_name(ty)?),
            other => {
                return Err(WasmError::UnsupportedType {
                    ty: format!("{other:?}"),
                });
            }
        })
    }

    /// trait object の型の wasm での名前 (`{ 元の値, vtable }` の struct)。
    fn dyn_name(&self, ty: &Ty) -> Result<&str, WasmError> {
        self.dyn_names
            .iter()
            .find(|(t, _)| t == ty)
            .map(|(_, name)| name.as_str())
            .ok_or_else(|| WasmError::UnsupportedType {
                ty: format!("an uncollected trait object type {ty:?} (this is a compiler bug)"),
            })
    }

    /// vtable のグローバルの名前。
    fn vtable_name(&self, src: &Ty, dyn_ty: &Ty) -> Result<String, WasmError> {
        self.mono
            .vtables
            .iter()
            .position(|v| v.src == *src && v.dyn_ty == *dyn_ty)
            .map(|j| format!("__vt.v{j}"))
            .ok_or_else(|| WasmError::UnsupportedType {
                ty: format!("an uncollected vtable for {src:?} (this is a compiler bug)"),
            })
    }

    /// vtable の項目の中継の関数と、vtable のグローバル。
    ///
    /// 中継の関数は `anyref` で受けた元の値を元の型に戻して (箱から出して) 実装を呼ぶ。
    fn emit_vtables(&self) -> Result<String, WasmError> {
        let mut out = String::new();
        for (j, vt) in self.mono.vtables.iter().enumerate() {
            let dyn_name = self.dyn_name(&vt.dyn_ty)?.to_string();
            let d = self
                .mono
                .dyn_tys
                .iter()
                .find(|d| d.ty == vt.dyn_ty)
                .expect("compiler bug: a vtable for an unregistered trait object type");
            let unbox = self.unbox_instrs(&vt.src)?;
            let mut refs = String::new();
            for (k, ((args, rty), key)) in d.methods.iter().zip(&vt.methods).enumerate() {
                let target = self
                    .fn_names
                    .get(key)
                    .ok_or_else(|| WasmError::MissingInstance {
                        name: self.mangler.get_value_mangled(&key.def_id),
                    })?;
                let shim = format!("__vt.v{j}.m{k}");
                let mut sig = " (param anyref)".to_string();
                for a in args {
                    let _ = write!(sig, " (param {})", self.wasm_ty(a)?);
                }
                if !Self::is_void(rty) {
                    let _ = write!(sig, " (result {})", self.wasm_ty(rty)?);
                }
                let _ = writeln!(out, "  (func ${shim} (type ${dyn_name}.m{k}){sig}");
                let _ = writeln!(out, "    local.get 0");
                for instr in &unbox {
                    let _ = writeln!(out, "    {instr}");
                }
                for i in 0..args.len() {
                    let _ = writeln!(out, "    local.get {}", i + 1);
                }
                let _ = writeln!(out, "    call ${target}");
                // 実装が値を返すのに項目が返さないことは無い (シグニチャの一致は検査済み)。
                out.push_str("  )\n");
                let _ = write!(refs, " (ref.func ${shim})");
            }
            let _ = writeln!(
                out,
                "  (global $__vt.v{j} (ref ${dyn_name}.vt) (struct.new ${dyn_name}.vt{refs}))"
            );
        }
        if !self.mono.vtables.is_empty() {
            out.push('\n');
        }
        Ok(out)
    }

    /// trait object の元の値を `anyref` に入れる命令 (プリミティブは箱に入れる。参照はそのまま)。
    fn box_instrs(&self, src: &Ty) -> Result<Vec<String>, WasmError> {
        Ok(match self.wasm_ty(src)?.as_str() {
            "i32" => vec![format!("struct.new ${BOX_I32}")],
            "f32" => vec![format!("struct.new ${BOX_F32}")],
            w if w.starts_with("(ref") => Vec::new(),
            w => {
                return Err(WasmError::UnsupportedType {
                    ty: format!("a value of the wasm type `{w}` cannot be a trait object"),
                });
            }
        })
    }

    /// [`Self::box_instrs`] の逆。`anyref` から元の型に戻す。
    fn unbox_instrs(&self, src: &Ty) -> Result<Vec<String>, WasmError> {
        Ok(match self.wasm_ty(src)?.as_str() {
            "i32" => vec![
                format!("ref.cast (ref ${BOX_I32})"),
                format!("struct.get ${BOX_I32} 0"),
            ],
            "f32" => vec![
                format!("ref.cast (ref ${BOX_F32})"),
                format!("struct.get ${BOX_F32} 0"),
            ],
            w if w.starts_with("(ref") => vec![format!("ref.cast {w}")],
            w => {
                return Err(WasmError::UnsupportedType {
                    ty: format!("a value of the wasm type `{w}` cannot be a trait object"),
                });
            }
        })
    }

    /// 関数型の wasm での名前。
    fn fn_ty_name(&self, f: &FnTy) -> Result<&str, WasmError> {
        let key = normalize_fn_ty(f);
        self.fn_tys
            .iter()
            .find(|(fty, _)| *fty == key)
            .map(|(_, name)| name.as_str())
            .ok_or_else(|| WasmError::UnsupportedType {
                ty: format!("an uncollected function type {f:?} (this is a compiler bug)"),
            })
    }

    /// 関数型の `(param ..) (result ..)` の部分。
    fn fn_sig(&self, f: &FnTy) -> Result<String, WasmError> {
        let mut sig = String::new();
        for ty in &f.args {
            let _ = write!(sig, " (param {})", self.wasm_ty(ty)?);
        }
        if !Self::is_void(&f.rty) {
            let _ = write!(sig, " (result {})", self.wasm_ty(&f.rty)?);
        }
        Ok(sig)
    }

    /// 値として参照されうる関数なら、その関数型を名乗る `(type $F)`。
    fn sig_type_use(&self, key: FnTy) -> String {
        match self.fn_tys.iter().find(|(fty, _)| *fty == key) {
            Some((_, name)) => format!(" (type ${name})"),
            None => String::new(),
        }
    }

    /// 値を持たない型か。`Void` の local と戻り値は wasm に現れない。
    fn is_void(ty: &Ty) -> bool {
        matches!(ty.kind, TyKind::Void)
    }

    fn field_name(&self, member: InternedIdent) -> String {
        format!("${}", self.mangler.str_of(&member))
    }

    // ---- 関数 ----

    fn emit_instance(&self, inst: &biwac_mir::MonoInstance) -> Result<String, WasmError> {
        let name = &self.fn_names[&inst.key];
        match &inst.item {
            MirItem::Native(n) => self.emit_native(name, n),
            MirItem::Body(b) => self.emit_body(name, b),
        }
    }

    fn emit_native(&self, name: &str, n: &NativeItem) -> Result<String, WasmError> {
        let mut sig = String::new();
        for ty in n.self_ty.iter().chain(n.args.iter()) {
            let _ = write!(sig, " (param {})", self.wasm_ty(ty)?);
        }
        if !Self::is_void(&n.rty) {
            let _ = write!(sig, " (result {})", self.wasm_ty(&n.rty)?);
        }

        let body = self.expand_native_placeholders(n)?;

        let type_use = self.sig_type_use(native_fn_ty(n));
        let mut out = format!("  (func ${name}{type_use}{sig}\n");
        // 本体は std が書いた WAT をそのまま置く。
        for line in body.lines() {
            let line = line.trim_end();
            if line.trim().is_empty() {
                continue;
            }
            let _ = writeln!(out, "    {}", line.trim_start());
        }
        out.push_str("  )\n");
        Ok(out)
    }

    /// native の本体に書かれた型のプレースホルダを、この単相化での実際の型に置き換える。
    ///
    /// ジェネリックな native は 1 つの本体を全ての単相化で共有するので、
    /// 本体の中に具体的な型名を書けない。しかし
    /// `Option[T]::unwrap` のように **anyref から T へ落とす**には
    /// `ref.cast` の即値として T の型が要る。そこだけを埋められるようにする。
    ///
    /// - `%ret%`      戻り値の型
    /// - `%param0%`.. 引数の型。番号は `local.get` と同じで、self があれば 0 が self
    /// - `%heap:ret%` / `%heap:param0%`.. その型が参照型 `(ref null $X)` なら、ヒープ型の名前 `$X`。
    ///   `array.get` / `struct.new` などの即値に要る (`Array[T]` の native が使う)
    ///
    /// wat に `%` は現れないので、区切りとして使っている。
    fn expand_native_placeholders(&self, n: &NativeItem) -> Result<String, WasmError> {
        let body = &n.native_body;
        if !body.contains('%') {
            return Ok(body.clone());
        }

        let mut out = body.clone();

        if out.contains("%ret%") || out.contains("%heap:ret%") {
            if Self::is_void(&n.rty) {
                return Err(WasmError::UnsupportedType {
                    ty: "%ret% in a native with no return value".to_string(),
                });
            }
            let wty = self.wasm_ty(&n.rty)?;
            if out.contains("%heap:ret%") {
                out = out.replace("%heap:ret%", heap_ty_of(&wty, "%heap:ret%")?);
            }
            out = out.replace("%ret%", &wty);
        }

        for (i, ty) in n.self_ty.iter().chain(n.args.iter()).enumerate() {
            let key = format!("%param{i}%");
            let heap = format!("%heap:param{i}%");
            if out.contains(&key) || out.contains(&heap) {
                let wty = self.wasm_ty(ty)?;
                if out.contains(&heap) {
                    out = out.replace(&heap, heap_ty_of(&wty, &heap)?);
                }
                out = out.replace(&key, &wty);
            }
        }

        Ok(out)
    }

    fn emit_body(&self, name: &str, body: &Body) -> Result<String, WasmError> {
        let mut sig = String::new();
        for local in body.arg_locals() {
            let ty = &body.local_decl(local).ty;
            let _ = write!(sig, " (param {})", self.wasm_ty(ty)?);
        }
        let returns = !Self::is_void(body.return_ty());
        if returns {
            let _ = write!(sig, " (result {})", self.wasm_ty(body.return_ty())?);
        }

        let type_use = self.sig_type_use(body_fn_ty(body));
        let mut out = format!("  (func ${name}{type_use}{sig}\n");

        // 宣言する local は「引数でないもの」である。
        // 順序は wasm の索引に合わせる (`_0` が引数の直後)。
        let mut declared = vec![Local::RETURN];
        declared.extend((body.arg_count as u32 + 1..body.locals.len() as u32).map(Local::new));
        for local in &declared {
            let ty = &body.local_decl(*local).ty;
            // Void の local は値を持たないが、索引を詰めると
            // 他の local とずれるので場所だけ空けておく。
            let wty = if Self::is_void(ty) {
                "i32".to_string()
            } else {
                self.wasm_ty(ty)?
            };
            let _ = writeln!(out, "    (local {wty})");
        }

        let tree = structure(body).map_err(|e| WasmError::Structure(e.to_string()))?;
        let mut code = String::new();
        self.emit_structured(&mut code, &tree, body, 2)?;
        out.push_str(&code);

        // 末尾は到達しないことが多いが、型が合っている必要がある。
        if returns {
            let _ = writeln!(
                out,
                "    local.get {}",
                Self::wasm_local(Local::RETURN, body)
            );
        }
        out.push_str("  )\n");
        Ok(out)
    }

    /// MIR の local 番号を wasm の local 番号に写す。
    ///
    /// wasm は引数が先に並ぶが、MIR は `_0` を戻り値スロットにしている。
    fn wasm_local(local: Local, body: &Body) -> u32 {
        let i = local.value();
        let argc = body.arg_count as u32;
        if i == 0 {
            argc
        } else if i <= argc {
            i - 1
        } else {
            i
        }
    }

    // ---- 構造化された制御フロー ----

    fn emit_structured(
        &self,
        out: &mut String,
        tree: &Structured,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);
        match tree {
            Structured::Block(items) => {
                let _ = writeln!(out, "{pad}block");
                for i in items {
                    self.emit_structured(out, i, body, depth + 1)?;
                }
                let _ = writeln!(out, "{pad}end");
            }
            Structured::Loop(inner) => {
                let _ = writeln!(out, "{pad}loop");
                self.emit_structured(out, inner, body, depth + 1)?;
                let _ = writeln!(out, "{pad}end");
            }
            Structured::Simple(bb) => self.emit_block_stmts(out, *bb, body, depth)?,
            Structured::If { bb, then, els } => {
                // 条件は bb の終端子が持っている。文は Simple 側で既に出ている。
                let TerminatorKind::SwitchInt { discr, targets } = &body.block(*bb).term.kind
                else {
                    unreachable!("compiler bug: If must come from a SwitchInt")
                };
                // 2 分岐なので、値は 1 つしかない。
                // それと一致したら then、しなければ els である。
                let (value, _) = targets
                    .iter()
                    .next()
                    .expect("compiler bug: a switch without a value");
                self.emit_operand(out, discr, body, depth)?;
                let _ = writeln!(out, "{pad}i32.const {value}");
                let _ = writeln!(out, "{pad}i32.eq");
                let _ = writeln!(out, "{pad}if");
                for i in then {
                    self.emit_structured(out, i, body, depth + 1)?;
                }
                let _ = writeln!(out, "{pad}else");
                for i in els {
                    self.emit_structured(out, i, body, depth + 1)?;
                }
                let _ = writeln!(out, "{pad}end");
            }
            Structured::Br(d) => {
                let _ = writeln!(out, "{pad}br {d}");
            }
            Structured::Return => {
                if !Self::is_void(body.return_ty()) {
                    let _ = writeln!(
                        out,
                        "{pad}local.get {}",
                        Self::wasm_local(Local::RETURN, body)
                    );
                }
                let _ = writeln!(out, "{pad}return");
            }
            Structured::Unreachable => {
                let _ = writeln!(out, "{pad}unreachable");
            }
        }
        Ok(())
    }

    /// 基本ブロックの文と、呼び出しの終端子を出す。
    ///
    /// 分岐そのものは構造化された木のほうが表す。
    fn emit_block_stmts(
        &self,
        out: &mut String,
        bb: BasicBlock,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let block = body.block(bb);
        for stmt in &block.stmts {
            let StatementKind::Assign(place, rvalue) = &stmt.kind;
            self.emit_assign(out, place, rvalue, body, depth)?;
        }

        // 呼び出しは制御を移す終端子だが、値の計算でもある。
        // 分岐は木のほうが表すので、ここでは呼び出しだけを出す。
        if let TerminatorKind::Call {
            callee, args, dest, ..
        } = &block.term.kind
        {
            self.emit_call(out, callee, args, dest, body, depth)?;
        }
        Ok(())
    }

    fn emit_call(
        &self,
        out: &mut String,
        callee: &Callee,
        args: &[Operand],
        dest: &Place,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);

        let (def_id, genargs) = match callee {
            Callee::Direct { def_id, genargs } => (*def_id, genargs.clone()),
            // 単相化が実装を決めて `Direct` に潰しているので、ここには来ない。
            Callee::TraitAssoc { .. } => {
                return Err(WasmError::UnsupportedType {
                    ty: "an unresolved trait call (this is a compiler bug)".to_string(),
                });
            }
            Callee::Indirect(f) => return self.emit_indirect_call(out, f, args, dest, body, depth),
            Callee::Virtual { dyn_ty, slot } => {
                return self.emit_virtual_call(out, dyn_ty, *slot, args, dest, body, depth);
            }
        };
        let key = InstanceKey::new(def_id, genargs);
        let name = self
            .fn_names
            .get(&key)
            .ok_or_else(|| WasmError::MissingInstance {
                name: self.mangler.get_value_mangled(&def_id),
            })?;

        // メンバへ書く場合は、値より先に対象のオブジェクトを積む。
        self.emit_place_base(out, dest, body, depth)?;
        for a in args {
            self.emit_operand(out, a, body, depth)?;
        }
        let _ = writeln!(out, "{pad}call ${name}");

        // 呼び先が値を返すかは呼び先の実体が決める。
        // 捨てる先が Void なら結果を落とす (novel statement がこの形になる)。
        let returns = self.instance_returns_value(&key);
        if returns {
            if Self::is_void(&body.local_decl(dest.local).ty) && dest.projection.is_empty() {
                let _ = writeln!(out, "{pad}drop");
            } else {
                self.emit_store(out, dest, body, depth)?;
            }
        }
        Ok(())
    }

    /// trait object のメソッドの呼び出し。
    ///
    /// 受け手 (`args[0]`) の元の値と残りの引数を積み、受け手の vtable の `slot` 番目を `call_ref` する。
    #[allow(clippy::too_many_arguments)]
    fn emit_virtual_call(
        &self,
        out: &mut String,
        dyn_ty: &Ty,
        slot: u32,
        args: &[Operand],
        dest: &Place,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);
        let name = self.dyn_name(dyn_ty)?.to_string();
        let d = self
            .mono
            .dyn_tys
            .iter()
            .find(|d| d.ty == *dyn_ty)
            .expect("compiler bug: an unregistered trait object type");
        let (_, rty) = d
            .methods
            .get(slot as usize)
            .ok_or_else(|| WasmError::UnsupportedType {
                ty: format!("vtable slot {slot} out of range (this is a compiler bug)"),
            })?;
        let Some((receiver, rest)) = args.split_first() else {
            return Err(WasmError::UnsupportedType {
                ty: "a trait object call without a receiver (this is a compiler bug)".to_string(),
            });
        };

        self.emit_place_base(out, dest, body, depth)?;
        self.emit_operand(out, receiver, body, depth)?;
        let _ = writeln!(out, "{pad}struct.get ${name} 0");
        for a in rest {
            self.emit_operand(out, a, body, depth)?;
        }
        self.emit_operand(out, receiver, body, depth)?;
        let _ = writeln!(out, "{pad}struct.get ${name} 1");
        let _ = writeln!(out, "{pad}struct.get ${name}.vt {slot}");
        let _ = writeln!(out, "{pad}call_ref ${name}.m{slot}");

        if !Self::is_void(rty) {
            if Self::is_void(&body.local_decl(dest.local).ty) && dest.projection.is_empty() {
                let _ = writeln!(out, "{pad}drop");
            } else {
                self.emit_store(out, dest, body, depth)?;
            }
        }
        Ok(())
    }

    /// 関数型の値を通した呼び出し。引数を積み、最後に関数参照を積んで `call_ref` する。
    fn emit_indirect_call(
        &self,
        out: &mut String,
        f: &Operand,
        args: &[Operand],
        dest: &Place,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);

        let fty = match self.fn_value_ty(f, body) {
            Some(fty) => fty,
            None => {
                return Err(WasmError::UnsupportedType {
                    ty: "an indirect call through a non-function value (this is a compiler bug)"
                        .to_string(),
                });
            }
        };
        let ft_name = self.fn_ty_name(&fty)?.to_string();

        self.emit_place_base(out, dest, body, depth)?;
        for a in args {
            self.emit_operand(out, a, body, depth)?;
        }
        self.emit_operand(out, f, body, depth)?;
        let _ = writeln!(out, "{pad}call_ref ${ft_name}");

        if !Self::is_void(&fty.rty) {
            if Self::is_void(&body.local_decl(dest.local).ty) && dest.projection.is_empty() {
                let _ = writeln!(out, "{pad}drop");
            } else {
                self.emit_store(out, dest, body, depth)?;
            }
        }
        Ok(())
    }

    /// 呼び先になる値の関数型。
    fn fn_value_ty(&self, f: &Operand, body: &Body) -> Option<FnTy> {
        match f {
            Operand::Const(Const::FnDef(def_id, genargs)) => {
                let key = InstanceKey::new(*def_id, genargs.clone());
                let inst = self.mono.instances.iter().find(|i| i.key == key)?;
                Some(instance_fn_ty(&inst.item))
            }
            _ => match self.operand_ty(f, body)?.kind {
                TyKind::Fn(fty) => Some(normalize_fn_ty(&fty)),
                _ => None,
            },
        }
    }

    fn instance_returns_value(&self, key: &InstanceKey) -> bool {
        self.mono
            .instances
            .iter()
            .find(|i| &i.key == key)
            .map(|i| match &i.item {
                MirItem::Native(n) => !Self::is_void(&n.rty),
                MirItem::Body(b) => !Self::is_void(b.return_ty()),
            })
            .unwrap_or(false)
    }

    fn emit_assign(
        &self,
        out: &mut String,
        place: &Place,
        rvalue: &Rvalue,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);

        // Void の場所への代入は値を持たない。評価だけして捨てる。
        if Self::is_void(&body.local_decl(place.local).ty)
            && place.projection.is_empty()
            && let Rvalue::Use(Operand::Const(Const::Void)) = rvalue
        {
            return Ok(());
        }

        self.emit_place_base(out, place, body, depth)?;
        // 代入先の型は、集約がどの実体を作るかを決めるのに使う。
        let dest_ty = Self::place_ty(place, body);
        self.emit_rvalue(out, rvalue, dest_ty.as_ref(), body, depth)?;
        let _ = pad;
        self.emit_store(out, place, body, depth)
    }

    /// メンバへ書くときに要る「対象のオブジェクト」を積む。
    /// local へ直接書くなら何も積まない。
    fn emit_place_base(
        &self,
        out: &mut String,
        place: &Place,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        if place.projection.is_empty() {
            return Ok(());
        }
        let pad = "  ".repeat(depth);
        let _ = writeln!(
            out,
            "{pad}local.get {}",
            Self::wasm_local(place.local, body)
        );

        // 最後の 1 段を除いて読み進める。最後は書き込みになる。
        let mut current = body.local_decl(place.local).ty.clone();
        let mut downcast: Option<String> = None;
        for elem in &place.projection[..place.projection.len() - 1] {
            match elem {
                PlaceElem::Downcast(index) => {
                    let child = self.variant_child_name(&current, *index)?;
                    let _ = writeln!(out, "{pad}ref.cast (ref ${child})");
                    downcast = Some(child);
                }
                PlaceElem::Field(name, ty) => {
                    let owner = match downcast.take() {
                        Some(child) => child,
                        None => self.struct_name_of(&current)?,
                    };
                    let _ = writeln!(out, "{pad}struct.get ${owner} {}", self.field_name(*name));
                    current = ty.clone();
                }
            }
        }
        Ok(())
    }

    fn emit_store(
        &self,
        out: &mut String,
        place: &Place,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);
        match place.projection.last() {
            None => {
                let _ = writeln!(
                    out,
                    "{pad}local.set {}",
                    Self::wasm_local(place.local, body)
                );
            }
            Some(PlaceElem::Field(name, _)) => {
                let owner = self.owner_ty_of(place, body)?;
                let _ = writeln!(out, "{pad}struct.set ${owner} {}", self.field_name(*name));
            }
            // 検査で弾いてあるので、末尾が downcast になることはない。
            Some(PlaceElem::Downcast(_)) => {
                return Err(WasmError::UnsupportedType {
                    ty: "a place ending with a downcast".to_string(),
                });
            }
        }
        Ok(())
    }

    /// 射影の最後の 1 段が属する型名。
    ///
    /// 直前が downcast ならバリアントの子型、そうでなければ struct 本体。
    fn owner_ty_of(&self, place: &Place, body: &Body) -> Result<String, WasmError> {
        let head = &place.projection[..place.projection.len() - 1];
        if let Some(PlaceElem::Downcast(index)) = head.last() {
            let mut current = body.local_decl(place.local).ty.clone();
            for elem in &head[..head.len() - 1] {
                if let PlaceElem::Field(_, ty) = elem {
                    current = ty.clone();
                }
            }
            return self.variant_child_name(&current, *index);
        }

        let mut current = body.local_decl(place.local).ty.clone();
        for elem in head {
            if let PlaceElem::Field(_, ty) = elem {
                current = ty.clone();
            }
        }
        self.struct_name_of(&current)
    }

    /// enum の型とバリアント番号から、子型の名前を引く。
    fn variant_child_name(&self, ty: &Ty, index: u32) -> Result<String, WasmError> {
        let TyKind::Defined(dt) = &ty.kind else {
            return Err(WasmError::UnsupportedType {
                ty: format!("{:?}", ty.kind),
            });
        };
        let key = TyInstanceKey {
            def_id: dt.def_id,
            args: dt.genargs.clone(),
        };
        self.variant_ty_names
            .get(&(key, index))
            .cloned()
            .ok_or_else(|| WasmError::UnsupportedType {
                ty: format!("ty#{}/v{index}", dt.def_id.value()),
            })
    }

    fn struct_name_of(&self, ty: &Ty) -> Result<String, WasmError> {
        let TyKind::Defined(dt) = &ty.kind else {
            return Err(WasmError::UnsupportedType {
                ty: format!("{:?}", ty.kind),
            });
        };
        let key = TyInstanceKey {
            def_id: dt.def_id,
            args: dt.genargs.clone(),
        };
        self.ty_names
            .get(&key)
            .cloned()
            .ok_or_else(|| WasmError::UnsupportedType {
                ty: format!("ty#{}", dt.def_id.value()),
            })
    }

    /// 射影の先の型。分からなければ `None`。
    fn place_ty(place: &Place, body: &Body) -> Option<Ty> {
        match place.projection.last() {
            None => Some(body.local_decl(place.local).ty.clone()),
            Some(PlaceElem::Field(_, ty)) => Some(ty.clone()),
            Some(PlaceElem::Downcast(_)) => None,
        }
    }

    fn emit_rvalue(
        &self,
        out: &mut String,
        rvalue: &Rvalue,
        dest_ty: Option<&Ty>,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);
        match rvalue {
            Rvalue::Use(op) => self.emit_operand(out, op, body, depth)?,
            Rvalue::UnaryOp(UnOp::Neg, op) => {
                let ty = self.operand_ty(op, body);
                if matches!(ty.map(|t| t.kind), Some(TyKind::Float)) {
                    self.emit_operand(out, op, body, depth)?;
                    let _ = writeln!(out, "{pad}f32.neg");
                } else {
                    let _ = writeln!(out, "{pad}i32.const 0");
                    self.emit_operand(out, op, body, depth)?;
                    let _ = writeln!(out, "{pad}i32.sub");
                }
            }
            // `Bool` は 0 / 1 の `i32` なので、0 との比較が否定になる。
            Rvalue::UnaryOp(UnOp::Not, op) => {
                self.emit_operand(out, op, body, depth)?;
                let _ = writeln!(out, "{pad}i32.eqz");
            }
            Rvalue::BinaryOp(op, l, r) => {
                // 演算の種類は左辺の型で決まる (シフトの右辺は左辺と型が違いうる)。
                let kind = NumKind::of(self.operand_ty(l, body).map(|t| t.kind));
                self.emit_operand(out, l, body, depth)?;
                self.emit_operand(out, r, body, depth)?;
                let _ = writeln!(out, "{pad}{}", bin_op(*op, kind));
            }
            Rvalue::Cast(op, to) => {
                let from = NumKind::of(self.operand_ty(op, body).map(|t| t.kind));
                let to = NumKind::of(Some(to.kind.clone()));
                self.emit_operand(out, op, body, depth)?;
                if let Some(instr) = cast_instr(from, to) {
                    let _ = writeln!(out, "{pad}{instr}");
                }
            }
            // trait object: `{ 元の値 (箱に入れたもの), vtable }` を作る。
            Rvalue::DynCoerce(op, src, dyn_ty) => {
                let name = self.dyn_name(dyn_ty)?.to_string();
                let vt = self.vtable_name(src, dyn_ty)?;
                self.emit_operand(out, op, body, depth)?;
                for instr in self.box_instrs(src)? {
                    let _ = writeln!(out, "{pad}{instr}");
                }
                let _ = writeln!(out, "{pad}global.get ${vt}");
                let _ = writeln!(out, "{pad}struct.new ${name}");
            }
            // 可変長引数の列。代入先の型 `Array[要素]` の配列型で、要素を並べたまま作る。
            Rvalue::Array(_, ops) => {
                let name = match dest_ty.map(|t| &t.kind) {
                    Some(TyKind::Defined(dt)) => {
                        let key = TyInstanceKey {
                            def_id: dt.def_id,
                            args: dt.genargs.clone(),
                        };
                        self.array_tys
                            .iter()
                            .find(|(k, _)| *k == key)
                            .map(|(_, name)| name.clone())
                    }
                    _ => None,
                }
                .ok_or_else(|| WasmError::UnsupportedType {
                    ty: "an array literal whose destination is not `Array[T]`".to_string(),
                })?;
                for op in ops {
                    self.emit_operand(out, op, body, depth)?;
                }
                let _ = writeln!(out, "{pad}array.new_fixed ${name} {}", ops.len());
            }
            Rvalue::Aggregate(kind, members) => {
                // struct.new はフィールドの宣言順に積む。
                // MIR の並びは書いた順だが、要素はすべて local か定数で
                // 副作用が無いので、並べ替えてよい。
                let key = self.aggregate_key(kind, members, dest_ty, body)?;
                let def = self
                    .mono
                    .types
                    .iter()
                    .find(|d| d.key == key)
                    .expect("compiler bug: the type name exists but the definition does not");

                match (kind, &def.kind) {
                    (AggregateKind::Struct(_), MonoTyDefKind::Struct { members: fields }) => {
                        for (field, _) in fields {
                            let op = members
                                .iter()
                                .find(|(n, _)| n == field)
                                .map(|(_, op)| op)
                                .expect("compiler bug: a struct literal is missing a member");
                            self.emit_operand(out, op, body, depth)?;
                        }
                        let _ = writeln!(out, "{pad}struct.new ${}", self.ty_names[&key]);
                    }
                    (AggregateKind::Enum(_, index), MonoTyDefKind::Enum { variants }) => {
                        let variant = variants.get(*index as usize).ok_or_else(|| {
                            WasmError::UnsupportedType {
                                ty: format!("ty#{}/v{index}", kind.def_id().value()),
                            }
                        })?;

                        // タグを先に積む。子型のフィールドはタグ + payload の順である。
                        let _ = writeln!(out, "{pad}i32.const {index}");
                        for (field, _) in &variant.fields {
                            let op = members
                                .iter()
                                .find(|(n, _)| n == field)
                                .map(|(_, op)| op)
                                .expect("compiler bug: a variant is missing a field");
                            self.emit_operand(out, op, body, depth)?;
                        }

                        let child = &self.variant_ty_names[&(key.clone(), *index)];
                        let _ = writeln!(out, "{pad}struct.new ${child}");
                    }
                    _ => {
                        return Err(WasmError::UnsupportedType {
                            ty: format!("ty#{}", kind.def_id().value()),
                        });
                    }
                }
            }

            // タグは親型のフィールドなので、キャストせずに読める。
            Rvalue::Discriminant(place) => {
                self.emit_operand(out, &Operand::Place(place.clone()), body, depth)?;
                let owner = self.struct_name_of(&body.local_decl(place.local).ty)?;
                let _ = writeln!(out, "{pad}struct.get ${owner} {ENUM_TAG_FIELD}");
            }
        }
        Ok(())
    }

    /// 集約が作る具体型。
    ///
    /// 単相化された `MonoTyDef` は 1 つの `TyDefId` に複数あるので、
    /// メンバの型から実体を絞る。
    fn aggregate_key(
        &self,
        kind: &AggregateKind,
        members: &[(InternedIdent, Operand)],
        dest_ty: Option<&Ty>,
        body: &Body,
    ) -> Result<TyInstanceKey, WasmError> {
        let def_id = kind.def_id();

        // 代入先の型が分かっていればそれが答えである。
        //
        // フィールドの型から絞る下の経路は、フィールドを持たないもの
        // (enum の unit バリアントなど) では実体を選べない。
        if let Some(Ty {
            kind: TyKind::Defined(dt),
            ..
        }) = dest_ty
            && dt.def_id == def_id
        {
            return Ok(TyInstanceKey {
                def_id,
                args: dt.genargs.clone(),
            });
        }

        let candidates: Vec<_> = self
            .mono
            .types
            .iter()
            .filter(|d| d.key.def_id == def_id)
            .collect();
        if let [only] = candidates.as_slice() {
            return Ok(only.key.clone());
        }

        // 複数あるならフィールドの型で見分ける。
        for cand in &candidates {
            let fields: &[(InternedIdent, Ty)] = match (kind, &cand.kind) {
                (AggregateKind::Struct(_), MonoTyDefKind::Struct { members }) => members.as_slice(),
                (AggregateKind::Enum(_, index), MonoTyDefKind::Enum { variants }) => {
                    match variants.get(*index as usize) {
                        Some(v) => v.fields.as_slice(),
                        None => continue,
                    }
                }
                _ => continue,
            };

            let matched = fields.iter().all(|(name, ty)| {
                members
                    .iter()
                    .find(|(n, _)| n == name)
                    .and_then(|(_, op)| self.operand_ty(op, body))
                    .map(|actual| actual.kind == ty.kind)
                    .unwrap_or(false)
            });
            if matched {
                return Ok(cand.key.clone());
            }
        }
        Err(WasmError::UnsupportedType {
            ty: format!("ty#{}", def_id.value()),
        })
    }

    fn operand_ty(&self, op: &Operand, body: &Body) -> Option<Ty> {
        match op {
            Operand::Place(p) => Some(match p.projection.last() {
                None => body.local_decl(p.local).ty.clone(),
                Some(PlaceElem::Field(_, ty)) => ty.clone(),
                // 検査で弾いてあるので、末尾が downcast になることはない。
                Some(PlaceElem::Downcast(_)) => return None,
            }),
            Operand::Const(Const::Int(_)) => Some(Ty::new(TyKind::Int, biwac_span::Span::dummy())),
            Operand::Const(Const::Uint(_)) => {
                Some(Ty::new(TyKind::Uint, biwac_span::Span::dummy()))
            }
            Operand::Const(Const::Float(_)) => {
                Some(Ty::new(TyKind::Float, biwac_span::Span::dummy()))
            }
            Operand::Const(Const::Bool(_)) => {
                Some(Ty::new(TyKind::Bool, biwac_span::Span::dummy()))
            }
            _ => None,
        }
    }

    fn emit_operand(
        &self,
        out: &mut String,
        op: &Operand,
        body: &Body,
        depth: usize,
    ) -> Result<(), WasmError> {
        let pad = "  ".repeat(depth);
        match op {
            Operand::Place(p) => {
                let _ = writeln!(out, "{pad}local.get {}", Self::wasm_local(p.local, body));
                let mut current = body.local_decl(p.local).ty.clone();
                // downcast の直後は必ずフィールドの射影なので、
                // キャストしてからその子型で読む。
                let mut downcast: Option<String> = None;
                for elem in &p.projection {
                    match elem {
                        PlaceElem::Downcast(index) => {
                            let child = self.variant_child_name(&current, *index)?;
                            let _ = writeln!(out, "{pad}ref.cast (ref ${child})");
                            downcast = Some(child);
                        }
                        PlaceElem::Field(name, ty) => {
                            let owner = match downcast.take() {
                                Some(child) => child,
                                None => self.struct_name_of(&current)?,
                            };
                            let _ = writeln!(
                                out,
                                "{pad}struct.get ${owner} {}",
                                self.field_name(*name)
                            );
                            current = ty.clone();
                        }
                    }
                }
            }
            Operand::Const(c) => match c {
                Const::Int(v) => {
                    let _ = writeln!(out, "{pad}i32.const {v}");
                }
                // 32 bit に収まる値を、ビット列はそのままに符号つきで書く
                // (wasm の `i32` には符号の区別が無い)。
                Const::Uint(v) => {
                    let _ = writeln!(out, "{pad}i32.const {}", *v as u32 as i32);
                }
                Const::Float(v) => {
                    let _ = writeln!(out, "{pad}f32.const {v}");
                }
                Const::Bool(v) => {
                    let _ = writeln!(out, "{pad}i32.const {}", if *v { 1 } else { 0 });
                }
                Const::Void => {}
                Const::Str(id) => {
                    let (offset, len, chars) = self.strings[id.index()];
                    let callee =
                        self.string_static
                            .as_ref()
                            .ok_or_else(|| WasmError::MissingInstance {
                                name: "the `string_static` lang item (needed for string literals)"
                                    .to_string(),
                            })?;
                    let _ = writeln!(out, "{pad}i32.const {offset}");
                    let _ = writeln!(out, "{pad}i32.const {len}");
                    let _ = writeln!(out, "{pad}i32.const {chars}");
                    let _ = writeln!(out, "{pad}call ${callee}");
                }
                Const::FnDef(def_id, genargs) => {
                    let key = InstanceKey::new(*def_id, genargs.clone());
                    let name =
                        self.fn_names
                            .get(&key)
                            .ok_or_else(|| WasmError::MissingInstance {
                                name: self.mangler.get_value_mangled(def_id),
                            })?;
                    self.referenced_fns.borrow_mut().insert(name.clone());
                    let _ = writeln!(out, "{pad}ref.func ${name}");
                }
            },
        }
        Ok(())
    }
}

/// 数値の演算で命令を選ぶための型の種類。`Bool` は `Int` と同じ命令で扱う。
#[derive(Clone, Copy, PartialEq, Eq)]
enum NumKind {
    Int,
    Uint,
    Float,
}

impl NumKind {
    fn of(kind: Option<TyKind>) -> Self {
        match kind {
            Some(TyKind::Float) => Self::Float,
            Some(TyKind::Uint) => Self::Uint,
            _ => Self::Int,
        }
    }
}

/// `as` の命令。整数どうしはビット列をそのまま使うので命令は無い。
///
/// 浮動小数点から整数へは Rust と同じく飽和させる (`trunc_sat`。範囲外は端に張り付き、`NaN` は 0)。
fn cast_instr(from: NumKind, to: NumKind) -> Option<&'static str> {
    match (from, to) {
        (NumKind::Int, NumKind::Float) => Some("f32.convert_i32_s"),
        (NumKind::Uint, NumKind::Float) => Some("f32.convert_i32_u"),
        (NumKind::Float, NumKind::Int) => Some("i32.trunc_sat_f32_s"),
        (NumKind::Float, NumKind::Uint) => Some("i32.trunc_sat_f32_u"),
        (NumKind::Int | NumKind::Uint, NumKind::Int | NumKind::Uint)
        | (NumKind::Float, NumKind::Float) => None,
    }
}

fn bin_op(op: BinOp, kind: NumKind) -> &'static str {
    match kind {
        NumKind::Float => match op {
            BinOp::Add => "f32.add",
            BinOp::Sub => "f32.sub",
            BinOp::Mul => "f32.mul",
            BinOp::Div => "f32.div",
            BinOp::Eq => "f32.eq",
            BinOp::Ne => "f32.ne",
            BinOp::Lt => "f32.lt",
            BinOp::Le => "f32.le",
            BinOp::Gt => "f32.gt",
            BinOp::Ge => "f32.ge",
            // 浮動小数点に剰余とビット演算は無い。型検査が弾いている。
            BinOp::Rem | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                unreachable!("compiler bug: `{op:?}` on `Float` passed the type check")
            }
        },
        NumKind::Int | NumKind::Uint => {
            let unsigned = kind == NumKind::Uint;
            match op {
                BinOp::Add => "i32.add",
                BinOp::Sub => "i32.sub",
                BinOp::Mul => "i32.mul",
                BinOp::Eq => "i32.eq",
                BinOp::Ne => "i32.ne",
                BinOp::BitAnd => "i32.and",
                BinOp::BitOr => "i32.or",
                BinOp::BitXor => "i32.xor",
                BinOp::Shl => "i32.shl",
                BinOp::Div if unsigned => "i32.div_u",
                BinOp::Div => "i32.div_s",
                BinOp::Rem if unsigned => "i32.rem_u",
                BinOp::Rem => "i32.rem_s",
                BinOp::Lt if unsigned => "i32.lt_u",
                BinOp::Lt => "i32.lt_s",
                BinOp::Le if unsigned => "i32.le_u",
                BinOp::Le => "i32.le_s",
                BinOp::Gt if unsigned => "i32.gt_u",
                BinOp::Gt => "i32.gt_s",
                BinOp::Ge if unsigned => "i32.ge_u",
                BinOp::Ge => "i32.ge_s",
                // `Int` は算術シフト、`Uint` は論理シフト。
                BinOp::Shr if unsigned => "i32.shr_u",
                BinOp::Shr => "i32.shr_s",
            }
        }
    }
}

/// 関数型を wasm の関数型の鍵にする。
///
/// 値になった関数型は量化子を持たないので `genargs` は空のはずだが、
/// 関数のシグニチャから作ったものと揃えるために必ず空にする。
fn normalize_fn_ty(f: &FnTy) -> FnTy {
    FnTy {
        args: f.args.clone(),
        rty: f.rty.clone(),
        genargs: Vec::new(),
        // 可変長引数は呼ぶ側の書き方の違いだけで、wasm の関数型は `VarArgs` を取る普通の関数と同じ。
        variadic: false,
    }
}

/// 実体のシグニチャを関数型にする (self があれば第 1 引数)。
fn instance_fn_ty(item: &MirItem) -> FnTy {
    match item {
        MirItem::Body(b) => body_fn_ty(b),
        MirItem::Native(n) => native_fn_ty(n),
    }
}

fn body_fn_ty(b: &Body) -> FnTy {
    FnTy {
        args: b.arg_locals().map(|l| b.local_decl(l).ty.clone()).collect(),
        rty: Box::new(b.return_ty().clone()),
        genargs: Vec::new(),
        variadic: false,
    }
}

fn native_fn_ty(n: &NativeItem) -> FnTy {
    FnTy {
        args: n.self_ty.iter().chain(n.args.iter()).cloned().collect(),
        rty: Box::new(n.rty.clone()),
        genargs: Vec::new(),
        variadic: false,
    }
}

/// 型の中に現れる関数型を、内側のものから順に集める。
///
/// 内側を先にするのは読みやすさのためで、再帰グループの中なので順序に意味は無い。
fn collect_fn_tys(ty: &Ty, out: &mut Vec<FnTy>) {
    if let TyKind::Fn(f) = &ty.kind {
        for a in &f.args {
            collect_fn_tys(a, out);
        }
        collect_fn_tys(&f.rty, out);
        push_fn_ty(normalize_fn_ty(f), out);
    }
}

fn push_fn_ty(f: FnTy, out: &mut Vec<FnTy>) {
    for a in &f.args {
        collect_fn_tys(a, out);
    }
    collect_fn_tys(&f.rty, out);
    if !out.contains(&f) {
        out.push(f);
    }
}

/// 本体の中で値として参照している関数 (`Const::FnDef`) すべてに `f` を適用する。
fn for_each_fn_def(body: &Body, mut f: impl FnMut(biwac_span::ValDefId, &biwac_mir::GenArgs)) {
    let mut visit = |op: &Operand| {
        if let Operand::Const(Const::FnDef(def_id, genargs)) = op {
            f(*def_id, genargs);
        }
    };
    for block in &body.blocks {
        for stmt in &block.stmts {
            let StatementKind::Assign(_, rvalue) = &stmt.kind;
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp(_, op)
                | Rvalue::Cast(op, _)
                | Rvalue::DynCoerce(op, _, _) => visit(op),
                Rvalue::BinaryOp(_, l, r) => {
                    visit(l);
                    visit(r);
                }
                Rvalue::Aggregate(_, members) => {
                    for (_, op) in members {
                        visit(op);
                    }
                }
                Rvalue::Discriminant(_) => {}
                Rvalue::Array(_, ops) => ops.iter().for_each(&mut visit),
            }
        }
        match &block.term.kind {
            TerminatorKind::SwitchInt { discr, .. } => visit(discr),
            TerminatorKind::Call { callee, args, .. } => {
                if let Callee::Indirect(op) = callee {
                    visit(op);
                }
                for a in args {
                    visit(a);
                }
            }
            TerminatorKind::Goto { .. } | TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }
}

/// 予約済みの [`TyDefId`] ならプリミティブの wasm 型に落とす。
fn prim_of(def_id: &TyDefId) -> Option<&'static str> {
    match *def_id {
        TyDefId::INT_TY_DEF_ID | TyDefId::UINT_TY_DEF_ID | TyDefId::BOOL_TY_DEF_ID => Some("i32"),
        TyDefId::FLOAT_TY_DEF_ID => Some("f32"),
        _ => None,
    }
}

/// データセグメントの文字列。WAT の文字列は `\XX` で任意のバイトを書ける。
fn escape_data(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(*b as char),
            _ => {
                let _ = write!(out, "\\{b:02x}");
            }
        }
    }
    out
}

/// `(ref null $X)` からヒープ型の名前 `$X` を取り出す。参照型でなければ誤り。
fn heap_ty_of<'s>(wasm_ty: &'s str, placeholder: &str) -> Result<&'s str, WasmError> {
    wasm_ty
        .strip_prefix("(ref null ")
        .and_then(|s| s.strip_suffix(')'))
        .filter(|s| s.starts_with('$'))
        .ok_or_else(|| WasmError::UnsupportedType {
            ty: format!(
                "{placeholder} for `{wasm_ty}`, which is not a reference to a named heap type"
            ),
        })
}
