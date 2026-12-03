//! Twins of the macros in src/include/storage/relfilelocator.h.

use crate::*;

/// Note: RelFileLocatorEquals and RelFileLocatorBackendEquals compare
/// relNumber first since that is most likely to be different in two unequal
/// RelFileLocators.  It is probably redundant to compare spcOid if the other
/// fields are found equal, but do it anyway to be sure.
///
/// ```c
/// #define RelFileLocatorEquals(locator1, locator2) \
///     ((locator1).relNumber == (locator2).relNumber && \
///      (locator1).dbOid == (locator2).dbOid && \
///      (locator1).spcOid == (locator2).spcOid)
/// ```
///
/// The macro only reads the fields; the twin takes both locators by value.
#[inline(always)]
pub fn RelFileLocatorEquals(locator1: RelFileLocator, locator2: RelFileLocator) -> bool {
    locator1.relNumber == locator2.relNumber
        && locator1.dbOid == locator2.dbOid
        && locator1.spcOid == locator2.spcOid
}

/// ```c
/// #define RelFileLocatorBackendIsTemp(rlocator) \
///     ((rlocator).backend != INVALID_PROC_NUMBER)
/// ```
///
/// The macro only reads the field; the twin takes the locator by value.
#[inline(always)]
pub fn RelFileLocatorBackendIsTemp(rlocator: RelFileLocatorBackend) -> bool {
    rlocator.backend != INVALID_PROC_NUMBER
}
