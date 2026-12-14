/*-------------------------------------------------------------------------
 *
 * functions.rs
 *	  Execution of SQL-language functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/functions.rs
 *
 * Ported from functions.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]
#![allow(non_camel_case_types)]

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(prepare_sql_fn_parse_info(_, _, _));
pg_check_decl!(sql_fn_parser_setup(_, _));
pg_check_decl!(fmgr_sql(_));
pg_check_decl!(check_sql_fn_statements(_));
pg_check_decl!(check_sql_fn_retval(_, _, _, _, _));
pg_check_decl!(CreateSQLFunctionDestReceiver());

/*
 * Specialized DestReceiver for collecting query output in a SQL function
 */
#[repr(C)]
struct DR_sqlfunction {
    pub_: DestReceiver,           /* publicly-known function pointers */
    tstore: *mut Tuplestorestate, /* where to put result tuples, or NULL */
    filter: *mut JunkFilter,      /* filter to convert tuple type */
}

/*
 * We have an execution_state record for each query in a function.  Each
 * record references a plantree for its query.  If the query is currently in
 * F_EXEC_RUN state then there's a QueryDesc too.
 *
 * The "next" fields chain together all the execution_state records generated
 * from a single original parsetree.  (There will only be more than one in
 * case of rule expansion of the original parsetree.)  The chain structure is
 * quite vestigial at this point, because we allocate the records in an array
 * for ease of memory management.  But we'll get rid of it some other day.
 */
type ExecStatus = c_uint;
const F_EXEC_START: ExecStatus = 0;
const F_EXEC_RUN: ExecStatus = 1;
const F_EXEC_DONE: ExecStatus = 2;

#[repr(C)]
struct execution_state {
    next: *mut execution_state,
    status: ExecStatus,
    setsResult: bool,       /* true if this query produces func's result */
    lazyEval: bool,         /* true if should fetch one row at a time */
    stmt: *mut PlannedStmt, /* plan for this query */
    qd: *mut QueryDesc,     /* null unless status == RUN */
}

/*
 * Data associated with a SQL-language function is kept in two main
 * data structures:
 *
 * 1. SQLFunctionHashEntry is a long-lived (potentially session-lifespan)
 * struct that holds all the info we need out of the function's pg_proc row.
 * In addition it holds pointers to CachedPlanSource(s) that manage creation
 * of plans for the query(s) within the function.  A SQLFunctionHashEntry is
 * potentially shared across multiple concurrent executions of the function,
 * so it must contain no execution-specific state; but its use_count must
 * reflect the number of SQLFunctionCache structs pointing at it.
 * If the function's pg_proc row is updated, we throw away and regenerate
 * the SQLFunctionHashEntry and subsidiary data.  (Also note that if the
 * function is polymorphic or used as a trigger, there is a separate
 * SQLFunctionHashEntry for each usage, so that we need consider only one
 * set of relevant data types.)  The struct itself is in memory managed by
 * funccache.c, and its subsidiary data is kept in one of two contexts:
 *	* pcontext ("parse context") holds the raw parse trees or Query trees
 *	  that we read from the pg_proc row.  These will be converted to
 *	  CachedPlanSources as they are needed.  Once the last one is converted,
 *	  pcontext can be freed.
 *	* hcontext ("hash context") holds everything else belonging to the
 *	  SQLFunctionHashEntry.
 *
 * 2. SQLFunctionCache is subsidiary data for a single FmgrInfo struct.
 * It is pointed to by the fn_extra field of the FmgrInfo struct, and is
 * always allocated in the FmgrInfo's fn_mcxt.  It holds a reference to
 * the CachedPlan for the current query, and other execution-specific data.
 * A few subsidiary items such as the ParamListInfo object are also kept
 * directly in fn_mcxt (which is also called fcontext here).  But most
 * subsidiary data is in jfcontext or subcontext.
 */

#[repr(C)]
struct SQLFunctionHashEntry {
    cfunc: CachedFunction, /* fields managed by funccache.c */

    fname: *mut c_char, /* function name (for error msgs) */
    src: *mut c_char,   /* function body text (for error msgs) */

    pinfo: SQLFunctionParseInfoPtr, /* data for parser callback hooks */
    argtyplen: *mut int16,          /* lengths of the input argument types */

    rettype: Oid,        /* actual return type */
    typlen: int16,       /* length of the return type */
    typbyval: bool,      /* true if return type is pass by value */
    returnsSet: bool,    /* true if returning multiple rows */
    returnsTuple: bool,  /* true if returning whole tuple result */
    readonly_func: bool, /* true to run in "read only" mode */
    prokind: c_char,     /* prokind from pg_proc row */

    rettupdesc: TupleDesc, /* result tuple descriptor */

    source_list: *mut List, /* RawStmts or Queries read from pg_proc */
    num_queries: c_int,     /* original length of source_list */
    raw_source: bool,       /* true if source_list contains RawStmts */

    plansource_list: *mut List, /* CachedPlanSources for fn's queries */

    pcontext: MemoryContext, /* memory context holding source_list */
    hcontext: MemoryContext, /* memory context holding all else */
}

#[repr(C)]
struct SQLFunctionCache {
    func: *mut SQLFunctionHashEntry, /* associated SQLFunctionHashEntry */

    active: bool,        /* are we executing this cache entry? */
    lazyEvalOK: bool,    /* true if lazyEval is safe */
    shutdown_reg: bool,  /* true if registered shutdown callback */
    lazyEval: bool,      /* true if using lazyEval for result query */
    randomAccess: bool,  /* true if tstore needs random access */
    ownSubcontext: bool, /* is subcontext really a separate context? */

    paramLI: ParamListInfo, /* Param list representing current args */

    tstore: *mut Tuplestorestate, /* where we accumulate result for a SRF */
    tscontext: MemoryContext,     /* memory context that tstore should be in */

    junkFilter: *mut JunkFilter, /* will be NULL if function returns VOID */
    jf_generation: c_int,        /* tracks whether junkFilter is up-to-date */

    /*
     * While executing a particular query within the function, cplan is the
     * CachedPlan we've obtained for that query, and eslist is a chain of
     * execution_state records for the individual plans within the CachedPlan.
     * If eslist is not NULL at entry to fmgr_sql, then we are resuming
     * execution of a lazyEval-mode set-returning function.
     *
     * next_query_index is the 0-based index of the next CachedPlanSource to
     * get a CachedPlan from.
     */
    cplan: *mut CachedPlan,  /* Plan for current query, if any */
    cowner: ResourceOwner,   /* CachedPlan is registered with this owner */
    next_query_index: c_int, /* index of next CachedPlanSource to run */

    eslist: *mut execution_state,  /* chain of execution_state records */
    esarray: *mut execution_state, /* storage for eslist */
    esarray_len: c_int,            /* allocated length of esarray[] */

    /* if positive, this is the 1-based index of the query we're processing */
    error_query_index: c_int,

    fcontext: MemoryContext, /* memory context holding this struct and all
                              * subsidiary data */
    jfcontext: MemoryContext,  /* subsidiary memory context holding
                                * junkFilter, result slot, and related data */
    subcontext: MemoryContext, /* subsidiary memory context for sub-executor */

    /* Callback to release our use-count on the SQLFunctionHashEntry */
    mcb: MemoryContextCallback,
}

type SQLFunctionCachePtr = *mut SQLFunctionCache;

/* Layouts as the C compiler gives them (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<DR_sqlfunction>() == 56);
const _: () = assert!(offset_of!(DR_sqlfunction, pub_) == 0);
const _: () = assert!(offset_of!(DR_sqlfunction, tstore) == 40);
const _: () = assert!(offset_of!(DR_sqlfunction, filter) == 48);
const _: () = assert!(size_of::<ExecStatus>() == 4);
const _: () = assert!(size_of::<execution_state>() == 32);
const _: () = assert!(offset_of!(execution_state, next) == 0);
const _: () = assert!(offset_of!(execution_state, status) == 8);
const _: () = assert!(offset_of!(execution_state, setsResult) == 12);
const _: () = assert!(offset_of!(execution_state, lazyEval) == 13);
const _: () = assert!(offset_of!(execution_state, stmt) == 16);
const _: () = assert!(offset_of!(execution_state, qd) == 24);
const _: () = assert!(size_of::<SQLFunctionHashEntry>() == 136);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, cfunc) == 0);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, fname) == 40);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, src) == 48);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, pinfo) == 56);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, argtyplen) == 64);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, rettype) == 72);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, typlen) == 76);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, typbyval) == 78);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, returnsSet) == 79);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, returnsTuple) == 80);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, readonly_func) == 81);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, prokind) == 82);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, rettupdesc) == 88);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, source_list) == 96);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, num_queries) == 104);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, raw_source) == 108);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, plansource_list) == 112);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, pcontext) == 120);
const _: () = assert!(offset_of!(SQLFunctionHashEntry, hcontext) == 128);
const _: () = assert!(size_of::<SQLFunctionCache>() == 152);
const _: () = assert!(offset_of!(SQLFunctionCache, func) == 0);
const _: () = assert!(offset_of!(SQLFunctionCache, active) == 8);
const _: () = assert!(offset_of!(SQLFunctionCache, lazyEvalOK) == 9);
const _: () = assert!(offset_of!(SQLFunctionCache, shutdown_reg) == 10);
const _: () = assert!(offset_of!(SQLFunctionCache, lazyEval) == 11);
const _: () = assert!(offset_of!(SQLFunctionCache, randomAccess) == 12);
const _: () = assert!(offset_of!(SQLFunctionCache, ownSubcontext) == 13);
const _: () = assert!(offset_of!(SQLFunctionCache, paramLI) == 16);
const _: () = assert!(offset_of!(SQLFunctionCache, tstore) == 24);
const _: () = assert!(offset_of!(SQLFunctionCache, tscontext) == 32);
const _: () = assert!(offset_of!(SQLFunctionCache, junkFilter) == 40);
const _: () = assert!(offset_of!(SQLFunctionCache, jf_generation) == 48);
const _: () = assert!(offset_of!(SQLFunctionCache, cplan) == 56);
const _: () = assert!(offset_of!(SQLFunctionCache, cowner) == 64);
const _: () = assert!(offset_of!(SQLFunctionCache, next_query_index) == 72);
const _: () = assert!(offset_of!(SQLFunctionCache, eslist) == 80);
const _: () = assert!(offset_of!(SQLFunctionCache, esarray) == 88);
const _: () = assert!(offset_of!(SQLFunctionCache, esarray_len) == 96);
const _: () = assert!(offset_of!(SQLFunctionCache, error_query_index) == 100);
const _: () = assert!(offset_of!(SQLFunctionCache, fcontext) == 104);
const _: () = assert!(offset_of!(SQLFunctionCache, jfcontext) == 112);
const _: () = assert!(offset_of!(SQLFunctionCache, subcontext) == 120);
const _: () = assert!(offset_of!(SQLFunctionCache, mcb) == 128);

/*
 * Prepare the SQLFunctionParseInfo struct for parsing a SQL function body
 *
 * This includes resolving actual types of polymorphic arguments.
 *
 * call_expr can be passed as NULL, but then we will fail if there are any
 * polymorphic arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prepare_sql_fn_parse_info(
    procedureTuple: HeapTuple,
    call_expr: *mut Node,
    inputCollation: Oid,
) -> SQLFunctionParseInfoPtr {
    pg_func!(prepare_sql_fn_parse_info);
    let pinfo: SQLFunctionParseInfoPtr;
    let procedureStruct: Form_pg_proc = GETSTRUCT(procedureTuple) as Form_pg_proc;
    let nargs: c_int;

    pinfo = palloc0_object::<SQLFunctionParseInfo>() as SQLFunctionParseInfoPtr;

    /* Function's name (only) can be used to qualify argument names */
    (*pinfo).fname = pstrdup(NameStr(&raw const (*procedureStruct).proname));

    /* Save the function's input collation */
    (*pinfo).collation = inputCollation;

    /*
     * Copy input argument types from the pg_proc entry, then resolve any
     * polymorphic types.
     */
    nargs = (*procedureStruct).pronargs as c_int;
    (*pinfo).nargs = nargs;
    if nargs > 0 {
        let argOidVect: *mut Oid;
        let mut argnum: c_int;

        argOidVect = palloc((nargs as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        memcpy(
            argOidVect as *mut c_void,
            (&raw const (*procedureStruct).proargtypes.values) as *const c_void,
            (nargs as Size).wrapping_mul(size_of::<Oid>()),
        );

        argnum = 0;
        while argnum < nargs {
            let mut argtype: Oid = *argOidVect.add(argnum as usize);

            if IsPolymorphicType(argtype) {
                argtype = get_call_expr_argtype(call_expr, argnum);
                if argtype == InvalidOid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!(
                            "could not determine actual type of argument declared %s",
                            format_type_be(*argOidVect.add(argnum as usize))
                        )
                    );
                }
                *argOidVect.add(argnum as usize) = argtype;
            }
            argnum += 1;
        }

        (*pinfo).argtypes = argOidVect;
    }

    /*
     * Collect names of arguments, too, if any
     */
    if nargs > 0 {
        let mut proargnames: Datum;
        let mut proargmodes: Datum;
        let n_arg_names: c_int;
        let mut isNull: bool = false;

        proargnames = SysCacheGetAttr(
            PROCNAMEARGSNSP,
            procedureTuple,
            Anum_pg_proc_proargnames as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            proargnames = PointerGetDatum(null_mut::<c_void>()); /* just to be sure */
        }

        proargmodes = SysCacheGetAttr(
            PROCNAMEARGSNSP,
            procedureTuple,
            Anum_pg_proc_proargmodes as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            proargmodes = PointerGetDatum(null_mut::<c_void>()); /* just to be sure */
        }

        n_arg_names =
            get_func_input_arg_names(proargnames, proargmodes, &raw mut (*pinfo).argnames);

        /* Paranoia: ignore the result if too few array entries */
        if n_arg_names < nargs {
            (*pinfo).argnames = null_mut();
        }
    } else {
        (*pinfo).argnames = null_mut();
    }

    pinfo
}

/*
 * Parser setup hook for parsing a SQL function body.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sql_fn_parser_setup(
    pstate: *mut ParseState,
    pinfo: SQLFunctionParseInfoPtr,
) {
    (*pstate).p_pre_columnref_hook = None;
    (*pstate).p_post_columnref_hook = Some(sql_fn_post_column_ref);
    (*pstate).p_paramref_hook = Some(sql_fn_param_ref);
    /* no need to use p_coerce_param_hook */
    (*pstate).p_ref_hook_state = pinfo as *mut c_void;
}

/*
 * sql_fn_post_column_ref		parser callback for ColumnRefs
 */
unsafe extern "C" fn sql_fn_post_column_ref(
    pstate: *mut ParseState,
    cref: *mut ColumnRef,
    var: *mut Node,
) -> *mut Node {
    let pinfo: SQLFunctionParseInfoPtr = (*pstate).p_ref_hook_state as SQLFunctionParseInfoPtr;
    let mut nnames: c_int;
    let field1: *mut Node;
    let mut subfield: *mut Node = null_mut();
    let name1: *const c_char;
    let mut name2: *const c_char = core::ptr::null();
    let mut param: *mut Node;

    /*
     * Never override a table-column reference.  This corresponds to
     * considering the parameter names to appear in a scope outside the
     * individual SQL commands, which is what we want.
     */
    if !var.is_null() {
        return null_mut();
    }

    /*----------
     * The allowed syntaxes are:
     *
     * A		A = parameter name
     * A.B		A = function name, B = parameter name
     *			OR: A = record-typed parameter name, B = field name
     *			(the first possibility takes precedence)
     * A.B.C	A = function name, B = record-typed parameter name,
     *			C = field name
     * A.*		Whole-row reference to composite parameter A.
     * A.B.*	Same, with A = function name, B = parameter name
     *
     * Here, it's sufficient to ignore the "*" in the last two cases --- the
     * main parser will take care of expanding the whole-row reference.
     *----------
     */
    nnames = list_length((*cref).fields);

    if nnames > 3 {
        return null_mut();
    }

    if IsA(*llast((*cref).fields), T_A_Star) {
        nnames -= 1;
    }

    field1 = *linitial((*cref).fields) as *mut Node;
    name1 = strVal(field1);
    if nnames > 1 {
        subfield = *lsecond((*cref).fields) as *mut Node;
        name2 = strVal(subfield);
    }

    if nnames == 3 {
        /*
         * Three-part name: if the first part doesn't match the function name,
         * we can fail immediately. Otherwise, look up the second part, and
         * take the third part to be a field reference.
         */
        if strcmp(name1, (*pinfo).fname) != 0 {
            return null_mut();
        }

        param = sql_fn_resolve_param_name(pinfo, name2, (*cref).location);

        subfield = *lthird((*cref).fields) as *mut Node;
        Assert!(IsA(subfield, T_String));
    } else if nnames == 2 && strcmp(name1, (*pinfo).fname) == 0 {
        /*
         * Two-part name with first part matching function name: first see if
         * second part matches any parameter name.
         */
        param = sql_fn_resolve_param_name(pinfo, name2, (*cref).location);

        if !param.is_null() {
            /* Yes, so this is a parameter reference, no subfield */
            subfield = null_mut();
        } else {
            /* No, so try to match as parameter name and subfield */
            param = sql_fn_resolve_param_name(pinfo, name1, (*cref).location);
        }
    } else {
        /* Single name, or parameter name followed by subfield */
        param = sql_fn_resolve_param_name(pinfo, name1, (*cref).location);
    }

    if param.is_null() {
        return null_mut(); /* No match */
    }

    if !subfield.is_null() {
        /*
         * Must be a reference to a field of a composite parameter; otherwise
         * ParseFuncOrColumn will return NULL, and we'll fail back at the
         * caller.
         */
        param = ParseFuncOrColumn(
            pstate,
            list_make1(subfield),
            list_make1(param),
            (*pstate).p_last_srf,
            null_mut(),
            false,
            (*cref).location,
        );
    }

    param
}

/*
 * sql_fn_param_ref		parser callback for ParamRefs ($n symbols)
 */
unsafe extern "C" fn sql_fn_param_ref(pstate: *mut ParseState, pref: *mut ParamRef) -> *mut Node {
    let pinfo: SQLFunctionParseInfoPtr = (*pstate).p_ref_hook_state as SQLFunctionParseInfoPtr;
    let paramno: c_int = (*pref).number;

    /* Check parameter number is valid */
    if paramno <= 0 || paramno > (*pinfo).nargs {
        return null_mut(); /* unknown parameter number */
    }

    sql_fn_make_param(pinfo, paramno, (*pref).location)
}

/*
 * sql_fn_make_param		construct a Param node for the given paramno
 */
unsafe fn sql_fn_make_param(
    pinfo: SQLFunctionParseInfoPtr,
    paramno: c_int,
    location: c_int,
) -> *mut Node {
    let param: *mut Param;

    param = makeNode::<Param>(T_Param);
    (*param).paramkind = PARAM_EXTERN;
    (*param).paramid = paramno;
    /* paramno is 1 to nargs: both callers check or construct it so */
    (*param).paramtype = *(*pinfo).argtypes.offset((paramno - 1) as isize);
    (*param).paramtypmod = -1;
    (*param).paramcollid = get_typcollation((*param).paramtype);
    (*param).location = location;

    /*
     * If we have a function input collation, allow it to override the
     * type-derived collation for parameter symbols.  (XXX perhaps this should
     * not happen if the type collation is not default?)
     */
    if OidIsValid((*pinfo).collation) && OidIsValid((*param).paramcollid) {
        (*param).paramcollid = (*pinfo).collation;
    }

    param as *mut Node
}

/*
 * Search for a function parameter of the given name; if there is one,
 * construct and return a Param node for it.  If not, return NULL.
 * Helper function for sql_fn_post_column_ref.
 */
unsafe fn sql_fn_resolve_param_name(
    pinfo: SQLFunctionParseInfoPtr,
    paramname: *const c_char,
    location: c_int,
) -> *mut Node {
    let mut i: c_int;

    if (*pinfo).argnames.is_null() {
        return null_mut();
    }

    i = 0;
    while i < (*pinfo).nargs {
        if !(*(*pinfo).argnames.add(i as usize)).is_null()
            && strcmp(*(*pinfo).argnames.add(i as usize), paramname) == 0
        {
            return sql_fn_make_param(pinfo, i + 1, location);
        }
        i += 1;
    }

    null_mut()
}

/*
 * Initialize the SQLFunctionCache for a SQL function
 */
unsafe fn init_sql_fcache(fcinfo: FunctionCallInfo, lazyEvalOK: bool) -> *mut SQLFunctionCache {
    let finfo: *mut FmgrInfo = (*fcinfo).flinfo;
    let func: *mut SQLFunctionHashEntry;
    let mut fcache: *mut SQLFunctionCache;

    /*
     * If this is the first execution for this FmgrInfo, set up a cache struct
     * (initially containing null pointers).  The cache must live as long as
     * the FmgrInfo, so it goes in fn_mcxt.  Also set up a memory context
     * callback that will be invoked when fn_mcxt is deleted.
     */
    fcache = (*finfo).fn_extra as *mut SQLFunctionCache;
    if fcache.is_null() {
        fcache = MemoryContextAllocZero((*finfo).fn_mcxt, size_of::<SQLFunctionCache>())
            as *mut SQLFunctionCache;
        (*fcache).fcontext = (*finfo).fn_mcxt;
        (*fcache).mcb.func = Some(RemoveSQLFunctionCache);
        (*fcache).mcb.arg = fcache as *mut c_void;
        MemoryContextRegisterResetCallback((*finfo).fn_mcxt, &raw mut (*fcache).mcb);
        (*finfo).fn_extra = fcache as *mut c_void;
    }

    /*
     * If the SQLFunctionCache is marked as active, we must have errored out
     * of a prior execution.  Reset state.  (It might seem that we could also
     * reach this during recursive invocation of a SQL function, but we won't
     * because that case won't involve re-use of the same FmgrInfo.)
     */
    if (*fcache).active {
        /*
         * In general, this stanza should clear all the same fields that
         * ShutdownSQLFunction would.  Note we must clear fcache->cplan
         * without doing ReleaseCachedPlan, because error cleanup from the
         * prior execution would have taken care of releasing that plan.
         * Likewise, if tstore is still set then it is pointing at garbage.
         */
        (*fcache).cplan = null_mut();
        (*fcache).eslist = null_mut();
        (*fcache).tstore = null_mut();
        (*fcache).shutdown_reg = false;
        (*fcache).active = false;
    }

    /*
     * If we are resuming execution of a set-returning function, just keep
     * using the same cache.  We do not ask funccache.c to re-validate the
     * SQLFunctionHashEntry: we want to run to completion using the function's
     * initial definition.
     */
    if !(*fcache).eslist.is_null() {
        Assert!(!(*fcache).func.is_null());
        return fcache;
    }

    /*
     * Look up, or re-validate, the long-lived hash entry.  Make the hash key
     * depend on the result of get_call_result_type() when that's composite,
     * so that we can safely assume that we'll build a new hash entry if the
     * composite rowtype changes.
     */
    func = cached_function_compile(
        fcinfo,
        (*fcache).func as *mut CachedFunction,
        Some(sql_compile_callback),
        Some(sql_delete_callback),
        size_of::<SQLFunctionHashEntry>(),
        true,
        false,
    ) as *mut SQLFunctionHashEntry;

    /*
     * Install the hash pointer in the SQLFunctionCache, and increment its use
     * count to reflect that.  If cached_function_compile gave us back a
     * different hash entry than we were using before, we must decrement that
     * one's use count.
     */
    if func != (*fcache).func {
        if !(*fcache).func.is_null() {
            Assert!((*(*fcache).func).cfunc.use_count > 0);
            (*(*fcache).func).cfunc.use_count = (*(*fcache).func).cfunc.use_count.wrapping_sub(1);
        }
        (*fcache).func = func;
        (*func).cfunc.use_count = (*func).cfunc.use_count.wrapping_add(1);
        /* Assume we need to rebuild the junkFilter */
        (*fcache).junkFilter = null_mut();
    }

    /*
     * We're beginning a new execution of the function, so convert params to
     * appropriate format.
     */
    postquel_sub_params(fcache, fcinfo);

    /* Also reset lazyEval state for the new execution. */
    (*fcache).lazyEvalOK = lazyEvalOK;
    (*fcache).lazyEval = false;

    /* Also reset data about where we are in the function. */
    (*fcache).eslist = null_mut();
    (*fcache).next_query_index = 0;
    (*fcache).error_query_index = 0;

    fcache
}

/*
 * Set up the per-query execution_state records for the next query within
 * the SQL function.
 *
 * Returns true if successful, false if there are no more queries.
 */
unsafe fn init_execution_state(fcache: SQLFunctionCachePtr) -> bool {
    pg_func!(init_execution_state);
    let plansource: *mut CachedPlanSource;
    let mut preves: *mut execution_state = null_mut();
    let mut lasttages: *mut execution_state = null_mut();
    let nstmts: c_int;
    let mut lc: *mut ListCell;

    /*
     * Clean up after previous query, if there was one.
     */
    if !(*fcache).cplan.is_null() {
        ReleaseCachedPlan((*fcache).cplan, (*fcache).cowner);
        (*fcache).cplan = null_mut();
    }
    (*fcache).eslist = null_mut();

    /*
     * Get the next CachedPlanSource, or stop if there are no more.  We might
     * need to create the next CachedPlanSource; if so, advance
     * error_query_index first, so that errors detected in prepare_next_query
     * are blamed on the right statement.
     */
    if (*fcache).next_query_index >= list_length((*(*fcache).func).plansource_list) {
        if (*fcache).next_query_index >= (*(*fcache).func).num_queries {
            return false;
        }
        (*fcache).error_query_index = (*fcache).error_query_index.wrapping_add(1);
        prepare_next_query((*fcache).func);
    } else {
        (*fcache).error_query_index = (*fcache).error_query_index.wrapping_add(1);
    }

    plansource = list_nth(
        (*(*fcache).func).plansource_list,
        (*fcache).next_query_index,
    ) as *mut CachedPlanSource;
    (*fcache).next_query_index = (*fcache).next_query_index.wrapping_add(1);

    /*
     * Generate plans for the query or queries within this CachedPlanSource.
     * Register the CachedPlan with the current resource owner.  (Saving
     * cowner here is mostly paranoia, but this way we needn't assume that
     * CurrentResourceOwner will be the same when ShutdownSQLFunction runs.)
     */
    (*fcache).cowner = CurrentResourceOwner;
    (*fcache).cplan = GetCachedPlan(plansource, (*fcache).paramLI, (*fcache).cowner, null_mut());

    /*
     * If necessary, make esarray[] bigger to hold the needed state.
     */
    nstmts = list_length((*(*fcache).cplan).stmt_list);
    if nstmts > (*fcache).esarray_len {
        if (*fcache).esarray.is_null() {
            (*fcache).esarray = MemoryContextAlloc(
                (*fcache).fcontext,
                size_of::<execution_state>().wrapping_mul(nstmts as Size),
            ) as *mut execution_state;
        } else {
            (*fcache).esarray =
                repalloc_array::<execution_state>((*fcache).esarray, nstmts as Size);
        }
        (*fcache).esarray_len = nstmts;
    }

    /*
     * Build execution_state list to match the number of contained plans.
     */
    foreach!(lc, (*(*fcache).cplan).stmt_list, lc__state, {
        let stmt: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, lc);
        let newes: *mut execution_state;

        /*
         * Precheck all commands for validity in a function.  This should
         * generally match the restrictions spi.c applies.
         */
        if (*stmt).commandType == CMD_UTILITY {
            if IsA((*stmt).utilityStmt, T_CopyStmt)
                && (*((*stmt).utilityStmt as *mut CopyStmt)).filename.is_null()
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot COPY to/from client in an SQL function")
                );
            }

            if IsA((*stmt).utilityStmt, T_TransactionStmt) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    /* translator: %s is a SQL statement name */
                    errmsg!(
                        "%s is not allowed in an SQL function",
                        CreateCommandName((*stmt).utilityStmt)
                    )
                );
            }
        }

        if (*(*fcache).func).readonly_func && !CommandIsReadOnly(stmt) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /* translator: %s is a SQL statement name */
                errmsg!(
                    "%s is not allowed in a non-volatile function",
                    CreateCommandName(stmt as *mut Node)
                )
            );
        }

        /* OK, build the execution_state for this query */
        newes = (*fcache)
            .esarray
            .add(foreach_current_index!(lc__state) as usize);
        if !preves.is_null() {
            (*preves).next = newes;
        } else {
            (*fcache).eslist = newes;
        }

        (*newes).next = null_mut();
        (*newes).status = F_EXEC_START;
        (*newes).setsResult = false; /* might change below */
        (*newes).lazyEval = false; /* might change below */
        (*newes).stmt = stmt;
        (*newes).qd = null_mut();

        if (*stmt).canSetTag {
            lasttages = newes;
        }

        preves = newes;
    });

    /*
     * If this isn't the last CachedPlanSource, we're done here.  Otherwise,
     * we need to prepare information about how to return the results.
     */
    if (*fcache).next_query_index < (*(*fcache).func).num_queries {
        return true;
    }

    /*
     * Construct a JunkFilter we can use to coerce the returned rowtype to the
     * desired form, unless the result type is VOID, in which case there's
     * nothing to coerce to.  (XXX Frequently, the JunkFilter isn't doing
     * anything very interesting, but much of this module expects it to be
     * there anyway.)
     *
     * Normally we can re-use the JunkFilter across executions, but if the
     * plan for the last CachedPlanSource changed, we'd better rebuild it.
     *
     * The JunkFilter, its result slot, and its tupledesc are kept in a
     * subsidiary memory context so that we can free them easily when needed.
     */
    if (*(*fcache).func).rettype != VOIDOID as Oid
        && ((*fcache).junkFilter.is_null()
            || (*fcache).jf_generation != (*(*fcache).cplan).generation)
    {
        let slot: *mut TupleTableSlot;
        let resulttlist: *mut List;
        let oldcontext: MemoryContext;

        /* Create or reset the jfcontext */
        if (*fcache).jfcontext.is_null() {
            (*fcache).jfcontext = AllocSetContextCreate(
                (*fcache).fcontext,
                c"SQL function junkfilter",
                /* ALLOCSET_SMALL_SIZES */
                ALLOCSET_SMALL_MINSIZE as Size,
                ALLOCSET_SMALL_INITSIZE as Size,
                ALLOCSET_SMALL_MAXSIZE as Size,
            );
        } else {
            MemoryContextReset((*fcache).jfcontext);
        }
        oldcontext = MemoryContextSwitchTo((*fcache).jfcontext);

        slot = MakeSingleTupleTableSlot(null_mut(), &raw const TTSOpsMinimalTuple);

        /*
         * Re-fetch the (possibly modified) output tlist of the final
         * statement.  By this point, we should have thrown an error if there
         * is not one.
         */
        resulttlist = get_sql_fn_result_tlist((*plansource).query_list);

        /*
         * If the result is composite, *and* we are returning the whole tuple
         * result, we need to insert nulls for any dropped columns.  In the
         * single-column-result case, there might be dropped columns within
         * the composite column value, but it's not our problem here.  There
         * should be no resjunk entries in resulttlist, so in the second case
         * the JunkFilter is certainly a no-op.
         */
        if !(*(*fcache).func).rettupdesc.is_null() && (*(*fcache).func).returnsTuple {
            (*fcache).junkFilter =
                ExecInitJunkFilterConversion(resulttlist, (*(*fcache).func).rettupdesc, slot);
        } else {
            (*fcache).junkFilter = ExecInitJunkFilter(resulttlist, slot);
        }

        /*
         * The resulttlist tree belongs to the plancache and might disappear
         * underneath us due to plancache invalidation.  While we could
         * forestall that by copying it, that'd just be a waste of cycles,
         * because the junkfilter doesn't need it anymore.  (It'd only be used
         * by ExecFindJunkAttribute(), which we don't use here.)  To ensure
         * there's not a dangling pointer laying about, clear the junkFilter's
         * pointer.
         */
        (*(*fcache).junkFilter).jf_targetList = NIL;

        /* Make sure output rowtype is properly blessed */
        if (*(*fcache).func).returnsTuple {
            BlessTupleDesc((*(*(*fcache).junkFilter).jf_resultSlot).tts_tupleDescriptor);
        }

        /* Mark the JunkFilter as up-to-date */
        (*fcache).jf_generation = (*(*fcache).cplan).generation;

        MemoryContextSwitchTo(oldcontext);
    }

    if (*(*fcache).func).returnsSet
        && !(*(*fcache).func).returnsTuple
        && type_is_rowtype((*(*fcache).func).rettype)
    {
        /*
         * Returning rowtype as if it were scalar --- materialize won't work.
         * Right now it's sufficient to override any caller preference for
         * materialize mode, but this might need more work in future.
         */
        (*fcache).lazyEvalOK = true;
    }

    /*
     * Mark the last canSetTag query as delivering the function result; then,
     * if it is a plain SELECT, mark it for lazy evaluation. If it's not a
     * SELECT we must always run it to completion.
     *
     * Note: at some point we might add additional criteria for whether to use
     * lazy eval.  However, we should prefer to use it whenever the function
     * doesn't return set, since fetching more than one row is useless in that
     * case.
     *
     * Note: don't set setsResult if the function returns VOID, as evidenced
     * by not having made a junkfilter.  This ensures we'll throw away any
     * output from the last statement in such a function.
     */
    if !lasttages.is_null() && !(*fcache).junkFilter.is_null() {
        (*lasttages).setsResult = true;
        if (*fcache).lazyEvalOK
            && (*(*lasttages).stmt).commandType == CMD_SELECT
            && !(*(*lasttages).stmt).hasModifyingCTE
        {
            /* fcache->lazyEval = lasttages->lazyEval = true; */
            (*lasttages).lazyEval = true;
            (*fcache).lazyEval = true;
        }
    }

    true
}

/*
 * Convert the SQL function's next query from source form (RawStmt or Query)
 * into a CachedPlanSource.  If it's the last query, also determine whether
 * the function returnsTuple.
 */
unsafe fn prepare_next_query(func: *mut SQLFunctionHashEntry) {
    let qindex: c_int;
    let islast: bool;
    let plansource: *mut CachedPlanSource;
    let queryTree_list: *mut List;
    let oldcontext: MemoryContext;

    /* Which query should we process? */
    qindex = list_length((*func).plansource_list);
    Assert!(qindex < (*func).num_queries); /* else caller error */
    islast = qindex.wrapping_add(1) >= (*func).num_queries;

    /*
     * Parse and/or rewrite the query, creating a CachedPlanSource that holds
     * a copy of the original parsetree.  Note fine point: we make a copy of
     * each original parsetree to ensure that the source_list in pcontext
     * remains unmodified during parse analysis and rewrite.  This is normally
     * unnecessary, but we have to do it in case an error is raised during
     * parse analysis.  Otherwise, a fresh attempt to execute the function
     * will arrive back here and try to work from a corrupted source_list.
     */
    if !(*func).raw_source {
        /* Source queries are already parse-analyzed */
        let mut parsetree: *mut Query =
            list_nth_node::<Query>(T_Query, (*func).source_list, qindex);

        parsetree = copyObject(parsetree);
        plansource = CreateCachedPlanForQuery(
            parsetree,
            (*func).src,
            CreateCommandTag(parsetree as *mut Node),
        );
        AcquireRewriteLocks(parsetree, true, false);
        queryTree_list = pg_rewrite_query(parsetree);
    } else {
        /* Source queries are raw parsetrees */
        let mut parsetree: *mut RawStmt =
            list_nth_node::<RawStmt>(T_RawStmt, (*func).source_list, qindex);

        parsetree = copyObject(parsetree);
        plansource = CreateCachedPlan(parsetree, (*func).src, CreateCommandTag((*parsetree).stmt));
        queryTree_list = pg_analyze_and_rewrite_withcb(
            parsetree,
            (*func).src,
            /*
             * (ParserSetupHook) sql_fn_parser_setup: the C casts the
             * function, whose second parameter is a SQLFunctionParseInfoPtr,
             * to the hook's type, whose second parameter is a void *.
             */
            Some(core::mem::transmute::<
                unsafe extern "C" fn(*mut ParseState, SQLFunctionParseInfoPtr),
                unsafe extern "C" fn(*mut ParseState, *mut c_void),
            >(sql_fn_parser_setup)),
            (*func).pinfo as *mut c_void,
            null_mut(),
        );
    }

    /*
     * Check that there are no statements we don't want to allow.
     */
    check_sql_fn_statement(queryTree_list);

    /*
     * If this is the last query, check that the function returns the type it
     * claims to.  Although in simple cases this was already done when the
     * function was defined, we have to recheck because database objects used
     * in the function's queries might have changed type.  We'd have to
     * recheck anyway if the function had any polymorphic arguments. Moreover,
     * check_sql_stmt_retval takes care of injecting any required column type
     * coercions.  (But we don't ask it to insert nulls for dropped columns;
     * the junkfilter handles that.)
     *
     * Note: we set func->returnsTuple according to whether we are returning
     * the whole tuple result or just a single column.  In the latter case we
     * clear returnsTuple because we need not act different from the scalar
     * result case, even if it's a rowtype column.  (However, we have to force
     * lazy eval mode in that case; otherwise we'd need extra code to expand
     * the rowtype column into multiple columns, since we have no way to
     * notify the caller that it should do that.)
     */
    if islast {
        (*func).returnsTuple = check_sql_stmt_retval(
            queryTree_list,
            (*func).rettype,
            (*func).rettupdesc,
            (*func).prokind,
            false,
        );
    }

    /*
     * Now that check_sql_stmt_retval has done its thing, we can complete plan
     * cache entry creation.
     */
    CompleteCachedPlan(
        plansource,
        queryTree_list,
        null_mut(),
        null_mut(),
        0,
        /*
         * (ParserSetupHook) sql_fn_parser_setup: the same cast as above.
         */
        Some(core::mem::transmute::<
            unsafe extern "C" fn(*mut ParseState, SQLFunctionParseInfoPtr),
            unsafe extern "C" fn(*mut ParseState, *mut c_void),
        >(sql_fn_parser_setup)),
        (*func).pinfo as *mut c_void,
        CURSOR_OPT_PARALLEL_OK | CURSOR_OPT_NO_SCROLL,
        false,
    );

    /*
     * Install post-rewrite hook.  Its arg is the hash entry if this is the
     * last statement, else NULL.
     */
    SetPostRewriteHook(
        plansource,
        Some(sql_postrewrite_callback),
        if islast {
            func as *mut c_void
        } else {
            null_mut()
        },
    );

    /*
     * While the CachedPlanSources can take care of themselves, our List
     * pointing to them had better be in the hcontext.
     */
    oldcontext = MemoryContextSwitchTo((*func).hcontext);
    (*func).plansource_list = lappend((*func).plansource_list, plansource as *mut c_void);
    MemoryContextSwitchTo(oldcontext);

    /*
     * As soon as we've linked the CachedPlanSource into the list, mark it as
     * "saved".
     */
    SaveCachedPlan(plansource);

    /*
     * Finally, if this was the last statement, we can flush the pcontext with
     * the original query trees; they're all safely copied into
     * CachedPlanSources now.
     */
    if islast {
        (*func).source_list = NIL; /* avoid dangling pointer */
        MemoryContextDelete((*func).pcontext);
        (*func).pcontext = null_mut();
    }
}

/*
 * Fill a new SQLFunctionHashEntry.
 *
 * The passed-in "cfunc" struct is expected to be zeroes, except
 * for the CachedFunction fields, which we don't touch here.
 *
 * We expect to be called in a short-lived memory context (typically a
 * query's per-tuple context).  Data that is to be part of the hash entry
 * must be copied into the hcontext or pcontext as appropriate.
 */
#[allow(unused_variables)]
unsafe extern "C" fn sql_compile_callback(
    fcinfo: FunctionCallInfo,
    procedureTuple: HeapTuple,
    hashkey: *const CachedFunctionHashKey,
    cfunc: *mut CachedFunction,
    forValidator: bool,
) {
    pg_func!(sql_compile_callback);
    let func: *mut SQLFunctionHashEntry = cfunc as *mut SQLFunctionHashEntry;
    let procedureStruct: Form_pg_proc = GETSTRUCT(procedureTuple) as Form_pg_proc;
    let mut comperrcontext: ErrorContextCallback = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    }; /* uninitialized in the C */
    let hcontext: MemoryContext;
    let pcontext: MemoryContext;
    let oldcontext: MemoryContext = CurrentMemoryContext;
    let mut rettype: Oid = InvalidOid;
    let mut rettupdesc: TupleDesc = null_mut();
    let mut tmp: Datum;
    let mut isNull: bool = false;
    let source_list: *mut List;

    /*
     * Setup error traceback support for ereport() during compile.  (This is
     * mainly useful for reporting parse errors from pg_parse_query.)
     */
    comperrcontext.callback = Some(sql_compile_error_callback);
    comperrcontext.arg = func as *mut c_void;
    comperrcontext.previous = error_context_stack;
    error_context_stack = &raw mut comperrcontext;

    /*
     * Create the hash entry's memory context.  For now it's a child of the
     * caller's context, so that it will go away if we fail partway through.
     */
    hcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SQL function",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    /*
     * Create the not-as-long-lived pcontext.  We make this a child of
     * hcontext so that it doesn't require separate deletion.
     */
    pcontext = AllocSetContextCreate(
        hcontext,
        c"SQL function parse trees",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    (*func).pcontext = pcontext;

    /*
     * copy function name immediately for use by error reporting callback, and
     * for use as memory context identifier
     */
    (*func).fname = MemoryContextStrdup(hcontext, NameStr(&raw const (*procedureStruct).proname));
    MemoryContextSetIdentifier(hcontext, (*func).fname);

    /*
     * Resolve any polymorphism, obtaining the actual result type, and the
     * corresponding tupdesc if it's a rowtype.
     */
    let _ = get_call_result_type(fcinfo, &raw mut rettype, &raw mut rettupdesc);

    (*func).rettype = rettype;
    if !rettupdesc.is_null() {
        MemoryContextSwitchTo(hcontext);
        (*func).rettupdesc = CreateTupleDescCopy(rettupdesc);
        MemoryContextSwitchTo(oldcontext);
    }

    /* Fetch the typlen and byval info for the result type */
    get_typlenbyval(rettype, &raw mut (*func).typlen, &raw mut (*func).typbyval);

    /* Remember whether we're returning setof something */
    (*func).returnsSet = (*procedureStruct).proretset;

    /* Remember if function is STABLE/IMMUTABLE */
    (*func).readonly_func =
        (*procedureStruct).provolatile as c_int != PROVOLATILE_VOLATILE as c_int;

    /* Remember routine kind */
    (*func).prokind = (*procedureStruct).prokind;

    /*
     * We need the actual argument types to pass to the parser.  Also make
     * sure that parameter symbols are considered to have the function's
     * resolved input collation.
     */
    MemoryContextSwitchTo(hcontext);
    (*func).pinfo = prepare_sql_fn_parse_info(
        procedureTuple,
        (*(*fcinfo).flinfo).fn_expr,
        PG_GET_COLLATION(fcinfo),
    );
    MemoryContextSwitchTo(oldcontext);

    /*
     * Now that we have the resolved argument types, collect their typlens for
     * use in postquel_sub_params.
     */
    (*func).argtyplen = MemoryContextAlloc(
        hcontext,
        ((*(*func).pinfo).nargs as Size).wrapping_mul(size_of::<int16>()),
    ) as *mut int16;
    let mut i: c_int = 0;
    while i < (*(*func).pinfo).nargs {
        *(*func).argtyplen.add(i as usize) = get_typlen(*(*(*func).pinfo).argtypes.add(i as usize));
        i += 1;
    }

    /*
     * And of course we need the function body text.
     */
    tmp = SysCacheGetAttrNotNull(PROCOID, procedureTuple, Anum_pg_proc_prosrc as AttrNumber);
    (*func).src = MemoryContextStrdup(hcontext, TextDatumGetCString(tmp));

    /* If we have prosqlbody, pay attention to that not prosrc. */
    tmp = SysCacheGetAttr(
        PROCOID,
        procedureTuple,
        Anum_pg_proc_prosqlbody as AttrNumber,
        &raw mut isNull,
    );
    if !isNull {
        /* Source queries are already parse-analyzed */
        let n: *mut Node;

        n = stringToNode(TextDatumGetCString(tmp)) as *mut Node;
        if IsA(n, T_List) {
            source_list = linitial_node::<List>(T_List, castNode::<List, Node>(T_List, n));
        } else {
            source_list = list_make1(n);
        }
        (*func).raw_source = false;
    } else {
        /* Source queries are raw parsetrees */
        source_list = pg_parse_query((*func).src);
        (*func).raw_source = true;
    }

    /*
     * Note: we must save the number of queries so that we'll still remember
     * how many there are after we discard source_list.
     */
    (*func).num_queries = list_length(source_list);

    /*
     * Edge case: empty function body is OK only if it returns VOID.  Normally
     * we validate that the last statement returns the right thing in
     * check_sql_stmt_retval, but we'll never reach that if there's no last
     * statement.
     */
    if (*func).num_queries == 0 && rettype != VOIDOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!(
                "return type mismatch in function declared to return %s",
                format_type_be(rettype)
            ),
            errdetail!(
                "Function's final statement must be SELECT or INSERT/UPDATE/DELETE/MERGE RETURNING."
            )
        );
    }

    /* Save the source trees in pcontext for now. */
    MemoryContextSwitchTo(pcontext);
    (*func).source_list = copyObject(source_list);
    MemoryContextSwitchTo(oldcontext);

    /*
     * We now have a fully valid hash entry, so reparent hcontext under
     * CacheMemoryContext to make all the subsidiary data long-lived, and only
     * then install the hcontext link so that sql_delete_callback will know to
     * delete it.
     */
    MemoryContextSetParent(hcontext, CacheMemoryContext);
    (*func).hcontext = hcontext;

    error_context_stack = comperrcontext.previous;
}

/*
 * Deletion callback used by funccache.c.
 *
 * Free any free-able subsidiary data of cfunc, but not the
 * struct CachedFunction itself.
 */
unsafe extern "C" fn sql_delete_callback(cfunc: *mut CachedFunction) {
    let func: *mut SQLFunctionHashEntry = cfunc as *mut SQLFunctionHashEntry;
    let mut lc: *mut ListCell;

    /* Release the CachedPlanSources */
    foreach!(lc, (*func).plansource_list, {
        let plansource: *mut CachedPlanSource = *lfirst(lc) as *mut CachedPlanSource;

        DropCachedPlan(plansource);
    });
    (*func).plansource_list = NIL;

    /*
     * If we have an hcontext, free it, thereby getting rid of all subsidiary
     * data.  (If we still have a pcontext, this gets rid of that too.)
     */
    if !(*func).hcontext.is_null() {
        MemoryContextDelete((*func).hcontext);
    }
    (*func).hcontext = null_mut();
}

/*
 * Post-rewrite callback used by plancache.c.
 *
 * This must match the processing that prepare_next_query() does between
 * rewriting and calling CompleteCachedPlan().
 */
unsafe extern "C" fn sql_postrewrite_callback(querytree_list: *mut List, arg: *mut c_void) {
    pg_func!(sql_postrewrite_callback);

    /*
     * Check that there are no statements we don't want to allow.  (Presently,
     * there's no real point in this because the result can't change from what
     * we saw originally.  But it's cheap and maybe someday it will matter.)
     */
    check_sql_fn_statement(querytree_list);

    /*
     * If this is the last query, we must re-do what check_sql_stmt_retval did
     * to its targetlist.  Also check that returnsTuple didn't change (it
     * probably cannot, but be cautious).
     */
    if !arg.is_null() {
        let func: *mut SQLFunctionHashEntry = arg as *mut SQLFunctionHashEntry;
        let returnsTuple: bool;

        returnsTuple = check_sql_stmt_retval(
            querytree_list,
            (*func).rettype,
            (*func).rettupdesc,
            (*func).prokind,
            false,
        );
        if returnsTuple != (*func).returnsTuple {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cached plan must not change result type")
            );
        }
    }
}

/* Start up execution of one execution_state node */
unsafe fn postquel_start(es: *mut execution_state, fcache: SQLFunctionCachePtr) {
    let dest: *mut DestReceiver;
    let oldcontext: MemoryContext = CurrentMemoryContext;

    Assert!((*es).qd.is_null());

    /* Caller should have ensured a suitable snapshot is active */
    Assert!(ActiveSnapshotSet());

    /*
     * In lazyEval mode for a SRF, we must run the sub-executor in a child of
     * fcontext, so that it can survive across multiple calls to fmgr_sql.
     * (XXX in the case of a long-lived FmgrInfo, this policy potentially
     * causes memory leakage, but it's not very clear where we could keep
     * stuff instead.  Fortunately, there are few if any cases where
     * set-returning functions are invoked via FmgrInfos that would outlive
     * the calling query.)  Otherwise, we're going to run it to completion
     * before exiting fmgr_sql, so it can perfectly well run in the caller's
     * context.
     */
    if (*es).lazyEval && (*(*fcache).func).returnsSet {
        (*fcache).subcontext = AllocSetContextCreate(
            (*fcache).fcontext,
            c"SQL function execution",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        (*fcache).ownSubcontext = true;
    } else if (*(*es).stmt).commandType == CMD_UTILITY {
        /*
         * The code path using a sub-executor is pretty good about cleaning up
         * cruft, since the executor will make its own sub-context.  We don't
         * really need an additional layer of sub-context in that case.
         * However, if this is a utility statement, it won't make its own
         * sub-context, so it seems advisable to make one that we can free on
         * completion.
         */
        (*fcache).subcontext = AllocSetContextCreate(
            CurrentMemoryContext,
            c"SQL function execution",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        (*fcache).ownSubcontext = true;
    } else {
        (*fcache).subcontext = CurrentMemoryContext;
        (*fcache).ownSubcontext = false;
    }

    /*
     * Build a tuplestore if needed, that is if it's a set-returning function
     * and we're producing the function result without using lazyEval mode.
     */
    if (*es).setsResult {
        Assert!((*fcache).tstore.is_null());
        if (*(*fcache).func).returnsSet && !(*es).lazyEval {
            MemoryContextSwitchTo((*fcache).tscontext);
            (*fcache).tstore = tuplestore_begin_heap((*fcache).randomAccess, false, work_mem);
        }
    }

    /* Switch into the selected subcontext (might be a no-op) */
    MemoryContextSwitchTo((*fcache).subcontext);

    /*
     * If this query produces the function result, collect its output using
     * our custom DestReceiver; else discard any output.
     */
    if (*es).setsResult {
        let myState: *mut DR_sqlfunction;

        dest = CreateDestReceiver(DestSQLFunction);
        /* pass down the needed info to the dest receiver routines */
        myState = dest as *mut DR_sqlfunction;
        Assert!((*myState).pub_.mydest == DestSQLFunction);
        (*myState).tstore = (*fcache).tstore; /* might be NULL */
        (*myState).filter = (*fcache).junkFilter;

        /* Make very sure the junkfilter's result slot is empty */
        ExecClearTuple((*(*fcache).junkFilter).jf_resultSlot);
    } else {
        dest = None_Receiver;
    }

    (*es).qd = CreateQueryDesc(
        (*es).stmt,
        (*(*fcache).func).src,
        GetActiveSnapshot(),
        InvalidSnapshot,
        dest,
        (*fcache).paramLI,
        if !(*es).qd.is_null() {
            (*(*es).qd).queryEnv
        } else {
            null_mut()
        },
        0,
    );

    /* Utility commands don't need Executor. */
    if (*(*es).qd).operation != CMD_UTILITY {
        /*
         * In lazyEval mode, do not let the executor set up an AfterTrigger
         * context.  This is necessary not just an optimization, because we
         * mustn't exit from the function execution with a stacked
         * AfterTrigger level still active.  We are careful not to select
         * lazyEval mode for any statement that could possibly queue triggers.
         */
        let eflags: c_int;

        if (*es).lazyEval {
            eflags = EXEC_FLAG_SKIP_TRIGGERS;
        } else {
            eflags = 0; /* default run-to-completion flags */
        }
        ExecutorStart((*es).qd, eflags);
    }

    (*es).status = F_EXEC_RUN;

    MemoryContextSwitchTo(oldcontext);
}

/* Run one execution_state; either to completion or to first result row */
/* Returns true if we ran to completion */
unsafe fn postquel_getnext(es: *mut execution_state, fcache: SQLFunctionCachePtr) -> bool {
    let result: bool;
    let oldcontext: MemoryContext;

    /* Run the sub-executor in subcontext */
    oldcontext = MemoryContextSwitchTo((*fcache).subcontext);

    if (*(*es).qd).operation == CMD_UTILITY {
        ProcessUtility(
            (*(*es).qd).plannedstmt,
            (*(*fcache).func).src,
            true, /* protect function cache's parsetree */
            PROCESS_UTILITY_QUERY,
            (*(*es).qd).params,
            (*(*es).qd).queryEnv,
            (*(*es).qd).dest,
            null_mut(),
        );
        result = true; /* never stops early */
    } else {
        /* Run regular commands to completion unless lazyEval */
        let count: uint64 = if (*es).lazyEval { 1 } else { 0 };

        ExecutorRun((*es).qd, ForwardScanDirection, count);

        /*
         * If we requested run to completion OR there was no tuple returned,
         * command must be complete.
         */
        result = count == 0 || (*(*(*es).qd).estate).es_processed == 0;
    }

    MemoryContextSwitchTo(oldcontext);

    result
}

/* Shut down execution of one execution_state node */
unsafe fn postquel_end(es: *mut execution_state, fcache: SQLFunctionCachePtr) {
    let oldcontext: MemoryContext;

    /* Run the sub-executor in subcontext */
    oldcontext = MemoryContextSwitchTo((*fcache).subcontext);

    /* mark status done to ensure we don't do ExecutorEnd twice */
    (*es).status = F_EXEC_DONE;

    /* Utility commands don't need Executor. */
    if (*(*es).qd).operation != CMD_UTILITY {
        ExecutorFinish((*es).qd);
        ExecutorEnd((*es).qd);
    }

    (*(*(*es).qd).dest).rDestroy.unwrap_unchecked()((*(*es).qd).dest);

    FreeQueryDesc((*es).qd);
    (*es).qd = null_mut();

    MemoryContextSwitchTo(oldcontext);

    /* Delete the subcontext, if it's actually a separate context */
    if (*fcache).ownSubcontext {
        MemoryContextDelete((*fcache).subcontext);
    }
    (*fcache).subcontext = null_mut();
}

/* Build ParamListInfo array representing current arguments */
unsafe fn postquel_sub_params(fcache: SQLFunctionCachePtr, fcinfo: FunctionCallInfo) {
    let nargs: c_int = (*fcinfo).nargs as c_int;

    if nargs > 0 {
        let paramLI: ParamListInfo;
        let argtypes: *mut Oid = (*(*(*fcache).func).pinfo).argtypes;
        let argtyplen: *mut int16 = (*(*fcache).func).argtyplen;

        if (*fcache).paramLI.is_null() {
            /* First time through: build a persistent ParamListInfo struct */
            let oldcontext: MemoryContext;

            oldcontext = MemoryContextSwitchTo((*fcache).fcontext);
            paramLI = makeParamList(nargs);
            (*fcache).paramLI = paramLI;
            MemoryContextSwitchTo(oldcontext);
        } else {
            paramLI = (*fcache).paramLI;
            Assert!((*paramLI).numParams == nargs);
        }

        let mut i: c_int = 0;
        while i < nargs {
            let prm: *mut ParamExternData = (&raw mut (*paramLI).params)
                .cast::<ParamExternData>()
                .add(i as usize);
            let arg: *mut NullableDatum = (&raw mut (*fcinfo).args)
                .cast::<NullableDatum>()
                .add(i as usize);

            /*
             * If an incoming parameter value is a R/W expanded datum, we
             * force it to R/O.  We'd be perfectly entitled to scribble on it,
             * but the problem is that if the parameter is referenced more
             * than once in the function, earlier references might mutate the
             * value seen by later references, which won't do at all.  We
             * could do better if we could be sure of the number of Param
             * nodes in the function's plans; but we might not have planned
             * all the statements yet, nor do we have plan tree walker
             * infrastructure.  (Examining the parse trees is not good enough,
             * because of possible function inlining during planning.)
             */
            (*prm).isnull = (*arg).isnull;
            (*prm).value =
                MakeExpandedObjectReadOnly((*arg).value, (*prm).isnull, *argtyplen.add(i as usize));
            /* Allow the value to be substituted into custom plans */
            (*prm).pflags = PARAM_FLAG_CONST as uint16;
            (*prm).ptype = *argtypes.add(i as usize);
            i += 1;
        }
    } else {
        (*fcache).paramLI = null_mut();
    }
}

/*
 * Extract the SQL function's value from a single result row.  This is used
 * both for scalar (non-set) functions and for each row of a lazy-eval set
 * result.  We expect the current memory context to be that of the caller
 * of fmgr_sql.
 */
unsafe fn postquel_get_single_result(
    slot: *mut TupleTableSlot,
    fcinfo: FunctionCallInfo,
    fcache: SQLFunctionCachePtr,
) -> Datum {
    let mut value: Datum;

    /*
     * Set up to return the function value.  For pass-by-reference datatypes,
     * be sure to copy the result into the current context.  We can't leave
     * the data in the TupleTableSlot because we must clear the slot before
     * returning.
     */
    if (*(*fcache).func).returnsTuple {
        /* We must return the whole tuple as a Datum. */
        (*fcinfo).isnull = false;
        value = ExecFetchSlotHeapTupleDatum(slot);
    } else {
        /*
         * Returning a scalar, which we have to extract from the first column
         * of the SELECT result, and then copy into current context if needed.
         */
        value = slot_getattr(slot, 1, &raw mut (*fcinfo).isnull);

        if !(*fcinfo).isnull {
            value = datumCopy(
                value,
                (*(*fcache).func).typbyval,
                (*(*fcache).func).typlen as c_int,
            );
        }
    }

    /* Clear the slot for next time */
    ExecClearTuple(slot);

    value
}

/*
 * fmgr_sql: function call manager for SQL functions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_sql(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(fmgr_sql);
    let fcache: SQLFunctionCachePtr;
    let mut sqlerrcontext: ErrorContextCallback = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    }; /* uninitialized in the C */
    let tscontext: MemoryContext;
    let randomAccess: bool;
    let lazyEvalOK: bool;
    let mut pushed_snapshot: bool;
    let mut es: *mut execution_state;
    let slot: *mut TupleTableSlot;
    let result: Datum;

    /* Check call context */
    if (*(*fcinfo).flinfo).fn_retset {
        let rsi: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

        /*
         * For simplicity, we require callers to support both set eval modes.
         * There are cases where we must use one or must use the other, and
         * it's not really worthwhile to postpone the check till we know. But
         * note we do not require caller to provide an expectedDesc.
         */
        if rsi.is_null()
            || !IsA(rsi, T_ReturnSetInfo)
            || ((*rsi).allowedModes & SFRM_ValuePerCall as c_int) == 0
            || ((*rsi).allowedModes & SFRM_Materialize as c_int) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("set-valued function called in context that cannot accept a set")
            );
        }
        randomAccess = ((*rsi).allowedModes & SFRM_Materialize_Random as c_int) != 0;
        lazyEvalOK = ((*rsi).allowedModes & SFRM_Materialize_Preferred as c_int) == 0;
        /* tuplestore, if used, must have query lifespan */
        tscontext = (*(*rsi).econtext).ecxt_per_query_memory;
    } else {
        randomAccess = false;
        lazyEvalOK = true;
        /* we won't need a tuplestore */
        tscontext = null_mut();
    }

    /*
     * Initialize fcache if starting a fresh execution.
     */
    fcache = init_sql_fcache(fcinfo, lazyEvalOK);

    /* Mark fcache as active */
    (*fcache).active = true;

    /* Remember info that we might need later to construct tuplestore */
    (*fcache).tscontext = tscontext;
    (*fcache).randomAccess = randomAccess;

    /*
     * Now we can set up error traceback support for ereport()
     */
    sqlerrcontext.callback = Some(sql_exec_error_callback);
    sqlerrcontext.arg = fcache as *mut c_void;
    sqlerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut sqlerrcontext;

    /*
     * Find first unfinished execution_state.  If none, advance to the next
     * query in function.
     */
    loop {
        es = (*fcache).eslist;
        while !es.is_null() && (*es).status == F_EXEC_DONE {
            es = (*es).next;
        }
        if !es.is_null() {
            break;
        }
        if !init_execution_state(fcache) {
            break;
        }
    }

    /*
     * Execute each command in the function one after another until we either
     * run out of commands or get a result row from a lazily-evaluated SELECT.
     *
     * Notes about snapshot management:
     *
     * In a read-only function, we just use the surrounding query's snapshot.
     *
     * In a non-read-only function, we rely on the fact that we'll never
     * suspend execution between queries of the function: the only reason to
     * suspend execution before completion is if we are returning a row from a
     * lazily-evaluated SELECT.  So, when first entering this loop, we'll
     * either start a new query (and push a fresh snapshot) or re-establish
     * the active snapshot from the existing query descriptor.  If we need to
     * start a new query in a subsequent execution of the loop, either we need
     * a fresh snapshot (and pushed_snapshot is false) or the existing
     * snapshot is on the active stack and we can just bump its command ID.
     */
    pushed_snapshot = false;
    while !es.is_null() {
        let completed: bool;

        if (*es).status == F_EXEC_START {
            /*
             * If not read-only, be sure to advance the command counter for
             * each command, so that all work to date in this transaction is
             * visible.  Take a new snapshot if we don't have one yet,
             * otherwise just bump the command ID in the existing snapshot.
             */
            if !(*(*fcache).func).readonly_func {
                CommandCounterIncrement();
                if !pushed_snapshot {
                    PushActiveSnapshot(GetTransactionSnapshot());
                    pushed_snapshot = true;
                } else {
                    UpdateActiveSnapshotCommandId();
                }
            }

            postquel_start(es, fcache);
        } else if !(*(*fcache).func).readonly_func && !pushed_snapshot {
            /* Re-establish active snapshot when re-entering function */
            PushActiveSnapshot((*(*es).qd).snapshot);
            pushed_snapshot = true;
        }

        completed = postquel_getnext(es, fcache);

        /*
         * If we ran the command to completion, we can shut it down now. Any
         * row(s) we need to return are safely stashed in the result slot or
         * tuplestore, and we want to be sure that, for example, AFTER
         * triggers get fired before we return anything.  Also, if the
         * function doesn't return set, we can shut it down anyway because it
         * must be a SELECT and we don't care about fetching any more result
         * rows.
         */
        if completed || !(*(*fcache).func).returnsSet {
            postquel_end(es, fcache);
        }

        /*
         * Break from loop if we didn't shut down (implying we got a
         * lazily-evaluated row).  Otherwise we'll press on till the whole
         * function is done, relying on the tuplestore to keep hold of the
         * data to eventually be returned.  This is necessary since an
         * INSERT/UPDATE/DELETE RETURNING that sets the result might be
         * followed by additional rule-inserted commands, and we want to
         * finish doing all those commands before we return anything.
         */
        if (*es).status != F_EXEC_DONE {
            break;
        }

        /*
         * Advance to next execution_state, and perhaps next query.
         */
        es = (*es).next;
        while es.is_null() {
            /*
             * Flush the current snapshot so that we will take a new one for
             * the new query list.  This ensures that new snaps are taken at
             * original-query boundaries, matching the behavior of interactive
             * execution.
             */
            if pushed_snapshot {
                PopActiveSnapshot();
                pushed_snapshot = false;
            }

            if !init_execution_state(fcache) {
                break; /* end of function */
            }

            es = (*fcache).eslist;
        }
    }

    /*
     * The result slot or tuplestore now contains whatever row(s) we are
     * supposed to return.
     */
    if (*(*fcache).func).returnsSet {
        let rsi: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

        if !es.is_null() {
            /*
             * If we stopped short of being done, we must have a lazy-eval
             * row.
             */
            Assert!((*es).lazyEval);
            /* The junkfilter's result slot contains the query result tuple */
            Assert!(!(*fcache).junkFilter.is_null());
            slot = (*(*fcache).junkFilter).jf_resultSlot;
            Assert!(!TTS_EMPTY(slot));
            /* Extract the result as a datum, and copy out from the slot */
            result = postquel_get_single_result(slot, fcinfo, fcache);

            /*
             * Let caller know we're not finished.
             */
            (*rsi).isDone = ExprMultipleResult;

            /*
             * Ensure we will get shut down cleanly if the exprcontext is not
             * run to completion.
             */
            if !(*fcache).shutdown_reg {
                RegisterExprContextCallback(
                    (*rsi).econtext,
                    Some(ShutdownSQLFunction),
                    PointerGetDatum(fcache),
                );
                (*fcache).shutdown_reg = true;
            }
        } else if (*fcache).lazyEval {
            /*
             * We are done with a lazy evaluation.  Let caller know we're
             * finished.
             */
            (*rsi).isDone = ExprEndResult;

            (*fcinfo).isnull = true;
            result = 0 as Datum;

            /* Deregister shutdown callback, if we made one */
            if (*fcache).shutdown_reg {
                UnregisterExprContextCallback(
                    (*rsi).econtext,
                    Some(ShutdownSQLFunction),
                    PointerGetDatum(fcache),
                );
                (*fcache).shutdown_reg = false;
            }
        } else {
            /*
             * We are done with a non-lazy evaluation.  Return whatever is in
             * the tuplestore.  (It is now caller's responsibility to free the
             * tuplestore when done.)
             *
             * Note an edge case: we could get here without having made a
             * tuplestore if the function is declared to return SETOF VOID.
             * ExecMakeTableFunctionResult will cope with null setResult.
             */
            Assert!(!(*fcache).tstore.is_null() || (*(*fcache).func).rettype == VOIDOID as Oid);
            (*rsi).returnMode = SFRM_Materialize;
            (*rsi).setResult = (*fcache).tstore;
            (*fcache).tstore = null_mut();
            /* must copy desc because execSRF.c will free it */
            if !(*fcache).junkFilter.is_null() {
                (*rsi).setDesc = CreateTupleDescCopy((*(*fcache).junkFilter).jf_cleanTupType);
            }

            (*fcinfo).isnull = true;
            result = 0 as Datum;

            /* Deregister shutdown callback, if we made one */
            if (*fcache).shutdown_reg {
                UnregisterExprContextCallback(
                    (*rsi).econtext,
                    Some(ShutdownSQLFunction),
                    PointerGetDatum(fcache),
                );
                (*fcache).shutdown_reg = false;
            }
        }
    } else {
        /*
         * Non-set function.  If we got a row, return it; else return NULL.
         */
        if !(*fcache).junkFilter.is_null() {
            /* The junkfilter's result slot contains the query result tuple */
            slot = (*(*fcache).junkFilter).jf_resultSlot;
            if !TTS_EMPTY(slot) {
                result = postquel_get_single_result(slot, fcinfo, fcache);
            } else {
                (*fcinfo).isnull = true;
                result = 0 as Datum;
            }
        } else {
            /* Should only get here for VOID functions and procedures */
            Assert!((*(*fcache).func).rettype == VOIDOID as Oid);
            (*fcinfo).isnull = true;
            result = 0 as Datum;
        }
    }

    /* Pop snapshot if we have pushed one */
    if pushed_snapshot {
        PopActiveSnapshot();
    }

    /*
     * If we've gone through every command in the function, we are done. Reset
     * state to start over again on next call.
     */
    if es.is_null() {
        (*fcache).eslist = null_mut();
    }

    /* Mark fcache as inactive */
    (*fcache).active = false;

    error_context_stack = sqlerrcontext.previous;

    result
}

/*
 * error context callback to let us supply a traceback during compile
 */
unsafe extern "C" fn sql_compile_error_callback(arg: *mut c_void) {
    let func: *mut SQLFunctionHashEntry = arg as *mut SQLFunctionHashEntry;
    let syntaxerrposition: c_int;

    /*
     * We can do nothing useful if sql_compile_callback() didn't get as far as
     * copying the function name
     */
    if (*func).fname.is_null() {
        return;
    }

    /*
     * If there is a syntax error position, convert to internal syntax error
     */
    syntaxerrposition = geterrposition();
    if syntaxerrposition > 0 && !(*func).src.is_null() {
        errposition(0);
        internalerrposition(syntaxerrposition);
        internalerrquery((*func).src);
    }

    /*
     * sql_compile_callback() doesn't do any per-query processing, so just
     * report the context as "during startup".
     */
    errcontext!("SQL function \"%s\" during startup", (*func).fname);
}

/*
 * error context callback to let us supply a call-stack traceback at runtime
 */
unsafe extern "C" fn sql_exec_error_callback(arg: *mut c_void) {
    let fcache: SQLFunctionCachePtr = arg as SQLFunctionCachePtr;
    let syntaxerrposition: c_int;

    /*
     * If there is a syntax error position, convert to internal syntax error
     */
    syntaxerrposition = geterrposition();
    if syntaxerrposition > 0 && !(*(*fcache).func).src.is_null() {
        errposition(0);
        internalerrposition(syntaxerrposition);
        internalerrquery((*(*fcache).func).src);
    }

    /*
     * If we failed while executing an identifiable query within the function,
     * report that.  Otherwise say it was "during startup".
     */
    if (*fcache).error_query_index > 0 {
        errcontext!(
            "SQL function \"%s\" statement %d",
            (*(*fcache).func).fname,
            (*fcache).error_query_index
        );
    } else {
        errcontext!(
            "SQL function \"%s\" during startup",
            (*(*fcache).func).fname
        );
    }
}

/*
 * ExprContext callback function
 *
 * We register this in the active ExprContext while a set-returning SQL
 * function is running, in case the function needs to be shut down before it
 * has been run to completion.  Note that this will not be called during an
 * error abort, but we don't need it because transaction abort will take care
 * of releasing executor resources.
 */
#[unsafe(link_section = pg_sys::fn_address_section!("sqlfshut"))]
unsafe extern "C" fn ShutdownSQLFunction(arg: Datum) {
    let fcache: SQLFunctionCachePtr = DatumGetPointer(arg) as SQLFunctionCachePtr;
    let mut es: *mut execution_state;

    es = (*fcache).eslist;
    while !es.is_null() {
        /* Shut down anything still running */
        if (*es).status == F_EXEC_RUN {
            /* Re-establish active snapshot for any called functions */
            if !(*(*fcache).func).readonly_func {
                PushActiveSnapshot((*(*es).qd).snapshot);
            }

            postquel_end(es, fcache);

            if !(*(*fcache).func).readonly_func {
                PopActiveSnapshot();
            }
        }
        es = (*es).next;
    }
    (*fcache).eslist = null_mut();

    /* Release tuplestore if we have one */
    if !(*fcache).tstore.is_null() {
        tuplestore_end((*fcache).tstore);
    }
    (*fcache).tstore = null_mut();

    /* Release CachedPlan if we have one */
    if !(*fcache).cplan.is_null() {
        ReleaseCachedPlan((*fcache).cplan, (*fcache).cowner);
    }
    (*fcache).cplan = null_mut();

    /* execUtils will deregister the callback... */
    (*fcache).shutdown_reg = false;
}

/*
 * MemoryContext callback function
 *
 * We register this in the memory context that contains a SQLFunctionCache
 * struct.  When the memory context is reset or deleted, we release the
 * reference count (if any) that the cache holds on the long-lived hash entry.
 * Note that this will happen even during error aborts.
 */
unsafe extern "C" fn RemoveSQLFunctionCache(arg: *mut c_void) {
    let fcache: *mut SQLFunctionCache = arg as *mut SQLFunctionCache;

    /* Release reference count on SQLFunctionHashEntry */
    if !(*fcache).func.is_null() {
        Assert!((*(*fcache).func).cfunc.use_count > 0);
        (*(*fcache).func).cfunc.use_count = (*(*fcache).func).cfunc.use_count.wrapping_sub(1);
        /* This should be unnecessary, but let's just be sure: */
        (*fcache).func = null_mut();
    }
}

/*
 * check_sql_fn_statements
 *
 * Check statements in an SQL function.  Error out if there is anything that
 * is not acceptable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_sql_fn_statements(queryTreeLists: *mut List) {
    let mut lc: *mut ListCell;

    /* We are given a list of sublists of Queries */
    foreach!(lc, queryTreeLists, {
        let sublist: *mut List = lfirst_node::<List>(T_List, lc);

        check_sql_fn_statement(sublist);
    });
}

/*
 * As above, for a single sublist of Queries.
 */
unsafe fn check_sql_fn_statement(queryTreeList: *mut List) {
    pg_func!(check_sql_fn_statement);
    let mut lc: *mut ListCell;

    foreach!(lc, queryTreeList, {
        let query: *mut Query = lfirst_node::<Query>(T_Query, lc);

        /*
         * Disallow calling procedures with output arguments.  The current
         * implementation would just throw the output values away, unless the
         * statement is the last one.  Per SQL standard, we should assign the
         * output values by name.  By disallowing this here, we preserve an
         * opportunity for future improvement.
         */
        if (*query).commandType == CMD_UTILITY && IsA((*query).utilityStmt, T_CallStmt) {
            let stmt: *mut CallStmt = (*query).utilityStmt as *mut CallStmt;

            if (*stmt).outargs != NIL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "calling procedures with output arguments is not supported in SQL functions"
                    )
                );
            }
        }
    });
}

/*
 * check_sql_fn_retval()
 *		Check return value of a list of lists of sql parse trees.
 *
 * The return value of a sql function is the value returned by the last
 * canSetTag query in the function.  We do some ad-hoc type checking and
 * coercion here to ensure that the function returns what it's supposed to.
 * Note that we may actually modify the last query to make it match!
 *
 * This function returns true if the sql function returns the entire tuple
 * result of its final statement, or false if it returns just the first column
 * result of that statement.  It throws an error if the final statement doesn't
 * return the right type at all.
 *
 * Note that because we allow "SELECT rowtype_expression", the result can be
 * false even when the declared function return type is a rowtype.
 *
 * For a polymorphic function the passed rettype must be the actual resolved
 * output type of the function.  (This means we can't check the type during
 * function definition of a polymorphic function.)  If we do see a polymorphic
 * rettype we'll throw an error, saying it is not a supported rettype.
 *
 * If the function returns composite, the passed rettupdesc should describe
 * the expected output.  If rettupdesc is NULL, we can't verify that the
 * output matches; that should only happen in fmgr_sql_validator(), or when
 * the function returns RECORD and the caller doesn't actually care which
 * composite type it is.
 *
 * (Typically, rettype and rettupdesc are computed by get_call_result_type
 * or a sibling function.)
 *
 * In addition to coercing individual output columns, we can modify the
 * output to include dummy NULL columns for any dropped columns appearing
 * in rettupdesc.  This is done only if the caller asks for it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_sql_fn_retval(
    queryTreeLists: *mut List,
    rettype: Oid,
    rettupdesc: TupleDesc,
    prokind: c_char,
    insertDroppedCols: bool,
) -> bool {
    let queryTreeList: *mut List;

    /*
     * We consider only the last sublist of Query nodes, so that only the last
     * original statement is a candidate to produce the result.  This is a
     * change from pre-v18 versions, which would back up to the last statement
     * that includes a canSetTag query, thus ignoring any ending statement(s)
     * that rewrite to DO INSTEAD NOTHING.  That behavior was undocumented and
     * there seems no good reason for it, except that it was an artifact of
     * the original coding.
     *
     * If the function body is completely empty, handle that the same as if
     * the last query had rewritten to nothing.
     */
    if queryTreeLists != NIL {
        queryTreeList = llast_node::<List>(T_List, queryTreeLists);
    } else {
        queryTreeList = NIL;
    }

    check_sql_stmt_retval(
        queryTreeList,
        rettype,
        rettupdesc,
        prokind,
        insertDroppedCols,
    )
}

/*
 * As for check_sql_fn_retval, but we are given just the last query's
 * rewritten-queries list.
 */
unsafe fn check_sql_stmt_retval(
    queryTreeList: *mut List,
    rettype: Oid,
    rettupdesc: TupleDesc,
    prokind: c_char,
    insertDroppedCols: bool,
) -> bool {
    pg_func!(check_sql_stmt_retval);
    let mut is_tuple_result: bool = false;
    let mut parse: *mut Query;
    let mut parse_cell: *mut ListCell;
    let tlist: *mut List;
    let tlistlen: c_int;
    let tlist_is_modifiable: bool;
    let fn_typtype: c_char;
    let mut upper_tlist: *mut List = NIL;
    let mut upper_tlist_nontrivial: bool = false;
    let mut lc: *mut ListCell;

    /*
     * If it's declared to return VOID, we don't care what's in the function.
     * (This takes care of procedures with no output parameters, as well.)
     */
    if rettype == VOIDOID as Oid {
        return false;
    }

    /*
     * Find the last canSetTag query in the list of Query nodes.  This isn't
     * necessarily the last parsetree, because rule rewriting can insert
     * queries after what the user wrote.
     */
    parse = null_mut();
    parse_cell = null_mut();
    foreach!(lc, queryTreeList, {
        let q: *mut Query = lfirst_node::<Query>(T_Query, lc);

        if (*q).canSetTag {
            parse = q;
            parse_cell = lc;
        }
    });

    /*
     * If it's a plain SELECT, it returns whatever the targetlist says.
     * Otherwise, if it's INSERT/UPDATE/DELETE/MERGE with RETURNING, it
     * returns that. Otherwise, the function return type must be VOID.
     *
     * Note: eventually replace this test with QueryReturnsTuples?	We'd need
     * a more general method of determining the output type, though.  Also, it
     * seems too dangerous to consider FETCH or EXECUTE as returning a
     * determinable rowtype, since they depend on relatively short-lived
     * entities.
     */
    if !parse.is_null() && (*parse).commandType == CMD_SELECT {
        tlist = (*parse).targetList;
        /* tlist is modifiable unless it's a dummy in a setop query */
        tlist_is_modifiable = (*parse).setOperations.is_null();
    } else if !parse.is_null()
        && ((*parse).commandType == CMD_INSERT
            || (*parse).commandType == CMD_UPDATE
            || (*parse).commandType == CMD_DELETE
            || (*parse).commandType == CMD_MERGE)
        && !(*parse).returningList.is_null()
    {
        tlist = (*parse).returningList;
        /* returningList can always be modified */
        tlist_is_modifiable = true;
    } else {
        /* Last statement is a utility command, or it rewrote to nothing */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!(
                "return type mismatch in function declared to return %s",
                format_type_be(rettype)
            ),
            errdetail!(
                "Function's final statement must be SELECT or INSERT/UPDATE/DELETE/MERGE RETURNING."
            )
        );
        /* return false;			keep compiler quiet */
    }

    /*
     * OK, check that the targetlist returns something matching the declared
     * type, and modify it if necessary.  If possible, we insert any coercion
     * steps right into the final statement's targetlist.  However, that might
     * risk changes in the statement's semantics --- we can't safely change
     * the output type of a grouping column, for instance.  In such cases we
     * handle coercions by inserting an extra level of Query that effectively
     * just does a projection.
     */

    /*
     * Count the non-junk entries in the result targetlist.
     */
    tlistlen = ExecCleanTargetListLength(tlist);

    fn_typtype = get_typtype(rettype);

    /* The C's "goto tlist_coercion_finished" is a break out of this block. */
    'tlist_coercion_finished: {
        if fn_typtype as c_int == TYPTYPE_BASE as c_int
            || fn_typtype as c_int == TYPTYPE_DOMAIN as c_int
            || fn_typtype as c_int == TYPTYPE_ENUM as c_int
            || fn_typtype as c_int == TYPTYPE_RANGE as c_int
            || fn_typtype as c_int == TYPTYPE_MULTIRANGE as c_int
        {
            /*
             * For scalar-type returns, the target list must have exactly one
             * non-junk entry, and its type must be coercible to rettype.
             */
            let tle: *mut TargetEntry;

            if tlistlen != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "return type mismatch in function declared to return %s",
                        format_type_be(rettype)
                    ),
                    errdetail!("Final statement must return exactly one column.")
                );
            }

            /* We assume here that non-junk TLEs must come first in tlists */
            tle = *linitial(tlist) as *mut TargetEntry;
            Assert!(!(*tle).resjunk);

            if !coerce_fn_result_column(
                tle,
                rettype,
                -1,
                tlist_is_modifiable,
                &raw mut upper_tlist,
                &raw mut upper_tlist_nontrivial,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "return type mismatch in function declared to return %s",
                        format_type_be(rettype)
                    ),
                    errdetail!(
                        "Actual return type is %s.",
                        format_type_be(exprType((*tle).expr as *mut Node))
                    )
                );
            }
        } else if fn_typtype as c_int == TYPTYPE_COMPOSITE as c_int || rettype == RECORDOID as Oid {
            /*
             * Returns a rowtype.
             *
             * Note that we will not consider a domain over composite to be a
             * "rowtype" return type; it goes through the scalar case above.  This
             * is because we only provide column-by-column implicit casting, and
             * will not cast the complete record result.  So the only way to
             * produce a domain-over-composite result is to compute it as an
             * explicit single-column result.  The single-composite-column code
             * path just below could handle such cases, but it won't be reached.
             */
            let tupnatts: c_int; /* physical number of columns in tuple */
            let mut tuplogcols: c_int; /* # of nondeleted columns in tuple */
            let mut colindex: c_int; /* physical column index */

            /*
             * If the target list has one non-junk entry, and that expression has
             * or can be coerced to the declared return type, take it as the
             * result.  This allows, for example, 'SELECT func2()', where func2
             * has the same composite return type as the function that's calling
             * it.  This provision creates some ambiguity --- maybe the expression
             * was meant to be the lone field of the composite result --- but it
             * works well enough as long as we don't get too enthusiastic about
             * inventing coercions from scalar to composite types.
             *
             * XXX Note that if rettype is RECORD and the expression is of a named
             * composite type, or vice versa, this coercion will succeed, whether
             * or not the record type really matches.  For the moment we rely on
             * runtime type checking to catch any discrepancy, but it'd be nice to
             * do better at parse time.
             *
             * We must *not* do this for a procedure, however.  Procedures with
             * output parameter(s) have rettype RECORD, and the CALL code expects
             * to get results corresponding to the list of output parameters, even
             * when there's just one parameter that's composite.
             */
            if tlistlen == 1 && prokind as c_int != PROKIND_PROCEDURE as c_int {
                let tle: *mut TargetEntry = *linitial(tlist) as *mut TargetEntry;

                Assert!(!(*tle).resjunk);
                if coerce_fn_result_column(
                    tle,
                    rettype,
                    -1,
                    tlist_is_modifiable,
                    &raw mut upper_tlist,
                    &raw mut upper_tlist_nontrivial,
                ) {
                    /* Note that we're NOT setting is_tuple_result */
                    break 'tlist_coercion_finished;
                }
            }

            /*
             * If the caller didn't provide an expected tupdesc, we can't do any
             * further checking.  Assume we're returning the whole tuple.
             */
            if rettupdesc.is_null() {
                return true;
            }

            /*
             * Verify that the targetlist matches the return tuple type.  We scan
             * the non-resjunk columns, and coerce them if necessary to match the
             * datatypes of the non-deleted attributes.  For deleted attributes,
             * insert NULL result columns if the caller asked for that.
             */
            tupnatts = (*rettupdesc).natts;
            tuplogcols = 0; /* we'll count nondeleted cols as we go */
            colindex = 0;

            foreach!(lc, tlist, {
                let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
                let mut attr: Form_pg_attribute;

                /* resjunk columns can simply be ignored */
                if (*tle).resjunk {
                    continue;
                }

                loop {
                    colindex += 1;
                    if colindex > tupnatts {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                            errmsg!(
                                "return type mismatch in function declared to return %s",
                                format_type_be(rettype)
                            ),
                            errdetail!("Final statement returns too many columns.")
                        );
                    }
                    attr = TupleDescAttr(rettupdesc, colindex - 1);
                    if (*attr).attisdropped && insertDroppedCols {
                        let null_expr: *mut Expr;

                        /* The type of the null we insert isn't important */
                        null_expr = makeConst(
                            INT4OID as Oid,
                            -1,
                            InvalidOid,
                            size_of::<int32>() as c_int,
                            0 as Datum,
                            true, /* isnull */
                            true, /* byval */
                        ) as *mut Expr;
                        upper_tlist = lappend(
                            upper_tlist,
                            makeTargetEntry(
                                null_expr,
                                list_length(upper_tlist).wrapping_add(1) as AttrNumber,
                                null_mut(),
                                false,
                            ) as *mut c_void,
                        );
                        upper_tlist_nontrivial = true;
                    }
                    /* } while (attr->attisdropped); */
                    if !(*attr).attisdropped {
                        break;
                    }
                }
                tuplogcols += 1;

                if !coerce_fn_result_column(
                    tle,
                    (*attr).atttypid,
                    (*attr).atttypmod,
                    tlist_is_modifiable,
                    &raw mut upper_tlist,
                    &raw mut upper_tlist_nontrivial,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "return type mismatch in function declared to return %s",
                            format_type_be(rettype)
                        ),
                        errdetail!(
                            "Final statement returns %s instead of %s at column %d.",
                            format_type_be(exprType((*tle).expr as *mut Node)),
                            format_type_be((*attr).atttypid),
                            tuplogcols
                        )
                    );
                }
            });

            /* remaining columns in rettupdesc had better all be dropped */
            colindex += 1;
            while colindex <= tupnatts {
                if !CompactAttribute::attisdropped_raw(TupleDescCompactAttr(
                    rettupdesc,
                    colindex - 1,
                )) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "return type mismatch in function declared to return %s",
                            format_type_be(rettype)
                        ),
                        errdetail!("Final statement returns too few columns.")
                    );
                }
                if insertDroppedCols {
                    let null_expr: *mut Expr;

                    /* The type of the null we insert isn't important */
                    null_expr = makeConst(
                        INT4OID as Oid,
                        -1,
                        InvalidOid,
                        size_of::<int32>() as c_int,
                        0 as Datum,
                        true, /* isnull */
                        true, /* byval */
                    ) as *mut Expr;
                    upper_tlist = lappend(
                        upper_tlist,
                        makeTargetEntry(
                            null_expr,
                            list_length(upper_tlist).wrapping_add(1) as AttrNumber,
                            null_mut(),
                            false,
                        ) as *mut c_void,
                    );
                    upper_tlist_nontrivial = true;
                }
                colindex += 1;
            }

            /* Report that we are returning entire tuple result */
            is_tuple_result = true;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "return type %s is not supported for SQL functions",
                    format_type_be(rettype)
                )
            );
        }
    }

    /* tlist_coercion_finished: */

    /*
     * If necessary, modify the final Query by injecting an extra Query level
     * that just performs a projection.  (It'd be dubious to do this to a
     * non-SELECT query, but we never have to; RETURNING lists can always be
     * modified in-place.)
     */
    if upper_tlist_nontrivial {
        let newquery: *mut Query;
        let mut colnames: *mut List;
        let rte: *mut RangeTblEntry;
        let rtr: *mut RangeTblRef;

        Assert!((*parse).commandType == CMD_SELECT);

        /* Most of the upper Query struct can be left as zeroes/nulls */
        newquery = makeNode::<Query>(T_Query);
        (*newquery).commandType = CMD_SELECT;
        (*newquery).querySource = (*parse).querySource;
        (*newquery).canSetTag = true;
        (*newquery).targetList = upper_tlist;

        /* We need a moderately realistic colnames list for the subquery RTE */
        colnames = NIL;
        foreach!(lc, (*parse).targetList, {
            let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

            if (*tle).resjunk {
                continue;
            }
            colnames = lappend(
                colnames,
                makeString(if !(*tle).resname.is_null() {
                    (*tle).resname
                } else {
                    c"".as_ptr() as *mut c_char
                }) as *mut c_void,
            );
        });

        /* Build a suitable RTE for the subquery */
        rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
        (*rte).rtekind = RTE_SUBQUERY;
        (*rte).subquery = parse;
        (*rte).eref = makeAlias(c"unnamed_subquery".as_ptr(), colnames);
        (*rte).lateral = false;
        (*rte).inh = false;
        (*rte).inFromCl = true;
        (*newquery).rtable = list_make1(rte);

        rtr = makeNode::<RangeTblRef>(T_RangeTblRef);
        (*rtr).rtindex = 1;
        (*newquery).jointree = makeFromExpr(list_make1(rtr), null_mut());

        /*
         * Make sure the new query is marked as having row security if the
         * original one does.
         */
        (*newquery).hasRowSecurity = (*parse).hasRowSecurity;

        /* Replace original query in the correct element of the query list */
        *lfirst(parse_cell) = newquery as *mut c_void;
    }

    is_tuple_result
}

/*
 * Process one function result column for check_sql_fn_retval
 *
 * Coerce the output value to the required type/typmod, and add a column
 * to *upper_tlist for it.  Set *upper_tlist_nontrivial to true if we
 * add an upper tlist item that's not just a Var.
 *
 * Returns true if OK, false if could not coerce to required type
 * (in which case, no changes have been made)
 */
unsafe fn coerce_fn_result_column(
    src_tle: *mut TargetEntry,
    res_type: Oid,
    res_typmod: int32,
    tlist_is_modifiable: bool,
    upper_tlist: *mut *mut List,
    upper_tlist_nontrivial: *mut bool,
) -> bool {
    let new_tle: *mut TargetEntry;
    let new_tle_expr: *mut Expr;
    let cast_result: *mut Node;

    /*
     * If the TLE has a sortgroupref marking, don't change it, as it probably
     * is referenced by ORDER BY, DISTINCT, etc, and changing its type would
     * break query semantics.  Otherwise, it's safe to modify in-place unless
     * the query as a whole has issues with that.
     */
    if tlist_is_modifiable && (*src_tle).ressortgroupref == 0 {
        /* OK to modify src_tle in place, if necessary */
        cast_result = coerce_to_target_type(
            null_mut(),
            (*src_tle).expr as *mut Node,
            exprType((*src_tle).expr as *mut Node),
            res_type,
            res_typmod,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        );
        if cast_result.is_null() {
            return false;
        }
        assign_expr_collations(null_mut(), cast_result);
        (*src_tle).expr = cast_result as *mut Expr;
        /* Make a Var referencing the possibly-modified TLE */
        new_tle_expr = makeVarFromTargetEntry(1, src_tle) as *mut Expr;
    } else {
        /* Any casting must happen in the upper tlist */
        let var: *mut Var = makeVarFromTargetEntry(1, src_tle);

        cast_result = coerce_to_target_type(
            null_mut(),
            var as *mut Node,
            (*var).vartype,
            res_type,
            res_typmod,
            COERCION_ASSIGNMENT,
            COERCE_IMPLICIT_CAST,
            -1,
        );
        if cast_result.is_null() {
            return false;
        }
        assign_expr_collations(null_mut(), cast_result);
        /* Did the coercion actually do anything? */
        if cast_result != var as *mut Node {
            *upper_tlist_nontrivial = true;
        }
        new_tle_expr = cast_result as *mut Expr;
    }
    new_tle = makeTargetEntry(
        new_tle_expr,
        list_length(*upper_tlist).wrapping_add(1) as AttrNumber,
        (*src_tle).resname,
        false,
    );
    *upper_tlist = lappend(*upper_tlist, new_tle as *mut c_void);
    true
}

/*
 * Extract the targetlist of the last canSetTag query in the given list
 * of parsed-and-rewritten Queries.  Returns NIL if there is none.
 */
unsafe fn get_sql_fn_result_tlist(queryTreeList: *mut List) -> *mut List {
    let mut parse: *mut Query = null_mut();
    let mut lc: *mut ListCell;

    foreach!(lc, queryTreeList, {
        let q: *mut Query = lfirst_node::<Query>(T_Query, lc);

        if (*q).canSetTag {
            parse = q;
        }
    });
    if !parse.is_null() && (*parse).commandType == CMD_SELECT {
        (*parse).targetList
    } else if !parse.is_null()
        && ((*parse).commandType == CMD_INSERT
            || (*parse).commandType == CMD_UPDATE
            || (*parse).commandType == CMD_DELETE
            || (*parse).commandType == CMD_MERGE)
        && !(*parse).returningList.is_null()
    {
        (*parse).returningList
    } else {
        NIL
    }
}

/*
 * CreateSQLFunctionDestReceiver -- create a suitable DestReceiver object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateSQLFunctionDestReceiver() -> *mut DestReceiver {
    let self_: *mut DR_sqlfunction = palloc0_object::<DR_sqlfunction>();

    (*self_).pub_.receiveSlot = Some(sqlfunction_receive);
    (*self_).pub_.rStartup = Some(sqlfunction_startup);
    (*self_).pub_.rShutdown = Some(sqlfunction_shutdown);
    (*self_).pub_.rDestroy = Some(sqlfunction_destroy);
    (*self_).pub_.mydest = DestSQLFunction;

    /* private fields will be set by postquel_start */

    self_ as *mut DestReceiver
}

/*
 * sqlfunction_startup --- executor startup
 */
#[allow(unused_variables)]
unsafe extern "C" fn sqlfunction_startup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    /* no-op */
}

/*
 * sqlfunction_receive --- receive one tuple
 */
unsafe extern "C" fn sqlfunction_receive(
    mut slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let myState: *mut DR_sqlfunction = self_ as *mut DR_sqlfunction;

    if !(*myState).tstore.is_null() {
        /* We are collecting all of a set result into the tuplestore */

        /* Filter tuple as needed */
        slot = ExecFilterJunk((*myState).filter, slot);

        /* Store the filtered tuple into the tuplestore */
        tuplestore_puttupleslot((*myState).tstore, slot);
    } else {
        /*
         * We only want the first tuple, which we'll save in the junkfilter's
         * result slot.  Ignore any additional tuples passed.
         */
        if TTS_EMPTY((*(*myState).filter).jf_resultSlot) {
            /* Filter tuple as needed */
            slot = ExecFilterJunk((*myState).filter, slot);
            Assert!(slot == (*(*myState).filter).jf_resultSlot);

            /* Materialize the slot so it preserves pass-by-ref values */
            ExecMaterializeSlot(slot);
        }
    }

    true
}

/*
 * sqlfunction_shutdown --- executor end
 */
#[allow(unused_variables)]
unsafe extern "C" fn sqlfunction_shutdown(self_: *mut DestReceiver) {
    /* no-op */
}

/*
 * sqlfunction_destroy --- release DestReceiver object
 */
unsafe extern "C" fn sqlfunction_destroy(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}
