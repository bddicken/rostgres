//! Twins of the inline functions in src/include/access/heapam.h.

use core::ffi::*;

use crate::*;

/* added by e32 */

/// heap_execute_freeze_tuple
///      Execute the prepared freezing of a tuple with caller's freeze plan.
///
/// Caller is responsible for ensuring that no other backend can access the
/// storage underlying this tuple, either by holding an exclusive lock on the
/// buffer containing it (which is what lazy VACUUM does), or by having it be
/// in private storage (which is what CLUSTER and friends do).
///
/// ```c
/// static inline void
/// heap_execute_freeze_tuple(HeapTupleHeader tuple, HeapTupleFreeze *frz)
/// {
///     HeapTupleHeaderSetXmax(tuple, frz->xmax);
///
///     if (frz->frzflags & XLH_FREEZE_XVAC)
///         HeapTupleHeaderSetXvac(tuple, FrozenTransactionId);
///
///     if (frz->frzflags & XLH_INVALID_XVAC)
///         HeapTupleHeaderSetXvac(tuple, InvalidTransactionId);
///
///     tuple->t_infomask = frz->t_infomask;
///     tuple->t_infomask2 = frz->t_infomask2;
/// }
/// ```
///
/// frzflags is a uint8, promoted to int before each mask (an int).
#[inline(always)]
pub unsafe fn heap_execute_freeze_tuple(tuple: HeapTupleHeader, frz: *mut HeapTupleFreeze) {
    HeapTupleHeaderSetXmax(tuple, (*frz).xmax);

    if ((*frz).frzflags as c_int & XLH_FREEZE_XVAC) != 0 {
        HeapTupleHeaderSetXvac(tuple, FrozenTransactionId);
    }

    if ((*frz).frzflags as c_int & XLH_INVALID_XVAC) != 0 {
        HeapTupleHeaderSetXvac(tuple, InvalidTransactionId);
    }

    (*tuple).t_infomask = (*frz).t_infomask;
    (*tuple).t_infomask2 = (*frz).t_infomask2;
}
