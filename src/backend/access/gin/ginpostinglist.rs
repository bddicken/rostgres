/*-------------------------------------------------------------------------
 *
 * ginpostinglist.rs
 *	  routines for dealing with posting lists.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginpostinglist.rs
 *
 * Ported from ginpostinglist.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(ginCompressPostingList(_, _, _, _));
pg_check_decl!(ginPostingListDecode(_, _));
pg_check_decl!(ginPostingListDecodeAllSegments(_, _, _));
pg_check_decl!(ginPostingListDecodeAllSegmentsToTbm(_, _, _));
pg_check_decl!(ginMergeItemPointers(_, _, _, _, _));

/*
 * #ifdef USE_ASSERT_CHECKING
 * #define CHECK_ENCODING_ROUNDTRIP
 * #endif
 */
const CHECK_ENCODING_ROUNDTRIP: bool = ASSERT_CHECKING;

/*
 * For encoding purposes, item pointers are represented as 64-bit unsigned
 * integers. The lowest 11 bits represent the offset number, and the next
 * lowest 32 bits are the block number. That leaves 21 bits unused, i.e.
 * only 43 low bits are used.
 *
 * 11 bits is enough for the offset number, because MaxHeapTuplesPerPage <
 * 2^11 on all supported block sizes. We are frugal with the bits, because
 * smaller integers use fewer bytes in the varbyte encoding, saving disk
 * space. (If we get a new table AM in the future that wants to use the full
 * range of possible offset numbers, we'll need to change this.)
 *
 * These 43-bit integers are encoded using varbyte encoding. In each byte,
 * the 7 low bits contain data, while the highest bit is a continuation bit.
 * When the continuation bit is set, the next byte is part of the same
 * integer, otherwise this is the last byte of this integer. 43 bits need
 * at most 7 bytes in this encoding:
 *
 * 0XXXXXXX
 * 1XXXXXXX 0XXXXYYY
 * 1XXXXXXX 1XXXXYYY 0YYYYYYY
 * 1XXXXXXX 1XXXXYYY 1YYYYYYY 0YYYYYYY
 * 1XXXXXXX 1XXXXYYY 1YYYYYYY 1YYYYYYY 0YYYYYYY
 * 1XXXXXXX 1XXXXYYY 1YYYYYYY 1YYYYYYY 1YYYYYYY 0YYYYYYY
 * 1XXXXXXX 1XXXXYYY 1YYYYYYY 1YYYYYYY 1YYYYYYY 1YYYYYYY 0uuuuuuY
 *
 * X = bits used for offset number
 * Y = bits used for block number
 * u = unused bit
 *
 * The bytes are in stored in little-endian order.
 *
 * An important property of this encoding is that removing an item from list
 * never increases the size of the resulting compressed posting list. Proof:
 *
 * Removing number is actually replacement of two numbers with their sum. We
 * have to prove that varbyte encoding of a sum can't be longer than varbyte
 * encoding of its summands. Sum of two numbers is at most one bit wider than
 * the larger of the summands. Widening a number by one bit enlarges its length
 * in varbyte encoding by at most one byte. Therefore, varbyte encoding of sum
 * is at most one byte longer than varbyte encoding of larger summand. Lesser
 * summand is at least one byte, so the sum cannot take more space than the
 * summands, Q.E.D.
 *
 * This property greatly simplifies VACUUM, which can assume that posting
 * lists always fit on the same page after vacuuming. Note that even though
 * that holds for removing items from a posting list, you must also be
 * careful to not cause expansion e.g. when merging uncompressed items on the
 * page into the compressed lists, when vacuuming.
 */

/*
 * How many bits do you need to encode offset number? OffsetNumber is a 16-bit
 * integer, but you can't fit that many items on a page. 11 ought to be more
 * than enough. It's tempting to derive this from MaxHeapTuplesPerPage, and
 * use the minimum number of bits, but that would require changing the on-disk
 * format if MaxHeapTuplesPerPage changes. Better to leave some slack.
 */
/* #define MaxHeapTuplesPerPageBits		11 (an int) */
const MaxHeapTuplesPerPageBits: c_int = 11;

/* Max. number of bytes needed to encode the largest supported integer. */
/* #define MaxBytesPerInteger				7 (an int) */
const MaxBytesPerInteger: c_int = 7;

#[inline(always)]
unsafe fn itemptr_to_uint64(iptr: *const ItemPointerData) -> uint64 {
    let mut val: uint64;

    Assert!(ItemPointerIsValid(iptr));
    Assert!((GinItemPointerGetOffsetNumber(iptr) as c_int) < (1 << MaxHeapTuplesPerPageBits));

    val = GinItemPointerGetBlockNumber(iptr) as uint64;
    val <<= MaxHeapTuplesPerPageBits;
    val |= GinItemPointerGetOffsetNumber(iptr) as c_int as uint64;

    val
}

#[inline(always)]
unsafe fn uint64_to_itemptr(mut val: uint64, iptr: ItemPointer) {
    GinItemPointerSetOffsetNumber(
        iptr,
        (val & (((1 << MaxHeapTuplesPerPageBits) - 1) as uint64)) as OffsetNumber,
    );
    val >>= MaxHeapTuplesPerPageBits;
    GinItemPointerSetBlockNumber(iptr, val as BlockNumber);

    Assert!(ItemPointerIsValid(iptr));
}

/*
 * Varbyte-encode 'val' into *ptr. *ptr is incremented to next integer.
 */
unsafe fn encode_varbyte(mut val: uint64, ptr: *mut *mut c_uchar) {
    let mut p: *mut c_uchar = *ptr;

    while val > 0x7F {
        *p = (0x80 | (val & 0x7F)) as c_uchar;
        p = p.add(1);
        val >>= 7;
    }
    *p = val as c_uchar;
    p = p.add(1);

    *ptr = p;
}

/*
 * Decode varbyte-encoded integer at *ptr. *ptr is incremented to next integer.
 */
unsafe fn decode_varbyte(ptr: *mut *mut c_uchar) -> uint64 {
    let mut val: uint64;
    let mut p: *mut c_uchar = *ptr;
    let mut c: uint64;

    /* 1st byte */
    c = *p as uint64;
    p = p.add(1);
    val = c & 0x7F;
    if (c & 0x80) != 0 {
        /* 2nd byte */
        c = *p as uint64;
        p = p.add(1);
        val |= (c & 0x7F) << 7;
        if (c & 0x80) != 0 {
            /* 3rd byte */
            c = *p as uint64;
            p = p.add(1);
            val |= (c & 0x7F) << 14;
            if (c & 0x80) != 0 {
                /* 4th byte */
                c = *p as uint64;
                p = p.add(1);
                val |= (c & 0x7F) << 21;
                if (c & 0x80) != 0 {
                    /* 5th byte */
                    c = *p as uint64;
                    p = p.add(1);
                    val |= (c & 0x7F) << 28;
                    if (c & 0x80) != 0 {
                        /* 6th byte */
                        c = *p as uint64;
                        p = p.add(1);
                        val |= (c & 0x7F) << 35;
                        if (c & 0x80) != 0 {
                            /* 7th byte, should not have continuation bit */
                            c = *p as uint64;
                            p = p.add(1);
                            val |= c << 42;
                            Assert!((c & 0x80) == 0);
                        }
                    }
                }
            }
        }
    }

    *ptr = p;

    val
}

/*
 * Encode a posting list.
 *
 * The encoded list is returned in a palloc'd struct, which will be at most
 * 'maxsize' bytes in size.  The number items in the returned segment is
 * returned in *nwritten. If it's not equal to nipd, not all the items fit
 * in 'maxsize', and only the first *nwritten were encoded.
 *
 * The allocated size of the returned struct is short-aligned, and the padding
 * byte at the end, if any, is zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginCompressPostingList(
    ipd: *const ItemPointerData,
    nipd: c_int,
    mut maxsize: c_int,
    nwritten: *mut c_int,
) -> *mut GinPostingList {
    let mut prev: uint64;
    let mut totalpacked: c_int;
    let maxbytes: c_int;
    let result: *mut GinPostingList;
    let mut ptr: *mut c_uchar;
    let endptr: *mut c_uchar;

    maxsize = SHORTALIGN_DOWN(maxsize as usize) as c_int;

    result = palloc(maxsize as Size) as *mut GinPostingList;

    maxbytes = (maxsize as usize).wrapping_sub(offset_of!(GinPostingList, bytes)) as c_int;
    Assert!(maxbytes > 0);

    /* Store the first special item */
    (*result).first = *ipd;

    prev = itemptr_to_uint64(&raw const (*result).first);

    ptr = (&raw mut (*result).bytes).cast::<c_uchar>();
    endptr = (&raw mut (*result).bytes)
        .cast::<c_uchar>()
        .wrapping_offset(maxbytes as isize);
    totalpacked = 1;
    while totalpacked < nipd {
        let val: uint64 = itemptr_to_uint64(ipd.add(totalpacked as usize));
        let delta: uint64 = val.wrapping_sub(prev);

        Assert!(val > prev);

        if endptr.offset_from(ptr) >= MaxBytesPerInteger as isize {
            encode_varbyte(delta, &raw mut ptr);
        } else {
            /*
             * There are less than 7 bytes left. Have to check if the next
             * item fits in that space before writing it out.
             */
            let mut buf: [c_uchar; MaxBytesPerInteger as usize] = [0; MaxBytesPerInteger as usize];
            let mut p: *mut c_uchar = (&raw mut buf).cast::<c_uchar>();

            encode_varbyte(delta, &raw mut p);
            if p.offset_from((&raw mut buf).cast::<c_uchar>()) > endptr.offset_from(ptr) {
                break; /* output is full */
            }

            memcpy(
                ptr as *mut c_void,
                (&raw mut buf) as *const c_void,
                p.offset_from((&raw mut buf).cast::<c_uchar>()) as usize,
            );
            ptr = ptr.offset(p.offset_from((&raw mut buf).cast::<c_uchar>()));
        }
        prev = val;
        totalpacked += 1;
    }
    (*result).nbytes = ptr.offset_from((&raw mut (*result).bytes).cast::<c_uchar>()) as uint16;

    /*
     * If we wrote an odd number of bytes, zero out the padding byte at the
     * end.
     */
    if (*result).nbytes as usize != SHORTALIGN((*result).nbytes as usize) {
        *(&raw mut (*result).bytes)
            .cast::<c_uchar>()
            .add((*result).nbytes as usize) = 0;
    }

    if !nwritten.is_null() {
        *nwritten = totalpacked;
    }

    Assert!(SizeOfGinPostingList(result) <= maxsize as usize);

    /*
     * Check that the encoded segment decodes back to the original items.
     */
    if CHECK_ENCODING_ROUNDTRIP {
        let mut ndecoded: c_int = 0;
        let tmp: ItemPointer = ginPostingListDecode(result, &raw mut ndecoded);

        Assert!(ndecoded == totalpacked);
        Assert!(
            memcmp(
                tmp as *const c_void,
                ipd as *const c_void,
                (ndecoded as usize).wrapping_mul(size_of::<ItemPointerData>())
            ) == 0
        );
        pfree(tmp as *mut c_void);
    }

    result
}

/*
 * Decode a compressed posting list into an array of item pointers.
 * The number of items is returned in *ndecoded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginPostingListDecode(
    plist: *mut GinPostingList,
    ndecoded_out: *mut c_int,
) -> ItemPointer {
    ginPostingListDecodeAllSegments(plist, SizeOfGinPostingList(plist) as c_int, ndecoded_out)
}

/*
 * Decode multiple posting list segments into an array of item pointers.
 * The number of items is returned in *ndecoded_out. The segments are stored
 * one after each other, with total size 'len' bytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginPostingListDecodeAllSegments(
    mut segment: *mut GinPostingList,
    len: c_int,
    ndecoded_out: *mut c_int,
) -> ItemPointer {
    let mut result: ItemPointer;
    let mut nallocated: c_int;
    let mut val: uint64;
    let endseg: *mut c_char = (segment as *mut c_char).wrapping_offset(len as isize);
    let mut ndecoded: c_int;
    let mut ptr: *mut c_uchar;
    let mut endptr: *mut c_uchar;

    /*
     * Guess an initial size of the array.
     */
    nallocated = ((*segment).nbytes as c_int).wrapping_mul(2).wrapping_add(1);
    result = palloc((nallocated as Size).wrapping_mul(size_of::<ItemPointerData>())) as ItemPointer;

    ndecoded = 0;
    while (segment as *mut c_char) < endseg {
        /* enlarge output array if needed */
        if ndecoded >= nallocated {
            nallocated = nallocated.wrapping_mul(2);
            result = repalloc(
                result as *mut c_void,
                (nallocated as Size).wrapping_mul(size_of::<ItemPointerData>()),
            ) as ItemPointer;
        }

        /* copy the first item */
        Assert!(OffsetNumberIsValid(ItemPointerGetOffsetNumber(
            &raw const (*segment).first
        )));
        Assert!(
            ndecoded == 0
                || ginCompareItemPointers(
                    &raw const (*segment).first,
                    result.add((ndecoded - 1) as usize)
                ) > 0
        );
        *result.add(ndecoded as usize) = (*segment).first;
        ndecoded += 1;

        val = itemptr_to_uint64(&raw const (*segment).first);
        ptr = (&raw mut (*segment).bytes).cast::<c_uchar>();
        endptr = (&raw mut (*segment).bytes)
            .cast::<c_uchar>()
            .wrapping_add((*segment).nbytes as usize);
        while ptr < endptr {
            /* enlarge output array if needed */
            if ndecoded >= nallocated {
                nallocated = nallocated.wrapping_mul(2);
                result = repalloc(
                    result as *mut c_void,
                    (nallocated as Size).wrapping_mul(size_of::<ItemPointerData>()),
                ) as ItemPointer;
            }

            val = val.wrapping_add(decode_varbyte(&raw mut ptr));

            uint64_to_itemptr(val, result.add(ndecoded as usize));
            ndecoded += 1;
        }
        segment = GinNextPostingListSegment(segment);
    }

    if !ndecoded_out.is_null() {
        *ndecoded_out = ndecoded;
    }
    result
}

/*
 * Add all item pointers from a bunch of posting lists to a TIDBitmap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginPostingListDecodeAllSegmentsToTbm(
    ptr: *mut GinPostingList,
    len: c_int,
    tbm: *mut TIDBitmap,
) -> c_int {
    let mut ndecoded: c_int = 0;
    let items: ItemPointer;

    items = ginPostingListDecodeAllSegments(ptr, len, &raw mut ndecoded);
    tbm_add_tuples(tbm, items, ndecoded, false);
    pfree(items as *mut c_void);

    ndecoded
}

/*
 * Merge two ordered arrays of itempointers, eliminating any duplicates.
 *
 * Returns a palloc'd array, and *nmerged is set to the number of items in
 * the result, after eliminating duplicates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginMergeItemPointers(
    a: *mut ItemPointerData,
    na: uint32,
    b: *mut ItemPointerData,
    nb: uint32,
    nmerged: *mut c_int,
) -> ItemPointer {
    let dst: *mut ItemPointerData;

    dst = palloc((na.wrapping_add(nb) as Size).wrapping_mul(size_of::<ItemPointerData>()))
        as ItemPointer;

    /*
     * If the argument arrays don't overlap, we can just append them to each
     * other.
     */
    if na == 0 || nb == 0 || ginCompareItemPointers(a.add((na - 1) as usize), b) < 0 {
        memcpy(
            dst as *mut c_void,
            a as *const c_void,
            (na as Size).wrapping_mul(size_of::<ItemPointerData>()),
        );
        memcpy(
            dst.add(na as usize) as *mut c_void,
            b as *const c_void,
            (nb as Size).wrapping_mul(size_of::<ItemPointerData>()),
        );
        *nmerged = na.wrapping_add(nb) as c_int;
    } else if ginCompareItemPointers(b.add((nb - 1) as usize), a) < 0 {
        memcpy(
            dst as *mut c_void,
            b as *const c_void,
            (nb as Size).wrapping_mul(size_of::<ItemPointerData>()),
        );
        memcpy(
            dst.add(nb as usize) as *mut c_void,
            a as *const c_void,
            (na as Size).wrapping_mul(size_of::<ItemPointerData>()),
        );
        *nmerged = na.wrapping_add(nb) as c_int;
    } else {
        let mut dptr: *mut ItemPointerData = dst;
        let mut aptr: *mut ItemPointerData = a;
        let mut bptr: *mut ItemPointerData = b;

        while aptr.offset_from(a) < na as isize && bptr.offset_from(b) < nb as isize {
            let cmp: c_int = ginCompareItemPointers(aptr, bptr);

            if cmp > 0 {
                *dptr = *bptr;
                dptr = dptr.add(1);
                bptr = bptr.add(1);
            } else if cmp == 0 {
                /* only keep one copy of the identical items */
                *dptr = *bptr;
                dptr = dptr.add(1);
                bptr = bptr.add(1);
                aptr = aptr.add(1);
            } else {
                *dptr = *aptr;
                dptr = dptr.add(1);
                aptr = aptr.add(1);
            }
        }

        while aptr.offset_from(a) < na as isize {
            *dptr = *aptr;
            dptr = dptr.add(1);
            aptr = aptr.add(1);
        }

        while bptr.offset_from(b) < nb as isize {
            *dptr = *bptr;
            dptr = dptr.add(1);
            bptr = bptr.add(1);
        }

        *nmerged = dptr.offset_from(dst) as c_int;
    }

    dst
}
