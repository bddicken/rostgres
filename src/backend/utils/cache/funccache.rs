/*-------------------------------------------------------------------------
 *
 * funccache.rs
 *	  Function cache management.
 *
 * funccache.c manages a cache of function execution data.  The cache
 * is used by SQL-language and PL/pgSQL functions, and could be used by
 * other function languages.  Each cache entry is specific to the execution
 * of a particular function (identified by OID) with specific input data
 * types; so a polymorphic function could have many associated cache entries.
 * Trigger functions similarly have a cache entry per trigger.  These rules
 * allow the cached data to be specific to the particular data types the
 * function call will be dealing with.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/funccache.rs
 *
 * Ported from funccache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset};
use pg_sys::*;

pg_check_decl!(cfunc_resolve_polymorphic_argtypes(_, _, _, _, _, _));
pg_check_decl!(cached_function_compile(_, _, _, _, _, _, _));

/*
 * Hash table for cached functions
 */
static mut cfunc_hashtable: *mut HTAB = null_mut();

#[repr(C)]
struct CachedFunctionHashEntry {
    key: CachedFunctionHashKey,    /* hash key, must be first */
    function: *mut CachedFunction, /* points to data of language-specific size */
}

/*
 * The C's layouts: sizeof and offsetof from the C compiler.  The hash and
 * match functions below hash and compare the key's bytes up to
 * callResultType, padding included, so the header's layout is asserted too.
 */
const _: () = assert!(size_of::<CachedFunctionHashKey>() == 440);
const _: () = assert!(offset_of!(CachedFunctionHashKey, funcOid) == 0);
const _: () = assert!(offset_of!(CachedFunctionHashKey, isTrigger) == 4);
const _: () = assert!(offset_of!(CachedFunctionHashKey, isEventTrigger) == 5);
const _: () = assert!(offset_of!(CachedFunctionHashKey, cacheEntrySize) == 8);
const _: () = assert!(offset_of!(CachedFunctionHashKey, trigOid) == 16);
const _: () = assert!(offset_of!(CachedFunctionHashKey, inputCollation) == 20);
const _: () = assert!(offset_of!(CachedFunctionHashKey, nargs) == 24);
const _: () = assert!(offset_of!(CachedFunctionHashKey, callResultType) == 32);
const _: () = assert!(offset_of!(CachedFunctionHashKey, argtypes) == 40);
const _: () = assert!(size_of::<CachedFunctionHashEntry>() == 448);
const _: () = assert!(offset_of!(CachedFunctionHashEntry, key) == 0);
const _: () = assert!(offset_of!(CachedFunctionHashEntry, function) == 440);

const FUNCS_PER_USER: c_int = 128; /* initial table size */

/*
 * Initialize the hash table on first use.
 *
 * The hash table will be in TopMemoryContext regardless of caller's context.
 */
unsafe fn cfunc_hashtable_init() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    /* don't allow double-initialization */
    Assert!(cfunc_hashtable.is_null());

    (*ctl.as_mut_ptr()).keysize = size_of::<CachedFunctionHashKey>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<CachedFunctionHashEntry>();
    (*ctl.as_mut_ptr()).hash = Some(cfunc_hash);
    (*ctl.as_mut_ptr()).match_ = Some(cfunc_match);
    cfunc_hashtable = hash_create(
        c"Cached function hash".as_ptr(),
        FUNCS_PER_USER as int64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_FUNCTION | HASH_COMPARE,
    );
}

/*
 * cfunc_hash: hash function for cfunc hash table
 *
 * We need special hash and match functions to deal with the optional
 * presence of a TupleDesc in the hash keys.  As long as we have to do
 * that, we might as well also be smart about not comparing unused
 * elements of the argtypes arrays.
 *
 * A static function, but installed in the hash table as a C function
 * pointer (HashValueFunc), so it has the C ABI.
 */
#[allow(unused_variables)] /* keysize is used only in an Assert */
unsafe extern "C" fn cfunc_hash(key: *const c_void, keysize: Size) -> uint32 {
    let k: *const CachedFunctionHashKey = key as *const CachedFunctionHashKey;
    let mut h: uint32;

    Assert!(keysize == size_of::<CachedFunctionHashKey>());
    /* Hash all the fixed fields except callResultType */
    h = DatumGetUInt32(hash_any(
        k as *const c_uchar,
        offset_of!(CachedFunctionHashKey, callResultType) as c_int,
    ));
    /* Incorporate input argument types */
    if (*k).nargs > 0 {
        h = hash_combine(
            h,
            DatumGetUInt32(hash_any(
                (&raw const (*k).argtypes) as *const c_uchar,
                ((*k).nargs as Size).wrapping_mul(size_of::<Oid>()) as c_int,
            )),
        );
    }
    /* Incorporate callResultType if present */
    if !(*k).callResultType.is_null() {
        h = hash_combine(h, hashRowType((*k).callResultType));
    }
    h
}

/*
 * cfunc_match: match function to use with cfunc_hash
 *
 * A static function, but installed in the hash table as a C function
 * pointer (HashCompareFunc), so it has the C ABI.
 */
#[allow(unused_variables)] /* keysize is used only in an Assert */
unsafe extern "C" fn cfunc_match(key1: *const c_void, key2: *const c_void, keysize: Size) -> c_int {
    let k1: *const CachedFunctionHashKey = key1 as *const CachedFunctionHashKey;
    let k2: *const CachedFunctionHashKey = key2 as *const CachedFunctionHashKey;

    Assert!(keysize == size_of::<CachedFunctionHashKey>());
    /* Compare all the fixed fields except callResultType */
    if memcmp(
        k1 as *const c_void,
        k2 as *const c_void,
        offset_of!(CachedFunctionHashKey, callResultType),
    ) != 0
    {
        return 1; /* not equal */
    }
    /* Compare input argument types (we just verified that nargs matches) */
    if (*k1).nargs > 0
        && memcmp(
            (&raw const (*k1).argtypes) as *const c_void,
            (&raw const (*k2).argtypes) as *const c_void,
            ((*k1).nargs as Size).wrapping_mul(size_of::<Oid>()),
        ) != 0
    {
        return 1; /* not equal */
    }
    /* Compare callResultType */
    if !(*k1).callResultType.is_null() {
        if !(*k2).callResultType.is_null() {
            if !equalRowTypes((*k1).callResultType, (*k2).callResultType) {
                return 1; /* not equal */
            }
        } else {
            return 1; /* not equal */
        }
    } else if !(*k2).callResultType.is_null() {
        return 1; /* not equal */
    }
    0 /* equal */
}

/*
 * Look up the CachedFunction for the given hash key.
 * Returns NULL if not present.
 */
unsafe fn cfunc_hashtable_lookup(func_key: *mut CachedFunctionHashKey) -> *mut CachedFunction {
    let hentry: *mut CachedFunctionHashEntry;

    if cfunc_hashtable.is_null() {
        return null_mut();
    }

    hentry = hash_search(
        cfunc_hashtable,
        func_key as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut CachedFunctionHashEntry;
    if !hentry.is_null() {
        (*hentry).function
    } else {
        null_mut()
    }
}

/*
 * Insert a hash table entry.
 */
unsafe fn cfunc_hashtable_insert(
    function: *mut CachedFunction,
    func_key: *mut CachedFunctionHashKey,
) {
    pg_func!(cfunc_hashtable_insert);
    let hentry: *mut CachedFunctionHashEntry;
    let mut found: bool = false;

    if cfunc_hashtable.is_null() {
        cfunc_hashtable_init();
    }

    hentry = hash_search(
        cfunc_hashtable,
        func_key as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut CachedFunctionHashEntry;
    if found {
        elog!(WARNING, "trying to insert a function that already exists");
    }

    /*
     * If there's a callResultType, copy it into TopMemoryContext.  If we're
     * unlucky enough for that to fail, leave the entry with null
     * callResultType, which will probably never match anything.
     */
    if !(*func_key).callResultType.is_null() {
        let oldcontext: MemoryContext = MemoryContextSwitchTo(TopMemoryContext);

        (*hentry).key.callResultType = null_mut();
        (*hentry).key.callResultType = CreateTupleDescCopy((*func_key).callResultType);
        MemoryContextSwitchTo(oldcontext);
    }

    (*hentry).function = function;

    /* Set back-link from function to hashtable key */
    (*function).fn_hashkey = &raw mut (*hentry).key;
}

/*
 * Delete a hash table entry.
 */
unsafe fn cfunc_hashtable_delete(function: *mut CachedFunction) {
    pg_func!(cfunc_hashtable_delete);
    let hentry: *mut CachedFunctionHashEntry;
    let tupdesc: TupleDesc;

    /* do nothing if not in table */
    if (*function).fn_hashkey.is_null() {
        return;
    }

    /*
     * We need to free the callResultType if present, which is slightly tricky
     * because it has to be valid during the hashtable search.  Fortunately,
     * because we have the hashkey back-link, we can grab that pointer before
     * deleting the hashtable entry.
     */
    tupdesc = (*(*function).fn_hashkey).callResultType;

    hentry = hash_search(
        cfunc_hashtable,
        (*function).fn_hashkey as *const c_void,
        HASH_REMOVE,
        null_mut(),
    ) as *mut CachedFunctionHashEntry;
    if hentry.is_null() {
        elog!(WARNING, "trying to delete function that does not exist");
    }

    /* Remove back link, which no longer points to allocated storage */
    (*function).fn_hashkey = null_mut();

    /* Release the callResultType if present */
    if !tupdesc.is_null() {
        FreeTupleDesc(tupdesc);
    }
}

/*
 * Compute the hashkey for a given function invocation
 *
 * The hashkey is returned into the caller-provided storage at *hashkey.
 * Note however that if a callResultType is incorporated, we've not done
 * anything about copying that.
 *
 * See comments for cached_function_compile() about how much of *fcinfo
 * we're allowed to consider when forValidator is true.
 */
unsafe fn compute_function_hashkey(
    fcinfo: FunctionCallInfo,
    procStruct: Form_pg_proc,
    hashkey: *mut CachedFunctionHashKey,
    cacheEntrySize: Size,
    includeResultType: bool,
    forValidator: bool,
) {
    pg_func!(compute_function_hashkey);

    /* Make sure pad bytes within fixed part of the struct are zero */
    memset(
        hashkey as *mut c_void,
        0,
        offset_of!(CachedFunctionHashKey, argtypes),
    );

    /* get function OID */
    (*hashkey).funcOid = (*(*fcinfo).flinfo).fn_oid;

    /* get call context */
    (*hashkey).isTrigger = CALLED_AS_TRIGGER(fcinfo);
    (*hashkey).isEventTrigger = CALLED_AS_EVENT_TRIGGER(fcinfo);

    /* record cacheEntrySize so multiple languages can share hash table */
    (*hashkey).cacheEntrySize = cacheEntrySize;

    /*
     * If DML trigger, include trigger's OID in the hash, so that each trigger
     * usage gets a different hash entry, allowing for e.g. different relation
     * rowtypes or transition table names.  In validation mode we do not know
     * what relation or transition table names are intended to be used, so we
     * leave trigOid zero; the hash entry built in this case will never be
     * used for any actual calls.
     *
     * We don't currently need to distinguish different event trigger usages
     * in the same way, since the special parameter variables don't vary in
     * type in that case.
     */
    if (*hashkey).isTrigger && !forValidator {
        let trigdata: *mut TriggerData = (*fcinfo).context as *mut TriggerData;

        (*hashkey).trigOid = (*(*trigdata).tg_trigger).tgoid;
    }

    /* get input collation, if known */
    (*hashkey).inputCollation = (*fcinfo).fncollation;

    /*
     * We include only input arguments in the hash key, since output argument
     * types can be deduced from those, and it would require extra cycles to
     * include the output arguments.  But we have to resolve any polymorphic
     * argument types to the real types for the call.
     */
    if (*procStruct).pronargs > 0 {
        /*
         * Protect against overrun of fixed-size hashkey->argtypes array. This
         * also protects later code in places such as PL/pgSQL. Ordinarily the
         * parser would have checked this long since, but it's possible that
         * we are looking at a pg_proc entry that was made by a server
         * executable with a different value of FUNC_MAX_ARGS.
         */
        if (*procStruct).pronargs as c_int > FUNC_MAX_ARGS {
            ereport!(
                ERROR,
                errcode(ERRCODE_TOO_MANY_ARGUMENTS),
                errmsg_plural!(
                    "cannot pass more than %d argument to a function",
                    "cannot pass more than %d arguments to a function",
                    FUNC_MAX_ARGS as c_ulong,
                    FUNC_MAX_ARGS
                )
            );
        }
        (*hashkey).nargs = (*procStruct).pronargs as c_int;
        memcpy(
            (&raw mut (*hashkey).argtypes) as *mut c_void,
            (&raw const (*procStruct).proargtypes.values) as *const c_void,
            ((*procStruct).pronargs as Size).wrapping_mul(size_of::<Oid>()),
        );
        cfunc_resolve_polymorphic_argtypes(
            (*procStruct).pronargs as c_int,
            (&raw mut (*hashkey).argtypes).cast::<Oid>(),
            null_mut(), /* all args are inputs */
            (*(*fcinfo).flinfo).fn_expr,
            forValidator,
            NameStr(&raw const (*procStruct).proname),
        );
    }

    /*
     * While regular OUT arguments are sufficiently represented by the
     * resolved input arguments, a function returning composite has additional
     * variability: ALTER TABLE/ALTER TYPE could affect what it returns. Also,
     * a function returning RECORD may depend on a column definition list to
     * determine its output rowtype.  If the caller needs the exact result
     * type to be part of the hash lookup key, we must run
     * get_call_result_type() to find that out.  However, in validation mode
     * the supplied fcinfo will likely not be complete enough for that to
     * work, so leave callResultType unfilled (implying that the resulting
     * hash entry will never match any actual calls for such functions).
     */
    if includeResultType && !forValidator {
        let mut resultTypeId: Oid = InvalidOid;
        let mut tupdesc: TupleDesc = null_mut();

        match get_call_result_type(fcinfo, &raw mut resultTypeId, &raw mut tupdesc) {
            TYPEFUNC_COMPOSITE | TYPEFUNC_COMPOSITE_DOMAIN => {
                (*hashkey).callResultType = tupdesc;
            }
            _ => { /* scalar result, or indeterminate rowtype */ }
        }
    }
}

/*
 * This is the same as the standard resolve_polymorphic_argtypes() function,
 * except that:
 * 1. We go ahead and report the error if we can't resolve the types.
 * 2. We treat RECORD-type input arguments (not output arguments) as if
 *    they were polymorphic, replacing their types with the actual input
 *    types if we can determine those.  This allows us to create a separate
 *    function cache entry for each named composite type passed to such an
 *    argument.
 * 3. In validation mode, we have no inputs to look at, so assume that
 *    polymorphic arguments are integer, integer-array or integer-range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cfunc_resolve_polymorphic_argtypes(
    numargs: c_int,
    argtypes: *mut Oid,
    argmodes: *mut c_char,
    call_expr: *mut Node,
    forValidator: bool,
    proname: *const c_char,
) {
    pg_func!(cfunc_resolve_polymorphic_argtypes);
    let mut i: c_int;

    if !forValidator {
        let mut inargno: c_int;

        /* normal case, pass to standard routine */
        if !resolve_polymorphic_argtypes(numargs, argtypes, argmodes, call_expr) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "could not determine actual argument type for polymorphic function \"%s\"",
                    proname
                )
            );
        }
        /* also, treat RECORD inputs (but not outputs) as polymorphic */
        inargno = 0;
        i = 0;
        while i < numargs {
            let argmode: c_char = if !argmodes.is_null() {
                *argmodes.add(i as usize)
            } else {
                PROARGMODE_IN as c_char
            };

            if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                i += 1;
                continue;
            }
            if *argtypes.add(i as usize) == RECORDOID as Oid
                || *argtypes.add(i as usize) == RECORDARRAYOID as Oid
            {
                let resolvedtype: Oid = get_call_expr_argtype(call_expr, inargno);

                if OidIsValid(resolvedtype) {
                    *argtypes.add(i as usize) = resolvedtype;
                }
            }
            inargno += 1;
            i += 1;
        }
    } else {
        /* special validation case (no need to do anything for RECORD) */
        i = 0;
        while i < numargs {
            match *argtypes.add(i as usize) {
                t if t == ANYELEMENTOID as Oid
                    || t == ANYNONARRAYOID as Oid
                    || t == ANYENUMOID as Oid /* XXX dubious */
                    || t == ANYCOMPATIBLEOID as Oid
                    || t == ANYCOMPATIBLENONARRAYOID as Oid =>
                {
                    *argtypes.add(i as usize) = INT4OID as Oid;
                }
                t if t == ANYARRAYOID as Oid || t == ANYCOMPATIBLEARRAYOID as Oid => {
                    *argtypes.add(i as usize) = INT4ARRAYOID as Oid;
                }
                t if t == ANYRANGEOID as Oid || t == ANYCOMPATIBLERANGEOID as Oid => {
                    *argtypes.add(i as usize) = INT4RANGEOID as Oid;
                }
                t if t == ANYMULTIRANGEOID as Oid || t == ANYCOMPATIBLEMULTIRANGEOID as Oid => {
                    *argtypes.add(i as usize) = INT4MULTIRANGEOID as Oid;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/*
 * delete_function - clean up as much as possible of a stale function cache
 *
 * We can't release the CachedFunction struct itself, because of the
 * possibility that there are fn_extra pointers to it.  We can release
 * the subsidiary storage, but only if there are no active evaluations
 * in progress.  Otherwise we'll just leak that storage.  Since the
 * case would only occur if a pg_proc update is detected during a nested
 * recursive call on the function, a leak seems acceptable.
 *
 * Note that this can be called more than once if there are multiple fn_extra
 * pointers to the same function cache.  Hence be careful not to do things
 * twice.
 */
unsafe fn delete_function(func: *mut CachedFunction) {
    /* remove function from hash table (might be done already) */
    cfunc_hashtable_delete(func);

    /* release the function's storage if safe and not done already */
    if (*func).use_count == 0 && (*func).dcallback.is_some() {
        (*func).dcallback.unwrap_unchecked()(func);
        (*func).dcallback = None;
    }
}

/*
 * Compile a cached function, if no existing cache entry is suitable.
 *
 * fcinfo is the current call information.
 *
 * function should be NULL or the result of a previous call of
 * cached_function_compile() for the same fcinfo.  The caller will
 * typically save the result in fcinfo->flinfo->fn_extra, or in a
 * field of a struct pointed to by fn_extra, to re-use in later
 * calls within the same query.
 *
 * ccallback and dcallback are function-language-specific callbacks to
 * compile and delete a cached function entry.  dcallback can be NULL
 * if there's nothing for it to do.
 *
 * cacheEntrySize is the function-language-specific size of the cache entry
 * (which embeds a CachedFunction struct and typically has many more fields
 * after that).
 *
 * If includeResultType is true and the function returns composite,
 * include the actual result descriptor in the cache lookup key.
 *
 * If forValidator is true, we're only compiling for validation purposes,
 * and so some checks are skipped.  In this case the passed fcinfo need
 * only provide the function OID and indications of whether the function
 * is a trigger or event trigger (as tested via CALLED_AS_TRIGGER or
 * CALLED_AS_EVENT_TRIGGER).
 *
 * Note: it's important for this to fall through quickly if the function
 * has already been compiled.
 *
 * Note: this function leaves the "use_count" field as zero.  The caller
 * is expected to increment the use_count and decrement it when done with
 * the cache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cached_function_compile(
    fcinfo: FunctionCallInfo,
    mut function: *mut CachedFunction,
    ccallback: CachedFunctionCompileCallback,
    dcallback: CachedFunctionDeleteCallback,
    cacheEntrySize: Size,
    includeResultType: bool,
    forValidator: bool,
) -> *mut CachedFunction {
    pg_func!(cached_function_compile);
    let funcOid: Oid = (*(*fcinfo).flinfo).fn_oid;
    let procTup: HeapTuple;
    let procStruct: Form_pg_proc;
    let mut hashkey = MaybeUninit::<CachedFunctionHashKey>::uninit();
    let mut function_valid: bool = false;
    let mut hashkey_valid: bool = false;
    let mut new_function: bool = false;

    /*
     * Lookup the pg_proc tuple by Oid; we'll need it in any case
     */
    procTup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcOid));
    if !HeapTupleIsValid(procTup) {
        elog!(ERROR, "cache lookup failed for function %u", funcOid);
    }
    procStruct = GETSTRUCT(procTup) as Form_pg_proc;

    /*
     * Do we already have a cache entry for the current FmgrInfo?  If not, try
     * to find one in the hash table.
     */
    'recheck: loop {
        if function.is_null() {
            /* Compute hashkey using function signature and actual arg types */
            compute_function_hashkey(
                fcinfo,
                procStruct,
                (&raw mut hashkey).cast::<CachedFunctionHashKey>(),
                cacheEntrySize,
                includeResultType,
                forValidator,
            );
            hashkey_valid = true;

            /* And do the lookup */
            function = cfunc_hashtable_lookup((&raw mut hashkey).cast::<CachedFunctionHashKey>());
        }

        if !function.is_null() {
            /* We have a compiled function, but is it still valid? */
            if (*function).fn_xmin == HeapTupleHeaderGetRawXmin((*procTup).t_data)
                && ItemPointerEquals(&raw const (*function).fn_tid, &raw const (*procTup).t_self)
            {
                function_valid = true;
            } else {
                /*
                 * Nope, so remove it from hashtable and try to drop associated
                 * storage (if not done already).
                 */
                delete_function(function);

                /*
                 * If the function isn't in active use then we can overwrite the
                 * func struct with new data, allowing any other existing fn_extra
                 * pointers to make use of the new definition on their next use.
                 * If it is in use then just leave it alone and make a new one.
                 * (The active invocations will run to completion using the
                 * previous definition, and then the cache entry will just be
                 * leaked; doesn't seem worth adding code to clean it up, given
                 * what a corner case this is.)
                 *
                 * If we found the function struct via fn_extra then it's possible
                 * a replacement has already been made, so go back and recheck the
                 * hashtable.
                 */
                if (*function).use_count != 0 {
                    function = null_mut();
                    if !hashkey_valid {
                        continue 'recheck;
                    }
                }
            }
        }
        break;
    }

    /*
     * If the function wasn't found or was out-of-date, we have to compile it.
     */
    if !function_valid {
        /*
         * Calculate hashkey if we didn't already; we'll need it to store the
         * completed function.
         */
        if !hashkey_valid {
            compute_function_hashkey(
                fcinfo,
                procStruct,
                (&raw mut hashkey).cast::<CachedFunctionHashKey>(),
                cacheEntrySize,
                includeResultType,
                forValidator,
            );
        }

        /*
         * Create the new function struct, if not done already.  The function
         * cache entry will be kept for the life of the backend, so put it in
         * TopMemoryContext.
         */
        Assert!(cacheEntrySize >= size_of::<CachedFunction>());
        if function.is_null() {
            function =
                MemoryContextAllocZero(TopMemoryContext, cacheEntrySize) as *mut CachedFunction;
            new_function = true;
        } else {
            /* re-using a previously existing struct, so clear it out */
            memset(function as *mut c_void, 0, cacheEntrySize);
        }

        /*
         * However, if function compilation fails, we'd like not to leak the
         * function struct, so use a PG_TRY block to prevent that.  (It's up
         * to the compile callback function to avoid its own internal leakage
         * in such cases.)  Unfortunately, freeing the struct is only safe if
         * we just allocated it: otherwise there are probably fn_extra
         * pointers to it.
         */
        let mut pg_try = PG_TRY(|| {
            /*
             * Do the hard, language-specific part.
             */
            ccallback.unwrap_unchecked()(
                fcinfo,
                procTup,
                (&raw const hashkey).cast::<CachedFunctionHashKey>(),
                function,
                forValidator,
            );
        });
        if PG_CATCH(&mut pg_try) {
            if new_function {
                pfree(function as *mut c_void);
            }
            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        /*
         * Fill in the CachedFunction part.  (We do this last to prevent the
         * function from looking valid before it's fully built.)  fn_hashkey
         * will be set by cfunc_hashtable_insert; use_count remains zero.
         */
        (*function).fn_xmin = HeapTupleHeaderGetRawXmin((*procTup).t_data);
        (*function).fn_tid = (*procTup).t_self;
        (*function).dcallback = dcallback;

        /*
         * Add the completed struct to the hash table.
         */
        cfunc_hashtable_insert(function, (&raw mut hashkey).cast::<CachedFunctionHashKey>());
    }

    ReleaseSysCache(procTup);

    /*
     * Finally return the compiled function
     */
    function
}
