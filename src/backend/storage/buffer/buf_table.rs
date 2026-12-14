/*-------------------------------------------------------------------------
 *
 * buf_table.rs
 *	  routines for mapping BufferTags to buffer indexes.
 *
 * Note: the routines in this file do no locking of their own.  The caller
 * must hold a suitable lock on the appropriate BufMappingLock, as specified
 * in the comments.  We can't do the locking inside these functions because
 * in most cases the caller needs to adjust the buffer header contents
 * before the lock is released (see notes in README).
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/buffer/buf_table.rs
 *
 * Ported from buf_table.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(BufTableHashCode(_));
pg_check_decl!(BufTableLookup(_, _));
pg_check_decl!(BufTableInsert(_, _, _));
pg_check_decl!(BufTableDelete(_, _));

unsafe extern "C" {
    /* utils/hash/dynahash.rs */
    fn pg_rs_hash_search_blob(
        hashp: *mut HTAB,
        keyPtr: *const c_void,
        hashvalue: uint32,
        action: HASHACTION,
        foundPtr: *mut bool,
    ) -> *mut c_void;
}

/* entry for buffer lookup hashtable */
#[repr(C)]
struct BufferLookupEnt {
    key: BufferTag, /* Tag of a disk page */
    id: c_int,      /* Associated buffer ID */
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<BufferLookupEnt>() == 24);
const _: () = assert!(offset_of!(BufferLookupEnt, key) == 0);
const _: () = assert!(offset_of!(BufferLookupEnt, id) == 20);

static mut SharedBufHash: *mut HTAB = null_mut();

/* static void BufTableShmemRequest(void *arg); */

#[unsafe(no_mangle)]
pub static BufTableShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(BufTableShmemRequest),
    /* no special initialization needed, the hash table will start empty */
    init_fn: None,
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* BufTableShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::BufTableShmemCallbacks,
            &raw const BufTableShmemCallbacks,
        ];
    }
};

/*
 * Register shmem hash table for mapping buffers.
 *		size is the desired hash table size (possibly more than NBuffers)
 */
/* (the C's definition omits `static`, but the earlier declaration has it) */
unsafe extern "C" fn BufTableShmemRequest(_arg: *mut c_void) {
    let size: c_int;

    /*
     * Request the shared buffer lookup hashtable.
     *
     * Since we can't tolerate running out of lookup table entries, we must be
     * sure to specify an adequate table size here.  The maximum steady-state
     * usage is of course NBuffers entries, but BufferAlloc() tries to insert
     * a new entry before deleting the old.  In principle this could be
     * happening in each partition concurrently, so we could need as many as
     * NBuffers + NUM_BUFFER_PARTITIONS entries.
     */
    size = NBuffers.wrapping_add(NUM_BUFFER_PARTITIONS);

    /*
     * The int size and NUM_BUFFER_PARTITIONS are converted to the int64
     * fields; the members the C's designators do not name are zero.
     */
    ShmemRequestHash!(
        name: c"Shared Buffer Lookup Table".as_ptr(),
        nelems: size as int64,
        ptr: &raw mut SharedBufHash,
        hash_info: HASHCTL {
            keysize: size_of::<BufferTag>(),
            entrysize: size_of::<BufferLookupEnt>(),
            num_partitions: NUM_BUFFER_PARTITIONS as int64,
            ..MaybeUninit::<HASHCTL>::zeroed().assume_init()
        },
        hash_flags: HASH_ELEM | HASH_BLOBS | HASH_PARTITION | HASH_FIXED_SIZE,
    );
}

/*
 * BufTableHashCode
 *		Compute the hash code associated with a BufferTag
 *
 * This must be passed to the lookup/insert/delete routines along with the
 * tag.  We do it like this because the callers need to know the hash code
 * in order to determine which buffer partition to lock, and we don't want
 * to do the hash computation twice (hash_any is a bit slow).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufTableHashCode(tagPtr: *mut BufferTag) -> uint32 {
    /*
     * PERF: 19.0 calls get_hash_value(SharedBufHash, tagPtr), which calls the
     * table's hash function through a pointer.  The table is created above
     * with HASH_BLOBS and a key that is not 4 bytes long, for which
     * hash_create() picks tag_hash(), and tag_hash() is
     * hash_bytes(key, keysize): called here directly, it gives the same
     * value.
     */
    const _: () = assert!(size_of::<BufferTag>() != size_of::<uint32>());
    hash_bytes(tagPtr as *const c_uchar, size_of::<BufferTag>() as c_int)
}

/*
 * BufTableLookup
 *		Lookup the given BufferTag; return buffer ID, or -1 if not found
 *
 * Caller must hold at least share lock on BufMappingLock for tag's partition
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufTableLookup(tagPtr: *mut BufferTag, hashcode: uint32) -> c_int {
    let result: *mut BufferLookupEnt;

    /*
     * PERF: hash_search_with_hash_value() for a table of HASH_BLOBS keys
     * (created above without HASH_COMPARE or HASH_KEYCOPY), which compares
     * and copies the key without calling memcmp() or memcpy()
     * (dynahash.rs); the same here and in BufTableInsert() and
     * BufTableDelete().
     */
    result = pg_rs_hash_search_blob(
        SharedBufHash,
        tagPtr as *const c_void,
        hashcode,
        HASH_FIND,
        null_mut(),
    ) as *mut BufferLookupEnt;

    if result.is_null() {
        return -1;
    }

    (*result).id
}

/*
 * BufTableInsert
 *		Insert a hashtable entry for given tag and buffer ID,
 *		unless an entry already exists for that tag
 *
 * Returns -1 on successful insertion.  If a conflicting entry exists
 * already, returns the buffer ID in that entry.
 *
 * Caller must hold exclusive lock on BufMappingLock for tag's partition
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufTableInsert(
    tagPtr: *mut BufferTag,
    hashcode: uint32,
    buf_id: c_int,
) -> c_int {
    let result: *mut BufferLookupEnt;
    let mut found: bool = false;

    Assert!(buf_id >= 0); /* -1 is reserved for not-in-table */
    Assert!((*tagPtr).blockNum != P_NEW); /* invalid tag */

    result = pg_rs_hash_search_blob(
        SharedBufHash,
        tagPtr as *const c_void,
        hashcode,
        HASH_ENTER,
        &raw mut found,
    ) as *mut BufferLookupEnt;

    if found {
        /* found something already in the table */
        return (*result).id;
    }

    (*result).id = buf_id;

    -1
}

/*
 * BufTableDelete
 *		Delete the hashtable entry for given tag (which must exist)
 *
 * Caller must hold exclusive lock on BufMappingLock for tag's partition
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufTableDelete(tagPtr: *mut BufferTag, hashcode: uint32) {
    pg_func!(BufTableDelete);
    let result: *mut BufferLookupEnt;

    result = pg_rs_hash_search_blob(
        SharedBufHash,
        tagPtr as *const c_void,
        hashcode,
        HASH_REMOVE,
        null_mut(),
    ) as *mut BufferLookupEnt;

    if result.is_null() {
        /* shouldn't happen */
        elog!(ERROR, "shared buffer hash table corrupted");
    }
}
