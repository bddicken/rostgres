/*-------------------------------------------------------------------------
 *
 * fastpath.rs
 *	  routines to handle function requests from the frontend
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/tcop/fastpath.rs
 *
 * NOTES
 *	  This cruft is the server side of PQfn.
 *
 * Ported from fastpath.c.
 *
 * Port notes.
 *
 * struct fp_info is the C's private struct, #[repr(C)], with its layout
 * (from a C program compiled against the oracle's headers) asserted below.
 * The C's forward declaration of parse_fcall_arguments has no counterpart.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(HandleFunctionRequest(_));

/*
 * Formerly, this code attempted to cache the function and type info
 * looked up by fetch_fp_info, but only for the duration of a single
 * transaction command (since in theory the info could change between
 * commands).  This was utterly useless, because postgres.c executes
 * each fastpath call as a separate transaction command, and so the
 * cached data could never actually have been reused.  If it had worked
 * as intended, it would have had problems anyway with dangling references
 * in the FmgrInfo struct.  So, forget about caching and just repeat the
 * syscache fetches on each usage.  They're not *that* expensive.
 */
#[repr(C)]
struct fp_info {
    funcid: Oid,
    flinfo: FmgrInfo, /* function lookup info for funcid */
    namespace: Oid,   /* other stuff from pg_proc */
    rettype: Oid,
    argtypes: [Oid; FUNC_MAX_ARGS as usize],
    fname: [c_char; NAMEDATALEN as usize], /* function name for logging */
}

/* The C's layout (sizeof and offsetof against the oracle's headers). */
const _: () = assert!(size_of::<fp_info>() == 528);
const _: () = assert!(offset_of!(fp_info, funcid) == 0);
const _: () = assert!(offset_of!(fp_info, flinfo) == 8);
const _: () = assert!(offset_of!(fp_info, namespace) == 56);
const _: () = assert!(offset_of!(fp_info, rettype) == 60);
const _: () = assert!(offset_of!(fp_info, argtypes) == 64);
const _: () = assert!(offset_of!(fp_info, fname) == 464);

/* ----------------
 *		SendFunctionResult
 * ----------------
 */
unsafe fn SendFunctionResult(retval: Datum, isnull: bool, rettype: Oid, format: int16) {
    pg_func!(SendFunctionResult);

    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

    pq_beginmessage(buf.as_mut_ptr(), PqMsg_FunctionCallResponse as c_char);

    if isnull {
        /* -1 converted to uint32, the parameter's type */
        pq_sendint32(buf.as_mut_ptr(), -1i32 as uint32);
    } else if format == 0 {
        let mut typoutput: Oid = InvalidOid;
        let mut typisvarlena: bool = false;
        let outputstr: *mut c_char;

        getTypeOutputInfo(rettype, &raw mut typoutput, &raw mut typisvarlena);
        outputstr = OidOutputFunctionCall(typoutput, retval);
        pq_sendcountedtext(buf.as_mut_ptr(), outputstr, strlen(outputstr) as c_int);
        pfree(outputstr.cast());
    } else if format == 1 {
        let mut typsend: Oid = InvalidOid;
        let mut typisvarlena: bool = false;
        let outputbytes: *mut bytea;

        getTypeBinaryOutputInfo(rettype, &raw mut typsend, &raw mut typisvarlena);
        outputbytes = OidSendFunctionCall(typsend, retval);
        /*
         * VARSIZE() - VARHDRSZ is uint32 - int32 in the C, computed in
         * uint32; VARSIZE's twin gives a Size, so the difference is computed
         * in size_t and converted, which gives the same value (a varlena
         * size is below 2^30).
         */
        pq_sendint32(
            buf.as_mut_ptr(),
            VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as uint32,
        );
        pq_sendbytes(
            buf.as_mut_ptr(),
            VARDATA(outputbytes) as *const c_void,
            VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as c_int,
        );
        pfree(outputbytes.cast());
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("unsupported format code: %d", format as c_int)
        );
    }

    pq_endmessage(buf.as_mut_ptr());
}

/*
 * fetch_fp_info
 *
 * Performs catalog lookups to load a struct fp_info 'fip' for the
 * function 'func_id'.
 */
unsafe fn fetch_fp_info(func_id: Oid, fip: *mut fp_info) {
    pg_func!(fetch_fp_info);

    let func_htp: HeapTuple;
    let pp: Form_pg_proc;

    Assert!(!fip.is_null());

    /*
     * Since the validity of this structure is determined by whether the
     * funcid is OK, we clear the funcid here.  It must not be set to the
     * correct value until we are about to return with a good struct fp_info,
     * since we can be interrupted (i.e., with an ereport(ERROR, ...)) at any
     * time.  [No longer really an issue since we don't save the struct
     * fp_info across transactions anymore, but keep it anyway.]
     */
    MemSet(fip, 0, size_of::<fp_info>());
    (*fip).funcid = InvalidOid;

    func_htp = SearchSysCache1(PROCOID as c_int, ObjectIdGetDatum(func_id));
    if !HeapTupleIsValid(func_htp) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("function with OID %u does not exist", func_id)
        );
    }
    pp = GETSTRUCT(func_htp) as Form_pg_proc;

    /* reject pg_proc entries that are unsafe to call via fastpath */
    if (*pp).prokind != PROKIND_FUNCTION as c_char || (*pp).proretset {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot call function \"%s\" via fastpath interface",
                NameStr(&raw const (*pp).proname)
            )
        );
    }

    /* watch out for catalog entries with more than FUNC_MAX_ARGS args */
    if (*pp).pronargs as c_int > FUNC_MAX_ARGS {
        elog!(
            ERROR,
            "function %s has more than %d arguments",
            NameStr(&raw const (*pp).proname),
            FUNC_MAX_ARGS
        );
    }

    (*fip).namespace = (*pp).pronamespace;
    (*fip).rettype = (*pp).prorettype;
    /* pronargs * sizeof(Oid): int16 converted to size_t, as in the C */
    memcpy(
        (&raw mut (*fip).argtypes).cast(),
        (*pp).proargtypes.values.as_ptr().cast(),
        ((*pp).pronargs as Size).wrapping_mul(size_of::<Oid>()),
    );
    strlcpy(
        (&raw mut (*fip).fname).cast(),
        NameStr(&raw const (*pp).proname),
        NAMEDATALEN as _, /* size_t; bindgen gives a different type by platform */
    );

    ReleaseSysCache(func_htp);

    fmgr_info(func_id, &raw mut (*fip).flinfo);

    /*
     * This must be last!
     */
    (*fip).funcid = func_id;
}

/*
 * HandleFunctionRequest
 *
 * Server side of PQfn (fastpath function calls from the frontend).
 * This corresponds to the libpq protocol symbol "F".
 *
 * INPUT:
 *		postgres.c has already read the message body and will pass it in
 *		msgBuf.
 *
 * Note: palloc()s done here and in the called function do not need to be
 * cleaned up explicitly.  We are called from PostgresMain() in the
 * MessageContext memory context, which will be automatically reset when
 * control returns to PostgresMain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleFunctionRequest(msgBuf: StringInfo) {
    pg_func!(HandleFunctionRequest);

    LOCAL_FCINFO!(fcinfo, FUNC_MAX_ARGS);
    let fid: Oid;
    let mut aclresult: AclResult;
    let rformat: int16;
    let retval: Datum;
    let mut my_fp: MaybeUninit<fp_info> = MaybeUninit::uninit();
    let fip: *mut fp_info;
    let mut callit: bool;
    let mut was_logged: bool = false;
    let mut msec_str: [c_char; 32] = [0; 32]; /* uninitialized in the C */

    /*
     * We only accept COMMIT/ABORT if we are in an aborted transaction, and
     * COMMIT/ABORT cannot be executed through the fastpath interface.
     */
    if IsAbortedTransactionBlockState() {
        ereport!(
            ERROR,
            errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
            errmsg!(
                "current transaction is aborted, commands ignored until end of transaction block"
            )
        );
    }

    /*
     * Now that we know we are in a valid transaction, set snapshot in case
     * needed by function itself or one of the datatype I/O routines.
     */
    PushActiveSnapshot(GetTransactionSnapshot());

    /*
     * Begin parsing the buffer contents.
     */
    fid = pq_getmsgint(msgBuf, 4) as Oid; /* function oid */

    /*
     * There used to be a lame attempt at caching lookup info here. Now we
     * just do the lookups on every call.
     */
    fip = my_fp.as_mut_ptr();
    fetch_fp_info(fid, fip);

    /* Log as soon as we have the function OID and name */
    if log_statement == LOGSTMT_ALL as c_int {
        ereport!(
            LOG,
            errmsg!(
                "fastpath function call: \"%s\" (OID %u)",
                (&raw const (*fip).fname).cast::<c_char>(),
                fid
            )
        );
        was_logged = true;
    }

    /*
     * Check permission to access and call function.  Since we didn't go
     * through a normal name lookup, we need to check schema usage too.
     */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        (*fip).namespace,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            OBJECT_SCHEMA,
            get_namespace_name((*fip).namespace),
        );
    }
    InvokeNamespaceSearchHook((*fip).namespace, true);

    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        fid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(fid));
    }
    InvokeFunctionExecuteHook(fid);

    /*
     * Prepare function call info block and insert arguments.
     *
     * Note: for now we pass collation = InvalidOid, so collation-sensitive
     * functions can't be called this way.  Perhaps we should pass
     * DEFAULT_COLLATION_OID, instead?
     */
    InitFunctionCallInfoData(
        fcinfo,
        &raw mut (*fip).flinfo,
        0,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    rformat = parse_fcall_arguments(msgBuf, fip, fcinfo);

    /* Verify we reached the end of the message where expected. */
    pq_getmsgend(msgBuf);

    /*
     * If func is strict, must not call it for null args.
     */
    callit = true;
    if (*fip).flinfo.fn_strict {
        let mut i: c_int;

        i = 0;
        while i < (*fcinfo).nargs as c_int {
            if (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull {
                callit = false;
                break;
            }
            i += 1;
        }
    }

    if callit {
        /* Okay, do it ... */
        retval = FunctionCallInvoke(fcinfo);
    } else {
        (*fcinfo).isnull = true;
        retval = 0 as Datum;
    }

    /* ensure we do at least one CHECK_FOR_INTERRUPTS per function call */
    CHECK_FOR_INTERRUPTS();

    SendFunctionResult(retval, (*fcinfo).isnull, (*fip).rettype, rformat);

    /* We no longer need the snapshot */
    PopActiveSnapshot();

    /*
     * Emit duration logging if appropriate.
     */
    match check_log_duration(msec_str.as_mut_ptr(), was_logged) {
        1 => {
            ereport!(LOG, errmsg!("duration: %s ms", msec_str.as_ptr()));
        }
        2 => {
            ereport!(
                LOG,
                errmsg!(
                    "duration: %s ms  fastpath function call: \"%s\" (OID %u)",
                    msec_str.as_ptr(),
                    (&raw const (*fip).fname).cast::<c_char>(),
                    fid
                )
            );
        }
        _ => {}
    }
}

/*
 * Parse function arguments in a 3.0 protocol message
 *
 * Argument values are loaded into *fcinfo, and the desired result format
 * is returned.
 */
unsafe fn parse_fcall_arguments(
    msgBuf: StringInfo,
    fip: *mut fp_info,
    fcinfo: FunctionCallInfo,
) -> int16 {
    pg_func!(parse_fcall_arguments);

    let nargs: c_int;
    let mut i: c_int;
    let numAFormats: c_int;
    let mut aformats: *mut int16 = null_mut();
    let mut abuf: StringInfoData = MaybeUninit::zeroed().assume_init(); /* uninitialized in the C */

    /* Get the argument format codes */
    numAFormats = pq_getmsgint(msgBuf, 2) as c_int;
    if numAFormats > 0 {
        /* numAFormats * sizeof(int16): int converted to size_t, as in the C */
        aformats = palloc((numAFormats as Size).wrapping_mul(size_of::<int16>())) as *mut int16;
        i = 0;
        while i < numAFormats {
            *aformats.add(i as usize) = pq_getmsgint(msgBuf, 2) as int16;
            i += 1;
        }
    }

    nargs = pq_getmsgint(msgBuf, 2) as c_int; /* # of arguments */

    if (*fip).flinfo.fn_nargs as c_int != nargs || nargs > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "function call message contains %d arguments but function requires %d",
                nargs,
                (*fip).flinfo.fn_nargs as c_int
            )
        );
    }

    (*fcinfo).nargs = nargs as c_short;

    if numAFormats > 1 && numAFormats != nargs {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "function call message contains %d argument formats but %d arguments",
                numAFormats,
                nargs
            )
        );
    }

    initStringInfo(&raw mut abuf);

    /*
     * Copy supplied arguments into arg vector.
     */
    i = 0;
    while i < nargs {
        let argsize: c_int;
        let aformat: int16;

        argsize = pq_getmsgint(msgBuf, 4) as c_int;
        if argsize == -1 {
            (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull = true;
        } else {
            (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull = false;
            if argsize < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("invalid argument size %d in function call message", argsize)
                );
            }

            /* Reset abuf to empty, and insert raw data into it */
            resetStringInfo(&raw mut abuf);
            appendBinaryStringInfo(
                &raw mut abuf,
                pq_getmsgbytes(msgBuf, argsize).cast(),
                argsize,
            );
        }

        if numAFormats > 1 {
            aformat = *aformats.add(i as usize);
        } else if numAFormats > 0 {
            aformat = *aformats;
        } else {
            aformat = 0; /* default = text */
        }

        if aformat == 0 {
            let mut typinput: Oid = InvalidOid;
            let mut typioparam: Oid = InvalidOid;
            let pstring: *mut c_char;

            getTypeInputInfo(
                *(&raw const (*fip).argtypes).cast::<Oid>().add(i as usize),
                &raw mut typinput,
                &raw mut typioparam,
            );

            /*
             * Since stringinfo.c keeps a trailing null in place even for
             * binary data, the contents of abuf are a valid C string.  We
             * have to do encoding conversion before calling the typinput
             * routine, though.
             */
            if argsize == -1 {
                pstring = null_mut();
            } else {
                pstring = pg_client_to_server(abuf.data, argsize);
            }

            (*(*fcinfo).args.as_mut_ptr().add(i as usize)).value =
                OidInputFunctionCall(typinput, pstring, typioparam, -1);
            /* Free result of encoding conversion, if any */
            if !pstring.is_null() && pstring != abuf.data {
                pfree(pstring.cast());
            }
        } else if aformat == 1 {
            let mut typreceive: Oid = InvalidOid;
            let mut typioparam: Oid = InvalidOid;
            let bufptr: StringInfo;

            /* Call the argument type's binary input converter */
            getTypeBinaryInputInfo(
                *(&raw const (*fip).argtypes).cast::<Oid>().add(i as usize),
                &raw mut typreceive,
                &raw mut typioparam,
            );

            if argsize == -1 {
                bufptr = null_mut();
            } else {
                bufptr = &raw mut abuf;
            }

            (*(*fcinfo).args.as_mut_ptr().add(i as usize)).value =
                OidReceiveFunctionCall(typreceive, bufptr, typioparam, -1);

            /* Trouble if it didn't eat the whole buffer */
            if argsize != -1 && abuf.cursor != abuf.len {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                    errmsg!(
                        "incorrect binary data format in function argument %d",
                        i + 1
                    )
                );
            }
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unsupported format code: %d", aformat as c_int)
            );
        }
        i += 1;
    }

    /* Return result format code */
    pq_getmsgint(msgBuf, 2) as int16
}
