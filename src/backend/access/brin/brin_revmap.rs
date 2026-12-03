/*
 * brin_revmap.c
 *		Range map for BRIN indexes
 *
 * The range map (revmap) is a translation structure for BRIN indexes: for each
 * page range there is one summary tuple, and its location is tracked by the
 * revmap.  Whenever a new tuple is inserted into a table that violates the
 * previously recorded summary values, a new tuple is inserted into the index
 * and the revmap is updated to point to it.
 *
 * The revmap is stored in the first pages of the index, immediately following
 * the metapage.  When the revmap needs to be expanded, all tuples on the
 * regular BRIN page at that block (if any) are moved out of the way.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_revmap.rs
 *
 * Ported from brin_revmap.c.
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(brinRevmapInitialize(_, _));
pg_check_decl!(brinRevmapTerminate(_));
pg_check_decl!(brinRevmapExtend(_, _));
pg_check_decl!(brinLockRevmapPageForUpdate(_, _));
pg_check_decl!(brinSetHeapBlockItemptr(_, _, _, _));
pg_check_decl!(brinGetTupleForHeapBlock(_, _, _, _, _, _));
pg_check_decl!(brinRevmapDesummarizeRange(_, _));

/*
 * In revmap pages, each item stores an ItemPointerData.  These defines let one
 * find the logical revmap page number and index number of the revmap item for
 * the given heap block number.
 */
/*
 * #define HEAPBLK_TO_REVMAP_BLK(pagesPerRange, heapBlk) \
 *     ((heapBlk / pagesPerRange) / REVMAP_PAGE_MAXITEMS)
 *
 * BlockNumber / BlockNumber is a BlockNumber; divided by the size_t
 * REVMAP_PAGE_MAXITEMS the result is a size_t.  pagesPerRange is never 0
 * (the reloption's minimum is 1); a zero would trap here as in the C on
 * x86-64.
 */
#[inline(always)]
fn HEAPBLK_TO_REVMAP_BLK(pagesPerRange: BlockNumber, heapBlk: BlockNumber) -> usize {
    ((heapBlk / pagesPerRange) as usize) / REVMAP_PAGE_MAXITEMS
}

/*
 * #define HEAPBLK_TO_REVMAP_INDEX(pagesPerRange, heapBlk) \
 *     ((heapBlk / pagesPerRange) % REVMAP_PAGE_MAXITEMS)
 *
 * A size_t, as above.
 */
#[inline(always)]
fn HEAPBLK_TO_REVMAP_INDEX(pagesPerRange: BlockNumber, heapBlk: BlockNumber) -> usize {
    ((heapBlk / pagesPerRange) as usize) % REVMAP_PAGE_MAXITEMS
}

#[repr(C)]
struct BrinRevmap {
    rm_irel: Relation,
    rm_pagesPerRange: BlockNumber,
    rm_lastRevmapPage: BlockNumber, /* cached from the metapage */
    rm_metaBuf: Buffer,
    rm_currBuf: Buffer,
}

/* layout of the C struct (sizeof/offsetof compiled against the headers) */
const _: () = {
    assert!(size_of::<BrinRevmap>() == 24);
    assert!(offset_of!(BrinRevmap, rm_irel) == 0);
    assert!(offset_of!(BrinRevmap, rm_pagesPerRange) == 8);
    assert!(offset_of!(BrinRevmap, rm_lastRevmapPage) == 12);
    assert!(offset_of!(BrinRevmap, rm_metaBuf) == 16);
    assert!(offset_of!(BrinRevmap, rm_currBuf) == 20);
};

/* typedef appears in brin_revmap.h */

/*
 * Initialize an access object for a range map.  This must be freed by
 * brinRevmapTerminate when caller is done with it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinRevmapInitialize(
    idxrel: Relation,
    pagesPerRange: *mut BlockNumber,
) -> *mut pg_sys::BrinRevmap {
    let revmap: *mut BrinRevmap;
    let meta: Buffer;
    let metadata: *mut BrinMetaPageData;
    let page: Page;

    meta = ReadBuffer(idxrel, BRIN_METAPAGE_BLKNO as BlockNumber);
    LockBuffer(meta, BUFFER_LOCK_SHARE);
    page = BufferGetPage(meta);
    metadata = PageGetContents(page) as *mut BrinMetaPageData;

    revmap = palloc_object::<BrinRevmap>();
    (*revmap).rm_irel = idxrel;
    (*revmap).rm_pagesPerRange = (*metadata).pagesPerRange;
    (*revmap).rm_lastRevmapPage = (*metadata).lastRevmapPage;
    (*revmap).rm_metaBuf = meta;
    (*revmap).rm_currBuf = InvalidBuffer as Buffer;

    *pagesPerRange = (*metadata).pagesPerRange;

    LockBuffer(meta, BUFFER_LOCK_UNLOCK);

    revmap as *mut pg_sys::BrinRevmap
}

/*
 * Release resources associated with a revmap access object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinRevmapTerminate(revmap: *mut pg_sys::BrinRevmap) {
    let revmap = revmap as *mut BrinRevmap;

    ReleaseBuffer((*revmap).rm_metaBuf);
    if (*revmap).rm_currBuf != InvalidBuffer as Buffer {
        ReleaseBuffer((*revmap).rm_currBuf);
    }
    pfree(revmap as *mut c_void);
}

/*
 * Extend the revmap to cover the given heap block number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinRevmapExtend(revmap: *mut pg_sys::BrinRevmap, heapBlk: BlockNumber) {
    let revmap = revmap as *mut BrinRevmap;
    #[allow(unused_variables)]
    let mapBlk: BlockNumber; /* PG_USED_FOR_ASSERTS_ONLY */

    mapBlk = revmap_extend_and_get_blkno(revmap, heapBlk);

    /* Ensure the buffer we got is in the expected range */
    Assert!(
        mapBlk != InvalidBlockNumber
            && mapBlk != BRIN_METAPAGE_BLKNO as BlockNumber
            && mapBlk <= (*revmap).rm_lastRevmapPage
    );
}

/*
 * Prepare to insert an entry into the revmap; the revmap buffer in which the
 * entry is to reside is locked and returned.  Most callers should call
 * brinRevmapExtend beforehand, as this routine does not extend the revmap if
 * it's not long enough.
 *
 * The returned buffer is also recorded in the revmap struct; finishing that
 * releases the buffer, therefore the caller needn't do it explicitly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinLockRevmapPageForUpdate(
    revmap: *mut pg_sys::BrinRevmap,
    heapBlk: BlockNumber,
) -> Buffer {
    let revmap = revmap as *mut BrinRevmap;
    let rmBuf: Buffer;

    rmBuf = revmap_get_buffer(revmap, heapBlk);
    LockBuffer(rmBuf, BUFFER_LOCK_EXCLUSIVE);

    rmBuf
}

/*
 * In the given revmap buffer (locked appropriately by caller), which is used
 * in a BRIN index of pagesPerRange pages per range, set the element
 * corresponding to heap block number heapBlk to the given TID.
 *
 * Once the operation is complete, the caller must update the LSN on the
 * returned buffer.
 *
 * This is used both in regular operation and during WAL replay.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinSetHeapBlockItemptr(
    buf: Buffer,
    pagesPerRange: BlockNumber,
    heapBlk: BlockNumber,
    mut tid: ItemPointerData,
) {
    let contents: *mut RevmapContents;
    let mut iptr: *mut ItemPointerData;
    let page: Page;

    /* The correct page should already be pinned and locked */
    page = BufferGetPage(buf);
    contents = PageGetContents(page) as *mut RevmapContents;
    iptr = (&raw mut (*contents).rm_tids) as *mut ItemPointerData;
    iptr = iptr.wrapping_add(HEAPBLK_TO_REVMAP_INDEX(pagesPerRange, heapBlk));

    if ItemPointerIsValid(&raw mut tid) {
        ItemPointerSet(
            iptr,
            ItemPointerGetBlockNumber(&raw mut tid),
            ItemPointerGetOffsetNumber(&raw mut tid),
        );
    } else {
        ItemPointerSetInvalid(iptr);
    }
}

/*
 * Fetch the BrinTuple for a given heap block.
 *
 * The buffer containing the tuple is locked, and returned in *buf.  The
 * returned tuple points to the shared buffer and must not be freed; if caller
 * wants to use it after releasing the buffer lock, it must create its own
 * palloc'ed copy.  As an optimization, the caller can pass a pinned buffer
 * *buf on entry, which will avoid a pin-unpin cycle when the next tuple is on
 * the same page as a previous one.
 *
 * If no tuple is found for the given heap range, returns NULL. In that case,
 * *buf might still be updated (and pin must be released by caller), but it's
 * not locked.
 *
 * The output tuple offset within the buffer is returned in *off, and its size
 * is returned in *size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinGetTupleForHeapBlock(
    revmap: *mut pg_sys::BrinRevmap,
    mut heapBlk: BlockNumber,
    buf: *mut Buffer,
    off: *mut OffsetNumber,
    size: *mut Size,
    mode: c_int,
) -> *mut BrinTuple {
    pg_func!(brinGetTupleForHeapBlock);

    let revmap = revmap as *mut BrinRevmap;
    let idxRel: Relation = (*revmap).rm_irel;
    let mapBlk: BlockNumber;
    let mut contents: *mut RevmapContents;
    let mut iptr: *mut ItemPointerData;
    let mut blk: BlockNumber;
    let mut page: Page;
    let mut lp: ItemId;
    let mut tup: *mut BrinTuple;
    let mut previptr: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();

    /* normalize the heap block number to be the first page in the range */
    heapBlk = (heapBlk / (*revmap).rm_pagesPerRange).wrapping_mul((*revmap).rm_pagesPerRange);

    /*
     * Compute the revmap page number we need.  If Invalid is returned (i.e.,
     * the revmap page hasn't been created yet), the requested page range is
     * not summarized.
     */
    mapBlk = revmap_get_blkno(revmap, heapBlk);
    if mapBlk == InvalidBlockNumber {
        *off = InvalidOffsetNumber;
        return null_mut();
    }

    ItemPointerSetInvalid(previptr.as_mut_ptr());
    loop {
        CHECK_FOR_INTERRUPTS();

        if (*revmap).rm_currBuf == InvalidBuffer as Buffer
            || BufferGetBlockNumber((*revmap).rm_currBuf) != mapBlk
        {
            if (*revmap).rm_currBuf != InvalidBuffer as Buffer {
                ReleaseBuffer((*revmap).rm_currBuf);
            }

            Assert!(mapBlk != InvalidBlockNumber);
            (*revmap).rm_currBuf = ReadBuffer((*revmap).rm_irel, mapBlk);
        }

        LockBuffer((*revmap).rm_currBuf, BUFFER_LOCK_SHARE);

        contents = PageGetContents(BufferGetPage((*revmap).rm_currBuf)) as *mut RevmapContents;
        iptr = (&raw mut (*contents).rm_tids) as *mut ItemPointerData;
        iptr = iptr.wrapping_add(HEAPBLK_TO_REVMAP_INDEX((*revmap).rm_pagesPerRange, heapBlk));

        if !ItemPointerIsValid(iptr) {
            LockBuffer((*revmap).rm_currBuf, BUFFER_LOCK_UNLOCK);
            return null_mut();
        }

        /*
         * Check the TID we got in a previous iteration, if any, and save the
         * current TID we got from the revmap; if we loop, we can sanity-check
         * that the next one we get is different.  Otherwise we might be stuck
         * looping forever if the revmap is somehow badly broken.
         */
        if ItemPointerIsValid(previptr.as_ptr()) && ItemPointerEquals(previptr.as_ptr(), iptr) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDEX_CORRUPTED),
                errmsg_internal!("corrupted BRIN index: inconsistent range map")
            );
        }
        *previptr.as_mut_ptr() = *iptr;

        blk = ItemPointerGetBlockNumber(iptr);
        *off = ItemPointerGetOffsetNumber(iptr);

        LockBuffer((*revmap).rm_currBuf, BUFFER_LOCK_UNLOCK);

        /* Ok, got a pointer to where the BrinTuple should be. Fetch it. */
        if !BufferIsValid(*buf) || BufferGetBlockNumber(*buf) != blk {
            if BufferIsValid(*buf) {
                ReleaseBuffer(*buf);
            }
            *buf = ReadBuffer(idxRel, blk);
        }
        /* the int is converted to the enum's type */
        LockBuffer(*buf, mode as BufferLockMode);
        page = BufferGetPage(*buf);

        /* If we land on a revmap page, start over */
        if BRIN_IS_REGULAR_PAGE(page) {
            /*
             * If the offset number is greater than what's in the page, it's
             * possible that the range was desummarized concurrently. Just
             * return NULL to handle that case.
             */
            if *off > PageGetMaxOffsetNumber(page) {
                LockBuffer(*buf, BUFFER_LOCK_UNLOCK);
                return null_mut();
            }

            lp = PageGetItemId(page, *off);
            if ItemIdIsUsed(lp) {
                tup = PageGetItem(page, lp) as *mut BrinTuple;

                if (*tup).bt_blkno == heapBlk {
                    if !size.is_null() {
                        /* the unsigned bit-field, promoted to int, converted to Size */
                        *size = ItemIdGetLength(lp) as Size;
                    }
                    /* found it! */
                    return tup;
                }
            }
        }

        /*
         * No luck. Assume that the revmap was updated concurrently.
         */
        LockBuffer(*buf, BUFFER_LOCK_UNLOCK);
    }
    /* not reached, but keep compiler quiet */
}

/*
 * Delete an index tuple, marking a page range as unsummarized.
 *
 * Index must be locked in ShareUpdateExclusiveLock mode.
 *
 * Return false if caller should retry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinRevmapDesummarizeRange(
    idxrel: Relation,
    heapBlk: BlockNumber,
) -> bool {
    pg_func!(brinRevmapDesummarizeRange);

    let revmap: *mut BrinRevmap;
    let mut pagesPerRange: BlockNumber = 0;
    let contents: *mut RevmapContents;
    let mut iptr: *mut ItemPointerData;
    let mut invalidIptr: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();
    let revmapBlk: BlockNumber;
    let revmapBuf: Buffer;
    let regBuf: Buffer;
    let revmapPg: Page;
    let regPg: Page;
    let revmapOffset: OffsetNumber;
    let regOffset: OffsetNumber;
    let lp: ItemId;

    revmap = brinRevmapInitialize(idxrel, &raw mut pagesPerRange) as *mut BrinRevmap;

    revmapBlk = revmap_get_blkno(revmap, heapBlk);
    if !BlockNumberIsValid(revmapBlk) {
        /* revmap page doesn't exist: range not summarized, we're done */
        brinRevmapTerminate(revmap as *mut pg_sys::BrinRevmap);
        return true;
    }

    /* Lock the revmap page, obtain the index tuple pointer from it */
    revmapBuf = brinLockRevmapPageForUpdate(revmap as *mut pg_sys::BrinRevmap, heapBlk);
    revmapPg = BufferGetPage(revmapBuf);
    /* the size_t is truncated to OffsetNumber */
    revmapOffset = HEAPBLK_TO_REVMAP_INDEX((*revmap).rm_pagesPerRange, heapBlk) as OffsetNumber;

    contents = PageGetContents(revmapPg) as *mut RevmapContents;
    iptr = (&raw mut (*contents).rm_tids) as *mut ItemPointerData;
    iptr = iptr.wrapping_add(revmapOffset as usize);

    if !ItemPointerIsValid(iptr) {
        /* no index tuple: range not summarized, we're done */
        LockBuffer(revmapBuf, BUFFER_LOCK_UNLOCK);
        brinRevmapTerminate(revmap as *mut pg_sys::BrinRevmap);
        return true;
    }

    regBuf = ReadBuffer(idxrel, ItemPointerGetBlockNumber(iptr));
    LockBuffer(regBuf, BUFFER_LOCK_EXCLUSIVE);
    regPg = BufferGetPage(regBuf);

    /* if this is no longer a regular page, tell caller to start over */
    if !BRIN_IS_REGULAR_PAGE(regPg) {
        LockBuffer(revmapBuf, BUFFER_LOCK_UNLOCK);
        LockBuffer(regBuf, BUFFER_LOCK_UNLOCK);
        brinRevmapTerminate(revmap as *mut pg_sys::BrinRevmap);
        return false;
    }

    regOffset = ItemPointerGetOffsetNumber(iptr);
    if regOffset > PageGetMaxOffsetNumber(regPg) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!("corrupted BRIN index: inconsistent range map")
        );
    }

    lp = PageGetItemId(regPg, regOffset);
    if !ItemIdIsUsed(lp) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!("corrupted BRIN index: inconsistent range map")
        );
    }

    /*
     * Placeholder tuples only appear during unfinished summarization, and we
     * hold ShareUpdateExclusiveLock, so this function cannot run concurrently
     * with that.  So any placeholder tuples that exist are leftovers from a
     * crashed or aborted summarization; remove them silently.
     */

    START_CRIT_SECTION();

    ItemPointerSetInvalid(invalidIptr.as_mut_ptr());
    brinSetHeapBlockItemptr(
        revmapBuf,
        (*revmap).rm_pagesPerRange,
        heapBlk,
        invalidIptr.assume_init(),
    );
    PageIndexTupleDeleteNoCompact(regPg, regOffset);
    /* XXX record free space in FSM? */

    MarkBufferDirty(regBuf);
    MarkBufferDirty(revmapBuf);

    if RelationNeedsWAL(idxrel) {
        /* uninitialized in the C */
        let mut xlrec: xl_brin_desummarize = core::mem::zeroed();
        let recptr: XLogRecPtr;

        xlrec.pagesPerRange = (*revmap).rm_pagesPerRange;
        xlrec.heapBlk = heapBlk;
        xlrec.regOffset = regOffset;

        XLogBeginInsert();
        /* the size_t is converted to uint32 */
        XLogRegisterData(
            (&raw const xlrec) as *const c_void,
            SizeOfBrinDesummarize as uint32,
        );
        XLogRegisterBuffer(0, revmapBuf, 0);
        XLogRegisterBuffer(1, regBuf, REGBUF_STANDARD as uint8);
        recptr = XLogInsert(RM_BRIN_ID as RmgrId, XLOG_BRIN_DESUMMARIZE as uint8);
        PageSetLSN(revmapPg, recptr);
        PageSetLSN(regPg, recptr);
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(regBuf);
    LockBuffer(revmapBuf, BUFFER_LOCK_UNLOCK);
    brinRevmapTerminate(revmap as *mut pg_sys::BrinRevmap);

    true
}

/*
 * Given a heap block number, find the corresponding physical revmap block
 * number and return it.  If the revmap page hasn't been allocated yet, return
 * InvalidBlockNumber.
 */
unsafe fn revmap_get_blkno(revmap: *mut BrinRevmap, heapBlk: BlockNumber) -> BlockNumber {
    let targetblk: BlockNumber;

    /* obtain revmap block number, skip 1 for metapage block */
    /* size_t + int is computed in size_t, truncated to BlockNumber */
    targetblk =
        HEAPBLK_TO_REVMAP_BLK((*revmap).rm_pagesPerRange, heapBlk).wrapping_add(1) as BlockNumber;

    /* Normal case: the revmap page is already allocated */
    if targetblk <= (*revmap).rm_lastRevmapPage {
        return targetblk;
    }

    InvalidBlockNumber
}

/*
 * Obtain and return a buffer containing the revmap page for the given heap
 * page.  The revmap must have been previously extended to cover that page.
 * The returned buffer is also recorded in the revmap struct; finishing that
 * releases the buffer, therefore the caller needn't do it explicitly.
 */
unsafe fn revmap_get_buffer(revmap: *mut BrinRevmap, heapBlk: BlockNumber) -> Buffer {
    pg_func!(revmap_get_buffer);

    let mapBlk: BlockNumber;

    /* Translate the heap block number to physical index location. */
    mapBlk = revmap_get_blkno(revmap, heapBlk);

    if mapBlk == InvalidBlockNumber {
        elog!(
            ERROR,
            "revmap does not cover heap block %u",
            heapBlk as c_uint
        );
    }

    /* Ensure the buffer we got is in the expected range */
    Assert!(mapBlk != BRIN_METAPAGE_BLKNO as BlockNumber && mapBlk <= (*revmap).rm_lastRevmapPage);

    /*
     * Obtain the buffer from which we need to read.  If we already have the
     * correct buffer in our access struct, use that; otherwise, release that,
     * (if valid) and read the one we need.
     */
    if (*revmap).rm_currBuf == InvalidBuffer as Buffer
        || mapBlk != BufferGetBlockNumber((*revmap).rm_currBuf)
    {
        if (*revmap).rm_currBuf != InvalidBuffer as Buffer {
            ReleaseBuffer((*revmap).rm_currBuf);
        }

        (*revmap).rm_currBuf = ReadBuffer((*revmap).rm_irel, mapBlk);
    }

    (*revmap).rm_currBuf
}

/*
 * Given a heap block number, find the corresponding physical revmap block
 * number and return it. If the revmap page hasn't been allocated yet, extend
 * the revmap until it is.
 */
/* revmap_physical_extend() updates rm_lastRevmapPage through the pointer */
#[allow(clippy::while_immutable_condition)]
unsafe fn revmap_extend_and_get_blkno(
    revmap: *mut BrinRevmap,
    heapBlk: BlockNumber,
) -> BlockNumber {
    let targetblk: BlockNumber;

    /* obtain revmap block number, skip 1 for metapage block */
    targetblk =
        HEAPBLK_TO_REVMAP_BLK((*revmap).rm_pagesPerRange, heapBlk).wrapping_add(1) as BlockNumber;

    /* Extend the revmap, if necessary */
    while targetblk > (*revmap).rm_lastRevmapPage {
        CHECK_FOR_INTERRUPTS();
        revmap_physical_extend(revmap);
    }

    targetblk
}

/*
 * Try to extend the revmap by one page.  This might not happen for a number of
 * reasons; caller is expected to retry until the expected outcome is obtained.
 */
unsafe fn revmap_physical_extend(revmap: *mut BrinRevmap) {
    pg_func!(revmap_physical_extend);

    let buf: Buffer;
    let page: Page;
    let metapage: Page;
    let metadata: *mut BrinMetaPageData;
    let mapBlk: BlockNumber;
    let nblocks: BlockNumber;
    let irel: Relation = (*revmap).rm_irel;

    /*
     * Lock the metapage. This locks out concurrent extensions of the revmap,
     * but note that we still need to grab the relation extension lock because
     * another backend can extend the index with regular BRIN pages.
     */
    LockBuffer((*revmap).rm_metaBuf, BUFFER_LOCK_EXCLUSIVE);
    metapage = BufferGetPage((*revmap).rm_metaBuf);
    metadata = PageGetContents(metapage) as *mut BrinMetaPageData;

    /*
     * Check that our cached lastRevmapPage value was up-to-date; if it
     * wasn't, update the cached copy and have caller start over.
     */
    if (*metadata).lastRevmapPage != (*revmap).rm_lastRevmapPage {
        (*revmap).rm_lastRevmapPage = (*metadata).lastRevmapPage;
        LockBuffer((*revmap).rm_metaBuf, BUFFER_LOCK_UNLOCK);
        return;
    }
    mapBlk = (*metadata).lastRevmapPage.wrapping_add(1);

    nblocks = RelationGetNumberOfBlocks(irel);
    if mapBlk < nblocks {
        buf = ReadBuffer(irel, mapBlk);
        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
        page = BufferGetPage(buf);
    } else {
        buf = ExtendBufferedRel(
            BMR_REL(irel),
            MAIN_FORKNUM,
            null_mut(),
            EB_LOCK_FIRST as uint32,
        );
        if BufferGetBlockNumber(buf) != mapBlk {
            /*
             * Very rare corner case: somebody extended the relation
             * concurrently after we read its length.  If this happens, give
             * up and have caller start over.  We will have to evacuate that
             * page from under whoever is using it.
             */
            LockBuffer((*revmap).rm_metaBuf, BUFFER_LOCK_UNLOCK);
            UnlockReleaseBuffer(buf);
            return;
        }
        page = BufferGetPage(buf);
    }

    /* Check that it's a regular block (or an empty page) */
    if !PageIsNew(page) && !BRIN_IS_REGULAR_PAGE(page) {
        /* the uint16 is promoted to int for %04X */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!(
                "unexpected page type 0x%04X in BRIN index \"%s\" block %u",
                *BrinPageType(page) as c_int as c_uint,
                RelationGetRelationName(irel),
                BufferGetBlockNumber(buf) as c_uint
            )
        );
    }

    /* If the page is in use, evacuate it and restart */
    if brin_start_evacuating_page(irel, buf) {
        LockBuffer((*revmap).rm_metaBuf, BUFFER_LOCK_UNLOCK);
        brin_evacuate_page(
            irel,
            (*revmap).rm_pagesPerRange,
            revmap as *mut pg_sys::BrinRevmap,
            buf,
        );

        /* have caller start over */
        return;
    }

    /*
     * Ok, we have now locked the metapage and the target block. Re-initialize
     * the target block as a revmap page, and update the metapage.
     */
    START_CRIT_SECTION();

    /* the rm_tids array is initialized to all invalid by PageInit */
    brin_page_init(page, BRIN_PAGETYPE_REVMAP as uint16);
    MarkBufferDirty(buf);

    (*metadata).lastRevmapPage = mapBlk;

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.  (We must do this here because pre-v11 versions of PG did not
     * set the metapage's pd_lower correctly, so a pg_upgraded index might
     * contain the wrong value.)
     */
    /* the ptrdiff_t is converted to LocationIndex */
    (*(metapage as PageHeader)).pd_lower = ((metadata as *mut c_char)
        .wrapping_add(size_of::<BrinMetaPageData>())
        .offset_from(metapage as *mut c_char))
        as LocationIndex;

    MarkBufferDirty((*revmap).rm_metaBuf);

    if RelationNeedsWAL((*revmap).rm_irel) {
        /* uninitialized in the C */
        let mut xlrec: xl_brin_revmap_extend = core::mem::zeroed();
        let recptr: XLogRecPtr;

        xlrec.targetBlk = mapBlk;

        XLogBeginInsert();
        XLogRegisterData(
            (&raw const xlrec) as *const c_void,
            SizeOfBrinRevmapExtend as uint32,
        );
        XLogRegisterBuffer(0, (*revmap).rm_metaBuf, REGBUF_STANDARD as uint8);

        XLogRegisterBuffer(1, buf, REGBUF_WILL_INIT as uint8);

        recptr = XLogInsert(RM_BRIN_ID as RmgrId, XLOG_BRIN_REVMAP_EXTEND as uint8);
        PageSetLSN(metapage, recptr);
        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();

    LockBuffer((*revmap).rm_metaBuf, BUFFER_LOCK_UNLOCK);

    UnlockReleaseBuffer(buf);
}
