//! Twins for src/include/storage/aio.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/*
 * An AIO target defines its `const PgAioTargetInfo` (storage/smgr/smgr.c:
 * aio_smgr_target_info) as an exported Rust `static`, which must be Sync;
 * the struct's name pointer keeps the compiler from deriving that.  The C
 * never writes such a struct after it is initialized, so sharing it between
 * threads is as safe as the C's const object.
 */
unsafe impl Sync for PgAioTargetInfo {}
