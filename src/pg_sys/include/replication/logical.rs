//! Twins of the macros in src/include/replication/logical.h.

use crate::*;

/* added by e62 */

/// ```c
/// #define LogicalDecodingLogLevel() \
///     (AmRegularBackendProcess() ? DEBUG1 : LOG)
/// ```
///
/// DEBUG1 and LOG are plain ints; the conditional is an int.
#[inline(always)]
pub unsafe fn LogicalDecodingLogLevel() -> core::ffi::c_int {
    if AmRegularBackendProcess() {
        DEBUG1
    } else {
        LOG
    }
}
