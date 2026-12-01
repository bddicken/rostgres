/*-------------------------------------------------------------------------
 *
 * oid.rs
 *	  Functions for the built-in type Oid ... also oidvector.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/oid.rs
 *
 * Ported from oid.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isspace, memcpy};
use pg_sys::*;

pg_check_decl!(oidin(_));
pg_check_decl!(oidout(_));
pg_check_decl!(oidrecv(_));
pg_check_decl!(oidsend(_));
pg_check_decl!(buildoidvector(_, _));
pg_check_decl!(check_valid_oidvector(_));
pg_check_decl!(oidvectorin(_));
pg_check_decl!(oidvectorout(_));
pg_check_decl!(oidvectorrecv(_));
pg_check_decl!(oidvectorsend(_));
pg_check_decl!(oidparse(_));
pg_check_decl!(oid_cmp(_, _));
pg_check_decl!(oideq(_));
pg_check_decl!(oidne(_));
pg_check_decl!(oidlt(_));
pg_check_decl!(oidle(_));
pg_check_decl!(oidge(_));
pg_check_decl!(oidgt(_));
pg_check_decl!(oidlarger(_));
pg_check_decl!(oidsmaller(_));
pg_check_decl!(oidvectoreq(_));
pg_check_decl!(oidvectorne(_));
pg_check_decl!(oidvectorlt(_));
pg_check_decl!(oidvectorle(_));
pg_check_decl!(oidvectorge(_));
pg_check_decl!(oidvectorgt(_));

/*
 * #define OidVectorSize(n)	(offsetof(oidvector, values) + (n) * sizeof(Oid))
 *
 * n is an int at every use; the multiplication converts it to size_t, and
 * the sum is a size_t, wrapping.
 */
fn OidVectorSize(n: c_int) -> usize {
    offset_of!(oidvector, values).wrapping_add((n as usize).wrapping_mul(size_of::<Oid>()))
}

/* Address of oidArray->values[n], through the flexible array member. */
unsafe fn values(oidArray: *const oidvector, n: c_int) -> *mut Oid {
    (&raw const (*oidArray).values)
        .cast::<Oid>()
        .cast_mut()
        .offset(n as isize)
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidin(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: Oid;

    result = uint32in_subr(s, null_mut(), c"oid".as_ptr(), (*fcinfo).context);
    ObjectIdGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidout(fcinfo: FunctionCallInfo) -> Datum {
    let o: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char = palloc(12) as *mut c_char;

    snprintf!(result, 12, "%u", o);
    CStringGetDatum(result)
}

/*
 *		oidrecv			- converts external binary format to oid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    ObjectIdGetDatum(pq_getmsgint(buf, size_of::<Oid>() as c_int) as Oid)
}

/*
 *		oidsend			- converts oid to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidsend(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), arg1);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * construct oidvector given a raw array of Oids
 *
 * If oids is NULL then caller must fill values[] afterward
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buildoidvector(oids: *const Oid, n: c_int) -> *mut oidvector {
    let result: *mut oidvector;

    result = palloc0(OidVectorSize(n)) as *mut oidvector;

    if n > 0 && !oids.is_null() {
        memcpy(
            values(result, 0) as *mut c_void,
            oids as *const c_void,
            (n as usize).wrapping_mul(size_of::<Oid>()),
        );
    }

    /*
     * Attach standard array header.  For historical reasons, we set the index
     * lower bound to 0 not 1.
     */
    SET_VARSIZE(result, OidVectorSize(n));
    (*result).ndim = 1;
    (*result).dataoffset = 0; /* never any nulls */
    (*result).elemtype = OIDOID as Oid;
    (*result).dim1 = n;
    (*result).lbound1 = 0;

    result
}

/*
 * validate that an array object meets the restrictions of oidvector
 *
 * We need this because there are pathways by which a general oid[] array can
 * be cast to oidvector, allowing the type's restrictions to be violated.
 * All code that receives an oidvector as a SQL parameter should check this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_valid_oidvector(oidArray: *const oidvector) {
    pg_func!(check_valid_oidvector);

    /*
     * We insist on ndim == 1 and dataoffset == 0 (that is, no nulls) because
     * otherwise the array's layout will not be what calling code expects.  We
     * needn't be picky about the index lower bound though.  Checking elemtype
     * is just paranoia.
     */
    if (*oidArray).ndim != 1 || (*oidArray).dataoffset != 0 || (*oidArray).elemtype != OIDOID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("array is not a valid oidvector")
        );
    }
}

/*
 *		oidvectorin			- converts "num num ..." to internal form
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorin(fcinfo: FunctionCallInfo) -> Datum {
    let mut oidString: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: *mut oidvector;
    let mut nalloc: c_int;
    let mut n: c_int;

    nalloc = 32; /* arbitrary initial size guess */
    result = palloc0(OidVectorSize(nalloc)) as *mut oidvector;

    /* for (n = 0;; n++) */
    n = 0;
    loop {
        while *oidString != 0 && isspace(*oidString as c_uchar as c_int) != 0 {
            oidString = oidString.add(1);
        }
        if *oidString == b'\0' as c_char {
            break;
        }

        if n >= nalloc {
            nalloc = nalloc.wrapping_mul(2);
            result = repalloc(result as *mut c_void, OidVectorSize(nalloc)) as *mut oidvector;
        }

        *values(result, n) =
            uint32in_subr(oidString, &raw mut oidString, c"oid".as_ptr(), escontext);
        if SOFT_ERROR_OCCURRED(escontext) {
            PG_RETURN_NULL!(fcinfo);
        }
        n += 1;
    }

    SET_VARSIZE(result, OidVectorSize(n));
    (*result).ndim = 1;
    (*result).dataoffset = 0; /* never any nulls */
    (*result).elemtype = OIDOID as Oid;
    (*result).dim1 = n;
    (*result).lbound1 = 0;

    PointerGetDatum(result)
}

/*
 *		oidvectorout - converts internal form to "num num ..."
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorout(fcinfo: FunctionCallInfo) -> Datum {
    let oidArray: *mut oidvector = PG_GETARG_POINTER(fcinfo, 0) as *mut oidvector;
    let mut num: c_int;
    let nnums: c_int;
    let mut rp: *mut c_char;
    let result: *mut c_char;

    /* validate input before fetching dim1 */
    check_valid_oidvector(oidArray);
    nnums = (*oidArray).dim1;

    /* assumes sign, 10 digits, ' ' */
    /* the size is computed in int, wrapping, and converted to Size */
    result = palloc(nnums.wrapping_mul(12).wrapping_add(1) as Size) as *mut c_char;
    rp = result;
    num = 0;
    while num < nnums {
        if num != 0 {
            /* *rp++ = ' '; */
            *rp = b' ' as c_char;
            rp = rp.add(1);
        }
        sprintf!(rp, "%u", *values(oidArray, num));
        /* while (*++rp != '\0'); */
        loop {
            rp = rp.add(1);
            if *rp == b'\0' as c_char {
                break;
            }
        }
        num += 1;
    }
    *rp = b'\0' as c_char;
    CStringGetDatum(result)
}

/*
 *		oidvectorrecv			- converts external binary format to oidvector
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorrecv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(oidvectorrecv);
    LOCAL_FCINFO!(locfcinfo, 3);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: *mut oidvector;

    /* Address of locfcinfo->args[n]. */
    let args = |n: usize| -> *mut NullableDatum {
        (&raw mut (*locfcinfo).args).cast::<NullableDatum>().add(n)
    };

    /*
     * Normally one would call array_recv() using DirectFunctionCall3, but
     * that does not work since array_recv wants to cache some data using
     * fcinfo->flinfo->fn_extra.  So we need to pass it our own flinfo
     * parameter.
     */
    InitFunctionCallInfoData(
        locfcinfo,
        (*fcinfo).flinfo,
        3,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    (*args(0)).value = PointerGetDatum(buf);
    (*args(0)).isnull = false;
    (*args(1)).value = ObjectIdGetDatum(OIDOID as Oid);
    (*args(1)).isnull = false;
    (*args(2)).value = Int32GetDatum(-1);
    (*args(2)).isnull = false;

    result = DatumGetPointer(array_recv(locfcinfo)) as *mut oidvector;

    Assert!(!(*locfcinfo).isnull);

    /* sanity checks: oidvector must be 1-D, 0-based, no nulls */
    /* the ARR_ macros are applied to the oidvector as to an ArrayType */
    if ARR_NDIM(result as *const ArrayType) != 1
        || ARR_HASNULL(result as *const ArrayType)
        || ARR_ELEMTYPE(result as *const ArrayType) != OIDOID as Oid
        || *ARR_LBOUND(result as *const ArrayType).add(0) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid oidvector data")
        );
    }

    PointerGetDatum(result)
}

/*
 *		oidvectorsend			- converts oidvector to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorsend(fcinfo: FunctionCallInfo) -> Datum {
    /* We don't do check_valid_oidvector, since array_send won't care */
    array_send(fcinfo)
}

/*
 *		oidparse				- get OID from ICONST/FCONST node
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidparse(node: *mut Node) -> Oid {
    pg_func!(oidparse);

    match nodeTag(node) {
        T_Integer => intVal(node) as Oid,
        T_Float => {
            /*
             * Values too large for int4 will be represented as Float
             * constants by the lexer.  Accept these if they are valid OID
             * strings.
             */
            uint32in_subr(
                (*castNode::<Float, Node>(T_Float, node)).fval,
                null_mut(),
                c"oid".as_ptr(),
                null_mut(),
            )
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
    /* return InvalidOid; -- keep compiler quiet: not needed, elog(ERROR) does not return */
}

/* qsort comparison function for Oids */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid_cmp(p1: *const c_void, p2: *const c_void) -> c_int {
    let v1: Oid = *(p1 as *const Oid);
    let v2: Oid = *(p2 as *const Oid);

    pg_cmp_u32(v1, v2)
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oideq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(arg1 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidlt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(arg1 < arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidle(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(arg1 <= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(arg1 >= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidgt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(arg1 > arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidlarger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    ObjectIdGetDatum(if arg1 > arg2 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidsmaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid = PG_GETARG_OID(fcinfo, 0);
    let arg2: Oid = PG_GETARG_OID(fcinfo, 1);

    ObjectIdGetDatum(if arg1 < arg2 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectoreq(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: int32 = DatumGetInt32(btoidvectorcmp(fcinfo));

    BoolGetDatum(cmp == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorne(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: int32 = DatumGetInt32(btoidvectorcmp(fcinfo));

    BoolGetDatum(cmp != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorlt(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: int32 = DatumGetInt32(btoidvectorcmp(fcinfo));

    BoolGetDatum(cmp < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorle(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: int32 = DatumGetInt32(btoidvectorcmp(fcinfo));

    BoolGetDatum(cmp <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorge(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: int32 = DatumGetInt32(btoidvectorcmp(fcinfo));

    BoolGetDatum(cmp >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectorgt(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: int32 = DatumGetInt32(btoidvectorcmp(fcinfo));

    BoolGetDatum(cmp > 0)
}
