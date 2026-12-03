/*-------------------------------------------------------------------------
 *
 * ginentrypage.rs
 *	  routines for handling GIN entry tree pages.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginentrypage.rs
 *
 * Ported from ginentrypage.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(GinFormTuple(_, _, _, _, _, _, _, _));
pg_check_decl!(ginReadTuple(_, _, _, _));
pg_check_decl!(ginEntryFillRoot(_, _, _, _, _, _));
pg_check_decl!(ginPrepareEntryScan(_, _, _, _, _));

/*
 * Form a tuple for entry tree.
 *
 * If the tuple would be too big to be stored, function throws a suitable
 * error if errorTooBig is true, or returns NULL if errorTooBig is false.
 *
 * See src/backend/access/gin/README for a description of the index tuple
 * format that is being built here.  We build on the assumption that we
 * are making a leaf-level key entry containing a posting list of nipd items.
 * If the caller is actually trying to make a posting-tree entry, non-leaf
 * entry, or pending-list entry, it should pass dataSize = 0 and then overwrite
 * the t_tid fields as necessary.  In any case, 'data' can be NULL to skip
 * filling in the posting list; the caller is responsible for filling it
 * afterwards if data = NULL and nipd > 0.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn GinFormTuple(
    ginstate: *mut GinState,
    attnum: OffsetNumber,
    key: Datum,
    category: GinNullCategory,
    data: Pointer,
    dataSize: Size,
    nipd: c_int,
    errorTooBig: bool,
) -> IndexTuple {
    pg_func!(GinFormTuple);
    /* uninitialized in the C; index_form_tuple reads only natts of them */
    let mut datums: [Datum; 2] = [0; 2];
    let mut isnull: [bool; 2] = [false; 2];
    let mut itup: IndexTuple;
    let mut newsize: uint32;

    /* Build the basic tuple: optional column number, plus key datum */
    if (*ginstate).oneCol {
        datums[0] = key;
        isnull[0] = category as c_int != GIN_CAT_NORM_KEY;
    } else {
        datums[0] = UInt16GetDatum(attnum);
        isnull[0] = false;
        datums[1] = key;
        isnull[1] = category as c_int != GIN_CAT_NORM_KEY;
    }

    itup = index_form_tuple(
        *(&raw const (*ginstate).tupdesc)
            .cast::<TupleDesc>()
            .offset((attnum as c_int - 1) as isize),
        (&raw const datums).cast::<Datum>(),
        (&raw const isnull).cast::<bool>(),
    );

    /*
     * Determine and store offset to the posting list, making sure there is
     * room for the category byte if needed.
     *
     * Note: because index_form_tuple MAXALIGNs the tuple size, there may well
     * be some wasted pad space.  Is it worth recomputing the data length to
     * prevent that?  That would also allow us to Assert that the real data
     * doesn't overlap the GinNullCategory byte, which this code currently
     * takes on faith.
     */
    newsize = IndexTupleSize(itup) as uint32;

    if IndexTupleHasNulls(itup) {
        let minsize: uint32;

        Assert!(category as c_int != GIN_CAT_NORM_KEY);
        minsize =
            GinCategoryOffset(itup, ginstate).wrapping_add(size_of::<GinNullCategory>()) as uint32;
        newsize = Max(newsize, minsize);
    }

    newsize = SHORTALIGN(newsize as usize) as uint32;

    GinSetPostingOffset(itup, newsize);
    GinSetNPosting(itup, nipd as OffsetNumber);

    /*
     * Add space needed for posting list, if any.  Then check that the tuple
     * won't be too big to store.
     */
    newsize = (newsize as Size).wrapping_add(dataSize) as uint32;

    newsize = MAXALIGN(newsize as usize) as uint32;

    if newsize as usize > GinMaxItemSize {
        if errorTooBig {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "index row size %zu exceeds maximum %zu for index \"%s\"",
                    newsize as Size,
                    GinMaxItemSize as Size,
                    RelationGetRelationName((*ginstate).index)
                )
            );
        }
        pfree(itup as *mut c_void);
        return core::ptr::null_mut();
    }

    /*
     * Resize tuple if needed
     */
    if newsize as usize != IndexTupleSize(itup) {
        itup = repalloc(itup as *mut c_void, newsize as Size) as IndexTuple;

        /*
         * PostgreSQL 9.3 and earlier did not clear this new space, so we
         * might find uninitialized padding when reading tuples from disk.
         */
        memset(
            (itup as *mut c_char).add(IndexTupleSize(itup)) as *mut c_void,
            0,
            (newsize as usize).wrapping_sub(IndexTupleSize(itup)),
        );
        /* set new size in tuple header */
        (*itup).t_info = ((*itup).t_info as c_int & !INDEX_SIZE_MASK) as c_ushort;
        (*itup).t_info = ((*itup).t_info as uint32 | newsize) as c_ushort;
    }

    /*
     * Copy in the posting list, if provided
     */
    if !data.is_null() {
        let ptr: *mut c_char = GinGetPosting(itup) as *mut c_char;

        memcpy(ptr as *mut c_void, data as *const c_void, dataSize);
    }

    /*
     * Insert category byte, if needed
     */
    if category as c_int != GIN_CAT_NORM_KEY {
        Assert!(IndexTupleHasNulls(itup));
        GinSetNullCategory(itup, ginstate, category);
    }
    itup
}

/*
 * Read item pointers from leaf entry tuple.
 *
 * Returns a palloc'd array of ItemPointers. The number of items is returned
 * in *nitems.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginReadTuple(
    _ginstate: *mut GinState,
    _attnum: OffsetNumber,
    itup: IndexTuple,
    nitems: *mut c_int,
) -> ItemPointer {
    pg_func!(ginReadTuple);
    let ptr: Pointer = GinGetPosting(itup);
    let nipd: c_int = GinGetNPosting(itup) as c_int;
    let ipd: ItemPointer;
    let mut ndecoded: c_int = 0;

    if GinItupIsCompressed(itup) {
        if nipd > 0 {
            ipd = ginPostingListDecode(ptr as *mut GinPostingList, &raw mut ndecoded);
            if nipd != ndecoded {
                elog!(
                    ERROR,
                    "number of items mismatch in GIN entry tuple, %d in tuple header, %d decoded",
                    nipd,
                    ndecoded
                );
            }
        } else {
            ipd = palloc(0) as ItemPointer;
        }
    } else {
        ipd = palloc_array::<ItemPointerData>(nipd as Size);
        memcpy(
            ipd as *mut c_void,
            ptr as *const c_void,
            size_of::<ItemPointerData>().wrapping_mul(nipd as Size),
        );
    }
    *nitems = nipd;
    ipd
}

/*
 * Form a non-leaf entry tuple by copying the key data from the given tuple,
 * which can be either a leaf or non-leaf entry tuple.
 *
 * Any posting list in the source tuple is not copied.  The specified child
 * block number is inserted into t_tid.
 */
unsafe fn GinFormInteriorTuple(itup: IndexTuple, page: Page, childblk: BlockNumber) -> IndexTuple {
    let nitup: IndexTuple;

    if GinPageIsLeaf(page) && !GinIsPostingTree(itup) {
        /* Tuple contains a posting list, just copy stuff before that */
        let mut origsize: uint32 = GinGetPostingOffset(itup);

        origsize = MAXALIGN(origsize as usize) as uint32;
        nitup = palloc(origsize as Size) as IndexTuple;
        memcpy(
            nitup as *mut c_void,
            itup as *const c_void,
            origsize as Size,
        );
        /* ... be sure to fix the size header field ... */
        (*nitup).t_info = ((*nitup).t_info as c_int & !INDEX_SIZE_MASK) as c_ushort;
        (*nitup).t_info = ((*nitup).t_info as uint32 | origsize) as c_ushort;
    } else {
        /* Copy the tuple as-is */
        nitup = palloc(IndexTupleSize(itup)) as IndexTuple;
        memcpy(
            nitup as *mut c_void,
            itup as *const c_void,
            IndexTupleSize(itup),
        );
    }

    /* Now insert the correct downlink */
    GinSetDownlink(nitup, childblk);

    nitup
}

/*
 * Entry tree is a "static", ie tuple never deletes from it,
 * so we don't use right bound, we use rightmost key instead.
 */
unsafe fn getRightMostTuple(page: Page) -> IndexTuple {
    let maxoff: OffsetNumber = PageGetMaxOffsetNumber(page);

    PageGetItem(page, PageGetItemId(page, maxoff)) as IndexTuple
}

#[allow(clippy::needless_bool)] /* the C's if/return true/return false */
unsafe extern "C" fn entryIsMoveRight(btree: GinBtree, page: Page) -> bool {
    let itup: IndexTuple;
    let attnum: OffsetNumber;
    let key: Datum;
    let mut category: GinNullCategory = 0;

    if GinPageRightMost(page) {
        return false;
    }

    itup = getRightMostTuple(page);
    attnum = gintuple_get_attrnum((*btree).ginstate, itup);
    key = gintuple_get_key((*btree).ginstate, itup, &raw mut category);

    if ginCompareAttEntries(
        (*btree).ginstate,
        (*btree).entryAttnum,
        (*btree).entryKey,
        (*btree).entryCategory,
        attnum,
        key,
        category,
    ) > 0
    {
        return true;
    }

    false
}

/*
 * Find correct tuple in non-leaf page. It supposed that
 * page correctly chosen and searching value SHOULD be on page
 */
unsafe extern "C" fn entryLocateEntry(btree: GinBtree, stack: *mut GinBtreeStack) -> BlockNumber {
    let mut low: OffsetNumber;
    let mut high: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut itup: IndexTuple = core::ptr::null_mut();
    let mut result: c_int;
    let page: Page = BufferGetPage((*stack).buffer);

    Assert!(!GinPageIsLeaf(page));
    Assert!(!GinPageIsData(page));

    if (*btree).fullScan {
        (*stack).off = FirstOffsetNumber;
        (*stack).predictNumber = (*stack)
            .predictNumber
            .wrapping_mul(PageGetMaxOffsetNumber(page) as c_int as uint32);
        return (*btree).getLeftMostChild.unwrap_unchecked()(btree, page);
    }

    low = FirstOffsetNumber;
    /* maxoff = high = PageGetMaxOffsetNumber(page); */
    high = PageGetMaxOffsetNumber(page);
    maxoff = high;
    Assert!(high >= low);

    /* high++ (at most MaxOffsetNumber + 1) */
    high += 1;

    while high > low {
        /* low <= high <= MaxOffsetNumber + 1: no overflow in int */
        let mid: OffsetNumber =
            (low as c_int + ((high as c_int - low as c_int) / 2)) as OffsetNumber;

        if mid == maxoff && GinPageRightMost(page) {
            /* Right infinity */
            result = -1;
        } else {
            let attnum: OffsetNumber;
            let key: Datum;
            let mut category: GinNullCategory = 0;

            itup = PageGetItem(page, PageGetItemId(page, mid)) as IndexTuple;
            attnum = gintuple_get_attrnum((*btree).ginstate, itup);
            key = gintuple_get_key((*btree).ginstate, itup, &raw mut category);
            result = ginCompareAttEntries(
                (*btree).ginstate,
                (*btree).entryAttnum,
                (*btree).entryKey,
                (*btree).entryCategory,
                attnum,
                key,
                category,
            );
        }

        if result == 0 {
            (*stack).off = mid;
            Assert!(GinGetDownlink(itup) != GIN_ROOT_BLKNO as BlockNumber);
            return GinGetDownlink(itup);
        } else if result > 0 {
            low = (mid as c_int + 1) as OffsetNumber;
        } else {
            high = mid;
        }
    }

    Assert!(high >= FirstOffsetNumber && high <= maxoff);

    (*stack).off = high;
    itup = PageGetItem(page, PageGetItemId(page, high)) as IndexTuple;
    Assert!(GinGetDownlink(itup) != GIN_ROOT_BLKNO as BlockNumber);
    GinGetDownlink(itup)
}

/*
 * Searches correct position for value on leaf page.
 * Page should be correctly chosen.
 * Returns true if value found on page.
 */
unsafe extern "C" fn entryLocateLeafEntry(btree: GinBtree, stack: *mut GinBtreeStack) -> bool {
    let page: Page = BufferGetPage((*stack).buffer);
    let mut low: OffsetNumber;
    let mut high: OffsetNumber;

    Assert!(GinPageIsLeaf(page));
    Assert!(!GinPageIsData(page));

    if (*btree).fullScan {
        (*stack).off = FirstOffsetNumber;
        return true;
    }

    low = FirstOffsetNumber;
    high = PageGetMaxOffsetNumber(page);

    if high < low {
        (*stack).off = FirstOffsetNumber;
        return false;
    }

    /* high++ (at most MaxOffsetNumber + 1) */
    high += 1;

    while high > low {
        /* low <= high <= MaxOffsetNumber + 1: no overflow in int */
        let mid: OffsetNumber =
            (low as c_int + ((high as c_int - low as c_int) / 2)) as OffsetNumber;
        let itup: IndexTuple;
        let attnum: OffsetNumber;
        let key: Datum;
        let mut category: GinNullCategory = 0;
        let result: c_int;

        itup = PageGetItem(page, PageGetItemId(page, mid)) as IndexTuple;
        attnum = gintuple_get_attrnum((*btree).ginstate, itup);
        key = gintuple_get_key((*btree).ginstate, itup, &raw mut category);
        result = ginCompareAttEntries(
            (*btree).ginstate,
            (*btree).entryAttnum,
            (*btree).entryKey,
            (*btree).entryCategory,
            attnum,
            key,
            category,
        );
        if result == 0 {
            (*stack).off = mid;
            return true;
        } else if result > 0 {
            low = (mid as c_int + 1) as OffsetNumber;
        } else {
            high = mid;
        }
    }

    (*stack).off = high;
    false
}

unsafe extern "C" fn entryFindChildPtr(
    _btree: GinBtree,
    page: Page,
    blkno: BlockNumber,
    storedOff: OffsetNumber,
) -> OffsetNumber {
    let mut i: OffsetNumber;
    let mut maxoff: OffsetNumber = PageGetMaxOffsetNumber(page);
    let mut itup: IndexTuple;

    Assert!(!GinPageIsLeaf(page));
    Assert!(!GinPageIsData(page));

    /* if page isn't changed, we returns storedOff */
    if storedOff >= FirstOffsetNumber && storedOff <= maxoff {
        itup = PageGetItem(page, PageGetItemId(page, storedOff)) as IndexTuple;
        if GinGetDownlink(itup) == blkno {
            return storedOff;
        }

        /*
         * we hope, that needed pointer goes to right. It's true if there
         * wasn't a deletion
         */
        i = (storedOff as c_int + 1) as OffsetNumber;
        while i <= maxoff {
            itup = PageGetItem(page, PageGetItemId(page, i)) as IndexTuple;
            if GinGetDownlink(itup) == blkno {
                return i;
            }
            i += 1;
        }
        /* storedOff >= FirstOffsetNumber here */
        maxoff = (storedOff as c_int - 1) as OffsetNumber;
    }

    /* last chance */
    i = FirstOffsetNumber;
    while i <= maxoff {
        itup = PageGetItem(page, PageGetItemId(page, i)) as IndexTuple;
        if GinGetDownlink(itup) == blkno {
            return i;
        }
        i += 1;
    }

    InvalidOffsetNumber
}

unsafe extern "C" fn entryGetLeftMostPage(_btree: GinBtree, page: Page) -> BlockNumber {
    let itup: IndexTuple;

    Assert!(!GinPageIsLeaf(page));
    Assert!(!GinPageIsData(page));
    Assert!(PageGetMaxOffsetNumber(page) >= FirstOffsetNumber);

    itup = PageGetItem(page, PageGetItemId(page, FirstOffsetNumber)) as IndexTuple;
    GinGetDownlink(itup)
}

#[allow(clippy::needless_bool)] /* the C's if/return true/return false */
unsafe fn entryIsEnoughSpace(
    _btree: GinBtree,
    buf: Buffer,
    off: OffsetNumber,
    insertData: *mut GinBtreeEntryInsertData,
) -> bool {
    let mut releasedsz: Size = 0;
    let addedsz: Size;
    let page: Page = BufferGetPage(buf);

    Assert!(!(*insertData).entry.is_null());
    Assert!(!GinPageIsData(page));

    if (*insertData).isDelete {
        let itup: IndexTuple = PageGetItem(page, PageGetItemId(page, off)) as IndexTuple;

        releasedsz = MAXALIGN(IndexTupleSize(itup)).wrapping_add(size_of::<ItemIdData>());
    }

    addedsz = MAXALIGN(IndexTupleSize((*insertData).entry)).wrapping_add(size_of::<ItemIdData>());

    if PageGetFreeSpace(page).wrapping_add(releasedsz) >= addedsz {
        return true;
    }

    false
}

/*
 * Delete tuple on leaf page if tuples existed and we
 * should update it, update old child blkno to new right page
 * if child split occurred
 */
unsafe fn entryPreparePage(
    _btree: GinBtree,
    page: Page,
    off: OffsetNumber,
    insertData: *mut GinBtreeEntryInsertData,
    updateblkno: BlockNumber,
) {
    Assert!(!(*insertData).entry.is_null());
    Assert!(!GinPageIsData(page));

    if (*insertData).isDelete {
        Assert!(GinPageIsLeaf(page));
        PageIndexTupleDelete(page, off);
    }

    if !GinPageIsLeaf(page) && updateblkno != InvalidBlockNumber {
        let itup: IndexTuple = PageGetItem(page, PageGetItemId(page, off)) as IndexTuple;

        GinSetDownlink(itup, updateblkno);
    }
}

/*
 * Prepare to insert data on an entry page.
 *
 * If it will fit, return GPTP_INSERT after doing whatever setup is needed
 * before we enter the insertion critical section.  *ptp_workspace can be
 * set to pass information along to the execPlaceToPage function.
 *
 * If it won't fit, perform a page split and return two temporary page
 * images into *newlpage and *newrpage, with result GPTP_SPLIT.
 *
 * In neither case should the given page buffer be modified here.
 *
 * Note: on insertion to an internal node, in addition to inserting the given
 * item, the downlink of the existing item at stack->off will be updated to
 * point to updateblkno.
 */
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn entryBeginPlaceToPage(
    btree: GinBtree,
    buf: Buffer,
    stack: *mut GinBtreeStack,
    insertPayload: *mut c_void,
    updateblkno: BlockNumber,
    _ptp_workspace: *mut *mut c_void,
    newlpage: *mut Page,
    newrpage: *mut Page,
) -> GinPlaceToPageRC {
    let insertData: *mut GinBtreeEntryInsertData = insertPayload as *mut GinBtreeEntryInsertData;
    let off: OffsetNumber = (*stack).off;

    /* If it doesn't fit, deal with split case */
    if !entryIsEnoughSpace(btree, buf, off, insertData) {
        entrySplitPage(
            btree,
            buf,
            stack,
            insertData,
            updateblkno,
            newlpage,
            newrpage,
        );
        return GPTP_SPLIT;
    }

    /* Else, we're ready to proceed with insertion */
    GPTP_INSERT
}

/*
 * Perform data insertion after beginPlaceToPage has decided it will fit.
 *
 * This is invoked within a critical section, and XLOG record creation (if
 * needed) is already started.  The target buffer is registered in slot 0.
 */
unsafe extern "C" fn entryExecPlaceToPage(
    btree: GinBtree,
    buf: Buffer,
    stack: *mut GinBtreeStack,
    insertPayload: *mut c_void,
    updateblkno: BlockNumber,
    _ptp_workspace: *mut c_void,
) {
    pg_func!(entryExecPlaceToPage);
    let insertData: *mut GinBtreeEntryInsertData = insertPayload as *mut GinBtreeEntryInsertData;
    let page: Page = BufferGetPage(buf);
    let off: OffsetNumber = (*stack).off;
    let placed: OffsetNumber;

    entryPreparePage(btree, page, off, insertData, updateblkno);

    placed = PageAddItem(
        page,
        (*insertData).entry,
        IndexTupleSize((*insertData).entry),
        off,
        false,
        false,
    );
    if placed != off {
        elog!(
            ERROR,
            "failed to add item to index page in \"%s\"",
            RelationGetRelationName((*btree).index)
        );
    }

    MarkBufferDirty(buf);

    if RelationNeedsWAL((*btree).index) && !(*btree).isBuild {
        /*
         * This must be static, because it has to survive until XLogInsert,
         * and we can't palloc here.  Ugly, but the XLogInsert infrastructure
         * isn't reentrant anyway.
         */
        static mut data: ginxlogInsertEntry = unsafe { core::mem::zeroed() };

        data.isDelete = (*insertData).isDelete;
        data.offset = off;

        XLogRegisterBuffer(0, buf, REGBUF_STANDARD as uint8);
        XLogRegisterBufData(
            0,
            (&raw const data) as *const c_void,
            offset_of!(ginxlogInsertEntry, tuple) as uint32,
        );
        XLogRegisterBufData(
            0,
            (*insertData).entry as *const c_void,
            IndexTupleSize((*insertData).entry) as uint32,
        );
    }
}

/*
 * Split entry page and insert new data.
 *
 * Returns new temp pages to *newlpage and *newrpage.
 * The original buffer is left untouched.
 */
#[allow(unused_assignments)] /* the C's last `ptr += size;` is a dead store, kept */
unsafe fn entrySplitPage(
    btree: GinBtree,
    origbuf: Buffer,
    stack: *mut GinBtreeStack,
    insertData: *mut GinBtreeEntryInsertData,
    updateblkno: BlockNumber,
    newlpage: *mut Page,
    newrpage: *mut Page,
) {
    pg_func!(entrySplitPage);
    let off: OffsetNumber = (*stack).off;
    let mut i: OffsetNumber;
    let mut maxoff: OffsetNumber;
    let mut separator: OffsetNumber = InvalidOffsetNumber;
    let mut totalsize: Size = 0;
    let mut lsize: Size;
    let mut size: Size;
    let mut ptr: *mut c_char;
    let mut itup: IndexTuple;
    let mut page: Page;
    let lpage: Page = PageGetTempPageCopy(BufferGetPage(origbuf));
    let rpage: Page = PageGetTempPageCopy(BufferGetPage(origbuf));
    let pageSize: Size = PageGetPageSize(lpage);
    /* could need 2 pages' worth of tuples */
    let mut tupstore: MaybeUninit<[PGAlignedBlock; 2]> = MaybeUninit::uninit();

    entryPreparePage(btree, lpage, off, insertData, updateblkno);

    /*
     * First, append all the existing tuples and the new tuple we're inserting
     * one after another in a temporary workspace.
     */
    maxoff = PageGetMaxOffsetNumber(lpage);
    ptr = tupstore.as_mut_ptr().cast::<c_char>(); /* tupstore[0].data */
    i = FirstOffsetNumber;
    while i <= maxoff {
        if i == off {
            size = MAXALIGN(IndexTupleSize((*insertData).entry));
            memcpy(
                ptr as *mut c_void,
                (*insertData).entry as *const c_void,
                size,
            );
            ptr = ptr.add(size);
            totalsize = totalsize.wrapping_add(size.wrapping_add(size_of::<ItemIdData>()));
        }

        itup = PageGetItem(lpage, PageGetItemId(lpage, i)) as IndexTuple;
        size = MAXALIGN(IndexTupleSize(itup));
        memcpy(ptr as *mut c_void, itup as *const c_void, size);
        ptr = ptr.add(size);
        totalsize = totalsize.wrapping_add(size.wrapping_add(size_of::<ItemIdData>()));
        i += 1;
    }

    if off as c_int == maxoff as c_int + 1 {
        size = MAXALIGN(IndexTupleSize((*insertData).entry));
        memcpy(
            ptr as *mut c_void,
            (*insertData).entry as *const c_void,
            size,
        );
        ptr = ptr.add(size);
        totalsize = totalsize.wrapping_add(size.wrapping_add(size_of::<ItemIdData>()));
    }

    /*
     * Initialize the left and right pages, and copy all the tuples back to
     * them.
     */
    GinInitPage(rpage, (*GinPageGetOpaque(lpage)).flags as uint32, pageSize);
    GinInitPage(lpage, (*GinPageGetOpaque(rpage)).flags as uint32, pageSize);

    ptr = tupstore.as_mut_ptr().cast::<c_char>(); /* tupstore[0].data */
    /* maxoff++ (at most MaxOffsetNumber + 1) */
    maxoff += 1;
    lsize = 0;

    page = lpage;
    i = FirstOffsetNumber;
    while i <= maxoff {
        itup = ptr as IndexTuple;

        /*
         * Decide where to split.  We try to equalize the pages' total data
         * size, not number of tuples.
         */
        if lsize > totalsize / 2 {
            if separator == InvalidOffsetNumber {
                separator = (i as c_int - 1) as OffsetNumber;
            }
            page = rpage;
        } else {
            lsize = lsize
                .wrapping_add(MAXALIGN(IndexTupleSize(itup)).wrapping_add(size_of::<ItemIdData>()));
        }

        if PageAddItem(
            page,
            itup,
            IndexTupleSize(itup),
            InvalidOffsetNumber,
            false,
            false,
        ) == InvalidOffsetNumber
        {
            elog!(
                ERROR,
                "failed to add item to index page in \"%s\"",
                RelationGetRelationName((*btree).index)
            );
        }
        ptr = ptr.add(MAXALIGN(IndexTupleSize(itup)));
        i += 1;
    }

    /* return temp pages to caller */
    *newlpage = lpage;
    *newrpage = rpage;
}

/*
 * Construct insertion payload for inserting the downlink for given buffer.
 */
unsafe extern "C" fn entryPrepareDownlink(_btree: GinBtree, lbuf: Buffer) -> *mut c_void {
    let insertData: *mut GinBtreeEntryInsertData;
    let lpage: Page = BufferGetPage(lbuf);
    let lblkno: BlockNumber = BufferGetBlockNumber(lbuf);
    let itup: IndexTuple;

    itup = getRightMostTuple(lpage);

    insertData = palloc_object::<GinBtreeEntryInsertData>();
    (*insertData).entry = GinFormInteriorTuple(itup, lpage, lblkno);
    (*insertData).isDelete = false;

    insertData as *mut c_void
}

/*
 * Fills new root by rightest values from child.
 * Also called from ginxlog, should not use btree
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginEntryFillRoot(
    _btree: GinBtree,
    root: Page,
    lblkno: BlockNumber,
    lpage: Page,
    rblkno: BlockNumber,
    rpage: Page,
) {
    pg_func!(ginEntryFillRoot);
    let mut itup: IndexTuple;

    itup = GinFormInteriorTuple(getRightMostTuple(lpage), lpage, lblkno);
    if PageAddItem(
        root,
        itup,
        IndexTupleSize(itup),
        InvalidOffsetNumber,
        false,
        false,
    ) == InvalidOffsetNumber
    {
        elog!(ERROR, "failed to add item to index root page");
    }
    pfree(itup as *mut c_void);

    itup = GinFormInteriorTuple(getRightMostTuple(rpage), rpage, rblkno);
    if PageAddItem(
        root,
        itup,
        IndexTupleSize(itup),
        InvalidOffsetNumber,
        false,
        false,
    ) == InvalidOffsetNumber
    {
        elog!(ERROR, "failed to add item to index root page");
    }
    pfree(itup as *mut c_void);
}

/*
 * Set up GinBtree for entry page access
 *
 * Note: during WAL recovery, there may be no valid data in ginstate
 * other than a faked-up Relation pointer; the key datum is bogus too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginPrepareEntryScan(
    btree: GinBtree,
    attnum: OffsetNumber,
    key: Datum,
    category: GinNullCategory,
    ginstate: *mut GinState,
) {
    memset(btree as *mut c_void, 0, size_of::<GinBtreeData>());

    (*btree).index = (*ginstate).index;
    (*btree).rootBlkno = GIN_ROOT_BLKNO as BlockNumber;
    (*btree).ginstate = ginstate;

    (*btree).findChildPage = Some(entryLocateEntry);
    (*btree).getLeftMostChild = Some(entryGetLeftMostPage);
    (*btree).isMoveRight = Some(entryIsMoveRight);
    (*btree).findItem = Some(entryLocateLeafEntry);
    (*btree).findChildPtr = Some(entryFindChildPtr);
    (*btree).beginPlaceToPage = Some(entryBeginPlaceToPage);
    (*btree).execPlaceToPage = Some(entryExecPlaceToPage);
    (*btree).fillRoot = Some(ginEntryFillRoot);
    (*btree).prepareDownlink = Some(entryPrepareDownlink);

    (*btree).isData = false;
    (*btree).fullScan = false;
    (*btree).isBuild = false;

    (*btree).entryAttnum = attnum;
    (*btree).entryKey = key;
    (*btree).entryCategory = category;
}
