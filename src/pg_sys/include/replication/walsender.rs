//! Twins of the macros and inline functions in
//! src/include/replication/walsender.h.

use crate::*;

/// Remember that we want to wakeup walsenders later
///
/// This is separated from doing the actual wakeup because the writeout is done
/// while holding contended locks.
///
/// ```c
/// #define WalSndWakeupRequest() \
///     do { wake_wal_senders = true; } while (0)
/// ```
#[inline(always)]
pub unsafe fn WalSndWakeupRequest() {
    wake_wal_senders = true;
}

/// wakeup walsenders if there is work to be done
///
/// ```c
/// static inline void
/// WalSndWakeupProcessRequests(bool physical, bool logical)
/// {
///     if (wake_wal_senders)
///     {
///         wake_wal_senders = false;
///         if (max_wal_senders > 0)
///             WalSndWakeup(physical, logical);
///     }
/// }
/// ```
#[inline(always)]
pub unsafe fn WalSndWakeupProcessRequests(physical: bool, logical: bool) {
    if wake_wal_senders {
        wake_wal_senders = false;
        if max_wal_senders > 0 {
            WalSndWakeup(physical, logical);
        }
    }
}
