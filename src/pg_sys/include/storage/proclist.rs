//! Twins of the inline functions in src/include/storage/proclist.h.

use crate::*;

/// Initialize a proclist.
///
/// ```c
/// static inline void
/// proclist_init(proclist_head *list)
/// {
///     list->head = list->tail = INVALID_PROC_NUMBER;
/// }
/// ```
///
/// `INVALID_PROC_NUMBER` is `(-1)`, an int, as ProcNumber is.
#[inline(always)]
pub unsafe fn proclist_init(list: *mut proclist_head) {
    (*list).tail = INVALID_PROC_NUMBER;
    (*list).head = (*list).tail;
}
