/*-------------------------------------------------------------------------
 *
 * namespace.rs
 *	  code to support accessing and searching namespaces
 *
 * This is separate from pg_namespace.c, which contains the routines that
 * directly manipulate the pg_namespace system catalog.  This module
 * provides routines associated with defining a "namespace search path"
 * and implementing search-path-controlled searches.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/catalog/namespace.rs
 *
 * Ported from namespace.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{atoi, memcmp, memcpy, strcmp, strncmp};
use pg_sys::*;

pg_check_decl!(RangeVarGetRelidExtended(_, _, _, _, _));
pg_check_decl!(RangeVarGetCreationNamespace(_));
pg_check_decl!(RangeVarGetAndCheckCreationNamespace(_, _, _));
pg_check_decl!(RangeVarAdjustRelationPersistence(_, _));
pg_check_decl!(RelnameGetRelid(_));
pg_check_decl!(RelationIsVisible(_));
pg_check_decl!(TypenameGetTypid(_));
pg_check_decl!(TypenameGetTypidExtended(_, _));
pg_check_decl!(TypeIsVisible(_));
pg_check_decl!(FuncnameGetCandidates(_, _, _, _, _, _, _, _));
pg_check_decl!(FunctionIsVisible(_));
pg_check_decl!(OpernameGetOprid(_, _, _));
pg_check_decl!(OpernameGetCandidates(_, _, _, _));
pg_check_decl!(OperatorIsVisible(_));
pg_check_decl!(OpclassnameGetOpcid(_, _));
pg_check_decl!(OpclassIsVisible(_));
pg_check_decl!(OpfamilynameGetOpfid(_, _));
pg_check_decl!(OpfamilyIsVisible(_));
pg_check_decl!(CollationGetCollid(_));
pg_check_decl!(CollationIsVisible(_));
pg_check_decl!(ConversionGetConid(_));
pg_check_decl!(ConversionIsVisible(_));
pg_check_decl!(get_statistics_object_oid(_, _));
pg_check_decl!(StatisticsObjIsVisible(_));
pg_check_decl!(get_ts_parser_oid(_, _));
pg_check_decl!(TSParserIsVisible(_));
pg_check_decl!(get_ts_dict_oid(_, _));
pg_check_decl!(TSDictionaryIsVisible(_));
pg_check_decl!(get_ts_template_oid(_, _));
pg_check_decl!(TSTemplateIsVisible(_));
pg_check_decl!(get_ts_config_oid(_, _));
pg_check_decl!(TSConfigIsVisible(_));
pg_check_decl!(DeconstructQualifiedName(_, _, _));
pg_check_decl!(LookupNamespaceNoError(_));
pg_check_decl!(LookupExplicitNamespace(_, _));
pg_check_decl!(LookupCreationNamespace(_));
pg_check_decl!(CheckSetNamespace(_, _));
pg_check_decl!(QualifiedNameGetCreationNamespace(_, _));
pg_check_decl!(get_namespace_oid(_, _));
pg_check_decl!(makeRangeVarFromNameList(_));
pg_check_decl!(NameListToString(_));
pg_check_decl!(NameListToQuotedString(_));
pg_check_decl!(isTempNamespace(_));
pg_check_decl!(isTempToastNamespace(_));
pg_check_decl!(isTempOrTempToastNamespace(_));
pg_check_decl!(isAnyTempNamespace(_));
pg_check_decl!(isOtherTempNamespace(_));
pg_check_decl!(checkTempNamespaceStatus(_));
pg_check_decl!(GetTempNamespaceProcNumber(_));
pg_check_decl!(GetTempToastNamespace());
pg_check_decl!(GetTempNamespaceState(_, _));
pg_check_decl!(SetTempNamespaceState(_, _));
pg_check_decl!(GetSearchPathMatcher(_));
pg_check_decl!(CopySearchPathMatcher(_));
pg_check_decl!(SearchPathMatchesCurrentEnvironment(_));
pg_check_decl!(get_collation_oid(_, _));
pg_check_decl!(get_conversion_oid(_, _));
pg_check_decl!(FindDefaultConversionProc(_, _));
pg_check_decl!(AtEOXact_Namespace(_, _));
pg_check_decl!(AtEOSubXact_Namespace(_, _, _));
pg_check_decl!(ResetTempTableNamespace());
pg_check_decl!(check_search_path(_, _, _));
pg_check_decl!(assign_search_path(_, _));
pg_check_decl!(InitializeSearchPath());
pg_check_decl!(fetch_search_path(_));
pg_check_decl!(fetch_search_path_array(_, _));
pg_check_decl!(pg_table_is_visible(_));
pg_check_decl!(pg_type_is_visible(_));
pg_check_decl!(pg_function_is_visible(_));
pg_check_decl!(pg_operator_is_visible(_));
pg_check_decl!(pg_opclass_is_visible(_));
pg_check_decl!(pg_opfamily_is_visible(_));
pg_check_decl!(pg_collation_is_visible(_));
pg_check_decl!(pg_conversion_is_visible(_));
pg_check_decl!(pg_statistics_obj_is_visible(_));
pg_check_decl!(pg_ts_parser_is_visible(_));
pg_check_decl!(pg_ts_dict_is_visible(_));
pg_check_decl!(pg_ts_template_is_visible(_));
pg_check_decl!(pg_ts_config_is_visible(_));
pg_check_decl!(pg_my_temp_schema(_));
pg_check_decl!(pg_is_other_temp_schema(_));

/*
 * The namespace search path is a possibly-empty list of namespace OIDs.
 * In addition to the explicit list, implicitly-searched namespaces
 * may be included:
 *
 * 1. If a TEMP table namespace has been initialized in this session, it
 * is implicitly searched first.
 *
 * 2. The system catalog namespace is always searched.  If the system
 * namespace is present in the explicit path then it will be searched in
 * the specified order; otherwise it will be searched after TEMP tables and
 * *before* the explicit list.  (It might seem that the system namespace
 * should be implicitly last, but this behavior appears to be required by
 * SQL99.  Also, this provides a way to search the system namespace first
 * without thereby making it the default creation target namespace.)
 *
 * For security reasons, searches using the search path will ignore the temp
 * namespace when searching for any object type other than relations and
 * types.  (We must allow types since temp tables have rowtypes.)
 *
 * The default creation target namespace is always the first element of the
 * explicit list.  If the explicit list is empty, there is no default target.
 *
 * The textual specification of search_path can include "$user" to refer to
 * the namespace named the same as the current user, if any.  (This is just
 * ignored if there is no such namespace.)	Also, it can include "pg_temp"
 * to refer to the current backend's temp namespace.  This is usually also
 * ignorable if the temp namespace hasn't been set up, but there's a special
 * case: if "pg_temp" appears first then it should be the default creation
 * target.  We kluge this case a little bit so that the temp namespace isn't
 * set up until the first attempt to create something in it.  (The reason for
 * klugery is that we can't create the temp namespace outside a transaction,
 * but initial GUC processing of search_path happens outside a transaction.)
 * activeTempCreationPending is true if "pg_temp" appears first in the string
 * but is not reflected in activeCreationNamespace because the namespace isn't
 * set up yet.
 *
 * In bootstrap mode, the search path is set equal to "pg_catalog", so that
 * the system namespace is the only one searched or inserted into.
 * initdb is also careful to set search_path to "pg_catalog" for its
 * post-bootstrap standalone backend runs.  Otherwise the default search
 * path is determined by GUC.  The factory default path contains the PUBLIC
 * namespace (if it exists), preceded by the user's personal namespace
 * (if one exists).
 *
 * activeSearchPath is always the actually active path; it points to
 * baseSearchPath which is the list derived from namespace_search_path.
 *
 * If baseSearchPathValid is false, then baseSearchPath (and other derived
 * variables) need to be recomputed from namespace_search_path, or retrieved
 * from the search path cache if there haven't been any syscache
 * invalidations.  We mark it invalid upon an assignment to
 * namespace_search_path or receipt of a syscache invalidation event for
 * pg_namespace or pg_authid.  The recomputation is done during the next
 * lookup attempt.
 *
 * Any namespaces mentioned in namespace_search_path that are not readable
 * by the current user ID are simply left out of baseSearchPath; so
 * we have to be willing to recompute the path when current userid changes.
 * namespaceUser is the userid the path has been computed for.
 *
 * Note: all data pointed to by these List variables is in TopMemoryContext.
 *
 * activePathGeneration is incremented whenever the effective values of
 * activeSearchPath/activeCreationNamespace/activeTempCreationPending change.
 * This can be used to quickly detect whether any change has happened since
 * a previous examination of the search path state.
 */

/* These variables define the actually active state: */

static mut activeSearchPath: *mut List = NIL;

/* default place to create stuff; if InvalidOid, no default */
static mut activeCreationNamespace: Oid = InvalidOid;

/* if true, activeCreationNamespace is wrong, it should be temp namespace */
static mut activeTempCreationPending: bool = false;

/* current generation counter; make sure this is never zero */
static mut activePathGeneration: uint64 = 1;

/* These variables are the values last derived from namespace_search_path: */

static mut baseSearchPath: *mut List = NIL;

static mut baseCreationNamespace: Oid = InvalidOid;

static mut baseTempCreationPending: bool = false;

static mut namespaceUser: Oid = InvalidOid;

/* The above four values are valid only if baseSearchPathValid */
static mut baseSearchPathValid: bool = true;

/*
 * Storage for search path cache.  Clear searchPathCacheValid as a simple
 * way to invalidate *all* the cache entries, not just the active one.
 */
static mut searchPathCacheValid: bool = false;
static mut SearchPathCacheContext: MemoryContext = null_mut();

#[repr(C)]
#[derive(Clone, Copy)]
struct SearchPathCacheKey {
    searchPath: *const c_char,
    roleid: Oid,
}

#[repr(C)]
struct SearchPathCacheEntry {
    key: SearchPathCacheKey,
    oidlist: *mut List,   /* namespace OIDs that pass ACL checks */
    finalPath: *mut List, /* cached final computed search path */
    firstNS: Oid,         /* first explicitly-listed namespace */
    temp_missing: bool,
    forceRecompute: bool, /* force recompute of finalPath */

    /* needed for simplehash */
    status: c_char,
}

/* Layout of the C's structs (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<SearchPathCacheKey>() == 16);
    assert!(offset_of!(SearchPathCacheKey, searchPath) == 0);
    assert!(offset_of!(SearchPathCacheKey, roleid) == 8);
    assert!(size_of::<SearchPathCacheEntry>() == 40);
    assert!(offset_of!(SearchPathCacheEntry, key) == 0);
    assert!(offset_of!(SearchPathCacheEntry, oidlist) == 16);
    assert!(offset_of!(SearchPathCacheEntry, finalPath) == 24);
    assert!(offset_of!(SearchPathCacheEntry, firstNS) == 32);
    assert!(offset_of!(SearchPathCacheEntry, temp_missing) == 36);
    assert!(offset_of!(SearchPathCacheEntry, forceRecompute) == 37);
    assert!(offset_of!(SearchPathCacheEntry, status) == 38);
};

/*
 * myTempNamespace is InvalidOid until and unless a TEMP namespace is set up
 * in a particular backend session (this happens when a CREATE TEMP TABLE
 * command is first executed).  Thereafter it's the OID of the temp namespace.
 *
 * myTempToastNamespace is the OID of the namespace for my temp tables' toast
 * tables.  It is set when myTempNamespace is, and is InvalidOid before that.
 *
 * myTempNamespaceSubID shows whether we've created the TEMP namespace in the
 * current subtransaction.  The flag propagates up the subtransaction tree,
 * so the main transaction will correctly recognize the flag if all
 * intermediate subtransactions commit.  When it is InvalidSubTransactionId,
 * we either haven't made the TEMP namespace yet, or have successfully
 * committed its creation, depending on whether myTempNamespace is valid.
 */
static mut myTempNamespace: Oid = InvalidOid;

static mut myTempToastNamespace: Oid = InvalidOid;

static mut myTempNamespaceSubID: SubTransactionId = InvalidSubTransactionId;

/*
 * This is the user's textual search path specification --- it's the value
 * of the GUC variable 'search_path'.
 */
#[unsafe(no_mangle)]
pub static mut namespace_search_path: *mut c_char = null_mut();

/* namespace_search_path has the type catalog/namespace.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::namespace_search_path,
            &raw mut namespace_search_path,
        ];
    }
};

/* Local functions */
/* (declared in the C: RelationIsVisibleExt through MatchNamedCall) */

/*
 * Recomputing the namespace path can be costly when done frequently, such as
 * when a function has search_path set in proconfig. Add a search path cache
 * that can be used by recomputeNamespacePath().
 *
 * The cache is also used to remember already-validated strings in
 * check_search_path() to avoid the need to call SplitIdentifierString()
 * repeatedly.
 *
 * The search path cache is based on a wrapper around a simplehash hash table
 * (nsphash, defined below). The spcache wrapper deals with OOM while trying
 * to initialize a key, optimizes repeated lookups of the same key, and also
 * offers a more convenient API.
 */

#[inline(always)]
unsafe fn spcachekey_hash(key: SearchPathCacheKey) -> uint32 {
    let mut hs: fasthash_state = fasthash_state { accum: 0, hash: 0 }; /* uninitialized in the C */
    let sp_len: c_int;

    fasthash_init(&raw mut hs, 0);

    hs.accum = key.roleid as uint64;
    fasthash_combine(&raw mut hs);

    /*
     * Combine search path into the hash and save the length for tweaking the
     * final mix.
     */
    sp_len = fasthash_accum_cstring(&raw mut hs, key.searchPath) as c_int;

    fasthash_final32(&raw mut hs, sp_len as uint64)
}

#[inline(always)]
unsafe fn spcachekey_equal(a: SearchPathCacheKey, b: SearchPathCacheKey) -> bool {
    a.roleid == b.roleid && strcmp(a.searchPath, b.searchPath) == 0
}

/*
 * #define SH_PREFIX		nsphash
 * #define SH_ELEMENT_TYPE	SearchPathCacheEntry
 * #define SH_KEY_TYPE		SearchPathCacheKey
 * #define SH_KEY			key
 * #define SH_HASH_KEY(tb, key)   	spcachekey_hash(key)
 * #define SH_EQUAL(tb, a, b)		spcachekey_equal(a, b)
 * #define SH_SCOPE		static inline
 * #define SH_DECLARE
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).
 */
struct nsphash;

impl SimpleHash for nsphash {
    type SH_ELEMENT_TYPE = SearchPathCacheEntry;
    type SH_KEY_TYPE = SearchPathCacheKey;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"nsphash_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"nsphash_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut SearchPathCacheEntry) -> *mut SearchPathCacheKey {
        &raw mut (*a).key
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut SearchPathCacheEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut nsphash_hash, key: SearchPathCacheKey) -> uint32 {
        spcachekey_hash(key)
    }

    unsafe fn SH_EQUAL(
        _tb: *mut nsphash_hash,
        a: SearchPathCacheKey,
        b: SearchPathCacheKey,
    ) -> bool {
        spcachekey_equal(a, b)
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(_tb: *mut nsphash_hash, _a: *mut SearchPathCacheEntry) -> *mut uint32 {
        pg_unreachable()
    }
}

type nsphash_hash = SH_TYPE<nsphash>;

/* the functions of the template that this file calls, by their C names */
unsafe fn nsphash_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut nsphash_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn nsphash_insert(
    tb: *mut nsphash_hash,
    key: SearchPathCacheKey,
    found: *mut bool,
) -> *mut SearchPathCacheEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn nsphash_lookup(
    tb: *mut nsphash_hash,
    key: SearchPathCacheKey,
) -> *mut SearchPathCacheEntry {
    SH_LOOKUP(tb, key)
}

/*
 * We only expect a small number of unique search_path strings to be used. If
 * this cache grows to an unreasonable size, reset it to avoid steady-state
 * memory growth. Most likely, only a few of those entries will benefit from
 * the cache, and the cache will be quickly repopulated with such entries.
 */
/* #define SPCACHE_RESET_THRESHOLD		256 */
const SPCACHE_RESET_THRESHOLD: c_int = 256;

static mut SearchPathCache: *mut nsphash_hash = null_mut();
static mut LastSearchPathCacheEntry: *mut SearchPathCacheEntry = null_mut();

/*
 * Create or reset search_path cache as necessary.
 */
unsafe fn spcache_init() {
    if !SearchPathCache.is_null()
        && searchPathCacheValid
        && (*SearchPathCache).members < SPCACHE_RESET_THRESHOLD as uint32
    {
        return;
    }

    searchPathCacheValid = false;
    baseSearchPathValid = false;

    /*
     * Make sure we don't leave dangling pointers if a failure happens during
     * initialization.
     */
    SearchPathCache = null_mut();
    LastSearchPathCacheEntry = null_mut();

    if SearchPathCacheContext.is_null() {
        /* Make the context we'll keep search path cache hashtable in */
        SearchPathCacheContext = AllocSetContextCreate(
            TopMemoryContext,
            c"search_path processing cache",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        MemoryContextReset(SearchPathCacheContext);
    }

    /* arbitrary initial starting size of 16 elements */
    SearchPathCache = nsphash_create(SearchPathCacheContext, 16, null_mut());
    searchPathCacheValid = true;
}

/*
 * Look up entry in search path cache without inserting. Returns NULL if not
 * present.
 */
unsafe fn spcache_lookup(searchPath: *const c_char, roleid: Oid) -> *mut SearchPathCacheEntry {
    if !LastSearchPathCacheEntry.is_null()
        && (*LastSearchPathCacheEntry).key.roleid == roleid
        && strcmp((*LastSearchPathCacheEntry).key.searchPath, searchPath) == 0
    {
        LastSearchPathCacheEntry
    } else {
        let entry: *mut SearchPathCacheEntry;
        let cachekey: SearchPathCacheKey = SearchPathCacheKey { searchPath, roleid };

        entry = nsphash_lookup(SearchPathCache, cachekey);
        if !entry.is_null() {
            LastSearchPathCacheEntry = entry;
        }
        entry
    }
}

/*
 * Look up or insert entry in search path cache.
 *
 * Initialize key safely, so that OOM does not leave an entry without a valid
 * key. Caller must ensure that non-key contents are properly initialized.
 */
unsafe fn spcache_insert(searchPath: *const c_char, roleid: Oid) -> *mut SearchPathCacheEntry {
    if !LastSearchPathCacheEntry.is_null()
        && (*LastSearchPathCacheEntry).key.roleid == roleid
        && strcmp((*LastSearchPathCacheEntry).key.searchPath, searchPath) == 0
    {
        LastSearchPathCacheEntry
    } else {
        let mut entry: *mut SearchPathCacheEntry;
        let mut cachekey: SearchPathCacheKey = SearchPathCacheKey { searchPath, roleid };

        /*
         * searchPath is not saved in SearchPathCacheContext. First perform a
         * lookup, and copy searchPath only if we need to create a new entry.
         */
        entry = nsphash_lookup(SearchPathCache, cachekey);

        if entry.is_null() {
            let mut found: bool = false;

            cachekey.searchPath = MemoryContextStrdup(SearchPathCacheContext, searchPath);
            entry = nsphash_insert(SearchPathCache, cachekey, &raw mut found);
            Assert!(!found);

            (*entry).oidlist = NIL;
            (*entry).finalPath = NIL;
            (*entry).firstNS = InvalidOid;
            (*entry).temp_missing = false;
            (*entry).forceRecompute = false;
            /* do not touch entry->status, used by simplehash */
        }

        LastSearchPathCacheEntry = entry;
        entry
    }
}

/*
 * RangeVarGetRelidExtended
 *		Given a RangeVar describing an existing relation,
 *		select the proper namespace and look up the relation OID.
 *
 * If the schema or relation is not found, return InvalidOid if flags contains
 * RVR_MISSING_OK, otherwise raise an error.
 *
 * If flags contains RVR_NOWAIT, throw an error if we'd have to wait for a
 * lock.
 *
 * If flags contains RVR_SKIP_LOCKED, return InvalidOid if we'd have to wait
 * for a lock.
 *
 * flags cannot contain both RVR_NOWAIT and RVR_SKIP_LOCKED.
 *
 * Note that if RVR_MISSING_OK and RVR_SKIP_LOCKED are both specified, a
 * return value of InvalidOid could either mean the relation is missing or it
 * could not be locked.
 *
 * Callback allows caller to check permissions or acquire additional locks
 * prior to grabbing the relation lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RangeVarGetRelidExtended(
    relation: *const RangeVar,
    lockmode: LOCKMODE,
    flags: uint32,
    callback: RangeVarGetRelidCallback,
    callback_arg: *mut c_void,
) -> Oid {
    pg_func!(RangeVarGetRelidExtended);
    let mut inval_count: uint64;
    let mut relId: Oid;
    let mut oldRelId: Oid = InvalidOid;
    let mut retry: bool = false;
    let missing_ok: bool = (flags & RVR_MISSING_OK as uint32) != 0;

    /* verify that flags do no conflict */
    Assert!(!((flags & RVR_NOWAIT as uint32) != 0 && (flags & RVR_SKIP_LOCKED as uint32) != 0));

    /*
     * We check the catalog name and then ignore it.
     */
    if !(*relation).catalogname.is_null() {
        if strcmp((*relation).catalogname, get_database_name(MyDatabaseId)) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cross-database references are not implemented: \"%s.%s.%s\"",
                    (*relation).catalogname,
                    (*relation).schemaname,
                    (*relation).relname
                )
            );
        }
    }

    /*
     * DDL operations can change the results of a name lookup.  Since all such
     * operations will generate invalidation messages, we keep track of
     * whether any such messages show up while we're performing the operation,
     * and retry until either (1) no more invalidation messages show up or (2)
     * the answer doesn't change.
     *
     * But if lockmode = NoLock, then we assume that either the caller is OK
     * with the answer changing under them, or that they already hold some
     * appropriate lock, and therefore return the first answer we get without
     * checking for invalidation messages.  Also, if the requested lock is
     * already held, LockRelationOid will not AcceptInvalidationMessages, so
     * we may fail to notice a change.  We could protect against that case by
     * calling AcceptInvalidationMessages() before beginning this loop, but
     * that would add a significant amount overhead, so for now we don't.
     */
    loop {
        /*
         * Remember this value, so that, after looking up the relation name
         * and locking its OID, we can check whether any invalidation messages
         * have been processed that might require a do-over.
         */
        inval_count = SharedInvalidMessageCounter;

        /*
         * Some non-default relpersistence value may have been specified.  The
         * parser never generates such a RangeVar in simple DML, but it can
         * happen in contexts such as "CREATE TEMP TABLE foo (f1 int PRIMARY
         * KEY)".  Such a command will generate an added CREATE INDEX
         * operation, which must be careful to find the temp table, even when
         * pg_temp is not first in the search path.
         */
        if (*relation).relpersistence == RELPERSISTENCE_TEMP as c_char {
            if !OidIsValid(myTempNamespace) {
                relId = InvalidOid; /* this probably can't happen? */
            } else {
                if !(*relation).schemaname.is_null() {
                    let namespaceId: Oid;

                    namespaceId = LookupExplicitNamespace((*relation).schemaname, missing_ok);

                    /*
                     * For missing_ok, allow a non-existent schema name to
                     * return InvalidOid.
                     */
                    if namespaceId != myTempNamespace {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                            errmsg!("temporary tables cannot specify a schema name")
                        );
                    }
                }

                relId = get_relname_relid((*relation).relname, myTempNamespace);
            }
        } else if !(*relation).schemaname.is_null() {
            let namespaceId: Oid;

            /* use exact schema given */
            namespaceId = LookupExplicitNamespace((*relation).schemaname, missing_ok);
            if missing_ok && !OidIsValid(namespaceId) {
                relId = InvalidOid;
            } else {
                relId = get_relname_relid((*relation).relname, namespaceId);
            }
        } else {
            /* search the namespace path */
            relId = RelnameGetRelid((*relation).relname);
        }

        /*
         * Invoke caller-supplied callback, if any.
         *
         * This callback is a good place to check permissions: we haven't
         * taken the table lock yet (and it's really best to check permissions
         * before locking anything!), but we've gotten far enough to know what
         * OID we think we should lock.  Of course, concurrent DDL might
         * change things while we're waiting for the lock, but in that case
         * the callback will be invoked again for the new OID.
         */
        if callback.is_some() {
            callback.unwrap_unchecked()(relation, relId, oldRelId, callback_arg);
        }

        /*
         * If no lock requested, we assume the caller knows what they're
         * doing.  They should have already acquired a heavyweight lock on
         * this relation earlier in the processing of this same statement, so
         * it wouldn't be appropriate to AcceptInvalidationMessages() here, as
         * that might pull the rug out from under them.
         */
        if lockmode == NoLock {
            break;
        }

        /*
         * If, upon retry, we get back the same OID we did last time, then the
         * invalidation messages we processed did not change the final answer.
         * So we're done.
         *
         * If we got a different OID, we've locked the relation that used to
         * have this name rather than the one that does now.  So release the
         * lock.
         */
        if retry {
            if relId == oldRelId {
                break;
            }
            if OidIsValid(oldRelId) {
                UnlockRelationOid(oldRelId, lockmode);
            }
        }

        /*
         * Lock relation.  This will also accept any pending invalidation
         * messages.  If we got back InvalidOid, indicating not found, then
         * there's nothing to lock, but we accept invalidation messages
         * anyway, to flush any negative catcache entries that may be
         * lingering.
         */
        if !OidIsValid(relId) {
            AcceptInvalidationMessages();
        } else if (flags & (RVR_NOWAIT | RVR_SKIP_LOCKED) as uint32) == 0 {
            LockRelationOid(relId, lockmode);
        } else if !ConditionalLockRelationOid(relId, lockmode) {
            let elevel: c_int = if (flags & RVR_SKIP_LOCKED as uint32) != 0 {
                DEBUG1
            } else {
                ERROR
            };

            if !(*relation).schemaname.is_null() {
                ereport!(
                    elevel,
                    errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                    errmsg!(
                        "could not obtain lock on relation \"%s.%s\"",
                        (*relation).schemaname,
                        (*relation).relname
                    )
                );
            } else {
                ereport!(
                    elevel,
                    errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                    errmsg!(
                        "could not obtain lock on relation \"%s\"",
                        (*relation).relname
                    )
                );
            }

            return InvalidOid;
        }

        /*
         * If no invalidation message were processed, we're done!
         */
        if inval_count == SharedInvalidMessageCounter {
            break;
        }

        /*
         * Something may have changed.  Let's repeat the name lookup, to make
         * sure this name still references the same relation it did
         * previously.
         */
        retry = true;
        oldRelId = relId;
    }

    if !OidIsValid(relId) {
        let elevel: c_int = if missing_ok { DEBUG1 } else { ERROR };

        if !(*relation).schemaname.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!(
                    "relation \"%s.%s\" does not exist",
                    (*relation).schemaname,
                    (*relation).relname
                )
            );
        } else {
            ereport!(
                elevel,
                errcode(ERRCODE_UNDEFINED_TABLE),
                errmsg!("relation \"%s\" does not exist", (*relation).relname)
            );
        }
    }
    relId
}

/*
 * RangeVarGetCreationNamespace
 *		Given a RangeVar describing a to-be-created relation,
 *		choose which namespace to create it in.
 *
 * Note: calling this may result in a CommandCounterIncrement operation.
 * That will happen on the first request for a temp table in any particular
 * backend run; we will need to either create or clean out the temp schema.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RangeVarGetCreationNamespace(newRelation: *const RangeVar) -> Oid {
    pg_func!(RangeVarGetCreationNamespace);
    let namespaceId: Oid;

    /*
     * We check the catalog name and then ignore it.
     */
    if !(*newRelation).catalogname.is_null() {
        if strcmp((*newRelation).catalogname, get_database_name(MyDatabaseId)) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cross-database references are not implemented: \"%s.%s.%s\"",
                    (*newRelation).catalogname,
                    (*newRelation).schemaname,
                    (*newRelation).relname
                )
            );
        }
    }

    if !(*newRelation).schemaname.is_null() {
        /* check for pg_temp alias */
        if strcmp((*newRelation).schemaname, c"pg_temp".as_ptr()) == 0 {
            /* Initialize temp namespace */
            AccessTempTableNamespace(false);
            return myTempNamespace;
        }
        /* use exact schema given */
        namespaceId = get_namespace_oid((*newRelation).schemaname, false);
        /* we do not check for USAGE rights here! */
    } else if (*newRelation).relpersistence == RELPERSISTENCE_TEMP as c_char {
        /* Initialize temp namespace */
        AccessTempTableNamespace(false);
        return myTempNamespace;
    } else {
        /* use the default creation namespace */
        recomputeNamespacePath();
        if activeTempCreationPending {
            /* Need to initialize temp namespace */
            AccessTempTableNamespace(true);
            return myTempNamespace;
        }
        namespaceId = activeCreationNamespace;
        if !OidIsValid(namespaceId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("no schema has been selected to create in")
            );
        }
    }

    /* Note: callers will check for CREATE rights when appropriate */

    namespaceId
}

/*
 * RangeVarGetAndCheckCreationNamespace
 *
 * This function returns the OID of the namespace in which a new relation
 * with a given name should be created.  If the user does not have CREATE
 * permission on the target namespace, this function will instead signal
 * an ERROR.
 *
 * If non-NULL, *existing_relation_id is set to the OID of any existing relation
 * with the same name which already exists in that namespace, or to InvalidOid
 * if no such relation exists.
 *
 * If lockmode != NoLock, the specified lock mode is acquired on the existing
 * relation, if any, provided that the current user owns the target relation.
 * However, if lockmode != NoLock and the user does not own the target
 * relation, we throw an ERROR, as we must not try to lock relations the
 * user does not have permissions on.
 *
 * As a side effect, this function acquires AccessShareLock on the target
 * namespace.  Without this, the namespace could be dropped before our
 * transaction commits, leaving behind relations with relnamespace pointing
 * to a no-longer-existent namespace.
 *
 * As a further side-effect, if the selected namespace is a temporary namespace,
 * we mark the RangeVar as RELPERSISTENCE_TEMP.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RangeVarGetAndCheckCreationNamespace(
    relation: *mut RangeVar,
    lockmode: LOCKMODE,
    existing_relation_id: *mut Oid,
) -> Oid {
    pg_func!(RangeVarGetAndCheckCreationNamespace);
    let mut inval_count: uint64;
    let mut relid: Oid;
    let mut oldrelid: Oid = InvalidOid;
    let mut nspid: Oid;
    let mut oldnspid: Oid = InvalidOid;
    let mut retry: bool = false;

    /*
     * We check the catalog name and then ignore it.
     */
    if !(*relation).catalogname.is_null() {
        if strcmp((*relation).catalogname, get_database_name(MyDatabaseId)) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cross-database references are not implemented: \"%s.%s.%s\"",
                    (*relation).catalogname,
                    (*relation).schemaname,
                    (*relation).relname
                )
            );
        }
    }

    /*
     * As in RangeVarGetRelidExtended(), we guard against concurrent DDL
     * operations by tracking whether any invalidation messages are processed
     * while we're doing the name lookups and acquiring locks.  See comments
     * in that function for a more detailed explanation of this logic.
     */
    loop {
        let aclresult: AclResult;

        inval_count = SharedInvalidMessageCounter;

        /* Look up creation namespace and check for existing relation. */
        nspid = RangeVarGetCreationNamespace(relation);
        Assert!(OidIsValid(nspid));
        if !existing_relation_id.is_null() {
            relid = get_relname_relid((*relation).relname, nspid);
        } else {
            relid = InvalidOid;
        }

        /*
         * In bootstrap processing mode, we don't bother with permissions or
         * locking.  Permissions might not be working yet, and locking is
         * unnecessary.
         */
        if IsBootstrapProcessingMode() {
            break;
        }

        /* Check namespace permissions. */
        aclresult = object_aclcheck(
            NamespaceRelationId as Oid,
            nspid,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(nspid));
        }

        if retry {
            /* If nothing changed, we're done. */
            if relid == oldrelid && nspid == oldnspid {
                break;
            }
            /* If creation namespace has changed, give up old lock. */
            if nspid != oldnspid {
                UnlockDatabaseObject(NamespaceRelationId as Oid, oldnspid, 0, AccessShareLock);
            }
            /* If name points to something different, give up old lock. */
            if relid != oldrelid && OidIsValid(oldrelid) && lockmode != NoLock {
                UnlockRelationOid(oldrelid, lockmode);
            }
        }

        /* Lock namespace. */
        if nspid != oldnspid {
            LockDatabaseObject(NamespaceRelationId as Oid, nspid, 0, AccessShareLock);
        }

        /* Lock relation, if required if and we have permission. */
        if lockmode != NoLock && OidIsValid(relid) {
            if !object_ownercheck(RelationRelationId as Oid, relid, GetUserId()) {
                aclcheck_error(
                    ACLCHECK_NOT_OWNER,
                    get_relkind_objtype(get_rel_relkind(relid)),
                    (*relation).relname,
                );
            }
            if relid != oldrelid {
                LockRelationOid(relid, lockmode);
            }
        }

        /* If no invalidation message were processed, we're done! */
        if inval_count == SharedInvalidMessageCounter {
            break;
        }

        /* Something may have changed, so recheck our work. */
        retry = true;
        oldrelid = relid;
        oldnspid = nspid;
    }

    RangeVarAdjustRelationPersistence(relation, nspid);
    if !existing_relation_id.is_null() {
        *existing_relation_id = relid;
    }
    nspid
}

/*
 * Adjust the relpersistence for an about-to-be-created relation based on the
 * creation namespace, and throw an error for invalid combinations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RangeVarAdjustRelationPersistence(newRelation: *mut RangeVar, nspid: Oid) {
    pg_func!(RangeVarAdjustRelationPersistence);
    match (*newRelation).relpersistence as u8 {
        RELPERSISTENCE_TEMP => {
            if !isTempOrTempToastNamespace(nspid) {
                if isAnyTempNamespace(nspid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                        errmsg!("cannot create relations in temporary schemas of other sessions")
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                        errmsg!("cannot create temporary relation in non-temporary schema")
                    );
                }
            }
        }
        RELPERSISTENCE_PERMANENT => {
            if isTempOrTempToastNamespace(nspid) {
                (*newRelation).relpersistence = RELPERSISTENCE_TEMP as c_char;
            } else if isAnyTempNamespace(nspid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!("cannot create relations in temporary schemas of other sessions")
                );
            }
        }
        _ => {
            if isAnyTempNamespace(nspid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                    errmsg!("only temporary relations may be created in temporary schemas")
                );
            }
        }
    }
}

/*
 * RelnameGetRelid
 *		Try to resolve an unqualified relation name.
 *		Returns OID if relation found in search path, else InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelnameGetRelid(relname: *const c_char) -> Oid {
    let mut relid: Oid;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        relid = get_relname_relid(relname, namespaceId);
        if OidIsValid(relid) {
            return relid;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * RelationIsVisible
 *		Determine whether a relation (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified relation name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationIsVisible(relid: Oid) -> bool {
    RelationIsVisibleExt(relid, null_mut())
}

/*
 * RelationIsVisibleExt
 *		As above, but if the relation isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn RelationIsVisibleExt(relid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(RelationIsVisibleExt);
    let reltup: HeapTuple;
    let relform: Form_pg_class;
    let relnamespace: Oid;
    let mut visible: bool;

    reltup = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(reltup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    relform = GETSTRUCT(reltup) as Form_pg_class;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    relnamespace = (*relform).relnamespace;
    if relnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, relnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another relation of the same name earlier in the path. So
         * we must do a slow check for conflicting relations.
         */
        let relname: *mut c_char = NameStr(&raw const (*relform).relname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == relnamespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if OidIsValid(get_relname_relid(relname, namespaceId)) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(reltup);

    visible
}

/*
 * TypenameGetTypid
 *		Wrapper for binary compatibility.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypenameGetTypid(typname: *const c_char) -> Oid {
    TypenameGetTypidExtended(typname, true)
}

/*
 * TypenameGetTypidExtended
 *		Try to resolve an unqualified datatype name.
 *		Returns OID if type found in search path, else InvalidOid.
 *
 * This is essentially the same as RelnameGetRelid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypenameGetTypidExtended(typname: *const c_char, temp_ok: bool) -> Oid {
    let mut typid: Oid;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        if !temp_ok && namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        /*
         * PERF: GetSysCacheOid2(TYPENAMENSP, Anum_pg_type_oid, typname,
         * namespaceId) through the memo of its answers in lsyscache.rs, which
         * holds what the catalog cache would return.
         */
        typid = pg_rs_typname_nsp_oid(typname, namespaceId);
        if OidIsValid(typid) {
            return typid;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * TypeIsVisible
 *		Determine whether a type (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified type name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypeIsVisible(typid: Oid) -> bool {
    TypeIsVisibleExt(typid, null_mut())
}

/*
 * TypeIsVisibleExt
 *		As above, but if the type isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn TypeIsVisibleExt(typid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(TypeIsVisibleExt);
    let typtup: HeapTuple;
    let typform: Form_pg_type;
    let typnamespace: Oid;
    let mut visible: bool;

    typtup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(typtup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    typform = GETSTRUCT(typtup) as Form_pg_type;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    typnamespace = (*typform).typnamespace;
    if typnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, typnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another type of the same name earlier in the path. So we
         * must do a slow check for conflicting types.
         */
        let typname: *mut c_char = NameStr(&raw const (*typform).typname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == typnamespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if SearchSysCacheExists2(
                TYPENAMENSP,
                PointerGetDatum(typname),
                ObjectIdGetDatum(namespaceId),
            ) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(typtup);

    visible
}

/* &catlist->members[i]->tuple, through the flexible array member */
#[inline(always)]
unsafe fn catlist_member_tuple(catlist: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**(&raw mut (*catlist).members)
        .cast::<*mut CatCTup>()
        .offset(i as isize))
    .tuple
}

/* the flexible array member args[] of a FuncCandidateList */
#[inline(always)]
unsafe fn candidate_args(c: FuncCandidateList) -> *mut Oid {
    (&raw mut (*c).args).cast::<Oid>()
}

/*
 * FuncnameGetCandidates
 *		Given a possibly-qualified routine name, argument count, and arg names,
 *		retrieve a list of the possible matches.
 *
 * If nargs is -1, we return all routines matching the given name,
 * regardless of argument count.  (argnames must be NIL, and expand_variadic
 * and expand_defaults must be false, in this case.)
 *
 * If argnames isn't NIL, we are considering a named- or mixed-notation call,
 * and only routines having all the listed argument names will be returned.
 * (We assume that length(argnames) <= nargs and all the passed-in names are
 * distinct.)  The returned structs will include an argnumbers array showing
 * the actual argument index for each logical argument position.
 *
 * If expand_variadic is true, then variadic functions having the same number
 * or fewer arguments will be retrieved, with the variadic argument and any
 * additional argument positions filled with the variadic element type.
 * nvargs in the returned struct is set to the number of such arguments.
 * If expand_variadic is false, variadic arguments are not treated specially,
 * and the returned nvargs will always be zero.
 *
 * If expand_defaults is true, functions that could match after insertion of
 * default argument values will also be retrieved.  In this case the returned
 * structs could have nargs > passed-in nargs, and ndargs is set to the number
 * of additional args (which can be retrieved from the function's
 * proargdefaults entry).
 *
 * If include_out_arguments is true, then OUT-mode arguments are considered to
 * be included in the argument list.  Their types are included in the returned
 * arrays, and argnumbers are indexes in proallargtypes not proargtypes.
 * We also set nominalnargs to be the length of proallargtypes not proargtypes.
 * Otherwise OUT-mode arguments are ignored.
 *
 * It is not possible for nvargs and ndargs to both be nonzero in the same
 * list entry, since default insertion allows matches to functions with more
 * than nargs arguments while the variadic transformation requires the same
 * number or less.
 *
 * When argnames isn't NIL, the returned args[] type arrays are not ordered
 * according to the functions' declarations, but rather according to the call:
 * first any positional arguments, then the named arguments, then defaulted
 * arguments (if needed and allowed by expand_defaults).  The argnumbers[]
 * array can be used to map this back to the catalog information.
 * argnumbers[k] is set to the proargtypes or proallargtypes index of the
 * k'th call argument.
 *
 * We search a single namespace if the function name is qualified, else
 * all namespaces in the search path.  In the multiple-namespace case,
 * we arrange for entries in earlier namespaces to mask identical entries in
 * later namespaces.
 *
 * When expanding variadics, we arrange for non-variadic functions to mask
 * variadic ones if the expanded argument list is the same.  It is still
 * possible for there to be conflicts between different variadic functions,
 * however.
 *
 * It is guaranteed that the return list will never contain multiple entries
 * with identical argument lists.  When expand_defaults is true, the entries
 * could have more than nargs positions, but we still guarantee that they are
 * distinct in the first nargs positions.  However, if argnames isn't NIL or
 * either expand_variadic or expand_defaults is true, there might be multiple
 * candidate functions that expand to identical argument lists.  Rather than
 * throw error here, we report such situations by returning a single entry
 * with oid = 0 that represents a set of such conflicting candidates.
 * The caller might end up discarding such an entry anyway, but if it selects
 * such an entry it should react as though the call were ambiguous.
 *
 * We return an empty list (NULL) if no suitable matches can be found.
 * If the function name was schema-qualified with a schema that does not
 * exist, then we return an empty list if missing_ok is true and otherwise
 * throw an error.  (missing_ok does not affect the behavior otherwise.)
 *
 * The output argument *fgc_flags is filled with a bitmask indicating how
 * far we were able to match the supplied information.  This is not of much
 * interest if any candidates were found, but if not, it can help callers
 * produce an on-point error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FuncnameGetCandidates(
    names: *mut List,
    nargs: c_int,
    argnames: *mut List,
    expand_variadic: bool,
    expand_defaults: bool,
    include_out_arguments: bool,
    missing_ok: bool,
    fgc_flags: *mut c_int,
) -> FuncCandidateList {
    pg_func!(FuncnameGetCandidates);
    let mut resultList: FuncCandidateList = null_mut();
    let mut any_special: bool = false;
    let mut schemaname: *mut c_char = null_mut();
    let mut funcname: *mut c_char = null_mut();
    let namespaceId: Oid;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* check for caller error */
    Assert!(nargs >= 0 || !(expand_variadic | expand_defaults));

    /* initialize output fgc_flags to empty */
    *fgc_flags = 0;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut funcname);

    if !schemaname.is_null() {
        /* use exact schema given */
        *fgc_flags |= FGC_SCHEMA_GIVEN; /* report that a schema is given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if !OidIsValid(namespaceId) {
            return null_mut();
        }
        *fgc_flags |= FGC_SCHEMA_EXISTS; /* report that the schema exists */
    } else {
        /* flag to indicate we need namespace search */
        namespaceId = InvalidOid;
        recomputeNamespacePath();
    }

    /* Search syscache by name only */
    catlist = SearchSysCacheList1(PROCNAMEARGSNSP, CStringGetDatum(funcname));

    i = 0;
    while i < (*catlist).n_members {
        let proctup: HeapTuple = catlist_member_tuple(catlist, i);
        let procform: Form_pg_proc = GETSTRUCT(proctup) as Form_pg_proc;
        let mut proargtypes: *mut Oid = (&raw mut (*procform).proargtypes.values).cast::<Oid>();
        let mut pronargs: c_int = (*procform).pronargs as c_int;
        let effective_nargs: c_int;
        let mut pathpos: c_int = 0;
        let variadic: bool;
        let use_defaults: bool;
        let va_elem_type: Oid;
        let mut argnumbers: *mut c_int = null_mut();
        let newResult: FuncCandidateList;

        *fgc_flags |= FGC_NAME_EXISTS; /* the name is present in pg_proc */

        if OidIsValid(namespaceId) {
            /* Consider only procs in specified namespace */
            if (*procform).pronamespace != namespaceId {
                i += 1;
                continue;
            }
        } else {
            /*
             * Consider only procs that are in the search path and are not in
             * the temp namespace.
             */
            let mut nsp: *mut ListCell;

            foreach!(nsp, activeSearchPath, {
                if (*procform).pronamespace == lfirst_oid(nsp)
                    && (*procform).pronamespace != myTempNamespace
                {
                    break;
                }
                pathpos += 1;
            });
            if nsp.is_null() {
                i += 1;
                continue; /* proc is not in search path */
            }
        }

        *fgc_flags |= FGC_NAME_VISIBLE; /* routine is in the right schema */

        /*
         * If we are asked to match to OUT arguments, then use the
         * proallargtypes array (which includes those); otherwise use
         * proargtypes (which doesn't).  Of course, if proallargtypes is null,
         * we always use proargtypes.
         */
        if include_out_arguments {
            let proallargtypes: Datum;
            let mut isNull: bool = false;

            proallargtypes = SysCacheGetAttr(
                PROCNAMEARGSNSP,
                proctup,
                Anum_pg_proc_proallargtypes as AttrNumber,
                &raw mut isNull,
            );
            if !isNull {
                let arr: *mut ArrayType = DatumGetArrayTypeP(proallargtypes);

                pronargs = *ARR_DIMS(arr).offset(0);
                if ARR_NDIM(arr) != 1
                    || pronargs < 0
                    || ARR_HASNULL(arr)
                    || ARR_ELEMTYPE(arr) != OIDOID as Oid
                {
                    elog!(
                        ERROR,
                        "proallargtypes is not a 1-D Oid array or it contains nulls"
                    );
                }
                Assert!(pronargs >= (*procform).pronargs as c_int);
                proargtypes = ARR_DATA_PTR(arr) as *mut Oid;
            }
        }

        if argnames != NIL {
            /*
             * Call uses named or mixed notation
             *
             * Check argument count.
             */
            Assert!(nargs >= 0); /* -1 not supported with argnames */

            if pronargs > nargs && expand_defaults {
                /* Ignore if not enough default expressions */
                if nargs + ((*procform).pronargdefaults as c_int) < pronargs {
                    i += 1;
                    continue;
                }
                use_defaults = true;
            } else {
                use_defaults = false;
            }

            /* Ignore if it doesn't match requested argument count */
            if pronargs != nargs && !use_defaults {
                i += 1;
                continue;
            }

            /* We found a routine with a suitable number of arguments */
            *fgc_flags |= FGC_ARGCOUNT_MATCH;

            /* Check for argument name match, generate positional mapping */
            if !MatchNamedCall(
                proctup,
                nargs,
                argnames,
                include_out_arguments,
                pronargs,
                &raw mut argnumbers,
                fgc_flags,
            ) {
                i += 1;
                continue;
            }

            /*
             * Named or mixed notation can match a variadic function only if
             * expand_variadic is off; otherwise there is no way to match the
             * presumed-nameless parameters expanded from the variadic array.
             * However, we postpone the check until here because we want to
             * perform argument name matching anyway (using the variadic array
             * argument's name).  This allows us to give an on-point error
             * message if the user forgets to say VARIADIC in what would have
             * been a valid call with it.
             */
            if OidIsValid((*procform).provariadic) && expand_variadic {
                i += 1;
                continue;
            }
            va_elem_type = InvalidOid;
            variadic = false;

            /* We found a fully-valid call using argument names */
            *fgc_flags |= FGC_ARGNAMES_VALID;

            /* Named argument matching is always "special" */
            any_special = true;
        } else {
            /*
             * Call uses positional notation
             *
             * Check if function is variadic, and get variadic element type if
             * so.  If expand_variadic is false, we should just ignore
             * variadic-ness.
             */
            if pronargs <= nargs && expand_variadic {
                va_elem_type = (*procform).provariadic;
                variadic = OidIsValid(va_elem_type);
                any_special |= variadic;
            } else {
                va_elem_type = InvalidOid;
                variadic = false;
            }

            /*
             * Check if function can match by using parameter defaults.
             */
            if pronargs > nargs && expand_defaults {
                /* Ignore if not enough default expressions */
                if nargs + ((*procform).pronargdefaults as c_int) < pronargs {
                    i += 1;
                    continue;
                }
                use_defaults = true;
                any_special = true;
            } else {
                use_defaults = false;
            }

            /* Ignore if it doesn't match requested argument count */
            if nargs >= 0 && pronargs != nargs && !variadic && !use_defaults {
                i += 1;
                continue;
            }

            /* We found a routine with a suitable number of arguments */
            *fgc_flags |= FGC_ARGCOUNT_MATCH;
        }

        /*
         * We must compute the effective argument list so that we can easily
         * compare it to earlier results.  We waste a palloc cycle if it gets
         * masked by an earlier result, but really that's a pretty infrequent
         * case so it's not worth worrying about.
         */
        effective_nargs = Max(pronargs, nargs);
        newResult = palloc(
            offset_of!(_FuncCandidateList, args)
                + (effective_nargs as usize).wrapping_mul(size_of::<Oid>()),
        ) as FuncCandidateList;
        (*newResult).pathpos = pathpos;
        (*newResult).oid = (*procform).oid;
        (*newResult).nominalnargs = pronargs;
        (*newResult).nargs = effective_nargs;
        (*newResult).argnumbers = argnumbers;
        if !argnumbers.is_null() {
            /* Re-order the argument types into call's logical order */
            let mut j: c_int = 0;
            while j < pronargs {
                *candidate_args(newResult).offset(j as isize) =
                    *proargtypes.offset(*argnumbers.offset(j as isize) as isize);
                j += 1;
            }
        } else {
            /* Simple positional case, just copy proargtypes as-is */
            memcpy(
                candidate_args(newResult).cast::<c_void>(),
                proargtypes.cast::<c_void>(),
                (pronargs as usize).wrapping_mul(size_of::<Oid>()),
            );
        }
        if variadic {
            (*newResult).nvargs = effective_nargs - pronargs + 1;
            /* Expand variadic argument into N copies of element type */
            let mut j: c_int = pronargs - 1;
            while j < effective_nargs {
                *candidate_args(newResult).offset(j as isize) = va_elem_type;
                j += 1;
            }
        } else {
            (*newResult).nvargs = 0;
        }
        (*newResult).ndargs = if use_defaults { pronargs - nargs } else { 0 };

        /*
         * Does it have the same arguments as something we already accepted?
         * If so, decide what to do to avoid returning duplicate argument
         * lists.  We can skip this check for the single-namespace case if no
         * special (named, variadic or defaults) match has been made, since
         * then the unique index on pg_proc guarantees all the matches have
         * different argument lists.
         */
        if !resultList.is_null() && (any_special || !OidIsValid(namespaceId)) {
            /*
             * If we have an ordered list from SearchSysCacheList (the normal
             * case), then any conflicting proc must immediately adjoin this
             * one in the list, so we only need to look at the newest result
             * item.  If we have an unordered list, we have to scan the whole
             * result list.  Also, if either the current candidate or any
             * previous candidate is a special match, we can't assume that
             * conflicts are adjacent.
             *
             * We ignore defaulted arguments in deciding what is a match.
             */
            let mut prevResult: FuncCandidateList;

            if (*catlist).ordered && !any_special {
                /* ndargs must be 0 if !any_special */
                if effective_nargs == (*resultList).nargs
                    && memcmp(
                        candidate_args(newResult).cast::<c_void>(),
                        candidate_args(resultList).cast::<c_void>(),
                        (effective_nargs as usize).wrapping_mul(size_of::<Oid>()),
                    ) == 0
                {
                    prevResult = resultList;
                } else {
                    prevResult = null_mut();
                }
            } else {
                let cmp_nargs: c_int = (*newResult).nargs - (*newResult).ndargs;

                prevResult = resultList;
                while !prevResult.is_null() {
                    if cmp_nargs == (*prevResult).nargs - (*prevResult).ndargs
                        && memcmp(
                            candidate_args(newResult).cast::<c_void>(),
                            candidate_args(prevResult).cast::<c_void>(),
                            (cmp_nargs as usize).wrapping_mul(size_of::<Oid>()),
                        ) == 0
                    {
                        break;
                    }
                    prevResult = (*prevResult).next;
                }
            }

            if !prevResult.is_null() {
                /*
                 * We have a match with a previous result.  Decide which one
                 * to keep, or mark it ambiguous if we can't decide.  The
                 * logic here is preference > 0 means prefer the old result,
                 * preference < 0 means prefer the new, preference = 0 means
                 * ambiguous.
                 */
                let preference: c_int;

                if pathpos != (*prevResult).pathpos {
                    /*
                     * Prefer the one that's earlier in the search path.
                     */
                    preference = pathpos - (*prevResult).pathpos;
                } else if variadic && (*prevResult).nvargs == 0 {
                    /*
                     * With variadic functions we could have, for example,
                     * both foo(numeric) and foo(variadic numeric[]) in the
                     * same namespace; if so we prefer the non-variadic match
                     * on efficiency grounds.
                     */
                    preference = 1;
                } else if !variadic && (*prevResult).nvargs > 0 {
                    preference = -1;
                } else {
                    /*----------
                     * We can't decide.  This can happen with, for example,
                     * both foo(numeric, variadic numeric[]) and
                     * foo(variadic numeric[]) in the same namespace, or
                     * both foo(int) and foo (int, int default something)
                     * in the same namespace, or both foo(a int, b text)
                     * and foo(b text, a int) in the same namespace.
                     *----------
                     */
                    preference = 0;
                }

                if preference > 0 {
                    /* keep previous result */
                    pfree(newResult as *mut c_void);
                    i += 1;
                    continue;
                } else if preference < 0 {
                    /* remove previous result from the list */
                    if prevResult == resultList {
                        resultList = (*prevResult).next;
                    } else {
                        let mut prevPrevResult: FuncCandidateList;

                        prevPrevResult = resultList;
                        while !prevPrevResult.is_null() {
                            if prevResult == (*prevPrevResult).next {
                                (*prevPrevResult).next = (*prevResult).next;
                                break;
                            }
                            prevPrevResult = (*prevPrevResult).next;
                        }
                        Assert!(!prevPrevResult.is_null()); /* assert we found it */
                    }
                    pfree(prevResult as *mut c_void);
                    /* fall through to add newResult to list */
                } else {
                    /* mark old result as ambiguous, discard new */
                    (*prevResult).oid = InvalidOid;
                    pfree(newResult as *mut c_void);
                    i += 1;
                    continue;
                }
            }
        }

        /*
         * Okay to add it to result list
         */
        (*newResult).next = resultList;
        resultList = newResult;
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    resultList
}

/*
 * MatchNamedCall
 *		Given a pg_proc heap tuple and a call's list of argument names,
 *		check whether the function could match the call.
 *
 * The call could match if all supplied argument names are accepted by
 * the function, in positions after the last positional argument, and there
 * are defaults for all unsupplied arguments.
 *
 * If include_out_arguments is true, we are treating OUT arguments as
 * included in the argument list.  pronargs is the number of arguments
 * we're considering (the length of either proargtypes or proallargtypes).
 *
 * The number of positional arguments is nargs - list_length(argnames).
 * Note caller has already done basic checks on argument count.
 *
 * On match, return true and fill *argnumbers with a palloc'd array showing
 * the mapping from call argument positions to actual function argument
 * numbers.  Defaulted arguments are included in this map, at positions
 * after the last supplied argument.
 *
 * We also add flag bits to *fgc_flags reporting on how far the match got.
 */
unsafe fn MatchNamedCall(
    proctup: HeapTuple,
    nargs: c_int,
    argnames: *mut List,
    include_out_arguments: bool,
    pronargs: c_int,
    argnumbers: *mut *mut c_int,
    fgc_flags: *mut c_int,
) -> bool {
    pg_func!(MatchNamedCall);
    let procform: Form_pg_proc = GETSTRUCT(proctup) as Form_pg_proc;
    let numposargs: c_int = nargs - list_length(argnames);
    let pronallargs: c_int;
    let mut p_argtypes: *mut Oid = null_mut();
    let mut p_argnames: *mut *mut c_char = null_mut();
    let mut p_argmodes: *mut c_char = null_mut();
    let arggiven: *mut bool;
    let mut arg_filled_twice: bool = false;
    let mut isnull: bool = false;
    let mut ap: c_int; /* call args position */
    let mut pp: c_int; /* proargs position */
    let mut lc: *mut ListCell;

    Assert!(argnames != NIL);
    Assert!(numposargs >= 0);
    Assert!(nargs <= pronargs);

    /* Ignore this function if its proargnames is null */
    let _ = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_proargnames as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        return false;
    }

    /* OK, let's extract the argument names and types */
    pronallargs = get_func_arg_info(
        proctup,
        &raw mut p_argtypes,
        &raw mut p_argnames,
        &raw mut p_argmodes,
    );
    Assert!(!p_argnames.is_null());

    Assert!(if include_out_arguments {
        pronargs == pronallargs
    } else {
        pronargs <= pronallargs
    });

    /* initialize state for matching */
    *argnumbers = palloc_array::<c_int>(pronargs as Size);
    arggiven = palloc0_array::<bool>(pronallargs as Size);

    /* there are numposargs positional args before the named args */
    ap = 0;
    while ap < numposargs {
        *(*argnumbers).offset(ap as isize) = ap;
        *arggiven.offset(ap as isize) = true;
        ap += 1;
    }

    /* now examine the named args */
    foreach!(lc, argnames, {
        let argname: *mut c_char = *lfirst(lc) as *mut c_char;
        let mut found: bool;
        let mut i: c_int;

        pp = 0;
        found = false;
        i = 0;
        while i < pronallargs {
            /* consider only input params, except with include_out_arguments */
            if !include_out_arguments
                && !p_argmodes.is_null()
                && (*p_argmodes.offset(i as isize) as c_int != FUNC_PARAM_IN as c_int
                    && *p_argmodes.offset(i as isize) as c_int != FUNC_PARAM_INOUT as c_int
                    && *p_argmodes.offset(i as isize) as c_int != FUNC_PARAM_VARIADIC as c_int)
            {
                i += 1;
                continue;
            }
            if !(*p_argnames.offset(i as isize)).is_null()
                && strcmp(*p_argnames.offset(i as isize), argname) == 0
            {
                /* note if argname matches a positional argument */
                if *arggiven.offset(pp as isize) {
                    arg_filled_twice = true;
                }
                *arggiven.offset(pp as isize) = true;
                *(*argnumbers).offset(ap as isize) = pp;
                found = true;
                break;
            }
            /* increase pp only for considered parameters */
            pp += 1;
            i += 1;
        }
        /* if name isn't in proargnames, fail */
        if !found {
            return false;
        }
        ap += 1;
    });

    Assert!(ap == nargs); /* processed all actual parameters */

    /* If we get here, the function did match all the supplied argnames */
    *fgc_flags |= FGC_ARGNAMES_MATCH;

    /* ... however, some of them might have been placed wrong */
    if arg_filled_twice {
        return false; /* some argname matched a positional argument */
    }

    /* If we get here, the call doesn't have invalid mixed notation */
    *fgc_flags |= FGC_ARGNAMES_NONDUP;

    /* Check for default arguments */
    if nargs < pronargs {
        let first_arg_with_default: c_int = pronargs - (*procform).pronargdefaults as c_int;

        pp = numposargs;
        while pp < pronargs {
            if *arggiven.offset(pp as isize) {
                pp += 1;
                continue;
            }
            /* fail if arg not given and no default available */
            if pp < first_arg_with_default {
                return false;
            }
            *(*argnumbers).offset(ap as isize) = pp;
            ap += 1;
            pp += 1;
        }
    }

    Assert!(ap == pronargs); /* processed all function parameters */

    /* If we get here, the call supplies all the required arguments */
    *fgc_flags |= FGC_ARGNAMES_ALL;

    true
}

/*
 * FunctionIsVisible
 *		Determine whether a function (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified function name with exact argument matches".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionIsVisible(funcid: Oid) -> bool {
    FunctionIsVisibleExt(funcid, null_mut())
}

/*
 * FunctionIsVisibleExt
 *		As above, but if the function isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn FunctionIsVisibleExt(funcid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(FunctionIsVisibleExt);
    let proctup: HeapTuple;
    let procform: Form_pg_proc;
    let pronamespace: Oid;
    let mut visible: bool;

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    procform = GETSTRUCT(proctup) as Form_pg_proc;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    pronamespace = (*procform).pronamespace;
    if pronamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, pronamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another proc of the same name and arguments earlier in
         * the path.  So we must do a slow check to see if this is the same
         * proc that would be found by FuncnameGetCandidates.
         */
        let proname: *mut c_char = NameStr(&raw const (*procform).proname);
        let nargs: c_int = (*procform).pronargs as c_int;
        let mut clist: FuncCandidateList;
        let mut fgc_flags: c_int = 0;

        visible = false;

        clist = FuncnameGetCandidates(
            list_make1(makeString(proname)),
            nargs,
            NIL,
            false,
            false,
            false,
            false,
            &raw mut fgc_flags,
        );

        while !clist.is_null() {
            if memcmp(
                candidate_args(clist).cast::<c_void>(),
                (&raw const (*procform).proargtypes.values).cast::<c_void>(),
                (nargs as usize).wrapping_mul(size_of::<Oid>()),
            ) == 0
            {
                /* Found the expected entry; is it the right proc? */
                visible = (*clist).oid == funcid;
                break;
            }
            clist = (*clist).next;
        }
    }

    ReleaseSysCache(proctup);

    visible
}

/*
 * OpernameGetOprid
 *		Given a possibly-qualified operator name and exact input datatypes,
 *		look up the operator.  Returns InvalidOid if not found.
 *
 * Pass oprleft = InvalidOid for a prefix op.
 *
 * If the operator name is not schema-qualified, it is sought in the current
 * namespace search path.  If the name is schema-qualified and the given
 * schema does not exist, InvalidOid is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpernameGetOprid(names: *mut List, oprleft: Oid, oprright: Oid) -> Oid {
    let mut schemaname: *mut c_char = null_mut();
    let mut opername: *mut c_char = null_mut();
    let catlist: *mut CatCList;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut opername);

    if !schemaname.is_null() {
        /* search only in exact schema given */
        let namespaceId: Oid;

        namespaceId = LookupExplicitNamespace(schemaname, true);
        if OidIsValid(namespaceId) {
            let opertup: HeapTuple;

            opertup = SearchSysCache4(
                OPERNAMENSP,
                CStringGetDatum(opername),
                ObjectIdGetDatum(oprleft),
                ObjectIdGetDatum(oprright),
                ObjectIdGetDatum(namespaceId),
            );
            if HeapTupleIsValid(opertup) {
                let operclass: Form_pg_operator = GETSTRUCT(opertup) as Form_pg_operator;
                let result: Oid = (*operclass).oid;

                ReleaseSysCache(opertup);
                return result;
            }
        }

        return InvalidOid;
    }

    /* Search syscache by name and argument types */
    catlist = SearchSysCacheList3(
        OPERNAMENSP,
        CStringGetDatum(opername),
        ObjectIdGetDatum(oprleft),
        ObjectIdGetDatum(oprright),
    );

    if (*catlist).n_members == 0 {
        /* no hope, fall out early */
        ReleaseSysCacheList(catlist);
        return InvalidOid;
    }

    /*
     * We have to find the list member that is first in the search path, if
     * there's more than one.  This doubly-nested loop looks ugly, but in
     * practice there should usually be few catlist members.
     */
    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);
        let mut i: c_int;

        if namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        i = 0;
        while i < (*catlist).n_members {
            let opertup: HeapTuple = catlist_member_tuple(catlist, i);
            let operform: Form_pg_operator = GETSTRUCT(opertup) as Form_pg_operator;

            if (*operform).oprnamespace == namespaceId {
                let result: Oid = (*operform).oid;

                ReleaseSysCacheList(catlist);
                return result;
            }
            i += 1;
        }
    });

    ReleaseSysCacheList(catlist);
    InvalidOid
}

/*
 * OpernameGetCandidates
 *		Given a possibly-qualified operator name and operator kind,
 *		retrieve a list of the possible matches.
 *
 * If oprkind is '\0', we return all operators matching the given name,
 * regardless of arguments.
 *
 * We search a single namespace if the operator name is qualified, else
 * all namespaces in the search path.  The return list will never contain
 * multiple entries with identical argument lists --- in the multiple-
 * namespace case, we arrange for entries in earlier namespaces to mask
 * identical entries in later namespaces.
 *
 * The returned items always have two args[] entries --- the first will be
 * InvalidOid for a prefix oprkind.  nargs is always 2, too.
 *
 * We return an empty list (NULL) if no suitable matches can be found.  If the
 * operator name was schema-qualified with a schema that does not exist, then
 * we return an empty list if missing_schema_ok is true and otherwise throw an
 * error.  (missing_schema_ok does not affect the behavior otherwise.)
 *
 * The output argument *fgc_flags is filled with a bitmask indicating how
 * far we were able to match the supplied information.  This is not of much
 * interest if any candidates were found, but if not, it can help callers
 * produce an on-point error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpernameGetCandidates(
    names: *mut List,
    oprkind: c_char,
    missing_schema_ok: bool,
    fgc_flags: *mut c_int,
) -> FuncCandidateList {
    let mut resultList: FuncCandidateList = null_mut();
    let mut resultSpace: *mut c_char = null_mut();
    let mut nextResult: c_int = 0;
    let mut schemaname: *mut c_char = null_mut();
    let mut opername: *mut c_char = null_mut();
    let namespaceId: Oid;
    let catlist: *mut CatCList;
    let mut i: c_int;

    /* initialize output fgc_flags to empty */
    *fgc_flags = 0;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut opername);

    if !schemaname.is_null() {
        /* use exact schema given */
        *fgc_flags |= FGC_SCHEMA_GIVEN; /* report that a schema is given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_schema_ok);
        if !OidIsValid(namespaceId) {
            return null_mut();
        }
        *fgc_flags |= FGC_SCHEMA_EXISTS; /* report that the schema exists */
    } else {
        /* flag to indicate we need namespace search */
        namespaceId = InvalidOid;
        recomputeNamespacePath();
    }

    /* Search syscache by name only */
    catlist = SearchSysCacheList1(OPERNAMENSP, CStringGetDatum(opername));

    /*
     * In typical scenarios, most if not all of the operators found by the
     * catcache search will end up getting returned; and there can be quite a
     * few, for common operator names such as '=' or '+'.  To reduce the time
     * spent in palloc, we allocate the result space as an array large enough
     * to hold all the operators.  The original coding of this routine did a
     * separate palloc for each operator, but profiling revealed that the
     * pallocs used an unreasonably large fraction of parsing time.
     */
    /*
     * #define SPACE_PER_OP MAXALIGN(offsetof(struct _FuncCandidateList, args) + \
     *                               2 * sizeof(Oid))
     */
    const SPACE_PER_OP: usize =
        MAXALIGN(offset_of!(_FuncCandidateList, args) + 2 * size_of::<Oid>());

    if (*catlist).n_members > 0 {
        resultSpace =
            palloc(((*catlist).n_members as usize).wrapping_mul(SPACE_PER_OP)) as *mut c_char;
    }

    i = 0;
    while i < (*catlist).n_members {
        let opertup: HeapTuple = catlist_member_tuple(catlist, i);
        let operform: Form_pg_operator = GETSTRUCT(opertup) as Form_pg_operator;
        let mut pathpos: c_int = 0;
        let newResult: FuncCandidateList;

        /* Ignore operators of wrong kind, if specific kind requested */
        if oprkind != 0 && (*operform).oprkind != oprkind {
            i += 1;
            continue;
        }

        *fgc_flags |= FGC_NAME_EXISTS; /* the name is present in pg_operator */

        if OidIsValid(namespaceId) {
            /* Consider only opers in specified namespace */
            if (*operform).oprnamespace != namespaceId {
                i += 1;
                continue;
            }
            /* No need to check args, they must all be different */
        } else {
            /*
             * Consider only opers that are in the search path and are not in
             * the temp namespace.
             */
            let mut nsp: *mut ListCell;

            foreach!(nsp, activeSearchPath, {
                if (*operform).oprnamespace == lfirst_oid(nsp)
                    && (*operform).oprnamespace != myTempNamespace
                {
                    break;
                }
                pathpos += 1;
            });
            if nsp.is_null() {
                i += 1;
                continue; /* oper is not in search path */
            }

            /*
             * Okay, it's in the search path, but does it have the same
             * arguments as something we already accepted?	If so, keep only
             * the one that appears earlier in the search path.
             *
             * If we have an ordered list from SearchSysCacheList (the normal
             * case), then any conflicting oper must immediately adjoin this
             * one in the list, so we only need to look at the newest result
             * item.  If we have an unordered list, we have to scan the whole
             * result list.
             */
            if !resultList.is_null() {
                let mut prevResult: FuncCandidateList;

                if (*catlist).ordered {
                    if (*operform).oprleft == *candidate_args(resultList).offset(0)
                        && (*operform).oprright == *candidate_args(resultList).offset(1)
                    {
                        prevResult = resultList;
                    } else {
                        prevResult = null_mut();
                    }
                } else {
                    prevResult = resultList;
                    while !prevResult.is_null() {
                        if (*operform).oprleft == *candidate_args(prevResult).offset(0)
                            && (*operform).oprright == *candidate_args(prevResult).offset(1)
                        {
                            break;
                        }
                        prevResult = (*prevResult).next;
                    }
                }
                if !prevResult.is_null() {
                    /* We have a match with a previous result */
                    Assert!(pathpos != (*prevResult).pathpos);
                    if pathpos > (*prevResult).pathpos {
                        i += 1;
                        continue; /* keep previous result */
                    }
                    /* replace previous result */
                    (*prevResult).pathpos = pathpos;
                    (*prevResult).oid = (*operform).oid;
                    i += 1;
                    continue; /* args are same, of course */
                }
            }
        }

        *fgc_flags |= FGC_NAME_VISIBLE; /* operator is in the right schema */

        /*
         * Okay to add it to result list
         */
        newResult = resultSpace.offset(nextResult as isize) as FuncCandidateList;
        nextResult = (nextResult as usize).wrapping_add(SPACE_PER_OP) as c_int;

        (*newResult).pathpos = pathpos;
        (*newResult).oid = (*operform).oid;
        (*newResult).nominalnargs = 2;
        (*newResult).nargs = 2;
        (*newResult).nvargs = 0;
        (*newResult).ndargs = 0;
        (*newResult).argnumbers = null_mut();
        *candidate_args(newResult).offset(0) = (*operform).oprleft;
        *candidate_args(newResult).offset(1) = (*operform).oprright;
        (*newResult).next = resultList;
        resultList = newResult;
        i += 1;
    }

    ReleaseSysCacheList(catlist);

    resultList
}

/*
 * OperatorIsVisible
 *		Determine whether an operator (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified operator name with exact argument matches".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OperatorIsVisible(oprid: Oid) -> bool {
    OperatorIsVisibleExt(oprid, null_mut())
}

/*
 * OperatorIsVisibleExt
 *		As above, but if the operator isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn OperatorIsVisibleExt(oprid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(OperatorIsVisibleExt);
    let oprtup: HeapTuple;
    let oprform: Form_pg_operator;
    let oprnamespace: Oid;
    let visible: bool;

    oprtup = SearchSysCache1(OPEROID, ObjectIdGetDatum(oprid));
    if !HeapTupleIsValid(oprtup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for operator %u", oprid);
    }
    oprform = GETSTRUCT(oprtup) as Form_pg_operator;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    oprnamespace = (*oprform).oprnamespace;
    if oprnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, oprnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another operator of the same name and arguments earlier
         * in the path.  So we must do a slow check to see if this is the same
         * operator that would be found by OpernameGetOprid.
         */
        let oprname: *mut c_char = NameStr(&raw const (*oprform).oprname);

        visible = OpernameGetOprid(
            list_make1(makeString(oprname)),
            (*oprform).oprleft,
            (*oprform).oprright,
        ) == oprid;
    }

    ReleaseSysCache(oprtup);

    visible
}

/*
 * OpclassnameGetOpcid
 *		Try to resolve an unqualified index opclass name.
 *		Returns OID if opclass found in search path, else InvalidOid.
 *
 * This is essentially the same as TypenameGetTypid, but we have to have
 * an extra argument for the index AM OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpclassnameGetOpcid(amid: Oid, opcname: *const c_char) -> Oid {
    let mut opcid: Oid;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        if namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        opcid = GetSysCacheOid3(
            CLAAMNAMENSP,
            Anum_pg_opclass_oid as AttrNumber,
            ObjectIdGetDatum(amid),
            PointerGetDatum(opcname),
            ObjectIdGetDatum(namespaceId),
        );
        if OidIsValid(opcid) {
            return opcid;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * OpclassIsVisible
 *		Determine whether an opclass (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified opclass name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpclassIsVisible(opcid: Oid) -> bool {
    OpclassIsVisibleExt(opcid, null_mut())
}

/*
 * OpclassIsVisibleExt
 *		As above, but if the opclass isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn OpclassIsVisibleExt(opcid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(OpclassIsVisibleExt);
    let opctup: HeapTuple;
    let opcform: Form_pg_opclass;
    let opcnamespace: Oid;
    let visible: bool;

    opctup = SearchSysCache1(CLAOID, ObjectIdGetDatum(opcid));
    if !HeapTupleIsValid(opctup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for opclass %u", opcid);
    }
    opcform = GETSTRUCT(opctup) as Form_pg_opclass;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    opcnamespace = (*opcform).opcnamespace;
    if opcnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, opcnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another opclass of the same name earlier in the path. So
         * we must do a slow check to see if this opclass would be found by
         * OpclassnameGetOpcid.
         */
        let opcname: *mut c_char = NameStr(&raw const (*opcform).opcname);

        visible = OpclassnameGetOpcid((*opcform).opcmethod, opcname) == opcid;
    }

    ReleaseSysCache(opctup);

    visible
}

/*
 * OpfamilynameGetOpfid
 *		Try to resolve an unqualified index opfamily name.
 *		Returns OID if opfamily found in search path, else InvalidOid.
 *
 * This is essentially the same as TypenameGetTypid, but we have to have
 * an extra argument for the index AM OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpfamilynameGetOpfid(amid: Oid, opfname: *const c_char) -> Oid {
    let mut opfid: Oid;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        if namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        opfid = GetSysCacheOid3(
            OPFAMILYAMNAMENSP,
            Anum_pg_opfamily_oid as AttrNumber,
            ObjectIdGetDatum(amid),
            PointerGetDatum(opfname),
            ObjectIdGetDatum(namespaceId),
        );
        if OidIsValid(opfid) {
            return opfid;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * OpfamilyIsVisible
 *		Determine whether an opfamily (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified opfamily name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpfamilyIsVisible(opfid: Oid) -> bool {
    OpfamilyIsVisibleExt(opfid, null_mut())
}

/*
 * OpfamilyIsVisibleExt
 *		As above, but if the opfamily isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn OpfamilyIsVisibleExt(opfid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(OpfamilyIsVisibleExt);
    let opftup: HeapTuple;
    let opfform: Form_pg_opfamily;
    let opfnamespace: Oid;
    let visible: bool;

    opftup = SearchSysCache1(OPFAMILYOID, ObjectIdGetDatum(opfid));
    if !HeapTupleIsValid(opftup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for opfamily %u", opfid);
    }
    opfform = GETSTRUCT(opftup) as Form_pg_opfamily;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    opfnamespace = (*opfform).opfnamespace;
    if opfnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, opfnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another opfamily of the same name earlier in the path. So
         * we must do a slow check to see if this opfamily would be found by
         * OpfamilynameGetOpfid.
         */
        let opfname: *mut c_char = NameStr(&raw const (*opfform).opfname);

        visible = OpfamilynameGetOpfid((*opfform).opfmethod, opfname) == opfid;
    }

    ReleaseSysCache(opftup);

    visible
}

/*
 * lookup_collation
 *		If there's a collation of the given name/namespace, and it works
 *		with the given encoding, return its OID.  Else return InvalidOid.
 */
unsafe fn lookup_collation(collname: *const c_char, collnamespace: Oid, encoding: int32) -> Oid {
    let mut collid: Oid;
    let colltup: HeapTuple;
    let collform: Form_pg_collation;

    /* Check for encoding-specific entry (exact match) */
    collid = GetSysCacheOid3(
        COLLNAMEENCNSP,
        Anum_pg_collation_oid as AttrNumber,
        PointerGetDatum(collname),
        Int32GetDatum(encoding),
        ObjectIdGetDatum(collnamespace),
    );
    if OidIsValid(collid) {
        return collid;
    }

    /*
     * Check for any-encoding entry.  This takes a bit more work: while libc
     * collations with collencoding = -1 do work with all encodings, ICU
     * collations only work with certain encodings, so we have to check that
     * aspect before deciding it's a match.
     */
    colltup = SearchSysCache3(
        COLLNAMEENCNSP,
        PointerGetDatum(collname),
        Int32GetDatum(-1),
        ObjectIdGetDatum(collnamespace),
    );
    if !HeapTupleIsValid(colltup) {
        return InvalidOid;
    }
    collform = GETSTRUCT(colltup) as Form_pg_collation;
    if (*collform).collprovider == COLLPROVIDER_ICU as c_char {
        if is_encoding_supported_by_icu(encoding) {
            collid = (*collform).oid;
        } else {
            collid = InvalidOid;
        }
    } else {
        collid = (*collform).oid;
    }
    ReleaseSysCache(colltup);
    collid
}

/*
 * CollationGetCollid
 *		Try to resolve an unqualified collation name.
 *		Returns OID if collation found in search path, else InvalidOid.
 *
 * Note that this will only find collations that work with the current
 * database's encoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CollationGetCollid(collname: *const c_char) -> Oid {
    let dbencoding: int32 = GetDatabaseEncoding();
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);
        let collid: Oid;

        if namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        collid = lookup_collation(collname, namespaceId, dbencoding);
        if OidIsValid(collid) {
            return collid;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * CollationIsVisible
 *		Determine whether a collation (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified collation name".
 *
 * Note that only collations that work with the current database's encoding
 * will be considered visible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CollationIsVisible(collid: Oid) -> bool {
    CollationIsVisibleExt(collid, null_mut())
}

/*
 * CollationIsVisibleExt
 *		As above, but if the collation isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn CollationIsVisibleExt(collid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(CollationIsVisibleExt);
    let colltup: HeapTuple;
    let collform: Form_pg_collation;
    let collnamespace: Oid;
    let visible: bool;

    colltup = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
    if !HeapTupleIsValid(colltup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for collation %u", collid);
    }
    collform = GETSTRUCT(colltup) as Form_pg_collation;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    collnamespace = (*collform).collnamespace;
    if collnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, collnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another collation of the same name earlier in the path,
         * or it might not work with the current DB encoding.  So we must do a
         * slow check to see if this collation would be found by
         * CollationGetCollid.
         */
        let collname: *mut c_char = NameStr(&raw const (*collform).collname);

        visible = CollationGetCollid(collname) == collid;
    }

    ReleaseSysCache(colltup);

    visible
}

/*
 * ConversionGetConid
 *		Try to resolve an unqualified conversion name.
 *		Returns OID if conversion found in search path, else InvalidOid.
 *
 * This is essentially the same as RelnameGetRelid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConversionGetConid(conname: *const c_char) -> Oid {
    let mut conid: Oid;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        if namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        conid = GetSysCacheOid2(
            CONNAMENSP,
            Anum_pg_conversion_oid as AttrNumber,
            PointerGetDatum(conname),
            ObjectIdGetDatum(namespaceId),
        );
        if OidIsValid(conid) {
            return conid;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * ConversionIsVisible
 *		Determine whether a conversion (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified conversion name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConversionIsVisible(conid: Oid) -> bool {
    ConversionIsVisibleExt(conid, null_mut())
}

/*
 * ConversionIsVisibleExt
 *		As above, but if the conversion isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn ConversionIsVisibleExt(conid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(ConversionIsVisibleExt);
    let contup: HeapTuple;
    let conform: Form_pg_conversion;
    let connamespace: Oid;
    let visible: bool;

    contup = SearchSysCache1(CONVOID, ObjectIdGetDatum(conid));
    if !HeapTupleIsValid(contup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for conversion %u", conid);
    }
    conform = GETSTRUCT(contup) as Form_pg_conversion;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    connamespace = (*conform).connamespace;
    if connamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, connamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another conversion of the same name earlier in the path.
         * So we must do a slow check to see if this conversion would be found
         * by ConversionGetConid.
         */
        let conname: *mut c_char = NameStr(&raw const (*conform).conname);

        visible = ConversionGetConid(conname) == conid;
    }

    ReleaseSysCache(contup);

    visible
}

/*
 * get_statistics_object_oid - find a statistics object by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_statistics_object_oid(names: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_statistics_object_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut stats_name: *mut c_char = null_mut();
    let mut namespaceId: Oid;
    let mut stats_oid: Oid = InvalidOid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut stats_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            stats_oid = InvalidOid;
        } else {
            stats_oid = GetSysCacheOid2(
                STATEXTNAMENSP,
                Anum_pg_statistic_ext_oid as AttrNumber,
                PointerGetDatum(stats_name),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }
            stats_oid = GetSysCacheOid2(
                STATEXTNAMENSP,
                Anum_pg_statistic_ext_oid as AttrNumber,
                PointerGetDatum(stats_name),
                ObjectIdGetDatum(namespaceId),
            );
            if OidIsValid(stats_oid) {
                break;
            }
        });
    }

    if !OidIsValid(stats_oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "statistics object \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    stats_oid
}

/*
 * StatisticsObjIsVisible
 *		Determine whether a statistics object (identified by OID) is visible in
 *		the current search path.  Visible means "would be found by searching
 *		for the unqualified statistics object name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StatisticsObjIsVisible(stxid: Oid) -> bool {
    StatisticsObjIsVisibleExt(stxid, null_mut())
}

/*
 * StatisticsObjIsVisibleExt
 *		As above, but if the statistics object isn't found and is_missing is
 *		not NULL, then set *is_missing = true and return false instead of
 *		throwing an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn StatisticsObjIsVisibleExt(stxid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(StatisticsObjIsVisibleExt);
    let stxtup: HeapTuple;
    let stxform: Form_pg_statistic_ext;
    let stxnamespace: Oid;
    let mut visible: bool;

    stxtup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(stxid));
    if !HeapTupleIsValid(stxtup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(ERROR, "cache lookup failed for statistics object %u", stxid);
    }
    stxform = GETSTRUCT(stxtup) as Form_pg_statistic_ext;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    stxnamespace = (*stxform).stxnamespace;
    if stxnamespace != PG_CATALOG_NAMESPACE as Oid
        && !list_member_oid(activeSearchPath, stxnamespace)
    {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another statistics object of the same name earlier in the
         * path. So we must do a slow check for conflicting objects.
         */
        let stxname: *mut c_char = NameStr(&raw const (*stxform).stxname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            if namespaceId == stxnamespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if SearchSysCacheExists2(
                STATEXTNAMENSP,
                PointerGetDatum(stxname),
                ObjectIdGetDatum(namespaceId),
            ) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(stxtup);

    visible
}

/*
 * get_ts_parser_oid - find a TS parser by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ts_parser_oid(names: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_ts_parser_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut parser_name: *mut c_char = null_mut();
    let mut namespaceId: Oid;
    let mut prsoid: Oid = InvalidOid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut parser_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            prsoid = InvalidOid;
        } else {
            prsoid = GetSysCacheOid2(
                TSPARSERNAMENSP,
                Anum_pg_ts_parser_oid as AttrNumber,
                PointerGetDatum(parser_name),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            prsoid = GetSysCacheOid2(
                TSPARSERNAMENSP,
                Anum_pg_ts_parser_oid as AttrNumber,
                PointerGetDatum(parser_name),
                ObjectIdGetDatum(namespaceId),
            );
            if OidIsValid(prsoid) {
                break;
            }
        });
    }

    if !OidIsValid(prsoid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search parser \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    prsoid
}

/*
 * TSParserIsVisible
 *		Determine whether a parser (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified parser name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TSParserIsVisible(prsId: Oid) -> bool {
    TSParserIsVisibleExt(prsId, null_mut())
}

/*
 * TSParserIsVisibleExt
 *		As above, but if the parser isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn TSParserIsVisibleExt(prsId: Oid, is_missing: *mut bool) -> bool {
    pg_func!(TSParserIsVisibleExt);
    let tup: HeapTuple;
    let form: Form_pg_ts_parser;
    let namespace: Oid;
    let mut visible: bool;

    tup = SearchSysCache1(TSPARSEROID, ObjectIdGetDatum(prsId));
    if !HeapTupleIsValid(tup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(
            ERROR,
            "cache lookup failed for text search parser %u",
            prsId
        );
    }
    form = GETSTRUCT(tup) as Form_pg_ts_parser;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    namespace = (*form).prsnamespace;
    if namespace != PG_CATALOG_NAMESPACE as Oid && !list_member_oid(activeSearchPath, namespace) {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another parser of the same name earlier in the path. So
         * we must do a slow check for conflicting parsers.
         */
        let name: *mut c_char = NameStr(&raw const (*form).prsname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            if namespaceId == namespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if SearchSysCacheExists2(
                TSPARSERNAMENSP,
                PointerGetDatum(name),
                ObjectIdGetDatum(namespaceId),
            ) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(tup);

    visible
}

/*
 * get_ts_dict_oid - find a TS dictionary by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ts_dict_oid(names: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_ts_dict_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut dict_name: *mut c_char = null_mut();
    let mut namespaceId: Oid;
    let mut dictoid: Oid = InvalidOid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut dict_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            dictoid = InvalidOid;
        } else {
            dictoid = GetSysCacheOid2(
                TSDICTNAMENSP,
                Anum_pg_ts_dict_oid as AttrNumber,
                PointerGetDatum(dict_name),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            dictoid = GetSysCacheOid2(
                TSDICTNAMENSP,
                Anum_pg_ts_dict_oid as AttrNumber,
                PointerGetDatum(dict_name),
                ObjectIdGetDatum(namespaceId),
            );
            if OidIsValid(dictoid) {
                break;
            }
        });
    }

    if !OidIsValid(dictoid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search dictionary \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    dictoid
}

/*
 * TSDictionaryIsVisible
 *		Determine whether a dictionary (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified dictionary name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TSDictionaryIsVisible(dictId: Oid) -> bool {
    TSDictionaryIsVisibleExt(dictId, null_mut())
}

/*
 * TSDictionaryIsVisibleExt
 *		As above, but if the dictionary isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn TSDictionaryIsVisibleExt(dictId: Oid, is_missing: *mut bool) -> bool {
    pg_func!(TSDictionaryIsVisibleExt);
    let tup: HeapTuple;
    let form: Form_pg_ts_dict;
    let namespace: Oid;
    let mut visible: bool;

    tup = SearchSysCache1(TSDICTOID, ObjectIdGetDatum(dictId));
    if !HeapTupleIsValid(tup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(
            ERROR,
            "cache lookup failed for text search dictionary %u",
            dictId
        );
    }
    form = GETSTRUCT(tup) as Form_pg_ts_dict;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    namespace = (*form).dictnamespace;
    if namespace != PG_CATALOG_NAMESPACE as Oid && !list_member_oid(activeSearchPath, namespace) {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another dictionary of the same name earlier in the path.
         * So we must do a slow check for conflicting dictionaries.
         */
        let name: *mut c_char = NameStr(&raw const (*form).dictname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            if namespaceId == namespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if SearchSysCacheExists2(
                TSDICTNAMENSP,
                PointerGetDatum(name),
                ObjectIdGetDatum(namespaceId),
            ) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(tup);

    visible
}

/*
 * get_ts_template_oid - find a TS template by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ts_template_oid(names: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_ts_template_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut template_name: *mut c_char = null_mut();
    let mut namespaceId: Oid;
    let mut tmploid: Oid = InvalidOid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut template_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            tmploid = InvalidOid;
        } else {
            tmploid = GetSysCacheOid2(
                TSTEMPLATENAMENSP,
                Anum_pg_ts_template_oid as AttrNumber,
                PointerGetDatum(template_name),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            tmploid = GetSysCacheOid2(
                TSTEMPLATENAMENSP,
                Anum_pg_ts_template_oid as AttrNumber,
                PointerGetDatum(template_name),
                ObjectIdGetDatum(namespaceId),
            );
            if OidIsValid(tmploid) {
                break;
            }
        });
    }

    if !OidIsValid(tmploid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search template \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    tmploid
}

/*
 * TSTemplateIsVisible
 *		Determine whether a template (identified by OID) is visible in the
 *		current search path.  Visible means "would be found by searching
 *		for the unqualified template name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TSTemplateIsVisible(tmplId: Oid) -> bool {
    TSTemplateIsVisibleExt(tmplId, null_mut())
}

/*
 * TSTemplateIsVisibleExt
 *		As above, but if the template isn't found and is_missing is not NULL,
 *		then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn TSTemplateIsVisibleExt(tmplId: Oid, is_missing: *mut bool) -> bool {
    pg_func!(TSTemplateIsVisibleExt);
    let tup: HeapTuple;
    let form: Form_pg_ts_template;
    let namespace: Oid;
    let mut visible: bool;

    tup = SearchSysCache1(TSTEMPLATEOID, ObjectIdGetDatum(tmplId));
    if !HeapTupleIsValid(tup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(
            ERROR,
            "cache lookup failed for text search template %u",
            tmplId
        );
    }
    form = GETSTRUCT(tup) as Form_pg_ts_template;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    namespace = (*form).tmplnamespace;
    if namespace != PG_CATALOG_NAMESPACE as Oid && !list_member_oid(activeSearchPath, namespace) {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another template of the same name earlier in the path. So
         * we must do a slow check for conflicting templates.
         */
        let name: *mut c_char = NameStr(&raw const (*form).tmplname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            if namespaceId == namespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if SearchSysCacheExists2(
                TSTEMPLATENAMENSP,
                PointerGetDatum(name),
                ObjectIdGetDatum(namespaceId),
            ) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(tup);

    visible
}

/*
 * get_ts_config_oid - find a TS config by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ts_config_oid(names: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_ts_config_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut config_name: *mut c_char = null_mut();
    let mut namespaceId: Oid;
    let mut cfgoid: Oid = InvalidOid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, &raw mut config_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            cfgoid = InvalidOid;
        } else {
            cfgoid = GetSysCacheOid2(
                TSCONFIGNAMENSP,
                Anum_pg_ts_config_oid as AttrNumber,
                PointerGetDatum(config_name),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            cfgoid = GetSysCacheOid2(
                TSCONFIGNAMENSP,
                Anum_pg_ts_config_oid as AttrNumber,
                PointerGetDatum(config_name),
                ObjectIdGetDatum(namespaceId),
            );
            if OidIsValid(cfgoid) {
                break;
            }
        });
    }

    if !OidIsValid(cfgoid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search configuration \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    cfgoid
}

/*
 * TSConfigIsVisible
 *		Determine whether a text search configuration (identified by OID)
 *		is visible in the current search path.  Visible means "would be found
 *		by searching for the unqualified text search configuration name".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TSConfigIsVisible(cfgid: Oid) -> bool {
    TSConfigIsVisibleExt(cfgid, null_mut())
}

/*
 * TSConfigIsVisibleExt
 *		As above, but if the configuration isn't found and is_missing is not
 *		NULL, then set *is_missing = true and return false instead of throwing
 *		an error.  (Caller must initialize *is_missing = false.)
 */
unsafe fn TSConfigIsVisibleExt(cfgid: Oid, is_missing: *mut bool) -> bool {
    pg_func!(TSConfigIsVisibleExt);
    let tup: HeapTuple;
    let form: Form_pg_ts_config;
    let namespace: Oid;
    let mut visible: bool;

    tup = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum(cfgid));
    if !HeapTupleIsValid(tup) {
        if !is_missing.is_null() {
            *is_missing = true;
            return false;
        }
        elog!(
            ERROR,
            "cache lookup failed for text search configuration %u",
            cfgid
        );
    }
    form = GETSTRUCT(tup) as Form_pg_ts_config;

    recomputeNamespacePath();

    /*
     * Quick check: if it ain't in the path at all, it ain't visible. Items in
     * the system namespace are surely in the path and so we needn't even do
     * list_member_oid() for them.
     */
    namespace = (*form).cfgnamespace;
    if namespace != PG_CATALOG_NAMESPACE as Oid && !list_member_oid(activeSearchPath, namespace) {
        visible = false;
    } else {
        /*
         * If it is in the path, it might still not be visible; it could be
         * hidden by another configuration of the same name earlier in the
         * path. So we must do a slow check for conflicting configurations.
         */
        let name: *mut c_char = NameStr(&raw const (*form).cfgname);
        let mut l: *mut ListCell;

        visible = false;
        foreach!(l, activeSearchPath, {
            let namespaceId: Oid = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            if namespaceId == namespace {
                /* Found it first in path */
                visible = true;
                break;
            }
            if SearchSysCacheExists2(
                TSCONFIGNAMENSP,
                PointerGetDatum(name),
                ObjectIdGetDatum(namespaceId),
            ) {
                /* Found something else first in path */
                break;
            }
        });
    }

    ReleaseSysCache(tup);

    visible
}

/*
 * DeconstructQualifiedName
 *		Given a possibly-qualified name expressed as a list of String nodes,
 *		extract the schema name and object name.
 *
 * *nspname_p is set to NULL if there is no explicit schema name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeconstructQualifiedName(
    names: *const List,
    nspname_p: *mut *mut c_char,
    objname_p: *mut *mut c_char,
) {
    pg_func!(DeconstructQualifiedName);
    let catalogname: *mut c_char;
    let mut schemaname: *mut c_char = null_mut();
    #[allow(unused_assignments)]
    let mut objname: *mut c_char = null_mut();

    match list_length(names) {
        1 => {
            objname = strVal(*linitial(names));
        }
        2 => {
            schemaname = strVal(*linitial(names));
            objname = strVal(*lsecond(names));
        }
        3 => {
            catalogname = strVal(*linitial(names));
            schemaname = strVal(*lsecond(names));
            objname = strVal(*lthird(names));

            /*
             * We check the catalog name and then ignore it.
             */
            if strcmp(catalogname, get_database_name(MyDatabaseId)) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cross-database references are not implemented: %s",
                        NameListToString(names)
                    )
                );
            }
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "improper qualified name (too many dotted names): %s",
                    NameListToString(names)
                )
            );
        }
    }

    *nspname_p = schemaname;
    *objname_p = objname;
}

/*
 * LookupNamespaceNoError
 *		Look up a schema name.
 *
 * Returns the namespace OID, or InvalidOid if not found.
 *
 * Note this does NOT perform any permissions check --- callers are
 * responsible for being sure that an appropriate check is made.
 * In the majority of cases LookupExplicitNamespace is preferable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupNamespaceNoError(nspname: *const c_char) -> Oid {
    /* check for pg_temp alias */
    if strcmp(nspname, c"pg_temp".as_ptr()) == 0 {
        if OidIsValid(myTempNamespace) {
            InvokeNamespaceSearchHook(myTempNamespace, true);
            return myTempNamespace;
        }

        /*
         * Since this is used only for looking up existing objects, there is
         * no point in trying to initialize the temp namespace here; and doing
         * so might create problems for some callers. Just report "not found".
         */
        return InvalidOid;
    }

    get_namespace_oid(nspname, true)
}

/*
 * LookupExplicitNamespace
 *		Process an explicitly-specified schema name: look up the schema
 *		and verify we have USAGE (lookup) rights in it.
 *
 * Returns the namespace OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupExplicitNamespace(nspname: *const c_char, missing_ok: bool) -> Oid {
    let namespaceId: Oid;
    let aclresult: AclResult;

    /* check for pg_temp alias */
    if strcmp(nspname, c"pg_temp".as_ptr()) == 0 {
        if OidIsValid(myTempNamespace) {
            return myTempNamespace;
        }

        /*
         * Since this is used only for looking up existing objects, there is
         * no point in trying to initialize the temp namespace here; and doing
         * so might create problems for some callers --- just fall through.
         */
    }

    namespaceId = get_namespace_oid(nspname, missing_ok);
    if missing_ok && !OidIsValid(namespaceId) {
        return InvalidOid;
    }

    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        namespaceId,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, nspname);
    }
    /* Schema search hook for this lookup */
    InvokeNamespaceSearchHook(namespaceId, true);

    namespaceId
}

/*
 * LookupCreationNamespace
 *		Look up the schema and verify we have CREATE rights on it.
 *
 * This is just like LookupExplicitNamespace except for the different
 * permission check, and that we are willing to create pg_temp if needed.
 *
 * Note: calling this may result in a CommandCounterIncrement operation,
 * if we have to create or clean out the temp namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupCreationNamespace(nspname: *const c_char) -> Oid {
    let namespaceId: Oid;
    let aclresult: AclResult;

    /* check for pg_temp alias */
    if strcmp(nspname, c"pg_temp".as_ptr()) == 0 {
        /* Initialize temp namespace */
        AccessTempTableNamespace(false);
        return myTempNamespace;
    }

    namespaceId = get_namespace_oid(nspname, false);

    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        namespaceId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, nspname);
    }

    namespaceId
}

/*
 * Common checks on switching namespaces.
 *
 * We complain if either the old or new namespaces is a temporary schema
 * (or temporary toast schema), or if either the old or new namespaces is the
 * TOAST schema.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckSetNamespace(oldNspOid: Oid, nspOid: Oid) {
    pg_func!(CheckSetNamespace);
    /* disallow renaming into or out of temp schemas */
    if isAnyTempNamespace(nspOid) || isAnyTempNamespace(oldNspOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot move objects into or out of temporary schemas")
        );
    }

    /* same for TOAST schema */
    if nspOid == PG_TOAST_NAMESPACE as Oid || oldNspOid == PG_TOAST_NAMESPACE as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot move objects into or out of TOAST schema")
        );
    }
}

/*
 * QualifiedNameGetCreationNamespace
 *		Given a possibly-qualified name for an object (in List-of-Strings
 *		format), determine what namespace the object should be created in.
 *		Also extract and return the object name (last component of list).
 *
 * Note: this does not apply any permissions check.  Callers must check
 * for CREATE rights on the selected namespace when appropriate.
 *
 * Note: calling this may result in a CommandCounterIncrement operation,
 * if we have to create or clean out the temp namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QualifiedNameGetCreationNamespace(
    names: *const List,
    objname_p: *mut *mut c_char,
) -> Oid {
    pg_func!(QualifiedNameGetCreationNamespace);
    let mut schemaname: *mut c_char = null_mut();
    let namespaceId: Oid;

    /* deconstruct the name list */
    DeconstructQualifiedName(names, &raw mut schemaname, objname_p);

    if !schemaname.is_null() {
        /* check for pg_temp alias */
        if strcmp(schemaname, c"pg_temp".as_ptr()) == 0 {
            /* Initialize temp namespace */
            AccessTempTableNamespace(false);
            return myTempNamespace;
        }
        /* use exact schema given */
        namespaceId = get_namespace_oid(schemaname, false);
        /* we do not check for USAGE rights here! */
    } else {
        /* use the default creation namespace */
        recomputeNamespacePath();
        if activeTempCreationPending {
            /* Need to initialize temp namespace */
            AccessTempTableNamespace(true);
            return myTempNamespace;
        }
        namespaceId = activeCreationNamespace;
        if !OidIsValid(namespaceId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("no schema has been selected to create in")
            );
        }
    }

    namespaceId
}

/*
 * get_namespace_oid - given a namespace name, look up the OID
 *
 * If missing_ok is false, throw an error if namespace name not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_namespace_oid(nspname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_namespace_oid);
    let oid: Oid;

    oid = GetSysCacheOid1(
        NAMESPACENAME,
        Anum_pg_namespace_oid as AttrNumber,
        CStringGetDatum(nspname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_SCHEMA),
            errmsg!("schema \"%s\" does not exist", nspname)
        );
    }

    oid
}

/*
 * makeRangeVarFromNameList
 *		Utility routine to convert a qualified-name list into RangeVar form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeRangeVarFromNameList(names: *const List) -> *mut RangeVar {
    pg_func!(makeRangeVarFromNameList);
    let rel: *mut RangeVar = makeRangeVar(null_mut(), null_mut(), -1);

    match list_length(names) {
        1 => {
            (*rel).relname = strVal(*linitial(names));
        }
        2 => {
            (*rel).schemaname = strVal(*linitial(names));
            (*rel).relname = strVal(*lsecond(names));
        }
        3 => {
            (*rel).catalogname = strVal(*linitial(names));
            (*rel).schemaname = strVal(*lsecond(names));
            (*rel).relname = strVal(*lthird(names));
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "improper relation name (too many dotted names): %s",
                    NameListToString(names)
                )
            );
        }
    }

    rel
}

/*
 * NameListToString
 *		Utility routine to convert a qualified-name list into a string.
 *
 * This is used primarily to form error messages, and so we do not quote
 * the list elements, for the sake of legibility.
 *
 * In most scenarios the list elements should always be String values,
 * but we also allow A_Star for the convenience of ColumnRef processing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NameListToString(names: *const List) -> *mut c_char {
    pg_func!(NameListToString);
    let mut string = MaybeUninit::<StringInfoData>::uninit();
    let mut l: *mut ListCell;

    initStringInfo(string.as_mut_ptr());

    foreach!(l, names, {
        let name: *mut Node = *lfirst(l) as *mut Node;

        if l != list_head(names) {
            appendStringInfoChar(string.as_mut_ptr(), b'.' as c_char);
        }

        if IsA(name, T_String) {
            appendStringInfoString(string.as_mut_ptr(), strVal(name));
        } else if IsA(name, T_A_Star) {
            appendStringInfoChar(string.as_mut_ptr(), b'*' as c_char);
        } else {
            elog!(
                ERROR,
                "unexpected node type in name list: %d",
                nodeTag(name) as c_int
            );
        }
    });

    (*string.as_mut_ptr()).data
}

/*
 * NameListToQuotedString
 *		Utility routine to convert a qualified-name list into a string.
 *
 * Same as above except that names will be double-quoted where necessary,
 * so the string could be re-parsed (eg, by textToQualifiedNameList).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NameListToQuotedString(names: *const List) -> *mut c_char {
    let mut string = MaybeUninit::<StringInfoData>::uninit();
    let mut l: *mut ListCell;

    initStringInfo(string.as_mut_ptr());

    foreach!(l, names, {
        if l != list_head(names) {
            appendStringInfoChar(string.as_mut_ptr(), b'.' as c_char);
        }
        appendStringInfoString(string.as_mut_ptr(), quote_identifier(strVal(*lfirst(l))));
    });

    (*string.as_mut_ptr()).data
}

/*
 * isTempNamespace - is the given namespace my temporary-table namespace?
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
pub unsafe extern "C" fn isTempNamespace(namespaceId: Oid) -> bool {
    if OidIsValid(myTempNamespace) && myTempNamespace == namespaceId {
        return true;
    }
    false
}

/*
 * isTempToastNamespace - is the given namespace my temporary-toast-table
 *		namespace?
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
pub unsafe extern "C" fn isTempToastNamespace(namespaceId: Oid) -> bool {
    if OidIsValid(myTempToastNamespace) && myTempToastNamespace == namespaceId {
        return true;
    }
    false
}

/*
 * isTempOrTempToastNamespace - is the given namespace my temporary-table
 *		namespace or my temporary-toast-table namespace?
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
pub unsafe extern "C" fn isTempOrTempToastNamespace(namespaceId: Oid) -> bool {
    if OidIsValid(myTempNamespace)
        && (myTempNamespace == namespaceId || myTempToastNamespace == namespaceId)
    {
        return true;
    }
    false
}

/*
 * isAnyTempNamespace - is the given namespace a temporary-table namespace
 * (either my own, or another backend's)?  Temporary-toast-table namespaces
 * are included, too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isAnyTempNamespace(namespaceId: Oid) -> bool {
    let result: bool;
    let nspname: *mut c_char;

    /* True if the namespace name starts with "pg_temp_" or "pg_toast_temp_" */
    nspname = get_namespace_name(namespaceId);
    if nspname.is_null() {
        return false; /* no such namespace? */
    }
    result = (strncmp(nspname, c"pg_temp_".as_ptr(), 8) == 0)
        || (strncmp(nspname, c"pg_toast_temp_".as_ptr(), 14) == 0);
    pfree(nspname as *mut c_void);
    result
}

/*
 * isOtherTempNamespace - is the given namespace some other backend's
 * temporary-table namespace (including temporary-toast-table namespaces)?
 *
 * Note: for most purposes in the C code, this function is obsolete.  Use
 * RELATION_IS_OTHER_TEMP() instead to detect non-local temp relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn isOtherTempNamespace(namespaceId: Oid) -> bool {
    /* If it's my own temp namespace, say "false" */
    if isTempOrTempToastNamespace(namespaceId) {
        return false;
    }
    /* Else, if it's any temp namespace, say "true" */
    isAnyTempNamespace(namespaceId)
}

/*
 * checkTempNamespaceStatus - is the given namespace owned and actively used
 * by a backend?
 *
 * Note: this can be used while scanning relations in pg_class to detect
 * orphaned temporary tables or namespaces with a backend connected to a
 * given database.  The result may be out of date quickly, so the caller
 * must be careful how to handle this information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkTempNamespaceStatus(namespaceId: Oid) -> TempNamespaceStatus {
    let proc_: *mut PGPROC;
    let procNumber: ProcNumber;

    Assert!(OidIsValid(MyDatabaseId));

    procNumber = GetTempNamespaceProcNumber(namespaceId);

    /* No such namespace, or its name shows it's not temp? */
    if procNumber == INVALID_PROC_NUMBER {
        return TEMP_NAMESPACE_NOT_TEMP;
    }

    /* Is the backend alive? */
    proc_ = ProcNumberGetProc(procNumber);
    if proc_.is_null() {
        return TEMP_NAMESPACE_IDLE;
    }

    /* Is the backend connected to the same database we are looking at? */
    if (*proc_).databaseId != MyDatabaseId {
        return TEMP_NAMESPACE_IDLE;
    }

    /* Does the backend own the temporary namespace? */
    if (*proc_).tempNamespaceId != namespaceId {
        return TEMP_NAMESPACE_IDLE;
    }

    /* Yup, so namespace is busy */
    TEMP_NAMESPACE_IN_USE
}

/*
 * GetTempNamespaceProcNumber - if the given namespace is a temporary-table
 * namespace (either my own, or another backend's), return the proc number
 * that owns it.  Temporary-toast-table namespaces are included, too.
 * If it isn't a temp namespace, return INVALID_PROC_NUMBER.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTempNamespaceProcNumber(namespaceId: Oid) -> ProcNumber {
    let result: c_int;
    let nspname: *mut c_char;

    /* See if the namespace name starts with "pg_temp_" or "pg_toast_temp_" */
    nspname = get_namespace_name(namespaceId);
    if nspname.is_null() {
        return INVALID_PROC_NUMBER; /* no such namespace? */
    }
    if strncmp(nspname, c"pg_temp_".as_ptr(), 8) == 0 {
        result = atoi(nspname.add(8));
    } else if strncmp(nspname, c"pg_toast_temp_".as_ptr(), 14) == 0 {
        result = atoi(nspname.add(14));
    } else {
        result = INVALID_PROC_NUMBER;
    }
    pfree(nspname as *mut c_void);
    result
}

/*
 * GetTempToastNamespace - get the OID of my temporary-toast-table namespace,
 * which must already be assigned.  (This is only used when creating a toast
 * table for a temp table, so we must have already done InitTempTableNamespace)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTempToastNamespace() -> Oid {
    Assert!(OidIsValid(myTempToastNamespace));
    myTempToastNamespace
}

/*
 * GetTempNamespaceState - fetch status of session's temporary namespace
 *
 * This is used for conveying state to a parallel worker, and is not meant
 * for general-purpose access.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTempNamespaceState(
    tempNamespaceId: *mut Oid,
    tempToastNamespaceId: *mut Oid,
) {
    /* Return namespace OIDs, or 0 if session has not created temp namespace */
    *tempNamespaceId = myTempNamespace;
    *tempToastNamespaceId = myTempToastNamespace;
}

/*
 * SetTempNamespaceState - set status of session's temporary namespace
 *
 * This is used for conveying state to a parallel worker, and is not meant for
 * general-purpose access.  By transferring these namespace OIDs to workers,
 * we ensure they will have the same notion of the search path as their leader
 * does.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetTempNamespaceState(tempNamespaceId: Oid, tempToastNamespaceId: Oid) {
    /* Worker should not have created its own namespaces ... */
    Assert!(myTempNamespace == InvalidOid);
    Assert!(myTempToastNamespace == InvalidOid);
    Assert!(myTempNamespaceSubID == InvalidSubTransactionId);

    /* Assign same namespace OIDs that leader has */
    myTempNamespace = tempNamespaceId;
    myTempToastNamespace = tempToastNamespaceId;

    /*
     * It's fine to leave myTempNamespaceSubID == InvalidSubTransactionId.
     * Even if the namespace is new so far as the leader is concerned, it's
     * not new to the worker, and we certainly wouldn't want the worker trying
     * to destroy it.
     */

    baseSearchPathValid = false; /* may need to rebuild list */
    searchPathCacheValid = false;
}

/*
 * GetSearchPathMatcher - fetch current search path definition.
 *
 * The result structure is allocated in the specified memory context
 * (which might or might not be equal to CurrentMemoryContext); but any
 * junk created by revalidation calculations will be in CurrentMemoryContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSearchPathMatcher(context: MemoryContext) -> *mut SearchPathMatcher {
    let result: *mut SearchPathMatcher;
    let mut schemas: *mut List;
    let oldcxt: MemoryContext;

    recomputeNamespacePath();

    oldcxt = MemoryContextSwitchTo(context);

    result = palloc0_object::<SearchPathMatcher>();
    schemas = list_copy(activeSearchPath);
    while !schemas.is_null() && linitial_oid(schemas) != activeCreationNamespace {
        if linitial_oid(schemas) == myTempNamespace {
            (*result).addTemp = true;
        } else {
            Assert!(linitial_oid(schemas) == PG_CATALOG_NAMESPACE as Oid);
            (*result).addCatalog = true;
        }
        schemas = list_delete_first(schemas);
    }
    (*result).schemas = schemas;
    (*result).generation = activePathGeneration;

    MemoryContextSwitchTo(oldcxt);

    result
}

/*
 * CopySearchPathMatcher - copy the specified SearchPathMatcher.
 *
 * The result structure is allocated in CurrentMemoryContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopySearchPathMatcher(
    path: *mut SearchPathMatcher,
) -> *mut SearchPathMatcher {
    let result: *mut SearchPathMatcher;

    result = palloc_object::<SearchPathMatcher>();
    (*result).schemas = list_copy((*path).schemas);
    (*result).addCatalog = (*path).addCatalog;
    (*result).addTemp = (*path).addTemp;
    (*result).generation = (*path).generation;

    result
}

/*
 * SearchPathMatchesCurrentEnvironment - does path match current environment?
 *
 * This is tested over and over in some common code paths, and in the typical
 * scenario where the active search path seldom changes, it'll always succeed.
 * We make that case fast by keeping a generation counter that is advanced
 * whenever the active search path changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SearchPathMatchesCurrentEnvironment(path: *mut SearchPathMatcher) -> bool {
    let mut lc: *mut ListCell;
    let mut lcp: *mut ListCell;

    recomputeNamespacePath();

    /* Quick out if already known equal to active path. */
    if (*path).generation == activePathGeneration {
        return true;
    }

    /* We scan down the activeSearchPath to see if it matches the input. */
    lc = list_head(activeSearchPath);

    /* If path->addTemp, first item should be my temp namespace. */
    if (*path).addTemp {
        if !lc.is_null() && lfirst_oid(lc) == myTempNamespace {
            lc = lnext(activeSearchPath, lc);
        } else {
            return false;
        }
    }
    /* If path->addCatalog, next item should be pg_catalog. */
    if (*path).addCatalog {
        if !lc.is_null() && lfirst_oid(lc) == PG_CATALOG_NAMESPACE as Oid {
            lc = lnext(activeSearchPath, lc);
        } else {
            return false;
        }
    }
    /* We should now be looking at the activeCreationNamespace. */
    if activeCreationNamespace
        != (if !lc.is_null() {
            lfirst_oid(lc)
        } else {
            InvalidOid
        })
    {
        return false;
    }
    /* The remainder of activeSearchPath should match path->schemas. */
    foreach!(lcp, (*path).schemas, {
        if !lc.is_null() && lfirst_oid(lc) == lfirst_oid(lcp) {
            lc = lnext(activeSearchPath, lc);
        } else {
            return false;
        }
    });
    if !lc.is_null() {
        return false;
    }

    /*
     * Update path->generation so that future tests will return quickly, so
     * long as the active search path doesn't change.
     */
    (*path).generation = activePathGeneration;

    true
}

/*
 * get_collation_oid - find a collation by possibly qualified name
 *
 * Note that this will only find collations that work with the current
 * database's encoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_collation_oid(collname: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_collation_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut collation_name: *mut c_char = null_mut();
    let dbencoding: int32 = GetDatabaseEncoding();
    let mut namespaceId: Oid;
    let mut colloid: Oid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(collname, &raw mut schemaname, &raw mut collation_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            return InvalidOid;
        }

        colloid = lookup_collation(collation_name, namespaceId, dbencoding);
        if OidIsValid(colloid) {
            return colloid;
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            colloid = lookup_collation(collation_name, namespaceId, dbencoding);
            if OidIsValid(colloid) {
                return colloid;
            }
        });
    }

    /* Not found in path */
    if !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "collation \"%s\" for encoding \"%s\" does not exist",
                NameListToString(collname),
                GetDatabaseEncodingName()
            )
        );
    }
    InvalidOid
}

/*
 * get_conversion_oid - find a conversion by possibly qualified name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_conversion_oid(conname: *mut List, missing_ok: bool) -> Oid {
    pg_func!(get_conversion_oid);
    let mut schemaname: *mut c_char = null_mut();
    let mut conversion_name: *mut c_char = null_mut();
    let mut namespaceId: Oid;
    let mut conoid: Oid = InvalidOid;
    let mut l: *mut ListCell;

    /* deconstruct the name list */
    DeconstructQualifiedName(conname, &raw mut schemaname, &raw mut conversion_name);

    if !schemaname.is_null() {
        /* use exact schema given */
        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if missing_ok && !OidIsValid(namespaceId) {
            conoid = InvalidOid;
        } else {
            conoid = GetSysCacheOid2(
                CONNAMENSP,
                Anum_pg_conversion_oid as AttrNumber,
                PointerGetDatum(conversion_name),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* search for it in search path */
        recomputeNamespacePath();

        foreach!(l, activeSearchPath, {
            namespaceId = lfirst_oid(l);

            if namespaceId == myTempNamespace {
                continue; /* do not look in temp namespace */
            }

            conoid = GetSysCacheOid2(
                CONNAMENSP,
                Anum_pg_conversion_oid as AttrNumber,
                PointerGetDatum(conversion_name),
                ObjectIdGetDatum(namespaceId),
            );
            if OidIsValid(conoid) {
                return conoid;
            }
        });
    }

    /* Not found in path */
    if !OidIsValid(conoid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "conversion \"%s\" does not exist",
                NameListToString(conname)
            )
        );
    }
    conoid
}

/*
 * FindDefaultConversionProc - find default encoding conversion proc
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindDefaultConversionProc(for_encoding: int32, to_encoding: int32) -> Oid {
    let mut proc_: Oid;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        if namespaceId == myTempNamespace {
            continue; /* do not look in temp namespace */
        }

        proc_ = FindDefaultConversion(namespaceId, for_encoding, to_encoding);
        if OidIsValid(proc_) {
            return proc_;
        }
    });

    /* Not found in path */
    InvalidOid
}

/*
 * Look up namespace IDs and perform ACL checks. Return newly-allocated list.
 */
unsafe fn preprocessNamespacePath(
    searchPath: *const c_char,
    roleid: Oid,
    temp_missing: *mut bool,
) -> *mut List {
    pg_func!(preprocessNamespacePath);
    let rawname: *mut c_char;
    let mut namelist: *mut List = NIL;
    let mut oidlist: *mut List;
    let mut l: *mut ListCell;

    /* Need a modifiable copy */
    rawname = pstrdup(searchPath);

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawname, b',' as c_char, &raw mut namelist) {
        /* syntax error in name list */
        /* this should not happen if GUC checked check_search_path */
        elog!(ERROR, "invalid list syntax");
    }

    /*
     * Convert the list of names to a list of OIDs.  If any names are not
     * recognizable or we don't have read access, just leave them out of the
     * list.  (We can't raise an error, since the search_path setting has
     * already been accepted.)	Don't make duplicate entries, either.
     */
    oidlist = NIL;
    *temp_missing = false;
    foreach!(l, namelist, {
        let curname: *mut c_char = *lfirst(l) as *mut c_char;
        let namespaceId: Oid;

        /*
         * Any future special names like $user should have a pg_ prefix.  That
         * way, they can't conflict with any real schema that one can create
         * without allow_system_table_mods.  See also
         * extension_search_path_element_check().
         *
         * There's no SQL for constructing a search_path that locates or
         * creates objects in nspname='$user', and nspname='$user' has scant
         * practical use beyond designing security breaches.  A future major
         * release should reject nspname='$user' at CREATE and at ALTER SCHEMA
         * RENAME.  Until then, PostgreSQL code cannot assume the ability to
         * construct a search_path containing an arbitrary object's schema.
         */
        if strcmp(curname, c"$user".as_ptr()) == 0 {
            /* $user --- substitute namespace matching user name, if any */
            let tuple: HeapTuple;

            tuple = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
            if HeapTupleIsValid(tuple) {
                let rname: *mut c_char;

                rname = NameStr(&raw const (*(GETSTRUCT(tuple) as Form_pg_authid)).rolname);
                namespaceId = get_namespace_oid(rname, true);
                ReleaseSysCache(tuple);
                if OidIsValid(namespaceId)
                    && object_aclcheck(
                        NamespaceRelationId as Oid,
                        namespaceId,
                        roleid,
                        ACL_USAGE as AclMode,
                    ) == ACLCHECK_OK
                {
                    oidlist = lappend_oid(oidlist, namespaceId);
                }
            }
        } else if strcmp(curname, c"pg_temp".as_ptr()) == 0 {
            /* pg_temp --- substitute temp namespace, if any */
            if OidIsValid(myTempNamespace) {
                oidlist = lappend_oid(oidlist, myTempNamespace);
            } else {
                /* If it ought to be the creation namespace, set flag */
                if oidlist == NIL {
                    *temp_missing = true;
                }
            }
        } else {
            /* normal namespace reference */
            namespaceId = get_namespace_oid(curname, true);
            if OidIsValid(namespaceId)
                && object_aclcheck(
                    NamespaceRelationId as Oid,
                    namespaceId,
                    roleid,
                    ACL_USAGE as AclMode,
                ) == ACLCHECK_OK
            {
                oidlist = lappend_oid(oidlist, namespaceId);
            }
        }
    });

    pfree(rawname as *mut c_void);
    list_free(namelist);

    oidlist
}

/*
 * Remove duplicates, run namespace search hooks, and prepend
 * implicitly-searched namespaces. Return newly-allocated list.
 *
 * If an object_access_hook is present, this must always be recalculated. It
 * may seem that duplicate elimination is not dependent on the result of the
 * hook, but if a hook returns different results on different calls for the
 * same namespace ID, then it could affect the order in which that namespace
 * appears in the final list.
 */
unsafe fn finalNamespacePath(oidlist: *mut List, firstNS: *mut Oid) -> *mut List {
    let mut finalPath: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, oidlist, {
        let namespaceId: Oid = lfirst_oid(lc);

        if !list_member_oid(finalPath, namespaceId) {
            if InvokeNamespaceSearchHook(namespaceId, false) {
                finalPath = lappend_oid(finalPath, namespaceId);
            }
        }
    });

    /*
     * Remember the first member of the explicit list.  (Note: this is
     * nominally wrong if temp_missing, but we need it anyway to distinguish
     * explicit from implicit mention of pg_catalog.)
     */
    if finalPath == NIL {
        *firstNS = InvalidOid;
    } else {
        *firstNS = linitial_oid(finalPath);
    }

    /*
     * Add any implicitly-searched namespaces to the list.  Note these go on
     * the front, not the back; also notice that we do not check USAGE
     * permissions for these.
     */
    if !list_member_oid(finalPath, PG_CATALOG_NAMESPACE as Oid) {
        finalPath = lcons_oid(PG_CATALOG_NAMESPACE as Oid, finalPath);
    }

    if OidIsValid(myTempNamespace) && !list_member_oid(finalPath, myTempNamespace) {
        finalPath = lcons_oid(myTempNamespace, finalPath);
    }

    finalPath
}

/*
 * Retrieve search path information from the cache; or if not there, fill
 * it. The returned entry is valid only until the next call to this function.
 */
#[allow(clippy::needless_bool)] /* the C's object_access_hook ? true : false */
unsafe fn cachedNamespacePath(
    searchPath: *const c_char,
    roleid: Oid,
) -> *const SearchPathCacheEntry {
    let mut oldcxt: MemoryContext;
    let entry: *mut SearchPathCacheEntry;

    spcache_init();

    entry = spcache_insert(searchPath, roleid);

    /*
     * An OOM may have resulted in a cache entry with missing 'oidlist' or
     * 'finalPath', so just compute whatever is missing.
     */

    if (*entry).oidlist == NIL {
        oldcxt = MemoryContextSwitchTo(SearchPathCacheContext);
        (*entry).oidlist =
            preprocessNamespacePath(searchPath, roleid, &raw mut (*entry).temp_missing);
        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * If a hook is set, we must recompute finalPath from the oidlist each
     * time, because the hook may affect the result. This is still much faster
     * than recomputing from the string (and doing catalog lookups and ACL
     * checks).
     */
    if (*entry).finalPath == NIL
        || (&raw const object_access_hook).read().is_some()
        || (*entry).forceRecompute
    {
        list_free((*entry).finalPath);
        (*entry).finalPath = NIL;

        oldcxt = MemoryContextSwitchTo(SearchPathCacheContext);
        (*entry).finalPath = finalNamespacePath((*entry).oidlist, &raw mut (*entry).firstNS);
        MemoryContextSwitchTo(oldcxt);

        /*
         * If an object_access_hook is set when finalPath is calculated, the
         * result may be affected by the hook. Force recomputation of
         * finalPath the next time this cache entry is used, even if the
         * object_access_hook is not set at that time.
         */
        (*entry).forceRecompute = if (&raw const object_access_hook).read().is_some() {
            true
        } else {
            false
        };
    }

    entry
}

/*
 * recomputeNamespacePath - recompute path derived variables if needed.
 */
unsafe fn recomputeNamespacePath() {
    let roleid: Oid = GetUserId();
    let pathChanged: bool;
    let entry: *const SearchPathCacheEntry;

    /* Do nothing if path is already valid. */
    if baseSearchPathValid && namespaceUser == roleid {
        return;
    }

    entry = cachedNamespacePath(namespace_search_path, roleid);

    if baseCreationNamespace == (*entry).firstNS
        && baseTempCreationPending == (*entry).temp_missing
        && equal(
            (*entry).finalPath as *const c_void,
            baseSearchPath as *const c_void,
        )
    {
        pathChanged = false;
    } else {
        let oldcxt: MemoryContext;
        let newpath: *mut List;

        pathChanged = true;

        /* Must save OID list in permanent storage. */
        oldcxt = MemoryContextSwitchTo(TopMemoryContext);
        newpath = list_copy((*entry).finalPath);
        MemoryContextSwitchTo(oldcxt);

        /* Now safe to assign to state variables. */
        list_free(baseSearchPath);
        baseSearchPath = newpath;
        baseCreationNamespace = (*entry).firstNS;
        baseTempCreationPending = (*entry).temp_missing;
    }

    /* Mark the path valid. */
    baseSearchPathValid = true;
    namespaceUser = roleid;

    /* And make it active. */
    activeSearchPath = baseSearchPath;
    activeCreationNamespace = baseCreationNamespace;
    activeTempCreationPending = baseTempCreationPending;

    /*
     * Bump the generation only if something actually changed.  (Notice that
     * what we compared to was the old state of the base path variables.)
     */
    if pathChanged {
        activePathGeneration += 1;
    }
}

/*
 * AccessTempTableNamespace
 *		Provide access to a temporary namespace, potentially creating it
 *		if not present yet.  This routine registers if the namespace gets
 *		in use in this transaction.  'force' can be set to true to allow
 *		the caller to enforce the creation of the temporary namespace for
 *		use in this backend, which happens if its creation is pending.
 */
unsafe fn AccessTempTableNamespace(force: bool) {
    /*
     * Make note that this temporary namespace has been accessed in this
     * transaction.
     */
    MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_ACCESSEDTEMPNAMESPACE) as c_int;

    /*
     * If the caller attempting to access a temporary schema expects the
     * creation of the namespace to be pending and should be enforced, then go
     * through the creation.
     */
    if !force && OidIsValid(myTempNamespace) {
        return;
    }

    /*
     * The temporary tablespace does not exist yet and is wanted, so
     * initialize it.
     */
    InitTempTableNamespace();
}

/*
 * InitTempTableNamespace
 *		Initialize temp table namespace on first use in a particular backend
 */
unsafe fn InitTempTableNamespace() {
    pg_func!(InitTempTableNamespace);
    let mut namespaceName: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize]; /* uninitialized in the C */
    let mut namespaceId: Oid;
    let mut toastspaceId: Oid;

    Assert!(!OidIsValid(myTempNamespace));

    /*
     * First, do permission check to see if we are authorized to make temp
     * tables.  We use a nonstandard error message here since "databasename:
     * permission denied" might be a tad cryptic.
     *
     * Note that ACL_CREATE_TEMP rights are rechecked in pg_namespace_aclmask;
     * that's necessary since current user ID could change during the session.
     * But there's no need to make the namespace in the first place until a
     * temp table creation request is made by someone with appropriate rights.
     */
    if object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        GetUserId(),
        ACL_CREATE_TEMP as AclMode,
    ) != ACLCHECK_OK
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to create temporary tables in database \"%s\"",
                get_database_name(MyDatabaseId)
            )
        );
    }

    /*
     * Do not allow a Hot Standby session to make temp tables.  Aside from
     * problems with modifying the system catalogs, there is a naming
     * conflict: pg_temp_N belongs to the session with proc number N on the
     * primary, not to a hot standby session with the same proc number.  We
     * should not be able to get here anyway due to XactReadOnly checks, but
     * let's just make real sure.  Note that this also backstops various
     * operations that allow XactReadOnly transactions to modify temp tables;
     * they'd need RecoveryInProgress checks if not for this.
     */
    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_READ_ONLY_SQL_TRANSACTION),
            errmsg!("cannot create temporary tables during recovery")
        );
    }

    /* Parallel workers can't create temporary tables, either. */
    if IsParallelWorker() {
        ereport!(
            ERROR,
            errcode(ERRCODE_READ_ONLY_SQL_TRANSACTION),
            errmsg!("cannot create temporary tables during a parallel operation")
        );
    }

    snprintf!(
        namespaceName.as_mut_ptr(),
        size_of::<[c_char; NAMEDATALEN as usize]>(),
        "pg_temp_%d",
        MyProcNumber
    );

    namespaceId = get_namespace_oid(namespaceName.as_ptr(), true);
    if !OidIsValid(namespaceId) {
        /*
         * First use of this temp namespace in this database; create it. The
         * temp namespaces are always owned by the superuser.  We leave their
         * permissions at default --- i.e., no access except to superuser ---
         * to ensure that unprivileged users can't peek at other backends'
         * temp tables.  This works because the places that access the temp
         * namespace for my own backend skip permissions checks on it.
         */
        namespaceId = NamespaceCreate(namespaceName.as_ptr(), BOOTSTRAP_SUPERUSERID as Oid, true);
        /* Advance command counter to make namespace visible */
        CommandCounterIncrement();
    } else {
        /*
         * If the namespace already exists, clean it out (in case the former
         * owner crashed without doing so).
         */
        RemoveTempRelations(namespaceId);
    }

    /*
     * If the corresponding toast-table namespace doesn't exist yet, create
     * it. (We assume there is no need to clean it out if it does exist, since
     * dropping a parent table should make its toast table go away.)
     */
    snprintf!(
        namespaceName.as_mut_ptr(),
        size_of::<[c_char; NAMEDATALEN as usize]>(),
        "pg_toast_temp_%d",
        MyProcNumber
    );

    toastspaceId = get_namespace_oid(namespaceName.as_ptr(), true);
    if !OidIsValid(toastspaceId) {
        toastspaceId = NamespaceCreate(namespaceName.as_ptr(), BOOTSTRAP_SUPERUSERID as Oid, true);
        /* Advance command counter to make namespace visible */
        CommandCounterIncrement();
    }

    /*
     * Okay, we've prepared the temp namespace ... but it's not committed yet,
     * so all our work could be undone by transaction rollback.  Set flag for
     * AtEOXact_Namespace to know what to do.
     */
    myTempNamespace = namespaceId;
    myTempToastNamespace = toastspaceId;

    /*
     * Mark MyProc as owning this namespace which other processes can use to
     * decide if a temporary namespace is in use or not.  We assume that
     * assignment of namespaceId is an atomic operation.  Even if it is not,
     * the temporary relation which resulted in the creation of this temporary
     * namespace is still locked until the current transaction commits, and
     * its pg_namespace row is not visible yet.  However it does not matter:
     * this flag makes the namespace as being in use, so no objects created on
     * it would be removed concurrently.
     */
    (*MyProc).tempNamespaceId = namespaceId;

    /* It should not be done already. */
    Assert!(myTempNamespaceSubID == InvalidSubTransactionId);
    myTempNamespaceSubID = GetCurrentSubTransactionId();

    baseSearchPathValid = false; /* need to rebuild list */
    searchPathCacheValid = false;
}

/*
 * End-of-transaction cleanup for namespaces.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Namespace(isCommit: bool, parallel: bool) {
    /*
     * If we abort the transaction in which a temp namespace was selected,
     * we'll have to do any creation or cleanout work over again.  So, just
     * forget the namespace entirely until next time.  On the other hand, if
     * we commit then register an exit callback to clean out the temp tables
     * at backend shutdown.  (We only want to register the callback once per
     * session, so this is a good place to do it.)
     */
    if myTempNamespaceSubID != InvalidSubTransactionId && !parallel {
        if isCommit {
            before_shmem_exit(Some(RemoveTempRelationsCallback), 0 as Datum);
        } else {
            myTempNamespace = InvalidOid;
            myTempToastNamespace = InvalidOid;
            baseSearchPathValid = false; /* need to rebuild list */
            searchPathCacheValid = false;

            /*
             * Reset the temporary namespace flag in MyProc.  We assume that
             * this operation is atomic.
             *
             * Because this transaction is aborting, the pg_namespace row is
             * not visible to anyone else anyway, but that doesn't matter:
             * it's not a problem if objects contained in this namespace are
             * removed concurrently.
             */
            (*MyProc).tempNamespaceId = InvalidOid;
        }
        myTempNamespaceSubID = InvalidSubTransactionId;
    }
}

/*
 * AtEOSubXact_Namespace
 *
 * At subtransaction commit, propagate the temp-namespace-creation
 * flag to the parent subtransaction.
 *
 * At subtransaction abort, forget the flag if we set it up.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_Namespace(
    isCommit: bool,
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
) {
    if myTempNamespaceSubID == mySubid {
        if isCommit {
            myTempNamespaceSubID = parentSubid;
        } else {
            myTempNamespaceSubID = InvalidSubTransactionId;
            /* TEMP namespace creation failed, so reset state */
            myTempNamespace = InvalidOid;
            myTempToastNamespace = InvalidOid;
            baseSearchPathValid = false; /* need to rebuild list */
            searchPathCacheValid = false;

            /*
             * Reset the temporary namespace flag in MyProc.  We assume that
             * this operation is atomic.
             *
             * Because this subtransaction is aborting, the pg_namespace row
             * is not visible to anyone else anyway, but that doesn't matter:
             * it's not a problem if objects contained in this namespace are
             * removed concurrently.
             */
            (*MyProc).tempNamespaceId = InvalidOid;
        }
    }
}

/*
 * Remove all relations in the specified temp namespace.
 *
 * This is called at backend shutdown (if we made any temp relations).
 * It is also called when we begin using a pre-existing temp namespace,
 * in order to clean out any relations that might have been created by
 * a crashed backend.
 */
unsafe fn RemoveTempRelations(tempNamespaceId: Oid) {
    let mut object = MaybeUninit::<ObjectAddress>::uninit();

    /*
     * We want to get rid of everything in the target namespace, but not the
     * namespace itself (deleting it only to recreate it later would be a
     * waste of cycles).  Hence, specify SKIP_ORIGINAL.  It's also an INTERNAL
     * deletion, and we want to not drop any extensions that might happen to
     * own temp objects.
     */
    (*object.as_mut_ptr()).classId = NamespaceRelationId as Oid;
    (*object.as_mut_ptr()).objectId = tempNamespaceId;
    (*object.as_mut_ptr()).objectSubId = 0;

    performDeletion(
        object.as_ptr(),
        DROP_CASCADE,
        PERFORM_DELETION_INTERNAL
            | PERFORM_DELETION_QUIETLY
            | PERFORM_DELETION_SKIP_ORIGINAL
            | PERFORM_DELETION_SKIP_EXTENSIONS,
    );
}

/*
 * Callback to remove temp relations at backend exit.
 */
#[allow(unused_variables)]
unsafe extern "C" fn RemoveTempRelationsCallback(code: c_int, arg: Datum) {
    if OidIsValid(myTempNamespace)
    /* should always be true */
    {
        /* Need to ensure we have a usable transaction. */
        AbortOutOfAnyTransaction();
        StartTransactionCommand();

        /*
         * Need an active snapshot for toast fetches during deletion.  Do not
         * use GetTransactionSnapshot(): under SERIALIZABLE READ ONLY
         * DEFERRABLE it may wait in GetSafeSnapshot(), and proc_exit holds
         * off interrupts so that wait cannot be cancelled.  A catalog
         * snapshot is enough and avoids that path.
         */
        PushActiveSnapshot(GetCatalogSnapshot(RelationRelationId as Oid));

        RemoveTempRelations(myTempNamespace);

        PopActiveSnapshot();
        CommitTransactionCommand();
    }
}

/*
 * Remove all temp tables from the temporary namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetTempTableNamespace() {
    if OidIsValid(myTempNamespace) {
        RemoveTempRelations(myTempNamespace);
    }
}

/*
 * Routines for handling the GUC variable 'search_path'.
 */

/* check_hook: validate new search_path value */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_search_path(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let mut roleid: Oid = InvalidOid;
    let searchPath: *const c_char = *newval;
    let rawname: *mut c_char;
    let mut namelist: *mut List = NIL;
    let use_cache: bool = !SearchPathCacheContext.is_null();

    /*
     * We used to try to check that the named schemas exist, but there are
     * many valid use-cases for having search_path settings that include
     * schemas that don't exist; and often, we are not inside a transaction
     * here and so can't consult the system catalogs anyway.  So now, the only
     * requirement is syntactic validity of the identifier list.
     *
     * Checking only the syntactic validity also allows us to use the search
     * path cache (if available) to avoid calling SplitIdentifierString() on
     * the same string repeatedly.
     */
    if use_cache {
        spcache_init();

        roleid = GetUserId();

        if !spcache_lookup(searchPath, roleid).is_null() {
            return true;
        }
    }

    /*
     * Ensure validity check succeeds before creating cache entry.
     */

    rawname = pstrdup(searchPath); /* need a modifiable copy */

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawname, b',' as c_char, &raw mut namelist) {
        /* syntax error in name list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawname as *mut c_void);
        list_free(namelist);
        return false;
    }
    pfree(rawname as *mut c_void);
    list_free(namelist);

    /* OK to create empty cache entry */
    if use_cache {
        let _ = spcache_insert(searchPath, roleid);
    }

    true
}

/* assign_hook: do extra actions as needed */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_search_path(newval: *const c_char, extra: *mut c_void) {
    /* don't access search_path during bootstrap */
    Assert!(!IsBootstrapProcessingMode());

    /*
     * We mark the path as needing recomputation, but don't do anything until
     * it's needed.  This avoids trying to do database access during GUC
     * initialization, or outside a transaction.
     *
     * This does not invalidate the search path cache, so if this value had
     * been previously set and no syscache invalidations happened,
     * recomputation may not be necessary.
     */
    baseSearchPathValid = false;
}

/*
 * InitializeSearchPath: initialize module during InitPostgres.
 *
 * This is called after we are up enough to be able to do catalog lookups.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeSearchPath() {
    if IsBootstrapProcessingMode() {
        /*
         * In bootstrap mode, the search path must be 'pg_catalog' so that
         * tables are created in the proper namespace; ignore the GUC setting.
         */
        let oldcxt: MemoryContext;

        oldcxt = MemoryContextSwitchTo(TopMemoryContext);
        baseSearchPath = list_make1_oid(PG_CATALOG_NAMESPACE as Oid);
        MemoryContextSwitchTo(oldcxt);
        baseCreationNamespace = PG_CATALOG_NAMESPACE as Oid;
        baseTempCreationPending = false;
        baseSearchPathValid = true;
        namespaceUser = GetUserId();
        activeSearchPath = baseSearchPath;
        activeCreationNamespace = baseCreationNamespace;
        activeTempCreationPending = baseTempCreationPending;
        activePathGeneration += 1; /* pro forma */
    } else {
        /*
         * In normal mode, arrange for a callback on any syscache invalidation
         * that will affect the search_path cache.
         */

        /* namespace name or ACLs may have changed */
        CacheRegisterSyscacheCallback(NAMESPACEOID, Some(InvalidationCallback), 0 as Datum);

        /* role name may affect the meaning of "$user" */
        CacheRegisterSyscacheCallback(AUTHOID, Some(InvalidationCallback), 0 as Datum);

        /* role membership may affect ACLs */
        CacheRegisterSyscacheCallback(AUTHMEMROLEMEM, Some(InvalidationCallback), 0 as Datum);

        /* database owner may affect ACLs */
        CacheRegisterSyscacheCallback(DATABASEOID, Some(InvalidationCallback), 0 as Datum);

        /* Force search path to be recomputed on next use */
        baseSearchPathValid = false;
        searchPathCacheValid = false;
    }
}

/*
 * InvalidationCallback
 *		Syscache inval callback function
 */
#[allow(unused_variables)]
unsafe extern "C" fn InvalidationCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    /*
     * Force search path to be recomputed on next use, also invalidating the
     * search path cache (because namespace names, ACLs, or role names may
     * have changed).
     */
    baseSearchPathValid = false;
    searchPathCacheValid = false;
}

/*
 * Fetch the active search path. The return value is a palloc'ed list
 * of OIDs; the caller is responsible for freeing this storage as
 * appropriate.
 *
 * The returned list includes the implicitly-prepended namespaces only if
 * includeImplicit is true.
 *
 * Note: calling this may result in a CommandCounterIncrement operation,
 * if we have to create or clean out the temp namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_search_path(includeImplicit: bool) -> *mut List {
    let mut result: *mut List;

    recomputeNamespacePath();

    /*
     * If the temp namespace should be first, force it to exist.  This is so
     * that callers can trust the result to reflect the actual default
     * creation namespace.  It's a bit bogus to do this here, since
     * current_schema() is supposedly a stable function without side-effects,
     * but the alternatives seem worse.
     */
    if activeTempCreationPending {
        AccessTempTableNamespace(true);
        recomputeNamespacePath();
    }

    result = list_copy(activeSearchPath);
    if !includeImplicit {
        while !result.is_null() && linitial_oid(result) != activeCreationNamespace {
            result = list_delete_first(result);
        }
    }

    result
}

/*
 * Fetch the active search path into a caller-allocated array of OIDs.
 * Returns the number of path entries.  (If this is more than sarray_len,
 * then the data didn't fit and is not all stored.)
 *
 * The returned list always includes the implicitly-prepended namespaces,
 * but never includes the temp namespace.  (This is suitable for existing
 * users, which would want to ignore the temp namespace anyway.)  This
 * definition allows us to not worry about initializing the temp namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_search_path_array(sarray: *mut Oid, sarray_len: c_int) -> c_int {
    let mut count: c_int = 0;
    let mut l: *mut ListCell;

    recomputeNamespacePath();

    foreach!(l, activeSearchPath, {
        let namespaceId: Oid = lfirst_oid(l);

        if namespaceId == myTempNamespace {
            continue; /* do not include temp namespace */
        }

        if count < sarray_len {
            *sarray.offset(count as isize) = namespaceId;
        }
        count += 1;
    });

    count
}

/*
 * Export the FooIsVisible functions as SQL-callable functions.
 *
 * Note: as of Postgres 8.4, these will silently return NULL if called on
 * a nonexistent object OID, rather than failing.  This is to avoid race
 * condition errors when a query that's scanning a catalog using an MVCC
 * snapshot uses one of these functions.  The underlying IsVisible functions
 * always use an up-to-date snapshot and so might see the object as already
 * gone when it's still visible to the transaction snapshot.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_table_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = RelationIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_type_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = TypeIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_function_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = FunctionIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_operator_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = OperatorIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_opclass_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = OpclassIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_opfamily_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = OpfamilyIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_collation_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = CollationIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_conversion_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = ConversionIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_statistics_obj_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = StatisticsObjIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ts_parser_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = TSParserIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ts_dict_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = TSDictionaryIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ts_template_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = TSTemplateIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ts_config_is_visible(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: bool;
    let mut is_missing: bool = false;

    result = TSConfigIsVisibleExt(oid, &raw mut is_missing);

    if is_missing {
        PG_RETURN_NULL!(fcinfo);
    }
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_my_temp_schema(fcinfo: FunctionCallInfo) -> Datum {
    ObjectIdGetDatum(myTempNamespace)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_is_other_temp_schema(fcinfo: FunctionCallInfo) -> Datum {
    let oid: Oid = PG_GETARG_OID(fcinfo, 0);

    BoolGetDatum(isOtherTempNamespace(oid))
}

unsafe extern "C" {
    /* utils/cache/lsyscache.rs */
    fn pg_rs_typname_nsp_oid(typname: *const c_char, typnamespace: Oid) -> Oid;
}
