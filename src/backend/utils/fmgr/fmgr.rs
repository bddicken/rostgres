/*-------------------------------------------------------------------------
 *
 * fmgr.rs
 *	  The Postgres function manager.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/fmgr/fmgr.rs
 *
 * Ported from fmgr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of, transmute};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(fmgr_info(_, _));
pg_check_decl!(fmgr_info_cxt(_, _, _));
pg_check_decl!(fmgr_symbol(_, _, _));
pg_check_decl!(fetch_finfo_record(_, _));
pg_check_decl!(fmgr_info_copy(_, _, _));
pg_check_decl!(fmgr_internal_function(_));
pg_check_decl!(DirectFunctionCall1Coll(_, _, _));
pg_check_decl!(DirectFunctionCall2Coll(_, _, _, _));
pg_check_decl!(DirectFunctionCall3Coll(_, _, _, _, _));
pg_check_decl!(DirectFunctionCall4Coll(_, _, _, _, _, _));
pg_check_decl!(DirectFunctionCall5Coll(_, _, _, _, _, _, _));
pg_check_decl!(DirectFunctionCall6Coll(_, _, _, _, _, _, _, _));
pg_check_decl!(DirectFunctionCall7Coll(_, _, _, _, _, _, _, _, _));
pg_check_decl!(DirectFunctionCall8Coll(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(DirectFunctionCall9Coll(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(CallerFInfoFunctionCall1(_, _, _, _));
pg_check_decl!(CallerFInfoFunctionCall2(_, _, _, _, _));
pg_check_decl!(FunctionCall0Coll(_, _));
pg_check_decl!(FunctionCall1Coll(_, _, _));
pg_check_decl!(FunctionCall2Coll(_, _, _, _));
pg_check_decl!(FunctionCall3Coll(_, _, _, _, _));
pg_check_decl!(FunctionCall4Coll(_, _, _, _, _, _));
pg_check_decl!(FunctionCall5Coll(_, _, _, _, _, _, _));
pg_check_decl!(FunctionCall6Coll(_, _, _, _, _, _, _, _));
pg_check_decl!(FunctionCall7Coll(_, _, _, _, _, _, _, _, _));
pg_check_decl!(FunctionCall8Coll(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(FunctionCall9Coll(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(OidFunctionCall0Coll(_, _));
pg_check_decl!(OidFunctionCall1Coll(_, _, _));
pg_check_decl!(OidFunctionCall2Coll(_, _, _, _));
pg_check_decl!(OidFunctionCall3Coll(_, _, _, _, _));
pg_check_decl!(OidFunctionCall4Coll(_, _, _, _, _, _));
pg_check_decl!(OidFunctionCall5Coll(_, _, _, _, _, _, _));
pg_check_decl!(OidFunctionCall6Coll(_, _, _, _, _, _, _, _));
pg_check_decl!(OidFunctionCall7Coll(_, _, _, _, _, _, _, _, _));
pg_check_decl!(OidFunctionCall8Coll(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(OidFunctionCall9Coll(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(InputFunctionCall(_, _, _, _));
pg_check_decl!(InputFunctionCallSafe(_, _, _, _, _, _));
pg_check_decl!(DirectInputFunctionCallSafe(_, _, _, _, _, _));
pg_check_decl!(OutputFunctionCall(_, _));
pg_check_decl!(ReceiveFunctionCall(_, _, _, _));
pg_check_decl!(SendFunctionCall(_, _));
pg_check_decl!(OidInputFunctionCall(_, _, _, _));
pg_check_decl!(OidOutputFunctionCall(_, _));
pg_check_decl!(OidReceiveFunctionCall(_, _, _, _));
pg_check_decl!(OidSendFunctionCall(_, _));
pg_check_decl!(pg_detoast_datum(_));
pg_check_decl!(pg_detoast_datum_copy(_));
pg_check_decl!(pg_detoast_datum_slice(_, _, _));
pg_check_decl!(pg_detoast_datum_packed(_));
pg_check_decl!(get_fn_expr_rettype(_));
pg_check_decl!(get_fn_expr_argtype(_, _));
pg_check_decl!(get_call_expr_argtype(_, _));
pg_check_decl!(get_fn_expr_arg_stable(_, _));
pg_check_decl!(get_call_expr_arg_stable(_, _));
pg_check_decl!(get_fn_expr_variadic(_));
pg_check_decl!(set_fn_opclass_options(_, _));
pg_check_decl!(has_fn_opclass_options(_));
pg_check_decl!(get_fn_opclass_options(_));
pg_check_decl!(CheckFunctionValidatorAccess(_, _));

/*
 * Hooks for function calls
 */
#[unsafe(no_mangle)]
pub static mut needs_fmgr_hook: needs_fmgr_hook_type = None;
#[unsafe(no_mangle)]
pub static mut fmgr_hook: fmgr_hook_type = None;

/* the hook variables have the types fmgr.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut needs_fmgr_hook_type; 2] =
            [&raw mut pg_sys::needs_fmgr_hook, &raw mut needs_fmgr_hook];
        let _: [*mut fmgr_hook_type; 2] = [&raw mut pg_sys::fmgr_hook, &raw mut fmgr_hook];
    }
};

/*
 * Hashtable for fast lookup of external C functions
 */
#[repr(C)]
struct CFuncHashTabEntry {
    /* fn_oid is the hash key and so must be first! */
    fn_oid: Oid,            /* OID of an external C function */
    fn_xmin: TransactionId, /* for checking up-to-dateness */
    fn_tid: ItemPointerData,
    user_fn: PGFunction,             /* the function's address */
    inforec: *const Pg_finfo_record, /* address of its info record */
}

static mut CFuncHash: *mut HTAB = null_mut();

/* extern so it's callable via JIT: fmgr_security_definer, below */

/// `fcinfo->args[n]`, through a raw pointer to the flexible array member.
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/*
 * Lookup routines for builtin-function table.  We can search by either Oid
 * or name, but search by Oid is much faster.
 */

unsafe fn fmgr_isbuiltin(id: Oid) -> *const FmgrBuiltin {
    let index: uint16;

    /* fast lookup only possible if original oid still assigned */
    if id > fmgr_last_builtin_oid {
        return null();
    }

    /*
     * Lookup function data. If there's a miss in that range it's likely a
     * nonexistent function, returning NULL here will trigger an ERROR later.
     */
    index = *(&raw const fmgr_builtin_oid_index)
        .cast::<uint16>()
        .add(id as usize);
    if index as c_int == InvalidOidBuiltinMapping as c_int {
        return null();
    }

    return (&raw const fmgr_builtins)
        .cast::<FmgrBuiltin>()
        .add(index as usize);
}

/*
 * Lookup a builtin by name.  Note there can be more than one entry in
 * the array with the same name, but they should all point to the same
 * routine.
 */
unsafe fn fmgr_lookupByName(name: *const c_char) -> *const FmgrBuiltin {
    let mut i: c_int;

    i = 0;
    while i < fmgr_nbuiltins {
        if strcmp(
            name,
            (*(&raw const fmgr_builtins)
                .cast::<FmgrBuiltin>()
                .add(i as usize))
            .funcName,
        ) == 0
        {
            return (&raw const fmgr_builtins)
                .cast::<FmgrBuiltin>()
                .add(i as usize);
        }
        i += 1;
    }
    return null();
}

/*
 * This routine fills a FmgrInfo struct, given the OID
 * of the function to be called.
 *
 * The caller's CurrentMemoryContext is used as the fn_mcxt of the info
 * struct; this means that any subsidiary data attached to the info struct
 * (either by fmgr_info itself, or later on by a function call handler)
 * will be allocated in that context.  The caller must ensure that this
 * context is at least as long-lived as the info struct itself.  This is
 * not a problem in typical cases where the info struct is on the stack or
 * in freshly-palloc'd space.  However, if one intends to store an info
 * struct in a long-lived table, it's better to use fmgr_info_cxt.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_info(functionId: Oid, finfo: *mut FmgrInfo) {
    fmgr_info_cxt_security(functionId, finfo, CurrentMemoryContext, false);
}

/*
 * Fill a FmgrInfo struct, specifying a memory context in which its
 * subsidiary data should go.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_info_cxt(functionId: Oid, finfo: *mut FmgrInfo, mcxt: MemoryContext) {
    fmgr_info_cxt_security(functionId, finfo, mcxt, false);
}

/*
 * This one does the actual work.  ignore_security is ordinarily false
 * but is set to true when we need to avoid recursion.
 */
unsafe fn fmgr_info_cxt_security(
    functionId: Oid,
    finfo: *mut FmgrInfo,
    mcxt: MemoryContext,
    ignore_security: bool,
) {
    pg_func!(fmgr_info_cxt_security);
    let mut fbp: *const FmgrBuiltin;
    let procedureTuple: HeapTuple;
    let procedureStruct: Form_pg_proc;
    let prosrcdatum: Datum;
    let prosrc: *mut c_char;

    /*
     * fn_oid *must* be filled in last.  Some code assumes that if fn_oid is
     * valid, the whole struct is valid.  Some FmgrInfo struct's do survive
     * elogs.
     */
    (*finfo).fn_oid = InvalidOid;
    (*finfo).fn_extra = null_mut();
    (*finfo).fn_mcxt = mcxt;
    (*finfo).fn_expr = null_mut(); /* caller may set this later */

    fbp = fmgr_isbuiltin(functionId);
    if !fbp.is_null() {
        /*
         * Fast path for builtin functions: don't bother consulting pg_proc
         */
        (*finfo).fn_nargs = (*fbp).nargs;
        (*finfo).fn_strict = (*fbp).strict;
        (*finfo).fn_retset = (*fbp).retset;
        (*finfo).fn_stats = TRACK_FUNC_ALL as c_uchar; /* ie, never track */
        (*finfo).fn_addr = (*fbp).func;
        (*finfo).fn_oid = functionId;
        return;
    }

    /* Otherwise we need the pg_proc entry */
    procedureTuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(functionId));
    if !HeapTupleIsValid(procedureTuple) {
        elog!(ERROR, "cache lookup failed for function %u", functionId);
    }
    procedureStruct = GETSTRUCT(procedureTuple) as Form_pg_proc;

    (*finfo).fn_nargs = (*procedureStruct).pronargs;
    (*finfo).fn_strict = (*procedureStruct).proisstrict;
    (*finfo).fn_retset = (*procedureStruct).proretset;

    /*
     * If it has prosecdef set, non-null proconfig, or if a plugin wants to
     * hook function entry/exit, use fmgr_security_definer call handler ---
     * unless we are being called again by fmgr_security_definer or
     * fmgr_info_other_lang.
     *
     * When using fmgr_security_definer, function stats tracking is always
     * disabled at the outer level, and instead we set the flag properly in
     * fmgr_security_definer's private flinfo and implement the tracking
     * inside fmgr_security_definer.  This loses the ability to charge the
     * overhead of fmgr_security_definer to the function, but gains the
     * ability to set the track_functions GUC as a local GUC parameter of an
     * interesting function and have the right things happen.
     */
    if !ignore_security
        && ((*procedureStruct).prosecdef
            || !heap_attisnull(procedureTuple, Anum_pg_proc_proconfig as c_int, null_mut())
            || FmgrHookIsNeeded(functionId))
    {
        (*finfo).fn_addr = Some(fmgr_security_definer);
        (*finfo).fn_stats = TRACK_FUNC_ALL as c_uchar; /* ie, never track */
        (*finfo).fn_oid = functionId;
        ReleaseSysCache(procedureTuple);
        return;
    }

    match (*procedureStruct).prolang {
        l if l == INTERNALlanguageId as Oid => {
            /*
             * For an ordinary builtin function, we should never get here
             * because the fmgr_isbuiltin() search above will have succeeded.
             * However, if the user has done a CREATE FUNCTION to create an
             * alias for a builtin function, we can end up here.  In that case
             * we have to look up the function by name.  The name of the
             * internal function is stored in prosrc (it doesn't have to be
             * the same as the name of the alias!)
             */
            prosrcdatum =
                SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_prosrc as AttrNumber);
            prosrc = TextDatumGetCString(prosrcdatum);
            fbp = fmgr_lookupByName(prosrc);
            if fbp.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "internal function \"%s\" is not in internal lookup table",
                        prosrc
                    )
                );
            }
            pfree(prosrc as *mut c_void);
            /* Should we check that nargs, strict, retset match the table? */
            (*finfo).fn_addr = (*fbp).func;
            /* note this policy is also assumed in fast path above */
            (*finfo).fn_stats = TRACK_FUNC_ALL as c_uchar; /* ie, never track */
        }

        l if l == ClanguageId as Oid => {
            fmgr_info_C_lang(functionId, finfo, procedureTuple);
            (*finfo).fn_stats = TRACK_FUNC_PL as c_uchar; /* ie, track if ALL */
        }

        l if l == SQLlanguageId as Oid => {
            (*finfo).fn_addr = Some(fmgr_sql);
            (*finfo).fn_stats = TRACK_FUNC_PL as c_uchar; /* ie, track if ALL */
        }

        _ => {
            fmgr_info_other_lang(functionId, finfo, procedureTuple);
            (*finfo).fn_stats = TRACK_FUNC_OFF as c_uchar; /* ie, track if not OFF */
        }
    }

    (*finfo).fn_oid = functionId;
    ReleaseSysCache(procedureTuple);
}

/*
 * Return module and C function name providing implementation of functionId.
 *
 * If *mod == NULL and *fn == NULL, no C symbol is known to implement
 * function.
 *
 * If *mod == NULL and *fn != NULL, the function is implemented by a symbol in
 * the main binary.
 *
 * If *mod != NULL and *fn != NULL the function is implemented in an extension
 * shared object.
 *
 * The returned module and function names are pstrdup'ed into the current
 * memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_symbol(
    functionId: Oid,
    mod_: *mut *mut c_char,
    fn_: *mut *mut c_char,
) {
    pg_func!(fmgr_symbol);
    let procedureTuple: HeapTuple;
    let procedureStruct: Form_pg_proc;
    let prosrcattr: Datum;
    let probinattr: Datum;

    procedureTuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(functionId));
    if !HeapTupleIsValid(procedureTuple) {
        elog!(ERROR, "cache lookup failed for function %u", functionId);
    }
    procedureStruct = GETSTRUCT(procedureTuple) as Form_pg_proc;

    if (*procedureStruct).prosecdef
        || !heap_attisnull(procedureTuple, Anum_pg_proc_proconfig as c_int, null_mut())
        || FmgrHookIsNeeded(functionId)
    {
        *mod_ = null_mut(); /* core binary */
        *fn_ = pstrdup(c"fmgr_security_definer".as_ptr());
        ReleaseSysCache(procedureTuple);
        return;
    }

    /* see fmgr_info_cxt_security for the individual cases */
    match (*procedureStruct).prolang {
        l if l == INTERNALlanguageId as Oid => {
            prosrcattr =
                SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_prosrc as AttrNumber);

            *mod_ = null_mut(); /* core binary */
            *fn_ = TextDatumGetCString(prosrcattr);
        }

        l if l == ClanguageId as Oid => {
            prosrcattr =
                SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_prosrc as AttrNumber);

            probinattr =
                SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_probin as AttrNumber);

            /*
             * No need to check symbol presence / API version here, already
             * checked in fmgr_info_cxt_security.
             */
            *mod_ = TextDatumGetCString(probinattr);
            *fn_ = TextDatumGetCString(prosrcattr);
        }

        l if l == SQLlanguageId as Oid => {
            *mod_ = null_mut(); /* core binary */
            *fn_ = pstrdup(c"fmgr_sql".as_ptr());
        }

        _ => {
            *mod_ = null_mut();
            *fn_ = null_mut(); /* unknown, pass pointer */
        }
    }

    ReleaseSysCache(procedureTuple);
}

/*
 * Special fmgr_info processing for C-language functions.  Note that
 * finfo->fn_oid is not valid yet.
 */
/* functionId is unused, as in the C */
#[allow(unused_variables)]
unsafe fn fmgr_info_C_lang(functionId: Oid, finfo: *mut FmgrInfo, procedureTuple: HeapTuple) {
    pg_func!(fmgr_info_C_lang);
    let hashentry: *mut CFuncHashTabEntry;
    let user_fn: PGFunction;
    let inforec: *const Pg_finfo_record;

    /*
     * See if we have the function address cached already
     */
    hashentry = lookup_C_func(procedureTuple);
    if !hashentry.is_null() {
        user_fn = (*hashentry).user_fn;
        inforec = (*hashentry).inforec;
    } else {
        let prosrcattr: Datum;
        let probinattr: Datum;
        let prosrcstring: *mut c_char;
        let probinstring: *mut c_char;
        /* set by load_external_function */
        let mut libraryhandle: *mut c_void = null_mut();

        /*
         * Get prosrc and probin strings (link symbol and library filename).
         * While in general these columns might be null, that's not allowed
         * for C-language functions.
         */
        prosrcattr =
            SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_prosrc as AttrNumber);
        prosrcstring = TextDatumGetCString(prosrcattr);

        probinattr =
            SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_probin as AttrNumber);
        probinstring = TextDatumGetCString(probinattr);

        /* Look up the function itself */
        user_fn = transmute::<*mut c_void, PGFunction>(load_external_function(
            probinstring,
            prosrcstring,
            true,
            &raw mut libraryhandle,
        ));

        /* Get the function information record (real or default) */
        inforec = fetch_finfo_record(libraryhandle, prosrcstring);

        /* Cache the addresses for later calls */
        record_C_func(procedureTuple, user_fn, inforec);

        pfree(prosrcstring as *mut c_void);
        pfree(probinstring as *mut c_void);
    }

    match (*inforec).api_version {
        1 => {
            /* New style: call directly */
            (*finfo).fn_addr = user_fn;
        }
        _ => {
            /* Shouldn't get here if fetch_finfo_record did its job */
            elog!(
                ERROR,
                "unrecognized function API version: %d",
                (*inforec).api_version
            );
        }
    }
}

/*
 * Special fmgr_info processing for other-language functions.  Note
 * that finfo->fn_oid is not valid yet.
 */
/* functionId is unused, as in the C */
#[allow(unused_variables)]
unsafe fn fmgr_info_other_lang(functionId: Oid, finfo: *mut FmgrInfo, procedureTuple: HeapTuple) {
    pg_func!(fmgr_info_other_lang);
    let procedureStruct: Form_pg_proc = GETSTRUCT(procedureTuple) as Form_pg_proc;
    let language: Oid = (*procedureStruct).prolang;
    let languageTuple: HeapTuple;
    let languageStruct: Form_pg_language;
    /* filled in by fmgr_info_cxt_security */
    let mut plfinfo = MaybeUninit::<FmgrInfo>::uninit();

    languageTuple = SearchSysCache1(LANGOID, ObjectIdGetDatum(language));
    if !HeapTupleIsValid(languageTuple) {
        elog!(ERROR, "cache lookup failed for language %u", language);
    }
    languageStruct = GETSTRUCT(languageTuple) as Form_pg_language;

    /*
     * Look up the language's call handler function, ignoring any attributes
     * that would normally cause insertion of fmgr_security_definer.  We need
     * to get back a bare pointer to the actual C-language function.
     */
    fmgr_info_cxt_security(
        (*languageStruct).lanplcallfoid,
        plfinfo.as_mut_ptr(),
        CurrentMemoryContext,
        true,
    );
    (*finfo).fn_addr = (*plfinfo.as_ptr()).fn_addr;

    ReleaseSysCache(languageTuple);
}

/*
 * Fetch and validate the information record for the given external function.
 * The function is specified by a handle for the containing library
 * (obtained from load_external_function) as well as the function name.
 *
 * If no info function exists for the given name an error is raised.
 *
 * This function is broken out of fmgr_info_C_lang so that fmgr_c_validator
 * can validate the information record for a function not yet entered into
 * pg_proc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_finfo_record(
    filehandle: *mut c_void,
    funcname: *const c_char,
) -> *const Pg_finfo_record {
    pg_func!(fetch_finfo_record);
    let infofuncname: *mut c_char;
    let infofunc: PGFInfoFunction;
    let inforec: *const Pg_finfo_record;

    infofuncname = psprintf!("pg_finfo_%s", funcname);

    /* Try to look up the info function */
    infofunc = transmute::<*mut c_void, PGFInfoFunction>(lookup_external_function(
        filehandle,
        infofuncname,
    ));
    if infofunc.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "could not find function information for function \"%s\"",
                funcname
            ),
            errhint!("SQL-callable functions need an accompanying PG_FUNCTION_INFO_V1(funcname).")
        );
        /* return NULL; -- silence compiler: ereport(ERROR) does not return */
    }

    /* Found, so call it */
    inforec = infofunc.unwrap_unchecked()();

    /* Validate result as best we can */
    if inforec.is_null() {
        elog!(ERROR, "null result from info function \"%s\"", infofuncname);
    }
    match (*inforec).api_version {
        1 => { /* OK, no additional fields to validate */ }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "unrecognized API version %d reported by info function \"%s\"",
                    (*inforec).api_version,
                    infofuncname
                )
            );
        }
    }

    pfree(infofuncname as *mut c_void);
    return inforec;
}

/*-------------------------------------------------------------------------
 *		Routines for caching lookup information for external C functions.
 *
 * The routines in dfmgr.c are relatively slow, so we try to avoid running
 * them more than once per external function per session.  We use a hash table
 * with the function OID as the lookup key.
 *-------------------------------------------------------------------------
 */

/*
 * lookup_C_func: try to find a C function in the hash table
 *
 * If an entry exists and is up to date, return it; else return NULL
 */
unsafe fn lookup_C_func(procedureTuple: HeapTuple) -> *mut CFuncHashTabEntry {
    let fn_oid: Oid = (*(GETSTRUCT(procedureTuple) as Form_pg_proc)).oid;
    let entry: *mut CFuncHashTabEntry;

    if CFuncHash.is_null() {
        return null_mut(); /* no table yet */
    }
    entry = hash_search(
        CFuncHash,
        (&raw const fn_oid).cast::<c_void>(),
        HASH_FIND,
        null_mut(),
    ) as *mut CFuncHashTabEntry;
    if entry.is_null() {
        return null_mut(); /* no such entry */
    }
    if (*entry).fn_xmin == HeapTupleHeaderGetRawXmin((*procedureTuple).t_data)
        && ItemPointerEquals(
            &raw const (*entry).fn_tid,
            &raw const (*procedureTuple).t_self,
        )
    {
        return entry; /* OK */
    }
    return null_mut(); /* entry is out of date */
}

/*
 * record_C_func: enter (or update) info about a C function in the hash table
 */
unsafe fn record_C_func(
    procedureTuple: HeapTuple,
    user_fn: PGFunction,
    inforec: *const Pg_finfo_record,
) {
    let fn_oid: Oid = (*(GETSTRUCT(procedureTuple) as Form_pg_proc)).oid;
    let entry: *mut CFuncHashTabEntry;
    /* set by hash_search() */
    let mut found: bool = false;

    /* Create the hash table if it doesn't exist yet */
    if CFuncHash.is_null() {
        /* the other fields are left uninitialized, as in the C */
        let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

        (*hash_ctl.as_mut_ptr()).keysize = size_of::<Oid>();
        (*hash_ctl.as_mut_ptr()).entrysize = size_of::<CFuncHashTabEntry>();
        CFuncHash = hash_create(
            c"CFuncHash".as_ptr(),
            100,
            hash_ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS,
        );
    }

    entry = hash_search(
        CFuncHash,
        (&raw const fn_oid).cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut CFuncHashTabEntry;
    /* OID is already filled in */
    (*entry).fn_xmin = HeapTupleHeaderGetRawXmin((*procedureTuple).t_data);
    (*entry).fn_tid = (*procedureTuple).t_self;
    (*entry).user_fn = user_fn;
    (*entry).inforec = inforec;
}

/*
 * Copy an FmgrInfo struct
 *
 * This is inherently somewhat bogus since we can't reliably duplicate
 * language-dependent subsidiary info.  We cheat by zeroing fn_extra,
 * instead, meaning that subsidiary info will have to be recomputed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_info_copy(
    dstinfo: *mut FmgrInfo,
    srcinfo: *mut FmgrInfo,
    destcxt: MemoryContext,
) {
    memcpy(
        dstinfo as *mut c_void,
        srcinfo as *const c_void,
        size_of::<FmgrInfo>(),
    );
    (*dstinfo).fn_mcxt = destcxt;
    (*dstinfo).fn_extra = null_mut();
}

/*
 * Specialized lookup routine for fmgr_internal_validator: given the alleged
 * name of an internal function, return the OID of the function.
 * If the name is not recognized, return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_internal_function(proname: *const c_char) -> Oid {
    let fbp: *const FmgrBuiltin = fmgr_lookupByName(proname);

    if fbp.is_null() {
        return InvalidOid;
    }
    return (*fbp).foid;
}

/*
 * Support for security-definer and proconfig-using functions.  We support
 * both of these features using the same call handler, because they are
 * often used together and it would be inefficient (as well as notationally
 * messy) to have two levels of call handler involved.
 */
#[repr(C)]
struct fmgr_security_definer_cache {
    flinfo: FmgrInfo,         /* lookup info for target function */
    userid: Oid,              /* userid to set, or InvalidOid */
    configNames: *mut List,   /* GUC names to set, or NIL */
    configHandles: *mut List, /* GUC handles to set, or NIL */
    configValues: *mut List,  /* GUC values to set, or NIL */
    arg: Datum,               /* passthrough argument for plugin modules */
}

/*
 * Function handler for security-definer/proconfig/plugin-hooked functions.
 * We extract the OID of the actual function and do a fmgr lookup again.
 * Then we fetch the pg_proc row and copy the owner ID and proconfig fields.
 * (All this info is cached for the duration of the current query.)
 * To execute a call, we temporarily replace the flinfo with the cached
 * and looked-up one, while keeping the outer fcinfo (which contains all
 * the actual arguments, etc.) intact.  This is not re-entrant, but then
 * the fcinfo itself can't be used reentrantly anyway.
 *
 * (The C declares it extern in this file only, so that it is callable via
 * JIT; no header declares it.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_security_definer(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(fmgr_security_definer);
    /* first assigned in the PG_TRY body */
    let mut result: Datum = 0 as Datum;
    /* volatile in the C; the PG_TRY body does not write it */
    let fcache: *mut fmgr_security_definer_cache;
    let save_flinfo: *mut FmgrInfo;
    /* set by GetUserIdAndSecContext */
    let mut save_userid: Oid = InvalidOid;
    let mut save_sec_context: c_int = 0;
    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;
    let mut lc3: *mut ListCell;
    let save_nestlevel: c_int;
    /* filled in by pgstat_init_function_usage */
    let mut fcusage = MaybeUninit::<PgStat_FunctionCallUsage>::uninit();

    if (*(*fcinfo).flinfo).fn_extra.is_null() {
        let tuple: HeapTuple;
        let procedureStruct: Form_pg_proc;
        let datum: Datum;
        /* set by SysCacheGetAttr */
        let mut isnull: bool = false;
        let oldcxt: MemoryContext;

        fcache = MemoryContextAllocZero(
            (*(*fcinfo).flinfo).fn_mcxt,
            size_of::<fmgr_security_definer_cache>(),
        ) as *mut fmgr_security_definer_cache;

        fmgr_info_cxt_security(
            (*(*fcinfo).flinfo).fn_oid,
            &raw mut (*fcache).flinfo,
            (*(*fcinfo).flinfo).fn_mcxt,
            true,
        );
        (*fcache).flinfo.fn_expr = (*(*fcinfo).flinfo).fn_expr;

        tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum((*(*fcinfo).flinfo).fn_oid));
        if !HeapTupleIsValid(tuple) {
            elog!(
                ERROR,
                "cache lookup failed for function %u",
                (*(*fcinfo).flinfo).fn_oid
            );
        }
        procedureStruct = GETSTRUCT(tuple) as Form_pg_proc;

        if (*procedureStruct).prosecdef {
            (*fcache).userid = (*procedureStruct).proowner;
        }

        datum = SysCacheGetAttr(
            PROCOID,
            tuple,
            Anum_pg_proc_proconfig as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            let array: *mut ArrayType;
            let mut lc: *mut ListCell;

            oldcxt = MemoryContextSwitchTo((*(*fcinfo).flinfo).fn_mcxt);
            array = DatumGetArrayTypeP(datum);
            TransformGUCArray(
                array,
                &raw mut (*fcache).configNames,
                &raw mut (*fcache).configValues,
            );

            /* transform names to config handles to avoid lookup cost */
            (*fcache).configHandles = NIL;
            foreach!(lc, (*fcache).configNames, {
                let name: *mut c_char = *lfirst(lc) as *mut c_char;

                (*fcache).configHandles = lappend(
                    (*fcache).configHandles,
                    get_config_handle(name) as *mut c_void,
                );
            });

            MemoryContextSwitchTo(oldcxt);
        }

        ReleaseSysCache(tuple);

        (*(*fcinfo).flinfo).fn_extra = fcache as *mut c_void;
    } else {
        fcache = (*(*fcinfo).flinfo).fn_extra as *mut fmgr_security_definer_cache;
    }

    /* GetUserIdAndSecContext is cheap enough that no harm in a wasted call */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    if (*fcache).configNames != NIL {
        /* Need a new GUC nesting level */
        save_nestlevel = NewGUCNestLevel();
    } else {
        save_nestlevel = 0; /* keep compiler quiet */
    }

    if OidIsValid((*fcache).userid) {
        SetUserIdAndSecContext(
            (*fcache).userid,
            save_sec_context | SECURITY_LOCAL_USERID_CHANGE as c_int,
        );
    }

    forthree!(
        lc1,
        (*fcache).configNames,
        lc2,
        (*fcache).configHandles,
        lc3,
        (*fcache).configValues,
        {
            let context: GucContext = if superuser() { PGC_SUSET } else { PGC_USERSET };
            let source: GucSource = PGC_S_SESSION;
            let action: GucAction = GUC_ACTION_SAVE;
            let name: *mut c_char = *lfirst(lc1) as *mut c_char;
            let handle: *mut config_handle = *lfirst(lc2) as *mut config_handle;
            let value: *mut c_char = *lfirst(lc3) as *mut c_char;

            let _ = set_config_with_handle(
                name,
                handle,
                value,
                context,
                source,
                GetUserId(),
                action,
                true,
                0,
                false,
            );
        }
    );

    /* function manager hook */
    if (&raw const fmgr_hook).read().is_some() {
        (&raw const fmgr_hook).read().unwrap_unchecked()(
            FHET_START,
            &raw mut (*fcache).flinfo,
            &raw mut (*fcache).arg,
        );
    }

    /*
     * We don't need to restore GUC or userid settings on error, because the
     * ensuing xact or subxact abort will do that.  The PG_TRY block is only
     * needed to clean up the flinfo link.
     */
    save_flinfo = (*fcinfo).flinfo;

    let mut pg_try = PG_TRY(|| {
        (*fcinfo).flinfo = &raw mut (*fcache).flinfo;

        /* See notes in fmgr_info_cxt_security */
        pgstat_init_function_usage(
            fcinfo,
            (&raw mut fcusage).cast::<PgStat_FunctionCallUsage>(),
        );

        result = FunctionCallInvoke(fcinfo);

        /*
         * We could be calling either a regular or a set-returning function,
         * so we have to test to see what finalize flag to use.
         */
        pgstat_end_function_usage(
            (&raw mut fcusage).cast::<PgStat_FunctionCallUsage>(),
            (*fcinfo).resultinfo.is_null()
                || !IsA((*fcinfo).resultinfo, T_ReturnSetInfo)
                || (*((*fcinfo).resultinfo as *mut ReturnSetInfo)).isDone != ExprMultipleResult,
        );
    });
    if PG_CATCH(&mut pg_try) {
        (*fcinfo).flinfo = save_flinfo;
        if (&raw const fmgr_hook).read().is_some() {
            (&raw const fmgr_hook).read().unwrap_unchecked()(
                FHET_ABORT,
                &raw mut (*fcache).flinfo,
                &raw mut (*fcache).arg,
            );
        }
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    (*fcinfo).flinfo = save_flinfo;

    if (*fcache).configNames != NIL {
        AtEOXact_GUC(true, save_nestlevel);
    }
    if OidIsValid((*fcache).userid) {
        SetUserIdAndSecContext(save_userid, save_sec_context);
    }
    if (&raw const fmgr_hook).read().is_some() {
        (&raw const fmgr_hook).read().unwrap_unchecked()(
            FHET_END,
            &raw mut (*fcache).flinfo,
            &raw mut (*fcache).arg,
        );
    }

    return result;
}

/*-------------------------------------------------------------------------
 *		Support routines for callers of fmgr-compatible functions
 *-------------------------------------------------------------------------
 */

/*
 * These are for invocation of a specifically named function with a
 * directly-computed parameter list.  Note that neither arguments nor result
 * are allowed to be NULL.  Also, the function cannot be one that needs to
 * look at FmgrInfo, since there won't be any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall1Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall1Coll);
    LOCAL_FCINFO!(fcinfo, 1);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 1, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall2Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall2Coll);
    LOCAL_FCINFO!(fcinfo, 2);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 2, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall3Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall3Coll);
    LOCAL_FCINFO!(fcinfo, 3);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 3, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall4Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall4Coll);
    LOCAL_FCINFO!(fcinfo, 4);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 4, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall5Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall5Coll);
    LOCAL_FCINFO!(fcinfo, 5);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 5, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall6Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall6Coll);
    LOCAL_FCINFO!(fcinfo, 6);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 6, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall7Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall7Coll);
    LOCAL_FCINFO!(fcinfo, 7);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 7, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;
    (*fcinfo_arg(fcinfo, 6)).value = arg7;
    (*fcinfo_arg(fcinfo, 6)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall8Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
    arg8: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall8Coll);
    LOCAL_FCINFO!(fcinfo, 8);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 8, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;
    (*fcinfo_arg(fcinfo, 6)).value = arg7;
    (*fcinfo_arg(fcinfo, 6)).isnull = false;
    (*fcinfo_arg(fcinfo, 7)).value = arg8;
    (*fcinfo_arg(fcinfo, 7)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectFunctionCall9Coll(
    func: PGFunction,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
    arg8: Datum,
    arg9: Datum,
) -> Datum {
    pg_func!(DirectFunctionCall9Coll);
    LOCAL_FCINFO!(fcinfo, 9);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, null_mut(), 9, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;
    (*fcinfo_arg(fcinfo, 6)).value = arg7;
    (*fcinfo_arg(fcinfo, 6)).isnull = false;
    (*fcinfo_arg(fcinfo, 7)).value = arg8;
    (*fcinfo_arg(fcinfo, 7)).isnull = false;
    (*fcinfo_arg(fcinfo, 8)).value = arg9;
    (*fcinfo_arg(fcinfo, 8)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

/*
 * These functions work like the DirectFunctionCall functions except that
 * they use the flinfo parameter to initialise the fcinfo for the call.
 * It's recommended that the callee only use the fn_extra and fn_mcxt
 * fields, as other fields will typically describe the calling function
 * not the callee.  Conversely, the calling function should not have
 * used fn_extra, unless its use is known to be compatible with the callee's.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CallerFInfoFunctionCall1(
    func: PGFunction,
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
) -> Datum {
    pg_func!(CallerFInfoFunctionCall1);
    LOCAL_FCINFO!(fcinfo, 1);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 1, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CallerFInfoFunctionCall2(
    func: PGFunction,
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
) -> Datum {
    pg_func!(CallerFInfoFunctionCall2);
    LOCAL_FCINFO!(fcinfo, 2);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 2, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;

    result = func.unwrap_unchecked()(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return result;
}

/*
 * These are for invocation of a previously-looked-up function with a
 * directly-computed parameter list.  Note that neither arguments nor result
 * are allowed to be NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall0Coll(flinfo: *mut FmgrInfo, collation: Oid) -> Datum {
    pg_func!(FunctionCall0Coll);
    LOCAL_FCINFO!(fcinfo, 0);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 0, collation, null_mut(), null_mut());

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall1Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
) -> Datum {
    pg_func!(FunctionCall1Coll);
    LOCAL_FCINFO!(fcinfo, 1);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 1, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall2Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
) -> Datum {
    pg_func!(FunctionCall2Coll);
    LOCAL_FCINFO!(fcinfo, 2);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 2, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall3Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
) -> Datum {
    pg_func!(FunctionCall3Coll);
    LOCAL_FCINFO!(fcinfo, 3);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 3, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall4Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
) -> Datum {
    pg_func!(FunctionCall4Coll);
    LOCAL_FCINFO!(fcinfo, 4);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 4, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall5Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
) -> Datum {
    pg_func!(FunctionCall5Coll);
    LOCAL_FCINFO!(fcinfo, 5);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 5, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall6Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
) -> Datum {
    pg_func!(FunctionCall6Coll);
    LOCAL_FCINFO!(fcinfo, 6);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 6, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall7Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
) -> Datum {
    pg_func!(FunctionCall7Coll);
    LOCAL_FCINFO!(fcinfo, 7);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 7, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;
    (*fcinfo_arg(fcinfo, 6)).value = arg7;
    (*fcinfo_arg(fcinfo, 6)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall8Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
    arg8: Datum,
) -> Datum {
    pg_func!(FunctionCall8Coll);
    LOCAL_FCINFO!(fcinfo, 8);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 8, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;
    (*fcinfo_arg(fcinfo, 6)).value = arg7;
    (*fcinfo_arg(fcinfo, 6)).isnull = false;
    (*fcinfo_arg(fcinfo, 7)).value = arg8;
    (*fcinfo_arg(fcinfo, 7)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FunctionCall9Coll(
    flinfo: *mut FmgrInfo,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
    arg8: Datum,
    arg9: Datum,
) -> Datum {
    pg_func!(FunctionCall9Coll);
    LOCAL_FCINFO!(fcinfo, 9);
    let result: Datum;

    InitFunctionCallInfoData(fcinfo, flinfo, 9, collation, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = arg1;
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = arg2;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = arg3;
    (*fcinfo_arg(fcinfo, 2)).isnull = false;
    (*fcinfo_arg(fcinfo, 3)).value = arg4;
    (*fcinfo_arg(fcinfo, 3)).isnull = false;
    (*fcinfo_arg(fcinfo, 4)).value = arg5;
    (*fcinfo_arg(fcinfo, 4)).isnull = false;
    (*fcinfo_arg(fcinfo, 5)).value = arg6;
    (*fcinfo_arg(fcinfo, 5)).isnull = false;
    (*fcinfo_arg(fcinfo, 6)).value = arg7;
    (*fcinfo_arg(fcinfo, 6)).isnull = false;
    (*fcinfo_arg(fcinfo, 7)).value = arg8;
    (*fcinfo_arg(fcinfo, 7)).isnull = false;
    (*fcinfo_arg(fcinfo, 8)).value = arg9;
    (*fcinfo_arg(fcinfo, 8)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Check for null result, since caller is clearly not expecting one */
    if (*fcinfo).isnull {
        elog!(ERROR, "function %u returned NULL", (*flinfo).fn_oid);
    }

    return result;
}

/*
 * These are for invocation of a function identified by OID with a
 * directly-computed parameter list.  Note that neither arguments nor result
 * are allowed to be NULL.  These are essentially fmgr_info() followed
 * by FunctionCallN().  If the same function is to be invoked repeatedly,
 * do the fmgr_info() once and then use FunctionCallN().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall0Coll(functionId: Oid, collation: Oid) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall0Coll(flinfo.as_mut_ptr(), collation);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall1Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall1Coll(flinfo.as_mut_ptr(), collation, arg1);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall2Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall2Coll(flinfo.as_mut_ptr(), collation, arg1, arg2);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall3Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall3Coll(flinfo.as_mut_ptr(), collation, arg1, arg2, arg3);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall4Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall4Coll(flinfo.as_mut_ptr(), collation, arg1, arg2, arg3, arg4);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall5Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall5Coll(flinfo.as_mut_ptr(), collation, arg1, arg2, arg3, arg4, arg5);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall6Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall6Coll(
        flinfo.as_mut_ptr(),
        collation,
        arg1,
        arg2,
        arg3,
        arg4,
        arg5,
        arg6,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall7Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall7Coll(
        flinfo.as_mut_ptr(),
        collation,
        arg1,
        arg2,
        arg3,
        arg4,
        arg5,
        arg6,
        arg7,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall8Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
    arg8: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall8Coll(
        flinfo.as_mut_ptr(),
        collation,
        arg1,
        arg2,
        arg3,
        arg4,
        arg5,
        arg6,
        arg7,
        arg8,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidFunctionCall9Coll(
    functionId: Oid,
    collation: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
    arg7: Datum,
    arg8: Datum,
    arg9: Datum,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());

    return FunctionCall9Coll(
        flinfo.as_mut_ptr(),
        collation,
        arg1,
        arg2,
        arg3,
        arg4,
        arg5,
        arg6,
        arg7,
        arg8,
        arg9,
    );
}

/*
 * Special cases for convenient invocation of datatype I/O functions.
 */

/*
 * Call a previously-looked-up datatype input function.
 *
 * "str" may be NULL to indicate we are reading a NULL.  In this case
 * the caller should assume the result is NULL, but we'll call the input
 * function anyway if it's not strict.  So this is almost but not quite
 * the same as FunctionCall3.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InputFunctionCall(
    flinfo: *mut FmgrInfo,
    str: *mut c_char,
    typioparam: Oid,
    typmod: int32,
) -> Datum {
    pg_func!(InputFunctionCall);
    LOCAL_FCINFO!(fcinfo, 3);
    let result: Datum;

    if str.is_null() && (*flinfo).fn_strict {
        return 0 as Datum; /* just return null result */
    }

    InitFunctionCallInfoData(fcinfo, flinfo, 3, InvalidOid, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = CStringGetDatum(str);
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = ObjectIdGetDatum(typioparam);
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = Int32GetDatum(typmod);
    (*fcinfo_arg(fcinfo, 2)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Should get null result if and only if str is NULL */
    if str.is_null() {
        if !(*fcinfo).isnull {
            elog!(
                ERROR,
                "input function %u returned non-NULL",
                (*flinfo).fn_oid
            );
        }
    } else {
        if (*fcinfo).isnull {
            elog!(ERROR, "input function %u returned NULL", (*flinfo).fn_oid);
        }
    }

    return result;
}

/*
 * Call a previously-looked-up datatype input function, with non-exception
 * handling of "soft" errors.
 *
 * This is basically like InputFunctionCall, but the converted Datum is
 * returned into *result while the function result is true for success or
 * false for failure.  Also, the caller may pass an ErrorSaveContext node.
 *
 * If escontext points to an ErrorSaveContext, any "soft" errors detected by
 * the input function will be reported by filling the escontext struct and
 * returning false.  (The caller can choose to test SOFT_ERROR_OCCURRED(),
 * but checking the function result instead is usually cheaper.)
 *
 * If escontext does not point to an ErrorSaveContext, errors are reported
 * via ereport(ERROR), so that there is no functional difference from
 * InputFunctionCall; the result will always be true if control returns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InputFunctionCallSafe(
    flinfo: *mut FmgrInfo,
    str: *mut c_char,
    typioparam: Oid,
    typmod: int32,
    escontext: *mut Node,
    result: *mut Datum,
) -> bool {
    pg_func!(InputFunctionCallSafe);
    LOCAL_FCINFO!(fcinfo, 3);

    if str.is_null() && (*flinfo).fn_strict {
        *result = 0 as Datum; /* just return null result */
        return true;
    }

    InitFunctionCallInfoData(fcinfo, flinfo, 3, InvalidOid, escontext, null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = CStringGetDatum(str);
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = ObjectIdGetDatum(typioparam);
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = Int32GetDatum(typmod);
    (*fcinfo_arg(fcinfo, 2)).isnull = false;

    *result = FunctionCallInvoke(fcinfo);

    /* Result value is garbage, and could be null, if an error was reported */
    if SOFT_ERROR_OCCURRED(escontext) {
        return false;
    }

    /* Otherwise, should get null result if and only if str is NULL */
    if str.is_null() {
        if !(*fcinfo).isnull {
            elog!(
                ERROR,
                "input function %u returned non-NULL",
                (*flinfo).fn_oid
            );
        }
    } else {
        if (*fcinfo).isnull {
            elog!(ERROR, "input function %u returned NULL", (*flinfo).fn_oid);
        }
    }

    return true;
}

/*
 * Call a directly-named datatype input function, with non-exception
 * handling of "soft" errors.
 *
 * This is like InputFunctionCallSafe, except that it is given a direct
 * pointer to the C function to call.  We assume that that function is
 * strict.  Also, the function cannot be one that needs to
 * look at FmgrInfo, since there won't be any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DirectInputFunctionCallSafe(
    func: PGFunction,
    str: *mut c_char,
    typioparam: Oid,
    typmod: int32,
    escontext: *mut Node,
    result: *mut Datum,
) -> bool {
    pg_func!(DirectInputFunctionCallSafe);
    LOCAL_FCINFO!(fcinfo, 3);

    if str.is_null() {
        *result = 0 as Datum; /* just return null result */
        return true;
    }

    InitFunctionCallInfoData(fcinfo, null_mut(), 3, InvalidOid, escontext, null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = CStringGetDatum(str);
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = ObjectIdGetDatum(typioparam);
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = Int32GetDatum(typmod);
    (*fcinfo_arg(fcinfo, 2)).isnull = false;

    *result = func.unwrap_unchecked()(fcinfo);

    /* Result value is garbage, and could be null, if an error was reported */
    if SOFT_ERROR_OCCURRED(escontext) {
        return false;
    }

    /* Otherwise, shouldn't get null result */
    if (*fcinfo).isnull {
        elog!(
            ERROR,
            "input function %p returned NULL",
            transmute::<PGFunction, *mut c_void>(func)
        );
    }

    return true;
}

/*
 * Call a previously-looked-up datatype output function.
 *
 * Do not call this on NULL datums.
 *
 * This is currently little more than window dressing for FunctionCall1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OutputFunctionCall(flinfo: *mut FmgrInfo, val: Datum) -> *mut c_char {
    return DatumGetCString(FunctionCall1(flinfo, val));
}

/*
 * Call a previously-looked-up datatype binary-input function.
 *
 * "buf" may be NULL to indicate we are reading a NULL.  In this case
 * the caller should assume the result is NULL, but we'll call the receive
 * function anyway if it's not strict.  So this is almost but not quite
 * the same as FunctionCall3.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReceiveFunctionCall(
    flinfo: *mut FmgrInfo,
    buf: StringInfo,
    typioparam: Oid,
    typmod: int32,
) -> Datum {
    pg_func!(ReceiveFunctionCall);
    LOCAL_FCINFO!(fcinfo, 3);
    let result: Datum;

    if buf.is_null() && (*flinfo).fn_strict {
        return 0 as Datum; /* just return null result */
    }

    InitFunctionCallInfoData(fcinfo, flinfo, 3, InvalidOid, null_mut(), null_mut());

    (*fcinfo_arg(fcinfo, 0)).value = PointerGetDatum(buf);
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).value = ObjectIdGetDatum(typioparam);
    (*fcinfo_arg(fcinfo, 1)).isnull = false;
    (*fcinfo_arg(fcinfo, 2)).value = Int32GetDatum(typmod);
    (*fcinfo_arg(fcinfo, 2)).isnull = false;

    result = FunctionCallInvoke(fcinfo);

    /* Should get null result if and only if buf is NULL */
    if buf.is_null() {
        if !(*fcinfo).isnull {
            elog!(
                ERROR,
                "receive function %u returned non-NULL",
                (*flinfo).fn_oid
            );
        }
    } else {
        if (*fcinfo).isnull {
            elog!(ERROR, "receive function %u returned NULL", (*flinfo).fn_oid);
        }
    }

    return result;
}

/*
 * Call a previously-looked-up datatype binary-output function.
 *
 * Do not call this on NULL datums.
 *
 * This is little more than window dressing for FunctionCall1, but it does
 * guarantee a non-toasted result, which strictly speaking the underlying
 * function doesn't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendFunctionCall(flinfo: *mut FmgrInfo, val: Datum) -> *mut bytea {
    return DatumGetByteaP(FunctionCall1(flinfo, val));
}

/*
 * As above, for I/O functions identified by OID.  These are only to be used
 * in seldom-executed code paths.  They are not only slow but leak memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidInputFunctionCall(
    functionId: Oid,
    str: *mut c_char,
    typioparam: Oid,
    typmod: int32,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());
    return InputFunctionCall(flinfo.as_mut_ptr(), str, typioparam, typmod);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidOutputFunctionCall(functionId: Oid, val: Datum) -> *mut c_char {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());
    return OutputFunctionCall(flinfo.as_mut_ptr(), val);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidReceiveFunctionCall(
    functionId: Oid,
    buf: StringInfo,
    typioparam: Oid,
    typmod: int32,
) -> Datum {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());
    return ReceiveFunctionCall(flinfo.as_mut_ptr(), buf, typioparam, typmod);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OidSendFunctionCall(functionId: Oid, val: Datum) -> *mut bytea {
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();

    fmgr_info(functionId, flinfo.as_mut_ptr());
    return SendFunctionCall(flinfo.as_mut_ptr(), val);
}

/*-------------------------------------------------------------------------
 *		Support routines for toastable datatypes
 *-------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_detoast_datum(datum: *mut varlena) -> *mut varlena {
    if VARATT_IS_EXTENDED(datum) {
        return detoast_attr(datum);
    } else {
        return datum;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_detoast_datum_copy(datum: *mut varlena) -> *mut varlena {
    if VARATT_IS_EXTENDED(datum) {
        return detoast_attr(datum);
    } else {
        /* Make a modifiable copy of the varlena object */
        let len: Size = VARSIZE(datum);
        let result: *mut varlena = palloc(len) as *mut varlena;

        memcpy(result as *mut c_void, datum as *const c_void, len);
        return result;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_detoast_datum_slice(
    datum: *mut varlena,
    first: int32,
    count: int32,
) -> *mut varlena {
    /* Only get the specified portion from the toast rel */
    return detoast_attr_slice(datum, first, count);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_detoast_datum_packed(datum: *mut varlena) -> *mut varlena {
    if VARATT_IS_COMPRESSED(datum) || VARATT_IS_EXTERNAL(datum) {
        return detoast_attr(datum);
    } else {
        return datum;
    }
}

/*-------------------------------------------------------------------------
 *		Support routines for extracting info from fn_expr parse tree
 *
 * These are needed by polymorphic functions, which accept multiple possible
 * input types and need help from the parser to know what they've got.
 * Also, some functions might be interested in whether a parameter is constant.
 * Functions taking VARIADIC ANY also need to know about the VARIADIC keyword.
 *-------------------------------------------------------------------------
 */

/*
 * Get the actual type OID of the function return type
 *
 * Returns InvalidOid if information is not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_fn_expr_rettype(flinfo: *mut FmgrInfo) -> Oid {
    let expr: *mut Node;

    /*
     * can't return anything useful if we have no FmgrInfo or if its fn_expr
     * node has not been initialized
     */
    if flinfo.is_null() || (*flinfo).fn_expr.is_null() {
        return InvalidOid;
    }

    expr = (*flinfo).fn_expr;

    return exprType(expr);
}

/*
 * Get the actual type OID of a specific function argument (counting from 0)
 *
 * Returns InvalidOid if information is not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_fn_expr_argtype(flinfo: *mut FmgrInfo, argnum: c_int) -> Oid {
    /*
     * can't return anything useful if we have no FmgrInfo or if its fn_expr
     * node has not been initialized
     */
    if flinfo.is_null() || (*flinfo).fn_expr.is_null() {
        return InvalidOid;
    }

    return get_call_expr_argtype((*flinfo).fn_expr, argnum);
}

/*
 * Get the actual type OID of a specific function argument (counting from 0),
 * but working from the calling expression tree instead of FmgrInfo
 *
 * Returns InvalidOid if information is not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_call_expr_argtype(expr: *mut Node, argnum: c_int) -> Oid {
    let args: *mut List;
    let mut argtype: Oid;

    if expr.is_null() {
        return InvalidOid;
    }

    if IsA(expr, T_FuncExpr) {
        args = (*(expr as *mut FuncExpr)).args;
    } else if IsA(expr, T_OpExpr) {
        args = (*(expr as *mut OpExpr)).args;
    } else if IsA(expr, T_DistinctExpr) {
        args = (*(expr as *mut DistinctExpr)).args;
    } else if IsA(expr, T_ScalarArrayOpExpr) {
        args = (*(expr as *mut ScalarArrayOpExpr)).args;
    } else if IsA(expr, T_NullIfExpr) {
        args = (*(expr as *mut NullIfExpr)).args;
    } else if IsA(expr, T_WindowFunc) {
        args = (*(expr as *mut WindowFunc)).args;
    } else {
        return InvalidOid;
    }

    if argnum < 0 || argnum >= list_length(args) {
        return InvalidOid;
    }

    argtype = exprType(list_nth(args, argnum) as *mut Node);

    /*
     * special hack for ScalarArrayOpExpr: what the underlying function will
     * actually get passed is the element type of the array.
     */
    if IsA(expr, T_ScalarArrayOpExpr) && argnum == 1 {
        argtype = get_base_element_type(argtype);
    }

    return argtype;
}

/*
 * Find out whether a specific function argument is constant for the
 * duration of a query
 *
 * Returns false if information is not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_fn_expr_arg_stable(flinfo: *mut FmgrInfo, argnum: c_int) -> bool {
    /*
     * can't return anything useful if we have no FmgrInfo or if its fn_expr
     * node has not been initialized
     */
    if flinfo.is_null() || (*flinfo).fn_expr.is_null() {
        return false;
    }

    return get_call_expr_arg_stable((*flinfo).fn_expr, argnum);
}

/*
 * Find out whether a specific function argument is constant for the
 * duration of a query, but working from the calling expression tree
 *
 * Returns false if information is not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_call_expr_arg_stable(expr: *mut Node, argnum: c_int) -> bool {
    let args: *mut List;
    let arg: *mut Node;

    if expr.is_null() {
        return false;
    }

    if IsA(expr, T_FuncExpr) {
        args = (*(expr as *mut FuncExpr)).args;
    } else if IsA(expr, T_OpExpr) {
        args = (*(expr as *mut OpExpr)).args;
    } else if IsA(expr, T_DistinctExpr) {
        args = (*(expr as *mut DistinctExpr)).args;
    } else if IsA(expr, T_ScalarArrayOpExpr) {
        args = (*(expr as *mut ScalarArrayOpExpr)).args;
    } else if IsA(expr, T_NullIfExpr) {
        args = (*(expr as *mut NullIfExpr)).args;
    } else if IsA(expr, T_WindowFunc) {
        args = (*(expr as *mut WindowFunc)).args;
    } else {
        return false;
    }

    if argnum < 0 || argnum >= list_length(args) {
        return false;
    }

    arg = list_nth(args, argnum) as *mut Node;

    /*
     * Either a true Const or an external Param will have a value that doesn't
     * change during the execution of the query.  In future we might want to
     * consider other cases too, e.g. now().
     */
    if IsA(arg, T_Const) {
        return true;
    }
    if IsA(arg, T_Param) && (*(arg as *mut Param)).paramkind == PARAM_EXTERN {
        return true;
    }

    return false;
}

/*
 * Get the VARIADIC flag from the function invocation
 *
 * Returns false (the default assumption) if information is not available
 *
 * Note this is generally only of interest to VARIADIC ANY functions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_fn_expr_variadic(flinfo: *mut FmgrInfo) -> bool {
    let expr: *mut Node;

    /*
     * can't return anything useful if we have no FmgrInfo or if its fn_expr
     * node has not been initialized
     */
    if flinfo.is_null() || (*flinfo).fn_expr.is_null() {
        return false;
    }

    expr = (*flinfo).fn_expr;

    if IsA(expr, T_FuncExpr) {
        return (*(expr as *mut FuncExpr)).funcvariadic;
    } else {
        return false;
    }
}

/*
 * Set options to FmgrInfo of opclass support function.
 *
 * Opclass support functions are called outside of expressions.  Thanks to that
 * we can use fn_expr to store opclass options as bytea constant.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_fn_opclass_options(flinfo: *mut FmgrInfo, options: *mut bytea) {
    (*flinfo).fn_expr = makeConst(
        BYTEAOID as Oid,
        -1,
        InvalidOid,
        -1,
        PointerGetDatum(options),
        options.is_null(),
        false,
    ) as *mut Node;
}

/*
 * Check if options are defined for opclass support function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_fn_opclass_options(flinfo: *mut FmgrInfo) -> bool {
    if !flinfo.is_null() && !(*flinfo).fn_expr.is_null() && IsA((*flinfo).fn_expr, T_Const) {
        let expr: *mut Const = (*flinfo).fn_expr as *mut Const;

        if (*expr).consttype == BYTEAOID as Oid {
            return !(*expr).constisnull;
        }
    }
    return false;
}

/*
 * Get options for opclass support function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_fn_opclass_options(flinfo: *mut FmgrInfo) -> *mut bytea {
    pg_func!(get_fn_opclass_options);
    if !flinfo.is_null() && !(*flinfo).fn_expr.is_null() && IsA((*flinfo).fn_expr, T_Const) {
        let expr: *mut Const = (*flinfo).fn_expr as *mut Const;

        if (*expr).consttype == BYTEAOID as Oid {
            return if (*expr).constisnull {
                null_mut()
            } else {
                DatumGetByteaP((*expr).constvalue)
            };
        }
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        errmsg!("operator class options info is absent in function call context")
    );

    /* return NULL; -- ereport(ERROR) does not return */
}

/*-------------------------------------------------------------------------
 *		Support routines for procedural language implementations
 *-------------------------------------------------------------------------
 */

/*
 * Verify that a validator is actually associated with the language of a
 * particular function and that the user has access to both the language and
 * the function.  All validators should call this before doing anything
 * substantial.  Doing so ensures a user cannot achieve anything with explicit
 * calls to validators that he could not achieve with CREATE FUNCTION or by
 * simply calling an existing function.
 *
 * When this function returns false, callers should skip all validation work
 * and call PG_RETURN_VOID().  This never happens at present; it is reserved
 * for future expansion.
 *
 * In particular, checking that the validator corresponds to the function's
 * language allows untrusted language validators to assume they process only
 * superuser-chosen source code.  (Untrusted language call handlers, by
 * definition, do assume that.)  A user lacking the USAGE language privilege
 * would be unable to reach the validator through CREATE FUNCTION, so we check
 * that to block explicit calls as well.  Checking the EXECUTE privilege on
 * the function is often superfluous, because most users can clone the
 * function to get an executable copy.  It is meaningful against users with no
 * database TEMP right and no permanent schema CREATE right, thereby unable to
 * create any function.  Also, if the function tracks persistent state by
 * function OID or name, validating the original function might permit more
 * mischief than creating and validating a clone thereof.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckFunctionValidatorAccess(validatorOid: Oid, functionOid: Oid) -> bool {
    pg_func!(CheckFunctionValidatorAccess);
    let procTup: HeapTuple;
    let langTup: HeapTuple;
    let procStruct: Form_pg_proc;
    let langStruct: Form_pg_language;
    let mut aclresult: AclResult;

    /*
     * Get the function's pg_proc entry.  Throw a user-facing error for bad
     * OID, because validators can be called with user-specified OIDs.
     */
    procTup = SearchSysCache1(PROCOID, ObjectIdGetDatum(functionOid));
    if !HeapTupleIsValid(procTup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("function with OID %u does not exist", functionOid)
        );
    }
    procStruct = GETSTRUCT(procTup) as Form_pg_proc;

    /*
     * Fetch pg_language entry to know if this is the correct validation
     * function for that pg_proc entry.
     */
    langTup = SearchSysCache1(LANGOID, ObjectIdGetDatum((*procStruct).prolang));
    if !HeapTupleIsValid(langTup) {
        elog!(
            ERROR,
            "cache lookup failed for language %u",
            (*procStruct).prolang
        );
    }
    langStruct = GETSTRUCT(langTup) as Form_pg_language;

    if (*langStruct).lanvalidator != validatorOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "language validation function %u called for language %u instead of %u",
                validatorOid,
                (*procStruct).prolang,
                (*langStruct).lanvalidator
            )
        );
    }

    /* first validate that we have permissions to use the language */
    aclresult = object_aclcheck(
        LanguageRelationId as Oid,
        (*procStruct).prolang,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            OBJECT_LANGUAGE,
            NameStr(&raw const (*langStruct).lanname),
        );
    }

    /*
     * Check whether we are allowed to execute the function itself. If we can
     * execute it, there should be no possible side-effect of
     * compiling/validation that execution can't have.
     */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        functionOid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            OBJECT_FUNCTION,
            NameStr(&raw const (*procStruct).proname),
        );
    }

    ReleaseSysCache(procTup);
    ReleaseSysCache(langTup);

    return true;
}
