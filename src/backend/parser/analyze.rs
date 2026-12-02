/*-------------------------------------------------------------------------
 *
 * analyze.rs
 *	  transform the raw parse tree into a query tree
 *
 * For optimizable statements, we are careful to obtain a suitable lock on
 * each referenced table, and other modules of the backend preserve or
 * re-obtain these locks before depending on the results.  It is therefore
 * okay to do significant semantic analysis of these statements.  For
 * utility commands, no locks are obtained here (and if they were, we could
 * not be sure we'd still have them at execution).  Hence the general rule
 * for utility commands is to just dump them into a Query node untransformed.
 * DECLARE CURSOR, EXPLAIN, and CREATE TABLE AS are exceptions because they
 * contain optimizable statements, which we should transform.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	src/backend/parser/analyze.rs
 *
 * Ported from analyze.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(parse_analyze_fixedparams(_, _, _, _, _));
pg_check_decl!(parse_analyze_varparams(_, _, _, _, _));
pg_check_decl!(parse_analyze_withcb(_, _, _, _, _));
pg_check_decl!(parse_sub_analyze(_, _, _, _, _));
pg_check_decl!(transformTopLevelStmt(_, _));
pg_check_decl!(transformStmt(_, _));
pg_check_decl!(stmt_requires_parse_analysis(_));
pg_check_decl!(analyze_requires_snapshot(_));
pg_check_decl!(query_requires_rewrite_plan(_));
pg_check_decl!(transformInsertRow(_, _, _, _, _, _));
pg_check_decl!(BuildOnConflictExcludedTargetlist(_, _));
pg_check_decl!(makeSortGroupClauseForSetOp(_, _));
pg_check_decl!(transformUpdateTargetList(_, _));
pg_check_decl!(transformReturningClause(_, _, _, _));
pg_check_decl!(LCS_asString(_));
pg_check_decl!(CheckSelectLocking(_, _));
pg_check_decl!(applyLockingClause(_, _, _, _, _));

/* Passthrough data for transformPLAssignStmtTarget */
#[repr(C)]
struct SelectStmtPassthrough {
    stmt: *mut PLAssignStmt, /* the assignment statement */
    target: *mut Node,       /* node representing the target variable */
    indirection: *mut List,  /* indirection yet to be applied to target */
}

/* layout as the C compiler gives it (sizeof, offsetof) */
const _: () = assert!(size_of::<SelectStmtPassthrough>() == 24);
const _: () = assert!(offset_of!(SelectStmtPassthrough, stmt) == 0);
const _: () = assert!(offset_of!(SelectStmtPassthrough, target) == 8);
const _: () = assert!(offset_of!(SelectStmtPassthrough, indirection) == 16);

/* Hook for plugins to get control at end of parse analysis */
#[unsafe(no_mangle)]
pub static mut post_parse_analyze_hook: post_parse_analyze_hook_type = None;

/* the hook variable has the type parser/analyze.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut post_parse_analyze_hook_type; 2] = [
            &raw mut pg_sys::post_parse_analyze_hook,
            &raw mut post_parse_analyze_hook,
        ];
    }
};

/*
 * parse_analyze_fixedparams
 *		Analyze a raw parse tree and transform it to Query form.
 *
 * Optionally, information about $n parameter types can be supplied.
 * References to $n indexes not defined by paramTypes[] are disallowed.
 *
 * The result is a Query node.  Optimizable statements require considerable
 * transformation, while utility-type statements are simply hung off
 * a dummy CMD_UTILITY Query node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_analyze_fixedparams(
    parseTree: *mut RawStmt,
    sourceText: *const c_char,
    paramTypes: *const Oid,
    numParams: c_int,
    queryEnv: *mut QueryEnvironment,
) -> *mut Query {
    let pstate: *mut ParseState = make_parsestate(null_mut());
    let query: *mut Query;
    let mut jstate: *mut JumbleState = null_mut();

    Assert!(!sourceText.is_null()); /* required as of 8.4 */

    (*pstate).p_sourcetext = sourceText;

    if numParams > 0 {
        setup_parse_fixed_parameters(pstate, paramTypes, numParams);
    }

    (*pstate).p_queryEnv = queryEnv;

    query = transformTopLevelStmt(pstate, parseTree);

    if IsQueryIdEnabled() {
        jstate = JumbleQuery(query);
    }

    if (&raw const post_parse_analyze_hook).read().is_some() {
        (&raw const post_parse_analyze_hook)
            .read()
            .unwrap_unchecked()(pstate, query, jstate);
    }

    free_parsestate(pstate);

    pgstat_report_query_id((*query).queryId, false);

    query
}

/*
 * parse_analyze_varparams
 *
 * This variant is used when it's okay to deduce information about $n
 * symbol datatypes from context.  The passed-in paramTypes[] array can
 * be modified or enlarged (via repalloc).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_analyze_varparams(
    parseTree: *mut RawStmt,
    sourceText: *const c_char,
    paramTypes: *mut *mut Oid,
    numParams: *mut c_int,
    queryEnv: *mut QueryEnvironment,
) -> *mut Query {
    let pstate: *mut ParseState = make_parsestate(null_mut());
    let query: *mut Query;
    let mut jstate: *mut JumbleState = null_mut();

    Assert!(!sourceText.is_null()); /* required as of 8.4 */

    (*pstate).p_sourcetext = sourceText;

    setup_parse_variable_parameters(pstate, paramTypes, numParams);

    (*pstate).p_queryEnv = queryEnv;

    query = transformTopLevelStmt(pstate, parseTree);

    /* make sure all is well with parameter types */
    check_variable_parameters(pstate, query);

    if IsQueryIdEnabled() {
        jstate = JumbleQuery(query);
    }

    if (&raw const post_parse_analyze_hook).read().is_some() {
        (&raw const post_parse_analyze_hook)
            .read()
            .unwrap_unchecked()(pstate, query, jstate);
    }

    free_parsestate(pstate);

    pgstat_report_query_id((*query).queryId, false);

    query
}

/*
 * parse_analyze_withcb
 *
 * This variant is used when the caller supplies their own parser callback to
 * resolve parameters and possibly other things.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_analyze_withcb(
    parseTree: *mut RawStmt,
    sourceText: *const c_char,
    parserSetup: ParserSetupHook,
    parserSetupArg: *mut c_void,
    queryEnv: *mut QueryEnvironment,
) -> *mut Query {
    let pstate: *mut ParseState = make_parsestate(null_mut());
    let query: *mut Query;
    let mut jstate: *mut JumbleState = null_mut();

    Assert!(!sourceText.is_null()); /* required as of 8.4 */

    (*pstate).p_sourcetext = sourceText;
    (*pstate).p_queryEnv = queryEnv;
    parserSetup.unwrap_unchecked()(pstate, parserSetupArg);

    query = transformTopLevelStmt(pstate, parseTree);

    if IsQueryIdEnabled() {
        jstate = JumbleQuery(query);
    }

    if (&raw const post_parse_analyze_hook).read().is_some() {
        (&raw const post_parse_analyze_hook)
            .read()
            .unwrap_unchecked()(pstate, query, jstate);
    }

    free_parsestate(pstate);

    pgstat_report_query_id((*query).queryId, false);

    query
}

/*
 * parse_sub_analyze
 *		Entry point for recursively analyzing a sub-statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_sub_analyze(
    parseTree: *mut Node,
    parentParseState: *mut ParseState,
    parentCTE: *mut CommonTableExpr,
    locked_from_parent: bool,
    resolve_unknowns: bool,
) -> *mut Query {
    let pstate: *mut ParseState = make_parsestate(parentParseState);
    let query: *mut Query;

    (*pstate).p_parent_cte = parentCTE;
    (*pstate).p_locked_from_parent = locked_from_parent;
    (*pstate).p_resolve_unknowns = resolve_unknowns;

    query = transformStmt(pstate, parseTree);

    free_parsestate(pstate);

    query
}

/*
 * transformTopLevelStmt -
 *	  transform a Parse tree into a Query tree.
 *
 * This function is just responsible for transferring statement location data
 * from the RawStmt into the finished Query.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformTopLevelStmt(
    pstate: *mut ParseState,
    parseTree: *mut RawStmt,
) -> *mut Query {
    let result: *mut Query;

    /* We're at top level, so allow SELECT INTO */
    result = transformOptionalSelectInto(pstate, (*parseTree).stmt);

    (*result).stmt_location = (*parseTree).stmt_location;
    (*result).stmt_len = (*parseTree).stmt_len;

    result
}

/*
 * transformOptionalSelectInto -
 *	  If SELECT has INTO, convert it to CREATE TABLE AS.
 *
 * The only thing we do here that we don't do in transformStmt() is to
 * convert SELECT ... INTO into CREATE TABLE AS.  Since utility statements
 * aren't allowed within larger statements, this is only allowed at the top
 * of the parse tree, and so we only try it before entering the recursive
 * transformStmt() processing.
 */
unsafe fn transformOptionalSelectInto(
    pstate: *mut ParseState,
    mut parseTree: *mut Node,
) -> *mut Query {
    if IsA(parseTree, T_SelectStmt) {
        let mut stmt: *mut SelectStmt = parseTree as *mut SelectStmt;

        /* If it's a set-operation tree, drill down to leftmost SelectStmt */
        while !stmt.is_null() && (*stmt).op != SETOP_NONE {
            stmt = (*stmt).larg;
        }
        Assert!(!stmt.is_null() && IsA(stmt, T_SelectStmt) && (*stmt).larg.is_null());

        if !(*stmt).intoClause.is_null() {
            let ctas: *mut CreateTableAsStmt = makeNode(T_CreateTableAsStmt);

            (*ctas).query = parseTree;
            (*ctas).into = (*stmt).intoClause;
            (*ctas).objtype = OBJECT_TABLE;
            (*ctas).is_select_into = true;

            /*
             * Remove the intoClause from the SelectStmt.  This makes it safe
             * for transformSelectStmt to complain if it finds intoClause set
             * (implying that the INTO appeared in a disallowed place).
             */
            (*stmt).intoClause = null_mut();

            parseTree = ctas as *mut Node;
        }
    }

    transformStmt(pstate, parseTree)
}

/*
 * transformStmt -
 *	  recursively transform a Parse tree into a Query tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformStmt(
    pstate: *mut ParseState,
    parseTree: *mut Node,
) -> *mut Query {
    let result: *mut Query;

    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    {
        /*
         * We apply debug_raw_expression_coverage_test testing to basic DML
         * statements; we can't just run it on everything because
         * raw_expression_tree_walker() doesn't claim to handle utility
         * statements.
         */
        if Debug_raw_expression_coverage_test {
            match nodeTag(parseTree) {
                T_SelectStmt | T_InsertStmt | T_UpdateStmt | T_DeleteStmt | T_MergeStmt => {
                    let _ = test_raw_expression_coverage(parseTree, null_mut());
                }
                _ => {}
            }
        }
    } /* DEBUG_NODE_TESTS_ENABLED */

    /*
     * Caution: when changing the set of statement types that have non-default
     * processing here, see also stmt_requires_parse_analysis() and
     * analyze_requires_snapshot().
     */
    match nodeTag(parseTree) {
        /*
         * Optimizable statements
         */
        T_InsertStmt => {
            result = transformInsertStmt(pstate, parseTree as *mut InsertStmt);
        }

        T_DeleteStmt => {
            result = transformDeleteStmt(pstate, parseTree as *mut DeleteStmt);
        }

        T_UpdateStmt => {
            result = transformUpdateStmt(pstate, parseTree as *mut UpdateStmt);
        }

        T_MergeStmt => {
            result = transformMergeStmt(pstate, parseTree as *mut MergeStmt);
        }

        T_SelectStmt => {
            let n: *mut SelectStmt = parseTree as *mut SelectStmt;

            if !(*n).valuesLists.is_null() {
                result = transformValuesClause(pstate, n);
            } else if (*n).op == SETOP_NONE {
                result = transformSelectStmt(pstate, n, null_mut());
            } else {
                result = transformSetOperationStmt(pstate, n);
            }
        }

        T_ReturnStmt => {
            result = transformReturnStmt(pstate, parseTree as *mut ReturnStmt);
        }

        T_PLAssignStmt => {
            result = transformPLAssignStmt(pstate, parseTree as *mut PLAssignStmt);
        }

        /*
         * Special cases
         */
        T_DeclareCursorStmt => {
            result = transformDeclareCursorStmt(pstate, parseTree as *mut DeclareCursorStmt);
        }

        T_ExplainStmt => {
            result = transformExplainStmt(pstate, parseTree as *mut ExplainStmt);
        }

        T_CreateTableAsStmt => {
            result = transformCreateTableAsStmt(pstate, parseTree as *mut CreateTableAsStmt);
        }

        T_CallStmt => {
            result = transformCallStmt(pstate, parseTree as *mut CallStmt);
        }

        _ => {
            /*
             * other statements don't require any transformation; just return
             * the original parsetree with a Query node plastered on top.
             */
            result = makeNode(T_Query);
            (*result).commandType = CMD_UTILITY;
            (*result).utilityStmt = parseTree;
        }
    }

    /* Mark as original query until we learn differently */
    (*result).querySource = QSRC_ORIGINAL;
    (*result).canSetTag = true;

    result
}

/*
 * stmt_requires_parse_analysis
 *		Returns true if parse analysis will do anything non-trivial
 *		with the given raw parse tree.
 *
 * Generally, this should return true for any statement type for which
 * transformStmt() does more than wrap a CMD_UTILITY Query around it.
 * When it returns false, the caller can assume that there is no situation
 * in which parse analysis of the raw statement could need to be re-done.
 *
 * Currently, since the rewriter and planner do nothing for CMD_UTILITY
 * Queries, a false result means that the entire parse analysis/rewrite/plan
 * pipeline will never need to be re-done.  If that ever changes, callers
 * will likely need adjustment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stmt_requires_parse_analysis(parseTree: *mut RawStmt) -> bool {
    let result: bool;

    match nodeTag((*parseTree).stmt) {
        /*
         * Optimizable statements
         */
        T_InsertStmt | T_DeleteStmt | T_UpdateStmt | T_MergeStmt | T_SelectStmt | T_ReturnStmt
        | T_PLAssignStmt => {
            result = true;
        }

        /*
         * Special cases
         */
        T_DeclareCursorStmt | T_ExplainStmt | T_CreateTableAsStmt | T_CallStmt => {
            result = true;
        }

        _ => {
            /* all other statements just get wrapped in a CMD_UTILITY Query */
            result = false;
        }
    }

    result
}

/*
 * analyze_requires_snapshot
 *		Returns true if a snapshot must be set before doing parse analysis
 *		on the given raw parse tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn analyze_requires_snapshot(parseTree: *mut RawStmt) -> bool {
    /*
     * Currently, this should return true in exactly the same cases that
     * stmt_requires_parse_analysis() does, so we just invoke that function
     * rather than duplicating it.  We keep the two entry points separate for
     * clarity of callers, since from the callers' standpoint these are
     * different conditions.
     *
     * While there may someday be a statement type for which transformStmt()
     * does something nontrivial and yet no snapshot is needed for that
     * processing, it seems likely that making such a choice would be fragile.
     * If you want to install an exception, document the reasoning for it in a
     * comment.
     */
    stmt_requires_parse_analysis(parseTree)
}

/*
 * query_requires_rewrite_plan()
 *		Returns true if rewriting or planning is non-trivial for this Query.
 *
 * This is much like stmt_requires_parse_analysis(), but applies one step
 * further down the pipeline.
 *
 * We do not provide an equivalent of analyze_requires_snapshot(): callers
 * can assume that any rewriting or planning activity needs a snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_requires_rewrite_plan(query: *mut Query) -> bool {
    let result: bool;

    if (*query).commandType != CMD_UTILITY {
        /* All optimizable statements require rewriting/planning */
        result = true;
    } else {
        /* This list should match stmt_requires_parse_analysis() */
        match nodeTag((*query).utilityStmt) {
            T_DeclareCursorStmt | T_ExplainStmt | T_CreateTableAsStmt | T_CallStmt => {
                result = true;
            }
            _ => {
                result = false;
            }
        }
    }
    result
}

/*
 * transformDeleteStmt -
 *	  transforms a Delete Statement
 */
unsafe fn transformDeleteStmt(pstate: *mut ParseState, stmt: *mut DeleteStmt) -> *mut Query {
    pg_func!(transformDeleteStmt);
    let qry: *mut Query = makeNode(T_Query);
    let nsitem: *mut ParseNamespaceItem;
    let qual: *mut Node;

    (*qry).commandType = CMD_DELETE;

    /* process the WITH clause independently of all else */
    if !(*stmt).withClause.is_null() {
        (*qry).hasRecursive = (*(*stmt).withClause).recursive;
        (*qry).cteList = transformWithClause(pstate, (*stmt).withClause);
        (*qry).hasModifyingCTE = (*pstate).p_hasModifyingCTE;
    }

    /* set up range table with just the result rel */
    (*qry).resultRelation = setTargetTable(
        pstate,
        (*stmt).relation,
        (*(*stmt).relation).inh,
        true,
        ACL_DELETE as AclMode,
    );
    nsitem = (*pstate).p_target_nsitem;

    /* disallow DELETE ... WHERE CURRENT OF on a view */
    if !(*stmt).whereClause.is_null()
        && IsA((*stmt).whereClause, T_CurrentOfExpr)
        && (*(*(*pstate).p_target_relation).rd_rel).relkind as c_char == RELKIND_VIEW as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("WHERE CURRENT OF on a view is not implemented")
        );
    }

    /* there's no DISTINCT in DELETE */
    (*qry).distinctClause = NIL;

    /* subqueries in USING cannot access the result relation */
    (*nsitem).p_lateral_only = true;
    (*nsitem).p_lateral_ok = false;

    /*
     * The USING clause is non-standard SQL syntax, and is equivalent in
     * functionality to the FROM list that can be specified for UPDATE. The
     * USING keyword is used rather than FROM because FROM is already a
     * keyword in the DELETE syntax.
     */
    transformFromClause(pstate, (*stmt).usingClause);

    /* remaining clauses can reference the result relation normally */
    (*nsitem).p_lateral_only = false;
    (*nsitem).p_lateral_ok = true;

    qual = transformWhereClause(
        pstate,
        (*stmt).whereClause,
        EXPR_KIND_WHERE,
        c"WHERE".as_ptr(),
    );

    transformReturningClause(pstate, qry, (*stmt).returningClause, EXPR_KIND_RETURNING);

    /* done building the range table and jointree */
    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, qual);

    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;
    (*qry).hasWindowFuncs = (*pstate).p_hasWindowFuncs;
    (*qry).hasTargetSRFs = (*pstate).p_hasTargetSRFs;
    (*qry).hasAggs = (*pstate).p_hasAggs;

    assign_query_collations(pstate, qry);

    /* this must be done after collations, for reliable comparison of exprs */
    if (*pstate).p_hasAggs {
        parseCheckAggregates(pstate, qry);
    }

    qry
}

/*
 * transformInsertStmt -
 *	  transform an Insert Statement
 */
unsafe fn transformInsertStmt(pstate: *mut ParseState, stmt: *mut InsertStmt) -> *mut Query {
    pg_func!(transformInsertStmt);
    let qry: *mut Query = makeNode(T_Query);
    let selectStmt: *mut SelectStmt = (*stmt).selectStmt as *mut SelectStmt;
    let mut exprList: *mut List;
    let isGeneralSelect: bool;
    let sub_rtable: *mut List;
    let sub_rteperminfos: *mut List;
    let sub_namespace: *mut List;
    let icolumns: *mut List;
    let mut attrnos: *mut List = NIL;
    let nsitem: *mut ParseNamespaceItem;
    let perminfo: *mut RTEPermissionInfo;
    let mut icols: *mut ListCell;
    let mut attnos: *mut ListCell;
    let mut lc: *mut ListCell;
    let requiresUpdatePerm: bool;
    let mut targetPerms: AclMode;

    /* There can't be any outer WITH to worry about */
    Assert!((*pstate).p_ctenamespace == NIL);

    (*qry).commandType = CMD_INSERT;

    /* process the WITH clause independently of all else */
    if !(*stmt).withClause.is_null() {
        (*qry).hasRecursive = (*(*stmt).withClause).recursive;
        (*qry).cteList = transformWithClause(pstate, (*stmt).withClause);
        (*qry).hasModifyingCTE = (*pstate).p_hasModifyingCTE;
    }

    (*qry).override_ = (*stmt).override_;

    /*
     * ON CONFLICT DO UPDATE and ON CONFLICT DO SELECT FOR UPDATE/SHARE
     * require UPDATE permission on the target relation.
     */
    requiresUpdatePerm = !(*stmt).onConflictClause.is_null()
        && ((*(*stmt).onConflictClause).action == ONCONFLICT_UPDATE
            || ((*(*stmt).onConflictClause).action == ONCONFLICT_SELECT
                && (*(*stmt).onConflictClause).lockStrength != LCS_NONE));

    /*
     * We have three cases to deal with: DEFAULT VALUES (selectStmt == NULL),
     * VALUES list, or general SELECT input.  We special-case VALUES, both for
     * efficiency and so we can handle DEFAULT specifications.
     *
     * The grammar allows attaching ORDER BY, LIMIT, FOR UPDATE, or WITH to a
     * VALUES clause.  If we have any of those, treat it as a general SELECT;
     * so it will work, but you can't use DEFAULT items together with those.
     */
    isGeneralSelect = !selectStmt.is_null()
        && ((*selectStmt).valuesLists == NIL
            || (*selectStmt).sortClause != NIL
            || !(*selectStmt).limitOffset.is_null()
            || !(*selectStmt).limitCount.is_null()
            || (*selectStmt).lockingClause != NIL
            || !(*selectStmt).withClause.is_null());

    /*
     * If a non-nil rangetable/namespace was passed in, and we are doing
     * INSERT/SELECT, arrange to pass the rangetable/rteperminfos/namespace
     * down to the SELECT.  This can only happen if we are inside a CREATE
     * RULE, and in that case we want the rule's OLD and NEW rtable entries to
     * appear as part of the SELECT's rtable, not as outer references for it.
     * (Kluge!) The SELECT's joinlist is not affected however.  We must do
     * this before adding the target table to the INSERT's rtable.
     */
    if isGeneralSelect {
        sub_rtable = (*pstate).p_rtable;
        (*pstate).p_rtable = NIL;
        sub_rteperminfos = (*pstate).p_rteperminfos;
        (*pstate).p_rteperminfos = NIL;
        sub_namespace = (*pstate).p_namespace;
        (*pstate).p_namespace = NIL;
    } else {
        sub_rtable = NIL; /* not used, but keep compiler quiet */
        sub_rteperminfos = NIL;
        sub_namespace = NIL;
    }

    /*
     * Must get write lock on INSERT target table before scanning SELECT, else
     * we will grab the wrong kind of initial lock if the target table is also
     * mentioned in the SELECT part.  Note that the target table is not added
     * to the joinlist or namespace.
     */
    targetPerms = ACL_INSERT as AclMode;
    if requiresUpdatePerm {
        targetPerms |= ACL_UPDATE as AclMode;
    }
    (*qry).resultRelation = setTargetTable(pstate, (*stmt).relation, false, false, targetPerms);

    /* Validate stmt->cols list, or build default list if no list given */
    icolumns = checkInsertTargets(pstate, (*stmt).cols, &raw mut attrnos);
    Assert!(list_length(icolumns) == list_length(attrnos));

    /*
     * Determine which variant of INSERT we have.
     */
    if selectStmt.is_null() {
        /*
         * We have INSERT ... DEFAULT VALUES.  We can handle this case by
         * emitting an empty targetlist --- all columns will be defaulted when
         * the planner expands the targetlist.
         */
        exprList = NIL;
    } else if isGeneralSelect {
        /*
         * We make the sub-pstate a child of the outer pstate so that it can
         * see any Param definitions supplied from above.  Since the outer
         * pstate's rtable and namespace are presently empty, there are no
         * side-effects of exposing names the sub-SELECT shouldn't be able to
         * see.
         */
        let sub_pstate: *mut ParseState = make_parsestate(pstate);
        let selectQuery: *mut Query;

        /*
         * Process the source SELECT.
         *
         * It is important that this be handled just like a standalone SELECT;
         * otherwise the behavior of SELECT within INSERT might be different
         * from a stand-alone SELECT. (Indeed, Postgres up through 6.5 had
         * bugs of just that nature...)
         *
         * The sole exception is that we prevent resolving unknown-type
         * outputs as TEXT.  This does not change the semantics since if the
         * column type matters semantically, it would have been resolved to
         * something else anyway.  Doing this lets us resolve such outputs as
         * the target column's type, which we handle below.
         */
        (*sub_pstate).p_rtable = sub_rtable;
        (*sub_pstate).p_rteperminfos = sub_rteperminfos;
        (*sub_pstate).p_joinexprs = NIL; /* sub_rtable has no joins */
        (*sub_pstate).p_nullingrels = NIL;
        (*sub_pstate).p_namespace = sub_namespace;
        (*sub_pstate).p_resolve_unknowns = false;

        selectQuery = transformStmt(sub_pstate, (*stmt).selectStmt);

        free_parsestate(sub_pstate);

        /* The grammar should have produced a SELECT */
        if !IsA(selectQuery, T_Query) || (*selectQuery).commandType != CMD_SELECT {
            elog!(ERROR, "unexpected non-SELECT command in INSERT ... SELECT");
        }

        /*
         * Make the source be a subquery in the INSERT's rangetable, and add
         * it to the INSERT's joinlist (but not the namespace).
         */
        nsitem = addRangeTableEntryForSubquery(pstate, selectQuery, null_mut(), false, false);
        addNSItemToQuery(pstate, nsitem, true, false, false);

        /*----------
         * Generate an expression list for the INSERT that selects all the
         * non-resjunk columns from the subquery.  (INSERT's tlist must be
         * separate from the subquery's tlist because we may add columns,
         * insert datatype coercions, etc.)
         *
         * HACK: unknown-type constants and params in the SELECT's targetlist
         * are copied up as-is rather than being referenced as subquery
         * outputs.  This is to ensure that when we try to coerce them to
         * the target column's datatype, the right things happen (see
         * special cases in coerce_type).  Otherwise, this fails:
         *		INSERT INTO foo SELECT 'bar', ... FROM baz
         *----------
         */
        exprList = NIL;
        foreach!(lc, (*selectQuery).targetList, {
            let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
            let expr: *mut Expr;

            if (*tle).resjunk {
                continue;
            }
            if !(*tle).expr.is_null()
                && (IsA((*tle).expr, T_Const) || IsA((*tle).expr, T_Param))
                && exprType((*tle).expr as *const Node) == UNKNOWNOID as Oid
            {
                expr = (*tle).expr;
            } else {
                let var: *mut Var = makeVarFromTargetEntry((*nsitem).p_rtindex, tle);

                (*var).location = exprLocation((*tle).expr as *const Node);
                expr = var as *mut Expr;
            }
            exprList = lappend(exprList, expr as *mut c_void);
        });

        /* Prepare row for assignment to target table */
        exprList = transformInsertRow(pstate, exprList, (*stmt).cols, icolumns, attrnos, false);
    } else if list_length((*selectStmt).valuesLists) > 1 {
        /*
         * Process INSERT ... VALUES with multiple VALUES sublists. We
         * generate a VALUES RTE holding the transformed expression lists, and
         * build up a targetlist containing Vars that reference the VALUES
         * RTE.
         */
        let mut exprsLists: *mut List = NIL;
        let mut coltypes: *mut List = NIL;
        let mut coltypmods: *mut List = NIL;
        let mut colcollations: *mut List = NIL;
        let mut sublist_length: c_int = -1;
        let mut lateral: bool = false;

        Assert!((*selectStmt).intoClause.is_null());

        foreach!(lc, (*selectStmt).valuesLists, {
            let mut sublist: *mut List = *lfirst(lc) as *mut List;

            /*
             * Do basic expression transformation (same as a ROW() expr, but
             * allow SetToDefault at top level)
             */
            sublist = transformExpressionList(pstate, sublist, EXPR_KIND_VALUES, true);

            /*
             * All the sublists must be the same length, *after*
             * transformation (which might expand '*' into multiple items).
             * The VALUES RTE can't handle anything different.
             */
            if sublist_length < 0 {
                /* Remember post-transformation length of first sublist */
                sublist_length = list_length(sublist);
            } else if sublist_length != list_length(sublist) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("VALUES lists must all be the same length"),
                    parser_errposition(pstate, exprLocation(sublist as *const Node))
                );
            }

            /*
             * Prepare row for assignment to target table.  We process any
             * indirection on the target column specs normally but then strip
             * off the resulting field/array assignment nodes, since we don't
             * want the parsed statement to contain copies of those in each
             * VALUES row.  (It's annoying to have to transform the
             * indirection specs over and over like this, but avoiding it
             * would take some really messy refactoring of
             * transformAssignmentIndirection.)
             */
            sublist = transformInsertRow(pstate, sublist, (*stmt).cols, icolumns, attrnos, true);

            /*
             * We must assign collations now because assign_query_collations
             * doesn't process rangetable entries.  We just assign all the
             * collations independently in each row, and don't worry about
             * whether they are consistent vertically.  The outer INSERT query
             * isn't going to care about the collations of the VALUES columns,
             * so it's not worth the effort to identify a common collation for
             * each one here.  (But note this does have one user-visible
             * consequence: INSERT ... VALUES won't complain about conflicting
             * explicit COLLATEs in a column, whereas the same VALUES
             * construct in another context would complain.)
             */
            assign_list_collations(pstate, sublist);

            exprsLists = lappend(exprsLists, sublist as *mut c_void);
        });

        /*
         * Construct column type/typmod/collation lists for the VALUES RTE.
         * Every expression in each column has been coerced to the type/typmod
         * of the corresponding target column or subfield, so it's sufficient
         * to look at the exprType/exprTypmod of the first row.  We don't care
         * about the collation labeling, so just fill in InvalidOid for that.
         */
        foreach!(lc, *linitial(exprsLists) as *mut List, {
            let val: *mut Node = *lfirst(lc) as *mut Node;

            coltypes = lappend_oid(coltypes, exprType(val));
            coltypmods = lappend_int(coltypmods, exprTypmod(val));
            colcollations = lappend_oid(colcollations, InvalidOid);
        });

        /*
         * Ordinarily there can't be any current-level Vars in the expression
         * lists, because the namespace was empty ... but if we're inside
         * CREATE RULE, then NEW/OLD references might appear.  In that case we
         * have to mark the VALUES RTE as LATERAL.
         */
        if list_length((*pstate).p_rtable) != 1 && contain_vars_of_level(exprsLists as *mut Node, 0)
        {
            lateral = true;
        }

        /*
         * Generate the VALUES RTE
         */
        nsitem = addRangeTableEntryForValues(
            pstate,
            exprsLists,
            coltypes,
            coltypmods,
            colcollations,
            null_mut(),
            lateral,
            true,
        );
        addNSItemToQuery(pstate, nsitem, true, false, false);

        /*
         * Generate list of Vars referencing the RTE
         */
        exprList = expandNSItemVars(pstate, nsitem, 0, -1, null_mut());

        /*
         * Re-apply any indirection on the target column specs to the Vars
         */
        exprList = transformInsertRow(pstate, exprList, (*stmt).cols, icolumns, attrnos, false);
    } else {
        /*
         * Process INSERT ... VALUES with a single VALUES sublist.  We treat
         * this case separately for efficiency.  The sublist is just computed
         * directly as the Query's targetlist, with no VALUES RTE.  So it
         * works just like a SELECT without any FROM.
         */
        let valuesLists: *mut List = (*selectStmt).valuesLists;

        Assert!(list_length(valuesLists) == 1);
        Assert!((*selectStmt).intoClause.is_null());

        /*
         * Do basic expression transformation (same as a ROW() expr, but allow
         * SetToDefault at top level)
         */
        exprList = transformExpressionList(
            pstate,
            *linitial(valuesLists) as *mut List,
            EXPR_KIND_VALUES_SINGLE,
            true,
        );

        /* Prepare row for assignment to target table */
        exprList = transformInsertRow(pstate, exprList, (*stmt).cols, icolumns, attrnos, false);
    }

    /*
     * Generate query's target list using the computed list of expressions.
     * Also, mark all the target columns as needing insert permissions.
     */
    perminfo = (*(*pstate).p_target_nsitem).p_perminfo;
    (*qry).targetList = NIL;
    Assert!(list_length(exprList) <= list_length(icolumns));
    forthree!(lc, exprList, icols, icolumns, attnos, attrnos, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let col: *mut ResTarget = lfirst_node::<ResTarget>(T_ResTarget, icols);
        let attr_num: AttrNumber = *lfirst_int(attnos) as AttrNumber;
        let tle: *mut TargetEntry;

        tle = makeTargetEntry(expr, attr_num, (*col).name, false);
        (*qry).targetList = lappend((*qry).targetList, tle as *mut c_void);

        (*perminfo).insertedCols = bms_add_member(
            (*perminfo).insertedCols,
            attr_num as c_int - FirstLowInvalidHeapAttributeNumber,
        );
    });

    /*
     * If we have any clauses yet to process, set the query namespace to
     * contain only the target relation, removing any entries added in a
     * sub-SELECT or VALUES list.
     */
    if !(*stmt).onConflictClause.is_null() || !(*stmt).returningClause.is_null() {
        (*pstate).p_namespace = NIL;
        addNSItemToQuery(pstate, (*pstate).p_target_nsitem, false, true, true);
    }

    /* ON CONFLICT DO SELECT requires a RETURNING clause */
    if !(*stmt).onConflictClause.is_null()
        && (*(*stmt).onConflictClause).action == ONCONFLICT_SELECT
        && (*stmt).returningClause.is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("ON CONFLICT DO SELECT requires a RETURNING clause"),
            parser_errposition(pstate, (*(*stmt).onConflictClause).location)
        );
    }

    /* Process ON CONFLICT, if any. */
    if !(*stmt).onConflictClause.is_null() {
        (*qry).onConflict = transformOnConflictClause(pstate, (*stmt).onConflictClause);
    }

    /* Process RETURNING, if any. */
    if !(*stmt).returningClause.is_null() {
        transformReturningClause(pstate, qry, (*stmt).returningClause, EXPR_KIND_RETURNING);
    }

    /* done building the range table and jointree */
    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, null_mut());

    (*qry).hasTargetSRFs = (*pstate).p_hasTargetSRFs;
    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;

    assign_query_collations(pstate, qry);

    qry
}

/*
 * Prepare an INSERT row for assignment to the target table.
 *
 * exprlist: transformed expressions for source values; these might come from
 * a VALUES row, or be Vars referencing a sub-SELECT or VALUES RTE output.
 * stmtcols: original target-columns spec for INSERT (we just test for NIL)
 * icolumns: effective target-columns spec (list of ResTarget)
 * attrnos: integer column numbers (must be same length as icolumns)
 * strip_indirection: if true, remove any field/array assignment nodes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformInsertRow(
    pstate: *mut ParseState,
    exprlist: *mut List,
    stmtcols: *mut List,
    icolumns: *mut List,
    attrnos: *mut List,
    strip_indirection: bool,
) -> *mut List {
    pg_func!(transformInsertRow);
    let mut result: *mut List;
    let mut lc: *mut ListCell;
    let mut icols: *mut ListCell;
    let mut attnos: *mut ListCell;

    /*
     * Check length of expr list.  It must not have more expressions than
     * there are target columns.  We allow fewer, but only if no explicit
     * columns list was given (the remaining columns are implicitly
     * defaulted).  Note we must check this *after* transformation because
     * that could expand '*' into multiple items.
     */
    if list_length(exprlist) > list_length(icolumns) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("INSERT has more expressions than target columns"),
            parser_errposition(
                pstate,
                exprLocation(list_nth(exprlist, list_length(icolumns)) as *const Node)
            )
        );
    }
    if stmtcols != NIL && list_length(exprlist) < list_length(icolumns) {
        /*
         * We can get here for cases like INSERT ... SELECT (a,b,c) FROM ...
         * where the user accidentally created a RowExpr instead of separate
         * columns.  Add a suitable hint if that seems to be the problem,
         * because the main error message is quite misleading for this case.
         * (If there's no stmtcols, you'll get something about data type
         * mismatch, which is less misleading so we don't worry about giving a
         * hint in that case.)
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("INSERT has more target columns than expressions"),
            if list_length(exprlist) == 1
                && count_rowexpr_columns(pstate, *linitial(exprlist) as *mut Node)
                    == list_length(icolumns)
            {
                errhint!(
                    "The insertion source is a row expression containing the same number of columns expected by the INSERT. Did you accidentally use extra parentheses?"
                )
            } else {
                0
            },
            parser_errposition(
                pstate,
                exprLocation(list_nth(icolumns, list_length(exprlist)) as *const Node)
            )
        );
    }

    /*
     * Prepare columns for assignment to target table.
     */
    result = NIL;
    forthree!(lc, exprlist, icols, icolumns, attnos, attrnos, {
        let mut expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let col: *mut ResTarget = lfirst_node::<ResTarget>(T_ResTarget, icols);
        let attno: c_int = *lfirst_int(attnos);

        /*
         * Pass a copy of the raw indirection, since transforming it may
         * modify it in place (a SubLink in a subscript, for instance), and
         * for a multi-row VALUES list we are called with the same target
         * columns for each row and then once more.
         */
        expr = transformAssignedExpr(
            pstate,
            expr,
            EXPR_KIND_INSERT_TARGET,
            (*col).name,
            attno,
            copyObject((*col).indirection),
            (*col).location,
        );

        if strip_indirection {
            /*
             * We need to remove top-level FieldStores and SubscriptingRefs,
             * as well as any CoerceToDomain appearing above one of those ---
             * but not a CoerceToDomain that isn't above one of those.
             */
            while !expr.is_null() {
                let mut subexpr: *mut Expr = expr;

                while IsA(subexpr, T_CoerceToDomain) {
                    subexpr = (*(subexpr as *mut CoerceToDomain)).arg;
                }
                if IsA(subexpr, T_FieldStore) {
                    let fstore: *mut FieldStore = subexpr as *mut FieldStore;

                    expr = *linitial((*fstore).newvals) as *mut Expr;
                } else if IsA(subexpr, T_SubscriptingRef) {
                    let sbsref: *mut SubscriptingRef = subexpr as *mut SubscriptingRef;

                    if (*sbsref).refassgnexpr.is_null() {
                        break;
                    }

                    expr = (*sbsref).refassgnexpr;
                } else {
                    break;
                }
            }
        }

        result = lappend(result, expr as *mut c_void);
    });

    result
}

/*
 * transformOnConflictClause -
 *	  transforms an OnConflictClause in an INSERT
 */
unsafe fn transformOnConflictClause(
    pstate: *mut ParseState,
    onConflictClause: *mut OnConflictClause,
) -> *mut OnConflictExpr {
    let mut exclNSItem: *mut ParseNamespaceItem = null_mut();
    let mut arbiterElems: *mut List = NIL;
    let mut arbiterWhere: *mut Node = null_mut();
    let mut arbiterConstraint: Oid = InvalidOid;
    let mut onConflictSet: *mut List = NIL;
    let mut onConflictWhere: *mut Node = null_mut();
    let mut exclRelIndex: c_int = 0;
    let mut exclRelTlist: *mut List = NIL;
    let result: *mut OnConflictExpr;

    /*
     * If this is ON CONFLICT DO SELECT/UPDATE, first create the range table
     * entry for the EXCLUDED pseudo relation, so that that will be present
     * while processing arbiter expressions.  (You can't actually reference it
     * from there, but this provides a useful error message if you try.)
     */
    if (*onConflictClause).action == ONCONFLICT_UPDATE
        || (*onConflictClause).action == ONCONFLICT_SELECT
    {
        let targetrel: Relation = (*pstate).p_target_relation;
        let exclRte: *mut RangeTblEntry;

        exclNSItem = addRangeTableEntryForRelation(
            pstate,
            targetrel,
            RowExclusiveLock as LOCKMODE,
            makeAlias(c"excluded".as_ptr(), NIL),
            false,
            false,
        );
        exclRte = (*exclNSItem).p_rte;
        exclRelIndex = (*exclNSItem).p_rtindex;

        /*
         * relkind is set to composite to signal that we're not dealing with
         * an actual relation, and no permission checks are required on it.
         * (We'll check the actual target relation, instead.)
         */
        (*exclRte).relkind = RELKIND_COMPOSITE_TYPE as c_char;

        /* Create EXCLUDED rel's targetlist for use by EXPLAIN */
        exclRelTlist = BuildOnConflictExcludedTargetlist(targetrel, exclRelIndex as Index);
    }

    /* Process the arbiter clause, ON CONFLICT ON (...) */
    transformOnConflictArbiter(
        pstate,
        onConflictClause,
        &raw mut arbiterElems,
        &raw mut arbiterWhere,
        &raw mut arbiterConstraint,
    );

    /* Process DO SELECT/UPDATE */
    if (*onConflictClause).action == ONCONFLICT_UPDATE
        || (*onConflictClause).action == ONCONFLICT_SELECT
    {
        /*
         * Add the EXCLUDED pseudo relation to the query namespace, making it
         * available in SET and WHERE subexpressions.
         */
        addNSItemToQuery(pstate, exclNSItem, false, true, true);

        /* Process the UPDATE SET clause */
        if (*onConflictClause).action == ONCONFLICT_UPDATE {
            onConflictSet = transformUpdateTargetList(pstate, (*onConflictClause).targetList);
        }

        /* Process the SELECT/UPDATE WHERE clause */
        onConflictWhere = transformWhereClause(
            pstate,
            (*onConflictClause).whereClause,
            EXPR_KIND_WHERE,
            c"WHERE".as_ptr(),
        );

        /*
         * Remove the EXCLUDED pseudo relation from the query namespace, since
         * it's not supposed to be available in RETURNING.  (Maybe someday we
         * could allow that, and drop this step.)
         */
        Assert!(*llast((*pstate).p_namespace) as *mut ParseNamespaceItem == exclNSItem);
        (*pstate).p_namespace = list_delete_last((*pstate).p_namespace);
    }

    /* Finally, build ON CONFLICT DO [NOTHING | SELECT | UPDATE] expression */
    result = makeNode(T_OnConflictExpr);

    (*result).action = (*onConflictClause).action;
    (*result).arbiterElems = arbiterElems;
    (*result).arbiterWhere = arbiterWhere;
    (*result).constraint = arbiterConstraint;
    (*result).lockStrength = (*onConflictClause).lockStrength;
    (*result).onConflictSet = onConflictSet;
    (*result).onConflictWhere = onConflictWhere;
    (*result).exclRelIndex = exclRelIndex;
    (*result).exclRelTlist = exclRelTlist;

    result
}

/*
 * BuildOnConflictExcludedTargetlist
 *		Create target list for the EXCLUDED pseudo-relation of ON CONFLICT,
 *		representing the columns of targetrel with varno exclRelIndex.
 *
 * Note: Exported for use in the rewriter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildOnConflictExcludedTargetlist(
    targetrel: Relation,
    exclRelIndex: Index,
) -> *mut List {
    let mut result: *mut List = NIL;
    let mut attno: c_int;
    let mut var: *mut Var;
    let mut te: *mut TargetEntry;

    /*
     * Note that resnos of the tlist must correspond to attnos of the
     * underlying relation, hence we need entries for dropped columns too.
     */
    attno = 0;
    while attno < RelationGetNumberOfAttributes(targetrel) as c_int {
        let attr: Form_pg_attribute = TupleDescAttr((*targetrel).rd_att, attno);
        let name: *mut c_char;

        if (*attr).attisdropped {
            /*
             * can't use atttypid here, but it doesn't really matter what type
             * the Const claims to be.
             */
            var = makeNullConst(INT4OID as Oid, -1, InvalidOid) as *mut Var;
            name = null_mut();
        } else {
            var = makeVar(
                exclRelIndex as c_int,
                (attno + 1) as AttrNumber,
                (*attr).atttypid,
                (*attr).atttypmod,
                (*attr).attcollation,
                0,
            );
            name = pstrdup(NameStr(&raw const (*attr).attname));
        }

        te = makeTargetEntry(var as *mut Expr, (attno + 1) as AttrNumber, name, false);

        result = lappend(result, te as *mut c_void);
        attno += 1;
    }

    /*
     * Add a whole-row-Var entry to support references to "EXCLUDED.*".  Like
     * the other entries in the EXCLUDED tlist, its resno must match the Var's
     * varattno, else the wrong things happen while resolving references in
     * setrefs.c.  This is against normal conventions for targetlists, but
     * it's okay since we don't use this as a real tlist.
     */
    var = makeVar(
        exclRelIndex as c_int,
        InvalidAttrNumber as AttrNumber,
        (*(*targetrel).rd_rel).reltype,
        -1,
        InvalidOid,
        0,
    );
    te = makeTargetEntry(
        var as *mut Expr,
        InvalidAttrNumber as AttrNumber,
        null_mut(),
        true,
    );
    result = lappend(result, te as *mut c_void);

    result
}

/*
 * count_rowexpr_columns -
 *	  get number of columns contained in a ROW() expression;
 *	  return -1 if expression isn't a RowExpr or a Var referencing one.
 *
 * This is currently used only for hint purposes, so we aren't terribly
 * tense about recognizing all possible cases.  The Var case is interesting
 * because that's what we'll get in the INSERT ... SELECT (...) case.
 */
unsafe fn count_rowexpr_columns(pstate: *mut ParseState, mut expr: *mut Node) -> c_int {
    if expr.is_null() {
        return -1;
    }
    if IsA(expr, T_RowExpr) {
        return list_length((*(expr as *mut RowExpr)).args);
    }
    if IsA(expr, T_Var) {
        let var: *mut Var = expr as *mut Var;
        let attnum: AttrNumber = (*var).varattno;

        if attnum > 0 && (*var).vartype == RECORDOID as Oid {
            let rte: *mut RangeTblEntry;

            rte = GetRTEByRangeTablePosn(pstate, (*var).varno, (*var).varlevelsup as c_int);
            if (*rte).rtekind == RTE_SUBQUERY {
                /* Subselect-in-FROM: examine sub-select's output expr */
                let ste: *mut TargetEntry = get_tle_by_resno((*(*rte).subquery).targetList, attnum);

                if ste.is_null() || (*ste).resjunk {
                    return -1;
                }
                expr = (*ste).expr as *mut Node;
                if IsA(expr, T_RowExpr) {
                    return list_length((*(expr as *mut RowExpr)).args);
                }
            }
        }
    }
    -1
}

/*
 * transformSelectStmt -
 *	  transforms a Select Statement
 *
 * This function is also used to transform the source expression of a
 * PLAssignStmt.  In that usage, passthru is non-NULL and we need to
 * call transformPLAssignStmtTarget after the initial transformation of the
 * SELECT's targetlist.  (We could generalize this into an arbitrary callback
 * function, but for now that would just be more notation with no benefit.)
 * All the rest is the same as a regular SelectStmt.
 *
 * Note: this covers only cases with no set operations and no VALUES lists;
 * see below for the other cases.
 */
unsafe fn transformSelectStmt(
    pstate: *mut ParseState,
    stmt: *mut SelectStmt,
    passthru: *mut SelectStmtPassthrough,
) -> *mut Query {
    pg_func!(transformSelectStmt);
    let qry: *mut Query = makeNode(T_Query);
    let qual: *mut Node;
    let mut l: *mut ListCell;

    (*qry).commandType = CMD_SELECT;

    /* process the WITH clause independently of all else */
    if !(*stmt).withClause.is_null() {
        (*qry).hasRecursive = (*(*stmt).withClause).recursive;
        (*qry).cteList = transformWithClause(pstate, (*stmt).withClause);
        (*qry).hasModifyingCTE = (*pstate).p_hasModifyingCTE;
    }

    /* Complain if we get called from someplace where INTO is not allowed */
    if !(*stmt).intoClause.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("SELECT ... INTO is not allowed here"),
            parser_errposition(pstate, exprLocation((*stmt).intoClause as *const Node))
        );
    }

    /* make FOR UPDATE/FOR SHARE info available to addRangeTableEntry */
    (*pstate).p_locking_clause = (*stmt).lockingClause;

    /* make WINDOW info available for window functions, too */
    (*pstate).p_windowdefs = (*stmt).windowClause;

    /* process the FROM clause */
    transformFromClause(pstate, (*stmt).fromClause);

    /* transform targetlist */
    (*qry).targetList = transformTargetList(pstate, (*stmt).targetList, EXPR_KIND_SELECT_TARGET);

    /*
     * If we're within a PLAssignStmt, do further transformation of the
     * targetlist; that has to happen before we consider sorting or grouping.
     * Otherwise, mark column origins (which are useless in a PLAssignStmt).
     */
    if !passthru.is_null() {
        (*qry).targetList = transformPLAssignStmtTarget(pstate, (*qry).targetList, passthru);
    } else {
        markTargetListOrigins(pstate, (*qry).targetList);
    }

    /* transform WHERE */
    qual = transformWhereClause(
        pstate,
        (*stmt).whereClause,
        EXPR_KIND_WHERE,
        c"WHERE".as_ptr(),
    );

    /* initial processing of HAVING clause is much like WHERE clause */
    (*qry).havingQual = transformWhereClause(
        pstate,
        (*stmt).havingClause,
        EXPR_KIND_HAVING,
        c"HAVING".as_ptr(),
    );

    /*
     * Transform sorting/grouping stuff.  Do ORDER BY first because both
     * transformGroupClause and transformDistinctClause need the results. Note
     * that these functions can also change the targetList, so it's passed to
     * them by reference.
     */
    (*qry).sortClause = transformSortClause(
        pstate,
        (*stmt).sortClause,
        &raw mut (*qry).targetList,
        EXPR_KIND_ORDER_BY,
        false, /* allow SQL92 rules */
    );

    (*qry).groupClause = transformGroupClause(
        pstate,
        (*stmt).groupClause,
        &raw mut (*qry).groupingSets,
        &raw mut (*qry).targetList,
        (*qry).sortClause,
        EXPR_KIND_GROUP_BY,
        false, /* allow SQL92 rules */
    );
    (*qry).groupDistinct = (*stmt).groupDistinct;

    if (*stmt).distinctClause == NIL {
        (*qry).distinctClause = NIL;
        (*qry).hasDistinctOn = false;
    } else if (*linitial((*stmt).distinctClause)).is_null() {
        /* We had SELECT DISTINCT */
        (*qry).distinctClause =
            transformDistinctClause(pstate, &raw mut (*qry).targetList, (*qry).sortClause, false);
        (*qry).hasDistinctOn = false;
    } else {
        /* We had SELECT DISTINCT ON */
        (*qry).distinctClause = transformDistinctOnClause(
            pstate,
            (*stmt).distinctClause,
            &raw mut (*qry).targetList,
            (*qry).sortClause,
        );
        (*qry).hasDistinctOn = true;
    }

    /* transform LIMIT */
    (*qry).limitOffset = transformLimitClause(
        pstate,
        (*stmt).limitOffset,
        EXPR_KIND_OFFSET,
        c"OFFSET".as_ptr(),
        (*stmt).limitOption,
    );
    (*qry).limitCount = transformLimitClause(
        pstate,
        (*stmt).limitCount,
        EXPR_KIND_LIMIT,
        c"LIMIT".as_ptr(),
        (*stmt).limitOption,
    );
    (*qry).limitOption = (*stmt).limitOption;

    /* transform window clauses after we have seen all window functions */
    (*qry).windowClause =
        transformWindowDefinitions(pstate, (*pstate).p_windowdefs, &raw mut (*qry).targetList);

    /* resolve any still-unresolved output columns as being type text */
    if (*pstate).p_resolve_unknowns {
        resolveTargetListUnknowns(pstate, (*qry).targetList);
    }

    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, qual);

    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;
    (*qry).hasWindowFuncs = (*pstate).p_hasWindowFuncs;
    (*qry).hasTargetSRFs = (*pstate).p_hasTargetSRFs;
    (*qry).hasAggs = (*pstate).p_hasAggs;

    foreach!(l, (*stmt).lockingClause, {
        transformLockingClause(pstate, qry, *lfirst(l) as *mut LockingClause, false);
    });

    assign_query_collations(pstate, qry);

    /* this must be done after collations, for reliable comparison of exprs */
    if (*pstate).p_hasAggs
        || (*qry).groupClause != NIL
        || (*qry).groupingSets != NIL
        || !(*qry).havingQual.is_null()
    {
        parseCheckAggregates(pstate, qry);
    }

    qry
}

/*
 * transformValuesClause -
 *	  transforms a VALUES clause that's being used as a standalone SELECT
 *
 * We build a Query containing a VALUES RTE, rather as if one had written
 *			SELECT * FROM (VALUES ...) AS "*VALUES*"
 */
unsafe fn transformValuesClause(pstate: *mut ParseState, stmt: *mut SelectStmt) -> *mut Query {
    pg_func!(transformValuesClause);
    let qry: *mut Query = makeNode(T_Query);
    let mut exprsLists: *mut List = NIL;
    let mut coltypes: *mut List = NIL;
    let mut coltypmods: *mut List = NIL;
    let mut colcollations: *mut List = NIL;
    let mut colexprs: *mut *mut List = null_mut();
    let mut sublist_length: c_int = -1;
    let mut lateral: bool = false;
    let nsitem: *mut ParseNamespaceItem;
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;
    let mut i: c_int;

    (*qry).commandType = CMD_SELECT;

    /* Most SELECT stuff doesn't apply in a VALUES clause */
    Assert!((*stmt).distinctClause == NIL);
    Assert!((*stmt).intoClause.is_null());
    Assert!((*stmt).targetList == NIL);
    Assert!((*stmt).fromClause == NIL);
    Assert!((*stmt).whereClause.is_null());
    Assert!((*stmt).groupClause == NIL);
    Assert!((*stmt).havingClause.is_null());
    Assert!((*stmt).windowClause == NIL);
    Assert!((*stmt).op == SETOP_NONE);

    /* process the WITH clause independently of all else */
    if !(*stmt).withClause.is_null() {
        (*qry).hasRecursive = (*(*stmt).withClause).recursive;
        (*qry).cteList = transformWithClause(pstate, (*stmt).withClause);
        (*qry).hasModifyingCTE = (*pstate).p_hasModifyingCTE;
    }

    /*
     * For each row of VALUES, transform the raw expressions.
     *
     * Note that the intermediate representation we build is column-organized
     * not row-organized.  That simplifies the type and collation processing
     * below.
     */
    foreach!(lc, (*stmt).valuesLists, {
        let mut sublist: *mut List = *lfirst(lc) as *mut List;

        /*
         * Do basic expression transformation (same as a ROW() expr, but here
         * we disallow SetToDefault)
         */
        sublist = transformExpressionList(pstate, sublist, EXPR_KIND_VALUES, false);

        /*
         * All the sublists must be the same length, *after* transformation
         * (which might expand '*' into multiple items).  The VALUES RTE can't
         * handle anything different.
         */
        if sublist_length < 0 {
            /* Remember post-transformation length of first sublist */
            sublist_length = list_length(sublist);
            /* and allocate array for per-column lists */
            colexprs = palloc0((sublist_length as Size).wrapping_mul(size_of::<*mut List>()))
                as *mut *mut List;
        } else if sublist_length != list_length(sublist) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("VALUES lists must all be the same length"),
                parser_errposition(pstate, exprLocation(sublist as *const Node))
            );
        }

        /* Build per-column expression lists */
        i = 0;
        foreach!(lc2, sublist, {
            let col: *mut Node = *lfirst(lc2) as *mut Node;

            *colexprs.offset(i as isize) =
                lappend(*colexprs.offset(i as isize), col as *mut c_void);
            i += 1;
        });

        /* Release sub-list's cells to save memory */
        list_free(sublist);

        /* Prepare an exprsLists element for this row */
        exprsLists = lappend(exprsLists, NIL as *mut c_void);
    });

    /*
     * Now resolve the common types of the columns, and coerce everything to
     * those types.  Then identify the common typmod and common collation, if
     * any, of each column.
     *
     * We must do collation processing now because (1) assign_query_collations
     * doesn't process rangetable entries, and (2) we need to label the VALUES
     * RTE with column collations for use in the outer query.  We don't
     * consider conflict of implicit collations to be an error here; instead
     * the column will just show InvalidOid as its collation, and you'll get a
     * failure later if that results in failure to resolve a collation.
     *
     * Note we modify the per-column expression lists in-place.
     */
    i = 0;
    while i < sublist_length {
        let coltype: Oid;
        let coltypmod: int32;
        let colcoll: Oid;

        coltype = select_common_type(
            pstate,
            *colexprs.offset(i as isize),
            c"VALUES".as_ptr(),
            null_mut(),
        );

        foreach!(lc, *colexprs.offset(i as isize), {
            let mut col: *mut Node = *lfirst(lc) as *mut Node;

            col = coerce_to_common_type(pstate, col, coltype, c"VALUES".as_ptr());
            *lfirst(lc) = col as *mut c_void;
        });

        coltypmod = select_common_typmod(pstate, *colexprs.offset(i as isize), coltype);
        colcoll = select_common_collation(pstate, *colexprs.offset(i as isize), true);

        coltypes = lappend_oid(coltypes, coltype);
        coltypmods = lappend_int(coltypmods, coltypmod);
        colcollations = lappend_oid(colcollations, colcoll);
        i += 1;
    }

    /*
     * Finally, rearrange the coerced expressions into row-organized lists.
     */
    i = 0;
    while i < sublist_length {
        forboth!(lc, *colexprs.offset(i as isize), lc2, exprsLists, {
            let col: *mut Node = *lfirst(lc) as *mut Node;
            let mut sublist: *mut List = *lfirst(lc2) as *mut List;

            sublist = lappend(sublist, col as *mut c_void);
            *lfirst(lc2) = sublist as *mut c_void;
        });
        list_free(*colexprs.offset(i as isize));
        i += 1;
    }

    /*
     * Ordinarily there can't be any current-level Vars in the expression
     * lists, because the namespace was empty ... but if we're inside CREATE
     * RULE, then NEW/OLD references might appear.  In that case we have to
     * mark the VALUES RTE as LATERAL.
     */
    if (*pstate).p_rtable != NIL && contain_vars_of_level(exprsLists as *mut Node, 0) {
        lateral = true;
    }

    /*
     * Generate the VALUES RTE
     */
    nsitem = addRangeTableEntryForValues(
        pstate,
        exprsLists,
        coltypes,
        coltypmods,
        colcollations,
        null_mut(),
        lateral,
        true,
    );
    addNSItemToQuery(pstate, nsitem, true, true, true);

    /*
     * Generate a targetlist as though expanding "*"
     */
    Assert!((*pstate).p_next_resno == 1);
    (*qry).targetList = expandNSItemAttrs(pstate, nsitem, 0, true, -1);

    /*
     * The grammar allows attaching ORDER BY, LIMIT, and FOR UPDATE to a
     * VALUES, so cope.
     */
    (*qry).sortClause = transformSortClause(
        pstate,
        (*stmt).sortClause,
        &raw mut (*qry).targetList,
        EXPR_KIND_ORDER_BY,
        false, /* allow SQL92 rules */
    );

    (*qry).limitOffset = transformLimitClause(
        pstate,
        (*stmt).limitOffset,
        EXPR_KIND_OFFSET,
        c"OFFSET".as_ptr(),
        (*stmt).limitOption,
    );
    (*qry).limitCount = transformLimitClause(
        pstate,
        (*stmt).limitCount,
        EXPR_KIND_LIMIT,
        c"LIMIT".as_ptr(),
        (*stmt).limitOption,
    );
    (*qry).limitOption = (*stmt).limitOption;

    if (*stmt).lockingClause != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s cannot be applied to VALUES",
                LCS_asString((*(*linitial((*stmt).lockingClause) as *mut LockingClause)).strength)
            )
        );
    }

    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, null_mut());

    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;

    assign_query_collations(pstate, qry);

    qry
}

/*
 * transformSetOperationStmt -
 *	  transforms a set-operations tree
 *
 * A set-operation tree is just a SELECT, but with UNION/INTERSECT/EXCEPT
 * structure to it.  We must transform each leaf SELECT and build up a top-
 * level Query that contains the leaf SELECTs as subqueries in its rangetable.
 * The tree of set operations is converted into the setOperations field of
 * the top-level Query.
 */
unsafe fn transformSetOperationStmt(pstate: *mut ParseState, stmt: *mut SelectStmt) -> *mut Query {
    pg_func!(transformSetOperationStmt);
    let qry: *mut Query = makeNode(T_Query);
    let mut leftmostSelect: *mut SelectStmt;
    let leftmostRTI: c_int;
    let leftmostQuery: *mut Query;
    let sostmt: *mut SetOperationStmt;
    let sortClause: *mut List;
    let limitOffset: *mut Node;
    let limitCount: *mut Node;
    let lockingClause: *mut List;
    let withClause: *mut WithClause;
    let mut node: *mut Node;
    let mut left_tlist: *mut ListCell;
    let mut lct: *mut ListCell;
    let mut lcm: *mut ListCell;
    let mut lcc: *mut ListCell;
    let mut l: *mut ListCell;
    let mut targetvars: *mut List;
    let mut targetnames: *mut List;
    let sv_namespace: *mut List;
    let sv_rtable_length: c_int;
    let jnsitem: *mut ParseNamespaceItem;
    let sortnscolumns: *mut ParseNamespaceColumn;
    let mut sortcolindex: c_int;
    let tllen: c_int;

    (*qry).commandType = CMD_SELECT;

    /*
     * Find leftmost leaf SelectStmt.  We currently only need to do this in
     * order to deliver a suitable error message if there's an INTO clause
     * there, implying the set-op tree is in a context that doesn't allow
     * INTO.  (transformSetOperationTree would throw error anyway, but it
     * seems worth the trouble to throw a different error for non-leftmost
     * INTO, so we produce that error in transformSetOperationTree.)
     */
    leftmostSelect = (*stmt).larg;
    while !leftmostSelect.is_null() && (*leftmostSelect).op != SETOP_NONE {
        leftmostSelect = (*leftmostSelect).larg;
    }
    Assert!(
        !leftmostSelect.is_null()
            && IsA(leftmostSelect, T_SelectStmt)
            && (*leftmostSelect).larg.is_null()
    );
    if !(*leftmostSelect).intoClause.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("SELECT ... INTO is not allowed here"),
            parser_errposition(
                pstate,
                exprLocation((*leftmostSelect).intoClause as *const Node)
            )
        );
    }

    /*
     * We need to extract ORDER BY and other top-level clauses here and not
     * let transformSetOperationTree() see them --- else it'll just recurse
     * right back here!
     */
    sortClause = (*stmt).sortClause;
    limitOffset = (*stmt).limitOffset;
    limitCount = (*stmt).limitCount;
    lockingClause = (*stmt).lockingClause;
    withClause = (*stmt).withClause;

    (*stmt).sortClause = NIL;
    (*stmt).limitOffset = null_mut();
    (*stmt).limitCount = null_mut();
    (*stmt).lockingClause = NIL;
    (*stmt).withClause = null_mut();

    /* We don't support FOR UPDATE/SHARE with set ops at the moment. */
    if lockingClause != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with UNION/INTERSECT/EXCEPT",
                LCS_asString((*(*linitial(lockingClause) as *mut LockingClause)).strength)
            )
        );
    }

    /* Process the WITH clause independently of all else */
    if !withClause.is_null() {
        (*qry).hasRecursive = (*withClause).recursive;
        (*qry).cteList = transformWithClause(pstate, withClause);
        (*qry).hasModifyingCTE = (*pstate).p_hasModifyingCTE;
    }

    /*
     * Recursively transform the components of the tree.
     */
    sostmt = castNode::<SetOperationStmt, Node>(
        T_SetOperationStmt,
        transformSetOperationTree(pstate, stmt, true, null_mut()),
    );
    Assert!(!sostmt.is_null());
    (*qry).setOperations = sostmt as *mut Node;

    /*
     * Re-find leftmost SELECT (now it's a sub-query in rangetable)
     */
    node = (*sostmt).larg;
    while !node.is_null() && IsA(node, T_SetOperationStmt) {
        node = (*(node as *mut SetOperationStmt)).larg;
    }
    Assert!(!node.is_null() && IsA(node, T_RangeTblRef));
    leftmostRTI = (*(node as *mut RangeTblRef)).rtindex;
    leftmostQuery = (*rt_fetch(leftmostRTI, (*pstate).p_rtable)).subquery;
    Assert!(!leftmostQuery.is_null());

    /*
     * Generate dummy targetlist for outer query using column names of
     * leftmost select and common datatypes/collations of topmost set
     * operation.  Also make lists of the dummy vars and their names for use
     * in parsing ORDER BY.
     *
     * Note: we use leftmostRTI as the varno of the dummy variables. It
     * shouldn't matter too much which RT index they have, as long as they
     * have one that corresponds to a real RT entry; else funny things may
     * happen when the tree is mashed by rule rewriting.
     */
    (*qry).targetList = NIL;
    targetvars = NIL;
    targetnames = NIL;
    sortnscolumns = palloc0(
        (list_length((*sostmt).colTypes) as Size).wrapping_mul(size_of::<ParseNamespaceColumn>()),
    ) as *mut ParseNamespaceColumn;
    sortcolindex = 0;

    forfour!(
        lct,
        (*sostmt).colTypes,
        lcm,
        (*sostmt).colTypmods,
        lcc,
        (*sostmt).colCollations,
        left_tlist,
        (*leftmostQuery).targetList,
        {
            let colType: Oid = lfirst_oid(lct);
            let colTypmod: int32 = *lfirst_int(lcm);
            let colCollation: Oid = lfirst_oid(lcc);
            let lefttle: *mut TargetEntry = *lfirst(left_tlist) as *mut TargetEntry;
            let colName: *mut c_char;
            let tle: *mut TargetEntry;
            let var: *mut Var;

            Assert!(!(*lefttle).resjunk);
            colName = pstrdup((*lefttle).resname);
            var = makeVar(
                leftmostRTI,
                (*lefttle).resno,
                colType,
                colTypmod,
                colCollation,
                0,
            );
            (*var).location = exprLocation((*lefttle).expr as *const Node);
            let resno: c_int = (*pstate).p_next_resno;
            (*pstate).p_next_resno += 1;
            tle = makeTargetEntry(var as *mut Expr, resno as AttrNumber, colName, false);
            (*qry).targetList = lappend((*qry).targetList, tle as *mut c_void);
            targetvars = lappend(targetvars, var as *mut c_void);
            targetnames = lappend(targetnames, makeString(colName) as *mut c_void);
            let sortnscolumn: *mut ParseNamespaceColumn =
                sortnscolumns.offset(sortcolindex as isize);
            (*sortnscolumn).p_varno = leftmostRTI as Index;
            (*sortnscolumn).p_varattno = (*lefttle).resno;
            (*sortnscolumn).p_vartype = colType;
            (*sortnscolumn).p_vartypmod = colTypmod;
            (*sortnscolumn).p_varcollid = colCollation;
            (*sortnscolumn).p_varnosyn = leftmostRTI as Index;
            (*sortnscolumn).p_varattnosyn = (*lefttle).resno;
            sortcolindex += 1;
        }
    );

    /*
     * As a first step towards supporting sort clauses that are expressions
     * using the output columns, generate a namespace entry that makes the
     * output columns visible.  A Join RTE node is handy for this, since we
     * can easily control the Vars generated upon matches.
     *
     * Note: we don't yet do anything useful with such cases, but at least
     * "ORDER BY upper(foo)" will draw the right error message rather than
     * "foo not found".
     */
    sv_rtable_length = list_length((*pstate).p_rtable);

    jnsitem = addRangeTableEntryForJoin(
        pstate,
        targetnames,
        sortnscolumns,
        JOIN_INNER,
        0,
        targetvars,
        NIL,
        NIL,
        null_mut(),
        null_mut(),
        false,
    );

    sv_namespace = (*pstate).p_namespace;
    (*pstate).p_namespace = NIL;

    /* add jnsitem to column namespace only */
    addNSItemToQuery(pstate, jnsitem, false, false, true);

    /*
     * For now, we don't support resjunk sort clauses on the output of a
     * setOperation tree --- you can only use the SQL92-spec options of
     * selecting an output column by name or number.  Enforce by checking that
     * transformSortClause doesn't add any items to tlist.  Note, if changing
     * this, add_setop_child_rel_equivalences() will need to be updated.
     */
    tllen = list_length((*qry).targetList);

    (*qry).sortClause = transformSortClause(
        pstate,
        sortClause,
        &raw mut (*qry).targetList,
        EXPR_KIND_ORDER_BY,
        false, /* allow SQL92 rules */
    );

    /* restore namespace, remove join RTE from rtable */
    (*pstate).p_namespace = sv_namespace;
    (*pstate).p_rtable = list_truncate((*pstate).p_rtable, sv_rtable_length);

    if tllen != list_length((*qry).targetList) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("invalid UNION/INTERSECT/EXCEPT ORDER BY clause"),
            errdetail!("Only result column names can be used, not expressions or functions."),
            errhint!(
                "Add the expression/function to every SELECT, or move the UNION into a FROM clause."
            ),
            parser_errposition(
                pstate,
                exprLocation(list_nth((*qry).targetList, tllen) as *const Node)
            )
        );
    }

    (*qry).limitOffset = transformLimitClause(
        pstate,
        limitOffset,
        EXPR_KIND_OFFSET,
        c"OFFSET".as_ptr(),
        (*stmt).limitOption,
    );
    (*qry).limitCount = transformLimitClause(
        pstate,
        limitCount,
        EXPR_KIND_LIMIT,
        c"LIMIT".as_ptr(),
        (*stmt).limitOption,
    );
    (*qry).limitOption = (*stmt).limitOption;

    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, null_mut());

    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;
    (*qry).hasWindowFuncs = (*pstate).p_hasWindowFuncs;
    (*qry).hasTargetSRFs = (*pstate).p_hasTargetSRFs;
    (*qry).hasAggs = (*pstate).p_hasAggs;

    foreach!(l, lockingClause, {
        transformLockingClause(pstate, qry, *lfirst(l) as *mut LockingClause, false);
    });

    assign_query_collations(pstate, qry);

    /* this must be done after collations, for reliable comparison of exprs */
    if (*pstate).p_hasAggs
        || (*qry).groupClause != NIL
        || (*qry).groupingSets != NIL
        || !(*qry).havingQual.is_null()
    {
        parseCheckAggregates(pstate, qry);
    }

    qry
}

/*
 * Make a SortGroupClause node for a SetOperationStmt's groupClauses
 *
 * If require_hash is true, the caller is indicating that they need hash
 * support or they will fail.  So look extra hard for hash support.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeSortGroupClauseForSetOp(
    rescoltype: Oid,
    require_hash: bool,
) -> *mut SortGroupClause {
    let grpcl: *mut SortGroupClause = makeNode(T_SortGroupClause);
    let mut sortop: Oid = InvalidOid;
    let mut eqop: Oid = InvalidOid;
    let mut hashable: bool = false;

    /* determine the eqop and optional sortop */
    get_sort_group_operators(
        rescoltype,
        false,
        true,
        false,
        &raw mut sortop,
        &raw mut eqop,
        null_mut(),
        &raw mut hashable,
    );

    /*
     * The type cache doesn't believe that record is hashable (see
     * cache_record_field_properties()), but if the caller really needs hash
     * support, we can assume it does.  Worst case, if any components of the
     * record don't support hashing, we will fail at execution.
     */
    if require_hash && (rescoltype == RECORDOID as Oid || rescoltype == RECORDARRAYOID as Oid) {
        hashable = true;
    }

    /* we don't have a tlist yet, so can't assign sortgrouprefs */
    (*grpcl).tleSortGroupRef = 0;
    (*grpcl).eqop = eqop;
    (*grpcl).sortop = sortop;
    (*grpcl).reverse_sort = false; /* Sort-op is "less than", or InvalidOid */
    (*grpcl).nulls_first = false; /* OK with or without sortop */
    (*grpcl).hashable = hashable;

    grpcl
}

/*
 * transformSetOperationTree
 *		Recursively transform leaves and internal nodes of a set-op tree
 *
 * In addition to returning the transformed node, if targetlist isn't NULL
 * then we return a list of its non-resjunk TargetEntry nodes.  For a leaf
 * set-op node these are the actual targetlist entries; otherwise they are
 * dummy entries created to carry the type, typmod, collation, and location
 * (for error messages) of each output column of the set-op node.  This info
 * is needed only during the internal recursion of this function, so outside
 * callers pass NULL for targetlist.  Note: the reason for passing the
 * actual targetlist entries of a leaf node is so that upper levels can
 * replace UNKNOWN Consts with properly-coerced constants.
 */
#[allow(clippy::needless_bool_assign)] /* the C's if (...) isLeaf = true; else isLeaf = false; */
unsafe fn transformSetOperationTree(
    pstate: *mut ParseState,
    stmt: *mut SelectStmt,
    isTopLevel: bool,
    targetlist: *mut *mut List,
) -> *mut Node {
    pg_func!(transformSetOperationTree);
    let isLeaf: bool;

    Assert!(!stmt.is_null() && IsA(stmt, T_SelectStmt));

    /* Guard against stack overflow due to overly complex set-expressions */
    check_stack_depth();

    /*
     * Validity-check both leaf and internal SELECTs for disallowed ops.
     */
    if !(*stmt).intoClause.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("INTO is only allowed on first SELECT of UNION/INTERSECT/EXCEPT"),
            parser_errposition(pstate, exprLocation((*stmt).intoClause as *const Node))
        );
    }

    /* We don't support FOR UPDATE/SHARE with set ops at the moment. */
    if (*stmt).lockingClause != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with UNION/INTERSECT/EXCEPT",
                LCS_asString((*(*linitial((*stmt).lockingClause) as *mut LockingClause)).strength)
            )
        );
    }

    /*
     * If an internal node of a set-op tree has ORDER BY, LIMIT, FOR UPDATE,
     * or WITH clauses attached, we need to treat it like a leaf node to
     * generate an independent sub-Query tree.  Otherwise, it can be
     * represented by a SetOperationStmt node underneath the parent Query.
     */
    if (*stmt).op == SETOP_NONE {
        Assert!((*stmt).larg.is_null() && (*stmt).rarg.is_null());
        isLeaf = true;
    } else {
        Assert!(!(*stmt).larg.is_null() && !(*stmt).rarg.is_null());
        if (*stmt).sortClause != NIL
            || !(*stmt).limitOffset.is_null()
            || !(*stmt).limitCount.is_null()
            || (*stmt).lockingClause != NIL
            || !(*stmt).withClause.is_null()
        {
            isLeaf = true;
        } else {
            isLeaf = false;
        }
    }

    if isLeaf {
        /* Process leaf SELECT */
        let selectQuery: *mut Query;
        let nsitem: *mut ParseNamespaceItem;
        let rtr: *mut RangeTblRef;

        /*
         * Transform SelectStmt into a Query.
         *
         * This works the same as SELECT transformation normally would, except
         * that we prevent resolving unknown-type outputs as TEXT.  This does
         * not change the subquery's semantics since if the column type
         * matters semantically, it would have been resolved to something else
         * anyway.  Doing this lets us resolve such outputs using
         * select_common_type(), below.
         *
         * Note: previously transformed sub-queries don't affect the parsing
         * of this sub-query, because they are not in the toplevel pstate's
         * namespace list.
         */
        selectQuery = parse_sub_analyze(stmt as *mut Node, pstate, null_mut(), false, false);

        /*
         * Check for bogus references to Vars on the current query level (but
         * upper-level references are okay). Normally this can't happen
         * because the namespace will be empty, but it could happen if we are
         * inside a rule.
         */
        if (*pstate).p_namespace != NIL && contain_vars_of_level(selectQuery as *mut Node, 1) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                errmsg!(
                    "UNION/INTERSECT/EXCEPT member statement cannot refer to other relations of same query level"
                ),
                parser_errposition(pstate, locate_var_of_level(selectQuery as *mut Node, 1))
            );
        }

        /*
         * Extract a list of the non-junk TLEs for upper-level processing.
         */
        if !targetlist.is_null() {
            let mut tl: *mut ListCell;

            *targetlist = NIL;
            foreach!(tl, (*selectQuery).targetList, {
                let tle: *mut TargetEntry = *lfirst(tl) as *mut TargetEntry;

                if !(*tle).resjunk {
                    *targetlist = lappend(*targetlist, tle as *mut c_void);
                }
            });
        }

        /*
         * Make the leaf query be a subquery in the top-level rangetable.
         */
        nsitem = addRangeTableEntryForSubquery(pstate, selectQuery, null_mut(), false, false);

        /*
         * Return a RangeTblRef to replace the SelectStmt in the set-op tree.
         */
        rtr = makeNode(T_RangeTblRef);
        (*rtr).rtindex = (*nsitem).p_rtindex;
        rtr as *mut Node
    } else {
        /* Process an internal node (set operation node) */
        let op: *mut SetOperationStmt = makeNode(T_SetOperationStmt);
        let mut ltargetlist: *mut List = NIL;
        let mut rtargetlist: *mut List = NIL;
        let context: *const c_char;
        let recursive: bool =
            !(*pstate).p_parent_cte.is_null() && (*(*pstate).p_parent_cte).cterecursive;

        context = if (*stmt).op == SETOP_UNION {
            c"UNION".as_ptr()
        } else if (*stmt).op == SETOP_INTERSECT {
            c"INTERSECT".as_ptr()
        } else {
            c"EXCEPT".as_ptr()
        };

        (*op).op = (*stmt).op;
        (*op).all = (*stmt).all;

        /*
         * Recursively transform the left child node.
         */
        (*op).larg = transformSetOperationTree(pstate, (*stmt).larg, false, &raw mut ltargetlist);

        /*
         * If we are processing a recursive union query, now is the time to
         * examine the non-recursive term's output columns and mark the
         * containing CTE as having those result columns.  We should do this
         * only at the topmost setop of the CTE, of course.
         */
        if isTopLevel && recursive {
            determineRecursiveColTypes(pstate, (*op).larg, ltargetlist);
        }

        /*
         * Recursively transform the right child node.
         */
        (*op).rarg = transformSetOperationTree(pstate, (*stmt).rarg, false, &raw mut rtargetlist);

        constructSetOpTargetlist(
            pstate,
            op,
            ltargetlist,
            rtargetlist,
            targetlist,
            context,
            recursive,
        );

        op as *mut Node
    }
}

/*
 * constructSetOpTargetlist
 *		Compute the types, typmods and collations of the columns in the target
 *		list of the given set operation.
 *
 * For every pair of columns in the targetlists of the children, compute the
 * common type, typmod, and collation representing the output (UNION) column.
 * If targetlist is not NULL, also build the dummy output targetlist
 * containing non-resjunk output columns.  The values are stored into the
 * given SetOperationStmt node.  context is a string for error messages
 * ("UNION" etc.).  recursive is true if it is a recursive union.
 */
unsafe fn constructSetOpTargetlist(
    pstate: *mut ParseState,
    op: *mut SetOperationStmt,
    ltargetlist: *const List,
    rtargetlist: *const List,
    targetlist: *mut *mut List,
    context: *const c_char,
    recursive: bool,
) {
    pg_func!(constructSetOpTargetlist);
    let mut ltl: *mut ListCell;
    let mut rtl: *mut ListCell;

    /*
     * Verify that the two children have the same number of non-junk columns,
     * and determine the types of the merged output columns.
     */
    if list_length(ltargetlist) != list_length(rtargetlist) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "each %s query must have the same number of columns",
                context
            ),
            parser_errposition(pstate, exprLocation(rtargetlist as *const Node))
        );
    }

    if !targetlist.is_null() {
        *targetlist = NIL;
    }
    (*op).colTypes = NIL;
    (*op).colTypmods = NIL;
    (*op).colCollations = NIL;
    (*op).groupClauses = NIL;

    forboth!(
        ltl,
        ltargetlist as *mut List,
        rtl,
        rtargetlist as *mut List,
        {
            let ltle: *mut TargetEntry = *lfirst(ltl) as *mut TargetEntry;
            let rtle: *mut TargetEntry = *lfirst(rtl) as *mut TargetEntry;
            let mut lcolnode: *mut Node = (*ltle).expr as *mut Node;
            let mut rcolnode: *mut Node = (*rtle).expr as *mut Node;
            let lcoltype: Oid = exprType(lcolnode);
            let rcoltype: Oid = exprType(rcolnode);
            let mut bestexpr: *mut Node = null_mut();
            let bestlocation: c_int;
            let rescoltype: Oid;
            let rescoltypmod: int32;
            let rescolcoll: Oid;

            /* select common type, same as CASE et al */
            rescoltype = select_common_type(
                pstate,
                list_make2(lcolnode, rcolnode),
                context,
                &raw mut bestexpr,
            );
            bestlocation = exprLocation(bestexpr);

            /*
             * Verify the coercions are actually possible.  If not, we'd fail
             * later anyway, but we want to fail now while we have sufficient
             * context to produce an error cursor position.
             *
             * For all non-UNKNOWN-type cases, we verify coercibility but we don't
             * modify the child's expression, for fear of changing the child
             * query's semantics.
             *
             * If a child expression is an UNKNOWN-type Const or Param, we want to
             * replace it with the coerced expression.  This can only happen when
             * the child is a leaf set-op node.  It's safe to replace the
             * expression because if the child query's semantics depended on the
             * type of this output column, it'd have already coerced the UNKNOWN
             * to something else.  We want to do this because (a) we want to
             * verify that a Const is valid for the target type, or resolve the
             * actual type of an UNKNOWN Param, and (b) we want to avoid
             * unnecessary discrepancies between the output type of the child
             * query and the resolved target type. Such a discrepancy would
             * disable optimization in the planner.
             *
             * If it's some other UNKNOWN-type node, eg a Var, we do nothing
             * (knowing that coerce_to_common_type would fail).  The planner is
             * sometimes able to fold an UNKNOWN Var to a constant before it has
             * to coerce the type, so failing now would just break cases that
             * might work.
             */
            if lcoltype != UNKNOWNOID as Oid {
                lcolnode = coerce_to_common_type(pstate, lcolnode, rescoltype, context);
            } else if IsA(lcolnode, T_Const) || IsA(lcolnode, T_Param) {
                lcolnode = coerce_to_common_type(pstate, lcolnode, rescoltype, context);
                (*ltle).expr = lcolnode as *mut Expr;
            }

            if rcoltype != UNKNOWNOID as Oid {
                rcolnode = coerce_to_common_type(pstate, rcolnode, rescoltype, context);
            } else if IsA(rcolnode, T_Const) || IsA(rcolnode, T_Param) {
                rcolnode = coerce_to_common_type(pstate, rcolnode, rescoltype, context);
                (*rtle).expr = rcolnode as *mut Expr;
            }

            rescoltypmod = select_common_typmod(pstate, list_make2(lcolnode, rcolnode), rescoltype);

            /*
             * Select common collation.  A common collation is required for all
             * set operators except UNION ALL; see SQL:2008 7.13 <query
             * expression> Syntax Rule 15c.  (If we fail to identify a common
             * collation for a UNION ALL column, the colCollations element will be
             * set to InvalidOid, which may result in a runtime error if something
             * at a higher query level wants to use the column's collation.)
             */
            rescolcoll = select_common_collation(
                pstate,
                list_make2(lcolnode, rcolnode),
                (*op).op == SETOP_UNION && (*op).all,
            );

            /* emit results */
            (*op).colTypes = lappend_oid((*op).colTypes, rescoltype);
            (*op).colTypmods = lappend_int((*op).colTypmods, rescoltypmod);
            (*op).colCollations = lappend_oid((*op).colCollations, rescolcoll);

            /*
             * For all cases except UNION ALL, identify the grouping operators
             * (and, if available, sorting operators) that will be used to
             * eliminate duplicates.
             */
            if (*op).op != SETOP_UNION || !(*op).all {
                let mut pcbstate = MaybeUninit::<ParseCallbackState>::uninit();

                setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, bestlocation);

                /* If it's a recursive union, we need to require hashing support. */
                (*op).groupClauses = lappend(
                    (*op).groupClauses,
                    makeSortGroupClauseForSetOp(rescoltype, recursive) as *mut c_void,
                );

                cancel_parser_errposition_callback(pcbstate.as_mut_ptr());
            }

            /*
             * Construct a dummy tlist entry to return.  We use a SetToDefault
             * node for the expression, since it carries exactly the fields
             * needed, but any other expression node type would do as well.
             */
            if !targetlist.is_null() {
                let rescolnode: *mut SetToDefault = makeNode(T_SetToDefault);
                let restle: *mut TargetEntry;

                (*rescolnode).typeId = rescoltype;
                (*rescolnode).typeMod = rescoltypmod;
                (*rescolnode).collation = rescolcoll;
                (*rescolnode).location = bestlocation;
                restle = makeTargetEntry(
                    rescolnode as *mut Expr,
                    0, /* no need to set resno */
                    null_mut(),
                    false,
                );
                *targetlist = lappend(*targetlist, restle as *mut c_void);
            }
        }
    );
}

/*
 * Process the outputs of the non-recursive term of a recursive union
 * to set up the parent CTE's columns
 */
unsafe fn determineRecursiveColTypes(
    pstate: *mut ParseState,
    larg: *mut Node,
    nrtargetlist: *mut List,
) {
    let mut node: *mut Node;
    let leftmostRTI: c_int;
    let leftmostQuery: *mut Query;
    let mut targetList: *mut List;
    let mut left_tlist: *mut ListCell;
    let mut nrtl: *mut ListCell;
    let mut next_resno: c_int;

    /*
     * Find leftmost leaf SELECT
     */
    node = larg;
    while !node.is_null() && IsA(node, T_SetOperationStmt) {
        node = (*(node as *mut SetOperationStmt)).larg;
    }
    Assert!(!node.is_null() && IsA(node, T_RangeTblRef));
    leftmostRTI = (*(node as *mut RangeTblRef)).rtindex;
    leftmostQuery = (*rt_fetch(leftmostRTI, (*pstate).p_rtable)).subquery;
    Assert!(!leftmostQuery.is_null());

    /*
     * Generate dummy targetlist using column names of leftmost select and
     * dummy result expressions of the non-recursive term.
     */
    targetList = NIL;
    next_resno = 1;

    forboth!(
        nrtl,
        nrtargetlist,
        left_tlist,
        (*leftmostQuery).targetList,
        {
            let nrtle: *mut TargetEntry = *lfirst(nrtl) as *mut TargetEntry;
            let lefttle: *mut TargetEntry = *lfirst(left_tlist) as *mut TargetEntry;
            let colName: *mut c_char;
            let tle: *mut TargetEntry;

            Assert!(!(*lefttle).resjunk);
            colName = pstrdup((*lefttle).resname);
            tle = makeTargetEntry((*nrtle).expr, next_resno as AttrNumber, colName, false);
            next_resno += 1;
            targetList = lappend(targetList, tle as *mut c_void);
        }
    );

    /* Now build CTE's output column info using dummy targetlist */
    analyzeCTETargetList(pstate, (*pstate).p_parent_cte, targetList);
}

/*
 * transformReturnStmt -
 *	  transforms a return statement
 */
unsafe fn transformReturnStmt(pstate: *mut ParseState, stmt: *mut ReturnStmt) -> *mut Query {
    let qry: *mut Query = makeNode(T_Query);

    (*qry).commandType = CMD_SELECT;
    (*qry).isReturn = true;

    (*qry).targetList = list_make1(makeTargetEntry(
        transformExpr(pstate, (*stmt).returnval, EXPR_KIND_SELECT_TARGET) as *mut Expr,
        1,
        null_mut(),
        false,
    ));

    if (*pstate).p_resolve_unknowns {
        resolveTargetListUnknowns(pstate, (*qry).targetList);
    }
    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, null_mut());
    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;
    (*qry).hasWindowFuncs = (*pstate).p_hasWindowFuncs;
    (*qry).hasTargetSRFs = (*pstate).p_hasTargetSRFs;
    (*qry).hasAggs = (*pstate).p_hasAggs;

    assign_query_collations(pstate, qry);

    qry
}

/*
 * transformUpdateStmt -
 *	  transforms an update statement
 */
unsafe fn transformUpdateStmt(pstate: *mut ParseState, stmt: *mut UpdateStmt) -> *mut Query {
    pg_func!(transformUpdateStmt);
    let qry: *mut Query = makeNode(T_Query);
    let nsitem: *mut ParseNamespaceItem;
    let qual: *mut Node;

    (*qry).commandType = CMD_UPDATE;

    /* process the WITH clause independently of all else */
    if !(*stmt).withClause.is_null() {
        (*qry).hasRecursive = (*(*stmt).withClause).recursive;
        (*qry).cteList = transformWithClause(pstate, (*stmt).withClause);
        (*qry).hasModifyingCTE = (*pstate).p_hasModifyingCTE;
    }

    (*qry).resultRelation = setTargetTable(
        pstate,
        (*stmt).relation,
        (*(*stmt).relation).inh,
        true,
        ACL_UPDATE as AclMode,
    );

    /* disallow UPDATE ... WHERE CURRENT OF on a view */
    if !(*stmt).whereClause.is_null()
        && IsA((*stmt).whereClause, T_CurrentOfExpr)
        && (*(*(*pstate).p_target_relation).rd_rel).relkind as c_char == RELKIND_VIEW as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("WHERE CURRENT OF on a view is not implemented")
        );
    }

    nsitem = (*pstate).p_target_nsitem;

    /* subqueries in FROM cannot access the result relation */
    (*nsitem).p_lateral_only = true;
    (*nsitem).p_lateral_ok = false;

    /*
     * the FROM clause is non-standard SQL syntax. We used to be able to do
     * this with REPLACE in POSTQUEL so we keep the feature.
     */
    transformFromClause(pstate, (*stmt).fromClause);

    /* remaining clauses can reference the result relation normally */
    (*nsitem).p_lateral_only = false;
    (*nsitem).p_lateral_ok = true;

    qual = transformWhereClause(
        pstate,
        (*stmt).whereClause,
        EXPR_KIND_WHERE,
        c"WHERE".as_ptr(),
    );

    transformReturningClause(pstate, qry, (*stmt).returningClause, EXPR_KIND_RETURNING);

    /*
     * Now we are done with SELECT-like processing, and can get on with
     * transforming the target list to match the UPDATE target columns.
     */
    (*qry).targetList = transformUpdateTargetList(pstate, (*stmt).targetList);

    (*qry).rtable = (*pstate).p_rtable;
    (*qry).rteperminfos = (*pstate).p_rteperminfos;
    (*qry).jointree = makeFromExpr((*pstate).p_joinlist, qual);

    (*qry).hasTargetSRFs = (*pstate).p_hasTargetSRFs;
    (*qry).hasSubLinks = (*pstate).p_hasSubLinks;

    assign_query_collations(pstate, qry);

    qry
}

/*
 * transformUpdateTargetList -
 *	handle SET clause in UPDATE/MERGE/INSERT ... ON CONFLICT UPDATE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformUpdateTargetList(
    pstate: *mut ParseState,
    origTlist: *mut List,
) -> *mut List {
    pg_func!(transformUpdateTargetList);
    #[allow(unused_assignments)]
    let mut tlist: *mut List = NIL;
    let target_perminfo: *mut RTEPermissionInfo;
    let mut orig_tl: *mut ListCell;
    let mut tl: *mut ListCell;

    tlist = transformTargetList(pstate, origTlist, EXPR_KIND_UPDATE_SOURCE);

    /* Prepare to assign non-conflicting resnos to resjunk attributes */
    if (*pstate).p_next_resno <= RelationGetNumberOfAttributes((*pstate).p_target_relation) as c_int
    {
        (*pstate).p_next_resno =
            RelationGetNumberOfAttributes((*pstate).p_target_relation) as c_int + 1;
    }

    /* Prepare non-junk columns for assignment to target table */
    target_perminfo = (*(*pstate).p_target_nsitem).p_perminfo;
    orig_tl = list_head(origTlist);

    foreach!(tl, tlist, {
        let tle: *mut TargetEntry = *lfirst(tl) as *mut TargetEntry;
        let origTarget: *mut ResTarget;
        let attrno: c_int;

        if (*tle).resjunk {
            /*
             * Resjunk nodes need no additional processing, but be sure they
             * have resnos that do not match any target columns; else rewriter
             * or planner might get confused.  They don't need a resname
             * either.
             */
            (*tle).resno = (*pstate).p_next_resno as AttrNumber;
            (*pstate).p_next_resno += 1;
            (*tle).resname = null_mut();
            continue;
        }
        if orig_tl.is_null() {
            elog!(ERROR, "UPDATE target count mismatch --- internal error");
        }
        origTarget = lfirst_node::<ResTarget>(T_ResTarget, orig_tl);

        attrno = attnameAttNum((*pstate).p_target_relation, (*origTarget).name, true);
        if attrno == InvalidAttrNumber as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    (*origTarget).name,
                    RelationGetRelationName((*pstate).p_target_relation)
                ),
                if (*origTarget).indirection != NIL
                    && strcmp(
                        (*origTarget).name,
                        (*(*(*pstate).p_target_nsitem).p_names).aliasname,
                    ) == 0
                {
                    errhint!("SET target columns cannot be qualified with the relation name.")
                } else {
                    0
                },
                parser_errposition(pstate, (*origTarget).location)
            );
        }

        updateTargetListEntry(
            pstate,
            tle,
            (*origTarget).name,
            attrno,
            (*origTarget).indirection,
            (*origTarget).location,
        );

        /* Mark the target column as requiring update permissions */
        (*target_perminfo).updatedCols = bms_add_member(
            (*target_perminfo).updatedCols,
            attrno - FirstLowInvalidHeapAttributeNumber,
        );

        orig_tl = lnext(origTlist, orig_tl);
    });
    if !orig_tl.is_null() {
        elog!(ERROR, "UPDATE target count mismatch --- internal error");
    }

    tlist
}

/*
 * addNSItemForReturning -
 *	add a ParseNamespaceItem for the OLD or NEW alias in RETURNING.
 */
unsafe fn addNSItemForReturning(
    pstate: *mut ParseState,
    aliasname: *const c_char,
    returning_type: VarReturningType,
) {
    let colnames: *mut List;
    let numattrs: c_int;
    let nscolumns: *mut ParseNamespaceColumn;
    let nsitem: *mut ParseNamespaceItem;

    /* copy per-column data from the target relation */
    colnames = (*(*(*(*pstate).p_target_nsitem).p_rte).eref).colnames;
    numattrs = list_length(colnames);

    nscolumns = palloc_array::<ParseNamespaceColumn>(numattrs as Size);

    memcpy(
        nscolumns as *mut c_void,
        (*(*pstate).p_target_nsitem).p_nscolumns as *const c_void,
        (numattrs as Size).wrapping_mul(size_of::<ParseNamespaceColumn>()),
    );

    /* mark all columns as returning OLD/NEW */
    let mut i: c_int = 0;
    while i < numattrs {
        (*nscolumns.offset(i as isize)).p_varreturningtype = returning_type;
        i += 1;
    }

    /* build the nsitem, copying most fields from the target relation */
    nsitem = palloc_object::<ParseNamespaceItem>();
    (*nsitem).p_names = makeAlias(aliasname, colnames);
    (*nsitem).p_rte = (*(*pstate).p_target_nsitem).p_rte;
    (*nsitem).p_rtindex = (*(*pstate).p_target_nsitem).p_rtindex;
    (*nsitem).p_perminfo = (*(*pstate).p_target_nsitem).p_perminfo;
    (*nsitem).p_nscolumns = nscolumns;
    (*nsitem).p_returning_type = returning_type;

    /* add it to the query namespace as a table-only item */
    addNSItemToQuery(pstate, nsitem, false, true, false);
}

/*
 * transformReturningClause -
 *	handle a RETURNING clause in INSERT/UPDATE/DELETE/MERGE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformReturningClause(
    pstate: *mut ParseState,
    qry: *mut Query,
    returningClause: *mut ReturningClause,
    exprKind: ParseExprKind,
) {
    pg_func!(transformReturningClause);
    let save_nslen: c_int = list_length((*pstate).p_namespace);
    let save_next_resno: c_int;

    if returningClause.is_null() {
        return; /* nothing to do */
    }

    /*
     * Scan RETURNING WITH(...) options for OLD/NEW alias names.  Complain if
     * there is any conflict with existing relations.
     */
    foreach_node!(
        ReturningOption,
        T_ReturningOption,
        option,
        option__state,
        (*returningClause).options,
        {
            match (*option).option {
                RETURNING_OPTION_OLD => {
                    if !(*qry).returningOldAlias.is_null() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            /* translator: %s is OLD or NEW */
                            errmsg!("%s cannot be specified multiple times", c"OLD".as_ptr()),
                            parser_errposition(pstate, (*option).location)
                        );
                    }
                    (*qry).returningOldAlias = (*option).value;
                }

                RETURNING_OPTION_NEW => {
                    if !(*qry).returningNewAlias.is_null() {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            /* translator: %s is OLD or NEW */
                            errmsg!("%s cannot be specified multiple times", c"NEW".as_ptr()),
                            parser_errposition(pstate, (*option).location)
                        );
                    }
                    (*qry).returningNewAlias = (*option).value;
                }

                _ => {
                    elog!(
                        ERROR,
                        "unrecognized returning option: %d",
                        (*option).option as c_int
                    );
                }
            }

            if !refnameNamespaceItem(pstate, null_mut(), (*option).value, -1, null_mut()).is_null()
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_ALIAS),
                    errmsg!(
                        "table name \"%s\" specified more than once",
                        (*option).value
                    ),
                    parser_errposition(pstate, (*option).location)
                );
            }

            addNSItemForReturning(
                pstate,
                (*option).value,
                if (*option).option == RETURNING_OPTION_OLD {
                    VAR_RETURNING_OLD
                } else {
                    VAR_RETURNING_NEW
                },
            );
        }
    );

    /*
     * If OLD/NEW alias names weren't explicitly specified, use "old"/"new"
     * unless masked by existing relations.
     */
    if (*qry).returningOldAlias.is_null()
        && refnameNamespaceItem(pstate, null_mut(), c"old".as_ptr(), -1, null_mut()).is_null()
    {
        (*qry).returningOldAlias = c"old".as_ptr() as *mut c_char;
        addNSItemForReturning(pstate, c"old".as_ptr(), VAR_RETURNING_OLD);
    }
    if (*qry).returningNewAlias.is_null()
        && refnameNamespaceItem(pstate, null_mut(), c"new".as_ptr(), -1, null_mut()).is_null()
    {
        (*qry).returningNewAlias = c"new".as_ptr() as *mut c_char;
        addNSItemForReturning(pstate, c"new".as_ptr(), VAR_RETURNING_NEW);
    }

    /*
     * We need to assign resnos starting at one in the RETURNING list. Save
     * and restore the main tlist's value of p_next_resno, just in case
     * someone looks at it later (probably won't happen).
     */
    save_next_resno = (*pstate).p_next_resno;
    (*pstate).p_next_resno = 1;

    /* transform RETURNING expressions identically to a SELECT targetlist */
    (*qry).returningList = transformTargetList(pstate, (*returningClause).exprs, exprKind);

    /*
     * Complain if the nonempty tlist expanded to nothing (which is possible
     * if it contains only a star-expansion of a zero-column table).  If we
     * allow this, the parsed Query will look like it didn't have RETURNING,
     * with results that would probably surprise the user.
     */
    if (*qry).returningList == NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("RETURNING must have at least one column"),
            parser_errposition(
                pstate,
                exprLocation(*linitial((*returningClause).exprs) as *const Node)
            )
        );
    }

    /* mark column origins */
    markTargetListOrigins(pstate, (*qry).returningList);

    /* resolve any still-unresolved output columns as being type text */
    if (*pstate).p_resolve_unknowns {
        resolveTargetListUnknowns(pstate, (*qry).returningList);
    }

    /* restore state */
    (*pstate).p_namespace = list_truncate((*pstate).p_namespace, save_nslen);
    (*pstate).p_next_resno = save_next_resno;
}

/*
 * transformPLAssignStmt -
 *	  transform a PL/pgSQL assignment statement
 *
 * If there is no opt_indirection, the transformed statement looks like
 * "SELECT a_expr ...", except the expression has been cast to the type of
 * the target.  With indirection, it's still a SELECT, but the expression will
 * incorporate FieldStore and/or assignment SubscriptingRef nodes to compute a
 * new value for a container-type variable represented by the target.  The
 * expression references the target as the container source.
 */
unsafe fn transformPLAssignStmt(pstate: *mut ParseState, stmt: *mut PLAssignStmt) -> *mut Query {
    pg_func!(transformPLAssignStmt);
    let qry: *mut Query;
    let cref: *mut ColumnRef = makeNode(T_ColumnRef);
    let mut indirection: *mut List = (*stmt).indirection;
    let mut nnames: c_int = (*stmt).nnames;
    let target: *mut Node;
    /* uninitialized in the C */
    let mut passthru: SelectStmtPassthrough = SelectStmtPassthrough {
        stmt: null_mut(),
        target: null_mut(),
        indirection: null_mut(),
    };
    let save_resolve_unknowns: bool;

    /*
     * First, construct a ColumnRef for the target variable.  If the target
     * has more than one dotted name, we have to pull the extra names out of
     * the indirection list.
     */
    (*cref).fields = list_make1(makeString((*stmt).name));
    (*cref).location = (*stmt).location;
    if nnames > 1 {
        /* avoid munging the raw parsetree */
        indirection = list_copy(indirection);
        /* while (--nnames > 0 && indirection != NIL); nnames is not read after the loop */
        loop {
            nnames -= 1;
            if !(nnames > 0 && indirection != NIL) {
                break;
            }
            let ind: *mut Node = *linitial(indirection) as *mut Node;

            if !IsA(ind, T_String) {
                elog!(ERROR, "invalid name count in PLAssignStmt");
            }
            (*cref).fields = lappend((*cref).fields, ind as *mut c_void);
            indirection = list_delete_first(indirection);
        }
    }

    /*
     * Transform the target reference.  Typically we will get back a Param
     * node, but there's no reason to be too picky about its type.  (Note that
     * we must do this before calling transformSelectStmt.  It's tempting to
     * do it inside transformPLAssignStmtTarget, but we need to do it before
     * adding any FROM tables to the pstate's namespace, else we might wrongly
     * resolve the target as a table column.)
     */
    target = transformExpr(pstate, cref as *mut Node, EXPR_KIND_UPDATE_TARGET);

    /* Set up passthrough data for transformPLAssignStmtTarget */
    passthru.stmt = stmt;
    passthru.target = target;
    passthru.indirection = indirection;

    /*
     * To avoid duplicating a lot of code, we use transformSelectStmt to do
     * almost all of the work.  However, we need to do additional processing
     * on the SELECT's targetlist after it's been transformed, but before
     * possible addition of targetlist items for ORDER BY or GROUP BY.
     * transformSelectStmt knows it should call transformPLAssignStmtTarget if
     * it's passed a passthru argument.
     *
     * Also, disable resolution of unknown-type tlist items; PL/pgSQL wants to
     * deal with that itself.
     */
    save_resolve_unknowns = (*pstate).p_resolve_unknowns;
    (*pstate).p_resolve_unknowns = false;
    qry = transformSelectStmt(pstate, (*stmt).val, &raw mut passthru);
    (*pstate).p_resolve_unknowns = save_resolve_unknowns;

    qry
}

/*
 * Callback function to adjust a SELECT's tlist to make the output suitable
 * for assignment to a PLAssignStmt's target variable.
 *
 * Note: we actually modify the tle->expr in-place, but the function's API
 * is set up to not presume that.
 */
unsafe fn transformPLAssignStmtTarget(
    pstate: *mut ParseState,
    tlist: *mut List,
    passthru: *mut SelectStmtPassthrough,
) -> *mut List {
    pg_func!(transformPLAssignStmtTarget);
    let stmt: *mut PLAssignStmt = (*passthru).stmt;
    let target: *mut Node = (*passthru).target;
    let indirection: *mut List = (*passthru).indirection;
    let targettype: Oid;
    let targettypmod: int32;
    let targetcollation: Oid;
    let tle: *mut TargetEntry;
    let type_id: Oid;

    targettype = exprType(target);
    targettypmod = exprTypmod(target);
    targetcollation = exprCollation(target);

    /* we should have exactly one targetlist item */
    if list_length(tlist) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg_plural!(
                "assignment source returned %d column",
                "assignment source returned %d columns",
                list_length(tlist) as c_ulong,
                list_length(tlist)
            )
        );
    }

    tle = linitial_node::<TargetEntry>(T_TargetEntry, tlist);

    /*
     * This next bit is similar to transformAssignedExpr; the key difference
     * is we use COERCION_PLPGSQL not COERCION_ASSIGNMENT.
     */
    type_id = exprType((*tle).expr as *const Node);

    (*pstate).p_expr_kind = EXPR_KIND_UPDATE_TARGET;

    if indirection != NIL {
        (*tle).expr = transformAssignmentIndirection(
            pstate,
            target,
            (*stmt).name,
            false,
            targettype,
            targettypmod,
            targetcollation,
            indirection,
            list_head(indirection),
            (*tle).expr as *mut Node,
            COERCION_PLPGSQL,
            exprLocation(target),
        ) as *mut Expr;
    } else if targettype != type_id
        && (targettype == RECORDOID as Oid || ISCOMPLEX(targettype))
        && (type_id == RECORDOID as Oid || ISCOMPLEX(type_id))
    {
        /*
         * Hack: do not let coerce_to_target_type() deal with inconsistent
         * composite types.  Just pass the expression result through as-is,
         * and let the PL/pgSQL executor do the conversion its way.  This is
         * rather bogus, but it's needed for backwards compatibility.
         */
    } else {
        /*
         * For normal non-qualified target column, do type checking and
         * coercion.
         */
        let orig_expr: *mut Node = (*tle).expr as *mut Node;

        (*tle).expr = coerce_to_target_type(
            pstate,
            orig_expr,
            type_id,
            targettype,
            targettypmod,
            COERCION_PLPGSQL,
            COERCE_IMPLICIT_CAST,
            -1,
        ) as *mut Expr;
        /* With COERCION_PLPGSQL, this error is probably unreachable */
        if (*tle).expr.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "variable \"%s\" is of type %s but expression is of type %s",
                    (*stmt).name,
                    format_type_be(targettype),
                    format_type_be(type_id)
                ),
                errhint!("You will need to rewrite or cast the expression."),
                parser_errposition(pstate, exprLocation(orig_expr))
            );
        }
    }

    (*pstate).p_expr_kind = EXPR_KIND_NONE;

    list_make1(tle)
}

/*
 * transformDeclareCursorStmt -
 *	transform a DECLARE CURSOR Statement
 *
 * DECLARE CURSOR is like other utility statements in that we emit it as a
 * CMD_UTILITY Query node; however, we must first transform the contained
 * query.  We used to postpone that until execution, but it's really necessary
 * to do it during the normal parse analysis phase to ensure that side effects
 * of parser hooks happen at the expected time.
 */
unsafe fn transformDeclareCursorStmt(
    pstate: *mut ParseState,
    stmt: *mut DeclareCursorStmt,
) -> *mut Query {
    pg_func!(transformDeclareCursorStmt);
    let result: *mut Query;
    let query: *mut Query;

    if ((*stmt).options & CURSOR_OPT_SCROLL as c_int) != 0
        && ((*stmt).options & CURSOR_OPT_NO_SCROLL as c_int) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_DEFINITION),
            /* translator: %s is a SQL keyword */
            errmsg!(
                "cannot specify both %s and %s",
                c"SCROLL".as_ptr(),
                c"NO SCROLL".as_ptr()
            )
        );
    }

    if ((*stmt).options & CURSOR_OPT_ASENSITIVE as c_int) != 0
        && ((*stmt).options & CURSOR_OPT_INSENSITIVE as c_int) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_DEFINITION),
            /* translator: %s is a SQL keyword */
            errmsg!(
                "cannot specify both %s and %s",
                c"ASENSITIVE".as_ptr(),
                c"INSENSITIVE".as_ptr()
            )
        );
    }

    /* Transform contained query, not allowing SELECT INTO */
    query = transformStmt(pstate, (*stmt).query);
    (*stmt).query = query as *mut Node;

    /* Grammar should not have allowed anything but SELECT */
    if !IsA(query, T_Query) || (*query).commandType != CMD_SELECT {
        elog!(ERROR, "unexpected non-SELECT command in DECLARE CURSOR");
    }

    /*
     * We also disallow data-modifying WITH in a cursor.  (This could be
     * allowed, but the semantics of when the updates occur might be
     * surprising.)
     */
    if (*query).hasModifyingCTE {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("DECLARE CURSOR must not contain data-modifying statements in WITH")
        );
    }

    /* FOR UPDATE and WITH HOLD are not compatible */
    if (*query).rowMarks != NIL && ((*stmt).options & CURSOR_OPT_HOLD as c_int) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "DECLARE CURSOR WITH HOLD ... %s is not supported",
                LCS_asString((*(*linitial((*query).rowMarks) as *mut RowMarkClause)).strength)
            ),
            errdetail!("Holdable cursors must be READ ONLY.")
        );
    }

    /* FOR UPDATE and SCROLL are not compatible */
    if (*query).rowMarks != NIL && ((*stmt).options & CURSOR_OPT_SCROLL as c_int) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "DECLARE SCROLL CURSOR ... %s is not supported",
                LCS_asString((*(*linitial((*query).rowMarks) as *mut RowMarkClause)).strength)
            ),
            errdetail!("Scrollable cursors must be READ ONLY.")
        );
    }

    /* FOR UPDATE and INSENSITIVE are not compatible */
    if (*query).rowMarks != NIL && ((*stmt).options & CURSOR_OPT_INSENSITIVE as c_int) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_DEFINITION),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "DECLARE INSENSITIVE CURSOR ... %s is not valid",
                LCS_asString((*(*linitial((*query).rowMarks) as *mut RowMarkClause)).strength)
            ),
            errdetail!("Insensitive cursors must be READ ONLY.")
        );
    }

    /* represent the command as a utility Query */
    result = makeNode(T_Query);
    (*result).commandType = CMD_UTILITY;
    (*result).utilityStmt = stmt as *mut Node;

    result
}

/*
 * transformExplainStmt -
 *	transform an EXPLAIN Statement
 *
 * EXPLAIN is like other utility statements in that we emit it as a
 * CMD_UTILITY Query node; however, we must first transform the contained
 * query.  We used to postpone that until execution, but it's really necessary
 * to do it during the normal parse analysis phase to ensure that side effects
 * of parser hooks happen at the expected time.
 */
unsafe fn transformExplainStmt(pstate: *mut ParseState, stmt: *mut ExplainStmt) -> *mut Query {
    let result: *mut Query;
    let mut generic_plan: bool = false;
    let mut paramTypes: *mut Oid = null_mut();
    let mut numParams: c_int = 0;

    /*
     * If we have no external source of parameter definitions, and the
     * GENERIC_PLAN option is specified, then accept variable parameter
     * definitions (similarly to PREPARE, for example).
     */
    if (*pstate).p_paramref_hook.is_none() {
        let mut lc: *mut ListCell;

        foreach!(lc, (*stmt).options, {
            let opt: *mut DefElem = *lfirst(lc) as *mut DefElem;

            if strcmp((*opt).defname, c"generic_plan".as_ptr()) == 0 {
                generic_plan = defGetBoolean(opt);
            }
            /* don't "break", as we want the last value */
        });
        if generic_plan {
            setup_parse_variable_parameters(pstate, &raw mut paramTypes, &raw mut numParams);
        }
    }

    /* transform contained query, allowing SELECT INTO */
    (*stmt).query = transformOptionalSelectInto(pstate, (*stmt).query) as *mut Node;

    /* make sure all is well with parameter types */
    if generic_plan {
        check_variable_parameters(pstate, (*stmt).query as *mut Query);
    }

    /* represent the command as a utility Query */
    result = makeNode(T_Query);
    (*result).commandType = CMD_UTILITY;
    (*result).utilityStmt = stmt as *mut Node;

    result
}

/*
 * transformCreateTableAsStmt -
 *	transform a CREATE TABLE AS, SELECT ... INTO, or CREATE MATERIALIZED VIEW
 *	Statement
 *
 * As with DECLARE CURSOR and EXPLAIN, transform the contained statement now.
 */
unsafe fn transformCreateTableAsStmt(
    pstate: *mut ParseState,
    stmt: *mut CreateTableAsStmt,
) -> *mut Query {
    pg_func!(transformCreateTableAsStmt);
    let result: *mut Query;
    let query: *mut Query;

    /* transform contained query, not allowing SELECT INTO */
    query = transformStmt(pstate, (*stmt).query);
    (*stmt).query = query as *mut Node;

    /* additional work needed for CREATE MATERIALIZED VIEW */
    if (*stmt).objtype == OBJECT_MATVIEW {
        let mut temp_object = MaybeUninit::<ObjectAddress>::uninit();

        /*
         * Prohibit a data-modifying CTE in the query used to create a
         * materialized view. It's not sufficiently clear what the user would
         * want to happen if the MV is refreshed or incrementally maintained.
         */
        if (*query).hasModifyingCTE {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("materialized views must not use data-modifying statements in WITH")
            );
        }

        /*
         * Check whether any temporary database objects are used in the
         * creation query. It would be hard to refresh data or incrementally
         * maintain it if a source disappeared.
         */
        if query_uses_temp_object(query, temp_object.as_mut_ptr()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("materialized views must not use temporary objects"),
                errdetail!(
                    "This view depends on temporary %s.",
                    getObjectDescription(temp_object.as_ptr(), false)
                )
            );
        }

        /*
         * A materialized view would either need to save parameters for use in
         * maintaining/loading the data or prohibit them entirely.  The latter
         * seems safer and more sane.
         */
        if query_contains_extern_params(query) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("materialized views may not be defined using bound parameters")
            );
        }

        /*
         * For now, we disallow unlogged materialized views, because it seems
         * like a bad idea for them to just go to empty after a crash. (If we
         * could mark them as unpopulated, that would be better, but that
         * requires catalog changes which crash recovery can't presently
         * handle.)
         */
        if (*(*(*stmt).into).rel).relpersistence as c_char == RELPERSISTENCE_UNLOGGED as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("materialized views cannot be unlogged")
            );
        }

        /*
         * At runtime, we'll need a copy of the parsed-but-not-rewritten Query
         * for purposes of creating the view's ON SELECT rule.  We stash that
         * in the IntoClause because that's where intorel_startup() can
         * conveniently get it from.
         */
        (*(*stmt).into).viewQuery = copyObject(query);
    }

    /* represent the command as a utility Query */
    result = makeNode(T_Query);
    (*result).commandType = CMD_UTILITY;
    (*result).utilityStmt = stmt as *mut Node;

    result
}

/*
 * transform a CallStmt
 */
unsafe fn transformCallStmt(pstate: *mut ParseState, stmt: *mut CallStmt) -> *mut Query {
    pg_func!(transformCallStmt);
    let mut targs: *mut List;
    let mut lc: *mut ListCell;
    let node: *mut Node;
    let fexpr: *mut FuncExpr;
    let proctup: HeapTuple;
    let proargmodes: Datum;
    let mut isNull: bool = false;
    let mut outargs: *mut List = NIL;
    let result: *mut Query;

    /*
     * First, do standard parse analysis on the procedure call and its
     * arguments, allowing us to identify the called procedure.
     */
    targs = NIL;
    foreach!(lc, (*(*stmt).funccall).args, {
        targs = lappend(
            targs,
            transformExpr(pstate, *lfirst(lc) as *mut Node, EXPR_KIND_CALL_ARGUMENT) as *mut c_void,
        );
    });

    node = ParseFuncOrColumn(
        pstate,
        (*(*stmt).funccall).funcname,
        targs,
        (*pstate).p_last_srf,
        (*stmt).funccall,
        true,
        (*(*stmt).funccall).location,
    );

    assign_expr_collations(pstate, node);

    fexpr = castNode::<FuncExpr, Node>(T_FuncExpr, node);

    proctup = SearchSysCache1(PROCOID as c_int, ObjectIdGetDatum((*fexpr).funcid));
    if !HeapTupleIsValid(proctup) {
        elog!(
            ERROR,
            "cache lookup failed for function %u",
            (*fexpr).funcid
        );
    }

    /*
     * Expand the argument list to deal with named-argument notation and
     * default arguments.  For ordinary FuncExprs this'd be done during
     * planning, but a CallStmt doesn't go through planning, and there seems
     * no good reason not to do it here.
     */
    (*fexpr).args =
        expand_function_arguments((*fexpr).args, true, (*fexpr).funcresulttype, proctup);

    /* Fetch proargmodes; if it's null, there are no output args */
    proargmodes = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_proargmodes as AttrNumber,
        &raw mut isNull,
    );
    if !isNull {
        /*
         * Split the list into input arguments in fexpr->args and output
         * arguments in stmt->outargs.  INOUT arguments appear in both lists.
         */
        let arr: *mut ArrayType;
        let numargs: c_int;
        let argmodes: *mut c_char;
        let mut inargs: *mut List;
        let mut i: c_int;

        arr = DatumGetArrayTypeP(proargmodes); /* ensure not toasted */
        numargs = list_length((*fexpr).args);
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr) != numargs
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != CHAROID as Oid
        {
            elog!(
                ERROR,
                "proargmodes is not a 1-D char array of length %d or it contains nulls",
                numargs
            );
        }
        argmodes = ARR_DATA_PTR(arr) as *mut c_char;

        inargs = NIL;
        i = 0;
        foreach!(lc, (*fexpr).args, {
            let n: *mut Node = *lfirst(lc) as *mut Node;

            match *argmodes.offset(i as isize) {
                m if m == PROARGMODE_IN as c_char || m == PROARGMODE_VARIADIC as c_char => {
                    inargs = lappend(inargs, n as *mut c_void);
                }
                m if m == PROARGMODE_OUT as c_char => {
                    outargs = lappend(outargs, n as *mut c_void);
                }
                m if m == PROARGMODE_INOUT as c_char => {
                    inargs = lappend(inargs, n as *mut c_void);
                    outargs = lappend(outargs, copyObject(n) as *mut c_void);
                }
                _ => {
                    /* note we don't support PROARGMODE_TABLE */
                    elog!(
                        ERROR,
                        "invalid argmode %c for procedure",
                        *argmodes.offset(i as isize) as c_int
                    );
                }
            }
            i += 1;
        });
        (*fexpr).args = inargs;
    }

    (*stmt).funcexpr = fexpr;
    (*stmt).outargs = outargs;

    ReleaseSysCache(proctup);

    /* represent the command as a utility Query */
    result = makeNode(T_Query);
    (*result).commandType = CMD_UTILITY;
    (*result).utilityStmt = stmt as *mut Node;

    result
}

/*
 * Produce a string representation of a LockClauseStrength value.
 * This should only be applied to valid values (not LCS_NONE).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LCS_asString(strength: LockClauseStrength) -> *const c_char {
    match strength {
        LCS_NONE => {
            Assert!(false);
        }
        LCS_FORKEYSHARE => return c"FOR KEY SHARE".as_ptr(),
        LCS_FORSHARE => return c"FOR SHARE".as_ptr(),
        LCS_FORNOKEYUPDATE => return c"FOR NO KEY UPDATE".as_ptr(),
        LCS_FORUPDATE => return c"FOR UPDATE".as_ptr(),
        _ => {}
    }
    c"FOR some".as_ptr() /* shouldn't happen */
}

/*
 * Check for features that are not supported with FOR [KEY] UPDATE/SHARE.
 *
 * exported so planner can check again after rewriting, query pullup, etc
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckSelectLocking(qry: *mut Query, strength: LockClauseStrength) {
    pg_func!(CheckSelectLocking);
    Assert!(strength != LCS_NONE); /* else caller error */

    if !(*qry).setOperations.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with UNION/INTERSECT/EXCEPT",
                LCS_asString(strength)
            )
        );
    }
    if (*qry).distinctClause != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with DISTINCT clause",
                LCS_asString(strength)
            )
        );
    }
    if (*qry).groupClause != NIL || (*qry).groupingSets != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with GROUP BY clause",
                LCS_asString(strength)
            )
        );
    }
    if !(*qry).havingQual.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with HAVING clause",
                LCS_asString(strength)
            )
        );
    }
    if (*qry).hasAggs {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with aggregate functions",
                LCS_asString(strength)
            )
        );
    }
    if (*qry).hasWindowFuncs {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with window functions",
                LCS_asString(strength)
            )
        );
    }
    if (*qry).hasTargetSRFs {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*------
            translator: %s is a SQL row locking clause such as FOR UPDATE */
            errmsg!(
                "%s is not allowed with set-returning functions in the target list",
                LCS_asString(strength)
            )
        );
    }
}

/*
 * Transform a FOR [KEY] UPDATE/SHARE clause
 *
 * This basically involves replacing names by integer relids.
 *
 * NB: if you need to change this, see also markQueryForLocking()
 * in rewriteHandler.c, and isLockedRefname() in parse_relation.c.
 */
unsafe fn transformLockingClause(
    pstate: *mut ParseState,
    qry: *mut Query,
    lc: *mut LockingClause,
    pushedDown: bool,
) {
    pg_func!(transformLockingClause);
    let lockedRels: *mut List = (*lc).lockedRels;
    let mut l: *mut ListCell;
    let mut rt: *mut ListCell;
    let mut i: Index;
    let allrels: *mut LockingClause;

    CheckSelectLocking(qry, (*lc).strength);

    /* make a clause we can pass down to subqueries to select all rels */
    allrels = makeNode(T_LockingClause);
    (*allrels).lockedRels = NIL; /* indicates all rels */
    (*allrels).strength = (*lc).strength;
    (*allrels).waitPolicy = (*lc).waitPolicy;

    if lockedRels == NIL {
        /*
         * Lock all regular tables used in query and its subqueries.  We
         * examine inFromCl to exclude auto-added RTEs, particularly NEW/OLD
         * in rules.  This is a bit of an abuse of a mostly-obsolete flag, but
         * it's convenient.  We can't rely on the namespace mechanism that has
         * largely replaced inFromCl, since for example we need to lock
         * base-relation RTEs even if they are masked by upper joins.
         */
        i = 0;
        foreach!(rt, (*qry).rtable, {
            let rte: *mut RangeTblEntry = *lfirst(rt) as *mut RangeTblEntry;

            i += 1;
            if !(*rte).inFromCl {
                continue;
            }
            match (*rte).rtekind {
                RTE_RELATION => {
                    let perminfo: *mut RTEPermissionInfo;

                    applyLockingClause(qry, i, (*lc).strength, (*lc).waitPolicy, pushedDown);
                    perminfo = getRTEPermissionInfo((*qry).rteperminfos, rte);
                    (*perminfo).requiredPerms |= ACL_SELECT_FOR_UPDATE as AclMode;
                }
                RTE_SUBQUERY => {
                    applyLockingClause(qry, i, (*lc).strength, (*lc).waitPolicy, pushedDown);

                    /*
                     * FOR UPDATE/SHARE of subquery is propagated to all of
                     * subquery's rels, too.  We could do this later (based on
                     * the marking of the subquery RTE) but it is convenient
                     * to have local knowledge in each query level about which
                     * rels need to be opened with RowShareLock.
                     */
                    transformLockingClause(pstate, (*rte).subquery, allrels, true);
                }
                _ => { /* ignore all other RTE kinds */ }
            }
        });
    } else {
        /*
         * Lock just the named tables.  As above, we allow locking any base
         * relation regardless of alias-visibility rules, so we need to
         * examine inFromCl to exclude OLD/NEW.
         */
        foreach!(l, lockedRels, {
            let thisrel: *mut RangeVar = *lfirst(l) as *mut RangeVar;

            /* For simplicity we insist on unqualified alias names here */
            if !(*thisrel).catalogname.is_null() || !(*thisrel).schemaname.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    /*------
                    translator: %s is a SQL row locking clause such as FOR UPDATE */
                    errmsg!(
                        "%s must specify unqualified relation names",
                        LCS_asString((*lc).strength)
                    ),
                    parser_errposition(pstate, (*thisrel).location)
                );
            }

            i = 0;
            foreach!(rt, (*qry).rtable, {
                let rte: *mut RangeTblEntry = *lfirst(rt) as *mut RangeTblEntry;
                let mut rtename: *mut c_char = (*(*rte).eref).aliasname;

                i += 1;
                if !(*rte).inFromCl {
                    continue;
                }

                /*
                 * A join RTE without an alias is not visible as a relation
                 * name and needs to be skipped (otherwise it might hide a
                 * base relation with the same name), except if it has a USING
                 * alias, which *is* visible.
                 *
                 * Subquery and values RTEs without aliases are never visible
                 * as relation names and must always be skipped.
                 */
                if (*rte).alias.is_null() {
                    if (*rte).rtekind == RTE_JOIN {
                        if (*rte).join_using_alias.is_null() {
                            continue;
                        }
                        rtename = (*(*rte).join_using_alias).aliasname;
                    } else if (*rte).rtekind == RTE_SUBQUERY || (*rte).rtekind == RTE_VALUES {
                        continue;
                    }
                }

                if strcmp(rtename, (*thisrel).relname) == 0 {
                    match (*rte).rtekind {
                        RTE_RELATION => {
                            let perminfo: *mut RTEPermissionInfo;

                            applyLockingClause(
                                qry,
                                i,
                                (*lc).strength,
                                (*lc).waitPolicy,
                                pushedDown,
                            );
                            perminfo = getRTEPermissionInfo((*qry).rteperminfos, rte);
                            (*perminfo).requiredPerms |= ACL_SELECT_FOR_UPDATE as AclMode;
                        }
                        RTE_SUBQUERY => {
                            applyLockingClause(
                                qry,
                                i,
                                (*lc).strength,
                                (*lc).waitPolicy,
                                pushedDown,
                            );
                            /* see comment above */
                            transformLockingClause(pstate, (*rte).subquery, allrels, true);
                        }
                        RTE_JOIN => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                /*------
                                translator: %s is a SQL row locking clause such as FOR UPDATE */
                                errmsg!(
                                    "%s cannot be applied to a join",
                                    LCS_asString((*lc).strength)
                                ),
                                parser_errposition(pstate, (*thisrel).location)
                            );
                        }
                        RTE_FUNCTION => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                /*------
                                translator: %s is a SQL row locking clause such as FOR UPDATE */
                                errmsg!(
                                    "%s cannot be applied to a function",
                                    LCS_asString((*lc).strength)
                                ),
                                parser_errposition(pstate, (*thisrel).location)
                            );
                        }
                        RTE_TABLEFUNC => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                /*------
                                translator: %s is a SQL row locking clause such as FOR UPDATE */
                                errmsg!(
                                    "%s cannot be applied to a table function",
                                    LCS_asString((*lc).strength)
                                ),
                                parser_errposition(pstate, (*thisrel).location)
                            );
                        }
                        RTE_VALUES => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                /*------
                                translator: %s is a SQL row locking clause such as FOR UPDATE */
                                errmsg!(
                                    "%s cannot be applied to VALUES",
                                    LCS_asString((*lc).strength)
                                ),
                                parser_errposition(pstate, (*thisrel).location)
                            );
                        }
                        RTE_CTE => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                /*------
                                translator: %s is a SQL row locking clause such as FOR UPDATE */
                                errmsg!(
                                    "%s cannot be applied to a WITH query",
                                    LCS_asString((*lc).strength)
                                ),
                                parser_errposition(pstate, (*thisrel).location)
                            );
                        }
                        RTE_NAMEDTUPLESTORE => {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                /*------
                                translator: %s is a SQL row locking clause such as FOR UPDATE */
                                errmsg!(
                                    "%s cannot be applied to a named tuplestore",
                                    LCS_asString((*lc).strength)
                                ),
                                parser_errposition(pstate, (*thisrel).location)
                            );
                        }

                        /* Shouldn't be possible to see RTE_RESULT here */
                        _ => {
                            elog!(ERROR, "unrecognized RTE type: %d", (*rte).rtekind as c_int);
                        }
                    }
                    break; /* out of foreach loop */
                }
            });
            if rt.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_TABLE),
                    /*------
                    translator: %s is a SQL row locking clause such as FOR UPDATE */
                    errmsg!(
                        "relation \"%s\" in %s clause not found in FROM clause",
                        (*thisrel).relname,
                        LCS_asString((*lc).strength)
                    ),
                    parser_errposition(pstate, (*thisrel).location)
                );
            }
        });
    }
}

/*
 * Record locking info for a single rangetable item
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn applyLockingClause(
    qry: *mut Query,
    rtindex: Index,
    strength: LockClauseStrength,
    waitPolicy: LockWaitPolicy,
    pushedDown: bool,
) {
    let mut rc: *mut RowMarkClause;

    Assert!(strength != LCS_NONE); /* else caller error */

    /* If it's an explicit clause, make sure hasForUpdate gets set */
    if !pushedDown {
        (*qry).hasForUpdate = true;
    }

    /* Check for pre-existing entry for same rtindex */
    rc = get_parse_rowmark(qry, rtindex);
    if !rc.is_null() {
        /*
         * If the same RTE is specified with more than one locking strength,
         * use the strongest.  (Reasonable, since you can't take both a shared
         * and exclusive lock at the same time; it'll end up being exclusive
         * anyway.)
         *
         * Similarly, if the same RTE is specified with more than one lock
         * wait policy, consider that NOWAIT wins over SKIP LOCKED, which in
         * turn wins over waiting for the lock (the default).  This is a bit
         * more debatable but raising an error doesn't seem helpful. (Consider
         * for instance SELECT FOR UPDATE NOWAIT from a view that internally
         * contains a plain FOR UPDATE spec.)  Having NOWAIT win over SKIP
         * LOCKED is reasonable since the former throws an error in case of
         * coming across a locked tuple, which may be undesirable in some
         * cases but it seems better than silently returning inconsistent
         * results.
         *
         * And of course pushedDown becomes false if any clause is explicit.
         */
        (*rc).strength = Max((*rc).strength, strength);
        (*rc).waitPolicy = Max((*rc).waitPolicy, waitPolicy);
        (*rc).pushedDown &= pushedDown;
        return;
    }

    /* Make a new RowMarkClause */
    rc = makeNode(T_RowMarkClause);
    (*rc).rti = rtindex;
    (*rc).strength = strength;
    (*rc).waitPolicy = waitPolicy;
    (*rc).pushedDown = pushedDown;
    (*qry).rowMarks = lappend((*qry).rowMarks, rc as *mut c_void);
}

/*
 * Coverage testing for raw_expression_tree_walker().
 *
 * When enabled, we run raw_expression_tree_walker() over every DML statement
 * submitted to parse analysis.  Without this provision, that function is only
 * applied in limited cases involving CTEs, and we don't really want to have
 * to test everything inside as well as outside a CTE.
 */
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
unsafe extern "C" fn test_raw_expression_coverage(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    raw_expression_tree_walker(node, test_raw_expression_coverage, context)
}
/* DEBUG_NODE_TESTS_ENABLED */
