/*-------------------------------------------------------------------------
 *
 * bufmask.rs
 *	  Routines for buffer masking. Used to mask certain bits
 *	  in a page which can be different when the WAL is generated
 *	  and when the WAL is applied.
 *
 * Portions Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 * Contains common routines required for masking a page.
 *
 * IDENTIFICATION
 *	  src/backend/access/common/bufmask.rs
 *
 * Ported from bufmask.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(mask_page_lsn_and_checksum(_));
pg_check_decl!(mask_page_hint_bits(_));
pg_check_decl!(mask_unused_space(_));
pg_check_decl!(mask_lp_flags(_));
pg_check_decl!(mask_page_content(_));

/*
 * mask_page_lsn_and_checksum
 *
 * In consistency checks, the LSN of the two pages compared will likely be
 * different because of concurrent operations when the WAL is generated and
 * the state of the page when WAL is applied. Also, mask out checksum as
 * masking anything else on page means checksum is not going to match as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mask_page_lsn_and_checksum(page: Page) {
    let phdr: PageHeader = page as PageHeader;

    PageXLogRecPtrSet(&raw mut (*phdr).pd_lsn, MASK_MARKER as uint64);
    (*phdr).pd_checksum = MASK_MARKER as uint16;
}

/*
 * mask_page_hint_bits
 *
 * Mask hint bits in PageHeader. We want to ignore differences in hint bits,
 * since they can be set without emitting any WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mask_page_hint_bits(page: Page) {
    let phdr: PageHeader = page as PageHeader;

    /* Ignore prune_xid (it's like a hint-bit) */
    (*phdr).pd_prune_xid = MASK_MARKER as TransactionId;

    /* Ignore PD_PAGE_FULL and PD_HAS_FREE_LINES flags, they are just hints. */
    PageClearFull(page);
    PageClearHasFreeLinePointers(page);

    /*
     * PD_ALL_VISIBLE is masked during WAL consistency checking. XXX: It is
     * worth investigating if we could stop doing this.
     */
    PageClearAllVisible(page);
}

/*
 * mask_unused_space
 *
 * Mask the unused space of a page between pd_lower and pd_upper.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mask_unused_space(page: Page) {
    pg_func!(mask_unused_space);
    let pd_lower: c_int = (*(page as PageHeader)).pd_lower as c_int;
    let pd_upper: c_int = (*(page as PageHeader)).pd_upper as c_int;
    let pd_special: c_int = (*(page as PageHeader)).pd_special as c_int;

    /* Sanity check */
    /* SizeOfPageHeaderData is a size_t: pd_lower is converted to it */
    if pd_lower > pd_upper
        || pd_special < pd_upper
        || (pd_lower as usize) < SizeOfPageHeaderData
        || pd_special > BLCKSZ
    {
        elog!(
            ERROR,
            "invalid page pd_lower %u pd_upper %u pd_special %u",
            pd_lower as c_uint,
            pd_upper as c_uint,
            pd_special as c_uint
        );
    }

    /* pd_upper - pd_lower is an int, not negative here, converted to size_t */
    memset(
        page.offset(pd_lower as isize) as *mut c_void,
        MASK_MARKER,
        (pd_upper - pd_lower) as usize,
    );
}

/*
 * mask_lp_flags
 *
 * In some index AMs, line pointer flags can be modified on the primary
 * without emitting any WAL record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mask_lp_flags(page: Page) {
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;

    maxoff = PageGetMaxOffsetNumber(page);
    offnum = FirstOffsetNumber;
    while offnum <= maxoff {
        let itemId: ItemId = PageGetItemId(page, offnum);

        if ItemIdIsUsed(itemId) {
            /* itemId->lp_flags = LP_UNUSED; (a 2-bit bit-field) */
            ItemIdData::set_lp_flags_raw(itemId, LP_UNUSED as c_uint);
        }
        offnum = OffsetNumberNext(offnum);
    }
}

/*
 * mask_page_content
 *
 * In some index AMs, the contents of deleted pages need to be almost
 * completely ignored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mask_page_content(page: Page) {
    /* Mask Page Content */
    memset(
        page.add(SizeOfPageHeaderData) as *mut c_void,
        MASK_MARKER,
        BLCKSZ as usize - SizeOfPageHeaderData,
    );

    /* Mask pd_lower and pd_upper */
    memset(
        (&raw mut (*(page as PageHeader)).pd_lower) as *mut c_void,
        MASK_MARKER,
        size_of::<uint16>(),
    );
    memset(
        (&raw mut (*(page as PageHeader)).pd_upper) as *mut c_void,
        MASK_MARKER,
        size_of::<uint16>(),
    );
}
