/*-------------------------------------------------------------------------
 *
 * commit_ts.rs
 *		PostgreSQL commit timestamp manager
 *
 * This module is a pg_xact-like system that stores the commit timestamp
 * for each transaction.
 *
 * XLOG interactions: this module generates an XLOG record whenever a new
 * CommitTs page is initialized to zeroes.  Other writes of CommitTS come
 * from recording of transaction commit in xact.c, which generates its own
 * XLOG records for these events and will re-perform the status update on
 * redo; so we need make no additional XLOG entry here.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/commit_ts.rs
 *
 * Ported from commit_ts.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(TransactionTreeSetCommitTsData(_, _, _, _, _));
pg_check_decl!(TransactionIdGetCommitTsData(_, _, _));
pg_check_decl!(GetLatestCommitTsData(_, _));
pg_check_decl!(pg_xact_commit_timestamp(_));
pg_check_decl!(pg_last_committed_xact(_));
pg_check_decl!(pg_xact_commit_timestamp_origin(_));
pg_check_decl!(check_commit_ts_buffers(_, _, _));
pg_check_decl!(BootStrapCommitTs());
pg_check_decl!(StartupCommitTs());
pg_check_decl!(CompleteCommitTsInitialization());
pg_check_decl!(CommitTsParameterChange(_, _));
pg_check_decl!(CheckPointCommitTs());
pg_check_decl!(ExtendCommitTs(_));
pg_check_decl!(TruncateCommitTs(_));
pg_check_decl!(SetCommitTsLimit(_, _));
pg_check_decl!(AdvanceOldestCommitTsXid(_));
pg_check_decl!(commit_ts_redo(_));
pg_check_decl!(committssyncfiletag(_, _));

/*
 * Defines for CommitTs page sizes.  A page is the same BLCKSZ as is used
 * everywhere else in Postgres.
 *
 * Note: because TransactionIds are 32 bits and wrap around at 0xFFFFFFFF,
 * CommitTs page numbering also wraps around at
 * 0xFFFFFFFF/COMMIT_TS_XACTS_PER_PAGE, and CommitTs segment numbering at
 * 0xFFFFFFFF/COMMIT_TS_XACTS_PER_PAGE/SLRU_PAGES_PER_SEGMENT.  We need take no
 * explicit notice of that fact in this module, except when comparing segment
 * and page numbers in TruncateCommitTs (see CommitTsPagePrecedes).
 */

/*
 * We need 8+2 bytes per xact.  Note that enlarging this struct might mean
 * the largest possible file name is more than 5 chars long; see
 * SlruScanDirectory.
 */
#[repr(C)]
struct CommitTimestampEntry {
    time: TimestampTz,
    nodeid: ReplOriginId,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<CommitTimestampEntry>() == 16);
const _: () = assert!(align_of::<CommitTimestampEntry>() == 8);
const _: () = assert!(offset_of!(CommitTimestampEntry, time) == 0);
const _: () = assert!(offset_of!(CommitTimestampEntry, nodeid) == 8);

/*
 * #define SizeOfCommitTimestampEntry (offsetof(CommitTimestampEntry, nodeid) + \
 *									sizeof(ReplOriginId))
 *
 * A size_t: 10.
 */
const SizeOfCommitTimestampEntry: Size =
    offset_of!(CommitTimestampEntry, nodeid) + size_of::<ReplOriginId>();

/*
 * #define COMMIT_TS_XACTS_PER_PAGE \
 *	(BLCKSZ / SizeOfCommitTimestampEntry)
 *
 * The int BLCKSZ is converted to size_t; the result is a size_t (819 at the
 * default BLCKSZ).
 */
const COMMIT_TS_XACTS_PER_PAGE: Size = BLCKSZ as Size / SizeOfCommitTimestampEntry;

const _: () = assert!(SizeOfCommitTimestampEntry == 10);

/*
 * Although we return an int64 the actual value can't currently exceed
 * 0xFFFFFFFF/COMMIT_TS_XACTS_PER_PAGE.
 */
/* (the uint32 xid is converted to int64 for the division) */
#[inline(always)]
fn TransactionIdToCTsPage(xid: TransactionId) -> int64 {
    xid as int64 / COMMIT_TS_XACTS_PER_PAGE as int64
}

/*
 * #define TransactionIdToCTsEntry(xid)	\
 *	((xid) % (TransactionId) COMMIT_TS_XACTS_PER_PAGE)
 *
 * Every caller passes a TransactionId; the result is a TransactionId.
 */
#[inline(always)]
fn TransactionIdToCTsEntry(xid: TransactionId) -> TransactionId {
    xid % COMMIT_TS_XACTS_PER_PAGE as TransactionId
}

/*
 * Link to shared-memory data structures for CommitTs control
 */
/*
 * static void CommitTsShmemRequest(void *arg);
 * static void CommitTsShmemInit(void *arg);
 * static bool CommitTsPagePrecedes(int64 page1, int64 page2);
 * static int	commit_ts_errdetail_for_io_error(const void *opaque_data);
 */

#[unsafe(no_mangle)]
pub static CommitTsShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(CommitTsShmemRequest),
    init_fn: Some(CommitTsShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* CommitTsShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::CommitTsShmemCallbacks,
            &raw const CommitTsShmemCallbacks,
        ];
    }
};

static mut CommitTsSlruDesc: SlruDesc = unsafe { MaybeUninit::zeroed().assume_init() };

/* #define CommitTsCtl (&CommitTsSlruDesc) */
#[inline(always)]
fn CommitTsCtl() -> *mut SlruDesc {
    &raw mut CommitTsSlruDesc
}

/*
 * We keep a cache of the last value set in shared memory.
 *
 * This is also good place to keep the activation status.  We keep this
 * separate from the GUC so that the standby can activate the module if the
 * primary has it active independently of the value of the GUC.
 *
 * This is protected by CommitTsLock.  In some places, we use commitTsActive
 * without acquiring the lock; where this happens, a comment explains the
 * rationale for it.
 */
#[repr(C)]
struct CommitTimestampShared {
    xidLastCommit: TransactionId,
    dataLastCommit: CommitTimestampEntry,
    commitTsActive: bool,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<CommitTimestampShared>() == 32);
const _: () = assert!(align_of::<CommitTimestampShared>() == 8);
const _: () = assert!(offset_of!(CommitTimestampShared, xidLastCommit) == 0);
const _: () = assert!(offset_of!(CommitTimestampShared, dataLastCommit) == 8);
const _: () = assert!(offset_of!(CommitTimestampShared, commitTsActive) == 24);

static mut commitTsShared: *mut CommitTimestampShared = null_mut();

/* static void CommitTsShmemInit(void *arg); */

/* GUC variable */
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut track_commit_timestamp: bool = false;

/* track_commit_timestamp has the type access/commit_ts.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::track_commit_timestamp,
            &raw mut track_commit_timestamp,
        ];
    }
};

/*
 * static void SetXidCommitTsInPage(TransactionId xid, int nsubxids,
 *								 TransactionId *subxids, TimestampTz ts,
 *								 ReplOriginId nodeid, int64 pageno);
 * static void TransactionIdSetCommitTs(TransactionId xid, TimestampTz ts,
 *									 ReplOriginId nodeid, int slotno);
 * static void error_commit_ts_disabled(void);
 * static void ActivateCommitTs(void);
 * static void DeactivateCommitTs(void);
 * static void WriteTruncateXlogRec(int64 pageno, TransactionId oldestXid);
 */

/*
 * TransactionTreeSetCommitTsData
 *
 * Record the final commit timestamp of transaction entries in the commit log
 * for a transaction and its subtransaction tree, as efficiently as possible.
 *
 * xid is the top level transaction id.
 *
 * subxids is an array of xids of length nsubxids, representing subtransactions
 * in the tree of xid. In various cases nsubxids may be zero.
 * The reason why tracking just the parent xid commit timestamp is not enough
 * is that the subtrans SLRU does not stay valid across crashes (it's not
 * permanent) so we need to keep the information about them here. If the
 * subtrans implementation changes in the future, we might want to revisit the
 * decision of storing timestamp info for each subxid.
 */
/*
 * i and j are loop counters over subxids[0..nsubxids): `nsubxids - 1`,
 * `j - i` and `j + 1` stay within 0..=nsubxids.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TransactionTreeSetCommitTsData(
    xid: TransactionId,
    nsubxids: c_int,
    subxids: *mut TransactionId,
    timestamp: TimestampTz,
    nodeid: ReplOriginId,
) {
    let mut i: c_int;
    let mut headxid: TransactionId;
    let newestXact: TransactionId;

    /*
     * No-op if the module is not active.
     *
     * An unlocked read here is fine, because in a standby (the only place
     * where the flag can change in flight) this routine is only called by the
     * recovery process, which is also the only process which can change the
     * flag.
     */
    if !(*commitTsShared).commitTsActive {
        return;
    }

    /*
     * Figure out the latest Xid in this batch: either the last subxid if
     * there's any, otherwise the parent xid.
     */
    if nsubxids > 0 {
        newestXact = *subxids.offset((nsubxids - 1) as isize);
    } else {
        newestXact = xid;
    }

    /*
     * We split the xids to set the timestamp to in groups belonging to the
     * same SLRU page; the first element in each such set is its head.  The
     * first group has the main XID as the head; subsequent sets use the first
     * subxid not on the previous page as head.  This way, we only have to
     * lock/modify each SLRU page once.
     */
    headxid = xid;
    i = 0;
    loop {
        let pageno: int64 = TransactionIdToCTsPage(headxid);
        let mut j: c_int;

        j = i;
        while j < nsubxids {
            if TransactionIdToCTsPage(*subxids.offset(j as isize)) != pageno {
                break;
            }
            j += 1;
        }
        /* subxids[i..j] are on the same page as the head */

        SetXidCommitTsInPage(
            headxid,
            j - i,
            subxids.offset(i as isize),
            timestamp,
            nodeid,
            pageno,
        );

        /* if we wrote out all subxids, we're done. */
        if j >= nsubxids {
            break;
        }

        /*
         * Set the new head and skip over it, as well as over the subxids we
         * just wrote.
         */
        headxid = *subxids.offset(j as isize);
        i = j + 1;
    }

    /* update the cached value in shared memory */
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);
    (*commitTsShared).xidLastCommit = xid;
    (*commitTsShared).dataLastCommit.time = timestamp;
    (*commitTsShared).dataLastCommit.nodeid = nodeid;

    /* and move forwards our endpoint, if needed */
    if TransactionIdPrecedes((*TransamVariables).newestCommitTsXid, newestXact) {
        (*TransamVariables).newestCommitTsXid = newestXact;
    }
    LWLockRelease(CommitTsLock());
}

/*
 * Record the commit timestamp of transaction entries in the commit log for all
 * entries on a single page.  Atomic only on this page.
 */
unsafe fn SetXidCommitTsInPage(
    mut xid: TransactionId,
    nsubxids: c_int,
    subxids: *mut TransactionId,
    ts: TimestampTz,
    nodeid: ReplOriginId,
    pageno: int64,
) {
    let lock: *mut LWLock = SimpleLruGetBankLock(CommitTsCtl(), pageno);
    let slotno: c_int;
    let mut i: c_int;

    LWLockAcquire(lock, LW_EXCLUSIVE);

    slotno = SimpleLruReadPage(CommitTsCtl(), pageno, true, (&raw mut xid).cast::<c_void>());

    TransactionIdSetCommitTs(xid, ts, nodeid, slotno);
    i = 0;
    while i < nsubxids {
        TransactionIdSetCommitTs(*subxids.offset(i as isize), ts, nodeid, slotno);
        i += 1;
    }

    *(*(*CommitTsCtl()).shared)
        .page_dirty
        .offset(slotno as isize) = true;

    LWLockRelease(lock);
}

/*
 * Sets the commit timestamp of a single transaction.
 *
 * Caller must hold the correct SLRU bank lock, will be held at exit
 */
/*
 * The offset is computed in size_t (the int entryno, 0 to
 * COMMIT_TS_XACTS_PER_PAGE - 1, converted to it), as in the C.
 */
unsafe fn TransactionIdSetCommitTs(
    xid: TransactionId,
    ts: TimestampTz,
    nodeid: ReplOriginId,
    slotno: c_int,
) {
    let entryno: c_int = TransactionIdToCTsEntry(xid) as c_int;
    let mut entry = MaybeUninit::<CommitTimestampEntry>::uninit();

    Assert!(TransactionIdIsNormal(xid));

    (*entry.as_mut_ptr()).time = ts;
    (*entry.as_mut_ptr()).nodeid = nodeid;

    memcpy(
        (*(*(*CommitTsCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .add(SizeOfCommitTimestampEntry.wrapping_mul(entryno as Size))
        .cast::<c_void>(),
        entry.as_ptr().cast::<c_void>(),
        SizeOfCommitTimestampEntry,
    );
}

/*
 * Interrogate the commit timestamp of a transaction.
 *
 * The return value indicates whether a commit timestamp record was found for
 * the given xid.  The timestamp value is returned in *ts (which may not be
 * null), and the origin node for the Xid is returned in *nodeid, if it's not
 * null.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TransactionIdGetCommitTsData(
    mut xid: TransactionId,
    ts: *mut TimestampTz,
    nodeid: *mut ReplOriginId,
) -> bool {
    pg_func!(TransactionIdGetCommitTsData);
    let pageno: int64 = TransactionIdToCTsPage(xid);
    let entryno: c_int = TransactionIdToCTsEntry(xid) as c_int;
    let slotno: c_int;
    let mut entry = MaybeUninit::<CommitTimestampEntry>::uninit();
    let oldestCommitTsXid: TransactionId;
    let newestCommitTsXid: TransactionId;

    if !TransactionIdIsValid(xid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot retrieve commit timestamp for transaction %u", xid)
        );
    } else if !TransactionIdIsNormal(xid) {
        /* frozen and bootstrap xids are always committed far in the past */
        *ts = 0;
        if !nodeid.is_null() {
            *nodeid = InvalidReplOriginId as ReplOriginId;
        }
        return false;
    }

    LWLockAcquire(CommitTsLock(), LW_SHARED);

    /* Error if module not enabled */
    if !(*commitTsShared).commitTsActive {
        error_commit_ts_disabled();
    }

    /*
     * If we're asked for the cached value, return that.  Otherwise, fall
     * through to read from SLRU.
     */
    if (*commitTsShared).xidLastCommit == xid {
        *ts = (*commitTsShared).dataLastCommit.time;
        if !nodeid.is_null() {
            *nodeid = (*commitTsShared).dataLastCommit.nodeid;
        }

        LWLockRelease(CommitTsLock());
        return *ts != 0;
    }

    oldestCommitTsXid = (*TransamVariables).oldestCommitTsXid;
    newestCommitTsXid = (*TransamVariables).newestCommitTsXid;
    /* neither is invalid, or both are */
    Assert!(TransactionIdIsValid(oldestCommitTsXid) == TransactionIdIsValid(newestCommitTsXid));
    LWLockRelease(CommitTsLock());

    /*
     * Return empty if the requested value is outside our valid range.
     */
    if !TransactionIdIsValid(oldestCommitTsXid)
        || TransactionIdPrecedes(xid, oldestCommitTsXid)
        || TransactionIdPrecedes(newestCommitTsXid, xid)
    {
        *ts = 0;
        if !nodeid.is_null() {
            *nodeid = InvalidReplOriginId as ReplOriginId;
        }
        return false;
    }

    /* lock is acquired by SimpleLruReadPage_ReadOnly */
    slotno = SimpleLruReadPage_ReadOnly(CommitTsCtl(), pageno, (&raw mut xid).cast::<c_void>());
    /* (the offset in size_t, as in TransactionIdSetCommitTs) */
    memcpy(
        entry.as_mut_ptr().cast::<c_void>(),
        (*(*(*CommitTsCtl()).shared)
            .page_buffer
            .offset(slotno as isize))
        .add(SizeOfCommitTimestampEntry.wrapping_mul(entryno as Size))
        .cast::<c_void>(),
        SizeOfCommitTimestampEntry,
    );

    *ts = (*entry.as_ptr()).time;
    if !nodeid.is_null() {
        *nodeid = (*entry.as_ptr()).nodeid;
    }

    LWLockRelease(SimpleLruGetBankLock(CommitTsCtl(), pageno));
    *ts != 0
}

/*
 * Return the Xid of the latest committed transaction.  (As far as this module
 * is concerned, anyway; it's up to the caller to ensure the value is useful
 * for its purposes.)
 *
 * ts and nodeid are filled with the corresponding data; they can be passed
 * as NULL if not wanted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLatestCommitTsData(
    ts: *mut TimestampTz,
    nodeid: *mut ReplOriginId,
) -> TransactionId {
    let xid: TransactionId;

    LWLockAcquire(CommitTsLock(), LW_SHARED);

    /* Error if module not enabled */
    if !(*commitTsShared).commitTsActive {
        error_commit_ts_disabled();
    }

    xid = (*commitTsShared).xidLastCommit;
    if !ts.is_null() {
        *ts = (*commitTsShared).dataLastCommit.time;
    }
    if !nodeid.is_null() {
        *nodeid = (*commitTsShared).dataLastCommit.nodeid;
    }
    LWLockRelease(CommitTsLock());

    xid
}

unsafe fn error_commit_ts_disabled() {
    pg_func!(error_commit_ts_disabled);
    ereport!(
        ERROR,
        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
        errmsg!("could not get commit timestamp data"),
        if RecoveryInProgress() {
            errhint!(
                "Make sure the configuration parameter \"%s\" is set on the primary server.",
                c"track_commit_timestamp".as_ptr()
            )
        } else {
            errhint!(
                "Make sure the configuration parameter \"%s\" is set.",
                c"track_commit_timestamp".as_ptr()
            )
        }
    );
}

/*
 * SQL-callable wrapper to obtain commit time of a transaction
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xact_commit_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let xid: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    /* uninitialized in the C; TransactionIdGetCommitTsData() sets it */
    let mut ts: TimestampTz = 0;
    let found: bool;

    found = TransactionIdGetCommitTsData(xid, &raw mut ts, null_mut());

    if !found {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(ts)
}

/*
 * pg_last_committed_xact
 *
 * SQL-callable wrapper to obtain some information about the latest
 * committed transaction: transaction ID, timestamp and replication
 * origin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_last_committed_xact(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_last_committed_xact);
    let xid: TransactionId;
    /* uninitialized in the C; GetLatestCommitTsData() sets both */
    let mut nodeid: ReplOriginId = 0;
    let mut ts: TimestampTz = 0;
    /* uninitialized in the C; heap_form_tuple() reads only the non-null ones */
    let mut values: [Datum; 3] = [0; 3];
    let mut nulls: [bool; 3] = [false; 3];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;

    /* and construct a tuple with our data */
    xid = GetLatestCommitTsData(&raw mut ts, &raw mut nodeid);

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    if !TransactionIdIsNormal(xid) {
        memset(
            nulls.as_mut_ptr().cast::<c_void>(),
            true as c_int,
            size_of_val(&nulls),
        );
    } else {
        values[0] = TransactionIdGetDatum(xid);
        nulls[0] = false;

        values[1] = TimestampTzGetDatum(ts);
        nulls[1] = false;

        values[2] = ObjectIdGetDatum(nodeid as Oid);
        nulls[2] = false;
    }

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    HeapTupleGetDatum(htup)
}

/*
 * pg_xact_commit_timestamp_origin
 *
 * SQL-callable wrapper to obtain commit timestamp and replication origin
 * of a given transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xact_commit_timestamp_origin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_xact_commit_timestamp_origin);
    let xid: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    /* uninitialized in the C; TransactionIdGetCommitTsData() sets both */
    let mut nodeid: ReplOriginId = 0;
    let mut ts: TimestampTz = 0;
    /* uninitialized in the C; heap_form_tuple() reads only the non-null ones */
    let mut values: [Datum; 2] = [0; 2];
    let mut nulls: [bool; 2] = [false; 2];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;
    let found: bool;

    found = TransactionIdGetCommitTsData(xid, &raw mut ts, &raw mut nodeid);

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    if !found {
        memset(
            nulls.as_mut_ptr().cast::<c_void>(),
            true as c_int,
            size_of_val(&nulls),
        );
    } else {
        values[0] = TimestampTzGetDatum(ts);
        nulls[0] = false;

        values[1] = ObjectIdGetDatum(nodeid as Oid);
        nulls[1] = false;
    }

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    HeapTupleGetDatum(htup)
}

/*
 * Number of shared CommitTS buffers.
 *
 * If asked to autotune, use 2MB for every 1GB of shared buffers, up to 8MB.
 * Otherwise just cap the configured amount to be between 16 and the maximum
 * allowed.
 */
unsafe fn CommitTsShmemBuffers() -> c_int {
    /* auto-tune based on shared buffers */
    if commit_timestamp_buffers == 0 {
        return SimpleLruAutotuneBuffers(512, 1024);
    }

    Min(Max(16, commit_timestamp_buffers), SLRU_MAX_ALLOWED_BUFFERS)
}

/*
 * Register CommitTs shared memory needs at system startup (postmaster start
 * or standalone backend)
 */
/* every request names the fields the C's designators name; the macros zero the rest */
#[allow(clippy::needless_update)]
unsafe extern "C" fn CommitTsShmemRequest(_arg: *mut c_void) {
    /* If auto-tuning is requested, now is the time to do it */
    if commit_timestamp_buffers == 0 {
        /* uninitialized in the C; snprintf() fills it */
        let mut buf: [c_char; 32] = [0; 32];

        snprintf!(
            buf.as_mut_ptr(),
            size_of_val(&buf),
            "%d",
            CommitTsShmemBuffers()
        );
        SetConfigOption(
            c"commit_timestamp_buffers".as_ptr(),
            buf.as_ptr(),
            PGC_POSTMASTER,
            PGC_S_DYNAMIC_DEFAULT,
        );

        /*
         * We prefer to report this value's source as PGC_S_DYNAMIC_DEFAULT.
         * However, if the DBA explicitly set commit_timestamp_buffers = 0 in
         * the config file, then PGC_S_DYNAMIC_DEFAULT will fail to override
         * that and we must force the matter with PGC_S_OVERRIDE.
         */
        if commit_timestamp_buffers == 0 {
            /* failed to apply it? */
            SetConfigOption(
                c"commit_timestamp_buffers".as_ptr(),
                buf.as_ptr(),
                PGC_POSTMASTER,
                PGC_S_OVERRIDE,
            );
        }
    }
    Assert!(commit_timestamp_buffers != 0);
    /* (the enum tranche ids are converted to the int fields) */
    SimpleLruRequest!(
        desc: &raw mut CommitTsSlruDesc,
        name: c"commit_timestamp".as_ptr(),
        Dir: c"pg_commit_ts".as_ptr(),
        long_segment_names: false,

        nslots: CommitTsShmemBuffers(),

        PagePrecedes: Some(CommitTsPagePrecedes),
        errdetail_for_io_error: Some(commit_ts_errdetail_for_io_error),

        sync_handler: SYNC_HANDLER_COMMIT_TS,
        buffer_tranche_id: LWTRANCHE_COMMITTS_BUFFER as c_int,
        bank_tranche_id: LWTRANCHE_COMMITTS_SLRU as c_int,
    );

    /* (the size_t sizeof is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"CommitTs shared".as_ptr(),
        size: size_of::<CommitTimestampShared>() as isize,
        ptr: (&raw mut commitTsShared).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn CommitTsShmemInit(_arg: *mut c_void) {
    (*commitTsShared).xidLastCommit = InvalidTransactionId;
    TIMESTAMP_NOBEGIN(&raw mut (*commitTsShared).dataLastCommit.time);
    (*commitTsShared).dataLastCommit.nodeid = InvalidReplOriginId as ReplOriginId;
    (*commitTsShared).commitTsActive = false;

    /* (the size_t COMMIT_TS_XACTS_PER_PAGE is converted to the int parameter) */
    SlruPagePrecedesUnitTests(CommitTsCtl(), COMMIT_TS_XACTS_PER_PAGE as c_int);
}

/*
 * GUC check_hook for commit_timestamp_buffers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_commit_ts_buffers(
    newval: *mut c_int,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    check_slru_buffers(c"commit_timestamp_buffers".as_ptr(), newval)
}

/*
 * This function must be called ONCE on system install.
 *
 * (The CommitTs directory is assumed to have been created by initdb, and
 * CommitTsShmemInit must have been called already.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BootStrapCommitTs() {
    /*
     * Nothing to do here at present, unlike most other SLRU modules; segments
     * are created when the server is started with this module enabled. See
     * ActivateCommitTs.
     */
}

/*
 * This must be called ONCE during postmaster or standalone-backend startup,
 * after StartupXLOG has initialized TransamVariables->nextXid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupCommitTs() {
    ActivateCommitTs();
}

/*
 * This must be called ONCE during postmaster or standalone-backend startup,
 * after recovery has finished.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CompleteCommitTsInitialization() {
    /*
     * If the feature is not enabled, turn it off for good.  This also removes
     * any leftover data.
     *
     * Conversely, we activate the module if the feature is enabled.  This is
     * necessary for primary and standby as the activation depends on the
     * control file contents at the beginning of recovery or when a
     * XLOG_PARAMETER_CHANGE is replayed.
     */
    if !track_commit_timestamp {
        DeactivateCommitTs();
    } else {
        ActivateCommitTs();
    }
}

/*
 * Activate or deactivate CommitTs' upon reception of a XLOG_PARAMETER_CHANGE
 * XLog record during recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CommitTsParameterChange(newvalue: bool, _oldvalue: bool) {
    /*
     * If the commit_ts module is disabled in this server and we get word from
     * the primary server that it is enabled there, activate it so that we can
     * replay future WAL records involving it; also mark it as active on
     * pg_control.  If the old value was already set, we already did this, so
     * don't do anything.
     *
     * If the module is disabled in the primary, disable it here too, unless
     * the module is enabled locally.
     *
     * Note this only runs in the recovery process, so an unlocked read is
     * fine.
     */
    if newvalue {
        if !(*commitTsShared).commitTsActive {
            ActivateCommitTs();
        }
    } else if (*commitTsShared).commitTsActive {
        DeactivateCommitTs();
    }
}

/*
 * Activate this module whenever necessary.
 *		This must happen during postmaster or standalone-backend startup,
 *		or during WAL replay anytime the track_commit_timestamp setting is
 *		changed in the primary.
 *
 * The reason why this SLRU needs separate activation/deactivation functions is
 * that it can be enabled/disabled during start and the activation/deactivation
 * on the primary is propagated to the standby via replay. Other SLRUs don't
 * have this property and they can be just initialized during normal startup.
 *
 * This is in charge of creating the currently active segment, if it's not
 * already there.  The reason for this is that the server might have been
 * running with this module disabled for a while and thus might have skipped
 * the normal creation point.
 */
unsafe fn ActivateCommitTs() {
    let xid: TransactionId;
    let pageno: int64;

    /*
     * During bootstrap, we should not register commit timestamps so skip the
     * activation in this case.
     */
    if IsBootstrapProcessingMode() {
        return;
    }

    /* If we've done this already, there's nothing to do */
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);
    if (*commitTsShared).commitTsActive {
        LWLockRelease(CommitTsLock());
        return;
    }
    LWLockRelease(CommitTsLock());

    xid = XidFromFullTransactionId((*TransamVariables).nextXid);
    pageno = TransactionIdToCTsPage(xid);

    /*
     * Re-Initialize our idea of the latest page number.
     */
    /* (the int64 page number is converted to the uint64 parameter) */
    pg_atomic_write_u64(
        &raw mut (*(*CommitTsCtl()).shared).latest_page_number,
        pageno as uint64,
    );

    /*
     * If CommitTs is enabled, but it wasn't in the previous server run, we
     * need to set the oldest and newest values to the next Xid; that way, we
     * will not try to read data that might not have been set.
     *
     * XXX does this have a problem if a server is started with commitTs
     * enabled, then started with commitTs disabled, then restarted with it
     * enabled again?  It doesn't look like it does, because there should be a
     * checkpoint that sets the value to InvalidTransactionId at end of
     * recovery; and so any chance of injecting new transactions without
     * CommitTs values would occur after the oldestCommitTsXid has been set to
     * Invalid temporarily.
     */
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);
    if (*TransamVariables).oldestCommitTsXid == InvalidTransactionId {
        /*
         * TransamVariables->oldestCommitTsXid =
         *     TransamVariables->newestCommitTsXid = ReadNextTransactionId();
         *
         * The inner assignment first; the outer one stores the value it
         * stored (read back under the same lock).
         */
        (*TransamVariables).newestCommitTsXid = ReadNextTransactionId();
        (*TransamVariables).oldestCommitTsXid = (*TransamVariables).newestCommitTsXid;
    }
    LWLockRelease(CommitTsLock());

    /* Create the current segment file, if necessary */
    if !SimpleLruDoesPhysicalPageExist(CommitTsCtl(), pageno) {
        SimpleLruZeroAndWritePage(CommitTsCtl(), pageno);
    }

    /* Change the activation status in shared memory. */
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);
    (*commitTsShared).commitTsActive = true;
    LWLockRelease(CommitTsLock());
}

/*
 * Deactivate this module.
 *
 * This must be called when the track_commit_timestamp parameter is turned off.
 * This happens during postmaster or standalone-backend startup, or during WAL
 * replay.
 *
 * Resets CommitTs into invalid state to make sure we don't hand back
 * possibly-invalid data; also removes segments of old data.
 */
unsafe fn DeactivateCommitTs() {
    /*
     * Cleanup the status in the shared memory.
     *
     * We reset everything in the commitTsShared record to prevent user from
     * getting confusing data about last committed transaction on the standby
     * when the module was activated repeatedly on the primary.
     */
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);

    (*commitTsShared).commitTsActive = false;
    (*commitTsShared).xidLastCommit = InvalidTransactionId;
    TIMESTAMP_NOBEGIN(&raw mut (*commitTsShared).dataLastCommit.time);
    (*commitTsShared).dataLastCommit.nodeid = InvalidReplOriginId as ReplOriginId;

    (*TransamVariables).oldestCommitTsXid = InvalidTransactionId;
    (*TransamVariables).newestCommitTsXid = InvalidTransactionId;

    /*
     * Remove *all* files.  This is necessary so that there are no leftover
     * files; in the case where this feature is later enabled after running
     * with it disabled for some time there may be a gap in the file sequence.
     * (We can probably tolerate out-of-sequence files, as they are going to
     * be overwritten anyway when we wrap around, but it seems better to be
     * tidy.)
     *
     * Note that we do this with CommitTsLock acquired in exclusive mode. This
     * is very heavy-handed, but since this routine can only be called in the
     * replica and should happen very rarely, we don't worry too much about
     * it.  Note also that no process should be consulting this SLRU if we
     * have just deactivated it.
     */
    let _ = SlruScanDirectory(CommitTsCtl(), Some(SlruScanDirCbDeleteAll), null_mut());

    LWLockRelease(CommitTsLock());
}

/*
 * Perform a checkpoint --- either during shutdown, or on-the-fly
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointCommitTs() {
    /*
     * Write dirty CommitTs pages to disk.  This may result in sync requests
     * queued for later handling by ProcessSyncRequests(), as part of the
     * checkpoint.
     */
    SimpleLruWriteAll(CommitTsCtl(), true);
}

/*
 * Make sure that CommitTs has room for a newly-allocated XID.
 *
 * NB: this is called while holding XidGenLock.  We want it to be very fast
 * most of the time; even when it's not so fast, no actual I/O need happen
 * unless we're forced to write out a dirty CommitTs or xlog page to make room
 * in shared memory.
 *
 * NB: the current implementation relies on track_commit_timestamp being
 * PGC_POSTMASTER.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtendCommitTs(newestXact: TransactionId) {
    let pageno: int64;
    let lock: *mut LWLock;

    /*
     * Nothing to do if module not enabled.  Note we do an unlocked read of
     * the flag here, which is okay because this routine is only called from
     * GetNewTransactionId, which is never called in a standby.
     */
    Assert!(!InRecovery);
    if !(*commitTsShared).commitTsActive {
        return;
    }

    /*
     * No work except at first XID of a page.  But beware: just after
     * wraparound, the first XID of page zero is FirstNormalTransactionId.
     */
    if TransactionIdToCTsEntry(newestXact) != 0
        && !TransactionIdEquals(newestXact, FirstNormalTransactionId)
    {
        return;
    }

    pageno = TransactionIdToCTsPage(newestXact);

    lock = SimpleLruGetBankLock(CommitTsCtl(), pageno);

    LWLockAcquire(lock, LW_EXCLUSIVE);

    /* Zero the page ... */
    SimpleLruZeroPage(CommitTsCtl(), pageno);

    /* and make a WAL entry about that, unless we're in REDO */
    if !InRecovery {
        /* (the enum and int constants are converted to RmgrId and uint8) */
        XLogSimpleInsertInt64(
            RM_COMMIT_TS_ID as RmgrId,
            COMMIT_TS_ZEROPAGE as uint8,
            pageno,
        );
    }

    LWLockRelease(lock);
}

/*
 * Remove all CommitTs segments before the one holding the passed
 * transaction ID.
 *
 * Note that we don't need to flush XLOG here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TruncateCommitTs(oldestXact: TransactionId) {
    let mut cutoffPage: int64;

    /*
     * The cutoff point is the start of the segment containing oldestXact. We
     * pass the *page* containing oldestXact to SimpleLruTruncate.
     */
    cutoffPage = TransactionIdToCTsPage(oldestXact);

    /* Check to see if there's any files that could be removed */
    if !SlruScanDirectory(
        CommitTsCtl(),
        Some(SlruScanDirCbReportPresence),
        (&raw mut cutoffPage).cast::<c_void>(),
    ) {
        return; /* nothing to remove */
    }

    /* Write XLOG record */
    WriteTruncateXlogRec(cutoffPage, oldestXact);

    /* Now we can remove the old CommitTs segment(s) */
    SimpleLruTruncate(CommitTsCtl(), cutoffPage);
}

/*
 * Set the limit values between which commit TS can be consulted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetCommitTsLimit(oldestXact: TransactionId, newestXact: TransactionId) {
    /*
     * Be careful not to overwrite values that are either further into the
     * "future" or signal a disabled committs.
     */
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);
    if (*TransamVariables).oldestCommitTsXid != InvalidTransactionId {
        if TransactionIdPrecedes((*TransamVariables).oldestCommitTsXid, oldestXact) {
            (*TransamVariables).oldestCommitTsXid = oldestXact;
        }
        if TransactionIdPrecedes(newestXact, (*TransamVariables).newestCommitTsXid) {
            (*TransamVariables).newestCommitTsXid = newestXact;
        }
    } else {
        Assert!((*TransamVariables).newestCommitTsXid == InvalidTransactionId);
        (*TransamVariables).oldestCommitTsXid = oldestXact;
        (*TransamVariables).newestCommitTsXid = newestXact;
    }
    LWLockRelease(CommitTsLock());
}

/*
 * Move forwards the oldest commitTS value that can be consulted
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AdvanceOldestCommitTsXid(oldestXact: TransactionId) {
    LWLockAcquire(CommitTsLock(), LW_EXCLUSIVE);
    if (*TransamVariables).oldestCommitTsXid != InvalidTransactionId
        && TransactionIdPrecedes((*TransamVariables).oldestCommitTsXid, oldestXact)
    {
        (*TransamVariables).oldestCommitTsXid = oldestXact;
    }
    LWLockRelease(CommitTsLock());
}

/*
 * Decide whether a commitTS page number is "older" for truncation purposes.
 * Analogous to CLOGPagePrecedes().
 *
 * At default BLCKSZ, (1 << 31) % COMMIT_TS_XACTS_PER_PAGE == 128.  This
 * introduces differences compared to CLOG and the other SLRUs having (1 <<
 * 31) % per_page == 0.  This function never tests exactly
 * TransactionIdPrecedes(x-2^31, x).  When the system reaches xidStopLimit,
 * there are two possible counts of page boundaries between oldestXact and the
 * latest XID assigned, depending on whether oldestXact is within the first
 * 128 entries of its page.  Since this function doesn't know the location of
 * oldestXact within page2, it returns false for one page that actually is
 * expendable.  This is a wider (yet still negligible) version of the
 * truncation opportunity that CLOGPagePrecedes() cannot recognize.
 *
 * For the sake of a worked example, number entries with decimal values such
 * that page1==1 entries range from 1.0 to 1.999.  Let N+0.15 be the number of
 * pages that 2^31 entries will span (N is an integer).  If oldestXact=N+2.1,
 * then the final safe XID assignment leaves newestXact=1.95.  We keep page 2,
 * because entry=2.85 is the border that toggles whether entries precede the
 * last entry of the oldestXact page.  While page 2 is expendable at
 * oldestXact=N+2.1, it would be precious at oldestXact=N+2.9.
 */
/*
 * Each product is computed in size_t (the page truncated to uint32, then
 * converted, times the size_t COMMIT_TS_XACTS_PER_PAGE: below 2^42) and
 * truncated to the TransactionId on assignment; the additions wrap in
 * uint32 as in the C.  `xid2 + COMMIT_TS_XACTS_PER_PAGE - 1` is computed in
 * size_t (below 2^33) and converted to the TransactionId parameter.
 */
unsafe extern "C" fn CommitTsPagePrecedes(page1: int64, page2: int64) -> bool {
    let mut xid1: TransactionId;
    let mut xid2: TransactionId;

    xid1 =
        ((page1 as TransactionId) as Size).wrapping_mul(COMMIT_TS_XACTS_PER_PAGE) as TransactionId;
    xid1 = xid1.wrapping_add(FirstNormalTransactionId + 1);
    xid2 =
        ((page2 as TransactionId) as Size).wrapping_mul(COMMIT_TS_XACTS_PER_PAGE) as TransactionId;
    xid2 = xid2.wrapping_add(FirstNormalTransactionId + 1);

    TransactionIdPrecedes(xid1, xid2)
        && TransactionIdPrecedes(
            xid1,
            (xid2 as Size)
                .wrapping_add(COMMIT_TS_XACTS_PER_PAGE)
                .wrapping_sub(1) as TransactionId,
        )
}

unsafe extern "C" fn commit_ts_errdetail_for_io_error(opaque_data: *const c_void) -> c_int {
    let xid: TransactionId = *(opaque_data as *const TransactionId);

    errdetail!("Could not access commit timestamp of transaction %u.", xid)
}

/*
 * Write a TRUNCATE xlog record
 */
unsafe fn WriteTruncateXlogRec(pageno: int64, oldestXid: TransactionId) {
    let mut xlrec = MaybeUninit::<xl_commit_ts_truncate>::uninit();

    (*xlrec.as_mut_ptr()).pageno = pageno;
    (*xlrec.as_mut_ptr()).oldestXid = oldestXid;

    XLogBeginInsert();
    /* (the size_t SizeOfCommitTsTruncate is converted to the uint32 parameter) */
    XLogRegisterData(
        xlrec.as_ptr().cast::<c_void>(),
        SizeOfCommitTsTruncate as uint32,
    );
    let _ = XLogInsert(RM_COMMIT_TS_ID as RmgrId, COMMIT_TS_TRUNCATE as uint8);
}

/*
 * CommitTS resource manager's routines
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn commit_ts_redo(record: *mut XLogReaderState) {
    pg_func!(commit_ts_redo);
    /* (the uint8 is promoted to int for the mask; the result is converted back) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /* Backup blocks are not used in commit_ts records */
    Assert!(!XLogRecHasAnyBlockRefs(record));

    if info as c_int == COMMIT_TS_ZEROPAGE {
        /* uninitialized in the C; memcpy() fills it */
        let mut pageno: int64 = 0;

        memcpy(
            (&raw mut pageno).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<int64>(),
        );
        SimpleLruZeroAndWritePage(CommitTsCtl(), pageno);
    } else if info as c_int == COMMIT_TS_TRUNCATE {
        let trunc: *mut xl_commit_ts_truncate =
            XLogRecGetData(record) as *mut xl_commit_ts_truncate;

        AdvanceOldestCommitTsXid((*trunc).oldestXid);

        /*
         * During XLOG replay, latest_page_number isn't set up yet; insert a
         * suitable value to bypass the sanity test in SimpleLruTruncate.
         */
        /* (the int64 page number is converted to the uint64 parameter) */
        pg_atomic_write_u64(
            &raw mut (*(*CommitTsCtl()).shared).latest_page_number,
            (*trunc).pageno as uint64,
        );

        SimpleLruTruncate(CommitTsCtl(), (*trunc).pageno);
    } else {
        /* (the uint8 is promoted to int, printed with %u) */
        elog!(PANIC, "commit_ts_redo: unknown op code %u", info as c_uint);
    }
}

/*
 * Entrypoint for sync.c to sync commit_ts files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn committssyncfiletag(ftag: *const FileTag, path: *mut c_char) -> c_int {
    SlruSyncFileTag(CommitTsCtl(), ftag, path)
}
