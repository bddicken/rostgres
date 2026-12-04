//! Twins of the macros in src/include/access/multixact.h.

use crate::*;

/// `#define InvalidMultiXactId ((MultiXactId) 0)`
pub const InvalidMultiXactId: MultiXactId = 0;

/// `#define FirstMultiXactId ((MultiXactId) 1)`
pub const FirstMultiXactId: MultiXactId = 1;

/// `#define MultiXactIdIsValid(multi) ((multi) != InvalidMultiXactId)`
///
/// The C macro compares any integer with the MultiXactId constant; the twin
/// takes a MultiXactId (uint32), the type of every caller's argument.
#[inline(always)]
pub fn MultiXactIdIsValid(multi: MultiXactId) -> bool {
    multi != InvalidMultiXactId
}

/// Decide which of two MultiXactIds is earlier.
///
/// XXX do we need to do something special for InvalidMultiXactId?
/// (Doesn't look like it.)
///
/// ```c
/// static inline bool
/// MultiXactIdPrecedes(MultiXactId multi1, MultiXactId multi2)
/// {
///     int32       diff = (int32) (multi1 - multi2);
///
///     return (diff < 0);
/// }
/// ```
///
/// The subtraction is in uint32 and wraps, as the C's does.
#[inline(always)]
pub fn MultiXactIdPrecedes(multi1: MultiXactId, multi2: MultiXactId) -> bool {
    let diff: int32 = multi1.wrapping_sub(multi2) as int32;

    diff < 0
}

/// MultiXactIdPrecedesOrEquals -- is multi1 logically <= multi2?
///
/// XXX do we need to do something special for InvalidMultiXactId?
/// (Doesn't look like it.)
///
/// ```c
/// static inline bool
/// MultiXactIdPrecedesOrEquals(MultiXactId multi1, MultiXactId multi2)
/// {
///     int32       diff = (int32) (multi1 - multi2);
///
///     return (diff <= 0);
/// }
/// ```
///
/// The subtraction is in uint32 and wraps, as the C's does.
#[inline(always)]
pub fn MultiXactIdPrecedesOrEquals(multi1: MultiXactId, multi2: MultiXactId) -> bool {
    let diff: int32 = multi1.wrapping_sub(multi2) as int32;

    diff <= 0
}

/* added by e47 */

/// `#define MaxMultiXactId ((MultiXactId) 0xFFFFFFFF)`
pub const MaxMultiXactId: MultiXactId = 0xFFFFFFFF;
/* added by e51 */

/// does a status value correspond to a tuple update?
///
/// ```c
/// #define ISUPDATE_from_mxstatus(status) \
///             ((status) > MultiXactStatusForUpdate)
/// ```
///
/// A comparison, an int that is 0 or 1; every caller uses it as a truth
/// value.  Every caller passes a MultiXactStatus.
#[inline(always)]
pub fn ISUPDATE_from_mxstatus(status: MultiXactStatus) -> bool {
    status > MultiXactStatusForUpdate
}

/// `#define SizeOfMultiXactCreate (offsetof(xl_multixact_create, members))`
///
/// A size_t: 20.
pub const SizeOfMultiXactCreate: usize = core::mem::offset_of!(xl_multixact_create, members);

/// `#define SizeOfMultiXactTruncate (sizeof(xl_multixact_truncate))`
///
/// A size_t: 16.
pub const SizeOfMultiXactTruncate: usize = core::mem::size_of::<xl_multixact_truncate>();

const _: () = assert!(SizeOfMultiXactCreate == 20);
const _: () = assert!(SizeOfMultiXactTruncate == 16);
