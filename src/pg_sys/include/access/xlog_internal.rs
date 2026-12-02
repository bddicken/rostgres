//! Twins of the macros and inline functions in
//! src/include/access/xlog_internal.h.

use core::ffi::*;

use crate::*;

/// ```c
/// #define XLogSegmentsPerXLogId(wal_segsz_bytes) \
///     (UINT64CONST(0x100000000) / (wal_segsz_bytes))
/// ```
///
/// The divisor is an int converted to uint64 by the usual arithmetic
/// conversions; the result is a uint64.
#[inline(always)]
pub fn XLogSegmentsPerXLogId(wal_segsz_bytes: c_int) -> uint64 {
    UINT64CONST(0x100000000) / (wal_segsz_bytes as uint64)
}

/// ```c
/// #define XLByteToSeg(xlrp, logSegNo, wal_segsz_bytes) \
///     logSegNo = (xlrp) / (wal_segsz_bytes)
/// ```
///
/// The macro assigns to its second argument, which the twin takes as a
/// pointer.  The division is in uint64: XLogRecPtr is a uint64 and the int
/// divisor is converted to it.
#[inline(always)]
pub unsafe fn XLByteToSeg(xlrp: XLogRecPtr, logSegNo: *mut XLogSegNo, wal_segsz_bytes: c_int) {
    *logSegNo = xlrp / (wal_segsz_bytes as uint64);
}

/// ```c
/// static inline void
/// XLogFileName(char *fname, TimeLineID tli, XLogSegNo logSegNo, int wal_segsz_bytes)
/// {
///     snprintf(fname, MAXFNAMELEN, "%08X%08X%08X", tli,
///              (uint32) (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)),
///              (uint32) (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)));
/// }
/// ```
#[inline(always)]
pub unsafe fn XLogFileName(
    fname: *mut c_char,
    tli: TimeLineID,
    logSegNo: XLogSegNo,
    wal_segsz_bytes: c_int,
) {
    crate::snprintf!(
        fname,
        MAXFNAMELEN as usize,
        "%08X%08X%08X",
        tli,
        (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32,
        (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32
    );
}
