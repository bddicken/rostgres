/*-------------------------------------------------------------------------
 *
 * bufpage.rs
 *	  POSTGRES standard buffer page code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/page/bufpage.rs
 *
 * Ported from bufpage.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};

use pg_sys::libc::{memcpy, memmove, memset};
use pg_sys::*;

pg_check_decl!(PageInit(_, _, _));
pg_check_decl!(PageIsVerified(_, _, _, _));
pg_check_decl!(PageAddItemExtended(_, _, _, _, _));
pg_check_decl!(PageGetTempPage(_));
pg_check_decl!(PageGetTempPageCopy(_));
pg_check_decl!(PageGetTempPageCopySpecial(_));
pg_check_decl!(PageRestoreTempPage(_, _));
pg_check_decl!(PageRepairFragmentation(_));
pg_check_decl!(PageTruncateLinePointerArray(_));
pg_check_decl!(PageGetFreeSpace(_));
pg_check_decl!(PageGetFreeSpaceForMultipleTuples(_, _));
pg_check_decl!(PageGetExactFreeSpace(_));
pg_check_decl!(PageGetHeapFreeSpace(_));
pg_check_decl!(PageIndexTupleDelete(_, _));
pg_check_decl!(PageIndexMultiDelete(_, _, _));
pg_check_decl!(PageIndexTupleDeleteNoCompact(_, _));
pg_check_decl!(PageIndexTupleOverwrite(_, _, _, _));
pg_check_decl!(PageSetChecksum(_, _));

/* GUC variable */
#[unsafe(no_mangle)]
pub static mut ignore_checksum_failure: bool = false;

/* the variable has the type storage/bufpage.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::ignore_checksum_failure,
            &raw mut ignore_checksum_failure,
        ];
    }
};

/* ----------------------------------------------------------------
 *						Page support functions
 * ----------------------------------------------------------------
 */

/*
 * PageInit
 *		Initializes the contents of a page.
 *		Note that we don't calculate an initial checksum here; that's not done
 *		until it's time to write.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageInit(page: Page, pageSize: Size, mut specialSize: Size) {
    let p: PageHeader = page as PageHeader;

    specialSize = MAXALIGN(specialSize);

    Assert!(pageSize == BLCKSZ as Size);
    Assert!(pageSize > specialSize.wrapping_add(SizeOfPageHeaderData));

    /* Make sure all fields of page are zero, as well as unused space */
    MemSet(p, 0, pageSize);

    (*p).pd_flags = 0;
    (*p).pd_lower = SizeOfPageHeaderData as LocationIndex;
    (*p).pd_upper = pageSize.wrapping_sub(specialSize) as LocationIndex;
    (*p).pd_special = pageSize.wrapping_sub(specialSize) as LocationIndex;
    PageSetPageSizeAndVersion(page, pageSize, PG_PAGE_LAYOUT_VERSION as uint8);
    /* p->pd_prune_xid = InvalidTransactionId;		done by above MemSet */
}

/*
 * PageIsVerified
 *		Check that the page header and checksum (if any) appear valid.
 *
 * This is called when a page has just been read in from disk.  The idea is
 * to cheaply detect trashed pages before we go nuts following bogus line
 * pointers, testing invalid transaction identifiers, etc.
 *
 * It turns out to be necessary to allow zeroed pages here too.  Even though
 * this routine is *not* called when deliberately adding a page to a relation,
 * there are scenarios in which a zeroed page might be found in a table.
 * (Example: a backend extends a relation, then crashes before it can write
 * any WAL entry about the new page.  The kernel will already have the
 * zeroed page in the file, and it will stay that way after restart.)  So we
 * allow zeroed pages here, and are careful that the page access macros
 * treat such a page as empty and without free space.  Eventually, VACUUM
 * will clean up such a page and make it usable.
 *
 * If flag PIV_LOG_WARNING/PIV_LOG_LOG is set, a WARNING/LOG message is logged
 * in the event of a checksum failure.
 *
 * If flag PIV_IGNORE_CHECKSUM_FAILURE is set, checksum failures will cause a
 * message about the failure to be emitted, but will not cause
 * PageIsVerified() to return false.
 *
 * To allow the caller to report statistics about checksum failures,
 * *checksum_failure_p can be passed in. Note that there may be checksum
 * failures even if this function returns true, due to
 * PIV_IGNORE_CHECKSUM_FAILURE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageIsVerified(
    page: *mut PageData,
    blkno: BlockNumber,
    flags: c_int,
    checksum_failure_p: *mut bool,
) -> bool {
    pg_func!(PageIsVerified);
    let p: *const PageHeaderData = page as *const PageHeaderData;
    /* size_t *pagebytes */
    let pagebytes: *mut usize;
    let mut checksum_failure: bool = false;
    let mut header_sane: bool = false;
    let mut checksum: uint16 = 0;

    if !checksum_failure_p.is_null() {
        *checksum_failure_p = false;
    }

    /*
     * Don't verify page data unless the page passes basic non-zero test
     */
    if !PageIsNew(page) {
        if DataChecksumsEnabled() {
            checksum = pg_checksum_page(page, blkno);

            if checksum != (*p).pd_checksum {
                checksum_failure = true;
                if !checksum_failure_p.is_null() {
                    *checksum_failure_p = true;
                }
            }
        }

        /*
         * The following checks don't prove the header is correct, only that
         * it looks sane enough to allow into the buffer pool. Later usage of
         * the block can still reveal problems, which is why we offer the
         * checksum option.
         */
        /*
         * The uint16 fields are promoted to int; pd_special is converted to
         * uintptr_t for the comparison with MAXALIGN's result.
         */
        if ((*p).pd_flags as c_int & !PD_VALID_FLAG_BITS) == 0
            && (*p).pd_lower as c_int <= (*p).pd_upper as c_int
            && (*p).pd_upper as c_int <= (*p).pd_special as c_int
            && (*p).pd_special as c_int <= BLCKSZ
            && (*p).pd_special as usize == MAXALIGN((*p).pd_special as usize)
        {
            header_sane = true;
        }

        if header_sane && !checksum_failure {
            return true;
        }
    }

    /* Check all-zeroes case */
    pagebytes = page as *mut usize;

    if pg_memory_is_all_zeros(pagebytes, BLCKSZ as usize) {
        return true;
    }

    /*
     * Throw a WARNING/LOG, as instructed by PIV_LOG_*, if the checksum fails,
     * but only after we've checked for the all-zeroes case.
     */
    if checksum_failure {
        if (flags & (PIV_LOG_WARNING | PIV_LOG_LOG)) != 0 {
            ereport!(
                if (flags & PIV_LOG_WARNING) != 0 {
                    WARNING
                } else {
                    LOG
                },
                errcode(ERRCODE_DATA_CORRUPTED),
                if (flags & PIV_ZERO_BUFFERS_ON_ERROR) != 0 {
                    errmsg!(
                        "page verification failed, calculated checksum %u but expected %u, buffer will be zeroed",
                        checksum as c_uint,
                        (*p).pd_checksum as c_uint
                    )
                } else {
                    errmsg!(
                        "page verification failed, calculated checksum %u but expected %u",
                        checksum as c_uint,
                        (*p).pd_checksum as c_uint
                    )
                }
            );
        }

        if header_sane && (flags & PIV_IGNORE_CHECKSUM_FAILURE) != 0 {
            return true;
        }
    }

    false
}

/*
 *	PageAddItemExtended
 *
 *	Add an item to a page.  Return value is the offset at which it was
 *	inserted, or InvalidOffsetNumber if the item is not inserted for any
 *	reason.  A WARNING is issued indicating the reason for the refusal.
 *
 *	offsetNumber must be either InvalidOffsetNumber to specify finding a
 *	free line pointer, or a value between FirstOffsetNumber and one past
 *	the last existing item, to specify using that particular line pointer.
 *
 *	If offsetNumber is valid and flag PAI_OVERWRITE is set, we just store
 *	the item at the specified offsetNumber, which must be either a
 *	currently-unused line pointer, or one past the last existing item.
 *
 *	If offsetNumber is valid and flag PAI_OVERWRITE is not set, insert
 *	the item at the specified offsetNumber, moving existing items later
 *	in the array to make room.
 *
 *	If offsetNumber is not valid, then assign a slot by finding the first
 *	one that is both unused and deallocated.
 *
 *	If flag PAI_IS_HEAP is set, we enforce that there can't be more than
 *	MaxHeapTuplesPerPage line pointers on the page.
 *
 *	!!! EREPORT(ERROR) IS DISALLOWED HERE !!!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageAddItemExtended(
    page: Page,
    item: *const c_void,
    size: Size,
    mut offsetNumber: OffsetNumber,
    flags: c_int,
) -> OffsetNumber {
    pg_func!(PageAddItemExtended);
    let phdr: PageHeader = page as PageHeader;
    let alignedSize: Size;
    let lower: c_int;
    let upper: c_int;
    let mut itemId: ItemId;
    let limit: OffsetNumber;
    let mut needshuffle: bool = false;

    /*
     * Be wary about corrupted page pointers
     */
    /* pd_lower is converted to size_t for the first comparison */
    if ((*phdr).pd_lower as usize) < SizeOfPageHeaderData
        || (*phdr).pd_lower as c_int > (*phdr).pd_upper as c_int
        || (*phdr).pd_upper as c_int > (*phdr).pd_special as c_int
        || (*phdr).pd_special as c_int > BLCKSZ
    {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted page pointers: lower = %u, upper = %u, special = %u",
                (*phdr).pd_lower as c_uint,
                (*phdr).pd_upper as c_uint,
                (*phdr).pd_special as c_uint
            )
        );
    }

    /*
     * Select offsetNumber to place the new item at
     */
    limit = OffsetNumberNext(PageGetMaxOffsetNumber(page));

    /* was offsetNumber passed in? */
    if OffsetNumberIsValid(offsetNumber) {
        /* yes, check it */
        if (flags & PAI_OVERWRITE) != 0 {
            if offsetNumber < limit {
                itemId = PageGetItemId(page, offsetNumber);
                if ItemIdIsUsed(itemId) || ItemIdHasStorage(itemId) {
                    elog!(WARNING, "will not overwrite a used ItemId");
                    return InvalidOffsetNumber;
                }
            }
        } else {
            if offsetNumber < limit {
                needshuffle = true; /* need to move existing linp's */
            }
        }
    } else {
        /* offsetNumber was not passed in, so find a free slot */
        /* if no free slot, we'll put it at limit (1st open slot) */
        if PageHasFreeLinePointers(page) {
            /*
             * Scan line pointer array to locate a "recyclable" (unused)
             * ItemId.
             *
             * Always use earlier items first.  PageTruncateLinePointerArray
             * can only truncate unused items when they appear as a contiguous
             * group at the end of the line pointer array.
             */
            offsetNumber = FirstOffsetNumber;
            while offsetNumber < limit
            /* limit is maxoff+1 */
            {
                itemId = PageGetItemId(page, offsetNumber);

                /*
                 * We check for no storage as well, just to be paranoid;
                 * unused items should never have storage.  Assert() that the
                 * invariant is respected too.
                 */
                Assert!(ItemIdIsUsed(itemId) || !ItemIdHasStorage(itemId));

                if !ItemIdIsUsed(itemId) && !ItemIdHasStorage(itemId) {
                    break;
                }
                /* offsetNumber < limit, a uint16: cannot wrap */
                offsetNumber += 1;
            }
            if offsetNumber >= limit {
                /* the hint is wrong, so reset it */
                PageClearHasFreeLinePointers(page);
            }
        } else {
            /* don't bother searching if hint says there's no free slot */
            offsetNumber = limit;
        }
    }

    /* Reject placing items beyond the first unused line pointer */
    if offsetNumber > limit {
        elog!(WARNING, "specified item offset is too large");
        return InvalidOffsetNumber;
    }

    /* Reject placing items beyond heap boundary, if heap */
    if (flags & PAI_IS_HEAP) != 0 && offsetNumber as c_int > MaxHeapTuplesPerPage {
        elog!(
            WARNING,
            "can't put more than MaxHeapTuplesPerPage items in a heap page"
        );
        return InvalidOffsetNumber;
    }

    /*
     * Compute new lower and upper pointers for page, see if it'll fit.
     *
     * Note: do arithmetic as signed ints, to avoid mistakes if, say,
     * alignedSize > pd_upper.
     */
    if offsetNumber == limit || needshuffle {
        /* computed in size_t, from a uint16: cannot wrap */
        lower = ((*phdr).pd_lower as usize + size_of::<ItemIdData>()) as c_int;
    } else {
        lower = (*phdr).pd_lower as c_int;
    }

    alignedSize = MAXALIGN(size);

    upper = ((*phdr).pd_upper as c_int).wrapping_sub(alignedSize as c_int);

    if lower > upper {
        return InvalidOffsetNumber;
    }

    /*
     * OK to insert the item.  First, shuffle the existing pointers if needed.
     */
    itemId = PageGetItemId(page, offsetNumber);

    if needshuffle {
        /* (limit - offsetNumber) is an int, converted to size_t */
        memmove(
            itemId.wrapping_add(1) as *mut c_void,
            itemId as *const c_void,
            ((limit as c_int - offsetNumber as c_int) as usize)
                .wrapping_mul(size_of::<ItemIdData>()),
        );
    }

    /* set the line pointer */
    ItemIdSetNormal(itemId, upper as c_uint, size as c_uint);

    /*
     * Items normally contain no uninitialized bytes.  Core bufpage consumers
     * conform, but this is not a necessary coding rule; a new index AM could
     * opt to depart from it.  However, data type input functions and other
     * C-language functions that synthesize datums should initialize all
     * bytes; datumIsEqual() relies on this.  Testing here, along with the
     * similar check in printtup(), helps to catch such mistakes.
     *
     * Values of the "name" type retrieved via index-only scans may contain
     * uninitialized bytes; see comment in btrescan().  Valgrind will report
     * this as an error, but it is safe to ignore.
     */
    VALGRIND_CHECK_MEM_IS_DEFINED(item, size);

    /* copy the item's data onto the page */
    memcpy(
        (page as *mut c_char).wrapping_offset(upper as isize) as *mut c_void,
        item,
        size,
    );

    /* adjust page header */
    (*phdr).pd_lower = lower as LocationIndex;
    (*phdr).pd_upper = upper as LocationIndex;

    offsetNumber
}

/*
 * PageGetTempPage
 *		Get a temporary page in local memory for special processing.
 *		The returned page is not initialized at all; caller must do that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetTempPage(page: *const PageData) -> Page {
    let pageSize: Size;
    let temp: Page;

    pageSize = PageGetPageSize(page);
    temp = palloc(pageSize) as Page;

    temp
}

/*
 * PageGetTempPageCopy
 *		Get a temporary page in local memory for special processing.
 *		The page is initialized by copying the contents of the given page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetTempPageCopy(page: *const PageData) -> Page {
    let pageSize: Size;
    let temp: Page;

    pageSize = PageGetPageSize(page);
    temp = palloc(pageSize) as Page;

    memcpy(temp as *mut c_void, page as *const c_void, pageSize);

    temp
}

/*
 * PageGetTempPageCopySpecial
 *		Get a temporary page in local memory for special processing.
 *		The page is PageInit'd with the same special-space size as the
 *		given page, and the special space is copied from the given page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetTempPageCopySpecial(page: *const PageData) -> Page {
    let pageSize: Size;
    let temp: Page;

    pageSize = PageGetPageSize(page);
    temp = palloc(pageSize) as Page;

    PageInit(temp, pageSize, PageGetSpecialSize(page) as Size);
    memcpy(
        PageGetSpecialPointer(temp) as *mut c_void,
        PageGetSpecialPointer(page as Page) as *const c_void,
        PageGetSpecialSize(page) as usize,
    );

    temp
}

/*
 * PageRestoreTempPage
 *		Copy temporary page back to permanent page after special processing
 *		and release the temporary page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageRestoreTempPage(tempPage: Page, oldPage: Page) {
    let pageSize: Size;

    pageSize = PageGetPageSize(tempPage);
    memcpy(oldPage as *mut c_void, tempPage as *const c_void, pageSize);

    pfree(tempPage as *mut c_void);
}

/*
 * Tuple defrag support for PageRepairFragmentation and PageIndexMultiDelete
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct itemIdCompactData {
    offsetindex: uint16, /* linp array index */
    itemoff: int16,      /* page offset of item data */
    alignedlen: uint16,  /* MAXALIGN(item data len) */
}
type itemIdCompact = *mut itemIdCompactData;

/* size and offsets of the struct, as the C compiler lays it out */
const _: () = {
    assert!(size_of::<itemIdCompactData>() == 6);
    assert!(core::mem::align_of::<itemIdCompactData>() == 2);
    assert!(offset_of!(itemIdCompactData, offsetindex) == 0);
    assert!(offset_of!(itemIdCompactData, itemoff) == 2);
    assert!(offset_of!(itemIdCompactData, alignedlen) == 4);
};

/*
 * After removing or marking some line pointers unused, move the tuples to
 * remove the gaps caused by the removed items and reorder them back into
 * reverse line pointer order in the page.
 *
 * This function can often be fairly hot, so it pays to take some measures to
 * make it as optimal as possible.
 *
 * Callers may pass 'presorted' as true if the 'itemidbase' array is sorted in
 * descending order of itemoff.  When this is true we can just memmove()
 * tuples towards the end of the page.  This is quite a common case as it's
 * the order that tuples are initially inserted into pages.  When we call this
 * function to defragment the tuples in the page then any new line pointers
 * added to the page will keep that presorted order, so hitting this case is
 * still very common for tables that are commonly updated.
 *
 * When the 'itemidbase' array is not presorted then we're unable to just
 * memmove() tuples around freely.  Doing so could cause us to overwrite the
 * memory belonging to a tuple we've not moved yet.  In this case, we copy all
 * the tuples that need to be moved into a temporary buffer.  We can then
 * simply memcpy() out of that temp buffer back into the page at the correct
 * location.  Tuples are copied back into the page in the same order as the
 * 'itemidbase' array, so we end up reordering the tuples back into reverse
 * line pointer order.  This will increase the chances of hitting the
 * presorted case the next time around.
 *
 * Callers must ensure that nitems is > 0
 */
/*
 * The Offset values below are ints; itemoff (int16) and alignedlen (uint16)
 * are promoted to int.  Every value lies between pd_lower and pd_special,
 * which the callers have checked, so the int arithmetic is written with
 * wrapping operators only where the C's int would be converted to size_t.
 */
unsafe fn compactify_tuples(itemidbase: itemIdCompact, nitems: c_int, page: Page, presorted: bool) {
    let phdr: PageHeader = page as PageHeader;
    let mut upper: Offset;
    let mut copy_tail: Offset;
    let mut copy_head: Offset;
    let mut itemidptr: itemIdCompact;
    let mut i: c_int;

    /* Code within will not work correctly if nitems == 0 */
    Assert!(nitems > 0);

    if presorted {
        if ASSERT_CHECKING {
            /*
             * Verify we've not gotten any new callers that are incorrectly
             * passing a true presorted value.
             */
            let mut lastoff: Offset = (*phdr).pd_special as Offset;

            i = 0;
            while i < nitems {
                itemidptr = itemidbase.add(i as usize);

                Assert!(lastoff > (*itemidptr).itemoff as Offset);

                lastoff = (*itemidptr).itemoff as Offset;
                i += 1;
            }
        } /* USE_ASSERT_CHECKING */

        /*
         * 'itemidbase' is already in the optimal order, i.e, lower item
         * pointers have a higher offset.  This allows us to memmove() the
         * tuples up to the end of the page without having to worry about
         * overwriting other tuples that have not been moved yet.
         *
         * There's a good chance that there are tuples already right at the
         * end of the page that we can simply skip over because they're
         * already in the correct location within the page.  We'll do that
         * first...
         */
        upper = (*phdr).pd_special as Offset;
        i = 0;
        loop {
            itemidptr = itemidbase.add(i as usize);
            if upper != (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int {
                break;
            }
            upper = upper.wrapping_sub((*itemidptr).alignedlen as c_int);

            i += 1;
            if !(i < nitems) {
                break;
            }
        }

        /*
         * Now that we've found the first tuple that needs to be moved, we can
         * do the tuple compactification.  We try and make the least number of
         * memmove() calls and only call memmove() when there's a gap.  When
         * we see a gap we just move all tuples after the gap up until the
         * point of the last move operation.
         */
        copy_head = (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int;
        copy_tail = copy_head;
        while i < nitems {
            let lp: ItemId;

            itemidptr = itemidbase.add(i as usize);
            lp = PageGetItemId(
                page,
                ((*itemidptr).offsetindex as c_int + 1) as OffsetNumber,
            );

            if copy_head != (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int {
                memmove(
                    (page as *mut c_char).wrapping_offset(upper as isize) as *mut c_void,
                    page.wrapping_offset(copy_head as isize) as *const c_void,
                    copy_tail.wrapping_sub(copy_head) as usize,
                );

                /*
                 * We've now moved all tuples already seen, but not the
                 * current tuple, so we set the copy_tail to the end of this
                 * tuple so it can be moved in another iteration of the loop.
                 */
                copy_tail = (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int;
            }
            /* shift the target offset down by the length of this tuple */
            upper = upper.wrapping_sub((*itemidptr).alignedlen as c_int);
            /* point the copy_head to the start of this tuple */
            copy_head = (*itemidptr).itemoff as c_int;

            /* update the line pointer to reference the new offset */
            /* lp->lp_off = upper; */
            ItemIdData::set_lp_off_raw(lp, upper as c_uint);
            i += 1;
        }

        /* move the remaining tuples. */
        memmove(
            (page as *mut c_char).wrapping_offset(upper as isize) as *mut c_void,
            page.wrapping_offset(copy_head as isize) as *const c_void,
            copy_tail.wrapping_sub(copy_head) as usize,
        );
    } else {
        let mut scratch: MaybeUninit<PGAlignedBlock> = MaybeUninit::uninit();
        let scratchptr: *mut c_char = (&raw mut (*scratch.as_mut_ptr()).data).cast::<c_char>();

        /*
         * Non-presorted case:  The tuples in the itemidbase array may be in
         * any order.  So, in order to move these to the end of the page we
         * must make a temp copy of each tuple that needs to be moved before
         * we copy them back into the page at the new offset.
         *
         * If a large percentage of tuples have been pruned (>75%) then we'll
         * copy these into the temp buffer tuple-by-tuple, otherwise, we'll
         * just do a single memcpy() for all tuples that need to be moved.
         * When so many tuples have been removed there's likely to be a lot of
         * gaps and it's unlikely that many non-movable tuples remain at the
         * end of the page.
         */
        if nitems < PageGetMaxOffsetNumber(page) as c_int / 4 {
            i = 0;
            loop {
                itemidptr = itemidbase.add(i as usize);
                memcpy(
                    scratchptr.wrapping_offset((*itemidptr).itemoff as isize) as *mut c_void,
                    page.wrapping_offset((*itemidptr).itemoff as isize) as *const c_void,
                    (*itemidptr).alignedlen as usize,
                );
                i += 1;
                if !(i < nitems) {
                    break;
                }
            }

            /* Set things up for the compactification code below */
            i = 0;
            itemidptr = itemidbase;
            upper = (*phdr).pd_special as Offset;
        } else {
            upper = (*phdr).pd_special as Offset;

            /*
             * Many tuples are likely to already be in the correct location.
             * There's no need to copy these into the temp buffer.  Instead
             * we'll just skip forward in the itemidbase array to the position
             * that we do need to move tuples from so that the code below just
             * leaves these ones alone.
             */
            i = 0;
            loop {
                itemidptr = itemidbase.add(i as usize);
                if upper != (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int {
                    break;
                }
                upper = upper.wrapping_sub((*itemidptr).alignedlen as c_int);

                i += 1;
                if !(i < nitems) {
                    break;
                }
            }

            /* Copy all tuples that need to be moved into the temp buffer */
            /* upper - pd_upper is an int, converted to size_t */
            memcpy(
                scratchptr.add((*phdr).pd_upper as usize) as *mut c_void,
                page.add((*phdr).pd_upper as usize) as *const c_void,
                upper.wrapping_sub((*phdr).pd_upper as c_int) as usize,
            );
        }

        /*
         * Do the tuple compactification.  itemidptr is already pointing to
         * the first tuple that we're going to move.  Here we collapse the
         * memcpy calls for adjacent tuples into a single call.  This is done
         * by delaying the memcpy call until we find a gap that needs to be
         * closed.
         */
        copy_head = (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int;
        copy_tail = copy_head;
        while i < nitems {
            let lp: ItemId;

            itemidptr = itemidbase.add(i as usize);
            lp = PageGetItemId(
                page,
                ((*itemidptr).offsetindex as c_int + 1) as OffsetNumber,
            );

            /* copy pending tuples when we detect a gap */
            if copy_head != (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int {
                memcpy(
                    (page as *mut c_char).wrapping_offset(upper as isize) as *mut c_void,
                    scratchptr.wrapping_offset(copy_head as isize) as *const c_void,
                    copy_tail.wrapping_sub(copy_head) as usize,
                );

                /*
                 * We've now copied all tuples already seen, but not the
                 * current tuple, so we set the copy_tail to the end of this
                 * tuple.
                 */
                copy_tail = (*itemidptr).itemoff as c_int + (*itemidptr).alignedlen as c_int;
            }
            /* shift the target offset down by the length of this tuple */
            upper = upper.wrapping_sub((*itemidptr).alignedlen as c_int);
            /* point the copy_head to the start of this tuple */
            copy_head = (*itemidptr).itemoff as c_int;

            /* update the line pointer to reference the new offset */
            /* lp->lp_off = upper; */
            ItemIdData::set_lp_off_raw(lp, upper as c_uint);
            i += 1;
        }

        /* Copy the remaining chunk */
        memcpy(
            (page as *mut c_char).wrapping_offset(upper as isize) as *mut c_void,
            scratchptr.wrapping_offset(copy_head as isize) as *const c_void,
            copy_tail.wrapping_sub(copy_head) as usize,
        );
    }

    (*phdr).pd_upper = upper as LocationIndex;
}

/*
 * PageRepairFragmentation
 *
 * Frees fragmented space on a heap page following pruning.
 *
 * This routine is usable for heap pages only, but see PageIndexMultiDelete.
 *
 * This routine removes unused line pointers from the end of the line pointer
 * array.  This is possible when dead heap-only tuples get removed by pruning,
 * especially when there were HOT chains with several tuples each beforehand.
 *
 * Caller had better have a full cleanup lock on page's buffer.  As a side
 * effect the page's PD_HAS_FREE_LINES hint bit will be set or unset as
 * needed.  Caller might also need to account for a reduction in the length of
 * the line pointer array following array truncation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageRepairFragmentation(page: Page) {
    pg_func!(PageRepairFragmentation);
    let pd_lower: Offset = (*(page as PageHeader)).pd_lower as Offset;
    let pd_upper: Offset = (*(page as PageHeader)).pd_upper as Offset;
    let pd_special: Offset = (*(page as PageHeader)).pd_special as Offset;
    let mut last_offset: Offset;
    let mut itemidbase: MaybeUninit<[itemIdCompactData; MaxHeapTuplesPerPage as usize]> =
        MaybeUninit::uninit();
    let mut itemidptr: itemIdCompact;
    let mut lp: ItemId;
    let nline: c_int;
    let nstorage: c_int;
    let mut nunused: c_int;
    let mut finalusedlp: OffsetNumber = InvalidOffsetNumber;
    let mut i: c_int;
    let mut totallen: Size;
    let mut presorted: bool = true; /* For now */

    /*
     * It's worth the trouble to be more paranoid here than in most places,
     * because we are about to reshuffle data in (what is usually) a shared
     * disk buffer.  If we aren't careful then corrupted pointers, lengths,
     * etc could cause us to clobber adjacent disk buffers, spreading the data
     * loss further.  So, check everything.
     */
    /*
     * pd_lower (an int) is converted to size_t for the first comparison and
     * pd_special to uintptr_t for the last.
     */
    if (pd_lower as usize) < SizeOfPageHeaderData
        || pd_lower > pd_upper
        || pd_upper > pd_special
        || pd_special > BLCKSZ
        || pd_special as usize != MAXALIGN(pd_special as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted page pointers: lower = %u, upper = %u, special = %u",
                pd_lower as c_uint,
                pd_upper as c_uint,
                pd_special as c_uint
            )
        );
    }

    /*
     * Run through the line pointer array and collect data about live items.
     */
    nline = PageGetMaxOffsetNumber(page) as c_int;
    itemidptr = itemidbase.as_mut_ptr() as itemIdCompact;
    totallen = 0;
    nunused = totallen as c_int;
    last_offset = pd_special;
    i = FirstOffsetNumber as c_int;
    while i <= nline {
        lp = PageGetItemId(page, i as OffsetNumber);
        if ItemIdIsUsed(lp) {
            if ItemIdHasStorage(lp) {
                (*itemidptr).offsetindex = (i - 1) as uint16;
                (*itemidptr).itemoff = ItemIdGetOffset(lp) as int16;

                if last_offset > (*itemidptr).itemoff as c_int {
                    last_offset = (*itemidptr).itemoff as c_int;
                } else {
                    presorted = false;
                }

                if unlikely(
                    ((*itemidptr).itemoff as c_int) < pd_upper
                        || (*itemidptr).itemoff as c_int >= pd_special,
                ) {
                    /* itemoff (int16) is promoted to int and printed with %u */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATA_CORRUPTED),
                        errmsg!(
                            "corrupted line pointer: %u",
                            (*itemidptr).itemoff as c_int as c_uint
                        )
                    );
                }
                (*itemidptr).alignedlen = MAXALIGN(ItemIdGetLength(lp) as usize) as uint16;
                totallen = totallen.wrapping_add((*itemidptr).alignedlen as Size);
                itemidptr = itemidptr.add(1);
            }

            finalusedlp = i as OffsetNumber; /* Could be the final non-LP_UNUSED item */
        } else {
            /* Unused entries should have lp_len = 0, but make sure */
            Assert!(!ItemIdHasStorage(lp));
            ItemIdSetUnused(lp);
            nunused += 1;
        }
        i += 1;
    }

    nstorage = itemidptr.offset_from(itemidbase.as_mut_ptr() as itemIdCompact) as c_int;
    if nstorage == 0 {
        /* Page is completely empty, so just reset it quickly */
        (*(page as PageHeader)).pd_upper = pd_special as LocationIndex;
    } else {
        /* Need to compact the page the hard way */
        /* pd_special - pd_lower is an int, converted to Size */
        if totallen > (pd_special - pd_lower) as Size {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "corrupted item lengths: total %zu, available space %u",
                    totallen,
                    (pd_special - pd_lower) as c_uint
                )
            );
        }

        compactify_tuples(
            itemidbase.as_mut_ptr() as itemIdCompact,
            nstorage,
            page,
            presorted,
        );
    }

    if finalusedlp as c_int != nline {
        /* The last line pointer is not the last used line pointer */
        let nunusedend: c_int = nline - finalusedlp as c_int;

        Assert!(nunused >= nunusedend && nunusedend > 0);

        /* remove trailing unused line pointers from the count */
        nunused -= nunusedend;
        /* truncate the line pointer array */
        /* computed in size_t and truncated to the uint16 field */
        (*(page as PageHeader)).pd_lower = ((*(page as PageHeader)).pd_lower as usize)
            .wrapping_sub(size_of::<ItemIdData>().wrapping_mul(nunusedend as usize))
            as LocationIndex;
    }

    /* Set hint bit for PageAddItemExtended */
    if nunused > 0 {
        PageSetHasFreeLinePointers(page);
    } else {
        PageClearHasFreeLinePointers(page);
    }
}

/*
 * PageTruncateLinePointerArray
 *
 * Removes unused line pointers at the end of the line pointer array.
 *
 * This routine is usable for heap pages only.  It is called by VACUUM during
 * its second pass over the heap.  We expect at least one LP_UNUSED line
 * pointer on the page (if VACUUM didn't have an LP_DEAD item on the page that
 * it just set to LP_UNUSED then it should not call here).
 *
 * We avoid truncating the line pointer array to 0 items, if necessary by
 * leaving behind a single remaining LP_UNUSED item.  This is a little
 * arbitrary, but it seems like a good idea to avoid leaving a PageIsEmpty()
 * page behind.
 *
 * Caller can have either an exclusive lock or a full cleanup lock on page's
 * buffer.  The page's PD_HAS_FREE_LINES hint bit will be set or unset based
 * on whether or not we leave behind any remaining LP_UNUSED items.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageTruncateLinePointerArray(page: Page) {
    let phdr: PageHeader = page as PageHeader;
    let mut countdone: bool = false;
    let mut sethint: bool = false;
    let mut nunusedend: c_int = 0;

    /* Scan line pointer array back-to-front */
    let mut i: c_int = PageGetMaxOffsetNumber(page) as c_int;
    while i >= FirstOffsetNumber as c_int {
        let lp: ItemId = PageGetItemId(page, i as OffsetNumber);

        if !countdone && i > FirstOffsetNumber as c_int {
            /*
             * Still determining which line pointers from the end of the array
             * will be truncated away.  Either count another line pointer as
             * safe to truncate, or notice that it's not safe to truncate
             * additional line pointers (stop counting line pointers).
             */
            if !ItemIdIsUsed(lp) {
                nunusedend += 1;
            } else {
                countdone = true;
            }
        } else {
            /*
             * Once we've stopped counting we still need to figure out if
             * there are any remaining LP_UNUSED line pointers somewhere more
             * towards the front of the array.
             */
            if !ItemIdIsUsed(lp) {
                /*
                 * This is an unused line pointer that we won't be truncating
                 * away -- so there is at least one.  Set hint on page.
                 */
                sethint = true;
                break;
            }
        }
        i -= 1;
    }

    if nunusedend > 0 {
        /* computed in size_t and truncated to the uint16 field */
        (*phdr).pd_lower = ((*phdr).pd_lower as usize)
            .wrapping_sub(size_of::<ItemIdData>().wrapping_mul(nunusedend as usize))
            as LocationIndex;

        /* #ifdef CLOBBER_FREED_MEMORY */
        if CLOBBER_FREED_MEMORY {
            memset(
                (page as *mut c_char).add((*phdr).pd_lower as usize) as *mut c_void,
                0x7F,
                size_of::<ItemIdData>().wrapping_mul(nunusedend as usize),
            );
        }
        /* #endif */
    } else {
        Assert!(sethint);
    }

    /* Set hint bit for PageAddItemExtended */
    if sethint {
        PageSetHasFreeLinePointers(page);
    } else {
        PageClearHasFreeLinePointers(page);
    }
}

/*
 * PageGetFreeSpace
 *		Returns the size of the free (allocatable) space on a page,
 *		reduced by the space needed for a new line pointer.
 *
 * Note: this should usually only be used on index pages.  Use
 * PageGetHeapFreeSpace on heap pages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetFreeSpace(page: *const PageData) -> Size {
    let phdr: *const PageHeaderData = page as *const PageHeaderData;
    let mut space: c_int;

    /*
     * Use signed arithmetic here so that we behave sensibly if pd_lower >
     * pd_upper.
     */
    /* the difference of two uint16 values fits in an int */
    space = (*phdr).pd_upper as c_int - (*phdr).pd_lower as c_int;

    if space < size_of::<ItemIdData>() as c_int {
        return 0;
    }
    /* space -= sizeof(ItemIdData): computed in size_t, converted to int */
    space = (space as usize).wrapping_sub(size_of::<ItemIdData>()) as c_int;

    space as Size
}

/*
 * PageGetFreeSpaceForMultipleTuples
 *		Returns the size of the free (allocatable) space on a page,
 *		reduced by the space needed for multiple new line pointers.
 *
 * Note: this should usually only be used on index pages.  Use
 * PageGetHeapFreeSpace on heap pages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetFreeSpaceForMultipleTuples(
    page: *const PageData,
    ntups: c_int,
) -> Size {
    let phdr: *const PageHeaderData = page as *const PageHeaderData;
    let mut space: c_int;

    /*
     * Use signed arithmetic here so that we behave sensibly if pd_lower >
     * pd_upper.
     */
    /* the difference of two uint16 values fits in an int */
    space = (*phdr).pd_upper as c_int - (*phdr).pd_lower as c_int;

    /* ntups is converted to size_t for the multiplication */
    if space < (ntups as usize).wrapping_mul(size_of::<ItemIdData>()) as c_int {
        return 0;
    }
    /* space -= ntups * sizeof(ItemIdData): computed in size_t */
    space = (space as usize).wrapping_sub((ntups as usize).wrapping_mul(size_of::<ItemIdData>()))
        as c_int;

    space as Size
}

/*
 * PageGetExactFreeSpace
 *		Returns the size of the free (allocatable) space on a page,
 *		without any consideration for adding/removing line pointers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetExactFreeSpace(page: *const PageData) -> Size {
    let phdr: *const PageHeaderData = page as *const PageHeaderData;
    let space: c_int;

    /*
     * Use signed arithmetic here so that we behave sensibly if pd_lower >
     * pd_upper.
     */
    /* the difference of two uint16 values fits in an int */
    space = (*phdr).pd_upper as c_int - (*phdr).pd_lower as c_int;

    if space < 0 {
        return 0;
    }

    space as Size
}

/*
 * PageGetHeapFreeSpace
 *		Returns the size of the free (allocatable) space on a page,
 *		reduced by the space needed for a new line pointer.
 *
 * The difference between this and PageGetFreeSpace is that this will return
 * zero if there are already MaxHeapTuplesPerPage line pointers in the page
 * and none are free.  We use this to enforce that no more than
 * MaxHeapTuplesPerPage line pointers are created on a heap page.  (Although
 * no more tuples than that could fit anyway, in the presence of redirected
 * or dead line pointers it'd be possible to have too many line pointers.
 * To avoid breaking code that assumes MaxHeapTuplesPerPage is a hard limit
 * on the number of line pointers, we make this extra check.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageGetHeapFreeSpace(page: *const PageData) -> Size {
    let mut space: Size;

    space = PageGetFreeSpace(page);
    if space > 0 {
        let mut offnum: OffsetNumber;
        let nline: OffsetNumber;

        /*
         * Are there already MaxHeapTuplesPerPage line pointers in the page?
         */
        nline = PageGetMaxOffsetNumber(page);
        if nline as c_int >= MaxHeapTuplesPerPage {
            if PageHasFreeLinePointers(page) {
                /*
                 * Since this is just a hint, we must confirm that there is
                 * indeed a free line pointer
                 */
                offnum = FirstOffsetNumber;
                while offnum <= nline {
                    /* unconstify(PageData *, page) */
                    let lp: ItemId = PageGetItemId(page as *mut PageData, offnum);

                    if !ItemIdIsUsed(lp) {
                        break;
                    }
                    offnum = OffsetNumberNext(offnum);
                }

                if offnum > nline {
                    /*
                     * The hint is wrong, but we can't clear it here since we
                     * don't have the ability to mark the page dirty.
                     */
                    space = 0;
                }
            } else {
                /*
                 * Although the hint might be wrong, PageAddItem will believe
                 * it anyway, so we must believe it too.
                 */
                space = 0;
            }
        }
    }
    space
}

/*
 * PageIndexTupleDelete
 *
 * This routine does the work of removing a tuple from an index page.
 *
 * Unlike heap pages, we compact out the line pointer for the removed tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageIndexTupleDelete(page: Page, offnum: OffsetNumber) {
    pg_func!(PageIndexTupleDelete);
    let phdr: PageHeader = page as PageHeader;
    let addr: *mut c_char;
    let tup: ItemId;
    let mut size: Size;
    let offset: c_uint;
    let nbytes: c_int;
    let offidx: c_int;
    let mut nline: c_int;

    /*
     * As with PageRepairFragmentation, paranoia seems justified.
     */
    if ((*phdr).pd_lower as usize) < SizeOfPageHeaderData
        || (*phdr).pd_lower as c_int > (*phdr).pd_upper as c_int
        || (*phdr).pd_upper as c_int > (*phdr).pd_special as c_int
        || (*phdr).pd_special as c_int > BLCKSZ
        || (*phdr).pd_special as usize != MAXALIGN((*phdr).pd_special as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted page pointers: lower = %u, upper = %u, special = %u",
                (*phdr).pd_lower as c_uint,
                (*phdr).pd_upper as c_uint,
                (*phdr).pd_special as c_uint
            )
        );
    }

    nline = PageGetMaxOffsetNumber(page) as c_int;
    if offnum as c_int <= 0 || offnum as c_int > nline {
        elog!(ERROR, "invalid index offnum: %u", offnum as c_uint);
    }

    /* change offset number to offset index */
    offidx = offnum as c_int - 1;

    tup = PageGetItemId(page, offnum);
    Assert!(ItemIdHasStorage(tup));
    size = ItemIdGetLength(tup) as Size;
    offset = ItemIdGetOffset(tup) as c_uint;

    /*
     * pd_upper is converted to unsigned, offset to size_t for the sum and to
     * uintptr_t for the comparison with MAXALIGN's result.
     */
    if offset < (*phdr).pd_upper as c_uint
        || (offset as Size).wrapping_add(size) > (*phdr).pd_special as Size
        || offset as usize != MAXALIGN(offset as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted line pointer: offset = %u, size = %zu",
                offset,
                size
            )
        );
    }

    /* Amount of space to actually be deleted */
    size = MAXALIGN(size);

    /*
     * First, we want to get rid of the pd_linp entry for the index tuple. We
     * copy all subsequent linp's back one slot in the array. We don't use
     * PageGetItemId, because we are manipulating the _array_, not individual
     * linp's.
     */
    /*
     * nbytes = phdr->pd_lower -
     *     ((char *) &phdr->pd_linp[offidx + 1] - (char *) phdr);
     *
     * pd_lower is promoted to int and converted to ptrdiff_t; the result is
     * converted to int.
     */
    nbytes = ((*phdr).pd_lower as isize).wrapping_sub(
        ((&raw mut (*phdr).pd_linp)
            .cast::<ItemIdData>()
            .wrapping_offset((offidx + 1) as isize) as isize)
            .wrapping_sub(phdr as isize),
    ) as c_int;

    if nbytes > 0 {
        memmove(
            (&raw mut (*phdr).pd_linp)
                .cast::<ItemIdData>()
                .wrapping_offset(offidx as isize) as *mut c_void,
            (&raw mut (*phdr).pd_linp)
                .cast::<ItemIdData>()
                .wrapping_offset((offidx + 1) as isize) as *const c_void,
            nbytes as usize,
        );
    }

    /*
     * Now move everything between the old upper bound (beginning of tuple
     * space) and the beginning of the deleted tuple forward, so that space in
     * the middle of the page is left free.  If we've just deleted the tuple
     * at the beginning of tuple space, then there's no need to do the copy.
     */

    /* beginning of tuple space */
    addr = (page as *mut c_char).add((*phdr).pd_upper as usize);

    /* offset - pd_upper is computed in unsigned, converted to size_t */
    if offset > (*phdr).pd_upper as c_uint {
        memmove(
            addr.wrapping_add(size) as *mut c_void,
            addr as *const c_void,
            offset.wrapping_sub((*phdr).pd_upper as c_uint) as usize,
        );
    }

    /* adjust free space boundary pointers */
    /* both computed in size_t and truncated to the uint16 fields */
    (*phdr).pd_upper = ((*phdr).pd_upper as Size).wrapping_add(size) as LocationIndex;
    (*phdr).pd_lower =
        ((*phdr).pd_lower as usize).wrapping_sub(size_of::<ItemIdData>()) as LocationIndex;

    /*
     * Finally, we need to adjust the linp entries that remain.
     *
     * Anything that used to be before the deleted tuple's data was moved
     * forward by the size of the deleted tuple.
     */
    if !PageIsEmpty(page) {
        let mut i: c_int;

        nline -= 1; /* there's one less than when we started */
        i = 1;
        while i <= nline {
            let ii: ItemId = PageGetItemId(page, i as OffsetNumber);

            Assert!(ItemIdHasStorage(ii));
            /* lp_off (an int) is converted to unsigned */
            if ItemIdGetOffset(ii) as c_uint <= offset {
                /* ii->lp_off += size; computed in size_t */
                ItemIdData::set_lp_off_raw(
                    ii,
                    (ItemIdGetOffset(ii) as Size).wrapping_add(size) as c_uint,
                );
            }
            i += 1;
        }
    }
}

/*
 * PageIndexMultiDelete
 *
 * This routine handles the case of deleting multiple tuples from an
 * index page at once.  It is considerably faster than a loop around
 * PageIndexTupleDelete ... however, the caller *must* supply the array
 * of item numbers to be deleted in item number order!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageIndexMultiDelete(
    page: Page,
    itemnos: *mut OffsetNumber,
    mut nitems: c_int,
) {
    pg_func!(PageIndexMultiDelete);
    let phdr: PageHeader = page as PageHeader;
    let pd_lower: Offset = (*phdr).pd_lower as Offset;
    let pd_upper: Offset = (*phdr).pd_upper as Offset;
    let pd_special: Offset = (*phdr).pd_special as Offset;
    let mut last_offset: Offset;
    let mut itemidbase: MaybeUninit<[itemIdCompactData; MaxIndexTuplesPerPage as usize]> =
        MaybeUninit::uninit();
    let mut newitemids: MaybeUninit<[ItemIdData; MaxIndexTuplesPerPage as usize]> =
        MaybeUninit::uninit();
    let mut itemidptr: itemIdCompact;
    let mut lp: ItemId;
    let nline: c_int;
    let mut nused: c_int;
    let mut totallen: Size;
    let mut size: Size;
    let mut offset: c_uint;
    let mut nextitm: c_int;
    let mut offnum: OffsetNumber;
    let mut presorted: bool = true; /* For now */

    Assert!(nitems <= MaxIndexTuplesPerPage);

    /*
     * If there aren't very many items to delete, then retail
     * PageIndexTupleDelete is the best way.  Delete the items in reverse
     * order so we don't have to think about adjusting item numbers for
     * previous deletions.
     *
     * TODO: tune the magic number here
     */
    if nitems <= 2 {
        /* while (--nitems >= 0) */
        nitems = nitems.wrapping_sub(1);
        while nitems >= 0 {
            PageIndexTupleDelete(page, *itemnos.add(nitems as usize));
            nitems -= 1;
        }
        return;
    }

    /*
     * As with PageRepairFragmentation, paranoia seems justified.
     */
    if (pd_lower as usize) < SizeOfPageHeaderData
        || pd_lower > pd_upper
        || pd_upper > pd_special
        || pd_special > BLCKSZ
        || pd_special as usize != MAXALIGN(pd_special as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted page pointers: lower = %u, upper = %u, special = %u",
                pd_lower as c_uint,
                pd_upper as c_uint,
                pd_special as c_uint
            )
        );
    }

    /*
     * Scan the line pointer array and build a list of just the ones we are
     * going to keep.  Notice we do not modify the page yet, since we are
     * still validity-checking.
     */
    nline = PageGetMaxOffsetNumber(page) as c_int;
    itemidptr = itemidbase.as_mut_ptr() as itemIdCompact;
    totallen = 0;
    nused = 0;
    nextitm = 0;
    last_offset = pd_special;
    offnum = FirstOffsetNumber;
    while offnum as c_int <= nline {
        lp = PageGetItemId(page, offnum);
        Assert!(ItemIdHasStorage(lp));
        size = ItemIdGetLength(lp) as Size;
        offset = ItemIdGetOffset(lp) as c_uint;
        /*
         * pd_upper (an int) is converted to unsigned, offset and pd_special
         * to size_t for the second comparison, offset to uintptr_t for the
         * last.
         */
        if offset < pd_upper as c_uint
            || (offset as Size).wrapping_add(size) > pd_special as Size
            || offset as usize != MAXALIGN(offset as usize)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "corrupted line pointer: offset = %u, size = %zu",
                    offset,
                    size
                )
            );
        }

        if nextitm < nitems && offnum == *itemnos.add(nextitm as usize) {
            /* skip item to be deleted */
            nextitm += 1;
        } else {
            (*itemidptr).offsetindex = nused as uint16; /* where it will go */
            (*itemidptr).itemoff = offset as int16;

            if last_offset > (*itemidptr).itemoff as c_int {
                last_offset = (*itemidptr).itemoff as c_int;
            } else {
                presorted = false;
            }

            (*itemidptr).alignedlen = MAXALIGN(size) as uint16;
            totallen = totallen.wrapping_add((*itemidptr).alignedlen as Size);
            *(newitemids.as_mut_ptr() as *mut ItemIdData).add(nused as usize) = *lp;
            itemidptr = itemidptr.add(1);
            nused += 1;
        }
        offnum = OffsetNumberNext(offnum);
    }

    /* this will catch invalid or out-of-order itemnos[] */
    if nextitm != nitems {
        elog!(ERROR, "incorrect index offsets supplied");
    }

    /* pd_special - pd_lower is an int, converted to Size */
    if totallen > (pd_special - pd_lower) as Size {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted item lengths: total %zu, available space %u",
                totallen,
                (pd_special - pd_lower) as c_uint
            )
        );
    }

    /*
     * Looks good. Overwrite the line pointers with the copy, from which we've
     * removed all the unused items.
     */
    /* nused is converted to size_t; nused <= nline */
    memcpy(
        (&raw mut (*phdr).pd_linp).cast::<ItemIdData>() as *mut c_void,
        newitemids.as_ptr() as *const c_void,
        (nused as usize).wrapping_mul(size_of::<ItemIdData>()),
    );
    (*phdr).pd_lower = SizeOfPageHeaderData
        .wrapping_add((nused as usize).wrapping_mul(size_of::<ItemIdData>()))
        as LocationIndex;

    /* and compactify the tuple data */
    if nused > 0 {
        compactify_tuples(
            itemidbase.as_mut_ptr() as itemIdCompact,
            nused,
            page,
            presorted,
        );
    } else {
        (*phdr).pd_upper = pd_special as LocationIndex;
    }
}

/*
 * PageIndexTupleDeleteNoCompact
 *
 * Remove the specified tuple from an index page, but set its line pointer
 * to "unused" instead of compacting it out, except that it can be removed
 * if it's the last line pointer on the page.
 *
 * This is used for index AMs that require that existing TIDs of live tuples
 * remain unchanged, and are willing to allow unused line pointers instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageIndexTupleDeleteNoCompact(page: Page, offnum: OffsetNumber) {
    pg_func!(PageIndexTupleDeleteNoCompact);
    let phdr: PageHeader = page as PageHeader;
    let addr: *mut c_char;
    let tup: ItemId;
    let mut size: Size;
    let offset: c_uint;
    let mut nline: c_int;

    /*
     * As with PageRepairFragmentation, paranoia seems justified.
     */
    if ((*phdr).pd_lower as usize) < SizeOfPageHeaderData
        || (*phdr).pd_lower as c_int > (*phdr).pd_upper as c_int
        || (*phdr).pd_upper as c_int > (*phdr).pd_special as c_int
        || (*phdr).pd_special as c_int > BLCKSZ
        || (*phdr).pd_special as usize != MAXALIGN((*phdr).pd_special as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted page pointers: lower = %u, upper = %u, special = %u",
                (*phdr).pd_lower as c_uint,
                (*phdr).pd_upper as c_uint,
                (*phdr).pd_special as c_uint
            )
        );
    }

    nline = PageGetMaxOffsetNumber(page) as c_int;
    if offnum as c_int <= 0 || offnum as c_int > nline {
        elog!(ERROR, "invalid index offnum: %u", offnum as c_uint);
    }

    tup = PageGetItemId(page, offnum);
    Assert!(ItemIdHasStorage(tup));
    size = ItemIdGetLength(tup) as Size;
    offset = ItemIdGetOffset(tup) as c_uint;

    /* conversions as in PageIndexTupleDelete */
    if offset < (*phdr).pd_upper as c_uint
        || (offset as Size).wrapping_add(size) > (*phdr).pd_special as Size
        || offset as usize != MAXALIGN(offset as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted line pointer: offset = %u, size = %zu",
                offset,
                size
            )
        );
    }

    /* Amount of space to actually be deleted */
    size = MAXALIGN(size);

    /*
     * Either set the line pointer to "unused", or zap it if it's the last
     * one.  (Note: it's possible that the next-to-last one(s) are already
     * unused, but we do not trouble to try to compact them out if so.)
     */
    if (offnum as c_int) < nline {
        ItemIdSetUnused(tup);
    } else {
        /* computed in size_t and truncated to the uint16 field */
        (*phdr).pd_lower =
            ((*phdr).pd_lower as usize).wrapping_sub(size_of::<ItemIdData>()) as LocationIndex;
        nline -= 1; /* there's one less than when we started */
    }

    /*
     * Now move everything between the old upper bound (beginning of tuple
     * space) and the beginning of the deleted tuple forward, so that space in
     * the middle of the page is left free.  If we've just deleted the tuple
     * at the beginning of tuple space, then there's no need to do the copy.
     */

    /* beginning of tuple space */
    addr = (page as *mut c_char).add((*phdr).pd_upper as usize);

    /* offset - pd_upper is computed in unsigned, converted to size_t */
    if offset > (*phdr).pd_upper as c_uint {
        memmove(
            addr.wrapping_add(size) as *mut c_void,
            addr as *const c_void,
            offset.wrapping_sub((*phdr).pd_upper as c_uint) as usize,
        );
    }

    /* adjust free space boundary pointer */
    /* computed in size_t and truncated to the uint16 field */
    (*phdr).pd_upper = ((*phdr).pd_upper as Size).wrapping_add(size) as LocationIndex;

    /*
     * Finally, we need to adjust the linp entries that remain.
     *
     * Anything that used to be before the deleted tuple's data was moved
     * forward by the size of the deleted tuple.
     */
    if !PageIsEmpty(page) {
        let mut i: c_int;

        i = 1;
        while i <= nline {
            let ii: ItemId = PageGetItemId(page, i as OffsetNumber);

            /* lp_off (an int) is converted to unsigned */
            if ItemIdHasStorage(ii) && ItemIdGetOffset(ii) as c_uint <= offset {
                /* ii->lp_off += size; computed in size_t */
                ItemIdData::set_lp_off_raw(
                    ii,
                    (ItemIdGetOffset(ii) as Size).wrapping_add(size) as c_uint,
                );
            }
            i += 1;
        }
    }
}

/*
 * PageIndexTupleOverwrite
 *
 * Replace a specified tuple on an index page.
 *
 * The new tuple is placed exactly where the old one had been, shifting
 * other tuples' data up or down as needed to keep the page compacted.
 * This is better than deleting and reinserting the tuple, because it
 * avoids any data shifting when the tuple size doesn't change; and
 * even when it does, we avoid moving the line pointers around.
 * This could be used by an index AM that doesn't want to unset the
 * LP_DEAD bit when it happens to be set.  It could conceivably also be
 * used by an index AM that cares about the physical order of tuples as
 * well as their logical/ItemId order.
 *
 * If there's insufficient space for the new tuple, return false.  Other
 * errors represent data-corruption problems, so we just elog.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageIndexTupleOverwrite(
    page: Page,
    offnum: OffsetNumber,
    newtup: *const c_void,
    newsize: Size,
) -> bool {
    pg_func!(PageIndexTupleOverwrite);
    let phdr: PageHeader = page as PageHeader;
    let tupid: ItemId;
    let mut oldsize: c_int;
    let offset: c_uint;
    let alignednewsize: Size;
    let size_diff: c_int;
    let itemcount: c_int;

    /*
     * As with PageRepairFragmentation, paranoia seems justified.
     */
    if ((*phdr).pd_lower as usize) < SizeOfPageHeaderData
        || (*phdr).pd_lower as c_int > (*phdr).pd_upper as c_int
        || (*phdr).pd_upper as c_int > (*phdr).pd_special as c_int
        || (*phdr).pd_special as c_int > BLCKSZ
        || (*phdr).pd_special as usize != MAXALIGN((*phdr).pd_special as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted page pointers: lower = %u, upper = %u, special = %u",
                (*phdr).pd_lower as c_uint,
                (*phdr).pd_upper as c_uint,
                (*phdr).pd_special as c_uint
            )
        );
    }

    itemcount = PageGetMaxOffsetNumber(page) as c_int;
    if offnum as c_int <= 0 || offnum as c_int > itemcount {
        elog!(ERROR, "invalid index offnum: %u", offnum as c_uint);
    }

    tupid = PageGetItemId(page, offnum);
    Assert!(ItemIdHasStorage(tupid));
    oldsize = ItemIdGetLength(tupid);
    offset = ItemIdGetOffset(tupid) as c_uint;

    /*
     * pd_upper is converted to unsigned; offset + oldsize is computed in
     * unsigned and compared with pd_special converted to unsigned; offset is
     * converted to uintptr_t for the comparison with MAXALIGN's result.
     */
    if offset < (*phdr).pd_upper as c_uint
        || offset.wrapping_add(oldsize as c_uint) > (*phdr).pd_special as c_uint
        || offset as usize != MAXALIGN(offset as usize)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "corrupted line pointer: offset = %u, size = %d",
                offset,
                oldsize
            )
        );
    }

    /*
     * Determine actual change in space requirement, check for page overflow.
     */
    /* oldsize is converted to uintptr_t and the result back to int */
    oldsize = MAXALIGN(oldsize as usize) as c_int;
    alignednewsize = MAXALIGN(newsize);
    /*
     * oldsize + (pd_upper - pd_lower) is an int, at most 32767 + 7 + 65535,
     * converted to size_t for the comparison.
     */
    if alignednewsize > (oldsize + ((*phdr).pd_upper as c_int - (*phdr).pd_lower as c_int)) as usize
    {
        return false;
    }

    /*
     * Relocate existing data and update line pointers, unless the new tuple
     * is the same size as the old (after alignment), in which case there's
     * nothing to do.  Notice that what we have to relocate is data before the
     * target tuple, not data after, so it's convenient to express size_diff
     * as the amount by which the tuple's size is decreasing, making it the
     * delta to add to pd_upper and affected line pointers.
     */
    size_diff = oldsize.wrapping_sub(alignednewsize as c_int);
    if size_diff != 0 {
        let addr: *mut c_char = (page as *mut c_char).add((*phdr).pd_upper as usize);
        let mut i: c_int;

        /* relocate all tuple data before the target tuple */
        /* offset - pd_upper is computed in unsigned, converted to size_t */
        memmove(
            addr.wrapping_offset(size_diff as isize) as *mut c_void,
            addr as *const c_void,
            offset.wrapping_sub((*phdr).pd_upper as c_uint) as usize,
        );

        /* adjust free space boundary pointer */
        /* computed in int and truncated to the uint16 field */
        (*phdr).pd_upper = ((*phdr).pd_upper as c_int).wrapping_add(size_diff) as LocationIndex;

        /* adjust affected line pointers too */
        i = FirstOffsetNumber as c_int;
        while i <= itemcount {
            let ii: ItemId = PageGetItemId(page, i as OffsetNumber);

            /* Allow items without storage; currently only BRIN needs that */
            /* lp_off (an int) is converted to unsigned */
            if ItemIdHasStorage(ii) && ItemIdGetOffset(ii) as c_uint <= offset {
                /* ii->lp_off += size_diff; computed in int */
                ItemIdData::set_lp_off_raw(
                    ii,
                    ItemIdGetOffset(ii).wrapping_add(size_diff) as c_uint,
                );
            }
            i += 1;
        }
    }

    /* Update the item's tuple length without changing its lp_flags field */
    /* tupid->lp_off = offset + size_diff; computed in unsigned */
    ItemIdData::set_lp_off_raw(tupid, offset.wrapping_add(size_diff as c_uint));
    /* tupid->lp_len = newsize; */
    ItemIdData::set_lp_len_raw(tupid, newsize as c_uint);

    /* Copy new tuple data onto page */
    memcpy(PageGetItem(page, tupid), newtup, newsize);

    true
}

/*
 * Set checksum on a page.
 *
 * If the page is in shared buffers, it needs to be locked in at least
 * share-exclusive mode.
 *
 * If checksums are disabled, or if the page is not initialized, just
 * return. Otherwise compute and set the checksum.
 *
 * In the past this needed to be done on a copy of the page, due to the
 * possibility of e.g., hint bits being set concurrently. However, this is not
 * necessary anymore as hint bits won't be set while IO is going on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PageSetChecksum(page: Page, blkno: BlockNumber) {
    /* If we don't need a checksum, just return */
    if PageIsNew(page) || !DataChecksumsEnabled() {
        return;
    }

    (*(page as PageHeader)).pd_checksum = pg_checksum_page(page, blkno);
}
