/*-------------------------------------------------------------------------
 *
 * ts_cache.rs
 *	  Tsearch related object caches.
 *
 * Tsearch performance is very sensitive to performance of parsers,
 * dictionaries and mapping, so lookups should be cached as much
 * as possible.
 *
 * Once a backend has created a cache entry for a particular TS object OID,
 * the cache entry will exist for the life of the backend; hence it is
 * safe to hold onto a pointer to the cache entry while doing things that
 * might result in recognizing a cache invalidation.  Beware however that
 * subsidiary information might be deleted and reallocated somewhere else
 * if a cache inval and reval happens!	This does not look like it will be
 * a big problem as long as parser and dictionary methods do not attempt
 * any database access.
 *
 *
 * Copyright (c) 2006-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/ts_cache.rs
 *
 * Ported from ts_cache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(lookup_ts_parser_cache(_));
pg_check_decl!(lookup_ts_dictionary_cache(_));
pg_check_decl!(lookup_ts_config_cache(_));
pg_check_decl!(getTSCurrentConfig(_));
pg_check_decl!(check_default_text_search_config(_, _, _));
pg_check_decl!(assign_default_text_search_config(_, _));

/*
 * MAXTOKENTYPE/MAXDICTSPERTT are arbitrary limits on the workspace size
 * used in lookup_ts_config_cache().  We could avoid hardwiring a limit
 * by making the workspace dynamically enlargeable, but it seems unlikely
 * to be worth the trouble.
 */
const MAXTOKENTYPE: c_int = 256;
const MAXDICTSPERTT: c_int = 100;

static mut TSParserCacheHash: *mut HTAB = null_mut();
static mut lastUsedParser: *mut TSParserCacheEntry = null_mut();

static mut TSDictionaryCacheHash: *mut HTAB = null_mut();
static mut lastUsedDictionary: *mut TSDictionaryCacheEntry = null_mut();

static mut TSConfigCacheHash: *mut HTAB = null_mut();
static mut lastUsedConfig: *mut TSConfigCacheEntry = null_mut();

/*
 * GUC default_text_search_config, and a cache of the current config's OID
 */
#[unsafe(no_mangle)]
pub static mut TSCurrentConfig: *mut c_char = null_mut();

/* the variable has the type tsearch/ts_cache.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::TSCurrentConfig, &raw mut TSCurrentConfig];
    }
};

static mut TSCurrentConfigCache: Oid = InvalidOid;

/*
 * We use this syscache callback to detect when a visible change to a TS
 * catalog entry has been made, by either our own backend or another one.
 *
 * In principle we could just flush the specific cache entry that changed,
 * but given that TS configuration changes are probably infrequent, it
 * doesn't seem worth the trouble to determine that; we just flush all the
 * entries of the related hash table.
 *
 * We can use the same function for all TS caches by passing the hash
 * table address as the "arg".
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* cacheid and hashvalue are unused, as in the C */
unsafe extern "C" fn InvalidateTSCacheCallBack(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    let hash: *mut HTAB = DatumGetPointer(arg) as *mut HTAB;
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut TSAnyCacheEntry;

    hash_seq_init(status.as_mut_ptr(), hash);
    loop {
        entry = hash_seq_search(status.as_mut_ptr()) as *mut TSAnyCacheEntry;
        if entry.is_null() {
            break;
        }
        (*entry).isvalid = false;
    }

    /* Also invalidate the current-config cache if it's pg_ts_config */
    if hash == TSConfigCacheHash {
        TSCurrentConfigCache = InvalidOid;
    }
}

/*
 * Fetch parser cache entry
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_ts_parser_cache(prsId: Oid) -> *mut TSParserCacheEntry {
    pg_func!(lookup_ts_parser_cache);
    let mut entry: *mut TSParserCacheEntry;

    if TSParserCacheHash.is_null() {
        /* First time through: initialize the hash table */
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
        (*ctl.as_mut_ptr()).entrysize = size_of::<TSParserCacheEntry>();
        TSParserCacheHash = hash_create(
            c"Tsearch parser cache".as_ptr(),
            4,
            ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS,
        );
        /* Flush cache on pg_ts_parser changes */
        CacheRegisterSyscacheCallback(
            TSPARSEROID,
            Some(InvalidateTSCacheCallBack),
            PointerGetDatum(TSParserCacheHash),
        );

        /* Also make sure CacheMemoryContext exists */
        if CacheMemoryContext.is_null() {
            CreateCacheMemoryContext();
        }
    }

    /* Check single-entry cache */
    if !lastUsedParser.is_null() && (*lastUsedParser).prsId == prsId && (*lastUsedParser).isvalid {
        return lastUsedParser;
    }

    /* Try to look up an existing entry */
    entry = hash_search(
        TSParserCacheHash,
        &raw const prsId as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut TSParserCacheEntry;
    if entry.is_null() || !(*entry).isvalid {
        /*
         * If we didn't find one, we want to make one. But first look up the
         * object to be sure the OID is real.
         */
        let tp: HeapTuple;
        let prs: Form_pg_ts_parser;

        tp = SearchSysCache1(TSPARSEROID, ObjectIdGetDatum(prsId));
        if !HeapTupleIsValid(tp) {
            elog!(
                ERROR,
                "cache lookup failed for text search parser %u",
                prsId
            );
        }
        prs = GETSTRUCT(tp) as Form_pg_ts_parser;

        /*
         * Sanity checks
         */
        if !OidIsValid((*prs).prsstart) {
            elog!(ERROR, "text search parser %u has no prsstart method", prsId);
        }
        if !OidIsValid((*prs).prstoken) {
            elog!(ERROR, "text search parser %u has no prstoken method", prsId);
        }
        if !OidIsValid((*prs).prsend) {
            elog!(ERROR, "text search parser %u has no prsend method", prsId);
        }

        if entry.is_null() {
            let mut found: bool = false;

            /* Now make the cache entry */
            entry = hash_search(
                TSParserCacheHash,
                &raw const prsId as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as *mut TSParserCacheEntry;
            Assert!(!found); /* it wasn't there a moment ago */
        }

        MemSet(entry, 0, size_of::<TSParserCacheEntry>());
        (*entry).prsId = prsId;
        (*entry).startOid = (*prs).prsstart;
        (*entry).tokenOid = (*prs).prstoken;
        (*entry).endOid = (*prs).prsend;
        (*entry).headlineOid = (*prs).prsheadline;
        (*entry).lextypeOid = (*prs).prslextype;

        ReleaseSysCache(tp);

        fmgr_info_cxt(
            (*entry).startOid,
            &raw mut (*entry).prsstart,
            CacheMemoryContext,
        );
        fmgr_info_cxt(
            (*entry).tokenOid,
            &raw mut (*entry).prstoken,
            CacheMemoryContext,
        );
        fmgr_info_cxt(
            (*entry).endOid,
            &raw mut (*entry).prsend,
            CacheMemoryContext,
        );
        if OidIsValid((*entry).headlineOid) {
            fmgr_info_cxt(
                (*entry).headlineOid,
                &raw mut (*entry).prsheadline,
                CacheMemoryContext,
            );
        }

        (*entry).isvalid = true;
    }

    lastUsedParser = entry;

    entry
}

/*
 * Fetch dictionary cache entry
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_ts_dictionary_cache(dictId: Oid) -> *mut TSDictionaryCacheEntry {
    pg_func!(lookup_ts_dictionary_cache);
    let mut entry: *mut TSDictionaryCacheEntry;

    if TSDictionaryCacheHash.is_null() {
        /* First time through: initialize the hash table */
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
        (*ctl.as_mut_ptr()).entrysize = size_of::<TSDictionaryCacheEntry>();
        TSDictionaryCacheHash = hash_create(
            c"Tsearch dictionary cache".as_ptr(),
            8,
            ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS,
        );
        /* Flush cache on pg_ts_dict and pg_ts_template changes */
        CacheRegisterSyscacheCallback(
            TSDICTOID,
            Some(InvalidateTSCacheCallBack),
            PointerGetDatum(TSDictionaryCacheHash),
        );
        CacheRegisterSyscacheCallback(
            TSTEMPLATEOID,
            Some(InvalidateTSCacheCallBack),
            PointerGetDatum(TSDictionaryCacheHash),
        );

        /* Also make sure CacheMemoryContext exists */
        if CacheMemoryContext.is_null() {
            CreateCacheMemoryContext();
        }
    }

    /* Check single-entry cache */
    if !lastUsedDictionary.is_null()
        && (*lastUsedDictionary).dictId == dictId
        && (*lastUsedDictionary).isvalid
    {
        return lastUsedDictionary;
    }

    /* Try to look up an existing entry */
    entry = hash_search(
        TSDictionaryCacheHash,
        &raw const dictId as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut TSDictionaryCacheEntry;
    if entry.is_null() || !(*entry).isvalid {
        /*
         * If we didn't find one, we want to make one. But first look up the
         * object to be sure the OID is real.
         */
        let tpdict: HeapTuple;
        let tptmpl: HeapTuple;
        let dict: Form_pg_ts_dict;
        let template: Form_pg_ts_template;
        let mut saveCtx: MemoryContext;

        tpdict = SearchSysCache1(TSDICTOID, ObjectIdGetDatum(dictId));
        if !HeapTupleIsValid(tpdict) {
            elog!(
                ERROR,
                "cache lookup failed for text search dictionary %u",
                dictId
            );
        }
        dict = GETSTRUCT(tpdict) as Form_pg_ts_dict;

        /*
         * Sanity checks
         */
        if !OidIsValid((*dict).dicttemplate) {
            elog!(ERROR, "text search dictionary %u has no template", dictId);
        }

        /*
         * Retrieve dictionary's template
         */
        tptmpl = SearchSysCache1(TSTEMPLATEOID, ObjectIdGetDatum((*dict).dicttemplate));
        if !HeapTupleIsValid(tptmpl) {
            elog!(
                ERROR,
                "cache lookup failed for text search template %u",
                (*dict).dicttemplate
            );
        }
        template = GETSTRUCT(tptmpl) as Form_pg_ts_template;

        /*
         * Sanity checks
         */
        if !OidIsValid((*template).tmpllexize) {
            elog!(
                ERROR,
                "text search template %u has no lexize method",
                (*template).tmpllexize
            );
        }

        /*
         * OK, create or clear out the hashtable entry
         */
        if entry.is_null() {
            let mut found: bool = false;

            entry = hash_search(
                TSDictionaryCacheHash,
                &raw const dictId as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as *mut TSDictionaryCacheEntry;
            Assert!(!found); /* it wasn't there a moment ago */

            memset(entry as *mut c_void, 0, size_of::<TSDictionaryCacheEntry>());
            (*entry).dictId = dictId;
            saveCtx = null_mut();
        } else {
            saveCtx = (*entry).dictCtx; /* could be NULL if we failed before */
            memset(entry as *mut c_void, 0, size_of::<TSDictionaryCacheEntry>());
            (*entry).dictId = dictId;
            (*entry).dictCtx = saveCtx;
        }

        /*
         * Create or clear the entry's private memory context
         */
        if saveCtx.is_null() {
            saveCtx = AllocSetContextCreate(
                CacheMemoryContext,
                c"TS dictionary",
                /* ALLOCSET_SMALL_SIZES */
                ALLOCSET_SMALL_MINSIZE as Size,
                ALLOCSET_SMALL_INITSIZE as Size,
                ALLOCSET_SMALL_MAXSIZE as Size,
            );
            (*entry).dictCtx = saveCtx;
            MemoryContextCopyAndSetIdentifier(saveCtx, NameStr(&raw const (*dict).dictname));
        } else {
            /* Don't let context's ident pointer dangle while we reset it */
            MemoryContextSetIdentifier(saveCtx, null_mut());
            MemoryContextReset(saveCtx);
            MemoryContextCopyAndSetIdentifier(saveCtx, NameStr(&raw const (*dict).dictname));
        }

        (*entry).lexizeOid = (*template).tmpllexize;

        if OidIsValid((*template).tmplinit) {
            let dictoptions: *mut List;
            let opt: Datum;
            let mut isnull: bool = false;
            let oldcontext: MemoryContext;

            /*
             * Init method runs in dictionary's private memory context, and we
             * make sure the options are stored there too.  This typically
             * results in a small amount of memory leakage, but it's not worth
             * complicating the API for tmplinit functions to avoid it.
             */
            oldcontext = MemoryContextSwitchTo((*entry).dictCtx);

            opt = SysCacheGetAttr(
                TSDICTOID,
                tpdict,
                Anum_pg_ts_dict_dictinitoption as AttrNumber,
                &raw mut isnull,
            );
            if isnull {
                dictoptions = NIL;
            } else {
                dictoptions = deserialize_deflist(opt);
            }

            (*entry).dictData = DatumGetPointer(OidFunctionCall1(
                (*template).tmplinit,
                PointerGetDatum(dictoptions),
            ));

            MemoryContextSwitchTo(oldcontext);
        }

        ReleaseSysCache(tptmpl);
        ReleaseSysCache(tpdict);

        fmgr_info_cxt(
            (*entry).lexizeOid,
            &raw mut (*entry).lexize,
            (*entry).dictCtx,
        );

        (*entry).isvalid = true;
    }

    lastUsedDictionary = entry;

    entry
}

/*
 * Initialize config cache and prepare callbacks.  This is split out of
 * lookup_ts_config_cache because we need to activate the callback before
 * caching TSCurrentConfigCache, too.
 */
unsafe fn init_ts_config_cache() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<TSConfigCacheEntry>();
    TSConfigCacheHash = hash_create(
        c"Tsearch configuration cache".as_ptr(),
        16,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );
    /* Flush cache on pg_ts_config and pg_ts_config_map changes */
    CacheRegisterSyscacheCallback(
        TSCONFIGOID,
        Some(InvalidateTSCacheCallBack),
        PointerGetDatum(TSConfigCacheHash),
    );
    CacheRegisterSyscacheCallback(
        TSCONFIGMAP,
        Some(InvalidateTSCacheCallBack),
        PointerGetDatum(TSConfigCacheHash),
    );

    /* Also make sure CacheMemoryContext exists */
    if CacheMemoryContext.is_null() {
        CreateCacheMemoryContext();
    }
}

/*
 * Fetch configuration cache entry
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_ts_config_cache(cfgId: Oid) -> *mut TSConfigCacheEntry {
    pg_func!(lookup_ts_config_cache);
    let mut entry: *mut TSConfigCacheEntry;

    if TSConfigCacheHash.is_null() {
        /* First time through: initialize the hash table */
        init_ts_config_cache();
    }

    /* Check single-entry cache */
    if !lastUsedConfig.is_null() && (*lastUsedConfig).cfgId == cfgId && (*lastUsedConfig).isvalid {
        return lastUsedConfig;
    }

    /* Try to look up an existing entry */
    entry = hash_search(
        TSConfigCacheHash,
        &raw const cfgId as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut TSConfigCacheEntry;
    if entry.is_null() || !(*entry).isvalid {
        /*
         * If we didn't find one, we want to make one. But first look up the
         * object to be sure the OID is real.
         */
        let tp: HeapTuple;
        let cfg: Form_pg_ts_config;
        let maprel: Relation;
        let mapidx: Relation;
        let mut mapskey = MaybeUninit::<ScanKeyData>::uninit();
        let mapscan: SysScanDesc;
        let mut maptup: HeapTuple;
        let mut maplists = MaybeUninit::<[ListDictionary; (MAXTOKENTYPE + 1) as usize]>::uninit();
        let mut mapdicts = MaybeUninit::<[Oid; MAXDICTSPERTT as usize]>::uninit();
        let mut maxtokentype: c_int;
        let mut ndicts: c_int;
        let mut i: c_int;

        /* maplists[n] and mapdicts[n], as pointers into the arrays */
        let maplists_p: *mut ListDictionary = (&raw mut maplists).cast::<ListDictionary>();
        let mapdicts_p: *mut Oid = (&raw mut mapdicts).cast::<Oid>();

        tp = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum(cfgId));
        if !HeapTupleIsValid(tp) {
            elog!(
                ERROR,
                "cache lookup failed for text search configuration %u",
                cfgId
            );
        }
        cfg = GETSTRUCT(tp) as Form_pg_ts_config;

        /*
         * Sanity checks
         */
        if !OidIsValid((*cfg).cfgparser) {
            elog!(ERROR, "text search configuration %u has no parser", cfgId);
        }

        if entry.is_null() {
            let mut found: bool = false;

            /* Now make the cache entry */
            entry = hash_search(
                TSConfigCacheHash,
                &raw const cfgId as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as *mut TSConfigCacheEntry;
            Assert!(!found); /* it wasn't there a moment ago */
        } else {
            /* Cleanup old contents */
            if !(*entry).map.is_null() {
                i = 0;
                while i < (*entry).lenmap {
                    if !(*(*entry).map.add(i as usize)).dictIds.is_null() {
                        pfree((*(*entry).map.add(i as usize)).dictIds as *mut c_void);
                    }
                    i += 1;
                }
                pfree((*entry).map as *mut c_void);
            }
        }

        MemSet(entry, 0, size_of::<TSConfigCacheEntry>());
        (*entry).cfgId = cfgId;
        (*entry).prsId = (*cfg).cfgparser;

        ReleaseSysCache(tp);

        /*
         * Scan pg_ts_config_map to gather dictionary list for each token type
         *
         * Because the index is on (mapcfg, maptokentype, mapseqno), we will
         * see the entries in maptokentype order, and in mapseqno order for
         * each token type, even though we didn't explicitly ask for that.
         */
        MemSet(
            maplists.as_mut_ptr(),
            0,
            size_of::<[ListDictionary; (MAXTOKENTYPE + 1) as usize]>(),
        );
        maxtokentype = 0;
        ndicts = 0;

        ScanKeyInit(
            mapskey.as_mut_ptr(),
            Anum_pg_ts_config_map_mapcfg as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(cfgId),
        );

        maprel = table_open(TSConfigMapRelationId as Oid, AccessShareLock as LOCKMODE);
        mapidx = index_open(TSConfigMapIndexId as Oid, AccessShareLock as LOCKMODE);
        mapscan = systable_beginscan_ordered(maprel, mapidx, null_mut(), 1, mapskey.as_mut_ptr());

        loop {
            maptup = systable_getnext_ordered(mapscan, ForwardScanDirection);
            if maptup.is_null() {
                break;
            }
            let cfgmap: Form_pg_ts_config_map = GETSTRUCT(maptup) as Form_pg_ts_config_map;
            let toktype: c_int = (*cfgmap).maptokentype;

            if toktype <= 0 || toktype > MAXTOKENTYPE {
                elog!(ERROR, "maptokentype value %d is out of range", toktype);
            }
            if toktype < maxtokentype {
                elog!(ERROR, "maptokentype entries are out of order");
            }
            if toktype > maxtokentype {
                /* starting a new token type, but first save the prior data */
                if ndicts > 0 {
                    (*maplists_p.add(maxtokentype as usize)).len = ndicts;
                    (*maplists_p.add(maxtokentype as usize)).dictIds = MemoryContextAlloc(
                        CacheMemoryContext,
                        size_of::<Oid>().wrapping_mul(ndicts as Size),
                    )
                        as *mut Oid;
                    memcpy(
                        (*maplists_p.add(maxtokentype as usize)).dictIds as *mut c_void,
                        mapdicts_p as *const c_void,
                        size_of::<Oid>().wrapping_mul(ndicts as Size),
                    );
                }
                maxtokentype = toktype;
                *mapdicts_p.add(0) = (*cfgmap).mapdict;
                ndicts = 1;
            } else {
                /* continuing data for current token type */
                if ndicts >= MAXDICTSPERTT {
                    elog!(
                        ERROR,
                        "too many pg_ts_config_map entries for one token type"
                    );
                }
                *mapdicts_p.add(ndicts as usize) = (*cfgmap).mapdict;
                ndicts += 1;
            }
        }

        systable_endscan_ordered(mapscan);
        index_close(mapidx, AccessShareLock as LOCKMODE);
        table_close(maprel, AccessShareLock as LOCKMODE);

        if ndicts > 0 {
            /* save the last token type's dictionaries */
            (*maplists_p.add(maxtokentype as usize)).len = ndicts;
            (*maplists_p.add(maxtokentype as usize)).dictIds = MemoryContextAlloc(
                CacheMemoryContext,
                size_of::<Oid>().wrapping_mul(ndicts as Size),
            ) as *mut Oid;
            memcpy(
                (*maplists_p.add(maxtokentype as usize)).dictIds as *mut c_void,
                mapdicts_p as *const c_void,
                size_of::<Oid>().wrapping_mul(ndicts as Size),
            );
            /* and save the overall map */
            (*entry).lenmap = maxtokentype + 1;
            (*entry).map = MemoryContextAlloc(
                CacheMemoryContext,
                size_of::<ListDictionary>().wrapping_mul((*entry).lenmap as Size),
            ) as *mut ListDictionary;
            memcpy(
                (*entry).map as *mut c_void,
                maplists_p as *const c_void,
                size_of::<ListDictionary>().wrapping_mul((*entry).lenmap as Size),
            );
        }

        (*entry).isvalid = true;
    }

    lastUsedConfig = entry;

    entry
}

/*---------------------------------------------------
 * GUC variable "default_text_search_config"
 *---------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getTSCurrentConfig(emitError: bool) -> Oid {
    pg_func!(getTSCurrentConfig);
    let namelist: *mut List;

    /* if we have a cached value, return it */
    if OidIsValid(TSCurrentConfigCache) {
        return TSCurrentConfigCache;
    }

    /* fail if GUC hasn't been set up yet */
    if TSCurrentConfig.is_null() || *TSCurrentConfig == b'\0' as c_char {
        if emitError {
            elog!(ERROR, "text search configuration isn't set");
        } else {
            return InvalidOid;
        }
    }

    if TSConfigCacheHash.is_null() {
        /* First time through: initialize the tsconfig inval callback */
        init_ts_config_cache();
    }

    /* Look up the config */
    if emitError {
        namelist = stringToQualifiedNameList(TSCurrentConfig, null_mut());
        TSCurrentConfigCache = get_ts_config_oid(namelist, false);
    } else {
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };

        namelist = stringToQualifiedNameList(TSCurrentConfig, &raw mut escontext as *mut Node);
        if namelist != NIL {
            TSCurrentConfigCache = get_ts_config_oid(namelist, true);
        } else {
            TSCurrentConfigCache = InvalidOid; /* bad name list syntax */
        }
    }

    TSCurrentConfigCache
}

/* GUC check_hook for default_text_search_config */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* extra is unused, as in the C */
pub unsafe extern "C" fn check_default_text_search_config(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_default_text_search_config);

    /*
     * If we aren't inside a transaction, or connected to a database, we
     * cannot do the catalog accesses necessary to verify the config name.
     * Must accept it on faith.
     */
    if IsTransactionState() && MyDatabaseId != InvalidOid {
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };
        let namelist: *mut List;
        let cfgId: Oid;
        let tuple: HeapTuple;
        let cfg: Form_pg_ts_config;
        let buf: *mut c_char;

        namelist = stringToQualifiedNameList(*newval, &raw mut escontext as *mut Node);
        if namelist != NIL {
            cfgId = get_ts_config_oid(namelist, true);
        } else {
            cfgId = InvalidOid; /* bad name list syntax */
        }

        /*
         * When source == PGC_S_TEST, don't throw a hard error for a
         * nonexistent configuration, only a NOTICE.  See comments in guc.h.
         */
        if !OidIsValid(cfgId) {
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("text search configuration \"%s\" does not exist", *newval)
                );
                return true;
            } else {
                return false;
            }
        }

        /*
         * Modify the actually stored value to be fully qualified, to ensure
         * later changes of search_path don't affect it.
         */
        tuple = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum(cfgId));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for text search configuration %u",
                cfgId
            );
        }
        cfg = GETSTRUCT(tuple) as Form_pg_ts_config;

        buf = quote_qualified_identifier(
            get_namespace_name((*cfg).cfgnamespace),
            NameStr(&raw const (*cfg).cfgname),
        );

        ReleaseSysCache(tuple);

        /* GUC wants it guc_malloc'd not palloc'd */
        guc_free(*newval as *mut c_void);
        *newval = guc_strdup(LOG, buf);
        pfree(buf as *mut c_void);
        if (*newval).is_null() {
            return false;
        }
    }

    true
}

/* GUC assign_hook for default_text_search_config */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* the arguments are unused, as in the C */
pub unsafe extern "C" fn assign_default_text_search_config(
    newval: *const c_char,
    extra: *mut c_void,
) {
    /* Just reset the cache to force a lookup on first use */
    TSCurrentConfigCache = InvalidOid;
}
