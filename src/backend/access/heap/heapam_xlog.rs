/*-------------------------------------------------------------------------
 *
 * heapam_xlog.rs
 *	  WAL replay logic for heap access method.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/heapam_xlog.rs
 *
 * Ported from heapam_xlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{ManuallyDrop, MaybeUninit, align_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(heap_redo(_));
pg_check_decl!(heap2_redo(_));
pg_check_decl!(heap_mask(_, _));

/*
 * The C's local
 *
 *	union
 *	{
 *		HeapTupleHeaderData hdr;
 *		char		data[MaxHeapTupleSize];
 *	}			tbuf;
 *
 * of heap_xlog_insert, heap_xlog_multi_insert and heap_xlog_update, given a
 * name.  HeapTupleHeaderData ends in a flexible array, which bindgen does not
 * make Copy, so the member is a ManuallyDrop (which has no destructor).
 */
#[repr(C)]
union tbuf_union {
    hdr: ManuallyDrop<HeapTupleHeaderData>,
    data: [c_char; MaxHeapTupleSize],
}

/* sizes from the C compiler (sizeof and _Alignof of the union) */
const _: () = assert!(size_of::<tbuf_union>() == 8160);
const _: () = assert!(align_of::<tbuf_union>() == 4);

/*
 * Clear visibility map bits for a single heap block during heap redo.
 *
 * Used by records that modify one heap block and, at most, its corresponding
 * VM block (insert, delete, multi_insert, lock).  Records that can touch
 * multiple heap or VM blocks (e.g. updates) replay the VM changes inline
 * instead.
 *
 * 'record' is the WAL record being replayed
 * 'target_locator' identifies the relation whose VM is being updated
 * 'heap_blkno' is the heap block whose VM bits should be cleared
 * 'wal_vm_block_id' is the WAL block reference id of the VM page
 * 'flags' specifies which visibility map bits to clear
 */
unsafe fn heap_xlog_vm_clear(
    record: *mut XLogReaderState,
    target_locator: RelFileLocator,
    heap_blkno: BlockNumber,
    wal_vm_block_id: uint8,
    flags: uint8,
) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let reln: Relation = CreateFakeRelcacheEntry(target_locator);
    let mut vmbuffer: Buffer = InvalidBuffer;

    /*
     * If the vmbuffer was registered, use the recovery-specific routines to
     * read it. These will either apply an FPI or indicate that we should
     * clear the requested bits ourselves.
     */
    if XLogRecHasBlockRef(record, wal_vm_block_id as c_int) {
        if XLogReadBufferForRedo(record, wal_vm_block_id, &raw mut vmbuffer) == BLK_NEEDS_REDO {
            if visibilitymap_clear(reln, heap_blkno, vmbuffer, flags) {
                PageSetLSN(BufferGetPage(vmbuffer), lsn);
            }
        }
        if BufferIsValid(vmbuffer) {
            UnlockReleaseBuffer(vmbuffer);
        }
    }

    FreeFakeRelcacheEntry(reln);
}

/*
 * Replay XLOG_HEAP2_PRUNE_* records.
 */
#[allow(unused_assignments)] /* the C's last advance of maindataptr is never read */
unsafe fn heap_xlog_prune_freeze(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut maindataptr: *mut c_char = XLogRecGetData(record);
    /* uninitialized in the C; filled by the memcpy below */
    let mut xlrec: xl_heap_prune = xl_heap_prune { flags: 0 };
    /* uninitialized in the C; set by XLogReadBufferForRedoExtended */
    let mut buffer: Buffer = 0;
    /* uninitialized in the C; set by XLogRecGetBlockTag */
    let mut rlocator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };
    /* uninitialized in the C; set by XLogRecGetBlockTag */
    let mut blkno: BlockNumber = 0;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut vmflags: uint8 = 0;
    let mut freespace: Size = 0;
    let mut do_update_fsm: bool = false;

    XLogRecGetBlockTag(record, 0, &raw mut rlocator, null_mut(), &raw mut blkno);
    memcpy(
        &raw mut xlrec as *mut c_void,
        maindataptr as *const c_void,
        SizeOfHeapPrune,
    );
    maindataptr = maindataptr.wrapping_add(SizeOfHeapPrune);

    /*
     * We will take an ordinary exclusive lock or a cleanup lock depending on
     * whether the XLHP_CLEANUP_LOCK flag is set.  With an ordinary exclusive
     * lock, we better not be doing anything that requires moving existing
     * tuple data.
     */
    Assert!(
        (xlrec.flags as c_int & XLHP_CLEANUP_LOCK) != 0
            || (xlrec.flags as c_int & (XLHP_HAS_REDIRECTIONS | XLHP_HAS_DEAD_ITEMS)) == 0
    );

    if (xlrec.flags as c_int & XLHP_VM_ALL_VISIBLE) != 0 {
        vmflags = VISIBILITYMAP_ALL_VISIBLE as uint8;
        if (xlrec.flags as c_int & XLHP_VM_ALL_FROZEN) != 0 {
            vmflags = (vmflags as c_int | VISIBILITYMAP_ALL_FROZEN) as uint8;
        }
    }

    /*
     * After xl_heap_prune is the optional snapshot conflict horizon.
     *
     * In Hot Standby mode, we must ensure that there are no running queries
     * which would conflict with the changes in this record. That means we
     * can't replay this record if it removes tuples that are still visible to
     * transactions on the standby, freeze tuples with xids that are still
     * considered running on the standby, or set a page as all-visible in the
     * VM if it isn't all-visible to all transactions on the standby.
     */
    if (xlrec.flags as c_int & XLHP_HAS_CONFLICT_HORIZON) != 0 {
        /* uninitialized in the C; filled by the memcpy below */
        let mut snapshot_conflict_horizon: TransactionId = 0;

        /* memcpy() because snapshot_conflict_horizon is stored unaligned */
        memcpy(
            &raw mut snapshot_conflict_horizon as *mut c_void,
            maindataptr as *const c_void,
            size_of::<TransactionId>(),
        );
        maindataptr = maindataptr.wrapping_add(size_of::<TransactionId>());

        if InHotStandby() {
            ResolveRecoveryConflictWithSnapshot(
                snapshot_conflict_horizon,
                (xlrec.flags as c_int & XLHP_IS_CATALOG_REL) != 0,
                rlocator,
            );
        }
    }

    /*
     * If we have a full-page image of the heap block, restore it and we're
     * done with the heap block.
     */
    if XLogReadBufferForRedoExtended(
        record,
        0,
        RBM_NORMAL,
        (xlrec.flags as c_int & XLHP_CLEANUP_LOCK) != 0,
        &raw mut buffer,
    ) == BLK_NEEDS_REDO
    {
        let page: Page = BufferGetPage(buffer);
        /* uninitialized in the C; all set by the deserialize call */
        let mut redirected: *mut OffsetNumber = null_mut();
        let mut nowdead: *mut OffsetNumber = null_mut();
        let mut nowunused: *mut OffsetNumber = null_mut();
        let mut nredirected: c_int = 0;
        let mut ndead: c_int = 0;
        let mut nunused: c_int = 0;
        let mut nplans: c_int = 0;
        let mut datalen: Size = 0;
        let mut plans: *mut xlhp_freeze_plan = null_mut();
        let mut frz_offsets: *mut OffsetNumber = null_mut();
        let dataptr: *mut c_char = XLogRecGetBlockData(record, 0, &raw mut datalen);
        let do_prune: bool;

        heap_xlog_deserialize_prune_and_freeze(
            dataptr,
            xlrec.flags,
            &raw mut nplans,
            &raw mut plans,
            &raw mut frz_offsets,
            &raw mut nredirected,
            &raw mut redirected,
            &raw mut ndead,
            &raw mut nowdead,
            &raw mut nunused,
            &raw mut nowunused,
        );

        do_prune = nredirected > 0 || ndead > 0 || nunused > 0;

        /* Ensure the record does something */
        Assert!(do_prune || nplans > 0 || (vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0);

        /*
         * Update all line pointers per the record, and repair fragmentation
         * if needed.
         */
        if do_prune {
            heap_page_prune_execute(
                buffer,
                (xlrec.flags as c_int & XLHP_CLEANUP_LOCK) == 0,
                redirected,
                nredirected,
                nowdead,
                ndead,
                nowunused,
                nunused,
            );
        }

        /* Freeze tuples */
        let mut p: c_int = 0;
        while p < nplans {
            /* uninitialized in the C; checkflags is never set or read */
            let mut frz: HeapTupleFreeze = HeapTupleFreeze {
                xmax: 0,
                t_infomask2: 0,
                t_infomask: 0,
                frzflags: 0,
                checkflags: 0,
                offset: 0,
            };
            /* plans[p]: no bounds check, as in the C */
            let plan: *mut xlhp_freeze_plan = plans.offset(p as isize);

            /*
             * Convert freeze plan representation from WAL record into
             * per-tuple format used by heap_execute_freeze_tuple
             */
            frz.xmax = (*plan).xmax;
            frz.t_infomask2 = (*plan).t_infomask2;
            frz.t_infomask = (*plan).t_infomask;
            frz.frzflags = (*plan).frzflags;
            frz.offset = InvalidOffsetNumber; /* unused, but be tidy */

            /* plans[p].ntuples is a uint16, promoted to int */
            let mut i: c_int = 0;
            while i < (*plan).ntuples as c_int {
                let offset: OffsetNumber = *frz_offsets;
                frz_offsets = frz_offsets.wrapping_add(1);
                let lp: ItemId;
                let tuple: HeapTupleHeader;

                lp = PageGetItemId(page, offset);
                tuple = PageGetItem(page, lp) as HeapTupleHeader;
                heap_execute_freeze_tuple(tuple, &raw mut frz);
                i += 1;
            }
            p += 1;
        }

        /* There should be no more data */
        Assert!(frz_offsets as *mut c_char == dataptr.wrapping_add(datalen));

        /*
         * The critical integrity requirement here is that we must never end
         * up with the visibility map bit set and the page-level
         * PD_ALL_VISIBLE bit unset.  If that were to occur, a subsequent page
         * modification would fail to clear the visibility map bit.
         */
        if (vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0 {
            PageSetAllVisible(page);
            PageClearPrunable(page);
        }

        MarkBufferDirty(buffer);

        /*
         * See log_heap_prune_and_freeze() for commentary on when we set the
         * heap page LSN.
         */
        if do_prune
            || nplans > 0
            || ((vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0 && XLogHintBitIsNeeded())
        {
            PageSetLSN(page, lsn);
        }

        /*
         * Note: we don't worry about updating the page's prunability hints.
         * At worst this will cause an extra prune cycle to occur soon.
         */
    }

    /*
     * If we 1) released any space or line pointers or 2) set PD_ALL_VISIBLE
     * or the VM, update the freespace map.
     *
     * Even when no actual space is freed (when only marking the page
     * all-visible or frozen), we still update the FSM. Because the FSM is
     * unlogged and maintained heuristically, it often becomes stale on
     * standbys. If such a standby is later promoted and runs VACUUM, it will
     * skip recalculating free space for pages that were marked
     * all-visible/all-frozen. FreeSpaceMapVacuum() can then propagate overly
     * optimistic free space values upward, causing future insertions to
     * select pages that turn out to be unusable. In bulk, this can lead to
     * long stalls.
     *
     * To prevent this, always update the FSM even when only marking a page
     * all-visible/all-frozen.
     *
     * Do this regardless of whether a full-page image is logged, since FSM
     * data is not part of the page itself.
     */
    if BufferIsValid(buffer) {
        if (xlrec.flags as c_int
            & (XLHP_HAS_REDIRECTIONS | XLHP_HAS_DEAD_ITEMS | XLHP_HAS_NOW_UNUSED_ITEMS))
            != 0
            || (vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0
        {
            freespace = PageGetHeapFreeSpace(BufferGetPage(buffer));
            do_update_fsm = true;
        }

        /*
         * We want to avoid holding an exclusive lock on the heap buffer while
         * doing IO (either of the FSM or the VM), so we'll release it now.
         */
        UnlockReleaseBuffer(buffer);
    }

    /*
     * Now read and update the VM block.
     *
     * We must redo changes to the VM even if the heap page was skipped due to
     * LSN interlock. See comment in heap_xlog_multi_insert() for more details
     * on replaying changes to the VM.
     */
    if (vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0
        && XLogReadBufferForRedoExtended(record, 1, RBM_ZERO_ON_ERROR, false, &raw mut vmbuffer)
            == BLK_NEEDS_REDO
    {
        let vmpage: Page = BufferGetPage(vmbuffer);

        /* initialize the page if it was read as zeros */
        if PageIsNew(vmpage) {
            PageInit(vmpage, BLCKSZ as Size, 0);
        }

        if visibilitymap_set(blkno, vmbuffer, vmflags, rlocator) != vmflags {
            PageSetLSN(vmpage, lsn);
        }
    }

    if BufferIsValid(vmbuffer) {
        UnlockReleaseBuffer(vmbuffer);
    }

    if do_update_fsm {
        XLogRecordPageWithFreeSpace(rlocator, blkno, freespace);
    }
}

/*
 * Given an "infobits" field from an XLog record, set the correct bits in the
 * given infomask and infomask2 for the tuple touched by the record.
 *
 * (This is the reverse of compute_infobits).
 *
 * (Each compound assignment computes in int, the uint16 promoted, and
 * converts back to uint16.)
 */
unsafe fn fix_infomask_from_infobits(
    infobits: uint8,
    infomask: *mut uint16,
    infomask2: *mut uint16,
) {
    *infomask = (*infomask as c_int
        & !(HEAP_XMAX_IS_MULTI | HEAP_XMAX_LOCK_ONLY | HEAP_XMAX_KEYSHR_LOCK | HEAP_XMAX_EXCL_LOCK))
        as uint16;
    *infomask2 = (*infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;

    if (infobits as c_int & XLHL_XMAX_IS_MULTI) != 0 {
        *infomask = (*infomask as c_int | HEAP_XMAX_IS_MULTI) as uint16;
    }
    if (infobits as c_int & XLHL_XMAX_LOCK_ONLY) != 0 {
        *infomask = (*infomask as c_int | HEAP_XMAX_LOCK_ONLY) as uint16;
    }
    if (infobits as c_int & XLHL_XMAX_EXCL_LOCK) != 0 {
        *infomask = (*infomask as c_int | HEAP_XMAX_EXCL_LOCK) as uint16;
    }
    /* note HEAP_XMAX_SHR_LOCK isn't considered here */
    if (infobits as c_int & XLHL_XMAX_KEYSHR_LOCK) != 0 {
        *infomask = (*infomask as c_int | HEAP_XMAX_KEYSHR_LOCK) as uint16;
    }

    if (infobits as c_int & XLHL_KEYS_UPDATED) != 0 {
        *infomask2 = (*infomask2 as c_int | HEAP_KEYS_UPDATED) as uint16;
    }
}

/*
 * Replay XLOG_HEAP_DELETE records.
 */
unsafe fn heap_xlog_delete(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_delete);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_delete = XLogRecGetData(record) as *mut xl_heap_delete;
    /* uninitialized in the C; set by XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let page: Page;
    let lp: ItemId;
    let htup: HeapTupleHeader;
    /* uninitialized in the C; set by XLogRecGetBlockTag */
    let mut blkno: BlockNumber = 0;
    let mut target_locator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };
    /* uninitialized in the C; both fields set below */
    let mut target_tid: ItemPointerData = ItemPointerData {
        ip_blkid: BlockIdData { bi_hi: 0, bi_lo: 0 },
        ip_posid: 0,
    };

    XLogRecGetBlockTag(
        record,
        HEAP_DELETE_BLKREF_HEAP as uint8,
        &raw mut target_locator,
        null_mut(),
        &raw mut blkno,
    );
    ItemPointerSetBlockNumber(&raw mut target_tid, blkno);
    ItemPointerSetOffsetNumber(&raw mut target_tid, (*xlrec).offnum);

    /*
     * The visibility map may need to be fixed even if the heap page is
     * already up-to-date.
     */
    if ((*xlrec).flags as c_int & XLH_DELETE_ALL_VISIBLE_CLEARED) != 0 {
        heap_xlog_vm_clear(
            record,
            target_locator,
            blkno,
            HEAP_DELETE_BLKREF_VM as uint8,
            VISIBILITYMAP_VALID_BITS as uint8,
        );
    }

    if XLogReadBufferForRedo(record, HEAP_DELETE_BLKREF_HEAP as uint8, &raw mut buffer)
        == BLK_NEEDS_REDO
    {
        page = BufferGetPage(buffer);

        if ((*xlrec).offnum as c_int) < 1 || (*xlrec).offnum > PageGetMaxOffsetNumber(page) {
            elog!(PANIC, "offnum out of range");
        }
        lp = PageGetItemId(page, (*xlrec).offnum);
        if !ItemIdIsNormal(lp) {
            elog!(PANIC, "invalid lp");
        }

        htup = PageGetItem(page, lp) as HeapTupleHeader;

        (*htup).t_infomask =
            ((*htup).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
        (*htup).t_infomask2 = ((*htup).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
        HeapTupleHeaderClearHotUpdated(htup);
        fix_infomask_from_infobits(
            (*xlrec).infobits_set,
            &raw mut (*htup).t_infomask,
            &raw mut (*htup).t_infomask2,
        );
        if ((*xlrec).flags as c_int & XLH_DELETE_IS_SUPER) == 0 {
            HeapTupleHeaderSetXmax(htup, (*xlrec).xmax);
        } else {
            HeapTupleHeaderSetXmin(htup, InvalidTransactionId);
        }
        HeapTupleHeaderSetCmax(htup, FirstCommandId, false);

        /* Mark the page as a candidate for pruning */
        PageSetPrunable(page, XLogRecGetXid(record));

        if ((*xlrec).flags as c_int & XLH_DELETE_ALL_VISIBLE_CLEARED) != 0 {
            PageClearAllVisible(page);
        }

        /* Make sure t_ctid is set correctly */
        if ((*xlrec).flags as c_int & XLH_DELETE_IS_PARTITION_MOVE) != 0 {
            HeapTupleHeaderSetMovedPartitions(htup);
        } else {
            (*htup).t_ctid = target_tid;
        }
        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * Replay XLOG_HEAP_INSERT records.
 */
unsafe fn heap_xlog_insert(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_insert);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_insert = XLogRecGetData(record) as *mut xl_heap_insert;
    /* uninitialized in the C; set by XLogInitBufferForRedo or XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let mut page: Page;
    let mut tbuf: MaybeUninit<tbuf_union> = MaybeUninit::uninit();
    let htup: HeapTupleHeader;
    /* uninitialized in the C; filled by the memcpy below */
    let mut xlhdr: xl_heap_header = xl_heap_header {
        t_infomask2: 0,
        t_infomask: 0,
        t_hoff: 0,
    };
    let mut newlen: uint32;
    let mut freespace: Size = 0;
    /* uninitialized in the C; set by XLogRecGetBlockTag */
    let mut target_locator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };
    let mut blkno: BlockNumber = 0;
    /* uninitialized in the C; both fields set below */
    let mut target_tid: ItemPointerData = ItemPointerData {
        ip_blkid: BlockIdData { bi_hi: 0, bi_lo: 0 },
        ip_posid: 0,
    };
    let action: XLogRedoAction;

    XLogRecGetBlockTag(
        record,
        HEAP_INSERT_BLKREF_HEAP as uint8,
        &raw mut target_locator,
        null_mut(),
        &raw mut blkno,
    );
    ItemPointerSetBlockNumber(&raw mut target_tid, blkno);
    ItemPointerSetOffsetNumber(&raw mut target_tid, (*xlrec).offnum);

    /* No freezing in the heap_insert() code path */
    Assert!(((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) == 0);

    /*
     * The visibility map may need to be fixed even if the heap page is
     * already up-to-date.
     */
    if ((*xlrec).flags as c_int & XLH_INSERT_ALL_VISIBLE_CLEARED) != 0 {
        heap_xlog_vm_clear(
            record,
            target_locator,
            blkno,
            HEAP_INSERT_BLKREF_VM as uint8,
            VISIBILITYMAP_VALID_BITS as uint8,
        );
    }

    /*
     * If we inserted the first and only tuple on the page, re-initialize the
     * page from scratch.
     */
    if (XLogRecGetInfo(record) as c_int & XLOG_HEAP_INIT_PAGE) != 0 {
        buffer = XLogInitBufferForRedo(record, HEAP_INSERT_BLKREF_HEAP as uint8);
        page = BufferGetPage(buffer);
        PageInit(page, BufferGetPageSize(buffer), 0);
        action = BLK_NEEDS_REDO;
    } else {
        action = XLogReadBufferForRedo(record, HEAP_INSERT_BLKREF_HEAP as uint8, &raw mut buffer);
    }
    if action == BLK_NEEDS_REDO {
        /* uninitialized in the C; set by XLogRecGetBlockData */
        let mut datalen: Size = 0;
        let mut data: *mut c_char;

        page = BufferGetPage(buffer);

        if (PageGetMaxOffsetNumber(page) as c_int).wrapping_add(1) < (*xlrec).offnum as c_int {
            elog!(PANIC, "invalid max offset number");
        }

        data = XLogRecGetBlockData(record, HEAP_INSERT_BLKREF_HEAP as uint8, &raw mut datalen);

        /* computed in size_t, converted to uint32 */
        newlen = datalen.wrapping_sub(SizeOfHeapHeader) as uint32;
        Assert!(datalen > SizeOfHeapHeader && newlen as Size <= MaxHeapTupleSize);
        memcpy(
            &raw mut xlhdr as *mut c_void,
            data as *const c_void,
            SizeOfHeapHeader,
        );
        data = data.wrapping_add(SizeOfHeapHeader);

        htup = tbuf.as_mut_ptr() as HeapTupleHeader;
        memset(htup as *mut c_void, 0, SizeofHeapTupleHeader);
        /* PG73FORMAT: get bitmap [+ padding] [+ oid] + data */
        memcpy(
            (htup as *mut c_char).wrapping_add(SizeofHeapTupleHeader) as *mut c_void,
            data as *const c_void,
            newlen as Size,
        );
        /* computed in size_t, converted to uint32 */
        newlen = (newlen as Size).wrapping_add(SizeofHeapTupleHeader) as uint32;
        (*htup).t_infomask2 = xlhdr.t_infomask2;
        (*htup).t_infomask = xlhdr.t_infomask;
        (*htup).t_hoff = xlhdr.t_hoff;
        HeapTupleHeaderSetXmin(htup, XLogRecGetXid(record));
        HeapTupleHeaderSetCmin(htup, FirstCommandId);
        (*htup).t_ctid = target_tid;

        if PageAddItem(page, htup, newlen as Size, (*xlrec).offnum, true, true)
            == InvalidOffsetNumber
        {
            elog!(PANIC, "failed to add tuple");
        }

        freespace = PageGetHeapFreeSpace(page); /* needed to update FSM below */

        /*
         * Set the page prunable to trigger on-access pruning later, which may
         * set the page all-visible in the VM. See comments in heap_insert().
         */
        if TransactionIdIsNormal(XLogRecGetXid(record)) && !HeapTupleHeaderXminFrozen(htup) {
            PageSetPrunable(page, XLogRecGetXid(record));
        }

        PageSetLSN(page, lsn);

        if ((*xlrec).flags as c_int & XLH_INSERT_ALL_VISIBLE_CLEARED) != 0 {
            PageClearAllVisible(page);
        }

        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /*
     * If the page is running low on free space, update the FSM as well.
     * Arbitrarily, our definition of "low" is less than 20%. We can't do much
     * better than that without knowing the fill-factor for the table.
     *
     * XXX: Don't do this if the page was restored from full page image. We
     * don't bother to update the FSM in that case, it doesn't need to be
     * totally accurate anyway.
     */
    /* BLCKSZ / 5, an int, is converted to Size */
    if action == BLK_NEEDS_REDO && freespace < (BLCKSZ / 5) as Size {
        XLogRecordPageWithFreeSpace(target_locator, blkno, freespace);
    }
}

/*
 * Replay XLOG_HEAP2_MULTI_INSERT records.
 */
#[allow(unused_assignments)] /* the C's last `buffer = InvalidBuffer;` is never read */
unsafe fn heap_xlog_multi_insert(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_multi_insert);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_multi_insert;
    /* uninitialized in the C; set by XLogRecGetBlockTag */
    let mut rlocator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };
    let mut blkno: BlockNumber = 0;
    /* uninitialized in the C; set by XLogInitBufferForRedo or XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let mut page: Page;
    let mut tbuf: MaybeUninit<tbuf_union> = MaybeUninit::uninit();
    let mut htup: HeapTupleHeader;
    let mut newlen: uint32;
    let mut freespace: Size = 0;
    let mut i: c_int;
    let isinit: bool = (XLogRecGetInfo(record) as c_int & XLOG_HEAP_INIT_PAGE) != 0;
    let action: XLogRedoAction;
    let mut vmbuffer: Buffer = InvalidBuffer;

    /*
     * Insertion doesn't overwrite MVCC data, so no conflict processing is
     * required.
     */
    xlrec = XLogRecGetData(record) as *mut xl_heap_multi_insert;

    XLogRecGetBlockTag(
        record,
        HEAP_MULTI_INSERT_BLKREF_HEAP as uint8,
        &raw mut rlocator,
        null_mut(),
        &raw mut blkno,
    );

    /* check that the mutually exclusive flags are not both set */
    Assert!(
        !(((*xlrec).flags as c_int & XLH_INSERT_ALL_VISIBLE_CLEARED) != 0
            && ((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) != 0)
    );

    /*
     * The visibility map may need to be fixed even if the heap page is
     * already up-to-date.
     *
     * Clear the VM (if needed) before clearing the heap page-level visibility
     * flag (PD_ALL_VISIBLE) to prevent the heap page from being marked
     * all-visible in the VM while its PD_ALL_VISIBLE is clear.
     */
    if ((*xlrec).flags as c_int & XLH_INSERT_ALL_VISIBLE_CLEARED) != 0 {
        heap_xlog_vm_clear(
            record,
            rlocator,
            blkno,
            HEAP_MULTI_INSERT_BLKREF_VM as uint8,
            VISIBILITYMAP_VALID_BITS as uint8,
        );
    }

    if isinit {
        buffer = XLogInitBufferForRedo(record, HEAP_MULTI_INSERT_BLKREF_HEAP as uint8);
        page = BufferGetPage(buffer);
        PageInit(page, BufferGetPageSize(buffer), 0);
        action = BLK_NEEDS_REDO;
    } else {
        action = XLogReadBufferForRedo(
            record,
            HEAP_MULTI_INSERT_BLKREF_HEAP as uint8,
            &raw mut buffer,
        );
    }
    if action == BLK_NEEDS_REDO {
        let mut tupdata: *mut c_char;
        let endptr: *mut c_char;
        /* uninitialized in the C; set by XLogRecGetBlockData */
        let mut len: Size = 0;
        let mut inserted_tuples_frozen: bool = false;

        /* Tuples are stored as block data */
        tupdata = XLogRecGetBlockData(record, HEAP_MULTI_INSERT_BLKREF_HEAP as uint8, &raw mut len);
        endptr = tupdata.wrapping_add(len);

        page = BufferGetPage(buffer);

        i = 0;
        /* xlrec->ntuples is a uint16, promoted to int */
        while i < (*xlrec).ntuples as c_int {
            let mut offnum: OffsetNumber;
            let xlhdr: *mut xl_multi_insert_tuple;

            /*
             * If we're reinitializing the page, the tuples are stored in
             * order from FirstOffsetNumber. Otherwise there's an array of
             * offsets in the WAL record, and the tuples come after that.
             */
            if isinit {
                /* computed in int (i < ntuples <= 65535), converted to OffsetNumber */
                offnum = (FirstOffsetNumber as c_int + i) as OffsetNumber;
            } else {
                /* xlrec->offsets[i]: no bounds check, as in the C */
                offnum = *(&raw const (*xlrec).offsets)
                    .cast::<OffsetNumber>()
                    .offset(i as isize);
            }
            if (PageGetMaxOffsetNumber(page) as c_int).wrapping_add(1) < offnum as c_int {
                elog!(PANIC, "invalid max offset number");
            }

            /* (xl_multi_insert_tuple *) SHORTALIGN(tupdata): the same address */
            xlhdr = tupdata
                .wrapping_add(SHORTALIGN(tupdata as usize).wrapping_sub(tupdata as usize))
                as *mut xl_multi_insert_tuple;
            tupdata = (xlhdr as *mut c_char).wrapping_add(SizeOfMultiInsertTuple);

            newlen = (*xlhdr).datalen as uint32;
            Assert!(newlen as Size <= MaxHeapTupleSize);
            htup = tbuf.as_mut_ptr() as HeapTupleHeader;
            memset(htup as *mut c_void, 0, SizeofHeapTupleHeader);
            /* PG73FORMAT: get bitmap [+ padding] [+ oid] + data */
            memcpy(
                (htup as *mut c_char).wrapping_add(SizeofHeapTupleHeader) as *mut c_void,
                tupdata as *const c_void,
                newlen as Size,
            );
            tupdata = tupdata.wrapping_add(newlen as usize);

            /* computed in size_t, converted to uint32 */
            newlen = (newlen as Size).wrapping_add(SizeofHeapTupleHeader) as uint32;
            (*htup).t_infomask2 = (*xlhdr).t_infomask2;
            (*htup).t_infomask = (*xlhdr).t_infomask;
            (*htup).t_hoff = (*xlhdr).t_hoff;
            HeapTupleHeaderSetXmin(htup, XLogRecGetXid(record));
            HeapTupleHeaderSetCmin(htup, FirstCommandId);
            ItemPointerSetBlockNumber(&raw mut (*htup).t_ctid, blkno);
            ItemPointerSetOffsetNumber(&raw mut (*htup).t_ctid, offnum);

            /* If one inserted tuple was frozen, they all were */
            if i == 0 {
                inserted_tuples_frozen = HeapTupleHeaderXminFrozen(htup);
            }

            offnum = PageAddItem(page, htup, newlen as Size, offnum, true, true);
            if offnum == InvalidOffsetNumber {
                elog!(PANIC, "failed to add tuple");
            }
            i += 1;
        }
        if tupdata != endptr {
            elog!(PANIC, "total tuple length mismatch");
        }

        PageSetLSN(page, lsn);

        if ((*xlrec).flags as c_int & XLH_INSERT_ALL_VISIBLE_CLEARED) != 0 {
            PageClearAllVisible(page);
        }

        /*
         * XLH_INSERT_ALL_FROZEN_SET implies that all tuples are visible, so
         * set PD_ALL_VISIBLE and clear pd_prune_xid.
         *
         * If the page isn't being set all-frozen and we aren't inserting
         * frozen tuples, set pd_prune_xid so that the page gets on-access
         * pruned.
         *
         * Frozen tuples may be added to an already all-frozen page or to a
         * page containing non-frozen tuples, but they introduce nothing new
         * for on-access pruning, so preserve the existing hint.
         */
        if ((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) != 0 {
            PageSetAllVisible(page);
            PageClearPrunable(page);
        } else if !inserted_tuples_frozen {
            PageSetPrunable(page, XLogRecGetXid(record));
        }

        MarkBufferDirty(buffer);
    }

    if BufferIsValid(buffer) {
        /*
         * If we are marking the page all-frozen or the page is running low on
         * free space, update the FSM as well. Arbitrarily, our definition of
         * "low" is less than 20%. We can't do much better than that without
         * knowing the fill-factor for the table.
         *
         * XXX: Unless setting the page all-frozen, we don't do this if the
         * page was restored from full page image. We don't bother to update
         * the FSM in that case, it doesn't need to be totally accurate
         * anyway.
         *
         * If setting the page all-frozen, we update the FSM regardless since,
         * once frozen, we lose the chance to update it during vacuum after
         * promotion. See comment in heap_xlog_prune_freeze() for details.
         */
        let mut update_fsm: bool = false;

        if ((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) != 0 || action == BLK_NEEDS_REDO {
            freespace = PageGetHeapFreeSpace(BufferGetPage(buffer));
            /* BLCKSZ / 5, an int, is converted to Size */
            if ((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) != 0
                || freespace < (BLCKSZ / 5) as Size
            {
                update_fsm = true;
            }
        }

        UnlockReleaseBuffer(buffer);

        if update_fsm {
            XLogRecordPageWithFreeSpace(rlocator, blkno, freespace);
        }
    }

    buffer = InvalidBuffer;

    /*
     * Read and update the visibility map (VM) block to set it frozen.
     *
     * We must always redo VM changes, even if the corresponding heap page
     * update was skipped due to the LSN interlock. Each VM block covers
     * multiple heap pages, so later WAL records may update other bits in the
     * same block. If this record includes an FPI (full-page image),
     * subsequent WAL records may depend on it to guard against torn pages.
     *
     * Heap page changes are replayed first to preserve the invariant:
     * PD_ALL_VISIBLE must be set on the heap page if the VM bit is set.
     *
     * Note that we released the heap page lock above. During normal
     * operation, this would be unsafe — a concurrent modification could
     * clear PD_ALL_VISIBLE while the VM bit remained set, violating the
     * invariant.
     *
     * During recovery, however, no concurrent writers exist. Therefore,
     * updating the VM without holding the heap page lock is safe enough. This
     * same approach is taken when replaying XLOG_HEAP2_PRUNE* records (see
     * heap_xlog_prune_freeze()).
     */
    if ((*xlrec).flags as c_int & XLH_INSERT_ALL_FROZEN_SET) != 0
        && XLogReadBufferForRedoExtended(record, 1, RBM_ZERO_ON_ERROR, false, &raw mut vmbuffer)
            == BLK_NEEDS_REDO
    {
        let vmpage: Page = BufferGetPage(vmbuffer);
        let vmflags: uint8 = (VISIBILITYMAP_ALL_VISIBLE | VISIBILITYMAP_ALL_FROZEN) as uint8;

        /* initialize the page if it was read as zeros */
        if PageIsNew(vmpage) {
            PageInit(vmpage, BLCKSZ as Size, 0);
        }

        if visibilitymap_set(blkno, vmbuffer, vmflags, rlocator) != vmflags {
            PageSetLSN(vmpage, lsn);
        }
    }

    if BufferIsValid(vmbuffer) {
        UnlockReleaseBuffer(vmbuffer);
    }
}

/*
 * Replay XLOG_HEAP_UPDATE and XLOG_HEAP_HOT_UPDATE records.
 */
unsafe fn heap_xlog_update(record: *mut XLogReaderState, hot_update: bool) {
    pg_func!(heap_xlog_update);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_update = XLogRecGetData(record) as *mut xl_heap_update;
    /* uninitialized in the C; set by XLogRecGetBlockTag */
    let mut rlocator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };
    /* uninitialized in the C; set by XLogRecGetBlockTagExtended or below */
    let mut oldblk: BlockNumber = 0;
    let mut newblk: BlockNumber = 0;
    /* uninitialized in the C; set by ItemPointerSet */
    let mut newtid: ItemPointerData = ItemPointerData {
        ip_blkid: BlockIdData { bi_hi: 0, bi_lo: 0 },
        ip_posid: 0,
    };
    /* uninitialized in the C; set by the redo routines */
    let mut obuffer: Buffer = 0;
    let mut nbuffer: Buffer = 0;
    let opage: Page;
    let mut npage: Page;
    let has_vm_old: bool;
    let has_vm_new: bool;
    let mut offnum: OffsetNumber;
    let lp: ItemId;
    /* uninitialized in the C, but for the two fields set below */
    let mut oldtup: HeapTupleData = HeapTupleData {
        t_len: 0,
        t_self: ItemPointerData {
            ip_blkid: BlockIdData { bi_hi: 0, bi_lo: 0 },
            ip_posid: 0,
        },
        t_tableOid: 0,
        t_data: null_mut(),
    };
    let mut htup: HeapTupleHeader;
    let mut prefixlen: uint16 = 0;
    let mut suffixlen: uint16 = 0;
    let mut newp: *mut c_char;
    let mut tbuf: MaybeUninit<tbuf_union> = MaybeUninit::uninit();
    /* uninitialized in the C; filled by the memcpy below */
    let mut xlhdr: xl_heap_header = xl_heap_header {
        t_infomask2: 0,
        t_infomask: 0,
        t_hoff: 0,
    };
    let newlen: uint32;
    let mut freespace: Size = 0;
    let oldaction: XLogRedoAction;
    let newaction: XLogRedoAction;
    let mut reln: Relation = null_mut();

    /* initialize to keep the compiler quiet */
    oldtup.t_data = null_mut();
    oldtup.t_len = 0;

    XLogRecGetBlockTag(
        record,
        HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
        &raw mut rlocator,
        null_mut(),
        &raw mut newblk,
    );
    if XLogRecGetBlockTagExtended(
        record,
        HEAP_UPDATE_BLKREF_HEAP_OLD as uint8,
        null_mut(),
        null_mut(),
        &raw mut oldblk,
        null_mut(),
    ) {
        /* HOT updates are never done across pages */
        Assert!(!hot_update);
    } else {
        oldblk = newblk;
    }

    ItemPointerSet(&raw mut newtid, newblk, (*xlrec).new_offnum);

    /*
     * The visibility map may need to be fixed even if the heap page is
     * already up-to-date.
     */
    has_vm_old = XLogRecHasBlockRef(record, HEAP_UPDATE_BLKREF_VM_OLD);
    has_vm_new = XLogRecHasBlockRef(record, HEAP_UPDATE_BLKREF_VM_NEW);

    if has_vm_new || has_vm_old {
        reln = CreateFakeRelcacheEntry(rlocator);
    }

    if has_vm_new {
        let mut vmbuffer_new: Buffer = InvalidBuffer;

        Assert!(((*xlrec).flags as c_int & XLH_UPDATE_NEW_ALL_VISIBLE_CLEARED) != 0);

        if XLogReadBufferForRedo(
            record,
            HEAP_UPDATE_BLKREF_VM_NEW as uint8,
            &raw mut vmbuffer_new,
        ) == BLK_NEEDS_REDO
        {
            /*
             * If both the old and new heap pages were all-visible and their
             * VM bits are on the same VM page, that single VM page is
             * registered as HEAP_UPDATE_BLKREF_VM_NEW. Clear both heap
             * blocks' VM bits from the single provided VM buffer. It's
             * possible that one of the page's VM bits were already clear, but
             * visibilitymap_clear() is harmless as long as we provide it the
             * correct bits.
             *
             * We must verify that oldblk's VM bits really are on this VM
             * page, rather than relying on the absence of a separate VM_OLD
             * block reference: VM_OLD is also omitted when oldblk is on a
             * different VM page but its bit was already clear.
             */
            if ((*xlrec).flags as c_int & XLH_UPDATE_OLD_ALL_VISIBLE_CLEARED) != 0
                && visibilitymap_pin_ok(oldblk, vmbuffer_new)
            {
                if visibilitymap_clear(
                    reln,
                    oldblk,
                    vmbuffer_new,
                    VISIBILITYMAP_VALID_BITS as uint8,
                ) {
                    PageSetLSN(BufferGetPage(vmbuffer_new), lsn);
                }
            }
            /* If VM_NEW is registered, we are sure newblk is on VM_NEW */
            if visibilitymap_clear(
                reln,
                newblk,
                vmbuffer_new,
                VISIBILITYMAP_VALID_BITS as uint8,
            ) {
                PageSetLSN(BufferGetPage(vmbuffer_new), lsn);
            }
        }
        if BufferIsValid(vmbuffer_new) {
            UnlockReleaseBuffer(vmbuffer_new);
        }
    }
    if has_vm_old {
        let mut vmbuffer_old: Buffer = InvalidBuffer;

        Assert!(((*xlrec).flags as c_int & XLH_UPDATE_OLD_ALL_VISIBLE_CLEARED) != 0);

        if XLogReadBufferForRedo(
            record,
            HEAP_UPDATE_BLKREF_VM_OLD as uint8,
            &raw mut vmbuffer_old,
        ) == BLK_NEEDS_REDO
        {
            if visibilitymap_clear(
                reln,
                oldblk,
                vmbuffer_old,
                VISIBILITYMAP_VALID_BITS as uint8,
            ) {
                PageSetLSN(BufferGetPage(vmbuffer_old), lsn);
            }
        }
        if BufferIsValid(vmbuffer_old) {
            UnlockReleaseBuffer(vmbuffer_old);
        }
    }

    if !reln.is_null() {
        FreeFakeRelcacheEntry(reln);
    }

    /*
     * In normal operation, it is important to lock the two pages in
     * page-number order, to avoid possible deadlocks against other update
     * operations going the other way.  However, during WAL replay there can
     * be no other update happening, so we don't need to worry about that.
     * Notice we also don't worry about this when locking VM buffers above.
     *
     * But we *do* need to worry that we don't expose an inconsistent state to
     * Hot Standby queries --- so the original page can't be unlocked before
     * we've added the new tuple to the new page.
     */

    /* Deal with old tuple version */
    /* (the int result of the ?: is converted to uint8 by the call) */
    oldaction = XLogReadBufferForRedo(
        record,
        (if oldblk == newblk {
            HEAP_UPDATE_BLKREF_HEAP_NEW
        } else {
            HEAP_UPDATE_BLKREF_HEAP_OLD
        }) as uint8,
        &raw mut obuffer,
    );
    if oldaction == BLK_NEEDS_REDO {
        opage = BufferGetPage(obuffer);
        offnum = (*xlrec).old_offnum;
        if (offnum as c_int) < 1 || offnum > PageGetMaxOffsetNumber(opage) {
            elog!(PANIC, "offnum out of range");
        }
        lp = PageGetItemId(opage, offnum);
        if !ItemIdIsNormal(lp) {
            elog!(PANIC, "invalid lp");
        }

        htup = PageGetItem(opage, lp) as HeapTupleHeader;

        oldtup.t_data = htup;
        /* ItemIdGetLength's int converted to uint32 */
        oldtup.t_len = ItemIdGetLength(lp) as uint32;

        (*htup).t_infomask =
            ((*htup).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
        (*htup).t_infomask2 = ((*htup).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
        if hot_update {
            HeapTupleHeaderSetHotUpdated(htup);
        } else {
            HeapTupleHeaderClearHotUpdated(htup);
        }
        fix_infomask_from_infobits(
            (*xlrec).old_infobits_set,
            &raw mut (*htup).t_infomask,
            &raw mut (*htup).t_infomask2,
        );
        HeapTupleHeaderSetXmax(htup, (*xlrec).old_xmax);
        HeapTupleHeaderSetCmax(htup, FirstCommandId, false);
        /* Set forward chain link in t_ctid */
        (*htup).t_ctid = newtid;

        /* Mark the page as a candidate for pruning */
        PageSetPrunable(opage, XLogRecGetXid(record));

        if ((*xlrec).flags as c_int & XLH_UPDATE_OLD_ALL_VISIBLE_CLEARED) != 0 {
            PageClearAllVisible(opage);
        }

        PageSetLSN(opage, lsn);
        MarkBufferDirty(obuffer);
    }

    /*
     * Read the page the new tuple goes into, if different from old.
     */
    if oldblk == newblk {
        nbuffer = obuffer;
        newaction = oldaction;
    } else if (XLogRecGetInfo(record) as c_int & XLOG_HEAP_INIT_PAGE) != 0 {
        nbuffer = XLogInitBufferForRedo(record, HEAP_UPDATE_BLKREF_HEAP_NEW as uint8);
        npage = BufferGetPage(nbuffer);
        PageInit(npage, BufferGetPageSize(nbuffer), 0);
        newaction = BLK_NEEDS_REDO;
    } else {
        newaction = XLogReadBufferForRedo(
            record,
            HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
            &raw mut nbuffer,
        );
    }

    /* Deal with new tuple */
    if newaction == BLK_NEEDS_REDO {
        let mut recdata: *mut c_char;
        let recdata_end: *mut c_char;
        /* uninitialized in the C; set by XLogRecGetBlockData */
        let mut datalen: Size = 0;
        let tuplen: Size;

        recdata = XLogRecGetBlockData(
            record,
            HEAP_UPDATE_BLKREF_HEAP_NEW as uint8,
            &raw mut datalen,
        );
        recdata_end = recdata.wrapping_add(datalen);

        npage = BufferGetPage(nbuffer);

        offnum = (*xlrec).new_offnum;
        if (PageGetMaxOffsetNumber(npage) as c_int).wrapping_add(1) < offnum as c_int {
            elog!(PANIC, "invalid max offset number");
        }

        if ((*xlrec).flags as c_int & XLH_UPDATE_PREFIX_FROM_OLD) != 0 {
            Assert!(newblk == oldblk);
            memcpy(
                &raw mut prefixlen as *mut c_void,
                recdata as *const c_void,
                size_of::<uint16>(),
            );
            recdata = recdata.wrapping_add(size_of::<uint16>());
        }
        if ((*xlrec).flags as c_int & XLH_UPDATE_SUFFIX_FROM_OLD) != 0 {
            Assert!(newblk == oldblk);
            memcpy(
                &raw mut suffixlen as *mut c_void,
                recdata as *const c_void,
                size_of::<uint16>(),
            );
            recdata = recdata.wrapping_add(size_of::<uint16>());
        }

        memcpy(
            &raw mut xlhdr as *mut c_void,
            recdata as *const c_void,
            SizeOfHeapHeader,
        );
        recdata = recdata.wrapping_add(SizeOfHeapHeader);

        /* a ptrdiff_t, converted to Size */
        tuplen = (recdata_end as usize).wrapping_sub(recdata as usize);
        Assert!(tuplen <= MaxHeapTupleSize);

        htup = tbuf.as_mut_ptr() as HeapTupleHeader;
        memset(htup as *mut c_void, 0, SizeofHeapTupleHeader);

        /*
         * Reconstruct the new tuple using the prefix and/or suffix from the
         * old tuple, and the data stored in the WAL record.
         */
        newp = (htup as *mut c_char).wrapping_add(SizeofHeapTupleHeader);
        if prefixlen > 0 {
            let mut len: c_int;

            /* copy bitmap [+ padding] [+ oid] from WAL record */
            /* computed in size_t (t_hoff promoted to int, then converted), stored in an int */
            len = (xlhdr.t_hoff as Size).wrapping_sub(SizeofHeapTupleHeader) as c_int;
            /* the int converted to size_t by the call */
            memcpy(newp as *mut c_void, recdata as *const c_void, len as Size);
            recdata = recdata.wrapping_offset(len as isize);
            newp = newp.wrapping_offset(len as isize);

            /* copy prefix from old tuple */
            memcpy(
                newp as *mut c_void,
                (oldtup.t_data as *mut c_char).wrapping_add((*oldtup.t_data).t_hoff as usize)
                    as *const c_void,
                prefixlen as Size,
            );
            newp = newp.wrapping_add(prefixlen as usize);

            /* copy new tuple data from WAL record */
            /* computed in size_t, stored in an int */
            len = tuplen.wrapping_sub((xlhdr.t_hoff as Size).wrapping_sub(SizeofHeapTupleHeader))
                as c_int;
            memcpy(newp as *mut c_void, recdata as *const c_void, len as Size);
            recdata = recdata.wrapping_offset(len as isize);
            newp = newp.wrapping_offset(len as isize);
        } else {
            /*
             * copy bitmap [+ padding] [+ oid] + data from record, all in one
             * go
             */
            memcpy(newp as *mut c_void, recdata as *const c_void, tuplen);
            recdata = recdata.wrapping_add(tuplen);
            newp = newp.wrapping_add(tuplen);
        }
        Assert!(recdata == recdata_end);

        /* copy suffix from old tuple */
        if suffixlen > 0 {
            /* (char *) t_data + t_len (a uint32) - suffixlen (promoted to int) */
            memcpy(
                newp as *mut c_void,
                (oldtup.t_data as *mut c_char)
                    .wrapping_add(oldtup.t_len as usize)
                    .wrapping_sub(suffixlen as usize) as *const c_void,
                suffixlen as Size,
            );
        }

        /* computed in size_t, converted to uint32 */
        newlen = SizeofHeapTupleHeader
            .wrapping_add(tuplen)
            .wrapping_add(prefixlen as Size)
            .wrapping_add(suffixlen as Size) as uint32;
        (*htup).t_infomask2 = xlhdr.t_infomask2;
        (*htup).t_infomask = xlhdr.t_infomask;
        (*htup).t_hoff = xlhdr.t_hoff;

        HeapTupleHeaderSetXmin(htup, XLogRecGetXid(record));
        HeapTupleHeaderSetCmin(htup, FirstCommandId);
        HeapTupleHeaderSetXmax(htup, (*xlrec).new_xmax);
        /* Make sure there is no forward chain link in t_ctid */
        (*htup).t_ctid = newtid;

        offnum = PageAddItem(npage, htup, newlen as Size, offnum, true, true);
        if offnum == InvalidOffsetNumber {
            elog!(PANIC, "failed to add tuple");
        }

        if ((*xlrec).flags as c_int & XLH_UPDATE_NEW_ALL_VISIBLE_CLEARED) != 0 {
            PageClearAllVisible(npage);
        }

        /* needed to update FSM below */
        freespace = PageGetHeapFreeSpace(npage);

        PageSetLSN(npage, lsn);
        /* See heap_insert() for why we set pd_prune_xid on insert */
        PageSetPrunable(npage, XLogRecGetXid(record));
        MarkBufferDirty(nbuffer);
    }

    if BufferIsValid(nbuffer) && nbuffer != obuffer {
        UnlockReleaseBuffer(nbuffer);
    }
    if BufferIsValid(obuffer) {
        UnlockReleaseBuffer(obuffer);
    }

    /*
     * If the new page is running low on free space, update the FSM as well.
     * Arbitrarily, our definition of "low" is less than 20%. We can't do much
     * better than that without knowing the fill-factor for the table.
     *
     * However, don't update the FSM on HOT updates, because after crash
     * recovery, either the old or the new tuple will certainly be dead and
     * prunable. After pruning, the page will have roughly as much free space
     * as it did before the update, assuming the new tuple is about the same
     * size as the old one.
     *
     * XXX: Don't do this if the page was restored from full page image. We
     * don't bother to update the FSM in that case, it doesn't need to be
     * totally accurate anyway.
     */
    /* BLCKSZ / 5, an int, is converted to Size */
    if newaction == BLK_NEEDS_REDO && !hot_update && freespace < (BLCKSZ / 5) as Size {
        XLogRecordPageWithFreeSpace(rlocator, newblk, freespace);
    }
}

/*
 * Replay XLOG_HEAP_CONFIRM records.
 */
unsafe fn heap_xlog_confirm(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_confirm);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_confirm = XLogRecGetData(record) as *mut xl_heap_confirm;
    /* uninitialized in the C; set by XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let page: Page;
    let offnum: OffsetNumber;
    let lp: ItemId;
    let htup: HeapTupleHeader;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        offnum = (*xlrec).offnum;
        if (offnum as c_int) < 1 || offnum > PageGetMaxOffsetNumber(page) {
            elog!(PANIC, "offnum out of range");
        }
        lp = PageGetItemId(page, offnum);
        if !ItemIdIsNormal(lp) {
            elog!(PANIC, "invalid lp");
        }

        htup = PageGetItem(page, lp) as HeapTupleHeader;

        /*
         * Confirm tuple as actually inserted
         */
        ItemPointerSet(
            &raw mut (*htup).t_ctid,
            BufferGetBlockNumber(buffer),
            offnum,
        );

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * Replay XLOG_HEAP_LOCK records.
 */
unsafe fn heap_xlog_lock(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_lock);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_lock = XLogRecGetData(record) as *mut xl_heap_lock;
    /* uninitialized in the C; set by XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let page: Page;
    let offnum: OffsetNumber;
    let lp: ItemId;
    let htup: HeapTupleHeader;

    /*
     * The visibility map may need to be fixed even if the heap page is
     * already up-to-date.
     */
    if ((*xlrec).flags as c_int & XLH_LOCK_ALL_FROZEN_CLEARED) != 0 {
        /* uninitialized in the C; set by XLogRecGetBlockTag */
        let mut rlocator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        };
        let mut block: BlockNumber = 0;

        XLogRecGetBlockTag(
            record,
            HEAP_LOCK_BLKREF_HEAP as uint8,
            &raw mut rlocator,
            null_mut(),
            &raw mut block,
        );

        heap_xlog_vm_clear(
            record,
            rlocator,
            block,
            HEAP_LOCK_BLKREF_VM as uint8,
            VISIBILITYMAP_ALL_FROZEN as uint8,
        );
    }

    if XLogReadBufferForRedo(record, HEAP_LOCK_BLKREF_HEAP as uint8, &raw mut buffer)
        == BLK_NEEDS_REDO
    {
        page = BufferGetPage(buffer);

        offnum = (*xlrec).offnum;
        if (offnum as c_int) < 1 || offnum > PageGetMaxOffsetNumber(page) {
            elog!(PANIC, "offnum out of range");
        }
        lp = PageGetItemId(page, offnum);
        if !ItemIdIsNormal(lp) {
            elog!(PANIC, "invalid lp");
        }

        htup = PageGetItem(page, lp) as HeapTupleHeader;

        (*htup).t_infomask =
            ((*htup).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
        (*htup).t_infomask2 = ((*htup).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
        fix_infomask_from_infobits(
            (*xlrec).infobits_set,
            &raw mut (*htup).t_infomask,
            &raw mut (*htup).t_infomask2,
        );

        /*
         * Clear relevant update flags, but only if the modified infomask says
         * there's no update.
         */
        if HEAP_XMAX_IS_LOCKED_ONLY((*htup).t_infomask) {
            HeapTupleHeaderClearHotUpdated(htup);
            /* Make sure there is no forward chain link in t_ctid */
            ItemPointerSet(
                &raw mut (*htup).t_ctid,
                BufferGetBlockNumber(buffer),
                offnum,
            );
        }
        HeapTupleHeaderSetXmax(htup, (*xlrec).xmax);
        HeapTupleHeaderSetCmax(htup, FirstCommandId, false);
        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * Replay XLOG_HEAP2_LOCK_UPDATED records.
 */
unsafe fn heap_xlog_lock_updated(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_lock_updated);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_lock_updated;
    /* uninitialized in the C; set by XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let page: Page;
    let offnum: OffsetNumber;
    let lp: ItemId;
    let htup: HeapTupleHeader;

    xlrec = XLogRecGetData(record) as *mut xl_heap_lock_updated;

    /*
     * The visibility map may need to be fixed even if the heap page is
     * already up-to-date.
     */
    if ((*xlrec).flags as c_int & XLH_LOCK_ALL_FROZEN_CLEARED) != 0 {
        /* uninitialized in the C; set by XLogRecGetBlockTag */
        let mut rlocator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        };
        let mut block: BlockNumber = 0;

        XLogRecGetBlockTag(
            record,
            HEAP_LOCK_BLKREF_HEAP as uint8,
            &raw mut rlocator,
            null_mut(),
            &raw mut block,
        );

        heap_xlog_vm_clear(
            record,
            rlocator,
            block,
            HEAP_LOCK_BLKREF_VM as uint8,
            VISIBILITYMAP_ALL_FROZEN as uint8,
        );
    }

    if XLogReadBufferForRedo(record, HEAP_LOCK_BLKREF_HEAP as uint8, &raw mut buffer)
        == BLK_NEEDS_REDO
    {
        page = BufferGetPage(buffer);

        offnum = (*xlrec).offnum;
        if (offnum as c_int) < 1 || offnum > PageGetMaxOffsetNumber(page) {
            elog!(PANIC, "offnum out of range");
        }
        lp = PageGetItemId(page, offnum);
        if !ItemIdIsNormal(lp) {
            elog!(PANIC, "invalid lp");
        }

        htup = PageGetItem(page, lp) as HeapTupleHeader;

        (*htup).t_infomask =
            ((*htup).t_infomask as c_int & !(HEAP_XMAX_BITS | HEAP_MOVED)) as uint16;
        (*htup).t_infomask2 = ((*htup).t_infomask2 as c_int & !HEAP_KEYS_UPDATED) as uint16;
        fix_infomask_from_infobits(
            (*xlrec).infobits_set,
            &raw mut (*htup).t_infomask,
            &raw mut (*htup).t_infomask2,
        );
        HeapTupleHeaderSetXmax(htup, (*xlrec).xmax);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * Replay XLOG_HEAP_INPLACE records.
 */
unsafe fn heap_xlog_inplace(record: *mut XLogReaderState) {
    pg_func!(heap_xlog_inplace);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_heap_inplace = XLogRecGetData(record) as *mut xl_heap_inplace;
    /* uninitialized in the C; set by XLogReadBufferForRedo */
    let mut buffer: Buffer = 0;
    let page: Page;
    let offnum: OffsetNumber;
    let lp: ItemId;
    let htup: HeapTupleHeader;
    let oldlen: uint32;
    /* uninitialized in the C; set by XLogRecGetBlockData */
    let mut newlen: Size = 0;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let newtup: *mut c_char = XLogRecGetBlockData(record, 0, &raw mut newlen);

        page = BufferGetPage(buffer);

        offnum = (*xlrec).offnum;
        if (offnum as c_int) < 1 || offnum > PageGetMaxOffsetNumber(page) {
            elog!(PANIC, "offnum out of range");
        }
        lp = PageGetItemId(page, offnum);
        if !ItemIdIsNormal(lp) {
            elog!(PANIC, "invalid lp");
        }

        htup = PageGetItem(page, lp) as HeapTupleHeader;

        /* computed in int (both operands promoted), converted to uint32 */
        oldlen = ItemIdGetLength(lp).wrapping_sub((*htup).t_hoff as c_int) as uint32;
        /* the uint32 converted to Size for the comparison */
        if oldlen as Size != newlen {
            elog!(PANIC, "wrong tuple length");
        }

        memcpy(
            (htup as *mut c_char).wrapping_add((*htup).t_hoff as usize) as *mut c_void,
            newtup as *const c_void,
            newlen,
        );

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    ProcessCommittedInvalidationMessages(
        (&raw mut (*xlrec).msgs).cast::<SharedInvalidationMessage>(),
        (*xlrec).nmsgs,
        (*xlrec).relcacheInitFileInval,
        (*xlrec).dbId,
        (*xlrec).tsId,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_redo(record: *mut XLogReaderState) {
    pg_func!(heap_redo);
    /* computed in int, converted to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /*
     * These operations don't overwrite MVCC data so no conflict processing is
     * required. The ones in heap2 rmgr do.
     */

    match info as c_int & XLOG_HEAP_OPMASK {
        XLOG_HEAP_INSERT => {
            heap_xlog_insert(record);
        }
        XLOG_HEAP_DELETE => {
            heap_xlog_delete(record);
        }
        XLOG_HEAP_UPDATE => {
            heap_xlog_update(record, false);
        }
        XLOG_HEAP_TRUNCATE => {

            /*
             * TRUNCATE is a no-op because the actions are already logged as
             * SMGR WAL records.  TRUNCATE WAL record only exists for logical
             * decoding.
             */
        }
        XLOG_HEAP_HOT_UPDATE => {
            heap_xlog_update(record, true);
        }
        XLOG_HEAP_CONFIRM => {
            heap_xlog_confirm(record);
        }
        XLOG_HEAP_LOCK => {
            heap_xlog_lock(record);
        }
        XLOG_HEAP_INPLACE => {
            heap_xlog_inplace(record);
        }
        _ => {
            /* info, a uint8, is promoted to int for the %u */
            elog!(PANIC, "heap_redo: unknown op code %u", info as c_uint);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap2_redo(record: *mut XLogReaderState) {
    pg_func!(heap2_redo);
    /* computed in int, converted to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int & XLOG_HEAP_OPMASK {
        XLOG_HEAP2_PRUNE_ON_ACCESS
        | XLOG_HEAP2_PRUNE_VACUUM_SCAN
        | XLOG_HEAP2_PRUNE_VACUUM_CLEANUP => {
            heap_xlog_prune_freeze(record);
        }
        XLOG_HEAP2_MULTI_INSERT => {
            heap_xlog_multi_insert(record);
        }
        XLOG_HEAP2_LOCK_UPDATED => {
            heap_xlog_lock_updated(record);
        }
        XLOG_HEAP2_NEW_CID => {

            /*
             * Nothing to do on a real replay, only used during logical
             * decoding.
             */
        }
        XLOG_HEAP2_REWRITE => {
            heap_xlog_logical_rewrite(record);
        }
        _ => {
            /* info, a uint8, is promoted to int for the %u */
            elog!(PANIC, "heap2_redo: unknown op code %u", info as c_uint);
        }
    }
}

/*
 * Mask a heap page before performing consistency checks on it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_mask(pagedata: *mut c_char, blkno: BlockNumber) {
    let page: Page = pagedata as Page;
    let mut off: OffsetNumber;

    mask_page_lsn_and_checksum(page);

    mask_page_hint_bits(page);
    mask_unused_space(page);

    off = 1;
    while off <= PageGetMaxOffsetNumber(page) {
        let iid: ItemId = PageGetItemId(page, off);
        let page_item: *mut c_char;

        /* (char *) (page + ItemIdGetOffset(iid)): Page is a char * */
        page_item = page.wrapping_offset(ItemIdGetOffset(iid) as isize) as *mut c_char;

        if ItemIdIsNormal(iid) {
            let page_htup: HeapTupleHeader = page_item as HeapTupleHeader;

            /*
             * If xmin of a tuple is not yet frozen, we should ignore
             * differences in hint bits, since they can be set without
             * emitting WAL.
             */
            if !HeapTupleHeaderXminFrozen(page_htup) {
                (*page_htup).t_infomask =
                    ((*page_htup).t_infomask as c_int & !HEAP_XACT_MASK) as uint16;
            } else {
                /* Still we need to mask xmax hint bits. */
                (*page_htup).t_infomask =
                    ((*page_htup).t_infomask as c_int & !HEAP_XMAX_INVALID) as uint16;
                (*page_htup).t_infomask =
                    ((*page_htup).t_infomask as c_int & !HEAP_XMAX_COMMITTED) as uint16;
            }

            /*
             * During replay, we set Command Id to FirstCommandId. Hence, mask
             * it. See heap_xlog_insert() for details.
             */
            (*page_htup).t_choice.t_heap.t_field3.t_cid = MASK_MARKER as CommandId;

            /*
             * For a speculative tuple, heap_insert() does not set ctid in the
             * caller-passed heap tuple itself, leaving the ctid field to
             * contain a speculative token value - a per-backend monotonically
             * increasing identifier. Besides, it does not WAL-log ctid under
             * any circumstances.
             *
             * During redo, heap_xlog_insert() sets t_ctid to current block
             * number and self offset number. It doesn't care about any
             * speculative insertions on the primary. Hence, we set t_ctid to
             * current block number and self offset number to ignore any
             * inconsistency.
             */
            if HeapTupleHeaderIsSpeculative(page_htup) {
                ItemPointerSet(&raw mut (*page_htup).t_ctid, blkno, off);
            }

            /*
             * NB: Not ignoring ctid changes due to the tuple having moved
             * (i.e. HeapTupleHeaderIndicatesMovedPartitions), because that's
             * important information that needs to be in-sync between primary
             * and standby, and thus is WAL logged.
             */
        }

        /*
         * Ignore any padding bytes after the tuple, when the length of the
         * item is not MAXALIGNed.
         */
        if ItemIdHasStorage(iid) {
            let len: c_int = ItemIdGetLength(iid);
            /* MAXALIGN's uintptr_t minus the int, converted to int */
            let padlen: c_int = MAXALIGN(len as usize).wrapping_sub(len as usize) as c_int;

            if padlen > 0 {
                /* MASK_MARKER (an int) and padlen converted by the call */
                memset(
                    page_item.wrapping_offset(len as isize) as *mut c_void,
                    MASK_MARKER,
                    padlen as Size,
                );
            }
        }
        off += 1;
    }
}
