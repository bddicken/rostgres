//! Twins of the macros in src/include/storage/shm_toc.h.

use crate::*;

/// ```c
/// #define shm_toc_initialize_estimator(e) \
///     ((e)->space_for_chunks = 0, (e)->number_of_keys = 0)
/// ```
///
/// The value is that of the C comma expression: the second assignment's.
#[inline(always)]
pub unsafe fn shm_toc_initialize_estimator(e: *mut shm_toc_estimator) -> Size {
    (*e).space_for_chunks = 0;
    (*e).number_of_keys = 0;
    (*e).number_of_keys
}

/// ```c
/// #define shm_toc_estimate_chunk(e, sz) \
///     ((e)->space_for_chunks = add_size((e)->space_for_chunks, BUFFERALIGN(sz)))
/// ```
///
/// sz is taken as the uintptr_t BUFFERALIGN converts it to; the caller
/// writes that conversion.  The value is that of the C assignment
/// expression.
#[inline(always)]
pub unsafe fn shm_toc_estimate_chunk(e: *mut shm_toc_estimator, sz: usize) -> Size {
    (*e).space_for_chunks = add_size((*e).space_for_chunks, BUFFERALIGN(sz));
    (*e).space_for_chunks
}

/// ```c
/// #define shm_toc_estimate_keys(e, cnt) \
///     ((e)->number_of_keys = add_size((e)->number_of_keys, cnt))
/// ```
///
/// cnt is taken as the Size add_size converts it to; the caller writes that
/// conversion.  The value is that of the C assignment expression.
#[inline(always)]
pub unsafe fn shm_toc_estimate_keys(e: *mut shm_toc_estimator, cnt: Size) -> Size {
    (*e).number_of_keys = add_size((*e).number_of_keys, cnt);
    (*e).number_of_keys
}
