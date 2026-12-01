//! Twins of the macros and inline functions in src/include/access/transam.h.

use crate::*;

/* ----------------
 *		Special transaction ID values
 * ----------------
 */

/// `#define InvalidTransactionId ((TransactionId) 0)`
pub const InvalidTransactionId: TransactionId = 0;

/// `#define FrozenTransactionId ((TransactionId) 2)`
pub const FrozenTransactionId: TransactionId = 2;

/// `#define FirstNormalTransactionId ((TransactionId) 3)`
pub const FirstNormalTransactionId: TransactionId = 3;

/* ----------------
 *		transaction ID manipulation macros
 * ----------------
 */

/// `#define TransactionIdIsValid(xid) ((xid) != InvalidTransactionId)`
///
/// As for TransactionIdIsNormal, the twin takes a TransactionId.
#[inline(always)]
pub fn TransactionIdIsValid(xid: TransactionId) -> bool {
    xid != InvalidTransactionId
}

/// `#define TransactionIdIsNormal(xid) ((xid) >= FirstNormalTransactionId)`
///
/// The C macro compares any integer with the TransactionId constant; every
/// caller passes a TransactionId (uint32), so the twin takes one.
#[inline(always)]
pub fn TransactionIdIsNormal(xid: TransactionId) -> bool {
    xid >= FirstNormalTransactionId
}

/// `#define TransactionIdEquals(id1, id2) ((id1) == (id2))`
#[inline(always)]
pub fn TransactionIdEquals(id1: TransactionId, id2: TransactionId) -> bool {
    id1 == id2
}

/// `#define XidFromFullTransactionId(x) ((uint32) (x).value)`
#[inline(always)]
pub fn XidFromFullTransactionId(x: FullTransactionId) -> uint32 {
    x.value as uint32
}

/// `#define U64FromFullTransactionId(x) ((x).value)`
#[inline(always)]
pub fn U64FromFullTransactionId(x: FullTransactionId) -> uint64 {
    x.value
}

/// `#define FullTransactionIdEquals(a, b) ((a).value == (b).value)`
#[inline(always)]
pub fn FullTransactionIdEquals(a: FullTransactionId, b: FullTransactionId) -> bool {
    a.value == b.value
}

/// `#define FullTransactionIdPrecedes(a, b) ((a).value < (b).value)`
#[inline(always)]
pub fn FullTransactionIdPrecedes(a: FullTransactionId, b: FullTransactionId) -> bool {
    a.value < b.value
}

/// `#define FullTransactionIdPrecedesOrEquals(a, b) ((a).value <= (b).value)`
#[inline(always)]
pub fn FullTransactionIdPrecedesOrEquals(a: FullTransactionId, b: FullTransactionId) -> bool {
    a.value <= b.value
}

/// `#define FullTransactionIdFollows(a, b) ((a).value > (b).value)`
#[inline(always)]
pub fn FullTransactionIdFollows(a: FullTransactionId, b: FullTransactionId) -> bool {
    a.value > b.value
}

/// `#define FullTransactionIdFollowsOrEquals(a, b) ((a).value >= (b).value)`
#[inline(always)]
pub fn FullTransactionIdFollowsOrEquals(a: FullTransactionId, b: FullTransactionId) -> bool {
    a.value >= b.value
}

/// ```c
/// static inline FullTransactionId
/// FullTransactionIdFromU64(uint64 value)
/// {
///     FullTransactionId result;
///
///     result.value = value;
///
///     return result;
/// }
/// ```
#[inline(always)]
pub fn FullTransactionIdFromU64(value: uint64) -> FullTransactionId {
    let result: FullTransactionId = FullTransactionId { value };

    result
}

/// TransactionIdPrecedes --- is id1 logically < id2?
///
/// ```c
/// static inline bool
/// TransactionIdPrecedes(TransactionId id1, TransactionId id2)
/// ```
#[inline(always)]
pub fn TransactionIdPrecedes(id1: TransactionId, id2: TransactionId) -> bool {
    /*
     * If either ID is a permanent XID then we can just do unsigned
     * comparison.  If both are normal, do a modulo-2^32 comparison.
     */
    let diff: int32;

    if !TransactionIdIsNormal(id1) || !TransactionIdIsNormal(id2) {
        return id1 < id2;
    }

    diff = id1.wrapping_sub(id2) as int32;
    diff < 0
}
