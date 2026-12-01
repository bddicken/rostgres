/*-------------------------------------------------------------------------
 *
 * domains.rs
 *	  I/O functions for domain types.
 *
 * The output functions for a domain type are just the same ones provided
 * by its underlying base type.  The input functions, however, must be
 * prepared to apply any constraints defined by the type.  So, we create
 * special input functions that invoke the base type's input function
 * and then check the constraints.
 *
 * The overhead required for constraint checking can be high, since examining
 * the catalogs to discover the constraints for a given domain is not cheap.
 * We have three mechanisms for minimizing this cost:
 *	1.  We rely on the typcache to keep up-to-date copies of the constraints.
 *	2.  In a nest of domains, we flatten the checking of all the levels
 *		into just one operation (the typcache does this for us).
 *	3.  If there are CHECK constraints, we cache a standalone ExprContext
 *		to evaluate them in.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/domains.rs
 *
 * Ported from domains.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(domain_in(_));
pg_check_decl!(domain_recv(_));
pg_check_decl!(domain_check(_, _, _, _, _));
pg_check_decl!(domain_check_safe(_, _, _, _, _, _));
pg_check_decl!(errdatatype(_));
pg_check_decl!(errdomainconstraint(_, _));

/*
 * structure to cache state across multiple calls
 */
#[repr(C)]
struct DomainIOData {
    domain_type: Oid,
    /* Data needed to call base type's input function */
    typiofunc: Oid,
    typioparam: Oid,
    typtypmod: int32,
    proc: FmgrInfo,
    /* Reference to cached list of constraint items to check */
    constraint_ref: DomainConstraintRef,
    /* Context for evaluating CHECK constraints in */
    econtext: *mut ExprContext,
    /* Memory context this cache is in */
    mcxt: MemoryContext,
}

/*
 * domain_state_setup - initialize the cache for a new domain type.
 *
 * Note: we can't re-use the same cache struct for a new domain type,
 * since there's no provision for releasing the DomainConstraintRef.
 * If a call site needs to deal with a new domain type, we just leak
 * the old struct for the duration of the query.
 */
unsafe fn domain_state_setup(
    domainType: Oid,
    binary: bool,
    mcxt: MemoryContext,
) -> *mut DomainIOData {
    pg_func!(domain_state_setup);
    let my_extra: *mut DomainIOData;
    let typentry: *mut TypeCacheEntry;
    let baseType: Oid;

    my_extra = MemoryContextAlloc(mcxt, size_of::<DomainIOData>()) as *mut DomainIOData;

    /*
     * Verify that domainType represents a valid domain type.  We need to be
     * careful here because domain_in and domain_recv can be called from SQL,
     * possibly with incorrect arguments.  We use lookup_type_cache mainly
     * because it will throw a clean user-facing error for a bad OID; but also
     * it can cache the underlying base type info.
     */
    typentry = lookup_type_cache(domainType, TYPECACHE_DOMAIN_BASE_INFO);
    /* typtype is a char, promoted to int like the character constant */
    if (*typentry).typtype as c_int != TYPTYPE_DOMAIN as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("type %s is not a domain", format_type_be(domainType))
        );
    }

    /* Find out the base type */
    baseType = (*typentry).domainBaseType;
    (*my_extra).typtypmod = (*typentry).domainBaseTypmod;

    /* Look up underlying I/O function */
    if binary {
        getTypeBinaryInputInfo(
            baseType,
            &raw mut (*my_extra).typiofunc,
            &raw mut (*my_extra).typioparam,
        );
    } else {
        getTypeInputInfo(
            baseType,
            &raw mut (*my_extra).typiofunc,
            &raw mut (*my_extra).typioparam,
        );
    }
    fmgr_info_cxt((*my_extra).typiofunc, &raw mut (*my_extra).proc, mcxt);

    /* Look up constraints for domain */
    InitDomainConstraintRef(domainType, &raw mut (*my_extra).constraint_ref, mcxt, true);

    /* We don't make an ExprContext until needed */
    (*my_extra).econtext = null_mut();
    (*my_extra).mcxt = mcxt;

    /* Mark cache valid */
    (*my_extra).domain_type = domainType;

    my_extra
}

/*
 * domain_check_input - apply the cached checks.
 *
 * This is roughly similar to the handling of CoerceToDomain nodes in
 * execExpr*.c, but we execute each constraint separately, rather than
 * compiling them in-line within a larger expression.
 *
 * If escontext points to an ErrorSaveContext, any failures are reported
 * there, otherwise they are ereport'ed.  Note that we do not attempt to do
 * soft reporting of errors raised during execution of CHECK constraints.
 */
unsafe fn domain_check_input(
    value: Datum,
    isnull: bool,
    my_extra: *mut DomainIOData,
    escontext: *mut Node,
) {
    pg_func!(domain_check_input);
    let mut econtext: *mut ExprContext = (*my_extra).econtext;
    let mut l: *mut ListCell;

    /* Make sure we have up-to-date constraints */
    UpdateDomainConstraintRef(&raw mut (*my_extra).constraint_ref);

    /* "goto fail" is "break 'fail" */
    'fail: {
        foreach!(l, (*my_extra).constraint_ref.constraints, {
            let con: *mut DomainConstraintState = *lfirst(l) as *mut DomainConstraintState;

            match (*con).constrainttype {
                DOM_CONSTRAINT_NOTNULL => {
                    if isnull {
                        errsave!(
                            escontext,
                            errcode(ERRCODE_NOT_NULL_VIOLATION),
                            errmsg!(
                                "domain %s does not allow null values",
                                format_type_be((*my_extra).domain_type)
                            ),
                            errdatatype((*my_extra).domain_type)
                        );
                        break 'fail;
                    }
                }
                DOM_CONSTRAINT_CHECK => {
                    /* Make the econtext if we didn't already */
                    if econtext.is_null() {
                        let oldcontext: MemoryContext;

                        oldcontext = MemoryContextSwitchTo((*my_extra).mcxt);
                        econtext = CreateStandaloneExprContext();
                        MemoryContextSwitchTo(oldcontext);
                        (*my_extra).econtext = econtext;
                    }

                    /*
                     * Set up value to be returned by CoerceToDomainValue
                     * nodes.  Unlike in the generic expression case, this
                     * econtext couldn't be shared with anything else, so no
                     * need to save and restore fields.  But we do need to
                     * protect the passed-in value against being changed by
                     * called functions.  (It couldn't be a R/W expanded
                     * object for most uses, but that seems possible for
                     * domain_check().)
                     */
                    (*econtext).domainValue_datum = MakeExpandedObjectReadOnly(
                        value,
                        isnull,
                        (*(*my_extra).constraint_ref.tcache).typlen,
                    );
                    (*econtext).domainValue_isNull = isnull;

                    if !ExecCheck((*con).check_exprstate, econtext) {
                        errsave!(
                            escontext,
                            errcode(ERRCODE_CHECK_VIOLATION),
                            errmsg!(
                                "value for domain %s violates check constraint \"%s\"",
                                format_type_be((*my_extra).domain_type),
                                (*con).name
                            ),
                            errdomainconstraint((*my_extra).domain_type, (*con).name)
                        );
                        break 'fail;
                    }
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized constraint type: %d",
                        (*con).constrainttype as c_int
                    );
                }
            }
        });
    }

    /*
     * Before exiting, call any shutdown callbacks and reset econtext's
     * per-tuple memory.  This avoids leaking non-memory resources, if
     * anything in the expression(s) has any.
     */
    /* fail: */
    if !econtext.is_null() {
        ReScanExprContext(econtext);
    }
}

/*
 * domain_in		- input routine for any domain type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn domain_in(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut c_char;
    let domainType: Oid;
    let escontext: *mut Node = (*fcinfo).context;
    let mut my_extra: *mut DomainIOData;
    /* set by InputFunctionCallSafe() */
    let mut value: Datum = 0;

    /*
     * Since domain_in is not strict, we have to check for null inputs. The
     * typioparam argument should never be null in normal system usage, but it
     * could be null in a manual invocation --- if so, just return null.
     */
    if PG_ARGISNULL(fcinfo, 0) {
        string = null_mut();
    } else {
        string = PG_GETARG_CSTRING(fcinfo, 0);
    }
    if PG_ARGISNULL(fcinfo, 1) {
        PG_RETURN_NULL!(fcinfo);
    }
    domainType = PG_GETARG_OID(fcinfo, 1);

    /*
     * We arrange to look up the needed info just once per series of calls,
     * assuming the domain type doesn't change underneath us (which really
     * shouldn't happen, but cope if it does).
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut DomainIOData;
    if my_extra.is_null() || (*my_extra).domain_type != domainType {
        my_extra = domain_state_setup(domainType, false, (*(*fcinfo).flinfo).fn_mcxt);
        (*(*fcinfo).flinfo).fn_extra = my_extra as *mut c_void;
    }

    /*
     * Invoke the base type's typinput procedure to convert the data.
     */
    if !InputFunctionCallSafe(
        &raw mut (*my_extra).proc,
        string,
        (*my_extra).typioparam,
        (*my_extra).typtypmod,
        escontext,
        &raw mut value,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Do the necessary checks to ensure it's a valid domain value.
     */
    domain_check_input(value, string.is_null(), my_extra, escontext);

    if string.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else {
        /* PG_RETURN_DATUM(value) */
        return value;
    }
}

/*
 * domain_recv		- binary input routine for any domain type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn domain_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo;
    let domainType: Oid;
    let mut my_extra: *mut DomainIOData;
    let value: Datum;

    /*
     * Since domain_recv is not strict, we have to check for null inputs. The
     * typioparam argument should never be null in normal system usage, but it
     * could be null in a manual invocation --- if so, just return null.
     */
    if PG_ARGISNULL(fcinfo, 0) {
        buf = null_mut();
    } else {
        buf = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    }
    if PG_ARGISNULL(fcinfo, 1) {
        PG_RETURN_NULL!(fcinfo);
    }
    domainType = PG_GETARG_OID(fcinfo, 1);

    /*
     * We arrange to look up the needed info just once per series of calls,
     * assuming the domain type doesn't change underneath us (which really
     * shouldn't happen, but cope if it does).
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut DomainIOData;
    if my_extra.is_null() || (*my_extra).domain_type != domainType {
        my_extra = domain_state_setup(domainType, true, (*(*fcinfo).flinfo).fn_mcxt);
        (*(*fcinfo).flinfo).fn_extra = my_extra as *mut c_void;
    }

    /*
     * Invoke the base type's typreceive procedure to convert the data.
     */
    value = ReceiveFunctionCall(
        &raw mut (*my_extra).proc,
        buf,
        (*my_extra).typioparam,
        (*my_extra).typtypmod,
    );

    /*
     * Do the necessary checks to ensure it's a valid domain value.
     */
    domain_check_input(value, buf.is_null(), my_extra, null_mut());

    if buf.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else {
        /* PG_RETURN_DATUM(value) */
        return value;
    }
}

/*
 * domain_check - check that a datum satisfies the constraints of a
 * domain.  extra and mcxt can be passed if they are available from,
 * say, a FmgrInfo structure, or they can be NULL, in which case the
 * setup is repeated for each call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn domain_check(
    value: Datum,
    isnull: bool,
    domainType: Oid,
    extra: *mut *mut c_void,
    mcxt: MemoryContext,
) {
    /* (void) domain_check_internal(...) */
    let _ = domain_check_internal(value, isnull, domainType, extra, mcxt, null_mut());
}

/* Error-safe variant of domain_check(). */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn domain_check_safe(
    value: Datum,
    isnull: bool,
    domainType: Oid,
    extra: *mut *mut c_void,
    mcxt: MemoryContext,
    escontext: *mut Node,
) -> bool {
    domain_check_internal(value, isnull, domainType, extra, mcxt, escontext)
}

/*
 * domain_check_internal
 * 		Workhorse for domain_check() and domain_check_safe()
 *
 * Returns false if an error occurred in domain_check_input() and 'escontext'
 * points to an ErrorSaveContext, true otherwise.
 */
unsafe fn domain_check_internal(
    value: Datum,
    isnull: bool,
    domainType: Oid,
    extra: *mut *mut c_void,
    mut mcxt: MemoryContext,
    escontext: *mut Node,
) -> bool {
    let mut my_extra: *mut DomainIOData = null_mut();

    if mcxt.is_null() {
        mcxt = CurrentMemoryContext;
    }

    /*
     * We arrange to look up the needed info just once per series of calls,
     * assuming the domain type doesn't change underneath us (which really
     * shouldn't happen, but cope if it does).
     */
    if !extra.is_null() {
        my_extra = *extra as *mut DomainIOData;
    }
    if my_extra.is_null() || (*my_extra).domain_type != domainType {
        my_extra = domain_state_setup(domainType, true, mcxt);
        if !extra.is_null() {
            *extra = my_extra as *mut c_void;
        }
    }

    /*
     * Do the necessary checks to ensure it's a valid domain value.
     */
    domain_check_input(value, isnull, my_extra, escontext);

    !SOFT_ERROR_OCCURRED(escontext)
}

/*
 * errdatatype --- stores schema_name and datatype_name of a datatype
 * within the current errordata.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdatatype(datatypeOid: Oid) -> c_int {
    pg_func!(errdatatype);
    let tup: HeapTuple;
    let typtup: Form_pg_type;

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(datatypeOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", datatypeOid);
    }
    typtup = GETSTRUCT(tup) as Form_pg_type;

    /* the PG_DIAG_ codes are character constants, of type int */
    err_generic_string(
        PG_DIAG_SCHEMA_NAME as c_int,
        get_namespace_name((*typtup).typnamespace),
    );
    err_generic_string(
        PG_DIAG_DATATYPE_NAME as c_int,
        NameStr(&raw const (*typtup).typname),
    );

    ReleaseSysCache(tup);

    0 /* return value does not matter */
}

/*
 * errdomainconstraint --- stores schema_name, datatype_name and
 * constraint_name of a domain-related constraint within the current errordata.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdomainconstraint(datatypeOid: Oid, conname: *const c_char) -> c_int {
    errdatatype(datatypeOid);
    err_generic_string(PG_DIAG_CONSTRAINT_NAME as c_int, conname);

    0 /* return value does not matter */
}
