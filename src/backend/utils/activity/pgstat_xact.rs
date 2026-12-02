/* -------------------------------------------------------------------------
 *
 * pgstat_xact.rs
 *	  Transactional integration for the cumulative statistics system.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_xact.rs
 *
 * Ported from pgstat_xact.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(AtEOXact_PgStat(_, _));
pg_check_decl!(AtEOSubXact_PgStat(_, _));
pg_check_decl!(AtPrepare_PgStat());
pg_check_decl!(PostPrepare_PgStat());
pg_check_decl!(pgstat_get_xact_stack_level(_));
pg_check_decl!(pgstat_get_transactional_drops(_, _));
pg_check_decl!(pgstat_execute_transactional_drops(_, _, _));
pg_check_decl!(pgstat_create_transactional(_, _, _));
pg_check_decl!(pgstat_drop_transactional(_, _, _));

#[repr(C)]
struct PgStat_PendingDroppedStatsItem {
    item: xl_xact_stats_item,
    is_create: bool,
    node: dlist_node,
}

/* layout of the C struct (sizeof/offsetof, compiled against the C headers) */
const _: () = assert!(size_of::<PgStat_PendingDroppedStatsItem>() == 40);
const _: () = assert!(offset_of!(PgStat_PendingDroppedStatsItem, item) == 0);
const _: () = assert!(offset_of!(PgStat_PendingDroppedStatsItem, is_create) == 16);
const _: () = assert!(offset_of!(PgStat_PendingDroppedStatsItem, node) == 24);

/*
 * static void AtEOXact_PgStat_DroppedStats(PgStat_SubXactStatus *xact_state, bool isCommit);
 * static void AtEOSubXact_PgStat_DroppedStats(PgStat_SubXactStatus *xact_state,
 *                                             bool isCommit, int nestDepth);
 */

static mut pgStatXactStack: *mut PgStat_SubXactStatus = null_mut();

/*
 * Called from access/transam/xact.c at top-level transaction commit/abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_PgStat(isCommit: bool, parallel: bool) {
    let xact_state: *mut PgStat_SubXactStatus;

    AtEOXact_PgStat_Database(isCommit, parallel);

    /* handle transactional stats information */
    xact_state = pgStatXactStack;
    if !xact_state.is_null() {
        Assert!((*xact_state).nest_level == 1);
        Assert!((*xact_state).prev.is_null());

        AtEOXact_PgStat_Relations(xact_state, isCommit);
        AtEOXact_PgStat_DroppedStats(xact_state, isCommit);
    }
    pgStatXactStack = null_mut();

    /* Make sure any stats snapshot is thrown away */
    pgstat_clear_snapshot();
}

/*
 * When committing, drop stats for objects dropped in the transaction. When
 * aborting, drop stats for objects created in the transaction.
 */
unsafe fn AtEOXact_PgStat_DroppedStats(xact_state: *mut PgStat_SubXactStatus, isCommit: bool) {
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */
    let mut not_freed_count: c_int = 0;

    if dclist_count(&raw const (*xact_state).pending_drops) == 0 {
        return;
    }

    dclist_foreach_modify!(iter, &raw mut (*xact_state).pending_drops, {
        let pending: *mut PgStat_PendingDroppedStatsItem =
            dclist_container!(PgStat_PendingDroppedStatsItem, node, iter.cur);
        let it: *mut xl_xact_stats_item = &raw mut (*pending).item;
        let objid: uint64 = (((*it).objid_hi as uint64) << 32) | (*it).objid_lo as uint64;

        if isCommit && !(*pending).is_create {
            /*
             * Transaction that dropped an object committed. Drop the stats
             * too.
             */
            if !pgstat_drop_entry((*it).kind as PgStat_Kind, (*it).dboid, objid, true) {
                not_freed_count += 1;
            }
        } else if !isCommit && (*pending).is_create {
            /*
             * Transaction that created an object aborted. Drop the stats
             * associated with the object.
             */
            if !pgstat_drop_entry((*it).kind as PgStat_Kind, (*it).dboid, objid, true) {
                not_freed_count += 1;
            }
        }

        dclist_delete_from(
            &raw mut (*xact_state).pending_drops,
            &raw mut (*pending).node,
        );
        pfree(pending.cast());
    });

    if not_freed_count > 0 {
        pgstat_request_entry_refs_gc();
    }
}

/*
 * Called from access/transam/xact.c at subtransaction commit/abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_PgStat(isCommit: bool, nestDepth: c_int) {
    let xact_state: *mut PgStat_SubXactStatus;

    /* merge the sub-transaction's transactional stats into the parent */
    xact_state = pgStatXactStack;
    if !xact_state.is_null() && (*xact_state).nest_level >= nestDepth {
        /* delink xact_state from stack immediately to simplify reuse case */
        pgStatXactStack = (*xact_state).prev;

        AtEOSubXact_PgStat_Relations(xact_state, isCommit, nestDepth);
        AtEOSubXact_PgStat_DroppedStats(xact_state, isCommit, nestDepth);

        pfree(xact_state.cast());
    }
}

/*
 * Like AtEOXact_PgStat_DroppedStats(), but for subtransactions.
 */
unsafe fn AtEOSubXact_PgStat_DroppedStats(
    xact_state: *mut PgStat_SubXactStatus,
    isCommit: bool,
    nestDepth: c_int,
) {
    let parent_xact_state: *mut PgStat_SubXactStatus;
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */
    let mut not_freed_count: c_int = 0;

    if dclist_count(&raw const (*xact_state).pending_drops) == 0 {
        return;
    }

    parent_xact_state = pgstat_get_xact_stack_level(nestDepth - 1);

    dclist_foreach_modify!(iter, &raw mut (*xact_state).pending_drops, {
        let pending: *mut PgStat_PendingDroppedStatsItem =
            dclist_container!(PgStat_PendingDroppedStatsItem, node, iter.cur);
        let it: *mut xl_xact_stats_item = &raw mut (*pending).item;
        let objid: uint64 = (((*it).objid_hi as uint64) << 32) | (*it).objid_lo as uint64;

        dclist_delete_from(
            &raw mut (*xact_state).pending_drops,
            &raw mut (*pending).node,
        );

        if !isCommit && (*pending).is_create {
            /*
             * Subtransaction creating a new stats object aborted. Drop the
             * stats object.
             */
            if !pgstat_drop_entry((*it).kind as PgStat_Kind, (*it).dboid, objid, true) {
                not_freed_count += 1;
            }
            pfree(pending.cast());
        } else if isCommit {
            /*
             * Subtransaction dropping a stats object committed. Can't yet
             * remove the stats object, the surrounding transaction might
             * still abort. Pass it on to the parent.
             */
            dclist_push_tail(
                &raw mut (*parent_xact_state).pending_drops,
                &raw mut (*pending).node,
            );
        } else {
            pfree(pending.cast());
        }
    });

    Assert!(dclist_count(&raw const (*xact_state).pending_drops) == 0);
    if not_freed_count > 0 {
        pgstat_request_entry_refs_gc();
    }
}

/*
 * Save the transactional stats state at 2PC transaction prepare.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtPrepare_PgStat() {
    let xact_state: *mut PgStat_SubXactStatus;

    xact_state = pgStatXactStack;
    if !xact_state.is_null() {
        Assert!((*xact_state).nest_level == 1);
        Assert!((*xact_state).prev.is_null());

        AtPrepare_PgStat_Relations(xact_state);
    }
}

/*
 * Clean up after successful PREPARE.
 *
 * Note: AtEOXact_PgStat is not called during PREPARE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_PgStat() {
    let xact_state: *mut PgStat_SubXactStatus;

    /*
     * We don't bother to free any of the transactional state, since it's all
     * in TopTransactionContext and will go away anyway.
     */
    xact_state = pgStatXactStack;
    if !xact_state.is_null() {
        Assert!((*xact_state).nest_level == 1);
        Assert!((*xact_state).prev.is_null());

        PostPrepare_PgStat_Relations(xact_state);
    }
    pgStatXactStack = null_mut();

    /* Make sure any stats snapshot is thrown away */
    pgstat_clear_snapshot();
}

/*
 * Ensure (sub)transaction stack entry for the given nest_level exists, adding
 * it if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_xact_stack_level(
    nest_level: c_int,
) -> *mut PgStat_SubXactStatus {
    let mut xact_state: *mut PgStat_SubXactStatus;

    xact_state = pgStatXactStack;
    if xact_state.is_null() || (*xact_state).nest_level != nest_level {
        xact_state = MemoryContextAlloc(TopTransactionContext, size_of::<PgStat_SubXactStatus>())
            .cast::<PgStat_SubXactStatus>();
        dclist_init(&raw mut (*xact_state).pending_drops);
        (*xact_state).nest_level = nest_level;
        (*xact_state).prev = pgStatXactStack;
        (*xact_state).first = null_mut();
        pgStatXactStack = xact_state;
    }
    xact_state
}

/*
 * Get stat items that need to be dropped at commit / abort.
 *
 * When committing, stats for objects that have been dropped in the
 * transaction are returned. When aborting, stats for newly created objects are
 * returned.
 *
 * Used by COMMIT / ABORT and 2PC PREPARE processing when building their
 * respective WAL records, to ensure stats are dropped in case of a crash / on
 * standbys.
 *
 * The list of items is allocated in CurrentMemoryContext and must be freed by
 * the caller (directly or via memory context reset).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_transactional_drops(
    isCommit: bool,
    items: *mut *mut xl_xact_stats_item,
) -> c_int {
    let xact_state: *mut PgStat_SubXactStatus = pgStatXactStack;
    let mut nitems: c_int = 0;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */

    if xact_state.is_null() {
        return 0;
    }

    /*
     * We expect to be called for subtransaction abort (which logs a WAL
     * record), but not for subtransaction commit (which doesn't).
     */
    Assert!(!isCommit || (*xact_state).nest_level == 1);
    Assert!(!isCommit || (*xact_state).prev.is_null());

    /* uint32 * size_t, computed in size_t */
    *items = palloc(
        (dclist_count(&raw const (*xact_state).pending_drops) as usize)
            .wrapping_mul(size_of::<xl_xact_stats_item>()),
    )
    .cast::<xl_xact_stats_item>();

    dclist_foreach!(iter, &raw mut (*xact_state).pending_drops, {
        let pending: *mut PgStat_PendingDroppedStatsItem =
            dclist_container!(PgStat_PendingDroppedStatsItem, node, iter.cur);

        if isCommit && (*pending).is_create {
            continue;
        }
        if !isCommit && !(*pending).is_create {
            continue;
        }

        Assert!((nitems as uint32) < dclist_count(&raw const (*xact_state).pending_drops));
        *(*items).offset(nitems as isize) = (*pending).item;
        nitems += 1;
    });

    nitems
}

/*
 * Execute scheduled drops post-commit. Called from xact_redo_commit() /
 * xact_redo_abort() during recovery, and from FinishPreparedTransaction()
 * during normal 2PC COMMIT/ABORT PREPARED processing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_execute_transactional_drops(
    ndrops: c_int,
    items: *mut xl_xact_stats_item,
    _is_redo: bool,
) {
    let mut not_freed_count: c_int = 0;

    if ndrops == 0 {
        return;
    }

    let mut i: c_int = 0;
    while i < ndrops {
        let it: *mut xl_xact_stats_item = items.offset(i as isize);
        let objid: uint64 = (((*it).objid_hi as uint64) << 32) | (*it).objid_lo as uint64;

        if !pgstat_drop_entry((*it).kind as PgStat_Kind, (*it).dboid, objid, true) {
            not_freed_count += 1;
        }
        i += 1;
    }

    if not_freed_count > 0 {
        pgstat_request_entry_refs_gc();
    }
}

unsafe fn create_drop_transactional_internal(
    kind: PgStat_Kind,
    dboid: Oid,
    objid: uint64,
    is_create: bool,
) {
    let nest_level: c_int = GetCurrentTransactionNestLevel();
    let xact_state: *mut PgStat_SubXactStatus;
    let drop: *mut PgStat_PendingDroppedStatsItem = MemoryContextAlloc(
        TopTransactionContext,
        size_of::<PgStat_PendingDroppedStatsItem>(),
    )
    .cast::<PgStat_PendingDroppedStatsItem>();

    xact_state = pgstat_get_xact_stack_level(nest_level);

    (*drop).is_create = is_create;
    (*drop).item.kind = kind as c_int;
    (*drop).item.dboid = dboid;
    (*drop).item.objid_lo = objid as uint32;
    (*drop).item.objid_hi = (objid >> 32) as uint32;

    dclist_push_tail(&raw mut (*xact_state).pending_drops, &raw mut (*drop).node);
}

/*
 * Create a stats entry for a newly created database object in a transactional
 * manner.
 *
 * I.e. if the current (sub-)transaction aborts, the stats entry will also be
 * dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_create_transactional(kind: PgStat_Kind, dboid: Oid, objid: uint64) {
    pg_func!(pgstat_create_transactional);

    if !pgstat_get_entry_ref(kind, dboid, objid, false, null_mut()).is_null() {
        ereport!(
            WARNING,
            errmsg!(
                "resetting existing statistics for kind %s, db=%u, oid=%llu",
                (*pgstat_get_kind_info(kind)).name,
                dboid,
                objid
            )
        );

        pgstat_reset(kind, dboid, objid);
    }

    create_drop_transactional_internal(kind, dboid, objid, /* create */ true);
}

/*
 * Drop a stats entry for a just dropped database object in a transactional
 * manner.
 *
 * I.e. if the current (sub-)transaction aborts, the stats entry will stay
 * alive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_transactional(kind: PgStat_Kind, dboid: Oid, objid: uint64) {
    create_drop_transactional_internal(kind, dboid, objid, /* create */ false);
}
