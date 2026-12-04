/*-------------------------------------------------------------------------
 *
 * xlogutils.rs
 *
 * PostgreSQL write-ahead log manager utility routines
 *
 * This file contains support routines that are used by XLOG replay functions.
 * None of this code is used during normal system operation.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/xlogutils.rs
 *
 * Ported from xlogutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, errno};
use pg_sys::*;

pg_check_decl!(XLogHaveInvalidPages());
pg_check_decl!(XLogCheckInvalidPages());
pg_check_decl!(XLogReadBufferForRedo(_, _, _));
pg_check_decl!(XLogInitBufferForRedo(_, _));
pg_check_decl!(XLogFlushBufferForRedoIfInit(_, _, _));
pg_check_decl!(XLogReadBufferForRedoExtended(_, _, _, _, _));
pg_check_decl!(XLogReadBufferExtended(_, _, _, _, _));
pg_check_decl!(CreateFakeRelcacheEntry(_));
pg_check_decl!(FreeFakeRelcacheEntry(_));
pg_check_decl!(XLogDropRelation(_, _));
pg_check_decl!(XLogDropDatabase(_));
pg_check_decl!(XLogTruncateRelation(_, _, _));
pg_check_decl!(XLogReadDetermineTimeline(_, _, _, _));
pg_check_decl!(wal_segment_open(_, _, _));
pg_check_decl!(wal_segment_close(_));
pg_check_decl!(read_local_xlog_page(_, _, _, _, _));
pg_check_decl!(read_local_xlog_page_no_wait(_, _, _, _, _));
pg_check_decl!(WALReadRaiseError(_));

/* GUC variable */
#[unsafe(no_mangle)]
pub static mut ignore_invalid_pages: bool = false;

/*
 * Are we doing recovery from XLOG?
 *
 * This is only ever true in the startup process; it should be read as meaning
 * "this process is replaying WAL records", rather than "the system is in
 * recovery mode".  It should be examined primarily by functions that need
 * to act differently when called from a WAL redo function (e.g., to skip WAL
 * logging).  To check whether the system is in recovery regardless of which
 * process you're running in, use RecoveryInProgress() but only after shared
 * memory startup and lock initialization.
 *
 * This is updated from xlog.c and xlogrecovery.c, but lives here because
 * it's mostly read by WAL redo functions.
 */
#[unsafe(no_mangle)]
pub static mut InRecovery: bool = false;

/* Are we in Hot Standby mode? Only valid in startup process, see xlogutils.h */
#[unsafe(no_mangle)]
pub static mut standbyState: HotStandbyState = STANDBY_DISABLED;

/* the three variables have the types access/xlogutils.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::ignore_invalid_pages,
            &raw mut ignore_invalid_pages,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::InRecovery, &raw mut InRecovery];
        let _: [*mut HotStandbyState; 2] = [&raw mut pg_sys::standbyState, &raw mut standbyState];
    }
};

/*
 * During XLOG replay, we may see XLOG records for incremental updates of
 * pages that no longer exist, because their relation was later dropped or
 * truncated.  (Note: this is only possible when full_page_writes = OFF,
 * since when it's ON, the first reference we see to a page should always
 * be a full-page rewrite not an incremental update.)  Rather than simply
 * ignoring such records, we make a note of the referenced page, and then
 * complain if we don't actually see a drop or truncate covering the page
 * later in replay.
 */
#[repr(C)]
struct xl_invalid_page_key {
    locator: RelFileLocator, /* the relation */
    forkno: ForkNumber,      /* the fork number */
    blkno: BlockNumber,      /* the page */
}

#[repr(C)]
struct xl_invalid_page {
    key: xl_invalid_page_key, /* hash key ... must be first */
    present: bool,            /* page existed but contained zeroes */
}

/* the layouts of the C's structs (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<xl_invalid_page_key>() == 20);
const _: () = assert!(align_of::<xl_invalid_page_key>() == 4);
const _: () = assert!(offset_of!(xl_invalid_page_key, locator) == 0);
const _: () = assert!(offset_of!(xl_invalid_page_key, forkno) == 12);
const _: () = assert!(offset_of!(xl_invalid_page_key, blkno) == 16);
const _: () = assert!(size_of::<xl_invalid_page>() == 24);
const _: () = assert!(align_of::<xl_invalid_page>() == 4);
const _: () = assert!(offset_of!(xl_invalid_page, key) == 0);
const _: () = assert!(offset_of!(xl_invalid_page, present) == 20);

static mut invalid_page_tab: *mut HTAB = null_mut();

/*
 * static int	read_local_xlog_page_guts(XLogReaderState *state, XLogRecPtr targetPagePtr,
 *									  int reqLen, XLogRecPtr targetRecPtr,
 *									  char *cur_page, bool wait_for_wal);
 */

/* Report a reference to an invalid page */
unsafe fn report_invalid_page(
    elevel: c_int,
    locator: RelFileLocator,
    forkno: ForkNumber,
    blkno: BlockNumber,
    present: bool,
) {
    pg_func!(report_invalid_page);
    let path: RelPathStr = relpathperm(locator, forkno);

    if present {
        elog!(
            elevel,
            "page %u of relation %s is uninitialized",
            blkno,
            path.str_.as_ptr()
        );
    } else {
        elog!(
            elevel,
            "page %u of relation %s does not exist",
            blkno,
            path.str_.as_ptr()
        );
    }
}

/* Log a reference to an invalid page */
unsafe fn log_invalid_page(
    locator: RelFileLocator,
    forkno: ForkNumber,
    blkno: BlockNumber,
    present: bool,
) {
    pg_func!(log_invalid_page);
    let mut key = MaybeUninit::<xl_invalid_page_key>::uninit();
    let hentry: *mut xl_invalid_page;
    /* uninitialized in the C; hash_search() sets it */
    let mut found: bool = false;

    /*
     * Once recovery has reached a consistent state, the invalid-page table
     * should be empty and remain so. If a reference to an invalid page is
     * found after consistency is reached, PANIC immediately. This might seem
     * aggressive, but it's better than letting the invalid reference linger
     * in the hash table until the end of recovery and PANIC there, which
     * might come only much later if this is a standby server.
     */
    if reachedConsistency {
        report_invalid_page(WARNING, locator, forkno, blkno, present);
        elog!(
            if ignore_invalid_pages { WARNING } else { PANIC },
            "WAL contains references to invalid pages"
        );
    }

    /*
     * Log references to invalid pages at DEBUG1 level.  This allows some
     * tracing of the cause (note the elog context mechanism will tell us
     * something about the XLOG record that generated the reference).
     */
    if message_level_is_interesting(DEBUG1) {
        report_invalid_page(DEBUG1, locator, forkno, blkno, present);
    }

    if invalid_page_tab.is_null() {
        /* create hash table when first needed */
        /* uninitialized in the C */
        let mut ctl: HASHCTL = MaybeUninit::zeroed().assume_init();

        ctl.keysize = size_of::<xl_invalid_page_key>();
        ctl.entrysize = size_of::<xl_invalid_page>();

        invalid_page_tab = hash_create(
            c"XLOG invalid-page table".as_ptr(),
            100,
            &raw mut ctl,
            HASH_ELEM | HASH_BLOBS,
        );
    }

    /* we currently assume xl_invalid_page_key contains no padding */
    (*key.as_mut_ptr()).locator = locator;
    (*key.as_mut_ptr()).forkno = forkno;
    (*key.as_mut_ptr()).blkno = blkno;
    hentry = hash_search(
        invalid_page_tab,
        key.as_ptr().cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut xl_invalid_page;

    if !found {
        /* hash_search already filled in the key */
        (*hentry).present = present;
    } else {
        /* repeat reference ... leave "present" as it was */
    }
}

/* Forget any invalid pages >= minblkno, because they've been dropped */
unsafe fn forget_invalid_pages(locator: RelFileLocator, forkno: ForkNumber, minblkno: BlockNumber) {
    pg_func!(forget_invalid_pages);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut xl_invalid_page;

    if invalid_page_tab.is_null() {
        return; /* nothing to do */
    }

    hash_seq_init(status.as_mut_ptr(), invalid_page_tab);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut xl_invalid_page;
        if hentry.is_null() {
            break;
        }
        if RelFileLocatorEquals((*hentry).key.locator, locator)
            && (*hentry).key.forkno == forkno
            && (*hentry).key.blkno >= minblkno
        {
            elog!(
                DEBUG2,
                "page %u of relation %s has been dropped",
                (*hentry).key.blkno,
                relpathperm((*hentry).key.locator, forkno).str_.as_ptr()
            );

            if hash_search(
                invalid_page_tab,
                (&raw const (*hentry).key).cast::<c_void>(),
                HASH_REMOVE,
                null_mut(),
            )
            .is_null()
            {
                elog!(ERROR, "hash table corrupted");
            }
        }
    }
}

/* Forget any invalid pages in a whole database */
unsafe fn forget_invalid_pages_db(dbid: Oid) {
    pg_func!(forget_invalid_pages_db);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut xl_invalid_page;

    if invalid_page_tab.is_null() {
        return; /* nothing to do */
    }

    hash_seq_init(status.as_mut_ptr(), invalid_page_tab);

    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut xl_invalid_page;
        if hentry.is_null() {
            break;
        }
        if (*hentry).key.locator.dbOid == dbid {
            elog!(
                DEBUG2,
                "page %u of relation %s has been dropped",
                (*hentry).key.blkno,
                relpathperm((*hentry).key.locator, (*hentry).key.forkno)
                    .str_
                    .as_ptr()
            );

            if hash_search(
                invalid_page_tab,
                (&raw const (*hentry).key).cast::<c_void>(),
                HASH_REMOVE,
                null_mut(),
            )
            .is_null()
            {
                elog!(ERROR, "hash table corrupted");
            }
        }
    }
}

/* Are there any unresolved references to invalid pages? */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogHaveInvalidPages() -> bool {
    if !invalid_page_tab.is_null() && hash_get_num_entries(invalid_page_tab) > 0 {
        return true;
    }
    false
}

/* Complain about any remaining invalid-page entries */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogCheckInvalidPages() {
    pg_func!(XLogCheckInvalidPages);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut hentry: *mut xl_invalid_page;
    let mut foundone: bool = false;

    if invalid_page_tab.is_null() {
        return; /* nothing to do */
    }

    hash_seq_init(status.as_mut_ptr(), invalid_page_tab);

    /*
     * Our strategy is to emit WARNING messages for all remaining entries and
     * only PANIC after we've dumped all the available info.
     */
    loop {
        hentry = hash_seq_search(status.as_mut_ptr()) as *mut xl_invalid_page;
        if hentry.is_null() {
            break;
        }
        report_invalid_page(
            WARNING,
            (*hentry).key.locator,
            (*hentry).key.forkno,
            (*hentry).key.blkno,
            (*hentry).present,
        );
        foundone = true;
    }

    if foundone {
        elog!(
            if ignore_invalid_pages { WARNING } else { PANIC },
            "WAL contains references to invalid pages"
        );
    }

    hash_destroy(invalid_page_tab);
    invalid_page_tab = null_mut();
}

/*
 * XLogReadBufferForRedo
 *		Read a page during XLOG replay
 *
 * Reads a block referenced by a WAL record into shared buffer cache, and
 * determines what needs to be done to redo the changes to it.  If the WAL
 * record includes a full-page image of the page, it is restored.
 *
 * 'record.EndRecPtr' is compared to the page's LSN to determine if the record
 * has already been replayed.  'block_id' is the ID number the block was
 * registered with, when the WAL record was created.
 *
 * Returns one of the following:
 *
 *	BLK_NEEDS_REDO	- changes from the WAL record need to be applied
 *	BLK_DONE		- block doesn't need replaying
 *	BLK_RESTORED	- block was restored from a full-page image included in
 *					  the record
 *	BLK_NOTFOUND	- block was not found (because it was truncated away by
 *					  an operation later in the WAL stream)
 *
 * On return, the buffer is locked in exclusive-mode, and returned in *buf.
 * Note that the buffer is locked and returned even if it doesn't need
 * replaying.  (Getting the buffer lock is not really necessary during
 * single-process crash recovery, but some subroutines such as MarkBufferDirty
 * will complain if we don't have the lock.  In hot standby mode it's
 * definitely necessary.)
 *
 * Note: when a backup block is available in XLOG with the BKPIMAGE_APPLY flag
 * set, we restore it, even if the page in the database appears newer.  This
 * is to protect ourselves against database pages that were partially or
 * incorrectly written during a crash.  We assume that the XLOG data must be
 * good because it has passed a CRC check, while the database page might not
 * be.  This will force us to replay all subsequent modifications of the page
 * that appear in XLOG, rather than possibly ignoring them as already
 * applied, but that's not a huge drawback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReadBufferForRedo(
    record: *mut XLogReaderState,
    block_id: uint8,
    buf: *mut Buffer,
) -> XLogRedoAction {
    XLogReadBufferForRedoExtended(record, block_id, RBM_NORMAL, false, buf)
}

/*
 * Pin and lock a buffer referenced by a WAL record, for the purpose of
 * re-initializing it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogInitBufferForRedo(
    record: *mut XLogReaderState,
    block_id: uint8,
) -> Buffer {
    /* uninitialized in the C; XLogReadBufferForRedoExtended() sets it */
    let mut buf: Buffer = 0;

    XLogReadBufferForRedoExtended(record, block_id, RBM_ZERO_AND_LOCK, false, &raw mut buf);
    buf
}

/*
 * If a redo routine modified an init fork, flush the buffer immediately.
 *
 * At the end of crash recovery the init forks of unlogged relations are
 * copied to the main fork directly from disk, without going through shared
 * buffers. Therefore, redo routines that update init forks without
 * restoring a full-page image must call this after setting the page LSN and
 * marking the buffer dirty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogFlushBufferForRedoIfInit(
    record: *mut XLogReaderState,
    block_id: uint8,
    buffer: Buffer,
) {
    /* uninitialized in the C; XLogRecGetBlockTag() sets it */
    let mut forknum: ForkNumber = 0;

    Assert!(BufferIsValid(buffer));

    XLogRecGetBlockTag(record, block_id, null_mut(), &raw mut forknum, null_mut());
    if forknum == INIT_FORKNUM {
        FlushOneBuffer(buffer);
    }
}

/*
 * XLogReadBufferForRedoExtended
 *		Like XLogReadBufferForRedo, but with extra options.
 *
 * In RBM_ZERO_* modes, if the page doesn't exist, the relation is extended
 * with all-zeroes pages up to the referenced block number.  In
 * RBM_ZERO_AND_LOCK and RBM_ZERO_AND_CLEANUP_LOCK modes, the return value
 * is always BLK_NEEDS_REDO.
 *
 * (The RBM_ZERO_AND_CLEANUP_LOCK mode is redundant with the get_cleanup_lock
 * parameter. Do not use an inconsistent combination!)
 *
 * If 'get_cleanup_lock' is true, a "cleanup lock" is acquired on the buffer
 * using LockBufferForCleanup(), instead of a regular exclusive lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReadBufferForRedoExtended(
    record: *mut XLogReaderState,
    block_id: uint8,
    mode: ReadBufferMode,
    get_cleanup_lock: bool,
    buf: *mut Buffer,
) -> XLogRedoAction {
    pg_func!(XLogReadBufferForRedoExtended);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    /* uninitialized in the C; XLogRecGetBlockTagExtended() sets the four */
    let mut rlocator: RelFileLocator = MaybeUninit::zeroed().assume_init();
    let mut forknum: ForkNumber = 0;
    let mut blkno: BlockNumber = 0;
    let mut prefetch_buffer: Buffer = 0;
    let page: Page;
    let zeromode: bool;
    let willinit: bool;

    if !XLogRecGetBlockTagExtended(
        record,
        block_id,
        &raw mut rlocator,
        &raw mut forknum,
        &raw mut blkno,
        &raw mut prefetch_buffer,
    ) {
        /* Caller specified a bogus block_id */
        /* (the uint8 is promoted to int) */
        elog!(
            PANIC,
            "failed to locate backup block with ID %d in WAL record",
            block_id as c_int
        );
    }

    /*
     * Make sure that if the block is marked with WILL_INIT, the caller is
     * going to initialize it. And vice versa.
     */
    zeromode = mode == RBM_ZERO_AND_LOCK || mode == RBM_ZERO_AND_CLEANUP_LOCK;
    /* (the uint8 flags are promoted to int for the mask) */
    willinit =
        ((*XLogRecGetBlock(record, block_id as c_int)).flags as c_int & BKPBLOCK_WILL_INIT) != 0;
    if willinit && !zeromode {
        elog!(
            PANIC,
            "block with WILL_INIT flag in WAL record must be zeroed by redo routine"
        );
    }
    if !willinit && zeromode {
        elog!(
            PANIC,
            "block to be initialized in redo routine must be marked with WILL_INIT flag in the WAL record"
        );
    }

    /* If it has a full-page image and it should be restored, do it. */
    if XLogRecBlockImageApply(record, block_id as c_int) {
        Assert!(XLogRecHasBlockImage(record, block_id as c_int));
        *buf = XLogReadBufferExtended(
            rlocator,
            forknum,
            blkno,
            if get_cleanup_lock {
                RBM_ZERO_AND_CLEANUP_LOCK
            } else {
                RBM_ZERO_AND_LOCK
            },
            prefetch_buffer,
        );
        page = BufferGetPage(*buf);
        if !RestoreBlockImage(record, block_id, page as *mut c_char) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INTERNAL_ERROR),
                errmsg_internal!("%s", (*record).errormsg_buf)
            );
        }

        /*
         * The page may be uninitialized. If so, we can't set the LSN because
         * that would corrupt the page.
         */
        if !PageIsNew(page) {
            PageSetLSN(page, lsn);
        }

        MarkBufferDirty(*buf);

        /*
         * At the end of crash recovery the init forks of unlogged relations
         * are copied, without going through shared buffers. So we need to
         * force the on-disk state of init forks to always be in sync with the
         * state in shared buffers. Use XLogFlushBufferForRedoIfInit() for
         * redo routines that dirty init-fork buffers without restoring a
         * full-page image.
         */
        if forknum == INIT_FORKNUM {
            FlushOneBuffer(*buf);
        }

        BLK_RESTORED
    } else {
        *buf = XLogReadBufferExtended(rlocator, forknum, blkno, mode, prefetch_buffer);
        if BufferIsValid(*buf) {
            if mode != RBM_ZERO_AND_LOCK && mode != RBM_ZERO_AND_CLEANUP_LOCK {
                if get_cleanup_lock {
                    LockBufferForCleanup(*buf);
                } else {
                    LockBuffer(*buf, BUFFER_LOCK_EXCLUSIVE);
                }
            }
            if lsn <= PageGetLSN(BufferGetPage(*buf)) {
                BLK_DONE
            } else {
                BLK_NEEDS_REDO
            }
        } else {
            BLK_NOTFOUND
        }
    }
}

/*
 * XLogReadBufferExtended
 *		Read a page during XLOG replay
 *
 * This is functionally comparable to ReadBufferExtended. There's some
 * differences in the behavior wrt. the "mode" argument:
 *
 * In RBM_NORMAL mode, if the page doesn't exist, or contains all-zeroes, we
 * return InvalidBuffer. In this case the caller should silently skip the
 * update on this page. (In this situation, we expect that the page was later
 * dropped or truncated. If we don't see evidence of that later in the WAL
 * sequence, we'll complain at the end of WAL replay.)
 *
 * In RBM_ZERO_* modes, if the page doesn't exist, the relation is extended
 * with all-zeroes pages up to the given block number.
 *
 * In RBM_NORMAL_NO_LOG mode, we return InvalidBuffer if the page doesn't
 * exist, and we don't check for all-zeroes.  Thus, no log entry is made
 * to imply that the page should be dropped or truncated later.
 *
 * Optionally, recent_buffer can be used to provide a hint about the location
 * of the page in the buffer pool; it does not have to be correct, but avoids
 * a buffer mapping table probe if it is.
 *
 * NB: A redo function should normally not call this directly. To get a page
 * to modify, use XLogReadBufferForRedoExtended instead. It is important that
 * all pages modified by a WAL record are registered in the WAL records, or
 * they will be invisible to tools that need to know which pages are modified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReadBufferExtended(
    rlocator: RelFileLocator,
    forknum: ForkNumber,
    blkno: BlockNumber,
    mode: ReadBufferMode,
    recent_buffer: Buffer,
) -> Buffer {
    let lastblock: BlockNumber;
    let buffer: Buffer;
    let smgr: SMgrRelation;

    Assert!(blkno != P_NEW);

    /*
     * The C jumps forward to the label "recent_buffer_fast_path" from the
     * first test.  The block below runs from there to the label; leaving it
     * with "break" is the goto.
     */
    'recent_buffer_fast_path: {
        /* Do we have a clue where the buffer might be already? */
        if BufferIsValid(recent_buffer)
            && mode == RBM_NORMAL
            && ReadRecentBuffer(rlocator, forknum, blkno, recent_buffer)
        {
            buffer = recent_buffer;
            break 'recent_buffer_fast_path;
        }

        /* Open the relation at smgr level */
        smgr = smgropen(rlocator, INVALID_PROC_NUMBER);

        /*
         * Create the target file if it doesn't already exist.  This lets us cope
         * if the replay sequence contains writes to a relation that is later
         * deleted.  (The original coding of this routine would instead suppress
         * the writes, but that seems like it risks losing valuable data if the
         * filesystem loses an inode during a crash.  Better to write the data
         * until we are actually told to delete the file.)
         */
        smgrcreate(smgr, forknum, true);

        lastblock = smgrnblocks(smgr, forknum);

        if blkno < lastblock {
            /* page exists in file */
            buffer = ReadBufferWithoutRelcache(rlocator, forknum, blkno, mode, null_mut(), true);
        } else {
            /* hm, page doesn't exist in file */
            if mode == RBM_NORMAL {
                log_invalid_page(rlocator, forknum, blkno, false);
                return InvalidBuffer;
            }
            if mode == RBM_NORMAL_NO_LOG {
                return InvalidBuffer;
            }
            /* OK to extend the file */
            /* we do this in recovery only - no rel-extension lock needed */
            Assert!(InRecovery);
            /*
             * (the char persistence and the flags are converted to the
             * member's and parameter's types; blkno + 1 wraps in uint32)
             */
            buffer = ExtendBufferedRelTo(
                BMR_SMGR(smgr, RELPERSISTENCE_PERMANENT as c_char),
                forknum,
                null_mut(),
                (EB_PERFORMING_RECOVERY | EB_SKIP_EXTENSION_LOCK) as uint32,
                blkno.wrapping_add(1),
                mode,
            );
        }
    }

    /* recent_buffer_fast_path: */
    if mode == RBM_NORMAL {
        /* check that page has been initialized */
        let page: Page = BufferGetPage(buffer);

        /*
         * We assume that PageIsNew is safe without a lock. During recovery,
         * there should be no other backends that could modify the buffer at
         * the same time.
         */
        if PageIsNew(page) {
            ReleaseBuffer(buffer);
            log_invalid_page(rlocator, forknum, blkno, true);
            return InvalidBuffer;
        }
    }

    buffer
}

/*
 * Struct actually returned by CreateFakeRelcacheEntry, though the declared
 * return type is Relation.
 */
#[repr(C)]
struct FakeRelCacheEntryData {
    reldata: RelationData, /* Note: this must be first */
    pgc: FormData_pg_class,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(offset_of!(FakeRelCacheEntryData, reldata) == 0);
const _: () = assert!(offset_of!(FakeRelCacheEntryData, pgc) == size_of::<RelationData>());
const _: () = assert!(
    size_of::<FakeRelCacheEntryData>()
        == size_of::<RelationData>() + size_of::<FormData_pg_class>()
);
const _: () = assert!(size_of::<RelationData>() == 488);
const _: () = assert!(size_of::<FormData_pg_class>() == 144);
const _: () = assert!(size_of::<FakeRelCacheEntryData>() == 632);

type FakeRelCacheEntry = *mut FakeRelCacheEntryData;

/*
 * Create a fake relation cache entry for a physical relation
 *
 * It's often convenient to use the same functions in XLOG replay as in the
 * main codepath, but those functions typically work with a relcache entry.
 * We don't have a working relation cache during XLOG replay, but this
 * function can be used to create a fake relcache entry instead. Only the
 * fields related to physical storage, like rd_rel, are initialized, so the
 * fake entry is only usable in low-level operations like ReadBuffer().
 *
 * This is also used for syncing WAL-skipped files.
 *
 * Caller must free the returned entry with FreeFakeRelcacheEntry().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateFakeRelcacheEntry(rlocator: RelFileLocator) -> Relation {
    let fakeentry: FakeRelCacheEntry;
    let rel: Relation;

    /* Allocate the Relation struct and all related space in one block. */
    fakeentry = palloc0_object::<FakeRelCacheEntryData>();
    rel = fakeentry as Relation;

    (*rel).rd_rel = &raw mut (*fakeentry).pgc;
    (*rel).rd_locator = rlocator;

    /*
     * We will never be working with temp rels during recovery or while
     * syncing WAL-skipped files.
     */
    (*rel).rd_backend = INVALID_PROC_NUMBER;

    /* It must be a permanent table here */
    /* (the char constant is converted to the char member) */
    (*(*rel).rd_rel).relpersistence = RELPERSISTENCE_PERMANENT as c_char;

    /* We don't know the name of the relation; use relfilenumber instead */
    sprintf!(RelationGetRelationName(rel), "%u", rlocator.relNumber);

    /*
     * We set up the lockRelId in case anything tries to lock the dummy
     * relation.  Note that this is fairly bogus since relNumber may be
     * different from the relation's OID.  It shouldn't really matter though.
     * In recovery, we are running by ourselves and can't have any lock
     * conflicts.  While syncing, we already hold AccessExclusiveLock.
     */
    (*rel).rd_lockInfo.lockRelId.dbId = rlocator.dbOid;
    (*rel).rd_lockInfo.lockRelId.relId = rlocator.relNumber;

    /*
     * Set up a non-pinned SMgrRelation reference, so that we don't need to
     * worry about unpinning it on error.
     */
    (*rel).rd_smgr = smgropen(rlocator, INVALID_PROC_NUMBER);

    rel
}

/*
 * Free a fake relation cache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeFakeRelcacheEntry(fakerel: Relation) {
    pfree(fakerel.cast::<c_void>());
}

/*
 * Drop a relation during XLOG replay
 *
 * This is called when the relation is about to be deleted; we need to remove
 * any open "invalid-page" records for the relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogDropRelation(rlocator: RelFileLocator, forknum: ForkNumber) {
    forget_invalid_pages(rlocator, forknum, 0);
}

/*
 * Drop a whole database during XLOG replay
 *
 * As above, but for DROP DATABASE instead of dropping a single rel
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogDropDatabase(dbid: Oid) {
    /*
     * This is unnecessarily heavy-handed, as it will close SMgrRelation
     * objects for other databases as well. DROP DATABASE occurs seldom enough
     * that it's not worth introducing a variant of smgrdestroy for just this
     * purpose.
     */
    smgrdestroyall();

    forget_invalid_pages_db(dbid);
}

/*
 * Truncate a relation during XLOG replay
 *
 * We need to clean up any open "invalid-page" records for the dropped pages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogTruncateRelation(
    rlocator: RelFileLocator,
    forkNum: ForkNumber,
    nblocks: BlockNumber,
) {
    forget_invalid_pages(rlocator, forkNum, nblocks);
}

/*
 * Determine which timeline to read an xlog page from and set the
 * XLogReaderState's currTLI to that timeline ID.
 *
 * We care about timelines in xlogreader when we might be reading xlog
 * generated prior to a promotion, either if we're currently a standby in
 * recovery or if we're a promoted primary reading xlogs generated by the old
 * primary before our promotion.
 *
 * wantPage must be set to the start address of the page to read and
 * wantLength to the amount of the page that will be read, up to
 * XLOG_BLCKSZ. If the amount to be read isn't known, pass XLOG_BLCKSZ.
 *
 * The currTLI argument should be the system-wide current timeline.
 * Note that this may be different from state->currTLI, which is the timeline
 * from which the caller is currently reading previous xlog records.
 *
 * We switch to an xlog segment from the new timeline eagerly when on a
 * historical timeline, as soon as we reach the start of the xlog segment
 * containing the timeline switch.  The server copied the segment to the new
 * timeline so all the data up to the switch point is the same, but there's no
 * guarantee the old segment will still exist. It may have been deleted or
 * renamed with a .partial suffix so we can't necessarily keep reading from
 * the old TLI even though tliSwitchPoint says it's OK.
 *
 * We can't just check the timeline when we read a page on a different segment
 * to the last page. We could've received a timeline switch from a cascading
 * upstream, so the current segment ends abruptly (possibly getting renamed to
 * .partial) and we have to switch to a new one.  Even in the middle of reading
 * a page we could have to dump the cached page and switch to a new TLI.
 *
 * Because of this, callers MAY NOT assume that currTLI is the timeline that
 * will be in a page's xlp_tli; the page may begin on an older timeline or we
 * might be reading from historical timeline data on a segment that's been
 * copied to a new timeline.
 *
 * The caller must also make sure it doesn't read past the current replay
 * position (using GetXLogReplayRecPtr) if executing in recovery, so it
 * doesn't fail to notice that the current timeline became historical.
 */
/*
 * All LSN arithmetic is in uint64 (XLogRecPtr, XLogSegNo): the int segment
 * size and the uint32 offsets and lengths are converted to it, and every
 * operation wraps as the C's unsigned arithmetic does.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogReadDetermineTimeline(
    state: *mut XLogReaderState,
    wantPage: XLogRecPtr,
    wantLength: uint32,
    currTLI: TimeLineID,
) {
    pg_func!(XLogReadDetermineTimeline);
    let lastReadPage: XLogRecPtr = (*state)
        .seg
        .ws_segno
        .wrapping_mul((*state).segcxt.ws_segsize as uint64)
        .wrapping_add((*state).segoff as uint64);

    /* wantPage % XLOG_BLCKSZ == 0: the int converted to uint64 */
    Assert!(XLogRecPtrIsValid(wantPage) && wantPage.is_multiple_of(XLOG_BLCKSZ as uint64));
    Assert!(wantLength <= XLOG_BLCKSZ as uint32);
    Assert!((*state).readLen == 0 || (*state).readLen <= XLOG_BLCKSZ as uint32);
    Assert!(currTLI != 0);

    /*
     * If the desired page is currently read in and valid, we have nothing to
     * do.
     *
     * The caller should've ensured that it didn't previously advance readOff
     * past the valid limit of this timeline, so it doesn't matter if the
     * current TLI has since become historical.
     */
    /* (Min() of the uint32 wantLength and the int XLOG_BLCKSZ - 1 is a uint32) */
    if lastReadPage == wantPage
        && (*state).readLen != 0
        && lastReadPage.wrapping_add((*state).readLen as uint64)
            >= wantPage.wrapping_add(Min(wantLength, (XLOG_BLCKSZ - 1) as uint32) as uint64)
    {
        return;
    }

    /*
     * If we're reading from the current timeline, it hasn't become historical
     * and the page we're reading is after the last page read, we can again
     * just carry on. (Seeking backwards requires a check to make sure the
     * older page isn't on a prior timeline).
     *
     * currTLI might've become historical since the caller obtained the value,
     * but the caller is required not to read past the flush limit it saw at
     * the time it looked up the timeline. There's nothing we can do about it
     * if StartupXLOG() renames it to .partial concurrently.
     */
    if (*state).currTLI == currTLI && wantPage >= lastReadPage {
        Assert!(!XLogRecPtrIsValid((*state).currTLIValidUntil));
        return;
    }

    /*
     * If we're just reading pages from a previously validated historical
     * timeline and the timeline we're reading from is valid until the end of
     * the current segment we can just keep reading.
     */
    if XLogRecPtrIsValid((*state).currTLIValidUntil)
        && (*state).currTLI != currTLI
        && (*state).currTLI != 0
        && (wantPage.wrapping_add(wantLength as uint64) / (*state).segcxt.ws_segsize as uint64)
            < ((*state).currTLIValidUntil / (*state).segcxt.ws_segsize as uint64)
    {
        return;
    }

    /*
     * If we reach this point we're either looking up a page for random
     * access, the current timeline just became historical, or we're reading
     * from a new segment containing a timeline switch. In all cases we need
     * to determine the newest timeline on the segment.
     *
     * If it's the current timeline we can just keep reading from here unless
     * we detect a timeline switch that makes the current timeline historical.
     * If it's a historical timeline we can read all the segment on the newest
     * timeline because it contains all the old timelines' data too. So only
     * one switch check is required.
     */
    {
        /*
         * We need to re-read the timeline history in case it's been changed
         * by a promotion or replay from a cascaded replica.
         */
        let timelineHistory: *mut List = readTimeLineHistory(currTLI);
        let endOfSegment: XLogRecPtr;

        endOfSegment = (wantPage / (*state).segcxt.ws_segsize as uint64)
            .wrapping_add(1)
            .wrapping_mul((*state).segcxt.ws_segsize as uint64)
            .wrapping_sub(1);
        Assert!(
            wantPage / (*state).segcxt.ws_segsize as uint64
                == endOfSegment / (*state).segcxt.ws_segsize as uint64
        );

        /*
         * Find the timeline of the last LSN on the segment containing
         * wantPage.
         */
        (*state).currTLI = tliOfPointInHistory(endOfSegment, timelineHistory);
        (*state).currTLIValidUntil =
            tliSwitchPoint((*state).currTLI, timelineHistory, &raw mut (*state).nextTLI);

        Assert!(
            !XLogRecPtrIsValid((*state).currTLIValidUntil)
                || wantPage.wrapping_add(wantLength as uint64) < (*state).currTLIValidUntil
        );

        list_free_deep(timelineHistory);

        elog!(
            DEBUG3,
            "switched to timeline %u valid until %X/%08X",
            (*state).currTLI,
            /* LSN_FORMAT_ARGS(state->currTLIValidUntil) */
            ((*state).currTLIValidUntil >> 32) as uint32,
            (*state).currTLIValidUntil as uint32
        );
    }
}

/* XLogReaderRoutine->segment_open callback for local pg_wal files */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wal_segment_open(
    state: *mut XLogReaderState,
    nextSegNo: XLogSegNo,
    tli_p: *mut TimeLineID,
) {
    pg_func!(wal_segment_open);
    let tli: TimeLineID = *tli_p;
    /* uninitialized in the C; XLogFilePath() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    XLogFilePath(
        path.as_mut_ptr(),
        tli,
        nextSegNo,
        (*state).segcxt.ws_segsize,
    );
    (*state).seg.ws_file = BasicOpenFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if (*state).seg.ws_file >= 0 {
        return;
    }

    if *errno() == ENOENT {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "requested WAL segment %s has already been removed",
                path.as_ptr()
            )
        );
    } else {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }
}

/* stock XLogReaderRoutine->segment_close callback */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wal_segment_close(state: *mut XLogReaderState) {
    close((*state).seg.ws_file);
    /* need to check errno? */
    (*state).seg.ws_file = -1;
}

/*
 * XLogReaderRoutine->page_read callback for reading local xlog files
 *
 * Public because it would likely be very helpful for someone writing another
 * output method outside walsender, e.g. in a bgworker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_local_xlog_page(
    state: *mut XLogReaderState,
    targetPagePtr: XLogRecPtr,
    reqLen: c_int,
    targetRecPtr: XLogRecPtr,
    cur_page: *mut c_char,
) -> c_int {
    read_local_xlog_page_guts(state, targetPagePtr, reqLen, targetRecPtr, cur_page, true)
}

/*
 * Same as read_local_xlog_page except that it doesn't wait for future WAL
 * to be available.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_local_xlog_page_no_wait(
    state: *mut XLogReaderState,
    targetPagePtr: XLogRecPtr,
    reqLen: c_int,
    targetRecPtr: XLogRecPtr,
    cur_page: *mut c_char,
) -> c_int {
    read_local_xlog_page_guts(state, targetPagePtr, reqLen, targetRecPtr, cur_page, false)
}

/*
 * Implementation of read_local_xlog_page and its no wait version.
 */
/*
 * The LSN arithmetic is in uint64: the int reqLen and XLOG_BLCKSZ are
 * converted to it, and the sums wrap as the C's do.  `read_upto -
 * targetPagePtr` is a uint64 below XLOG_BLCKSZ there, converted to the int
 * count.
 */
unsafe fn read_local_xlog_page_guts(
    state: *mut XLogReaderState,
    targetPagePtr: XLogRecPtr,
    reqLen: c_int,
    _targetRecPtr: XLogRecPtr,
    cur_page: *mut c_char,
    wait_for_wal: bool,
) -> c_int {
    let mut read_upto: XLogRecPtr;
    let loc: XLogRecPtr;
    let mut tli: TimeLineID;
    let count: c_int;
    let mut errinfo = MaybeUninit::<WALReadError>::uninit();
    /* uninitialized in the C; GetFlushRecPtr()/GetXLogReplayRecPtr() set it */
    let mut currTLI: TimeLineID = 0;

    loc = targetPagePtr.wrapping_add(reqLen as uint64);

    /*
     * Loop waiting for xlog to be available if necessary
     *
     * TODO: The walsender has its own version of this function, which uses a
     * condition variable to wake up whenever WAL is flushed. We could use the
     * same infrastructure here, instead of the check/sleep/repeat style of
     * loop.
     */
    loop {
        /*
         * Determine the limit of xlog we can currently read to, and what the
         * most recent timeline is.
         */
        if !RecoveryInProgress() {
            read_upto = GetFlushRecPtr(&raw mut currTLI);
        } else {
            let insertTLI: TimeLineID;

            read_upto = GetXLogReplayRecPtr(&raw mut currTLI);

            /*
             * If the insertion timeline has already been set, use it. See
             * logical_read_xlog_page() for details.
             */
            insertTLI = GetWALInsertionTimeLineIfSet();
            if insertTLI != 0 {
                currTLI = insertTLI;
            }
        }
        tli = currTLI;

        /*
         * Check which timeline to get the record from.
         *
         * We have to do it each time through the loop because if we're in
         * recovery as a cascading standby, the current timeline might've
         * become historical. We can't rely on RecoveryInProgress() because in
         * a standby configuration like
         *
         * A => B => C
         *
         * if we're a logical decoding session on C, and B gets promoted, our
         * timeline will change while we remain in recovery.
         *
         * We can't just keep reading from the old timeline as the last WAL
         * archive in the timeline will get renamed to .partial by
         * StartupXLOG().
         *
         * If that happens after our caller determined the TLI but before we
         * actually read the xlog page, we might still try to read from the
         * old (now renamed) segment and fail. There's not much we can do
         * about this, but it can only happen when we're a leaf of a cascading
         * standby whose primary gets promoted while we're decoding, so a
         * one-off ERROR isn't too bad.
         */
        /* (the int reqLen is converted to the uint32 parameter) */
        XLogReadDetermineTimeline(state, targetPagePtr, reqLen as uint32, tli);

        if (*state).currTLI == currTLI {
            if loc <= read_upto {
                break;
            }

            /* If asked, let's not wait for future WAL. */
            if !wait_for_wal {
                let private_data: *mut ReadLocalXLogPageNoWaitPrivate;

                /*
                 * Inform the caller of read_local_xlog_page_no_wait that the
                 * end of WAL has been reached.
                 */
                private_data = (*state).private_data as *mut ReadLocalXLogPageNoWaitPrivate;
                (*private_data).end_of_wal = true;
                break;
            }

            CHECK_FOR_INTERRUPTS();
            pg_usleep(1000);
        } else {
            /*
             * We're on a historical timeline, so limit reading to the switch
             * point where we moved to the next timeline.
             *
             * We don't need to GetFlushRecPtr or GetXLogReplayRecPtr. We know
             * about the new timeline, so we must've received past the end of
             * it.
             */
            read_upto = (*state).currTLIValidUntil;

            /*
             * Setting tli to our wanted record's TLI is slightly wrong; the
             * page might begin on an older timeline if it contains a timeline
             * switch, since its xlog segment will have been copied from the
             * prior timeline. This is pretty harmless though, as nothing
             * cares so long as the timeline doesn't go backwards.  We should
             * read the page header instead; FIXME someday.
             */
            tli = (*state).currTLI;

            /* No need to wait on a historical timeline */
            break;
        }
    }

    if targetPagePtr.wrapping_add(XLOG_BLCKSZ as uint64) <= read_upto {
        /*
         * more than one block available; read only that block, have caller
         * come back if they need more.
         */
        count = XLOG_BLCKSZ;
    } else if targetPagePtr.wrapping_add(reqLen as uint64) > read_upto {
        /* not enough data there */
        return -1;
    } else {
        /* enough bytes available to satisfy the request */
        count = read_upto.wrapping_sub(targetPagePtr) as c_int;
    }

    /* (the int count is converted to the Size parameter) */
    if !WALRead(
        state,
        cur_page,
        targetPagePtr,
        count as Size,
        tli,
        errinfo.as_mut_ptr(),
    ) {
        WALReadRaiseError(errinfo.as_mut_ptr());
    }

    /* number of valid bytes in the buffer */
    count
}

/*
 * Backend-specific convenience code to handle read errors encountered by
 * WALRead().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WALReadRaiseError(errinfo: *mut WALReadError) {
    pg_func!(WALReadRaiseError);
    let seg: *mut WALOpenSegment = &raw mut (*errinfo).wre_seg;
    /* uninitialized in the C; XLogFileName() fills it */
    let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

    XLogFileName(
        fname.as_mut_ptr(),
        (*seg).ws_tli,
        (*seg).ws_segno,
        wal_segment_size,
    );

    if (*errinfo).wre_read < 0 {
        *errno() = (*errinfo).wre_errno;
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not read from WAL segment %s, offset %d: %m",
                fname.as_ptr(),
                (*errinfo).wre_off
            )
        );
    } else if (*errinfo).wre_read == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "could not read from WAL segment %s, offset %d: read %d of %d",
                fname.as_ptr(),
                (*errinfo).wre_off,
                (*errinfo).wre_read,
                (*errinfo).wre_req
            )
        );
    }
}
