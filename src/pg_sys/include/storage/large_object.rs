//! Twins of the macros in src/include/storage/large_object.h.

use crate::*;

/// Maximum length in bytes for a large object.  To make this larger, we'd
/// have to widen pg_largeobject.pageno as well as various internal variables.
///
/// `#define MAX_LARGE_OBJECT_SIZE ((int64) INT_MAX * LOBLKSIZE)`
pub const MAX_LARGE_OBJECT_SIZE: int64 = crate::libc::INT_MAX as int64 * LOBLKSIZE as int64;
