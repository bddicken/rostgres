/*
 * brin_pageops.c
 *		Page-handling routines for BRIN indexes
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_pageops.rs
 *
 * Ported from brin_pageops.c.
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::*;

pg_check_decl!(brin_doupdate(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(brin_can_do_samepage_update(_, _, _));
pg_check_decl!(brin_doinsert(_, _, _, _, _, _, _));
pg_check_decl!(brin_page_init(_, _));
pg_check_decl!(brin_metapage_init(_, _, _));
pg_check_decl!(brin_start_evacuating_page(_, _));
pg_check_decl!(brin_evacuate_page(_, _, _, _));
pg_check_decl!(brin_page_cleanup(_, _));

/*
 * Maximum size of an entry in a BRIN_PAGETYPE_REGULAR page.  We can tolerate
 * a single item per page, unlike other index AMs.
 */
/*
 * #define BrinMaxItemSize \
 *     MAXALIGN_DOWN(BLCKSZ - \
 *                   (MAXALIGN(SizeOfPageHeaderData + \
 *                             sizeof(ItemIdData)) + \
 *                    MAXALIGN(sizeof(BrinSpecialSpace))))
 *
 * BLCKSZ, an int, is converted to size_t for the subtraction: a size_t.
 */
const BrinMaxItemSize: Size = MAXALIGN_DOWN(
    (BLCKSZ as Size)
        - (MAXALIGN(SizeOfPageHeaderData + size_of::<ItemIdData>())
            + MAXALIGN(size_of::<BrinSpecialSpace>())),
);

/*
 * Update tuple origtup (size origsz), located in offset oldoff of buffer
 * oldbuf, to newtup (size newsz) as summary tuple for the page range starting
 * at heapBlk.  oldbuf must not be locked on entry, and is not locked at exit.
 *
 * If samepage is true, attempt to put the new tuple in the same page, but if
 * there's no room, use some other one.
 *
 * If the update is successful, return true; the revmap is updated to point to
 * the new tuple.  If the update is not done for whatever reason, return false.
 * Caller may retry the update if this happens.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_doupdate(
    idxrel: Relation,
    pagesPerRange: BlockNumber,
    revmap: *mut BrinRevmap,
    heapBlk: BlockNumber,
    oldbuf: Buffer,
    oldoff: OffsetNumber,
    origtup: *const BrinTuple,
    origsz: Size,
    newtup: *const BrinTuple,
    newsz: Size,
    samepage: bool,
) -> bool {
    pg_func!(brin_doupdate);

    let oldpage: Page;
    let oldlp: ItemId;
    let oldtup: *mut BrinTuple;
    let oldsz: Size;
    let mut newbuf: Buffer;
    let mut newblk: BlockNumber = InvalidBlockNumber;
    let mut extended: bool = false; /* uninitialized in the C; set on every path before use */

    Assert!(newsz == MAXALIGN(newsz));

    /* If the item is oversized, don't bother. */
    if newsz > BrinMaxItemSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "index row size %zu exceeds maximum %zu for index \"%s\"",
                newsz,
                BrinMaxItemSize,
                RelationGetRelationName(idxrel)
            )
        );
        /* return false; keep compiler quiet */
    }

    /* make sure the revmap is long enough to contain the entry we need */
    brinRevmapExtend(revmap, heapBlk);

    if !samepage {
        /* need a page on which to put the item */
        newbuf = brin_getinsertbuffer(idxrel, oldbuf, newsz, &raw mut extended);
        if !BufferIsValid(newbuf) {
            Assert!(!extended);
            return false;
        }

        /*
         * Note: it's possible (though unlikely) that the returned newbuf is
         * the same as oldbuf, if brin_getinsertbuffer determined that the old
         * buffer does in fact have enough space.
         */
        if newbuf == oldbuf {
            Assert!(!extended);
            newbuf = InvalidBuffer as Buffer;
        } else {
            newblk = BufferGetBlockNumber(newbuf);
        }
    } else {
        LockBuffer(oldbuf, BUFFER_LOCK_EXCLUSIVE);
        newbuf = InvalidBuffer as Buffer;
        extended = false;
    }
    oldpage = BufferGetPage(oldbuf);
    oldlp = PageGetItemId(oldpage, oldoff);

    /*
     * Check that the old tuple wasn't updated concurrently: it might have
     * moved someplace else entirely, and for that matter the whole page
     * might've become a revmap page.  Note that in the first two cases
     * checked here, the "oldlp" we just calculated is garbage; but
     * PageGetItemId() is simple enough that it was safe to do that
     * calculation anyway.
     */
    if !BRIN_IS_REGULAR_PAGE(oldpage)
        || oldoff > PageGetMaxOffsetNumber(oldpage)
        || !ItemIdIsNormal(oldlp)
    {
        LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);

        /*
         * If this happens, and the new buffer was obtained by extending the
         * relation, then we need to ensure we don't leave it uninitialized or
         * forget about it.
         */
        if BufferIsValid(newbuf) {
            if extended {
                brin_initialize_empty_new_buffer(idxrel, newbuf);
            }
            UnlockReleaseBuffer(newbuf);
            if extended {
                FreeSpaceMapVacuumRange(idxrel, newblk, newblk.wrapping_add(1));
            }
        }
        return false;
    }

    /* the unsigned bit-field, promoted to int, converted to Size */
    oldsz = ItemIdGetLength(oldlp) as Size;
    oldtup = PageGetItem(oldpage, oldlp) as *mut BrinTuple;

    /*
     * ... or it might have been updated in place to different contents.
     */
    if !brin_tuples_equal(oldtup, oldsz, origtup, origsz) {
        LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);
        if BufferIsValid(newbuf) {
            /* As above, initialize and record new page if we got one */
            if extended {
                brin_initialize_empty_new_buffer(idxrel, newbuf);
            }
            UnlockReleaseBuffer(newbuf);
            if extended {
                FreeSpaceMapVacuumRange(idxrel, newblk, newblk.wrapping_add(1));
            }
        }
        return false;
    }

    /*
     * Great, the old tuple is intact.  We can proceed with the update.
     *
     * If there's enough room in the old page for the new tuple, replace it.
     *
     * Note that there might now be enough space on the page even though the
     * caller told us there isn't, if a concurrent update moved another tuple
     * elsewhere or replaced a tuple with a smaller one.
     */
    if (*BrinPageFlags(oldpage) as c_int & BRIN_EVACUATE_PAGE as c_int) == 0
        && brin_can_do_samepage_update(oldbuf, origsz, newsz)
    {
        START_CRIT_SECTION();
        if !PageIndexTupleOverwrite(oldpage, oldoff, newtup as *const c_void, newsz) {
            elog!(ERROR, "failed to replace BRIN tuple");
        }
        MarkBufferDirty(oldbuf);

        /* XLOG stuff */
        if RelationNeedsWAL(idxrel) {
            let mut xlrec: MaybeUninit<xl_brin_samepage_update> = MaybeUninit::uninit();
            let recptr: XLogRecPtr;
            let info: uint8 = XLOG_BRIN_SAMEPAGE_UPDATE as uint8;

            (*xlrec.as_mut_ptr()).offnum = oldoff;

            XLogBeginInsert();
            /* the size_t is converted to uint32 */
            XLogRegisterData(
                xlrec.as_ptr() as *const c_void,
                SizeOfBrinSamepageUpdate as uint32,
            );

            XLogRegisterBuffer(0, oldbuf, REGBUF_STANDARD as uint8);
            XLogRegisterBufData(0, newtup as *const c_void, newsz as uint32);

            recptr = XLogInsert(RM_BRIN_ID as RmgrId, info);

            PageSetLSN(oldpage, recptr);
        }

        END_CRIT_SECTION();

        LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);

        if BufferIsValid(newbuf) {
            /* As above, initialize and record new page if we got one */
            if extended {
                brin_initialize_empty_new_buffer(idxrel, newbuf);
            }
            UnlockReleaseBuffer(newbuf);
            if extended {
                FreeSpaceMapVacuumRange(idxrel, newblk, newblk.wrapping_add(1));
            }
        }

        true
    } else if newbuf == InvalidBuffer as Buffer {
        /*
         * Not enough space, but caller said that there was. Tell them to
         * start over.
         */
        LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);
        false
    } else {
        /*
         * Not enough free space on the oldpage. Put the new tuple on the new
         * page, and update the revmap.
         */
        let newpage: Page = BufferGetPage(newbuf);
        let revmapbuf: Buffer;
        let mut newtid: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();
        let newoff: OffsetNumber;
        let mut freespace: Size = 0;

        revmapbuf = brinLockRevmapPageForUpdate(revmap, heapBlk);

        START_CRIT_SECTION();

        /*
         * We need to initialize the page if it's newly obtained.  Note we
         * will WAL-log the initialization as part of the update, so we don't
         * need to do that here.
         */
        if extended {
            brin_page_init(newpage, BRIN_PAGETYPE_REGULAR as uint16);
        }

        PageIndexTupleDeleteNoCompact(oldpage, oldoff);
        newoff = PageAddItem(newpage, newtup, newsz, InvalidOffsetNumber, false, false);
        if newoff == InvalidOffsetNumber {
            elog!(ERROR, "failed to add BRIN tuple to new page");
        }
        MarkBufferDirty(oldbuf);
        MarkBufferDirty(newbuf);

        /* needed to update FSM below */
        if extended {
            freespace = br_page_get_freespace(newpage);
        }

        ItemPointerSet(newtid.as_mut_ptr(), newblk, newoff);
        brinSetHeapBlockItemptr(revmapbuf, pagesPerRange, heapBlk, newtid.assume_init());
        MarkBufferDirty(revmapbuf);

        /* XLOG stuff */
        if RelationNeedsWAL(idxrel) {
            /*
             * uninitialized in the C: SizeOfBrinUpdate covers the two padding
             * bytes after oldOffnum, which the C leaves as whatever its stack
             * held and the port zeroes.
             */
            let mut xlrec: xl_brin_update = core::mem::zeroed();
            let recptr: XLogRecPtr;
            let info: uint8;

            /* uint8 | int, computed in int, converted to uint8 */
            info = (XLOG_BRIN_UPDATE as c_int
                | (if extended {
                    XLOG_BRIN_INIT_PAGE as c_int
                } else {
                    0
                })) as uint8;

            xlrec.insert.offnum = newoff;
            xlrec.insert.heapBlk = heapBlk;
            xlrec.insert.pagesPerRange = pagesPerRange;
            xlrec.oldOffnum = oldoff;

            XLogBeginInsert();

            /* new page */
            XLogRegisterData(
                (&raw const xlrec) as *const c_void,
                SizeOfBrinUpdate as uint32,
            );

            XLogRegisterBuffer(
                0,
                newbuf,
                (REGBUF_STANDARD as c_int
                    | (if extended {
                        REGBUF_WILL_INIT as c_int
                    } else {
                        0
                    })) as uint8,
            );
            XLogRegisterBufData(0, newtup as *const c_void, newsz as uint32);

            /* revmap page */
            XLogRegisterBuffer(1, revmapbuf, 0);

            /* old page */
            XLogRegisterBuffer(2, oldbuf, REGBUF_STANDARD as uint8);

            recptr = XLogInsert(RM_BRIN_ID as RmgrId, info);

            PageSetLSN(oldpage, recptr);
            PageSetLSN(newpage, recptr);
            PageSetLSN(BufferGetPage(revmapbuf), recptr);
        }

        END_CRIT_SECTION();

        LockBuffer(revmapbuf, BUFFER_LOCK_UNLOCK);
        LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);
        UnlockReleaseBuffer(newbuf);

        if extended {
            RecordPageWithFreeSpace(idxrel, newblk, freespace);
            FreeSpaceMapVacuumRange(idxrel, newblk, newblk.wrapping_add(1));
        }

        true
    }
}

/*
 * Return whether brin_doupdate can do a samepage update.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_can_do_samepage_update(
    buffer: Buffer,
    origsz: Size,
    newsz: Size,
) -> bool {
    (newsz <= origsz) || PageGetExactFreeSpace(BufferGetPage(buffer)) >= newsz.wrapping_sub(origsz)
}

/*
 * Insert an index tuple into the index relation.  The revmap is updated to
 * mark the range containing the given page as pointing to the inserted entry.
 * A WAL record is written.
 *
 * The buffer, if valid, is first checked for free space to insert the new
 * entry; if there isn't enough, a new buffer is obtained and pinned.  No
 * buffer lock must be held on entry, no buffer lock is held on exit.
 *
 * Return value is the offset number where the tuple was inserted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_doinsert(
    idxrel: Relation,
    pagesPerRange: BlockNumber,
    revmap: *mut BrinRevmap,
    buffer: *mut Buffer,
    heapBlk: BlockNumber,
    tup: *const BrinTuple,
    itemsz: Size,
) -> OffsetNumber {
    pg_func!(brin_doinsert);

    let page: Page;
    let blk: BlockNumber;
    let off: OffsetNumber;
    let mut freespace: Size = 0;
    let revmapbuf: Buffer;
    let mut tid: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();
    let mut extended: bool = false; /* uninitialized in the C; set on every path before use */

    Assert!(itemsz == MAXALIGN(itemsz));

    /* If the item is oversized, don't even bother. */
    if itemsz > BrinMaxItemSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "index row size %zu exceeds maximum %zu for index \"%s\"",
                itemsz,
                BrinMaxItemSize,
                RelationGetRelationName(idxrel)
            )
        );
        /* return InvalidOffsetNumber; keep compiler quiet */
    }

    /* Make sure the revmap is long enough to contain the entry we need */
    brinRevmapExtend(revmap, heapBlk);

    /*
     * Acquire lock on buffer supplied by caller, if any.  If it doesn't have
     * enough space, unpin it to obtain a new one below.
     */
    if BufferIsValid(*buffer) {
        /*
         * It's possible that another backend (or ourselves!) extended the
         * revmap over the page we held a pin on, so we cannot assume that
         * it's still a regular page.
         */
        LockBuffer(*buffer, BUFFER_LOCK_EXCLUSIVE);
        if br_page_get_freespace(BufferGetPage(*buffer)) < itemsz {
            UnlockReleaseBuffer(*buffer);
            *buffer = InvalidBuffer as Buffer;
        }
    }

    /*
     * If we still don't have a usable buffer, have brin_getinsertbuffer
     * obtain one for us.
     */
    if !BufferIsValid(*buffer) {
        loop {
            *buffer =
                brin_getinsertbuffer(idxrel, InvalidBuffer as Buffer, itemsz, &raw mut extended);
            if BufferIsValid(*buffer) {
                break;
            }
        }
    } else {
        extended = false;
    }

    /* Now obtain lock on revmap buffer */
    revmapbuf = brinLockRevmapPageForUpdate(revmap, heapBlk);

    page = BufferGetPage(*buffer);
    blk = BufferGetBlockNumber(*buffer);

    /* Execute the actual insertion */
    START_CRIT_SECTION();
    if extended {
        brin_page_init(page, BRIN_PAGETYPE_REGULAR as uint16);
    }
    off = PageAddItem(page, tup, itemsz, InvalidOffsetNumber, false, false);
    if off == InvalidOffsetNumber {
        elog!(ERROR, "failed to add BRIN tuple to new page");
    }
    MarkBufferDirty(*buffer);

    /* needed to update FSM below */
    if extended {
        freespace = br_page_get_freespace(page);
    }

    ItemPointerSet(tid.as_mut_ptr(), blk, off);
    brinSetHeapBlockItemptr(revmapbuf, pagesPerRange, heapBlk, tid.assume_init());
    MarkBufferDirty(revmapbuf);

    /* XLOG stuff */
    if RelationNeedsWAL(idxrel) {
        /* uninitialized in the C; only the first SizeOfBrinInsert bytes are logged */
        let mut xlrec: xl_brin_insert = core::mem::zeroed();
        let recptr: XLogRecPtr;
        let info: uint8;

        info = (XLOG_BRIN_INSERT as c_int
            | (if extended {
                XLOG_BRIN_INIT_PAGE as c_int
            } else {
                0
            })) as uint8;
        xlrec.heapBlk = heapBlk;
        xlrec.pagesPerRange = pagesPerRange;
        xlrec.offnum = off;

        XLogBeginInsert();
        XLogRegisterData(
            (&raw const xlrec) as *const c_void,
            SizeOfBrinInsert as uint32,
        );

        XLogRegisterBuffer(
            0,
            *buffer,
            (REGBUF_STANDARD as c_int
                | (if extended {
                    REGBUF_WILL_INIT as c_int
                } else {
                    0
                })) as uint8,
        );
        XLogRegisterBufData(0, tup as *const c_void, itemsz as uint32);

        XLogRegisterBuffer(1, revmapbuf, 0);

        recptr = XLogInsert(RM_BRIN_ID as RmgrId, info);

        PageSetLSN(page, recptr);
        PageSetLSN(BufferGetPage(revmapbuf), recptr);
    }

    END_CRIT_SECTION();

    /* Tuple is firmly on buffer; we can release our locks */
    LockBuffer(*buffer, BUFFER_LOCK_UNLOCK);
    LockBuffer(revmapbuf, BUFFER_LOCK_UNLOCK);

    /*
     * BRIN_elog((DEBUG2, "inserted tuple (%u,%u) for range starting at %u",
     *            blk, off, heapBlk));
     * BRIN_DEBUG is #undef'd in brin_internal.h: ((void) 0)
     */

    if extended {
        RecordPageWithFreeSpace(idxrel, blk, freespace);
        FreeSpaceMapVacuumRange(idxrel, blk, blk.wrapping_add(1));
    }

    off
}

/*
 * Initialize a page with the given type.
 *
 * Caller is responsible for marking it dirty, as appropriate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_page_init(page: Page, type_: uint16) {
    /* BLCKSZ, an int, and the size_t are converted to Size */
    PageInit(page, BLCKSZ as Size, size_of::<BrinSpecialSpace>());

    *BrinPageType(page) = type_;
}

/*
 * Initialize a new BRIN index's metapage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_metapage_init(
    page: Page,
    pagesPerRange: BlockNumber,
    version: uint16,
) {
    let metadata: *mut BrinMetaPageData;

    brin_page_init(page, BRIN_PAGETYPE_META as uint16);

    metadata = PageGetContents(page) as *mut BrinMetaPageData;

    /* 0xA8109CFA, an unsigned int */
    (*metadata).brinMagic = BRIN_META_MAGIC as uint32;
    (*metadata).brinVersion = version as uint32;
    (*metadata).pagesPerRange = pagesPerRange;

    /*
     * Note we cheat here a little.  0 is not a valid revmap block number
     * (because it's the metapage buffer), but doing this enables the first
     * revmap page to be created when the index is.
     */
    (*metadata).lastRevmapPage = 0;

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.
     */
    /* the ptrdiff_t is converted to LocationIndex */
    (*(page as PageHeader)).pd_lower = ((metadata as *mut c_char)
        .wrapping_add(size_of::<BrinMetaPageData>())
        .offset_from(page as *mut c_char)) as LocationIndex;
}

/*
 * Initiate page evacuation protocol.
 *
 * The page must be locked in exclusive mode by the caller.
 *
 * If the page is not yet initialized or empty, return false without doing
 * anything; it can be used for revmap without any further changes.  If it
 * contains tuples, mark it for evacuation and return true.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn brin_start_evacuating_page(idxRel: Relation, buf: Buffer) -> bool {
    let mut off: OffsetNumber;
    let maxoff: OffsetNumber;
    let page: Page;

    page = BufferGetPage(buf);

    if PageIsNew(page) {
        return false;
    }

    maxoff = PageGetMaxOffsetNumber(page);
    off = FirstOffsetNumber;
    while off <= maxoff {
        let lp: ItemId;

        lp = PageGetItemId(page, off);
        if ItemIdIsUsed(lp) {
            /*
             * Prevent other backends from adding more stuff to this page:
             * BRIN_EVACUATE_PAGE informs br_page_get_freespace that this page
             * can no longer be used to add new tuples.  Note that this flag
             * is not WAL-logged, except accidentally.
             */
            *BrinPageFlags(page) =
                (*BrinPageFlags(page) as c_int | BRIN_EVACUATE_PAGE as c_int) as uint16;
            MarkBufferDirtyHint(buf, true);

            return true;
        }
        /* off++: maxoff is at most MaxOffsetNumber, so this does not wrap */
        off += 1;
    }
    false
}

/*
 * Move all tuples out of a page.
 *
 * The caller must hold lock on the page. The lock and pin are released.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_evacuate_page(
    idxRel: Relation,
    pagesPerRange: BlockNumber,
    revmap: *mut BrinRevmap,
    buf: Buffer,
) {
    let mut off: OffsetNumber;
    let maxoff: OffsetNumber;
    let page: Page;
    let btup: *mut BrinTuple = core::ptr::null_mut();
    let mut btupsz: Size = 0;

    page = BufferGetPage(buf);

    Assert!(*BrinPageFlags(page) as c_int & BRIN_EVACUATE_PAGE as c_int != 0);

    maxoff = PageGetMaxOffsetNumber(page);
    off = FirstOffsetNumber;
    while off <= maxoff {
        let mut tup: *mut BrinTuple;
        let sz: Size;
        let lp: ItemId;

        CHECK_FOR_INTERRUPTS();

        lp = PageGetItemId(page, off);
        if ItemIdIsUsed(lp) {
            sz = ItemIdGetLength(lp) as Size;
            tup = PageGetItem(page, lp) as *mut BrinTuple;
            tup = brin_copy_tuple(tup, sz, btup, &raw mut btupsz);

            LockBuffer(buf, BUFFER_LOCK_UNLOCK);

            if !brin_doupdate(
                idxRel,
                pagesPerRange,
                revmap,
                (*tup).bt_blkno,
                buf,
                off,
                tup,
                sz,
                tup,
                sz,
                false,
            ) {
                /* retry; off is at least FirstOffsetNumber here */
                off -= 1;
            }

            LockBuffer(buf, BUFFER_LOCK_SHARE);

            /* It's possible that someone extended the revmap over this page */
            if !BRIN_IS_REGULAR_PAGE(page) {
                break;
            }
        }
        /* off++: maxoff is at most MaxOffsetNumber, so this does not wrap */
        off += 1;
    }

    UnlockReleaseBuffer(buf);
}

/*
 * Given a BRIN index page, initialize it if necessary, and record its
 * current free space in the FSM.
 *
 * The main use for this is when, during vacuuming, an uninitialized page is
 * found, which could be the result of relation extension followed by a crash
 * before the page can be used.
 *
 * Here, we don't bother to update upper FSM pages, instead expecting that our
 * caller (brin_vacuum_scan) will fix them at the end of the scan.  Elsewhere
 * in this file, it's generally a good idea to propagate additions of free
 * space into the upper FSM pages immediately.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_page_cleanup(idxrel: Relation, buf: Buffer) {
    let page: Page = BufferGetPage(buf);

    /*
     * If a page was left uninitialized, initialize it now; also record it in
     * FSM.
     *
     * Somebody else might be extending the relation concurrently.  To avoid
     * re-initializing the page before they can grab the buffer lock, we
     * acquire the extension lock momentarily.  Since they hold the extension
     * lock from before getting the page and after its been initialized, we're
     * sure to see their initialization.
     */
    if PageIsNew(page) {
        LockRelationForExtension(idxrel, ShareLock as LOCKMODE);
        UnlockRelationForExtension(idxrel, ShareLock as LOCKMODE);

        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
        if PageIsNew(page) {
            brin_initialize_empty_new_buffer(idxrel, buf);
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
            return;
        }
        LockBuffer(buf, BUFFER_LOCK_UNLOCK);
    }

    /* Nothing to be done for non-regular index pages */
    if BRIN_IS_META_PAGE(BufferGetPage(buf)) || BRIN_IS_REVMAP_PAGE(BufferGetPage(buf)) {
        return;
    }

    /* Measure free space and record it */
    RecordPageWithFreeSpace(
        idxrel,
        BufferGetBlockNumber(buf),
        br_page_get_freespace(page),
    );
}

/*
 * Return a pinned and exclusively locked buffer which can be used to insert an
 * index item of size itemsz (caller must ensure not to request sizes
 * impossible to fulfill).  If oldbuf is a valid buffer, it is also locked (in
 * an order determined to avoid deadlocks).
 *
 * If we find that the old page is no longer a regular index page (because
 * of a revmap extension), the old buffer is unlocked and we return
 * InvalidBuffer.
 *
 * If there's no existing page with enough free space to accommodate the new
 * item, the relation is extended.  If this happens, *extended is set to true,
 * and it is the caller's responsibility to initialize the page (and WAL-log
 * that fact) prior to use.  The caller should also update the FSM with the
 * page's remaining free space after the insertion.
 *
 * Note that the caller is not expected to update FSM unless *extended is set
 * true.  This policy means that we'll update FSM when a page is created, and
 * when it's found to have too little space for a desired tuple insertion,
 * but not every single time we add a tuple to the page.
 *
 * Note that in some corner cases it is possible for this routine to extend
 * the relation and then not return the new page.  It is this routine's
 * responsibility to WAL-log the page initialization and to record the page in
 * FSM if that happens, since the caller certainly can't do it.
 */
unsafe fn brin_getinsertbuffer(
    irel: Relation,
    oldbuf: Buffer,
    itemsz: Size,
    extended: *mut bool,
) -> Buffer {
    pg_func!(brin_getinsertbuffer);

    let oldblk: BlockNumber;
    let mut newblk: BlockNumber;
    let mut page: Page;
    let mut freespace: Size;

    /* callers must have checked */
    Assert!(itemsz <= BrinMaxItemSize);

    if BufferIsValid(oldbuf) {
        oldblk = BufferGetBlockNumber(oldbuf);
    } else {
        oldblk = InvalidBlockNumber;
    }

    /* Choose initial target page, re-using existing target if known */
    newblk = RelationGetTargetBlock(irel);
    if newblk == InvalidBlockNumber {
        newblk = GetPageWithFreeSpace(irel, itemsz);
    }

    /*
     * Loop until we find a page with sufficient free space.  By the time we
     * return to caller out of this loop, both buffers are valid and locked;
     * if we have to restart here, neither page is locked and newblk isn't
     * pinned (if it's even valid).
     */
    loop {
        let buf: Buffer;
        let mut extensionLockHeld: bool = false;

        CHECK_FOR_INTERRUPTS();

        *extended = false;

        if newblk == InvalidBlockNumber {
            /*
             * There's not enough free space in any existing index page,
             * according to the FSM: extend the relation to obtain a shiny new
             * page.
             *
             * XXX: It's likely possible to use RBM_ZERO_AND_LOCK here,
             * which'd avoid the need to hold the extension lock during buffer
             * reclaim.
             */
            if !RELATION_IS_LOCAL(irel) {
                LockRelationForExtension(irel, ExclusiveLock as LOCKMODE);
                extensionLockHeld = true;
            }
            buf = ReadBuffer(irel, P_NEW);
            newblk = BufferGetBlockNumber(buf);
            *extended = true;

            /*
             * BRIN_elog((DEBUG2, "brin_getinsertbuffer: extending to page %u",
             *            BufferGetBlockNumber(buf)));
             * BRIN_DEBUG is #undef'd in brin_internal.h: ((void) 0)
             */
        } else if newblk == oldblk {
            /*
             * There's an odd corner-case here where the FSM is out-of-date,
             * and gave us the old page.
             */
            buf = oldbuf;
        } else {
            buf = ReadBuffer(irel, newblk);
        }

        /*
         * We lock the old buffer first, if it's earlier than the new one; but
         * then we need to check that it hasn't been turned into a revmap page
         * concurrently.  If we detect that that happened, give up and tell
         * caller to start over.
         */
        if BufferIsValid(oldbuf) && oldblk < newblk {
            LockBuffer(oldbuf, BUFFER_LOCK_EXCLUSIVE);
            if !BRIN_IS_REGULAR_PAGE(BufferGetPage(oldbuf)) {
                LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);

                /*
                 * It is possible that the new page was obtained from
                 * extending the relation.  In that case, we must be sure to
                 * record it in the FSM before leaving, because otherwise the
                 * space would be lost forever.  However, we cannot let an
                 * uninitialized page get in the FSM, so we need to initialize
                 * it first.
                 */
                if *extended {
                    brin_initialize_empty_new_buffer(irel, buf);
                }

                if extensionLockHeld {
                    UnlockRelationForExtension(irel, ExclusiveLock as LOCKMODE);
                }

                ReleaseBuffer(buf);

                if *extended {
                    FreeSpaceMapVacuumRange(irel, newblk, newblk.wrapping_add(1));
                    /* shouldn't matter, but don't confuse caller */
                    *extended = false;
                }

                return InvalidBuffer as Buffer;
            }
        }

        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);

        if extensionLockHeld {
            UnlockRelationForExtension(irel, ExclusiveLock as LOCKMODE);
        }

        page = BufferGetPage(buf);

        /*
         * We have a new buffer to insert into.  Check that the new page has
         * enough free space, and return it if it does; otherwise start over.
         * (br_page_get_freespace also checks that the FSM didn't hand us a
         * page that has since been repurposed for the revmap.)
         */
        freespace = if *extended {
            BrinMaxItemSize
        } else {
            br_page_get_freespace(page)
        };
        if freespace >= itemsz {
            RelationSetTargetBlock(irel, newblk);

            /*
             * Lock the old buffer if not locked already.  Note that in this
             * case we know for sure it's a regular page: it's later than the
             * new page we just got, which is not a revmap page, and revmap
             * pages are always consecutive.
             */
            if BufferIsValid(oldbuf) && oldblk > newblk {
                LockBuffer(oldbuf, BUFFER_LOCK_EXCLUSIVE);
                Assert!(BRIN_IS_REGULAR_PAGE(BufferGetPage(oldbuf)));
            }

            return buf;
        }

        /* This page is no good. */

        /*
         * If an entirely new page does not contain enough free space for the
         * new item, then surely that item is oversized.  Complain loudly; but
         * first make sure we initialize the page and record it as free, for
         * next time.
         */
        if *extended {
            brin_initialize_empty_new_buffer(irel, buf);
            /* since this should not happen, skip FreeSpaceMapVacuum */

            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "index row size %zu exceeds maximum %zu for index \"%s\"",
                    itemsz,
                    freespace,
                    RelationGetRelationName(irel)
                )
            );
            /* return InvalidBuffer; keep compiler quiet */
        }

        if newblk != oldblk {
            UnlockReleaseBuffer(buf);
        }
        if BufferIsValid(oldbuf) && oldblk <= newblk {
            LockBuffer(oldbuf, BUFFER_LOCK_UNLOCK);
        }

        /*
         * Update the FSM with the new, presumably smaller, freespace value
         * for this page, then search for a new target page.
         */
        newblk = RecordAndGetPageWithFreeSpace(irel, newblk, freespace, itemsz);
    }
}

/*
 * Initialize a page as an empty regular BRIN page, WAL-log this, and record
 * the page in FSM.
 *
 * There are several corner situations in which we extend the relation to
 * obtain a new page and later find that we cannot use it immediately.  When
 * that happens, we don't want to leave the page go unrecorded in FSM, because
 * there is no mechanism to get the space back and the index would bloat.
 * Also, because we would not WAL-log the action that would initialize the
 * page, the page would go uninitialized in a standby (or after recovery).
 *
 * While we record the page in FSM here, caller is responsible for doing FSM
 * upper-page update if that seems appropriate.
 */
unsafe fn brin_initialize_empty_new_buffer(idxrel: Relation, buffer: Buffer) {
    let page: Page;

    /*
     * BRIN_elog((DEBUG2,
     *            "brin_initialize_empty_new_buffer: initializing blank page %u",
     *            BufferGetBlockNumber(buffer)));
     * BRIN_DEBUG is #undef'd in brin_internal.h: ((void) 0)
     */

    START_CRIT_SECTION();
    page = BufferGetPage(buffer);
    brin_page_init(page, BRIN_PAGETYPE_REGULAR as uint16);
    MarkBufferDirty(buffer);

    /* XLOG stuff */
    if RelationNeedsWAL(idxrel) {
        log_newpage_buffer(buffer, true);
    }

    END_CRIT_SECTION();

    /*
     * We update the FSM for this page, but this is not WAL-logged.  This is
     * acceptable because VACUUM will scan the index and update the FSM with
     * pages whose FSM records were forgotten in a crash.
     */
    RecordPageWithFreeSpace(
        idxrel,
        BufferGetBlockNumber(buffer),
        br_page_get_freespace(page),
    );
}

/*
 * Return the amount of free space on a regular BRIN index page.
 *
 * If the page is not a regular page, or has been marked with the
 * BRIN_EVACUATE_PAGE flag, returns 0.
 */
unsafe fn br_page_get_freespace(page: Page) -> Size {
    if !BRIN_IS_REGULAR_PAGE(page)
        || (*BrinPageFlags(page) as c_int & BRIN_EVACUATE_PAGE as c_int) != 0
    {
        0
    } else {
        PageGetFreeSpace(page)
    }
}
