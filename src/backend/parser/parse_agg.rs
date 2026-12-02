/*-------------------------------------------------------------------------
 *
 * parse_agg.rs
 *	  handle aggregates and window functions in parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_agg.rs
 *
 * Ported from parse_agg.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(transformAggregateCall(_, _, _, _, _));
pg_check_decl!(transformGroupingFunc(_, _));
pg_check_decl!(transformWindowFuncCall(_, _, _));
pg_check_decl!(parseCheckAggregates(_, _));
pg_check_decl!(expand_grouping_sets(_, _, _));
pg_check_decl!(get_aggregate_argtypes(_, _));
pg_check_decl!(resolve_aggregate_transtype(_, _, _, _));
pg_check_decl!(agg_args_support_sendreceive(_));
pg_check_decl!(build_aggregate_transfn_expr(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(build_aggregate_serialfn_expr(_, _));
pg_check_decl!(build_aggregate_deserialfn_expr(_, _));
pg_check_decl!(build_aggregate_finalfn_expr(_, _, _, _, _, _, _));

#[repr(C)]
struct check_agg_arguments_context {
    pstate: *mut ParseState,
    min_varlevel: c_int,
    min_agglevel: c_int,
    min_ctelevel: c_int,
    min_cte: *mut RangeTblEntry,
    sublevels_up: c_int,
}

#[repr(C)]
struct substitute_grouped_columns_context {
    pstate: *mut ParseState,
    qry: *mut Query,
    hasJoinRTEs: bool,
    groupClauses: *mut List,          /* list of TargetEntry */
    groupClauseCommonVars: *mut List, /* list of Vars */
    groupClauseSubLevels: *mut List,  /* list of lists of TargetEntry */
    gset_common: *mut List,           /* integer list of sortgrouprefs */
    have_non_var_grouping: bool,
    func_grouped_rels: *mut *mut List,
    sublevels_up: c_int,
    in_agg_direct_args: bool,
}

/* Layouts as the C compiler gives them (LP64), checked with sizeof/offsetof */
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<check_agg_arguments_context>() == 40);
    assert!(offset_of!(check_agg_arguments_context, pstate) == 0);
    assert!(offset_of!(check_agg_arguments_context, min_varlevel) == 8);
    assert!(offset_of!(check_agg_arguments_context, min_agglevel) == 12);
    assert!(offset_of!(check_agg_arguments_context, min_ctelevel) == 16);
    assert!(offset_of!(check_agg_arguments_context, min_cte) == 24);
    assert!(offset_of!(check_agg_arguments_context, sublevels_up) == 32);
    assert!(size_of::<substitute_grouped_columns_context>() == 80);
    assert!(offset_of!(substitute_grouped_columns_context, pstate) == 0);
    assert!(offset_of!(substitute_grouped_columns_context, qry) == 8);
    assert!(offset_of!(substitute_grouped_columns_context, hasJoinRTEs) == 16);
    assert!(offset_of!(substitute_grouped_columns_context, groupClauses) == 24);
    assert!(offset_of!(substitute_grouped_columns_context, groupClauseCommonVars) == 32);
    assert!(offset_of!(substitute_grouped_columns_context, groupClauseSubLevels) == 40);
    assert!(offset_of!(substitute_grouped_columns_context, gset_common) == 48);
    assert!(offset_of!(substitute_grouped_columns_context, have_non_var_grouping) == 56);
    assert!(offset_of!(substitute_grouped_columns_context, func_grouped_rels) == 64);
    assert!(offset_of!(substitute_grouped_columns_context, sublevels_up) == 72);
    assert!(offset_of!(substitute_grouped_columns_context, in_agg_direct_args) == 76);
};

/*
 * transformAggregateCall -
 *		Finish initial transformation of an aggregate call
 *
 * parse_func.c has recognized the function as an aggregate, and has set up
 * all the fields of the Aggref except aggargtypes, aggdirectargs, args,
 * aggorder, aggdistinct and agglevelsup.  The passed-in args list has been
 * through standard expression transformation and type coercion to match the
 * agg's declared arg types, while the passed-in aggorder list hasn't been
 * transformed at all.
 *
 * Here we separate the args list into direct and aggregated args, storing the
 * former in agg->aggdirectargs and the latter in agg->args.  The regular
 * args, but not the direct args, are converted into a targetlist by inserting
 * TargetEntry nodes.  We then transform the aggorder and agg_distinct
 * specifications to produce lists of SortGroupClause nodes for agg->aggorder
 * and agg->aggdistinct.  (For a regular aggregate, this might result in
 * adding resjunk expressions to the targetlist; but for ordered-set
 * aggregates the aggorder list will always be one-to-one with the aggregated
 * args.)
 *
 * We must also determine which query level the aggregate actually belongs to,
 * set agglevelsup accordingly, and mark p_hasAggs true in the corresponding
 * pstate level.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformAggregateCall(
    pstate: *mut ParseState,
    agg: *mut Aggref,
    args: *mut List,
    aggorder: *mut List,
    agg_distinct: bool,
) {
    pg_func!(transformAggregateCall);
    let mut argtypes: *mut List = NIL;
    let mut tlist: *mut List = NIL;
    let mut torder: *mut List = NIL;
    let mut tdistinct: *mut List = NIL;
    let mut attno: AttrNumber = 1;
    let save_next_resno: c_int;
    let mut lc: *mut ListCell;

    if AGGKIND_IS_ORDERED_SET((*agg).aggkind) {
        /*
         * For an ordered-set agg, the args list includes direct args and
         * aggregated args; we must split them apart.
         */
        let numDirectArgs: c_int = list_length(args) - list_length(aggorder);
        let aargs: *mut List;
        let mut lc2: *mut ListCell;

        Assert!(numDirectArgs >= 0);

        aargs = list_copy_tail(args, numDirectArgs);
        (*agg).aggdirectargs = list_truncate(args, numDirectArgs);

        /*
         * Build a tlist from the aggregated args, and make a sortlist entry
         * for each one.  Note that the expressions in the SortBy nodes are
         * ignored (they are the raw versions of the transformed args); we are
         * just looking at the sort information in the SortBy nodes.
         */
        forboth!(lc, aargs, lc2, aggorder, {
            let arg: *mut Expr = *lfirst(lc) as *mut Expr;
            let sortby: *mut SortBy = *lfirst(lc2) as *mut SortBy;
            let tle: *mut TargetEntry;

            /* We don't bother to assign column names to the entries */
            /* attno++: the old value is passed */
            let resno: AttrNumber = attno;
            attno += 1;
            tle = makeTargetEntry(arg, resno, null_mut(), false);
            tlist = lappend(tlist, tle as *mut c_void);

            torder = addTargetToSortList(pstate, tle, torder, tlist, sortby);
        });

        /* Never any DISTINCT in an ordered-set agg */
        Assert!(!agg_distinct);
    } else {
        /* Regular aggregate, so it has no direct args */
        (*agg).aggdirectargs = NIL;

        /*
         * Transform the plain list of Exprs into a targetlist.
         */
        foreach!(lc, args, {
            let arg: *mut Expr = *lfirst(lc) as *mut Expr;
            let tle: *mut TargetEntry;

            /* We don't bother to assign column names to the entries */
            /* attno++: the old value is passed */
            let resno: AttrNumber = attno;
            attno += 1;
            tle = makeTargetEntry(arg, resno, null_mut(), false);
            tlist = lappend(tlist, tle as *mut c_void);
        });

        /*
         * If we have an ORDER BY, transform it.  This will add columns to the
         * tlist if they appear in ORDER BY but weren't already in the arg
         * list.  They will be marked resjunk = true so we can tell them apart
         * from regular aggregate arguments later.
         *
         * We need to mess with p_next_resno since it will be used to number
         * any new targetlist entries.
         */
        save_next_resno = (*pstate).p_next_resno;
        (*pstate).p_next_resno = attno as c_int;

        torder = transformSortClause(
            pstate,
            aggorder,
            &raw mut tlist,
            EXPR_KIND_ORDER_BY,
            true, /* force SQL99 rules */
        );

        /*
         * If we have DISTINCT, transform that to produce a distinctList.
         */
        if agg_distinct {
            tdistinct = transformDistinctClause(pstate, &raw mut tlist, torder, true);

            /*
             * Remove this check if executor support for hashed distinct for
             * aggregates is ever added.
             */
            foreach!(lc, tdistinct, {
                let sortcl: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;

                if !OidIsValid((*sortcl).sortop) {
                    let expr: *mut Node = get_sortgroupclause_expr(sortcl, tlist);

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_FUNCTION),
                        errmsg!(
                            "could not identify an ordering operator for type %s",
                            format_type_be(exprType(expr))
                        ),
                        errdetail!("Aggregates with DISTINCT must be able to sort their inputs."),
                        parser_errposition(pstate, exprLocation(expr))
                    );
                }
            });
        }

        (*pstate).p_next_resno = save_next_resno;
    }

    /* Update the Aggref with the transformation results */
    (*agg).args = tlist;
    (*agg).aggorder = torder;
    (*agg).aggdistinct = tdistinct;

    /*
     * Now build the aggargtypes list with the type OIDs of the direct and
     * aggregated args, ignoring any resjunk entries that might have been
     * added by ORDER BY/DISTINCT processing.  We can't do this earlier
     * because said processing can modify some args' data types, in particular
     * by resolving previously-unresolved "unknown" literals.
     */
    foreach!(lc, (*agg).aggdirectargs, {
        let arg: *mut Expr = *lfirst(lc) as *mut Expr;

        argtypes = lappend_oid(argtypes, exprType(arg as *const Node));
    });
    foreach!(lc, tlist, {
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

        if (*tle).resjunk {
            continue; /* ignore junk */
        }
        argtypes = lappend_oid(argtypes, exprType((*tle).expr as *const Node));
    });
    (*agg).aggargtypes = argtypes;

    check_agglevels_and_constraints(pstate, agg as *mut Node);
}

/*
 * transformGroupingFunc
 *		Transform a GROUPING expression
 *
 * GROUPING() behaves very like an aggregate.  Processing of levels and nesting
 * is done as for aggregates.  We set p_hasAggs for these expressions too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformGroupingFunc(
    pstate: *mut ParseState,
    p: *mut GroupingFunc,
) -> *mut Node {
    pg_func!(transformGroupingFunc);
    let mut lc: *mut ListCell;
    let args: *mut List = (*p).args;
    let mut result_list: *mut List = NIL;
    let result: *mut GroupingFunc = makeNode::<GroupingFunc>(T_GroupingFunc);

    if list_length(args) > 31 {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg!("GROUPING must have fewer than 32 arguments"),
            parser_errposition(pstate, (*p).location)
        );
    }

    foreach!(lc, args, {
        let current_result: *mut Node;

        current_result = transformExpr(pstate, *lfirst(lc) as *mut Node, (*pstate).p_expr_kind);

        /* acceptability of expressions is checked later */

        result_list = lappend(result_list, current_result as *mut c_void);
    });

    (*result).args = result_list;
    (*result).location = (*p).location;

    check_agglevels_and_constraints(pstate, result as *mut Node);

    result as *mut Node
}

/*
 * Aggregate functions and grouping operations (which are combined in the spec
 * as <set function specification>) are very similar with regard to level and
 * nesting restrictions (though we allow a lot more things than the spec does).
 * Centralise those restrictions here.
 */
unsafe fn check_agglevels_and_constraints(mut pstate: *mut ParseState, expr: *mut Node) {
    pg_func!(check_agglevels_and_constraints);
    let mut directargs: *mut List = NIL;
    let args: *mut List;
    let mut filter: *mut Expr = null_mut();
    let mut min_varlevel: c_int;
    let location: c_int;
    let p_levelsup: *mut Index;
    let mut err: *const c_char;
    let mut errkind: bool;
    let isAgg: bool = IsA(expr, T_Aggref);

    if isAgg {
        let agg: *mut Aggref = expr as *mut Aggref;

        directargs = (*agg).aggdirectargs;
        args = (*agg).args;
        filter = (*agg).aggfilter;
        location = (*agg).location;
        p_levelsup = &raw mut (*agg).agglevelsup;
    } else {
        let grp: *mut GroupingFunc = expr as *mut GroupingFunc;

        args = (*grp).args;
        location = (*grp).location;
        p_levelsup = &raw mut (*grp).agglevelsup;
    }

    /*
     * Check the arguments to compute the aggregate's level and detect
     * improper nesting.
     */
    min_varlevel = check_agg_arguments(pstate, directargs, args, filter, location);

    *p_levelsup = min_varlevel as Index;

    /* Mark the correct pstate level as having aggregates */
    /* while (min_varlevel-- > 0): min_varlevel is not read after the loop */
    while min_varlevel > 0 {
        min_varlevel -= 1;
        pstate = (*pstate).parentParseState;
    }
    (*pstate).p_hasAggs = true;

    /*
     * Check to see if the aggregate function is in an invalid place within
     * its aggregation query.
     *
     * For brevity we support two schemes for reporting an error here: set
     * "err" to a custom message, or set "errkind" true if the error context
     * is sufficiently identified by what ParseExprKindName will return, *and*
     * what it will return is just a SQL keyword.  (Otherwise, use a custom
     * message to avoid creating translation problems.)
     */
    err = core::ptr::null();
    errkind = false;
    match (*pstate).p_expr_kind {
        EXPR_KIND_NONE => {
            Assert!(false); /* can't happen */
        }
        EXPR_KIND_OTHER => {
            /*
             * Accept aggregate/grouping here; caller must throw error if
             * wanted
             */
        }
        EXPR_KIND_JOIN_ON | EXPR_KIND_JOIN_USING => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in JOIN conditions".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in JOIN conditions".as_ptr());
            }
        }
        EXPR_KIND_FROM_SUBSELECT => {
            /*
             * Aggregate/grouping scope rules make it worth being explicit
             * here
             */
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in FROM clause of their own query level"
                        .as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in FROM clause of their own query level"
                        .as_ptr(),
                );
            }
        }
        EXPR_KIND_FROM_FUNCTION => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in functions in FROM".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in functions in FROM".as_ptr());
            }
        }
        EXPR_KIND_WHERE => {
            errkind = true;
        }
        EXPR_KIND_POLICY => {
            if isAgg {
                err =
                    gettext(c"aggregate functions are not allowed in policy expressions".as_ptr());
            } else {
                err =
                    gettext(c"grouping operations are not allowed in policy expressions".as_ptr());
            }
        }
        EXPR_KIND_HAVING => { /* okay */ }
        EXPR_KIND_FILTER => {
            errkind = true;
        }
        EXPR_KIND_WINDOW_PARTITION => { /* okay */ }
        EXPR_KIND_WINDOW_ORDER => { /* okay */ }
        EXPR_KIND_WINDOW_FRAME_RANGE => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in window RANGE".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in window RANGE".as_ptr());
            }
        }
        EXPR_KIND_WINDOW_FRAME_ROWS => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in window ROWS".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in window ROWS".as_ptr());
            }
        }
        EXPR_KIND_WINDOW_FRAME_GROUPS => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in window GROUPS".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in window GROUPS".as_ptr());
            }
        }
        EXPR_KIND_SELECT_TARGET => { /* okay */ }
        EXPR_KIND_INSERT_TARGET | EXPR_KIND_UPDATE_SOURCE | EXPR_KIND_UPDATE_TARGET => {
            errkind = true;
        }
        EXPR_KIND_MERGE_WHEN => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in MERGE WHEN conditions".as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in MERGE WHEN conditions".as_ptr(),
                );
            }
        }
        EXPR_KIND_GROUP_BY => {
            errkind = true;
        }
        EXPR_KIND_ORDER_BY => { /* okay */ }
        EXPR_KIND_DISTINCT_ON => { /* okay */ }
        EXPR_KIND_LIMIT | EXPR_KIND_OFFSET => {
            errkind = true;
        }
        EXPR_KIND_RETURNING | EXPR_KIND_MERGE_RETURNING => {
            errkind = true;
        }
        EXPR_KIND_VALUES | EXPR_KIND_VALUES_SINGLE => {
            errkind = true;
        }
        EXPR_KIND_CHECK_CONSTRAINT | EXPR_KIND_DOMAIN_CHECK => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in check constraints".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in check constraints".as_ptr());
            }
        }
        EXPR_KIND_COLUMN_DEFAULT | EXPR_KIND_FUNCTION_DEFAULT => {
            if isAgg {
                err =
                    gettext(c"aggregate functions are not allowed in DEFAULT expressions".as_ptr());
            } else {
                err =
                    gettext(c"grouping operations are not allowed in DEFAULT expressions".as_ptr());
            }
        }
        EXPR_KIND_INDEX_EXPRESSION => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in index expressions".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in index expressions".as_ptr());
            }
        }
        EXPR_KIND_INDEX_PREDICATE => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in index predicates".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in index predicates".as_ptr());
            }
        }
        EXPR_KIND_STATS_EXPRESSION => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in statistics expressions".as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in statistics expressions".as_ptr(),
                );
            }
        }
        EXPR_KIND_ALTER_COL_TRANSFORM => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in transform expressions".as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in transform expressions".as_ptr(),
                );
            }
        }
        EXPR_KIND_EXECUTE_PARAMETER => {
            if isAgg {
                err =
                    gettext(c"aggregate functions are not allowed in EXECUTE parameters".as_ptr());
            } else {
                err =
                    gettext(c"grouping operations are not allowed in EXECUTE parameters".as_ptr());
            }
        }
        EXPR_KIND_TRIGGER_WHEN => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in trigger WHEN conditions".as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in trigger WHEN conditions".as_ptr(),
                );
            }
        }
        EXPR_KIND_PARTITION_BOUND => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in partition bound".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in partition bound".as_ptr());
            }
        }
        EXPR_KIND_PARTITION_EXPRESSION => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in partition key expressions".as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in partition key expressions".as_ptr(),
                );
            }
        }
        EXPR_KIND_GENERATED_COLUMN => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in column generation expressions"
                        .as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in column generation expressions"
                        .as_ptr(),
                );
            }
        }

        EXPR_KIND_CALL_ARGUMENT => {
            if isAgg {
                err = gettext(c"aggregate functions are not allowed in CALL arguments".as_ptr());
            } else {
                err = gettext(c"grouping operations are not allowed in CALL arguments".as_ptr());
            }
        }

        EXPR_KIND_COPY_WHERE => {
            if isAgg {
                err = gettext(
                    c"aggregate functions are not allowed in COPY FROM WHERE conditions".as_ptr(),
                );
            } else {
                err = gettext(
                    c"grouping operations are not allowed in COPY FROM WHERE conditions".as_ptr(),
                );
            }
        }

        EXPR_KIND_CYCLE_MARK => {
            errkind = true;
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
            errcode(ERRCODE_GROUPING_ERROR),
            errmsg_internal!("%s", err),
            parser_errposition(pstate, location)
        );
    }

    if errkind {
        /*
         * The C sets err to the translated format and passes err to
         * errmsg_internal().  So that the arguments are checked against the
         * format, each format is written at its call here, translated as the
         * C's _() does.
         */
        if isAgg {
            /* translator: %s is name of a SQL construct, eg GROUP BY */
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg_internal!(
                    _("aggregate functions are not allowed in %s"),
                    ParseExprKindName((*pstate).p_expr_kind)
                ),
                parser_errposition(pstate, location)
            );
        } else {
            /* translator: %s is name of a SQL construct, eg GROUP BY */
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg_internal!(
                    _("grouping operations are not allowed in %s"),
                    ParseExprKindName((*pstate).p_expr_kind)
                ),
                parser_errposition(pstate, location)
            );
        }
    }
}

/*
 * check_agg_arguments
 *	  Scan the arguments of an aggregate function to determine the
 *	  aggregate's semantic level (zero is the current select's level,
 *	  one is its parent, etc).
 *
 * The aggregate's level is the same as the level of the lowest-level variable
 * or aggregate in its aggregated arguments (including any ORDER BY columns)
 * or filter expression; or if it contains no variables at all, we presume it
 * to be local.
 *
 * Vars/Aggs in direct arguments are *not* counted towards determining the
 * agg's level, as those arguments aren't evaluated per-row but only
 * per-group, and so in some sense aren't really agg arguments.  However,
 * this can mean that we decide an agg is upper-level even when its direct
 * args contain lower-level Vars/Aggs, and that case has to be disallowed.
 * (This is a little strange, but the SQL standard seems pretty definite that
 * direct args are not to be considered when setting the agg's level.)
 *
 * We also take this opportunity to detect any aggregates or window functions
 * nested within the arguments.  We can throw error immediately if we find
 * a window function.  Aggregates are a bit trickier because it's only an
 * error if the inner aggregate is of the same semantic level as the outer,
 * which we can't know until we finish scanning the arguments.
 */
unsafe fn check_agg_arguments(
    pstate: *mut ParseState,
    directargs: *mut List,
    args: *mut List,
    filter: *mut Expr,
    agglocation: c_int,
) -> c_int {
    pg_func!(check_agg_arguments);
    let agglevel: c_int;
    /* uninitialized in the C */
    let mut context: check_agg_arguments_context = core::mem::zeroed();

    context.pstate = pstate;
    context.min_varlevel = -1; /* signifies nothing found yet */
    context.min_agglevel = -1;
    context.min_ctelevel = -1;
    context.min_cte = null_mut();
    context.sublevels_up = 0;

    let _ = check_agg_arguments_walker(args as *mut Node, &raw mut context);
    let _ = check_agg_arguments_walker(filter as *mut Node, &raw mut context);

    /*
     * If we found no vars nor aggs at all, it's a level-zero aggregate;
     * otherwise, its level is the minimum of vars or aggs.
     */
    if context.min_varlevel < 0 {
        if context.min_agglevel < 0 {
            agglevel = 0;
        } else {
            agglevel = context.min_agglevel;
        }
    } else if context.min_agglevel < 0 {
        agglevel = context.min_varlevel;
    } else {
        agglevel = Min(context.min_varlevel, context.min_agglevel);
    }

    /*
     * If there's a nested aggregate of the same semantic level, complain.
     */
    if agglevel == context.min_agglevel {
        let mut aggloc: c_int;

        aggloc = locate_agg_of_level(args as *mut Node, agglevel);
        if aggloc < 0 {
            aggloc = locate_agg_of_level(filter as *mut Node, agglevel);
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_GROUPING_ERROR),
            errmsg!("aggregate function calls cannot be nested"),
            parser_errposition(pstate, aggloc)
        );
    }

    /*
     * If there's a non-local CTE that's below the aggregate's semantic level,
     * complain.  It's not quite clear what we should do to fix up such a case
     * (treating the CTE reference like a Var seems wrong), and it's also
     * unclear whether there is a real-world use for such cases.
     */
    if context.min_ctelevel >= 0 && context.min_ctelevel < agglevel {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("outer-level aggregate cannot use a nested CTE"),
            errdetail!(
                "CTE \"%s\" is below the aggregate's semantic level.",
                (*(*context.min_cte).eref).aliasname
            ),
            parser_errposition(pstate, agglocation)
        );
    }

    /*
     * Now check for vars/aggs in the direct arguments, and throw error if
     * needed.  Note that we allow a Var of the agg's semantic level, but not
     * an Agg of that level.  In principle such Aggs could probably be
     * supported, but it would create an ordering dependency among the
     * aggregates at execution time.  Since the case appears neither to be
     * required by spec nor particularly useful, we just treat it as a
     * nested-aggregate situation.
     */
    if !directargs.is_null() {
        context.min_varlevel = -1;
        context.min_agglevel = -1;
        context.min_ctelevel = -1;
        let _ = check_agg_arguments_walker(directargs as *mut Node, &raw mut context);
        if context.min_varlevel >= 0 && context.min_varlevel < agglevel {
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg!(
                    "outer-level aggregate cannot contain a lower-level variable in its direct arguments"
                ),
                parser_errposition(
                    pstate,
                    locate_var_of_level(directargs as *mut Node, context.min_varlevel)
                )
            );
        }
        if context.min_agglevel >= 0 && context.min_agglevel <= agglevel {
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg!("aggregate function calls cannot be nested"),
                parser_errposition(
                    pstate,
                    locate_agg_of_level(directargs as *mut Node, context.min_agglevel)
                )
            );
        }
        if context.min_ctelevel >= 0 && context.min_ctelevel < agglevel {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("outer-level aggregate cannot use a nested CTE"),
                errdetail!(
                    "CTE \"%s\" is below the aggregate's semantic level.",
                    (*(*context.min_cte).eref).aliasname
                ),
                parser_errposition(pstate, agglocation)
            );
        }
    }
    agglevel
}

/* extern "C": expression_tree_walker and query_tree_walker call it through a function pointer */
unsafe extern "C" fn check_agg_arguments_walker(
    node: *mut Node,
    context: *mut check_agg_arguments_context,
) -> bool {
    pg_func!(check_agg_arguments_walker);
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let mut varlevelsup: c_int = (*(node as *mut Var)).varlevelsup as c_int;

        /* convert levelsup to frame of reference of original query */
        varlevelsup -= (*context).sublevels_up;
        /* ignore local vars of subqueries */
        if varlevelsup >= 0 {
            if (*context).min_varlevel < 0 || (*context).min_varlevel > varlevelsup {
                (*context).min_varlevel = varlevelsup;
            }
        }
        return false;
    }
    if IsA(node, T_Aggref) {
        let mut agglevelsup: c_int = (*(node as *mut Aggref)).agglevelsup as c_int;

        /* convert levelsup to frame of reference of original query */
        agglevelsup -= (*context).sublevels_up;
        /* ignore local aggs of subqueries */
        if agglevelsup >= 0 {
            if (*context).min_agglevel < 0 || (*context).min_agglevel > agglevelsup {
                (*context).min_agglevel = agglevelsup;
            }
        }
        /* Continue and descend into subtree */
    }
    if IsA(node, T_GroupingFunc) {
        let mut agglevelsup: c_int = (*(node as *mut GroupingFunc)).agglevelsup as c_int;

        /* convert levelsup to frame of reference of original query */
        agglevelsup -= (*context).sublevels_up;
        /* ignore local aggs of subqueries */
        if agglevelsup >= 0 {
            if (*context).min_agglevel < 0 || (*context).min_agglevel > agglevelsup {
                (*context).min_agglevel = agglevelsup;
            }
        }
        /* Continue and descend into subtree */
    }

    /*
     * SRFs and window functions can be rejected immediately, unless we are
     * within a sub-select within the aggregate's arguments; in that case
     * they're OK.
     */
    if (*context).sublevels_up == 0 {
        if (IsA(node, T_FuncExpr) && (*(node as *mut FuncExpr)).funcretset)
            || (IsA(node, T_OpExpr) && (*(node as *mut OpExpr)).opretset)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("aggregate function calls cannot contain set-returning function calls"),
                errhint!(
                    "You might be able to move the set-returning function into a LATERAL FROM item."
                ),
                parser_errposition((*context).pstate, exprLocation(node))
            );
        }
        if IsA(node, T_WindowFunc) {
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg!("aggregate function calls cannot contain window function calls"),
                parser_errposition((*context).pstate, (*(node as *mut WindowFunc)).location)
            );
        }
    }

    if IsA(node, T_RangeTblEntry) {
        let rte: *mut RangeTblEntry = node as *mut RangeTblEntry;

        if (*rte).rtekind == RTE_CTE {
            let mut ctelevelsup: c_int = (*rte).ctelevelsup as c_int;

            /* convert levelsup to frame of reference of original query */
            ctelevelsup -= (*context).sublevels_up;
            /* ignore local CTEs of subqueries */
            if ctelevelsup >= 0 {
                if (*context).min_ctelevel < 0 || (*context).min_ctelevel > ctelevelsup {
                    (*context).min_ctelevel = ctelevelsup;
                    (*context).min_cte = rte;
                }
            }
        }
        return false; /* allow range_table_walker to continue */
    }
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(
            node as *mut Query,
            check_agg_arguments_walker,
            context,
            QTW_EXAMINE_RTES_BEFORE,
        );
        (*context).sublevels_up -= 1;
        return result;
    }

    expression_tree_walker(node, check_agg_arguments_walker, context)
}

/*
 * transformWindowFuncCall -
 *		Finish initial transformation of a window function call
 *
 * parse_func.c has recognized the function as a window function, and has set
 * up all the fields of the WindowFunc except winref.  Here we must (1) add
 * the WindowDef to the pstate (if not a duplicate of one already present) and
 * set winref to link to it; and (2) mark p_hasWindowFuncs true in the pstate.
 * Unlike aggregates, only the most closely nested pstate level need be
 * considered --- there are no "outer window functions" per SQL spec.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformWindowFuncCall(
    pstate: *mut ParseState,
    wfunc: *mut WindowFunc,
    windef: *mut WindowDef,
) {
    pg_func!(transformWindowFuncCall);
    let mut err: *const c_char;
    let mut errkind: bool;

    /*
     * A window function call can't contain another one (but aggs are OK). XXX
     * is this required by spec, or just an unimplemented feature?
     *
     * Note: we don't need to check the filter expression here, because the
     * context checks done below and in transformAggregateCall would have
     * already rejected any window funcs or aggs within the filter.
     */
    if (*pstate).p_hasWindowFuncs && contain_windowfuncs((*wfunc).args as *mut Node) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WINDOWING_ERROR),
            errmsg!("window function calls cannot be nested"),
            parser_errposition(pstate, locate_windowfunc((*wfunc).args as *mut Node))
        );
    }

    /*
     * Check to see if the window function is in an invalid place within the
     * query.
     *
     * For brevity we support two schemes for reporting an error here: set
     * "err" to a custom message, or set "errkind" true if the error context
     * is sufficiently identified by what ParseExprKindName will return, *and*
     * what it will return is just a SQL keyword.  (Otherwise, use a custom
     * message to avoid creating translation problems.)
     */
    err = core::ptr::null();
    errkind = false;
    match (*pstate).p_expr_kind {
        EXPR_KIND_NONE => {
            Assert!(false); /* can't happen */
        }
        EXPR_KIND_OTHER => { /* Accept window func here; caller must throw error if wanted */ }
        EXPR_KIND_JOIN_ON | EXPR_KIND_JOIN_USING => {
            err = gettext(c"window functions are not allowed in JOIN conditions".as_ptr());
        }
        EXPR_KIND_FROM_SUBSELECT => {
            /* can't get here, but just in case, throw an error */
            errkind = true;
        }
        EXPR_KIND_FROM_FUNCTION => {
            err = gettext(c"window functions are not allowed in functions in FROM".as_ptr());
        }
        EXPR_KIND_WHERE => {
            errkind = true;
        }
        EXPR_KIND_POLICY => {
            err = gettext(c"window functions are not allowed in policy expressions".as_ptr());
        }
        EXPR_KIND_HAVING => {
            errkind = true;
        }
        EXPR_KIND_FILTER => {
            errkind = true;
        }
        EXPR_KIND_WINDOW_PARTITION
        | EXPR_KIND_WINDOW_ORDER
        | EXPR_KIND_WINDOW_FRAME_RANGE
        | EXPR_KIND_WINDOW_FRAME_ROWS
        | EXPR_KIND_WINDOW_FRAME_GROUPS => {
            err = gettext(c"window functions are not allowed in window definitions".as_ptr());
        }
        EXPR_KIND_SELECT_TARGET => { /* okay */ }
        EXPR_KIND_INSERT_TARGET | EXPR_KIND_UPDATE_SOURCE | EXPR_KIND_UPDATE_TARGET => {
            errkind = true;
        }
        EXPR_KIND_MERGE_WHEN => {
            err = gettext(c"window functions are not allowed in MERGE WHEN conditions".as_ptr());
        }
        EXPR_KIND_GROUP_BY => {
            errkind = true;
        }
        EXPR_KIND_ORDER_BY => { /* okay */ }
        EXPR_KIND_DISTINCT_ON => { /* okay */ }
        EXPR_KIND_LIMIT | EXPR_KIND_OFFSET => {
            errkind = true;
        }
        EXPR_KIND_RETURNING | EXPR_KIND_MERGE_RETURNING => {
            errkind = true;
        }
        EXPR_KIND_VALUES | EXPR_KIND_VALUES_SINGLE => {
            errkind = true;
        }
        EXPR_KIND_CHECK_CONSTRAINT | EXPR_KIND_DOMAIN_CHECK => {
            err = gettext(c"window functions are not allowed in check constraints".as_ptr());
        }
        EXPR_KIND_COLUMN_DEFAULT | EXPR_KIND_FUNCTION_DEFAULT => {
            err = gettext(c"window functions are not allowed in DEFAULT expressions".as_ptr());
        }
        EXPR_KIND_INDEX_EXPRESSION => {
            err = gettext(c"window functions are not allowed in index expressions".as_ptr());
        }
        EXPR_KIND_STATS_EXPRESSION => {
            err = gettext(c"window functions are not allowed in statistics expressions".as_ptr());
        }
        EXPR_KIND_INDEX_PREDICATE => {
            err = gettext(c"window functions are not allowed in index predicates".as_ptr());
        }
        EXPR_KIND_ALTER_COL_TRANSFORM => {
            err = gettext(c"window functions are not allowed in transform expressions".as_ptr());
        }
        EXPR_KIND_EXECUTE_PARAMETER => {
            err = gettext(c"window functions are not allowed in EXECUTE parameters".as_ptr());
        }
        EXPR_KIND_TRIGGER_WHEN => {
            err = gettext(c"window functions are not allowed in trigger WHEN conditions".as_ptr());
        }
        EXPR_KIND_PARTITION_BOUND => {
            err = gettext(c"window functions are not allowed in partition bound".as_ptr());
        }
        EXPR_KIND_PARTITION_EXPRESSION => {
            err =
                gettext(c"window functions are not allowed in partition key expressions".as_ptr());
        }
        EXPR_KIND_CALL_ARGUMENT => {
            err = gettext(c"window functions are not allowed in CALL arguments".as_ptr());
        }
        EXPR_KIND_COPY_WHERE => {
            err =
                gettext(c"window functions are not allowed in COPY FROM WHERE conditions".as_ptr());
        }
        EXPR_KIND_GENERATED_COLUMN => {
            err = gettext(
                c"window functions are not allowed in column generation expressions".as_ptr(),
            );
        }
        EXPR_KIND_CYCLE_MARK => {
            errkind = true;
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
            errcode(ERRCODE_WINDOWING_ERROR),
            errmsg_internal!("%s", err),
            parser_errposition(pstate, (*wfunc).location)
        );
    }
    if errkind {
        ereport!(
            ERROR,
            errcode(ERRCODE_WINDOWING_ERROR),
            /* translator: %s is name of a SQL construct, eg GROUP BY */
            errmsg!(
                "window functions are not allowed in %s",
                ParseExprKindName((*pstate).p_expr_kind)
            ),
            parser_errposition(pstate, (*wfunc).location)
        );
    }

    /*
     * If the OVER clause just specifies a window name, find that WINDOW
     * clause (which had better be present).  Otherwise, try to match all the
     * properties of the OVER clause, and make a new entry in the p_windowdefs
     * list if no luck.
     */
    if !(*windef).name.is_null() {
        let mut winref: Index = 0;
        let mut lc: *mut ListCell;

        Assert!(
            (*windef).refname.is_null()
                && (*windef).partitionClause == NIL
                && (*windef).orderClause == NIL
                && (*windef).frameOptions == FRAMEOPTION_DEFAULTS
        );

        foreach!(lc, (*pstate).p_windowdefs, {
            let refwin: *mut WindowDef = *lfirst(lc) as *mut WindowDef;

            winref += 1;
            if !(*refwin).name.is_null() && strcmp((*refwin).name, (*windef).name) == 0 {
                (*wfunc).winref = winref;
                break;
            }
        });
        if lc.is_null() {
            /* didn't find it? */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("window \"%s\" does not exist", (*windef).name),
                parser_errposition(pstate, (*windef).location)
            );
        }
    } else {
        let mut winref: Index = 0;
        let mut lc: *mut ListCell;

        foreach!(lc, (*pstate).p_windowdefs, {
            let refwin: *mut WindowDef = *lfirst(lc) as *mut WindowDef;

            winref += 1;
            #[allow(clippy::if_same_then_else)]
            if !(*refwin).refname.is_null()
                && !(*windef).refname.is_null()
                && strcmp((*refwin).refname, (*windef).refname) == 0
            {
                /* matched on refname */
            } else if (*refwin).refname.is_null() && (*windef).refname.is_null() {
                /* matched, no refname */
            } else {
                continue;
            }

            /*
             * Also see similar de-duplication code in optimize_window_clauses
             */
            if equal(
                (*refwin).partitionClause as *const c_void,
                (*windef).partitionClause as *const c_void,
            ) && equal(
                (*refwin).orderClause as *const c_void,
                (*windef).orderClause as *const c_void,
            ) && (*refwin).frameOptions == (*windef).frameOptions
                && equal(
                    (*refwin).startOffset as *const c_void,
                    (*windef).startOffset as *const c_void,
                )
                && equal(
                    (*refwin).endOffset as *const c_void,
                    (*windef).endOffset as *const c_void,
                )
            {
                /* found a duplicate window specification */
                (*wfunc).winref = winref;
                break;
            }
        });
        if lc.is_null() {
            /* didn't find it? */
            (*pstate).p_windowdefs = lappend((*pstate).p_windowdefs, windef as *mut c_void);
            (*wfunc).winref = list_length((*pstate).p_windowdefs) as Index;
        }
    }

    (*pstate).p_hasWindowFuncs = true;
}

/*
 * parseCheckAggregates
 *	Check for aggregates where they shouldn't be and improper grouping, and
 *	replace grouped variables in the targetlist and HAVING clause with Vars
 *	that reference the RTE_GROUP RTE.
 *	This function should be called after the target list and qualifications
 *	are finalized.
 *
 *	Misplaced aggregates are now mostly detected in transformAggregateCall,
 *	but it seems more robust to check for aggregates in recursive queries
 *	only after everything is finalized.  In any case it's hard to detect
 *	improper grouping on-the-fly, so we have to make another pass over the
 *	query for that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parseCheckAggregates(pstate: *mut ParseState, qry: *mut Query) {
    pg_func!(parseCheckAggregates);
    let mut gset_common: *mut List = NIL;
    let mut groupClauses: *mut List = NIL;
    let mut groupClauseCommonVars: *mut List = NIL;
    let mut have_non_var_grouping: bool;
    let mut func_grouped_rels: *mut List = NIL;
    let mut l: *mut ListCell;
    let mut hasJoinRTEs: bool;
    let mut hasSelfRefRTEs: bool;
    let mut clause: *mut Node;

    /* This should only be called if we found aggregates or grouping */
    Assert!(
        (*pstate).p_hasAggs
            || !(*qry).groupClause.is_null()
            || !(*qry).havingQual.is_null()
            || !(*qry).groupingSets.is_null()
    );

    /*
     * If we have grouping sets, expand them and find the intersection of all
     * sets.
     */
    if !(*qry).groupingSets.is_null() {
        /*
         * The limit of 4096 is arbitrary and exists simply to avoid resource
         * issues from pathological constructs.
         */
        let gsets: *mut List =
            expand_grouping_sets((*qry).groupingSets, (*qry).groupDistinct, 4096);

        if gsets.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_STATEMENT_TOO_COMPLEX),
                errmsg!("too many grouping sets present (maximum 4096)"),
                parser_errposition(
                    pstate,
                    if !(*qry).groupClause.is_null() {
                        exprLocation((*qry).groupClause as *const Node)
                    } else {
                        exprLocation((*qry).groupingSets as *const Node)
                    }
                )
            );
        }

        /*
         * The intersection will often be empty, so help things along by
         * seeding the intersect with the smallest set.
         */
        gset_common = *linitial(gsets) as *mut List;

        if !gset_common.is_null() {
            for_each_from!(l, gsets, 1, {
                gset_common = list_intersection_int(gset_common, *lfirst(l) as *const List);
                if gset_common.is_null() {
                    break;
                }
            });
        }

        /*
         * If there was only one grouping set in the expansion, AND if the
         * groupClause is non-empty (meaning that the grouping set is not
         * empty either), then we can ditch the grouping set and pretend we
         * just had a normal GROUP BY.
         */
        if list_length(gsets) == 1 && !(*qry).groupClause.is_null() {
            (*qry).groupingSets = NIL;
        }
    }

    /*
     * Scan the range table to see if there are JOIN or self-reference CTE
     * entries.  We'll need this info below.
     */
    hasSelfRefRTEs = false;
    hasJoinRTEs = hasSelfRefRTEs;
    foreach!(l, (*pstate).p_rtable, {
        let rte: *mut RangeTblEntry = *lfirst(l) as *mut RangeTblEntry;

        if (*rte).rtekind == RTE_JOIN {
            hasJoinRTEs = true;
        } else if (*rte).rtekind == RTE_CTE && (*rte).self_reference {
            hasSelfRefRTEs = true;
        }
    });

    /*
     * Build a list of the acceptable GROUP BY expressions to save in the
     * RTE_GROUP RTE, and for use by substitute_grouped_columns().
     *
     * We get the TLE, not just the expr, because GROUPING wants to know the
     * sortgroupref.
     */
    foreach!(l, (*qry).groupClause, {
        let grpcl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;
        let expr: *mut TargetEntry;

        expr = get_sortgroupclause_tle(grpcl, (*qry).targetList);
        if expr.is_null() {
            continue; /* probably cannot happen */
        }

        groupClauses = lappend(groupClauses, expr as *mut c_void);
    });

    /*
     * If there are any acceptable GROUP BY expressions, build an RTE and
     * nsitem for the result of the grouping step.  (It's important to do this
     * before flattening join alias vars in groupClauses, because the RTE
     * should preserve any alias vars that were in the input.)
     */
    if !groupClauses.is_null() {
        (*pstate).p_grouping_nsitem = addRangeTableEntryForGroup(pstate, groupClauses);

        /* Set qry->rtable again in case it was previously NIL */
        (*qry).rtable = (*pstate).p_rtable;
        /* Mark the Query as having RTE_GROUP RTE */
        (*qry).hasGroupRTE = true;
    }

    /*
     * If there are join alias vars involved, we have to flatten them to the
     * underlying vars, so that aliased and unaliased vars will be correctly
     * taken as equal.  We can skip the expense of doing this if no rangetable
     * entries are RTE_JOIN kind.
     */
    if hasJoinRTEs {
        groupClauses =
            flatten_join_alias_for_parser(qry, groupClauses as *mut Node, 0) as *mut List;
    }

    /*
     * Detect whether any of the grouping expressions aren't simple Vars; if
     * they're all Vars then we don't have to work so hard in the recursive
     * scans.  (Note we have to flatten aliases before this.)
     *
     * Track Vars that are included in all grouping sets separately in
     * groupClauseCommonVars, since these are the only ones we can use to
     * check for functional dependencies.
     */
    have_non_var_grouping = false;
    foreach!(l, groupClauses, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if !IsA((*tle).expr, T_Var) {
            have_non_var_grouping = true;
        } else if (*qry).groupingSets.is_null()
            || list_member_int(gset_common, (*tle).ressortgroupref as c_int)
        {
            groupClauseCommonVars = lappend(groupClauseCommonVars, (*tle).expr as *mut c_void);
        }
    });

    /*
     * Replace grouped variables in the targetlist and HAVING clause with Vars
     * that reference the RTE_GROUP RTE.  Emit an error message if we find any
     * ungrouped variables.
     *
     * Note: because we check resjunk tlist elements as well as regular ones,
     * this will also find ungrouped variables that came from ORDER BY and
     * WINDOW clauses.  For that matter, it's also going to examine the
     * grouping expressions themselves --- but they'll all pass the test ...
     *
     * We also finalize GROUPING expressions, but for that we need to traverse
     * the original (unflattened) clause in order to modify nodes.
     */
    clause = (*qry).targetList as *mut Node;
    finalize_grouping_exprs(
        clause,
        pstate,
        qry,
        groupClauses,
        hasJoinRTEs,
        have_non_var_grouping,
    );
    if hasJoinRTEs {
        clause = flatten_join_alias_for_parser(qry, clause, 0);
    }
    (*qry).targetList = substitute_grouped_columns(
        clause,
        pstate,
        qry,
        groupClauses,
        groupClauseCommonVars,
        gset_common,
        have_non_var_grouping,
        &raw mut func_grouped_rels,
    ) as *mut List;

    clause = (*qry).havingQual;
    finalize_grouping_exprs(
        clause,
        pstate,
        qry,
        groupClauses,
        hasJoinRTEs,
        have_non_var_grouping,
    );
    if hasJoinRTEs {
        clause = flatten_join_alias_for_parser(qry, clause, 0);
    }
    (*qry).havingQual = substitute_grouped_columns(
        clause,
        pstate,
        qry,
        groupClauses,
        groupClauseCommonVars,
        gset_common,
        have_non_var_grouping,
        &raw mut func_grouped_rels,
    );

    /*
     * Per spec, aggregates can't appear in a recursive term.
     */
    if (*pstate).p_hasAggs && hasSelfRefRTEs {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_RECURSION),
            errmsg!("aggregate functions are not allowed in a recursive query's recursive term"),
            parser_errposition(pstate, locate_agg_of_level(qry as *mut Node, 0))
        );
    }
}

/*
 * substitute_grouped_columns -
 *	  Scan the given expression tree for grouped variables (variables that
 *	  are listed in the groupClauses list) and replace them with Vars that
 *	  reference the RTE_GROUP RTE.  Emit a suitable error message if any
 *	  ungrouped variables (variables that are not listed in the groupClauses
 *	  list and are not within the arguments of aggregate functions) are
 *	  found.
 *
 * NOTE: we assume that the given clause has been transformed suitably for
 * parser output.  This means we can use expression_tree_mutator.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn substitute_grouped_columns(
    node: *mut Node,
    pstate: *mut ParseState,
    qry: *mut Query,
    groupClauses: *mut List,
    groupClauseCommonVars: *mut List,
    gset_common: *mut List,
    have_non_var_grouping: bool,
    func_grouped_rels: *mut *mut List,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: substitute_grouped_columns_context = core::mem::zeroed();

    context.pstate = pstate;
    context.qry = qry;
    context.hasJoinRTEs = false; /* assume caller flattened join Vars */
    context.groupClauses = groupClauses;
    context.groupClauseCommonVars = groupClauseCommonVars;
    context.groupClauseSubLevels = NIL;
    context.gset_common = gset_common;
    context.have_non_var_grouping = have_non_var_grouping;
    context.func_grouped_rels = func_grouped_rels;
    context.sublevels_up = 0;
    context.in_agg_direct_args = false;
    substitute_grouped_columns_mutator(node, &raw mut context)
}

/* extern "C": expression_tree_mutator and query_tree_mutator call it through a function pointer */
unsafe extern "C" fn substitute_grouped_columns_mutator(
    node: *mut Node,
    context: *mut substitute_grouped_columns_context,
) -> *mut Node {
    pg_func!(substitute_grouped_columns_mutator);
    let mut gl: *mut ListCell;

    if node.is_null() {
        return null_mut();
    }

    if IsA(node, T_Aggref) {
        let mut agg: *mut Aggref = node as *mut Aggref;

        if (*agg).agglevelsup as c_int == (*context).sublevels_up {
            /*
             * If we find an aggregate call of the original level, do not
             * recurse into its normal arguments, ORDER BY arguments, or
             * filter; grouped vars there do not need to be replaced and
             * ungrouped vars there are not an error.  But we should check
             * direct arguments as though they weren't in an aggregate.  We
             * set a special flag in the context to help produce a useful
             * error message for ungrouped vars in direct arguments.
             */
            agg = copyObject(agg);

            Assert!(!(*context).in_agg_direct_args);
            (*context).in_agg_direct_args = true;
            (*agg).aggdirectargs =
                substitute_grouped_columns_mutator((*agg).aggdirectargs as *mut Node, context)
                    as *mut List;
            (*context).in_agg_direct_args = false;
            return agg as *mut Node;
        }

        /*
         * We can skip recursing into aggregates of higher levels altogether,
         * since they could not possibly contain Vars of concern to us (see
         * transformAggregateCall).  We do need to look at aggregates of lower
         * levels, however.
         */
        if (*agg).agglevelsup as c_int > (*context).sublevels_up {
            return node;
        }
    }

    if IsA(node, T_GroupingFunc) {
        let grp: *mut GroupingFunc = node as *mut GroupingFunc;

        /* handled GroupingFunc separately, no need to recheck at this level */

        if (*grp).agglevelsup as c_int >= (*context).sublevels_up {
            return node;
        }
    }

    /*
     * If we have any GROUP BY items that are not simple Vars, check to see if
     * subexpression as a whole matches any GROUP BY item. We need to do this
     * at every recursion level so that we recognize GROUPed-BY expressions
     * before reaching variables within them.  (Since this approach is pretty
     * expensive, we don't do it this way if the items are all simple Vars.)
     */
    if (*context).have_non_var_grouping {
        let groupClauses: *mut List;
        let mut attnum: c_int = 0;

        /* Within a subquery, we need a mutated version of the groupClauses */
        if (*context).sublevels_up == 0 {
            groupClauses = (*context).groupClauses;
        } else {
            groupClauses =
                list_nth((*context).groupClauseSubLevels, (*context).sublevels_up - 1) as *mut List;
        }

        foreach!(gl, groupClauses, {
            let tle: *mut TargetEntry = *lfirst(gl) as *mut TargetEntry;

            attnum += 1;
            if equal(node as *const c_void, (*tle).expr as *const c_void) {
                /* acceptable, replace it with a GROUP Var */
                return buildGroupedVar(attnum, (*tle).ressortgroupref, context) as *mut Node;
            }
        });
    }

    /*
     * Constants are always acceptable.  We have to do this after we checked
     * the subexpression as a whole for a match, because it is possible that
     * we have GROUP BY items that are constants, and the constants would
     * become not so constant after the grouping step.
     */
    if IsA(node, T_Const) || IsA(node, T_Param) {
        return node;
    }

    /*
     * If we have an ungrouped Var of the original query level, we have a
     * failure.  Vars below the original query level are not a problem, and
     * neither are Vars from above it.  (If such Vars are ungrouped as far as
     * their own query level is concerned, that's someone else's problem...)
     */
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let rte: *mut RangeTblEntry;
        let attname: *mut c_char;

        /* Index != int: the int is converted to unsigned int */
        if (*var).varlevelsup != (*context).sublevels_up as Index {
            return node; /* it's not local to my query, ignore */
        }

        /*
         * Check for a match, if we didn't do it above.
         */
        if !(*context).have_non_var_grouping {
            let mut attnum: c_int = 0;

            foreach!(gl, (*context).groupClauses, {
                let tle: *mut TargetEntry = *lfirst(gl) as *mut TargetEntry;
                let gvar: *mut Var = (*tle).expr as *mut Var;

                attnum += 1;
                if IsA(gvar, T_Var)
                    && (*gvar).varno == (*var).varno
                    && (*gvar).varattno == (*var).varattno
                    && (*gvar).varlevelsup == 0
                {
                    /* acceptable, replace it with a GROUP Var */
                    return buildGroupedVar(attnum, (*tle).ressortgroupref, context) as *mut Node;
                }
            });
        }

        /*
         * Check whether the Var is known functionally dependent on the GROUP
         * BY columns.  If so, we can allow the Var to be used, because the
         * grouping is really a no-op for this table.  However, this deduction
         * depends on one or more constraints of the table, so we have to add
         * those constraints to the query's constraintDeps list, because it's
         * not semantically valid anymore if the constraint(s) get dropped.
         * (Therefore, this check must be the last-ditch effort before raising
         * error: we don't want to add dependencies unnecessarily.)
         *
         * Because this is a pretty expensive check, and will have the same
         * outcome for all columns of a table, we remember which RTEs we've
         * already proven functional dependency for in the func_grouped_rels
         * list.  This test also prevents us from adding duplicate entries to
         * the constraintDeps list.
         */
        if list_member_int(*(*context).func_grouped_rels, (*var).varno) {
            return node; /* previously proven acceptable */
        }

        Assert!((*var).varno > 0 && (*var).varno <= list_length((*(*context).pstate).p_rtable));
        rte = rt_fetch((*var).varno, (*(*context).pstate).p_rtable);
        if (*rte).rtekind == RTE_RELATION {
            if check_functional_grouping(
                (*rte).relid,
                (*var).varno as Index,
                0,
                (*context).groupClauseCommonVars,
                &raw mut (*(*context).qry).constraintDeps,
            ) {
                *(*context).func_grouped_rels =
                    lappend_int(*(*context).func_grouped_rels, (*var).varno);
                return node; /* acceptable */
            }
        }

        /* Found an ungrouped local variable; generate error message */
        attname = get_rte_attribute_name(rte, (*var).varattno);
        if (*context).sublevels_up == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg!(
                    "column \"%s.%s\" must appear in the GROUP BY clause or be used in an aggregate function",
                    (*(*rte).eref).aliasname,
                    attname
                ),
                if (*context).in_agg_direct_args {
                    errdetail!(
                        "Direct arguments of an ordered-set aggregate must use only grouped columns."
                    )
                } else {
                    0
                },
                parser_errposition((*context).pstate, (*var).location)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_GROUPING_ERROR),
                errmsg!(
                    "subquery uses ungrouped column \"%s.%s\" from outer query",
                    (*(*rte).eref).aliasname,
                    attname
                ),
                parser_errposition((*context).pstate, (*var).location)
            );
        }
    }

    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let newnode: *mut Query;

        (*context).sublevels_up += 1;

        /*
         * If we have non-Var grouping expressions, we'll need a copy of the
         * groupClauses list that's mutated to match this sublevels_up depth.
         * Build one if we've not yet visited a subquery at this depth.
         */
        if (*context).have_non_var_grouping
            && (*context).sublevels_up > list_length((*context).groupClauseSubLevels)
        {
            let subGroupClauses: *mut List = copyObject((*context).groupClauses);

            IncrementVarSublevelsUp(subGroupClauses as *mut Node, (*context).sublevels_up, 0);
            (*context).groupClauseSubLevels = lappend(
                (*context).groupClauseSubLevels,
                subGroupClauses as *mut c_void,
            );
            Assert!((*context).sublevels_up == list_length((*context).groupClauseSubLevels));
        }

        newnode = query_tree_mutator(
            node as *mut Query,
            substitute_grouped_columns_mutator,
            context,
            0,
        );
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }
    expression_tree_mutator(node, substitute_grouped_columns_mutator, context)
}

/*
 * finalize_grouping_exprs -
 *	  Scan the given expression tree for GROUPING() and related calls,
 *	  and validate and process their arguments.
 *
 * This is split out from substitute_grouped_columns above because it needs
 * to modify the nodes (which it does in-place, not via a mutator) while
 * substitute_grouped_columns may see only a copy of the original thanks to
 * flattening of join alias vars. So here, we flatten each individual
 * GROUPING argument as we see it before comparing it.
 */
unsafe fn finalize_grouping_exprs(
    node: *mut Node,
    pstate: *mut ParseState,
    qry: *mut Query,
    groupClauses: *mut List,
    hasJoinRTEs: bool,
    have_non_var_grouping: bool,
) {
    /* uninitialized in the C */
    let mut context: substitute_grouped_columns_context = core::mem::zeroed();

    context.pstate = pstate;
    context.qry = qry;
    context.hasJoinRTEs = hasJoinRTEs;
    context.groupClauses = groupClauses;
    context.groupClauseCommonVars = NIL;
    context.groupClauseSubLevels = NIL;
    context.gset_common = NIL;
    context.have_non_var_grouping = have_non_var_grouping;
    context.func_grouped_rels = null_mut();
    context.sublevels_up = 0;
    context.in_agg_direct_args = false;
    finalize_grouping_exprs_walker(node, &raw mut context);
}

/* extern "C": expression_tree_walker and query_tree_walker call it through a function pointer */
unsafe extern "C" fn finalize_grouping_exprs_walker(
    node: *mut Node,
    context: *mut substitute_grouped_columns_context,
) -> bool {
    pg_func!(finalize_grouping_exprs_walker);
    let mut gl: *mut ListCell;

    if node.is_null() {
        return false;
    }
    if IsA(node, T_Const) || IsA(node, T_Param) {
        return false; /* constants are always acceptable */
    }

    if IsA(node, T_Aggref) {
        let agg: *mut Aggref = node as *mut Aggref;

        if (*agg).agglevelsup as c_int == (*context).sublevels_up {
            /*
             * If we find an aggregate call of the original level, do not
             * recurse into its normal arguments, ORDER BY arguments, or
             * filter; GROUPING exprs of this level are not allowed there. But
             * check direct arguments as though they weren't in an aggregate.
             */
            let result: bool;

            Assert!(!(*context).in_agg_direct_args);
            (*context).in_agg_direct_args = true;
            result = finalize_grouping_exprs_walker((*agg).aggdirectargs as *mut Node, context);
            (*context).in_agg_direct_args = false;
            return result;
        }

        /*
         * We can skip recursing into aggregates of higher levels altogether,
         * since they could not possibly contain exprs of concern to us (see
         * transformAggregateCall).  We do need to look at aggregates of lower
         * levels, however.
         */
        if (*agg).agglevelsup as c_int > (*context).sublevels_up {
            return false;
        }
    }

    if IsA(node, T_GroupingFunc) {
        let grp: *mut GroupingFunc = node as *mut GroupingFunc;

        /*
         * We only need to check GroupingFunc nodes at the exact level to
         * which they belong, since they cannot mix levels in arguments.
         */

        if (*grp).agglevelsup as c_int == (*context).sublevels_up {
            let mut lc: *mut ListCell;
            let mut ref_list: *mut List = NIL;

            foreach!(lc, (*grp).args, {
                let mut expr: *mut Node = *lfirst(lc) as *mut Node;
                let mut ref_: Index = 0;

                if (*context).hasJoinRTEs {
                    expr = flatten_join_alias_for_parser(
                        (*context).qry,
                        expr,
                        (*context).sublevels_up,
                    );
                }

                /*
                 * Each expression must match a grouping entry at the current
                 * query level. Unlike the general expression case, we don't
                 * allow functional dependencies or outer references.
                 */

                if IsA(expr, T_Var) {
                    let var: *mut Var = expr as *mut Var;

                    /* Index == int: the int is converted to unsigned int */
                    if (*var).varlevelsup == (*context).sublevels_up as Index {
                        foreach!(gl, (*context).groupClauses, {
                            let tle: *mut TargetEntry = *lfirst(gl) as *mut TargetEntry;
                            let gvar: *mut Var = (*tle).expr as *mut Var;

                            if IsA(gvar, T_Var)
                                && (*gvar).varno == (*var).varno
                                && (*gvar).varattno == (*var).varattno
                                && (*gvar).varlevelsup == 0
                            {
                                ref_ = (*tle).ressortgroupref;
                                break;
                            }
                        });
                    }
                } else if (*context).have_non_var_grouping {
                    let groupClauses: *mut List;

                    /*
                     * Within a subquery, we need a mutated version of the
                     * groupClauses
                     */
                    if (*context).sublevels_up == 0 {
                        groupClauses = (*context).groupClauses;
                    } else {
                        groupClauses =
                            list_nth((*context).groupClauseSubLevels, (*context).sublevels_up - 1)
                                as *mut List;
                    }

                    foreach!(gl, groupClauses, {
                        let tle: *mut TargetEntry = *lfirst(gl) as *mut TargetEntry;

                        if equal(expr as *const c_void, (*tle).expr as *const c_void) {
                            ref_ = (*tle).ressortgroupref;
                            break;
                        }
                    });
                }

                if ref_ == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_GROUPING_ERROR),
                        errmsg!(
                            "arguments to GROUPING must be grouping expressions of the associated query level"
                        ),
                        parser_errposition((*context).pstate, exprLocation(expr))
                    );
                }

                ref_list = lappend_int(ref_list, ref_ as c_int);
            });

            (*grp).refs = ref_list;
        }

        if (*grp).agglevelsup as c_int > (*context).sublevels_up {
            return false;
        }
    }

    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;

        /*
         * If we have non-Var grouping expressions, we'll need a copy of the
         * groupClauses list that's mutated to match this sublevels_up depth.
         * Build one if we've not yet visited a subquery at this depth.
         */
        if (*context).have_non_var_grouping
            && (*context).sublevels_up > list_length((*context).groupClauseSubLevels)
        {
            let subGroupClauses: *mut List = copyObject((*context).groupClauses);

            IncrementVarSublevelsUp(subGroupClauses as *mut Node, (*context).sublevels_up, 0);
            (*context).groupClauseSubLevels = lappend(
                (*context).groupClauseSubLevels,
                subGroupClauses as *mut c_void,
            );
            Assert!((*context).sublevels_up == list_length((*context).groupClauseSubLevels));
        }

        result = query_tree_walker(
            node as *mut Query,
            finalize_grouping_exprs_walker,
            context,
            0,
        );
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, finalize_grouping_exprs_walker, context)
}

/*
 * buildGroupedVar -
 *	  build a Var node that references the RTE_GROUP RTE
 */
unsafe fn buildGroupedVar(
    attnum: c_int,
    ressortgroupref: Index,
    context: *mut substitute_grouped_columns_context,
) -> *mut Var {
    let var: *mut Var;
    let grouping_nsitem: *mut ParseNamespaceItem = (*(*context).pstate).p_grouping_nsitem;
    let nscol: *mut ParseNamespaceColumn = (*grouping_nsitem)
        .p_nscolumns
        .offset(attnum as isize)
        .offset(-1);

    Assert!((*nscol).p_varno == (*grouping_nsitem).p_rtindex as Index);
    Assert!((*nscol).p_varattno as c_int == attnum);
    var = makeVar(
        (*nscol).p_varno as c_int,
        (*nscol).p_varattno,
        (*nscol).p_vartype,
        (*nscol).p_vartypmod,
        (*nscol).p_varcollid,
        (*context).sublevels_up as Index,
    );
    /* makeVar doesn't offer parameters for these, so set by hand: */
    (*var).varnosyn = (*nscol).p_varnosyn;
    (*var).varattnosyn = (*nscol).p_varattnosyn;

    if !(*(*context).qry).groupingSets.is_null()
        && !list_member_int((*context).gset_common, ressortgroupref as c_int)
    {
        (*var).varnullingrels = bms_add_member((*var).varnullingrels, (*grouping_nsitem).p_rtindex);
    }

    var
}

/*
 * Given a GroupingSet node, expand it and return a list of lists.
 *
 * For EMPTY nodes, return a list of one empty list.
 *
 * For SIMPLE nodes, return a list of one list, which is the node content.
 *
 * For CUBE and ROLLUP nodes, return a list of the expansions.
 *
 * For SET nodes, recursively expand contained CUBE and ROLLUP.
 */
unsafe fn expand_groupingset_node(gs: *mut GroupingSet) -> *mut List {
    let mut result: *mut List = NIL;

    match (*gs).kind {
        GROUPING_SET_EMPTY => {
            result = list_make1(NIL);
        }

        GROUPING_SET_SIMPLE => {
            result = list_make1((*gs).content);
        }

        GROUPING_SET_ROLLUP => {
            let rollup_val: *mut List = (*gs).content;
            let mut lc: *mut ListCell;
            let mut curgroup_size: c_int = list_length((*gs).content);

            while curgroup_size > 0 {
                let mut current_result: *mut List = NIL;
                let mut i: c_int = curgroup_size;

                foreach!(lc, rollup_val, {
                    let gs_current: *mut GroupingSet = *lfirst(lc) as *mut GroupingSet;

                    Assert!((*gs_current).kind == GROUPING_SET_SIMPLE);

                    current_result = list_concat(current_result, (*gs_current).content);

                    /* If we are done with making the current group, break */
                    i -= 1;
                    if i == 0 {
                        break;
                    }
                });

                result = lappend(result, current_result as *mut c_void);
                curgroup_size -= 1;
            }

            result = lappend(result, NIL as *mut c_void);
        }

        GROUPING_SET_CUBE => {
            let cube_list: *mut List = (*gs).content;
            let number_bits: c_int = list_length(cube_list);
            let num_sets: uint32;
            let mut i: uint32;

            /* parser should cap this much lower */
            Assert!(number_bits < 31);

            /* transformGroupingSet caps CUBE at 12 elements */
            num_sets = 1u32 << number_bits;

            i = 0;
            while i < num_sets {
                let mut current_result: *mut List = NIL;
                let mut lc: *mut ListCell;
                let mut mask: uint32 = 1u32;

                foreach!(lc, cube_list, {
                    let gs_current: *mut GroupingSet = *lfirst(lc) as *mut GroupingSet;

                    Assert!((*gs_current).kind == GROUPING_SET_SIMPLE);

                    if (mask & i) != 0 {
                        current_result = list_concat(current_result, (*gs_current).content);
                    }

                    mask <<= 1;
                });

                result = lappend(result, current_result as *mut c_void);
                i += 1;
            }
        }

        GROUPING_SET_SETS => {
            let mut lc: *mut ListCell;

            foreach!(lc, (*gs).content, {
                let current_result: *mut List =
                    expand_groupingset_node(*lfirst(lc) as *mut GroupingSet);

                result = list_concat(result, current_result);
            });
        }
        _ => {}
    }

    result
}

/* list_sort comparator to sort sub-lists by length */
/* extern "C": list_sort calls it through a function pointer */
unsafe extern "C" fn cmp_list_len_asc(a: *const ListCell, b: *const ListCell) -> c_int {
    let la: c_int = list_length(*lfirst(a) as *const List);
    let lb: c_int = list_length(*lfirst(b) as *const List);

    pg_cmp_s32(la, lb)
}

/* list_sort comparator to sort sub-lists by length and contents */
/* extern "C": list_sort calls it through a function pointer */
unsafe extern "C" fn cmp_list_len_contents_asc(a: *const ListCell, b: *const ListCell) -> c_int {
    let res: c_int = cmp_list_len_asc(a, b);

    if res == 0 {
        let la: *mut List = *lfirst(a) as *mut List;
        let lb: *mut List = *lfirst(b) as *mut List;
        let mut lca: *mut ListCell;
        let mut lcb: *mut ListCell;

        forboth!(lca, la, lcb, lb, {
            let va: c_int = *lfirst_int(lca);
            let vb: c_int = *lfirst_int(lcb);

            if va > vb {
                return 1;
            }
            if va < vb {
                return -1;
            }
        });
    }

    res
}

/*
 * Expand a groupingSets clause to a flat list of grouping sets.
 * The returned list is sorted by length, shortest sets first.
 *
 * This is mainly for the planner, but we use it here too to do
 * some consistency checks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expand_grouping_sets(
    groupingSets: *mut List,
    groupDistinct: bool,
    limit: c_int,
) -> *mut List {
    let mut expanded_groups: *mut List = NIL;
    let mut result: *mut List = NIL;
    let mut numsets: f64 = 1.0;
    let mut lc: *mut ListCell;

    if groupingSets == NIL {
        return NIL;
    }

    foreach!(lc, groupingSets, {
        #[allow(unused_assignments)]
        let mut current_result: *mut List = NIL;
        let gs: *mut GroupingSet = *lfirst(lc) as *mut GroupingSet;

        current_result = expand_groupingset_node(gs);

        Assert!(current_result != NIL);

        numsets *= list_length(current_result) as f64;

        if limit >= 0 && numsets > limit as f64 {
            return NIL;
        }

        expanded_groups = lappend(expanded_groups, current_result as *mut c_void);
    });

    /*
     * Do cartesian product between sublists of expanded_groups. While at it,
     * remove any duplicate elements from individual grouping sets (we must
     * NOT change the number of sets though)
     */

    foreach!(lc, *linitial(expanded_groups) as *mut List, {
        result = lappend(
            result,
            list_union_int(NIL, *lfirst(lc) as *const List) as *mut c_void,
        );
    });

    for_each_from!(lc, expanded_groups, 1, {
        let p: *mut List = *lfirst(lc) as *mut List;
        let mut new_result: *mut List = NIL;
        let mut lc2: *mut ListCell;

        foreach!(lc2, result, {
            let q: *mut List = *lfirst(lc2) as *mut List;
            let mut lc3: *mut ListCell;

            foreach!(lc3, p, {
                new_result = lappend(
                    new_result,
                    list_union_int(q, *lfirst(lc3) as *const List) as *mut c_void,
                );
            });
        });
        result = new_result;
    });

    /* Now sort the lists by length and deduplicate if necessary */
    if !groupDistinct || list_length(result) < 2 {
        list_sort(result, Some(cmp_list_len_asc));
    } else {
        let mut cell: *mut ListCell;
        let mut prev: *mut List;

        /* Sort each groupset individually */
        foreach!(cell, result, {
            list_sort(*lfirst(cell) as *mut List, Some(list_int_cmp));
        });

        /* Now sort the list of groupsets by length and contents */
        list_sort(result, Some(cmp_list_len_contents_asc));

        /* Finally, remove duplicates */
        prev = *linitial(result) as *mut List;
        for_each_from!(cell, result, 1, cell__state, {
            if equal(*lfirst(cell), prev as *const c_void) {
                result = foreach_delete_current!(result, cell__state);
            } else {
                prev = *lfirst(cell) as *mut List;
            }
        });
    }

    result
}

/*
 * get_aggregate_argtypes
 *	Identify the specific datatypes passed to an aggregate call.
 *
 * Given an Aggref, extract the actual datatypes of the input arguments.
 * The input datatypes are reported in a way that matches up with the
 * aggregate's declaration, ie, any ORDER BY columns attached to a plain
 * aggregate are ignored, but we report both direct and aggregated args of
 * an ordered-set aggregate.
 *
 * Datatypes are returned into inputTypes[], which must reference an array
 * of length FUNC_MAX_ARGS.
 *
 * The function result is the number of actual arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_aggregate_argtypes(
    aggref: *mut Aggref,
    inputTypes: *mut Oid,
) -> c_int {
    pg_func!(get_aggregate_argtypes);
    let mut numArguments: c_int = 0;
    let mut lc: *mut ListCell;

    /*
     * Check the number of arguments to protect fixed-size arrays in callers.
     *
     * Aggregates can have at most FUNC_MAX_ARGS-1 args (compare
     * AggregateCreate, whose error message we want to match).  Ordinarily
     * this would have been checked while creating the Aggref, but it's
     * possible that we are looking at a parsetree from a stored view that was
     * made by a server executable with a different value of FUNC_MAX_ARGS, or
     * an executable in which parse_func.c didn't enforce the correct limit.
     */
    if list_length((*aggref).aggargtypes) > FUNC_MAX_ARGS - 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg_plural!(
                "aggregates cannot have more than %d argument",
                "aggregates cannot have more than %d arguments",
                (FUNC_MAX_ARGS - 1) as c_ulong,
                FUNC_MAX_ARGS - 1
            )
        );
    }

    foreach!(lc, (*aggref).aggargtypes, {
        /* inputTypes[numArguments++] */
        *inputTypes.offset(numArguments as isize) = lfirst_oid(lc);
        numArguments += 1;
    });

    numArguments
}

/*
 * resolve_aggregate_transtype
 *	Identify the transition state value's datatype for an aggregate call.
 *
 * This function resolves a polymorphic aggregate's state datatype.
 * It must be passed the aggtranstype from the aggregate's catalog entry,
 * as well as the actual argument types extracted by get_aggregate_argtypes.
 * (We could fetch pg_aggregate.aggtranstype internally, but all existing
 * callers already have the value at hand, so we make them pass it.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resolve_aggregate_transtype(
    aggfuncid: Oid,
    mut aggtranstype: Oid,
    inputTypes: *mut Oid,
    numArguments: c_int,
) -> Oid {
    /* resolve actual type of transition state, if polymorphic */
    if IsPolymorphicType(aggtranstype) {
        /* have to fetch the agg's declared input types... */
        let mut declaredArgTypes: *mut Oid = null_mut(); /* filled in by get_func_signature */
        let mut agg_nargs: c_int = 0; /* filled in by get_func_signature */

        let _ = get_func_signature(aggfuncid, &raw mut declaredArgTypes, &raw mut agg_nargs);

        /*
         * VARIADIC ANY aggs could have more actual than declared args, but
         * such extra args can't affect polymorphic type resolution.
         */
        Assert!(agg_nargs <= numArguments);

        aggtranstype = enforce_generic_type_consistency(
            inputTypes,
            declaredArgTypes,
            agg_nargs,
            aggtranstype,
            false,
        );
        pfree(declaredArgTypes as *mut c_void);
    }
    aggtranstype
}

/*
 * agg_args_support_sendreceive
 *		Returns true if all non-byval types of aggref's args have send and
 *		receive functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn agg_args_support_sendreceive(aggref: *mut Aggref) -> bool {
    pg_func!(agg_args_support_sendreceive);
    let mut lc: *mut ListCell;

    foreach!(lc, (*aggref).args, {
        let typeTuple: HeapTuple;
        let pt: Form_pg_type;
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
        let type_: Oid = exprType((*tle).expr as *const Node);

        /*
         * RECORD is a special case: it has typsend/typreceive functions, but
         * record_recv only works if passed the correct typmod to identify the
         * specific anonymous record type.  array_agg_deserialize cannot do
         * that, so we have to disclaim support for the case.
         */
        if type_ == RECORDOID as Oid {
            return false;
        }

        typeTuple = SearchSysCache1(TYPEOID as c_int, ObjectIdGetDatum(type_));
        if !HeapTupleIsValid(typeTuple) {
            elog!(ERROR, "cache lookup failed for type %u", type_);
        }

        pt = GETSTRUCT(typeTuple) as Form_pg_type;

        if !(*pt).typbyval && (!OidIsValid((*pt).typsend) || !OidIsValid((*pt).typreceive)) {
            ReleaseSysCache(typeTuple);
            return false;
        }
        ReleaseSysCache(typeTuple);
    });
    true
}

/*
 * Create an expression tree for the transition function of an aggregate.
 * This is needed so that polymorphic functions can be used within an
 * aggregate --- without the expression tree, such functions would not know
 * the datatypes they are supposed to use.  (The trees will never actually
 * be executed, however, so we can skimp a bit on correctness.)
 *
 * agg_input_types and agg_state_type identifies the input types of the
 * aggregate.  These should be resolved to actual types (ie, none should
 * ever be ANYELEMENT etc).
 * agg_input_collation is the aggregate function's input collation.
 *
 * For an ordered-set aggregate, remember that agg_input_types describes
 * the direct arguments followed by the aggregated arguments.
 *
 * transfn_oid and invtransfn_oid identify the funcs to be called; the
 * latter may be InvalidOid, however if invtransfn_oid is set then
 * transfn_oid must also be set.
 *
 * transfn_oid may also be passed as the aggcombinefn when the *transfnexpr is
 * to be used for a combine aggregate phase.  We expect invtransfn_oid to be
 * InvalidOid in this case since there is no such thing as an inverse
 * combinefn.
 *
 * Pointers to the constructed trees are returned into *transfnexpr,
 * *invtransfnexpr. If there is no invtransfn, the respective pointer is set
 * to NULL.  Since use of the invtransfn is optional, NULL may be passed for
 * invtransfnexpr.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_aggregate_transfn_expr(
    agg_input_types: *mut Oid,
    agg_num_inputs: c_int,
    agg_num_direct_inputs: c_int,
    agg_variadic: bool,
    agg_state_type: Oid,
    agg_input_collation: Oid,
    transfn_oid: Oid,
    invtransfn_oid: Oid,
    transfnexpr: *mut *mut Expr,
    invtransfnexpr: *mut *mut Expr,
) {
    let mut args: *mut List;
    let mut fexpr: *mut FuncExpr;
    let mut i: c_int;

    /*
     * Build arg list to use in the transfn FuncExpr node.
     */
    args = list_make1(make_agg_arg(agg_state_type, agg_input_collation));

    i = agg_num_direct_inputs;
    while i < agg_num_inputs {
        args = lappend(
            args,
            make_agg_arg(*agg_input_types.offset(i as isize), agg_input_collation) as *mut c_void,
        );
        i += 1;
    }

    fexpr = makeFuncExpr(
        transfn_oid,
        agg_state_type,
        args,
        InvalidOid,
        agg_input_collation,
        COERCE_EXPLICIT_CALL,
    );
    (*fexpr).funcvariadic = agg_variadic;
    *transfnexpr = fexpr as *mut Expr;

    /*
     * Build invtransfn expression if requested, with same args as transfn
     */
    if !invtransfnexpr.is_null() {
        if OidIsValid(invtransfn_oid) {
            fexpr = makeFuncExpr(
                invtransfn_oid,
                agg_state_type,
                args,
                InvalidOid,
                agg_input_collation,
                COERCE_EXPLICIT_CALL,
            );
            (*fexpr).funcvariadic = agg_variadic;
            *invtransfnexpr = fexpr as *mut Expr;
        } else {
            *invtransfnexpr = null_mut();
        }
    }
}

/*
 * Like build_aggregate_transfn_expr, but creates an expression tree for the
 * serialization function of an aggregate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_aggregate_serialfn_expr(
    serialfn_oid: Oid,
    serialfnexpr: *mut *mut Expr,
) {
    let args: *mut List;
    let fexpr: *mut FuncExpr;

    /* serialfn always takes INTERNAL and returns BYTEA */
    args = list_make1(make_agg_arg(INTERNALOID as Oid, InvalidOid));

    fexpr = makeFuncExpr(
        serialfn_oid,
        BYTEAOID as Oid,
        args,
        InvalidOid,
        InvalidOid,
        COERCE_EXPLICIT_CALL,
    );
    *serialfnexpr = fexpr as *mut Expr;
}

/*
 * Like build_aggregate_transfn_expr, but creates an expression tree for the
 * deserialization function of an aggregate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_aggregate_deserialfn_expr(
    deserialfn_oid: Oid,
    deserialfnexpr: *mut *mut Expr,
) {
    let args: *mut List;
    let fexpr: *mut FuncExpr;

    /* deserialfn always takes BYTEA, INTERNAL and returns INTERNAL */
    args = list_make2(
        make_agg_arg(BYTEAOID as Oid, InvalidOid),
        make_agg_arg(INTERNALOID as Oid, InvalidOid),
    );

    fexpr = makeFuncExpr(
        deserialfn_oid,
        INTERNALOID as Oid,
        args,
        InvalidOid,
        InvalidOid,
        COERCE_EXPLICIT_CALL,
    );
    *deserialfnexpr = fexpr as *mut Expr;
}

/*
 * Like build_aggregate_transfn_expr, but creates an expression tree for the
 * final function of an aggregate, rather than the transition function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_aggregate_finalfn_expr(
    agg_input_types: *mut Oid,
    num_finalfn_inputs: c_int,
    agg_state_type: Oid,
    agg_result_type: Oid,
    agg_input_collation: Oid,
    finalfn_oid: Oid,
    finalfnexpr: *mut *mut Expr,
) {
    let mut args: *mut List;
    let mut i: c_int;

    /*
     * Build expr tree for final function
     */
    args = list_make1(make_agg_arg(agg_state_type, agg_input_collation));

    /* finalfn may take additional args, which match agg's input types */
    i = 0;
    while i < num_finalfn_inputs - 1 {
        args = lappend(
            args,
            make_agg_arg(*agg_input_types.offset(i as isize), agg_input_collation) as *mut c_void,
        );
        i += 1;
    }

    *finalfnexpr = makeFuncExpr(
        finalfn_oid,
        agg_result_type,
        args,
        InvalidOid,
        agg_input_collation,
        COERCE_EXPLICIT_CALL,
    ) as *mut Expr;
    /* finalfn is currently never treated as variadic */
}

/*
 * Convenience function to build dummy argument expressions for aggregates.
 *
 * We really only care that an aggregate support function can discover its
 * actual argument types at runtime using get_fn_expr_argtype(), so it's okay
 * to use Param nodes that don't correspond to any real Param.
 */
unsafe fn make_agg_arg(argtype: Oid, argcollation: Oid) -> *mut Node {
    let argp: *mut Param = makeNode::<Param>(T_Param);

    (*argp).paramkind = PARAM_EXEC;
    (*argp).paramid = -1;
    (*argp).paramtype = argtype;
    (*argp).paramtypmod = -1;
    (*argp).paramcollid = argcollation;
    (*argp).location = -1;
    argp as *mut Node
}
