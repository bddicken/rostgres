//! Twins of the macros in src/include/access/detoast.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// Macro to fetch the possibly-unaligned contents of an EXTERNAL datum
/// into a local "varatt_external" toast pointer.  This should be
/// just a memcpy, but some versions of gcc seem to produce broken code
/// that assumes the datum contents are aligned.  Introducing an explicit
/// intermediate "varattrib_1b_e *" variable seems to fix it.
///
/// ```c
/// #define VARATT_EXTERNAL_GET_POINTER(toast_pointer, attr) \
/// do { \
///     varattrib_1b_e *attre = (varattrib_1b_e *) (attr); \
///     Assert(VARATT_IS_EXTERNAL(attre)); \
///     Assert(VARSIZE_EXTERNAL(attre) == sizeof(toast_pointer) + VARHDRSZ_EXTERNAL); \
///     memcpy(&(toast_pointer), VARDATA_EXTERNAL(attre), sizeof(toast_pointer)); \
/// } while (0)
/// ```
///
/// The macro names its first argument as an lvalue; the twin takes its
/// address, and `sizeof(toast_pointer)` is the size of the pointee type.
#[inline(always)]
pub unsafe fn VARATT_EXTERNAL_GET_POINTER<P, T>(toast_pointer: *mut P, attr: *const T) {
    let attre: *mut varattrib_1b_e = attr as *mut varattrib_1b_e;
    crate::Assert!(VARATT_IS_EXTERNAL(attre));
    crate::Assert!(VARSIZE_EXTERNAL(attre) == size_of::<P>() + VARHDRSZ_EXTERNAL);
    crate::libc::memcpy(
        toast_pointer as *mut c_void,
        VARDATA_EXTERNAL(attre) as *const c_void,
        size_of::<P>(),
    );
}

/// `#define TOAST_POINTER_SIZE (VARHDRSZ_EXTERNAL + sizeof(varatt_external))`
///
/// A size_t.
pub const TOAST_POINTER_SIZE: Size = VARHDRSZ_EXTERNAL + size_of::<varatt_external>();

const _: () = assert!(TOAST_POINTER_SIZE == 18);

/* added by e74 */

/// Size of an EXTERNAL datum that contains an indirection pointer
///
/// `#define INDIRECT_POINTER_SIZE (VARHDRSZ_EXTERNAL + sizeof(varatt_indirect))`
///
/// A size_t.
pub const INDIRECT_POINTER_SIZE: Size = VARHDRSZ_EXTERNAL + size_of::<varatt_indirect>();

const _: () = assert!(INDIRECT_POINTER_SIZE == 10);
