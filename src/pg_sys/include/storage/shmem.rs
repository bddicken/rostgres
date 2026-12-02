//! Twins of the macros in src/include/storage/shmem.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// ```c
/// #define ShmemRequestStruct(...)  \
///     ShmemRequestStructWithOpts(&(ShmemStructOpts){__VA_ARGS__})
/// ```
///
/// Used as `ShmemRequestStruct!(name: n, size: s, ptr: p)`, with the field
/// names the C's designated initializers give.  A compound literal sets the
/// fields it does not name to zero, as `..zeroed()` does here.
#[macro_export]
macro_rules! ShmemRequestStruct {
    ($($field:ident : $value:expr),+ $(,)?) => {
        $crate::ShmemRequestStructWithOpts(&$crate::ShmemStructOpts {
            $($field: $value,)+
            ..unsafe { ::core::mem::zeroed::<$crate::ShmemStructOpts>() }
        })
    };
}

/*
 * A subsystem defines its `const ShmemCallbacks` as an exported Rust
 * `static`, which must be Sync; the struct's opaque_arg pointer keeps the
 * compiler from deriving that.  The C never writes such a struct after it is
 * initialized, so sharing it between threads is as safe as the C's const
 * object.
 */
unsafe impl Sync for ShmemCallbacks {}
