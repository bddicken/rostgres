/*-------------------------------------------------------------------------
 *
 * nodeFuncs.rs
 *		Various general-purpose manipulations of Node trees
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/nodeFuncs.rs
 *
 * Ported from nodeFuncs.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::mem::size_of;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(exprType(_));
pg_check_decl!(exprTypmod(_));
pg_check_decl!(exprIsLengthCoercion(_, _));
pg_check_decl!(applyRelabelType(_, _, _, _, _, _, _));
pg_check_decl!(relabel_to_typmod(_, _));
pg_check_decl!(strip_implicit_coercions(_));
pg_check_decl!(expression_returns_set(_));
pg_check_decl!(exprCollation(_));
pg_check_decl!(exprInputCollation(_));
pg_check_decl!(exprSetCollation(_, _));
pg_check_decl!(exprSetInputCollation(_, _));
pg_check_decl!(exprLocation(_));
pg_check_decl!(fix_opfuncids(_));
pg_check_decl!(set_opfuncid(_));
pg_check_decl!(set_sa_opfuncid(_));
pg_check_decl!(check_functions_in_node(_, _, _));
pg_check_decl!(expression_tree_walker_impl(_, _, _));
pg_check_decl!(query_tree_walker_impl(_, _, _, _));
pg_check_decl!(range_table_walker_impl(_, _, _, _));
pg_check_decl!(range_table_entry_walker_impl(_, _, _, _));
pg_check_decl!(expression_tree_mutator_impl(_, _, _));
pg_check_decl!(query_tree_mutator_impl(_, _, _, _));
pg_check_decl!(range_table_mutator_impl(_, _, _, _));
pg_check_decl!(query_or_expression_tree_walker_impl(_, _, _, _));
pg_check_decl!(query_or_expression_tree_mutator_impl(_, _, _, _));
pg_check_decl!(raw_expression_tree_walker_impl(_, _, _));
pg_check_decl!(planstate_tree_walker_impl(_, _, _));

/*
 *	exprType -
 *	  returns the Oid of the type of the expression's result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprType(expr: *const Node) -> Oid {
    pg_func!(exprType);
    let mut type_: Oid;

    if expr.is_null() {
        return InvalidOid;
    }

    match nodeTag(expr) {
        T_Var => {
            type_ = (*(expr as *const Var)).vartype;
        }
        T_Const => {
            type_ = (*(expr as *const Const)).consttype;
        }
        T_Param => {
            type_ = (*(expr as *const Param)).paramtype;
        }
        T_Aggref => {
            type_ = (*(expr as *const Aggref)).aggtype;
        }
        T_GroupingFunc => {
            type_ = INT4OID as Oid;
        }
        T_WindowFunc => {
            type_ = (*(expr as *const WindowFunc)).wintype;
        }
        T_MergeSupportFunc => {
            type_ = (*(expr as *const MergeSupportFunc)).msftype;
        }
        T_SubscriptingRef => {
            type_ = (*(expr as *const SubscriptingRef)).refrestype;
        }
        T_FuncExpr => {
            type_ = (*(expr as *const FuncExpr)).funcresulttype;
        }
        T_NamedArgExpr => {
            type_ = exprType((*(expr as *const NamedArgExpr)).arg as *mut Node);
        }
        T_OpExpr => {
            type_ = (*(expr as *const OpExpr)).opresulttype;
        }
        T_DistinctExpr => {
            type_ = (*(expr as *const DistinctExpr)).opresulttype;
        }
        T_NullIfExpr => {
            type_ = (*(expr as *const NullIfExpr)).opresulttype;
        }
        T_ScalarArrayOpExpr => {
            type_ = BOOLOID as Oid;
        }
        T_BoolExpr => {
            type_ = BOOLOID as Oid;
        }
        T_SubLink => {
            let sublink: *const SubLink = expr as *const SubLink;

            if (*sublink).subLinkType == EXPR_SUBLINK || (*sublink).subLinkType == ARRAY_SUBLINK {
                /* get the type of the subselect's first target column */
                let qtree: *mut Query = (*sublink).subselect as *mut Query;
                let tent: *mut TargetEntry;

                if qtree.is_null() || !IsA(qtree, T_Query) {
                    elog!(ERROR, "cannot get type for untransformed sublink");
                }
                tent = linitial_node::<TargetEntry>(T_TargetEntry, (*qtree).targetList);
                Assert!(!(*tent).resjunk);
                type_ = exprType((*tent).expr as *mut Node);
                if (*sublink).subLinkType == ARRAY_SUBLINK {
                    type_ = get_promoted_array_type(type_);
                    if !OidIsValid(type_) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_UNDEFINED_OBJECT),
                            errmsg!(
                                "could not find array type for data type %s",
                                format_type_be(exprType((*tent).expr as *mut Node))
                            )
                        );
                    }
                }
            } else if (*sublink).subLinkType == MULTIEXPR_SUBLINK {
                /* MULTIEXPR is always considered to return RECORD */
                type_ = RECORDOID as Oid;
            } else {
                /* for all other sublink types, result is boolean */
                type_ = BOOLOID as Oid;
            }
        }
        T_SubPlan => {
            let subplan: *const SubPlan = expr as *const SubPlan;

            if (*subplan).subLinkType == EXPR_SUBLINK || (*subplan).subLinkType == ARRAY_SUBLINK {
                /* get the type of the subselect's first target column */
                type_ = (*subplan).firstColType;
                if (*subplan).subLinkType == ARRAY_SUBLINK {
                    type_ = get_promoted_array_type(type_);
                    if !OidIsValid(type_) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_UNDEFINED_OBJECT),
                            errmsg!(
                                "could not find array type for data type %s",
                                format_type_be((*subplan).firstColType)
                            )
                        );
                    }
                }
            } else if (*subplan).subLinkType == MULTIEXPR_SUBLINK {
                /* MULTIEXPR is always considered to return RECORD */
                type_ = RECORDOID as Oid;
            } else {
                /* for all other subplan types, result is boolean */
                type_ = BOOLOID as Oid;
            }
        }
        T_AlternativeSubPlan => {
            let asplan: *const AlternativeSubPlan = expr as *const AlternativeSubPlan;

            /* subplans should all return the same thing */
            type_ = exprType(*linitial((*asplan).subplans) as *mut Node);
        }
        T_FieldSelect => {
            type_ = (*(expr as *const FieldSelect)).resulttype;
        }
        T_FieldStore => {
            type_ = (*(expr as *const FieldStore)).resulttype;
        }
        T_RelabelType => {
            type_ = (*(expr as *const RelabelType)).resulttype;
        }
        T_CoerceViaIO => {
            type_ = (*(expr as *const CoerceViaIO)).resulttype;
        }
        T_ArrayCoerceExpr => {
            type_ = (*(expr as *const ArrayCoerceExpr)).resulttype;
        }
        T_ConvertRowtypeExpr => {
            type_ = (*(expr as *const ConvertRowtypeExpr)).resulttype;
        }
        T_CollateExpr => {
            type_ = exprType((*(expr as *const CollateExpr)).arg as *mut Node);
        }
        T_CaseExpr => {
            type_ = (*(expr as *const CaseExpr)).casetype;
        }
        T_CaseTestExpr => {
            type_ = (*(expr as *const CaseTestExpr)).typeId;
        }
        T_ArrayExpr => {
            type_ = (*(expr as *const ArrayExpr)).array_typeid;
        }
        T_RowExpr => {
            type_ = (*(expr as *const RowExpr)).row_typeid;
        }
        T_RowCompareExpr => {
            type_ = BOOLOID as Oid;
        }
        T_CoalesceExpr => {
            type_ = (*(expr as *const CoalesceExpr)).coalescetype;
        }
        T_MinMaxExpr => {
            type_ = (*(expr as *const MinMaxExpr)).minmaxtype;
        }
        T_SQLValueFunction => {
            type_ = (*(expr as *const SQLValueFunction)).type_;
        }
        T_XmlExpr => {
            if (*(expr as *const XmlExpr)).op == IS_DOCUMENT {
                type_ = BOOLOID as Oid;
            } else if (*(expr as *const XmlExpr)).op == IS_XMLSERIALIZE {
                type_ = TEXTOID as Oid;
            } else {
                type_ = XMLOID as Oid;
            }
        }
        T_JsonValueExpr => {
            let jve: *const JsonValueExpr = expr as *const JsonValueExpr;

            type_ = exprType((*jve).formatted_expr as *mut Node);
        }
        T_JsonConstructorExpr => {
            type_ = (*(*(expr as *const JsonConstructorExpr)).returning).typid;
        }
        T_JsonIsPredicate => {
            type_ = BOOLOID as Oid;
        }
        T_JsonExpr => {
            let jexpr: *const JsonExpr = expr as *const JsonExpr;

            type_ = (*(*jexpr).returning).typid;
        }
        T_JsonBehavior => {
            let behavior: *const JsonBehavior = expr as *const JsonBehavior;

            type_ = exprType((*behavior).expr);
        }
        T_NullTest => {
            type_ = BOOLOID as Oid;
        }
        T_BooleanTest => {
            type_ = BOOLOID as Oid;
        }
        T_CoerceToDomain => {
            type_ = (*(expr as *const CoerceToDomain)).resulttype;
        }
        T_CoerceToDomainValue => {
            type_ = (*(expr as *const CoerceToDomainValue)).typeId;
        }
        T_SetToDefault => {
            type_ = (*(expr as *const SetToDefault)).typeId;
        }
        T_CurrentOfExpr => {
            type_ = BOOLOID as Oid;
        }
        T_NextValueExpr => {
            type_ = (*(expr as *const NextValueExpr)).typeId;
        }
        T_InferenceElem => {
            let n: *const InferenceElem = expr as *const InferenceElem;

            type_ = exprType((*n).expr);
        }
        T_ReturningExpr => {
            type_ = exprType((*(expr as *const ReturningExpr)).retexpr as *mut Node);
        }
        T_PlaceHolderVar => {
            type_ = exprType((*(expr as *const PlaceHolderVar)).phexpr as *mut Node);
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(expr) as c_int);
            /* type = InvalidOid; keep compiler quiet */
        }
    }
    type_
}

/*
 *	exprTypmod -
 *	  returns the type-specific modifier of the expression's result type,
 *	  if it can be determined.  In many cases, it can't and we return -1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprTypmod(expr: *const Node) -> int32 {
    pg_func!(exprTypmod);
    if expr.is_null() {
        return -1;
    }

    match nodeTag(expr) {
        T_Var => {
            return (*(expr as *const Var)).vartypmod;
        }
        T_Const => {
            return (*(expr as *const Const)).consttypmod;
        }
        T_Param => {
            return (*(expr as *const Param)).paramtypmod;
        }
        T_SubscriptingRef => {
            return (*(expr as *const SubscriptingRef)).reftypmod;
        }
        T_FuncExpr => {
            let mut coercedTypmod: int32 = 0;

            /* Be smart about length-coercion functions... */
            if exprIsLengthCoercion(expr, &raw mut coercedTypmod) {
                return coercedTypmod;
            }
        }
        T_NamedArgExpr => {
            return exprTypmod((*(expr as *const NamedArgExpr)).arg as *mut Node);
        }
        T_NullIfExpr => {
            /*
             * Result is either first argument or NULL, so we can report
             * first argument's typmod if known.
             */
            let nexpr: *const NullIfExpr = expr as *const NullIfExpr;

            return exprTypmod(*linitial((*nexpr).args) as *mut Node);
        }
        T_SubLink => {
            let sublink: *const SubLink = expr as *const SubLink;

            if (*sublink).subLinkType == EXPR_SUBLINK || (*sublink).subLinkType == ARRAY_SUBLINK {
                /* get the typmod of the subselect's first target column */
                let qtree: *mut Query = (*sublink).subselect as *mut Query;
                let tent: *mut TargetEntry;

                if qtree.is_null() || !IsA(qtree, T_Query) {
                    elog!(ERROR, "cannot get type for untransformed sublink");
                }
                tent = linitial_node::<TargetEntry>(T_TargetEntry, (*qtree).targetList);
                Assert!(!(*tent).resjunk);
                return exprTypmod((*tent).expr as *mut Node);
                /* note we don't need to care if it's an array */
            }
            /* otherwise, result is RECORD or BOOLEAN, typmod is -1 */
        }
        T_SubPlan => {
            let subplan: *const SubPlan = expr as *const SubPlan;

            if (*subplan).subLinkType == EXPR_SUBLINK || (*subplan).subLinkType == ARRAY_SUBLINK {
                /* get the typmod of the subselect's first target column */
                /* note we don't need to care if it's an array */
                return (*subplan).firstColTypmod;
            }
            /* otherwise, result is RECORD or BOOLEAN, typmod is -1 */
        }
        T_AlternativeSubPlan => {
            let asplan: *const AlternativeSubPlan = expr as *const AlternativeSubPlan;

            /* subplans should all return the same thing */
            return exprTypmod(*linitial((*asplan).subplans) as *mut Node);
        }
        T_FieldSelect => {
            return (*(expr as *const FieldSelect)).resulttypmod;
        }
        T_RelabelType => {
            return (*(expr as *const RelabelType)).resulttypmod;
        }
        T_ArrayCoerceExpr => {
            return (*(expr as *const ArrayCoerceExpr)).resulttypmod;
        }
        T_CollateExpr => {
            return exprTypmod((*(expr as *const CollateExpr)).arg as *mut Node);
        }
        T_CaseExpr => {
            /*
             * If all the alternatives agree on type/typmod, return that
             * typmod, else use -1
             */
            let cexpr: *const CaseExpr = expr as *const CaseExpr;
            let casetype: Oid = (*cexpr).casetype;
            let typmod: int32;
            let mut arg: *mut ListCell;

            if (*cexpr).defresult.is_null() {
                return -1;
            }
            if exprType((*cexpr).defresult as *mut Node) != casetype {
                return -1;
            }
            typmod = exprTypmod((*cexpr).defresult as *mut Node);
            if typmod < 0 {
                return -1; /* no point in trying harder */
            }
            foreach!(arg, (*cexpr).args, {
                let w: *mut CaseWhen = lfirst_node::<CaseWhen>(T_CaseWhen, arg);

                if exprType((*w).result as *mut Node) != casetype {
                    return -1;
                }
                if exprTypmod((*w).result as *mut Node) != typmod {
                    return -1;
                }
            });
            return typmod;
        }
        T_CaseTestExpr => {
            return (*(expr as *const CaseTestExpr)).typeMod;
        }
        T_ArrayExpr => {
            /*
             * If all the elements agree on type/typmod, return that
             * typmod, else use -1
             */
            let arrayexpr: *const ArrayExpr = expr as *const ArrayExpr;
            let commontype: Oid;
            let typmod: int32;
            let mut elem: *mut ListCell;

            if (*arrayexpr).elements.is_null() {
                return -1;
            }
            typmod = exprTypmod(*linitial((*arrayexpr).elements) as *mut Node);
            if typmod < 0 {
                return -1; /* no point in trying harder */
            }
            if (*arrayexpr).multidims {
                commontype = (*arrayexpr).array_typeid;
            } else {
                commontype = (*arrayexpr).element_typeid;
            }
            foreach!(elem, (*arrayexpr).elements, {
                let e: *mut Node = *lfirst(elem) as *mut Node;

                if exprType(e) != commontype {
                    return -1;
                }
                if exprTypmod(e) != typmod {
                    return -1;
                }
            });
            return typmod;
        }
        T_CoalesceExpr => {
            /*
             * If all the alternatives agree on type/typmod, return that
             * typmod, else use -1
             */
            let cexpr: *const CoalesceExpr = expr as *const CoalesceExpr;
            let coalescetype: Oid = (*cexpr).coalescetype;
            let typmod: int32;
            let mut arg: *mut ListCell;

            if exprType(*linitial((*cexpr).args) as *mut Node) != coalescetype {
                return -1;
            }
            typmod = exprTypmod(*linitial((*cexpr).args) as *mut Node);
            if typmod < 0 {
                return -1; /* no point in trying harder */
            }
            for_each_from!(arg, (*cexpr).args, 1, {
                let e: *mut Node = *lfirst(arg) as *mut Node;

                if exprType(e) != coalescetype {
                    return -1;
                }
                if exprTypmod(e) != typmod {
                    return -1;
                }
            });
            return typmod;
        }
        T_MinMaxExpr => {
            /*
             * If all the alternatives agree on type/typmod, return that
             * typmod, else use -1
             */
            let mexpr: *const MinMaxExpr = expr as *const MinMaxExpr;
            let minmaxtype: Oid = (*mexpr).minmaxtype;
            let typmod: int32;
            let mut arg: *mut ListCell;

            if exprType(*linitial((*mexpr).args) as *mut Node) != minmaxtype {
                return -1;
            }
            typmod = exprTypmod(*linitial((*mexpr).args) as *mut Node);
            if typmod < 0 {
                return -1; /* no point in trying harder */
            }
            for_each_from!(arg, (*mexpr).args, 1, {
                let e: *mut Node = *lfirst(arg) as *mut Node;

                if exprType(e) != minmaxtype {
                    return -1;
                }
                if exprTypmod(e) != typmod {
                    return -1;
                }
            });
            return typmod;
        }
        T_SQLValueFunction => {
            return (*(expr as *const SQLValueFunction)).typmod;
        }
        T_JsonValueExpr => {
            return exprTypmod((*(expr as *const JsonValueExpr)).formatted_expr as *mut Node);
        }
        T_JsonConstructorExpr => {
            return (*(*(expr as *const JsonConstructorExpr)).returning).typmod;
        }
        T_JsonExpr => {
            let jexpr: *const JsonExpr = expr as *const JsonExpr;

            return (*(*jexpr).returning).typmod;
        }
        T_JsonBehavior => {
            let behavior: *const JsonBehavior = expr as *const JsonBehavior;

            return exprTypmod((*behavior).expr);
        }
        T_CoerceToDomain => {
            return (*(expr as *const CoerceToDomain)).resulttypmod;
        }
        T_CoerceToDomainValue => {
            return (*(expr as *const CoerceToDomainValue)).typeMod;
        }
        T_SetToDefault => {
            return (*(expr as *const SetToDefault)).typeMod;
        }
        T_ReturningExpr => {
            return exprTypmod((*(expr as *const ReturningExpr)).retexpr as *mut Node);
        }
        T_PlaceHolderVar => {
            return exprTypmod((*(expr as *const PlaceHolderVar)).phexpr as *mut Node);
        }
        _ => {}
    }
    -1
}

/*
 * exprIsLengthCoercion
 *		Detect whether an expression tree is an application of a datatype's
 *		typmod-coercion function.  Optionally extract the result's typmod.
 *
 * If coercedTypmod is not NULL, the typmod is stored there if the expression
 * is a length-coercion function, else -1 is stored there.
 *
 * Note that a combined type-and-length coercion will be treated as a
 * length coercion by this routine.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprIsLengthCoercion(
    expr: *const Node,
    coercedTypmod: *mut int32,
) -> bool {
    if !coercedTypmod.is_null() {
        *coercedTypmod = -1; /* default result on failure */
    }

    /*
     * Scalar-type length coercions are FuncExprs, array-type length coercions
     * are ArrayCoerceExprs
     */
    if !expr.is_null() && IsA(expr, T_FuncExpr) {
        let func: *const FuncExpr = expr as *const FuncExpr;
        let nargs: c_int;
        let second_arg: *mut Const;

        /*
         * If it didn't come from a coercion context, reject.
         */
        if (*func).funcformat != COERCE_EXPLICIT_CAST && (*func).funcformat != COERCE_IMPLICIT_CAST
        {
            return false;
        }

        /*
         * If it's not a two-argument or three-argument function with the
         * second argument being an int4 constant, it can't have been created
         * from a length coercion (it must be a type coercion, instead).
         */
        nargs = list_length((*func).args);
        if nargs < 2 || nargs > 3 {
            return false;
        }

        second_arg = *lsecond((*func).args) as *mut Const;
        if !IsA(second_arg, T_Const)
            || (*second_arg).consttype != INT4OID as Oid
            || (*second_arg).constisnull
        {
            return false;
        }

        /*
         * OK, it is indeed a length-coercion function.
         */
        if !coercedTypmod.is_null() {
            *coercedTypmod = DatumGetInt32((*second_arg).constvalue);
        }

        return true;
    }

    if !expr.is_null() && IsA(expr, T_ArrayCoerceExpr) {
        let acoerce: *const ArrayCoerceExpr = expr as *const ArrayCoerceExpr;

        /* It's not a length coercion unless there's a nondefault typmod */
        if (*acoerce).resulttypmod < 0 {
            return false;
        }

        /*
         * OK, it is indeed a length-coercion expression.
         */
        if !coercedTypmod.is_null() {
            *coercedTypmod = (*acoerce).resulttypmod;
        }

        return true;
    }

    false
}

/*
 * applyRelabelType
 *		Add a RelabelType node if needed to make the expression expose
 *		the specified type, typmod, and collation.
 *
 * This is primarily intended to be used during planning.  Therefore, it must
 * maintain the post-eval_const_expressions invariants that there are not
 * adjacent RelabelTypes, and that the tree is fully const-folded (hence,
 * we mustn't return a RelabelType atop a Const).  If we do find a Const,
 * we'll modify it in-place if "overwrite_ok" is true; that should only be
 * passed as true if caller knows the Const is newly generated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn applyRelabelType(
    mut arg: *mut Node,
    rtype: Oid,
    rtypmod: int32,
    rcollid: Oid,
    rformat: CoercionForm,
    rlocation: c_int,
    overwrite_ok: bool,
) -> *mut Node {
    /*
     * If we find stacked RelabelTypes (eg, from foo::int::oid) we can discard
     * all but the top one, and must do so to ensure that semantically
     * equivalent expressions are equal().
     */
    while !arg.is_null() && IsA(arg, T_RelabelType) {
        arg = (*(arg as *mut RelabelType)).arg as *mut Node;
    }

    if !arg.is_null() && IsA(arg, T_Const) {
        /* Modify the Const directly to preserve const-flatness. */
        let mut con: *mut Const = arg as *mut Const;

        if !overwrite_ok {
            con = copyObject(con);
        }
        (*con).consttype = rtype;
        (*con).consttypmod = rtypmod;
        (*con).constcollid = rcollid;
        /* We keep the Const's original location. */
        con as *mut Node
    } else if exprType(arg) == rtype && exprTypmod(arg) == rtypmod && exprCollation(arg) == rcollid
    {
        /* Sometimes we find a nest of relabels that net out to nothing. */
        arg
    } else {
        /* Nope, gotta have a RelabelType. */
        let newrelabel: *mut RelabelType = makeNode::<RelabelType>(T_RelabelType);

        (*newrelabel).arg = arg as *mut Expr;
        (*newrelabel).resulttype = rtype;
        (*newrelabel).resulttypmod = rtypmod;
        (*newrelabel).resultcollid = rcollid;
        (*newrelabel).relabelformat = rformat;
        (*newrelabel).location = rlocation;
        newrelabel as *mut Node
    }
}

/*
 * relabel_to_typmod
 *		Add a RelabelType node that changes just the typmod of the expression.
 *
 * Convenience function for a common usage of applyRelabelType.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relabel_to_typmod(expr: *mut Node, typmod: int32) -> *mut Node {
    applyRelabelType(
        expr,
        exprType(expr),
        typmod,
        exprCollation(expr),
        COERCE_EXPLICIT_CAST,
        -1,
        false,
    )
}

/*
 * strip_implicit_coercions: remove implicit coercions at top level of tree
 *
 * This doesn't modify or copy the input expression tree, just return a
 * pointer to a suitable place within it.
 *
 * Note: there isn't any useful thing we can do with a RowExpr here, so
 * just return it unchanged, even if it's marked as an implicit coercion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strip_implicit_coercions(node: *mut Node) -> *mut Node {
    if node.is_null() {
        return core::ptr::null_mut();
    }
    if IsA(node, T_FuncExpr) {
        let f: *mut FuncExpr = node as *mut FuncExpr;

        if (*f).funcformat == COERCE_IMPLICIT_CAST {
            return strip_implicit_coercions(*linitial((*f).args) as *mut Node);
        }
    } else if IsA(node, T_RelabelType) {
        let r: *mut RelabelType = node as *mut RelabelType;

        if (*r).relabelformat == COERCE_IMPLICIT_CAST {
            return strip_implicit_coercions((*r).arg as *mut Node);
        }
    } else if IsA(node, T_CoerceViaIO) {
        let c: *mut CoerceViaIO = node as *mut CoerceViaIO;

        if (*c).coerceformat == COERCE_IMPLICIT_CAST {
            return strip_implicit_coercions((*c).arg as *mut Node);
        }
    } else if IsA(node, T_ArrayCoerceExpr) {
        let c: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;

        if (*c).coerceformat == COERCE_IMPLICIT_CAST {
            return strip_implicit_coercions((*c).arg as *mut Node);
        }
    } else if IsA(node, T_ConvertRowtypeExpr) {
        let c: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;

        if (*c).convertformat == COERCE_IMPLICIT_CAST {
            return strip_implicit_coercions((*c).arg as *mut Node);
        }
    } else if IsA(node, T_CoerceToDomain) {
        let c: *mut CoerceToDomain = node as *mut CoerceToDomain;

        if (*c).coercionformat == COERCE_IMPLICIT_CAST {
            return strip_implicit_coercions((*c).arg as *mut Node);
        }
    }
    node
}

/*
 * expression_returns_set
 *	  Test whether an expression returns a set result.
 *
 * Because we use expression_tree_walker(), this can also be applied to
 * whole targetlists; it'll produce true if any one of the tlist items
 * returns a set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expression_returns_set(clause: *mut Node) -> bool {
    expression_returns_set_walker(clause, core::ptr::null_mut())
}

/* extern "C": expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn expression_returns_set_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_FuncExpr) {
        let expr: *mut FuncExpr = node as *mut FuncExpr;

        if (*expr).funcretset {
            return true;
        }
        /* else fall through to check args */
    }
    if IsA(node, T_OpExpr) {
        let expr: *mut OpExpr = node as *mut OpExpr;

        if (*expr).opretset {
            return true;
        }
        /* else fall through to check args */
    }

    /*
     * If you add any more cases that return sets, also fix
     * expression_returns_set_rows() in clauses.c and IS_SRF_CALL() in
     * tlist.c.
     */

    /* Avoid recursion for some cases that parser checks not to return a set */
    if IsA(node, T_Aggref) {
        return false;
    }
    if IsA(node, T_GroupingFunc) {
        return false;
    }
    if IsA(node, T_WindowFunc) {
        return false;
    }

    expression_tree_walker(node, expression_returns_set_walker, context)
}

/*
 *	exprCollation -
 *	  returns the Oid of the collation of the expression's result.
 *
 * Note: expression nodes that can invoke functions generally have an
 * "inputcollid" field, which is what the function should use as collation.
 * That is the resolved common collation of the node's inputs.  It is often
 * but not always the same as the result collation; in particular, if the
 * function produces a non-collatable result type from collatable inputs
 * or vice versa, the two are different.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprCollation(expr: *const Node) -> Oid {
    pg_func!(exprCollation);
    let coll: Oid;

    if expr.is_null() {
        return InvalidOid;
    }

    match nodeTag(expr) {
        T_Var => {
            coll = (*(expr as *const Var)).varcollid;
        }
        T_Const => {
            coll = (*(expr as *const Const)).constcollid;
        }
        T_Param => {
            coll = (*(expr as *const Param)).paramcollid;
        }
        T_Aggref => {
            coll = (*(expr as *const Aggref)).aggcollid;
        }
        T_GroupingFunc => {
            coll = InvalidOid;
        }
        T_WindowFunc => {
            coll = (*(expr as *const WindowFunc)).wincollid;
        }
        T_MergeSupportFunc => {
            coll = (*(expr as *const MergeSupportFunc)).msfcollid;
        }
        T_SubscriptingRef => {
            coll = (*(expr as *const SubscriptingRef)).refcollid;
        }
        T_FuncExpr => {
            coll = (*(expr as *const FuncExpr)).funccollid;
        }
        T_NamedArgExpr => {
            coll = exprCollation((*(expr as *const NamedArgExpr)).arg as *mut Node);
        }
        T_OpExpr => {
            coll = (*(expr as *const OpExpr)).opcollid;
        }
        T_DistinctExpr => {
            coll = (*(expr as *const DistinctExpr)).opcollid;
        }
        T_NullIfExpr => {
            coll = (*(expr as *const NullIfExpr)).opcollid;
        }
        T_ScalarArrayOpExpr => {
            /* ScalarArrayOpExpr's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_BoolExpr => {
            /* BoolExpr's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_SubLink => {
            let sublink: *const SubLink = expr as *const SubLink;

            if (*sublink).subLinkType == EXPR_SUBLINK || (*sublink).subLinkType == ARRAY_SUBLINK {
                /* get the collation of subselect's first target column */
                let qtree: *mut Query = (*sublink).subselect as *mut Query;
                let tent: *mut TargetEntry;

                if qtree.is_null() || !IsA(qtree, T_Query) {
                    elog!(ERROR, "cannot get collation for untransformed sublink");
                }
                tent = linitial_node::<TargetEntry>(T_TargetEntry, (*qtree).targetList);
                Assert!(!(*tent).resjunk);
                coll = exprCollation((*tent).expr as *mut Node);
                /* collation doesn't change if it's converted to array */
            } else {
                /* otherwise, SubLink's result is RECORD or BOOLEAN */
                coll = InvalidOid; /* ... so it has no collation */
            }
        }
        T_SubPlan => {
            let subplan: *const SubPlan = expr as *const SubPlan;

            if (*subplan).subLinkType == EXPR_SUBLINK || (*subplan).subLinkType == ARRAY_SUBLINK {
                /* get the collation of subselect's first target column */
                coll = (*subplan).firstColCollation;
                /* collation doesn't change if it's converted to array */
            } else {
                /* otherwise, SubPlan's result is RECORD or BOOLEAN */
                coll = InvalidOid; /* ... so it has no collation */
            }
        }
        T_AlternativeSubPlan => {
            let asplan: *const AlternativeSubPlan = expr as *const AlternativeSubPlan;

            /* subplans should all return the same thing */
            coll = exprCollation(*linitial((*asplan).subplans) as *mut Node);
        }
        T_FieldSelect => {
            coll = (*(expr as *const FieldSelect)).resultcollid;
        }
        T_FieldStore => {
            /* FieldStore's result is composite ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_RelabelType => {
            coll = (*(expr as *const RelabelType)).resultcollid;
        }
        T_CoerceViaIO => {
            coll = (*(expr as *const CoerceViaIO)).resultcollid;
        }
        T_ArrayCoerceExpr => {
            coll = (*(expr as *const ArrayCoerceExpr)).resultcollid;
        }
        T_ConvertRowtypeExpr => {
            /* ConvertRowtypeExpr's result is composite ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_CollateExpr => {
            coll = (*(expr as *const CollateExpr)).collOid;
        }
        T_CaseExpr => {
            coll = (*(expr as *const CaseExpr)).casecollid;
        }
        T_CaseTestExpr => {
            coll = (*(expr as *const CaseTestExpr)).collation;
        }
        T_ArrayExpr => {
            coll = (*(expr as *const ArrayExpr)).array_collid;
        }
        T_RowExpr => {
            /* RowExpr's result is composite ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_RowCompareExpr => {
            /* RowCompareExpr's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_CoalesceExpr => {
            coll = (*(expr as *const CoalesceExpr)).coalescecollid;
        }
        T_MinMaxExpr => {
            coll = (*(expr as *const MinMaxExpr)).minmaxcollid;
        }
        T_SQLValueFunction => {
            /* Returns either NAME or a non-collatable type */
            if (*(expr as *const SQLValueFunction)).type_ == NAMEOID as Oid {
                coll = C_COLLATION_OID as Oid;
            } else {
                coll = InvalidOid;
            }
        }
        T_XmlExpr => {
            /*
             * XMLSERIALIZE returns text from non-collatable inputs, so its
             * collation is always default.  The other cases return boolean or
             * XML, which are non-collatable.
             */
            if (*(expr as *const XmlExpr)).op == IS_XMLSERIALIZE {
                coll = DEFAULT_COLLATION_OID as Oid;
            } else {
                coll = InvalidOid;
            }
        }
        T_JsonValueExpr => {
            coll = exprCollation((*(expr as *const JsonValueExpr)).formatted_expr as *mut Node);
        }
        T_JsonConstructorExpr => {
            let ctor: *const JsonConstructorExpr = expr as *const JsonConstructorExpr;

            /*
             * Collation comes from coercion if present, otherwise from
             * func.  The func fallback is needed in cases where func
             * already produces the final output type and no coercion is
             * needed (cf. the JSCTOR_JSON_ARRAY_QUERY case).
             */
            if !(*ctor).coercion.is_null() {
                coll = exprCollation((*ctor).coercion as *mut Node);
            } else if !(*ctor).func.is_null() {
                coll = exprCollation((*ctor).func as *mut Node);
            } else {
                coll = InvalidOid;
            }
        }
        T_JsonIsPredicate => {
            /* IS JSON's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_JsonExpr => {
            let jsexpr: *const JsonExpr = expr as *const JsonExpr;

            coll = (*jsexpr).collation;
        }
        T_JsonBehavior => {
            let behavior: *const JsonBehavior = expr as *const JsonBehavior;

            if !(*behavior).expr.is_null() {
                coll = exprCollation((*behavior).expr);
            } else {
                coll = InvalidOid;
            }
        }
        T_NullTest => {
            /* NullTest's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_BooleanTest => {
            /* BooleanTest's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_CoerceToDomain => {
            coll = (*(expr as *const CoerceToDomain)).resultcollid;
        }
        T_CoerceToDomainValue => {
            coll = (*(expr as *const CoerceToDomainValue)).collation;
        }
        T_SetToDefault => {
            coll = (*(expr as *const SetToDefault)).collation;
        }
        T_CurrentOfExpr => {
            /* CurrentOfExpr's result is boolean ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_NextValueExpr => {
            /* NextValueExpr's result is an integer type ... */
            coll = InvalidOid; /* ... so it has no collation */
        }
        T_InferenceElem => {
            coll = exprCollation((*(expr as *const InferenceElem)).expr);
        }
        T_ReturningExpr => {
            coll = exprCollation((*(expr as *const ReturningExpr)).retexpr as *mut Node);
        }
        T_PlaceHolderVar => {
            coll = exprCollation((*(expr as *const PlaceHolderVar)).phexpr as *mut Node);
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(expr) as c_int);
            /* coll = InvalidOid; keep compiler quiet */
        }
    }
    coll
}

/*
 *	exprInputCollation -
 *	  returns the Oid of the collation a function should use, if available.
 *
 * Result is InvalidOid if the node type doesn't store this information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprInputCollation(expr: *const Node) -> Oid {
    let coll: Oid;

    if expr.is_null() {
        return InvalidOid;
    }

    match nodeTag(expr) {
        T_Aggref => {
            coll = (*(expr as *const Aggref)).inputcollid;
        }
        T_WindowFunc => {
            coll = (*(expr as *const WindowFunc)).inputcollid;
        }
        T_FuncExpr => {
            coll = (*(expr as *const FuncExpr)).inputcollid;
        }
        T_OpExpr => {
            coll = (*(expr as *const OpExpr)).inputcollid;
        }
        T_DistinctExpr => {
            coll = (*(expr as *const DistinctExpr)).inputcollid;
        }
        T_NullIfExpr => {
            coll = (*(expr as *const NullIfExpr)).inputcollid;
        }
        T_ScalarArrayOpExpr => {
            coll = (*(expr as *const ScalarArrayOpExpr)).inputcollid;
        }
        T_MinMaxExpr => {
            coll = (*(expr as *const MinMaxExpr)).inputcollid;
        }
        _ => {
            coll = InvalidOid;
        }
    }
    coll
}

/*
 *	exprSetCollation -
 *	  Assign collation information to an expression tree node.
 *
 * Note: since this is only used during parse analysis, we don't need to
 * worry about subplans, PlaceHolderVars, or ReturningExprs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprSetCollation(expr: *mut Node, collation: Oid) {
    pg_func!(exprSetCollation);
    match nodeTag(expr) {
        T_Var => {
            (*(expr as *mut Var)).varcollid = collation;
        }
        T_Const => {
            (*(expr as *mut Const)).constcollid = collation;
        }
        T_Param => {
            (*(expr as *mut Param)).paramcollid = collation;
        }
        T_Aggref => {
            (*(expr as *mut Aggref)).aggcollid = collation;
        }
        T_GroupingFunc => {
            Assert!(!OidIsValid(collation));
        }
        T_WindowFunc => {
            (*(expr as *mut WindowFunc)).wincollid = collation;
        }
        T_MergeSupportFunc => {
            (*(expr as *mut MergeSupportFunc)).msfcollid = collation;
        }
        T_SubscriptingRef => {
            (*(expr as *mut SubscriptingRef)).refcollid = collation;
        }
        T_FuncExpr => {
            (*(expr as *mut FuncExpr)).funccollid = collation;
        }
        T_NamedArgExpr => {
            Assert!(collation == exprCollation((*(expr as *mut NamedArgExpr)).arg as *mut Node));
        }
        T_OpExpr => {
            (*(expr as *mut OpExpr)).opcollid = collation;
        }
        T_DistinctExpr => {
            (*(expr as *mut DistinctExpr)).opcollid = collation;
        }
        T_NullIfExpr => {
            (*(expr as *mut NullIfExpr)).opcollid = collation;
        }
        T_ScalarArrayOpExpr => {
            /* ScalarArrayOpExpr's result is boolean ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_BoolExpr => {
            /* BoolExpr's result is boolean ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_SubLink => {
            /* #ifdef USE_ASSERT_CHECKING */
            if ASSERT_CHECKING {
                let sublink: *mut SubLink = expr as *mut SubLink;

                if (*sublink).subLinkType == EXPR_SUBLINK || (*sublink).subLinkType == ARRAY_SUBLINK
                {
                    /* get the collation of subselect's first target column */
                    let qtree: *mut Query = (*sublink).subselect as *mut Query;
                    let tent: *mut TargetEntry;

                    if qtree.is_null() || !IsA(qtree, T_Query) {
                        elog!(ERROR, "cannot set collation for untransformed sublink");
                    }
                    tent = linitial_node::<TargetEntry>(T_TargetEntry, (*qtree).targetList);
                    Assert!(!(*tent).resjunk);
                    Assert!(collation == exprCollation((*tent).expr as *mut Node));
                } else {
                    /* otherwise, result is RECORD or BOOLEAN */
                    Assert!(!OidIsValid(collation));
                }
            }
            /* #endif USE_ASSERT_CHECKING */
        }
        T_FieldSelect => {
            (*(expr as *mut FieldSelect)).resultcollid = collation;
        }
        T_FieldStore => {
            /* FieldStore's result is composite ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_RelabelType => {
            (*(expr as *mut RelabelType)).resultcollid = collation;
        }
        T_CoerceViaIO => {
            (*(expr as *mut CoerceViaIO)).resultcollid = collation;
        }
        T_ArrayCoerceExpr => {
            (*(expr as *mut ArrayCoerceExpr)).resultcollid = collation;
        }
        T_ConvertRowtypeExpr => {
            /* ConvertRowtypeExpr's result is composite ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_CaseExpr => {
            (*(expr as *mut CaseExpr)).casecollid = collation;
        }
        T_ArrayExpr => {
            (*(expr as *mut ArrayExpr)).array_collid = collation;
        }
        T_RowExpr => {
            /* RowExpr's result is composite ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_RowCompareExpr => {
            /* RowCompareExpr's result is boolean ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_CoalesceExpr => {
            (*(expr as *mut CoalesceExpr)).coalescecollid = collation;
        }
        T_MinMaxExpr => {
            (*(expr as *mut MinMaxExpr)).minmaxcollid = collation;
        }
        T_SQLValueFunction => {
            Assert!(
                if (*(expr as *mut SQLValueFunction)).type_ == NAMEOID as Oid {
                    collation == C_COLLATION_OID as Oid
                } else {
                    collation == InvalidOid
                }
            );
        }
        T_XmlExpr => {
            Assert!(if (*(expr as *mut XmlExpr)).op == IS_XMLSERIALIZE {
                collation == DEFAULT_COLLATION_OID as Oid
            } else {
                collation == InvalidOid
            });
        }
        T_JsonValueExpr => {
            exprSetCollation(
                (*(expr as *mut JsonValueExpr)).formatted_expr as *mut Node,
                collation,
            );
        }
        T_JsonConstructorExpr => {
            let ctor: *mut JsonConstructorExpr = expr as *mut JsonConstructorExpr;

            /* See comment in exprCollation() */
            if !(*ctor).coercion.is_null() {
                exprSetCollation((*ctor).coercion as *mut Node, collation);
            } else if !(*ctor).func.is_null() {
                exprSetCollation((*ctor).func as *mut Node, collation);
            } else {
                Assert!(!OidIsValid(collation)); /* result is always a
                 * json[b] type */
            }
        }
        T_JsonIsPredicate => {
            Assert!(!OidIsValid(collation)); /* result is always boolean */
        }
        T_JsonExpr => {
            let jexpr: *mut JsonExpr = expr as *mut JsonExpr;

            (*jexpr).collation = collation;
        }
        T_JsonBehavior => {
            Assert!(
                (*(expr as *mut JsonBehavior)).expr.is_null()
                    || exprCollation((*(expr as *mut JsonBehavior)).expr) == collation
            );
        }
        T_NullTest => {
            /* NullTest's result is boolean ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_BooleanTest => {
            /* BooleanTest's result is boolean ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_CoerceToDomain => {
            (*(expr as *mut CoerceToDomain)).resultcollid = collation;
        }
        T_CoerceToDomainValue => {
            (*(expr as *mut CoerceToDomainValue)).collation = collation;
        }
        T_SetToDefault => {
            (*(expr as *mut SetToDefault)).collation = collation;
        }
        T_CurrentOfExpr => {
            /* CurrentOfExpr's result is boolean ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        T_NextValueExpr => {
            /* NextValueExpr's result is an integer type ... */
            Assert!(!OidIsValid(collation)); /* ... so never set a collation */
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(expr) as c_int);
        }
    }
}

/*
 *	exprSetInputCollation -
 *	  Assign input-collation information to an expression tree node.
 *
 * This is a no-op for node types that don't store their input collation.
 * Note we omit RowCompareExpr, which needs special treatment since it
 * contains multiple input collation OIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprSetInputCollation(expr: *mut Node, inputcollation: Oid) {
    match nodeTag(expr) {
        T_Aggref => {
            (*(expr as *mut Aggref)).inputcollid = inputcollation;
        }
        T_WindowFunc => {
            (*(expr as *mut WindowFunc)).inputcollid = inputcollation;
        }
        T_FuncExpr => {
            (*(expr as *mut FuncExpr)).inputcollid = inputcollation;
        }
        T_OpExpr => {
            (*(expr as *mut OpExpr)).inputcollid = inputcollation;
        }
        T_DistinctExpr => {
            (*(expr as *mut DistinctExpr)).inputcollid = inputcollation;
        }
        T_NullIfExpr => {
            (*(expr as *mut NullIfExpr)).inputcollid = inputcollation;
        }
        T_ScalarArrayOpExpr => {
            (*(expr as *mut ScalarArrayOpExpr)).inputcollid = inputcollation;
        }
        T_MinMaxExpr => {
            (*(expr as *mut MinMaxExpr)).inputcollid = inputcollation;
        }
        _ => {}
    }
}

/*
 *	exprLocation -
 *	  returns the parse location of an expression tree, for error reports
 *
 * -1 is returned if the location can't be determined.
 *
 * For expressions larger than a single token, the intent here is to
 * return the location of the expression's leftmost token, not necessarily
 * the topmost Node's location field.  For example, an OpExpr's location
 * field will point at the operator name, but if it is not a prefix operator
 * then we should return the location of the left-hand operand instead.
 * The reason is that we want to reference the entire expression not just
 * that operator, and pointing to its start seems to be the most natural way.
 *
 * The location is not perfect --- for example, since the grammar doesn't
 * explicitly represent parentheses in the parsetree, given something that
 * had been written "(a + b) * c" we are going to point at "a" not "(".
 * But it should be plenty good enough for error reporting purposes.
 *
 * You might think that this code is overly general, for instance why check
 * the operands of a FuncExpr node, when the function name can be expected
 * to be to the left of them?  There are a couple of reasons.  The grammar
 * sometimes builds expressions that aren't quite what the user wrote;
 * for instance x IS NOT BETWEEN ... becomes a NOT-expression whose keyword
 * pointer is to the right of its leftmost argument.  Also, nodes that were
 * inserted implicitly by parse analysis (such as FuncExprs for implicit
 * coercions) will have location -1, and so we can have odd combinations of
 * known and unknown locations in a tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exprLocation(expr: *const Node) -> c_int {
    let mut loc: c_int;

    if expr.is_null() {
        return -1;
    }
    match nodeTag(expr) {
        T_RangeVar => {
            loc = (*(expr as *const RangeVar)).location;
        }
        T_TableFunc => {
            loc = (*(expr as *const TableFunc)).location;
        }
        T_Var => {
            loc = (*(expr as *const Var)).location;
        }
        T_Const => {
            loc = (*(expr as *const Const)).location;
        }
        T_Param => {
            loc = (*(expr as *const Param)).location;
        }
        T_Aggref => {
            /* function name should always be the first thing */
            loc = (*(expr as *const Aggref)).location;
        }
        T_GroupingFunc => {
            loc = (*(expr as *const GroupingFunc)).location;
        }
        T_WindowFunc => {
            /* function name should always be the first thing */
            loc = (*(expr as *const WindowFunc)).location;
        }
        T_MergeSupportFunc => {
            loc = (*(expr as *const MergeSupportFunc)).location;
        }
        T_SubscriptingRef => {
            /* just use container argument's location */
            loc = exprLocation((*(expr as *const SubscriptingRef)).refexpr as *mut Node);
        }
        T_FuncExpr => {
            let fexpr: *const FuncExpr = expr as *const FuncExpr;

            /* consider both function name and leftmost arg */
            loc = leftmostLoc((*fexpr).location, exprLocation((*fexpr).args as *mut Node));
        }
        T_NamedArgExpr => {
            let na: *const NamedArgExpr = expr as *const NamedArgExpr;

            /* consider both argument name and value */
            loc = leftmostLoc((*na).location, exprLocation((*na).arg as *mut Node));
        }
        T_OpExpr
        | T_DistinctExpr /* struct-equivalent to OpExpr */
        | T_NullIfExpr /* struct-equivalent to OpExpr */ => {
            let opexpr: *const OpExpr = expr as *const OpExpr;

            /* consider both operator name and leftmost arg */
            loc = leftmostLoc((*opexpr).location, exprLocation((*opexpr).args as *mut Node));
        }
        T_ScalarArrayOpExpr => {
            let saopexpr: *const ScalarArrayOpExpr = expr as *const ScalarArrayOpExpr;

            /* consider both operator name and leftmost arg */
            loc = leftmostLoc((*saopexpr).location, exprLocation((*saopexpr).args as *mut Node));
        }
        T_BoolExpr => {
            let bexpr: *const BoolExpr = expr as *const BoolExpr;

            /*
             * Same as above, to handle either NOT or AND/OR.  We can't
             * special-case NOT because of the way that it's used for
             * things like IS NOT BETWEEN.
             */
            loc = leftmostLoc((*bexpr).location, exprLocation((*bexpr).args as *mut Node));
        }
        T_SubLink => {
            let sublink: *const SubLink = expr as *const SubLink;

            /* check the testexpr, if any, and the operator/keyword */
            loc = leftmostLoc(exprLocation((*sublink).testexpr), (*sublink).location);
        }
        T_FieldSelect => {
            /* just use argument's location */
            loc = exprLocation((*(expr as *const FieldSelect)).arg as *mut Node);
        }
        T_FieldStore => {
            /* just use argument's location */
            loc = exprLocation((*(expr as *const FieldStore)).arg as *mut Node);
        }
        T_RelabelType => {
            let rexpr: *const RelabelType = expr as *const RelabelType;

            /* Much as above */
            loc = leftmostLoc((*rexpr).location, exprLocation((*rexpr).arg as *mut Node));
        }
        T_CoerceViaIO => {
            let cexpr: *const CoerceViaIO = expr as *const CoerceViaIO;

            /* Much as above */
            loc = leftmostLoc((*cexpr).location, exprLocation((*cexpr).arg as *mut Node));
        }
        T_ArrayCoerceExpr => {
            let cexpr: *const ArrayCoerceExpr = expr as *const ArrayCoerceExpr;

            /* Much as above */
            loc = leftmostLoc((*cexpr).location, exprLocation((*cexpr).arg as *mut Node));
        }
        T_ConvertRowtypeExpr => {
            let cexpr: *const ConvertRowtypeExpr = expr as *const ConvertRowtypeExpr;

            /* Much as above */
            loc = leftmostLoc((*cexpr).location, exprLocation((*cexpr).arg as *mut Node));
        }
        T_CollateExpr => {
            /* just use argument's location */
            loc = exprLocation((*(expr as *const CollateExpr)).arg as *mut Node);
        }
        T_CaseExpr => {
            /* CASE keyword should always be the first thing */
            loc = (*(expr as *const CaseExpr)).location;
        }
        T_CaseWhen => {
            /* WHEN keyword should always be the first thing */
            loc = (*(expr as *const CaseWhen)).location;
        }
        T_ArrayExpr => {
            /* the location points at ARRAY or [, which must be leftmost */
            loc = (*(expr as *const ArrayExpr)).location;
        }
        T_RowExpr => {
            /* the location points at ROW or (, which must be leftmost */
            loc = (*(expr as *const RowExpr)).location;
        }
        T_RowCompareExpr => {
            /* just use leftmost argument's location */
            loc = exprLocation((*(expr as *const RowCompareExpr)).largs as *mut Node);
        }
        T_CoalesceExpr => {
            /* COALESCE keyword should always be the first thing */
            loc = (*(expr as *const CoalesceExpr)).location;
        }
        T_MinMaxExpr => {
            /* GREATEST/LEAST keyword should always be the first thing */
            loc = (*(expr as *const MinMaxExpr)).location;
        }
        T_SQLValueFunction => {
            /* function keyword should always be the first thing */
            loc = (*(expr as *const SQLValueFunction)).location;
        }
        T_XmlExpr => {
            let xexpr: *const XmlExpr = expr as *const XmlExpr;

            /* consider both function name and leftmost arg */
            loc = leftmostLoc((*xexpr).location, exprLocation((*xexpr).args as *mut Node));
        }
        T_JsonFormat => {
            loc = (*(expr as *const JsonFormat)).location;
        }
        T_JsonValueExpr => {
            loc = exprLocation((*(expr as *const JsonValueExpr)).raw_expr as *mut Node);
        }
        T_JsonConstructorExpr => {
            loc = (*(expr as *const JsonConstructorExpr)).location;
        }
        T_JsonIsPredicate => {
            loc = (*(expr as *const JsonIsPredicate)).location;
        }
        T_JsonExpr => {
            let jsexpr: *const JsonExpr = expr as *const JsonExpr;

            /* consider both function name and leftmost arg */
            loc = leftmostLoc((*jsexpr).location, exprLocation((*jsexpr).formatted_expr));
        }
        T_JsonBehavior => {
            loc = exprLocation((*(expr as *const JsonBehavior)).expr);
        }
        T_NullTest => {
            let nexpr: *const NullTest = expr as *const NullTest;

            /* Much as above */
            loc = leftmostLoc((*nexpr).location, exprLocation((*nexpr).arg as *mut Node));
        }
        T_BooleanTest => {
            let bexpr: *const BooleanTest = expr as *const BooleanTest;

            /* Much as above */
            loc = leftmostLoc((*bexpr).location, exprLocation((*bexpr).arg as *mut Node));
        }
        T_CoerceToDomain => {
            let cexpr: *const CoerceToDomain = expr as *const CoerceToDomain;

            /* Much as above */
            loc = leftmostLoc((*cexpr).location, exprLocation((*cexpr).arg as *mut Node));
        }
        T_CoerceToDomainValue => {
            loc = (*(expr as *const CoerceToDomainValue)).location;
        }
        T_SetToDefault => {
            loc = (*(expr as *const SetToDefault)).location;
        }
        T_ReturningExpr => {
            loc = exprLocation((*(expr as *const ReturningExpr)).retexpr as *mut Node);
        }
        T_TargetEntry => {
            /* just use argument's location */
            loc = exprLocation((*(expr as *const TargetEntry)).expr as *mut Node);
        }
        T_IntoClause => {
            /* use the contained RangeVar's location --- close enough */
            loc = exprLocation((*(expr as *const IntoClause)).rel as *mut Node);
        }
        T_List => {
            /* report location of first list member that has a location */
            let mut lc: *mut ListCell;

            loc = -1; /* just to suppress compiler warning */
            foreach!(lc, expr as *const List, {
                loc = exprLocation(*lfirst(lc) as *mut Node);
                if loc >= 0 {
                    break;
                }
            });
        }
        T_A_Expr => {
            let aexpr: *const A_Expr = expr as *const A_Expr;

            /* use leftmost of operator or left operand (if any) */
            /* we assume right operand can't be to left of operator */
            loc = leftmostLoc((*aexpr).location, exprLocation((*aexpr).lexpr));
        }
        T_ColumnRef => {
            loc = (*(expr as *const ColumnRef)).location;
        }
        T_ParamRef => {
            loc = (*(expr as *const ParamRef)).location;
        }
        T_A_Const => {
            loc = (*(expr as *const A_Const)).location;
        }
        T_FuncCall => {
            let fc: *const FuncCall = expr as *const FuncCall;

            /* consider both function name and leftmost arg */
            /* (we assume any ORDER BY nodes must be to right of name) */
            loc = leftmostLoc((*fc).location, exprLocation((*fc).args as *mut Node));
        }
        T_A_ArrayExpr => {
            /* the location points at ARRAY or [, which must be leftmost */
            loc = (*(expr as *const A_ArrayExpr)).location;
        }
        T_ResTarget => {
            /* we need not examine the contained expression (if any) */
            loc = (*(expr as *const ResTarget)).location;
        }
        T_MultiAssignRef => {
            loc = exprLocation((*(expr as *const MultiAssignRef)).source);
        }
        T_TypeCast => {
            let tc: *const TypeCast = expr as *const TypeCast;

            /*
             * This could represent CAST(), ::, or TypeName 'literal', so
             * any of the components might be leftmost.
             */
            loc = exprLocation((*tc).arg);
            loc = leftmostLoc(loc, (*(*tc).typeName).location);
            loc = leftmostLoc(loc, (*tc).location);
        }
        T_CollateClause => {
            /* just use argument's location */
            loc = exprLocation((*(expr as *const CollateClause)).arg);
        }
        T_SortBy => {
            /* just use argument's location (ignore operator, if any) */
            loc = exprLocation((*(expr as *const SortBy)).node);
        }
        T_WindowDef => {
            loc = (*(expr as *const WindowDef)).location;
        }
        T_RangeTableSample => {
            loc = (*(expr as *const RangeTableSample)).location;
        }
        T_TypeName => {
            loc = (*(expr as *const TypeName)).location;
        }
        T_ColumnDef => {
            loc = (*(expr as *const ColumnDef)).location;
        }
        T_IndexElem => {
            loc = (*(expr as *const IndexElem)).location;
        }
        T_Constraint => {
            loc = (*(expr as *const Constraint)).location;
        }
        T_FunctionParameter => {
            loc = (*(expr as *const FunctionParameter)).location;
        }
        T_XmlSerialize => {
            /* XMLSERIALIZE keyword should always be the first thing */
            loc = (*(expr as *const XmlSerialize)).location;
        }
        T_GroupingSet => {
            loc = (*(expr as *const GroupingSet)).location;
        }
        T_WithClause => {
            loc = (*(expr as *const WithClause)).location;
        }
        T_InferClause => {
            loc = (*(expr as *const InferClause)).location;
        }
        T_OnConflictClause => {
            loc = (*(expr as *const OnConflictClause)).location;
        }
        T_CTESearchClause => {
            loc = (*(expr as *const CTESearchClause)).location;
        }
        T_CTECycleClause => {
            loc = (*(expr as *const CTECycleClause)).location;
        }
        T_CommonTableExpr => {
            loc = (*(expr as *const CommonTableExpr)).location;
        }
        T_JsonKeyValue => {
            /* just use the key's location */
            loc = exprLocation((*(expr as *const JsonKeyValue)).key as *mut Node);
        }
        T_JsonObjectConstructor => {
            loc = (*(expr as *const JsonObjectConstructor)).location;
        }
        T_JsonArrayConstructor => {
            loc = (*(expr as *const JsonArrayConstructor)).location;
        }
        T_JsonArrayQueryConstructor => {
            loc = (*(expr as *const JsonArrayQueryConstructor)).location;
        }
        T_JsonAggConstructor => {
            loc = (*(expr as *const JsonAggConstructor)).location;
        }
        T_JsonObjectAgg => {
            loc = exprLocation((*(expr as *const JsonObjectAgg)).constructor as *mut Node);
        }
        T_JsonArrayAgg => {
            loc = exprLocation((*(expr as *const JsonArrayAgg)).constructor as *mut Node);
        }
        T_PlaceHolderVar => {
            /* just use argument's location */
            loc = exprLocation((*(expr as *const PlaceHolderVar)).phexpr as *mut Node);
        }
        T_InferenceElem => {
            /* just use nested expr's location */
            loc = exprLocation((*(expr as *const InferenceElem)).expr);
        }
        T_PartitionElem => {
            loc = (*(expr as *const PartitionElem)).location;
        }
        T_PartitionSpec => {
            loc = (*(expr as *const PartitionSpec)).location;
        }
        T_PartitionBoundSpec => {
            loc = (*(expr as *const PartitionBoundSpec)).location;
        }
        T_PartitionRangeDatum => {
            loc = (*(expr as *const PartitionRangeDatum)).location;
        }
        _ => {
            /* for any other node type it's just unknown... */
            loc = -1;
        }
    }
    loc
}

/*
 * leftmostLoc - support for exprLocation
 *
 * Take the minimum of two parse location values, but ignore unknowns
 */
unsafe fn leftmostLoc(loc1: c_int, loc2: c_int) -> c_int {
    if loc1 < 0 {
        loc2
    } else if loc2 < 0 {
        loc1
    } else {
        Min(loc1, loc2)
    }
}

/*
 * fix_opfuncids
 *	  Calculate opfuncid field from opno for each OpExpr node in given tree.
 *	  The given tree can be anything expression_tree_walker handles.
 *
 * The argument is modified in-place.  (This is OK since we'd want the
 * same change for any node, even if it gets visited more than once due to
 * shared structure.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fix_opfuncids(node: *mut Node) {
    /* This tree walk requires no special setup, so away we go... */
    fix_opfuncids_walker(node, core::ptr::null_mut());
}

/* extern "C": expression_tree_walker calls it through a function pointer */
#[allow(clippy::if_same_then_else)] /* as the C has it */
unsafe extern "C" fn fix_opfuncids_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_OpExpr) {
        set_opfuncid(node as *mut OpExpr);
    } else if IsA(node, T_DistinctExpr) {
        set_opfuncid(node as *mut OpExpr); /* rely on struct equivalence */
    } else if IsA(node, T_NullIfExpr) {
        set_opfuncid(node as *mut OpExpr); /* rely on struct equivalence */
    } else if IsA(node, T_ScalarArrayOpExpr) {
        set_sa_opfuncid(node as *mut ScalarArrayOpExpr);
    }
    expression_tree_walker(node, fix_opfuncids_walker, context)
}

/*
 * set_opfuncid
 *		Set the opfuncid (procedure OID) in an OpExpr node,
 *		if it hasn't been set already.
 *
 * Because of struct equivalence, this can also be used for
 * DistinctExpr and NullIfExpr nodes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_opfuncid(opexpr: *mut OpExpr) {
    if (*opexpr).opfuncid == InvalidOid {
        (*opexpr).opfuncid = get_opcode((*opexpr).opno);
    }
}

/*
 * set_sa_opfuncid
 *		As above, for ScalarArrayOpExpr nodes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_sa_opfuncid(opexpr: *mut ScalarArrayOpExpr) {
    if (*opexpr).opfuncid == InvalidOid {
        (*opexpr).opfuncid = get_opcode((*opexpr).opno);
    }
}

/*
 *	check_functions_in_node -
 *	  apply checker() to each function OID contained in given expression node
 *
 * Returns true if the checker() function does; for nodes representing more
 * than one function call, returns true if the checker() function does so
 * for any of those functions.  Returns false if node does not invoke any
 * SQL-visible function.  Caller must not pass node == NULL.
 *
 * This function examines only the given node; it does not recurse into any
 * sub-expressions.  Callers typically prefer to keep control of the recursion
 * for themselves, in case additional checks should be made, or because they
 * have special rules about which parts of the tree need to be visited.
 *
 * Note: we ignore MinMaxExpr, SQLValueFunction, XmlExpr, CoerceToDomain,
 * and NextValueExpr nodes, because they do not contain SQL function OIDs.
 * However, they can invoke SQL-visible functions, so callers should take
 * thought about how to treat them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_functions_in_node(
    node: *mut Node,
    checker: check_function_callback,
    context: *mut c_void,
) -> bool {
    match nodeTag(node) {
        T_Aggref => {
            let expr: *mut Aggref = node as *mut Aggref;

            if checker.unwrap_unchecked()((*expr).aggfnoid, context) {
                return true;
            }
        }
        T_WindowFunc => {
            let expr: *mut WindowFunc = node as *mut WindowFunc;

            if checker.unwrap_unchecked()((*expr).winfnoid, context) {
                return true;
            }
        }
        T_FuncExpr => {
            let expr: *mut FuncExpr = node as *mut FuncExpr;

            if checker.unwrap_unchecked()((*expr).funcid, context) {
                return true;
            }
        }
        T_OpExpr
        | T_DistinctExpr /* struct-equivalent to OpExpr */
        | T_NullIfExpr /* struct-equivalent to OpExpr */ => {
            let expr: *mut OpExpr = node as *mut OpExpr;

            /* Set opfuncid if it wasn't set already */
            set_opfuncid(expr);
            if checker.unwrap_unchecked()((*expr).opfuncid, context) {
                return true;
            }
        }
        T_ScalarArrayOpExpr => {
            let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

            set_sa_opfuncid(expr);
            if checker.unwrap_unchecked()((*expr).opfuncid, context) {
                return true;
            }
        }
        T_CoerceViaIO => {
            let expr: *mut CoerceViaIO = node as *mut CoerceViaIO;
            let mut iofunc: Oid = 0;
            let mut typioparam: Oid = 0;
            let mut typisvarlena: bool = false;

            /* check the result type's input function */
            getTypeInputInfo((*expr).resulttype, &raw mut iofunc, &raw mut typioparam);
            if checker.unwrap_unchecked()(iofunc, context) {
                return true;
            }
            /* check the input type's output function */
            getTypeOutputInfo(exprType((*expr).arg as *mut Node), &raw mut iofunc, &raw mut typisvarlena);
            if checker.unwrap_unchecked()(iofunc, context) {
                return true;
            }
        }
        T_RowCompareExpr => {
            let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;
            let mut opid: *mut ListCell;

            foreach!(opid, (*rcexpr).opnos, {
                let opfuncid: Oid = get_opcode(lfirst_oid(opid));

                if checker.unwrap_unchecked()(opfuncid, context) {
                    return true;
                }
            });
        }
        _ => {}
    }
    false
}

/*
 * Standard expression-tree walking support
 *
 * We used to have near-duplicate code in many different routines that
 * understood how to recurse through an expression node tree.  That was
 * a pain to maintain, and we frequently had bugs due to some particular
 * routine neglecting to support a particular node type.  In most cases,
 * these routines only actually care about certain node types, and don't
 * care about other types except insofar as they have to recurse through
 * non-primitive node types.  Therefore, we now provide generic tree-walking
 * logic to consolidate the redundant "boilerplate" code.  There are
 * two versions: expression_tree_walker() and expression_tree_mutator().
 */

/*
 * expression_tree_walker() is designed to support routines that traverse
 * a tree in a read-only fashion (although it will also work for routines
 * that modify nodes in-place but never add/delete/replace nodes).
 * A walker routine should look like this:
 *
 * bool my_walker (Node *node, my_struct *context)
 * {
 *		if (node == NULL)
 *			return false;
 *		// check for nodes that special work is required for, eg:
 *		if (IsA(node, Var))
 *		{
 *			... do special actions for Var nodes
 *		}
 *		else if (IsA(node, ...))
 *		{
 *			... do special actions for other node types
 *		}
 *		// for any node type not specially processed, do:
 *		return expression_tree_walker(node, my_walker, context);
 * }
 *
 * The "context" argument points to a struct that holds whatever context
 * information the walker routine needs --- it can be used to return data
 * gathered by the walker, too.  This argument is not touched by
 * expression_tree_walker, but it is passed down to recursive sub-invocations
 * of my_walker.  The tree walk is started from a setup routine that
 * fills in the appropriate context struct, calls my_walker with the top-level
 * node of the tree, and then examines the results.
 *
 * The walker routine should return "false" to continue the tree walk, or
 * "true" to abort the walk and immediately return "true" to the top-level
 * caller.  This can be used to short-circuit the traversal if the walker
 * has found what it came for.  "false" is returned to the top-level caller
 * iff no invocation of the walker returned "true".
 *
 * The node types handled by expression_tree_walker include all those
 * normally found in target lists and qualifier clauses during the planning
 * stage.  In particular, it handles List nodes since a cnf-ified qual clause
 * will have List structure at the top level, and it handles TargetEntry nodes
 * so that a scan of a target list can be handled without additional code.
 * Also, RangeTblRef, FromExpr, JoinExpr, and SetOperationStmt nodes are
 * handled, so that query jointrees and setOperation trees can be processed
 * without additional code.
 *
 * expression_tree_walker will handle SubLink nodes by recursing normally
 * into the "testexpr" subtree (which is an expression belonging to the outer
 * plan).  It will also call the walker on the sub-Query node; however, when
 * expression_tree_walker itself is called on a Query node, it does nothing
 * and returns "false".  The net effect is that unless the walker does
 * something special at a Query node, sub-selects will not be visited during
 * an expression tree walk. This is exactly the behavior wanted in many cases
 * --- and for those walkers that do want to recurse into sub-selects, special
 * behavior is typically needed anyway at the entry to a sub-select (such as
 * incrementing a depth counter). A walker that wants to examine sub-selects
 * should include code along the lines of:
 *
 *		if (IsA(node, Query))
 *		{
 *			adjust context for subquery;
 *			result = query_tree_walker((Query *) node, my_walker, context,
 *									   0); // adjust flags as needed
 *			restore context if needed;
 *			return result;
 *		}
 *
 * query_tree_walker is a convenience routine (see below) that calls the
 * walker on all the expression subtrees of the given Query node.
 *
 * expression_tree_walker will handle SubPlan nodes by recursing normally
 * into the "testexpr" and the "args" list (which are expressions belonging to
 * the outer plan).  It will not touch the completed subplan, however.  Since
 * there is no link to the original Query, it is not possible to recurse into
 * subselects of an already-planned expression tree.  This is OK for current
 * uses, but may need to be revisited in future.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn expression_tree_walker_impl(
    node: *mut Node,
    walker: tree_walker_callback,
    context: *mut c_void,
) -> bool {
    pg_func!(expression_tree_walker_impl);
    let mut temp: *mut ListCell;

    /*
     * The walker has already visited the current node, and so we need only
     * recurse into any sub-nodes it has.
     *
     * We assume that the walker is not interested in List nodes per se, so
     * when we expect a List we just recurse directly to self without
     * bothering to call the walker.
     */
    /* #define WALK(n) walker((Node *) (n), context) */
    macro_rules! WALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n as *mut Node, context)
        };
    }

    /* #define LIST_WALK(l) expression_tree_walker_impl((Node *) (l), walker, context) */
    macro_rules! LIST_WALK {
        ($l:expr) => {
            expression_tree_walker_impl($l as *mut Node, walker, context)
        };
    }

    if node.is_null() {
        return false;
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    match nodeTag(node) {
        T_Var
        | T_Const
        | T_Param
        | T_CaseTestExpr
        | T_SQLValueFunction
        | T_CoerceToDomainValue
        | T_SetToDefault
        | T_CurrentOfExpr
        | T_NextValueExpr
        | T_RangeTblRef
        | T_SortGroupClause
        | T_CTESearchClause
        | T_MergeSupportFunc => {
            /* primitive node types with no expression subnodes */
        }
        T_WithCheckOption => {
            return WALK!((*(node as *mut WithCheckOption)).qual);
        }
        T_Aggref => {
            let expr: *mut Aggref = node as *mut Aggref;

            /* recurse directly on Lists */
            if LIST_WALK!((*expr).aggdirectargs) {
                return true;
            }
            if LIST_WALK!((*expr).args) {
                return true;
            }
            if LIST_WALK!((*expr).aggorder) {
                return true;
            }
            if LIST_WALK!((*expr).aggdistinct) {
                return true;
            }
            if WALK!((*expr).aggfilter) {
                return true;
            }
        }
        T_GroupingFunc => {
            let grouping: *mut GroupingFunc = node as *mut GroupingFunc;

            if LIST_WALK!((*grouping).args) {
                return true;
            }
        }
        T_WindowFunc => {
            let expr: *mut WindowFunc = node as *mut WindowFunc;

            /* recurse directly on List */
            if LIST_WALK!((*expr).args) {
                return true;
            }
            if WALK!((*expr).aggfilter) {
                return true;
            }
            if WALK!((*expr).runCondition) {
                return true;
            }
        }
        T_WindowFuncRunCondition => {
            let expr: *mut WindowFuncRunCondition = node as *mut WindowFuncRunCondition;

            if WALK!((*expr).arg) {
                return true;
            }
        }
        T_SubscriptingRef => {
            let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;

            /* recurse directly for upper/lower container index lists */
            if LIST_WALK!((*sbsref).refupperindexpr) {
                return true;
            }
            if LIST_WALK!((*sbsref).reflowerindexpr) {
                return true;
            }
            /* walker must see the refexpr and refassgnexpr, however */
            if WALK!((*sbsref).refexpr) {
                return true;
            }

            if WALK!((*sbsref).refassgnexpr) {
                return true;
            }
        }
        T_FuncExpr => {
            let expr: *mut FuncExpr = node as *mut FuncExpr;

            if LIST_WALK!((*expr).args) {
                return true;
            }
        }
        T_NamedArgExpr => {
            return WALK!((*(node as *mut NamedArgExpr)).arg);
        }
        T_OpExpr
        | T_DistinctExpr /* struct-equivalent to OpExpr */
        | T_NullIfExpr /* struct-equivalent to OpExpr */ => {
            let expr: *mut OpExpr = node as *mut OpExpr;

            if LIST_WALK!((*expr).args) {
                return true;
            }
        }
        T_ScalarArrayOpExpr => {
            let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

            if LIST_WALK!((*expr).args) {
                return true;
            }
        }
        T_BoolExpr => {
            let expr: *mut BoolExpr = node as *mut BoolExpr;

            if LIST_WALK!((*expr).args) {
                return true;
            }
        }
        T_SubLink => {
            let sublink: *mut SubLink = node as *mut SubLink;

            if WALK!((*sublink).testexpr) {
                return true;
            }

            /*
             * Also invoke the walker on the sublink's Query node, so it
             * can recurse into the sub-query if it wants to.
             */
            return WALK!((*sublink).subselect);
        }
        T_SubPlan => {
            let subplan: *mut SubPlan = node as *mut SubPlan;

            /* recurse into the testexpr, but not into the Plan */
            if WALK!((*subplan).testexpr) {
                return true;
            }
            /* also examine args list */
            if LIST_WALK!((*subplan).args) {
                return true;
            }
        }
        T_AlternativeSubPlan => {
            return LIST_WALK!((*(node as *mut AlternativeSubPlan)).subplans);
        }
        T_FieldSelect => {
            return WALK!((*(node as *mut FieldSelect)).arg);
        }
        T_FieldStore => {
            let fstore: *mut FieldStore = node as *mut FieldStore;

            if WALK!((*fstore).arg) {
                return true;
            }
            if WALK!((*fstore).newvals) {
                return true;
            }
        }
        T_RelabelType => {
            return WALK!((*(node as *mut RelabelType)).arg);
        }
        T_CoerceViaIO => {
            return WALK!((*(node as *mut CoerceViaIO)).arg);
        }
        T_ArrayCoerceExpr => {
            let acoerce: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;

            if WALK!((*acoerce).arg) {
                return true;
            }
            if WALK!((*acoerce).elemexpr) {
                return true;
            }
        }
        T_ConvertRowtypeExpr => {
            return WALK!((*(node as *mut ConvertRowtypeExpr)).arg);
        }
        T_CollateExpr => {
            return WALK!((*(node as *mut CollateExpr)).arg);
        }
        T_CaseExpr => {
            let caseexpr: *mut CaseExpr = node as *mut CaseExpr;

            if WALK!((*caseexpr).arg) {
                return true;
            }
            /* we assume walker doesn't care about CaseWhens, either */
            foreach!(temp, (*caseexpr).args, {
                let when: *mut CaseWhen = lfirst_node::<CaseWhen>(T_CaseWhen, temp);

                if WALK!((*when).expr) {
                    return true;
                }
                if WALK!((*when).result) {
                    return true;
                }
            });
            if WALK!((*caseexpr).defresult) {
                return true;
            }
        }
        T_ArrayExpr => {
            return WALK!((*(node as *mut ArrayExpr)).elements);
        }
        T_RowExpr => {
            /* Assume colnames isn't interesting */
            return WALK!((*(node as *mut RowExpr)).args);
        }
        T_RowCompareExpr => {
            let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;

            if WALK!((*rcexpr).largs) {
                return true;
            }
            if WALK!((*rcexpr).rargs) {
                return true;
            }
        }
        T_CoalesceExpr => {
            return WALK!((*(node as *mut CoalesceExpr)).args);
        }
        T_MinMaxExpr => {
            return WALK!((*(node as *mut MinMaxExpr)).args);
        }
        T_XmlExpr => {
            let xexpr: *mut XmlExpr = node as *mut XmlExpr;

            if WALK!((*xexpr).named_args) {
                return true;
            }
            /* we assume walker doesn't care about arg_names */
            if WALK!((*xexpr).args) {
                return true;
            }
        }
        T_JsonValueExpr => {
            let jve: *mut JsonValueExpr = node as *mut JsonValueExpr;

            if WALK!((*jve).raw_expr) {
                return true;
            }
            if WALK!((*jve).formatted_expr) {
                return true;
            }
        }
        T_JsonConstructorExpr => {
            let ctor: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;

            if WALK!((*ctor).args) {
                return true;
            }
            if WALK!((*ctor).func) {
                return true;
            }
            if WALK!((*ctor).coercion) {
                return true;
            }
        }
        T_JsonIsPredicate => {
            return WALK!((*(node as *mut JsonIsPredicate)).expr);
        }
        T_JsonExpr => {
            let jexpr: *mut JsonExpr = node as *mut JsonExpr;

            if WALK!((*jexpr).formatted_expr) {
                return true;
            }
            if WALK!((*jexpr).path_spec) {
                return true;
            }
            if WALK!((*jexpr).passing_values) {
                return true;
            }
            /* we assume walker doesn't care about passing_names */
            if WALK!((*jexpr).on_empty) {
                return true;
            }
            if WALK!((*jexpr).on_error) {
                return true;
            }
        }
        T_JsonBehavior => {
            let behavior: *mut JsonBehavior = node as *mut JsonBehavior;

            if WALK!((*behavior).expr) {
                return true;
            }
        }
        T_NullTest => {
            return WALK!((*(node as *mut NullTest)).arg);
        }
        T_BooleanTest => {
            return WALK!((*(node as *mut BooleanTest)).arg);
        }
        T_CoerceToDomain => {
            return WALK!((*(node as *mut CoerceToDomain)).arg);
        }
        T_TargetEntry => {
            return WALK!((*(node as *mut TargetEntry)).expr);
        }
        T_Query => {
            /* Do nothing with a sub-Query, per discussion above */
        }
        T_WindowClause => {
            let wc: *mut WindowClause = node as *mut WindowClause;

            if WALK!((*wc).partitionClause) {
                return true;
            }
            if WALK!((*wc).orderClause) {
                return true;
            }
            if WALK!((*wc).startOffset) {
                return true;
            }
            if WALK!((*wc).endOffset) {
                return true;
            }
        }
        T_CTECycleClause => {
            let cc: *mut CTECycleClause = node as *mut CTECycleClause;

            if WALK!((*cc).cycle_mark_value) {
                return true;
            }
            if WALK!((*cc).cycle_mark_default) {
                return true;
            }
        }
        T_CommonTableExpr => {
            let cte: *mut CommonTableExpr = node as *mut CommonTableExpr;

            /*
             * Invoke the walker on the CTE's Query node, so it can
             * recurse into the sub-query if it wants to.
             */
            if WALK!((*cte).ctequery) {
                return true;
            }

            if WALK!((*cte).search_clause) {
                return true;
            }
            if WALK!((*cte).cycle_clause) {
                return true;
            }
        }
        T_JsonKeyValue => {
            let kv: *mut JsonKeyValue = node as *mut JsonKeyValue;

            if WALK!((*kv).key) {
                return true;
            }
            if WALK!((*kv).value) {
                return true;
            }
        }
        T_JsonObjectConstructor => {
            let ctor: *mut JsonObjectConstructor = node as *mut JsonObjectConstructor;

            if LIST_WALK!((*ctor).exprs) {
                return true;
            }
        }
        T_JsonArrayConstructor => {
            let ctor: *mut JsonArrayConstructor = node as *mut JsonArrayConstructor;

            if LIST_WALK!((*ctor).exprs) {
                return true;
            }
        }
        T_JsonArrayQueryConstructor => {
            let ctor: *mut JsonArrayQueryConstructor = node as *mut JsonArrayQueryConstructor;

            if WALK!((*ctor).query) {
                return true;
            }
        }
        T_JsonAggConstructor => {
            let ctor: *mut JsonAggConstructor = node as *mut JsonAggConstructor;

            if WALK!((*ctor).agg_filter) {
                return true;
            }
            if WALK!((*ctor).agg_order) {
                return true;
            }
            if WALK!((*ctor).over) {
                return true;
            }
        }
        T_JsonObjectAgg => {
            let ctor: *mut JsonObjectAgg = node as *mut JsonObjectAgg;

            if WALK!((*ctor).constructor) {
                return true;
            }
            if WALK!((*ctor).arg) {
                return true;
            }
        }
        T_JsonArrayAgg => {
            let ctor: *mut JsonArrayAgg = node as *mut JsonArrayAgg;

            if WALK!((*ctor).constructor) {
                return true;
            }
            if WALK!((*ctor).arg) {
                return true;
            }
        }

        T_PartitionBoundSpec => {
            let pbs: *mut PartitionBoundSpec = node as *mut PartitionBoundSpec;

            if WALK!((*pbs).listdatums) {
                return true;
            }
            if WALK!((*pbs).lowerdatums) {
                return true;
            }
            if WALK!((*pbs).upperdatums) {
                return true;
            }
        }
        T_PartitionRangeDatum => {
            let prd: *mut PartitionRangeDatum = node as *mut PartitionRangeDatum;

            if WALK!((*prd).value) {
                return true;
            }
        }
        T_List => {
            foreach!(temp, node as *mut List, {
                if WALK!(*lfirst(temp)) {
                    return true;
                }
            });
        }
        T_FromExpr => {
            let from: *mut FromExpr = node as *mut FromExpr;

            if LIST_WALK!((*from).fromlist) {
                return true;
            }
            if WALK!((*from).quals) {
                return true;
            }
        }
        T_OnConflictExpr => {
            let onconflict: *mut OnConflictExpr = node as *mut OnConflictExpr;

            if WALK!((*onconflict).arbiterElems) {
                return true;
            }
            if WALK!((*onconflict).arbiterWhere) {
                return true;
            }
            if WALK!((*onconflict).onConflictSet) {
                return true;
            }
            if WALK!((*onconflict).onConflictWhere) {
                return true;
            }
            if WALK!((*onconflict).exclRelTlist) {
                return true;
            }
        }
        T_MergeAction => {
            let action: *mut MergeAction = node as *mut MergeAction;

            if WALK!((*action).qual) {
                return true;
            }
            if WALK!((*action).targetList) {
                return true;
            }
        }
        T_PartitionPruneStepOp => {
            let opstep: *mut PartitionPruneStepOp = node as *mut PartitionPruneStepOp;

            if WALK!((*opstep).exprs) {
                return true;
            }
        }
        T_PartitionPruneStepCombine => {
            /* no expression subnodes */
        }
        T_JoinExpr => {
            let join: *mut JoinExpr = node as *mut JoinExpr;

            if WALK!((*join).larg) {
                return true;
            }
            if WALK!((*join).rarg) {
                return true;
            }
            if WALK!((*join).quals) {
                return true;
            }

            /*
             * alias clause, using list are deemed uninteresting.
             */
        }
        T_SetOperationStmt => {
            let setop: *mut SetOperationStmt = node as *mut SetOperationStmt;

            if WALK!((*setop).larg) {
                return true;
            }
            if WALK!((*setop).rarg) {
                return true;
            }

            /* groupClauses are deemed uninteresting */
        }
        T_IndexClause => {
            let iclause: *mut IndexClause = node as *mut IndexClause;

            if WALK!((*iclause).rinfo) {
                return true;
            }
            if LIST_WALK!((*iclause).indexquals) {
                return true;
            }
        }
        T_PlaceHolderVar => {
            return WALK!((*(node as *mut PlaceHolderVar)).phexpr);
        }
        T_InferenceElem => {
            return WALK!((*(node as *mut InferenceElem)).expr);
        }
        T_ReturningExpr => {
            return WALK!((*(node as *mut ReturningExpr)).retexpr);
        }
        T_AppendRelInfo => {
            let appinfo: *mut AppendRelInfo = node as *mut AppendRelInfo;

            if LIST_WALK!((*appinfo).translated_vars) {
                return true;
            }
        }
        T_PlaceHolderInfo => {
            return WALK!((*(node as *mut PlaceHolderInfo)).ph_var);
        }
        T_RangeTblFunction => {
            return WALK!((*(node as *mut RangeTblFunction)).funcexpr);
        }
        T_TableSampleClause => {
            let tsc: *mut TableSampleClause = node as *mut TableSampleClause;

            if LIST_WALK!((*tsc).args) {
                return true;
            }
            if WALK!((*tsc).repeatable) {
                return true;
            }
        }
        T_TableFunc => {
            let tf: *mut TableFunc = node as *mut TableFunc;

            if WALK!((*tf).ns_uris) {
                return true;
            }
            if WALK!((*tf).docexpr) {
                return true;
            }
            if WALK!((*tf).rowexpr) {
                return true;
            }
            if WALK!((*tf).colexprs) {
                return true;
            }
            if WALK!((*tf).coldefexprs) {
                return true;
            }
            if WALK!((*tf).colvalexprs) {
                return true;
            }
            if WALK!((*tf).passingvalexprs) {
                return true;
            }
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
    false

    /* The WALK() macro can be re-used below, but LIST_WALK() not so much */
    /* #undef LIST_WALK */
}

/*
 * query_tree_walker --- initiate a walk of a Query's expressions
 *
 * This routine exists just to reduce the number of places that need to know
 * where all the expression subtrees of a Query are.  Note it can be used
 * for starting a walk at top level of a Query regardless of whether the
 * walker intends to descend into subqueries.  It is also useful for
 * descending into subqueries within a walker.
 *
 * Some callers want to suppress visitation of certain items in the sub-Query,
 * typically because they need to process them specially, or don't actually
 * want to recurse into subqueries.  This is supported by the flags argument,
 * which is the bitwise OR of flag values to add or suppress visitation of
 * indicated items.  (More flag bits may be added as needed.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_tree_walker_impl(
    query: *mut Query,
    walker: tree_walker_callback,
    context: *mut c_void,
    flags: c_int,
) -> bool {
    /* WALK() as defined in expression_tree_walker_impl() */
    macro_rules! WALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n as *mut Node, context)
        };
    }

    Assert!(!query.is_null() && IsA(query, T_Query));

    /*
     * We don't walk any utilityStmt here. However, we can't easily assert
     * that it is absent, since there are at least two code paths by which
     * action statements from CREATE RULE end up here, and NOTIFY is allowed
     * in a rule action.
     */

    if WALK!((*query).targetList) {
        return true;
    }
    if WALK!((*query).withCheckOptions) {
        return true;
    }
    if WALK!((*query).onConflict) {
        return true;
    }
    if WALK!((*query).mergeActionList) {
        return true;
    }
    if WALK!((*query).mergeJoinCondition) {
        return true;
    }
    if WALK!((*query).returningList) {
        return true;
    }
    if WALK!((*query).jointree) {
        return true;
    }
    if WALK!((*query).setOperations) {
        return true;
    }
    if WALK!((*query).havingQual) {
        return true;
    }
    if WALK!((*query).limitOffset) {
        return true;
    }
    if WALK!((*query).limitCount) {
        return true;
    }

    /*
     * Most callers aren't interested in SortGroupClause nodes since those
     * don't contain actual expressions. However they do contain OIDs which
     * may be needed by dependency walkers etc.
     */
    if (flags & QTW_EXAMINE_SORTGROUP) != 0 {
        if WALK!((*query).groupClause) {
            return true;
        }
        if WALK!((*query).windowClause) {
            return true;
        }
        if WALK!((*query).sortClause) {
            return true;
        }
        if WALK!((*query).distinctClause) {
            return true;
        }
    } else {
        /*
         * But we need to walk the expressions under WindowClause nodes even
         * if we're not interested in SortGroupClause nodes.
         */
        let mut lc: *mut ListCell;

        foreach!(lc, (*query).windowClause, {
            let wc: *mut WindowClause = lfirst_node::<WindowClause>(T_WindowClause, lc);

            if WALK!((*wc).startOffset) {
                return true;
            }
            if WALK!((*wc).endOffset) {
                return true;
            }
        });
    }

    /*
     * groupingSets and rowMarks are not walked:
     *
     * groupingSets contain only ressortgrouprefs (integers) which are
     * meaningless without the corresponding groupClause or tlist.
     * Accordingly, any walker that needs to care about them needs to handle
     * them itself in its Query processing.
     *
     * rowMarks is not walked because it contains only rangetable indexes (and
     * flags etc.) and therefore should be handled at Query level similarly.
     */

    if (flags & QTW_IGNORE_CTE_SUBQUERIES) == 0 && WALK!((*query).cteList) {
        return true;
    }
    if (flags & QTW_IGNORE_RANGE_TABLE) == 0 {
        /* range_table_walker(): the macro's cast of the walker is the identity here */
        if range_table_walker_impl((*query).rtable, walker, context, flags) {
            return true;
        }
    }
    false
}

/*
 * range_table_walker is just the part of query_tree_walker that scans
 * a query's rangetable.  This is split out since it can be useful on
 * its own.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_table_walker_impl(
    rtable: *mut List,
    walker: tree_walker_callback,
    context: *mut c_void,
    flags: c_int,
) -> bool {
    let mut rt: *mut ListCell;

    foreach!(rt, rtable, {
        let rte: *mut RangeTblEntry = lfirst_node::<RangeTblEntry>(T_RangeTblEntry, rt);

        /* range_table_entry_walker(): the macro's cast of the walker is the identity here */
        if range_table_entry_walker_impl(rte, walker, context, flags) {
            return true;
        }
    });
    false
}

/*
 * Some callers even want to scan the expressions in individual RTEs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_table_entry_walker_impl(
    rte: *mut RangeTblEntry,
    walker: tree_walker_callback,
    context: *mut c_void,
    flags: c_int,
) -> bool {
    /* WALK() as defined in expression_tree_walker_impl() */
    macro_rules! WALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n as *mut Node, context)
        };
    }

    /*
     * Walkers might need to examine the RTE node itself either before or
     * after visiting its contents (or, conceivably, both).  Note that if you
     * specify neither flag, the walker won't be called on the RTE at all.
     */
    if (flags & QTW_EXAMINE_RTES_BEFORE) != 0 && WALK!(rte) {
        return true;
    }

    match (*rte).rtekind {
        RTE_RELATION => {
            if WALK!((*rte).tablesample) {
                return true;
            }
        }
        RTE_SUBQUERY => {
            if (flags & QTW_IGNORE_RT_SUBQUERIES) == 0 && WALK!((*rte).subquery) {
                return true;
            }
        }
        RTE_JOIN => {
            if (flags & QTW_IGNORE_JOINALIASES) == 0 && WALK!((*rte).joinaliasvars) {
                return true;
            }
        }
        RTE_FUNCTION => {
            if WALK!((*rte).functions) {
                return true;
            }
        }
        RTE_TABLEFUNC => {
            if WALK!((*rte).tablefunc) {
                return true;
            }
        }
        RTE_VALUES => {
            if WALK!((*rte).values_lists) {
                return true;
            }
        }
        RTE_CTE | RTE_NAMEDTUPLESTORE | RTE_RESULT => { /* nothing to do */ }
        RTE_GROUP => {
            if (flags & QTW_IGNORE_GROUPEXPRS) == 0 && WALK!((*rte).groupexprs) {
                return true;
            }
        }
        /* the C's switch has no default */
        _ => {}
    }

    if WALK!((*rte).securityQuals) {
        return true;
    }

    if (flags & QTW_EXAMINE_RTES_AFTER) != 0 && WALK!(rte) {
        return true;
    }

    false
}

/*
 * expression_tree_mutator() is designed to support routines that make a
 * modified copy of an expression tree, with some nodes being added,
 * removed, or replaced by new subtrees.  The original tree is (normally)
 * not changed.  Each recursion level is responsible for returning a copy of
 * (or appropriately modified substitute for) the subtree it is handed.
 * A mutator routine should look like this:
 *
 * Node * my_mutator (Node *node, my_struct *context)
 * {
 *		if (node == NULL)
 *			return NULL;
 *		// check for nodes that special work is required for, eg:
 *		if (IsA(node, Var))
 *		{
 *			... create and return modified copy of Var node
 *		}
 *		else if (IsA(node, ...))
 *		{
 *			... do special transformations of other node types
 *		}
 *		// for any node type not specially processed, do:
 *		return expression_tree_mutator(node, my_mutator, context);
 * }
 *
 * The "context" argument points to a struct that holds whatever context
 * information the mutator routine needs --- it can be used to return extra
 * data gathered by the mutator, too.  This argument is not touched by
 * expression_tree_mutator, but it is passed down to recursive sub-invocations
 * of my_mutator.  The tree walk is started from a setup routine that
 * fills in the appropriate context struct, calls my_mutator with the
 * top-level node of the tree, and does any required post-processing.
 *
 * Each level of recursion must return an appropriately modified Node.
 * If expression_tree_mutator() is called, it will make an exact copy
 * of the given Node, but invoke my_mutator() to copy the sub-node(s)
 * of that Node.  In this way, my_mutator() has full control over the
 * copying process but need not directly deal with expression trees
 * that it has no interest in.
 *
 * Just as for expression_tree_walker, the node types handled by
 * expression_tree_mutator include all those normally found in target lists
 * and qualifier clauses during the planning stage.
 *
 * expression_tree_mutator will handle SubLink nodes by recursing normally
 * into the "testexpr" subtree (which is an expression belonging to the outer
 * plan).  It will also call the mutator on the sub-Query node; however, when
 * expression_tree_mutator itself is called on a Query node, it does nothing
 * and returns the unmodified Query node.  The net effect is that unless the
 * mutator does something special at a Query node, sub-selects will not be
 * visited or modified; the original sub-select will be linked to by the new
 * SubLink node.  Mutators that want to descend into sub-selects will usually
 * do so by recognizing Query nodes and calling query_tree_mutator (below).
 *
 * expression_tree_mutator will handle a SubPlan node by recursing into the
 * "testexpr" and the "args" list (which belong to the outer plan), but it
 * will simply copy the link to the inner plan, since that's typically what
 * expression tree mutators want.  A mutator that wants to modify the subplan
 * can force appropriate behavior by recognizing SubPlan expression nodes
 * and doing the right thing.
 */

/*
 * #define FLATCOPY(newnode, node, nodetype)  \
 *	( (newnode) = palloc_object(nodetype), \
 *	  memcpy((newnode), (node), sizeof(nodetype)) )
 *
 * Used here and in query_tree_mutator_impl() and range_table_mutator_impl(),
 * as the C's #define is.  The size is the bindgen struct's, which is the C's
 * sizeof.
 */
macro_rules! FLATCOPY {
    ($newnode:expr, $node:expr, $nodetype:ty) => {{
        $newnode = palloc_object::<$nodetype>();
        memcpy(
            $newnode as *mut c_void,
            $node as *const c_void,
            size_of::<$nodetype>(),
        );
    }};
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn expression_tree_mutator_impl(
    node: *mut Node,
    mutator: tree_mutator_callback,
    context: *mut c_void,
) -> *mut Node {
    pg_func!(expression_tree_mutator_impl);
    /*
     * The mutator has already decided not to modify the current node, but we
     * must call the mutator for any sub-nodes.
     */

    /*
     * #define MUTATE(newfield, oldfield, fieldtype)  \
     *		( (newfield) = (fieldtype) mutator((Node *) (oldfield), context) )
     */
    macro_rules! MUTATE {
        ($newfield:expr, $oldfield:expr, $fieldtype:ty) => {
            $newfield = mutator.unwrap_unchecked()($oldfield as *mut Node, context) as $fieldtype
        };
    }

    if node.is_null() {
        return core::ptr::null_mut();
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    match nodeTag(node) {
        /*
         * Primitive node types with no expression subnodes.  Var and
         * Const are frequent enough to deserve special cases, the others
         * we just use copyObject for.
         */
        T_Var => {
            let var: *mut Var = node as *mut Var;
            let newnode: *mut Var;

            FLATCOPY!(newnode, var, Var);
            /* Assume we need not copy the varnullingrels bitmapset */
            return newnode as *mut Node;
        }
        T_Const => {
            let oldnode: *mut Const = node as *mut Const;
            let newnode: *mut Const;

            FLATCOPY!(newnode, oldnode, Const);
            /* XXX we don't bother with datumCopy; should we? */
            return newnode as *mut Node;
        }
        T_Param
        | T_CaseTestExpr
        | T_SQLValueFunction
        | T_JsonFormat
        | T_CoerceToDomainValue
        | T_SetToDefault
        | T_CurrentOfExpr
        | T_NextValueExpr
        | T_RangeTblRef
        | T_SortGroupClause
        | T_CTESearchClause
        | T_MergeSupportFunc => {
            return copyObject(node);
        }
        T_WithCheckOption => {
            let wco: *mut WithCheckOption = node as *mut WithCheckOption;
            let newnode: *mut WithCheckOption;

            FLATCOPY!(newnode, wco, WithCheckOption);
            MUTATE!((*newnode).qual, (*wco).qual, *mut Node);
            return newnode as *mut Node;
        }
        T_Aggref => {
            let aggref: *mut Aggref = node as *mut Aggref;
            let newnode: *mut Aggref;

            FLATCOPY!(newnode, aggref, Aggref);
            /* assume mutation doesn't change types of arguments */
            (*newnode).aggargtypes = list_copy((*aggref).aggargtypes);
            MUTATE!((*newnode).aggdirectargs, (*aggref).aggdirectargs, *mut List);
            MUTATE!((*newnode).args, (*aggref).args, *mut List);
            MUTATE!((*newnode).aggorder, (*aggref).aggorder, *mut List);
            MUTATE!((*newnode).aggdistinct, (*aggref).aggdistinct, *mut List);
            MUTATE!((*newnode).aggfilter, (*aggref).aggfilter, *mut Expr);
            return newnode as *mut Node;
        }
        T_GroupingFunc => {
            let grouping: *mut GroupingFunc = node as *mut GroupingFunc;
            let newnode: *mut GroupingFunc;

            FLATCOPY!(newnode, grouping, GroupingFunc);
            MUTATE!((*newnode).args, (*grouping).args, *mut List);

            /*
             * We assume here that mutating the arguments does not change
             * the semantics, i.e. that the arguments are not mutated in a
             * way that makes them semantically different from their
             * previously matching expressions in the GROUP BY clause.
             *
             * If a mutator somehow wanted to do this, it would have to
             * handle the refs and cols lists itself as appropriate.
             */
            (*newnode).refs = list_copy((*grouping).refs);
            (*newnode).cols = list_copy((*grouping).cols);

            return newnode as *mut Node;
        }
        T_WindowFunc => {
            let wfunc: *mut WindowFunc = node as *mut WindowFunc;
            let newnode: *mut WindowFunc;

            FLATCOPY!(newnode, wfunc, WindowFunc);
            MUTATE!((*newnode).args, (*wfunc).args, *mut List);
            MUTATE!((*newnode).aggfilter, (*wfunc).aggfilter, *mut Expr);
            return newnode as *mut Node;
        }
        T_WindowFuncRunCondition => {
            let wfuncrc: *mut WindowFuncRunCondition = node as *mut WindowFuncRunCondition;
            let newnode: *mut WindowFuncRunCondition;

            FLATCOPY!(newnode, wfuncrc, WindowFuncRunCondition);
            MUTATE!((*newnode).arg, (*wfuncrc).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_SubscriptingRef => {
            let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;
            let newnode: *mut SubscriptingRef;

            FLATCOPY!(newnode, sbsref, SubscriptingRef);
            MUTATE!(
                (*newnode).refupperindexpr,
                (*sbsref).refupperindexpr,
                *mut List
            );
            MUTATE!(
                (*newnode).reflowerindexpr,
                (*sbsref).reflowerindexpr,
                *mut List
            );
            MUTATE!((*newnode).refexpr, (*sbsref).refexpr, *mut Expr);
            MUTATE!((*newnode).refassgnexpr, (*sbsref).refassgnexpr, *mut Expr);

            return newnode as *mut Node;
        }
        T_FuncExpr => {
            let expr: *mut FuncExpr = node as *mut FuncExpr;
            let newnode: *mut FuncExpr;

            FLATCOPY!(newnode, expr, FuncExpr);
            MUTATE!((*newnode).args, (*expr).args, *mut List);
            return newnode as *mut Node;
        }
        T_NamedArgExpr => {
            let nexpr: *mut NamedArgExpr = node as *mut NamedArgExpr;
            let newnode: *mut NamedArgExpr;

            FLATCOPY!(newnode, nexpr, NamedArgExpr);
            MUTATE!((*newnode).arg, (*nexpr).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_OpExpr => {
            let expr: *mut OpExpr = node as *mut OpExpr;
            let newnode: *mut OpExpr;

            FLATCOPY!(newnode, expr, OpExpr);
            MUTATE!((*newnode).args, (*expr).args, *mut List);
            return newnode as *mut Node;
        }
        T_DistinctExpr => {
            let expr: *mut DistinctExpr = node as *mut DistinctExpr;
            let newnode: *mut DistinctExpr;

            FLATCOPY!(newnode, expr, DistinctExpr);
            MUTATE!((*newnode).args, (*expr).args, *mut List);
            return newnode as *mut Node;
        }
        T_NullIfExpr => {
            let expr: *mut NullIfExpr = node as *mut NullIfExpr;
            let newnode: *mut NullIfExpr;

            FLATCOPY!(newnode, expr, NullIfExpr);
            MUTATE!((*newnode).args, (*expr).args, *mut List);
            return newnode as *mut Node;
        }
        T_ScalarArrayOpExpr => {
            let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;
            let newnode: *mut ScalarArrayOpExpr;

            FLATCOPY!(newnode, expr, ScalarArrayOpExpr);
            MUTATE!((*newnode).args, (*expr).args, *mut List);
            return newnode as *mut Node;
        }
        T_BoolExpr => {
            let expr: *mut BoolExpr = node as *mut BoolExpr;
            let newnode: *mut BoolExpr;

            FLATCOPY!(newnode, expr, BoolExpr);
            MUTATE!((*newnode).args, (*expr).args, *mut List);
            return newnode as *mut Node;
        }
        T_SubLink => {
            let sublink: *mut SubLink = node as *mut SubLink;
            let newnode: *mut SubLink;

            FLATCOPY!(newnode, sublink, SubLink);
            MUTATE!((*newnode).testexpr, (*sublink).testexpr, *mut Node);

            /*
             * Also invoke the mutator on the sublink's Query node, so it
             * can recurse into the sub-query if it wants to.
             */
            MUTATE!((*newnode).subselect, (*sublink).subselect, *mut Node);
            return newnode as *mut Node;
        }
        T_SubPlan => {
            let subplan: *mut SubPlan = node as *mut SubPlan;
            let newnode: *mut SubPlan;

            FLATCOPY!(newnode, subplan, SubPlan);
            /* transform testexpr */
            MUTATE!((*newnode).testexpr, (*subplan).testexpr, *mut Node);
            /* transform args list (params to be passed to subplan) */
            MUTATE!((*newnode).args, (*subplan).args, *mut List);
            /* but not the sub-Plan itself, which is referenced as-is */
            return newnode as *mut Node;
        }
        T_AlternativeSubPlan => {
            let asplan: *mut AlternativeSubPlan = node as *mut AlternativeSubPlan;
            let newnode: *mut AlternativeSubPlan;

            FLATCOPY!(newnode, asplan, AlternativeSubPlan);
            MUTATE!((*newnode).subplans, (*asplan).subplans, *mut List);
            return newnode as *mut Node;
        }
        T_FieldSelect => {
            let fselect: *mut FieldSelect = node as *mut FieldSelect;
            let newnode: *mut FieldSelect;

            FLATCOPY!(newnode, fselect, FieldSelect);
            MUTATE!((*newnode).arg, (*fselect).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_FieldStore => {
            let fstore: *mut FieldStore = node as *mut FieldStore;
            let newnode: *mut FieldStore;

            FLATCOPY!(newnode, fstore, FieldStore);
            MUTATE!((*newnode).arg, (*fstore).arg, *mut Expr);
            MUTATE!((*newnode).newvals, (*fstore).newvals, *mut List);
            (*newnode).fieldnums = list_copy((*fstore).fieldnums);
            return newnode as *mut Node;
        }
        T_RelabelType => {
            let relabel: *mut RelabelType = node as *mut RelabelType;
            let newnode: *mut RelabelType;

            FLATCOPY!(newnode, relabel, RelabelType);
            MUTATE!((*newnode).arg, (*relabel).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_CoerceViaIO => {
            let iocoerce: *mut CoerceViaIO = node as *mut CoerceViaIO;
            let newnode: *mut CoerceViaIO;

            FLATCOPY!(newnode, iocoerce, CoerceViaIO);
            MUTATE!((*newnode).arg, (*iocoerce).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_ArrayCoerceExpr => {
            let acoerce: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;
            let newnode: *mut ArrayCoerceExpr;

            FLATCOPY!(newnode, acoerce, ArrayCoerceExpr);
            MUTATE!((*newnode).arg, (*acoerce).arg, *mut Expr);
            MUTATE!((*newnode).elemexpr, (*acoerce).elemexpr, *mut Expr);
            return newnode as *mut Node;
        }
        T_ConvertRowtypeExpr => {
            let convexpr: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;
            let newnode: *mut ConvertRowtypeExpr;

            FLATCOPY!(newnode, convexpr, ConvertRowtypeExpr);
            MUTATE!((*newnode).arg, (*convexpr).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_CollateExpr => {
            let collate: *mut CollateExpr = node as *mut CollateExpr;
            let newnode: *mut CollateExpr;

            FLATCOPY!(newnode, collate, CollateExpr);
            MUTATE!((*newnode).arg, (*collate).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_CaseExpr => {
            let caseexpr: *mut CaseExpr = node as *mut CaseExpr;
            let newnode: *mut CaseExpr;

            FLATCOPY!(newnode, caseexpr, CaseExpr);
            MUTATE!((*newnode).arg, (*caseexpr).arg, *mut Expr);
            MUTATE!((*newnode).args, (*caseexpr).args, *mut List);
            MUTATE!((*newnode).defresult, (*caseexpr).defresult, *mut Expr);
            return newnode as *mut Node;
        }
        T_CaseWhen => {
            let casewhen: *mut CaseWhen = node as *mut CaseWhen;
            let newnode: *mut CaseWhen;

            FLATCOPY!(newnode, casewhen, CaseWhen);
            MUTATE!((*newnode).expr, (*casewhen).expr, *mut Expr);
            MUTATE!((*newnode).result, (*casewhen).result, *mut Expr);
            return newnode as *mut Node;
        }
        T_ArrayExpr => {
            let arrayexpr: *mut ArrayExpr = node as *mut ArrayExpr;
            let newnode: *mut ArrayExpr;

            FLATCOPY!(newnode, arrayexpr, ArrayExpr);
            MUTATE!((*newnode).elements, (*arrayexpr).elements, *mut List);
            return newnode as *mut Node;
        }
        T_RowExpr => {
            let rowexpr: *mut RowExpr = node as *mut RowExpr;
            let newnode: *mut RowExpr;

            FLATCOPY!(newnode, rowexpr, RowExpr);
            MUTATE!((*newnode).args, (*rowexpr).args, *mut List);
            /* Assume colnames needn't be duplicated */
            return newnode as *mut Node;
        }
        T_RowCompareExpr => {
            let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;
            let newnode: *mut RowCompareExpr;

            FLATCOPY!(newnode, rcexpr, RowCompareExpr);
            MUTATE!((*newnode).largs, (*rcexpr).largs, *mut List);
            MUTATE!((*newnode).rargs, (*rcexpr).rargs, *mut List);
            return newnode as *mut Node;
        }
        T_CoalesceExpr => {
            let coalesceexpr: *mut CoalesceExpr = node as *mut CoalesceExpr;
            let newnode: *mut CoalesceExpr;

            FLATCOPY!(newnode, coalesceexpr, CoalesceExpr);
            MUTATE!((*newnode).args, (*coalesceexpr).args, *mut List);
            return newnode as *mut Node;
        }
        T_MinMaxExpr => {
            let minmaxexpr: *mut MinMaxExpr = node as *mut MinMaxExpr;
            let newnode: *mut MinMaxExpr;

            FLATCOPY!(newnode, minmaxexpr, MinMaxExpr);
            MUTATE!((*newnode).args, (*minmaxexpr).args, *mut List);
            return newnode as *mut Node;
        }
        T_XmlExpr => {
            let xexpr: *mut XmlExpr = node as *mut XmlExpr;
            let newnode: *mut XmlExpr;

            FLATCOPY!(newnode, xexpr, XmlExpr);
            MUTATE!((*newnode).named_args, (*xexpr).named_args, *mut List);
            /* assume mutator does not care about arg_names */
            MUTATE!((*newnode).args, (*xexpr).args, *mut List);
            return newnode as *mut Node;
        }
        T_JsonReturning => {
            let jr: *mut JsonReturning = node as *mut JsonReturning;
            let newnode: *mut JsonReturning;

            FLATCOPY!(newnode, jr, JsonReturning);
            MUTATE!((*newnode).format, (*jr).format, *mut JsonFormat);

            return newnode as *mut Node;
        }
        T_JsonValueExpr => {
            let jve: *mut JsonValueExpr = node as *mut JsonValueExpr;
            let newnode: *mut JsonValueExpr;

            FLATCOPY!(newnode, jve, JsonValueExpr);
            MUTATE!((*newnode).raw_expr, (*jve).raw_expr, *mut Expr);
            MUTATE!((*newnode).formatted_expr, (*jve).formatted_expr, *mut Expr);
            MUTATE!((*newnode).format, (*jve).format, *mut JsonFormat);

            return newnode as *mut Node;
        }
        T_JsonConstructorExpr => {
            let jce: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;
            let newnode: *mut JsonConstructorExpr;

            FLATCOPY!(newnode, jce, JsonConstructorExpr);
            MUTATE!((*newnode).args, (*jce).args, *mut List);
            MUTATE!((*newnode).func, (*jce).func, *mut Expr);
            MUTATE!((*newnode).coercion, (*jce).coercion, *mut Expr);
            MUTATE!((*newnode).returning, (*jce).returning, *mut JsonReturning);

            return newnode as *mut Node;
        }
        T_JsonIsPredicate => {
            let pred: *mut JsonIsPredicate = node as *mut JsonIsPredicate;
            let newnode: *mut JsonIsPredicate;

            FLATCOPY!(newnode, pred, JsonIsPredicate);
            MUTATE!((*newnode).expr, (*pred).expr, *mut Node);
            MUTATE!((*newnode).format, (*pred).format, *mut JsonFormat);

            return newnode as *mut Node;
        }
        T_JsonExpr => {
            let jexpr: *mut JsonExpr = node as *mut JsonExpr;
            let newnode: *mut JsonExpr;

            FLATCOPY!(newnode, jexpr, JsonExpr);
            MUTATE!(
                (*newnode).formatted_expr,
                (*jexpr).formatted_expr,
                *mut Node
            );
            MUTATE!((*newnode).path_spec, (*jexpr).path_spec, *mut Node);
            MUTATE!(
                (*newnode).passing_values,
                (*jexpr).passing_values,
                *mut List
            );
            /* assume mutator does not care about passing_names */
            MUTATE!((*newnode).on_empty, (*jexpr).on_empty, *mut JsonBehavior);
            MUTATE!((*newnode).on_error, (*jexpr).on_error, *mut JsonBehavior);
            return newnode as *mut Node;
        }
        T_JsonBehavior => {
            let behavior: *mut JsonBehavior = node as *mut JsonBehavior;
            let newnode: *mut JsonBehavior;

            FLATCOPY!(newnode, behavior, JsonBehavior);
            MUTATE!((*newnode).expr, (*behavior).expr, *mut Node);
            return newnode as *mut Node;
        }
        T_NullTest => {
            let ntest: *mut NullTest = node as *mut NullTest;
            let newnode: *mut NullTest;

            FLATCOPY!(newnode, ntest, NullTest);
            MUTATE!((*newnode).arg, (*ntest).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_BooleanTest => {
            let btest: *mut BooleanTest = node as *mut BooleanTest;
            let newnode: *mut BooleanTest;

            FLATCOPY!(newnode, btest, BooleanTest);
            MUTATE!((*newnode).arg, (*btest).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_CoerceToDomain => {
            let ctest: *mut CoerceToDomain = node as *mut CoerceToDomain;
            let newnode: *mut CoerceToDomain;

            FLATCOPY!(newnode, ctest, CoerceToDomain);
            MUTATE!((*newnode).arg, (*ctest).arg, *mut Expr);
            return newnode as *mut Node;
        }
        T_ReturningExpr => {
            let rexpr: *mut ReturningExpr = node as *mut ReturningExpr;
            let newnode: *mut ReturningExpr;

            FLATCOPY!(newnode, rexpr, ReturningExpr);
            MUTATE!((*newnode).retexpr, (*rexpr).retexpr, *mut Expr);
            return newnode as *mut Node;
        }
        T_TargetEntry => {
            let targetentry: *mut TargetEntry = node as *mut TargetEntry;
            let newnode: *mut TargetEntry;

            FLATCOPY!(newnode, targetentry, TargetEntry);
            MUTATE!((*newnode).expr, (*targetentry).expr, *mut Expr);
            return newnode as *mut Node;
        }
        T_Query => {
            /* Do nothing with a sub-Query, per discussion above */
            return node;
        }
        T_WindowClause => {
            let wc: *mut WindowClause = node as *mut WindowClause;
            let newnode: *mut WindowClause;

            FLATCOPY!(newnode, wc, WindowClause);
            MUTATE!((*newnode).partitionClause, (*wc).partitionClause, *mut List);
            MUTATE!((*newnode).orderClause, (*wc).orderClause, *mut List);
            MUTATE!((*newnode).startOffset, (*wc).startOffset, *mut Node);
            MUTATE!((*newnode).endOffset, (*wc).endOffset, *mut Node);
            return newnode as *mut Node;
        }
        T_CTECycleClause => {
            let cc: *mut CTECycleClause = node as *mut CTECycleClause;
            let newnode: *mut CTECycleClause;

            FLATCOPY!(newnode, cc, CTECycleClause);
            MUTATE!(
                (*newnode).cycle_mark_value,
                (*cc).cycle_mark_value,
                *mut Node
            );
            MUTATE!(
                (*newnode).cycle_mark_default,
                (*cc).cycle_mark_default,
                *mut Node
            );
            return newnode as *mut Node;
        }
        T_CommonTableExpr => {
            let cte: *mut CommonTableExpr = node as *mut CommonTableExpr;
            let newnode: *mut CommonTableExpr;

            FLATCOPY!(newnode, cte, CommonTableExpr);

            /*
             * Also invoke the mutator on the CTE's Query node, so it can
             * recurse into the sub-query if it wants to.
             */
            MUTATE!((*newnode).ctequery, (*cte).ctequery, *mut Node);

            MUTATE!(
                (*newnode).search_clause,
                (*cte).search_clause,
                *mut CTESearchClause
            );
            MUTATE!(
                (*newnode).cycle_clause,
                (*cte).cycle_clause,
                *mut CTECycleClause
            );

            return newnode as *mut Node;
        }
        T_PartitionBoundSpec => {
            let pbs: *mut PartitionBoundSpec = node as *mut PartitionBoundSpec;
            let newnode: *mut PartitionBoundSpec;

            FLATCOPY!(newnode, pbs, PartitionBoundSpec);
            MUTATE!((*newnode).listdatums, (*pbs).listdatums, *mut List);
            MUTATE!((*newnode).lowerdatums, (*pbs).lowerdatums, *mut List);
            MUTATE!((*newnode).upperdatums, (*pbs).upperdatums, *mut List);
            return newnode as *mut Node;
        }
        T_PartitionRangeDatum => {
            let prd: *mut PartitionRangeDatum = node as *mut PartitionRangeDatum;
            let newnode: *mut PartitionRangeDatum;

            FLATCOPY!(newnode, prd, PartitionRangeDatum);
            MUTATE!((*newnode).value, (*prd).value, *mut Node);
            return newnode as *mut Node;
        }
        T_List => {
            /*
             * We assume the mutator isn't interested in the list nodes
             * per se, so just invoke it on each list element. NOTE: this
             * would fail badly on a list with integer elements!
             */
            let mut resultlist: *mut List;
            let mut temp: *mut ListCell;

            resultlist = NIL;
            foreach!(temp, node as *mut List, {
                resultlist = lappend(
                    resultlist,
                    mutator.unwrap_unchecked()(*lfirst(temp) as *mut Node, context) as *mut c_void,
                );
            });
            return resultlist as *mut Node;
        }
        T_FromExpr => {
            let from: *mut FromExpr = node as *mut FromExpr;
            let newnode: *mut FromExpr;

            FLATCOPY!(newnode, from, FromExpr);
            MUTATE!((*newnode).fromlist, (*from).fromlist, *mut List);
            MUTATE!((*newnode).quals, (*from).quals, *mut Node);
            return newnode as *mut Node;
        }
        T_OnConflictExpr => {
            let oc: *mut OnConflictExpr = node as *mut OnConflictExpr;
            let newnode: *mut OnConflictExpr;

            FLATCOPY!(newnode, oc, OnConflictExpr);
            MUTATE!((*newnode).arbiterElems, (*oc).arbiterElems, *mut List);
            MUTATE!((*newnode).arbiterWhere, (*oc).arbiterWhere, *mut Node);
            MUTATE!((*newnode).onConflictSet, (*oc).onConflictSet, *mut List);
            MUTATE!((*newnode).onConflictWhere, (*oc).onConflictWhere, *mut Node);
            MUTATE!((*newnode).exclRelTlist, (*oc).exclRelTlist, *mut List);

            return newnode as *mut Node;
        }
        T_MergeAction => {
            let action: *mut MergeAction = node as *mut MergeAction;
            let newnode: *mut MergeAction;

            FLATCOPY!(newnode, action, MergeAction);
            MUTATE!((*newnode).qual, (*action).qual, *mut Node);
            MUTATE!((*newnode).targetList, (*action).targetList, *mut List);

            return newnode as *mut Node;
        }
        T_PartitionPruneStepOp => {
            let opstep: *mut PartitionPruneStepOp = node as *mut PartitionPruneStepOp;
            let newnode: *mut PartitionPruneStepOp;

            FLATCOPY!(newnode, opstep, PartitionPruneStepOp);
            MUTATE!((*newnode).exprs, (*opstep).exprs, *mut List);

            return newnode as *mut Node;
        }
        T_PartitionPruneStepCombine => {
            /* no expression sub-nodes */
            return copyObject(node);
        }
        T_JoinExpr => {
            let join: *mut JoinExpr = node as *mut JoinExpr;
            let newnode: *mut JoinExpr;

            FLATCOPY!(newnode, join, JoinExpr);
            MUTATE!((*newnode).larg, (*join).larg, *mut Node);
            MUTATE!((*newnode).rarg, (*join).rarg, *mut Node);
            MUTATE!((*newnode).quals, (*join).quals, *mut Node);
            /* We do not mutate alias or using by default */
            return newnode as *mut Node;
        }
        T_SetOperationStmt => {
            let setop: *mut SetOperationStmt = node as *mut SetOperationStmt;
            let newnode: *mut SetOperationStmt;

            FLATCOPY!(newnode, setop, SetOperationStmt);
            MUTATE!((*newnode).larg, (*setop).larg, *mut Node);
            MUTATE!((*newnode).rarg, (*setop).rarg, *mut Node);
            /* We do not mutate groupClauses by default */
            return newnode as *mut Node;
        }
        T_IndexClause => {
            let iclause: *mut IndexClause = node as *mut IndexClause;
            let newnode: *mut IndexClause;

            FLATCOPY!(newnode, iclause, IndexClause);
            MUTATE!((*newnode).rinfo, (*iclause).rinfo, *mut RestrictInfo);
            MUTATE!((*newnode).indexquals, (*iclause).indexquals, *mut List);
            return newnode as *mut Node;
        }
        T_PlaceHolderVar => {
            let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;
            let newnode: *mut PlaceHolderVar;

            FLATCOPY!(newnode, phv, PlaceHolderVar);
            MUTATE!((*newnode).phexpr, (*phv).phexpr, *mut Expr);
            /* Assume we need not copy the relids bitmapsets */
            return newnode as *mut Node;
        }
        T_InferenceElem => {
            let inferenceelemdexpr: *mut InferenceElem = node as *mut InferenceElem;
            let newnode: *mut InferenceElem;

            FLATCOPY!(newnode, inferenceelemdexpr, InferenceElem);
            MUTATE!((*newnode).expr, (*newnode).expr, *mut Node);
            return newnode as *mut Node;
        }
        T_AppendRelInfo => {
            let appinfo: *mut AppendRelInfo = node as *mut AppendRelInfo;
            let newnode: *mut AppendRelInfo;

            FLATCOPY!(newnode, appinfo, AppendRelInfo);
            MUTATE!(
                (*newnode).translated_vars,
                (*appinfo).translated_vars,
                *mut List
            );
            /* Assume nothing need be done with parent_colnos[] */
            return newnode as *mut Node;
        }
        T_PlaceHolderInfo => {
            let phinfo: *mut PlaceHolderInfo = node as *mut PlaceHolderInfo;
            let newnode: *mut PlaceHolderInfo;

            FLATCOPY!(newnode, phinfo, PlaceHolderInfo);
            MUTATE!((*newnode).ph_var, (*phinfo).ph_var, *mut PlaceHolderVar);
            /* Assume we need not copy the relids bitmapsets */
            return newnode as *mut Node;
        }
        T_RangeTblFunction => {
            let rtfunc: *mut RangeTblFunction = node as *mut RangeTblFunction;
            let newnode: *mut RangeTblFunction;

            FLATCOPY!(newnode, rtfunc, RangeTblFunction);
            MUTATE!((*newnode).funcexpr, (*rtfunc).funcexpr, *mut Node);
            /* Assume we need not copy the coldef info lists */
            return newnode as *mut Node;
        }
        T_TableSampleClause => {
            let tsc: *mut TableSampleClause = node as *mut TableSampleClause;
            let newnode: *mut TableSampleClause;

            FLATCOPY!(newnode, tsc, TableSampleClause);
            MUTATE!((*newnode).args, (*tsc).args, *mut List);
            MUTATE!((*newnode).repeatable, (*tsc).repeatable, *mut Expr);
            return newnode as *mut Node;
        }
        T_TableFunc => {
            let tf: *mut TableFunc = node as *mut TableFunc;
            let newnode: *mut TableFunc;

            FLATCOPY!(newnode, tf, TableFunc);
            MUTATE!((*newnode).ns_uris, (*tf).ns_uris, *mut List);
            MUTATE!((*newnode).docexpr, (*tf).docexpr, *mut Node);
            MUTATE!((*newnode).rowexpr, (*tf).rowexpr, *mut Node);
            MUTATE!((*newnode).colexprs, (*tf).colexprs, *mut List);
            MUTATE!((*newnode).coldefexprs, (*tf).coldefexprs, *mut List);
            MUTATE!((*newnode).colvalexprs, (*tf).colvalexprs, *mut List);
            MUTATE!((*newnode).passingvalexprs, (*tf).passingvalexprs, *mut List);
            return newnode as *mut Node;
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
    /* can't get here, but keep compiler happy */
    /* return NULL; */
}

/*
 * query_tree_mutator --- initiate modification of a Query's expressions
 *
 * This routine exists just to reduce the number of places that need to know
 * where all the expression subtrees of a Query are.  Note it can be used
 * for starting a walk at top level of a Query regardless of whether the
 * mutator intends to descend into subqueries.  It is also useful for
 * descending into subqueries within a mutator.
 *
 * Some callers want to suppress mutating of certain items in the Query,
 * typically because they need to process them specially, or don't actually
 * want to recurse into subqueries.  This is supported by the flags argument,
 * which is the bitwise OR of flag values to suppress mutating of
 * indicated items.  (More flag bits may be added as needed.)
 *
 * Normally the top-level Query node itself is copied, but some callers want
 * it to be modified in-place; they must pass QTW_DONT_COPY_QUERY in flags.
 * All modified substructure is safely copied in any case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_tree_mutator_impl(
    mut query: *mut Query,
    mutator: tree_mutator_callback,
    context: *mut c_void,
    flags: c_int,
) -> *mut Query {
    /* MUTATE() as defined in expression_tree_mutator_impl() */
    macro_rules! MUTATE {
        ($newfield:expr, $oldfield:expr, $fieldtype:ty) => {
            $newfield = mutator.unwrap_unchecked()($oldfield as *mut Node, context) as $fieldtype
        };
    }

    Assert!(!query.is_null() && IsA(query, T_Query));

    if (flags & QTW_DONT_COPY_QUERY) == 0 {
        let newquery: *mut Query;

        FLATCOPY!(newquery, query, Query);
        query = newquery;
    }

    MUTATE!((*query).targetList, (*query).targetList, *mut List);
    MUTATE!(
        (*query).withCheckOptions,
        (*query).withCheckOptions,
        *mut List
    );
    MUTATE!(
        (*query).onConflict,
        (*query).onConflict,
        *mut OnConflictExpr
    );
    MUTATE!(
        (*query).mergeActionList,
        (*query).mergeActionList,
        *mut List
    );
    MUTATE!(
        (*query).mergeJoinCondition,
        (*query).mergeJoinCondition,
        *mut Node
    );
    MUTATE!((*query).returningList, (*query).returningList, *mut List);
    MUTATE!((*query).jointree, (*query).jointree, *mut FromExpr);
    MUTATE!((*query).setOperations, (*query).setOperations, *mut Node);
    MUTATE!((*query).havingQual, (*query).havingQual, *mut Node);
    MUTATE!((*query).limitOffset, (*query).limitOffset, *mut Node);
    MUTATE!((*query).limitCount, (*query).limitCount, *mut Node);

    /*
     * Most callers aren't interested in SortGroupClause nodes since those
     * don't contain actual expressions. However they do contain OIDs, which
     * may be of interest to some mutators.
     */

    if (flags & QTW_EXAMINE_SORTGROUP) != 0 {
        MUTATE!((*query).groupClause, (*query).groupClause, *mut List);
        MUTATE!((*query).windowClause, (*query).windowClause, *mut List);
        MUTATE!((*query).sortClause, (*query).sortClause, *mut List);
        MUTATE!((*query).distinctClause, (*query).distinctClause, *mut List);
    } else {
        /*
         * But we need to mutate the expressions under WindowClause nodes even
         * if we're not interested in SortGroupClause nodes.
         */
        let mut resultlist: *mut List;
        let mut temp: *mut ListCell;

        resultlist = NIL;
        foreach!(temp, (*query).windowClause, {
            let wc: *mut WindowClause = lfirst_node::<WindowClause>(T_WindowClause, temp);
            let newnode: *mut WindowClause;

            FLATCOPY!(newnode, wc, WindowClause);
            MUTATE!((*newnode).startOffset, (*wc).startOffset, *mut Node);
            MUTATE!((*newnode).endOffset, (*wc).endOffset, *mut Node);

            resultlist = lappend(resultlist, newnode as *mut c_void);
        });
        (*query).windowClause = resultlist;
    }

    /*
     * groupingSets and rowMarks are not mutated:
     *
     * groupingSets contain only ressortgroup refs (integers) which are
     * meaningless without the groupClause or tlist. Accordingly, any mutator
     * that needs to care about them needs to handle them itself in its Query
     * processing.
     *
     * rowMarks contains only rangetable indexes (and flags etc.) and
     * therefore should be handled at Query level similarly.
     */

    if (flags & QTW_IGNORE_CTE_SUBQUERIES) == 0 {
        MUTATE!((*query).cteList, (*query).cteList, *mut List);
    } else {
        /* else copy CTE list as-is */
        (*query).cteList = copyObject((*query).cteList);
    }
    /* range_table_mutator(): the macro's cast of the mutator is the identity here */
    (*query).rtable = range_table_mutator_impl((*query).rtable, mutator, context, flags);
    query
}

/*
 * range_table_mutator is just the part of query_tree_mutator that processes
 * a query's rangetable.  This is split out since it can be useful on
 * its own.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_table_mutator_impl(
    rtable: *mut List,
    mutator: tree_mutator_callback,
    context: *mut c_void,
    flags: c_int,
) -> *mut List {
    /* MUTATE() as defined in expression_tree_mutator_impl() */
    macro_rules! MUTATE {
        ($newfield:expr, $oldfield:expr, $fieldtype:ty) => {
            $newfield = mutator.unwrap_unchecked()($oldfield as *mut Node, context) as $fieldtype
        };
    }

    let mut newrt: *mut List = NIL;
    let mut rt: *mut ListCell;

    foreach!(rt, rtable, {
        let rte: *mut RangeTblEntry = *lfirst(rt) as *mut RangeTblEntry;
        let newrte: *mut RangeTblEntry;

        FLATCOPY!(newrte, rte, RangeTblEntry);
        match (*rte).rtekind {
            RTE_RELATION => {
                MUTATE!(
                    (*newrte).tablesample,
                    (*rte).tablesample,
                    *mut TableSampleClause
                );
                /* we don't bother to copy eref, aliases, etc; OK? */
            }
            RTE_SUBQUERY => {
                if (flags & QTW_IGNORE_RT_SUBQUERIES) == 0 {
                    MUTATE!((*newrte).subquery, (*rte).subquery, *mut Query);
                } else {
                    /* else, copy RT subqueries as-is */
                    (*newrte).subquery = copyObject((*rte).subquery);
                }
            }
            RTE_JOIN => {
                if (flags & QTW_IGNORE_JOINALIASES) == 0 {
                    MUTATE!((*newrte).joinaliasvars, (*rte).joinaliasvars, *mut List);
                } else {
                    /* else, copy join aliases as-is */
                    (*newrte).joinaliasvars = copyObject((*rte).joinaliasvars);
                }
            }
            RTE_FUNCTION => {
                MUTATE!((*newrte).functions, (*rte).functions, *mut List);
            }
            RTE_TABLEFUNC => {
                MUTATE!((*newrte).tablefunc, (*rte).tablefunc, *mut TableFunc);
            }
            RTE_VALUES => {
                MUTATE!((*newrte).values_lists, (*rte).values_lists, *mut List);
            }
            RTE_CTE | RTE_NAMEDTUPLESTORE | RTE_RESULT => { /* nothing to do */ }
            RTE_GROUP => {
                if (flags & QTW_IGNORE_GROUPEXPRS) == 0 {
                    MUTATE!((*newrte).groupexprs, (*rte).groupexprs, *mut List);
                } else {
                    /* else, copy grouping exprs as-is */
                    (*newrte).groupexprs = copyObject((*rte).groupexprs);
                }
            }
            /* the C's switch has no default */
            _ => {}
        }
        MUTATE!((*newrte).securityQuals, (*rte).securityQuals, *mut List);
        newrt = lappend(newrt, newrte as *mut c_void);
    });
    newrt
}

/*
 * query_or_expression_tree_walker --- hybrid form
 *
 * This routine will invoke query_tree_walker if called on a Query node,
 * else will invoke the walker directly.  This is a useful way of starting
 * the recursion when the walker's normal change of state is not appropriate
 * for the outermost Query node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_or_expression_tree_walker_impl(
    node: *mut Node,
    walker: tree_walker_callback,
    context: *mut c_void,
    flags: c_int,
) -> bool {
    /* WALK() as defined in expression_tree_walker_impl() */
    macro_rules! WALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n as *mut Node, context)
        };
    }

    if !node.is_null() && IsA(node, T_Query) {
        /* query_tree_walker(): the macro's cast of the walker is the identity here */
        query_tree_walker_impl(node as *mut Query, walker, context, flags)
    } else {
        WALK!(node)
    }
}

/*
 * query_or_expression_tree_mutator --- hybrid form
 *
 * This routine will invoke query_tree_mutator if called on a Query node,
 * else will invoke the mutator directly.  This is a useful way of starting
 * the recursion when the mutator's normal change of state is not appropriate
 * for the outermost Query node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_or_expression_tree_mutator_impl(
    node: *mut Node,
    mutator: tree_mutator_callback,
    context: *mut c_void,
    flags: c_int,
) -> *mut Node {
    if !node.is_null() && IsA(node, T_Query) {
        /* query_tree_mutator(): the macro's cast of the mutator is the identity here */
        query_tree_mutator_impl(node as *mut Query, mutator, context, flags) as *mut Node
    } else {
        mutator.unwrap_unchecked()(node, context)
    }
}

/*
 * raw_expression_tree_walker --- walk raw parse trees
 *
 * This has exactly the same API as expression_tree_walker, but instead of
 * walking post-analysis parse trees, it knows how to walk the node types
 * found in raw grammar output.  (There is not currently any need for a
 * combined walker, so we keep them separate in the name of efficiency.)
 * Unlike expression_tree_walker, there is no special rule about query
 * boundaries: we descend to everything that's possibly interesting.
 *
 * Currently, the node type coverage here extends only to DML statements
 * (SELECT/INSERT/UPDATE/DELETE/MERGE) and nodes that can appear in them,
 * because this is used mainly during analysis of CTEs, and only DML
 * statements can appear in CTEs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn raw_expression_tree_walker_impl(
    node: *mut Node,
    walker: tree_walker_callback,
    context: *mut c_void,
) -> bool {
    pg_func!(raw_expression_tree_walker_impl);
    let mut temp: *mut ListCell;

    /* WALK() as defined in expression_tree_walker_impl() */
    macro_rules! WALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n as *mut Node, context)
        };
    }

    /*
     * The walker has already visited the current node, and so we need only
     * recurse into any sub-nodes it has.
     */
    if node.is_null() {
        return false;
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    match nodeTag(node) {
        T_JsonFormat | T_SetToDefault | T_CurrentOfExpr | T_SQLValueFunction | T_Integer
        | T_Float | T_Boolean | T_String | T_BitString | T_ParamRef | T_A_Const | T_A_Star
        | T_MergeSupportFunc | T_ReturningOption => { /* primitive node types with no subnodes */ }
        T_Alias => { /* we assume the colnames list isn't interesting */ }
        T_RangeVar => {
            return WALK!((*(node as *mut RangeVar)).alias);
        }
        T_GroupingFunc => {
            return WALK!((*(node as *mut GroupingFunc)).args);
        }
        T_SubLink => {
            let sublink: *mut SubLink = node as *mut SubLink;

            if WALK!((*sublink).testexpr) {
                return true;
            }
            /* we assume the operName is not interesting */
            if WALK!((*sublink).subselect) {
                return true;
            }
        }
        T_CaseExpr => {
            let caseexpr: *mut CaseExpr = node as *mut CaseExpr;

            if WALK!((*caseexpr).arg) {
                return true;
            }
            /* we assume walker doesn't care about CaseWhens, either */
            foreach!(temp, (*caseexpr).args, {
                let when: *mut CaseWhen = lfirst_node::<CaseWhen>(T_CaseWhen, temp);

                if WALK!((*when).expr) {
                    return true;
                }
                if WALK!((*when).result) {
                    return true;
                }
            });
            if WALK!((*caseexpr).defresult) {
                return true;
            }
        }
        T_RowExpr => {
            /* Assume colnames isn't interesting */
            return WALK!((*(node as *mut RowExpr)).args);
        }
        T_CoalesceExpr => {
            return WALK!((*(node as *mut CoalesceExpr)).args);
        }
        T_MinMaxExpr => {
            return WALK!((*(node as *mut MinMaxExpr)).args);
        }
        T_XmlExpr => {
            let xexpr: *mut XmlExpr = node as *mut XmlExpr;

            if WALK!((*xexpr).named_args) {
                return true;
            }
            /* we assume walker doesn't care about arg_names */
            if WALK!((*xexpr).args) {
                return true;
            }
        }
        T_JsonReturning => {
            return WALK!((*(node as *mut JsonReturning)).format);
        }
        T_JsonValueExpr => {
            let jve: *mut JsonValueExpr = node as *mut JsonValueExpr;

            if WALK!((*jve).raw_expr) {
                return true;
            }
            if WALK!((*jve).formatted_expr) {
                return true;
            }
            if WALK!((*jve).format) {
                return true;
            }
        }
        T_JsonParseExpr => {
            let jpe: *mut JsonParseExpr = node as *mut JsonParseExpr;

            if WALK!((*jpe).expr) {
                return true;
            }
            if WALK!((*jpe).output) {
                return true;
            }
        }
        T_JsonScalarExpr => {
            let jse: *mut JsonScalarExpr = node as *mut JsonScalarExpr;

            if WALK!((*jse).expr) {
                return true;
            }
            if WALK!((*jse).output) {
                return true;
            }
        }
        T_JsonSerializeExpr => {
            let jse: *mut JsonSerializeExpr = node as *mut JsonSerializeExpr;

            if WALK!((*jse).expr) {
                return true;
            }
            if WALK!((*jse).output) {
                return true;
            }
        }
        T_JsonConstructorExpr => {
            let ctor: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;

            if WALK!((*ctor).args) {
                return true;
            }
            if WALK!((*ctor).func) {
                return true;
            }
            if WALK!((*ctor).coercion) {
                return true;
            }
            if WALK!((*ctor).returning) {
                return true;
            }
        }
        T_JsonIsPredicate => {
            return WALK!((*(node as *mut JsonIsPredicate)).expr);
        }
        T_JsonArgument => {
            return WALK!((*(node as *mut JsonArgument)).val);
        }
        T_JsonFuncExpr => {
            let jfe: *mut JsonFuncExpr = node as *mut JsonFuncExpr;

            if WALK!((*jfe).context_item) {
                return true;
            }
            if WALK!((*jfe).pathspec) {
                return true;
            }
            if WALK!((*jfe).passing) {
                return true;
            }
            if WALK!((*jfe).output) {
                return true;
            }
            if WALK!((*jfe).on_empty) {
                return true;
            }
            if WALK!((*jfe).on_error) {
                return true;
            }
        }
        T_JsonBehavior => {
            let jb: *mut JsonBehavior = node as *mut JsonBehavior;

            if WALK!((*jb).expr) {
                return true;
            }
        }
        T_JsonTable => {
            let jt: *mut JsonTable = node as *mut JsonTable;

            if WALK!((*jt).context_item) {
                return true;
            }
            if WALK!((*jt).pathspec) {
                return true;
            }
            if WALK!((*jt).passing) {
                return true;
            }
            if WALK!((*jt).columns) {
                return true;
            }
            if WALK!((*jt).on_error) {
                return true;
            }
        }
        T_JsonTableColumn => {
            let jtc: *mut JsonTableColumn = node as *mut JsonTableColumn;

            if WALK!((*jtc).typeName) {
                return true;
            }
            if WALK!((*jtc).on_empty) {
                return true;
            }
            if WALK!((*jtc).on_error) {
                return true;
            }
            if WALK!((*jtc).columns) {
                return true;
            }
        }
        T_JsonTablePathSpec => {
            return WALK!((*(node as *mut JsonTablePathSpec)).string);
        }
        T_NullTest => {
            return WALK!((*(node as *mut NullTest)).arg);
        }
        T_BooleanTest => {
            return WALK!((*(node as *mut BooleanTest)).arg);
        }
        T_JoinExpr => {
            let join: *mut JoinExpr = node as *mut JoinExpr;

            if WALK!((*join).larg) {
                return true;
            }
            if WALK!((*join).rarg) {
                return true;
            }
            if WALK!((*join).quals) {
                return true;
            }
            if WALK!((*join).alias) {
                return true;
            }
            /* using list is deemed uninteresting */
        }
        T_IntoClause => {
            let into: *mut IntoClause = node as *mut IntoClause;

            if WALK!((*into).rel) {
                return true;
            }
            /* colNames, options are deemed uninteresting */
            /* viewQuery should be null in raw parsetree, but check it */
            if WALK!((*into).viewQuery) {
                return true;
            }
        }
        T_List => {
            foreach!(temp, node as *mut List, {
                if WALK!(*lfirst(temp) as *mut Node) {
                    return true;
                }
            });
        }
        T_InsertStmt => {
            let stmt: *mut InsertStmt = node as *mut InsertStmt;

            if WALK!((*stmt).relation) {
                return true;
            }
            if WALK!((*stmt).cols) {
                return true;
            }
            if WALK!((*stmt).selectStmt) {
                return true;
            }
            if WALK!((*stmt).onConflictClause) {
                return true;
            }
            if WALK!((*stmt).returningClause) {
                return true;
            }
            if WALK!((*stmt).withClause) {
                return true;
            }
        }
        T_DeleteStmt => {
            let stmt: *mut DeleteStmt = node as *mut DeleteStmt;

            if WALK!((*stmt).relation) {
                return true;
            }
            if WALK!((*stmt).usingClause) {
                return true;
            }
            if WALK!((*stmt).whereClause) {
                return true;
            }
            if WALK!((*stmt).returningClause) {
                return true;
            }
            if WALK!((*stmt).withClause) {
                return true;
            }
        }
        T_UpdateStmt => {
            let stmt: *mut UpdateStmt = node as *mut UpdateStmt;

            if WALK!((*stmt).relation) {
                return true;
            }
            if WALK!((*stmt).targetList) {
                return true;
            }
            if WALK!((*stmt).whereClause) {
                return true;
            }
            if WALK!((*stmt).fromClause) {
                return true;
            }
            if WALK!((*stmt).returningClause) {
                return true;
            }
            if WALK!((*stmt).withClause) {
                return true;
            }
        }
        T_MergeStmt => {
            let stmt: *mut MergeStmt = node as *mut MergeStmt;

            if WALK!((*stmt).relation) {
                return true;
            }
            if WALK!((*stmt).sourceRelation) {
                return true;
            }
            if WALK!((*stmt).joinCondition) {
                return true;
            }
            if WALK!((*stmt).mergeWhenClauses) {
                return true;
            }
            if WALK!((*stmt).returningClause) {
                return true;
            }
            if WALK!((*stmt).withClause) {
                return true;
            }
        }
        T_MergeWhenClause => {
            let mergeWhenClause: *mut MergeWhenClause = node as *mut MergeWhenClause;

            if WALK!((*mergeWhenClause).condition) {
                return true;
            }
            if WALK!((*mergeWhenClause).targetList) {
                return true;
            }
            if WALK!((*mergeWhenClause).values) {
                return true;
            }
        }
        T_ReturningClause => {
            let returning: *mut ReturningClause = node as *mut ReturningClause;

            if WALK!((*returning).options) {
                return true;
            }
            if WALK!((*returning).exprs) {
                return true;
            }
        }
        T_SelectStmt => {
            let stmt: *mut SelectStmt = node as *mut SelectStmt;

            if WALK!((*stmt).distinctClause) {
                return true;
            }
            if WALK!((*stmt).intoClause) {
                return true;
            }
            if WALK!((*stmt).targetList) {
                return true;
            }
            if WALK!((*stmt).fromClause) {
                return true;
            }
            if WALK!((*stmt).whereClause) {
                return true;
            }
            if WALK!((*stmt).groupClause) {
                return true;
            }
            if WALK!((*stmt).havingClause) {
                return true;
            }
            if WALK!((*stmt).windowClause) {
                return true;
            }
            if WALK!((*stmt).valuesLists) {
                return true;
            }
            if WALK!((*stmt).sortClause) {
                return true;
            }
            if WALK!((*stmt).limitOffset) {
                return true;
            }
            if WALK!((*stmt).limitCount) {
                return true;
            }
            if WALK!((*stmt).lockingClause) {
                return true;
            }
            if WALK!((*stmt).withClause) {
                return true;
            }
            if WALK!((*stmt).larg) {
                return true;
            }
            if WALK!((*stmt).rarg) {
                return true;
            }
        }
        T_PLAssignStmt => {
            let stmt: *mut PLAssignStmt = node as *mut PLAssignStmt;

            if WALK!((*stmt).indirection) {
                return true;
            }
            if WALK!((*stmt).val) {
                return true;
            }
        }
        T_A_Expr => {
            let expr: *mut A_Expr = node as *mut A_Expr;

            if WALK!((*expr).lexpr) {
                return true;
            }
            if WALK!((*expr).rexpr) {
                return true;
            }
            /* operator name is deemed uninteresting */
        }
        T_BoolExpr => {
            let expr: *mut BoolExpr = node as *mut BoolExpr;

            if WALK!((*expr).args) {
                return true;
            }
        }
        T_ColumnRef => { /* we assume the fields contain nothing interesting */ }
        T_FuncCall => {
            let fcall: *mut FuncCall = node as *mut FuncCall;

            if WALK!((*fcall).args) {
                return true;
            }
            if WALK!((*fcall).agg_order) {
                return true;
            }
            if WALK!((*fcall).agg_filter) {
                return true;
            }
            if WALK!((*fcall).over) {
                return true;
            }
            /* function name is deemed uninteresting */
        }
        T_NamedArgExpr => {
            return WALK!((*(node as *mut NamedArgExpr)).arg);
        }
        T_A_Indices => {
            let indices: *mut A_Indices = node as *mut A_Indices;

            if WALK!((*indices).lidx) {
                return true;
            }
            if WALK!((*indices).uidx) {
                return true;
            }
        }
        T_A_Indirection => {
            let indir: *mut A_Indirection = node as *mut A_Indirection;

            if WALK!((*indir).arg) {
                return true;
            }
            if WALK!((*indir).indirection) {
                return true;
            }
        }
        T_A_ArrayExpr => {
            return WALK!((*(node as *mut A_ArrayExpr)).elements);
        }
        T_ResTarget => {
            let rt: *mut ResTarget = node as *mut ResTarget;

            if WALK!((*rt).indirection) {
                return true;
            }
            if WALK!((*rt).val) {
                return true;
            }
        }
        T_MultiAssignRef => {
            return WALK!((*(node as *mut MultiAssignRef)).source);
        }
        T_TypeCast => {
            let tc: *mut TypeCast = node as *mut TypeCast;

            if WALK!((*tc).arg) {
                return true;
            }
            if WALK!((*tc).typeName) {
                return true;
            }
        }
        T_CollateClause => {
            return WALK!((*(node as *mut CollateClause)).arg);
        }
        T_SortBy => {
            return WALK!((*(node as *mut SortBy)).node);
        }
        T_WindowDef => {
            let wd: *mut WindowDef = node as *mut WindowDef;

            if WALK!((*wd).partitionClause) {
                return true;
            }
            if WALK!((*wd).orderClause) {
                return true;
            }
            if WALK!((*wd).startOffset) {
                return true;
            }
            if WALK!((*wd).endOffset) {
                return true;
            }
        }
        T_RangeSubselect => {
            let rs: *mut RangeSubselect = node as *mut RangeSubselect;

            if WALK!((*rs).subquery) {
                return true;
            }
            if WALK!((*rs).alias) {
                return true;
            }
        }
        T_RangeFunction => {
            let rf: *mut RangeFunction = node as *mut RangeFunction;

            if WALK!((*rf).functions) {
                return true;
            }
            if WALK!((*rf).alias) {
                return true;
            }
            if WALK!((*rf).coldeflist) {
                return true;
            }
        }
        T_RangeTableSample => {
            let rts: *mut RangeTableSample = node as *mut RangeTableSample;

            if WALK!((*rts).relation) {
                return true;
            }
            /* method name is deemed uninteresting */
            if WALK!((*rts).args) {
                return true;
            }
            if WALK!((*rts).repeatable) {
                return true;
            }
        }
        T_RangeTableFunc => {
            let rtf: *mut RangeTableFunc = node as *mut RangeTableFunc;

            if WALK!((*rtf).docexpr) {
                return true;
            }
            if WALK!((*rtf).rowexpr) {
                return true;
            }
            if WALK!((*rtf).namespaces) {
                return true;
            }
            if WALK!((*rtf).columns) {
                return true;
            }
            if WALK!((*rtf).alias) {
                return true;
            }
        }
        T_RangeTableFuncCol => {
            let rtfc: *mut RangeTableFuncCol = node as *mut RangeTableFuncCol;

            if WALK!((*rtfc).colexpr) {
                return true;
            }
            if WALK!((*rtfc).coldefexpr) {
                return true;
            }
        }
        T_TypeName => {
            let tn: *mut TypeName = node as *mut TypeName;

            if WALK!((*tn).typmods) {
                return true;
            }
            if WALK!((*tn).arrayBounds) {
                return true;
            }
            /* type name itself is deemed uninteresting */
        }
        T_ColumnDef => {
            let coldef: *mut ColumnDef = node as *mut ColumnDef;

            if WALK!((*coldef).typeName) {
                return true;
            }
            if WALK!((*coldef).raw_default) {
                return true;
            }
            if WALK!((*coldef).collClause) {
                return true;
            }
            /* for now, constraints are ignored */
        }
        T_IndexElem => {
            let indelem: *mut IndexElem = node as *mut IndexElem;

            if WALK!((*indelem).expr) {
                return true;
            }
            /* collation and opclass names are deemed uninteresting */
        }
        T_GroupingSet => {
            return WALK!((*(node as *mut GroupingSet)).content);
        }
        T_LockingClause => {
            return WALK!((*(node as *mut LockingClause)).lockedRels);
        }
        T_XmlSerialize => {
            let xs: *mut XmlSerialize = node as *mut XmlSerialize;

            if WALK!((*xs).expr) {
                return true;
            }
            if WALK!((*xs).typeName) {
                return true;
            }
        }
        T_WithClause => {
            return WALK!((*(node as *mut WithClause)).ctes);
        }
        T_InferClause => {
            let stmt: *mut InferClause = node as *mut InferClause;

            if WALK!((*stmt).indexElems) {
                return true;
            }
            if WALK!((*stmt).whereClause) {
                return true;
            }
        }
        T_OnConflictClause => {
            let stmt: *mut OnConflictClause = node as *mut OnConflictClause;

            if WALK!((*stmt).infer) {
                return true;
            }
            if WALK!((*stmt).targetList) {
                return true;
            }
            if WALK!((*stmt).whereClause) {
                return true;
            }
        }
        T_CommonTableExpr => {
            /* search_clause and cycle_clause are not interesting here */
            return WALK!((*(node as *mut CommonTableExpr)).ctequery);
        }
        T_JsonOutput => {
            let out: *mut JsonOutput = node as *mut JsonOutput;

            if WALK!((*out).typeName) {
                return true;
            }
            if WALK!((*out).returning) {
                return true;
            }
        }
        T_JsonKeyValue => {
            let jkv: *mut JsonKeyValue = node as *mut JsonKeyValue;

            if WALK!((*jkv).key) {
                return true;
            }
            if WALK!((*jkv).value) {
                return true;
            }
        }
        T_JsonObjectConstructor => {
            let joc: *mut JsonObjectConstructor = node as *mut JsonObjectConstructor;

            if WALK!((*joc).output) {
                return true;
            }
            if WALK!((*joc).exprs) {
                return true;
            }
        }
        T_JsonArrayConstructor => {
            let jac: *mut JsonArrayConstructor = node as *mut JsonArrayConstructor;

            if WALK!((*jac).output) {
                return true;
            }
            if WALK!((*jac).exprs) {
                return true;
            }
        }
        T_JsonAggConstructor => {
            let ctor: *mut JsonAggConstructor = node as *mut JsonAggConstructor;

            if WALK!((*ctor).output) {
                return true;
            }
            if WALK!((*ctor).agg_order) {
                return true;
            }
            if WALK!((*ctor).agg_filter) {
                return true;
            }
            if WALK!((*ctor).over) {
                return true;
            }
        }
        T_JsonObjectAgg => {
            let joa: *mut JsonObjectAgg = node as *mut JsonObjectAgg;

            if WALK!((*joa).constructor) {
                return true;
            }
            if WALK!((*joa).arg) {
                return true;
            }
        }
        T_JsonArrayAgg => {
            let jaa: *mut JsonArrayAgg = node as *mut JsonArrayAgg;

            if WALK!((*jaa).constructor) {
                return true;
            }
            if WALK!((*jaa).arg) {
                return true;
            }
        }
        T_JsonArrayQueryConstructor => {
            let jaqc: *mut JsonArrayQueryConstructor = node as *mut JsonArrayQueryConstructor;

            if WALK!((*jaqc).output) {
                return true;
            }
            if WALK!((*jaqc).query) {
                return true;
            }
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
    false
}

/*
 * planstate_tree_walker --- walk plan state trees
 *
 * The walker has already visited the current node, and so we need only
 * recurse into any sub-nodes it has.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* as the C has it */
pub unsafe extern "C" fn planstate_tree_walker_impl(
    planstate: *mut PlanState,
    walker: planstate_tree_walker_callback,
    context: *mut c_void,
) -> bool {
    let plan: *mut Plan = (*planstate).plan;
    let mut lc: *mut ListCell;

    /* We don't need implicit coercions to Node here */
    /* #define PSWALK(n) walker(n, context) */
    macro_rules! PSWALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n, context)
        };
    }

    /* Guard against stack overflow due to overly complex plan trees */
    check_stack_depth();

    /* initPlan-s */
    if planstate_walk_subplans((*planstate).initPlan, walker, context) {
        return true;
    }

    /* lefttree */
    if !outerPlanState(planstate).is_null() && PSWALK!(outerPlanState(planstate)) {
        return true;
    }

    /* righttree */
    if !innerPlanState(planstate).is_null() && PSWALK!(innerPlanState(planstate)) {
        return true;
    }

    /* special child plans */
    match nodeTag(plan) {
        T_Append => {
            if planstate_walk_members(
                (*(planstate as *mut AppendState)).appendplans,
                (*(planstate as *mut AppendState)).as_nplans,
                walker,
                context,
            ) {
                return true;
            }
        }
        T_MergeAppend => {
            if planstate_walk_members(
                (*(planstate as *mut MergeAppendState)).mergeplans,
                (*(planstate as *mut MergeAppendState)).ms_nplans,
                walker,
                context,
            ) {
                return true;
            }
        }
        T_BitmapAnd => {
            if planstate_walk_members(
                (*(planstate as *mut BitmapAndState)).bitmapplans,
                (*(planstate as *mut BitmapAndState)).nplans,
                walker,
                context,
            ) {
                return true;
            }
        }
        T_BitmapOr => {
            if planstate_walk_members(
                (*(planstate as *mut BitmapOrState)).bitmapplans,
                (*(planstate as *mut BitmapOrState)).nplans,
                walker,
                context,
            ) {
                return true;
            }
        }
        T_SubqueryScan => {
            if PSWALK!((*(planstate as *mut SubqueryScanState)).subplan) {
                return true;
            }
        }
        T_CustomScan => {
            foreach!(lc, (*(planstate as *mut CustomScanState)).custom_ps, {
                /* lfirst() is a void *, which C converts implicitly */
                if PSWALK!(*lfirst(lc) as *mut PlanState) {
                    return true;
                }
            });
        }
        _ => {}
    }

    /* subPlan-s */
    if planstate_walk_subplans((*planstate).subPlan, walker, context) {
        return true;
    }

    false
}

/*
 * Walk a list of SubPlans (or initPlans, which also use SubPlan nodes).
 */
unsafe fn planstate_walk_subplans(
    plans: *mut List,
    walker: planstate_tree_walker_callback,
    context: *mut c_void,
) -> bool {
    /* PSWALK() as defined in planstate_tree_walker_impl() */
    macro_rules! PSWALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n, context)
        };
    }

    let mut lc: *mut ListCell;

    foreach!(lc, plans, {
        let sps: *mut SubPlanState = lfirst_node::<SubPlanState>(T_SubPlanState, lc);

        if PSWALK!((*sps).planstate) {
            return true;
        }
    });

    false
}

/*
 * Walk the constituent plans of a ModifyTable, Append, MergeAppend,
 * BitmapAnd, or BitmapOr node.
 */
unsafe fn planstate_walk_members(
    planstates: *mut *mut PlanState,
    nplans: c_int,
    walker: planstate_tree_walker_callback,
    context: *mut c_void,
) -> bool {
    /* PSWALK() as defined in planstate_tree_walker_impl() */
    macro_rules! PSWALK {
        ($n:expr) => {
            walker.unwrap_unchecked()($n, context)
        };
    }

    let mut j: c_int = 0;
    while j < nplans {
        if PSWALK!(*planstates.offset(j as isize)) {
            return true;
        }
        j += 1;
    }

    false
}
