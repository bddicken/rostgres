/*-------------------------------------------------------------------------
 *
 * tidstore.rs
 *		TID (ItemPointerData) storage implementation.
 *
 * TidStore is a in-memory data structure to store TIDs (ItemPointerData).
 * Internally it uses a radix tree as the storage for TIDs. The key is the
 * BlockNumber and the value is a bitmap of offsets, BlocktableEntry.
 *
 * TidStore can be shared among parallel worker processes by using
 * TidStoreCreateShared(). Other backends can attach to the shared TidStore
 * by TidStoreAttach().
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/common/tidstore.rs
 *
 * Ported from tidstore.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(TidStoreCreateLocal(_, _));
pg_check_decl!(TidStoreCreateShared(_, _));
pg_check_decl!(TidStoreAttach(_, _));
pg_check_decl!(TidStoreDetach(_));
pg_check_decl!(TidStoreLockExclusive(_));
pg_check_decl!(TidStoreLockShare(_));
pg_check_decl!(TidStoreUnlock(_));
pg_check_decl!(TidStoreDestroy(_));
pg_check_decl!(TidStoreSetBlockOffsets(_, _, _, _));
pg_check_decl!(TidStoreIsMember(_, _));
pg_check_decl!(TidStoreBeginIterate(_));
pg_check_decl!(TidStoreIterateNext(_));
pg_check_decl!(TidStoreEndIterate(_));
pg_check_decl!(TidStoreMemoryUsage(_));
pg_check_decl!(TidStoreGetDSA(_));
pg_check_decl!(TidStoreGetHandle(_));
pg_check_decl!(TidStoreGetBlockOffsets(_, _, _));

/* #define WORDNUM(x)	((x) / BITS_PER_BITMAPWORD) */
#[inline(always)]
fn WORDNUM(x: c_int) -> c_int {
    x / BITS_PER_BITMAPWORD
}
/* #define BITNUM(x)	((x) % BITS_PER_BITMAPWORD) */
#[inline(always)]
fn BITNUM(x: c_int) -> c_int {
    x % BITS_PER_BITMAPWORD
}

/* number of active words for a page: */
/* #define WORDS_PER_PAGE(n) ((n) / BITS_PER_BITMAPWORD + 1) */
#[inline(always)]
const fn WORDS_PER_PAGE(n: c_int) -> c_int {
    n / BITS_PER_BITMAPWORD + 1
}

/* number of offsets we can store in the header of a BlocktableEntry */
/*
 * #define NUM_FULL_OFFSETS ((sizeof(uintptr_t) - sizeof(uint8) - sizeof(int8)) / sizeof(OffsetNumber))
 * (a size_t)
 */
const NUM_FULL_OFFSETS: usize =
    (size_of::<usize>() - size_of::<uint8>() - size_of::<int8>()) / size_of::<OffsetNumber>();

/*
 * This is named similarly to PagetableEntry in tidbitmap.c
 * because the two have a similar function.
 */
/* the anonymous struct of BlocktableEntry.header */
#[repr(C)]
struct BlocktableEntry_header {
    /* #ifndef WORDS_BIGENDIAN */
    /*
     * We need to position this member to reserve space for the backing
     * radix tree to tag the lowest bit when struct 'header' is stored
     * inside a pointer or DSA pointer.
     */
    #[cfg(not(WORDS_BIGENDIAN))]
    flags: uint8,

    #[cfg(not(WORDS_BIGENDIAN))]
    nwords: int8,
    /* #endif */

    /*
     * We can store a small number of offsets here to avoid wasting space
     * with a sparse bitmap.
     */
    full_offsets: [OffsetNumber; NUM_FULL_OFFSETS],

    /* #ifdef WORDS_BIGENDIAN */
    #[cfg(WORDS_BIGENDIAN)]
    nwords: int8,
    #[cfg(WORDS_BIGENDIAN)]
    flags: uint8,
    /* #endif */
}

#[repr(C)]
struct BlocktableEntry {
    header: BlocktableEntry_header,

    /*
     * We don't expect any padding space here, but to be cautious, code
     * creating new entries should zero out space up to 'words'.
     */
    words: [bitmapword; 0],
}

/* sizeof and offsetof as the C compiler gives them (oracle headers, 64-bit) */
const _: () = {
    assert!(NUM_FULL_OFFSETS == 3);
    assert!(size_of::<BlocktableEntry_header>() == 8);
    #[cfg(not(WORDS_BIGENDIAN))]
    assert!(offset_of!(BlocktableEntry_header, full_offsets) == 2);
    #[cfg(WORDS_BIGENDIAN)]
    assert!(offset_of!(BlocktableEntry_header, full_offsets) == 0);
    assert!(offset_of!(BlocktableEntry, words) == 8);
    assert!(size_of::<BlocktableEntry>() == 8);
    assert!(align_of::<BlocktableEntry>() == 8);
};

/* &page->words[0] */
#[inline(always)]
unsafe fn page_words(page: *mut BlocktableEntry) -> *mut bitmapword {
    (&raw mut (*page).words).cast::<bitmapword>()
}
/* &page->header.full_offsets[0] */
#[inline(always)]
unsafe fn page_full_offsets(page: *mut BlocktableEntry) -> *mut OffsetNumber {
    (&raw mut (*page).header.full_offsets).cast::<OffsetNumber>()
}

/*
 * The type of 'nwords' limits the max number of words in the 'words' array.
 * This computes the max offset we can actually store in the bitmap. In
 * practice, it's almost always the same as MaxOffsetNumber.
 */
/*
 * #define MAX_OFFSET_IN_BITMAP Min(BITS_PER_BITMAPWORD * PG_INT8_MAX - 1, MaxOffsetNumber)
 *
 * An int: MaxOffsetNumber (an OffsetNumber) is promoted.
 */
const MAX_OFFSET_IN_BITMAP: c_int =
    if BITS_PER_BITMAPWORD * PG_INT8_MAX - 1 < MaxOffsetNumber as c_int {
        BITS_PER_BITMAPWORD * PG_INT8_MAX - 1
    } else {
        MaxOffsetNumber as c_int
    };

/*
 * #define MaxBlocktableEntrySize \
 *	offsetof(BlocktableEntry, words) + \
 *		(sizeof(bitmapword) * WORDS_PER_PAGE(MAX_OFFSET_IN_BITMAP))
 */
const MaxBlocktableEntrySize: usize = offset_of!(BlocktableEntry, words)
    + (size_of::<bitmapword>() * WORDS_PER_PAGE(MAX_OFFSET_IN_BITMAP) as usize);

/*
 * #define RT_VARLEN_VALUE_SIZE(page) \
 *	(offsetof(BlocktableEntry, words) + \
 *	sizeof(bitmapword) * (page)->header.nwords)
 *
 * Computed in size_t; the int8 nwords is converted to it.
 */
#[inline(always)]
unsafe fn RT_VARLEN_VALUE_SIZE(page: *mut BlocktableEntry) -> usize {
    offset_of!(BlocktableEntry, words)
        .wrapping_add(size_of::<bitmapword>().wrapping_mul((*page).header.nwords as usize))
}

/*
 * #define RT_PREFIX local_ts
 * #define RT_SCOPE static
 * #define RT_DECLARE
 * #define RT_DEFINE
 * #define RT_VALUE_TYPE BlocktableEntry
 * #define RT_VARLEN_VALUE_SIZE(page) ...
 * #define RT_RUNTIME_EMBEDDABLE_VALUE
 * #include "lib/radixtree.h"
 *
 * The template's Rust form is in pg_sys (include/lib/radixtree.rs).
 */
radixtree_template! {
    RT_PREFIX: local_ts,
    RT_SHMEM: no,
    RT_VALUE_TYPE: BlocktableEntry,
    RT_VARLEN_VALUE_SIZE: RT_VARLEN_VALUE_SIZE,
    RT_RUNTIME_EMBEDDABLE_VALUE: yes,
}

type local_ts_radix_tree = local_ts::RT_RADIX_TREE;
type local_ts_iter = local_ts::RT_ITER;

unsafe fn local_ts_create(ctx: MemoryContext) -> *mut local_ts_radix_tree {
    local_ts::RT_CREATE(ctx)
}
unsafe fn local_ts_free(tree: *mut local_ts_radix_tree) {
    local_ts::RT_FREE(tree)
}
unsafe fn local_ts_find(tree: *mut local_ts_radix_tree, key: uint64) -> *mut BlocktableEntry {
    local_ts::RT_FIND(tree, key)
}
unsafe fn local_ts_set(
    tree: *mut local_ts_radix_tree,
    key: uint64,
    value_p: *mut BlocktableEntry,
) -> bool {
    local_ts::RT_SET(tree, key, value_p)
}
unsafe fn local_ts_begin_iterate(tree: *mut local_ts_radix_tree) -> *mut local_ts_iter {
    local_ts::RT_BEGIN_ITERATE(tree)
}
unsafe fn local_ts_iterate_next(
    iter: *mut local_ts_iter,
    key_p: *mut uint64,
) -> *mut BlocktableEntry {
    local_ts::RT_ITERATE_NEXT(iter, key_p)
}
unsafe fn local_ts_end_iterate(iter: *mut local_ts_iter) {
    local_ts::RT_END_ITERATE(iter)
}
unsafe fn local_ts_memory_usage(tree: *mut local_ts_radix_tree) -> uint64 {
    local_ts::RT_MEMORY_USAGE(tree)
}

/*
 * #define RT_PREFIX shared_ts
 * #define RT_SHMEM
 * #define RT_SCOPE static
 * #define RT_DECLARE
 * #define RT_DEFINE
 * #define RT_VALUE_TYPE BlocktableEntry
 * #define RT_VARLEN_VALUE_SIZE(page) ...
 * #define RT_RUNTIME_EMBEDDABLE_VALUE
 * #include "lib/radixtree.h"
 */
radixtree_template! {
    RT_PREFIX: shared_ts,
    RT_SHMEM: yes,
    RT_VALUE_TYPE: BlocktableEntry,
    RT_VARLEN_VALUE_SIZE: RT_VARLEN_VALUE_SIZE,
    RT_RUNTIME_EMBEDDABLE_VALUE: yes,
}

type shared_ts_radix_tree = shared_ts::RT_RADIX_TREE;
type shared_ts_iter = shared_ts::RT_ITER;
type shared_ts_handle = shared_ts::RT_HANDLE;

unsafe fn shared_ts_create(dsa: *mut dsa_area, tranche_id: c_int) -> *mut shared_ts_radix_tree {
    shared_ts::RT_CREATE(dsa, tranche_id)
}
unsafe fn shared_ts_attach(dsa: *mut dsa_area, dp: dsa_pointer) -> *mut shared_ts_radix_tree {
    shared_ts::RT_ATTACH(dsa, dp)
}
unsafe fn shared_ts_detach(tree: *mut shared_ts_radix_tree) {
    shared_ts::RT_DETACH(tree)
}
unsafe fn shared_ts_get_handle(tree: *mut shared_ts_radix_tree) -> shared_ts_handle {
    shared_ts::RT_GET_HANDLE(tree)
}
unsafe fn shared_ts_lock_exclusive(tree: *mut shared_ts_radix_tree) {
    shared_ts::RT_LOCK_EXCLUSIVE(tree)
}
unsafe fn shared_ts_lock_share(tree: *mut shared_ts_radix_tree) {
    shared_ts::RT_LOCK_SHARE(tree)
}
unsafe fn shared_ts_unlock(tree: *mut shared_ts_radix_tree) {
    shared_ts::RT_UNLOCK(tree)
}
unsafe fn shared_ts_free(tree: *mut shared_ts_radix_tree) {
    shared_ts::RT_FREE(tree)
}
unsafe fn shared_ts_find(tree: *mut shared_ts_radix_tree, key: uint64) -> *mut BlocktableEntry {
    shared_ts::RT_FIND(tree, key)
}
unsafe fn shared_ts_set(
    tree: *mut shared_ts_radix_tree,
    key: uint64,
    value_p: *mut BlocktableEntry,
) -> bool {
    shared_ts::RT_SET(tree, key, value_p)
}
unsafe fn shared_ts_begin_iterate(tree: *mut shared_ts_radix_tree) -> *mut shared_ts_iter {
    shared_ts::RT_BEGIN_ITERATE(tree)
}
unsafe fn shared_ts_iterate_next(
    iter: *mut shared_ts_iter,
    key_p: *mut uint64,
) -> *mut BlocktableEntry {
    shared_ts::RT_ITERATE_NEXT(iter, key_p)
}
unsafe fn shared_ts_end_iterate(iter: *mut shared_ts_iter) {
    shared_ts::RT_END_ITERATE(iter)
}
unsafe fn shared_ts_memory_usage(tree: *mut shared_ts_radix_tree) -> uint64 {
    shared_ts::RT_MEMORY_USAGE(tree)
}

/* Per-backend state for a TidStore */
/* Storage for TIDs. Use either one depending on TidStoreIsShared() */
#[repr(C)]
#[derive(Clone, Copy)]
union TidStore_tree {
    local: *mut local_ts_radix_tree,
    shared: *mut shared_ts_radix_tree,
}

#[repr(C)]
struct TidStore {
    /*
     * MemoryContext for the radix tree when using local memory, NULL for
     * shared memory
     */
    rt_context: MemoryContext,

    /* Storage for TIDs. Use either one depending on TidStoreIsShared() */
    tree: TidStore_tree,

    /* DSA area for TidStore if using shared memory */
    area: *mut dsa_area,
}

/* #define TidStoreIsShared(ts) ((ts)->area != NULL) */
#[inline(always)]
unsafe fn TidStoreIsShared(ts: *mut TidStore) -> bool {
    !(*ts).area.is_null()
}

/* Iterator for TidStore */
/* iterator of radix tree. Use either one depending on TidStoreIsShared() */
#[repr(C)]
#[derive(Clone, Copy)]
union TidStoreIter_tree_iter {
    shared: *mut shared_ts_iter,
    local: *mut local_ts_iter,
}

#[repr(C)]
struct TidStoreIter {
    ts: *mut TidStore,

    /* iterator of radix tree. Use either one depending on TidStoreIsShared() */
    tree_iter: TidStoreIter_tree_iter,

    /* output for the caller */
    output: TidStoreIterResult,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers, 64-bit) */
const _: () = {
    assert!(size_of::<TidStore>() == 24);
    assert!(offset_of!(TidStore, tree) == 8);
    assert!(offset_of!(TidStore, area) == 16);
    assert!(size_of::<TidStoreIter>() == 32);
    assert!(offset_of!(TidStoreIter, tree_iter) == 8);
    assert!(offset_of!(TidStoreIter, output) == 16);
    assert!(MAX_OFFSET_IN_BITMAP == 2048 || BLCKSZ != 8192);
    assert!(MaxBlocktableEntrySize == 272 || BLCKSZ != 8192);
};

/*
 * Create a TidStore. The TidStore will live in the memory context that is
 * CurrentMemoryContext at the time of this call. The TID storage, backed
 * by a radix tree, will live in its child memory context, rt_context.
 *
 * "max_bytes" is not an internally-enforced limit; it is used only as a
 * hint to cap the memory block size of the memory context for TID storage.
 * This reduces space wastage due to over-allocation. If the caller wants to
 * monitor memory usage, it must compare its limit with the value reported
 * by TidStoreMemoryUsage().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreCreateLocal(
    max_bytes: usize,
    insert_only: bool,
) -> *mut pg_sys::TidStore {
    let ts: *mut TidStore;
    let initBlockSize: usize = ALLOCSET_DEFAULT_INITSIZE as usize;
    let minContextSize: usize = ALLOCSET_DEFAULT_MINSIZE as usize;
    let mut maxBlockSize: usize = ALLOCSET_DEFAULT_MAXSIZE as usize;

    ts = palloc0_object::<TidStore>();

    /* choose the maxBlockSize to be no larger than 1/16 of max_bytes */
    while 16usize.wrapping_mul(maxBlockSize) > max_bytes {
        maxBlockSize >>= 1;
    }

    if maxBlockSize < ALLOCSET_DEFAULT_INITSIZE as usize {
        maxBlockSize = ALLOCSET_DEFAULT_INITSIZE as usize;
    }

    /* Create a memory context for the TID storage */
    if insert_only {
        (*ts).rt_context = BumpContextCreate(
            CurrentMemoryContext,
            c"TID storage".as_ptr(),
            minContextSize,
            initBlockSize,
            maxBlockSize,
        );
    } else {
        (*ts).rt_context = AllocSetContextCreate(
            CurrentMemoryContext,
            c"TID storage",
            minContextSize,
            initBlockSize,
            maxBlockSize,
        );
    }

    (*ts).tree.local = local_ts_create((*ts).rt_context);

    ts as *mut pg_sys::TidStore
}

/*
 * Similar to TidStoreCreateLocal() but create a shared TidStore on a
 * DSA area.
 *
 * The returned object is allocated in backend-local memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreCreateShared(
    max_bytes: usize,
    tranche_id: c_int,
) -> *mut pg_sys::TidStore {
    let ts: *mut TidStore;
    let area: *mut dsa_area;
    let mut dsa_init_size: usize = DSA_DEFAULT_INIT_SEGMENT_SIZE;
    let mut dsa_max_size: usize = DSA_MAX_SEGMENT_SIZE;

    ts = palloc0_object::<TidStore>();

    /*
     * Choose the initial and maximum DSA segment sizes to be no longer than
     * 1/8 of max_bytes.
     */
    while 8usize.wrapping_mul(dsa_max_size) > max_bytes {
        dsa_max_size >>= 1;
    }

    if dsa_max_size < DSA_MIN_SEGMENT_SIZE {
        dsa_max_size = DSA_MIN_SEGMENT_SIZE;
    }

    if dsa_init_size > dsa_max_size {
        dsa_init_size = dsa_max_size;
    }

    area = dsa_create_ext(tranche_id, dsa_init_size, dsa_max_size);
    (*ts).tree.shared = shared_ts_create(area, tranche_id);
    (*ts).area = area;

    ts as *mut pg_sys::TidStore
}

/*
 * Attach to the shared TidStore. 'area_handle' is the DSA handle where
 * the TidStore is created. 'handle' is the dsa_pointer returned by
 * TidStoreGetHandle(). The returned object is allocated in backend-local
 * memory using the CurrentMemoryContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreAttach(
    area_handle: dsa_handle,
    handle: dsa_pointer,
) -> *mut pg_sys::TidStore {
    let ts: *mut TidStore;
    let area: *mut dsa_area;

    Assert!(area_handle != DSA_HANDLE_INVALID);
    Assert!(DsaPointerIsValid(handle));

    /* create per-backend state */
    ts = palloc0_object::<TidStore>();

    area = dsa_attach(area_handle);

    /* Find the shared radix tree */
    (*ts).tree.shared = shared_ts_attach(area, handle);
    (*ts).area = area;

    ts as *mut pg_sys::TidStore
}

/*
 * Detach from a TidStore. This also detaches from radix tree and frees
 * the backend-local resources.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreDetach(ts: *mut pg_sys::TidStore) {
    let ts: *mut TidStore = ts as *mut TidStore;

    Assert!(TidStoreIsShared(ts));

    shared_ts_detach((*ts).tree.shared);
    dsa_detach((*ts).area);

    pfree(ts as *mut c_void);
}

/*
 * Lock support functions.
 *
 * We can use the radix tree's lock for shared TidStore as the data we
 * need to protect is only the shared radix tree.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreLockExclusive(ts: *mut pg_sys::TidStore) {
    let ts: *mut TidStore = ts as *mut TidStore;

    if TidStoreIsShared(ts) {
        shared_ts_lock_exclusive((*ts).tree.shared);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreLockShare(ts: *mut pg_sys::TidStore) {
    let ts: *mut TidStore = ts as *mut TidStore;

    if TidStoreIsShared(ts) {
        shared_ts_lock_share((*ts).tree.shared);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreUnlock(ts: *mut pg_sys::TidStore) {
    let ts: *mut TidStore = ts as *mut TidStore;

    if TidStoreIsShared(ts) {
        shared_ts_unlock((*ts).tree.shared);
    }
}

/*
 * Destroy a TidStore, returning all memory.
 *
 * Note that the caller must be certain that no other backend will attempt to
 * access the TidStore before calling this function. Other backend must
 * explicitly call TidStoreDetach() to free up backend-local memory associated
 * with the TidStore. The backend that calls TidStoreDestroy() must not call
 * TidStoreDetach().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreDestroy(ts: *mut pg_sys::TidStore) {
    let ts: *mut TidStore = ts as *mut TidStore;

    /* Destroy underlying radix tree */
    if TidStoreIsShared(ts) {
        shared_ts_free((*ts).tree.shared);
        dsa_detach((*ts).area);
    } else {
        local_ts_free((*ts).tree.local);
        MemoryContextDelete((*ts).rt_context);
    }

    pfree(ts as *mut c_void);
}

/*
 * Create or replace an entry for the given block and array of offsets.
 *
 * NB: This function is designed and optimized for vacuum's heap scanning
 * phase, so has some limitations:
 *
 * - The offset numbers "offsets" must be sorted in ascending order.
 * - If the block number already exists, the entry will be replaced --
 *	 there is no way to add or remove offsets from an entry.
 */
/*
 * The local "data":
 *
 *	union
 *	{
 *		char		data[MaxBlocktableEntrySize];
 *		BlocktableEntry force_align_entry;
 *	}			data;
 */
#[repr(C)]
union TidStoreSetBlockOffsets_data {
    data: [c_char; MaxBlocktableEntrySize],
    force_align_entry: core::mem::ManuallyDrop<BlocktableEntry>,
}

/* sizeof and alignof as the C compiler gives them (oracle headers, BLCKSZ 8192) */
const _: () = {
    assert!(BLCKSZ != 8192 || size_of::<TidStoreSetBlockOffsets_data>() == 272);
    assert!(align_of::<TidStoreSetBlockOffsets_data>() == 8);
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreSetBlockOffsets(
    ts: *mut pg_sys::TidStore,
    blkno: BlockNumber,
    offsets: *mut OffsetNumber,
    num_offsets: c_int,
) {
    pg_func!(TidStoreSetBlockOffsets);
    let ts: *mut TidStore = ts as *mut TidStore;
    let mut data = MaybeUninit::<TidStoreSetBlockOffsets_data>::uninit();
    let page: *mut BlocktableEntry = data.as_mut_ptr() as *mut BlocktableEntry;
    let mut word: bitmapword;
    let mut wordnum: c_int;
    let mut next_word_threshold: c_int;
    let mut idx: c_int = 0;

    Assert!(num_offsets > 0);

    /* Check if the given offset numbers are ordered */
    if ASSERT_CHECKING {
        let mut i: c_int = 1;
        while i < num_offsets {
            Assert!(*offsets.offset(i as isize) > *offsets.offset((i - 1) as isize));
            i += 1;
        }
    }

    memset(page as *mut c_void, 0, offset_of!(BlocktableEntry, words));

    /* num_offsets is converted to the size_t of NUM_FULL_OFFSETS */
    if num_offsets as usize <= NUM_FULL_OFFSETS {
        let mut i: c_int = 0;
        while i < num_offsets {
            let off: OffsetNumber = *offsets.offset(i as isize);

            /* safety check to ensure we don't overrun bit array bounds */
            if off == InvalidOffsetNumber || off as c_int > MAX_OFFSET_IN_BITMAP {
                elog!(ERROR, "tuple offset out of range: %u", off as c_uint);
            }

            *page_full_offsets(page).offset(i as isize) = off;
            i += 1;
        }

        (*page).header.nwords = 0;
    } else {
        wordnum = 0;
        next_word_threshold = BITS_PER_BITMAPWORD;
        while wordnum <= WORDNUM(*offsets.offset((num_offsets - 1) as isize) as c_int) {
            word = 0;

            while idx < num_offsets {
                let off: OffsetNumber = *offsets.offset(idx as isize);

                /* safety check to ensure we don't overrun bit array bounds */
                if off == InvalidOffsetNumber || off as c_int > MAX_OFFSET_IN_BITMAP {
                    elog!(ERROR, "tuple offset out of range: %u", off as c_uint);
                }

                if off as c_int >= next_word_threshold {
                    break;
                }

                word |= (1 as bitmapword) << BITNUM(off as c_int);
                idx += 1;
            }

            /* write out offset bitmap for this wordnum */
            *page_words(page).offset(wordnum as isize) = word;

            wordnum += 1;
            next_word_threshold += BITS_PER_BITMAPWORD;
        }

        (*page).header.nwords = wordnum as int8;
        Assert!(
            (*page).header.nwords as c_int
                == WORDS_PER_PAGE(*offsets.offset((num_offsets - 1) as isize) as c_int)
        );
    }

    if TidStoreIsShared(ts) {
        shared_ts_set((*ts).tree.shared, blkno as uint64, page);
    } else {
        local_ts_set((*ts).tree.local, blkno as uint64, page);
    }
}

/* Return true if the given TID is present in the TidStore */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreIsMember(
    ts: *mut pg_sys::TidStore,
    tid: *const ItemPointerData,
) -> bool {
    let ts: *mut TidStore = ts as *mut TidStore;
    let wordnum: c_int;
    let bitnum: c_int;
    let page: *mut BlocktableEntry;
    let blk: BlockNumber = ItemPointerGetBlockNumber(tid);
    let off: OffsetNumber = ItemPointerGetOffsetNumber(tid);

    if TidStoreIsShared(ts) {
        page = shared_ts_find((*ts).tree.shared, blk as uint64);
    } else {
        page = local_ts_find((*ts).tree.local, blk as uint64);
    }

    /* no entry for the blk */
    if page.is_null() {
        return false;
    }

    if (*page).header.nwords == 0 {
        /* we have offsets in the header */
        let mut i: usize = 0;
        while i < NUM_FULL_OFFSETS {
            if *page_full_offsets(page).add(i) == off {
                return true;
            }
            i += 1;
        }
        false
    } else {
        wordnum = WORDNUM(off as c_int);
        bitnum = BITNUM(off as c_int);

        /* no bitmap for the off */
        if wordnum >= (*page).header.nwords as c_int {
            return false;
        }

        (*page_words(page).offset(wordnum as isize) & ((1 as bitmapword) << bitnum)) != 0
    }
}

/*
 * Prepare to iterate through a TidStore.
 *
 * The TidStoreIter struct is created in the caller's memory context, and it
 * will be freed in TidStoreEndIterate.
 *
 * The caller is responsible for locking TidStore until the iteration is
 * finished.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreBeginIterate(
    ts: *mut pg_sys::TidStore,
) -> *mut pg_sys::TidStoreIter {
    let ts: *mut TidStore = ts as *mut TidStore;
    let iter: *mut TidStoreIter;

    iter = palloc0_object::<TidStoreIter>();
    (*iter).ts = ts;

    if TidStoreIsShared(ts) {
        (*iter).tree_iter.shared = shared_ts_begin_iterate((*ts).tree.shared);
    } else {
        (*iter).tree_iter.local = local_ts_begin_iterate((*ts).tree.local);
    }

    iter as *mut pg_sys::TidStoreIter
}

/*
 * Return a result that contains the next block number and that can be used to
 * obtain the set of offsets by calling TidStoreGetBlockOffsets().  The result
 * is copyable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreIterateNext(
    iter: *mut pg_sys::TidStoreIter,
) -> *mut TidStoreIterResult {
    let iter: *mut TidStoreIter = iter as *mut TidStoreIter;
    let mut key: uint64 = 0; /* uninitialized in the C */
    let page: *mut BlocktableEntry;

    if TidStoreIsShared((*iter).ts) {
        page = shared_ts_iterate_next((*iter).tree_iter.shared, &raw mut key);
    } else {
        page = local_ts_iterate_next((*iter).tree_iter.local, &raw mut key);
    }

    if page.is_null() {
        return null_mut();
    }

    (*iter).output.blkno = key as BlockNumber;
    (*iter).output.internal_page = page as *mut c_void;

    &raw mut (*iter).output
}

/*
 * Finish the iteration on TidStore.
 *
 * The caller is responsible for releasing any locks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreEndIterate(iter: *mut pg_sys::TidStoreIter) {
    let iter: *mut TidStoreIter = iter as *mut TidStoreIter;

    if TidStoreIsShared((*iter).ts) {
        shared_ts_end_iterate((*iter).tree_iter.shared);
    } else {
        local_ts_end_iterate((*iter).tree_iter.local);
    }

    pfree(iter as *mut c_void);
}

/*
 * Return the memory usage of TidStore.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreMemoryUsage(ts: *mut pg_sys::TidStore) -> usize {
    let ts: *mut TidStore = ts as *mut TidStore;

    if TidStoreIsShared(ts) {
        shared_ts_memory_usage((*ts).tree.shared) as usize
    } else {
        local_ts_memory_usage((*ts).tree.local) as usize
    }
}

/*
 * Return the DSA area where the TidStore lives.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreGetDSA(ts: *mut pg_sys::TidStore) -> *mut dsa_area {
    let ts: *mut TidStore = ts as *mut TidStore;

    Assert!(TidStoreIsShared(ts));

    (*ts).area
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreGetHandle(ts: *mut pg_sys::TidStore) -> dsa_pointer {
    let ts: *mut TidStore = ts as *mut TidStore;

    Assert!(TidStoreIsShared(ts));

    shared_ts_get_handle((*ts).tree.shared) as dsa_pointer
}

/*
 * Given a TidStoreIterResult returned by TidStoreIterateNext(), extract the
 * offset numbers.  Returns the number of offsets filled in, if <=
 * max_offsets.  Otherwise, fills in as much as it can in the given space, and
 * returns the size of the buffer that would be needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TidStoreGetBlockOffsets(
    result: *mut TidStoreIterResult,
    offsets: *mut OffsetNumber,
    max_offsets: c_int,
) -> c_int {
    let page: *mut BlocktableEntry = (*result).internal_page as *mut BlocktableEntry;
    let mut num_offsets: c_int = 0;
    let mut wordnum: c_int;

    if (*page).header.nwords == 0 {
        /* we have offsets in the header */
        let mut i: usize = 0;
        while i < NUM_FULL_OFFSETS {
            if *page_full_offsets(page).add(i) != InvalidOffsetNumber {
                if num_offsets < max_offsets {
                    *offsets.offset(num_offsets as isize) = *page_full_offsets(page).add(i);
                }
                num_offsets += 1;
            }
            i += 1;
        }
    } else {
        wordnum = 0;
        while wordnum < (*page).header.nwords as c_int {
            let mut w: bitmapword = *page_words(page).offset(wordnum as isize);
            let mut off: c_int = wordnum * BITS_PER_BITMAPWORD;

            while w != 0 {
                if (w & 1) != 0 {
                    if num_offsets < max_offsets {
                        *offsets.offset(num_offsets as isize) = off as OffsetNumber;
                    }
                    num_offsets += 1;
                }
                off += 1;
                w >>= 1;
            }
            wordnum += 1;
        }
    }

    num_offsets
}
