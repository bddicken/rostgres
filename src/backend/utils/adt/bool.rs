/*-------------------------------------------------------------------------
 *
 * bool.rs
 *	  Functions for the built-in type "bool".
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/bool.rs
 *
 * Ported from bool.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isspace, strlen};
use pg_sys::*;

pg_check_decl!(parse_bool(_, _));
pg_check_decl!(parse_bool_with_len(_, _, _));
pg_check_decl!(boolin(_));
pg_check_decl!(boolout(_));
pg_check_decl!(boolrecv(_));
pg_check_decl!(boolsend(_));
pg_check_decl!(booltext(_));
pg_check_decl!(booleq(_));
pg_check_decl!(boolne(_));
pg_check_decl!(boollt(_));
pg_check_decl!(boolgt(_));
pg_check_decl!(boolle(_));
pg_check_decl!(boolge(_));
pg_check_decl!(hashbool(_));
pg_check_decl!(hashboolextended(_));
pg_check_decl!(booland_statefunc(_));
pg_check_decl!(boolor_statefunc(_));
pg_check_decl!(bool_accum(_));
pg_check_decl!(bool_accum_inv(_));
pg_check_decl!(bool_alltrue(_));
pg_check_decl!(bool_anytrue(_));

/*
 * Try to interpret value as boolean value.  Valid values are: true,
 * false, yes, no, on, off, 1, 0; as well as unique prefixes thereof.
 * If the string parses okay, return true, else false.
 * If okay and result is not NULL, return the value in *result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_bool(value: *const c_char, result: *mut bool) -> bool {
    parse_bool_with_len(value, strlen(value), result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_bool_with_len(
    value: *const c_char,
    len: usize,
    result: *mut bool,
) -> bool {
    /* Check the most-used possibilities first. */
    match *value as u8 {
        b't' | b'T' => {
            if pg_strncasecmp(value, c"true".as_ptr(), len) == 0 {
                if !result.is_null() {
                    *result = true;
                }
                return true;
            }
        }
        b'f' | b'F' => {
            if pg_strncasecmp(value, c"false".as_ptr(), len) == 0 {
                if !result.is_null() {
                    *result = false;
                }
                return true;
            }
        }
        b'y' | b'Y' => {
            if pg_strncasecmp(value, c"yes".as_ptr(), len) == 0 {
                if !result.is_null() {
                    *result = true;
                }
                return true;
            }
        }
        b'n' | b'N' => {
            if pg_strncasecmp(value, c"no".as_ptr(), len) == 0 {
                if !result.is_null() {
                    *result = false;
                }
                return true;
            }
        }
        b'o' | b'O' => {
            /* 'o' is not unique enough */
            if pg_strncasecmp(value, c"on".as_ptr(), if len > 2 { len } else { 2 }) == 0 {
                if !result.is_null() {
                    *result = true;
                }
                return true;
            } else if pg_strncasecmp(value, c"off".as_ptr(), if len > 2 { len } else { 2 }) == 0 {
                if !result.is_null() {
                    *result = false;
                }
                return true;
            }
        }
        b'1' => {
            if len == 1 {
                if !result.is_null() {
                    *result = true;
                }
                return true;
            }
        }
        b'0' => {
            if len == 1 {
                if !result.is_null() {
                    *result = false;
                }
                return true;
            }
        }
        _ => {}
    }

    if !result.is_null() {
        *result = false; /* suppress compiler warning */
    }
    false
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/*
 *		boolin			- input function for type boolean
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(boolin);
    let in_str: *const c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let mut str: *const c_char;
    let mut len: usize;
    let mut result: bool = false;

    /*
     * Skip leading and trailing whitespace
     */
    str = in_str;
    while isspace(*str as c_uchar as c_int) != 0 {
        str = str.add(1);
    }

    len = strlen(str);
    while len > 0 && isspace(*str.add(len - 1) as c_uchar as c_int) != 0 {
        len -= 1;
    }

    if parse_bool_with_len(str, len, &raw mut result) {
        return BoolGetDatum(result);
    }

    ereturn!(
        (*fcinfo).context,
        0 as Datum,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            c"boolean",
            in_str
        )
    );
}

/*
 *		boolout			- converts 1 or 0 to "t" or "f"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolout(fcinfo: FunctionCallInfo) -> Datum {
    let b: bool = PG_GETARG_BOOL(fcinfo, 0);
    let result: *mut c_char = palloc(2) as *mut c_char;

    *result.add(0) = (if b { b't' } else { b'f' }) as c_char;
    *result.add(1) = b'\0' as c_char;
    CStringGetDatum(result)
}

/*
 *		boolrecv			- converts external binary format to bool
 *
 * The external representation is one byte.  Any nonzero value is taken
 * as "true".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let ext: c_int;

    ext = pq_getmsgbyte(buf);
    BoolGetDatum(ext != 0)
}

/*
 *		boolsend			- converts bool to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolsend(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendbyte(buf.as_mut_ptr(), if arg1 { 1 } else { 0 });
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *		booltext			- cast function for bool => text
 *
 * We need this because it's different from the behavior of boolout();
 * this function follows the SQL-spec result (except for producing lower case)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn booltext(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let str: *const c_char;

    if arg1 {
        str = c"true".as_ptr();
    } else {
        str = c"false".as_ptr();
    }

    PointerGetDatum(cstring_to_text(str))
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn booleq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let arg2: bool = PG_GETARG_BOOL(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let arg2: bool = PG_GETARG_BOOL(fcinfo, 1);

    BoolGetDatum(arg1 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn boollt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let arg2: bool = PG_GETARG_BOOL(fcinfo, 1);

    BoolGetDatum(arg1 < arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolgt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let arg2: bool = PG_GETARG_BOOL(fcinfo, 1);

    BoolGetDatum(arg1 > arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolle(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let arg2: bool = PG_GETARG_BOOL(fcinfo, 1);

    BoolGetDatum(arg1 <= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: bool = PG_GETARG_BOOL(fcinfo, 0);
    let arg2: bool = PG_GETARG_BOOL(fcinfo, 1);

    BoolGetDatum(arg1 >= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbool(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_BOOL(fcinfo, 0) as int32 as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashboolextended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_BOOL(fcinfo, 0) as int32 as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

/*
 * boolean-and and boolean-or aggregates.
 */

/*
 * Function for standard EVERY aggregate conforming to SQL 2003.
 * The aggregate is also named bool_and for consistency.
 *
 * Note: this is only used in plain aggregate mode, not moving-aggregate mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn booland_statefunc(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(PG_GETARG_BOOL(fcinfo, 0) && PG_GETARG_BOOL(fcinfo, 1))
}

/*
 * Function for standard ANY/SOME aggregate conforming to SQL 2003.
 * The aggregate is named bool_or, because ANY/SOME have parsing conflicts.
 *
 * Note: this is only used in plain aggregate mode, not moving-aggregate mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolor_statefunc(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(PG_GETARG_BOOL(fcinfo, 0) || PG_GETARG_BOOL(fcinfo, 1))
}

#[repr(C)]
struct BoolAggState {
    aggcount: int64, /* number of non-null values aggregated */
    aggtrue: int64,  /* number of values aggregated that are true */
}

unsafe fn makeBoolAggState(fcinfo: FunctionCallInfo) -> *mut BoolAggState {
    pg_func!(makeBoolAggState);
    let state: *mut BoolAggState;
    let mut agg_context: MemoryContext = null_mut();

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state = MemoryContextAlloc(agg_context, size_of::<BoolAggState>()) as *mut BoolAggState;
    (*state).aggcount = 0;
    (*state).aggtrue = 0;

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bool_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut BoolAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut BoolAggState
    };

    /* Create the state data on first call */
    if state.is_null() {
        state = makeBoolAggState(fcinfo);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        (*state).aggcount = (*state).aggcount.wrapping_add(1);
        if PG_GETARG_BOOL(fcinfo, 1) {
            (*state).aggtrue = (*state).aggtrue.wrapping_add(1);
        }
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bool_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bool_accum_inv);
    let state: *mut BoolAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut BoolAggState
    };

    /* bool_accum should have created the state data */
    if state.is_null() {
        elog!(ERROR, "bool_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        (*state).aggcount = (*state).aggcount.wrapping_sub(1);
        if PG_GETARG_BOOL(fcinfo, 1) {
            (*state).aggtrue = (*state).aggtrue.wrapping_sub(1);
        }
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bool_alltrue(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut BoolAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut BoolAggState
    };

    /* if there were no non-null values, return NULL */
    if state.is_null() || (*state).aggcount == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* true if all non-null values are true */
    BoolGetDatum((*state).aggtrue == (*state).aggcount)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bool_anytrue(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut BoolAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut BoolAggState
    };

    /* if there were no non-null values, return NULL */
    if state.is_null() || (*state).aggcount == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* true if any non-null value is true */
    BoolGetDatum((*state).aggtrue > 0)
}
