/*-------------------------------------------------------------------------
 *
 * parse_expr.rs
 *	  handle expressions in parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_expr.rs
 *
 * Ported from parse_expr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(transformExpr(_, _, _));
pg_check_decl!(ParseExprKindName(_));

/* GUC parameters */
#[unsafe(no_mangle)]
pub static mut Transform_null_equals: bool = false;

/*
 * transformExpr -
 *	  Analyze and transform expressions. Type checking and type casting is
 *	  done here.  This processing converts the raw grammar output into
 *	  expression trees with fully determined semantics.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformExpr(
    pstate: *mut ParseState,
    expr: *mut Node,
    exprKind: ParseExprKind,
) -> *mut Node {
    let result: *mut Node;
    let sv_expr_kind: ParseExprKind;

    /* Save and restore identity of expression type we're parsing */
    Assert!(exprKind != EXPR_KIND_NONE);
    sv_expr_kind = (*pstate).p_expr_kind;
    (*pstate).p_expr_kind = exprKind;

    result = transformExprRecurse(pstate, expr);

    (*pstate).p_expr_kind = sv_expr_kind;

    result
}

unsafe fn transformExprRecurse(pstate: *mut ParseState, expr: *mut Node) -> *mut Node {
    pg_func!(transformExprRecurse);
    let result: *mut Node;

    if expr.is_null() {
        return null_mut();
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    match nodeTag(expr) {
        T_ColumnRef => {
            result = transformColumnRef(pstate, expr as *mut ColumnRef);
        }

        T_ParamRef => {
            result = transformParamRef(pstate, expr as *mut ParamRef);
        }

        T_A_Const => {
            result = make_const(pstate, expr as *mut A_Const) as *mut Node;
        }

        T_A_Indirection => {
            result = transformIndirection(pstate, expr as *mut A_Indirection);
        }

        T_A_ArrayExpr => {
            result =
                transformArrayExpr(pstate, expr as *mut A_ArrayExpr, InvalidOid, InvalidOid, -1);
        }

        T_TypeCast => {
            result = transformTypeCast(pstate, expr as *mut TypeCast);
        }

        T_CollateClause => {
            result = transformCollateClause(pstate, expr as *mut CollateClause);
        }

        T_A_Expr => {
            let a: *mut A_Expr = expr as *mut A_Expr;

            match (*a).kind {
                AEXPR_OP => {
                    result = transformAExprOp(pstate, a);
                }
                AEXPR_OP_ANY => {
                    result = transformAExprOpAny(pstate, a);
                }
                AEXPR_OP_ALL => {
                    result = transformAExprOpAll(pstate, a);
                }
                AEXPR_DISTINCT | AEXPR_NOT_DISTINCT => {
                    result = transformAExprDistinct(pstate, a);
                }
                AEXPR_NULLIF => {
                    result = transformAExprNullIf(pstate, a);
                }
                AEXPR_IN => {
                    result = transformAExprIn(pstate, a);
                }
                AEXPR_LIKE | AEXPR_ILIKE | AEXPR_SIMILAR => {
                    /* we can transform these just like AEXPR_OP */
                    result = transformAExprOp(pstate, a);
                }
                AEXPR_BETWEEN | AEXPR_NOT_BETWEEN | AEXPR_BETWEEN_SYM | AEXPR_NOT_BETWEEN_SYM => {
                    result = transformAExprBetween(pstate, a);
                }
                _ => {
                    elog!(ERROR, "unrecognized A_Expr kind: %d", (*a).kind as c_int);
                    /* result = NULL;	keep compiler quiet */
                }
            }
        }

        T_BoolExpr => {
            result = transformBoolExpr(pstate, expr as *mut BoolExpr);
        }

        T_FuncCall => {
            result = transformFuncCall(pstate, expr as *mut FuncCall);
        }

        T_MultiAssignRef => {
            result = transformMultiAssignRef(pstate, expr as *mut MultiAssignRef);
        }

        T_GroupingFunc => {
            result = transformGroupingFunc(pstate, expr as *mut GroupingFunc);
        }

        T_MergeSupportFunc => {
            result = transformMergeSupportFunc(pstate, expr as *mut MergeSupportFunc);
        }

        T_NamedArgExpr => {
            let na: *mut NamedArgExpr = expr as *mut NamedArgExpr;

            (*na).arg = transformExprRecurse(pstate, (*na).arg as *mut Node) as *mut Expr;
            result = expr;
        }

        T_SubLink => {
            result = transformSubLink(pstate, expr as *mut SubLink);
        }

        T_CaseExpr => {
            result = transformCaseExpr(pstate, expr as *mut CaseExpr);
        }

        T_RowExpr => {
            result = transformRowExpr(pstate, expr as *mut RowExpr, false);
        }

        T_CoalesceExpr => {
            result = transformCoalesceExpr(pstate, expr as *mut CoalesceExpr);
        }

        T_MinMaxExpr => {
            result = transformMinMaxExpr(pstate, expr as *mut MinMaxExpr);
        }

        T_SQLValueFunction => {
            result = transformSQLValueFunction(pstate, expr as *mut SQLValueFunction);
        }

        T_XmlExpr => {
            result = transformXmlExpr(pstate, expr as *mut XmlExpr);
        }

        T_XmlSerialize => {
            result = transformXmlSerialize(pstate, expr as *mut XmlSerialize);
        }

        T_NullTest => {
            let n: *mut NullTest = expr as *mut NullTest;

            (*n).arg = transformExprRecurse(pstate, (*n).arg as *mut Node) as *mut Expr;
            /* the argument can be any type, so don't coerce it */
            (*n).argisrow = type_is_rowtype(exprType((*n).arg as *mut Node));
            result = expr;
        }

        T_BooleanTest => {
            result = transformBooleanTest(pstate, expr as *mut BooleanTest);
        }

        T_CurrentOfExpr => {
            result = transformCurrentOfExpr(pstate, expr as *mut CurrentOfExpr);
        }

        /*
         * In all places where DEFAULT is legal, the caller should have
         * processed it rather than passing it to transformExpr().
         */
        T_SetToDefault => {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("DEFAULT is not allowed in this context"),
                parser_errposition(pstate, (*(expr as *mut SetToDefault)).location)
            );
        }

        /*
         * CaseTestExpr doesn't require any processing; it is only
         * injected into parse trees in a fully-formed state.
         *
         * Ordinarily we should not see a Var here, but it is convenient
         * for transformJoinUsingClause() to create untransformed operator
         * trees containing already-transformed Vars.  The best
         * alternative would be to deconstruct and reconstruct column
         * references, which seems expensively pointless.  So allow it.
         */
        T_CaseTestExpr | T_Var => {
            result = expr;
        }

        T_JsonObjectConstructor => {
            result = transformJsonObjectConstructor(pstate, expr as *mut JsonObjectConstructor);
        }

        T_JsonArrayConstructor => {
            result = transformJsonArrayConstructor(pstate, expr as *mut JsonArrayConstructor);
        }

        T_JsonArrayQueryConstructor => {
            result =
                transformJsonArrayQueryConstructor(pstate, expr as *mut JsonArrayQueryConstructor);
        }

        T_JsonObjectAgg => {
            result = transformJsonObjectAgg(pstate, expr as *mut JsonObjectAgg);
        }

        T_JsonArrayAgg => {
            result = transformJsonArrayAgg(pstate, expr as *mut JsonArrayAgg);
        }

        T_JsonIsPredicate => {
            result = transformJsonIsPredicate(pstate, expr as *mut JsonIsPredicate);
        }

        T_JsonParseExpr => {
            result = transformJsonParseExpr(pstate, expr as *mut JsonParseExpr);
        }

        T_JsonScalarExpr => {
            result = transformJsonScalarExpr(pstate, expr as *mut JsonScalarExpr);
        }

        T_JsonSerializeExpr => {
            result = transformJsonSerializeExpr(pstate, expr as *mut JsonSerializeExpr);
        }

        T_JsonFuncExpr => {
            result = transformJsonFuncExpr(pstate, expr as *mut JsonFuncExpr);
        }

        _ => {
            /* should not reach here */
            elog!(ERROR, "unrecognized node type: %d", nodeTag(expr) as c_int);
            /* result = NULL;		keep compiler quiet */
        }
    }

    result
}

/*
 * helper routine for delivering "column does not exist" error message
 *
 * (Usually we don't have to work this hard, but the general case of field
 * selection from an arbitrary node needs it.)
 */
unsafe fn unknown_attribute(
    pstate: *mut ParseState,
    relref: *mut Node,
    attname: *const c_char,
    location: c_int,
) {
    pg_func!(unknown_attribute);
    let rte: *mut RangeTblEntry;

    if IsA(relref, T_Var) && (*(relref as *mut Var)).varattno as c_int == InvalidAttrNumber as c_int
    {
        /* Reference the RTE by alias not by actual table name */
        rte = GetRTEByRangeTablePosn(
            pstate,
            (*(relref as *mut Var)).varno,
            (*(relref as *mut Var)).varlevelsup as c_int,
        );
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column %s.%s does not exist",
                (*(*rte).eref).aliasname,
                attname
            ),
            parser_errposition(pstate, location)
        );
    } else {
        /* Have to do it by reference to the type of the expression */
        let relTypeId: Oid = exprType(relref);

        if ISCOMPLEX(relTypeId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" not found in data type %s",
                    attname,
                    format_type_be(relTypeId)
                ),
                parser_errposition(pstate, location)
            );
        } else if relTypeId == RECORDOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "could not identify column \"%s\" in record data type",
                    attname
                ),
                parser_errposition(pstate, location)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "column notation .%s applied to type %s, which is not a composite type",
                    attname,
                    format_type_be(relTypeId)
                ),
                parser_errposition(pstate, location)
            );
        }
    }
}

unsafe fn transformIndirection(pstate: *mut ParseState, ind: *mut A_Indirection) -> *mut Node {
    pg_func!(transformIndirection);
    let last_srf: *mut Node = (*pstate).p_last_srf;
    let mut result: *mut Node = transformExprRecurse(pstate, (*ind).arg);
    let mut subscripts: *mut List = NIL;
    let location: c_int = exprLocation(result);
    let mut i: *mut ListCell;

    /*
     * We have to split any field-selection operations apart from
     * subscripting.  Adjacent A_Indices nodes have to be treated as a single
     * multidimensional subscript operation.
     */
    foreach!(i, (*ind).indirection, {
        let n: *mut Node = *lfirst(i) as *mut Node;

        if IsA(n, T_A_Indices) {
            subscripts = lappend(subscripts, n as *mut c_void);
        } else if IsA(n, T_A_Star) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("row expansion via \"*\" is not supported here"),
                parser_errposition(pstate, location)
            );
        } else {
            let newresult: *mut Node;

            Assert!(IsA(n, T_String));

            /* process subscripts before this field selection */
            if !subscripts.is_null() {
                result = transformContainerSubscripts(
                    pstate,
                    result,
                    exprType(result),
                    exprTypmod(result),
                    subscripts,
                    false,
                ) as *mut Node;
            }
            subscripts = NIL;

            newresult = ParseFuncOrColumn(
                pstate,
                list_make1(n),
                list_make1(result),
                last_srf,
                null_mut(),
                false,
                location,
            );
            if newresult.is_null() {
                unknown_attribute(pstate, result, strVal(n), location);
            }
            result = newresult;
        }
    });
    /* process trailing subscripts, if any */
    if !subscripts.is_null() {
        result = transformContainerSubscripts(
            pstate,
            result,
            exprType(result),
            exprTypmod(result),
            subscripts,
            false,
        ) as *mut Node;
    }

    result
}

/*
 * Transform a ColumnRef.
 *
 * If you find yourself changing this code, see also ExpandColumnRefStar.
 */
unsafe fn transformColumnRef(pstate: *mut ParseState, cref: *mut ColumnRef) -> *mut Node {
    pg_func!(transformColumnRef);
    let mut node: *mut Node = null_mut();
    let mut nspname: *mut c_char = null_mut();
    let mut relname: *mut c_char = null_mut();
    let mut colname: *mut c_char = null_mut();
    let nsitem: *mut ParseNamespaceItem;
    let mut levels_up: c_int = 0;
    /*
     * enum
     * {
     *     CRERR_NO_COLUMN,
     *     CRERR_NO_RTE,
     *     CRERR_WRONG_DB,
     *     CRERR_TOO_MANY
     * }			crerr = CRERR_NO_COLUMN;
     */
    const CRERR_NO_COLUMN: c_uint = 0;
    const CRERR_NO_RTE: c_uint = 1;
    const CRERR_WRONG_DB: c_uint = 2;
    const CRERR_TOO_MANY: c_uint = 3;
    let mut crerr: c_uint = CRERR_NO_COLUMN;
    let mut err: *const c_char;

    /*
     * Check to see if the column reference is in an invalid place within the
     * query.  We allow column references in most places, except in default
     * expressions and partition bound expressions.
     */
    err = null();
    match (*pstate).p_expr_kind {
        EXPR_KIND_NONE => {
            Assert!(false); /* can't happen */
        }
        EXPR_KIND_OTHER
        | EXPR_KIND_JOIN_ON
        | EXPR_KIND_JOIN_USING
        | EXPR_KIND_FROM_SUBSELECT
        | EXPR_KIND_FROM_FUNCTION
        | EXPR_KIND_WHERE
        | EXPR_KIND_POLICY
        | EXPR_KIND_HAVING
        | EXPR_KIND_FILTER
        | EXPR_KIND_WINDOW_PARTITION
        | EXPR_KIND_WINDOW_ORDER
        | EXPR_KIND_WINDOW_FRAME_RANGE
        | EXPR_KIND_WINDOW_FRAME_ROWS
        | EXPR_KIND_WINDOW_FRAME_GROUPS
        | EXPR_KIND_SELECT_TARGET
        | EXPR_KIND_INSERT_TARGET
        | EXPR_KIND_UPDATE_SOURCE
        | EXPR_KIND_UPDATE_TARGET
        | EXPR_KIND_MERGE_WHEN
        | EXPR_KIND_GROUP_BY
        | EXPR_KIND_ORDER_BY
        | EXPR_KIND_DISTINCT_ON
        | EXPR_KIND_LIMIT
        | EXPR_KIND_OFFSET
        | EXPR_KIND_RETURNING
        | EXPR_KIND_MERGE_RETURNING
        | EXPR_KIND_VALUES
        | EXPR_KIND_VALUES_SINGLE
        | EXPR_KIND_CHECK_CONSTRAINT
        | EXPR_KIND_DOMAIN_CHECK
        | EXPR_KIND_FUNCTION_DEFAULT
        | EXPR_KIND_INDEX_EXPRESSION
        | EXPR_KIND_INDEX_PREDICATE
        | EXPR_KIND_STATS_EXPRESSION
        | EXPR_KIND_ALTER_COL_TRANSFORM
        | EXPR_KIND_EXECUTE_PARAMETER
        | EXPR_KIND_TRIGGER_WHEN
        | EXPR_KIND_PARTITION_EXPRESSION
        | EXPR_KIND_CALL_ARGUMENT
        | EXPR_KIND_COPY_WHERE
        | EXPR_KIND_GENERATED_COLUMN
        | EXPR_KIND_CYCLE_MARK => { /* okay */ }

        EXPR_KIND_COLUMN_DEFAULT => {
            err = gettext(c"cannot use column reference in DEFAULT expression".as_ptr());
        }
        EXPR_KIND_PARTITION_BOUND => {
            err = gettext(c"cannot use column reference in partition bound expression".as_ptr());
        }

        /*
         * There is intentionally no default: case here, so that the
         * compiler will warn if we add a new ParseExprKind without
         * extending this switch.  If we do see an unrecognized value at
         * runtime, the behavior will be the same as for EXPR_KIND_OTHER,
         * which is sane anyway.
         */
        _ => {}
    }
    if !err.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg_internal!("%s", err),
            parser_errposition(pstate, (*cref).location)
        );
    }

    /*
     * Give the PreParseColumnRefHook, if any, first shot.  If it returns
     * non-null then that's all, folks.
     */
    if (*pstate).p_pre_columnref_hook.is_some() {
        node = (*pstate).p_pre_columnref_hook.unwrap_unchecked()(pstate, cref);
        if !node.is_null() {
            return node;
        }
    }

    /*----------
     * The allowed syntaxes are:
     *
     * A		First try to resolve as unqualified column name;
     *			if no luck, try to resolve as unqualified table name (A.*).
     * A.B		A is an unqualified table name; B is either a
     *			column or function name (trying column name first).
     * A.B.C	schema A, table B, col or func name C.
     * A.B.C.D	catalog A, schema B, table C, col or func D.
     * A.*		A is an unqualified table name; means whole-row value.
     * A.B.*	whole-row value of table B in schema A.
     * A.B.C.*	whole-row value of table C in schema B in catalog A.
     *
     * We do not need to cope with bare "*"; that will only be accepted by
     * the grammar at the top level of a SELECT list, and transformTargetList
     * will take care of it before it ever gets here.  Also, "A.*" etc will
     * be expanded by transformTargetList if they appear at SELECT top level,
     * so here we are only going to see them as function or operator inputs.
     *
     * Currently, if a catalog name is given then it must equal the current
     * database name; we check it here and then discard it.
     *----------
     */
    match list_length((*cref).fields) {
        1 => {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;

            colname = strVal(field1);

            /* Try to identify as an unqualified column */
            node = colNameToVar(pstate, colname, false, (*cref).location);

            if node.is_null() {
                /*
                 * Not known as a column of any range-table entry.
                 *
                 * Try to find the name as a relation.  Note that only
                 * relations already entered into the rangetable will be
                 * recognized.
                 *
                 * This is a hack for backwards compatibility with
                 * PostQUEL-inspired syntax.  The preferred form now is
                 * "rel.*".
                 */
                nsitem = refnameNamespaceItem(
                    pstate,
                    null(),
                    colname,
                    (*cref).location,
                    &raw mut levels_up,
                );
                if !nsitem.is_null() {
                    node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                }
            }
        }
        2 => 'case: {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;
            let field2: *mut Node = *lsecond((*cref).fields) as *mut Node;

            relname = strVal(field1);

            /* Locate the referenced nsitem */
            nsitem = refnameNamespaceItem(
                pstate,
                nspname,
                relname,
                (*cref).location,
                &raw mut levels_up,
            );
            if nsitem.is_null() {
                crerr = CRERR_NO_RTE;
                break 'case;
            }

            /* Whole-row reference? */
            if IsA(field2, T_A_Star) {
                node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                break 'case;
            }

            colname = strVal(field2);

            /* Try to identify as a column of the nsitem */
            node = scanNSItemForColumn(pstate, nsitem, levels_up, colname, (*cref).location);
            if node.is_null() {
                /* Try it as a function call on the whole row */
                node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                node = ParseFuncOrColumn(
                    pstate,
                    list_make1(makeString(colname)),
                    list_make1(node),
                    (*pstate).p_last_srf,
                    null_mut(),
                    false,
                    (*cref).location,
                );
            }
        }
        3 => 'case: {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;
            let field2: *mut Node = *lsecond((*cref).fields) as *mut Node;
            let field3: *mut Node = *lthird((*cref).fields) as *mut Node;

            nspname = strVal(field1);
            relname = strVal(field2);

            /* Locate the referenced nsitem */
            nsitem = refnameNamespaceItem(
                pstate,
                nspname,
                relname,
                (*cref).location,
                &raw mut levels_up,
            );
            if nsitem.is_null() {
                crerr = CRERR_NO_RTE;
                break 'case;
            }

            /* Whole-row reference? */
            if IsA(field3, T_A_Star) {
                node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                break 'case;
            }

            colname = strVal(field3);

            /* Try to identify as a column of the nsitem */
            node = scanNSItemForColumn(pstate, nsitem, levels_up, colname, (*cref).location);
            if node.is_null() {
                /* Try it as a function call on the whole row */
                node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                node = ParseFuncOrColumn(
                    pstate,
                    list_make1(makeString(colname)),
                    list_make1(node),
                    (*pstate).p_last_srf,
                    null_mut(),
                    false,
                    (*cref).location,
                );
            }
        }
        4 => 'case: {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;
            let field2: *mut Node = *lsecond((*cref).fields) as *mut Node;
            let field3: *mut Node = *lthird((*cref).fields) as *mut Node;
            let field4: *mut Node = *lfourth((*cref).fields) as *mut Node;
            let catname: *mut c_char;

            catname = strVal(field1);
            nspname = strVal(field2);
            relname = strVal(field3);

            /*
             * We check the catalog name and then ignore it.
             */
            if strcmp(catname, get_database_name(MyDatabaseId)) != 0 {
                crerr = CRERR_WRONG_DB;
                break 'case;
            }

            /* Locate the referenced nsitem */
            nsitem = refnameNamespaceItem(
                pstate,
                nspname,
                relname,
                (*cref).location,
                &raw mut levels_up,
            );
            if nsitem.is_null() {
                crerr = CRERR_NO_RTE;
                break 'case;
            }

            /* Whole-row reference? */
            if IsA(field4, T_A_Star) {
                node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                break 'case;
            }

            colname = strVal(field4);

            /* Try to identify as a column of the nsitem */
            node = scanNSItemForColumn(pstate, nsitem, levels_up, colname, (*cref).location);
            if node.is_null() {
                /* Try it as a function call on the whole row */
                node = transformWholeRowRef(pstate, nsitem, levels_up, (*cref).location);
                node = ParseFuncOrColumn(
                    pstate,
                    list_make1(makeString(colname)),
                    list_make1(node),
                    (*pstate).p_last_srf,
                    null_mut(),
                    false,
                    (*cref).location,
                );
            }
        }
        _ => {
            crerr = CRERR_TOO_MANY; /* too many dotted names */
        }
    }

    /*
     * Now give the PostParseColumnRefHook, if any, a chance.  We pass the
     * translation-so-far so that it can throw an error if it wishes in the
     * case that it has a conflicting interpretation of the ColumnRef. (If it
     * just translates anyway, we'll throw an error, because we can't undo
     * whatever effects the preceding steps may have had on the pstate.) If it
     * returns NULL, use the standard translation, or throw a suitable error
     * if there is none.
     */
    if (*pstate).p_post_columnref_hook.is_some() {
        let hookresult: *mut Node;

        hookresult = (*pstate).p_post_columnref_hook.unwrap_unchecked()(pstate, cref, node);
        if node.is_null() {
            node = hookresult;
        } else if !hookresult.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_AMBIGUOUS_COLUMN),
                errmsg!(
                    "column reference \"%s\" is ambiguous",
                    NameListToString((*cref).fields)
                ),
                parser_errposition(pstate, (*cref).location)
            );
        }
    }

    /*
     * Throw error if no translation found.
     */
    if node.is_null() {
        match crerr {
            CRERR_NO_COLUMN => {
                errorMissingColumn(pstate, relname, colname, (*cref).location);
            }
            CRERR_NO_RTE => {
                errorMissingRTE(pstate, makeRangeVar(nspname, relname, (*cref).location));
            }
            CRERR_WRONG_DB => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cross-database references are not implemented: %s",
                        NameListToString((*cref).fields)
                    ),
                    parser_errposition(pstate, (*cref).location)
                );
            }
            CRERR_TOO_MANY => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "improper qualified name (too many dotted names): %s",
                        NameListToString((*cref).fields)
                    ),
                    parser_errposition(pstate, (*cref).location)
                );
            }
            _ => {}
        }
    }

    node
}

unsafe fn transformParamRef(pstate: *mut ParseState, pref: *mut ParamRef) -> *mut Node {
    pg_func!(transformParamRef);
    let result: *mut Node;

    /*
     * The core parser knows nothing about Params.  If a hook is supplied,
     * call it.  If not, or if the hook returns NULL, throw a generic error.
     */
    if (*pstate).p_paramref_hook.is_some() {
        result = (*pstate).p_paramref_hook.unwrap_unchecked()(pstate, pref);
    } else {
        result = null_mut();
    }

    if result.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_PARAMETER),
            errmsg!("there is no parameter $%d", (*pref).number),
            parser_errposition(pstate, (*pref).location)
        );
    }

    result
}

/* Test whether an a_expr is a plain NULL constant or not */
unsafe fn exprIsNullConstant(arg: *mut Node) -> bool {
    if !arg.is_null() && IsA(arg, T_A_Const) {
        let con: *mut A_Const = arg as *mut A_Const;

        if (*con).isnull {
            return true;
        }
    }
    false
}

unsafe fn transformAExprOp(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    let mut lexpr: *mut Node = (*a).lexpr;
    let mut rexpr: *mut Node = (*a).rexpr;
    let result: *mut Node;

    /*
     * Special-case "foo = NULL" and "NULL = foo" for compatibility with
     * standards-broken products (like Microsoft's).  Turn these into IS NULL
     * exprs. (If either side is a CaseTestExpr, then the expression was
     * generated internally from a CASE-WHEN expression, and
     * transform_null_equals does not apply.)
     */
    if Transform_null_equals
        && list_length((*a).name) == 1
        && strcmp(strVal(*linitial((*a).name)), c"=".as_ptr()) == 0
        && (exprIsNullConstant(lexpr) || exprIsNullConstant(rexpr))
        && (!IsA(lexpr, T_CaseTestExpr) && !IsA(rexpr, T_CaseTestExpr))
    {
        let n: *mut NullTest = makeNode::<NullTest>(T_NullTest);

        (*n).nulltesttype = IS_NULL;
        (*n).location = (*a).location;

        if exprIsNullConstant(lexpr) {
            (*n).arg = rexpr as *mut Expr;
        } else {
            (*n).arg = lexpr as *mut Expr;
        }

        result = transformExprRecurse(pstate, n as *mut Node);
    } else if !lexpr.is_null()
        && IsA(lexpr, T_RowExpr)
        && !rexpr.is_null()
        && IsA(rexpr, T_SubLink)
        && (*(rexpr as *mut SubLink)).subLinkType == EXPR_SUBLINK
    {
        /*
         * Convert "row op subselect" into a ROWCOMPARE sublink. Formerly the
         * grammar did this, but now that a row construct is allowed anywhere
         * in expressions, it's easier to do it here.
         */
        let s: *mut SubLink = rexpr as *mut SubLink;

        (*s).subLinkType = ROWCOMPARE_SUBLINK;
        (*s).testexpr = lexpr;
        (*s).operName = (*a).name;
        (*s).location = (*a).location;
        result = transformExprRecurse(pstate, s as *mut Node);
    } else if !lexpr.is_null() && IsA(lexpr, T_RowExpr) && !rexpr.is_null() && IsA(rexpr, T_RowExpr)
    {
        /* ROW() op ROW() is handled specially */
        lexpr = transformExprRecurse(pstate, lexpr);
        rexpr = transformExprRecurse(pstate, rexpr);

        result = make_row_comparison_op(
            pstate,
            (*a).name,
            (*castNode::<RowExpr, Node>(T_RowExpr, lexpr)).args,
            (*castNode::<RowExpr, Node>(T_RowExpr, rexpr)).args,
            (*a).location,
        );
    } else {
        /* Ordinary scalar operator */
        let last_srf: *mut Node = (*pstate).p_last_srf;

        lexpr = transformExprRecurse(pstate, lexpr);
        rexpr = transformExprRecurse(pstate, rexpr);

        result = make_op(pstate, (*a).name, lexpr, rexpr, last_srf, (*a).location) as *mut Node;
    }

    result
}

unsafe fn transformAExprOpAny(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    let lexpr: *mut Node = transformExprRecurse(pstate, (*a).lexpr);
    let rexpr: *mut Node = transformExprRecurse(pstate, (*a).rexpr);

    make_scalar_array_op(pstate, (*a).name, true, lexpr, rexpr, (*a).location) as *mut Node
}

unsafe fn transformAExprOpAll(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    let lexpr: *mut Node = transformExprRecurse(pstate, (*a).lexpr);
    let rexpr: *mut Node = transformExprRecurse(pstate, (*a).rexpr);

    make_scalar_array_op(pstate, (*a).name, false, lexpr, rexpr, (*a).location) as *mut Node
}

unsafe fn transformAExprDistinct(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    let mut lexpr: *mut Node = (*a).lexpr;
    let mut rexpr: *mut Node = (*a).rexpr;
    let mut result: *mut Node;

    /*
     * If either input is an undecorated NULL literal, transform to a NullTest
     * on the other input. That's simpler to process than a full DistinctExpr,
     * and it avoids needing to require that the datatype have an = operator.
     */
    if exprIsNullConstant(rexpr) {
        return make_nulltest_from_distinct(pstate, a, lexpr);
    }
    if exprIsNullConstant(lexpr) {
        return make_nulltest_from_distinct(pstate, a, rexpr);
    }

    lexpr = transformExprRecurse(pstate, lexpr);
    rexpr = transformExprRecurse(pstate, rexpr);

    if !lexpr.is_null() && IsA(lexpr, T_RowExpr) && !rexpr.is_null() && IsA(rexpr, T_RowExpr) {
        /* ROW() op ROW() is handled specially */
        result = make_row_distinct_op(
            pstate,
            (*a).name,
            lexpr as *mut RowExpr,
            rexpr as *mut RowExpr,
            (*a).location,
        );
    } else {
        /* Ordinary scalar operator */
        result = make_distinct_op(pstate, (*a).name, lexpr, rexpr, (*a).location) as *mut Node;
    }

    /*
     * If it's NOT DISTINCT, we first build a DistinctExpr and then stick a
     * NOT on top.
     */
    if (*a).kind == AEXPR_NOT_DISTINCT {
        result = makeBoolExpr(NOT_EXPR, list_make1(result), (*a).location) as *mut Node;
    }

    result
}

unsafe fn transformAExprNullIf(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    pg_func!(transformAExprNullIf);
    let lexpr: *mut Node = transformExprRecurse(pstate, (*a).lexpr);
    let rexpr: *mut Node = transformExprRecurse(pstate, (*a).rexpr);
    let result: *mut OpExpr;

    result = make_op(
        pstate,
        (*a).name,
        lexpr,
        rexpr,
        (*pstate).p_last_srf,
        (*a).location,
    ) as *mut OpExpr;

    /*
     * The comparison operator itself should yield boolean ...
     */
    if (*result).opresulttype != BOOLOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            /* translator: %s is name of a SQL construct, eg NULLIF */
            errmsg!(
                "%s requires = operator to yield boolean",
                c"NULLIF".as_ptr()
            ),
            parser_errposition(pstate, (*a).location)
        );
    }
    if (*result).opretset {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            /* translator: %s is name of a SQL construct, eg NULLIF */
            errmsg!("%s must not return a set", c"NULLIF".as_ptr()),
            parser_errposition(pstate, (*a).location)
        );
    }

    /*
     * ... but the NullIfExpr will yield the first operand's type.
     */
    (*result).opresulttype = exprType(*linitial((*result).args) as *mut Node);

    /*
     * We rely on NullIfExpr and OpExpr being the same struct
     */
    NodeSetTag(result, T_NullIfExpr);

    result as *mut Node
}

#[allow(clippy::needless_bool_assign)]
unsafe fn transformAExprIn(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    let mut result: *mut Node = null_mut();
    let lexpr: *mut Node;
    let mut rexprs: *mut List;
    let mut rvars: *mut List;
    let mut rnonvars: *mut List;
    let useOr: bool;
    let mut l: *mut ListCell;
    let mut has_rvars: bool = false;

    /*
     * If the operator is <>, combine with AND not OR.
     */
    if strcmp(strVal(*linitial((*a).name)), c"<>".as_ptr()) == 0 {
        useOr = false;
    } else {
        useOr = true;
    }

    /*
     * We try to generate a ScalarArrayOpExpr from IN/NOT IN, but this is only
     * possible if there is a suitable array type available.  If not, we fall
     * back to a boolean condition tree with multiple copies of the lefthand
     * expression.  Also, any IN-list items that contain Vars are handled as
     * separate boolean conditions, because that gives the planner more scope
     * for optimization on such clauses.
     *
     * First step: transform all the inputs, and detect whether any contain
     * Vars.
     */
    lexpr = transformExprRecurse(pstate, (*a).lexpr);
    rnonvars = NIL;
    rvars = rnonvars;
    rexprs = rvars;
    foreach!(l, (*a).rexpr as *mut List, {
        let rexpr: *mut Node = transformExprRecurse(pstate, *lfirst(l) as *mut Node);

        rexprs = lappend(rexprs, rexpr as *mut c_void);
        if contain_vars_of_level(rexpr, 0) {
            rvars = lappend(rvars, rexpr as *mut c_void);
            has_rvars = true;
        } else {
            rnonvars = lappend(rnonvars, rexpr as *mut c_void);
        }
    });

    /*
     * ScalarArrayOpExpr is only going to be useful if there's more than one
     * non-Var righthand item.
     */
    if list_length(rnonvars) > 1 {
        let allexprs: *mut List;
        let mut scalar_type: Oid;
        let array_type: Oid;

        /*
         * Try to select a common type for the array elements.  Note that
         * since the LHS' type is first in the list, it will be preferred when
         * there is doubt (eg, when all the RHS items are unknown literals).
         *
         * Note: use list_concat here not lcons, to avoid damaging rnonvars.
         */
        allexprs = list_concat(list_make1(lexpr), rnonvars);
        scalar_type = select_common_type(pstate, allexprs, null(), null_mut());

        /* We have to verify that the selected type actually works */
        if OidIsValid(scalar_type) && !verify_common_type(scalar_type, allexprs) {
            scalar_type = InvalidOid;
        }

        /*
         * Do we have an array type to use?  Aside from the case where there
         * isn't one, we don't risk using ScalarArrayOpExpr when the common
         * type is RECORD, because the RowExpr comparison logic below can cope
         * with some cases of non-identical row types.
         */
        if OidIsValid(scalar_type) && scalar_type != RECORDOID as Oid {
            array_type = get_array_type(scalar_type);
        } else {
            array_type = InvalidOid;
        }
        if array_type != InvalidOid {
            /*
             * OK: coerce all the right-hand non-Var inputs to the common type
             * and build an ArrayExpr for them.
             */
            let mut aexprs: *mut List;
            let newa: *mut ArrayExpr;

            aexprs = NIL;
            foreach!(l, rnonvars, {
                let mut rexpr: *mut Node = *lfirst(l) as *mut Node;

                rexpr = coerce_to_common_type(pstate, rexpr, scalar_type, c"IN".as_ptr());
                aexprs = lappend(aexprs, rexpr as *mut c_void);
            });
            newa = makeNode::<ArrayExpr>(T_ArrayExpr);
            (*newa).array_typeid = array_type;
            /* array_collid will be set by parse_collate.c */
            (*newa).element_typeid = scalar_type;
            (*newa).elements = aexprs;
            (*newa).multidims = false;
            (*newa).location = -1;

            /*
             * If the IN expression contains Vars, disable query jumbling
             * squashing.  Vars cannot be safely jumbled.
             */
            (*newa).list_start = if has_rvars { -1 } else { (*a).rexpr_list_start };
            (*newa).list_end = if has_rvars { -1 } else { (*a).rexpr_list_end };

            result = make_scalar_array_op(
                pstate,
                (*a).name,
                useOr,
                lexpr,
                newa as *mut Node,
                (*a).location,
            ) as *mut Node;

            /* Consider only the Vars (if any) in the loop below */
            rexprs = rvars;
        }
    }

    /*
     * Must do it the hard way, ie, with a boolean expression tree.
     */
    foreach!(l, rexprs, {
        let rexpr: *mut Node = *lfirst(l) as *mut Node;
        let mut cmp: *mut Node;

        if IsA(lexpr, T_RowExpr) && IsA(rexpr, T_RowExpr) {
            /* ROW() op ROW() is handled specially */
            cmp = make_row_comparison_op(
                pstate,
                (*a).name,
                copyObject((*(lexpr as *mut RowExpr)).args),
                (*(rexpr as *mut RowExpr)).args,
                (*a).location,
            );
        } else {
            /* Ordinary scalar operator */
            cmp = make_op(
                pstate,
                (*a).name,
                copyObject(lexpr),
                rexpr,
                (*pstate).p_last_srf,
                (*a).location,
            ) as *mut Node;
        }

        cmp = coerce_to_boolean(pstate, cmp, c"IN".as_ptr());
        if result.is_null() {
            result = cmp;
        } else {
            result = makeBoolExpr(
                if useOr { OR_EXPR } else { AND_EXPR },
                list_make2(result, cmp),
                (*a).location,
            ) as *mut Node;
        }
    });

    result
}

unsafe fn transformAExprBetween(pstate: *mut ParseState, a: *mut A_Expr) -> *mut Node {
    pg_func!(transformAExprBetween);
    let aexpr: *mut Node;
    let bexpr: *mut Node;
    let cexpr: *mut Node;
    let result: *mut Node;
    let sub1: *mut Node;
    let sub2: *mut Node;
    let mut args: *mut List;

    /* Deconstruct A_Expr into three subexprs */
    aexpr = (*a).lexpr;
    args = castNode::<List, Node>(T_List, (*a).rexpr);
    Assert!(list_length(args) == 2);
    bexpr = *linitial(args) as *mut Node;
    cexpr = *lsecond(args) as *mut Node;

    /*
     * Build the equivalent comparison expression.  Make copies of
     * multiply-referenced subexpressions for safety.  (XXX this is really
     * wrong since it results in multiple runtime evaluations of what may be
     * volatile expressions ...)
     *
     * Ideally we would not use hard-wired operators here but instead use
     * opclasses.  However, mixed data types and other issues make this
     * difficult:
     * http://archives.postgresql.org/pgsql-hackers/2008-08/msg01142.php
     */
    match (*a).kind {
        AEXPR_BETWEEN => {
            args = list_make2(
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c">=".as_ptr() as *mut c_char,
                    aexpr,
                    bexpr,
                    (*a).location,
                ),
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c"<=".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    cexpr,
                    (*a).location,
                ),
            );
            result = makeBoolExpr(AND_EXPR, args, (*a).location) as *mut Node;
        }
        AEXPR_NOT_BETWEEN => {
            args = list_make2(
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c"<".as_ptr() as *mut c_char,
                    aexpr,
                    bexpr,
                    (*a).location,
                ),
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c">".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    cexpr,
                    (*a).location,
                ),
            );
            result = makeBoolExpr(OR_EXPR, args, (*a).location) as *mut Node;
        }
        AEXPR_BETWEEN_SYM => {
            args = list_make2(
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c">=".as_ptr() as *mut c_char,
                    aexpr,
                    bexpr,
                    (*a).location,
                ),
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c"<=".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    cexpr,
                    (*a).location,
                ),
            );
            sub1 = makeBoolExpr(AND_EXPR, args, (*a).location) as *mut Node;
            args = list_make2(
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c">=".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    copyObject(cexpr),
                    (*a).location,
                ),
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c"<=".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    copyObject(bexpr),
                    (*a).location,
                ),
            );
            sub2 = makeBoolExpr(AND_EXPR, args, (*a).location) as *mut Node;
            args = list_make2(sub1, sub2);
            result = makeBoolExpr(OR_EXPR, args, (*a).location) as *mut Node;
        }
        AEXPR_NOT_BETWEEN_SYM => {
            args = list_make2(
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c"<".as_ptr() as *mut c_char,
                    aexpr,
                    bexpr,
                    (*a).location,
                ),
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c">".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    cexpr,
                    (*a).location,
                ),
            );
            sub1 = makeBoolExpr(OR_EXPR, args, (*a).location) as *mut Node;
            args = list_make2(
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c"<".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    copyObject(cexpr),
                    (*a).location,
                ),
                makeSimpleA_Expr(
                    AEXPR_OP,
                    c">".as_ptr() as *mut c_char,
                    copyObject(aexpr),
                    copyObject(bexpr),
                    (*a).location,
                ),
            );
            sub2 = makeBoolExpr(OR_EXPR, args, (*a).location) as *mut Node;
            args = list_make2(sub1, sub2);
            result = makeBoolExpr(AND_EXPR, args, (*a).location) as *mut Node;
        }
        _ => {
            elog!(ERROR, "unrecognized A_Expr kind: %d", (*a).kind as c_int);
            /* result = NULL;		keep compiler quiet */
        }
    }

    transformExprRecurse(pstate, result)
}

unsafe fn transformMergeSupportFunc(
    pstate: *mut ParseState,
    f: *mut MergeSupportFunc,
) -> *mut Node {
    pg_func!(transformMergeSupportFunc);
    /*
     * All we need to do is check that we're in the RETURNING list of a MERGE
     * command.  If so, we just return the node as-is.
     */
    if (*pstate).p_expr_kind != EXPR_KIND_MERGE_RETURNING {
        let mut parent_pstate: *mut ParseState = (*pstate).parentParseState;

        while !parent_pstate.is_null() && (*parent_pstate).p_expr_kind != EXPR_KIND_MERGE_RETURNING
        {
            parent_pstate = (*parent_pstate).parentParseState;
        }

        if parent_pstate.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("MERGE_ACTION() can only be used in the RETURNING list of a MERGE command"),
                parser_errposition(pstate, (*f).location)
            );
        }
    }

    f as *mut Node
}

unsafe fn transformBoolExpr(pstate: *mut ParseState, a: *mut BoolExpr) -> *mut Node {
    pg_func!(transformBoolExpr);
    let mut args: *mut List = NIL;
    let opname: *const c_char;
    let mut lc: *mut ListCell;

    match (*a).boolop {
        AND_EXPR => {
            opname = c"AND".as_ptr();
        }
        OR_EXPR => {
            opname = c"OR".as_ptr();
        }
        NOT_EXPR => {
            opname = c"NOT".as_ptr();
        }
        _ => {
            elog!(ERROR, "unrecognized boolop: %d", (*a).boolop as c_int);
            /* opname = NULL;		keep compiler quiet */
        }
    }

    foreach!(lc, (*a).args, {
        let mut arg: *mut Node = *lfirst(lc) as *mut Node;

        arg = transformExprRecurse(pstate, arg);
        arg = coerce_to_boolean(pstate, arg, opname);
        args = lappend(args, arg as *mut c_void);
    });

    makeBoolExpr((*a).boolop, args, (*a).location) as *mut Node
}

unsafe fn transformFuncCall(pstate: *mut ParseState, fn_: *mut FuncCall) -> *mut Node {
    let last_srf: *mut Node = (*pstate).p_last_srf;
    let mut targs: *mut List;
    let mut args: *mut ListCell;

    /* Transform the list of arguments ... */
    targs = NIL;
    foreach!(args, (*fn_).args, {
        targs = lappend(
            targs,
            transformExprRecurse(pstate, *lfirst(args) as *mut Node) as *mut c_void,
        );
    });

    /*
     * When WITHIN GROUP is used, we treat its ORDER BY expressions as
     * additional arguments to the function, for purposes of function lookup
     * and argument type coercion.  So, transform each such expression and add
     * them to the targs list.  We don't explicitly mark where each argument
     * came from, but ParseFuncOrColumn can tell what's what by reference to
     * list_length(fn->agg_order).
     */
    if (*fn_).agg_within_group {
        Assert!((*fn_).agg_order != NIL);
        foreach!(args, (*fn_).agg_order, {
            let arg: *mut SortBy = *lfirst(args) as *mut SortBy;

            targs = lappend(
                targs,
                transformExpr(pstate, (*arg).node, EXPR_KIND_ORDER_BY) as *mut c_void,
            );
        });
    }

    /* ... and hand off to ParseFuncOrColumn */
    ParseFuncOrColumn(
        pstate,
        (*fn_).funcname,
        targs,
        last_srf,
        fn_,
        false,
        (*fn_).location,
    )
}

unsafe fn transformMultiAssignRef(
    pstate: *mut ParseState,
    maref: *mut MultiAssignRef,
) -> *mut Node {
    pg_func!(transformMultiAssignRef);
    let mut sublink: *mut SubLink;
    let mut rexpr: *mut RowExpr;
    let mut qtree: *mut Query;
    let mut tle: *mut TargetEntry;

    /* We should only see this in first-stage processing of UPDATE tlists */
    Assert!((*pstate).p_expr_kind == EXPR_KIND_UPDATE_SOURCE);

    /* We only need to transform the source if this is the first column */
    if (*maref).colno == 1 {
        /*
         * For now, we only allow EXPR SubLinks and RowExprs as the source of
         * an UPDATE multiassignment.  This is sufficient to cover interesting
         * cases; at worst, someone would have to write (SELECT * FROM expr)
         * to expand a composite-returning expression of another form.
         */
        if IsA((*maref).source, T_SubLink)
            && (*((*maref).source as *mut SubLink)).subLinkType == EXPR_SUBLINK
        {
            /* Relabel it as a MULTIEXPR_SUBLINK */
            sublink = (*maref).source as *mut SubLink;
            (*sublink).subLinkType = MULTIEXPR_SUBLINK;
            /* And transform it */
            sublink = transformExprRecurse(pstate, sublink as *mut Node) as *mut SubLink;

            qtree = castNode::<Query, Node>(T_Query, (*sublink).subselect);

            /* Check subquery returns required number of columns */
            if count_nonjunk_tlist_entries((*qtree).targetList) != (*maref).ncolumns {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("number of columns does not match number of values"),
                    parser_errposition(pstate, (*sublink).location)
                );
            }

            /*
             * Build a resjunk tlist item containing the MULTIEXPR SubLink,
             * and add it to pstate->p_multiassign_exprs, whence it will later
             * get appended to the completed targetlist.  We needn't worry
             * about selecting a resno for it; transformUpdateStmt will do
             * that.
             */
            tle = makeTargetEntry(sublink as *mut Expr, 0, null_mut(), true);
            (*pstate).p_multiassign_exprs =
                lappend((*pstate).p_multiassign_exprs, tle as *mut c_void);

            /*
             * Assign a unique-within-this-targetlist ID to the MULTIEXPR
             * SubLink.  We can just use its position in the
             * p_multiassign_exprs list.
             */
            (*sublink).subLinkId = list_length((*pstate).p_multiassign_exprs);
        } else if IsA((*maref).source, T_RowExpr) {
            /* Transform the RowExpr, allowing SetToDefault items */
            rexpr = transformRowExpr(pstate, (*maref).source as *mut RowExpr, true) as *mut RowExpr;

            /* Check it returns required number of columns */
            if list_length((*rexpr).args) != (*maref).ncolumns {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("number of columns does not match number of values"),
                    parser_errposition(pstate, (*rexpr).location)
                );
            }

            /*
             * Temporarily append it to p_multiassign_exprs, so we can get it
             * back when we come back here for additional columns.
             */
            tle = makeTargetEntry(rexpr as *mut Expr, 0, null_mut(), true);
            (*pstate).p_multiassign_exprs =
                lappend((*pstate).p_multiassign_exprs, tle as *mut c_void);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "source for a multiple-column UPDATE item must be a sub-SELECT or ROW() expression"
                ),
                parser_errposition(pstate, exprLocation((*maref).source))
            );
        }
    } else {
        /*
         * Second or later column in a multiassignment.  Re-fetch the
         * transformed SubLink or RowExpr, which we assume is still the last
         * entry in p_multiassign_exprs.
         */
        Assert!((*pstate).p_multiassign_exprs != NIL);
        tle = *llast((*pstate).p_multiassign_exprs) as *mut TargetEntry;
    }

    /*
     * Emit the appropriate output expression for the current column
     */
    if IsA((*tle).expr, T_SubLink) {
        let param: *mut Param;

        sublink = (*tle).expr as *mut SubLink;
        Assert!((*sublink).subLinkType == MULTIEXPR_SUBLINK);
        qtree = castNode::<Query, Node>(T_Query, (*sublink).subselect);

        /* Build a Param representing the current subquery output column */
        tle = list_nth((*qtree).targetList, (*maref).colno - 1) as *mut TargetEntry;
        Assert!(!(*tle).resjunk);

        param = makeNode::<Param>(T_Param);
        (*param).paramkind = PARAM_MULTIEXPR;
        (*param).paramid = ((*sublink).subLinkId << 16) | (*maref).colno;
        (*param).paramtype = exprType((*tle).expr as *mut Node);
        (*param).paramtypmod = exprTypmod((*tle).expr as *mut Node);
        (*param).paramcollid = exprCollation((*tle).expr as *mut Node);
        (*param).location = exprLocation((*tle).expr as *mut Node);

        return param as *mut Node;
    }

    if IsA((*tle).expr, T_RowExpr) {
        let result: *mut Node;

        rexpr = (*tle).expr as *mut RowExpr;

        /* Just extract and return the next element of the RowExpr */
        result = list_nth((*rexpr).args, (*maref).colno - 1) as *mut Node;

        /*
         * If we're at the last column, delete the RowExpr from
         * p_multiassign_exprs; we don't need it anymore, and don't want it in
         * the finished UPDATE tlist.  We assume this is still the last entry
         * in p_multiassign_exprs.
         */
        if (*maref).colno == (*maref).ncolumns {
            (*pstate).p_multiassign_exprs = list_delete_last((*pstate).p_multiassign_exprs);
        }

        return result;
    }

    elog!(ERROR, "unexpected expr type in multiassign list");
    /* return NULL;				keep compiler quiet */
}

unsafe fn transformCaseExpr(pstate: *mut ParseState, c: *mut CaseExpr) -> *mut Node {
    pg_func!(transformCaseExpr);
    let newc: *mut CaseExpr = makeNode::<CaseExpr>(T_CaseExpr);
    let last_srf: *mut Node = (*pstate).p_last_srf;
    let mut arg: *mut Node;
    let placeholder: *mut CaseTestExpr;
    let mut newargs: *mut List;
    let mut resultexprs: *mut List;
    let mut l: *mut ListCell;
    let mut defresult: *mut Node;
    let ptype: Oid;

    /* transform the test expression, if any */
    arg = transformExprRecurse(pstate, (*c).arg as *mut Node);

    /* generate placeholder for test expression */
    if !arg.is_null() {
        /*
         * If test expression is an untyped literal, force it to text. We have
         * to do something now because we won't be able to do this coercion on
         * the placeholder.  This is not as flexible as what was done in 7.4
         * and before, but it's good enough to handle the sort of silly coding
         * commonly seen.
         */
        if exprType(arg) == UNKNOWNOID as Oid {
            arg = coerce_to_common_type(pstate, arg, TEXTOID as Oid, c"CASE".as_ptr());
        }

        /*
         * Run collation assignment on the test expression so that we know
         * what collation to mark the placeholder with.  In principle we could
         * leave it to parse_collate.c to do that later, but propagating the
         * result to the CaseTestExpr would be unnecessarily complicated.
         */
        assign_expr_collations(pstate, arg);

        placeholder = makeNode::<CaseTestExpr>(T_CaseTestExpr);
        (*placeholder).typeId = exprType(arg);
        (*placeholder).typeMod = exprTypmod(arg);
        (*placeholder).collation = exprCollation(arg);
    } else {
        placeholder = null_mut();
    }

    (*newc).arg = arg as *mut Expr;

    /* transform the list of arguments */
    newargs = NIL;
    resultexprs = NIL;
    foreach!(l, (*c).args, {
        let w: *mut CaseWhen = lfirst_node::<CaseWhen>(T_CaseWhen, l);
        let neww: *mut CaseWhen = makeNode::<CaseWhen>(T_CaseWhen);
        let mut warg: *mut Node;

        warg = (*w).expr as *mut Node;
        if !placeholder.is_null() {
            /* shorthand form was specified, so expand... */
            warg = makeSimpleA_Expr(
                AEXPR_OP,
                c"=".as_ptr() as *mut c_char,
                placeholder as *mut Node,
                warg,
                (*w).location,
            ) as *mut Node;
        }
        (*neww).expr = transformExprRecurse(pstate, warg) as *mut Expr;

        (*neww).expr = coerce_to_boolean(pstate, (*neww).expr as *mut Node, c"CASE/WHEN".as_ptr())
            as *mut Expr;

        warg = (*w).result as *mut Node;
        (*neww).result = transformExprRecurse(pstate, warg) as *mut Expr;
        (*neww).location = (*w).location;

        newargs = lappend(newargs, neww as *mut c_void);
        resultexprs = lappend(resultexprs, (*neww).result as *mut c_void);
    });

    (*newc).args = newargs;

    /* transform the default clause */
    defresult = (*c).defresult as *mut Node;
    if defresult.is_null() {
        let n: *mut A_Const = makeNode::<A_Const>(T_A_Const);

        (*n).isnull = true;
        (*n).location = -1;
        defresult = n as *mut Node;
    }
    (*newc).defresult = transformExprRecurse(pstate, defresult) as *mut Expr;

    /*
     * Note: default result is considered the most significant type in
     * determining preferred type. This is how the code worked before, but it
     * seems a little bogus to me --- tgl
     */
    resultexprs = lcons((*newc).defresult as *mut c_void, resultexprs);

    ptype = select_common_type(pstate, resultexprs, c"CASE".as_ptr(), null_mut());
    Assert!(OidIsValid(ptype));
    (*newc).casetype = ptype;
    /* casecollid will be set by parse_collate.c */

    /* Convert default result clause, if necessary */
    (*newc).defresult = coerce_to_common_type(
        pstate,
        (*newc).defresult as *mut Node,
        ptype,
        c"CASE/ELSE".as_ptr(),
    ) as *mut Expr;

    /* Convert when-clause results, if necessary */
    foreach!(l, (*newc).args, {
        let w: *mut CaseWhen = *lfirst(l) as *mut CaseWhen;

        (*w).result = coerce_to_common_type(
            pstate,
            (*w).result as *mut Node,
            ptype,
            c"CASE/WHEN".as_ptr(),
        ) as *mut Expr;
    });

    /* if any subexpression contained a SRF, complain */
    if (*pstate).p_last_srf != last_srf {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /* translator: %s is name of a SQL construct, eg GROUP BY */
            errmsg!(
                "set-returning functions are not allowed in %s",
                c"CASE".as_ptr()
            ),
            errhint!(
                "You might be able to move the set-returning function into a LATERAL FROM item."
            ),
            parser_errposition(pstate, exprLocation((*pstate).p_last_srf))
        );
    }

    (*newc).location = (*c).location;

    newc as *mut Node
}

unsafe fn transformSubLink(pstate: *mut ParseState, sublink: *mut SubLink) -> *mut Node {
    pg_func!(transformSubLink);
    let result: *mut Node = sublink as *mut Node;
    let qtree: *mut Query;
    let mut err: *const c_char;

    /*
     * Check to see if the sublink is in an invalid place within the query. We
     * allow sublinks everywhere in SELECT/INSERT/UPDATE/DELETE/MERGE, but
     * generally not in utility statements.
     */
    err = null();
    match (*pstate).p_expr_kind {
        EXPR_KIND_NONE => {
            Assert!(false); /* can't happen */
        }
        EXPR_KIND_OTHER => { /* Accept sublink here; caller must throw error if wanted */ }
        EXPR_KIND_JOIN_ON
        | EXPR_KIND_JOIN_USING
        | EXPR_KIND_FROM_SUBSELECT
        | EXPR_KIND_FROM_FUNCTION
        | EXPR_KIND_WHERE
        | EXPR_KIND_POLICY
        | EXPR_KIND_HAVING
        | EXPR_KIND_FILTER
        | EXPR_KIND_WINDOW_PARTITION
        | EXPR_KIND_WINDOW_ORDER
        | EXPR_KIND_WINDOW_FRAME_RANGE
        | EXPR_KIND_WINDOW_FRAME_ROWS
        | EXPR_KIND_WINDOW_FRAME_GROUPS
        | EXPR_KIND_SELECT_TARGET
        | EXPR_KIND_INSERT_TARGET
        | EXPR_KIND_UPDATE_SOURCE
        | EXPR_KIND_UPDATE_TARGET
        | EXPR_KIND_MERGE_WHEN
        | EXPR_KIND_GROUP_BY
        | EXPR_KIND_ORDER_BY
        | EXPR_KIND_DISTINCT_ON
        | EXPR_KIND_LIMIT
        | EXPR_KIND_OFFSET
        | EXPR_KIND_RETURNING
        | EXPR_KIND_MERGE_RETURNING
        | EXPR_KIND_VALUES
        | EXPR_KIND_VALUES_SINGLE
        | EXPR_KIND_CYCLE_MARK => { /* okay */ }
        EXPR_KIND_CHECK_CONSTRAINT | EXPR_KIND_DOMAIN_CHECK => {
            err = gettext(c"cannot use subquery in check constraint".as_ptr());
        }
        EXPR_KIND_COLUMN_DEFAULT | EXPR_KIND_FUNCTION_DEFAULT => {
            err = gettext(c"cannot use subquery in DEFAULT expression".as_ptr());
        }
        EXPR_KIND_INDEX_EXPRESSION => {
            err = gettext(c"cannot use subquery in index expression".as_ptr());
        }
        EXPR_KIND_INDEX_PREDICATE => {
            err = gettext(c"cannot use subquery in index predicate".as_ptr());
        }
        EXPR_KIND_STATS_EXPRESSION => {
            err = gettext(c"cannot use subquery in statistics expression".as_ptr());
        }
        EXPR_KIND_ALTER_COL_TRANSFORM => {
            err = gettext(c"cannot use subquery in transform expression".as_ptr());
        }
        EXPR_KIND_EXECUTE_PARAMETER => {
            err = gettext(c"cannot use subquery in EXECUTE parameter".as_ptr());
        }
        EXPR_KIND_TRIGGER_WHEN => {
            err = gettext(c"cannot use subquery in trigger WHEN condition".as_ptr());
        }
        EXPR_KIND_PARTITION_BOUND => {
            err = gettext(c"cannot use subquery in partition bound".as_ptr());
        }
        EXPR_KIND_PARTITION_EXPRESSION => {
            err = gettext(c"cannot use subquery in partition key expression".as_ptr());
        }
        EXPR_KIND_CALL_ARGUMENT => {
            err = gettext(c"cannot use subquery in CALL argument".as_ptr());
        }
        EXPR_KIND_COPY_WHERE => {
            err = gettext(c"cannot use subquery in COPY FROM WHERE condition".as_ptr());
        }
        EXPR_KIND_GENERATED_COLUMN => {
            err = gettext(c"cannot use subquery in column generation expression".as_ptr());
        }

        /*
         * There is intentionally no default: case here, so that the
         * compiler will warn if we add a new ParseExprKind without
         * extending this switch.  If we do see an unrecognized value at
         * runtime, the behavior will be the same as for EXPR_KIND_OTHER,
         * which is sane anyway.
         */
        _ => {}
    }
    if !err.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg_internal!("%s", err),
            parser_errposition(pstate, (*sublink).location)
        );
    }

    (*pstate).p_hasSubLinks = true;

    /*
     * OK, let's transform the sub-SELECT.
     */
    qtree = parse_sub_analyze((*sublink).subselect, pstate, null_mut(), false, true);

    /*
     * Check that we got a SELECT.  Anything else should be impossible given
     * restrictions of the grammar, but check anyway.
     */
    if !IsA(qtree, T_Query) || (*qtree).commandType != CMD_SELECT {
        elog!(ERROR, "unexpected non-SELECT command in SubLink");
    }

    (*sublink).subselect = qtree as *mut Node;

    if (*sublink).subLinkType == EXISTS_SUBLINK {
        /*
         * EXISTS needs no test expression or combining operator. These fields
         * should be null already, but make sure.
         */
        (*sublink).testexpr = null_mut();
        (*sublink).operName = NIL;
    } else if (*sublink).subLinkType == EXPR_SUBLINK || (*sublink).subLinkType == ARRAY_SUBLINK {
        /*
         * Make sure the subselect delivers a single column (ignoring resjunk
         * targets).
         */
        if count_nonjunk_tlist_entries((*qtree).targetList) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("subquery must return only one column"),
                parser_errposition(pstate, (*sublink).location)
            );
        }

        /*
         * EXPR and ARRAY need no test expression or combining operator. These
         * fields should be null already, but make sure.
         */
        (*sublink).testexpr = null_mut();
        (*sublink).operName = NIL;
    } else if (*sublink).subLinkType == MULTIEXPR_SUBLINK {
        /* Same as EXPR case, except no restriction on number of columns */
        (*sublink).testexpr = null_mut();
        (*sublink).operName = NIL;
    } else {
        /* ALL, ANY, or ROWCOMPARE: generate row-comparing expression */
        let lefthand: *mut Node;
        let left_list: *mut List;
        let mut right_list: *mut List;
        let mut l: *mut ListCell;

        /*
         * If the source was "x IN (select)", convert to "x = ANY (select)".
         */
        if (*sublink).operName == NIL {
            (*sublink).operName = list_make1(makeString(c"=".as_ptr() as *mut c_char));
        }

        /*
         * Transform lefthand expression, and convert to a list
         */
        lefthand = transformExprRecurse(pstate, (*sublink).testexpr);
        if !lefthand.is_null() && IsA(lefthand, T_RowExpr) {
            left_list = (*(lefthand as *mut RowExpr)).args;
        } else {
            left_list = list_make1(lefthand);
        }

        /*
         * Build a list of PARAM_SUBLINK nodes representing the output columns
         * of the subquery.
         */
        right_list = NIL;
        foreach!(l, (*qtree).targetList, {
            let tent: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;
            let param: *mut Param;

            if (*tent).resjunk {
                continue;
            }

            param = makeNode::<Param>(T_Param);
            (*param).paramkind = PARAM_SUBLINK;
            (*param).paramid = (*tent).resno as c_int;
            (*param).paramtype = exprType((*tent).expr as *mut Node);
            (*param).paramtypmod = exprTypmod((*tent).expr as *mut Node);
            (*param).paramcollid = exprCollation((*tent).expr as *mut Node);
            (*param).location = -1;

            right_list = lappend(right_list, param as *mut c_void);
        });

        /*
         * We could rely on make_row_comparison_op to complain if the list
         * lengths differ, but we prefer to generate a more specific error
         * message.
         */
        if list_length(left_list) < list_length(right_list) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("subquery has too many columns"),
                parser_errposition(pstate, (*sublink).location)
            );
        }
        if list_length(left_list) > list_length(right_list) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("subquery has too few columns"),
                parser_errposition(pstate, (*sublink).location)
            );
        }

        /*
         * Identify the combining operator(s) and generate a suitable
         * row-comparison expression.
         */
        (*sublink).testexpr = make_row_comparison_op(
            pstate,
            (*sublink).operName,
            left_list,
            right_list,
            (*sublink).location,
        );
    }

    result
}

/*
 * transformArrayExpr
 *
 * If the caller specifies the target type, the resulting array will
 * be of exactly that type.  Otherwise we try to infer a common type
 * for the elements using select_common_type().
 */
unsafe fn transformArrayExpr(
    pstate: *mut ParseState,
    a: *mut A_ArrayExpr,
    mut array_type: Oid,
    mut element_type: Oid,
    typmod: int32,
) -> *mut Node {
    pg_func!(transformArrayExpr);
    let newa: *mut ArrayExpr = makeNode::<ArrayExpr>(T_ArrayExpr);
    let mut newelems: *mut List = NIL;
    let mut newcoercedelems: *mut List = NIL;
    let mut element: *mut ListCell;
    let coerce_type: Oid;
    let coerce_hard: bool;

    /*
     * Transform the element expressions
     *
     * Assume that the array is one-dimensional unless we find an array-type
     * element expression.
     */
    (*newa).multidims = false;
    foreach!(element, (*a).elements, {
        let e: *mut Node = *lfirst(element) as *mut Node;
        let newe: *mut Node;

        /*
         * If an element is itself an A_ArrayExpr, recurse directly so that we
         * can pass down any target type we were given.
         */
        if IsA(e, T_A_ArrayExpr) {
            newe = transformArrayExpr(
                pstate,
                e as *mut A_ArrayExpr,
                array_type,
                element_type,
                typmod,
            );
            /* we certainly have an array here */
            Assert!(array_type == InvalidOid || array_type == exprType(newe));
            (*newa).multidims = true;
        } else {
            newe = transformExprRecurse(pstate, e);

            /*
             * Check for sub-array expressions, if we haven't already found
             * one.  Note we don't accept domain-over-array as a sub-array,
             * nor int2vector nor oidvector; those have constraints that don't
             * map well to being treated as a sub-array.
             */
            if !(*newa).multidims {
                let newetype: Oid = exprType(newe);

                if newetype != INT2VECTOROID as Oid
                    && newetype != OIDVECTOROID as Oid
                    && type_is_array(newetype)
                {
                    (*newa).multidims = true;
                }
            }
        }

        newelems = lappend(newelems, newe as *mut c_void);
    });

    /*
     * Select a target type for the elements.
     *
     * If we haven't been given a target array type, we must try to deduce a
     * common type based on the types of the individual elements present.
     */
    if OidIsValid(array_type) {
        /* Caller must ensure array_type matches element_type */
        Assert!(OidIsValid(element_type));
        coerce_type = if (*newa).multidims {
            array_type
        } else {
            element_type
        };
        coerce_hard = true;
    } else {
        /* Can't handle an empty array without a target type */
        if newelems == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDETERMINATE_DATATYPE),
                errmsg!("cannot determine type of empty array"),
                errhint!("Explicitly cast to the desired type, for example ARRAY[]::integer[]."),
                parser_errposition(pstate, (*a).location)
            );
        }

        /* Select a common type for the elements */
        coerce_type = select_common_type(pstate, newelems, c"ARRAY".as_ptr(), null_mut());

        if (*newa).multidims {
            array_type = coerce_type;
            element_type = get_element_type(array_type);
            if !OidIsValid(element_type) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "could not find element type for data type %s",
                        format_type_be(array_type)
                    ),
                    parser_errposition(pstate, (*a).location)
                );
            }
        } else {
            element_type = coerce_type;
            array_type = get_array_type(element_type);
            if !OidIsValid(array_type) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "could not find array type for data type %s",
                        format_type_be(element_type)
                    ),
                    parser_errposition(pstate, (*a).location)
                );
            }
        }
        coerce_hard = false;
    }

    /*
     * Coerce elements to target type
     *
     * If the array has been explicitly cast, then the elements are in turn
     * explicitly coerced.
     *
     * If the array's type was merely derived from the common type of its
     * elements, then the elements are implicitly coerced to the common type.
     * This is consistent with other uses of select_common_type().
     */
    foreach!(element, newelems, {
        let e: *mut Node = *lfirst(element) as *mut Node;
        let newe: *mut Node;

        if coerce_hard {
            newe = coerce_to_target_type(
                pstate,
                e,
                exprType(e),
                coerce_type,
                typmod,
                COERCION_EXPLICIT,
                COERCE_EXPLICIT_CAST,
                -1,
            );
            if newe.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CANNOT_COERCE),
                    errmsg!(
                        "cannot cast type %s to %s",
                        format_type_be(exprType(e)),
                        format_type_be(coerce_type)
                    ),
                    parser_errposition(pstate, exprLocation(e))
                );
            }
        } else {
            newe = coerce_to_common_type(pstate, e, coerce_type, c"ARRAY".as_ptr());
        }
        newcoercedelems = lappend(newcoercedelems, newe as *mut c_void);
    });

    (*newa).array_typeid = array_type;
    /* array_collid will be set by parse_collate.c */
    (*newa).element_typeid = element_type;
    (*newa).elements = newcoercedelems;
    (*newa).list_start = (*a).list_start;
    (*newa).list_end = (*a).list_end;
    (*newa).location = (*a).location;

    newa as *mut Node
}

unsafe fn transformRowExpr(
    pstate: *mut ParseState,
    r: *mut RowExpr,
    allowDefault: bool,
) -> *mut Node {
    pg_func!(transformRowExpr);
    let newr: *mut RowExpr;
    let mut fname: [c_char; 16] = [0; 16];
    let mut fnum: c_int;

    newr = makeNode::<RowExpr>(T_RowExpr);

    /* Transform the field expressions */
    (*newr).args = transformExpressionList(pstate, (*r).args, (*pstate).p_expr_kind, allowDefault);

    /* Disallow more columns than will fit in a tuple */
    if list_length((*newr).args) > MaxTupleAttributeNumber as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "ROW expressions can have at most %d entries",
                MaxTupleAttributeNumber as c_int
            ),
            parser_errposition(pstate, (*r).location)
        );
    }

    /* Barring later casting, we consider the type RECORD */
    (*newr).row_typeid = RECORDOID as Oid;
    (*newr).row_format = COERCE_IMPLICIT_CAST;

    /* ROW() has anonymous columns, so invent some field names */
    (*newr).colnames = NIL;
    fnum = 1;
    while fnum <= list_length((*newr).args) {
        snprintf!(fname.as_mut_ptr(), size_of::<[c_char; 16]>(), "f%d", fnum);
        (*newr).colnames = lappend(
            (*newr).colnames,
            makeString(pstrdup(fname.as_ptr())) as *mut c_void,
        );
        fnum += 1;
    }

    (*newr).location = (*r).location;

    newr as *mut Node
}

unsafe fn transformCoalesceExpr(pstate: *mut ParseState, c: *mut CoalesceExpr) -> *mut Node {
    pg_func!(transformCoalesceExpr);
    let newc: *mut CoalesceExpr = makeNode::<CoalesceExpr>(T_CoalesceExpr);
    let last_srf: *mut Node = (*pstate).p_last_srf;
    let mut newargs: *mut List = NIL;
    let mut newcoercedargs: *mut List = NIL;
    let mut args: *mut ListCell;

    foreach!(args, (*c).args, {
        let e: *mut Node = *lfirst(args) as *mut Node;
        let newe: *mut Node;

        newe = transformExprRecurse(pstate, e);
        newargs = lappend(newargs, newe as *mut c_void);
    });

    (*newc).coalescetype = select_common_type(pstate, newargs, c"COALESCE".as_ptr(), null_mut());
    /* coalescecollid will be set by parse_collate.c */

    /* Convert arguments if necessary */
    foreach!(args, newargs, {
        let e: *mut Node = *lfirst(args) as *mut Node;
        let newe: *mut Node;

        newe = coerce_to_common_type(pstate, e, (*newc).coalescetype, c"COALESCE".as_ptr());
        newcoercedargs = lappend(newcoercedargs, newe as *mut c_void);
    });

    /* if any subexpression contained a SRF, complain */
    if (*pstate).p_last_srf != last_srf {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /* translator: %s is name of a SQL construct, eg GROUP BY */
            errmsg!(
                "set-returning functions are not allowed in %s",
                c"COALESCE".as_ptr()
            ),
            errhint!(
                "You might be able to move the set-returning function into a LATERAL FROM item."
            ),
            parser_errposition(pstate, exprLocation((*pstate).p_last_srf))
        );
    }

    (*newc).args = newcoercedargs;
    (*newc).location = (*c).location;
    newc as *mut Node
}

unsafe fn transformMinMaxExpr(pstate: *mut ParseState, m: *mut MinMaxExpr) -> *mut Node {
    let newm: *mut MinMaxExpr = makeNode::<MinMaxExpr>(T_MinMaxExpr);
    let mut newargs: *mut List = NIL;
    let mut newcoercedargs: *mut List = NIL;
    let funcname: *const c_char = if (*m).op == IS_GREATEST {
        c"GREATEST".as_ptr()
    } else {
        c"LEAST".as_ptr()
    };
    let mut args: *mut ListCell;

    (*newm).op = (*m).op;
    foreach!(args, (*m).args, {
        let e: *mut Node = *lfirst(args) as *mut Node;
        let newe: *mut Node;

        newe = transformExprRecurse(pstate, e);
        newargs = lappend(newargs, newe as *mut c_void);
    });

    (*newm).minmaxtype = select_common_type(pstate, newargs, funcname, null_mut());
    /* minmaxcollid and inputcollid will be set by parse_collate.c */

    /* Convert arguments if necessary */
    foreach!(args, newargs, {
        let e: *mut Node = *lfirst(args) as *mut Node;
        let newe: *mut Node;

        newe = coerce_to_common_type(pstate, e, (*newm).minmaxtype, funcname);
        newcoercedargs = lappend(newcoercedargs, newe as *mut c_void);
    });

    (*newm).args = newcoercedargs;
    (*newm).location = (*m).location;
    newm as *mut Node
}

#[allow(unused_variables)] /* pstate is unused, as in the C */
unsafe fn transformSQLValueFunction(
    pstate: *mut ParseState,
    svf: *mut SQLValueFunction,
) -> *mut Node {
    /*
     * All we need to do is insert the correct result type and (where needed)
     * validate the typmod, so we just modify the node in-place.
     */
    match (*svf).op {
        SVFOP_CURRENT_DATE => {
            (*svf).type_ = DATEOID as Oid;
        }
        SVFOP_CURRENT_TIME => {
            (*svf).type_ = TIMETZOID as Oid;
        }
        SVFOP_CURRENT_TIME_N => {
            (*svf).type_ = TIMETZOID as Oid;
            (*svf).typmod = anytime_typmod_check(true, (*svf).typmod);
        }
        SVFOP_CURRENT_TIMESTAMP => {
            (*svf).type_ = TIMESTAMPTZOID as Oid;
        }
        SVFOP_CURRENT_TIMESTAMP_N => {
            (*svf).type_ = TIMESTAMPTZOID as Oid;
            (*svf).typmod = anytimestamp_typmod_check(true, (*svf).typmod);
        }
        SVFOP_LOCALTIME => {
            (*svf).type_ = TIMEOID as Oid;
        }
        SVFOP_LOCALTIME_N => {
            (*svf).type_ = TIMEOID as Oid;
            (*svf).typmod = anytime_typmod_check(false, (*svf).typmod);
        }
        SVFOP_LOCALTIMESTAMP => {
            (*svf).type_ = TIMESTAMPOID as Oid;
        }
        SVFOP_LOCALTIMESTAMP_N => {
            (*svf).type_ = TIMESTAMPOID as Oid;
            (*svf).typmod = anytimestamp_typmod_check(false, (*svf).typmod);
        }
        SVFOP_CURRENT_ROLE
        | SVFOP_CURRENT_USER
        | SVFOP_USER
        | SVFOP_SESSION_USER
        | SVFOP_CURRENT_CATALOG
        | SVFOP_CURRENT_SCHEMA => {
            (*svf).type_ = NAMEOID as Oid;
        }
        /* the C switch has no default: other values change nothing */
        _ => {}
    }

    svf as *mut Node
}

unsafe fn transformXmlExpr(pstate: *mut ParseState, x: *mut XmlExpr) -> *mut Node {
    pg_func!(transformXmlExpr);
    let newx: *mut XmlExpr;
    let mut lc: *mut ListCell;
    let mut i: c_int;

    newx = makeNode::<XmlExpr>(T_XmlExpr);
    (*newx).op = (*x).op;
    if !(*x).name.is_null() {
        (*newx).name = map_sql_identifier_to_xml_name((*x).name, false, false);
    } else {
        (*newx).name = null_mut();
    }
    (*newx).xmloption = (*x).xmloption;
    (*newx).type_ = XMLOID as Oid; /* this just marks the node as transformed */
    (*newx).typmod = -1;
    (*newx).location = (*x).location;

    /*
     * gram.y built the named args as a list of ResTarget.  Transform each,
     * and break the names out as a separate list.
     */
    (*newx).named_args = NIL;
    (*newx).arg_names = NIL;

    foreach!(lc, (*x).named_args, {
        let r: *mut ResTarget = lfirst_node::<ResTarget>(T_ResTarget, lc);
        let expr: *mut Node;
        let argname: *mut c_char;

        expr = transformExprRecurse(pstate, (*r).val);

        if !(*r).name.is_null() {
            argname = map_sql_identifier_to_xml_name((*r).name, false, false);
        } else if IsA((*r).val, T_ColumnRef) {
            argname = map_sql_identifier_to_xml_name(FigureColname((*r).val), true, false);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                if (*x).op == IS_XMLELEMENT {
                    errmsg!("unnamed XML attribute value must be a column reference")
                } else {
                    errmsg!("unnamed XML element value must be a column reference")
                },
                parser_errposition(pstate, (*r).location)
            );
            /* argname = NULL;		keep compiler quiet */
        }

        /* reject duplicate argnames in XMLELEMENT only */
        if (*x).op == IS_XMLELEMENT {
            let mut lc2: *mut ListCell;

            foreach!(lc2, (*newx).arg_names, {
                if strcmp(argname, strVal(*lfirst(lc2))) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("XML attribute name \"%s\" appears more than once", argname),
                        parser_errposition(pstate, (*r).location)
                    );
                }
            });
        }

        (*newx).named_args = lappend((*newx).named_args, expr as *mut c_void);
        (*newx).arg_names = lappend((*newx).arg_names, makeString(argname) as *mut c_void);
    });

    /* The other arguments are of varying types depending on the function */
    (*newx).args = NIL;
    i = 0;
    foreach!(lc, (*x).args, {
        let e: *mut Node = *lfirst(lc) as *mut Node;
        let mut newe: *mut Node;

        newe = transformExprRecurse(pstate, e);
        match (*x).op {
            IS_XMLCONCAT => {
                newe = coerce_to_specific_type(pstate, newe, XMLOID as Oid, c"XMLCONCAT".as_ptr());
            }
            IS_XMLELEMENT => { /* no coercion necessary */ }
            IS_XMLFOREST => {
                newe = coerce_to_specific_type(pstate, newe, XMLOID as Oid, c"XMLFOREST".as_ptr());
            }
            IS_XMLPARSE => {
                if i == 0 {
                    newe =
                        coerce_to_specific_type(pstate, newe, TEXTOID as Oid, c"XMLPARSE".as_ptr());
                } else {
                    newe = coerce_to_boolean(pstate, newe, c"XMLPARSE".as_ptr());
                }
            }
            IS_XMLPI => {
                newe = coerce_to_specific_type(pstate, newe, TEXTOID as Oid, c"XMLPI".as_ptr());
            }
            IS_XMLROOT => {
                if i == 0 {
                    newe =
                        coerce_to_specific_type(pstate, newe, XMLOID as Oid, c"XMLROOT".as_ptr());
                } else if i == 1 {
                    newe =
                        coerce_to_specific_type(pstate, newe, TEXTOID as Oid, c"XMLROOT".as_ptr());
                } else {
                    newe =
                        coerce_to_specific_type(pstate, newe, INT4OID as Oid, c"XMLROOT".as_ptr());
                }
            }
            IS_XMLSERIALIZE => {
                /* not handled here */
                Assert!(false);
            }
            IS_DOCUMENT => {
                newe =
                    coerce_to_specific_type(pstate, newe, XMLOID as Oid, c"IS DOCUMENT".as_ptr());
            }
            /* the C switch has no default */
            _ => {}
        }
        (*newx).args = lappend((*newx).args, newe as *mut c_void);
        i += 1;
    });

    newx as *mut Node
}

unsafe fn transformXmlSerialize(pstate: *mut ParseState, xs: *mut XmlSerialize) -> *mut Node {
    pg_func!(transformXmlSerialize);
    let result: *mut Node;
    let xexpr: *mut XmlExpr;
    let mut targetType: Oid = InvalidOid;
    let mut targetTypmod: int32 = 0;

    xexpr = makeNode::<XmlExpr>(T_XmlExpr);
    (*xexpr).op = IS_XMLSERIALIZE;
    (*xexpr).args = list_make1(coerce_to_specific_type(
        pstate,
        transformExprRecurse(pstate, (*xs).expr),
        XMLOID as Oid,
        c"XMLSERIALIZE".as_ptr(),
    ));

    typenameTypeIdAndMod(
        pstate,
        (*xs).typeName,
        &raw mut targetType,
        &raw mut targetTypmod,
    );

    (*xexpr).xmloption = (*xs).xmloption;
    (*xexpr).indent = (*xs).indent;
    (*xexpr).location = (*xs).location;
    /* We actually only need these to be able to parse back the expression. */
    (*xexpr).type_ = targetType;
    (*xexpr).typmod = targetTypmod;

    /*
     * The actual target type is determined this way.  SQL allows char and
     * varchar as target types.  We allow anything that can be cast implicitly
     * from text.  This way, user-defined text-like data types automatically
     * fit in.
     */
    result = coerce_to_target_type(
        pstate,
        xexpr as *mut Node,
        TEXTOID as Oid,
        targetType,
        targetTypmod,
        COERCION_IMPLICIT,
        COERCE_IMPLICIT_CAST,
        -1,
    );
    if result.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CANNOT_COERCE),
            errmsg!(
                "cannot cast XMLSERIALIZE result to %s",
                format_type_be(targetType)
            ),
            parser_errposition(pstate, (*xexpr).location)
        );
    }
    result
}

unsafe fn transformBooleanTest(pstate: *mut ParseState, b: *mut BooleanTest) -> *mut Node {
    pg_func!(transformBooleanTest);
    let clausename: *const c_char;

    match (*b).booltesttype {
        IS_TRUE => {
            clausename = c"IS TRUE".as_ptr();
        }
        IS_NOT_TRUE => {
            clausename = c"IS NOT TRUE".as_ptr();
        }
        IS_FALSE => {
            clausename = c"IS FALSE".as_ptr();
        }
        IS_NOT_FALSE => {
            clausename = c"IS NOT FALSE".as_ptr();
        }
        IS_UNKNOWN => {
            clausename = c"IS UNKNOWN".as_ptr();
        }
        IS_NOT_UNKNOWN => {
            clausename = c"IS NOT UNKNOWN".as_ptr();
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized booltesttype: %d",
                (*b).booltesttype as c_int
            );
            /* clausename = NULL;	keep compiler quiet */
        }
    }

    (*b).arg = transformExprRecurse(pstate, (*b).arg as *mut Node) as *mut Expr;

    (*b).arg = coerce_to_boolean(pstate, (*b).arg as *mut Node, clausename) as *mut Expr;

    b as *mut Node
}

unsafe fn transformCurrentOfExpr(pstate: *mut ParseState, cexpr: *mut CurrentOfExpr) -> *mut Node {
    /* CURRENT OF can only appear at top level of UPDATE/DELETE */
    Assert!(!(*pstate).p_target_nsitem.is_null());
    (*cexpr).cvarno = (*(*pstate).p_target_nsitem).p_rtindex as Index;

    /*
     * Check to see if the cursor name matches a parameter of type REFCURSOR.
     * If so, replace the raw name reference with a parameter reference. (This
     * is a hack for the convenience of plpgsql.)
     */
    if !(*cexpr).cursor_name.is_null() {
        /* in case already transformed */
        let cref: *mut ColumnRef = makeNode::<ColumnRef>(T_ColumnRef);
        let mut node: *mut Node = null_mut();

        /* Build an unqualified ColumnRef with the given name */
        (*cref).fields = list_make1(makeString((*cexpr).cursor_name));
        (*cref).location = -1;

        /* See if there is a translation available from a parser hook */
        if (*pstate).p_pre_columnref_hook.is_some() {
            node = (*pstate).p_pre_columnref_hook.unwrap_unchecked()(pstate, cref);
        }
        if node.is_null() && (*pstate).p_post_columnref_hook.is_some() {
            node = (*pstate).p_post_columnref_hook.unwrap_unchecked()(pstate, cref, null_mut());
        }

        /*
         * XXX Should we throw an error if we get a translation that isn't a
         * refcursor Param?  For now it seems best to silently ignore false
         * matches.
         */
        if !node.is_null() && IsA(node, T_Param) {
            let p: *mut Param = node as *mut Param;

            if (*p).paramkind == PARAM_EXTERN && (*p).paramtype == REFCURSOROID as Oid {
                /* Matches, so convert CURRENT OF to a param reference */
                (*cexpr).cursor_name = null_mut();
                (*cexpr).cursor_param = (*p).paramid;
            }
        }
    }

    cexpr as *mut Node
}

/*
 * Construct a whole-row reference to represent the notation "relation.*".
 */
unsafe fn transformWholeRowRef(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    sublevels_up: c_int,
    location: c_int,
) -> *mut Node {
    /*
     * Build the appropriate referencing node.  Normally this can be a
     * whole-row Var, but if the nsitem is a JOIN USING alias then it contains
     * only a subset of the columns of the underlying join RTE, so that will
     * not work.  Instead we immediately expand the reference into a RowExpr.
     * Since the JOIN USING's common columns are fully determined at this
     * point, there seems no harm in expanding it now rather than during
     * planning.
     *
     * Note that if the nsitem is an OLD/NEW alias for the target RTE (as can
     * appear in a RETURNING list), its alias won't match the target RTE's
     * alias, but we still want to make a whole-row Var here rather than a
     * RowExpr, for consistency with direct references to the target RTE, and
     * so that any dropped columns are handled correctly.  Thus we also check
     * p_returning_type here.
     *
     * Note that if the RTE is a function returning scalar, we create just a
     * plain reference to the function value, not a composite containing a
     * single column.  This is pretty inconsistent at first sight, but it's
     * what we've done historically.  One argument for it is that "rel" and
     * "rel.*" mean the same thing for composite relations, so why not for
     * scalar functions...
     */
    if (*nsitem).p_names == (*(*nsitem).p_rte).eref
        || (*nsitem).p_returning_type != VAR_RETURNING_DEFAULT
    {
        let result: *mut Var;

        result = makeWholeRowVar(
            (*nsitem).p_rte,
            (*nsitem).p_rtindex,
            sublevels_up as Index,
            true,
        );

        /* mark Var for RETURNING OLD/NEW, as necessary */
        (*result).varreturningtype = (*nsitem).p_returning_type;

        /* location is not filled in by makeWholeRowVar */
        (*result).location = location;

        /* mark Var if it's nulled by any outer joins */
        markNullableIfNeeded(pstate, result);

        /* mark relation as requiring whole-row SELECT access */
        markVarForSelectPriv(pstate, result);

        result as *mut Node
    } else {
        let rowexpr: *mut RowExpr;
        let mut fields: *mut List = NIL;

        /*
         * We want only as many columns as are listed in p_names->colnames,
         * and we should use those names not whatever possibly-aliased names
         * are in the RTE.  We needn't worry about marking the RTE for SELECT
         * access, as the common columns are surely so marked already.
         */
        expandRTE(
            (*nsitem).p_rte,
            (*nsitem).p_rtindex,
            sublevels_up,
            (*nsitem).p_returning_type,
            location,
            false,
            null_mut(),
            &raw mut fields,
        );
        rowexpr = makeNode::<RowExpr>(T_RowExpr);
        (*rowexpr).args = list_truncate(fields, list_length((*(*nsitem).p_names).colnames));
        (*rowexpr).row_typeid = RECORDOID as Oid;
        (*rowexpr).row_format = COERCE_IMPLICIT_CAST;
        (*rowexpr).colnames = copyObject((*(*nsitem).p_names).colnames);
        (*rowexpr).location = location;

        /* XXX we ought to mark the row as possibly nullable */

        rowexpr as *mut Node
    }
}

/*
 * Handle an explicit CAST construct.
 *
 * Transform the argument, look up the type name, and apply any necessary
 * coercion function(s).
 */
unsafe fn transformTypeCast(pstate: *mut ParseState, tc: *mut TypeCast) -> *mut Node {
    pg_func!(transformTypeCast);
    let result: *mut Node;
    let arg: *mut Node = (*tc).arg;
    let expr: *mut Node;
    let inputType: Oid;
    let mut targetType: Oid = InvalidOid;
    let mut targetTypmod: int32 = 0;
    let mut location: c_int;

    /* Look up the type name first */
    typenameTypeIdAndMod(
        pstate,
        (*tc).typeName,
        &raw mut targetType,
        &raw mut targetTypmod,
    );

    /*
     * If the subject of the typecast is an ARRAY[] construct and the target
     * type is an array type, we invoke transformArrayExpr() directly so that
     * we can pass down the type information.  This avoids some cases where
     * transformArrayExpr() might not infer the correct type.  Otherwise, just
     * transform the argument normally.
     */
    if IsA(arg, T_A_ArrayExpr) {
        let targetBaseType: Oid;
        let mut targetBaseTypmod: int32;
        let elementType: Oid;

        /*
         * If target is a domain over array, work with the base array type
         * here.  Below, we'll cast the array type to the domain.  In the
         * usual case that the target is not a domain, the remaining steps
         * will be a no-op.
         */
        targetBaseTypmod = targetTypmod;
        targetBaseType = getBaseTypeAndTypmod(targetType, &raw mut targetBaseTypmod);
        elementType = get_element_type(targetBaseType);
        if OidIsValid(elementType) {
            expr = transformArrayExpr(
                pstate,
                arg as *mut A_ArrayExpr,
                targetBaseType,
                elementType,
                targetBaseTypmod,
            );
        } else {
            expr = transformExprRecurse(pstate, arg);
        }
    } else {
        expr = transformExprRecurse(pstate, arg);
    }

    inputType = exprType(expr);
    if inputType == InvalidOid {
        return expr; /* do nothing if NULL input */
    }

    /*
     * Location of the coercion is preferentially the location of the :: or
     * CAST symbol, but if there is none then use the location of the type
     * name (this can happen in TypeName 'string' syntax, for instance).
     */
    location = (*tc).location;
    if location < 0 {
        location = (*(*tc).typeName).location;
    }

    result = coerce_to_target_type(
        pstate,
        expr,
        inputType,
        targetType,
        targetTypmod,
        COERCION_EXPLICIT,
        COERCE_EXPLICIT_CAST,
        location,
    );
    if result.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CANNOT_COERCE),
            errmsg!(
                "cannot cast type %s to %s",
                format_type_be(inputType),
                format_type_be(targetType)
            ),
            parser_coercion_errposition(pstate, location, expr)
        );
    }

    result
}

/*
 * Handle an explicit COLLATE clause.
 *
 * Transform the argument, and look up the collation name.
 */
unsafe fn transformCollateClause(pstate: *mut ParseState, c: *mut CollateClause) -> *mut Node {
    pg_func!(transformCollateClause);
    let newc: *mut CollateExpr;
    let argtype: Oid;

    newc = makeNode::<CollateExpr>(T_CollateExpr);
    (*newc).arg = transformExprRecurse(pstate, (*c).arg) as *mut Expr;

    argtype = exprType((*newc).arg as *mut Node);

    /*
     * The unknown type is not collatable, but coerce_type() takes care of it
     * separately, so we'll let it go here.
     */
    if !type_is_collatable(argtype) && argtype != UNKNOWNOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "collations are not supported by type %s",
                format_type_be(argtype)
            ),
            parser_errposition(pstate, (*c).location)
        );
    }

    (*newc).collOid = LookupCollation(pstate, (*c).collname, (*c).location);
    (*newc).location = (*c).location;

    newc as *mut Node
}

/*
 * Transform a "row compare-op row" construct
 *
 * The inputs are lists of already-transformed expressions.
 * As with coerce_type, pstate may be NULL if no special unknown-Param
 * processing is wanted.
 *
 * The output may be a single OpExpr, an AND or OR combination of OpExprs,
 * or a RowCompareExpr.  In all cases it is guaranteed to return boolean.
 * The AND, OR, and RowCompareExpr cases further imply things about the
 * behavior of the operators (ie, they behave as =, <>, or < <= > >=).
 */
unsafe fn make_row_comparison_op(
    pstate: *mut ParseState,
    opname: *mut List,
    mut largs: *mut List,
    mut rargs: *mut List,
    location: c_int,
) -> *mut Node {
    pg_func!(make_row_comparison_op);
    let rcexpr: *mut RowCompareExpr;
    let cmptype: CompareType;
    let mut opexprs: *mut List;
    let mut opnos: *mut List;
    let mut opfamilies: *mut List;
    let mut l: *mut ListCell;
    let mut r: *mut ListCell;
    let opinfo_lists: *mut *mut List;
    let mut cmptypes: *mut Bitmapset;
    let nopers: c_int;
    let mut i: c_int;

    nopers = list_length(largs);
    if nopers != list_length(rargs) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("unequal number of entries in row expressions"),
            parser_errposition(pstate, location)
        );
    }

    /*
     * We can't compare zero-length rows because there is no principled basis
     * for figuring out what the operator is.
     */
    if nopers == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot compare rows of zero length"),
            parser_errposition(pstate, location)
        );
    }

    /*
     * Identify all the pairwise operators, using make_op so that behavior is
     * the same as in the simple scalar case.
     */
    opexprs = NIL;
    forboth!(l, largs, r, rargs, {
        let larg: *mut Node = *lfirst(l) as *mut Node;
        let rarg: *mut Node = *lfirst(r) as *mut Node;
        let cmp: *mut OpExpr;

        cmp = castNode::<OpExpr, Expr>(
            T_OpExpr,
            make_op(pstate, opname, larg, rarg, (*pstate).p_last_srf, location),
        );

        /*
         * We don't use coerce_to_boolean here because we insist on the
         * operator yielding boolean directly, not via coercion.  If it
         * doesn't yield bool it won't be in any index opfamilies...
         */
        if (*cmp).opresulttype != BOOLOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "row comparison operator must yield type boolean, not type %s",
                    format_type_be((*cmp).opresulttype)
                ),
                parser_errposition(pstate, location)
            );
        }
        if expression_returns_set(cmp as *mut Node) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("row comparison operator must not return a set"),
                parser_errposition(pstate, location)
            );
        }
        opexprs = lappend(opexprs, cmp as *mut c_void);
    });

    /*
     * If rows are length 1, just return the single operator.  In this case we
     * don't insist on identifying btree semantics for the operator (but we
     * still require it to return boolean).
     */
    if nopers == 1 {
        return *linitial(opexprs) as *mut Node;
    }

    /*
     * Now we must determine which row comparison semantics (= <> < <= > >=)
     * apply to this set of operators.  We look for opfamilies containing the
     * operators, and see which interpretations (cmptypes) exist for each
     * operator.
     */
    opinfo_lists = palloc_array::<*mut List>(nopers as Size);
    cmptypes = null_mut();
    i = 0;
    foreach!(l, opexprs, {
        let opno: Oid = (*(*lfirst(l) as *mut OpExpr)).opno;
        let mut this_cmptypes: *mut Bitmapset;
        let mut j: *mut ListCell;

        *opinfo_lists.offset(i as isize) = get_op_index_interpretation(opno);

        /*
         * convert comparison types into a Bitmapset to make the intersection
         * calculation easy.
         */
        this_cmptypes = null_mut();
        foreach!(j, *opinfo_lists.offset(i as isize), {
            let opinfo: *mut OpIndexInterpretation = *lfirst(j) as *mut OpIndexInterpretation;

            this_cmptypes = bms_add_member(this_cmptypes, (*opinfo).cmptype as c_int);
        });
        if i == 0 {
            cmptypes = this_cmptypes;
        } else {
            cmptypes = bms_int_members(cmptypes, this_cmptypes);
        }
        i += 1;
    });

    /*
     * If there are multiple common interpretations, we may use any one of
     * them ... this coding arbitrarily picks the lowest comparison type
     * number.
     */
    i = bms_next_member(cmptypes, -1);
    if i < 0 {
        /* No common interpretation, so fail */
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "could not determine interpretation of row comparison operator %s",
                strVal(*llast(opname))
            ),
            errhint!("Row comparison operators must be associated with btree operator families."),
            parser_errposition(pstate, location)
        );
    }
    cmptype = i as CompareType;

    /*
     * For = and <> cases, we just combine the pairwise operators with AND or
     * OR respectively.
     */
    if cmptype == COMPARE_EQ {
        return makeBoolExpr(AND_EXPR, opexprs, location) as *mut Node;
    }
    if cmptype == COMPARE_NE {
        return makeBoolExpr(OR_EXPR, opexprs, location) as *mut Node;
    }

    /*
     * Otherwise we need to choose exactly which opfamily to associate with
     * each operator.
     */
    opfamilies = NIL;
    i = 0;
    while i < nopers {
        let mut opfamily: Oid = InvalidOid;
        let mut j: *mut ListCell;

        foreach!(j, *opinfo_lists.offset(i as isize), {
            let opinfo: *mut OpIndexInterpretation = *lfirst(j) as *mut OpIndexInterpretation;

            if (*opinfo).cmptype == cmptype {
                opfamily = (*opinfo).opfamily_id;
                break;
            }
        });
        if OidIsValid(opfamily) {
            opfamilies = lappend_oid(opfamilies, opfamily);
        } else {
            /* should not happen */
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "could not determine interpretation of row comparison operator %s",
                    strVal(*llast(opname))
                ),
                errdetail!("There are multiple equally-plausible candidates."),
                parser_errposition(pstate, location)
            );
        }
        i += 1;
    }

    /*
     * Now deconstruct the OpExprs and create a RowCompareExpr.
     *
     * Note: can't just reuse the passed largs/rargs lists, because of
     * possibility that make_op inserted coercion operations.
     */
    opnos = NIL;
    largs = NIL;
    rargs = NIL;
    foreach!(l, opexprs, {
        let cmp: *mut OpExpr = *lfirst(l) as *mut OpExpr;

        opnos = lappend_oid(opnos, (*cmp).opno);
        largs = lappend(largs, *linitial((*cmp).args));
        rargs = lappend(rargs, *lsecond((*cmp).args));
    });

    rcexpr = makeNode::<RowCompareExpr>(T_RowCompareExpr);
    (*rcexpr).cmptype = cmptype;
    (*rcexpr).opnos = opnos;
    (*rcexpr).opfamilies = opfamilies;
    (*rcexpr).inputcollids = NIL; /* assign_expr_collations will fix this */
    (*rcexpr).largs = largs;
    (*rcexpr).rargs = rargs;

    rcexpr as *mut Node
}

/*
 * Transform a "row IS DISTINCT FROM row" construct
 *
 * The input RowExprs are already transformed
 */
unsafe fn make_row_distinct_op(
    pstate: *mut ParseState,
    opname: *mut List,
    lrow: *mut RowExpr,
    rrow: *mut RowExpr,
    location: c_int,
) -> *mut Node {
    pg_func!(make_row_distinct_op);
    let mut result: *mut Node = null_mut();
    let largs: *mut List = (*lrow).args;
    let rargs: *mut List = (*rrow).args;
    let mut l: *mut ListCell;
    let mut r: *mut ListCell;

    if list_length(largs) != list_length(rargs) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("unequal number of entries in row expressions"),
            parser_errposition(pstate, location)
        );
    }

    forboth!(l, largs, r, rargs, {
        let larg: *mut Node = *lfirst(l) as *mut Node;
        let rarg: *mut Node = *lfirst(r) as *mut Node;
        let cmp: *mut Node;

        cmp = make_distinct_op(pstate, opname, larg, rarg, location) as *mut Node;
        if result.is_null() {
            result = cmp;
        } else {
            result = makeBoolExpr(OR_EXPR, list_make2(result, cmp), location) as *mut Node;
        }
    });

    if result.is_null() {
        /* zero-length rows?  Generate constant FALSE */
        result = makeBoolConst(false, false);
    }

    result
}

/*
 * make the node for an IS DISTINCT FROM operator
 */
unsafe fn make_distinct_op(
    pstate: *mut ParseState,
    opname: *mut List,
    ltree: *mut Node,
    rtree: *mut Node,
    location: c_int,
) -> *mut Expr {
    pg_func!(make_distinct_op);
    let result: *mut Expr;

    result = make_op(pstate, opname, ltree, rtree, (*pstate).p_last_srf, location);
    if (*(result as *mut OpExpr)).opresulttype != BOOLOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            /* translator: %s is name of a SQL construct, eg NULLIF */
            errmsg!(
                "%s requires = operator to yield boolean",
                c"IS DISTINCT FROM".as_ptr()
            ),
            parser_errposition(pstate, location)
        );
    }
    if (*(result as *mut OpExpr)).opretset {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            /* translator: %s is name of a SQL construct, eg NULLIF */
            errmsg!("%s must not return a set", c"IS DISTINCT FROM".as_ptr()),
            parser_errposition(pstate, location)
        );
    }

    /*
     * We rely on DistinctExpr and OpExpr being same struct
     */
    NodeSetTag(result, T_DistinctExpr);

    result
}

/*
 * Produce a NullTest node from an IS [NOT] DISTINCT FROM NULL construct
 *
 * "arg" is the untransformed other argument
 */
unsafe fn make_nulltest_from_distinct(
    pstate: *mut ParseState,
    distincta: *mut A_Expr,
    arg: *mut Node,
) -> *mut Node {
    let nt: *mut NullTest = makeNode::<NullTest>(T_NullTest);

    (*nt).arg = transformExprRecurse(pstate, arg) as *mut Expr;
    /* the argument can be any type, so don't coerce it */
    if (*distincta).kind == AEXPR_NOT_DISTINCT {
        (*nt).nulltesttype = IS_NULL;
    } else {
        (*nt).nulltesttype = IS_NOT_NULL;
    }
    /* argisrow = false is correct whether or not arg is composite */
    (*nt).argisrow = false;
    (*nt).location = (*distincta).location;
    nt as *mut Node
}

/*
 * Produce a string identifying an expression by kind.
 *
 * Note: when practical, use a simple SQL keyword for the result.  If that
 * doesn't work well, check call sites to see whether custom error message
 * strings are required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParseExprKindName(exprKind: ParseExprKind) -> *const c_char {
    match exprKind {
        EXPR_KIND_NONE => {
            return c"invalid expression context".as_ptr();
        }
        EXPR_KIND_OTHER => {
            return c"extension expression".as_ptr();
        }
        EXPR_KIND_JOIN_ON => {
            return c"JOIN/ON".as_ptr();
        }
        EXPR_KIND_JOIN_USING => {
            return c"JOIN/USING".as_ptr();
        }
        EXPR_KIND_FROM_SUBSELECT => {
            return c"sub-SELECT in FROM".as_ptr();
        }
        EXPR_KIND_FROM_FUNCTION => {
            return c"function in FROM".as_ptr();
        }
        EXPR_KIND_WHERE => {
            return c"WHERE".as_ptr();
        }
        EXPR_KIND_POLICY => {
            return c"POLICY".as_ptr();
        }
        EXPR_KIND_HAVING => {
            return c"HAVING".as_ptr();
        }
        EXPR_KIND_FILTER => {
            return c"FILTER".as_ptr();
        }
        EXPR_KIND_WINDOW_PARTITION => {
            return c"window PARTITION BY".as_ptr();
        }
        EXPR_KIND_WINDOW_ORDER => {
            return c"window ORDER BY".as_ptr();
        }
        EXPR_KIND_WINDOW_FRAME_RANGE => {
            return c"window RANGE".as_ptr();
        }
        EXPR_KIND_WINDOW_FRAME_ROWS => {
            return c"window ROWS".as_ptr();
        }
        EXPR_KIND_WINDOW_FRAME_GROUPS => {
            return c"window GROUPS".as_ptr();
        }
        EXPR_KIND_SELECT_TARGET => {
            return c"SELECT".as_ptr();
        }
        EXPR_KIND_INSERT_TARGET => {
            return c"INSERT".as_ptr();
        }
        EXPR_KIND_UPDATE_SOURCE | EXPR_KIND_UPDATE_TARGET => {
            return c"UPDATE".as_ptr();
        }
        EXPR_KIND_MERGE_WHEN => {
            return c"MERGE WHEN".as_ptr();
        }
        EXPR_KIND_GROUP_BY => {
            return c"GROUP BY".as_ptr();
        }
        EXPR_KIND_ORDER_BY => {
            return c"ORDER BY".as_ptr();
        }
        EXPR_KIND_DISTINCT_ON => {
            return c"DISTINCT ON".as_ptr();
        }
        EXPR_KIND_LIMIT => {
            return c"LIMIT".as_ptr();
        }
        EXPR_KIND_OFFSET => {
            return c"OFFSET".as_ptr();
        }
        EXPR_KIND_RETURNING | EXPR_KIND_MERGE_RETURNING => {
            return c"RETURNING".as_ptr();
        }
        EXPR_KIND_VALUES | EXPR_KIND_VALUES_SINGLE => {
            return c"VALUES".as_ptr();
        }
        EXPR_KIND_CHECK_CONSTRAINT | EXPR_KIND_DOMAIN_CHECK => {
            return c"CHECK".as_ptr();
        }
        EXPR_KIND_COLUMN_DEFAULT | EXPR_KIND_FUNCTION_DEFAULT => {
            return c"DEFAULT".as_ptr();
        }
        EXPR_KIND_INDEX_EXPRESSION => {
            return c"index expression".as_ptr();
        }
        EXPR_KIND_INDEX_PREDICATE => {
            return c"index predicate".as_ptr();
        }
        EXPR_KIND_STATS_EXPRESSION => {
            return c"statistics expression".as_ptr();
        }
        EXPR_KIND_ALTER_COL_TRANSFORM => {
            return c"USING".as_ptr();
        }
        EXPR_KIND_EXECUTE_PARAMETER => {
            return c"EXECUTE".as_ptr();
        }
        EXPR_KIND_TRIGGER_WHEN => {
            return c"WHEN".as_ptr();
        }
        EXPR_KIND_PARTITION_BOUND => {
            return c"partition bound".as_ptr();
        }
        EXPR_KIND_PARTITION_EXPRESSION => {
            return c"PARTITION BY".as_ptr();
        }
        EXPR_KIND_CALL_ARGUMENT => {
            return c"CALL".as_ptr();
        }
        EXPR_KIND_COPY_WHERE => {
            return c"WHERE".as_ptr();
        }
        EXPR_KIND_GENERATED_COLUMN => {
            return c"GENERATED AS".as_ptr();
        }
        EXPR_KIND_CYCLE_MARK => {
            return c"CYCLE".as_ptr();
        }

        /*
         * There is intentionally no default: case here, so that the
         * compiler will warn if we add a new ParseExprKind without
         * extending this switch.  If we do see an unrecognized value at
         * runtime, we'll fall through to the "unrecognized" return.
         */
        _ => {}
    }
    c"unrecognized expression kind".as_ptr()
}

/*
 * Make string Const node from JSON encoding name.
 *
 * UTF8 is default encoding.
 */
unsafe fn getJsonEncodingConst(format: *mut JsonFormat) -> *mut Const {
    pg_func!(getJsonEncodingConst);
    let encoding: JsonEncoding;
    let enc: *const c_char;
    let encname: Name = palloc_object::<NameData>();

    if format.is_null()
        || (*format).format_type == JS_FORMAT_DEFAULT
        || (*format).encoding == JS_ENC_DEFAULT
    {
        encoding = JS_ENC_UTF8;
    } else {
        encoding = (*format).encoding;
    }

    match encoding {
        JS_ENC_UTF16 => {
            enc = c"UTF16".as_ptr();
        }
        JS_ENC_UTF32 => {
            enc = c"UTF32".as_ptr();
        }
        JS_ENC_UTF8 => {
            enc = c"UTF8".as_ptr();
        }
        _ => {
            elog!(ERROR, "invalid JSON encoding: %d", encoding as c_int);
        }
    }

    namestrcpy(encname, enc);

    makeConst(
        NAMEOID as Oid,
        -1,
        InvalidOid,
        NAMEDATALEN as c_int,
        NameGetDatum(encname),
        false,
        false,
    )
}

/*
 * Make bytea => text conversion using specified JSON format encoding.
 */
unsafe fn makeJsonByteaToTextConversion(
    expr: *mut Node,
    format: *mut JsonFormat,
    location: c_int,
) -> *mut Node {
    let encoding: *mut Const = getJsonEncodingConst(format);
    let fexpr: *mut FuncExpr = makeFuncExpr(
        F_CONVERT_FROM as Oid,
        TEXTOID as Oid,
        list_make2(expr, encoding),
        InvalidOid,
        InvalidOid,
        COERCE_EXPLICIT_CALL,
    );

    (*fexpr).location = location;

    fexpr as *mut Node
}

/*
 * Transform JSON value expression using specified input JSON format or
 * default format otherwise, coercing to the targettype if needed.
 *
 * Returned expression is either ve->raw_expr coerced to text (if needed) or
 * a JsonValueExpr with formatted_expr set to the coerced copy of raw_expr
 * if the specified format and the targettype requires it.
 */
unsafe fn transformJsonValueExpr(
    pstate: *mut ParseState,
    constructName: *const c_char,
    mut ve: *mut JsonValueExpr,
    default_format: JsonFormatType,
    mut targettype: Oid,
    isarg: bool,
) -> *mut Node {
    pg_func!(transformJsonValueExpr);
    let mut expr: *mut Node = transformExprRecurse(pstate, (*ve).raw_expr as *mut Node);
    let rawexpr: *mut Node;
    let format: JsonFormatType;
    let mut exprtype: Oid;
    let location: c_int;
    let mut typcategory: c_char = 0;
    let mut typispreferred: bool = false;

    if exprType(expr) == UNKNOWNOID as Oid {
        expr = coerce_to_specific_type(pstate, expr, TEXTOID as Oid, constructName);
    }

    rawexpr = expr;
    exprtype = exprType(expr);
    location = exprLocation(expr);

    get_type_category_preferred(exprtype, &raw mut typcategory, &raw mut typispreferred);

    if (*(*ve).format).format_type != JS_FORMAT_DEFAULT {
        if (*(*ve).format).encoding != JS_ENC_DEFAULT && exprtype != BYTEAOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("JSON ENCODING clause is only allowed for bytea input type"),
                parser_errposition(pstate, (*(*ve).format).location)
            );
        }

        if exprtype == JSONOID as Oid || exprtype == JSONBOID as Oid {
            format = JS_FORMAT_DEFAULT; /* do not format json[b] types */
        } else {
            format = (*(*ve).format).format_type;
        }
    } else if isarg {
        /*
         * Special treatment for PASSING arguments.
         *
         * Pass types supported by GetJsonPathVar() / JsonItemFromDatum()
         * directly without converting to json[b].
         */
        match exprtype {
            /* each case label is an int constant converted to Oid */
            t if t == BOOLOID as Oid
                || t == NUMERICOID as Oid
                || t == INT2OID as Oid
                || t == INT4OID as Oid
                || t == INT8OID as Oid
                || t == FLOAT4OID as Oid
                || t == FLOAT8OID as Oid
                || t == TEXTOID as Oid
                || t == VARCHAROID as Oid
                || t == DATEOID as Oid
                || t == TIMEOID as Oid
                || t == TIMETZOID as Oid
                || t == TIMESTAMPOID as Oid
                || t == TIMESTAMPTZOID as Oid =>
            {
                return expr;
            }

            _ => {
                if typcategory as c_int == TYPCATEGORY_STRING as c_int {
                    return expr;
                }
                /* else convert argument to json[b] type */
            }
        }

        format = default_format;
    } else if exprtype == JSONOID as Oid || exprtype == JSONBOID as Oid {
        format = JS_FORMAT_DEFAULT; /* do not format json[b] types */
    } else {
        format = default_format;
    }

    if format != JS_FORMAT_DEFAULT || (OidIsValid(targettype) && exprtype != targettype) {
        let mut coerced: *mut Node;
        let only_allow_cast: bool = OidIsValid(targettype);

        /*
         * PASSING args are handled appropriately by GetJsonPathVar() /
         * JsonItemFromDatum().
         */
        if !isarg
            && !only_allow_cast
            && exprtype != BYTEAOID as Oid
            && typcategory as c_int != TYPCATEGORY_STRING as c_int
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                if (*(*ve).format).format_type == JS_FORMAT_DEFAULT {
                    errmsg!("cannot use non-string types with implicit FORMAT JSON clause")
                } else {
                    errmsg!("cannot use non-string types with explicit FORMAT JSON clause")
                },
                parser_errposition(
                    pstate,
                    if (*(*ve).format).location >= 0 {
                        (*(*ve).format).location
                    } else {
                        location
                    }
                )
            );
        }

        /* Convert encoded JSON text from bytea. */
        if format == JS_FORMAT_JSON && exprtype == BYTEAOID as Oid {
            expr = makeJsonByteaToTextConversion(expr, (*ve).format, location);
            exprtype = TEXTOID as Oid;
        }

        if !OidIsValid(targettype) {
            targettype = if format == JS_FORMAT_JSONB {
                JSONBOID as Oid
            } else {
                JSONOID as Oid
            };
        }

        /* Try to coerce to the target type. */
        coerced = coerce_to_target_type(
            pstate,
            expr,
            exprtype,
            targettype,
            -1,
            COERCION_EXPLICIT,
            COERCE_EXPLICIT_CAST,
            location,
        );

        if coerced.is_null() {
            /* If coercion failed, use to_json()/to_jsonb() functions. */
            let fexpr: *mut FuncExpr;
            let fnoid: Oid;

            /*
             * Though only allow a cast when the target type is specified by
             * the caller.
             */
            if only_allow_cast {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CANNOT_COERCE),
                    errmsg!(
                        "cannot cast type %s to %s",
                        format_type_be(exprtype),
                        format_type_be(targettype)
                    ),
                    parser_errposition(pstate, location)
                );
            }

            fnoid = if targettype == JSONOID as Oid {
                F_TO_JSON as Oid
            } else {
                F_TO_JSONB as Oid
            };
            fexpr = makeFuncExpr(
                fnoid,
                targettype,
                list_make1(expr),
                InvalidOid,
                InvalidOid,
                COERCE_EXPLICIT_CALL,
            );

            (*fexpr).location = location;

            coerced = fexpr as *mut Node;
        }

        if coerced == expr {
            expr = rawexpr;
        } else {
            ve = copyObject(ve);
            (*ve).raw_expr = rawexpr as *mut Expr;
            (*ve).formatted_expr = coerced as *mut Expr;

            expr = ve as *mut Node;
        }
    }

    /* If returning a JsonValueExpr, formatted_expr must have been set. */
    Assert!(
        !IsA(expr, T_JsonValueExpr) || !(*(expr as *mut JsonValueExpr)).formatted_expr.is_null()
    );

    expr
}

/*
 * Checks specified output format for its applicability to the target type.
 */
unsafe fn checkJsonOutputFormat(
    pstate: *mut ParseState,
    format: *const JsonFormat,
    targettype: Oid,
    allow_format_for_non_strings: bool,
) {
    pg_func!(checkJsonOutputFormat);
    if !allow_format_for_non_strings
        && (*format).format_type != JS_FORMAT_DEFAULT
        && (targettype != BYTEAOID as Oid
            && targettype != JSONOID as Oid
            && targettype != JSONBOID as Oid)
    {
        let mut typcategory: c_char = 0;
        let mut typispreferred: bool = false;

        get_type_category_preferred(targettype, &raw mut typcategory, &raw mut typispreferred);

        if typcategory as c_int != TYPCATEGORY_STRING as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                parser_errposition(pstate, (*format).location),
                errmsg!("cannot use JSON format with non-string output types")
            );
        }
    }

    if (*format).format_type == JS_FORMAT_JSON {
        let enc: JsonEncoding = if (*format).encoding != JS_ENC_DEFAULT {
            (*format).encoding
        } else {
            JS_ENC_UTF8
        };

        if targettype != BYTEAOID as Oid && (*format).encoding != JS_ENC_DEFAULT {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                parser_errposition(pstate, (*format).location),
                errmsg!("cannot set JSON encoding for non-bytea output types")
            );
        }

        if enc != JS_ENC_UTF8 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("unsupported JSON encoding"),
                errhint!("Only UTF8 JSON encoding is supported."),
                parser_errposition(pstate, (*format).location)
            );
        }
    }
}

/*
 * Transform JSON output clause.
 *
 * Assigns target type oid and modifier.
 * Assigns default format or checks specified format for its applicability to
 * the target type.
 */
unsafe fn transformJsonOutput(
    pstate: *mut ParseState,
    output: *const JsonOutput,
    allow_format: bool,
) -> *mut JsonReturning {
    pg_func!(transformJsonOutput);
    let ret: *mut JsonReturning;

    /* if output clause is not specified, make default clause value */
    if output.is_null() {
        ret = makeNode::<JsonReturning>(T_JsonReturning);

        (*ret).format = makeJsonFormat(JS_FORMAT_DEFAULT, JS_ENC_DEFAULT, -1);
        (*ret).typid = InvalidOid;
        (*ret).typmod = -1;

        return ret;
    }

    ret = copyObject((*output).returning);

    typenameTypeIdAndMod(
        pstate,
        (*output).typeName,
        &raw mut (*ret).typid,
        &raw mut (*ret).typmod,
    );

    if (*(*output).typeName).setof {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("returning SETOF types is not supported in SQL/JSON functions")
        );
    }

    if get_typtype((*ret).typid) as c_int == TYPTYPE_PSEUDO as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("returning pseudo-types is not supported in SQL/JSON functions")
        );
    }

    if (*(*ret).format).format_type == JS_FORMAT_DEFAULT {
        /* assign JSONB format when returning jsonb, or JSON format otherwise */
        (*(*ret).format).format_type = if (*ret).typid == JSONBOID as Oid {
            JS_FORMAT_JSONB
        } else {
            JS_FORMAT_JSON
        };
    } else {
        checkJsonOutputFormat(pstate, (*ret).format, (*ret).typid, allow_format);
    }

    ret
}

/*
 * Transform JSON output clause of JSON constructor functions.
 *
 * Derive RETURNING type, if not specified, from argument types.
 */
unsafe fn transformJsonConstructorOutput(
    pstate: *mut ParseState,
    output: *mut JsonOutput,
    args: *mut List,
) -> *mut JsonReturning {
    let returning: *mut JsonReturning = transformJsonOutput(pstate, output, true);

    if !OidIsValid((*returning).typid) {
        let mut lc: *mut ListCell;
        let mut have_jsonb: bool = false;

        foreach!(lc, args, {
            let expr: *mut Node = *lfirst(lc) as *mut Node;
            let typid: Oid = exprType(expr);

            have_jsonb |= typid == JSONBOID as Oid;

            if have_jsonb {
                break;
            }
        });

        if have_jsonb {
            (*returning).typid = JSONBOID as Oid;
            (*(*returning).format).format_type = JS_FORMAT_JSONB;
        } else {
            /* XXX TEXT is default by the standard, but we return JSON */
            (*returning).typid = JSONOID as Oid;
            (*(*returning).format).format_type = JS_FORMAT_JSON;
        }

        (*returning).typmod = -1;
    }

    returning
}

/*
 * Coerce json[b]-valued function expression to the output type.
 */
unsafe fn coerceJsonFuncExpr(
    pstate: *mut ParseState,
    expr: *mut Node,
    returning: *const JsonReturning,
    report_error: bool,
) -> *mut Node {
    pg_func!(coerceJsonFuncExpr);
    let res: *mut Node;
    let mut location: c_int;
    let exprtype: Oid = exprType(expr);

    /* if output type is not specified or equals to function type, return */
    if !OidIsValid((*returning).typid) || (*returning).typid == exprtype {
        return expr;
    }

    location = exprLocation(expr);

    if location < 0 {
        location = (*(*returning).format).location;
    }

    /* special case for RETURNING bytea FORMAT json */
    if (*(*returning).format).format_type == JS_FORMAT_JSON && (*returning).typid == BYTEAOID as Oid
    {
        /* encode json text into bytea using pg_convert_to() */
        let texpr: *mut Node =
            coerce_to_specific_type(pstate, expr, TEXTOID as Oid, c"JSON_FUNCTION".as_ptr());
        let enc: *mut Const = getJsonEncodingConst((*returning).format);
        let fexpr: *mut FuncExpr = makeFuncExpr(
            F_CONVERT_TO as Oid,
            BYTEAOID as Oid,
            list_make2(texpr, enc),
            InvalidOid,
            InvalidOid,
            COERCE_EXPLICIT_CALL,
        );

        (*fexpr).location = location;

        return fexpr as *mut Node;
    }

    /*
     * For other cases, try to coerce expression to the output type using
     * assignment-level casts, erroring out if none available.  This basically
     * allows coercing the jsonb value to any string type (typcategory = 'S').
     *
     * Requesting assignment-level here means that typmod / length coercion
     * assumes implicit coercion which is the behavior we want; see
     * build_coercion_expression().
     */
    res = coerce_to_target_type(
        pstate,
        expr,
        exprtype,
        (*returning).typid,
        (*returning).typmod,
        COERCION_ASSIGNMENT,
        COERCE_IMPLICIT_CAST,
        location,
    );

    if res.is_null() && report_error {
        ereport!(
            ERROR,
            errcode(ERRCODE_CANNOT_COERCE),
            errmsg!(
                "cannot cast type %s to %s",
                format_type_be(exprtype),
                format_type_be((*returning).typid)
            ),
            parser_coercion_errposition(pstate, location, expr)
        );
    }

    res
}

/*
 * Make a JsonConstructorExpr node.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn makeJsonConstructorExpr(
    pstate: *mut ParseState,
    type_: JsonConstructorType,
    args: *mut List,
    fexpr: *mut Expr,
    returning: *mut JsonReturning,
    unique: bool,
    absent_on_null: bool,
    location: c_int,
) -> *mut Node {
    let jsctor: *mut JsonConstructorExpr = makeNode::<JsonConstructorExpr>(T_JsonConstructorExpr);
    let placeholder: *mut Node;
    let coercion: *mut Node;

    (*jsctor).args = args;
    (*jsctor).func = fexpr;
    (*jsctor).type_ = type_;
    (*jsctor).returning = returning;
    (*jsctor).unique = unique;
    (*jsctor).absent_on_null = absent_on_null;
    (*jsctor).location = location;

    /*
     * Coerce to the RETURNING type and format, if needed.  We abuse
     * CaseTestExpr here as placeholder to pass the result of either
     * evaluating 'fexpr' or whatever is produced by ExecEvalJsonConstructor()
     * that is of type JSON or JSONB to the coercion function.
     */
    if !fexpr.is_null() {
        let cte: *mut CaseTestExpr = makeNode::<CaseTestExpr>(T_CaseTestExpr);

        (*cte).typeId = exprType(fexpr as *mut Node);
        (*cte).typeMod = exprTypmod(fexpr as *mut Node);
        (*cte).collation = exprCollation(fexpr as *mut Node);

        placeholder = cte as *mut Node;
    } else {
        let cte: *mut CaseTestExpr = makeNode::<CaseTestExpr>(T_CaseTestExpr);

        (*cte).typeId = if (*(*returning).format).format_type == JS_FORMAT_JSONB {
            JSONBOID as Oid
        } else {
            JSONOID as Oid
        };
        (*cte).typeMod = -1;
        (*cte).collation = InvalidOid;

        placeholder = cte as *mut Node;
    }

    coercion = coerceJsonFuncExpr(pstate, placeholder, returning, true);

    if coercion != placeholder {
        (*jsctor).coercion = coercion as *mut Expr;
    }

    jsctor as *mut Node
}

/*
 * Transform JSON_OBJECT() constructor.
 *
 * JSON_OBJECT() is transformed into a JsonConstructorExpr node of type
 * JSCTOR_JSON_OBJECT.  The result is coerced to the target type given
 * by ctor->output.
 */
unsafe fn transformJsonObjectConstructor(
    pstate: *mut ParseState,
    ctor: *mut JsonObjectConstructor,
) -> *mut Node {
    let returning: *mut JsonReturning;
    let mut args: *mut List = NIL;

    /* transform key-value pairs, if any */
    if !(*ctor).exprs.is_null() {
        let mut lc: *mut ListCell;

        /* transform and append key-value arguments */
        foreach!(lc, (*ctor).exprs, {
            let kv: *mut JsonKeyValue =
                castNode::<JsonKeyValue, c_void>(T_JsonKeyValue, *lfirst(lc));
            let key: *mut Node = transformExprRecurse(pstate, (*kv).key as *mut Node);
            let val: *mut Node = transformJsonValueExpr(
                pstate,
                c"JSON_OBJECT()".as_ptr(),
                (*kv).value,
                JS_FORMAT_DEFAULT,
                InvalidOid,
                false,
            );

            args = lappend(args, key as *mut c_void);
            args = lappend(args, val as *mut c_void);
        });
    }

    returning = transformJsonConstructorOutput(pstate, (*ctor).output, args);

    makeJsonConstructorExpr(
        pstate,
        JSCTOR_JSON_OBJECT,
        args,
        null_mut(),
        returning,
        (*ctor).unique,
        (*ctor).absent_on_null,
        (*ctor).location,
    )
}

/*
 * Transform JSON_ARRAY(subquery) constructor.
 *
 * JSON_ARRAY(subquery) is transformed into a JsonConstructorExpr node of type
 * JSCTOR_JSON_ARRAY_QUERY.  The node carries:
 *
 *  - func: the executable form, which is a COALESCE expression wrapping a
 *    JSON_ARRAYAGG subquery:
 *
 *        COALESCE((SELECT JSON_ARRAYAGG(a) FROM (subquery) q(a)), '[]')
 *
 *    The COALESCE ensures that an empty result set produces '[]' rather than
 *    NULL, per the SQL/JSON standard.
 *
 *  - orig_query: the transformed Query of the user's original subquery, so
 *    that ruleutils.c can deparse the original JSON_ARRAY(SELECT ...) syntax
 *    for view definitions.
 *
 *  - format: the input FORMAT clause, so that ruleutils.c can deparse it.
 */
unsafe fn transformJsonArrayQueryConstructor(
    pstate: *mut ParseState,
    ctor: *mut JsonArrayQueryConstructor,
) -> *mut Node {
    pg_func!(transformJsonArrayQueryConstructor);
    let query: *mut Query;
    let qpstate: *mut ParseState;
    let sublink: *mut SubLink;
    let select: *mut SelectStmt;
    let range: *mut RangeSubselect;
    let alias: *mut Alias;
    let target: *mut ResTarget;
    let agg: *mut JsonArrayAgg;
    let colref: *mut ColumnRef;
    let exec_expr: *mut Node;
    let coalesce: *mut CoalesceExpr;
    let empty_const: *mut Const;
    let result_type: Oid;
    let result_typmod: int32;
    let mut typinput: Oid = InvalidOid;
    let mut typioparam: Oid = InvalidOid;
    let mut typlen: int16 = 0;
    let mut typbyval: bool = false;
    let returning: *mut JsonReturning;
    let args: *mut List;
    let result: *mut Node;

    /*
     * Transform a copy of the subquery to validate the single-column
     * constraint and to obtain the transformed Query for deparsing.  This
     * uses a private ParseState so it doesn't affect the main parse context.
     */
    qpstate = make_parsestate(pstate);

    query = transformStmt(qpstate, copyObject((*ctor).query));

    if count_nonjunk_tlist_entries((*query).targetList) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("subquery must return only one column"),
            parser_errposition(pstate, (*ctor).location)
        );
    }

    free_parsestate(qpstate);

    /*
     * Build the executable form by constructing query:
     *
     * (SELECT JSON_ARRAYAGG(a [FORMAT] [RETURNING]) FROM (subquery) q(a))
     *
     * ... using raw parse tree nodes, then transforming via
     * transformExprRecurse.
     */
    colref = makeNode::<ColumnRef>(T_ColumnRef);
    (*colref).fields = list_make2(
        makeString(pstrdup(c"q".as_ptr())),
        makeString(pstrdup(c"a".as_ptr())),
    );
    (*colref).location = (*ctor).location;

    agg = makeNode::<JsonArrayAgg>(T_JsonArrayAgg);
    (*agg).arg = makeJsonValueExpr(colref as *mut Expr, colref as *mut Expr, (*ctor).format);
    (*agg).absent_on_null = (*ctor).absent_on_null;
    (*agg).constructor = makeNode::<JsonAggConstructor>(T_JsonAggConstructor);
    (*(*agg).constructor).agg_order = NIL;
    (*(*agg).constructor).output = (*ctor).output;
    (*(*agg).constructor).location = (*ctor).location;

    target = makeNode::<ResTarget>(T_ResTarget);
    (*target).name = null_mut();
    (*target).indirection = NIL;
    (*target).val = agg as *mut Node;
    (*target).location = (*ctor).location;

    alias = makeNode::<Alias>(T_Alias);
    (*alias).aliasname = pstrdup(c"q".as_ptr());
    (*alias).colnames = list_make1(makeString(pstrdup(c"a".as_ptr())));

    range = makeNode::<RangeSubselect>(T_RangeSubselect);
    (*range).lateral = false;
    (*range).subquery = (*ctor).query;
    (*range).alias = alias;

    select = makeNode::<SelectStmt>(T_SelectStmt);
    (*select).targetList = list_make1(target);
    (*select).fromClause = list_make1(range);

    sublink = makeNode::<SubLink>(T_SubLink);
    (*sublink).subLinkType = EXPR_SUBLINK;
    (*sublink).subLinkId = 0;
    (*sublink).testexpr = null_mut();
    (*sublink).operName = NIL;
    (*sublink).subselect = select as *mut Node;
    (*sublink).location = (*ctor).location;

    exec_expr = transformExprRecurse(pstate, sublink as *mut Node);

    /*
     * Wrap in COALESCE so that an empty result set produces '[]' rather than
     * NULL.  The empty-array constant is created in the output type and
     * typmod, so that the COALESCE arguments have consistent types and any
     * length restriction from the RETURNING clause is enforced uniformly
     * across the empty and non-empty paths.
     */
    result_type = exprType(exec_expr);
    result_typmod = exprTypmod(exec_expr);
    getTypeInputInfo(result_type, &raw mut typinput, &raw mut typioparam);
    get_typlenbyval(result_type, &raw mut typlen, &raw mut typbyval);

    empty_const = makeConst(
        result_type,
        result_typmod,
        exprCollation(exec_expr),
        typlen as c_int,
        OidInputFunctionCall(
            typinput,
            c"[]".as_ptr() as *mut c_char,
            typioparam,
            result_typmod,
        ),
        false,
        typbyval,
    );

    coalesce = makeNode::<CoalesceExpr>(T_CoalesceExpr);
    (*coalesce).coalescetype = result_type;
    (*coalesce).coalescecollid = exprCollation(exec_expr);
    (*coalesce).args = list_make2(exec_expr, empty_const);
    (*coalesce).location = (*ctor).location;

    /*
     * Build the JSCTOR_JSON_ARRAY_QUERY node.  The COALESCE goes in func as
     * the executable form; during planning, eval_const_expressions replaces
     * the entire node with func.  The transformed Query is stored in
     * orig_query so that ruleutils.c can deparse the original syntax.
     */
    args = list_make1((*linitial_node::<TargetEntry>(T_TargetEntry, (*query).targetList)).expr);
    returning = transformJsonConstructorOutput(pstate, (*ctor).output, args);

    result = makeJsonConstructorExpr(
        pstate,
        JSCTOR_JSON_ARRAY_QUERY,
        NIL,
        coalesce as *mut Expr,
        returning,
        false,
        (*ctor).absent_on_null,
        (*ctor).location,
    );
    (*(result as *mut JsonConstructorExpr)).orig_query = query as *mut Node;
    (*(result as *mut JsonConstructorExpr)).format = (*ctor).format;

    result
}

/*
 * Common code for JSON_OBJECTAGG and JSON_ARRAYAGG transformation.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn transformJsonAggConstructor(
    pstate: *mut ParseState,
    agg_ctor: *mut JsonAggConstructor,
    returning: *mut JsonReturning,
    args: *mut List,
    aggfnoid: Oid,
    aggtype: Oid,
    ctor_type: JsonConstructorType,
    unique: bool,
    absent_on_null: bool,
) -> *mut Node {
    pg_func!(transformJsonAggConstructor);
    let node: *mut Node;
    let aggfilter: *mut Expr;

    aggfilter = if !(*agg_ctor).agg_filter.is_null() {
        transformWhereClause(
            pstate,
            (*agg_ctor).agg_filter,
            EXPR_KIND_FILTER,
            c"FILTER".as_ptr(),
        ) as *mut Expr
    } else {
        null_mut()
    };

    if !(*agg_ctor).over.is_null() {
        /* window function */
        let wfunc: *mut WindowFunc = makeNode::<WindowFunc>(T_WindowFunc);

        (*wfunc).winfnoid = aggfnoid;
        (*wfunc).wintype = aggtype;
        /* wincollid and inputcollid will be set by parse_collate.c */
        (*wfunc).args = args;
        (*wfunc).aggfilter = aggfilter;
        (*wfunc).runCondition = NIL;
        /* winref will be set by transformWindowFuncCall */
        (*wfunc).winstar = false;
        (*wfunc).winagg = true;
        (*wfunc).location = (*agg_ctor).location;

        /*
         * ordered aggs not allowed in windows yet
         */
        if (*agg_ctor).agg_order != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("aggregate ORDER BY is not implemented for window functions"),
                parser_errposition(pstate, (*agg_ctor).location)
            );
        }

        /* parse_agg.c does additional window-func-specific processing */
        transformWindowFuncCall(pstate, wfunc, (*agg_ctor).over);

        node = wfunc as *mut Node;
    } else {
        let aggref: *mut Aggref = makeNode::<Aggref>(T_Aggref);

        (*aggref).aggfnoid = aggfnoid;
        (*aggref).aggtype = aggtype;

        /* aggcollid and inputcollid will be set by parse_collate.c */
        /* aggtranstype will be set by planner */
        /* aggargtypes will be set by transformAggregateCall */
        /* aggdirectargs and args will be set by transformAggregateCall */
        /* aggorder and aggdistinct will be set by transformAggregateCall */
        (*aggref).aggfilter = aggfilter;
        (*aggref).aggstar = false;
        (*aggref).aggvariadic = false;
        (*aggref).aggkind = AGGKIND_NORMAL as c_char;
        (*aggref).aggpresorted = false;
        /* agglevelsup will be set by transformAggregateCall */
        (*aggref).aggsplit = AGGSPLIT_SIMPLE; /* planner might change this */
        (*aggref).aggno = -1; /* planner will set aggno and aggtransno */
        (*aggref).aggtransno = -1;
        (*aggref).location = (*agg_ctor).location;

        transformAggregateCall(pstate, aggref, args, (*agg_ctor).agg_order, false);

        node = aggref as *mut Node;
    }

    makeJsonConstructorExpr(
        pstate,
        ctor_type,
        NIL,
        node as *mut Expr,
        returning,
        unique,
        absent_on_null,
        (*agg_ctor).location,
    )
}

/*
 * Transform JSON_OBJECTAGG() aggregate function.
 *
 * JSON_OBJECTAGG() is transformed into a JsonConstructorExpr node of type
 * JSCTOR_JSON_OBJECTAGG, which at runtime becomes a
 * json[b]_object_agg[_unique][_strict](agg->arg->key, agg->arg->value) call
 * depending on the output JSON format.  The result is coerced to the target
 * type given by agg->constructor->output.
 */
unsafe fn transformJsonObjectAgg(pstate: *mut ParseState, agg: *mut JsonObjectAgg) -> *mut Node {
    let returning: *mut JsonReturning;
    let key: *mut Node;
    let val: *mut Node;
    let args: *mut List;
    let aggfnoid: Oid;
    let aggtype: Oid;

    key = transformExprRecurse(pstate, (*(*agg).arg).key as *mut Node);
    val = transformJsonValueExpr(
        pstate,
        c"JSON_OBJECTAGG()".as_ptr(),
        (*(*agg).arg).value,
        JS_FORMAT_DEFAULT,
        InvalidOid,
        false,
    );
    args = list_make2(key, val);

    returning = transformJsonConstructorOutput(pstate, (*(*agg).constructor).output, args);

    if (*(*returning).format).format_type == JS_FORMAT_JSONB {
        if (*agg).absent_on_null {
            if (*agg).unique {
                aggfnoid = F_JSONB_OBJECT_AGG_UNIQUE_STRICT as Oid;
            } else {
                aggfnoid = F_JSONB_OBJECT_AGG_STRICT as Oid;
            }
        } else if (*agg).unique {
            aggfnoid = F_JSONB_OBJECT_AGG_UNIQUE as Oid;
        } else {
            aggfnoid = F_JSONB_OBJECT_AGG as Oid;
        }

        aggtype = JSONBOID as Oid;
    } else {
        if (*agg).absent_on_null {
            if (*agg).unique {
                aggfnoid = F_JSON_OBJECT_AGG_UNIQUE_STRICT as Oid;
            } else {
                aggfnoid = F_JSON_OBJECT_AGG_STRICT as Oid;
            }
        } else if (*agg).unique {
            aggfnoid = F_JSON_OBJECT_AGG_UNIQUE as Oid;
        } else {
            aggfnoid = F_JSON_OBJECT_AGG as Oid;
        }

        aggtype = JSONOID as Oid;
    }

    transformJsonAggConstructor(
        pstate,
        (*agg).constructor,
        returning,
        args,
        aggfnoid,
        aggtype,
        JSCTOR_JSON_OBJECTAGG,
        (*agg).unique,
        (*agg).absent_on_null,
    )
}

/*
 * Transform JSON_ARRAYAGG() aggregate function.
 *
 * JSON_ARRAYAGG() is transformed into a JsonConstructorExpr node of type
 * JSCTOR_JSON_ARRAYAGG, which at runtime becomes a
 * json[b]_object_agg[_unique][_strict](agg->arg) call depending on the output
 * JSON format.  The result is coerced to the target type given by
 * agg->constructor->output.
 */
unsafe fn transformJsonArrayAgg(pstate: *mut ParseState, agg: *mut JsonArrayAgg) -> *mut Node {
    let returning: *mut JsonReturning;
    let arg: *mut Node;
    let aggfnoid: Oid;
    let aggtype: Oid;

    arg = transformJsonValueExpr(
        pstate,
        c"JSON_ARRAYAGG()".as_ptr(),
        (*agg).arg,
        JS_FORMAT_DEFAULT,
        InvalidOid,
        false,
    );

    returning =
        transformJsonConstructorOutput(pstate, (*(*agg).constructor).output, list_make1(arg));

    if (*(*returning).format).format_type == JS_FORMAT_JSONB {
        aggfnoid = if (*agg).absent_on_null {
            F_JSONB_AGG_STRICT as Oid
        } else {
            F_JSONB_AGG as Oid
        };
        aggtype = JSONBOID as Oid;
    } else {
        aggfnoid = if (*agg).absent_on_null {
            F_JSON_AGG_STRICT as Oid
        } else {
            F_JSON_AGG as Oid
        };
        aggtype = JSONOID as Oid;
    }

    transformJsonAggConstructor(
        pstate,
        (*agg).constructor,
        returning,
        list_make1(arg),
        aggfnoid,
        aggtype,
        JSCTOR_JSON_ARRAYAGG,
        false,
        (*agg).absent_on_null,
    )
}

/*
 * Transform JSON_ARRAY() constructor.
 *
 * JSON_ARRAY() is transformed into a JsonConstructorExpr node of type
 * JSCTOR_JSON_ARRAY.  The result is coerced to the target type given
 * by ctor->output.
 */
unsafe fn transformJsonArrayConstructor(
    pstate: *mut ParseState,
    ctor: *mut JsonArrayConstructor,
) -> *mut Node {
    let returning: *mut JsonReturning;
    let mut args: *mut List = NIL;

    /* transform element expressions, if any */
    if !(*ctor).exprs.is_null() {
        let mut lc: *mut ListCell;

        /* transform and append element arguments */
        foreach!(lc, (*ctor).exprs, {
            let jsval: *mut JsonValueExpr =
                castNode::<JsonValueExpr, c_void>(T_JsonValueExpr, *lfirst(lc));
            let val: *mut Node = transformJsonValueExpr(
                pstate,
                c"JSON_ARRAY()".as_ptr(),
                jsval,
                JS_FORMAT_DEFAULT,
                InvalidOid,
                false,
            );

            args = lappend(args, val as *mut c_void);
        });
    }

    returning = transformJsonConstructorOutput(pstate, (*ctor).output, args);

    makeJsonConstructorExpr(
        pstate,
        JSCTOR_JSON_ARRAY,
        args,
        null_mut(),
        returning,
        false,
        (*ctor).absent_on_null,
        (*ctor).location,
    )
}

unsafe fn transformJsonParseArg(
    pstate: *mut ParseState,
    jsexpr: *mut Node,
    format: *mut JsonFormat,
    exprtype: *mut Oid,
) -> *mut Node {
    pg_func!(transformJsonParseArg);
    let raw_expr: *mut Node = transformExprRecurse(pstate, jsexpr);
    let mut expr: *mut Node = raw_expr;

    *exprtype = getBaseType(exprType(expr));

    /* prepare input document */
    if *exprtype == BYTEAOID as Oid {
        let jve: *mut JsonValueExpr;

        expr = raw_expr;
        expr = makeJsonByteaToTextConversion(expr, format, exprLocation(expr));
        *exprtype = TEXTOID as Oid;

        jve = makeJsonValueExpr(raw_expr as *mut Expr, expr as *mut Expr, format);
        expr = jve as *mut Node;
    } else {
        let mut typcategory: c_char = 0;
        let mut typispreferred: bool = false;

        get_type_category_preferred(*exprtype, &raw mut typcategory, &raw mut typispreferred);

        if *exprtype == UNKNOWNOID as Oid || typcategory as c_int == TYPCATEGORY_STRING as c_int {
            let location: c_int = exprLocation(expr);

            expr = coerce_to_target_type(
                pstate,
                expr,
                *exprtype,
                TEXTOID as Oid,
                -1,
                COERCION_IMPLICIT,
                COERCE_IMPLICIT_CAST,
                -1,
            );
            if expr.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CANNOT_COERCE),
                    errmsg!(
                        "cannot cast type %s to %s",
                        format_type_be(*exprtype),
                        format_type_be(TEXTOID as Oid)
                    ),
                    parser_errposition(pstate, location)
                );
            }

            *exprtype = TEXTOID as Oid;
        }

        if (*format).encoding != JS_ENC_DEFAULT {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                parser_errposition(pstate, (*format).location),
                errmsg!("cannot use JSON FORMAT ENCODING clause for non-bytea input types")
            );
        }
    }

    expr
}

/*
 * Transform IS JSON predicate.
 */
unsafe fn transformJsonIsPredicate(
    pstate: *mut ParseState,
    pred: *mut JsonIsPredicate,
) -> *mut Node {
    pg_func!(transformJsonIsPredicate);
    let mut exprtype: Oid = InvalidOid;
    let expr: *mut Node =
        transformJsonParseArg(pstate, (*pred).expr, (*pred).format, &raw mut exprtype);

    /* make resulting expression */
    if exprtype != TEXTOID as Oid && exprtype != JSONOID as Oid && exprtype != JSONBOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "cannot use type %s in IS JSON predicate",
                format_type_be(exprType(expr))
            ),
            parser_errposition(pstate, exprLocation(expr))
        );
    }

    /* This intentionally(?) drops the format clause. */
    makeJsonIsPredicate(
        expr,
        null_mut(),
        (*pred).item_type,
        (*pred).unique_keys,
        exprtype,
        (*pred).location,
    )
}

/*
 * Transform the RETURNING clause of a JSON_*() expression if there is one and
 * create one if not.
 */
unsafe fn transformJsonReturning(
    pstate: *mut ParseState,
    output: *mut JsonOutput,
    fname: *const c_char,
) -> *mut JsonReturning {
    pg_func!(transformJsonReturning);
    let returning: *mut JsonReturning;

    if !output.is_null() {
        returning = transformJsonOutput(pstate, output, false);

        Assert!(OidIsValid((*returning).typid));

        if (*returning).typid != JSONOID as Oid && (*returning).typid != JSONBOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "cannot use type %s in RETURNING clause of %s",
                    format_type_be((*returning).typid),
                    fname
                ),
                errhint!("Try returning json or jsonb."),
                parser_errposition(pstate, (*(*output).typeName).location)
            );
        }
    } else {
        /* Output type is JSON by default. */
        let targettype: Oid = JSONOID as Oid;
        let format: JsonFormatType = JS_FORMAT_JSON;

        returning = makeNode::<JsonReturning>(T_JsonReturning);
        (*returning).format = makeJsonFormat(format, JS_ENC_DEFAULT, -1);
        (*returning).typid = targettype;
        (*returning).typmod = -1;
    }

    returning
}

/*
 * Transform a JSON() expression.
 *
 * JSON() is transformed into a JsonConstructorExpr of type JSCTOR_JSON_PARSE,
 * which validates the input expression value as JSON.
 */
unsafe fn transformJsonParseExpr(pstate: *mut ParseState, jsexpr: *mut JsonParseExpr) -> *mut Node {
    pg_func!(transformJsonParseExpr);
    let output: *mut JsonOutput = (*jsexpr).output;
    let returning: *mut JsonReturning;
    let arg: *mut Node;

    returning = transformJsonReturning(pstate, output, c"JSON()".as_ptr());

    if (*jsexpr).unique_keys {
        /*
         * Coerce string argument to text and then to json[b] in the executor
         * node with key uniqueness check.
         */
        let jve: *mut JsonValueExpr = (*jsexpr).expr;
        let mut arg_type: Oid = InvalidOid;

        arg = transformJsonParseArg(
            pstate,
            (*jve).raw_expr as *mut Node,
            (*jve).format,
            &raw mut arg_type,
        );

        if arg_type != TEXTOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("cannot use non-string types with WITH UNIQUE KEYS clause"),
                parser_errposition(pstate, (*jsexpr).location)
            );
        }
    } else {
        /*
         * Coerce argument to target type using CAST for compatibility with PG
         * function-like CASTs.
         */
        arg = transformJsonValueExpr(
            pstate,
            c"JSON()".as_ptr(),
            (*jsexpr).expr,
            JS_FORMAT_JSON,
            (*returning).typid,
            false,
        );
    }

    makeJsonConstructorExpr(
        pstate,
        JSCTOR_JSON_PARSE,
        list_make1(arg),
        null_mut(),
        returning,
        (*jsexpr).unique_keys,
        false,
        (*jsexpr).location,
    )
}

/*
 * Transform a JSON_SCALAR() expression.
 *
 * JSON_SCALAR() is transformed into a JsonConstructorExpr of type
 * JSCTOR_JSON_SCALAR, which converts the input SQL scalar value into
 * a json[b] value.
 */
unsafe fn transformJsonScalarExpr(
    pstate: *mut ParseState,
    jsexpr: *mut JsonScalarExpr,
) -> *mut Node {
    let mut arg: *mut Node = transformExprRecurse(pstate, (*jsexpr).expr as *mut Node);
    let output: *mut JsonOutput = (*jsexpr).output;
    let returning: *mut JsonReturning;

    returning = transformJsonReturning(pstate, output, c"JSON_SCALAR()".as_ptr());

    if exprType(arg) == UNKNOWNOID as Oid {
        arg = coerce_to_specific_type(pstate, arg, TEXTOID as Oid, c"JSON_SCALAR".as_ptr());
    }

    makeJsonConstructorExpr(
        pstate,
        JSCTOR_JSON_SCALAR,
        list_make1(arg),
        null_mut(),
        returning,
        false,
        false,
        (*jsexpr).location,
    )
}

/*
 * Transform a JSON_SERIALIZE() expression.
 *
 * JSON_SERIALIZE() is transformed into a JsonConstructorExpr of type
 * JSCTOR_JSON_SERIALIZE which converts the input JSON value into a character
 * or bytea string.
 */
unsafe fn transformJsonSerializeExpr(
    pstate: *mut ParseState,
    expr: *mut JsonSerializeExpr,
) -> *mut Node {
    pg_func!(transformJsonSerializeExpr);
    let returning: *mut JsonReturning;
    let arg: *mut Node = transformJsonValueExpr(
        pstate,
        c"JSON_SERIALIZE()".as_ptr(),
        (*expr).expr,
        JS_FORMAT_JSON,
        InvalidOid,
        false,
    );

    if !(*expr).output.is_null() {
        returning = transformJsonOutput(pstate, (*expr).output, true);

        if (*returning).typid != BYTEAOID as Oid {
            let mut typcategory: c_char = 0;
            let mut typispreferred: bool = false;

            get_type_category_preferred(
                (*returning).typid,
                &raw mut typcategory,
                &raw mut typispreferred,
            );
            if typcategory as c_int != TYPCATEGORY_STRING as c_int {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "cannot use type %s in RETURNING clause of %s",
                        format_type_be((*returning).typid),
                        c"JSON_SERIALIZE()".as_ptr()
                    ),
                    errhint!("Try returning a string type or bytea.")
                );
            }
        }
    } else {
        /* RETURNING TEXT FORMAT JSON is by default */
        returning = makeNode::<JsonReturning>(T_JsonReturning);
        (*returning).format = makeJsonFormat(JS_FORMAT_JSON, JS_ENC_DEFAULT, -1);
        (*returning).typid = TEXTOID as Oid;
        (*returning).typmod = -1;
    }

    makeJsonConstructorExpr(
        pstate,
        JSCTOR_JSON_SERIALIZE,
        list_make1(arg),
        null_mut(),
        returning,
        false,
        false,
        (*expr).location,
    )
}

/*
 * Transform JSON_VALUE, JSON_QUERY, JSON_EXISTS, JSON_TABLE functions into
 * a JsonExpr node.
 */
unsafe fn transformJsonFuncExpr(pstate: *mut ParseState, func: *mut JsonFuncExpr) -> *mut Node {
    pg_func!(transformJsonFuncExpr);
    let jsexpr: *mut JsonExpr;
    let path_spec: *mut Node;
    let pathspec_type: Oid;
    let pathspec_loc: c_int;
    let coerced_path_spec: *mut Node;
    #[allow(unused_assignments)] /* the C initializes it, and every case assigns it */
    let mut func_name: *const c_char = null();
    let default_format: JsonFormatType;

    match (*func).op {
        JSON_EXISTS_OP => {
            func_name = c"JSON_EXISTS".as_ptr();
            default_format = JS_FORMAT_DEFAULT;
        }
        JSON_QUERY_OP => {
            func_name = c"JSON_QUERY".as_ptr();
            default_format = JS_FORMAT_JSONB;
        }
        JSON_VALUE_OP => {
            func_name = c"JSON_VALUE".as_ptr();
            default_format = JS_FORMAT_DEFAULT;
        }
        JSON_TABLE_OP => {
            func_name = c"JSON_TABLE".as_ptr();
            default_format = JS_FORMAT_JSONB;
        }
        _ => {
            elog!(ERROR, "invalid JsonFuncExpr op %d", (*func).op as c_int);
            /* default_format = JS_FORMAT_DEFAULT; keep compiler quiet */
        }
    }

    /*
     * Even though the syntax allows it, FORMAT JSON specification in
     * RETURNING is meaningless except for JSON_QUERY().  Flag if not
     * JSON_QUERY().
     */
    if !(*func).output.is_null() && (*func).op != JSON_QUERY_OP {
        let format: *mut JsonFormat = (*(*(*func).output).returning).format;

        if (*format).format_type != JS_FORMAT_DEFAULT || (*format).encoding != JS_ENC_DEFAULT {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "cannot specify FORMAT JSON in RETURNING clause of %s()",
                    func_name
                ),
                parser_errposition(pstate, (*format).location)
            );
        }
    }

    /* OMIT QUOTES is meaningless when strings are wrapped. */
    if (*func).op == JSON_QUERY_OP {
        if (*func).quotes == JS_QUOTES_OMIT
            && ((*func).wrapper == JSW_CONDITIONAL || (*func).wrapper == JSW_UNCONDITIONAL)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("SQL/JSON QUOTES behavior must not be specified when WITH WRAPPER is used"),
                parser_errposition(pstate, (*func).location)
            );
        }
        if !(*func).on_empty.is_null()
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_ERROR
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_NULL
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_EMPTY
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_EMPTY_ARRAY
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_EMPTY_OBJECT
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_DEFAULT
        {
            if (*func).column_name.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!("invalid %s behavior", c"ON EMPTY".as_ptr()),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY),
                    second %s is a SQL/JSON function name (e.g. JSON_QUERY) */
                    errdetail!(
                        "Only ERROR, NULL, EMPTY ARRAY, EMPTY OBJECT, or DEFAULT expression is allowed in %s for %s.",
                        c"ON EMPTY".as_ptr(),
                        c"JSON_QUERY()".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_empty).location)
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!(
                        "invalid %s behavior for column \"%s\"",
                        c"ON EMPTY".as_ptr(),
                        (*func).column_name
                    ),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errdetail!(
                        "Only ERROR, NULL, EMPTY ARRAY, EMPTY OBJECT, or DEFAULT expression is allowed in %s for formatted columns.",
                        c"ON EMPTY".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_empty).location)
                );
            }
        }
        if !(*func).on_error.is_null()
            && (*(*func).on_error).btype != JSON_BEHAVIOR_ERROR
            && (*(*func).on_error).btype != JSON_BEHAVIOR_NULL
            && (*(*func).on_error).btype != JSON_BEHAVIOR_EMPTY
            && (*(*func).on_error).btype != JSON_BEHAVIOR_EMPTY_ARRAY
            && (*(*func).on_error).btype != JSON_BEHAVIOR_EMPTY_OBJECT
            && (*(*func).on_error).btype != JSON_BEHAVIOR_DEFAULT
        {
            if (*func).column_name.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!("invalid %s behavior", c"ON ERROR".as_ptr()),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY),
                    second %s is a SQL/JSON function name (e.g. JSON_QUERY) */
                    errdetail!(
                        "Only ERROR, NULL, EMPTY ARRAY, EMPTY OBJECT, or DEFAULT expression is allowed in %s for %s.",
                        c"ON ERROR".as_ptr(),
                        c"JSON_QUERY()".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_error).location)
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!(
                        "invalid %s behavior for column \"%s\"",
                        c"ON ERROR".as_ptr(),
                        (*func).column_name
                    ),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errdetail!(
                        "Only ERROR, NULL, EMPTY ARRAY, EMPTY OBJECT, or DEFAULT expression is allowed in %s for formatted columns.",
                        c"ON ERROR".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_error).location)
                );
            }
        }
    }

    /* Check that ON ERROR/EMPTY behavior values are valid for the function. */
    if (*func).op == JSON_EXISTS_OP
        && !(*func).on_error.is_null()
        && (*(*func).on_error).btype != JSON_BEHAVIOR_ERROR
        && (*(*func).on_error).btype != JSON_BEHAVIOR_TRUE
        && (*(*func).on_error).btype != JSON_BEHAVIOR_FALSE
        && (*(*func).on_error).btype != JSON_BEHAVIOR_UNKNOWN
    {
        if (*func).column_name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                errmsg!("invalid %s behavior", c"ON ERROR".as_ptr()),
                errdetail!(
                    "Only ERROR, TRUE, FALSE, or UNKNOWN is allowed in %s for %s.",
                    c"ON ERROR".as_ptr(),
                    c"JSON_EXISTS()".as_ptr()
                ),
                parser_errposition(pstate, (*(*func).on_error).location)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                /*- translator: first %s is name a SQL/JSON clause (eg. ON EMPTY) */
                errmsg!(
                    "invalid %s behavior for column \"%s\"",
                    c"ON ERROR".as_ptr(),
                    (*func).column_name
                ),
                /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                errdetail!(
                    "Only ERROR, TRUE, FALSE, or UNKNOWN is allowed in %s for EXISTS columns.",
                    c"ON ERROR".as_ptr()
                ),
                parser_errposition(pstate, (*(*func).on_error).location)
            );
        }
    }
    if (*func).op == JSON_VALUE_OP {
        if !(*func).on_empty.is_null()
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_ERROR
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_NULL
            && (*(*func).on_empty).btype != JSON_BEHAVIOR_DEFAULT
        {
            if (*func).column_name.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!("invalid %s behavior", c"ON EMPTY".as_ptr()),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY),
                    second %s is a SQL/JSON function name (e.g. JSON_QUERY) */
                    errdetail!(
                        "Only ERROR, NULL, or DEFAULT expression is allowed in %s for %s.",
                        c"ON EMPTY".as_ptr(),
                        c"JSON_VALUE()".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_empty).location)
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!(
                        "invalid %s behavior for column \"%s\"",
                        c"ON EMPTY".as_ptr(),
                        (*func).column_name
                    ),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errdetail!(
                        "Only ERROR, NULL, or DEFAULT expression is allowed in %s for scalar columns.",
                        c"ON EMPTY".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_empty).location)
                );
            }
        }
        if !(*func).on_error.is_null()
            && (*(*func).on_error).btype != JSON_BEHAVIOR_ERROR
            && (*(*func).on_error).btype != JSON_BEHAVIOR_NULL
            && (*(*func).on_error).btype != JSON_BEHAVIOR_DEFAULT
        {
            if (*func).column_name.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!("invalid %s behavior", c"ON ERROR".as_ptr()),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY),
                    second %s is a SQL/JSON function name (e.g. JSON_QUERY) */
                    errdetail!(
                        "Only ERROR, NULL, or DEFAULT expression is allowed in %s for %s.",
                        c"ON ERROR".as_ptr(),
                        c"JSON_VALUE()".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_error).location)
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*- translator: first %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errmsg!(
                        "invalid %s behavior for column \"%s\"",
                        c"ON ERROR".as_ptr(),
                        (*func).column_name
                    ),
                    /*- translator: %s is name of a SQL/JSON clause (eg. ON EMPTY) */
                    errdetail!(
                        "Only ERROR, NULL, or DEFAULT expression is allowed in %s for scalar columns.",
                        c"ON ERROR".as_ptr()
                    ),
                    parser_errposition(pstate, (*(*func).on_error).location)
                );
            }
        }
    }

    jsexpr = makeNode::<JsonExpr>(T_JsonExpr);
    (*jsexpr).location = (*func).location;
    (*jsexpr).op = (*func).op;
    (*jsexpr).column_name = (*func).column_name;

    /*
     * jsonpath machinery can only handle jsonb documents, so coerce the input
     * if not already of jsonb type.
     */
    (*jsexpr).formatted_expr = transformJsonValueExpr(
        pstate,
        func_name,
        (*func).context_item,
        default_format,
        JSONBOID as Oid,
        false,
    );
    (*jsexpr).format = (*(*func).context_item).format;

    path_spec = transformExprRecurse(pstate, (*func).pathspec);
    pathspec_type = exprType(path_spec);
    pathspec_loc = exprLocation(path_spec);
    coerced_path_spec = coerce_to_target_type(
        pstate,
        path_spec,
        pathspec_type,
        JSONPATHOID as Oid,
        -1,
        COERCION_EXPLICIT,
        COERCE_IMPLICIT_CAST,
        pathspec_loc,
    );
    if coerced_path_spec.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "JSON path expression must be of type %s, not of type %s",
                c"jsonpath".as_ptr(),
                format_type_be(pathspec_type)
            ),
            parser_errposition(pstate, pathspec_loc)
        );
    }
    (*jsexpr).path_spec = coerced_path_spec;

    /* Transform and coerce the PASSING arguments to jsonb. */
    transformJsonPassingArgs(
        pstate,
        func_name,
        JS_FORMAT_JSONB,
        (*func).passing,
        &raw mut (*jsexpr).passing_values,
        &raw mut (*jsexpr).passing_names,
    );

    /* Transform the JsonOutput into JsonReturning. */
    (*jsexpr).returning = transformJsonOutput(pstate, (*func).output, false);

    match (*func).op {
        JSON_EXISTS_OP => {
            /* JSON_EXISTS returns boolean by default. */
            if !OidIsValid((*(*jsexpr).returning).typid) {
                (*(*jsexpr).returning).typid = BOOLOID as Oid;
                (*(*jsexpr).returning).typmod = -1;
                (*jsexpr).collation = InvalidOid;
            }

            /* JSON_TABLE() COLUMNS can specify a non-boolean type. */
            if (*(*jsexpr).returning).typid != BOOLOID as Oid {
                (*jsexpr).use_json_coercion = true;
            }

            (*jsexpr).on_error = transformJsonBehavior(
                pstate,
                jsexpr,
                (*func).on_error,
                JSON_BEHAVIOR_FALSE,
                (*jsexpr).returning,
            );
        }

        JSON_QUERY_OP => {
            /* JSON_QUERY returns jsonb by default. */
            if !OidIsValid((*(*jsexpr).returning).typid) {
                let ret: *mut JsonReturning = (*jsexpr).returning;

                (*ret).typid = JSONBOID as Oid;
                (*ret).typmod = -1;
            }

            (*jsexpr).collation = get_typcollation((*(*jsexpr).returning).typid);

            /*
             * Keep quotes on scalar strings by default, omitting them only if
             * OMIT QUOTES is specified.
             */
            (*jsexpr).omit_quotes = (*func).quotes == JS_QUOTES_OMIT;
            (*jsexpr).wrapper = (*func).wrapper;

            /*
             * Set up to coerce the result value of JsonPathValue() to the
             * RETURNING type (default or user-specified), if needed.  Also if
             * OMIT QUOTES is specified.
             */
            if (*(*jsexpr).returning).typid != JSONBOID as Oid || (*jsexpr).omit_quotes {
                (*jsexpr).use_json_coercion = true;
            }

            /* Assume NULL ON EMPTY when ON EMPTY is not specified. */
            (*jsexpr).on_empty = transformJsonBehavior(
                pstate,
                jsexpr,
                (*func).on_empty,
                JSON_BEHAVIOR_NULL,
                (*jsexpr).returning,
            );
            /* Assume NULL ON ERROR when ON ERROR is not specified. */
            (*jsexpr).on_error = transformJsonBehavior(
                pstate,
                jsexpr,
                (*func).on_error,
                JSON_BEHAVIOR_NULL,
                (*jsexpr).returning,
            );
        }

        JSON_VALUE_OP => {
            /* JSON_VALUE returns text by default. */
            if !OidIsValid((*(*jsexpr).returning).typid) {
                (*(*jsexpr).returning).typid = TEXTOID as Oid;
                (*(*jsexpr).returning).typmod = -1;
            }
            (*jsexpr).collation = get_typcollation((*(*jsexpr).returning).typid);

            /*
             * Override whatever transformJsonOutput() set these to, which
             * assumes that output type to be jsonb.
             */
            (*(*(*jsexpr).returning).format).format_type = JS_FORMAT_DEFAULT;
            (*(*(*jsexpr).returning).format).encoding = JS_ENC_DEFAULT;

            /* Always omit quotes from scalar strings. */
            (*jsexpr).omit_quotes = true;

            /*
             * Set up to coerce the result value of JsonPathValue() to the
             * RETURNING type (default or user-specified), if needed.
             */
            if (*(*jsexpr).returning).typid != TEXTOID as Oid {
                if get_typtype((*(*jsexpr).returning).typid) as c_int == TYPTYPE_DOMAIN as c_int
                    && DomainHasConstraints((*(*jsexpr).returning).typid, null_mut())
                {
                    (*jsexpr).use_json_coercion = true;
                } else {
                    (*jsexpr).use_io_coercion = true;
                }
            }

            /* Assume NULL ON EMPTY when ON EMPTY is not specified. */
            (*jsexpr).on_empty = transformJsonBehavior(
                pstate,
                jsexpr,
                (*func).on_empty,
                JSON_BEHAVIOR_NULL,
                (*jsexpr).returning,
            );
            /* Assume NULL ON ERROR when ON ERROR is not specified. */
            (*jsexpr).on_error = transformJsonBehavior(
                pstate,
                jsexpr,
                (*func).on_error,
                JSON_BEHAVIOR_NULL,
                (*jsexpr).returning,
            );
        }

        JSON_TABLE_OP => {
            if !OidIsValid((*(*jsexpr).returning).typid) {
                (*(*jsexpr).returning).typid = exprType((*jsexpr).formatted_expr);
                (*(*jsexpr).returning).typmod = -1;
            }
            (*jsexpr).collation = get_typcollation((*(*jsexpr).returning).typid);

            /*
             * Assume EMPTY ARRAY ON ERROR when ON ERROR is not specified.
             *
             * ON EMPTY cannot be specified at the top level but it can be for
             * the individual columns.
             */
            (*jsexpr).on_error = transformJsonBehavior(
                pstate,
                jsexpr,
                (*func).on_error,
                JSON_BEHAVIOR_EMPTY_ARRAY,
                (*jsexpr).returning,
            );
        }

        _ => {
            elog!(ERROR, "invalid JsonFuncExpr op %d", (*func).op as c_int);
        }
    }

    jsexpr as *mut Node
}

/*
 * Transform a SQL/JSON PASSING clause.
 */
unsafe fn transformJsonPassingArgs(
    pstate: *mut ParseState,
    constructName: *const c_char,
    format: JsonFormatType,
    args: *mut List,
    passing_values: *mut *mut List,
    passing_names: *mut *mut List,
) {
    let mut lc: *mut ListCell;

    *passing_values = NIL;
    *passing_names = NIL;

    foreach!(lc, args, {
        let arg: *mut JsonArgument = castNode::<JsonArgument, c_void>(T_JsonArgument, *lfirst(lc));
        let expr: *mut Node =
            transformJsonValueExpr(pstate, constructName, (*arg).val, format, InvalidOid, true);

        *passing_values = lappend(*passing_values, expr as *mut c_void);
        *passing_names = lappend(*passing_names, makeString((*arg).name) as *mut c_void);
    });
}

/*
 * Recursively checks if the given expression, or its sub-node in some cases,
 * is valid for using as an ON ERROR / ON EMPTY DEFAULT expression.
 */
/* extern "C": expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn ValidJsonBehaviorDefaultExpr(expr: *mut Node, context: *mut c_void) -> bool {
    if expr.is_null() {
        return false;
    }

    match nodeTag(expr) {
        /* Acceptable expression nodes */
        T_Const | T_FuncExpr | T_OpExpr => {
            return true;
        }

        /* Acceptable iff arg of the following nodes is one of the above */
        T_CoerceViaIO | T_CoerceToDomain | T_ArrayCoerceExpr | T_ConvertRowtypeExpr
        | T_RelabelType | T_CollateExpr => {
            return expression_tree_walker(expr, ValidJsonBehaviorDefaultExpr, context);
        }
        _ => {}
    }

    false
}

/*
 * Transform a JSON BEHAVIOR clause.
 */
unsafe fn transformJsonBehavior(
    pstate: *mut ParseState,
    jsexpr: *mut JsonExpr,
    mut behavior: *mut JsonBehavior,
    default_behavior: JsonBehaviorType,
    returning: *mut JsonReturning,
) -> *mut JsonBehavior {
    pg_func!(transformJsonBehavior);
    let mut btype: JsonBehaviorType = default_behavior;
    let mut expr: *mut Node = null_mut();
    let mut coerce_at_runtime: bool = false;
    let mut location: c_int = -1;

    if !behavior.is_null() {
        btype = (*behavior).btype;
        location = (*behavior).location;
        if btype == JSON_BEHAVIOR_DEFAULT {
            let targetcoll: Oid = (*jsexpr).collation;
            let mut exprcoll: Oid;

            expr = transformExprRecurse(pstate, (*behavior).expr);

            if !ValidJsonBehaviorDefaultExpr(expr, null_mut()) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "can only specify a constant, non-aggregate function, or operator expression for DEFAULT"
                    ),
                    parser_errposition(pstate, exprLocation(expr))
                );
            }
            if contain_var_clause(expr) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("DEFAULT expression must not contain column references"),
                    parser_errposition(pstate, exprLocation(expr))
                );
            }
            if expression_returns_set(expr) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("DEFAULT expression must not return a set"),
                    parser_errposition(pstate, exprLocation(expr))
                );
            }

            /*
             * Reject a DEFAULT expression whose collation differs from the
             * enclosing JSON expression's result collation
             * (jsexpr->collation), as chosen by the RETURNING clause.
             */
            exprcoll = exprCollation(expr);
            if !OidIsValid(exprcoll) {
                exprcoll = get_typcollation(exprType(expr));
            }
            if OidIsValid(targetcoll) && OidIsValid(exprcoll) && targetcoll != exprcoll {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_COLLATION_MISMATCH),
                    errmsg!("collation of DEFAULT expression conflicts with RETURNING clause"),
                    errdetail!(
                        "\"%s\" versus \"%s\"",
                        get_collation_name(exprcoll),
                        get_collation_name(targetcoll)
                    ),
                    parser_errposition(pstate, exprLocation(expr))
                );
            }
        }
    }

    if expr.is_null() && btype != JSON_BEHAVIOR_ERROR {
        expr = GetJsonBehaviorConst(btype, location);
    }

    /*
     * Try to coerce the expression if needed.
     *
     * Use runtime coercion using json_populate_type() if the expression is
     * NULL, jsonb-valued, or boolean-valued (unless the target type is
     * integer or domain over integer, in which case use the
     * boolean-to-integer cast function).
     *
     * For other non-NULL expressions, try to find a cast and error out if one
     * is not found.
     *
     * The DEFAULT expression's base type may already match the RETURNING type
     * yet still need coercion: when the RETURNING type carries a type
     * modifier (e.g. numeric(4,1)), the cast below is what enforces it, so
     * skipping it here would let the DEFAULT yield a value that violates its
     * declared RETURNING type.  A NULL constant needs no such enforcement.
     */
    if !expr.is_null()
        && (exprType(expr) != (*returning).typid
            || ((*returning).typmod >= 0
                && !(IsA(expr, T_Const) && (*(expr as *mut Const)).constisnull)))
    {
        let isnull: bool = IsA(expr, T_Const) && (*(expr as *mut Const)).constisnull;

        if isnull
            || exprType(expr) == JSONBOID as Oid
            || (exprType(expr) == BOOLOID as Oid
                && getBaseType((*returning).typid) != INT4OID as Oid)
        {
            coerce_at_runtime = true;

            /*
             * json_populate_type() expects to be passed a jsonb value, so gin
             * up a Const containing the appropriate boolean value represented
             * as jsonb, discarding the original Const containing a plain
             * boolean.
             */
            if exprType(expr) == BOOLOID as Oid {
                let val: *mut c_char = if btype == JSON_BEHAVIOR_TRUE {
                    c"true".as_ptr() as *mut c_char
                } else {
                    c"false".as_ptr() as *mut c_char
                };

                expr = makeConst(
                    JSONBOID as Oid,
                    -1,
                    InvalidOid,
                    -1,
                    DirectFunctionCall1(jsonb_in, CStringGetDatum(val)),
                    false,
                    false,
                ) as *mut Node;
            }
        } else {
            let coerced_expr: *mut Node;
            let typcategory: c_char = TypeCategory((*returning).typid);

            /*
             * Use an assignment cast if coercing to a string type so that
             * build_coercion_expression() assumes implicit coercion when
             * coercing the typmod, so that inputs exceeding length cause an
             * error instead of silent truncation.
             */
            coerced_expr = coerce_to_target_type(
                pstate,
                expr,
                exprType(expr),
                (*returning).typid,
                (*returning).typmod,
                if typcategory as c_int == TYPCATEGORY_STRING as c_int
                    || typcategory as c_int == TYPCATEGORY_BITSTRING as c_int
                {
                    COERCION_ASSIGNMENT
                } else {
                    COERCION_EXPLICIT
                },
                COERCE_EXPLICIT_CAST,
                exprLocation(behavior as *mut Node),
            );

            if coerced_expr.is_null() {
                /*
                 * Provide a HINT if the expression comes from a DEFAULT
                 * clause.
                 */
                if btype == JSON_BEHAVIOR_DEFAULT {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CANNOT_COERCE),
                        errmsg!(
                            "cannot cast behavior expression of type %s to %s",
                            format_type_be(exprType(expr)),
                            format_type_be((*returning).typid)
                        ),
                        errhint!(
                            "You will need to explicitly cast the expression to type %s.",
                            format_type_be((*returning).typid)
                        ),
                        parser_errposition(pstate, exprLocation(expr))
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CANNOT_COERCE),
                        errmsg!(
                            "cannot cast behavior expression of type %s to %s",
                            format_type_be(exprType(expr)),
                            format_type_be((*returning).typid)
                        ),
                        parser_errposition(pstate, exprLocation(expr))
                    );
                }
            }

            expr = coerced_expr;
        }
    }

    if !behavior.is_null() {
        (*behavior).expr = expr;
    } else {
        behavior = makeJsonBehavior(btype, expr, location);
    }

    (*behavior).coerce = coerce_at_runtime;

    behavior
}

/*
 * Returns a Const node holding the value for the given non-ERROR
 * JsonBehaviorType.
 */
unsafe fn GetJsonBehaviorConst(btype: JsonBehaviorType, location: c_int) -> *mut Node {
    pg_func!(GetJsonBehaviorConst);
    let mut val: Datum = 0 as Datum;
    let mut typid: Oid = JSONBOID as Oid;
    let mut len: c_int = -1;
    let mut isbyval: bool = false;
    let mut isnull: bool = false;
    let con: *mut Const;

    match btype {
        JSON_BEHAVIOR_EMPTY_ARRAY => {
            val = DirectFunctionCall1(jsonb_in, CStringGetDatum(c"[]".as_ptr()));
        }

        JSON_BEHAVIOR_EMPTY_OBJECT => {
            val = DirectFunctionCall1(jsonb_in, CStringGetDatum(c"{}".as_ptr()));
        }

        JSON_BEHAVIOR_TRUE => {
            val = BoolGetDatum(true);
            typid = BOOLOID as Oid;
            len = size_of::<bool>() as c_int;
            isbyval = true;
        }

        JSON_BEHAVIOR_FALSE => {
            val = BoolGetDatum(false);
            typid = BOOLOID as Oid;
            len = size_of::<bool>() as c_int;
            isbyval = true;
        }

        JSON_BEHAVIOR_NULL | JSON_BEHAVIOR_UNKNOWN | JSON_BEHAVIOR_EMPTY => {
            val = 0 as Datum;
            isnull = true;
            typid = INT4OID as Oid;
            len = size_of::<int32>() as c_int;
            isbyval = true;
        }

        /* These two behavior types are handled by the caller. */
        JSON_BEHAVIOR_DEFAULT | JSON_BEHAVIOR_ERROR => {
            Assert!(false);
        }

        _ => {
            elog!(ERROR, "unrecognized SQL/JSON behavior %d", btype as c_int);
        }
    }

    con = makeConst(typid, -1, InvalidOid, len, val, isnull, isbyval);
    (*con).location = location;

    con as *mut Node
}
