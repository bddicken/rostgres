/*-------------------------------------------------------------------------
 *
 * bulk_write.rs
 *	  Efficiently and reliably populate a new relation
 *
 * The assumption is that no other backends access the relation while we are
 * loading it, so we can take some shortcuts.  Pages already present in the
 * indicated fork when the bulk write operation is started are not modified
 * unless explicitly written to.  Do not mix operations through the regular
 * buffer manager and the bulk loading interface!
 *
 * We bypass the buffer manager to avoid the locking overhead, and call
 * smgrextend() directly.  A downside is that the pages will need to be
 * re-read into shared buffers on first use after the build finishes.  That's
 * usually a good tradeoff for large relations, and for small relations, the
 * overhead isn't very significant compared to creating the relation in the
 * first place.
 *
 * The pages are WAL-logged if needed.  To save on WAL header overhead, we
 * WAL-log several pages in one record.
 *
 * One tricky point is that because we bypass the buffer manager, we need to
 * register the relation for fsyncing at the next checkpoint ourselves, and
 * make sure that the relation is correctly fsync'd by us or the checkpointer
 * even if a checkpoint happens concurrently.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/smgr/bulk_write.rs
 *
 * Ported from bulk_write.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(smgr_bulk_start_rel(_, _));
pg_check_decl!(smgr_bulk_start_smgr(_, _, _));
pg_check_decl!(smgr_bulk_finish(_));
pg_check_decl!(smgr_bulk_write(_, _, _, _));
pg_check_decl!(smgr_bulk_get_buf(_));

const MAX_PENDING_WRITES: c_int = XLR_MAX_BLOCK_ID;

static zero_buffer: PGIOAlignedBlock = PGIOAlignedBlock {
    data: [0; BLCKSZ as usize],
}; /* worth BLCKSZ */

#[repr(C)]
struct PendingWrite {
    buf: BulkWriteBuffer,
    blkno: BlockNumber,
    page_std: bool,
}

/*
 * Bulk writer state for one relation fork.
 *
 * storage/bulk_write.h only declares the struct; this definition shadows
 * the opaque one of the bindings, and the exported functions convert their
 * pg_sys::BulkWriteState pointers to it.
 */
#[repr(C)]
struct BulkWriteState {
    /* Information about the target relation we're writing */
    smgr: SMgrRelation,
    forknum: ForkNumber,
    use_wal: bool,

    /* We keep several writes queued, and WAL-log them in batches */
    npending: c_int,
    pending_writes: [PendingWrite; MAX_PENDING_WRITES as usize],

    /* Current size of the relation */
    relsize: BlockNumber,

    /* The RedoRecPtr at the time that the bulk operation started */
    start_RedoRecPtr: XLogRecPtr,

    memcxt: MemoryContext,
}

/* The C's layouts, from sizeof and offsetof on the C structs (arm64). */
const _: () = assert!(size_of::<PendingWrite>() == 16);
const _: () = assert!(offset_of!(PendingWrite, blkno) == 8);
const _: () = assert!(offset_of!(PendingWrite, page_std) == 12);
const _: () = assert!(size_of::<BulkWriteState>() == 560);
const _: () = assert!(offset_of!(BulkWriteState, forknum) == 8);
const _: () = assert!(offset_of!(BulkWriteState, use_wal) == 12);
const _: () = assert!(offset_of!(BulkWriteState, npending) == 16);
const _: () = assert!(offset_of!(BulkWriteState, pending_writes) == 24);
const _: () = assert!(offset_of!(BulkWriteState, relsize) == 536);
const _: () = assert!(offset_of!(BulkWriteState, start_RedoRecPtr) == 544);
const _: () = assert!(offset_of!(BulkWriteState, memcxt) == 552);

/*
 * Start a bulk write operation on a relation fork.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_bulk_start_rel(
    rel: Relation,
    forknum: ForkNumber,
) -> *mut pg_sys::BulkWriteState {
    smgr_bulk_start_smgr(
        RelationGetSmgr(rel),
        forknum,
        RelationNeedsWAL(rel) || forknum == INIT_FORKNUM,
    )
}

/*
 * Start a bulk write operation on a relation fork.
 *
 * This is like smgr_bulk_start_rel, but can be used without a relcache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_bulk_start_smgr(
    smgr: SMgrRelation,
    forknum: ForkNumber,
    use_wal: bool,
) -> *mut pg_sys::BulkWriteState {
    let state: *mut BulkWriteState;

    state = palloc_object::<BulkWriteState>();
    (*state).smgr = smgr;
    (*state).forknum = forknum;
    (*state).use_wal = use_wal;

    (*state).npending = 0;
    (*state).relsize = smgrnblocks(smgr, forknum);

    (*state).start_RedoRecPtr = GetRedoRecPtr();

    /*
     * Remember the memory context.  We will use it to allocate all the
     * buffers later.
     */
    (*state).memcxt = CurrentMemoryContext;

    state as *mut pg_sys::BulkWriteState
}

/*
 * Finish bulk write operation.
 *
 * This WAL-logs and flushes any remaining pending writes to disk, and fsyncs
 * the relation if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_bulk_finish(bulkstate: *mut pg_sys::BulkWriteState) {
    pg_func!(smgr_bulk_finish);
    let bulkstate: *mut BulkWriteState = bulkstate as *mut BulkWriteState;

    /* WAL-log and flush any remaining pages */
    smgr_bulk_flush(bulkstate);

    /*
     * Fsync the relation, or register it for the next checkpoint, if
     * necessary.
     */
    if SmgrIsTemp((*bulkstate).smgr) {
        /* Temporary relations don't need to be fsync'd, ever */
    } else if !(*bulkstate).use_wal {
        /*----------
         * This is either an unlogged relation, or a permanent relation but we
         * skipped WAL-logging because wal_level=minimal:
         *
         * A) Unlogged relation
         *
         *    Unlogged relations will go away on crash, but they need to be
         *    fsync'd on a clean shutdown. It's sufficient to call
         *    smgrregistersync(), that ensures that the checkpointer will
         *    flush it at the shutdown checkpoint. (It will flush it on the
         *    next online checkpoint too, which is not strictly necessary.)
         *
         *    Note that the init-fork of an unlogged relation is not
         *    considered unlogged for our purposes. It's treated like a
         *    regular permanent relation. The callers will pass use_wal=true
         *    for the init fork.
         *
         * B) Permanent relation, WAL-logging skipped because wal_level=minimal
         *
         *    This is a new relation, and we didn't WAL-log the pages as we
         *    wrote, but they need to be fsync'd before commit.
         *
         *    We don't need to do that here, however. The fsync() is done at
         *    commit, by smgrDoPendingSyncs() (*).
         *
         *    (*) smgrDoPendingSyncs() might decide to WAL-log the whole
         *    relation at commit instead of fsyncing it, if the relation was
         *    very small, but it's smgrDoPendingSyncs() responsibility in any
         *    case.
         *
         * We cannot distinguish the two here, so conservatively assume it's
         * an unlogged relation. A permanent relation with wal_level=minimal
         * would require no actions, see above.
         */
        smgrregistersync((*bulkstate).smgr, (*bulkstate).forknum);
    } else {
        /*
         * Permanent relation, WAL-logged normally.
         *
         * We already WAL-logged all the pages, so they will be replayed from
         * WAL on crash. However, when we wrote out the pages, we passed
         * skipFsync=true to avoid the overhead of registering all the writes
         * with the checkpointer.  Register the whole relation now.
         *
         * There is one hole in that idea: If a checkpoint occurred while we
         * were writing the pages, it already missed fsyncing the pages we had
         * written before the checkpoint started.  A crash later on would
         * replay the WAL starting from the checkpoint, therefore it wouldn't
         * replay our earlier WAL records.  So if a checkpoint started after
         * the bulk write, fsync the files now.
         */

        /*
         * Prevent a checkpoint from starting between the GetRedoRecPtr() and
         * smgrregistersync() calls.
         */
        Assert!(((*MyProc).delayChkptFlags & DELAY_CHKPT_START) == 0);
        (*MyProc).delayChkptFlags |= DELAY_CHKPT_START;

        if (*bulkstate).start_RedoRecPtr != GetRedoRecPtr() {
            /*
             * A checkpoint occurred and it didn't know about our writes, so
             * fsync() the relation ourselves.
             */
            (*MyProc).delayChkptFlags &= !DELAY_CHKPT_START;
            smgrimmedsync((*bulkstate).smgr, (*bulkstate).forknum);
            elog!(
                DEBUG1,
                "flushed relation because a checkpoint occurred concurrently"
            );
        } else {
            smgrregistersync((*bulkstate).smgr, (*bulkstate).forknum);
            (*MyProc).delayChkptFlags &= !DELAY_CHKPT_START;
        }
    }
}

unsafe extern "C" fn buffer_cmp(a: *const c_void, b: *const c_void) -> c_int {
    let bufa: *const PendingWrite = a as *const PendingWrite;
    let bufb: *const PendingWrite = b as *const PendingWrite;

    /* We should not see duplicated writes for the same block */
    Assert!((*bufa).blkno != (*bufb).blkno);
    if (*bufa).blkno > (*bufb).blkno { 1 } else { -1 }
}

/*
 * Finish all the pending writes.
 */
unsafe fn smgr_bulk_flush(bulkstate: *mut BulkWriteState) {
    let npending: c_int = (*bulkstate).npending;
    let pending_writes: *mut PendingWrite = (&raw mut (*bulkstate).pending_writes).cast();

    if npending == 0 {
        return;
    }

    if npending > 1 {
        qsort(
            pending_writes,
            npending as usize,
            size_of::<PendingWrite>(),
            buffer_cmp,
        );
    }

    if (*bulkstate).use_wal {
        let mut blknos: [BlockNumber; MAX_PENDING_WRITES as usize] =
            [0; MAX_PENDING_WRITES as usize]; /* uninitialized in the C */
        let mut pages: [Page; MAX_PENDING_WRITES as usize] =
            [null_mut(); MAX_PENDING_WRITES as usize]; /* uninitialized in the C */
        let mut page_std: bool = true;

        let mut i: c_int = 0;
        while i < npending {
            /* npending is at most MAX_PENDING_WRITES: the arrays have i */
            *blknos.as_mut_ptr().offset(i as isize) = (*pending_writes.offset(i as isize)).blkno;
            *pages.as_mut_ptr().offset(i as isize) =
                (&raw mut (*(*pending_writes.offset(i as isize)).buf).data).cast();

            /*
             * If any of the pages use !page_std, we log them all as such.
             * That's a bit wasteful, but in practice, a mix of standard and
             * non-standard page layout is rare.  None of the built-in AMs do
             * that.
             */
            if !(*pending_writes.offset(i as isize)).page_std {
                page_std = false;
            }
            i += 1;
        }
        log_newpages(
            &raw mut (*(*bulkstate).smgr).smgr_rlocator.locator,
            (*bulkstate).forknum,
            npending,
            blknos.as_mut_ptr(),
            pages.as_mut_ptr(),
            page_std,
        );
    }

    let mut i: c_int = 0;
    while i < npending {
        let blkno: BlockNumber = (*pending_writes.offset(i as isize)).blkno;
        let page: Page = (&raw mut (*(*pending_writes.offset(i as isize)).buf).data).cast();

        PageSetChecksum(page, blkno);

        if blkno >= (*bulkstate).relsize {
            /*
             * If we have to write pages nonsequentially, fill in the space
             * with zeroes until we come back and overwrite.  This is not
             * logically necessary on standard Unix filesystems (unwritten
             * space will read as zeroes anyway), but it should help to avoid
             * fragmentation.  The dummy pages aren't WAL-logged though.
             */
            while blkno > (*bulkstate).relsize {
                /* don't set checksum for all-zero page */
                smgrextend(
                    (*bulkstate).smgr,
                    (*bulkstate).forknum,
                    (*bulkstate).relsize,
                    &raw const zero_buffer as *const c_void,
                    true,
                );
                /* relsize < blkno here: the increment does not wrap */
                (*bulkstate).relsize += 1;
            }

            smgrextend(
                (*bulkstate).smgr,
                (*bulkstate).forknum,
                blkno,
                page as *const c_void,
                true,
            );
            (*bulkstate).relsize = (*bulkstate).relsize.wrapping_add(1);
        } else {
            smgrwrite(
                (*bulkstate).smgr,
                (*bulkstate).forknum,
                blkno,
                page as *const c_void,
                true,
            );
        }
        pfree(page as *mut c_void);
        i += 1;
    }

    (*bulkstate).npending = 0;
}

/*
 * Queue write of 'buf'.
 *
 * NB: this takes ownership of 'buf'!
 *
 * You are only allowed to write a given block once as part of one bulk write
 * operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_bulk_write(
    bulkstate: *mut pg_sys::BulkWriteState,
    blocknum: BlockNumber,
    buf: BulkWriteBuffer,
    page_std: bool,
) {
    let bulkstate: *mut BulkWriteState = bulkstate as *mut BulkWriteState;
    let w: *mut PendingWrite;

    /*
     * &bulkstate->pending_writes[bulkstate->npending++]: npending is below
     * MAX_PENDING_WRITES here, since it is flushed when it reaches it.
     */
    w = (&raw mut (*bulkstate).pending_writes)
        .cast::<PendingWrite>()
        .offset((*bulkstate).npending as isize);
    (*bulkstate).npending += 1;
    (*w).buf = buf;
    (*w).blkno = blocknum;
    (*w).page_std = page_std;

    if (*bulkstate).npending == MAX_PENDING_WRITES {
        smgr_bulk_flush(bulkstate);
    }
}

/*
 * Allocate a new buffer which can later be written with smgr_bulk_write().
 *
 * There is no function to free the buffer.  When you pass it to
 * smgr_bulk_write(), it takes ownership and frees it when it's no longer
 * needed.
 *
 * This is currently implemented as a simple palloc, but could be implemented
 * using a ring buffer or larger chunks in the future, so don't rely on it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_bulk_get_buf(
    bulkstate: *mut pg_sys::BulkWriteState,
) -> BulkWriteBuffer {
    let bulkstate: *mut BulkWriteState = bulkstate as *mut BulkWriteState;

    MemoryContextAllocAligned(
        (*bulkstate).memcxt,
        BLCKSZ as Size,
        PG_IO_ALIGN_SIZE as Size,
        0,
    ) as BulkWriteBuffer
}
