/*-------------------------------------------------------------------------
 *
 * dict_synonym.rs
 *		Synonym dictionary: replace word by its synonym
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/dict_synonym.rs
 *
 * Ported from dict_synonym.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{bsearch, isspace, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(dsynonym_init(_));
pg_check_decl!(dsynonym_lexize(_));

#[repr(C)]
struct Syn {
    in_: *mut c_char,
    out: *mut c_char,
    flags: uint16,
}

#[repr(C)]
struct DictSyn {
    len: c_int, /* length of syn array */
    syn: *mut Syn,
    case_sensitive: bool,
}

/*
 * Finds the next whitespace-delimited word within the 'in' string.
 * Returns a pointer to the first character of the word, and a pointer
 * to the next byte after the last character in the word (in *end).
 * Character '*' at the end of word will not be treated as word
 * character if flags is not null.
 */
unsafe fn findwrd(mut in_: *mut c_char, end: *mut *mut c_char, flags: *mut uint16) -> *mut c_char {
    let start: *mut c_char;
    let mut lastchar: *mut c_char;

    /* Skip leading spaces */
    while *in_ != 0 && isspace(*in_ as c_uchar as c_int) != 0 {
        in_ = in_.offset(pg_mblen_cstr(in_) as isize);
    }

    /* Return NULL on empty lines */
    if *in_ == b'\0' as c_char {
        *end = null_mut();
        return null_mut();
    }

    start = in_;
    lastchar = start;

    /* Find end of word */
    while *in_ != 0 && isspace(*in_ as c_uchar as c_int) == 0 {
        lastchar = in_;
        in_ = in_.offset(pg_mblen_cstr(in_) as isize);
    }

    if in_.offset_from(lastchar) == 1 && t_iseq(lastchar, b'*') && !flags.is_null() {
        /* the int constant is converted to uint16 by the assignment */
        *flags = TSL_PREFIX as uint16;
        *end = lastchar;
    } else {
        if !flags.is_null() {
            *flags = 0;
        }
        *end = in_;
    }

    start
}

/*
 * Static in the C, but passed to qsort() and bsearch() as a C function
 * pointer, so it has the C ABI.
 */
unsafe extern "C" fn compareSyn(a: *const c_void, b: *const c_void) -> c_int {
    strcmp((*(a as *const Syn)).in_, (*(b as *const Syn)).in_)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsynonym_init(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dsynonym_init);
    let dictoptions: *mut List = PG_GETARG_POINTER(fcinfo, 0) as *mut List;
    let d: *mut DictSyn;
    let mut l: *mut ListCell;
    let mut filename: *mut c_char = null_mut();
    let mut case_sensitive: bool = false;
    let mut trst = MaybeUninit::<tsearch_readline_state>::uninit();
    let mut starti: *mut c_char;
    let mut starto: *mut c_char;
    let mut end: *mut c_char = null_mut();
    let mut cur: c_int = 0;
    let mut line: *mut c_char;
    let mut flags: uint16 = 0;

    foreach!(l, dictoptions, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;

        if strcmp((*defel).defname, c"synonyms".as_ptr()) == 0 {
            filename = defGetString(defel);
        } else if strcmp((*defel).defname, c"casesensitive".as_ptr()) == 0 {
            case_sensitive = defGetBoolean(defel);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized synonym parameter: \"%s\"", (*defel).defname)
            );
        }
    });

    if filename.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("missing Synonyms parameter")
        );
    }

    filename = get_tsearch_config_filename(filename, c"syn".as_ptr());

    if !tsearch_readline_begin(trst.as_mut_ptr(), filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("could not open synonym file \"%s\": %m", filename)
        );
    }

    d = palloc0_object::<DictSyn>();

    loop {
        line = tsearch_readline(trst.as_mut_ptr());
        if line.is_null() {
            break;
        }

        /* each "goto skipline" is a break out of this block */
        'skipline: {
            starti = findwrd(line, &raw mut end, null_mut());
            if starti.is_null() {
                /* Empty line */
                break 'skipline;
            }
            if *end == b'\0' as c_char {
                /* A line with only one word. Ignore silently. */
                break 'skipline;
            }
            *end = b'\0' as c_char;

            starto = findwrd(end.add(1), &raw mut end, &raw mut flags);
            if starto.is_null() {
                /* A line with only one word (+whitespace). Ignore silently. */
                break 'skipline;
            }
            *end = b'\0' as c_char;

            /*
             * starti now points to the first word, and starto to the second word
             * on the line, with a \0 terminator at the end of both words.
             */

            if cur >= (*d).len {
                if (*d).len == 0 {
                    (*d).len = 64;
                    /* the int is converted to Size by palloc_array() */
                    (*d).syn = palloc_array::<Syn>((*d).len as Size);
                } else {
                    (*d).len = (*d).len.wrapping_mul(2);
                    /* the int is converted to Size by repalloc_array() */
                    (*d).syn = repalloc_array::<Syn>((*d).syn, (*d).len as Size);
                }
            }

            if case_sensitive {
                (*(*d).syn.offset(cur as isize)).in_ = pstrdup(starti);
                (*(*d).syn.offset(cur as isize)).out = pstrdup(starto);
            } else {
                (*(*d).syn.offset(cur as isize)).in_ =
                    str_tolower(starti, strlen(starti), DEFAULT_COLLATION_OID as Oid);
                (*(*d).syn.offset(cur as isize)).out =
                    str_tolower(starto, strlen(starto), DEFAULT_COLLATION_OID as Oid);
            }

            (*(*d).syn.offset(cur as isize)).flags = flags;

            cur += 1;
        }

        /* skipline: */
        pfree(line as *mut c_void);
    }

    tsearch_readline_end(trst.as_mut_ptr());
    pfree(filename as *mut c_void);

    (*d).len = cur;
    /* the int count is converted to size_t */
    qsort((*d).syn, (*d).len as usize, size_of::<Syn>(), compareSyn);

    (*d).case_sensitive = case_sensitive;

    PointerGetDatum(d)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsynonym_lexize(fcinfo: FunctionCallInfo) -> Datum {
    let d: *mut DictSyn = PG_GETARG_POINTER(fcinfo, 0) as *mut DictSyn;
    let in_: *mut c_char = PG_GETARG_POINTER(fcinfo, 1) as *mut c_char;
    let len: int32 = PG_GETARG_INT32(fcinfo, 2);
    /* uninitialized in the C */
    let mut key: Syn = Syn {
        in_: null_mut(),
        out: null_mut(),
        flags: 0,
    };
    let found: *mut Syn;
    let res: *mut TSLexeme;

    /* note: d->len test protects against Solaris bsearch-of-no-items bug */
    if len <= 0 || (*d).len <= 0 {
        return PointerGetDatum(null_mut::<c_void>());
    }

    /* the int32 length is converted to the size_t parameter */
    if (*d).case_sensitive {
        key.in_ = pnstrdup(in_, len as Size);
    } else {
        key.in_ = str_tolower(in_, len as usize, DEFAULT_COLLATION_OID as Oid);
    }

    key.out = null_mut();

    /* the int count is converted to size_t */
    found = bsearch(
        (&raw const key) as *const c_void,
        (*d).syn as *const c_void,
        (*d).len as usize,
        size_of::<Syn>(),
        Some(compareSyn),
    ) as *mut Syn;
    pfree(key.in_ as *mut c_void);

    if found.is_null() {
        return PointerGetDatum(null_mut::<c_void>());
    }

    res = palloc0_array::<TSLexeme>(2);
    (*res.add(0)).lexeme = pstrdup((*found).out);
    (*res.add(0)).flags = (*found).flags;

    PointerGetDatum(res)
}
