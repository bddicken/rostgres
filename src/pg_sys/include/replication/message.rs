//! Twins of the macros in src/include/replication/message.h.

use crate::*;

/* added by e53 */

/// `#define SizeOfLogicalMessage (offsetof(xl_logical_message, message))`
///
/// A size_t, as offsetof gives.
pub const SizeOfLogicalMessage: Size = core::mem::offset_of!(xl_logical_message, message);
