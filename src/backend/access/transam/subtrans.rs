/*-------------------------------------------------------------------------
 *
 * subtrans.rs
 *		PostgreSQL subtransaction-log manager
 *
 * The pg_subtrans manager is a pg_xact-like manager that stores the parent
 * transaction Id for each transaction.  It is a fundamental part of the
 * nested transactions implementation.  A main transaction has a parent
 * of InvalidTransactionId, and each subtransaction has its immediate parent.
 * The tree can easily be walked from child to parent, but not in the
 * opposite direction.
 *
 * This code is based on xact.c, but the robustness requirements
 * are completely different from pg_xact, because we only need to remember
 * pg_subtrans information for currently-open transactions.  Thus, there is
 * no need to preserve data over a crash and restart.
 *
 * There are no XLOG interactions since we do not care about preserving
 * data across crashes.  During database startup, we simply force the
 * currently-active page of SUBTRANS to zeroes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/subtrans.rs
 *
 * Ported from subtrans.c.
 *
 * Port notes.
 *
 * The TRACE_POSTGRESQL_SUBTRANS_CHECKPOINT_* probes, like every probe in a
 * build without dtrace, expand to "do {} while (0)"; they are kept as
 * comments, in place.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(SubTransSetParent(_, _));
pg_check_decl!(SubTransGetParent(_));
pg_check_decl!(SubTransGetTopmostTransaction(_));
pg_check_decl!(check_subtrans_buffers(_, _, _));
pg_check_decl!(BootStrapSUBTRANS());
pg_check_decl!(StartupSUBTRANS(_));
pg_check_decl!(CheckPointSUBTRANS());
pg_check_decl!(ExtendSUBTRANS(_));
pg_check_decl!(TruncateSUBTRANS(_));

/*
 * Defines for SubTrans page sizes.  A page is the same BLCKSZ as is used
 * everywhere else in Postgres.
 *
 * Note: because TransactionIds are 32 bits and wrap around at 0xFFFFFFFF,
 * SubTrans page numbering also wraps around at
 * 0xFFFFFFFF/SUBTRANS_XACTS_PER_PAGE, and segment numbering at
 * 0xFFFFFFFF/SUBTRANS_XACTS_PER_PAGE/SLRU_PAGES_PER_SEGMENT.  We need take no
 * explicit notice of that fact in this module, except when comparing segment
 * and page numbers in TruncateSUBTRANS (see SubTransPagePrecedes) and zeroing
 * them in StartupSUBTRANS.
 */

/* We need four bytes per xact */
/*
 * #define SUBTRANS_XACTS_PER_PAGE (BLCKSZ / sizeof(TransactionId))
 *
 * The int BLCKSZ is converted to size_t; the quotient is a size_t.
 */
const SUBTRANS_XACTS_PER_PAGE: Size = BLCKSZ as Size / size_of::<TransactionId>();

/*
 * Although we return an int64 the actual value can't currently exceed
 * 0xFFFFFFFF/SUBTRANS_XACTS_PER_PAGE.
 */
/* (the TransactionId is converted to int64 for the division) */
#[inline(always)]
fn TransactionIdToPage(xid: TransactionId) -> int64 {
    xid as int64 / SUBTRANS_XACTS_PER_PAGE as int64
}

/*
 * #define TransactionIdToEntry(xid) ((xid) % (TransactionId) SUBTRANS_XACTS_PER_PAGE)
 *
 * Every caller passes a TransactionId, so the remainder is a uint32.
 */
#[inline(always)]
fn TransactionIdToEntry(xid: TransactionId) -> TransactionId {
    xid % (SUBTRANS_XACTS_PER_PAGE as TransactionId)
}

/*
 * static void SUBTRANSShmemRequest(void *arg);
 * static void SUBTRANSShmemInit(void *arg);
 * static bool SubTransPagePrecedes(int64 page1, int64 page2);
 * static int	subtrans_errdetail_for_io_error(const void *opaque_data);
 */

#[unsafe(no_mangle)]
pub static SUBTRANSShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(SUBTRANSShmemRequest),
    init_fn: Some(SUBTRANSShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* SUBTRANSShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::SUBTRANSShmemCallbacks,
            &raw const SUBTRANSShmemCallbacks,
        ];
    }
};

/*
 * Link to shared-memory data structures for SUBTRANS control
 */
static mut SubTransSlruDesc: SlruDesc = unsafe { zeroed() };

/* #define SubTransCtl  (&SubTransSlruDesc) */
#[inline(always)]
fn SubTransCtl() -> *mut SlruDesc {
    &raw mut SubTransSlruDesc
}

/*
 * Record the parent of a subtransaction in the subtrans log.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SubTransSetParent(xid: TransactionId, parent: TransactionId) {
    let pageno: int64 = TransactionIdToPage(xid);
    /* (the uint32 remainder, below 2048, is converted to int) */
    let entryno: c_int = TransactionIdToEntry(xid) as c_int;
    let slotno: c_int;
    let lock: *mut LWLock;
    let mut ptr: *mut TransactionId;

    Assert!(TransactionIdIsValid(parent));
    Assert!(TransactionIdFollows(xid, parent));

    lock = SimpleLruGetBankLock(SubTransCtl(), pageno);
    LWLockAcquire(lock, LW_EXCLUSIVE);

    slotno = SimpleLruReadPage(
        SubTransCtl(),
        pageno,
        true,
        (&raw const xid).cast::<c_void>(),
    );
    ptr = *(*(*SubTransCtl()).shared)
        .page_buffer
        .offset(slotno as isize) as *mut TransactionId;
    ptr = ptr.offset(entryno as isize);

    /*
     * It's possible we'll try to set the parent xid multiple times but we
     * shouldn't ever be changing the xid from one valid xid to another valid
     * xid, which would corrupt the data structure.
     */
    if *ptr != parent {
        Assert!(*ptr == InvalidTransactionId);
        *ptr = parent;
        *(*(*SubTransCtl()).shared)
            .page_dirty
            .offset(slotno as isize) = true;
    }

    LWLockRelease(lock);
}

/*
 * Interrogate the parent of a transaction in the subtrans log.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SubTransGetParent(xid: TransactionId) -> TransactionId {
    let pageno: int64 = TransactionIdToPage(xid);
    /* (the uint32 remainder, below 2048, is converted to int) */
    let entryno: c_int = TransactionIdToEntry(xid) as c_int;
    let slotno: c_int;
    let mut ptr: *mut TransactionId;
    let parent: TransactionId;

    /* Can't ask about stuff that might not be around anymore */
    Assert!(TransactionIdFollowsOrEquals(xid, TransactionXmin));

    /* Bootstrap and frozen XIDs have no parent */
    if !TransactionIdIsNormal(xid) {
        return InvalidTransactionId;
    }

    /* lock is acquired by SimpleLruReadPage_ReadOnly */

    slotno = SimpleLruReadPage_ReadOnly(SubTransCtl(), pageno, (&raw const xid).cast::<c_void>());
    ptr = *(*(*SubTransCtl()).shared)
        .page_buffer
        .offset(slotno as isize) as *mut TransactionId;
    ptr = ptr.offset(entryno as isize);

    parent = *ptr;

    LWLockRelease(SimpleLruGetBankLock(SubTransCtl(), pageno));

    parent
}

/*
 * SubTransGetTopmostTransaction
 *
 * Returns the topmost transaction of the given transaction id.
 *
 * Because we cannot look back further than TransactionXmin, it is possible
 * that this function will lie and return an intermediate subtransaction ID
 * instead of the true topmost parent ID.  This is OK, because in practice
 * we only care about detecting whether the topmost parent is still running
 * or is part of a current snapshot's list of still-running transactions.
 * Therefore, any XID before TransactionXmin is as good as any other.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SubTransGetTopmostTransaction(xid: TransactionId) -> TransactionId {
    pg_func!(SubTransGetTopmostTransaction);
    let mut parentXid: TransactionId = xid;
    let mut previousXid: TransactionId = xid;

    /* Can't ask about stuff that might not be around anymore */
    Assert!(TransactionIdFollowsOrEquals(xid, TransactionXmin));

    while TransactionIdIsValid(parentXid) {
        previousXid = parentXid;
        if TransactionIdPrecedes(parentXid, TransactionXmin) {
            break;
        }
        parentXid = SubTransGetParent(parentXid);

        /*
         * By convention the parent xid gets allocated first, so should always
         * precede the child xid. Anything else points to a corrupted data
         * structure that could lead to an infinite loop, so exit.
         */
        if !TransactionIdPrecedes(parentXid, previousXid) {
            elog!(
                ERROR,
                "pg_subtrans contains invalid entry: xid %u points to parent xid %u",
                previousXid,
                parentXid
            );
        }
    }

    Assert!(TransactionIdIsValid(previousXid));

    previousXid
}

/*
 * Number of shared SUBTRANS buffers.
 *
 * If asked to autotune, use 2MB for every 1GB of shared buffers, up to 8MB.
 * Otherwise just cap the configured amount to be between 16 and the maximum
 * allowed.
 */
unsafe fn SUBTRANSShmemBuffers() -> c_int {
    /* auto-tune based on shared buffers */
    if subtransaction_buffers == 0 {
        return SimpleLruAutotuneBuffers(512, 1024);
    }

    Min(Max(16, subtransaction_buffers), SLRU_MAX_ALLOWED_BUFFERS)
}

/*
 * Register shared memory for SUBTRANS
 */
#[allow(unused_variables)]
unsafe extern "C" fn SUBTRANSShmemRequest(arg: *mut c_void) {
    /* If auto-tuning is requested, now is the time to do it */
    if subtransaction_buffers == 0 {
        let mut buf: [c_char; 32] = [0; 32];

        snprintf!(
            buf.as_mut_ptr(),
            size_of_val(&buf),
            "%d",
            SUBTRANSShmemBuffers()
        );
        SetConfigOption(
            c"subtransaction_buffers".as_ptr(),
            buf.as_ptr(),
            PGC_POSTMASTER,
            PGC_S_DYNAMIC_DEFAULT,
        );

        /*
         * We prefer to report this value's source as PGC_S_DYNAMIC_DEFAULT.
         * However, if the DBA explicitly set subtransaction_buffers = 0 in
         * the config file, then PGC_S_DYNAMIC_DEFAULT will fail to override
         * that and we must force the matter with PGC_S_OVERRIDE.
         */
        if subtransaction_buffers == 0 {
            /* failed to apply it? */
            SetConfigOption(
                c"subtransaction_buffers".as_ptr(),
                buf.as_ptr(),
                PGC_POSTMASTER,
                PGC_S_OVERRIDE,
            );
        }
    }
    Assert!(subtransaction_buffers != 0);

    SimpleLruRequest!(
        desc: &raw mut SubTransSlruDesc,
        name: c"subtransaction".as_ptr(),
        Dir: c"pg_subtrans".as_ptr(),
        long_segment_names: false,

        nslots: SUBTRANSShmemBuffers(),

        sync_handler: SYNC_HANDLER_NONE,
        PagePrecedes: Some(SubTransPagePrecedes),
        errdetail_for_io_error: Some(subtrans_errdetail_for_io_error),

        buffer_tranche_id: LWTRANCHE_SUBTRANS_BUFFER as c_int,
        bank_tranche_id: LWTRANCHE_SUBTRANS_SLRU as c_int,
    );
}

#[allow(unused_variables)]
unsafe extern "C" fn SUBTRANSShmemInit(arg: *mut c_void) {
    /* (the size_t SUBTRANS_XACTS_PER_PAGE is converted to the int parameter) */
    SlruPagePrecedesUnitTests(SubTransCtl(), SUBTRANS_XACTS_PER_PAGE as c_int);
}

/*
 * GUC check_hook for subtransaction_buffers
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_subtrans_buffers(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    check_slru_buffers(c"subtransaction_buffers".as_ptr(), newval)
}

/*
 * This func must be called ONCE on system install.  It creates
 * the initial SUBTRANS segment.  (The SUBTRANS directory is assumed to
 * have been created by the initdb shell script, and SUBTRANSShmemInit
 * must have been called already.)
 *
 * Note: it's not really necessary to create the initial segment now,
 * since slru.c would create it on first write anyway.  But we may as well
 * do it to be sure the directory is set up correctly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BootStrapSUBTRANS() {
    /* Zero the initial page and flush it to disk */
    SimpleLruZeroAndWritePage(SubTransCtl(), 0);
}

/*
 * This must be called ONCE during postmaster or standalone-backend startup,
 * after StartupXLOG has initialized TransamVariables->nextXid.
 *
 * oldestActiveXID is the oldest XID of any prepared transaction, or nextXid
 * if there are none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupSUBTRANS(oldestActiveXID: TransactionId) {
    let nextXid: FullTransactionId;
    let mut startPage: int64;
    let endPage: int64;
    let mut prevlock: *mut LWLock = null_mut();
    let mut lock: *mut LWLock;

    /*
     * Since we don't expect pg_subtrans to be valid across crashes, we
     * initialize the currently-active page(s) to zeroes during startup.
     * Whenever we advance into a new page, ExtendSUBTRANS will likewise zero
     * the new page without regard to whatever was previously on disk.
     */
    startPage = TransactionIdToPage(oldestActiveXID);
    nextXid = (*TransamVariables).nextXid;
    endPage = TransactionIdToPage(XidFromFullTransactionId(nextXid));

    loop {
        lock = SimpleLruGetBankLock(SubTransCtl(), startPage);
        if prevlock != lock {
            if !prevlock.is_null() {
                LWLockRelease(prevlock);
            }
            LWLockAcquire(lock, LW_EXCLUSIVE);
            prevlock = lock;
        }

        let _ = SimpleLruZeroPage(SubTransCtl(), startPage);
        if startPage == endPage {
            break;
        }

        startPage = startPage.wrapping_add(1);
        /* must account for wraparound */
        if startPage > TransactionIdToPage(MaxTransactionId) {
            startPage = 0;
        }
    }

    LWLockRelease(lock);
}

/*
 * Perform a checkpoint --- either during shutdown, or on-the-fly
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointSUBTRANS() {
    /*
     * Write dirty SUBTRANS pages to disk
     *
     * This is not actually necessary from a correctness point of view. We do
     * it merely to improve the odds that writing of dirty pages is done by
     * the checkpoint process and not by backends.
     */
    /* TRACE_POSTGRESQL_SUBTRANS_CHECKPOINT_START(true); */
    SimpleLruWriteAll(SubTransCtl(), true);
    /* TRACE_POSTGRESQL_SUBTRANS_CHECKPOINT_DONE(true); */
}

/*
 * Make sure that SUBTRANS has room for a newly-allocated XID.
 *
 * NB: this is called while holding XidGenLock.  We want it to be very fast
 * most of the time; even when it's not so fast, no actual I/O need happen
 * unless we're forced to write out a dirty subtrans page to make room
 * in shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtendSUBTRANS(newestXact: TransactionId) {
    let pageno: int64;
    let lock: *mut LWLock;

    /*
     * No work except at first XID of a page.  But beware: just after
     * wraparound, the first XID of page zero is FirstNormalTransactionId.
     */
    if TransactionIdToEntry(newestXact) != 0
        && !TransactionIdEquals(newestXact, FirstNormalTransactionId)
    {
        return;
    }

    pageno = TransactionIdToPage(newestXact);

    lock = SimpleLruGetBankLock(SubTransCtl(), pageno);
    LWLockAcquire(lock, LW_EXCLUSIVE);

    /* Zero the page */
    SimpleLruZeroPage(SubTransCtl(), pageno);

    LWLockRelease(lock);
}

/*
 * Remove all SUBTRANS segments before the one holding the passed transaction ID
 *
 * oldestXact is the oldest TransactionXmin of any running transaction.  This
 * is called only during checkpoint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TruncateSUBTRANS(mut oldestXact: TransactionId) {
    let cutoffPage: int64;

    /*
     * The cutoff point is the start of the segment containing oldestXact. We
     * pass the *page* containing oldestXact to SimpleLruTruncate.  We step
     * back one transaction to avoid passing a cutoff page that hasn't been
     * created yet in the rare case that oldestXact would be the first item on
     * a page and oldestXact == next XID.  In that case, if we didn't subtract
     * one, we'd trigger SimpleLruTruncate's wraparound detection.
     */
    TransactionIdRetreat(&raw mut oldestXact);
    cutoffPage = TransactionIdToPage(oldestXact);

    SimpleLruTruncate(SubTransCtl(), cutoffPage);
}

/*
 * Decide whether a SUBTRANS page number is "older" for truncation purposes.
 * Analogous to CLOGPagePrecedes().
 */
/*
 * Each product is computed in size_t (the page truncated to uint32, then
 * converted, times the size_t SUBTRANS_XACTS_PER_PAGE: below 2^43) and
 * truncated to the TransactionId on assignment; the additions wrap in uint32
 * as in the C.  `xid2 + SUBTRANS_XACTS_PER_PAGE - 1` is computed in size_t
 * (below 2^33) and converted to the TransactionId parameter.
 */
unsafe extern "C" fn SubTransPagePrecedes(page1: int64, page2: int64) -> bool {
    let mut xid1: TransactionId;
    let mut xid2: TransactionId;

    xid1 =
        ((page1 as TransactionId) as Size).wrapping_mul(SUBTRANS_XACTS_PER_PAGE) as TransactionId;
    xid1 = xid1.wrapping_add(FirstNormalTransactionId + 1);
    xid2 =
        ((page2 as TransactionId) as Size).wrapping_mul(SUBTRANS_XACTS_PER_PAGE) as TransactionId;
    xid2 = xid2.wrapping_add(FirstNormalTransactionId + 1);

    TransactionIdPrecedes(xid1, xid2)
        && TransactionIdPrecedes(
            xid1,
            (xid2 as Size)
                .wrapping_add(SUBTRANS_XACTS_PER_PAGE)
                .wrapping_sub(1) as TransactionId,
        )
}

unsafe extern "C" fn subtrans_errdetail_for_io_error(opaque_data: *const c_void) -> c_int {
    let xid: TransactionId = *(opaque_data as *const TransactionId);

    errdetail!(
        "Could not access subtransaction status of transaction %u.",
        xid
    )
}
