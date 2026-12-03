/*-------------------------------------------------------------------------
 *
 * itemptr.rs
 *	  POSTGRES disk item pointer code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/page/itemptr.rs
 *
 * Ported from itemptr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::size_of;

use pg_sys::*;

pg_check_decl!(ItemPointerEquals(_, _));
pg_check_decl!(ItemPointerCompare(_, _));
pg_check_decl!(ItemPointerInc(_));
pg_check_decl!(ItemPointerDec(_));

/*
 * We really want ItemPointerData to be exactly 6 bytes.
 */
const _: () = assert!(
    size_of::<ItemPointerData>() == 3 * size_of::<uint16>(),
    "ItemPointerData struct is improperly padded"
);

/*
 * ItemPointerEquals
 *	Returns true if both item pointers point to the same item,
 *	 otherwise returns false.
 *
 * Note:
 *	Asserts that the disk item pointers are both valid!
 */
#[allow(clippy::needless_bool)] /* as the C writes it */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ItemPointerEquals(
    pointer1: *const ItemPointerData,
    pointer2: *const ItemPointerData,
) -> bool {
    if ItemPointerGetBlockNumber(pointer1) == ItemPointerGetBlockNumber(pointer2)
        && ItemPointerGetOffsetNumber(pointer1) == ItemPointerGetOffsetNumber(pointer2)
    {
        true
    } else {
        false
    }
}

/*
 * ItemPointerCompare
 *		Generic btree-style comparison for item pointers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ItemPointerCompare(
    arg1: *const ItemPointerData,
    arg2: *const ItemPointerData,
) -> int32 {
    /*
     * Use ItemPointerGet{Offset,Block}NumberNoCheck to avoid asserting
     * ip_posid != 0, which may not be true for a user-supplied TID.
     */
    let b1: BlockNumber = ItemPointerGetBlockNumberNoCheck(arg1);
    let b2: BlockNumber = ItemPointerGetBlockNumberNoCheck(arg2);

    if b1 < b2 {
        -1
    } else if b1 > b2 {
        1
    } else if ItemPointerGetOffsetNumberNoCheck(arg1) < ItemPointerGetOffsetNumberNoCheck(arg2) {
        -1
    } else if ItemPointerGetOffsetNumberNoCheck(arg1) > ItemPointerGetOffsetNumberNoCheck(arg2) {
        1
    } else {
        0
    }
}

/*
 * ItemPointerInc
 *		Increment 'pointer' by 1 only paying attention to the ItemPointer's
 *		type's range limits and not MaxOffsetNumber and FirstOffsetNumber.
 *		This may result in 'pointer' becoming !OffsetNumberIsValid.
 *
 * If the pointer is already the maximum possible values permitted by the
 * range of the ItemPointer's types, then do nothing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ItemPointerInc(pointer: ItemPointer) {
    let mut blk: BlockNumber = ItemPointerGetBlockNumberNoCheck(pointer);
    let mut off: OffsetNumber = ItemPointerGetOffsetNumberNoCheck(pointer);

    if off as c_int == PG_UINT16_MAX {
        if blk != InvalidBlockNumber {
            off = 0;
            /* blk is below InvalidBlockNumber (0xFFFFFFFF): cannot wrap */
            blk += 1;
        }
    } else {
        /* off is below PG_UINT16_MAX: cannot wrap */
        off += 1;
    }

    ItemPointerSet(pointer, blk, off);
}

/*
 * ItemPointerDec
 *		Decrement 'pointer' by 1 only paying attention to the ItemPointer's
 *		type's range limits and not MaxOffsetNumber and FirstOffsetNumber.
 *		This may result in 'pointer' becoming !OffsetNumberIsValid.
 *
 * If the pointer is already the minimum possible values permitted by the
 * range of the ItemPointer's types, then do nothing.  This does rely on
 * FirstOffsetNumber being 1 rather than 0.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ItemPointerDec(pointer: ItemPointer) {
    let mut blk: BlockNumber = ItemPointerGetBlockNumberNoCheck(pointer);
    let mut off: OffsetNumber = ItemPointerGetOffsetNumberNoCheck(pointer);

    if off == 0 {
        if blk != 0 {
            off = PG_UINT16_MAX as OffsetNumber;
            /* blk is above 0: cannot wrap */
            blk -= 1;
        }
    } else {
        /* off is above 0: cannot wrap */
        off -= 1;
    }

    ItemPointerSet(pointer, blk, off);
}
