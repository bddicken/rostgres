/*-------------------------------------------------------------------------
 *
 * relnode.rs
 *	  Relation-node lookup/construction routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/relnode.rs
 *
 * Ported from relnode.c.
 *
 * Port notes.
 *
 * The palloc'd per-RTE arrays of PlannerInfo (simple_rel_array,
 * simple_rte_array, append_rel_array), a rel's attr_needed and attr_widths,
 * and the partition-key arrays of PartitionScheme and RelOptInfo are indexed
 * through raw pointers, as the C does; so is the fixed-size upper_rels array
 * and the local pk_known_equal array, whose index no test in the function
 * bounds.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{UINT_MAX, memcpy, memset};
use pg_sys::*;

pg_check_decl!(setup_simple_rel_arrays(_));
pg_check_decl!(expand_planner_arrays(_, _));
pg_check_decl!(build_simple_rel(_, _, _));
pg_check_decl!(build_simple_grouped_rel(_, _));
pg_check_decl!(build_grouped_rel(_, _));
pg_check_decl!(find_base_rel(_, _));
pg_check_decl!(find_base_rel_noerr(_, _));
pg_check_decl!(find_base_rel_ignore_join(_, _));
pg_check_decl!(find_join_rel(_, _));
pg_check_decl!(build_join_rel(_, _, _, _, _, _, _));
pg_check_decl!(build_child_join_rel(_, _, _, _, _, _, _, _));
pg_check_decl!(min_join_parameterization(_, _, _, _));
pg_check_decl!(fetch_upper_rel(_, _, _));
pg_check_decl!(find_childrel_parents(_, _));
pg_check_decl!(get_baserel_parampathinfo(_, _, _));
pg_check_decl!(get_joinrel_parampathinfo(_, _, _, _, _, _, _));
pg_check_decl!(get_appendrel_parampathinfo(_, _));
pg_check_decl!(get_wrapper_parampathinfo(_));
pg_check_decl!(find_param_path_info(_, _));
pg_check_decl!(get_param_path_clause_serials(_));
pg_check_decl!(create_rel_agg_info(_, _, _));

#[repr(C)]
struct JoinHashEntry {
    join_relids: Relids, /* hash key --- MUST BE FIRST */
    join_rel: *mut RelOptInfo,
}

/* the layout of the C's struct, from a C program built against its headers */
const _: () = {
    assert!(size_of::<JoinHashEntry>() == 16);
    assert!(offset_of!(JoinHashEntry, join_relids) == 0);
    assert!(offset_of!(JoinHashEntry, join_rel) == 8);
};

/* Hook for plugins to get control in build_simple_rel() */
#[unsafe(no_mangle)]
pub static mut build_simple_rel_hook: build_simple_rel_hook_type = None;

/* Hook for plugins to get control during joinrel setup */
#[unsafe(no_mangle)]
pub static mut joinrel_setup_hook: joinrel_setup_hook_type = None;

/* the hook variables have the types optimizer/pathnode.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut build_simple_rel_hook_type; 2] = [
            &raw mut pg_sys::build_simple_rel_hook,
            &raw mut build_simple_rel_hook,
        ];
        let _: [*mut joinrel_setup_hook_type; 2] = [
            &raw mut pg_sys::joinrel_setup_hook,
            &raw mut joinrel_setup_hook,
        ];
    }
};

/*
 * setup_simple_rel_arrays
 *	  Prepare the arrays we use for quickly accessing base relations
 *	  and AppendRelInfos.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setup_simple_rel_arrays(root: *mut PlannerInfo) {
    pg_func!(setup_simple_rel_arrays);
    let size: c_int;
    let mut rti: Index;
    let mut lc: *mut ListCell;

    /* Arrays are accessed using RT indexes (1..N) */
    size = list_length((*(*root).parse).rtable) + 1;
    (*root).simple_rel_array_size = size;

    /*
     * simple_rel_array is initialized to all NULLs, since no RelOptInfos
     * exist yet.  It'll be filled by later calls to build_simple_rel().
     */
    (*root).simple_rel_array = palloc0_array::<*mut RelOptInfo>(size as Size);

    /* simple_rte_array is an array equivalent of the rtable list */
    (*root).simple_rte_array = palloc0_array::<*mut RangeTblEntry>(size as Size);
    rti = 1;
    foreach!(lc, (*(*root).parse).rtable, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;

        *(*root).simple_rte_array.add(rti as usize) = rte;
        rti += 1;
    });

    /* append_rel_array is not needed if there are no AppendRelInfos */
    if (*root).append_rel_list == NIL {
        (*root).append_rel_array = null_mut();
        return;
    }

    (*root).append_rel_array = palloc0_array::<*mut AppendRelInfo>(size as Size);

    /*
     * append_rel_array is filled with any already-existing AppendRelInfos,
     * which currently could only come from UNION ALL flattening.  We might
     * add more later during inheritance expansion, but it's the
     * responsibility of the expansion code to update the array properly.
     */
    foreach!(lc, (*root).append_rel_list, {
        let appinfo: *mut AppendRelInfo = lfirst_node::<AppendRelInfo>(T_AppendRelInfo, lc);
        let child_relid: c_int = (*appinfo).child_relid as c_int;

        /* Sanity check */
        Assert!(child_relid < size);

        if !(*(*root).append_rel_array.offset(child_relid as isize)).is_null() {
            elog!(ERROR, "child relation already exists");
        }

        *(*root).append_rel_array.offset(child_relid as isize) = appinfo;
    });
}

/*
 * expand_planner_arrays
 *		Expand the PlannerInfo's per-RTE arrays by add_size members
 *		and initialize the newly added entries to NULLs
 *
 * Note: this causes the append_rel_array to become allocated even if
 * it was not before.  This is okay for current uses, because we only call
 * this when adding child relations, which always have AppendRelInfos.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expand_planner_arrays(root: *mut PlannerInfo, add_size: c_int) {
    let new_size: c_int;

    Assert!(add_size > 0);

    new_size = (*root).simple_rel_array_size.wrapping_add(add_size);

    (*root).simple_rel_array = repalloc0_array::<*mut RelOptInfo>(
        (*root).simple_rel_array,
        (*root).simple_rel_array_size as Size,
        new_size as Size,
    );

    (*root).simple_rte_array = repalloc0_array::<*mut RangeTblEntry>(
        (*root).simple_rte_array,
        (*root).simple_rel_array_size as Size,
        new_size as Size,
    );

    if !(*root).append_rel_array.is_null() {
        (*root).append_rel_array = repalloc0_array::<*mut AppendRelInfo>(
            (*root).append_rel_array,
            (*root).simple_rel_array_size as Size,
            new_size as Size,
        );
    } else {
        (*root).append_rel_array = palloc0_array::<*mut AppendRelInfo>(new_size as Size);
    }

    (*root).simple_rel_array_size = new_size;
}

/*
 * build_simple_rel
 *	  Construct a new RelOptInfo for a base relation or 'other' relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_simple_rel(
    root: *mut PlannerInfo,
    relid: c_int,
    parent: *mut RelOptInfo,
) -> *mut RelOptInfo {
    pg_func!(build_simple_rel);
    let rel: *mut RelOptInfo;
    let rte: *mut RangeTblEntry;

    /* Rel should not exist already */
    Assert!(relid > 0 && relid < (*root).simple_rel_array_size);
    if !(*(*root).simple_rel_array.offset(relid as isize)).is_null() {
        elog!(ERROR, "rel %d already exists", relid);
    }

    /* Fetch RTE for relation */
    rte = *(*root).simple_rte_array.offset(relid as isize);
    Assert!(!rte.is_null());

    rel = makeNode::<RelOptInfo>(T_RelOptInfo);
    (*rel).reloptkind = if !parent.is_null() {
        RELOPT_OTHER_MEMBER_REL
    } else {
        RELOPT_BASEREL
    };
    (*rel).relids = bms_make_singleton(relid);
    (*rel).rows = 0.0;
    /* cheap startup cost is interesting iff not all tuples to be retrieved */
    (*rel).consider_startup = (*root).tuple_fraction > 0.0;
    (*rel).consider_param_startup = false; /* might get changed later */
    (*rel).consider_parallel = false; /* might get changed later */
    (*rel).pgs_mask = (*(*root).glob).default_pgs_mask;
    (*rel).reltarget = create_empty_pathtarget();
    (*rel).pathlist = NIL;
    (*rel).ppilist = NIL;
    (*rel).partial_pathlist = NIL;
    (*rel).cheapest_startup_path = null_mut();
    (*rel).cheapest_total_path = null_mut();
    (*rel).cheapest_parameterized_paths = NIL;
    (*rel).relid = relid as Index;
    (*rel).rtekind = (*rte).rtekind;
    /* min_attr, max_attr, attr_needed, attr_widths are set below */
    (*rel).notnullattnums = null_mut();
    (*rel).lateral_vars = NIL;
    (*rel).indexlist = NIL;
    (*rel).statlist = NIL;
    (*rel).pages = 0;
    (*rel).tuples = 0.0;
    (*rel).allvisfrac = 0.0;
    (*rel).eclass_indexes = null_mut();
    (*rel).subroot = null_mut();
    (*rel).subplan_params = NIL;
    (*rel).rel_parallel_workers = -1; /* set up in get_relation_info */
    (*rel).amflags = 0;
    (*rel).serverid = InvalidOid;
    if (*rte).rtekind == RTE_RELATION {
        Assert!(
            parent.is_null()
                || (*parent).rtekind == RTE_RELATION
                || (*parent).rtekind == RTE_SUBQUERY
        );

        /*
         * For any RELATION rte, we need a userid with which to check
         * permission access. Baserels simply use their own
         * RTEPermissionInfo's checkAsUser.
         *
         * For otherrels normally there's no RTEPermissionInfo, so we use the
         * parent's, which normally has one. The exceptional case is that the
         * parent is a subquery, in which case the otherrel will have its own.
         */
        if (*rel).reloptkind == RELOPT_BASEREL
            || ((*rel).reloptkind == RELOPT_OTHER_MEMBER_REL && (*parent).rtekind == RTE_SUBQUERY)
        {
            let perminfo: *mut RTEPermissionInfo;

            perminfo = getRTEPermissionInfo((*(*root).parse).rteperminfos, rte);
            (*rel).userid = (*perminfo).checkAsUser;
        } else {
            (*rel).userid = (*parent).userid;
        }
    } else {
        (*rel).userid = InvalidOid;
    }
    (*rel).useridiscurrent = false;
    (*rel).fdwroutine = null_mut();
    (*rel).fdw_private = null_mut();
    (*rel).unique_for_rels = NIL;
    (*rel).non_unique_for_rels = NIL;
    (*rel).unique_rel = null_mut();
    (*rel).unique_pathkeys = NIL;
    (*rel).unique_groupclause = NIL;
    (*rel).baserestrictinfo = NIL;
    (*rel).baserestrictcost.startup = 0.0;
    (*rel).baserestrictcost.per_tuple = 0.0;
    (*rel).baserestrict_min_security = UINT_MAX;
    (*rel).joininfo = NIL;
    (*rel).has_eclass_joins = false;
    (*rel).consider_partitionwise_join = false; /* might get changed later */
    (*rel).agg_info = null_mut();
    (*rel).grouped_rel = null_mut();
    (*rel).part_scheme = null_mut();
    (*rel).nparts = -1;
    (*rel).boundinfo = null_mut();
    (*rel).partbounds_merged = false;
    (*rel).partition_qual = NIL;
    (*rel).part_rels = null_mut();
    (*rel).live_parts = null_mut();
    (*rel).all_partrels = null_mut();
    (*rel).partexprs = null_mut();
    (*rel).nullable_partexprs = null_mut();

    /*
     * Pass assorted information down the inheritance hierarchy.
     */
    if !parent.is_null() {
        /* We keep back-links to immediate parent and topmost parent. */
        (*rel).parent = parent;
        (*rel).top_parent = if !(*parent).top_parent.is_null() {
            (*parent).top_parent
        } else {
            parent
        };
        (*rel).top_parent_relids = (*(*rel).top_parent).relids;

        /*
         * A child rel is below the same outer joins as its parent.  (We
         * presume this info was already calculated for the parent.)
         */
        (*rel).nulling_relids = (*parent).nulling_relids;

        /*
         * Also propagate lateral-reference information from appendrel parent
         * rels to their child rels.  We intentionally give each child rel the
         * same minimum parameterization, even though it's quite possible that
         * some don't reference all the lateral rels.  This is because any
         * append path for the parent will have to have the same
         * parameterization for every child anyway, and there's no value in
         * forcing extra reparameterize_path() calls.  Similarly, a lateral
         * reference to the parent prevents use of otherwise-movable join rels
         * for each child.
         *
         * It's possible for child rels to have their own children, in which
         * case the topmost parent's lateral info propagates all the way down.
         */
        (*rel).direct_lateral_relids = (*parent).direct_lateral_relids;
        (*rel).lateral_relids = (*parent).lateral_relids;
        (*rel).lateral_referencers = (*parent).lateral_referencers;
    } else {
        (*rel).parent = null_mut();
        (*rel).top_parent = null_mut();
        (*rel).top_parent_relids = null_mut();
        (*rel).nulling_relids = null_mut();
        (*rel).direct_lateral_relids = null_mut();
        (*rel).lateral_relids = null_mut();
        (*rel).lateral_referencers = null_mut();
    }

    /* Check type of rtable entry */
    match (*rte).rtekind {
        RTE_RELATION => {
            /* Table --- retrieve statistics from the system catalogs */
            get_relation_info(root, (*rte).relid, (*rte).inh, rel);
        }
        RTE_SUBQUERY | RTE_FUNCTION | RTE_TABLEFUNC | RTE_VALUES | RTE_CTE
        | RTE_NAMEDTUPLESTORE => {
            /*
             * Subquery, function, tablefunc, values list, CTE, or ENR --- set
             * up attr range and arrays
             *
             * Note: 0 is included in range to support whole-row Vars
             */
            (*rel).min_attr = 0;
            (*rel).max_attr = list_length((*(*rte).eref).colnames) as AttrNumber;
            (*rel).attr_needed = palloc0_array::<Relids>(
                ((*rel).max_attr as c_int - (*rel).min_attr as c_int + 1) as Size,
            );
            (*rel).attr_widths = palloc0_array::<int32>(
                ((*rel).max_attr as c_int - (*rel).min_attr as c_int + 1) as Size,
            );
        }
        RTE_RESULT => {
            /* RTE_RESULT has no columns, nor could it have whole-row Var */
            (*rel).min_attr = 0;
            (*rel).max_attr = -1;
            (*rel).attr_needed = null_mut();
            (*rel).attr_widths = null_mut();
        }
        _ => {
            elog!(ERROR, "unrecognized RTE kind: %d", (*rte).rtekind as c_int);
        }
    }

    /*
     * Allow a plugin to editorialize on the new RelOptInfo. This could
     * involve editorializing on the information which get_relation_info
     * obtained from the catalogs, such as altering the assumed relation size,
     * removing an index, or adding a hypothetical index to the indexlist.
     *
     * An extension can also modify rel->pgs_mask here to control path
     * generation.
     */
    if let Some(hook) = build_simple_rel_hook {
        hook(root, rel, rte);
    }

    /*
     * Apply the parent's quals to the child, with appropriate substitution of
     * variables.  If any resulting clause is reduced to constant FALSE or
     * NULL, apply_child_basequals returns false to indicate that scanning
     * this relation won't yield any rows.  In this case, we mark the child as
     * dummy right away.  (We must do this immediately so that pruning works
     * correctly when recursing in expand_partitioned_rtentry.)
     */
    if !parent.is_null() {
        let appinfo: *mut AppendRelInfo = *(*root).append_rel_array.offset(relid as isize);

        Assert!(!appinfo.is_null());
        if !apply_child_basequals(root, parent, rel, rte, appinfo) {
            /*
             * A restriction clause reduced to constant FALSE or NULL after
             * substitution.  Mark the child as dummy so that it need not be
             * scanned.
             */
            mark_dummy_rel(rel);
        }
    }

    /* Save the finished struct in the query's simple_rel_array */
    *(*root).simple_rel_array.offset(relid as isize) = rel;

    rel
}

/*
 * build_simple_grouped_rel
 *	  Construct a new RelOptInfo representing a grouped version of the input
 *	  simple relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_simple_grouped_rel(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
) -> *mut RelOptInfo {
    let grouped_rel: *mut RelOptInfo;
    let agg_info: *mut RelAggInfo;

    /*
     * We should have available aggregate expressions and grouping
     * expressions, otherwise we cannot reach here.
     */
    Assert!((*root).agg_clause_list != NIL);
    Assert!((*root).group_expr_list != NIL);

    /* nothing to do for dummy rel */
    if IS_DUMMY_REL(rel) {
        return null_mut();
    }

    /*
     * Prepare the information needed to create grouped paths for this simple
     * relation.
     */
    agg_info = create_rel_agg_info(root, rel, true);
    if agg_info.is_null() {
        return null_mut();
    }

    /*
     * If grouped paths for the given simple relation are not considered
     * useful, skip building the grouped relation.
     */
    if !(*agg_info).agg_useful {
        return null_mut();
    }

    /* Track the set of relids at which partial aggregation is applied */
    (*agg_info).apply_agg_at = bms_copy((*rel).relids);

    /* build the grouped relation */
    grouped_rel = build_grouped_rel(root, rel);
    (*grouped_rel).reltarget = (*agg_info).target;
    (*grouped_rel).rows = (*agg_info).grouped_rows;
    (*grouped_rel).agg_info = agg_info;

    (*rel).grouped_rel = grouped_rel;

    grouped_rel
}

/*
 * build_grouped_rel
 *	  Build a grouped relation by flat copying the input relation and resetting
 *	  the necessary fields.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_grouped_rel(
    _root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
) -> *mut RelOptInfo {
    let grouped_rel: *mut RelOptInfo;

    grouped_rel = makeNode::<RelOptInfo>(T_RelOptInfo);
    memcpy(
        grouped_rel as *mut c_void,
        rel as *const c_void,
        size_of::<RelOptInfo>(),
    );

    /*
     * clear path info
     */
    (*grouped_rel).pathlist = NIL;
    (*grouped_rel).ppilist = NIL;
    (*grouped_rel).partial_pathlist = NIL;
    (*grouped_rel).cheapest_startup_path = null_mut();
    (*grouped_rel).cheapest_total_path = null_mut();
    (*grouped_rel).cheapest_parameterized_paths = NIL;

    /*
     * clear partition info
     */
    (*grouped_rel).part_scheme = null_mut();
    (*grouped_rel).nparts = -1;
    (*grouped_rel).boundinfo = null_mut();
    (*grouped_rel).partbounds_merged = false;
    (*grouped_rel).partition_qual = NIL;
    (*grouped_rel).part_rels = null_mut();
    (*grouped_rel).live_parts = null_mut();
    (*grouped_rel).all_partrels = null_mut();
    (*grouped_rel).partexprs = null_mut();
    (*grouped_rel).nullable_partexprs = null_mut();
    (*grouped_rel).consider_partitionwise_join = false;

    /*
     * clear FDW info; FDWs don't know how to handle grouped relations
     */
    (*grouped_rel).serverid = InvalidOid;
    (*grouped_rel).fdwroutine = null_mut();
    (*grouped_rel).fdw_private = null_mut();

    /*
     * clear size estimates
     */
    (*grouped_rel).rows = 0.0;

    grouped_rel
}

/*
 * find_base_rel
 *	  Find a base or otherrel relation entry, which must already exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_base_rel(root: *mut PlannerInfo, relid: c_int) -> *mut RelOptInfo {
    pg_func!(find_base_rel);
    let rel: *mut RelOptInfo;

    /* use an unsigned comparison to prevent negative array element access */
    if (relid as uint32) < ((*root).simple_rel_array_size as uint32) {
        rel = *(*root).simple_rel_array.offset(relid as isize);
        if !rel.is_null() {
            return rel;
        }
    }

    elog!(ERROR, "no relation entry for relid %d", relid);

    /* return NULL;  keep compiler quiet */
}

/*
 * find_base_rel_noerr
 *	  Find a base or otherrel relation entry, returning NULL if there's none
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_base_rel_noerr(
    root: *mut PlannerInfo,
    relid: c_int,
) -> *mut RelOptInfo {
    /* use an unsigned comparison to prevent negative array element access */
    if (relid as uint32) < ((*root).simple_rel_array_size as uint32) {
        return *(*root).simple_rel_array.offset(relid as isize);
    }
    null_mut()
}

/*
 * find_base_rel_ignore_join
 *	  Find a base or otherrel relation entry, which must already exist.
 *
 * Unlike find_base_rel, if relid references an outer join then this
 * will return NULL rather than raising an error.  This is convenient
 * for callers that must deal with relid sets including both base and
 * outer joins.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_base_rel_ignore_join(
    root: *mut PlannerInfo,
    relid: c_int,
) -> *mut RelOptInfo {
    pg_func!(find_base_rel_ignore_join);
    /* use an unsigned comparison to prevent negative array element access */
    if (relid as uint32) < ((*root).simple_rel_array_size as uint32) {
        let rel: *mut RelOptInfo;
        let rte: *mut RangeTblEntry;

        rel = *(*root).simple_rel_array.offset(relid as isize);
        if !rel.is_null() {
            return rel;
        }

        /*
         * We could just return NULL here, but for debugging purposes it seems
         * best to actually verify that the relid is an outer join and not
         * something weird.
         */
        rte = *(*root).simple_rte_array.offset(relid as isize);
        if !rte.is_null() && (*rte).rtekind == RTE_JOIN && (*rte).jointype != JOIN_INNER {
            return null_mut();
        }
    }

    elog!(ERROR, "no relation entry for relid %d", relid);

    /* return NULL;  keep compiler quiet */
}

/*
 * build_join_rel_hash
 *	  Construct the auxiliary hash table for join relations.
 */
unsafe fn build_join_rel_hash(root: *mut PlannerInfo) {
    let hashtab: *mut HTAB;
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut l: *mut ListCell;

    /* Create the hash table */
    (*hash_ctl.as_mut_ptr()).keysize = size_of::<Relids>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<JoinHashEntry>();
    (*hash_ctl.as_mut_ptr()).hash = Some(bitmap_hash);
    (*hash_ctl.as_mut_ptr()).match_ = Some(bitmap_match);
    (*hash_ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;
    hashtab = hash_create(
        c"JoinRelHashTable".as_ptr(),
        256,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_FUNCTION | HASH_COMPARE | HASH_CONTEXT,
    );

    /* Insert all the already-existing joinrels */
    foreach!(l, (*root).join_rel_list, {
        let rel: *mut RelOptInfo = *lfirst(l) as *mut RelOptInfo;
        let hentry: *mut JoinHashEntry;
        let mut found: bool = false;

        hentry = hash_search(
            hashtab,
            (&raw mut (*rel).relids) as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut JoinHashEntry;
        Assert!(!found);
        (*hentry).join_rel = rel;
    });

    (*root).join_rel_hash = hashtab;
}

/*
 * find_join_rel
 *	  Returns relation entry corresponding to 'relids' (a set of RT indexes),
 *	  or NULL if none exists.  This is for join relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_join_rel(root: *mut PlannerInfo, relids: Relids) -> *mut RelOptInfo {
    /*
     * Switch to using hash lookup when list grows "too long".  The threshold
     * is arbitrary and is known only here.
     */
    if (*root).join_rel_hash.is_null() && list_length((*root).join_rel_list) > 32 {
        build_join_rel_hash(root);
    }

    /*
     * Use either hashtable lookup or linear search, as appropriate.
     *
     * Note: the seemingly redundant hashkey variable is used to avoid taking
     * the address of relids; unless the compiler is exceedingly smart, doing
     * so would force relids out of a register and thus probably slow down the
     * list-search case.
     */
    if !(*root).join_rel_hash.is_null() {
        let hashkey: Relids = relids;
        let hentry: *mut JoinHashEntry;

        hentry = hash_search(
            (*root).join_rel_hash,
            (&raw const hashkey) as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as *mut JoinHashEntry;
        if !hentry.is_null() {
            return (*hentry).join_rel;
        }
    } else {
        let mut l: *mut ListCell;

        foreach!(l, (*root).join_rel_list, {
            let rel: *mut RelOptInfo = *lfirst(l) as *mut RelOptInfo;

            if bms_equal((*rel).relids, relids) {
                return rel;
            }
        });
    }

    null_mut()
}

/*
 * set_foreign_rel_properties
 *		Set up foreign-join fields if outer and inner relation are foreign
 *		tables (or joins) belonging to the same server and assigned to the same
 *		user to check access permissions as.
 *
 * In addition to an exact match of userid, we allow the case where one side
 * has zero userid (implying current user) and the other side has explicit
 * userid that happens to equal the current user; but in that case, pushdown of
 * the join is only valid for the current user.  The useridiscurrent field
 * records whether we had to make such an assumption for this join or any
 * sub-join.
 *
 * Otherwise these fields are left invalid, so GetForeignJoinPaths will not be
 * called for the join relation.
 */
unsafe fn set_foreign_rel_properties(
    joinrel: *mut RelOptInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
) {
    if OidIsValid((*outer_rel).serverid) && (*inner_rel).serverid == (*outer_rel).serverid {
        if (*inner_rel).userid == (*outer_rel).userid {
            (*joinrel).serverid = (*outer_rel).serverid;
            (*joinrel).userid = (*outer_rel).userid;
            (*joinrel).useridiscurrent =
                (*outer_rel).useridiscurrent || (*inner_rel).useridiscurrent;
            (*joinrel).fdwroutine = (*outer_rel).fdwroutine;
        } else if !OidIsValid((*inner_rel).userid) && (*outer_rel).userid == GetUserId() {
            (*joinrel).serverid = (*outer_rel).serverid;
            (*joinrel).userid = (*outer_rel).userid;
            (*joinrel).useridiscurrent = true;
            (*joinrel).fdwroutine = (*outer_rel).fdwroutine;
        } else if !OidIsValid((*outer_rel).userid) && (*inner_rel).userid == GetUserId() {
            (*joinrel).serverid = (*outer_rel).serverid;
            (*joinrel).userid = (*inner_rel).userid;
            (*joinrel).useridiscurrent = true;
            (*joinrel).fdwroutine = (*outer_rel).fdwroutine;
        }
    }
}

/*
 * add_join_rel
 *		Add given join relation to the list of join relations in the given
 *		PlannerInfo. Also add it to the auxiliary hashtable if there is one.
 */
unsafe fn add_join_rel(root: *mut PlannerInfo, joinrel: *mut RelOptInfo) {
    /* GEQO requires us to append the new joinrel to the end of the list! */
    (*root).join_rel_list = lappend((*root).join_rel_list, joinrel as *mut c_void);

    /* store it into the auxiliary hashtable if there is one. */
    if !(*root).join_rel_hash.is_null() {
        let hentry: *mut JoinHashEntry;
        let mut found: bool = false;

        hentry = hash_search(
            (*root).join_rel_hash,
            (&raw mut (*joinrel).relids) as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut JoinHashEntry;
        Assert!(!found);
        (*hentry).join_rel = joinrel;
    }
}

/*
 * build_join_rel
 *	  Returns relation entry corresponding to the union of two given rels,
 *	  creating a new relation entry if none already exists.
 *
 * 'joinrelids' is the Relids set that uniquely identifies the join
 * 'outer_rel' and 'inner_rel' are relation nodes for the relations to be
 *		joined
 * 'sjinfo': join context info
 * 'pushed_down_joins': any pushed-down outer joins that are now completed
 * 'restrictlist_ptr': result variable.  If not NULL, *restrictlist_ptr
 *		receives the list of RestrictInfo nodes that apply to this
 *		particular pair of joinable relations.
 *
 * restrictlist_ptr makes the routine's API a little grotty, but it saves
 * duplicated calculation of the restrictlist...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_join_rel(
    root: *mut PlannerInfo,
    joinrelids: Relids,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
    sjinfo: *mut SpecialJoinInfo,
    pushed_down_joins: *mut List,
    restrictlist_ptr: *mut *mut List,
) -> *mut RelOptInfo {
    let mut joinrel: *mut RelOptInfo;
    let restrictlist: *mut List;

    /* This function should be used only for join between parents. */
    Assert!(!IS_OTHER_REL(outer_rel) && !IS_OTHER_REL(inner_rel));

    /*
     * See if we already have a joinrel for this set of base rels.
     */
    joinrel = find_join_rel(root, joinrelids);

    if !joinrel.is_null() {
        /*
         * Yes, so we only need to figure the restrictlist for this particular
         * pair of component relations.
         */
        if !restrictlist_ptr.is_null() {
            *restrictlist_ptr =
                build_joinrel_restrictlist(root, joinrel, outer_rel, inner_rel, sjinfo);
        }
        return joinrel;
    }

    /*
     * Nope, so make one.
     */
    joinrel = makeNode::<RelOptInfo>(T_RelOptInfo);
    (*joinrel).reloptkind = RELOPT_JOINREL;
    (*joinrel).relids = bms_copy(joinrelids);
    (*joinrel).rows = 0.0;
    /* cheap startup cost is interesting iff not all tuples to be retrieved */
    (*joinrel).consider_startup = (*root).tuple_fraction > 0.0;
    (*joinrel).consider_param_startup = false;
    (*joinrel).consider_parallel = false;
    (*joinrel).pgs_mask = (*(*root).glob).default_pgs_mask;
    (*joinrel).reltarget = create_empty_pathtarget();
    (*joinrel).pathlist = NIL;
    (*joinrel).ppilist = NIL;
    (*joinrel).partial_pathlist = NIL;
    (*joinrel).cheapest_startup_path = null_mut();
    (*joinrel).cheapest_total_path = null_mut();
    (*joinrel).cheapest_parameterized_paths = NIL;
    /* init direct_lateral_relids from children; we'll finish it up below */
    (*joinrel).direct_lateral_relids = bms_union(
        (*outer_rel).direct_lateral_relids,
        (*inner_rel).direct_lateral_relids,
    );
    (*joinrel).lateral_relids =
        min_join_parameterization(root, (*joinrel).relids, outer_rel, inner_rel);
    (*joinrel).relid = 0; /* indicates not a baserel */
    (*joinrel).rtekind = RTE_JOIN;
    (*joinrel).min_attr = 0;
    (*joinrel).max_attr = 0;
    (*joinrel).attr_needed = null_mut();
    (*joinrel).attr_widths = null_mut();
    (*joinrel).notnullattnums = null_mut();
    (*joinrel).nulling_relids = null_mut();
    (*joinrel).lateral_vars = NIL;
    (*joinrel).lateral_referencers = null_mut();
    (*joinrel).indexlist = NIL;
    (*joinrel).statlist = NIL;
    (*joinrel).pages = 0;
    (*joinrel).tuples = 0.0;
    (*joinrel).allvisfrac = 0.0;
    (*joinrel).eclass_indexes = null_mut();
    (*joinrel).subroot = null_mut();
    (*joinrel).subplan_params = NIL;
    (*joinrel).rel_parallel_workers = -1;
    (*joinrel).amflags = 0;
    (*joinrel).serverid = InvalidOid;
    (*joinrel).userid = InvalidOid;
    (*joinrel).useridiscurrent = false;
    (*joinrel).fdwroutine = null_mut();
    (*joinrel).fdw_private = null_mut();
    (*joinrel).unique_for_rels = NIL;
    (*joinrel).non_unique_for_rels = NIL;
    (*joinrel).unique_rel = null_mut();
    (*joinrel).unique_pathkeys = NIL;
    (*joinrel).unique_groupclause = NIL;
    (*joinrel).baserestrictinfo = NIL;
    (*joinrel).baserestrictcost.startup = 0.0;
    (*joinrel).baserestrictcost.per_tuple = 0.0;
    (*joinrel).baserestrict_min_security = UINT_MAX;
    (*joinrel).joininfo = NIL;
    (*joinrel).has_eclass_joins = false;
    (*joinrel).consider_partitionwise_join = false; /* might get changed later */
    (*joinrel).agg_info = null_mut();
    (*joinrel).grouped_rel = null_mut();
    (*joinrel).parent = null_mut();
    (*joinrel).top_parent = null_mut();
    (*joinrel).top_parent_relids = null_mut();
    (*joinrel).part_scheme = null_mut();
    (*joinrel).nparts = -1;
    (*joinrel).boundinfo = null_mut();
    (*joinrel).partbounds_merged = false;
    (*joinrel).partition_qual = NIL;
    (*joinrel).part_rels = null_mut();
    (*joinrel).live_parts = null_mut();
    (*joinrel).all_partrels = null_mut();
    (*joinrel).partexprs = null_mut();
    (*joinrel).nullable_partexprs = null_mut();

    /* Compute information relevant to the foreign relations. */
    set_foreign_rel_properties(joinrel, outer_rel, inner_rel);

    /*
     * Fill the joinrel's tlist with just the Vars and PHVs that need to be
     * output from this join (ie, are needed for higher joinclauses or final
     * output).
     *
     * NOTE: the tlist order for a join rel will depend on which pair of outer
     * and inner rels we first try to build it from.  But the contents should
     * be the same regardless.
     */
    build_joinrel_tlist(
        root,
        joinrel,
        outer_rel,
        sjinfo,
        pushed_down_joins,
        (*sjinfo).jointype == JOIN_FULL,
    );
    build_joinrel_tlist(
        root,
        joinrel,
        inner_rel,
        sjinfo,
        pushed_down_joins,
        (*sjinfo).jointype != JOIN_INNER,
    );
    add_placeholders_to_joinrel(root, joinrel, outer_rel, inner_rel, sjinfo);

    /*
     * add_placeholders_to_joinrel also took care of adding the ph_lateral
     * sets of any PlaceHolderVars computed here to direct_lateral_relids, so
     * now we can finish computing that.  This is much like the computation of
     * the transitively-closed lateral_relids in min_join_parameterization,
     * except that here we *do* have to consider the added PHVs.
     */
    (*joinrel).direct_lateral_relids =
        bms_del_members((*joinrel).direct_lateral_relids, (*joinrel).relids);

    /*
     * Construct restrict and join clause lists for the new joinrel. (The
     * caller might or might not need the restrictlist, but I need it anyway
     * for set_joinrel_size_estimates().)
     */
    restrictlist = build_joinrel_restrictlist(root, joinrel, outer_rel, inner_rel, sjinfo);
    if !restrictlist_ptr.is_null() {
        *restrictlist_ptr = restrictlist;
    }
    build_joinrel_joinlist(joinrel, outer_rel, inner_rel);

    /*
     * This is also the right place to check whether the joinrel has any
     * pending EquivalenceClass joins.
     */
    (*joinrel).has_eclass_joins = has_relevant_eclass_joinclause(root, joinrel);

    /*
     * Set estimates of the joinrel's size.
     */
    set_joinrel_size_estimates(root, joinrel, outer_rel, inner_rel, sjinfo, restrictlist);

    /*
     * Set the consider_parallel flag if this joinrel could potentially be
     * scanned within a parallel worker.  If this flag is false for either
     * inner_rel or outer_rel, then it must be false for the joinrel also.
     * Even if both are true, there might be parallel-restricted expressions
     * in the targetlist or quals.
     *
     * Note that if there are more than two rels in this relation, they could
     * be divided between inner_rel and outer_rel in any arbitrary way.  We
     * assume this doesn't matter, because we should hit all the same baserels
     * and joinclauses while building up to this joinrel no matter which we
     * take; therefore, we should make the same decision here however we get
     * here.
     */
    if (*inner_rel).consider_parallel
        && (*outer_rel).consider_parallel
        && is_parallel_safe(root, restrictlist as *mut Node)
        && is_parallel_safe(root, (*(*joinrel).reltarget).exprs as *mut Node)
    {
        (*joinrel).consider_parallel = true;
    }

    /*
     * Allow a plugin to editorialize on the new joinrel's properties. Actions
     * might include altering the size estimate, clearing consider_parallel,
     * or adjusting pgs_mask.
     */
    if let Some(hook) = joinrel_setup_hook {
        hook(root, joinrel, outer_rel, inner_rel, sjinfo, restrictlist);
    }

    /* Store the partition information. */
    build_joinrel_partition_info(root, joinrel, outer_rel, inner_rel, sjinfo, restrictlist);

    /* Add the joinrel to the PlannerInfo. */
    add_join_rel(root, joinrel);

    /*
     * Also, if dynamic-programming join search is active, add the new joinrel
     * to the appropriate sublist.  Note: you might think the Assert on number
     * of members should be for equality, but some of the level 1 rels might
     * have been joinrels already, so we can only assert <=.
     */
    if !(*root).join_rel_level.is_null() {
        Assert!((*root).join_cur_level > 0);
        Assert!((*root).join_cur_level <= bms_num_members((*joinrel).relids));
        *(*root)
            .join_rel_level
            .offset((*root).join_cur_level as isize) = lappend(
            *(*root)
                .join_rel_level
                .offset((*root).join_cur_level as isize),
            joinrel as *mut c_void,
        );
    }

    joinrel
}

/*
 * build_child_join_rel
 *	  Builds RelOptInfo representing join between given two child relations.
 *
 * 'outer_rel' and 'inner_rel' are the RelOptInfos of child relations being
 *		joined
 * 'parent_joinrel' is the RelOptInfo representing the join between parent
 *		relations. Some of the members of new RelOptInfo are produced by
 *		translating corresponding members of this RelOptInfo
 * 'restrictlist': list of RestrictInfo nodes that apply to this particular
 *		pair of joinable relations
 * 'sjinfo': child join's join-type details
 * 'nappinfos' and 'appinfos': AppendRelInfo array for child relids
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_child_join_rel(
    root: *mut PlannerInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
    parent_joinrel: *mut RelOptInfo,
    restrictlist: *mut List,
    sjinfo: *mut SpecialJoinInfo,
    nappinfos: c_int,
    appinfos: *mut *mut AppendRelInfo,
) -> *mut RelOptInfo {
    let joinrel: *mut RelOptInfo = makeNode::<RelOptInfo>(T_RelOptInfo);

    /* Only joins between "other" relations land here. */
    Assert!(IS_OTHER_REL(outer_rel) && IS_OTHER_REL(inner_rel));

    /* The parent joinrel should have consider_partitionwise_join set. */
    Assert!((*parent_joinrel).consider_partitionwise_join);

    (*joinrel).reloptkind = RELOPT_OTHER_JOINREL;
    (*joinrel).relids = adjust_child_relids((*parent_joinrel).relids, nappinfos, appinfos);
    (*joinrel).rows = 0.0;
    /* cheap startup cost is interesting iff not all tuples to be retrieved */
    (*joinrel).consider_startup = (*root).tuple_fraction > 0.0;
    (*joinrel).consider_param_startup = false;
    (*joinrel).consider_parallel = false;
    (*joinrel).pgs_mask = (*(*root).glob).default_pgs_mask;
    (*joinrel).reltarget = create_empty_pathtarget();
    (*joinrel).pathlist = NIL;
    (*joinrel).ppilist = NIL;
    (*joinrel).partial_pathlist = NIL;
    (*joinrel).cheapest_startup_path = null_mut();
    (*joinrel).cheapest_total_path = null_mut();
    (*joinrel).cheapest_parameterized_paths = NIL;
    (*joinrel).direct_lateral_relids = null_mut();
    (*joinrel).lateral_relids = null_mut();
    (*joinrel).relid = 0; /* indicates not a baserel */
    (*joinrel).rtekind = RTE_JOIN;
    (*joinrel).min_attr = 0;
    (*joinrel).max_attr = 0;
    (*joinrel).attr_needed = null_mut();
    (*joinrel).attr_widths = null_mut();
    (*joinrel).notnullattnums = null_mut();
    (*joinrel).nulling_relids = null_mut();
    (*joinrel).lateral_vars = NIL;
    (*joinrel).lateral_referencers = null_mut();
    (*joinrel).indexlist = NIL;
    (*joinrel).pages = 0;
    (*joinrel).tuples = 0.0;
    (*joinrel).allvisfrac = 0.0;
    (*joinrel).eclass_indexes = null_mut();
    (*joinrel).subroot = null_mut();
    (*joinrel).subplan_params = NIL;
    (*joinrel).amflags = 0;
    (*joinrel).serverid = InvalidOid;
    (*joinrel).userid = InvalidOid;
    (*joinrel).useridiscurrent = false;
    (*joinrel).fdwroutine = null_mut();
    (*joinrel).fdw_private = null_mut();
    (*joinrel).unique_rel = null_mut();
    (*joinrel).unique_pathkeys = NIL;
    (*joinrel).unique_groupclause = NIL;
    (*joinrel).baserestrictinfo = NIL;
    (*joinrel).baserestrictcost.startup = 0.0;
    (*joinrel).baserestrictcost.per_tuple = 0.0;
    (*joinrel).joininfo = NIL;
    (*joinrel).has_eclass_joins = false;
    (*joinrel).consider_partitionwise_join = false; /* might get changed later */
    (*joinrel).agg_info = null_mut();
    (*joinrel).grouped_rel = null_mut();
    (*joinrel).parent = parent_joinrel;
    (*joinrel).top_parent = if !(*parent_joinrel).top_parent.is_null() {
        (*parent_joinrel).top_parent
    } else {
        parent_joinrel
    };
    (*joinrel).top_parent_relids = (*(*joinrel).top_parent).relids;
    (*joinrel).part_scheme = null_mut();
    (*joinrel).nparts = -1;
    (*joinrel).boundinfo = null_mut();
    (*joinrel).partbounds_merged = false;
    (*joinrel).partition_qual = NIL;
    (*joinrel).part_rels = null_mut();
    (*joinrel).live_parts = null_mut();
    (*joinrel).all_partrels = null_mut();
    (*joinrel).partexprs = null_mut();
    (*joinrel).nullable_partexprs = null_mut();

    /* Compute information relevant to foreign relations. */
    set_foreign_rel_properties(joinrel, outer_rel, inner_rel);

    /* Set up reltarget struct */
    build_child_join_reltarget(root, parent_joinrel, joinrel, nappinfos, appinfos);

    /* Construct joininfo list. */
    (*joinrel).joininfo = adjust_appendrel_attrs(
        root,
        (*parent_joinrel).joininfo as *mut Node,
        nappinfos,
        appinfos,
    ) as *mut List;

    /*
     * Lateral relids referred in child join will be same as that referred in
     * the parent relation.
     */
    (*joinrel).direct_lateral_relids = bms_copy((*parent_joinrel).direct_lateral_relids) as Relids;
    (*joinrel).lateral_relids = bms_copy((*parent_joinrel).lateral_relids) as Relids;

    /*
     * If the parent joinrel has pending equivalence classes, so does the
     * child.
     */
    (*joinrel).has_eclass_joins = (*parent_joinrel).has_eclass_joins;

    /* Child joinrel is parallel safe if parent is parallel safe. */
    (*joinrel).consider_parallel = (*parent_joinrel).consider_parallel;

    /* Set estimates of the child-joinrel's size. */
    set_joinrel_size_estimates(root, joinrel, outer_rel, inner_rel, sjinfo, restrictlist);

    /*
     * Allow a plugin to editorialize on the new joinrel's properties. Actions
     * might include altering the size estimate, clearing consider_parallel,
     * or adjusting pgs_mask. (However, note that clearing consider_parallel
     * would be better done in the parent joinrel rather than here.)
     */
    if let Some(hook) = joinrel_setup_hook {
        hook(root, joinrel, outer_rel, inner_rel, sjinfo, restrictlist);
    }

    /* Is the join between partitions itself partitioned? */
    build_joinrel_partition_info(root, joinrel, outer_rel, inner_rel, sjinfo, restrictlist);

    /* We build the join only once. */
    Assert!(find_join_rel(root, (*joinrel).relids).is_null());

    /* Add the relation to the PlannerInfo. */
    add_join_rel(root, joinrel);

    /*
     * We might need EquivalenceClass members corresponding to the child join,
     * so that we can represent sort pathkeys for it.  As with children of
     * baserels, we shouldn't need this unless there are relevant eclass joins
     * (implying that a merge join might be possible) or pathkeys to sort by.
     */
    if (*joinrel).has_eclass_joins || has_useful_pathkeys(root, parent_joinrel) {
        add_child_join_rel_equivalences(root, nappinfos, appinfos, parent_joinrel, joinrel);
    }

    joinrel
}

/*
 * min_join_parameterization
 *
 * Determine the minimum possible parameterization of a joinrel, that is, the
 * set of other rels it contains LATERAL references to.  We save this value in
 * the join's RelOptInfo.  This function is split out of build_join_rel()
 * because join_is_legal() needs the value to check a prospective join.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn min_join_parameterization(
    _root: *mut PlannerInfo,
    joinrelids: Relids,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
) -> Relids {
    let mut result: Relids;

    /*
     * Basically we just need the union of the inputs' lateral_relids, less
     * whatever is already in the join.
     *
     * It's not immediately obvious that this is a valid way to compute the
     * result, because it might seem that we're ignoring possible lateral refs
     * of PlaceHolderVars that are due to be computed at the join but not in
     * either input.  However, because create_lateral_join_info() already
     * charged all such PHV refs to each member baserel of the join, they'll
     * be accounted for already in the inputs' lateral_relids.  Likewise, we
     * do not need to worry about doing transitive closure here, because that
     * was already accounted for in the original baserel lateral_relids.
     */
    result = bms_union((*outer_rel).lateral_relids, (*inner_rel).lateral_relids);
    result = bms_del_members(result, joinrelids);
    result
}

/*
 * build_joinrel_tlist
 *	  Builds a join relation's target list from an input relation.
 *	  (This is invoked twice to handle the two input relations.)
 *
 * The join's targetlist includes all Vars of its member relations that
 * will still be needed above the join.  This subroutine adds all such
 * Vars from the specified input rel's tlist to the join rel's tlist.
 * Likewise for any PlaceHolderVars emitted by the input rel.
 *
 * We also compute the expected width of the join's output, making use
 * of data that was cached at the baserel level by set_rel_width().
 *
 * Pass can_null as true if the join is an outer join that can null Vars
 * from this input relation.  If so, we will (normally) add the join's relid
 * to the nulling bitmaps of Vars and PHVs bubbled up from the input.
 *
 * When forming an outer join's target list, special handling is needed in
 * case the outer join was commuted with another one per outer join identity 3
 * (see optimizer/README).  We must take steps to ensure that the output Vars
 * have the same nulling bitmaps that they would if the two joins had been
 * done in syntactic order; else they won't match Vars appearing higher in
 * the query tree.  An exception to the match-the-syntactic-order rule is
 * that when an outer join is pushed down into another one's RHS per identity
 * 3, we can't mark its Vars as nulled until the now-upper outer join is also
 * completed.  So we need to do three things:
 *
 * First, we add the outer join's relid to the nulling bitmap only if the
 * outer join has been completely performed and the Var or PHV actually
 * comes from within the syntactically nullable side(s) of the outer join.
 * This takes care of the possibility that we have transformed
 *		(A leftjoin B on (Pab)) leftjoin C on (Pbc)
 * to
 *		A leftjoin (B leftjoin C on (Pbc)) on (Pab)
 * Here the pushed-down B/C join cannot mark C columns as nulled yet,
 * while the now-upper A/B join must not mark C columns as nulled by itself.
 *
 * Second, perform the same operation for each SpecialJoinInfo listed in
 * pushed_down_joins (which, in this example, would be the B/C join when
 * we are at the now-upper A/B join).  This allows the now-upper join to
 * complete the marking of "C" Vars that now have fully valid values.
 *
 * Third, any relid in sjinfo->commute_above_r that is already part of
 * the joinrel is added to the nulling bitmaps of nullable Vars and PHVs.
 * This takes care of the reverse case where we implement
 *		A leftjoin (B leftjoin C on (Pbc)) on (Pab)
 * as
 *		(A leftjoin B on (Pab)) leftjoin C on (Pbc)
 * The C columns emitted by the B/C join need to be shown as nulled by both
 * the B/C and A/B joins, even though they've not physically traversed the
 * A/B join.
 */
unsafe fn build_joinrel_tlist(
    root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    input_rel: *mut RelOptInfo,
    sjinfo: *mut SpecialJoinInfo,
    pushed_down_joins: *mut List,
    can_null: bool,
) {
    pg_func!(build_joinrel_tlist);
    let relids: Relids = (*joinrel).relids;
    let mut tuple_width: int64 = (*(*joinrel).reltarget).width as int64;
    let mut vars: *mut ListCell;
    let mut lc: *mut ListCell;

    foreach!(vars, (*(*input_rel).reltarget).exprs, {
        let mut var: *mut Var = *lfirst(vars) as *mut Var;

        /*
         * For a PlaceHolderVar, we have to look up the PlaceHolderInfo.
         */
        if IsA(var, T_PlaceHolderVar) {
            let mut phv: *mut PlaceHolderVar = var as *mut PlaceHolderVar;
            let phinfo: *mut PlaceHolderInfo = find_placeholder_info(root, phv);

            /* Is it still needed above this joinrel? */
            if bms_nonempty_difference((*phinfo).ph_needed, relids) {
                /*
                 * Yup, add it to the output.  If this join potentially nulls
                 * this input, we have to update the PHV's phnullingrels,
                 * which means making a copy.
                 */
                if can_null {
                    phv = copyObject(phv);
                    /* See comments above to understand this logic */
                    if (*sjinfo).ojrelid != 0
                        && bms_is_member((*sjinfo).ojrelid as c_int, relids)
                        && (bms_is_subset((*phv).phrels, (*sjinfo).syn_righthand)
                            || ((*sjinfo).jointype == JOIN_FULL
                                && bms_is_subset((*phv).phrels, (*sjinfo).syn_lefthand)))
                    {
                        (*phv).phnullingrels =
                            bms_add_member((*phv).phnullingrels, (*sjinfo).ojrelid as c_int);
                    }
                    foreach!(lc, pushed_down_joins, {
                        let othersj: *mut SpecialJoinInfo = *lfirst(lc) as *mut SpecialJoinInfo;

                        Assert!(bms_is_member((*othersj).ojrelid as c_int, relids));
                        if bms_is_subset((*phv).phrels, (*othersj).syn_righthand) {
                            (*phv).phnullingrels =
                                bms_add_member((*phv).phnullingrels, (*othersj).ojrelid as c_int);
                        }
                    });
                    (*phv).phnullingrels = bms_join(
                        (*phv).phnullingrels,
                        bms_intersect((*sjinfo).commute_above_r, relids),
                    );
                }

                (*(*joinrel).reltarget).exprs =
                    lappend((*(*joinrel).reltarget).exprs, phv as *mut c_void);
                /* Bubbling up the precomputed result has cost zero */
                tuple_width = tuple_width.wrapping_add((*phinfo).ph_width as int64);
            }
            continue;
        }

        /*
         * Otherwise, anything in a baserel or joinrel targetlist ought to be
         * a Var.  (More general cases can only appear in appendrel child
         * rels, which will never be seen here.)
         */
        if !IsA(var, T_Var) {
            elog!(
                ERROR,
                "unexpected node type in rel targetlist: %d",
                nodeTag(var) as c_int
            );
        }

        if (*var).varno == ROWID_VAR {
            /* UPDATE/DELETE/MERGE row identity vars are always needed */
            let ridinfo: *mut RowIdentityVarInfo =
                list_nth((*root).row_identity_vars, (*var).varattno as c_int - 1)
                    as *mut RowIdentityVarInfo;

            /* Update reltarget width estimate from RowIdentityVarInfo */
            tuple_width = tuple_width.wrapping_add((*ridinfo).rowidwidth as int64);
        } else {
            let baserel: *mut RelOptInfo;
            let ndx: c_int;

            /* Get the Var's original base rel */
            baserel = find_base_rel(root, (*var).varno);

            /* Is it still needed above this joinrel? */
            ndx = (*var).varattno as c_int - (*baserel).min_attr as c_int;
            if !bms_nonempty_difference(*(*baserel).attr_needed.offset(ndx as isize), relids) {
                continue; /* nope, skip it */
            }

            /* Update reltarget width estimate from baserel's attr_widths */
            tuple_width =
                tuple_width.wrapping_add(*(*baserel).attr_widths.offset(ndx as isize) as int64);
        }

        /*
         * Add the Var to the output.  If this join potentially nulls this
         * input, we have to update the Var's varnullingrels, which means
         * making a copy.  But note that we don't ever add nullingrel bits to
         * row identity Vars (cf. comments in setrefs.c).
         */
        if can_null && (*var).varno != ROWID_VAR {
            var = copyObject(var);
            /* See comments above to understand this logic */
            if (*sjinfo).ojrelid != 0
                && bms_is_member((*sjinfo).ojrelid as c_int, relids)
                && (bms_is_member((*var).varno, (*sjinfo).syn_righthand)
                    || ((*sjinfo).jointype == JOIN_FULL
                        && bms_is_member((*var).varno, (*sjinfo).syn_lefthand)))
            {
                (*var).varnullingrels =
                    bms_add_member((*var).varnullingrels, (*sjinfo).ojrelid as c_int);
            }
            foreach!(lc, pushed_down_joins, {
                let othersj: *mut SpecialJoinInfo = *lfirst(lc) as *mut SpecialJoinInfo;

                Assert!(bms_is_member((*othersj).ojrelid as c_int, relids));
                if bms_is_member((*var).varno, (*othersj).syn_righthand) {
                    (*var).varnullingrels =
                        bms_add_member((*var).varnullingrels, (*othersj).ojrelid as c_int);
                }
            });
            (*var).varnullingrels = bms_join(
                (*var).varnullingrels,
                bms_intersect((*sjinfo).commute_above_r, relids),
            );
        }

        (*(*joinrel).reltarget).exprs = lappend((*(*joinrel).reltarget).exprs, var as *mut c_void);

        /* Vars have cost zero, so no need to adjust reltarget->cost */
    });

    (*(*joinrel).reltarget).width = clamp_width_est(tuple_width);
}

/*
 * build_joinrel_restrictlist
 * build_joinrel_joinlist
 *	  These routines build lists of restriction and join clauses for a
 *	  join relation from the joininfo lists of the relations it joins.
 *
 *	  These routines are separate because the restriction list must be
 *	  built afresh for each pair of input sub-relations we consider, whereas
 *	  the join list need only be computed once for any join RelOptInfo.
 *	  The join list is fully determined by the set of rels making up the
 *	  joinrel, so we should get the same results (up to ordering) from any
 *	  candidate pair of sub-relations.  But the restriction list is whatever
 *	  is not handled in the sub-relations, so it depends on which
 *	  sub-relations are considered.
 *
 *	  If a join clause from an input relation refers to base+OJ rels still not
 *	  present in the joinrel, then it is still a join clause for the joinrel;
 *	  we put it into the joininfo list for the joinrel.  Otherwise,
 *	  the clause is now a restrict clause for the joined relation, and we
 *	  return it to the caller of build_joinrel_restrictlist() to be stored in
 *	  join paths made from this pair of sub-relations.  (It will not need to
 *	  be considered further up the join tree.)
 *
 *	  In many cases we will find the same RestrictInfos in both input
 *	  relations' joinlists, so be careful to eliminate duplicates.
 *	  Pointer equality should be a sufficient test for dups, since all
 *	  the various joinlist entries ultimately refer to RestrictInfos
 *	  pushed into them by distribute_restrictinfo_to_rels().
 *
 * 'joinrel' is a join relation node
 * 'outer_rel' and 'inner_rel' are a pair of relations that can be joined
 *		to form joinrel.
 * 'sjinfo': join context info
 *
 * build_joinrel_restrictlist() returns a list of relevant restrictinfos,
 * whereas build_joinrel_joinlist() stores its results in the joinrel's
 * joininfo list.  One or the other must accept each given clause!
 *
 * NB: Formerly, we made deep(!) copies of each input RestrictInfo to pass
 * up to the join relation.  I believe this is no longer necessary, because
 * RestrictInfo nodes are no longer context-dependent.  Instead, just include
 * the original nodes in the lists made for the join relation.
 */
unsafe fn build_joinrel_restrictlist(
    root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
    sjinfo: *mut SpecialJoinInfo,
) -> *mut List {
    let mut result: *mut List;
    let both_input_relids: Relids;

    both_input_relids = bms_union((*outer_rel).relids, (*inner_rel).relids);

    /*
     * Collect all the clauses that syntactically belong at this level,
     * eliminating any duplicates (important since we will see many of the
     * same clauses arriving from both input relations).
     */
    result = subbuild_joinrel_restrictlist(root, joinrel, outer_rel, both_input_relids, NIL);
    result = subbuild_joinrel_restrictlist(root, joinrel, inner_rel, both_input_relids, result);

    /*
     * Add on any clauses derived from EquivalenceClasses.  These cannot be
     * redundant with the clauses in the joininfo lists, so don't bother
     * checking.
     */
    result = list_concat(
        result,
        generate_join_implied_equalities(
            root,
            (*joinrel).relids,
            (*outer_rel).relids,
            inner_rel,
            sjinfo,
        ),
    );

    result
}

unsafe fn build_joinrel_joinlist(
    joinrel: *mut RelOptInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
) {
    let mut result: *mut List;

    /*
     * Collect all the clauses that syntactically belong above this level,
     * eliminating any duplicates (important since we will see many of the
     * same clauses arriving from both input relations).
     */
    result = subbuild_joinrel_joinlist(joinrel, (*outer_rel).joininfo, NIL);
    result = subbuild_joinrel_joinlist(joinrel, (*inner_rel).joininfo, result);

    (*joinrel).joininfo = result;
}

unsafe fn subbuild_joinrel_restrictlist(
    _root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    input_rel: *mut RelOptInfo,
    both_input_relids: Relids,
    mut new_restrictlist: *mut List,
) -> *mut List {
    let mut l: *mut ListCell;

    foreach!(l, (*input_rel).joininfo, {
        let rinfo: *mut RestrictInfo = *lfirst(l) as *mut RestrictInfo;

        if bms_is_subset((*rinfo).required_relids, (*joinrel).relids) {
            /*
             * This clause should become a restriction clause for the joinrel,
             * since it refers to no outside rels.  However, if it's a clone
             * clause then it might be too late to evaluate it, so we have to
             * check.  (If it is too late, just ignore the clause, taking it
             * on faith that another clone was or will be selected.)  Clone
             * clauses should always be outer-join clauses, so we compare
             * against both_input_relids.
             */
            if (*rinfo).has_clone || (*rinfo).is_clone {
                Assert!(!RINFO_IS_PUSHED_DOWN(rinfo, (*joinrel).relids));
                if !bms_is_subset((*rinfo).required_relids, both_input_relids) {
                    continue;
                }
                if bms_overlap((*rinfo).incompatible_relids, both_input_relids) {
                    continue;
                }
            } else {
                /*
                 * For non-clone clauses, we just Assert it's OK.  These might
                 * be either join or filter clauses; if it's a join clause
                 * then it should not refer to the current join's output.
                 * (There is little point in checking incompatible_relids,
                 * because it'll be NULL.)
                 */
                Assert!(
                    RINFO_IS_PUSHED_DOWN(rinfo, (*joinrel).relids)
                        || bms_is_subset((*rinfo).required_relids, both_input_relids)
                );
            }

            /*
             * OK, so add it to the list, being careful to eliminate
             * duplicates.  (Since RestrictInfo nodes in different joinlists
             * will have been multiply-linked rather than copied, pointer
             * equality should be a sufficient test.)
             */
            new_restrictlist = list_append_unique_ptr(new_restrictlist, rinfo as *mut c_void);
        } else {
            /*
             * This clause is still a join clause at this level, so we ignore
             * it in this routine.
             */
        }
    });

    new_restrictlist
}

unsafe fn subbuild_joinrel_joinlist(
    joinrel: *mut RelOptInfo,
    joininfo_list: *mut List,
    mut new_joininfo: *mut List,
) -> *mut List {
    let mut l: *mut ListCell;

    /* Expected to be called only for join between parent relations. */
    Assert!((*joinrel).reloptkind == RELOPT_JOINREL);

    foreach!(l, joininfo_list, {
        let rinfo: *mut RestrictInfo = *lfirst(l) as *mut RestrictInfo;

        if bms_is_subset((*rinfo).required_relids, (*joinrel).relids) {
            /*
             * This clause becomes a restriction clause for the joinrel, since
             * it refers to no outside rels.  So we can ignore it in this
             * routine.
             */
        } else {
            /*
             * This clause is still a join clause at this level, so add it to
             * the new joininfo list, being careful to eliminate duplicates.
             * (Since RestrictInfo nodes in different joinlists will have been
             * multiply-linked rather than copied, pointer equality should be
             * a sufficient test.)
             */
            new_joininfo = list_append_unique_ptr(new_joininfo, rinfo as *mut c_void);
        }
    });

    new_joininfo
}

/*
 * fetch_upper_rel
 *		Build a RelOptInfo describing some post-scan/join query processing,
 *		or return a pre-existing one if somebody already built it.
 *
 * An "upper" relation is identified by an UpperRelationKind and a Relids set.
 * The meaning of the Relids set is not specified here, and very likely will
 * vary for different relation kinds.
 *
 * Most of the fields in an upper-level RelOptInfo are not used and are not
 * set here (though makeNode should ensure they're zeroes).  We basically only
 * care about fields that are of interest to add_path() and set_cheapest().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_upper_rel(
    root: *mut PlannerInfo,
    kind: UpperRelationKind,
    relids: Relids,
) -> *mut RelOptInfo {
    let mut upperrel: *mut RelOptInfo;
    let mut lc: *mut ListCell;

    /*
     * For the moment, our indexing data structure is just a List for each
     * relation kind.  If we ever get so many of one kind that this stops
     * working well, we can improve it.  No code outside this function should
     * assume anything about how to find a particular upperrel.
     */

    /* If we already made this upperrel for the query, return it */
    foreach!(
        lc,
        *((&raw mut (*root).upper_rels) as *mut *mut List).add(kind as usize),
        {
            upperrel = *lfirst(lc) as *mut RelOptInfo;

            if bms_equal((*upperrel).relids, relids) {
                return upperrel;
            }
        }
    );

    upperrel = makeNode::<RelOptInfo>(T_RelOptInfo);
    (*upperrel).reloptkind = RELOPT_UPPER_REL;
    (*upperrel).relids = bms_copy(relids);
    (*upperrel).pgs_mask = (*(*root).glob).default_pgs_mask;

    /* cheap startup cost is interesting iff not all tuples to be retrieved */
    (*upperrel).consider_startup = (*root).tuple_fraction > 0.0;
    (*upperrel).consider_param_startup = false;
    (*upperrel).consider_parallel = false; /* might get changed later */
    (*upperrel).reltarget = create_empty_pathtarget();
    (*upperrel).pathlist = NIL;
    (*upperrel).cheapest_startup_path = null_mut();
    (*upperrel).cheapest_total_path = null_mut();
    (*upperrel).cheapest_parameterized_paths = NIL;

    *((&raw mut (*root).upper_rels) as *mut *mut List).add(kind as usize) = lappend(
        *((&raw mut (*root).upper_rels) as *mut *mut List).add(kind as usize),
        upperrel as *mut c_void,
    );

    upperrel
}

/*
 * find_childrel_parents
 *		Compute the set of parent relids of an appendrel child rel.
 *
 * Since appendrels can be nested, a child could have multiple levels of
 * appendrel ancestors.  This function computes a Relids set of all the
 * parent relation IDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_childrel_parents(
    root: *mut PlannerInfo,
    mut rel: *mut RelOptInfo,
) -> Relids {
    let mut result: Relids = null_mut();

    Assert!((*rel).reloptkind == RELOPT_OTHER_MEMBER_REL);
    Assert!((*rel).relid > 0 && (*rel).relid < (*root).simple_rel_array_size as Index);

    loop {
        let appinfo: *mut AppendRelInfo = *(*root).append_rel_array.add((*rel).relid as usize);
        let prelid: Index = (*appinfo).parent_relid;

        result = bms_add_member(result, prelid as c_int);

        /* traverse up to the parent rel, loop if it's also a child rel */
        rel = find_base_rel(root, prelid as c_int);
        if (*rel).reloptkind != RELOPT_OTHER_MEMBER_REL {
            break;
        }
    }

    Assert!((*rel).reloptkind == RELOPT_BASEREL);

    result
}

/*
 * get_baserel_parampathinfo
 *		Get the ParamPathInfo for a parameterized path for a base relation,
 *		constructing one if we don't have one already.
 *
 * This centralizes estimating the rowcounts for parameterized paths.
 * We need to cache those to be sure we use the same rowcount for all paths
 * of the same parameterization for a given rel.  This is also a convenient
 * place to determine which movable join clauses the parameterized path will
 * be responsible for evaluating.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_baserel_parampathinfo(
    root: *mut PlannerInfo,
    baserel: *mut RelOptInfo,
    required_outer: Relids,
) -> *mut ParamPathInfo {
    let mut ppi: *mut ParamPathInfo;
    let joinrelids: Relids;
    let mut pclauses: *mut List;
    let eqclauses: *mut List;
    let mut pserials: *mut Bitmapset;
    let rows: f64;
    let mut lc: *mut ListCell;

    /* If rel has LATERAL refs, every path for it should account for them */
    Assert!(bms_is_subset((*baserel).lateral_relids, required_outer));

    /* Unparameterized paths have no ParamPathInfo */
    if bms_is_empty(required_outer) {
        return null_mut();
    }

    Assert!(!bms_overlap((*baserel).relids, required_outer));

    /* If we already have a PPI for this parameterization, just return it */
    ppi = find_param_path_info(baserel, required_outer);
    if !ppi.is_null() {
        return ppi;
    }

    /*
     * Identify all joinclauses that are movable to this base rel given this
     * parameterization.
     */
    joinrelids = bms_union((*baserel).relids, required_outer);
    pclauses = NIL;
    pserials = null_mut();
    foreach!(lc, (*baserel).joininfo, {
        let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

        if !join_clause_is_movable_into(rinfo, (*baserel).relids, joinrelids) {
            continue;
        }

        /*
         * If it's a clone clause, drop variants that are incompatible with an
         * outer join already computed below the point of evaluation; some
         * other variant is the right one to apply.
         *
         * Multiple variants can survive that test under one parameterization,
         * but only when they are parse-tree identical, which happens when a
         * commuting outer join nulls no Var actually referenced by the
         * clause.  (Otherwise, a variant's extra nullingrels put that outer
         * join into its clause_relids, so being movable here means the join
         * is part of the parameterization, and the lesser variant is rejected
         * above.)  Identical variants still differ in required_relids and
         * incompatible_relids, and join-level clause selection needs all of
         * them: each is the sole legal choice in some join order.  Here,
         * though, that distinction is not meaningful, since the same
         * ParamPathInfo serves every join order that can use the path, and an
         * identical variant is correct in any of them.  So enforce just the
         * first survivor, identifying later ones by matching rinfo_serial;
         * enforcing them too would waste execution effort and apply the
         * clause's selectivity multiple times.
         */
        if (*rinfo).has_clone || (*rinfo).is_clone {
            if bms_overlap((*rinfo).incompatible_relids, joinrelids) {
                continue;
            }
            if bms_is_member((*rinfo).rinfo_serial, pserials) {
                continue;
            }
        }

        pclauses = lappend(pclauses, rinfo as *mut c_void);
        pserials = bms_add_member(pserials, (*rinfo).rinfo_serial);
    });

    /*
     * Add in joinclauses generated by EquivalenceClasses, too, folding their
     * serial numbers into pserials.  (These clauses necessarily satisfy
     * join_clause_is_movable_into; but in assert-enabled builds, let's verify
     * that.)
     */
    eqclauses =
        generate_join_implied_equalities(root, joinrelids, required_outer, baserel, null_mut());
    foreach!(lc, eqclauses, {
        let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

        Assert!(join_clause_is_movable_into(
            rinfo,
            (*baserel).relids,
            joinrelids
        ));
        pserials = bms_add_member(pserials, (*rinfo).rinfo_serial);
    });
    pclauses = list_concat(pclauses, eqclauses);

    /* Estimate the number of rows returned by the parameterized scan */
    rows = get_parameterized_baserel_size(root, baserel, pclauses);

    /* And now we can build the ParamPathInfo */
    ppi = makeNode::<ParamPathInfo>(T_ParamPathInfo);
    (*ppi).ppi_req_outer = required_outer;
    (*ppi).ppi_rows = rows;
    (*ppi).ppi_clauses = pclauses;
    (*ppi).ppi_serials = pserials;
    (*baserel).ppilist = lappend((*baserel).ppilist, ppi as *mut c_void);

    ppi
}

/*
 * get_joinrel_parampathinfo
 *		Get the ParamPathInfo for a parameterized path for a join relation,
 *		constructing one if we don't have one already.
 *
 * This centralizes estimating the rowcounts for parameterized paths.
 * We need to cache those to be sure we use the same rowcount for all paths
 * of the same parameterization for a given rel.  This is also a convenient
 * place to determine which movable join clauses the parameterized path will
 * be responsible for evaluating.
 *
 * outer_path and inner_path are a pair of input paths that can be used to
 * construct the join, and restrict_clauses is the list of regular join
 * clauses (including clauses derived from EquivalenceClasses) that must be
 * applied at the join node when using these inputs.
 *
 * Unlike the situation for base rels, the set of movable join clauses to be
 * enforced at a join varies with the selected pair of input paths, so we
 * must calculate that and pass it back, even if we already have a matching
 * ParamPathInfo.  We handle this by adding any clauses moved down to this
 * join to *restrict_clauses, which is an in/out parameter.  (The addition
 * is done in such a way as to not modify the passed-in List structure.)
 *
 * Note: when considering a nestloop join, the caller must have removed from
 * restrict_clauses any movable clauses that are themselves scheduled to be
 * pushed into the right-hand path.  We do not do that here since it's
 * unnecessary for other join types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_joinrel_parampathinfo(
    root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    outer_path: *mut Path,
    inner_path: *mut Path,
    sjinfo: *mut SpecialJoinInfo,
    required_outer: Relids,
    restrict_clauses: *mut *mut List,
) -> *mut ParamPathInfo {
    let mut ppi: *mut ParamPathInfo;
    let join_and_req: Relids;
    let outer_and_req: Relids;
    let inner_and_req: Relids;
    let mut pclauses: *mut List;
    let mut pserials: *mut Bitmapset;
    let mut eclauses: *mut List;
    let mut dropped_ecs: *mut List;
    let rows: f64;
    let mut lc: *mut ListCell;

    /* If rel has LATERAL refs, every path for it should account for them */
    Assert!(bms_is_subset((*joinrel).lateral_relids, required_outer));

    /* Unparameterized paths have no ParamPathInfo or extra join clauses */
    if bms_is_empty(required_outer) {
        return null_mut();
    }

    Assert!(!bms_overlap((*joinrel).relids, required_outer));

    /*
     * Identify all joinclauses that are movable to this join rel given this
     * parameterization.  These are the clauses that are movable into this
     * join, but not movable into either input path.  Treat an unparameterized
     * input path as not accepting parameterized clauses (because it won't,
     * per the shortcut exit above), even though the joinclause movement rules
     * might allow the same clauses to be moved into a parameterized path for
     * that rel.
     */
    join_and_req = bms_union((*joinrel).relids, required_outer);
    if !(*outer_path).param_info.is_null() {
        outer_and_req = bms_union((*(*outer_path).parent).relids, PATH_REQ_OUTER(outer_path));
    } else {
        outer_and_req = null_mut(); /* outer path does not accept parameters */
    }
    if !(*inner_path).param_info.is_null() {
        inner_and_req = bms_union((*(*inner_path).parent).relids, PATH_REQ_OUTER(inner_path));
    } else {
        inner_and_req = null_mut(); /* inner path does not accept parameters */
    }

    pclauses = NIL;
    pserials = null_mut();
    foreach!(lc, (*joinrel).joininfo, {
        let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

        if !join_clause_is_movable_into(rinfo, (*joinrel).relids, join_and_req)
            || join_clause_is_movable_into(rinfo, (*(*outer_path).parent).relids, outer_and_req)
            || join_clause_is_movable_into(rinfo, (*(*inner_path).parent).relids, inner_and_req)
        {
            continue;
        }

        /* As above, apply only one variant of a clone clause */
        if (*rinfo).has_clone || (*rinfo).is_clone {
            if bms_overlap((*rinfo).incompatible_relids, join_and_req) {
                continue;
            }
            if bms_is_member((*rinfo).rinfo_serial, pserials) {
                continue;
            }
        }

        pclauses = lappend(pclauses, rinfo as *mut c_void);
        pserials = bms_add_member(pserials, (*rinfo).rinfo_serial);
    });

    /* Consider joinclauses generated by EquivalenceClasses, too */
    eclauses =
        generate_join_implied_equalities(root, join_and_req, required_outer, joinrel, null_mut());
    /* We only want ones that aren't movable to lower levels */
    dropped_ecs = NIL;
    foreach!(lc, eclauses, {
        let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

        Assert!(join_clause_is_movable_into(
            rinfo,
            (*joinrel).relids,
            join_and_req
        ));
        if join_clause_is_movable_into(rinfo, (*(*outer_path).parent).relids, outer_and_req) {
            continue; /* drop if movable into LHS */
        }
        if join_clause_is_movable_into(rinfo, (*(*inner_path).parent).relids, inner_and_req) {
            /* drop if movable into RHS, but remember EC for use below */
            Assert!((*rinfo).left_ec == (*rinfo).right_ec);
            dropped_ecs = lappend(dropped_ecs, (*rinfo).left_ec as *mut c_void);
            continue;
        }
        pclauses = lappend(pclauses, rinfo as *mut c_void);
    });

    /*
     * EquivalenceClasses are harder to deal with than we could wish, because
     * of the fact that a given EC can generate different clauses depending on
     * context.  Suppose we have an EC {X.X, Y.Y, Z.Z} where X and Y are the
     * LHS and RHS of the current join and Z is in required_outer, and further
     * suppose that the inner_path is parameterized by both X and Z.  The code
     * above will have produced either Z.Z = X.X or Z.Z = Y.Y from that EC,
     * and in the latter case will have discarded it as being movable into the
     * RHS.  However, the EC machinery might have produced either Y.Y = X.X or
     * Y.Y = Z.Z as the EC enforcement clause within the inner_path; it will
     * not have produced both, and we can't readily tell from here which one
     * it did pick.  If we add no clause to this join, we'll end up with
     * insufficient enforcement of the EC; either Z.Z or X.X will fail to be
     * constrained to be equal to the other members of the EC.  (When we come
     * to join Z to this X/Y path, we will certainly drop whichever EC clause
     * is generated at that join, so this omission won't get fixed later.)
     *
     * To handle this, for each EC we discarded such a clause from, try to
     * generate a clause connecting the required_outer rels to the join's LHS
     * ("Z.Z = X.X" in the terms of the above example).  If successful, and if
     * the clause can't be moved to the LHS, add it to the current join's
     * restriction clauses.  (If an EC cannot generate such a clause then it
     * has nothing that needs to be enforced here, while if the clause can be
     * moved into the LHS then it should have been enforced within that path.)
     *
     * In cases where an EC needs to constrain EC members that are newly
     * computable at this join, it can emit clauses that it already returned
     * above and we accepted into pclauses.  Hence, do a final list-membership
     * check before accepting more clauses.  (Pointer comparison should be
     * enough to detect duplicates, since ECs cache derived clauses.)
     *
     * Note that we don't need similar processing for ECs whose clause was
     * considered to be movable into the LHS, because the LHS can't refer to
     * the RHS so there is no comparable ambiguity about what it might
     * actually be enforcing internally.
     */
    if !dropped_ecs.is_null() {
        let real_outer_and_req: Relids;

        real_outer_and_req = bms_union((*(*outer_path).parent).relids, required_outer);
        eclauses = generate_join_implied_equalities_for_ecs(
            root,
            dropped_ecs,
            real_outer_and_req,
            required_outer,
            (*outer_path).parent,
        );
        foreach!(lc, eclauses, {
            let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

            Assert!(join_clause_is_movable_into(
                rinfo,
                (*(*outer_path).parent).relids,
                real_outer_and_req
            ));
            if join_clause_is_movable_into(rinfo, (*(*outer_path).parent).relids, outer_and_req) {
                continue; /* drop if movable into LHS */
            }
            if list_member_ptr(pclauses, rinfo as *const c_void) {
                continue; /* drop if already accepted */
            }
            pclauses = lappend(pclauses, rinfo as *mut c_void);
        });
    }

    /*
     * Now, attach the identified moved-down clauses to the caller's
     * restrict_clauses list.  By using list_concat in this order, we leave
     * the original list structure of restrict_clauses undamaged.
     */
    *restrict_clauses = list_concat(pclauses, *restrict_clauses);

    /* If we already have a PPI for this parameterization, just return it */
    ppi = find_param_path_info(joinrel, required_outer);
    if !ppi.is_null() {
        return ppi;
    }

    /* Estimate the number of rows returned by the parameterized join */
    rows = get_parameterized_joinrel_size(
        root,
        joinrel,
        outer_path,
        inner_path,
        sjinfo,
        *restrict_clauses,
    );

    /*
     * And now we can build the ParamPathInfo.  No point in saving the
     * input-pair-dependent clause list, though.
     *
     * Note: in GEQO mode, we'll be called in a temporary memory context, but
     * the joinrel structure is there too, so no problem.
     */
    ppi = makeNode::<ParamPathInfo>(T_ParamPathInfo);
    (*ppi).ppi_req_outer = required_outer;
    (*ppi).ppi_rows = rows;
    (*ppi).ppi_clauses = NIL;
    (*ppi).ppi_serials = null_mut();
    (*joinrel).ppilist = lappend((*joinrel).ppilist, ppi as *mut c_void);

    ppi
}

/*
 * get_appendrel_parampathinfo
 *		Get the ParamPathInfo for a parameterized path for an append relation.
 *
 * For an append relation, the rowcount estimate will just be the sum of
 * the estimates for its children.  However, we still need a ParamPathInfo
 * to flag the fact that the path requires parameters.  So this just creates
 * a suitable struct with zero ppi_rows (and no ppi_clauses either, since
 * the Append node isn't responsible for checking quals).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_appendrel_parampathinfo(
    appendrel: *mut RelOptInfo,
    required_outer: Relids,
) -> *mut ParamPathInfo {
    let mut ppi: *mut ParamPathInfo;

    /* If rel has LATERAL refs, every path for it should account for them */
    Assert!(bms_is_subset((*appendrel).lateral_relids, required_outer));

    /* Unparameterized paths have no ParamPathInfo */
    if bms_is_empty(required_outer) {
        return null_mut();
    }

    Assert!(!bms_overlap((*appendrel).relids, required_outer));

    /* If we already have a PPI for this parameterization, just return it */
    ppi = find_param_path_info(appendrel, required_outer);
    if !ppi.is_null() {
        return ppi;
    }

    /* Else build the ParamPathInfo */
    ppi = makeNode::<ParamPathInfo>(T_ParamPathInfo);
    (*ppi).ppi_req_outer = required_outer;
    (*ppi).ppi_rows = 0.0;
    (*ppi).ppi_clauses = NIL;
    (*ppi).ppi_serials = null_mut();
    (*appendrel).ppilist = lappend((*appendrel).ppilist, ppi as *mut c_void);

    ppi
}

/*
 * get_wrapper_parampathinfo
 *		Get the ParamPathInfo for a parameterized wrapper path.
 *
 * If a wrapper-type path, such as a MaterialPath, might be parameterized,
 * use this function to compute its param_info.  This is suitable only when
 * the wrapper path cannot add or remove any parameterization from its
 * subpath, which typically means that it evaluates no quals nor tlist
 * expressions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_wrapper_parampathinfo(subpath: *mut Path) -> *mut ParamPathInfo {
    /*
     * Currently we just re-use the subpath's ParamPathInfo, if any.  The
     * ppi_req_outer value is correct given the assumption stated above, and
     * none of the other fields are required to be valid for a wrapper path.
     */
    (*subpath).param_info
}

/*
 * Returns a ParamPathInfo for the parameterization given by required_outer, if
 * already available in the given rel. Returns NULL otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_param_path_info(
    rel: *mut RelOptInfo,
    required_outer: Relids,
) -> *mut ParamPathInfo {
    let mut lc: *mut ListCell;

    foreach!(lc, (*rel).ppilist, {
        let ppi: *mut ParamPathInfo = *lfirst(lc) as *mut ParamPathInfo;

        if bms_equal((*ppi).ppi_req_outer, required_outer) {
            return ppi;
        }
    });

    null_mut()
}

/*
 * get_param_path_clause_serials
 *		Given a parameterized Path, return the set of pushed-down clauses
 *		(identified by rinfo_serial numbers) enforced within the Path.
 *
 * Callers should use this in preference to fetching ppi_serials themselves.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_param_path_clause_serials(path: *mut Path) -> *mut Bitmapset {
    if (*path).param_info.is_null() {
        return null_mut(); /* not parameterized */
    }

    match nodeTag(path) {
        T_NestPath | T_MergePath | T_HashPath => {
            /*
             * For a join path, combine clauses enforced within either
             * input path with those enforced as joinrestrictinfo in this
             * path.  Note that joinrestrictinfo may include some
             * non-pushed-down clauses, but for current purposes it's okay
             * if we include those in the result.  (To be more careful, we
             * could check for clause_relids overlapping the path
             * parameterization, but it's not worth the cycles for now.)
             */
            let jpath: *mut JoinPath = path as *mut JoinPath;
            let mut pserials: *mut Bitmapset;
            let mut lc: *mut ListCell;

            pserials = null_mut();
            pserials = bms_add_members(
                pserials,
                get_param_path_clause_serials((*jpath).outerjoinpath),
            );
            pserials = bms_add_members(
                pserials,
                get_param_path_clause_serials((*jpath).innerjoinpath),
            );
            foreach!(lc, (*jpath).joinrestrictinfo, {
                let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

                pserials = bms_add_member(pserials, (*rinfo).rinfo_serial);
            });
            pserials
        }
        T_AppendPath => {
            /*
             * For an appendrel, take the intersection of the sets of
             * clauses enforced in each input path.
             */
            let apath: *mut AppendPath = path as *mut AppendPath;
            let mut pserials: *mut Bitmapset;
            let mut lc: *mut ListCell;

            pserials = null_mut();
            foreach!(lc, (*apath).subpaths, {
                let subpath: *mut Path = *lfirst(lc) as *mut Path;
                let subserials: *mut Bitmapset;

                subserials = get_param_path_clause_serials(subpath);
                if lc == list_head((*apath).subpaths) {
                    pserials = bms_copy(subserials);
                } else {
                    pserials = bms_int_members(pserials, subserials);
                }
                if bms_is_empty(pserials) {
                    break; /* no point in continuing */
                }
            });
            pserials
        }
        T_MergeAppendPath => {
            /*
             * We don't currently support parameterized MergeAppend paths, as
             * explained in the comments for generate_orderedappend_paths.
             */
            Assert!(false);
            null_mut()
        }
        T_GatherPath | T_GatherMergePath => {
            /*
             * Gather and GatherMerge paths are never parameterized, since we
             * don't generate parameterized partial paths (see
             * add_partial_path).
             */
            Assert!(false);
            null_mut()
        }

        /*
         * A path that merely wraps another path enforces no clauses of
         * its own, so recurse through such paths.  We can't just use its
         * ppi_serials, as that is the same as the subpath's, and won't be
         * valid for join or append subpaths.  The set of path types
         * listed here should match the set for which pathnode.c uses
         * get_wrapper_parampathinfo().
         */
        T_MaterialPath => get_param_path_clause_serials((*(path as *mut MaterialPath)).subpath),
        T_MemoizePath => get_param_path_clause_serials((*(path as *mut MemoizePath)).subpath),
        T_ProjectionPath => get_param_path_clause_serials((*(path as *mut ProjectionPath)).subpath),
        T_SortPath => get_param_path_clause_serials((*(path as *mut SortPath)).subpath),
        T_IncrementalSortPath => {
            get_param_path_clause_serials((*(path as *mut IncrementalSortPath)).spath.subpath)
        }
        T_UniquePath => get_param_path_clause_serials((*(path as *mut UniquePath)).subpath),
        T_AggPath => get_param_path_clause_serials((*(path as *mut AggPath)).subpath),
        T_GroupingSetsPath => {
            get_param_path_clause_serials((*(path as *mut GroupingSetsPath)).subpath)
        }
        _ => {
            /*
             * Otherwise, it's a baserel path and we can use the
             * previously-computed set of serial numbers.
             */
            (*(*path).param_info).ppi_serials
        }
    }
}

/*
 * build_joinrel_partition_info
 *		Checks if the two relations being joined can use partitionwise join
 *		and if yes, initialize partitioning information of the resulting
 *		partitioned join relation.
 */
unsafe fn build_joinrel_partition_info(
    root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
    sjinfo: *mut SpecialJoinInfo,
    restrictlist: *mut List,
) {
    let part_scheme: PartitionScheme;

    /* Nothing to do if partitionwise join technique is disabled. */
    if ((*joinrel).pgs_mask & PGS_CONSIDER_PARTITIONWISE as uint64) == 0 {
        Assert!(!IS_PARTITIONED_REL(joinrel));
        return;
    }

    /*
     * We can only consider this join as an input to further partitionwise
     * joins if (a) the input relations are partitioned and have
     * consider_partitionwise_join=true, (b) the partition schemes match, and
     * (c) we can identify an equi-join between the partition keys.  Note that
     * if it were possible for have_partkey_equi_join to return different
     * answers for the same joinrel depending on which join ordering we try
     * first, this logic would break.  That shouldn't happen, though, because
     * of the way the query planner deduces implied equalities and reorders
     * the joins.  Please see optimizer/README for details.
     */
    if (*outer_rel).part_scheme.is_null()
        || (*inner_rel).part_scheme.is_null()
        || !(*outer_rel).consider_partitionwise_join
        || !(*inner_rel).consider_partitionwise_join
        || (*outer_rel).part_scheme != (*inner_rel).part_scheme
        || !have_partkey_equi_join(
            root,
            joinrel,
            outer_rel,
            inner_rel,
            (*sjinfo).jointype,
            restrictlist,
        )
    {
        Assert!(!IS_PARTITIONED_REL(joinrel));
        return;
    }

    part_scheme = (*outer_rel).part_scheme;

    /*
     * This function will be called only once for each joinrel, hence it
     * should not have partitioning fields filled yet.
     */
    Assert!(
        (*joinrel).part_scheme.is_null()
            && (*joinrel).partexprs.is_null()
            && (*joinrel).nullable_partexprs.is_null()
            && (*joinrel).part_rels.is_null()
            && (*joinrel).boundinfo.is_null()
    );

    /*
     * If the join relation is partitioned, it uses the same partitioning
     * scheme as the joining relations.
     *
     * Note: we calculate the partition bounds, number of partitions, and
     * child-join relations of the join relation in try_partitionwise_join().
     */
    (*joinrel).part_scheme = part_scheme;
    set_joinrel_partition_key_exprs(joinrel, outer_rel, inner_rel, (*sjinfo).jointype);

    /*
     * Set the consider_partitionwise_join flag.
     */
    Assert!((*outer_rel).consider_partitionwise_join);
    Assert!((*inner_rel).consider_partitionwise_join);
    (*joinrel).consider_partitionwise_join = true;
}

/*
 * have_partkey_equi_join
 *
 * Returns true if there exist equi-join conditions involving pairs
 * of matching partition keys of the relations being joined for all
 * partition keys.
 */
unsafe fn have_partkey_equi_join(
    root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    rel1: *mut RelOptInfo,
    rel2: *mut RelOptInfo,
    jointype: JoinType,
    restrictlist: *mut List,
) -> bool {
    let part_scheme: PartitionScheme = (*rel1).part_scheme;
    /* uninitialized in the C */
    let mut pk_known_equal: [bool; PARTITION_MAX_KEYS as usize] =
        [false; PARTITION_MAX_KEYS as usize];
    let mut num_equal_pks: c_int;
    let mut lc: *mut ListCell;

    /*
     * This function must only be called when the joined relations have same
     * partitioning scheme.
     */
    Assert!((*rel1).part_scheme == (*rel2).part_scheme);
    Assert!(!part_scheme.is_null());

    /* We use a bool array to track which partkey columns are known equal */
    memset(
        pk_known_equal.as_mut_ptr() as *mut c_void,
        0,
        size_of_val(&pk_known_equal),
    );
    /* ... as well as a count of how many are known equal */
    num_equal_pks = 0;

    /* First, look through the join's restriction clauses */
    foreach!(lc, restrictlist, {
        let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc);
        let opexpr: *mut OpExpr;
        let mut expr1: *mut Expr;
        let mut expr2: *mut Expr;
        let strict_op: bool;
        let ipk1: c_int;
        let ipk2: c_int;

        /* If processing an outer join, only use its own join clauses. */
        if IS_OUTER_JOIN(jointype) && RINFO_IS_PUSHED_DOWN(rinfo, (*joinrel).relids) {
            continue;
        }

        /* Skip clauses which can not be used for a join. */
        if !(*rinfo).can_join {
            continue;
        }

        /* Skip clauses which are not equality conditions. */
        if (*rinfo).mergeopfamilies.is_null() && !OidIsValid((*rinfo).hashjoinoperator) {
            continue;
        }

        /* Should be OK to assume it's an OpExpr. */
        opexpr = castNode::<OpExpr, _>(T_OpExpr, (*rinfo).clause);

        /* Match the operands to the relation. */
        if bms_is_subset((*rinfo).left_relids, (*rel1).relids)
            && bms_is_subset((*rinfo).right_relids, (*rel2).relids)
        {
            expr1 = *linitial((*opexpr).args) as *mut Expr;
            expr2 = *lsecond((*opexpr).args) as *mut Expr;
        } else if bms_is_subset((*rinfo).left_relids, (*rel2).relids)
            && bms_is_subset((*rinfo).right_relids, (*rel1).relids)
        {
            expr1 = *lsecond((*opexpr).args) as *mut Expr;
            expr2 = *linitial((*opexpr).args) as *mut Expr;
        } else {
            continue;
        }

        /*
         * Now we need to know whether the join operator is strict; see
         * comments in pathnodes.h.
         */
        strict_op = op_strict((*opexpr).opno);

        /*
         * Vars appearing in the relation's partition keys will not have any
         * varnullingrels, but those in expr1 and expr2 will if we're above
         * outer joins that could null the respective rels.  It's okay to
         * match anyway, if the join operator is strict.
         */
        if strict_op {
            if bms_overlap((*rel1).relids, (*root).outer_join_rels) {
                expr1 =
                    remove_nulling_relids(expr1 as *mut Node, (*root).outer_join_rels, null_mut())
                        as *mut Expr;
            }
            if bms_overlap((*rel2).relids, (*root).outer_join_rels) {
                expr2 =
                    remove_nulling_relids(expr2 as *mut Node, (*root).outer_join_rels, null_mut())
                        as *mut Expr;
            }
        }

        /*
         * Only clauses referencing the partition keys are useful for
         * partitionwise join.
         */
        ipk1 = match_expr_to_partition_keys(expr1, rel1, strict_op);
        if ipk1 < 0 {
            continue;
        }
        ipk2 = match_expr_to_partition_keys(expr2, rel2, strict_op);
        if ipk2 < 0 {
            continue;
        }

        /*
         * If the clause refers to keys at different ordinal positions, it can
         * not be used for partitionwise join.
         */
        if ipk1 != ipk2 {
            continue;
        }

        /* Ignore clause if we already proved these keys equal. */
        if *pk_known_equal.as_ptr().offset(ipk1 as isize) {
            continue;
        }

        /* Reject if the partition key collation differs from the clause's. */
        if *(*(*rel1).part_scheme).partcollation.offset(ipk1 as isize) != (*opexpr).inputcollid {
            return false;
        }

        /*
         * The clause allows partitionwise join only if it uses the same
         * operator family as that specified by the partition key.
         */
        if (*part_scheme).strategy as c_int == PARTITION_STRATEGY_HASH as c_int {
            if !OidIsValid((*rinfo).hashjoinoperator)
                || !op_in_opfamily(
                    (*rinfo).hashjoinoperator,
                    *(*part_scheme).partopfamily.offset(ipk1 as isize),
                )
            {
                continue;
            }
        } else if !list_member_oid(
            (*rinfo).mergeopfamilies,
            *(*part_scheme).partopfamily.offset(ipk1 as isize),
        ) {
            continue;
        }

        /* Mark the partition key as having an equi-join clause. */
        *pk_known_equal.as_mut_ptr().offset(ipk1 as isize) = true;

        /* We can stop examining clauses once we prove all keys equal. */
        num_equal_pks += 1;
        if num_equal_pks == (*part_scheme).partnatts as c_int {
            return true;
        }
    });

    /*
     * Also check to see if any keys are known equal by equivclass.c.  In most
     * cases there would have been a join restriction clause generated from
     * any EC that had such knowledge, but there might be no such clause, or
     * it might happen to constrain other members of the ECs than the ones we
     * are looking for.
     */
    let mut ipk: c_int = 0;
    while ipk < (*part_scheme).partnatts as c_int {
        let btree_opfamily: Oid;

        /* Ignore if we already proved these keys equal. */
        if *pk_known_equal.as_ptr().offset(ipk as isize) {
            ipk += 1;
            continue;
        }

        /*
         * We need a btree opfamily to ask equivclass.c about.  If the
         * partopfamily is a hash opfamily, look up its equality operator, and
         * select some btree opfamily that that operator is part of.  (Any
         * such opfamily should be good enough, since equivclass.c will track
         * multiple opfamilies as appropriate.)
         */
        if (*part_scheme).strategy as c_int == PARTITION_STRATEGY_HASH as c_int {
            let eq_op: Oid;
            let eq_opfamilies: *mut List;

            eq_op = get_opfamily_member(
                *(*part_scheme).partopfamily.offset(ipk as isize),
                *(*part_scheme).partopcintype.offset(ipk as isize),
                *(*part_scheme).partopcintype.offset(ipk as isize),
                HTEqualStrategyNumber as int16,
            );
            if !OidIsValid(eq_op) {
                break; /* we're not going to succeed */
            }
            eq_opfamilies = get_mergejoin_opfamilies(eq_op);
            if eq_opfamilies == NIL {
                break; /* we're not going to succeed */
            }
            btree_opfamily = linitial_oid(eq_opfamilies);
        } else {
            btree_opfamily = *(*part_scheme).partopfamily.offset(ipk as isize);
        }

        /*
         * We consider only non-nullable partition keys here; nullable ones
         * would not be treated as part of the same equivalence classes as
         * non-nullable ones.
         */
        foreach!(lc, *(*rel1).partexprs.offset(ipk as isize), {
            let expr1: *mut Node = *lfirst(lc) as *mut Node;
            let mut lc2: *mut ListCell;
            let partcoll1: Oid = *(*(*rel1).part_scheme).partcollation.offset(ipk as isize);
            let exprcoll1: Oid = exprCollation(expr1);

            foreach!(lc2, *(*rel2).partexprs.offset(ipk as isize), {
                let expr2: *mut Node = *lfirst(lc2) as *mut Node;

                if exprs_known_equal(root, expr1, expr2, btree_opfamily) {
                    /*
                     * Ensure that the collation of the expression matches
                     * that of the partition key. Checking just one collation
                     * (partcoll1 and exprcoll1) suffices because partcoll1
                     * and partcoll2, as well as exprcoll1 and exprcoll2,
                     * should be identical. This holds because both rel1 and
                     * rel2 use the same PartitionScheme and expr1 and expr2
                     * are equal.
                     */
                    if partcoll1 == exprcoll1 {
                        let partcoll2: Oid /* PG_USED_FOR_ASSERTS_ONLY */ =
                            *(*(*rel2).part_scheme).partcollation.offset(ipk as isize);
                        let exprcoll2: Oid /* PG_USED_FOR_ASSERTS_ONLY */ = exprCollation(expr2);

                        Assert!(partcoll2 == exprcoll2);
                        *pk_known_equal.as_mut_ptr().offset(ipk as isize) = true;
                        break;
                    }
                }
            });
            if *pk_known_equal.as_ptr().offset(ipk as isize) {
                break;
            }
        });

        if *pk_known_equal.as_ptr().offset(ipk as isize) {
            /* We can stop examining keys once we prove all keys equal. */
            num_equal_pks += 1;
            if num_equal_pks == (*part_scheme).partnatts as c_int {
                return true;
            }
        } else {
            break; /* no chance to succeed, give up */
        }
        ipk += 1;
    }

    false
}

/*
 * match_expr_to_partition_keys
 *
 * Tries to match an expression to one of the nullable or non-nullable
 * partition keys of "rel".  Returns the matched key's ordinal position,
 * or -1 if the expression could not be matched to any of the keys.
 *
 * strict_op must be true if the expression will be compared with the
 * partition key using a strict operator.  This allows us to consider
 * nullable as well as nonnullable partition keys.
 */
unsafe fn match_expr_to_partition_keys(
    mut expr: *mut Expr,
    rel: *mut RelOptInfo,
    strict_op: bool,
) -> c_int {
    let mut cnt: c_int;

    /* This function should be called only for partitioned relations. */
    Assert!(!(*rel).part_scheme.is_null());
    Assert!(!(*rel).partexprs.is_null());
    Assert!(!(*rel).nullable_partexprs.is_null());

    /* Remove any relabel decorations. */
    while IsA(expr, T_RelabelType) {
        expr = (*castNode::<RelabelType, _>(T_RelabelType, expr)).arg;
    }

    cnt = 0;
    while cnt < (*(*rel).part_scheme).partnatts as c_int {
        let mut lc: *mut ListCell;

        /* We can always match to the non-nullable partition keys. */
        foreach!(lc, *(*rel).partexprs.offset(cnt as isize), {
            if equal(*lfirst(lc), expr as *const c_void) {
                return cnt;
            }
        });

        if !strict_op {
            cnt += 1;
            continue;
        }

        /*
         * If it's a strict join operator then a NULL partition key on one
         * side will not join to any partition key on the other side, and in
         * particular such a row can't join to a row from a different
         * partition on the other side.  So, it's okay to search the nullable
         * partition keys as well.
         */
        foreach!(lc, *(*rel).nullable_partexprs.offset(cnt as isize), {
            if equal(*lfirst(lc), expr as *const c_void) {
                return cnt;
            }
        });
        cnt += 1;
    }

    -1
}

/*
 * set_joinrel_partition_key_exprs
 *		Initialize partition key expressions for a partitioned joinrel.
 */
unsafe fn set_joinrel_partition_key_exprs(
    joinrel: *mut RelOptInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
    jointype: JoinType,
) {
    pg_func!(set_joinrel_partition_key_exprs);
    let part_scheme: PartitionScheme = (*joinrel).part_scheme;
    let partnatts: c_int = (*part_scheme).partnatts as c_int;

    (*joinrel).partexprs = palloc0_array::<*mut List>(partnatts as Size);
    (*joinrel).nullable_partexprs = palloc0_array::<*mut List>(partnatts as Size);

    /*
     * The joinrel's partition expressions are the same as those of the input
     * rels, but we must properly classify them as nullable or not in the
     * joinrel's output.  (Also, we add some more partition expressions if
     * it's a FULL JOIN.)
     */
    let mut cnt: c_int = 0;
    while cnt < partnatts {
        /* mark these const to enforce that we copy them properly */
        let outer_expr: *const List = *(*outer_rel).partexprs.offset(cnt as isize);
        let outer_null_expr: *const List = *(*outer_rel).nullable_partexprs.offset(cnt as isize);
        let inner_expr: *const List = *(*inner_rel).partexprs.offset(cnt as isize);
        let inner_null_expr: *const List = *(*inner_rel).nullable_partexprs.offset(cnt as isize);
        let mut partexpr: *mut List = NIL;
        /* the C's initializer, which every case of the switch overwrites */
        #[allow(unused_assignments)]
        let mut nullable_partexpr: *mut List = NIL;
        let mut lc: *mut ListCell;

        match jointype {
            /*
             * A join relation resulting from an INNER join may be
             * regarded as partitioned by either of the inner and outer
             * relation keys.  For example, A INNER JOIN B ON A.a = B.b
             * can be regarded as partitioned on either A.a or B.b.  So we
             * add both keys to the joinrel's partexpr lists.  However,
             * anything that was already nullable still has to be treated
             * as nullable.
             */
            JOIN_INNER => {
                partexpr = list_concat_copy(outer_expr, inner_expr);
                nullable_partexpr = list_concat_copy(outer_null_expr, inner_null_expr);
            }

            /*
             * A join relation resulting from a SEMI or ANTI join may be
             * regarded as partitioned by the outer relation keys.  The
             * inner relation's keys are no longer interesting; since they
             * aren't visible in the join output, nothing could join to
             * them.
             */
            JOIN_SEMI | JOIN_ANTI => {
                partexpr = list_copy(outer_expr);
                nullable_partexpr = list_copy(outer_null_expr);
            }

            /*
             * A join relation resulting from a LEFT OUTER JOIN likewise
             * may be regarded as partitioned on the (non-nullable) outer
             * relation keys.  The inner (nullable) relation keys are okay
             * as partition keys for further joins as long as they involve
             * strict join operators.
             */
            JOIN_LEFT => {
                partexpr = list_copy(outer_expr);
                nullable_partexpr = list_concat_copy(inner_expr, outer_null_expr);
                nullable_partexpr = list_concat(nullable_partexpr, inner_null_expr);
            }

            /*
             * For FULL OUTER JOINs, both relations are nullable, so the
             * resulting join relation may be regarded as partitioned on
             * either of inner and outer relation keys, but only for joins
             * that involve strict join operators.
             */
            JOIN_FULL => {
                nullable_partexpr = list_concat_copy(outer_expr, inner_expr);
                nullable_partexpr = list_concat(nullable_partexpr, outer_null_expr);
                nullable_partexpr = list_concat(nullable_partexpr, inner_null_expr);

                /*
                 * Also add CoalesceExprs corresponding to each possible
                 * full-join output variable (that is, left side coalesced to
                 * right side), so that we can match equijoin expressions
                 * using those variables.  We really only need these for
                 * columns merged by JOIN USING, and only with the pairs of
                 * input items that correspond to the data structures that
                 * parse analysis would build for such variables.  But it's
                 * hard to tell which those are, so just make all the pairs.
                 * Extra items in the nullable_partexprs list won't cause big
                 * problems.  (It's possible that such items will get matched
                 * to user-written COALESCEs, but it should still be valid to
                 * partition on those, since they're going to be either the
                 * partition column or NULL; it's the same argument as for
                 * partitionwise nesting of any outer join.)  We assume no
                 * type coercions are needed to make the coalesce expressions,
                 * since columns of different types won't have gotten
                 * classified as the same PartitionScheme.  Note that we
                 * intentionally leave out the varnullingrels decoration that
                 * would ordinarily appear on the Vars inside these
                 * CoalesceExprs, because have_partkey_equi_join will strip
                 * varnullingrels from the expressions it will compare to the
                 * partexprs.
                 */
                foreach!(lc, list_concat_copy(outer_expr, outer_null_expr), {
                    let larg: *mut Node = *lfirst(lc) as *mut Node;
                    let mut lc2: *mut ListCell;

                    foreach!(lc2, list_concat_copy(inner_expr, inner_null_expr), {
                        let rarg: *mut Node = *lfirst(lc2) as *mut Node;
                        let c: *mut CoalesceExpr = makeNode::<CoalesceExpr>(T_CoalesceExpr);

                        (*c).coalescetype = exprType(larg);
                        (*c).coalescecollid = exprCollation(larg);
                        (*c).args = list_make2(larg, rarg);
                        (*c).location = -1;
                        nullable_partexpr = lappend(nullable_partexpr, c as *mut c_void);
                    });
                });
            }

            _ => {
                elog!(ERROR, "unrecognized join type: %d", jointype as c_int);
            }
        }

        *(*joinrel).partexprs.offset(cnt as isize) = partexpr;
        *(*joinrel).nullable_partexprs.offset(cnt as isize) = nullable_partexpr;
        cnt += 1;
    }
}

/*
 * build_child_join_reltarget
 *	  Set up a child-join relation's reltarget from a parent-join relation.
 */
unsafe fn build_child_join_reltarget(
    root: *mut PlannerInfo,
    parentrel: *mut RelOptInfo,
    childrel: *mut RelOptInfo,
    nappinfos: c_int,
    appinfos: *mut *mut AppendRelInfo,
) {
    /* Build the targetlist */
    (*(*childrel).reltarget).exprs = adjust_appendrel_attrs(
        root,
        (*(*parentrel).reltarget).exprs as *mut Node,
        nappinfos,
        appinfos,
    ) as *mut List;

    /* Set the cost and width fields */
    (*(*childrel).reltarget).cost.startup = (*(*parentrel).reltarget).cost.startup;
    (*(*childrel).reltarget).cost.per_tuple = (*(*parentrel).reltarget).cost.per_tuple;
    (*(*childrel).reltarget).width = (*(*parentrel).reltarget).width;
}

/*
 * create_rel_agg_info
 *	  Create the RelAggInfo structure for the given relation if it can produce
 *	  grouped paths.  The given relation is the non-grouped one which has the
 *	  reltarget already constructed.
 *
 * calculate_grouped_rows: if true, calculate the estimated number of grouped
 * rows for the relation.  If false, skip the estimation to avoid unnecessary
 * planning overhead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn create_rel_agg_info(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    calculate_grouped_rows: bool,
) -> *mut RelAggInfo {
    let mut lc: *mut ListCell;
    let result: *mut RelAggInfo;
    let agg_input: *mut PathTarget;
    let target: *mut PathTarget;
    let mut group_clauses: *mut List = NIL;
    let mut group_exprs: *mut List = NIL;

    /*
     * The lists of aggregate expressions and grouping expressions should have
     * been constructed.
     */
    Assert!((*root).agg_clause_list != NIL);
    Assert!((*root).group_expr_list != NIL);

    /*
     * If this is a child rel, the grouped rel for its parent rel must have
     * been created if it can.  So we can just use parent's RelAggInfo if
     * there is one, with appropriate variable substitutions.
     */
    if IS_OTHER_REL(rel) {
        let grouped_rel: *mut RelOptInfo;
        let agg_info: *mut RelAggInfo;

        grouped_rel = (*(*rel).top_parent).grouped_rel;
        if grouped_rel.is_null() {
            return null_mut();
        }

        Assert!(IS_GROUPED_REL(grouped_rel));

        /* Must do multi-level transformation */
        agg_info = adjust_appendrel_attrs_multilevel(
            root,
            (*grouped_rel).agg_info as *mut Node,
            rel,
            (*rel).top_parent,
        ) as *mut RelAggInfo;

        (*agg_info).apply_agg_at = null_mut(); /* caller will change this later */

        if calculate_grouped_rows {
            (*agg_info).grouped_rows = estimate_num_groups(
                root,
                (*agg_info).group_exprs,
                (*rel).rows,
                null_mut(),
                null_mut(),
            );

            /*
             * The grouped paths for the given relation are considered useful
             * iff the average group size is no less than
             * min_eager_agg_group_size.
             */
            (*agg_info).agg_useful =
                ((*rel).rows / (*agg_info).grouped_rows) >= min_eager_agg_group_size;
        }

        return agg_info;
    }

    /* Check if it's possible to produce grouped paths for this relation. */
    if !eager_aggregation_possible_for_relation(root, rel) {
        return null_mut();
    }

    /*
     * Create targets for the grouped paths and for the input paths of the
     * grouped paths.
     */
    target = create_empty_pathtarget();
    agg_input = create_empty_pathtarget();

    /* ... and initialize these targets */
    if !init_grouping_targets(
        root,
        rel,
        target,
        agg_input,
        &raw mut group_clauses,
        &raw mut group_exprs,
    ) {
        return null_mut();
    }

    /*
     * Eager aggregation is not applicable if there are no available grouping
     * expressions.
     */
    if group_clauses == NIL {
        return null_mut();
    }

    /* Add aggregates to the grouping target */
    foreach!(lc, (*root).agg_clause_list, {
        let ac_info: *mut AggClauseInfo = lfirst_node::<AggClauseInfo>(T_AggClauseInfo, lc);
        let aggref: *mut Aggref;

        Assert!(IsA((*ac_info).aggref, T_Aggref));

        aggref = copyObject((*ac_info).aggref);
        mark_partial_aggref(aggref, AGGSPLIT_INITIAL_SERIAL);

        add_column_to_pathtarget(target, aggref as *mut Expr, 0);
    });

    /* Set the estimated eval cost and output width for both targets */
    set_pathtarget_cost_width(root, target);
    set_pathtarget_cost_width(root, agg_input);

    /* build the RelAggInfo result */
    result = makeNode::<RelAggInfo>(T_RelAggInfo);
    (*result).target = target;
    (*result).agg_input = agg_input;
    (*result).group_clauses = group_clauses;
    (*result).group_exprs = group_exprs;
    (*result).apply_agg_at = null_mut(); /* caller will change this later */

    if calculate_grouped_rows {
        (*result).grouped_rows = estimate_num_groups(
            root,
            (*result).group_exprs,
            (*rel).rows,
            null_mut(),
            null_mut(),
        );

        /*
         * The grouped paths for the given relation are considered useful iff
         * the average group size is no less than min_eager_agg_group_size.
         */
        (*result).agg_useful = ((*rel).rows / (*result).grouped_rows) >= min_eager_agg_group_size;
    }

    result
}

/*
 * eager_aggregation_possible_for_relation
 * 	  Check if it's possible to produce grouped paths for the given relation.
 */
unsafe fn eager_aggregation_possible_for_relation(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
) -> bool {
    let mut lc: *mut ListCell;
    let mut cur_relid: c_int;

    /*
     * Check to see if the given relation is in the nullable side of an outer
     * join.  In this case, we cannot push a partial aggregation down to the
     * relation, because the NULL-extended rows produced by the outer join
     * would not be available when we perform the partial aggregation, while
     * with a non-eager-aggregation plan these rows are available for the
     * top-level aggregation.  Doing so may result in the rows being grouped
     * differently than expected, or produce incorrect values from the
     * aggregate functions.
     */
    cur_relid = -1;
    loop {
        cur_relid = bms_next_member((*rel).relids, cur_relid);
        if cur_relid < 0 {
            break;
        }
        let baserel: *mut RelOptInfo = find_base_rel_ignore_join(root, cur_relid);

        if baserel.is_null() {
            continue; /* ignore outer joins in rel->relids */
        }

        if !bms_is_subset((*baserel).nulling_relids, (*rel).relids) {
            return false;
        }
    }

    /*
     * Similarly, we cannot push a partial aggregation down to a relation on
     * the inner (RHS) side of a semi/anti join.  A semi/anti join does not
     * preserve its inner rows in the join output, so a partial aggregate
     * computed on the inner side would not survive the join and could not be
     * combined by the final aggregation.
     *
     * Note that the inner side of an anti join already carries nulling_relids
     * and so is handled by the outer-join check above.  The case this check
     * adds is a semi join, which has no relid.
     */
    foreach!(lc, (*root).join_info_list, {
        let sjinfo: *mut SpecialJoinInfo = lfirst_node::<SpecialJoinInfo>(T_SpecialJoinInfo, lc);

        if (*sjinfo).jointype != JOIN_SEMI && (*sjinfo).jointype != JOIN_ANTI {
            continue;
        }

        /* rel includes inner-side rels of this join but not its outer side */
        if bms_overlap((*rel).relids, (*sjinfo).min_righthand)
            && !bms_is_subset((*sjinfo).min_lefthand, (*rel).relids)
        {
            return false;
        }
    });

    /*
     * We cannot push a partial aggregation down below a join clause that
     * contains volatile functions, because the clause would then be evaluated
     * once per group rather than once per input row.
     */
    foreach!(lc, (*rel).joininfo, {
        let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc);

        if contain_volatile_functions(rinfo as *mut Node) {
            return false;
        }
    });

    /*
     * For now we don't try to support PlaceHolderVars.
     */
    foreach!(lc, (*(*rel).reltarget).exprs, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;

        if IsA(expr, T_PlaceHolderVar) {
            return false;
        }
    });

    /* Caller should only pass base relations or joins. */
    Assert!((*rel).reloptkind == RELOPT_BASEREL || (*rel).reloptkind == RELOPT_JOINREL);

    /*
     * Check if all aggregate expressions can be evaluated on this relation
     * level.
     */
    foreach!(lc, (*root).agg_clause_list, {
        let ac_info: *mut AggClauseInfo = lfirst_node::<AggClauseInfo>(T_AggClauseInfo, lc);

        Assert!(IsA((*ac_info).aggref, T_Aggref));

        /*
         * Give up if any aggregate requires relations other than the current
         * one.  If the aggregate requires the current relation plus
         * additional relations, grouping the current relation could make some
         * input rows unavailable for the higher aggregate and may reduce the
         * number of input rows it receives.  If the aggregate does not
         * require the current relation at all, it should not be grouped, as
         * we do not support joining two grouped relations.
         */
        if !bms_is_subset((*ac_info).agg_eval_at, (*rel).relids) {
            return false;
        }
    });

    true
}

/*
 * init_grouping_targets
 *	  Initialize the target for grouped paths (target) as well as the target
 *	  for paths that generate input for the grouped paths (agg_input).
 *
 * We also construct the list of SortGroupClauses and the list of grouping
 * expressions for the partial aggregation, and return them in *group_clause
 * and *group_exprs.
 *
 * Return true if the targets could be initialized, false otherwise.
 */
unsafe fn init_grouping_targets(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    target: *mut PathTarget,
    agg_input: *mut PathTarget,
    group_clauses: *mut *mut List,
    group_exprs: *mut *mut List,
) -> bool {
    let mut lc: *mut ListCell;
    let mut possibly_dependent: *mut List = NIL;
    let mut maxSortGroupRef: Index;

    /* Identify the max sortgroupref */
    maxSortGroupRef = 0;
    foreach!(lc, (*root).processed_tlist, {
        let ref_: Index = (*(*lfirst(lc) as *mut TargetEntry)).ressortgroupref;

        if ref_ > maxSortGroupRef {
            maxSortGroupRef = ref_;
        }
    });

    /*
     * At this point, all Vars from this relation that are needed by upper
     * joins or are required in the final targetlist should already be present
     * in its reltarget.  Therefore, we can safely iterate over this
     * relation's reltarget->exprs to construct the PathTarget and grouping
     * clauses for the grouped paths.
     */
    foreach!(lc, (*(*rel).reltarget).exprs, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let sortgroupref: Index;

        /*
         * Given that PlaceHolderVar currently prevents us from doing eager
         * aggregation, the source target cannot contain anything more complex
         * than a Var.
         */
        Assert!(IsA(expr, T_Var));

        /*
         * Get the sortgroupref of the expr if it is found among, or can be
         * deduced from, the original grouping expressions.
         */
        sortgroupref = get_expression_sortgroupref(root, expr);
        if sortgroupref > 0 {
            let sgc: *mut SortGroupClause;

            /* Find the matching SortGroupClause */
            sgc = get_sortgroupref_clause(sortgroupref, (*root).processed_groupClause);
            Assert!((*sgc).tleSortGroupRef <= maxSortGroupRef);

            /*
             * If the target expression is to be used as a grouping key, it
             * should be emitted by the grouped paths that have been pushed
             * down to this relation level.
             */
            add_column_to_pathtarget(target, expr, sortgroupref);

            /*
             * ... and it also should be emitted by the input paths.
             */
            add_column_to_pathtarget(agg_input, expr, sortgroupref);

            /*
             * Record this SortGroupClause and grouping expression.  Note that
             * this SortGroupClause might have already been recorded.
             */
            if !list_member(*group_clauses, sgc as *const c_void) {
                *group_clauses = lappend(*group_clauses, sgc as *mut c_void);
                *group_exprs = lappend(*group_exprs, expr as *mut c_void);
            }
        } else if is_var_needed_by_join(root, expr as *mut Var, rel) {
            /*
             * The expression is needed for an upper join but is neither in
             * the GROUP BY clause nor derivable from it using EC (otherwise,
             * it would have already been included in the targets above).  We
             * need to create a special SortGroupClause for this expression.
             *
             * It is important to include such expressions in the grouping
             * keys.  This is essential to ensure that an aggregated row from
             * the partial aggregation matches the other side of the join if
             * and only if each row in the partial group does.  This ensures
             * that all rows within the same partial group share the same
             * 'destiny', which is crucial for maintaining correctness.
             */
            let sgc: *mut SortGroupClause;
            let tce: *mut TypeCacheEntry;
            let equalimageproc: Oid;

            /*
             * But first, check if equality implies image equality for this
             * expression.  If not, we cannot use it as a grouping key.  See
             * comments in create_grouping_expr_infos().
             */
            tce = lookup_type_cache(exprType(expr as *mut Node), TYPECACHE_BTREE_OPFAMILY);
            if !OidIsValid((*tce).btree_opf) || !OidIsValid((*tce).btree_opintype) {
                return false;
            }

            equalimageproc = get_opfamily_proc(
                (*tce).btree_opf,
                (*tce).btree_opintype,
                (*tce).btree_opintype,
                BTEQUALIMAGE_PROC as int16,
            );

            /*
             * If there is no BTEQUALIMAGE_PROC, eager aggregation is assumed
             * to be unsafe.  Otherwise, we call the procedure to check.  We
             * must be careful to pass the expression's actual collation,
             * rather than the data type's default collation, to ensure that
             * non-deterministic collations are correctly handled.
             */
            if !OidIsValid(equalimageproc)
                || !DatumGetBool(OidFunctionCall1Coll(
                    equalimageproc,
                    exprCollation(expr as *mut Node),
                    ObjectIdGetDatum((*tce).btree_opintype),
                ))
            {
                return false;
            }

            /* Create the SortGroupClause. */
            sgc = makeNode::<SortGroupClause>(T_SortGroupClause);

            /* Initialize the SortGroupClause. */
            maxSortGroupRef = maxSortGroupRef.wrapping_add(1);
            (*sgc).tleSortGroupRef = maxSortGroupRef;
            get_sort_group_operators(
                exprType(expr as *mut Node),
                false,
                true,
                false,
                &raw mut (*sgc).sortop,
                &raw mut (*sgc).eqop,
                null_mut(),
                &raw mut (*sgc).hashable,
            );

            /* This expression should be emitted by the grouped paths */
            add_column_to_pathtarget(target, expr, (*sgc).tleSortGroupRef);

            /* ... and it also should be emitted by the input paths. */
            add_column_to_pathtarget(agg_input, expr, (*sgc).tleSortGroupRef);

            /* Record this SortGroupClause and grouping expression */
            *group_clauses = lappend(*group_clauses, sgc as *mut c_void);
            *group_exprs = lappend(*group_exprs, expr as *mut c_void);
        } else if is_var_in_aggref_only(root, expr as *mut Var) {
            /*
             * The expression is referenced by an aggregate function pushed
             * down to this relation and does not appear elsewhere in the
             * targetlist or havingQual.  Add it to 'agg_input' but not to
             * 'target'.
             */
            add_new_column_to_pathtarget(agg_input, expr);
        } else {
            /*
             * The expression may be functionally dependent on other
             * expressions in the target, but we cannot verify this until all
             * target expressions have been constructed.
             */
            possibly_dependent = lappend(possibly_dependent, expr as *mut c_void);
        }
    });

    /*
     * Now we can verify whether an expression is functionally dependent on
     * others.
     */
    foreach!(lc, possibly_dependent, {
        let tvar: *mut Var;
        let mut deps: *mut List = NIL;
        let rte: *mut RangeTblEntry;

        tvar = lfirst_node::<Var>(T_Var, lc);
        rte = *(*root).simple_rte_array.offset((*tvar).varno as isize);

        if check_functional_grouping(
            (*rte).relid,
            (*tvar).varno as Index,
            (*tvar).varlevelsup,
            (*target).exprs,
            &raw mut deps,
        ) {
            /*
             * The expression is functionally dependent on other target
             * expressions, so it can be included in the targets.  Since it
             * will not be used as a grouping key, a sortgroupref is not
             * needed for it.
             */
            add_new_column_to_pathtarget(target, tvar as *mut Expr);
            add_new_column_to_pathtarget(agg_input, tvar as *mut Expr);
        } else {
            /*
             * We may arrive here with a grouping expression that is proven
             * redundant by EquivalenceClass processing, such as 't1.a' in the
             * query below.
             *
             * select max(t1.c) from t t1, t t2 where t1.a = 1 group by t1.a,
             * t1.b;
             *
             * For now we just give up in this case.
             */
            return false;
        }
    });

    true
}

/*
 * is_var_in_aggref_only
 *	  Check whether the given Var appears in aggregate expressions and not
 *	  elsewhere in the targetlist or havingQual.
 */
unsafe fn is_var_in_aggref_only(root: *mut PlannerInfo, var: *mut Var) -> bool {
    let mut lc: *mut ListCell;

    /*
     * Search the list of aggregate expressions for the Var.
     */
    foreach!(lc, (*root).agg_clause_list, {
        let ac_info: *mut AggClauseInfo = lfirst_node::<AggClauseInfo>(T_AggClauseInfo, lc);
        let vars: *mut List;

        Assert!(IsA((*ac_info).aggref, T_Aggref));

        if !bms_is_member((*var).varno, (*ac_info).agg_eval_at) {
            continue;
        }

        vars = pull_var_clause(
            (*ac_info).aggref as *mut Node,
            PVC_RECURSE_AGGREGATES | PVC_RECURSE_WINDOWFUNCS | PVC_RECURSE_PLACEHOLDERS,
        );

        if list_member(vars, var as *const c_void) {
            list_free(vars);
            break;
        }

        list_free(vars);
    });

    !lc.is_null() && !list_member((*root).tlist_vars, var as *const c_void)
}

/*
 * is_var_needed_by_join
 *	  Check if the given Var is needed by joins above the current rel.
 */
unsafe fn is_var_needed_by_join(
    root: *mut PlannerInfo,
    var: *mut Var,
    rel: *mut RelOptInfo,
) -> bool {
    let mut relids: Relids;
    let attno: c_int;
    let baserel: *mut RelOptInfo;

    /*
     * Note that when checking if the Var is needed by joins above, we want to
     * exclude cases where the Var is only needed in the final targetlist.  So
     * include "relation 0" in the check.
     */
    relids = bms_copy((*rel).relids);
    relids = bms_add_member(relids, 0);

    baserel = find_base_rel(root, (*var).varno);
    attno = (*var).varattno as c_int - (*baserel).min_attr as c_int;

    bms_nonempty_difference(*(*baserel).attr_needed.offset(attno as isize), relids)
}

/*
 * get_expression_sortgroupref
 *	  Return the sortgroupref of the given "expr" if it is found among the
 *	  original grouping expressions, or is known equal to any of the original
 *	  grouping expressions due to equivalence relationships.  Return 0 if no
 *	  match is found.
 */
unsafe fn get_expression_sortgroupref(root: *mut PlannerInfo, expr: *mut Expr) -> Index {
    let mut lc: *mut ListCell;

    Assert!(IsA(expr, T_Var));

    foreach!(lc, (*root).group_expr_list, {
        let ge_info: *mut GroupingExprInfo =
            lfirst_node::<GroupingExprInfo>(T_GroupingExprInfo, lc);
        let mut lc1: *mut ListCell;

        Assert!(IsA((*ge_info).expr, T_Var));
        Assert!((*ge_info).sortgroupref > 0);

        if equal(expr as *const c_void, (*ge_info).expr as *const c_void) {
            return (*ge_info).sortgroupref;
        }

        if (*ge_info).ec.is_null()
            || !bms_is_member((*(expr as *mut Var)).varno, (*(*ge_info).ec).ec_relids)
        {
            continue;
        }

        /* The grouping operators can't be applied to a cross-type member */
        if exprType(expr as *mut Node) != exprType((*ge_info).expr as *mut Node) {
            continue;
        }

        /*
         * Scan the EquivalenceClass, looking for a match to the given
         * expression.  We ignore child members here.
         */
        foreach!(lc1, (*(*ge_info).ec).ec_members, {
            let em: *mut EquivalenceMember = *lfirst(lc1) as *mut EquivalenceMember;

            /* Child members should not exist in ec_members */
            Assert!(!(*em).em_is_child);

            if equal(expr as *const c_void, (*em).em_expr as *const c_void) {
                return (*ge_info).sortgroupref;
            }
        });
    });

    /* no match is found */
    0
}
