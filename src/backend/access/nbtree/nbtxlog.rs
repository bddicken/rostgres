/*-------------------------------------------------------------------------
 *
 * nbtxlog.rs
 *	  WAL replay logic for btrees.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/nbtree/nbtxlog.rs
 *
 * Ported from nbtxlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ushort, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(btree_redo(_));
pg_check_decl!(btree_xlog_startup());
pg_check_decl!(btree_xlog_cleanup());
pg_check_decl!(btree_mask(_, _));

static mut opCtx: MemoryContext = null_mut(); /* working memory for operations */

/*
 * _bt_restore_page -- re-enter all the index tuples on a page
 *
 * The page is freshly init'd, and *from (length len) is a copy of what
 * had been its upper part (pd_upper to pd_special).  We assume that the
 * tuples had been added to the page in item-number order, and therefore
 * the one with highest item number appears first (lowest on the page).
 */
unsafe fn _bt_restore_page(page: Page, mut from: *mut c_char, len: c_int) {
    pg_func!(_bt_restore_page);
    let mut itupdata: IndexTupleData = core::mem::zeroed(); /* uninitialized in the C */
    let mut itemsz: Size;
    let end: *mut c_char = from.wrapping_offset(len as isize);
    /* uninitialized in the C */
    let mut items: [*mut c_void; MaxIndexTuplesPerPage as usize] =
        [null_mut(); MaxIndexTuplesPerPage as usize];
    let mut itemsizes: [uint16; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    let mut i: c_int;
    let nitems: c_int;

    /*
     * To get the items back in the original order, we add them to the page in
     * reverse.  To figure out where one tuple ends and another begins, we
     * have to scan them in forward order first.
     */
    i = 0;
    while from < end {
        /*
         * As we step through the items, 'from' won't always be properly
         * aligned, so we need to use memcpy().  Further, we use void * here
         * for our items array for the same reason; wouldn't want the compiler
         * or anyone thinking that an item is aligned when it isn't.
         */
        memcpy(
            &raw mut itupdata as *mut c_void,
            from as *const c_void,
            size_of::<IndexTupleData>(),
        );
        itemsz = IndexTupleSize(&raw const itupdata);
        itemsz = MAXALIGN(itemsz);

        /* items[i], itemsizes[i]: unchecked, as in the C */
        *items.as_mut_ptr().offset(i as isize) = from as *mut c_void;
        *itemsizes.as_mut_ptr().offset(i as isize) = itemsz as uint16;
        i += 1;

        from = from.wrapping_add(itemsz);
    }
    nitems = i;

    i = nitems - 1;
    while i >= 0 {
        /* nitems - i, an int, is converted to OffsetNumber by the call */
        if PageAddItem(
            page,
            *items.as_ptr().offset(i as isize),
            *itemsizes.as_ptr().offset(i as isize) as Size,
            (nitems - i) as OffsetNumber,
            false,
            false,
        ) == InvalidOffsetNumber
        {
            elog!(PANIC, "_bt_restore_page: cannot add item to page");
        }
        i -= 1;
    }
}

unsafe fn _bt_restore_meta(record: *mut XLogReaderState, block_id: uint8) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let metabuf: Buffer;
    let metapg: Page;
    let md: *mut BTMetaPageData;
    let pageop: BTPageOpaque;
    let xlrec: *mut xl_btree_metadata;
    let ptr: *mut c_char;
    let mut len: Size = 0;

    metabuf = XLogInitBufferForRedo(record, block_id);
    ptr = XLogRecGetBlockData(record, block_id, &raw mut len);

    Assert!(len == size_of::<xl_btree_metadata>());
    Assert!(BufferGetBlockNumber(metabuf) == BTREE_METAPAGE as BlockNumber);
    xlrec = ptr as *mut xl_btree_metadata;
    metapg = BufferGetPage(metabuf);

    _bt_pageinit(metapg, BufferGetPageSize(metabuf));

    md = BTPageGetMeta(metapg);
    (*md).btm_magic = BTREE_MAGIC as uint32;
    (*md).btm_version = (*xlrec).version;
    (*md).btm_root = (*xlrec).root;
    (*md).btm_level = (*xlrec).level;
    (*md).btm_fastroot = (*xlrec).fastroot;
    (*md).btm_fastlevel = (*xlrec).fastlevel;
    /* Cannot log BTREE_MIN_VERSION index metapage without upgrade */
    Assert!((*md).btm_version >= BTREE_NOVAC_VERSION as uint32);
    (*md).btm_last_cleanup_num_delpages = (*xlrec).last_cleanup_num_delpages;
    (*md).btm_last_cleanup_num_heap_tuples = -1.0;
    (*md).btm_allequalimage = (*xlrec).allequalimage;

    pageop = BTPageGetOpaque(metapg);
    (*pageop).btpo_flags = BTP_META as uint16;

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.
     */
    (*(metapg as PageHeader)).pd_lower = (md as *mut c_char)
        .wrapping_add(size_of::<BTMetaPageData>())
        .offset_from(metapg as *mut c_char)
        as LocationIndex;

    PageSetLSN(metapg, lsn);
    MarkBufferDirty(metabuf);
    UnlockReleaseBuffer(metabuf);
}

/*
 * _bt_clear_incomplete_split -- clear INCOMPLETE_SPLIT flag on a page
 *
 * This is a common subroutine of the redo functions of all the WAL record
 * types that can insert a downlink: insert, split, and newroot.
 */
unsafe fn _bt_clear_incomplete_split(record: *mut XLogReaderState, block_id: uint8) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut buf: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */

    if XLogReadBufferForRedo(record, block_id, &raw mut buf) == BLK_NEEDS_REDO {
        let page: Page = BufferGetPage(buf);
        let pageop: BTPageOpaque = BTPageGetOpaque(page);

        Assert!(P_INCOMPLETE_SPLIT(pageop) != 0);
        (*pageop).btpo_flags = ((*pageop).btpo_flags as c_int & !BTP_INCOMPLETE_SPLIT) as uint16;

        PageSetLSN(page, lsn);
        MarkBufferDirty(buf);
    }
    if BufferIsValid(buf) {
        UnlockReleaseBuffer(buf);
    }
}

unsafe fn btree_xlog_insert(
    isleaf: bool,
    ismeta: bool,
    posting: bool,
    record: *mut XLogReaderState,
) {
    pg_func!(btree_xlog_insert);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_insert = XLogRecGetData(record) as *mut xl_btree_insert;
    let mut buffer: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */
    let page: Page;

    /*
     * Insertion to an internal page finishes an incomplete split at the child
     * level.  Clear the incomplete-split flag in the child.  Note: during
     * normal operation, the child and parent pages are locked at the same
     * time (the locks are coupled), so that clearing the flag and inserting
     * the downlink appear atomic to other backends.  We don't bother with
     * that during replay, because readers don't care about the
     * incomplete-split flag and there cannot be updates happening.
     */
    if !isleaf {
        _bt_clear_incomplete_split(record, 1);
    }
    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let mut datalen: Size = 0;
        let mut datapos: *mut c_char = XLogRecGetBlockData(record, 0, &raw mut datalen);

        page = BufferGetPage(buffer);

        if !posting {
            /* Simple retail insertion */
            if PageAddItem(page, datapos, datalen, (*xlrec).offnum, false, false)
                == InvalidOffsetNumber
            {
                elog!(PANIC, "failed to add new item");
            }
        } else {
            let itemid: ItemId;
            let oposting: IndexTuple;
            let newitem: IndexTuple;
            let nposting: IndexTuple;
            let postingoff: uint16;

            /*
             * A posting list split occurred during leaf page insertion.  WAL
             * record data will start with an offset number representing the
             * point in an existing posting list that a split occurs at.
             *
             * Use _bt_swap_posting() to repeat posting list split steps from
             * primary.  Note that newitem from WAL record is 'orignewitem',
             * not the final version of newitem that is actually inserted on
             * page.
             */
            postingoff = *(datapos as *mut uint16);
            datapos = datapos.wrapping_add(size_of::<uint16>());
            datalen = datalen.wrapping_sub(size_of::<uint16>());

            itemid = PageGetItemId(page, OffsetNumberPrev((*xlrec).offnum));
            oposting = PageGetItem(page, itemid) as IndexTuple;

            /* Use mutable, aligned newitem copy in _bt_swap_posting() */
            Assert!(isleaf && postingoff > 0);
            newitem = CopyIndexTuple(datapos as IndexTuple);
            nposting = _bt_swap_posting(newitem, oposting, postingoff as c_int);

            /* Replace existing posting list with post-split version */
            memcpy(
                oposting as *mut c_void,
                nposting as *const c_void,
                MAXALIGN(IndexTupleSize(nposting)),
            );

            /* Insert "final" new item (not orignewitem from WAL stream) */
            Assert!(IndexTupleSize(newitem) == datalen);
            if PageAddItem(page, newitem, datalen, (*xlrec).offnum, false, false)
                == InvalidOffsetNumber
            {
                elog!(PANIC, "failed to add posting split new item");
            }
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /*
     * Note: in normal operation, we'd update the metapage while still holding
     * lock on the page we inserted into.  But during replay it's not
     * necessary to hold that lock, since no other index updates can be
     * happening concurrently, and readers will cope fine with following an
     * obsolete link from the metapage.
     */
    if ismeta {
        _bt_restore_meta(record, 2);
    }
}

#[allow(unused_assignments)]
unsafe fn btree_xlog_split(newitemonleft: bool, record: *mut XLogReaderState) {
    pg_func!(btree_xlog_split);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_split = XLogRecGetData(record) as *mut xl_btree_split;
    let isleaf: bool = (*xlrec).level == 0;
    let mut buf: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */
    let rbuf: Buffer;
    let rpage: Page;
    let ropaque: BTPageOpaque;
    let mut datapos: *mut c_char;
    let mut datalen: Size = 0;
    let mut origpagenumber: BlockNumber = 0;
    let mut rightpagenumber: BlockNumber = 0;
    let mut spagenumber: BlockNumber = 0;

    XLogRecGetBlockTag(record, 0, null_mut(), null_mut(), &raw mut origpagenumber);
    XLogRecGetBlockTag(record, 1, null_mut(), null_mut(), &raw mut rightpagenumber);
    if !XLogRecGetBlockTagExtended(
        record,
        2,
        null_mut(),
        null_mut(),
        &raw mut spagenumber,
        null_mut(),
    ) {
        spagenumber = P_NONE as BlockNumber;
    }

    /*
     * Clear the incomplete split flag on the appropriate child page one level
     * down when origpage/buf is an internal page (there must have been
     * cascading page splits during original execution in the event of an
     * internal page split).  This is like the corresponding btree_xlog_insert
     * call for internal pages.  We're not clearing the incomplete split flag
     * for the current page split here (you can think of this as part of the
     * insert of newitem that the page split action needs to perform in
     * passing).
     *
     * Like in btree_xlog_insert, this can be done before locking other pages.
     * We never need to couple cross-level locks in REDO routines.
     */
    if !isleaf {
        _bt_clear_incomplete_split(record, 3);
    }

    /* Reconstruct right (new) sibling page from scratch */
    rbuf = XLogInitBufferForRedo(record, 1);
    datapos = XLogRecGetBlockData(record, 1, &raw mut datalen);
    rpage = BufferGetPage(rbuf);

    _bt_pageinit(rpage, BufferGetPageSize(rbuf));
    ropaque = BTPageGetOpaque(rpage);

    (*ropaque).btpo_prev = origpagenumber;
    (*ropaque).btpo_next = spagenumber;
    (*ropaque).btpo_level = (*xlrec).level;
    (*ropaque).btpo_flags = (if isleaf { BTP_LEAF } else { 0 }) as uint16;
    (*ropaque).btpo_cycleid = 0;

    /* datalen, a Size, is converted to int by the call */
    _bt_restore_page(rpage, datapos, datalen as c_int);

    PageSetLSN(rpage, lsn);
    MarkBufferDirty(rbuf);

    /* Now reconstruct original page (left half of split) */
    if XLogReadBufferForRedo(record, 0, &raw mut buf) == BLK_NEEDS_REDO {
        /*
         * To retain the same physical order of the tuples that they had, we
         * initialize a temporary empty page for the left page and add all the
         * items to that in item number order.  This mirrors how _bt_split()
         * works.  Retaining the same physical order makes WAL consistency
         * checking possible.  See also _bt_restore_page(), which does the
         * same for the right page.
         */
        let origpage: Page = BufferGetPage(buf);
        let oopaque: BTPageOpaque = BTPageGetOpaque(origpage);
        let mut off: OffsetNumber;
        let mut newitem: IndexTuple = null_mut();
        let left_hikey: IndexTuple;
        let mut nposting: IndexTuple = null_mut();
        let mut newitemsz: Size = 0;
        let left_hikeysz: Size;
        let leftpage: Page;
        let mut leftoff: OffsetNumber;
        let mut replacepostingoff: OffsetNumber = InvalidOffsetNumber;

        datapos = XLogRecGetBlockData(record, 0, &raw mut datalen);

        if newitemonleft || (*xlrec).postingoff != 0 {
            newitem = datapos as IndexTuple;
            newitemsz = MAXALIGN(IndexTupleSize(newitem));
            datapos = datapos.wrapping_add(newitemsz);
            datalen = datalen.wrapping_sub(newitemsz);

            if (*xlrec).postingoff != 0 {
                let itemid: ItemId;
                let oposting: IndexTuple;

                /* Posting list must be at offset number before new item's */
                replacepostingoff = OffsetNumberPrev((*xlrec).newitemoff);

                /* Use mutable, aligned newitem copy in _bt_swap_posting() */
                newitem = CopyIndexTuple(newitem);
                itemid = PageGetItemId(origpage, replacepostingoff);
                oposting = PageGetItem(origpage, itemid) as IndexTuple;
                nposting = _bt_swap_posting(newitem, oposting, (*xlrec).postingoff as c_int);
            }
        }

        /*
         * Extract left hikey and its size.  We assume that 16-bit alignment
         * is enough to apply IndexTupleSize (since it's fetching from a
         * uint16 field).
         */
        left_hikey = datapos as IndexTuple;
        left_hikeysz = MAXALIGN(IndexTupleSize(left_hikey));
        datapos = datapos.wrapping_add(left_hikeysz);
        datalen = datalen.wrapping_sub(left_hikeysz);

        Assert!(datalen == 0);

        leftpage = PageGetTempPageCopySpecial(origpage);

        /* Add high key tuple from WAL record to temp page */
        leftoff = P_HIKEY;
        if PageAddItem(leftpage, left_hikey, left_hikeysz, P_HIKEY, false, false)
            == InvalidOffsetNumber
        {
            elog!(ERROR, "failed to add high key to left page after split");
        }
        leftoff = OffsetNumberNext(leftoff);

        off = P_FIRSTDATAKEY(oopaque) as OffsetNumber;
        while off < (*xlrec).firstrightoff {
            let itemid: ItemId;
            let itemsz: Size;
            let item: IndexTuple;

            /* Add replacement posting list when required */
            if off == replacepostingoff {
                Assert!(newitemonleft || (*xlrec).firstrightoff == (*xlrec).newitemoff);
                if PageAddItem(
                    leftpage,
                    nposting,
                    MAXALIGN(IndexTupleSize(nposting)),
                    leftoff,
                    false,
                    false,
                ) == InvalidOffsetNumber
                {
                    elog!(
                        ERROR,
                        "failed to add new posting list item to left page after split"
                    );
                }
                leftoff = OffsetNumberNext(leftoff);
                /* off++ in the for statement: off < firstrightoff, no wrap */
                off += 1;
                continue; /* don't insert oposting */
            }
            /* add the new item if it was inserted on left page */
            else if newitemonleft && off == (*xlrec).newitemoff {
                if PageAddItem(leftpage, newitem, newitemsz, leftoff, false, false)
                    == InvalidOffsetNumber
                {
                    elog!(ERROR, "failed to add new item to left page after split");
                }
                leftoff = OffsetNumberNext(leftoff);
            }

            itemid = PageGetItemId(origpage, off);
            itemsz = ItemIdGetLength(itemid) as Size;
            item = PageGetItem(origpage, itemid) as IndexTuple;
            if PageAddItem(leftpage, item, itemsz, leftoff, false, false) == InvalidOffsetNumber {
                elog!(ERROR, "failed to add old item to left page after split");
            }
            leftoff = OffsetNumberNext(leftoff);
            /* off < firstrightoff, so off + 1 does not wrap */
            off += 1;
        }

        /* cope with possibility that newitem goes at the end */
        if newitemonleft && off == (*xlrec).newitemoff {
            if PageAddItem(leftpage, newitem, newitemsz, leftoff, false, false)
                == InvalidOffsetNumber
            {
                elog!(ERROR, "failed to add new item to left page after split");
            }
            leftoff = OffsetNumberNext(leftoff);
        }

        PageRestoreTempPage(leftpage, origpage);

        /* Fix opaque fields */
        (*oopaque).btpo_flags = BTP_INCOMPLETE_SPLIT as uint16;
        if isleaf {
            (*oopaque).btpo_flags = ((*oopaque).btpo_flags as c_int | BTP_LEAF) as uint16;
        }
        (*oopaque).btpo_next = rightpagenumber;
        (*oopaque).btpo_cycleid = 0;

        PageSetLSN(origpage, lsn);
        MarkBufferDirty(buf);
    }

    /* Fix left-link of the page to the right of the new right sibling */
    if spagenumber != P_NONE as BlockNumber {
        let mut sbuf: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */

        if XLogReadBufferForRedo(record, 2, &raw mut sbuf) == BLK_NEEDS_REDO {
            let spage: Page = BufferGetPage(sbuf);
            let spageop: BTPageOpaque = BTPageGetOpaque(spage);

            (*spageop).btpo_prev = rightpagenumber;

            PageSetLSN(spage, lsn);
            MarkBufferDirty(sbuf);
        }
        if BufferIsValid(sbuf) {
            UnlockReleaseBuffer(sbuf);
        }
    }

    /*
     * Finally, release the remaining buffers.  sbuf, rbuf, and buf must be
     * released together, so that readers cannot observe inconsistencies.
     */
    UnlockReleaseBuffer(rbuf);
    if BufferIsValid(buf) {
        UnlockReleaseBuffer(buf);
    }
}

unsafe fn btree_xlog_dedup(record: *mut XLogReaderState) {
    pg_func!(btree_xlog_dedup);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_dedup = XLogRecGetData(record) as *mut xl_btree_dedup;
    let mut buf: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */

    if XLogReadBufferForRedo(record, 0, &raw mut buf) == BLK_NEEDS_REDO {
        let ptr: *mut c_char = XLogRecGetBlockData(record, 0, null_mut());
        let page: Page = BufferGetPage(buf);
        let opaque: BTPageOpaque = BTPageGetOpaque(page);
        let mut offnum: OffsetNumber;
        let minoff: OffsetNumber;
        let maxoff: OffsetNumber;
        let state: BTDedupState;
        let intervals: *mut BTDedupInterval;
        let newpage: Page;

        state = palloc_object::<BTDedupStateData>();
        (*state).deduplicate = true; /* unused */
        (*state).nmaxitems = 0; /* unused */
        /* Conservatively use larger maxpostingsize than primary */
        (*state).maxpostingsize = BTMaxItemSize;
        (*state).base = null_mut();
        (*state).baseoff = InvalidOffsetNumber;
        (*state).basetupsize = 0;
        (*state).htids = palloc((*state).maxpostingsize) as ItemPointer;
        (*state).nhtids = 0;
        (*state).nitems = 0;
        (*state).phystupsize = 0;
        (*state).nintervals = 0;

        minoff = P_FIRSTDATAKEY(opaque) as OffsetNumber;
        maxoff = PageGetMaxOffsetNumber(page);
        newpage = PageGetTempPageCopySpecial(page);

        if P_RIGHTMOST(opaque) == 0 {
            let itemid: ItemId = PageGetItemId(page, P_HIKEY);
            let itemsz: Size = ItemIdGetLength(itemid) as Size;
            let item: IndexTuple = PageGetItem(page, itemid) as IndexTuple;

            if PageAddItem(newpage, item, itemsz, P_HIKEY, false, false) == InvalidOffsetNumber {
                elog!(ERROR, "deduplication failed to add highkey");
            }
        }

        intervals = ptr as *mut BTDedupInterval;
        offnum = minoff;
        while offnum <= maxoff {
            let itemid: ItemId = PageGetItemId(page, offnum);
            let itup: IndexTuple = PageGetItem(page, itemid) as IndexTuple;

            if offnum == minoff {
                _bt_dedup_start_pending(state, itup, offnum);
            } else if (*state).nintervals < (*xlrec).nintervals as c_int
                && (*state).baseoff == (*intervals.offset((*state).nintervals as isize)).baseoff
                && (*state).nitems
                    < (*intervals.offset((*state).nintervals as isize)).nitems as c_int
            {
                if !_bt_dedup_save_htid(state, itup) {
                    elog!(
                        ERROR,
                        "deduplication failed to add heap tid to pending posting list"
                    );
                }
            } else {
                _bt_dedup_finish_pending(newpage, state);
                _bt_dedup_start_pending(state, itup, offnum);
            }
            offnum = OffsetNumberNext(offnum);
        }

        _bt_dedup_finish_pending(newpage, state);
        Assert!((*state).nintervals == (*xlrec).nintervals as c_int);
        Assert!(
            memcmp(
                &raw const (*state).intervals as *const c_void,
                intervals as *const c_void,
                ((*state).nintervals as Size).wrapping_mul(size_of::<BTDedupInterval>()),
            ) == 0
        );

        if P_HAS_GARBAGE(opaque) != 0 {
            let nopaque: BTPageOpaque = BTPageGetOpaque(newpage);

            (*nopaque).btpo_flags = ((*nopaque).btpo_flags as c_int & !BTP_HAS_GARBAGE) as uint16;
        }

        PageRestoreTempPage(newpage, page);
        PageSetLSN(page, lsn);
        MarkBufferDirty(buf);
    }

    if BufferIsValid(buf) {
        UnlockReleaseBuffer(buf);
    }
}

unsafe fn btree_xlog_updates(
    page: Page,
    updatedoffsets: *mut OffsetNumber,
    mut updates: *mut xl_btree_update,
    nupdated: c_int,
) {
    pg_func!(btree_xlog_updates);
    let mut vacposting: BTVacuumPosting;
    let mut origtuple: IndexTuple;
    let mut itemid: ItemId;
    let mut itemsz: Size;

    let mut i: c_int = 0;
    while i < nupdated {
        itemid = PageGetItemId(page, *updatedoffsets.offset(i as isize));
        origtuple = PageGetItem(page, itemid) as IndexTuple;

        /* offsetof + uint16 * sizeof, in size_t */
        vacposting = palloc(
            offset_of!(BTVacuumPostingData, deletetids)
                .wrapping_add(((*updates).ndeletedtids as Size).wrapping_mul(size_of::<uint16>())),
        ) as BTVacuumPosting;
        (*vacposting).updatedoffset = *updatedoffsets.offset(i as isize);
        (*vacposting).itup = origtuple;
        (*vacposting).ndeletedtids = (*updates).ndeletedtids;
        memcpy(
            &raw mut (*vacposting).deletetids as *mut c_void,
            (updates as *mut c_char).wrapping_add(SizeOfBtreeUpdate) as *const c_void,
            ((*updates).ndeletedtids as Size).wrapping_mul(size_of::<uint16>()),
        );

        _bt_update_posting(vacposting);

        /* Overwrite updated version of tuple */
        itemsz = MAXALIGN(IndexTupleSize((*vacposting).itup));
        if !PageIndexTupleOverwrite(
            page,
            *updatedoffsets.offset(i as isize),
            (*vacposting).itup as *const c_void,
            itemsz,
        ) {
            elog!(PANIC, "failed to update partially dead item");
        }

        pfree((*vacposting).itup as *mut c_void);
        pfree(vacposting as *mut c_void);

        /* advance to next xl_btree_update from array */
        updates = (updates as *mut c_char)
            .wrapping_add(SizeOfBtreeUpdate)
            .wrapping_add(((*updates).ndeletedtids as Size).wrapping_mul(size_of::<uint16>()))
            as *mut xl_btree_update;
        i += 1;
    }
}

unsafe fn btree_xlog_vacuum(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_vacuum = XLogRecGetData(record) as *mut xl_btree_vacuum;
    let mut buffer: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */
    let page: Page;
    let opaque: BTPageOpaque;

    /*
     * We need to take a cleanup lock here, just like btvacuumpage(). However,
     * it isn't necessary to exhaustively get a cleanup lock on every block in
     * the index during recovery (just getting a cleanup lock on pages with
     * items to kill suffices).  See nbtree/README for details.
     */
    if XLogReadBufferForRedoExtended(record, 0, RBM_NORMAL, true, &raw mut buffer) == BLK_NEEDS_REDO
    {
        let ptr: *mut c_char = XLogRecGetBlockData(record, 0, null_mut());

        page = BufferGetPage(buffer);

        if (*xlrec).nupdated as c_int > 0 {
            let updatedoffsets: *mut OffsetNumber;
            let updates: *mut xl_btree_update;

            updatedoffsets = ptr
                .wrapping_add(((*xlrec).ndeleted as Size).wrapping_mul(size_of::<OffsetNumber>()))
                as *mut OffsetNumber;
            updates = (updatedoffsets as *mut c_char)
                .wrapping_add(((*xlrec).nupdated as Size).wrapping_mul(size_of::<OffsetNumber>()))
                as *mut xl_btree_update;

            btree_xlog_updates(page, updatedoffsets, updates, (*xlrec).nupdated as c_int);
        }

        if (*xlrec).ndeleted as c_int > 0 {
            PageIndexMultiDelete(page, ptr as *mut OffsetNumber, (*xlrec).ndeleted as c_int);
        }

        /*
         * Clear the vacuum cycle ID, and mark the page as not containing any
         * LP_DEAD items
         */
        opaque = BTPageGetOpaque(page);
        (*opaque).btpo_cycleid = 0;
        (*opaque).btpo_flags = ((*opaque).btpo_flags as c_int & !BTP_HAS_GARBAGE) as uint16;

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn btree_xlog_delete(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_delete = XLogRecGetData(record) as *mut xl_btree_delete;
    let mut buffer: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */
    let page: Page;
    let opaque: BTPageOpaque;

    /*
     * If we have any conflict processing to do, it must happen before we
     * update the page
     */
    if InHotStandby() {
        let mut rlocator: RelFileLocator = core::mem::zeroed(); /* uninitialized in the C */

        XLogRecGetBlockTag(record, 0, &raw mut rlocator, null_mut(), null_mut());

        ResolveRecoveryConflictWithSnapshot(
            (*xlrec).snapshotConflictHorizon,
            (*xlrec).isCatalogRel,
            rlocator,
        );
    }

    /*
     * We don't need to take a cleanup lock to apply these changes. See
     * nbtree/README for details.
     */
    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let ptr: *mut c_char = XLogRecGetBlockData(record, 0, null_mut());

        page = BufferGetPage(buffer);

        if (*xlrec).nupdated as c_int > 0 {
            let updatedoffsets: *mut OffsetNumber;
            let updates: *mut xl_btree_update;

            updatedoffsets = ptr
                .wrapping_add(((*xlrec).ndeleted as Size).wrapping_mul(size_of::<OffsetNumber>()))
                as *mut OffsetNumber;
            updates = (updatedoffsets as *mut c_char)
                .wrapping_add(((*xlrec).nupdated as Size).wrapping_mul(size_of::<OffsetNumber>()))
                as *mut xl_btree_update;

            btree_xlog_updates(page, updatedoffsets, updates, (*xlrec).nupdated as c_int);
        }

        if (*xlrec).ndeleted as c_int > 0 {
            PageIndexMultiDelete(page, ptr as *mut OffsetNumber, (*xlrec).ndeleted as c_int);
        }

        /*
         * Do *not* clear the vacuum cycle ID, but do mark the page as not
         * containing any LP_DEAD items
         */
        opaque = BTPageGetOpaque(page);
        (*opaque).btpo_flags = ((*opaque).btpo_flags as c_int & !BTP_HAS_GARBAGE) as uint16;

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

#[allow(unused_variables, unused_assignments)]
unsafe fn btree_xlog_mark_page_halfdead(info: uint8, record: *mut XLogReaderState) {
    pg_func!(btree_xlog_mark_page_halfdead);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_mark_page_halfdead =
        XLogRecGetData(record) as *mut xl_btree_mark_page_halfdead;
    let mut buffer: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */
    let mut page: Page;
    let mut pageop: BTPageOpaque;
    let mut trunctuple: IndexTupleData = core::mem::zeroed(); /* uninitialized in the C */

    /*
     * In normal operation, we would lock all the pages this WAL record
     * touches before changing any of them.  In WAL replay, it should be okay
     * to lock just one page at a time, since no concurrent index updates can
     * be happening, and readers should not care whether they arrive at the
     * target page or not (since it's surely empty).
     */

    /* to-be-deleted subtree's parent page */
    if XLogReadBufferForRedo(record, 1, &raw mut buffer) == BLK_NEEDS_REDO {
        let poffset: OffsetNumber;
        let mut itemid: ItemId;
        let mut itup: IndexTuple;
        let mut nextoffset: OffsetNumber;
        let rightsib: BlockNumber;

        page = BufferGetPage(buffer);
        pageop = BTPageGetOpaque(page);

        poffset = (*xlrec).poffset;

        nextoffset = OffsetNumberNext(poffset);
        itemid = PageGetItemId(page, nextoffset);
        itup = PageGetItem(page, itemid) as IndexTuple;
        rightsib = BTreeTupleGetDownLink(itup);

        itemid = PageGetItemId(page, poffset);
        itup = PageGetItem(page, itemid) as IndexTuple;
        BTreeTupleSetDownLink(itup, rightsib);
        nextoffset = OffsetNumberNext(poffset);
        PageIndexTupleDelete(page, nextoffset);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }

    /*
     * Don't need to couple cross-level locks in REDO routines, so release
     * lock on internal page immediately
     */
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* Rewrite the leaf page as a halfdead page */
    buffer = XLogInitBufferForRedo(record, 0);
    page = BufferGetPage(buffer);

    _bt_pageinit(page, BufferGetPageSize(buffer));
    pageop = BTPageGetOpaque(page);

    (*pageop).btpo_prev = (*xlrec).leftblk;
    (*pageop).btpo_next = (*xlrec).rightblk;
    (*pageop).btpo_level = 0;
    (*pageop).btpo_flags = (BTP_HALF_DEAD | BTP_LEAF) as uint16;
    (*pageop).btpo_cycleid = 0;

    /*
     * Construct a dummy high key item that points to top parent page (value
     * is InvalidBlockNumber when the top parent page is the leaf page itself)
     */
    MemSet(&raw mut trunctuple, 0, size_of::<IndexTupleData>());
    trunctuple.t_info = size_of::<IndexTupleData>() as c_ushort;
    BTreeTupleSetTopParent(&raw mut trunctuple, (*xlrec).topparent);

    if PageAddItem(
        page,
        &raw const trunctuple,
        size_of::<IndexTupleData>(),
        P_HIKEY,
        false,
        false,
    ) == InvalidOffsetNumber
    {
        elog!(ERROR, "could not add dummy high key to half-dead page");
    }

    PageSetLSN(page, lsn);
    MarkBufferDirty(buffer);
    UnlockReleaseBuffer(buffer);
}

unsafe fn btree_xlog_unlink_page(info: uint8, record: *mut XLogReaderState) {
    pg_func!(btree_xlog_unlink_page);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_unlink_page = XLogRecGetData(record) as *mut xl_btree_unlink_page;
    let leftsib: BlockNumber;
    let rightsib: BlockNumber;
    let level: uint32;
    let isleaf: bool;
    let safexid: FullTransactionId;
    let mut leftbuf: Buffer = InvalidBuffer; /* uninitialized in the C; set below */
    let target: Buffer;
    let mut rightbuf: Buffer = InvalidBuffer; /* uninitialized in the C; set by the call */
    let mut page: Page;
    let mut pageop: BTPageOpaque;

    leftsib = (*xlrec).leftsib;
    rightsib = (*xlrec).rightsib;
    level = (*xlrec).level;
    isleaf = level == 0;
    safexid = (*xlrec).safexid;

    /* No leaftopparent for level 0 (leaf page) or level 1 target */
    Assert!(!BlockNumberIsValid((*xlrec).leaftopparent) || level > 1);

    /*
     * In normal operation, we would lock all the pages this WAL record
     * touches before changing any of them.  In WAL replay, we at least lock
     * the pages in the same standard left-to-right order (leftsib, target,
     * rightsib), and don't release the sibling locks until the target is
     * marked deleted.
     */

    /* Fix right-link of left sibling, if any */
    if leftsib != P_NONE as BlockNumber {
        if XLogReadBufferForRedo(record, 1, &raw mut leftbuf) == BLK_NEEDS_REDO {
            page = BufferGetPage(leftbuf);
            pageop = BTPageGetOpaque(page);
            (*pageop).btpo_next = rightsib;

            PageSetLSN(page, lsn);
            MarkBufferDirty(leftbuf);
        }
    } else {
        leftbuf = InvalidBuffer;
    }

    /* Rewrite target page as empty deleted page */
    target = XLogInitBufferForRedo(record, 0);
    page = BufferGetPage(target);

    _bt_pageinit(page, BufferGetPageSize(target));
    pageop = BTPageGetOpaque(page);

    (*pageop).btpo_prev = leftsib;
    (*pageop).btpo_next = rightsib;
    (*pageop).btpo_level = level;
    BTPageSetDeleted(page, safexid);
    if isleaf {
        (*pageop).btpo_flags = ((*pageop).btpo_flags as c_int | BTP_LEAF) as uint16;
    }
    (*pageop).btpo_cycleid = 0;

    PageSetLSN(page, lsn);
    MarkBufferDirty(target);

    /* Fix left-link of right sibling */
    if XLogReadBufferForRedo(record, 2, &raw mut rightbuf) == BLK_NEEDS_REDO {
        page = BufferGetPage(rightbuf);
        pageop = BTPageGetOpaque(page);
        (*pageop).btpo_prev = leftsib;

        PageSetLSN(page, lsn);
        MarkBufferDirty(rightbuf);
    }

    /* Release siblings */
    if BufferIsValid(leftbuf) {
        UnlockReleaseBuffer(leftbuf);
    }
    if BufferIsValid(rightbuf) {
        UnlockReleaseBuffer(rightbuf);
    }

    /* Release target */
    UnlockReleaseBuffer(target);

    /*
     * If we deleted a parent of the targeted leaf page, instead of the leaf
     * itself, update the leaf to point to the next remaining child in the
     * to-be-deleted subtree
     */
    if XLogRecHasBlockRef(record, 3) {
        /*
         * There is no real data on the page, so we just re-create it from
         * scratch using the information from the WAL record.
         *
         * Note that we don't end up here when the target page is also the
         * leafbuf page.  There is no need to add a dummy hikey item with a
         * top parent link when deleting leafbuf because it's the last page
         * we'll delete in the subtree undergoing deletion.
         */
        let leafbuf: Buffer;
        let mut trunctuple: IndexTupleData = core::mem::zeroed(); /* uninitialized in the C */

        Assert!(!isleaf);

        leafbuf = XLogInitBufferForRedo(record, 3);
        page = BufferGetPage(leafbuf);

        _bt_pageinit(page, BufferGetPageSize(leafbuf));
        pageop = BTPageGetOpaque(page);

        (*pageop).btpo_flags = (BTP_HALF_DEAD | BTP_LEAF) as uint16;
        (*pageop).btpo_prev = (*xlrec).leafleftsib;
        (*pageop).btpo_next = (*xlrec).leafrightsib;
        (*pageop).btpo_level = 0;
        (*pageop).btpo_cycleid = 0;

        /* Add a dummy hikey item */
        MemSet(&raw mut trunctuple, 0, size_of::<IndexTupleData>());
        trunctuple.t_info = size_of::<IndexTupleData>() as c_ushort;
        BTreeTupleSetTopParent(&raw mut trunctuple, (*xlrec).leaftopparent);

        if PageAddItem(
            page,
            &raw const trunctuple,
            size_of::<IndexTupleData>(),
            P_HIKEY,
            false,
            false,
        ) == InvalidOffsetNumber
        {
            elog!(ERROR, "could not add dummy high key to half-dead page");
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(leafbuf);
        UnlockReleaseBuffer(leafbuf);
    }

    /* Update metapage if needed */
    if info as c_int == XLOG_BTREE_UNLINK_PAGE_META {
        _bt_restore_meta(record, 4);
    }
}

unsafe fn btree_xlog_newroot(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_btree_newroot = XLogRecGetData(record) as *mut xl_btree_newroot;
    let buffer: Buffer;
    let page: Page;
    let pageop: BTPageOpaque;
    let ptr: *mut c_char;
    let mut len: Size = 0;

    buffer = XLogInitBufferForRedo(record, 0);
    page = BufferGetPage(buffer);

    _bt_pageinit(page, BufferGetPageSize(buffer));
    pageop = BTPageGetOpaque(page);

    (*pageop).btpo_flags = BTP_ROOT as uint16;
    (*pageop).btpo_next = P_NONE as BlockNumber;
    (*pageop).btpo_prev = (*pageop).btpo_next;
    (*pageop).btpo_level = (*xlrec).level;
    if (*xlrec).level == 0 {
        (*pageop).btpo_flags = ((*pageop).btpo_flags as c_int | BTP_LEAF) as uint16;
    }
    (*pageop).btpo_cycleid = 0;

    if (*xlrec).level > 0 {
        ptr = XLogRecGetBlockData(record, 0, &raw mut len);
        /* len, a Size, is converted to int by the call */
        _bt_restore_page(page, ptr, len as c_int);

        /* Clear the incomplete-split flag in left child */
        _bt_clear_incomplete_split(record, 1);
    }

    PageSetLSN(page, lsn);
    MarkBufferDirty(buffer);
    UnlockReleaseBuffer(buffer);

    _bt_restore_meta(record, 2);
}

/*
 * In general VACUUM must defer recycling as a way of avoiding certain race
 * conditions.  Deleted pages contain a safexid value that is used by VACUUM
 * to determine whether or not it's safe to place a page that was deleted by
 * VACUUM earlier into the FSM now.  See nbtree/README.
 *
 * As far as any backend operating during original execution is concerned, the
 * FSM is a cache of recycle-safe pages; the mere presence of the page in the
 * FSM indicates that the page must already be safe to recycle (actually,
 * _bt_allocbuf() verifies it's safe using BTPageIsRecyclable(), but that's
 * just because it would be unwise to completely trust the FSM, given its
 * current limitations).
 *
 * This isn't sufficient to prevent similar concurrent recycling race
 * conditions during Hot Standby, though.  For that we need to log a
 * xl_btree_reuse_page record at the point that a page is actually recycled
 * and reused for an entirely unrelated page inside _bt_split().  These
 * records include the same safexid value from the original deleted page,
 * stored in the record's snapshotConflictHorizon field.
 *
 * The GlobalVisCheckRemovableFullXid() test in BTPageIsRecyclable() is used
 * to determine if it's safe to recycle a page.  This mirrors our own test:
 * the PGPROC->xmin > limitXmin test inside GetConflictingVirtualXIDs().
 * Consequently, one XID value achieves the same exclusion effect on primary
 * and standby.
 */
unsafe fn btree_xlog_reuse_page(record: *mut XLogReaderState) {
    let xlrec: *mut xl_btree_reuse_page = XLogRecGetData(record) as *mut xl_btree_reuse_page;

    if InHotStandby() {
        ResolveRecoveryConflictWithSnapshotFullXid(
            (*xlrec).snapshotConflictHorizon,
            (*xlrec).isCatalogRel,
            (*xlrec).locator,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btree_redo(record: *mut XLogReaderState) {
    pg_func!(btree_redo);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let oldCtx: MemoryContext;

    oldCtx = MemoryContextSwitchTo(opCtx);
    match info as c_int {
        XLOG_BTREE_INSERT_LEAF => {
            btree_xlog_insert(true, false, false, record);
        }
        XLOG_BTREE_INSERT_UPPER => {
            btree_xlog_insert(false, false, false, record);
        }
        XLOG_BTREE_INSERT_META => {
            btree_xlog_insert(false, true, false, record);
        }
        XLOG_BTREE_SPLIT_L => {
            btree_xlog_split(true, record);
        }
        XLOG_BTREE_SPLIT_R => {
            btree_xlog_split(false, record);
        }
        XLOG_BTREE_INSERT_POST => {
            btree_xlog_insert(true, false, true, record);
        }
        XLOG_BTREE_DEDUP => {
            btree_xlog_dedup(record);
        }
        XLOG_BTREE_VACUUM => {
            btree_xlog_vacuum(record);
        }
        XLOG_BTREE_DELETE => {
            btree_xlog_delete(record);
        }
        XLOG_BTREE_MARK_PAGE_HALFDEAD => {
            btree_xlog_mark_page_halfdead(info, record);
        }
        /* case XLOG_BTREE_UNLINK_PAGE: falls through to the next case */
        XLOG_BTREE_UNLINK_PAGE | XLOG_BTREE_UNLINK_PAGE_META => {
            btree_xlog_unlink_page(info, record);
        }
        XLOG_BTREE_NEWROOT => {
            btree_xlog_newroot(record);
        }
        XLOG_BTREE_REUSE_PAGE => {
            btree_xlog_reuse_page(record);
        }
        XLOG_BTREE_META_CLEANUP => {
            _bt_restore_meta(record, 0);
        }
        _ => {
            elog!(PANIC, "btree_redo: unknown op code %u", info as c_uint);
        }
    }
    MemoryContextSwitchTo(oldCtx);
    MemoryContextReset(opCtx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btree_xlog_startup() {
    opCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Btree recovery temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btree_xlog_cleanup() {
    MemoryContextDelete(opCtx);
    opCtx = null_mut();
}

/*
 * Mask a btree page before performing consistency checks on it.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn btree_mask(pagedata: *mut c_char, blkno: BlockNumber) {
    let page: Page = pagedata as Page;
    let maskopaq: BTPageOpaque;

    mask_page_lsn_and_checksum(page);

    mask_page_hint_bits(page);
    mask_unused_space(page);

    maskopaq = BTPageGetOpaque(page);

    if P_ISLEAF(maskopaq) != 0 {
        /*
         * In btree leaf pages, it is possible to modify the LP_FLAGS without
         * emitting any WAL record. Hence, mask the line pointer flags. See
         * _bt_killitems(), _bt_check_unique() for details.
         */
        mask_lp_flags(page);
    }

    /*
     * BTP_HAS_GARBAGE is just an un-logged hint bit. So, mask it. See
     * _bt_delete_or_dedup_one_page(), _bt_killitems(), and _bt_check_unique()
     * for details.
     */
    (*maskopaq).btpo_flags = ((*maskopaq).btpo_flags as c_int & !BTP_HAS_GARBAGE) as uint16;

    /*
     * During replay of a btree page split, we don't set the BTP_SPLIT_END
     * flag of the right sibling and initialize the cycle_id to 0 for the same
     * page. See btree_xlog_split() for details.
     */
    (*maskopaq).btpo_flags = ((*maskopaq).btpo_flags as c_int & !BTP_SPLIT_END) as uint16;
    (*maskopaq).btpo_cycleid = 0;
}
