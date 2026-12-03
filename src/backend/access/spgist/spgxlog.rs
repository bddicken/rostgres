/*-------------------------------------------------------------------------
 *
 * spgxlog.rs
 *	  WAL replay logic for SP-GiST
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			 src/backend/access/spgist/spgxlog.rs
 *
 * Ported from spgxlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(spg_redo(_));
pg_check_decl!(spg_xlog_startup());
pg_check_decl!(spg_xlog_cleanup());
pg_check_decl!(spg_mask(_, _));

static mut opCtx: MemoryContext = null_mut(); /* working memory for operations */

/*
 * Prepare a dummy SpGistState, with just the minimum info needed for replay.
 *
 * At present, all we need is enough info to support spgFormDeadTuple(),
 * plus the isBuild flag.
 */
unsafe fn fillFakeState(state: *mut SpGistState, stateSrc: spgxlogState) {
    memset(state as *mut c_void, 0, size_of::<SpGistState>());

    (*state).redirectXid = stateSrc.redirectXid;
    (*state).isBuild = stateSrc.isBuild;
    (*state).deadTupleStorage = palloc0(SGDTSIZE) as *mut c_char;
}

/*
 * Add a leaf tuple, or replace an existing placeholder tuple.  This is used
 * to replay SpGistPageAddNewItem() operations.  If the offset points at an
 * existing tuple, it had better be a placeholder tuple.
 */
unsafe fn addOrReplaceTuple(page: Page, tuple: *const c_void, size: c_int, offset: OffsetNumber) {
    pg_func!(addOrReplaceTuple);
    if offset <= PageGetMaxOffsetNumber(page) {
        let dt: SpGistDeadTuple = PageGetItem(page, PageGetItemId(page, offset)) as SpGistDeadTuple;

        if SpGistDeadTupleData::tupstate_raw(dt) as c_int != SPGIST_PLACEHOLDER {
            elog!(ERROR, "SPGiST tuple to be replaced is not a placeholder");
        }

        Assert!((*SpGistPageGetOpaque(page)).nPlaceholder as c_int > 0);
        (*SpGistPageGetOpaque(page)).nPlaceholder =
            (*SpGistPageGetOpaque(page)).nPlaceholder.wrapping_sub(1);

        PageIndexTupleDelete(page, offset);
    }

    Assert!(offset as c_int <= PageGetMaxOffsetNumber(page) as c_int + 1);

    /* size, an int, is converted to Size by the call */
    if PageAddItem(page, tuple, size as Size, offset, false, false) != offset {
        elog!(
            ERROR,
            "failed to add item of size %u to SPGiST index page",
            size as c_uint
        );
    }
}

unsafe fn spgRedoAddLeaf(record: *mut XLogReaderState) {
    pg_func!(spgRedoAddLeaf);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogAddLeaf = ptr as *mut spgxlogAddLeaf;
    let leafTuple: *mut c_char;
    let mut leafTupleHdr: MaybeUninit<SpGistLeafTupleData> = MaybeUninit::uninit();
    let mut buffer: Buffer = 0;
    let mut page: Page;
    let action: XLogRedoAction;

    ptr = ptr.wrapping_add(size_of::<spgxlogAddLeaf>());
    leafTuple = ptr;
    /* the leaf tuple is unaligned, so make a copy to access its header */
    memcpy(
        leafTupleHdr.as_mut_ptr() as *mut c_void,
        leafTuple as *const c_void,
        size_of::<SpGistLeafTupleData>(),
    );

    /*
     * In normal operation we would have both current and parent pages locked
     * simultaneously; but in WAL replay it should be safe to update the leaf
     * page before updating the parent.
     */
    if (*xldata).newPage {
        buffer = XLogInitBufferForRedo(record, 0);
        SpGistInitBuffer(
            buffer,
            (SPGIST_LEAF
                | (if (*xldata).storesNulls {
                    SPGIST_NULLS
                } else {
                    0
                })) as uint16,
        );
        action = BLK_NEEDS_REDO;
    } else {
        action = XLogReadBufferForRedo(record, 0, &raw mut buffer);
    }

    if action == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        /* insert new tuple */
        if (*xldata).offnumLeaf != (*xldata).offnumHeadLeaf {
            /* normal cases, tuple was added by SpGistPageAddNewItem */
            addOrReplaceTuple(
                page,
                leafTuple as *const c_void,
                SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int,
                (*xldata).offnumLeaf,
            );

            /* update head tuple's chain link if needed */
            if (*xldata).offnumHeadLeaf != InvalidOffsetNumber {
                let head: SpGistLeafTuple;

                head = PageGetItem(page, PageGetItemId(page, (*xldata).offnumHeadLeaf))
                    as SpGistLeafTuple;
                Assert!(
                    SGLT_GET_NEXTOFFSET(head) == SGLT_GET_NEXTOFFSET(leafTupleHdr.as_mut_ptr())
                );
                SGLT_SET_NEXTOFFSET(head, (*xldata).offnumLeaf as c_int);
            }
        } else {
            /* replacing a DEAD tuple */
            PageIndexTupleDelete(page, (*xldata).offnumLeaf);
            if PageAddItem(
                page,
                leafTuple,
                SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int as Size,
                (*xldata).offnumLeaf,
                false,
                false,
            ) != (*xldata).offnumLeaf
            {
                elog!(
                    ERROR,
                    "failed to add item of size %u to SPGiST index page",
                    SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int as c_uint
                );
            }
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* update parent downlink if necessary */
    if (*xldata).offnumParent != InvalidOffsetNumber {
        if XLogReadBufferForRedo(record, 1, &raw mut buffer) == BLK_NEEDS_REDO {
            let tuple: SpGistInnerTuple;
            let mut blknoLeaf: BlockNumber = 0;

            XLogRecGetBlockTag(record, 0, null_mut(), null_mut(), &raw mut blknoLeaf);

            page = BufferGetPage(buffer);

            tuple =
                PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent)) as SpGistInnerTuple;

            spgUpdateNodeLink(
                tuple,
                (*xldata).nodeI as c_int,
                blknoLeaf,
                (*xldata).offnumLeaf,
            );

            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }
    }
}

unsafe fn spgRedoMoveLeafs(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogMoveLeafs = ptr as *mut spgxlogMoveLeafs;
    let mut state: MaybeUninit<SpGistState> = MaybeUninit::uninit();
    let toDelete: *mut OffsetNumber;
    let toInsert: *mut OffsetNumber;
    let nInsert: c_int;
    let mut buffer: Buffer = 0;
    let mut page: Page;
    let action: XLogRedoAction;
    let mut blknoDst: BlockNumber = 0;

    XLogRecGetBlockTag(record, 1, null_mut(), null_mut(), &raw mut blknoDst);

    fillFakeState(state.as_mut_ptr(), (*xldata).stateSrc);

    nInsert = if (*xldata).replaceDead {
        1
    } else {
        (*xldata).nMoves as c_int + 1
    };

    ptr = ptr.wrapping_add(SizeOfSpgxlogMoveLeafs);
    toDelete = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nMoves as Size));
    toInsert = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul(nInsert as Size));

    /* now ptr points to the list of leaf tuples */

    /*
     * In normal operation we would have all three pages (source, dest, and
     * parent) locked simultaneously; but in WAL replay it should be safe to
     * update them one at a time, as long as we do it in the right order.
     */

    /* Insert tuples on the dest page (do first, so redirect is valid) */
    if (*xldata).newPage {
        buffer = XLogInitBufferForRedo(record, 1);
        SpGistInitBuffer(
            buffer,
            (SPGIST_LEAF
                | (if (*xldata).storesNulls {
                    SPGIST_NULLS
                } else {
                    0
                })) as uint16,
        );
        action = BLK_NEEDS_REDO;
    } else {
        action = XLogReadBufferForRedo(record, 1, &raw mut buffer);
    }

    if action == BLK_NEEDS_REDO {
        let mut i: c_int;

        page = BufferGetPage(buffer);

        i = 0;
        while i < nInsert {
            let leafTuple: *mut c_char;
            let mut leafTupleHdr: MaybeUninit<SpGistLeafTupleData> = MaybeUninit::uninit();

            /*
             * the tuples are not aligned, so must copy to access the size
             * field.
             */
            leafTuple = ptr;
            memcpy(
                leafTupleHdr.as_mut_ptr() as *mut c_void,
                leafTuple as *const c_void,
                size_of::<SpGistLeafTupleData>(),
            );

            addOrReplaceTuple(
                page,
                leafTuple as *const c_void,
                SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int,
                *toInsert.offset(i as isize),
            );
            ptr = ptr.wrapping_offset(
                SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int as isize,
            );
            i += 1;
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* Delete tuples from the source page, inserting a redirection pointer */
    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        spgPageIndexMultiDelete(
            state.as_mut_ptr(),
            page,
            toDelete,
            (*xldata).nMoves as c_int,
            if (*state.as_ptr()).isBuild {
                SPGIST_PLACEHOLDER
            } else {
                SPGIST_REDIRECT
            },
            SPGIST_PLACEHOLDER,
            blknoDst,
            *toInsert.offset((nInsert - 1) as isize),
        );

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* And update the parent downlink */
    if XLogReadBufferForRedo(record, 2, &raw mut buffer) == BLK_NEEDS_REDO {
        let tuple: SpGistInnerTuple;

        page = BufferGetPage(buffer);

        tuple = PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent)) as SpGistInnerTuple;

        spgUpdateNodeLink(
            tuple,
            (*xldata).nodeI as c_int,
            blknoDst,
            *toInsert.offset((nInsert - 1) as isize),
        );

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn spgRedoAddNode(record: *mut XLogReaderState) {
    pg_func!(spgRedoAddNode);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogAddNode = ptr as *mut spgxlogAddNode;
    let innerTuple: *mut c_char;
    let mut innerTupleHdr: MaybeUninit<SpGistInnerTupleData> = MaybeUninit::uninit();
    let mut state: MaybeUninit<SpGistState> = MaybeUninit::uninit();
    let mut buffer: Buffer = 0;
    let mut page: Page;
    let action: XLogRedoAction;

    ptr = ptr.wrapping_add(size_of::<spgxlogAddNode>());
    innerTuple = ptr;
    /* the tuple is unaligned, so make a copy to access its header */
    memcpy(
        innerTupleHdr.as_mut_ptr() as *mut c_void,
        innerTuple as *const c_void,
        size_of::<SpGistInnerTupleData>(),
    );

    fillFakeState(state.as_mut_ptr(), (*xldata).stateSrc);

    if !XLogRecHasBlockRef(record, 1) {
        /* update in place */
        Assert!((*xldata).parentBlk as c_int == -1);
        if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
            page = BufferGetPage(buffer);

            PageIndexTupleDelete(page, (*xldata).offnum);
            if PageAddItem(
                page,
                innerTuple,
                (*innerTupleHdr.as_ptr()).size as Size,
                (*xldata).offnum,
                false,
                false,
            ) != (*xldata).offnum
            {
                elog!(
                    ERROR,
                    "failed to add item of size %u to SPGiST index page",
                    (*innerTupleHdr.as_ptr()).size as c_uint
                );
            }

            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }
    } else {
        let mut blkno: BlockNumber = 0;
        let mut blknoNew: BlockNumber = 0;

        XLogRecGetBlockTag(record, 0, null_mut(), null_mut(), &raw mut blkno);
        XLogRecGetBlockTag(record, 1, null_mut(), null_mut(), &raw mut blknoNew);

        /*
         * In normal operation we would have all three pages (source, dest,
         * and parent) locked simultaneously; but in WAL replay it should be
         * safe to update them one at a time, as long as we do it in the right
         * order. We must insert the new tuple before replacing the old tuple
         * with the redirect tuple.
         */

        /* Install new tuple first so redirect is valid */
        if (*xldata).newPage {
            /* AddNode is not used for nulls pages */
            buffer = XLogInitBufferForRedo(record, 1);
            SpGistInitBuffer(buffer, 0);
            action = BLK_NEEDS_REDO;
        } else {
            action = XLogReadBufferForRedo(record, 1, &raw mut buffer);
        }
        if action == BLK_NEEDS_REDO {
            page = BufferGetPage(buffer);

            addOrReplaceTuple(
                page,
                innerTuple as *const c_void,
                (*innerTupleHdr.as_ptr()).size as c_int,
                (*xldata).offnumNew,
            );

            /*
             * If parent is in this same page, update it now.
             */
            if (*xldata).parentBlk as c_int == 1 {
                let parentTuple: SpGistInnerTuple;

                parentTuple = PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent))
                    as SpGistInnerTuple;

                spgUpdateNodeLink(
                    parentTuple,
                    (*xldata).nodeI as c_int,
                    blknoNew,
                    (*xldata).offnumNew,
                );
            }
            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }

        /* Delete old tuple, replacing it with redirect or placeholder tuple */
        if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
            let dt: SpGistDeadTuple;

            page = BufferGetPage(buffer);

            if (*state.as_ptr()).isBuild {
                dt = spgFormDeadTuple(
                    state.as_mut_ptr(),
                    SPGIST_PLACEHOLDER,
                    InvalidBlockNumber,
                    InvalidOffsetNumber,
                );
            } else {
                dt = spgFormDeadTuple(
                    state.as_mut_ptr(),
                    SPGIST_REDIRECT,
                    blknoNew,
                    (*xldata).offnumNew,
                );
            }

            PageIndexTupleDelete(page, (*xldata).offnum);
            if PageAddItem(
                page,
                dt,
                SpGistDeadTupleData::size_raw(dt) as c_int as Size,
                (*xldata).offnum,
                false,
                false,
            ) != (*xldata).offnum
            {
                elog!(
                    ERROR,
                    "failed to add item of size %u to SPGiST index page",
                    SpGistDeadTupleData::size_raw(dt) as c_int as c_uint
                );
            }

            if (*state.as_ptr()).isBuild {
                (*SpGistPageGetOpaque(page)).nPlaceholder =
                    (*SpGistPageGetOpaque(page)).nPlaceholder.wrapping_add(1);
            } else {
                (*SpGistPageGetOpaque(page)).nRedirection =
                    (*SpGistPageGetOpaque(page)).nRedirection.wrapping_add(1);
            }

            /*
             * If parent is in this same page, update it now.
             */
            if (*xldata).parentBlk as c_int == 0 {
                let parentTuple: SpGistInnerTuple;

                parentTuple = PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent))
                    as SpGistInnerTuple;

                spgUpdateNodeLink(
                    parentTuple,
                    (*xldata).nodeI as c_int,
                    blknoNew,
                    (*xldata).offnumNew,
                );
            }
            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }

        /*
         * Update parent downlink (if we didn't do it as part of the source or
         * destination page update already).
         */
        if (*xldata).parentBlk as c_int == 2 {
            if XLogReadBufferForRedo(record, 2, &raw mut buffer) == BLK_NEEDS_REDO {
                let parentTuple: SpGistInnerTuple;

                page = BufferGetPage(buffer);

                parentTuple = PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent))
                    as SpGistInnerTuple;

                spgUpdateNodeLink(
                    parentTuple,
                    (*xldata).nodeI as c_int,
                    blknoNew,
                    (*xldata).offnumNew,
                );

                PageSetLSN(page, lsn);
                MarkBufferDirty(buffer);
            }
            if BufferIsValid(buffer) {
                UnlockReleaseBuffer(buffer);
            }
        }
    }
}

unsafe fn spgRedoSplitTuple(record: *mut XLogReaderState) {
    pg_func!(spgRedoSplitTuple);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogSplitTuple = ptr as *mut spgxlogSplitTuple;
    let prefixTuple: *mut c_char;
    let mut prefixTupleHdr: MaybeUninit<SpGistInnerTupleData> = MaybeUninit::uninit();
    let postfixTuple: *mut c_char;
    let mut postfixTupleHdr: MaybeUninit<SpGistInnerTupleData> = MaybeUninit::uninit();
    let mut buffer: Buffer = 0;
    let mut page: Page;
    let action: XLogRedoAction;

    ptr = ptr.wrapping_add(size_of::<spgxlogSplitTuple>());
    prefixTuple = ptr;
    /* the prefix tuple is unaligned, so make a copy to access its header */
    memcpy(
        prefixTupleHdr.as_mut_ptr() as *mut c_void,
        prefixTuple as *const c_void,
        size_of::<SpGistInnerTupleData>(),
    );
    ptr = ptr.wrapping_offset((*prefixTupleHdr.as_ptr()).size as c_int as isize);
    postfixTuple = ptr;
    /* postfix tuple is also unaligned */
    memcpy(
        postfixTupleHdr.as_mut_ptr() as *mut c_void,
        postfixTuple as *const c_void,
        size_of::<SpGistInnerTupleData>(),
    );

    /*
     * In normal operation we would have both pages locked simultaneously; but
     * in WAL replay it should be safe to update them one at a time, as long
     * as we do it in the right order.
     */

    /* insert postfix tuple first to avoid dangling link */
    if !(*xldata).postfixBlkSame {
        if (*xldata).newPage {
            buffer = XLogInitBufferForRedo(record, 1);
            /* SplitTuple is not used for nulls pages */
            SpGistInitBuffer(buffer, 0);
            action = BLK_NEEDS_REDO;
        } else {
            action = XLogReadBufferForRedo(record, 1, &raw mut buffer);
        }
        if action == BLK_NEEDS_REDO {
            page = BufferGetPage(buffer);

            addOrReplaceTuple(
                page,
                postfixTuple as *const c_void,
                (*postfixTupleHdr.as_ptr()).size as c_int,
                (*xldata).offnumPostfix,
            );

            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }
    }

    /* now handle the original page */
    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        PageIndexTupleDelete(page, (*xldata).offnumPrefix);
        if PageAddItem(
            page,
            prefixTuple,
            (*prefixTupleHdr.as_ptr()).size as Size,
            (*xldata).offnumPrefix,
            false,
            false,
        ) != (*xldata).offnumPrefix
        {
            elog!(
                ERROR,
                "failed to add item of size %u to SPGiST index page",
                (*prefixTupleHdr.as_ptr()).size as c_uint
            );
        }

        if (*xldata).postfixBlkSame {
            addOrReplaceTuple(
                page,
                postfixTuple as *const c_void,
                (*postfixTupleHdr.as_ptr()).size as c_int,
                (*xldata).offnumPostfix,
            );
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn spgRedoPickSplit(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogPickSplit = ptr as *mut spgxlogPickSplit;
    let innerTuple: *mut c_char;
    let mut innerTupleHdr: MaybeUninit<SpGistInnerTupleData> = MaybeUninit::uninit();
    let mut state: MaybeUninit<SpGistState> = MaybeUninit::uninit();
    let toDelete: *mut OffsetNumber;
    let toInsert: *mut OffsetNumber;
    let leafPageSelect: *mut uint8;
    let mut srcBuffer: Buffer = 0;
    let mut destBuffer: Buffer = 0;
    let mut innerBuffer: Buffer = 0;
    let mut srcPage: Page;
    let destPage: Page;
    let mut page: Page;
    let mut i: c_int;
    let mut blknoInner: BlockNumber = 0;
    let action: XLogRedoAction;

    XLogRecGetBlockTag(record, 2, null_mut(), null_mut(), &raw mut blknoInner);

    fillFakeState(state.as_mut_ptr(), (*xldata).stateSrc);

    ptr = ptr.wrapping_add(SizeOfSpgxlogPickSplit);
    toDelete = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nDelete as Size));
    toInsert = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nInsert as Size));
    leafPageSelect = ptr as *mut uint8;
    ptr = ptr.wrapping_add(size_of::<uint8>().wrapping_mul((*xldata).nInsert as Size));

    innerTuple = ptr;
    /* the inner tuple is unaligned, so make a copy to access its header */
    memcpy(
        innerTupleHdr.as_mut_ptr() as *mut c_void,
        innerTuple as *const c_void,
        size_of::<SpGistInnerTupleData>(),
    );
    ptr = ptr.wrapping_offset((*innerTupleHdr.as_ptr()).size as c_int as isize);

    /* now ptr points to the list of leaf tuples */

    if (*xldata).isRootSplit {
        /* when splitting root, we touch it only in the guise of new inner */
        srcBuffer = InvalidBuffer;
        srcPage = null_mut();
    } else if (*xldata).initSrc {
        /* just re-init the source page */
        srcBuffer = XLogInitBufferForRedo(record, 0);
        srcPage = BufferGetPage(srcBuffer);

        SpGistInitBuffer(
            srcBuffer,
            (SPGIST_LEAF
                | (if (*xldata).storesNulls {
                    SPGIST_NULLS
                } else {
                    0
                })) as uint16,
        );
        /* don't update LSN etc till we're done with it */
    } else {
        /*
         * Delete the specified tuples from source page.  (In case we're in
         * Hot Standby, we need to hold lock on the page till we're done
         * inserting leaf tuples and the new inner tuple, else the added
         * redirect tuple will be a dangling link.)
         */
        srcPage = null_mut();
        if XLogReadBufferForRedo(record, 0, &raw mut srcBuffer) == BLK_NEEDS_REDO {
            srcPage = BufferGetPage(srcBuffer);

            /*
             * We have it a bit easier here than in doPickSplit(), because we
             * know the inner tuple's location already, so we can inject the
             * correct redirection tuple now.
             */
            if !(*state.as_ptr()).isBuild {
                spgPageIndexMultiDelete(
                    state.as_mut_ptr(),
                    srcPage,
                    toDelete,
                    (*xldata).nDelete as c_int,
                    SPGIST_REDIRECT,
                    SPGIST_PLACEHOLDER,
                    blknoInner,
                    (*xldata).offnumInner,
                );
            } else {
                spgPageIndexMultiDelete(
                    state.as_mut_ptr(),
                    srcPage,
                    toDelete,
                    (*xldata).nDelete as c_int,
                    SPGIST_PLACEHOLDER,
                    SPGIST_PLACEHOLDER,
                    InvalidBlockNumber,
                    InvalidOffsetNumber,
                );
            }

            /* don't update LSN etc till we're done with it */
        }
    }

    /* try to access dest page if any */
    if !XLogRecHasBlockRef(record, 1) {
        destBuffer = InvalidBuffer;
        destPage = null_mut();
    } else if (*xldata).initDest {
        /* just re-init the dest page */
        destBuffer = XLogInitBufferForRedo(record, 1);
        destPage = BufferGetPage(destBuffer);

        SpGistInitBuffer(
            destBuffer,
            (SPGIST_LEAF
                | (if (*xldata).storesNulls {
                    SPGIST_NULLS
                } else {
                    0
                })) as uint16,
        );
        /* don't update LSN etc till we're done with it */
    } else {
        /*
         * We could probably release the page lock immediately in the
         * full-page-image case, but for safety let's hold it till later.
         */
        if XLogReadBufferForRedo(record, 1, &raw mut destBuffer) == BLK_NEEDS_REDO {
            destPage = BufferGetPage(destBuffer);
        } else {
            destPage = null_mut(); /* don't do any page updates */
        }
    }

    /* restore leaf tuples to src and/or dest page */
    i = 0;
    while i < (*xldata).nInsert as c_int {
        let leafTuple: *mut c_char;
        let mut leafTupleHdr: MaybeUninit<SpGistLeafTupleData> = MaybeUninit::uninit();

        /* the tuples are not aligned, so must copy to access the size field. */
        leafTuple = ptr;
        memcpy(
            leafTupleHdr.as_mut_ptr() as *mut c_void,
            leafTuple as *const c_void,
            size_of::<SpGistLeafTupleData>(),
        );
        ptr = ptr.wrapping_offset(
            SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int as isize,
        );

        page = if *leafPageSelect.offset(i as isize) != 0 {
            destPage
        } else {
            srcPage
        };
        if page.is_null() {
            i += 1;
            continue; /* no need to touch this page */
        }

        addOrReplaceTuple(
            page,
            leafTuple as *const c_void,
            SpGistLeafTupleData::size_raw(leafTupleHdr.as_ptr()) as c_int,
            *toInsert.offset(i as isize),
        );
        i += 1;
    }

    /* Now update src and dest page LSNs if needed */
    if !srcPage.is_null() {
        PageSetLSN(srcPage, lsn);
        MarkBufferDirty(srcBuffer);
    }
    if !destPage.is_null() {
        PageSetLSN(destPage, lsn);
        MarkBufferDirty(destBuffer);
    }

    /* restore new inner tuple */
    if (*xldata).initInner {
        innerBuffer = XLogInitBufferForRedo(record, 2);
        SpGistInitBuffer(
            innerBuffer,
            (if (*xldata).storesNulls {
                SPGIST_NULLS
            } else {
                0
            }) as uint16,
        );
        action = BLK_NEEDS_REDO;
    } else {
        action = XLogReadBufferForRedo(record, 2, &raw mut innerBuffer);
    }

    if action == BLK_NEEDS_REDO {
        page = BufferGetPage(innerBuffer);

        addOrReplaceTuple(
            page,
            innerTuple as *const c_void,
            (*innerTupleHdr.as_ptr()).size as c_int,
            (*xldata).offnumInner,
        );

        /* if inner is also parent, update link while we're here */
        if (*xldata).innerIsParent {
            let parent: SpGistInnerTuple;

            parent =
                PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent)) as SpGistInnerTuple;
            spgUpdateNodeLink(
                parent,
                (*xldata).nodeI as c_int,
                blknoInner,
                (*xldata).offnumInner,
            );
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(innerBuffer);
    }
    if BufferIsValid(innerBuffer) {
        UnlockReleaseBuffer(innerBuffer);
    }

    /*
     * Now we can release the leaf-page locks.  It's okay to do this before
     * updating the parent downlink.
     */
    if BufferIsValid(srcBuffer) {
        UnlockReleaseBuffer(srcBuffer);
    }
    if BufferIsValid(destBuffer) {
        UnlockReleaseBuffer(destBuffer);
    }

    /* update parent downlink, unless we did it above */
    if XLogRecHasBlockRef(record, 3) {
        let mut parentBuffer: Buffer = 0;

        if XLogReadBufferForRedo(record, 3, &raw mut parentBuffer) == BLK_NEEDS_REDO {
            let parent: SpGistInnerTuple;

            page = BufferGetPage(parentBuffer);

            parent =
                PageGetItem(page, PageGetItemId(page, (*xldata).offnumParent)) as SpGistInnerTuple;
            spgUpdateNodeLink(
                parent,
                (*xldata).nodeI as c_int,
                blknoInner,
                (*xldata).offnumInner,
            );

            PageSetLSN(page, lsn);
            MarkBufferDirty(parentBuffer);
        }
        if BufferIsValid(parentBuffer) {
            UnlockReleaseBuffer(parentBuffer);
        }
    } else {
        Assert!((*xldata).innerIsParent || (*xldata).isRootSplit);
    }
}

unsafe fn spgRedoVacuumLeaf(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogVacuumLeaf = ptr as *mut spgxlogVacuumLeaf;
    let toDead: *mut OffsetNumber;
    let toPlaceholder: *mut OffsetNumber;
    let moveSrc: *mut OffsetNumber;
    let moveDest: *mut OffsetNumber;
    let chainSrc: *mut OffsetNumber;
    let chainDest: *mut OffsetNumber;
    let mut state: MaybeUninit<SpGistState> = MaybeUninit::uninit();
    let mut buffer: Buffer = 0;
    let page: Page;
    let mut i: c_int;

    fillFakeState(state.as_mut_ptr(), (*xldata).stateSrc);

    ptr = ptr.wrapping_add(SizeOfSpgxlogVacuumLeaf);
    toDead = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nDead as Size));
    toPlaceholder = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nPlaceholder as Size));
    moveSrc = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nMove as Size));
    moveDest = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nMove as Size));
    chainSrc = ptr as *mut OffsetNumber;
    ptr = ptr.wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).nChain as Size));
    chainDest = ptr as *mut OffsetNumber;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        spgPageIndexMultiDelete(
            state.as_mut_ptr(),
            page,
            toDead,
            (*xldata).nDead as c_int,
            SPGIST_DEAD,
            SPGIST_DEAD,
            InvalidBlockNumber,
            InvalidOffsetNumber,
        );

        spgPageIndexMultiDelete(
            state.as_mut_ptr(),
            page,
            toPlaceholder,
            (*xldata).nPlaceholder as c_int,
            SPGIST_PLACEHOLDER,
            SPGIST_PLACEHOLDER,
            InvalidBlockNumber,
            InvalidOffsetNumber,
        );

        /* see comments in vacuumLeafPage() */
        i = 0;
        while i < (*xldata).nMove as c_int {
            let idSrc: ItemId = PageGetItemId(page, *moveSrc.offset(i as isize));
            let idDest: ItemId = PageGetItemId(page, *moveDest.offset(i as isize));
            let tmp: ItemIdData;

            tmp = *idSrc;
            *idSrc = *idDest;
            *idDest = tmp;
            i += 1;
        }

        spgPageIndexMultiDelete(
            state.as_mut_ptr(),
            page,
            moveSrc,
            (*xldata).nMove as c_int,
            SPGIST_PLACEHOLDER,
            SPGIST_PLACEHOLDER,
            InvalidBlockNumber,
            InvalidOffsetNumber,
        );

        i = 0;
        while i < (*xldata).nChain as c_int {
            let lt: SpGistLeafTuple;

            lt = PageGetItem(page, PageGetItemId(page, *chainSrc.offset(i as isize)))
                as SpGistLeafTuple;
            Assert!(SpGistLeafTupleData::tupstate_raw(lt) as c_int == SPGIST_LIVE);
            SGLT_SET_NEXTOFFSET(lt, *chainDest.offset(i as isize) as c_int);
            i += 1;
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn spgRedoVacuumRoot(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogVacuumRoot = ptr as *mut spgxlogVacuumRoot;
    let toDelete: *mut OffsetNumber;
    let mut buffer: Buffer = 0;
    let page: Page;

    toDelete = (&raw mut (*xldata).offsets).cast::<OffsetNumber>();

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        /* The tuple numbers are in order */
        PageIndexMultiDelete(page, toDelete, (*xldata).nDelete as c_int);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn spgRedoVacuumRedirect(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let ptr: *mut c_char = XLogRecGetData(record);
    let xldata: *mut spgxlogVacuumRedirect = ptr as *mut spgxlogVacuumRedirect;
    let itemToPlaceholder: *mut OffsetNumber;
    let mut buffer: Buffer = 0;

    itemToPlaceholder = (&raw mut (*xldata).offsets).cast::<OffsetNumber>();

    /*
     * If any redirection tuples are being removed, make sure there are no
     * live Hot Standby transactions that might need to see them.
     */
    if InHotStandby() {
        let mut locator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();

        XLogRecGetBlockTag(record, 0, locator.as_mut_ptr(), null_mut(), null_mut());
        ResolveRecoveryConflictWithSnapshot(
            (*xldata).snapshotConflictHorizon,
            (*xldata).isCatalogRel,
            locator.assume_init(),
        );
    }

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let page: Page = BufferGetPage(buffer);
        let opaque: SpGistPageOpaque = SpGistPageGetOpaque(page);
        let mut i: c_int;

        /* Convert redirect pointers to plain placeholders */
        i = 0;
        while i < (*xldata).nToPlaceholder as c_int {
            let dt: SpGistDeadTuple;

            dt = PageGetItem(
                page,
                PageGetItemId(page, *itemToPlaceholder.offset(i as isize)),
            ) as SpGistDeadTuple;
            Assert!(SpGistDeadTupleData::tupstate_raw(dt) as c_int == SPGIST_REDIRECT);
            SpGistDeadTupleData::set_tupstate_raw(dt, SPGIST_PLACEHOLDER as c_uint);
            ItemPointerSetInvalid(&raw mut (*dt).pointer);
            i += 1;
        }

        Assert!((*opaque).nRedirection >= (*xldata).nToPlaceholder);
        /* computed in int, converted back to uint16 */
        (*opaque).nRedirection = (*opaque)
            .nRedirection
            .wrapping_sub((*xldata).nToPlaceholder);
        (*opaque).nPlaceholder = (*opaque)
            .nPlaceholder
            .wrapping_add((*xldata).nToPlaceholder);

        /* Remove placeholder tuples at end of page */
        if (*xldata).firstPlaceholder != InvalidOffsetNumber {
            let max: c_int = PageGetMaxOffsetNumber(page) as c_int;
            let toDelete: *mut OffsetNumber;

            toDelete = palloc_array::<OffsetNumber>(max as Size);

            i = (*xldata).firstPlaceholder as c_int;
            while i <= max {
                *toDelete.offset((i - (*xldata).firstPlaceholder as c_int) as isize) =
                    i as OffsetNumber;
                i += 1;
            }

            i = max
                .wrapping_sub((*xldata).firstPlaceholder as c_int)
                .wrapping_add(1);
            Assert!((*opaque).nPlaceholder as c_int >= i);
            (*opaque).nPlaceholder = ((*opaque).nPlaceholder as c_int).wrapping_sub(i) as uint16;

            /* The array is sorted, so can use PageIndexMultiDelete */
            PageIndexMultiDelete(page, toDelete, i);

            pfree(toDelete as *mut c_void);
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_redo(record: *mut XLogReaderState) {
    pg_func!(spg_redo);
    /* computed in int, converted to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let oldCxt: MemoryContext;

    oldCxt = MemoryContextSwitchTo(opCtx);
    match info as c_int {
        XLOG_SPGIST_ADD_LEAF => {
            spgRedoAddLeaf(record);
        }
        XLOG_SPGIST_MOVE_LEAFS => {
            spgRedoMoveLeafs(record);
        }
        XLOG_SPGIST_ADD_NODE => {
            spgRedoAddNode(record);
        }
        XLOG_SPGIST_SPLIT_TUPLE => {
            spgRedoSplitTuple(record);
        }
        XLOG_SPGIST_PICKSPLIT => {
            spgRedoPickSplit(record);
        }
        XLOG_SPGIST_VACUUM_LEAF => {
            spgRedoVacuumLeaf(record);
        }
        XLOG_SPGIST_VACUUM_ROOT => {
            spgRedoVacuumRoot(record);
        }
        XLOG_SPGIST_VACUUM_REDIRECT => {
            spgRedoVacuumRedirect(record);
        }
        _ => {
            elog!(PANIC, "spg_redo: unknown op code %u", info as c_uint);
        }
    }

    MemoryContextSwitchTo(oldCxt);
    MemoryContextReset(opCtx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_xlog_startup() {
    opCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SP-GiST temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_xlog_cleanup() {
    MemoryContextDelete(opCtx);
    opCtx = null_mut();
}

/*
 * Mask a SpGist page before performing consistency checks on it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_mask(pagedata: *mut c_char, _blkno: BlockNumber) {
    let page: Page = pagedata as Page;
    let pagehdr: PageHeader = page as PageHeader;

    mask_page_lsn_and_checksum(page);

    mask_page_hint_bits(page);

    /*
     * Mask the unused space, but only if the page's pd_lower appears to have
     * been set correctly.
     */
    if (*pagehdr).pd_lower as usize >= SizeOfPageHeaderData {
        mask_unused_space(page);
    }
}
