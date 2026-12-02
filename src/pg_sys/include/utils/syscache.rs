//! Twins of the macros in src/include/utils/syscache.h.

use crate::*;

/// ```c
/// #define SearchSysCacheCopy1(cacheId, key1) \
///     SearchSysCacheCopy(cacheId, key1, 0, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheCopy1(cacheId: SysCacheIdentifier, key1: Datum) -> HeapTuple {
    SearchSysCacheCopy(cacheId, key1, 0, 0, 0)
}

/// ```c
/// #define SearchSysCacheCopy2(cacheId, key1, key2) \
///     SearchSysCacheCopy(cacheId, key1, key2, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheCopy2(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
) -> HeapTuple {
    SearchSysCacheCopy(cacheId, key1, key2, 0, 0)
}

/// ```c
/// #define SearchSysCacheExists1(cacheId, key1) \
///     SearchSysCacheExists(cacheId, key1, 0, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheExists1(cacheId: SysCacheIdentifier, key1: Datum) -> bool {
    SearchSysCacheExists(cacheId, key1, 0, 0, 0)
}

/// ```c
/// #define SearchSysCacheExists2(cacheId, key1, key2) \
///     SearchSysCacheExists(cacheId, key1, key2, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheExists2(cacheId: SysCacheIdentifier, key1: Datum, key2: Datum) -> bool {
    SearchSysCacheExists(cacheId, key1, key2, 0, 0)
}

/// ```c
/// #define SearchSysCacheExists3(cacheId, key1, key2, key3) \
///     SearchSysCacheExists(cacheId, key1, key2, key3, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheExists3(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
) -> bool {
    SearchSysCacheExists(cacheId, key1, key2, key3, 0)
}

/// ```c
/// #define SearchSysCacheExists4(cacheId, key1, key2, key3, key4) \
///     SearchSysCacheExists(cacheId, key1, key2, key3, key4)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheExists4(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> bool {
    SearchSysCacheExists(cacheId, key1, key2, key3, key4)
}

/// ```c
/// #define GetSysCacheHashValue1(cacheId, key1) \
///     GetSysCacheHashValue(cacheId, key1, 0, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn GetSysCacheHashValue1(cacheId: SysCacheIdentifier, key1: Datum) -> uint32 {
    GetSysCacheHashValue(cacheId, key1, 0, 0, 0)
}

/// ```c
/// #define GetSysCacheHashValue2(cacheId, key1, key2) \
///     GetSysCacheHashValue(cacheId, key1, key2, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn GetSysCacheHashValue2(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
) -> uint32 {
    GetSysCacheHashValue(cacheId, key1, key2, 0, 0)
}

/// ```c
/// #define GetSysCacheOid1(cacheId, oidcol, key1) \
///     GetSysCacheOid(cacheId, oidcol, key1, 0, 0, 0)
/// ```
///
/// `oidcol` is an AttrNumber; the caller converts an `Anum_*` constant
/// (a plain int in C) where the C's argument passing does.
#[inline(always)]
pub unsafe fn GetSysCacheOid1(cacheId: SysCacheIdentifier, oidcol: AttrNumber, key1: Datum) -> Oid {
    GetSysCacheOid(cacheId, oidcol, key1, 0, 0, 0)
}

/// ```c
/// #define GetSysCacheOid2(cacheId, oidcol, key1, key2) \
///     GetSysCacheOid(cacheId, oidcol, key1, key2, 0, 0)
/// ```
///
/// `oidcol` is an AttrNumber; the caller converts an `Anum_*` constant
/// (a plain int in C) where the C's argument passing does.
#[inline(always)]
pub unsafe fn GetSysCacheOid2(
    cacheId: SysCacheIdentifier,
    oidcol: AttrNumber,
    key1: Datum,
    key2: Datum,
) -> Oid {
    GetSysCacheOid(cacheId, oidcol, key1, key2, 0, 0)
}

/// ```c
/// #define GetSysCacheOid3(cacheId, oidcol, key1, key2, key3) \
///     GetSysCacheOid(cacheId, oidcol, key1, key2, key3, 0)
/// ```
///
/// `oidcol` is an AttrNumber; the caller converts an `Anum_*` constant
/// (a plain int in C) where the C's argument passing does.
#[inline(always)]
pub unsafe fn GetSysCacheOid3(
    cacheId: SysCacheIdentifier,
    oidcol: AttrNumber,
    key1: Datum,
    key2: Datum,
    key3: Datum,
) -> Oid {
    GetSysCacheOid(cacheId, oidcol, key1, key2, key3, 0)
}

/// ```c
/// #define GetSysCacheOid4(cacheId, oidcol, key1, key2, key3, key4) \
///     GetSysCacheOid(cacheId, oidcol, key1, key2, key3, key4)
/// ```
///
/// `oidcol` is an AttrNumber, as for GetSysCacheOid3.
#[inline(always)]
pub unsafe fn GetSysCacheOid4(
    cacheId: SysCacheIdentifier,
    oidcol: AttrNumber,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> Oid {
    GetSysCacheOid(cacheId, oidcol, key1, key2, key3, key4)
}

/// ```c
/// #define SearchSysCacheList1(cacheId, key1) \
///     SearchSysCacheList(cacheId, 1, key1, 0, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheList1(cacheId: SysCacheIdentifier, key1: Datum) -> *mut catclist {
    SearchSysCacheList(cacheId, 1, key1, 0, 0)
}

/// `#define ReleaseSysCacheList(x)  ReleaseCatCacheList(x)`
#[inline(always)]
pub unsafe fn ReleaseSysCacheList(x: *mut CatCList) {
    ReleaseCatCacheList(x)
}

/// ```c
/// #define SearchSysCacheList2(cacheId, key1, key2) \
///     SearchSysCacheList(cacheId, 2, key1, key2, 0)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheList2(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
) -> *mut catclist {
    SearchSysCacheList(cacheId, 2, key1, key2, 0)
}

/// ```c
/// #define SearchSysCacheList3(cacheId, key1, key2, key3) \
///     SearchSysCacheList(cacheId, 3, key1, key2, key3)
/// ```
#[inline(always)]
pub unsafe fn SearchSysCacheList3(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
) -> *mut catclist {
    SearchSysCacheList(cacheId, 3, key1, key2, key3)
}
