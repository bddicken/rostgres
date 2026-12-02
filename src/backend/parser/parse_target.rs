/*-------------------------------------------------------------------------
 *
 * parse_target.rs
 *	  handle target lists
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_target.rs
 *
 * Ported from parse_target.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(transformTargetEntry(_, _, _, _, _, _));
pg_check_decl!(transformTargetList(_, _, _));
pg_check_decl!(transformExpressionList(_, _, _, _));
pg_check_decl!(resolveTargetListUnknowns(_, _));
pg_check_decl!(markTargetListOrigins(_, _));
pg_check_decl!(transformAssignedExpr(_, _, _, _, _, _, _));
pg_check_decl!(updateTargetListEntry(_, _, _, _, _, _));
pg_check_decl!(transformAssignmentIndirection(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));
pg_check_decl!(checkInsertTargets(_, _, _));
pg_check_decl!(expandRecordVariable(_, _, _));
pg_check_decl!(FigureColname(_));
pg_check_decl!(FigureIndexColname(_));

/*
 * transformTargetEntry()
 *	Transform any ordinary "expression-type" node into a targetlist entry.
 *	This is exported so that parse_clause.c can generate targetlist entries
 *	for ORDER/GROUP BY items that are not already in the targetlist.
 *
 * node		the (untransformed) parse tree for the value expression.
 * expr		the transformed expression, or NULL if caller didn't do it yet.
 * exprKind expression kind (EXPR_KIND_SELECT_TARGET, etc)
 * colname	the column name to be assigned, or NULL if none yet set.
 * resjunk	true if the target should be marked resjunk, ie, it is not
 *			wanted in the final projected tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformTargetEntry(
    pstate: *mut ParseState,
    node: *mut Node,
    mut expr: *mut Node,
    exprKind: ParseExprKind,
    mut colname: *mut c_char,
    resjunk: bool,
) -> *mut TargetEntry {
    /* Transform the node if caller didn't do it already */
    if expr.is_null() {
        /*
         * If it's a SetToDefault node and we should allow that, pass it
         * through unmodified.  (transformExpr will throw the appropriate
         * error if we're disallowing it.)
         */
        if exprKind == EXPR_KIND_UPDATE_SOURCE && IsA(node, T_SetToDefault) {
            expr = node;
        } else {
            expr = transformExpr(pstate, node, exprKind);
        }
    }

    if colname.is_null() && !resjunk {
        /*
         * Generate a suitable column name for a column without any explicit
         * 'AS ColumnName' clause.
         */
        colname = FigureColname(node);
    }

    /* pstate->p_next_resno++: the old value is passed */
    let resno: c_int = (*pstate).p_next_resno;
    (*pstate).p_next_resno += 1;
    makeTargetEntry(expr as *mut Expr, resno as AttrNumber, colname, resjunk)
}

/*
 * transformTargetList()
 * Turns a list of ResTarget's into a list of TargetEntry's.
 *
 * This code acts mostly the same for SELECT, UPDATE, or RETURNING lists;
 * the main thing is to transform the given expressions (the "val" fields).
 * The exprKind parameter distinguishes these cases when necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformTargetList(
    pstate: *mut ParseState,
    targetlist: *mut List,
    exprKind: ParseExprKind,
) -> *mut List {
    let mut p_target: *mut List = NIL;
    let expand_star: bool;
    let mut o_target: *mut ListCell;

    /* Shouldn't have any leftover multiassign items at start */
    Assert!((*pstate).p_multiassign_exprs == NIL);

    /* Expand "something.*" in SELECT and RETURNING, but not UPDATE */
    expand_star = exprKind != EXPR_KIND_UPDATE_SOURCE;

    foreach!(o_target, targetlist, {
        let res: *mut ResTarget = *lfirst(o_target) as *mut ResTarget;

        /*
         * Check for "something.*".  Depending on the complexity of the
         * "something", the star could appear as the last field in ColumnRef,
         * or as the last indirection item in A_Indirection.
         */
        if expand_star {
            if IsA((*res).val, T_ColumnRef) {
                let cref: *mut ColumnRef = (*res).val as *mut ColumnRef;

                if IsA(*llast((*cref).fields), T_A_Star) {
                    /* It is something.*, expand into multiple items */
                    p_target = list_concat(p_target, ExpandColumnRefStar(pstate, cref, true));
                    continue;
                }
            } else if IsA((*res).val, T_A_Indirection) {
                let ind: *mut A_Indirection = (*res).val as *mut A_Indirection;

                if IsA(*llast((*ind).indirection), T_A_Star) {
                    /* It is something.*, expand into multiple items */
                    p_target =
                        list_concat(p_target, ExpandIndirectionStar(pstate, ind, true, exprKind));
                    continue;
                }
            }
        }

        /*
         * Not "something.*", or we want to treat that as a plain whole-row
         * variable, so transform as a single expression
         */
        p_target = lappend(
            p_target,
            transformTargetEntry(pstate, (*res).val, null_mut(), exprKind, (*res).name, false)
                as *mut _,
        );
    });

    /*
     * If any multiassign resjunk items were created, attach them to the end
     * of the targetlist.  This should only happen in an UPDATE tlist.  We
     * don't need to worry about numbering of these items; transformUpdateStmt
     * will set their resnos.
     */
    if !(*pstate).p_multiassign_exprs.is_null() {
        Assert!(exprKind == EXPR_KIND_UPDATE_SOURCE);
        p_target = list_concat(p_target, (*pstate).p_multiassign_exprs);
        (*pstate).p_multiassign_exprs = NIL;
    }

    p_target
}

/*
 * transformExpressionList()
 *
 * This is the identical transformation to transformTargetList, except that
 * the input list elements are bare expressions without ResTarget decoration,
 * and the output elements are likewise just expressions without TargetEntry
 * decoration.  Also, we don't expect any multiassign constructs within the
 * list, so there's nothing to do for that.  We use this for ROW() and
 * VALUES() constructs.
 *
 * exprKind is not enough to tell us whether to allow SetToDefault, so
 * an additional flag is needed for that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformExpressionList(
    pstate: *mut ParseState,
    exprlist: *mut List,
    exprKind: ParseExprKind,
    allowDefault: bool,
) -> *mut List {
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, exprlist, {
        let mut e: *mut Node = *lfirst(lc) as *mut Node;

        /*
         * Check for "something.*".  Depending on the complexity of the
         * "something", the star could appear as the last field in ColumnRef,
         * or as the last indirection item in A_Indirection.
         */
        if IsA(e, T_ColumnRef) {
            let cref: *mut ColumnRef = e as *mut ColumnRef;

            if IsA(*llast((*cref).fields), T_A_Star) {
                /* It is something.*, expand into multiple items */
                result = list_concat(result, ExpandColumnRefStar(pstate, cref, false));
                continue;
            }
        } else if IsA(e, T_A_Indirection) {
            let ind: *mut A_Indirection = e as *mut A_Indirection;

            if IsA(*llast((*ind).indirection), T_A_Star) {
                /* It is something.*, expand into multiple items */
                result = list_concat(result, ExpandIndirectionStar(pstate, ind, false, exprKind));
                continue;
            }
        }

        /*
         * Not "something.*", so transform as a single expression.  If it's a
         * SetToDefault node and we should allow that, pass it through
         * unmodified.  (transformExpr will throw the appropriate error if
         * we're disallowing it.)
         */
        if allowDefault && IsA(e, T_SetToDefault) {
            /* do nothing */
        } else {
            e = transformExpr(pstate, e, exprKind);
        }

        result = lappend(result, e as *mut _);
    });

    result
}

/*
 * resolveTargetListUnknowns()
 *		Convert any unknown-type targetlist entries to type TEXT.
 *
 * We do this after we've exhausted all other ways of identifying the output
 * column types of a query.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resolveTargetListUnknowns(pstate: *mut ParseState, targetlist: *mut List) {
    let mut l: *mut ListCell;

    foreach!(l, targetlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;
        let restype: Oid = exprType((*tle).expr as *const Node);

        if restype == UNKNOWNOID as Oid {
            (*tle).expr = coerce_type(
                pstate,
                (*tle).expr as *mut Node,
                restype,
                TEXTOID as Oid,
                -1,
                COERCION_IMPLICIT,
                COERCE_IMPLICIT_CAST,
                -1,
            ) as *mut Expr;
        }
    });
}

/*
 * markTargetListOrigins()
 *		Mark targetlist columns that are simple Vars with the source
 *		table's OID and column number.
 *
 * Currently, this is done only for SELECT targetlists and RETURNING lists,
 * since we only need the info if we are going to send it to the frontend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn markTargetListOrigins(pstate: *mut ParseState, targetlist: *mut List) {
    let mut l: *mut ListCell;

    foreach!(l, targetlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        markTargetListOrigin(pstate, tle, (*tle).expr as *mut Var, 0);
    });
}

/*
 * markTargetListOrigin()
 *		If 'var' is a Var of a plain relation, mark 'tle' with its origin
 *
 * levelsup is an extra offset to interpret the Var's varlevelsup correctly.
 *
 * Note that we do not drill down into views, but report the view as the
 * column owner.  There's also no need to drill down into joins: if we see
 * a join alias Var, it must be a merged JOIN USING column (or possibly a
 * whole-row Var); that is not a direct reference to any plain table column,
 * so we don't report it.
 */
unsafe fn markTargetListOrigin(
    pstate: *mut ParseState,
    tle: *mut TargetEntry,
    var: *mut Var,
    levelsup: c_int,
) {
    pg_func!(markTargetListOrigin);
    let netlevelsup: c_int;
    let rte: *mut RangeTblEntry;
    let attnum: AttrNumber;

    if var.is_null() || !IsA(var, T_Var) {
        return;
    }
    /* Index + int is computed in unsigned int */
    netlevelsup = (*var).varlevelsup.wrapping_add(levelsup as Index) as c_int;
    rte = GetRTEByRangeTablePosn(pstate, (*var).varno, netlevelsup);
    attnum = (*var).varattno;

    match (*rte).rtekind {
        RTE_RELATION => {
            /* It's a table or view, report it */
            (*tle).resorigtbl = (*rte).relid;
            (*tle).resorigcol = attnum;
        }
        RTE_SUBQUERY => {
            /* Subselect-in-FROM: copy up from the subselect */
            if attnum as c_int != InvalidAttrNumber {
                let ste: *mut TargetEntry = get_tle_by_resno((*(*rte).subquery).targetList, attnum);

                if ste.is_null() || (*ste).resjunk {
                    elog!(
                        ERROR,
                        "subquery %s does not have attribute %d",
                        (*(*rte).eref).aliasname,
                        attnum as c_int
                    );
                }
                (*tle).resorigtbl = (*ste).resorigtbl;
                (*tle).resorigcol = (*ste).resorigcol;
            }
        }
        RTE_JOIN | RTE_FUNCTION | RTE_VALUES | RTE_TABLEFUNC | RTE_NAMEDTUPLESTORE | RTE_RESULT => {
            /* not a simple relation, leave it unmarked */
        }
        RTE_CTE => 'case: {
            /*
             * CTE reference: copy up from the subquery, if possible. If the
             * RTE is a recursive self-reference then we can't do anything
             * because we haven't finished analyzing it yet. However, it's no
             * big loss because we must be down inside the recursive term of a
             * recursive CTE, and so any markings on the current targetlist
             * are not going to affect the results anyway.
             */
            if attnum as c_int != InvalidAttrNumber && !(*rte).self_reference {
                let cte: *mut CommonTableExpr = GetCTEForRTE(pstate, rte, netlevelsup);
                let ste: *mut TargetEntry;
                let tl: *mut List = GetCTETargetList(cte);
                let mut extra_cols: c_int = 0;

                /*
                 * RTE for CTE will already have the search and cycle columns
                 * added, but the subquery won't, so skip looking those up.
                 */
                if !(*cte).search_clause.is_null() {
                    extra_cols += 1;
                }
                if !(*cte).cycle_clause.is_null() {
                    extra_cols += 2;
                }
                if extra_cols != 0
                    && attnum as c_int > list_length(tl)
                    && attnum as c_int <= list_length(tl) + extra_cols
                {
                    break 'case;
                }

                ste = get_tle_by_resno(tl, attnum);
                if ste.is_null() || (*ste).resjunk {
                    elog!(
                        ERROR,
                        "CTE %s does not have attribute %d",
                        (*(*rte).eref).aliasname,
                        attnum as c_int
                    );
                }
                (*tle).resorigtbl = (*ste).resorigtbl;
                (*tle).resorigcol = (*ste).resorigcol;
            }
        }
        RTE_GROUP => { /* We couldn't get here: the RTE_GROUP RTE has not been added */ }
        _ => {}
    }
}

/*
 * transformAssignedExpr()
 *	This is used in INSERT and UPDATE statements only.  It prepares an
 *	expression for assignment to a column of the target table.
 *	This includes coercing the given value to the target column's type
 *	(if necessary), and dealing with any subfield names or subscripts
 *	attached to the target column itself.  The input expression has
 *	already been through transformExpr().
 *
 * pstate		parse state
 * expr			expression to be modified
 * exprKind		indicates which type of statement we're dealing with
 *				(EXPR_KIND_INSERT_TARGET or EXPR_KIND_UPDATE_TARGET)
 * colname		target column name (ie, name of attribute to be assigned to)
 * attrno		target attribute number
 * indirection	subscripts/field names for target column, if any
 * location		error cursor position for the target column, or -1
 *
 * Returns the modified expression.
 *
 * Note: location points at the target column name (SET target or INSERT
 * column name list entry), and must therefore be -1 in an INSERT that
 * omits the column name list.  So we should usually prefer to use
 * exprLocation(expr) for errors that can happen in a default INSERT.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformAssignedExpr(
    pstate: *mut ParseState,
    mut expr: *mut Expr,
    exprKind: ParseExprKind,
    colname: *const c_char,
    attrno: c_int,
    indirection: *mut List,
    location: c_int,
) -> *mut Expr {
    pg_func!(transformAssignedExpr);
    let rd: Relation = (*pstate).p_target_relation;
    let type_id: Oid; /* type of value provided */
    let attrtype: Oid; /* type of target column */
    let attrtypmod: int32;
    let attrcollation: Oid; /* collation of target column */
    let sv_expr_kind: ParseExprKind;

    /*
     * Save and restore identity of expression type we're parsing.  We must
     * set p_expr_kind here because we can parse subscripts without going
     * through transformExpr().
     */
    Assert!(exprKind == EXPR_KIND_INSERT_TARGET || exprKind == EXPR_KIND_UPDATE_TARGET);
    sv_expr_kind = (*pstate).p_expr_kind;
    (*pstate).p_expr_kind = exprKind;

    Assert!(!rd.is_null());
    if attrno <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot assign to system column \"%s\"", colname),
            parser_errposition(pstate, location)
        );
    }
    attrtype = attnumTypeId(rd, attrno);
    attrtypmod = (*TupleDescAttr((*rd).rd_att, attrno - 1)).atttypmod;
    attrcollation = (*TupleDescAttr((*rd).rd_att, attrno - 1)).attcollation;

    /*
     * If the expression is a DEFAULT placeholder, insert the attribute's
     * type/typmod/collation into it so that exprType etc will report the
     * right things.  (We expect that the eventually substituted default
     * expression will in fact have this type and typmod.  The collation
     * likely doesn't matter, but let's set it correctly anyway.)  Also,
     * reject trying to update a subfield or array element with DEFAULT, since
     * there can't be any default for portions of a column.
     */
    if !expr.is_null() && IsA(expr, T_SetToDefault) {
        let def: *mut SetToDefault = expr as *mut SetToDefault;

        (*def).typeId = attrtype;
        (*def).typeMod = attrtypmod;
        (*def).collation = attrcollation;
        if !indirection.is_null() {
            if IsA(*linitial(indirection), T_A_Indices) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot set an array element to DEFAULT"),
                    parser_errposition(pstate, location)
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot set a subfield to DEFAULT"),
                    parser_errposition(pstate, location)
                );
            }
        }
    }

    /* Now we can use exprType() safely. */
    type_id = exprType(expr as *const Node);

    /*
     * If there is indirection on the target column, prepare an array or
     * subfield assignment expression.  This will generate a new column value
     * that the source value has been inserted into, which can then be placed
     * in the new tuple constructed by INSERT or UPDATE.
     */
    if !indirection.is_null() {
        let colVar: *mut Node;

        if exprKind == EXPR_KIND_INSERT_TARGET {
            /*
             * The command is INSERT INTO table (col.something) ... so there
             * is not really a source value to work with. Insert a NULL
             * constant as the source value.
             */
            colVar = makeNullConst(attrtype, attrtypmod, attrcollation) as *mut Node;
        } else {
            /*
             * Build a Var for the column to be updated.
             */
            let var: *mut Var;

            var = makeVar(
                (*(*pstate).p_target_nsitem).p_rtindex,
                attrno as AttrNumber,
                attrtype,
                attrtypmod,
                attrcollation,
                0,
            );
            (*var).location = location;

            colVar = var as *mut Node;
        }

        expr = transformAssignmentIndirection(
            pstate,
            colVar,
            colname,
            false,
            attrtype,
            attrtypmod,
            attrcollation,
            indirection,
            list_head(indirection),
            expr as *mut Node,
            COERCION_ASSIGNMENT,
            location,
        ) as *mut Expr;
    } else {
        /*
         * For normal non-qualified target column, do type checking and
         * coercion.
         */
        let orig_expr: *mut Node = expr as *mut Node;

        expr = coerce_to_target_type(
            pstate,
            orig_expr,
            type_id,
            attrtype,
            attrtypmod,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        ) as *mut Expr;
        if expr.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "column \"%s\" is of type %s but expression is of type %s",
                    colname,
                    format_type_be(attrtype),
                    format_type_be(type_id)
                ),
                errhint!("You will need to rewrite or cast the expression."),
                parser_errposition(pstate, exprLocation(orig_expr))
            );
        }
    }

    (*pstate).p_expr_kind = sv_expr_kind;

    expr
}

/*
 * updateTargetListEntry()
 *	This is used in UPDATE statements (and ON CONFLICT DO UPDATE)
 *	only.  It prepares an UPDATE TargetEntry for assignment to a
 *	column of the target table.  This includes coercing the given
 *	value to the target column's type (if necessary), and dealing with
 *	any subfield names or subscripts attached to the target column
 *	itself.
 *
 * pstate		parse state
 * tle			target list entry to be modified
 * colname		target column name (ie, name of attribute to be assigned to)
 * attrno		target attribute number
 * indirection	subscripts/field names for target column, if any
 * location		error cursor position (should point at column name), or -1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn updateTargetListEntry(
    pstate: *mut ParseState,
    tle: *mut TargetEntry,
    colname: *mut c_char,
    attrno: c_int,
    indirection: *mut List,
    location: c_int,
) {
    /* Fix up expression as needed */
    (*tle).expr = transformAssignedExpr(
        pstate,
        (*tle).expr,
        EXPR_KIND_UPDATE_TARGET,
        colname,
        attrno,
        indirection,
        location,
    );

    /*
     * Set the resno to identify the target column --- the rewriter and
     * planner depend on this.  We also set the resname to identify the target
     * column, but this is only for debugging purposes; it should not be
     * relied on.  (In particular, it might be out of date in a stored rule.)
     */
    (*tle).resno = attrno as AttrNumber;
    (*tle).resname = colname;
}

/*
 * Process indirection (field selection or subscripting) of the target
 * column in INSERT/UPDATE/assignment.  This routine recurses for multiple
 * levels of indirection --- but note that several adjacent A_Indices nodes
 * in the indirection list are treated as a single multidimensional subscript
 * operation.
 *
 * In the initial call, basenode is a Var for the target column in UPDATE,
 * or a null Const of the target's type in INSERT, or a Param for the target
 * variable in PL/pgSQL assignment.  In recursive calls, basenode is NULL,
 * indicating that a substitute node should be consed up if needed.
 *
 * targetName is the name of the field or subfield we're assigning to, and
 * targetIsSubscripting is true if we're subscripting it.  These are just for
 * error reporting.
 *
 * targetTypeId, targetTypMod, targetCollation indicate the datatype and
 * collation of the object to be assigned to (initially the target column,
 * later some subobject).
 *
 * indirection is the list of indirection nodes, and indirection_cell is the
 * start of the sublist remaining to process.  When it's NULL, we're done
 * recursing and can just coerce and return the RHS.
 *
 * rhs is the already-transformed value to be assigned; note it has not been
 * coerced to any particular type.
 *
 * ccontext is the coercion level to use while coercing the rhs.  For
 * normal statements it'll be COERCION_ASSIGNMENT, but PL/pgSQL uses
 * a special value.
 *
 * location is the cursor error position for any errors.  (Note: this points
 * to the head of the target clause, eg "foo" in "foo.bar[baz]".  Later we
 * might want to decorate indirection cells with their own location info,
 * in which case the location argument could probably be dropped.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformAssignmentIndirection(
    pstate: *mut ParseState,
    mut basenode: *mut Node,
    targetName: *const c_char,
    targetIsSubscripting: bool,
    targetTypeId: Oid,
    targetTypMod: int32,
    targetCollation: Oid,
    indirection: *mut List,
    indirection_cell: *mut ListCell,
    mut rhs: *mut Node,
    ccontext: CoercionContext,
    location: c_int,
) -> *mut Node {
    pg_func!(transformAssignmentIndirection);
    let result: *mut Node;
    let mut subscripts: *mut List = NIL;
    let mut i: *mut ListCell;

    if !indirection_cell.is_null() && basenode.is_null() {
        /*
         * Set up a substitution.  We abuse CaseTestExpr for this.  It's safe
         * to do so because the only nodes that will be above the CaseTestExpr
         * in the finished expression will be FieldStore and SubscriptingRef
         * nodes. (There could be other stuff in the tree, but it will be
         * within other child fields of those node types.)
         */
        let ctest: *mut CaseTestExpr = makeNode::<CaseTestExpr>(T_CaseTestExpr);

        (*ctest).typeId = targetTypeId;
        (*ctest).typeMod = targetTypMod;
        (*ctest).collation = targetCollation;
        basenode = ctest as *mut Node;
    }

    /*
     * We have to split any field-selection operations apart from
     * subscripting.  Adjacent A_Indices nodes have to be treated as a single
     * multidimensional subscript operation.
     */
    for_each_cell!(i, indirection, indirection_cell, {
        let n: *mut Node = *lfirst(i) as *mut Node;

        if IsA(n, T_A_Indices) {
            subscripts = lappend(subscripts, n as *mut _);
        } else if IsA(n, T_A_Star) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("row expansion via \"*\" is not supported here"),
                parser_errposition(pstate, location)
            );
        } else {
            let fstore: *mut FieldStore;
            let baseTypeId: Oid;
            let mut baseTypeMod: int32;
            let typrelid: Oid;
            let attnum: AttrNumber;
            let mut fieldTypeId: Oid = InvalidOid; /* uninitialized in the C */
            let mut fieldTypMod: int32 = 0; /* uninitialized in the C */
            let mut fieldCollation: Oid = InvalidOid; /* uninitialized in the C */

            Assert!(IsA(n, T_String));

            /* process subscripts before this field selection */
            if !subscripts.is_null() {
                /* recurse, and then return because we're done */
                return transformAssignmentSubscripts(
                    pstate,
                    basenode,
                    targetName,
                    targetTypeId,
                    targetTypMod,
                    targetCollation,
                    subscripts,
                    indirection,
                    i,
                    rhs,
                    ccontext,
                    location,
                );
            }

            /* No subscripts, so can process field selection here */

            /*
             * Look up the composite type, accounting for possibility that
             * what we are given is a domain over composite.
             */
            baseTypeMod = targetTypMod;
            baseTypeId = getBaseTypeAndTypmod(targetTypeId, &raw mut baseTypeMod);

            typrelid = typeidTypeRelid(baseTypeId);
            if typrelid == InvalidOid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "cannot assign to field \"%s\" of column \"%s\" because its type %s is not a composite type",
                        strVal(n),
                        targetName,
                        format_type_be(targetTypeId)
                    ),
                    parser_errposition(pstate, location)
                );
            }

            attnum = get_attnum(typrelid, strVal(n));
            if attnum as c_int == InvalidAttrNumber {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!(
                        "cannot assign to field \"%s\" of column \"%s\" because there is no such column in data type %s",
                        strVal(n),
                        targetName,
                        format_type_be(targetTypeId)
                    ),
                    parser_errposition(pstate, location)
                );
            }
            if attnum < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!("cannot assign to system column \"%s\"", strVal(n)),
                    parser_errposition(pstate, location)
                );
            }

            get_atttypetypmodcoll(
                typrelid,
                attnum,
                &raw mut fieldTypeId,
                &raw mut fieldTypMod,
                &raw mut fieldCollation,
            );

            /* recurse to create appropriate RHS for field assign */
            rhs = transformAssignmentIndirection(
                pstate,
                null_mut(),
                strVal(n),
                false,
                fieldTypeId,
                fieldTypMod,
                fieldCollation,
                indirection,
                lnext(indirection, i),
                rhs,
                ccontext,
                location,
            );

            /* and build a FieldStore node */
            fstore = makeNode::<FieldStore>(T_FieldStore);
            (*fstore).arg = basenode as *mut Expr;
            (*fstore).newvals = list_make1(rhs);
            (*fstore).fieldnums = list_make1_int(attnum as c_int);
            (*fstore).resulttype = baseTypeId;

            /*
             * If target is a domain, apply constraints.  Notice that this
             * isn't totally right: the expression tree we build would check
             * the domain's constraints on a composite value with only this
             * one field populated or updated, possibly leading to an unwanted
             * failure.  The rewriter will merge together any subfield
             * assignments to the same table column, resulting in the domain's
             * constraints being checked only once after we've assigned to all
             * the fields that the INSERT or UPDATE means to.
             */
            if baseTypeId != targetTypeId {
                return coerce_to_domain(
                    fstore as *mut Node,
                    baseTypeId,
                    baseTypeMod,
                    targetTypeId,
                    COERCION_IMPLICIT,
                    COERCE_IMPLICIT_CAST,
                    location,
                    false,
                );
            }

            return fstore as *mut Node;
        }
    });

    /* process trailing subscripts, if any */
    if !subscripts.is_null() {
        /* recurse, and then return because we're done */
        return transformAssignmentSubscripts(
            pstate,
            basenode,
            targetName,
            targetTypeId,
            targetTypMod,
            targetCollation,
            subscripts,
            indirection,
            null_mut(),
            rhs,
            ccontext,
            location,
        );
    }

    /* base case: just coerce RHS to match target type ID */

    result = coerce_to_target_type(
        pstate,
        rhs,
        exprType(rhs),
        targetTypeId,
        targetTypMod,
        ccontext,
        COERCE_IMPLICIT_CAST,
        -1,
    );
    if result.is_null() {
        if targetIsSubscripting {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "subscripted assignment to \"%s\" requires type %s but expression is of type %s",
                    targetName,
                    format_type_be(targetTypeId),
                    format_type_be(exprType(rhs))
                ),
                errhint!("You will need to rewrite or cast the expression."),
                parser_errposition(pstate, location)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "subfield \"%s\" is of type %s but expression is of type %s",
                    targetName,
                    format_type_be(targetTypeId),
                    format_type_be(exprType(rhs))
                ),
                errhint!("You will need to rewrite or cast the expression."),
                parser_errposition(pstate, location)
            );
        }
    }

    result
}

/*
 * helper for transformAssignmentIndirection: process container assignment
 */
#[allow(clippy::too_many_arguments)]
unsafe fn transformAssignmentSubscripts(
    pstate: *mut ParseState,
    basenode: *mut Node,
    targetName: *const c_char,
    targetTypeId: Oid,
    targetTypMod: int32,
    targetCollation: Oid,
    subscripts: *mut List,
    indirection: *mut List,
    next_indirection: *mut ListCell,
    mut rhs: *mut Node,
    ccontext: CoercionContext,
    location: c_int,
) -> *mut Node {
    pg_func!(transformAssignmentSubscripts);
    let mut result: *mut Node;
    let sbsref: *mut SubscriptingRef;
    let mut containerType: Oid;
    let mut containerTypMod: int32;
    let typeNeeded: Oid;
    let typmodNeeded: int32;
    let collationNeeded: Oid;

    Assert!(subscripts != NIL);

    /* Identify the actual container type involved */
    containerType = targetTypeId;
    containerTypMod = targetTypMod;
    transformContainerType(&raw mut containerType, &raw mut containerTypMod);

    /* Process subscripts and identify required type for RHS */
    sbsref = transformContainerSubscripts(
        pstate,
        basenode,
        containerType,
        containerTypMod,
        subscripts,
        true,
    );

    typeNeeded = (*sbsref).refrestype;
    typmodNeeded = (*sbsref).reftypmod;

    /*
     * Container normally has same collation as its elements, but there's an
     * exception: we might be subscripting a domain over a container type.  In
     * that case use collation of the base type.  (This is shaky for arbitrary
     * subscripting semantics, but it doesn't matter all that much since we
     * only use this to label the collation of a possible CaseTestExpr.)
     */
    if containerType == targetTypeId {
        collationNeeded = targetCollation;
    } else {
        collationNeeded = get_typcollation(containerType);
    }

    /* recurse to create appropriate RHS for container assign */
    rhs = transformAssignmentIndirection(
        pstate,
        null_mut(),
        targetName,
        true,
        typeNeeded,
        typmodNeeded,
        collationNeeded,
        indirection,
        next_indirection,
        rhs,
        ccontext,
        location,
    );

    /*
     * Insert the already-properly-coerced RHS into the SubscriptingRef.  Then
     * set refrestype and reftypmod back to the container type's values.
     */
    (*sbsref).refassgnexpr = rhs as *mut Expr;
    (*sbsref).refrestype = containerType;
    (*sbsref).reftypmod = containerTypMod;

    result = sbsref as *mut Node;

    /*
     * If target was a domain over container, need to coerce up to the domain.
     * As in transformAssignmentIndirection, this coercion is premature if the
     * query assigns to multiple elements of the container; but we'll fix that
     * during query rewrite.
     */
    if containerType != targetTypeId {
        let resulttype: Oid = exprType(result);

        result = coerce_to_target_type(
            pstate,
            result,
            resulttype,
            targetTypeId,
            targetTypMod,
            ccontext,
            COERCE_IMPLICIT_CAST,
            -1,
        );
        /* can fail if we had int2vector/oidvector, but not for true domains */
        if result.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_CANNOT_COERCE),
                errmsg!(
                    "cannot cast type %s to %s",
                    format_type_be(resulttype),
                    format_type_be(targetTypeId)
                ),
                parser_errposition(pstate, location)
            );
        }
    }

    result
}

/*
 * checkInsertTargets -
 *	  generate a list of INSERT column targets if not supplied, or
 *	  test supplied column names to make sure they are in target table.
 *	  Also return an integer list of the columns' attribute numbers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkInsertTargets(
    pstate: *mut ParseState,
    mut cols: *mut List,
    attrnos: *mut *mut List,
) -> *mut List {
    pg_func!(checkInsertTargets);
    *attrnos = NIL;

    if cols == NIL {
        /*
         * Generate default column list for INSERT.
         */
        let numcol: c_int = RelationGetNumberOfAttributes((*pstate).p_target_relation) as c_int;

        let mut i: c_int;

        i = 0;
        while i < numcol {
            let col: *mut ResTarget;
            let attr: Form_pg_attribute;

            attr = TupleDescAttr((*(*pstate).p_target_relation).rd_att, i);

            if (*attr).attisdropped {
                i += 1;
                continue;
            }

            col = makeNode::<ResTarget>(T_ResTarget);
            (*col).name = pstrdup(NameStr(&raw const (*attr).attname));
            (*col).indirection = NIL;
            (*col).val = null_mut();
            (*col).location = -1;
            cols = lappend(cols, col as *mut _);
            *attrnos = lappend_int(*attrnos, i + 1);
            i += 1;
        }
    } else {
        /*
         * Do initial validation of user-supplied INSERT column list.
         */
        let mut wholecols: *mut Bitmapset = null_mut();
        let mut partialcols: *mut Bitmapset = null_mut();
        let mut tl: *mut ListCell;

        foreach!(tl, cols, {
            let col: *mut ResTarget = *lfirst(tl) as *mut ResTarget;
            let name: *mut c_char = (*col).name;
            let attrno: c_int;

            /* Lookup column name, ereport on failure */
            attrno = attnameAttNum((*pstate).p_target_relation, name, false);
            if attrno == InvalidAttrNumber {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!(
                        "column \"%s\" of relation \"%s\" does not exist",
                        name,
                        RelationGetRelationName((*pstate).p_target_relation)
                    ),
                    parser_errposition(pstate, (*col).location)
                );
            }

            /*
             * Check for duplicates, but only of whole columns --- we allow
             * INSERT INTO foo (col.subcol1, col.subcol2)
             */
            if (*col).indirection == NIL {
                /* whole column; must not have any other assignment */
                if bms_is_member(attrno, wholecols) || bms_is_member(attrno, partialcols) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_COLUMN),
                        errmsg!("column \"%s\" specified more than once", name),
                        parser_errposition(pstate, (*col).location)
                    );
                }
                wholecols = bms_add_member(wholecols, attrno);
            } else {
                /* partial column; must not have any whole assignment */
                if bms_is_member(attrno, wholecols) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_COLUMN),
                        errmsg!("column \"%s\" specified more than once", name),
                        parser_errposition(pstate, (*col).location)
                    );
                }
                partialcols = bms_add_member(partialcols, attrno);
            }

            *attrnos = lappend_int(*attrnos, attrno);
        });
    }

    cols
}

/*
 * ExpandColumnRefStar()
 *		Transforms foo.* into a list of expressions or targetlist entries.
 *
 * This handles the case where '*' appears as the last or only item in a
 * ColumnRef.  The code is shared between the case of foo.* at the top level
 * in a SELECT target list (where we want TargetEntry nodes in the result)
 * and foo.* in a ROW() or VALUES() construct (where we want just bare
 * expressions).
 *
 * The referenced columns are marked as requiring SELECT access.
 */
unsafe fn ExpandColumnRefStar(
    pstate: *mut ParseState,
    cref: *mut ColumnRef,
    make_target_entry: bool,
) -> *mut List {
    pg_func!(ExpandColumnRefStar);
    let fields: *mut List = (*cref).fields;
    let numnames: c_int = list_length(fields);

    if numnames == 1 {
        /*
         * Target item is a bare '*', expand all tables
         *
         * (e.g., SELECT * FROM emp, dept)
         *
         * Since the grammar only accepts bare '*' at top level of SELECT, we
         * need not handle the make_target_entry==false case here.
         */
        Assert!(make_target_entry);
        ExpandAllTables(pstate, (*cref).location)
    } else {
        /*
         * Target item is relation.*, expand that table
         *
         * (e.g., SELECT emp.*, dname FROM emp, dept)
         *
         * Note: this code is a lot like transformColumnRef; it's tempting to
         * call that instead and then replace the resulting whole-row Var with
         * a list of Vars.  However, that would leave us with the relation's
         * selectedCols bitmap showing the whole row as needing select
         * permission, as well as the individual columns.  That would be
         * incorrect (since columns added later shouldn't need select
         * permissions).  We could try to remove the whole-row permission bit
         * after the fact, but duplicating code is less messy.
         */
        let mut nspname: *mut c_char = null_mut();
        let mut relname: *mut c_char = null_mut();
        let mut nsitem: *mut ParseNamespaceItem = null_mut();
        let mut levels_up: c_int = 0; /* uninitialized in the C */
        /* the C's anonymous enum */
        #[derive(Clone, Copy)]
        #[allow(clippy::upper_case_acronyms)]
        enum crserr_t {
            CRSERR_NO_RTE,
            CRSERR_WRONG_DB,
            CRSERR_TOO_MANY,
        }
        use crserr_t::*;
        let mut crserr: crserr_t = CRSERR_NO_RTE;

        /*
         * Give the PreParseColumnRefHook, if any, first shot.  If it returns
         * non-null then we should use that expression.
         */
        if (*pstate).p_pre_columnref_hook.is_some() {
            let node: *mut Node;

            node = (*pstate).p_pre_columnref_hook.unwrap_unchecked()(pstate, cref);
            if !node.is_null() {
                return ExpandRowReference(pstate, node, make_target_entry);
            }
        }

        match numnames {
            2 => {
                relname = strVal(*linitial(fields));
                nsitem = refnameNamespaceItem(
                    pstate,
                    nspname,
                    relname,
                    (*cref).location,
                    &raw mut levels_up,
                );
            }
            3 => {
                nspname = strVal(*linitial(fields));
                relname = strVal(*lsecond(fields));
                nsitem = refnameNamespaceItem(
                    pstate,
                    nspname,
                    relname,
                    (*cref).location,
                    &raw mut levels_up,
                );
            }
            4 => 'case: {
                let catname: *mut c_char = strVal(*linitial(fields));

                /*
                 * We check the catalog name and then ignore it.
                 */
                if strcmp(catname, get_database_name(MyDatabaseId)) != 0 {
                    crserr = CRSERR_WRONG_DB;
                    break 'case;
                }
                nspname = strVal(*lsecond(fields));
                relname = strVal(*lthird(fields));
                nsitem = refnameNamespaceItem(
                    pstate,
                    nspname,
                    relname,
                    (*cref).location,
                    &raw mut levels_up,
                );
            }
            _ => {
                crserr = CRSERR_TOO_MANY;
            }
        }

        /*
         * Now give the PostParseColumnRefHook, if any, a chance. We cheat a
         * bit by passing the RangeTblEntry, not a Var, as the planned
         * translation.  (A single Var wouldn't be strictly correct anyway.
         * This convention allows hooks that really care to know what is
         * happening.  It might be better to pass the nsitem, but we'd have to
         * promote that struct to a full-fledged Node type so that callees
         * could identify its type.)
         */
        if (*pstate).p_post_columnref_hook.is_some() {
            let node: *mut Node;

            node = (*pstate).p_post_columnref_hook.unwrap_unchecked()(
                pstate,
                cref,
                (if !nsitem.is_null() {
                    (*nsitem).p_rte
                } else {
                    null_mut()
                }) as *mut Node,
            );
            if !node.is_null() {
                if !nsitem.is_null() {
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
                return ExpandRowReference(pstate, node, make_target_entry);
            }
        }

        /*
         * Throw error if no translation found.
         */
        if nsitem.is_null() {
            match crserr {
                CRSERR_NO_RTE => {
                    errorMissingRTE(pstate, makeRangeVar(nspname, relname, (*cref).location));
                }
                CRSERR_WRONG_DB => {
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
                CRSERR_TOO_MANY => {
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
            }
        }

        /*
         * OK, expand the nsitem into fields.
         */
        ExpandSingleTable(
            pstate,
            nsitem,
            levels_up,
            (*cref).location,
            make_target_entry,
        )
    }
}

/*
 * ExpandAllTables()
 *		Transforms '*' (in the target list) into a list of targetlist entries.
 *
 * tlist entries are generated for each relation visible for unqualified
 * column name access.  We do not consider qualified-name-only entries because
 * that would include input tables of aliasless JOINs, NEW/OLD pseudo-entries,
 * etc.
 *
 * The referenced relations/columns are marked as requiring SELECT access.
 */
unsafe fn ExpandAllTables(pstate: *mut ParseState, location: c_int) -> *mut List {
    pg_func!(ExpandAllTables);
    let mut target: *mut List = NIL;
    let mut found_table: bool = false;
    let mut l: *mut ListCell;

    foreach!(l, (*pstate).p_namespace, {
        let nsitem: *mut ParseNamespaceItem = *lfirst(l) as *mut ParseNamespaceItem;

        /* Ignore table-only items */
        if !(*nsitem).p_cols_visible {
            continue;
        }
        /* Should not have any lateral-only items when parsing targetlist */
        Assert!(!(*nsitem).p_lateral_only);
        /* Remember we found a p_cols_visible item */
        found_table = true;

        target = list_concat(target, expandNSItemAttrs(pstate, nsitem, 0, true, location));
    });

    /*
     * Check for "SELECT *;".  We do it this way, rather than checking for
     * target == NIL, because we want to allow SELECT * FROM a zero_column
     * table.
     */
    if !found_table {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("SELECT * with no tables specified is not valid"),
            parser_errposition(pstate, location)
        );
    }

    target
}

/*
 * ExpandIndirectionStar()
 *		Transforms foo.* into a list of expressions or targetlist entries.
 *
 * This handles the case where '*' appears as the last item in A_Indirection.
 * The code is shared between the case of foo.* at the top level in a SELECT
 * target list (where we want TargetEntry nodes in the result) and foo.* in
 * a ROW() or VALUES() construct (where we want just bare expressions).
 * For robustness, we use a separate "make_target_entry" flag to control
 * this rather than relying on exprKind.
 */
unsafe fn ExpandIndirectionStar(
    pstate: *mut ParseState,
    mut ind: *mut A_Indirection,
    make_target_entry: bool,
    exprKind: ParseExprKind,
) -> *mut List {
    let expr: *mut Node;

    /* Strip off the '*' to create a reference to the rowtype object */
    ind = copyObject(ind);
    (*ind).indirection = list_truncate((*ind).indirection, list_length((*ind).indirection) - 1);

    /* And transform that */
    expr = transformExpr(pstate, ind as *mut Node, exprKind);

    /* Expand the rowtype expression into individual fields */
    ExpandRowReference(pstate, expr, make_target_entry)
}

/*
 * ExpandSingleTable()
 *		Transforms foo.* into a list of expressions or targetlist entries.
 *
 * This handles the case where foo has been determined to be a simple
 * reference to an RTE, so we can just generate Vars for the expressions.
 *
 * The referenced columns are marked as requiring SELECT access.
 */
unsafe fn ExpandSingleTable(
    pstate: *mut ParseState,
    nsitem: *mut ParseNamespaceItem,
    sublevels_up: c_int,
    location: c_int,
    make_target_entry: bool,
) -> *mut List {
    if make_target_entry {
        /* expandNSItemAttrs handles permissions marking */
        expandNSItemAttrs(pstate, nsitem, sublevels_up, true, location)
    } else {
        let rte: *mut RangeTblEntry = (*nsitem).p_rte;
        let perminfo: *mut RTEPermissionInfo = (*nsitem).p_perminfo;
        let vars: *mut List;
        let mut l: *mut ListCell;

        vars = expandNSItemVars(pstate, nsitem, sublevels_up, location, null_mut());

        /*
         * Require read access to the table.  This is normally redundant with
         * the markVarForSelectPriv calls below, but not if the table has zero
         * columns.  We need not do anything if the nsitem is for a join: its
         * component tables will have been marked ACL_SELECT when they were
         * added to the rangetable.  (This step changes things only for the
         * target relation of UPDATE/DELETE, which cannot be under a join.)
         */
        if (*rte).rtekind == RTE_RELATION {
            Assert!(!perminfo.is_null());
            (*perminfo).requiredPerms |= ACL_SELECT as AclMode;
        }

        /* Require read access to each column */
        foreach!(l, vars, {
            let var: *mut Var = *lfirst(l) as *mut Var;

            markVarForSelectPriv(pstate, var);
        });

        vars
    }
}

/*
 * ExpandRowReference()
 *		Transforms foo.* into a list of expressions or targetlist entries.
 *
 * This handles the case where foo is an arbitrary expression of composite
 * type.
 */
unsafe fn ExpandRowReference(
    pstate: *mut ParseState,
    expr: *mut Node,
    make_target_entry: bool,
) -> *mut List {
    let mut result: *mut List = NIL;
    let tupleDesc: TupleDesc;
    let numAttrs: c_int;
    let mut i: c_int;

    /*
     * If the rowtype expression is a whole-row Var, we can expand the fields
     * as simple Vars.  Note: if the RTE is a relation, this case leaves us
     * with its RTEPermissionInfo's selectedCols bitmap showing the whole row
     * as needing select permission, as well as the individual columns.
     * However, we can only get here for weird notations like (table.*).*, so
     * it's not worth trying to clean up --- arguably, the permissions marking
     * is correct anyway for such cases.
     */
    if IsA(expr, T_Var) && (*(expr as *mut Var)).varattno as c_int == InvalidAttrNumber {
        let var: *mut Var = expr as *mut Var;
        let nsitem: *mut ParseNamespaceItem;

        nsitem = GetNSItemByVar(pstate, var);
        return ExpandSingleTable(
            pstate,
            nsitem,
            (*var).varlevelsup as c_int,
            (*var).location,
            make_target_entry,
        );
    }

    /*
     * Otherwise we have to do it the hard way.  Our current implementation is
     * to generate multiple copies of the expression and do FieldSelects.
     * (This can be pretty inefficient if the expression involves nontrivial
     * computation :-(.)
     *
     * Verify it's a composite type, and get the tupdesc.
     * get_expr_result_tupdesc() handles this conveniently.
     *
     * If it's a Var of type RECORD, we have to work even harder: we have to
     * find what the Var refers to, and pass that to get_expr_result_tupdesc.
     * That task is handled by expandRecordVariable().
     */
    if IsA(expr, T_Var) && (*(expr as *mut Var)).vartype == RECORDOID as Oid {
        tupleDesc = expandRecordVariable(pstate, expr as *mut Var, 0);
    } else {
        tupleDesc = get_expr_result_tupdesc(expr, false);
    }
    Assert!(!tupleDesc.is_null());

    /* Generate a list of references to the individual fields */
    numAttrs = (*tupleDesc).natts;
    i = 0;
    while i < numAttrs {
        let att: Form_pg_attribute = TupleDescAttr(tupleDesc, i);
        let fselect: *mut FieldSelect;

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        fselect = makeNode::<FieldSelect>(T_FieldSelect);
        (*fselect).arg = copyObject(expr) as *mut Expr;
        (*fselect).fieldnum = (i + 1) as AttrNumber;
        (*fselect).resulttype = (*att).atttypid;
        (*fselect).resulttypmod = (*att).atttypmod;
        /* save attribute's collation for parse_collate.c */
        (*fselect).resultcollid = (*att).attcollation;

        if make_target_entry {
            /* add TargetEntry decoration */
            let te: *mut TargetEntry;

            /* pstate->p_next_resno++: the old value is passed */
            let resno: c_int = (*pstate).p_next_resno;
            (*pstate).p_next_resno += 1;
            te = makeTargetEntry(
                fselect as *mut Expr,
                resno as AttrNumber,
                pstrdup(NameStr(&raw const (*att).attname)),
                false,
            );
            result = lappend(result, te as *mut _);
        } else {
            result = lappend(result, fselect as *mut _);
        }
        i += 1;
    }

    result
}

/*
 * expandRecordVariable
 *		Get the tuple descriptor for a Var of type RECORD, if possible.
 *
 * Since no actual table or view column is allowed to have type RECORD, such
 * a Var must refer to a JOIN or FUNCTION RTE or to a subquery output.  We
 * drill down to find the ultimate defining expression and attempt to infer
 * the tupdesc from it.  We ereport if we can't determine the tupdesc.
 *
 * levelsup is an extra offset to interpret the Var's varlevelsup correctly
 * when recursing.  Outside callers should pass zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expandRecordVariable(
    mut pstate: *mut ParseState,
    var: *mut Var,
    levelsup: c_int,
) -> TupleDesc {
    pg_func!(expandRecordVariable);
    let tupleDesc: TupleDesc;
    let netlevelsup: c_int;
    let rte: *mut RangeTblEntry;
    let attnum: AttrNumber;
    let mut expr: *mut Node;

    /* Check my caller didn't mess up */
    Assert!(IsA(var, T_Var));
    Assert!((*var).vartype == RECORDOID as Oid);

    /*
     * Note: it's tempting to use GetNSItemByRangeTablePosn here so that we
     * can use expandNSItemVars instead of expandRTE; but that does not work
     * for some of the recursion cases below, where we have consed up a
     * ParseState that lacks p_namespace data.
     */
    /* Index + int is computed in unsigned int */
    netlevelsup = (*var).varlevelsup.wrapping_add(levelsup as Index) as c_int;
    rte = GetRTEByRangeTablePosn(pstate, (*var).varno, netlevelsup);
    attnum = (*var).varattno;

    if attnum as c_int == InvalidAttrNumber {
        /* Whole-row reference to an RTE, so expand the known fields */
        let mut names: *mut List = NIL; /* filled in by expandRTE */
        let mut vars: *mut List = NIL; /* filled in by expandRTE */
        let mut lname: *mut ListCell;
        let mut lvar: *mut ListCell;
        let mut i: c_int;

        expandRTE(
            rte,
            (*var).varno,
            0,
            (*var).varreturningtype,
            (*var).location,
            false,
            &raw mut names,
            &raw mut vars,
        );

        tupleDesc = CreateTemplateTupleDesc(list_length(vars));
        i = 1;
        forboth!(lname, names, lvar, vars, {
            let label: *mut c_char = strVal(*lfirst(lname));
            let varnode: *mut Node = *lfirst(lvar) as *mut Node;

            TupleDescInitEntry(
                tupleDesc,
                i as AttrNumber,
                label,
                exprType(varnode),
                exprTypmod(varnode),
                0,
            );
            TupleDescInitEntryCollation(tupleDesc, i as AttrNumber, exprCollation(varnode));
            i += 1;
        });
        Assert!(lname.is_null() && lvar.is_null()); /* lists same length? */

        TupleDescFinalize(tupleDesc);

        return tupleDesc;
    }

    expr = var as *mut Node; /* default if we can't drill down */

    match (*rte).rtekind {
        RTE_RELATION | RTE_VALUES | RTE_NAMEDTUPLESTORE | RTE_RESULT => {
            /*
             * This case should not occur: a column of a table, values list,
             * or ENR shouldn't have type RECORD.  Fall through and fail (most
             * likely) at the bottom.
             */
        }
        RTE_SUBQUERY => {
            /* Subselect-in-FROM: examine sub-select's output expr */
            let ste: *mut TargetEntry = get_tle_by_resno((*(*rte).subquery).targetList, attnum);

            if ste.is_null() || (*ste).resjunk {
                elog!(
                    ERROR,
                    "subquery %s does not have attribute %d",
                    (*(*rte).eref).aliasname,
                    attnum as c_int
                );
            }
            expr = (*ste).expr as *mut Node;
            if IsA(expr, T_Var) {
                /*
                 * Recurse into the sub-select to see what its Var refers
                 * to.  We have to build an additional level of ParseState
                 * to keep in step with varlevelsup in the subselect;
                 * furthermore, the subquery RTE might be from an outer
                 * query level, in which case the ParseState for the
                 * subselect must have that outer level as parent.
                 */
                let mut mypstate: ParseState = core::mem::zeroed(); /* = {0} */

                /* this loop must work, since GetRTEByRangeTablePosn did */
                let mut level: Index = 0;
                while level < netlevelsup as Index {
                    pstate = (*pstate).parentParseState;
                    level += 1;
                }
                mypstate.parentParseState = pstate;
                mypstate.p_rtable = (*(*rte).subquery).rtable;
                /* don't bother filling the rest of the fake pstate */

                return expandRecordVariable(&raw mut mypstate, expr as *mut Var, 0);
            }
            /* else fall through to inspect the expression */
        }
        RTE_JOIN => {
            /* Join RTE --- recursively inspect the alias variable */
            Assert!(attnum > 0 && attnum as c_int <= list_length((*rte).joinaliasvars));
            expr = list_nth((*rte).joinaliasvars, attnum as c_int - 1) as *mut Node;
            Assert!(!expr.is_null());
            /* We intentionally don't strip implicit coercions here */
            if IsA(expr, T_Var) {
                return expandRecordVariable(pstate, expr as *mut Var, netlevelsup);
            }
            /* else fall through to inspect the expression */
        }
        RTE_FUNCTION => {
            /*
             * We couldn't get here unless a function is declared with one of
             * its result columns as RECORD, which is not allowed.
             */
        }
        RTE_TABLEFUNC => {
            /*
             * Table function cannot have columns with RECORD type.
             */
        }
        RTE_CTE => {
            /* CTE reference: examine subquery's output expr */
            if !(*rte).self_reference {
                let cte: *mut CommonTableExpr = GetCTEForRTE(pstate, rte, netlevelsup);
                let ste: *mut TargetEntry;

                ste = get_tle_by_resno(GetCTETargetList(cte), attnum);
                if ste.is_null() || (*ste).resjunk {
                    elog!(
                        ERROR,
                        "CTE %s does not have attribute %d",
                        (*(*rte).eref).aliasname,
                        attnum as c_int
                    );
                }
                expr = (*ste).expr as *mut Node;
                if IsA(expr, T_Var) {
                    /*
                     * Recurse into the CTE to see what its Var refers to. We
                     * have to build an additional level of ParseState to keep
                     * in step with varlevelsup in the CTE; furthermore it
                     * could be an outer CTE (compare SUBQUERY case above).
                     */
                    let mut mypstate: ParseState = core::mem::zeroed(); /* = {0} */

                    /* this loop must work, since GetCTEForRTE did */
                    /* Index + int is computed in unsigned int */
                    let mut level: Index = 0;
                    while level < (*rte).ctelevelsup.wrapping_add(netlevelsup as Index) {
                        pstate = (*pstate).parentParseState;
                        level += 1;
                    }
                    mypstate.parentParseState = pstate;
                    mypstate.p_rtable = (*((*cte).ctequery as *mut Query)).rtable;
                    /* don't bother filling the rest of the fake pstate */

                    return expandRecordVariable(&raw mut mypstate, expr as *mut Var, 0);
                }
                /* else fall through to inspect the expression */
            }
        }
        RTE_GROUP => {
            /*
             * We couldn't get here: the RTE_GROUP RTE has not been added.
             */
        }
        _ => {}
    }

    /*
     * We now have an expression we can't expand any more, so see if
     * get_expr_result_tupdesc() can do anything with it.
     */
    get_expr_result_tupdesc(expr, false)
}

/*
 * FigureColname -
 *	  if the name of the resulting column is not specified in the target
 *	  list, we have to guess a suitable name.  The SQL spec provides some
 *	  guidance, but not much...
 *
 * Note that the argument is the *untransformed* parse tree for the target
 * item.  This is a shade easier to work with than the transformed tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FigureColname(node: *mut Node) -> *mut c_char {
    let mut name: *mut c_char = null_mut();

    let _ = FigureColnameInternal(node, &raw mut name);
    if !name.is_null() {
        return name;
    }
    /* default result if we can't guess anything */
    c"?column?".as_ptr() as *mut c_char
}

/*
 * FigureIndexColname -
 *	  choose the name for an expression column in an index
 *
 * This is actually just like FigureColname, except we return NULL if
 * we can't pick a good name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FigureIndexColname(node: *mut Node) -> *mut c_char {
    let mut name: *mut c_char = null_mut();

    let _ = FigureColnameInternal(node, &raw mut name);
    name
}

/*
 * FigureColnameInternal -
 *	  internal workhorse for FigureColname
 *
 * Return value indicates strength of confidence in result:
 *		0 - no information
 *		1 - second-best name choice
 *		2 - good name choice
 * The return value is actually only used internally.
 * If the result isn't zero, *name is set to the chosen name.
 */
unsafe fn FigureColnameInternal(node: *mut Node, name: *mut *mut c_char) -> c_int {
    pg_func!(FigureColnameInternal);
    let mut strength: c_int = 0;

    if node.is_null() {
        return strength;
    }

    match nodeTag(node) {
        T_ColumnRef => {
            let mut fname: *mut c_char = null_mut();
            let mut l: *mut ListCell;

            /* find last field name, if any, ignoring "*" */
            foreach!(l, (*(node as *mut ColumnRef)).fields, {
                let i: *mut Node = *lfirst(l) as *mut Node;

                if IsA(i, T_String) {
                    fname = strVal(i);
                }
            });
            if !fname.is_null() {
                *name = fname;
                return 2;
            }
        }
        T_A_Indirection => {
            let ind: *mut A_Indirection = node as *mut A_Indirection;
            let mut fname: *mut c_char = null_mut();
            let mut l: *mut ListCell;

            /* find last field name, if any, ignoring "*" and subscripts */
            foreach!(l, (*ind).indirection, {
                let i: *mut Node = *lfirst(l) as *mut Node;

                if IsA(i, T_String) {
                    fname = strVal(i);
                }
            });
            if !fname.is_null() {
                *name = fname;
                return 2;
            }
            return FigureColnameInternal((*ind).arg, name);
        }
        T_FuncCall => {
            *name = strVal(*llast((*(node as *mut FuncCall)).funcname));
            return 2;
        }
        T_A_Expr => {
            if (*(node as *mut A_Expr)).kind == AEXPR_NULLIF {
                /* make nullif() act like a regular function */
                *name = c"nullif".as_ptr() as *mut c_char;
                return 2;
            }
        }
        T_TypeCast => {
            strength = FigureColnameInternal((*(node as *mut TypeCast)).arg, name);
            if strength <= 1 {
                if !(*(node as *mut TypeCast)).typeName.is_null() {
                    *name = strVal(*llast((*(*(node as *mut TypeCast)).typeName).names));
                    return 1;
                }
            }
        }
        T_CollateClause => {
            return FigureColnameInternal((*(node as *mut CollateClause)).arg, name);
        }
        T_GroupingFunc => {
            /* make GROUPING() act like a regular function */
            *name = c"grouping".as_ptr() as *mut c_char;
            return 2;
        }
        T_MergeSupportFunc => {
            /* make MERGE_ACTION() act like a regular function */
            *name = c"merge_action".as_ptr() as *mut c_char;
            return 2;
        }
        T_SubLink => match (*(node as *mut SubLink)).subLinkType {
            EXISTS_SUBLINK => {
                *name = c"exists".as_ptr() as *mut c_char;
                return 2;
            }
            ARRAY_SUBLINK => {
                *name = c"array".as_ptr() as *mut c_char;
                return 2;
            }
            EXPR_SUBLINK => {
                /* Get column name of the subquery's single target */
                let sublink: *mut SubLink = node as *mut SubLink;
                let query: *mut Query = (*sublink).subselect as *mut Query;

                /*
                 * The subquery has probably already been transformed,
                 * but let's be careful and check that.  (The reason
                 * we can see a transformed subquery here is that
                 * transformSubLink is lazy and modifies the SubLink
                 * node in-place.)
                 */
                if IsA(query, T_Query) {
                    let te: *mut TargetEntry = *linitial((*query).targetList) as *mut TargetEntry;

                    if !(*te).resname.is_null() {
                        *name = (*te).resname;
                        return 2;
                    }
                }
            }
            /* As with other operator-like nodes, these have no names */
            MULTIEXPR_SUBLINK | ALL_SUBLINK | ANY_SUBLINK | ROWCOMPARE_SUBLINK | CTE_SUBLINK => {}
            _ => {}
        },
        T_CaseExpr => {
            strength =
                FigureColnameInternal((*(node as *mut CaseExpr)).defresult as *mut Node, name);
            if strength <= 1 {
                *name = c"case".as_ptr() as *mut c_char;
                return 1;
            }
        }
        T_A_ArrayExpr => {
            /* make ARRAY[] act like a function */
            *name = c"array".as_ptr() as *mut c_char;
            return 2;
        }
        T_RowExpr => {
            /* make ROW() act like a function */
            *name = c"row".as_ptr() as *mut c_char;
            return 2;
        }
        T_CoalesceExpr => {
            /* make coalesce() act like a regular function */
            *name = c"coalesce".as_ptr() as *mut c_char;
            return 2;
        }
        T_MinMaxExpr => {
            /* make greatest/least act like a regular function */
            match (*(node as *mut MinMaxExpr)).op {
                IS_GREATEST => {
                    *name = c"greatest".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_LEAST => {
                    *name = c"least".as_ptr() as *mut c_char;
                    return 2;
                }
                _ => {}
            }
        }
        T_SQLValueFunction => {
            /* make these act like a function or variable */
            match (*(node as *mut SQLValueFunction)).op {
                SVFOP_CURRENT_DATE => {
                    *name = c"current_date".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_CURRENT_TIME | SVFOP_CURRENT_TIME_N => {
                    *name = c"current_time".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_CURRENT_TIMESTAMP | SVFOP_CURRENT_TIMESTAMP_N => {
                    *name = c"current_timestamp".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_LOCALTIME | SVFOP_LOCALTIME_N => {
                    *name = c"localtime".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_LOCALTIMESTAMP | SVFOP_LOCALTIMESTAMP_N => {
                    *name = c"localtimestamp".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_CURRENT_ROLE => {
                    *name = c"current_role".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_CURRENT_USER => {
                    *name = c"current_user".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_USER => {
                    *name = c"user".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_SESSION_USER => {
                    *name = c"session_user".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_CURRENT_CATALOG => {
                    *name = c"current_catalog".as_ptr() as *mut c_char;
                    return 2;
                }
                SVFOP_CURRENT_SCHEMA => {
                    *name = c"current_schema".as_ptr() as *mut c_char;
                    return 2;
                }
                _ => {}
            }
        }
        T_XmlExpr => {
            /* make SQL/XML functions act like a regular function */
            match (*(node as *mut XmlExpr)).op {
                IS_XMLCONCAT => {
                    *name = c"xmlconcat".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_XMLELEMENT => {
                    *name = c"xmlelement".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_XMLFOREST => {
                    *name = c"xmlforest".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_XMLPARSE => {
                    *name = c"xmlparse".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_XMLPI => {
                    *name = c"xmlpi".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_XMLROOT => {
                    *name = c"xmlroot".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_XMLSERIALIZE => {
                    *name = c"xmlserialize".as_ptr() as *mut c_char;
                    return 2;
                }
                IS_DOCUMENT => { /* nothing */ }
                _ => {}
            }
        }
        T_XmlSerialize => {
            /* make XMLSERIALIZE act like a regular function */
            *name = c"xmlserialize".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonParseExpr => {
            /* make JSON act like a regular function */
            *name = c"json".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonScalarExpr => {
            /* make JSON_SCALAR act like a regular function */
            *name = c"json_scalar".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonSerializeExpr => {
            /* make JSON_SERIALIZE act like a regular function */
            *name = c"json_serialize".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonObjectConstructor => {
            /* make JSON_OBJECT act like a regular function */
            *name = c"json_object".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonArrayConstructor | T_JsonArrayQueryConstructor => {
            /* make JSON_ARRAY act like a regular function */
            *name = c"json_array".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonObjectAgg => {
            /* make JSON_OBJECTAGG act like a regular function */
            *name = c"json_objectagg".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonArrayAgg => {
            /* make JSON_ARRAYAGG act like a regular function */
            *name = c"json_arrayagg".as_ptr() as *mut c_char;
            return 2;
        }
        T_JsonFuncExpr => {
            /* make SQL/JSON functions act like a regular function */
            match (*(node as *mut JsonFuncExpr)).op {
                JSON_EXISTS_OP => {
                    *name = c"json_exists".as_ptr() as *mut c_char;
                    return 2;
                }
                JSON_QUERY_OP => {
                    *name = c"json_query".as_ptr() as *mut c_char;
                    return 2;
                }
                JSON_VALUE_OP => {
                    *name = c"json_value".as_ptr() as *mut c_char;
                    return 2;
                }
                /* JSON_TABLE_OP can't happen here. */
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized JsonExpr op: %d",
                        (*(node as *mut JsonFuncExpr)).op as c_int
                    );
                }
            }
        }
        _ => {}
    }

    strength
}
