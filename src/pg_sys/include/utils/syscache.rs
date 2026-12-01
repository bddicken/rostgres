//! Twins of the macros in src/include/utils/syscache.h.

use crate::*;

/// ```c
/// #define SearchSysCacheExists1(cacheId, key1) \
///     SearchSysCacheExists(cacheId, key1, 0, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheExists1(cacheId: SysCacheIdentifier, key1: Datum) -> bool {
    SearchSysCacheExists(cacheId, key1, 0, 0, 0)
}

/// ```c
/// #define GetSysCacheHashValue1(cacheId, key1) \
///     GetSysCacheHashValue(cacheId, key1, 0, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn GetSysCacheHashValue1(cacheId: SysCacheIdentifier, key1: Datum) -> uint32 {
    GetSysCacheHashValue(cacheId, key1, 0, 0, 0)
}
