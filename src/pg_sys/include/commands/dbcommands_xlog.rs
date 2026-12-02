//! Twins of the macros in src/include/commands/dbcommands_xlog.h.

use core::mem::offset_of;

use crate::*;

/// ```c
/// #define MinSizeOfDbaseDropRec offsetof(xl_dbase_drop_rec, tablespace_ids)
/// ```
///
/// A size_t in C (in BLOCKLIST).
pub const MinSizeOfDbaseDropRec: usize = offset_of!(xl_dbase_drop_rec, tablespace_ids);
