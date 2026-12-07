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

/// ```c
/// static inline bool
/// IsTLHistoryFileName(const char *fname)
/// {
///     return (strlen(fname) == 8 + strlen(".history") &&
///             strspn(fname, "0123456789ABCDEF") == 8 &&
///             strcmp(fname + 8, ".history") == 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn IsTLHistoryFileName(fname: *const c_char) -> bool {
    crate::libc::strlen(fname) == 8 + crate::libc::strlen(c".history".as_ptr())
        && crate::libc::strspn(fname, c"0123456789ABCDEF".as_ptr()) == 8
        && crate::libc::strcmp(fname.add(8), c".history".as_ptr()) == 0
}

/// ```c
/// static inline void
/// StatusFilePath(char *path, const char *xlog, const char *suffix)
/// {
///     snprintf(path, MAXPGPATH, XLOGDIR "/archive_status/%s%s", xlog, suffix);
/// }
/// ```
///
/// XLOGDIR is "pg_wal", written out in the format (checked by the assertion
/// after StatusFilePath()).
#[inline(always)]
pub unsafe fn StatusFilePath(path: *mut c_char, xlog: *const c_char, suffix: *const c_char) {
    crate::snprintf!(
        path,
        MAXPGPATH as usize,
        "pg_wal/archive_status/%s%s",
        xlog,
        suffix
    );
}

/* the XLOGDIR pasted into StatusFilePath()'s format */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/// ```c
/// #define XLogSegNoOffsetToRecPtr(segno, offset, wal_segsz_bytes, dest) \
///     (dest) = (segno) * (wal_segsz_bytes) + (offset)
/// ```
///
/// The macro assigns to its last argument, which the twin takes as a
/// pointer.  XLogSegNo is a uint64, so the int segment size is converted to
/// it, and so is the offset; the product and the sum wrap in uint64, as the
/// C's unsigned arithmetic does.  Every caller passes an int offset.
#[inline(always)]
pub unsafe fn XLogSegNoOffsetToRecPtr(
    segno: XLogSegNo,
    offset: c_int,
    wal_segsz_bytes: c_int,
    dest: *mut XLogRecPtr,
) {
    *dest = segno
        .wrapping_mul(wal_segsz_bytes as uint64)
        .wrapping_add(offset as uint64);
}

/// ```c
/// #define XLogSegmentOffset(xlogptr, wal_segsz_bytes) \
///     ((xlogptr) & ((wal_segsz_bytes) - 1))
/// ```
///
/// `wal_segsz_bytes - 1` is computed in int, then converted to uint64 for
/// the `&` with the XLogRecPtr; the result is a uint64.
#[inline(always)]
pub fn XLogSegmentOffset(xlogptr: XLogRecPtr, wal_segsz_bytes: c_int) -> uint64 {
    xlogptr & (wal_segsz_bytes.wrapping_sub(1) as uint64)
}

/// ```c
/// static inline void
/// XLogFilePath(char *path, TimeLineID tli, XLogSegNo logSegNo, int wal_segsz_bytes)
/// {
///     snprintf(path, MAXPGPATH, XLOGDIR "/%08X%08X%08X", tli,
///              (uint32) (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)),
///              (uint32) (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)));
/// }
/// ```
///
/// XLOGDIR is "pg_wal", written out in the format (checked by the assertion
/// after StatusFilePath()).
#[inline(always)]
pub unsafe fn XLogFilePath(
    path: *mut c_char,
    tli: TimeLineID,
    logSegNo: XLogSegNo,
    wal_segsz_bytes: c_int,
) {
    crate::snprintf!(
        path,
        MAXPGPATH as usize,
        "pg_wal/%08X%08X%08X",
        tli,
        (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32,
        (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32
    );
}

/* added by e34 */

/// ```c
/// static inline bool
/// IsXLogFileName(const char *fname)
/// {
///     return (strlen(fname) == XLOG_FNAME_LEN && \
///             strspn(fname, "0123456789ABCDEF") == XLOG_FNAME_LEN);
/// }
/// ```
///
/// XLOG_FNAME_LEN is a plain int (24), converted to size_t for the
/// comparisons.
#[inline(always)]
pub unsafe fn IsXLogFileName(fname: *const c_char) -> bool {
    crate::libc::strlen(fname) == XLOG_FNAME_LEN as usize
        && crate::libc::strspn(fname, c"0123456789ABCDEF".as_ptr()) == XLOG_FNAME_LEN as usize
}

/// ```c
/// static inline void
/// XLogFromFileName(const char *fname, TimeLineID *tli, XLogSegNo *logSegNo, int wal_segsz_bytes)
/// {
///     uint32      log;
///     uint32      seg;
///
///     sscanf(fname, "%08X%08X%08X", tli, &log, &seg);
///     *logSegNo = (uint64) log * XLogSegmentsPerXLogId(wal_segsz_bytes) + seg;
/// }
/// ```
///
/// `log` and `seg` are uninitialized in the C and read even if sscanf()
/// stores nothing; every caller tests IsXLogFileName() first, so all three
/// are stored.  Here they start at zero.  The product and the sum are in
/// uint64 and wrap as the C's do (seg is converted to uint64).
#[inline(always)]
pub unsafe fn XLogFromFileName(
    fname: *const c_char,
    tli: *mut TimeLineID,
    logSegNo: *mut XLogSegNo,
    wal_segsz_bytes: c_int,
) {
    let mut log: uint32 = 0;
    let mut seg: uint32 = 0;

    /* sscanf() is variadic: "%08X" takes an unsigned int * */
    crate::libc::sscanf(
        fname,
        c"%08X%08X%08X".as_ptr(),
        tli,
        &raw mut log,
        &raw mut seg,
    );
    *logSegNo = (log as uint64)
        .wrapping_mul(XLogSegmentsPerXLogId(wal_segsz_bytes))
        .wrapping_add(seg as uint64);
}

/// ```c
/// static inline void
/// TLHistoryFileName(char *fname, TimeLineID tli)
/// {
///     snprintf(fname, MAXFNAMELEN, "%08X.history", tli);
/// }
/// ```
#[inline(always)]
pub unsafe fn TLHistoryFileName(fname: *mut c_char, tli: TimeLineID) {
    crate::snprintf!(fname, MAXFNAMELEN as usize, "%08X.history", tli);
}

/// ```c
/// static inline void
/// TLHistoryFilePath(char *path, TimeLineID tli)
/// {
///     snprintf(path, MAXPGPATH, XLOGDIR "/%08X.history", tli);
/// }
/// ```
///
/// XLOGDIR is "pg_wal", written out in the format (checked by the assertion
/// after StatusFilePath()).
#[inline(always)]
pub unsafe fn TLHistoryFilePath(path: *mut c_char, tli: TimeLineID) {
    crate::snprintf!(path, MAXPGPATH as usize, "pg_wal/%08X.history", tli);
}

/// ```c
/// static inline bool
/// RmgrIdExists(RmgrId rmid)
/// {
///     return RmgrTable[rmid].rm_name != NULL;
/// }
/// ```
///
/// RmgrTable is declared with no length (`RmgrTable[]`), which the bindings
/// give as a zero-length array; the element is reached through a pointer.
/// A uint8 index is always within the table's RM_MAX_ID + 1 entries.
#[inline(always)]
pub unsafe fn RmgrIdExists(rmid: RmgrId) -> bool {
    !(*(&raw const RmgrTable).cast::<RmgrData>().add(rmid as usize))
        .rm_name
        .is_null()
}

/// ```c
/// static inline RmgrData
/// GetRmgr(RmgrId rmid)
/// {
///     if (unlikely(!RmgrIdExists(rmid)))
///         RmgrNotFound(rmid);
///     return RmgrTable[rmid];
/// }
/// ```
#[inline(always)]
pub unsafe fn GetRmgr(rmid: RmgrId) -> RmgrData {
    if !RmgrIdExists(rmid) {
        RmgrNotFound(rmid);
    }
    *(&raw const RmgrTable).cast::<RmgrData>().add(rmid as usize)
}

/* added by e46 */

/// `#define SizeOfXLogLongPHD MAXALIGN(sizeof(XLogLongPageHeaderData))`
///
/// MAXALIGN's result is a uintptr_t (40).
pub const SizeOfXLogLongPHD: usize = MAXALIGN(core::mem::size_of::<XLogLongPageHeaderData>());

/* added by e52 */

/// ```c
/// #define XLByteToPrevSeg(xlrp, logSegNo, wal_segsz_bytes) \
///     logSegNo = ((xlrp) - 1) / (wal_segsz_bytes)
/// ```
///
/// As XLByteToSeg, but a boundary byte is taken to be in the previous
/// segment.  The macro assigns to its second argument, which the twin takes
/// as a pointer.  The arithmetic is in uint64: `(xlrp) - 1` wraps for 0, as
/// the C's unsigned subtraction does, and the int divisor is converted to
/// uint64.
#[inline(always)]
pub unsafe fn XLByteToPrevSeg(xlrp: XLogRecPtr, logSegNo: *mut XLogSegNo, wal_segsz_bytes: c_int) {
    *logSegNo = xlrp.wrapping_sub(1) / (wal_segsz_bytes as uint64);
}

/* added by e54 */

/// ```c
/// #define XLogMBVarToSegs(mbvar, wal_segsz_bytes) \
///     ((mbvar) / ((wal_segsz_bytes) / (1024 * 1024)))
/// ```
///
/// Every caller passes two ints (a size GUC in megabytes and
/// wal_segment_size), so the expression is an int.  wal_segment_size is at
/// least 1 MB, so the inner quotient is never zero; the divisions cannot
/// overflow.
#[inline(always)]
pub fn XLogMBVarToSegs(mbvar: c_int, wal_segsz_bytes: c_int) -> c_int {
    mbvar.wrapping_div(wal_segsz_bytes.wrapping_div(1024 * 1024))
}

/* added by e65 */

/// ```c
/// #define XLByteInSeg(xlrp, logSegNo, wal_segsz_bytes) \
///     (((xlrp) / (wal_segsz_bytes)) == (logSegNo))
/// ```
///
/// The division is in uint64: XLogRecPtr is a uint64 and the int divisor is
/// converted to it, as in `XLByteToSeg`.  The C value is a comparison, used
/// as a truth value by every caller.
#[inline(always)]
pub fn XLByteInSeg(xlrp: XLogRecPtr, logSegNo: XLogSegNo, wal_segsz_bytes: c_int) -> bool {
    (xlrp / (wal_segsz_bytes as uint64)) == logSegNo
}

/* added by e64 */

/// `#define SizeOfXLogShortPHD MAXALIGN(sizeof(XLogPageHeaderData))`
///
/// MAXALIGN's result is a uintptr_t (24).
pub const SizeOfXLogShortPHD: usize = MAXALIGN(core::mem::size_of::<XLogPageHeaderData>());

const _: () = assert!(SizeOfXLogShortPHD == 24);

/// ```c
/// #define XRecOffIsValid(xlrp) \
///     ((xlrp) % XLOG_BLCKSZ >= SizeOfXLogShortPHD)
/// ```
///
/// The int XLOG_BLCKSZ is converted to uint64 for the remainder, which is
/// compared with the uintptr_t SizeOfXLogShortPHD in uint64.  The C
/// expression is an int used as a truth value.
#[inline(always)]
pub fn XRecOffIsValid(xlrp: XLogRecPtr) -> bool {
    xlrp % (XLOG_BLCKSZ as uint64) >= SizeOfXLogShortPHD as uint64
}

/* added by e57 */

/// check that the given size is a valid wal_segment_size
///
/// `#define IsPowerOf2(x) (x > 0 && ((x) & ((x)-1)) == 0)`
///
/// Every caller passes an int.  `x - 1` is evaluated only when x > 0, so it
/// cannot overflow.  The C value is a truth value.
#[inline(always)]
pub fn IsPowerOf2(x: c_int) -> bool {
    x > 0 && (x & (x - 1)) == 0
}

/// ```c
/// #define IsValidWalSegSize(size) \
///      (IsPowerOf2(size) && \
///      ((size) >= WalSegMinSize && (size) <= WalSegMaxSize))
/// ```
///
/// WalSegMinSize and WalSegMaxSize are the plain int products
/// `1024 * 1024` and `1024 * 1024 * 1024`.  Every caller passes an int; the
/// C value is a truth value.
#[inline(always)]
pub fn IsValidWalSegSize(size: c_int) -> bool {
    IsPowerOf2(size) && (size >= WalSegMinSize && size <= WalSegMaxSize)
}

/// Is an XLogRecPtr within a particular XLOG segment?  For XLByteInPrevSeg,
/// a boundary byte is taken to be in the previous segment.
///
/// ```c
/// #define XLByteInPrevSeg(xlrp, logSegNo, wal_segsz_bytes) \
///     ((((xlrp) - 1) / (wal_segsz_bytes)) == (logSegNo))
/// ```
///
/// As for XLByteToPrevSeg, the subtraction wraps in uint64 and the int
/// divisor is converted to uint64.  The C value is a truth value.
#[inline(always)]
pub fn XLByteInPrevSeg(xlrp: XLogRecPtr, logSegNo: XLogSegNo, wal_segsz_bytes: c_int) -> bool {
    (xlrp.wrapping_sub(1) / (wal_segsz_bytes as uint64)) == logSegNo
}

/* added by e63 */

/// ```c
/// static inline bool
/// IsPartialXLogFileName(const char *fname)
/// {
///     return (strlen(fname) == XLOG_FNAME_LEN + strlen(".partial") &&
///             strspn(fname, "0123456789ABCDEF") == XLOG_FNAME_LEN &&
///             strcmp(fname + XLOG_FNAME_LEN, ".partial") == 0);
/// }
/// ```
///
/// XLOG_FNAME_LEN is a plain int (24), converted to size_t where it meets
/// strlen() and strspn().
#[inline(always)]
pub unsafe fn IsPartialXLogFileName(fname: *const c_char) -> bool {
    crate::libc::strlen(fname)
        == (XLOG_FNAME_LEN as usize) + crate::libc::strlen(c".partial".as_ptr())
        && crate::libc::strspn(fname, c"0123456789ABCDEF".as_ptr()) == XLOG_FNAME_LEN as usize
        && crate::libc::strcmp(fname.add(XLOG_FNAME_LEN as usize), c".partial".as_ptr()) == 0
}

/// ```c
/// static inline bool
/// IsBackupHistoryFileName(const char *fname)
/// {
///     return (strlen(fname) > XLOG_FNAME_LEN &&
///             strspn(fname, "0123456789ABCDEF") == XLOG_FNAME_LEN &&
///             strcmp(fname + strlen(fname) - strlen(".backup"), ".backup") == 0);
/// }
/// ```
///
/// The first test keeps fname + strlen(fname) - strlen(".backup") inside
/// the string (a length above 24 is at least 7).
#[inline(always)]
pub unsafe fn IsBackupHistoryFileName(fname: *const c_char) -> bool {
    crate::libc::strlen(fname) > XLOG_FNAME_LEN as usize
        && crate::libc::strspn(fname, c"0123456789ABCDEF".as_ptr()) == XLOG_FNAME_LEN as usize
        && crate::libc::strcmp(
            fname
                .add(crate::libc::strlen(fname))
                .sub(crate::libc::strlen(c".backup".as_ptr())),
            c".backup".as_ptr(),
        ) == 0
}

/* added by e71 */

/// ```c
/// static inline void
/// BackupHistoryFileName(char *fname, TimeLineID tli, XLogSegNo logSegNo, XLogRecPtr startpoint, int wal_segsz_bytes)
/// {
///     snprintf(fname, MAXFNAMELEN, "%08X%08X%08X.%08X.backup", tli,
///              (uint32) (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)),
///              (uint32) (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)),
///              (uint32) (XLogSegmentOffset(startpoint, wal_segsz_bytes)));
/// }
/// ```
#[inline(always)]
pub unsafe fn BackupHistoryFileName(
    fname: *mut c_char,
    tli: TimeLineID,
    logSegNo: XLogSegNo,
    startpoint: XLogRecPtr,
    wal_segsz_bytes: c_int,
) {
    crate::snprintf!(
        fname,
        MAXFNAMELEN as usize,
        "%08X%08X%08X.%08X.backup",
        tli,
        (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32,
        (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32,
        XLogSegmentOffset(startpoint, wal_segsz_bytes) as uint32
    );
}

/// ```c
/// static inline void
/// BackupHistoryFilePath(char *path, TimeLineID tli, XLogSegNo logSegNo, XLogRecPtr startpoint, int wal_segsz_bytes)
/// {
///     snprintf(path, MAXPGPATH, XLOGDIR "/%08X%08X%08X.%08X.backup", tli,
///              (uint32) (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)),
///              (uint32) (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)),
///              (uint32) (XLogSegmentOffset((startpoint), wal_segsz_bytes)));
/// }
/// ```
///
/// XLOGDIR ("pg_wal") is pasted into the format, which is written out in
/// full; the assertion below checks the constant.
#[inline(always)]
pub unsafe fn BackupHistoryFilePath(
    path: *mut c_char,
    tli: TimeLineID,
    logSegNo: XLogSegNo,
    startpoint: XLogRecPtr,
    wal_segsz_bytes: c_int,
) {
    crate::snprintf!(
        path,
        MAXPGPATH as usize,
        "pg_wal/%08X%08X%08X.%08X.backup",
        tli,
        (logSegNo / XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32,
        (logSegNo % XLogSegmentsPerXLogId(wal_segsz_bytes)) as uint32,
        XLogSegmentOffset(startpoint, wal_segsz_bytes) as uint32
    );
}

const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/* added by xr */

/// ```c
/// #define XLogPageHeaderSize(hdr)     \
///     (((hdr)->xlp_info & XLP_LONG_HEADER) ? SizeOfXLogLongPHD : SizeOfXLogShortPHD)
/// ```
///
/// Both arms are size_t (MAXALIGN(sizeof(...))), so the result is a size_t.
#[inline(always)]
pub unsafe fn XLogPageHeaderSize(hdr: XLogPageHeader) -> usize {
    if ((*hdr).xlp_info as c_int & XLP_LONG_HEADER) != 0 {
        SizeOfXLogLongPHD
    } else {
        SizeOfXLogShortPHD
    }
}
