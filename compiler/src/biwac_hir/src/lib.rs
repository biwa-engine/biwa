pub mod hir;

// バリアントの書き方は AST と HIR で同じものを使う。
// 依存メタデータのように biwac_ast を引かないクレートからも要るので、
// ここから再輸出しておく。
pub use biwac_ast::VariantShape;

pub use crate::hir::{
    DefinedTyImpl, Hir, Reexport, SceneChainDef, TyExistence, TyTraitImpl,
    TyValImplGenargsContentPair, TyValImplList,
    symbols::{
        Ident,
        expressions::{
            BinaryExpr, BlockExpr, Call, CallTarget, CastExpr, Expr, ExprId, ExprVal, FieldBinding,
            IfExpr, Lambda, LambdaArg, Literal, MatchExpr, MatchExprArm, MemberAccess,
            MethodTarget, Pattern, PatternFields, Primary, ResolvedVariant, StructLiteral,
            UnaryExpr, VarArgsPass, VarIdKind, Variable, VariantCtor, VariantCtorFields,
            VariantPattern,
        },
        globals::{
            AssocValDefKind, DecledArg, EnumDef, FnArgDecl, FnBody, FnDef, FnSignature, GenArgDef,
            NativeCode, NativeFnArgDecl, NativeFnDef, NativeTypeAliasDef, NovelSceneDef, StructDef,
            TraitAssocOwner, TraitAssocTyDef, TraitCond, TraitDef, TraitItemDef, TyDefKind,
            TypeAliasDef, ValDefKind, VariantDef, VariantOwner,
        },
        statements::{
            AssignStmt, BlockStmt, DecledVar, ExprStmt, ForResolved, ForStmt, IfStmt, MatchStmt,
            MatchStmtArm, NovelSyscallStmt, ReturnStmt, Stmt, VarDecl, WhileStmt,
        },
        visibility::{DeclaredVisibility, Visibility, VisibilityScope},
    },
    types::{
        DefinedTy, DynTy, FnTy, InferTy, ProjTy, Ty, TyKind, TyVar, genargs_overlap,
        genargs_overlap_with,
    },
};
