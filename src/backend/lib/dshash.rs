/*-------------------------------------------------------------------------
 *
 * dshash.rs
 *	  Concurrent hash tables backed by dynamic shared memory areas.
 *
 * This is an open hashing hash table, with a linked list at each table
 * entry.  It supports dynamic resizing, as required to prevent the linked
 * lists from growing too long on average.  Currently, only growing is
 * supported: the hash table never becomes smaller.
 *
 * To deal with concurrency, it has a fixed size set of partitions, each of
 * which is independently locked.  Each bucket maps to a partition; so insert,
 * find and iterate operations normally only acquire one lock.  Therefore,
 * good concurrency is achieved whenever such operations don't collide at the
 * lock partition level.  However, when a resize operation begins, all
 * partition locks must be acquired simultaneously for a brief period.  This
 * is only expected to happen a small number of times until a stable size is
 * found, since growth is geometric.
 *
 * Future versions may support iterators and incremental resizing; for now
 * the implementation is minimalist.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/lib/dshash.rs
 *
 * Ported from dshash.c.
 *
 * dshash.h declares struct dshash_table and struct dshash_table_item without
 * defining them, so pg_sys has them as opaque types, and those are the types
 * in the signatures of the exported functions and in dshash_seq_status.  The
 * definitions below are private to this file, as they are in the C.  Each
 * exported function therefore starts by casting its hash_table argument to
 * the type defined here, and the fields of dshash_seq_status are cast where
 * they are used.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ops::{Shl, Shr};
use core::ptr::null_mut;

use pg_sys::libc::{CHAR_BIT, memcmp, memcpy, stderr, strcmp, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(dshash_create(_, _, _));
pg_check_decl!(dshash_attach(_, _, _, _));
pg_check_decl!(dshash_detach(_));
pg_check_decl!(dshash_destroy(_));
pg_check_decl!(dshash_get_hash_table_handle(_));
pg_check_decl!(dshash_find(_, _, _));
pg_check_decl!(dshash_find_or_insert_extended(_, _, _, _));
pg_check_decl!(dshash_delete_key(_, _));
pg_check_decl!(dshash_delete_entry(_, _));
pg_check_decl!(dshash_release_lock(_, _));
pg_check_decl!(dshash_memcmp(_, _, _, _));
pg_check_decl!(dshash_memhash(_, _, _));
pg_check_decl!(dshash_memcpy(_, _, _, _));
pg_check_decl!(dshash_strcmp(_, _, _, _));
pg_check_decl!(dshash_strhash(_, _, _));
pg_check_decl!(dshash_strcpy(_, _, _, _));
pg_check_decl!(dshash_seq_init(_, _, _));
pg_check_decl!(dshash_seq_next(_));
pg_check_decl!(dshash_seq_term(_));
pg_check_decl!(dshash_delete_current(_));
pg_check_decl!(dshash_dump(_));

/*
 * An item in the hash table.  This wraps the user's entry object in an
 * envelop that holds a pointer back to the bucket and a pointer to the next
 * item in the bucket.
 */
#[repr(C)]
struct dshash_table_item {
    /* The next item in the same bucket. */
    next: dsa_pointer,
    /* The hashed key, to avoid having to recompute it. */
    hash: dshash_hash,
    /* The user's entry object follows here.  See ENTRY_FROM_ITEM(item). */
}

/*
 * The number of partitions for locking purposes.  This is set to match
 * NUM_BUFFER_PARTITIONS for now, on the basis that whatever's good enough for
 * the buffer pool must be good enough for any other purpose.  This could
 * become a runtime parameter in future.
 */
const DSHASH_NUM_PARTITIONS_LOG2: c_int = 7;
const DSHASH_NUM_PARTITIONS: c_int = 1 << DSHASH_NUM_PARTITIONS_LOG2;

/* A magic value used to identify our hash tables. */
const DSHASH_MAGIC: c_int = 0x75ff6a20;

/*
 * Tracking information for each lock partition.  Initially, each partition
 * corresponds to one bucket, but each time the hash table grows, the buckets
 * covered by each partition split so the number of buckets covered doubles.
 *
 * We might want to add padding here so that each partition is on a different
 * cache line, but doing so would bloat this structure considerably.
 */
#[repr(C)]
struct dshash_partition {
    lock: LWLock, /* Protects all buckets in this partition. */
    count: usize, /* # of items in this partition's buckets */
}

/*
 * The head object for a hash table.  This will be stored in dynamic shared
 * memory.
 */
#[repr(C)]
struct dshash_table_control {
    handle: dshash_table_handle,
    magic: uint32,
    partitions: [dshash_partition; DSHASH_NUM_PARTITIONS as usize],
    lwlock_tranche_id: c_int,

    /*
     * The following members are written to only when ALL partitions locks are
     * held.  They can be read when any one partition lock is held.
     */

    /* Number of buckets expressed as power of 2 (8 = 256 buckets). */
    size_log2: usize,     /* log2(number of buckets) */
    buckets: dsa_pointer, /* current bucket array */
}

/*
 * Per-backend state for a dynamic hash table.
 */
#[repr(C)]
struct dshash_table {
    area: *mut dsa_area,                /* Backing dynamic shared memory area. */
    params: dshash_parameters,          /* Parameters. */
    arg: *mut c_void,                   /* User-supplied data pointer. */
    control: *mut dshash_table_control, /* Control object in DSM. */
    buckets: *mut dsa_pointer,          /* Current bucket pointers in DSM. */
    size_log2: usize,                   /* log2(number of buckets) */
}

/*
 * Not in the C.  A C macro computes in the type of its argument.  The macros
 * below that take a hash are applied to a dshash_hash everywhere except in
 * delete_item(), which keeps the hash in a size_t, so the functions standing
 * in for those macros are generic over these two types.  as_size_t() is the
 * conversion C applies when the result is used as an array subscript.
 */
trait HashWord: Copy + Shr<usize, Output = Self> {
    fn as_size_t(self) -> usize;
}

impl HashWord for dshash_hash {
    #[inline(always)]
    fn as_size_t(self) -> usize {
        self as usize
    }
}

impl HashWord for usize {
    #[inline(always)]
    fn as_size_t(self) -> usize {
        self
    }
}

/* Given a pointer to an item, find the entry (user data) it holds. */
#[inline(always)]
unsafe fn ENTRY_FROM_ITEM<T>(item: *mut T) -> *mut c_char {
    (item as *mut c_char).add(MAXALIGN(size_of::<dshash_table_item>()))
}

/* Given a pointer to an entry, find the item that holds it. */
#[inline(always)]
unsafe fn ITEM_FROM_ENTRY<T>(entry: *mut T) -> *mut dshash_table_item {
    (entry as *mut c_char).sub(MAXALIGN(size_of::<dshash_table_item>())) as *mut dshash_table_item
}

/* How many resize operations (bucket splits) have there been? */
#[inline(always)]
fn NUM_SPLITS(size_log2: usize) -> usize {
    size_log2.wrapping_sub(DSHASH_NUM_PARTITIONS_LOG2 as usize)
}

/* How many buckets are there in a given size? */
#[inline(always)]
fn NUM_BUCKETS(size_log2: usize) -> usize {
    1usize << size_log2
}

/* How many buckets are there in each partition at a given size? */
#[inline(always)]
fn BUCKETS_PER_PARTITION(size_log2: usize) -> usize {
    1usize << NUM_SPLITS(size_log2)
}

/* Max entries before we need to grow.  Half + quarter = 75% load factor. */
#[inline(always)]
unsafe fn MAX_COUNT_PER_PARTITION(hash_table: *mut dshash_table) -> usize {
    BUCKETS_PER_PARTITION((*hash_table).size_log2) / 2
        + BUCKETS_PER_PARTITION((*hash_table).size_log2) / 4
}

/* Choose partition based on the highest order bits of the hash. */
#[inline(always)]
fn PARTITION_FOR_HASH<H: HashWord>(hash: H) -> H {
    hash >> ((size_of::<dshash_hash>() * CHAR_BIT as usize) - DSHASH_NUM_PARTITIONS_LOG2 as usize)
}

/*
 * Find the bucket index for a given hash and table size.  Each time the table
 * doubles in size, the appropriate bucket for a given hash value doubles and
 * possibly adds one, depending on the newly revealed bit, so that all buckets
 * are split.
 */
#[inline(always)]
fn BUCKET_INDEX_FOR_HASH_AND_SIZE<H: HashWord>(hash: H, size_log2: usize) -> H {
    hash >> ((size_of::<dshash_hash>() * CHAR_BIT as usize).wrapping_sub(size_log2))
}

/* The index of the first bucket in a given partition. */
#[inline(always)]
fn BUCKET_INDEX_FOR_PARTITION<P: Shl<usize, Output = P>>(partition: P, size_log2: usize) -> P {
    partition << NUM_SPLITS(size_log2)
}

/* Choose partition based on bucket index. */
#[inline(always)]
fn PARTITION_FOR_BUCKET_INDEX<B: Shr<usize, Output = B>>(bucket_idx: B, size_log2: usize) -> B {
    bucket_idx >> NUM_SPLITS(size_log2)
}

/*
 * The head of the active bucket for a given hash value (lvalue).
 *
 * The C macro is an lvalue; this returns its address.  Where the C reads the
 * value the port dereferences, and where the C writes &BUCKET_FOR_HASH(...)
 * the port uses the result as it is.
 */
#[inline(always)]
unsafe fn BUCKET_FOR_HASH<H: HashWord>(hash_table: *mut dshash_table, hash: H) -> *mut dsa_pointer {
    (*hash_table)
        .buckets
        .add(BUCKET_INDEX_FOR_HASH_AND_SIZE(hash, (*hash_table).size_log2).as_size_t())
}

/*
 * The C subscripts the partitions array with a size_t in most callers and
 * with an int (always >= 0) in the sequential scan functions; the latter
 * pass their int converted to size_t.
 */
#[inline(always)]
unsafe fn PARTITION_LOCK(hash_table: *mut dshash_table, i: usize) -> *mut LWLock {
    &raw mut (*(&raw mut (*(*hash_table).control).partitions)
        .cast::<dshash_partition>()
        .add(i))
    .lock
}

#[inline(always)]
unsafe fn ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME(hash_table: *mut dshash_table) {
    Assert!(!LWLockAnyHeldByMe(
        &raw mut (*(*hash_table).control).partitions[0].lock,
        DSHASH_NUM_PARTITIONS,
        size_of::<dshash_partition>()
    ));
}

/*
 * Create a new hash table backed by the given dynamic shared area, with the
 * given parameters.  The returned object is allocated in backend-local memory
 * using the current MemoryContext.  'arg' will be passed through to the
 * compare, hash, and copy functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_create(
    area: *mut dsa_area,
    params: *const dshash_parameters,
    arg: *mut c_void,
) -> *mut pg_sys::dshash_table {
    pg_func!(dshash_create);
    let hash_table: *mut dshash_table;
    let control: dsa_pointer;

    /* Allocate the backend-local object representing the hash table. */
    hash_table = palloc_object::<dshash_table>();

    /* Allocate the control object in shared memory. */
    control = dsa_allocate(area, size_of::<dshash_table_control>());

    /* Set up the local and shared hash table structs. */
    (*hash_table).area = area;
    (*hash_table).params = *params;
    (*hash_table).arg = arg;
    (*hash_table).control = dsa_get_address(area, control).cast();
    (*(*hash_table).control).handle = control;
    (*(*hash_table).control).magic = DSHASH_MAGIC as uint32;
    (*(*hash_table).control).lwlock_tranche_id = (*params).tranche_id;

    /* Set up the array of lock partitions. */
    {
        let partitions: *mut dshash_partition =
            (&raw mut (*(*hash_table).control).partitions).cast::<dshash_partition>();
        let tranche_id: c_int = (*(*hash_table).control).lwlock_tranche_id;
        let mut i: c_int;

        i = 0;
        while i < DSHASH_NUM_PARTITIONS {
            LWLockInitialize(&raw mut (*partitions.offset(i as isize)).lock, tranche_id);
            (*partitions.offset(i as isize)).count = 0;
            i += 1;
        }
    }

    /*
     * Set up the initial array of buckets.  Our initial size is the same as
     * the number of partitions.
     */
    (*(*hash_table).control).size_log2 = DSHASH_NUM_PARTITIONS_LOG2 as usize;
    (*(*hash_table).control).buckets = dsa_allocate_extended(
        area,
        size_of::<dsa_pointer>() * DSHASH_NUM_PARTITIONS as usize,
        DSA_ALLOC_NO_OOM | DSA_ALLOC_ZERO,
    );
    if !DsaPointerIsValid((*(*hash_table).control).buckets) {
        dsa_free(area, control);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!(
                "Failed on DSA request of size %zu.",
                size_of::<dsa_pointer>() * DSHASH_NUM_PARTITIONS as usize
            )
        );
    }
    (*hash_table).buckets = dsa_get_address(area, (*(*hash_table).control).buckets).cast();
    (*hash_table).size_log2 = (*(*hash_table).control).size_log2;

    hash_table.cast()
}

/*
 * Attach to an existing hash table using a handle.  The returned object is
 * allocated in backend-local memory using the current MemoryContext.  'arg'
 * will be passed through to the compare and hash functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_attach(
    area: *mut dsa_area,
    params: *const dshash_parameters,
    handle: dshash_table_handle,
    arg: *mut c_void,
) -> *mut pg_sys::dshash_table {
    let hash_table: *mut dshash_table;
    let control: dsa_pointer;

    /* Allocate the backend-local object representing the hash table. */
    hash_table = palloc_object::<dshash_table>();

    /* Find the control object in shared memory. */
    control = handle;

    /* Set up the local hash table struct. */
    (*hash_table).area = area;
    (*hash_table).params = *params;
    (*hash_table).arg = arg;
    (*hash_table).control = dsa_get_address(area, control).cast();
    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);

    /*
     * These will later be set to the correct values by
     * ensure_valid_bucket_pointers(), at which time we'll be holding a
     * partition lock for interlocking against concurrent resizing.
     */
    (*hash_table).buckets = null_mut();
    (*hash_table).size_log2 = 0;

    hash_table.cast()
}

/*
 * Detach from a hash table.  This frees backend-local resources associated
 * with the hash table, but the hash table will continue to exist until it is
 * either explicitly destroyed (by a backend that is still attached to it), or
 * the area that backs it is returned to the operating system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_detach(hash_table: *mut pg_sys::dshash_table) {
    let hash_table: *mut dshash_table = hash_table.cast();

    ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME(hash_table);

    /* The hash table may have been destroyed.  Just free local memory. */
    pfree(hash_table.cast());
}

/*
 * Destroy a hash table, returning all memory to the area.  The caller must be
 * certain that no other backend will attempt to access the hash table before
 * calling this function.  Other backend must explicitly call dshash_detach to
 * free up backend-local memory associated with the hash table.  The backend
 * that calls dshash_destroy must not call dshash_detach.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_destroy(hash_table: *mut pg_sys::dshash_table) {
    let hash_table: *mut dshash_table = hash_table.cast();
    let size: usize;
    let mut i: usize;

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    ensure_valid_bucket_pointers(hash_table);

    /* Free all the entries. */
    size = NUM_BUCKETS((*hash_table).size_log2);
    i = 0;
    while i < size {
        let mut item_pointer: dsa_pointer = *(*hash_table).buckets.add(i);

        while DsaPointerIsValid(item_pointer) {
            let item: *mut dshash_table_item;
            let next_item_pointer: dsa_pointer;

            item = dsa_get_address((*hash_table).area, item_pointer).cast();
            next_item_pointer = (*item).next;
            dsa_free((*hash_table).area, item_pointer);
            item_pointer = next_item_pointer;
        }
        i += 1;
    }

    /*
     * Vandalize the control block to help catch programming errors where
     * other backends access the memory formerly occupied by this hash table.
     */
    (*(*hash_table).control).magic = 0;

    /* Free the active table and control object. */
    dsa_free((*hash_table).area, (*(*hash_table).control).buckets);
    dsa_free((*hash_table).area, (*(*hash_table).control).handle);

    pfree(hash_table.cast());
}

/*
 * Get a handle that can be used by other processes to attach to this hash
 * table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_get_hash_table_handle(
    hash_table: *mut pg_sys::dshash_table,
) -> dshash_table_handle {
    let hash_table: *mut dshash_table = hash_table.cast();

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);

    (*(*hash_table).control).handle
}

/*
 * Look up an entry, given a key.  Returns a pointer to an entry if one can be
 * found with the given key.  Returns NULL if the key is not found.  If a
 * non-NULL value is returned, the entry is locked and must be released by
 * calling dshash_release_lock.  If an error is raised before
 * dshash_release_lock is called, the lock will be released automatically, but
 * the caller must take care to ensure that the entry is not left corrupted.
 * The lock mode is either shared or exclusive depending on 'exclusive'.
 *
 * The caller must not hold a lock already.
 *
 * Note that the lock held is in fact an LWLock, so interrupts will be held on
 * return from this function, and not resumed until dshash_release_lock is
 * called.  It is a very good idea for the caller to release the lock quickly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_find(
    hash_table: *mut pg_sys::dshash_table,
    key: *const c_void,
    exclusive: bool,
) -> *mut c_void {
    let hash_table: *mut dshash_table = hash_table.cast();
    let hash: dshash_hash;
    let partition: usize;
    let item: *mut dshash_table_item;

    hash = hash_key(hash_table, key);
    partition = PARTITION_FOR_HASH(hash) as usize;

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME(hash_table);

    LWLockAcquire(
        PARTITION_LOCK(hash_table, partition),
        if exclusive { LW_EXCLUSIVE } else { LW_SHARED },
    );
    ensure_valid_bucket_pointers(hash_table);

    /* Search the active bucket. */
    item = find_in_bucket(hash_table, key, *BUCKET_FOR_HASH(hash_table, hash));

    if item.is_null() {
        /* Not found. */
        LWLockRelease(PARTITION_LOCK(hash_table, partition));
        return null_mut();
    } else {
        /* The caller will free the lock by calling dshash_release_lock. */
        return ENTRY_FROM_ITEM(item).cast();
    }
}

/*
 * Find an existing entry in a dshash_table, or insert a new one.
 *
 * DSHASH_INSERT_NO_OOM causes this function to return NULL when no memory is
 * available for the new entry. Otherwise, such allocations will result in
 * an ERROR.
 *
 * Any entry returned by this function is exclusively locked, and the caller
 * must release that lock using dshash_release_lock. Notes above dshash_find()
 * regarding locking and error handling equally apply here.
 *
 * On return, *found is set to true if an existing entry was found in the
 * hash table, and otherwise false.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_find_or_insert_extended(
    hash_table: *mut pg_sys::dshash_table,
    key: *const c_void,
    found: *mut bool,
    flags: c_int,
) -> *mut c_void {
    let hash_table: *mut dshash_table = hash_table.cast();
    let hash: dshash_hash;
    let partition_index: usize;
    let partition: *mut dshash_partition;
    let mut item: *mut dshash_table_item;

    hash = hash_key(hash_table, key);
    partition_index = PARTITION_FOR_HASH(hash) as usize;
    partition = (&raw mut (*(*hash_table).control).partitions)
        .cast::<dshash_partition>()
        .add(partition_index);

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME(hash_table);

    /*
     * The C has the label "restart" here and a "goto restart" below.  The
     * loop body runs from the label to the end of the if statement; the goto
     * is the "continue", and falling out of the if statement is the "break".
     */
    'restart: loop {
        LWLockAcquire(PARTITION_LOCK(hash_table, partition_index), LW_EXCLUSIVE);
        ensure_valid_bucket_pointers(hash_table);

        /* Search the active bucket. */
        item = find_in_bucket(hash_table, key, *BUCKET_FOR_HASH(hash_table, hash));

        if !item.is_null() {
            *found = true;
        } else {
            *found = false;

            /* Check if we are getting too full. */
            if (*partition).count > MAX_COUNT_PER_PARTITION(hash_table) {
                /*
                 * The load factor (= keys / buckets) for all buckets protected by
                 * this partition is > 0.75.  Presumably the same applies
                 * generally across the whole hash table (though we don't attempt
                 * to track that directly to avoid contention on some kind of
                 * central counter; we just assume that this partition is
                 * representative).  This is a good time to resize.
                 *
                 * Give up our existing lock first, because resizing needs to
                 * reacquire all the locks in the right order to avoid deadlocks.
                 */
                LWLockRelease(PARTITION_LOCK(hash_table, partition_index));
                if !resize(hash_table, (*hash_table).size_log2.wrapping_add(1), flags) {
                    Assert!((flags & DSHASH_INSERT_NO_OOM) != 0);
                    return null_mut();
                }

                continue 'restart;
            }

            /* Finally we can try to insert the new item. */
            item = insert_into_bucket(hash_table, key, BUCKET_FOR_HASH(hash_table, hash), flags);
            if item.is_null() {
                Assert!((flags & DSHASH_INSERT_NO_OOM) != 0);
                LWLockRelease(PARTITION_LOCK(hash_table, partition_index));
                return null_mut();
            }
            (*item).hash = hash;
            /* Adjust per-lock-partition counter for load factor knowledge. */
            (*partition).count = (*partition).count.wrapping_add(1);
        }

        break;
    }

    /* The caller must release the lock with dshash_release_lock. */
    ENTRY_FROM_ITEM(item).cast()
}

/*
 * Remove an entry by key.  Returns true if the key was found and the
 * corresponding entry was removed.
 *
 * To delete an entry that you already have a pointer to, see
 * dshash_delete_entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_delete_key(
    hash_table: *mut pg_sys::dshash_table,
    key: *const c_void,
) -> bool {
    let hash_table: *mut dshash_table = hash_table.cast();
    let hash: dshash_hash;
    let partition: usize;
    let found: bool;

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME(hash_table);

    hash = hash_key(hash_table, key);
    partition = PARTITION_FOR_HASH(hash) as usize;

    LWLockAcquire(PARTITION_LOCK(hash_table, partition), LW_EXCLUSIVE);
    ensure_valid_bucket_pointers(hash_table);

    if delete_key_from_bucket(hash_table, key, BUCKET_FOR_HASH(hash_table, hash)) {
        Assert!(
            (*(&raw mut (*(*hash_table).control).partitions)
                .cast::<dshash_partition>()
                .add(partition))
            .count
                > 0
        );
        found = true;
        (*(&raw mut (*(*hash_table).control).partitions)
            .cast::<dshash_partition>()
            .add(partition))
        .count = (*(&raw mut (*(*hash_table).control).partitions)
            .cast::<dshash_partition>()
            .add(partition))
        .count
        .wrapping_sub(1);
    } else {
        found = false;
    }

    LWLockRelease(PARTITION_LOCK(hash_table, partition));

    found
}

/*
 * Remove an entry.  The entry must already be exclusively locked, and must
 * have been obtained by dshash_find or dshash_find_or_insert.  Note that this
 * function releases the lock just like dshash_release_lock.
 *
 * To delete an entry by key, see dshash_delete_key.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_delete_entry(
    hash_table: *mut pg_sys::dshash_table,
    entry: *mut c_void,
) {
    let hash_table: *mut dshash_table = hash_table.cast();
    let item: *mut dshash_table_item = ITEM_FROM_ENTRY(entry);
    let partition: usize = PARTITION_FOR_HASH((*item).hash) as usize;

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    Assert!(LWLockHeldByMeInMode(
        PARTITION_LOCK(hash_table, partition),
        LW_EXCLUSIVE
    ));

    delete_item(hash_table, item);
    LWLockRelease(PARTITION_LOCK(hash_table, partition));
}

/*
 * Unlock an entry which was locked by dshash_find or dshash_find_or_insert.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_release_lock(
    hash_table: *mut pg_sys::dshash_table,
    entry: *mut c_void,
) {
    let hash_table: *mut dshash_table = hash_table.cast();
    let item: *mut dshash_table_item = ITEM_FROM_ENTRY(entry);
    let partition_index: usize = PARTITION_FOR_HASH((*item).hash) as usize;

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);

    LWLockRelease(PARTITION_LOCK(hash_table, partition_index));
}

/*
 * A compare function that forwards to memcmp.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dshash_memcmp(
    a: *const c_void,
    b: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> c_int {
    memcmp(a, b, size)
}

/*
 * A hash function that forwards to tag_hash.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dshash_memhash(
    v: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> dshash_hash {
    tag_hash(v, size)
}

/*
 * A copy function that forwards to memcpy.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dshash_memcpy(
    dest: *mut c_void,
    src: *const c_void,
    size: usize,
    arg: *mut c_void,
) {
    let _ = memcpy(dest, src, size);
}

/*
 * A compare function that forwards to strcmp.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dshash_strcmp(
    a: *const c_void,
    b: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> c_int {
    Assert!(strlen(a as *const c_char) < size);
    Assert!(strlen(b as *const c_char) < size);

    strcmp(a as *const c_char, b as *const c_char)
}

/*
 * A hash function that forwards to string_hash.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dshash_strhash(
    v: *const c_void,
    size: usize,
    arg: *mut c_void,
) -> dshash_hash {
    Assert!(strlen(v as *const c_char) < size);

    string_hash((v as *const c_char).cast(), size)
}

/*
 * A copy function that forwards to strcpy.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dshash_strcpy(
    dest: *mut c_void,
    src: *const c_void,
    size: usize,
    arg: *mut c_void,
) {
    Assert!(strlen(src as *const c_char) < size);

    let _ = strcpy(dest as *mut c_char, src as *const c_char);
}

/*
 * Sequentially scan through dshash table and return all the elements one by
 * one, return NULL when all elements have been returned.
 *
 * dshash_seq_term needs to be called when a scan finished.  The caller may
 * delete returned elements midst of a scan by using dshash_delete_current()
 * if exclusive = true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_seq_init(
    status: *mut dshash_seq_status,
    hash_table: *mut pg_sys::dshash_table,
    exclusive: bool,
) {
    (*status).hash_table = hash_table;
    (*status).curbucket = 0;
    (*status).nbuckets = 0;
    (*status).curitem = null_mut();
    (*status).pnextitem = InvalidDsaPointer;
    (*status).curpartition = -1;
    (*status).exclusive = exclusive;
}

/*
 * Returns the next element.
 *
 * Returned elements are locked and the caller may not release the lock. It is
 * released by future calls to dshash_seq_next() or dshash_seq_term().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_seq_next(status: *mut dshash_seq_status) -> *mut c_void {
    let mut next_item_pointer: dsa_pointer;

    /*
     * Not yet holding any partition locks. Need to determine the size of the
     * hash table, it could have been resized since we were looking last.
     * Since we iterate in partition order, we can start by unconditionally
     * lock partition 0.
     *
     * Once we hold the lock, no resizing can happen until the scan ends. So
     * we don't need to repeatedly call ensure_valid_bucket_pointers().
     */
    if (*status).curpartition == -1 {
        Assert!((*status).curbucket == 0);
        ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME((*status).hash_table.cast());

        (*status).curpartition = 0;

        LWLockAcquire(
            PARTITION_LOCK((*status).hash_table.cast(), (*status).curpartition as usize),
            if (*status).exclusive {
                LW_EXCLUSIVE
            } else {
                LW_SHARED
            },
        );

        ensure_valid_bucket_pointers((*status).hash_table.cast());

        (*status).nbuckets =
            NUM_BUCKETS((*(*(*status).hash_table.cast::<dshash_table>()).control).size_log2)
                as c_int;
        next_item_pointer = *(*(*status).hash_table.cast::<dshash_table>())
            .buckets
            .offset((*status).curbucket as isize);
    } else {
        next_item_pointer = (*status).pnextitem;
    }

    Assert!(LWLockHeldByMeInMode(
        PARTITION_LOCK((*status).hash_table.cast(), (*status).curpartition as usize),
        if (*status).exclusive {
            LW_EXCLUSIVE
        } else {
            LW_SHARED
        }
    ));

    /* Move to the next bucket if we finished the current bucket */
    while !DsaPointerIsValid(next_item_pointer) {
        let next_partition: c_int;

        (*status).curbucket = (*status).curbucket.wrapping_add(1);
        if (*status).curbucket >= (*status).nbuckets {
            /* all buckets have been scanned. finish. */
            return null_mut();
        }

        /* Check if move to the next partition */
        next_partition = PARTITION_FOR_BUCKET_INDEX(
            (*status).curbucket,
            (*(*status).hash_table.cast::<dshash_table>()).size_log2,
        );

        if (*status).curpartition != next_partition {
            /*
             * Move to the next partition. Lock the next partition then
             * release the current, not in the reverse order to avoid
             * concurrent resizing.  Avoid dead lock by taking lock in the
             * same order with resize().
             */
            LWLockAcquire(
                PARTITION_LOCK((*status).hash_table.cast(), next_partition as usize),
                if (*status).exclusive {
                    LW_EXCLUSIVE
                } else {
                    LW_SHARED
                },
            );
            LWLockRelease(PARTITION_LOCK(
                (*status).hash_table.cast(),
                (*status).curpartition as usize,
            ));
            (*status).curpartition = next_partition;
        }

        next_item_pointer = *(*(*status).hash_table.cast::<dshash_table>())
            .buckets
            .offset((*status).curbucket as isize);
    }

    (*status).curitem = dsa_get_address(
        (*(*status).hash_table.cast::<dshash_table>()).area,
        next_item_pointer,
    )
    .cast();

    /*
     * The caller may delete the item. Store the next item in case of
     * deletion.
     */
    (*status).pnextitem = (*(*status).curitem.cast::<dshash_table_item>()).next;

    ENTRY_FROM_ITEM((*status).curitem).cast()
}

/*
 * Terminates the seqscan and release all locks.
 *
 * Needs to be called after finishing or when exiting a seqscan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_seq_term(status: *mut dshash_seq_status) {
    if (*status).curpartition >= 0 {
        LWLockRelease(PARTITION_LOCK(
            (*status).hash_table.cast(),
            (*status).curpartition as usize,
        ));
    }
}

/*
 * Remove the current entry of the seq scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_delete_current(status: *mut dshash_seq_status) {
    let hash_table: *mut dshash_table = (*status).hash_table.cast();
    let item: *mut dshash_table_item = (*status).curitem.cast();
    let partition: usize; /* PG_USED_FOR_ASSERTS_ONLY */

    partition = PARTITION_FOR_HASH((*item).hash) as usize;

    Assert!((*status).exclusive);
    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    Assert!(LWLockHeldByMeInMode(
        PARTITION_LOCK(hash_table, partition),
        LW_EXCLUSIVE
    ));

    delete_item(hash_table, item);
}

/*
 * Print debugging information about the internal state of the hash table to
 * stderr.  The caller must hold no partition locks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dshash_dump(hash_table: *mut pg_sys::dshash_table) {
    let hash_table: *mut dshash_table = hash_table.cast();
    let mut i: usize;
    let mut j: usize;

    Assert!((*(*hash_table).control).magic == DSHASH_MAGIC as uint32);
    ASSERT_NO_PARTITION_LOCKS_HELD_BY_ME(hash_table);

    i = 0;
    while i < DSHASH_NUM_PARTITIONS as usize {
        Assert!(!LWLockHeldByMe(PARTITION_LOCK(hash_table, i)));
        LWLockAcquire(PARTITION_LOCK(hash_table, i), LW_SHARED);
        i += 1;
    }

    ensure_valid_bucket_pointers(hash_table);

    fprintf!(
        stderr,
        "hash table size = %zu\n",
        1usize << (*hash_table).size_log2
    );
    i = 0;
    while i < DSHASH_NUM_PARTITIONS as usize {
        let partition: *mut dshash_partition = (&raw mut (*(*hash_table).control).partitions)
            .cast::<dshash_partition>()
            .add(i);
        let begin: usize = BUCKET_INDEX_FOR_PARTITION(i, (*hash_table).size_log2);
        let end: usize = BUCKET_INDEX_FOR_PARTITION(i + 1, (*hash_table).size_log2);

        fprintf!(stderr, "  partition %zu\n", i);
        fprintf!(
            stderr,
            "    active buckets (key count = %zu)\n",
            (*partition).count
        );

        j = begin;
        while j < end {
            let mut count: usize = 0;
            let mut bucket: dsa_pointer = *(*hash_table).buckets.add(j);

            while DsaPointerIsValid(bucket) {
                let item: *mut dshash_table_item;

                item = dsa_get_address((*hash_table).area, bucket).cast();

                bucket = (*item).next;
                count += 1;
            }
            fprintf!(stderr, "      bucket %zu (key count = %zu)\n", j, count);
            j += 1;
        }
        i += 1;
    }

    i = 0;
    while i < DSHASH_NUM_PARTITIONS as usize {
        LWLockRelease(PARTITION_LOCK(hash_table, i));
        i += 1;
    }
}

/*
 * Delete a locked item to which we have a pointer.
 */
unsafe fn delete_item(hash_table: *mut dshash_table, item: *mut dshash_table_item) {
    let hash: usize = (*item).hash as usize;
    let partition: usize = PARTITION_FOR_HASH(hash);

    Assert!(LWLockHeldByMe(PARTITION_LOCK(hash_table, partition)));

    if delete_item_from_bucket(hash_table, item, BUCKET_FOR_HASH(hash_table, hash)) {
        Assert!(
            (*(&raw mut (*(*hash_table).control).partitions)
                .cast::<dshash_partition>()
                .add(partition))
            .count
                > 0
        );
        (*(&raw mut (*(*hash_table).control).partitions)
            .cast::<dshash_partition>()
            .add(partition))
        .count = (*(&raw mut (*(*hash_table).control).partitions)
            .cast::<dshash_partition>()
            .add(partition))
        .count
        .wrapping_sub(1);
    } else {
        Assert!(false);
    }
}

/*
 * Grow the hash table if necessary to the requested number of buckets.  The
 * requested size must be double some previously observed size.
 *
 * If an out-of-memory condition is observed, this function returns false if
 * flags includes DSHASH_INSERT_NO_OOM, and otherwise throws an ERROR. In all
 * other cases, it returns true.
 *
 * Must be called without any partition lock held.
 */
unsafe fn resize(hash_table: *mut dshash_table, new_size_log2: usize, flags: c_int) -> bool {
    let old_buckets: dsa_pointer;
    let new_buckets_shared: dsa_pointer;
    let new_buckets: *mut dsa_pointer;
    let size: usize;
    let new_size: usize = 1usize << new_size_log2;
    let mut i: usize;
    let mut dsa_flags: c_int = DSA_ALLOC_HUGE | DSA_ALLOC_ZERO;

    /*
     * Acquire the locks for all lock partitions.  This is expensive, but we
     * shouldn't have to do it many times.
     */
    i = 0;
    while i < DSHASH_NUM_PARTITIONS as usize {
        Assert!(!LWLockHeldByMe(PARTITION_LOCK(hash_table, i)));

        LWLockAcquire(PARTITION_LOCK(hash_table, i), LW_EXCLUSIVE);
        if i == 0 && (*(*hash_table).control).size_log2 >= new_size_log2 {
            /*
             * Another backend has already increased the size; we can avoid
             * obtaining all the locks and return early.
             */
            LWLockRelease(PARTITION_LOCK(hash_table, 0));
            return true;
        }
        i += 1;
    }

    Assert!(new_size_log2 == (*(*hash_table).control).size_log2.wrapping_add(1));

    /* Allocate the space for the new table. */
    if (flags & DSHASH_INSERT_NO_OOM) != 0 {
        dsa_flags |= DSA_ALLOC_NO_OOM;
    }
    new_buckets_shared = dsa_allocate_extended(
        (*hash_table).area,
        size_of::<dsa_pointer>().wrapping_mul(new_size),
        dsa_flags,
    );

    /* If DSHASH_INSERT_NO_OOM was specified, allocation may have failed. */
    if !DsaPointerIsValid(new_buckets_shared) {
        /* Release all the locks and return without resizing. */
        i = 0;
        while i < DSHASH_NUM_PARTITIONS as usize {
            LWLockRelease(PARTITION_LOCK(hash_table, i));
            i += 1;
        }
        return false;
    }

    /*
     * We've allocated the new bucket array; all that remains to do now is to
     * reinsert all items, which amounts to adjusting all the pointers.
     */
    new_buckets = dsa_get_address((*hash_table).area, new_buckets_shared).cast();
    size = 1usize << (*(*hash_table).control).size_log2;
    i = 0;
    while i < size {
        let mut item_pointer: dsa_pointer = *(*hash_table).buckets.add(i);

        while DsaPointerIsValid(item_pointer) {
            let item: *mut dshash_table_item;
            let next_item_pointer: dsa_pointer;

            item = dsa_get_address((*hash_table).area, item_pointer).cast();
            next_item_pointer = (*item).next;
            insert_item_into_bucket(
                hash_table,
                item_pointer,
                item,
                new_buckets
                    .add(BUCKET_INDEX_FOR_HASH_AND_SIZE((*item).hash, new_size_log2) as usize),
            );
            item_pointer = next_item_pointer;
        }
        i += 1;
    }

    /* Swap the hash table into place and free the old one. */
    old_buckets = (*(*hash_table).control).buckets;
    (*(*hash_table).control).buckets = new_buckets_shared;
    (*(*hash_table).control).size_log2 = new_size_log2;
    (*hash_table).buckets = new_buckets;
    dsa_free((*hash_table).area, old_buckets);

    /* Release all the locks. */
    i = 0;
    while i < DSHASH_NUM_PARTITIONS as usize {
        LWLockRelease(PARTITION_LOCK(hash_table, i));
        i += 1;
    }

    true
}

/*
 * Make sure that our backend-local bucket pointers are up to date.  The
 * caller must have locked one lock partition, which prevents resize() from
 * running concurrently.
 */
#[inline]
unsafe fn ensure_valid_bucket_pointers(hash_table: *mut dshash_table) {
    if (*hash_table).size_log2 != (*(*hash_table).control).size_log2 {
        (*hash_table).buckets =
            dsa_get_address((*hash_table).area, (*(*hash_table).control).buckets).cast();
        (*hash_table).size_log2 = (*(*hash_table).control).size_log2;
    }
}

/*
 * Scan a locked bucket for a match, using the provided compare function.
 */
#[inline]
unsafe fn find_in_bucket(
    hash_table: *mut dshash_table,
    key: *const c_void,
    mut item_pointer: dsa_pointer,
) -> *mut dshash_table_item {
    while DsaPointerIsValid(item_pointer) {
        let item: *mut dshash_table_item;

        item = dsa_get_address((*hash_table).area, item_pointer).cast();
        if equal_keys(hash_table, key, ENTRY_FROM_ITEM(item).cast()) {
            return item;
        }
        item_pointer = (*item).next;
    }
    null_mut()
}

/*
 * Insert an already-allocated item into a bucket.
 */
unsafe fn insert_item_into_bucket(
    hash_table: *mut dshash_table,
    item_pointer: dsa_pointer,
    item: *mut dshash_table_item,
    bucket: *mut dsa_pointer,
) {
    Assert!(item.cast::<c_void>() == dsa_get_address((*hash_table).area, item_pointer));

    (*item).next = *bucket;
    *bucket = item_pointer;
}

/*
 * Allocate space for an entry with the given key and insert it into the
 * provided bucket.  Returns NULL if out of memory and DSHASH_INSERT_NO_OOM
 * was specified in flags.
 */
unsafe fn insert_into_bucket(
    hash_table: *mut dshash_table,
    key: *const c_void,
    bucket: *mut dsa_pointer,
    flags: c_int,
) -> *mut dshash_table_item {
    let item_pointer: dsa_pointer;
    let item: *mut dshash_table_item;
    let dsa_flags: c_int;

    dsa_flags = if (flags & DSHASH_INSERT_NO_OOM) != 0 {
        DSA_ALLOC_NO_OOM
    } else {
        0
    };
    item_pointer = dsa_allocate_extended(
        (*hash_table).area,
        (*hash_table)
            .params
            .entry_size
            .wrapping_add(MAXALIGN(size_of::<dshash_table_item>())),
        dsa_flags,
    );
    if !DsaPointerIsValid(item_pointer) {
        return null_mut();
    }
    item = dsa_get_address((*hash_table).area, item_pointer).cast();
    copy_key(hash_table, ENTRY_FROM_ITEM(item).cast(), key);
    insert_item_into_bucket(hash_table, item_pointer, item, bucket);
    item
}

/*
 * Search a bucket for a matching key and delete it.
 */
unsafe fn delete_key_from_bucket(
    hash_table: *mut dshash_table,
    key: *const c_void,
    mut bucket_head: *mut dsa_pointer,
) -> bool {
    while DsaPointerIsValid(*bucket_head) {
        let item: *mut dshash_table_item;

        item = dsa_get_address((*hash_table).area, *bucket_head).cast();

        if equal_keys(hash_table, key, ENTRY_FROM_ITEM(item).cast()) {
            let next: dsa_pointer;

            next = (*item).next;
            dsa_free((*hash_table).area, *bucket_head);
            *bucket_head = next;

            return true;
        }
        bucket_head = &raw mut (*item).next;
    }
    false
}

/*
 * Delete the specified item from the bucket.
 */
unsafe fn delete_item_from_bucket(
    hash_table: *mut dshash_table,
    item: *mut dshash_table_item,
    mut bucket_head: *mut dsa_pointer,
) -> bool {
    while DsaPointerIsValid(*bucket_head) {
        let bucket_item: *mut dshash_table_item;

        bucket_item = dsa_get_address((*hash_table).area, *bucket_head).cast();

        if bucket_item == item {
            let next: dsa_pointer;

            next = (*item).next;
            dsa_free((*hash_table).area, *bucket_head);
            *bucket_head = next;
            return true;
        }
        bucket_head = &raw mut (*bucket_item).next;
    }
    false
}

/*
 * Compute the hash value for a key.
 */
#[inline]
unsafe fn hash_key(hash_table: *mut dshash_table, key: *const c_void) -> dshash_hash {
    (*hash_table).params.hash_function.unwrap_unchecked()(
        key,
        (*hash_table).params.key_size,
        (*hash_table).arg,
    )
}

/*
 * Check whether two keys compare equal.
 */
#[inline]
unsafe fn equal_keys(hash_table: *mut dshash_table, a: *const c_void, b: *const c_void) -> bool {
    (*hash_table).params.compare_function.unwrap_unchecked()(
        a,
        b,
        (*hash_table).params.key_size,
        (*hash_table).arg,
    ) == 0
}

/*
 * Copy a key.
 */
#[inline]
unsafe fn copy_key(hash_table: *mut dshash_table, dest: *mut c_void, src: *const c_void) {
    (*hash_table).params.copy_function.unwrap_unchecked()(
        dest,
        src,
        (*hash_table).params.key_size,
        (*hash_table).arg,
    );
}
