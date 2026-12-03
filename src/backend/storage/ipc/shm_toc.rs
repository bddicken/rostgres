/*-------------------------------------------------------------------------
 *
 * shm_toc.rs
 *	  shared memory segment table of contents
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/storage/ipc/shm_toc.rs
 *
 * Ported from shm_toc.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The C reads and writes the TOC's fields through `volatile shm_toc *vtoc`
 * in shm_toc_allocate, shm_toc_freespace and shm_toc_insert: each such
 * access is a read_volatile or a write_volatile here.  shm_toc_lookup reads
 * through the plain pointer, as the C does.
 *
 * struct shm_toc is only declared in storage/shm_toc.h; it is defined here,
 * shadowing the bindings' opaque type, and the exported functions take and
 * return pg_sys::shm_toc.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::*;

pg_check_decl!(shm_toc_create(_, _, _));
pg_check_decl!(shm_toc_attach(_, _));
pg_check_decl!(shm_toc_allocate(_, _));
pg_check_decl!(shm_toc_freespace(_));
pg_check_decl!(shm_toc_insert(_, _, _));
pg_check_decl!(shm_toc_lookup(_, _, _));
pg_check_decl!(shm_toc_estimate(_));

#[repr(C)]
struct shm_toc_entry {
    key: uint64,  /* Arbitrary identifier */
    offset: Size, /* Offset, in bytes, from TOC start */
}

#[repr(C)]
struct shm_toc {
    toc_magic: uint64,             /* Magic number identifying this TOC */
    toc_mutex: slock_t,            /* Spinlock for mutual exclusion */
    toc_total_bytes: Size,         /* Bytes managed by this TOC */
    toc_allocated_bytes: Size,     /* Bytes allocated of those managed */
    toc_nentry: uint32,            /* Number of entries in TOC */
    toc_entry: [shm_toc_entry; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* the layouts of the C's structs (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<shm_toc_entry>() == 16);
const _: () = assert!(offset_of!(shm_toc_entry, key) == 0);
const _: () = assert!(offset_of!(shm_toc_entry, offset) == 8);
const _: () = assert!(size_of::<shm_toc>() == 40);
const _: () = assert!(offset_of!(shm_toc, toc_magic) == 0);
const _: () = assert!(offset_of!(shm_toc, toc_mutex) == 8);
const _: () = assert!(offset_of!(shm_toc, toc_total_bytes) == 16);
const _: () = assert!(offset_of!(shm_toc, toc_allocated_bytes) == 24);
const _: () = assert!(offset_of!(shm_toc, toc_nentry) == 32);
const _: () = assert!(offset_of!(shm_toc, toc_entry) == 40);

/* the address of toc->toc_entry[i], without a bounds check, as the C indexes */
#[inline(always)]
unsafe fn toc_entry_at(toc: *mut shm_toc, i: Size) -> *mut shm_toc_entry {
    (&raw mut (*toc).toc_entry)
        .cast::<shm_toc_entry>()
        .wrapping_add(i)
}

/*
 * Initialize a region of shared memory with a table of contents.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_create(
    magic: uint64,
    address: *mut c_void,
    nbytes: Size,
) -> *mut pg_sys::shm_toc {
    let toc: *mut shm_toc = address as *mut shm_toc;

    Assert!(nbytes > offset_of!(shm_toc, toc_entry));
    (*toc).toc_magic = magic;
    SpinLockInit(&raw mut (*toc).toc_mutex);

    /*
     * The alignment code in shm_toc_allocate() assumes that the starting
     * value is buffer-aligned.
     */
    (*toc).toc_total_bytes = BUFFERALIGN_DOWN(nbytes);
    (*toc).toc_allocated_bytes = 0;
    (*toc).toc_nentry = 0;

    toc as *mut pg_sys::shm_toc
}

/*
 * Attach to an existing table of contents.  If the magic number found at
 * the target address doesn't match our expectations, return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_attach(
    magic: uint64,
    address: *mut c_void,
) -> *mut pg_sys::shm_toc {
    let toc: *mut shm_toc = address as *mut shm_toc;

    if (*toc).toc_magic != magic {
        return null_mut();
    }

    Assert!((*toc).toc_total_bytes >= (*toc).toc_allocated_bytes);
    Assert!((*toc).toc_total_bytes > offset_of!(shm_toc, toc_entry));

    toc as *mut pg_sys::shm_toc
}

/*
 * Allocate shared memory from a segment managed by a table of contents.
 *
 * This is not a full-blown allocator; there's no way to free memory.  It's
 * just a way of dividing a single physical shared memory segment into logical
 * chunks that may be used for different purposes.
 *
 * We allocate backwards from the end of the segment, so that the TOC entries
 * can grow forward from the start of the segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_allocate(
    toc: *mut pg_sys::shm_toc,
    mut nbytes: Size,
) -> *mut c_void {
    pg_func!(shm_toc_allocate);
    let toc: *mut shm_toc = toc as *mut shm_toc;
    let vtoc: *mut shm_toc = toc;
    let total_bytes: Size;
    let allocated_bytes: Size;
    let nentry: Size;
    let toc_bytes: Size;

    /*
     * Make sure request is well-aligned.  XXX: MAXALIGN is not enough,
     * because atomic ops might need a wider alignment.  We don't have a
     * proper definition for the minimum to make atomic ops safe, but
     * BUFFERALIGN ought to be enough.
     */
    nbytes = BUFFERALIGN(nbytes);

    SpinLockAcquire(&raw mut (*toc).toc_mutex);

    total_bytes = read_volatile(&raw const (*vtoc).toc_total_bytes);
    allocated_bytes = read_volatile(&raw const (*vtoc).toc_allocated_bytes);
    nentry = read_volatile(&raw const (*vtoc).toc_nentry) as Size;
    toc_bytes = offset_of!(shm_toc, toc_entry)
        .wrapping_add(nentry.wrapping_mul(size_of::<shm_toc_entry>()))
        .wrapping_add(allocated_bytes);

    /* Check for memory exhaustion and overflow. */
    if toc_bytes.wrapping_add(nbytes) > total_bytes || toc_bytes.wrapping_add(nbytes) < toc_bytes {
        SpinLockRelease(&raw mut (*toc).toc_mutex);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of shared memory")
        );
    }
    write_volatile(
        &raw mut (*vtoc).toc_allocated_bytes,
        read_volatile(&raw const (*vtoc).toc_allocated_bytes).wrapping_add(nbytes),
    );

    SpinLockRelease(&raw mut (*toc).toc_mutex);

    (toc as *mut c_char).wrapping_add(
        total_bytes
            .wrapping_sub(allocated_bytes)
            .wrapping_sub(nbytes),
    ) as *mut c_void
}

/*
 * Return the number of bytes that can still be allocated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_freespace(toc: *mut pg_sys::shm_toc) -> Size {
    let toc: *mut shm_toc = toc as *mut shm_toc;
    let vtoc: *mut shm_toc = toc;
    let total_bytes: Size;
    let allocated_bytes: Size;
    let nentry: Size;
    let toc_bytes: Size;

    SpinLockAcquire(&raw mut (*toc).toc_mutex);
    total_bytes = read_volatile(&raw const (*vtoc).toc_total_bytes);
    allocated_bytes = read_volatile(&raw const (*vtoc).toc_allocated_bytes);
    nentry = read_volatile(&raw const (*vtoc).toc_nentry) as Size;
    SpinLockRelease(&raw mut (*toc).toc_mutex);

    toc_bytes = offset_of!(shm_toc, toc_entry)
        .wrapping_add(nentry.wrapping_mul(size_of::<shm_toc_entry>()));
    Assert!(allocated_bytes.wrapping_add(BUFFERALIGN(toc_bytes)) <= total_bytes);
    total_bytes.wrapping_sub(allocated_bytes.wrapping_add(BUFFERALIGN(toc_bytes)))
}

/*
 * Insert a TOC entry.
 *
 * The idea here is that the process setting up the shared memory segment will
 * register the addresses of data structures within the segment using this
 * function.  Each data structure will be identified using a 64-bit key, which
 * is assumed to be a well-known or discoverable integer.  Other processes
 * accessing the shared memory segment can pass the same key to
 * shm_toc_lookup() to discover the addresses of those data structures.
 *
 * Since the shared memory segment may be mapped at different addresses within
 * different backends, we store relative rather than absolute pointers.
 *
 * This won't scale well to a large number of keys.  Hopefully, that isn't
 * necessary; if it proves to be, we might need to provide a more sophisticated
 * data structure here.  But the real idea here is just to give someone mapping
 * a dynamic shared memory the ability to find the bare minimum number of
 * pointers that they need to bootstrap.  If you're storing a lot of stuff in
 * the TOC, you're doing it wrong.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_insert(
    toc: *mut pg_sys::shm_toc,
    key: uint64,
    address: *mut c_void,
) {
    pg_func!(shm_toc_insert);
    let toc: *mut shm_toc = toc as *mut shm_toc;
    let vtoc: *mut shm_toc = toc;
    let total_bytes: Size;
    let allocated_bytes: Size;
    let nentry: Size;
    let toc_bytes: Size;
    let offset: Size;

    /* Relativize pointer. */
    Assert!(address > toc as *mut c_void);
    /* the ptrdiff_t difference, converted to Size by the assignment */
    offset = (address as isize).wrapping_sub(toc as isize) as Size;

    SpinLockAcquire(&raw mut (*toc).toc_mutex);

    total_bytes = read_volatile(&raw const (*vtoc).toc_total_bytes);
    allocated_bytes = read_volatile(&raw const (*vtoc).toc_allocated_bytes);
    nentry = read_volatile(&raw const (*vtoc).toc_nentry) as Size;

    if ASSERT_CHECKING {
        /* Verify no duplicate keys */
        let mut i: Size = 0;
        while i < nentry {
            Assert!(read_volatile(&raw const (*toc_entry_at(vtoc, i)).key) != key);
            i += 1;
        }
    }

    toc_bytes = offset_of!(shm_toc, toc_entry)
        .wrapping_add(nentry.wrapping_mul(size_of::<shm_toc_entry>()))
        .wrapping_add(allocated_bytes);

    /* Check for memory exhaustion and overflow. */
    if toc_bytes.wrapping_add(size_of::<shm_toc_entry>()) > total_bytes
        || toc_bytes.wrapping_add(size_of::<shm_toc_entry>()) < toc_bytes
        || nentry >= PG_UINT32_MAX as Size
    {
        SpinLockRelease(&raw mut (*toc).toc_mutex);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of shared memory")
        );
    }

    Assert!(offset < total_bytes);
    write_volatile(&raw mut (*toc_entry_at(vtoc, nentry)).key, key);
    write_volatile(&raw mut (*toc_entry_at(vtoc, nentry)).offset, offset);

    /*
     * By placing a write barrier after filling in the entry and before
     * updating the number of entries, we make it safe to read the TOC
     * unlocked.
     */
    pg_write_barrier();

    write_volatile(
        &raw mut (*vtoc).toc_nentry,
        read_volatile(&raw const (*vtoc).toc_nentry).wrapping_add(1),
    );

    SpinLockRelease(&raw mut (*toc).toc_mutex);
}

/*
 * Look up a TOC entry.
 *
 * If the key is not found, returns NULL if noError is true, otherwise
 * throws elog(ERROR).
 *
 * Unlike the other functions in this file, this operation acquires no lock;
 * it uses only barriers.  It probably wouldn't hurt concurrency very much even
 * if it did get a lock, but since it's reasonably likely that a group of
 * worker processes could each read a series of entries from the same TOC
 * right around the same time, there seems to be some value in avoiding it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_lookup(
    toc: *mut pg_sys::shm_toc,
    key: uint64,
    noError: bool,
) -> *mut c_void {
    pg_func!(shm_toc_lookup);
    let toc: *mut shm_toc = toc as *mut shm_toc;
    let nentry: uint32;
    let mut i: uint32;

    /*
     * Read the number of entries before we examine any entry.  We assume that
     * reading a uint32 is atomic.
     */
    nentry = (*toc).toc_nentry;
    pg_read_barrier();

    /* Now search for a matching entry. */
    i = 0;
    while i < nentry {
        if (*toc_entry_at(toc, i as Size)).key == key {
            return (toc as *mut c_char).wrapping_add((*toc_entry_at(toc, i as Size)).offset)
                as *mut c_void;
        }
        i += 1;
    }

    /* No matching entry was found. */
    if !noError {
        /* UINT64_FORMAT */
        elog!(
            ERROR,
            "could not find key %llu in shm TOC at %p",
            key,
            toc as *mut c_void
        );
    }
    null_mut()
}

/*
 * Estimate how much shared memory will be required to store a TOC and its
 * dependent data structures.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_toc_estimate(e: *mut shm_toc_estimator) -> Size {
    let mut sz: Size;

    sz = offset_of!(shm_toc, toc_entry);
    sz = add_size(
        sz,
        mul_size((*e).number_of_keys, size_of::<shm_toc_entry>()),
    );
    sz = add_size(sz, (*e).space_for_chunks);

    BUFFERALIGN(sz)
}
