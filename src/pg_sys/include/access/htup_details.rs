//! Twins of the macros in src/include/access/htup_details.h.

use core::ffi::*;
use core::mem::offset_of;

use crate::*;

/// `#define SizeofHeapTupleHeader offsetof(HeapTupleHeaderData, t_bits)`
pub const SizeofHeapTupleHeader: usize = offset_of!(HeapTupleHeaderData, t_bits);

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetRawXmin(const HeapTupleHeaderData *tup)
/// {
///     return tup->t_choice.t_heap.t_xmin;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetRawXmin(tup: *const HeapTupleHeaderData) -> TransactionId {
    (*tup).t_choice.t_heap.t_xmin
}

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetXmin(const HeapTupleHeaderData *tup)
/// {
///     return HeapTupleHeaderXminFrozen(tup) ?
///         FrozenTransactionId : HeapTupleHeaderGetRawXmin(tup);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetXmin(tup: *const HeapTupleHeaderData) -> TransactionId {
    if HeapTupleHeaderXminFrozen(tup) {
        FrozenTransactionId
    } else {
        HeapTupleHeaderGetRawXmin(tup)
    }
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetXmin(HeapTupleHeaderData *tup, TransactionId xid)
/// {
///     tup->t_choice.t_heap.t_xmin = xid;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetXmin(tup: *mut HeapTupleHeaderData, xid: TransactionId) {
    (*tup).t_choice.t_heap.t_xmin = xid;
}

/// ```c
/// static inline bool
/// HeapTupleHeaderXminCommitted(const HeapTupleHeaderData *tup)
/// {
///     return (tup->t_infomask & HEAP_XMIN_COMMITTED) != 0;
/// }
/// ```
///
/// t_infomask is a uint16, promoted to int before the mask (an int) is
/// applied.
#[inline(always)]
pub unsafe fn HeapTupleHeaderXminCommitted(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & HEAP_XMIN_COMMITTED) != 0
}

/// ```c
/// static inline bool
/// HeapTupleHeaderXminInvalid(const HeapTupleHeaderData *tup) \
/// {
///     return (tup->t_infomask & (HEAP_XMIN_COMMITTED | HEAP_XMIN_INVALID)) ==
///         HEAP_XMIN_INVALID;
/// }
/// ```
///
/// t_infomask is a uint16, promoted to int before the mask (an int) is
/// applied.
#[inline(always)]
pub unsafe fn HeapTupleHeaderXminInvalid(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & (HEAP_XMIN_COMMITTED | HEAP_XMIN_INVALID)) == HEAP_XMIN_INVALID
}

/// ```c
/// static inline bool
/// HeapTupleHeaderXminFrozen(const HeapTupleHeaderData *tup)
/// {
///     return (tup->t_infomask & HEAP_XMIN_FROZEN) == HEAP_XMIN_FROZEN;
/// }
/// ```
///
/// `#define HEAP_XMIN_FROZEN (HEAP_XMIN_COMMITTED|HEAP_XMIN_INVALID)`, an
/// int; t_infomask is promoted to int.
#[inline(always)]
pub unsafe fn HeapTupleHeaderXminFrozen(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & HEAP_XMIN_FROZEN) == HEAP_XMIN_FROZEN
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetXminFrozen(HeapTupleHeaderData *tup)
/// {
///     Assert(!HeapTupleHeaderXminInvalid(tup));
///     tup->t_infomask |= HEAP_XMIN_FROZEN;
/// }
/// ```
///
/// The compound assignment computes in int (t_infomask promoted) and
/// converts back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetXminFrozen(tup: *mut HeapTupleHeaderData) {
    Assert!(!HeapTupleHeaderXminInvalid(tup));
    (*tup).t_infomask = ((*tup).t_infomask as c_int | HEAP_XMIN_FROZEN) as uint16;
}

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetRawXmax(const HeapTupleHeaderData *tup)
/// {
///     return tup->t_choice.t_heap.t_xmax;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetRawXmax(tup: *const HeapTupleHeaderData) -> TransactionId {
    (*tup).t_choice.t_heap.t_xmax
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetXmax(HeapTupleHeaderData *tup, TransactionId xid)
/// {
///     tup->t_choice.t_heap.t_xmax = xid;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetXmax(tup: *mut HeapTupleHeaderData, xid: TransactionId) {
    (*tup).t_choice.t_heap.t_xmax = xid;
}

/// ```c
/// #define HeapTupleHeaderGetNatts(tup) \
///     ((tup)->t_infomask2 & HEAP_NATTS_MASK)
/// ```
///
/// The result is an int: t_infomask2 is a uint16, promoted to int before the
/// mask (`#define HEAP_NATTS_MASK 0x07FF`, an int) is applied.
///
/// The C macro is also applied to a MinimalTuple, which has a field of the
/// same name.  This twin covers the HeapTupleHeader case only, which is all
/// that has been needed so far.
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetNatts(tup: *const HeapTupleHeaderData) -> c_int {
    (*tup).t_infomask2 as c_int & HEAP_NATTS_MASK
}

/// GETSTRUCT - given a HeapTuple pointer, return address of the user data
///
/// ```c
/// static inline void *
/// GETSTRUCT(const HeapTupleData *tuple)
/// {
///     return ((char *) (tuple->t_data) + tuple->t_data->t_hoff);
/// }
/// ```
#[inline(always)]
pub unsafe fn GETSTRUCT(tuple: *const HeapTupleData) -> *mut c_void {
    ((*tuple).t_data as *mut c_char).add((*(*tuple).t_data).t_hoff as usize) as *mut c_void
}

/// MaxHeapTupleSize is the maximum allowed size of a heap tuple, including
/// header and MAXALIGN alignment padding.
///
/// `#define MaxHeapTupleSize  (BLCKSZ - MAXALIGN(SizeOfPageHeaderData + sizeof(ItemIdData)))`
///
/// MAXALIGN yields a uintptr_t, so BLCKSZ (an int) is converted to it and
/// the result is a size_t.
pub const MaxHeapTupleSize: Size =
    (BLCKSZ as usize).wrapping_sub(MAXALIGN(SizeOfPageHeaderData + size_of::<ItemIdData>()));

/// MaxHeapTuplesPerPage is an upper bound on the number of tuples that can
/// fit on one heap page.  (Note that indexes could have more, because they
/// use a smaller tuple header.)  We arrive at the divisor because each tuple
/// must be maxaligned, and it must have an associated line pointer.
///
/// ```c
/// #define MaxHeapTuplesPerPage    \
///     ((int) ((BLCKSZ - SizeOfPageHeaderData) / \
///             (MAXALIGN(SizeofHeapTupleHeader) + sizeof(ItemIdData))))
/// ```
///
/// BLCKSZ (an int) is converted to size_t by the subtraction; the quotient
/// is a size_t, cast to int.
pub const MaxHeapTuplesPerPage: c_int = (((BLCKSZ as usize) - SizeOfPageHeaderData)
    / (MAXALIGN(SizeofHeapTupleHeader) + size_of::<ItemIdData>()))
    as c_int;

/// ```c
/// static inline bool
/// HeapTupleHeaderIsDatum(const HeapTupleHeaderData *tup)
/// {
///     return (tup->t_infomask & HEAP_IS_DATUM) == HEAP_IS_DATUM;
/// }
/// ```
///
/// `#define HEAP_IS_DATUM (HEAP_XMAX_COMMITTED | HEAP_XMAX_INVALID)`, an
/// int; t_infomask is promoted to int.
#[inline(always)]
pub unsafe fn HeapTupleHeaderIsDatum(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & HEAP_IS_DATUM) == HEAP_IS_DATUM
}

/// ```c
/// static inline uint32
/// HeapTupleHeaderGetDatumLength(const HeapTupleHeaderData *tup)
/// {
///     return VARSIZE(tup);
/// }
/// ```
///
/// VARSIZE() yields a Size, converted to the uint32 return type.
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetDatumLength(tup: *const HeapTupleHeaderData) -> uint32 {
    VARSIZE(tup) as uint32
}

/// ```c
/// static inline Oid
/// HeapTupleHeaderGetTypeId(const HeapTupleHeaderData *tup)
/// {
///     return tup->t_choice.t_datum.datum_typeid;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetTypeId(tup: *const HeapTupleHeaderData) -> Oid {
    (*tup).t_choice.t_datum.datum_typeid
}

/// ```c
/// static inline int32
/// HeapTupleHeaderGetTypMod(const HeapTupleHeaderData *tup)
/// {
///     if (HeapTupleHeaderGetTypeId(tup) != RECORDOID)
///         return -1;
///     return tup->t_choice.t_datum.datum_typmod;
/// }
/// ```
///
/// RECORDOID is a plain int in C, converted to Oid for the comparison.
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetTypMod(tup: *const HeapTupleHeaderData) -> int32 {
    /*
     * If the tuple is versioned (only happens for !RECORDOID), datum_typmod
     * carries part of the version. We don't want callers to have to care
     * about that, so we return the traditional -1 in that case.
     */
    if HeapTupleHeaderGetTypeId(tup) != RECORDOID as Oid {
        return -1;
    }
    (*tup).t_choice.t_datum.datum_typmod
}

/// Is the tuple a versioned datum tuple?
///
/// ```c
/// static inline bool
/// HeapTupleHeaderIsVersionedDatum(const HeapTupleHeaderData *tup)
/// {
///     return HeapTupleHeaderIsDatum(tup) &&
///         ItemPointerGetOffsetNumberNoCheck(&tup->t_ctid) == VersionedDatumOffsetNumber;
/// }
/// ```
///
/// `#define VersionedDatumOffsetNumber 0xfffc` is an int; the OffsetNumber
/// (uint16) is promoted to int for the comparison.
#[inline(always)]
pub unsafe fn HeapTupleHeaderIsVersionedDatum(tup: *const HeapTupleHeaderData) -> bool {
    HeapTupleHeaderIsDatum(tup)
        && ItemPointerGetOffsetNumberNoCheck(&raw const (*tup).t_ctid) as c_int
            == VersionedDatumOffsetNumber
}

/// ```c
/// #define HeapTupleHeaderSetNatts(tup, natts) \
/// ( \
///     (tup)->t_infomask2 = ((tup)->t_infomask2 & ~HEAP_NATTS_MASK) | (natts) \
/// )
/// ```
///
/// The expression is computed in int (t_infomask2 is promoted, natts is an
/// int at every call site so far) and the assignment keeps the low 16 bits.
/// As with HeapTupleHeaderGetNatts, only the HeapTupleHeader case is covered.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetNatts(tup: *mut HeapTupleHeaderData, natts: c_int) {
    (*tup).t_infomask2 = (((*tup).t_infomask2 as c_int & !HEAP_NATTS_MASK) | natts) as uint16;
}

/// ```c
/// #define HeapTupleHeaderHasExternal(tup) \
///         (((tup)->t_infomask & HEAP_HASEXTERNAL) != 0)
/// ```
///
/// Only the HeapTupleHeader case is covered.
#[inline(always)]
pub unsafe fn HeapTupleHeaderHasExternal(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & HEAP_HASEXTERNAL) != 0
}

/// BITMAPLEN(NATTS) -
///     Computes size of null bitmap given number of data columns.
///
/// ```c
/// static inline int
/// BITMAPLEN(int NATTS)
/// {
///     return (NATTS + 7) / 8;
/// }
/// ```
#[inline(always)]
pub fn BITMAPLEN(NATTS: c_int) -> c_int {
    NATTS.wrapping_add(7) / 8
}

/// ```c
/// static inline bool
/// HeapTupleHasExternal(const HeapTupleData *tuple)
/// {
///     return (tuple->t_data->t_infomask & HEAP_HASEXTERNAL) != 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHasExternal(tuple: *const HeapTupleData) -> bool {
    ((*(*tuple).t_data).t_infomask as c_int & HEAP_HASEXTERNAL) != 0
}

/// ```c
/// static inline bool
/// HeapTupleHasNulls(const HeapTupleData *tuple)
/// {
///     return (tuple->t_data->t_infomask & HEAP_HASNULL) != 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHasNulls(tuple: *const HeapTupleData) -> bool {
    ((*(*tuple).t_data).t_infomask as c_int & HEAP_HASNULL) != 0
}

/// ```c
/// static inline bool
/// HeapTupleNoNulls(const HeapTupleData *tuple)
/// {
///     return !HeapTupleHasNulls(tuple);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleNoNulls(tuple: *const HeapTupleData) -> bool {
    !HeapTupleHasNulls(tuple)
}

/// fastgetattr
///
/// Fetch a user attribute's value as a Datum (might be either a
/// value, or a pointer into the data area of the tuple).
///
/// This must not be used when a system attribute might be requested.
/// Furthermore, the passed attnum MUST be valid.  Use heap_getattr()
/// instead, if in doubt.
///
/// ```c
/// static inline Datum
/// fastgetattr(HeapTuple tup, int attnum, TupleDesc tupleDesc, bool *isnull)
/// {
///     Assert(attnum > 0);
///
///     *isnull = false;
///     if (HeapTupleNoNulls(tup))
///     {
///         CompactAttribute *att;
///
///         att = TupleDescCompactAttr(tupleDesc, attnum - 1);
///         if (att->attcacheoff >= 0)
///             return fetchatt(att, (char *) tup->t_data + tup->t_data->t_hoff +
///                             att->attcacheoff);
///         else
///             return nocachegetattr(tup, attnum, tupleDesc);
///     }
///     else
///     {
///         if (att_isnull(attnum - 1, tup->t_data->t_bits))
///         {
///             *isnull = true;
///             return (Datum) 0;
///         }
///         else
///             return nocachegetattr(tup, attnum, tupleDesc);
///     }
/// }
/// ```
///
/// (The header's long comment on why this does not call heap_datum_check()
/// stays in the C.)  t_hoff (uint8) is promoted to int and added to the
/// pointer, then attcacheoff (int32).
#[inline(always)]
pub unsafe fn fastgetattr(
    tup: HeapTuple,
    attnum: c_int,
    tupleDesc: TupleDesc,
    isnull: *mut bool,
) -> Datum {
    crate::Assert!(attnum > 0);

    *isnull = false;
    if HeapTupleNoNulls(tup) {
        let att: *mut CompactAttribute;

        att = TupleDescCompactAttr(tupleDesc, attnum - 1);
        if (*att).attcacheoff >= 0 {
            fetchatt(
                att,
                ((*tup).t_data as *mut c_char)
                    .offset((*(*tup).t_data).t_hoff as c_int as isize)
                    .offset((*att).attcacheoff as isize),
            )
        } else {
            nocachegetattr(tup, attnum, tupleDesc)
        }
    } else if att_isnull(
        attnum - 1,
        (&raw const (*(*tup).t_data).t_bits).cast::<uint8>(),
    ) {
        *isnull = true;
        0 as Datum
    } else {
        nocachegetattr(tup, attnum, tupleDesc)
    }
}

/// heap_getattr
///     Extract an attribute of a heap tuple and return it as a Datum.
///     This works for either system or user attributes.  The given attnum
///     is properly range-checked.
///
///     If the field in question has a NULL value, we return a zero Datum
///     and set *isnull == true.  Otherwise, we set *isnull == false.
///
/// ```c
/// static inline Datum
/// heap_getattr(HeapTuple tup, int attnum, TupleDesc tupleDesc, bool *isnull)
/// {
///     if (HeapTupleHeaderIsVersionedDatum(tup->t_data))
///         heap_datum_check(tup->t_data, tupleDesc);
///
///     if (attnum > 0)
///     {
///         if (attnum > (int) HeapTupleHeaderGetNatts(tup->t_data))
///             return getmissingattr(tupleDesc, attnum, isnull);
///         else
///             return fastgetattr(tup, attnum, tupleDesc, isnull);
///     }
///     else
///         return heap_getsysattr(tup, attnum, tupleDesc, isnull);
/// }
/// ```
#[inline(always)]
pub unsafe fn heap_getattr(
    tup: HeapTuple,
    attnum: c_int,
    tupleDesc: TupleDesc,
    isnull: *mut bool,
) -> Datum {
    /*
     * It's a bit sad to have an external function call here, but we shouldn't
     * use it in too many speed critical paths anymore. Separately, the
     * function looks like it's getting too complicated to be worth inlining.
     */
    if HeapTupleHeaderIsVersionedDatum((*tup).t_data) {
        heap_datum_check((*tup).t_data, tupleDesc);
    }

    if attnum > 0 {
        if attnum > HeapTupleHeaderGetNatts((*tup).t_data) {
            getmissingattr(tupleDesc, attnum, isnull)
        } else {
            fastgetattr(tup, attnum, tupleDesc, isnull)
        }
    } else {
        heap_getsysattr(tup, attnum, tupleDesc, isnull)
    }
}

/// `#define SizeofMinimalTupleHeader offsetof(MinimalTupleData, t_bits)`
pub const SizeofMinimalTupleHeader: usize = offset_of!(MinimalTupleData, t_bits);

/// ```c
/// #define MINIMAL_TUPLE_OFFSET \
///     ((offsetof(HeapTupleHeaderData, t_infomask2) - sizeof(uint32)) / MAXIMUM_ALIGNOF * MAXIMUM_ALIGNOF)
/// ```
///
/// offsetof and sizeof make it a size_t; MAXIMUM_ALIGNOF is converted to it.
pub const MINIMAL_TUPLE_OFFSET: usize =
    (offset_of!(HeapTupleHeaderData, t_infomask2) - size_of::<uint32>()) / MAXIMUM_ALIGNOF as usize
        * MAXIMUM_ALIGNOF as usize;

/// `#define MINIMAL_TUPLE_DATA_OFFSET offsetof(MinimalTupleData, t_infomask2)`
pub const MINIMAL_TUPLE_DATA_OFFSET: usize = offset_of!(MinimalTupleData, t_infomask2);

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetUpdateXid(const HeapTupleHeaderData *tup)
/// {
///     if (!((tup)->t_infomask & HEAP_XMAX_INVALID) &&
///         ((tup)->t_infomask & HEAP_XMAX_IS_MULTI) &&
///         !((tup)->t_infomask & HEAP_XMAX_LOCK_ONLY))
///         return HeapTupleGetUpdateXid(tup);
///     else
///         return HeapTupleHeaderGetRawXmax(tup);
/// }
/// ```
///
/// t_infomask is a uint16, promoted to int before each mask (an int) is
/// applied.  HeapTupleHeaderGetRawXmax is `tup->t_choice.t_heap.t_xmax`.
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetUpdateXid(tup: *const HeapTupleHeaderData) -> TransactionId {
    if ((*tup).t_infomask as c_int & HEAP_XMAX_INVALID) == 0
        && ((*tup).t_infomask as c_int & HEAP_XMAX_IS_MULTI) != 0
        && ((*tup).t_infomask as c_int & HEAP_XMAX_LOCK_ONLY) == 0
    {
        HeapTupleGetUpdateXid(tup)
    } else {
        (*tup).t_choice.t_heap.t_xmax
    }
}

/// HeapTupleHeaderGetRawCommandId will give you what's in the header whether
/// it is useful or not.  Most code should use HeapTupleHeaderGetCmin or
/// HeapTupleHeaderGetCmax instead, but note that those Assert that you can
/// get a legitimate result, ie you are in the originating transaction!
///
/// ```c
/// static inline CommandId
/// HeapTupleHeaderGetRawCommandId(const HeapTupleHeaderData *tup)
/// {
///     return tup->t_choice.t_heap.t_field3.t_cid;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetRawCommandId(tup: *const HeapTupleHeaderData) -> CommandId {
    (*tup).t_choice.t_heap.t_field3.t_cid
}

/// SetCmin is reasonably simple since we never need a combo CID
///
/// ```c
/// static inline void
/// HeapTupleHeaderSetCmin(HeapTupleHeaderData *tup, CommandId cid)
/// {
///     Assert(!(tup->t_infomask & HEAP_MOVED));
///     tup->t_choice.t_heap.t_field3.t_cid = cid;
///     tup->t_infomask &= ~HEAP_COMBOCID;
/// }
/// ```
///
/// The compound assignment computes in int (t_infomask promoted) and
/// converts back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetCmin(tup: *mut HeapTupleHeaderData, cid: CommandId) {
    Assert!(((*tup).t_infomask as c_int & HEAP_MOVED) == 0);
    (*tup).t_choice.t_heap.t_field3.t_cid = cid;
    (*tup).t_infomask = ((*tup).t_infomask as c_int & !HEAP_COMBOCID) as uint16;
}

/// ```c
/// static inline bool
/// HeapTupleHeaderIsHeapOnly(const HeapTupleHeaderData *tup) \
/// {
///     return (tup->t_infomask2 & HEAP_ONLY_TUPLE) != 0;
/// }
/// ```
///
/// t_infomask2 is a uint16, promoted to int before the mask
/// (`#define HEAP_ONLY_TUPLE 0x8000`, an int) is applied.
#[inline(always)]
pub unsafe fn HeapTupleHeaderIsHeapOnly(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask2 as c_int & HEAP_ONLY_TUPLE) != 0
}

/// ```c
/// static inline bool
/// HeapTupleIsHeapOnly(const HeapTupleData *tuple)
/// {
///     return HeapTupleHeaderIsHeapOnly(tuple->t_data);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleIsHeapOnly(tuple: *const HeapTupleData) -> bool {
    HeapTupleHeaderIsHeapOnly((*tuple).t_data)
}

/// ```c
/// static inline bool
/// HeapTupleHeaderHasMatch(const MinimalTupleData *tup)
/// {
///     return (tup->t_infomask2 & HEAP_TUPLE_HAS_MATCH) != 0;
/// }
/// ```
///
/// t_infomask2 is a uint16, promoted to int before the mask
/// (`#define HEAP_TUPLE_HAS_MATCH HEAP_ONLY_TUPLE`, an int) is applied.
#[inline(always)]
pub unsafe fn HeapTupleHeaderHasMatch(tup: *const MinimalTupleData) -> bool {
    ((*tup).t_infomask2 as c_int & HEAP_TUPLE_HAS_MATCH) != 0
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetMatch(MinimalTupleData *tup)
/// {
///     tup->t_infomask2 |= HEAP_TUPLE_HAS_MATCH;
/// }
/// ```
///
/// t_infomask2 is a uint16, promoted to int for the `|=` and converted back.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetMatch(tup: *mut MinimalTupleData) {
    (*tup).t_infomask2 = ((*tup).t_infomask2 as c_int | HEAP_TUPLE_HAS_MATCH) as uint16;
}

/// ```c
/// static inline void
/// HeapTupleHeaderClearMatch(MinimalTupleData *tup)
/// {
///     tup->t_infomask2 &= ~HEAP_TUPLE_HAS_MATCH;
/// }
/// ```
///
/// t_infomask2 is a uint16, promoted to int for the `&=` and converted back.
#[inline(always)]
pub unsafe fn HeapTupleHeaderClearMatch(tup: *mut MinimalTupleData) {
    (*tup).t_infomask2 = ((*tup).t_infomask2 as c_int & !HEAP_TUPLE_HAS_MATCH) as uint16;
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetDatum(HeapTupleHeaderData *tup)
/// {
///     tup->t_infomask |= HEAP_IS_DATUM;
/// }
/// ```
///
/// Computed in int (t_infomask is promoted); the assignment keeps the low
/// 16 bits.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetDatum(tup: *mut HeapTupleHeaderData) {
    (*tup).t_infomask = ((*tup).t_infomask as c_int | HEAP_IS_DATUM) as uint16;
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetDatumLength(HeapTupleHeaderData *tup, uint32 len)
/// {
///     SET_VARSIZE(tup, len);
/// }
/// ```
///
/// len is converted to the Size of SET_VARSIZE's parameter.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetDatumLength(tup: *mut HeapTupleHeaderData, len: uint32) {
    SET_VARSIZE(tup, len as Size);
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetTypeId(HeapTupleHeaderData *tup, Oid datum_typeid)
/// {
///     tup->t_choice.t_datum.datum_typeid = datum_typeid;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetTypeId(tup: *mut HeapTupleHeaderData, datum_typeid: Oid) {
    (*tup).t_choice.t_datum.datum_typeid = datum_typeid;
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetTypMod(HeapTupleHeaderData *tup, int32 typmod)
/// {
///     tup->t_choice.t_datum.datum_typmod = typmod;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetTypMod(tup: *mut HeapTupleHeaderData, typmod: int32) {
    (*tup).t_choice.t_datum.datum_typmod = typmod;
}

/// Is this really a datum tuple?  (See the header for the long comment.)
///
/// ```c
/// static inline bool
/// HeapTupleHeaderReallyIsDatum(const HeapTupleHeaderData *tup)
/// {
///     return HeapTupleHeaderIsDatum(tup) && tup->t_choice.t_datum.datum_len_ != 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderReallyIsDatum(tup: *const HeapTupleHeaderData) -> bool {
    HeapTupleHeaderIsDatum(tup) && (*tup).t_choice.t_datum.datum_len_ != 0
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetVersion(HeapTupleHeaderData *tup, XLogRecPtr version)
/// {
///     uint32      version_high = (uint32) (version >> 32);
///     uint32      version_low = (uint32) (version);
///
///     Assert(HeapTupleHeaderIsDatum(tup));
///
///     /* set the version */
///     tup->t_choice.t_datum.datum_typmod = version_low;
///     ItemPointerSetBlockNumber(&tup->t_ctid, version_high);
///
///     /* mark as versioned */
///     ItemPointerSetOffsetNumber(&tup->t_ctid, VersionedDatumOffsetNumber);
/// }
/// ```
///
/// version_low (uint32) is converted to the int32 datum_typmod, and
/// VersionedDatumOffsetNumber (an int) to OffsetNumber.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetVersion(tup: *mut HeapTupleHeaderData, version: XLogRecPtr) {
    let version_high: uint32 = (version >> 32) as uint32;
    let version_low: uint32 = version as uint32;

    crate::Assert!(HeapTupleHeaderIsDatum(tup));

    /* set the version */
    (*tup).t_choice.t_datum.datum_typmod = version_low as int32;
    ItemPointerSetBlockNumber(&raw mut (*tup).t_ctid, version_high);

    /* mark as versioned */
    ItemPointerSetOffsetNumber(
        &raw mut (*tup).t_ctid,
        VersionedDatumOffsetNumber as OffsetNumber,
    );
}

/// ```c
/// static inline XLogRecPtr
/// HeapTupleHeaderGetVersion(const HeapTupleHeaderData *tup)
/// {
///     XLogRecPtr  version;
///     uint32      version_low;
///     uint32      version_high;
///
///     Assert(HeapTupleHeaderIsVersionedDatum(tup));
///
///     version_low = tup->t_choice.t_datum.datum_typmod;
///     version_high = ItemPointerGetBlockNumberNoCheck(&tup->t_ctid);
///
///     version = ((uint64) version_high) << 32 | version_low;
///
///     return version;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetVersion(tup: *const HeapTupleHeaderData) -> XLogRecPtr {
    let version: XLogRecPtr;
    let version_low: uint32;
    let version_high: uint32;

    crate::Assert!(HeapTupleHeaderIsVersionedDatum(tup));

    version_low = (*tup).t_choice.t_datum.datum_typmod as uint32;
    version_high = ItemPointerGetBlockNumberNoCheck(&raw const (*tup).t_ctid);

    version = ((version_high as uint64) << 32) | version_low as uint64;

    version
}

/// ```c
/// static inline bool
/// HeapTupleHasVarWidth(const HeapTupleData *tuple)
/// {
///     return (tuple->t_data->t_infomask & HEAP_HASVARWIDTH) != 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHasVarWidth(tuple: *const HeapTupleData) -> bool {
    ((*(*tuple).t_data).t_infomask as c_int & HEAP_HASVARWIDTH) != 0
}

/* added by e32 */

/// A tuple is only locked (i.e. not updated by its Xmax) if the
/// HEAP_XMAX_LOCK_ONLY bit is set; or, for pg_upgrade's sake, if the Xmax is
/// not a multi and the EXCL_LOCK bit is set.
///
/// ```c
/// static inline bool
/// HEAP_XMAX_IS_LOCKED_ONLY(uint16 infomask)
/// {
///     return (infomask & HEAP_XMAX_LOCK_ONLY) ||
///         (infomask & (HEAP_XMAX_IS_MULTI | HEAP_LOCK_MASK)) == HEAP_XMAX_EXCL_LOCK;
/// }
/// ```
///
/// infomask is a uint16, promoted to int before each mask (an int) is
/// applied.
#[inline(always)]
pub fn HEAP_XMAX_IS_LOCKED_ONLY(infomask: uint16) -> bool {
    (infomask as c_int & HEAP_XMAX_LOCK_ONLY) != 0
        || (infomask as c_int & (HEAP_XMAX_IS_MULTI | HEAP_LOCK_MASK)) == HEAP_XMAX_EXCL_LOCK
}

/// ```c
/// static inline bool
/// HEAP_LOCKED_UPGRADED(uint16 infomask)
/// {
///     return
///         (infomask & HEAP_XMAX_IS_MULTI) != 0 &&
///         (infomask & HEAP_XMAX_LOCK_ONLY) != 0 &&
///         (infomask & (HEAP_XMAX_EXCL_LOCK | HEAP_XMAX_KEYSHR_LOCK)) == 0;
/// }
/// ```
///
/// infomask is a uint16, promoted to int before each mask (an int) is
/// applied.
#[inline(always)]
pub fn HEAP_LOCKED_UPGRADED(infomask: uint16) -> bool {
    (infomask as c_int & HEAP_XMAX_IS_MULTI) != 0
        && (infomask as c_int & HEAP_XMAX_LOCK_ONLY) != 0
        && (infomask as c_int & (HEAP_XMAX_EXCL_LOCK | HEAP_XMAX_KEYSHR_LOCK)) == 0
}

/// SetCmax must be used after HeapTupleHeaderAdjustCmax; see combocid.c
///
/// ```c
/// static inline void
/// HeapTupleHeaderSetCmax(HeapTupleHeaderData *tup, CommandId cid, bool iscombo)
/// {
///     Assert(!((tup)->t_infomask & HEAP_MOVED));
///     tup->t_choice.t_heap.t_field3.t_cid = cid;
///     if (iscombo)
///         tup->t_infomask |= HEAP_COMBOCID;
///     else
///         tup->t_infomask &= ~HEAP_COMBOCID;
/// }
/// ```
///
/// The compound assignments compute in int (t_infomask promoted) and
/// convert back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetCmax(tup: *mut HeapTupleHeaderData, cid: CommandId, iscombo: bool) {
    Assert!(((*tup).t_infomask as c_int & HEAP_MOVED) == 0);
    (*tup).t_choice.t_heap.t_field3.t_cid = cid;
    if iscombo {
        (*tup).t_infomask = ((*tup).t_infomask as c_int | HEAP_COMBOCID) as uint16;
    } else {
        (*tup).t_infomask = ((*tup).t_infomask as c_int & !HEAP_COMBOCID) as uint16;
    }
}

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetXvac(const HeapTupleHeaderData *tup)
/// {
///     if (tup->t_infomask & HEAP_MOVED)
///         return tup->t_choice.t_heap.t_field3.t_xvac;
///     else
///         return InvalidTransactionId;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetXvac(tup: *const HeapTupleHeaderData) -> TransactionId {
    if ((*tup).t_infomask as c_int & HEAP_MOVED) != 0 {
        (*tup).t_choice.t_heap.t_field3.t_xvac
    } else {
        InvalidTransactionId
    }
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetXvac(HeapTupleHeaderData *tup, TransactionId xid)
/// {
///     Assert(tup->t_infomask & HEAP_MOVED);
///     tup->t_choice.t_heap.t_field3.t_xvac = xid;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetXvac(tup: *mut HeapTupleHeaderData, xid: TransactionId) {
    Assert!(((*tup).t_infomask as c_int & HEAP_MOVED) != 0);
    (*tup).t_choice.t_heap.t_field3.t_xvac = xid;
}

/// ```c
/// static inline bool
/// HeapTupleHeaderIsSpeculative(const HeapTupleHeaderData *tup)
/// {
///     return ItemPointerGetOffsetNumberNoCheck(&tup->t_ctid) == SpecTokenOffsetNumber;
/// }
/// ```
///
/// The OffsetNumber (uint16) is promoted to int for the comparison with
/// `#define SpecTokenOffsetNumber 0xfffe`, an int.
#[inline(always)]
pub unsafe fn HeapTupleHeaderIsSpeculative(tup: *const HeapTupleHeaderData) -> bool {
    ItemPointerGetOffsetNumberNoCheck(&raw const (*tup).t_ctid) as c_int == SpecTokenOffsetNumber
}

/// ```c
/// static inline BlockNumber
/// HeapTupleHeaderGetSpeculativeToken(const HeapTupleHeaderData *tup)
/// {
///     Assert(HeapTupleHeaderIsSpeculative(tup));
///     return ItemPointerGetBlockNumber(&tup->t_ctid);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetSpeculativeToken(tup: *const HeapTupleHeaderData) -> BlockNumber {
    Assert!(HeapTupleHeaderIsSpeculative(tup));
    ItemPointerGetBlockNumber(&raw const (*tup).t_ctid)
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetMovedPartitions(HeapTupleHeaderData *tup)
/// {
///     ItemPointerSetMovedPartitions(&tup->t_ctid);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetMovedPartitions(tup: *mut HeapTupleHeaderData) {
    ItemPointerSetMovedPartitions(&raw mut (*tup).t_ctid);
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetHotUpdated(HeapTupleHeaderData *tup)
/// {
///     tup->t_infomask2 |= HEAP_HOT_UPDATED;
/// }
/// ```
///
/// Computed in int (t_infomask2 promoted) and converted back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetHotUpdated(tup: *mut HeapTupleHeaderData) {
    (*tup).t_infomask2 = ((*tup).t_infomask2 as c_int | HEAP_HOT_UPDATED) as uint16;
}

/// ```c
/// static inline void
/// HeapTupleHeaderClearHotUpdated(HeapTupleHeaderData *tup)
/// {
///     tup->t_infomask2 &= ~HEAP_HOT_UPDATED;
/// }
/// ```
///
/// Computed in int (t_infomask2 promoted) and converted back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderClearHotUpdated(tup: *mut HeapTupleHeaderData) {
    (*tup).t_infomask2 = ((*tup).t_infomask2 as c_int & !HEAP_HOT_UPDATED) as uint16;
}

/// ```c
/// static inline bool
/// HeapTupleHeaderIndicatesMovedPartitions(const HeapTupleHeaderData *tup)
/// {
///     return ItemPointerIndicatesMovedPartitions(&tup->t_ctid);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderIndicatesMovedPartitions(tup: *const HeapTupleHeaderData) -> bool {
    ItemPointerIndicatesMovedPartitions(&raw const (*tup).t_ctid)
}

/// Note that we stop considering a tuple HOT-updated as soon as it is known
/// aborted or the would-be updating transaction is known aborted.  For best
/// efficiency, check tuple visibility before using this function, so that the
/// INVALID bits will be as up to date as possible.
///
/// ```c
/// static inline bool
/// HeapTupleHeaderIsHotUpdated(const HeapTupleHeaderData *tup)
/// {
///     return
///         (tup->t_infomask2 & HEAP_HOT_UPDATED) != 0 &&
///         (tup->t_infomask & HEAP_XMAX_INVALID) == 0 &&
///         !HeapTupleHeaderXminInvalid(tup);
/// }
/// ```
///
/// t_infomask2 and t_infomask (uint16) are promoted to int before the masks.
#[inline(always)]
pub unsafe fn HeapTupleHeaderIsHotUpdated(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask2 as c_int & HEAP_HOT_UPDATED) != 0
        && ((*tup).t_infomask as c_int & HEAP_XMAX_INVALID) == 0
        && !HeapTupleHeaderXminInvalid(tup)
}

/// ```c
/// static inline bool
/// HeapTupleIsHotUpdated(const HeapTupleData *tuple)
/// {
///     return HeapTupleHeaderIsHotUpdated(tuple->t_data);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleIsHotUpdated(tuple: *const HeapTupleData) -> bool {
    HeapTupleHeaderIsHotUpdated((*tuple).t_data)
}

/* added by e42 */

/// ```c
/// static inline void
/// HeapTupleHeaderSetSpeculativeToken(HeapTupleHeaderData *tup, BlockNumber token)
/// {
///     ItemPointerSet(&tup->t_ctid, token, SpecTokenOffsetNumber);
/// }
/// ```
///
/// `SpecTokenOffsetNumber` is the int 0xfffe, converted to OffsetNumber by the
/// argument passing.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetSpeculativeToken(
    tup: *mut HeapTupleHeaderData,
    token: BlockNumber,
) {
    ItemPointerSet(
        &raw mut (*tup).t_ctid,
        token,
        SpecTokenOffsetNumber as OffsetNumber,
    );
}

/* added by e51 */

/// ```c
/// static inline bool
/// HEAP_XMAX_IS_SHR_LOCKED(uint16 infomask)
/// {
///     return (infomask & HEAP_LOCK_MASK) == HEAP_XMAX_SHR_LOCK;
/// }
/// ```
///
/// infomask is a uint16, promoted to int before the mask (an int) is applied.
#[inline(always)]
pub fn HEAP_XMAX_IS_SHR_LOCKED(infomask: uint16) -> bool {
    (infomask as c_int & HEAP_LOCK_MASK) == HEAP_XMAX_SHR_LOCK
}

/// ```c
/// static inline bool
/// HEAP_XMAX_IS_EXCL_LOCKED(uint16 infomask)
/// {
///     return (infomask & HEAP_LOCK_MASK) == HEAP_XMAX_EXCL_LOCK;
/// }
/// ```
///
/// infomask is a uint16, promoted to int before the mask (an int) is applied.
#[inline(always)]
pub fn HEAP_XMAX_IS_EXCL_LOCKED(infomask: uint16) -> bool {
    (infomask as c_int & HEAP_LOCK_MASK) == HEAP_XMAX_EXCL_LOCK
}

/// ```c
/// static inline bool
/// HEAP_XMAX_IS_KEYSHR_LOCKED(uint16 infomask)
/// {
///     return (infomask & HEAP_LOCK_MASK) == HEAP_XMAX_KEYSHR_LOCK;
/// }
/// ```
///
/// infomask is a uint16, promoted to int before the mask (an int) is applied.
#[inline(always)]
pub fn HEAP_XMAX_IS_KEYSHR_LOCKED(infomask: uint16) -> bool {
    (infomask as c_int & HEAP_LOCK_MASK) == HEAP_XMAX_KEYSHR_LOCK
}

/// ```c
/// static inline void
/// HeapTupleHeaderSetHeapOnly(HeapTupleHeaderData *tup)
/// {
///     tup->t_infomask2 |= HEAP_ONLY_TUPLE;
/// }
/// ```
///
/// Computed in int (t_infomask2 promoted) and converted back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderSetHeapOnly(tup: *mut HeapTupleHeaderData) {
    (*tup).t_infomask2 = ((*tup).t_infomask2 as c_int | HEAP_ONLY_TUPLE) as uint16;
}

/// ```c
/// static inline void
/// HeapTupleHeaderClearHeapOnly(HeapTupleHeaderData *tup)
/// {
///     tup->t_infomask2 &= ~HEAP_ONLY_TUPLE;
/// }
/// ```
///
/// Computed in int (t_infomask2 promoted) and converted back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderClearHeapOnly(tup: *mut HeapTupleHeaderData) {
    (*tup).t_infomask2 = ((*tup).t_infomask2 as c_int & !HEAP_ONLY_TUPLE) as uint16;
}

/// ```c
/// static inline void
/// HeapTupleSetHotUpdated(const HeapTupleData *tuple)
/// {
///     HeapTupleHeaderSetHotUpdated(tuple->t_data);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleSetHotUpdated(tuple: *const HeapTupleData) {
    HeapTupleHeaderSetHotUpdated((*tuple).t_data);
}

/// ```c
/// static inline void
/// HeapTupleClearHotUpdated(const HeapTupleData *tuple)
/// {
///     HeapTupleHeaderClearHotUpdated(tuple->t_data);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleClearHotUpdated(tuple: *const HeapTupleData) {
    HeapTupleHeaderClearHotUpdated((*tuple).t_data);
}

/// ```c
/// static inline void
/// HeapTupleSetHeapOnly(const HeapTupleData *tuple)
/// {
///     HeapTupleHeaderSetHeapOnly(tuple->t_data);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleSetHeapOnly(tuple: *const HeapTupleData) {
    HeapTupleHeaderSetHeapOnly((*tuple).t_data);
}

/// ```c
/// static inline void
/// HeapTupleClearHeapOnly(const HeapTupleData *tuple)
/// {
///     HeapTupleHeaderClearHeapOnly(tuple->t_data);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleClearHeapOnly(tuple: *const HeapTupleData) {
    HeapTupleHeaderClearHeapOnly((*tuple).t_data);
}

/* added by e61 */

/// ```c
/// static inline void
/// HeapTupleHeaderClearDatum(HeapTupleHeaderData *tup)
/// {
///     /* otherwise we might clear transactionally relevant bits */
///     Assert(HeapTupleHeaderIsDatum(tup));
///     tup->t_infomask &= ~HEAP_IS_DATUM;
/// }
/// ```
///
/// Computed in int (t_infomask promoted) and converted back to uint16.
#[inline(always)]
pub unsafe fn HeapTupleHeaderClearDatum(tup: *mut HeapTupleHeaderData) {
    /* otherwise we might clear transactionally relevant bits */
    Assert!(HeapTupleHeaderIsDatum(tup));
    (*tup).t_infomask = ((*tup).t_infomask as c_int & !HEAP_IS_DATUM) as uint16;
}
