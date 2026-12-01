//! Twins of the macros and inline functions in src/include/access/tupmacs.h.

use core::ffi::*;

use crate::libc::strlen;
use crate::*;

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
