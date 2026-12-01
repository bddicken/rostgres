//! Twins of the inline functions in src/include/utils/arrayaccess.h.
//!
//! The struct array_iter comes from bindgen.

use core::ffi::*;

use crate::*;

/*
 * Functions for iterating through elements of a flat or expanded array.
 * These require a state struct "array_iter iter".
 *
 * Use "array_iter_setup(&iter, arrayptr, ...);" to prepare to iterate,
 * and "datumvar = array_iter_next(&iter, &isnullvar, index);" to fetch
 * the next element into datumvar/isnullvar.
 * "index" must be the zero-origin element number; we make caller provide
 * this since caller is generally counting the elements anyway.  Despite
 * that, these functions can only fetch elements sequentially.
 */

/// ```c
/// static inline void
/// array_iter_setup(array_iter *it, AnyArrayType *a,
///                  int elmlen, bool elmbyval, char elmalign)
/// ```
#[inline(always)]
pub unsafe fn array_iter_setup(
    it: *mut array_iter,
    a: *mut AnyArrayType,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) {
    if VARATT_IS_EXPANDED_HEADER(a) {
        if !(*a).xpn.dvalues.is_null() {
            (*it).datumptr = (*a).xpn.dvalues;
            (*it).isnullptr = (*a).xpn.dnulls;
            /* we must fill all fields to prevent compiler warnings */
            (*it).dataptr = core::ptr::null_mut();
            (*it).bitmapptr = core::ptr::null_mut();
        } else {
            /* Work with flat array embedded in the expanded datum */
            (*it).datumptr = core::ptr::null_mut();
            (*it).isnullptr = core::ptr::null_mut();
            (*it).dataptr = ARR_DATA_PTR((*a).xpn.fvalue);
            (*it).bitmapptr = ARR_NULLBITMAP((*a).xpn.fvalue);
        }
    } else {
        (*it).datumptr = core::ptr::null_mut();
        (*it).isnullptr = core::ptr::null_mut();
        (*it).dataptr = ARR_DATA_PTR(a as *mut ArrayType);
        (*it).bitmapptr = ARR_NULLBITMAP(a as *mut ArrayType);
    }
    (*it).bitmask = 1;
    (*it).elmlen = elmlen;
    (*it).elmbyval = elmbyval;
    (*it).elmalignby = typalign_to_alignby(elmalign);
}

/// ```c
/// static inline Datum
/// array_iter_next(array_iter *it, bool *isnull, int i)
/// ```
///
/// The C passes the `char *` dataptr as the cur_offset of
/// att_addlength_pointer and att_nominal_alignby; its address is computed
/// with as a uintptr_t and put back with `with_addr`.  The uint8 bitmap
/// byte is promoted to int for the `&`.
#[inline(always)]
pub unsafe fn array_iter_next(it: *mut array_iter, isnull: *mut bool, i: c_int) -> Datum {
    let ret: Datum;

    if !(*it).datumptr.is_null() {
        ret = *(*it).datumptr.offset(i as isize);
        *isnull = if !(*it).isnullptr.is_null() {
            *(*it).isnullptr.offset(i as isize)
        } else {
            false
        };
    } else {
        if !(*it).bitmapptr.is_null() && (*(*it).bitmapptr as c_int & (*it).bitmask) == 0 {
            *isnull = true;
            ret = 0 as Datum;
        } else {
            *isnull = false;
            ret = fetch_att((*it).dataptr, (*it).elmbyval, (*it).elmlen);
            (*it).dataptr = (*it).dataptr.with_addr(att_addlength_pointer(
                (*it).dataptr.addr(),
                (*it).elmlen,
                (*it).dataptr,
            ));
            (*it).dataptr = (*it).dataptr.with_addr(att_nominal_alignby(
                (*it).dataptr.addr(),
                (*it).elmalignby as usize,
            ));
        }
        (*it).bitmask <<= 1;
        if (*it).bitmask == 0x100 {
            if !(*it).bitmapptr.is_null() {
                (*it).bitmapptr = (*it).bitmapptr.add(1);
            }
            (*it).bitmask = 1;
        }
    }

    ret
}
