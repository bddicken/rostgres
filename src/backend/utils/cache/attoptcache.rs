/*-------------------------------------------------------------------------
 *
 * attoptcache.rs
 *	  Attribute options cache management.
 *
 * Attribute options are cached separately from the fixed-size portion of
 * pg_attribute entries, which are handled by the relcache.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/attoptcache.rs
 *
 * Ported from attoptcache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(get_attribute_options(_, _));

/* Hash table for information about each attribute's options */
static mut AttoptCacheHash: *mut HTAB = null_mut();

/* attrelid and attnum form the lookup key, and must appear first */
#[repr(C)]
struct AttoptCacheKey {
    attrelid: Oid,
    attnum: c_int,
}

#[repr(C)]
struct AttoptCacheEntry {
    key: AttoptCacheKey,      /* lookup key - must be first */
    opts: *mut AttributeOpts, /* options, or NULL if none */
}

/* The C's layouts: sizeof and offsetof from the C compiler. */
const _: () = assert!(size_of::<AttoptCacheKey>() == 8);
const _: () = assert!(offset_of!(AttoptCacheKey, attrelid) == 0);
const _: () = assert!(offset_of!(AttoptCacheKey, attnum) == 4);
const _: () = assert!(size_of::<AttoptCacheEntry>() == 16);
const _: () = assert!(offset_of!(AttoptCacheEntry, key) == 0);
const _: () = assert!(offset_of!(AttoptCacheEntry, opts) == 8);

/*
 * InvalidateAttoptCacheCallback
 *		Flush cache entry (or entries) when pg_attribute is updated.
 *
 * When pg_attribute is updated, we must flush the cache entry at least
 * for that attribute.
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* arg and cacheid are unused, as in the C */
unsafe extern "C" fn InvalidateAttoptCacheCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    pg_func!(InvalidateAttoptCacheCallback);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut attopt: *mut AttoptCacheEntry;

    /*
     * By convention, zero hash value is passed to the callback as a sign that
     * it's time to invalidate the whole cache. See sinval.c, inval.c and
     * InvalidateSystemCachesExtended().
     */
    if hashvalue == 0 {
        hash_seq_init(status.as_mut_ptr(), AttoptCacheHash);
    } else {
        hash_seq_init_with_hash_value(status.as_mut_ptr(), AttoptCacheHash, hashvalue);
    }

    loop {
        attopt = hash_seq_search(status.as_mut_ptr()) as *mut AttoptCacheEntry;
        if attopt.is_null() {
            break;
        }
        if !(*attopt).opts.is_null() {
            pfree((*attopt).opts as *mut c_void);
        }
        if hash_search(
            AttoptCacheHash,
            &raw const (*attopt).key as *const c_void,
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
 * Hash function compatible with two-arg system cache hash function.
 *
 * A static function, but installed in the hash table as a C function
 * pointer (HashValueFunc), so it has the C ABI.
 */
#[allow(unused_variables)] /* keysize is used only in an Assert */
unsafe extern "C" fn relatt_cache_syshash(key: *const c_void, keysize: Size) -> uint32 {
    let ckey: *const AttoptCacheKey = key as *const AttoptCacheKey;

    Assert!(keysize == size_of::<AttoptCacheKey>());
    GetSysCacheHashValue2(
        ATTNUM,
        ObjectIdGetDatum((*ckey).attrelid),
        Int32GetDatum((*ckey).attnum),
    )
}

/*
 * InitializeAttoptCache
 *		Initialize the attribute options cache.
 */
unsafe fn InitializeAttoptCache() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    /* Initialize the hash table. */
    (*ctl.as_mut_ptr()).keysize = size_of::<AttoptCacheKey>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<AttoptCacheEntry>();

    /*
     * AttoptCacheEntry takes hash value from the system cache. For
     * AttoptCacheHash we use the same hash in order to speedup search by hash
     * value. This is used by hash_seq_init_with_hash_value().
     */
    (*ctl.as_mut_ptr()).hash = Some(relatt_cache_syshash);

    AttoptCacheHash = hash_create(
        c"Attopt cache".as_ptr(),
        256,
        ctl.as_ptr(),
        HASH_ELEM | HASH_FUNCTION,
    );

    /* Make sure we've initialized CacheMemoryContext. */
    if CacheMemoryContext.is_null() {
        CreateCacheMemoryContext();
    }

    /* Watch for invalidation events. */
    CacheRegisterSyscacheCallback(ATTNUM, Some(InvalidateAttoptCacheCallback), 0 as Datum);
}

/*
 * get_attribute_options
 *		Fetch attribute options for a specified table OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_attribute_options(attrelid: Oid, attnum: c_int) -> *mut AttributeOpts {
    let mut key = MaybeUninit::<AttoptCacheKey>::uninit();
    let mut attopt: *mut AttoptCacheEntry;
    let result: *mut AttributeOpts;
    let tp: HeapTuple;

    /* Find existing cache entry, if any. */
    if AttoptCacheHash.is_null() {
        InitializeAttoptCache();
    }
    memset(
        key.as_mut_ptr() as *mut c_void,
        0,
        size_of::<AttoptCacheKey>(),
    ); /* make sure any padding bits are unset */
    (*key.as_mut_ptr()).attrelid = attrelid;
    (*key.as_mut_ptr()).attnum = attnum;
    attopt = hash_search(
        AttoptCacheHash,
        key.as_ptr() as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut AttoptCacheEntry;

    /* Not found in Attopt cache.  Construct new cache entry. */
    if attopt.is_null() {
        let opts: *mut AttributeOpts;

        tp = SearchSysCache2(
            ATTNUM,
            ObjectIdGetDatum(attrelid),
            Int16GetDatum(attnum as int16),
        );

        /*
         * If we don't find a valid HeapTuple, it must mean someone has
         * managed to request attribute details for a non-existent attribute.
         * We treat that case as if no options were specified.
         */
        if !HeapTupleIsValid(tp) {
            opts = null_mut();
        } else {
            let datum: Datum;
            let mut isNull: bool = false;

            datum = SysCacheGetAttr(
                ATTNUM,
                tp,
                Anum_pg_attribute_attoptions as AttrNumber,
                &raw mut isNull,
            );
            if isNull {
                opts = null_mut();
            } else {
                let bytea_opts: *mut bytea = attribute_reloptions(datum, false);

                opts = MemoryContextAlloc(CacheMemoryContext, VARSIZE(bytea_opts))
                    as *mut AttributeOpts;
                memcpy(
                    opts as *mut c_void,
                    bytea_opts as *const c_void,
                    VARSIZE(bytea_opts),
                );
            }
            ReleaseSysCache(tp);
        }

        /*
         * It's important to create the actual cache entry only after reading
         * pg_attribute, since the read could cause a cache flush.
         */
        attopt = hash_search(
            AttoptCacheHash,
            key.as_ptr() as *const c_void,
            HASH_ENTER,
            null_mut(),
        ) as *mut AttoptCacheEntry;
        (*attopt).opts = opts;
    }

    /* Return results in caller's memory context. */
    if (*attopt).opts.is_null() {
        return null_mut();
    }
    result = palloc(VARSIZE((*attopt).opts)) as *mut AttributeOpts;
    memcpy(
        result as *mut c_void,
        (*attopt).opts as *const c_void,
        VARSIZE((*attopt).opts),
    );
    result
}
