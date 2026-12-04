/*-------------------------------------------------------------------------
 *
 * generic_xlog.rs
 *	 Implementation of generic xlog records.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/generic_xlog.rs
 *
 * Ported from generic_xlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of, size_of_val};

#[cfg(WAL_DEBUG)]
use pg_sys::libc::memcmp;
use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(GenericXLogStart(_));
pg_check_decl!(GenericXLogRegisterBuffer(_, _, _));
pg_check_decl!(GenericXLogFinish(_));
pg_check_decl!(GenericXLogAbort(_));
pg_check_decl!(generic_redo(_));
pg_check_decl!(generic_mask(_, _));

/*-------------------------------------------------------------------------
 * Internally, a delta between pages consists of a set of fragments.  Each
 * fragment represents changes made in a given region of a page.  A fragment
 * is made up as follows:
 *
 * - offset of page region (OffsetNumber)
 * - length of page region (OffsetNumber)
 * - data - the data to place into the region ('length' number of bytes)
 *
 * Unchanged regions of a page are not represented in its delta.  As a result,
 * a delta can be more compact than the full page image.  But having an
 * unchanged region between two fragments that is smaller than the fragment
 * header (offset+length) does not pay off in terms of the overall size of
 * the delta.  For this reason, we merge adjacent fragments if the unchanged
 * region between them is <= MATCH_THRESHOLD bytes.
 *
 * We do not bother to merge fragments across the "lower" and "upper" parts
 * of a page; it's very seldom the case that pd_lower and pd_upper are within
 * MATCH_THRESHOLD bytes of each other, and handling that infrequent case
 * would complicate and slow down the delta-computation code unduly.
 * Therefore, the worst-case delta size includes two fragment headers plus
 * a full page's worth of data.
 *-------------------------------------------------------------------------
 */
/* #define FRAGMENT_HEADER_SIZE	(2 * sizeof(OffsetNumber)): a size_t */
const FRAGMENT_HEADER_SIZE: Size = 2 * size_of::<OffsetNumber>();
/* #define MATCH_THRESHOLD			FRAGMENT_HEADER_SIZE */
const MATCH_THRESHOLD: Size = FRAGMENT_HEADER_SIZE;
/* #define MAX_DELTA_SIZE			(BLCKSZ + 2 * FRAGMENT_HEADER_SIZE): a size_t */
const MAX_DELTA_SIZE: Size = BLCKSZ as Size + 2 * FRAGMENT_HEADER_SIZE;

/* Struct of generic xlog data for single page */
#[repr(C)]
struct GenericXLogPageData {
    buffer: Buffer,  /* registered buffer */
    flags: c_int,    /* flags for this buffer */
    deltaLen: c_int, /* space consumed in delta field */
    image: *mut c_char, /* copy of page image for modification, do not
                      * do it in-place to have aligned memory chunk */
    delta: [c_char; MAX_DELTA_SIZE], /* delta between page images */
}

/*
 * State of generic xlog record construction.  Must be allocated at an I/O
 * aligned address.
 */
#[repr(C)]
struct GenericXLogState {
    /* Page images (properly aligned, must be first) */
    images: [PGIOAlignedBlock; MAX_GENERIC_XLOG_PAGES as usize],
    /* Info about each page, see above */
    pages: [GenericXLogPageData; MAX_GENERIC_XLOG_PAGES as usize],
    isLogged: bool,
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(MAX_DELTA_SIZE == 8200);
const _: () = assert!(MAX_GENERIC_XLOG_PAGES == 4);
const _: () = assert!(size_of::<GenericXLogPageData>() == 8224);
const _: () = assert!(align_of::<GenericXLogPageData>() == 8);
const _: () = assert!(offset_of!(GenericXLogPageData, buffer) == 0);
const _: () = assert!(offset_of!(GenericXLogPageData, flags) == 4);
const _: () = assert!(offset_of!(GenericXLogPageData, deltaLen) == 8);
const _: () = assert!(offset_of!(GenericXLogPageData, image) == 16);
const _: () = assert!(offset_of!(GenericXLogPageData, delta) == 24);
const _: () = assert!(size_of::<GenericXLogState>() == 69632);
const _: () = assert!(align_of::<GenericXLogState>() == 4096);
const _: () = assert!(offset_of!(GenericXLogState, images) == 0);
const _: () = assert!(offset_of!(GenericXLogState, pages) == 32768);
const _: () = assert!(offset_of!(GenericXLogState, isLogged) == 65664);

/* &state->pages[i] */
#[inline(always)]
unsafe fn pages_at(state: *mut GenericXLogState, i: c_int) -> *mut GenericXLogPageData {
    (&raw mut (*state).pages)
        .cast::<GenericXLogPageData>()
        .offset(i as isize)
}

/*
 * static void writeFragment(GenericXLogPageData *pageData, OffsetNumber offset,
 *						  OffsetNumber length, const char *data);
 * static void computeRegionDelta(GenericXLogPageData *pageData,
 *							   const char *curpage, const char *targetpage,
 *							   int targetStart, int targetEnd,
 *							   int validStart, int validEnd);
 * static void computeDelta(GenericXLogPageData *pageData, Page curpage, Page targetpage);
 * static void applyPageRedo(Page page, const char *delta, Size deltaSize);
 */

/*
 * Write next fragment into pageData's delta.
 *
 * The fragment has the given offset and length, and data points to the
 * actual data (of length length).
 */
unsafe fn writeFragment(
    pageData: *mut GenericXLogPageData,
    offset: OffsetNumber,
    length: OffsetNumber,
    data: *const c_char,
) {
    let mut ptr: *mut c_char = (&raw mut (*pageData).delta)
        .cast::<c_char>()
        .offset((*pageData).deltaLen as isize);

    /* Verify we have enough space */
    /* (computed in size_t: the int deltaLen and the uint16 length are converted) */
    Assert!(
        ((*pageData).deltaLen as Size)
            .wrapping_add(size_of_val(&offset))
            .wrapping_add(size_of_val(&length))
            .wrapping_add(length as Size)
            <= size_of_val(&(*pageData).delta)
    );

    /* Write fragment data */
    memcpy(
        ptr.cast::<c_void>(),
        (&raw const offset).cast::<c_void>(),
        size_of_val(&offset),
    );
    ptr = ptr.add(size_of_val(&offset));
    memcpy(
        ptr.cast::<c_void>(),
        (&raw const length).cast::<c_void>(),
        size_of_val(&length),
    );
    ptr = ptr.add(size_of_val(&length));
    memcpy(ptr.cast::<c_void>(), data.cast::<c_void>(), length as usize);
    ptr = ptr.add(length as usize);

    /* (the ptrdiff_t, at most MAX_DELTA_SIZE, is converted to int) */
    (*pageData).deltaLen = ptr.offset_from((&raw mut (*pageData).delta).cast::<c_char>()) as c_int;
}

/*
 * Compute the XLOG fragments needed to transform a region of curpage into the
 * corresponding region of targetpage, and append them to pageData's delta
 * field.  The region to transform runs from targetStart to targetEnd-1.
 * Bytes in curpage outside the range validStart to validEnd-1 should be
 * considered invalid, and always overwritten with target data.
 *
 * This function is a hot spot, so it's worth being as tense as possible
 * about the data-matching loops.
 */
/*
 * Offsets are ints within a page (0 to BLCKSZ), as every caller passes them;
 * each fragment's offset and length are converted to OffsetNumber (uint16)
 * as the C's call converts them.
 */
unsafe fn computeRegionDelta(
    pageData: *mut GenericXLogPageData,
    curpage: *const c_char,
    targetpage: *const c_char,
    mut targetStart: c_int,
    targetEnd: c_int,
    validStart: c_int,
    validEnd: c_int,
) {
    let mut i: c_int;
    let loopEnd: c_int;
    let mut fragmentBegin: c_int = -1;
    let mut fragmentEnd: c_int = -1;

    /* Deal with any invalid start region by including it in first fragment */
    if validStart > targetStart {
        fragmentBegin = targetStart;
        targetStart = validStart;
    }

    /* We'll deal with any invalid end region after the main loop */
    loopEnd = Min(targetEnd, validEnd);

    /* Examine all the potentially matchable bytes */
    i = targetStart;
    while i < loopEnd {
        if *curpage.offset(i as isize) != *targetpage.offset(i as isize) {
            /* On unmatched byte, start new fragment if not already in one */
            if fragmentBegin < 0 {
                fragmentBegin = i;
            }
            /* Mark unmatched-data endpoint as uncertain */
            fragmentEnd = -1;
            /* Extend the fragment as far as possible in a tight loop */
            i += 1;
            while i < loopEnd && *curpage.offset(i as isize) != *targetpage.offset(i as isize) {
                i += 1;
            }
            if i >= loopEnd {
                break;
            }
        }

        /* Found a matched byte, so remember end of unmatched fragment */
        fragmentEnd = i;

        /*
         * Extend the match as far as possible in a tight loop.  (On typical
         * workloads, this inner loop is the bulk of this function's runtime.)
         */
        i += 1;
        while i < loopEnd && *curpage.offset(i as isize) == *targetpage.offset(i as isize) {
            i += 1;
        }

        /*
         * There are several possible cases at this point:
         *
         * 1. We have no unwritten fragment (fragmentBegin < 0).  There's
         * nothing to write; and it doesn't matter what fragmentEnd is.
         *
         * 2. We found more than MATCH_THRESHOLD consecutive matching bytes.
         * Dump out the unwritten fragment, stopping at fragmentEnd.
         *
         * 3. The match extends to loopEnd.  We'll do nothing here, exit the
         * loop, and then dump the unwritten fragment, after merging it with
         * the invalid end region if any.  If we don't so merge, fragmentEnd
         * establishes how much the final writeFragment call needs to write.
         *
         * 4. We found an unmatched byte before loopEnd.  The loop will repeat
         * and will enter the unmatched-byte stanza above.  So in this case
         * also, it doesn't matter what fragmentEnd is.  The matched bytes
         * will get merged into the continuing unmatched fragment.
         *
         * Only in case 3 do we reach the bottom of the loop with a meaningful
         * fragmentEnd value, which is why it's OK that we unconditionally
         * assign "fragmentEnd = i" above.
         */
        /* (the int difference is converted to size_t for the comparison) */
        if fragmentBegin >= 0 && (i.wrapping_sub(fragmentEnd) as Size) > MATCH_THRESHOLD {
            writeFragment(
                pageData,
                fragmentBegin as OffsetNumber,
                fragmentEnd.wrapping_sub(fragmentBegin) as OffsetNumber,
                targetpage.offset(fragmentBegin as isize),
            );
            fragmentBegin = -1;
            fragmentEnd = -1; /* not really necessary */
        }
    }

    /* Deal with any invalid end region by including it in final fragment */
    if loopEnd < targetEnd {
        if fragmentBegin < 0 {
            fragmentBegin = loopEnd;
        }
        fragmentEnd = targetEnd;
    }

    /* Write final fragment if any */
    if fragmentBegin >= 0 {
        if fragmentEnd < 0 {
            fragmentEnd = targetEnd;
        }
        writeFragment(
            pageData,
            fragmentBegin as OffsetNumber,
            fragmentEnd.wrapping_sub(fragmentBegin) as OffsetNumber,
            targetpage.offset(fragmentBegin as isize),
        );
    }
}

/*
 * Compute the XLOG delta record needed to transform curpage into targetpage,
 * and store it in pageData's delta field.
 */
unsafe fn computeDelta(pageData: *mut GenericXLogPageData, curpage: Page, targetpage: Page) {
    pg_func!(computeDelta);
    /* (each uint16 LocationIndex is converted to int) */
    let targetLower: c_int = (*(targetpage as PageHeader)).pd_lower as c_int;
    let targetUpper: c_int = (*(targetpage as PageHeader)).pd_upper as c_int;
    let curLower: c_int = (*(curpage as PageHeader)).pd_lower as c_int;
    let curUpper: c_int = (*(curpage as PageHeader)).pd_upper as c_int;

    (*pageData).deltaLen = 0;

    /* Compute delta records for lower part of page ... */
    computeRegionDelta(pageData, curpage, targetpage, 0, targetLower, 0, curLower);
    /* ... and for upper part, ignoring what's between */
    computeRegionDelta(
        pageData,
        curpage,
        targetpage,
        targetUpper,
        BLCKSZ,
        curUpper,
        BLCKSZ,
    );

    /*
     * If xlog debug is enabled, then check produced delta.  Result of delta
     * application to curpage should be equivalent to targetpage.
     */
    #[cfg(WAL_DEBUG)]
    {
        if XLOG_DEBUG {
            let mut tmp: PGAlignedBlock = core::mem::zeroed(); /* uninitialized in the C */

            memcpy(
                (&raw mut tmp.data).cast::<c_void>(),
                curpage.cast::<c_void>(),
                BLCKSZ as usize,
            );
            applyPageRedo(
                (&raw mut tmp.data).cast::<c_char>(),
                (&raw const (*pageData).delta).cast::<c_char>(),
                (*pageData).deltaLen as Size,
            );
            if memcmp(
                (&raw const tmp.data).cast::<c_void>(),
                targetpage.cast::<c_void>(),
                targetLower as usize,
            ) != 0
                || memcmp(
                    (&raw const tmp.data)
                        .cast::<c_char>()
                        .offset(targetUpper as isize)
                        .cast::<c_void>(),
                    targetpage.offset(targetUpper as isize).cast::<c_void>(),
                    (BLCKSZ - targetUpper) as usize,
                ) != 0
            {
                elog!(ERROR, "result of generic xlog apply does not match");
            }
        }
    }
}

/*
 * Start new generic xlog record for modifications to specified relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GenericXLogStart(relation: Relation) -> *mut pg_sys::GenericXLogState {
    let state: *mut GenericXLogState;
    let mut i: c_int;

    state = palloc_aligned(size_of::<GenericXLogState>(), PG_IO_ALIGN_SIZE as Size, 0)
        as *mut GenericXLogState;
    (*state).isLogged = RelationNeedsWAL(relation);

    i = 0;
    while i < MAX_GENERIC_XLOG_PAGES {
        (*pages_at(state, i)).image = (&raw mut (*(&raw mut (*state).images)
            .cast::<PGIOAlignedBlock>()
            .offset(i as isize))
        .data)
            .cast::<c_char>();
        (*pages_at(state, i)).buffer = InvalidBuffer;
        i += 1;
    }

    state.cast::<pg_sys::GenericXLogState>()
}

/*
 * Register new buffer for generic xlog record.
 *
 * Returns pointer to the page's image in the GenericXLogState, which
 * is what the caller should modify.
 *
 * If the buffer is already registered, just return its existing entry.
 * (It's not very clear what to do with the flags in such a case, but
 * for now we stay with the original flags.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GenericXLogRegisterBuffer(
    state: *mut pg_sys::GenericXLogState,
    buffer: Buffer,
    flags: c_int,
) -> Page {
    pg_func!(GenericXLogRegisterBuffer);
    let state: *mut GenericXLogState = state.cast::<GenericXLogState>();
    let mut block_id: c_int;

    /* Search array for existing entry or first unused slot */
    block_id = 0;
    while block_id < MAX_GENERIC_XLOG_PAGES {
        let page: *mut GenericXLogPageData = pages_at(state, block_id);

        if BufferIsInvalid((*page).buffer) {
            /* Empty slot, so use it (there cannot be a match later) */
            (*page).buffer = buffer;
            (*page).flags = flags;
            memcpy(
                (*page).image.cast::<c_void>(),
                BufferGetPage(buffer).cast::<c_void>(),
                BLCKSZ as usize,
            );
            return (*page).image as Page;
        } else if (*page).buffer == buffer {
            /*
             * Buffer is already registered.  Just return the image, which is
             * already prepared.
             */
            return (*page).image as Page;
        }
        block_id += 1;
    }

    elog!(
        ERROR,
        "maximum number %d of generic xlog buffers is exceeded",
        MAX_GENERIC_XLOG_PAGES
    );
    /* keep compiler quiet */
    /* return NULL; */
}

/*
 * Apply changes represented by GenericXLogState to the actual buffers,
 * and emit a generic xlog record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GenericXLogFinish(state: *mut pg_sys::GenericXLogState) -> XLogRecPtr {
    let state: *mut GenericXLogState = state.cast::<GenericXLogState>();
    let lsn: XLogRecPtr;
    let mut i: c_int;

    if (*state).isLogged {
        /* Logged relation: make xlog record in critical section. */
        XLogBeginInsert();

        START_CRIT_SECTION();

        /*
         * Compute deltas if necessary, write changes to buffers, mark buffers
         * dirty, and register changes.
         */
        i = 0;
        while i < MAX_GENERIC_XLOG_PAGES {
            let pageData: *mut GenericXLogPageData = pages_at(state, i);
            let page: Page;
            let pageHeader: PageHeader;

            if BufferIsInvalid((*pageData).buffer) {
                i += 1;
                continue;
            }

            page = BufferGetPage((*pageData).buffer);
            pageHeader = (*pageData).image as PageHeader;

            /*
             * Compute delta while we still have both the unmodified page and
             * the new image. Not needed if we are logging the full image.
             */
            if ((*pageData).flags & GENERIC_XLOG_FULL_IMAGE) == 0 {
                computeDelta(pageData, page, (*pageData).image as Page);
            }

            /*
             * Apply the image, being careful to zero the "hole" between
             * pd_lower and pd_upper in order to avoid divergence between
             * actual page state and what replay would produce.
             */
            /*
             * (the uint16 fields are promoted to int; each int length is
             * converted to size_t, as the C's calls convert it)
             */
            memcpy(
                page.cast::<c_void>(),
                (*pageData).image.cast::<c_void>(),
                (*pageHeader).pd_lower as usize,
            );
            memset(
                page.offset((*pageHeader).pd_lower as isize)
                    .cast::<c_void>(),
                0,
                ((*pageHeader).pd_upper as c_int).wrapping_sub((*pageHeader).pd_lower as c_int)
                    as usize,
            );
            memcpy(
                page.offset((*pageHeader).pd_upper as isize)
                    .cast::<c_void>(),
                (*pageData)
                    .image
                    .offset((*pageHeader).pd_upper as isize)
                    .cast::<c_void>(),
                BLCKSZ.wrapping_sub((*pageHeader).pd_upper as c_int) as usize,
            );

            MarkBufferDirty((*pageData).buffer);

            if ((*pageData).flags & GENERIC_XLOG_FULL_IMAGE) != 0 {
                /* (the int block id, below 4, and the int flags are converted to uint8) */
                XLogRegisterBuffer(
                    i as uint8,
                    (*pageData).buffer,
                    (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8,
                );
            } else {
                XLogRegisterBuffer(i as uint8, (*pageData).buffer, REGBUF_STANDARD as uint8);
                /* (the int deltaLen is converted to the uint32 parameter) */
                XLogRegisterBufData(
                    i as uint8,
                    (&raw const (*pageData).delta).cast::<c_void>(),
                    (*pageData).deltaLen as uint32,
                );
            }
            i += 1;
        }

        /* Insert xlog record */
        lsn = XLogInsert(RM_GENERIC_ID as RmgrId, 0);

        /* Set LSN */
        i = 0;
        while i < MAX_GENERIC_XLOG_PAGES {
            let pageData: *mut GenericXLogPageData = pages_at(state, i);

            if BufferIsInvalid((*pageData).buffer) {
                i += 1;
                continue;
            }
            PageSetLSN(BufferGetPage((*pageData).buffer), lsn);
            i += 1;
        }
        END_CRIT_SECTION();
    } else {
        /* Unlogged relation: skip xlog-related stuff */
        START_CRIT_SECTION();
        i = 0;
        while i < MAX_GENERIC_XLOG_PAGES {
            let pageData: *mut GenericXLogPageData = pages_at(state, i);

            if BufferIsInvalid((*pageData).buffer) {
                i += 1;
                continue;
            }
            memcpy(
                BufferGetPage((*pageData).buffer).cast::<c_void>(),
                (*pageData).image.cast::<c_void>(),
                BLCKSZ as usize,
            );
            /* We don't worry about zeroing the "hole" in this case */
            MarkBufferDirty((*pageData).buffer);
            i += 1;
        }
        END_CRIT_SECTION();
        /* We don't have a LSN to return, in this case */
        lsn = InvalidXLogRecPtr as XLogRecPtr;
    }

    pfree(state.cast::<c_void>());

    lsn
}

/*
 * Abort generic xlog record construction.  No changes are applied to buffers.
 *
 * Note: caller is responsible for releasing locks/pins on buffers, if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GenericXLogAbort(state: *mut pg_sys::GenericXLogState) {
    pfree(state.cast::<c_void>());
}

/*
 * Apply delta to given page image.
 */
unsafe fn applyPageRedo(page: Page, delta: *const c_char, deltaSize: Size) {
    let mut ptr: *const c_char = delta;
    let end: *const c_char = delta.add(deltaSize);

    while ptr < end {
        let mut offset: OffsetNumber = 0; /* uninitialized in the C */
        let mut length: OffsetNumber = 0; /* uninitialized in the C */

        memcpy(
            (&raw mut offset).cast::<c_void>(),
            ptr.cast::<c_void>(),
            size_of_val(&offset),
        );
        ptr = ptr.add(size_of_val(&offset));
        memcpy(
            (&raw mut length).cast::<c_void>(),
            ptr.cast::<c_void>(),
            size_of_val(&length),
        );
        ptr = ptr.add(size_of_val(&length));

        memcpy(
            page.add(offset as usize).cast::<c_void>(),
            ptr.cast::<c_void>(),
            length as usize,
        );

        ptr = ptr.add(length as usize);
    }
}

/*
 * Redo function for generic xlog record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generic_redo(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    /* uninitialized in the C */
    let mut buffers: [Buffer; MAX_GENERIC_XLOG_PAGES as usize] =
        [0; MAX_GENERIC_XLOG_PAGES as usize];
    let mut block_id: uint8;

    /* Protect limited size of buffers[] array */
    Assert!(XLogRecMaxBlockId(record) < MAX_GENERIC_XLOG_PAGES);

    /* Iterate over blocks */
    /* (buffers[block_id] is reached through a pointer, unchecked, as in the C) */
    block_id = 0;
    while (block_id as c_int) <= XLogRecMaxBlockId(record) {
        let action: XLogRedoAction;

        if !XLogRecHasBlockRef(record, block_id as c_int) {
            *buffers.as_mut_ptr().add(block_id as usize) = InvalidBuffer;
            block_id += 1;
            continue;
        }

        action = XLogReadBufferForRedo(
            record,
            block_id,
            buffers.as_mut_ptr().add(block_id as usize),
        );

        /* Apply redo to given block if needed */
        if action == BLK_NEEDS_REDO {
            let page: Page;
            let pageHeader: PageHeader;
            let blockDelta: *mut c_char;
            let mut blockDeltaSize: Size = 0; /* uninitialized in the C; set by the callee */

            page = BufferGetPage(*buffers.as_ptr().add(block_id as usize));
            blockDelta = XLogRecGetBlockData(record, block_id, &raw mut blockDeltaSize);
            applyPageRedo(page, blockDelta, blockDeltaSize);

            /*
             * Since the delta contains no information about what's in the
             * "hole" between pd_lower and pd_upper, set that to zero to
             * ensure we produce the same page state that application of the
             * logged action by GenericXLogFinish did.
             */
            pageHeader = page as PageHeader;
            /* (the uint16 fields are promoted to int; the int length is converted to size_t) */
            memset(
                page.offset((*pageHeader).pd_lower as isize)
                    .cast::<c_void>(),
                0,
                ((*pageHeader).pd_upper as c_int).wrapping_sub((*pageHeader).pd_lower as c_int)
                    as usize,
            );

            PageSetLSN(page, lsn);
            MarkBufferDirty(*buffers.as_ptr().add(block_id as usize));
        }
        block_id += 1;
    }

    /* Changes are done: unlock and release all buffers */
    block_id = 0;
    while (block_id as c_int) <= XLogRecMaxBlockId(record) {
        if BufferIsValid(*buffers.as_ptr().add(block_id as usize)) {
            UnlockReleaseBuffer(*buffers.as_ptr().add(block_id as usize));
        }
        block_id += 1;
    }
}

/*
 * Mask a generic page before performing consistency checks on it.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn generic_mask(page: *mut c_char, blkno: BlockNumber) {
    mask_page_lsn_and_checksum(page);

    mask_unused_space(page);
}
