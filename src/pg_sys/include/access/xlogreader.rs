//! Twins of the macros in src/include/access/xlogreader.h.

use core::ffi::*;

use crate::*;

/// `#define XLogRecGetInfo(decoder) ((decoder)->record->header.xl_info)`
#[inline(always)]
pub unsafe fn XLogRecGetInfo(decoder: *mut XLogReaderState) -> uint8 {
    (*(*decoder).record).header.xl_info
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
