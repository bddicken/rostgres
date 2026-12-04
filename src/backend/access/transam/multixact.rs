/*-------------------------------------------------------------------------
 *
 * multixact.rs
 *		PostgreSQL multi-transaction-log manager
 *
 * The pg_multixact manager is a pg_xact-like manager that stores an array of
 * MultiXactMember for each MultiXactId.  It is a fundamental part of the
 * shared-row-lock implementation.  Each MultiXactMember is comprised of a
 * TransactionId and a set of flag bits.  The name is a bit historical:
 * originally, a MultiXactId consisted of more than one TransactionId (except
 * in rare corner cases), hence "multi".  Nowadays, however, it's perfectly
 * legitimate to have MultiXactIds that only include a single Xid.
 *
 * The meaning of the flag bits is opaque to this module, but they are mostly
 * used in heapam.c to identify lock modes that each of the member transactions
 * is holding on any given tuple.  This module just contains support to store
 * and retrieve the arrays.
 *
 * We use two SLRU areas, one for storing the offsets at which the data
 * starts for each MultiXactId in the other one.  This trick allows us to
 * store variable length arrays of TransactionIds.  (We could alternatively
 * use one area containing counts and TransactionIds, with valid MultiXactId
 * values pointing at slots containing counts; but that way seems less robust
 * since it would get completely confused if someone inquired about a bogus
 * MultiXactId that pointed to an intermediate slot containing an XID.)
 *
 * XLOG interactions: this module generates a record whenever a new OFFSETs or
 * MEMBERs page is initialized to zeroes, as well as an
 * XLOG_MULTIXACT_CREATE_ID record whenever a new MultiXactId is defined.
 * This module ignores the WAL rule "write xlog before data," because it
 * suffices that actions recording a MultiXactId in a heap xmax do follow that
 * rule.  The only way for the MXID to be referenced from any data page is for
 * heap_lock_tuple() or heap_update() to have put it there, and each generates
 * an XLOG record that must follow ours.  The normal LSN interlock between the
 * data page and that XLOG record will ensure that our XLOG record reaches
 * disk first.  If the SLRU members/offsets data reaches disk sooner than the
 * XLOG records, we do not care; after recovery, no xmax will refer to it.  On
 * the flip side, to ensure that all referenced entries _do_ reach disk, this
 * module's XLOG records completely rebuild the data entered since the last
 * checkpoint.  We flush and sync all dirty OFFSETs and MEMBERs pages to disk
 * before each checkpoint is considered complete.
 *
 * Like clog.c, and unlike subtrans.c, we have to preserve state across
 * crashes and ensure that MXID and offset numbering increases monotonically
 * across a crash.  We do this in the same way as it's done for transaction
 * IDs: the WAL record is guaranteed to contain evidence of every MXID we
 * could need to worry about, and we just make sure that at the end of
 * replay, the next-MXID and next-offset counters are at least as large as
 * anything we saw during replay.
 *
 * We are able to remove segments no longer necessary by carefully tracking
 * each table's used values: during vacuum, any multixact older than a certain
 * value is removed; the cutoff value is stored in pg_class.  The minimum value
 * across all tables in each database is stored in pg_database, and the global
 * minimum across all databases is part of pg_control and is kept in shared
 * memory.  Whenever that minimum is advanced, the SLRUs are truncated.
 *
 * When new multixactid values are to be created, care is taken that the
 * counter does not fall within the wraparound horizon considering the global
 * minimum value.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/multixact.rs
 *
 * Ported from multixact.c.
 *
 * Port notes.
 *
 * The debug_elogN() macros, defined to elog() under the developer-only
 * MULTIXACT_DEBUG and to nothing otherwise, become an elog!() under
 * #[cfg(MULTIXACT_DEBUG)] at each call.
 *
 * The TRACE_POSTGRESQL_MULTIXACT_CHECKPOINT_* probes, like every probe in a
 * build without dtrace, expand to "do {} while (0)"; they are kept as
 * comments, in place.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(MultiXactIdCreate(_, _, _, _));
pg_check_decl!(MultiXactIdExpand(_, _, _));
pg_check_decl!(MultiXactIdIsRunning(_, _));
pg_check_decl!(MultiXactIdSetOldestMember());
pg_check_decl!(ReadNextMultiXactId());
pg_check_decl!(ReadMultiXactIdRange(_, _));
pg_check_decl!(MultiXactIdCreateFromMembers(_, _));
pg_check_decl!(GetMultiXactIdMembers(_, _, _, _));
pg_check_decl!(mxstatus_to_string(_));
pg_check_decl!(mxid_to_string(_, _, _));
pg_check_decl!(AtEOXact_MultiXact());
pg_check_decl!(AtPrepare_MultiXact());
pg_check_decl!(PostPrepare_MultiXact(_));
pg_check_decl!(multixact_twophase_recover(_, _, _, _));
pg_check_decl!(multixact_twophase_postcommit(_, _, _, _));
pg_check_decl!(multixact_twophase_postabort(_, _, _, _));
pg_check_decl!(check_multixact_offset_buffers(_, _, _));
pg_check_decl!(check_multixact_member_buffers(_, _, _));
pg_check_decl!(BootStrapMultiXact());
pg_check_decl!(StartupMultiXact());
pg_check_decl!(TrimMultiXact());
pg_check_decl!(MultiXactGetCheckptMulti(_, _, _, _, _));
pg_check_decl!(CheckPointMultiXact());
pg_check_decl!(MultiXactSetNextMXact(_, _));
pg_check_decl!(SetMultiXactIdLimit(_, _));
pg_check_decl!(MultiXactAdvanceNextMXact(_, _));
pg_check_decl!(MultiXactAdvanceOldest(_, _));
pg_check_decl!(GetOldestMultiXactId());
pg_check_decl!(GetMultiXactInfo(_, _, _, _));
pg_check_decl!(MultiXactMemberFreezeThreshold());
pg_check_decl!(TruncateMultiXact(_, _));
pg_check_decl!(multixact_redo(_));
pg_check_decl!(multixactoffsetssyncfiletag(_, _));
pg_check_decl!(multixactmemberssyncfiletag(_, _));

/*
 * Thresholds used to keep members disk usage in check when multixids have a
 * lot of members.  When MULTIXACT_MEMBER_LOW_THRESHOLD is reached, vacuum
 * starts freezing multixids more aggressively, even if the normal multixid
 * age limits haven't been reached yet.
 */
const MULTIXACT_MEMBER_LOW_THRESHOLD: uint64 = 2000000000;
const MULTIXACT_MEMBER_HIGH_THRESHOLD: uint64 = 4000000000;

/* (multi + 1 is computed in uint32; it cannot wrap, multi being below the maximum) */
#[inline(always)]
fn NextMultiXactId(multi: MultiXactId) -> MultiXactId {
    if multi == MaxMultiXactId {
        FirstMultiXactId
    } else {
        multi.wrapping_add(1)
    }
}

/* (multi - 1 is computed in uint32; it cannot wrap, multi being above 1) */
#[inline(always)]
fn PreviousMultiXactId(multi: MultiXactId) -> MultiXactId {
    if multi == FirstMultiXactId {
        MaxMultiXactId
    } else {
        multi.wrapping_sub(1)
    }
}

/*
 * Links to shared-memory data structures for MultiXact control
 */
/*
 * static bool MultiXactOffsetPagePrecedes(int64 page1, int64 page2);
 * static int	MultiXactOffsetIoErrorDetail(const void *opaque_data);
 * static bool MultiXactMemberPagePrecedes(int64 page1, int64 page2);
 * static int	MultiXactMemberIoErrorDetail(const void *opaque_data);
 */

static mut MultiXactOffsetSlruDesc: SlruDesc = unsafe { zeroed() };
static mut MultiXactMemberSlruDesc: SlruDesc = unsafe { zeroed() };

/* #define MultiXactOffsetCtl	(&MultiXactOffsetSlruDesc) */
#[inline(always)]
fn MultiXactOffsetCtl() -> *mut SlruDesc {
    &raw mut MultiXactOffsetSlruDesc
}

/* #define MultiXactMemberCtl	(&MultiXactMemberSlruDesc) */
#[inline(always)]
fn MultiXactMemberCtl() -> *mut SlruDesc {
    &raw mut MultiXactMemberSlruDesc
}

/*
 * MultiXact state shared across all backends.  All this state is protected
 * by MultiXactGenLock.  (We also use SLRU bank's lock of MultiXactOffset and
 * MultiXactMember to guard accesses to the two sets of SLRU buffers.  For
 * concurrency's sake, we avoid holding more than one of these locks at a
 * time.)
 */
#[repr(C)]
struct MultiXactStateData {
    /* next-to-be-assigned MultiXactId */
    nextMXact: MultiXactId,

    /* next-to-be-assigned offset */
    nextOffset: MultiXactOffset,

    /* Have we completed multixact startup? */
    finishedStartup: bool,

    /*
     * Oldest multixact that is still potentially referenced by a relation.
     * Anything older than this should not be consulted.  These values are
     * updated by vacuum.
     */
    oldestMultiXactId: MultiXactId,
    oldestMultiXactDB: Oid,

    /*
     * Oldest multixact offset that is potentially referenced by a multixact
     * referenced by a relation.
     */
    oldestOffset: MultiXactOffset,

    /* support for anti-wraparound measures */
    multiVacLimit: MultiXactId,
    multiWarnLimit: MultiXactId,
    multiStopLimit: MultiXactId,
    multiWrapLimit: MultiXactId,

    /*
     * Per-backend data starts here.  We have two arrays stored in the area
     * immediately following the MultiXactStateData struct:
     *
     * OldestMemberMXactId[k] is the oldest MultiXactId each backend's current
     * transaction(s) could possibly be a member of, or InvalidMultiXactId
     * when the backend has no live transaction that could possibly be a
     * member of a MultiXact.  Each backend sets its entry to the current
     * nextMXact counter just before first acquiring a shared lock in a given
     * transaction, and clears it at transaction end. (This works because only
     * during or after acquiring a shared lock could an XID possibly become a
     * member of a MultiXact, and that MultiXact would have to be created
     * during or after the lock acquisition.)
     *
     * In the OldestMemberMXactId array, there's a slot for all normal
     * backends (0..MaxBackends-1) followed by a slot for max_prepared_xacts
     * prepared transactions.
     *
     * OldestVisibleMXactId[k] is the oldest MultiXactId each backend's
     * current transaction(s) think is potentially live, or InvalidMultiXactId
     * when not in a transaction or not in a transaction that's paid any
     * attention to MultiXacts yet.  This is computed when first needed in a
     * given transaction, and cleared at transaction end.  We can compute it
     * as the minimum of the valid OldestMemberMXactId[] entries at the time
     * we compute it (using nextMXact if none are valid).  Each backend is
     * required not to attempt to access any SLRU data for MultiXactIds older
     * than its own OldestVisibleMXactId[] setting; this is necessary because
     * the relevant SLRU data can be concurrently truncated away.
     *
     * In the OldestVisibleMXactId array, there's a slot for all normal
     * backends (0..MaxBackends-1) only. No slots for prepared transactions.
     *
     * The oldest valid value among all of the OldestMemberMXactId[] and
     * OldestVisibleMXactId[] entries is considered by vacuum as the earliest
     * possible value still having any live member transaction -- OldestMxact.
     * Any value older than that is typically removed from tuple headers, or
     * "frozen" via being replaced with a new xmax.  VACUUM can sometimes even
     * remove an individual MultiXact xmax whose value is >= its OldestMxact
     * cutoff, though typically only when no individual member XID is still
     * running.  See FreezeMultiXactId for full details.
     *
     * Whenever VACUUM advances relminmxid, then either its OldestMxact cutoff
     * or the oldest extant Multi remaining in the table is used as the new
     * pg_class.relminmxid value (whichever is earlier).  The minimum of all
     * relminmxid values in each database is stored in pg_database.datminmxid.
     * In turn, the minimum of all of those values is stored in pg_control.
     * This is used as the truncation point for pg_multixact when unneeded
     * segments get removed by vac_truncate_clog() during vacuuming.
     */
    perBackendXactIds: [MultiXactId; 0],
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<MultiXactStateData>() == 56);
const _: () = assert!(align_of::<MultiXactStateData>() == 8);
const _: () = assert!(offset_of!(MultiXactStateData, nextMXact) == 0);
const _: () = assert!(offset_of!(MultiXactStateData, nextOffset) == 8);
const _: () = assert!(offset_of!(MultiXactStateData, finishedStartup) == 16);
const _: () = assert!(offset_of!(MultiXactStateData, oldestMultiXactId) == 20);
const _: () = assert!(offset_of!(MultiXactStateData, oldestMultiXactDB) == 24);
const _: () = assert!(offset_of!(MultiXactStateData, oldestOffset) == 32);
const _: () = assert!(offset_of!(MultiXactStateData, multiVacLimit) == 40);
const _: () = assert!(offset_of!(MultiXactStateData, multiWarnLimit) == 44);
const _: () = assert!(offset_of!(MultiXactStateData, multiStopLimit) == 48);
const _: () = assert!(offset_of!(MultiXactStateData, multiWrapLimit) == 52);
const _: () = assert!(offset_of!(MultiXactStateData, perBackendXactIds) == 56);

/*
 * Sizes of OldestMemberMXactId and OldestVisibleMXactId arrays.
 */
/* #define NumMemberSlots		(MaxBackends + max_prepared_xacts) */
#[inline(always)]
unsafe fn NumMemberSlots() -> c_int {
    MaxBackends.wrapping_add(max_prepared_xacts)
}

/* #define NumVisibleSlots		MaxBackends */
#[inline(always)]
unsafe fn NumVisibleSlots() -> c_int {
    MaxBackends
}

/* Pointers to the state data in shared memory */
static mut MultiXactState: *mut MultiXactStateData = null_mut();
static mut OldestMemberMXactId: *mut MultiXactId = null_mut();
static mut OldestVisibleMXactId: *mut MultiXactId = null_mut();

/*
 * static void MultiXactShmemRequest(void *arg);
 * static void MultiXactShmemInit(void *arg);
 * static void MultiXactShmemAttach(void *arg);
 */

#[unsafe(no_mangle)]
pub static MultiXactShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(MultiXactShmemRequest),
    init_fn: Some(MultiXactShmemInit),
    attach_fn: Some(MultiXactShmemAttach),
    opaque_arg: null_mut(),
};

/* MultiXactShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::MultiXactShmemCallbacks,
            &raw const MultiXactShmemCallbacks,
        ];
    }
};

#[inline(always)]
unsafe fn MyOldestMemberMXactIdSlot() -> *mut MultiXactId {
    /*
     * The first MaxBackends entries in the OldestMemberMXactId array are
     * reserved for regular backends.  MyProcNumber should index into one of
     * them.
     */
    Assert!(MyProcNumber >= 0 && MyProcNumber < MaxBackends);
    OldestMemberMXactId.offset(MyProcNumber as isize)
}

#[inline(always)]
unsafe fn PreparedXactOldestMemberMXactIdSlot(procno: ProcNumber) -> *mut MultiXactId {
    let prepared_xact_idx: c_int;

    Assert!(procno >= FIRST_PREPARED_XACT_PROC_NUMBER());
    prepared_xact_idx = procno.wrapping_sub(FIRST_PREPARED_XACT_PROC_NUMBER());

    /*
     * The first MaxBackends entries in the OldestMemberMXactId array are
     * reserved for regular backends.  Prepared xacts come after them.
     */
    Assert!(MaxBackends.wrapping_add(prepared_xact_idx) < NumMemberSlots());
    OldestMemberMXactId.offset(MaxBackends.wrapping_add(prepared_xact_idx) as isize)
}

#[inline(always)]
unsafe fn MyOldestVisibleMXactIdSlot() -> *mut MultiXactId {
    Assert!(MyProcNumber >= 0 && MyProcNumber < NumVisibleSlots());
    OldestVisibleMXactId.offset(MyProcNumber as isize)
}

/*
 * Definitions for the backend-local MultiXactId cache.
 *
 * We use this cache to store known MultiXacts, so we don't need to go to
 * SLRU areas every time.
 *
 * The cache lasts for the duration of a single transaction, the rationale
 * for this being that most entries will contain our own TransactionId and
 * so they will be uninteresting by the time our next transaction starts.
 * (XXX not clear that this is correct --- other members of the MultiXact
 * could hang around longer than we did.  However, it's not clear what a
 * better policy for flushing old cache entries would be.)	FIXME actually
 * this is plain wrong now that multixact's may contain update Xids.
 *
 * We allocate the cache entries in a memory context that is deleted at
 * transaction end, so we don't need to do retail freeing of entries.
 */
#[repr(C)]
struct mXactCacheEnt {
    multi: MultiXactId,
    nmembers: c_int,
    node: dlist_node,
    members: [MultiXactMember; 0],
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<mXactCacheEnt>() == 24);
const _: () = assert!(align_of::<mXactCacheEnt>() == 8);
const _: () = assert!(offset_of!(mXactCacheEnt, multi) == 0);
const _: () = assert!(offset_of!(mXactCacheEnt, nmembers) == 4);
const _: () = assert!(offset_of!(mXactCacheEnt, node) == 8);
const _: () = assert!(offset_of!(mXactCacheEnt, members) == 24);

const MAX_CACHE_ENTRIES: c_int = 256;
static mut MXactCache: dclist_head = unsafe { DCLIST_STATIC_INIT(&raw mut MXactCache) };
static mut MXactContext: MemoryContext = null_mut();

/*
 * #ifdef MULTIXACT_DEBUG
 * #define debug_elog2(a,b) elog(a,b)
 * #define debug_elog3(a,b,c) elog(a,b,c)
 * #define debug_elog4(a,b,c,d) elog(a,b,c,d)
 * #define debug_elog5(a,b,c,d,e) elog(a,b,c,d,e)
 * #define debug_elog6(a,b,c,d,e,f) elog(a,b,c,d,e,f)
 * #else
 * #define debug_elog2(a,b)
 * #define debug_elog3(a,b,c)
 * #define debug_elog4(a,b,c,d)
 * #define debug_elog5(a,b,c,d,e)
 * #define debug_elog6(a,b,c,d,e,f)
 * #endif
 *
 * (each call is an elog!() under #[cfg(MULTIXACT_DEBUG)])
 */

/* internal MultiXactId management */
/*
 * static void MultiXactIdSetOldestVisible(void);
 * static void RecordNewMultiXact(MultiXactId multi, MultiXactOffset offset,
 *							   int nmembers, MultiXactMember *members);
 * static MultiXactId GetNewMultiXactId(int nmembers, MultiXactOffset *offset);
 */

/* MultiXact cache management */
/*
 * static int	mxactMemberComparator(const void *arg1, const void *arg2);
 * static MultiXactId mXactCacheGetBySet(int nmembers, MultiXactMember *members);
 * static int	mXactCacheGetById(MultiXactId multi, MultiXactMember **members);
 * static void mXactCachePut(MultiXactId multi, int nmembers,
 *						  MultiXactMember *members);
 */

/* management of SLRU infrastructure */

/* opaque_data type for MultiXactMemberIoErrorDetail */
#[repr(C)]
struct MultiXactMemberSlruReadContext {
    multi: MultiXactId,
    offset: MultiXactOffset,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<MultiXactMemberSlruReadContext>() == 16);
const _: () = assert!(align_of::<MultiXactMemberSlruReadContext>() == 8);
const _: () = assert!(offset_of!(MultiXactMemberSlruReadContext, multi) == 0);
const _: () = assert!(offset_of!(MultiXactMemberSlruReadContext, offset) == 8);

/*
 * static void ExtendMultiXactOffset(MultiXactId multi);
 * static void ExtendMultiXactMember(MultiXactOffset offset, int nmembers);
 * static void SetOldestOffset(void);
 * static bool find_multixact_start(MultiXactId multi, MultiXactOffset *result);
 * static void WriteMTruncateXlogRec(Oid oldestMultiDB,
 *								  MultiXactId oldestMulti,
 *								  MultiXactOffset oldestOffset);
 */

/*
 * MultiXactIdCreate
 *		Construct a MultiXactId representing two TransactionIds.
 *
 * The two XIDs must be different, or be requesting different statuses.
 *
 * NB - we don't worry about our local MultiXactId cache here, because that
 * is handled by the lower-level routines.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactIdCreate(
    xid1: TransactionId,
    status1: MultiXactStatus,
    xid2: TransactionId,
    status2: MultiXactStatus,
) -> MultiXactId {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactIdCreate);
    let newMulti: MultiXactId;
    /* uninitialized in the C; both elements are filled in below */
    let mut members: [MultiXactMember; 2] = zeroed();

    Assert!(TransactionIdIsValid(xid1));
    Assert!(TransactionIdIsValid(xid2));

    Assert!(!TransactionIdEquals(xid1, xid2) || (status1 != status2));

    /* MultiXactIdSetOldestMember() must have been called already. */
    Assert!(MultiXactIdIsValid(*MyOldestMemberMXactIdSlot()));

    /*
     * Note: unlike MultiXactIdExpand, we don't bother to check that both XIDs
     * are still running.  In typical usage, xid2 will be our own XID and the
     * caller just did a check on xid1, so it'd be wasted effort.
     */

    members[0].xid = xid1;
    members[0].status = status1;
    members[1].xid = xid2;
    members[1].status = status2;

    newMulti = MultiXactIdCreateFromMembers(2, members.as_mut_ptr());

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "Create: %s",
        mxid_to_string(newMulti, 2, members.as_mut_ptr())
    );

    newMulti
}

/*
 * MultiXactIdExpand
 *		Add a TransactionId to a pre-existing MultiXactId.
 *
 * If the TransactionId is already a member of the passed MultiXactId with the
 * same status, just return it as-is.
 *
 * Note that we do NOT actually modify the membership of a pre-existing
 * MultiXactId; instead we create a new one.  This is necessary to avoid
 * a race condition against code trying to wait for one MultiXactId to finish;
 * see notes in heapam.c.
 *
 * NB - we don't worry about our local MultiXactId cache here, because that
 * is handled by the lower-level routines.
 *
 * Note: It is critical that MultiXactIds that come from an old cluster (i.e.
 * one upgraded by pg_upgrade from a cluster older than this feature) are not
 * passed in.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactIdExpand(
    multi: MultiXactId,
    xid: TransactionId,
    status: MultiXactStatus,
) -> MultiXactId {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactIdExpand);
    let newMulti: MultiXactId;
    let mut members: *mut MultiXactMember = null_mut();
    let newMembers: *mut MultiXactMember;
    let nmembers: c_int;
    let mut i: c_int;
    let mut j: c_int;

    Assert!(MultiXactIdIsValid(multi));
    Assert!(TransactionIdIsValid(xid));

    /* MultiXactIdSetOldestMember() must have been called already. */
    Assert!(MultiXactIdIsValid(*MyOldestMemberMXactIdSlot()));

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "Expand: received multi %u, xid %u status %s",
        multi,
        xid,
        mxstatus_to_string(status)
    );

    /*
     * Note: we don't allow for old multis here.  The reason is that the only
     * caller of this function does a check that the multixact is no longer
     * running.
     */
    nmembers = GetMultiXactIdMembers(multi, &raw mut members, false, false);

    if nmembers < 0 {
        /* uninitialized in the C; both fields are filled in below */
        let mut member: MultiXactMember = zeroed();

        /*
         * The MultiXactId is obsolete.  This can only happen if all the
         * MultiXactId members stop running between the caller checking and
         * passing it to us.  It would be better to return that fact to the
         * caller, but it would complicate the API and it's unlikely to happen
         * too often, so just deal with it by creating a singleton MultiXact.
         */
        member.xid = xid;
        member.status = status;
        newMulti = MultiXactIdCreateFromMembers(1, &raw mut member);

        #[cfg(MULTIXACT_DEBUG)]
        elog!(
            DEBUG2,
            "Expand: %u has no members, create singleton %u",
            multi,
            newMulti
        );
        return newMulti;
    }

    /*
     * If the TransactionId is already a member of the MultiXactId with the
     * same status, just return the existing MultiXactId.
     */
    i = 0;
    while i < nmembers {
        if TransactionIdEquals((*members.offset(i as isize)).xid, xid)
            && ((*members.offset(i as isize)).status == status)
        {
            #[cfg(MULTIXACT_DEBUG)]
            elog!(DEBUG2, "Expand: %u is already a member of %u", xid, multi);
            pfree(members.cast::<c_void>());
            return multi;
        }
        i += 1;
    }

    /*
     * Determine which of the members of the MultiXactId are still of
     * interest. This is any running transaction, and also any transaction
     * that grabbed something stronger than just a lock and was committed. (An
     * update that aborted is of no interest here; and having more than one
     * update Xid in a multixact would cause errors elsewhere.)
     *
     * Removing dead members is not just an optimization: freezing of tuples
     * whose Xmax are multis depends on this behavior.
     *
     * Note we have the same race condition here as above: j could be 0 at the
     * end of the loop.
     */
    /* (the int nmembers + 1 is converted to Size by palloc_mul()) */
    newMembers = palloc_array::<MultiXactMember>(nmembers.wrapping_add(1) as Size);

    i = 0;
    j = 0;
    while i < nmembers {
        if TransactionIdIsInProgress((*members.offset(i as isize)).xid)
            || (ISUPDATE_from_mxstatus((*members.offset(i as isize)).status)
                && TransactionIdDidCommit((*members.offset(i as isize)).xid))
        {
            (*newMembers.offset(j as isize)).xid = (*members.offset(i as isize)).xid;
            (*newMembers.offset(j as isize)).status = (*members.offset(i as isize)).status;
            j += 1;
        }
        i += 1;
    }

    (*newMembers.offset(j as isize)).xid = xid;
    (*newMembers.offset(j as isize)).status = status;
    j += 1;
    newMulti = MultiXactIdCreateFromMembers(j, newMembers);

    pfree(members.cast::<c_void>());
    pfree(newMembers.cast::<c_void>());

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "Expand: returning new multi %u", newMulti);

    newMulti
}

/*
 * MultiXactIdIsRunning
 *		Returns whether a MultiXactId is "running".
 *
 * We return true if at least one member of the given MultiXactId is still
 * running.  Note that a "false" result is certain not to change,
 * because it is not legal to add members to an existing MultiXactId.
 *
 * Caller is expected to have verified that the multixact does not come from
 * a pg_upgraded share-locked tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactIdIsRunning(multi: MultiXactId, isLockOnly: bool) -> bool {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactIdIsRunning);
    let mut members: *mut MultiXactMember = null_mut();
    let nmembers: c_int;
    let mut i: c_int;

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "IsRunning %u?", multi);

    /*
     * "false" here means we assume our callers have checked that the given
     * multi cannot possibly come from a pg_upgraded database.
     */
    nmembers = GetMultiXactIdMembers(multi, &raw mut members, false, isLockOnly);

    if nmembers <= 0 {
        #[cfg(MULTIXACT_DEBUG)]
        elog!(DEBUG2, "IsRunning: no members");
        return false;
    }

    /*
     * Checking for myself is cheap compared to looking in shared memory;
     * return true if any live subtransaction of the current top-level
     * transaction is a member.
     *
     * This is not needed for correctness, it's just a fast path.
     */
    i = 0;
    while i < nmembers {
        if TransactionIdIsCurrentTransactionId((*members.offset(i as isize)).xid) {
            #[cfg(MULTIXACT_DEBUG)]
            elog!(DEBUG2, "IsRunning: I (%d) am running!", i);
            pfree(members.cast::<c_void>());
            return true;
        }
        i += 1;
    }

    /*
     * This could be made faster by having another entry point in procarray.c,
     * walking the PGPROC array only once for all the members.  But in most
     * cases nmembers should be small enough that it doesn't much matter.
     */
    i = 0;
    while i < nmembers {
        if TransactionIdIsInProgress((*members.offset(i as isize)).xid) {
            #[cfg(MULTIXACT_DEBUG)]
            elog!(
                DEBUG2,
                "IsRunning: member %d (%u) is running",
                i,
                (*members.offset(i as isize)).xid
            );
            pfree(members.cast::<c_void>());
            return true;
        }
        i += 1;
    }

    pfree(members.cast::<c_void>());

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "IsRunning: %u is not running", multi);

    false
}

/*
 * MultiXactIdSetOldestMember
 *		Save the oldest MultiXactId this transaction could be a member of.
 *
 * We set the OldestMemberMXactId for a given transaction the first time it's
 * going to do some operation that might require a MultiXactId (tuple lock,
 * update or delete).  We need to do this even if we end up using a
 * TransactionId instead of a MultiXactId, because there is a chance that
 * another transaction would add our XID to a MultiXactId.
 *
 * The value to set is the next-to-be-assigned MultiXactId, so this is meant to
 * be called just before doing any such possibly-MultiXactId-able operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactIdSetOldestMember() {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactIdSetOldestMember);
    if !MultiXactIdIsValid(*MyOldestMemberMXactIdSlot()) {
        let nextMXact: MultiXactId;

        /*
         * You might think we don't need to acquire a lock here, since
         * fetching and storing of TransactionIds is probably atomic, but in
         * fact we do: suppose we pick up nextMXact and then lose the CPU for
         * a long time.  Someone else could advance nextMXact, and then
         * another someone else could compute an OldestVisibleMXactId that
         * would be after the value we are going to store when we get control
         * back.  Which would be wrong.
         *
         * Note that a shared lock is sufficient, because it's enough to stop
         * someone from advancing nextMXact; and nobody else could be trying
         * to write to our OldestMember entry, only reading (and we assume
         * storing it is atomic.)
         */
        LWLockAcquire(MultiXactGenLock(), LW_SHARED);

        nextMXact = (*MultiXactState).nextMXact;

        *MyOldestMemberMXactIdSlot() = nextMXact;

        LWLockRelease(MultiXactGenLock());

        #[cfg(MULTIXACT_DEBUG)]
        elog!(
            DEBUG2,
            "MultiXact: setting OldestMember[%d] = %u",
            MyProcNumber,
            nextMXact
        );
    }
}

/*
 * MultiXactIdSetOldestVisible
 *		Save the oldest MultiXactId this transaction considers possibly live.
 *
 * We set the OldestVisibleMXactId for a given transaction the first time
 * it's going to inspect any MultiXactId.  Once we have set this, we are
 * guaranteed that SLRU data for MultiXactIds >= our own OldestVisibleMXactId
 * won't be truncated away.
 *
 * The value to set is the oldest of nextMXact and all the valid per-backend
 * OldestMemberMXactId[] entries.  Because of the locking we do, we can be
 * certain that no subsequent call to MultiXactIdSetOldestMember can set
 * an OldestMemberMXactId[] entry older than what we compute here.  Therefore
 * there is no live transaction, now or later, that can be a member of any
 * MultiXactId older than the OldestVisibleMXactId we compute here.
 */
unsafe fn MultiXactIdSetOldestVisible() {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactIdSetOldestVisible);
    if !MultiXactIdIsValid(*MyOldestVisibleMXactIdSlot()) {
        let mut oldestMXact: MultiXactId;
        let mut i: c_int;

        LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);

        oldestMXact = (*MultiXactState).nextMXact;
        i = 0;
        while i < NumMemberSlots() {
            let thisoldest: MultiXactId = *OldestMemberMXactId.offset(i as isize);

            if MultiXactIdIsValid(thisoldest) && MultiXactIdPrecedes(thisoldest, oldestMXact) {
                oldestMXact = thisoldest;
            }
            i += 1;
        }

        *MyOldestVisibleMXactIdSlot() = oldestMXact;

        LWLockRelease(MultiXactGenLock());

        #[cfg(MULTIXACT_DEBUG)]
        elog!(
            DEBUG2,
            "MultiXact: setting OldestVisible[%d] = %u",
            MyProcNumber,
            oldestMXact
        );
    }
}

/*
 * ReadNextMultiXactId
 *		Return the next MultiXactId to be assigned, but don't allocate it
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadNextMultiXactId() -> MultiXactId {
    let mxid: MultiXactId;

    /* XXX we could presumably do this without a lock. */
    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    mxid = (*MultiXactState).nextMXact;
    LWLockRelease(MultiXactGenLock());

    mxid
}

/*
 * ReadMultiXactIdRange
 *		Get the range of IDs that may still be referenced by a relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadMultiXactIdRange(oldest: *mut MultiXactId, next: *mut MultiXactId) {
    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    *oldest = (*MultiXactState).oldestMultiXactId;
    *next = (*MultiXactState).nextMXact;
    LWLockRelease(MultiXactGenLock());
}

/*
 * MultiXactIdCreateFromMembers
 *		Make a new MultiXactId from the specified set of members
 *
 * Make XLOG, SLRU and cache entries for a new MultiXactId, recording the
 * given TransactionIds as members.  Returns the newly created MultiXactId.
 *
 * NB: the passed members[] array will be sorted in-place.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactIdCreateFromMembers(
    nmembers: c_int,
    members: *mut MultiXactMember,
) -> MultiXactId {
    pg_func!(MultiXactIdCreateFromMembers);
    let mut multi: MultiXactId;
    let mut offset: MultiXactOffset = 0;
    /*
     * uninitialized in the C; zeroed so its padding is deterministic (four
     * bytes between mid and moff reach the WAL record)
     */
    let mut xlrec: xl_multixact_create = zeroed();

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "Create: %s",
        mxid_to_string(InvalidMultiXactId, nmembers, members)
    );

    /*
     * See if the same set of members already exists in our cache; if so, just
     * re-use that MultiXactId.  (Note: it might seem that looking in our
     * cache is insufficient, and we ought to search disk to see if a
     * duplicate definition already exists.  But since we only ever create
     * MultiXacts containing our own XID, in most cases any such MultiXacts
     * were in fact created by us, and so will be in our cache.  There are
     * corner cases where someone else added us to a MultiXact without our
     * knowledge, but it's not worth checking for.)
     */
    multi = mXactCacheGetBySet(nmembers, members);
    if MultiXactIdIsValid(multi) {
        #[cfg(MULTIXACT_DEBUG)]
        elog!(DEBUG2, "Create: in cache!");
        return multi;
    }

    /* Verify that there is a single update Xid among the given members. */
    {
        let mut i: c_int;
        let mut has_update: bool = false;

        i = 0;
        while i < nmembers {
            if ISUPDATE_from_mxstatus((*members.offset(i as isize)).status) {
                if has_update {
                    elog!(
                        ERROR,
                        "new multixact has more than one updating member: %s",
                        mxid_to_string(InvalidMultiXactId, nmembers, members)
                    );
                }
                has_update = true;
            }
            i += 1;
        }
    }

    /* Load the injection point before entering the critical section */
    INJECTION_POINT_LOAD(c"multixact-create-from-members".as_ptr());

    /*
     * Assign the MXID and offsets range to use, and make sure there is space
     * in the OFFSETs and MEMBERs files.  NB: this routine does
     * START_CRIT_SECTION().
     *
     * Note: unlike MultiXactIdCreate and MultiXactIdExpand, we do not check
     * that we've called MultiXactIdSetOldestMember here.  This is because
     * this routine is used in some places to create new MultiXactIds of which
     * the current backend is not a member, notably during freezing of multis
     * in vacuum.  During vacuum, in particular, it would be unacceptable to
     * keep OldestMulti set, in case it runs for long.
     */
    multi = GetNewMultiXactId(nmembers, &raw mut offset);

    INJECTION_POINT_CACHED(c"multixact-create-from-members".as_ptr(), null_mut());

    /*
     * Prevent checkpoints from starting between the WAL record and the update
     * of the OFFSETs and MEMBERs pages.  Otherwise the checkpoint could flush
     * the pages before they hold the new multixact, while recovery after a
     * crash would begin after the WAL record, and the multixact would be lost
     * even though data pages might already refer to it.
     */
    Assert!(((*MyProc).delayChkptFlags & DELAY_CHKPT_START) == 0);
    (*MyProc).delayChkptFlags |= DELAY_CHKPT_START;

    /* Make an XLOG entry describing the new MXID. */
    xlrec.mid = multi;
    xlrec.moff = offset;
    xlrec.nmembers = nmembers;

    /*
     * XXX Note: there's a lot of padding space in MultiXactMember.  We could
     * find a more compact representation of this Xlog record -- perhaps all
     * the status flags in one XLogRecData, then all the xids in another one?
     * Not clear that it's worth the trouble though.
     */
    XLogBeginInsert();
    /* (the size_t SizeOfMultiXactCreate is converted to the uint32 parameter) */
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        SizeOfMultiXactCreate as uint32,
    );
    /* (int * size_t is computed in size_t and converted to the uint32 parameter) */
    XLogRegisterData(
        members.cast::<c_void>(),
        (nmembers as Size).wrapping_mul(size_of::<MultiXactMember>()) as uint32,
    );

    /* (the enum and int constants are converted to RmgrId and uint8) */
    let _ = XLogInsert(RM_MULTIXACT_ID as RmgrId, XLOG_MULTIXACT_CREATE_ID as uint8);

    /* Now enter the information into the OFFSETs and MEMBERs logs */
    RecordNewMultiXact(multi, offset, nmembers, members);

    (*MyProc).delayChkptFlags &= !DELAY_CHKPT_START;

    /* Done with critical section */
    END_CRIT_SECTION();

    /* Store the new MultiXactId in the local cache, too */
    mXactCachePut(multi, nmembers, members);

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "Create: all done");

    multi
}

/*
 * RecordNewMultiXact
 *		Write info about a new multixact into the offsets and members files
 *
 * This is broken out of MultiXactIdCreateFromMembers so that xlog replay can
 * use it.
 */
unsafe fn RecordNewMultiXact(
    multi: MultiXactId,
    mut offset: MultiXactOffset,
    nmembers: c_int,
    members: *mut MultiXactMember,
) {
    let mut pageno: int64;
    let mut prev_pageno: int64;
    let entryno: c_int;
    let mut slotno: c_int;
    let mut offptr: *mut MultiXactOffset;
    let next: MultiXactId;
    let next_pageno: int64;
    let next_entryno: c_int;
    let next_offptr: *mut MultiXactOffset;
    let mut next_offset: MultiXactOffset;
    let mut lock: *mut LWLock;
    let mut prevlock: *mut LWLock = null_mut();

    /* position of this multixid in the offsets SLRU area  */
    pageno = MultiXactIdToOffsetPage(multi);
    entryno = MultiXactIdToOffsetEntry(multi);

    /* position of the next multixid */
    next = NextMultiXactId(multi);
    next_pageno = MultiXactIdToOffsetPage(next);
    next_entryno = MultiXactIdToOffsetEntry(next);

    /*
     * Set the starting offset of this multixid's members.
     *
     * In the common case, it was already set by the previous
     * RecordNewMultiXact call, as this was the next multixid of the previous
     * multixid.  But if multiple backends are generating multixids
     * concurrently, we might race ahead and get called before the previous
     * multixid.
     */
    lock = SimpleLruGetBankLock(MultiXactOffsetCtl(), pageno);
    LWLockAcquire(lock, LW_EXCLUSIVE);

    slotno = SimpleLruReadPage(
        MultiXactOffsetCtl(),
        pageno,
        true,
        (&raw const multi).cast::<c_void>(),
    );
    offptr = *(*(*MultiXactOffsetCtl()).shared)
        .page_buffer
        .offset(slotno as isize) as *mut MultiXactOffset;
    offptr = offptr.offset(entryno as isize);

    if *offptr != offset {
        /* should already be set to the correct value, or not at all */
        Assert!(*offptr == 0);
        *offptr = offset;
        *(*(*MultiXactOffsetCtl()).shared)
            .page_dirty
            .offset(slotno as isize) = true;
    }

    /*
     * Set the next multixid's offset to the end of this multixid's members.
     */
    if next_pageno == pageno {
        next_offptr = offptr.offset(1);
    } else {
        /* must be the first entry on the page */
        Assert!(next_entryno == 0 || next == FirstMultiXactId);

        /* Swap the lock for a lock on the next page */
        LWLockRelease(lock);
        lock = SimpleLruGetBankLock(MultiXactOffsetCtl(), next_pageno);
        LWLockAcquire(lock, LW_EXCLUSIVE);

        slotno = SimpleLruReadPage(
            MultiXactOffsetCtl(),
            next_pageno,
            true,
            (&raw const next).cast::<c_void>(),
        );
        next_offptr = (*(*(*MultiXactOffsetCtl()).shared)
            .page_buffer
            .offset(slotno as isize) as *mut MultiXactOffset)
            .offset(next_entryno as isize);
    }

    /* Like in GetNewMultiXactId(), skip over offset 0 */
    /* (the int nmembers is converted to the uint64 MultiXactOffset) */
    next_offset = offset.wrapping_add(nmembers as MultiXactOffset);
    if next_offset == 0 {
        next_offset = 1;
    }
    if *next_offptr != next_offset {
        /* should already be set to the correct value, or not at all */
        Assert!(*next_offptr == 0);
        *next_offptr = next_offset;
        *(*(*MultiXactOffsetCtl()).shared)
            .page_dirty
            .offset(slotno as isize) = true;
    }

    /* Release MultiXactOffset SLRU lock. */
    LWLockRelease(lock);

    prev_pageno = -1;

    let mut i: c_int = 0;
    while i < nmembers {
        let memberptr: *mut TransactionId;
        let flagsptr: *mut uint32;
        let mut flagsval: uint32;
        let bshift: c_int;
        let flagsoff: c_int;
        let memberoff: c_int;

        Assert!((*members.offset(i as isize)).status <= MultiXactStatusUpdate);

        pageno = MXOffsetToMemberPage(offset);
        memberoff = MXOffsetToMemberOffset(offset);
        flagsoff = MXOffsetToFlagsOffset(offset);
        bshift = MXOffsetToFlagsBitShift(offset);

        if pageno != prev_pageno {
            let slru_read_context = MultiXactMemberSlruReadContext { multi, offset };

            /*
             * MultiXactMember SLRU page is changed so check if this new page
             * fall into the different SLRU bank then release the old bank's
             * lock and acquire lock on the new bank.
             */
            lock = SimpleLruGetBankLock(MultiXactMemberCtl(), pageno);
            if lock != prevlock {
                if !prevlock.is_null() {
                    LWLockRelease(prevlock);
                }

                LWLockAcquire(lock, LW_EXCLUSIVE);
                prevlock = lock;
            }
            slotno = SimpleLruReadPage(
                MultiXactMemberCtl(),
                pageno,
                true,
                (&raw const slru_read_context).cast::<c_void>(),
            );
            prev_pageno = pageno;
        }

        memberptr = (*(*(*MultiXactMemberCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .offset(memberoff as isize) as *mut TransactionId;

        *memberptr = (*members.offset(i as isize)).xid;

        flagsptr = (*(*(*MultiXactMemberCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .offset(flagsoff as isize) as *mut uint32;

        flagsval = *flagsptr;
        /*
         * (the mask is an int, shifted in int; ~ of it is converted to uint32
         * for the &=; the unsigned enum status is shifted in unsigned int)
         */
        flagsval &= !((((1 as c_int) << MXACT_MEMBER_BITS_PER_XACT) - 1) << bshift) as uint32;
        flagsval |= (*members.offset(i as isize)).status << bshift;
        *flagsptr = flagsval;

        *(*(*MultiXactMemberCtl()).shared)
            .page_dirty
            .offset(slotno as isize) = true;

        i += 1;
        offset = offset.wrapping_add(1);
    }

    if !prevlock.is_null() {
        LWLockRelease(prevlock);
    }
}

/*
 * GetNewMultiXactId
 *		Get the next MultiXactId.
 *
 * Also, reserve the needed amount of space in the "members" area.  The
 * starting offset of the reserved space is returned in *offset.
 *
 * This may generate XLOG records for expansion of the offsets and/or members
 * files.  Unfortunately, we have to do that while holding MultiXactGenLock
 * to avoid race conditions --- the XLOG record for zeroing a page must appear
 * before any backend can possibly try to store data in that page!
 *
 * We start a critical section before advancing the shared counters.  The
 * caller must end the critical section after writing SLRU data.
 */
unsafe fn GetNewMultiXactId(nmembers: c_int, offset: *mut MultiXactOffset) -> MultiXactId {
    pg_func!(GetNewMultiXactId);
    let mut result: MultiXactId;
    let nextOffset: MultiXactOffset;

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "GetNew: for %d xids", nmembers);

    /* safety check, we should never get this far in a HS standby */
    if RecoveryInProgress() {
        elog!(ERROR, "cannot assign MultiXactIds during recovery");
    }

    LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);

    /* Assign the MXID */
    result = (*MultiXactState).nextMXact;

    /*----------
     * Check to see if it's safe to assign another MultiXactId.  This protects
     * against catastrophic data loss due to multixact wraparound.  The basic
     * rules are:
     *
     * If we're past multiVacLimit, start trying to force autovacuum cycles.
     * If we're past multiWarnLimit, start issuing warnings.
     * If we're past multiStopLimit, refuse to create new MultiXactIds.
     *
     * Note these are pretty much the same protections in GetNewTransactionId.
     *----------
     */
    if !MultiXactIdPrecedes(result, (*MultiXactState).multiVacLimit) {
        /*
         * For safety's sake, we release MultiXactGenLock while sending
         * signals, warnings, etc.  This is not so much because we care about
         * preserving concurrency in this situation, as to avoid any
         * possibility of deadlock while doing get_database_name(). First,
         * copy all the shared values we'll need in this path.
         */
        let multiWarnLimit: MultiXactId = (*MultiXactState).multiWarnLimit;
        let multiStopLimit: MultiXactId = (*MultiXactState).multiStopLimit;
        let multiWrapLimit: MultiXactId = (*MultiXactState).multiWrapLimit;
        let oldest_datoid: Oid = (*MultiXactState).oldestMultiXactDB;

        LWLockRelease(MultiXactGenLock());

        if IsUnderPostmaster && !MultiXactIdPrecedes(result, multiStopLimit) {
            let oldest_datname: *mut c_char = get_database_name(oldest_datoid);

            /*
             * Immediately kick autovacuum into action as we're already in
             * ERROR territory.
             */
            SendPostmasterSignal(PMSIGNAL_START_AUTOVAC_LAUNCHER);

            /* complain even if that DB has disappeared */
            if !oldest_datname.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!(
                        "database is not accepting commands that assign new MultiXactIds to avoid wraparound data loss in database \"%s\"",
                        oldest_datname
                    ),
                    errhint!(
                        "Execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions."
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!(
                        "database is not accepting commands that assign new MultiXactIds to avoid wraparound data loss in database with OID %u",
                        oldest_datoid
                    ),
                    errhint!(
                        "Execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions."
                    )
                );
            }
        }

        /*
         * To avoid swamping the postmaster with signals, we issue the autovac
         * request only once per 64K multis generated.  This still gives
         * plenty of chances before we get into real trouble.
         */
        /* C: (result % 65536) == 0, the uint32 remainder */
        if IsUnderPostmaster && (result.is_multiple_of(65536) || result == FirstMultiXactId) {
            SendPostmasterSignal(PMSIGNAL_START_AUTOVAC_LAUNCHER);
        }

        if !MultiXactIdPrecedes(result, multiWarnLimit) {
            let oldest_datname: *mut c_char = get_database_name(oldest_datoid);

            /* complain even if that DB has disappeared */
            /*
             * (the uint32 difference is converted to the unsigned long of
             * errmsg_plural(); the detail's quotient is computed in double)
             */
            if !oldest_datname.is_null() {
                ereport!(
                    WARNING,
                    errmsg_plural!(
                        "database \"%s\" must be vacuumed before %u more MultiXactId is used",
                        "database \"%s\" must be vacuumed before %u more MultiXactIds are used",
                        multiWrapLimit.wrapping_sub(result) as c_ulong,
                        oldest_datname,
                        multiWrapLimit.wrapping_sub(result)
                    ),
                    errdetail!(
                        "Approximately %.2f%% of MultiXactId space remains before wraparound.",
                        multiWrapLimit.wrapping_sub(result) as c_double
                            / (MaxMultiXactId / 2) as c_double
                            * 100 as c_double
                    ),
                    errhint!(
                        "Execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions."
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errmsg_plural!(
                        "database with OID %u must be vacuumed before %u more MultiXactId is used",
                        "database with OID %u must be vacuumed before %u more MultiXactIds are used",
                        multiWrapLimit.wrapping_sub(result) as c_ulong,
                        oldest_datoid,
                        multiWrapLimit.wrapping_sub(result)
                    ),
                    errdetail!(
                        "Approximately %.2f%% of MultiXactId space remains before wraparound.",
                        multiWrapLimit.wrapping_sub(result) as c_double
                            / (MaxMultiXactId / 2) as c_double
                            * 100 as c_double
                    ),
                    errhint!(
                        "Execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions."
                    )
                );
            }
        }

        /* Re-acquire lock and start over */
        LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
        result = (*MultiXactState).nextMXact;
    }

    /*
     * Make sure there is room for the next MXID in the file.  Assigning this
     * MXID sets the next MXID's offset already.
     */
    ExtendMultiXactOffset(NextMultiXactId(result));

    /*
     * Reserve the members space, similarly to above.
     */
    nextOffset = (*MultiXactState).nextOffset;

    /*
     * Offsets are 64-bit integers and will never wrap around.  Firstly, it
     * would take an unrealistic amount of time and resources to consume 2^64
     * offsets.  Secondly, multixid creation is WAL-logged, so you would run
     * out of LSNs before reaching offset wraparound.  Nevertheless, check for
     * wraparound as a sanity check.
     */
    /* (the int nmembers is converted to the uint64 MultiXactOffset) */
    if nextOffset.wrapping_add(nmembers as MultiXactOffset) < nextOffset {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("MultiXact members would wrap around")
        );
    }
    *offset = nextOffset;

    ExtendMultiXactMember(nextOffset, nmembers);

    /*
     * Critical section from here until caller has written the data into the
     * just-reserved SLRU space; we don't want to error out with a partly
     * written MultiXact structure.  (In particular, failing to write our
     * start offset after advancing nextMXact would effectively corrupt the
     * previous MultiXact.)
     */
    START_CRIT_SECTION();

    /*
     * Advance counters.  As in GetNewTransactionId(), this must not happen
     * until after file extension has succeeded!
     */
    (*MultiXactState).nextMXact = NextMultiXactId(result);
    /* (the int nmembers is converted to the uint64 MultiXactOffset) */
    (*MultiXactState).nextOffset = (*MultiXactState)
        .nextOffset
        .wrapping_add(nmembers as MultiXactOffset);

    LWLockRelease(MultiXactGenLock());

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "GetNew: returning %u offset %llu", result, *offset);
    result
}

/*
 * GetMultiXactIdMembers
 *		Return the set of MultiXactMembers that make up a MultiXactId
 *
 * Return value is the number of members found, or -1 if there are none,
 * and *members is set to a newly palloc'ed array of members.  It's the
 * caller's responsibility to free it when done with it.
 *
 * from_pgupgrade must be passed as true if and only if only the multixact
 * corresponds to a value from a tuple that was locked in a 9.2-or-older
 * installation and later pg_upgrade'd (that is, the infomask is
 * HEAP_LOCKED_UPGRADED).  In this case, we know for certain that no members
 * can still be running, so we return -1 just like for an empty multixact
 * without any further checking.  It would be wrong to try to resolve such a
 * multixact: either the multixact is within the current valid multixact
 * range, in which case the returned result would be bogus, or outside that
 * range, in which case an error would be raised.
 *
 * In all other cases, the passed multixact must be within the known valid
 * range, that is, greater than or equal to oldestMultiXactId, and less than
 * nextMXact.  Otherwise, an error is raised.
 *
 * isLockOnly must be set to true if caller is certain that the given multi
 * is used only to lock tuples; can be false without loss of correctness,
 * but passing a true means we can return quickly without checking for
 * old updates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMultiXactIdMembers(
    multi: MultiXactId,
    members: *mut *mut MultiXactMember,
    from_pgupgrade: bool,
    isLockOnly: bool,
) -> c_int {
    pg_func!(GetMultiXactIdMembers);
    let mut pageno: int64;
    let mut prev_pageno: int64;
    let mut entryno: c_int;
    let mut slotno: c_int;
    let mut offptr: *mut MultiXactOffset;
    let mut offset: MultiXactOffset;
    let nextMXOffset: MultiXactOffset;
    let mut length: c_int;
    let oldestMXact: MultiXactId;
    let nextMXact: MultiXactId;
    let ptr: *mut MultiXactMember;
    let mut lock: *mut LWLock;

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "GetMembers: asked for %u", multi);

    if !MultiXactIdIsValid(multi) || from_pgupgrade {
        *members = null_mut();
        return -1;
    }

    /* See if the MultiXactId is in the local cache */
    length = mXactCacheGetById(multi, members);
    if length >= 0 {
        #[cfg(MULTIXACT_DEBUG)]
        elog!(
            DEBUG2,
            "GetMembers: found %s in the cache",
            mxid_to_string(multi, length, *members)
        );
        return length;
    }

    /* Set our OldestVisibleMXactId[] entry if we didn't already */
    MultiXactIdSetOldestVisible();

    /*
     * If we know the multi is used only for locking and not for updates, then
     * we can skip checking if the value is older than our oldest visible
     * multi.  It cannot possibly still be running.
     */
    if isLockOnly && MultiXactIdPrecedes(multi, *MyOldestVisibleMXactIdSlot()) {
        #[cfg(MULTIXACT_DEBUG)]
        elog!(DEBUG2, "GetMembers: a locker-only multi is too old");
        *members = null_mut();
        return -1;
    }

    /*
     * We check known limits on MultiXact before resorting to the SLRU area.
     *
     * An ID older than MultiXactState->oldestMultiXactId cannot possibly be
     * useful; it has already been removed, or will be removed shortly, by
     * truncation.  If one is passed, an error is raised.
     *
     * Also, an ID >= nextMXact shouldn't ever be seen here; if it is seen, it
     * implies undetected ID wraparound has occurred.  This raises a hard
     * error.
     *
     * Shared lock is enough here since we aren't modifying any global state.
     * Acquire it just long enough to grab the current counter values.
     */
    LWLockAcquire(MultiXactGenLock(), LW_SHARED);

    oldestMXact = (*MultiXactState).oldestMultiXactId;
    nextMXact = (*MultiXactState).nextMXact;

    LWLockRelease(MultiXactGenLock());

    if MultiXactIdPrecedes(multi, oldestMXact) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!(
                "MultiXactId %u does no longer exist -- apparent wraparound",
                multi
            )
        );
    }

    if !MultiXactIdPrecedes(multi, nextMXact) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!(
                "MultiXactId %u has not been created yet -- apparent wraparound",
                multi
            )
        );
    }

    /*
     * Find out the offset at which we need to start reading MultiXactMembers
     * and the number of members in the multixact.  We determine the latter as
     * the difference between this multixact's starting offset and the next
     * one's.
     */
    pageno = MultiXactIdToOffsetPage(multi);
    entryno = MultiXactIdToOffsetEntry(multi);

    /* Acquire the bank lock for the page we need. */
    lock = SimpleLruGetBankLock(MultiXactOffsetCtl(), pageno);
    LWLockAcquire(lock, LW_EXCLUSIVE);

    /* read this multi's offset */
    slotno = SimpleLruReadPage(
        MultiXactOffsetCtl(),
        pageno,
        true,
        (&raw const multi).cast::<c_void>(),
    );
    offptr = *(*(*MultiXactOffsetCtl()).shared)
        .page_buffer
        .offset(slotno as isize) as *mut MultiXactOffset;
    offptr = offptr.offset(entryno as isize);
    offset = *offptr;

    if offset == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!("MultiXact %u has invalid offset", multi)
        );
    }

    /* read next multi's offset */
    {
        let tmpMXact: MultiXactId;

        /* handle wraparound if needed */
        tmpMXact = NextMultiXactId(multi);

        prev_pageno = pageno;

        pageno = MultiXactIdToOffsetPage(tmpMXact);
        entryno = MultiXactIdToOffsetEntry(tmpMXact);

        if pageno != prev_pageno {
            let newlock: *mut LWLock;

            /*
             * Since we're going to access a different SLRU page, if this page
             * falls under a different bank, release the old bank's lock and
             * acquire the lock of the new bank.
             */
            newlock = SimpleLruGetBankLock(MultiXactOffsetCtl(), pageno);
            if newlock != lock {
                LWLockRelease(lock);
                LWLockAcquire(newlock, LW_EXCLUSIVE);
                lock = newlock;
            }
            slotno = SimpleLruReadPage(
                MultiXactOffsetCtl(),
                pageno,
                true,
                (&raw const tmpMXact).cast::<c_void>(),
            );
        }

        offptr = *(*(*MultiXactOffsetCtl()).shared)
            .page_buffer
            .offset(slotno as isize) as *mut MultiXactOffset;
        offptr = offptr.offset(entryno as isize);
        nextMXOffset = *offptr;
    }

    LWLockRelease(lock);
    lock = null_mut();

    /* Sanity check the next offset */
    if nextMXOffset == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!("MultiXact %u has invalid next offset", multi)
        );
    }
    if nextMXOffset == offset {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "MultiXact %u with offset (%llu) has zero members",
                multi,
                offset
            )
        );
    }
    if nextMXOffset < offset {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "MultiXact %u has offset (%llu) greater than its next offset (%llu)",
                multi,
                offset,
                nextMXOffset
            )
        );
    }
    /* (stdint.h's int INT32_MAX is converted to uint64 for the comparison) */
    if nextMXOffset.wrapping_sub(offset) > int32::MAX as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "MultiXact %u has too many members (%llu)",
                multi,
                nextMXOffset.wrapping_sub(offset)
            )
        );
    }
    /* (the difference, at most INT32_MAX by the test above, is converted to int) */
    length = nextMXOffset.wrapping_sub(offset) as c_int;

    /* read the members */
    /* (int * size_t is computed in size_t) */
    ptr =
        palloc((length as Size).wrapping_mul(size_of::<MultiXactMember>())) as *mut MultiXactMember;
    prev_pageno = -1;
    let mut i: c_int = 0;
    while i < length {
        let xactptr: *mut TransactionId;
        let flagsptr: *mut uint32;
        let flagsoff: c_int;
        let bshift: c_int;
        let memberoff: c_int;

        pageno = MXOffsetToMemberPage(offset);
        memberoff = MXOffsetToMemberOffset(offset);

        if pageno != prev_pageno {
            let slru_read_context = MultiXactMemberSlruReadContext { multi, offset };
            let newlock: *mut LWLock;

            /*
             * Since we're going to access a different SLRU page, if this page
             * falls under a different bank, release the old bank's lock and
             * acquire the lock of the new bank.
             */
            newlock = SimpleLruGetBankLock(MultiXactMemberCtl(), pageno);
            if newlock != lock {
                if !lock.is_null() {
                    LWLockRelease(lock);
                }
                LWLockAcquire(newlock, LW_EXCLUSIVE);
                lock = newlock;
            }
            slotno = SimpleLruReadPage(
                MultiXactMemberCtl(),
                pageno,
                true,
                (&raw const slru_read_context).cast::<c_void>(),
            );
            prev_pageno = pageno;
        }

        xactptr = (*(*(*MultiXactMemberCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .offset(memberoff as isize) as *mut TransactionId;
        Assert!(TransactionIdIsValid(*xactptr));

        flagsoff = MXOffsetToFlagsOffset(offset);
        bshift = MXOffsetToFlagsBitShift(offset);
        flagsptr = (*(*(*MultiXactMemberCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .offset(flagsoff as isize) as *mut uint32;

        (*ptr.offset(i as isize)).xid = *xactptr;
        /* (the uint32 is shifted in uint32; the int mask is converted to uint32) */
        (*ptr.offset(i as isize)).status =
            (*flagsptr >> bshift) & MXACT_MEMBER_XACT_BITMASK as uint32;

        i += 1;
        offset = offset.wrapping_add(1);
    }

    LWLockRelease(lock);

    /*
     * Copy the result into the local cache.
     */
    mXactCachePut(multi, length, ptr);

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "GetMembers: no cache for %s",
        mxid_to_string(multi, length, ptr)
    );
    *members = ptr;
    length
}

/*
 * mxactMemberComparator
 *		qsort comparison function for MultiXactMember
 *
 * We can't use wraparound comparison for XIDs because that does not respect
 * the triangle inequality!  Any old sort order will do.
 */
unsafe extern "C" fn mxactMemberComparator(arg1: *const c_void, arg2: *const c_void) -> c_int {
    let member1: MultiXactMember = *(arg1 as *const MultiXactMember);
    let member2: MultiXactMember = *(arg2 as *const MultiXactMember);

    if member1.xid > member2.xid {
        return 1;
    }
    if member1.xid < member2.xid {
        return -1;
    }
    if member1.status > member2.status {
        return 1;
    }
    if member1.status < member2.status {
        return -1;
    }
    0
}

/*
 * mXactCacheGetBySet
 *		returns a MultiXactId from the cache based on the set of
 *		TransactionIds that compose it, or InvalidMultiXactId if
 *		none matches.
 *
 * This is helpful, for example, if two transactions want to lock a huge
 * table.  By using the cache, the second will use the same MultiXactId
 * for the majority of tuples, thus keeping MultiXactId usage low (saving
 * both I/O and wraparound issues).
 *
 * NB: the passed members array will be sorted in-place.
 */
unsafe fn mXactCacheGetBySet(nmembers: c_int, members: *mut MultiXactMember) -> MultiXactId {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(mXactCacheGetBySet);
    /* uninitialized in the C; dclist_foreach sets both fields */
    let mut iter: dlist_iter = zeroed();

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "CacheGet: looking for %s",
        mxid_to_string(InvalidMultiXactId, nmembers, members)
    );

    /* sort the array so comparison is easy */
    /* (the int nmembers is converted to the size_t parameter) */
    pg_qsort(
        members.cast::<c_void>(),
        nmembers as usize,
        size_of::<MultiXactMember>(),
        Some(mxactMemberComparator),
    );

    dclist_foreach!(iter, &raw mut MXactCache, {
        let entry: *mut mXactCacheEnt = dclist_container!(mXactCacheEnt, node, iter.cur);

        if (*entry).nmembers != nmembers {
            continue;
        }

        /*
         * We assume the cache entries are sorted, and that the unused bits in
         * "status" are zeroed.
         */
        /* (int * size_t is computed in size_t) */
        if memcmp(
            members.cast::<c_void>(),
            (&raw const (*entry).members).cast::<c_void>(),
            (nmembers as Size).wrapping_mul(size_of::<MultiXactMember>()),
        ) == 0
        {
            #[cfg(MULTIXACT_DEBUG)]
            elog!(DEBUG2, "CacheGet: found %u", (*entry).multi);
            dclist_move_head(&raw mut MXactCache, iter.cur);
            return (*entry).multi;
        }
    });

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "CacheGet: not found :-(");
    InvalidMultiXactId
}

/*
 * mXactCacheGetById
 *		returns the composing MultiXactMember set from the cache for a
 *		given MultiXactId, if present.
 *
 * If successful, *xids is set to the address of a palloc'd copy of the
 * MultiXactMember set.  Return value is number of members, or -1 on failure.
 */
unsafe fn mXactCacheGetById(multi: MultiXactId, members: *mut *mut MultiXactMember) -> c_int {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(mXactCacheGetById);
    /* uninitialized in the C; dclist_foreach sets both fields */
    let mut iter: dlist_iter = zeroed();

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "CacheGet: looking for %u", multi);

    dclist_foreach!(iter, &raw mut MXactCache, {
        let entry: *mut mXactCacheEnt = dclist_container!(mXactCacheEnt, node, iter.cur);

        if (*entry).multi == multi {
            let ptr: *mut MultiXactMember;
            let size: Size;

            /* (size_t * int is computed in size_t) */
            size = size_of::<MultiXactMember>().wrapping_mul((*entry).nmembers as Size);
            ptr = palloc(size) as *mut MultiXactMember;

            memcpy(
                ptr.cast::<c_void>(),
                (&raw const (*entry).members).cast::<c_void>(),
                size,
            );

            #[cfg(MULTIXACT_DEBUG)]
            elog!(
                DEBUG2,
                "CacheGet: found %s",
                mxid_to_string(
                    multi,
                    (*entry).nmembers,
                    (&raw mut (*entry).members).cast::<MultiXactMember>()
                )
            );

            /*
             * Note we modify the list while not using a modifiable iterator.
             * This is acceptable only because we exit the iteration
             * immediately afterwards.
             */
            dclist_move_head(&raw mut MXactCache, iter.cur);

            *members = ptr;
            return (*entry).nmembers;
        }
    });

    #[cfg(MULTIXACT_DEBUG)]
    elog!(DEBUG2, "CacheGet: not found");
    -1
}

/*
 * mXactCachePut
 *		Add a new MultiXactId and its composing set into the local cache.
 */
unsafe fn mXactCachePut(multi: MultiXactId, nmembers: c_int, members: *mut MultiXactMember) {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(mXactCachePut);
    let mut entry: *mut mXactCacheEnt;

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "CachePut: storing %s",
        mxid_to_string(multi, nmembers, members)
    );

    if MXactContext.is_null() {
        /* The cache only lives as long as the current transaction */
        #[cfg(MULTIXACT_DEBUG)]
        elog!(DEBUG2, "CachePut: initializing memory context");
        MXactContext = AllocSetContextCreate(
            TopTransactionContext,
            c"MultiXact cache context",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }

    /* (size_t + int * size_t is computed in size_t) */
    entry = MemoryContextAlloc(
        MXactContext,
        offset_of!(mXactCacheEnt, members)
            .wrapping_add((nmembers as Size).wrapping_mul(size_of::<MultiXactMember>())),
    ) as *mut mXactCacheEnt;

    (*entry).multi = multi;
    (*entry).nmembers = nmembers;
    memcpy(
        (&raw mut (*entry).members).cast::<c_void>(),
        members.cast::<c_void>(),
        (nmembers as Size).wrapping_mul(size_of::<MultiXactMember>()),
    );

    /* mXactCacheGetBySet assumes the entries are sorted, so sort them */
    /* (the int nmembers is converted to the size_t parameter) */
    pg_qsort(
        (&raw mut (*entry).members).cast::<c_void>(),
        nmembers as usize,
        size_of::<MultiXactMember>(),
        Some(mxactMemberComparator),
    );

    dclist_push_head(&raw mut MXactCache, &raw mut (*entry).node);
    /* (the int MAX_CACHE_ENTRIES is converted to uint32 for the comparison) */
    if dclist_count(&raw const MXactCache) > MAX_CACHE_ENTRIES as uint32 {
        let node: *mut dlist_node;

        node = dclist_tail_node(&raw mut MXactCache);
        dclist_delete_from(&raw mut MXactCache, node);

        entry = dclist_container!(mXactCacheEnt, node, node);
        #[cfg(MULTIXACT_DEBUG)]
        elog!(DEBUG2, "CachePut: pruning cached multi %u", (*entry).multi);

        pfree(entry.cast::<c_void>());
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mxstatus_to_string(status: MultiXactStatus) -> *mut c_char {
    pg_func!(mxstatus_to_string);
    match status {
        MultiXactStatusForKeyShare => c"keysh".as_ptr() as *mut c_char,
        MultiXactStatusForShare => c"sh".as_ptr() as *mut c_char,
        MultiXactStatusForNoKeyUpdate => c"fornokeyupd".as_ptr() as *mut c_char,
        MultiXactStatusForUpdate => c"forupd".as_ptr() as *mut c_char,
        MultiXactStatusNoKeyUpdate => c"nokeyupd".as_ptr() as *mut c_char,
        MultiXactStatusUpdate => c"upd".as_ptr() as *mut c_char,
        _ => {
            /* (the unsigned enum is passed to %d as an int) */
            elog!(ERROR, "unrecognized multixact status %d", status as c_int);
            /* return ""; */
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mxid_to_string(
    multi: MultiXactId,
    nmembers: c_int,
    members: *mut MultiXactMember,
) -> *mut c_char {
    static mut str: *mut c_char = null_mut();
    /* uninitialized in the C; initStringInfo() fills it */
    let mut buf: StringInfoData = zeroed();
    let mut i: c_int;

    if !str.is_null() {
        pfree(str.cast::<c_void>());
    }

    initStringInfo(&raw mut buf);

    appendStringInfo!(
        &raw mut buf,
        "%u %d[%u (%s)",
        multi,
        nmembers,
        (*members.offset(0)).xid,
        mxstatus_to_string((*members.offset(0)).status)
    );

    i = 1;
    while i < nmembers {
        appendStringInfo!(
            &raw mut buf,
            ", %u (%s)",
            (*members.offset(i as isize)).xid,
            mxstatus_to_string((*members.offset(i as isize)).status)
        );
        i += 1;
    }

    appendStringInfoChar(&raw mut buf, b']' as c_char);
    str = MemoryContextStrdup(TopMemoryContext, buf.data);
    pfree(buf.data.cast::<c_void>());
    str
}

/*
 * AtEOXact_MultiXact
 *		Handle transaction end for MultiXact
 *
 * This is called at top transaction commit or abort (we don't care which).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_MultiXact() {
    /*
     * Reset our OldestMemberMXactId and OldestVisibleMXactId values, both of
     * which should only be valid while within a transaction.
     *
     * We assume that storing a MultiXactId is atomic and so we need not take
     * MultiXactGenLock to do this.
     */
    *MyOldestMemberMXactIdSlot() = InvalidMultiXactId;
    *MyOldestVisibleMXactIdSlot() = InvalidMultiXactId;

    /*
     * Discard the local MultiXactId cache.  Since MXactContext was created as
     * a child of TopTransactionContext, we needn't delete it explicitly.
     */
    MXactContext = null_mut();
    dclist_init(&raw mut MXactCache);
}

/*
 * AtPrepare_MultiXact
 *		Save multixact state at 2PC transaction prepare
 *
 * In this phase, we only store our OldestMemberMXactId value in the two-phase
 * state file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtPrepare_MultiXact() {
    let myOldestMember: MultiXactId = *MyOldestMemberMXactIdSlot();

    if MultiXactIdIsValid(myOldestMember) {
        /* (the int constant and the size_t sizeof are converted to the parameters' types) */
        RegisterTwoPhaseRecord(
            TWOPHASE_RM_MULTIXACT_ID as TwoPhaseRmgrId,
            0,
            (&raw const myOldestMember).cast::<c_void>(),
            size_of::<MultiXactId>() as uint32,
        );
    }
}

/*
 * PostPrepare_MultiXact
 *		Clean up after successful PREPARE TRANSACTION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_MultiXact(fxid: FullTransactionId) {
    let myOldestMember: MultiXactId;

    /*
     * Transfer our OldestMemberMXactId value to the slot reserved for the
     * prepared transaction.
     */
    myOldestMember = *MyOldestMemberMXactIdSlot();
    if MultiXactIdIsValid(myOldestMember) {
        let dummyProcNumber: ProcNumber = TwoPhaseGetDummyProcNumber(fxid, false);

        /*
         * Even though storing MultiXactId is atomic, acquire lock to make
         * sure others see both changes, not just the reset of the slot of the
         * current backend. Using a volatile pointer might suffice, but this
         * isn't a hot spot.
         */
        LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);

        *PreparedXactOldestMemberMXactIdSlot(dummyProcNumber) = myOldestMember;
        *MyOldestMemberMXactIdSlot() = InvalidMultiXactId;

        LWLockRelease(MultiXactGenLock());
    }

    /*
     * We don't need to transfer OldestVisibleMXactId value, because the
     * transaction is not going to be looking at any more multixacts once it's
     * prepared.
     *
     * We assume that storing a MultiXactId is atomic and so we need not take
     * MultiXactGenLock to do this.
     */
    *MyOldestVisibleMXactIdSlot() = InvalidMultiXactId;

    /*
     * Discard the local MultiXactId cache like in AtEOXact_MultiXact.
     */
    MXactContext = null_mut();
    dclist_init(&raw mut MXactCache);
}

/*
 * multixact_twophase_recover
 *		Recover the state of a prepared transaction at startup
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn multixact_twophase_recover(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    let dummyProcNumber: ProcNumber = TwoPhaseGetDummyProcNumber(fxid, false);
    let oldestMember: MultiXactId;

    /*
     * Get the oldest member XID from the state file record, and set it in the
     * OldestMemberMXactId slot reserved for this prepared transaction.
     */
    Assert!(len as usize == size_of::<MultiXactId>());
    oldestMember = *(recdata as *mut MultiXactId);

    *PreparedXactOldestMemberMXactIdSlot(dummyProcNumber) = oldestMember;
}

/*
 * multixact_twophase_postcommit
 *		Similar to AtEOXact_MultiXact but for COMMIT PREPARED
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn multixact_twophase_postcommit(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    let dummyProcNumber: ProcNumber = TwoPhaseGetDummyProcNumber(fxid, true);

    Assert!(len as usize == size_of::<MultiXactId>());

    *PreparedXactOldestMemberMXactIdSlot(dummyProcNumber) = InvalidMultiXactId;
}

/*
 * multixact_twophase_postabort
 *		This is actually just the same as the COMMIT case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multixact_twophase_postabort(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    multixact_twophase_postcommit(fxid, info, recdata, len);
}

/*
 * Register shared memory needs for MultiXact.
 */
#[allow(unused_variables)]
unsafe extern "C" fn MultiXactShmemRequest(arg: *mut c_void) {
    let mut size: Size;

    /*
     * Calculate the size of the MultiXactState struct, and the two
     * per-backend MultiXactId arrays.  They are carved out of the same
     * allocation.
     */
    size = offset_of!(MultiXactStateData, perBackendXactIds);
    /* (the int slot counts are converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(size_of::<MultiXactId>(), NumMemberSlots() as Size),
    );
    size = add_size(
        size,
        mul_size(size_of::<MultiXactId>(), NumVisibleSlots() as Size),
    );
    /* (the Size is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"Shared MultiXact State".as_ptr(),
        size: size as isize,
        ptr: (&raw mut MultiXactState).cast::<*mut c_void>(),
    );

    /* (the enum tranche ids are converted to the int fields) */
    SimpleLruRequest!(
        desc: &raw mut MultiXactOffsetSlruDesc,
        name: c"multixact_offset".as_ptr(),
        Dir: c"pg_multixact/offsets".as_ptr(),
        long_segment_names: false,

        nslots: multixact_offset_buffers,

        sync_handler: SYNC_HANDLER_MULTIXACT_OFFSET,
        PagePrecedes: Some(MultiXactOffsetPagePrecedes),
        errdetail_for_io_error: Some(MultiXactOffsetIoErrorDetail),

        buffer_tranche_id: LWTRANCHE_MULTIXACTOFFSET_BUFFER as c_int,
        bank_tranche_id: LWTRANCHE_MULTIXACTOFFSET_SLRU as c_int,
    );

    SimpleLruRequest!(
        desc: &raw mut MultiXactMemberSlruDesc,
        name: c"multixact_member".as_ptr(),
        Dir: c"pg_multixact/members".as_ptr(),
        long_segment_names: true,

        nslots: multixact_member_buffers,

        sync_handler: SYNC_HANDLER_MULTIXACT_MEMBER,
        PagePrecedes: Some(MultiXactMemberPagePrecedes),
        errdetail_for_io_error: Some(MultiXactMemberIoErrorDetail),

        buffer_tranche_id: LWTRANCHE_MULTIXACTMEMBER_BUFFER as c_int,
        bank_tranche_id: LWTRANCHE_MULTIXACTMEMBER_SLRU as c_int,
    );
}

#[allow(unused_variables)]
unsafe extern "C" fn MultiXactShmemInit(arg: *mut c_void) {
    /* (the size_t MULTIXACT_OFFSETS_PER_PAGE is converted to the int parameter) */
    SlruPagePrecedesUnitTests(MultiXactOffsetCtl(), MULTIXACT_OFFSETS_PER_PAGE as c_int);

    /*
     * members SLRU doesn't call SimpleLruTruncate() or meet criteria for unit
     * tests
     */

    /* Set up array pointers */
    OldestMemberMXactId = (&raw mut (*MultiXactState).perBackendXactIds).cast::<MultiXactId>();
    OldestVisibleMXactId = OldestMemberMXactId.offset(NumMemberSlots() as isize);
}

#[allow(unused_variables)]
unsafe extern "C" fn MultiXactShmemAttach(arg: *mut c_void) {
    /* Set up array pointers */
    OldestMemberMXactId = (&raw mut (*MultiXactState).perBackendXactIds).cast::<MultiXactId>();
    OldestVisibleMXactId = OldestMemberMXactId.offset(NumMemberSlots() as isize);
}

/*
 * GUC check_hook for multixact_offset_buffers
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_multixact_offset_buffers(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    check_slru_buffers(c"multixact_offset_buffers".as_ptr(), newval)
}

/*
 * GUC check_hook for multixact_member_buffers
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_multixact_member_buffers(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    check_slru_buffers(c"multixact_member_buffers".as_ptr(), newval)
}

/*
 * This func must be called ONCE on system install.  It creates the initial
 * MultiXact segments.  (The MultiXacts directories are assumed to have been
 * created by initdb, and MultiXactShmemInit must have been called already.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BootStrapMultiXact() {
    /* Zero the initial pages and flush them to disk */
    SimpleLruZeroAndWritePage(MultiXactOffsetCtl(), 0);
    SimpleLruZeroAndWritePage(MultiXactMemberCtl(), 0);
}

/*
 * This must be called ONCE during postmaster or standalone-backend startup.
 *
 * StartupXLOG has already established nextMXact/nextOffset by calling
 * MultiXactSetNextMXact and/or MultiXactAdvanceNextMXact, and the oldestMulti
 * info from pg_control and/or MultiXactAdvanceOldest, but we haven't yet
 * replayed WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupMultiXact() {
    let multi: MultiXactId = (*MultiXactState).nextMXact;
    let offset: MultiXactOffset = (*MultiXactState).nextOffset;
    let mut pageno: int64;

    /*
     * Initialize offset's idea of the latest page number.
     */
    pageno = MultiXactIdToOffsetPage(multi);
    /* (the int64 page number is converted to the uint64 parameter) */
    pg_atomic_write_u64(
        &raw mut (*(*MultiXactOffsetCtl()).shared).latest_page_number,
        pageno as uint64,
    );

    /*
     * Initialize member's idea of the latest page number.
     */
    pageno = MXOffsetToMemberPage(offset);
    pg_atomic_write_u64(
        &raw mut (*(*MultiXactMemberCtl()).shared).latest_page_number,
        pageno as uint64,
    );
}

/*
 * This must be called ONCE at the end of startup/recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TrimMultiXact() {
    let nextMXact: MultiXactId;
    let offset: MultiXactOffset;
    let oldestMXact: MultiXactId;
    let oldestMXactDB: Oid;
    let mut pageno: int64;
    let entryno: c_int;
    let flagsoff: c_int;

    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    nextMXact = (*MultiXactState).nextMXact;
    offset = (*MultiXactState).nextOffset;
    oldestMXact = (*MultiXactState).oldestMultiXactId;
    oldestMXactDB = (*MultiXactState).oldestMultiXactDB;
    LWLockRelease(MultiXactGenLock());

    /* Clean up offsets state */

    /*
     * (Re-)Initialize our idea of the latest page number for offsets.
     */
    pageno = MultiXactIdToOffsetPage(nextMXact);
    /* (the int64 page number is converted to the uint64 parameter) */
    pg_atomic_write_u64(
        &raw mut (*(*MultiXactOffsetCtl()).shared).latest_page_number,
        pageno as uint64,
    );

    /*
     * Set the offset of nextMXact on the offsets page.  This is normally done
     * in RecordNewMultiXact() of the previous multixact, but let's be sure
     * the next page exists, if the nextMXact was reset with pg_resetwal for
     * example.
     *
     * Zero out the remainder of the page.  See notes in TrimCLOG() for
     * background.  Unlike CLOG, some WAL record covers every pg_multixact
     * SLRU mutation.  Since, also unlike CLOG, we ignore the WAL rule "write
     * xlog before data," nextMXact successors may carry obsolete, nonzero
     * offset values.
     */
    entryno = MultiXactIdToOffsetEntry(nextMXact);
    {
        let slotno: c_int;
        let mut offptr: *mut MultiXactOffset;
        let lock: *mut LWLock = SimpleLruGetBankLock(MultiXactOffsetCtl(), pageno);

        LWLockAcquire(lock, LW_EXCLUSIVE);
        if entryno == 0 || nextMXact == FirstMultiXactId {
            slotno = SimpleLruZeroPage(MultiXactOffsetCtl(), pageno);
        } else {
            slotno = SimpleLruReadPage(
                MultiXactOffsetCtl(),
                pageno,
                true,
                (&raw const nextMXact).cast::<c_void>(),
            );
        }
        offptr = *(*(*MultiXactOffsetCtl()).shared)
            .page_buffer
            .offset(slotno as isize) as *mut MultiXactOffset;
        offptr = offptr.offset(entryno as isize);

        *offptr = offset;
        /*
         * ((entryno + 1) is an int, multiplied in size_t; the int BLCKSZ is
         * converted to size_t, and the difference is a size_t; entryno is
         * below MULTIXACT_OFFSETS_PER_PAGE, so none of it wraps)
         */
        if entryno != 0
            && ((entryno + 1) as Size).wrapping_mul(size_of::<MultiXactOffset>()) != BLCKSZ as Size
        {
            MemSet(
                offptr.offset(1),
                0,
                (BLCKSZ as Size).wrapping_sub(
                    ((entryno + 1) as Size).wrapping_mul(size_of::<MultiXactOffset>()),
                ),
            );
        }

        *(*(*MultiXactOffsetCtl()).shared)
            .page_dirty
            .offset(slotno as isize) = true;
        LWLockRelease(lock);
    }

    /*
     * And the same for members.
     *
     * (Re-)Initialize our idea of the latest page number for members.
     */
    pageno = MXOffsetToMemberPage(offset);
    pg_atomic_write_u64(
        &raw mut (*(*MultiXactMemberCtl()).shared).latest_page_number,
        pageno as uint64,
    );

    /*
     * Zero out the remainder of the current members page.  See notes in
     * TrimCLOG() for motivation.
     */
    flagsoff = MXOffsetToFlagsOffset(offset);
    if flagsoff != 0 {
        let slru_read_context = MultiXactMemberSlruReadContext {
            multi: InvalidMultiXactId,
            offset,
        };
        let slotno: c_int;
        let xidptr: *mut TransactionId;
        let memberoff: c_int;
        let lock: *mut LWLock = SimpleLruGetBankLock(MultiXactMemberCtl(), pageno);

        LWLockAcquire(lock, LW_EXCLUSIVE);
        memberoff = MXOffsetToMemberOffset(offset);
        slotno = SimpleLruReadPage(
            MultiXactMemberCtl(),
            pageno,
            true,
            (&raw const slru_read_context).cast::<c_void>(),
        );
        xidptr = (*(*(*MultiXactMemberCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .offset(memberoff as isize) as *mut TransactionId;

        /* (int - int, below BLCKSZ, converted to Size by MemSet) */
        MemSet(xidptr, 0, (BLCKSZ - memberoff) as Size);

        /*
         * Note: we don't need to zero out the flag bits in the remaining
         * members of the current group, because they are always reset before
         * writing.
         */

        *(*(*MultiXactMemberCtl()).shared)
            .page_dirty
            .offset(slotno as isize) = true;
        LWLockRelease(lock);
    }

    /* signal that we're officially up */
    LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
    (*MultiXactState).finishedStartup = true;
    LWLockRelease(MultiXactGenLock());

    /* Now compute how far away the next multixid wraparound is. */
    SetMultiXactIdLimit(oldestMXact, oldestMXactDB);
}

/*
 * Get the MultiXact data to save in a checkpoint record
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn MultiXactGetCheckptMulti(
    is_shutdown: bool,
    nextMulti: *mut MultiXactId,
    nextMultiOffset: *mut MultiXactOffset,
    oldestMulti: *mut MultiXactId,
    oldestMultiDB: *mut Oid,
) {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactGetCheckptMulti);
    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    *nextMulti = (*MultiXactState).nextMXact;
    *nextMultiOffset = (*MultiXactState).nextOffset;
    *oldestMulti = (*MultiXactState).oldestMultiXactId;
    *oldestMultiDB = (*MultiXactState).oldestMultiXactDB;
    LWLockRelease(MultiXactGenLock());

    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "MultiXact: checkpoint is nextMulti %u, nextOffset %llu, oldestMulti %u in DB %u",
        *nextMulti,
        *nextMultiOffset,
        *oldestMulti,
        *oldestMultiDB
    );
}

/*
 * Perform a checkpoint --- either during shutdown, or on-the-fly
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointMultiXact() {
    /* TRACE_POSTGRESQL_MULTIXACT_CHECKPOINT_START(true); */

    /*
     * Write dirty MultiXact pages to disk.  This may result in sync requests
     * queued for later handling by ProcessSyncRequests(), as part of the
     * checkpoint.
     */
    SimpleLruWriteAll(MultiXactOffsetCtl(), true);
    SimpleLruWriteAll(MultiXactMemberCtl(), true);

    /* TRACE_POSTGRESQL_MULTIXACT_CHECKPOINT_DONE(true); */
}

/*
 * Set the next-to-be-assigned MultiXactId and offset
 *
 * This is used when we can determine the correct next ID/offset exactly
 * from a checkpoint record.  Although this is only called during bootstrap
 * and XLog replay, we take the lock in case any hot-standby backends are
 * examining the values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactSetNextMXact(
    nextMulti: MultiXactId,
    nextMultiOffset: MultiXactOffset,
) {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactSetNextMXact);
    Assert!(MultiXactIdIsValid(nextMulti));
    #[cfg(MULTIXACT_DEBUG)]
    elog!(
        DEBUG2,
        "MultiXact: setting next multi to %u offset %llu",
        nextMulti,
        nextMultiOffset
    );

    LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
    (*MultiXactState).nextMXact = nextMulti;
    (*MultiXactState).nextOffset = nextMultiOffset;
    LWLockRelease(MultiXactGenLock());
}

/*
 * Determine the last safe MultiXactId to allocate given the currently oldest
 * datminmxid (ie, the oldest MultiXactId that might exist in any database
 * of our cluster), and the OID of the (or a) database with that value.
 *
 * This also updates MultiXactState->oldestOffset, by looking up the offset of
 * MultiXactState->oldestMultiXactId.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetMultiXactIdLimit(oldest_datminmxid: MultiXactId, oldest_datoid: Oid) {
    pg_func!(SetMultiXactIdLimit);
    let mut multiVacLimit: MultiXactId;
    let mut multiWarnLimit: MultiXactId;
    let mut multiStopLimit: MultiXactId;
    let mut multiWrapLimit: MultiXactId;
    let curMulti: MultiXactId;

    Assert!(MultiXactIdIsValid(oldest_datminmxid));

    /*
     * We pretend that a wrap will happen halfway through the multixact ID
     * space, but that's not really true, because multixacts wrap differently
     * from transaction IDs.
     */
    multiWrapLimit = oldest_datminmxid.wrapping_add(MaxMultiXactId >> 1);
    if multiWrapLimit < FirstMultiXactId {
        multiWrapLimit = multiWrapLimit.wrapping_add(FirstMultiXactId);
    }

    /*
     * We'll refuse to continue assigning MultiXactIds once we get within 3M
     * multi of data loss.  See SetTransactionIdLimit.
     */
    /* (the int constant is converted to uint32) */
    multiStopLimit = multiWrapLimit.wrapping_sub(3000000 as MultiXactId);
    if multiStopLimit < FirstMultiXactId {
        multiStopLimit = multiStopLimit.wrapping_sub(FirstMultiXactId);
    }

    /*
     * We'll start complaining loudly when we get within 100M multis of data
     * loss.  This is kind of arbitrary, but if you let your gas gauge get
     * down to 5% of full, would you be looking for the next gas station?  We
     * need to be fairly liberal about this number because there are lots of
     * scenarios where most transactions are done by automatic clients that
     * won't pay attention to warnings.  (No, we're not gonna make this
     * configurable.  If you know enough to configure it, you know enough to
     * not get in this kind of trouble in the first place.)
     */
    multiWarnLimit = multiWrapLimit.wrapping_sub(100000000 as MultiXactId);
    if multiWarnLimit < FirstMultiXactId {
        multiWarnLimit = multiWarnLimit.wrapping_sub(FirstMultiXactId);
    }

    /*
     * We'll start trying to force autovacuums when oldest_datminmxid gets to
     * be more than autovacuum_multixact_freeze_max_age mxids old.
     *
     * Note: autovacuum_multixact_freeze_max_age is a PGC_POSTMASTER parameter
     * so that we don't have to worry about dealing with on-the-fly changes in
     * its value.  See SetTransactionIdLimit.
     */
    /* (the int GUC is converted to uint32) */
    multiVacLimit =
        oldest_datminmxid.wrapping_add(autovacuum_multixact_freeze_max_age as MultiXactId);
    if multiVacLimit < FirstMultiXactId {
        multiVacLimit = multiVacLimit.wrapping_add(FirstMultiXactId);
    }

    /* Grab lock for just long enough to set the new limit values */
    LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
    (*MultiXactState).oldestMultiXactId = oldest_datminmxid;
    (*MultiXactState).oldestMultiXactDB = oldest_datoid;
    (*MultiXactState).multiVacLimit = multiVacLimit;
    (*MultiXactState).multiWarnLimit = multiWarnLimit;
    (*MultiXactState).multiStopLimit = multiStopLimit;
    (*MultiXactState).multiWrapLimit = multiWrapLimit;
    curMulti = (*MultiXactState).nextMXact;
    LWLockRelease(MultiXactGenLock());

    /* Log the info */
    ereport!(
        DEBUG1,
        errmsg_internal!(
            "MultiXactId wrap limit is %u, limited by database with OID %u",
            multiWrapLimit,
            oldest_datoid
        )
    );

    /*
     * Computing the actual limits is only possible once the data directory is
     * in a consistent state. There's no need to compute the limits while
     * still replaying WAL - no decisions about new multis are made even
     * though multixact creations might be replayed. So we'll only do further
     * checks after TrimMultiXact() has been called.
     */
    if !(*MultiXactState).finishedStartup {
        return;
    }

    Assert!(!InRecovery);

    /*
     * Offsets are 64-bits wide and never wrap around, so we don't need to
     * consider them for emergency autovacuum purposes.  But now that we're in
     * a consistent state, determine MultiXactState->oldestOffset.  It will be
     * used to adjust the freezing cutoff, to keep the members disk usage in
     * check.
     */
    SetOldestOffset();

    /*
     * If past the autovacuum force point, immediately signal an autovac
     * request.  The reason for this is that autovac only processes one
     * database per invocation.  Once it's finished cleaning up the oldest
     * database, it'll call here, and we'll signal the postmaster to start
     * another iteration immediately if there are still any old databases.
     */
    if MultiXactIdPrecedes(multiVacLimit, curMulti) && IsUnderPostmaster {
        SendPostmasterSignal(PMSIGNAL_START_AUTOVAC_LAUNCHER);
    }

    /* Give an immediate warning if past the wrap warn point */
    if MultiXactIdPrecedes(multiWarnLimit, curMulti) {
        let oldest_datname: *mut c_char;

        /*
         * We can be called when not inside a transaction, for example during
         * StartupXLOG().  In such a case we cannot do database access, so we
         * must just report the oldest DB's OID.
         *
         * Note: it's also possible that get_database_name fails and returns
         * NULL, for example because the database just got dropped.  We'll
         * still warn, even though the warning might now be unnecessary.
         */
        if IsTransactionState() {
            oldest_datname = get_database_name(oldest_datoid);
        } else {
            oldest_datname = null_mut();
        }

        /*
         * (the uint32 difference is converted to the unsigned long of
         * errmsg_plural(); the detail's quotient is computed in double)
         */
        if !oldest_datname.is_null() {
            ereport!(
                WARNING,
                errmsg_plural!(
                    "database \"%s\" must be vacuumed before %u more MultiXactId is used",
                    "database \"%s\" must be vacuumed before %u more MultiXactIds are used",
                    multiWrapLimit.wrapping_sub(curMulti) as c_ulong,
                    oldest_datname,
                    multiWrapLimit.wrapping_sub(curMulti)
                ),
                errdetail!(
                    "Approximately %.2f%% of MultiXactId space remains before wraparound.",
                    multiWrapLimit.wrapping_sub(curMulti) as c_double
                        / (MaxMultiXactId / 2) as c_double
                        * 100 as c_double
                ),
                errhint!(
                    "To avoid MultiXactId assignment failures, execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions."
                )
            );
        } else {
            ereport!(
                WARNING,
                errmsg_plural!(
                    "database with OID %u must be vacuumed before %u more MultiXactId is used",
                    "database with OID %u must be vacuumed before %u more MultiXactIds are used",
                    multiWrapLimit.wrapping_sub(curMulti) as c_ulong,
                    oldest_datoid,
                    multiWrapLimit.wrapping_sub(curMulti)
                ),
                errdetail!(
                    "Approximately %.2f%% of MultiXactId space remains before wraparound.",
                    multiWrapLimit.wrapping_sub(curMulti) as c_double
                        / (MaxMultiXactId / 2) as c_double
                        * 100 as c_double
                ),
                errhint!(
                    "To avoid MultiXactId assignment failures, execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions."
                )
            );
        }
    }
}

/*
 * Ensure the next-to-be-assigned MultiXactId is at least minMulti,
 * and similarly nextOffset is at least minMultiOffset.
 *
 * This is used when we can determine minimum safe values from an XLog
 * record (either an on-line checkpoint or an mxact creation log entry).
 * Although this is only called during XLog replay, we take the lock in case
 * any hot-standby backends are examining the values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactAdvanceNextMXact(
    minMulti: MultiXactId,
    minMultiOffset: MultiXactOffset,
) {
    #[cfg(MULTIXACT_DEBUG)]
    pg_func!(MultiXactAdvanceNextMXact);
    Assert!(MultiXactIdIsValid(minMulti));

    LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
    if MultiXactIdPrecedes((*MultiXactState).nextMXact, minMulti) {
        #[cfg(MULTIXACT_DEBUG)]
        elog!(DEBUG2, "MultiXact: setting next multi to %u", minMulti);
        (*MultiXactState).nextMXact = minMulti;
    }
    if (*MultiXactState).nextOffset < minMultiOffset {
        #[cfg(MULTIXACT_DEBUG)]
        elog!(
            DEBUG2,
            "MultiXact: setting next offset to %llu",
            minMultiOffset
        );
        (*MultiXactState).nextOffset = minMultiOffset;
    }
    LWLockRelease(MultiXactGenLock());
}

/*
 * Update our oldestMultiXactId value, but only if it's more recent than what
 * we had.
 *
 * This may only be called during WAL replay.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactAdvanceOldest(oldestMulti: MultiXactId, oldestMultiDB: Oid) {
    Assert!(InRecovery);

    if MultiXactIdPrecedes((*MultiXactState).oldestMultiXactId, oldestMulti) {
        SetMultiXactIdLimit(oldestMulti, oldestMultiDB);
    }
}

/*
 * Make sure that MultiXactOffset has room for a newly-allocated MultiXactId.
 *
 * NB: this is called while holding MultiXactGenLock.  We want it to be very
 * fast most of the time; even when it's not so fast, no actual I/O need
 * happen unless we're forced to write out a dirty log or xlog page to make
 * room in shared memory.
 */
unsafe fn ExtendMultiXactOffset(multi: MultiXactId) {
    let pageno: int64;
    let lock: *mut LWLock;

    /*
     * No work except at first MultiXactId of a page.  But beware: just after
     * wraparound, the first MultiXactId of page zero is FirstMultiXactId.
     */
    if MultiXactIdToOffsetEntry(multi) != 0 && multi != FirstMultiXactId {
        return;
    }

    pageno = MultiXactIdToOffsetPage(multi);
    lock = SimpleLruGetBankLock(MultiXactOffsetCtl(), pageno);

    LWLockAcquire(lock, LW_EXCLUSIVE);

    /* Zero the page and make a WAL entry about it */
    SimpleLruZeroPage(MultiXactOffsetCtl(), pageno);
    /* (the enum and int constants are converted to RmgrId and uint8) */
    XLogSimpleInsertInt64(
        RM_MULTIXACT_ID as RmgrId,
        XLOG_MULTIXACT_ZERO_OFF_PAGE as uint8,
        pageno,
    );

    LWLockRelease(lock);
}

/*
 * Make sure that MultiXactMember has room for the members of a newly-
 * allocated MultiXactId.
 *
 * Like the above routine, this is called while holding MultiXactGenLock;
 * same comments apply.
 */
unsafe fn ExtendMultiXactMember(mut offset: MultiXactOffset, mut nmembers: c_int) {
    /*
     * It's possible that the members span more than one page of the members
     * file, so we loop to ensure we consider each page.  The coding is not
     * optimal if the members span several pages, but that seems unusual
     * enough to not worry much about.
     */
    while nmembers > 0 {
        let flagsoff: c_int;
        let flagsbit: c_int;
        let difference: uint32;

        /*
         * Only zero when at first entry of a page.
         */
        flagsoff = MXOffsetToFlagsOffset(offset);
        flagsbit = MXOffsetToFlagsBitShift(offset);
        if flagsoff == 0 && flagsbit == 0 {
            let pageno: int64;
            let lock: *mut LWLock;

            pageno = MXOffsetToMemberPage(offset);
            lock = SimpleLruGetBankLock(MultiXactMemberCtl(), pageno);

            LWLockAcquire(lock, LW_EXCLUSIVE);

            /* Zero the page and make a WAL entry about it */
            SimpleLruZeroPage(MultiXactMemberCtl(), pageno);
            /* (the enum and int constants are converted to RmgrId and uint8) */
            XLogSimpleInsertInt64(
                RM_MULTIXACT_ID as RmgrId,
                XLOG_MULTIXACT_ZERO_MEM_PAGE as uint8,
                pageno,
            );

            LWLockRelease(lock);
        }

        /* Compute the number of items till end of current page. */
        /*
         * (size_t - uint64 % size_t is computed in the 64-bit unsigned type,
         * at most MULTIXACT_MEMBERS_PER_PAGE, and converted to uint32)
         */
        difference = (MULTIXACT_MEMBERS_PER_PAGE as uint64)
            .wrapping_sub(offset % MULTIXACT_MEMBERS_PER_PAGE as uint64)
            as uint32;

        /*
         * Advance to next page.  OK if nmembers goes negative.
         */
        /* (int -= uint32 is computed in uint32 and converted back to int) */
        nmembers = (nmembers as uint32).wrapping_sub(difference) as c_int;
        offset = offset.wrapping_add(difference as MultiXactOffset);
    }
}

/*
 * GetOldestMultiXactId
 *
 * Return the oldest MultiXactId that's still possibly still seen as live by
 * any running transaction.  Older ones might still exist on disk, but they no
 * longer have any running member transaction.
 *
 * It's not safe to truncate MultiXact SLRU segments on the value returned by
 * this function; however, it can be set as the new relminmxid for any table
 * that VACUUM knows has no remaining MXIDs < the same value.  It is only safe
 * to truncate SLRUs when no table can possibly still have a referencing MXID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestMultiXactId() -> MultiXactId {
    let mut oldestMXact: MultiXactId;

    /*
     * This is the oldest valid value among all the OldestMemberMXactId[] and
     * OldestVisibleMXactId[] entries, or nextMXact if none are valid.
     */
    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    oldestMXact = (*MultiXactState).nextMXact;
    let mut i: c_int = 0;
    while i < NumMemberSlots() {
        let thisoldest: MultiXactId;

        thisoldest = *OldestMemberMXactId.offset(i as isize);
        if MultiXactIdIsValid(thisoldest) && MultiXactIdPrecedes(thisoldest, oldestMXact) {
            oldestMXact = thisoldest;
        }
        i += 1;
    }
    let mut i: c_int = 0;
    while i < NumVisibleSlots() {
        let thisoldest: MultiXactId;

        thisoldest = *OldestVisibleMXactId.offset(i as isize);
        if MultiXactIdIsValid(thisoldest) && MultiXactIdPrecedes(thisoldest, oldestMXact) {
            oldestMXact = thisoldest;
        }
        i += 1;
    }

    LWLockRelease(MultiXactGenLock());

    oldestMXact
}

/*
 * Calculate the oldest member offset and install it in MultiXactState, where
 * it can be used to adjust multixid freezing cutoffs.
 */
unsafe fn SetOldestOffset() {
    pg_func!(SetOldestOffset);
    let oldestMultiXactId: MultiXactId;
    let nextMXact: MultiXactId;
    let mut oldestOffset: MultiXactOffset = 0; /* placate compiler */
    let nextOffset: MultiXactOffset;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut oldestOffsetKnown: bool = false;

    /*
     * NB: Have to prevent concurrent truncation, we might otherwise try to
     * lookup an oldestMulti that's concurrently getting truncated away.
     */
    LWLockAcquire(MultiXactTruncationLock(), LW_SHARED);

    /* Read relevant fields from shared memory. */
    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    oldestMultiXactId = (*MultiXactState).oldestMultiXactId;
    nextMXact = (*MultiXactState).nextMXact;
    nextOffset = (*MultiXactState).nextOffset;
    Assert!((*MultiXactState).finishedStartup);
    LWLockRelease(MultiXactGenLock());

    /*
     * Determine the offset of the oldest multixact.  Normally, we can read
     * the offset from the multixact itself, but there's an important special
     * case: if there are no multixacts in existence at all, oldestMXact
     * obviously can't point to one.  It will instead point to the multixact
     * ID that will be assigned the next time one is needed.
     */
    if oldestMultiXactId == nextMXact {
        /*
         * When the next multixact gets created, it will be stored at the next
         * offset.
         */
        oldestOffset = nextOffset;
        oldestOffsetKnown = true;
    } else {
        /*
         * Look up the offset at which the oldest existing multixact's members
         * are stored.  If we cannot find it, be careful not to fail, and
         * leave oldestOffset unchanged.  oldestOffset is initialized to zero
         * at system startup, which prevents truncating members until a proper
         * value is calculated.
         *
         * (We had bugs in early releases of PostgreSQL 9.3.X and 9.4.X where
         * the supposedly-earliest multixact might not really exist.  Those
         * should be long gone by now, so this should not fail, but let's
         * still be defensive.)
         */
        oldestOffsetKnown = find_multixact_start(oldestMultiXactId, &raw mut oldestOffset);

        if oldestOffsetKnown {
            ereport!(
                DEBUG1,
                errmsg_internal!("oldest MultiXactId member is at offset %llu", oldestOffset)
            );
        } else {
            ereport!(
                LOG,
                errmsg!(
                    "MultiXact member truncation is disabled because oldest checkpointed MultiXact %u does not exist on disk",
                    oldestMultiXactId
                )
            );
        }
    }

    LWLockRelease(MultiXactTruncationLock());

    /* Install the computed value */
    if oldestOffsetKnown {
        LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
        (*MultiXactState).oldestOffset = oldestOffset;
        LWLockRelease(MultiXactGenLock());
    }
}

/*
 * Find the starting offset of the given MultiXactId.
 *
 * Returns false if the file containing the multi does not exist on disk.
 * Otherwise, returns true and sets *result to the starting member offset.
 *
 * This function does not prevent concurrent truncation, so if that's
 * required, the caller has to protect against that.
 */
unsafe fn find_multixact_start(multi: MultiXactId, result: *mut MultiXactOffset) -> bool {
    let offset: MultiXactOffset;
    let pageno: int64;
    let entryno: c_int;
    let slotno: c_int;
    let mut offptr: *mut MultiXactOffset;

    Assert!((*MultiXactState).finishedStartup);

    pageno = MultiXactIdToOffsetPage(multi);
    entryno = MultiXactIdToOffsetEntry(multi);

    /*
     * Write out dirty data, so PhysicalPageExists can work correctly.
     */
    SimpleLruWriteAll(MultiXactOffsetCtl(), true);
    SimpleLruWriteAll(MultiXactMemberCtl(), true);

    if !SimpleLruDoesPhysicalPageExist(MultiXactOffsetCtl(), pageno) {
        return false;
    }

    /* lock is acquired by SimpleLruReadPage_ReadOnly */
    slotno = SimpleLruReadPage_ReadOnly(
        MultiXactOffsetCtl(),
        pageno,
        (&raw const multi).cast::<c_void>(),
    );
    offptr = *(*(*MultiXactOffsetCtl()).shared)
        .page_buffer
        .offset(slotno as isize) as *mut MultiXactOffset;
    offptr = offptr.offset(entryno as isize);
    offset = *offptr;
    LWLockRelease(SimpleLruGetBankLock(MultiXactOffsetCtl(), pageno));

    *result = offset;
    true
}

/*
 * GetMultiXactInfo
 *
 * Returns information about the current MultiXact state, as of:
 * multixacts: Number of MultiXacts (nextMultiXactId - oldestMultiXactId)
 * nextOffset: Next-to-be-assigned offset
 * oldestMultiXactId: Oldest MultiXact ID still in use
 * oldestOffset: Oldest offset still in use
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMultiXactInfo(
    multixacts: *mut uint32,
    nextOffset: *mut MultiXactOffset,
    oldestMultiXactId: *mut MultiXactId,
    oldestOffset: *mut MultiXactOffset,
) {
    let nextMultiXactId: MultiXactId;

    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    *nextOffset = (*MultiXactState).nextOffset;
    *oldestMultiXactId = (*MultiXactState).oldestMultiXactId;
    nextMultiXactId = (*MultiXactState).nextMXact;
    *oldestOffset = (*MultiXactState).oldestOffset;
    LWLockRelease(MultiXactGenLock());

    *multixacts = nextMultiXactId.wrapping_sub(*oldestMultiXactId);
}

/*
 * Multixact members can be removed once the multixacts that refer to them
 * are older than every datminmxid.  autovacuum_multixact_freeze_max_age and
 * vacuum_multixact_freeze_table_age work together to make sure we never have
 * too many multixacts; we hope that, at least under normal circumstances,
 * this will also be sufficient to keep us from using too many offsets.
 * However, if the average multixact has many members, we might accumulate a
 * large amount of members, consuming disk space, while still using few enough
 * multixids that the multixid limits fail to trigger relminmxid advancement
 * by VACUUM.
 *
 * To prevent that, if the members space usage exceeds a threshold
 * (MULTIXACT_MEMBER_LOW_THRESHOLD), we effectively reduce
 * autovacuum_multixact_freeze_max_age to a value just less than the number of
 * multixacts in use.  We hope that this will quickly trigger autovacuuming on
 * the table or tables with the oldest relminmxid, thus allowing datminmxid
 * values to advance and removing some members.
 *
 * As the amount of the member space in use grows, we become more aggressive
 * in clamping this value.  That not only causes autovacuum to ramp up, but
 * also makes any manual vacuums the user issues more aggressive.  This
 * happens because vacuum_get_cutoffs() will clamp the freeze table and the
 * minimum freeze age cutoffs based on the effective
 * autovacuum_multixact_freeze_max_age this function returns.  At the extreme,
 * when the members usage reaches MULTIXACT_MEMBER_HIGH_THRESHOLD, we clamp
 * freeze_max_age to zero, and every vacuum of any table will freeze every
 * multixact.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiXactMemberFreezeThreshold() -> c_int {
    let mut multixacts: uint32 = 0;
    let victim_multixacts: uint32;
    let fraction: c_double;
    let result: c_int;
    let mut oldestMultiXactId: MultiXactId = 0;
    let mut oldestOffset: MultiXactOffset = 0;
    let mut nextOffset: MultiXactOffset = 0;
    let members: uint64;

    /* Read the current offsets and multixact usage. */
    GetMultiXactInfo(
        &raw mut multixacts,
        &raw mut nextOffset,
        &raw mut oldestMultiXactId,
        &raw mut oldestOffset,
    );
    members = nextOffset.wrapping_sub(oldestOffset);

    /* If member space utilization is low, no special action is required. */
    if members <= MULTIXACT_MEMBER_LOW_THRESHOLD {
        return autovacuum_multixact_freeze_max_age;
    }

    /*
     * Compute a target for relminmxid advancement.  The number of multixacts
     * we try to eliminate from the system is based on how far we are past
     * MULTIXACT_MEMBER_LOW_THRESHOLD.
     *
     * The way this formula works is that when members is exactly at the low
     * threshold, fraction = 0.0, and we set freeze_max_age equal to
     * mxid_age(oldestMultiXactId).  As members grows further, towards the
     * high threshold, fraction grows linearly from 0.0 to 1.0, and the result
     * shrinks from mxid_age(oldestMultiXactId) to 0.  Beyond the high
     * threshold, fraction > 1.0 and the result is clamped to 0.
     */
    /* (both differences are computed in uint64 and converted to double) */
    fraction = members.wrapping_sub(MULTIXACT_MEMBER_LOW_THRESHOLD) as c_double
        / MULTIXACT_MEMBER_HIGH_THRESHOLD.wrapping_sub(MULTIXACT_MEMBER_LOW_THRESHOLD) as c_double;

    /* fraction could be > 1.0, but lowest possible freeze age is zero */
    if fraction >= 1.0 {
        return 0;
    }

    /*
     * (multixacts is converted to double for the product, which is converted
     * back to uint32; fraction is in [0, 1) here, so the product is in
     * [0, multixacts) and the conversion is defined)
     */
    victim_multixacts = (multixacts as c_double * fraction) as uint32;
    /*
     * (the uint32 difference, victim_multixacts being at most multixacts,
     * is converted to int; above INT_MAX it wraps, as the C's conversion does)
     */
    result = multixacts.wrapping_sub(victim_multixacts) as c_int;

    /*
     * Clamp to autovacuum_multixact_freeze_max_age, so that we never make
     * autovacuum less aggressive than it would otherwise be.
     */
    Min(result, autovacuum_multixact_freeze_max_age)
}

/*
 * Delete members segments older than newOldestOffset
 */
unsafe fn PerformMembersTruncation(newOldestOffset: MultiXactOffset) {
    /*
     * We step back one entry to avoid passing a cutoff page that hasn't been
     * created yet in the rare case that oldestOffset would be the first item
     * on a page and oldestOffset == nextOffset.  In that case, if we didn't
     * subtract one, we'd trigger SimpleLruTruncate's wraparound detection.
     */
    if newOldestOffset <= 1 {
        return;
    }
    SimpleLruTruncate(
        MultiXactMemberCtl(),
        MXOffsetToMemberPage(newOldestOffset.wrapping_sub(1)),
    );
}

/*
 * Delete offsets segments older than newOldestMulti
 */
unsafe fn PerformOffsetsTruncation(newOldestMulti: MultiXactId) {
    /*
     * Like in PerformMembersTruncation(), step back one entry to avoid
     * passing a cutoff page that hasn't been created yet.
     */
    SimpleLruTruncate(
        MultiXactOffsetCtl(),
        MultiXactIdToOffsetPage(PreviousMultiXactId(newOldestMulti)),
    );
}

/*
 * Remove all MultiXactOffset and MultiXactMember segments before the oldest
 * ones still of interest.
 *
 * This is only called on a primary as part of vacuum (via
 * vac_truncate_clog()). During recovery truncation is done by replaying
 * truncation WAL records logged here.
 *
 * newOldestMulti is the oldest currently required multixact, newOldestMultiDB
 * is one of the databases preventing newOldestMulti from increasing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TruncateMultiXact(newOldestMulti: MultiXactId, newOldestMultiDB: Oid) {
    pg_func!(TruncateMultiXact);
    let oldestMulti: MultiXactId;
    let nextMulti: MultiXactId;
    let mut newOldestOffset: MultiXactOffset = 0;
    let nextOffset: MultiXactOffset;

    Assert!(!RecoveryInProgress());
    Assert!((*MultiXactState).finishedStartup);
    Assert!(MultiXactIdIsValid(newOldestMulti));

    /*
     * We can only allow one truncation to happen at once. Otherwise parts of
     * members might vanish while we're doing lookups or similar. There's no
     * need to have an interlock with creating new multis or such, since those
     * are constrained by the limits (which only grow, never shrink).
     */
    LWLockAcquire(MultiXactTruncationLock(), LW_EXCLUSIVE);

    LWLockAcquire(MultiXactGenLock(), LW_SHARED);
    nextMulti = (*MultiXactState).nextMXact;
    nextOffset = (*MultiXactState).nextOffset;
    oldestMulti = (*MultiXactState).oldestMultiXactId;
    LWLockRelease(MultiXactGenLock());

    /*
     * Make sure to only attempt truncation if there's values to truncate
     * away. In normal processing values shouldn't go backwards, but there's
     * some corner cases (due to bugs) where that's possible.
     */
    if MultiXactIdPrecedesOrEquals(newOldestMulti, oldestMulti) {
        LWLockRelease(MultiXactTruncationLock());
        return;
    }

    /*
     * Compute up to where to truncate MultiXactMember. Lookup the
     * corresponding member offset for newOldestMulti for that.
     */
    if newOldestMulti == nextMulti {
        /* there are NO MultiXacts */
        newOldestOffset = nextOffset;
    } else if !find_multixact_start(newOldestMulti, &raw mut newOldestOffset) {
        ereport!(
            LOG,
            errmsg!(
                "cannot truncate up to MultiXact %u because it does not exist on disk, skipping truncation",
                newOldestMulti
            )
        );
        LWLockRelease(MultiXactTruncationLock());
        return;
    }

    /*
     * On crash, MultiXactIdCreateFromMembers() can leave behind multixids
     * that were not yet written out and hence have zero offset on disk. If
     * such a multixid becomes oldestMulti, we won't be able to look up its
     * offset. That should be rare, so we don't try to do anything smart about
     * it. Just skip the truncation, and hope that by the next truncation
     * attempt, oldestMulti has advanced to a valid multixid.
     */
    if newOldestOffset == 0 {
        ereport!(
            LOG,
            errmsg!(
                "cannot truncate up to MultiXact %u because it has invalid offset, skipping truncation",
                newOldestMulti
            )
        );
        LWLockRelease(MultiXactTruncationLock());
        return;
    }

    /* (the int64 segment numbers are passed to the unsigned PRIx64 conversion) */
    elog!(
        DEBUG1,
        "performing multixact truncation: oldestMulti %u (offsets segment %llx), oldestOffset %llu (members segment %llx)",
        newOldestMulti,
        MultiXactIdToOffsetSegment(newOldestMulti) as uint64,
        newOldestOffset,
        MXOffsetToMemberSegment(newOldestOffset) as uint64
    );

    /*
     * Do truncation, and the WAL logging of the truncation, in a critical
     * section. That way offsets/members cannot get out of sync anymore, i.e.
     * once consistent the newOldestMulti will always exist in members, even
     * if we crashed in the wrong moment.
     */
    START_CRIT_SECTION();

    /*
     * Prevent checkpoints from being scheduled concurrently. This is critical
     * because otherwise a truncation record might not be replayed after a
     * crash/basebackup, even though the state of the data directory would
     * require it.
     */
    Assert!(((*MyProc).delayChkptFlags & DELAY_CHKPT_START) == 0);
    (*MyProc).delayChkptFlags |= DELAY_CHKPT_START;

    /* WAL log truncation */
    WriteMTruncateXlogRec(newOldestMultiDB, newOldestMulti, newOldestOffset);

    /*
     * Update in-memory limits before performing the truncation, while inside
     * the critical section: Have to do it before truncation, to prevent
     * concurrent lookups of those values. Has to be inside the critical
     * section as otherwise a future call to this function would error out,
     * while looking up the oldest member in offsets, if our caller crashes
     * before updating the limits.
     */
    LWLockAcquire(MultiXactGenLock(), LW_EXCLUSIVE);
    (*MultiXactState).oldestMultiXactId = newOldestMulti;
    (*MultiXactState).oldestMultiXactDB = newOldestMultiDB;
    (*MultiXactState).oldestOffset = newOldestOffset;
    LWLockRelease(MultiXactGenLock());

    /* First truncate members */
    PerformMembersTruncation(newOldestOffset);

    /* Then offsets */
    PerformOffsetsTruncation(newOldestMulti);

    (*MyProc).delayChkptFlags &= !DELAY_CHKPT_START;

    END_CRIT_SECTION();
    LWLockRelease(MultiXactTruncationLock());
}

/*
 * Decide whether a MultiXactOffset page number is "older" for truncation
 * purposes.  Analogous to CLOGPagePrecedes().
 *
 * Offsetting the values is optional, because MultiXactIdPrecedes() has
 * translational symmetry.
 */
/*
 * Each product is computed in size_t (the page truncated to uint32, then
 * converted, times the size_t MULTIXACT_OFFSETS_PER_PAGE: below 2^42) and
 * truncated to the MultiXactId on assignment; the additions wrap in uint32
 * as in the C.  `multi2 + MULTIXACT_OFFSETS_PER_PAGE - 1` is computed in
 * size_t (below 2^33) and converted to the MultiXactId parameter.
 */
unsafe extern "C" fn MultiXactOffsetPagePrecedes(page1: int64, page2: int64) -> bool {
    let mut multi1: MultiXactId;
    let mut multi2: MultiXactId;

    multi1 =
        ((page1 as MultiXactId) as Size).wrapping_mul(MULTIXACT_OFFSETS_PER_PAGE) as MultiXactId;
    multi1 = multi1.wrapping_add(FirstMultiXactId + 1);
    multi2 =
        ((page2 as MultiXactId) as Size).wrapping_mul(MULTIXACT_OFFSETS_PER_PAGE) as MultiXactId;
    multi2 = multi2.wrapping_add(FirstMultiXactId + 1);

    MultiXactIdPrecedes(multi1, multi2)
        && MultiXactIdPrecedes(
            multi1,
            (multi2 as Size)
                .wrapping_add(MULTIXACT_OFFSETS_PER_PAGE)
                .wrapping_sub(1) as MultiXactId,
        )
}

/*
 * Decide whether a MultiXactMember page number is "older" for truncation
 * purposes.  There is no "invalid offset number" and members never wrap
 * around, so use the numbers verbatim.
 */
unsafe extern "C" fn MultiXactMemberPagePrecedes(page1: int64, page2: int64) -> bool {
    page1 < page2
}

unsafe extern "C" fn MultiXactOffsetIoErrorDetail(opaque_data: *const c_void) -> c_int {
    let multixid: MultiXactId = *(opaque_data as *const MultiXactId);

    errdetail!("Could not access offset of multixact %u.", multixid)
}

unsafe extern "C" fn MultiXactMemberIoErrorDetail(opaque_data: *const c_void) -> c_int {
    let context: *const MultiXactMemberSlruReadContext =
        opaque_data as *const MultiXactMemberSlruReadContext;

    if MultiXactIdIsValid((*context).multi) {
        errdetail!(
            "Could not access member of multixact %u at offset %llu.",
            (*context).multi,
            (*context).offset
        )
    } else {
        errdetail!(
            "Could not access multixact member at offset %llu.",
            (*context).offset
        )
    }
}

/*
 * Write a TRUNCATE xlog record
 *
 * We must flush the xlog record to disk before returning --- see notes in
 * TruncateCLOG().
 */
unsafe fn WriteMTruncateXlogRec(
    oldestMultiDB: Oid,
    oldestMulti: MultiXactId,
    oldestOffset: MultiXactOffset,
) {
    let recptr: XLogRecPtr;
    /* uninitialized in the C; every byte is assigned below (no padding) */
    let mut xlrec = MaybeUninit::<xl_multixact_truncate>::uninit();

    (*xlrec.as_mut_ptr()).oldestMultiDB = oldestMultiDB;
    (*xlrec.as_mut_ptr()).oldestMulti = oldestMulti;
    (*xlrec.as_mut_ptr()).oldestOffset = oldestOffset;

    XLogBeginInsert();
    /* (the size_t SizeOfMultiXactTruncate is converted to the uint32 parameter) */
    XLogRegisterData(
        xlrec.as_ptr().cast::<c_void>(),
        SizeOfMultiXactTruncate as uint32,
    );
    /* (the enum and int constants are converted to RmgrId and uint8) */
    recptr = XLogInsert(
        RM_MULTIXACT_ID as RmgrId,
        XLOG_MULTIXACT_TRUNCATE_ID as uint8,
    );
    XLogFlush(recptr);
}

/*
 * MULTIXACT resource manager's routines
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multixact_redo(record: *mut XLogReaderState) {
    pg_func!(multixact_redo);
    /* (the uint8 is promoted to int for the mask; the result is converted back) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /* Backup blocks are not used in multixact records */
    Assert!(!XLogRecHasAnyBlockRefs(record));

    if info as c_int == XLOG_MULTIXACT_ZERO_OFF_PAGE {
        /* uninitialized in the C; memcpy() fills it */
        let mut pageno: int64 = 0;

        memcpy(
            (&raw mut pageno).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<int64>(),
        );
        SimpleLruZeroAndWritePage(MultiXactOffsetCtl(), pageno);
    } else if info as c_int == XLOG_MULTIXACT_ZERO_MEM_PAGE {
        /* uninitialized in the C; memcpy() fills it */
        let mut pageno: int64 = 0;

        memcpy(
            (&raw mut pageno).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<int64>(),
        );
        SimpleLruZeroAndWritePage(MultiXactMemberCtl(), pageno);
    } else if info as c_int == XLOG_MULTIXACT_CREATE_ID {
        let xlrec: *mut xl_multixact_create = XLogRecGetData(record) as *mut xl_multixact_create;
        let mut max_xid: TransactionId;
        let mut i: c_int;

        /* Store the data back into the SLRU files */
        RecordNewMultiXact(
            (*xlrec).mid,
            (*xlrec).moff,
            (*xlrec).nmembers,
            (&raw mut (*xlrec).members).cast::<MultiXactMember>(),
        );

        /* Make sure nextMXact/nextOffset are beyond what this record has */
        /* (the int32 nmembers is converted to the uint64 MultiXactOffset) */
        MultiXactAdvanceNextMXact(
            NextMultiXactId((*xlrec).mid),
            (*xlrec)
                .moff
                .wrapping_add((*xlrec).nmembers as MultiXactOffset),
        );

        /*
         * Make sure nextXid is beyond any XID mentioned in the record. This
         * should be unnecessary, since any XID found here ought to have other
         * evidence in the XLOG, but let's be safe.
         */
        max_xid = XLogRecGetXid(record);
        i = 0;
        while i < (*xlrec).nmembers {
            if TransactionIdPrecedes(
                max_xid,
                (*(&raw mut (*xlrec).members)
                    .cast::<MultiXactMember>()
                    .offset(i as isize))
                .xid,
            ) {
                max_xid = (*(&raw mut (*xlrec).members)
                    .cast::<MultiXactMember>()
                    .offset(i as isize))
                .xid;
            }
            i += 1;
        }

        AdvanceNextFullTransactionIdPastXid(max_xid);
    } else if info as c_int == XLOG_MULTIXACT_TRUNCATE_ID {
        /* uninitialized in the C; memcpy() fills it */
        let mut xlrec = MaybeUninit::<xl_multixact_truncate>::uninit();

        memcpy(
            xlrec.as_mut_ptr().cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            SizeOfMultiXactTruncate,
        );

        /* (the int64 segment numbers are passed to the unsigned PRIx64 conversion) */
        elog!(
            DEBUG1,
            "replaying multixact truncation: oldestMulti %u (offsets segment %llx), oldestOffset %llu (members segment %llx)",
            (*xlrec.as_ptr()).oldestMulti,
            MultiXactIdToOffsetSegment((*xlrec.as_ptr()).oldestMulti) as uint64,
            (*xlrec.as_ptr()).oldestOffset,
            MXOffsetToMemberSegment((*xlrec.as_ptr()).oldestOffset) as uint64
        );

        /* should not be required, but more than cheap enough */
        LWLockAcquire(MultiXactTruncationLock(), LW_EXCLUSIVE);

        /*
         * Advance the horizon values, so they're current at the end of
         * recovery.
         */
        SetMultiXactIdLimit(
            (*xlrec.as_ptr()).oldestMulti,
            (*xlrec.as_ptr()).oldestMultiDB,
        );

        PerformMembersTruncation((*xlrec.as_ptr()).oldestOffset);
        PerformOffsetsTruncation((*xlrec.as_ptr()).oldestMulti);

        LWLockRelease(MultiXactTruncationLock());
    } else {
        /* (the uint8 is promoted to int, printed with %u) */
        elog!(PANIC, "multixact_redo: unknown op code %u", info as c_uint);
    }
}

/*
 * Entrypoint for sync.c to sync offsets files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multixactoffsetssyncfiletag(
    ftag: *const FileTag,
    path: *mut c_char,
) -> c_int {
    SlruSyncFileTag(MultiXactOffsetCtl(), ftag, path)
}

/*
 * Entrypoint for sync.c to sync members files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multixactmemberssyncfiletag(
    ftag: *const FileTag,
    path: *mut c_char,
) -> c_int {
    SlruSyncFileTag(MultiXactMemberCtl(), ftag, path)
}
