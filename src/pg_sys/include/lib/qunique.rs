//! Twins of the inline functions in src/include/lib/qunique.h.

use core::ffi::*;

use crate::libc::memcpy;

/// Remove duplicates from a pre-sorted array, according to a user-supplied
/// comparator.  Usually the array should have been sorted with qsort() using
/// the same arguments.  Return the new size.
///
/// ```c
/// static inline size_t
/// qunique(void *array, size_t elements, size_t width,
///         int (*compare) (const void *, const void *))
/// ```
#[inline(always)]
pub unsafe fn qunique<T>(
    array: *mut T,
    elements: usize,
    width: usize,
    compare: unsafe extern "C" fn(*const c_void, *const c_void) -> c_int,
) -> usize {
    let bytes: *mut c_char = array as *mut c_char;
    let mut i: usize;
    let mut j: usize;

    if elements <= 1 {
        return elements;
    }

    i = 1;
    j = 0;
    while i < elements {
        /* the second operand is the C's "++j != i" */
        if compare(
            bytes.add(i * width) as *const c_void,
            bytes.add(j * width) as *const c_void,
        ) != 0
            && {
                j += 1;
                j != i
            }
        {
            memcpy(
                bytes.add(j * width) as *mut c_void,
                bytes.add(i * width) as *const c_void,
                width,
            );
        }
        i += 1;
    }

    j + 1
}
