/*-------------------------------------------------------------------------
 *
 * procarray.rs
 *	  POSTGRES process array code.
 *
 *
 * This module maintains arrays of PGPROC substructures, as well as associated
 * arrays in ProcGlobal, for all active backends.  Although there are several
 * uses for this, the principal one is as a means of determining the set of
 * currently running transactions.
 *
 * Because of various subtle race conditions it is critical that a backend
 * hold the correct locks while setting or clearing its xid (in
 * ProcGlobal->xids[]/MyProc->xid).  See notes in
 * src/backend/access/transam/README.
 *
 * The process arrays now also include structures representing prepared
 * transactions.  The xid and subxids fields of these are valid, as are the
 * myProcLocks lists.  They can be distinguished from regular backend PGPROCs
 * at need by checking for pid == 0.
 *
 * During hot standby, we also keep a list of XIDs representing transactions
 * that are known to be running on the primary (or more precisely, were running
 * as of the current point in the WAL stream).  This list is kept in the
 * KnownAssignedXids array, and is updated by watching the sequence of
 * arriving XIDs.  This is necessary because if we leave those XIDs out of
 * snapshots taken for standby queries, then they will appear to be already
 * complete, leading to MVCC failures.  Note that in hot standby, the PGPROC
 * array represents standby processes, which by definition are not running
 * transactions that have XIDs.
 *
 * It is perhaps possible for a backend on the primary to terminate without
 * writing an abort record for its transaction.  While that shouldn't really
 * happen, it would tie up KnownAssignedXids indefinitely, so we protect
 * ourselves by pruning the array when a valid list of running XIDs arrives.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/procarray.rs
 *
 * Ported from procarray.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Notes on the port.
 *
 * The shared arrays (ProcGlobal->xids, ->subxidStates, ->statusFlags, the
 * flexible pgprocnos[] of ProcArrayStruct, allProcs[], KnownAssignedXids[]
 * and KnownAssignedXidsValid[]) are reached through raw pointers with
 * offset(), as the C indexes them, never through a Rust slice.  The C's
 * UINT32_ACCESS_ONCE() reads are read_volatile() of the same location
 * (UINT32_ACCESS_ONCE below); every other read and write is a plain one,
 * as in the C.  pg_read_barrier(), pg_write_barrier() and the atomics are
 * the pg_sys twins of port/atomics.h, called where the C calls them.
 *
 * GlobalVisState is only declared in utils/snapmgr.h; it is defined here,
 * and the exported functions take pg_sys::GlobalVisState and convert the
 * pointer, as RULES.md section 4 says.
 *
 * Transaction ids are compared with the transam.h twins, exactly where the
 * C uses them; a plain comparison is used only where the C has one (on
 * FullTransactionIds, on a value against InvalidTransactionId, the
 * `to_xid >= from_xid` of KnownAssignedXidsAdd, and the RecentXmin test of
 * GlobalVisTestShouldUpdate).
 *
 * The XIDCACHE_DEBUG counters are under #[cfg(XIDCACHE_DEBUG)], a
 * developer-only symbol that no supported build defines.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null_mut, read_volatile};

use pg_sys::libc::{memcpy, memmove};
use pg_sys::*;

pg_check_decl!(ProcArrayAdd(_));
pg_check_decl!(ProcArrayRemove(_, _));
pg_check_decl!(ProcArrayEndTransaction(_, _));
pg_check_decl!(ProcArrayClearTransaction(_));
pg_check_decl!(ProcArrayInitRecovery(_));
pg_check_decl!(ProcArrayApplyRecoveryInfo(_));
pg_check_decl!(ProcArrayApplyXidAssignment(_, _, _));
pg_check_decl!(TransactionIdIsInProgress(_));
pg_check_decl!(GetOldestNonRemovableTransactionId(_));
pg_check_decl!(GetOldestTransactionIdConsideredRunning());
pg_check_decl!(GetReplicationHorizons(_, _));
pg_check_decl!(GetMaxSnapshotXidCount());
pg_check_decl!(GetMaxSnapshotSubxidCount());
pg_check_decl!(GetSnapshotData(_));
pg_check_decl!(ProcArrayInstallImportedXmin(_, _));
pg_check_decl!(ProcArrayInstallRestoredXmin(_, _));
pg_check_decl!(GetRunningTransactionData());
pg_check_decl!(GetOldestActiveTransactionId(_, _));
pg_check_decl!(GetOldestSafeDecodingTransactionId(_));
pg_check_decl!(GetVirtualXIDsDelayingChkpt(_, _));
pg_check_decl!(HaveVirtualXIDsDelayingChkpt(_, _, _));
pg_check_decl!(ProcNumberGetProc(_));
pg_check_decl!(ProcNumberGetTransactionIds(_, _, _, _, _));
pg_check_decl!(BackendPidGetProc(_));
pg_check_decl!(BackendPidGetProcWithLock(_));
pg_check_decl!(BackendXidGetPid(_));
pg_check_decl!(IsBackendPid(_));
pg_check_decl!(GetCurrentVirtualXIDs(_, _, _, _, _));
pg_check_decl!(GetConflictingVirtualXIDs(_, _));
pg_check_decl!(SignalRecoveryConflict(_, _, _));
pg_check_decl!(SignalRecoveryConflictWithVirtualXID(_, _));
pg_check_decl!(SignalRecoveryConflictWithDatabase(_, _));
pg_check_decl!(MinimumActiveBackends(_));
pg_check_decl!(CountDBBackends(_));
pg_check_decl!(CountDBConnections(_));
pg_check_decl!(CountUserBackends(_));
pg_check_decl!(CountOtherDBBackends(_, _, _));
pg_check_decl!(TerminateOtherDBBackends(_));
pg_check_decl!(ProcArraySetReplicationSlotXmin(_, _, _));
pg_check_decl!(ProcArrayGetReplicationSlotXmin(_, _));
pg_check_decl!(XidCacheRemoveRunningXids(_, _, _, _));
pg_check_decl!(GlobalVisTestFor(_));
pg_check_decl!(GlobalVisTestIsRemovableFullXid(_, _, _));
pg_check_decl!(GlobalVisTestIsRemovableXid(_, _, _));
pg_check_decl!(GlobalVisTestXidConsideredRunning(_, _, _));
pg_check_decl!(GlobalVisCheckRemovableFullXid(_, _));
pg_check_decl!(GlobalVisCheckRemovableXid(_, _));
pg_check_decl!(RecordKnownAssignedTransactionIds(_));
pg_check_decl!(ExpireTreeKnownAssignedTransactionIds(_, _, _, _));
pg_check_decl!(ExpireAllKnownAssignedTransactionIds());
pg_check_decl!(ExpireOldKnownAssignedTransactionIds(_));
pg_check_decl!(KnownAssignedTransactionIdsIdleMaintenance());

/// `#define UINT32_ACCESS_ONCE(var) ((uint32)(*((volatile uint32 *)&(var))))`
///
/// The macro takes an lvalue; this takes its address and reads it once,
/// through a volatile access.
#[inline(always)]
unsafe fn UINT32_ACCESS_ONCE(var: *const uint32) -> uint32 {
    read_volatile(var)
}

/* Our shared memory area */
#[repr(C)]
struct ProcArrayStruct {
    numProcs: c_int, /* number of valid procs entries */
    maxProcs: c_int, /* allocated size of procs array */

    /*
     * Known assigned XIDs handling
     */
    maxKnownAssignedXids: c_int,  /* allocated size of array */
    numKnownAssignedXids: c_int,  /* current # of valid entries */
    tailKnownAssignedXids: c_int, /* index of oldest valid element */
    headKnownAssignedXids: c_int, /* index of newest element, + 1 */

    /*
     * Highest subxid that has been removed from KnownAssignedXids array to
     * prevent overflow; or InvalidTransactionId if none.  We track this for
     * similar reasons to tracking overflowing cached subxids in PGPROC
     * entries.  Must hold exclusive ProcArrayLock to change this, and shared
     * lock to read it.
     */
    lastOverflowedXid: TransactionId,

    /* oldest xmin of any replication slot */
    replication_slot_xmin: TransactionId,
    /* oldest catalog xmin of any replication slot */
    replication_slot_catalog_xmin: TransactionId,

    /* indexes into allProcs[], has PROCARRAY_MAXPROCS entries */
    pgprocnos: [c_int; 0],
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<ProcArrayStruct>() == 36);
const _: () = assert!(offset_of!(ProcArrayStruct, numProcs) == 0);
const _: () = assert!(offset_of!(ProcArrayStruct, maxProcs) == 4);
const _: () = assert!(offset_of!(ProcArrayStruct, maxKnownAssignedXids) == 8);
const _: () = assert!(offset_of!(ProcArrayStruct, numKnownAssignedXids) == 12);
const _: () = assert!(offset_of!(ProcArrayStruct, tailKnownAssignedXids) == 16);
const _: () = assert!(offset_of!(ProcArrayStruct, headKnownAssignedXids) == 20);
const _: () = assert!(offset_of!(ProcArrayStruct, lastOverflowedXid) == 24);
const _: () = assert!(offset_of!(ProcArrayStruct, replication_slot_xmin) == 28);
const _: () = assert!(offset_of!(ProcArrayStruct, replication_slot_catalog_xmin) == 32);
const _: () = assert!(offset_of!(ProcArrayStruct, pgprocnos) == 36);

/* &arrayP->pgprocnos[0] */
#[inline(always)]
unsafe fn pgprocnos_of(arrayP: *mut ProcArrayStruct) -> *mut c_int {
    (&raw mut (*arrayP).pgprocnos).cast::<c_int>()
}

/*
 * static void ProcArrayShmemRequest(void *arg);
 * static void ProcArrayShmemInit(void *arg);
 * static void ProcArrayShmemAttach(void *arg);
 */

static mut procArray: *mut ProcArrayStruct = null_mut();

#[unsafe(no_mangle)]
pub static ProcArrayShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(ProcArrayShmemRequest),
    init_fn: Some(ProcArrayShmemInit),
    attach_fn: Some(ProcArrayShmemAttach),
    opaque_arg: null_mut(),
};

/* ProcArrayShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::ProcArrayShmemCallbacks,
            &raw const ProcArrayShmemCallbacks,
        ];
    }
};

/*
 * State for the GlobalVisTest* family of functions. Those functions can
 * e.g. be used to decide if a deleted row can be removed without violating
 * MVCC semantics: If the deleted row's xmax is not considered to be running
 * by anyone, the row can be removed.
 *
 * To avoid slowing down GetSnapshotData(), we don't calculate a precise
 * cutoff XID while building a snapshot (looking at the frequently changing
 * xmins scales badly). Instead we compute two boundaries while building the
 * snapshot:
 *
 * 1) definitely_needed, indicating that rows deleted by XIDs >=
 *    definitely_needed are definitely still visible.
 *
 * 2) maybe_needed, indicating that rows deleted by XIDs < maybe_needed can
 *    definitely be removed
 *
 * When testing an XID that falls in between the two (i.e. XID >= maybe_needed
 * && XID < definitely_needed), the boundaries can be recomputed (using
 * ComputeXidHorizons()) to get a more accurate answer. This is cheaper than
 * maintaining an accurate value all the time.
 *
 * As it is not cheap to compute accurate boundaries, we limit the number of
 * times that happens in short succession. See GlobalVisTestShouldUpdate().
 *
 *
 * There are three backend lifetime instances of this struct, optimized for
 * different types of relations. As e.g. a normal user defined table in one
 * database is inaccessible to backends connected to another database, a test
 * specific to a relation can be more aggressive than a test for a shared
 * relation.  Currently we track four different states:
 *
 * 1) GlobalVisSharedRels, which only considers an XID's
 *    effects visible-to-everyone if neither snapshots in any database, nor a
 *    replication slot's xmin, nor a replication slot's catalog_xmin might
 *    still consider XID as running.
 *
 * 2) GlobalVisCatalogRels, which only considers an XID's
 *    effects visible-to-everyone if neither snapshots in the current
 *    database, nor a replication slot's xmin, nor a replication slot's
 *    catalog_xmin might still consider XID as running.
 *
 *    I.e. the difference to GlobalVisSharedRels is that
 *    snapshot in other databases are ignored.
 *
 * 3) GlobalVisDataRels, which only considers an XID's
 *    effects visible-to-everyone if neither snapshots in the current
 *    database, nor a replication slot's xmin consider XID as running.
 *
 *    I.e. the difference to GlobalVisCatalogRels is that
 *    replication slot's catalog_xmin is not taken into account.
 *
 * 4) GlobalVisTempRels, which only considers the current session, as temp
 *    tables are not visible to other sessions.
 *
 * GlobalVisTestFor(relation) returns the appropriate state
 * for the relation.
 *
 * The boundaries are FullTransactionIds instead of TransactionIds to avoid
 * wraparound dangers. There e.g. would otherwise exist no procarray state to
 * prevent maybe_needed to become old enough after the GetSnapshotData()
 * call.
 *
 * The typedef is in the header.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct GlobalVisState {
    /* XIDs >= are considered running by some backend */
    definitely_needed: FullTransactionId,

    /* XIDs < are not considered to be running by any backend */
    maybe_needed: FullTransactionId,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<GlobalVisState>() == 16);
const _: () = assert!(offset_of!(GlobalVisState, definitely_needed) == 0);
const _: () = assert!(offset_of!(GlobalVisState, maybe_needed) == 8);

/*
 * Result of ComputeXidHorizons().
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct ComputeXidHorizonsResult {
    /*
     * The value of TransamVariables->latestCompletedXid when
     * ComputeXidHorizons() held ProcArrayLock.
     */
    latest_completed: FullTransactionId,

    /*
     * The same for procArray->replication_slot_xmin and
     * procArray->replication_slot_catalog_xmin.
     */
    slot_xmin: TransactionId,
    slot_catalog_xmin: TransactionId,

    /*
     * Oldest xid that any backend might still consider running. This needs to
     * include processes running VACUUM, in contrast to the normal visibility
     * cutoffs, as vacuum needs to be able to perform pg_subtrans lookups when
     * determining visibility, but doesn't care about rows above its xmin to
     * be removed.
     *
     * This likely should only be needed to determine whether pg_subtrans can
     * be truncated. It currently includes the effects of replication slots,
     * for historical reasons. But that could likely be changed.
     */
    oldest_considered_running: TransactionId,

    /*
     * Oldest xid for which deleted tuples need to be retained in shared
     * tables.
     *
     * This includes the effects of replication slots. If that's not desired,
     * look at shared_oldest_nonremovable_raw;
     */
    shared_oldest_nonremovable: TransactionId,

    /*
     * Oldest xid that may be necessary to retain in shared tables. This is
     * the same as shared_oldest_nonremovable, except that is not affected by
     * replication slot's catalog_xmin.
     *
     * This is mainly useful to be able to send the catalog_xmin to upstream
     * streaming replication servers via hot_standby_feedback, so they can
     * apply the limit only when accessing catalog tables.
     */
    shared_oldest_nonremovable_raw: TransactionId,

    /*
     * Oldest xid for which deleted tuples need to be retained in non-shared
     * catalog tables.
     */
    catalog_oldest_nonremovable: TransactionId,

    /*
     * Oldest xid for which deleted tuples need to be retained in normal user
     * defined tables.
     */
    data_oldest_nonremovable: TransactionId,

    /*
     * Oldest xid for which deleted tuples need to be retained in this
     * session's temporary tables.
     */
    temp_oldest_nonremovable: TransactionId,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<ComputeXidHorizonsResult>() == 40);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, latest_completed) == 0);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, slot_xmin) == 8);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, slot_catalog_xmin) == 12);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, oldest_considered_running) == 16);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, shared_oldest_nonremovable) == 20);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, shared_oldest_nonremovable_raw) == 24);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, catalog_oldest_nonremovable) == 28);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, data_oldest_nonremovable) == 32);
const _: () = assert!(offset_of!(ComputeXidHorizonsResult, temp_oldest_nonremovable) == 36);

/*
 * Return value for GlobalVisHorizonKindForRel().
 */
type GlobalVisHorizonKind = c_uint;
const VISHORIZON_SHARED: GlobalVisHorizonKind = 0;
const VISHORIZON_CATALOG: GlobalVisHorizonKind = 1;
const VISHORIZON_DATA: GlobalVisHorizonKind = 2;
const VISHORIZON_TEMP: GlobalVisHorizonKind = 3;

/*
 * Reason codes for KnownAssignedXidsCompress().
 */
type KAXCompressReason = c_uint;
const KAX_NO_SPACE: KAXCompressReason = 0; /* need to free up space at array end */
const KAX_PRUNE: KAXCompressReason = 1; /* we just pruned old entries */
const KAX_TRANSACTION_END: KAXCompressReason = 2; /* we just committed/removed some XIDs */
const KAX_STARTUP_PROCESS_IDLE: KAXCompressReason = 3; /* startup process is about to sleep */

static mut allProcs: *mut PGPROC = null_mut();

/*
 * Cache to reduce overhead of repeated calls to TransactionIdIsInProgress()
 */
static mut cachedXidIsNotInProgress: TransactionId = InvalidTransactionId;

/*
 * Bookkeeping for tracking emulated transactions in recovery
 */

static mut KnownAssignedXids: *mut TransactionId = null_mut();

static mut KnownAssignedXidsValid: *mut bool = null_mut();

static mut latestObservedXid: TransactionId = InvalidTransactionId;

/*
 * If we're in STANDBY_SNAPSHOT_PENDING state, standbySnapshotPendingXmin is
 * the highest xid that might still be running that we don't have in
 * KnownAssignedXids.
 */
static mut standbySnapshotPendingXmin: TransactionId = 0;

/*
 * State for visibility checks on different types of relations. See struct
 * GlobalVisState for details. As shared, catalog, normal and temporary
 * relations can have different horizons, one such state exists for each.
 */
static mut GlobalVisSharedRels: GlobalVisState = GlobalVisState {
    definitely_needed: FullTransactionId { value: 0 },
    maybe_needed: FullTransactionId { value: 0 },
};
static mut GlobalVisCatalogRels: GlobalVisState = GlobalVisState {
    definitely_needed: FullTransactionId { value: 0 },
    maybe_needed: FullTransactionId { value: 0 },
};
static mut GlobalVisDataRels: GlobalVisState = GlobalVisState {
    definitely_needed: FullTransactionId { value: 0 },
    maybe_needed: FullTransactionId { value: 0 },
};
static mut GlobalVisTempRels: GlobalVisState = GlobalVisState {
    definitely_needed: FullTransactionId { value: 0 },
    maybe_needed: FullTransactionId { value: 0 },
};

/*
 * This backend's RecentXmin at the last time the accurate xmin horizon was
 * recomputed, or InvalidTransactionId if it has not. Used to limit how many
 * times accurate horizons are recomputed. See GlobalVisTestShouldUpdate().
 */
static mut ComputeXidHorizonsResultLastXmin: TransactionId = 0;

/* #ifdef XIDCACHE_DEBUG */

/* counters for XidCache measurement */
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_recent_xmin: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_known_xact: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_my_xact: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_latest_xid: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_main_xid: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_child_xid: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_by_known_assigned: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_no_overflow: c_long = 0;
#[cfg(XIDCACHE_DEBUG)]
static mut xc_slow_answer: c_long = 0;

/*
 * #define xc_by_recent_xmin_inc()		(xc_by_recent_xmin++)
 * and the like; each counter is a long, and the increment wraps as the C's
 * does under -fwrapv.
 *
 * static void DisplayXidCache(void);
 */
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_recent_xmin_inc() {
    xc_by_recent_xmin = xc_by_recent_xmin.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_known_xact_inc() {
    xc_by_known_xact = xc_by_known_xact.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_my_xact_inc() {
    xc_by_my_xact = xc_by_my_xact.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_latest_xid_inc() {
    xc_by_latest_xid = xc_by_latest_xid.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_main_xid_inc() {
    xc_by_main_xid = xc_by_main_xid.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_child_xid_inc() {
    xc_by_child_xid = xc_by_child_xid.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_by_known_assigned_inc() {
    xc_by_known_assigned = xc_by_known_assigned.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_no_overflow_inc() {
    xc_no_overflow = xc_no_overflow.wrapping_add(1);
}
#[cfg(XIDCACHE_DEBUG)]
#[inline(always)]
unsafe fn xc_slow_answer_inc() {
    xc_slow_answer = xc_slow_answer.wrapping_add(1);
}

/* #else							/* !XIDCACHE_DEBUG */ */

/* #define xc_by_recent_xmin_inc()		((void) 0), and the like */
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_recent_xmin_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_known_xact_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_my_xact_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_latest_xid_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_main_xid_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_child_xid_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_by_known_assigned_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_no_overflow_inc() {}
#[cfg(not(XIDCACHE_DEBUG))]
#[inline(always)]
fn xc_slow_answer_inc() {}
/* #endif							/* XIDCACHE_DEBUG */ */

/* Primitives for KnownAssignedXids array handling for standby */
/*
 * static void KnownAssignedXidsCompress(KAXCompressReason reason, bool haveLock);
 * static void KnownAssignedXidsAdd(TransactionId from_xid, TransactionId to_xid,
 *								 bool exclusive_lock);
 * static bool KnownAssignedXidsSearch(TransactionId xid, bool remove);
 * static bool KnownAssignedXidExists(TransactionId xid);
 * static void KnownAssignedXidsRemove(TransactionId xid);
 * static void KnownAssignedXidsRemoveTree(TransactionId xid, int nsubxids,
 *										TransactionId *subxids);
 * static void KnownAssignedXidsRemovePreceding(TransactionId removeXid);
 * static int	KnownAssignedXidsGet(TransactionId *xarray, TransactionId xmax);
 * static int	KnownAssignedXidsGetAndSetXmin(TransactionId *xarray,
 *										   TransactionId *xmin,
 *										   TransactionId xmax);
 * static TransactionId KnownAssignedXidsGetOldestXmin(void);
 * static void KnownAssignedXidsDisplay(int trace_level);
 * static void KnownAssignedXidsReset(void);
 * static inline void ProcArrayEndTransactionInternal(PGPROC *proc, TransactionId latestXid);
 * static void ProcArrayGroupClearXid(PGPROC *proc, TransactionId latestXid);
 * static void MaintainLatestCompletedXid(TransactionId latestXid);
 * static void MaintainLatestCompletedXidRecovery(TransactionId latestXid);
 *
 * static inline FullTransactionId FullXidRelativeTo(FullTransactionId rel,
 *												  TransactionId xid);
 * static void GlobalVisUpdateApply(ComputeXidHorizonsResult *horizons);
 */

/* #define PROCARRAY_MAXPROCS	(MaxBackends + max_prepared_xacts) */
#[inline(always)]
unsafe fn PROCARRAY_MAXPROCS() -> c_int {
    /* both GUCs are at most MAX_BACKENDS (2^18 - 1): the int sum cannot overflow */
    MaxBackends + max_prepared_xacts
}

/*
 * #define TOTAL_MAX_CACHED_SUBXIDS \
 *	((PGPROC_MAX_CACHED_SUBXIDS + 1) * PROCARRAY_MAXPROCS)
 */
#[inline(always)]
unsafe fn TOTAL_MAX_CACHED_SUBXIDS() -> c_int {
    /* 65 * at most 2 * (2^18 - 1): fits in an int */
    (PGPROC_MAX_CACHED_SUBXIDS + 1) * PROCARRAY_MAXPROCS()
}

/*
 * Register the shared PGPROC array during postmaster startup.
 */
unsafe extern "C" fn ProcArrayShmemRequest(_arg: *mut c_void) {
    /* #define PROCARRAY_MAXPROCS	(MaxBackends + max_prepared_xacts): above */

    /*
     * During Hot Standby processing we have a data structure called
     * KnownAssignedXids, created in shared memory. Local data structures are
     * also created in various backends during GetSnapshotData(),
     * TransactionIdIsInProgress() and GetRunningTransactionData(). All of the
     * main structures created in those functions must be identically sized,
     * since we may at times copy the whole of the data structures around. We
     * refer to this size as TOTAL_MAX_CACHED_SUBXIDS.
     *
     * Ideally we'd only create this structure if we were actually doing hot
     * standby in the current run, but we don't know that yet at the time
     * shared memory is being set up.
     */
    /* #define TOTAL_MAX_CACHED_SUBXIDS ...: above */

    if EnableHotStandby {
        /* the int count is converted to Size, the Size to the field's ssize_t */
        ShmemRequestStruct!(
            name: c"KnownAssignedXids".as_ptr(),
            size: mul_size(size_of::<TransactionId>(), TOTAL_MAX_CACHED_SUBXIDS() as Size) as isize,
            ptr: (&raw mut KnownAssignedXids).cast::<*mut c_void>(),
        );

        ShmemRequestStruct!(
            name: c"KnownAssignedXidsValid".as_ptr(),
            size: mul_size(size_of::<bool>(), TOTAL_MAX_CACHED_SUBXIDS() as Size) as isize,
            ptr: (&raw mut KnownAssignedXidsValid).cast::<*mut c_void>(),
        );
    }

    /* Register the ProcArray shared structure */
    ShmemRequestStruct!(
        name: c"Proc Array".as_ptr(),
        size: add_size(
            offset_of!(ProcArrayStruct, pgprocnos),
            mul_size(size_of::<c_int>(), PROCARRAY_MAXPROCS() as Size)
        ) as isize,
        ptr: (&raw mut procArray).cast::<*mut c_void>(),
    );
}

/*
 * Initialize the shared PGPROC array during postmaster startup.
 */
unsafe extern "C" fn ProcArrayShmemInit(_arg: *mut c_void) {
    (*procArray).numProcs = 0;
    (*procArray).maxProcs = PROCARRAY_MAXPROCS();
    (*procArray).maxKnownAssignedXids = TOTAL_MAX_CACHED_SUBXIDS();
    (*procArray).numKnownAssignedXids = 0;
    (*procArray).tailKnownAssignedXids = 0;
    (*procArray).headKnownAssignedXids = 0;
    (*procArray).lastOverflowedXid = InvalidTransactionId;
    (*procArray).replication_slot_xmin = InvalidTransactionId;
    (*procArray).replication_slot_catalog_xmin = InvalidTransactionId;
    (*TransamVariables).xactCompletionCount = 1;

    allProcs = (*ProcGlobal).allProcs;
}

unsafe extern "C" fn ProcArrayShmemAttach(_arg: *mut c_void) {
    allProcs = (*ProcGlobal).allProcs;
}

/*
 * Add the specified PGPROC to the shared array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayAdd(proc: *mut PGPROC) {
    pg_func!(ProcArrayAdd);
    /* the ptrdiff_t is converted to the int */
    let pgprocno: c_int = GetNumberFromPGProc(proc) as c_int;
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut index: c_int;
    let movecount: c_int;

    /* See ProcGlobal comment explaining why both locks are held */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);

    if (*arrayP).numProcs >= (*arrayP).maxProcs {
        /*
         * Oops, no room.  (This really shouldn't happen, since there is a
         * fixed supply of PGPROC structs too, and so we should have failed
         * earlier.)
         */
        ereport!(
            FATAL,
            errcode(ERRCODE_TOO_MANY_CONNECTIONS),
            errmsg!("sorry, too many clients already")
        );
    }

    /*
     * Keep the procs array sorted by (PGPROC *) so that we can utilize
     * locality of references much better. This is useful while traversing the
     * ProcArray because there is an increased likelihood of finding the next
     * PGPROC structure in the cache.
     *
     * Since the occurrence of adding/removing a proc is much lower than the
     * access to the ProcArray itself, the overhead should be marginal
     */
    index = 0;
    while index < (*arrayP).numProcs {
        let this_procno: c_int = *pgprocnos_of(arrayP).offset(index as isize);

        Assert!(this_procno >= 0 && this_procno < ((*arrayP).maxProcs + NUM_AUXILIARY_PROCS));
        Assert!((*allProcs.offset(this_procno as isize)).pgxactoff == index);

        /* If we have found our right position in the array, break */
        if this_procno > pgprocno {
            break;
        }
        index += 1;
    }

    movecount = (*arrayP).numProcs - index;
    /* each int count is converted to size_t for the multiplication */
    memmove(
        pgprocnos_of(arrayP).offset((index + 1) as isize).cast(),
        pgprocnos_of(arrayP).offset(index as isize).cast(),
        (movecount as usize).wrapping_mul(size_of::<c_int>()),
    );
    memmove(
        (*ProcGlobal).xids.offset((index + 1) as isize).cast(),
        (*ProcGlobal).xids.offset(index as isize).cast(),
        (movecount as usize).wrapping_mul(size_of::<TransactionId>()),
    );
    memmove(
        (*ProcGlobal)
            .subxidStates
            .offset((index + 1) as isize)
            .cast(),
        (*ProcGlobal).subxidStates.offset(index as isize).cast(),
        (movecount as usize).wrapping_mul(size_of::<XidCacheStatus>()),
    );
    memmove(
        (*ProcGlobal)
            .statusFlags
            .offset((index + 1) as isize)
            .cast(),
        (*ProcGlobal).statusFlags.offset(index as isize).cast(),
        (movecount as usize).wrapping_mul(size_of::<uint8>()),
    );

    *pgprocnos_of(arrayP).offset(index as isize) = GetNumberFromPGProc(proc) as c_int;
    (*proc).pgxactoff = index;
    *(*ProcGlobal).xids.offset(index as isize) = (*proc).xid;
    *(*ProcGlobal).subxidStates.offset(index as isize) = (*proc).subxidStatus;
    *(*ProcGlobal).statusFlags.offset(index as isize) = (*proc).statusFlags;

    (*arrayP).numProcs += 1;

    /* adjust pgxactoff for all following PGPROCs */
    index += 1;
    while index < (*arrayP).numProcs {
        let procno: c_int = *pgprocnos_of(arrayP).offset(index as isize);

        Assert!(procno >= 0 && procno < ((*arrayP).maxProcs + NUM_AUXILIARY_PROCS));
        Assert!((*allProcs.offset(procno as isize)).pgxactoff == index - 1);

        (*allProcs.offset(procno as isize)).pgxactoff = index;
        index += 1;
    }

    /*
     * Release in reversed acquisition order, to reduce frequency of having to
     * wait for XidGenLock while holding ProcArrayLock.
     */
    LWLockRelease(XidGenLock());
    LWLockRelease(ProcArrayLock());
}

/*
 * Remove the specified PGPROC from the shared array.
 *
 * When latestXid is a valid XID, we are removing a live 2PC gxact from the
 * array, and thus causing it to appear as "not running" anymore.  In this
 * case we must advance latestCompletedXid.  (This is essentially the same
 * as ProcArrayEndTransaction followed by removal of the PGPROC, but we take
 * the ProcArrayLock only once, and don't damage the content of the PGPROC;
 * twophase.c depends on the latter.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayRemove(proc: *mut PGPROC, latestXid: TransactionId) {
    let arrayP: *mut ProcArrayStruct = procArray;
    let myoff: c_int;
    let movecount: c_int;

    /* #ifdef XIDCACHE_DEBUG */
    /* dump stats at backend shutdown, but not prepared-xact end */
    #[cfg(XIDCACHE_DEBUG)]
    {
        if (*proc).pid != 0 {
            DisplayXidCache();
        }
    }
    /* #endif */

    /* See ProcGlobal comment explaining why both locks are held */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);

    myoff = (*proc).pgxactoff;

    Assert!(myoff >= 0 && myoff < (*arrayP).numProcs);
    Assert!(
        (*(*ProcGlobal)
            .allProcs
            .offset(*pgprocnos_of(arrayP).offset(myoff as isize) as isize))
        .pgxactoff
            == myoff
    );

    if TransactionIdIsValid(latestXid) {
        Assert!(TransactionIdIsValid(
            *(*ProcGlobal).xids.offset(myoff as isize)
        ));

        /* Advance global latestCompletedXid while holding the lock */
        MaintainLatestCompletedXid(latestXid);

        /* Same with xactCompletionCount  */
        (*TransamVariables).xactCompletionCount =
            (*TransamVariables).xactCompletionCount.wrapping_add(1);

        *(*ProcGlobal).xids.offset(myoff as isize) = InvalidTransactionId;
        (*(*ProcGlobal).subxidStates.offset(myoff as isize)).overflowed = false;
        (*(*ProcGlobal).subxidStates.offset(myoff as isize)).count = 0;
    } else {
        /* Shouldn't be trying to remove a live transaction here */
        Assert!(!TransactionIdIsValid(
            *(*ProcGlobal).xids.offset(myoff as isize)
        ));
    }

    Assert!(!TransactionIdIsValid(
        *(*ProcGlobal).xids.offset(myoff as isize)
    ));
    Assert!((*(*ProcGlobal).subxidStates.offset(myoff as isize)).count == 0);
    Assert!(!(*(*ProcGlobal).subxidStates.offset(myoff as isize)).overflowed);

    *(*ProcGlobal).statusFlags.offset(myoff as isize) = 0;

    /* Keep the PGPROC array sorted. See notes above */
    movecount = (*arrayP).numProcs - myoff - 1;
    /* each int count is converted to size_t for the multiplication */
    memmove(
        pgprocnos_of(arrayP).offset(myoff as isize).cast(),
        pgprocnos_of(arrayP).offset((myoff + 1) as isize).cast(),
        (movecount as usize).wrapping_mul(size_of::<c_int>()),
    );
    memmove(
        (*ProcGlobal).xids.offset(myoff as isize).cast(),
        (*ProcGlobal).xids.offset((myoff + 1) as isize).cast(),
        (movecount as usize).wrapping_mul(size_of::<TransactionId>()),
    );
    memmove(
        (*ProcGlobal).subxidStates.offset(myoff as isize).cast(),
        (*ProcGlobal)
            .subxidStates
            .offset((myoff + 1) as isize)
            .cast(),
        (movecount as usize).wrapping_mul(size_of::<XidCacheStatus>()),
    );
    memmove(
        (*ProcGlobal).statusFlags.offset(myoff as isize).cast(),
        (*ProcGlobal)
            .statusFlags
            .offset((myoff + 1) as isize)
            .cast(),
        (movecount as usize).wrapping_mul(size_of::<uint8>()),
    );

    *pgprocnos_of(arrayP).offset(((*arrayP).numProcs - 1) as isize) = -1; /* for debugging */
    (*arrayP).numProcs -= 1;

    /*
     * Adjust pgxactoff of following procs for removed PGPROC (note that
     * numProcs already has been decremented).
     */
    let mut index: c_int = myoff;
    while index < (*arrayP).numProcs {
        let procno: c_int = *pgprocnos_of(arrayP).offset(index as isize);

        Assert!(procno >= 0 && procno < ((*arrayP).maxProcs + NUM_AUXILIARY_PROCS));
        Assert!((*allProcs.offset(procno as isize)).pgxactoff - 1 == index);

        (*allProcs.offset(procno as isize)).pgxactoff = index;
        index += 1;
    }

    /*
     * Release in reversed acquisition order, to reduce frequency of having to
     * wait for XidGenLock while holding ProcArrayLock.
     */
    LWLockRelease(XidGenLock());
    LWLockRelease(ProcArrayLock());
}

/*
 * ProcArrayEndTransaction -- mark a transaction as no longer running
 *
 * This is used interchangeably for commit and abort cases.  The transaction
 * commit/abort must already be reported to WAL and pg_xact.
 *
 * proc is currently always MyProc, but we pass it explicitly for flexibility.
 * latestXid is the latest Xid among the transaction's main XID and
 * subtransactions, or InvalidTransactionId if it has no XID.  (We must ask
 * the caller to pass latestXid, instead of computing it from the PGPROC's
 * contents, because the subxid information in the PGPROC might be
 * incomplete.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayEndTransaction(proc: *mut PGPROC, latestXid: TransactionId) {
    if TransactionIdIsValid(latestXid) {
        /*
         * We must lock ProcArrayLock while clearing our advertised XID, so
         * that we do not exit the set of "running" transactions while someone
         * else is taking a snapshot.  See discussion in
         * src/backend/access/transam/README.
         */
        Assert!(TransactionIdIsValid((*proc).xid));

        /*
         * If we can immediately acquire ProcArrayLock, we clear our own XID
         * and release the lock.  If not, use group XID clearing to improve
         * efficiency.
         */
        if LWLockConditionalAcquire(ProcArrayLock(), LW_EXCLUSIVE) {
            ProcArrayEndTransactionInternal(proc, latestXid);
            LWLockRelease(ProcArrayLock());
        } else {
            ProcArrayGroupClearXid(proc, latestXid);
        }
    } else {
        /*
         * If we have no XID, we don't need to lock, since we won't affect
         * anyone else's calculation of a snapshot.  We might change their
         * estimate of global xmin, but that's OK.
         */
        Assert!(!TransactionIdIsValid((*proc).xid));
        Assert!((*proc).subxidStatus.count == 0);
        Assert!(!(*proc).subxidStatus.overflowed);

        (*proc).vxid.lxid = InvalidLocalTransactionId as LocalTransactionId;
        (*proc).xmin = InvalidTransactionId;

        /* be sure this is cleared in abort */
        (*proc).delayChkptFlags = 0;

        /* must be cleared with xid/xmin: */
        /* avoid unnecessarily dirtying shared cachelines */
        if ((*proc).statusFlags as c_int & PROC_VACUUM_STATE_MASK) != 0 {
            Assert!(!LWLockHeldByMe(ProcArrayLock()));
            LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
            Assert!(
                (*proc).statusFlags
                    == *(*ProcGlobal).statusFlags.offset((*proc).pgxactoff as isize)
            );
            /* the int result is converted back to the uint8 field */
            (*proc).statusFlags = ((*proc).statusFlags as c_int & !PROC_VACUUM_STATE_MASK) as uint8;
            *(*ProcGlobal).statusFlags.offset((*proc).pgxactoff as isize) = (*proc).statusFlags;
            LWLockRelease(ProcArrayLock());
        }
    }
}

/*
 * Mark a write transaction as no longer running.
 *
 * We don't do any locking here; caller must handle that.
 */
#[inline(always)]
unsafe fn ProcArrayEndTransactionInternal(proc: *mut PGPROC, latestXid: TransactionId) {
    let pgxactoff: c_int = (*proc).pgxactoff;

    /*
     * Note: we need exclusive lock here because we're going to change other
     * processes' PGPROC entries.
     */
    Assert!(LWLockHeldByMeInMode(ProcArrayLock(), LW_EXCLUSIVE));
    Assert!(TransactionIdIsValid(
        *(*ProcGlobal).xids.offset(pgxactoff as isize)
    ));
    Assert!(*(*ProcGlobal).xids.offset(pgxactoff as isize) == (*proc).xid);

    *(*ProcGlobal).xids.offset(pgxactoff as isize) = InvalidTransactionId;
    (*proc).xid = InvalidTransactionId;
    (*proc).vxid.lxid = InvalidLocalTransactionId as LocalTransactionId;
    (*proc).xmin = InvalidTransactionId;

    /* be sure this is cleared in abort */
    (*proc).delayChkptFlags = 0;

    /* must be cleared with xid/xmin: */
    /* avoid unnecessarily dirtying shared cachelines */
    if ((*proc).statusFlags as c_int & PROC_VACUUM_STATE_MASK) != 0 {
        /* the int result is converted back to the uint8 field */
        (*proc).statusFlags = ((*proc).statusFlags as c_int & !PROC_VACUUM_STATE_MASK) as uint8;
        *(*ProcGlobal).statusFlags.offset((*proc).pgxactoff as isize) = (*proc).statusFlags;
    }

    /* Clear the subtransaction-XID cache too while holding the lock */
    Assert!(
        (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).count
            == (*proc).subxidStatus.count
            && (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).overflowed
                == (*proc).subxidStatus.overflowed
    );
    if (*proc).subxidStatus.count > 0 || (*proc).subxidStatus.overflowed {
        (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).count = 0;
        (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).overflowed = false;
        (*proc).subxidStatus.count = 0;
        (*proc).subxidStatus.overflowed = false;
    }

    /* Also advance global latestCompletedXid while holding the lock */
    MaintainLatestCompletedXid(latestXid);

    /* Same with xactCompletionCount  */
    (*TransamVariables).xactCompletionCount =
        (*TransamVariables).xactCompletionCount.wrapping_add(1);
}

/*
 * ProcArrayGroupClearXid -- group XID clearing
 *
 * When we cannot immediately acquire ProcArrayLock in exclusive mode at
 * commit time, add ourselves to a list of processes that need their XIDs
 * cleared.  The first process to add itself to the list will acquire
 * ProcArrayLock in exclusive mode and perform ProcArrayEndTransactionInternal
 * on behalf of all group members.  This avoids a great deal of contention
 * around ProcArrayLock when many processes are trying to commit at once,
 * since the lock need not be repeatedly handed off from one committing
 * process to the next.
 */
unsafe fn ProcArrayGroupClearXid(proc: *mut PGPROC, latestXid: TransactionId) {
    /* the ptrdiff_t is converted to the int */
    let pgprocno: c_int = GetNumberFromPGProc(proc) as c_int;
    let procglobal: *mut PROC_HDR = ProcGlobal;
    let mut nextidx: uint32;
    let mut wakeidx: uint32;

    /* We should definitely have an XID to clear. */
    Assert!(TransactionIdIsValid((*proc).xid));

    /* Add ourselves to the list of processes needing a group XID clear. */
    (*proc).procArrayGroupMember = true;
    (*proc).procArrayGroupMemberXid = latestXid;
    nextidx = pg_atomic_read_u32(&raw mut (*procglobal).procArrayGroupFirst);
    loop {
        pg_atomic_write_u32(&raw mut (*proc).procArrayGroupNext, nextidx);

        if pg_atomic_compare_exchange_u32(
            &raw mut (*procglobal).procArrayGroupFirst,
            &raw mut nextidx,
            pgprocno as uint32,
        ) {
            break;
        }
    }

    /*
     * If the list was not empty, the leader will clear our XID.  It is
     * impossible to have followers without a leader because the first process
     * that has added itself to the list will always have nextidx as
     * INVALID_PROC_NUMBER.
     */
    /* INVALID_PROC_NUMBER, an int, is converted to uint32 for the comparison */
    if nextidx != INVALID_PROC_NUMBER as uint32 {
        let mut extraWaits: c_int = 0;

        /* Sleep until the leader clears our XID. */
        pgstat_report_wait_start(WAIT_EVENT_PROCARRAY_GROUP_UPDATE as uint32);
        loop {
            /* acts as a read barrier */
            PGSemaphoreLock((*proc).sem);
            if !(*proc).procArrayGroupMember {
                break;
            }
            extraWaits += 1;
        }
        pgstat_report_wait_end();

        Assert!(
            pg_atomic_read_u32(&raw mut (*proc).procArrayGroupNext)
                == INVALID_PROC_NUMBER as uint32
        );

        /* Fix semaphore count for any absorbed wakeups */
        /* while (extraWaits-- > 0): extraWaits is not read after the loop */
        while extraWaits > 0 {
            extraWaits -= 1;
            PGSemaphoreUnlock((*proc).sem);
        }
        return;
    }

    /* We are the leader.  Acquire the lock on behalf of everyone. */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    /*
     * Now that we've got the lock, clear the list of processes waiting for
     * group XID clearing, saving a pointer to the head of the list.  Trying
     * to pop elements one at a time could lead to an ABA problem.
     */
    nextidx = pg_atomic_exchange_u32(
        &raw mut (*procglobal).procArrayGroupFirst,
        INVALID_PROC_NUMBER as uint32,
    );

    /* Remember head of list so we can perform wakeups after dropping lock. */
    wakeidx = nextidx;

    /* Walk the list and clear all XIDs. */
    while nextidx != INVALID_PROC_NUMBER as uint32 {
        /* the uint32 index is zero-extended, as the C's subscript is */
        let nextproc: *mut PGPROC = allProcs.add(nextidx as usize);

        ProcArrayEndTransactionInternal(nextproc, (*nextproc).procArrayGroupMemberXid);

        /* Move to next proc in list. */
        nextidx = pg_atomic_read_u32(&raw mut (*nextproc).procArrayGroupNext);
    }

    /* We're done with the lock now. */
    LWLockRelease(ProcArrayLock());

    /*
     * Now that we've released the lock, go back and wake everybody up.  We
     * don't do this under the lock so as to keep lock hold times to a
     * minimum.  The system calls we need to perform to wake other processes
     * up are probably much slower than the simple memory writes we did while
     * holding the lock.
     */
    while wakeidx != INVALID_PROC_NUMBER as uint32 {
        let nextproc: *mut PGPROC = allProcs.add(wakeidx as usize);

        wakeidx = pg_atomic_read_u32(&raw mut (*nextproc).procArrayGroupNext);
        pg_atomic_write_u32(
            &raw mut (*nextproc).procArrayGroupNext,
            INVALID_PROC_NUMBER as uint32,
        );

        /* ensure all previous writes are visible before follower continues. */
        pg_write_barrier();

        (*nextproc).procArrayGroupMember = false;

        if nextproc != MyProc {
            PGSemaphoreUnlock((*nextproc).sem);
        }
    }
}

/*
 * ProcArrayClearTransaction -- clear the transaction fields
 *
 * This is used after successfully preparing a 2-phase transaction.  We are
 * not actually reporting the transaction's XID as no longer running --- it
 * will still appear as running because the 2PC's gxact is in the ProcArray
 * too.  We just have to clear out our own PGPROC.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayClearTransaction(proc: *mut PGPROC) {
    let pgxactoff: c_int;

    /*
     * Currently we need to lock ProcArrayLock exclusively here, as we
     * increment xactCompletionCount below. We also need it at least in shared
     * mode for pgproc->pgxactoff to stay the same below.
     *
     * We could however, as this action does not actually change anyone's view
     * of the set of running XIDs (our entry is duplicate with the gxact that
     * has already been inserted into the ProcArray), lower the lock level to
     * shared if we were to make xactCompletionCount an atomic variable. But
     * that doesn't seem worth it currently, as a 2PC commit is heavyweight
     * enough for this not to be the bottleneck.  If it ever becomes a
     * bottleneck it may also be worth considering to combine this with the
     * subsequent ProcArrayRemove()
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    pgxactoff = (*proc).pgxactoff;

    *(*ProcGlobal).xids.offset(pgxactoff as isize) = InvalidTransactionId;
    (*proc).xid = InvalidTransactionId;

    (*proc).vxid.lxid = InvalidLocalTransactionId as LocalTransactionId;
    (*proc).xmin = InvalidTransactionId;

    Assert!(((*proc).statusFlags as c_int & PROC_VACUUM_STATE_MASK) == 0);
    Assert!((*proc).delayChkptFlags == 0);

    /*
     * Need to increment completion count even though transaction hasn't
     * really committed yet. The reason for that is that GetSnapshotData()
     * omits the xid of the current transaction, thus without the increment we
     * otherwise could end up reusing the snapshot later. Which would be bad,
     * because it might not count the prepared transaction as running.
     */
    (*TransamVariables).xactCompletionCount =
        (*TransamVariables).xactCompletionCount.wrapping_add(1);

    /* Clear the subtransaction-XID cache too */
    Assert!(
        (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).count
            == (*proc).subxidStatus.count
            && (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).overflowed
                == (*proc).subxidStatus.overflowed
    );
    if (*proc).subxidStatus.count > 0 || (*proc).subxidStatus.overflowed {
        (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).count = 0;
        (*(*ProcGlobal).subxidStates.offset(pgxactoff as isize)).overflowed = false;
        (*proc).subxidStatus.count = 0;
        (*proc).subxidStatus.overflowed = false;
    }

    LWLockRelease(ProcArrayLock());
}

/*
 * Update TransamVariables->latestCompletedXid to point to latestXid if
 * currently older.
 */
unsafe fn MaintainLatestCompletedXid(latestXid: TransactionId) {
    let cur_latest: FullTransactionId = (*TransamVariables).latestCompletedXid;

    Assert!(FullTransactionIdIsValid(cur_latest));
    Assert!(!RecoveryInProgress());
    Assert!(LWLockHeldByMe(ProcArrayLock()));

    if TransactionIdPrecedes(XidFromFullTransactionId(cur_latest), latestXid) {
        (*TransamVariables).latestCompletedXid = FullXidRelativeTo(cur_latest, latestXid);
    }

    Assert!(
        IsBootstrapProcessingMode()
            || FullTransactionIdIsNormal((*TransamVariables).latestCompletedXid)
    );
}

/*
 * Same as MaintainLatestCompletedXid, except for use during WAL replay.
 */
unsafe fn MaintainLatestCompletedXidRecovery(latestXid: TransactionId) {
    let cur_latest: FullTransactionId = (*TransamVariables).latestCompletedXid;
    let rel: FullTransactionId;

    Assert!(AmStartupProcess() || !IsUnderPostmaster);
    Assert!(LWLockHeldByMe(ProcArrayLock()));

    /*
     * Need a FullTransactionId to compare latestXid with. Can't rely on
     * latestCompletedXid to be initialized in recovery. But in recovery it's
     * safe to access nextXid without a lock for the startup process.
     */
    rel = (*TransamVariables).nextXid;
    Assert!(FullTransactionIdIsValid((*TransamVariables).nextXid));

    if !FullTransactionIdIsValid(cur_latest)
        || TransactionIdPrecedes(XidFromFullTransactionId(cur_latest), latestXid)
    {
        (*TransamVariables).latestCompletedXid = FullXidRelativeTo(rel, latestXid);
    }

    Assert!(FullTransactionIdIsNormal(
        (*TransamVariables).latestCompletedXid
    ));
}

/*
 * ProcArrayInitRecovery -- initialize recovery xid mgmt environment
 *
 * Remember up to where the startup process initialized the CLOG and subtrans
 * so we can ensure it's initialized gaplessly up to the point where necessary
 * while in recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayInitRecovery(initializedUptoXID: TransactionId) {
    Assert!(standbyState == STANDBY_INITIALIZED);
    Assert!(TransactionIdIsNormal(initializedUptoXID));

    /*
     * we set latestObservedXid to the xid SUBTRANS has been initialized up
     * to, so we can extend it from that point onwards in
     * RecordKnownAssignedTransactionIds, and when we get consistent in
     * ProcArrayApplyRecoveryInfo().
     */
    latestObservedXid = initializedUptoXID;
    TransactionIdRetreat(&raw mut latestObservedXid);
}

/*
 * ProcArrayApplyRecoveryInfo -- apply recovery info about xids
 *
 * Takes us through 3 states: Initialized, Pending and Ready.
 * Normal case is to go all the way to Ready straight away, though there
 * are atypical cases where we need to take it in steps.
 *
 * Use the data about running transactions on the primary to create the initial
 * state of KnownAssignedXids. We also use these records to regularly prune
 * KnownAssignedXids because we know it is possible that some transactions
 * with FATAL errors fail to write abort records, which could cause eventual
 * overflow.
 *
 * See comments for LogStandbySnapshot().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayApplyRecoveryInfo(running: RunningTransactions) {
    pg_func!(ProcArrayApplyRecoveryInfo);
    let xids: *mut TransactionId;
    let mut advanceNextXid: TransactionId;
    let mut nxids: c_int;
    let mut i: c_int;

    Assert!(standbyState >= STANDBY_INITIALIZED);
    Assert!(TransactionIdIsValid((*running).nextXid));
    Assert!(TransactionIdIsValid((*running).oldestRunningXid));
    Assert!(TransactionIdIsNormal((*running).latestCompletedXid));

    /*
     * Remove stale transactions, if any.
     */
    ExpireOldKnownAssignedTransactionIds((*running).oldestRunningXid);

    /*
     * Adjust TransamVariables->nextXid before StandbyReleaseOldLocks(),
     * because we will need it up to date for accessing two-phase transactions
     * in StandbyReleaseOldLocks().
     */
    advanceNextXid = (*running).nextXid;
    TransactionIdRetreat(&raw mut advanceNextXid);
    AdvanceNextFullTransactionIdPastXid(advanceNextXid);
    Assert!(FullTransactionIdIsValid((*TransamVariables).nextXid));

    /*
     * Remove stale locks, if any.
     */
    StandbyReleaseOldLocks((*running).oldestRunningXid);

    /*
     * If our snapshot is already valid, nothing else to do...
     */
    if standbyState == STANDBY_SNAPSHOT_READY {
        return;
    }

    /*
     * If our initial RunningTransactionsData had an overflowed snapshot then
     * we knew we were missing some subxids from our snapshot. If we continue
     * to see overflowed snapshots then we might never be able to start up, so
     * we make another test to see if our snapshot is now valid. We know that
     * the missing subxids are equal to or earlier than nextXid. After we
     * initialise we continue to apply changes during recovery, so once the
     * oldestRunningXid is later than the nextXid from the initial snapshot we
     * know that we no longer have missing information and can mark the
     * snapshot as valid.
     */
    if standbyState == STANDBY_SNAPSHOT_PENDING {
        /*
         * If the snapshot isn't overflowed or if its empty we can reset our
         * pending state and use this snapshot instead.
         */
        if (*running).subxid_status != SUBXIDS_MISSING || (*running).xcnt == 0 {
            /*
             * If we have already collected known assigned xids, we need to
             * throw them away before we apply the recovery snapshot.
             */
            KnownAssignedXidsReset();
            standbyState = STANDBY_INITIALIZED;
        } else {
            if TransactionIdPrecedes(standbySnapshotPendingXmin, (*running).oldestRunningXid) {
                standbyState = STANDBY_SNAPSHOT_READY;
                elog!(DEBUG1, "recovery snapshots are now enabled");
            } else {
                elog!(
                    DEBUG1,
                    "recovery snapshot waiting for non-overflowed snapshot or until oldest active xid on standby is at least %u (now %u)",
                    standbySnapshotPendingXmin,
                    (*running).oldestRunningXid
                );
            }
            return;
        }
    }

    Assert!(standbyState == STANDBY_INITIALIZED);

    /*
     * NB: this can be reached at least twice, so make sure new code can deal
     * with that.
     */

    /*
     * Nobody else is running yet, but take locks anyhow
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    /*
     * KnownAssignedXids is sorted so we cannot just add the xids, we have to
     * sort them first.
     *
     * Some of the new xids are top-level xids and some are subtransactions.
     * We don't call SubTransSetParent because it doesn't matter yet. If we
     * aren't overflowed then all xids will fit in snapshot and so we don't
     * need subtrans. If we later overflow, an xid assignment record will add
     * xids to subtrans. If RunningTransactionsData is overflowed then we
     * don't have enough information to correctly update subtrans anyway.
     */

    /*
     * Allocate a temporary array to avoid modifying the array passed as
     * argument.
     */
    /* the int sum (from a WAL record) is converted to Size by palloc_mul() */
    xids = palloc_array::<TransactionId>((*running).xcnt.wrapping_add((*running).subxcnt) as Size);

    /*
     * Add to the temp array any xids which have not already completed.
     */
    nxids = 0;
    i = 0;
    while i < (*running).xcnt.wrapping_add((*running).subxcnt) {
        let xid: TransactionId = *(*running).xids.offset(i as isize);

        /*
         * The running-xacts snapshot can contain xids that were still visible
         * in the procarray when the snapshot was taken, but were already
         * WAL-logged as completed. They're not running anymore, so ignore
         * them.
         */
        if TransactionIdDidCommit(xid) || TransactionIdDidAbort(xid) {
            i += 1;
            continue;
        }

        *xids.offset(nxids as isize) = xid;
        nxids += 1;
        i += 1;
    }

    if nxids > 0 {
        if (*procArray).numKnownAssignedXids != 0 {
            LWLockRelease(ProcArrayLock());
            elog!(ERROR, "KnownAssignedXids is not empty");
        }

        /*
         * Sort the array so that we can add them safely into
         * KnownAssignedXids.
         *
         * We have to sort them logically, because in KnownAssignedXidsAdd we
         * call TransactionIdFollowsOrEquals and so on. But we know these XIDs
         * come from RUNNING_XACTS, which means there are only normal XIDs
         * from the same epoch, so this is safe.
         */
        qsort(
            xids,
            nxids as usize,
            size_of::<TransactionId>(),
            xidLogicalComparator,
        );

        /*
         * Add the sorted snapshot into KnownAssignedXids.  The running-xacts
         * snapshot may include duplicated xids because of prepared
         * transactions, so ignore them.
         */
        i = 0;
        while i < nxids {
            if i > 0
                && TransactionIdEquals(*xids.offset((i - 1) as isize), *xids.offset(i as isize))
            {
                elog!(
                    DEBUG1,
                    "found duplicated transaction %u for KnownAssignedXids insertion",
                    *xids.offset(i as isize)
                );
                i += 1;
                continue;
            }
            KnownAssignedXidsAdd(*xids.offset(i as isize), *xids.offset(i as isize), true);
            i += 1;
        }

        KnownAssignedXidsDisplay(DEBUG3 as c_int);
    }

    pfree(xids.cast());

    /*
     * latestObservedXid is at least set to the point where SUBTRANS was
     * started up to (cf. ProcArrayInitRecovery()) or to the biggest xid
     * RecordKnownAssignedTransactionIds() was called for.  Initialize
     * subtrans from thereon, up to nextXid - 1.
     *
     * We need to duplicate parts of RecordKnownAssignedTransactionId() here,
     * because we've just added xids to the known assigned xids machinery that
     * haven't gone through RecordKnownAssignedTransactionId().
     */
    Assert!(TransactionIdIsNormal(latestObservedXid));
    TransactionIdAdvance(&raw mut latestObservedXid);
    while TransactionIdPrecedes(latestObservedXid, (*running).nextXid) {
        ExtendSUBTRANS(latestObservedXid);
        TransactionIdAdvance(&raw mut latestObservedXid);
    }
    TransactionIdRetreat(&raw mut latestObservedXid); /* = running->nextXid - 1 */

    /* ----------
     * Now we've got the running xids we need to set the global values that
     * are used to track snapshots as they evolve further.
     *
     * - latestCompletedXid which will be the xmax for snapshots
     * - lastOverflowedXid which shows whether snapshots overflow
     * - nextXid
     *
     * If the snapshot overflowed, then we still initialise with what we know,
     * but the recovery snapshot isn't fully valid yet because we know there
     * are some subxids missing. We don't know the specific subxids that are
     * missing, so conservatively assume the last one is latestObservedXid.
     * ----------
     */
    if (*running).subxid_status == SUBXIDS_MISSING {
        standbyState = STANDBY_SNAPSHOT_PENDING;

        standbySnapshotPendingXmin = latestObservedXid;
        (*procArray).lastOverflowedXid = latestObservedXid;
    } else {
        standbyState = STANDBY_SNAPSHOT_READY;

        standbySnapshotPendingXmin = InvalidTransactionId;

        /*
         * If the 'xids' array didn't include all subtransactions, we have to
         * mark any snapshots taken as overflowed.
         */
        if (*running).subxid_status == SUBXIDS_IN_SUBTRANS {
            (*procArray).lastOverflowedXid = latestObservedXid;
        } else {
            Assert!((*running).subxid_status == SUBXIDS_IN_ARRAY);
            (*procArray).lastOverflowedXid = InvalidTransactionId;
        }
    }

    /*
     * If a transaction wrote a commit record in the gap between taking and
     * logging the snapshot then latestCompletedXid may already be higher than
     * the value from the snapshot, so check before we use the incoming value.
     * It also might not yet be set at all.
     */
    MaintainLatestCompletedXidRecovery((*running).latestCompletedXid);

    /*
     * NB: No need to increment TransamVariables->xactCompletionCount here,
     * nobody can see it yet.
     */

    LWLockRelease(ProcArrayLock());

    KnownAssignedXidsDisplay(DEBUG3 as c_int);
    if standbyState == STANDBY_SNAPSHOT_READY {
        elog!(DEBUG1, "recovery snapshots are now enabled");
    } else {
        elog!(
            DEBUG1,
            "recovery snapshot waiting for non-overflowed snapshot or until oldest active xid on standby is at least %u (now %u)",
            standbySnapshotPendingXmin,
            (*running).oldestRunningXid
        );
    }
}

/*
 * ProcArrayApplyXidAssignment
 *		Process an XLOG_XACT_ASSIGNMENT WAL record
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayApplyXidAssignment(
    topxid: TransactionId,
    nsubxids: c_int,
    subxids: *mut TransactionId,
) {
    let max_xid: TransactionId;
    let mut i: c_int;

    Assert!(standbyState >= STANDBY_INITIALIZED);

    max_xid = TransactionIdLatest(topxid, nsubxids, subxids);

    /*
     * Mark all the subtransactions as observed.
     *
     * NOTE: This will fail if the subxid contains too many previously
     * unobserved xids to fit into known-assigned-xids. That shouldn't happen
     * as the code stands, because xid-assignment records should never contain
     * more than PGPROC_MAX_CACHED_SUBXIDS entries.
     */
    RecordKnownAssignedTransactionIds(max_xid);

    /*
     * Notice that we update pg_subtrans with the top-level xid, rather than
     * the parent xid. This is a difference between normal processing and
     * recovery, yet is still correct in all cases. The reason is that
     * subtransaction commit is not marked in clog until commit processing, so
     * all aborted subtransactions have already been clearly marked in clog.
     * As a result we are able to refer directly to the top-level
     * transaction's state rather than skipping through all the intermediate
     * states in the subtransaction tree. This should be the first time we
     * have attempted to SubTransSetParent().
     */
    i = 0;
    while i < nsubxids {
        SubTransSetParent(*subxids.offset(i as isize), topxid);
        i += 1;
    }

    /* KnownAssignedXids isn't maintained yet, so we're done for now */
    if standbyState == STANDBY_INITIALIZED {
        return;
    }

    /*
     * Uses same locking as transaction commit
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    /*
     * Remove subxids from known-assigned-xacts.
     */
    KnownAssignedXidsRemoveTree(InvalidTransactionId, nsubxids, subxids);

    /*
     * Advance lastOverflowedXid to be at least the last of these subxids.
     */
    if TransactionIdPrecedes((*procArray).lastOverflowedXid, max_xid) {
        (*procArray).lastOverflowedXid = max_xid;
    }

    LWLockRelease(ProcArrayLock());
}

/* &proc->subxids.xids[0] */
#[inline(always)]
unsafe fn subxids_of(proc: *mut PGPROC) -> *mut TransactionId {
    (&raw mut (*proc).subxids.xids).cast::<TransactionId>()
}

/*
 * TransactionIdIsInProgress -- is given transaction running in some backend
 *
 * Aside from some shortcuts such as checking RecentXmin and our own Xid,
 * there are four possibilities for finding a running transaction:
 *
 * 1. The given Xid is a main transaction Id.  We will find this out cheaply
 * by looking at ProcGlobal->xids.
 *
 * 2. The given Xid is one of the cached subxact Xids in the PGPROC array.
 * We can find this out cheaply too.
 *
 * 3. In Hot Standby mode, we must search the KnownAssignedXids list to see
 * if the Xid is running on the primary.
 *
 * 4. Search the SubTrans tree to find the Xid's topmost parent, and then see
 * if that is running according to ProcGlobal->xids[] or KnownAssignedXids.
 * This is the slowest way, but sadly it has to be done always if the others
 * failed, unless we see that the cached subxact sets are complete (none have
 * overflowed).
 *
 * ProcArrayLock has to be held while we do 1, 2, 3.  If we save the top Xids
 * while doing 1 and 3, we can release the ProcArrayLock while we do 4.
 * This buys back some concurrency (and we can't retrieve the main Xids from
 * ProcGlobal->xids[] again anyway; see GetNewTransactionId).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TransactionIdIsInProgress(xid: TransactionId) -> bool {
    pg_func!(TransactionIdIsInProgress);
    static mut xids: *mut TransactionId = null_mut();
    static mut other_xids: *mut TransactionId = null_mut();
    let other_subxidstates: *mut XidCacheStatus;
    let mut nxids: c_int = 0;
    let arrayP: *mut ProcArrayStruct = procArray;
    let topxid: TransactionId;
    let latestCompletedXid: TransactionId;
    let mypgxactoff: c_int;
    let numProcs: c_int;
    let mut j: c_int;

    /*
     * Don't bother checking a transaction older than RecentXmin; it could not
     * possibly still be running.  (Note: in particular, this guarantees that
     * we reject InvalidTransactionId, FrozenTransactionId, etc as not
     * running.)
     */
    if TransactionIdPrecedes(xid, RecentXmin) {
        xc_by_recent_xmin_inc();
        return false;
    }

    /*
     * We may have just checked the status of this transaction, so if it is
     * already known to be completed, we can fall out without any access to
     * shared memory.
     */
    if TransactionIdEquals(cachedXidIsNotInProgress, xid) {
        xc_by_known_xact_inc();
        return false;
    }

    /*
     * Also, we can handle our own transaction (and subtransactions) without
     * any access to shared memory.
     */
    if TransactionIdIsCurrentTransactionId(xid) {
        xc_by_my_xact_inc();
        return true;
    }

    /*
     * If first time through, get workspace to remember main XIDs in. We
     * malloc it permanently to avoid repeated palloc/pfree overhead.
     */
    if xids.is_null() {
        /*
         * In hot standby mode, reserve enough space to hold all xids in the
         * known-assigned list. If we later finish recovery, we no longer need
         * the bigger array, but we don't bother to shrink it.
         */
        let maxxids: c_int = if RecoveryInProgress() {
            TOTAL_MAX_CACHED_SUBXIDS()
        } else {
            (*arrayP).maxProcs
        };

        /* the int count is converted to size_t for the multiplication */
        xids = malloc((maxxids as usize).wrapping_mul(size_of::<TransactionId>()) as _)
            as *mut TransactionId;
        if xids.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
    }

    other_xids = (*ProcGlobal).xids;
    other_subxidstates = (*ProcGlobal).subxidStates;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    /*
     * Now that we have the lock, we can check latestCompletedXid; if the
     * target Xid is after that, it's surely still running.
     */
    latestCompletedXid = XidFromFullTransactionId((*TransamVariables).latestCompletedXid);
    if TransactionIdPrecedes(latestCompletedXid, xid) {
        LWLockRelease(ProcArrayLock());
        xc_by_latest_xid_inc();
        return true;
    }

    /* No shortcuts, gotta grovel through the array */
    mypgxactoff = (*MyProc).pgxactoff;
    numProcs = (*arrayP).numProcs;
    let mut pgxactoff: c_int = 0;
    while pgxactoff < numProcs {
        let pgprocno: c_int;
        let proc: *mut PGPROC;
        let pxid: TransactionId;
        let pxids: c_int;

        /* Ignore ourselves --- dealt with it above */
        if pgxactoff == mypgxactoff {
            pgxactoff += 1;
            continue;
        }

        /* Fetch xid just once - see GetNewTransactionId */
        pxid = UINT32_ACCESS_ONCE(other_xids.offset(pgxactoff as isize));

        if !TransactionIdIsValid(pxid) {
            pgxactoff += 1;
            continue;
        }

        /*
         * Step 1: check the main Xid
         */
        if TransactionIdEquals(pxid, xid) {
            LWLockRelease(ProcArrayLock());
            xc_by_main_xid_inc();
            return true;
        }

        /*
         * We can ignore main Xids that are younger than the target Xid, since
         * the target could not possibly be their child.
         */
        if TransactionIdPrecedes(xid, pxid) {
            pgxactoff += 1;
            continue;
        }

        /*
         * Step 2: check the cached child-Xids arrays
         */
        pxids = (*other_subxidstates.offset(pgxactoff as isize)).count as c_int;
        pg_read_barrier(); /* pairs with barrier in GetNewTransactionId() */
        pgprocno = *pgprocnos_of(arrayP).offset(pgxactoff as isize);
        proc = allProcs.offset(pgprocno as isize);
        j = pxids - 1;
        while j >= 0 {
            /* Fetch xid just once - see GetNewTransactionId */
            let cxid: TransactionId = UINT32_ACCESS_ONCE(subxids_of(proc).offset(j as isize));

            if TransactionIdEquals(cxid, xid) {
                LWLockRelease(ProcArrayLock());
                xc_by_child_xid_inc();
                return true;
            }
            j -= 1;
        }

        /*
         * Save the main Xid for step 4.  We only need to remember main Xids
         * that have uncached children.  (Note: there is no race condition
         * here because the overflowed flag cannot be cleared, only set, while
         * we hold ProcArrayLock.  So we can't miss an Xid that we need to
         * worry about.)
         */
        if (*other_subxidstates.offset(pgxactoff as isize)).overflowed {
            *xids.offset(nxids as isize) = pxid;
            nxids += 1;
        }
        pgxactoff += 1;
    }

    /*
     * Step 3: in hot standby mode, check the known-assigned-xids list.  XIDs
     * in the list must be treated as running.
     */
    if RecoveryInProgress() {
        /* none of the PGPROC entries should have XIDs in hot standby mode */
        Assert!(nxids == 0);

        if KnownAssignedXidExists(xid) {
            LWLockRelease(ProcArrayLock());
            xc_by_known_assigned_inc();
            return true;
        }

        /*
         * If the KnownAssignedXids overflowed, we have to check pg_subtrans
         * too.  Fetch all xids from KnownAssignedXids that are lower than
         * xid, since if xid is a subtransaction its parent will always have a
         * lower value.  Note we will collect both main and subXIDs here, but
         * there's no help for it.
         */
        if TransactionIdPrecedesOrEquals(xid, (*procArray).lastOverflowedXid) {
            nxids = KnownAssignedXidsGet(xids, xid);
        }
    }

    LWLockRelease(ProcArrayLock());

    /*
     * If none of the relevant caches overflowed, we know the Xid is not
     * running without even looking at pg_subtrans.
     */
    if nxids == 0 {
        xc_no_overflow_inc();
        cachedXidIsNotInProgress = xid;
        return false;
    }

    /*
     * Step 4: have to check pg_subtrans.
     *
     * At this point, we know it's either a subtransaction of one of the Xids
     * in xids[], or it's not running.  If it's an already-failed
     * subtransaction, we want to say "not running" even though its parent may
     * still be running.  So first, check pg_xact to see if it's been aborted.
     */
    xc_slow_answer_inc();

    if TransactionIdDidAbort(xid) {
        cachedXidIsNotInProgress = xid;
        return false;
    }

    /*
     * It isn't aborted, so check whether the transaction tree it belongs to
     * is still running (or, more precisely, whether it was running when we
     * held ProcArrayLock).
     */
    topxid = SubTransGetTopmostTransaction(xid);
    Assert!(TransactionIdIsValid(topxid));
    /* the int count is converted to pg_lfind32()'s uint32 */
    if !TransactionIdEquals(topxid, xid) && pg_lfind32(topxid, xids, nxids as uint32) {
        return true;
    }

    cachedXidIsNotInProgress = xid;
    false
}

/*
 * Determine XID horizons.
 *
 * This is used by wrapper functions like GetOldestNonRemovableTransactionId()
 * (for VACUUM), GetReplicationHorizons() (for hot_standby_feedback), etc as
 * well as "internally" by GlobalVisUpdate() (see comment above struct
 * GlobalVisState).
 *
 * See the definition of ComputeXidHorizonsResult for the various computed
 * horizons.
 *
 * For VACUUM separate horizons (used to decide which deleted tuples must
 * be preserved), for shared and non-shared tables are computed.  For shared
 * relations backends in all databases must be considered, but for non-shared
 * relations that's not required, since only backends in my own database could
 * ever see the tuples in them. Also, we can ignore concurrently running lazy
 * VACUUMs because (a) they must be working on other tables, and (b) they
 * don't need to do snapshot-based lookups.
 *
 * This also computes a horizon used to truncate pg_subtrans. For that
 * backends in all databases have to be considered, and concurrently running
 * lazy VACUUMs cannot be ignored, as they still may perform pg_subtrans
 * accesses.
 *
 * Note: we include all currently running xids in the set of considered xids.
 * This ensures that if a just-started xact has not yet set its snapshot,
 * when it does set the snapshot it cannot set xmin less than what we compute.
 * See notes in src/backend/access/transam/README.
 *
 * Note: despite the above, it's possible for the calculated values to move
 * backwards on repeated calls. The calculated values are conservative, so
 * that anything older is definitely not considered as running by anyone
 * anymore, but the exact values calculated depend on a number of things. For
 * example, if there are no transactions running in the current database, the
 * horizon for normal tables will be latestCompletedXid. If a transaction
 * begins after that, its xmin will include in-progress transactions in other
 * databases that started earlier, so another call will return a lower value.
 * Nonetheless it is safe to vacuum a table in the current database with the
 * first result.  There are also replication-related effects: a walsender
 * process can set its xmin based on transactions that are no longer running
 * on the primary but are still being replayed on the standby, thus possibly
 * making the values go backwards.  In this case there is a possibility that
 * we lose data that the standby would like to have, but unless the standby
 * uses a replication slot to make its xmin persistent there is little we can
 * do about that --- data is only protected if the walsender runs continuously
 * while queries are executed on the standby.  (The Hot Standby code deals
 * with such cases by failing standby queries that needed to access
 * already-removed data, so there's no integrity bug.)
 *
 * Note: the approximate horizons (see definition of GlobalVisState) are
 * updated by the computations done here. That's currently required for
 * correctness and a small optimization. Without doing so it's possible that
 * heap vacuum's call to heap_page_prune_and_freeze() uses a more conservative
 * horizon than later when deciding which tuples can be removed - which the
 * code doesn't expect (breaking HOT).
 */
unsafe fn ComputeXidHorizons(h: *mut ComputeXidHorizonsResult) {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut kaxmin: TransactionId = 0;
    let in_recovery: bool = RecoveryInProgress();
    let other_xids: *mut TransactionId = (*ProcGlobal).xids;

    /* inferred after ProcArrayLock is released */
    (*h).catalog_oldest_nonremovable = InvalidTransactionId;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    (*h).latest_completed = (*TransamVariables).latestCompletedXid;

    /*
     * We initialize the MIN() calculation with latestCompletedXid + 1. This
     * is a lower bound for the XIDs that might appear in the ProcArray later,
     * and so protects us against overestimating the result due to future
     * additions.
     */
    {
        let mut initial: TransactionId;

        initial = XidFromFullTransactionId((*h).latest_completed);
        Assert!(TransactionIdIsValid(initial));
        TransactionIdAdvance(&raw mut initial);

        (*h).oldest_considered_running = initial;
        (*h).shared_oldest_nonremovable = initial;
        (*h).data_oldest_nonremovable = initial;

        /*
         * Only modifications made by this backend affect the horizon for
         * temporary relations. Instead of a check in each iteration of the
         * loop over all PGPROCs it is cheaper to just initialize to the
         * current top-level xid any.
         *
         * Without an assigned xid we could use a horizon as aggressive as
         * GetNewTransactionId(), but we can get away with the much cheaper
         * latestCompletedXid + 1: If this backend has no xid there, by
         * definition, can't be any newer changes in the temp table than
         * latestCompletedXid.
         */
        if TransactionIdIsValid((*MyProc).xid) {
            (*h).temp_oldest_nonremovable = (*MyProc).xid;
        } else {
            (*h).temp_oldest_nonremovable = initial;
        }
    }

    /*
     * Fetch slot horizons while ProcArrayLock is held - the
     * LWLockAcquire/LWLockRelease are a barrier, ensuring this happens inside
     * the lock.
     */
    (*h).slot_xmin = (*procArray).replication_slot_xmin;
    (*h).slot_catalog_xmin = (*procArray).replication_slot_catalog_xmin;

    let mut index: c_int = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
        /* the uint8 is converted to the C local's int8 */
        let statusFlags: int8 = *(*ProcGlobal).statusFlags.offset(index as isize) as int8;
        let xid: TransactionId;
        let mut xmin: TransactionId;

        /* Fetch xid just once - see GetNewTransactionId */
        xid = UINT32_ACCESS_ONCE(other_xids.offset(index as isize));
        xmin = UINT32_ACCESS_ONCE(&raw const (*proc).xmin);

        /*
         * Consider both the transaction's Xmin, and its Xid.
         *
         * We must check both because a transaction might have an Xmin but not
         * (yet) an Xid; conversely, if it has an Xid, that could determine
         * some not-yet-set Xmin.
         */
        xmin = TransactionIdOlder(xmin, xid);

        /* if neither is set, this proc doesn't influence the horizon */
        if !TransactionIdIsValid(xmin) {
            index += 1;
            continue;
        }

        /*
         * Don't ignore any procs when determining which transactions might be
         * considered running.  While slots should ensure logical decoding
         * backends are protected even without this check, it can't hurt to
         * include them here as well..
         */
        (*h).oldest_considered_running = TransactionIdOlder((*h).oldest_considered_running, xmin);

        /*
         * Skip over backends either vacuuming (which is ok with rows being
         * removed, as long as pg_subtrans is not truncated) or doing logical
         * decoding (which manages xmin separately, check below).
         */
        /* the int8 is promoted to int */
        if (statusFlags as c_int & (PROC_IN_VACUUM | PROC_IN_LOGICAL_DECODING)) != 0 {
            index += 1;
            continue;
        }

        /* shared tables need to take backends in all databases into account */
        (*h).shared_oldest_nonremovable = TransactionIdOlder((*h).shared_oldest_nonremovable, xmin);

        /*
         * Normally sessions in other databases are ignored for anything but
         * the shared horizon.
         *
         * However, include them when MyDatabaseId is not (yet) set.  A
         * backend in the process of starting up must not compute a "too
         * aggressive" horizon, otherwise we could end up using it to prune
         * still-needed data away.  If the current backend never connects to a
         * database this is harmless, because data_oldest_nonremovable will
         * never be utilized.
         *
         * Also, sessions marked with PROC_AFFECTS_ALL_HORIZONS should always
         * be included.  (This flag is used for hot standby feedback, which
         * can't be tied to a specific database.)
         *
         * Also, while in recovery we cannot compute an accurate per-database
         * horizon, as all xids are managed via the KnownAssignedXids
         * machinery.
         */
        if (*proc).databaseId == MyDatabaseId
            || MyDatabaseId == InvalidOid
            || (statusFlags as c_int & PROC_AFFECTS_ALL_HORIZONS) != 0
            || in_recovery
        {
            (*h).data_oldest_nonremovable = TransactionIdOlder((*h).data_oldest_nonremovable, xmin);
        }
        index += 1;
    }

    /*
     * If in recovery fetch oldest xid in KnownAssignedXids, will be applied
     * after lock is released.
     */
    if in_recovery {
        kaxmin = KnownAssignedXidsGetOldestXmin();
    }

    /*
     * No other information from shared state is needed, release the lock
     * immediately. The rest of the computations can be done without a lock.
     */
    LWLockRelease(ProcArrayLock());

    if in_recovery {
        (*h).oldest_considered_running = TransactionIdOlder((*h).oldest_considered_running, kaxmin);
        (*h).shared_oldest_nonremovable =
            TransactionIdOlder((*h).shared_oldest_nonremovable, kaxmin);
        (*h).data_oldest_nonremovable = TransactionIdOlder((*h).data_oldest_nonremovable, kaxmin);
        /* temp relations cannot be accessed in recovery */
    }

    Assert!(TransactionIdPrecedesOrEquals(
        (*h).oldest_considered_running,
        (*h).shared_oldest_nonremovable
    ));
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).shared_oldest_nonremovable,
        (*h).data_oldest_nonremovable
    ));

    /*
     * Check whether there are replication slots requiring an older xmin.
     */
    (*h).shared_oldest_nonremovable =
        TransactionIdOlder((*h).shared_oldest_nonremovable, (*h).slot_xmin);
    (*h).data_oldest_nonremovable =
        TransactionIdOlder((*h).data_oldest_nonremovable, (*h).slot_xmin);

    /*
     * The only difference between catalog / data horizons is that the slot's
     * catalog xmin is applied to the catalog one (so catalogs can be accessed
     * for logical decoding). Initialize with data horizon, and then back up
     * further if necessary. Have to back up the shared horizon as well, since
     * that also can contain catalogs.
     */
    (*h).shared_oldest_nonremovable_raw = (*h).shared_oldest_nonremovable;
    (*h).shared_oldest_nonremovable =
        TransactionIdOlder((*h).shared_oldest_nonremovable, (*h).slot_catalog_xmin);
    (*h).catalog_oldest_nonremovable = (*h).data_oldest_nonremovable;
    (*h).catalog_oldest_nonremovable =
        TransactionIdOlder((*h).catalog_oldest_nonremovable, (*h).slot_catalog_xmin);

    /*
     * It's possible that slots backed up the horizons further than
     * oldest_considered_running. Fix.
     */
    (*h).oldest_considered_running = TransactionIdOlder(
        (*h).oldest_considered_running,
        (*h).shared_oldest_nonremovable,
    );
    (*h).oldest_considered_running = TransactionIdOlder(
        (*h).oldest_considered_running,
        (*h).catalog_oldest_nonremovable,
    );
    (*h).oldest_considered_running = TransactionIdOlder(
        (*h).oldest_considered_running,
        (*h).data_oldest_nonremovable,
    );

    /*
     * shared horizons have to be at least as old as the oldest visible in
     * current db
     */
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).shared_oldest_nonremovable,
        (*h).data_oldest_nonremovable
    ));
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).shared_oldest_nonremovable,
        (*h).catalog_oldest_nonremovable
    ));

    /*
     * Horizons need to ensure that pg_subtrans access is still possible for
     * the relevant backends.
     */
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).oldest_considered_running,
        (*h).shared_oldest_nonremovable
    ));
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).oldest_considered_running,
        (*h).catalog_oldest_nonremovable
    ));
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).oldest_considered_running,
        (*h).data_oldest_nonremovable
    ));
    Assert!(TransactionIdPrecedesOrEquals(
        (*h).oldest_considered_running,
        (*h).temp_oldest_nonremovable
    ));
    Assert!(
        !TransactionIdIsValid((*h).slot_xmin)
            || TransactionIdPrecedesOrEquals((*h).oldest_considered_running, (*h).slot_xmin)
    );
    Assert!(
        !TransactionIdIsValid((*h).slot_catalog_xmin)
            || TransactionIdPrecedesOrEquals(
                (*h).oldest_considered_running,
                (*h).slot_catalog_xmin
            )
    );

    /* update approximate horizons with the computed horizons */
    GlobalVisUpdateApply(h);
}

/*
 * Determine what kind of visibility horizon needs to be used for a
 * relation. If rel is NULL, the most conservative horizon is used.
 */
#[inline(always)]
unsafe fn GlobalVisHorizonKindForRel(rel: Relation) -> GlobalVisHorizonKind {
    /*
     * Other relkinds currently don't contain xids, nor always the necessary
     * logical decoding markers.
     */
    Assert!(
        rel.is_null()
            || (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char
            || (*(*rel).rd_rel).relkind == RELKIND_TOASTVALUE as c_char
    );

    if rel.is_null() || (*(*rel).rd_rel).relisshared || RecoveryInProgress() {
        VISHORIZON_SHARED
    } else if IsCatalogRelation(rel) || RelationIsAccessibleInLogicalDecoding(rel) {
        VISHORIZON_CATALOG
    } else if !RELATION_IS_LOCAL(rel) {
        VISHORIZON_DATA
    } else {
        VISHORIZON_TEMP
    }
}

/*
 * Return the oldest XID for which deleted tuples must be preserved in the
 * passed table.
 *
 * If rel is not NULL the horizon may be considerably more recent than
 * otherwise (i.e. fewer tuples will be removable). In the NULL case a horizon
 * that is correct (but not optimal) for all relations will be returned.
 *
 * This is used by VACUUM to decide which deleted tuples must be preserved in
 * the passed in table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestNonRemovableTransactionId(rel: Relation) -> TransactionId {
    let mut horizons: MaybeUninit<ComputeXidHorizonsResult> = MaybeUninit::uninit();

    ComputeXidHorizons(horizons.as_mut_ptr());

    match GlobalVisHorizonKindForRel(rel) {
        VISHORIZON_SHARED => return (*horizons.as_ptr()).shared_oldest_nonremovable,
        VISHORIZON_CATALOG => return (*horizons.as_ptr()).catalog_oldest_nonremovable,
        VISHORIZON_DATA => return (*horizons.as_ptr()).data_oldest_nonremovable,
        VISHORIZON_TEMP => return (*horizons.as_ptr()).temp_oldest_nonremovable,
        _ => {}
    }

    /* just to prevent compiler warnings */
    InvalidTransactionId
}

/*
 * Return the oldest transaction id any currently running backend might still
 * consider running. This should not be used for visibility / pruning
 * determinations (see GetOldestNonRemovableTransactionId()), but for
 * decisions like up to where pg_subtrans can be truncated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestTransactionIdConsideredRunning() -> TransactionId {
    let mut horizons: MaybeUninit<ComputeXidHorizonsResult> = MaybeUninit::uninit();

    ComputeXidHorizons(horizons.as_mut_ptr());

    (*horizons.as_ptr()).oldest_considered_running
}

/*
 * Return the visibility horizons for a hot standby feedback message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetReplicationHorizons(
    xmin: *mut TransactionId,
    catalog_xmin: *mut TransactionId,
) {
    let mut horizons: MaybeUninit<ComputeXidHorizonsResult> = MaybeUninit::uninit();

    ComputeXidHorizons(horizons.as_mut_ptr());

    /*
     * Don't want to use shared_oldest_nonremovable here, as that contains the
     * effect of replication slot's catalog_xmin. We want to send a separate
     * feedback for the catalog horizon, so the primary can remove data table
     * contents more aggressively.
     */
    *xmin = (*horizons.as_ptr()).shared_oldest_nonremovable_raw;
    *catalog_xmin = (*horizons.as_ptr()).slot_catalog_xmin;
}

/*
 * GetMaxSnapshotXidCount -- get max size for snapshot XID array
 *
 * We have to export this for use by snapmgr.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMaxSnapshotXidCount() -> c_int {
    (*procArray).maxProcs
}

/*
 * GetMaxSnapshotSubxidCount -- get max size for snapshot sub-XID array
 *
 * We have to export this for use by snapmgr.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMaxSnapshotSubxidCount() -> c_int {
    TOTAL_MAX_CACHED_SUBXIDS()
}

/*
 * Helper function for GetSnapshotData() that checks if the bulk of the
 * visibility information in the snapshot is still valid. If so, it updates
 * the fields that need to change and returns true. Otherwise it returns
 * false.
 *
 * This very likely can be evolved to not need ProcArrayLock held (at very
 * least in the case we already hold a snapshot), but that's for another day.
 */
unsafe fn GetSnapshotDataReuse(snapshot: Snapshot) -> bool {
    let curXactCompletionCount: uint64;

    Assert!(LWLockHeldByMe(ProcArrayLock()));

    if unlikely((*snapshot).snapXactCompletionCount == 0) {
        return false;
    }

    curXactCompletionCount = (*TransamVariables).xactCompletionCount;
    if curXactCompletionCount != (*snapshot).snapXactCompletionCount {
        return false;
    }

    /*
     * If the current xactCompletionCount is still the same as it was at the
     * time the snapshot was built, we can be sure that rebuilding the
     * contents of the snapshot the hard way would result in the same snapshot
     * contents:
     *
     * As explained in transam/README, the set of xids considered running by
     * GetSnapshotData() cannot change while ProcArrayLock is held. Snapshot
     * contents only depend on transactions with xids and xactCompletionCount
     * is incremented whenever a transaction with an xid finishes (while
     * holding ProcArrayLock exclusively). Thus the xactCompletionCount check
     * ensures we would detect if the snapshot would have changed.
     *
     * As the snapshot contents are the same as it was before, it is safe to
     * re-enter the snapshot's xmin into the PGPROC array. None of the rows
     * visible under the snapshot could already have been removed (that'd
     * require the set of running transactions to change) and it fulfills the
     * requirement that concurrent GetSnapshotData() calls yield the same
     * xmin.
     */
    if !TransactionIdIsValid((*MyProc).xmin) {
        /* MyProc->xmin = TransactionXmin = snapshot->xmin; */
        TransactionXmin = (*snapshot).xmin;
        (*MyProc).xmin = TransactionXmin;
    }

    RecentXmin = (*snapshot).xmin;
    Assert!(TransactionIdPrecedesOrEquals(TransactionXmin, RecentXmin));

    (*snapshot).curcid = GetCurrentCommandId(false);
    (*snapshot).active_count = 0;
    (*snapshot).regd_count = 0;
    (*snapshot).copied = false;

    true
}

/*
 * GetSnapshotData -- returns information about running transactions.
 *
 * The returned snapshot includes xmin (lowest still-running xact ID),
 * xmax (highest completed xact ID + 1), and a list of running xact IDs
 * in the range xmin <= xid < xmax.  It is used as follows:
 *		All xact IDs < xmin are considered finished.
 *		All xact IDs >= xmax are considered still running.
 *		For an xact ID xmin <= xid < xmax, consult list to see whether
 *		it is considered running or not.
 * This ensures that the set of transactions seen as "running" by the
 * current xact will not change after it takes the snapshot.
 *
 * All running top-level XIDs are included in the snapshot, except for lazy
 * VACUUM processes.  We also try to include running subtransaction XIDs,
 * but since PGPROC has only a limited cache area for subxact XIDs, full
 * information may not be available.  If we find any overflowed subxid arrays,
 * we have to mark the snapshot's subxid data as overflowed, and extra work
 * *may* need to be done to determine what's running (see XidInMVCCSnapshot()).
 *
 * We also update the following backend-global variables:
 *		TransactionXmin: the oldest xmin of any snapshot in use in the
 *			current transaction (this is the same as MyProc->xmin).
 *		RecentXmin: the xmin computed for the most recent snapshot.  XIDs
 *			older than this are known not running any more.
 *
 * And try to advance the bounds of GlobalVis{Shared,Catalog,Data,Temp}Rels
 * for the benefit of the GlobalVisTest* family of functions.
 *
 * Note: this function should probably not be called with an argument that's
 * not statically allocated (see xip allocation below).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSnapshotData(snapshot: Snapshot) -> Snapshot {
    pg_func!(GetSnapshotData);
    let arrayP: *mut ProcArrayStruct = procArray;
    let other_xids: *mut TransactionId = (*ProcGlobal).xids;
    let mut xmin: TransactionId;
    let mut xmax: TransactionId;
    let mut count: c_int = 0;
    let mut subcount: c_int = 0;
    let mut suboverflowed: bool = false;
    let latest_completed: FullTransactionId;
    let oldestxid: TransactionId;
    let mypgxactoff: c_int;
    let myxid: TransactionId;
    let curXactCompletionCount: uint64;

    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut replication_slot_xmin: TransactionId = InvalidTransactionId;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut replication_slot_catalog_xmin: TransactionId = InvalidTransactionId;

    Assert!(!snapshot.is_null());

    /*
     * Allocating space for maxProcs xids is usually overkill; numProcs would
     * be sufficient.  But it seems better to do the malloc while not holding
     * the lock, so we can't look at numProcs.  Likewise, we allocate much
     * more subxip storage than is probably needed.
     *
     * This does open a possibility for avoiding repeated malloc/free: since
     * maxProcs does not change at runtime, we can simply reuse the previous
     * xip arrays if any.  (This relies on the fact that all callers pass
     * static SnapshotData structs.)
     */
    if (*snapshot).xip.is_null() {
        /*
         * First call for this snapshot. Snapshot is same size whether or not
         * we are in recovery, see later comments.
         */
        /* the int count is converted to size_t for the multiplication */
        (*snapshot).xip = malloc(
            (GetMaxSnapshotXidCount() as usize).wrapping_mul(size_of::<TransactionId>()) as _,
        ) as *mut TransactionId;
        if (*snapshot).xip.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
        Assert!((*snapshot).subxip.is_null());
        (*snapshot).subxip = malloc(
            (GetMaxSnapshotSubxidCount() as usize).wrapping_mul(size_of::<TransactionId>()) as _,
        ) as *mut TransactionId;
        if (*snapshot).subxip.is_null() {
            /*
             * Clean up the Snapshot state before throwing the error, so that
             * a retry does not see a partially-initialized snapshot.
             */
            free((*snapshot).xip.cast());
            (*snapshot).xip = null_mut();
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
    }

    /*
     * It is sufficient to get shared lock on ProcArrayLock, even if we are
     * going to set MyProc->xmin.
     */
    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    if GetSnapshotDataReuse(snapshot) {
        LWLockRelease(ProcArrayLock());
        return snapshot;
    }

    latest_completed = (*TransamVariables).latestCompletedXid;
    mypgxactoff = (*MyProc).pgxactoff;
    myxid = *other_xids.offset(mypgxactoff as isize);
    Assert!(myxid == (*MyProc).xid);

    oldestxid = (*TransamVariables).oldestXid;
    curXactCompletionCount = (*TransamVariables).xactCompletionCount;

    /* xmax is always latestCompletedXid + 1 */
    xmax = XidFromFullTransactionId(latest_completed);
    TransactionIdAdvance(&raw mut xmax);
    Assert!(TransactionIdIsNormal(xmax));

    /* initialize xmin calculation with xmax */
    xmin = xmax;

    /* take own xid into account, saves a check inside the loop */
    if TransactionIdIsNormal(myxid) && NormalTransactionIdPrecedes(myxid, xmin) {
        xmin = myxid;
    }

    (*snapshot).takenDuringRecovery = RecoveryInProgress();

    if !(*snapshot).takenDuringRecovery {
        let numProcs: c_int = (*arrayP).numProcs;
        let xip: *mut TransactionId = (*snapshot).xip;
        let pgprocnos: *mut c_int = pgprocnos_of(arrayP);
        let subxidStates: *mut XidCacheStatus = (*ProcGlobal).subxidStates;
        let allStatusFlags: *mut uint8 = (*ProcGlobal).statusFlags;

        /*
         * First collect set of pgxactoff/xids that need to be included in the
         * snapshot.
         */
        let mut pgxactoff: c_int = 0;
        while pgxactoff < numProcs {
            /* Fetch xid just once - see GetNewTransactionId */
            let xid: TransactionId = UINT32_ACCESS_ONCE(other_xids.offset(pgxactoff as isize));
            let statusFlags: uint8;

            Assert!(
                (*allProcs.offset(*pgprocnos_of(arrayP).offset(pgxactoff as isize) as isize))
                    .pgxactoff
                    == pgxactoff
            );

            /*
             * If the transaction has no XID assigned, we can skip it; it
             * won't have sub-XIDs either.
             */
            if likely(xid == InvalidTransactionId) {
                pgxactoff += 1;
                continue;
            }

            /*
             * We don't include our own XIDs (if any) in the snapshot. It
             * needs to be included in the xmin computation, but we did so
             * outside the loop.
             */
            if pgxactoff == mypgxactoff {
                pgxactoff += 1;
                continue;
            }

            /*
             * The only way we are able to get here with a non-normal xid is
             * during bootstrap - with this backend using
             * BootstrapTransactionId. But the above test should filter that
             * out.
             */
            Assert!(TransactionIdIsNormal(xid));

            /*
             * If the XID is >= xmax, we can skip it; such transactions will
             * be treated as running anyway (and any sub-XIDs will also be >=
             * xmax).
             */
            if !NormalTransactionIdPrecedes(xid, xmax) {
                pgxactoff += 1;
                continue;
            }

            /*
             * Skip over backends doing logical decoding which manages xmin
             * separately (check below) and ones running LAZY VACUUM.
             */
            statusFlags = *allStatusFlags.offset(pgxactoff as isize);
            /* the uint8 is promoted to int */
            if (statusFlags as c_int & (PROC_IN_LOGICAL_DECODING | PROC_IN_VACUUM)) != 0 {
                pgxactoff += 1;
                continue;
            }

            if NormalTransactionIdPrecedes(xid, xmin) {
                xmin = xid;
            }

            /* Add XID to snapshot. */
            *xip.offset(count as isize) = xid;
            count += 1;

            /*
             * Save subtransaction XIDs if possible (if we've already
             * overflowed, there's no point).  Note that the subxact XIDs must
             * be later than their parent, so no need to check them against
             * xmin.  We could filter against xmax, but it seems better not to
             * do that much work while holding the ProcArrayLock.
             *
             * The other backend can add more subxids concurrently, but cannot
             * remove any.  Hence it's important to fetch nxids just once.
             * Should be safe to use memcpy, though.  (We needn't worry about
             * missing any xids added concurrently, because they must postdate
             * xmax.)
             *
             * Again, our own XIDs are not included in the snapshot.
             */
            if !suboverflowed {
                if (*subxidStates.offset(pgxactoff as isize)).overflowed {
                    suboverflowed = true;
                } else {
                    let nsubxids: c_int = (*subxidStates.offset(pgxactoff as isize)).count as c_int;

                    if nsubxids > 0 {
                        let pgprocno: c_int = *pgprocnos.offset(pgxactoff as isize);
                        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

                        pg_read_barrier(); /* pairs with GetNewTransactionId */

                        /* the int count is converted to size_t for the multiplication */
                        memcpy(
                            (*snapshot).subxip.offset(subcount as isize).cast(),
                            subxids_of(proc).cast(),
                            (nsubxids as usize).wrapping_mul(size_of::<TransactionId>()),
                        );
                        subcount += nsubxids;
                    }
                }
            }
            pgxactoff += 1;
        }
    } else {
        /*
         * We're in hot standby, so get XIDs from KnownAssignedXids.
         *
         * We store all xids directly into subxip[]. Here's why:
         *
         * In recovery we don't know which xids are top-level and which are
         * subxacts, a design choice that greatly simplifies xid processing.
         *
         * It seems like we would want to try to put xids into xip[] only, but
         * that is fairly small. We would either need to make that bigger or
         * to increase the rate at which we WAL-log xid assignment; neither is
         * an appealing choice.
         *
         * We could try to store xids into xip[] first and then into subxip[]
         * if there are too many xids. That only works if the snapshot doesn't
         * overflow because we do not search subxip[] in that case. A simpler
         * way is to just store all xids in the subxip array because this is
         * by far the bigger array. We just leave the xip array empty.
         *
         * Either way we need to change the way XidInMVCCSnapshot() works
         * depending upon when the snapshot was taken, or change normal
         * snapshot processing so it matches.
         *
         * Note: It is possible for recovery to end before we finish taking
         * the snapshot, and for newly assigned transaction ids to be added to
         * the ProcArray.  xmax cannot change while we hold ProcArrayLock, so
         * those newly added transaction ids would be filtered away, so we
         * need not be concerned about them.
         */
        subcount = KnownAssignedXidsGetAndSetXmin((*snapshot).subxip, &raw mut xmin, xmax);

        if TransactionIdPrecedesOrEquals(xmin, (*procArray).lastOverflowedXid) {
            suboverflowed = true;
        }
    }

    /*
     * Fetch into local variable while ProcArrayLock is held - the
     * LWLockRelease below is a barrier, ensuring this happens inside the
     * lock.
     */
    replication_slot_xmin = (*procArray).replication_slot_xmin;
    replication_slot_catalog_xmin = (*procArray).replication_slot_catalog_xmin;

    if !TransactionIdIsValid((*MyProc).xmin) {
        /* MyProc->xmin = TransactionXmin = xmin; */
        TransactionXmin = xmin;
        (*MyProc).xmin = TransactionXmin;
    }

    LWLockRelease(ProcArrayLock());

    /* maintain state for GlobalVis* */
    {
        let mut def_vis_xid: TransactionId;
        let def_vis_xid_data: TransactionId;
        let def_vis_fxid: FullTransactionId;
        let def_vis_fxid_data: FullTransactionId;
        let oldestfxid: FullTransactionId;

        /*
         * Converting oldestXid is only safe when xid horizon cannot advance,
         * i.e. holding locks. While we don't hold the lock anymore, all the
         * necessary data has been gathered with lock held.
         */
        oldestfxid = FullXidRelativeTo(latest_completed, oldestxid);

        /* Check whether there's a replication slot requiring an older xmin. */
        def_vis_xid_data = TransactionIdOlder(xmin, replication_slot_xmin);

        /*
         * Rows in non-shared, non-catalog tables possibly could be vacuumed
         * if older than this xid.
         */
        def_vis_xid = def_vis_xid_data;

        /*
         * Check whether there's a replication slot requiring an older catalog
         * xmin.
         */
        def_vis_xid = TransactionIdOlder(replication_slot_catalog_xmin, def_vis_xid);

        def_vis_fxid = FullXidRelativeTo(latest_completed, def_vis_xid);
        def_vis_fxid_data = FullXidRelativeTo(latest_completed, def_vis_xid_data);

        /*
         * Check if we can increase upper bound. As a previous
         * GlobalVisUpdate() might have computed more aggressive values, don't
         * overwrite them if so.
         */
        GlobalVisSharedRels.definitely_needed =
            FullTransactionIdNewer(def_vis_fxid, GlobalVisSharedRels.definitely_needed);
        GlobalVisCatalogRels.definitely_needed =
            FullTransactionIdNewer(def_vis_fxid, GlobalVisCatalogRels.definitely_needed);
        GlobalVisDataRels.definitely_needed =
            FullTransactionIdNewer(def_vis_fxid_data, GlobalVisDataRels.definitely_needed);
        /* See temp_oldest_nonremovable computation in ComputeXidHorizons() */
        if TransactionIdIsNormal(myxid) {
            GlobalVisTempRels.definitely_needed = FullXidRelativeTo(latest_completed, myxid);
        } else {
            GlobalVisTempRels.definitely_needed = latest_completed;
            FullTransactionIdAdvance(&raw mut GlobalVisTempRels.definitely_needed);
        }

        /*
         * Check if we know that we can initialize or increase the lower
         * bound. Currently the only cheap way to do so is to use
         * TransamVariables->oldestXid as input.
         *
         * We should definitely be able to do better. We could e.g. put a
         * global lower bound value into TransamVariables.
         */
        GlobalVisSharedRels.maybe_needed =
            FullTransactionIdNewer(GlobalVisSharedRels.maybe_needed, oldestfxid);
        GlobalVisCatalogRels.maybe_needed =
            FullTransactionIdNewer(GlobalVisCatalogRels.maybe_needed, oldestfxid);
        GlobalVisDataRels.maybe_needed =
            FullTransactionIdNewer(GlobalVisDataRels.maybe_needed, oldestfxid);
        /* accurate value known */
        GlobalVisTempRels.maybe_needed = GlobalVisTempRels.definitely_needed;
    }

    RecentXmin = xmin;
    Assert!(TransactionIdPrecedesOrEquals(TransactionXmin, RecentXmin));

    (*snapshot).xmin = xmin;
    (*snapshot).xmax = xmax;
    (*snapshot).xcnt = count as uint32;
    (*snapshot).subxcnt = subcount as int32;
    (*snapshot).suboverflowed = suboverflowed;
    (*snapshot).snapXactCompletionCount = curXactCompletionCount;

    (*snapshot).curcid = GetCurrentCommandId(false);

    /*
     * This is a new snapshot, so set both refcounts are zero, and mark it as
     * not copied in persistent memory.
     */
    (*snapshot).active_count = 0;
    (*snapshot).regd_count = 0;
    (*snapshot).copied = false;

    snapshot
}

/*
 * ProcArrayInstallImportedXmin -- install imported xmin into MyProc->xmin
 *
 * This is called when installing a snapshot imported from another
 * transaction.  To ensure that OldestXmin doesn't go backwards, we must
 * check that the source transaction is still running, and we'd better do
 * that atomically with installing the new xmin.
 *
 * Returns true if successful, false if source xact is no longer running.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayInstallImportedXmin(
    xmin: TransactionId,
    sourcevxid: *mut VirtualTransactionId,
) -> bool {
    let mut result: bool = false;
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut index: c_int;

    Assert!(TransactionIdIsNormal(xmin));
    if sourcevxid.is_null() {
        return false;
    }

    /*
     * Take the lock in exclusive mode to ensure that installing xmin is
     * atomic with our check that the source transaction is still running.
     * (Using shared mode risks a concurrent VACUUM whose ComputeXidHorizons()
     * call fails to observe the xmin in either the source proc or our own.)
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    /*
     * Find the PGPROC entry of the source transaction. (This could use
     * GetPGProcByNumber(), unless it's a prepared xact.  But this isn't
     * performance critical.)
     */
    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
        /* the uint8 is converted to the C local's int */
        let statusFlags: c_int = *(*ProcGlobal).statusFlags.offset(index as isize) as c_int;
        let xid: TransactionId;

        /* Ignore procs running LAZY VACUUM */
        if (statusFlags & PROC_IN_VACUUM) != 0 {
            index += 1;
            continue;
        }

        /* We are only interested in the specific virtual transaction. */
        if (*proc).vxid.procNumber != (*sourcevxid).procNumber {
            index += 1;
            continue;
        }
        if (*proc).vxid.lxid != (*sourcevxid).localTransactionId {
            index += 1;
            continue;
        }

        /*
         * We check the transaction's database ID for paranoia's sake: if it's
         * in another DB then its xmin does not cover us.  Caller should have
         * detected this already, so we just treat any funny cases as
         * "transaction not found".
         */
        if (*proc).databaseId != MyDatabaseId {
            index += 1;
            continue;
        }

        /*
         * Likewise, let's just make real sure its xmin does cover us.
         */
        xid = UINT32_ACCESS_ONCE(&raw const (*proc).xmin);
        if !TransactionIdIsNormal(xid) || !TransactionIdPrecedesOrEquals(xid, xmin) {
            index += 1;
            continue;
        }

        /*
         * We're good.  Install the new xmin.  As in GetSnapshotData, set
         * TransactionXmin too.  (Note that because snapmgr.c called
         * GetSnapshotData first, we'll be overwriting a valid xmin here, so
         * we don't check that.)
         */
        /* MyProc->xmin = TransactionXmin = xmin; */
        TransactionXmin = xmin;
        (*MyProc).xmin = TransactionXmin;

        result = true;
        break;
    }

    LWLockRelease(ProcArrayLock());

    result
}

/*
 * ProcArrayInstallRestoredXmin -- install restored xmin into MyProc->xmin
 *
 * This is like ProcArrayInstallImportedXmin, but we have a pointer to the
 * PGPROC of the transaction from which we imported the snapshot, rather than
 * an XID.
 *
 * Note that this function also copies statusFlags from the source `proc` in
 * order to avoid the case where MyProc's xmin needs to be skipped for
 * computing xid horizon.
 *
 * Returns true if successful, false if source xact is no longer running.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayInstallRestoredXmin(
    xmin: TransactionId,
    proc: *mut PGPROC,
) -> bool {
    let mut result: bool = false;
    let xid: TransactionId;

    Assert!(TransactionIdIsNormal(xmin));
    Assert!(!proc.is_null());

    /*
     * Get an exclusive lock so that we can copy statusFlags from source proc.
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    /*
     * Be certain that the referenced PGPROC has an advertised xmin which is
     * no later than the one we're installing, so that the system-wide xmin
     * can't go backwards.  Also, make sure it's running in the same database,
     * so that the per-database xmin cannot go backwards.
     */
    xid = UINT32_ACCESS_ONCE(&raw const (*proc).xmin);
    if (*proc).databaseId == MyDatabaseId
        && TransactionIdIsNormal(xid)
        && TransactionIdPrecedesOrEquals(xid, xmin)
    {
        /*
         * Install xmin and propagate the statusFlags that affect how the
         * value is interpreted by vacuum.
         */
        /* MyProc->xmin = TransactionXmin = xmin; */
        TransactionXmin = xmin;
        (*MyProc).xmin = TransactionXmin;
        /* computed in int, converted back to the uint8 field */
        (*MyProc).statusFlags = (((*MyProc).statusFlags as c_int & !PROC_XMIN_FLAGS)
            | ((*proc).statusFlags as c_int & PROC_XMIN_FLAGS))
            as uint8;
        *(*ProcGlobal)
            .statusFlags
            .offset((*MyProc).pgxactoff as isize) = (*MyProc).statusFlags;

        result = true;
    }

    LWLockRelease(ProcArrayLock());

    result
}

/*
 * GetRunningTransactionData -- returns information about running transactions.
 *
 * Similar to GetSnapshotData but returns more information. We include
 * all PGPROCs with an assigned TransactionId, even VACUUM processes and
 * prepared transactions.
 *
 * We acquire XidGenLock and ProcArrayLock, but the caller is responsible for
 * releasing them. Acquiring XidGenLock ensures that no new XIDs enter the proc
 * array until the caller has WAL-logged this snapshot, and releases the
 * lock. Acquiring ProcArrayLock ensures that no transactions commit until the
 * lock is released.
 *
 * The returned data structure is statically allocated; caller should not
 * modify it, and must not assume it is valid past the next call.
 *
 * This is never executed during recovery so there is no need to look at
 * KnownAssignedXids.
 *
 * Dummy PGPROCs from prepared transaction are included, meaning that this
 * may return entries with duplicated TransactionId values coming from
 * transaction finishing to prepare.  Nothing is done about duplicated
 * entries here to not hold on ProcArrayLock more than necessary.
 *
 * We don't worry about updating other counters, we want to keep this as
 * simple as possible and leave GetSnapshotData() as the primary code for
 * that bookkeeping.
 *
 * Note that if any transaction has overflowed its cached subtransactions
 * then there is no real need include any subtransactions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRunningTransactionData() -> RunningTransactions {
    pg_func!(GetRunningTransactionData);
    /* result workspace */
    static mut CurrentRunningXactsData: RunningTransactionsData = unsafe { core::mem::zeroed() };

    let arrayP: *mut ProcArrayStruct = procArray;
    let other_xids: *mut TransactionId = (*ProcGlobal).xids;
    let CurrentRunningXacts: RunningTransactions = &raw mut CurrentRunningXactsData;
    let latestCompletedXid: TransactionId;
    let mut oldestRunningXid: TransactionId;
    let mut oldestDatabaseRunningXid: TransactionId;
    let xids: *mut TransactionId;
    let mut index: c_int;
    let mut count: c_int;
    let mut subcount: c_int;
    let mut suboverflowed: bool;

    Assert!(!RecoveryInProgress());

    /*
     * Allocating space for maxProcs xids is usually overkill; numProcs would
     * be sufficient.  But it seems better to do the malloc while not holding
     * the lock, so we can't look at numProcs.  Likewise, we allocate much
     * more subxip storage than is probably needed.
     *
     * Should only be allocated in bgwriter, since only ever executed during
     * checkpoints.
     */
    if (*CurrentRunningXacts).xids.is_null() {
        /*
         * First call
         */
        /* the int count is converted to size_t for the multiplication */
        (*CurrentRunningXacts).xids = malloc(
            (TOTAL_MAX_CACHED_SUBXIDS() as usize).wrapping_mul(size_of::<TransactionId>()) as _,
        ) as *mut TransactionId;
        if (*CurrentRunningXacts).xids.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
    }

    xids = (*CurrentRunningXacts).xids;

    /* count = subcount = 0; */
    subcount = 0;
    count = subcount;
    suboverflowed = false;

    /*
     * Ensure that no xids enter or leave the procarray while we obtain
     * snapshot.
     */
    LWLockAcquire(ProcArrayLock(), LW_SHARED);
    LWLockAcquire(XidGenLock(), LW_SHARED);

    latestCompletedXid = XidFromFullTransactionId((*TransamVariables).latestCompletedXid);
    /* oldestDatabaseRunningXid = oldestRunningXid = ...; */
    oldestRunningXid = XidFromFullTransactionId((*TransamVariables).nextXid);
    oldestDatabaseRunningXid = oldestRunningXid;

    /*
     * Spin over procArray collecting all xids
     */
    index = 0;
    while index < (*arrayP).numProcs {
        let xid: TransactionId;

        /* Fetch xid just once - see GetNewTransactionId */
        xid = UINT32_ACCESS_ONCE(other_xids.offset(index as isize));

        /*
         * We don't need to store transactions that don't have a TransactionId
         * yet because they will not show as running on a standby server.
         */
        if !TransactionIdIsValid(xid) {
            index += 1;
            continue;
        }

        /*
         * Be careful not to exclude any xids before calculating the values of
         * oldestRunningXid and suboverflowed, since these are used to clean
         * up transaction information held on standbys.
         */
        if TransactionIdPrecedes(xid, oldestRunningXid) {
            oldestRunningXid = xid;
        }

        /*
         * Also, update the oldest running xid within the current database. As
         * fetching pgprocno and PGPROC could cause cache misses, we do cheap
         * TransactionId comparison first.
         */
        if TransactionIdPrecedes(xid, oldestDatabaseRunningXid) {
            let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
            let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

            if (*proc).databaseId == MyDatabaseId {
                oldestDatabaseRunningXid = xid;
            }
        }

        if (*(*ProcGlobal).subxidStates.offset(index as isize)).overflowed {
            suboverflowed = true;
        }

        /*
         * If we wished to exclude xids this would be the right place for it.
         * Procs with the PROC_IN_VACUUM flag set don't usually assign xids,
         * but they do during truncation at the end when they get the lock and
         * truncate, so it is not much of a problem to include them if they
         * are seen and it is cleaner to include them.
         */

        *xids.offset(count as isize) = xid;
        count += 1;
        index += 1;
    }

    /*
     * Spin over procArray collecting all subxids, but only if there hasn't
     * been a suboverflow.
     */
    if !suboverflowed {
        let other_subxidstates: *mut XidCacheStatus = (*ProcGlobal).subxidStates;

        index = 0;
        while index < (*arrayP).numProcs {
            let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
            let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
            let nsubxids: c_int;

            /*
             * Save subtransaction XIDs. Other backends can't add or remove
             * entries while we're holding XidGenLock.
             */
            nsubxids = (*other_subxidstates.offset(index as isize)).count as c_int;
            if nsubxids > 0 {
                /* barrier not really required, as XidGenLock is held, but ... */
                pg_read_barrier(); /* pairs with GetNewTransactionId */

                /* the int count is converted to size_t for the multiplication */
                memcpy(
                    xids.offset(count as isize).cast(),
                    subxids_of(proc).cast(),
                    (nsubxids as usize).wrapping_mul(size_of::<TransactionId>()),
                );
                count += nsubxids;
                subcount += nsubxids;

                /*
                 * Top-level XID of a transaction is always less than any of
                 * its subxids, so we don't need to check if any of the
                 * subxids are smaller than oldestRunningXid
                 */
            }
            index += 1;
        }
    }

    /*
     * It's important *not* to include the limits set by slots here because
     * snapbuild.c uses oldestRunningXid to manage its xmin horizon. If those
     * were to be included here the initial value could never increase because
     * of a circular dependency where slots only increase their limits when
     * running xacts increases oldestRunningXid and running xacts only
     * increases if slots do.
     */

    (*CurrentRunningXacts).xcnt = count - subcount;
    (*CurrentRunningXacts).subxcnt = subcount;
    (*CurrentRunningXacts).subxid_status = if suboverflowed {
        SUBXIDS_IN_SUBTRANS
    } else {
        SUBXIDS_IN_ARRAY
    };
    (*CurrentRunningXacts).nextXid = XidFromFullTransactionId((*TransamVariables).nextXid);
    (*CurrentRunningXacts).oldestRunningXid = oldestRunningXid;
    (*CurrentRunningXacts).oldestDatabaseRunningXid = oldestDatabaseRunningXid;
    (*CurrentRunningXacts).latestCompletedXid = latestCompletedXid;

    Assert!(TransactionIdIsValid((*CurrentRunningXacts).nextXid));
    Assert!(TransactionIdIsValid(
        (*CurrentRunningXacts).oldestRunningXid
    ));
    Assert!(TransactionIdIsNormal(
        (*CurrentRunningXacts).latestCompletedXid
    ));

    /* We don't release the locks here, the caller is responsible for that */

    CurrentRunningXacts
}

/*
 * GetOldestActiveTransactionId()
 *
 * Similar to GetSnapshotData but returns just oldestActiveXid. We include
 * all PGPROCs with an assigned TransactionId, even VACUUM processes.
 *
 * If allDbs is true, we look at all databases, though there is no need to
 * include WALSender since this has no effect on hot standby conflicts. If
 * allDbs is false, skip processes attached to other databases.
 *
 * This is never executed during recovery so there is no need to look at
 * KnownAssignedXids.
 *
 * We don't worry about updating other counters, we want to keep this as
 * simple as possible and leave GetSnapshotData() as the primary code for
 * that bookkeeping.
 *
 * inCommitOnly indicates getting the oldestActiveXid among the transactions
 * in the commit critical section.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestActiveTransactionId(
    inCommitOnly: bool,
    allDbs: bool,
) -> TransactionId {
    let arrayP: *mut ProcArrayStruct = procArray;
    let other_xids: *mut TransactionId = (*ProcGlobal).xids;
    let mut oldestRunningXid: TransactionId;
    let mut index: c_int;

    Assert!(!RecoveryInProgress());

    /*
     * Read nextXid, as the upper bound of what's still active.
     *
     * Reading a TransactionId is atomic, but we must grab the lock to make
     * sure that all XIDs < nextXid are already present in the proc array (or
     * have already completed), when we spin over it.
     */
    LWLockAcquire(XidGenLock(), LW_SHARED);
    oldestRunningXid = XidFromFullTransactionId((*TransamVariables).nextXid);
    LWLockRelease(XidGenLock());

    /*
     * Spin over procArray collecting all xids and subxids.
     */
    LWLockAcquire(ProcArrayLock(), LW_SHARED);
    index = 0;
    while index < (*arrayP).numProcs {
        let xid: TransactionId;
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        /* Fetch xid just once - see GetNewTransactionId */
        xid = UINT32_ACCESS_ONCE(other_xids.offset(index as isize));

        if !TransactionIdIsNormal(xid) {
            index += 1;
            continue;
        }

        if inCommitOnly && ((*proc).delayChkptFlags & DELAY_CHKPT_IN_COMMIT) == 0 {
            index += 1;
            continue;
        }

        if !allDbs && (*proc).databaseId != MyDatabaseId {
            index += 1;
            continue;
        }

        if TransactionIdPrecedes(xid, oldestRunningXid) {
            oldestRunningXid = xid;
        }

        /*
         * Top-level XID of a transaction is always less than any of its
         * subxids, so we don't need to check if any of the subxids are
         * smaller than oldestRunningXid
         */
        index += 1;
    }
    LWLockRelease(ProcArrayLock());

    oldestRunningXid
}

/*
 * GetOldestSafeDecodingTransactionId -- lowest xid not affected by vacuum
 *
 * Returns the oldest xid that we can guarantee not to have been affected by
 * vacuum, i.e. no rows >= that xid have been vacuumed away unless the
 * transaction aborted. Note that the value can (and most of the time will) be
 * much more conservative than what really has been affected by vacuum, but we
 * currently don't have better data available.
 *
 * This is useful to initialize the cutoff xid after which a new changeset
 * extraction replication slot can start decoding changes.
 *
 * Must be called with ProcArrayLock held either shared or exclusively,
 * although most callers will want to use exclusive mode since it is expected
 * that the caller will immediately use the xid to peg the xmin horizon.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestSafeDecodingTransactionId(catalogOnly: bool) -> TransactionId {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut oldestSafeXid: TransactionId;
    let mut index: c_int;
    let recovery_in_progress: bool = RecoveryInProgress();

    Assert!(LWLockHeldByMe(ProcArrayLock()));

    /*
     * Acquire XidGenLock, so no transactions can acquire an xid while we're
     * running. If no transaction with xid were running concurrently a new xid
     * could influence the RecentXmin et al.
     *
     * We initialize the computation to nextXid since that's guaranteed to be
     * a safe, albeit pessimal, value.
     */
    LWLockAcquire(XidGenLock(), LW_SHARED);
    oldestSafeXid = XidFromFullTransactionId((*TransamVariables).nextXid);

    /*
     * If there's already a slot pegging the xmin horizon, we can start with
     * that value, it's guaranteed to be safe since it's computed by this
     * routine initially and has been enforced since.  We can always use the
     * slot's general xmin horizon, but the catalog horizon is only usable
     * when only catalog data is going to be looked at.
     */
    if TransactionIdIsValid((*procArray).replication_slot_xmin)
        && TransactionIdPrecedes((*procArray).replication_slot_xmin, oldestSafeXid)
    {
        oldestSafeXid = (*procArray).replication_slot_xmin;
    }

    if catalogOnly
        && TransactionIdIsValid((*procArray).replication_slot_catalog_xmin)
        && TransactionIdPrecedes((*procArray).replication_slot_catalog_xmin, oldestSafeXid)
    {
        oldestSafeXid = (*procArray).replication_slot_catalog_xmin;
    }

    /*
     * If we're not in recovery, we walk over the procarray and collect the
     * lowest xid. Since we're called with ProcArrayLock held and have
     * acquired XidGenLock, no entries can vanish concurrently, since
     * ProcGlobal->xids[i] is only set with XidGenLock held and only cleared
     * with ProcArrayLock held.
     *
     * In recovery we can't lower the safe value besides what we've computed
     * above, so we'll have to wait a bit longer there. We unfortunately can
     * *not* use KnownAssignedXidsGetOldestXmin() since the KnownAssignedXids
     * machinery can miss values and return an older value than is safe.
     */
    if !recovery_in_progress {
        let other_xids: *mut TransactionId = (*ProcGlobal).xids;

        /*
         * Spin over procArray collecting min(ProcGlobal->xids[i])
         */
        index = 0;
        while index < (*arrayP).numProcs {
            let xid: TransactionId;

            /* Fetch xid just once - see GetNewTransactionId */
            xid = UINT32_ACCESS_ONCE(other_xids.offset(index as isize));

            if !TransactionIdIsNormal(xid) {
                index += 1;
                continue;
            }

            if TransactionIdPrecedes(xid, oldestSafeXid) {
                oldestSafeXid = xid;
            }
            index += 1;
        }
    }

    LWLockRelease(XidGenLock());

    oldestSafeXid
}

/*
 * GetVirtualXIDsDelayingChkpt -- Get the VXIDs of transactions that are
 * delaying checkpoint because they have critical actions in progress.
 *
 * Constructs an array of VXIDs of transactions that are currently in commit
 * critical sections, as shown by having specified delayChkptFlags bits set
 * in their PGPROC.
 *
 * Returns a palloc'd array that should be freed by the caller.
 * *nvxids is the number of valid entries.
 *
 * Note that because backends set or clear delayChkptFlags without holding any
 * lock, the result is somewhat indeterminate, but we don't really care.  Even
 * in a multiprocessor with delayed writes to shared memory, it should be
 * certain that setting of delayChkptFlags will propagate to shared memory
 * when the backend takes a lock, so we cannot fail to see a virtual xact as
 * delayChkptFlags if it's already inserted its commit record.  Whether it
 * takes a little while for clearing of delayChkptFlags to propagate is
 * unimportant for correctness.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetVirtualXIDsDelayingChkpt(
    nvxids: *mut c_int,
    type_: c_int,
) -> *mut VirtualTransactionId {
    let vxids: *mut VirtualTransactionId;
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    Assert!(type_ != 0);

    /* allocate what's certainly enough result space */
    /* the int count is converted to Size by palloc_mul() */
    vxids = palloc_array::<VirtualTransactionId>((*arrayP).maxProcs as Size);

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        if ((*proc).delayChkptFlags & type_) != 0 {
            /* uninitialized in the C */
            let mut vxid: VirtualTransactionId = core::mem::zeroed();

            GET_VXID_FROM_PGPROC(&raw mut vxid, proc);
            if VirtualTransactionIdIsValid(vxid) {
                *vxids.offset(count as isize) = vxid;
                count += 1;
            }
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    *nvxids = count;
    vxids
}

/*
 * HaveVirtualXIDsDelayingChkpt -- Are any of the specified VXIDs delaying?
 *
 * This is used with the results of GetVirtualXIDsDelayingChkpt to see if any
 * of the specified VXIDs are still in critical sections of code.
 *
 * Note: this is O(N^2) in the number of vxacts that are/were delaying, but
 * those numbers should be small enough for it not to be a problem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HaveVirtualXIDsDelayingChkpt(
    vxids: *mut VirtualTransactionId,
    nvxids: c_int,
    type_: c_int,
) -> bool {
    let mut result: bool = false;
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut index: c_int;

    Assert!(type_ != 0);

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
        /* uninitialized in the C */
        let mut vxid: VirtualTransactionId = core::mem::zeroed();

        GET_VXID_FROM_PGPROC(&raw mut vxid, proc);

        if ((*proc).delayChkptFlags & type_) != 0 && VirtualTransactionIdIsValid(vxid) {
            let mut i: c_int;

            i = 0;
            while i < nvxids {
                if VirtualTransactionIdEquals(vxid, *vxids.offset(i as isize)) {
                    result = true;
                    break;
                }
                i += 1;
            }
            if result {
                break;
            }
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    result
}

/*
 * ProcNumberGetProc -- get a backend's PGPROC given its proc number
 *
 * The result may be out of date arbitrarily quickly, so the caller
 * must be careful about how this information is used.  NULL is
 * returned if the backend is not active.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcNumberGetProc(procNumber: ProcNumber) -> *mut PGPROC {
    let result: *mut PGPROC;

    /* the int is converted to uint32 for the comparison with allProcCount */
    if procNumber < 0 || procNumber as uint32 >= (*ProcGlobal).allProcCount {
        return null_mut();
    }
    result = GetPGProcByNumber(procNumber);

    if (*result).pid == 0 {
        return null_mut();
    }

    result
}

/*
 * ProcNumberGetTransactionIds -- get a backend's transaction status
 *
 * Get the xid, xmin, nsubxid and overflow status of the backend.  The
 * result may be out of date arbitrarily quickly, so the caller must be
 * careful about how this information is used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcNumberGetTransactionIds(
    procNumber: ProcNumber,
    xid: *mut TransactionId,
    xmin: *mut TransactionId,
    nsubxid: *mut c_int,
    overflowed: *mut bool,
) {
    let proc: *mut PGPROC;

    *xid = InvalidTransactionId;
    *xmin = InvalidTransactionId;
    *nsubxid = 0;
    *overflowed = false;

    /* the int is converted to uint32 for the comparison with allProcCount */
    if procNumber < 0 || procNumber as uint32 >= (*ProcGlobal).allProcCount {
        return;
    }
    proc = GetPGProcByNumber(procNumber);

    /* Need to lock out additions/removals of backends */
    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    if (*proc).pid != 0 {
        *xid = (*proc).xid;
        *xmin = (*proc).xmin;
        *nsubxid = (*proc).subxidStatus.count as c_int;
        *overflowed = (*proc).subxidStatus.overflowed;
    }

    LWLockRelease(ProcArrayLock());
}

/*
 * BackendPidGetProc -- get a backend's PGPROC given its PID
 *
 * Returns NULL if not found.  Note that it is up to the caller to be
 * sure that the question remains meaningful for long enough for the
 * answer to be used ...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackendPidGetProc(pid: c_int) -> *mut PGPROC {
    let result: *mut PGPROC;

    if pid == 0 {
        /* never match dummy PGPROCs */
        return null_mut();
    }

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    result = BackendPidGetProcWithLock(pid);

    LWLockRelease(ProcArrayLock());

    result
}

/*
 * BackendPidGetProcWithLock -- get a backend's PGPROC given its PID
 *
 * Same as above, except caller must be holding ProcArrayLock.  The found
 * entry, if any, can be assumed to be valid as long as the lock remains held.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackendPidGetProcWithLock(pid: c_int) -> *mut PGPROC {
    let mut result: *mut PGPROC = null_mut();
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut index: c_int;

    if pid == 0 {
        /* never match dummy PGPROCs */
        return null_mut();
    }

    index = 0;
    while index < (*arrayP).numProcs {
        let proc: *mut PGPROC =
            allProcs.offset(*pgprocnos_of(arrayP).offset(index as isize) as isize);

        if (*proc).pid == pid {
            result = proc;
            break;
        }
        index += 1;
    }

    result
}

/*
 * BackendXidGetPid -- get a backend's pid given its XID
 *
 * Returns 0 if not found or it's a prepared transaction.  Note that
 * it is up to the caller to be sure that the question remains
 * meaningful for long enough for the answer to be used ...
 *
 * Only main transaction Ids are considered.  This function is mainly
 * useful for determining what backend owns a lock.
 *
 * Beware that not every xact has an XID assigned.  However, as long as you
 * only call this using an XID found on disk, you're safe.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackendXidGetPid(xid: TransactionId) -> c_int {
    let mut result: c_int = 0;
    let arrayP: *mut ProcArrayStruct = procArray;
    let other_xids: *mut TransactionId = (*ProcGlobal).xids;
    let mut index: c_int;

    if xid == InvalidTransactionId {
        /* never match invalid xid */
        return 0;
    }

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        if *other_xids.offset(index as isize) == xid {
            let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
            let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

            result = (*proc).pid;
            break;
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    result
}

/*
 * IsBackendPid -- is a given pid a running backend
 *
 * This is not called by the backend, but is called by external modules.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsBackendPid(pid: c_int) -> bool {
    !BackendPidGetProc(pid).is_null()
}

/*
 * GetCurrentVirtualXIDs -- returns an array of currently active VXIDs.
 *
 * The array is palloc'd. The number of valid entries is returned into *nvxids.
 *
 * The arguments allow filtering the set of VXIDs returned.  Our own process
 * is always skipped.  In addition:
 *	If limitXmin is not InvalidTransactionId, skip processes with
 *		xmin > limitXmin.
 *	If excludeXmin0 is true, skip processes with xmin = 0.
 *	If allDbs is false, skip processes attached to other databases.
 *	If excludeVacuum isn't zero, skip processes for which
 *		(statusFlags & excludeVacuum) is not zero.
 *
 * Note: the purpose of the limitXmin and excludeXmin0 parameters is to
 * allow skipping backends whose oldest live snapshot is no older than
 * some snapshot we have.  Since we examine the procarray with only shared
 * lock, there are race conditions: a backend could set its xmin just after
 * we look.  Indeed, on multiprocessors with weak memory ordering, the
 * other backend could have set its xmin *before* we look.  We know however
 * that such a backend must have held shared ProcArrayLock overlapping our
 * own hold of ProcArrayLock, else we would see its xmin update.  Therefore,
 * any snapshot the other backend is taking concurrently with our scan cannot
 * consider any transactions as still running that we think are committed
 * (since backends must hold ProcArrayLock exclusive to commit).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentVirtualXIDs(
    limitXmin: TransactionId,
    excludeXmin0: bool,
    allDbs: bool,
    excludeVacuum: c_int,
    nvxids: *mut c_int,
) -> *mut VirtualTransactionId {
    let vxids: *mut VirtualTransactionId;
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    /* allocate what's certainly enough result space */
    /* the int count is converted to Size by palloc_mul() */
    vxids = palloc_array::<VirtualTransactionId>((*arrayP).maxProcs as Size);

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
        let statusFlags: uint8 = *(*ProcGlobal).statusFlags.offset(index as isize);

        if proc == MyProc {
            index += 1;
            continue;
        }

        /* the uint8 is promoted to int */
        if (excludeVacuum & statusFlags as c_int) != 0 {
            index += 1;
            continue;
        }

        if allDbs || (*proc).databaseId == MyDatabaseId {
            /* Fetch xmin just once - might change on us */
            let pxmin: TransactionId = UINT32_ACCESS_ONCE(&raw const (*proc).xmin);

            if excludeXmin0 && !TransactionIdIsValid(pxmin) {
                index += 1;
                continue;
            }

            /*
             * InvalidTransactionId precedes all other XIDs, so a proc that
             * hasn't set xmin yet will not be rejected by this test.
             */
            if !TransactionIdIsValid(limitXmin) || TransactionIdPrecedesOrEquals(pxmin, limitXmin) {
                /* uninitialized in the C */
                let mut vxid: VirtualTransactionId = core::mem::zeroed();

                GET_VXID_FROM_PGPROC(&raw mut vxid, proc);
                if VirtualTransactionIdIsValid(vxid) {
                    *vxids.offset(count as isize) = vxid;
                    count += 1;
                }
            }
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    *nvxids = count;
    vxids
}

/*
 * GetConflictingVirtualXIDs -- returns an array of currently active VXIDs.
 *
 * Usage is limited to conflict resolution during recovery on standby servers.
 * limitXmin is supplied as either a cutoff with snapshotConflictHorizon
 * semantics, or InvalidTransactionId in cases where caller cannot accurately
 * determine a safe snapshotConflictHorizon value.
 *
 * If limitXmin is InvalidTransactionId then we want to kill everybody,
 * so we're not worried if they have a snapshot or not, nor does it really
 * matter what type of lock we hold.  Caller must avoid calling here with
 * snapshotConflictHorizon style cutoffs that were set to InvalidTransactionId
 * during original execution, since that actually indicates that there is
 * definitely no need for a recovery conflict (the snapshotConflictHorizon
 * convention for InvalidTransactionId values is the opposite of our own!).
 *
 * All callers that are checking xmins always now supply a valid and useful
 * value for limitXmin. The limitXmin is always lower than the lowest
 * numbered KnownAssignedXid that is not already a FATAL error. This is
 * because we only care about cleanup records that are cleaning up tuple
 * versions from committed transactions. In that case they will only occur
 * at the point where the record is less than the lowest running xid. That
 * allows us to say that if any backend takes a snapshot concurrently with
 * us then the conflict assessment made here would never include the snapshot
 * that is being derived. So we take LW_SHARED on the ProcArray and allow
 * concurrent snapshots when limitXmin is valid. We might think about adding
 *	 Assert(limitXmin < lowest(KnownAssignedXids))
 * but that would not be true in the case of FATAL errors lagging in array,
 * but we already know those are bogus anyway, so we skip that test.
 *
 * If dbOid is valid we skip backends attached to other databases.
 *
 * Be careful to *not* pfree the result from this function. We reuse
 * this array sufficiently often that we use malloc for the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetConflictingVirtualXIDs(
    limitXmin: TransactionId,
    dbOid: Oid,
) -> *mut VirtualTransactionId {
    pg_func!(GetConflictingVirtualXIDs);
    static mut vxids: *mut VirtualTransactionId = null_mut();
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    /*
     * If first time through, get workspace to remember main XIDs in. We
     * malloc it permanently to avoid repeated palloc/pfree overhead. Allow
     * result space, remembering room for a terminator.
     */
    if vxids.is_null() {
        /* the int count is converted to size_t for the multiplication */
        vxids = malloc(
            size_of::<VirtualTransactionId>().wrapping_mul(((*arrayP).maxProcs + 1) as usize) as _,
        ) as *mut VirtualTransactionId;
        if vxids.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }
    }

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        /* Exclude prepared transactions */
        if (*proc).pid == 0 {
            index += 1;
            continue;
        }

        if !OidIsValid(dbOid) || (*proc).databaseId == dbOid {
            /* Fetch xmin just once - can't change on us, but good coding */
            let pxmin: TransactionId = UINT32_ACCESS_ONCE(&raw const (*proc).xmin);

            /*
             * We ignore an invalid pxmin because this means that backend has
             * no snapshot currently. We hold a Share lock to avoid contention
             * with users taking snapshots.  That is not a problem because the
             * current xmin is always at least one higher than the latest
             * removed xid, so any new snapshot would never conflict with the
             * test here.
             */
            if !TransactionIdIsValid(limitXmin)
                || (TransactionIdIsValid(pxmin) && !TransactionIdFollows(pxmin, limitXmin))
            {
                /* uninitialized in the C */
                let mut vxid: VirtualTransactionId = core::mem::zeroed();

                GET_VXID_FROM_PGPROC(&raw mut vxid, proc);
                if VirtualTransactionIdIsValid(vxid) {
                    *vxids.offset(count as isize) = vxid;
                    count += 1;
                }
            }
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    /* add the terminator */
    (*vxids.offset(count as isize)).procNumber = INVALID_PROC_NUMBER;
    (*vxids.offset(count as isize)).localTransactionId =
        InvalidLocalTransactionId as LocalTransactionId;

    vxids
}

/*
 * SignalRecoveryConflict -- signal that a process is blocking recovery
 *
 * The 'pid' is redundant with 'proc', but it acts as a cross-check to
 * detect process had exited and the PGPROC entry was reused for a different
 * process.
 *
 * Returns true if the process was signaled, or false if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SignalRecoveryConflict(
    proc: *mut PGPROC,
    pid: pid_t,
    reason: RecoveryConflictReason,
) -> bool {
    let mut found: bool = false;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    /*
     * Kill the pid if it's still here. If not, that's what we wanted so
     * ignore any errors.
     */
    if (*proc).pid == pid {
        /* (1 << reason) is an int, converted to the uint32 parameter */
        let _ = pg_atomic_fetch_or_u32(
            &raw mut (*proc).pendingRecoveryConflicts,
            (1 << reason) as uint32,
        );

        /* wake up the process */
        /* the ptrdiff_t is converted to the ProcNumber parameter */
        let _ = SendProcSignal(
            pid,
            PROCSIG_RECOVERY_CONFLICT,
            GetNumberFromPGProc(proc) as ProcNumber,
        );
        found = true;
    }

    LWLockRelease(ProcArrayLock());

    found
}

/*
 * SignalRecoveryConflictWithVirtualXID -- signal that a VXID is blocking recovery
 *
 * Like SignalRecoveryConflict, but the target is identified by VXID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SignalRecoveryConflictWithVirtualXID(
    vxid: VirtualTransactionId,
    reason: RecoveryConflictReason,
) -> bool {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut index: c_int;
    let mut pid: pid_t = 0;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
        /* uninitialized in the C */
        let mut procvxid: VirtualTransactionId = core::mem::zeroed();

        GET_VXID_FROM_PGPROC(&raw mut procvxid, proc);

        if procvxid.procNumber == vxid.procNumber
            && procvxid.localTransactionId == vxid.localTransactionId
        {
            pid = (*proc).pid;
            if pid != 0 {
                /* (1 << reason) is an int, converted to the uint32 parameter */
                let _ = pg_atomic_fetch_or_u32(
                    &raw mut (*proc).pendingRecoveryConflicts,
                    (1 << reason) as uint32,
                );

                /*
                 * Kill the pid if it's still here. If not, that's what we
                 * wanted so ignore any errors.
                 */
                let _ = SendProcSignal(pid, PROCSIG_RECOVERY_CONFLICT, vxid.procNumber);
            }
            break;
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    pid != 0
}

/*
 * SignalRecoveryConflictWithDatabase -- signal backends using specified database
 *
 * Like SignalRecoveryConflict, but signals all backends using the database.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SignalRecoveryConflictWithDatabase(
    databaseid: Oid,
    reason: RecoveryConflictReason,
) {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut index: c_int;

    /* tell all backends to die */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        if databaseid == InvalidOid || (*proc).databaseId == databaseid {
            /* uninitialized in the C */
            let mut procvxid: VirtualTransactionId = core::mem::zeroed();
            let pid: pid_t;

            GET_VXID_FROM_PGPROC(&raw mut procvxid, proc);

            pid = (*proc).pid;
            if pid != 0 {
                /* (1 << reason) is an int, converted to the uint32 parameter */
                let _ = pg_atomic_fetch_or_u32(
                    &raw mut (*proc).pendingRecoveryConflicts,
                    (1 << reason) as uint32,
                );

                /*
                 * Kill the pid if it's still here. If not, that's what we
                 * wanted so ignore any errors.
                 */
                let _ = SendProcSignal(pid, PROCSIG_RECOVERY_CONFLICT, procvxid.procNumber);
            }
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());
}

/*
 * MinimumActiveBackends --- count backends (other than myself) that are
 *		in active transactions.  Return true if the count exceeds the
 *		minimum threshold passed.  This is used as a heuristic to decide if
 *		a pre-XLOG-flush delay is worthwhile during commit.
 *
 * Do not count backends that are blocked waiting for locks, since they are
 * not going to get to run until someone else commits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MinimumActiveBackends(min: c_int) -> bool {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    /* Quick short-circuit if no minimum is specified */
    if min == 0 {
        return true;
    }

    /*
     * Note: for speed, we don't acquire ProcArrayLock.  This is a little bit
     * bogus, but since we are only testing fields for zero or nonzero, it
     * should be OK.  The result is only used for heuristic purposes anyway...
     */
    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        /*
         * Since we're not holding a lock, need to be prepared to deal with
         * garbage, as someone could have incremented numProcs but not yet
         * filled the structure.
         *
         * If someone just decremented numProcs, 'proc' could also point to a
         * PGPROC entry that's no longer in the array. It still points to a
         * PGPROC struct, though, because freed PGPROC entries just go to the
         * free list and are recycled. Its contents are nonsense in that case,
         * but that's acceptable for this function.
         */
        if pgprocno == -1 {
            index += 1;
            continue; /* do not count deleted entries */
        }
        if proc == MyProc {
            index += 1;
            continue; /* do not count myself */
        }
        if (*proc).xid == InvalidTransactionId {
            index += 1;
            continue; /* do not count if no XID assigned */
        }
        if (*proc).pid == 0 {
            index += 1;
            continue; /* do not count prepared xacts */
        }
        if !(*proc).waitLock.is_null() {
            index += 1;
            continue; /* do not count if blocked on a lock */
        }
        count += 1;
        if count >= min {
            break;
        }
        index += 1;
    }

    count >= min
}

/*
 * CountDBBackends --- count backends that are using specified database
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CountDBBackends(databaseid: Oid) -> c_int {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        if (*proc).pid == 0 {
            index += 1;
            continue; /* do not count prepared xacts */
        }
        if !OidIsValid(databaseid) || (*proc).databaseId == databaseid {
            count += 1;
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    count
}

/*
 * CountDBConnections --- counts database backends (only regular backends)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CountDBConnections(databaseid: Oid) -> c_int {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        if (*proc).pid == 0 {
            index += 1;
            continue; /* do not count prepared xacts */
        }
        if (*proc).backendType != B_BACKEND {
            index += 1;
            continue; /* count only regular backend processes */
        }
        if !OidIsValid(databaseid) || (*proc).databaseId == databaseid {
            count += 1;
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    count
}

/*
 * CountUserBackends --- count backends that are used by specified user
 * (only regular backends, not any type of background worker)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CountUserBackends(roleid: Oid) -> c_int {
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let mut index: c_int;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    index = 0;
    while index < (*arrayP).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        if (*proc).pid == 0 {
            index += 1;
            continue; /* do not count prepared xacts */
        }
        if (*proc).backendType != B_BACKEND {
            index += 1;
            continue; /* count only regular backend processes */
        }
        if (*proc).roleId == roleid {
            count += 1;
        }
        index += 1;
    }

    LWLockRelease(ProcArrayLock());

    count
}

/*
 * CountOtherDBBackends -- check for other backends running in the given DB
 *
 * If there are other backends in the DB, we will wait a maximum of 5 seconds
 * for them to exit (or 0.3s for testing purposes).  Autovacuum backends are
 * encouraged to exit early by sending them SIGTERM, but normal user backends
 * are just waited for.  If background workers connected to this database are
 * marked as interruptible, they are terminated.
 *
 * The current backend is always ignored; it is caller's responsibility to
 * check whether the current backend uses the given DB, if it's important.
 *
 * Returns true if there are (still) other backends in the DB, false if not.
 * Also, *nbackends and *nprepared are set to the number of other backends
 * and prepared transactions in the DB, respectively.
 *
 * This function is used to interlock DROP DATABASE and related commands
 * against there being any active backends in the target DB --- dropping the
 * DB while active backends remain would be a Bad Thing.  Note that we cannot
 * detect here the possibility of a newly-started backend that is trying to
 * connect to the doomed database, so additional interlocking is needed during
 * backend startup.  The caller should normally hold an exclusive lock on the
 * target DB before calling this, which is one reason we mustn't wait
 * indefinitely.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CountOtherDBBackends(
    databaseId: Oid,
    nbackends: *mut c_int,
    nprepared: *mut c_int,
) -> bool {
    let arrayP: *mut ProcArrayStruct = procArray;

    /* #define MAXAUTOVACPIDS	10		/* max autovacs to SIGTERM per iteration */ */
    const MAXAUTOVACPIDS: c_int = 10;
    /* uninitialized in the C */
    let mut autovac_pids: [c_int; MAXAUTOVACPIDS as usize] = [0; MAXAUTOVACPIDS as usize];

    /*
     * Retry up to 50 times with 100ms between attempts (max 5s total). Can be
     * reduced to 3 attempts (max 0.3s total) to speed up tests.
     */
    #[cfg_attr(not(USE_INJECTION_POINTS), allow(unused_mut))]
    let mut ntries: c_int = 50;

    /* #ifdef USE_INJECTION_POINTS */
    #[cfg(USE_INJECTION_POINTS)]
    {
        if IS_INJECTION_POINT_ATTACHED(c"procarray-reduce-count".as_ptr()) {
            ntries = 3;
        }
    }
    /* #endif */

    let mut tries: c_int = 0;
    while tries < ntries {
        let mut nautovacs: c_int = 0;
        let mut found: bool = false;
        let mut index: c_int;

        CHECK_FOR_INTERRUPTS();

        /* *nbackends = *nprepared = 0; */
        *nprepared = 0;
        *nbackends = 0;

        LWLockAcquire(ProcArrayLock(), LW_SHARED);

        index = 0;
        while index < (*arrayP).numProcs {
            let pgprocno: c_int = *pgprocnos_of(arrayP).offset(index as isize);
            let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);
            let statusFlags: uint8 = *(*ProcGlobal).statusFlags.offset(index as isize);

            if (*proc).databaseId != databaseId {
                index += 1;
                continue;
            }
            if proc == MyProc {
                index += 1;
                continue;
            }

            found = true;

            if (*proc).pid == 0 {
                *nprepared += 1;
            } else {
                *nbackends += 1;
                /* the uint8 is promoted to int */
                if (statusFlags as c_int & PROC_IS_AUTOVACUUM) != 0 && nautovacs < MAXAUTOVACPIDS {
                    *autovac_pids.as_mut_ptr().offset(nautovacs as isize) = (*proc).pid;
                    nautovacs += 1;
                }
            }
            index += 1;
        }

        LWLockRelease(ProcArrayLock());

        if !found {
            return false; /* no conflicting backends, so done */
        }

        /*
         * Send SIGTERM to any conflicting autovacuums before sleeping. We
         * postpone this step until after the loop because we don't want to
         * hold ProcArrayLock while issuing kill(). We have no idea what might
         * block kill() inside the kernel...
         */
        index = 0;
        while index < nautovacs {
            let _ = kill(*autovac_pids.as_ptr().offset(index as isize), SIGTERM); /* ignore any error */
            index += 1;
        }

        /*
         * Terminate all background workers for this database, if they have
         * requested it (BGWORKER_INTERRUPTIBLE).
         */
        TerminateBackgroundWorkersForDatabase(databaseId);

        /* sleep, then try again */
        pg_usleep(100 * 1000 as c_long); /* 100ms */
        tries += 1;
    }

    true /* timed out, still conflicts */
}

/*
 * Terminate existing connections to the specified database. This routine
 * is used by the DROP DATABASE command when user has asked to forcefully
 * drop the database.
 *
 * The current backend is always ignored; it is caller's responsibility to
 * check whether the current backend uses the given DB, if it's important.
 *
 * If the target database has a prepared transaction or permissions checks
 * fail for a connection, this fails without terminating anything.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TerminateOtherDBBackends(databaseId: Oid) {
    pg_func!(TerminateOtherDBBackends);
    let arrayP: *mut ProcArrayStruct = procArray;
    let mut pids: *mut List = NIL;
    let mut nprepared: c_int = 0;
    let mut i: c_int;

    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    i = 0;
    while i < (*procArray).numProcs {
        let pgprocno: c_int = *pgprocnos_of(arrayP).offset(i as isize);
        let proc: *mut PGPROC = allProcs.offset(pgprocno as isize);

        if (*proc).databaseId != databaseId {
            i += 1;
            continue;
        }
        if proc == MyProc {
            i += 1;
            continue;
        }

        if (*proc).pid != 0 {
            pids = lappend_int(pids, (*proc).pid);
        } else {
            nprepared += 1;
        }
        i += 1;
    }

    LWLockRelease(ProcArrayLock());

    if nprepared > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!(
                "database \"%s\" is being used by prepared transactions",
                get_database_name(databaseId)
            ),
            errdetail_plural!(
                "There is %d prepared transaction using the database.",
                "There are %d prepared transactions using the database.",
                nprepared as c_ulong,
                nprepared
            )
        );
    }

    if !pids.is_null() {
        let mut lc: *mut ListCell;

        /*
         * Permissions checks relax the pg_terminate_backend checks in two
         * ways, both by omitting the !OidIsValid(proc->roleId) check:
         *
         * - Accept terminating autovacuum workers and the parallel workers
         * launched by them, since DROP DATABASE without FORCE terminates
         * them.
         *
         * - Accept terminating bgworkers.  For bgworker authors, it's
         * convenient to be able to recommend FORCE if a worker is blocking
         * DROP DATABASE unexpectedly.
         *
         * Unlike pg_terminate_backend, we don't raise some warnings - like
         * "PID %d is not a PostgreSQL server process", because for us already
         * finished session is not a problem.
         */
        foreach!(lc, pids, {
            let pid: c_int = *lfirst_int(lc);
            let proc: *mut PGPROC = BackendPidGetProc(pid);

            if !proc.is_null() {
                let leader: *mut PGPROC = (*proc).lockGroupLeader;
                let mut roleId: Oid = (*proc).roleId;

                /*
                 * An autovacuum worker and a bgworker with no user name
                 * advertise no role in PGPROC and run as the bootstrap
                 * superuser (see InitializeSessionUserIdStandalone()
                 * callsites in postinit.c). The parallel workers they launch
                 * inherit the same superuser and advertise it in their
                 * PGPROC. Accept such parallel workers for terminating as
                 * well.
                 */
                if !leader.is_null() && leader != proc && !OidIsValid((*leader).roleId) {
                    roleId = (*leader).roleId;
                }

                if superuser_arg(roleId) && !superuser() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied to terminate process"),
                        errdetail!(
                            "Only roles with the %s attribute may terminate processes of roles with the %s attribute.",
                            c"SUPERUSER".as_ptr(),
                            c"SUPERUSER".as_ptr()
                        )
                    );
                }

                if !has_privs_of_role(GetUserId(), roleId)
                    && !has_privs_of_role(GetUserId(), ROLE_PG_SIGNAL_BACKEND as Oid)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("permission denied to terminate process"),
                        errdetail!(
                            "Only roles with privileges of the role whose process is being terminated or with privileges of the \"%s\" role may terminate this process.",
                            c"pg_signal_backend".as_ptr()
                        )
                    );
                }
            }
        });

        /*
         * There's a race condition here: once we release the ProcArrayLock,
         * it's possible for the session to exit before we issue kill.  That
         * race condition possibility seems too unlikely to worry about.  See
         * pg_signal_backend.
         */
        foreach!(lc, pids, {
            let pid: c_int = *lfirst_int(lc);
            let proc: *mut PGPROC = BackendPidGetProc(pid);

            if !proc.is_null() {
                /*
                 * If we have setsid(), signal the backend's whole process
                 * group
                 */
                /* #ifdef HAVE_SETSID */
                #[cfg(HAVE_SETSID)]
                {
                    /* -pid of a backend's positive pid */
                    let _ = kill(pid.wrapping_neg(), SIGTERM);
                }
                /* #else */
                #[cfg(not(HAVE_SETSID))]
                {
                    let _ = kill(pid, SIGTERM);
                }
                /* #endif */
            }
        });
    }
}

/*
 * ProcArraySetReplicationSlotXmin
 *
 * Install limits to future computations of the xmin horizon to prevent vacuum
 * and HOT pruning from removing affected rows still needed by clients with
 * replication slots.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArraySetReplicationSlotXmin(
    xmin: TransactionId,
    catalog_xmin: TransactionId,
    already_locked: bool,
) {
    pg_func!(ProcArraySetReplicationSlotXmin);
    Assert!(!already_locked || LWLockHeldByMe(ProcArrayLock()));

    if !already_locked {
        LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    }

    (*procArray).replication_slot_xmin = xmin;
    (*procArray).replication_slot_catalog_xmin = catalog_xmin;

    if !already_locked {
        LWLockRelease(ProcArrayLock());
    }

    elog!(
        DEBUG1,
        "xmin required by slots: data %u, catalog %u",
        xmin,
        catalog_xmin
    );
}

/*
 * ProcArrayGetReplicationSlotXmin
 *
 * Return the current slot xmin limits. That's useful to be able to remove
 * data that's older than those limits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcArrayGetReplicationSlotXmin(
    xmin: *mut TransactionId,
    catalog_xmin: *mut TransactionId,
) {
    LWLockAcquire(ProcArrayLock(), LW_SHARED);

    if !xmin.is_null() {
        *xmin = (*procArray).replication_slot_xmin;
    }

    if !catalog_xmin.is_null() {
        *catalog_xmin = (*procArray).replication_slot_catalog_xmin;
    }

    LWLockRelease(ProcArrayLock());
}

/*
 * XidCacheRemoveRunningXids
 *
 * Remove a bunch of TransactionIds from the list of known-running
 * subtransactions for my backend.  Both the specified xid and those in
 * the xids[] array (of length nxids) are removed from the subxids cache.
 * latestXid must be the latest XID among the group.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XidCacheRemoveRunningXids(
    xid: TransactionId,
    nxids: c_int,
    xids: *const TransactionId,
    latestXid: TransactionId,
) {
    pg_func!(XidCacheRemoveRunningXids);
    let mut i: c_int;
    let mut j: c_int;
    let mysubxidstat: *mut XidCacheStatus;

    Assert!(TransactionIdIsValid(xid));

    /*
     * We must hold ProcArrayLock exclusively in order to remove transactions
     * from the PGPROC array.  (See src/backend/access/transam/README.)  It's
     * possible this could be relaxed since we know this routine is only used
     * to abort subtransactions, but pending closer analysis we'd best be
     * conservative.
     *
     * Note that we do not have to be careful about memory ordering of our own
     * reads wrt. GetNewTransactionId() here - only this process can modify
     * relevant fields of MyProc/ProcGlobal->xids[].  But we do have to be
     * careful about our own writes being well ordered.
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    mysubxidstat = (*ProcGlobal)
        .subxidStates
        .offset((*MyProc).pgxactoff as isize);

    /*
     * Under normal circumstances xid and xids[] will be in increasing order,
     * as will be the entries in subxids.  Scan backwards to avoid O(N^2)
     * behavior when removing a lot of xids.
     */
    i = nxids - 1;
    while i >= 0 {
        let anxid: TransactionId = *xids.offset(i as isize);

        /* the uint8 count is promoted to int */
        j = (*MyProc).subxidStatus.count as c_int - 1;
        while j >= 0 {
            if TransactionIdEquals(*subxids_of(MyProc).offset(j as isize), anxid) {
                *subxids_of(MyProc).offset(j as isize) = *subxids_of(MyProc)
                    .offset(((*MyProc).subxidStatus.count as c_int - 1) as isize);
                pg_write_barrier();
                /* uint8 decrements; count > 0 here, as j < count */
                (*mysubxidstat).count = (*mysubxidstat).count.wrapping_sub(1);
                (*MyProc).subxidStatus.count = (*MyProc).subxidStatus.count.wrapping_sub(1);
                break;
            }
            j -= 1;
        }

        /*
         * Ordinarily we should have found it, unless the cache has
         * overflowed. However it's also possible for this routine to be
         * invoked multiple times for the same subtransaction, in case of an
         * error during AbortSubTransaction.  So instead of Assert, emit a
         * debug warning.
         */
        if j < 0 && !(*MyProc).subxidStatus.overflowed {
            elog!(WARNING, "did not find subXID %u in MyProc", anxid);
        }
        i -= 1;
    }

    j = (*MyProc).subxidStatus.count as c_int - 1;
    while j >= 0 {
        if TransactionIdEquals(*subxids_of(MyProc).offset(j as isize), xid) {
            *subxids_of(MyProc).offset(j as isize) =
                *subxids_of(MyProc).offset(((*MyProc).subxidStatus.count as c_int - 1) as isize);
            pg_write_barrier();
            /* uint8 decrements; count > 0 here, as j < count */
            (*mysubxidstat).count = (*mysubxidstat).count.wrapping_sub(1);
            (*MyProc).subxidStatus.count = (*MyProc).subxidStatus.count.wrapping_sub(1);
            break;
        }
        j -= 1;
    }
    /* Ordinarily we should have found it, unless the cache has overflowed */
    if j < 0 && !(*MyProc).subxidStatus.overflowed {
        elog!(WARNING, "did not find subXID %u in MyProc", xid);
    }

    /* Also advance global latestCompletedXid while holding the lock */
    MaintainLatestCompletedXid(latestXid);

    /* ... and xactCompletionCount */
    (*TransamVariables).xactCompletionCount =
        (*TransamVariables).xactCompletionCount.wrapping_add(1);

    LWLockRelease(ProcArrayLock());
}

/* #ifdef XIDCACHE_DEBUG */

/*
 * Print stats about effectiveness of XID cache
 */
#[cfg(XIDCACHE_DEBUG)]
unsafe fn DisplayXidCache() {
    use pg_sys::libc::stderr;

    fprintf!(
        stderr,
        "XidCache: xmin: %ld, known: %ld, myxact: %ld, latest: %ld, mainxid: %ld, childxid: %ld, knownassigned: %ld, nooflo: %ld, slow: %ld\n",
        xc_by_recent_xmin,
        xc_by_known_xact,
        xc_by_my_xact,
        xc_by_latest_xid,
        xc_by_main_xid,
        xc_by_child_xid,
        xc_by_known_assigned,
        xc_no_overflow,
        xc_slow_answer
    );
}
/* #endif							/* XIDCACHE_DEBUG */ */

/*
 * If rel != NULL, return test state appropriate for relation, otherwise
 * return state usable for all relations.  The latter may consider XIDs as
 * not-yet-visible-to-everyone that a state for a specific relation would
 * already consider visible-to-everyone.
 *
 * This needs to be called while a snapshot is active or registered, otherwise
 * there are wraparound and other dangers.
 *
 * See comment for GlobalVisState for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GlobalVisTestFor(rel: Relation) -> *mut pg_sys::GlobalVisState {
    let mut state: *mut GlobalVisState = null_mut();

    /* XXX: we should assert that a snapshot is pushed or registered */
    /* Assert(RecentXmin): the TransactionId is tested against zero */
    Assert!(RecentXmin != 0);

    match GlobalVisHorizonKindForRel(rel) {
        VISHORIZON_SHARED => {
            state = &raw mut GlobalVisSharedRels;
        }
        VISHORIZON_CATALOG => {
            state = &raw mut GlobalVisCatalogRels;
        }
        VISHORIZON_DATA => {
            state = &raw mut GlobalVisDataRels;
        }
        VISHORIZON_TEMP => {
            state = &raw mut GlobalVisTempRels;
        }
        _ => {}
    }

    Assert!(
        FullTransactionIdIsValid((*state).definitely_needed)
            && FullTransactionIdIsValid((*state).maybe_needed)
    );

    state.cast::<pg_sys::GlobalVisState>()
}

/*
 * Return true if it's worth updating the accurate maybe_needed boundary.
 *
 * As it is somewhat expensive to determine xmin horizons, we don't want to
 * repeatedly do so when there is a low likelihood of it being beneficial.
 *
 * The current heuristic is that we update only if RecentXmin has changed
 * since the last update. If the oldest currently running transaction has not
 * finished, it is unlikely that recomputing the horizon would be useful.
 */
unsafe fn GlobalVisTestShouldUpdate(state: *mut GlobalVisState) -> bool {
    /* hasn't been updated yet */
    if !TransactionIdIsValid(ComputeXidHorizonsResultLastXmin) {
        return true;
    }

    /*
     * If the maybe_needed/definitely_needed boundaries are the same, it's
     * unlikely to be beneficial to refresh boundaries.
     */
    if FullTransactionIdFollowsOrEquals((*state).maybe_needed, (*state).definitely_needed) {
        return false;
    }

    /* does the last snapshot built have a different xmin? */
    RecentXmin != ComputeXidHorizonsResultLastXmin
}

unsafe fn GlobalVisUpdateApply(horizons: *mut ComputeXidHorizonsResult) {
    GlobalVisSharedRels.maybe_needed = FullXidRelativeTo(
        (*horizons).latest_completed,
        (*horizons).shared_oldest_nonremovable,
    );
    GlobalVisCatalogRels.maybe_needed = FullXidRelativeTo(
        (*horizons).latest_completed,
        (*horizons).catalog_oldest_nonremovable,
    );
    GlobalVisDataRels.maybe_needed = FullXidRelativeTo(
        (*horizons).latest_completed,
        (*horizons).data_oldest_nonremovable,
    );
    GlobalVisTempRels.maybe_needed = FullXidRelativeTo(
        (*horizons).latest_completed,
        (*horizons).temp_oldest_nonremovable,
    );

    /*
     * In longer running transactions it's possible that transactions we
     * previously needed to treat as running aren't around anymore. So update
     * definitely_needed to not be earlier than maybe_needed.
     */
    GlobalVisSharedRels.definitely_needed = FullTransactionIdNewer(
        GlobalVisSharedRels.maybe_needed,
        GlobalVisSharedRels.definitely_needed,
    );
    GlobalVisCatalogRels.definitely_needed = FullTransactionIdNewer(
        GlobalVisCatalogRels.maybe_needed,
        GlobalVisCatalogRels.definitely_needed,
    );
    GlobalVisDataRels.definitely_needed = FullTransactionIdNewer(
        GlobalVisDataRels.maybe_needed,
        GlobalVisDataRels.definitely_needed,
    );
    GlobalVisTempRels.definitely_needed = GlobalVisTempRels.maybe_needed;

    ComputeXidHorizonsResultLastXmin = RecentXmin;
}

/*
 * Update boundaries in GlobalVis{Shared,Catalog, Data}Rels
 * using ComputeXidHorizons().
 */
unsafe fn GlobalVisUpdate() {
    let mut horizons: MaybeUninit<ComputeXidHorizonsResult> = MaybeUninit::uninit();

    /* updates the horizons as a side-effect */
    ComputeXidHorizons(horizons.as_mut_ptr());
}

/*
 * Return true if no snapshot still considers fxid to be running.
 *
 * The state passed needs to have been initialized for the relation fxid is
 * from (NULL is also OK), otherwise the result may not be correct.
 *
 * If allow_update is false, the GlobalVisState boundaries will not be updated
 * even if it would otherwise be beneficial. This is useful for callers that
 * do not want GlobalVisState to advance at all, for example because they need
 * a conservative answer based on the current boundaries.
 *
 * See comment for GlobalVisState for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GlobalVisTestIsRemovableFullXid(
    state: *mut pg_sys::GlobalVisState,
    fxid: FullTransactionId,
    allow_update: bool,
) -> bool {
    /* the header's opaque type is the struct defined above */
    let state: *mut GlobalVisState = state.cast::<GlobalVisState>();

    /*
     * If fxid is older than maybe_needed bound, it definitely is visible to
     * everyone.
     */
    if FullTransactionIdPrecedes(fxid, (*state).maybe_needed) {
        return true;
    }

    /*
     * If fxid is >= definitely_needed bound, it is very likely to still be
     * considered running.
     */
    if FullTransactionIdFollowsOrEquals(fxid, (*state).definitely_needed) {
        return false;
    }

    /*
     * fxid is between maybe_needed and definitely_needed, i.e. there might or
     * might not exist a snapshot considering fxid running. If it makes sense,
     * update boundaries and recheck.
     */
    if allow_update && GlobalVisTestShouldUpdate(state) {
        GlobalVisUpdate();

        Assert!(FullTransactionIdPrecedes(fxid, (*state).definitely_needed));

        FullTransactionIdPrecedes(fxid, (*state).maybe_needed)
    } else {
        false
    }
}

/*
 * Wrapper around GlobalVisTestIsRemovableFullXid() for 32bit xids.
 *
 * It is crucial that this only gets called for xids from a source that
 * protects against xid wraparounds (e.g. from a table and thus protected by
 * relfrozenxid).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GlobalVisTestIsRemovableXid(
    state: *mut pg_sys::GlobalVisState,
    xid: TransactionId,
    allow_update: bool,
) -> bool {
    let fxid: FullTransactionId;

    /*
     * Convert 32 bit argument to FullTransactionId. We can do so safely
     * because we know the xid has to, at the very least, be between
     * [oldestXid, nextXid), i.e. within 2 billion of xid. To avoid taking a
     * lock to determine either, we can just compare with
     * state->definitely_needed, which was based on those value at the time
     * the current snapshot was built.
     */
    fxid = FullXidRelativeTo((*state.cast::<GlobalVisState>()).definitely_needed, xid);

    GlobalVisTestIsRemovableFullXid(state, fxid, allow_update)
}

/*
 * Wrapper around GlobalVisTestIsRemovableXid() for use when examining live
 * tuples. Returns true if the given XID may be considered running by at least
 * one snapshot.
 *
 * This function alone is insufficient to determine tuple visibility; callers
 * must also consider the XID's commit status. Its purpose is purely semantic:
 * when applied to live tuples, GlobalVisTestIsRemovableXid() is checking
 * whether the inserting transaction is still considered running, not whether
 * the tuple is removable. Live tuples are, by definition, not removable, but
 * the snapshot criteria for "transaction still running" are identical to
 * those used for removal XIDs.
 *
 * If allow_update is true, the GlobalVisState boundaries may be updated. If
 * it is false, they definitely will not be updated.
 *
 * See the comment above GlobalVisTestIsRemovable[Full]Xid() for details on
 * the required preconditions for calling this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GlobalVisTestXidConsideredRunning(
    state: *mut pg_sys::GlobalVisState,
    xid: TransactionId,
    allow_update: bool,
) -> bool {
    !GlobalVisTestIsRemovableXid(state, xid, allow_update)
}

/*
 * Convenience wrapper around GlobalVisTestFor() and
 * GlobalVisTestIsRemovableFullXid(), see their comments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GlobalVisCheckRemovableFullXid(
    rel: Relation,
    fxid: FullTransactionId,
) -> bool {
    let state: *mut pg_sys::GlobalVisState;

    state = GlobalVisTestFor(rel);

    GlobalVisTestIsRemovableFullXid(state, fxid, true)
}

/*
 * Convenience wrapper around GlobalVisTestFor() and
 * GlobalVisTestIsRemovableXid(), see their comments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GlobalVisCheckRemovableXid(rel: Relation, xid: TransactionId) -> bool {
    let state: *mut pg_sys::GlobalVisState;

    state = GlobalVisTestFor(rel);

    GlobalVisTestIsRemovableXid(state, xid, true)
}

/*
 * Convert a 32 bit transaction id into 64 bit transaction id, by assuming it
 * is within MaxTransactionId / 2 of XidFromFullTransactionId(rel).
 *
 * Be very careful about when to use this function. It can only safely be used
 * when there is a guarantee that xid is within MaxTransactionId / 2 xids of
 * rel. That e.g. can be guaranteed if the caller assures a snapshot is
 * held by the backend and xid is from a table (where vacuum/freezing ensures
 * the xid has to be within that range), or if xid is from the procarray and
 * prevents xid wraparound that way.
 */
#[inline(always)]
unsafe fn FullXidRelativeTo(rel: FullTransactionId, xid: TransactionId) -> FullTransactionId {
    let rel_xid: TransactionId = XidFromFullTransactionId(rel);

    Assert!(TransactionIdIsValid(xid));
    Assert!(TransactionIdIsValid(rel_xid));

    /* not guaranteed to find issues, but likely to catch mistakes */
    AssertTransactionIdInAllowableRange(xid);

    /*
     * xid - rel_xid is computed in uint32 and converted to int32; the int32
     * is converted to uint64 (sign-extended) and the sum wraps, as the C's.
     */
    FullTransactionIdFromU64(
        U64FromFullTransactionId(rel).wrapping_add(xid.wrapping_sub(rel_xid) as int32 as uint64),
    )
}

/* ----------------------------------------------
 *		KnownAssignedTransactionIds sub-module
 * ----------------------------------------------
 */

/*
 * In Hot Standby mode, we maintain a list of transactions that are (or were)
 * running on the primary at the current point in WAL.  These XIDs must be
 * treated as running by standby transactions, even though they are not in
 * the standby server's PGPROC array.
 *
 * We record all XIDs that we know have been assigned.  That includes all the
 * XIDs seen in WAL records, plus all unobserved XIDs that we can deduce have
 * been assigned.  We can deduce the existence of unobserved XIDs because we
 * know XIDs are assigned in sequence, with no gaps.  The KnownAssignedXids
 * list expands as new XIDs are observed or inferred, and contracts when
 * transaction completion records arrive.
 *
 * During hot standby we do not fret too much about the distinction between
 * top-level XIDs and subtransaction XIDs. We store both together in the
 * KnownAssignedXids list.  In backends, this is copied into snapshots in
 * GetSnapshotData(), taking advantage of the fact that XidInMVCCSnapshot()
 * doesn't care about the distinction either.  Subtransaction XIDs are
 * effectively treated as top-level XIDs and in the typical case pg_subtrans
 * links are *not* maintained (which does not affect visibility).
 *
 * We have room in KnownAssignedXids and in snapshots to hold maxProcs *
 * (1 + PGPROC_MAX_CACHED_SUBXIDS) XIDs, so every primary transaction must
 * report its subtransaction XIDs in a WAL XLOG_XACT_ASSIGNMENT record at
 * least every PGPROC_MAX_CACHED_SUBXIDS.  When we receive one of these
 * records, we mark the subXIDs as children of the top XID in pg_subtrans,
 * and then remove them from KnownAssignedXids.  This prevents overflow of
 * KnownAssignedXids and snapshots, at the cost that status checks for these
 * subXIDs will take a slower path through TransactionIdIsInProgress().
 * This means that KnownAssignedXids is not necessarily complete for subXIDs,
 * though it should be complete for top-level XIDs; this is the same situation
 * that holds with respect to the PGPROC entries in normal running.
 *
 * When we throw away subXIDs from KnownAssignedXids, we need to keep track of
 * that, similarly to tracking overflow of a PGPROC's subxids array.  We do
 * that by remembering the lastOverflowedXid, ie the last thrown-away subXID.
 * As long as that is within the range of interesting XIDs, we have to assume
 * that subXIDs are missing from snapshots.  (Note that subXID overflow occurs
 * on primary when 65th subXID arrives, whereas on standby it occurs when 64th
 * subXID arrives - that is not an error.)
 *
 * Should a backend on primary somehow disappear before it can write an abort
 * record, then we just leave those XIDs in KnownAssignedXids. They actually
 * aborted but we think they were running; the distinction is irrelevant
 * because either way any changes done by the transaction are not visible to
 * backends in the standby.  We prune KnownAssignedXids when
 * XLOG_RUNNING_XACTS arrives, to forestall possible overflow of the
 * array due to such dead XIDs.
 */

/*
 * RecordKnownAssignedTransactionIds
 *		Record the given XID in KnownAssignedXids, as well as any preceding
 *		unobserved XIDs.
 *
 * RecordKnownAssignedTransactionIds() should be run for *every* WAL record
 * associated with a transaction. Must be called for each record after we
 * have executed StartupCLOG() et al, since we must ExtendCLOG() etc..
 *
 * Called during recovery in analogy with and in place of GetNewTransactionId()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecordKnownAssignedTransactionIds(xid: TransactionId) {
    pg_func!(RecordKnownAssignedTransactionIds);
    Assert!(standbyState >= STANDBY_INITIALIZED);
    Assert!(TransactionIdIsValid(xid));
    Assert!(TransactionIdIsValid(latestObservedXid));

    elog!(
        DEBUG4,
        "record known xact %u latestObservedXid %u",
        xid,
        latestObservedXid
    );

    /*
     * When a newly observed xid arrives, it is frequently the case that it is
     * *not* the next xid in sequence. When this occurs, we must treat the
     * intervening xids as running also.
     */
    if TransactionIdFollows(xid, latestObservedXid) {
        let mut next_expected_xid: TransactionId;

        /*
         * Extend subtrans like we do in GetNewTransactionId() during normal
         * operation using individual extend steps. Note that we do not need
         * to extend clog since its extensions are WAL logged.
         *
         * This part has to be done regardless of standbyState since we
         * immediately start assigning subtransactions to their toplevel
         * transactions.
         */
        next_expected_xid = latestObservedXid;
        while TransactionIdPrecedes(next_expected_xid, xid) {
            TransactionIdAdvance(&raw mut next_expected_xid);
            ExtendSUBTRANS(next_expected_xid);
        }
        Assert!(next_expected_xid == xid);

        /*
         * If the KnownAssignedXids machinery isn't up yet, there's nothing
         * more to do since we don't track assigned xids yet.
         */
        if standbyState <= STANDBY_INITIALIZED {
            latestObservedXid = xid;
            return;
        }

        /*
         * Add (latestObservedXid, xid] onto the KnownAssignedXids array.
         */
        next_expected_xid = latestObservedXid;
        TransactionIdAdvance(&raw mut next_expected_xid);
        KnownAssignedXidsAdd(next_expected_xid, xid, false);

        /*
         * Now we can advance latestObservedXid
         */
        latestObservedXid = xid;

        /* TransamVariables->nextXid must be beyond any observed xid */
        AdvanceNextFullTransactionIdPastXid(latestObservedXid);
    }
}

/*
 * ExpireTreeKnownAssignedTransactionIds
 *		Remove the given XIDs from KnownAssignedXids.
 *
 * Called during recovery in analogy with and in place of ProcArrayEndTransaction()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExpireTreeKnownAssignedTransactionIds(
    xid: TransactionId,
    nsubxids: c_int,
    subxids: *mut TransactionId,
    max_xid: TransactionId,
) {
    Assert!(standbyState >= STANDBY_INITIALIZED);

    /*
     * Uses same locking as transaction commit
     */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    KnownAssignedXidsRemoveTree(xid, nsubxids, subxids);

    /* As in ProcArrayEndTransaction, advance latestCompletedXid */
    MaintainLatestCompletedXidRecovery(max_xid);

    /* ... and xactCompletionCount */
    (*TransamVariables).xactCompletionCount =
        (*TransamVariables).xactCompletionCount.wrapping_add(1);

    LWLockRelease(ProcArrayLock());
}

/*
 * ExpireAllKnownAssignedTransactionIds
 *		Remove all entries in KnownAssignedXids and reset lastOverflowedXid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExpireAllKnownAssignedTransactionIds() {
    let mut latestXid: FullTransactionId;

    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    KnownAssignedXidsRemovePreceding(InvalidTransactionId);

    /* Reset latestCompletedXid to nextXid - 1 */
    Assert!(FullTransactionIdIsValid((*TransamVariables).nextXid));
    latestXid = (*TransamVariables).nextXid;
    FullTransactionIdRetreat(&raw mut latestXid);
    (*TransamVariables).latestCompletedXid = latestXid;

    /*
     * Any transactions that were in-progress were effectively aborted, so
     * advance xactCompletionCount.
     */
    (*TransamVariables).xactCompletionCount =
        (*TransamVariables).xactCompletionCount.wrapping_add(1);

    /*
     * Reset lastOverflowedXid.  Currently, lastOverflowedXid has no use after
     * the call of this function.  But do this for unification with what
     * ExpireOldKnownAssignedTransactionIds() do.
     */
    (*procArray).lastOverflowedXid = InvalidTransactionId;
    LWLockRelease(ProcArrayLock());
}

/*
 * ExpireOldKnownAssignedTransactionIds
 *		Remove KnownAssignedXids entries preceding the given XID and
 *		potentially reset lastOverflowedXid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExpireOldKnownAssignedTransactionIds(xid: TransactionId) {
    let mut latestXid: TransactionId;

    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    /* As in ProcArrayEndTransaction, advance latestCompletedXid */
    latestXid = xid;
    TransactionIdRetreat(&raw mut latestXid);
    MaintainLatestCompletedXidRecovery(latestXid);

    /* ... and xactCompletionCount */
    (*TransamVariables).xactCompletionCount =
        (*TransamVariables).xactCompletionCount.wrapping_add(1);

    /*
     * Reset lastOverflowedXid if we know all transactions that have been
     * possibly running are being gone.  Not doing so could cause an incorrect
     * lastOverflowedXid value, which makes extra snapshots be marked as
     * suboverflowed.
     */
    if TransactionIdPrecedes((*procArray).lastOverflowedXid, xid) {
        (*procArray).lastOverflowedXid = InvalidTransactionId;
    }
    KnownAssignedXidsRemovePreceding(xid);
    LWLockRelease(ProcArrayLock());
}

/*
 * KnownAssignedTransactionIdsIdleMaintenance
 *		Opportunistically do maintenance work when the startup process
 *		is about to go idle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn KnownAssignedTransactionIdsIdleMaintenance() {
    KnownAssignedXidsCompress(KAX_STARTUP_PROCESS_IDLE, false);
}

/*
 * Private module functions to manipulate KnownAssignedXids
 *
 * There are 5 main uses of the KnownAssignedXids data structure:
 *
 *	* backends taking snapshots - all valid XIDs need to be copied out
 *	* backends seeking to determine presence of a specific XID
 *	* startup process adding new known-assigned XIDs
 *	* startup process removing specific XIDs as transactions end
 *	* startup process pruning array when special WAL records arrive
 *
 * This data structure is known to be a hot spot during Hot Standby, so we
 * go to some lengths to make these operations as efficient and as concurrent
 * as possible.
 *
 * The XIDs are stored in an array in sorted order --- TransactionIdPrecedes
 * order, to be exact --- to allow binary search for specific XIDs.  Note:
 * in general TransactionIdPrecedes would not provide a total order, but
 * we know that the entries present at any instant should not extend across
 * a large enough fraction of XID space to wrap around (the primary would
 * shut down for fear of XID wrap long before that happens).  So it's OK to
 * use TransactionIdPrecedes as a binary-search comparator.
 *
 * It's cheap to maintain the sortedness during insertions, since new known
 * XIDs are always reported in XID order; we just append them at the right.
 *
 * To keep individual deletions cheap, we need to allow gaps in the array.
 * This is implemented by marking array elements as valid or invalid using
 * the parallel boolean array KnownAssignedXidsValid[].  A deletion is done
 * by setting KnownAssignedXidsValid[i] to false, *without* clearing the
 * XID entry itself.  This preserves the property that the XID entries are
 * sorted, so we can do binary searches easily.  Periodically we compress
 * out the unused entries; that's much cheaper than having to compress the
 * array immediately on every deletion.
 *
 * The actually valid items in KnownAssignedXids[] and KnownAssignedXidsValid[]
 * are those with indexes tail <= i < head; items outside this subscript range
 * have unspecified contents.  When head reaches the end of the array, we
 * force compression of unused entries rather than wrapping around, since
 * allowing wraparound would greatly complicate the search logic.  We maintain
 * an explicit tail pointer so that pruning of old XIDs can be done without
 * immediately moving the array contents.  In most cases only a small fraction
 * of the array contains valid entries at any instant.
 *
 * Although only the startup process can ever change the KnownAssignedXids
 * data structure, we still need interlocking so that standby backends will
 * not observe invalid intermediate states.  The convention is that backends
 * must hold shared ProcArrayLock to examine the array.  To remove XIDs from
 * the array, the startup process must hold ProcArrayLock exclusively, for
 * the usual transactional reasons (compare commit/abort of a transaction
 * during normal running).  Compressing unused entries out of the array
 * likewise requires exclusive lock.  To add XIDs to the array, we just insert
 * them into slots to the right of the head pointer and then advance the head
 * pointer.  This doesn't require any lock at all, but on machines with weak
 * memory ordering, we need to be careful that other processors see the array
 * element changes before they see the head pointer change.  We handle this by
 * using memory barriers when reading or writing the head/tail pointers (unless
 * the caller holds ProcArrayLock exclusively).
 *
 * Algorithmic analysis:
 *
 * If we have a maximum of M slots, with N XIDs currently spread across
 * S elements then we have N <= S <= M always.
 *
 *	* Adding a new XID is O(1) and needs no lock (unless compression must
 *		happen)
 *	* Compressing the array is O(S) and requires exclusive lock
 *	* Removing an XID is O(logS) and requires exclusive lock
 *	* Taking a snapshot is O(S) and requires shared lock
 *	* Checking for an XID is O(logS) and requires shared lock
 *
 * In comparison, using a hash table for KnownAssignedXids would mean that
 * taking snapshots would be O(M). If we can maintain S << M then the
 * sorted array technique will deliver significantly faster snapshots.
 * If we try to keep S too small then we will spend too much time compressing,
 * so there is an optimal point for any workload mix. We use a heuristic to
 * decide when to compress the array, though trimming also helps reduce
 * frequency of compressing. The heuristic requires us to track the number of
 * currently valid XIDs in the array (N).  Except in special cases, we'll
 * compress when S >= 2N.  Bounding S at 2N in turn bounds the time for
 * taking a snapshot to be O(N), which it would have to be anyway.
 */

/*
 * Compress KnownAssignedXids by shifting valid data down to the start of the
 * array, removing any gaps.
 *
 * A compression step is forced if "reason" is KAX_NO_SPACE, otherwise
 * we do it only if a heuristic indicates it's a good time to do it.
 *
 * Compression requires holding ProcArrayLock in exclusive mode.
 * Caller must pass haveLock = true if it already holds the lock.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's `% ... != 0` */
unsafe fn KnownAssignedXidsCompress(reason: KAXCompressReason, haveLock: bool) {
    let pArray: *mut ProcArrayStruct = procArray;
    let head: c_int;
    let tail: c_int;
    let nelements: c_int;
    let mut compress_index: c_int;
    let mut i: c_int;

    /* Counters for compression heuristics */
    static mut transactionEndsCounter: c_uint = 0;
    static mut lastCompressTs: TimestampTz = 0;

    /* Tuning constants */
    /* #define KAX_COMPRESS_FREQUENCY 128	/* in transactions */ */
    const KAX_COMPRESS_FREQUENCY: c_int = 128;
    /* #define KAX_COMPRESS_IDLE_INTERVAL 1000 /* in ms */ */
    const KAX_COMPRESS_IDLE_INTERVAL: c_int = 1000;

    /*
     * Since only the startup process modifies the head/tail pointers, we
     * don't need a lock to read them here.
     */
    head = (*pArray).headKnownAssignedXids;
    tail = (*pArray).tailKnownAssignedXids;
    /* 0 <= tail <= head <= maxKnownAssignedXids, an int */
    nelements = head - tail;

    /*
     * If we can choose whether to compress, use a heuristic to avoid
     * compressing too often or not often enough.  "Compress" here simply
     * means moving the values to the beginning of the array, so it is not as
     * complex or costly as typical data compression algorithms.
     */
    if nelements == (*pArray).numKnownAssignedXids {
        /*
         * When there are no gaps between head and tail, don't bother to
         * compress, except in the KAX_NO_SPACE case where we must compress to
         * create some space after the head.
         */
        if reason != KAX_NO_SPACE {
            return;
        }
    } else if reason == KAX_TRANSACTION_END {
        /*
         * Consider compressing only once every so many commits.  Frequency
         * determined by benchmarks.
         */
        /*
         * (transactionEndsCounter++) % KAX_COMPRESS_FREQUENCY: the unsigned
         * counter wraps, and the int constant is converted to unsigned int
         */
        let transactionEndsCounter_old: c_uint = transactionEndsCounter;
        transactionEndsCounter = transactionEndsCounter.wrapping_add(1);
        if transactionEndsCounter_old % KAX_COMPRESS_FREQUENCY as c_uint != 0 {
            return;
        }

        /*
         * Furthermore, compress only if the used part of the array is less
         * than 50% full (see comments above).
         */
        if nelements < (2 as c_int).wrapping_mul((*pArray).numKnownAssignedXids) {
            return;
        }
    } else if reason == KAX_STARTUP_PROCESS_IDLE {
        /*
         * We're about to go idle for lack of new WAL, so we might as well
         * compress.  But not too often, to avoid ProcArray lock contention
         * with readers.
         */
        if lastCompressTs != 0 {
            let compress_after: TimestampTz;

            compress_after =
                TimestampTzPlusMilliseconds(lastCompressTs, KAX_COMPRESS_IDLE_INTERVAL as int64);
            if GetCurrentTimestamp() < compress_after {
                return;
            }
        }
    }

    /* Need to compress, so get the lock if we don't have it. */
    if !haveLock {
        LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    }

    /*
     * We compress the array by reading the valid values from tail to head,
     * re-aligning data to 0th element.
     */
    compress_index = 0;
    i = tail;
    while i < head {
        if *KnownAssignedXidsValid.offset(i as isize) {
            *KnownAssignedXids.offset(compress_index as isize) =
                *KnownAssignedXids.offset(i as isize);
            *KnownAssignedXidsValid.offset(compress_index as isize) = true;
            compress_index += 1;
        }
        i += 1;
    }
    Assert!(compress_index == (*pArray).numKnownAssignedXids);

    (*pArray).tailKnownAssignedXids = 0;
    (*pArray).headKnownAssignedXids = compress_index;

    if !haveLock {
        LWLockRelease(ProcArrayLock());
    }

    /* Update timestamp for maintenance.  No need to hold lock for this. */
    lastCompressTs = GetCurrentTimestamp();
}

/*
 * Add xids into KnownAssignedXids at the head of the array.
 *
 * xids from from_xid to to_xid, inclusive, are added to the array.
 *
 * If exclusive_lock is true then caller already holds ProcArrayLock in
 * exclusive mode, so we need no extra locking here.  Else caller holds no
 * lock, so we need to be sure we maintain sufficient interlocks against
 * concurrent readers.  (Only the startup process ever calls this, so no need
 * to worry about concurrent writers.)
 */
unsafe fn KnownAssignedXidsAdd(
    from_xid: TransactionId,
    to_xid: TransactionId,
    exclusive_lock: bool,
) {
    pg_func!(KnownAssignedXidsAdd);
    let pArray: *mut ProcArrayStruct = procArray;
    let mut next_xid: TransactionId;
    let mut head: c_int;
    let tail: c_int;
    let mut nxids: c_int;
    let mut i: c_int;

    Assert!(TransactionIdPrecedesOrEquals(from_xid, to_xid));

    /*
     * Calculate how many array slots we'll need.  Normally this is cheap; in
     * the unusual case where the XIDs cross the wrap point, we do it the hard
     * way.
     */
    if to_xid >= from_xid {
        /* computed in uint32, converted to the int */
        nxids = to_xid.wrapping_sub(from_xid).wrapping_add(1) as c_int;
    } else {
        nxids = 1;
        next_xid = from_xid;
        while TransactionIdPrecedes(next_xid, to_xid) {
            nxids = nxids.wrapping_add(1);
            TransactionIdAdvance(&raw mut next_xid);
        }
    }

    /*
     * Since only the startup process modifies the head/tail pointers, we
     * don't need a lock to read them here.
     */
    head = (*pArray).headKnownAssignedXids;
    tail = (*pArray).tailKnownAssignedXids;

    Assert!(head >= 0 && head <= (*pArray).maxKnownAssignedXids);
    Assert!(tail >= 0 && tail < (*pArray).maxKnownAssignedXids);

    /*
     * Verify that insertions occur in TransactionId sequence.  Note that even
     * if the last existing element is marked invalid, it must still have a
     * correctly sequenced XID value.
     */
    if head > tail
        && TransactionIdFollowsOrEquals(*KnownAssignedXids.offset((head - 1) as isize), from_xid)
    {
        KnownAssignedXidsDisplay(LOG as c_int);
        elog!(ERROR, "out-of-order XID insertion in KnownAssignedXids");
    }

    /*
     * If our xids won't fit in the remaining space, compress out free space
     */
    if head.wrapping_add(nxids) > (*pArray).maxKnownAssignedXids {
        KnownAssignedXidsCompress(KAX_NO_SPACE, exclusive_lock);

        head = (*pArray).headKnownAssignedXids;
        /* note: we no longer care about the tail pointer */

        /*
         * If it still won't fit then we're out of memory
         */
        if head.wrapping_add(nxids) > (*pArray).maxKnownAssignedXids {
            elog!(ERROR, "too many KnownAssignedXids");
        }
    }

    /* Now we can insert the xids into the space starting at head */
    next_xid = from_xid;
    i = 0;
    while i < nxids {
        *KnownAssignedXids.offset(head as isize) = next_xid;
        *KnownAssignedXidsValid.offset(head as isize) = true;
        TransactionIdAdvance(&raw mut next_xid);
        head += 1;
        i += 1;
    }

    /* Adjust count of number of valid entries */
    (*pArray).numKnownAssignedXids = (*pArray).numKnownAssignedXids.wrapping_add(nxids);

    /*
     * Now update the head pointer.  We use a write barrier to ensure that
     * other processors see the above array updates before they see the head
     * pointer change.  The barrier isn't required if we're holding
     * ProcArrayLock exclusively.
     */
    if !exclusive_lock {
        pg_write_barrier();
    }

    (*pArray).headKnownAssignedXids = head;
}

/*
 * KnownAssignedXidsSearch
 *
 * Searches KnownAssignedXids for a specific xid and optionally removes it.
 * Returns true if it was found, false if not.
 *
 * Caller must hold ProcArrayLock in shared or exclusive mode.
 * Exclusive lock must be held for remove = true.
 */
unsafe fn KnownAssignedXidsSearch(xid: TransactionId, remove: bool) -> bool {
    let pArray: *mut ProcArrayStruct = procArray;
    let mut first: c_int;
    let mut last: c_int;
    let head: c_int;
    let mut tail: c_int;
    let mut result_index: c_int = -1;

    tail = (*pArray).tailKnownAssignedXids;
    head = (*pArray).headKnownAssignedXids;

    /*
     * Only the startup process removes entries, so we don't need the read
     * barrier in that case.
     */
    if !remove {
        pg_read_barrier(); /* pairs with KnownAssignedXidsAdd */
    }

    /*
     * Standard binary search.  Note we can ignore the KnownAssignedXidsValid
     * array here, since even invalid entries will contain sorted XIDs.
     */
    first = tail;
    last = head - 1;
    while first <= last {
        let mid_index: c_int;
        let mid_xid: TransactionId;

        /* first + last: both below maxKnownAssignedXids, an int */
        mid_index = (first + last) / 2;
        mid_xid = *KnownAssignedXids.offset(mid_index as isize);

        if xid == mid_xid {
            result_index = mid_index;
            break;
        } else if TransactionIdPrecedes(xid, mid_xid) {
            last = mid_index - 1;
        } else {
            first = mid_index + 1;
        }
    }

    if result_index < 0 {
        return false; /* not in array */
    }

    if !*KnownAssignedXidsValid.offset(result_index as isize) {
        return false; /* in array, but invalid */
    }

    if remove {
        *KnownAssignedXidsValid.offset(result_index as isize) = false;

        (*pArray).numKnownAssignedXids = (*pArray).numKnownAssignedXids.wrapping_sub(1);
        Assert!((*pArray).numKnownAssignedXids >= 0);

        /*
         * If we're removing the tail element then advance tail pointer over
         * any invalid elements.  This will speed future searches.
         */
        if result_index == tail {
            tail += 1;
            while tail < head && !*KnownAssignedXidsValid.offset(tail as isize) {
                tail += 1;
            }
            if tail >= head {
                /* Array is empty, so we can reset both pointers */
                (*pArray).headKnownAssignedXids = 0;
                (*pArray).tailKnownAssignedXids = 0;
            } else {
                (*pArray).tailKnownAssignedXids = tail;
            }
        }
    }

    true
}

/*
 * Is the specified XID present in KnownAssignedXids[]?
 *
 * Caller must hold ProcArrayLock in shared or exclusive mode.
 */
unsafe fn KnownAssignedXidExists(xid: TransactionId) -> bool {
    Assert!(TransactionIdIsValid(xid));

    KnownAssignedXidsSearch(xid, false)
}

/*
 * Remove the specified XID from KnownAssignedXids[].
 *
 * Caller must hold ProcArrayLock in exclusive mode.
 */
unsafe fn KnownAssignedXidsRemove(xid: TransactionId) {
    pg_func!(KnownAssignedXidsRemove);
    Assert!(TransactionIdIsValid(xid));

    elog!(DEBUG4, "remove KnownAssignedXid %u", xid);

    /*
     * Note: we cannot consider it an error to remove an XID that's not
     * present.  We intentionally remove subxact IDs while processing
     * XLOG_XACT_ASSIGNMENT, to avoid array overflow.  Then those XIDs will be
     * removed again when the top-level xact commits or aborts.
     *
     * It might be possible to track such XIDs to distinguish this case from
     * actual errors, but it would be complicated and probably not worth it.
     * So, just ignore the search result.
     */
    let _ = KnownAssignedXidsSearch(xid, true);
}

/*
 * KnownAssignedXidsRemoveTree
 *		Remove xid (if it's not InvalidTransactionId) and all the subxids.
 *
 * Caller must hold ProcArrayLock in exclusive mode.
 */
unsafe fn KnownAssignedXidsRemoveTree(
    xid: TransactionId,
    nsubxids: c_int,
    subxids: *mut TransactionId,
) {
    let mut i: c_int;

    if TransactionIdIsValid(xid) {
        KnownAssignedXidsRemove(xid);
    }

    i = 0;
    while i < nsubxids {
        KnownAssignedXidsRemove(*subxids.offset(i as isize));
        i += 1;
    }

    /* Opportunistically compress the array */
    KnownAssignedXidsCompress(KAX_TRANSACTION_END, true);
}

/*
 * Prune KnownAssignedXids up to, but *not* including xid. If xid is invalid
 * then clear the whole table.
 *
 * Caller must hold ProcArrayLock in exclusive mode.
 */
unsafe fn KnownAssignedXidsRemovePreceding(removeXid: TransactionId) {
    pg_func!(KnownAssignedXidsRemovePreceding);
    let pArray: *mut ProcArrayStruct = procArray;
    let mut count: c_int = 0;
    let head: c_int;
    let tail: c_int;
    let mut i: c_int;

    if !TransactionIdIsValid(removeXid) {
        elog!(DEBUG4, "removing all KnownAssignedXids");
        (*pArray).numKnownAssignedXids = 0;
        /* pArray->headKnownAssignedXids = pArray->tailKnownAssignedXids = 0; */
        (*pArray).tailKnownAssignedXids = 0;
        (*pArray).headKnownAssignedXids = (*pArray).tailKnownAssignedXids;
        return;
    }

    elog!(DEBUG4, "prune KnownAssignedXids to %u", removeXid);

    /*
     * Mark entries invalid starting at the tail.  Since array is sorted, we
     * can stop as soon as we reach an entry >= removeXid.
     */
    tail = (*pArray).tailKnownAssignedXids;
    head = (*pArray).headKnownAssignedXids;

    i = tail;
    while i < head {
        if *KnownAssignedXidsValid.offset(i as isize) {
            let knownXid: TransactionId = *KnownAssignedXids.offset(i as isize);

            if TransactionIdFollowsOrEquals(knownXid, removeXid) {
                break;
            }

            if !StandbyTransactionIdIsPrepared(knownXid) {
                *KnownAssignedXidsValid.offset(i as isize) = false;
                count += 1;
            }
        }
        i += 1;
    }

    (*pArray).numKnownAssignedXids = (*pArray).numKnownAssignedXids.wrapping_sub(count);
    Assert!((*pArray).numKnownAssignedXids >= 0);

    /*
     * Advance the tail pointer if we've marked the tail item invalid.
     */
    i = tail;
    while i < head {
        if *KnownAssignedXidsValid.offset(i as isize) {
            break;
        }
        i += 1;
    }
    if i >= head {
        /* Array is empty, so we can reset both pointers */
        (*pArray).headKnownAssignedXids = 0;
        (*pArray).tailKnownAssignedXids = 0;
    } else {
        (*pArray).tailKnownAssignedXids = i;
    }

    /* Opportunistically compress the array */
    KnownAssignedXidsCompress(KAX_PRUNE, true);
}

/*
 * KnownAssignedXidsGet - Get an array of xids by scanning KnownAssignedXids.
 * We filter out anything >= xmax.
 *
 * Returns the number of XIDs stored into xarray[].  Caller is responsible
 * that array is large enough.
 *
 * Caller must hold ProcArrayLock in (at least) shared mode.
 */
unsafe fn KnownAssignedXidsGet(xarray: *mut TransactionId, xmax: TransactionId) -> c_int {
    let mut xtmp: TransactionId = InvalidTransactionId;

    KnownAssignedXidsGetAndSetXmin(xarray, &raw mut xtmp, xmax)
}

/*
 * KnownAssignedXidsGetAndSetXmin - as KnownAssignedXidsGet, plus
 * we reduce *xmin to the lowest xid value seen if not already lower.
 *
 * Caller must hold ProcArrayLock in (at least) shared mode.
 */
unsafe fn KnownAssignedXidsGetAndSetXmin(
    xarray: *mut TransactionId,
    xmin: *mut TransactionId,
    xmax: TransactionId,
) -> c_int {
    let mut count: c_int = 0;
    let head: c_int;
    let tail: c_int;
    let mut i: c_int;

    /*
     * Fetch head just once, since it may change while we loop. We can stop
     * once we reach the initially seen head, since we are certain that an xid
     * cannot enter and then leave the array while we hold ProcArrayLock.  We
     * might miss newly-added xids, but they should be >= xmax so irrelevant
     * anyway.
     */
    tail = (*procArray).tailKnownAssignedXids;
    head = (*procArray).headKnownAssignedXids;

    pg_read_barrier(); /* pairs with KnownAssignedXidsAdd */

    i = tail;
    while i < head {
        /* Skip any gaps in the array */
        if *KnownAssignedXidsValid.offset(i as isize) {
            let knownXid: TransactionId = *KnownAssignedXids.offset(i as isize);

            /*
             * Update xmin if required.  Only the first XID need be checked,
             * since the array is sorted.
             */
            if count == 0 && TransactionIdPrecedes(knownXid, *xmin) {
                *xmin = knownXid;
            }

            /*
             * Filter out anything >= xmax, again relying on sorted property
             * of array.
             */
            if TransactionIdIsValid(xmax) && TransactionIdFollowsOrEquals(knownXid, xmax) {
                break;
            }

            /* Add knownXid into output array */
            *xarray.offset(count as isize) = knownXid;
            count += 1;
        }
        i += 1;
    }

    count
}

/*
 * Get oldest XID in the KnownAssignedXids array, or InvalidTransactionId
 * if nothing there.
 */
unsafe fn KnownAssignedXidsGetOldestXmin() -> TransactionId {
    let head: c_int;
    let tail: c_int;
    let mut i: c_int;

    /*
     * Fetch head just once, since it may change while we loop.
     */
    tail = (*procArray).tailKnownAssignedXids;
    head = (*procArray).headKnownAssignedXids;

    pg_read_barrier(); /* pairs with KnownAssignedXidsAdd */

    i = tail;
    while i < head {
        /* Skip any gaps in the array */
        if *KnownAssignedXidsValid.offset(i as isize) {
            return *KnownAssignedXids.offset(i as isize);
        }
        i += 1;
    }

    InvalidTransactionId
}

/*
 * Display KnownAssignedXids to provide debug trail
 *
 * Currently this is only called within startup process, so we need no
 * special locking.
 *
 * Note this is pretty expensive, and much of the expense will be incurred
 * even if the elog message will get discarded.  It's not currently called
 * in any performance-critical places, however, so no need to be tenser.
 */
unsafe fn KnownAssignedXidsDisplay(trace_level: c_int) {
    pg_func!(KnownAssignedXidsDisplay);
    let pArray: *mut ProcArrayStruct = procArray;
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let head: c_int;
    let tail: c_int;
    let mut i: c_int;
    let mut nxids: c_int = 0;

    tail = (*pArray).tailKnownAssignedXids;
    head = (*pArray).headKnownAssignedXids;

    initStringInfo(buf.as_mut_ptr());

    i = tail;
    while i < head {
        if *KnownAssignedXidsValid.offset(i as isize) {
            nxids += 1;
            appendStringInfo!(
                buf.as_mut_ptr(),
                "[%d]=%u ",
                i,
                *KnownAssignedXids.offset(i as isize)
            );
        }
        i += 1;
    }

    elog!(
        trace_level,
        "%d KnownAssignedXids (num=%d tail=%d head=%d) %s",
        nxids,
        (*pArray).numKnownAssignedXids,
        (*pArray).tailKnownAssignedXids,
        (*pArray).headKnownAssignedXids,
        (*buf.as_ptr()).data
    );

    pfree((*buf.as_ptr()).data.cast());
}

/*
 * KnownAssignedXidsReset
 *		Resets KnownAssignedXids to be empty
 */
unsafe fn KnownAssignedXidsReset() {
    let pArray: *mut ProcArrayStruct = procArray;

    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    (*pArray).numKnownAssignedXids = 0;
    (*pArray).tailKnownAssignedXids = 0;
    (*pArray).headKnownAssignedXids = 0;

    LWLockRelease(ProcArrayLock());
}
