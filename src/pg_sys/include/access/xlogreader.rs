//! Twins of the macros in src/include/access/xlogreader.h.

use core::ffi::*;

use crate::*;

/// `#define XLogRecGetInfo(decoder) ((decoder)->record->header.xl_info)`
#[inline(always)]
pub unsafe fn XLogRecGetInfo(decoder: *mut XLogReaderState) -> uint8 {
    (*(*decoder).record).header.xl_info
}

/// `#define XLogRecGetRmid(decoder) ((decoder)->record->header.xl_rmid)`
#[inline(always)]
pub unsafe fn XLogRecGetRmid(decoder: *mut XLogReaderState) -> RmgrId {
    (*(*decoder).record).header.xl_rmid
}

/// `#define XLogRecGetData(decoder) ((decoder)->record->main_data)`
#[inline(always)]
pub unsafe fn XLogRecGetData(decoder: *mut XLogReaderState) -> *mut c_char {
    (*(*decoder).record).main_data
}

/// `#define XLogRecHasAnyBlockRefs(decoder) ((decoder)->record->max_block_id >= 0)`
///
/// The C expression is an int used as a truth value.
#[inline(always)]
pub unsafe fn XLogRecHasAnyBlockRefs(decoder: *mut XLogReaderState) -> bool {
    (*(*decoder).record).max_block_id >= 0
}

/// `#define XLogRecGetDataLen(decoder) ((decoder)->record->main_data_len)`
#[inline(always)]
pub unsafe fn XLogRecGetDataLen(decoder: *mut XLogReaderState) -> uint32 {
    (*(*decoder).record).main_data_len
}

/// ```c
/// #define XLogRecHasBlockRef(decoder, block_id)           \
///     (((decoder)->record->max_block_id >= (block_id)) && \
///      ((decoder)->record->blocks[block_id].in_use))
/// ```
///
/// The callers pass a constant block_id, an int.  blocks[] is a flexible
/// array member, reached through a raw pointer; the C does not read it
/// unless max_block_id >= block_id.
#[inline(always)]
pub unsafe fn XLogRecHasBlockRef(decoder: *mut XLogReaderState, block_id: c_int) -> bool {
    (*(*decoder).record).max_block_id >= block_id
        && (*(&raw mut (*(*decoder).record).blocks)
            .cast::<DecodedBkpBlock>()
            .offset(block_id as isize))
        .in_use
}

/// `#define XLogRecMaxBlockId(decoder) ((decoder)->record->max_block_id)`
#[inline(always)]
pub unsafe fn XLogRecMaxBlockId(decoder: *mut XLogReaderState) -> c_int {
    (*(*decoder).record).max_block_id
}

/// ```c
/// #define XL_ROUTINE(...) &(XLogReaderRoutine){__VA_ARGS__}
/// ```
///
/// Used as `XL_ROUTINE!(page_read: p, segment_open: o, segment_close: c)`,
/// with the field names the C's designated initializers give; a field not
/// named is zero (`None`), as in the compound literal.  The result is a
/// pointer to a temporary that lives until the end of the enclosing
/// statement, which is as long as the callers use it (XLogReaderAllocate
/// copies the struct).
#[macro_export]
macro_rules! XL_ROUTINE {
    ($($field:ident : $value:expr),+ $(,)?) => {
        &mut $crate::XLogReaderRoutine {
            $($field: $value,)+
            ..unsafe { ::core::mem::zeroed::<$crate::XLogReaderRoutine>() }
        } as *mut $crate::XLogReaderRoutine
    };
}

/* added by e34 */

/// `#define XLogRecGetBlock(decoder, i) (&(decoder)->record->blocks[(i)])`
///
/// blocks[] is a flexible array member, reached through a raw pointer; the
/// index is not checked, as in the C.
#[inline(always)]
pub unsafe fn XLogRecGetBlock(decoder: *mut XLogReaderState, i: c_int) -> *mut DecodedBkpBlock {
    (&raw mut (*(*decoder).record).blocks)
        .cast::<DecodedBkpBlock>()
        .offset(i as isize)
}

/// ```c
/// #define XLogRecHasBlockImage(decoder, block_id)     \
///     ((decoder)->record->blocks[block_id].has_image)
/// ```
#[inline(always)]
pub unsafe fn XLogRecHasBlockImage(decoder: *mut XLogReaderState, block_id: c_int) -> bool {
    (*(&raw mut (*(*decoder).record).blocks)
        .cast::<DecodedBkpBlock>()
        .offset(block_id as isize))
    .has_image
}

/// ```c
/// #define XLogRecBlockImageApply(decoder, block_id)       \
///     ((decoder)->record->blocks[block_id].apply_image)
/// ```
#[inline(always)]
pub unsafe fn XLogRecBlockImageApply(decoder: *mut XLogReaderState, block_id: c_int) -> bool {
    (*(&raw mut (*(*decoder).record).blocks)
        .cast::<DecodedBkpBlock>()
        .offset(block_id as isize))
    .apply_image
}

/// `#define XLogRecGetXid(decoder) ((decoder)->record->header.xl_xid)`
#[inline(always)]
pub unsafe fn XLogRecGetXid(decoder: *mut XLogReaderState) -> TransactionId {
    (*(*decoder).record).header.xl_xid
}

/* added by e46 */

/// ```c
/// static inline bool
/// XLogReaderHasQueuedRecordOrError(XLogReaderState *state)
/// {
///     return (state->decode_queue_head != NULL) || state->errormsg_deferred;
/// }
/// ```
#[inline(always)]
pub unsafe fn XLogReaderHasQueuedRecordOrError(state: *mut XLogReaderState) -> bool {
    !(*state).decode_queue_head.is_null() || (*state).errormsg_deferred
}

/* added by e55 */

/// `#define XLogRecGetOrigin(decoder) ((decoder)->record->record_origin)`
#[inline(always)]
pub unsafe fn XLogRecGetOrigin(decoder: *mut XLogReaderState) -> ReplOriginId {
    (*(*decoder).record).record_origin
}

/// `#define XLogRecGetTopXid(decoder) ((decoder)->record->toplevel_xid)`
#[inline(always)]
pub unsafe fn XLogRecGetTopXid(decoder: *mut XLogReaderState) -> TransactionId {
    (*(*decoder).record).toplevel_xid
}

/* added by e58 */

/// `#define XLogRecGetPrev(decoder) ((decoder)->record->header.xl_prev)`
///
/// Used only by the developer-only WAL_DEBUG code of xlogrecovery.rs.
#[inline(always)]
pub unsafe fn XLogRecGetPrev(decoder: *mut XLogReaderState) -> XLogRecPtr {
    (*(*decoder).record).header.xl_prev
}

/* added by s1 */

/// `#define XLogRecGetTotalLen(decoder) ((decoder)->record->header.xl_tot_len)`
#[inline(always)]
pub unsafe fn XLogRecGetTotalLen(decoder: *mut XLogReaderState) -> uint32 {
    (*(*decoder).record).header.xl_tot_len
}

/// ```c
/// #define XLogRecHasBlockData(decoder, block_id)      \
///     ((decoder)->record->blocks[block_id].has_data)
/// ```
#[inline(always)]
pub unsafe fn XLogRecHasBlockData(decoder: *mut XLogReaderState, block_id: c_int) -> bool {
    (*(&raw mut (*(*decoder).record).blocks)
        .cast::<DecodedBkpBlock>()
        .offset(block_id as isize))
    .has_data
}
