/*-------------------------------------------------------------------------
 *
 * dict.rs
 *		Standard interface to dictionary
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/dict.rs
 *
 * Ported from dict.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ts_lexize(_));

/*
 * Lexize one word by dictionary, mostly debug function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_lexize(fcinfo: FunctionCallInfo) -> Datum {
    let dictId: Oid = PG_GETARG_OID(fcinfo, 0);
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let a: *mut ArrayType;
    let dict: *mut TSDictionaryCacheEntry;
    let mut res: *mut TSLexeme;
    let mut ptr: *mut TSLexeme;
    let da: *mut Datum;
    let mut dstate: DictSubState = DictSubState {
        isend: false,
        getnext: false,
        private_state: null_mut(),
    };

    dict = lookup_ts_dictionary_cache(dictId);

    /* the Size length is converted to int32 by Int32GetDatum() */
    res = DatumGetPointer(FunctionCall4(
        &raw mut (*dict).lexize,
        PointerGetDatum((*dict).dictData),
        PointerGetDatum(VARDATA_ANY(in_)),
        Int32GetDatum(VARSIZE_ANY_EXHDR(in_) as int32),
        PointerGetDatum(&raw mut dstate),
    )) as *mut TSLexeme;

    if dstate.getnext {
        dstate.isend = true;
        ptr = DatumGetPointer(FunctionCall4(
            &raw mut (*dict).lexize,
            PointerGetDatum((*dict).dictData),
            PointerGetDatum(VARDATA_ANY(in_)),
            Int32GetDatum(VARSIZE_ANY_EXHDR(in_) as int32),
            PointerGetDatum(&raw mut dstate),
        )) as *mut TSLexeme;
        if !ptr.is_null() {
            res = ptr;
        }
    }

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    ptr = res;
    while !(*ptr).lexeme.is_null() {
        ptr = ptr.add(1);
    }
    /* the ptrdiff_t is converted to Size by palloc_array() */
    da = palloc_array::<Datum>(ptr.offset_from(res) as Size);
    ptr = res;
    while !(*ptr).lexeme.is_null() {
        *da.offset(ptr.offset_from(res)) = CStringGetTextDatum((*ptr).lexeme);
        ptr = ptr.add(1);
    }

    /* the ptrdiff_t is converted to the int parameter */
    a = construct_array_builtin(da, ptr.offset_from(res) as c_int, TEXTOID as Oid);

    ptr = res;
    while !(*ptr).lexeme.is_null() {
        pfree(DatumGetPointer(*da.offset(ptr.offset_from(res))));
        pfree((*ptr).lexeme as *mut c_void);
        ptr = ptr.add(1);
    }
    pfree(res as *mut c_void);
    pfree(da as *mut c_void);

    PointerGetDatum(a)
}
