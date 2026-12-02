/*-------------------------------------------------------------------------
 *
 * syscache.rs
 *	  System cache management routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/syscache.rs
 *
 * Ported from syscache.c.
 *
 * NOTES
 *	  These routines allow the parser/planner/executor to perform
 *	  rapid lookups on the contents of the system catalogs.
 *
 *	  see utils/syscache.h for a list of the cache IDs
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(InitCatalogCache());
pg_check_decl!(InitCatalogCachePhase2());
pg_check_decl!(SearchSysCache(_, _, _, _, _));
pg_check_decl!(SearchSysCache1(_, _));
pg_check_decl!(SearchSysCache2(_, _, _));
pg_check_decl!(SearchSysCache3(_, _, _, _));
pg_check_decl!(SearchSysCache4(_, _, _, _, _));
pg_check_decl!(ReleaseSysCache(_));
pg_check_decl!(SearchSysCacheLocked1(_, _));
pg_check_decl!(SearchSysCacheCopy(_, _, _, _, _));
pg_check_decl!(SearchSysCacheLockedCopy1(_, _));
pg_check_decl!(SearchSysCacheExists(_, _, _, _, _));
pg_check_decl!(GetSysCacheOid(_, _, _, _, _, _));
pg_check_decl!(SearchSysCacheAttName(_, _));
pg_check_decl!(SearchSysCacheCopyAttName(_, _));
pg_check_decl!(SearchSysCacheExistsAttName(_, _));
pg_check_decl!(SearchSysCacheAttNum(_, _));
pg_check_decl!(SearchSysCacheCopyAttNum(_, _));
pg_check_decl!(SysCacheGetAttr(_, _, _, _));
pg_check_decl!(SysCacheGetAttrNotNull(_, _, _));
pg_check_decl!(GetSysCacheHashValue(_, _, _, _, _));
pg_check_decl!(SearchSysCacheList(_, _, _, _, _));
pg_check_decl!(SysCacheInvalidate(_, _));
pg_check_decl!(RelationInvalidatesSnapshotsOnly(_));
pg_check_decl!(RelationHasSysCache(_));
pg_check_decl!(RelationSupportsSysCache(_));

/*---------------------------------------------------------------------------

    Adding system caches:

    There must be a unique index underlying each syscache (ie, an index
    whose key is the same as that of the cache).  If there is not one
    already, add the definition for it to include/catalog/pg_*.h using
    DECLARE_UNIQUE_INDEX.
    (Adding an index requires a catversion.h update, while simply
    adding/deleting caches only requires a recompile.)

    Add a MAKE_SYSCACHE call to the same pg_*.h file specifying the name of
    your cache, the underlying index, and the initial number of hash buckets.

    The number of hash buckets must be a power of 2.  It's reasonable to
    set this to the number of entries that might be in the particular cache
    in a medium-size database.

    Finally, any place your relation gets heap_insert() or
    heap_update() calls, use CatalogTupleInsert() or CatalogTupleUpdate()
    instead, which also update indexes.  The heap_* calls do not do that.

*---------------------------------------------------------------------------
*/

/*
 *		struct cachedesc: information defining a single syscache
 */
#[repr(C)]
struct cachedesc {
    reloid: Oid,     /* OID of the relation being cached */
    indoid: Oid,     /* OID of index relation for this cache */
    nkeys: c_int,    /* # of keys needed for cache lookup */
    key: [c_int; 4], /* attribute numbers of key attrs */
    nbuckets: c_int, /* number of hash buckets for this cache */
}

/* The C's layout: sizeof and offsetof from the C compiler. */
const _: () = assert!(size_of::<cachedesc>() == 32);
const _: () = assert!(offset_of!(cachedesc, reloid) == 0);
const _: () = assert!(offset_of!(cachedesc, indoid) == 4);
const _: () = assert!(offset_of!(cachedesc, nkeys) == 8);
const _: () = assert!(offset_of!(cachedesc, key) == 12);
const _: () = assert!(offset_of!(cachedesc, nbuckets) == 28);

/*
 * Macro to provide nkeys and key array with convenient syntax.
 *
 * #define KEY(...) VA_ARGS_NARGS(__VA_ARGS__), { __VA_ARGS__ }
 *
 * src/pg_sys/build.rs expands KEY() while it turns the header into the
 * macro syscache_info!(): nkeys is the number of its arguments, and key[]
 * holds them, zero-filled to four, as the C initializer leaves it.
 */

/* #include "catalog/syscache_info.h" */
syscache_info!();

const _: () = assert!(
    cacheinfo.len() == SysCacheSize as usize,
    "SysCacheSize does not match syscache.c's array"
);

static mut SysCache: [*mut CatCache; SysCacheSize as usize] = [null_mut(); SysCacheSize as usize];

/* PG_USED_FOR_ASSERTS_ONLY */
static mut CacheInitialized: bool = false;

/* Sorted array of OIDs of tables that have caches on them */
static mut SysCacheRelationOid: [Oid; SysCacheSize as usize] = [0; SysCacheSize as usize];
static mut SysCacheRelationOidSize: c_int = 0;

/* Sorted array of OIDs of tables and indexes used by caches */
static mut SysCacheSupportingRelOid: [Oid; (SysCacheSize * 2) as usize] =
    [0; (SysCacheSize * 2) as usize];
static mut SysCacheSupportingRelOidSize: c_int = 0;

/*
 * SysCache[cacheId], as the C reads it: an element of the array, with no
 * bounds check of the index beyond the C's own Asserts and tests.
 */
#[inline(always)]
unsafe fn SysCache_at(cacheId: SysCacheIdentifier) -> *mut CatCache {
    *(&raw const SysCache)
        .cast::<*mut CatCache>()
        .offset(cacheId as isize)
}

/*
 * InitCatalogCache - initialize the caches
 *
 * Note that no database access is done here; we only allocate memory
 * and initialize the cache structure.  Interrogation of the database
 * to complete initialization of a cache happens upon first use
 * of that cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitCatalogCache() {
    pg_func!(InitCatalogCache);
    let mut cacheId: SysCacheIdentifier;

    Assert!(!CacheInitialized);

    SysCacheSupportingRelOidSize = 0;
    SysCacheRelationOidSize = SysCacheSupportingRelOidSize;

    cacheId = 0;
    while cacheId < SysCacheSize {
        /*
         * Assert that every enumeration value defined in syscache.h has been
         * populated in the cacheinfo array.
         */
        Assert!(OidIsValid(cacheinfo[cacheId as usize].reloid));
        Assert!(OidIsValid(cacheinfo[cacheId as usize].indoid));
        /* .nbuckets and .key[] are checked by InitCatCache() */

        SysCache[cacheId as usize] = InitCatCache(
            cacheId,
            cacheinfo[cacheId as usize].reloid,
            cacheinfo[cacheId as usize].indoid,
            cacheinfo[cacheId as usize].nkeys,
            (&raw const cacheinfo[cacheId as usize].key).cast::<c_int>(),
            cacheinfo[cacheId as usize].nbuckets,
        );
        if SysCache[cacheId as usize].is_null() {
            elog!(
                ERROR,
                "could not initialize cache %u (%d)",
                cacheinfo[cacheId as usize].reloid,
                cacheId
            );
        }
        /* Accumulate data for OID lists, too */
        SysCacheRelationOid[SysCacheRelationOidSize as usize] = cacheinfo[cacheId as usize].reloid;
        SysCacheRelationOidSize += 1;
        SysCacheSupportingRelOid[SysCacheSupportingRelOidSize as usize] =
            cacheinfo[cacheId as usize].reloid;
        SysCacheSupportingRelOidSize += 1;
        SysCacheSupportingRelOid[SysCacheSupportingRelOidSize as usize] =
            cacheinfo[cacheId as usize].indoid;
        SysCacheSupportingRelOidSize += 1;
        /* see comments for RelationInvalidatesSnapshotsOnly */
        Assert!(!RelationInvalidatesSnapshotsOnly(
            cacheinfo[cacheId as usize].reloid
        ));
        cacheId += 1;
    }

    Assert!(SysCacheRelationOidSize as usize <= SysCacheSize as usize);
    Assert!(SysCacheSupportingRelOidSize as usize <= (SysCacheSize * 2) as usize);

    /* Sort and de-dup OID arrays, so we can use binary search. */
    qsort(
        (&raw mut SysCacheRelationOid).cast::<Oid>(),
        SysCacheRelationOidSize as usize,
        size_of::<Oid>(),
        oid_compare,
    );
    SysCacheRelationOidSize = qunique(
        (&raw mut SysCacheRelationOid).cast::<Oid>(),
        SysCacheRelationOidSize as usize,
        size_of::<Oid>(),
        oid_compare,
    ) as c_int;

    qsort(
        (&raw mut SysCacheSupportingRelOid).cast::<Oid>(),
        SysCacheSupportingRelOidSize as usize,
        size_of::<Oid>(),
        oid_compare,
    );
    SysCacheSupportingRelOidSize = qunique(
        (&raw mut SysCacheSupportingRelOid).cast::<Oid>(),
        SysCacheSupportingRelOidSize as usize,
        size_of::<Oid>(),
        oid_compare,
    ) as c_int;

    CacheInitialized = true;
}

/*
 * InitCatalogCachePhase2 - finish initializing the caches
 *
 * Finish initializing all the caches, including necessary database
 * access.
 *
 * This is *not* essential; normally we allow syscaches to be initialized
 * on first use.  However, it is useful as a mechanism to preload the
 * relcache with entries for the most-commonly-used system catalogs.
 * Therefore, we invoke this routine when we need to write a new relcache
 * init file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitCatalogCachePhase2() {
    let mut cacheId: SysCacheIdentifier;

    Assert!(CacheInitialized);

    cacheId = 0;
    while cacheId < SysCacheSize {
        InitCatCachePhase2(SysCache[cacheId as usize], true);
        cacheId += 1;
    }
}

/*
 * SearchSysCache
 *
 *	A layer on top of SearchCatCache that does the initialization and
 *	key-setting for you.
 *
 *	Returns the cache copy of the tuple if one is found, NULL if not.
 *	The tuple is the 'cache' copy and must NOT be modified!
 *
 *	When the caller is done using the tuple, call ReleaseSysCache()
 *	to release the reference count grabbed by SearchSysCache().  If this
 *	is not done, the tuple will remain locked in cache until end of
 *	transaction, which is tolerable but not desirable.
 *
 *	CAUTION: The tuple that is returned must NOT be freed by the caller!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCache(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> HeapTuple {
    Assert!(cacheId >= 0 && cacheId < SysCacheSize && !SysCache_at(cacheId).is_null());

    SearchCatCache(SysCache_at(cacheId), key1, key2, key3, key4)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCache1(cacheId: SysCacheIdentifier, key1: Datum) -> HeapTuple {
    Assert!(cacheId >= 0 && cacheId < SysCacheSize && !SysCache_at(cacheId).is_null());
    Assert!((*SysCache_at(cacheId)).cc_nkeys == 1);

    SearchCatCache1(SysCache_at(cacheId), key1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCache2(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
) -> HeapTuple {
    Assert!(cacheId >= 0 && cacheId < SysCacheSize && !SysCache_at(cacheId).is_null());
    Assert!((*SysCache_at(cacheId)).cc_nkeys == 2);

    SearchCatCache2(SysCache_at(cacheId), key1, key2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCache3(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
) -> HeapTuple {
    Assert!(cacheId >= 0 && cacheId < SysCacheSize && !SysCache_at(cacheId).is_null());
    Assert!((*SysCache_at(cacheId)).cc_nkeys == 3);

    SearchCatCache3(SysCache_at(cacheId), key1, key2, key3)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCache4(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> HeapTuple {
    Assert!(cacheId >= 0 && cacheId < SysCacheSize && !SysCache_at(cacheId).is_null());
    Assert!((*SysCache_at(cacheId)).cc_nkeys == 4);

    SearchCatCache4(SysCache_at(cacheId), key1, key2, key3, key4)
}

/*
 * ReleaseSysCache
 *		Release previously grabbed reference count on a tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseSysCache(tuple: HeapTuple) {
    ReleaseCatCache(tuple);
}

/*
 * SearchSysCacheLocked1
 *
 * Combine SearchSysCache1() with acquiring a LOCKTAG_TUPLE at mode
 * InplaceUpdateTupleLock.  This is a tool for complying with the
 * README.tuplock section "Locking to write inplace-updated tables".  After
 * the caller's heap_update(), it should UnlockTuple(InplaceUpdateTupleLock)
 * and ReleaseSysCache().
 *
 * The returned tuple may be the subject of an uncommitted update, so this
 * doesn't prevent the "tuple concurrently updated" error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheLocked1(
    cacheId: SysCacheIdentifier,
    key1: Datum,
) -> HeapTuple {
    let cache: *mut CatCache = SysCache_at(cacheId);
    let mut tid = MaybeUninit::<ItemPointerData>::uninit();
    let mut tag = MaybeUninit::<LOCKTAG>::uninit();

    /*----------
     * Since inplace updates may happen just before our LockTuple(), we must
     * return content acquired after LockTuple() of the TID we return.  If we
     * just fetched twice instead of looping, the following sequence would
     * defeat our locking:
     *
     * GRANT:   SearchSysCache1() = TID (1,5)
     * GRANT:   LockTuple(pg_class, (1,5))
     * [no more inplace update of (1,5) until we release the lock]
     * CLUSTER: SearchSysCache1() = TID (1,5)
     * CLUSTER: heap_update() = TID (1,8)
     * CLUSTER: COMMIT
     * GRANT:   SearchSysCache1() = TID (1,8)
     * GRANT:   return (1,8) from SearchSysCacheLocked1()
     * VACUUM:  SearchSysCache1() = TID (1,8)
     * VACUUM:  LockTuple(pg_class, (1,8))  # two TIDs now locked for one rel
     * VACUUM:  inplace update
     * GRANT:   heap_update() = (1,9)  # lose inplace update
     *
     * In the happy case, this takes two fetches, one to determine the TID to
     * lock and another to get the content and confirm the TID didn't change.
     *
     * This is valid even if the row gets updated to a new TID, the old TID
     * becomes LP_UNUSED, and the row gets updated back to its old TID.  We'd
     * still hold the right LOCKTAG_TUPLE and a copy of the row captured after
     * the LOCKTAG_TUPLE.
     */
    ItemPointerSetInvalid(tid.as_mut_ptr());
    loop {
        let tuple: HeapTuple;
        let lockmode: LOCKMODE = InplaceUpdateTupleLock as LOCKMODE;

        tuple = SearchSysCache1(cacheId, key1);
        if ItemPointerIsValid(tid.as_ptr()) {
            if !HeapTupleIsValid(tuple) {
                LockRelease(tag.as_ptr(), lockmode, false);
                return tuple;
            }
            if ItemPointerEquals(tid.as_ptr(), &raw const (*tuple).t_self) {
                return tuple;
            }
            LockRelease(tag.as_ptr(), lockmode, false);
        } else if !HeapTupleIsValid(tuple) {
            return tuple;
        }

        tid.write((*tuple).t_self);
        ReleaseSysCache(tuple);

        /*
         * Do like LockTuple(rel, &tid, lockmode).  While cc_relisshared won't
         * change from one iteration to another, it may have been a temporary
         * "false" until our first SearchSysCache1().
         */
        SET_LOCKTAG_TUPLE(
            tag.as_mut_ptr(),
            if (*cache).cc_relisshared {
                InvalidOid
            } else {
                MyDatabaseId
            },
            (*cache).cc_reloid,
            ItemPointerGetBlockNumber(tid.as_ptr()),
            ItemPointerGetOffsetNumber(tid.as_ptr()),
        );
        let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);

        /*
         * If an inplace update just finished, ensure we process the syscache
         * inval.
         *
         * If a heap_update() call just released its LOCKTAG_TUPLE, we'll
         * probably find the old tuple and reach "tuple concurrently updated".
         * If that heap_update() aborts, our LOCKTAG_TUPLE blocks inplace
         * updates while our caller works.
         */
        AcceptInvalidationMessages();
    }
}

/*
 * SearchSysCacheCopy
 *
 * A convenience routine that does SearchSysCache and (if successful)
 * returns a modifiable copy of the syscache entry.  The original
 * syscache entry is released before returning.  The caller should
 * heap_freetuple() the result when done with it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheCopy(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> HeapTuple {
    let tuple: HeapTuple;
    let newtuple: HeapTuple;

    tuple = SearchSysCache(cacheId, key1, key2, key3, key4);
    if !HeapTupleIsValid(tuple) {
        return tuple;
    }
    newtuple = heap_copytuple(tuple);
    ReleaseSysCache(tuple);
    newtuple
}

/*
 * SearchSysCacheLockedCopy1
 *
 * Meld SearchSysCacheLocked1 with SearchSysCacheCopy().  After the
 * caller's heap_update(), it should UnlockTuple(InplaceUpdateTupleLock) and
 * heap_freetuple().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheLockedCopy1(
    cacheId: SysCacheIdentifier,
    key1: Datum,
) -> HeapTuple {
    let tuple: HeapTuple;
    let newtuple: HeapTuple;

    tuple = SearchSysCacheLocked1(cacheId, key1);
    if !HeapTupleIsValid(tuple) {
        return tuple;
    }
    newtuple = heap_copytuple(tuple);
    ReleaseSysCache(tuple);
    newtuple
}

/*
 * SearchSysCacheExists
 *
 * A convenience routine that just probes to see if a tuple can be found.
 * No lock is retained on the syscache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheExists(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> bool {
    let tuple: HeapTuple;

    tuple = SearchSysCache(cacheId, key1, key2, key3, key4);
    if !HeapTupleIsValid(tuple) {
        return false;
    }
    ReleaseSysCache(tuple);
    true
}

/*
 * GetSysCacheOid
 *
 * A convenience routine that does SearchSysCache and returns the OID in the
 * oidcol column of the found tuple, or InvalidOid if no tuple could be found.
 * No lock is retained on the syscache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSysCacheOid(
    cacheId: SysCacheIdentifier,
    oidcol: AttrNumber,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> Oid {
    let tuple: HeapTuple;
    let mut isNull: bool = false;
    let result: Oid;

    tuple = SearchSysCache(cacheId, key1, key2, key3, key4);
    if !HeapTupleIsValid(tuple) {
        return InvalidOid;
    }
    result = DatumGetObjectId(heap_getattr(
        tuple,
        oidcol as c_int,
        (*SysCache_at(cacheId)).cc_tupdesc,
        &raw mut isNull,
    ));
    Assert!(!isNull); /* columns used as oids should never be NULL */
    ReleaseSysCache(tuple);
    result
}

/*
 * SearchSysCacheAttName
 *
 * This routine is equivalent to SearchSysCache on the ATTNAME cache,
 * except that it will return NULL if the found attribute is marked
 * attisdropped.  This is convenient for callers that want to act as
 * though dropped attributes don't exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheAttName(relid: Oid, attname: *const c_char) -> HeapTuple {
    let tuple: HeapTuple;

    tuple = SearchSysCache2(ATTNAME, ObjectIdGetDatum(relid), CStringGetDatum(attname));
    if !HeapTupleIsValid(tuple) {
        return null_mut();
    }
    if (*(GETSTRUCT(tuple) as Form_pg_attribute)).attisdropped {
        ReleaseSysCache(tuple);
        return null_mut();
    }
    tuple
}

/*
 * SearchSysCacheCopyAttName
 *
 * As above, an attisdropped-aware version of SearchSysCacheCopy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheCopyAttName(
    relid: Oid,
    attname: *const c_char,
) -> HeapTuple {
    let tuple: HeapTuple;
    let newtuple: HeapTuple;

    tuple = SearchSysCacheAttName(relid, attname);
    if !HeapTupleIsValid(tuple) {
        return tuple;
    }
    newtuple = heap_copytuple(tuple);
    ReleaseSysCache(tuple);
    newtuple
}

/*
 * SearchSysCacheExistsAttName
 *
 * As above, an attisdropped-aware version of SearchSysCacheExists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheExistsAttName(relid: Oid, attname: *const c_char) -> bool {
    let tuple: HeapTuple;

    tuple = SearchSysCacheAttName(relid, attname);
    if !HeapTupleIsValid(tuple) {
        return false;
    }
    ReleaseSysCache(tuple);
    true
}

/*
 * SearchSysCacheAttNum
 *
 * This routine is equivalent to SearchSysCache on the ATTNUM cache,
 * except that it will return NULL if the found attribute is marked
 * attisdropped.  This is convenient for callers that want to act as
 * though dropped attributes don't exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheAttNum(relid: Oid, attnum: int16) -> HeapTuple {
    let tuple: HeapTuple;

    tuple = SearchSysCache2(ATTNUM, ObjectIdGetDatum(relid), Int16GetDatum(attnum));
    if !HeapTupleIsValid(tuple) {
        return null_mut();
    }
    if (*(GETSTRUCT(tuple) as Form_pg_attribute)).attisdropped {
        ReleaseSysCache(tuple);
        return null_mut();
    }
    tuple
}

/*
 * SearchSysCacheCopyAttNum
 *
 * As above, an attisdropped-aware version of SearchSysCacheCopy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheCopyAttNum(relid: Oid, attnum: int16) -> HeapTuple {
    let tuple: HeapTuple;
    let newtuple: HeapTuple;

    tuple = SearchSysCacheAttNum(relid, attnum);
    if !HeapTupleIsValid(tuple) {
        return null_mut();
    }
    newtuple = heap_copytuple(tuple);
    ReleaseSysCache(tuple);
    newtuple
}

/*
 * SysCacheGetAttr
 *
 *		Given a tuple previously fetched by SearchSysCache(),
 *		extract a specific attribute.
 *
 * This is equivalent to using heap_getattr() on a tuple fetched
 * from a non-cached relation.  Usually, this is only used for attributes
 * that could be NULL or variable length; the fixed-size attributes in
 * a system table are accessed just by mapping the tuple onto the C struct
 * declarations from include/catalog/.
 *
 * As with heap_getattr(), if the attribute is of a pass-by-reference type
 * then a pointer into the tuple data area is returned --- the caller must
 * not modify or pfree the datum!
 *
 * Note: it is legal to use SysCacheGetAttr() with a cacheId referencing
 * a different cache for the same catalog the tuple was fetched from.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SysCacheGetAttr(
    cacheId: SysCacheIdentifier,
    tup: HeapTuple,
    attributeNumber: AttrNumber,
    isNull: *mut bool,
) -> Datum {
    pg_func!(SysCacheGetAttr);

    /*
     * We just need to get the TupleDesc out of the cache entry, and then we
     * can apply heap_getattr().  Normally the cache control data is already
     * valid (because the caller recently fetched the tuple via this same
     * cache), but there are cases where we have to initialize the cache here.
     */
    if cacheId < 0 || cacheId >= SysCacheSize || SysCache_at(cacheId).is_null() {
        elog!(ERROR, "invalid cache ID: %d", cacheId);
    }
    if (*SysCache_at(cacheId)).cc_tupdesc.is_null() {
        InitCatCachePhase2(SysCache_at(cacheId), false);
        Assert!(!(*SysCache_at(cacheId)).cc_tupdesc.is_null());
    }

    heap_getattr(
        tup,
        attributeNumber as c_int,
        (*SysCache_at(cacheId)).cc_tupdesc,
        isNull,
    )
}

/*
 * SysCacheGetAttrNotNull
 *
 * As above, a version of SysCacheGetAttr which knows that the attr cannot
 * be NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SysCacheGetAttrNotNull(
    cacheId: SysCacheIdentifier,
    tup: HeapTuple,
    attributeNumber: AttrNumber,
) -> Datum {
    pg_func!(SysCacheGetAttrNotNull);
    let mut isnull: bool = false;
    let attr: Datum;

    attr = SysCacheGetAttr(cacheId, tup, attributeNumber, &raw mut isnull);

    if isnull {
        /* cacheinfo[cacheId]: SysCacheGetAttr() has checked cacheId */
        elog!(
            ERROR,
            "unexpected null value in cached tuple for catalog %s column %s",
            get_rel_name(cacheinfo[cacheId as usize].reloid),
            NameStr(
                &raw const (*TupleDescAttr(
                    (*SysCache_at(cacheId)).cc_tupdesc,
                    attributeNumber as c_int - 1
                ))
                .attname
            )
        );
    }

    attr
}

/*
 * GetSysCacheHashValue
 *
 * Get the hash value that would be used for a tuple in the specified cache
 * with the given search keys.
 *
 * The reason for exposing this as part of the API is that the hash value is
 * exposed in cache invalidation operations, so there are places outside the
 * catcache code that need to be able to compute the hash values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSysCacheHashValue(
    cacheId: SysCacheIdentifier,
    key1: Datum,
    key2: Datum,
    key3: Datum,
    key4: Datum,
) -> uint32 {
    pg_func!(GetSysCacheHashValue);

    if cacheId < 0 || cacheId >= SysCacheSize || SysCache_at(cacheId).is_null() {
        elog!(ERROR, "invalid cache ID: %d", cacheId);
    }

    GetCatCacheHashValue(SysCache_at(cacheId), key1, key2, key3, key4)
}

/*
 * List-search interface
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchSysCacheList(
    cacheId: SysCacheIdentifier,
    nkeys: c_int,
    key1: Datum,
    key2: Datum,
    key3: Datum,
) -> *mut catclist {
    pg_func!(SearchSysCacheList);

    if cacheId < 0 || cacheId >= SysCacheSize || SysCache_at(cacheId).is_null() {
        elog!(ERROR, "invalid cache ID: %d", cacheId);
    }

    SearchCatCacheList(SysCache_at(cacheId), nkeys, key1, key2, key3)
}

/*
 * SysCacheInvalidate
 *
 *	Invalidate entries in the specified cache, given a hash value.
 *	See CatCacheInvalidate() for more info.
 *
 *	This routine is only quasi-public: it should only be used by inval.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SysCacheInvalidate(cacheId: SysCacheIdentifier, hashValue: uint32) {
    pg_func!(SysCacheInvalidate);

    if cacheId < 0 || cacheId >= SysCacheSize {
        elog!(ERROR, "invalid cache ID: %d", cacheId);
    }

    /* if this cache isn't initialized yet, no need to do anything */
    if SysCache_at(cacheId).is_null() {
        return;
    }

    CatCacheInvalidate(SysCache_at(cacheId), hashValue);
}

/*
 * Certain relations that do not have system caches send snapshot invalidation
 * messages in lieu of catcache messages.  This is for the benefit of
 * GetCatalogSnapshot(), which can then reuse its existing MVCC snapshot
 * for scanning one of those catalogs, rather than taking a new one, if no
 * invalidation has been received.
 *
 * Relations that have syscaches need not (and must not) be listed here.  The
 * catcache invalidation messages will also flush the snapshot.  If you add a
 * syscache for one of these relations, remove it from this list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationInvalidatesSnapshotsOnly(relid: Oid) -> bool {
    match relid {
        r if r == DbRoleSettingRelationId as Oid
            || r == DependRelationId as Oid
            || r == SharedDependRelationId as Oid
            || r == DescriptionRelationId as Oid
            || r == SharedDescriptionRelationId as Oid
            || r == SecLabelRelationId as Oid
            || r == SharedSecLabelRelationId as Oid =>
        {
            return true;
        }
        _ => {}
    }

    false
}

/*
 * Test whether a relation has a system cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationHasSysCache(relid: Oid) -> bool {
    let mut low: c_int = 0;
    let mut high: c_int = SysCacheRelationOidSize - 1;

    while low <= high {
        let middle: c_int = low + (high - low) / 2;

        if SysCacheRelationOid[middle as usize] == relid {
            return true;
        }
        if SysCacheRelationOid[middle as usize] < relid {
            low = middle + 1;
        } else {
            high = middle - 1;
        }
    }

    false
}

/*
 * Test whether a relation supports a system cache, ie it is either a
 * cached table or the index used for a cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationSupportsSysCache(relid: Oid) -> bool {
    let mut low: c_int = 0;
    let mut high: c_int = SysCacheSupportingRelOidSize - 1;

    while low <= high {
        let middle: c_int = low + (high - low) / 2;

        if SysCacheSupportingRelOid[middle as usize] == relid {
            return true;
        }
        if SysCacheSupportingRelOid[middle as usize] < relid {
            low = middle + 1;
        } else {
            high = middle - 1;
        }
    }

    false
}

/*
 * OID comparator for qsort
 *
 * A static function, but passed to qsort() and qunique() as a C function
 * pointer, so it has the C ABI.
 */
unsafe extern "C" fn oid_compare(a: *const c_void, b: *const c_void) -> c_int {
    let oa: Oid = *(a as *const Oid);
    let ob: Oid = *(b as *const Oid);

    pg_cmp_u32(oa, ob)
}
