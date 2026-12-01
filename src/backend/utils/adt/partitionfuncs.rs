/*-------------------------------------------------------------------------
 *
 * partitionfuncs.rs
 *	  Functions for accessing partition-related metadata
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/partitionfuncs.rs
 *
 * Ported from partitionfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pg_partition_tree(_));
pg_check_decl!(pg_partition_root(_));
pg_check_decl!(pg_partition_ancestors(_));

/*
 * Checks if a given relation can be part of a partition tree.  Returns
 * false if the relation cannot be processed, in which case it is up to
 * the caller to decide what to do, by either raising an error or doing
 * something else.
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return false; return true; */
unsafe fn check_rel_can_be_partition(relid: Oid) -> bool {
    let relkind: c_char;
    let relispartition: bool;

    /* Check if relation exists */
    if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum(relid)) {
        return false;
    }

    relkind = get_rel_relkind(relid);
    relispartition = get_rel_relispartition(relid);

    /* Only allow relation types that can appear in partition trees. */
    if !relispartition && !RELKIND_HAS_PARTITIONS(relkind) {
        return false;
    }

    true
}

/*
 * pg_partition_tree
 *
 * Produce a view with one row per member of a partition tree, beginning
 * from the top-most parent given by the caller.  This gives information
 * about each partition, its immediate partitioned parent, if it is
 * a leaf partition and its level in the hierarchy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_partition_tree(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_partition_tree);
    const PG_PARTITION_TREE_COLS: c_int = 4;
    let rootrelid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut funcctx: *mut FuncCallContext;
    let mut partitions: *mut List;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcxt: MemoryContext;
        let mut tupdesc: TupleDesc = null_mut();

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        if !check_rel_can_be_partition(rootrelid) {
            SRF_RETURN_DONE!(fcinfo, funcctx);
        }

        /* switch to memory context appropriate for multiple function calls */
        oldcxt = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /*
         * Find all members of inheritance set.  We only need AccessShareLock
         * on the children for the partition information lookup.
         */
        partitions = find_all_inheritors(rootrelid, AccessShareLock, null_mut());

        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        (*funcctx).tuple_desc = tupdesc;

        /* The only state we need is the partition list */
        (*funcctx).user_fctx = partitions.cast();

        MemoryContextSwitchTo(oldcxt);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    partitions = (*funcctx).user_fctx as *mut List;

    /* uint64 < int is computed in uint64 */
    if (*funcctx).call_cntr < list_length(partitions) as uint64 {
        let result: Datum;
        let mut values: [Datum; PG_PARTITION_TREE_COLS as usize] =
            [0; PG_PARTITION_TREE_COLS as usize];
        let mut nulls: [bool; PG_PARTITION_TREE_COLS as usize] =
            [false; PG_PARTITION_TREE_COLS as usize];
        let tuple: HeapTuple;
        let mut parentid: Oid = InvalidOid;
        let relid: Oid = list_nth_oid(partitions, (*funcctx).call_cntr as c_int);
        let relkind: c_char = get_rel_relkind(relid);
        let mut level: c_int = 0;
        let ancestors: *mut List = get_partition_ancestors(relid);
        let mut lc: *mut ListCell;

        /*
         * Form tuple with appropriate data.
         */

        /* relid */
        values[0] = ObjectIdGetDatum(relid);

        /* parentid */
        if ancestors != NIL {
            parentid = linitial_oid(ancestors);
        }
        if OidIsValid(parentid) {
            values[1] = ObjectIdGetDatum(parentid);
        } else {
            nulls[1] = true;
        }

        /* isleaf */
        values[2] = BoolGetDatum(!RELKIND_HAS_PARTITIONS(relkind));

        /* level */
        if relid != rootrelid {
            foreach!(lc, ancestors, {
                level += 1;
                if lfirst_oid(lc) == rootrelid {
                    break;
                }
            });
        }
        values[3] = Int32GetDatum(level);

        tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
        result = HeapTupleGetDatum(tuple);
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }

    /* done when there are no more elements left */
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * pg_partition_root
 *
 * Returns the top-most parent of the partition tree to which a given
 * relation belongs, or NULL if it's not (or cannot be) part of any
 * partition tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_partition_root(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let rootrelid: Oid;
    let ancestors: *mut List;

    if !check_rel_can_be_partition(relid) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* fetch the list of ancestors */
    ancestors = get_partition_ancestors(relid);

    /*
     * If the input relation is already the top-most parent, just return
     * itself.
     */
    if ancestors == NIL {
        return ObjectIdGetDatum(relid);
    }

    rootrelid = llast_oid(ancestors);
    list_free(ancestors);

    /*
     * "rootrelid" must contain a valid OID, given that the input relation is
     * a valid partition tree member as checked above.
     */
    Assert!(OidIsValid(rootrelid));
    ObjectIdGetDatum(rootrelid)
}

/*
 * pg_partition_ancestors
 *
 * Produces a view with one row per ancestor of the given partition,
 * including the input relation itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_partition_ancestors(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut funcctx: *mut FuncCallContext;
    let mut ancestors: *mut List;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcxt: MemoryContext;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        if !check_rel_can_be_partition(relid) {
            SRF_RETURN_DONE!(fcinfo, funcctx);
        }

        oldcxt = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        ancestors = get_partition_ancestors(relid);
        ancestors = lcons_oid(relid, ancestors);

        /* The only state we need is the ancestors list */
        (*funcctx).user_fctx = ancestors.cast();

        MemoryContextSwitchTo(oldcxt);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    ancestors = (*funcctx).user_fctx as *mut List;

    /* uint64 < int is computed in uint64 */
    if (*funcctx).call_cntr < list_length(ancestors) as uint64 {
        let resultrel: Oid = list_nth_oid(ancestors, (*funcctx).call_cntr as c_int);

        SRF_RETURN_NEXT!(fcinfo, funcctx, ObjectIdGetDatum(resultrel));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}
