/*-------------------------------------------------------------------------
 *
 * spccache.rs
 *	  Tablespace cache management.
 *
 * We cache the parsed version of spcoptions for each tablespace to avoid
 * needing to reparse on every lookup.  Right now, there doesn't appear to
 * be a measurable performance gain from doing this, but that might change
 * in the future as we add more options.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/spccache.rs
 *
 * Ported from spccache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(get_tablespace_page_costs(_, _, _));
pg_check_decl!(get_tablespace_io_concurrency(_));
pg_check_decl!(get_tablespace_maintenance_io_concurrency(_));

/* Hash table for information about each tablespace */
static mut TableSpaceCacheHash: *mut HTAB = null_mut();

#[repr(C)]
struct TableSpaceCacheEntry {
    oid: Oid,                  /* lookup key - must be first */
    opts: *mut TableSpaceOpts, /* options, or NULL if none */
}

/* The C's layout: sizeof and offsetof from the C compiler. */
const _: () = assert!(size_of::<TableSpaceCacheEntry>() == 16);
const _: () = assert!(offset_of!(TableSpaceCacheEntry, oid) == 0);
const _: () = assert!(offset_of!(TableSpaceCacheEntry, opts) == 8);

/*
 * InvalidateTableSpaceCacheCallback
 *		Flush all cache entries when pg_tablespace is updated.
 *
 * When pg_tablespace is updated, we must flush the cache entry at least
 * for that tablespace.  Currently, we just flush them all.  This is quick
 * and easy and doesn't cost much, since there shouldn't be terribly many
 * tablespaces, nor do we expect them to be frequently modified.
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* the arguments are unused, as in the C */
unsafe extern "C" fn InvalidateTableSpaceCacheCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    pg_func!(InvalidateTableSpaceCacheCallback);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut spc: *mut TableSpaceCacheEntry;

    hash_seq_init(status.as_mut_ptr(), TableSpaceCacheHash);
    loop {
        spc = hash_seq_search(status.as_mut_ptr()) as *mut TableSpaceCacheEntry;
        if spc.is_null() {
            break;
        }
        if !(*spc).opts.is_null() {
            pfree((*spc).opts as *mut c_void);
        }
        if hash_search(
            TableSpaceCacheHash,
            &raw const (*spc).oid as *const c_void,
            HASH_REMOVE,
            null_mut(),
        )
        .is_null()
        {
            elog!(ERROR, "hash table corrupted");
        }
    }
}

/*
 * InitializeTableSpaceCache
 *		Initialize the tablespace cache.
 */
unsafe fn InitializeTableSpaceCache() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    /* Initialize the hash table. */
    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<TableSpaceCacheEntry>();
    TableSpaceCacheHash = hash_create(
        c"TableSpace cache".as_ptr(),
        16,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );

    /* Make sure we've initialized CacheMemoryContext. */
    if CacheMemoryContext.is_null() {
        CreateCacheMemoryContext();
    }

    /* Watch for invalidation events. */
    CacheRegisterSyscacheCallback(
        TABLESPACEOID,
        Some(InvalidateTableSpaceCacheCallback),
        0 as Datum,
    );
}

/*
 * get_tablespace
 *		Fetch TableSpaceCacheEntry structure for a specified table OID.
 *
 * Pointers returned by this function should not be stored, since a cache
 * flush will invalidate them.
 */
unsafe fn get_tablespace(mut spcid: Oid) -> *mut TableSpaceCacheEntry {
    let mut spc: *mut TableSpaceCacheEntry;
    let tp: HeapTuple;
    let opts: *mut TableSpaceOpts;

    /*
     * Since spcid is always from a pg_class tuple, InvalidOid implies the
     * default.
     */
    if spcid == InvalidOid {
        spcid = MyDatabaseTableSpace;
    }

    /* Find existing cache entry, if any. */
    if TableSpaceCacheHash.is_null() {
        InitializeTableSpaceCache();
    }
    spc = hash_search(
        TableSpaceCacheHash,
        &raw const spcid as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut TableSpaceCacheEntry;
    if !spc.is_null() {
        return spc;
    }

    /*
     * Not found in TableSpace cache.  Check catcache.  If we don't find a
     * valid HeapTuple, it must mean someone has managed to request tablespace
     * details for a non-existent tablespace.  We'll just treat that case as
     * if no options were specified.
     */
    tp = SearchSysCache1(TABLESPACEOID, ObjectIdGetDatum(spcid));
    if !HeapTupleIsValid(tp) {
        opts = null_mut();
    } else {
        let datum: Datum;
        let mut isNull: bool = false;

        datum = SysCacheGetAttr(
            TABLESPACEOID,
            tp,
            Anum_pg_tablespace_spcoptions as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            opts = null_mut();
        } else {
            let bytea_opts: *mut bytea = tablespace_reloptions(datum, false);

            opts =
                MemoryContextAlloc(CacheMemoryContext, VARSIZE(bytea_opts)) as *mut TableSpaceOpts;
            memcpy(
                opts as *mut c_void,
                bytea_opts as *const c_void,
                VARSIZE(bytea_opts),
            );
        }
        ReleaseSysCache(tp);
    }

    /*
     * Now create the cache entry.  It's important to do this only after
     * reading the pg_tablespace entry, since doing so could cause a cache
     * flush.
     */
    spc = hash_search(
        TableSpaceCacheHash,
        &raw const spcid as *const c_void,
        HASH_ENTER,
        null_mut(),
    ) as *mut TableSpaceCacheEntry;
    (*spc).opts = opts;
    spc
}

/*
 * get_tablespace_page_costs
 *		Return random and/or sequential page costs for a given tablespace.
 *
 *		This value is not locked by the transaction, so this value may
 *		be changed while a SELECT that has used these values for planning
 *		is still executing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tablespace_page_costs(
    spcid: Oid,
    spc_random_page_cost: *mut f64,
    spc_seq_page_cost: *mut f64,
) {
    let spc: *mut TableSpaceCacheEntry = get_tablespace(spcid);

    Assert!(!spc.is_null());

    if !spc_random_page_cost.is_null() {
        if (*spc).opts.is_null() || (*(*spc).opts).random_page_cost < 0.0 {
            *spc_random_page_cost = random_page_cost;
        } else {
            *spc_random_page_cost = (*(*spc).opts).random_page_cost;
        }
    }

    if !spc_seq_page_cost.is_null() {
        if (*spc).opts.is_null() || (*(*spc).opts).seq_page_cost < 0.0 {
            *spc_seq_page_cost = seq_page_cost;
        } else {
            *spc_seq_page_cost = (*(*spc).opts).seq_page_cost;
        }
    }
}

/*
 * get_tablespace_io_concurrency
 *
 *		This value is not locked by the transaction, so this value may
 *		be changed while a SELECT that has used these values for planning
 *		is still executing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tablespace_io_concurrency(spcid: Oid) -> c_int {
    let spc: *mut TableSpaceCacheEntry = get_tablespace(spcid);

    if (*spc).opts.is_null() || (*(*spc).opts).effective_io_concurrency < 0 {
        effective_io_concurrency
    } else {
        (*(*spc).opts).effective_io_concurrency
    }
}

/*
 * get_tablespace_maintenance_io_concurrency
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tablespace_maintenance_io_concurrency(spcid: Oid) -> c_int {
    let spc: *mut TableSpaceCacheEntry = get_tablespace(spcid);

    if (*spc).opts.is_null() || (*(*spc).opts).maintenance_io_concurrency < 0 {
        maintenance_io_concurrency
    } else {
        (*(*spc).opts).maintenance_io_concurrency
    }
}
