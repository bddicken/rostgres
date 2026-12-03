//! Twins of the macros in src/include/access/hash.h.

use core::ffi::*;

use crate::*;

/// `#define InvalidBucket ((Bucket) 0xFFFFFFFF)`
pub const InvalidBucket: Bucket = 0xFFFFFFFF;

/// Mapping from hash bucket number to physical block number of bucket's
/// starting page.  Beware of multiple evaluations of argument!
///
/// ```c
/// #define BUCKET_TO_BLKNO(metap,B) \
///         ((BlockNumber) ((B) + ((B) ? (metap)->hashm_spares[_hash_spareindex((B)+1)-1] : 0)) + 1)
/// ```
///
/// Every caller passes a Bucket (uint32): `(B)+1` and the sum are uint32,
/// wrapping as in C; the `+ 1` after the cast to BlockNumber is uint32 too.
/// `_hash_spareindex()` returns uint32, so `- 1` is uint32 as well.  The
/// spares element is read through a pointer, without a bounds check, as the
/// C reads it.
#[inline(always)]
pub unsafe fn BUCKET_TO_BLKNO(metap: HashMetaPage, B: Bucket) -> BlockNumber {
    (B.wrapping_add(if B != 0 {
        *(&raw const (*metap).hashm_spares)
            .cast::<uint32>()
            .add(_hash_spareindex(B.wrapping_add(1)).wrapping_sub(1) as usize)
    } else {
        0
    }) as BlockNumber)
        .wrapping_add(1)
}

/// `#define HashPageGetOpaque(page) ((HashPageOpaque) PageGetSpecialPointer(page))`
#[inline(always)]
pub unsafe fn HashPageGetOpaque(page: Page) -> HashPageOpaque {
    PageGetSpecialPointer(page) as HashPageOpaque
}

/// `#define H_NEEDS_SPLIT_CLEANUP(opaque) (((opaque)->hasho_flag & LH_BUCKET_NEEDS_SPLIT_CLEANUP) != 0)`
#[inline(always)]
pub unsafe fn H_NEEDS_SPLIT_CLEANUP(opaque: HashPageOpaque) -> bool {
    ((*opaque).hasho_flag as c_int & LH_BUCKET_NEEDS_SPLIT_CLEANUP) != 0
}

/// `#define H_BUCKET_BEING_SPLIT(opaque) (((opaque)->hasho_flag & LH_BUCKET_BEING_SPLIT) != 0)`
#[inline(always)]
pub unsafe fn H_BUCKET_BEING_SPLIT(opaque: HashPageOpaque) -> bool {
    ((*opaque).hasho_flag as c_int & LH_BUCKET_BEING_SPLIT) != 0
}

/// `#define H_BUCKET_BEING_POPULATED(opaque) (((opaque)->hasho_flag & LH_BUCKET_BEING_POPULATED) != 0)`
#[inline(always)]
pub unsafe fn H_BUCKET_BEING_POPULATED(opaque: HashPageOpaque) -> bool {
    ((*opaque).hasho_flag as c_int & LH_BUCKET_BEING_POPULATED) != 0
}

/// `#define H_HAS_DEAD_TUPLES(opaque) (((opaque)->hasho_flag & LH_PAGE_HAS_DEAD_TUPLES) != 0)`
#[inline(always)]
pub unsafe fn H_HAS_DEAD_TUPLES(opaque: HashPageOpaque) -> bool {
    ((*opaque).hasho_flag as c_int & LH_PAGE_HAS_DEAD_TUPLES) != 0
}

/// ```c
/// #define HashScanPosIsPinned(scanpos) \
/// ( \
///     AssertMacro(BlockNumberIsValid((scanpos).currPage) || \
///                 !BufferIsValid((scanpos).buf)), \
///     BufferIsValid((scanpos).buf) \
/// )
/// ```
///
/// The C macro takes the struct as an lvalue; the twin takes its address.
#[inline(always)]
pub unsafe fn HashScanPosIsPinned(scanpos: *const HashScanPosData) -> bool {
    Assert!(BlockNumberIsValid((*scanpos).currPage) || !BufferIsValid((*scanpos).buf));
    BufferIsValid((*scanpos).buf)
}

/// ```c
/// #define HashScanPosIsValid(scanpos) \
/// ( \
///     AssertMacro(BlockNumberIsValid((scanpos).currPage) || \
///                 !BufferIsValid((scanpos).buf)), \
///     BlockNumberIsValid((scanpos).currPage) \
/// )
/// ```
#[inline(always)]
pub unsafe fn HashScanPosIsValid(scanpos: *const HashScanPosData) -> bool {
    Assert!(BlockNumberIsValid((*scanpos).currPage) || !BufferIsValid((*scanpos).buf));
    BlockNumberIsValid((*scanpos).currPage)
}

/// ```c
/// #define HashScanPosInvalidate(scanpos) \
///     do { \
///         (scanpos).buf = InvalidBuffer; \
///         (scanpos).currPage = InvalidBlockNumber; \
///         (scanpos).nextPage = InvalidBlockNumber; \
///         (scanpos).prevPage = InvalidBlockNumber; \
///         (scanpos).firstItem = 0; \
///         (scanpos).lastItem = 0; \
///         (scanpos).itemIndex = 0; \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn HashScanPosInvalidate(scanpos: *mut HashScanPosData) {
    (*scanpos).buf = InvalidBuffer as Buffer;
    (*scanpos).currPage = InvalidBlockNumber;
    (*scanpos).nextPage = InvalidBlockNumber;
    (*scanpos).prevPage = InvalidBlockNumber;
    (*scanpos).firstItem = 0;
    (*scanpos).lastItem = 0;
    (*scanpos).itemIndex = 0;
}

/// ```c
/// #define HashGetFillFactor(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_INDEX && \
///                  relation->rd_rel->relam == HASH_AM_OID), \
///      (relation)->rd_options ? \
///      ((HashOptions *) (relation)->rd_options)->fillfactor : \
///      HASH_DEFAULT_FILLFACTOR)
/// ```
///
/// An int.
#[inline(always)]
pub unsafe fn HashGetFillFactor(relation: Relation) -> c_int {
    Assert!(
        (*(*relation).rd_rel).relkind as c_int == RELKIND_INDEX as c_int
            && (*(*relation).rd_rel).relam == HASH_AM_OID as Oid
    );
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut HashOptions)).fillfactor
    } else {
        HASH_DEFAULT_FILLFACTOR
    }
}

/// `#define HashGetTargetPageUsage(relation) (BLCKSZ * HashGetFillFactor(relation) / 100)`
///
/// An int; the fill factor is at most 100, so the product cannot overflow.
#[inline(always)]
pub unsafe fn HashGetTargetPageUsage(relation: Relation) -> c_int {
    BLCKSZ * HashGetFillFactor(relation) / 100
}

/// Maximum size of a hash index item (it's okay to have only one per page)
///
/// ```c
/// #define HashMaxItemSize(page) \
///     MAXALIGN_DOWN(PageGetPageSize(page) - \
///                   SizeOfPageHeaderData - \
///                   sizeof(ItemIdData) - \
///                   MAXALIGN(sizeof(HashPageOpaqueData)))
/// ```
///
/// Computed in size_t.  The page size of a formatted page exceeds the sum
/// subtracted, so the subtraction does not wrap.
#[inline(always)]
pub unsafe fn HashMaxItemSize(page: Page) -> Size {
    MAXALIGN_DOWN(
        PageGetPageSize(page)
            - SizeOfPageHeaderData
            - core::mem::size_of::<ItemIdData>()
            - MAXALIGN(core::mem::size_of::<HashPageOpaqueData>()),
    )
}

/// `#define ALL_SET ((uint32) ~0)`
pub const ALL_SET: uint32 = !0;

/// `#define BMPGSZ_BYTE(metap) ((metap)->hashm_bmsize)`
///
/// A uint16.
#[inline(always)]
pub unsafe fn BMPGSZ_BYTE(metap: HashMetaPage) -> uint16 {
    (*metap).hashm_bmsize
}

/// `#define BMPGSZ_BIT(metap) ((metap)->hashm_bmsize << BYTE_TO_BIT)`
///
/// An int: the uint16 is promoted before the shift.
#[inline(always)]
pub unsafe fn BMPGSZ_BIT(metap: HashMetaPage) -> c_int {
    ((*metap).hashm_bmsize as c_int) << BYTE_TO_BIT
}

/// `#define BMPG_SHIFT(metap) ((metap)->hashm_bmshift)`
///
/// A uint16.
#[inline(always)]
pub unsafe fn BMPG_SHIFT(metap: HashMetaPage) -> uint16 {
    (*metap).hashm_bmshift
}

/// `#define BMPG_MASK(metap) (BMPGSZ_BIT(metap) - 1)`
///
/// An int.  hashm_bmsize is a power of 2 no larger than a page, so
/// BMPGSZ_BIT is at least 8 and the subtraction cannot overflow.
#[inline(always)]
pub unsafe fn BMPG_MASK(metap: HashMetaPage) -> c_int {
    BMPGSZ_BIT(metap) - 1
}

/// `#define HashPageGetBitmap(page) ((uint32 *) PageGetContents(page))`
#[inline(always)]
pub unsafe fn HashPageGetBitmap(page: Page) -> *mut uint32 {
    PageGetContents(page) as *mut uint32
}

/// ```c
/// #define HashGetMaxBitmapSize(page) \
///     (PageGetPageSize((Page) page) - \
///      (MAXALIGN(SizeOfPageHeaderData) + MAXALIGN(sizeof(HashPageOpaqueData))))
/// ```
///
/// A size_t; the page size of a formatted page exceeds the sum.
#[inline(always)]
pub unsafe fn HashGetMaxBitmapSize(page: Page) -> Size {
    PageGetPageSize(page)
        - (MAXALIGN(SizeOfPageHeaderData) + MAXALIGN(core::mem::size_of::<HashPageOpaqueData>()))
}

/// `#define HashPageGetMeta(page) ((HashMetaPage) PageGetContents(page))`
#[inline(always)]
pub unsafe fn HashPageGetMeta(page: Page) -> HashMetaPage {
    PageGetContents(page) as HashMetaPage
}

/// The bit number N of CLRBIT, SETBIT and ISSET, in the type of the
/// caller's expression: hashovfl.c passes a uint32 to SETBIT and an int32
/// to ISSET and CLRBIT, hash_xlog.c a uint32.  `(N)/BITS_PER_MAP` and
/// `(N)%BITS_PER_MAP` are computed in that type (BITS_PER_MAP, an int, is
/// converted to uint32 for a uint32 N), and `1 << n` is an int.  Every
/// caller's N is non-negative and n is 0 to 31; `1 << 31` is INT_MIN in
/// compiled C, as it is here.
pub trait HashBitNo: Copy {
    /// `(N)/BITS_PER_MAP`, as the array index it becomes
    fn word(self) -> isize;
    /// `1<<((N)%BITS_PER_MAP)`, an int
    fn mask(self) -> c_int;
}

impl HashBitNo for uint32 {
    #[inline(always)]
    fn word(self) -> isize {
        (self / BITS_PER_MAP as uint32) as isize
    }
    #[inline(always)]
    fn mask(self) -> c_int {
        (1 as c_int) << (self % BITS_PER_MAP as uint32)
    }
}

impl HashBitNo for int32 {
    #[inline(always)]
    fn word(self) -> isize {
        (self / BITS_PER_MAP) as isize
    }
    #[inline(always)]
    fn mask(self) -> c_int {
        (1 as c_int).wrapping_shl((self % BITS_PER_MAP) as u32)
    }
}

/// Given the address of the beginning of a bit map, clear the nth bit.
///
/// `#define CLRBIT(A, N) ((A)[(N)/BITS_PER_MAP] &= ~(1<<((N)%BITS_PER_MAP)))`
///
/// The int `~(1 << n)` is converted to uint32 for the `&=`.  The element is
/// reached through a pointer, unchecked, as in C.
#[inline(always)]
pub unsafe fn CLRBIT<N: HashBitNo>(A: *mut uint32, N: N) {
    let p = A.offset(N.word());
    *p &= (!N.mask()) as uint32;
}

/// `#define SETBIT(A, N) ((A)[(N)/BITS_PER_MAP] |= (1<<((N)%BITS_PER_MAP)))`
///
/// As CLRBIT.
#[inline(always)]
pub unsafe fn SETBIT<N: HashBitNo>(A: *mut uint32, N: N) {
    let p = A.offset(N.word());
    *p |= N.mask() as uint32;
}

/// `#define ISSET(A, N) ((A)[(N)/BITS_PER_MAP] & (1<<((N)%BITS_PER_MAP)))`
///
/// As CLRBIT; the result is the uint32 of the `&`.
#[inline(always)]
pub unsafe fn ISSET<N: HashBitNo>(A: *const uint32, N: N) -> uint32 {
    *A.offset(N.word()) & N.mask() as uint32
}
