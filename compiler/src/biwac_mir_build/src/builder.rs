//! 関数 1 つ分の HIR を CFG に崩す。
//!
//! rustc の `expr_into_dest` と同じく、
//! 「この場所に値を書け」という形 (destination-passing) を主軸にする。
//! `if` 式やブロック式が値を返すのは、これで自然に扱える。
//!
//! 各 `lower_*` は「続きを書くべきブロック」を返す。

use std::collections::HashMap;

use biwac_ast::{BinOperator, UnOperator};
use biwac_hir::{
    BlockExpr, BlockStmt, CallTarget, DecledVar, DefinedTy, Expr, ExprId, ExprVal, FnBody, FnDef,
    FnSignature, Literal, MethodTarget, NativeFnDef, NovelSceneDef, Pattern, PatternFields,
    Primary, Stmt, Ty, TyKind, VarArgsPass, VarIdKind, Variable, VariantCtorFields,
};
use biwac_mir::{
    AggregateKind, BasicBlock, BasicBlockData, BinOp, Body, Callee, Const, GenArgs, Local,
    LocalDecl, MirItem, NativeItem, Operand, Place, PlaceElem, Rvalue, StatementKind, StringPool,
    SwitchTargets, TerminatorKind, UnOp,
};
use biwac_span::{Span, ValDefId, VarId};

pub(crate) fn build_fn(strings: &mut StringPool, def_id: ValDefId, f: &FnDef) -> MirItem {
    let genargs = f.signature.all_genargs().map(|g| g.def_id).collect();

    MirItem::Body(
        BodyBuilder::new(
            strings,
            &f.expr_tys,
            &f.var_tys,
            &f.call_genargs,
            &f.call_trait_genargs,
            &f.coercions,
            &f.body.vars,
        )
        .build(def_id, &f.signature, &f.body, genargs),
    )
}

pub(crate) fn build_scene(
    strings: &mut StringPool,
    def_id: ValDefId,
    s: &NovelSceneDef,
) -> MirItem {
    // scene も普通の関数と同じ経路で落ちる。
    // 中断は同期的なホスト呼び出しの向こう側の話であり、MIR には現れない。
    let genargs = s.signature.all_genargs().map(|g| g.def_id).collect();

    MirItem::Body(
        BodyBuilder::new(
            strings,
            &s.expr_tys,
            &s.var_tys,
            &s.call_genargs,
            &s.call_trait_genargs,
            &s.coercions,
            &s.body.vars,
        )
        .build(def_id, &s.signature, &s.body, genargs),
    )
}

pub(crate) fn build_native_fn(def_id: ValDefId, n: &NativeFnDef) -> MirItem {
    MirItem::Native(NativeItem {
        def_id,
        // MIR の native は self を別に持つ (`%param0%` の番号付けなどで使う)。
        self_ty: n.signature.self_ty().cloned(),
        args: n
            .signature
            .explicit_args()
            .iter()
            .map(|a| a.ty.clone())
            .collect(),
        rty: n.signature.rty.clone(),
        genargs: n.signature.all_genargs().map(|g| g.def_id).collect(),
        native_body: n.native_body.clone(),
        native_span: n.native_span.clone(),
        span: n.span.clone(),
    })
}

struct BodyBuilder<'a> {
    strings: &'a mut StringPool,

    expr_tys: &'a HashMap<ExprId, Ty>,
    var_tys: &'a HashMap<VarId, Ty>,
    call_genargs: &'a HashMap<ExprId, GenArgs>,
    call_trait_genargs: &'a HashMap<ExprId, Vec<Ty>>,
    /// trait object への変換 (式 → `dyn` の型)。
    coercions: &'a HashMap<ExprId, Ty>,
    /// いま変換の内側 (変換前の値) を作っている式。同じ式の変換を二重に挟まないために使う。
    uncoerced: Option<ExprId>,

    locals: Vec<LocalDecl>,
    blocks: Vec<BasicBlockData>,

    /// 関数内で宣言された変数の一覧 (引数と self を含む)。
    vars: &'a HashMap<VarId, DecledVar>,

    /// HIR の変数と MIR の local の対応。
    /// 引数も宣言された変数も同じ表に入る。
    var_map: HashMap<VarId, Local>,

    /// この関数のジェネリック引数。無名関数を持ち上げた関数はこれを引き継いでいるので、
    /// 無名関数への参照はこれをそのまま (恒等の割り当てで) 渡す。
    own_genargs: Vec<biwac_span::LocalGenDefId>,

    /// いま中にいるループの (`continue` の行き先, `break` の行き先)。内側ほど後ろ。
    loops: Vec<(BasicBlock, BasicBlock)>,
}

impl<'a> BodyBuilder<'a> {
    fn new(
        strings: &'a mut StringPool,
        expr_tys: &'a HashMap<ExprId, Ty>,
        var_tys: &'a HashMap<VarId, Ty>,
        call_genargs: &'a HashMap<ExprId, GenArgs>,
        call_trait_genargs: &'a HashMap<ExprId, Vec<Ty>>,
        coercions: &'a HashMap<ExprId, Ty>,
        vars: &'a HashMap<VarId, DecledVar>,
    ) -> Self {
        Self {
            strings,
            expr_tys,
            var_tys,
            call_genargs,
            call_trait_genargs,
            coercions,
            uncoerced: None,
            vars,
            locals: Vec::new(),
            blocks: Vec::new(),
            var_map: HashMap::new(),
            own_genargs: Vec::new(),
            loops: Vec::new(),
        }
    }

    fn build(
        mut self,
        def_id: ValDefId,
        signature: &FnSignature,
        body: &FnBody,
        genargs: Vec<biwac_span::LocalGenDefId>,
    ) -> Body {
        self.own_genargs = genargs.clone();

        // _0 は戻り値スロット。
        self.new_local(signature.rty.clone(), signature.rty.span.clone());

        // _1 ..= arg_count が引数。メソッドなら _1 が self (シグニチャの第一引数)。
        let mut arg_count = 0;
        for arg in &signature.args {
            let ty = self.var_ty(arg.var_id, &arg.ty);
            let local = self.new_local(ty, arg.id.span.clone());
            self.var_map.insert(arg.var_id, local);
            arg_count += 1;
        }

        let start = self.new_block();
        let bb = self.lower_stmts(start, &body.stmts);

        // 末尾の式があればそれが戻り値。
        // 無ければ Void を返す関数か、すべての経路が return で終わっている。
        let bb = if let Some(expr) = &body.expr {
            let bb = self.lower_expr_into(bb, Place::from_local(Local::RETURN), expr);
            self.terminate(bb, TerminatorKind::Return, expr.span());
            bb
        } else {
            self.terminate(bb, TerminatorKind::Return, signature.span.clone());
            bb
        };
        let _ = bb;

        self.prune_unreachable_blocks();

        Body {
            def_id,
            arg_count,
            locals: self.locals,
            blocks: self.blocks,
            genargs,
            span: signature.span.clone(),
        }
    }

    /// 入口から到達できないブロックを落とす。
    ///
    /// 構築の都合で必ず出る。`return` の後ろには文が続きうるので
    /// 行き先のブロックを開けておくが、実際には続かないことのほうが多い。
    /// 最適化ではなく後片付けなので、パスにはせずここで済ませる。
    fn prune_unreachable_blocks(&mut self) {
        let count = self.blocks.len();
        let mut reachable = vec![false; count];
        let mut stack = vec![BasicBlock::START];
        reachable[0] = true;
        while let Some(bb) = stack.pop() {
            for succ in self.blocks[bb.index()].term.successors() {
                if !reachable[succ.index()] {
                    reachable[succ.index()] = true;
                    stack.push(succ);
                }
            }
        }

        if reachable.iter().all(|r| *r) {
            return;
        }

        // 元の並び順は保つ。番号だけ詰める。
        let mut remap = vec![None; count];
        let mut next = 0u32;
        for (idx, r) in reachable.iter().enumerate() {
            if *r {
                remap[idx] = Some(BasicBlock::new(next));
                next += 1;
            }
        }

        let map = |bb: BasicBlock| {
            remap[bb.index()].expect("compiler bug: reachable block points at a pruned block")
        };

        let mut blocks = Vec::with_capacity(next as usize);
        for (idx, mut block) in std::mem::take(&mut self.blocks).into_iter().enumerate() {
            if !reachable[idx] {
                continue;
            }
            block.term.kind = match block.term.kind {
                TerminatorKind::Goto { target } => TerminatorKind::Goto {
                    target: map(target),
                },
                TerminatorKind::SwitchInt { discr, targets } => {
                    let (values, dests): (Vec<_>, Vec<_>) =
                        targets.iter().map(|(v, t)| (v, map(t))).unzip();
                    TerminatorKind::SwitchInt {
                        discr,
                        targets: SwitchTargets::new(values, dests, map(targets.otherwise())),
                    }
                }
                TerminatorKind::Call {
                    callee,
                    args,
                    dest,
                    target,
                } => TerminatorKind::Call {
                    callee,
                    args,
                    dest,
                    target: map(target),
                },
                other => other,
            };
            blocks.push(block);
        }
        self.blocks = blocks;
    }

    // ---- local / block の管理 ----

    fn new_local(&mut self, ty: Ty, span: Span) -> Local {
        let local = Local::new(self.locals.len() as u32);
        self.locals.push(LocalDecl { ty, span });
        local
    }

    fn new_temp(&mut self, ty: Ty, span: Span) -> Place {
        Place::from_local(self.new_local(ty, span))
    }

    /// 終端子が未確定のブロックを作る。
    ///
    /// 置いておく [`TerminatorKind::Unreachable`] は
    /// 後で [`Self::terminate`] が差し替える。
    /// 差し替えられずに残るのは、`return` の直後のように
    /// 本当に到達しないブロックだけである。
    fn new_block(&mut self) -> BasicBlock {
        let bb = BasicBlock::new(self.blocks.len() as u32);
        self.blocks.push(BasicBlockData::new(
            TerminatorKind::Unreachable.with_span(Span::dummy()),
        ));
        bb
    }

    fn push_assign(&mut self, bb: BasicBlock, dest: Place, rvalue: Rvalue, span: Span) {
        self.blocks[bb.index()]
            .stmts
            .push(StatementKind::Assign(dest, rvalue).with_span(span));
    }

    fn terminate(&mut self, bb: BasicBlock, kind: TerminatorKind, span: Span) {
        self.blocks[bb.index()].term = kind.with_span(span);
    }

    // ---- 型の引き方 ----

    /// 変数の型。推論結果があればそちら、無ければ宣言された型。
    fn var_ty(&self, var_id: VarId, declared: &Ty) -> Ty {
        self.var_tys
            .get(&var_id)
            .cloned()
            .unwrap_or_else(|| declared.clone())
    }

    /// 式の型。型推論が終わっていれば必ずある。
    fn expr_ty(&self, expr: &Expr) -> Ty {
        self.expr_tys.get(&expr.id).cloned().unwrap_or_else(|| {
            panic!(
                "compiler bug: type of expression {:?} is missing after inference",
                expr.id
            )
        })
    }

    /// その式が trait object に変換されるなら、変換先の `dyn` の型。
    ///
    /// 変換の内側 (変換前の値) を作っている間は `None` を返す。
    fn coercion_of(&self, expr: &Expr) -> Option<Ty> {
        if self.uncoerced == Some(expr.id) {
            return None;
        }
        self.coercions.get(&expr.id).cloned()
    }

    fn genargs_of(&self, expr_id: ExprId) -> GenArgs {
        self.call_genargs.get(&expr_id).cloned().unwrap_or_default()
    }

    /// trait 越しの呼び出しの、trait のジェネリック引数 (型推論が記録したもの)。
    fn trait_genargs_of(&self, expr_id: ExprId) -> Vec<Ty> {
        self.call_trait_genargs
            .get(&expr_id)
            .cloned()
            .unwrap_or_default()
    }

    // ---- 文 ----

    fn lower_stmts(&mut self, mut bb: BasicBlock, stmts: &[Stmt]) -> BasicBlock {
        for stmt in stmts {
            bb = self.lower_stmt(bb, stmt);
        }
        bb
    }

    fn lower_stmt(&mut self, bb: BasicBlock, stmt: &Stmt) -> BasicBlock {
        match stmt {
            // ブロックは名前解決の時点で用途を終えているので、そのまま並べる。
            Stmt::Block(b) => self.lower_stmts(bb, &b.stmts),

            Stmt::Expr(e) => {
                // 値は捨てるが、副作用のために評価はする。
                let ty = self.expr_ty(&e.expr);
                let tmp = self.new_temp(ty, e.span.clone());
                self.lower_expr_into(bb, tmp, &e.expr)
            }

            Stmt::VarDecl(v) => {
                let decl = self.vars.get(&v.id).unwrap_or_else(|| {
                    panic!(
                        "compiler bug: declared variable {:?} is not in the body",
                        v.id
                    )
                });
                let ty = self.var_ty(v.id, &decl.ty);
                let span = decl.id.span.clone();
                let local = self.new_local(ty, span);
                self.var_map.insert(v.id, local);
                self.lower_expr_into(bb, Place::from_local(local), &v.init)
            }

            Stmt::Assign(a) => {
                let (bb, dest) = self.lower_assign_dst(bb, &a.dst, a.dst_id);
                match a.op {
                    None => self.lower_expr_into(bb, dest, &a.src),
                    // `dst op= src` は `dst = dst op src`。
                    // 左辺の場所 (メンバの手前の式) は上で 1 度だけ評価してある。
                    Some(op) => {
                        let (bb, src) = self.lower_operand(bb, &a.src);
                        self.push_assign(
                            bb,
                            dest.clone(),
                            Rvalue::BinaryOp(bin_op(op), Operand::Place(dest), src),
                            a.span.clone(),
                        );
                        bb
                    }
                }
            }

            Stmt::Return(r) => {
                let bb = self.lower_expr_into(bb, Place::from_local(Local::RETURN), &r.expr);
                self.terminate(bb, TerminatorKind::Return, r.span.clone());
                // return の後ろに文が続いていても行き先が要るので、
                // 到達しないブロックを開けておく。
                self.new_block()
            }

            Stmt::Match(m) => {
                let arms: Vec<(&Pattern, &BlockStmt)> =
                    m.arms.iter().map(|a| (&a.pattern, &a.body)).collect();

                self.lower_match(bb, &m.scrutinee, &arms, m.span.clone(), |this, bb, body| {
                    this.lower_stmts(bb, &body.stmts)
                })
            }

            Stmt::If(i) => {
                let (bb, cond) = self.lower_operand(bb, &i.cond);

                let then_bb = self.new_block();
                let else_bb = self.new_block();
                let join_bb = self.new_block();

                self.terminate(
                    bb,
                    TerminatorKind::SwitchInt {
                        discr: cond,
                        targets: SwitchTargets::if_bool(then_bb, else_bb),
                    },
                    i.cond.span(),
                );

                let then_end = self.lower_stmts(then_bb, &i.then.stmts);
                self.terminate(
                    then_end,
                    TerminatorKind::Goto { target: join_bb },
                    i.then.span.clone(),
                );

                let else_end = match &i.els {
                    Some(els) => {
                        let end = self.lower_stmts(else_bb, &els.stmts);
                        self.terminate(
                            end,
                            TerminatorKind::Goto { target: join_bb },
                            els.span.clone(),
                        );
                        end
                    }
                    None => {
                        self.terminate(
                            else_bb,
                            TerminatorKind::Goto { target: join_bb },
                            i.cond.span(),
                        );
                        else_bb
                    }
                };
                let _ = else_end;

                join_bb
            }

            Stmt::While(w) => {
                // ループ頭を独立したブロックにする。
                // 条件式が呼び出しを含むこともあるので、
                // 条件の評価は頭のブロックから始めて、終わったところで分岐する。
                let head_bb = self.new_block();
                self.terminate(bb, TerminatorKind::Goto { target: head_bb }, w.cond.span());

                let (cond_end, cond) = self.lower_operand(head_bb, &w.cond);

                let body_bb = self.new_block();
                let exit_bb = self.new_block();
                self.terminate(
                    cond_end,
                    TerminatorKind::SwitchInt {
                        discr: cond,
                        targets: SwitchTargets::if_bool(body_bb, exit_bb),
                    },
                    w.cond.span(),
                );

                self.loops.push((head_bb, exit_bb));
                let body_end = self.lower_stmts(body_bb, &w.stmts.stmts);
                self.loops.pop();
                // 後方辺。ここだけが CFG に循環を作る (`continue` もループ頭へ戻る)。
                self.terminate(
                    body_end,
                    TerminatorKind::Goto { target: head_bb },
                    w.stmts.span.clone(),
                );

                exit_bb
            }

            Stmt::Break(span) | Stmt::Continue(span) => {
                let &(continue_bb, break_bb) = self.loops.last().expect(
                    "compiler bug: `break` / `continue` outside of a loop passed name resolution",
                );
                let target = if matches!(stmt, Stmt::Break(_)) {
                    break_bb
                } else {
                    continue_bb
                };
                self.terminate(bb, TerminatorKind::Goto { target }, span.clone());
                // `return` と同じく、後ろに文が続いていても行き先が要るので、到達しないブロックを開けておく。
                self.new_block()
            }

            Stmt::For(f) => self.lower_for(bb, f),

            // novel 文は lowering の時点で普通の呼び出し式になっている。MIR には中断は現れない。
            Stmt::NovelSyscall(syscall) => {
                let (bb, _) = self.lower_operand(bb, &syscall.call);
                bb
            }
        }
    }

    // ---- 場所 ----

    /// 代入文の左辺を場所にする。
    ///
    /// 左辺は式ではないが、型推論が `dst_id` に型を記録している。
    fn lower_assign_dst(
        &mut self,
        bb: BasicBlock,
        dst: &Primary,
        dst_id: ExprId,
    ) -> (BasicBlock, Place) {
        match dst {
            Primary::Variable(v) => match v.id {
                VarIdKind::Local(var_id) => (bb, Place::from_local(self.local_of(var_id))),
                VarIdKind::Fn(_) | VarIdKind::Assoc { .. } | VarIdKind::TraitAssoc { .. } => {
                    unreachable!("compiler bug: a function cannot be assigned (see type inferrer)")
                }
            },
            Primary::MemberAccess(m) => {
                let (bb, base) = self.lower_place(bb, &m.left);
                let ty = self.expr_tys.get(&dst_id).cloned().unwrap_or_else(|| {
                    panic!("compiler bug: type of an assignment destination {dst_id:?} is missing")
                });
                (bb, base.field(m.member.id, ty))
            }
            _ => panic!("compiler bug: assignment destination must be a variable or a member"),
        }
    }

    /// 式を場所にする。
    ///
    /// 変数とメンバアクセスはそのまま場所になる。
    /// それ以外は値でしかないので、一時変数に置いてその場所を返す。
    fn lower_place(&mut self, bb: BasicBlock, expr: &Expr) -> (BasicBlock, Place) {
        if let Some(dyn_ty) = self.coercion_of(expr) {
            let tmp = self.new_temp(dyn_ty, expr.span());
            let bb = self.lower_expr_into(bb, tmp.clone(), expr);
            return (bb, tmp);
        }
        if let ExprVal::Primary(primary) = &expr.expr {
            match primary {
                Primary::Variable(v) => match v.id {
                    VarIdKind::Local(var_id) => {
                        return (bb, Place::from_local(self.local_of(var_id)));
                    }
                    // 関数への参照は値でしかないので、下で一時変数に置く。
                    VarIdKind::Fn(_) | VarIdKind::Assoc { .. } | VarIdKind::TraitAssoc { .. } => {}
                },
                Primary::MemberAccess(m) => {
                    let (bb, base) = self.lower_place(bb, &m.left);
                    let ty = self.expr_ty(expr);
                    return (bb, base.field(m.member.id, ty));
                }
                _ => {}
            }
        }

        let ty = self.expr_ty(expr);
        let tmp = self.new_temp(ty, expr.span());
        let bb = self.lower_expr_into(bb, tmp.clone(), expr);
        (bb, tmp)
    }

    fn local_of(&self, var_id: VarId) -> Local {
        *self.var_map.get(&var_id).unwrap_or_else(|| {
            panic!("compiler bug: variable {var_id:?} is used before it is declared")
        })
    }

    // ---- 式 ----

    /// 式を評価して、その値をオペランドとして取り出す。
    fn lower_operand(&mut self, bb: BasicBlock, expr: &Expr) -> (BasicBlock, Operand) {
        // trait object に変換される式は、変換した値を一時変数に置く。
        if let Some(dyn_ty) = self.coercion_of(expr) {
            let tmp = self.new_temp(dyn_ty, expr.span());
            let bb = self.lower_expr_into(bb, tmp.clone(), expr);
            return (bb, Operand::Place(tmp));
        }
        // 定数と変数は一時変数を挟まずにそのまま使える。
        if let ExprVal::Primary(primary) = &expr.expr {
            match primary {
                Primary::Literal(l) => {
                    if let Some(c) = self.lower_const(l, expr) {
                        return (bb, Operand::Const(c));
                    }
                }
                Primary::Variable(v) => match &v.id {
                    VarIdKind::Local(var_id) => {
                        return (bb, Operand::from_local(self.local_of(*var_id)));
                    }
                    VarIdKind::Fn(def_id) | VarIdKind::Assoc { def_id, .. } => {
                        return (bb, Operand::Const(self.fn_def_const(*def_id, expr.id)));
                    }
                    VarIdKind::TraitAssoc { .. } => {
                        unreachable!(
                            "compiler bug: a trait item used as a value (see type inferrer)"
                        )
                    }
                },
                Primary::Lambda(l) => return (bb, Operand::Const(self.lambda_const(l))),
                _ => {}
            }
        }

        let (bb, place) = self.lower_place(bb, expr);
        (bb, Operand::Place(place))
    }

    /// 呼び出しの引数を左から評価する。`first` があれば (メソッドの受け手) 先頭に置く。
    fn lower_args(
        &mut self,
        bb: BasicBlock,
        first: Option<Operand>,
        args: &[Expr],
    ) -> (BasicBlock, Vec<Operand>) {
        let mut bb = bb;
        let mut out = Vec::with_capacity(args.len() + 1);
        out.extend(first);
        for arg in args {
            let (next, operand) = self.lower_operand(bb, arg);
            bb = next;
            out.push(operand);
        }
        (bb, out)
    }

    /// 呼び出しの実引数を評価する。呼び先が可変長なら、可変長の部分を `VarArgs[T]` 1 つにする
    /// (`docs/varargs.md`)。
    ///
    /// ```text
    /// f(a, 1, 2)    _3 = array T [_1, _2]; call _4 = va_from_array[T](_3); call f(a, _4)
    /// f(a, xs...)   (xs が VarArgs[T]) call f(a, xs)
    /// f(a, v...)    (v が Vec[T] など) call _4 = va_from_iterable[C](v); call f(a, _4)
    /// ```
    fn lower_call_args(
        &mut self,
        bb: BasicBlock,
        first: Option<Operand>,
        call: &biwac_hir::Call,
    ) -> (BasicBlock, Vec<Operand>) {
        let (bb, mut args) = self.lower_args(bb, first.clone(), &call.args);
        let Some(pass) = call.varargs.get().copied() else {
            return (bb, args);
        };
        let span = call.span.clone();
        let packed_ty = self
            .expr_tys
            .get(&call.varargs_id)
            .cloned()
            .unwrap_or_else(|| {
                panic!("compiler bug: the variadic list type of a call is missing after inference")
            });
        let mut bb = bb;
        match pass {
            VarArgsPass::Spread => {}
            VarArgsPass::SpreadIterable { from_iterable } => {
                let iterable = args
                    .pop()
                    .expect("compiler bug: a spread call without arguments");
                let va = self.new_local(packed_ty, span.clone());
                let next = self.new_block();
                self.terminate(
                    bb,
                    TerminatorKind::Call {
                        callee: Callee::Direct {
                            def_id: from_iterable,
                            genargs: self.genargs_of(call.varargs_id),
                        },
                        args: vec![iterable],
                        dest: Place::from_local(va),
                        target: next,
                    },
                    span.clone(),
                );
                bb = next;
                args.push(Operand::from_local(va));
            }
            VarArgsPass::Pack {
                start,
                array,
                from_array,
            } => {
                let TyKind::Defined(dt) = &packed_ty.kind else {
                    panic!("compiler bug: the variadic list type is not `VarArgs[T]`");
                };
                let elem = dt.genargs[0].clone();
                // `args` の先頭には受け手 (`first`) が入っている。
                let start = start + usize::from(first.is_some());
                let values = args.split_off(start);
                let array_ty = Ty::new(
                    TyKind::Defined(DefinedTy {
                        def_id: array,
                        genargs: vec![elem.clone()],
                    }),
                    span.clone(),
                );
                let arr = self.new_local(array_ty, span.clone());
                self.push_assign(
                    bb,
                    Place::from_local(arr),
                    Rvalue::Array(elem, values),
                    span.clone(),
                );
                let va = self.new_local(packed_ty, span.clone());
                let next = self.new_block();
                self.terminate(
                    bb,
                    TerminatorKind::Call {
                        callee: Callee::Direct {
                            def_id: from_array,
                            genargs: self.genargs_of(call.varargs_id),
                        },
                        args: vec![Operand::from_local(arr)],
                        dest: Place::from_local(va),
                        target: next,
                    },
                    span.clone(),
                );
                bb = next;
                args.push(Operand::from_local(va));
            }
        }
        (bb, args)
    }

    /// 無名関数の、持ち上げた関数への参照。
    ///
    /// 持ち上げた関数は外側 (この関数) のジェネリック引数を引き継いでいるので、
    /// 型引数は恒等の割り当て (`T := T`) である。単相化が外側の実体の型に置き換える。
    fn lambda_const(&self, l: &biwac_hir::Lambda) -> Const {
        let def_id = *l
            .lifted
            .get()
            .expect("compiler bug: a lambda is not lifted after inference");
        let mut genargs: GenArgs = self
            .own_genargs
            .iter()
            .map(|g| (*g, Ty::new(TyKind::LocGen(*g), l.span.clone())))
            .collect();
        genargs.sort_by_key(|(g, _)| g.value());
        Const::FnDef(def_id, genargs)
    }

    /// 関数名を値として使ったときの、関数への参照。
    ///
    /// 型引数は型推論が呼び出しと同じく `call_genargs` に記録している。
    fn fn_def_const(&self, def_id: ValDefId, expr_id: ExprId) -> Const {
        Const::FnDef(def_id, self.genargs_of(expr_id))
    }

    /// リテラルのうち、そのまま定数になるもの。
    /// struct literal は集約なので定数にならない。
    ///
    /// 整数リテラルは型推論が決めた型 (`Int` / `Uint`) の定数にする。
    /// バックエンドは定数の種類から符号つきの命令か符号なしの命令かを選ぶ。
    fn lower_const(&mut self, literal: &Literal, expr: &Expr) -> Option<Const> {
        match literal {
            Literal::Integer(i) => Some(match self.expr_ty(expr).kind {
                TyKind::Uint => Const::Uint(i.val),
                _ => Const::Int(i.val as i64),
            }),
            Literal::Float(f) => Some(Const::Float(f.val)),
            Literal::Bool(b) => Some(Const::Bool(b.val)),
            Literal::String(s) => Some(Const::Str(self.strings.intern(&s.val))),
            Literal::Struct(_) => None,
        }
    }

    /// 式を評価して `dest` に書く。
    fn lower_expr_into(&mut self, bb: BasicBlock, dest: Place, expr: &Expr) -> BasicBlock {
        let span = expr.span();
        // trait object への変換: 変換前の値を作ってから `DynCoerce` で包む。
        if let Some(dyn_ty) = self.coercion_of(expr) {
            let outer = self.uncoerced.replace(expr.id);
            let (bb, operand) = self.lower_operand(bb, expr);
            self.uncoerced = outer;
            let src = self.expr_ty(expr);
            self.push_assign(bb, dest, Rvalue::DynCoerce(operand, src, dyn_ty), span);
            return bb;
        }
        match &expr.expr {
            ExprVal::Unary(u) => {
                let (bb, operand) = self.lower_operand(bb, &u.right);
                let op = match u.op {
                    UnOperator::Neg => UnOp::Neg,
                    UnOperator::Not => UnOp::Not,
                };
                self.push_assign(bb, dest, Rvalue::UnaryOp(op, operand), span);
                bb
            }

            // 短絡評価。右辺は分岐の片側でだけ評価する。
            ExprVal::Binary(b) if matches!(b.op, BinOperator::And | BinOperator::Or) => {
                self.lower_short_circuit_into(bb, dest, b.op, &b.left, &b.right, span)
            }

            ExprVal::Binary(b) => {
                let (bb, left) = self.lower_operand(bb, &b.left);
                let (bb, right) = self.lower_operand(bb, &b.right);
                let op = bin_op(b.op);
                self.push_assign(bb, dest, Rvalue::BinaryOp(op, left, right), span);
                bb
            }

            // `x as dyn Trait`: 変換は元の式に記録されている (変換が要らなければそのまま写す)。
            ExprVal::Cast(c) if matches!(c.ty.kind, TyKind::Dyn(_)) => {
                self.lower_expr_into(bb, dest, &c.expr)
            }
            ExprVal::Cast(c) => {
                let (bb, operand) = self.lower_operand(bb, &c.expr);
                self.push_assign(bb, dest, Rvalue::Cast(operand, c.ty.clone()), span);
                bb
            }

            ExprVal::Primary(primary) => self.lower_primary_into(bb, dest, expr, primary),
        }
    }

    /// `a && b` / `a || b` を分岐にする。
    ///
    /// ```text
    /// bb:     a を評価して分岐
    ///   && : 真 -> rhs_bb, 偽 -> short_bb
    ///   || : 真 -> short_bb, 偽 -> rhs_bb
    /// rhs_bb:   dest = b       -> join
    /// short_bb: dest = 偽 (&&) / 真 (||) -> join
    /// ```
    fn lower_short_circuit_into(
        &mut self,
        bb: BasicBlock,
        dest: Place,
        op: BinOperator,
        left: &Expr,
        right: &Expr,
        span: Span,
    ) -> BasicBlock {
        let (bb, cond) = self.lower_operand(bb, left);

        let rhs_bb = self.new_block();
        let short_bb = self.new_block();
        let join_bb = self.new_block();

        let (targets, short_value) = match op {
            BinOperator::And => (SwitchTargets::if_bool(rhs_bb, short_bb), false),
            BinOperator::Or => (SwitchTargets::if_bool(short_bb, rhs_bb), true),
            _ => unreachable!("compiler bug: `{op}` does not short-circuit"),
        };
        self.terminate(
            bb,
            TerminatorKind::SwitchInt {
                discr: cond,
                targets,
            },
            left.span(),
        );

        let rhs_end = self.lower_expr_into(rhs_bb, dest.clone(), right);
        self.terminate(
            rhs_end,
            TerminatorKind::Goto { target: join_bb },
            right.span(),
        );

        self.push_assign(
            short_bb,
            dest,
            Rvalue::Use(Operand::Const(Const::Bool(short_value))),
            span.clone(),
        );
        self.terminate(short_bb, TerminatorKind::Goto { target: join_bb }, span);

        join_bb
    }

    fn lower_primary_into(
        &mut self,
        bb: BasicBlock,
        dest: Place,
        expr: &Expr,
        primary: &Primary,
    ) -> BasicBlock {
        let span = expr.span();
        match primary {
            Primary::Literal(Literal::Struct(sl)) => {
                let mut members = Vec::with_capacity(sl.members.len());
                let mut bb = bb;
                for (ident, member_expr) in &sl.members {
                    let (next, operand) = self.lower_operand(bb, member_expr);
                    bb = next;
                    members.push((ident.id, operand));
                }
                // 並べ替えない。ここの順序は評価順であり、
                // メンバの初期化式に副作用があれば書いた順に効く必要がある。
                // どのメンバがどこに置かれるかはレイアウトの話で、バックエンドが決める。
                self.push_assign(
                    bb,
                    dest,
                    Rvalue::Aggregate(AggregateKind::Struct(sl.tid), members),
                    span,
                );
                bb
            }

            Primary::Literal(l) => {
                let c = self
                    .lower_const(l, expr)
                    .expect("compiler bug: struct literal is handled above");
                self.push_assign(bb, dest, Rvalue::Use(Operand::Const(c)), span);
                bb
            }

            Primary::Variable(Variable {
                id: VarIdKind::Fn(def_id) | VarIdKind::Assoc { def_id, .. },
                ..
            }) => {
                let c = self.fn_def_const(*def_id, expr.id);
                self.push_assign(bb, dest, Rvalue::Use(Operand::Const(c)), span);
                bb
            }

            // 無名関数は持ち上げた関数への参照である。本体はその関数の側で組み立てる。
            Primary::Lambda(l) => {
                let c = self.lambda_const(l);
                self.push_assign(bb, dest, Rvalue::Use(Operand::Const(c)), span);
                bb
            }

            Primary::Variable(_) | Primary::MemberAccess(_) => {
                let (bb, place) = self.lower_place(bb, expr);
                self.push_assign(bb, dest, Rvalue::Use(Operand::Place(place)), span);
                bb
            }

            Primary::Call(c) => {
                let target = *c
                    .target
                    .get()
                    .expect("compiler bug: a call is not classified after inference");

                // 型推論の分類に従って、種類別の呼び出しを出す。
                let (bb, callee, args) = match target {
                    // 関連関数も呼び先は直接呼び出しである。
                    // 呼び出し位置に書かれた型は推論で型引数を決めるために使うだけなので、
                    // ここまで来たら `call_genargs` に畳まれている。
                    CallTarget::Static(def_id) => {
                        let (bb, args) = self.lower_call_args(bb, None, c);
                        let callee = Callee::Direct {
                            def_id,
                            genargs: self.genargs_of(expr.id),
                        };
                        (bb, callee, args)
                    }
                    // 実装は単相化まで決まらない。
                    CallTarget::TraitItem(assoc) => {
                        let ExprVal::Primary(Primary::Variable(Variable {
                            id: VarIdKind::TraitAssoc { self_ty, .. },
                            ..
                        })) = &c.callee.expr
                        else {
                            panic!("compiler bug: a trait item call without a trait item callee")
                        };
                        let (bb, args) = self.lower_call_args(bb, None, c);
                        let callee = Callee::TraitAssoc {
                            assoc,
                            self_ty: self_ty.clone(),
                            genargs: self.genargs_of(expr.id),
                            trait_genargs: self.trait_genargs_of(expr.id),
                        };
                        (bb, callee, args)
                    }
                    // レシーバは第 1 引数として渡す。
                    CallTarget::Method(method) => {
                        let ExprVal::Primary(Primary::MemberAccess(m)) = &c.callee.expr else {
                            panic!("compiler bug: a method call without a member access callee")
                        };
                        let (bb, receiver) = self.lower_operand(bb, &m.left);
                        let (bb, args) = self.lower_call_args(bb, Some(receiver), c);
                        let genargs = self.genargs_of(expr.id);
                        let callee = match method {
                            MethodTarget::Direct(def_id) => Callee::Direct { def_id, genargs },
                            // 実装はレシーバの型が具体になってから決まる。
                            MethodTarget::Trait(assoc) => Callee::TraitAssoc {
                                assoc,
                                self_ty: self.expr_ty(&m.left),
                                genargs,
                                trait_genargs: self.trait_genargs_of(expr.id),
                            },
                        };
                        (bb, callee, args)
                    }
                    // 関数型の値の呼び出し。呼び先を引数より先に評価する。
                    // 関数型のメンバ (`self.on_click(e)`) ならメンバの場所がそのまま呼び先になる。
                    CallTarget::Value => {
                        let (bb, f) = self.lower_operand(bb, &c.callee);
                        let (bb, args) = self.lower_call_args(bb, None, c);
                        (bb, Callee::Indirect(f), args)
                    }
                };

                let next = self.new_block();
                self.terminate(
                    bb,
                    TerminatorKind::Call {
                        callee,
                        args,
                        dest,
                        target: next,
                    },
                    span,
                );
                next
            }

            Primary::IfExpr(i) => {
                let (bb, cond) = self.lower_operand(bb, &i.cond);

                let then_bb = self.new_block();
                let else_bb = self.new_block();
                let join_bb = self.new_block();

                self.terminate(
                    bb,
                    TerminatorKind::SwitchInt {
                        discr: cond,
                        targets: SwitchTargets::if_bool(then_bb, else_bb),
                    },
                    i.cond.span(),
                );

                let then_end = self.lower_block_expr_into(then_bb, dest.clone(), &i.then);
                self.terminate(
                    then_end,
                    TerminatorKind::Goto { target: join_bb },
                    i.then.span.clone(),
                );

                let else_end = self.lower_block_expr_into(else_bb, dest, &i.els);
                self.terminate(
                    else_end,
                    TerminatorKind::Goto { target: join_bb },
                    i.els.span.clone(),
                );

                join_bb
            }

            Primary::VariantCtor(ctor) => {
                let resolved = ctor
                    .resolved
                    .get()
                    .expect("compiler bug: variant ctor was not resolved by inference");

                // 実引数を **宣言順** に並べて評価する。
                // 名前つきで書かれていても、宣言順が値の並びである。
                let mut bb = bb;
                let mut fields = Vec::with_capacity(resolved.field_names.len());
                match &ctor.fields {
                    VariantCtorFields::Unit => {}
                    VariantCtorFields::Positional(args) => {
                        for (name, arg) in resolved.field_names.iter().zip(args) {
                            let (next, operand) = self.lower_operand(bb, arg);
                            bb = next;
                            fields.push((*name, operand));
                        }
                    }
                    VariantCtorFields::Named(args) => {
                        for name in &resolved.field_names {
                            let arg = args
                                .iter()
                                .find(|(ident, _)| ident.id == *name)
                                .map(|(_, expr)| expr)
                                .expect("compiler bug: a variant field is missing after inference");
                            let (next, operand) = self.lower_operand(bb, arg);
                            bb = next;
                            fields.push((*name, operand));
                        }
                    }
                }

                self.push_assign(
                    bb,
                    dest,
                    Rvalue::Aggregate(
                        AggregateKind::Enum(resolved.enum_def_id, resolved.index),
                        fields,
                    ),
                    span,
                );
                bb
            }

            Primary::Match(m) => {
                let arms: Vec<(&Pattern, &BlockExpr)> =
                    m.arms.iter().map(|a| (&a.pattern, &a.body)).collect();

                self.lower_match(bb, &m.scrutinee, &arms, m.span.clone(), |this, bb, body| {
                    this.lower_block_expr_into(bb, dest.clone(), body)
                })
            }

            Primary::Block(b) => self.lower_block_expr_into(bb, dest, b),
        }
    }

    /// `match` を `SwitchInt` に落とす。
    ///
    /// ネストしたパターンが無いので決定木は要らない。
    /// タグで 1 回分岐し、各アームの先頭で束縛を積むだけである。
    ///
    /// `lower_body` はアームの本体を lowering して終端のブロックを返す。
    /// 式形と文形で本体の型が違うので、そこだけ呼び出し側に任せている。
    fn lower_match<B>(
        &mut self,
        bb: BasicBlock,
        scrutinee: &Expr,
        arms: &[(&Pattern, &B)],
        span: Span,
        mut lower_body: impl FnMut(&mut Self, BasicBlock, &B) -> BasicBlock,
    ) -> BasicBlock {
        // 対象は 1 度だけ評価して local に置く。
        // 束縛はここからの射影になる。
        let scrutinee_ty = self.expr_ty(scrutinee);
        let scrutinee_local = self.new_local(scrutinee_ty, scrutinee.span());
        let bb = self.lower_expr_into(bb, Place::from_local(scrutinee_local), scrutinee);

        // タグを読む。
        let discr_local = self.new_local(Ty::new(TyKind::Int, span.clone()), span.clone());
        self.push_assign(
            bb,
            Place::from_local(discr_local),
            Rvalue::Discriminant(Place::from_local(scrutinee_local)),
            span.clone(),
        );

        let join_bb = self.new_block();

        // 必ず当たるアーム (`_` や裸の識別子) があれば、それが `otherwise` になる。
        // 無ければ網羅性検査を通っているので、最後のアームを `otherwise` にしてよい。
        let catch_all = arms.iter().position(|(p, _)| p.is_irrefutable());
        let otherwise_arm = catch_all.unwrap_or(arms.len() - 1);

        let arm_blocks: Vec<BasicBlock> = arms.iter().map(|_| self.new_block()).collect();

        // タグを 1 つずつ比べる 2 分岐の連鎖にする。
        //
        // MIR の `SwitchInt` は多分岐を表せるが、wasm 側の構造化変換が
        // 2 分岐しか扱えない。分岐表 (`br_table`) を使う形にするのは
        // バリアントが増えてからでよい。
        let tested: Vec<(u128, BasicBlock)> = arms
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != otherwise_arm)
            .filter_map(|(i, (pattern, _))| {
                let Pattern::Variant(vp) = pattern else {
                    // 必ず当たるアームは otherwise になっているので、ここには来ない。
                    return None;
                };
                let index = vp
                    .resolved
                    .get()
                    .expect("compiler bug: variant pattern was not resolved by inference")
                    .index;
                Some((index as u128, arm_blocks[i]))
            })
            .collect();

        let mut test_bb = bb;
        for (n, (value, target)) in tested.iter().enumerate() {
            let next = if n + 1 == tested.len() {
                arm_blocks[otherwise_arm]
            } else {
                self.new_block()
            };

            self.terminate(
                test_bb,
                TerminatorKind::SwitchInt {
                    discr: Operand::from_local(discr_local),
                    targets: SwitchTargets::new(vec![*value], vec![*target], next),
                },
                span.clone(),
            );
            test_bb = next;
        }

        // 比べるものが無い (アームが 1 つで、それが必ず当たる) 場合。
        if tested.is_empty() {
            self.terminate(
                test_bb,
                TerminatorKind::Goto {
                    target: arm_blocks[otherwise_arm],
                },
                span.clone(),
            );
        }

        for (i, (pattern, body)) in arms.iter().enumerate() {
            let mut arm_bb = arm_blocks[i];
            arm_bb = self.lower_pattern_bindings(arm_bb, scrutinee_local, pattern);
            let end = lower_body(self, arm_bb, body);
            self.terminate(end, TerminatorKind::Goto { target: join_bb }, span.clone());
        }

        join_bb
    }

    /// `for x in iterable { .. }` を下ろす。
    ///
    /// ```text
    /// bb:    iter = iterator_from_iterable(iterable) -> head
    /// head:  opt = iterator_next(iter) -> test
    /// test:  switch discr(opt) == Some ? body : exit
    /// body:  x = (opt as Some).0; ..; goto head      (`continue` も head、`break` は exit)
    /// exit:
    /// ```
    fn lower_for(&mut self, bb: BasicBlock, f: &biwac_hir::ForStmt) -> BasicBlock {
        let resolved = f
            .resolved
            .get()
            .expect("compiler bug: `for` was not resolved by inference")
            .clone();
        let span = f.span.clone();
        let ty_of = |this: &Self, id: ExprId| {
            this.expr_tys.get(&id).cloned().unwrap_or_else(|| {
                panic!("compiler bug: type of the desugared call {id:?} of `for` is missing")
            })
        };

        // イテレータを作る。
        let (bb, iterable) = self.lower_operand(bb, &f.iterable);
        let iter_local = self.new_local(ty_of(self, f.iter_call_id), span.clone());
        let head_bb = self.new_block();
        self.terminate(
            bb,
            TerminatorKind::Call {
                callee: Callee::Direct {
                    def_id: resolved.iter_fn,
                    genargs: self.genargs_of(f.iter_call_id),
                },
                args: vec![iterable],
                dest: Place::from_local(iter_local),
                target: head_bb,
            },
            span.clone(),
        );

        // ループ頭: 次の要素を取る。
        let opt_local = self.new_local(ty_of(self, f.next_call_id), span.clone());
        let test_bb = self.new_block();
        self.terminate(
            head_bb,
            TerminatorKind::Call {
                callee: Callee::Direct {
                    def_id: resolved.next_fn,
                    genargs: self.genargs_of(f.next_call_id),
                },
                args: vec![Operand::from_local(iter_local)],
                dest: Place::from_local(opt_local),
                target: test_bb,
            },
            span.clone(),
        );

        // `Some` なら本体へ、`None` なら出口へ。
        let discr_local = self.new_local(Ty::new(TyKind::Int, span.clone()), span.clone());
        self.push_assign(
            test_bb,
            Place::from_local(discr_local),
            Rvalue::Discriminant(Place::from_local(opt_local)),
            span.clone(),
        );
        let body_bb = self.new_block();
        let exit_bb = self.new_block();
        self.terminate(
            test_bb,
            TerminatorKind::SwitchInt {
                discr: Operand::from_local(discr_local),
                targets: SwitchTargets::new(
                    vec![resolved.some.index as u128],
                    vec![body_bb],
                    exit_bb,
                ),
            },
            span.clone(),
        );

        // ループ変数に `Some` の中身を写す。
        let decl_ty = self
            .vars
            .get(&f.var)
            .map(|d| d.ty.clone())
            .unwrap_or_else(|| {
                panic!(
                    "compiler bug: the loop variable {:?} is not in the body",
                    f.var
                )
            });
        let x_ty = self.var_ty(f.var, &decl_ty);
        let x_local = self.new_local(x_ty.clone(), span.clone());
        self.var_map.insert(f.var, x_local);
        let field = *resolved
            .some
            .field_names
            .first()
            .expect("compiler bug: `Some` has no field");
        self.push_assign(
            body_bb,
            Place::from_local(x_local),
            Rvalue::Use(Operand::Place(Place {
                local: opt_local,
                projection: vec![
                    PlaceElem::Downcast(resolved.some.index),
                    PlaceElem::Field(field, x_ty),
                ],
            })),
            span.clone(),
        );

        self.loops.push((head_bb, exit_bb));
        let body_end = self.lower_stmts(body_bb, &f.stmts.stmts);
        self.loops.pop();
        self.terminate(
            body_end,
            TerminatorKind::Goto { target: head_bb },
            f.stmts.span.clone(),
        );

        exit_bb
    }

    /// アームの先頭で、パターンが束縛する変数に値を写す。
    fn lower_pattern_bindings(
        &mut self,
        bb: BasicBlock,
        scrutinee_local: Local,
        pattern: &Pattern,
    ) -> BasicBlock {
        match pattern {
            Pattern::Wildcard(_) => bb,

            // 対象そのものを束縛する。
            Pattern::Binding(var_id, span) => {
                let ty = self.locals[scrutinee_local.index()].ty.clone();
                let local = self.new_local(ty, span.clone());
                self.var_map.insert(*var_id, local);
                self.push_assign(
                    bb,
                    Place::from_local(local),
                    Rvalue::Use(Operand::Place(Place::from_local(scrutinee_local))),
                    span.clone(),
                );
                bb
            }

            Pattern::Variant(vp) => {
                let resolved = vp
                    .resolved
                    .get()
                    .expect("compiler bug: variant pattern was not resolved by inference");

                let binds: Vec<(usize, VarId, Span)> = match &vp.fields {
                    PatternFields::Unit => Vec::new(),
                    PatternFields::Positional(binds) => binds
                        .iter()
                        .enumerate()
                        .filter_map(|(i, b)| Some((i, b.var_id()?, b.span())))
                        .collect(),
                    PatternFields::Named(fields) => fields
                        .iter()
                        .filter_map(|(ident, b)| {
                            let i = resolved
                                .field_names
                                .iter()
                                .position(|name| *name == ident.id)?;
                            Some((i, b.var_id()?, b.span()))
                        })
                        .collect(),
                };

                for (i, var_id, span) in binds {
                    let name = resolved.field_names[i];
                    let ty = self.var_tys.get(&var_id).cloned().unwrap_or_else(|| {
                        panic!("compiler bug: pattern binding {var_id:?} has no type")
                    });

                    let local = self.new_local(ty.clone(), span.clone());
                    self.var_map.insert(var_id, local);

                    // `_1 = ((_0 as v1)._0)` の形。
                    // downcast は「この値をこのバリアントとして見る」という印で、
                    // 直後のフィールド射影と対で意味を持つ。
                    let place = Place {
                        local: scrutinee_local,
                        projection: vec![
                            PlaceElem::Downcast(resolved.index),
                            PlaceElem::Field(name, ty),
                        ],
                    };
                    self.push_assign(
                        bb,
                        Place::from_local(local),
                        Rvalue::Use(Operand::Place(place)),
                        span,
                    );
                }

                bb
            }
        }
    }

    fn lower_block_expr_into(
        &mut self,
        bb: BasicBlock,
        dest: Place,
        block: &BlockExpr,
    ) -> BasicBlock {
        let bb = self.lower_stmts(bb, &block.stmts);
        self.lower_expr_into(bb, dest, &block.expr)
    }
}

fn bin_op(op: BinOperator) -> BinOp {
    match op {
        BinOperator::Add => BinOp::Add,
        BinOperator::Sub => BinOp::Sub,
        BinOperator::Mul => BinOp::Mul,
        BinOperator::Div => BinOp::Div,
        BinOperator::Mod => BinOp::Rem,
        BinOperator::Gt => BinOp::Gt,
        BinOperator::Lt => BinOp::Lt,
        BinOperator::Ge => BinOp::Ge,
        BinOperator::Le => BinOp::Le,
        BinOperator::Eq => BinOp::Eq,
        BinOperator::Ne => BinOp::Ne,
        BinOperator::BitAnd => BinOp::BitAnd,
        BinOperator::BitOr => BinOp::BitOr,
        BinOperator::BitXor => BinOp::BitXor,
        BinOperator::Shl => BinOp::Shl,
        BinOperator::Shr => BinOp::Shr,
        BinOperator::And | BinOperator::Or => {
            unreachable!("compiler bug: `&&` / `||` are lowered to branches")
        }
        BinOperator::SceneChain => {
            unreachable!("compiler bug: `-->` must be rewritten to `scene_chain` by biwac_scene")
        }
    }
}
