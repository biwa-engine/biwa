use std::collections::{HashMap, HashSet, hash_map::Entry};

pub(crate) mod context;
mod lambda;

use biwac_ast::{BinOperator, UnOperator};
use biwac_base::InternedIdent;
use biwac_hir::{
    AssocValDefKind, BlockExpr, BlockStmt, Call, CallTarget, DefinedTy, DynTy, Expr, ExprId,
    ExprVal, FnBody, FnSignature, FnTy, Hir, Ident, InferTy, Literal, MemberAccess, MethodTarget,
    Pattern, PatternFields, Primary, ProjTy, ResolvedVariant, Stmt, StructLiteral, TraitCond, Ty,
    TyDefKind, TyKind, TyVar, ValDefKind, VarArgsPass, VarIdKind, VariantCtor, VariantCtorFields,
    Visibility,
};
use biwac_lang_item::LangItem;
use biwac_span::{GenDefId, LocalGenDefId, Span, TraitAssocDefId, TyDefId, VarId};
use biwac_trait_solver::cond_matches;

use crate::{
    TyCtx, TyError, TyErrorReport, TyResult,
    inferrer::context::{FnTyCtx, OperatorKind, TyInfo},
};

#[derive(Debug, Default)]
struct CallCtx {
    gen_assigns: HashMap<LocalGenDefId, Ty>,
}

#[derive(Debug, Default)]
struct DefinedTyCtx {
    gen_assigns: HashMap<GenDefId, Ty>,
}

/// 演算子が受け付ける型か。受け付けなければその演算子の型エラー。
///
/// - `+ - * /`: `Int` / `Uint` / `Float`
/// - `%`: `Int` / `Uint` (`Float` の剰余は無い。wasm にも命令が無い)
/// - 単項 `-`: `Int` / `Float` (Rust と同じく `Uint` には使えない)
/// - `< > <= >=`: `Int` / `Uint` / `Float`
/// - `== !=`: `Int` / `Uint` / `Float` / `Bool`。関数型の値は比べられない
///   (`docs/function-as-the-first-class-type.md` の決定事項)
/// - `& | ^ << >>`: `Int` / `Uint` (シフトは左辺・右辺それぞれをこれで見る)
/// - `! && ||`: `Bool`
/// - `as` の変換元: `Int` / `Uint` / `Float`
fn operator_accepts(op: OperatorKind, ty: Ty, expr: &Expr) -> TyResult<()> {
    use BinOperator as B;
    let is_int = matches!(ty.kind, TyKind::Int | TyKind::Uint);
    let is_num = is_int || ty.kind == TyKind::Float;
    let accepted = match op {
        OperatorKind::Binary(B::Eq | B::Ne) => is_num || ty.kind == TyKind::Bool,
        OperatorKind::Binary(B::Add | B::Sub | B::Mul | B::Div) => is_num,
        OperatorKind::Binary(B::Lt | B::Gt | B::Le | B::Ge) => is_num,
        OperatorKind::Binary(B::Mod) => is_int,
        OperatorKind::Binary(B::BitAnd | B::BitOr | B::BitXor | B::Shl | B::Shr) => is_int,
        OperatorKind::Binary(B::And | B::Or) => ty.kind == TyKind::Bool,
        OperatorKind::Binary(B::SceneChain) => {
            unreachable!("compiler bug: `-->` must be rewritten to `scene_chain` by biwac_scene")
        }
        OperatorKind::Unary(UnOperator::Neg) => matches!(ty.kind, TyKind::Int | TyKind::Float),
        OperatorKind::Unary(UnOperator::Not) => ty.kind == TyKind::Bool,
        OperatorKind::CastFrom => is_num,
    };
    if accepted {
        return Ok(());
    }
    Err(match op {
        OperatorKind::Binary(op) => TyError::InvalidBinaryOperationForType {
            ty: Box::new(ty),
            op,
            expr: Box::new(expr.clone()),
        },
        OperatorKind::Unary(op) => TyError::InvalidUnaryOperationForType {
            ty: Box::new(ty),
            op,
            expr: Box::new(expr.clone()),
        },
        OperatorKind::CastFrom => {
            let ExprVal::Cast(c) = &expr.expr else {
                unreachable!("compiler bug: a cast check is not on a cast expression")
            };
            TyError::InvalidCast {
                from: Box::new(ty),
                to: Box::new(c.ty.clone()),
                expr: Box::new((*c.expr).clone()),
            }
        }
    })
}

/// 静的な呼び出しの単一化で、第 1 引数に混ぜるもの ([`FnTyCtx::infer_static_call`])。
enum StaticPrefix {
    None,
    /// 呼び出し位置に書かれた型 (`CharacterBiwa::new(..)` の `CharacterBiwa`)。
    CallSiteSelfTy(Ty),
    /// メソッドの受け手の型。
    Receiver(Ty),
}

/// 呼び出しの分類を書く。1 つの呼び出しは 1 度しか推論しない。
fn set_call_target(call: &Call, target: CallTarget) {
    call.target
        .set(target)
        .expect("compiler bug: a call is inferred twice");
}

impl<'tctx, 'a> FnTyCtx<'tctx, 'a> {
    fn apply(&mut self, t: TyKind) -> TyKind {
        match t {
            TyKind::Infer(i) => match i {
                InferTy::Var(v) => {
                    if let Some(t2) = self.substitutions.get(&v) {
                        self.apply(t2.kind.clone())
                    } else {
                        TyKind::Infer(i)
                    }
                }
                InferTy::Unknown => self.fresh(),
            },
            TyKind::Fn(f) => TyKind::Fn(FnTy {
                args: f
                    .args
                    .into_iter()
                    .map(|a| Ty::new(self.apply(a.kind), a.span))
                    .collect(),
                rty: Box::new(Ty::new(self.apply(f.rty.kind), f.rty.span)),
                genargs: f.genargs,
                variadic: f.variadic,
            }),
            // 基が具体の型になっていれば、その型の trait impl の関連型に正規化する。
            TyKind::Proj(p) => {
                let p = ProjTy {
                    base: self.apply_ty(p.base),
                    trait_def_id: p.trait_def_id,
                    trait_genargs: p
                        .trait_genargs
                        .into_iter()
                        .map(|t| self.apply_ty(t))
                        .collect(),
                    assoc_index: p.assoc_index,
                };
                match self.lookup_assoc_ty(&p) {
                    Some(t) => self.apply(t.kind),
                    None => TyKind::Proj(Box::new(p)),
                }
            }
            TyKind::Dyn(d) => TyKind::Dyn(DynTy {
                trait_def_id: d.trait_def_id,
                genargs: d.genargs.into_iter().map(|g| self.apply_ty(g)).collect(),
            }),
            _ => t,
        }
    }

    /// 関連型の射影 `<base as Trait>::X` を、基の型の trait impl の `type X = ..` から引く。
    ///
    /// 基が具体の型 (定義型・プリミティブ) のときだけ引ける。impl の対象の型と trait の型引数を
    /// 突き合わせて impl ブロックのジェネリック引数を束縛し、定義の型に当てはめて返す。
    fn lookup_assoc_ty(&self, p: &ProjTy) -> Option<Ty> {
        let base = self.resolve_ty(&p.base);
        base.kind.def_id()?;
        let trait_genargs: Vec<Ty> = p.trait_genargs.iter().map(|t| self.resolve_ty(t)).collect();
        let base_genargs: &[Ty] = match &base.kind {
            TyKind::Defined(dt) => &dt.genargs,
            _ => &[],
        };
        let env = self.tctx.trait_env(self.module, HashMap::new());
        for imp in env.trait_impls_of_kind(&base.kind) {
            if imp.trait_def_id != p.trait_def_id
                || imp.ty_genargs.len() != base_genargs.len()
                || imp.trait_genargs.len() != trait_genargs.len()
            {
                continue;
            }
            let mut bound: HashMap<LocalGenDefId, TyKind> = HashMap::new();
            let matched = imp
                .ty_genargs
                .iter()
                .zip(base_genargs)
                .chain(imp.trait_genargs.iter().zip(&trait_genargs))
                .all(|(pat, actual)| match_impl_pattern(&pat.kind, &actual.kind, &mut bound));
            if !matched {
                continue;
            }
            let def = imp.assoc_tys.get(&p.assoc_index)?.clone();
            return Some(Ty::new(
                def.embody_by_loc_gen_ty_id(&bound).kind,
                p.base.span.clone(),
            ));
        }
        None
    }

    fn apply_ty(&mut self, t: Ty) -> Ty {
        Ty::new(self.apply(t.kind), t.span)
    }

    /// 推論が終わった後に、記録した型から型変数を取り除く。
    ///
    /// 推論の途中で使う [`Self::apply`] と違い、
    /// 定義型のジェネリック引数の中まで潜る。
    /// また、記録を書き換えるだけなので型変数を新しく作らない。
    ///
    /// 型は式を推論した時点で記録されるが、その時点ではまだ確定していないことがある。
    ///
    /// ```biwa
    /// let aa = Pair::new(x, pair.y()).add();
    ///                       ^^^^^^^^ ここの型が決まるのは Pair::new の単一化の後
    /// ```
    fn resolve_ty(&self, t: &Ty) -> Ty {
        let kind = match &t.kind {
            TyKind::Infer(InferTy::Var(v)) => match self.substitutions.get(v) {
                Some(t2) => return Ty::new(self.resolve_ty(t2).kind, t.span.clone()),
                None => t.kind.clone(),
            },
            TyKind::Defined(dt) => TyKind::Defined(DefinedTy {
                def_id: dt.def_id,
                genargs: dt.genargs.iter().map(|g| self.resolve_ty(g)).collect(),
            }),
            TyKind::Fn(fty) => TyKind::Fn(FnTy {
                args: fty.args.iter().map(|a| self.resolve_ty(a)).collect(),
                rty: Box::new(self.resolve_ty(&fty.rty)),
                genargs: fty.genargs.clone(),
                variadic: fty.variadic,
            }),
            TyKind::Proj(p) => {
                let p = ProjTy {
                    base: self.resolve_ty(&p.base),
                    trait_def_id: p.trait_def_id,
                    trait_genargs: p.trait_genargs.iter().map(|t| self.resolve_ty(t)).collect(),
                    assoc_index: p.assoc_index,
                };
                match self.lookup_assoc_ty(&p) {
                    Some(t2) => return Ty::new(self.resolve_ty(&t2).kind, t.span.clone()),
                    None => TyKind::Proj(Box::new(p)),
                }
            }
            TyKind::Dyn(d) => TyKind::Dyn(DynTy {
                trait_def_id: d.trait_def_id,
                genargs: d.genargs.iter().map(|g| self.resolve_ty(g)).collect(),
            }),
            _ => t.kind.clone(),
        };
        Ty::new(kind, t.span.clone())
    }

    // TODO:
    //  型の位置を
    //  ExprTy {
    //      ty: Ty,
    //      span: Span,
    //  }
    //  などとして渡すべき
    fn unify(&mut self, t1: Ty, t2: Ty) -> TyResult<TyKind> {
        let t1 = self.apply_ty(t1);
        let t2 = self.apply_ty(t2);

        // FIXME: inefficient clone to return Err
        match (t1.clone().kind, t2.clone().kind) {
            (TyKind::Infer(i), tk) | (tk, TyKind::Infer(i)) => {
                let tk = self.apply(tk);
                let v = self.ty_var_of_infer_ty(i); // 型変数を取得(なければ新規割り当て)
                let ty = Ty::new(tk.clone(), t1.span.clone());
                if tk == TyKind::Infer(InferTy::Var(v)) {
                    Ok(tk)
                } else if occurs(&v, &tk) {
                    Err(TyError::OccursCheckFailed {
                        tv: Box::new(v),
                        ty: Box::new(ty),
                    })
                } else {
                    // 整数リテラルの型変数は `Int` / `Uint` にしか解けない。
                    if self.int_vars.contains(&v) {
                        match &tk {
                            TyKind::Int | TyKind::Uint => {}
                            // 型変数どうしなら、行き先も整数に限られる。
                            TyKind::Infer(InferTy::Var(w)) => {
                                self.int_vars.insert(*w);
                            }
                            _ => return Err(int_var_conflict(t1, t2)),
                        }
                    }
                    self.substitutions.insert(v, ty.clone());

                    Ok(tk)
                }
            }
            //  NOTE: FnTy について
            //  unify() では
            //  ```
            //  let f: (Int, Int -> Int) = (x, y) -> { x + y };
            //  ```
            //  など、単に型が等しい必要がある箇所について検査する
            (TyKind::Fn(fty1), TyKind::Fn(fty2)) => {
                if fty1.args.len() != fty2.args.len() {
                    Err(TyError::FnArgLenMismatched(fty1, fty2))
                } else if fty1.variadic != fty2.variadic {
                    // `fn(T...)` と `fn(VarArgs[T])` は別の型。
                    Err(TyError::FnVariadicMismatched(fty1, fty2))
                } else if fty1.genargs.len() != fty2.genargs.len() {
                    Err(TyError::FnGenArgLenMismatched(fty1, fty2))
                } else {
                    let args = fty1
                        .args
                        .into_iter()
                        .zip(fty2.args)
                        .map(|(a1, a2)| {
                            let a1_span = a1.span.clone();
                            Ok(Ty::new(self.unify(a1, a2)?, a1_span))
                        })
                        .collect::<TyResult<_>>()?;

                    let rty_span = fty1.rty.span.clone();
                    let rty = Ty::new(self.unify(*fty1.rty, *fty2.rty)?, rty_span);

                    Ok(TyKind::Fn(FnTy {
                        args,
                        rty: Box::new(rty),
                        genargs: fty2.genargs,
                        // genargs は caller の値をそのまま使用する
                        variadic: fty2.variadic,
                    }))
                }
            }
            (TyKind::Defined(defined_ty1), TyKind::Defined(defined_ty2)) => {
                if defined_ty1.def_id == defined_ty2.def_id {
                    if defined_ty1.genargs.len() == defined_ty2.genargs.len() {
                        let genargs = defined_ty1
                            .genargs
                            .into_iter()
                            .zip(defined_ty2.genargs)
                            .map(|(g1, g2)| {
                                let g1_span = g1.span.clone();
                                Ok(Ty::new(self.unify(g1, g2)?, g1_span))
                            })
                            .collect::<TyResult<_>>()?;

                        Ok(TyKind::Defined(DefinedTy {
                            def_id: defined_ty1.def_id,
                            genargs,
                        }))
                    } else {
                        // それぞれ定義と検査済みであるため等しいはず
                        panic!("compiler bug: generic argument length mismatched")
                    }
                } else {
                    Err(TyError::TypeConfliced {
                        t1: Box::new(t1),
                        t2: Box::new(t2),
                    })
                }
            }
            // 同じ trait の `dyn` どうしなら、trait の型引数を突き合わせる。
            (TyKind::Dyn(d1), TyKind::Dyn(d2))
                if d1.trait_def_id == d2.trait_def_id && d1.genargs.len() == d2.genargs.len() =>
            {
                let genargs = d1
                    .genargs
                    .into_iter()
                    .zip(d2.genargs)
                    .map(|(a, b)| {
                        let span = a.span.clone();
                        Ok(Ty::new(self.unify(a, b)?, span))
                    })
                    .collect::<TyResult<_>>()?;
                Ok(TyKind::Dyn(DynTy {
                    trait_def_id: d1.trait_def_id,
                    genargs,
                }))
            }
            // 正規化しても残った射影 (`apply_ty` が済んでいる)。
            // 同じ射影どうしなら基と trait の型引数を突き合わせる。
            (TyKind::Proj(p1), TyKind::Proj(p2))
                if p1.trait_def_id == p2.trait_def_id && p1.assoc_index == p2.assoc_index =>
            {
                let base = Ty::new(
                    self.unify(p1.base.clone(), p2.base.clone())?,
                    p1.base.span.clone(),
                );
                let trait_genargs = p1
                    .trait_genargs
                    .iter()
                    .zip(&p2.trait_genargs)
                    .map(|(a, b)| Ok(Ty::new(self.unify(a.clone(), b.clone())?, a.span.clone())))
                    .collect::<TyResult<_>>()?;
                Ok(TyKind::Proj(Box::new(ProjTy {
                    base,
                    trait_def_id: p1.trait_def_id,
                    trait_genargs,
                    assoc_index: p1.assoc_index,
                })))
            }
            // 基がまだ型変数なので、何の型か決まらない。基が決まってから突き合わせる。
            (TyKind::Proj(p), other) | (other, TyKind::Proj(p)) if contains_infer(&p.base.kind) => {
                let proj = Ty::new(TyKind::Proj(p), t1.span.clone());
                self.deferred_projections
                    .push((proj, Ty::new(other.clone(), t2.span.clone())));
                Ok(other)
            }
            (TyKind::Gen(_), _) | (_, TyKind::Gen(_)) => {
                // Ty::Gen(GenDefId) は型定義しにしか現れない
                panic!("compiler bug: unresolved generic type found")
            }
            (x, y) => {
                if x == y {
                    Ok(x)
                } else {
                    Err(TyError::TypeConfliced {
                        t1: Box::new(t1),
                        t2: Box::new(t2),
                    })
                }
            }
        }
    }

    /// 基がまだ型変数だった射影との等式を、基が決まった後で突き合わせる。
    ///
    /// 1 つ解けると別の射影の基が決まることがあるので、進まなくなるまで繰り返す。
    /// 最後まで基が決まらなかったものは、型が決まらない (型注釈を求める)。
    fn solve_deferred_projections(&mut self) -> TyResult<()> {
        loop {
            let pending = std::mem::take(&mut self.deferred_projections);
            if pending.is_empty() {
                return Ok(());
            }
            let before = pending.len();
            let mut progressed = false;
            for (proj, other) in pending {
                let proj_now = self.apply_ty(proj.clone());
                match &proj_now.kind {
                    TyKind::Proj(p) if contains_infer(&self.resolve_ty(&p.base).kind) => {
                        self.deferred_projections.push((proj, other));
                    }
                    _ => {
                        progressed = true;
                        self.unify(proj_now, other)?;
                    }
                }
            }
            if !progressed && self.deferred_projections.len() == before {
                let (proj, _) = self.deferred_projections.remove(0);
                return Err(TyError::TypeNotInferable { ty: Box::new(proj) });
            }
        }
    }

    /// 呼び出し位置で確定したジェネリック型への割り当てを記録する。
    ///
    /// 単相化するターゲットが必要とする情報で、
    /// 単一化が終わると [`CallCtx`] ごと捨てられてしまうのでここで拾っておく。
    ///
    /// 載るのは
    ///
    ///  - 引数とレシーバの単一化で確定したもの
    ///  - 戻り値にしか現れず、この時点では型変数のままのもの
    ///    (推論の最後に `resolve_ty` が解く)
    ///
    /// の両方である。
    /// trait が宣言した項目への呼び出しを型付けする。
    ///
    /// 普通の呼び出しと違い、具体化したシグニチャには
    /// **呼び出し元自身のジェネリック引数**が混ざっている
    /// (`Self` を `T` に置き換えたため)。
    /// それを呼び先のものと取り違えると、
    ///
    /// - 呼び出し元の `T` が型変数に化けて戻り値が解けなくなる
    /// - `.biwamir` に「呼び先が宣言していないジェネリック引数」が書かれる
    ///
    /// ので、恒等の割り当てを先に置いて固定し、
    /// 記録するのも呼び先が宣言したぶんだけに絞る。
    fn infer_trait_assoc_call(
        &mut self,
        callee_sign: &FnSignature,
        mut args: Vec<Ty>,
        receiver: Option<Ty>,
        expr_id: Option<ExprId>,
        span: Span,
    ) -> TyResult<Ty> {
        let own: HashSet<LocalGenDefId> = callee_sign.genargs.iter().map(|g| g.def_id).collect();

        // メソッドならシグニチャの第一引数が `self` なので、受け手を先頭に置けば揃う。
        let callee_args: Vec<Ty> = callee_sign.args.iter().map(|a| a.ty.clone()).collect();
        if let Some(recv) = receiver
            && callee_sign.has_self
        {
            args.insert(0, recv);
        }

        // 呼び出し元のジェネリック引数を固定する。
        let mut cctx = CallCtx::default();
        let mut outer = HashSet::new();
        for a in &callee_args {
            collect_loc_gens(a, &mut outer);
        }
        collect_loc_gens(&callee_sign.rty, &mut outer);
        for lgid in outer.difference(&own) {
            cctx.gen_assigns
                .insert(*lgid, Ty::new(TyKind::LocGen(*lgid), span.clone()));
        }

        let callee_ty = Ty::new(
            TyKind::Fn(FnTy {
                args: callee_args,
                rty: Box::new(callee_sign.rty.clone()),
                genargs: own.iter().copied().collect(),
                variadic: callee_sign.variadic,
            }),
            callee_sign.span.clone(),
        );

        let rty = self.fresh();
        let unified_ty = self.call_unify(
            callee_ty,
            Ty::new(
                TyKind::Fn(FnTy {
                    args,
                    rty: Box::new(Ty::new(rty, span.clone())),
                    genargs: vec![],
                    variadic: callee_sign.variadic,
                }),
                span.clone(),
            ),
            &mut cctx,
        )?;

        let TyKind::Fn(unified_fty) = unified_ty else {
            panic!("compiler bug: 2 Ty::Fn unification must be Ty::Fn")
        };

        let mut subst = cctx.gen_assigns.clone();
        let rty = self.fresh_loc_gen_ty(*unified_fty.rty, &own, &mut subst);

        subst.retain(|lgid, _| own.contains(lgid));
        self.record_call_genargs(expr_id, subst);

        Ok(rty)
    }

    /// trait が宣言した項目のシグニチャを、この呼び出し位置の型で具体化する。
    ///
    /// 宣言の中の `Self` は trait の `self_gen`、
    /// trait のジェネリック引数は `trait_genargs` ([`Self::trait_call_genargs`]) で置き換える。
    fn trait_item_signature(
        &mut self,
        assoc: TraitAssocDefId,
        self_ty: &Ty,
        trait_genargs: &[Ty],
    ) -> TyResult<FnSignature> {
        let (trait_def, item) = self
            .tctx
            .get_trait_item(&assoc)
            .ok_or(TyError::InsufficientContext)?;

        let mut assigns: HashMap<GenDefId, TyKind> = HashMap::new();
        assigns.insert(trait_def.self_gen, self_ty.kind.clone());
        for (gid, ty) in trait_def.genargs.iter().zip(trait_genargs) {
            assigns.insert(*gid, ty.kind.clone());
        }

        let sig = &item.signature;
        Ok(FnSignature {
            args: sig
                .args
                .iter()
                .map(|a| biwac_hir::FnArgDecl {
                    id: a.id.clone(),
                    ty: a.ty.clone().embody_by_gen_ty_id(&assigns),
                    var_id: a.var_id,
                })
                .collect(),
            has_self: sig.has_self,
            variadic: sig.variadic,
            impl_self_ty: sig
                .impl_self_ty
                .clone()
                .map(|t| t.embody_by_gen_ty_id(&assigns)),
            rty: sig.rty.clone().embody_by_gen_ty_id(&assigns),
            genargs: sig.genargs.clone(),
            impl_genargs: Vec::new(),
            span: sig.span.clone(),
        })
    }

    /// trait の項目が `self` を取るか。
    fn trait_item_has_self(&self, assoc: TraitAssocDefId) -> TyResult<bool> {
        let (_, item) = self
            .tctx
            .get_trait_item(&assoc)
            .ok_or(TyError::InsufficientContext)?;
        Ok(item.signature.has_self)
    }

    /// trait 越しの呼び出しの、trait のジェネリック引数 (`Into[A]` の `[A]`) を決めて記録する。
    ///
    /// - 受け手がジェネリック引数 → その項目を提供している制限に書かれた引数。
    /// - 受け手が具体の型 → 新しい型変数。同じ trait の impl が trait の引数違いで複数あり、
    ///   どれを呼ぶかがまだ決まっていない場合である (`let a: A = w.into()`)。
    ///   制限 `受け手: Trait[型変数..]` を宿題として積むので、推論の最後に
    ///   その組み合わせの impl が実在するかが検査される。
    ///
    /// 記録した引数は MIR の `Callee::TraitAssoc` に載り、単相化が impl を選ぶのに使う。
    fn trait_call_genargs(
        &mut self,
        assoc: TraitAssocDefId,
        self_ty: &Ty,
        expr_id: Option<ExprId>,
        span: &Span,
    ) -> TyResult<Vec<Ty>> {
        let genargs = match self.cond_for_assoc(self_ty, assoc) {
            Some(cond) => cond.genargs,
            None => {
                let owner = self
                    .tctx
                    .trait_assoc_owner(&assoc)
                    .ok_or(TyError::InsufficientContext)?;
                let arity = self
                    .tctx
                    .get_trait_def(&owner.trait_def_id)
                    .ok_or(TyError::InsufficientContext)?
                    .genargs
                    .len();
                let genargs: Vec<Ty> = (0..arity)
                    .map(|_| Ty::new(self.fresh(), span.clone()))
                    .collect();
                if !matches!(self_ty.kind, TyKind::LocGen(_) | TyKind::Gen(_)) {
                    self.obligations.push(context::Obligation {
                        ty: self_ty.clone(),
                        cond: TraitCond {
                            def_id: owner.trait_def_id,
                            genargs: genargs.clone(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                    });
                }
                genargs
            }
        };
        if let Some(expr_id) = expr_id {
            self.call_trait_genargs.insert(expr_id, genargs.clone());
        }
        Ok(genargs)
    }

    /// その関連アイテムを提供している制限を、レシーバの型から引く。
    fn cond_for_assoc(&self, self_ty: &Ty, assoc: TraitAssocDefId) -> Option<TraitCond> {
        // trait object の項目は、その trait (と型引数) から引く。
        if let TyKind::Dyn(d) = &self_ty.kind {
            let owns = self
                .tctx
                .get_trait_def(&d.trait_def_id)
                .is_some_and(|t| t.items.iter().any(|i| i.def_id == assoc));
            return owns.then(|| TraitCond {
                def_id: d.trait_def_id,
                genargs: d.genargs.clone(),
                span: self_ty.span.clone(),
            });
        }
        let proj_bounds;
        let bounds = match &self_ty.kind {
            TyKind::LocGen(lgid) => self.genarg_bounds.get(lgid)?,
            // 射影のまま残る関連型は、関連型の宣言の制限から引く。
            TyKind::Proj(p) => {
                proj_bounds = self.tctx.bounds_of_proj(p);
                &proj_bounds
            }
            _ => return None,
        };

        bounds
            .iter()
            .find(|cond| {
                self.tctx
                    .get_trait_def(&cond.def_id)
                    .is_some_and(|t| t.items.iter().any(|i| i.def_id == assoc))
            })
            .cloned()
    }

    /// 呼び先のジェネリック引数に付いた制限を宿題として積む。
    ///
    /// この時点では割り当てがまだ型変数のことがあるので、ここでは解かない。
    /// 解くのは本体を推論し終えてからである
    /// (`let v = Vec::new(); v.push(x);` のように、
    ///  あとの文で初めて決まる型引数がある)。
    /// 積んでおいた制限の宿題を解く。
    ///
    /// 割り当てられた型で場合分けする。
    ///
    /// - 具体の型 → その型に trait が実装されているかを見る
    /// - 呼び出し元自身のジェネリック引数 → 同じ制限が付いているかを見る
    /// - まだ型変数 → 決まらなかったということなので、文脈が足りない
    /// 演算子が受け付ける型か検査する。
    ///
    /// 型がまだ型変数なら、後で決まる型を検査できるよう宿題に積む
    /// ([`Self::check_deferred_operators`])。これが無いと、
    /// 比較の時点では型変数で、後から関数型に決まった値の `==` がすり抜ける。
    ///
    /// NOTE: trait による演算子オーバーロードが可能になればこの検査は要らない
    /// 最後まで決まらなかった整数リテラルの型を `Int` にする (Rust の `{integer}` の既定と同じ)。
    ///
    /// 制限の宿題や演算子の検査より前に呼ぶ。そこでは具体的な型が要る。
    fn default_int_vars(&mut self) {
        let mut vars: Vec<TyVar> = self.int_vars.iter().copied().collect();
        // 決定的にするため番号順に見る。
        vars.sort_by_key(|v| v.value());
        for v in vars {
            if let TyKind::Infer(InferTy::Var(w)) = self.apply(TyKind::Infer(InferTy::Var(v))) {
                self.substitutions
                    .insert(w, Ty::new(TyKind::Int, Span::dummy()));
            }
        }
    }

    /// 型変数が整数リテラルのもの (`Int` か `Uint` に決まる) なら、ここで `Int` に決める。
    ///
    /// メソッドの呼び出しのように、その場で型が決まっていないと先へ進めないところで使う。
    pub(super) fn settle_int_var(&mut self, ty: Ty) -> Ty {
        let ty = self.apply_ty(ty);
        if let TyKind::Infer(InferTy::Var(v)) = ty.kind
            && self.int_vars.contains(&v)
        {
            self.substitutions
                .insert(v, Ty::new(TyKind::Int, Span::dummy()));
            return Ty::new(TyKind::Int, ty.span);
        }
        ty
    }

    /// 複合代入の演算子の型エラーで下線を引くための式。右辺の式の番号を借りる。
    fn assign_as_expr(&self, ass: &biwac_hir::AssignStmt) -> Expr {
        Expr {
            expr: ExprVal::Primary(ass.dst.clone()),
            id: ass.src.id,
        }
    }

    fn check_operator_ty(&mut self, op: OperatorKind, ty: Ty, expr: &Expr) -> TyResult<()> {
        let ty = self.apply_ty(ty);
        if let TyKind::Infer(_) = ty.kind {
            self.deferred_operators.push(context::DeferredOperator {
                ty,
                op,
                expr: expr.clone(),
            });
            return Ok(());
        }
        operator_accepts(op, ty, expr)
    }

    /// 積んでおいた演算子の型の検査を、解けた型でやり直す。
    ///
    /// それでも型変数のままなら、型がどこからも決まらなかったということで、
    /// 後の `TypeNotInferable` の検査が報告する。
    fn check_deferred_operators(&mut self) -> TyResult<()> {
        let deferred = std::mem::take(&mut self.deferred_operators);
        for d in deferred {
            let ty = self.resolve_ty(&d.ty);
            if let TyKind::Infer(_) = ty.kind {
                continue;
            }
            operator_accepts(d.op, ty, &d.expr)?;
        }
        Ok(())
    }

    fn solve_obligations(&mut self) -> TyResult<()> {
        let obligations = std::mem::take(&mut self.obligations);

        for ob in obligations {
            let ty = self.resolve_ty(&ob.ty);
            if let TyKind::Infer(_) = ty.kind {
                return Err(TyError::InsufficientContext);
            }
            let cond = TraitCond {
                def_id: ob.cond.def_id,
                genargs: ob.cond.genargs.iter().map(|t| self.resolve_ty(t)).collect(),
                span: ob.cond.span.clone(),
            };
            if !self.satisfies(&ty.kind, &cond, 0) {
                if let TyKind::Dyn(d) = &ty.kind
                    && d.trait_def_id == cond.def_id
                {
                    return Err(TyError::DynTraitNotSatisfied {
                        ty: Box::new(ty),
                        span: ob.span.clone(),
                    });
                }
                return Err(TyError::TraitBoundNotSatisfied {
                    ty: Box::new(ty),
                    trait_def_id: ob.cond.def_id,
                    span: ob.span.clone(),
                });
            }
        }

        Ok(())
    }

    /// `kind` が制限 `cond` を満たすか。
    ///
    /// - 呼び出し元自身のジェネリック引数 → 同じ制限が付いているか
    /// - 具体の型 → その trait の impl のうち、対象の型引数と trait の型引数が当てはまり、
    ///   impl 自身の制限 (`impl[T: Eq] Vec[T]: Eq` の `T: Eq`) も満たすものがあるか
    /// - まだ型変数 → ここでは判断しない (満たすとみなす。決まらなければ別の検査が報告する)
    fn satisfies(&self, kind: &TyKind, cond: &TraitCond, depth: usize) -> bool {
        // 制限の連鎖が深すぎるときは打ち切って満たすとみなす (単相化が最後に検査する)。
        const MAX_DEPTH: usize = 32;
        if depth > MAX_DEPTH {
            return true;
        }
        match kind {
            TyKind::LocGen(lgid) => self
                .genarg_bounds
                .get(lgid)
                .is_some_and(|bs| bs.iter().any(|b| cond_matches(b, cond))),
            // 射影のまま残る関連型 (基がジェネリック引数) は、関連型の宣言の制限を満たす。
            TyKind::Proj(p) => self
                .tctx
                .bounds_of_proj(p)
                .iter()
                .any(|b| cond_matches(b, cond)),
            TyKind::Infer(_) => true,
            // `dyn Trait` は `Trait` を満たす。ただし trait の全項目が dyn の上で呼べるときだけ
            // (呼べない項目には実装が無い)。
            TyKind::Dyn(d) => {
                d.trait_def_id == cond.def_id
                    && d.genargs.len() == cond.genargs.len()
                    && d.genargs
                        .iter()
                        .zip(&cond.genargs)
                        .all(|(a, b)| a.kind.is_duplicated_for_impl_genarg(&b.kind))
                    && self
                        .tctx
                        .get_trait_def(&d.trait_def_id)
                        .is_some_and(|t| t.is_fully_dispatchable())
            }
            _ => {
                let env = self.tctx.trait_env(self.module, self.genarg_bounds.clone());
                let ty_genargs: &[Ty] = match kind {
                    TyKind::Defined(dt) => &dt.genargs,
                    _ => &[],
                };
                env.trait_impls_of_kind(kind).into_iter().any(|imp| {
                    if imp.trait_def_id != cond.def_id {
                        return false;
                    }
                    // impl の型引数 (`impl[T] Vec[T]` の `T`) に、いま見ている型の何が当たるか。
                    let params: HashSet<LocalGenDefId> =
                        imp.impl_block_genargs.values().map(|(id, _)| *id).collect();
                    let mut bound: HashMap<LocalGenDefId, TyKind> = HashMap::new();
                    if imp.ty_genargs.len() != ty_genargs.len()
                        || !imp
                            .ty_genargs
                            .iter()
                            .zip(ty_genargs)
                            .all(|(p, a)| bind_impl_genargs(&p.kind, &a.kind, &params, &mut bound))
                    {
                        return false;
                    }
                    // trait の型引数 (`Into[Content]` と `Into[Float]` は別の制限)。
                    if imp.trait_genargs.len() != cond.genargs.len()
                        || !imp.trait_genargs.iter().zip(&cond.genargs).all(|(p, a)| {
                            p.clone()
                                .embody_by_loc_gen_ty_id(&bound)
                                .kind
                                .is_duplicated_for_impl_genarg(&a.kind)
                        })
                    {
                        return false;
                    }
                    // impl 自身の制限。
                    imp.impl_genargs.iter().all(|g| {
                        let Some(arg) = bound.get(&g.def_id) else {
                            return true;
                        };
                        g.bounds.iter().all(|b| {
                            let b = TraitCond {
                                def_id: b.def_id,
                                genargs: b
                                    .genargs
                                    .iter()
                                    .map(|t| t.clone().embody_by_loc_gen_ty_id(&bound))
                                    .collect(),
                                span: b.span.clone(),
                            };
                            self.satisfies(arg, &b, depth + 1)
                        })
                    })
                })
            }
        }
    }

    fn record_obligations(
        &mut self,
        callee_sign: &FnSignature,
        assigns: &HashMap<LocalGenDefId, Ty>,
        span: Span,
    ) {
        for g in callee_sign.all_genargs() {
            if g.bounds.is_empty() {
                continue;
            }
            let Some(ty) = assigns.get(&g.def_id) else {
                continue;
            };
            // 制限のジェネリック引数 (`C: Into[T]` の `T`) も、呼び先の引数をこの呼び出しの型に置き換えておく。
            let kinds: HashMap<LocalGenDefId, TyKind> =
                assigns.iter().map(|(k, v)| (*k, v.kind.clone())).collect();
            for cond in &g.bounds {
                let cond = TraitCond {
                    def_id: cond.def_id,
                    genargs: cond
                        .genargs
                        .iter()
                        .map(|t| t.clone().embody_by_loc_gen_ty_id(&kinds))
                        .collect(),
                    span: cond.span.clone(),
                };
                self.obligations.push(context::Obligation {
                    ty: ty.clone(),
                    cond,
                    span: span.clone(),
                });
            }
        }
    }

    fn record_call_genargs(
        &mut self,
        expr_id: Option<ExprId>,
        assigns: HashMap<LocalGenDefId, Ty>,
    ) {
        let Some(expr_id) = expr_id else {
            return;
        };
        if assigns.is_empty() {
            return;
        }

        let mut assigns: Vec<(LocalGenDefId, Ty)> = assigns
            .into_iter()
            .map(|(lgid, ty)| (lgid, self.apply_ty(ty)))
            .collect();
        // 走査順を固定する。ビルドの決定論のため。
        assigns.sort_by_key(|(lgid, _)| lgid.value());

        self.call_genargs.insert(expr_id, assigns);
    }

    // callee の型を具体化する
    //
    // まだ割り当ての無い callee 側の LocGen には、ここで型変数を割り当てる。
    // callee_ty をそのまま返すと、呼び出し先で宣言されたジェネリック型が
    // 呼び出し側の代入表に流れ込む。
    // 代入表は関数本体を通して生き続けるので、たとえば
    //
    //   let v = Vec::new();  // v: Vec[?1]
    //   v.push(a);           // ?1 := T@push が代入表に残る
    //   v.push(b);           // T@push と Image がぶつかる
    //
    // のように、以降その変数の型が二度と具体化されなくなる。
    // 型変数にしておけば、この呼び出しの中で `Image` に解かれ、
    // 呼び出し側にも `Vec[Image]` として伝わる。
    fn call_embody(&mut self, callee_ty: TyKind, ctx: &mut CallCtx) -> TyKind {
        match callee_ty {
            TyKind::LocGen(lgid) => {
                if let Some(ty) = ctx.gen_assigns.get(&lgid) {
                    ty.kind.clone()
                } else {
                    let assigned = Ty::new(self.fresh(), Span::dummy());
                    ctx.gen_assigns.insert(lgid, assigned.clone());
                    assigned.kind
                }
            }
            TyKind::Defined(defined_ty) => TyKind::Defined(DefinedTy {
                def_id: defined_ty.def_id,
                genargs: defined_ty
                    .genargs
                    .into_iter()
                    .map(|ty| Ty::new(self.call_embody(ty.kind, ctx), ty.span))
                    .collect(),
            }),
            TyKind::Fn(fty) => TyKind::Fn(FnTy {
                args: fty
                    .args
                    .into_iter()
                    .map(|ty| Ty::new(self.call_embody(ty.kind, ctx), ty.span))
                    .collect(),
                rty: Box::new(Ty::new(self.call_embody(fty.rty.kind, ctx), fty.rty.span)),
                genargs: fty.genargs,
                variadic: fty.variadic,
            }),
            // 基 (呼び先のジェネリック引数) を呼び出しの型に置き換え、決まっていれば正規化する。
            TyKind::Proj(p) => {
                let p = ProjTy {
                    base: Ty::new(self.call_embody(p.base.kind, ctx), p.base.span),
                    trait_def_id: p.trait_def_id,
                    trait_genargs: p
                        .trait_genargs
                        .into_iter()
                        .map(|t| Ty::new(self.call_embody(t.kind, ctx), t.span))
                        .collect(),
                    assoc_index: p.assoc_index,
                };
                self.apply(TyKind::Proj(Box::new(p)))
            }
            TyKind::Dyn(d) => TyKind::Dyn(DynTy {
                trait_def_id: d.trait_def_id,
                genargs: d
                    .genargs
                    .into_iter()
                    .map(|t| Ty::new(self.call_embody(t.kind, ctx), t.span))
                    .collect(),
            }),
            TyKind::Int
            | TyKind::Uint
            | TyKind::Float
            | TyKind::Bool
            | TyKind::Void
            | TyKind::Gen(_)
            | TyKind::Infer(_) => callee_ty,
        }
    }

    fn call_unify(&mut self, callee_ty: Ty, caller_ty: Ty, ctx: &mut CallCtx) -> TyResult<TyKind> {
        let callee_ty = self.apply_ty(callee_ty);
        let caller_ty = self.apply_ty(caller_ty);

        match (callee_ty.kind.clone(), caller_ty.kind.clone()) {
            (TyKind::Infer(i), tk) | (tk, TyKind::Infer(i)) => {
                let tk = self.apply(tk);
                let tk = self.call_embody(tk, ctx);
                let ty = Ty::new(tk.clone(), caller_ty.span.clone()); // caller 側のspanをとる
                let v = self.ty_var_of_infer_ty(i); // 型変数を取得(なければ新規割り当て)
                if tk == TyKind::Infer(InferTy::Var(v)) {
                    Ok(tk)
                } else if occurs(&v, &tk) {
                    Err(TyError::OccursCheckFailed {
                        tv: Box::new(v),
                        ty: Box::new(ty),
                    })
                } else {
                    self.substitutions.insert(v, ty.clone());

                    Ok(tk)
                }
            }
            // NOTE:
            // callee_fty.genargs は 関数定義側でのVec<LocalGenDefId>が記録されており、
            // caller_fty.genargs は 空(vec![]) であるものとする
            // また、caller に現れる LocalGenDefId は impl block やその関数で宣言された
            // ジェネリック型であり、
            // callee に現れる LocalGenDefId とは別であるので注意が必要
            (TyKind::Fn(callee_fty), TyKind::Fn(caller_fty)) => {
                if callee_fty.args.len() != caller_fty.args.len() {
                    Err(TyError::FnArgLenMismatched(callee_fty, caller_fty))
                } else if callee_fty.variadic != caller_fty.variadic {
                    Err(TyError::FnVariadicMismatched(callee_fty, caller_fty))
                } else {
                    // LocalGenDefId -> Ty の割り当てが計算できるため、
                    // それによりできるだけ具体の型を計算して返す
                    let args = callee_fty
                        .args
                        .into_iter()
                        .zip(caller_fty.args)
                        .map(|(a1, a2)| {
                            let a2_span = a2.span.clone();
                            Ok(Ty::new(self.call_unify(a1, a2, ctx)?, a2_span))
                        })
                        .collect::<TyResult<_>>()?;

                    let rty = Ty::new(
                        self.call_unify(*callee_fty.rty, *caller_fty.rty, ctx)?,
                        caller_ty.span,
                    );
                    // genargs に登場する LocalGenDefId が必ず引数または戻り値に現れるという前提のもと、
                    // この時点で gen_assigns にはすべての LocalGenDefId に対する Ty
                    // の割り当てが計算されている
                    //
                    // NOTE: FnTyに割り当てを記録しても良い

                    Ok(TyKind::Fn(FnTy {
                        args,
                        rty: Box::new(rty),
                        genargs: caller_fty.genargs,
                        // genargs は caller の値をそのまま使用する
                        variadic: caller_fty.variadic,
                    }))
                }
            }
            (TyKind::Defined(defined_ty1), TyKind::Defined(defined_ty2)) => {
                if defined_ty1.def_id == defined_ty2.def_id {
                    if defined_ty1.genargs.len() == defined_ty2.genargs.len() {
                        let genargs = defined_ty1
                            .genargs
                            .into_iter()
                            .zip(defined_ty2.genargs)
                            .map(|(g1, g2)| {
                                let g2_span = g2.span.clone();
                                Ok(Ty::new(self.call_unify(g1, g2, ctx)?, g2_span))
                            })
                            .collect::<TyResult<_>>()?;

                        Ok(TyKind::Defined(DefinedTy {
                            def_id: defined_ty1.def_id,
                            genargs,
                        }))
                    } else {
                        // それぞれ定義と検査済みであるため等しいはず
                        panic!("compiler bug: generic argument length mismatched")
                    }
                } else {
                    Err(TyError::TypeConfliced {
                        t1: Box::new(callee_ty),
                        t2: Box::new(caller_ty),
                    })
                }
            }
            (TyKind::Dyn(d1), TyKind::Dyn(d2))
                if d1.trait_def_id == d2.trait_def_id && d1.genargs.len() == d2.genargs.len() =>
            {
                let genargs = d1
                    .genargs
                    .into_iter()
                    .zip(d2.genargs)
                    .map(|(a, b)| {
                        let span = b.span.clone();
                        Ok(Ty::new(self.call_unify(a, b, ctx)?, span))
                    })
                    .collect::<TyResult<_>>()?;
                Ok(TyKind::Dyn(DynTy {
                    trait_def_id: d1.trait_def_id,
                    genargs,
                }))
            }
            (TyKind::LocGen(lgid), _) => match ctx.gen_assigns.entry(lgid) {
                Entry::Vacant(e) => {
                    e.insert(caller_ty.clone());

                    Ok(caller_ty.kind)
                }
                Entry::Occupied(mut e) => {
                    // 両方 caller 由来の型であるため、unify() でよい
                    let caller_ty_span = caller_ty.span.clone();
                    let ty = Ty::new(self.unify(e.get().clone(), caller_ty)?, caller_ty_span);
                    e.insert(ty.clone());

                    Ok(ty.kind)
                }
            },
            // 射影を含む側を呼び出しの型に置き換えて (正規化して)、普通の単一化に回す。
            (TyKind::Proj(_), _) | (_, TyKind::Proj(_)) => {
                let callee_kind = self.call_embody(callee_ty.kind.clone(), ctx);
                let callee = Ty::new(callee_kind, callee_ty.span.clone());
                self.unify(callee, caller_ty)
            }
            (TyKind::Gen(_), _) | (_, TyKind::Gen(_)) => {
                // Ty::Gen(GenDefId) は型定義にしか現れない
                panic!("compiler bug: unresolved generic type found")
            }
            (x, y) => {
                if x == y {
                    // WARN: really?
                    Ok(self.call_embody(x, ctx))
                } else {
                    Err(TyError::TypeConfliced {
                        t1: Box::new(callee_ty),
                        t2: Box::new(caller_ty),
                    })
                }
            }
        }
    }

    // 型定義を使用する箇所(struct, enum リテラル)でのunify
    // definition_ty: 型定義側
    // user_ty: 型使用側
    fn defined_ty_unify(
        &mut self,
        definition_ty: Ty,
        user_ty: Ty,
        ctx: &mut DefinedTyCtx,
    ) -> TyResult<TyKind> {
        let definition_ty = self.apply_ty(definition_ty);
        let user_ty = self.apply_ty(user_ty);

        // FIXME: inefficient clone to return Err
        match (definition_ty.kind.clone(), user_ty.kind.clone()) {
            (TyKind::Infer(i), tk) | (tk, TyKind::Infer(i)) => {
                let tk = self.apply(tk);
                let v = self.ty_var_of_infer_ty(i); // 型変数を取得(なければ新規割り当て)
                let ty = Ty::new(tk.clone(), user_ty.span.clone()); // user 側のspanをとる
                if tk == TyKind::Infer(InferTy::Var(v)) {
                    Ok(tk)
                } else if occurs(&v, &tk) {
                    Err(TyError::OccursCheckFailed {
                        tv: Box::new(v),
                        ty: Box::new(ty),
                    })
                } else {
                    self.substitutions.insert(v, ty.clone());

                    Ok(tk)
                }
            }
            //  NOTE: FnTy について
            //  defined_ty_unify() では
            //  ```
            //  let f: (Int, Int -> Int) = (x, y) -> { x + y };
            //  ```
            //  など、単に型が等しい必要がある箇所について検査する
            (TyKind::Fn(fty1), TyKind::Fn(fty2)) => {
                if fty1.args.len() != fty2.args.len() {
                    Err(TyError::FnArgLenMismatched(fty1, fty2))
                } else if fty1.variadic != fty2.variadic {
                    // `fn(T...)` と `fn(VarArgs[T])` は別の型。
                    Err(TyError::FnVariadicMismatched(fty1, fty2))
                } else if fty1.genargs.len() != fty2.genargs.len() {
                    Err(TyError::FnGenArgLenMismatched(fty1, fty2))
                } else {
                    let args = fty1
                        .args
                        .into_iter()
                        .zip(fty2.args)
                        .map(|(a1, a2)| {
                            let a2_span = a2.span.clone();
                            Ok(Ty::new(self.defined_ty_unify(a1, a2, ctx)?, a2_span))
                        })
                        .collect::<TyResult<_>>()?;

                    let rty = Ty::new(
                        self.defined_ty_unify(*fty1.rty, *fty2.rty, ctx)?,
                        user_ty.span,
                    );

                    Ok(TyKind::Fn(FnTy {
                        args,
                        rty: Box::new(rty),
                        genargs: fty2.genargs,
                        // genargs は caller の値をそのまま使用する
                        variadic: fty2.variadic,
                    }))
                }
            }
            (TyKind::Defined(defined_ty1), TyKind::Defined(defined_ty2)) => {
                if defined_ty1.def_id == defined_ty2.def_id {
                    if defined_ty1.genargs.len() == defined_ty2.genargs.len() {
                        let genargs = defined_ty1
                            .genargs
                            .into_iter()
                            .zip(defined_ty2.genargs)
                            .map(|(g1, g2)| {
                                let g1_span = g1.span.clone();
                                Ok(Ty::new(self.defined_ty_unify(g1, g2, ctx)?, g1_span))
                            })
                            .collect::<TyResult<_>>()?;

                        Ok(TyKind::Defined(DefinedTy {
                            def_id: defined_ty1.def_id,
                            genargs,
                        }))
                    } else {
                        // それぞれ定義と検査済みであるため等しいはず
                        panic!("compiler bug: generic argument length mismatched")
                    }
                } else {
                    Err(TyError::TypeConfliced {
                        t1: Box::new(definition_ty),
                        t2: Box::new(user_ty),
                    })
                }
            }
            (TyKind::Gen(gid), _) => match ctx.gen_assigns.entry(gid) {
                Entry::Vacant(e) => {
                    e.insert(user_ty.clone());

                    Ok(user_ty.kind)
                }
                Entry::Occupied(mut e) => {
                    // 両方 user 由来の型であるため、unify() でよい
                    let user_ty_span = user_ty.span.clone();
                    let ty = Ty::new(self.unify(e.get().clone(), user_ty)?, user_ty_span);
                    e.insert(ty.clone());

                    Ok(ty.kind)
                }
            },
            (x, y) => {
                if x == y {
                    Ok(x)
                } else {
                    Err(TyError::TypeConfliced {
                        t1: Box::new(definition_ty),
                        t2: Box::new(user_ty),
                    })
                }
            }
        }
    }

    /// 関数名を値として使う (`let f = add_one;`、`apply(add_one, 3)`)。
    ///
    /// ジェネリックな関数なら、**使う場所で型引数を決める** (rank 1)。
    /// 宣言されたジェネリック引数ごとに型変数を割り当てた関数型を返し、
    /// 割り当ては呼び出しと同じく `call_genargs` に記録する。
    /// 型変数は周りの文脈 (渡した先の引数の型など) で解かれ、
    /// MIR の構築はそれを関数への参照 (`Const::FnDef`) の型引数として使う。
    ///
    /// 返す関数型の `genargs` は空である。値になった関数は量化子を持たない。
    ///
    /// `call_site_self_ty` は型を通した関連関数 (`CharacterBiwa::new`) のときの、
    /// 呼び出し位置に書かれた型である。呼び出しと同じく impl ブロックの型引数を決めるのに使う。
    fn infer_fn_value(
        &mut self,
        expr_id: Option<ExprId>,
        def_id: biwac_span::ValDefId,
        call_site_self_ty: Option<&Ty>,
        span: Span,
    ) -> TyResult<Ty> {
        // scene も値にできる (`type Scene[S] = fn(Game[S]) -> Game[S]`)。scene は普通の関数である。

        // メソッドも値にできる。シグニチャの第一引数が `self` なので、
        // `Foo::bar` は `fn(Foo, A) -> B` になる。
        let callee_sign = self.tctx.get_value_signature(&def_id).unwrap();

        // codegen が関数への参照を出力するので、外部パッケージなら import が要る
        self.tctx
            .hir
            .deps_recorder
            .borrow_mut()
            .depends_on_val(&def_id);

        let fty = Ty::new(
            TyKind::Fn(FnTy {
                args: callee_sign.args.iter().map(|a| a.ty.clone()).collect(),
                rty: Box::new(callee_sign.rty.clone()),
                genargs: vec![],
                // 可変長の関数は値にしても可変長の関数型 (`fn(T...) -> R`) になる。
                variadic: callee_sign.variadic,
            }),
            span.clone(),
        );

        let declared: HashSet<LocalGenDefId> =
            callee_sign.all_genargs().map(|g| g.def_id).collect();
        let mut subst = HashMap::new();
        let fty = self.fresh_loc_gen_ty(fty, &declared, &mut subst);

        // `CharacterBiwa::new` の `CharacterBiwa` が書き込んだ型引数を impl ブロックの型引数に反映する。
        if let Some(self_ty) = call_site_self_ty
            && let Some(impl_self_ty) = &callee_sign.impl_self_ty
            && call_site_self_ty_is_usable(impl_self_ty, self_ty)
        {
            let impl_self_ty = self.fresh_loc_gen_ty(impl_self_ty.clone(), &declared, &mut subst);
            self.unify(impl_self_ty, self_ty.clone())?;
        }

        // 引数にも戻り値にも現れないジェネリック引数にも型変数を割り当てておく。
        // 割り当てが無いと単相化で実体を作れない。決まらなければ
        // 推論の最後に `TypeNotInferable` になる。
        for g in &declared {
            if !subst.contains_key(g) {
                let assigned = Ty::new(self.fresh(), span.clone());
                subst.insert(*g, assigned);
            }
        }

        self.record_obligations(&callee_sign, &subst, span.clone());
        self.record_call_genargs(expr_id, subst);

        Ok(fty)
    }

    // fn instantiate(&mut self, s: &Scheme) -> Ty {
    //     let mut m = HashMap::new();
    //
    //     for v in &s.vars {
    //         m.insert(*v, self.fresh());
    //     }
    //
    //     fn go(t: &Ty, m: &HashMap<TyVar, Ty>) -> Ty {
    //         match t {
    //             Ty::Var(v) => m.get(v).cloned().unwrap_or(Ty::Var(*v)),
    //             Ty::Fn(f) => Ty::Fn(FnTy {
    //                 args: f.args.iter().map(|a| go(a, m)).collect(),
    //                 ret: Box::new(go(&f.ret, m)),
    //             }),
    //             x => x.clone(),
    //         }
    //     }
    //
    //     go(&s.ty, &m)
    // }

    fn infer_expr(&mut self, expr: &Expr) -> TyResult<Ty> {
        let res = match &expr.expr {
            ExprVal::Primary(primary) => self.infer_primary_expr(Some(expr.id), primary),
            ExprVal::Unary(u) => {
                // `-`: `Int` / `Float`、`!`: `Bool`。どちらも T -> T。
                let ty = self.infer_expr(&u.right)?;
                self.check_operator_ty(OperatorKind::Unary(u.op), ty.clone(), expr)?;
                Ok(Ty::new(ty.kind, expr.span()))
            }
            ExprVal::Binary(b) => match &b.op {
                // (T, T) -> T である演算子
                BinOperator::Add
                | BinOperator::Sub
                | BinOperator::Mul
                | BinOperator::Div
                | BinOperator::Mod
                | BinOperator::BitAnd
                | BinOperator::BitOr
                | BinOperator::BitXor
                | BinOperator::And
                | BinOperator::Or => {
                    let left = self.infer_expr(&b.left)?;
                    let right = self.infer_expr(&b.right)?;

                    let tk = self.unify(left.clone(), right.clone())?;
                    self.check_operator_ty(
                        OperatorKind::Binary(b.op),
                        Ty::new(tk.clone(), left.span),
                        expr,
                    )?;
                    Ok(Ty::new(tk, expr.span()))
                }
                // シフト。右辺は左辺と別の整数型でもよく、結果は左辺の型 (Rust と同じ)。
                BinOperator::Shl | BinOperator::Shr => {
                    let left = self.infer_expr(&b.left)?;
                    let right = self.infer_expr(&b.right)?;

                    self.check_operator_ty(OperatorKind::Binary(b.op), left.clone(), expr)?;
                    self.check_operator_ty(OperatorKind::Binary(b.op), right, expr)?;
                    Ok(Ty::new(left.kind, expr.span()))
                }
                // (T, T) -> Bool である演算子
                BinOperator::Gt
                | BinOperator::Lt
                | BinOperator::Ge
                | BinOperator::Le
                | BinOperator::Eq
                | BinOperator::Ne => {
                    let left = self.infer_expr(&b.left)?;
                    let right = self.infer_expr(&b.right)?;

                    let tk = self.unify(left.clone(), right.clone())?;
                    self.check_operator_ty(
                        OperatorKind::Binary(b.op),
                        Ty::new(tk, left.span),
                        expr,
                    )?;
                    Ok(Ty::new(TyKind::Bool, expr.span()))
                }
                // `biwac_scene` が名前解決の後に `scene_chain(a, b)` の呼び出しに置き換えるので、ここには来ない。
                BinOperator::SceneChain => {
                    unreachable!(
                        "compiler bug: `-->` must be rewritten to `scene_chain` by biwac_scene"
                    )
                }
            },
            // `x as dyn Trait`: trait object への明示的な変換。変換は元の式に記録する。
            ExprVal::Cast(c) if matches!(c.ty.kind, TyKind::Dyn(_)) => {
                let from = self.infer_expr(&c.expr)?;
                let kind = self.coerce_to(c.ty.clone(), c.expr.id, from, c.expr.span())?;
                Ok(Ty::new(kind, expr.span()))
            }
            ExprVal::Cast(c) => {
                // 変換先は数値の型に限る。変換元は型が決まってから見る (型変数なら後回し)。
                if !matches!(c.ty.kind, TyKind::Int | TyKind::Uint | TyKind::Float) {
                    let from = self.infer_expr(&c.expr)?;
                    // 整数リテラルなら `_` ではなく `Int` と見せる。
                    let from = self.settle_int_var(from);
                    return Err(TyError::InvalidCast {
                        from: Box::new(from),
                        to: Box::new(c.ty.clone()),
                        expr: c.expr.clone(),
                    });
                }
                let from = self.infer_expr(&c.expr)?;
                self.check_operator_ty(OperatorKind::CastFrom, from, expr)?;
                Ok(Ty::new(c.ty.kind.clone(), expr.span()))
            }
        };

        self.exprs.insert(expr.id, res.clone()?);

        res
    }

    fn infer_struct_literal(
        &mut self,
        def_id: &TyDefId,
        struct_literal: &StructLiteral,
    ) -> TyResult<Ty> {
        match self.tctx.get_type_definition(def_id).unwrap() {
            TyDefKind::Struct(struct_) => {
                // メンバがすべて見えなければ作れない (書かなかったメンバも含めて見る)。
                // 決定論的に同じメンバを報告するよう、名前順に見る。
                let mut fields: Vec<(&InternedIdent, &Visibility)> =
                    struct_.member_vis.iter().collect();
                fields.sort_by_key(|(id, _)| {
                    self.tctx.interner.borrow().get_str(id).map(str::to_owned)
                });
                if let Some((field, vis)) = fields
                    .into_iter()
                    .find(|(_, vis)| !self.tctx.is_visible_from(vis, self.module))
                {
                    return Err(TyError::InvisibleFieldInLiteral {
                        def_id: *def_id,
                        field: *field,
                        span: struct_literal.span.clone(),
                        vis: *vis,
                    });
                }

                let mut members = HashMap::<InternedIdent, (&Ident, &Expr)>::new();
                for (ident, expr) in &struct_literal.members {
                    match members.entry(ident.id) {
                        Entry::Vacant(e) => {
                            e.insert((ident, expr));
                        }
                        Entry::Occupied(e) => {
                            return Err(TyError::StructLiteralMemberConfliced {
                                member1: Box::new(e.get().0.clone()),
                                member2: Box::new(ident.clone()),
                            });
                        }
                    }
                }

                // 構造体に定義されているメンバ名の集合
                let mut member_ids = struct_
                    .members
                    .keys()
                    .cloned()
                    .collect::<HashSet<InternedIdent>>();

                // ジェネリック引数ごとに新しい型変数を割り当て、メンバの定義の型を
                // それで具体化してから単一化する。
                // メンバの値から決まらないジェネリック引数 (`Vec::new()` や `None` しか
                // 入っていないもの) も型変数のまま残り、後で使われ方 (戻り値の型など) から決まる。
                // 定義の型に `Gen` を残したまま単一化すると、値の側の型変数に
                // `Gen` を含む型が束縛されてしまい、割り当てが記録されない。
                let assigns: HashMap<GenDefId, TyKind> = struct_
                    .genargs
                    .iter()
                    .map(|gid| (*gid, self.fresh()))
                    .collect();

                let mut dtctx = DefinedTyCtx::default();
                for (id, (ident, expr)) in &members {
                    if let Some(definition_ty) = struct_.members.get(id).cloned() {
                        let user_ty = self.infer_expr(expr)?;
                        if is_closed_dyn(&definition_ty.kind) {
                            // `dyn` のフィールドには、trait を実装した値を変換して入れられる。
                            self.coerce_to(definition_ty, expr.id, user_ty, expr.span())?;
                        } else {
                            self.defined_ty_unify(
                                Ty::new(definition_ty.kind, ident.span.clone())
                                    .embody_by_gen_ty_id(&assigns),
                                user_ty,
                                &mut dtctx,
                            )?;
                        }
                        // メンバを取り除いていく
                        member_ids.remove(id);
                    } else {
                        return Err(TyError::StructLiteralAssignToInexsistentMember {
                            def_id: Box::new(*def_id),
                            member: Box::new(ident.to_owned().clone()),
                        });
                    }
                }

                // 各ジェネリック引数に割り当てた型変数の、ここまでで分かった型。
                let genargs = struct_
                    .genargs
                    .iter()
                    .map(|gid| {
                        Ty::new(
                            self.apply(assigns[gid].clone()),
                            struct_literal.span.clone(),
                        )
                    })
                    .collect();

                if member_ids.is_empty() {
                    Ok(Ty::new(
                        TyKind::Defined(DefinedTy {
                            def_id: *def_id,
                            genargs,
                        }),
                        struct_literal.span.clone(),
                    ))
                } else {
                    // メンバ名の集合に残されているものが、
                    // 初期化されていないメンバ
                    Err(TyError::StructLiteralMemberInsufficient {
                        sliteral: Box::new(struct_literal.clone()),
                        insufficient_members: member_ids.into_iter().collect(),
                    })
                }
            }
            // enum 自体を構造体のようには初期化できない。
            // バリアントを指す `Color::Named { .. }` は lowering で
            // `VariantCtor` になっており、ここには来ない。
            TyDefKind::Enum(enum_def) => Err(TyError::InvalidStructLiteralOnAliasType {
                ty: Box::new(Ty::new(
                    TyKind::Defined(DefinedTy {
                        def_id: *def_id,
                        genargs: vec![
                            Ty::new(
                                TyKind::Infer(InferTy::Unknown),
                                struct_literal.span.clone()
                            );
                            enum_def.genargs.len()
                        ],
                    }),
                    struct_literal.span.clone(),
                )),
                sliteral: Box::new(struct_literal.clone()),
            }),
            TyDefKind::NativeTypeAlias(alias) => {
                // native type alias を構造体のように初期化することは出来ない
                Err(TyError::InvalidStructLiteralOnAliasType {
                    ty: Box::new(Ty::new(
                        TyKind::Defined(DefinedTy {
                            def_id: *def_id,
                            genargs: vec![
                                Ty::new(
                                    TyKind::Infer(InferTy::Unknown),
                                    struct_literal.span.clone() // 正しくないが、エラー表示には使われないため、良しとする
                                );
                                alias.genargs.len()
                            ],
                        }),
                        struct_literal.span.clone(),
                    )),
                    sliteral: Box::new(struct_literal.clone()),
                })
            }
        }
    }

    // ---- enum ----

    /// バリアントの構築を推論する。
    ///
    /// 宣言されたフィールドの型と実引数を順に単一化して、
    /// enum のジェネリック引数を決める。構造体リテラルと同じ考え方である。
    fn infer_variant_ctor(&mut self, ctor: &VariantCtor) -> TyResult<Ty> {
        let (owner, variant) = self
            .tctx
            .get_variant(&ctor.variant)
            .expect("compiler bug: variant not found for a resolved VariantDefId");

        if variant.shape != ctor.shape {
            return Err(TyError::VariantShapeMismatched {
                declared: variant.shape,
                found: ctor.shape,
                span: ctor.span.clone(),
            });
        }

        // codegen が enum の型注釈を出すので、外部パッケージなら import が要る。
        self.tctx
            .hir
            .deps_recorder
            .borrow_mut()
            .depends_on_ty(&Ty::new(
                TyKind::Defined(DefinedTy {
                    def_id: owner.enum_def_id,
                    genargs: Vec::new(),
                }),
                ctor.span.clone(),
            ));

        // 宣言順に (宣言された型, 実引数) を並べる。
        let pairs: Vec<(&Ty, &Expr)> = match &ctor.fields {
            VariantCtorFields::Unit => Vec::new(),
            VariantCtorFields::Positional(args) => {
                if args.len() != variant.fields.len() {
                    return Err(TyError::VariantFieldCountMismatched {
                        expected: variant.fields.len(),
                        found: args.len(),
                        span: ctor.span.clone(),
                    });
                }
                variant
                    .fields
                    .iter()
                    .zip(args)
                    .map(|((_, ty), arg)| (ty, arg))
                    .collect()
            }
            VariantCtorFields::Named(args) => {
                let mut given: HashMap<InternedIdent, &Expr> = HashMap::new();
                for (ident, expr) in args {
                    if !variant.fields.iter().any(|(f, _)| f.id == ident.id) {
                        return Err(TyError::VariantFieldNotFound {
                            field: Box::new(ident.clone()),
                        });
                    }
                    if given.insert(ident.id, expr).is_some() {
                        return Err(TyError::StructLiteralMemberConfliced {
                            member1: Box::new(ident.clone()),
                            member2: Box::new(ident.clone()),
                        });
                    }
                }

                let missing: Vec<InternedIdent> = variant
                    .fields
                    .iter()
                    .filter(|(f, _)| !given.contains_key(&f.id))
                    .map(|(f, _)| f.id)
                    .collect();
                if !missing.is_empty() {
                    return Err(TyError::VariantFieldInsufficient {
                        missing,
                        span: ctor.span.clone(),
                    });
                }

                variant
                    .fields
                    .iter()
                    .map(|(f, ty)| (ty, given[&f.id]))
                    .collect()
            }
        };

        let enum_def = self
            .tctx
            .get_enum_definition(&owner.enum_def_id)
            .expect("compiler bug: enum definition not found")
            .clone();

        let mut dtctx = DefinedTyCtx::default();
        for (declared, arg) in pairs {
            let user_ty = self.infer_expr(arg)?;
            if is_closed_dyn(&declared.kind) {
                self.coerce_to(declared.clone(), arg.id, user_ty, arg.span())?;
            } else {
                self.defined_ty_unify(
                    Ty::new(declared.kind.clone(), arg.span()),
                    user_ty,
                    &mut dtctx,
                )?;
            }
        }

        // 引数に現れないジェネリック引数は、この時点では決まらない。
        // 型変数を割り当てて、外側の文脈で解かれた結果を最後に拾う
        // (`Option::None` の `T` がこれにあたる)。
        let genargs = enum_def
            .genargs
            .iter()
            .map(|gid| match dtctx.gen_assigns.get(gid) {
                Some(ty) => ty.clone(),
                None => Ty::new(self.fresh(), ctor.span.clone()),
            })
            .collect();

        ctor.resolved
            .set(ResolvedVariant {
                enum_def_id: owner.enum_def_id,
                index: owner.index,
                field_names: variant.fields.iter().map(|(f, _)| f.id).collect(),
            })
            .ok();

        Ok(Ty::new(
            TyKind::Defined(DefinedTy {
                def_id: owner.enum_def_id,
                genargs,
            }),
            ctor.span.clone(),
        ))
    }

    /// アームのパターンを検査し、束縛する変数に型を付ける。
    ///
    /// `scrutinee` は既に `apply_ty` 済みの、対象の enum の型である。
    fn check_pattern(&mut self, pattern: &Pattern, scrutinee: &Ty) -> TyResult<()> {
        let Pattern::Variant(vp) = pattern else {
            // `_` は何も束縛しない。裸の識別子は対象の型そのものを束縛する。
            if let Pattern::Binding(var_id, _) = pattern {
                self.vars.insert(*var_id, scrutinee.clone());
            }
            return Ok(());
        };

        let TyKind::Defined(defined) = &scrutinee.kind else {
            return Err(TyError::MatchOnNonEnum {
                ty: Box::new(scrutinee.clone()),
                span: vp.span.clone(),
            });
        };

        let (owner, variant) = self
            .tctx
            .get_variant(&vp.variant)
            .expect("compiler bug: variant not found for a resolved VariantDefId");

        if owner.enum_def_id != defined.def_id {
            return Err(TyError::VariantOfAnotherEnum {
                ty: Box::new(scrutinee.clone()),
                span: vp.span.clone(),
            });
        }

        if variant.shape != vp.shape {
            return Err(TyError::VariantShapeMismatched {
                declared: variant.shape,
                found: vp.shape,
                span: vp.span.clone(),
            });
        }

        // フィールドの型に現れるジェネリック型を、対象の型引数で置き換える。
        let enum_def = self
            .tctx
            .get_enum_definition(&owner.enum_def_id)
            .expect("compiler bug: enum definition not found")
            .clone();
        let assigns: HashMap<GenDefId, TyKind> = enum_def
            .genargs
            .iter()
            .copied()
            .zip(defined.genargs.iter().map(|t| t.kind.clone()))
            .collect();

        // 宣言順に (フィールド名, 束縛) を並べる。
        let bindings: Vec<(InternedIdent, Option<VarId>)> = match &vp.fields {
            PatternFields::Unit => Vec::new(),
            PatternFields::Positional(binds) => {
                if binds.len() != variant.fields.len() {
                    return Err(TyError::VariantFieldCountMismatched {
                        expected: variant.fields.len(),
                        found: binds.len(),
                        span: vp.span.clone(),
                    });
                }
                variant
                    .fields
                    .iter()
                    .zip(binds)
                    .map(|((f, _), b)| (f.id, b.var_id()))
                    .collect()
            }
            PatternFields::Named(fields) => {
                let mut given: HashMap<InternedIdent, Option<VarId>> = HashMap::new();
                for (ident, bind) in fields {
                    if !variant.fields.iter().any(|(f, _)| f.id == ident.id) {
                        return Err(TyError::VariantFieldNotFound {
                            field: Box::new(ident.clone()),
                        });
                    }
                    given.insert(ident.id, bind.var_id());
                }

                // `..` は入れていないので、すべてのフィールドを書く必要がある。
                let missing: Vec<InternedIdent> = variant
                    .fields
                    .iter()
                    .filter(|(f, _)| !given.contains_key(&f.id))
                    .map(|(f, _)| f.id)
                    .collect();
                if !missing.is_empty() {
                    return Err(TyError::VariantFieldInsufficient {
                        missing,
                        span: vp.span.clone(),
                    });
                }

                variant
                    .fields
                    .iter()
                    .map(|(f, _)| (f.id, given[&f.id]))
                    .collect()
            }
        };

        for ((_, var_id), (_, declared)) in bindings.iter().zip(variant.fields.iter()) {
            if let Some(var_id) = var_id {
                let ty = declared.clone().embody_by_gen_ty_id(&assigns);
                self.vars.insert(*var_id, ty);
            }
        }

        vp.resolved
            .set(ResolvedVariant {
                enum_def_id: owner.enum_def_id,
                index: owner.index,
                field_names: variant.fields.iter().map(|(f, _)| f.id).collect(),
            })
            .ok();

        Ok(())
    }

    /// `match` のアーム全体を検査する。
    ///
    /// 網羅性はネストが無いので集合の被覆判定で済む。
    fn check_match_arms(
        &mut self,
        scrutinee: &Ty,
        patterns: &[&Pattern],
        span: &Span,
    ) -> TyResult<()> {
        let mut covered: HashSet<u32> = HashSet::new();
        let mut has_catch_all = false;

        for pattern in patterns {
            if has_catch_all {
                return Err(TyError::UnreachableMatchArm {
                    span: pattern.span(),
                });
            }

            self.check_pattern(pattern, scrutinee)?;

            match pattern {
                Pattern::Wildcard(_) | Pattern::Binding(_, _) => has_catch_all = true,
                Pattern::Variant(vp) => {
                    let index = vp
                        .resolved
                        .get()
                        .expect("compiler bug: pattern was not resolved")
                        .index;
                    if !covered.insert(index) {
                        return Err(TyError::UnreachableMatchArm {
                            span: pattern.span(),
                        });
                    }
                }
            }
        }

        if has_catch_all {
            return Ok(());
        }

        let TyKind::Defined(defined) = &scrutinee.kind else {
            return Err(TyError::MatchOnNonEnum {
                ty: Box::new(scrutinee.clone()),
                span: span.clone(),
            });
        };
        let Some(enum_def) = self.tctx.get_enum_definition(&defined.def_id) else {
            return Err(TyError::MatchOnNonEnum {
                ty: Box::new(scrutinee.clone()),
                span: span.clone(),
            });
        };

        let missing: Vec<InternedIdent> = enum_def
            .variants
            .iter()
            .enumerate()
            .filter(|(i, _)| !covered.contains(&(*i as u32)))
            .map(|(_, v)| v.name.id)
            .collect();

        if missing.is_empty() {
            Ok(())
        } else {
            Err(TyError::NonExhaustiveMatch {
                missing,
                span: span.clone(),
            })
        }
    }

    /// `expr_id` はこの primary を包む [`Expr`] の id。
    /// 呼び出し位置のジェネリック引数を記録するのに使う。
    /// 代入文の左辺のように [`Expr`] に包まれていない primary では `None` になる
    /// (左辺に呼び出しは現れないので記録するものが無い)。
    fn infer_primary_expr(&mut self, expr_id: Option<ExprId>, primary: &Primary) -> TyResult<Ty> {
        match primary {
            Primary::Literal(l) => match l {
                // 整数リテラルの型は文脈で `Int` か `Uint` に決まる。決まらなければ `Int`。
                Literal::Integer(_) => Ok(Ty::new(self.fresh_int(), primary.span())),
                Literal::Float(_) => Ok(Ty::new(TyKind::Float, primary.span())),
                // Literal::Float(_) => Ok(Ty::Float),
                Literal::Bool(_) => Ok(Ty::new(TyKind::Bool, primary.span())),
                // 文字列リテラルの型は lang item `string` が指す型である。
                // コンパイラは std::types::string::String というパスを知らず、
                // std 側が [[lang="string"]] で名乗り出たものを使う。
                Literal::String(_) => self.tctx.lang_item_ty(LangItem::String, primary.span()),
                Literal::Struct(struct_literal) => {
                    self.infer_struct_literal(&struct_literal.tid, struct_literal)
                }
            },
            Primary::Variable(v) => {
                match &v.id {
                    VarIdKind::Fn(def_id) => {
                        self.infer_fn_value(expr_id, *def_id, None, primary.span())
                    }
                    VarIdKind::Assoc { def_id, self_ty } => {
                        self.infer_fn_value(expr_id, *def_id, Some(self_ty), primary.span())
                    }
                    // 実装が単相化まで決まらない項目を値にする仕組みはまだ無い
                    // (目標の md の未決事項)。呼び先の位置なら呼べる (`infer_call`)。
                    VarIdKind::TraitAssoc { .. } => Err(TyError::TraitItemAsValue {
                        span: primary.span(),
                    }),
                    VarIdKind::Local(var_id) => {
                        // 名前解決済みなので存在は保証されている
                        let ty = self.vars.get(var_id).unwrap().clone();

                        // span は宣言位置ではなくこの使用位置にする。
                        // 型が食い違ったときに指すべきなのは、
                        // 変数を宣言した行ではなく渡した行である。
                        Ok(Ty::new(ty.kind, primary.span()))
                    }
                }
            }
            Primary::Call(c) => self.infer_call(expr_id, c, primary.span()),
            Primary::Lambda(l) => self.infer_lambda(l),
            Primary::MemberAccess(m) => {
                let left = self.infer_expr(&m.left)?;

                match self.infer_member_access(left.clone(), m) {
                    // メンバが無いが同じ名前のメソッドがある: `x.bar` を値にしようとした。
                    // 受け手を含んだ値は実質クロージャなので作れない。`Foo::bar` なら値にできる。
                    Err(
                        e @ (TyError::StructNotHasMember { .. } | TyError::ExprNotHasMember { .. }),
                    ) => {
                        let left = self.apply_ty(left);
                        match self.tctx.get_method_target(
                            &left,
                            &m.member,
                            self.module,
                            &self.genarg_bounds,
                        ) {
                            Ok(_) => Err(TyError::BoundMethodAsValue {
                                ty: Box::new(left),
                                method: Box::new(m.member.clone()),
                            }),
                            Err(_) => Err(e),
                        }
                    }
                    res => res,
                }
            }
            Primary::VariantCtor(ctor) => self.infer_variant_ctor(ctor),

            Primary::Match(m) => {
                let scrutinee = self.infer_expr(&m.scrutinee)?;
                let scrutinee = self.apply_ty(scrutinee);

                let patterns: Vec<&Pattern> = m.arms.iter().map(|a| &a.pattern).collect();
                self.check_match_arms(&scrutinee, &patterns, &m.span)?;

                // すべてのアームは同じ型を返さなければならない。
                let mut result: Option<Ty> = None;
                for arm in &m.arms {
                    let arm_ty = self.infer_block_expr(&arm.body)?;
                    result = Some(match result {
                        None => arm_ty,
                        Some(prev) => {
                            let span = arm_ty.span.clone();
                            Ty::new(self.unify(prev, arm_ty)?, span)
                        }
                    });
                }

                Ok(result.expect("compiler bug: match expression with no arm"))
            }

            Primary::IfExpr(if_expr) => {
                let cond = self.infer_expr(&if_expr.cond)?;
                // 期待している `Bool` はソースに書かれていないので、
                // 位置は条件式のものを借りる。
                let bool_ty = Ty::new(TyKind::Bool, cond.span.clone());
                self.unify(bool_ty, cond)?;

                // TODO: else if に対応
                let then_ty = self.infer_block_expr(&if_expr.then)?;
                let els_ty = self.infer_block_expr(&if_expr.els)?;

                // 片方の枝が `dyn Trait` なら、もう片方の値をそこへ変換する
                // (`if c { a as dyn D } else { b }`)。
                let then_ty = self.apply_ty(then_ty);
                let els_ty = self.apply_ty(els_ty);
                let is_dyn = |t: &Ty| matches!(t.kind, TyKind::Dyn(_));
                let kind = if is_closed_dyn(&then_ty.kind) && !is_dyn(&els_ty) {
                    let e = &if_expr.els.expr;
                    self.coerce_to(then_ty, e.id, els_ty, e.span())?
                } else if is_closed_dyn(&els_ty.kind) && !is_dyn(&then_ty) {
                    let e = &if_expr.then.expr;
                    self.coerce_to(els_ty, e.id, then_ty, e.span())?
                } else {
                    self.unify(then_ty, els_ty)?
                };
                Ok(Ty::new(kind, primary.span()))
            }
            Primary::Block(block) => self.infer_block_expr(block),
        }
    }

    // 関数や型などの定義に存在するジェネリック型について、
    // 呼び出して使用する際に未確定の場合、
    // 推論が必要なものとして型変数を割り当てる
    //
    // `subst` は「このジェネリック型にこの型変数を割り当てた」という記録である。
    // 同じ LocalGenDefId には必ず同じ型変数を割り当てなければならない。
    // 出現ごとに別の変数を作ると
    //  - 引数と戻り値の両方に `T` が出る関数で両者が繋がらない
    //  - 呼び出し位置でどの `T` がどう決まったのかを後から辿れない
    // ことになり、単相化が必要とする割り当てを記録できない。
    fn fresh_loc_gen_ty(
        &mut self,
        ty: Ty,
        declared: &HashSet<LocalGenDefId>,
        subst: &mut HashMap<LocalGenDefId, Ty>,
    ) -> Ty {
        match ty.kind {
            TyKind::Int
            | TyKind::Uint
            | TyKind::Float
            | TyKind::Bool
            | TyKind::Infer(_)
            | TyKind::Void
            | TyKind::Gen(_) => ty,
            TyKind::Proj(p) => {
                let p = ProjTy {
                    base: self.fresh_loc_gen_ty(p.base, declared, subst),
                    trait_def_id: p.trait_def_id,
                    trait_genargs: p
                        .trait_genargs
                        .into_iter()
                        .map(|t| self.fresh_loc_gen_ty(t, declared, subst))
                        .collect(),
                    assoc_index: p.assoc_index,
                };
                Ty::new(self.apply(TyKind::Proj(Box::new(p))), ty.span)
            }
            TyKind::Dyn(d) => Ty::new(
                TyKind::Dyn(DynTy {
                    trait_def_id: d.trait_def_id,
                    genargs: d
                        .genargs
                        .into_iter()
                        .map(|g| self.fresh_loc_gen_ty(g, declared, subst))
                        .collect(),
                }),
                ty.span,
            ),
            TyKind::Fn(fty) => Ty::new(
                TyKind::Fn(FnTy {
                    args: fty
                        .args
                        .into_iter()
                        .map(|a| self.fresh_loc_gen_ty(a, declared, subst))
                        .collect(),
                    rty: Box::new(self.fresh_loc_gen_ty(*fty.rty, declared, subst)),
                    genargs: fty.genargs,
                    variadic: fty.variadic,
                }),
                ty.span,
            ),
            TyKind::Defined(defined_ty) => Ty::new(
                TyKind::Defined(DefinedTy {
                    def_id: defined_ty.def_id,
                    genargs: defined_ty
                        .genargs
                        .into_iter()
                        .map(|g| self.fresh_loc_gen_ty(g, declared, subst))
                        .collect(),
                }),
                ty.span,
            ),
            TyKind::LocGen(lgid) => {
                // 呼び先が宣言していないジェネリック引数は、
                // **呼び出し元自身のもの**である。触ってはならない。
                //
                // 触ると呼び出し元の `T` が型変数に化けて戻り値が解けなくなり、
                // `.biwamir` にも「呼び先が宣言していない引数」が書かれてしまう。
                if !declared.contains(&lgid) {
                    return ty;
                }
                if let Some(assigned) = subst.get(&lgid) {
                    return Ty::new(assigned.kind.clone(), ty.span);
                }
                let assigned = Ty::new(self.fresh(), ty.span.clone());
                subst.insert(lgid, assigned.clone());
                assigned
            }
        }
    }

    /// 呼び出し `<式> ( <引数列> )` を型付けし、呼び先を分類する ([`CallTarget`])。
    ///
    /// 呼び出しの形は 1 つで、呼び先が何かはここで呼び先の式の形と型から決める
    /// (`docs/function-as-the-first-class-type-impl-status.md` §7)。
    ///
    /// - パスの値 (`foo`、`Foo::new`): 静的な呼び出し。呼び先を値として推論しないので、
    ///   scene も呼べる
    /// - trait の項目のパス (`T::guee`): 実装は単相化で決まる
    /// - メンバアクセス (`x.bar`): `bar` が関数型のメンバならその値、そうでなければメソッド
    /// - それ以外: 関数型の値
    fn infer_call(&mut self, expr_id: Option<ExprId>, call: &Call, span: Span) -> TyResult<Ty> {
        let callee = call.callee.as_ref();
        match &callee.expr {
            ExprVal::Primary(Primary::Variable(v)) => match &v.id {
                VarIdKind::Fn(def_id) => {
                    set_call_target(call, CallTarget::Static(*def_id));
                    self.infer_static_call(*def_id, StaticPrefix::None, call, expr_id, span)
                }
                VarIdKind::Assoc { def_id, self_ty } => {
                    set_call_target(call, CallTarget::Static(*def_id));
                    self.infer_static_call(
                        *def_id,
                        StaticPrefix::CallSiteSelfTy(self_ty.clone()),
                        call,
                        expr_id,
                        span,
                    )
                }
                // `T::guee(..)`。実装は単相化まで決まらないので、
                // 型付けには trait が宣言したシグニチャを使う。
                VarIdKind::TraitAssoc { assoc, self_ty } => {
                    set_call_target(call, CallTarget::TraitItem(*assoc));
                    let trait_genargs = self.trait_call_genargs(*assoc, self_ty, expr_id, &span)?;
                    let callee_sign = self.trait_item_signature(*assoc, self_ty, &trait_genargs)?;
                    let mut args = call
                        .args
                        .iter()
                        .map(|a| self.infer_expr(a))
                        .collect::<TyResult<Vec<_>>>()?;
                    let fixed = callee_sign.args.len().saturating_sub(1);
                    let params: Vec<Ty> = callee_sign.args.iter().map(|a| a.ty.clone()).collect();
                    self.coerce_call_args(call, &params, &mut args)?;
                    let va_elem = sign_varargs_elem(&callee_sign);
                    let args =
                        self.pack_varargs(call, callee_sign.variadic, fixed, args, va_elem, &span)?;
                    self.infer_trait_assoc_call(&callee_sign, args, None, expr_id, span)
                }
                VarIdKind::Local(_) => self.infer_value_callee(call, span),
            },
            ExprVal::Primary(Primary::MemberAccess(m)) => {
                self.infer_dot_call(call, callee, m, expr_id, span)
            }
            _ => self.infer_value_callee(call, span),
        }
    }

    /// 呼び先を値として評価する呼び出し (`f(x)`、`make()(x)`)。
    fn infer_value_callee(&mut self, call: &Call, span: Span) -> TyResult<Ty> {
        set_call_target(call, CallTarget::Value);
        let callee_ty = self.infer_expr(&call.callee)?;
        self.infer_value_call(callee_ty, call, span)
    }

    /// `x.bar(..)`。`bar` が関数型のメンバならその値の呼び出し、そうでなければメソッド呼び出し。
    fn infer_dot_call(
        &mut self,
        call: &Call,
        callee: &Expr,
        m: &MemberAccess,
        expr_id: Option<ExprId>,
        span: Span,
    ) -> TyResult<Ty> {
        // ここまでの推論で分かった型を適用してから引く。
        // impl はジェネリック引数ごとに分かれうる (特殊化) ので、
        // 受け手の型のジェネリック引数が型変数のままだと引き分けられない。
        let left = self.infer_expr(&m.left)?;
        // 受け手が整数リテラル (`1.foo()`) なら、メソッドを引くためにここで `Int` に決める。
        let left = self.settle_int_var(left);

        // レシーバの struct に同じ名前の関数型のメンバがあれば、メソッドではなくその値の呼び出し。
        // 関数型のメンバの名前は関連アイテムと衝突しない (名前解決が検査する) ので、
        // 自パッケージの型で両方見つかることは無い。
        let member_ty = self.struct_member_ty(&left, m.member.id);
        if let Some(member_ty) = &member_ty {
            let member_ty = self.apply_ty(member_ty.clone());
            if let TyKind::Fn(_) = member_ty.kind {
                // 関数型のメンバの値の呼び出しは、メンバを読むのと同じ。
                if let TyKind::Defined(defined_ty) = &left.kind
                    && let Some(TyDefKind::Struct(struct_)) =
                        self.tctx.get_type_definition(&defined_ty.def_id)
                {
                    self.check_field_visible(&left, &struct_, &m.member)?;
                }
                set_call_target(call, CallTarget::Value);
                let callee_ty = Ty::new(member_ty.kind, m.member.span.clone());
                // 呼び先の式 (メンバアクセス) の型として記録する。MIR の構築がメンバの射影に使う。
                self.exprs.insert(callee.id, callee_ty.clone());
                return self.infer_value_call(callee_ty, call, span);
            }
        }

        // 左辺値の型のメソッド実装からメソッド名をキーにメソッドを取得
        let target =
            match self
                .tctx
                .get_method_target(&left, &m.member, self.module, &self.genarg_bounds)
            {
                Ok(target) => target,
                // 関数型でないメンバを呼ぼうとした。
                Err(TyError::MethodNotFound { .. }) if let Some(member_ty) = member_ty => {
                    return Err(TyError::NotCallable {
                        ty: Box::new(Ty::new(member_ty.kind, m.member.span.clone())),
                    });
                }
                Err(e) => return Err(e),
            };
        // `x.bar(..)` で呼べるのは `self` を取るものだけである。
        let has_self = match target {
            MethodTarget::Direct(def_id) => {
                self.tctx.get_value_signature(&def_id).unwrap().has_self
            }
            MethodTarget::Trait(assoc) => self.trait_item_has_self(assoc)?,
        };
        if !has_self {
            return Err(TyError::NotAMethod {
                ty: Box::new(left),
                method: Box::new(m.member.clone()),
            });
        }
        // trait object の上で呼べるのは vtable に載る項目だけ。
        if let (TyKind::Dyn(_), MethodTarget::Trait(assoc)) = (&left.kind, target)
            && !self
                .tctx
                .get_trait_item(&assoc)
                .is_some_and(|(t, item)| t.is_dispatchable(item))
        {
            return Err(TyError::NotDispatchable {
                ty: Box::new(left),
                method: Box::new(m.member.clone()),
            });
        }
        // 実装の決まったメソッドは、その可視性を見る。
        // trait 越しのもの (`MethodTarget::Trait`) は、trait がスコープにあることで足りる
        // (trait impl の項目は `pub` 扱い。`docs/symbol-visibility-impl-status.md` §8.2)。
        if let MethodTarget::Direct(def_id) = target
            && let Some(vis) = self.tctx.get_value_visibility(&def_id)
            && !self.tctx.is_visible_from(&vis, self.module)
        {
            return Err(TyError::InvisibleMember {
                ty: Box::new(left),
                member: Box::new(m.member.clone()),
                is_method: true,
                vis,
            });
        }
        set_call_target(call, CallTarget::Method(target));

        match target {
            // 実装は単相化まで決まらないので、
            // 型付けには trait が宣言したシグニチャを使う。
            MethodTarget::Trait(assoc) => {
                let trait_genargs = self.trait_call_genargs(assoc, &left, expr_id, &span)?;
                let callee_sign = self.trait_item_signature(assoc, &left, &trait_genargs)?;
                let mut args = call
                    .args
                    .iter()
                    .map(|a| self.infer_expr(a))
                    .collect::<TyResult<Vec<_>>>()?;
                // 受け手は `self` の引数に入るので、固定の引数から除く。
                let fixed = callee_sign.args.len().saturating_sub(2);
                let params: Vec<Ty> = callee_sign
                    .args
                    .iter()
                    .skip(1)
                    .map(|a| a.ty.clone())
                    .collect();
                self.coerce_call_args(call, &params, &mut args)?;
                let va_elem = sign_varargs_elem(&callee_sign);
                let args =
                    self.pack_varargs(call, callee_sign.variadic, fixed, args, va_elem, &span)?;
                self.infer_trait_assoc_call(&callee_sign, args, Some(left), expr_id, span)
            }
            MethodTarget::Direct(def_id) => {
                self.infer_static_call(def_id, StaticPrefix::Receiver(left), call, expr_id, span)
            }
        }
    }

    /// 呼び先が静的に決まる呼び出しを型付けする (関数・関連関数・実装の決まったメソッド)。
    ///
    /// `prefix` は単一化の第 1 引数に混ぜるもの:
    ///
    /// - [`StaticPrefix::CallSiteSelfTy`]: 呼び出し位置に書かれた型 (`CharacterBiwa::new(..)`)。
    ///   impl の対象型と単一化して、impl ブロックのジェネリック引数を決める。
    ///   これで `type CharacterBiwa = Character[BiwaCharacterProps];` の
    ///   `CharacterBiwa::new(..)` が `P := BiwaCharacterProps` を決められる。
    /// - [`StaticPrefix::Receiver`]: メソッドの受け手。
    ///   `FnSignature.args` は self を含まないので、それだけで単一化すると受け手から決まる
    ///   ジェネリック型 (`impl[T] Pair[T, U]` の `T`, `U` など) が確定しないまま残り、
    ///   呼び出し側の式に呼び先のジェネリック型が漏れてしまう。
    fn infer_static_call(
        &mut self,
        def_id: biwac_span::ValDefId,
        prefix: StaticPrefix,
        call: &Call,
        expr_id: Option<ExprId>,
        span: Span,
    ) -> TyResult<Ty> {
        // codegen が呼び出しを出力するので、外部パッケージなら import が要る
        self.tctx
            .hir
            .deps_recorder
            .borrow_mut()
            .depends_on_val(&def_id);

        let mut args = call
            .args
            .iter()
            .map(|a| self.infer_expr(a))
            .collect::<TyResult<Vec<_>>>()?;
        let callee_sign = self.tctx.get_value_signature(&def_id).unwrap();
        // メソッド呼び出しの受け手は `self` の引数に入るので、固定の引数から除く。
        let receiver = usize::from(matches!(prefix, StaticPrefix::Receiver(_)));
        let fixed = callee_sign.args.len().saturating_sub(1 + receiver);
        let params: Vec<Ty> = callee_sign
            .args
            .iter()
            .skip(receiver)
            .map(|a| a.ty.clone())
            .collect();
        self.coerce_call_args(call, &params, &mut args)?;
        let va_elem = sign_varargs_elem(&callee_sign);
        let args = self.pack_varargs(call, callee_sign.variadic, fixed, args, va_elem, &span)?;
        self.infer_static_call_with_tys(def_id, prefix, args, expr_id, span)
    }

    /// [`Self::infer_static_call`] の、引数の型が先に分かっている版。
    ///
    /// 呼び出しの式が無い展開 (`for` の lang item の呼び出し) が使う。
    fn infer_static_call_with_tys(
        &mut self,
        def_id: biwac_span::ValDefId,
        prefix: StaticPrefix,
        mut args: Vec<Ty>,
        expr_id: Option<ExprId>,
        span: Span,
    ) -> TyResult<Ty> {
        let callee_sign = self.tctx.get_value_signature(&def_id).unwrap();

        let mut callee_args: Vec<Ty> = callee_sign.args.iter().map(|a| a.ty.clone()).collect();

        match prefix {
            StaticPrefix::None => {}
            StaticPrefix::CallSiteSelfTy(self_ty) => {
                if let Some(impl_self_ty) = &callee_sign.impl_self_ty
                    && call_site_self_ty_is_usable(impl_self_ty, &self_ty)
                {
                    callee_args.insert(0, impl_self_ty.clone());
                    args.insert(0, self_ty);
                }
            }
            // メソッドのシグニチャの第一引数は `self` なので、受け手を先頭に置けば揃う。
            // `self` を取らない関連関数はここに来ない (`infer_dot_call` が `NotAMethod` にする)。
            StaticPrefix::Receiver(receiver) => args.insert(0, receiver),
        }

        let callee_ty = Ty::new(
            TyKind::Fn(FnTy {
                args: callee_args,
                rty: Box::new(callee_sign.rty.clone()),
                genargs: callee_sign.genargs.iter().map(|g| g.def_id).collect(),
                variadic: callee_sign.variadic,
            }),
            callee_sign.span.clone(),
        );

        let rty = self.fresh();

        // NOTE: caller は genargs は 空 vec![] でよい
        // unify で計算する
        // 可変長の部分は `pack_varargs` が `VarArgs[T]` 1 つにまとめてあるので、印は呼び先に揃える。
        let mut cctx = CallCtx::default();
        let unified_ty = self.call_unify(
            callee_ty,
            Ty::new(
                TyKind::Fn(FnTy {
                    args,
                    rty: Box::new(Ty::new(rty, span.clone())),
                    genargs: vec![],
                    variadic: callee_sign.variadic,
                }),
                span.clone(),
            ),
            &mut cctx,
        )?;

        let TyKind::Fn(unified_fty) = unified_ty else {
            panic!("compiler bug: 2 Ty::Fn unification must be Ty::Fn")
        };

        // 戻り値にしか現れないジェネリック型は、この時点ではまだ決まっていない。
        // 型変数を割り当てておき、外側の文脈で解かれた結果を
        // 推論の最後 (`resolve_ty`) に拾う。
        let mut subst = cctx.gen_assigns.clone();
        let declared: HashSet<LocalGenDefId> =
            callee_sign.all_genargs().map(|g| g.def_id).collect();
        let rty = self.fresh_loc_gen_ty(*unified_fty.rty, &declared, &mut subst);
        self.record_obligations(&callee_sign, &subst, span);
        self.record_call_genargs(expr_id, subst);

        Ok(rty)
    }

    /// `expected` が `dyn Trait` で、`actual` がまだ `dyn` でない値の型なら、trait object への変換を記録する
    /// (`docs/trait-object.md`)。そうでなければ普通に単一化する。
    ///
    /// 変換できる場所 (引数、可変長引数の値、注釈のある `let`、`return` と末尾の式、代入、
    /// フィールドの初期化、`as dyn`) から呼ぶ。`expr_id` は変換される式。
    /// 元の型が trait を実装しているかは、型が決まってから見る ([`Self::solve_coercions`])。
    fn coerce_to(
        &mut self,
        expected: Ty,
        expr_id: ExprId,
        actual: Ty,
        span: Span,
    ) -> TyResult<TyKind> {
        let e = self.apply_ty(expected.clone());
        if let TyKind::Dyn(_) = &e.kind {
            // 整数リテラルはここで `Int` に決める (`let x: dyn Display = 1;`)。
            let a = self.settle_int_var(actual.clone());
            if !matches!(a.kind, TyKind::Dyn(_) | TyKind::Infer(_)) {
                self.coercions.insert(expr_id, e.clone());
                self.deferred_coercions.push((a, e.clone(), span));
                return Ok(e.kind);
            }
        }
        self.unify(expected, actual)
    }

    /// 呼び先の引数の型 `params` (実引数と同じ並び) が `dyn` なら、実引数をそこへ変換する。
    /// 変換したものは `args` の型を `dyn` に置き換える (呼び出しの単一化はその型で行う)。
    ///
    /// 呼び先のジェネリック引数を含む `dyn` (`dyn Into[T]`) は変換しない (型が決まっていないため)。
    fn coerce_call_args(&mut self, call: &Call, params: &[Ty], args: &mut [Ty]) -> TyResult<()> {
        for (i, (param, arg)) in params.iter().zip(args.iter_mut()).enumerate() {
            let Some(expr) = call.args.get(i) else {
                break;
            };
            if !is_closed_dyn(&param.kind) {
                continue;
            }
            let kind = self.coerce_to(param.clone(), expr.id, arg.clone(), expr.span())?;
            *arg = Ty::new(kind, arg.span.clone());
        }
        Ok(())
    }

    /// trait object への変換の宿題を解く。元の型が trait を実装していなければエラー。
    fn solve_coercions(&mut self) -> TyResult<()> {
        let pending = std::mem::take(&mut self.deferred_coercions);
        for (from, to, span) in pending {
            let from = self.resolve_ty(&from);
            let to = self.resolve_ty(&to);
            let TyKind::Dyn(d) = &to.kind else {
                unreachable!("compiler bug: a coercion to a non-dyn type")
            };
            if let TyKind::Infer(_) = from.kind {
                return Err(TyError::InsufficientContext);
            }
            let cond = TraitCond {
                def_id: d.trait_def_id,
                genargs: d.genargs.clone(),
                span: span.clone(),
            };
            if !self.satisfies(&from.kind, &cond, 0) {
                return Err(TyError::NotCoercibleToDyn {
                    from: Box::new(from),
                    to: Box::new(to),
                    span,
                });
            }
        }
        Ok(())
    }

    /// 要素の型 `elem` から可変長引数の列の型 `VarArgs[elem]` を作る。
    fn varargs_ty(&self, elem: Ty) -> TyResult<Ty> {
        let span = elem.span.clone();
        Ok(Ty::new(
            TyKind::Defined(DefinedTy {
                def_id: self.tctx.require_ty(LangItem::VarArgs)?,
                genargs: vec![elem],
            }),
            span,
        ))
    }

    /// 呼び先が可変長なら、実引数の型の列を呼び先の引数の並びに揃える (`docs/varargs.md`)。
    ///
    /// `fixed` は呼び先の固定の引数の数 (メソッド呼び出しの受け手は除く)。
    /// 可変長の部分は `VarArgs[T]` 1 つにまとめ、その型と、列を作る lang item の呼び出しの
    /// ジェネリック引数を [`Call::varargs_id`] に記録する。渡し方は [`Call::varargs`] に書く。
    ///
    /// - 普通の値: `args[fixed..]` をそれぞれ要素の型 `T` と単一化し、`va_from_array(Array[T])` で包む。
    /// - 展開 `xs...` が `VarArgs[T]`: そのまま渡す。
    /// - 展開 `xs...` がそれ以外: `va_from_iterable(xs)` で写す (要素の型は `C::Iter::Item`)。
    ///
    /// 実引数が固定の引数より少なければ何もしない (呼び出しの単一化が引数の数の食い違いとして報告する)。
    fn pack_varargs(
        &mut self,
        call: &Call,
        variadic: bool,
        fixed: usize,
        mut args: Vec<Ty>,
        va_elem: Option<Ty>,
        span: &Span,
    ) -> TyResult<Vec<Ty>> {
        if !variadic {
            if let Some(spread) = &call.spread {
                return Err(TyError::SpreadToNonVariadic {
                    span: spread.clone(),
                });
            }
            return Ok(args);
        }
        let lang_fn = |this: &Self, item: LangItem| {
            this.tctx
                .lang_items
                .get(&item)
                .map(biwac_span::ValDefId::new)
                .ok_or(TyError::MissingLangItem { item })
        };
        let varargs_def = self.tctx.require_ty(LangItem::VarArgs)?;

        if let Some(spread) = &call.spread {
            if args.len() != fixed + 1 {
                return Err(TyError::SpreadArgCount {
                    fixed,
                    found: args.len().saturating_sub(1),
                    span: spread.clone(),
                });
            }
            let last = args.pop().expect("checked above");
            let last = self.apply_ty(last);
            let (packed, pass) = match &last.kind {
                TyKind::Defined(dt) if dt.def_id == varargs_def => {
                    (last.clone(), VarArgsPass::Spread)
                }
                // まだ決まっていなければ `VarArgs` とみなす (写さずに渡せる形)。
                TyKind::Infer(_) => {
                    let elem = Ty::new(self.fresh(), spread.clone());
                    let packed = self.varargs_ty(elem)?;
                    self.unify(packed.clone(), last)?;
                    (packed, VarArgsPass::Spread)
                }
                _ => {
                    let from_iterable = lang_fn(self, LangItem::VaFromIterable)?;
                    let packed = self.infer_static_call_with_tys(
                        from_iterable,
                        StaticPrefix::None,
                        vec![last],
                        Some(call.varargs_id),
                        spread.clone(),
                    )?;
                    (
                        self.apply_ty(packed),
                        VarArgsPass::SpreadIterable { from_iterable },
                    )
                }
            };
            self.exprs.insert(call.varargs_id, packed.clone());
            let _ = call.varargs.set(pass);
            args.push(packed);
            return Ok(args);
        }

        if args.len() < fixed {
            return Ok(args);
        }
        // 要素の型が `dyn Trait` と宣言されていれば (`args: dyn Display...`)、
        // それぞれの値をそこへ変換する。型の違う値を混ぜられる。
        let dyn_elem = va_elem.filter(|t| is_closed_dyn(&t.kind));
        let elem = match &dyn_elem {
            Some(t) => t.clone(),
            None => Ty::new(self.fresh(), span.clone()),
        };
        for (i, a) in args.split_off(fixed).into_iter().enumerate() {
            // 食い違いは実引数の位置で報告する (値の型の位置は宣言などを指しうるため)。
            let a = match call.args.get(fixed + i) {
                Some(e) => Ty::new(a.kind, e.span()),
                None => a,
            };
            // 前の値で要素の型が `dyn` に決まっていれば (`vec(a as dyn D, b)`)、後ろの値もそこへ変換する。
            let target = match &dyn_elem {
                Some(t) => Some(t.clone()),
                None => Some(self.apply_ty(elem.clone())).filter(|t| is_closed_dyn(&t.kind)),
            };
            match (target, call.args.get(fixed + i)) {
                (Some(t), Some(e)) => {
                    self.coerce_to(t, e.id, a, e.span())?;
                }
                _ => {
                    self.unify(elem.clone(), a)?;
                }
            }
        }
        // `Array[T]` を `va_from_array` で包む呼び出しとして型付けし、ジェネリック引数を記録する。
        let array_def = self.tctx.require_ty(LangItem::Array)?;
        let array = Ty::new(
            TyKind::Defined(DefinedTy {
                def_id: array_def,
                genargs: vec![elem],
            }),
            span.clone(),
        );
        let from_array = lang_fn(self, LangItem::VaFromArray)?;
        let packed = self.infer_static_call_with_tys(
            from_array,
            StaticPrefix::None,
            vec![array],
            Some(call.varargs_id),
            span.clone(),
        )?;
        let packed = self.apply_ty(packed);
        self.exprs.insert(call.varargs_id, packed.clone());
        let _ = call.varargs.set(VarArgsPass::Pack {
            start: fixed,
            array: array_def,
            from_array,
        });
        args.push(packed);
        Ok(args)
    }

    /// 無名関数を型付けする。
    ///
    /// 外側の関数と同じ文脈で推論するので、注釈の無い引数・戻り値の型は、
    /// 本体の使い方と、無名関数を渡した先などの文脈から決まる。
    /// 本体の `return` は無名関数から返るので、推論の間だけ戻り値の型を差し替える。
    fn infer_lambda(&mut self, l: &biwac_hir::Lambda) -> TyResult<Ty> {
        let mut arg_tys = Vec::with_capacity(l.args.len());
        let last = l.args.len().wrapping_sub(1);
        for (i, arg) in l.args.iter().enumerate() {
            let ty = match &arg.ty {
                Some(ty) => ty.clone(),
                // 型を省略した可変長引数 (`fn(xs...)`) は、要素の型だけを推論する。
                None if l.variadic && i == last => {
                    let elem = Ty::new(self.fresh(), arg.id.span.clone());
                    self.varargs_ty(elem)?
                }
                None => Ty::new(self.fresh(), arg.id.span.clone()),
            };
            self.vars.insert(arg.var_id, ty.clone());
            arg_tys.push(ty);
        }

        let rty = match &l.rty {
            Some(ty) => ty.clone(),
            None => Ty::new(self.fresh(), l.span.clone()),
        };
        let outer_rty = std::mem::replace(&mut self.rty, rty.clone());
        let res = self.infer_lambda_body(l);
        self.rty = outer_rty;
        res?;

        Ok(Ty::new(
            TyKind::Fn(FnTy {
                args: arg_tys,
                rty: Box::new(rty),
                genargs: vec![],
                variadic: l.variadic,
            }),
            l.span.clone(),
        ))
    }

    /// 無名関数の本体。関数の本体の検査 (`infer_fn_body`) と同じ規則で戻り値の型と突き合わせる。
    fn infer_lambda_body(&mut self, l: &biwac_hir::Lambda) -> TyResult<()> {
        let mut stmt_last_ty = None;
        for stmt in &l.stmts {
            stmt_last_ty = self.infer_stmt(stmt)?;
        }

        if let Some(expr) = &l.expr {
            let ty = self.infer_expr(expr)?;
            self.coerce_to(self.rty.clone(), expr.id, ty, expr.span())?;
        } else if let Some(ty) = stmt_last_ty {
            self.unify(self.rty.clone(), ty)?;
        } else if l.rty.is_none() {
            // 戻り値の型を書かず、値も返さない本体なら Void を返す。
            self.unify(self.rty.clone(), Ty::new(TyKind::Void, l.span.clone()))?;
        } else if self.apply_ty(self.rty.clone()).kind != TyKind::Void {
            return Err(TyError::ReturnTypeRequired {
                rty: Box::new(self.rty.clone()),
            });
        }
        Ok(())
    }

    /// 関数型の値の呼び出しを型付けする (`f(x)`、`make()(x)`、`self.on_click(e)`)。
    ///
    /// `callee_ty` は呼び先の値の型で、span は呼び先の位置にしておく
    /// (関数型でなかったときに指すため)。
    fn infer_value_call(&mut self, callee_ty: Ty, call: &Call, span: Span) -> TyResult<Ty> {
        let callee_ty = self.apply_ty(callee_ty);
        // 呼び先の値の型が可変長の関数型なら、呼ぶ側で列をまとめる。
        let (variadic, fixed) = match &callee_ty.kind {
            TyKind::Fn(f) => (f.variadic, f.args.len().saturating_sub(1)),
            TyKind::Infer(_) => (false, 0),
            _ => {
                return Err(TyError::NotCallable {
                    ty: Box::new(callee_ty),
                });
            }
        };

        let mut args = call
            .args
            .iter()
            .map(|a| self.infer_expr(a))
            .collect::<TyResult<Vec<_>>>()?;
        let params: Vec<Ty> = match &callee_ty.kind {
            TyKind::Fn(f) => f.args.clone(),
            _ => Vec::new(),
        };
        self.coerce_call_args(call, &params, &mut args)?;
        let va_elem = if variadic {
            params.last().and_then(varargs_elem)
        } else {
            None
        };
        let args = self.pack_varargs(call, variadic, fixed, args, va_elem, &span)?;
        let rty = Ty::new(self.fresh(), span.clone());

        // 関数型の値は量化子を持たない (rank 1、
        // `docs/function-as-the-first-class-type.md`)。
        // 型の中の `LocGen` は**呼び出し元自身の**ジェネリック引数なので、
        // 呼び先のものとして具体化する `call_unify` ではなく、
        // 型が等しいことだけを求める `unify` で照合する。
        //
        //   fn use_twice[T](f: fn(T) -> T, x: T) -> T { f(f(x)) }
        //
        // の `f(1)` は `T` と `Int` の食い違いとして弾かれなければならない。
        self.unify(
            callee_ty,
            Ty::new(
                TyKind::Fn(FnTy {
                    args,
                    rty: Box::new(rty.clone()),
                    genargs: vec![],
                    variadic,
                }),
                span,
            ),
        )?;

        // 戻り値の型は単一化で決まっている。続くメンバアクセスなど
        // (`make(4).value`) が型を見られるように、型変数を外して返す。
        Ok(self.apply_ty(rty))
    }

    /// `ty` が struct なら、そのメンバ `name` の型 (型引数を置き換えたもの)。
    /// struct でないか、メンバが無ければ `None`。
    fn struct_member_ty(&self, ty: &Ty, name: InternedIdent) -> Option<Ty> {
        let TyKind::Defined(defined_ty) = &ty.kind else {
            return None;
        };
        let TyDefKind::Struct(struct_) = self.tctx.get_type_definition(&defined_ty.def_id)? else {
            return None;
        };
        let member_ty = struct_.members.get(&name)?;
        Some(substitute_struct_gens(
            member_ty,
            &struct_.genargs,
            &defined_ty.genargs,
        ))
    }

    /// struct (型 `ty`) のメンバ `member` が、いま推論している関数のモジュールから見えるか。
    fn check_field_visible(
        &self,
        ty: &Ty,
        struct_: &biwac_hir::StructDef,
        member: &Ident,
    ) -> TyResult<()> {
        match struct_.member_vis.get(&member.id) {
            Some(vis) if !self.tctx.is_visible_from(vis, self.module) => {
                Err(TyError::InvisibleMember {
                    ty: Box::new(ty.clone()),
                    member: Box::new(member.clone()),
                    is_method: false,
                    vis: *vis,
                })
            }
            _ => Ok(()),
        }
    }

    fn infer_member_access(&mut self, left_ty: Ty, member_access: &MemberAccess) -> TyResult<Ty> {
        match left_ty.kind {
            TyKind::Int
            | TyKind::Uint
            | TyKind::Float
            | TyKind::Bool
            | TyKind::Fn(_)
            // 射影のまま残っている型 (基がジェネリック引数) には、フィールドは見えない。
            | TyKind::Proj(_)
            // trait object の元の値のフィールドは見えない。
            | TyKind::Dyn(_)
            | TyKind::Void => Err(TyError::ExprNotHasMember {
                ty: Box::new(left_ty),
                access: Box::new(member_access.clone()),
            }),
            TyKind::Infer(_) => Err(TyError::InsufficientContext),
            TyKind::Defined(defined_ty) => {
                match self.tctx.get_type_definition(&defined_ty.def_id).unwrap() {
                    TyDefKind::Struct(struct_) => {
                        let ty = struct_
                            .members
                            .get(&member_access.member.id)
                            .ok_or(TyError::StructNotHasMember {
                                def_id: defined_ty.def_id,
                                access: Box::new(member_access.clone()),
                            })
                            .cloned()?;
                        self.check_field_visible(
                            &Ty::new(TyKind::Defined(defined_ty.clone()), left_ty.span.clone()),
                            &struct_,
                            &member_access.member,
                        )?;

                        // NOTE: メンバの型に現れるジェネリック型 TyKind::Gen(GenDefId) を、
                        // ジェネリック引数列の位置から実際の型引数に置き換える。
                        //
                        // メンバの型が `P` そのものとは限らない。
                        // `chara: Character[P]` のように別の型の引数として現れることがあるので、
                        // 型の中まで辿る必要がある。
                        // 置き換え漏れがあると Gen のまま単一化に流れ込んで落ちる。
                        Ok(substitute_struct_gens(
                            &ty,
                            &struct_.genargs,
                            &defined_ty.genargs,
                        ))
                    }
                    // enum のフィールドは `match` でしか取り出せない。
                    // どのバリアントか分からないままメンバを引くことはできない。
                    TyDefKind::Enum(_) => Err(TyError::ExprNotHasMember {
                        ty: Box::new(Ty::new(
                            TyKind::Defined(defined_ty.clone()),
                            left_ty.span.clone(),
                        )),
                        access: Box::new(member_access.clone()),
                    }),
                    TyDefKind::NativeTypeAlias(_) => {
                        // native type alias にはメンバアクセスできない
                        Err(TyError::ExprNotHasMember {
                            ty: Box::new(Ty::new(TyKind::Defined(defined_ty), left_ty.span)),
                            access: Box::new(member_access.clone()),
                        })
                    }
                }
            }
            TyKind::Gen(_) => {
                // TyKind::Gen(GenDefId) は型定義にしか現れないため、
                // メンバアクセスの左辺地に現れる場合はバグ
                panic!("compiler bug: generic type not resolved")
            }
            TyKind::LocGen(_) => {
                // impl block や 関数 でローカルに宣言されたジェネリック型
                // これがメンバアクセス可能性を満たすことは判定できないため
                // コンパイルエラー
                Err(TyError::ExprNotHasMember {
                    ty: Box::new(left_ty),
                    access: Box::new(member_access.clone()),
                })
            }
        }
    }

    fn infer_block_expr(&mut self, block: &BlockExpr) -> TyResult<Ty> {
        for stmt in &block.stmts {
            self.infer_stmt(stmt)?;
        }

        self.infer_expr(&block.expr)
    }

    fn infer_stmt(&mut self, stmt: &Stmt) -> TyResult<Option<Ty>> {
        match stmt {
            Stmt::VarDecl(v) => {
                let ty = self.infer_expr(&v.init)?;
                // 型が書かれていれば、初期化式の型と突き合わせる。
                // 無名関数の引数の型のように、初期化式だけでは決まらないものが注釈から決まる。
                let ty = match self.annotations.get(&v.id).cloned() {
                    Some(annotated) => {
                        self.coerce_to(annotated.clone(), v.init.id, ty, v.init.span())?;
                        self.apply_ty(annotated)
                    }
                    None => self.apply_ty(ty),
                };

                // 変数に付いた型は、ターゲットによっては依存に含まれる
                self.tctx.hir.deps_recorder.borrow_mut().depends_on_ty(&ty);

                self.vars.insert(v.id, ty);

                Ok(None)
            }
            Stmt::If(if_stmt) => {
                let cond = self.infer_expr(&if_stmt.cond)?;
                let bool_ty = Ty::new(TyKind::Bool, cond.span.clone());
                self.unify(bool_ty, cond)?;

                // TODO: else if に対応
                let then_ty = self.infer_block_stmt(&if_stmt.then)?;

                if let Some(els) = &if_stmt.els {
                    let els_ty = self.infer_block_stmt(els)?;

                    min_of_ty(&then_ty, &els_ty)
                } else {
                    // elseが無いということは分岐の1つは何も返さない(= Voidを返す)ということである
                    // したがって、thenの型に関係なく、全体の型はVoid
                    Ok(None)
                }
            }
            Stmt::Block(block) => self.infer_block_stmt(block),
            Stmt::Expr(expr) => {
                self.infer_expr(&expr.expr)?;

                Ok(None)
            }
            Stmt::Return(ret) => {
                let rty = self.infer_expr(&ret.expr)?;

                Ok(Some(Ty::new(
                    self.coerce_to(self.rty.clone(), ret.expr.id, rty, ret.expr.span())?,
                    ret.expr.span(),
                )))
            }
            Stmt::Assign(ass) => {
                match &ass.dst {
                    // 関数名は値だが、代入先にはならない。
                    Primary::Variable(v) if !matches!(v.id, VarIdKind::Local(_)) => {
                        return Err(TyError::InvalidAssignOperation {
                            ass: Box::new(ass.clone()),
                        });
                    }
                    Primary::Variable(_) | Primary::MemberAccess(_) => {
                        let dst = self.infer_primary_expr(None, &ass.dst)?;
                        // 左辺の型は MIR 構築が場所の型に使う。
                        self.exprs.insert(ass.dst_id, dst.clone());
                        let src = self.infer_expr(&ass.src)?;

                        match ass.op {
                            None => {
                                self.coerce_to(dst, ass.src.id, src, ass.src.span())?;
                            }
                            // `x <<= n`: シフト量は別の整数型でもよい。
                            Some(op @ (BinOperator::Shl | BinOperator::Shr)) => {
                                let expr = self.assign_as_expr(ass);
                                self.check_operator_ty(OperatorKind::Binary(op), dst, &expr)?;
                                self.check_operator_ty(OperatorKind::Binary(op), src, &expr)?;
                            }
                            Some(op) => {
                                let expr = self.assign_as_expr(ass);
                                let tk = self.unify(dst.clone(), src)?;
                                self.check_operator_ty(
                                    OperatorKind::Binary(op),
                                    Ty::new(tk, dst.span),
                                    &expr,
                                )?;
                            }
                        }
                    }
                    _ => {
                        return Err(TyError::InvalidAssignOperation {
                            ass: Box::new(ass.clone()),
                        });
                    }
                }

                Ok(None)
            }
            Stmt::Match(m) => {
                let scrutinee = self.infer_expr(&m.scrutinee)?;
                let scrutinee = self.apply_ty(scrutinee);

                let patterns: Vec<&Pattern> = m.arms.iter().map(|a| &a.pattern).collect();
                self.check_match_arms(&scrutinee, &patterns, &m.span)?;

                for arm in &m.arms {
                    self.infer_block_stmt(&arm.body)?;
                }

                Ok(None)
            }

            Stmt::While(while_stmt) => {
                let cond = self.infer_expr(&while_stmt.cond)?;
                let bool_ty = Ty::new(TyKind::Bool, cond.span.clone());
                self.unify(bool_ty, cond)?;

                self.infer_block_stmt(&while_stmt.stmts)?;

                Ok(None)
            }
            Stmt::For(for_stmt) => {
                self.infer_for(for_stmt)?;
                Ok(None)
            }
            // ループを抜けても関数からは返らないので、ブロックの型には寄与しない。
            Stmt::Break(_) | Stmt::Continue(_) => Ok(None),
            // novel statement は lowering の時点で
            // lang item の呼び出し式になっている。
            // 制限つきジェネリクスの検査も含め、普通の呼び出しとして推論する。
            Stmt::NovelSyscall(syscall) => {
                self.infer_expr(&syscall.call)?;

                Ok(None)
            }
        }
    }

    /// `for x in iterable { .. }`。
    ///
    /// 展開先の 2 つの lang item の呼び出しを、普通の呼び出しと同じく型付けする
    /// (制限 `I: Iterable` / `I: Iterator` の宿題とジェネリック引数の記録も同じ)。
    ///
    /// ```text
    /// iter: I::Iter                = iterator_from_iterable(iterable)   (iter_call_id)
    /// opt:  Option[I::Iter::Item]  = iterator_next(iter)                (next_call_id)
    /// x:    I::Iter::Item
    /// ```
    fn infer_for(&mut self, f: &biwac_hir::ForStmt) -> TyResult<()> {
        let lang_fn = |this: &Self, item: LangItem| {
            this.tctx
                .lang_items
                .get(&item)
                .map(biwac_span::ValDefId::new)
                .ok_or(TyError::MissingLangItem { item })
        };
        let iter_fn = lang_fn(self, LangItem::IteratorFromIterable)?;
        let next_fn = lang_fn(self, LangItem::IteratorNext)?;
        let option_def_id = self.tctx.require_ty(LangItem::Option)?;

        let iterable_ty = self.infer_expr(&f.iterable)?;
        let iterable_ty = self.apply_ty(iterable_ty);

        let iter_ty = self.infer_static_call_with_tys(
            iter_fn,
            StaticPrefix::None,
            vec![iterable_ty],
            Some(f.iter_call_id),
            f.span.clone(),
        )?;
        let iter_ty = self.apply_ty(iter_ty);
        self.exprs.insert(f.iter_call_id, iter_ty.clone());

        let opt_ty = self.infer_static_call_with_tys(
            next_fn,
            StaticPrefix::None,
            vec![iter_ty],
            Some(f.next_call_id),
            f.span.clone(),
        )?;
        self.exprs.insert(f.next_call_id, opt_ty.clone());

        // `Option[要素]` の要素がループ変数の型。
        let item_ty = Ty::new(self.fresh(), f.span.clone());
        self.unify(
            Ty::new(
                TyKind::Defined(DefinedTy {
                    def_id: option_def_id,
                    genargs: vec![item_ty.clone()],
                }),
                f.span.clone(),
            ),
            opt_ty,
        )?;
        let item_ty = self.apply_ty(item_ty);
        self.tctx
            .hir
            .deps_recorder
            .borrow_mut()
            .depends_on_ty(&item_ty);
        self.vars.insert(f.var, item_ty);

        // `Some` の位置とフィールド名。MIR の構築が判別値の比較と取り出しに使う。
        let enum_def =
            self.tctx
                .get_enum_definition(&option_def_id)
                .ok_or(TyError::MissingLangItem {
                    item: LangItem::Option,
                })?;
        let interner = self.tctx.interner.borrow();
        let (index, some) = enum_def
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| interner.get_str(&v.name.id) == Some("Some"))
            .ok_or(TyError::MissingLangItem {
                item: LangItem::Option,
            })?;
        let resolved = biwac_hir::ForResolved {
            iter_fn,
            next_fn,
            some: ResolvedVariant {
                enum_def_id: option_def_id,
                index: index as u32,
                field_names: some.fields.iter().map(|(f, _)| f.id).collect(),
            },
        };
        drop(interner);
        let _ = f.resolved.set(resolved);

        self.infer_block_stmt(&f.stmts)?;
        Ok(())
    }

    fn infer_block_stmt(&mut self, block: &BlockStmt) -> TyResult<Option<Ty>> {
        let mut opt_ty = None;
        for stmt in &block.stmts {
            let t = self.infer_stmt(stmt)?;

            if t.is_some() {
                opt_ty = t;
            }

            // TODO: warn unreachable code after return
        }

        Ok(opt_ty)
    }
}

/// 構造体のメンバの型に現れるジェネリック型を、実際の型引数で置き換える。
///
/// メンバの型が型引数そのもの (`props: P`) とは限らず、
/// `chara: Character[P]` のように別の型の引数として現れることがあるので、
/// 型の中を再帰的に辿る。
fn substitute_struct_gens(ty: &Ty, params: &[GenDefId], args: &[Ty]) -> Ty {
    let kind = match &ty.kind {
        TyKind::Gen(gid) => {
            let idx = params
                .iter()
                .position(|g| g == gid)
                .expect("compiler bug: undefined generic type found in struct member");

            if params.len() != args.len() {
                panic!("compiler bug: generic argument length mismatched")
            }

            return Ty::new(args[idx].kind.clone(), ty.span.clone());
        }
        TyKind::Defined(dt) => TyKind::Defined(DefinedTy {
            def_id: dt.def_id,
            genargs: dt
                .genargs
                .iter()
                .map(|g| substitute_struct_gens(g, params, args))
                .collect(),
        }),
        TyKind::Fn(fty) => TyKind::Fn(FnTy {
            args: fty
                .args
                .iter()
                .map(|a| substitute_struct_gens(a, params, args))
                .collect(),
            rty: Box::new(substitute_struct_gens(&fty.rty, params, args)),
            genargs: fty.genargs.clone(),
            variadic: fty.variadic,
        }),
        _ => ty.kind.clone(),
    };

    Ty::new(kind, ty.span.clone())
}

/// 呼び出し位置に書かれた self 型を単一化に使ってよいか。
///
/// 使えないのは、書かれた型が**まだ型引数を伴っていない**場合である。
/// 呼び出し位置に型引数を書く構文が無いので、
///
/// ```text
/// Character::new(..)   // self_ty = Character (型引数なし)
/// Vec::new()           // self_ty = Vec       (型引数なし)
/// ```
///
/// のように、エイリアスを経由しないと `genargs` は空のままになる。
/// これをシグネチャ側の `Character[P]` と単一化しようとすると
/// 型引数の個数が合わずに落ちるので、そのときは混ぜずに
/// 引数から推論する従来どおりの動きにする。
///
/// また `type PairIntT[T] = Pair[Int, T];` のように
/// エイリアス自身が型引数を取る場合、展開しても `Gen` が残る。
/// `Gen` は型定義の中にしか現れてはいけないので、これも除く。
fn call_site_self_ty_is_usable(sign_self_ty: &Ty, call_site_self_ty: &Ty) -> bool {
    let (TyKind::Defined(sign), TyKind::Defined(site)) =
        (&sign_self_ty.kind, &call_site_self_ty.kind)
    else {
        return false;
    };

    sign.def_id == site.def_id
        && sign.genargs.len() == site.genargs.len()
        && !contains_gen(&call_site_self_ty.kind)
}

/// 型の中にジェネリック引数・型変数・射影が無い `dyn Trait` か。
///
/// 変換先として使えるのは、型が決まっている `dyn` だけである。
fn is_closed_dyn(tk: &TyKind) -> bool {
    fn closed(tk: &TyKind) -> bool {
        match tk {
            TyKind::Gen(_) | TyKind::LocGen(_) | TyKind::Infer(_) | TyKind::Proj(_) => false,
            TyKind::Defined(dt) => dt.genargs.iter().all(|g| closed(&g.kind)),
            TyKind::Fn(f) => f.args.iter().all(|a| closed(&a.kind)) && closed(&f.rty.kind),
            TyKind::Dyn(d) => d.genargs.iter().all(|g| closed(&g.kind)),
            TyKind::Int | TyKind::Uint | TyKind::Float | TyKind::Bool | TyKind::Void => true,
        }
    }
    matches!(tk, TyKind::Dyn(_)) && closed(tk)
}

/// 可変長引数の列の型 `VarArgs[T]` の `T`。
fn varargs_elem(ty: &Ty) -> Option<Ty> {
    match &ty.kind {
        TyKind::Defined(dt) if dt.genargs.len() == 1 => Some(dt.genargs[0].clone()),
        _ => None,
    }
}

/// 可変長のシグニチャの、可変長引数の要素の型。
fn sign_varargs_elem(sign: &FnSignature) -> Option<Ty> {
    if !sign.variadic {
        return None;
    }
    sign.args.last().and_then(|a| varargs_elem(&a.ty))
}

fn contains_gen(tk: &TyKind) -> bool {
    match tk {
        TyKind::Gen(_) => true,
        TyKind::Defined(defined_ty) => defined_ty.genargs.iter().any(|g| contains_gen(&g.kind)),
        TyKind::Fn(fty) => {
            fty.args.iter().any(|a| contains_gen(&a.kind)) || contains_gen(&fty.rty.kind)
        }
        TyKind::Dyn(d) => d.genargs.iter().any(|g| contains_gen(&g.kind)),
        _ => false,
    }
}

fn occurs(v: &TyVar, tk: &TyKind) -> bool {
    match &tk {
        TyKind::Infer(i) => match i {
            InferTy::Var(v2) => v == v2,
            InferTy::Unknown => false, // WARN: really?
        },
        TyKind::Fn(f) => f.args.iter().any(|a| occurs(v, &a.kind)) || occurs(v, &f.rty.kind),
        TyKind::Dyn(d) => d.genargs.iter().any(|g| occurs(v, &g.kind)),
        _ => false,
    }
}

fn min_of_ty(t1: &Option<Ty>, t2: &Option<Ty>) -> TyResult<Option<Ty>> {
    match (t1, t2) {
        (None, _) => Ok(None),
        (_, None) => Ok(None),
        (Some(x), Some(y)) => {
            if x == y {
                Ok(Some(x.clone()))
            } else {
                Err(TyError::TypeConfliced {
                    t1: Box::new(x.clone()),
                    t2: Box::new(y.clone()),
                })
            }
        }
    }
}

impl<'a> TyCtx<'a> {
    fn infer_fn_body(&self, fn_body: &FnBody, fn_signature: &FnSignature) -> TyResult<TyInfo> {
        // trait 越しのメソッド解決は「その関数が置かれているモジュールで
        // どの trait が import されているか」で決まるので、
        // シグニチャの span からモジュールを引いて持ち回る。
        let genarg_bounds: HashMap<LocalGenDefId, Vec<TraitCond>> = fn_signature
            .all_genargs()
            .filter(|g| !g.bounds.is_empty())
            .map(|g| (g.def_id, g.bounds.clone()))
            .collect();

        let mut fctx = FnTyCtx::new(
            self,
            fn_signature.rty.clone(),
            fn_signature.span.module(),
            genarg_bounds,
        );

        // シグネチャに現れる型は codegen が型注釈として出力するため、
        // 外部パッケージのものは import が必要になる。
        {
            let mut deps = self.hir.deps_recorder.borrow_mut();
            // メソッドなら第一引数が `self` である。
            for arg in &fn_signature.args {
                deps.depends_on_ty(&arg.ty);
            }
            deps.depends_on_ty(&fn_signature.rty);
        }

        // `let x: T` の型注釈 (書かれていないものは `Infer` で、突き合わせない)。
        fctx.annotations = fn_body
            .vars
            .iter()
            .filter(|(_, v)| !matches!(v.ty.kind, TyKind::Infer(_)))
            .map(|(id, v)| (*id, v.ty.clone()))
            .collect();

        // 引数を決定済みの型として文脈に記録
        // メソッドなら第一引数が `self` (`VarId::SELF_VARIABLE`) である
        for arg in &fn_signature.args {
            fctx.vars.insert(arg.var_id, arg.ty.clone());
        }

        // 式で終わっている場合、その式の型が戻り値の型と一致することを検査すれば良い
        // 文のみの場合、最後の文のすべての分岐でreturn文があり、正しい型を返していることを検査する必要がある
        // 文は
        // - 基本的にVoidを返すものとし、
        // - return文はその式の型、
        // - 分岐文はすべての分岐で一致すればその型、そうでなければNoneとする
        // これにより、最後の文の型の一致を検査可能になる
        // また、早期returnの型を検査するために、TyCtxに戻り値の型を含める
        let mut stmt_last_ty = None;
        for stmt in &fn_body.stmts {
            stmt_last_ty = fctx.infer_stmt(stmt)?;
        }

        // 最後の式があれば検査
        // 戻り値の型の一致を検査
        if let Some(expr) = &fn_body.expr {
            // 単一化の第 1 引数は「要求されている側」に揃えている。
            // 型が食い違ったときの診断が
            // 「`宣言した戻り値` のはずが `実際の型` だった」の向きになる。
            let rty = fctx.infer_expr(expr)?;
            fctx.coerce_to(fctx.rty.clone(), expr.id, rty, expr.span())?;
        } else if let Some(rty) = stmt_last_ty {
            fctx.unify(fctx.rty.clone(), rty)?;
        } else if fctx.rty.kind != TyKind::Void {
            return Err(TyError::ReturnTypeRequired {
                rty: Box::new(fctx.rty),
            });
        };

        // 型が決まらなかった整数リテラルは `Int` にする。
        // 制限の宿題と演算子の検査は具体的な型を要るので、その前に済ませる。
        fctx.default_int_vars();

        // 基がまだ型変数だった射影との等式を、基が決まった今の型で突き合わせる。
        fctx.solve_deferred_projections()?;

        // 積んでおいた制限の宿題を解く。
        //
        // 呼び出し位置ではまだ型変数だったものが、ここでは決まっている。
        fctx.solve_obligations()?;

        // trait object への変換の宿題 (元の型がその trait を実装しているか)。
        fctx.solve_coercions()?;

        // 演算子を適用した時点では型変数だった型を、決まった型で検査し直す。
        fctx.check_deferred_operators()?;

        // 記録した型に残っている型変数を、最後にまとめて解く。
        let expr_tys: HashMap<_, Ty> = fctx
            .exprs
            .iter()
            .map(|(id, ty)| (*id, fctx.resolve_ty(ty)))
            .collect();
        let var_tys: HashMap<VarId, Ty> = fctx
            .vars
            .iter()
            .map(|(id, ty)| (*id, fctx.resolve_ty(ty)))
            .collect();

        // それでも型変数が残っているものは、型がどこからも決まらなかった。
        // 後段 (MIR) には具体的な型が要るので、ここで位置を付けて報告する。
        // 報告する 1 つはソース上で最も前にあるものにする (決定的にするため)。
        if let Some(ty) = expr_tys
            .values()
            .chain(var_tys.values())
            .filter(|ty| contains_infer(&ty.kind))
            .min_by_key(|ty| (ty.span.begin(), ty.span.end()))
        {
            return Err(TyError::TypeNotInferable {
                ty: Box::new(ty.clone()),
            });
        }
        let call_genargs = fctx
            .call_genargs
            .iter()
            .map(|(id, assigns)| {
                (
                    *id,
                    assigns
                        .iter()
                        .map(|(lgid, ty)| (*lgid, fctx.resolve_ty(ty)))
                        .collect(),
                )
            })
            .collect();

        let call_trait_genargs: HashMap<ExprId, Vec<Ty>> = fctx
            .call_trait_genargs
            .iter()
            .map(|(id, tys)| (*id, tys.iter().map(|ty| fctx.resolve_ty(ty)).collect()))
            .collect();

        // trait のジェネリック引数が決まらなかった (`let x = w.into();`)。
        // どの impl を呼ぶか選べないので、型注釈を求める。
        if let Some(ty) = call_trait_genargs
            .values()
            .flatten()
            .filter(|ty| contains_infer(&ty.kind))
            .min_by_key(|ty| (ty.span.begin(), ty.span.end()))
        {
            return Err(TyError::TypeNotInferable {
                ty: Box::new(ty.clone()),
            });
        }

        let coercions = fctx
            .coercions
            .iter()
            .map(|(id, ty)| (*id, fctx.resolve_ty(ty)))
            .collect();

        Ok(TyInfo {
            expr_tys,
            var_tys,
            call_genargs,
            call_trait_genargs,
            coercions,
        })
    }

    /// 型推論を走らせる。
    ///
    /// エラーは [`TyErrorReport`] に包んで返す。
    /// `TyError` は `Ty` を持つが、型の名前は HIR と依存メタデータからしか
    /// 辿れないので、`self` が生きているここで引いておく必要がある。
    pub fn infer(mut self) -> Result<Hir, Box<TyErrorReport>> {
        match self.infer_inner() {
            Ok(()) => Ok(self.hir),
            Err(e) => Err(Box::new(self.report(e))),
        }
    }

    /// trait impl の関連型の定義 (`type Iter = X;`) が、宣言の制限 (`type Iter: Iterator;`) を満たすか。
    ///
    /// 定義が具体の型ならその型の trait impl があるか、impl ブロックのジェネリック引数なら
    /// その引数に同じ制限が付いているかを見る。射影など、ここで判断できない形は通す (単相化が最後に検査する)。
    fn check_assoc_ty_bounds(&self) -> TyResult<()> {
        let env = self.trait_env(biwac_base::ModId::new_in_self(0), HashMap::new());
        for (ty_def_id, ty_impl) in &self.hir.tys {
            for imp in &ty_impl.trait_impls {
                if imp.assoc_tys.is_empty() {
                    continue;
                }
                let Some(trait_def) = self.get_trait_def(&imp.trait_def_id) else {
                    continue;
                };
                let self_kind = TyKind::from_prim_ty_def_id(*ty_def_id).unwrap_or_else(|| {
                    TyKind::Defined(DefinedTy {
                        def_id: *ty_def_id,
                        genargs: imp.ty_genargs.clone(),
                    })
                });
                let mut assigns: HashMap<biwac_span::GenDefId, TyKind> = HashMap::new();
                assigns.insert(trait_def.self_gen, self_kind);
                for (gid, ty) in trait_def.genargs.iter().zip(&imp.trait_genargs) {
                    assigns.insert(*gid, ty.kind.clone());
                }

                for (index, def) in &imp.assoc_tys {
                    let Some(decl) = trait_def.assoc_tys.get(*index as usize) else {
                        continue;
                    };
                    for bound in &decl.bounds {
                        let cond_genargs: Vec<Ty> = bound
                            .genargs
                            .iter()
                            .map(|t| t.clone().embody_by_gen_ty_id(&assigns))
                            .collect();
                        let ok = match &def.kind {
                            TyKind::LocGen(id) => imp.impl_genargs.iter().any(|g| {
                                g.def_id == *id
                                    && g.bounds.iter().any(|b| {
                                        b.def_id == bound.def_id
                                            && b.genargs.len() == cond_genargs.len()
                                            && b.genargs
                                                .iter()
                                                .zip(&cond_genargs)
                                                .all(|(x, y)| x.kind == y.kind)
                                    })
                            }),
                            kind if kind.def_id().is_some() => {
                                let def_genargs: &[Ty] = match kind {
                                    TyKind::Defined(dt) => &dt.genargs,
                                    _ => &[],
                                };
                                env.trait_impls_of_kind(kind).iter().any(|other| {
                                    let mut bound_map = HashMap::new();
                                    other.trait_def_id == bound.def_id
                                        && other.ty_genargs.len() == def_genargs.len()
                                        && other.trait_genargs.len() == cond_genargs.len()
                                        && other
                                            .ty_genargs
                                            .iter()
                                            .zip(def_genargs)
                                            .chain(other.trait_genargs.iter().zip(&cond_genargs))
                                            .all(|(p, a)| {
                                                match_impl_pattern(&p.kind, &a.kind, &mut bound_map)
                                            })
                                })
                            }
                            _ => true,
                        };
                        if !ok {
                            return Err(TyError::TraitBoundNotSatisfied {
                                ty: Box::new(def.clone()),
                                trait_def_id: bound.def_id,
                                span: imp.span.clone(),
                            });
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn infer_inner(&mut self) -> TyResult<()> {
        // trait impl の関連型の定義が、宣言の制限を満たすか。
        self.check_assoc_ty_bounds()?;

        // 構造体のメンバの型も codegen が型注釈として出力するため、
        // 外部パッケージのものは import が要る
        // (関数のシグネチャだけを見ていると、メンバにしか現れない型を取りこぼす)。
        {
            let mut deps = self.hir.deps_recorder.borrow_mut();
            for ty_impl in self.hir.tys.values() {
                match &ty_impl.ty_content {
                    Some(TyDefKind::Struct(struct_def)) => {
                        for member_ty in struct_def.members.values() {
                            deps.depends_on_ty(member_ty);
                        }
                    }
                    // enum も同じ。バリアントのフィールドの型が
                    // 生成コードの型注釈に出るので import が要る。
                    Some(TyDefKind::Enum(enum_def)) => {
                        for variant in &enum_def.variants {
                            for (_, ty) in &variant.fields {
                                deps.depends_on_ty(ty);
                            }
                        }
                    }
                    Some(TyDefKind::NativeTypeAlias(_)) | None => {}
                }
            }
        }

        // 普通の関数について
        // 型推論し、その結果を一時的に保持
        let mut fn_ty_infos = vec![];
        for (def_id, val) in &self.hir.vals {
            match &val {
                ValDefKind::Fn(f) => {
                    // 計算した型を記録
                    fn_ty_infos.push((*def_id, self.infer_fn_body(&f.body, &f.signature)?));
                }
                ValDefKind::NovelScene(n) => {
                    // 計算した型を記録
                    fn_ty_infos.push((*def_id, self.infer_fn_body(&n.body, &n.signature)?));
                }
                ValDefKind::Native(_) => {
                    // nothing to do
                }
            }
        }

        // 推論結果を hir に記録
        for (vid, ty_info) in fn_ty_infos {
            let val = self
                .hir
                .vals
                .get_mut(&vid)
                .expect("compiler bug: value not found");
            match val {
                ValDefKind::Fn(f) => {
                    f.expr_tys = ty_info.expr_tys;
                    f.var_tys = ty_info.var_tys;
                    f.call_genargs = ty_info.call_genargs;
                    f.call_trait_genargs = ty_info.call_trait_genargs;
                    f.coercions = ty_info.coercions;
                }
                ValDefKind::NovelScene(n) => {
                    n.expr_tys = ty_info.expr_tys;
                    n.var_tys = ty_info.var_tys;
                    n.call_genargs = ty_info.call_genargs;
                    n.call_trait_genargs = ty_info.call_trait_genargs;
                    n.coercions = ty_info.coercions;
                }
                ValDefKind::Native(_) => {
                    // nothing to do
                }
            }
        }

        // ユーザ定義型に対する実装(関連関数、メソッド)について
        // 型推論し、その結果を一時的に保持
        let mut impl_fn_ty_infos = vec![];
        for (def_id, ty_impl) in &self.hir.tys {
            for (val_name, impl_list) in &ty_impl.vals {
                for (impl_valid, impl_) in &impl_list.vals {
                    match &impl_.val_content {
                        AssocValDefKind::Fn(f) => {
                            // 計算した型を記録
                            impl_fn_ty_infos.push((
                                *def_id,
                                *val_name,
                                *impl_valid,
                                self.infer_fn_body(&f.body, &f.signature)?,
                            ));
                        }
                        AssocValDefKind::NativeFn(_) => {
                            // nothing to do
                        }
                    }
                }
            }
        }

        // 推論結果を hir に記録
        for (def_id, val_name, impl_valid, ty_info) in impl_fn_ty_infos {
            let ty_impl = self
                .hir
                .tys
                .get_mut(&def_id)
                .expect("compiler bug: value not found");
            match &mut ty_impl
                .vals
                .get_mut(&val_name)
                .unwrap()
                .vals
                .get_mut(&impl_valid)
                .unwrap()
                .val_content
            {
                AssocValDefKind::Fn(f) => {
                    f.expr_tys = ty_info.expr_tys;
                    f.var_tys = ty_info.var_tys;
                    f.call_genargs = ty_info.call_genargs;
                    f.call_trait_genargs = ty_info.call_trait_genargs;
                    f.coercions = ty_info.coercions;
                }
                AssocValDefKind::NativeFn(_) => {
                    // nothing to do
                }
            }
        }

        // 無名関数を、決まった型でトップレベルの関数に持ち上げる。
        self.lift_lambdas();

        Ok(())
    }
}

/// 型に現れるローカルなジェネリック引数を集める。
fn collect_loc_gens(ty: &Ty, out: &mut HashSet<LocalGenDefId>) {
    match &ty.kind {
        TyKind::LocGen(lgid) => {
            out.insert(*lgid);
        }
        TyKind::Defined(dt) => {
            for g in &dt.genargs {
                collect_loc_gens(g, out);
            }
        }
        TyKind::Fn(fty) => {
            for a in &fty.args {
                collect_loc_gens(a, out);
            }
            collect_loc_gens(&fty.rty, out);
        }
        TyKind::Dyn(d) => {
            for g in &d.genargs {
                collect_loc_gens(g, out);
            }
        }
        _ => {}
    }
}

/// 型変数 (`Infer`) を含むか。
fn contains_infer(kind: &TyKind) -> bool {
    match kind {
        TyKind::Infer(_) => true,
        TyKind::Defined(dt) => dt.genargs.iter().any(|g| contains_infer(&g.kind)),
        TyKind::Fn(f) => {
            f.args.iter().any(|a| contains_infer(&a.kind)) || contains_infer(&f.rty.kind)
        }
        TyKind::Proj(p) => {
            contains_infer(&p.base.kind) || p.trait_genargs.iter().any(|t| contains_infer(&t.kind))
        }
        TyKind::Dyn(d) => d.genargs.iter().any(|g| contains_infer(&g.kind)),
        _ => false,
    }
}

/// impl の対象の型・trait の型引数 (`pattern`) が `actual` に当てはまるかを見て、
/// impl ブロックのジェネリック引数に当たる型を `bound` に集める。
///
/// [`bind_impl_genargs`] と違い、`pattern` の中のジェネリック引数はすべて impl ブロックのものとみなす
/// (外部パッケージの impl は宣言の一覧を持たないため)。`actual` の中の型変数には何でも当てはまる。
fn match_impl_pattern(
    pattern: &TyKind,
    actual: &TyKind,
    bound: &mut HashMap<LocalGenDefId, TyKind>,
) -> bool {
    match (pattern, actual) {
        (TyKind::LocGen(id), _) => match bound.get(id) {
            Some(prev) => prev.is_duplicated_for_impl_genarg(actual),
            None => {
                bound.insert(*id, actual.clone());
                true
            }
        },
        (_, TyKind::Infer(_)) => true,
        (TyKind::Defined(p), TyKind::Defined(a)) => {
            p.def_id == a.def_id
                && p.genargs.len() == a.genargs.len()
                && p.genargs
                    .iter()
                    .zip(&a.genargs)
                    .all(|(p, a)| match_impl_pattern(&p.kind, &a.kind, bound))
        }
        (TyKind::Dyn(p), TyKind::Dyn(a)) => {
            p.trait_def_id == a.trait_def_id
                && p.genargs.len() == a.genargs.len()
                && p.genargs
                    .iter()
                    .zip(&a.genargs)
                    .all(|(p, a)| match_impl_pattern(&p.kind, &a.kind, bound))
        }
        _ => pattern == actual,
    }
}

/// impl の対象の型 (`pattern`。impl の型引数 `params` を含みうる) が `actual` に当てはまるかを見て、
/// impl の型引数に当たる型を `bound` に集める。
fn bind_impl_genargs(
    pattern: &TyKind,
    actual: &TyKind,
    params: &HashSet<LocalGenDefId>,
    bound: &mut HashMap<LocalGenDefId, TyKind>,
) -> bool {
    match (pattern, actual) {
        (TyKind::LocGen(id), _) if params.contains(id) => match bound.get(id) {
            Some(prev) => prev.is_duplicated_for_impl_genarg(actual),
            None => {
                bound.insert(*id, actual.clone());
                true
            }
        },
        (TyKind::Defined(p), TyKind::Defined(a)) => {
            p.def_id == a.def_id
                && p.genargs.len() == a.genargs.len()
                && p.genargs
                    .iter()
                    .zip(&a.genargs)
                    .all(|(p, a)| bind_impl_genargs(&p.kind, &a.kind, params, bound))
        }
        _ => pattern.is_duplicated_for_impl_genarg(actual),
    }
}

/// 整数リテラルの型変数が整数でない型とぶつかったときの型エラー。
///
/// 型変数のままだと診断に `_` と出てしまうので、整数リテラルの側を `Int` として見せる。
fn int_var_conflict(t1: Ty, t2: Ty) -> TyError {
    let show = |t: Ty| match t.kind {
        TyKind::Infer(_) => Ty::new(TyKind::Int, t.span),
        _ => t,
    };
    TyError::TypeConfliced {
        t1: Box::new(show(t1)),
        t2: Box::new(show(t2)),
    }
}
