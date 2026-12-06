/*-------------------------------------------------------------------------
 *
 * dict_snowball.c
 *		Snowball dictionary
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/snowball/dict_snowball.c
 *
 * Ported from dict_snowball.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr;

use pg_sys::libc::{memcpy, strcmp, strlen};
use pg_sys::snowball::*;
use pg_sys::*;

/* Some platforms define MAXINT and/or MININT, causing conflicts */
/* #ifdef MAXINT #undef MAXINT #endif; #ifdef MININT #undef MININT #endif */

/* Now we can include the original Snowball snowball_runtime.h */
/* #include "snowball/libstemmer/snowball_runtime.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_basque.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_catalan.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_danish.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_dutch.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_dutch_porter.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_english.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_finnish.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_french.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_german.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_indonesian.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_irish.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_italian.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_norwegian.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_porter.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_portuguese.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_spanish.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_1_swedish.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_2_hungarian.h" */
/* #include "snowball/libstemmer/stem_ISO_8859_2_polish.h" */
/* #include "snowball/libstemmer/stem_KOI8_R_russian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_arabic.h" */
/* #include "snowball/libstemmer/stem_UTF_8_armenian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_basque.h" */
/* #include "snowball/libstemmer/stem_UTF_8_catalan.h" */
/* #include "snowball/libstemmer/stem_UTF_8_danish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_dutch.h" */
/* #include "snowball/libstemmer/stem_UTF_8_dutch_porter.h" */
/* #include "snowball/libstemmer/stem_UTF_8_english.h" */
/* #include "snowball/libstemmer/stem_UTF_8_esperanto.h" */
/* #include "snowball/libstemmer/stem_UTF_8_estonian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_finnish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_french.h" */
/* #include "snowball/libstemmer/stem_UTF_8_german.h" */
/* #include "snowball/libstemmer/stem_UTF_8_greek.h" */
/* #include "snowball/libstemmer/stem_UTF_8_hindi.h" */
/* #include "snowball/libstemmer/stem_UTF_8_hungarian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_indonesian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_irish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_italian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_lithuanian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_nepali.h" */
/* #include "snowball/libstemmer/stem_UTF_8_norwegian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_polish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_porter.h" */
/* #include "snowball/libstemmer/stem_UTF_8_portuguese.h" */
/* #include "snowball/libstemmer/stem_UTF_8_romanian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_russian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_serbian.h" */
/* #include "snowball/libstemmer/stem_UTF_8_spanish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_swedish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_tamil.h" */
/* #include "snowball/libstemmer/stem_UTF_8_turkish.h" */
/* #include "snowball/libstemmer/stem_UTF_8_yiddish.h" */
/* The declarations of these headers are pg_sys::snowball's (snowball_wrapper.h). */

PG_MODULE_MAGIC_EXT!(
    .name = c"dict_snowball",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(dsnowball_init);

PG_FUNCTION_INFO_V1!(dsnowball_lexize);

/* List of supported modules */
#[repr(C)]
struct stemmer_module {
    name: *const c_char,
    enc: pg_enc,
    create: Option<unsafe extern "C" fn() -> *mut SN_env>,
    close: Option<unsafe extern "C" fn(*mut SN_env)>,
    stem: Option<unsafe extern "C" fn(*mut SN_env) -> c_int>,
}

/* Args: stemmer name, PG code for encoding, Snowball's name for encoding */
/*
 * #define STEMMER_MODULE(name,enc,senc) \
 *	{#name, enc, name##_##senc##_create_env, name##_##senc##_close_env, name##_##senc##_stem}
 *
 * The pasted names are spelled out by each row (port/RULES.md, section 4).
 */
macro_rules! STEMMER_MODULE {
    ($name:ident, $enc:expr, $create:ident, $close:ident, $stem:ident) => {
        stemmer_module {
            name: concat!(stringify!($name), "\0").as_ptr().cast::<c_char>(),
            enc: $enc,
            create: Some($create),
            close: Some($close),
            stem: Some($stem),
        }
    };
}

#[rustfmt::skip]
static stemmer_modules: StaticConst<[stemmer_module; 55]> = StaticConst([
        /*
         * Stemmers list from Snowball distribution
         */
        STEMMER_MODULE!(basque, PG_LATIN1, basque_ISO_8859_1_create_env, basque_ISO_8859_1_close_env, basque_ISO_8859_1_stem),
        STEMMER_MODULE!(catalan, PG_LATIN1, catalan_ISO_8859_1_create_env, catalan_ISO_8859_1_close_env, catalan_ISO_8859_1_stem),
        STEMMER_MODULE!(danish, PG_LATIN1, danish_ISO_8859_1_create_env, danish_ISO_8859_1_close_env, danish_ISO_8859_1_stem),
        STEMMER_MODULE!(dutch, PG_LATIN1, dutch_ISO_8859_1_create_env, dutch_ISO_8859_1_close_env, dutch_ISO_8859_1_stem),
        STEMMER_MODULE!(dutch_porter, PG_LATIN1, dutch_porter_ISO_8859_1_create_env, dutch_porter_ISO_8859_1_close_env, dutch_porter_ISO_8859_1_stem),
        STEMMER_MODULE!(english, PG_LATIN1, english_ISO_8859_1_create_env, english_ISO_8859_1_close_env, english_ISO_8859_1_stem),
        STEMMER_MODULE!(finnish, PG_LATIN1, finnish_ISO_8859_1_create_env, finnish_ISO_8859_1_close_env, finnish_ISO_8859_1_stem),
        STEMMER_MODULE!(french, PG_LATIN1, french_ISO_8859_1_create_env, french_ISO_8859_1_close_env, french_ISO_8859_1_stem),
        STEMMER_MODULE!(german, PG_LATIN1, german_ISO_8859_1_create_env, german_ISO_8859_1_close_env, german_ISO_8859_1_stem),
        STEMMER_MODULE!(indonesian, PG_LATIN1, indonesian_ISO_8859_1_create_env, indonesian_ISO_8859_1_close_env, indonesian_ISO_8859_1_stem),
        STEMMER_MODULE!(irish, PG_LATIN1, irish_ISO_8859_1_create_env, irish_ISO_8859_1_close_env, irish_ISO_8859_1_stem),
        STEMMER_MODULE!(italian, PG_LATIN1, italian_ISO_8859_1_create_env, italian_ISO_8859_1_close_env, italian_ISO_8859_1_stem),
        STEMMER_MODULE!(norwegian, PG_LATIN1, norwegian_ISO_8859_1_create_env, norwegian_ISO_8859_1_close_env, norwegian_ISO_8859_1_stem),
        STEMMER_MODULE!(porter, PG_LATIN1, porter_ISO_8859_1_create_env, porter_ISO_8859_1_close_env, porter_ISO_8859_1_stem),
        STEMMER_MODULE!(portuguese, PG_LATIN1, portuguese_ISO_8859_1_create_env, portuguese_ISO_8859_1_close_env, portuguese_ISO_8859_1_stem),
        STEMMER_MODULE!(spanish, PG_LATIN1, spanish_ISO_8859_1_create_env, spanish_ISO_8859_1_close_env, spanish_ISO_8859_1_stem),
        STEMMER_MODULE!(swedish, PG_LATIN1, swedish_ISO_8859_1_create_env, swedish_ISO_8859_1_close_env, swedish_ISO_8859_1_stem),
        STEMMER_MODULE!(hungarian, PG_LATIN2, hungarian_ISO_8859_2_create_env, hungarian_ISO_8859_2_close_env, hungarian_ISO_8859_2_stem),
        STEMMER_MODULE!(polish, PG_LATIN2, polish_ISO_8859_2_create_env, polish_ISO_8859_2_close_env, polish_ISO_8859_2_stem),
        STEMMER_MODULE!(russian, PG_KOI8R, russian_KOI8_R_create_env, russian_KOI8_R_close_env, russian_KOI8_R_stem),
        STEMMER_MODULE!(arabic, PG_UTF8, arabic_UTF_8_create_env, arabic_UTF_8_close_env, arabic_UTF_8_stem),
        STEMMER_MODULE!(armenian, PG_UTF8, armenian_UTF_8_create_env, armenian_UTF_8_close_env, armenian_UTF_8_stem),
        STEMMER_MODULE!(basque, PG_UTF8, basque_UTF_8_create_env, basque_UTF_8_close_env, basque_UTF_8_stem),
        STEMMER_MODULE!(catalan, PG_UTF8, catalan_UTF_8_create_env, catalan_UTF_8_close_env, catalan_UTF_8_stem),
        STEMMER_MODULE!(danish, PG_UTF8, danish_UTF_8_create_env, danish_UTF_8_close_env, danish_UTF_8_stem),
        STEMMER_MODULE!(dutch, PG_UTF8, dutch_UTF_8_create_env, dutch_UTF_8_close_env, dutch_UTF_8_stem),
        STEMMER_MODULE!(dutch_porter, PG_UTF8, dutch_porter_UTF_8_create_env, dutch_porter_UTF_8_close_env, dutch_porter_UTF_8_stem),
        STEMMER_MODULE!(english, PG_UTF8, english_UTF_8_create_env, english_UTF_8_close_env, english_UTF_8_stem),
        STEMMER_MODULE!(esperanto, PG_UTF8, esperanto_UTF_8_create_env, esperanto_UTF_8_close_env, esperanto_UTF_8_stem),
        STEMMER_MODULE!(estonian, PG_UTF8, estonian_UTF_8_create_env, estonian_UTF_8_close_env, estonian_UTF_8_stem),
        STEMMER_MODULE!(finnish, PG_UTF8, finnish_UTF_8_create_env, finnish_UTF_8_close_env, finnish_UTF_8_stem),
        STEMMER_MODULE!(french, PG_UTF8, french_UTF_8_create_env, french_UTF_8_close_env, french_UTF_8_stem),
        STEMMER_MODULE!(german, PG_UTF8, german_UTF_8_create_env, german_UTF_8_close_env, german_UTF_8_stem),
        STEMMER_MODULE!(greek, PG_UTF8, greek_UTF_8_create_env, greek_UTF_8_close_env, greek_UTF_8_stem),
        STEMMER_MODULE!(hindi, PG_UTF8, hindi_UTF_8_create_env, hindi_UTF_8_close_env, hindi_UTF_8_stem),
        STEMMER_MODULE!(hungarian, PG_UTF8, hungarian_UTF_8_create_env, hungarian_UTF_8_close_env, hungarian_UTF_8_stem),
        STEMMER_MODULE!(indonesian, PG_UTF8, indonesian_UTF_8_create_env, indonesian_UTF_8_close_env, indonesian_UTF_8_stem),
        STEMMER_MODULE!(irish, PG_UTF8, irish_UTF_8_create_env, irish_UTF_8_close_env, irish_UTF_8_stem),
        STEMMER_MODULE!(italian, PG_UTF8, italian_UTF_8_create_env, italian_UTF_8_close_env, italian_UTF_8_stem),
        STEMMER_MODULE!(lithuanian, PG_UTF8, lithuanian_UTF_8_create_env, lithuanian_UTF_8_close_env, lithuanian_UTF_8_stem),
        STEMMER_MODULE!(nepali, PG_UTF8, nepali_UTF_8_create_env, nepali_UTF_8_close_env, nepali_UTF_8_stem),
        STEMMER_MODULE!(norwegian, PG_UTF8, norwegian_UTF_8_create_env, norwegian_UTF_8_close_env, norwegian_UTF_8_stem),
        STEMMER_MODULE!(porter, PG_UTF8, porter_UTF_8_create_env, porter_UTF_8_close_env, porter_UTF_8_stem),
        STEMMER_MODULE!(polish, PG_UTF8, polish_UTF_8_create_env, polish_UTF_8_close_env, polish_UTF_8_stem),
        STEMMER_MODULE!(portuguese, PG_UTF8, portuguese_UTF_8_create_env, portuguese_UTF_8_close_env, portuguese_UTF_8_stem),
        STEMMER_MODULE!(romanian, PG_UTF8, romanian_UTF_8_create_env, romanian_UTF_8_close_env, romanian_UTF_8_stem),
        STEMMER_MODULE!(russian, PG_UTF8, russian_UTF_8_create_env, russian_UTF_8_close_env, russian_UTF_8_stem),
        STEMMER_MODULE!(serbian, PG_UTF8, serbian_UTF_8_create_env, serbian_UTF_8_close_env, serbian_UTF_8_stem),
        STEMMER_MODULE!(spanish, PG_UTF8, spanish_UTF_8_create_env, spanish_UTF_8_close_env, spanish_UTF_8_stem),
        STEMMER_MODULE!(swedish, PG_UTF8, swedish_UTF_8_create_env, swedish_UTF_8_close_env, swedish_UTF_8_stem),
        STEMMER_MODULE!(tamil, PG_UTF8, tamil_UTF_8_create_env, tamil_UTF_8_close_env, tamil_UTF_8_stem),
        STEMMER_MODULE!(turkish, PG_UTF8, turkish_UTF_8_create_env, turkish_UTF_8_close_env, turkish_UTF_8_stem),
        STEMMER_MODULE!(yiddish, PG_UTF8, yiddish_UTF_8_create_env, yiddish_UTF_8_close_env, yiddish_UTF_8_stem),

        /*
         * Stemmer with PG_SQL_ASCII encoding should be valid for any server
         * encoding
         */
        STEMMER_MODULE!(english, PG_SQL_ASCII, english_ISO_8859_1_create_env, english_ISO_8859_1_close_env, english_ISO_8859_1_stem),

        /* list end marker */
        stemmer_module {
            name: ptr::null(),
            enc: 0,
            create: None,
            close: None,
            stem: None,
        },
]);

#[repr(C)]
struct DictSnowball {
    z: *mut SN_env,
    stoplist: StopList,
    needrecode: bool, /* needs recoding before/after call stem */
    stem: Option<unsafe extern "C" fn(z: *mut SN_env) -> c_int>,

    /*
     * snowball saves alloced memory between calls, so we should run it in our
     * private memory context. Note, init function is executed in long lived
     * context, so we just remember CurrentMemoryContext
     */
    dictCtx: MemoryContext,
}

/* sizeof and offsetof of the C struct on 64-bit targets (a C program compiled against 19.0's headers) */
const _: () = {
    assert!(size_of::<DictSnowball>() == 48);
    assert!(core::mem::offset_of!(DictSnowball, z) == 0);
    assert!(core::mem::offset_of!(DictSnowball, stoplist) == 8);
    assert!(core::mem::offset_of!(DictSnowball, needrecode) == 24);
    assert!(core::mem::offset_of!(DictSnowball, stem) == 32);
    assert!(core::mem::offset_of!(DictSnowball, dictCtx) == 40);
    assert!(size_of::<stemmer_module>() == 40);
    assert!(core::mem::offset_of!(stemmer_module, enc) == 8);
    assert!(core::mem::offset_of!(stemmer_module, create) == 16);
    assert!(core::mem::offset_of!(stemmer_module, close) == 24);
    assert!(core::mem::offset_of!(stemmer_module, stem) == 32);
};

unsafe fn locate_stem_module(d: *mut DictSnowball, lang: *const c_char) {
    pg_func!(locate_stem_module);
    let mut m: *const stemmer_module;

    /*
     * First, try to find exact match of stemmer module. Stemmer with
     * PG_SQL_ASCII encoding is treated as working with any server encoding
     */
    m = (&raw const stemmer_modules.0).cast::<stemmer_module>();
    while !(*m).name.is_null() {
        if ((*m).enc == PG_SQL_ASCII || (*m).enc == GetDatabaseEncoding() as pg_enc)
            && pg_strcasecmp((*m).name, lang) == 0
        {
            (*d).stem = (*m).stem;
            (*d).z = (*m).create.unwrap_unchecked()();
            (*d).needrecode = false;
            return;
        }
        m = m.add(1);
    }

    /*
     * Second, try to find stemmer for needed language for UTF8 encoding.
     */
    m = (&raw const stemmer_modules.0).cast::<stemmer_module>();
    while !(*m).name.is_null() {
        if (*m).enc == PG_UTF8 && pg_strcasecmp((*m).name, lang) == 0 {
            (*d).stem = (*m).stem;
            (*d).z = (*m).create.unwrap_unchecked()();
            (*d).needrecode = true;
            return;
        }
        m = m.add(1);
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_UNDEFINED_OBJECT),
        errmsg!(
            "no Snowball stemmer available for language \"%s\" and encoding \"%s\"",
            lang,
            GetDatabaseEncodingName()
        )
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsnowball_init(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dsnowball_init);
    let dictoptions: *mut List = PG_GETARG_POINTER(fcinfo, 0) as *mut List;
    let d: *mut DictSnowball;
    let mut stoploaded: bool = false;
    let mut l: *mut ListCell;

    d = palloc0_object::<DictSnowball>();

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
        } else if strcmp((*defel).defname, c"language".as_ptr()) == 0 {
            if (*d).stem.is_some() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("multiple Language parameters")
                );
            }
            locate_stem_module(d, defGetString(defel));
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized Snowball parameter: \"%s\"", (*defel).defname)
            );
        }
    });

    if (*d).stem.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("missing Language parameter")
        );
    }

    (*d).dictCtx = CurrentMemoryContext;

    return PointerGetDatum(d);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsnowball_lexize(fcinfo: FunctionCallInfo) -> Datum {
    let d: *mut DictSnowball = PG_GETARG_POINTER(fcinfo, 0) as *mut DictSnowball;
    let in_: *mut c_char = PG_GETARG_POINTER(fcinfo, 1) as *mut c_char;
    let len: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut txt: *mut c_char = str_tolower(in_, len as usize, DEFAULT_COLLATION_OID as Oid);
    let res: *mut TSLexeme = palloc0_array::<TSLexeme>(2);

    /*
     * Do not pass strings exceeding 1000 bytes to the stemmer, as they're
     * surely not words in any human language.  This restriction avoids
     * wasting cycles on stuff like base64-encoded data, and it protects us
     * against possible inefficiency or misbehavior in the stemmer.  (For
     * example, the Turkish stemmer has an indefinite recursion, so it can
     * crash on long-enough strings.)  However, Snowball dictionaries are
     * defined to recognize all strings, so we can't reject the string as an
     * unknown word.
     */
    if len > 1000 {
        /* return the lexeme lowercased, but otherwise unmodified */
        (*res).lexeme = txt;
    } else if *txt == b'\0' as c_char || searchstoplist(&raw mut (*d).stoplist, txt) {
        /* empty or stopword, so report as stopword */
        pfree(txt as *mut c_void);
    } else {
        let saveCtx: MemoryContext;

        /*
         * recode to utf8 if stemmer is utf8 and doesn't match server encoding
         */
        if (*d).needrecode {
            let recoded: *mut c_char;

            recoded = pg_server_to_any(txt, strlen(txt) as c_int, PG_UTF8 as c_int);
            if recoded != txt {
                pfree(txt as *mut c_void);
                txt = recoded;
            }
        }

        /* see comment about d->dictCtx */
        saveCtx = MemoryContextSwitchTo((*d).dictCtx);
        SN_set_current((*d).z, strlen(txt) as c_int, txt as *mut symbol);
        (*d).stem.unwrap_unchecked()((*d).z);
        MemoryContextSwitchTo(saveCtx);

        if !(*(*d).z).p.is_null() && (*(*d).z).l != 0 {
            txt = repalloc(txt as *mut c_void, (*(*d).z).l.wrapping_add(1) as Size) as *mut c_char;
            memcpy(
                txt as *mut c_void,
                (*(*d).z).p as *const c_void,
                (*(*d).z).l as usize,
            );
            *txt.offset((*(*d).z).l as isize) = b'\0' as c_char;
        }

        /* back recode if needed */
        if (*d).needrecode {
            let recoded: *mut c_char;

            recoded = pg_any_to_server(txt, strlen(txt) as c_int, PG_UTF8 as c_int);
            if recoded != txt {
                pfree(txt as *mut c_void);
                txt = recoded;
            }
        }

        (*res).lexeme = txt;
    }

    return PointerGetDatum(res);
}
