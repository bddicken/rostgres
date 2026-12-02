/*-------------------------------------------------------------------------
 *
 * tidbitmap.rs
 *	  PostgreSQL tuple-id (TID) bitmap package
 *
 * This module provides bitmap data structures that are spiritually
 * similar to Bitmapsets, but are specially adapted to store sets of
 * tuple identifiers (TIDs), or ItemPointers.  In particular, the division
 * of an ItemPointer into BlockNumber and OffsetNumber is catered for.
 * Also, since we wish to be able to store very large tuple sets in
 * memory with this data structure, we support "lossy" storage, in which
 * we no longer remember individual tuple offsets on a page but only the
 * fact that a particular page needs to be visited.
 *
 * The "lossy" storage uses one bit per disk page, so at the standard 8K
 * BLCKSZ, we can represent all pages in 64Gb of disk space in about 1Mb
 * of memory.  People pushing around tables of that size should have a
 * couple of Mb to spare, so we don't worry about providing a second level
 * of lossiness.  In theory we could fall back to page ranges at some
 * point, but for now that seems useless complexity.
 *
 * We also support the notion of candidate matches, or rechecking.  This
 * means we know that a search need visit only some tuples on a page,
 * but we are not certain that all of those tuples are real matches.
 * So the eventual heap scan must recheck the quals for these tuples only,
 * rather than rechecking the quals for all tuples on the page as in the
 * lossy-bitmap case.  Rechecking can be specified when TIDs are inserted
 * into a bitmap, and it can also happen internally when we AND a lossy
 * and a non-lossy page.
 *
 *
 * Copyright (c) 2003-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/nodes/tidbitmap.rs
 *
 * Ported from tidbitmap.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uint, c_void};
use core::mem::size_of;

use pg_sys::libc::{INT_MAX, memcpy};
use pg_sys::*;

pg_check_decl!(tbm_create(_, _));
pg_check_decl!(tbm_free(_));
pg_check_decl!(tbm_free_shared_area(_, _));
pg_check_decl!(tbm_add_tuples(_, _, _, _));
pg_check_decl!(tbm_add_page(_, _));
pg_check_decl!(tbm_union(_, _));
pg_check_decl!(tbm_intersect(_, _));
pg_check_decl!(tbm_is_empty(_));
pg_check_decl!(tbm_begin_private_iterate(_));
pg_check_decl!(tbm_prepare_shared_iterate(_));
pg_check_decl!(tbm_extract_page_tuple(_, _, _));
pg_check_decl!(tbm_private_iterate(_, _));
pg_check_decl!(tbm_shared_iterate(_, _));
pg_check_decl!(tbm_end_private_iterate(_));
pg_check_decl!(tbm_end_shared_iterate(_));
pg_check_decl!(tbm_attach_shared_iterate(_, _));
pg_check_decl!(tbm_calculate_entries(_));
pg_check_decl!(tbm_begin_iterate(_, _, _));
pg_check_decl!(tbm_end_iterate(_));
pg_check_decl!(tbm_iterate(_, _));

/*
 * When we have to switch over to lossy storage, we use a data structure
 * with one bit per page, where all pages having the same number DIV
 * PAGES_PER_CHUNK are aggregated into one chunk.  When a chunk is present
 * and has the bit set for a given page, there must not be a per-page entry
 * for that page in the page table.
 *
 * We actually store both exact pages and lossy chunks in the same hash
 * table, using identical data structures.  (This is because the memory
 * management for hashtables doesn't easily/efficiently allow space to be
 * transferred easily from one hashtable to another.)  Therefore it's best
 * if PAGES_PER_CHUNK is the same as TBM_MAX_TUPLES_PER_PAGE, or at least not
 * too different.  But we also want PAGES_PER_CHUNK to be a power of 2 to
 * avoid expensive integer remainder operations.  So, define it like this:
 */
/* #define PAGES_PER_CHUNK  (BLCKSZ / 32): an int */
const PAGES_PER_CHUNK: c_int = BLCKSZ / 32;

/* We use BITS_PER_BITMAPWORD and typedef bitmapword from nodes/bitmapset.h */

/*
 * #define WORDNUM(x)	((x) / BITS_PER_BITMAPWORD)
 * #define BITNUM(x)	((x) % BITS_PER_BITMAPWORD)
 *
 * Every use applies them to an int.
 */
#[inline(always)]
fn WORDNUM(x: c_int) -> c_int {
    x / BITS_PER_BITMAPWORD
}

#[inline(always)]
fn BITNUM(x: c_int) -> c_int {
    x % BITS_PER_BITMAPWORD
}

/* number of active words for an exact page: */
/* #define WORDS_PER_PAGE	((TBM_MAX_TUPLES_PER_PAGE - 1) / BITS_PER_BITMAPWORD + 1) */
const WORDS_PER_PAGE: c_int = (TBM_MAX_TUPLES_PER_PAGE - 1) / BITS_PER_BITMAPWORD + 1;
/* number of active words for a lossy chunk: */
/* #define WORDS_PER_CHUNK  ((PAGES_PER_CHUNK - 1) / BITS_PER_BITMAPWORD + 1) */
const WORDS_PER_CHUNK: c_int = (PAGES_PER_CHUNK - 1) / BITS_PER_BITMAPWORD + 1;

/* Max(WORDS_PER_PAGE, WORDS_PER_CHUNK) */
const PAGETABLE_NWORDS: usize = if WORDS_PER_PAGE > WORDS_PER_CHUNK {
    WORDS_PER_PAGE as usize
} else {
    WORDS_PER_CHUNK as usize
};

/*
 * The hashtable entries are represented by this data structure.  For
 * an exact page, blockno is the page number and bit k of the bitmap
 * represents tuple offset k+1.  For a lossy chunk, blockno is the first
 * page in the chunk (this must be a multiple of PAGES_PER_CHUNK) and
 * bit k represents page blockno+k.  Note that it is not possible to
 * have exact storage for the first page of a chunk if we are using
 * lossy storage for any page in the chunk's range, since the same
 * hashtable entry has to serve both purposes.
 *
 * recheck is used only on exact pages --- it indicates that although
 * only the stated tuples need be checked, the full index qual condition
 * must be checked for each (ie, these are candidate matches).
 */
#[repr(C)]
struct PagetableEntry {
    blockno: BlockNumber, /* page number (hashtable key) */
    status: c_char,       /* hash entry status */
    ischunk: bool,        /* T = lossy storage, F = exact */
    recheck: bool,        /* should the tuples be rechecked? */
    words: [bitmapword; PAGETABLE_NWORDS],
}

/// `page->words[i]`, as an lvalue.
#[inline(always)]
unsafe fn words(page: *const PagetableEntry, i: c_int) -> *mut bitmapword {
    ((&raw const (*page).words) as *mut bitmapword).offset(i as isize)
}

/*
 * Holds array of pagetable entries.
 */
#[repr(C)]
struct PTEntryArray {
    refcount: pg_atomic_uint32,   /* no. of iterator attached */
    ptentry: [PagetableEntry; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/*
 * We want to avoid the overhead of creating the hashtable, which is
 * comparatively large, when not necessary. Particularly when we are using a
 * bitmap scan on the inside of a nestloop join: a bitmap may well live only
 * long enough to accumulate one entry in such cases.  We therefore avoid
 * creating an actual hashtable until we need two pagetable entries.  When
 * just one pagetable entry is needed, we store it in a fixed field of
 * TIDBitMap.  (NOTE: we don't get rid of the hashtable if the bitmap later
 * shrinks down to zero or one page again.  So, status can be TBM_HASH even
 * when nentries is zero or one.)
 */
type TBMStatus = c_int;
const TBM_EMPTY: TBMStatus = 0; /* no hashtable, nentries == 0 */
const TBM_ONE_PAGE: TBMStatus = 1; /* entry1 contains the single entry */
const TBM_HASH: TBMStatus = 2; /* pagetable is valid, entry1 is not */

/*
 * Current iterating state of the TBM.
 */
type TBMIteratingState = c_int;
const TBM_NOT_ITERATING: TBMIteratingState = 0; /* not yet converted to page and chunk array */
const TBM_ITERATING_PRIVATE: TBMIteratingState = 1; /* converted to local page and chunk array */
const TBM_ITERATING_SHARED: TBMIteratingState = 2; /* converted to shared page and chunk array */

/*
 * Here is the representation for a whole TIDBitMap:
 */
#[repr(C)]
struct TIDBitmap {
    type_: NodeTag,                 /* to make it a valid Node */
    mcxt: MemoryContext,            /* memory context containing me */
    status: TBMStatus,              /* see codes above */
    pagetable: *mut pagetable_hash, /* hash table of PagetableEntry's */
    nentries: c_int,                /* number of entries in pagetable */
    maxentries: c_int,              /* limit on same to meet maxbytes */
    npages: c_int,                  /* number of exact entries in pagetable */
    nchunks: c_int,                 /* number of lossy entries in pagetable */
    iterating: TBMIteratingState,   /* tbm_begin_iterate called? */
    lossify_start: uint32,          /* offset to start lossifying hashtable at */
    entry1: PagetableEntry,         /* used when status == TBM_ONE_PAGE */
    /* these are valid when iterating is true: */
    spages: *mut *mut PagetableEntry, /* sorted exact-page list, or NULL */
    schunks: *mut *mut PagetableEntry, /* sorted lossy-chunk list, or NULL */
    dsapagetable: dsa_pointer,        /* dsa_pointer to the element array */
    dsapagetableold: dsa_pointer,     /* dsa_pointer to the old element array */
    ptpages: dsa_pointer,             /* dsa_pointer to the page array */
    ptchunks: dsa_pointer,            /* dsa_pointer to the chunk array */
    dsa: *mut dsa_area,               /* reference to per-query dsa area */
}

/*
 * When iterating over a backend-local bitmap in sorted order, a
 * TBMPrivateIterator is used to track our progress.  There can be several
 * iterators scanning the same bitmap concurrently.  Note that the bitmap
 * becomes read-only as soon as any iterator is created.
 */
#[repr(C)]
struct TBMPrivateIterator {
    tbm: *mut TIDBitmap, /* TIDBitmap we're iterating over */
    spageptr: c_int,     /* next spages index */
    schunkptr: c_int,    /* next schunks index */
    schunkbit: c_int,    /* next bit to check in current schunk */
}

/*
 * Holds the shared members of the iterator so that multiple processes
 * can jointly iterate.
 */
#[repr(C)]
struct TBMSharedIteratorState {
    nentries: c_int,        /* number of entries in pagetable */
    maxentries: c_int,      /* limit on same to meet maxbytes */
    npages: c_int,          /* number of exact entries in pagetable */
    nchunks: c_int,         /* number of lossy entries in pagetable */
    pagetable: dsa_pointer, /* dsa pointers to head of pagetable data */
    spages: dsa_pointer,    /* dsa pointer to page array */
    schunks: dsa_pointer,   /* dsa pointer to chunk array */
    lock: LWLock,           /* lock to protect below members */
    spageptr: c_int,        /* next spages index */
    schunkptr: c_int,       /* next schunks index */
    schunkbit: c_int,       /* next bit to check in current schunk */
}

/*
 * pagetable iteration array.
 */
#[repr(C)]
struct PTIterationArray {
    refcount: pg_atomic_uint32, /* no. of iterator attached */
    index: [c_int; 0],          /* index array */
}

/*
 * same as TBMPrivateIterator, but it is used for joint iteration, therefore
 * this also holds a reference to the shared state.
 */
#[repr(C)]
struct TBMSharedIterator {
    state: *mut TBMSharedIteratorState, /* shared state */
    ptbase: *mut PTEntryArray,          /* pagetable element array */
    ptpages: *mut PTIterationArray,     /* sorted exact page index list */
    ptchunks: *mut PTIterationArray,    /* sorted lossy page index list */
}

/* define hashtable mapping block numbers to PagetableEntry's */
/*
 * #define SH_USE_NONDEFAULT_ALLOCATOR
 * #define SH_PREFIX pagetable
 * #define SH_ELEMENT_TYPE PagetableEntry
 * #define SH_KEY_TYPE BlockNumber
 * #define SH_KEY blockno
 * #define SH_HASH_KEY(tb, key) murmurhash32(key)
 * #define SH_EQUAL(tb, a, b) a == b
 * #define SH_SCOPE static inline
 * #define SH_DEFINE
 * #define SH_DECLARE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).
 */
/*
 * SH_PREFIX.  A struct with braces, not a unit struct: a unit struct's name
 * is also a value, which would stop pagetable_allocate and pagetable_free
 * from naming their parameter "pagetable" as the C does.
 */
#[allow(non_camel_case_types)]
struct pagetable {}

impl SimpleHash for pagetable {
    type SH_ELEMENT_TYPE = PagetableEntry;
    type SH_KEY_TYPE = BlockNumber;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"pagetable_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"pagetable_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut PagetableEntry) -> *mut BlockNumber {
        &raw mut (*a).blockno
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut PagetableEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut pagetable_hash, key: BlockNumber) -> uint32 {
        murmurhash32(key)
    }

    unsafe fn SH_EQUAL(_tb: *mut pagetable_hash, a: BlockNumber, b: BlockNumber) -> bool {
        a == b
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(_tb: *mut pagetable_hash, _a: *mut PagetableEntry) -> *mut uint32 {
        pg_unreachable()
    }

    /* SH_USE_NONDEFAULT_ALLOCATOR: pagetable_allocate, below */
    unsafe fn SH_ALLOCATE(type_: *mut pagetable_hash, size: Size) -> *mut c_void {
        pagetable_allocate(type_, size)
    }

    /* SH_USE_NONDEFAULT_ALLOCATOR: pagetable_free, below */
    unsafe fn SH_FREE(type_: *mut pagetable_hash, pointer: *mut c_void) {
        pagetable_free(type_, pointer)
    }
}

#[allow(non_camel_case_types)]
type pagetable_hash = SH_TYPE<pagetable>;
#[allow(non_camel_case_types)]
type pagetable_iterator = SH_ITERATOR;

unsafe fn pagetable_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut pagetable_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn pagetable_destroy(tb: *mut pagetable_hash) {
    SH_DESTROY(tb)
}

unsafe fn pagetable_insert(
    tb: *mut pagetable_hash,
    key: BlockNumber,
    found: *mut bool,
) -> *mut PagetableEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn pagetable_lookup(tb: *mut pagetable_hash, key: BlockNumber) -> *mut PagetableEntry {
    SH_LOOKUP(tb, key)
}

unsafe fn pagetable_delete(tb: *mut pagetable_hash, key: BlockNumber) -> bool {
    SH_DELETE(tb, key)
}

unsafe fn pagetable_start_iterate(tb: *mut pagetable_hash, iter: *mut pagetable_iterator) {
    SH_START_ITERATE(tb, iter)
}

unsafe fn pagetable_start_iterate_at(
    tb: *mut pagetable_hash,
    iter: *mut pagetable_iterator,
    at: uint32,
) {
    SH_START_ITERATE_AT(tb, iter, at)
}

unsafe fn pagetable_iterate(
    tb: *mut pagetable_hash,
    iter: *mut pagetable_iterator,
) -> *mut PagetableEntry {
    SH_ITERATE(tb, iter)
}

/*
 * tbm_create - create an initially-empty bitmap
 *
 * The bitmap will live in the memory context that is CurrentMemoryContext
 * at the time of this call.  It will be limited to (approximately) maxbytes
 * total memory consumption.  If the DSA passed to this function is not NULL
 * then the memory for storing elements of the underlying page table will
 * be allocated from the DSA.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_create(maxbytes: Size, dsa: *mut dsa_area) -> *mut pg_sys::TIDBitmap {
    let tbm: *mut TIDBitmap;

    /* Create the TIDBitmap struct and zero all its fields */
    tbm = makeNode::<TIDBitmap>(T_TIDBitmap);

    (*tbm).mcxt = CurrentMemoryContext;
    (*tbm).status = TBM_EMPTY;

    (*tbm).maxentries = tbm_calculate_entries(maxbytes);
    (*tbm).lossify_start = 0;
    (*tbm).dsa = dsa;
    (*tbm).dsapagetable = InvalidDsaPointer;
    (*tbm).dsapagetableold = InvalidDsaPointer;
    (*tbm).ptpages = InvalidDsaPointer;
    (*tbm).ptchunks = InvalidDsaPointer;

    tbm as *mut pg_sys::TIDBitmap
}

/*
 * Actually create the hashtable.  Since this is a moderately expensive
 * proposition, we don't do it until we have to.
 */
unsafe fn tbm_create_pagetable(tbm: *mut TIDBitmap) {
    Assert!((*tbm).status != TBM_HASH);
    Assert!((*tbm).pagetable.is_null());

    (*tbm).pagetable = pagetable_create((*tbm).mcxt, 128, tbm as *mut c_void);

    /* If entry1 is valid, push it into the hashtable */
    if (*tbm).status == TBM_ONE_PAGE {
        let page: *mut PagetableEntry;
        let mut found: bool = false;
        let oldstatus: c_char;

        page = pagetable_insert((*tbm).pagetable, (*tbm).entry1.blockno, &raw mut found);
        Assert!(!found);
        oldstatus = (*page).status;
        memcpy(
            page as *mut c_void,
            (&raw const (*tbm).entry1) as *const c_void,
            size_of::<PagetableEntry>(),
        );
        (*page).status = oldstatus;
    }

    (*tbm).status = TBM_HASH;
}

/*
 * tbm_free - free a TIDBitmap
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_free(tbm: *mut pg_sys::TIDBitmap) {
    let tbm = tbm as *mut TIDBitmap;

    if !(*tbm).pagetable.is_null() {
        pagetable_destroy((*tbm).pagetable);
    }
    if !(*tbm).spages.is_null() {
        pfree((*tbm).spages as *mut c_void);
    }
    if !(*tbm).schunks.is_null() {
        pfree((*tbm).schunks as *mut c_void);
    }
    pfree(tbm as *mut c_void);
}

/*
 * tbm_free_shared_area - free shared state
 *
 * Free shared iterator state, Also free shared pagetable and iterator arrays
 * memory if they are not referred by any of the shared iterator i.e recount
 * is becomes 0.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_free_shared_area(dsa: *mut dsa_area, dp: dsa_pointer) {
    let istate: *mut TBMSharedIteratorState =
        dsa_get_address(dsa, dp) as *mut TBMSharedIteratorState;
    let ptbase: *mut PTEntryArray;
    let ptpages: *mut PTIterationArray;
    let ptchunks: *mut PTIterationArray;

    if DsaPointerIsValid((*istate).pagetable) {
        ptbase = dsa_get_address(dsa, (*istate).pagetable) as *mut PTEntryArray;
        if pg_atomic_sub_fetch_u32(&raw mut (*ptbase).refcount, 1) == 0 {
            dsa_free(dsa, (*istate).pagetable);
        }
    }
    if DsaPointerIsValid((*istate).spages) {
        ptpages = dsa_get_address(dsa, (*istate).spages) as *mut PTIterationArray;
        if pg_atomic_sub_fetch_u32(&raw mut (*ptpages).refcount, 1) == 0 {
            dsa_free(dsa, (*istate).spages);
        }
    }
    if DsaPointerIsValid((*istate).schunks) {
        ptchunks = dsa_get_address(dsa, (*istate).schunks) as *mut PTIterationArray;
        if pg_atomic_sub_fetch_u32(&raw mut (*ptchunks).refcount, 1) == 0 {
            dsa_free(dsa, (*istate).schunks);
        }
    }

    dsa_free(dsa, dp);
}

/*
 * tbm_add_tuples - add some tuple IDs to a TIDBitmap
 *
 * If recheck is true, then the recheck flag will be set in the
 * TBMIterateResult when any of these tuples are reported out.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_add_tuples(
    tbm: *mut pg_sys::TIDBitmap,
    tids: *const ItemPointerData,
    ntids: c_int,
    recheck: bool,
) {
    pg_func!(tbm_add_tuples);
    let tbm = tbm as *mut TIDBitmap;
    let mut currblk: BlockNumber = InvalidBlockNumber;
    let mut page: *mut PagetableEntry = core::ptr::null_mut(); /* only valid when currblk is valid */

    Assert!((*tbm).iterating == TBM_NOT_ITERATING);
    let mut i: c_int = 0;
    while i < ntids {
        let blk: BlockNumber = ItemPointerGetBlockNumber(tids.offset(i as isize));
        let off: OffsetNumber = ItemPointerGetOffsetNumber(tids.offset(i as isize));
        let wordnum: c_int;
        let bitnum: c_int;

        /* safety check to ensure we don't overrun bit array bounds */
        if (off as c_int) < 1 || (off as c_int) > TBM_MAX_TUPLES_PER_PAGE {
            elog!(ERROR, "tuple offset out of range: %u", off as c_uint);
        }

        /*
         * Look up target page unless we already did.  This saves cycles when
         * the input includes consecutive tuples on the same page, which is
         * common enough to justify an extra test here.
         */
        if blk != currblk {
            if tbm_page_is_lossy(tbm, blk) {
                page = core::ptr::null_mut(); /* remember page is lossy */
            } else {
                page = tbm_get_pageentry(tbm, blk);
            }
            currblk = blk;
        }

        if page.is_null() {
            i += 1;
            continue; /* whole page is already marked */
        }

        if (*page).ischunk {
            /* The page is a lossy chunk header, set bit for itself */
            bitnum = 0;
            wordnum = bitnum;
        } else {
            /* Page is exact, so set bit for individual tuple */
            wordnum = WORDNUM(off as c_int - 1);
            bitnum = BITNUM(off as c_int - 1);
        }
        *words(page, wordnum) |= (1 as bitmapword) << bitnum;
        (*page).recheck |= recheck;

        if (*tbm).nentries > (*tbm).maxentries {
            tbm_lossify(tbm);
            /* Page could have been converted to lossy, so force new lookup */
            currblk = InvalidBlockNumber;
        }
        i += 1;
    }
}

/*
 * tbm_add_page - add a whole page to a TIDBitmap
 *
 * This causes the whole page to be reported (with the recheck flag)
 * when the TIDBitmap is scanned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_add_page(tbm: *mut pg_sys::TIDBitmap, pageno: BlockNumber) {
    let tbm = tbm as *mut TIDBitmap;

    /* Enter the page in the bitmap, or mark it lossy if already present */
    tbm_mark_page_lossy(tbm, pageno);
    /* If we went over the memory limit, lossify some more pages */
    if (*tbm).nentries > (*tbm).maxentries {
        tbm_lossify(tbm);
    }
}

/*
 * tbm_union - set union
 *
 * a is modified in-place, b is not changed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_union(a: *mut pg_sys::TIDBitmap, b: *const pg_sys::TIDBitmap) {
    let a = a as *mut TIDBitmap;
    let b = b as *const TIDBitmap;

    Assert!((*a).iterating == 0);
    /* Nothing to do if b is empty */
    if (*b).nentries == 0 {
        return;
    }
    /* Scan through chunks and pages in b, merge into a */
    if (*b).status == TBM_ONE_PAGE {
        tbm_union_page(a, &raw const (*b).entry1);
    } else {
        let mut i: pagetable_iterator = pagetable_iterator {
            cur: 0,
            end: 0,
            done: false,
        }; /* uninitialized in the C */
        let mut bpage: *mut PagetableEntry;

        Assert!((*b).status == TBM_HASH);
        pagetable_start_iterate((*b).pagetable, &raw mut i);
        loop {
            bpage = pagetable_iterate((*b).pagetable, &raw mut i);
            if bpage.is_null() {
                break;
            }
            tbm_union_page(a, bpage);
        }
    }
}

/* Process one page of b during a union op */
unsafe fn tbm_union_page(a: *mut TIDBitmap, bpage: *const PagetableEntry) {
    let apage: *mut PagetableEntry;

    if (*bpage).ischunk {
        /* Scan b's chunk, mark each indicated page lossy in a */
        let mut wordnum: c_int = 0;
        while wordnum < WORDS_PER_CHUNK {
            let mut w: bitmapword = *words(bpage, wordnum);

            if w != 0 {
                let mut pg: BlockNumber;

                pg = (*bpage)
                    .blockno
                    .wrapping_add((wordnum * BITS_PER_BITMAPWORD) as BlockNumber);
                while w != 0 {
                    if (w & 1) != 0 {
                        tbm_mark_page_lossy(a, pg);
                    }
                    pg = pg.wrapping_add(1);
                    w >>= 1;
                }
            }
            wordnum += 1;
        }
    } else if tbm_page_is_lossy(a, (*bpage).blockno) {
        /* page is already lossy in a, nothing to do */
        return;
    } else {
        apage = tbm_get_pageentry(a, (*bpage).blockno);
        if (*apage).ischunk {
            /* The page is a lossy chunk header, set bit for itself */
            #[allow(clippy::identity_op)] /* the C's << 0 */
            {
                *words(apage, 0) |= (1 as bitmapword) << 0;
            }
        } else {
            /* Both pages are exact, merge at the bit level */
            let mut wordnum: c_int = 0;
            while wordnum < WORDS_PER_PAGE {
                *words(apage, wordnum) |= *words(bpage, wordnum);
                wordnum += 1;
            }
            (*apage).recheck |= (*bpage).recheck;
        }
    }

    if (*a).nentries > (*a).maxentries {
        tbm_lossify(a);
    }
}

/*
 * tbm_intersect - set intersection
 *
 * a is modified in-place, b is not changed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_intersect(a: *mut pg_sys::TIDBitmap, b: *const pg_sys::TIDBitmap) {
    pg_func!(tbm_intersect);
    let a = a as *mut TIDBitmap;
    let b = b as *const TIDBitmap;

    Assert!((*a).iterating == 0);
    /* Nothing to do if a is empty */
    if (*a).nentries == 0 {
        return;
    }
    /* Scan through chunks and pages in a, try to match to b */
    if (*a).status == TBM_ONE_PAGE {
        if tbm_intersect_page(a, &raw mut (*a).entry1, b) {
            /* Page is now empty, remove it from a */
            Assert!(!(*a).entry1.ischunk);
            (*a).npages -= 1;
            (*a).nentries -= 1;
            Assert!((*a).nentries == 0);
            (*a).status = TBM_EMPTY;
        }
    } else {
        let mut i: pagetable_iterator = pagetable_iterator {
            cur: 0,
            end: 0,
            done: false,
        }; /* uninitialized in the C */
        let mut apage: *mut PagetableEntry;

        Assert!((*a).status == TBM_HASH);
        pagetable_start_iterate((*a).pagetable, &raw mut i);
        loop {
            apage = pagetable_iterate((*a).pagetable, &raw mut i);
            if apage.is_null() {
                break;
            }
            if tbm_intersect_page(a, apage, b) {
                /* Page or chunk is now empty, remove it from a */
                if (*apage).ischunk {
                    (*a).nchunks -= 1;
                } else {
                    (*a).npages -= 1;
                }
                (*a).nentries -= 1;
                if !pagetable_delete((*a).pagetable, (*apage).blockno) {
                    elog!(ERROR, "hash table corrupted");
                }
            }
        }
    }
}

/*
 * Process one page of a during an intersection op
 *
 * Returns true if apage is now empty and should be deleted from a
 */
#[allow(unused_variables)]
unsafe fn tbm_intersect_page(
    a: *mut TIDBitmap,
    apage: *mut PagetableEntry,
    b: *const TIDBitmap,
) -> bool {
    let bpage: *const PagetableEntry;

    if (*apage).ischunk {
        /* Scan each bit in chunk, try to clear */
        let mut candelete: bool = true;

        let mut wordnum: c_int = 0;
        while wordnum < WORDS_PER_CHUNK {
            let mut w: bitmapword = *words(apage, wordnum);

            if w != 0 {
                let mut neww: bitmapword = w;
                let mut pg: BlockNumber;
                let mut bitnum: c_int;

                pg = (*apage)
                    .blockno
                    .wrapping_add((wordnum * BITS_PER_BITMAPWORD) as BlockNumber);
                bitnum = 0;
                while w != 0 {
                    if (w & 1) != 0 {
                        if !tbm_page_is_lossy(b, pg) && tbm_find_pageentry(b, pg).is_null() {
                            /* Page is not in b at all, lose lossy bit */
                            neww &= !((1 as bitmapword) << bitnum);
                        }
                    }
                    pg = pg.wrapping_add(1);
                    bitnum += 1;
                    w >>= 1;
                }
                *words(apage, wordnum) = neww;
                if neww != 0 {
                    candelete = false;
                }
            }
            wordnum += 1;
        }
        candelete
    } else if tbm_page_is_lossy(b, (*apage).blockno) {
        /*
         * Some of the tuples in 'a' might not satisfy the quals for 'b', but
         * because the page 'b' is lossy, we don't know which ones. Therefore
         * we mark 'a' as requiring rechecks, to indicate that at most those
         * tuples set in 'a' are matches.
         */
        (*apage).recheck = true;
        false
    } else {
        let mut candelete: bool = true;

        bpage = tbm_find_pageentry(b, (*apage).blockno);
        if !bpage.is_null() {
            /* Both pages are exact, merge at the bit level */
            Assert!(!(*bpage).ischunk);
            let mut wordnum: c_int = 0;
            while wordnum < WORDS_PER_PAGE {
                *words(apage, wordnum) &= *words(bpage, wordnum);
                if *words(apage, wordnum) != 0 {
                    candelete = false;
                }
                wordnum += 1;
            }
            (*apage).recheck |= (*bpage).recheck;
        }
        /* If there is no matching b page, we can just delete the a page */
        candelete
    }
}

/*
 * tbm_is_empty - is a TIDBitmap completely empty?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_is_empty(tbm: *const pg_sys::TIDBitmap) -> bool {
    let tbm = tbm as *const TIDBitmap;

    (*tbm).nentries == 0
}

/*
 * tbm_begin_private_iterate - prepare to iterate through a TIDBitmap
 *
 * The TBMPrivateIterator struct is created in the caller's memory context.
 * For a clean shutdown of the iteration, call tbm_end_private_iterate; but
 * it's okay to just allow the memory context to be released, too.  It is
 * caller's responsibility not to touch the TBMPrivateIterator anymore once
 * the TIDBitmap is freed.
 *
 * NB: after this is called, it is no longer allowed to modify the contents
 * of the bitmap.  However, you can call this multiple times to scan the
 * contents repeatedly, including parallel scans.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_begin_private_iterate(
    tbm: *mut pg_sys::TIDBitmap,
) -> *mut pg_sys::TBMPrivateIterator {
    let tbm = tbm as *mut TIDBitmap;
    let iterator: *mut TBMPrivateIterator;

    Assert!((*tbm).iterating != TBM_ITERATING_SHARED);

    /*
     * Create the TBMPrivateIterator struct, with enough trailing space to
     * serve the needs of the TBMIterateResult sub-struct.
     */
    iterator = palloc_object::<TBMPrivateIterator>();
    (*iterator).tbm = tbm;

    /*
     * Initialize iteration pointers.
     */
    (*iterator).spageptr = 0;
    (*iterator).schunkptr = 0;
    (*iterator).schunkbit = 0;

    /*
     * If we have a hashtable, create and fill the sorted page lists, unless
     * we already did that for a previous iterator.  Note that the lists are
     * attached to the bitmap not the iterator, so they can be used by more
     * than one iterator.
     */
    if (*tbm).status == TBM_HASH && (*tbm).iterating == TBM_NOT_ITERATING {
        let mut i: pagetable_iterator = pagetable_iterator {
            cur: 0,
            end: 0,
            done: false,
        }; /* uninitialized in the C */
        let mut page: *mut PagetableEntry;
        let mut npages: c_int;
        let mut nchunks: c_int;

        if (*tbm).spages.is_null() && (*tbm).npages > 0 {
            (*tbm).spages = MemoryContextAlloc(
                (*tbm).mcxt,
                ((*tbm).npages as Size).wrapping_mul(size_of::<*mut PagetableEntry>()),
            ) as *mut *mut PagetableEntry;
        }
        if (*tbm).schunks.is_null() && (*tbm).nchunks > 0 {
            (*tbm).schunks = MemoryContextAlloc(
                (*tbm).mcxt,
                ((*tbm).nchunks as Size).wrapping_mul(size_of::<*mut PagetableEntry>()),
            ) as *mut *mut PagetableEntry;
        }

        nchunks = 0;
        npages = nchunks;
        pagetable_start_iterate((*tbm).pagetable, &raw mut i);
        loop {
            page = pagetable_iterate((*tbm).pagetable, &raw mut i);
            if page.is_null() {
                break;
            }
            if (*page).ischunk {
                *(*tbm).schunks.offset(nchunks as isize) = page;
                nchunks += 1;
            } else {
                *(*tbm).spages.offset(npages as isize) = page;
                npages += 1;
            }
        }
        Assert!(npages == (*tbm).npages);
        Assert!(nchunks == (*tbm).nchunks);
        if npages > 1 {
            qsort(
                (*tbm).spages,
                npages as usize,
                size_of::<*mut PagetableEntry>(),
                tbm_comparator,
            );
        }
        if nchunks > 1 {
            qsort(
                (*tbm).schunks,
                nchunks as usize,
                size_of::<*mut PagetableEntry>(),
                tbm_comparator,
            );
        }
    }

    (*tbm).iterating = TBM_ITERATING_PRIVATE;

    iterator as *mut pg_sys::TBMPrivateIterator
}

/*
 * tbm_prepare_shared_iterate - prepare shared iteration state for a TIDBitmap.
 *
 * The necessary shared state will be allocated from the DSA passed to
 * tbm_create, so that multiple processes can attach to it and iterate jointly.
 *
 * This will convert the pagetable hash into page and chunk array of the index
 * into pagetable array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_prepare_shared_iterate(tbm: *mut pg_sys::TIDBitmap) -> dsa_pointer {
    let tbm = tbm as *mut TIDBitmap;
    let dp: dsa_pointer;
    let istate: *mut TBMSharedIteratorState;
    let mut ptbase: *mut PTEntryArray = core::ptr::null_mut();
    let mut ptpages: *mut PTIterationArray = core::ptr::null_mut();
    let mut ptchunks: *mut PTIterationArray = core::ptr::null_mut();

    Assert!(!(*tbm).dsa.is_null());
    Assert!((*tbm).iterating != TBM_ITERATING_PRIVATE);

    /*
     * Allocate TBMSharedIteratorState from DSA to hold the shared members and
     * lock, this will also be used by multiple worker for shared iterate.
     */
    dp = dsa_allocate0((*tbm).dsa, size_of::<TBMSharedIteratorState>());
    istate = dsa_get_address((*tbm).dsa, dp) as *mut TBMSharedIteratorState;

    /*
     * If we're not already iterating, create and fill the sorted page lists.
     * (If we are, the sorted page lists are already stored in the TIDBitmap,
     * and we can just reuse them.)
     */
    if (*tbm).iterating == TBM_NOT_ITERATING {
        let mut i: pagetable_iterator = pagetable_iterator {
            cur: 0,
            end: 0,
            done: false,
        }; /* uninitialized in the C */
        let mut page: *mut PagetableEntry;
        let mut idx: c_int;
        let mut npages: c_int;
        let mut nchunks: c_int;

        /*
         * Allocate the page and chunk array memory from the DSA to share
         * across multiple processes.
         */
        if (*tbm).npages != 0 {
            (*tbm).ptpages = dsa_allocate(
                (*tbm).dsa,
                size_of::<PTIterationArray>()
                    .wrapping_add(((*tbm).npages as usize).wrapping_mul(size_of::<c_int>())),
            );
            ptpages = dsa_get_address((*tbm).dsa, (*tbm).ptpages) as *mut PTIterationArray;
            pg_atomic_init_u32(&raw mut (*ptpages).refcount, 0);
        }
        if (*tbm).nchunks != 0 {
            (*tbm).ptchunks = dsa_allocate(
                (*tbm).dsa,
                size_of::<PTIterationArray>()
                    .wrapping_add(((*tbm).nchunks as usize).wrapping_mul(size_of::<c_int>())),
            );
            ptchunks = dsa_get_address((*tbm).dsa, (*tbm).ptchunks) as *mut PTIterationArray;
            pg_atomic_init_u32(&raw mut (*ptchunks).refcount, 0);
        }

        /*
         * If TBM status is TBM_HASH then iterate over the pagetable and
         * convert it to page and chunk arrays.  But if it's in the
         * TBM_ONE_PAGE mode then directly allocate the space for one entry
         * from the DSA.
         */
        nchunks = 0;
        npages = nchunks;
        if (*tbm).status == TBM_HASH {
            ptbase = dsa_get_address((*tbm).dsa, (*tbm).dsapagetable) as *mut PTEntryArray;

            pagetable_start_iterate((*tbm).pagetable, &raw mut i);
            loop {
                page = pagetable_iterate((*tbm).pagetable, &raw mut i);
                if page.is_null() {
                    break;
                }
                idx =
                    page.offset_from((&raw mut (*ptbase).ptentry) as *mut PagetableEntry) as c_int;
                if (*page).ischunk {
                    *((&raw mut (*ptchunks).index) as *mut c_int).offset(nchunks as isize) = idx;
                    nchunks += 1;
                } else {
                    *((&raw mut (*ptpages).index) as *mut c_int).offset(npages as isize) = idx;
                    npages += 1;
                }
            }

            Assert!(npages == (*tbm).npages);
            Assert!(nchunks == (*tbm).nchunks);
        } else if (*tbm).status == TBM_ONE_PAGE {
            /*
             * In one page mode allocate the space for one pagetable entry,
             * initialize it, and directly store its index (i.e. 0) in the
             * page array.
             */
            (*tbm).dsapagetable = dsa_allocate(
                (*tbm).dsa,
                size_of::<PTEntryArray>() + size_of::<PagetableEntry>(),
            );
            ptbase = dsa_get_address((*tbm).dsa, (*tbm).dsapagetable) as *mut PTEntryArray;
            memcpy(
                (&raw mut (*ptbase).ptentry) as *mut c_void,
                (&raw const (*tbm).entry1) as *const c_void,
                size_of::<PagetableEntry>(),
            );
            *((&raw mut (*ptpages).index) as *mut c_int).offset(0) = 0;
        }

        if !ptbase.is_null() {
            pg_atomic_init_u32(&raw mut (*ptbase).refcount, 0);
        }
        if npages > 1 {
            qsort_arg(
                (&raw mut (*ptpages).index) as *mut c_void,
                npages as usize,
                size_of::<c_int>(),
                Some(tbm_shared_comparator),
                (&raw mut (*ptbase).ptentry) as *mut c_void,
            );
        }
        if nchunks > 1 {
            qsort_arg(
                (&raw mut (*ptchunks).index) as *mut c_void,
                nchunks as usize,
                size_of::<c_int>(),
                Some(tbm_shared_comparator),
                (&raw mut (*ptbase).ptentry) as *mut c_void,
            );
        }
    }

    /*
     * Store the TBM members in the shared state so that we can share them
     * across multiple processes.
     */
    (*istate).nentries = (*tbm).nentries;
    (*istate).maxentries = (*tbm).maxentries;
    (*istate).npages = (*tbm).npages;
    (*istate).nchunks = (*tbm).nchunks;
    (*istate).pagetable = (*tbm).dsapagetable;
    (*istate).spages = (*tbm).ptpages;
    (*istate).schunks = (*tbm).ptchunks;

    ptbase = dsa_get_address((*tbm).dsa, (*tbm).dsapagetable) as *mut PTEntryArray;
    ptpages = dsa_get_address((*tbm).dsa, (*tbm).ptpages) as *mut PTIterationArray;
    ptchunks = dsa_get_address((*tbm).dsa, (*tbm).ptchunks) as *mut PTIterationArray;

    /*
     * For every shared iterator referring to pagetable and iterator array,
     * increase the refcount by 1 so that while freeing the shared iterator we
     * don't free pagetable and iterator array until its refcount becomes 0.
     */
    if !ptbase.is_null() {
        pg_atomic_add_fetch_u32(&raw mut (*ptbase).refcount, 1);
    }
    if !ptpages.is_null() {
        pg_atomic_add_fetch_u32(&raw mut (*ptpages).refcount, 1);
    }
    if !ptchunks.is_null() {
        pg_atomic_add_fetch_u32(&raw mut (*ptchunks).refcount, 1);
    }

    /* Initialize the iterator lock */
    LWLockInitialize(&raw mut (*istate).lock, LWTRANCHE_SHARED_TIDBITMAP as c_int);

    /* Initialize the shared iterator state */
    (*istate).schunkbit = 0;
    (*istate).schunkptr = 0;
    (*istate).spageptr = 0;

    (*tbm).iterating = TBM_ITERATING_SHARED;

    dp
}

/*
 * tbm_extract_page_tuple - extract the tuple offsets from a page
 *
 * Returns the number of offsets it filled in if <= max_offsets. Otherwise,
 * fills in as many offsets as fit and returns the total number of offsets in
 * the page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_extract_page_tuple(
    iteritem: *mut TBMIterateResult,
    offsets: *mut OffsetNumber,
    max_offsets: uint32,
) -> c_int {
    let page: *mut PagetableEntry = (*iteritem).internal_page as *mut PagetableEntry;
    let mut ntuples: c_int = 0;

    let mut wordnum: c_int = 0;
    while wordnum < WORDS_PER_PAGE {
        let mut w: bitmapword = *words(page, wordnum);

        if w != 0 {
            let mut off: c_int = wordnum * BITS_PER_BITMAPWORD + 1;

            while w != 0 {
                if (w & 1) != 0 {
                    if (ntuples as uint32) < max_offsets {
                        *offsets.offset(ntuples as isize) = off as OffsetNumber;
                    }
                    ntuples += 1;
                }
                off += 1;
                w >>= 1;
            }
        }
        wordnum += 1;
    }

    ntuples
}

/*
 *	tbm_advance_schunkbit - Advance the schunkbit
 */
#[inline]
unsafe fn tbm_advance_schunkbit(chunk: *mut PagetableEntry, schunkbitp: *mut c_int) {
    let mut schunkbit: c_int = *schunkbitp;

    while schunkbit < PAGES_PER_CHUNK {
        let wordnum: c_int = WORDNUM(schunkbit);
        let bitnum: c_int = BITNUM(schunkbit);

        if (*words(chunk, wordnum) & ((1 as bitmapword) << bitnum)) != 0 {
            break;
        }
        schunkbit += 1;
    }

    *schunkbitp = schunkbit;
}

/*
 * tbm_private_iterate - scan through next page of a TIDBitmap
 *
 * Caller must pass in a TBMIterateResult to be filled.
 *
 * Pages are guaranteed to be delivered in numerical order.
 *
 * Returns false when there are no more pages to scan and true otherwise. When
 * there are no more pages to scan, tbmres->blockno is set to
 * InvalidBlockNumber.
 *
 * If lossy is true, then the bitmap is "lossy" and failed to remember
 * the exact tuples to look at on this page --- the caller must examine all
 * tuples on the page and check if they meet the intended condition. If lossy
 * is false, the caller must later extract the tuple offsets from the page
 * pointed to by internal_page with tbm_extract_page_tuple.
 *
 * If tbmres->recheck is true, only the indicated tuples need be examined, but
 * the condition must be rechecked anyway.  (For ease of testing, recheck is
 * always set true when lossy is true.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_private_iterate(
    iterator: *mut pg_sys::TBMPrivateIterator,
    tbmres: *mut TBMIterateResult,
) -> bool {
    let iterator = iterator as *mut TBMPrivateIterator;
    let tbm: *mut TIDBitmap = (*iterator).tbm;

    Assert!((*tbm).iterating == TBM_ITERATING_PRIVATE);

    /*
     * If lossy chunk pages remain, make sure we've advanced schunkptr/
     * schunkbit to the next set bit.
     */
    while (*iterator).schunkptr < (*tbm).nchunks {
        let chunk: *mut PagetableEntry = *(*tbm).schunks.offset((*iterator).schunkptr as isize);
        let mut schunkbit: c_int = (*iterator).schunkbit;

        tbm_advance_schunkbit(chunk, &raw mut schunkbit);
        if schunkbit < PAGES_PER_CHUNK {
            (*iterator).schunkbit = schunkbit;
            break;
        }
        /* advance to next chunk */
        (*iterator).schunkptr += 1;
        (*iterator).schunkbit = 0;
    }

    /*
     * If both chunk and per-page data remain, must output the numerically
     * earlier page.
     */
    if (*iterator).schunkptr < (*tbm).nchunks {
        let chunk: *mut PagetableEntry = *(*tbm).schunks.offset((*iterator).schunkptr as isize);
        let chunk_blockno: BlockNumber;

        chunk_blockno = (*chunk)
            .blockno
            .wrapping_add((*iterator).schunkbit as BlockNumber);
        if (*iterator).spageptr >= (*tbm).npages
            || chunk_blockno < (**(*tbm).spages.offset((*iterator).spageptr as isize)).blockno
        {
            /* Return a lossy page indicator from the chunk */
            (*tbmres).blockno = chunk_blockno;
            (*tbmres).lossy = true;
            (*tbmres).recheck = true;
            (*tbmres).internal_page = core::ptr::null_mut();
            (*iterator).schunkbit += 1;
            return true;
        }
    }

    if (*iterator).spageptr < (*tbm).npages {
        let page: *mut PagetableEntry;

        /* In TBM_ONE_PAGE state, we don't allocate an spages[] array */
        if (*tbm).status == TBM_ONE_PAGE {
            page = &raw mut (*tbm).entry1;
        } else {
            page = *(*tbm).spages.offset((*iterator).spageptr as isize);
        }

        (*tbmres).internal_page = page as *mut c_void;
        (*tbmres).blockno = (*page).blockno;
        (*tbmres).lossy = false;
        (*tbmres).recheck = (*page).recheck;
        (*iterator).spageptr += 1;
        return true;
    }

    /* Nothing more in the bitmap */
    (*tbmres).blockno = InvalidBlockNumber;
    false
}

/*
 *	tbm_shared_iterate - scan through next page of a TIDBitmap
 *
 *	As above, but this will iterate using an iterator which is shared
 *	across multiple processes.  We need to acquire the iterator LWLock,
 *	before accessing the shared members.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_shared_iterate(
    iterator: *mut pg_sys::TBMSharedIterator,
    tbmres: *mut TBMIterateResult,
) -> bool {
    let iterator = iterator as *mut TBMSharedIterator;
    let istate: *mut TBMSharedIteratorState = (*iterator).state;
    let mut ptbase: *mut PagetableEntry = core::ptr::null_mut();
    let mut idxpages: *mut c_int = core::ptr::null_mut();
    let mut idxchunks: *mut c_int = core::ptr::null_mut();

    if !(*iterator).ptbase.is_null() {
        ptbase = (&raw mut (*(*iterator).ptbase).ptentry) as *mut PagetableEntry;
    }
    if !(*iterator).ptpages.is_null() {
        idxpages = (&raw mut (*(*iterator).ptpages).index) as *mut c_int;
    }
    if !(*iterator).ptchunks.is_null() {
        idxchunks = (&raw mut (*(*iterator).ptchunks).index) as *mut c_int;
    }

    /* Acquire the LWLock before accessing the shared members */
    LWLockAcquire(&raw mut (*istate).lock, LW_EXCLUSIVE);

    /*
     * If lossy chunk pages remain, make sure we've advanced schunkptr/
     * schunkbit to the next set bit.
     */
    while (*istate).schunkptr < (*istate).nchunks {
        let chunk: *mut PagetableEntry =
            ptbase.offset(*idxchunks.offset((*istate).schunkptr as isize) as isize);
        let mut schunkbit: c_int = (*istate).schunkbit;

        tbm_advance_schunkbit(chunk, &raw mut schunkbit);
        if schunkbit < PAGES_PER_CHUNK {
            (*istate).schunkbit = schunkbit;
            break;
        }
        /* advance to next chunk */
        (*istate).schunkptr += 1;
        (*istate).schunkbit = 0;
    }

    /*
     * If both chunk and per-page data remain, must output the numerically
     * earlier page.
     */
    if (*istate).schunkptr < (*istate).nchunks {
        let chunk: *mut PagetableEntry =
            ptbase.offset(*idxchunks.offset((*istate).schunkptr as isize) as isize);
        let chunk_blockno: BlockNumber;

        chunk_blockno = (*chunk)
            .blockno
            .wrapping_add((*istate).schunkbit as BlockNumber);

        if (*istate).spageptr >= (*istate).npages
            || chunk_blockno
                < (*ptbase.offset(*idxpages.offset((*istate).spageptr as isize) as isize)).blockno
        {
            /* Return a lossy page indicator from the chunk */
            (*tbmres).blockno = chunk_blockno;
            (*tbmres).lossy = true;
            (*tbmres).recheck = true;
            (*tbmres).internal_page = core::ptr::null_mut();
            (*istate).schunkbit += 1;

            LWLockRelease(&raw mut (*istate).lock);
            return true;
        }
    }

    if (*istate).spageptr < (*istate).npages {
        let page: *mut PagetableEntry =
            ptbase.offset(*idxpages.offset((*istate).spageptr as isize) as isize);

        (*tbmres).internal_page = page as *mut c_void;
        (*tbmres).blockno = (*page).blockno;
        (*tbmres).lossy = false;
        (*tbmres).recheck = (*page).recheck;
        (*istate).spageptr += 1;

        LWLockRelease(&raw mut (*istate).lock);

        return true;
    }

    LWLockRelease(&raw mut (*istate).lock);

    /* Nothing more in the bitmap */
    (*tbmres).blockno = InvalidBlockNumber;
    false
}

/*
 * tbm_end_private_iterate - finish an iteration over a TIDBitmap
 *
 * Currently this is just a pfree, but it might do more someday.  (For
 * instance, it could be useful to count open iterators and allow the
 * bitmap to return to read/write status when there are no more iterators.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_end_private_iterate(iterator: *mut pg_sys::TBMPrivateIterator) {
    pfree(iterator as *mut c_void);
}

/*
 * tbm_end_shared_iterate - finish a shared iteration over a TIDBitmap
 *
 * This doesn't free any of the shared state associated with the iterator,
 * just our backend-private state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_end_shared_iterate(iterator: *mut pg_sys::TBMSharedIterator) {
    pfree(iterator as *mut c_void);
}

/*
 * tbm_find_pageentry - find a PagetableEntry for the pageno
 *
 * Returns NULL if there is no non-lossy entry for the pageno.
 */
unsafe fn tbm_find_pageentry(tbm: *const TIDBitmap, pageno: BlockNumber) -> *const PagetableEntry {
    let page: *const PagetableEntry;

    if (*tbm).nentries == 0 {
        /* in case pagetable doesn't exist */
        return core::ptr::null();
    }

    if (*tbm).status == TBM_ONE_PAGE {
        page = &raw const (*tbm).entry1;
        if (*page).blockno != pageno {
            return core::ptr::null();
        }
        Assert!(!(*page).ischunk);
        return page;
    }

    page = pagetable_lookup((*tbm).pagetable, pageno);
    if page.is_null() {
        return core::ptr::null();
    }
    if (*page).ischunk {
        return core::ptr::null(); /* don't want a lossy chunk header */
    }
    page
}

/*
 * tbm_get_pageentry - find or create a PagetableEntry for the pageno
 *
 * If new, the entry is marked as an exact (non-chunk) entry.
 *
 * This may cause the table to exceed the desired memory size.  It is
 * up to the caller to call tbm_lossify() at the next safe point if so.
 */
unsafe fn tbm_get_pageentry(tbm: *mut TIDBitmap, pageno: BlockNumber) -> *mut PagetableEntry {
    let mut page: *mut PagetableEntry;
    let mut found: bool;

    if (*tbm).status == TBM_EMPTY {
        /* Use the fixed slot */
        page = &raw mut (*tbm).entry1;
        found = false;
        (*tbm).status = TBM_ONE_PAGE;
    } else {
        if (*tbm).status == TBM_ONE_PAGE {
            page = &raw mut (*tbm).entry1;
            if (*page).blockno == pageno {
                return page;
            }
            /* Time to switch from one page to a hashtable */
            tbm_create_pagetable(tbm);
        }

        /* Look up or create an entry */
        found = false;
        page = pagetable_insert((*tbm).pagetable, pageno, &raw mut found);
    }

    /* Initialize it if not present before */
    if !found {
        let oldstatus: c_char = (*page).status;

        MemSet(page, 0, size_of::<PagetableEntry>());
        (*page).status = oldstatus;
        (*page).blockno = pageno;
        /* must count it too */
        (*tbm).nentries += 1;
        (*tbm).npages += 1;
    }

    page
}

/*
 * tbm_page_is_lossy - is the page marked as lossily stored?
 */
unsafe fn tbm_page_is_lossy(tbm: *const TIDBitmap, pageno: BlockNumber) -> bool {
    let page: *mut PagetableEntry;
    let chunk_pageno: BlockNumber;
    let bitno: c_int;

    /* we can skip the lookup if there are no lossy chunks */
    if (*tbm).nchunks == 0 {
        return false;
    }
    Assert!((*tbm).status == TBM_HASH);

    bitno = (pageno % PAGES_PER_CHUNK as BlockNumber) as c_int;
    chunk_pageno = pageno.wrapping_sub(bitno as BlockNumber);

    page = pagetable_lookup((*tbm).pagetable, chunk_pageno);

    if !page.is_null() && (*page).ischunk {
        let wordnum: c_int = WORDNUM(bitno);
        let bitnum: c_int = BITNUM(bitno);

        if (*words(page, wordnum) & ((1 as bitmapword) << bitnum)) != 0 {
            return true;
        }
    }
    false
}

/*
 * tbm_mark_page_lossy - mark the page number as lossily stored
 *
 * This may cause the table to exceed the desired memory size.  It is
 * up to the caller to call tbm_lossify() at the next safe point if so.
 */
unsafe fn tbm_mark_page_lossy(tbm: *mut TIDBitmap, pageno: BlockNumber) {
    let page: *mut PagetableEntry;
    let mut found: bool = false;
    let chunk_pageno: BlockNumber;
    let bitno: c_int;
    let wordnum: c_int;
    let bitnum: c_int;

    /* We force the bitmap into hashtable mode whenever it's lossy */
    if (*tbm).status != TBM_HASH {
        tbm_create_pagetable(tbm);
    }

    bitno = (pageno % PAGES_PER_CHUNK as BlockNumber) as c_int;
    chunk_pageno = pageno.wrapping_sub(bitno as BlockNumber);

    /*
     * Remove any extant non-lossy entry for the page.  If the page is its own
     * chunk header, however, we skip this and handle the case below.
     */
    if bitno != 0 {
        if pagetable_delete((*tbm).pagetable, pageno) {
            /* It was present, so adjust counts */
            (*tbm).nentries -= 1;
            (*tbm).npages -= 1; /* assume it must have been non-lossy */
        }
    }

    /* Look up or create entry for chunk-header page */
    page = pagetable_insert((*tbm).pagetable, chunk_pageno, &raw mut found);

    /* Initialize it if not present before */
    if !found {
        let oldstatus: c_char = (*page).status;

        MemSet(page, 0, size_of::<PagetableEntry>());
        (*page).status = oldstatus;
        (*page).blockno = chunk_pageno;
        (*page).ischunk = true;
        /* must count it too */
        (*tbm).nentries += 1;
        (*tbm).nchunks += 1;
    } else if !(*page).ischunk {
        let oldstatus: c_char = (*page).status;

        /* chunk header page was formerly non-lossy, make it lossy */
        MemSet(page, 0, size_of::<PagetableEntry>());
        (*page).status = oldstatus;
        (*page).blockno = chunk_pageno;
        (*page).ischunk = true;
        /* we assume it had some tuple bit(s) set, so mark it lossy */
        #[allow(clippy::identity_op)] /* the C's << 0 */
        {
            *words(page, 0) = (1 as bitmapword) << 0;
        }
        /* adjust counts */
        (*tbm).nchunks += 1;
        (*tbm).npages -= 1;
    }

    /* Now set the original target page's bit */
    wordnum = WORDNUM(bitno);
    bitnum = BITNUM(bitno);
    *words(page, wordnum) |= (1 as bitmapword) << bitnum;
}

/*
 * tbm_lossify - lose some information to get back under the memory limit
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
unsafe fn tbm_lossify(tbm: *mut TIDBitmap) {
    let mut i: pagetable_iterator = pagetable_iterator {
        cur: 0,
        end: 0,
        done: false,
    }; /* uninitialized in the C */
    let mut page: *mut PagetableEntry;

    /*
     * XXX Really stupid implementation: this just lossifies pages in
     * essentially random order.  We should be paying some attention to the
     * number of bits set in each page, instead.
     *
     * Since we are called as soon as nentries exceeds maxentries, we should
     * push nentries down to significantly less than maxentries, or else we'll
     * just end up doing this again very soon.  We shoot for maxentries/2.
     */
    Assert!((*tbm).iterating == TBM_NOT_ITERATING);
    Assert!((*tbm).status == TBM_HASH);

    pagetable_start_iterate_at((*tbm).pagetable, &raw mut i, (*tbm).lossify_start);
    loop {
        page = pagetable_iterate((*tbm).pagetable, &raw mut i);
        if page.is_null() {
            break;
        }
        if (*page).ischunk {
            continue; /* already a chunk header */
        }

        /*
         * If the page would become a chunk header, we won't save anything by
         * converting it to lossy, so skip it.
         */
        if ((*page).blockno % PAGES_PER_CHUNK as BlockNumber) == 0 {
            continue;
        }

        /* This does the dirty work ... */
        tbm_mark_page_lossy(tbm, (*page).blockno);

        if (*tbm).nentries <= (*tbm).maxentries / 2 {
            /*
             * We have made enough room. Remember where to start lossifying
             * next round, so we evenly iterate over the hashtable.
             */
            (*tbm).lossify_start = i.cur;
            break;
        }

        /*
         * Note: tbm_mark_page_lossy may have inserted a lossy chunk into the
         * hashtable and may have deleted the non-lossy chunk.  We can
         * continue the same hash table scan, since failure to visit one
         * element or visiting the newly inserted element, isn't fatal.
         */
    }

    /*
     * With a big bitmap and small work_mem, it's possible that we cannot get
     * under maxentries.  Again, if that happens, we'd end up uselessly
     * calling tbm_lossify over and over.  To prevent this from becoming a
     * performance sink, force maxentries up to at least double the current
     * number of entries.  (In essence, we're admitting inability to fit
     * within work_mem when we do this.)  Note that this test will not fire if
     * we broke out of the loop early; and if we didn't, the current number of
     * entries is simply not reducible any further.
     */
    if (*tbm).nentries > (*tbm).maxentries / 2 {
        /* Min(tbm->nentries, (INT_MAX - 1) / 2) * 2 */
        (*tbm).maxentries = (if (*tbm).nentries < (INT_MAX - 1) / 2 {
            (*tbm).nentries
        } else {
            (INT_MAX - 1) / 2
        }) * 2;
    }
}

/*
 * qsort comparator to handle PagetableEntry pointers.
 */
unsafe extern "C" fn tbm_comparator(left: *const c_void, right: *const c_void) -> c_int {
    let l: BlockNumber = (**(left as *const *const PagetableEntry)).blockno;
    let r: BlockNumber = (**(right as *const *const PagetableEntry)).blockno;

    pg_cmp_u32(l, r)
}

/*
 * As above, but this will get index into PagetableEntry array.  Therefore,
 * it needs to get actual PagetableEntry using the index before comparing the
 * blockno.
 */
unsafe extern "C" fn tbm_shared_comparator(
    left: *const c_void,
    right: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let base: *mut PagetableEntry = arg as *mut PagetableEntry;
    let lpage: *mut PagetableEntry = base.offset(*(left as *const c_int) as isize);
    let rpage: *mut PagetableEntry = base.offset(*(right as *const c_int) as isize);

    if (*lpage).blockno < (*rpage).blockno {
        -1
    } else if (*lpage).blockno > (*rpage).blockno {
        1
    } else {
        0
    }
}

/*
 *	tbm_attach_shared_iterate
 *
 *	Allocate a backend-private iterator and attach the shared iterator state
 *	to it so that multiple processed can iterate jointly.
 *
 *	We also converts the DSA pointers to local pointers and store them into
 *	our private iterator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_attach_shared_iterate(
    dsa: *mut dsa_area,
    dp: dsa_pointer,
) -> *mut pg_sys::TBMSharedIterator {
    let iterator: *mut TBMSharedIterator;
    let istate: *mut TBMSharedIteratorState;

    /*
     * Create the TBMSharedIterator struct, with enough trailing space to
     * serve the needs of the TBMIterateResult sub-struct.
     */
    iterator = palloc0_object::<TBMSharedIterator>();

    istate = dsa_get_address(dsa, dp) as *mut TBMSharedIteratorState;

    (*iterator).state = istate;

    (*iterator).ptbase = dsa_get_address(dsa, (*istate).pagetable) as *mut PTEntryArray;

    if (*istate).npages != 0 {
        (*iterator).ptpages = dsa_get_address(dsa, (*istate).spages) as *mut PTIterationArray;
    }
    if (*istate).nchunks != 0 {
        (*iterator).ptchunks = dsa_get_address(dsa, (*istate).schunks) as *mut PTIterationArray;
    }

    iterator as *mut pg_sys::TBMSharedIterator
}

/*
 * pagetable_allocate
 *
 * Callback function for allocating the memory for hashtable elements.
 * Allocate memory for hashtable elements, using DSA if available.
 */
#[inline]
unsafe fn pagetable_allocate(pagetable: *mut pagetable_hash, size: Size) -> *mut c_void {
    let tbm: *mut TIDBitmap = (*pagetable).private_data as *mut TIDBitmap;
    let ptbase: *mut PTEntryArray;

    if (*tbm).dsa.is_null() {
        return MemoryContextAllocExtended(
            (*pagetable).ctx,
            size,
            MCXT_ALLOC_HUGE | MCXT_ALLOC_ZERO,
        );
    }

    /*
     * Save the dsapagetable reference in dsapagetableold before allocating
     * new memory so that pagetable_free can free the old entry.
     */
    (*tbm).dsapagetableold = (*tbm).dsapagetable;
    (*tbm).dsapagetable = dsa_allocate_extended(
        (*tbm).dsa,
        size_of::<PTEntryArray>().wrapping_add(size),
        DSA_ALLOC_HUGE | DSA_ALLOC_ZERO,
    );
    ptbase = dsa_get_address((*tbm).dsa, (*tbm).dsapagetable) as *mut PTEntryArray;

    (&raw mut (*ptbase).ptentry) as *mut c_void
}

/*
 * pagetable_free
 *
 * Callback function for freeing hash table elements.
 */
#[inline]
unsafe fn pagetable_free(pagetable: *mut pagetable_hash, pointer: *mut c_void) {
    let tbm: *mut TIDBitmap = (*pagetable).private_data as *mut TIDBitmap;

    /* pfree the input pointer if DSA is not available */
    if (*tbm).dsa.is_null() {
        pfree(pointer);
    } else if DsaPointerIsValid((*tbm).dsapagetableold) {
        dsa_free((*tbm).dsa, (*tbm).dsapagetableold);
        (*tbm).dsapagetableold = InvalidDsaPointer;
    }
}

/*
 * tbm_calculate_entries
 *
 * Estimate number of hashtable entries we can have within maxbytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_calculate_entries(maxbytes: Size) -> c_int {
    let mut nbuckets: Size;

    /*
     * Estimate number of hashtable entries we can have within maxbytes. This
     * estimates the hash cost as sizeof(PagetableEntry), which is good enough
     * for our purpose.  Also count an extra Pointer per entry for the arrays
     * created during iteration readout.
     */
    nbuckets =
        maxbytes / (size_of::<PagetableEntry>() + size_of::<Pointer>() + size_of::<Pointer>());
    /* safety limit: Min(nbuckets, INT_MAX - 1) */
    nbuckets = if nbuckets < (INT_MAX - 1) as Size {
        nbuckets
    } else {
        (INT_MAX - 1) as Size
    };
    /* sanity limit: Max(nbuckets, 16) */
    nbuckets = if nbuckets > 16 { nbuckets } else { 16 };

    nbuckets as c_int
}

/*
 * Create a shared or private bitmap iterator and start iteration.
 *
 * `tbm` is only used to create the private iterator and dsa and dsp are only
 * used to create the shared iterator.
 *
 * Before invoking tbm_begin_iterate() to create a shared iterator, one
 * process must already have invoked tbm_prepare_shared_iterate() to create
 * and set up the TBMSharedIteratorState.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_begin_iterate(
    tbm: *mut pg_sys::TIDBitmap,
    dsa: *mut dsa_area,
    dsp: dsa_pointer,
) -> TBMIterator {
    let mut iterator: TBMIterator = core::mem::zeroed(); /* = {0} */

    /* Allocate a private iterator and attach the shared state to it */
    if DsaPointerIsValid(dsp) {
        iterator.shared = true;
        iterator.i.shared_iterator = tbm_attach_shared_iterate(dsa, dsp);
    } else {
        iterator.shared = false;
        iterator.i.private_iterator = tbm_begin_private_iterate(tbm);
    }

    iterator
}

/*
 * Clean up shared or private bitmap iterator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_end_iterate(iterator: *mut TBMIterator) {
    Assert!(!iterator.is_null() && !tbm_exhausted(iterator));

    if (*iterator).shared {
        tbm_end_shared_iterate((*iterator).i.shared_iterator);
    } else {
        tbm_end_private_iterate((*iterator).i.private_iterator);
    }

    /* *iterator = (TBMIterator) {0} */
    *iterator = core::mem::zeroed();
}

/*
 * Populate the next TBMIterateResult using the shared or private bitmap
 * iterator. Returns false when there is nothing more to scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tbm_iterate(
    iterator: *mut TBMIterator,
    tbmres: *mut TBMIterateResult,
) -> bool {
    Assert!(!iterator.is_null());
    Assert!(!tbmres.is_null());

    if (*iterator).shared {
        tbm_shared_iterate((*iterator).i.shared_iterator, tbmres)
    } else {
        tbm_private_iterate((*iterator).i.private_iterator, tbmres)
    }
}
