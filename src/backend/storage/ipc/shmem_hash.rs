/*-------------------------------------------------------------------------
 *
 * shmem_hash.rs
 *	  hash table implementation in shared memory
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * A shared memory hash table implementation on top of the named, fixed-size
 * shared memory areas managed by shmem.c.  Each hash table has its own free
 * list, so hash buckets can be reused when an item is deleted.
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/shmem_hash.rs
 *
 * Ported from shmem_hash.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(ShmemRequestHashWithOpts(_));
pg_check_decl!(shmem_hash_init(_, _));
pg_check_decl!(shmem_hash_attach(_, _));
pg_check_decl!(ShmemInitHash(_, _, _, _));
pg_check_decl!(shmem_hash_create(_, _, _, _, _, _, _));

/*
 * A very simple allocator used to carve out different parts of a hash table
 * from a previously allocated contiguous shared memory area.
 */
#[repr(C)]
struct shmem_hash_allocator {
    next: *mut c_char, /* start of free space in the area */
    end: *mut c_char,  /* end of the shmem area */
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<shmem_hash_allocator>() == 16);
const _: () = assert!(offset_of!(shmem_hash_allocator, next) == 0);
const _: () = assert!(offset_of!(shmem_hash_allocator, end) == 8);

/* static void *ShmemHashAlloc(Size size, void *alloc_arg); */

/*
 * ShmemRequestHash -- Request a shared memory hash table.
 *
 * Similar to ShmemRequestStruct(), but requests a hash table instead of an
 * opaque area.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemRequestHashWithOpts(options: *const ShmemHashOpts) {
    let options_copy: *mut ShmemHashOpts;

    Assert!(!(*options).name.is_null());

    options_copy =
        MemoryContextAlloc(TopMemoryContext, size_of::<ShmemHashOpts>()) as *mut ShmemHashOpts;
    memcpy(
        options_copy as *mut c_void,
        options as *const c_void,
        size_of::<ShmemHashOpts>() as _,
    );

    /* Set options for the fixed-size area holding the hash table */
    (*options_copy).base.name = (*options).name;
    /* (the Size result is converted to the ssize_t field) */
    (*options_copy).base.size =
        hash_estimate_size((*options_copy).nelems, (*options_copy).hash_info.entrysize) as isize;

    ShmemRequestInternal(&raw mut (*options_copy).base, SHMEM_KIND_HASH);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shmem_hash_init(
    location: *mut c_void,
    base_options: *mut ShmemStructOpts,
) {
    let options: *mut ShmemHashOpts = base_options as *mut ShmemHashOpts;
    let hash_flags: c_int = (*options).hash_flags;
    let htab: *mut HTAB;

    (*options).hash_info.hctl = location as *mut HASHHDR;
    /* (the ssize_t size is converted to the size_t parameter) */
    htab = shmem_hash_create(
        location,
        (*options).base.size as usize,
        false,
        (*options).name,
        (*options).nelems,
        &raw mut (*options).hash_info,
        hash_flags,
    );

    if !(*options).ptr.is_null() {
        *(*options).ptr = htab;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shmem_hash_attach(
    location: *mut c_void,
    base_options: *mut ShmemStructOpts,
) {
    let options: *mut ShmemHashOpts = base_options as *mut ShmemHashOpts;
    let mut hash_flags: c_int = (*options).hash_flags;
    let htab: *mut HTAB;

    /* attach to it rather than allocate and initialize new space */
    hash_flags |= HASH_ATTACH;
    (*options).hash_info.hctl = location as *mut HASHHDR;
    Assert!(!(*options).hash_info.hctl.is_null());
    /* (the ssize_t size is converted to the size_t parameter) */
    htab = shmem_hash_create(
        location,
        (*options).base.size as usize,
        true,
        (*options).name,
        (*options).nelems,
        &raw mut (*options).hash_info,
        hash_flags,
    );

    if !(*options).ptr.is_null() {
        *(*options).ptr = htab;
    }
}

/*
 * ShmemInitHash -- Create and initialize, or attach to, a
 *		shared memory hash table.
 *
 * We assume caller is doing some kind of synchronization
 * so that two processes don't try to create/initialize the same
 * table at once.  (In practice, all creations are done in the postmaster
 * process; child processes should always be attaching to existing tables.)
 *
 * nelems is the maximum number of hashtable entries.
 *
 * *infoP and hash_flags must specify at least the entry sizes and key
 * comparison semantics (see hash_create()).  Flag bits and values specific
 * to shared-memory hash tables are added here, except that callers may
 * choose to specify HASH_PARTITION.
 *
 * Note: This is a legacy interface, kept for backwards compatibility with
 * extensions.  Use ShmemRequestHash() in new code!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShmemInitHash(
    name: *const c_char, /* table string name for shmem index */
    nelems: int64,       /* size of the table */
    infoP: *mut HASHCTL, /* info about key and bucket size */
    hash_flags: c_int,   /* info about infoP */
) -> *mut HTAB {
    let mut found: bool = false;
    let size: usize;
    let location: *mut c_void;

    size = hash_estimate_size(nelems, (*infoP).entrysize);

    /*
     * Look it up in the shmem index or allocate.
     *
     * NOTE: The area is requested internally as SHMEM_KIND_STRUCT instead of
     * SHMEM_KIND_HASH.  That's correct because we do the hash table
     * initialization by calling shmem_hash_create() ourselves.  (We don't
     * expose the request kind to users; if we did, that would be confusing.)
     */
    location = ShmemInitStruct(name, size, &raw mut found);

    shmem_hash_create(location, size, found, name, nelems, infoP, hash_flags)
}

/*
 * Initialize or attach to a shared hash table in the given shmem region.
 *
 * This is exposed to allow InitShmemAllocator() to share the logic for
 * bootstrapping the ShmemIndex hash table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shmem_hash_create(
    location: *mut c_void,
    size: usize,
    found: bool,
    name: *const c_char,
    nelems: int64,
    infoP: *mut HASHCTL,
    mut hash_flags: c_int,
) -> *mut HTAB {
    let mut allocator: shmem_hash_allocator = shmem_hash_allocator {
        next: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */

    /*
     * Hash tables allocated in shared memory have a fixed directory and have
     * all elements allocated upfront.  We don't support growing because we'd
     * need to grow the underlying shmem region with it.
     *
     * The shared memory allocator must be specified too.
     */
    (*infoP).alloc = Some(ShmemHashAlloc);
    (*infoP).alloc_arg = null_mut();
    hash_flags |= HASH_SHARED_MEM | HASH_ALLOC | HASH_FIXED_SIZE;

    /*
     * if it already exists, attach to it rather than allocate and initialize
     * new space
     */
    if !found {
        allocator.next = location as *mut c_char;
        allocator.end = (location as *mut c_char).wrapping_add(size);
        (*infoP).alloc_arg = (&raw mut allocator).cast::<c_void>();
    } else {
        /* Pass location of hashtable header to hash_create */
        (*infoP).hctl = location as *mut HASHHDR;
        hash_flags |= HASH_ATTACH;
    }

    hash_create(name, nelems, infoP, hash_flags)
}

/*
 * ShmemHashAlloc -- alloc callback for shared memory hash tables
 *
 * Carve out the allocation from a pre-allocated region.  All shared memory
 * hash tables are initialized with HASH_FIXED_SIZE, so all the allocations
 * happen upfront during initialization and no locking is required.
 */
unsafe extern "C" fn ShmemHashAlloc(mut size: Size, alloc_arg: *mut c_void) -> *mut c_void {
    let allocator: *mut shmem_hash_allocator = alloc_arg as *mut shmem_hash_allocator;
    let result: *mut c_void;

    size = MAXALIGN(size);

    /* (the ptrdiff_t difference is converted to size_t for the comparison) */
    if (((*allocator).end as isize).wrapping_sub((*allocator).next as isize) as Size) < size {
        return null_mut();
    }
    result = (*allocator).next as *mut c_void;
    (*allocator).next = (*allocator).next.wrapping_add(size);

    result
}
