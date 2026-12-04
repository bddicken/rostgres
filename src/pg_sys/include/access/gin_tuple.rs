//! Twins of the inline functions in src/include/access/gin_tuple.h.

/* added by e29 */

use core::ffi::*;

use crate::*;

/// ```c
/// static inline ItemPointer
/// GinTupleGetFirst(GinTuple *tup)
/// {
///     GinPostingList *list;
///
///     list = (GinPostingList *) SHORTALIGN(tup->data + tup->keylen);
///
///     return &list->first;
/// }
/// ```
///
/// SHORTALIGN converts the pointer to a uintptr_t and rounds it up; the
/// rounded address is put back on the pointer with `with_addr`.
#[inline(always)]
pub unsafe fn GinTupleGetFirst(tup: *mut GinTuple) -> ItemPointer {
    let list: *mut GinPostingList;
    let p: *mut c_char = (&raw mut (*tup).data)
        .cast::<c_char>()
        .wrapping_add((*tup).keylen);

    list = p.with_addr(SHORTALIGN(p.addr())).cast::<GinPostingList>();

    &raw mut (*list).first
}
