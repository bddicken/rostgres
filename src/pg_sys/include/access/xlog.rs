//! Twins of the macros in src/include/access/xlog.h.

use crate::*;

/// Do we need to WAL-log information required only for logical replication?
///
/// ```c
/// #define XLogLogicalInfoActive() \
///      (wal_level >= WAL_LEVEL_LOGICAL || XLogLogicalInfo)
/// ```
///
/// wal_level is an int and WAL_LEVEL_LOGICAL an enumerator of WalLevel; the
/// C compares them as ints.  The C expression is an int used as a truth
/// value.
#[inline(always)]
pub unsafe fn XLogLogicalInfoActive() -> bool {
    wal_level >= WAL_LEVEL_LOGICAL as core::ffi::c_int || XLogLogicalInfo
}
