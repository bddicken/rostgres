/*-------------------------------------------------------------------------
 *
 * dsa.rs
 *	  Dynamic shared memory areas.
 *
 * This module provides dynamic shared memory areas which are built on top of
 * DSM segments.  While dsm.c allows segments of memory of shared memory to be
 * created and shared between backends, it isn't designed to deal with small
 * objects.  A DSA area is a shared memory heap usually backed by one or more
 * DSM segments which can allocate memory using dsa_allocate() and dsa_free().
 * Alternatively, it can be created in pre-existing shared memory, including a
 * DSM segment, and then create extra DSM segments as required.  Unlike the
 * regular system heap, it deals in pseudo-pointers which must be converted to
 * backend-local pointers before they are dereferenced.  These pseudo-pointers
 * can however be shared with other backends, and can be used to construct
 * shared data structures.
 *
 * Each DSA area manages a set of DSM segments, adding new segments as
 * required and detaching them when they are no longer needed.  Each segment
 * contains a number of 4KB pages, a free page manager for tracking
 * consecutive runs of free pages, and a page map for tracking the source of
 * objects allocated on each page.  Allocation requests above 8KB are handled
 * by choosing a segment and finding consecutive free pages in its free page
 * manager.  Allocation requests for smaller sizes are handled using pools of
 * objects of a selection of sizes.  Each pool consists of a number of 16 page
 * (64KB) superblocks allocated in the same way as large objects.  Allocation
 * of large objects and new superblocks is serialized by a single LWLock, but
 * allocation of small objects from pre-existing superblocks uses one LWLock
 * per pool.  Currently there is one pool, and therefore one lock, per size
 * class.  Per-core pools to increase concurrency and strategies for reducing
 * the resulting fragmentation are areas for future research.  Each superblock
 * is managed with a 'span', which tracks the superblock's freelist.  Free
 * requests are handled by looking in the page map to find which span an
 * address was allocated from, so that small objects can be returned to the
 * appropriate free list, and large object pages can be returned directly to
 * the free page map.  When allocating, simple heuristics for selecting
 * segments and superblocks try to encourage occupied memory to be
 * concentrated, increasing the likelihood that whole superblocks can become
 * empty and be returned to the free page manager, and whole segments can
 * become empty and be returned to the operating system.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mmgr/dsa.rs
 *
 * Ported from dsa.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The arrays of the C's structs and its two static tables are indexed
 * without a bounds check, often with an index that comes from shared memory
 * (a span's size class or fullness class, a segment index taken from a
 * dsa_pointer).  Each such access goes through a private function below that
 * returns a pointer to the element, as the C's indexing does, instead of
 * Rust's indexing, which would panic where the C reads or writes past the
 * array.
 *
 * The #ifdef CLOBBER_FREED_MEMORY blocks are #[cfg(CLOBBER_FREED_MEMORY)]
 * (MANUAL_CFGS in src/pg_sys/build.rs).
 */

/*
 * The C's "^ 0" in the segment magic, "x % n != 0" and the open-coded
 * rounding up in dsa_minimum_size() are kept as written.
 */
#![allow(
    clippy::identity_op,
    clippy::manual_is_multiple_of,
    clippy::manual_div_ceil
)]

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memset, stderr};
use pg_sys::*;

pg_check_decl!(dsa_create_ext(_, _, _));
pg_check_decl!(dsa_create_in_place_ext(_, _, _, _, _, _));
pg_check_decl!(dsa_get_handle(_));
pg_check_decl!(dsa_attach(_));
pg_check_decl!(dsa_is_attached(_));
pg_check_decl!(dsa_attach_in_place(_, _));
pg_check_decl!(dsa_on_dsm_detach_release_in_place(_, _));
pg_check_decl!(dsa_on_shmem_exit_release_in_place(_, _));
pg_check_decl!(dsa_release_in_place(_));
pg_check_decl!(dsa_pin_mapping(_));
pg_check_decl!(dsa_allocate_extended(_, _, _));
pg_check_decl!(dsa_free(_, _));
pg_check_decl!(dsa_get_address(_, _));
pg_check_decl!(dsa_pin(_));
pg_check_decl!(dsa_unpin(_));
pg_check_decl!(dsa_set_size_limit(_, _));
pg_check_decl!(dsa_get_total_size(_));
pg_check_decl!(dsa_get_total_size_from_handle(_));
pg_check_decl!(dsa_trim(_));
pg_check_decl!(dsa_dump(_));
pg_check_decl!(dsa_minimum_size());
pg_check_decl!(dsa_detach(_));

/*
 * The header's #if chooses SIZEOF_DSA_POINTER, and with it the type of
 * dsa_pointer, DSA_POINTER_FORMAT and DSA_OFFSET_WIDTH; the bindings follow
 * the same #if.  Check that they agree with each other, and spell out the
 * format that dsa_dump() pastes into its string literals.
 */
const _: () = assert!(size_of::<dsa_pointer>() == SIZEOF_DSA_POINTER as usize);
const _: () = assert!(
    (SIZEOF_DSA_POINTER == 4 && DSA_OFFSET_WIDTH == 27)
        || (SIZEOF_DSA_POINTER == 8 && DSA_OFFSET_WIDTH == 40)
);
const fn dsa_pointer_format_is(want: &[u8]) -> bool {
    let fmt = DSA_POINTER_FORMAT.to_bytes();
    if fmt.len() != want.len() {
        return false;
    }
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] != want[i] {
            return false;
        }
        i += 1;
    }
    true
}
/*
 * DSA_POINTER_FORMAT is "%08x" or "%016" PRIx64, and PRIx64 is "llx" on
 * macOS and "lx" in glibc.  dsa_dump() writes "%016llx" with a u64 argument
 * on both (RULES.md, section 5); the bytes printed are the same.
 */
const _: () = assert!(if SIZEOF_DSA_POINTER == 4 {
    dsa_pointer_format_is(b"%08x")
} else {
    dsa_pointer_format_is(b"%016llx") || dsa_pointer_format_is(b"%016lx")
});

/*
 * How many segments to create before we double the segment size.  If this is
 * low, then there is likely to be a lot of wasted space in the largest
 * segment.  If it is high, then we risk running out of segment slots (see
 * dsm.c's limits on total number of segments), or limiting the total size
 * an area can manage when using small pointers.
 */
const DSA_NUM_SEGMENTS_AT_EACH_SIZE: c_int = 2;

/*
 * The maximum number of DSM segments that an area can own, determined by
 * the number of bits remaining (but capped at 1024).
 */
/* Min(1024, (1 << ((SIZEOF_DSA_POINTER * 8) - DSA_OFFSET_WIDTH))) */
const DSA_MAX_SEGMENTS: c_int = if 1024 < (1 << ((SIZEOF_DSA_POINTER * 8) - DSA_OFFSET_WIDTH)) {
    1024
} else {
    1 << ((SIZEOF_DSA_POINTER * 8) - DSA_OFFSET_WIDTH)
};

/* The bitmask for extracting the offset from a dsa_pointer. */
const DSA_OFFSET_BITMASK: dsa_pointer = ((1 as dsa_pointer) << DSA_OFFSET_WIDTH) - 1;

/* Number of pages (see FPM_PAGE_SIZE) per regular superblock. */
const DSA_PAGES_PER_SUPERBLOCK: c_int = 16;

/*
 * A magic number used as a sanity check for following DSM segments belonging
 * to a DSA area (this number will be XORed with the area handle and
 * the segment index).
 */
const DSA_SEGMENT_HEADER_MAGIC: c_int = 0x0ce26608;

/* Build a dsa_pointer given a segment number and offset. */
/*
 * The C ORs the offset, of whatever type the caller has, into the
 * dsa_pointer; every caller's offset is a size_t or a ptrdiff_t, which the
 * usual arithmetic conversions make unsigned 64-bit, so the callers convert
 * both operands to dsa_pointer.
 */
#[inline(always)]
fn DSA_MAKE_POINTER(segment_number: dsa_pointer, offset: dsa_pointer) -> dsa_pointer {
    (segment_number << DSA_OFFSET_WIDTH) | offset
}

/* Extract the segment number from a dsa_pointer. */
#[inline(always)]
fn DSA_EXTRACT_SEGMENT_NUMBER(dp: dsa_pointer) -> dsa_pointer {
    dp >> DSA_OFFSET_WIDTH
}

/* Extract the offset from a dsa_pointer. */
#[inline(always)]
fn DSA_EXTRACT_OFFSET(dp: dsa_pointer) -> dsa_pointer {
    dp & DSA_OFFSET_BITMASK
}

/* The type used for index segment indexes (zero based). */
type dsa_segment_index = usize;

/* Sentinel value for dsa_segment_index indicating 'none' or 'end'. */
const DSA_SEGMENT_INDEX_NONE: dsa_segment_index = !(0 as dsa_segment_index);

/*
 * How many bins of segments do we have?  The bins are used to categorize
 * segments by their largest contiguous run of free pages.
 */
const DSA_NUM_SEGMENT_BINS: c_int = 16;

/*
 * What is the lowest bin that holds segments that *might* have n contiguous
 * free pages?	There is no point in looking in segments in lower bins; they
 * definitely can't service a request for n free pages.
 */
#[inline]
unsafe fn contiguous_pages_to_segment_bin(n: usize) -> usize {
    let bin: usize;

    if n == 0 {
        bin = 0;
    } else {
        bin = (pg_leftmost_one_pos_size_t(n) + 1) as usize;
    }

    /* Min(bin, DSA_NUM_SEGMENT_BINS - 1) */
    if bin < (DSA_NUM_SEGMENT_BINS - 1) as usize {
        bin
    } else {
        (DSA_NUM_SEGMENT_BINS - 1) as usize
    }
}

/* Macros for access to locks. */
#[inline(always)]
unsafe fn DSA_AREA_LOCK(area: *mut dsa_area) -> *mut LWLock {
    &raw mut (*(*area).control).lock
}
#[inline(always)]
unsafe fn DSA_SCLASS_LOCK(area: *mut dsa_area, sclass: isize) -> *mut LWLock {
    &raw mut (*control_pools((*area).control, sclass)).lock
}

/*
 * The header for an individual segment.  This lives at the start of each DSM
 * segment owned by a DSA area including the first segment (where it appears
 * as part of the dsa_area_control struct).
 */
#[repr(C)]
struct dsa_segment_header {
    /* Sanity check magic value. */
    magic: uint32,
    /* Total number of pages in this segment (excluding metadata area). */
    usable_pages: usize,
    /* Total size of this segment in bytes. */
    size: usize,

    /*
     * Index of the segment that precedes this one in the same segment bin, or
     * DSA_SEGMENT_INDEX_NONE if this is the first one.
     */
    prev: dsa_segment_index,

    /*
     * Index of the segment that follows this one in the same segment bin, or
     * DSA_SEGMENT_INDEX_NONE if this is the last one.
     */
    next: dsa_segment_index,
    /* The index of the bin that contains this segment. */
    bin: usize,

    /*
     * A flag raised to indicate that this segment is being returned to the
     * operating system and has been unpinned.
     */
    freed: bool,
}

/*
 * Metadata for one superblock.
 *
 * For most blocks, span objects are stored out-of-line; that is, the span
 * object is not stored within the block itself.  But, as an exception, for a
 * "span of spans", the span object is stored "inline".  The allocation is
 * always exactly one page, and the dsa_area_span object is located at
 * the beginning of that page.  The size class is DSA_SCLASS_BLOCK_OF_SPANS,
 * and the remaining fields are used just as they would be in an ordinary
 * block.  We can't allocate spans out of ordinary superblocks because
 * creating an ordinary superblock requires us to be able to allocate a span
 * *first*.  Doing it this way avoids that circularity.
 */
#[repr(C)]
struct dsa_area_span {
    pool: dsa_pointer,     /* Containing pool. */
    prevspan: dsa_pointer, /* Previous span. */
    nextspan: dsa_pointer, /* Next span. */
    start: dsa_pointer,    /* Starting address. */
    npages: usize,         /* Length of span in pages. */
    size_class: uint16,    /* Size class. */
    ninitialized: uint16,  /* Maximum number of objects ever allocated. */
    nallocatable: uint16,  /* Number of objects currently allocatable. */
    firstfree: uint16,     /* First object on free list. */
    nmax: uint16,          /* Maximum number of objects ever possible. */
    fclass: uint16,        /* Current fullness class. */
}

/*
 * Given a pointer to an object in a span, access the index of the next free
 * object in the same span (ie in the span's freelist) as an L-value.
 */
#[inline(always)]
fn NextFreeObjectIndex(object: *mut c_char) -> *mut uint16 {
    object as *mut uint16
}

/*
 * Small allocations are handled by dividing a single block of memory into
 * many small objects of equal size.  The possible allocation sizes are
 * defined by the following array.  Larger size classes are spaced more widely
 * than smaller size classes.  We fudge the spacing for size classes >1kB to
 * avoid space wastage: based on the knowledge that we plan to allocate 64kB
 * blocks, we bump the maximum object size up to the largest multiple of
 * 8 bytes that still lets us fit the same number of objects into one block.
 *
 * NB: Because of this fudging, if we were ever to use differently-sized blocks
 * for small allocations, these size classes would need to be reworked to be
 * optimal for the new size.
 *
 * NB: The optimal spacing for size classes, as well as the size of the blocks
 * out of which small objects are allocated, is not a question that has one
 * right answer.  Some allocators (such as tcmalloc) use more closely-spaced
 * size classes than we do here, while others (like aset.c) use more
 * widely-spaced classes.  Spacing the classes more closely avoids wasting
 * memory within individual chunks, but also means a larger number of
 * potentially-unfilled blocks.
 */
static dsa_size_classes: [uint16; 38] = [
    size_of::<dsa_area_span>() as uint16,
    0, /* special size classes */
    8,
    16,
    24,
    32,
    40,
    48,
    56,
    64, /* 8 classes separated by 8 bytes */
    80,
    96,
    112,
    128, /* 4 classes separated by 16 bytes */
    160,
    192,
    224,
    256, /* 4 classes separated by 32 bytes */
    320,
    384,
    448,
    512, /* 4 classes separated by 64 bytes */
    640,
    768,
    896,
    1024, /* 4 classes separated by 128 bytes */
    1280,
    1560,
    1816,
    2048, /* 4 classes separated by ~256 bytes */
    2616,
    3120,
    3640,
    4096, /* 4 classes separated by ~512 bytes */
    5456,
    6552,
    7280,
    8192, /* 4 classes separated by ~1024 bytes */
];
const DSA_NUM_SIZE_CLASSES: usize = dsa_size_classes.len();

/* dsa_size_classes[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn size_class_at(i: isize) -> uint16 {
    *dsa_size_classes.as_ptr().wrapping_offset(i)
}

/* Special size classes. */
const DSA_SCLASS_BLOCK_OF_SPANS: c_int = 0;
const DSA_SCLASS_SPAN_LARGE: c_int = 1;

/*
 * The following lookup table is used to map the size of small objects
 * (less than 1kB) onto the corresponding size class.  To use this table,
 * round the size of the object up to the next multiple of 8 bytes, and then
 * index into this array.
 */
#[rustfmt::skip]
static dsa_size_class_map: [uint8; 128] = [
    2, 3, 4, 5, 6, 7, 8, 9, 10, 10, 11, 11, 12, 12, 13, 13,
    14, 14, 14, 14, 15, 15, 15, 15, 16, 16, 16, 16, 17, 17, 17, 17,
    18, 18, 18, 18, 18, 18, 18, 18, 19, 19, 19, 19, 19, 19, 19, 19,
    20, 20, 20, 20, 20, 20, 20, 20, 21, 21, 21, 21, 21, 21, 21, 21,
    22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22,
    23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25
];
const DSA_SIZE_CLASS_MAP_QUANTUM: c_int = 8;

/*
 * Superblocks are binned by how full they are.  Generally, each fullness
 * class corresponds to one quartile, but the block being used for
 * allocations is always at the head of the list for fullness class 1,
 * regardless of how full it really is.
 */
const DSA_FULLNESS_CLASSES: c_int = 4;

/*
 * A dsa_area_pool represents a set of objects of a given size class.
 *
 * Perhaps there should be multiple pools for the same size class for
 * contention avoidance, but for now there is just one!
 */
#[repr(C)]
struct dsa_area_pool {
    /* A lock protecting access to this pool. */
    lock: LWLock,
    /* A set of linked lists of spans, arranged by fullness. */
    spans: [dsa_pointer; DSA_FULLNESS_CLASSES as usize],
    /* Should we pad this out to a cacheline boundary? */
}

/* &pool->spans[fclass], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn pool_spans(pool: *mut dsa_area_pool, fclass: isize) -> *mut dsa_pointer {
    (&raw mut (*pool).spans as *mut dsa_pointer).wrapping_offset(fclass)
}

/*
 * The control block for an area.  This lives in shared memory, at the start of
 * the first DSM segment controlled by this area.
 */
#[repr(C)]
struct dsa_area_control {
    /* The segment header for the first segment. */
    segment_header: dsa_segment_header,
    /* The handle for this area. */
    handle: dsa_handle,
    /* The handles of the segments owned by this area. */
    segment_handles: [dsm_handle; DSA_MAX_SEGMENTS as usize],
    /* Lists of segments, binned by maximum contiguous run of free pages. */
    segment_bins: [dsa_segment_index; DSA_NUM_SEGMENT_BINS as usize],
    /* The object pools for each size class. */
    pools: [dsa_area_pool; DSA_NUM_SIZE_CLASSES],
    /* initial allocation segment size */
    init_segment_size: usize,
    /* maximum allocation segment size */
    max_segment_size: usize,
    /* The total size of all active segments. */
    total_segment_size: usize,
    /* The maximum total size of backing storage we are allowed. */
    max_total_segment_size: usize,
    /* Highest used segment index in the history of this area. */
    high_segment_index: dsa_segment_index,
    /* The reference count for this area. */
    refcnt: c_int,
    /* A flag indicating that this area has been pinned. */
    pinned: bool,
    /* The number of times that segments have been freed. */
    freed_segment_counter: usize,
    /* The LWLock tranche ID. */
    lwlock_tranche_id: c_int,
    /* The general lock (protects everything except object pools). */
    lock: LWLock,
}

/* &control->segment_handles[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn control_segment_handles(control: *mut dsa_area_control, i: isize) -> *mut dsm_handle {
    (&raw mut (*control).segment_handles as *mut dsm_handle).wrapping_offset(i)
}

/* &control->segment_bins[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn control_segment_bins(control: *mut dsa_area_control, i: isize) -> *mut dsa_segment_index {
    (&raw mut (*control).segment_bins as *mut dsa_segment_index).wrapping_offset(i)
}

/* &control->pools[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn control_pools(control: *mut dsa_area_control, i: isize) -> *mut dsa_area_pool {
    (&raw mut (*control).pools as *mut dsa_area_pool).wrapping_offset(i)
}

/* Given a pointer to a pool, find a dsa_pointer. */
#[inline(always)]
unsafe fn DsaAreaPoolToDsaPointer(area: *mut dsa_area, p: *mut dsa_area_pool) -> dsa_pointer {
    DSA_MAKE_POINTER(
        0,
        (p as *mut c_char).offset_from((*area).control as *mut c_char) as dsa_pointer,
    )
}

/*
 * A dsa_segment_map is stored within the backend-private memory of each
 * individual backend.  It holds the base address of the segment within that
 * backend, plus the addresses of key objects within the segment.  Those
 * could instead be derived from the base address but it's handy to have them
 * around.
 */
#[repr(C)]
struct dsa_segment_map {
    segment: *mut dsm_segment,       /* DSM segment */
    mapped_address: *mut c_char,     /* Address at which segment is mapped */
    header: *mut dsa_segment_header, /* Header (same as mapped_address) */
    fpm: *mut FreePageManager,       /* Free page manager within segment. */
    pagemap: *mut dsa_pointer,       /* Page map within segment. */
}

/*
 * Per-backend state for a storage area.  Backends obtain one of these by
 * creating an area or attaching to an existing one using a handle.  Each
 * process that needs to use an area uses its own object to track where the
 * segments are mapped.
 */
#[repr(C)]
struct dsa_area {
    /* Pointer to the control object in shared memory. */
    control: *mut dsa_area_control,

    /*
     * All the mappings are owned by this.  The dsa_area itself is not
     * directly tracked by the ResourceOwner, but the effect is the same. NULL
     * if the attachment has session lifespan, i.e if dsa_pin_mapping() has
     * been called.
     */
    resowner: ResourceOwner,

    /*
     * This backend's array of segment maps, ordered by segment index
     * corresponding to control->segment_handles.  Some of the area's segments
     * may not be mapped in this backend yet, and some slots may have been
     * freed and need to be detached; these operations happen on demand.
     */
    segment_maps: [dsa_segment_map; DSA_MAX_SEGMENTS as usize],

    /* The highest segment index this backend has ever mapped. */
    high_segment_index: dsa_segment_index,

    /* The last observed freed_segment_counter. */
    freed_segment_counter: usize,
}

/* &area->segment_maps[i], without a bounds check, as in the C. */
#[inline(always)]
unsafe fn area_segment_maps(area: *mut dsa_area, i: isize) -> *mut dsa_segment_map {
    (&raw mut (*area).segment_maps as *mut dsa_segment_map).wrapping_offset(i)
}

/* #define DSA_SPAN_NOTHING_FREE	((uint16) -1) */
const DSA_SPAN_NOTHING_FREE: uint16 = -1i32 as uint16;
/* #define DSA_SUPERBLOCK_SIZE (DSA_PAGES_PER_SUPERBLOCK * FPM_PAGE_SIZE) */
const DSA_SUPERBLOCK_SIZE: c_int = DSA_PAGES_PER_SUPERBLOCK * FPM_PAGE_SIZE;

/* Given a pointer to a segment_map, obtain a segment index number. */
/* (segment_map_ptr - &area->segment_maps[0]), a ptrdiff_t */
#[inline(always)]
unsafe fn get_segment_index(area: *mut dsa_area, segment_map_ptr: *mut dsa_segment_map) -> isize {
    segment_map_ptr.offset_from(area_segment_maps(area, 0))
}

/* The opaque type of the header, which the exported functions take. */
type dsa_area_opaque = pg_sys::dsa_area;

/*
 * Create a new shared area in a new DSM segment.  Further DSM segments will
 * be allocated as required to extend the available space.
 *
 * We can't allocate a LWLock tranche_id within this function, because tranche
 * IDs are a scarce resource; there are only 64k available, using low numbers
 * when possible matters, and we have no provision for recycling them.  So,
 * we require the caller to provide one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_create_ext(
    tranche_id: c_int,
    init_segment_size: usize,
    max_segment_size: usize,
) -> *mut dsa_area_opaque {
    let segment: *mut dsm_segment;
    let area: *mut dsa_area;

    /*
     * Create the DSM segment that will hold the shared control object and the
     * first segment of usable space.
     */
    segment = dsm_create(init_segment_size, 0);

    /*
     * All segments backing this area are pinned, so that DSA can explicitly
     * control their lifetime (otherwise a newly created segment belonging to
     * this area might be freed when the only backend that happens to have it
     * mapped in ends, corrupting the area).
     */
    dsm_pin_segment(segment);

    /* Create a new DSA area with the control object in this segment. */
    area = create_internal(
        dsm_segment_address(segment),
        init_segment_size,
        tranche_id,
        dsm_segment_handle(segment),
        segment,
        init_segment_size,
        max_segment_size,
    );

    /* Clean up when the control segment detaches. */
    on_dsm_detach(
        segment,
        Some(dsa_on_dsm_detach_release_in_place),
        PointerGetDatum(dsm_segment_address(segment)),
    );

    area.cast()
}

/*
 * Create a new shared area in an existing shared memory space, which may be
 * either DSM or Postmaster-initialized memory.  DSM segments will be
 * allocated as required to extend the available space, though that can be
 * prevented with dsa_set_size_limit(area, size) using the same size provided
 * to dsa_create_in_place.
 *
 * Areas created in-place must eventually be released by the backend that
 * created them and all backends that attach to them.  This can be done
 * explicitly with dsa_release_in_place, or, in the special case that 'place'
 * happens to be in a pre-existing DSM segment, by passing in a pointer to the
 * segment so that a detach hook can be registered with the containing DSM
 * segment.
 *
 * See dsa_create() for a note about the tranche arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_create_in_place_ext(
    place: *mut c_void,
    size: usize,
    tranche_id: c_int,
    segment: *mut dsm_segment,
    init_segment_size: usize,
    max_segment_size: usize,
) -> *mut dsa_area_opaque {
    let area: *mut dsa_area;

    area = create_internal(
        place,
        size,
        tranche_id,
        DSM_HANDLE_INVALID,
        null_mut(),
        init_segment_size,
        max_segment_size,
    );

    /*
     * Clean up when the control segment detaches, if a containing DSM segment
     * was provided.
     */
    if !segment.is_null() {
        on_dsm_detach(
            segment,
            Some(dsa_on_dsm_detach_release_in_place),
            PointerGetDatum(place),
        );
    }

    area.cast()
}

/*
 * Obtain a handle that can be passed to other processes so that they can
 * attach to the given area.  Cannot be called for areas created with
 * dsa_create_in_place.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_get_handle(area: *mut dsa_area_opaque) -> dsa_handle {
    let area: *mut dsa_area = area.cast();

    Assert!((*(*area).control).handle != DSA_HANDLE_INVALID);
    (*(*area).control).handle
}

/*
 * Attach to an area given a handle generated (possibly in another process) by
 * dsa_get_handle.  The area must have been created with dsa_create (not
 * dsa_create_in_place).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_attach(handle: dsa_handle) -> *mut dsa_area_opaque {
    pg_func!(dsa_attach);
    let segment: *mut dsm_segment;
    let area: *mut dsa_area;

    /*
     * An area handle is really a DSM segment handle for the first segment, so
     * we go ahead and attach to that.
     */
    segment = dsm_attach(handle);
    if segment.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not attach to dynamic shared area")
        );
    }

    area = attach_internal(dsm_segment_address(segment), segment, handle);

    /* Clean up when the control segment detaches. */
    on_dsm_detach(
        segment,
        Some(dsa_on_dsm_detach_release_in_place),
        PointerGetDatum(dsm_segment_address(segment)),
    );

    area.cast()
}

/*
 * Returns whether the area with the given handle was already attached by the
 * current process.  The area must have been created with dsa_create (not
 * dsa_create_in_place).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_is_attached(handle: dsa_handle) -> bool {
    /*
     * An area handle is really a DSM segment handle for the first segment, so
     * we can just search for that.
     */
    !dsm_find_mapping(handle).is_null()
}

/*
 * Attach to an area that was created with dsa_create_in_place.  The caller
 * must somehow know the location in memory that was used when the area was
 * created, though it may be mapped at a different virtual address in this
 * process.
 *
 * See dsa_create_in_place for note about releasing in-place areas, and the
 * optional 'segment' argument which can be provided to allow automatic
 * release if the containing memory happens to be a DSM segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_attach_in_place(
    place: *mut c_void,
    segment: *mut dsm_segment,
) -> *mut dsa_area_opaque {
    let area: *mut dsa_area;

    area = attach_internal(place, null_mut(), DSA_HANDLE_INVALID);

    /*
     * Clean up when the control segment detaches, if a containing DSM segment
     * was provided.
     */
    if !segment.is_null() {
        on_dsm_detach(
            segment,
            Some(dsa_on_dsm_detach_release_in_place),
            PointerGetDatum(place),
        );
    }

    area.cast()
}

/*
 * Release a DSA area that was produced by dsa_create_in_place or
 * dsa_attach_in_place.  The 'segment' argument is ignored but provides an
 * interface suitable for on_dsm_detach, for the convenience of users who want
 * to create a DSA segment inside an existing DSM segment and have it
 * automatically released when the containing DSM segment is detached.
 * 'place' should be the address of the place where the area was created.
 *
 * This callback is automatically registered for the DSM segment containing
 * the control object of in-place areas when a segment is provided to
 * dsa_create_in_place or dsa_attach_in_place, and also for all areas created
 * with dsa_create.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_on_dsm_detach_release_in_place(
    _segment: *mut dsm_segment,
    place: Datum,
) {
    dsa_release_in_place(DatumGetPointer(place));
}

/*
 * Release a DSA area that was produced by dsa_create_in_place or
 * dsa_attach_in_place.  The 'code' argument is ignored but provides an
 * interface suitable for on_shmem_exit or before_shmem_exit, for the
 * convenience of users who want to create a DSA segment inside shared memory
 * other than a DSM segment and have it automatically release at backend exit.
 * 'place' should be the address of the place where the area was created.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_on_shmem_exit_release_in_place(_code: c_int, place: Datum) {
    dsa_release_in_place(DatumGetPointer(place));
}

/*
 * Release a DSA area that was produced by dsa_create_in_place or
 * dsa_attach_in_place.  It is preferable to use one of the 'dsa_on_XXX'
 * callbacks so that this is managed automatically, because failure to release
 * an area created in-place leaks its segments permanently.
 *
 * This is also called automatically for areas produced by dsa_create or
 * dsa_attach as an implementation detail.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_release_in_place(place: *mut c_void) {
    let control: *mut dsa_area_control = place as *mut dsa_area_control;
    let mut i: c_int;

    LWLockAcquire(&raw mut (*control).lock, LW_EXCLUSIVE);
    Assert!(
        (*control).segment_header.magic
            == ((DSA_SEGMENT_HEADER_MAGIC as uint32) ^ (*control).handle ^ 0)
    );
    Assert!((*control).refcnt > 0);
    (*control).refcnt = (*control).refcnt.wrapping_sub(1);
    if (*control).refcnt == 0 {
        i = 0;
        while i as dsa_segment_index <= (*control).high_segment_index {
            let handle: dsm_handle;

            handle = *control_segment_handles(control, i as isize);
            if handle != DSM_HANDLE_INVALID {
                dsm_unpin_segment(handle);
            }
            i += 1;
        }
    }
    LWLockRelease(&raw mut (*control).lock);
}

/*
 * Keep a DSA area attached until end of session or explicit detach.
 *
 * By default, areas are owned by the current resource owner, which means they
 * are detached automatically when that scope ends.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_pin_mapping(area: *mut dsa_area_opaque) {
    let area: *mut dsa_area = area.cast();
    let mut i: c_int;

    if !(*area).resowner.is_null() {
        (*area).resowner = null_mut();

        i = 0;
        while i as dsa_segment_index <= (*area).high_segment_index {
            if !(*area_segment_maps(area, i as isize)).segment.is_null() {
                dsm_pin_mapping((*area_segment_maps(area, i as isize)).segment);
            }
            i += 1;
        }
    }
}

/*
 * Allocate memory in this storage area.  The return value is a dsa_pointer
 * that can be passed to other processes, and converted to a local pointer
 * with dsa_get_address.  'flags' is a bitmap which should be constructed
 * from the following values:
 *
 * DSA_ALLOC_HUGE allows allocations >= 1GB.  Otherwise, such allocations
 * will result in an ERROR.
 *
 * DSA_ALLOC_NO_OOM causes this function to return InvalidDsaPointer when
 * no memory is available or a size limit established by dsa_set_size_limit
 * would be exceeded.  Otherwise, such allocations will result in an ERROR.
 *
 * DSA_ALLOC_ZERO causes the allocated memory to be zeroed.  Otherwise, the
 * contents of newly-allocated memory are indeterminate.
 *
 * These flags correspond to similarly named flags used by
 * MemoryContextAllocExtended().  See also the macros dsa_allocate and
 * dsa_allocate0 which expand to a call to this function with commonly used
 * flags.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_allocate_extended(
    area: *mut dsa_area_opaque,
    size: usize,
    flags: c_int,
) -> dsa_pointer {
    pg_func!(dsa_allocate_extended);
    let area: *mut dsa_area = area.cast();
    let size_class: uint16;
    let start_pointer: dsa_pointer;
    let mut segment_map: *mut dsa_segment_map;
    let result: dsa_pointer;

    Assert!(size > 0);

    /* Sanity check on huge individual allocation size. */
    if ((flags & DSA_ALLOC_HUGE) != 0 && !AllocHugeSizeIsValid(size))
        || ((flags & DSA_ALLOC_HUGE) == 0 && !AllocSizeIsValid(size))
    {
        elog!(ERROR, "invalid DSA memory alloc request size %zu", size);
    }

    /*
     * If bigger than the largest size class, just grab a run of pages from
     * the free page manager, instead of allocating an object from a pool.
     * There will still be a span, but it's a special class of span that
     * manages this whole allocation and simply gives all pages back to the
     * free page manager when dsa_free is called.
     */
    if size > size_class_at((DSA_NUM_SIZE_CLASSES - 1) as isize) as usize {
        let npages: usize = fpm_size_to_pages(size);
        let mut first_page: usize = 0;
        let span_pointer: dsa_pointer;
        let pool: *mut dsa_area_pool =
            control_pools((*area).control, DSA_SCLASS_SPAN_LARGE as isize);

        /* Obtain a span object. */
        span_pointer = alloc_object(area, DSA_SCLASS_BLOCK_OF_SPANS);
        if !DsaPointerIsValid(span_pointer) {
            /* Raise error unless asked not to. */
            if (flags & DSA_ALLOC_NO_OOM) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OUT_OF_MEMORY),
                    errmsg!("out of memory"),
                    errdetail!("Failed on DSA request of size %zu.", size)
                );
            }
            return InvalidDsaPointer;
        }

        LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);

        /* Find a segment from which to allocate. */
        segment_map = get_best_segment(area, npages);
        if segment_map.is_null() {
            segment_map = make_new_segment(area, npages);
        }
        if segment_map.is_null() {
            /* Can't make any more segments: game over. */
            LWLockRelease(DSA_AREA_LOCK(area));
            dsa_free(area.cast(), span_pointer);

            /* Raise error unless asked not to. */
            if (flags & DSA_ALLOC_NO_OOM) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OUT_OF_MEMORY),
                    errmsg!("out of memory"),
                    errdetail!("Failed on DSA request of size %zu.", size)
                );
            }
            return InvalidDsaPointer;
        }

        /*
         * Ask the free page manager for a run of pages.  This should always
         * succeed, since both get_best_segment and make_new_segment should
         * only return a non-NULL pointer if it actually contains enough
         * contiguous freespace.  If it does fail, something in our backend
         * private state is out of whack, so use FATAL to kill the process.
         */
        if !FreePageManagerGet((*segment_map).fpm, npages, &raw mut first_page) {
            elog!(FATAL, "dsa_allocate could not find %zu free pages", npages);
        }
        LWLockRelease(DSA_AREA_LOCK(area));

        start_pointer = DSA_MAKE_POINTER(
            get_segment_index(area, segment_map) as dsa_pointer,
            first_page.wrapping_mul(FPM_PAGE_SIZE as usize) as dsa_pointer,
        );

        /* Initialize span and pagemap. */
        LWLockAcquire(
            DSA_SCLASS_LOCK(area, DSA_SCLASS_SPAN_LARGE as isize),
            LW_EXCLUSIVE,
        );
        init_span(
            area,
            span_pointer,
            pool,
            start_pointer,
            npages,
            DSA_SCLASS_SPAN_LARGE as uint16,
        );
        *(*segment_map).pagemap.add(first_page) = span_pointer;
        LWLockRelease(DSA_SCLASS_LOCK(area, DSA_SCLASS_SPAN_LARGE as isize));

        /* Zero-initialize the memory if requested. */
        if (flags & DSA_ALLOC_ZERO) != 0 {
            memset(dsa_get_address(area.cast(), start_pointer), 0, size);
        }

        return start_pointer;
    }

    /* Map allocation to a size class. */
    if size < dsa_size_class_map.len() * DSA_SIZE_CLASS_MAP_QUANTUM as usize {
        let mapidx: c_int;

        /* For smaller sizes we have a lookup table... */
        mapidx = ((size
            .wrapping_add(DSA_SIZE_CLASS_MAP_QUANTUM as usize)
            .wrapping_sub(1)
            / DSA_SIZE_CLASS_MAP_QUANTUM as usize)
            .wrapping_sub(1)) as c_int;
        size_class = *dsa_size_class_map.as_ptr().wrapping_offset(mapidx as isize) as uint16;
    } else {
        let mut min: uint16;
        let mut max: uint16;

        /* ... and for the rest we search by binary chop. */
        min = dsa_size_class_map[dsa_size_class_map.len() - 1] as uint16;
        max = (DSA_NUM_SIZE_CLASSES - 1) as uint16;

        while min < max {
            let mid: uint16 = ((min as c_int + max as c_int) / 2) as uint16;
            let class_size: uint16 = size_class_at(mid as isize);

            if (class_size as usize) < size {
                min = (mid as c_int + 1) as uint16;
            } else {
                max = mid;
            }
        }

        size_class = min;
    }
    Assert!(size <= size_class_at(size_class as isize) as usize);
    Assert!(size_class == 0 || size > size_class_at(size_class as isize - 1) as usize);

    /* Attempt to allocate an object from the appropriate pool. */
    result = alloc_object(area, size_class as c_int);

    /* Check for failure to allocate. */
    if !DsaPointerIsValid(result) {
        /* Raise error unless asked not to. */
        if (flags & DSA_ALLOC_NO_OOM) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory"),
                errdetail!("Failed on DSA request of size %zu.", size)
            );
        }
        return InvalidDsaPointer;
    }

    /* Zero-initialize the memory if requested. */
    if (flags & DSA_ALLOC_ZERO) != 0 {
        memset(dsa_get_address(area.cast(), result), 0, size);
    }

    result
}

/*
 * Free memory obtained with dsa_allocate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_free(area: *mut dsa_area_opaque, dp: dsa_pointer) {
    pg_func!(dsa_free);
    let area: *mut dsa_area = area.cast();
    let segment_map: *mut dsa_segment_map;
    let pageno: c_int;
    let span_pointer: dsa_pointer;
    let span: *mut dsa_area_span;
    let superblock: *mut c_char;
    let object: *mut c_char;
    let size: usize;
    let size_class: c_int;

    /* Make sure we don't have a stale segment in the slot 'dp' refers to. */
    check_for_freed_segments(area);

    /* Locate the object, span and pool. */
    segment_map = get_segment_by_index(area, DSA_EXTRACT_SEGMENT_NUMBER(dp) as dsa_segment_index);
    pageno = (DSA_EXTRACT_OFFSET(dp) / FPM_PAGE_SIZE as dsa_pointer) as c_int;
    span_pointer = *(*segment_map).pagemap.wrapping_offset(pageno as isize);
    span = dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
    superblock = dsa_get_address(area.cast(), (*span).start) as *mut c_char;
    object = dsa_get_address(area.cast(), dp) as *mut c_char;
    size_class = (*span).size_class as c_int;
    size = size_class_at(size_class as isize) as usize;

    /*
     * Special case for large objects that live in a special span: we return
     * those pages directly to the free page manager and free the span.
     */
    if (*span).size_class as c_int == DSA_SCLASS_SPAN_LARGE {
        #[cfg(CLOBBER_FREED_MEMORY)]
        memset(
            object as *mut c_void,
            0x7f,
            (*span).npages.wrapping_mul(FPM_PAGE_SIZE as usize),
        );

        /* Give pages back to free page manager. */
        LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
        FreePageManagerPut(
            (*segment_map).fpm,
            (DSA_EXTRACT_OFFSET((*span).start) / FPM_PAGE_SIZE as dsa_pointer) as Size,
            (*span).npages,
        );

        /* Move segment to appropriate bin if necessary. */
        rebin_segment(area, segment_map);
        LWLockRelease(DSA_AREA_LOCK(area));

        /* Unlink span. */
        LWLockAcquire(
            DSA_SCLASS_LOCK(area, DSA_SCLASS_SPAN_LARGE as isize),
            LW_EXCLUSIVE,
        );
        unlink_span(area, span);
        LWLockRelease(DSA_SCLASS_LOCK(area, DSA_SCLASS_SPAN_LARGE as isize));
        /* Free the span object so it can be reused. */
        dsa_free(area.cast(), span_pointer);
        return;
    }

    #[cfg(CLOBBER_FREED_MEMORY)]
    memset(object as *mut c_void, 0x7f, size);

    LWLockAcquire(DSA_SCLASS_LOCK(area, size_class as isize), LW_EXCLUSIVE);

    /* Put the object on the span's freelist. */
    Assert!(object >= superblock);
    Assert!(object < superblock.wrapping_add(DSA_SUPERBLOCK_SIZE as usize));
    Assert!((object.offset_from(superblock) as usize) % size == 0);
    *NextFreeObjectIndex(object) = (*span).firstfree;
    (*span).firstfree = ((object.offset_from(superblock) as usize) / size) as uint16;
    (*span).nallocatable = (*span).nallocatable.wrapping_add(1);

    /*
     * See if the span needs to moved to a different fullness class, or be
     * freed so its pages can be given back to the segment.
     */
    if (*span).nallocatable == 1 && (*span).fclass as c_int == DSA_FULLNESS_CLASSES - 1 {
        /*
         * The block was completely full and is located in the
         * highest-numbered fullness class, which is never scanned for free
         * chunks.  We must move it to the next-lower fullness class.
         */
        unlink_span(area, span);
        add_span_to_fullness_class(area, span, span_pointer, DSA_FULLNESS_CLASSES - 2);

        /*
         * If this is the only span, and there is no active span, then we
         * should probably move this span to fullness class 1.  (Otherwise if
         * you allocate exactly all the objects in the only span, it moves to
         * class 3, then you free them all, it moves to 2, and then is given
         * back, leaving no active span).
         */
    } else if (*span).nallocatable == (*span).nmax
        && ((*span).fclass != 1 || (*span).prevspan != InvalidDsaPointer)
    {
        /*
         * This entire block is free, and it's not the active block for this
         * size class.  Return the memory to the free page manager. We don't
         * do this for the active block to prevent hysteresis: if we
         * repeatedly allocate and free the only chunk in the active block, it
         * will be very inefficient if we deallocate and reallocate the block
         * every time.
         */
        destroy_superblock(area, span_pointer);
    }

    LWLockRelease(DSA_SCLASS_LOCK(area, size_class as isize));
}

/*
 * Obtain a backend-local address for a dsa_pointer.  'dp' must point to
 * memory allocated by the given area (possibly in another process) that
 * hasn't yet been freed.  This may cause a segment to be mapped into the
 * current process if required, and may cause freed segments to be unmapped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_get_address(
    area: *mut dsa_area_opaque,
    dp: dsa_pointer,
) -> *mut c_void {
    pg_func!(dsa_get_address);
    let area: *mut dsa_area = area.cast();
    let index: dsa_segment_index;
    let offset: usize;

    /* Convert InvalidDsaPointer to NULL. */
    if !DsaPointerIsValid(dp) {
        return null_mut();
    }

    /* Process any requests to detach from freed segments. */
    check_for_freed_segments(area);

    /* Break the dsa_pointer into its components. */
    index = DSA_EXTRACT_SEGMENT_NUMBER(dp) as dsa_segment_index;
    offset = DSA_EXTRACT_OFFSET(dp) as usize;
    Assert!(index < DSA_MAX_SEGMENTS as dsa_segment_index);

    /* Check if we need to cause this segment to be mapped in. */
    if unlikely(
        (*area_segment_maps(area, index as isize))
            .mapped_address
            .is_null(),
    ) {
        /* Call for effect (we don't need the result). */
        get_segment_by_index(area, index);
    }

    (*area_segment_maps(area, index as isize))
        .mapped_address
        .wrapping_add(offset) as *mut c_void
}

/*
 * Pin this area, so that it will continue to exist even if all backends
 * detach from it.  In that case, the area can still be reattached to if a
 * handle has been recorded somewhere.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_pin(area: *mut dsa_area_opaque) {
    pg_func!(dsa_pin);
    let area: *mut dsa_area = area.cast();

    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    if (*(*area).control).pinned {
        LWLockRelease(DSA_AREA_LOCK(area));
        elog!(ERROR, "dsa_area already pinned");
    }
    (*(*area).control).pinned = true;
    (*(*area).control).refcnt = (*(*area).control).refcnt.wrapping_add(1);
    LWLockRelease(DSA_AREA_LOCK(area));
}

/*
 * Undo the effects of dsa_pin, so that the given area can be freed when no
 * backends are attached to it.  May be called only if dsa_pin has been
 * called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_unpin(area: *mut dsa_area_opaque) {
    pg_func!(dsa_unpin);
    let area: *mut dsa_area = area.cast();

    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    Assert!((*(*area).control).refcnt > 1);
    if !(*(*area).control).pinned {
        LWLockRelease(DSA_AREA_LOCK(area));
        elog!(ERROR, "dsa_area not pinned");
    }
    (*(*area).control).pinned = false;
    (*(*area).control).refcnt = (*(*area).control).refcnt.wrapping_sub(1);
    LWLockRelease(DSA_AREA_LOCK(area));
}

/*
 * Set the total size limit for this area.  This limit is checked whenever new
 * segments need to be allocated from the operating system.  If the new size
 * limit is already exceeded, this has no immediate effect.
 *
 * Note that the total virtual memory usage may be temporarily larger than
 * this limit when segments have been freed, but not yet detached by all
 * backends that have attached to them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_set_size_limit(area: *mut dsa_area_opaque, limit: usize) {
    let area: *mut dsa_area = area.cast();

    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    (*(*area).control).max_total_segment_size = limit;
    LWLockRelease(DSA_AREA_LOCK(area));
}

/* Return the total size of all active segments */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_get_total_size(area: *mut dsa_area_opaque) -> usize {
    let area: *mut dsa_area = area.cast();
    let size: usize;

    LWLockAcquire(DSA_AREA_LOCK(area), LW_SHARED);
    size = (*(*area).control).total_segment_size;
    LWLockRelease(DSA_AREA_LOCK(area));

    size
}

/*
 * Same as dsa_get_total_size(), but accepts a DSA handle.  The area must have
 * been created with dsa_create (not dsa_create_in_place).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_get_total_size_from_handle(handle: dsa_handle) -> usize {
    pg_func!(dsa_get_total_size_from_handle);
    let size: usize;
    let already_attached: bool;
    let segment: *mut dsm_segment;
    let control: *mut dsa_area_control;

    already_attached = dsa_is_attached(handle);
    if already_attached {
        segment = dsm_find_mapping(handle);
    } else {
        segment = dsm_attach(handle);
    }

    if segment.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not attach to dynamic shared area")
        );
    }

    control = dsm_segment_address(segment) as *mut dsa_area_control;

    LWLockAcquire(&raw mut (*control).lock, LW_SHARED);
    size = (*control).total_segment_size;
    LWLockRelease(&raw mut (*control).lock);

    if !already_attached {
        dsm_detach(segment);
    }

    size
}

/*
 * Aggressively free all spare memory in the hope of returning DSM segments to
 * the operating system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_trim(area: *mut dsa_area_opaque) {
    let area: *mut dsa_area = area.cast();
    let mut size_class: c_int;

    /*
     * Trim in reverse pool order so we get to the spans-of-spans last, just
     * in case any become entirely free while processing all the other pools.
     */
    size_class = DSA_NUM_SIZE_CLASSES as c_int - 1;
    while size_class >= 0 {
        let pool: *mut dsa_area_pool = control_pools((*area).control, size_class as isize);
        let mut span_pointer: dsa_pointer;

        if size_class == DSA_SCLASS_SPAN_LARGE {
            /* Large object frees give back segments aggressively already. */
            size_class -= 1;
            continue;
        }

        /*
         * Search fullness class 1 only.  That is where we expect to find an
         * entirely empty superblock (entirely empty superblocks in other
         * fullness classes are returned to the free page map by dsa_free).
         */
        LWLockAcquire(DSA_SCLASS_LOCK(area, size_class as isize), LW_EXCLUSIVE);
        span_pointer = (*pool).spans[1];
        while DsaPointerIsValid(span_pointer) {
            let span: *mut dsa_area_span =
                dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
            let next: dsa_pointer = (*span).nextspan;

            if (*span).nallocatable == (*span).nmax {
                destroy_superblock(area, span_pointer);
            }

            span_pointer = next;
        }
        LWLockRelease(DSA_SCLASS_LOCK(area, size_class as isize));
        size_class -= 1;
    }
}

/*
 * Print out debugging information about the internal state of the shared
 * memory area.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_dump(area: *mut dsa_area_opaque) {
    let area: *mut dsa_area = area.cast();
    let mut i: usize;
    let mut j: usize;

    /*
     * Note: This gives an inconsistent snapshot as it acquires and releases
     * individual locks as it goes...
     */

    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    check_for_freed_segments_locked(area);
    fprintf!(stderr, "dsa_area handle %x:\n", (*(*area).control).handle);
    fprintf!(
        stderr,
        "  max_total_segment_size: %zu\n",
        (*(*area).control).max_total_segment_size
    );
    fprintf!(
        stderr,
        "  total_segment_size: %zu\n",
        (*(*area).control).total_segment_size
    );
    fprintf!(stderr, "  refcnt: %d\n", (*(*area).control).refcnt);
    fprintf!(
        stderr,
        "  pinned: %c\n",
        if (*(*area).control).pinned {
            b't' as c_int
        } else {
            b'f' as c_int
        }
    );
    fprintf!(stderr, "  segment bins:\n");
    i = 0;
    while i < DSA_NUM_SEGMENT_BINS as usize {
        if *control_segment_bins((*area).control, i as isize) != DSA_SEGMENT_INDEX_NONE {
            let mut segment_index: dsa_segment_index;

            if i == 0 {
                fprintf!(
                    stderr,
                    "    segment bin %zu (no contiguous free pages):\n",
                    i
                );
            } else {
                fprintf!(
                    stderr,
                    "    segment bin %zu (at least %d contiguous pages free):\n",
                    i,
                    (1 as c_int) << (i - 1)
                );
            }
            segment_index = *control_segment_bins((*area).control, i as isize);
            while segment_index != DSA_SEGMENT_INDEX_NONE {
                let segment_map: *mut dsa_segment_map;

                segment_map = get_segment_by_index(area, segment_index);

                fprintf!(
                    stderr,
                    "      segment index %zu, usable_pages = %zu, contiguous_pages = %zu, mapped at %p\n",
                    segment_index,
                    (*(*segment_map).header).usable_pages,
                    fpm_largest((*segment_map).fpm),
                    (*segment_map).mapped_address
                );
                segment_index = (*(*segment_map).header).next;
            }
        }
        i += 1;
    }
    LWLockRelease(DSA_AREA_LOCK(area));

    fprintf!(stderr, "  pools:\n");
    i = 0;
    while i < DSA_NUM_SIZE_CLASSES {
        let mut found: bool = false;

        LWLockAcquire(DSA_SCLASS_LOCK(area, i as isize), LW_EXCLUSIVE);
        j = 0;
        while j < DSA_FULLNESS_CLASSES as usize {
            if DsaPointerIsValid(*pool_spans(
                control_pools((*area).control, i as isize),
                j as isize,
            )) {
                found = true;
            }
            j += 1;
        }
        if found {
            if i == DSA_SCLASS_BLOCK_OF_SPANS as usize {
                fprintf!(stderr, "    pool for blocks of span objects:\n");
            } else if i == DSA_SCLASS_SPAN_LARGE as usize {
                fprintf!(stderr, "    pool for large object spans:\n");
            } else {
                fprintf!(
                    stderr,
                    "    pool for size class %zu (object size %hu bytes):\n",
                    i,
                    size_class_at(i as isize) as c_uint
                );
            }
            j = 0;
            while j < DSA_FULLNESS_CLASSES as usize {
                if !DsaPointerIsValid(*pool_spans(
                    control_pools((*area).control, i as isize),
                    j as isize,
                )) {
                    fprintf!(stderr, "      fullness class %zu is empty\n", j);
                } else {
                    let mut span_pointer: dsa_pointer =
                        *pool_spans(control_pools((*area).control, i as isize), j as isize);

                    fprintf!(stderr, "      fullness class %zu:\n", j);
                    while DsaPointerIsValid(span_pointer) {
                        let span: *mut dsa_area_span;

                        span = dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
                        /* DSA_POINTER_FORMAT, pasted into the literal */
                        if SIZEOF_DSA_POINTER == 4 {
                            fprintf!(
                                stderr,
                                "        span descriptor at %08x, superblock at %08x, pages = %zu, objects free = %hu/%hu\n",
                                span_pointer as c_uint,
                                (*span).start as c_uint,
                                (*span).npages,
                                (*span).nallocatable as c_uint,
                                (*span).nmax as c_uint
                            );
                        } else {
                            /* a local, so that the cast is written for both widths of dsa_pointer */
                            let start: dsa_pointer = (*span).start;
                            fprintf!(
                                stderr,
                                "        span descriptor at %016llx, superblock at %016llx, pages = %zu, objects free = %hu/%hu\n",
                                span_pointer as u64,
                                start as u64,
                                (*span).npages,
                                (*span).nallocatable as c_uint,
                                (*span).nmax as c_uint
                            );
                        }
                        span_pointer = (*span).nextspan;
                    }
                }
                j += 1;
            }
        }
        LWLockRelease(DSA_SCLASS_LOCK(area, i as isize));
        i += 1;
    }
}

/*
 * Return the smallest size that you can successfully provide to
 * dsa_create_in_place.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_minimum_size() -> usize {
    let mut size: usize;
    let mut pages: c_int = 0;

    size = MAXALIGN(size_of::<dsa_area_control>()) + MAXALIGN(size_of::<FreePageManager>());

    /* Figure out how many pages we need, including the page map... */
    while ((size + FPM_PAGE_SIZE as usize - 1) / FPM_PAGE_SIZE as usize) > pages as usize {
        pages += 1;
        size += size_of::<dsa_pointer>();
    }

    (pages * FPM_PAGE_SIZE) as usize
}

/*
 * Workhorse function for dsa_create and dsa_create_in_place.
 */
unsafe fn create_internal(
    place: *mut c_void,
    size: usize,
    tranche_id: c_int,
    control_handle: dsm_handle,
    control_segment: *mut dsm_segment,
    init_segment_size: usize,
    max_segment_size: usize,
) -> *mut dsa_area {
    pg_func!(create_internal);
    let control: *mut dsa_area_control;
    let area: *mut dsa_area;
    let segment_map: *mut dsa_segment_map;
    let usable_pages: usize;
    let total_pages: usize;
    let mut metadata_bytes: usize;
    let mut i: c_int;

    /* Check the initial and maximum block sizes */
    Assert!(init_segment_size >= DSA_MIN_SEGMENT_SIZE);
    Assert!(max_segment_size >= init_segment_size);
    Assert!(max_segment_size <= DSA_MAX_SEGMENT_SIZE);

    /* Sanity check on the space we have to work in. */
    if size < dsa_minimum_size() {
        elog!(
            ERROR,
            "dsa_area space must be at least %zu, but %zu provided",
            dsa_minimum_size(),
            size
        );
    }

    /* Now figure out how much space is usable */
    total_pages = size / FPM_PAGE_SIZE as usize;
    metadata_bytes = MAXALIGN(size_of::<dsa_area_control>())
        .wrapping_add(MAXALIGN(size_of::<FreePageManager>()))
        .wrapping_add(total_pages.wrapping_mul(size_of::<dsa_pointer>()));
    /* Add padding up to next page boundary. */
    if metadata_bytes % FPM_PAGE_SIZE as usize != 0 {
        metadata_bytes = metadata_bytes
            .wrapping_add(FPM_PAGE_SIZE as usize - (metadata_bytes % FPM_PAGE_SIZE as usize));
    }
    Assert!(metadata_bytes <= size);
    usable_pages = size.wrapping_sub(metadata_bytes) / FPM_PAGE_SIZE as usize;

    /*
     * Initialize the dsa_area_control object located at the start of the
     * space.
     */
    control = place as *mut dsa_area_control;
    memset(place, 0, size_of::<dsa_area_control>());
    (*control).segment_header.magic = (DSA_SEGMENT_HEADER_MAGIC as uint32) ^ control_handle ^ 0;
    (*control).segment_header.next = DSA_SEGMENT_INDEX_NONE;
    (*control).segment_header.prev = DSA_SEGMENT_INDEX_NONE;
    (*control).segment_header.usable_pages = usable_pages;
    (*control).segment_header.freed = false;
    (*control).segment_header.size = size;
    (*control).handle = control_handle;
    (*control).init_segment_size = init_segment_size;
    (*control).max_segment_size = max_segment_size;
    (*control).max_total_segment_size = -1isize as usize;
    (*control).total_segment_size = size;
    (*control).segment_handles[0] = control_handle;
    i = 0;
    while i < DSA_NUM_SEGMENT_BINS {
        *control_segment_bins(control, i as isize) = DSA_SEGMENT_INDEX_NONE;
        i += 1;
    }
    (*control).refcnt = 1;
    (*control).lwlock_tranche_id = tranche_id;

    /*
     * Create the dsa_area object that this backend will use to access the
     * area.  Other backends will need to obtain their own dsa_area object by
     * attaching.
     */
    area = palloc_object::<dsa_area>();
    (*area).control = control;
    (*area).resowner = CurrentResourceOwner;
    memset(
        (&raw mut (*area).segment_maps).cast(),
        0,
        size_of::<dsa_segment_map>() * DSA_MAX_SEGMENTS as usize,
    );
    (*area).high_segment_index = 0;
    (*area).freed_segment_counter = 0;
    LWLockInitialize(&raw mut (*control).lock, (*control).lwlock_tranche_id);
    i = 0;
    while (i as usize) < DSA_NUM_SIZE_CLASSES {
        LWLockInitialize(
            DSA_SCLASS_LOCK(area, i as isize),
            (*control).lwlock_tranche_id,
        );
        i += 1;
    }

    /* Set up the segment map for this process's mapping. */
    segment_map = area_segment_maps(area, 0);
    (*segment_map).segment = control_segment;
    (*segment_map).mapped_address = place as *mut c_char;
    (*segment_map).header = place as *mut dsa_segment_header;
    (*segment_map).fpm = (*segment_map)
        .mapped_address
        .add(MAXALIGN(size_of::<dsa_area_control>()))
        as *mut FreePageManager;
    (*segment_map).pagemap = (*segment_map)
        .mapped_address
        .add(MAXALIGN(size_of::<dsa_area_control>()) + MAXALIGN(size_of::<FreePageManager>()))
        as *mut dsa_pointer;

    /* Set up the free page map. */
    FreePageManagerInitialize((*segment_map).fpm, (*segment_map).mapped_address);
    /* There can be 0 usable pages if size is dsa_minimum_size(). */

    if usable_pages > 0 {
        FreePageManagerPut(
            (*segment_map).fpm,
            metadata_bytes / FPM_PAGE_SIZE as usize,
            usable_pages,
        );
    }

    /* Put this segment into the appropriate bin. */
    *control_segment_bins(
        control,
        contiguous_pages_to_segment_bin(usable_pages) as isize,
    ) = 0;
    (*(*segment_map).header).bin = contiguous_pages_to_segment_bin(usable_pages);

    area
}

/*
 * Workhorse function for dsa_attach and dsa_attach_in_place.
 */
unsafe fn attach_internal(
    place: *mut c_void,
    segment: *mut dsm_segment,
    handle: dsa_handle,
) -> *mut dsa_area {
    pg_func!(attach_internal);
    let control: *mut dsa_area_control;
    let area: *mut dsa_area;
    let segment_map: *mut dsa_segment_map;

    control = place as *mut dsa_area_control;
    Assert!((*control).handle == handle);
    Assert!((*control).segment_handles[0] == handle);
    Assert!((*control).segment_header.magic == ((DSA_SEGMENT_HEADER_MAGIC as uint32) ^ handle ^ 0));

    /* Build the backend-local area object. */
    area = palloc_object::<dsa_area>();
    (*area).control = control;
    (*area).resowner = CurrentResourceOwner;
    memset(
        area_segment_maps(area, 0).cast(),
        0,
        size_of::<dsa_segment_map>() * DSA_MAX_SEGMENTS as usize,
    );
    (*area).high_segment_index = 0;

    /* Set up the segment map for this process's mapping. */
    segment_map = area_segment_maps(area, 0);
    (*segment_map).segment = segment; /* NULL for in-place */
    (*segment_map).mapped_address = place as *mut c_char;
    (*segment_map).header = (*segment_map).mapped_address as *mut dsa_segment_header;
    (*segment_map).fpm = (*segment_map)
        .mapped_address
        .add(MAXALIGN(size_of::<dsa_area_control>()))
        as *mut FreePageManager;
    (*segment_map).pagemap = (*segment_map)
        .mapped_address
        .add(MAXALIGN(size_of::<dsa_area_control>()) + MAXALIGN(size_of::<FreePageManager>()))
        as *mut dsa_pointer;

    /* Bump the reference count. */
    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    if (*control).refcnt == 0 {
        /* We can't attach to a DSA area that has already been destroyed. */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not attach to dynamic shared area")
        );
    }
    (*control).refcnt = (*control).refcnt.wrapping_add(1);
    (*area).freed_segment_counter = (*(*area).control).freed_segment_counter;
    LWLockRelease(DSA_AREA_LOCK(area));

    area
}

/*
 * Add a new span to fullness class 1 of the indicated pool.
 */
unsafe fn init_span(
    area: *mut dsa_area,
    span_pointer: dsa_pointer,
    pool: *mut dsa_area_pool,
    start: dsa_pointer,
    npages: usize,
    size_class: uint16,
) {
    let span: *mut dsa_area_span = dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
    let obsize: usize = size_class_at(size_class as isize) as usize;

    /*
     * The per-pool lock must be held because we manipulate the span list for
     * this pool.
     */
    Assert!(LWLockHeldByMe(DSA_SCLASS_LOCK(area, size_class as isize)));

    /* Push this span onto the front of the span list for fullness class 1. */
    if DsaPointerIsValid((*pool).spans[1]) {
        let head: *mut dsa_area_span =
            dsa_get_address(area.cast(), (*pool).spans[1]) as *mut dsa_area_span;

        (*head).prevspan = span_pointer;
    }
    (*span).pool = DsaAreaPoolToDsaPointer(area, pool);
    (*span).nextspan = (*pool).spans[1];
    (*span).prevspan = InvalidDsaPointer;
    (*pool).spans[1] = span_pointer;

    (*span).start = start;
    (*span).npages = npages;
    (*span).size_class = size_class;
    (*span).ninitialized = 0;
    if size_class as c_int == DSA_SCLASS_BLOCK_OF_SPANS {
        /*
         * A block-of-spans contains its own descriptor, so mark one object as
         * initialized and reduce the count of allocatable objects by one.
         * Doing this here has the side effect of also reducing nmax by one,
         * which is important to make sure we free this object at the correct
         * time.
         */
        (*span).ninitialized = 1;
        (*span).nallocatable = ((FPM_PAGE_SIZE as usize / obsize).wrapping_sub(1)) as uint16;
    } else if size_class as c_int != DSA_SCLASS_SPAN_LARGE {
        (*span).nallocatable = (DSA_SUPERBLOCK_SIZE as usize / obsize) as uint16;
    }
    (*span).firstfree = DSA_SPAN_NOTHING_FREE;
    (*span).nmax = (*span).nallocatable;
    (*span).fclass = 1;
}

/*
 * Transfer the first span in one fullness class to the head of another
 * fullness class.
 */
unsafe fn transfer_first_span(
    area: *mut dsa_area,
    pool: *mut dsa_area_pool,
    fromclass: c_int,
    toclass: c_int,
) -> bool {
    let span_pointer: dsa_pointer;
    let span: *mut dsa_area_span;
    let mut nextspan: *mut dsa_area_span;

    /* Can't do it if source list is empty. */
    span_pointer = *pool_spans(pool, fromclass as isize);
    if !DsaPointerIsValid(span_pointer) {
        return false;
    }

    /* Remove span from head of source list. */
    span = dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
    *pool_spans(pool, fromclass as isize) = (*span).nextspan;
    if DsaPointerIsValid((*span).nextspan) {
        nextspan = dsa_get_address(area.cast(), (*span).nextspan) as *mut dsa_area_span;
        (*nextspan).prevspan = InvalidDsaPointer;
    }

    /* Add span to head of target list. */
    (*span).nextspan = *pool_spans(pool, toclass as isize);
    *pool_spans(pool, toclass as isize) = span_pointer;
    if DsaPointerIsValid((*span).nextspan) {
        nextspan = dsa_get_address(area.cast(), (*span).nextspan) as *mut dsa_area_span;
        (*nextspan).prevspan = span_pointer;
    }
    (*span).fclass = toclass as uint16;

    true
}

/*
 * Allocate one object of the requested size class from the given area.
 */
#[inline]
unsafe fn alloc_object(area: *mut dsa_area, size_class: c_int) -> dsa_pointer {
    let pool: *mut dsa_area_pool = control_pools((*area).control, size_class as isize);
    let span: *mut dsa_area_span;
    let block: dsa_pointer;
    let result: dsa_pointer;
    let object: *mut c_char;
    let size: usize;

    /*
     * Even though ensure_active_superblock can in turn call alloc_object if
     * it needs to allocate a new span, that's always from a different pool,
     * and the order of lock acquisition is always the same, so it's OK that
     * we hold this lock for the duration of this function.
     */
    Assert!(!LWLockHeldByMe(DSA_SCLASS_LOCK(area, size_class as isize)));
    LWLockAcquire(DSA_SCLASS_LOCK(area, size_class as isize), LW_EXCLUSIVE);

    /*
     * If there's no active superblock, we must successfully obtain one or
     * fail the request.
     */
    if !DsaPointerIsValid((*pool).spans[1]) && !ensure_active_superblock(area, pool, size_class) {
        result = InvalidDsaPointer;
    } else {
        /*
         * There should be a block in fullness class 1 at this point, and it
         * should never be completely full.  Thus we can either pop an object
         * from the free list or, failing that, initialize a new object.
         */
        Assert!(DsaPointerIsValid((*pool).spans[1]));
        span = dsa_get_address(area.cast(), (*pool).spans[1]) as *mut dsa_area_span;
        Assert!((*span).nallocatable > 0);
        block = (*span).start;
        Assert!((size_class as usize) < DSA_NUM_SIZE_CLASSES);
        size = size_class_at(size_class as isize) as usize;
        if (*span).firstfree != DSA_SPAN_NOTHING_FREE {
            result =
                block.wrapping_add(((*span).firstfree as usize).wrapping_mul(size) as dsa_pointer);
            object = dsa_get_address(area.cast(), result) as *mut c_char;
            (*span).firstfree = *NextFreeObjectIndex(object);
        } else {
            result = block
                .wrapping_add(((*span).ninitialized as usize).wrapping_mul(size) as dsa_pointer);
            (*span).ninitialized = (*span).ninitialized.wrapping_add(1);
        }
        (*span).nallocatable = (*span).nallocatable.wrapping_sub(1);

        /* If it's now full, move it to the highest-numbered fullness class. */
        if (*span).nallocatable == 0 {
            transfer_first_span(area, pool, 1, DSA_FULLNESS_CLASSES - 1);
        }
    }

    Assert!(LWLockHeldByMe(DSA_SCLASS_LOCK(area, size_class as isize)));
    LWLockRelease(DSA_SCLASS_LOCK(area, size_class as isize));

    result
}

/*
 * Ensure an active (i.e. fullness class 1) superblock, unless all existing
 * superblocks are completely full and no more can be allocated.
 *
 * Fullness classes K of 0..N are loosely intended to represent blocks whose
 * utilization percentage is at least K/N, but we only enforce this rigorously
 * for the highest-numbered fullness class, which always contains exactly
 * those blocks that are completely full.  It's otherwise acceptable for a
 * block to be in a higher-numbered fullness class than the one to which it
 * logically belongs.  In addition, the active block, which is always the
 * first block in fullness class 1, is permitted to have a higher allocation
 * percentage than would normally be allowable for that fullness class; we
 * don't move it until it's completely full, and then it goes to the
 * highest-numbered fullness class.
 *
 * It might seem odd that the active block is the head of fullness class 1
 * rather than fullness class 0, but experience with other allocators has
 * shown that it's usually better to allocate from a block that's moderately
 * full rather than one that's nearly empty.  Insofar as is reasonably
 * possible, we want to avoid performing new allocations in a block that would
 * otherwise become empty soon.
 */
unsafe fn ensure_active_superblock(
    area: *mut dsa_area,
    pool: *mut dsa_area_pool,
    size_class: c_int,
) -> bool {
    pg_func!(ensure_active_superblock);
    let mut span_pointer: dsa_pointer = 0;
    let start_pointer: dsa_pointer;
    let obsize: usize = size_class_at(size_class as isize) as usize;
    let nmax: usize;
    let mut fclass: c_int;
    let mut npages: usize = 1;
    let mut first_page: usize = 0;
    let mut i: usize;
    let mut segment_map: *mut dsa_segment_map;

    Assert!(LWLockHeldByMe(DSA_SCLASS_LOCK(area, size_class as isize)));

    /*
     * Compute the number of objects that will fit in a block of this size
     * class.  Span-of-spans blocks are just a single page, and the first
     * object isn't available for use because it describes the block-of-spans
     * itself.
     */
    if size_class == DSA_SCLASS_BLOCK_OF_SPANS {
        nmax = (FPM_PAGE_SIZE as usize / obsize).wrapping_sub(1);
    } else {
        nmax = DSA_SUPERBLOCK_SIZE as usize / obsize;
    }

    /*
     * If fullness class 1 is empty, try to find a span to put in it by
     * scanning higher-numbered fullness classes (excluding the last one,
     * whose blocks are certain to all be completely full).
     */
    fclass = 2;
    while fclass < DSA_FULLNESS_CLASSES - 1 {
        span_pointer = *pool_spans(pool, fclass as isize);

        while DsaPointerIsValid(span_pointer) {
            let tfclass: c_int;
            let span: *mut dsa_area_span;
            let mut nextspan: *mut dsa_area_span;
            let prevspan: *mut dsa_area_span;
            let next_span_pointer: dsa_pointer;

            span = dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
            next_span_pointer = (*span).nextspan;

            /* Figure out what fullness class should contain this span. */
            tfclass = (nmax
                .wrapping_sub((*span).nallocatable as usize)
                .wrapping_mul((DSA_FULLNESS_CLASSES - 1) as usize)
                / nmax) as c_int;

            /* Look up next span. */
            if DsaPointerIsValid((*span).nextspan) {
                nextspan = dsa_get_address(area.cast(), (*span).nextspan) as *mut dsa_area_span;
            } else {
                nextspan = null_mut();
            }

            /*
             * If utilization has dropped enough that this now belongs in some
             * other fullness class, move it there.
             */
            if tfclass < fclass {
                /* Remove from the current fullness class list. */
                if *pool_spans(pool, fclass as isize) == span_pointer {
                    /* It was the head; remove it. */
                    Assert!(!DsaPointerIsValid((*span).prevspan));
                    *pool_spans(pool, fclass as isize) = (*span).nextspan;
                    if !nextspan.is_null() {
                        (*nextspan).prevspan = InvalidDsaPointer;
                    }
                } else {
                    /* It was not the head. */
                    Assert!(DsaPointerIsValid((*span).prevspan));
                    prevspan = dsa_get_address(area.cast(), (*span).prevspan) as *mut dsa_area_span;
                    (*prevspan).nextspan = (*span).nextspan;
                }
                if !nextspan.is_null() {
                    (*nextspan).prevspan = (*span).prevspan;
                }

                /* Push onto the head of the new fullness class list. */
                (*span).nextspan = *pool_spans(pool, tfclass as isize);
                *pool_spans(pool, tfclass as isize) = span_pointer;
                (*span).prevspan = InvalidDsaPointer;
                if DsaPointerIsValid((*span).nextspan) {
                    nextspan = dsa_get_address(area.cast(), (*span).nextspan) as *mut dsa_area_span;
                    (*nextspan).prevspan = span_pointer;
                }
                (*span).fclass = tfclass as uint16;
            }

            /* Advance to next span on list. */
            span_pointer = next_span_pointer;
        }

        /* Stop now if we found a suitable block. */
        if DsaPointerIsValid((*pool).spans[1]) {
            return true;
        }
        fclass += 1;
    }

    /*
     * If there are no blocks that properly belong in fullness class 1, pick
     * one from some other fullness class and move it there anyway, so that we
     * have an allocation target.  Our last choice is to transfer a block
     * that's almost empty (and might become completely empty soon if left
     * alone), but even that is better than failing, which is what we must do
     * if there are no blocks at all with freespace.
     */
    Assert!(!DsaPointerIsValid((*pool).spans[1]));
    fclass = 2;
    while fclass < DSA_FULLNESS_CLASSES - 1 {
        if transfer_first_span(area, pool, fclass, 1) {
            return true;
        }
        fclass += 1;
    }
    if !DsaPointerIsValid((*pool).spans[1]) && transfer_first_span(area, pool, 0, 1) {
        return true;
    }

    /*
     * We failed to find an existing span with free objects, so we need to
     * allocate a new superblock and construct a new span to manage it.
     *
     * First, get a dsa_area_span object to describe the new superblock block
     * ... unless this allocation is for a dsa_area_span object, in which case
     * that's surely not going to work.  We handle that case by storing the
     * span describing a block-of-spans inline.
     */
    if size_class != DSA_SCLASS_BLOCK_OF_SPANS {
        span_pointer = alloc_object(area, DSA_SCLASS_BLOCK_OF_SPANS);
        if !DsaPointerIsValid(span_pointer) {
            return false;
        }
        npages = DSA_PAGES_PER_SUPERBLOCK as usize;
    }

    /* Find or create a segment and allocate the superblock. */
    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    segment_map = get_best_segment(area, npages);
    if segment_map.is_null() {
        segment_map = make_new_segment(area, npages);
        if segment_map.is_null() {
            LWLockRelease(DSA_AREA_LOCK(area));
            return false;
        }
    }

    /*
     * This shouldn't happen: get_best_segment() or make_new_segment()
     * promised that we can successfully allocate npages.
     */
    if !FreePageManagerGet((*segment_map).fpm, npages, &raw mut first_page) {
        elog!(
            FATAL,
            "dsa_allocate could not find %zu free pages for superblock",
            npages
        );
    }
    LWLockRelease(DSA_AREA_LOCK(area));

    /* Compute the start of the superblock. */
    start_pointer = DSA_MAKE_POINTER(
        get_segment_index(area, segment_map) as dsa_pointer,
        first_page.wrapping_mul(FPM_PAGE_SIZE as usize) as dsa_pointer,
    );

    /*
     * If this is a block-of-spans, carve the descriptor right out of the
     * allocated space.
     */
    if size_class == DSA_SCLASS_BLOCK_OF_SPANS {
        /*
         * We have a pointer into the segment.  We need to build a dsa_pointer
         * from the segment index and offset into the segment.
         */
        span_pointer = start_pointer;
    }

    /* Initialize span and pagemap. */
    init_span(
        area,
        span_pointer,
        pool,
        start_pointer,
        npages,
        size_class as uint16,
    );
    i = 0;
    while i < npages {
        *(*segment_map).pagemap.add(first_page + i) = span_pointer;
        i += 1;
    }

    true
}

/*
 * Return the segment map corresponding to a given segment index, mapping the
 * segment in if necessary.  For internal segment book-keeping, this is called
 * with the area lock held.  It is also called by dsa_free and dsa_get_address
 * without any locking, relying on the fact they have a known live segment
 * index and they always call check_for_freed_segments to ensures that any
 * freed segment occupying the same slot is detached first.
 */
unsafe fn get_segment_by_index(
    area: *mut dsa_area,
    index: dsa_segment_index,
) -> *mut dsa_segment_map {
    pg_func!(get_segment_by_index);
    if unlikely(
        (*area_segment_maps(area, index as isize))
            .mapped_address
            .is_null(),
    ) {
        let handle: dsm_handle;
        let segment: *mut dsm_segment;
        let segment_map: *mut dsa_segment_map;
        let oldowner: ResourceOwner;

        /*
         * If we are reached by dsa_free or dsa_get_address, there must be at
         * least one object allocated in the referenced segment.  Otherwise,
         * their caller has a double-free or access-after-free bug, which we
         * have no hope of detecting.  So we know it's safe to access this
         * array slot without holding a lock; it won't change underneath us.
         * Furthermore, we know that we can see the latest contents of the
         * slot, as explained in check_for_freed_segments, which those
         * functions call before arriving here.
         */
        handle = *control_segment_handles((*area).control, index as isize);

        /* It's an error to try to access an unused slot. */
        if handle == DSM_HANDLE_INVALID {
            elog!(
                ERROR,
                "dsa_area could not attach to a segment that has been freed"
            );
        }

        oldowner = CurrentResourceOwner;
        CurrentResourceOwner = (*area).resowner;
        segment = dsm_attach(handle);
        CurrentResourceOwner = oldowner;
        if segment.is_null() {
            elog!(ERROR, "dsa_area could not attach to segment");
        }
        segment_map = area_segment_maps(area, index as isize);
        (*segment_map).segment = segment;
        (*segment_map).mapped_address = dsm_segment_address(segment) as *mut c_char;
        (*segment_map).header = (*segment_map).mapped_address as *mut dsa_segment_header;
        (*segment_map).fpm = (*segment_map)
            .mapped_address
            .add(MAXALIGN(size_of::<dsa_segment_header>()))
            as *mut FreePageManager;
        (*segment_map).pagemap = (*segment_map)
            .mapped_address
            .add(MAXALIGN(size_of::<dsa_segment_header>()) + MAXALIGN(size_of::<FreePageManager>()))
            as *mut dsa_pointer;

        /* Remember the highest index this backend has ever mapped. */
        if (*area).high_segment_index < index {
            (*area).high_segment_index = index;
        }

        Assert!(
            (*(*segment_map).header).magic as usize
                == ((DSA_SEGMENT_HEADER_MAGIC as uint32 ^ (*(*area).control).handle) as usize
                    ^ index)
        );
    }

    /*
     * Callers of dsa_get_address() and dsa_free() don't hold the area lock,
     * but it's a bug in the calling code and undefined behavior if the
     * address is not live (ie if the segment might possibly have been freed,
     * they're trying to use a dangling pointer).
     *
     * For dsa.c code that holds the area lock to manipulate segment_bins
     * lists, it would be a bug if we ever reach a freed segment here.  After
     * it's marked as freed, the only thing any backend should do with it is
     * unmap it, and it should always have done that in
     * check_for_freed_segments_locked() before arriving here to resolve an
     * index to a segment_map.
     *
     * Either way we can assert that we aren't returning a freed segment.
     */
    Assert!(!(*(*area_segment_maps(area, index as isize)).header).freed);

    area_segment_maps(area, index as isize)
}

/*
 * Return a superblock to the free page manager.  If the underlying segment
 * has become entirely free, then return it to the operating system.
 *
 * The appropriate pool lock must be held.
 */
unsafe fn destroy_superblock(area: *mut dsa_area, span_pointer: dsa_pointer) {
    pg_func!(destroy_superblock);
    let span: *mut dsa_area_span = dsa_get_address(area.cast(), span_pointer) as *mut dsa_area_span;
    let size_class: c_int = (*span).size_class as c_int;
    let segment_map: *mut dsa_segment_map;

    /* Remove it from its fullness class list. */
    unlink_span(area, span);

    /*
     * Note: Here we acquire the area lock while we already hold a per-pool
     * lock.  We never hold the area lock and then take a pool lock, or we
     * could deadlock.
     */
    LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
    check_for_freed_segments_locked(area);
    segment_map = get_segment_by_index(
        area,
        DSA_EXTRACT_SEGMENT_NUMBER((*span).start) as dsa_segment_index,
    );
    FreePageManagerPut(
        (*segment_map).fpm,
        (DSA_EXTRACT_OFFSET((*span).start) / FPM_PAGE_SIZE as dsa_pointer) as Size,
        (*span).npages,
    );
    /* Check if the segment is now entirely free. */
    if fpm_largest((*segment_map).fpm) == (*(*segment_map).header).usable_pages {
        let index: dsa_segment_index = get_segment_index(area, segment_map) as dsa_segment_index;

        /* If it's not the segment with extra control data, free it. */
        if index != 0 {
            /*
             * Give it back to the OS, and allow other backends to detect that
             * they need to detach.
             */
            unlink_segment(area, segment_map);
            (*(*segment_map).header).freed = true;
            Assert!((*(*area).control).total_segment_size >= (*(*segment_map).header).size);
            (*(*area).control).total_segment_size = (*(*area).control)
                .total_segment_size
                .wrapping_sub((*(*segment_map).header).size);
            dsm_unpin_segment(dsm_segment_handle((*segment_map).segment));
            dsm_detach((*segment_map).segment);
            *control_segment_handles((*area).control, index as isize) = DSM_HANDLE_INVALID;
            (*(*area).control).freed_segment_counter =
                (*(*area).control).freed_segment_counter.wrapping_add(1);
            (*segment_map).segment = null_mut();
            (*segment_map).header = null_mut();
            (*segment_map).mapped_address = null_mut();
        }
    }

    /* Move segment to appropriate bin if necessary. */
    if !(*segment_map).header.is_null() {
        rebin_segment(area, segment_map);
    }

    LWLockRelease(DSA_AREA_LOCK(area));

    /*
     * Span-of-spans blocks store the span which describes them within the
     * block itself, so freeing the storage implicitly frees the descriptor
     * also.  If this is a block of any other type, we need to separately free
     * the span object also.  This recursive call to dsa_free will acquire the
     * span pool's lock.  We can't deadlock because the acquisition order is
     * always some other pool and then the span pool.
     */
    if size_class != DSA_SCLASS_BLOCK_OF_SPANS {
        dsa_free(area.cast(), span_pointer);
    }
}

unsafe fn unlink_span(area: *mut dsa_area, span: *mut dsa_area_span) {
    if DsaPointerIsValid((*span).nextspan) {
        let next: *mut dsa_area_span =
            dsa_get_address(area.cast(), (*span).nextspan) as *mut dsa_area_span;

        (*next).prevspan = (*span).prevspan;
    }
    if DsaPointerIsValid((*span).prevspan) {
        let prev: *mut dsa_area_span =
            dsa_get_address(area.cast(), (*span).prevspan) as *mut dsa_area_span;

        (*prev).nextspan = (*span).nextspan;
    } else {
        let pool: *mut dsa_area_pool =
            dsa_get_address(area.cast(), (*span).pool) as *mut dsa_area_pool;

        *pool_spans(pool, (*span).fclass as isize) = (*span).nextspan;
    }
}

unsafe fn add_span_to_fullness_class(
    area: *mut dsa_area,
    span: *mut dsa_area_span,
    span_pointer: dsa_pointer,
    fclass: c_int,
) {
    let pool: *mut dsa_area_pool = dsa_get_address(area.cast(), (*span).pool) as *mut dsa_area_pool;

    if DsaPointerIsValid(*pool_spans(pool, fclass as isize)) {
        let head: *mut dsa_area_span =
            dsa_get_address(area.cast(), *pool_spans(pool, fclass as isize)) as *mut dsa_area_span;

        (*head).prevspan = span_pointer;
    }
    (*span).prevspan = InvalidDsaPointer;
    (*span).nextspan = *pool_spans(pool, fclass as isize);
    *pool_spans(pool, fclass as isize) = span_pointer;
    (*span).fclass = fclass as uint16;
}

/*
 * Detach from an area that was either created or attached to by this process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsa_detach(area: *mut dsa_area_opaque) {
    let area: *mut dsa_area = area.cast();
    let mut i: c_int;

    /* Detach from all segments. */
    i = 0;
    while i as dsa_segment_index <= (*area).high_segment_index {
        if !(*area_segment_maps(area, i as isize)).segment.is_null() {
            dsm_detach((*area_segment_maps(area, i as isize)).segment);
        }
        i += 1;
    }

    /*
     * Note that 'detaching' (= detaching from DSM segments) doesn't include
     * 'releasing' (= adjusting the reference count).  It would be nice to
     * combine these operations, but client code might never get around to
     * calling dsa_detach because of an error path, and a detach hook on any
     * particular segment is too late to detach other segments in the area
     * without risking a 'leak' warning in the non-error path.
     */

    /* Free the backend-local area object. */
    pfree(area as *mut c_void);
}

/*
 * Unlink a segment from the bin that contains it.
 */
unsafe fn unlink_segment(area: *mut dsa_area, segment_map: *mut dsa_segment_map) {
    if (*(*segment_map).header).prev != DSA_SEGMENT_INDEX_NONE {
        let prev: *mut dsa_segment_map;

        prev = get_segment_by_index(area, (*(*segment_map).header).prev);
        (*(*prev).header).next = (*(*segment_map).header).next;
    } else {
        Assert!(
            *control_segment_bins((*area).control, (*(*segment_map).header).bin as isize)
                == get_segment_index(area, segment_map) as dsa_segment_index
        );
        *control_segment_bins((*area).control, (*(*segment_map).header).bin as isize) =
            (*(*segment_map).header).next;
    }
    if (*(*segment_map).header).next != DSA_SEGMENT_INDEX_NONE {
        let next: *mut dsa_segment_map;

        next = get_segment_by_index(area, (*(*segment_map).header).next);
        (*(*next).header).prev = (*(*segment_map).header).prev;
    }
}

/*
 * Find a segment that could satisfy a request for 'npages' of contiguous
 * memory, or return NULL if none can be found.  This may involve attaching to
 * segments that weren't previously attached so that we can query their free
 * pages map.
 */
unsafe fn get_best_segment(area: *mut dsa_area, npages: usize) -> *mut dsa_segment_map {
    let mut bin: usize;

    Assert!(LWLockHeldByMe(DSA_AREA_LOCK(area)));
    check_for_freed_segments_locked(area);

    /*
     * Start searching from the first bin that *might* have enough contiguous
     * pages.
     */
    bin = contiguous_pages_to_segment_bin(npages);
    while bin < DSA_NUM_SEGMENT_BINS as usize {
        /*
         * The minimum contiguous size that any segment in this bin should
         * have.  We'll re-bin if we see segments with fewer.
         */
        /*
         * bin is never 0 here (npages is at least 1); were it 0, the shift
         * count would be SIZE_MAX, which the CPU takes modulo 64, as
         * wrapping_shl does.
         */
        let threshold: usize = 1_usize.wrapping_shl(bin.wrapping_sub(1) as u32);
        let mut segment_index: dsa_segment_index;

        /* Search this bin for a segment with enough contiguous space. */
        segment_index = *control_segment_bins((*area).control, bin as isize);
        while segment_index != DSA_SEGMENT_INDEX_NONE {
            let segment_map: *mut dsa_segment_map;
            let next_segment_index: dsa_segment_index;
            let contiguous_pages: usize;

            segment_map = get_segment_by_index(area, segment_index);
            next_segment_index = (*(*segment_map).header).next;
            contiguous_pages = fpm_largest((*segment_map).fpm);

            /* Not enough for the request, still enough for this bin. */
            if contiguous_pages >= threshold && contiguous_pages < npages {
                segment_index = next_segment_index;
                continue;
            }

            /* Re-bin it if it's no longer in the appropriate bin. */
            if contiguous_pages < threshold {
                rebin_segment(area, segment_map);

                /*
                 * But fall through to see if it's enough to satisfy this
                 * request anyway....
                 */
            }

            /* Check if we are done. */
            if contiguous_pages >= npages {
                return segment_map;
            }

            /* Continue searching the same bin. */
            segment_index = next_segment_index;
        }
        bin += 1;
    }

    /* Not found. */
    null_mut()
}

/*
 * Create a new segment that can handle at least requested_pages.  Returns
 * NULL if the requested total size limit or maximum allowed number of
 * segments would be exceeded.
 */
unsafe fn make_new_segment(area: *mut dsa_area, requested_pages: usize) -> *mut dsa_segment_map {
    pg_func!(make_new_segment);
    let mut new_index: dsa_segment_index;
    let mut metadata_bytes: usize;
    let mut total_size: usize;
    let total_pages: usize;
    let mut usable_pages: usize;
    let segment_map: *mut dsa_segment_map;
    let segment: *mut dsm_segment;
    let oldowner: ResourceOwner;

    Assert!(LWLockHeldByMe(DSA_AREA_LOCK(area)));

    /* Find a segment slot that is not in use (linearly for now). */
    new_index = 1;
    while new_index < DSA_MAX_SEGMENTS as dsa_segment_index {
        if *control_segment_handles((*area).control, new_index as isize) == DSM_HANDLE_INVALID {
            break;
        }
        new_index += 1;
    }
    if new_index == DSA_MAX_SEGMENTS as dsa_segment_index {
        return null_mut();
    }

    /*
     * If the total size limit is already exceeded, then we exit early and
     * avoid arithmetic wraparound in the unsigned expressions below.
     */
    if (*(*area).control).total_segment_size >= (*(*area).control).max_total_segment_size {
        return null_mut();
    }

    /*
     * The size should be at least as big as requested, and at least big
     * enough to follow a geometric series that approximately doubles the
     * total storage each time we create a new segment.  We use geometric
     * growth because the underlying DSM system isn't designed for large
     * numbers of segments (otherwise we might even consider just using one
     * DSM segment for each large allocation and for each superblock, and then
     * we wouldn't need to use FreePageManager).
     *
     * We decide on a total segment size first, so that we produce tidy
     * power-of-two sized segments.  This is a good property to have if we
     * move to huge pages in the future.  Then we work back to the number of
     * pages we can fit.
     */
    /*
     * The shift count reaches 64 from new_index 128 on; the C's shift is
     * then undefined, and the CPU takes the count modulo 64, as wrapping_shl
     * does.
     */
    total_size = (*(*area).control).init_segment_size.wrapping_mul(
        1_usize.wrapping_shl((new_index / DSA_NUM_SEGMENTS_AT_EACH_SIZE as usize) as u32),
    );
    /* Min(total_size, area->control->max_segment_size) */
    total_size = if total_size < (*(*area).control).max_segment_size {
        total_size
    } else {
        (*(*area).control).max_segment_size
    };
    /*
     * Min(total_size, area->control->max_total_segment_size -
     *				   area->control->total_segment_size)
     */
    total_size = if total_size
        < (*(*area).control)
            .max_total_segment_size
            .wrapping_sub((*(*area).control).total_segment_size)
    {
        total_size
    } else {
        (*(*area).control)
            .max_total_segment_size
            .wrapping_sub((*(*area).control).total_segment_size)
    };

    total_pages = total_size / FPM_PAGE_SIZE as usize;
    metadata_bytes = MAXALIGN(size_of::<dsa_segment_header>())
        .wrapping_add(MAXALIGN(size_of::<FreePageManager>()))
        .wrapping_add(size_of::<dsa_pointer>().wrapping_mul(total_pages));

    /* Add padding up to next page boundary. */
    if metadata_bytes % FPM_PAGE_SIZE as usize != 0 {
        metadata_bytes = metadata_bytes
            .wrapping_add(FPM_PAGE_SIZE as usize - (metadata_bytes % FPM_PAGE_SIZE as usize));
    }
    if total_size <= metadata_bytes {
        return null_mut();
    }
    usable_pages = (total_size - metadata_bytes) / FPM_PAGE_SIZE as usize;
    Assert!(
        metadata_bytes.wrapping_add(usable_pages.wrapping_mul(FPM_PAGE_SIZE as usize))
            <= total_size
    );

    /* See if that is enough... */
    if requested_pages > usable_pages {
        let total_requested_pages: usize; /* PG_USED_FOR_ASSERTS_ONLY */

        /*
         * We'll make an odd-sized segment, working forward from the requested
         * number of pages.
         */
        usable_pages = requested_pages;
        metadata_bytes = MAXALIGN(size_of::<dsa_segment_header>())
            .wrapping_add(MAXALIGN(size_of::<FreePageManager>()))
            .wrapping_add(usable_pages.wrapping_mul(size_of::<dsa_pointer>()));

        /*
         * We must also account for pagemap entries needed to cover the
         * metadata pages themselves.  The pagemap must track all pages in the
         * segment, including the pages occupied by metadata.
         *
         * This formula uses integer ceiling division to compute the exact
         * number of additional entries needed.  The divisor (FPM_PAGE_SIZE -
         * sizeof(dsa_pointer)) accounts for the fact that each metadata page
         * consumes one pagemap entry of sizeof(dsa_pointer) bytes, leaving
         * only (FPM_PAGE_SIZE - sizeof(dsa_pointer)) net bytes per metadata
         * page.
         */
        metadata_bytes = metadata_bytes.wrapping_add(
            (metadata_bytes
                .wrapping_add(FPM_PAGE_SIZE as usize - size_of::<dsa_pointer>())
                .wrapping_sub(1)
                / (FPM_PAGE_SIZE as usize - size_of::<dsa_pointer>()))
            .wrapping_mul(size_of::<dsa_pointer>()),
        );

        /* Add padding up to next page boundary. */
        if metadata_bytes % FPM_PAGE_SIZE as usize != 0 {
            metadata_bytes = metadata_bytes
                .wrapping_add(FPM_PAGE_SIZE as usize - (metadata_bytes % FPM_PAGE_SIZE as usize));
        }
        total_size = metadata_bytes.wrapping_add(usable_pages.wrapping_mul(FPM_PAGE_SIZE as usize));
        total_requested_pages = total_size / FPM_PAGE_SIZE as usize;

        /*
         * Verify that we allocated enough pagemap entries for metadata and
         * usable pages.  This reverse-engineers the new calculation of
         * "metadata_bytes" done based on the new "requested_pages" for an
         * odd-sized segment.
         */
        Assert!(
            metadata_bytes
                .wrapping_sub(MAXALIGN(size_of::<dsa_segment_header>()))
                .wrapping_sub(MAXALIGN(size_of::<FreePageManager>()))
                / size_of::<dsa_pointer>()
                >= total_requested_pages
        );

        /* Is that too large for dsa_pointer's addressing scheme? */
        if total_size > DSA_MAX_SEGMENT_SIZE {
            return null_mut();
        }

        /* Would that exceed the limit? */
        if total_size
            > (*(*area).control)
                .max_total_segment_size
                .wrapping_sub((*(*area).control).total_segment_size)
        {
            return null_mut();
        }
    }

    /* Create the segment. */
    oldowner = CurrentResourceOwner;
    CurrentResourceOwner = (*area).resowner;
    segment = dsm_create(total_size, 0);
    CurrentResourceOwner = oldowner;
    if segment.is_null() {
        return null_mut();
    }
    dsm_pin_segment(segment);

    /* Store the handle in shared memory to be found by index. */
    *control_segment_handles((*area).control, new_index as isize) = dsm_segment_handle(segment);
    /* Track the highest segment index in the history of the area. */
    if (*(*area).control).high_segment_index < new_index {
        (*(*area).control).high_segment_index = new_index;
    }
    /* Track the highest segment index this backend has ever mapped. */
    if (*area).high_segment_index < new_index {
        (*area).high_segment_index = new_index;
    }
    /* Track total size of all segments. */
    (*(*area).control).total_segment_size = (*(*area).control)
        .total_segment_size
        .wrapping_add(total_size);
    Assert!((*(*area).control).total_segment_size <= (*(*area).control).max_total_segment_size);

    /* Build a segment map for this segment in this backend. */
    segment_map = area_segment_maps(area, new_index as isize);
    (*segment_map).segment = segment;
    (*segment_map).mapped_address = dsm_segment_address(segment) as *mut c_char;
    (*segment_map).header = (*segment_map).mapped_address as *mut dsa_segment_header;
    (*segment_map).fpm = (*segment_map)
        .mapped_address
        .add(MAXALIGN(size_of::<dsa_segment_header>()))
        as *mut FreePageManager;
    (*segment_map).pagemap = (*segment_map)
        .mapped_address
        .add(MAXALIGN(size_of::<dsa_segment_header>()) + MAXALIGN(size_of::<FreePageManager>()))
        as *mut dsa_pointer;

    /* Set up the free page map. */
    FreePageManagerInitialize((*segment_map).fpm, (*segment_map).mapped_address);
    FreePageManagerPut(
        (*segment_map).fpm,
        metadata_bytes / FPM_PAGE_SIZE as usize,
        usable_pages,
    );

    /* Set up the segment header and put it in the appropriate bin. */
    (*(*segment_map).header).magic = (((DSA_SEGMENT_HEADER_MAGIC as uint32)
        ^ (*(*area).control).handle) as usize
        ^ new_index) as uint32;
    (*(*segment_map).header).usable_pages = usable_pages;
    (*(*segment_map).header).size = total_size;
    (*(*segment_map).header).bin = contiguous_pages_to_segment_bin(usable_pages);
    (*(*segment_map).header).prev = DSA_SEGMENT_INDEX_NONE;
    (*(*segment_map).header).next =
        *control_segment_bins((*area).control, (*(*segment_map).header).bin as isize);
    (*(*segment_map).header).freed = false;
    *control_segment_bins((*area).control, (*(*segment_map).header).bin as isize) = new_index;
    if (*(*segment_map).header).next != DSA_SEGMENT_INDEX_NONE {
        let next: *mut dsa_segment_map = get_segment_by_index(area, (*(*segment_map).header).next);

        Assert!((*(*next).header).bin == (*(*segment_map).header).bin);
        (*(*next).header).prev = new_index;
    }

    segment_map
}

/*
 * Check if any segments have been freed by destroy_superblock, so we can
 * detach from them in this backend.  This function is called by
 * dsa_get_address and dsa_free to make sure that a dsa_pointer they have
 * received can be resolved to the correct segment.
 *
 * The danger we want to defend against is that there could be an old segment
 * mapped into a given slot in this backend, and the dsa_pointer they have
 * might refer to some new segment in the same slot.  So those functions must
 * be sure to process all instructions to detach from a freed segment that had
 * been generated by the time this process received the dsa_pointer, before
 * they call get_segment_by_index.
 */
unsafe fn check_for_freed_segments(area: *mut dsa_area) {
    let freed_segment_counter: usize;

    /*
     * Any other process that has freed a segment has incremented
     * freed_segment_counter while holding an LWLock, and that must precede
     * any backend creating a new segment in the same slot while holding an
     * LWLock, and that must precede the creation of any dsa_pointer pointing
     * into the new segment which might reach us here, and the caller must
     * have sent the dsa_pointer to this process using appropriate memory
     * synchronization (some kind of locking or atomic primitive or system
     * call).  So all we need to do on the reading side is ask for the load of
     * freed_segment_counter to follow the caller's load of the dsa_pointer it
     * has, and we can be sure to detect any segments that had been freed as
     * of the time that the dsa_pointer reached this process.
     */
    pg_read_barrier();
    freed_segment_counter = (*(*area).control).freed_segment_counter;
    if unlikely((*area).freed_segment_counter != freed_segment_counter) {
        /* Check all currently mapped segments to find what's been freed. */
        LWLockAcquire(DSA_AREA_LOCK(area), LW_EXCLUSIVE);
        check_for_freed_segments_locked(area);
        LWLockRelease(DSA_AREA_LOCK(area));
    }
}

/*
 * Workhorse for check_for_freed_segments(), and also used directly in path
 * where the area lock is already held.  This should be called after acquiring
 * the lock but before looking up any segment by index number, to make sure we
 * unmap any stale segments that might have previously had the same index as a
 * current segment.
 */
unsafe fn check_for_freed_segments_locked(area: *mut dsa_area) {
    let freed_segment_counter: usize;
    let mut i: c_int;

    Assert!(LWLockHeldByMe(DSA_AREA_LOCK(area)));
    freed_segment_counter = (*(*area).control).freed_segment_counter;
    if unlikely((*area).freed_segment_counter != freed_segment_counter) {
        i = 0;
        while i as dsa_segment_index <= (*area).high_segment_index {
            if !(*area_segment_maps(area, i as isize)).header.is_null()
                && (*(*area_segment_maps(area, i as isize)).header).freed
            {
                dsm_detach((*area_segment_maps(area, i as isize)).segment);
                (*area_segment_maps(area, i as isize)).segment = null_mut();
                (*area_segment_maps(area, i as isize)).header = null_mut();
                (*area_segment_maps(area, i as isize)).mapped_address = null_mut();
            }
            i += 1;
        }
        (*area).freed_segment_counter = freed_segment_counter;
    }
}

/*
 * Re-bin segment if it's no longer in the appropriate bin.
 */
unsafe fn rebin_segment(area: *mut dsa_area, segment_map: *mut dsa_segment_map) {
    let new_bin: usize;
    let segment_index: dsa_segment_index;

    new_bin = contiguous_pages_to_segment_bin(fpm_largest((*segment_map).fpm));
    if (*(*segment_map).header).bin == new_bin {
        return;
    }

    /* Remove it from its current bin. */
    unlink_segment(area, segment_map);

    /* Push it onto the front of its new bin. */
    segment_index = get_segment_index(area, segment_map) as dsa_segment_index;
    (*(*segment_map).header).prev = DSA_SEGMENT_INDEX_NONE;
    (*(*segment_map).header).next = *control_segment_bins((*area).control, new_bin as isize);
    (*(*segment_map).header).bin = new_bin;
    *control_segment_bins((*area).control, new_bin as isize) = segment_index;
    if (*(*segment_map).header).next != DSA_SEGMENT_INDEX_NONE {
        let next: *mut dsa_segment_map;

        next = get_segment_by_index(area, (*(*segment_map).header).next);
        Assert!((*(*next).header).bin == new_bin);
        (*(*next).header).prev = segment_index;
    }
}
