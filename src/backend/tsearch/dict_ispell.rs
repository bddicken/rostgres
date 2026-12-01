/*-------------------------------------------------------------------------
 *
 * dict_ispell.rs
 *		Ispell dictionary interface
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/dict_ispell.rs
 *
 * Ported from dict_ispell.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(dispell_init(_));
pg_check_decl!(dispell_lexize(_));

#[repr(C)]
struct DictISpell {
    stoplist: StopList,
    obj: IspellDict,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispell_init(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dispell_init);
    let dictoptions: *mut List = PG_GETARG_POINTER(fcinfo, 0) as *mut List;
    let d: *mut DictISpell;
    let mut affloaded: bool = false;
    let mut dictloaded: bool = false;
    let mut stoploaded: bool = false;
    let mut l: *mut ListCell;

    d = palloc0_object::<DictISpell>();

    NIStartBuild(&raw mut (*d).obj);

    foreach!(l, dictoptions, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;

        if strcmp((*defel).defname, c"dictfile".as_ptr()) == 0 {
            let filename: *mut c_char;

            if dictloaded {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple DictFile parameters")
                );
            }
            filename = get_tsearch_config_filename(defGetString(defel), c"dict".as_ptr());
            NIImportDictionary(&raw mut (*d).obj, filename);
            pfree(filename as *mut c_void);
            dictloaded = true;
        } else if strcmp((*defel).defname, c"afffile".as_ptr()) == 0 {
            let filename: *mut c_char;

            if affloaded {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple AffFile parameters")
                );
            }
            filename = get_tsearch_config_filename(defGetString(defel), c"affix".as_ptr());
            NIImportAffixes(&raw mut (*d).obj, filename);
            pfree(filename as *mut c_void);
            affloaded = true;
        } else if strcmp((*defel).defname, c"stopwords".as_ptr()) == 0 {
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
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized Ispell parameter: \"%s\"", (*defel).defname)
            );
        }
    });

    if affloaded && dictloaded {
        NISortDictionary(&raw mut (*d).obj);
        NISortAffixes(&raw mut (*d).obj);
    } else if !affloaded {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("missing AffFile parameter")
        );
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("missing DictFile parameter")
        );
    }

    NIFinishBuild(&raw mut (*d).obj);

    PointerGetDatum(d)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispell_lexize(fcinfo: FunctionCallInfo) -> Datum {
    let d: *mut DictISpell = PG_GETARG_POINTER(fcinfo, 0) as *mut DictISpell;
    let in_: *mut c_char = PG_GETARG_POINTER(fcinfo, 1) as *mut c_char;
    let len: int32 = PG_GETARG_INT32(fcinfo, 2);
    let txt: *mut c_char;
    let res: *mut TSLexeme;
    let mut ptr: *mut TSLexeme;
    let mut cptr: *mut TSLexeme;

    if len <= 0 {
        return PointerGetDatum(null_mut::<c_void>());
    }

    /* the int32 length is converted to the size_t parameter */
    txt = str_tolower(in_, len as usize, DEFAULT_COLLATION_OID as Oid);
    res = NINormalizeWord(&raw mut (*d).obj, txt);

    if res.is_null() {
        return PointerGetDatum(null_mut::<c_void>());
    }

    cptr = res;
    ptr = cptr;
    while !(*ptr).lexeme.is_null() {
        if searchstoplist(&raw mut (*d).stoplist, (*ptr).lexeme) {
            pfree((*ptr).lexeme as *mut c_void);
            (*ptr).lexeme = null_mut();
        } else {
            if cptr != ptr {
                memcpy(
                    cptr as *mut c_void,
                    ptr as *const c_void,
                    size_of::<TSLexeme>(),
                );
            }
            cptr = cptr.add(1);
        }
        ptr = ptr.add(1);
    }
    (*cptr).lexeme = null_mut();

    PointerGetDatum(res)
}
