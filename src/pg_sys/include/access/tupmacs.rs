//! Twins of the macros and inline functions in src/include/access/tupmacs.h.

use core::ffi::*;

use crate::libc::strlen;
use crate::*;

/// Check a tuple's null bitmap to determine whether the attribute is null.
/// Note that a 0 in the null bitmap indicates a null, while 1 indicates
/// non-null.
///
/// ```c
/// static inline bool
/// att_isnull(int ATT, const uint8 *BITS)
/// {
///     return !(BITS[ATT >> 3] & (1 << (ATT & 0x07)));
/// }
/// ```
///
/// The uint8 is promoted to int for the `&`.
#[inline(always)]
pub unsafe fn att_isnull(ATT: c_int, BITS: *const uint8) -> bool {
    (*BITS.offset((ATT >> 3) as isize) as c_int & (1 << (ATT & 0x07))) == 0
}

/// populate_isnull_array
///     Transform a tuple's null bitmap into a boolean array.
///
/// Caller must ensure that the isnull array is sized so it contains
/// at least as many elements as there are bits in the 'bits' array.
/// Callers should be aware that isnull is populated 8 elements at a time,
/// effectively as if natts is rounded up to the next multiple of 8.
///
/// ```c
/// static inline void
/// populate_isnull_array(const uint8 *bits, int natts, bool *isnull)
/// {
///     int         nbytes = (natts + 7) >> 3;
/// #define SPREAD_BITS_MULTIPLIER_32 0x204081U
///
///     for (int i = 0; i < nbytes; i++, isnull += 8)
///     {
///         uint64      isnull_8;
///         uint8       nullbyte = ~bits[i];
///
///         isnull_8 = (nullbyte & 0xf) * SPREAD_BITS_MULTIPLIER_32;
///         isnull_8 |= ((uint64) ((nullbyte >> 4) * SPREAD_BITS_MULTIPLIER_32)) << 32;
///         isnull_8 &= UINT64CONST(0x0101010101010101);
/// #ifdef WORDS_BIGENDIAN
///         isnull_8 = pg_bswap64(isnull_8);
/// #endif
///         memcpy(isnull, &isnull_8, sizeof(uint64));
///     }
/// }
/// ```
///
/// `~bits[i]` is computed in int and truncated to the uint8.  `nullbyte &
/// 0xf` and `nullbyte >> 4` are ints, converted to unsigned int for the
/// product with the `U` constant; the products (at most 15 * 0x204081) do
/// not wrap.  The header's comments are kept in the body.
#[inline(always)]
pub unsafe fn populate_isnull_array(bits: *const uint8, natts: c_int, mut isnull: *mut bool) {
    let nbytes: c_int = natts.wrapping_add(7) >> 3;

    /*
     * Multiplying the inverted NULL bitmap byte by this value results in the
     * lowest bit in each byte being set the same as each bit of the inverted
     * byte.  We perform this as 2 32-bit operations rather than a single
     * 64-bit operation as multiplying by the required value to do this in
     * 64-bits would result in overflowing a uint64 in some cases.
     *
     * XXX if we ever require BMI2 (-march=x86-64-v3), then this could be done
     * more efficiently on most X86-64 CPUs with the PDEP instruction.  Beware
     * that some chips (e.g. AMD's Zen2) are horribly inefficient at PDEP.
     */
    /* #define SPREAD_BITS_MULTIPLIER_32 0x204081U: the typed twin below */

    let mut i: c_int = 0;
    while i < nbytes {
        let mut isnull_8: uint64;
        let nullbyte: uint8 = !(*bits.offset(i as isize) as c_int) as uint8;

        /* Convert the lower 4 bits of NULL bitmap word into a 64 bit int */
        isnull_8 =
            ((nullbyte as c_int & 0xf) as c_uint).wrapping_mul(SPREAD_BITS_MULTIPLIER_32) as uint64;

        /*
         * Convert the upper 4 bits of NULL bitmap word into a 64 bit int,
         * shift into the upper 32 bit and bitwise-OR with the result of the
         * lower 4 bits.
         */
        isnull_8 |= (((nullbyte as c_int >> 4) as c_uint).wrapping_mul(SPREAD_BITS_MULTIPLIER_32)
            as uint64)
            << 32;

        /* Mask out all other bits apart from the lowest bit of each byte. */
        isnull_8 &= 0x0101010101010101u64;

        #[cfg(WORDS_BIGENDIAN)]
        {
            /*
             * Fix byte order on big-endian machines before copying to the array.
             */
            isnull_8 = pg_bswap64(isnull_8);
        }
        crate::libc::memcpy(
            isnull.cast::<c_void>(),
            (&raw const isnull_8).cast::<c_void>(),
            size_of::<uint64>(),
        );
        i += 1;
        isnull = isnull.offset(8);
    }
}

/// `#define SPREAD_BITS_MULTIPLIER_32 0x204081U`, defined inside
/// populate_isnull_array; an unsigned int (BLOCKLIST).
pub const SPREAD_BITS_MULTIPLIER_32: c_uint = 0x204081;

/// Given an attbyval and an attlen from either a Form_pg_attribute or
/// CompactAttribute and a pointer into a tuple's data area, return the
/// correct value or pointer.
///
/// `#define fetchatt(A,T) fetch_att(T, (A)->attbyval, (A)->attlen)`
///
/// The macro takes either struct; this twin is for a CompactAttribute, the
/// one fastgetattr passes.  attlen (int16) is promoted to int.
#[inline(always)]
pub unsafe fn fetchatt<P>(A: *const CompactAttribute, T: *const P) -> Datum {
    fetch_att(T, (*A).attbyval, (*A).attlen as c_int)
}

/// Same, but work from byval/len parameters rather than Form_pg_attribute.
///
/// ```c
/// static inline Datum
/// fetch_att(const void *T, bool attbyval, int attlen)
/// {
///     if (attbyval)
///     {
///         switch (attlen)
///         {
///             case sizeof(char):
///                 return CharGetDatum(*((const char *) T));
///             case sizeof(int16):
///                 return Int16GetDatum(*((const int16 *) T));
///             case sizeof(int32):
///                 return Int32GetDatum(*((const int32 *) T));
///             case sizeof(int64):
///                 return Int64GetDatum(*((const int64 *) T));
///             default:
///                 elog(ERROR, "unsupported byval length: %d", attlen);
///                 return 0;
///         }
///     }
///     else
///         return PointerGetDatum(T);
/// }
/// ```
///
/// The case labels are size_t constants converted to the int of the switch.
/// The `return 0` after the error is never reached and is left out.
#[inline(always)]
pub unsafe fn fetch_att<P>(T: *const P, attbyval: bool, attlen: c_int) -> Datum {
    crate::pg_func!(fetch_att);
    if attbyval {
        match attlen {
            1 => return CharGetDatum(*(T as *const c_char)),
            2 => return Int16GetDatum(*(T as *const int16)),
            4 => return Int32GetDatum(*(T as *const int32)),
            8 => return Int64GetDatum(*(T as *const int64)),
            _ => {
                /* elog(ERROR, ...); see typalign_to_alignby for the form */
                crate::ereport!(
                    ERROR,
                    crate::__pg_printf!((crate::errmsg_internal) () "unsupported byval length: %d", attlen)
                );
            }
        }
    } else {
        PointerGetDatum(T)
    }
}

const _: () = assert!(
    size_of::<c_char>() == 1
        && size_of::<int16>() == 2
        && size_of::<int32>() == 4
        && size_of::<int64>() == 8
);

/// Same as fetch_att, but no error checking for invalid attlens for byval
/// types.  This is safe to use when attlen comes from CompactAttribute as we
/// validate the length when populating that struct.
///
/// ```c
/// static inline Datum
/// fetch_att_noerr(const void *T, bool attbyval, int attlen)
/// {
///     if (attbyval)
///     {
///         switch (attlen)
///         {
///             case sizeof(int32):
///                 return Int32GetDatum(*((const int32 *) T));
///             case sizeof(int16):
///                 return Int16GetDatum(*((const int16 *) T));
///             case sizeof(char):
///                 return CharGetDatum(*((const char *) T));
///             default:
///                 Assert(attlen == sizeof(int64));
///                 return Int64GetDatum(*((const int64 *) T));
///         }
///     }
///     else
///         return PointerGetDatum(T);
/// }
/// ```
///
/// The case labels are size_t constants converted to the int of the switch
/// (sizes checked next to fetch_att); the Assert compares the int converted
/// to size_t.
#[inline(always)]
pub unsafe fn fetch_att_noerr<P>(T: *const P, attbyval: bool, attlen: c_int) -> Datum {
    if attbyval {
        match attlen {
            4 => Int32GetDatum(*(T as *const int32)),
            2 => Int16GetDatum(*(T as *const int16)),
            1 => CharGetDatum(*(T as *const c_char)),
            _ => {
                crate::Assert!(attlen as usize == size_of::<int64>());
                Int64GetDatum(*(T as *const int64))
            }
        }
    } else {
        PointerGetDatum(T)
    }
}

/// align_fetch_then_add
///     Applies all the functionality of att_pointer_alignby(),
///     fetch_att_noerr() and att_addlength_pointer(), resulting in the *off
///     pointer to the perhaps unaligned number of bytes into 'tupptr', ready
///     to deform the next attribute.
///
/// tupptr: pointer to the beginning of the tuple, after the header and any
/// NULL bitmask.
/// off: offset in bytes for reading tuple data, possibly unaligned.
/// attbyval, attlen and attalignby are values from CompactAttribute.
///
/// ```c
/// static inline Datum
/// align_fetch_then_add(const char *tupptr, uint32 *off, bool attbyval, int attlen,
///                      uint8 attalignby)
/// ```
///
/// The C's types, written out: TYPEALIGN yields a uintptr_t, truncated to
/// the uint32 `*off`; `*off += attlen` converts the int to unsigned int;
/// `*off += VARSIZE_ANY(...)` and `*off += strlen(...) + 1` are computed in
/// size_t and truncated to uint32.  All of them wrap, as in C.
#[inline(always)]
pub unsafe fn align_fetch_then_add(
    tupptr: *const c_char,
    off: *mut uint32,
    attbyval: bool,
    attlen: c_int,
    attalignby: uint8,
) -> Datum {
    let res: Datum;

    if attlen > 0 {
        let offset_ptr: *const c_char;

        *off = TYPEALIGN(attalignby as usize, *off as usize) as uint32;
        offset_ptr = tupptr.add(*off as usize);
        *off = (*off).wrapping_add(attlen as uint32);
        if attbyval {
            match attlen {
                1 => return CharGetDatum(*offset_ptr),
                2 => return Int16GetDatum(*(offset_ptr as *const int16)),
                4 => return Int32GetDatum(*(offset_ptr as *const int32)),
                _ => {
                    /*
                     * populate_compact_attribute_internal() should have
                     * checked
                     */
                    crate::Assert!(attlen as usize == size_of::<int64>());
                    return Int64GetDatum(*(offset_ptr as *const int64));
                }
            }
        }
        PointerGetDatum(offset_ptr)
    } else if attlen == -1 {
        if !VARATT_IS_SHORT(tupptr.add(*off as usize)) {
            *off = TYPEALIGN(attalignby as usize, *off as usize) as uint32;
        }

        res = PointerGetDatum(tupptr.add(*off as usize));
        *off = (*off as usize).wrapping_add(VARSIZE_ANY(DatumGetPointer(res))) as uint32;
        res
    } else {
        crate::Assert!(attlen == -2);
        *off = TYPEALIGN(attalignby as usize, *off as usize) as uint32;
        res = PointerGetDatum(tupptr.add(*off as usize));
        *off = (*off as usize).wrapping_add(strlen(tupptr.add(*off as usize)).wrapping_add(1))
            as uint32;
        res
    }
}

/// first_null_attr
///     Inspect a NULL bitmap from a tuple and return the 0-based attnum of the
///     first NULL attribute.  Returns natts if no NULLs were found.
///
/// This is coded to expect that 'bits' contains at least one 0 bit somewhere
/// in the array, but not necessarily < natts.  Note that natts may be passed
/// as a value lower than the number of bits physically stored in the tuple's
/// NULL bitmap, in which case we may not find a NULL and return natts.
///
/// The reason we require at least one 0 bit somewhere in the NULL bitmap is
/// that the for loop that checks 0xFF bytes would loop to the last byte in
/// the array if all bytes were 0xFF, and the subsequent code that finds the
/// right-most 0 bit would access the first byte beyond the bitmap.  Provided
/// we find a 0 bit before then, that won't happen.  Since tuples which have no
/// NULLs don't have a NULL bitmap, this function won't get called for that
/// case.
///
/// ```c
/// static inline int
/// first_null_attr(const uint8 *bits, int natts)
/// ```
///
/// The `#ifdef USE_ASSERT_CHECKING` block is `if ASSERT_CHECKING`; its
/// local `firstnull_check` is declared in every build (only the Assert
/// reads it, and that is compiled out with it).  The uint8 is promoted to
/// int for `!= 0xFF`; `res += ...` adds at most 8 to `bytenum << 3`.
#[inline(always)]
pub unsafe fn first_null_attr(bits: *const uint8, natts: c_int) -> c_int {
    let nattByte: c_int = natts >> 3;
    let mut bytenum: c_int;
    let mut res: c_int;

    let mut firstnull_check: c_int = natts;
    if crate::ASSERT_CHECKING {
        /* Do it the slow way and check we get the same answer. */
        let mut i: c_int = 0;
        while i < natts {
            if att_isnull(i, bits) {
                firstnull_check = i;
                break;
            }
            i += 1;
        }
    }

    /* Process all bytes up to just before the byte for the natts attribute */
    bytenum = 0;
    while bytenum < nattByte {
        /* break if there's any NULL attrs (a 0 bit) */
        if *bits.offset(bytenum as isize) as c_int != 0xFF {
            break;
        }
        bytenum += 1;
    }

    /*
     * Look for the highest 0-bit in the 'bytenum' element.  To do this, we
     * promote the uint8 to uint32 before performing the bitwise NOT and
     * looking for the first 1-bit.  This works even when the byte is 0xFF, as
     * the bitwise NOT of 0xFF in 32 bits is 0xFFFFFF00, in which case
     * pg_rightmost_one_pos32() will return 8.  We may end up with a value
     * higher than natts here, but we'll fix that with the Min() below.
     */
    res = bytenum << 3;
    res = res.wrapping_add(pg_rightmost_one_pos32(
        !(*bits.offset(bytenum as isize) as uint32),
    ));

    /*
     * Since we did no masking to mask out bits beyond the natts'th bit, we
     * may have found a bit higher than natts, so we must cap res to natts
     */
    res = Min(res, natts);

    /* Ensure we got the same answer as the att_isnull() loop got */
    crate::Assert!(res == firstnull_check);

    res
}

/// typalign_to_alignby: map a TYPALIGN_xxx value to the numeric alignment
/// value it represents.  (We store TYPALIGN_xxx codes not the real alignment
/// values mainly so that initial catalog contents can be machine-independent.)
///
/// ```c
/// static inline uint8
/// typalign_to_alignby(char typalign)
/// ```
///
/// The switch compares the promoted char with character constants, all
/// ASCII, so matching on the byte gives the same answer for either
/// signedness of char.  Only the backend (non-FRONTEND) branch of the
/// default case is carried; it raises an error, so the C's `alignby = 0`
/// after it is never reached and is left out.
#[inline(always)]
pub unsafe fn typalign_to_alignby(typalign: c_char) -> uint8 {
    crate::pg_func!(typalign_to_alignby);
    let alignby: uint8;

    match typalign as u8 {
        TYPALIGN_CHAR => {
            alignby = size_of::<c_char>() as uint8;
        }
        TYPALIGN_SHORT => {
            alignby = ALIGNOF_SHORT as uint8;
        }
        TYPALIGN_INT => {
            alignby = ALIGNOF_INT as uint8;
        }
        TYPALIGN_DOUBLE => {
            alignby = ALIGNOF_DOUBLE as uint8;
        }
        _ => {
            /*
             * elog(ERROR, "invalid typalign value: %c", typalign), written
             * out as the elog! macro expands it: inside pg_sys the generated
             * errmsg_internal! macro cannot be named by path, so the checked
             * call is made through __pg_printf! directly.  The char is
             * promoted to int for %c.
             */
            crate::ereport!(
                ERROR,
                crate::__pg_printf!((crate::errmsg_internal) () "invalid typalign value: %c", typalign as c_int)
            );
        }
    }
    alignby
}

/// att_align_pointer performs the same calculation as att_align_datum,
/// but is used when walking a tuple.  attptr is the current actual data
/// pointer; when accessing a varlena field we have to "peek" to see if we
/// are looking at a pad byte or the first byte of a 1-byte-header datum.
/// (A zero byte must be either a pad byte, or the first byte of a correctly
/// aligned 4-byte length word; in either case we can align safely.  A non-zero
/// byte must be either a 1-byte length word, or the first byte of a correctly
/// aligned 4-byte length word; in either case we need not align.)
///
/// Note: some callers pass a "char *" pointer for cur_offset.  This is
/// a bit of a hack but should work all right as long as uintptr_t is the
/// correct width.
///
/// ```c
/// #define att_align_pointer(cur_offset, attalign, attlen, attptr) \
/// ( \
///     ((attlen) == -1 && VARATT_NOT_PAD_BYTE(attptr)) ? \
///     (uintptr_t) (cur_offset) : \
///     att_align_nominal(cur_offset, attalign) \
/// )
/// ```
///
/// Both arms are uintptr_t, so cur_offset is taken as one and the caller
/// writes the conversion (for a pointer, its address, put back with
/// `with_addr`).  attlen is taken as an int: callers pass an int16 or an
/// int, and the macro only compares it.
#[inline(always)]
pub unsafe fn att_align_pointer<T>(
    cur_offset: usize,
    attalign: c_char,
    attlen: c_int,
    attptr: *const T,
) -> usize {
    if attlen == -1 && VARATT_NOT_PAD_BYTE(attptr) {
        cur_offset
    } else {
        att_align_nominal(cur_offset, attalign)
    }
}

/// att_align_nominal aligns the given offset as needed for a datum of alignment
/// requirement attalign, ignoring any consideration of packed varlena datums.
/// There are three main use cases for using this macro directly:
///  * we know that the att in question is not varlena (attlen != -1);
///    in this case it is cheaper than the above macros and just as good.
///  * we need to estimate alignment padding cost abstractly, ie without
///    reference to a real tuple.  We must assume the worst case that
///    all varlenas are aligned.
///  * within arrays and multiranges, we unconditionally align varlenas (XXX this
///    should be revisited, probably).
///
/// In performance-critical loops, avoid using this macro; instead use
/// att_nominal_alignby with a pre-computed alignby value.
///
/// ```c
/// #define att_align_nominal(cur_offset, attalign) \
///     att_nominal_alignby(cur_offset, typalign_to_alignby(attalign))
/// ```
///
/// As att_nominal_alignby: the result is a uintptr_t and the caller writes
/// the conversion of cur_offset to it.  The uint8 alignment is converted to
/// uintptr_t, as TYPEALIGN does.
#[inline(always)]
pub unsafe fn att_align_nominal(cur_offset: usize, attalign: c_char) -> usize {
    att_nominal_alignby(cur_offset, typalign_to_alignby(attalign) as usize)
}

/// Similar to att_align_nominal, but accepts a number of bytes, typically from
/// CompactAttribute.attalignby to align the offset by.
///
/// `#define att_nominal_alignby(cur_offset, attalignby) TYPEALIGN(attalignby, cur_offset)`
///
/// As TYPEALIGN: both are taken as uintptr_t, and the caller writes the
/// conversions.
#[inline(always)]
pub const fn att_nominal_alignby(cur_offset: usize, attalignby: usize) -> usize {
    TYPEALIGN(attalignby, cur_offset)
}

/// att_addlength_datum increments the given offset by the space needed for
/// the given Datum variable.  attdatum is only accessed if we are dealing
/// with a variable-length attribute.
///
/// ```c
/// #define att_addlength_datum(cur_offset, attlen, attdatum) \
///     att_addlength_pointer(cur_offset, attlen, DatumGetPointer(attdatum))
/// ```
///
/// See att_addlength_pointer for the types.
#[inline(always)]
pub unsafe fn att_addlength_datum(cur_offset: Size, attlen: c_int, attdatum: Datum) -> Size {
    att_addlength_pointer(cur_offset, attlen, DatumGetPointer(attdatum))
}

/// att_addlength_pointer performs the same calculation as att_addlength_datum,
/// but is used when walking a tuple --- attptr is the pointer to the field
/// within the tuple.
///
/// ```c
/// #define att_addlength_pointer(cur_offset, attlen, attptr) \
/// ( \
///     ((attlen) > 0) ? \
///     ( \
///         (cur_offset) + (attlen) \
///     ) \
///     : (((attlen) == -1) ? \
///     ( \
///         (cur_offset) + VARSIZE_ANY(attptr) \
///     ) \
///     : \
///     ( \
///         AssertMacro((attlen) == -2), \
///         (cur_offset) + (strlen((const char *) (attptr)) + 1) \
///     )) \
/// )
/// ```
///
/// This twin is for a Size cur_offset, where every arm is computed in size_t
/// (attlen, positive in that arm, is converted to it) and wraps.  Callers
/// that pass a `char *` as cur_offset need a twin of their own.  attlen is
/// taken as an int: callers pass an int16 or an int, and the macro only
/// compares it and, when positive, adds it.
#[inline(always)]
pub unsafe fn att_addlength_pointer<T>(cur_offset: Size, attlen: c_int, attptr: *const T) -> Size {
    if attlen > 0 {
        cur_offset.wrapping_add(attlen as Size)
    } else if attlen == -1 {
        cur_offset.wrapping_add(VARSIZE_ANY(attptr))
    } else {
        crate::Assert!(attlen == -2);
        cur_offset.wrapping_add(strlen(attptr as *const c_char).wrapping_add(1))
    }
}

/// att_align_datum aligns the given offset as needed for a datum of alignment
/// requirement attalign and typlen attlen.  attdatum is the Datum variable
/// we intend to pack into a tuple (it's only accessed if we are dealing with
/// a varlena type).  Note that this assumes the Datum will be stored as-is;
/// callers that are intending to convert non-short varlena datums to short
/// format have to account for that themselves.
///
/// ```c
/// #define att_align_datum(cur_offset, attalign, attlen, attdatum) \
/// ( \
///     ((attlen) == -1 && VARATT_IS_SHORT(DatumGetPointer(attdatum))) ? \
///     (uintptr_t) (cur_offset) : \
///     att_align_nominal(cur_offset, attalign) \
/// )
/// ```
///
/// Both arms are uintptr_t, so cur_offset is taken as one and the caller
/// writes the conversion.  attlen is taken as an int: callers pass an int16
/// or an int, and the macro only compares it.
#[inline(always)]
pub unsafe fn att_align_datum(
    cur_offset: usize,
    attalign: c_char,
    attlen: c_int,
    attdatum: Datum,
) -> usize {
    if attlen == -1 && VARATT_IS_SHORT(DatumGetPointer(attdatum)) {
        cur_offset
    } else {
        att_align_nominal(cur_offset, attalign)
    }
}

/// store_att_byval is a partial inverse of fetch_att: store a given Datum
/// value into a tuple data area at the specified address.  However, it only
/// handles the byval case, because in typical usage the caller needs to
/// distinguish by-val and by-ref cases anyway, and so a do-it-all function
/// wouldn't be convenient.
///
/// ```c
/// static inline void
/// store_att_byval(void *T, Datum newdatum, int attlen)
/// {
///     switch (attlen)
///     {
///         case sizeof(char):
///             *(char *) T = DatumGetChar(newdatum);
///             break;
///         case sizeof(int16):
///             *(int16 *) T = DatumGetInt16(newdatum);
///             break;
///         case sizeof(int32):
///             *(int32 *) T = DatumGetInt32(newdatum);
///             break;
///         case sizeof(int64):
///             *(int64 *) T = DatumGetInt64(newdatum);
///             break;
///         default:
///             elog(ERROR, "unsupported byval length: %d", attlen);
///     }
/// }
/// ```
///
/// The case labels are size_t constants converted to the int of the switch
/// (sizes checked next to fetch_att).
/// The caller aligns T, as in C.
#[inline(always)]
pub unsafe fn store_att_byval<P>(T: *mut P, newdatum: Datum, attlen: c_int) {
    crate::pg_func!(store_att_byval);
    match attlen {
        1 => *(T as *mut c_char) = DatumGetChar(newdatum),
        2 => *(T as *mut int16) = DatumGetInt16(newdatum),
        4 => *(T as *mut int32) = DatumGetInt32(newdatum),
        8 => *(T as *mut int64) = DatumGetInt64(newdatum),
        _ => {
            /* elog(ERROR, ...); see typalign_to_alignby for the form */
            crate::ereport!(
                ERROR,
                crate::__pg_printf!((crate::errmsg_internal) () "unsupported byval length: %d", attlen)
            );
        }
    }
}

/// Similar to att_align_datum, but accepts a number of bytes, typically from
/// CompactAttribute.attalignby to align the Datum by.
///
/// ```c
/// #define att_datum_alignby(cur_offset, attalignby, attlen, attdatum) \
///     ( \
///     ((attlen) == -1 && VARATT_IS_SHORT(DatumGetPointer(attdatum))) ? \
///     (uintptr_t) (cur_offset) : \
///     TYPEALIGN(attalignby, cur_offset))
/// ```
///
/// Both arms are uintptr_t, so cur_offset and attalignby are taken as one
/// and the caller writes the conversions.  attlen is taken as an int:
/// callers pass an int16, and the macro only compares it.
#[inline(always)]
pub unsafe fn att_datum_alignby(
    cur_offset: usize,
    attalignby: usize,
    attlen: c_int,
    attdatum: Datum,
) -> usize {
    if attlen == -1 && VARATT_IS_SHORT(DatumGetPointer(attdatum)) {
        cur_offset
    } else {
        TYPEALIGN(attalignby, cur_offset)
    }
}

/// Similar to att_align_pointer, but accepts a number of bytes, typically from
/// CompactAttribute.attalignby to align the pointer by.
///
/// ```c
/// #define att_pointer_alignby(cur_offset, attalignby, attlen, attptr) \
///     ( \
///     ((attlen) == -1 && VARATT_NOT_PAD_BYTE(attptr)) ? \
///     (uintptr_t) (cur_offset) : \
///     TYPEALIGN(attalignby, cur_offset))
/// ```
///
/// As att_datum_alignby: the result is a uintptr_t, cur_offset and
/// attalignby are taken as one and the caller writes the conversions.
#[inline(always)]
pub unsafe fn att_pointer_alignby<T>(
    cur_offset: usize,
    attalignby: usize,
    attlen: c_int,
    attptr: *const T,
) -> usize {
    if attlen == -1 && VARATT_NOT_PAD_BYTE(attptr) {
        cur_offset
    } else {
        TYPEALIGN(attalignby, cur_offset)
    }
}

/// att_addlength_datum_overflow sets *overflow true if that occurs
/// in the addition or false otherwise.
///
/// ```c
/// #define att_addlength_datum_overflow(cur_offset, attlen, attdatum, overflow) \
///     att_addlength_pointer_overflow(cur_offset, attlen, DatumGetPointer(attdatum), overflow)
/// ```
#[inline(always)]
pub unsafe fn att_addlength_datum_overflow(
    cur_offset: Size,
    attlen: int16,
    attdatum: Datum,
    overflow: *mut bool,
) -> Size {
    att_addlength_pointer_overflow(cur_offset, attlen, DatumGetPointer(attdatum), overflow)
}

/// att_addlength_pointer_overflow: as att_addlength_pointer, but set *overflow
/// true if that occurs (false if not).  Not a full att_addlength_pointer
/// replacement, because it only allows Size as its first param, not a pointer.
///
/// ```c
/// static inline Size
/// att_addlength_pointer_overflow(Size cur_offset, int16 attlen,
///                                const void *attptr, bool *overflow)
/// {
///     Size        add;
///
///     if (attlen > 0)
///         add = attlen;
///     else if (attlen == -1)
///         add = VARSIZE_ANY(attptr);
///     else if (attlen == -2)
///         add = strlen((const char *) attptr) + 1;
///     else
///         elog(ERROR, "invalid attlen %d", attlen);
///
///     *overflow = pg_add_size_overflow(cur_offset, add, &cur_offset);
///     return cur_offset;
/// }
/// ```
#[inline(always)]
pub unsafe fn att_addlength_pointer_overflow<T>(
    mut cur_offset: Size,
    attlen: int16,
    attptr: *const T,
    overflow: *mut bool,
) -> Size {
    crate::pg_func!(att_addlength_pointer_overflow);
    let add: Size;

    if attlen > 0 {
        add = attlen as Size;
    } else if attlen == -1 {
        add = VARSIZE_ANY(attptr);
    } else if attlen == -2 {
        add = strlen(attptr as *const c_char).wrapping_add(1);
    } else {
        /* elog(ERROR, ...); see typalign_to_alignby for the form */
        crate::ereport!(
            ERROR,
            crate::__pg_printf!((crate::errmsg_internal) () "invalid attlen %d", attlen as c_int)
        );
    }

    *overflow = pg_add_size_overflow(cur_offset, add, &raw mut cur_offset);
    cur_offset
}
