/*-------------------------------------------------------------------------
 *
 * catcache.rs
 *	  System catalog cache for tuples matching a key.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/catcache.rs
 *
 * Ported from catcache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(CatCacheInvalidate(_, _));
pg_check_decl!(CreateCacheMemoryContext());
pg_check_decl!(ResetCatalogCaches());
pg_check_decl!(ResetCatalogCachesExt(_));
pg_check_decl!(CatalogCacheFlushCatalog(_));
pg_check_decl!(InitCatCache(_, _, _, _, _, _));
pg_check_decl!(InitCatCachePhase2(_, _));
pg_check_decl!(SearchCatCache(_, _, _, _, _));
pg_check_decl!(SearchCatCache1(_, _));
pg_check_decl!(SearchCatCache2(_, _, _));
pg_check_decl!(SearchCatCache3(_, _, _, _));
pg_check_decl!(SearchCatCache4(_, _, _, _, _));
pg_check_decl!(ReleaseCatCache(_));
pg_check_decl!(GetCatCacheHashValue(_, _, _, _, _));
pg_check_decl!(SearchCatCacheList(_, _, _, _, _));
pg_check_decl!(ReleaseCatCacheList(_));
pg_check_decl!(PrepareToInvalidateCacheTuple(_, _, _, _, _));

/*
 * If a catcache invalidation is processed while we are in the middle of
 * creating a catcache entry (or list), it might apply to the entry we're
 * creating, making it invalid before it's been inserted to the catcache.  To
 * catch such cases, we have a stack of "create-in-progress" entries.  Cache
 * invalidation marks any matching entries in the stack as dead, in addition
 * to the actual CatCTup and CatCList entries.
 */
#[repr(C)]
struct CatCInProgress {
    cache: *mut CatCache, /* cache that the entry belongs to */
    hash_value: uint32,   /* hash of the entry; ignored for lists */
    list: bool,           /* is it a list entry? */
    dead: bool,           /* set when the entry is invalidated */
    next: *mut CatCInProgress,
}

/* The C's layout (sizeof/offsetof compiled against the oracle's headers). */
const _: () = assert!(size_of::<CatCInProgress>() == 24);
const _: () = assert!(offset_of!(CatCInProgress, cache) == 0);
const _: () = assert!(offset_of!(CatCInProgress, hash_value) == 8);
const _: () = assert!(offset_of!(CatCInProgress, list) == 12);
const _: () = assert!(offset_of!(CatCInProgress, dead) == 13);
const _: () = assert!(offset_of!(CatCInProgress, next) == 16);

static mut catcache_in_progress_stack: *mut CatCInProgress = null_mut();

/* #define CACHEDEBUG */
/* turns DEBUG elogs on */

/*
 * Given a hash value and the size of the hash table, find the bucket
 * in which the hash value belongs. Since the hash table must contain
 * a power-of-2 number of elements, this is a simple bitmask.
 */
#[inline(always)]
fn HASH_INDEX(h: uint32, sz: c_int) -> Index {
    (h & (sz - 1) as uint32) as Index
}

/*
 *		variables, macros and other stuff
 */

#[cfg(CACHEDEBUG)]
macro_rules! CACHE_elog {
    ($($args:tt)+) => {
        elog!($($args)+)
    };
}
#[cfg(not(CACHEDEBUG))]
macro_rules! CACHE_elog {
    ($($args:tt)+) => {};
}

/*
 * The CATCACHE_STATS counters of struct catcache.  The header puts them at
 * the end of the struct, under #ifdef CATCACHE_STATS, "so that compiling
 * catcache.c with CATCACHE_STATS doesn't break ABI for other modules"; the
 * bindings, generated without the symbol, do not have them.  With the cfg,
 * this struct follows the bindings' CatCache in the same allocation, which
 * is the C's layout: the struct ends 8-aligned (ScanKeyData), so the first
 * uint64 follows it directly.
 */
#[cfg(CATCACHE_STATS)]
#[repr(C)]
struct CatCacheStats {
    cc_searches: uint64, /* total # searches against this cache */
    cc_hits: uint64,     /* # of matches against existing entry */
    cc_neg_hits: uint64, /* # of matches against negative entry */
    cc_newloads: uint64, /* # of successful loads of new entry */

    /*
     * cc_searches - (cc_hits + cc_neg_hits + cc_newloads) is number of failed
     * searches, each of which will result in loading a negative entry
     */
    cc_invals: uint64,    /* # of entries invalidated from cache */
    cc_lsearches: uint64, /* total # list-searches */
    cc_lhits: uint64,     /* # of matches against existing lists */
}

#[cfg(CATCACHE_STATS)]
const _: () = assert!(size_of::<CatCache>() % 8 == 0);
/* sizeof(CatCache) compiled against the oracle's headers: 448, and 504 with CATCACHE_STATS */
#[cfg(CATCACHE_STATS)]
const _: () = assert!(size_of::<CatCache>() == 448 && size_of::<CatCacheStats>() == 504 - 448);

/* sizeof(CatCache) as the C computes it */
#[cfg(CATCACHE_STATS)]
const SIZEOF_CATCACHE: usize = size_of::<CatCache>() + size_of::<CatCacheStats>();
#[cfg(not(CATCACHE_STATS))]
const SIZEOF_CATCACHE: usize = size_of::<CatCache>();

/* The counters of a cache: cache->cc_searches is (*cc_stats(cache)).cc_searches */
#[cfg(CATCACHE_STATS)]
#[inline(always)]
unsafe fn cc_stats(cache: *mut CatCache) -> *mut CatCacheStats {
    (cache as *mut c_char).add(size_of::<CatCache>()) as *mut CatCacheStats
}

/* Cache management header --- pointer is NULL until created */
static mut CacheHdr: *mut CatCacheHeader = null_mut();

/*
 *					internal support functions
 */

/* ResourceOwner callbacks to hold catcache references */

static catcache_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    /* catcache references */
    name: c"catcache reference".as_ptr(),
    release_phase: RESOURCE_RELEASE_AFTER_LOCKS,
    release_priority: RELEASE_PRIO_CATCACHE_REFS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseCatCache),
    DebugPrint: Some(ResOwnerPrintCatCache),
};

static catlistref_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    /* catcache-list pins */
    name: c"catcache list reference".as_ptr(),
    release_phase: RESOURCE_RELEASE_AFTER_LOCKS,
    release_priority: RELEASE_PRIO_CATCACHE_LIST_REFS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseCatCacheList),
    DebugPrint: Some(ResOwnerPrintCatCacheList),
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline]
unsafe fn ResourceOwnerRememberCatCacheRef(owner: ResourceOwner, tuple: HeapTuple) {
    ResourceOwnerRemember(
        owner,
        PointerGetDatum(tuple),
        &raw const catcache_resowner_desc,
    );
}
#[inline]
unsafe fn ResourceOwnerForgetCatCacheRef(owner: ResourceOwner, tuple: HeapTuple) {
    ResourceOwnerForget(
        owner,
        PointerGetDatum(tuple),
        &raw const catcache_resowner_desc,
    );
}
#[inline]
unsafe fn ResourceOwnerRememberCatCacheListRef(owner: ResourceOwner, list: *mut CatCList) {
    ResourceOwnerRemember(
        owner,
        PointerGetDatum(list),
        &raw const catlistref_resowner_desc,
    );
}
#[inline]
unsafe fn ResourceOwnerForgetCatCacheListRef(owner: ResourceOwner, list: *mut CatCList) {
    ResourceOwnerForget(
        owner,
        PointerGetDatum(list),
        &raw const catlistref_resowner_desc,
    );
}

/*
 * Hash and equality functions for system types that are used as cache key
 * fields.  In some cases, we just call the regular SQL-callable functions for
 * the appropriate data type, but that tends to be a little slow, and the
 * speed of these functions is performance-critical.  Therefore, for data
 * types that frequently occur as catcache keys, we hard-code the logic here.
 * Avoiding the overhead of DirectFunctionCallN(...) is a substantial win, and
 * in certain cases (like int4) we can adopt a faster hash algorithm as well.
 */

unsafe extern "C" fn chareqfast(a: Datum, b: Datum) -> bool {
    DatumGetChar(a) == DatumGetChar(b)
}

unsafe extern "C" fn charhashfast(datum: Datum) -> uint32 {
    murmurhash32(DatumGetChar(datum) as int32 as uint32)
}

unsafe extern "C" fn nameeqfast(a: Datum, b: Datum) -> bool {
    let ca: *mut c_char = NameStr(DatumGetName(a));
    let cb: *mut c_char = NameStr(DatumGetName(b));

    /*
     * Catalogs only use deterministic collations, so ignore column collation
     * and use fast path.
     */
    strncmp(ca, cb, NAMEDATALEN as usize) == 0
}

unsafe extern "C" fn namehashfast(datum: Datum) -> uint32 {
    let key: *mut c_char = NameStr(DatumGetName(datum));

    /*
     * Catalogs only use deterministic collations, so ignore column collation
     * and use fast path.
     */
    hash_bytes(key as *mut c_uchar, strlen(key) as c_int)
}

unsafe extern "C" fn int2eqfast(a: Datum, b: Datum) -> bool {
    DatumGetInt16(a) == DatumGetInt16(b)
}

unsafe extern "C" fn int2hashfast(datum: Datum) -> uint32 {
    murmurhash32(DatumGetInt16(datum) as int32 as uint32)
}

unsafe extern "C" fn int4eqfast(a: Datum, b: Datum) -> bool {
    DatumGetInt32(a) == DatumGetInt32(b)
}

unsafe extern "C" fn int4hashfast(datum: Datum) -> uint32 {
    murmurhash32(DatumGetInt32(datum) as uint32)
}

unsafe extern "C" fn texteqfast(a: Datum, b: Datum) -> bool {
    /*
     * Catalogs only use deterministic collations, so ignore column collation
     * and use "C" locale for efficiency.
     */
    DatumGetBool(DirectFunctionCall2Coll(
        Some(texteq),
        C_COLLATION_OID as Oid,
        a,
        b,
    ))
}

unsafe extern "C" fn texthashfast(datum: Datum) -> uint32 {
    /*
     * Catalogs only use deterministic collations, so ignore column collation
     * and use "C" locale for efficiency.
     */
    DatumGetInt32(DirectFunctionCall1Coll(
        Some(hashtext),
        C_COLLATION_OID as Oid,
        datum,
    )) as uint32
}

unsafe extern "C" fn oidvectoreqfast(a: Datum, b: Datum) -> bool {
    DatumGetBool(DirectFunctionCall2(oidvectoreq, a, b))
}

unsafe extern "C" fn oidvectorhashfast(datum: Datum) -> uint32 {
    DatumGetInt32(DirectFunctionCall1(hashoidvector, datum)) as uint32
}

/* Lookup support functions for a type. */
unsafe fn GetCCHashEqFuncs(
    keytype: Oid,
    hashfunc: *mut CCHashFN,
    eqfunc: *mut RegProcedure,
    fasteqfunc: *mut CCFastEqualFN,
) {
    pg_func!(GetCCHashEqFuncs);

    const BOOLOID_: Oid = BOOLOID as Oid;
    const CHAROID_: Oid = CHAROID as Oid;
    const NAMEOID_: Oid = NAMEOID as Oid;
    const INT2OID_: Oid = INT2OID as Oid;
    const INT4OID_: Oid = INT4OID as Oid;
    const TEXTOID_: Oid = TEXTOID as Oid;
    const OIDOID_: Oid = OIDOID as Oid;
    const REGPROCOID_: Oid = REGPROCOID as Oid;
    const REGPROCEDUREOID_: Oid = REGPROCEDUREOID as Oid;
    const REGOPEROID_: Oid = REGOPEROID as Oid;
    const REGOPERATOROID_: Oid = REGOPERATOROID as Oid;
    const REGCLASSOID_: Oid = REGCLASSOID as Oid;
    const REGTYPEOID_: Oid = REGTYPEOID as Oid;
    const REGCOLLATIONOID_: Oid = REGCOLLATIONOID as Oid;
    const REGCONFIGOID_: Oid = REGCONFIGOID as Oid;
    const REGDICTIONARYOID_: Oid = REGDICTIONARYOID as Oid;
    const REGROLEOID_: Oid = REGROLEOID as Oid;
    const REGNAMESPACEOID_: Oid = REGNAMESPACEOID as Oid;
    const REGDATABASEOID_: Oid = REGDATABASEOID as Oid;
    const OIDVECTOROID_: Oid = OIDVECTOROID as Oid;

    match keytype {
        BOOLOID_ => {
            *hashfunc = Some(charhashfast);
            *fasteqfunc = Some(chareqfast);
            *eqfunc = F_BOOLEQ as RegProcedure;
        }
        CHAROID_ => {
            *hashfunc = Some(charhashfast);
            *fasteqfunc = Some(chareqfast);
            *eqfunc = F_CHAREQ as RegProcedure;
        }
        NAMEOID_ => {
            *hashfunc = Some(namehashfast);
            *fasteqfunc = Some(nameeqfast);
            *eqfunc = F_NAMEEQ as RegProcedure;
        }
        INT2OID_ => {
            *hashfunc = Some(int2hashfast);
            *fasteqfunc = Some(int2eqfast);
            *eqfunc = F_INT2EQ as RegProcedure;
        }
        INT4OID_ => {
            *hashfunc = Some(int4hashfast);
            *fasteqfunc = Some(int4eqfast);
            *eqfunc = F_INT4EQ as RegProcedure;
        }
        TEXTOID_ => {
            *hashfunc = Some(texthashfast);
            *fasteqfunc = Some(texteqfast);
            *eqfunc = F_TEXTEQ as RegProcedure;
        }
        OIDOID_ | REGPROCOID_ | REGPROCEDUREOID_ | REGOPEROID_ | REGOPERATOROID_ | REGCLASSOID_
        | REGTYPEOID_ | REGCOLLATIONOID_ | REGCONFIGOID_ | REGDICTIONARYOID_ | REGROLEOID_
        | REGNAMESPACEOID_ | REGDATABASEOID_ => {
            *hashfunc = Some(int4hashfast);
            *fasteqfunc = Some(int4eqfast);
            *eqfunc = F_OIDEQ as RegProcedure;
        }
        OIDVECTOROID_ => {
            *hashfunc = Some(oidvectorhashfast);
            *fasteqfunc = Some(oidvectoreqfast);
            *eqfunc = F_OIDVECTOREQ as RegProcedure;
        }
        _ => {
            elog!(FATAL, "type %u not supported as catcache key", keytype);
            /*
             * The C goes on with "*hashfunc = NULL; *eqfunc = InvalidOid;"
             * to keep the compiler quiet; elog(FATAL) does not return, and
             * Rust rejects code after it as unreachable.
             */
        }
    }
}

/*
 *		CatalogCacheComputeHashValue
 *
 * Compute the hash value associated with a given set of lookup keys
 */
/*
 * PERF: always inlined, so that each SearchCatCacheN() hashes exactly its
 * N keys with no test of nkeys, as the C compiler arranges for 19.0's
 * static function.
 */
#[inline(always)]
unsafe fn CatalogCacheComputeHashValue(
    cache: *mut CatCache,
    nkeys: c_int,
    v1: Datum,
    v2: Datum,
    v3: Datum,
    v4: Datum,
) -> uint32 {
    pg_func!(CatalogCacheComputeHashValue);
    let mut hashValue: uint32 = 0;
    let mut oneHash: uint32;
    let cc_hashfunc: *mut CCHashFN = (&raw mut (*cache).cc_hashfunc).cast::<CCHashFN>();

    CACHE_elog!(
        DEBUG2,
        "CatalogCacheComputeHashValue %s %d %p",
        (*cache).cc_relname,
        nkeys,
        cache as *mut c_void
    );

    /*
     * The C's switch falls through from each case to the next: case N does
     * its own key and then those of cases N-1 down to 1.  Each "if" below is
     * one case's code, run for every nkeys at or above it.
     */
    match nkeys {
        1..=4 => {
            /* case 4: */
            if nkeys >= 4 {
                oneHash = (*cc_hashfunc.add(3)).unwrap_unchecked()(v4);
                hashValue ^= pg_rotate_left32(oneHash, 24);
            }
            /* case 3: */
            if nkeys >= 3 {
                oneHash = (*cc_hashfunc.add(2)).unwrap_unchecked()(v3);
                hashValue ^= pg_rotate_left32(oneHash, 16);
            }
            /* case 2: */
            if nkeys >= 2 {
                oneHash = (*cc_hashfunc.add(1)).unwrap_unchecked()(v2);
                hashValue ^= pg_rotate_left32(oneHash, 8);
            }
            /* case 1: */
            oneHash = (*cc_hashfunc.add(0)).unwrap_unchecked()(v1);
            hashValue ^= oneHash;
        }
        _ => {
            elog!(FATAL, "wrong number of hash keys: %d", nkeys);
        }
    }

    hashValue
}

/*
 *		CatalogCacheComputeTupleHashValue
 *
 * Compute the hash value associated with a given tuple to be cached
 */
unsafe fn CatalogCacheComputeTupleHashValue(
    cache: *mut CatCache,
    nkeys: c_int,
    tuple: HeapTuple,
) -> uint32 {
    pg_func!(CatalogCacheComputeTupleHashValue);
    /* the default case does not return, so the 0 is never read */
    #[allow(unused_assignments)]
    let mut v1: Datum = 0;
    let mut v2: Datum = 0;
    let mut v3: Datum = 0;
    let mut v4: Datum = 0;
    let mut isNull: bool = false;
    let cc_keyno: *mut c_int = (&raw mut (*cache).cc_keyno).cast::<c_int>();
    let cc_tupdesc: TupleDesc = (*cache).cc_tupdesc;

    /* Now extract key fields from tuple, insert into scankey */
    /* The C's cases fall through, as in CatalogCacheComputeHashValue. */
    match nkeys {
        1..=4 => {
            /* case 4: */
            if nkeys >= 4 {
                v4 = fastgetattr(tuple, *cc_keyno.add(3), cc_tupdesc, &raw mut isNull);
                Assert!(!isNull);
            }
            /* case 3: */
            if nkeys >= 3 {
                v3 = fastgetattr(tuple, *cc_keyno.add(2), cc_tupdesc, &raw mut isNull);
                Assert!(!isNull);
            }
            /* case 2: */
            if nkeys >= 2 {
                v2 = fastgetattr(tuple, *cc_keyno.add(1), cc_tupdesc, &raw mut isNull);
                Assert!(!isNull);
            }
            /* case 1: */
            v1 = fastgetattr(tuple, *cc_keyno.add(0), cc_tupdesc, &raw mut isNull);
            Assert!(!isNull);
        }
        _ => {
            elog!(FATAL, "wrong number of hash keys: %d", nkeys);
        }
    }

    CatalogCacheComputeHashValue(cache, nkeys, v1, v2, v3, v4)
}

/*
 *		CatalogCacheCompareTuple
 *
 * Compare a tuple to the passed arguments.
 */
#[inline]
unsafe fn CatalogCacheCompareTuple(
    cache: *const CatCache,
    nkeys: c_int,
    cachekeys: *const Datum,
    searchkeys: *const Datum,
) -> bool {
    let cc_fastequal: *const CCFastEqualFN =
        (&raw const (*cache).cc_fastequal).cast::<CCFastEqualFN>();
    let mut i: c_int;

    i = 0;
    while i < nkeys {
        if !(*cc_fastequal.add(i as usize)).unwrap_unchecked()(
            *cachekeys.add(i as usize),
            *searchkeys.add(i as usize),
        ) {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(CATCACHE_STATS)]
unsafe extern "C" fn CatCachePrintStats(code: c_int, arg: Datum) {
    pg_func!(CatCachePrintStats);
    let _ = (code, arg);
    let mut iter: slist_iter = slist_iter { cur: null_mut() };
    let mut cc_searches: uint64 = 0;
    let mut cc_hits: uint64 = 0;
    let mut cc_neg_hits: uint64 = 0;
    let mut cc_newloads: uint64 = 0;
    let mut cc_invals: uint64 = 0;
    let mut cc_nlists: uint64 = 0;
    let mut cc_lsearches: uint64 = 0;
    let mut cc_lhits: uint64 = 0;

    slist_foreach!(iter, &raw mut (*CacheHdr).ch_caches, {
        let cache: *mut CatCache = slist_container!(CatCache, cc_next, iter.cur);
        let st: *mut CatCacheStats = cc_stats(cache);

        if (*cache).cc_ntup == 0 && (*st).cc_searches == 0 {
            continue; /* don't print unused caches */
        }
        elog!(
            DEBUG2,
            "catcache %s/%u: %d tup, %llu srch, %llu+%llu=%llu hits, %llu+%llu=%llu loads, %llu invals, %d lists, %llu lsrch, %llu lhits",
            (*cache).cc_relname,
            (*cache).cc_indexoid,
            (*cache).cc_ntup,
            (*st).cc_searches,
            (*st).cc_hits,
            (*st).cc_neg_hits,
            (*st).cc_hits.wrapping_add((*st).cc_neg_hits),
            (*st).cc_newloads,
            (*st)
                .cc_searches
                .wrapping_sub((*st).cc_hits)
                .wrapping_sub((*st).cc_neg_hits)
                .wrapping_sub((*st).cc_newloads),
            (*st)
                .cc_searches
                .wrapping_sub((*st).cc_hits)
                .wrapping_sub((*st).cc_neg_hits),
            (*st).cc_invals,
            (*cache).cc_nlist,
            (*st).cc_lsearches,
            (*st).cc_lhits
        );
        cc_searches = cc_searches.wrapping_add((*st).cc_searches);
        cc_hits = cc_hits.wrapping_add((*st).cc_hits);
        cc_neg_hits = cc_neg_hits.wrapping_add((*st).cc_neg_hits);
        cc_newloads = cc_newloads.wrapping_add((*st).cc_newloads);
        cc_invals = cc_invals.wrapping_add((*st).cc_invals);
        cc_nlists = cc_nlists.wrapping_add((*cache).cc_nlist as uint64);
        cc_lsearches = cc_lsearches.wrapping_add((*st).cc_lsearches);
        cc_lhits = cc_lhits.wrapping_add((*st).cc_lhits);
    });
    elog!(
        DEBUG2,
        "catcache totals: %d tup, %llu srch, %llu+%llu=%llu hits, %llu+%llu=%llu loads, %llu invals, %llu lists, %llu lsrch, %llu lhits",
        (*CacheHdr).ch_ntup,
        cc_searches,
        cc_hits,
        cc_neg_hits,
        cc_hits.wrapping_add(cc_neg_hits),
        cc_newloads,
        cc_searches
            .wrapping_sub(cc_hits)
            .wrapping_sub(cc_neg_hits)
            .wrapping_sub(cc_newloads),
        cc_searches.wrapping_sub(cc_hits).wrapping_sub(cc_neg_hits),
        cc_invals,
        cc_nlists,
        cc_lsearches,
        cc_lhits
    );
}

/*
 *		CatCacheRemoveCTup
 *
 * Unlink and delete the given cache entry
 *
 * NB: if it is a member of a CatCList, the CatCList is deleted too.
 * Both the cache entry and the list had better have zero refcount.
 */
unsafe fn CatCacheRemoveCTup(cache: *mut CatCache, ct: *mut CatCTup) {
    Assert!((*ct).refcount == 0);
    Assert!((*ct).my_cache == cache);

    if !(*ct).c_list.is_null() {
        /*
         * The cleanest way to handle this is to call CatCacheRemoveCList,
         * which will recurse back to me, and the recursive call will do the
         * work.  Set the "dead" flag to make sure it does recurse.
         */
        (*ct).dead = true;
        CatCacheRemoveCList(cache, (*ct).c_list);
        return; /* nothing left to do */
    }

    /* delink from linked list */
    dlist_delete(&raw mut (*ct).cache_elem);

    /*
     * Free keys when we're dealing with a negative entry, normal entries just
     * point into tuple, allocated together with the CatCTup.
     */
    if (*ct).negative {
        CatCacheFreeKeys(
            (*cache).cc_tupdesc,
            (*cache).cc_nkeys,
            (&raw const (*cache).cc_keyno).cast::<c_int>(),
            (&raw const (*ct).keys).cast::<Datum>(),
        );
    }

    pfree(ct as *mut c_void);

    (*cache).cc_ntup -= 1;
    (*CacheHdr).ch_ntup -= 1;
}

/*
 *		CatCacheRemoveCList
 *
 * Unlink and delete the given cache list entry
 *
 * NB: any dead member entries that become unreferenced are deleted too.
 */
unsafe fn CatCacheRemoveCList(cache: *mut CatCache, cl: *mut CatCList) {
    let mut i: c_int;

    Assert!((*cl).refcount == 0);
    Assert!((*cl).my_cache == cache);

    /* delink from member tuples */
    i = (*cl).n_members;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        let ct: *mut CatCTup = *(&raw mut (*cl).members)
            .cast::<*mut CatCTup>()
            .add(i as usize);

        Assert!((*ct).c_list == cl);
        (*ct).c_list = null_mut();
        /* if the member is dead and now has no references, remove it */
        if (cfg!(CATCACHE_FORCE_RELEASE) || (*ct).dead) && (*ct).refcount == 0 {
            CatCacheRemoveCTup(cache, ct);
        }
    }

    /* delink from linked list */
    dlist_delete(&raw mut (*cl).cache_elem);

    /* free associated column data */
    CatCacheFreeKeys(
        (*cache).cc_tupdesc,
        (*cl).nkeys as c_int,
        (&raw const (*cache).cc_keyno).cast::<c_int>(),
        (&raw const (*cl).keys).cast::<Datum>(),
    );

    pfree(cl as *mut c_void);

    (*cache).cc_nlist -= 1;
}

/*
 *	CatCacheInvalidate
 *
 *	Invalidate entries in the specified cache, given a hash value.
 *
 *	We delete cache entries that match the hash value, whether positive
 *	or negative.  We don't care whether the invalidation is the result
 *	of a tuple insertion or a deletion.
 *
 *	We used to try to match positive cache entries by TID, but that is
 *	unsafe after a VACUUM FULL on a system catalog: an inval event could
 *	be queued before VACUUM FULL, and then processed afterwards, when the
 *	target tuple that has to be invalidated has a different TID than it
 *	did when the event was created.  So now we just compare hash values and
 *	accept the small risk of unnecessary invalidations due to false matches.
 *
 *	This routine is only quasi-public: it should only be used by inval.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatCacheInvalidate(cache: *mut CatCache, hashValue: uint32) {
    pg_func!(CatCacheInvalidate);
    let hashIndex: Index;
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    };

    CACHE_elog!(DEBUG2, "CatCacheInvalidate: called");

    /* PERF: empty the memos of lsyscache.rs that copy this cache */
    super::lsyscache::catcache_memo_invalidate((*cache).id);

    /*
     * We don't bother to check whether the cache has finished initialization
     * yet; if not, there will be no entries in it so no problem.
     */

    /*
     * Invalidate *all* CatCLists in this cache; it's too hard to tell which
     * searches might still be correct, so just zap 'em all.
     */
    let mut i: c_int = 0;
    while i < (*cache).cc_nlbuckets {
        let bucket: *mut dlist_head = (*cache).cc_lbucket.add(i as usize);

        dlist_foreach_modify!(iter, bucket, {
            let cl: *mut CatCList = dlist_container!(CatCList, cache_elem, iter.cur);

            if (*cl).refcount > 0 {
                (*cl).dead = true;
            } else {
                CatCacheRemoveCList(cache, cl);
            }
        });
        i += 1;
    }

    /*
     * inspect the proper hash bucket for tuple matches
     */
    hashIndex = HASH_INDEX(hashValue, (*cache).cc_nbuckets);
    dlist_foreach_modify!(iter, (*cache).cc_bucket.add(hashIndex as usize), {
        let ct: *mut CatCTup = dlist_container!(CatCTup, cache_elem, iter.cur);

        if hashValue == (*ct).hash_value {
            if (*ct).refcount > 0 || (!(*ct).c_list.is_null() && (*(*ct).c_list).refcount > 0) {
                (*ct).dead = true;
                /* list, if any, was marked dead above */
                Assert!((*ct).c_list.is_null() || (*(*ct).c_list).dead);
            } else {
                CatCacheRemoveCTup(cache, ct);
            }
            CACHE_elog!(DEBUG2, "CatCacheInvalidate: invalidated");
            #[cfg(CATCACHE_STATS)]
            {
                (*cc_stats(cache)).cc_invals += 1;
            }
            /* could be multiple matches, so keep looking! */
        }
    });

    /* Also invalidate any entries that are being built */
    let mut e: *mut CatCInProgress = catcache_in_progress_stack;
    while !e.is_null() {
        if (*e).cache == cache {
            if (*e).list || (*e).hash_value == hashValue {
                (*e).dead = true;
            }
        }
        e = (*e).next;
    }
}

/* ----------------------------------------------------------------
 *					   public functions
 * ----------------------------------------------------------------
 */

/*
 * Standard routine for creating cache context if it doesn't exist yet
 *
 * There are a lot of places (probably far more than necessary) that check
 * whether CacheMemoryContext exists yet and want to create it if not.
 * We centralize knowledge of exactly how to create it here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateCacheMemoryContext() {
    /*
     * Purely for paranoia, check that context doesn't exist; caller probably
     * did so already.
     */
    if CacheMemoryContext.is_null() {
        CacheMemoryContext = AllocSetContextCreate(
            TopMemoryContext,
            c"CacheMemoryContext",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }
}

/*
 *		ResetCatalogCache
 *
 * Reset one catalog cache to empty.
 *
 * This is not very efficient if the target cache is nearly empty.
 * However, it shouldn't need to be efficient; we don't invoke it often.
 *
 * If 'debug_discard' is true, we are being called as part of
 * debug_discard_caches.  In that case, the cache is not reset for
 * correctness, but just to get more testing of cache invalidation.  We skip
 * resetting in-progress build entries in that case, or we'd never make any
 * progress.
 */
unsafe fn ResetCatalogCache(cache: *mut CatCache, debug_discard: bool) {
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    };
    let mut i: c_int;

    /* PERF: empty the memos of lsyscache.rs that copy this cache */
    super::lsyscache::catcache_memo_invalidate((*cache).id);

    /* Remove each list in this cache, or at least mark it dead */
    i = 0;
    while i < (*cache).cc_nlbuckets {
        let bucket: *mut dlist_head = (*cache).cc_lbucket.add(i as usize);

        dlist_foreach_modify!(iter, bucket, {
            let cl: *mut CatCList = dlist_container!(CatCList, cache_elem, iter.cur);

            if (*cl).refcount > 0 {
                (*cl).dead = true;
            } else {
                CatCacheRemoveCList(cache, cl);
            }
        });
        i += 1;
    }

    /* Remove each tuple in this cache, or at least mark it dead */
    i = 0;
    while i < (*cache).cc_nbuckets {
        let bucket: *mut dlist_head = (*cache).cc_bucket.add(i as usize);

        dlist_foreach_modify!(iter, bucket, {
            let ct: *mut CatCTup = dlist_container!(CatCTup, cache_elem, iter.cur);

            if (*ct).refcount > 0 || (!(*ct).c_list.is_null() && (*(*ct).c_list).refcount > 0) {
                (*ct).dead = true;
                /* list, if any, was marked dead above */
                Assert!((*ct).c_list.is_null() || (*(*ct).c_list).dead);
            } else {
                CatCacheRemoveCTup(cache, ct);
            }
            #[cfg(CATCACHE_STATS)]
            {
                (*cc_stats(cache)).cc_invals += 1;
            }
        });
        i += 1;
    }

    /* Also invalidate any entries that are being built */
    if !debug_discard {
        let mut e: *mut CatCInProgress = catcache_in_progress_stack;
        while !e.is_null() {
            if (*e).cache == cache {
                (*e).dead = true;
            }
            e = (*e).next;
        }
    }
}

/*
 *		ResetCatalogCaches
 *
 * Reset all caches when a shared cache inval event forces it
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetCatalogCaches() {
    ResetCatalogCachesExt(false);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetCatalogCachesExt(debug_discard: bool) {
    pg_func!(ResetCatalogCachesExt);
    let mut iter: slist_iter = slist_iter { cur: null_mut() };

    CACHE_elog!(DEBUG2, "ResetCatalogCaches called");

    slist_foreach!(iter, &raw mut (*CacheHdr).ch_caches, {
        let cache: *mut CatCache = slist_container!(CatCache, cc_next, iter.cur);

        ResetCatalogCache(cache, debug_discard);
    });

    CACHE_elog!(DEBUG2, "end of ResetCatalogCaches call");
}

/*
 *		CatalogCacheFlushCatalog
 *
 *	Flush all catcache entries that came from the specified system catalog.
 *	This is needed after VACUUM FULL/CLUSTER on the catalog, since the
 *	tuples very likely now have different TIDs than before.  (At one point
 *	we also tried to force re-execution of CatalogCacheInitializeCache for
 *	the cache(s) on that catalog.  This is a bad idea since it leads to all
 *	kinds of trouble if a cache flush occurs while loading cache entries.
 *	We now avoid the need to do it by copying cc_tupdesc out of the relcache,
 *	rather than relying on the relcache to keep a tupdesc for us.  Of course
 *	this assumes the tupdesc of a cacheable system table will not change...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogCacheFlushCatalog(catId: Oid) {
    pg_func!(CatalogCacheFlushCatalog);
    let mut iter: slist_iter = slist_iter { cur: null_mut() };

    CACHE_elog!(DEBUG2, "CatalogCacheFlushCatalog called for %u", catId);

    slist_foreach!(iter, &raw mut (*CacheHdr).ch_caches, {
        let cache: *mut CatCache = slist_container!(CatCache, cc_next, iter.cur);

        /* Does this cache store tuples of the target catalog? */
        if (*cache).cc_reloid == catId {
            /* Yes, so flush all its contents */
            ResetCatalogCache(cache, false);

            /* Tell inval.c to call syscache callbacks for this cache */
            CallSyscacheCallbacks((*cache).id, 0);
        }
    });

    CACHE_elog!(DEBUG2, "end of CatalogCacheFlushCatalog call");
}

/*
 *		InitCatCache
 *
 *	This allocates and initializes a cache for a system catalog relation.
 *	Actually, the cache is only partially initialized to avoid opening the
 *	relation.  The relation will be opened and the rest of the cache
 *	structure initialized on the first access.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitCatCache(
    id: c_int,
    reloid: Oid,
    indexoid: Oid,
    nkeys: c_int,
    key: *const c_int,
    nbuckets: c_int,
) -> *mut CatCache {
    pg_func!(InitCatCache);
    let cp: *mut CatCache;
    let oldcxt: MemoryContext;
    let mut i: c_int;

    /*
     * nbuckets is the initial number of hash buckets to use in this catcache.
     * It will be enlarged later if it becomes too full.
     *
     * nbuckets must be a power of two.  We check this via Assert rather than
     * a full runtime check because the values will be coming from constant
     * tables.
     *
     * If you're confused by the power-of-two check, see comments in
     * bitmapset.c for an explanation.
     */
    #[allow(clippy::manual_isolate_lowest_one)]
    {
        Assert!(nbuckets > 0 && (nbuckets & nbuckets.wrapping_neg()) == nbuckets);
    }

    /*
     * first switch to the cache context so our allocations do not vanish at
     * the end of a transaction
     */
    if CacheMemoryContext.is_null() {
        CreateCacheMemoryContext();
    }

    oldcxt = MemoryContextSwitchTo(CacheMemoryContext);

    /*
     * if first time through, initialize the cache group header
     */
    if CacheHdr.is_null() {
        CacheHdr = palloc_object::<CatCacheHeader>();
        slist_init(&raw mut (*CacheHdr).ch_caches);
        (*CacheHdr).ch_ntup = 0;
        #[cfg(CATCACHE_STATS)]
        {
            /* set up to dump stats at backend exit */
            on_proc_exit(Some(CatCachePrintStats), 0);
        }
    }

    /*
     * Allocate a new cache structure, aligning to a cacheline boundary
     *
     * Note: we rely on zeroing to initialize all the dlist headers correctly
     */
    cp = palloc_aligned(
        SIZEOF_CATCACHE,
        PG_CACHE_LINE_SIZE as Size,
        MCXT_ALLOC_ZERO as c_int,
    ) as *mut CatCache;
    (*cp).cc_bucket =
        palloc0((nbuckets as Size).wrapping_mul(size_of::<dlist_head>())) as *mut dlist_head;

    /*
     * Many catcaches never receive any list searches.  Therefore, we don't
     * allocate the cc_lbuckets till we get a list search.
     */
    (*cp).cc_lbucket = null_mut();

    /*
     * initialize the cache's relation information for the relation
     * corresponding to this cache, and initialize some of the new cache's
     * other internal fields.  But don't open the relation yet.
     */
    (*cp).id = id;
    (*cp).cc_relname = c"(not known yet)".as_ptr();
    (*cp).cc_reloid = reloid;
    (*cp).cc_indexoid = indexoid;
    (*cp).cc_relisshared = false; /* temporary */
    (*cp).cc_tupdesc = null_mut();
    (*cp).cc_ntup = 0;
    (*cp).cc_nlist = 0;
    (*cp).cc_nbuckets = nbuckets;
    (*cp).cc_nlbuckets = 0;
    (*cp).cc_nkeys = nkeys;
    i = 0;
    while i < nkeys {
        Assert!(AttributeNumberIsValid(*key.add(i as usize)));
        *(&raw mut (*cp).cc_keyno).cast::<c_int>().add(i as usize) = *key.add(i as usize);
        i += 1;
    }

    /*
     * new cache is initialized as far as we can go for now. print some
     * debugging information, if appropriate.
     */
    /* InitCatCache_DEBUG2 */
    CACHE_elog!(
        DEBUG2,
        "InitCatCache: rel=%u ind=%u id=%d nkeys=%d size=%d",
        (*cp).cc_reloid,
        (*cp).cc_indexoid,
        (*cp).id,
        (*cp).cc_nkeys,
        (*cp).cc_nbuckets
    );

    /*
     * add completed cache to top of group header's list
     */
    slist_push_head(&raw mut (*CacheHdr).ch_caches, &raw mut (*cp).cc_next);

    /*
     * back to the old context before we return...
     */
    MemoryContextSwitchTo(oldcxt);

    cp
}

/*
 * Enlarge a catcache, doubling the number of buckets.
 */
unsafe fn RehashCatCache(cp: *mut CatCache) {
    pg_func!(RehashCatCache);
    let newbucket: *mut dlist_head;
    let newnbuckets: c_int;
    let mut i: c_int;

    elog!(
        DEBUG1,
        "rehashing catalog cache id %d for %s; %d tups, %d buckets",
        (*cp).id,
        (*cp).cc_relname,
        (*cp).cc_ntup,
        (*cp).cc_nbuckets
    );

    /* Allocate a new, larger, hash table. */
    newnbuckets = (*cp).cc_nbuckets.wrapping_mul(2);
    newbucket = MemoryContextAllocZero(
        CacheMemoryContext,
        (newnbuckets as Size).wrapping_mul(size_of::<dlist_head>()),
    ) as *mut dlist_head;

    /* Move all entries from old hash table to new. */
    i = 0;
    while i < (*cp).cc_nbuckets {
        let mut iter: dlist_mutable_iter = dlist_mutable_iter {
            cur: null_mut(),
            next: null_mut(),
            end: null_mut(),
        };

        dlist_foreach_modify!(iter, (*cp).cc_bucket.add(i as usize), {
            let ct: *mut CatCTup = dlist_container!(CatCTup, cache_elem, iter.cur);
            let hashIndex: c_int = HASH_INDEX((*ct).hash_value, newnbuckets) as c_int;

            dlist_delete(iter.cur);

            /*
             * Note that each item is pushed at the tail of the new bucket,
             * not its head.  This is consistent with the SearchCatCache*()
             * routines, where matching entries are moved at the front of the
             * list to speed subsequent searches.
             */
            dlist_push_tail(newbucket.add(hashIndex as usize), &raw mut (*ct).cache_elem);
        });
        i += 1;
    }

    /* Switch to the new array. */
    pfree((*cp).cc_bucket as *mut c_void);
    (*cp).cc_nbuckets = newnbuckets;
    (*cp).cc_bucket = newbucket;
}

/*
 * Enlarge a catcache's list storage, doubling the number of buckets.
 */
unsafe fn RehashCatCacheLists(cp: *mut CatCache) {
    pg_func!(RehashCatCacheLists);
    let newbucket: *mut dlist_head;
    let newnbuckets: c_int;
    let mut i: c_int;

    elog!(
        DEBUG1,
        "rehashing catalog cache id %d for %s; %d lists, %d buckets",
        (*cp).id,
        (*cp).cc_relname,
        (*cp).cc_nlist,
        (*cp).cc_nlbuckets
    );

    /* Allocate a new, larger, hash table. */
    newnbuckets = (*cp).cc_nlbuckets.wrapping_mul(2);
    newbucket = MemoryContextAllocZero(
        CacheMemoryContext,
        (newnbuckets as Size).wrapping_mul(size_of::<dlist_head>()),
    ) as *mut dlist_head;

    /* Move all entries from old hash table to new. */
    i = 0;
    while i < (*cp).cc_nlbuckets {
        let mut iter: dlist_mutable_iter = dlist_mutable_iter {
            cur: null_mut(),
            next: null_mut(),
            end: null_mut(),
        };

        dlist_foreach_modify!(iter, (*cp).cc_lbucket.add(i as usize), {
            let cl: *mut CatCList = dlist_container!(CatCList, cache_elem, iter.cur);
            let hashIndex: c_int = HASH_INDEX((*cl).hash_value, newnbuckets) as c_int;

            dlist_delete(iter.cur);

            /*
             * Note that each item is pushed at the tail of the new bucket,
             * not its head.  This is consistent with the SearchCatCache*()
             * routines, where matching entries are moved at the front of the
             * list to speed subsequent searches.
             */
            dlist_push_tail(newbucket.add(hashIndex as usize), &raw mut (*cl).cache_elem);
        });
        i += 1;
    }

    /* Switch to the new array. */
    pfree((*cp).cc_lbucket as *mut c_void);
    (*cp).cc_nlbuckets = newnbuckets;
    (*cp).cc_lbucket = newbucket;
}

/*
 *		ConditionalCatalogCacheInitializeCache
 *
 * Call CatalogCacheInitializeCache() if not yet done.
 */
#[inline(always)]
unsafe fn ConditionalCatalogCacheInitializeCache(cache: *mut CatCache) {
    if ASSERT_CHECKING {
        /*
         * TypeCacheRelCallback() runs outside transactions and relies on TYPEOID
         * for hashing.  This isn't ideal.  Since lookup_type_cache() both
         * registers the callback and searches TYPEOID, reaching trouble likely
         * requires OOM at an unlucky moment.
         *
         * InvalidateAttoptCacheCallback() runs outside transactions and likewise
         * relies on ATTNUM.  InitPostgres() initializes ATTNUM, so it's reliable.
         */
        if !((*cache).id == TYPEOID || (*cache).id == ATTNUM) || IsTransactionState() {
            AssertCouldGetRelation();
        } else {
            Assert!(!(*cache).cc_tupdesc.is_null());
        }
    }

    if unlikely((*cache).cc_tupdesc.is_null()) {
        CatalogCacheInitializeCache(cache);
    }
}

/*
 *		CatalogCacheInitializeCache
 *
 * This function does final initialization of a catcache: obtain the tuple
 * descriptor and set up the hash and equality function links.
 */
unsafe fn CatalogCacheInitializeCache(cache: *mut CatCache) {
    pg_func!(CatalogCacheInitializeCache);
    let relation: Relation;
    let oldcxt: MemoryContext;
    let tupdesc: TupleDesc;
    let mut i: c_int;

    /* CatalogCacheInitializeCache_DEBUG1 */
    CACHE_elog!(
        DEBUG2,
        "CatalogCacheInitializeCache: cache @%p rel=%u",
        cache as *mut c_void,
        (*cache).cc_reloid
    );

    relation = table_open((*cache).cc_reloid, AccessShareLock as LOCKMODE);

    /*
     * switch to the cache context so our allocations do not vanish at the end
     * of a transaction
     */
    Assert!(!CacheMemoryContext.is_null());

    oldcxt = MemoryContextSwitchTo(CacheMemoryContext);

    /*
     * copy the relcache's tuple descriptor to permanent cache storage
     */
    tupdesc = CreateTupleDescCopyConstr(RelationGetDescr(relation));

    /*
     * save the relation's name and relisshared flag, too (cc_relname is used
     * only for debugging purposes)
     */
    (*cache).cc_relname = pstrdup(RelationGetRelationName(relation));
    (*cache).cc_relisshared = (*RelationGetForm(relation)).relisshared;

    /*
     * return to the caller's memory context and close the rel
     */
    MemoryContextSwitchTo(oldcxt);

    table_close(relation, AccessShareLock as LOCKMODE);

    CACHE_elog!(
        DEBUG2,
        "CatalogCacheInitializeCache: %s, %d keys",
        (*cache).cc_relname,
        (*cache).cc_nkeys
    );

    /*
     * initialize cache's key information
     */
    i = 0;
    while i < (*cache).cc_nkeys {
        let keytype: Oid;
        let mut eqfunc: RegProcedure = 0;
        let cc_keyno_i: c_int = *(&raw const (*cache).cc_keyno)
            .cast::<c_int>()
            .add(i as usize);
        let cc_skey_i: *mut ScanKeyData = (&raw mut (*cache).cc_skey)
            .cast::<ScanKeyData>()
            .add(i as usize);

        /* CatalogCacheInitializeCache_DEBUG2 */
        #[cfg(CACHEDEBUG)]
        {
            if cc_keyno_i > 0 {
                elog!(
                    DEBUG2,
                    "CatalogCacheInitializeCache: load %d/%d w/%d, %u",
                    i + 1,
                    (*cache).cc_nkeys,
                    cc_keyno_i,
                    (*TupleDescAttr(tupdesc, cc_keyno_i - 1)).atttypid
                );
            } else {
                elog!(
                    DEBUG2,
                    "CatalogCacheInitializeCache: load %d/%d w/%d",
                    i + 1,
                    (*cache).cc_nkeys,
                    cc_keyno_i
                );
            }
        }

        if cc_keyno_i > 0 {
            let attr: Form_pg_attribute = TupleDescAttr(tupdesc, cc_keyno_i - 1);

            keytype = (*attr).atttypid;
            /* cache key columns should always be NOT NULL */
            Assert!((*attr).attnotnull);
        } else {
            if cc_keyno_i < 0 {
                elog!(FATAL, "sys attributes are not supported in caches");
            }
            keytype = OIDOID as Oid;
        }

        GetCCHashEqFuncs(
            keytype,
            (&raw mut (*cache).cc_hashfunc)
                .cast::<CCHashFN>()
                .add(i as usize),
            &raw mut eqfunc,
            (&raw mut (*cache).cc_fastequal)
                .cast::<CCFastEqualFN>()
                .add(i as usize),
        );

        /*
         * Do equality-function lookup (we assume this won't need a catalog
         * lookup for any supported type)
         */
        fmgr_info_cxt(eqfunc, &raw mut (*cc_skey_i).sk_func, CacheMemoryContext);

        /* Initialize sk_attno suitably for HeapKeyTest() and heap scans */
        (*cc_skey_i).sk_attno = cc_keyno_i as AttrNumber;

        /* Fill in sk_strategy as well --- always standard equality */
        (*cc_skey_i).sk_strategy = BTEqualStrategyNumber as StrategyNumber;
        (*cc_skey_i).sk_subtype = InvalidOid;
        /* If a catcache key requires a collation, it must be C collation */
        (*cc_skey_i).sk_collation = C_COLLATION_OID as Oid;

        CACHE_elog!(
            DEBUG2,
            "CatalogCacheInitializeCache %s %d %p",
            (*cache).cc_relname,
            i,
            cache as *mut c_void
        );
        i += 1;
    }

    /*
     * mark this cache fully initialized
     */
    (*cache).cc_tupdesc = tupdesc;
}

/*
 * InitCatCachePhase2 -- external interface for CatalogCacheInitializeCache
 *
 * One reason to call this routine is to ensure that the relcache has
 * created entries for all the catalogs and indexes referenced by catcaches.
 * Therefore, provide an option to open the index as well as fixing the
 * cache itself.  An exception is the indexes on pg_am, which we don't use
 * (cf. IndexScanOK).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitCatCachePhase2(cache: *mut CatCache, touch_index: bool) {
    ConditionalCatalogCacheInitializeCache(cache);

    if touch_index && (*cache).id != AMOID && (*cache).id != AMNAME {
        let idesc: Relation;

        /*
         * We must lock the underlying catalog before opening the index to
         * avoid deadlock, since index_open could possibly result in reading
         * this same catalog, and if anyone else is exclusive-locking this
         * catalog and index they'll be doing it in that order.
         */
        LockRelationOid((*cache).cc_reloid, AccessShareLock as LOCKMODE);
        idesc = index_open((*cache).cc_indexoid, AccessShareLock as LOCKMODE);

        /*
         * While we've got the index open, let's check that it's unique (and
         * not just deferrable-unique, thank you very much).  This is just to
         * catch thinkos in definitions of new catcaches, so we don't worry
         * about the pg_am indexes not getting tested.
         */
        Assert!((*(*idesc).rd_index).indisunique && (*(*idesc).rd_index).indimmediate);

        index_close(idesc, AccessShareLock as LOCKMODE);
        UnlockRelationOid((*cache).cc_reloid, AccessShareLock as LOCKMODE);
    }
}

/*
 *		IndexScanOK
 *
 *		This function checks for tuples that will be fetched by
 *		IndexSupportInitialize() during relcache initialization for
 *		certain system indexes that support critical syscaches.
 *		We can't use an indexscan to fetch these, else we'll get into
 *		infinite recursion.  A plain heap scan will work, however.
 *		Once we have completed relcache initialization (signaled by
 *		criticalRelcachesBuilt), we don't have to worry anymore.
 *
 *		Similarly, during backend startup we have to be able to use the
 *		pg_authid, pg_auth_members and pg_database syscaches for
 *		authentication even if we don't yet have relcache entries for those
 *		catalogs' indexes.
 */
unsafe fn IndexScanOK(cache: *mut CatCache) -> bool {
    match (*cache).id {
        INDEXRELID => {
            /*
             * Rather than tracking exactly which indexes have to be loaded
             * before we can use indexscans (which changes from time to time),
             * just force all pg_index searches to be heap scans until we've
             * built the critical relcaches.
             */
            if !criticalRelcachesBuilt {
                return false;
            }
        }

        AMOID | AMNAME => {
            /*
             * Always do heap scans in pg_am, because it's so small there's
             * not much point in an indexscan anyway.  We *must* do this when
             * initially building critical relcache entries, but we might as
             * well just always do it.
             */
            return false;
        }

        AUTHNAME | AUTHOID | AUTHMEMMEMROLE | DATABASEOID | PARAMETERACLNAME | PARAMETERACLOID => {
            /*
             * Protect authentication lookups occurring before relcache has
             * collected entries for shared indexes.
             */
            if !criticalSharedRelcachesBuilt {
                return false;
            }
        }

        _ => {}
    }

    /* Normal case, allow index scan */
    true
}

/*
 *	SearchCatCache
 *
 *		This call searches a system cache for a tuple, opening the relation
 *		if necessary (on the first access to a particular cache).
 *
 *		The result is NULL if not found, or a pointer to a HeapTuple in
 *		the cache.  The caller must not modify the tuple, and must call
 *		ReleaseCatCache() when done with it.
 *
 * The search key values should be expressed as Datums of the key columns'
 * datatype(s).  (Pass zeroes for any unused parameters.)  As a special
 * exception, the passed-in key for a NAME column can be just a C string;
 * the caller need not go to the trouble of converting it to a fully
 * null-padded NAME.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchCatCache(
    cache: *mut CatCache,
    v1: Datum,
    v2: Datum,
    v3: Datum,
    v4: Datum,
) -> HeapTuple {
    SearchCatCacheInternal(cache, (*cache).cc_nkeys, v1, v2, v3, v4)
}

/*
 * SearchCatCacheN() are SearchCatCache() versions for a specific number of
 * arguments. The compiler can inline the body and unroll loops, making them a
 * bit faster than SearchCatCache().
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchCatCache1(cache: *mut CatCache, v1: Datum) -> HeapTuple {
    SearchCatCacheInternal(cache, 1, v1, 0, 0, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchCatCache2(cache: *mut CatCache, v1: Datum, v2: Datum) -> HeapTuple {
    SearchCatCacheInternal(cache, 2, v1, v2, 0, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchCatCache3(
    cache: *mut CatCache,
    v1: Datum,
    v2: Datum,
    v3: Datum,
) -> HeapTuple {
    SearchCatCacheInternal(cache, 3, v1, v2, v3, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchCatCache4(
    cache: *mut CatCache,
    v1: Datum,
    v2: Datum,
    v3: Datum,
    v4: Datum,
) -> HeapTuple {
    SearchCatCacheInternal(cache, 4, v1, v2, v3, v4)
}

/*
 * Work-horse for SearchCatCache/SearchCatCacheN.
 *
 * PERF: always inlined into SearchCatCache() and each SearchCatCacheN(), as
 * 19.0's static inline function is, so that nkeys is a constant there.
 */
#[inline(always)]
unsafe fn SearchCatCacheInternal(
    cache: *mut CatCache,
    nkeys: c_int,
    v1: Datum,
    v2: Datum,
    v3: Datum,
    v4: Datum,
) -> HeapTuple {
    pg_func!(SearchCatCacheInternal);
    let mut arguments: [Datum; CATCACHE_MAXKEYS as usize] = [0; CATCACHE_MAXKEYS as usize];
    let hashValue: uint32;
    let hashIndex: Index;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let bucket: *mut dlist_head;
    let mut ct: *mut CatCTup;

    Assert!((*cache).cc_nkeys == nkeys);

    /*
     * one-time startup overhead for each cache
     */
    ConditionalCatalogCacheInitializeCache(cache);

    #[cfg(CATCACHE_STATS)]
    {
        (*cc_stats(cache)).cc_searches += 1;
    }

    /* Initialize local parameter array */
    arguments[0] = v1;
    arguments[1] = v2;
    arguments[2] = v3;
    arguments[3] = v4;

    /*
     * find the hash bucket in which to look for the tuple
     */
    hashValue = CatalogCacheComputeHashValue(cache, nkeys, v1, v2, v3, v4);
    hashIndex = HASH_INDEX(hashValue, (*cache).cc_nbuckets);

    /*
     * scan the hash bucket until we find a match or exhaust our tuples
     *
     * Note: it's okay to use dlist_foreach here, even though we modify the
     * dlist within the loop, because we don't continue the loop afterwards.
     */
    bucket = (*cache).cc_bucket.add(hashIndex as usize);
    dlist_foreach!(iter, bucket, {
        ct = dlist_container!(CatCTup, cache_elem, iter.cur);

        if (*ct).dead {
            continue; /* ignore dead entries */
        }

        if (*ct).hash_value != hashValue {
            continue; /* quickly skip entry if wrong hash val */
        }

        if !CatalogCacheCompareTuple(
            cache,
            nkeys,
            (&raw const (*ct).keys).cast::<Datum>(),
            arguments.as_ptr(),
        ) {
            continue;
        }

        /*
         * We found a match in the cache.  Move it to the front of the list
         * for its hashbucket, in order to speed subsequent searches.  (The
         * most frequently accessed elements in any hashbucket will tend to be
         * near the front of the hashbucket's list.)
         */
        dlist_move_head(bucket, &raw mut (*ct).cache_elem);

        /*
         * If it's a positive entry, bump its refcount and return it. If it's
         * negative, we can report failure to the caller.
         */
        if !(*ct).negative {
            ResourceOwnerEnlarge(CurrentResourceOwner);
            (*ct).refcount += 1;
            ResourceOwnerRememberCatCacheRef(CurrentResourceOwner, &raw mut (*ct).tuple);

            CACHE_elog!(
                DEBUG2,
                "SearchCatCache(%s): found in bucket %d",
                (*cache).cc_relname,
                hashIndex as c_int
            );

            #[cfg(CATCACHE_STATS)]
            {
                (*cc_stats(cache)).cc_hits += 1;
            }

            return &raw mut (*ct).tuple;
        } else {
            CACHE_elog!(
                DEBUG2,
                "SearchCatCache(%s): found neg entry in bucket %d",
                (*cache).cc_relname,
                hashIndex as c_int
            );

            #[cfg(CATCACHE_STATS)]
            {
                (*cc_stats(cache)).cc_neg_hits += 1;
            }

            return null_mut();
        }
    });

    SearchCatCacheMiss(cache, nkeys, hashValue, hashIndex, v1, v2, v3, v4)
}

/*
 * Search the actual catalogs, rather than the cache.
 *
 * This is kept separate from SearchCatCacheInternal() to keep the fast-path
 * as small as possible.  To avoid that effort being undone by a helpful
 * compiler, try to explicitly forbid inlining.
 */
#[inline(never)]
#[allow(clippy::too_many_arguments)]
unsafe fn SearchCatCacheMiss(
    cache: *mut CatCache,
    nkeys: c_int,
    hashValue: uint32,
    hashIndex: Index,
    v1: Datum,
    v2: Datum,
    v3: Datum,
    v4: Datum,
) -> HeapTuple {
    pg_func!(SearchCatCacheMiss);
    /* uninitialized in the C */
    let mut cur_skey: [ScanKeyData; CATCACHE_MAXKEYS as usize] =
        MaybeUninit::zeroed().assume_init();
    let relation: Relation;
    let mut scandesc: SysScanDesc;
    let mut ntp: HeapTuple;
    let mut ct: *mut CatCTup;
    let mut stale: bool;
    let mut arguments: [Datum; CATCACHE_MAXKEYS as usize] = [0; CATCACHE_MAXKEYS as usize];

    /* Initialize local parameter array */
    arguments[0] = v1;
    arguments[1] = v2;
    arguments[2] = v3;
    arguments[3] = v4;

    /*
     * Tuple was not found in cache, so we have to try to retrieve it directly
     * from the relation.  If found, we will add it to the cache; if not
     * found, we will add a negative cache entry instead.
     *
     * NOTE: it is possible for recursive cache lookups to occur while reading
     * the relation --- for example, due to shared-cache-inval messages being
     * processed during table_open().  This is OK.  It's even possible for one
     * of those lookups to find and enter the very same tuple we are trying to
     * fetch here.  If that happens, we will enter a second copy of the tuple
     * into the cache.  The first copy will never be referenced again, and
     * will eventually age out of the cache, so there's no functional problem.
     * This case is rare enough that it's not worth expending extra cycles to
     * detect.
     *
     * Another case, which we *must* handle, is that the tuple could become
     * outdated during CatalogCacheCreateEntry's attempt to detoast it (since
     * AcceptInvalidationMessages can run during TOAST table access).  We do
     * not want to return already-stale catcache entries, so we loop around
     * and do the table scan again if that happens.
     */
    relation = table_open((*cache).cc_reloid, AccessShareLock as LOCKMODE);

    /*
     * Ok, need to make a lookup in the relation, copy the scankey and fill
     * out any per-call fields.
     */
    memcpy(
        cur_skey.as_mut_ptr() as *mut c_void,
        (&raw const (*cache).cc_skey) as *const c_void,
        size_of::<ScanKeyData>().wrapping_mul(nkeys as usize),
    );
    cur_skey[0].sk_argument = v1;
    cur_skey[1].sk_argument = v2;
    cur_skey[2].sk_argument = v3;
    cur_skey[3].sk_argument = v4;

    loop {
        scandesc = systable_beginscan(
            relation,
            (*cache).cc_indexoid,
            IndexScanOK(cache),
            null_mut(),
            nkeys,
            cur_skey.as_mut_ptr(),
        );

        ct = null_mut();
        stale = false;

        /* the C's while loop, whose body always ends with a break */
        #[allow(clippy::never_loop)]
        loop {
            ntp = systable_getnext(scandesc);
            if !HeapTupleIsValid(ntp) {
                break;
            }
            ct = CatalogCacheCreateEntry(cache, ntp, null_mut(), hashValue, hashIndex);
            /* upon failure, we must start the scan over */
            if ct.is_null() {
                stale = true;
                break;
            }
            /* immediately set the refcount to 1 */
            ResourceOwnerEnlarge(CurrentResourceOwner);
            (*ct).refcount += 1;
            ResourceOwnerRememberCatCacheRef(CurrentResourceOwner, &raw mut (*ct).tuple);
            break; /* assume only one match */
        }

        systable_endscan(scandesc);
        if !stale {
            break;
        }
    }

    table_close(relation, AccessShareLock as LOCKMODE);

    /*
     * If tuple was not found, we need to build a negative cache entry
     * containing a fake tuple.  The fake tuple has the correct key columns,
     * but nulls everywhere else.
     *
     * In bootstrap mode, we don't build negative entries, because the cache
     * invalidation mechanism isn't alive and can't clear them if the tuple
     * gets created later.  (Bootstrap doesn't do UPDATEs, so it doesn't need
     * cache inval for that.)
     */
    if ct.is_null() {
        if IsBootstrapProcessingMode() {
            return null_mut();
        }

        ct = CatalogCacheCreateEntry(
            cache,
            null_mut(),
            arguments.as_mut_ptr(),
            hashValue,
            hashIndex,
        );

        /* Creating a negative cache entry shouldn't fail */
        Assert!(!ct.is_null());

        CACHE_elog!(
            DEBUG2,
            "SearchCatCache(%s): Contains %d/%d tuples",
            (*cache).cc_relname,
            (*cache).cc_ntup,
            (*CacheHdr).ch_ntup
        );
        CACHE_elog!(
            DEBUG2,
            "SearchCatCache(%s): put neg entry in bucket %d",
            (*cache).cc_relname,
            hashIndex as c_int
        );

        /*
         * We are not returning the negative entry to the caller, so leave its
         * refcount zero.
         */

        return null_mut();
    }

    CACHE_elog!(
        DEBUG2,
        "SearchCatCache(%s): Contains %d/%d tuples",
        (*cache).cc_relname,
        (*cache).cc_ntup,
        (*CacheHdr).ch_ntup
    );
    CACHE_elog!(
        DEBUG2,
        "SearchCatCache(%s): put in bucket %d",
        (*cache).cc_relname,
        hashIndex as c_int
    );

    #[cfg(CATCACHE_STATS)]
    {
        (*cc_stats(cache)).cc_newloads += 1;
    }

    &raw mut (*ct).tuple
}

/*
 *	ReleaseCatCache
 *
 *	Decrement the reference count of a catcache entry (releasing the
 *	hold grabbed by a successful SearchCatCache).
 *
 *	NOTE: if compiled with -DCATCACHE_FORCE_RELEASE then catcache entries
 *	will be freed as soon as their refcount goes to zero.  In combination
 *	with aset.c's CLOBBER_FREED_MEMORY option, this provides a good test
 *	to catch references to already-released catcache entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseCatCache(tuple: HeapTuple) {
    ReleaseCatCacheWithOwner(tuple, CurrentResourceOwner);
}

#[inline(always)]
unsafe fn ReleaseCatCacheWithOwner(tuple: HeapTuple, resowner: ResourceOwner) {
    let ct: *mut CatCTup =
        (tuple as *mut c_char).wrapping_sub(offset_of!(CatCTup, tuple)) as *mut CatCTup;

    /* Safety checks to ensure we were handed a cache entry */
    Assert!((*ct).ct_magic == CT_MAGIC);
    Assert!((*ct).refcount > 0);

    (*ct).refcount -= 1;
    if !resowner.is_null() {
        ResourceOwnerForgetCatCacheRef(resowner, &raw mut (*ct).tuple);
    }

    if (cfg!(CATCACHE_FORCE_RELEASE) || (*ct).dead)
        && (*ct).refcount == 0
        && ((*ct).c_list.is_null() || (*(*ct).c_list).refcount == 0)
    {
        CatCacheRemoveCTup((*ct).my_cache, ct);
    }
}

/*
 *	GetCatCacheHashValue
 *
 *		Compute the hash value for a given set of search keys.
 *
 * The reason for exposing this as part of the API is that the hash value is
 * exposed in cache invalidation operations, so there are places outside the
 * catcache code that need to be able to compute the hash values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCatCacheHashValue(
    cache: *mut CatCache,
    v1: Datum,
    v2: Datum,
    v3: Datum,
    v4: Datum,
) -> uint32 {
    /*
     * one-time startup overhead for each cache
     */
    ConditionalCatalogCacheInitializeCache(cache);

    /*
     * calculate the hash value
     */
    CatalogCacheComputeHashValue(cache, (*cache).cc_nkeys, v1, v2, v3, v4)
}

/*
 *	SearchCatCacheList
 *
 *		Generate a list of all tuples matching a partial key (that is,
 *		a key specifying just the first K of the cache's N key columns).
 *
 *		It doesn't make any sense to specify all of the cache's key columns
 *		here: since the key is unique, there could be at most one match, so
 *		you ought to use SearchCatCache() instead.  Hence this function takes
 *		one fewer Datum argument than SearchCatCache() does.
 *
 *		The caller must not modify the list object or the pointed-to tuples,
 *		and must call ReleaseCatCacheList() when done with the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchCatCacheList(
    cache: *mut CatCache,
    nkeys: c_int,
    v1: Datum,
    v2: Datum,
    v3: Datum,
) -> *mut CatCList {
    pg_func!(SearchCatCacheList);
    let v4: Datum = 0; /* dummy last-column value */
    let mut arguments: [Datum; CATCACHE_MAXKEYS as usize] = [0; CATCACHE_MAXKEYS as usize];
    let lHashValue: uint32;
    let lHashIndex: Index;
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let lbucket: *mut dlist_head;
    let mut cl: *mut CatCList = null_mut();
    let mut ct: *mut CatCTup = null_mut();
    /* volatile in the C */
    let mut ctlist: *mut List;
    let mut ctlist_item: *mut ListCell = null_mut();
    let mut nmembers: c_int = 0;
    let mut ordered: bool = false;
    let mut ntp: HeapTuple = null_mut();
    let mut oldcxt: MemoryContext = null_mut();
    let mut i: c_int;
    let save_in_progress: *mut CatCInProgress;
    let mut in_progress_ent: CatCInProgress = CatCInProgress {
        cache: null_mut(),
        hash_value: 0,
        list: false,
        dead: false,
        next: null_mut(),
    };

    /*
     * one-time startup overhead for each cache
     */
    ConditionalCatalogCacheInitializeCache(cache);

    Assert!(nkeys > 0 && nkeys < (*cache).cc_nkeys);

    #[cfg(CATCACHE_STATS)]
    {
        (*cc_stats(cache)).cc_lsearches += 1;
    }

    /* Initialize local parameter array */
    arguments[0] = v1;
    arguments[1] = v2;
    arguments[2] = v3;
    arguments[3] = v4;

    /*
     * If we haven't previously done a list search in this cache, create the
     * bucket header array; otherwise, consider whether it's time to enlarge
     * it.
     */
    if (*cache).cc_lbucket.is_null() {
        /* Arbitrary initial size --- must be a power of 2 */
        let nbuckets: c_int = 16;

        (*cache).cc_lbucket = MemoryContextAllocZero(
            CacheMemoryContext,
            (nbuckets as Size).wrapping_mul(size_of::<dlist_head>()),
        ) as *mut dlist_head;
        /* Don't set cc_nlbuckets if we get OOM allocating cc_lbucket */
        (*cache).cc_nlbuckets = nbuckets;
    } else {
        /*
         * If the hash table has become too full, enlarge the buckets array.
         * Quite arbitrarily, we enlarge when fill factor > 2.
         */
        if (*cache).cc_nlist > (*cache).cc_nlbuckets.wrapping_mul(2) {
            RehashCatCacheLists(cache);
        }
    }

    /*
     * Find the hash bucket in which to look for the CatCList.
     */
    lHashValue = CatalogCacheComputeHashValue(cache, nkeys, v1, v2, v3, v4);
    lHashIndex = HASH_INDEX(lHashValue, (*cache).cc_nlbuckets);

    /*
     * scan the items until we find a match or exhaust our list
     *
     * Note: it's okay to use dlist_foreach here, even though we modify the
     * dlist within the loop, because we don't continue the loop afterwards.
     */
    lbucket = (*cache).cc_lbucket.add(lHashIndex as usize);
    dlist_foreach!(iter, lbucket, {
        cl = dlist_container!(CatCList, cache_elem, iter.cur);

        if (*cl).dead {
            continue; /* ignore dead entries */
        }

        if (*cl).hash_value != lHashValue {
            continue; /* quickly skip entry if wrong hash val */
        }

        /*
         * see if the cached list matches our key.
         */
        if (*cl).nkeys as c_int != nkeys {
            continue;
        }

        if !CatalogCacheCompareTuple(
            cache,
            nkeys,
            (&raw const (*cl).keys).cast::<Datum>(),
            arguments.as_ptr(),
        ) {
            continue;
        }

        /*
         * We found a matching list.  Move the list to the front of the list
         * for its hashbucket, so as to speed subsequent searches.  (We do not
         * move the members to the fronts of their hashbucket lists, however,
         * since there's no point in that unless they are searched for
         * individually.)
         */
        dlist_move_head(lbucket, &raw mut (*cl).cache_elem);

        /* Bump the list's refcount and return it */
        ResourceOwnerEnlarge(CurrentResourceOwner);
        (*cl).refcount += 1;
        ResourceOwnerRememberCatCacheListRef(CurrentResourceOwner, cl);

        CACHE_elog!(
            DEBUG2,
            "SearchCatCacheList(%s): found list",
            (*cache).cc_relname
        );

        #[cfg(CATCACHE_STATS)]
        {
            (*cc_stats(cache)).cc_lhits += 1;
        }

        return cl;
    });

    /*
     * List was not found in cache, so we have to build it by reading the
     * relation.  For each matching tuple found in the relation, use an
     * existing cache entry if possible, else build a new one.
     *
     * We have to bump the member refcounts temporarily to ensure they won't
     * get dropped from the cache while loading other members. We use a PG_TRY
     * block to ensure we can undo those refcounts if we get an error before
     * we finish constructing the CatCList.  ctlist must be valid throughout
     * the PG_TRY block.
     */
    ctlist = NIL;

    /*
     * Cache invalidation can happen while we're building the list.
     * CatalogCacheCreateEntry() handles concurrent invalidation of individual
     * tuples, but it's also possible that a new entry is concurrently added
     * that should be part of the list we're building.  Register an
     * "in-progress" entry that will receive the invalidation, until we have
     * built the final list entry.
     */
    save_in_progress = catcache_in_progress_stack;
    in_progress_ent.next = catcache_in_progress_stack;
    in_progress_ent.cache = cache;
    in_progress_ent.hash_value = lHashValue;
    in_progress_ent.list = true;
    in_progress_ent.dead = false;
    /*
     * The entry is reached from catcache_in_progress_stack, through which
     * CatCacheInvalidate sets its dead flag; the TRY body below reads and
     * writes it through this same pointer, so that the closure holds no
     * reference to it.
     */
    let in_progress_ptr: *mut CatCInProgress = &raw mut in_progress_ent;
    catcache_in_progress_stack = in_progress_ptr;

    let mut pg_try = PG_TRY(|| {
        /* uninitialized in the C */
        let mut cur_skey: [ScanKeyData; CATCACHE_MAXKEYS as usize] =
            MaybeUninit::zeroed().assume_init();
        let relation: Relation;
        let mut scandesc: SysScanDesc;
        let mut first_iter: bool = true;

        relation = table_open((*cache).cc_reloid, AccessShareLock as LOCKMODE);

        /*
         * Ok, need to make a lookup in the relation, copy the scankey and
         * fill out any per-call fields.
         */
        memcpy(
            cur_skey.as_mut_ptr() as *mut c_void,
            (&raw const (*cache).cc_skey) as *const c_void,
            size_of::<ScanKeyData>().wrapping_mul((*cache).cc_nkeys as usize),
        );
        cur_skey[0].sk_argument = v1;
        cur_skey[1].sk_argument = v2;
        cur_skey[2].sk_argument = v3;
        cur_skey[3].sk_argument = v4;

        /*
         * Scan the table for matching entries.  If an invalidation arrives
         * mid-build, we will loop back here to retry.
         */
        loop {
            /*
             * If we are retrying, release refcounts on any items created on
             * the previous iteration.  We dare not try to free them if
             * they're now unreferenced, since an error while doing that would
             * result in the PG_CATCH below doing extra refcount decrements.
             * Besides, we'll likely re-adopt those items in the next
             * iteration, so it's not worth complicating matters to try to get
             * rid of them.
             */
            foreach!(ctlist_item, ctlist, {
                ct = *lfirst(ctlist_item) as *mut CatCTup;
                Assert!((*ct).c_list.is_null());
                Assert!((*ct).refcount > 0);
                (*ct).refcount -= 1;
            });
            /* Reset ctlist in preparation for new try */
            ctlist = NIL;
            (*in_progress_ptr).dead = false;

            scandesc = systable_beginscan(
                relation,
                (*cache).cc_indexoid,
                IndexScanOK(cache),
                null_mut(),
                nkeys,
                cur_skey.as_mut_ptr(),
            );

            /* The list will be ordered iff we are doing an index scan */
            ordered = !(*scandesc).irel.is_null();

            /* Injection point to help testing the recursive invalidation case */
            if first_iter {
                INJECTION_POINT(
                    c"catcache-list-miss-systable-scan-started".as_ptr(),
                    null_mut(),
                );
                first_iter = false;
            }

            loop {
                ntp = systable_getnext(scandesc);
                if !(HeapTupleIsValid(ntp) && !(*in_progress_ptr).dead) {
                    break;
                }
                let hashValue: uint32;
                let hashIndex: Index;
                let mut found: bool = false;
                let bucket: *mut dlist_head;

                /*
                 * See if there's an entry for this tuple already.
                 */
                ct = null_mut();
                hashValue = CatalogCacheComputeTupleHashValue(cache, (*cache).cc_nkeys, ntp);
                hashIndex = HASH_INDEX(hashValue, (*cache).cc_nbuckets);

                bucket = (*cache).cc_bucket.add(hashIndex as usize);
                dlist_foreach!(iter, bucket, {
                    ct = dlist_container!(CatCTup, cache_elem, iter.cur);

                    if (*ct).dead || (*ct).negative {
                        continue; /* ignore dead and negative entries */
                    }

                    if (*ct).hash_value != hashValue {
                        continue; /* quickly skip entry if wrong hash val */
                    }

                    if !ItemPointerEquals(&raw const (*ct).tuple.t_self, &raw const (*ntp).t_self) {
                        continue; /* not same tuple */
                    }

                    /*
                     * Found a match, but can't use it if it belongs to
                     * another list already
                     */
                    if !(*ct).c_list.is_null() {
                        continue;
                    }

                    found = true;
                    break; /* A-OK */
                });

                if !found {
                    /* We didn't find a usable entry, so make a new one */
                    ct = CatalogCacheCreateEntry(cache, ntp, null_mut(), hashValue, hashIndex);

                    /* upon failure, we must start the scan over */
                    if ct.is_null() {
                        (*in_progress_ptr).dead = true;
                        break;
                    }
                }

                /* Careful here: add entry to ctlist, then bump its refcount */
                /* This way leaves state correct if lappend runs out of memory */
                ctlist = lappend(ctlist, ct as *mut c_void);
                (*ct).refcount += 1;
            }

            systable_endscan(scandesc);
            if !(*in_progress_ptr).dead {
                break;
            }
        }

        table_close(relation, AccessShareLock as LOCKMODE);

        /* Make sure the resource owner has room to remember this entry. */
        ResourceOwnerEnlarge(CurrentResourceOwner);

        /* Now we can build the CatCList entry. */
        oldcxt = MemoryContextSwitchTo(CacheMemoryContext);
        nmembers = list_length(ctlist);
        cl = palloc(
            offset_of!(CatCList, members)
                .wrapping_add((nmembers as Size).wrapping_mul(size_of::<*mut CatCTup>())),
        ) as *mut CatCList;

        /* Extract key values */
        CatCacheCopyKeys(
            (*cache).cc_tupdesc,
            nkeys,
            (&raw const (*cache).cc_keyno).cast::<c_int>(),
            arguments.as_ptr(),
            (&raw mut (*cl).keys).cast::<Datum>(),
        );
        MemoryContextSwitchTo(oldcxt);

        /*
         * We are now past the last thing that could trigger an elog before we
         * have finished building the CatCList and remembering it in the
         * resource owner.  So it's OK to fall out of the PG_TRY, and indeed
         * we'd better do so before we start marking the members as belonging
         * to the list.
         */
    });
    if PG_CATCH(&mut pg_try) {
        Assert!(catcache_in_progress_stack == in_progress_ptr);
        catcache_in_progress_stack = save_in_progress;

        foreach!(ctlist_item, ctlist, {
            ct = *lfirst(ctlist_item) as *mut CatCTup;
            Assert!((*ct).c_list.is_null());
            Assert!((*ct).refcount > 0);
            (*ct).refcount -= 1;
            if (cfg!(CATCACHE_FORCE_RELEASE) || (*ct).dead)
                && (*ct).refcount == 0
                && ((*ct).c_list.is_null() || (*(*ct).c_list).refcount == 0)
            {
                CatCacheRemoveCTup(cache, ct);
            }
        });

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);
    Assert!(catcache_in_progress_stack == in_progress_ptr);
    catcache_in_progress_stack = save_in_progress;

    (*cl).cl_magic = CL_MAGIC;
    (*cl).my_cache = cache;
    (*cl).refcount = 0; /* for the moment */
    (*cl).dead = false;
    (*cl).ordered = ordered;
    (*cl).nkeys = nkeys as c_short;
    (*cl).hash_value = lHashValue;
    (*cl).n_members = nmembers;

    i = 0;
    foreach!(ctlist_item, ctlist, {
        ct = *lfirst(ctlist_item) as *mut CatCTup;
        *(&raw mut (*cl).members)
            .cast::<*mut CatCTup>()
            .add(i as usize) = ct;
        i += 1;
        Assert!((*ct).c_list.is_null());
        (*ct).c_list = cl;
        /* release the temporary refcount on the member */
        Assert!((*ct).refcount > 0);
        (*ct).refcount -= 1;
        /* mark list dead if any members already dead */
        if (*ct).dead {
            (*cl).dead = true;
        }
    });
    Assert!(i == nmembers);

    /*
     * Add the CatCList to the appropriate bucket, and count it.
     */
    dlist_push_head(lbucket, &raw mut (*cl).cache_elem);

    (*cache).cc_nlist += 1;

    /* Finally, bump the list's refcount and return it */
    (*cl).refcount += 1;
    ResourceOwnerRememberCatCacheListRef(CurrentResourceOwner, cl);

    CACHE_elog!(
        DEBUG2,
        "SearchCatCacheList(%s): made list of %d members",
        (*cache).cc_relname,
        nmembers
    );

    cl
}

/*
 *	ReleaseCatCacheList
 *
 *	Decrement the reference count of a catcache list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseCatCacheList(list: *mut CatCList) {
    ReleaseCatCacheListWithOwner(list, CurrentResourceOwner);
}

unsafe fn ReleaseCatCacheListWithOwner(list: *mut CatCList, resowner: ResourceOwner) {
    /* Safety checks to ensure we were handed a cache entry */
    Assert!((*list).cl_magic == CL_MAGIC);
    Assert!((*list).refcount > 0);
    (*list).refcount -= 1;
    if !resowner.is_null() {
        ResourceOwnerForgetCatCacheListRef(resowner, list);
    }

    if (cfg!(CATCACHE_FORCE_RELEASE) || (*list).dead) && (*list).refcount == 0 {
        CatCacheRemoveCList((*list).my_cache, list);
    }
}

/*
 * CatalogCacheCreateEntry
 *		Create a new CatCTup entry, copying the given HeapTuple and other
 *		supplied data into it.  The new entry initially has refcount 0.
 *
 * To create a normal cache entry, ntp must be the HeapTuple just fetched
 * from scandesc, and "arguments" is not used.  To create a negative cache
 * entry, pass NULL for ntp; then "arguments" is the cache keys to use.
 * In either case, hashValue/hashIndex are the hash values computed from
 * the cache keys.
 *
 * Returns NULL if we attempt to detoast the tuple and observe that it
 * became stale.  (This cannot happen for a negative entry.)  Caller must
 * retry the tuple lookup in that case.
 */
unsafe fn CatalogCacheCreateEntry(
    cache: *mut CatCache,
    ntp: HeapTuple,
    arguments: *mut Datum,
    hashValue: uint32,
    hashIndex: Index,
) -> *mut CatCTup {
    pg_func!(CatalogCacheCreateEntry);
    let ct: *mut CatCTup;
    let oldcxt: MemoryContext;

    if !ntp.is_null() {
        let mut i: c_int;
        let mut dtp: HeapTuple = null_mut();

        /*
         * The invalidation of the in-progress entry essentially never happens
         * during our regression tests, and there's no easy way to force it to
         * fail for testing purposes.  To ensure we have test coverage for the
         * retry paths in our callers, make debug builds randomly fail about
         * 0.1% of the times through this code path, even when there's no
         * toasted fields.
         */
        if ASSERT_CHECKING {
            if pg_prng_uint32(&raw mut pg_global_prng_state) <= (PG_UINT32_MAX / 1000) {
                return null_mut();
            }
        }

        /*
         * If there are any out-of-line toasted fields in the tuple, expand
         * them in-line.  This saves cycles during later use of the catcache
         * entry, and also protects us against the possibility of the toast
         * tuples being freed before we attempt to fetch them, in case of
         * something using a slightly stale catcache entry.
         */
        if HeapTupleHasExternal(ntp) {
            let save_in_progress: *mut CatCInProgress;
            let mut in_progress_ent: CatCInProgress = CatCInProgress {
                cache: null_mut(),
                hash_value: 0,
                list: false,
                dead: false,
                next: null_mut(),
            };

            /*
             * The tuple could become stale while we are doing toast table
             * access (since AcceptInvalidationMessages can run then).  The
             * invalidation will mark our in-progress entry as dead.
             */
            save_in_progress = catcache_in_progress_stack;
            in_progress_ent.next = catcache_in_progress_stack;
            in_progress_ent.cache = cache;
            in_progress_ent.hash_value = hashValue;
            in_progress_ent.list = false;
            in_progress_ent.dead = false;
            let in_progress_ptr: *mut CatCInProgress = &raw mut in_progress_ent;
            catcache_in_progress_stack = in_progress_ptr;

            let mut pg_try = PG_TRY(|| {
                dtp = toast_flatten_tuple(ntp, (*cache).cc_tupdesc);
            });
            PG_FINALLY(&mut pg_try);
            {
                Assert!(catcache_in_progress_stack == in_progress_ptr);
                catcache_in_progress_stack = save_in_progress;
            }
            PG_END_TRY(pg_try);

            if (*in_progress_ptr).dead {
                heap_freetuple(dtp);
                return null_mut();
            }
        } else {
            dtp = ntp;
        }

        /* Allocate memory for CatCTup and the cached tuple in one go */
        ct = MemoryContextAlloc(
            CacheMemoryContext,
            MAXALIGN(size_of::<CatCTup>()).wrapping_add((*dtp).t_len as usize),
        ) as *mut CatCTup;
        (*ct).tuple.t_len = (*dtp).t_len;
        (*ct).tuple.t_self = (*dtp).t_self;
        (*ct).tuple.t_tableOid = (*dtp).t_tableOid;
        (*ct).tuple.t_data =
            (ct as *mut c_char).add(MAXALIGN(size_of::<CatCTup>())) as HeapTupleHeader;
        /* copy tuple contents */
        memcpy(
            (*ct).tuple.t_data as *mut c_char as *mut c_void,
            (*dtp).t_data as *const c_char as *const c_void,
            (*dtp).t_len as usize,
        );

        if dtp != ntp {
            heap_freetuple(dtp);
        }

        /* extract keys - they'll point into the tuple if not by-value */
        i = 0;
        while i < (*cache).cc_nkeys {
            let atp: Datum;
            let mut isnull: bool = false;

            atp = heap_getattr(
                &raw mut (*ct).tuple,
                *(&raw const (*cache).cc_keyno)
                    .cast::<c_int>()
                    .add(i as usize),
                (*cache).cc_tupdesc,
                &raw mut isnull,
            );
            Assert!(!isnull);
            *(&raw mut (*ct).keys).cast::<Datum>().add(i as usize) = atp;
            i += 1;
        }
    } else {
        /* Set up keys for a negative cache entry */
        oldcxt = MemoryContextSwitchTo(CacheMemoryContext);
        ct = palloc_object::<CatCTup>();

        /*
         * Store keys - they'll point into separately allocated memory if not
         * by-value.
         */
        CatCacheCopyKeys(
            (*cache).cc_tupdesc,
            (*cache).cc_nkeys,
            (&raw const (*cache).cc_keyno).cast::<c_int>(),
            arguments,
            (&raw mut (*ct).keys).cast::<Datum>(),
        );
        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * Finish initializing the CatCTup header, and add it to the cache's
     * linked list and counts.
     */
    (*ct).ct_magic = CT_MAGIC;
    (*ct).my_cache = cache;
    (*ct).c_list = null_mut();
    (*ct).refcount = 0; /* for the moment */
    (*ct).dead = false;
    (*ct).negative = ntp.is_null();
    (*ct).hash_value = hashValue;

    dlist_push_head(
        (*cache).cc_bucket.add(hashIndex as usize),
        &raw mut (*ct).cache_elem,
    );

    (*cache).cc_ntup += 1;
    (*CacheHdr).ch_ntup += 1;

    /*
     * If the hash table has become too full, enlarge the buckets array. Quite
     * arbitrarily, we enlarge when fill factor > 2.
     */
    if (*cache).cc_ntup > (*cache).cc_nbuckets.wrapping_mul(2) {
        RehashCatCache(cache);
    }

    ct
}

/*
 * Helper routine that frees keys stored in the keys array.
 */
unsafe fn CatCacheFreeKeys(
    tupdesc: TupleDesc,
    nkeys: c_int,
    attnos: *const c_int,
    keys: *const Datum,
) {
    let mut i: c_int;

    i = 0;
    while i < nkeys {
        let attnum: c_int = *attnos.add(i as usize);

        /* system attribute are not supported in caches */
        Assert!(attnum > 0);

        if !(*TupleDescCompactAttr(tupdesc, attnum - 1)).attbyval {
            pfree(DatumGetPointer(*keys.add(i as usize)));
        }
        i += 1;
    }
}

/*
 * Helper routine that copies the keys in the srckeys array into the dstkeys
 * one, guaranteeing that the datums are fully allocated in the current memory
 * context.
 */
unsafe fn CatCacheCopyKeys(
    tupdesc: TupleDesc,
    nkeys: c_int,
    attnos: *const c_int,
    srckeys: *const Datum,
    dstkeys: *mut Datum,
) {
    let mut i: c_int;

    /*
     * XXX: memory and lookup performance could possibly be improved by
     * storing all keys in one allocation.
     */

    i = 0;
    while i < nkeys {
        let attnum: c_int = *attnos.add(i as usize);
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, attnum - 1);
        let mut src: Datum = *srckeys.add(i as usize);
        let mut srcname: MaybeUninit<NameData> = MaybeUninit::uninit();

        /*
         * Must be careful in case the caller passed a C string where a NAME
         * is wanted: convert the given argument to a correctly padded NAME.
         * Otherwise the memcpy() done by datumCopy() could fall off the end
         * of memory.
         */
        if (*att).atttypid == NAMEOID as Oid {
            namestrcpy(srcname.as_mut_ptr(), DatumGetCString(src));
            src = NameGetDatum(srcname.as_ptr());
        }

        *dstkeys.add(i as usize) = datumCopy(src, (*att).attbyval, (*att).attlen as c_int);
        i += 1;
    }
}

/*
 *	PrepareToInvalidateCacheTuple()
 *
 *	This is part of a rather subtle chain of events, so pay attention:
 *
 *	When a tuple is inserted or deleted, it cannot be flushed from the
 *	catcaches immediately, for reasons explained at the top of cache/inval.c.
 *	Instead we have to add entry(s) for the tuple to a list of pending tuple
 *	invalidations that will be done at the end of the command or transaction.
 *
 *	The lists of tuples that need to be flushed are kept by inval.c.  This
 *	routine is a helper routine for inval.c.  Given a tuple belonging to
 *	the specified relation, find all catcaches it could be in, compute the
 *	correct hash value for each such catcache, and call the specified
 *	function to record the cache id and hash value in inval.c's lists.
 *	SysCacheInvalidate will be called later, if appropriate,
 *	using the recorded information.
 *
 *	For an insert or delete, tuple is the target tuple and newtuple is NULL.
 *	For an update, we are called just once, with tuple being the old tuple
 *	version and newtuple the new version.  We should make two list entries
 *	if the tuple's hash value changed, but only one if it didn't.
 *
 *	Note that it is irrelevant whether the given tuple is actually loaded
 *	into the catcache at the moment.  Even if it's not there now, it might
 *	be by the end of the command, or there might be a matching negative entry
 *	to flush --- or other backends' caches might have such entries --- so
 *	we have to make list entries to flush it later.
 *
 *	Also note that it's not an error if there are no catcaches for the
 *	specified relation.  inval.c doesn't know exactly which rels have
 *	catcaches --- it will call this routine for any tuple that's in a
 *	system relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareToInvalidateCacheTuple(
    relation: Relation,
    tuple: HeapTuple,
    newtuple: HeapTuple,
    function: Option<unsafe extern "C" fn(c_int, uint32, Oid, *mut c_void)>,
    context: *mut c_void,
) {
    pg_func!(PrepareToInvalidateCacheTuple);
    let mut iter: slist_iter = slist_iter { cur: null_mut() };
    let reloid: Oid;

    CACHE_elog!(DEBUG2, "PrepareToInvalidateCacheTuple: called");

    /*
     * sanity checks
     */
    Assert!(RelationIsValid(relation));
    Assert!(HeapTupleIsValid(tuple));
    Assert!(function.is_some());
    Assert!(!CacheHdr.is_null());

    reloid = RelationGetRelid(relation);

    /* ----------------
     *	for each cache
     *	   if the cache contains tuples from the specified relation
     *		   compute the tuple's hash value(s) in this cache,
     *		   and call the passed function to register the information.
     * ----------------
     */

    slist_foreach!(iter, &raw mut (*CacheHdr).ch_caches, {
        let ccp: *mut CatCache = slist_container!(CatCache, cc_next, iter.cur);
        let hashvalue: uint32;
        let dbid: Oid;

        if (*ccp).cc_reloid != reloid {
            continue;
        }

        /* Just in case cache hasn't finished initialization yet... */
        ConditionalCatalogCacheInitializeCache(ccp);

        hashvalue = CatalogCacheComputeTupleHashValue(ccp, (*ccp).cc_nkeys, tuple);
        dbid = if (*ccp).cc_relisshared {
            0 as Oid
        } else {
            MyDatabaseId
        };

        function.unwrap_unchecked()((*ccp).id, hashvalue, dbid, context);

        if !newtuple.is_null() {
            let newhashvalue: uint32;

            newhashvalue = CatalogCacheComputeTupleHashValue(ccp, (*ccp).cc_nkeys, newtuple);

            if newhashvalue != hashvalue {
                function.unwrap_unchecked()((*ccp).id, newhashvalue, dbid, context);
            }
        }
    });
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseCatCache(res: Datum) {
    ReleaseCatCacheWithOwner(DatumGetPointer(res) as HeapTuple, null_mut());
}

unsafe extern "C" fn ResOwnerPrintCatCache(res: Datum) -> *mut c_char {
    let tuple: HeapTuple = DatumGetPointer(res) as HeapTuple;
    let ct: *mut CatCTup =
        (tuple as *mut c_char).wrapping_sub(offset_of!(CatCTup, tuple)) as *mut CatCTup;

    /* Safety check to ensure we were handed a cache entry */
    Assert!((*ct).ct_magic == CT_MAGIC);

    psprintf!(
        "cache %s (%d), tuple %u/%u has count %d",
        (*(*ct).my_cache).cc_relname,
        (*(*ct).my_cache).id,
        ItemPointerGetBlockNumber(&raw const (*tuple).t_self),
        ItemPointerGetOffsetNumber(&raw const (*tuple).t_self) as c_int as c_uint,
        (*ct).refcount
    )
}

unsafe extern "C" fn ResOwnerReleaseCatCacheList(res: Datum) {
    ReleaseCatCacheListWithOwner(DatumGetPointer(res) as *mut CatCList, null_mut());
}

unsafe extern "C" fn ResOwnerPrintCatCacheList(res: Datum) -> *mut c_char {
    let list: *mut CatCList = DatumGetPointer(res) as *mut CatCList;

    psprintf!(
        "cache %s (%d), list %p has count %d",
        (*(*list).my_cache).cc_relname,
        (*(*list).my_cache).id,
        list as *mut c_void,
        (*list).refcount
    )
}
