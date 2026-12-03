//! Twins of the macros in src/include/storage/standby.h.

use crate::*;

/// `#define MinSizeOfXactRunningXacts offsetof(xl_running_xacts, xids)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactRunningXacts: usize = core::mem::offset_of!(xl_running_xacts, xids);
