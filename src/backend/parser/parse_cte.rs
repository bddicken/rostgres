/*-------------------------------------------------------------------------
 *
 * parse_cte.rs
 *	  handle CTEs (common table expressions) in parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_cte.rs
 *
 * Ported from parse_cte.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(transformWithClause(_, _));
pg_check_decl!(analyzeCTETargetList(_, _, _));

/* Enumeration of contexts in which a self-reference is disallowed */
type RecursionContext = c_uint;
const RECURSION_OK: RecursionContext = 0;
const RECURSION_NONRECURSIVETERM: RecursionContext = 1; /* inside the left-hand term */
const RECURSION_SUBLINK: RecursionContext = 2; /* inside a sublink */
const RECURSION_OUTERJOIN: RecursionContext = 3; /* inside nullable side of an outer join */
const RECURSION_INTERSECT: RecursionContext = 4; /* underneath INTERSECT (ALL) */
const RECURSION_EXCEPT: RecursionContext = 5; /* underneath EXCEPT (ALL) */

/* Associated error messages --- each must have one %s for CTE name */
static recursion_errormsgs: [Option<&CStr>; 6] = [
    /* RECURSION_OK */
    None,
    /* RECURSION_NONRECURSIVETERM */
    Some(
        c"recursive reference to query \"%s\" must not appear within its non-recursive term", /* gettext_noop */
    ),
    /* RECURSION_SUBLINK */
    Some(c"recursive reference to query \"%s\" must not appear within a subquery"), /* gettext_noop */
    /* RECURSION_OUTERJOIN */
    Some(c"recursive reference to query \"%s\" must not appear within an outer join"), /* gettext_noop */
    /* RECURSION_INTERSECT */
    Some(c"recursive reference to query \"%s\" must not appear within INTERSECT"), /* gettext_noop */
    /* RECURSION_EXCEPT */
    Some(c"recursive reference to query \"%s\" must not appear within EXCEPT"), /* gettext_noop */
];

/*
 * For WITH RECURSIVE, we have to find an ordering of the clause members
 * with no forward references, and determine which members are recursive
 * (i.e., self-referential).  It is convenient to do this with an array
 * of CteItems instead of a list of CommonTableExprs.
 */
#[repr(C)]
#[derive(Clone, Copy)] /* the C copies it by struct assignment */
struct CteItem {
    cte: *mut CommonTableExpr,  /* One CTE to examine */
    id: c_int,                  /* Its ID number for dependencies */
    depends_on: *mut Bitmapset, /* CTEs depended on (not including self) */
}

/* CteState is what we need to pass around in the tree walkers */
#[repr(C)]
struct CteState {
    /* global state: */
    pstate: *mut ParseState, /* global parse state */
    items: *mut CteItem,     /* array of CTEs and extra data */
    numitems: c_int,         /* number of CTEs */
    /* working state during a tree walk: */
    curitem: c_int,        /* index of item currently being examined */
    innerwiths: *mut List, /* list of lists of CommonTableExpr */
    /* working state for checkWellFormedRecursion walk only: */
    selfrefcount: c_int,       /* number of self-references detected */
    context: RecursionContext, /* context to allow or disallow self-ref */
}

/* The C's layouts (sizeof/offsetof compiled against the oracle's headers) */
const _: () = assert!(size_of::<RecursionContext>() == 4);
const _: () = assert!(size_of::<CteItem>() == 24);
const _: () = assert!(offset_of!(CteItem, cte) == 0);
const _: () = assert!(offset_of!(CteItem, id) == 8);
const _: () = assert!(offset_of!(CteItem, depends_on) == 16);
const _: () = assert!(size_of::<CteState>() == 40);
const _: () = assert!(offset_of!(CteState, pstate) == 0);
const _: () = assert!(offset_of!(CteState, items) == 8);
const _: () = assert!(offset_of!(CteState, numitems) == 16);
const _: () = assert!(offset_of!(CteState, curitem) == 20);
const _: () = assert!(offset_of!(CteState, innerwiths) == 24);
const _: () = assert!(offset_of!(CteState, selfrefcount) == 32);
const _: () = assert!(offset_of!(CteState, context) == 36);

/*
 * transformWithClause -
 *	  Transform the list of WITH clause "common table expressions" into
 *	  Query nodes.
 *
 * The result is the list of transformed CTEs to be put into the output
 * Query.  (This is in fact the same as the ending value of p_ctenamespace,
 * but it seems cleaner to not expose that in the function's API.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformWithClause(
    pstate: *mut ParseState,
    withClause: *mut WithClause,
) -> *mut List {
    pg_func!(transformWithClause);
    let mut lc: *mut ListCell;

    /* Only one WITH clause per query level */
    Assert!((*pstate).p_ctenamespace.is_null());
    Assert!((*pstate).p_future_ctes.is_null());

    /*
     * For either type of WITH, there must not be duplicate CTE names in the
     * list.  Check this right away so we needn't worry later.
     *
     * Also, tentatively mark each CTE as non-recursive, and initialize its
     * reference count to zero, and set pstate->p_hasModifyingCTE if needed.
     */
    foreach!(lc, (*withClause).ctes, {
        let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;
        let mut rest: *mut ListCell;

        for_each_cell!(rest, (*withClause).ctes, lnext((*withClause).ctes, lc), {
            let cte2: *mut CommonTableExpr = *lfirst(rest) as *mut CommonTableExpr;

            if strcmp((*cte).ctename, (*cte2).ctename) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_ALIAS),
                    errmsg!(
                        "WITH query name \"%s\" specified more than once",
                        (*cte2).ctename
                    ),
                    parser_errposition(pstate, (*cte2).location)
                );
            }
        });

        (*cte).cterecursive = false;
        (*cte).cterefcount = 0;

        if !IsA((*cte).ctequery, T_SelectStmt) {
            /* must be a data-modifying statement */
            Assert!(
                IsA((*cte).ctequery, T_InsertStmt)
                    || IsA((*cte).ctequery, T_UpdateStmt)
                    || IsA((*cte).ctequery, T_DeleteStmt)
                    || IsA((*cte).ctequery, T_MergeStmt)
            );

            (*pstate).p_hasModifyingCTE = true;
        }
    });

    if (*withClause).recursive {
        /*
         * For WITH RECURSIVE, we rearrange the list elements if needed to
         * eliminate forward references.  First, build a work array and set up
         * the data structure needed by the tree walkers.
         */
        /* uninitialized in the C */
        let mut cstate: CteState = core::mem::zeroed();
        let mut i: c_int;

        cstate.pstate = pstate;
        cstate.numitems = list_length((*withClause).ctes);
        cstate.items =
            palloc0((cstate.numitems as Size).wrapping_mul(size_of::<CteItem>())) as *mut CteItem;
        i = 0;
        foreach!(lc, (*withClause).ctes, {
            (*cstate.items.offset(i as isize)).cte = *lfirst(lc) as *mut CommonTableExpr;
            (*cstate.items.offset(i as isize)).id = i;
            i += 1;
        });

        /*
         * Find all the dependencies and sort the CteItems into a safe
         * processing order.  Also, mark CTEs that contain self-references.
         */
        makeDependencyGraph(&raw mut cstate);

        /*
         * Check that recursive queries are well-formed.
         */
        checkWellFormedRecursion(&raw mut cstate);

        /*
         * Set up the ctenamespace for parse analysis.  Per spec, all the WITH
         * items are visible to all others, so stuff them all in before parse
         * analysis.  We build the list in safe processing order so that the
         * planner can process the queries in sequence.
         */
        i = 0;
        while i < cstate.numitems {
            let cte: *mut CommonTableExpr = (*cstate.items.offset(i as isize)).cte;

            (*pstate).p_ctenamespace = lappend((*pstate).p_ctenamespace, cte as *mut c_void);
            i += 1;
        }

        /*
         * Do parse analysis in the order determined by the topological sort.
         */
        i = 0;
        while i < cstate.numitems {
            let cte: *mut CommonTableExpr = (*cstate.items.offset(i as isize)).cte;

            analyzeCTE(pstate, cte);
            i += 1;
        }
    } else {
        /*
         * For non-recursive WITH, just analyze each CTE in sequence and then
         * add it to the ctenamespace.  This corresponds to the spec's
         * definition of the scope of each WITH name.  However, to allow error
         * reports to be aware of the possibility of an erroneous reference,
         * we maintain a list in p_future_ctes of the not-yet-visible CTEs.
         */
        (*pstate).p_future_ctes = list_copy((*withClause).ctes);

        foreach!(lc, (*withClause).ctes, {
            let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

            analyzeCTE(pstate, cte);
            (*pstate).p_ctenamespace = lappend((*pstate).p_ctenamespace, cte as *mut c_void);
            (*pstate).p_future_ctes = list_delete_first((*pstate).p_future_ctes);
        });
    }

    (*pstate).p_ctenamespace
}

/*
 * Perform the actual parse analysis transformation of one CTE.  All
 * CTEs it depends on have already been loaded into pstate->p_ctenamespace,
 * and have been marked with the correct output column names/types.
 */
unsafe fn analyzeCTE(pstate: *mut ParseState, cte: *mut CommonTableExpr) {
    pg_func!(analyzeCTE);
    let query: *mut Query;
    let search_clause: *mut CTESearchClause = (*cte).search_clause;
    let cycle_clause: *mut CTECycleClause = (*cte).cycle_clause;

    /* Analysis not done already */
    Assert!(!IsA((*cte).ctequery, T_Query));

    /*
     * Before analyzing the CTE's query, we'd better identify the data type of
     * the cycle mark column if any, since the query could refer to that.
     * Other validity checks on the cycle clause will be done afterwards.
     */
    if !cycle_clause.is_null() {
        let typentry: *mut TypeCacheEntry;
        let op: Oid;

        (*cycle_clause).cycle_mark_value = transformExpr(
            pstate,
            (*cycle_clause).cycle_mark_value,
            EXPR_KIND_CYCLE_MARK,
        );
        (*cycle_clause).cycle_mark_default = transformExpr(
            pstate,
            (*cycle_clause).cycle_mark_default,
            EXPR_KIND_CYCLE_MARK,
        );

        (*cycle_clause).cycle_mark_type = select_common_type(
            pstate,
            list_make2(
                (*cycle_clause).cycle_mark_value,
                (*cycle_clause).cycle_mark_default,
            ),
            c"CYCLE".as_ptr(),
            null_mut(),
        );
        (*cycle_clause).cycle_mark_value = coerce_to_common_type(
            pstate,
            (*cycle_clause).cycle_mark_value,
            (*cycle_clause).cycle_mark_type,
            c"CYCLE/SET/TO".as_ptr(),
        );
        (*cycle_clause).cycle_mark_default = coerce_to_common_type(
            pstate,
            (*cycle_clause).cycle_mark_default,
            (*cycle_clause).cycle_mark_type,
            c"CYCLE/SET/DEFAULT".as_ptr(),
        );

        (*cycle_clause).cycle_mark_typmod = select_common_typmod(
            pstate,
            list_make2(
                (*cycle_clause).cycle_mark_value,
                (*cycle_clause).cycle_mark_default,
            ),
            (*cycle_clause).cycle_mark_type,
        );

        (*cycle_clause).cycle_mark_collation = select_common_collation(
            pstate,
            list_make2(
                (*cycle_clause).cycle_mark_value,
                (*cycle_clause).cycle_mark_default,
            ),
            true,
        );

        /* Might as well look up the relevant <> operator while we are at it */
        typentry = lookup_type_cache((*cycle_clause).cycle_mark_type, TYPECACHE_EQ_OPR);
        if !OidIsValid((*typentry).eq_opr) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be((*cycle_clause).cycle_mark_type)
                )
            );
        }
        op = get_negator((*typentry).eq_opr);
        if !OidIsValid(op) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an inequality operator for type %s",
                    format_type_be((*cycle_clause).cycle_mark_type)
                )
            );
        }

        (*cycle_clause).cycle_mark_neop = op;
    }

    /* Now we can get on with analyzing the CTE's query */
    query = parse_sub_analyze((*cte).ctequery, pstate, cte, false, true);
    (*cte).ctequery = query as *mut Node;

    /*
     * Check that we got something reasonable.  These first two cases should
     * be prevented by the grammar.
     */
    if !IsA(query, T_Query) {
        elog!(ERROR, "unexpected non-Query statement in WITH");
    }
    if !(*query).utilityStmt.is_null() {
        elog!(ERROR, "unexpected utility statement in WITH");
    }

    /*
     * We disallow data-modifying WITH except at the top level of a query,
     * because it's not clear when such a modification should be executed.
     */
    if (*query).commandType != CMD_SELECT && !(*pstate).parentParseState.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("WITH clause containing a data-modifying statement must be at the top level"),
            parser_errposition(pstate, (*cte).location)
        );
    }

    /*
     * CTE queries are always marked not canSetTag.  (Currently this only
     * matters for data-modifying statements, for which the flag will be
     * propagated to the ModifyTable plan node.)
     */
    (*query).canSetTag = false;

    if !(*cte).cterecursive {
        /* Compute the output column names/types if not done yet */
        analyzeCTETargetList(pstate, cte, GetCTETargetList(cte));
    } else {
        /*
         * Verify that the previously determined output column types and
         * collations match what the query really produced.  We have to check
         * this because the recursive term could have overridden the
         * non-recursive term, and we don't have any easy way to fix that.
         */
        let mut lctlist: *mut ListCell;
        let mut lctyp: *mut ListCell;
        let mut lctypmod: *mut ListCell;
        let mut lccoll: *mut ListCell;
        let mut varattno: c_int;

        lctyp = list_head((*cte).ctecoltypes);
        lctypmod = list_head((*cte).ctecoltypmods);
        lccoll = list_head((*cte).ctecolcollations);
        varattno = 0;
        foreach!(lctlist, GetCTETargetList(cte), {
            let te: *mut TargetEntry = *lfirst(lctlist) as *mut TargetEntry;
            let texpr: *mut Node;

            if (*te).resjunk {
                continue;
            }
            varattno += 1;
            Assert!(varattno == (*te).resno as c_int);
            if lctyp.is_null() || lctypmod.is_null() || lccoll.is_null() {
                /* shouldn't happen */
                elog!(ERROR, "wrong number of output columns in WITH");
            }
            texpr = (*te).expr as *mut Node;
            if exprType(texpr) != lfirst_oid(lctyp) || exprTypmod(texpr) != *lfirst_int(lctypmod) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "recursive query \"%s\" column %d has type %s in non-recursive term but type %s overall",
                        (*cte).ctename,
                        varattno,
                        format_type_with_typemod(lfirst_oid(lctyp), *lfirst_int(lctypmod)),
                        format_type_with_typemod(exprType(texpr), exprTypmod(texpr))
                    ),
                    errhint!("Cast the output of the non-recursive term to the correct type."),
                    parser_errposition(pstate, exprLocation(texpr))
                );
            }
            if exprCollation(texpr) != lfirst_oid(lccoll) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_COLLATION_MISMATCH),
                    errmsg!(
                        "recursive query \"%s\" column %d has collation \"%s\" in non-recursive term but collation \"%s\" overall",
                        (*cte).ctename,
                        varattno,
                        get_collation_name(lfirst_oid(lccoll)),
                        get_collation_name(exprCollation(texpr))
                    ),
                    errhint!(
                        "Use the COLLATE clause to set the collation of the non-recursive term."
                    ),
                    parser_errposition(pstate, exprLocation(texpr))
                );
            }
            lctyp = lnext((*cte).ctecoltypes, lctyp);
            lctypmod = lnext((*cte).ctecoltypmods, lctypmod);
            lccoll = lnext((*cte).ctecolcollations, lccoll);
        });
        if !lctyp.is_null() || !lctypmod.is_null() || !lccoll.is_null() {
            /* shouldn't happen */
            elog!(ERROR, "wrong number of output columns in WITH");
        }
    }

    /*
     * Now make validity checks on the SEARCH and CYCLE clauses, if present.
     */
    if !search_clause.is_null() || !cycle_clause.is_null() {
        let ctequery: *mut Query;
        let sos: *mut SetOperationStmt;

        if !(*cte).cterecursive {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("WITH query is not recursive"),
                parser_errposition(pstate, (*cte).location)
            );
        }

        /*
         * SQL requires a WITH list element (CTE) to be "expandable" in order
         * to allow a search or cycle clause.  That is a stronger requirement
         * than just being recursive.  It basically means the query expression
         * looks like
         *
         * non-recursive query UNION [ALL] recursive query
         *
         * and that the recursive query is not itself a set operation.
         *
         * As of this writing, most of these criteria are already satisfied by
         * all recursive CTEs allowed by PostgreSQL.  In the future, if
         * further variants recursive CTEs are accepted, there might be
         * further checks required here to determine what is "expandable".
         */

        ctequery = castNode::<Query, _>(T_Query, (*cte).ctequery);
        Assert!(!(*ctequery).setOperations.is_null());
        sos = castNode::<SetOperationStmt, _>(T_SetOperationStmt, (*ctequery).setOperations);

        /*
         * This left side check is not required for expandability, but
         * rewriteSearchAndCycle() doesn't currently have support for it, so
         * we catch it here.
         */
        if !IsA((*sos).larg, T_RangeTblRef) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "with a SEARCH or CYCLE clause, the left side of the UNION must be a SELECT"
                )
            );
        }

        if !IsA((*sos).rarg, T_RangeTblRef) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "with a SEARCH or CYCLE clause, the right side of the UNION must be a SELECT"
                )
            );
        }
    }

    if !search_clause.is_null() {
        let mut lc: *mut ListCell;
        let mut seen: *mut List = NIL;

        foreach!(lc, (*search_clause).search_col_list, {
            let colname: *mut String = lfirst_node::<String>(T_String, lc);

            if !list_member((*cte).ctecolnames, colname as *const c_void) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "search column \"%s\" not in WITH query column list",
                        strVal(colname)
                    ),
                    parser_errposition(pstate, (*search_clause).location)
                );
            }

            if list_member(seen, colname as *const c_void) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_COLUMN),
                    errmsg!(
                        "search column \"%s\" specified more than once",
                        strVal(colname)
                    ),
                    parser_errposition(pstate, (*search_clause).location)
                );
            }
            seen = lappend(seen, colname as *mut c_void);
        });

        if list_member(
            (*cte).ctecolnames,
            makeString((*search_clause).search_seq_column) as *const c_void,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "search sequence column name \"%s\" already used in WITH query column list",
                    (*search_clause).search_seq_column
                ),
                parser_errposition(pstate, (*search_clause).location)
            );
        }
    }

    if !cycle_clause.is_null() {
        let mut lc: *mut ListCell;
        let mut seen: *mut List = NIL;

        foreach!(lc, (*cycle_clause).cycle_col_list, {
            let colname: *mut String = lfirst_node::<String>(T_String, lc);

            if !list_member((*cte).ctecolnames, colname as *const c_void) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "cycle column \"%s\" not in WITH query column list",
                        strVal(colname)
                    ),
                    parser_errposition(pstate, (*cycle_clause).location)
                );
            }

            if list_member(seen, colname as *const c_void) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_COLUMN),
                    errmsg!(
                        "cycle column \"%s\" specified more than once",
                        strVal(colname)
                    ),
                    parser_errposition(pstate, (*cycle_clause).location)
                );
            }
            seen = lappend(seen, colname as *mut c_void);
        });

        if list_member(
            (*cte).ctecolnames,
            makeString((*cycle_clause).cycle_mark_column) as *const c_void,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "cycle mark column name \"%s\" already used in WITH query column list",
                    (*cycle_clause).cycle_mark_column
                ),
                parser_errposition(pstate, (*cycle_clause).location)
            );
        }

        if list_member(
            (*cte).ctecolnames,
            makeString((*cycle_clause).cycle_path_column) as *const c_void,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "cycle path column name \"%s\" already used in WITH query column list",
                    (*cycle_clause).cycle_path_column
                ),
                parser_errposition(pstate, (*cycle_clause).location)
            );
        }

        if strcmp(
            (*cycle_clause).cycle_mark_column,
            (*cycle_clause).cycle_path_column,
        ) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("cycle mark column name and cycle path column name are the same"),
                parser_errposition(pstate, (*cycle_clause).location)
            );
        }
    }

    if !search_clause.is_null() && !cycle_clause.is_null() {
        if strcmp(
            (*search_clause).search_seq_column,
            (*cycle_clause).cycle_mark_column,
        ) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("search sequence column name and cycle mark column name are the same"),
                parser_errposition(pstate, (*search_clause).location)
            );
        }

        if strcmp(
            (*search_clause).search_seq_column,
            (*cycle_clause).cycle_path_column,
        ) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("search sequence column name and cycle path column name are the same"),
                parser_errposition(pstate, (*search_clause).location)
            );
        }
    }
}

/*
 * Compute derived fields of a CTE, given the transformed output targetlist
 *
 * For a nonrecursive CTE, this is called after transforming the CTE's query.
 * For a recursive CTE, we call it after transforming the non-recursive term,
 * and pass the targetlist emitted by the non-recursive term only.
 *
 * Note: in the recursive case, the passed pstate is actually the one being
 * used to analyze the CTE's query, so it is one level lower down than in
 * the nonrecursive case.  This doesn't matter since we only use it for
 * error message context anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn analyzeCTETargetList(
    pstate: *mut ParseState,
    cte: *mut CommonTableExpr,
    tlist: *mut List,
) {
    pg_func!(analyzeCTETargetList);
    let numaliases: c_int;
    let mut varattno: c_int;
    let mut tlistitem: *mut ListCell;

    /* Not done already ... */
    Assert!((*cte).ctecolnames.is_null());

    /*
     * We need to determine column names, types, and collations.  The alias
     * column names override anything coming from the query itself.  (Note:
     * the SQL spec says that the alias list must be empty or exactly as long
     * as the output column set; but we allow it to be shorter for consistency
     * with Alias handling.)
     */
    (*cte).ctecolnames = copyObject((*cte).aliascolnames);
    /* cte->ctecoltypes = cte->ctecoltypmods = cte->ctecolcollations = NIL; */
    (*cte).ctecolcollations = NIL;
    (*cte).ctecoltypmods = (*cte).ctecolcollations;
    (*cte).ctecoltypes = (*cte).ctecoltypmods;
    numaliases = list_length((*cte).aliascolnames);
    varattno = 0;
    foreach!(tlistitem, tlist, {
        let te: *mut TargetEntry = *lfirst(tlistitem) as *mut TargetEntry;
        let mut coltype: Oid;
        let mut coltypmod: int32;
        let mut colcoll: Oid;

        if (*te).resjunk {
            continue;
        }
        varattno += 1;
        Assert!(varattno == (*te).resno as c_int);
        if varattno > numaliases {
            let attrname: *mut c_char;

            attrname = pstrdup((*te).resname);
            (*cte).ctecolnames = lappend((*cte).ctecolnames, makeString(attrname) as *mut c_void);
        }
        coltype = exprType((*te).expr as *mut Node);
        coltypmod = exprTypmod((*te).expr as *mut Node);
        colcoll = exprCollation((*te).expr as *mut Node);

        /*
         * If the CTE is recursive, force the exposed column type of any
         * "unknown" column to "text".  We must deal with this here because
         * we're called on the non-recursive term before there's been any
         * attempt to force unknown output columns to some other type.  We
         * have to resolve unknowns before looking at the recursive term.
         *
         * The column might contain 'foo' COLLATE "bar", so don't override
         * collation if it's already set.
         */
        if (*cte).cterecursive && coltype == UNKNOWNOID as Oid {
            coltype = TEXTOID as Oid;
            coltypmod = -1; /* should be -1 already, but be sure */
            if !OidIsValid(colcoll) {
                colcoll = DEFAULT_COLLATION_OID as Oid;
            }
        }
        (*cte).ctecoltypes = lappend_oid((*cte).ctecoltypes, coltype);
        (*cte).ctecoltypmods = lappend_int((*cte).ctecoltypmods, coltypmod);
        (*cte).ctecolcollations = lappend_oid((*cte).ctecolcollations, colcoll);
    });
    if varattno < numaliases {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "WITH query \"%s\" has %d columns available but %d columns specified",
                (*cte).ctename,
                varattno,
                numaliases
            ),
            parser_errposition(pstate, (*cte).location)
        );
    }
}

/*
 * Identify the cross-references of a list of WITH RECURSIVE items,
 * and sort into an order that has no forward references.
 */
unsafe fn makeDependencyGraph(cstate: *mut CteState) {
    let mut i: c_int;

    i = 0;
    while i < (*cstate).numitems {
        let cte: *mut CommonTableExpr = (*(*cstate).items.offset(i as isize)).cte;

        (*cstate).curitem = i;
        (*cstate).innerwiths = NIL;
        makeDependencyGraphWalker((*cte).ctequery, cstate);
        Assert!((*cstate).innerwiths.is_null());
        i += 1;
    }

    TopologicalSort((*cstate).pstate, (*cstate).items, (*cstate).numitems);
}

/*
 * Tree walker function to detect cross-references and self-references of the
 * CTEs in a WITH RECURSIVE list.
 */
/* extern "C": raw_expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn makeDependencyGraphWalker(node: *mut Node, cstate: *mut CteState) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_RangeVar) {
        let rv: *mut RangeVar = node as *mut RangeVar;

        /* If unqualified name, might be a CTE reference */
        if (*rv).schemaname.is_null() {
            let mut lc: *mut ListCell;
            let mut i: c_int;

            /* ... but first see if it's captured by an inner WITH */
            foreach!(lc, (*cstate).innerwiths, {
                let withlist: *mut List = *lfirst(lc) as *mut List;
                let mut lc2: *mut ListCell;

                foreach!(lc2, withlist, {
                    let cte: *mut CommonTableExpr = *lfirst(lc2) as *mut CommonTableExpr;

                    if strcmp((*rv).relname, (*cte).ctename) == 0 {
                        return false; /* yes, so bail out */
                    }
                });
            });

            /* No, could be a reference to the query level we are working on */
            i = 0;
            while i < (*cstate).numitems {
                let cte: *mut CommonTableExpr = (*(*cstate).items.offset(i as isize)).cte;

                if strcmp((*rv).relname, (*cte).ctename) == 0 {
                    let myindex: c_int = (*cstate).curitem;

                    if i != myindex {
                        /* Add cross-item dependency */
                        (*(*cstate).items.offset(myindex as isize)).depends_on = bms_add_member(
                            (*(*cstate).items.offset(myindex as isize)).depends_on,
                            (*(*cstate).items.offset(i as isize)).id,
                        );
                    } else {
                        /* Found out this one is self-referential */
                        (*cte).cterecursive = true;
                    }
                    break;
                }
                i += 1;
            }
        }
        return false;
    }
    if IsA(node, T_SelectStmt) {
        let stmt: *mut SelectStmt = node as *mut SelectStmt;

        if !(*stmt).withClause.is_null() {
            /* Examine the WITH clause and the SelectStmt */
            WalkInnerWith(node, (*stmt).withClause, cstate);
            /* We're done examining the SelectStmt */
            return false;
        }
        /* if no WITH clause, just fall through for normal processing */
    } else if IsA(node, T_InsertStmt) {
        let stmt: *mut InsertStmt = node as *mut InsertStmt;

        if !(*stmt).withClause.is_null() {
            /* Examine the WITH clause and the InsertStmt */
            WalkInnerWith(node, (*stmt).withClause, cstate);
            /* We're done examining the InsertStmt */
            return false;
        }
        /* if no WITH clause, just fall through for normal processing */
    } else if IsA(node, T_DeleteStmt) {
        let stmt: *mut DeleteStmt = node as *mut DeleteStmt;

        if !(*stmt).withClause.is_null() {
            /* Examine the WITH clause and the DeleteStmt */
            WalkInnerWith(node, (*stmt).withClause, cstate);
            /* We're done examining the DeleteStmt */
            return false;
        }
        /* if no WITH clause, just fall through for normal processing */
    } else if IsA(node, T_UpdateStmt) {
        let stmt: *mut UpdateStmt = node as *mut UpdateStmt;

        if !(*stmt).withClause.is_null() {
            /* Examine the WITH clause and the UpdateStmt */
            WalkInnerWith(node, (*stmt).withClause, cstate);
            /* We're done examining the UpdateStmt */
            return false;
        }
        /* if no WITH clause, just fall through for normal processing */
    } else if IsA(node, T_MergeStmt) {
        let stmt: *mut MergeStmt = node as *mut MergeStmt;

        if !(*stmt).withClause.is_null() {
            /* Examine the WITH clause and the MergeStmt */
            WalkInnerWith(node, (*stmt).withClause, cstate);
            /* We're done examining the MergeStmt */
            return false;
        }
        /* if no WITH clause, just fall through for normal processing */
    } else if IsA(node, T_WithClause) {
        /*
         * Prevent raw_expression_tree_walker from recursing directly into a
         * WITH clause.  We need that to happen only under the control of the
         * code above.
         */
        return false;
    }
    raw_expression_tree_walker(node, makeDependencyGraphWalker, cstate)
}

/*
 * makeDependencyGraphWalker's recursion into a statement having a WITH clause.
 *
 * This subroutine is concerned with updating the innerwiths list correctly
 * based on the visibility rules for CTE names.
 */
unsafe fn WalkInnerWith(stmt: *mut Node, withClause: *mut WithClause, cstate: *mut CteState) {
    let mut lc: *mut ListCell;

    if (*withClause).recursive {
        /*
         * In the RECURSIVE case, all query names of the WITH are visible to
         * all WITH items as well as the main query.  So push them all on,
         * process, pop them all off.
         */
        (*cstate).innerwiths = lcons((*withClause).ctes as *mut c_void, (*cstate).innerwiths);
        foreach!(lc, (*withClause).ctes, {
            let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

            let _ = makeDependencyGraphWalker((*cte).ctequery, cstate);
        });
        let _ = raw_expression_tree_walker(stmt, makeDependencyGraphWalker, cstate);
        (*cstate).innerwiths = list_delete_first((*cstate).innerwiths);
    } else {
        /*
         * In the non-RECURSIVE case, query names are visible to the WITH
         * items after them and to the main query.
         */
        (*cstate).innerwiths = lcons(NIL as *mut c_void, (*cstate).innerwiths);
        foreach!(lc, (*withClause).ctes, {
            let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;
            let cell1: *mut ListCell;

            let _ = makeDependencyGraphWalker((*cte).ctequery, cstate);
            /* note that recursion could mutate innerwiths list */
            cell1 = list_head((*cstate).innerwiths);
            *lfirst(cell1) =
                lappend(*lfirst(cell1) as *mut List, cte as *mut c_void) as *mut c_void;
        });
        let _ = raw_expression_tree_walker(stmt, makeDependencyGraphWalker, cstate);
        (*cstate).innerwiths = list_delete_first((*cstate).innerwiths);
    }
}

/*
 * Sort by dependencies, using a standard topological sort operation
 */
unsafe fn TopologicalSort(pstate: *mut ParseState, items: *mut CteItem, numitems: c_int) {
    pg_func!(TopologicalSort);
    let mut i: c_int;
    let mut j: c_int;

    /* for each position in sequence ... */
    i = 0;
    while i < numitems {
        /* ... scan the remaining items to find one that has no dependencies */
        j = i;
        while j < numitems {
            if bms_is_empty((*items.offset(j as isize)).depends_on) {
                break;
            }
            j += 1;
        }

        /* if we didn't find one, the dependency graph has a cycle */
        if j >= numitems {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("mutual recursion between WITH items is not implemented"),
                parser_errposition(pstate, (*(*items.offset(i as isize)).cte).location)
            );
        }

        /*
         * Found one.  Move it to front and remove it from every other item's
         * dependencies.
         */
        if i != j {
            let tmp: CteItem;

            tmp = *items.offset(i as isize);
            *items.offset(i as isize) = *items.offset(j as isize);
            *items.offset(j as isize) = tmp;
        }

        /*
         * Items up through i are known to have no dependencies left, so we
         * can skip them in this loop.
         */
        j = i + 1;
        while j < numitems {
            (*items.offset(j as isize)).depends_on = bms_del_member(
                (*items.offset(j as isize)).depends_on,
                (*items.offset(i as isize)).id,
            );
            j += 1;
        }
        i += 1;
    }
}

/*
 * Check that recursive queries are well-formed.
 */
unsafe fn checkWellFormedRecursion(cstate: *mut CteState) {
    pg_func!(checkWellFormedRecursion);
    let mut i: c_int;

    i = 0;
    while i < (*cstate).numitems {
        let cte: *mut CommonTableExpr = (*(*cstate).items.offset(i as isize)).cte;
        let stmt: *mut SelectStmt = (*cte).ctequery as *mut SelectStmt;

        Assert!(!IsA(stmt, T_Query)); /* not analyzed yet */

        /* Ignore items that weren't found to be recursive */
        if !(*cte).cterecursive {
            i += 1;
            continue;
        }

        /* Must be a SELECT statement */
        if !IsA(stmt, T_SelectStmt) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_RECURSION),
                errmsg!(
                    "recursive query \"%s\" must not contain data-modifying statements",
                    (*cte).ctename
                ),
                parser_errposition((*cstate).pstate, (*cte).location)
            );
        }

        /* Must have top-level UNION */
        if (*stmt).op != SETOP_UNION {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_RECURSION),
                errmsg!(
                    "recursive query \"%s\" does not have the form non-recursive-term UNION [ALL] recursive-term",
                    (*cte).ctename
                ),
                parser_errposition((*cstate).pstate, (*cte).location)
            );
        }

        /*
         * Really, we should insist that there not be a top-level WITH, since
         * syntactically that would enclose the UNION.  However, we've not
         * done so in the past and it's probably too late to change.  Settle
         * for insisting that WITH not contain a self-reference.  Test this
         * before examining the UNION arms, to avoid issuing confusing errors
         * in such cases.
         */
        if !(*stmt).withClause.is_null() {
            (*cstate).curitem = i;
            (*cstate).innerwiths = NIL;
            (*cstate).selfrefcount = 0;
            (*cstate).context = RECURSION_SUBLINK;
            checkWellFormedRecursionWalker((*(*stmt).withClause).ctes as *mut Node, cstate);
            Assert!((*cstate).innerwiths.is_null());
        }

        /*
         * Disallow ORDER BY and similar decoration atop the UNION. These
         * don't make sense because it's impossible to figure out what they
         * mean when we have only part of the recursive query's results. (If
         * we did allow them, we'd have to check for recursive references
         * inside these subtrees.  As for WITH, we have to do this before
         * examining the UNION arms, to avoid issuing confusing errors if
         * there is a recursive reference here.)
         */
        if !(*stmt).sortClause.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("ORDER BY in a recursive query is not implemented"),
                parser_errposition(
                    (*cstate).pstate,
                    exprLocation((*stmt).sortClause as *mut Node)
                )
            );
        }
        if !(*stmt).limitOffset.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("OFFSET in a recursive query is not implemented"),
                parser_errposition((*cstate).pstate, exprLocation((*stmt).limitOffset))
            );
        }
        if !(*stmt).limitCount.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("LIMIT in a recursive query is not implemented"),
                parser_errposition((*cstate).pstate, exprLocation((*stmt).limitCount))
            );
        }
        if !(*stmt).lockingClause.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("FOR UPDATE/SHARE in a recursive query is not implemented"),
                parser_errposition(
                    (*cstate).pstate,
                    exprLocation((*stmt).lockingClause as *mut Node)
                )
            );
        }

        /*
         * Now we can get on with checking the UNION operands themselves.
         *
         * The left-hand operand mustn't contain a self-reference at all.
         */
        (*cstate).curitem = i;
        (*cstate).innerwiths = NIL;
        (*cstate).selfrefcount = 0;
        (*cstate).context = RECURSION_NONRECURSIVETERM;
        checkWellFormedRecursionWalker((*stmt).larg as *mut Node, cstate);
        Assert!((*cstate).innerwiths.is_null());

        /* Right-hand operand should contain one reference in a valid place */
        (*cstate).curitem = i;
        (*cstate).innerwiths = NIL;
        (*cstate).selfrefcount = 0;
        (*cstate).context = RECURSION_OK;
        checkWellFormedRecursionWalker((*stmt).rarg as *mut Node, cstate);
        Assert!((*cstate).innerwiths.is_null());
        if (*cstate).selfrefcount != 1 {
            /* shouldn't happen */
            elog!(ERROR, "missing recursive reference");
        }
        i += 1;
    }
}

/*
 * Tree walker function to detect invalid self-references in a recursive query.
 */
/* extern "C": raw_expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn checkWellFormedRecursionWalker(
    node: *mut Node,
    cstate: *mut CteState,
) -> bool {
    pg_func!(checkWellFormedRecursionWalker);
    let save_context: RecursionContext = (*cstate).context;

    if node.is_null() {
        return false;
    }
    if IsA(node, T_RangeVar) {
        let rv: *mut RangeVar = node as *mut RangeVar;

        /* If unqualified name, might be a CTE reference */
        if (*rv).schemaname.is_null() {
            let mut lc: *mut ListCell;
            let mycte: *mut CommonTableExpr;

            /* ... but first see if it's captured by an inner WITH */
            foreach!(lc, (*cstate).innerwiths, {
                let withlist: *mut List = *lfirst(lc) as *mut List;
                let mut lc2: *mut ListCell;

                foreach!(lc2, withlist, {
                    let cte: *mut CommonTableExpr = *lfirst(lc2) as *mut CommonTableExpr;

                    if strcmp((*rv).relname, (*cte).ctename) == 0 {
                        return false; /* yes, so bail out */
                    }
                });
            });

            /* No, could be a reference to the query level we are working on */
            mycte = (*(*cstate).items.offset((*cstate).curitem as isize)).cte;
            if strcmp((*rv).relname, (*mycte).ctename) == 0 {
                /* Found a recursive reference to the active query */
                if (*cstate).context != RECURSION_OK {
                    /*
                     * The format comes from the table, so errmsg() is called
                     * directly: errmsg! takes only a literal.  Every entry
                     * but RECURSION_OK's (excluded here) has one %s,
                     * matching the CTE name.
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_RECURSION),
                        errmsg(
                            match recursion_errormsgs[(*cstate).context as usize] {
                                Some(m) => m.as_ptr(),
                                None => core::ptr::null(),
                            },
                            (*mycte).ctename
                        ),
                        parser_errposition((*cstate).pstate, (*rv).location)
                    );
                }
                /* Count references */
                (*cstate).selfrefcount += 1;
                if (*cstate).selfrefcount > 1 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_RECURSION),
                        errmsg!(
                            "recursive reference to query \"%s\" must not appear more than once",
                            (*mycte).ctename
                        ),
                        parser_errposition((*cstate).pstate, (*rv).location)
                    );
                }
            }
        }
        return false;
    }
    if IsA(node, T_SelectStmt) {
        let stmt: *mut SelectStmt = node as *mut SelectStmt;
        let mut lc: *mut ListCell;

        if !(*stmt).withClause.is_null() {
            if (*(*stmt).withClause).recursive {
                /*
                 * In the RECURSIVE case, all query names of the WITH are
                 * visible to all WITH items as well as the main query. So
                 * push them all on, process, pop them all off.
                 */
                (*cstate).innerwiths = lcons(
                    (*(*stmt).withClause).ctes as *mut c_void,
                    (*cstate).innerwiths,
                );
                foreach!(lc, (*(*stmt).withClause).ctes, {
                    let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

                    let _ = checkWellFormedRecursionWalker((*cte).ctequery, cstate);
                });
                checkWellFormedSelectStmt(stmt, cstate);
                (*cstate).innerwiths = list_delete_first((*cstate).innerwiths);
            } else {
                /*
                 * In the non-RECURSIVE case, query names are visible to the
                 * WITH items after them and to the main query.
                 */
                (*cstate).innerwiths = lcons(NIL as *mut c_void, (*cstate).innerwiths);
                foreach!(lc, (*(*stmt).withClause).ctes, {
                    let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;
                    let cell1: *mut ListCell;

                    let _ = checkWellFormedRecursionWalker((*cte).ctequery, cstate);
                    /* note that recursion could mutate innerwiths list */
                    cell1 = list_head((*cstate).innerwiths);
                    *lfirst(cell1) =
                        lappend(*lfirst(cell1) as *mut List, cte as *mut c_void) as *mut c_void;
                });
                checkWellFormedSelectStmt(stmt, cstate);
                (*cstate).innerwiths = list_delete_first((*cstate).innerwiths);
            }
        } else {
            checkWellFormedSelectStmt(stmt, cstate);
        }
        /* We're done examining the SelectStmt */
        return false;
    }
    if IsA(node, T_WithClause) {
        /*
         * Prevent raw_expression_tree_walker from recursing directly into a
         * WITH clause.  We need that to happen only under the control of the
         * code above.
         */
        return false;
    }
    if IsA(node, T_JoinExpr) {
        let j: *mut JoinExpr = node as *mut JoinExpr;

        match (*j).jointype {
            JOIN_INNER => {
                checkWellFormedRecursionWalker((*j).larg, cstate);
                checkWellFormedRecursionWalker((*j).rarg, cstate);
                checkWellFormedRecursionWalker((*j).quals, cstate);
            }
            JOIN_LEFT => {
                checkWellFormedRecursionWalker((*j).larg, cstate);
                if save_context == RECURSION_OK {
                    (*cstate).context = RECURSION_OUTERJOIN;
                }
                checkWellFormedRecursionWalker((*j).rarg, cstate);
                (*cstate).context = save_context;
                checkWellFormedRecursionWalker((*j).quals, cstate);
            }
            JOIN_FULL => {
                if save_context == RECURSION_OK {
                    (*cstate).context = RECURSION_OUTERJOIN;
                }
                checkWellFormedRecursionWalker((*j).larg, cstate);
                checkWellFormedRecursionWalker((*j).rarg, cstate);
                (*cstate).context = save_context;
                checkWellFormedRecursionWalker((*j).quals, cstate);
            }
            JOIN_RIGHT => {
                if save_context == RECURSION_OK {
                    (*cstate).context = RECURSION_OUTERJOIN;
                }
                checkWellFormedRecursionWalker((*j).larg, cstate);
                (*cstate).context = save_context;
                checkWellFormedRecursionWalker((*j).rarg, cstate);
                checkWellFormedRecursionWalker((*j).quals, cstate);
            }
            _ => {
                elog!(ERROR, "unrecognized join type: %d", (*j).jointype as c_int);
            }
        }
        return false;
    }
    if IsA(node, T_SubLink) {
        let sl: *mut SubLink = node as *mut SubLink;

        /*
         * we intentionally override outer context, since subquery is
         * independent
         */
        (*cstate).context = RECURSION_SUBLINK;
        checkWellFormedRecursionWalker((*sl).subselect, cstate);
        (*cstate).context = save_context;
        checkWellFormedRecursionWalker((*sl).testexpr, cstate);
        return false;
    }
    raw_expression_tree_walker(node, checkWellFormedRecursionWalker, cstate)
}

/*
 * subroutine for checkWellFormedRecursionWalker: process a SelectStmt
 * without worrying about its WITH clause
 */
unsafe fn checkWellFormedSelectStmt(stmt: *mut SelectStmt, cstate: *mut CteState) {
    pg_func!(checkWellFormedSelectStmt);
    let save_context: RecursionContext = (*cstate).context;

    if save_context != RECURSION_OK {
        /* just recurse without changing state */
        raw_expression_tree_walker(stmt as *mut Node, checkWellFormedRecursionWalker, cstate);
    } else {
        match (*stmt).op {
            SETOP_NONE | SETOP_UNION => {
                raw_expression_tree_walker(
                    stmt as *mut Node,
                    checkWellFormedRecursionWalker,
                    cstate,
                );
            }
            SETOP_INTERSECT => {
                if (*stmt).all {
                    (*cstate).context = RECURSION_INTERSECT;
                }
                checkWellFormedRecursionWalker((*stmt).larg as *mut Node, cstate);
                checkWellFormedRecursionWalker((*stmt).rarg as *mut Node, cstate);
                (*cstate).context = save_context;
                checkWellFormedRecursionWalker((*stmt).sortClause as *mut Node, cstate);
                checkWellFormedRecursionWalker((*stmt).limitOffset, cstate);
                checkWellFormedRecursionWalker((*stmt).limitCount, cstate);
                checkWellFormedRecursionWalker((*stmt).lockingClause as *mut Node, cstate);
                /* stmt->withClause is intentionally ignored here */
            }
            SETOP_EXCEPT => {
                if (*stmt).all {
                    (*cstate).context = RECURSION_EXCEPT;
                }
                checkWellFormedRecursionWalker((*stmt).larg as *mut Node, cstate);
                (*cstate).context = RECURSION_EXCEPT;
                checkWellFormedRecursionWalker((*stmt).rarg as *mut Node, cstate);
                (*cstate).context = save_context;
                checkWellFormedRecursionWalker((*stmt).sortClause as *mut Node, cstate);
                checkWellFormedRecursionWalker((*stmt).limitOffset, cstate);
                checkWellFormedRecursionWalker((*stmt).limitCount, cstate);
                checkWellFormedRecursionWalker((*stmt).lockingClause as *mut Node, cstate);
                /* stmt->withClause is intentionally ignored here */
            }
            _ => {
                elog!(ERROR, "unrecognized set op: %d", (*stmt).op as c_int);
            }
        }
    }
}
