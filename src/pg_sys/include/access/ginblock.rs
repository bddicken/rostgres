//! Twins of the macros in src/include/access/ginblock.h.
//!
//! The flag tests `( (GinPageGetOpaque(page)->flags & GIN_X) != 0 )` are an
//! int 0 or 1 in C; the twins return bool, which every caller uses as a
//! truth value or converts back to the same 0 or 1.

use core::ffi::*;
use core::mem::{offset_of, size_of};

use crate::*;

/// `#define GinPageGetMeta(p) ((GinMetaPageData *) PageGetContents(p))`
#[inline(always)]
pub unsafe fn GinPageGetMeta(p: Page) -> *mut GinMetaPageData {
    PageGetContents(p) as *mut GinMetaPageData
}

/// `#define GinPageGetOpaque(page) ( (GinPageOpaque) PageGetSpecialPointer(page) )`
#[inline(always)]
pub unsafe fn GinPageGetOpaque(page: Page) -> GinPageOpaque {
    PageGetSpecialPointer(page) as GinPageOpaque
}

/// `#define GinPageIsLeaf(page)    ( (GinPageGetOpaque(page)->flags & GIN_LEAF) != 0 )`
#[inline(always)]
pub unsafe fn GinPageIsLeaf(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_LEAF) != 0
}

/// `#define GinPageSetLeaf(page)   ( GinPageGetOpaque(page)->flags |= GIN_LEAF )`
///
/// The uint16 is promoted to int, or'ed, and stored back truncated.
#[inline(always)]
pub unsafe fn GinPageSetLeaf(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int | GIN_LEAF) as uint16;
}

/// `#define GinPageSetNonLeaf(page)    ( GinPageGetOpaque(page)->flags &= ~GIN_LEAF )`
#[inline(always)]
pub unsafe fn GinPageSetNonLeaf(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int & !GIN_LEAF) as uint16;
}

/// `#define GinPageIsData(page)    ( (GinPageGetOpaque(page)->flags & GIN_DATA) != 0 )`
#[inline(always)]
pub unsafe fn GinPageIsData(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_DATA) != 0
}

/// `#define GinPageSetData(page)   ( GinPageGetOpaque(page)->flags |= GIN_DATA )`
#[inline(always)]
pub unsafe fn GinPageSetData(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int | GIN_DATA) as uint16;
}

/// `#define GinPageIsList(page)    ( (GinPageGetOpaque(page)->flags & GIN_LIST) != 0 )`
#[inline(always)]
pub unsafe fn GinPageIsList(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_LIST) != 0
}

/// `#define GinPageSetList(page)   ( GinPageGetOpaque(page)->flags |= GIN_LIST )`
#[inline(always)]
pub unsafe fn GinPageSetList(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int | GIN_LIST) as uint16;
}

/// `#define GinPageHasFullRow(page)    ( (GinPageGetOpaque(page)->flags & GIN_LIST_FULLROW) != 0 )`
#[inline(always)]
pub unsafe fn GinPageHasFullRow(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_LIST_FULLROW) != 0
}

/// `#define GinPageSetFullRow(page)   ( GinPageGetOpaque(page)->flags |= GIN_LIST_FULLROW )`
#[inline(always)]
pub unsafe fn GinPageSetFullRow(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int | GIN_LIST_FULLROW) as uint16;
}

/// `#define GinPageIsCompressed(page)  ( (GinPageGetOpaque(page)->flags & GIN_COMPRESSED) != 0 )`
#[inline(always)]
pub unsafe fn GinPageIsCompressed(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_COMPRESSED) != 0
}

/// `#define GinPageSetCompressed(page)     ( GinPageGetOpaque(page)->flags |= GIN_COMPRESSED )`
#[inline(always)]
pub unsafe fn GinPageSetCompressed(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int | GIN_COMPRESSED) as uint16;
}

/// `#define GinPageIsDeleted(page) ( (GinPageGetOpaque(page)->flags & GIN_DELETED) != 0 )`
#[inline(always)]
pub unsafe fn GinPageIsDeleted(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_DELETED) != 0
}

/// `#define GinPageSetDeleted(page)    ( GinPageGetOpaque(page)->flags |= GIN_DELETED)`
#[inline(always)]
pub unsafe fn GinPageSetDeleted(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int | GIN_DELETED) as uint16;
}

/// `#define GinPageSetNonDeleted(page) ( GinPageGetOpaque(page)->flags &= ~GIN_DELETED)`
#[inline(always)]
pub unsafe fn GinPageSetNonDeleted(page: Page) {
    let o = GinPageGetOpaque(page);
    (*o).flags = ((*o).flags as c_int & !GIN_DELETED) as uint16;
}

/// `#define GinPageIsIncompleteSplit(page) ( (GinPageGetOpaque(page)->flags & GIN_INCOMPLETE_SPLIT) != 0 )`
#[inline(always)]
pub unsafe fn GinPageIsIncompleteSplit(page: Page) -> bool {
    ((*GinPageGetOpaque(page)).flags as c_int & GIN_INCOMPLETE_SPLIT) != 0
}

/// `#define GinPageRightMost(page) ( GinPageGetOpaque(page)->rightlink == InvalidBlockNumber)`
#[inline(always)]
pub unsafe fn GinPageRightMost(page: Page) -> bool {
    (*GinPageGetOpaque(page)).rightlink == InvalidBlockNumber
}

/// `#define GinPageGetDeleteXid(page) ( ((PageHeader) (page))->pd_prune_xid )`
#[inline(always)]
pub unsafe fn GinPageGetDeleteXid(page: Page) -> TransactionId {
    (*(page as PageHeader)).pd_prune_xid
}

/// `#define GinPageSetDeleteXid(page, xid) ( ((PageHeader) (page))->pd_prune_xid = xid)`
#[inline(always)]
pub unsafe fn GinPageSetDeleteXid(page: Page, xid: TransactionId) {
    (*(page as PageHeader)).pd_prune_xid = xid;
}

/// ```c
/// #define GinItemPointerGetBlockNumber(pointer) \
///     (ItemPointerGetBlockNumberNoCheck(pointer))
/// ```
#[inline(always)]
pub unsafe fn GinItemPointerGetBlockNumber(pointer: *const ItemPointerData) -> BlockNumber {
    ItemPointerGetBlockNumberNoCheck(pointer)
}

/// ```c
/// #define GinItemPointerGetOffsetNumber(pointer) \
///     (ItemPointerGetOffsetNumberNoCheck(pointer))
/// ```
#[inline(always)]
pub unsafe fn GinItemPointerGetOffsetNumber(pointer: *const ItemPointerData) -> OffsetNumber {
    ItemPointerGetOffsetNumberNoCheck(pointer)
}

/// ```c
/// #define GinItemPointerSetBlockNumber(pointer, blkno) \
///     (ItemPointerSetBlockNumber((pointer), (blkno)))
/// ```
#[inline(always)]
pub unsafe fn GinItemPointerSetBlockNumber(pointer: *mut ItemPointerData, blkno: BlockNumber) {
    ItemPointerSetBlockNumber(pointer, blkno);
}

/// ```c
/// #define GinItemPointerSetOffsetNumber(pointer, offnum) \
///     (ItemPointerSetOffsetNumber((pointer), (offnum)))
/// ```
#[inline(always)]
pub unsafe fn GinItemPointerSetOffsetNumber(pointer: *mut ItemPointerData, offnum: OffsetNumber) {
    ItemPointerSetOffsetNumber(pointer, offnum);
}

/// ```c
/// #define ItemPointerSetMin(p)  \
///     ItemPointerSet((p), (BlockNumber)0, (OffsetNumber)0)
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSetMin(p: *mut ItemPointerData) {
    ItemPointerSet(p, 0 as BlockNumber, 0 as OffsetNumber);
}

/// ```c
/// #define ItemPointerIsMin(p)  \
///     (GinItemPointerGetOffsetNumber(p) == (OffsetNumber)0 && \
///      GinItemPointerGetBlockNumber(p) == (BlockNumber)0)
/// ```
#[inline(always)]
pub unsafe fn ItemPointerIsMin(p: *const ItemPointerData) -> bool {
    GinItemPointerGetOffsetNumber(p) == 0 as OffsetNumber
        && GinItemPointerGetBlockNumber(p) == 0 as BlockNumber
}

/// ```c
/// #define ItemPointerSetMax(p)  \
///     ItemPointerSet((p), InvalidBlockNumber, (OffsetNumber)0xffff)
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSetMax(p: *mut ItemPointerData) {
    ItemPointerSet(p, InvalidBlockNumber, 0xffff as OffsetNumber);
}

/// ```c
/// #define ItemPointerSetLossyPage(p, b)  \
///     ItemPointerSet((p), (b), (OffsetNumber)0xffff)
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSetLossyPage(p: *mut ItemPointerData, b: BlockNumber) {
    ItemPointerSet(p, b, 0xffff as OffsetNumber);
}

/// ```c
/// #define ItemPointerIsLossyPage(p)  \
///     (GinItemPointerGetOffsetNumber(p) == (OffsetNumber)0xffff && \
///      GinItemPointerGetBlockNumber(p) != InvalidBlockNumber)
/// ```
#[inline(always)]
pub unsafe fn ItemPointerIsLossyPage(p: *const ItemPointerData) -> bool {
    GinItemPointerGetOffsetNumber(p) == 0xffff as OffsetNumber
        && GinItemPointerGetBlockNumber(p) != InvalidBlockNumber
}

/// ```c
/// #define PostingItemGetBlockNumber(pointer) \
///     BlockIdGetBlockNumber(&(pointer)->child_blkno)
/// ```
#[inline(always)]
pub unsafe fn PostingItemGetBlockNumber(pointer: *const PostingItem) -> BlockNumber {
    BlockIdGetBlockNumber(&raw const (*pointer).child_blkno)
}

/// ```c
/// #define PostingItemSetBlockNumber(pointer, blockNumber) \
///     BlockIdSet(&((pointer)->child_blkno), (blockNumber))
/// ```
#[inline(always)]
pub unsafe fn PostingItemSetBlockNumber(pointer: *mut PostingItem, blockNumber: BlockNumber) {
    BlockIdSet(&raw mut (*pointer).child_blkno, blockNumber);
}

/// ```c
/// #define GinCategoryOffset(itup,ginstate) \
///     (IndexInfoFindDataOffset((itup)->t_info) + \
///      ((ginstate)->oneCol ? 0 : sizeof(int16)))
/// ```
///
/// The conditional is a size_t (its arms are an int 0 and a size_t), as is
/// the sum.
#[inline(always)]
pub unsafe fn GinCategoryOffset(itup: *const IndexTupleData, ginstate: *const GinState) -> Size {
    IndexInfoFindDataOffset((*itup).t_info)
        + (if (*ginstate).oneCol {
            0
        } else {
            size_of::<int16>()
        })
}

/// ```c
/// #define GinGetNullCategory(itup,ginstate) \
///     (*((GinNullCategory *) ((char*)(itup) + GinCategoryOffset(itup,ginstate))))
/// ```
#[inline(always)]
pub unsafe fn GinGetNullCategory(
    itup: *const IndexTupleData,
    ginstate: *const GinState,
) -> GinNullCategory {
    *((itup as *const c_char).add(GinCategoryOffset(itup, ginstate)) as *const GinNullCategory)
}

/// ```c
/// #define GinSetNullCategory(itup,ginstate,c) \
///     (*((GinNullCategory *) ((char*)(itup) + GinCategoryOffset(itup,ginstate))) = (c))
/// ```
#[inline(always)]
pub unsafe fn GinSetNullCategory(
    itup: *mut IndexTupleData,
    ginstate: *const GinState,
    c: GinNullCategory,
) {
    *((itup as *mut c_char).add(GinCategoryOffset(itup, ginstate)) as *mut GinNullCategory) = c;
}

/// `#define GinGetNPosting(itup)  GinItemPointerGetOffsetNumber(&(itup)->t_tid)`
#[inline(always)]
pub unsafe fn GinGetNPosting(itup: *const IndexTupleData) -> OffsetNumber {
    GinItemPointerGetOffsetNumber(&raw const (*itup).t_tid)
}

/// `#define GinSetNPosting(itup,n)    ItemPointerSetOffsetNumber(&(itup)->t_tid,n)`
///
/// The C passes `n` (an int at every caller) to a static inline function
/// taking an OffsetNumber; the caller writes that conversion.
#[inline(always)]
pub unsafe fn GinSetNPosting(itup: *mut IndexTupleData, n: OffsetNumber) {
    ItemPointerSetOffsetNumber(&raw mut (*itup).t_tid, n);
}

/// `#define GIN_TREE_POSTING      ((OffsetNumber)0xffff)`
pub const GIN_TREE_POSTING: OffsetNumber = 0xffff;

/// `#define GinIsPostingTree(itup)    (GinGetNPosting(itup) == GIN_TREE_POSTING)`
#[inline(always)]
pub unsafe fn GinIsPostingTree(itup: *const IndexTupleData) -> bool {
    GinGetNPosting(itup) == GIN_TREE_POSTING
}

/// `#define GinSetPostingTree(itup, blkno)    ( GinSetNPosting((itup),GIN_TREE_POSTING), ItemPointerSetBlockNumber(&(itup)->t_tid, blkno) )`
#[inline(always)]
pub unsafe fn GinSetPostingTree(itup: *mut IndexTupleData, blkno: BlockNumber) {
    GinSetNPosting(itup, GIN_TREE_POSTING);
    ItemPointerSetBlockNumber(&raw mut (*itup).t_tid, blkno);
}

/// `#define GinGetPostingTree(itup) GinItemPointerGetBlockNumber(&(itup)->t_tid)`
#[inline(always)]
pub unsafe fn GinGetPostingTree(itup: *const IndexTupleData) -> BlockNumber {
    GinItemPointerGetBlockNumber(&raw const (*itup).t_tid)
}

/// `#define GIN_ITUP_COMPRESSED       (1U << 31)`
pub const GIN_ITUP_COMPRESSED: c_uint = 1 << 31;

/// `#define GinGetPostingOffset(itup) (GinItemPointerGetBlockNumber(&(itup)->t_tid) & (~GIN_ITUP_COMPRESSED))`
#[inline(always)]
pub unsafe fn GinGetPostingOffset(itup: *const IndexTupleData) -> BlockNumber {
    GinItemPointerGetBlockNumber(&raw const (*itup).t_tid) & (!GIN_ITUP_COMPRESSED)
}

/// `#define GinSetPostingOffset(itup,n) ItemPointerSetBlockNumber(&(itup)->t_tid,(n)|GIN_ITUP_COMPRESSED)`
///
/// `n | GIN_ITUP_COMPRESSED` is an unsigned int at every caller (`n` is a
/// uint32), passed as the BlockNumber it is.
#[inline(always)]
pub unsafe fn GinSetPostingOffset(itup: *mut IndexTupleData, n: c_uint) {
    ItemPointerSetBlockNumber(&raw mut (*itup).t_tid, n | GIN_ITUP_COMPRESSED);
}

/// `#define GinGetPosting(itup)           ((Pointer) ((char*)(itup) + GinGetPostingOffset(itup)))`
#[inline(always)]
pub unsafe fn GinGetPosting(itup: *mut IndexTupleData) -> Pointer {
    (itup as *mut c_char).wrapping_add(GinGetPostingOffset(itup) as usize) as Pointer
}

/// `#define GinItupIsCompressed(itup) ((GinItemPointerGetBlockNumber(&(itup)->t_tid) & GIN_ITUP_COMPRESSED) != 0)`
#[inline(always)]
pub unsafe fn GinItupIsCompressed(itup: *const IndexTupleData) -> bool {
    (GinItemPointerGetBlockNumber(&raw const (*itup).t_tid) & GIN_ITUP_COMPRESSED) != 0
}

/// Maximum size of an item on entry tree page. Make sure that we fit at least
/// three items on each page.
///
/// ```c
/// #define GinMaxItemSize \
///     Min(INDEX_SIZE_MASK, \
///         MAXALIGN_DOWN(((BLCKSZ - \
///                         MAXALIGN(SizeOfPageHeaderData + 3 * sizeof(ItemIdData)) - \
///                         MAXALIGN(sizeof(GinPageOpaqueData))) / 3)))
/// ```
///
/// INDEX_SIZE_MASK (an int) is compared with the uintptr_t of
/// MAXALIGN_DOWN, so both are size_t and so is the result.
pub const GinMaxItemSize: usize = {
    let a = INDEX_SIZE_MASK as usize;
    let b = MAXALIGN_DOWN(
        ((BLCKSZ as usize)
            - MAXALIGN(SizeOfPageHeaderData + 3 * size_of::<ItemIdData>())
            - MAXALIGN(size_of::<GinPageOpaqueData>()))
            / 3,
    );
    if a < b { a } else { b }
};

/// `#define GinGetDownlink(itup)  GinItemPointerGetBlockNumber(&(itup)->t_tid)`
#[inline(always)]
pub unsafe fn GinGetDownlink(itup: *const IndexTupleData) -> BlockNumber {
    GinItemPointerGetBlockNumber(&raw const (*itup).t_tid)
}

/// `#define GinSetDownlink(itup,blkno)    ItemPointerSet(&(itup)->t_tid, blkno, InvalidOffsetNumber)`
#[inline(always)]
pub unsafe fn GinSetDownlink(itup: *mut IndexTupleData, blkno: BlockNumber) {
    ItemPointerSet(&raw mut (*itup).t_tid, blkno, InvalidOffsetNumber);
}

/// ```c
/// #define GinDataLeafPageGetPostingList(page) \
///     (GinPostingList *) ((PageGetContents(page) + MAXALIGN(sizeof(ItemPointerData))))
/// ```
#[inline(always)]
pub unsafe fn GinDataLeafPageGetPostingList(page: Page) -> *mut GinPostingList {
    PageGetContents(page).add(MAXALIGN(size_of::<ItemPointerData>())) as *mut GinPostingList
}

/// ```c
/// #define GinDataLeafPageGetPostingListSize(page) \
///     (((PageHeader) page)->pd_lower - MAXALIGN(SizeOfPageHeaderData) - MAXALIGN(sizeof(ItemPointerData)))
/// ```
///
/// pd_lower (uint16) is promoted to int and converted to size_t for the
/// subtractions: a size_t, wrapping below zero as the C's does.
#[inline(always)]
pub unsafe fn GinDataLeafPageGetPostingListSize(page: Page) -> Size {
    ((*(page as PageHeader)).pd_lower as c_int as Size)
        .wrapping_sub(MAXALIGN(SizeOfPageHeaderData))
        .wrapping_sub(MAXALIGN(size_of::<ItemPointerData>()))
}

/// ```c
/// #define GinDataLeafPageIsEmpty(page) \
///     (GinPageIsCompressed(page) ? (GinDataLeafPageGetPostingListSize(page) == 0) : (GinPageGetOpaque(page)->maxoff < FirstOffsetNumber))
/// ```
#[inline(always)]
pub unsafe fn GinDataLeafPageIsEmpty(page: Page) -> bool {
    if GinPageIsCompressed(page) {
        GinDataLeafPageGetPostingListSize(page) == 0
    } else {
        ((*GinPageGetOpaque(page)).maxoff as c_int) < FirstOffsetNumber as c_int
    }
}

/// `#define GinDataLeafPageGetFreeSpace(page) PageGetExactFreeSpace(page)`
#[inline(always)]
pub unsafe fn GinDataLeafPageGetFreeSpace(page: Page) -> Size {
    PageGetExactFreeSpace(page)
}

/// `#define GinDataPageGetRightBound(page)    ((ItemPointer) PageGetContents(page))`
#[inline(always)]
pub unsafe fn GinDataPageGetRightBound(page: Page) -> ItemPointer {
    PageGetContents(page) as ItemPointer
}

/// ```c
/// #define GinDataPageGetData(page)   \
///     (PageGetContents(page) + MAXALIGN(sizeof(ItemPointerData)))
/// ```
#[inline(always)]
pub unsafe fn GinDataPageGetData(page: Page) -> *mut c_char {
    PageGetContents(page).add(MAXALIGN(size_of::<ItemPointerData>()))
}

/// ```c
/// #define GinDataPageGetPostingItem(page, i) \
///     ((PostingItem *) (GinDataPageGetData(page) + ((i)-1) * sizeof(PostingItem)))
/// ```
///
/// `(i)-1` is computed in int whatever the caller passes (an OffsetNumber
/// or an int expression such as `maxoff + 1`), then multiplied in size_t
/// (0 gives the size_t wrap of -sizeof, a pointer one item before the
/// array, as in C).
#[inline(always)]
pub unsafe fn GinDataPageGetPostingItem(page: Page, i: c_int) -> *mut PostingItem {
    GinDataPageGetData(page)
        .wrapping_add((i.wrapping_sub(1) as Size).wrapping_mul(size_of::<PostingItem>()))
        as *mut PostingItem
}

/// ```c
/// #define GinDataPageSetDataSize(page, size) \
///     { \
///         Assert(size <= GinDataPageMaxDataSize); \
///         ((PageHeader) page)->pd_lower = (size) + MAXALIGN(SizeOfPageHeaderData) + MAXALIGN(sizeof(ItemPointerData)); \
///     }
/// ```
///
/// Every caller's `size` is an int or a uint32, converted to size_t by the
/// comparison and the sum; the caller writes that conversion.  The sum is
/// truncated to the uint16 pd_lower.
#[inline(always)]
pub unsafe fn GinDataPageSetDataSize(page: Page, size: Size) {
    Assert!(size <= GinDataPageMaxDataSize);
    (*(page as PageHeader)).pd_lower =
        size.wrapping_add(MAXALIGN(SizeOfPageHeaderData))
            .wrapping_add(MAXALIGN(size_of::<ItemPointerData>())) as uint16;
}

/// ```c
/// #define GinNonLeafDataPageGetFreeSpace(page)   \
///     (GinDataPageMaxDataSize - \
///      GinPageGetOpaque(page)->maxoff * sizeof(PostingItem))
/// ```
#[inline(always)]
pub unsafe fn GinNonLeafDataPageGetFreeSpace(page: Page) -> Size {
    GinDataPageMaxDataSize.wrapping_sub(
        ((*GinPageGetOpaque(page)).maxoff as c_int as Size).wrapping_mul(size_of::<PostingItem>()),
    )
}

/// ```c
/// #define GinDataPageMaxDataSize \
///     (BLCKSZ - MAXALIGN(SizeOfPageHeaderData) \
///      - MAXALIGN(sizeof(ItemPointerData)) \
///      - MAXALIGN(sizeof(GinPageOpaqueData)))
/// ```
pub const GinDataPageMaxDataSize: usize = (BLCKSZ as usize)
    - MAXALIGN(SizeOfPageHeaderData)
    - MAXALIGN(size_of::<ItemPointerData>())
    - MAXALIGN(size_of::<GinPageOpaqueData>());

/// ```c
/// #define GinListPageSize  \
///     ( BLCKSZ - SizeOfPageHeaderData - MAXALIGN(sizeof(GinPageOpaqueData)) )
/// ```
pub const GinListPageSize: usize =
    (BLCKSZ as usize) - SizeOfPageHeaderData - MAXALIGN(size_of::<GinPageOpaqueData>());

/// `#define SizeOfGinPostingList(plist) (offsetof(GinPostingList, bytes) + SHORTALIGN((plist)->nbytes) )`
///
/// nbytes (uint16) is converted to uintptr_t by SHORTALIGN; the sum is a
/// size_t.
#[inline(always)]
pub unsafe fn SizeOfGinPostingList(plist: *const GinPostingList) -> usize {
    offset_of!(GinPostingList, bytes) + SHORTALIGN((*plist).nbytes as usize)
}

/// `#define GinNextPostingListSegment(cur) ((GinPostingList *) (((char *) (cur)) + SizeOfGinPostingList((cur))))`
///
/// Plain pointer arithmetic in C, which may step past the end of the
/// segments; the twin uses `wrapping_add` so that computing such a pointer
/// is defined, as it is in practice in C.
#[inline(always)]
pub unsafe fn GinNextPostingListSegment(cur: *mut GinPostingList) -> *mut GinPostingList {
    (cur as *mut c_char).wrapping_add(SizeOfGinPostingList(cur)) as *mut GinPostingList
}
