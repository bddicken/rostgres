/*-------------------------------------------------------------------------
 *
 * params.rs
 *	  Support for finding the values associated with Param nodes.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/nodes/params.rs
 *
 * Ported from params.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(makeParamList(_));
pg_check_decl!(copyParamList(_));
pg_check_decl!(EstimateParamListSpace(_));
pg_check_decl!(SerializeParamList(_, _));
pg_check_decl!(RestoreParamList(_));
pg_check_decl!(BuildParamLogString(_, _, _));
pg_check_decl!(ParamsErrorCallback(_));

/* &params->params[i] */
#[inline(always)]
unsafe fn params_elem(l: ParamListInfo, i: c_int) -> *mut ParamExternData {
    (&raw mut (*l).params)
        .cast::<ParamExternData>()
        .offset(i as isize)
}

/*
 * Allocate and initialize a new ParamListInfo structure.
 *
 * To make a new structure for the "dynamic" way (with hooks), pass 0 for
 * numParams and set numParams manually.
 *
 * A default parserSetup function is supplied automatically.  Callers may
 * override it if they choose.  (Note that most use-cases for ParamListInfos
 * will never use the parserSetup function anyway.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeParamList(numParams: c_int) -> ParamListInfo {
    let retval: ParamListInfo;
    let size: Size;

    size = (offset_of!(ParamListInfoData, params) as Size)
        .wrapping_add((numParams as Size).wrapping_mul(size_of::<ParamExternData>() as Size));

    retval = palloc(size) as ParamListInfo;
    (*retval).paramFetch = None;
    (*retval).paramFetchArg = null_mut();
    (*retval).paramCompile = None;
    (*retval).paramCompileArg = null_mut();
    (*retval).parserSetup = Some(paramlist_parser_setup);
    (*retval).parserSetupArg = retval as *mut c_void;
    (*retval).paramValuesStr = null_mut();
    (*retval).numParams = numParams;

    retval
}

/*
 * Copy a ParamListInfo structure.
 *
 * The result is allocated in CurrentMemoryContext.
 *
 * Note: the intent of this function is to make a static, self-contained
 * set of parameter values.  If dynamic parameter hooks are present, we
 * intentionally do not copy them into the result.  Rather, we forcibly
 * instantiate all available parameter values and copy the datum values.
 *
 * paramValuesStr is not copied, either.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copyParamList(from: ParamListInfo) -> ParamListInfo {
    let retval: ParamListInfo;

    if from.is_null() || (*from).numParams <= 0 {
        return null_mut();
    }

    retval = makeParamList((*from).numParams);

    let mut i: c_int = 0;
    while i < (*from).numParams {
        let oprm: *mut ParamExternData;
        let nprm: *mut ParamExternData = params_elem(retval, i);
        let mut prmdata = MaybeUninit::<ParamExternData>::uninit();
        let mut typLen: int16 = 0;
        let mut typByVal: bool = false;

        /* give hook a chance in case parameter is dynamic */
        if (*from).paramFetch.is_some() {
            oprm = (*from).paramFetch.unwrap_unchecked()(from, i + 1, false, prmdata.as_mut_ptr());
        } else {
            oprm = params_elem(from, i);
        }

        /* flat-copy the parameter info */
        *nprm = *oprm;

        /* need datumCopy in case it's a pass-by-reference datatype */
        if (*nprm).isnull || !OidIsValid((*nprm).ptype) {
            i += 1;
            continue;
        }
        get_typlenbyval((*nprm).ptype, &raw mut typLen, &raw mut typByVal);
        (*nprm).value = datumCopy((*nprm).value, typByVal, typLen as c_int);
        i += 1;
    }

    retval
}

/*
 * Set up to parse a query containing references to parameters
 * sourced from a ParamListInfo.
 */
unsafe extern "C" fn paramlist_parser_setup(pstate: *mut ParseState, arg: *mut c_void) {
    (*pstate).p_paramref_hook = Some(paramlist_param_ref);
    /* no need to use p_coerce_param_hook */
    (*pstate).p_ref_hook_state = arg;
}

/*
 * Transform a ParamRef using parameter type data from a ParamListInfo.
 */
unsafe extern "C" fn paramlist_param_ref(
    pstate: *mut ParseState,
    pref: *mut ParamRef,
) -> *mut Node {
    let paramLI: ParamListInfo = (*pstate).p_ref_hook_state as ParamListInfo;
    let paramno: c_int = (*pref).number;
    let prm: *mut ParamExternData;
    let mut prmdata = MaybeUninit::<ParamExternData>::uninit();
    let param: *mut Param;

    /* check parameter number is valid */
    if paramno <= 0 || paramno > (*paramLI).numParams {
        return null_mut();
    }

    /* give hook a chance in case parameter is dynamic */
    if (*paramLI).paramFetch.is_some() {
        prm =
            (*paramLI).paramFetch.unwrap_unchecked()(paramLI, paramno, false, prmdata.as_mut_ptr());
    } else {
        prm = params_elem(paramLI, paramno - 1);
    }

    if !OidIsValid((*prm).ptype) {
        return null_mut();
    }

    param = makeNode::<Param>(T_Param);
    (*param).paramkind = PARAM_EXTERN;
    (*param).paramid = paramno;
    (*param).paramtype = (*prm).ptype;
    (*param).paramtypmod = -1;
    (*param).paramcollid = get_typcollation((*param).paramtype);
    (*param).location = (*pref).location;

    param as *mut Node
}

/*
 * Estimate the amount of space required to serialize a ParamListInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateParamListSpace(paramLI: ParamListInfo) -> Size {
    let mut sz: Size = size_of::<c_int>() as Size;

    if paramLI.is_null() || (*paramLI).numParams <= 0 {
        return sz;
    }

    let mut i: c_int = 0;
    while i < (*paramLI).numParams {
        let prm: *mut ParamExternData;
        let mut prmdata = MaybeUninit::<ParamExternData>::uninit();
        let typeOid: Oid;
        let mut typLen: int16 = 0;
        let mut typByVal: bool = false;

        /* give hook a chance in case parameter is dynamic */
        if (*paramLI).paramFetch.is_some() {
            prm = (*paramLI).paramFetch.unwrap_unchecked()(
                paramLI,
                i + 1,
                false,
                prmdata.as_mut_ptr(),
            );
        } else {
            prm = params_elem(paramLI, i);
        }

        typeOid = (*prm).ptype;

        sz = add_size(sz, size_of::<Oid>() as Size); /* space for type OID */
        sz = add_size(sz, size_of::<uint16>() as Size); /* space for pflags */

        /* space for datum/isnull */
        if OidIsValid(typeOid) {
            get_typlenbyval(typeOid, &raw mut typLen, &raw mut typByVal);
        } else {
            /* If no type OID, assume by-value, like copyParamList does. */
            typLen = size_of::<Datum>() as int16;
            typByVal = true;
        }
        sz = add_size(
            sz,
            datumEstimateSpace((*prm).value, (*prm).isnull, typByVal, typLen as c_int),
        );
        i += 1;
    }

    sz
}

/*
 * Serialize a ParamListInfo structure into caller-provided storage.
 *
 * We write the number of parameters first, as a 4-byte integer, and then
 * write details for each parameter in turn.  The details for each parameter
 * consist of a 4-byte type OID, 2 bytes of flags, and then the datum as
 * serialized by datumSerialize().  The caller is responsible for ensuring
 * that there is enough storage to store the number of bytes that will be
 * written; use EstimateParamListSpace to find out how many will be needed.
 * *start_address is updated to point to the byte immediately following those
 * written.
 *
 * RestoreParamList can be used to recreate a ParamListInfo based on the
 * serialized representation; this will be a static, self-contained copy
 * just as copyParamList would create.
 *
 * paramValuesStr is not included.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializeParamList(
    paramLI: ParamListInfo,
    start_address: *mut *mut c_char,
) {
    let nparams: c_int;

    /* Write number of parameters. */
    if paramLI.is_null() || (*paramLI).numParams <= 0 {
        nparams = 0;
    } else {
        nparams = (*paramLI).numParams;
    }
    memcpy(
        *start_address as *mut c_void,
        &raw const nparams as *const c_void,
        size_of::<c_int>(),
    );
    *start_address = (*start_address).add(size_of::<c_int>());

    /* Write each parameter in turn. */
    let mut i: c_int = 0;
    while i < nparams {
        let prm: *mut ParamExternData;
        let mut prmdata = MaybeUninit::<ParamExternData>::uninit();
        let typeOid: Oid;
        let mut typLen: int16 = 0;
        let mut typByVal: bool = false;

        /* give hook a chance in case parameter is dynamic */
        if (*paramLI).paramFetch.is_some() {
            prm = (*paramLI).paramFetch.unwrap_unchecked()(
                paramLI,
                i + 1,
                false,
                prmdata.as_mut_ptr(),
            );
        } else {
            prm = params_elem(paramLI, i);
        }

        typeOid = (*prm).ptype;

        /* Write type OID. */
        memcpy(
            *start_address as *mut c_void,
            &raw const typeOid as *const c_void,
            size_of::<Oid>(),
        );
        *start_address = (*start_address).add(size_of::<Oid>());

        /* Write flags. */
        memcpy(
            *start_address as *mut c_void,
            &raw const (*prm).pflags as *const c_void,
            size_of::<uint16>(),
        );
        *start_address = (*start_address).add(size_of::<uint16>());

        /* Write datum/isnull. */
        if OidIsValid(typeOid) {
            get_typlenbyval(typeOid, &raw mut typLen, &raw mut typByVal);
        } else {
            /* If no type OID, assume by-value, like copyParamList does. */
            typLen = size_of::<Datum>() as int16;
            typByVal = true;
        }
        datumSerialize(
            (*prm).value,
            (*prm).isnull,
            typByVal,
            typLen as c_int,
            start_address,
        );
        i += 1;
    }
}

/*
 * Copy a ParamListInfo structure.
 *
 * The result is allocated in CurrentMemoryContext.
 *
 * Note: the intent of this function is to make a static, self-contained
 * set of parameter values.  If dynamic parameter hooks are present, we
 * intentionally do not copy them into the result.  Rather, we forcibly
 * instantiate all available parameter values and copy the datum values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreParamList(start_address: *mut *mut c_char) -> ParamListInfo {
    let paramLI: ParamListInfo;
    let mut nparams: c_int = 0;

    memcpy(
        &raw mut nparams as *mut c_void,
        *start_address as *const c_void,
        size_of::<c_int>(),
    );
    *start_address = (*start_address).add(size_of::<c_int>());

    paramLI = makeParamList(nparams);

    let mut i: c_int = 0;
    while i < nparams {
        let prm: *mut ParamExternData = params_elem(paramLI, i);

        /* Read type OID. */
        memcpy(
            &raw mut (*prm).ptype as *mut c_void,
            *start_address as *const c_void,
            size_of::<Oid>(),
        );
        *start_address = (*start_address).add(size_of::<Oid>());

        /* Read flags. */
        memcpy(
            &raw mut (*prm).pflags as *mut c_void,
            *start_address as *const c_void,
            size_of::<uint16>(),
        );
        *start_address = (*start_address).add(size_of::<uint16>());

        /* Read datum/isnull. */
        (*prm).value = datumRestore(start_address, &raw mut (*prm).isnull);
        i += 1;
    }

    paramLI
}

/*
 * BuildParamLogString
 *		Return a string that represents the parameter list, for logging.
 *
 * If caller already knows textual representations for some parameters, it can
 * pass an array of exactly params->numParams values as knownTextValues, which
 * can contain NULLs for any unknown individual values.  NULL can be given if
 * no parameters are known.
 *
 * If maxlen is >= 0, that's the maximum number of bytes of any one
 * parameter value to be printed; an ellipsis is added if the string is
 * longer.  (Added quotes are not considered in this calculation.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildParamLogString(
    params: ParamListInfo,
    knownTextValues: *mut *mut c_char,
    maxlen: c_int,
) -> *mut c_char {
    let tmpCxt: MemoryContext;
    let oldCxt: MemoryContext;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    /*
     * NB: think not of returning params->paramValuesStr!  It may have been
     * generated with a different maxlen, and so be unsuitable.  Besides that,
     * this is the function used to create that string.
     */

    /*
     * No work if the param fetch hook is in use.  Also, it's not possible to
     * do this in an aborted transaction.  (It might be possible to improve on
     * this last point when some knownTextValues exist, but it seems tricky.)
     */
    if (*params).paramFetch.is_some() || IsAbortedTransactionBlockState() {
        return null_mut();
    }

    /* Initialize the output stringinfo, in caller's memory context */
    initStringInfo(buf.as_mut_ptr());

    /* Use a temporary context to call output functions, just in case */
    tmpCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"BuildParamLogString",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldCxt = MemoryContextSwitchTo(tmpCxt);

    let mut paramno: c_int = 0;
    while paramno < (*params).numParams {
        let param: *mut ParamExternData = params_elem(params, paramno);

        appendStringInfo!(
            buf.as_mut_ptr(),
            "%s$%d = ",
            if paramno > 0 {
                c", ".as_ptr()
            } else {
                c"".as_ptr()
            },
            paramno + 1
        );

        if (*param).isnull || !OidIsValid((*param).ptype) {
            appendStringInfoString(buf.as_mut_ptr(), c"NULL".as_ptr());
        } else {
            if !knownTextValues.is_null() && !(*knownTextValues.offset(paramno as isize)).is_null()
            {
                appendStringInfoStringQuoted(
                    buf.as_mut_ptr(),
                    *knownTextValues.offset(paramno as isize),
                    maxlen,
                );
            } else {
                let mut typoutput: Oid = InvalidOid;
                let mut typisvarlena: bool = false;
                let pstring: *mut c_char;

                getTypeOutputInfo((*param).ptype, &raw mut typoutput, &raw mut typisvarlena);
                pstring = OidOutputFunctionCall(typoutput, (*param).value);
                appendStringInfoStringQuoted(buf.as_mut_ptr(), pstring, maxlen);
            }
        }
        paramno += 1;
    }

    MemoryContextSwitchTo(oldCxt);
    MemoryContextDelete(tmpCxt);

    (*buf.as_mut_ptr()).data
}

/*
 * ParamsErrorCallback - callback for printing parameters in error context
 *
 * Note that this is a no-op unless BuildParamLogString has been called
 * beforehand.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParamsErrorCallback(arg: *mut c_void) {
    let data: *mut ParamsErrorCbData = arg as *mut ParamsErrorCbData;

    if data.is_null() || (*data).params.is_null() || (*(*data).params).paramValuesStr.is_null() {
        return;
    }

    if !(*data).portalName.is_null() && *(*data).portalName.add(0) != b'\0' as c_char {
        errcontext!(
            "portal \"%s\" with parameters: %s",
            (*data).portalName,
            (*(*data).params).paramValuesStr
        );
    } else {
        errcontext!(
            "unnamed portal with parameters: %s",
            (*(*data).params).paramValuesStr
        );
    }
}
