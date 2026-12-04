//! Twins of the macros in src/include/access/xlog.h.

use crate::*;

/// Do we need to WAL-log information required only for logical replication?
///
/// ```c
/// #define XLogLogicalInfoActive() \
///      (wal_level >= WAL_LEVEL_LOGICAL || XLogLogicalInfo)
/// ```
///
/// wal_level is an int and WAL_LEVEL_LOGICAL an enumerator of WalLevel; the
/// C compares them as ints.  The C expression is an int used as a truth
/// value.
#[inline(always)]
pub unsafe fn XLogLogicalInfoActive() -> bool {
    wal_level >= WAL_LEVEL_LOGICAL as core::ffi::c_int || XLogLogicalInfo
}

/// Is WAL-logging necessary for archival or log-shipping, or can we skip
/// WAL-logging if we fsync() the data before committing instead?
///
/// `#define XLogIsNeeded() (wal_level >= WAL_LEVEL_REPLICA)`
///
/// As in XLogLogicalInfoActive, wal_level is an int and the enumerator is
/// compared as an int.
#[inline(always)]
pub unsafe fn XLogIsNeeded() -> bool {
    wal_level >= WAL_LEVEL_REPLICA as core::ffi::c_int
}

/// Is WAL archiving enabled (always or only while server is running normally)?
///
/// ```c
/// #define XLogArchivingActive() \
///     (AssertMacro(XLogArchiveMode == ARCHIVE_MODE_OFF || wal_level >= WAL_LEVEL_REPLICA), XLogArchiveMode > ARCHIVE_MODE_OFF)
/// ```
///
/// XLogArchiveMode and wal_level are ints, compared with the enumerators
/// as ints.
#[inline(always)]
pub unsafe fn XLogArchivingActive() -> bool {
    crate::Assert!(
        XLogArchiveMode == ARCHIVE_MODE_OFF as core::ffi::c_int
            || wal_level >= WAL_LEVEL_REPLICA as core::ffi::c_int
    );
    XLogArchiveMode > ARCHIVE_MODE_OFF as core::ffi::c_int
}

/// Do we need to WAL-log information required only for Hot Standby and
/// logical replication?
///
/// `#define XLogStandbyInfoActive() (wal_level >= WAL_LEVEL_REPLICA)`
#[inline(always)]
pub unsafe fn XLogStandbyInfoActive() -> bool {
    wal_level >= WAL_LEVEL_REPLICA as core::ffi::c_int
}

/// Is WAL archiving enabled always (even during recovery)?
///
/// ```c
/// #define XLogArchivingAlways() \
///     (AssertMacro(XLogArchiveMode == ARCHIVE_MODE_OFF || wal_level >= WAL_LEVEL_REPLICA), XLogArchiveMode == ARCHIVE_MODE_ALWAYS)
/// ```
///
/// As in XLogArchivingActive, the enumerators are compared as ints.
#[inline(always)]
pub unsafe fn XLogArchivingAlways() -> bool {
    crate::Assert!(
        XLogArchiveMode == ARCHIVE_MODE_OFF as core::ffi::c_int
            || wal_level >= WAL_LEVEL_REPLICA as core::ffi::c_int
    );
    XLogArchiveMode == ARCHIVE_MODE_ALWAYS as core::ffi::c_int
}

/// Is a full-page image needed for hint bit updates?
///
/// Normally, we don't WAL-log hint bit updates, but if checksums are enabled,
/// we have to protect them against torn page writes.  When you only set
/// individual bits on a page, it's still consistent no matter what combination
/// of the bits make it to disk, but the checksum wouldn't match.  Also WAL-log
/// them if forced by wal_log_hints=on.
///
/// `#define XLogHintBitIsNeeded() (wal_log_hints || DataChecksumsEnabled())`
#[inline(always)]
pub unsafe fn XLogHintBitIsNeeded() -> bool {
    wal_log_hints || DataChecksumsEnabled()
}

/*
 * ```c
 * #ifdef WAL_DEBUG
 * extern PGDLLIMPORT bool XLOG_DEBUG;
 * #endif
 * ```
 *
 * WAL_DEBUG is a developer-only symbol of pg_config_manual.h that no
 * supported build defines, so bindgen never sees this declaration.  It is
 * written out here under the cfg of the same name for the WAL_DEBUG code of
 * generic_xlog.rs.
 */
#[cfg(WAL_DEBUG)]
unsafe extern "C" {
    pub static mut XLOG_DEBUG: bool;
}

/* added by e46 */

/*
 * ```c
 * #ifdef WAL_DEBUG
 * extern void InitWalDebug(void);
 * #endif
 * ```
 *
 * Under the developer-only WAL_DEBUG, as XLOG_DEBUG above, for the WAL_DEBUG
 * code of xloginsert.rs.
 */
#[cfg(WAL_DEBUG)]
unsafe extern "C" {
    pub fn InitWalDebug();
}
