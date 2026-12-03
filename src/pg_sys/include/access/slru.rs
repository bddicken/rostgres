//! Twins of the macros and inline functions in src/include/access/slru.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// ```c
/// static inline LWLock *
/// SimpleLruGetBankLock(SlruDesc *ctl, int64 pageno)
/// {
///     int         bankno;
///
///     Assert(ctl->nbanks != 0);
///     bankno = pageno % ctl->nbanks;
///     return &(ctl->shared->bank_locks[bankno].lock);
/// }
/// ```
///
/// Get the SLRU bank lock for given SlruCtl and the pageno.
///
/// This lock needs to be acquired to access the slru buffer slots in the
/// respective bank.
///
/// The remainder is computed in int64 (nbanks, a uint16, is promoted) and
/// converted to int on assignment, as in the C.
#[inline(always)]
pub unsafe fn SimpleLruGetBankLock(ctl: *mut SlruDesc, pageno: int64) -> *mut LWLock {
    let bankno: c_int;

    Assert!((*ctl).nbanks != 0);
    bankno = (pageno % ((*ctl).nbanks as int64)) as c_int;
    &raw mut (*(*(*ctl).shared).bank_locks.offset(bankno as isize)).lock
}

/// ```c
/// #define SimpleLruRequest(...)  \
///     SimpleLruRequestWithOpts(&(SlruOpts){__VA_ARGS__})
/// ```
///
/// Used as `SimpleLruRequest!(desc: d, name: n, Dir: dir, ...)`, with the
/// field names the C's designated initializers give.  A compound literal sets
/// the fields it does not name to zero, as `..zeroed()` does here.
#[macro_export]
macro_rules! SimpleLruRequest {
    ($($field:ident : $value:expr),+ $(,)?) => {
        $crate::SimpleLruRequestWithOpts(&$crate::SlruOpts {
            $($field: $value,)+
            ..unsafe { ::core::mem::zeroed::<$crate::SlruOpts>() }
        })
    };
}

/// ```c
/// #ifdef USE_ASSERT_CHECKING
/// extern void SlruPagePrecedesUnitTests(SlruDesc *ctl, int per_page);
/// #else
/// #define SlruPagePrecedesUnitTests(ctl, per_page) do {} while (0)
/// #endif
/// ```
///
/// Without assertions the macro does nothing; with them the function comes
/// from the bindings.
#[cfg(not(USE_ASSERT_CHECKING))]
#[inline(always)]
pub fn SlruPagePrecedesUnitTests(_ctl: *mut SlruDesc, _per_page: c_int) {}
