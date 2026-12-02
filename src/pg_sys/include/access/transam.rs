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

/// `#define EpochFromFullTransactionId(x) ((uint32) ((x).value >> 32))`
#[inline(always)]
pub fn EpochFromFullTransactionId(x: FullTransactionId) -> uint32 {
    (x.value >> 32) as uint32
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

/// `#define FullTransactionIdIsValid(x) TransactionIdIsValid(XidFromFullTransactionId(x))`
#[inline(always)]
pub fn FullTransactionIdIsValid(x: FullTransactionId) -> bool {
    TransactionIdIsValid(XidFromFullTransactionId(x))
}

/// `#define InvalidFullTransactionId FullTransactionIdFromEpochAndXid(0, InvalidTransactionId)`
pub const InvalidFullTransactionId: FullTransactionId =
    FullTransactionIdFromEpochAndXid(0, InvalidTransactionId);

/// ```c
/// static inline FullTransactionId
/// FullTransactionIdFromEpochAndXid(uint32 epoch, TransactionId xid)
/// {
///     FullTransactionId result;
///
///     result.value = ((uint64) epoch) << 32 | xid;
///
///     return result;
/// }
/// ```
///
/// xid is converted to uint64 for the `|`.
#[inline(always)]
pub const fn FullTransactionIdFromEpochAndXid(
    epoch: uint32,
    xid: TransactionId,
) -> FullTransactionId {
    let result: FullTransactionId = FullTransactionId {
        value: (epoch as uint64) << 32 | xid as uint64,
    };

    result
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

/// TransactionIdPrecedesOrEquals --- is id1 logically <= id2?
///
/// ```c
/// static inline bool
/// TransactionIdPrecedesOrEquals(TransactionId id1, TransactionId id2)
/// ```
#[inline(always)]
pub fn TransactionIdPrecedesOrEquals(id1: TransactionId, id2: TransactionId) -> bool {
    let diff: int32;

    if !TransactionIdIsNormal(id1) || !TransactionIdIsNormal(id2) {
        return id1 <= id2;
    }

    diff = id1.wrapping_sub(id2) as int32;
    diff <= 0
}

/// TransactionIdFollows --- is id1 logically > id2?
///
/// ```c
/// static inline bool
/// TransactionIdFollows(TransactionId id1, TransactionId id2)
/// ```
#[inline(always)]
pub fn TransactionIdFollows(id1: TransactionId, id2: TransactionId) -> bool {
    let diff: int32;

    if !TransactionIdIsNormal(id1) || !TransactionIdIsNormal(id2) {
        return id1 > id2;
    }

    diff = id1.wrapping_sub(id2) as int32;
    diff > 0
}

/// TransactionIdFollowsOrEquals --- is id1 logically >= id2?
///
/// ```c
/// static inline bool
/// TransactionIdFollowsOrEquals(TransactionId id1, TransactionId id2)
/// ```
#[inline(always)]
pub fn TransactionIdFollowsOrEquals(id1: TransactionId, id2: TransactionId) -> bool {
    let diff: int32;

    if !TransactionIdIsNormal(id1) || !TransactionIdIsNormal(id2) {
        return id1 >= id2;
    }

    diff = id1.wrapping_sub(id2) as int32;
    diff >= 0
}

/// For callers that just need the XID part of the next transaction ID.
///
/// ```c
/// static inline TransactionId
/// ReadNextTransactionId(void)
/// {
///     return XidFromFullTransactionId(ReadNextFullTransactionId());
/// }
/// ```
#[inline(always)]
pub unsafe fn ReadNextTransactionId() -> TransactionId {
    XidFromFullTransactionId(ReadNextFullTransactionId())
}

/// Compute FullTransactionId for the given TransactionId, assuming xid was
/// between [oldestXid, nextXid] at the time when TransamVariables->nextXid was
/// nextFullXid.  When adding calls, evaluate what prevents xid from preceding
/// oldestXid if SetTransactionIdLimit() runs between the collection of xid and
/// the collection of nextFullXid.
///
/// ```c
/// static inline FullTransactionId
/// FullTransactionIdFromAllowableAt(FullTransactionId nextFullXid,
///                                  TransactionId xid)
/// ```
#[inline(always)]
pub unsafe fn FullTransactionIdFromAllowableAt(
    nextFullXid: FullTransactionId,
    xid: TransactionId,
) -> FullTransactionId {
    let mut epoch: uint32;

    /* Special transaction ID. */
    if !TransactionIdIsNormal(xid) {
        return FullTransactionIdFromEpochAndXid(0, xid);
    }

    Assert!(TransactionIdPrecedesOrEquals(
        xid,
        XidFromFullTransactionId(nextFullXid)
    ));

    /*
     * The 64 bit result must be <= nextFullXid, since nextFullXid hadn't been
     * issued yet when xid was in the past.  The xid must therefore be from
     * the epoch of nextFullXid or the epoch before.  We know this because we
     * must remove (by freezing) an XID before assigning the XID half an epoch
     * ahead of it.
     *
     * The unlikely() branch hint is dubious.  It's perfect for the first 2^32
     * XIDs of a cluster's life.  Right at 2^32 XIDs, misprediction shoots to
     * 100%, then improves until perfection returns 2^31 XIDs later.  Since
     * current callers pass relatively-recent XIDs, expect >90% prediction
     * accuracy overall.  This favors average latency over tail latency.
     */
    epoch = EpochFromFullTransactionId(nextFullXid);
    if unlikely(xid > XidFromFullTransactionId(nextFullXid)) {
        Assert!(epoch != 0);
        /* uint32: wraps if the assertion would have failed */
        epoch = epoch.wrapping_sub(1);
    }

    FullTransactionIdFromEpochAndXid(epoch, xid)
}
