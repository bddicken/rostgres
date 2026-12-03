//! Twins of the macros in src/include/common/relpath.h.

use core::ffi::*;

use crate::*;

/// `#define InvalidRelFileNumber ((RelFileNumber) InvalidOid)`
///
/// A RelFileNumber, as the cast makes it.  In BLOCKLIST: bindgen evaluates
/// it to a bare i32.
pub const InvalidRelFileNumber: RelFileNumber = InvalidOid as RelFileNumber;

/// ```c
/// #define RelFileNumberIsValid(relnumber) \
///     ((bool) ((relnumber) != InvalidRelFileNumber))
/// ```
#[inline(always)]
pub fn RelFileNumberIsValid(relnumber: RelFileNumber) -> bool {
    relnumber != InvalidRelFileNumber
}

/// Name of major-version-specific tablespace subdirectories
///
/// ```c
/// #define TABLESPACE_VERSION_DIRECTORY "PG_" PG_MAJORVERSION "_" \
///                                      CppAsString2(CATALOG_VERSION_NO)
/// ```
///
/// The C pastes string literals together with the stringized catalog
/// version, which bindgen does not evaluate.  The string is written out in
/// full here and checked against PG_MAJORVERSION and CATALOG_VERSION_NO
/// when the crate is compiled, so a catalog version bump fails the build
/// until this is updated.
pub const TABLESPACE_VERSION_DIRECTORY: &CStr = c"PG_19_202610061";

/* Whether s is "PG_" major "_" followed by the decimal digits of catversion. */
const fn is_tablespace_version_directory(s: &CStr, major: &CStr, catversion: i64) -> bool {
    let s = s.to_bytes();
    let major = major.to_bytes();
    let mut digits: [u8; 20] = [0; 20];
    let mut ndigits = 0;
    let mut v = catversion;
    let mut i = 0;
    let mut j;

    if v <= 0 {
        return false;
    }
    while v > 0 {
        digits[ndigits] = b'0' + (v % 10) as u8;
        ndigits += 1;
        v /= 10;
    }
    if s.len() != 3 + major.len() + 1 + ndigits {
        return false;
    }
    if s[0] != b'P' || s[1] != b'G' || s[2] != b'_' {
        return false;
    }
    while i < major.len() {
        if s[3 + i] != major[i] {
            return false;
        }
        i += 1;
    }
    if s[3 + major.len()] != b'_' {
        return false;
    }
    j = 0;
    while j < ndigits {
        if s[3 + major.len() + 1 + j] != digits[ndigits - 1 - j] {
            return false;
        }
        j += 1;
    }
    true
}

const _: () = assert!(is_tablespace_version_directory(
    TABLESPACE_VERSION_DIRECTORY,
    PG_MAJORVERSION,
    CATALOG_VERSION_NO as i64
));

/// First argument is a RelFileLocator
///
/// ```c
/// #define relpathbackend(rlocator, backend, forknum) \
///     GetRelationPath((rlocator).dbOid, (rlocator).spcOid, (rlocator).relNumber, \
///                     backend, forknum)
/// ```
///
/// The twin takes the RelFileLocator by value; the macro only reads its
/// fields.  backend is converted to the int parameter, which a ProcNumber
/// already is.
#[inline(always)]
pub unsafe fn relpathbackend(
    rlocator: RelFileLocator,
    backend: c_int,
    forknum: ForkNumber,
) -> RelPathStr {
    GetRelationPath(
        rlocator.dbOid,
        rlocator.spcOid,
        rlocator.relNumber,
        backend,
        forknum,
    )
}

/// First argument is a RelFileLocator
///
/// ```c
/// #define relpathperm(rlocator, forknum) \
///     relpathbackend(rlocator, INVALID_PROC_NUMBER, forknum)
/// ```
///
/// The twin takes the RelFileLocator by value, as relpathbackend's does.
#[inline(always)]
pub unsafe fn relpathperm(rlocator: RelFileLocator, forknum: ForkNumber) -> RelPathStr {
    relpathbackend(rlocator, INVALID_PROC_NUMBER, forknum)
}

/// First argument is a RelFileLocatorBackend
///
/// ```c
/// #define relpath(rlocator, forknum) \
///     relpathbackend((rlocator).locator, (rlocator).backend, forknum)
/// ```
///
/// The twin takes the RelFileLocatorBackend by value; the macro only reads
/// its fields.
#[inline(always)]
pub unsafe fn relpath(rlocator: RelFileLocatorBackend, forknum: ForkNumber) -> RelPathStr {
    relpathbackend(rlocator.locator, rlocator.backend, forknum)
}
