//! Twins of the macros in src/include/access/xlogrecord.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/* added by e46 */

/// `#define SizeOfXLogRecord (offsetof(XLogRecord, xl_crc) + sizeof(pg_crc32c))`
///
/// A size_t (24).
pub const SizeOfXLogRecord: usize =
    core::mem::offset_of!(XLogRecord, xl_crc) + core::mem::size_of::<pg_crc32c>();

/// `#define SizeOfXLogRecordBlockHeader (offsetof(XLogRecordBlockHeader, data_length) + sizeof(uint16))`
///
/// A size_t (4).
pub const SizeOfXLogRecordBlockHeader: usize =
    core::mem::offset_of!(XLogRecordBlockHeader, data_length) + core::mem::size_of::<uint16>();

/// ```c
/// #define SizeOfXLogRecordBlockImageHeader    \
///     (offsetof(XLogRecordBlockImageHeader, bimg_info) + sizeof(uint8))
/// ```
///
/// A size_t (5).
pub const SizeOfXLogRecordBlockImageHeader: usize =
    core::mem::offset_of!(XLogRecordBlockImageHeader, bimg_info) + core::mem::size_of::<uint8>();

/// ```c
/// #define SizeOfXLogRecordBlockCompressHeader \
///     sizeof(XLogRecordBlockCompressHeader)
/// ```
///
/// A size_t (2).
pub const SizeOfXLogRecordBlockCompressHeader: usize =
    core::mem::size_of::<XLogRecordBlockCompressHeader>();

/// ```c
/// #define MaxSizeOfXLogRecordBlockHeader \
///     (SizeOfXLogRecordBlockHeader + \
///      SizeOfXLogRecordBlockImageHeader + \
///      SizeOfXLogRecordBlockCompressHeader + \
///      sizeof(RelFileLocator) + \
///      sizeof(BlockNumber))
/// ```
///
/// A size_t (27).
pub const MaxSizeOfXLogRecordBlockHeader: usize = SizeOfXLogRecordBlockHeader
    + SizeOfXLogRecordBlockImageHeader
    + SizeOfXLogRecordBlockCompressHeader
    + core::mem::size_of::<RelFileLocator>()
    + core::mem::size_of::<BlockNumber>();

/// `#define SizeOfXLogRecordDataHeaderShort (sizeof(uint8) * 2)`
///
/// A size_t (2).
pub const SizeOfXLogRecordDataHeaderShort: usize = core::mem::size_of::<uint8>() * 2;

/// `#define SizeOfXLogRecordDataHeaderLong (sizeof(uint8) + sizeof(uint32))`
///
/// A size_t (5).
pub const SizeOfXLogRecordDataHeaderLong: usize =
    core::mem::size_of::<uint8>() + core::mem::size_of::<uint32>();

const _: () = assert!(SizeOfXLogRecord == 24);
const _: () = assert!(SizeOfXLogRecordBlockHeader == 4);
const _: () = assert!(SizeOfXLogRecordBlockImageHeader == 5);
const _: () = assert!(SizeOfXLogRecordBlockCompressHeader == 2);
const _: () = assert!(MaxSizeOfXLogRecordBlockHeader == 27);
const _: () = assert!(SizeOfXLogRecordDataHeaderShort == 2);
const _: () = assert!(SizeOfXLogRecordDataHeaderLong == 5);

/* added by s1 */

/// ```c
/// #define BKPIMAGE_COMPRESSED(info) \
///     ((info & (BKPIMAGE_COMPRESS_PGLZ | BKPIMAGE_COMPRESS_LZ4 | \
///               BKPIMAGE_COMPRESS_ZSTD)) != 0)
/// ```
///
/// The one caller passes a uint8, promoted to int, and uses the result as a
/// truth value.
#[inline(always)]
pub fn BKPIMAGE_COMPRESSED(info: uint8) -> bool {
    (info as c_int & (BKPIMAGE_COMPRESS_PGLZ | BKPIMAGE_COMPRESS_LZ4 | BKPIMAGE_COMPRESS_ZSTD)) != 0
}
