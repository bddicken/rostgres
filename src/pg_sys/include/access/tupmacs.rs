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
