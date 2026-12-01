/*-------------------------------------------------------------------------
 *
 * dict_thesaurus.rs
 *		Thesaurus dictionary: phrase to phrase substitution
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/dict_thesaurus.rs
 *
 * Ported from dict_thesaurus.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{bsearch, isspace, memcpy, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(thesaurus_init(_));
pg_check_decl!(thesaurus_lexize(_));

/*
 * Temporary we use TSLexeme.flags for inner use...
 */
const DT_USEASIS: c_int = 0x1000;

#[repr(C)]
struct LexemeInfo {
    idsubst: uint32,    /* entry's number in DictThesaurus->subst */
    posinsubst: uint16, /* pos info in entry */
    tnvariant: uint16,  /* total num lexemes in one variant */
    nextentry: *mut LexemeInfo,
    nextvariant: *mut LexemeInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TheLexeme {
    lexeme: *mut c_char,
    entries: *mut LexemeInfo,
}

#[repr(C)]
struct TheSubstitute {
    lastlexeme: uint16, /* number lexemes to substitute */
    reslen: uint16,
    res: *mut TSLexeme, /* prepared substituted result */
}

#[repr(C)]
struct DictThesaurus {
    /* subdictionary to normalize lexemes */
    subdictOid: Oid,
    subdict: *mut TSDictionaryCacheEntry,

    /* Array to search lexeme by exact match */
    wrds: *mut TheLexeme,
    nwrds: c_int,  /* current number of words */
    ntwrds: c_int, /* allocated array length */

    /*
     * Storage of substituted result, n-th element is for n-th expression
     */
    subst: *mut TheSubstitute,
    nsubst: c_int,
}

unsafe fn newLexeme(
    d: *mut DictThesaurus,
    b: *mut c_char,
    e: *mut c_char,
    idsubst: uint32,
    posinsubst: uint16,
) {
    let ptr: *mut TheLexeme;

    if (*d).nwrds >= (*d).ntwrds {
        if (*d).ntwrds == 0 {
            (*d).ntwrds = 16;
            (*d).wrds = palloc_array::<TheLexeme>((*d).ntwrds as Size);
        } else {
            (*d).ntwrds = (*d).ntwrds.wrapping_mul(2);
            (*d).wrds = repalloc_array((*d).wrds, (*d).ntwrds as Size);
        }
    }

    ptr = (*d).wrds.offset((*d).nwrds as isize);
    (*d).nwrds += 1;

    /* the ptrdiff_t is converted to Size by the calls */
    (*ptr).lexeme = palloc((e.offset_from(b) + 1) as Size) as *mut c_char;

    memcpy(
        (*ptr).lexeme as *mut c_void,
        b as *const c_void,
        e.offset_from(b) as usize,
    );
    *(*ptr).lexeme.offset(e.offset_from(b)) = b'\0' as c_char;

    (*ptr).entries = palloc_object::<LexemeInfo>();

    (*(*ptr).entries).nextentry = null_mut();
    (*(*ptr).entries).idsubst = idsubst;
    (*(*ptr).entries).posinsubst = posinsubst;
}

unsafe fn addWrd(
    d: *mut DictThesaurus,
    b: *mut c_char,
    e: *mut c_char,
    idsubst: uint32,
    nwrd: uint16,
    posinsubst: uint16,
    useasis: bool,
) {
    static mut nres: c_int = 0;
    static mut ntres: c_int = 0;
    let ptr: *mut TheSubstitute;

    if nwrd == 0 {
        ntres = 0;
        nres = ntres;

        /* the int is converted to uint32 for the comparison */
        if idsubst >= (*d).nsubst as uint32 {
            if (*d).nsubst == 0 {
                (*d).nsubst = 16;
                (*d).subst = palloc_array::<TheSubstitute>((*d).nsubst as Size);
            } else {
                (*d).nsubst = (*d).nsubst.wrapping_mul(2);
                (*d).subst = repalloc_array((*d).subst, (*d).nsubst as Size);
            }
        }
    }

    ptr = (*d).subst.add(idsubst as usize);

    /* computed in int, stored into the uint16 */
    (*ptr).lastlexeme = (posinsubst as c_int - 1) as uint16;

    if nres + 1 >= ntres {
        if ntres == 0 {
            ntres = 2;
            (*ptr).res = palloc_array::<TSLexeme>(ntres as Size);
        } else {
            ntres *= 2;
            (*ptr).res = repalloc_array((*ptr).res, ntres as Size);
        }
    }

    let r: *mut TSLexeme = (*ptr).res.offset(nres as isize);
    /* the ptrdiff_t is converted to Size by the calls */
    (*r).lexeme = palloc((e.offset_from(b) + 1) as Size) as *mut c_char;
    memcpy(
        (*r).lexeme as *mut c_void,
        b as *const c_void,
        e.offset_from(b) as usize,
    );
    *(*r).lexeme.offset(e.offset_from(b)) = b'\0' as c_char;

    (*r).nvariant = nwrd;
    if useasis {
        (*r).flags = DT_USEASIS as uint16;
    } else {
        (*r).flags = 0;
    }

    nres += 1;
    (*(*ptr).res.offset(nres as isize)).lexeme = null_mut();
}

const TR_WAITLEX: c_int = 1;
const TR_INLEX: c_int = 2;
const TR_WAITSUBS: c_int = 3;
const TR_INSUBS: c_int = 4;

unsafe fn thesaurusRead(filename: *const c_char, d: *mut DictThesaurus) {
    pg_func!(thesaurusRead);
    let real_filename: *mut c_char = get_tsearch_config_filename(filename, c"ths".as_ptr());
    let mut trst = MaybeUninit::<tsearch_readline_state>::uninit();
    let mut idsubst: uint32 = 0;
    let mut useasis: bool = false;
    let mut line: *mut c_char;

    if !tsearch_readline_begin(trst.as_mut_ptr(), real_filename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("could not open thesaurus file \"%s\": %m", real_filename)
        );
    }

    loop {
        line = tsearch_readline(trst.as_mut_ptr());
        if line.is_null() {
            break;
        }

        let mut ptr: *mut c_char;
        let mut state: c_int = TR_WAITLEX;
        let mut beginwrd: *mut c_char = null_mut();
        let mut posinsubst: uint32 = 0;
        let mut nwrd: uint32 = 0;

        ptr = line;

        /* is it a comment? */
        while *ptr != 0 && isspace(*ptr as c_uchar as c_int) != 0 {
            ptr = ptr.offset(pg_mblen_cstr(ptr) as isize);
        }

        if t_iseq(ptr, b'#') || *ptr == 0 || t_iseq(ptr, b'\n') || t_iseq(ptr, b'\r') {
            pfree(line as *mut c_void);
            continue;
        }

        while *ptr != 0 {
            if state == TR_WAITLEX {
                if t_iseq(ptr, b':') {
                    if posinsubst == 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_CONFIG_FILE_ERROR),
                            errmsg!("unexpected delimiter")
                        );
                    }
                    state = TR_WAITSUBS;
                } else if isspace(*ptr as c_uchar as c_int) == 0 {
                    beginwrd = ptr;
                    state = TR_INLEX;
                }
            } else if state == TR_INLEX {
                if t_iseq(ptr, b':') {
                    /* the uint32 is converted to the uint16 parameter */
                    newLexeme(d, beginwrd, ptr, idsubst, posinsubst as uint16);
                    posinsubst = posinsubst.wrapping_add(1);
                    state = TR_WAITSUBS;
                } else if isspace(*ptr as c_uchar as c_int) != 0 {
                    newLexeme(d, beginwrd, ptr, idsubst, posinsubst as uint16);
                    posinsubst = posinsubst.wrapping_add(1);
                    state = TR_WAITLEX;
                }
            } else if state == TR_WAITSUBS {
                if t_iseq(ptr, b'*') {
                    useasis = true;
                    state = TR_INSUBS;
                    beginwrd = ptr.offset(pg_mblen_cstr(ptr) as isize);
                } else if t_iseq(ptr, b'\\') {
                    useasis = false;
                    state = TR_INSUBS;
                    beginwrd = ptr.offset(pg_mblen_cstr(ptr) as isize);
                } else if isspace(*ptr as c_uchar as c_int) == 0 {
                    useasis = false;
                    beginwrd = ptr;
                    state = TR_INSUBS;
                }
            } else if state == TR_INSUBS {
                if isspace(*ptr as c_uchar as c_int) != 0 {
                    if ptr == beginwrd {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_CONFIG_FILE_ERROR),
                            errmsg!("unexpected end of line or lexeme")
                        );
                    }
                    /* the uint32 values are converted to the uint16 parameters */
                    addWrd(
                        d,
                        beginwrd,
                        ptr,
                        idsubst,
                        nwrd as uint16,
                        posinsubst as uint16,
                        useasis,
                    );
                    nwrd = nwrd.wrapping_add(1);
                    state = TR_WAITSUBS;
                }
            } else {
                elog!(ERROR, "unrecognized thesaurus state: %d", state);
            }

            ptr = ptr.offset(pg_mblen_cstr(ptr) as isize);
        }

        if state == TR_INSUBS {
            if ptr == beginwrd {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("unexpected end of line or lexeme")
                );
            }
            addWrd(
                d,
                beginwrd,
                ptr,
                idsubst,
                nwrd as uint16,
                posinsubst as uint16,
                useasis,
            );
            nwrd = nwrd.wrapping_add(1);
        }

        idsubst = idsubst.wrapping_add(1);

        if !(nwrd != 0 && posinsubst != 0) {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("unexpected end of line")
            );
        }

        /* (uint16) x is converted back to uint32 for the comparison */
        if nwrd != nwrd as uint16 as uint32 || posinsubst != posinsubst as uint16 as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("too many lexemes in thesaurus entry")
            );
        }

        pfree(line as *mut c_void);
    }

    /* the uint32 is converted to int */
    (*d).nsubst = idsubst as c_int;

    tsearch_readline_end(trst.as_mut_ptr());
    pfree(real_filename as *mut c_void);
}

unsafe fn addCompiledLexeme(
    mut newwrds: *mut TheLexeme,
    nnw: *mut c_int,
    tnm: *mut c_int,
    lexeme: *mut TSLexeme,
    src: *mut LexemeInfo,
    tnvariant: uint16,
) -> *mut TheLexeme {
    if *nnw >= *tnm {
        *tnm = (*tnm).wrapping_mul(2);
        /* the int is converted to size_t for the product */
        newwrds = repalloc(
            newwrds as *mut c_void,
            size_of::<TheLexeme>().wrapping_mul(*tnm as usize),
        ) as *mut TheLexeme;
    }

    let nw: *mut TheLexeme = newwrds.offset(*nnw as isize);

    (*nw).entries = palloc_object::<LexemeInfo>();

    if !lexeme.is_null() && !(*lexeme).lexeme.is_null() {
        (*nw).lexeme = pstrdup((*lexeme).lexeme);
        (*(*nw).entries).tnvariant = tnvariant;
    } else {
        (*nw).lexeme = null_mut();
        (*(*nw).entries).tnvariant = 1;
    }

    (*(*nw).entries).idsubst = (*src).idsubst;
    (*(*nw).entries).posinsubst = (*src).posinsubst;

    (*(*nw).entries).nextentry = null_mut();

    *nnw += 1;
    newwrds
}

unsafe fn cmpLexemeInfo(a: *mut LexemeInfo, b: *mut LexemeInfo) -> c_int {
    if a.is_null() || b.is_null() {
        return 0;
    }

    if (*a).idsubst == (*b).idsubst {
        if (*a).posinsubst == (*b).posinsubst {
            if (*a).tnvariant == (*b).tnvariant {
                return 0;
            }

            return if (*a).tnvariant > (*b).tnvariant {
                1
            } else {
                -1
            };
        }

        return if (*a).posinsubst > (*b).posinsubst {
            1
        } else {
            -1
        };
    }

    if (*a).idsubst > (*b).idsubst { 1 } else { -1 }
}

unsafe fn cmpLexeme(a: *const TheLexeme, b: *const TheLexeme) -> c_int {
    if (*a).lexeme.is_null() {
        if (*b).lexeme.is_null() {
            return 0;
        } else {
            return 1;
        }
    } else if (*b).lexeme.is_null() {
        return -1;
    }

    strcmp((*a).lexeme, (*b).lexeme)
}

/*
 * Static in the C, but passed to bsearch() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn cmpLexemeQ(a: *const c_void, b: *const c_void) -> c_int {
    cmpLexeme(a as *const TheLexeme, b as *const TheLexeme)
}

/*
 * Static in the C, but passed to qsort() as a C function pointer, so it has
 * the C ABI.
 */
unsafe extern "C" fn cmpTheLexeme(a: *const c_void, b: *const c_void) -> c_int {
    let la: *const TheLexeme = a as *const TheLexeme;
    let lb: *const TheLexeme = b as *const TheLexeme;
    let res: c_int;

    res = cmpLexeme(la, lb);
    if res != 0 {
        return res;
    }

    /* the negation is computed in int; the operand is -1, 0 or 1 */
    -cmpLexemeInfo((*la).entries, (*lb).entries)
}

unsafe fn compileTheLexeme(d: *mut DictThesaurus) {
    pg_func!(compileTheLexeme);
    let mut i: c_int;
    let mut nnw: c_int = 0;
    let mut tnm: c_int = 16;
    let mut newwrds: *mut TheLexeme = palloc_array::<TheLexeme>(tnm as Size);
    let mut ptrwrds: *mut TheLexeme;

    i = 0;
    while i < (*d).nwrds {
        let mut ptr: *mut TSLexeme;
        let w: *mut TheLexeme = (*d).wrds.offset(i as isize);

        if strcmp((*w).lexeme, c"?".as_ptr()) == 0 {
            /* Is stop word marker? */
            newwrds = addCompiledLexeme(
                newwrds,
                &raw mut nnw,
                &raw mut tnm,
                null_mut(),
                (*w).entries,
                0,
            );
        } else {
            /* the size_t length is converted to int32 */
            ptr = DatumGetPointer(FunctionCall4(
                &raw mut (*(*d).subdict).lexize,
                PointerGetDatum((*(*d).subdict).dictData),
                PointerGetDatum((*w).lexeme),
                Int32GetDatum(strlen((*w).lexeme) as int32),
                PointerGetDatum(null_mut::<c_void>()),
            )) as *mut TSLexeme;

            if ptr.is_null() {
                /*
                 * idsubst + 1 is a uint32, which %d reads as an int: the
                 * cast keeps the bits.
                 */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "thesaurus sample word \"%s\" isn't recognized by subdictionary (rule %d)",
                        (*w).lexeme,
                        (*(*w).entries).idsubst.wrapping_add(1) as c_int
                    )
                );
            } else if (*ptr).lexeme.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "thesaurus sample word \"%s\" is a stop word (rule %d)",
                        (*w).lexeme,
                        (*(*w).entries).idsubst.wrapping_add(1) as c_int
                    ),
                    errhint!("Use \"?\" to represent a stop word within a sample phrase.")
                );
            } else {
                while !(*ptr).lexeme.is_null() {
                    let mut remptr: *mut TSLexeme = ptr.add(1);
                    let mut tnvar: c_int = 1;
                    /* the uint16 is converted to int */
                    let curvar: c_int = (*ptr).nvariant as c_int;

                    /* compute n words in one variant */
                    while !(*remptr).lexeme.is_null() {
                        if (*remptr).nvariant != (*remptr.sub(1)).nvariant {
                            break;
                        }
                        tnvar += 1;
                        remptr = remptr.add(1);
                    }

                    remptr = ptr;
                    while !(*remptr).lexeme.is_null() && (*remptr).nvariant as c_int == curvar {
                        /* the int is converted to the uint16 parameter */
                        newwrds = addCompiledLexeme(
                            newwrds,
                            &raw mut nnw,
                            &raw mut tnm,
                            remptr,
                            (*w).entries,
                            tnvar as uint16,
                        );
                        remptr = remptr.add(1);
                    }

                    ptr = remptr;
                }
            }
        }

        pfree((*w).lexeme as *mut c_void);
        pfree((*w).entries as *mut c_void);
        i += 1;
    }

    if !(*d).wrds.is_null() {
        pfree((*d).wrds as *mut c_void);
    }
    (*d).wrds = newwrds;
    (*d).nwrds = nnw;
    (*d).ntwrds = tnm;

    if (*d).nwrds > 1 {
        /* the int count is converted to size_t by the call */
        qsort(
            (*d).wrds,
            (*d).nwrds as usize,
            size_of::<TheLexeme>(),
            cmpTheLexeme,
        );

        /* uniq */
        newwrds = (*d).wrds;
        ptrwrds = (*d).wrds.add(1);
        /* the int is converted to ptrdiff_t for the comparison */
        while ptrwrds.offset_from((*d).wrds) < (*d).nwrds as isize {
            if cmpLexeme(ptrwrds, newwrds) == 0 {
                if cmpLexemeInfo((*ptrwrds).entries, (*newwrds).entries) != 0 {
                    (*(*ptrwrds).entries).nextentry = (*newwrds).entries;
                    (*newwrds).entries = (*ptrwrds).entries;
                } else {
                    pfree((*ptrwrds).entries as *mut c_void);
                }

                if !(*ptrwrds).lexeme.is_null() {
                    pfree((*ptrwrds).lexeme as *mut c_void);
                }
            } else {
                newwrds = newwrds.add(1);
                *newwrds = *ptrwrds;
            }

            ptrwrds = ptrwrds.add(1);
        }

        /* the ptrdiff_t is converted to int */
        (*d).nwrds = (newwrds.offset_from((*d).wrds) + 1) as c_int;
        /* the int is converted to size_t for the product */
        (*d).wrds = repalloc(
            (*d).wrds as *mut c_void,
            size_of::<TheLexeme>().wrapping_mul((*d).nwrds as usize),
        ) as *mut TheLexeme;
    }
}

unsafe fn compileTheSubstitute(d: *mut DictThesaurus) {
    pg_func!(compileTheSubstitute);
    let mut i: c_int;

    i = 0;
    while i < (*d).nsubst {
        let s: *mut TheSubstitute = (*d).subst.offset(i as isize);
        let rem: *mut TSLexeme = (*s).res;
        let mut outptr: *mut TSLexeme;
        let mut inptr: *mut TSLexeme;
        let mut n: c_int = 2;

        (*s).res = palloc_array::<TSLexeme>(n as Size);
        outptr = (*s).res;
        (*outptr).lexeme = null_mut();
        inptr = rem;

        while !inptr.is_null() && !(*inptr).lexeme.is_null() {
            let mut lexized: *mut TSLexeme;
            /* uninitialized in the C; the fields read are assigned below */
            let mut tmplex: [TSLexeme; 2] = core::mem::zeroed();

            if ((*inptr).flags as c_int & DT_USEASIS) != 0 {
                /* do not lexize */
                tmplex[0] = *inptr;
                tmplex[0].flags = 0;
                tmplex[1].lexeme = null_mut();
                lexized = tmplex.as_mut_ptr();
            } else {
                /* the size_t length is converted to int32 */
                lexized = DatumGetPointer(FunctionCall4(
                    &raw mut (*(*d).subdict).lexize,
                    PointerGetDatum((*(*d).subdict).dictData),
                    PointerGetDatum((*inptr).lexeme),
                    Int32GetDatum(strlen((*inptr).lexeme) as int32),
                    PointerGetDatum(null_mut::<c_void>()),
                )) as *mut TSLexeme;
            }

            if !lexized.is_null() && !(*lexized).lexeme.is_null() {
                /* the ptrdiff_t is converted to int */
                let toset: c_int = if !(*lexized).lexeme.is_null() && outptr != (*s).res {
                    outptr.offset_from((*s).res) as c_int
                } else {
                    -1
                };

                while !(*lexized).lexeme.is_null() {
                    /* the int is converted to ptrdiff_t for the comparison */
                    if outptr.offset_from((*s).res) + 1 >= n as isize {
                        let diff: c_int = outptr.offset_from((*s).res) as c_int;

                        n = n.wrapping_mul(2);
                        /* the int is converted to size_t for the product */
                        (*s).res = repalloc(
                            (*s).res as *mut c_void,
                            size_of::<TSLexeme>().wrapping_mul(n as usize),
                        ) as *mut TSLexeme;
                        outptr = (*s).res.offset(diff as isize);
                    }

                    *outptr = *lexized;
                    (*outptr).lexeme = pstrdup((*lexized).lexeme);

                    outptr = outptr.add(1);
                    lexized = lexized.add(1);
                }

                if toset > 0 {
                    let t: *mut TSLexeme = (*s).res.offset(toset as isize);
                    /* computed in int, stored into the uint16 */
                    (*t).flags = ((*t).flags as c_int | TSL_ADDPOS) as uint16;
                }
            } else if !lexized.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "thesaurus substitute word \"%s\" is a stop word (rule %d)",
                        (*inptr).lexeme,
                        i + 1
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "thesaurus substitute word \"%s\" isn't recognized by subdictionary (rule %d)",
                        (*inptr).lexeme,
                        i + 1
                    )
                );
            }

            if !(*inptr).lexeme.is_null() {
                pfree((*inptr).lexeme as *mut c_void);
            }
            inptr = inptr.add(1);
        }

        if outptr == (*s).res {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("thesaurus substitute phrase is empty (rule %d)", i + 1)
            );
        }

        /* the ptrdiff_t is converted to uint16 */
        (*s).reslen = outptr.offset_from((*s).res) as uint16;

        pfree(rem as *mut c_void);
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn thesaurus_init(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(thesaurus_init);
    let dictoptions: *mut List = PG_GETARG_POINTER(fcinfo, 0) as *mut List;
    let d: *mut DictThesaurus;
    let mut subdictname: *mut c_char = null_mut();
    let mut fileloaded: bool = false;
    let namelist: *mut List;
    let mut l: *mut ListCell;

    d = palloc0_object::<DictThesaurus>();

    foreach!(l, dictoptions, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;

        if strcmp((*defel).defname, c"dictfile".as_ptr()) == 0 {
            if fileloaded {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple DictFile parameters")
                );
            }
            thesaurusRead(defGetString(defel), d);
            fileloaded = true;
        } else if strcmp((*defel).defname, c"dictionary".as_ptr()) == 0 {
            if !subdictname.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple Dictionary parameters")
                );
            }
            subdictname = pstrdup(defGetString(defel));
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized Thesaurus parameter: \"%s\"", (*defel).defname)
            );
        }
    });

    if !fileloaded {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("missing DictFile parameter")
        );
    }
    if subdictname.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("missing Dictionary parameter")
        );
    }

    namelist = stringToQualifiedNameList(subdictname, null_mut());
    (*d).subdictOid = get_ts_dict_oid(namelist, false);
    (*d).subdict = lookup_ts_dictionary_cache((*d).subdictOid);

    compileTheLexeme(d);
    compileTheSubstitute(d);

    PointerGetDatum(d)
}

unsafe fn findTheLexeme(d: *mut DictThesaurus, lexeme: *mut c_char) -> *mut LexemeInfo {
    let mut key: TheLexeme = TheLexeme {
        lexeme: null_mut(),
        entries: null_mut(),
    };
    let res: *mut TheLexeme;

    if (*d).nwrds == 0 {
        return null_mut();
    }

    key.lexeme = lexeme;
    key.entries = null_mut();

    /* the int count is converted to size_t by the call */
    res = bsearch(
        &raw const key as *const c_void,
        (*d).wrds as *const c_void,
        (*d).nwrds as usize,
        size_of::<TheLexeme>(),
        Some(cmpLexemeQ),
    ) as *mut TheLexeme;

    if res.is_null() {
        return null_mut();
    }
    (*res).entries
}

unsafe fn matchIdSubst(mut stored: *mut LexemeInfo, idsubst: uint32) -> bool {
    let mut res: bool = true;

    if !stored.is_null() {
        res = false;

        while !stored.is_null() {
            if (*stored).idsubst == idsubst {
                res = true;
                break;
            }
            stored = (*stored).nextvariant;
        }
    }

    res
}

unsafe fn findVariant(
    mut in_: *mut LexemeInfo,
    stored: *mut LexemeInfo,
    curpos: uint16,
    newin: *mut *mut LexemeInfo,
    newn: c_int,
) -> *mut LexemeInfo {
    loop {
        let mut i: c_int;
        let mut ptr: *mut LexemeInfo = *newin.add(0);

        i = 0;
        while i < newn {
            let ni: *mut *mut LexemeInfo = newin.offset(i as isize);

            while !(*ni).is_null() && (**ni).idsubst < (*ptr).idsubst {
                *ni = (**ni).nextentry;
            }

            if (*ni).is_null() {
                return in_;
            }

            if (**ni).idsubst > (*ptr).idsubst {
                ptr = *ni;
                /* i = -1; continue: the step makes it 0 */
                i = 0;
                continue;
            }

            while (**ni).idsubst == (*ptr).idsubst {
                /* the uint16 is promoted to int */
                if (**ni).posinsubst == curpos && (**ni).tnvariant as c_int == newn {
                    ptr = *ni;
                    break;
                }

                *ni = (**ni).nextentry;
                if (*ni).is_null() {
                    return in_;
                }
            }

            if (**ni).idsubst != (*ptr).idsubst {
                ptr = *ni;
                /* i = -1; continue: the step makes it 0 */
                i = 0;
                continue;
            }
            i += 1;
        }

        if i == newn
            && matchIdSubst(stored, (*ptr).idsubst)
            && (in_.is_null() || !matchIdSubst(in_, (*ptr).idsubst))
        {
            /* found */

            (*ptr).nextvariant = in_;
            in_ = ptr;
        }

        /* step forward */
        i = 0;
        while i < newn {
            *newin.offset(i as isize) = (**newin.offset(i as isize)).nextentry;
            i += 1;
        }
    }
}

unsafe fn copyTSLexeme(ts: *mut TheSubstitute) -> *mut TSLexeme {
    let res: *mut TSLexeme;
    let mut i: uint16;

    /* computed in int, converted to Size by the call */
    res = palloc_array::<TSLexeme>(((*ts).reslen as c_int + 1) as Size);
    i = 0;
    while i < (*ts).reslen {
        *res.add(i as usize) = *(*ts).res.add(i as usize);
        (*res.add(i as usize)).lexeme = pstrdup((*(*ts).res.add(i as usize)).lexeme);
        i += 1;
    }

    (*res.add((*ts).reslen as usize)).lexeme = null_mut();

    res
}

unsafe fn checkMatch(
    d: *mut DictThesaurus,
    mut info: *mut LexemeInfo,
    curpos: uint16,
    moreres: *mut bool,
) -> *mut TSLexeme {
    *moreres = false;
    while !info.is_null() {
        /* the int is converted to uint32 for the comparison */
        Assert!((*info).idsubst < (*d).nsubst as uint32);
        if !(*info).nextvariant.is_null() {
            *moreres = true;
        }
        if (*(*d).subst.add((*info).idsubst as usize)).lastlexeme == curpos {
            return copyTSLexeme((*d).subst.add((*info).idsubst as usize));
        }
        info = (*info).nextvariant;
    }

    null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn thesaurus_lexize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(thesaurus_lexize);
    let d: *mut DictThesaurus = PG_GETARG_POINTER(fcinfo, 0) as *mut DictThesaurus;
    let dstate: *mut DictSubState = PG_GETARG_POINTER(fcinfo, 3) as *mut DictSubState;
    let mut res: *mut TSLexeme;
    let stored: *mut LexemeInfo;
    let mut info: *mut LexemeInfo = null_mut();
    let mut curpos: uint16 = 0;
    let mut moreres: bool = false;

    if PG_NARGS(fcinfo) != 4 || dstate.is_null() {
        elog!(ERROR, "forbidden call of thesaurus or nested call");
    }

    if (*dstate).isend {
        return PointerGetDatum(null_mut::<c_void>());
    }
    stored = (*dstate).private_state as *mut LexemeInfo;

    if !stored.is_null() {
        /* computed in int, stored into the uint16 */
        curpos = ((*stored).posinsubst as c_int + 1) as uint16;
    }

    if !(*(*d).subdict).isvalid {
        (*d).subdict = lookup_ts_dictionary_cache((*d).subdictOid);
    }

    res = DatumGetPointer(FunctionCall4(
        &raw mut (*(*d).subdict).lexize,
        PointerGetDatum((*(*d).subdict).dictData),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
        PointerGetDatum(null_mut::<c_void>()),
    )) as *mut TSLexeme;

    if !res.is_null() && !(*res).lexeme.is_null() {
        let mut ptr: *mut TSLexeme = res;
        let mut basevar: *mut TSLexeme;

        while !(*ptr).lexeme.is_null() {
            let nv: uint16 = (*ptr).nvariant;
            let mut i: uint16;
            let mut nlex: uint16 = 0;
            let infos: *mut *mut LexemeInfo;

            basevar = ptr;
            while !(*ptr).lexeme.is_null() && nv == (*ptr).nvariant {
                nlex = nlex.wrapping_add(1);
                ptr = ptr.add(1);
            }

            infos = palloc_array::<*mut LexemeInfo>(nlex as Size);
            i = 0;
            while i < nlex {
                *infos.add(i as usize) = findTheLexeme(d, (*basevar.add(i as usize)).lexeme);
                if (*infos.add(i as usize)).is_null() {
                    break;
                }
                i += 1;
            }

            if i < nlex {
                /* no chance to find */
                pfree(infos as *mut c_void);
                continue;
            }

            /* the uint16 is converted to int */
            info = findVariant(info, stored, curpos, infos, nlex as c_int);
        }
    } else if !res.is_null() {
        /* stop-word */
        let mut infos: *mut LexemeInfo = findTheLexeme(d, null_mut());

        info = findVariant(null_mut(), stored, curpos, &raw mut infos, 1);
    } else {
        info = null_mut(); /* word isn't recognized */
    }

    (*dstate).private_state = info as *mut c_void;

    if info.is_null() {
        (*dstate).getnext = false;
        return PointerGetDatum(null_mut::<c_void>());
    }

    res = checkMatch(d, info, curpos, &raw mut moreres);
    if !res.is_null() {
        (*dstate).getnext = moreres;
        return PointerGetDatum(res);
    }

    (*dstate).getnext = true;

    PointerGetDatum(null_mut::<c_void>())
}
