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

/// ```c
/// #define ShmemRequestHash(...)  \
///     ShmemRequestHashWithOpts(&(ShmemHashOpts){__VA_ARGS__})
/// ```
///
/// Used as `ShmemRequestHash!(name: n, ptr: p, nelems: e, hash_info: h,
/// hash_flags: f)`, as ShmemRequestStruct! is.  The C's nested designators
/// (`.hash_info.keysize = ...`) become a HASHCTL value written out by the
/// caller with the fields it names and the others zeroed, as the compound
/// literal zeroes them.
#[macro_export]
macro_rules! ShmemRequestHash {
    ($($field:ident : $value:expr),+ $(,)?) => {
        $crate::ShmemRequestHashWithOpts(&$crate::ShmemHashOpts {
            $($field: $value,)+
            ..unsafe { ::core::mem::zeroed::<$crate::ShmemHashOpts>() }
        })
    };
}
