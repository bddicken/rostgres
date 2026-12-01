/*-------------------------------------------------------------------------
 *
 * dict_simple.rs
 *		Simple dictionary: just lowercase and check for stopword
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/dict_simple.rs
 *
 * Ported from dict_simple.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(dsimple_init(_));
pg_check_decl!(dsimple_lexize(_));

#[repr(C)]
struct DictSimple {
    stoplist: StopList,
    accept: bool,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsimple_init(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dsimple_init);
    let dictoptions: *mut List = PG_GETARG_POINTER(fcinfo, 0) as *mut List;
    let d: *mut DictSimple = palloc0_object::<DictSimple>();
    let mut stoploaded: bool = false;
    let mut acceptloaded: bool = false;
    let mut l: *mut ListCell;

    (*d).accept = true; /* default */

    foreach!(l, dictoptions, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;

        if strcmp((*defel).defname, c"stopwords".as_ptr()) == 0 {
            if stoploaded {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple StopWords parameters")
                );
            }
            readstoplist(
                defGetString(defel),
                &raw mut (*d).stoplist,
                Some(str_tolower),
            );
            stoploaded = true;
        } else if strcmp((*defel).defname, c"accept".as_ptr()) == 0 {
            if acceptloaded {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple Accept parameters")
                );
            }
            (*d).accept = defGetBoolean(defel);
            acceptloaded = true;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "unrecognized simple dictionary parameter: \"%s\"",
                    (*defel).defname
                )
            );
        }
    });

    PointerGetDatum(d)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsimple_lexize(fcinfo: FunctionCallInfo) -> Datum {
    let d: *mut DictSimple = PG_GETARG_POINTER(fcinfo, 0) as *mut DictSimple;
    let in_: *mut c_char = PG_GETARG_POINTER(fcinfo, 1) as *mut c_char;
    let len: int32 = PG_GETARG_INT32(fcinfo, 2);
    let txt: *mut c_char;
    let res: *mut TSLexeme;

    /* the int32 length is converted to the size_t parameter */
    txt = str_tolower(in_, len as usize, DEFAULT_COLLATION_OID as Oid);

    if *txt == b'\0' as c_char || searchstoplist(&raw mut (*d).stoplist, txt) {
        /* reject as stopword */
        pfree(txt as *mut c_void);
        res = palloc0_array::<TSLexeme>(2);
        PointerGetDatum(res)
    } else if (*d).accept {
        /* accept */
        res = palloc0_array::<TSLexeme>(2);
        (*res.add(0)).lexeme = txt;
        PointerGetDatum(res)
    } else {
        /* report as unrecognized */
        pfree(txt as *mut c_void);
        PointerGetDatum(core::ptr::null::<c_void>())
    }
}
