/*-------------------------------------------------------------------------
 *
 * nodeMemoize.rs
 *	  Routines to handle caching of results from parameterized nodes
 *
 * Portions Copyright (c) 2021-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeMemoize.rs
 *
 * Ported from nodeMemoize.c.
 *
 * Memoize nodes are intended to sit above parameterized nodes in the plan
 * tree in order to cache results from them.  The intention here is that a
 * repeat scan with a parameter value that has already been seen by the node
 * can fetch tuples from the cache rather than having to re-scan the inner
 * node all over again.  The query planner may choose to make use of one of
 * these when it thinks rescans for previously seen values are likely enough
 * to warrant adding the additional node.
 *
 * The method of cache we use is a hash table.  When the cache fills, we never
 * spill tuples to disk, instead, we choose to evict the least recently used
 * cache entry from the cache.  We remember the least recently used entry by
 * always pushing new entries and entries we look for onto the tail of a
 * doubly linked list.  This means that older items always bubble to the top
 * of this LRU list.
 *
 * Sometimes our callers won't run their scans to completion. For example a
 * semi-join only needs to run until it finds a matching tuple, and once it
 * does, the join operator skips to the next outer tuple and does not execute
 * the inner side again on that scan.  Because of this, we must keep track of
 * when a cache entry is complete, and by default, we know it is when we run
 * out of tuples to read during the scan.  However, there are cases where we
 * can mark the cache entry as complete without exhausting the scan of all
 * tuples.  One case is unique joins, where the join operator knows that there
 * will only be at most one match for any given outer tuple.  In order to
 * support such cases we allow the "singlerow" option to be set for the cache.
 * This option marks the cache entry as complete after we read the first tuple
 * from the subnode.
 *
 * It's possible when we're filling the cache for a given set of parameters
 * that we're unable to free enough memory to store any more tuples.  If this
 * happens then we'll have already evicted all other cache entries.  When
 * caching another tuple would cause us to exceed our memory budget, we must
 * free the entry that we're currently populating and move the state machine
 * into MEMO_CACHE_BYPASS_MODE.  This means that we'll not attempt to cache
 * any further tuples for this particular scan.  We don't have the memory for
 * it.  The state machine will be reset again on the next rescan.  If the
 * memory requirements to cache the next parameter's tuples are less
 * demanding, then that may allow us to start putting useful entries back into
 * the cache again.
 *
 *
 * INTERFACE ROUTINES
 *		ExecMemoize			- lookup cache, exec subplan when not found
 *		ExecInitMemoize		- initialize node and subnodes
 *		ExecEndMemoize		- shutdown node and subnodes
 *		ExecReScanMemoize	- rescan the memoize node
 *
 *		ExecMemoizeEstimate		estimates DSM space needed for parallel plan
 *		ExecMemoizeInitializeDSM initialize DSM for parallel plan
 *		ExecMemoizeInitializeWorker attach to DSM info in parallel worker
 *		ExecMemoizeRetrieveInstrumentation get instrumentation from worker
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecInitMemoize(_, _, _));
pg_check_decl!(ExecEndMemoize(_));
pg_check_decl!(ExecReScanMemoize(_));
pg_check_decl!(ExecEstimateCacheEntryOverheadBytes(_));
pg_check_decl!(ExecMemoizeEstimate(_, _));
pg_check_decl!(ExecMemoizeInitializeDSM(_, _));
pg_check_decl!(ExecMemoizeInitializeWorker(_, _));
pg_check_decl!(ExecMemoizeRetrieveInstrumentation(_));

/* States of the ExecMemoize state machine */
/* `#define MEMO_CACHE_LOOKUP			1` */
const MEMO_CACHE_LOOKUP: c_int = 1; /* Attempt to perform a cache lookup */
/* `#define MEMO_CACHE_FETCH_NEXT_TUPLE	2` */
const MEMO_CACHE_FETCH_NEXT_TUPLE: c_int = 2; /* Get another tuple from the cache */
/* `#define MEMO_FILLING_CACHE			3` */
const MEMO_FILLING_CACHE: c_int = 3; /* Read outer node to fill cache */
/* `#define MEMO_CACHE_BYPASS_MODE		4` */
const MEMO_CACHE_BYPASS_MODE: c_int = 4; /* Bypass mode.  Just read from our
 * subplan without caching anything */
/* `#define MEMO_END_OF_SCAN			5` */
const MEMO_END_OF_SCAN: c_int = 5; /* Ready for rescan */

/* Helper macros for memory accounting */
/// ```c
/// #define EMPTY_ENTRY_MEMORY_BYTES(e)     (sizeof(MemoizeEntry) + \
///                                          sizeof(MemoizeKey) + \
///                                          (e)->key->params->t_len);
/// ```
///
/// A size_t: the uint32 t_len is converted to size_t.  The sum cannot
/// overflow a 64-bit size_t (two small sizes and a uint32).  (The C's
/// trailing `;` makes an empty statement after each use.)
#[inline(always)]
unsafe fn EMPTY_ENTRY_MEMORY_BYTES(e: *mut MemoizeEntry) -> usize {
    size_of::<MemoizeEntry>() + size_of::<MemoizeKey>() + (*(*(*e).key).params).t_len as usize
}

/// ```c
/// #define CACHE_TUPLE_BYTES(t)            (sizeof(MemoizeTuple) + \
///                                          (t)->mintuple->t_len)
/// ```
///
/// A size_t: the uint32 t_len is converted to size_t.  The sum cannot
/// overflow a 64-bit size_t.
#[inline(always)]
unsafe fn CACHE_TUPLE_BYTES(t: *mut MemoizeTuple) -> usize {
    size_of::<MemoizeTuple>() + (*(*t).mintuple).t_len as usize
}

/* MemoizeTuple Stores an individually cached tuple */
/*
 * The header (nodes/execnodes.h) only declares the struct; MemoizeState's
 * last_tuple field has the bindings' opaque type, converted where it is
 * read and written.
 */
#[repr(C)]
struct MemoizeTuple {
    mintuple: MinimalTuple, /* Cached tuple */
    next: *mut MemoizeTuple, /* The next tuple with the same parameter
                             * values or NULL if it's the last one */
}

/*
 * MemoizeKey
 * The hash table key for cached entries plus the LRU list link
 */
#[repr(C)]
struct MemoizeKey {
    params: MinimalTuple,
    lru_node: dlist_node, /* Pointer to next/prev key in LRU list */
}

/*
 * MemoizeEntry
 *		The data struct that the cache hash table stores
 */
/*
 * The header only declares the struct; MemoizeState's entry field has the
 * bindings' opaque type, converted where it is read and written.
 */
#[repr(C)]
struct MemoizeEntry {
    key: *mut MemoizeKey, /* Hash key for hash table lookups */
    tuplehead: *mut MemoizeTuple, /* Pointer to the first tuple or NULL if no
                           * tuples are cached for this entry */
    hash: uint32,   /* Hash value (cached) */
    status: c_char, /* Hash status */
    complete: bool, /* Did we read the outer plan to completion? */
}

/* The layouts the C compiler gives these structs (oracle headers, arm64). */
const _: () = assert!(size_of::<MemoizeTuple>() == 16);
const _: () = assert!(align_of::<MemoizeTuple>() == 8);
const _: () = assert!(offset_of!(MemoizeTuple, mintuple) == 0);
const _: () = assert!(offset_of!(MemoizeTuple, next) == 8);
const _: () = assert!(size_of::<MemoizeKey>() == 24);
const _: () = assert!(align_of::<MemoizeKey>() == 8);
const _: () = assert!(offset_of!(MemoizeKey, params) == 0);
const _: () = assert!(offset_of!(MemoizeKey, lru_node) == 8);
const _: () = assert!(size_of::<MemoizeEntry>() == 24);
const _: () = assert!(align_of::<MemoizeEntry>() == 8);
const _: () = assert!(offset_of!(MemoizeEntry, key) == 0);
const _: () = assert!(offset_of!(MemoizeEntry, tuplehead) == 8);
const _: () = assert!(offset_of!(MemoizeEntry, hash) == 16);
const _: () = assert!(offset_of!(MemoizeEntry, status) == 20);
const _: () = assert!(offset_of!(MemoizeEntry, complete) == 21);

/*
 * #define SH_PREFIX memoize
 * #define SH_ELEMENT_TYPE MemoizeEntry
 * #define SH_KEY_TYPE MemoizeKey *
 * #define SH_SCOPE static inline
 * #define SH_DECLARE
 * #include "lib/simplehash.h"
 *
 * static uint32 MemoizeHash_hash(struct memoize_hash *tb,
 *                                const MemoizeKey *key);
 * static bool MemoizeHash_equal(struct memoize_hash *tb,
 *                               const MemoizeKey *key1,
 *                               const MemoizeKey *key2);
 *
 * #define SH_PREFIX memoize
 * #define SH_ELEMENT_TYPE MemoizeEntry
 * #define SH_KEY_TYPE MemoizeKey *
 * #define SH_KEY key
 * #define SH_HASH_KEY(tb, key) MemoizeHash_hash(tb, key)
 * #define SH_EQUAL(tb, a, b) MemoizeHash_equal(tb, a, b)
 * #define SH_SCOPE static inline
 * #define SH_STORE_HASH
 * #define SH_GET_HASH(tb, a) a->hash
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs); the
 * forward declarations have no counterpart.  SH_SCOPE, SH_DECLARE and
 * SH_DEFINE have none either.  MemoizeState's hashtable field has the
 * bindings' opaque `struct memoize_hash *` type, converted to the table
 * type below where it is read and written.
 */
struct memoize;

impl SimpleHash for memoize {
    type SH_ELEMENT_TYPE = MemoizeEntry;
    type SH_KEY_TYPE = *mut MemoizeKey;

    const SH_STORE_HASH: bool = true;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"memoize_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"memoize_insert_hash_internal";

    /* SH_KEY key */
    unsafe fn SH_KEY(a: *mut MemoizeEntry) -> *mut *mut MemoizeKey {
        &raw mut (*a).key
    }

    /* the element's status member, a char */
    unsafe fn SH_STATUS_MEMBER(a: *mut MemoizeEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    /* SH_HASH_KEY(tb, key) MemoizeHash_hash(tb, key) */
    unsafe fn SH_HASH_KEY(tb: *mut memoize_hash, key: *mut MemoizeKey) -> uint32 {
        MemoizeHash_hash(tb, key)
    }

    /* SH_EQUAL(tb, a, b) MemoizeHash_equal(tb, a, b) */
    unsafe fn SH_EQUAL(tb: *mut memoize_hash, a: *mut MemoizeKey, b: *mut MemoizeKey) -> bool {
        MemoizeHash_equal(tb, a, b)
    }

    /* SH_GET_HASH(tb, a) a->hash */
    #[allow(unused_variables)]
    unsafe fn SH_GET_HASH(tb: *mut memoize_hash, a: *mut MemoizeEntry) -> *mut uint32 {
        &raw mut (*a).hash
    }
}

/* struct memoize_hash, memoize_iterator and memoize_SH_IN_USE */
type memoize_hash = SH_TYPE<memoize>;
type memoize_iterator = SH_ITERATOR;
const memoize_SH_IN_USE: SH_STATUS = SH_STATUS_IN_USE;

/* the functions of the template that this file calls, by their C names */
unsafe fn memoize_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut memoize_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn memoize_insert(
    tb: *mut memoize_hash,
    key: *mut MemoizeKey,
    found: *mut bool,
) -> *mut MemoizeEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn memoize_lookup(tb: *mut memoize_hash, key: *mut MemoizeKey) -> *mut MemoizeEntry {
    SH_LOOKUP(tb, key)
}

unsafe fn memoize_delete_item(tb: *mut memoize_hash, entry: *mut MemoizeEntry) {
    SH_DELETE_ITEM(tb, entry)
}

unsafe fn memoize_start_iterate(tb: *mut memoize_hash, iter: *mut memoize_iterator) {
    SH_START_ITERATE(tb, iter)
}

unsafe fn memoize_iterate(tb: *mut memoize_hash, iter: *mut memoize_iterator) -> *mut MemoizeEntry {
    SH_ITERATE(tb, iter)
}

/*
 * MemoizeHash_hash
 *		Hash function for simplehash hashtable.  'key' is unused here as we
 *		require that all table lookups first populate the MemoizeState's
 *		probeslot with the key values to be looked up.
 */
#[allow(unused_variables)]
unsafe fn MemoizeHash_hash(tb: *mut memoize_hash, key: *const MemoizeKey) -> uint32 {
    let mstate: *mut MemoizeState = (*tb).private_data as *mut MemoizeState;
    let econtext: *mut ExprContext = (*mstate).ss.ps.ps_ExprContext;
    let oldcontext: MemoryContext;
    let pslot: *mut TupleTableSlot = (*mstate).probeslot;
    let mut hashkey: uint32 = 0;
    let numkeys: c_int = (*mstate).nkeys;

    oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);

    if (*mstate).binary_mode {
        let mut i: c_int = 0;
        while i < numkeys {
            /* combine successive hashkeys by rotating */
            hashkey = pg_rotate_left32(hashkey, 1);

            if !*(*pslot).tts_isnull.offset(i as isize) {
                /* treat nulls as having hash key 0 */
                let attr: *mut CompactAttribute;
                let hkey: uint32;

                attr = TupleDescCompactAttr((*pslot).tts_tupleDescriptor, i);

                hkey = datum_image_hash(
                    *(*pslot).tts_values.offset(i as isize),
                    (*attr).attbyval,
                    (*attr).attlen as c_int,
                );

                hashkey ^= hkey;
            }
            i += 1;
        }
    } else {
        let hashfunctions: *mut FmgrInfo = (*mstate).hashfunctions;
        let collations: *mut Oid = (*mstate).collations;

        let mut i: c_int = 0;
        while i < numkeys {
            /* combine successive hashkeys by rotating */
            hashkey = pg_rotate_left32(hashkey, 1);

            if !*(*pslot).tts_isnull.offset(i as isize) {
                /* treat nulls as having hash key 0 */
                let hkey: uint32;

                hkey = DatumGetUInt32(FunctionCall1Coll(
                    hashfunctions.offset(i as isize),
                    *collations.offset(i as isize),
                    *(*pslot).tts_values.offset(i as isize),
                ));
                hashkey ^= hkey;
            }
            i += 1;
        }
    }

    MemoryContextSwitchTo(oldcontext);
    murmurhash32(hashkey)
}

/*
 * MemoizeHash_equal
 *		Equality function for confirming hash value matches during a hash
 *		table lookup.  'key2' is never used.  Instead the MemoizeState's
 *		probeslot is always populated with details of what's being looked up.
 */
#[allow(unused_variables)]
unsafe fn MemoizeHash_equal(
    tb: *mut memoize_hash,
    key1: *const MemoizeKey,
    key2: *const MemoizeKey,
) -> bool {
    let mstate: *mut MemoizeState = (*tb).private_data as *mut MemoizeState;
    let econtext: *mut ExprContext = (*mstate).ss.ps.ps_ExprContext;
    let tslot: *mut TupleTableSlot = (*mstate).tableslot;
    let pslot: *mut TupleTableSlot = (*mstate).probeslot;

    /* probeslot should have already been prepared by prepare_probe_slot() */
    ExecStoreMinimalTuple((*key1).params, tslot, false);

    if (*mstate).binary_mode {
        let oldcontext: MemoryContext;
        let numkeys: c_int = (*mstate).nkeys;
        let mut match_: bool = true;

        oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);

        slot_getallattrs(tslot);
        slot_getallattrs(pslot);

        let mut i: c_int = 0;
        while i < numkeys {
            let attr: *mut CompactAttribute;

            if *(*tslot).tts_isnull.offset(i as isize) != *(*pslot).tts_isnull.offset(i as isize) {
                match_ = false;
                break;
            }

            /* both NULL? they're equal */
            if *(*tslot).tts_isnull.offset(i as isize) {
                i += 1;
                continue;
            }

            /* perform binary comparison on the two datums */
            attr = TupleDescCompactAttr((*tslot).tts_tupleDescriptor, i);
            if !datum_image_eq(
                *(*tslot).tts_values.offset(i as isize),
                *(*pslot).tts_values.offset(i as isize),
                (*attr).attbyval,
                (*attr).attlen as c_int,
            ) {
                match_ = false;
                break;
            }
            i += 1;
        }

        MemoryContextSwitchTo(oldcontext);
        match_
    } else {
        (*econtext).ecxt_innertuple = tslot;
        (*econtext).ecxt_outertuple = pslot;
        ExecQual((*mstate).cache_eq_expr, econtext)
    }
}

/*
 * Initialize the hash table to empty.  The MemoizeState's hashtable field
 * must point to NULL.
 */
unsafe fn build_hash_table(mstate: *mut MemoizeState, mut size: uint32) {
    Assert!((*mstate).hashtable.is_null());

    /* Make a guess at a good size when we're not given a valid size. */
    if size == 0 {
        size = 1024;
    }

    /* memoize_create will convert the size to a power of 2 */
    (*mstate).hashtable =
        memoize_create((*mstate).tableContext, size, mstate as *mut c_void).cast();
}

/*
 * prepare_probe_slot
 *		Populate mstate's probeslot with the values from the tuple stored
 *		in 'key'.  If 'key' is NULL, then perform the population by evaluating
 *		mstate's param_exprs.
 */
#[inline]
unsafe fn prepare_probe_slot(mstate: *mut MemoizeState, key: *mut MemoizeKey) {
    let pslot: *mut TupleTableSlot = (*mstate).probeslot;
    let tslot: *mut TupleTableSlot = (*mstate).tableslot;
    let numKeys: c_int = (*mstate).nkeys;

    ExecClearTuple(pslot);

    if key.is_null() {
        let econtext: *mut ExprContext = (*mstate).ss.ps.ps_ExprContext;
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);

        /* Set the probeslot's values based on the current parameter values */
        let mut i: c_int = 0;
        while i < numKeys {
            *(*pslot).tts_values.offset(i as isize) = ExecEvalExpr(
                *(*mstate).param_exprs.offset(i as isize),
                econtext,
                (*pslot).tts_isnull.offset(i as isize),
            );
            i += 1;
        }

        MemoryContextSwitchTo(oldcontext);
    } else {
        /* Process the key's MinimalTuple and store the values in probeslot */
        ExecStoreMinimalTuple((*key).params, tslot, false);
        slot_getallattrs(tslot);
        memcpy(
            (*pslot).tts_values as *mut c_void,
            (*tslot).tts_values as *const c_void,
            size_of::<Datum>().wrapping_mul(numKeys as usize),
        );
        memcpy(
            (*pslot).tts_isnull as *mut c_void,
            (*tslot).tts_isnull as *const c_void,
            size_of::<bool>().wrapping_mul(numKeys as usize),
        );
    }

    ExecStoreVirtualTuple(pslot);
}

/*
 * entry_purge_tuples
 *		Remove all tuples from the cache entry pointed to by 'entry'.  This
 *		leaves an empty cache entry.  Also, update the memory accounting to
 *		reflect the removal of the tuples.
 */
#[inline]
unsafe fn entry_purge_tuples(mstate: *mut MemoizeState, entry: *mut MemoizeEntry) {
    let mut tuple: *mut MemoizeTuple = (*entry).tuplehead;
    let mut freed_mem: uint64 = 0;

    while !tuple.is_null() {
        let next: *mut MemoizeTuple = (*tuple).next;

        freed_mem = freed_mem.wrapping_add(CACHE_TUPLE_BYTES(tuple) as uint64);

        /* Free memory used for this tuple */
        pfree((*tuple).mintuple as *mut c_void);
        pfree(tuple as *mut c_void);

        tuple = next;
    }

    (*entry).complete = false;
    (*entry).tuplehead = null_mut();

    /* Update the memory accounting */
    (*mstate).mem_used = (*mstate).mem_used.wrapping_sub(freed_mem);
}

/*
 * remove_cache_entry
 *		Remove 'entry' from the cache and free memory used by it.
 */
unsafe fn remove_cache_entry(mstate: *mut MemoizeState, entry: *mut MemoizeEntry) {
    let key: *mut MemoizeKey = (*entry).key;

    dlist_delete(&raw mut (*(*entry).key).lru_node);

    /* Remove all of the tuples from this entry */
    entry_purge_tuples(mstate, entry);

    /*
     * Update memory accounting. entry_purge_tuples should have already
     * subtracted the memory used for each cached tuple.  Here we just update
     * the amount used by the entry itself.
     */
    (*mstate).mem_used = (*mstate)
        .mem_used
        .wrapping_sub(EMPTY_ENTRY_MEMORY_BYTES(entry) as uint64);

    /* Remove the entry from the cache */
    memoize_delete_item((*mstate).hashtable.cast::<memoize_hash>(), entry);

    pfree((*key).params as *mut c_void);
    pfree(key as *mut c_void);
}

/*
 * cache_purge_all
 *		Remove all items from the cache
 */
unsafe fn cache_purge_all(mstate: *mut MemoizeState) {
    let mut evictions: uint64 = 0;

    if !(*mstate).hashtable.is_null() {
        evictions = (*(*mstate).hashtable.cast::<memoize_hash>()).members as uint64;
    }

    /*
     * Likely the most efficient way to remove all items is to just reset the
     * memory context for the cache and then rebuild a fresh hash table.  This
     * saves having to remove each item one by one and pfree each cached tuple
     */
    MemoryContextReset((*mstate).tableContext);

    /* NULLify so we recreate the table on the next call */
    (*mstate).hashtable = null_mut();

    /* reset the LRU list */
    dlist_init(&raw mut (*mstate).lru_list);
    (*mstate).last_tuple = null_mut();
    (*mstate).entry = null_mut();

    (*mstate).mem_used = 0;

    /* XXX should we add something new to track these purges? */
    (*mstate).stats.cache_evictions = (*mstate).stats.cache_evictions.wrapping_add(evictions); /* Update Stats */
}

/*
 * cache_reduce_memory
 *		Evict older and less recently used items from the cache in order to
 *		reduce the memory consumption back to something below the
 *		MemoizeState's mem_limit.
 *
 * 'specialkey', if not NULL, causes the function to return false if the entry
 * which the key belongs to is removed from the cache.
 */
unsafe fn cache_reduce_memory(mstate: *mut MemoizeState, specialkey: *mut MemoizeKey) -> bool {
    pg_func!(cache_reduce_memory);
    let mut specialkey_intact: bool = true; /* for now */
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */
    let mut evictions: uint64 = 0;

    /* Update peak memory usage */
    if (*mstate).mem_used > (*mstate).stats.mem_peak {
        (*mstate).stats.mem_peak = (*mstate).mem_used;
    }

    /* We expect only to be called when we've gone over budget on memory */
    Assert!((*mstate).mem_used > (*mstate).mem_limit);

    /* Start the eviction process starting at the head of the LRU list. */
    dlist_foreach_modify!(iter, &raw mut (*mstate).lru_list, {
        let key: *mut MemoizeKey = dlist_container!(MemoizeKey, lru_node, iter.cur);
        let entry: *mut MemoizeEntry;

        /*
         * Populate the hash probe slot in preparation for looking up this LRU
         * entry.
         */
        prepare_probe_slot(mstate, key);

        /*
         * Ideally the LRU list pointers would be stored in the entry itself
         * rather than in the key.  Unfortunately, we can't do that as the
         * simplehash.h code may resize the table and allocate new memory for
         * entries which would result in those pointers pointing to the old
         * buckets.  However, it's fine to use the key to store this as that's
         * only referenced by a pointer in the entry, which of course follows
         * the entry whenever the hash table is resized.  Since we only have a
         * pointer to the key here, we must perform a hash table lookup to
         * find the entry that the key belongs to.
         */
        entry = memoize_lookup((*mstate).hashtable.cast::<memoize_hash>(), null_mut());

        /*
         * Sanity check that we found the entry belonging to the LRU list
         * item.  A misbehaving hash or equality function could cause the
         * entry not to be found or the wrong entry to be found.
         */
        if unlikely(entry.is_null() || (*entry).key != key) {
            elog!(ERROR, "could not find memoization table entry");
        }

        /*
         * If we're being called to free memory while the cache is being
         * populated with new tuples, then we'd better take some care as we
         * could end up freeing the entry which 'specialkey' belongs to.
         * Generally callers will pass 'specialkey' as the key for the cache
         * entry which is currently being populated, so we must set
         * 'specialkey_intact' to false to inform the caller the specialkey
         * entry has been removed.
         */
        if key == specialkey {
            specialkey_intact = false;
        }

        /*
         * Finally remove the entry.  This will remove from the LRU list too.
         */
        remove_cache_entry(mstate, entry);

        evictions = evictions.wrapping_add(1);

        /* Exit if we've freed enough memory */
        if (*mstate).mem_used <= (*mstate).mem_limit {
            break;
        }
    });

    (*mstate).stats.cache_evictions = (*mstate).stats.cache_evictions.wrapping_add(evictions); /* Update Stats */

    specialkey_intact
}

/*
 * cache_lookup
 *		Perform a lookup to see if we've already cached tuples based on the
 *		scan's current parameters.  If we find an existing entry we move it to
 *		the end of the LRU list, set *found to true then return it.  If we
 *		don't find an entry then we create a new one and add it to the end of
 *		the LRU list.  We also update cache memory accounting and remove older
 *		entries if we go over the memory budget.  If we managed to free enough
 *		memory we return the new entry, else we return NULL.
 *
 * Callers can assume we'll never return NULL when *found is true.
 */
unsafe fn cache_lookup(mstate: *mut MemoizeState, found: *mut bool) -> *mut MemoizeEntry {
    let key: *mut MemoizeKey;
    let mut entry: *mut MemoizeEntry;
    let oldcontext: MemoryContext;

    /* prepare the probe slot with the current scan parameters */
    prepare_probe_slot(mstate, null_mut());

    /*
     * Add the new entry to the cache.  No need to pass a valid key since the
     * hash function uses mstate's probeslot, which we populated above.
     */
    entry = memoize_insert(
        (*mstate).hashtable.cast::<memoize_hash>(),
        null_mut(),
        found,
    );

    if *found {
        /*
         * Move existing entry to the tail of the LRU list to mark it as the
         * most recently used item.
         */
        dlist_move_tail(
            &raw mut (*mstate).lru_list,
            &raw mut (*(*entry).key).lru_node,
        );

        return entry;
    }

    oldcontext = MemoryContextSwitchTo((*mstate).tableContext);

    /* Allocate a new key */
    key = palloc_object::<MemoizeKey>();
    (*entry).key = key;
    (*key).params = ExecCopySlotMinimalTuple((*mstate).probeslot);

    /* Update the total cache memory utilization */
    (*mstate).mem_used = (*mstate)
        .mem_used
        .wrapping_add(EMPTY_ENTRY_MEMORY_BYTES(entry) as uint64);

    /* Initialize this entry */
    (*entry).complete = false;
    (*entry).tuplehead = null_mut();

    /*
     * Since this is the most recently used entry, push this entry onto the
     * end of the LRU list.
     */
    dlist_push_tail(
        &raw mut (*mstate).lru_list,
        &raw mut (*(*entry).key).lru_node,
    );

    (*mstate).last_tuple = null_mut();

    MemoryContextSwitchTo(oldcontext);

    /*
     * If we've gone over our memory budget, then we'll free up some space in
     * the cache.
     */
    if (*mstate).mem_used > (*mstate).mem_limit {
        /*
         * Try to free up some memory.  It's highly unlikely that we'll fail
         * to do so here since the entry we've just added is yet to contain
         * any tuples and we're able to remove any other entry to reduce the
         * memory consumption.
         */
        if unlikely(!cache_reduce_memory(mstate, key)) {
            return null_mut();
        }

        /*
         * The process of removing entries from the cache may have caused the
         * code in simplehash.h to shuffle elements to earlier buckets in the
         * hash table.  If it has, we'll need to find the entry again by
         * performing a lookup.  Fortunately, we can detect if this has
         * happened by seeing if the entry is still in use and that the key
         * pointer matches our expected key.
         */
        if (*entry).status as c_int != memoize_SH_IN_USE || (*entry).key != key {
            /*
             * We need to repopulate the probeslot as lookups performed during
             * the cache evictions above will have stored some other key.
             */
            prepare_probe_slot(mstate, key);

            /* Re-find the newly added entry */
            entry = memoize_lookup((*mstate).hashtable.cast::<memoize_hash>(), null_mut());
            Assert!(!entry.is_null());
        }
    }

    entry
}

/*
 * cache_store_tuple
 *		Add the tuple stored in 'slot' to the mstate's current cache entry.
 *		The cache entry must have already been made with cache_lookup().
 *		mstate's last_tuple field must point to the tail of mstate->entry's
 *		list of tuples.
 */
unsafe fn cache_store_tuple(mstate: *mut MemoizeState, slot: *mut TupleTableSlot) -> bool {
    let tuple: *mut MemoizeTuple;
    let mut entry: *mut MemoizeEntry = (*mstate).entry.cast::<MemoizeEntry>();
    let oldcontext: MemoryContext;

    Assert!(!slot.is_null());
    Assert!(!entry.is_null());

    oldcontext = MemoryContextSwitchTo((*mstate).tableContext);

    tuple = palloc_object::<MemoizeTuple>();
    (*tuple).mintuple = ExecCopySlotMinimalTuple(slot);
    (*tuple).next = null_mut();

    /* Account for the memory we just consumed */
    (*mstate).mem_used = (*mstate)
        .mem_used
        .wrapping_add(CACHE_TUPLE_BYTES(tuple) as uint64);

    if (*entry).tuplehead.is_null() {
        /*
         * This is the first tuple for this entry, so just point the list head
         * to it.
         */
        (*entry).tuplehead = tuple;
    } else {
        /* push this tuple onto the tail of the list */
        (*(*mstate).last_tuple.cast::<MemoizeTuple>()).next = tuple;
    }

    (*mstate).last_tuple = tuple.cast();
    MemoryContextSwitchTo(oldcontext);

    /*
     * If we've gone over our memory budget then free up some space in the
     * cache.
     */
    if (*mstate).mem_used > (*mstate).mem_limit {
        let key: *mut MemoizeKey = (*entry).key;

        if !cache_reduce_memory(mstate, key) {
            return false;
        }

        /*
         * The process of removing entries from the cache may have caused the
         * code in simplehash.h to shuffle elements to earlier buckets in the
         * hash table.  If it has, we'll need to find the entry again by
         * performing a lookup.  Fortunately, we can detect if this has
         * happened by seeing if the entry is still in use and that the key
         * pointer matches our expected key.
         */
        if (*entry).status as c_int != memoize_SH_IN_USE || (*entry).key != key {
            /*
             * We need to repopulate the probeslot as lookups performed during
             * the cache evictions above will have stored some other key.
             */
            prepare_probe_slot(mstate, key);

            /* Re-find the entry */
            entry = memoize_lookup((*mstate).hashtable.cast::<memoize_hash>(), null_mut());
            (*mstate).entry = entry.cast();
            Assert!(!entry.is_null());
        }
    }

    true
}

unsafe extern "C" fn ExecMemoize(pstate: *mut PlanState) -> *mut TupleTableSlot {
    pg_func!(ExecMemoize);
    let node: *mut MemoizeState = castNode::<MemoizeState, PlanState>(T_MemoizeState, pstate);
    let econtext: *mut ExprContext = (*node).ss.ps.ps_ExprContext;
    let outerNode: *mut PlanState;
    let slot: *mut TupleTableSlot;

    CHECK_FOR_INTERRUPTS();

    /*
     * Reset per-tuple memory context to free any expression evaluation
     * storage allocated in the previous tuple cycle.
     */
    ResetExprContext(econtext);

    match (*node).mstatus {
        MEMO_CACHE_LOOKUP => {
            let entry: *mut MemoizeEntry;
            let outerslot: *mut TupleTableSlot;
            let mut found: bool = false;

            Assert!((*node).entry.is_null());

            /* first call? we'll need a hash table. */
            if unlikely((*node).hashtable.is_null()) {
                build_hash_table(node, (*((*pstate).plan as *mut Memoize)).est_entries);
            }

            /*
             * We're only ever in this state for the first call of the
             * scan.  Here we have a look to see if we've already seen the
             * current parameters before and if we have already cached a
             * complete set of records that the outer plan will return for
             * these parameters.
             *
             * When we find a valid cache entry, we'll return the first
             * tuple from it. If not found, we'll create a cache entry and
             * then try to fetch a tuple from the outer scan.  If we find
             * one there, we'll try to cache it.
             */

            /* see if we've got anything cached for the current parameters */
            entry = cache_lookup(node, &raw mut found);

            if found && (*entry).complete {
                (*node).stats.cache_hits = (*node).stats.cache_hits.wrapping_add(1); /* stats update */

                /*
                 * Set last_tuple and entry so that the state
                 * MEMO_CACHE_FETCH_NEXT_TUPLE can easily find the next
                 * tuple for these parameters.
                 */
                (*node).last_tuple = (*entry).tuplehead.cast();
                (*node).entry = entry.cast();

                /* Fetch the first cached tuple, if there is one */
                if !(*entry).tuplehead.is_null() {
                    (*node).mstatus = MEMO_CACHE_FETCH_NEXT_TUPLE;

                    slot = (*node).ss.ps.ps_ResultTupleSlot;
                    ExecStoreMinimalTuple((*(*entry).tuplehead).mintuple, slot, false);

                    return slot;
                }

                /* The cache entry is void of any tuples. */
                (*node).mstatus = MEMO_END_OF_SCAN;
                return null_mut();
            }

            /* Handle cache miss */
            (*node).stats.cache_misses = (*node).stats.cache_misses.wrapping_add(1); /* stats update */

            if found {
                /*
                 * A cache entry was found, but the scan for that entry
                 * did not run to completion.  We'll just remove all
                 * tuples and start again.  It might be tempting to
                 * continue where we left off, but there's no guarantee
                 * the outer node will produce the tuples in the same
                 * order as it did last time.
                 */
                entry_purge_tuples(node, entry);
            }

            /* Scan the outer node for a tuple to cache */
            outerNode = outerPlanState(node);
            outerslot = ExecProcNode(outerNode);
            if TupIsNull(outerslot) {
                /*
                 * cache_lookup may have returned NULL due to failure to
                 * free enough cache space, so ensure we don't do anything
                 * here that assumes it worked. There's no need to go into
                 * bypass mode here as we're setting mstatus to end of
                 * scan.
                 */
                if likely(!entry.is_null()) {
                    (*entry).complete = true;
                }

                (*node).mstatus = MEMO_END_OF_SCAN;
                return null_mut();
            }

            (*node).entry = entry.cast();

            /*
             * If we failed to create the entry or failed to store the
             * tuple in the entry, then go into bypass mode.
             */
            if unlikely(entry.is_null() || !cache_store_tuple(node, outerslot)) {
                (*node).stats.cache_overflows = (*node).stats.cache_overflows.wrapping_add(1); /* stats update */

                (*node).mstatus = MEMO_CACHE_BYPASS_MODE;

                /*
                 * No need to clear out last_tuple as we'll stay in bypass
                 * mode until the end of the scan.
                 */
            } else {
                /*
                 * If we only expect a single row from this scan then we
                 * can mark that we're not expecting more.  This allows
                 * cache lookups to work even when the scan has not been
                 * executed to completion.
                 */
                (*(*node).entry.cast::<MemoizeEntry>()).complete = (*node).singlerow;
                (*node).mstatus = MEMO_FILLING_CACHE;
            }

            slot = (*node).ss.ps.ps_ResultTupleSlot;
            ExecCopySlot(slot, outerslot);
            slot
        }

        MEMO_CACHE_FETCH_NEXT_TUPLE => {
            /* We shouldn't be in this state if these are not set */
            Assert!(!(*node).entry.is_null());
            Assert!(!(*node).last_tuple.is_null());

            /* Skip to the next tuple to output */
            (*node).last_tuple = (*(*node).last_tuple.cast::<MemoizeTuple>()).next.cast();

            /* No more tuples in the cache */
            if (*node).last_tuple.is_null() {
                (*node).mstatus = MEMO_END_OF_SCAN;
                return null_mut();
            }

            slot = (*node).ss.ps.ps_ResultTupleSlot;
            ExecStoreMinimalTuple(
                (*(*node).last_tuple.cast::<MemoizeTuple>()).mintuple,
                slot,
                false,
            );

            slot
        }

        MEMO_FILLING_CACHE => {
            let outerslot: *mut TupleTableSlot;
            let entry: *mut MemoizeEntry = (*node).entry.cast::<MemoizeEntry>();

            /* entry should already have been set by MEMO_CACHE_LOOKUP */
            Assert!(!entry.is_null());

            /*
             * When in the MEMO_FILLING_CACHE state, we've just had a
             * cache miss and are populating the cache with the current
             * scan tuples.
             */
            outerNode = outerPlanState(node);
            outerslot = ExecProcNode(outerNode);
            if TupIsNull(outerslot) {
                /* No more tuples.  Mark it as complete */
                (*entry).complete = true;
                (*node).mstatus = MEMO_END_OF_SCAN;
                return null_mut();
            }

            /*
             * Validate if the planner properly set the singlerow flag. It
             * should only set that if each cache entry can, at most,
             * return 1 row.
             */
            if unlikely((*entry).complete) {
                elog!(ERROR, "cache entry already complete");
            }

            /* Record the tuple in the current cache entry */
            if unlikely(!cache_store_tuple(node, outerslot)) {
                /* Couldn't store it?  Handle overflow */
                (*node).stats.cache_overflows = (*node).stats.cache_overflows.wrapping_add(1); /* stats update */

                (*node).mstatus = MEMO_CACHE_BYPASS_MODE;

                /*
                 * No need to clear out entry or last_tuple as we'll stay
                 * in bypass mode until the end of the scan.
                 */
            }

            slot = (*node).ss.ps.ps_ResultTupleSlot;
            ExecCopySlot(slot, outerslot);
            slot
        }

        MEMO_CACHE_BYPASS_MODE => {
            let outerslot: *mut TupleTableSlot;

            /*
             * When in bypass mode we just continue to read tuples without
             * caching.  We need to wait until the next rescan before we
             * can come out of this mode.
             */
            outerNode = outerPlanState(node);
            outerslot = ExecProcNode(outerNode);
            if TupIsNull(outerslot) {
                (*node).mstatus = MEMO_END_OF_SCAN;
                return null_mut();
            }

            slot = (*node).ss.ps.ps_ResultTupleSlot;
            ExecCopySlot(slot, outerslot);
            slot
        }

        MEMO_END_OF_SCAN => {
            /*
             * We've already returned NULL for this scan, but just in case
             * something calls us again by mistake.
             */
            null_mut()
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized memoize state: %d",
                (*node).mstatus as c_int
            );
        }
    } /* switch */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitMemoize(
    node: *mut Memoize,
    estate: *mut EState,
    eflags: c_int,
) -> *mut MemoizeState {
    pg_func!(ExecInitMemoize);
    let mstate: *mut MemoizeState = makeNode::<MemoizeState>(T_MemoizeState);
    let outerNode: *mut Plan;
    let mut i: c_int;
    let nkeys: c_int;
    let eqfuncoids: *mut Oid;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    (*mstate).ss.ps.plan = node as *mut Plan;
    (*mstate).ss.ps.state = estate;
    (*mstate).ss.ps.ExecProcNode = Some(ExecMemoize);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*mstate).ss.ps);

    outerNode = outerPlan(node);
    /* outerPlanState(mstate) = */
    (*(mstate as *mut PlanState)).lefttree = ExecInitNode(outerNode, estate, eflags);

    /*
     * Initialize return slot and type. No need to initialize projection info
     * because this node doesn't do projections.
     */
    ExecInitResultTupleSlotTL(&raw mut (*mstate).ss.ps, &raw const TTSOpsMinimalTuple);
    (*mstate).ss.ps.ps_ProjInfo = null_mut();

    /*
     * Initialize scan slot and type.
     */
    ExecCreateScanSlotFromOuterPlan(estate, &raw mut (*mstate).ss, &raw const TTSOpsMinimalTuple);

    /*
     * Set the state machine to lookup the cache.  We won't find anything
     * until we cache something, but this saves a special case to create the
     * first entry.
     */
    (*mstate).mstatus = MEMO_CACHE_LOOKUP;

    nkeys = (*node).numKeys;
    (*mstate).nkeys = nkeys;
    (*mstate).hashkeydesc = ExecTypeFromExprList((*node).param_exprs);
    (*mstate).tableslot =
        MakeSingleTupleTableSlot((*mstate).hashkeydesc, &raw const TTSOpsMinimalTuple);
    (*mstate).probeslot = MakeSingleTupleTableSlot((*mstate).hashkeydesc, &raw const TTSOpsVirtual);

    (*mstate).param_exprs =
        palloc((nkeys as Size).wrapping_mul(size_of::<*mut ExprState>())) as *mut *mut ExprState;
    (*mstate).collations = (*node).collations; /* Just point directly to the plan
     * data */
    (*mstate).hashfunctions =
        palloc((nkeys as Size).wrapping_mul(size_of::<FmgrInfo>())) as *mut FmgrInfo;

    eqfuncoids = palloc((nkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

    i = 0;
    while i < nkeys {
        let hashop: Oid = *(*node).hashOperators.offset(i as isize);
        let mut left_hashfn: Oid = 0;
        let mut right_hashfn: Oid = 0;
        let param_expr: *mut Expr = list_nth((*node).param_exprs, i) as *mut Expr;

        if !get_op_hash_functions(hashop, &raw mut left_hashfn, &raw mut right_hashfn) {
            elog!(
                ERROR,
                "could not find hash function for hash operator %u",
                hashop
            );
        }

        fmgr_info(left_hashfn, (*mstate).hashfunctions.offset(i as isize));

        *(*mstate).param_exprs.offset(i as isize) =
            ExecInitExpr(param_expr, mstate as *mut PlanState);
        *eqfuncoids.offset(i as isize) = get_opcode(hashop);
        i += 1;
    }

    (*mstate).cache_eq_expr = ExecBuildParamSetEqual(
        (*mstate).hashkeydesc,
        &raw const TTSOpsMinimalTuple,
        &raw const TTSOpsVirtual,
        eqfuncoids,
        (*node).collations,
        (*node).param_exprs,
        mstate as *mut PlanState,
    );

    pfree(eqfuncoids as *mut c_void);
    (*mstate).mem_used = 0;

    /* Limit the total memory consumed by the cache to this */
    (*mstate).mem_limit = get_hash_memory_limit() as uint64;

    /* A memory context dedicated for the cache */
    (*mstate).tableContext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"MemoizeHashTable",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    dlist_init(&raw mut (*mstate).lru_list);
    (*mstate).last_tuple = null_mut();
    (*mstate).entry = null_mut();

    /*
     * Mark if we can assume the cache entry is completed after we get the
     * first record for it.  Some callers might not call us again after
     * getting the first match. e.g. A join operator performing a unique join
     * is able to skip to the next outer tuple after getting the first
     * matching inner tuple.  In this case, the cache entry is complete after
     * getting the first tuple.  This allows us to mark it as so.
     */
    (*mstate).singlerow = (*node).singlerow;
    (*mstate).keyparamids = (*node).keyparamids;

    /*
     * Record if the cache keys should be compared bit by bit, or logically
     * using the type's hash equality operator
     */
    (*mstate).binary_mode = (*node).binary_mode;

    /* Zero the statistics counters */
    memset(
        &raw mut (*mstate).stats as *mut c_void,
        0,
        size_of::<MemoizeInstrumentation>(),
    );

    /*
     * Because it may require a large allocation, we delay building of the
     * hash table until executor run.
     */
    (*mstate).hashtable = null_mut();

    mstate
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndMemoize(node: *mut MemoizeState) {
    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        /* Validate the memory accounting code is correct in assert builds. */
        if !(*node).hashtable.is_null() {
            let mut count: c_int;
            let mut mem: uint64 = 0;
            let mut i: memoize_iterator = memoize_iterator {
                cur: 0,
                end: 0,
                done: false,
            }; /* uninitialized in the C */
            let mut entry: *mut MemoizeEntry;

            memoize_start_iterate((*node).hashtable.cast::<memoize_hash>(), &raw mut i);

            count = 0;
            loop {
                entry = memoize_iterate((*node).hashtable.cast::<memoize_hash>(), &raw mut i);
                if entry.is_null() {
                    break;
                }
                let mut tuple: *mut MemoizeTuple = (*entry).tuplehead;

                mem = mem.wrapping_add(EMPTY_ENTRY_MEMORY_BYTES(entry) as uint64);
                while !tuple.is_null() {
                    mem = mem.wrapping_add(CACHE_TUPLE_BYTES(tuple) as uint64);
                    tuple = (*tuple).next;
                }
                count = count.wrapping_add(1);
            }

            /* int count against the uint32 members: compared as unsigned */
            Assert!(count as uint32 == (*(*node).hashtable.cast::<memoize_hash>()).members);
            Assert!(mem == (*node).mem_used);
        }
    }
    /* #endif */

    /*
     * When ending a parallel worker, copy the statistics gathered by the
     * worker back into shared memory so that it can be picked up by the main
     * process to report in EXPLAIN ANALYZE.
     */
    if !(*node).shared_info.is_null() && IsParallelWorker() {
        let si: *mut MemoizeInstrumentation;

        /* Make mem_peak available for EXPLAIN */
        if (*node).stats.mem_peak == 0 {
            (*node).stats.mem_peak = (*node).mem_used;
        }

        Assert!(ParallelWorkerNumber < (*(*node).shared_info).num_workers);
        /* &node->shared_info->sinstrument[ParallelWorkerNumber], through the flexible array member */
        si = (&raw mut (*(*node).shared_info).sinstrument)
            .cast::<MemoizeInstrumentation>()
            .offset(ParallelWorkerNumber as isize);

        /*
         * Gather and GatherMerge spin up new workers on rescan, so add these
         * counters to accumulate the values over all scans.
         */
        (*si).cache_hits = (*si).cache_hits.wrapping_add((*node).stats.cache_hits);
        (*si).cache_misses = (*si).cache_misses.wrapping_add((*node).stats.cache_misses);
        (*si).cache_evictions = (*si)
            .cache_evictions
            .wrapping_add((*node).stats.cache_evictions);
        (*si).cache_overflows = (*si)
            .cache_overflows
            .wrapping_add((*node).stats.cache_overflows);
        (*si).mem_peak = Max((*si).mem_peak, (*node).stats.mem_peak);
    }

    /* Remove the cache context */
    MemoryContextDelete((*node).tableContext);

    /*
     * shut down the subplan
     */
    ExecEndNode(outerPlanState(node));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanMemoize(node: *mut MemoizeState) {
    let outerPlan: *mut PlanState = outerPlanState(node);

    /* Mark that we must lookup the cache for a new set of parameters */
    (*node).mstatus = MEMO_CACHE_LOOKUP;

    /* nullify pointers used for the last scan */
    (*node).entry = null_mut();
    (*node).last_tuple = null_mut();

    /*
     * if chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.
     */
    if (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }

    /*
     * Purge the entire cache if a parameter changed that is not part of the
     * cache key.
     */
    if bms_nonempty_difference((*outerPlan).chgParam, (*node).keyparamids) {
        cache_purge_all(node);
    }
}

/*
 * ExecEstimateCacheEntryOverheadBytes
 *		For use in the query planner to help it estimate the amount of memory
 *		required to store a single entry in the cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEstimateCacheEntryOverheadBytes(ntuples: f64) -> f64 {
    /* the size_t sum of the first two, then converted to double */
    (size_of::<MemoizeEntry>() + size_of::<MemoizeKey>()) as f64
        + size_of::<MemoizeTuple>() as f64 * ntuples
}

/* ----------------------------------------------------------------
 *						Parallel Query Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		ExecMemoizeEstimate
 *
 *		Estimate space required to propagate memoize statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMemoizeEstimate(node: *mut MemoizeState, pcxt: *mut ParallelContext) {
    let mut size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = mul_size(
        (*pcxt).nworkers as Size,
        size_of::<MemoizeInstrumentation>(),
    );
    size = add_size(size, offset_of!(SharedMemoizeInfo, sinstrument));
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecMemoizeInitializeDSM
 *
 *		Initialize DSM space for memoize statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMemoizeInitializeDSM(
    node: *mut MemoizeState,
    pcxt: *mut ParallelContext,
) {
    let size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = offset_of!(SharedMemoizeInfo, sinstrument)
        .wrapping_add(((*pcxt).nworkers as Size).wrapping_mul(size_of::<MemoizeInstrumentation>()));
    (*node).shared_info = shm_toc_allocate((*pcxt).toc, size) as *mut SharedMemoizeInfo;
    /* ensure any unfilled slots will contain zeroes */
    memset((*node).shared_info as *mut c_void, 0, size);
    (*(*node).shared_info).num_workers = (*pcxt).nworkers;
    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        (*node).shared_info as *mut c_void,
    );
}

/* ----------------------------------------------------------------
 *		ExecMemoizeInitializeWorker
 *
 *		Attach worker to DSM space for memoize statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMemoizeInitializeWorker(
    node: *mut MemoizeState,
    pwcxt: *mut ParallelWorkerContext,
) {
    (*node).shared_info = shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        true,
    ) as *mut SharedMemoizeInfo;
}

/* ----------------------------------------------------------------
 *		ExecMemoizeRetrieveInstrumentation
 *
 *		Transfer memoize statistics from DSM to private memory.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMemoizeRetrieveInstrumentation(node: *mut MemoizeState) {
    let size: Size;
    let si: *mut SharedMemoizeInfo;

    if (*node).shared_info.is_null() {
        return;
    }

    size = offset_of!(SharedMemoizeInfo, sinstrument).wrapping_add(
        ((*(*node).shared_info).num_workers as Size)
            .wrapping_mul(size_of::<MemoizeInstrumentation>()),
    );
    si = palloc(size) as *mut SharedMemoizeInfo;
    memcpy(
        si as *mut c_void,
        (*node).shared_info as *const c_void,
        size,
    );
    (*node).shared_info = si;
}
