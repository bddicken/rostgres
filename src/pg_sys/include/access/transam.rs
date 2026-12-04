//! Twins of the macros and inline functions in src/include/access/transam.h.

use crate::*;

/* ----------------
 *		Special transaction ID values
 * ----------------
 */

/// `#define InvalidTransactionId ((TransactionId) 0)`
pub const InvalidTransactionId: TransactionId = 0;

/// `#define BootstrapTransactionId ((TransactionId) 1)`
pub const BootstrapTransactionId: TransactionId = 1;

/// `#define FrozenTransactionId ((TransactionId) 2)`
pub const FrozenTransactionId: TransactionId = 2;

/// `#define FirstNormalTransactionId ((TransactionId) 3)`
pub const FirstNormalTransactionId: TransactionId = 3;

/// `#define MaxTransactionId ((TransactionId) 0xFFFFFFFF)`
pub const MaxTransactionId: TransactionId = 0xFFFFFFFF;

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

/// `#define FirstNormalFullTransactionId FullTransactionIdFromEpochAndXid(0, FirstNormalTransactionId)`
pub const FirstNormalFullTransactionId: FullTransactionId =
    FullTransactionIdFromEpochAndXid(0, FirstNormalTransactionId);

/// `#define FullTransactionIdIsNormal(x) FullTransactionIdFollowsOrEquals(x, FirstNormalFullTransactionId)`
#[inline(always)]
pub fn FullTransactionIdIsNormal(x: FullTransactionId) -> bool {
    FullTransactionIdFollowsOrEquals(x, FirstNormalFullTransactionId)
}

/// advance a transaction ID variable, handling wraparound correctly
///
/// ```c
/// #define TransactionIdAdvance(dest)  \
///     do { \
///         (dest)++; \
///         if ((dest) < FirstNormalTransactionId) \
///             (dest) = FirstNormalTransactionId; \
///     } while(0)
/// ```
///
/// The macro assigns to its argument; the twin takes its address.  The
/// increment is in TransactionId (uint32) and wraps.
#[inline(always)]
pub unsafe fn TransactionIdAdvance(dest: *mut TransactionId) {
    *dest = (*dest).wrapping_add(1);
    if *dest < FirstNormalTransactionId {
        *dest = FirstNormalTransactionId;
    }
}

/// Retreat a FullTransactionId variable, stepping over xids that would appear
/// to be special only when viewed as 32bit XIDs.
///
/// ```c
/// static inline void
/// FullTransactionIdRetreat(FullTransactionId *dest)
/// ```
#[inline(always)]
pub unsafe fn FullTransactionIdRetreat(dest: *mut FullTransactionId) {
    (*dest).value = (*dest).value.wrapping_sub(1);

    /*
     * In contrast to 32bit XIDs don't step over the "actual" special xids.
     * For 64bit xids these can't be reached as part of a wraparound as they
     * can in the 32bit case.
     */
    if FullTransactionIdPrecedes(*dest, FirstNormalFullTransactionId) {
        return;
    }

    /*
     * But we do need to step over XIDs that'd appear special only for 32bit
     * XIDs.
     */
    while XidFromFullTransactionId(*dest) < FirstNormalTransactionId {
        (*dest).value = (*dest).value.wrapping_sub(1);
    }
}

/// Advance a FullTransactionId variable, stepping over xids that would appear
/// to be special only when viewed as 32bit XIDs.
///
/// ```c
/// static inline void
/// FullTransactionIdAdvance(FullTransactionId *dest)
/// ```
#[inline(always)]
pub unsafe fn FullTransactionIdAdvance(dest: *mut FullTransactionId) {
    (*dest).value = (*dest).value.wrapping_add(1);

    /* see FullTransactionIdAdvance() */
    if FullTransactionIdPrecedes(*dest, FirstNormalFullTransactionId) {
        return;
    }

    while XidFromFullTransactionId(*dest) < FirstNormalTransactionId {
        (*dest).value = (*dest).value.wrapping_add(1);
    }
}

/// back up a transaction ID variable, handling wraparound correctly
///
/// ```c
/// #define TransactionIdRetreat(dest)  \
///     do { \
///         (dest)--; \
///     } while ((dest) < FirstNormalTransactionId)
/// ```
///
/// The macro assigns to its argument; the twin takes its address.  The
/// decrement is in TransactionId (uint32) and wraps.
#[inline(always)]
pub unsafe fn TransactionIdRetreat(dest: *mut TransactionId) {
    loop {
        *dest = (*dest).wrapping_sub(1);
        if *dest >= FirstNormalTransactionId {
            break;
        }
    }
}

/// compare two XIDs already known to be normal; this is a macro for speed
///
/// ```c
/// #define NormalTransactionIdPrecedes(id1, id2) \
///     (AssertMacro(TransactionIdIsNormal(id1) && TransactionIdIsNormal(id2)), \
///     (int32) ((id1) - (id2)) < 0)
/// ```
///
/// Every caller passes two TransactionIds, so the subtraction is in uint32.
#[inline(always)]
pub unsafe fn NormalTransactionIdPrecedes(id1: TransactionId, id2: TransactionId) -> bool {
    /* AssertMacro */
    crate::Assert!(TransactionIdIsNormal(id1) && TransactionIdIsNormal(id2));
    (id1.wrapping_sub(id2) as int32) < 0
}

/// `#define AssertTransactionIdInAllowableRange(xid) ((void)true)`
///
/// Without USE_ASSERT_CHECKING the header defines the name as a macro that
/// does nothing; with it, it is a function of varsup.c, in the bindings.
#[cfg(not(USE_ASSERT_CHECKING))]
#[inline(always)]
pub unsafe fn AssertTransactionIdInAllowableRange(_xid: TransactionId) {}

/// return the older of the two IDs
///
/// ```c
/// static inline TransactionId
/// TransactionIdOlder(TransactionId a, TransactionId b)
/// ```
#[inline(always)]
pub fn TransactionIdOlder(a: TransactionId, b: TransactionId) -> TransactionId {
    if !TransactionIdIsValid(a) {
        return b;
    }

    if !TransactionIdIsValid(b) {
        return a;
    }

    if TransactionIdPrecedes(a, b) {
        return a;
    }
    b
}

/// return the newer of the two IDs
///
/// ```c
/// static inline FullTransactionId
/// FullTransactionIdNewer(FullTransactionId a, FullTransactionId b)
/// ```
#[inline(always)]
pub fn FullTransactionIdNewer(a: FullTransactionId, b: FullTransactionId) -> FullTransactionId {
    if !FullTransactionIdIsValid(a) {
        return b;
    }

    if !FullTransactionIdIsValid(b) {
        return a;
    }

    if FullTransactionIdFollows(a, b) {
        return a;
    }
    b
}

/* added by e62 */

/// ```c
/// #define NormalTransactionIdFollows(id1, id2) \
///     (AssertMacro(TransactionIdIsNormal(id1) && TransactionIdIsNormal(id2)), \
///     (int32) ((id1) - (id2)) > 0)
/// ```
///
/// Every caller passes two TransactionIds, so the subtraction is in uint32.
#[inline(always)]
pub unsafe fn NormalTransactionIdFollows(id1: TransactionId, id2: TransactionId) -> bool {
    /* AssertMacro */
    crate::Assert!(TransactionIdIsNormal(id1) && TransactionIdIsNormal(id2));
    (id1.wrapping_sub(id2) as int32) > 0
}
