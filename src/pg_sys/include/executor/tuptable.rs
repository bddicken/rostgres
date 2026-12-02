//! Twins of the inline functions and macros in src/include/executor/tuptable.h.

use core::ffi::*;

use crate::*;

/// `#define TTS_EMPTY(slot) (((slot)->tts_flags & TTS_FLAG_EMPTY) != 0)`
///
/// tts_flags is a uint16, promoted to int for the `&`.
#[inline(always)]
pub unsafe fn TTS_EMPTY(slot: *mut TupleTableSlot) -> bool {
    ((*slot).tts_flags as c_int & TTS_FLAG_EMPTY as c_int) != 0
}

/// `#define TTS_SHOULDFREE(slot) (((slot)->tts_flags & TTS_FLAG_SHOULDFREE) != 0)`
///
/// tts_flags is a uint16, promoted to int for the `&`.
#[inline(always)]
pub unsafe fn TTS_SHOULDFREE(slot: *mut TupleTableSlot) -> bool {
    ((*slot).tts_flags as c_int & TTS_FLAG_SHOULDFREE as c_int) != 0
}

/// `#define TTS_FIXED(slot) (((slot)->tts_flags & TTS_FLAG_FIXED) != 0)`
///
/// tts_flags is a uint16, promoted to int for the `&`.
#[inline(always)]
pub unsafe fn TTS_FIXED(slot: *mut TupleTableSlot) -> bool {
    ((*slot).tts_flags as c_int & TTS_FLAG_FIXED as c_int) != 0
}

/// `#define TTS_IS_VIRTUAL(slot) ((slot)->tts_ops == &TTSOpsVirtual)`
#[inline(always)]
pub unsafe fn TTS_IS_VIRTUAL(slot: *mut TupleTableSlot) -> bool {
    (*slot).tts_ops == &raw const TTSOpsVirtual
}

/// `#define TTS_IS_HEAPTUPLE(slot) ((slot)->tts_ops == &TTSOpsHeapTuple)`
#[inline(always)]
pub unsafe fn TTS_IS_HEAPTUPLE(slot: *mut TupleTableSlot) -> bool {
    (*slot).tts_ops == &raw const TTSOpsHeapTuple
}

/// `#define TTS_IS_MINIMALTUPLE(slot) ((slot)->tts_ops == &TTSOpsMinimalTuple)`
#[inline(always)]
pub unsafe fn TTS_IS_MINIMALTUPLE(slot: *mut TupleTableSlot) -> bool {
    (*slot).tts_ops == &raw const TTSOpsMinimalTuple
}

/// `#define TTS_IS_BUFFERTUPLE(slot) ((slot)->tts_ops == &TTSOpsBufferHeapTuple)`
#[inline(always)]
pub unsafe fn TTS_IS_BUFFERTUPLE(slot: *mut TupleTableSlot) -> bool {
    (*slot).tts_ops == &raw const TTSOpsBufferHeapTuple
}

/// `#define TupIsNull(slot) ((slot) == NULL || TTS_EMPTY(slot))`
#[inline(always)]
pub unsafe fn TupIsNull(slot: *mut TupleTableSlot) -> bool {
    slot.is_null() || TTS_EMPTY(slot)
}

/// This function forces the entries of the slot's Datum/isnull arrays to be
/// valid at least up through the attnum'th entry.
///
/// ```c
/// static inline void
/// slot_getsomeattrs(TupleTableSlot *slot, int attnum)
/// {
///     /* Populate slot with attributes up to 'attnum', if it's not already */
///     if (slot->tts_nvalid < attnum)
///         slot->tts_ops->getsomeattrs(slot, attnum);
/// }
/// ```
///
/// tts_nvalid is an AttrNumber (int16), promoted to int for the comparison.
#[inline(always)]
pub unsafe fn slot_getsomeattrs(slot: *mut TupleTableSlot, attnum: c_int) {
    /* Populate slot with attributes up to 'attnum', if it's not already */
    if ((*slot).tts_nvalid as c_int) < attnum {
        (*(*slot).tts_ops).getsomeattrs.unwrap_unchecked()(slot, attnum);
    }
}

/// slot_getallattrs
///     This function forces all the entries of the slot's Datum/isnull
///     arrays to be valid.  The caller may then extract data directly
///     from those arrays instead of using slot_getattr.
///
/// ```c
/// static inline void
/// slot_getallattrs(TupleTableSlot *slot)
/// {
///     slot_getsomeattrs(slot, slot->tts_tupleDescriptor->natts);
/// }
/// ```
#[inline(always)]
pub unsafe fn slot_getallattrs(slot: *mut TupleTableSlot) {
    slot_getsomeattrs(slot, (*(*slot).tts_tupleDescriptor).natts);
}

/// slot_attisnull
///
/// Detect whether an attribute of the slot is null, without actually fetching
/// it.
///
/// ```c
/// static inline bool
/// slot_attisnull(TupleTableSlot *slot, int attnum)
/// {
///     Assert(attnum > 0);
///
///     if (attnum > slot->tts_nvalid)
///         slot_getsomeattrs(slot, attnum);
///
///     return slot->tts_isnull[attnum - 1];
/// }
/// ```
///
/// tts_nvalid is an AttrNumber (int16), promoted to int for the comparison.
#[inline(always)]
pub unsafe fn slot_attisnull(slot: *mut TupleTableSlot, attnum: c_int) -> bool {
    Assert!(attnum > 0);

    if attnum > (*slot).tts_nvalid as c_int {
        slot_getsomeattrs(slot, attnum);
    }

    *(*slot).tts_isnull.offset((attnum - 1) as isize)
}

/// slot_getattr - fetch one attribute of the slot's contents.
///
/// ```c
/// static inline Datum
/// slot_getattr(TupleTableSlot *slot, int attnum,
///              bool *isnull)
/// {
///     Assert(attnum > 0);
///
///     if (attnum > slot->tts_nvalid)
///         slot_getsomeattrs(slot, attnum);
///
///     *isnull = slot->tts_isnull[attnum - 1];
///
///     return slot->tts_values[attnum - 1];
/// }
/// ```
#[inline(always)]
pub unsafe fn slot_getattr(slot: *mut TupleTableSlot, attnum: c_int, isnull: *mut bool) -> Datum {
    Assert!(attnum > 0);

    if attnum > (*slot).tts_nvalid as c_int {
        slot_getsomeattrs(slot, attnum);
    }

    *isnull = *(*slot).tts_isnull.offset((attnum - 1) as isize);

    *(*slot).tts_values.offset((attnum - 1) as isize)
}

/// ExecClearTuple - clear the slot's contents
///
/// ```c
/// static inline TupleTableSlot *
/// ExecClearTuple(TupleTableSlot *slot)
/// {
///     slot->tts_ops->clear(slot);
///
///     return slot;
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecClearTuple(slot: *mut TupleTableSlot) -> *mut TupleTableSlot {
    (*(*slot).tts_ops).clear.unwrap_unchecked()(slot);

    slot
}

/// ExecMaterializeSlot - force a slot into the "materialized" state.
///
/// This causes the slot's tuple to be a local copy not dependent on any
/// external storage (i.e. pointing into a Buffer, or having allocations in
/// another memory context).
///
/// A typical use for this operation is to prepare a computed tuple for being
/// stored on disk.  The original data may or may not be virtual, but in any
/// case we need a private copy for heap_insert to scribble on.
///
/// ```c
/// static inline void
/// ExecMaterializeSlot(TupleTableSlot *slot)
/// {
///     slot->tts_ops->materialize(slot);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecMaterializeSlot(slot: *mut TupleTableSlot) {
    (*(*slot).tts_ops).materialize.unwrap_unchecked()(slot);
}

/// slot_is_current_xact_tuple - check if the slot's current tuple is created
///                              by the current transaction.
///
///  If the slot does not contain a storage tuple, this will throw an error.
///  Hence before calling this function, callers should make sure that the
///  slot type supports storage tuples and that there is currently one inside
///  the slot.
///
/// ```c
/// static inline bool
/// slot_is_current_xact_tuple(TupleTableSlot *slot)
/// {
///     return slot->tts_ops->is_current_xact_tuple(slot);
/// }
/// ```
#[inline(always)]
pub unsafe fn slot_is_current_xact_tuple(slot: *mut TupleTableSlot) -> bool {
    (*(*slot).tts_ops).is_current_xact_tuple.unwrap_unchecked()(slot)
}

/// ExecCopySlotHeapTuple - return HeapTuple allocated in caller's context
///
/// ```c
/// static inline HeapTuple
/// ExecCopySlotHeapTuple(TupleTableSlot *slot)
/// {
///     Assert(!TTS_EMPTY(slot));
///
///     return slot->tts_ops->copy_heap_tuple(slot);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecCopySlotHeapTuple(slot: *mut TupleTableSlot) -> HeapTuple {
    Assert!(!TTS_EMPTY(slot));

    (*(*slot).tts_ops).copy_heap_tuple.unwrap_unchecked()(slot)
}

/// ExecCopySlotMinimalTuple - return MinimalTuple allocated in caller's context
///
/// ```c
/// static inline MinimalTuple
/// ExecCopySlotMinimalTuple(TupleTableSlot *slot)
/// {
///     return slot->tts_ops->copy_minimal_tuple(slot, 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecCopySlotMinimalTuple(slot: *mut TupleTableSlot) -> MinimalTuple {
    (*(*slot).tts_ops).copy_minimal_tuple.unwrap_unchecked()(slot, 0)
}

/// ExecCopySlotMinimalTupleExtra - return MinimalTuple allocated in caller's
/// context, with extra bytes (maxaligned and zeroed) before the tuple for data
/// the caller wishes to store along with the tuple (without requiring the
/// caller to make an additional allocation).
///
/// ```c
/// static inline MinimalTuple
/// ExecCopySlotMinimalTupleExtra(TupleTableSlot *slot, Size extra)
/// {
///     return slot->tts_ops->copy_minimal_tuple(slot, extra);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecCopySlotMinimalTupleExtra(
    slot: *mut TupleTableSlot,
    extra: Size,
) -> MinimalTuple {
    (*(*slot).tts_ops).copy_minimal_tuple.unwrap_unchecked()(slot, extra)
}

/// slot_getsysattr - fetch a system attribute of the slot's current tuple.
///
/// ```c
/// static inline Datum
/// slot_getsysattr(TupleTableSlot *slot, int attnum, bool *isnull)
/// {
///     Assert(attnum < 0);         /* caller error */
///
///     if (attnum == TableOidAttributeNumber)
///     {
///         *isnull = false;
///         return ObjectIdGetDatum(slot->tts_tableOid);
///     }
///     else if (attnum == SelfItemPointerAttributeNumber)
///     {
///         *isnull = false;
///         return PointerGetDatum(&slot->tts_tid);
///     }
///
///     /* Fetch the system attribute from the underlying tuple. */
///     return slot->tts_ops->getsysattr(slot, attnum, isnull);
/// }
/// ```
#[inline(always)]
pub unsafe fn slot_getsysattr(
    slot: *mut TupleTableSlot,
    attnum: c_int,
    isnull: *mut bool,
) -> Datum {
    Assert!(attnum < 0); /* caller error */

    if attnum == TableOidAttributeNumber {
        *isnull = false;
        return ObjectIdGetDatum((*slot).tts_tableOid);
    } else if attnum == SelfItemPointerAttributeNumber {
        *isnull = false;
        return PointerGetDatum(&raw const (*slot).tts_tid);
    }

    /* Fetch the system attribute from the underlying tuple. */
    (*(*slot).tts_ops).getsysattr.unwrap_unchecked()(slot, attnum, isnull)
}

/// ExecCopySlot - copy one slot's contents into another.
///
/// If a source's system attributes are supposed to be accessed in the target
/// slot, the target slot and source slot types need to match.
///
/// Currently, 'dstslot' and 'srcslot' must have the same number of attributes.
/// Future work could see this relaxed to allow the source to contain
/// additional attributes and have the code here only copy over the leading
/// attributes.
///
/// ```c
/// static inline TupleTableSlot *
/// ExecCopySlot(TupleTableSlot *dstslot, TupleTableSlot *srcslot)
/// {
///     Assert(!TTS_EMPTY(srcslot));
///     Assert(srcslot != dstslot);
///     Assert(dstslot->tts_tupleDescriptor->natts ==
///            srcslot->tts_tupleDescriptor->natts);
///
///     dstslot->tts_ops->copyslot(dstslot, srcslot);
///
///     return dstslot;
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecCopySlot(
    dstslot: *mut TupleTableSlot,
    srcslot: *mut TupleTableSlot,
) -> *mut TupleTableSlot {
    Assert!(!TTS_EMPTY(srcslot));
    Assert!(srcslot != dstslot);
    Assert!((*(*dstslot).tts_tupleDescriptor).natts == (*(*srcslot).tts_tupleDescriptor).natts);

    (*(*dstslot).tts_ops).copyslot.unwrap_unchecked()(dstslot, srcslot);

    dstslot
}
