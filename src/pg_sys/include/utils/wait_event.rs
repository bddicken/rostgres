//! Twins of the static inline functions in src/include/utils/wait_event.h.

use core::ptr::write_volatile;

use crate::*;

/// ```c
/// static inline void
/// pgstat_report_wait_start(uint32 wait_event_info)
/// {
///     /*
///      * Since this is a four-byte field which is always read and written as
///      * four-bytes, updates are atomic.
///      */
///     *(volatile uint32 *) my_wait_event_info = wait_event_info;
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_report_wait_start(wait_event_info: uint32) {
    write_volatile(my_wait_event_info, wait_event_info);
}

/// ```c
/// static inline void
/// pgstat_report_wait_end(void)
/// {
///     /* see pgstat_report_wait_start() */
///     *(volatile uint32 *) my_wait_event_info = 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn pgstat_report_wait_end() {
    write_volatile(my_wait_event_info, 0);
}
