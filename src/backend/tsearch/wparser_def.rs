/*-------------------------------------------------------------------------
 *
 * wparser_def.rs
 *		Default text search parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/wparser_def.rs
 *
 * Ported from wparser_def.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

#[cfg(WPARSER_TRACE)]
use pg_sys::libc::stderr;
use pg_sys::libc::{INT_MAX, isascii, memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(prsd_lextype(_));
pg_check_decl!(prsd_start(_));
pg_check_decl!(prsd_nexttoken(_));
pg_check_decl!(prsd_end(_));
pg_check_decl!(prsd_headline(_));

/* Define me to enable tracing of parser behavior */
/* #define WPARSER_TRACE */
/*
 * The tracing code is carried over under #[cfg(WPARSER_TRACE)], registered
 * in the root Cargo.toml; no supported build sets it.
 */

/* Output token categories */

const ASCIIWORD: c_int = 1;
const WORD_T: c_int = 2;
const NUMWORD: c_int = 3;
const EMAIL: c_int = 4;
const URL_T: c_int = 5;
const HOST: c_int = 6;
const SCIENTIFIC: c_int = 7;
const VERSIONNUMBER: c_int = 8;
const NUMPARTHWORD: c_int = 9;
const PARTHWORD: c_int = 10;
const ASCIIPARTHWORD: c_int = 11;
const SPACE: c_int = 12;
const TAG_T: c_int = 13;
const PROTOCOL: c_int = 14;
const NUMHWORD: c_int = 15;
const ASCIIHWORD: c_int = 16;
const HWORD: c_int = 17;
const URLPATH: c_int = 18;
const FILEPATH: c_int = 19;
const DECIMAL_T: c_int = 20;
const SIGNEDINT: c_int = 21;
const UNSIGNEDINT: c_int = 22;
const XMLENTITY: c_int = 23;

const LASTNUM: c_int = 23;

static tok_alias: [&CStr; 24] = [
    c"",
    c"asciiword",
    c"word",
    c"numword",
    c"email",
    c"url",
    c"host",
    c"sfloat",
    c"version",
    c"hword_numpart",
    c"hword_part",
    c"hword_asciipart",
    c"blank",
    c"tag",
    c"protocol",
    c"numhword",
    c"asciihword",
    c"hword",
    c"url_path",
    c"file",
    c"float",
    c"int",
    c"uint",
    c"entity",
];

static lex_descr: [&CStr; 24] = [
    c"",
    c"Word, all ASCII",
    c"Word, all letters",
    c"Word, letters and digits",
    c"Email address",
    c"URL",
    c"Host",
    c"Scientific notation",
    c"Version number",
    c"Hyphenated word part, letters and digits",
    c"Hyphenated word part, all letters",
    c"Hyphenated word part, all ASCII",
    c"Space symbols",
    c"XML tag",
    c"Protocol head",
    c"Hyphenated word, letters and digits",
    c"Hyphenated word, all ASCII",
    c"Hyphenated word, all letters",
    c"URL path",
    c"File or path name",
    c"Decimal notation",
    c"Signed integer",
    c"Unsigned integer",
    c"XML entity",
];

/* Parser states */

/*
 * typedef enum { ... } TParserState;  Every value is non-negative, so the
 * compiler gives the enum the type unsigned int.
 */
type TParserState = c_uint;
const TPS_Base: TParserState = 0;
const TPS_InNumWord: TParserState = 1;
const TPS_InAsciiWord: TParserState = 2;
const TPS_InWord: TParserState = 3;
const TPS_InUnsignedInt: TParserState = 4;
const TPS_InSignedIntFirst: TParserState = 5;
const TPS_InSignedInt: TParserState = 6;
const TPS_InSpace: TParserState = 7;
const TPS_InUDecimalFirst: TParserState = 8;
const TPS_InUDecimal: TParserState = 9;
const TPS_InDecimalFirst: TParserState = 10;
const TPS_InDecimal: TParserState = 11;
const TPS_InVerVersion: TParserState = 12;
const TPS_InSVerVersion: TParserState = 13;
const TPS_InVersionFirst: TParserState = 14;
const TPS_InVersion: TParserState = 15;
const TPS_InMantissaFirst: TParserState = 16;
const TPS_InMantissaSign: TParserState = 17;
const TPS_InMantissa: TParserState = 18;
const TPS_InXMLEntityFirst: TParserState = 19;
const TPS_InXMLEntity: TParserState = 20;
const TPS_InXMLEntityNumFirst: TParserState = 21;
const TPS_InXMLEntityNum: TParserState = 22;
const TPS_InXMLEntityHexNumFirst: TParserState = 23;
const TPS_InXMLEntityHexNum: TParserState = 24;
const TPS_InXMLEntityEnd: TParserState = 25;
const TPS_InTagFirst: TParserState = 26;
const TPS_InXMLBegin: TParserState = 27;
const TPS_InTagCloseFirst: TParserState = 28;
const TPS_InTagName: TParserState = 29;
const TPS_InTagBeginEnd: TParserState = 30;
const TPS_InTag: TParserState = 31;
const TPS_InTagEscapeK: TParserState = 32;
const TPS_InTagEscapeKK: TParserState = 33;
const TPS_InTagBackSleshed: TParserState = 34;
const TPS_InTagEnd: TParserState = 35;
const TPS_InCommentFirst: TParserState = 36;
const TPS_InCommentLast: TParserState = 37;
const TPS_InComment: TParserState = 38;
const TPS_InCloseCommentFirst: TParserState = 39;
const TPS_InCloseCommentLast: TParserState = 40;
const TPS_InCommentEnd: TParserState = 41;
const TPS_InHostFirstDomain: TParserState = 42;
const TPS_InHostDomainSecond: TParserState = 43;
const TPS_InHostDomain: TParserState = 44;
const TPS_InPortFirst: TParserState = 45;
const TPS_InPort: TParserState = 46;
const TPS_InHostFirstAN: TParserState = 47;
const TPS_InHost: TParserState = 48;
const TPS_InEmail: TParserState = 49;
const TPS_InFileFirst: TParserState = 50;
const TPS_InFileTwiddle: TParserState = 51;
const TPS_InPathFirst: TParserState = 52;
const TPS_InPathFirstFirst: TParserState = 53;
const TPS_InPathSecond: TParserState = 54;
const TPS_InFile: TParserState = 55;
const TPS_InFileNext: TParserState = 56;
const TPS_InURLPathFirst: TParserState = 57;
const TPS_InURLPathStart: TParserState = 58;
const TPS_InURLPath: TParserState = 59;
const TPS_InFURL: TParserState = 60;
const TPS_InProtocolFirst: TParserState = 61;
const TPS_InProtocolSecond: TParserState = 62;
const TPS_InProtocolEnd: TParserState = 63;
const TPS_InHyphenAsciiWordFirst: TParserState = 64;
const TPS_InHyphenAsciiWord: TParserState = 65;
const TPS_InHyphenWordFirst: TParserState = 66;
const TPS_InHyphenWord: TParserState = 67;
const TPS_InHyphenNumWordFirst: TParserState = 68;
const TPS_InHyphenNumWord: TParserState = 69;
const TPS_InHyphenDigitLookahead: TParserState = 70;
const TPS_InParseHyphen: TParserState = 71;
const TPS_InParseHyphenHyphen: TParserState = 72;
const TPS_InHyphenWordPart: TParserState = 73;
const TPS_InHyphenAsciiWordPart: TParserState = 74;
const TPS_InHyphenNumWordPart: TParserState = 75;
const TPS_InHyphenUnsignedInt: TParserState = 76;
const TPS_Null: TParserState = 77; /* last state (fake value) */

/* forward declaration */
/* struct TParser; (Rust needs no forward declarations) */

/*
 * The character tests and special handlers are static functions, called
 * only from this file through the tables, so they keep the Rust ABI.
 */
type TParserCharTest = unsafe fn(*mut TParser) -> c_int; /* any p_is* functions
 * except p_iseq */
type TParserSpecial = unsafe fn(*mut TParser); /* special handler for
 * special cases... */

/*
 * The C's function pointers may be NULL; here each is an Option of the
 * function pointer type, which has the same representation.
 */
#[repr(C)]
struct TParserStateActionItem {
    isclass: Option<TParserCharTest>,
    c: c_char,
    flags: uint16,
    tostate: TParserState,
    type_: c_int,
    special: Option<TParserSpecial>,
}

/*
 * One row of an action table, in the order of the C's initializer.  The
 * flag expression is an int (the A_* macros are int constants) that the
 * initializer converts to the uint16 field.
 */
const fn action_item(
    isclass: Option<TParserCharTest>,
    c: c_char,
    flags: c_int,
    tostate: TParserState,
    type_: c_int,
    special: Option<TParserSpecial>,
) -> TParserStateActionItem {
    TParserStateActionItem {
        isclass,
        c,
        flags: flags as uint16,
        tostate,
        type_,
        special,
    }
}

/* Flag bits in TParserStateActionItem.flags */
const A_NEXT: c_int = 0x0000;
const A_BINGO: c_int = 0x0001;
const A_POP: c_int = 0x0002;
const A_PUSH: c_int = 0x0004;
const A_RERUN: c_int = 0x0008;
const A_CLEAR: c_int = 0x0010;
const A_MERGE: c_int = 0x0020;
const A_CLRALL: c_int = 0x0040;

#[repr(C)]
struct TParserPosition {
    posbyte: c_int,      /* position of parser in bytes */
    poschar: c_int,      /* position of parser in characters */
    charlen: c_int,      /* length of current char */
    lenbytetoken: c_int, /* length of token-so-far in bytes */
    lenchartoken: c_int, /* and in chars */
    state: TParserState,
    prev: *mut TParserPosition,
    pushedAtAction: *const TParserStateActionItem,
}

#[repr(C)]
struct TParser {
    /* string and position information */
    str: *mut c_char,      /* multibyte string */
    lenstr: c_int,         /* length of mbstring */
    pgwstr: *mut pg_wchar, /* wide character string for C-locale */

    /* State of parse */
    charmaxlen: c_int,
    state: *mut TParserPosition,
    ignore: bool,
    wanthost: bool,

    /* silly char */
    c: c_char,

    /* out */
    token: *mut c_char,
    lenbytetoken: c_int,
    lenchartoken: c_int,
    type_: c_int,
}

/* forward decls here */
/* static bool TParserGet(TParser *prs); (Rust needs no forward declarations) */

unsafe fn newTParserPosition(prev: *mut TParserPosition) -> *mut TParserPosition {
    let res: *mut TParserPosition = palloc_object::<TParserPosition>();

    if !prev.is_null() {
        memcpy(
            res as *mut c_void,
            prev as *const c_void,
            size_of::<TParserPosition>(),
        );
    } else {
        memset(res as *mut c_void, 0, size_of::<TParserPosition>());
    }

    (*res).prev = prev;

    (*res).pushedAtAction = null();

    res
}

unsafe fn TParserInit(str: *mut c_char, len: c_int) -> *mut TParser {
    let prs: *mut TParser = palloc0_object::<TParser>();

    (*prs).charmaxlen = pg_database_encoding_max_length();
    (*prs).str = str;
    (*prs).lenstr = len;
    /* the int count is converted to Size */
    (*prs).pgwstr = palloc_array::<pg_wchar>((*prs).lenstr.wrapping_add(1) as Size);
    pg_mb2wchar_with_len((*prs).str, (*prs).pgwstr, (*prs).lenstr);

    (*prs).state = newTParserPosition(null_mut());
    (*(*prs).state).state = TPS_Base;

    #[cfg(WPARSER_TRACE)]
    fprintf!(stderr, "parsing \"%.*s\"\n", len, str);

    prs
}

/*
 * As an alternative to a full TParserInit one can create a
 * TParserCopy which basically is a regular TParser without a private
 * copy of the string - instead it uses the one from another TParser.
 * This is useful because at some places TParsers are created
 * recursively and the repeated copying around of the strings can
 * cause major inefficiency if the source string is long.
 * The new parser starts parsing at the original's current position.
 *
 * Obviously one must not close the original TParser before the copy.
 */
unsafe fn TParserCopyInit(orig: *const TParser) -> *mut TParser {
    let prs: *mut TParser = palloc0_object::<TParser>();

    (*prs).charmaxlen = (*orig).charmaxlen;
    (*prs).str = (*orig).str.offset((*(*orig).state).posbyte as isize);
    (*prs).lenstr = (*orig).lenstr.wrapping_sub((*(*orig).state).posbyte);

    if !(*orig).pgwstr.is_null() {
        (*prs).pgwstr = (*orig).pgwstr.offset((*(*orig).state).poschar as isize);
    }

    (*prs).state = newTParserPosition(null_mut());
    (*(*prs).state).state = TPS_Base;

    #[cfg(WPARSER_TRACE)]
    fprintf!(
        stderr,
        "parsing copy of \"%.*s\"\n",
        (*prs).lenstr,
        (*prs).str
    );

    prs
}

unsafe fn TParserClose(prs: *mut TParser) {
    while !(*prs).state.is_null() {
        let ptr: *mut TParserPosition = (*(*prs).state).prev;

        pfree((*prs).state as *mut c_void);
        (*prs).state = ptr;
    }

    if !(*prs).pgwstr.is_null() {
        pfree((*prs).pgwstr as *mut c_void);
    }

    #[cfg(WPARSER_TRACE)]
    fprintf!(stderr, "closing parser\n");
    pfree(prs as *mut c_void);
}

/*
 * Close a parser created with TParserCopyInit
 */
unsafe fn TParserCopyClose(prs: *mut TParser) {
    while !(*prs).state.is_null() {
        let ptr: *mut TParserPosition = (*(*prs).state).prev;

        pfree((*prs).state as *mut c_void);
        (*prs).state = ptr;
    }

    #[cfg(WPARSER_TRACE)]
    fprintf!(stderr, "closing parser copy\n");
    pfree(prs as *mut c_void);
}

/*
 * Character-type support functions using the database default locale. If the
 * locale is C, and the input character is non-ascii, the value to be returned
 * is determined by the 'nonascii' macro argument.
 */

/*
 * #define p_iswhat(type, nonascii) ...
 *
 * The C macro pastes p_is##type, p_isnot##type and pg_isw##type together;
 * the caller spells the three names out.  The pg_isw* functions return
 * bool, converted to the int the generated functions return.
 */
macro_rules! p_iswhat {
    ($p_istype:ident, $p_isnottype:ident, $pg_iswtype:ident, $nonascii:expr) => {
        unsafe fn $p_istype(prs: *mut TParser) -> c_int {
            let locale: pg_locale_t = pg_database_locale();
            let wc: pg_wchar;
            Assert!(!(*prs).state.is_null());
            wc = *(*prs).pgwstr.offset((*(*prs).state).poschar as isize);
            if (*prs).charmaxlen > 1 && (*locale).ctype_is_c && wc > 0x7f {
                return $nonascii;
            }
            $pg_iswtype(wc, pg_database_locale()) as c_int
        }

        unsafe fn $p_isnottype(prs: *mut TParser) -> c_int {
            ($p_istype(prs) == 0) as c_int
        }
    };
}

/*
 * In C locale with a multibyte encoding, any non-ASCII symbol is considered
 * an alpha character, but not a member of other char classes.
 */
p_iswhat!(p_isalnum, p_isnotalnum, pg_iswalnum, 1);
p_iswhat!(p_isalpha, p_isnotalpha, pg_iswalpha, 1);
p_iswhat!(p_isdigit, p_isnotdigit, pg_iswdigit, 0);
p_iswhat!(p_islower, p_isnotlower, pg_iswlower, 0);
p_iswhat!(p_isprint, p_isnotprint, pg_iswprint, 0);
p_iswhat!(p_ispunct, p_isnotpunct, pg_iswpunct, 0);
p_iswhat!(p_isspace, p_isnotspace, pg_iswspace, 0);
p_iswhat!(p_isupper, p_isnotupper, pg_iswupper, 0);
p_iswhat!(p_isxdigit, p_isnotxdigit, pg_iswxdigit, 0);

/* p_iseq should be used only for ascii symbols */

unsafe fn p_iseq(prs: *mut TParser, c: c_char) -> c_int {
    Assert!(!(*prs).state.is_null());
    if (*(*prs).state).charlen == 1 && *(*prs).str.offset((*(*prs).state).posbyte as isize) == c {
        1
    } else {
        0
    }
}

unsafe fn p_isEOF(prs: *mut TParser) -> c_int {
    Assert!(!(*prs).state.is_null());
    if (*(*prs).state).posbyte == (*prs).lenstr || (*(*prs).state).charlen == 0 {
        1
    } else {
        0
    }
}

unsafe fn p_iseqC(prs: *mut TParser) -> c_int {
    p_iseq(prs, (*prs).c)
}

unsafe fn p_isneC(prs: *mut TParser) -> c_int {
    (p_iseq(prs, (*prs).c) == 0) as c_int
}

unsafe fn p_isascii(prs: *mut TParser) -> c_int {
    if (*(*prs).state).charlen == 1
        && isascii(*(*prs).str.offset((*(*prs).state).posbyte as isize) as c_uchar as c_int) != 0
    {
        1
    } else {
        0
    }
}

unsafe fn p_isasclet(prs: *mut TParser) -> c_int {
    if p_isascii(prs) != 0 && p_isalpha(prs) != 0 {
        1
    } else {
        0
    }
}

unsafe fn p_isurlchar(prs: *mut TParser) -> c_int {
    let ch: c_char;

    /* no non-ASCII need apply */
    if (*(*prs).state).charlen != 1 {
        return 0;
    }
    ch = *(*prs).str.offset((*(*prs).state).posbyte as isize);
    /* no spaces or control characters */
    /* the char is promoted to int: negative where char is signed */
    if ch as c_int <= 0x20 || ch as c_int >= 0x7F {
        return 0;
    }
    /* reject characters disallowed by RFC 3986 */
    match ch as u8 {
        b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' => {
            return 0;
        }
        _ => {}
    }
    1
}

/* deliberately suppress unused-function complaints for the above */
/*
 * void _make_compiler_happy(void);  The C declares it in this file, not in
 * a header, and gives it external linkage, so it is exported under its name
 * here too; there is no header declaration for pg_check_decl! to check.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _make_compiler_happy() {
    p_isalnum(null_mut());
    p_isnotalnum(null_mut());
    p_isalpha(null_mut());
    p_isnotalpha(null_mut());
    p_isdigit(null_mut());
    p_isnotdigit(null_mut());
    p_islower(null_mut());
    p_isnotlower(null_mut());
    p_isprint(null_mut());
    p_isnotprint(null_mut());
    p_ispunct(null_mut());
    p_isnotpunct(null_mut());
    p_isspace(null_mut());
    p_isnotspace(null_mut());
    p_isupper(null_mut());
    p_isnotupper(null_mut());
    p_isxdigit(null_mut());
    p_isnotxdigit(null_mut());
    p_isEOF(null_mut());
    p_iseqC(null_mut());
    p_isneC(null_mut());
}

unsafe fn SpecialTags(prs: *mut TParser) {
    match (*(*prs).state).lenchartoken {
        8 => {
            /* </script */
            if pg_strncasecmp((*prs).token, c"</script".as_ptr(), 8) == 0 {
                (*prs).ignore = false;
            }
        }
        7 => {
            /* <script || </style */
            if pg_strncasecmp((*prs).token, c"</style".as_ptr(), 7) == 0 {
                (*prs).ignore = false;
            } else if pg_strncasecmp((*prs).token, c"<script".as_ptr(), 7) == 0 {
                (*prs).ignore = true;
            }
        }
        6 => {
            /* <style */
            if pg_strncasecmp((*prs).token, c"<style".as_ptr(), 6) == 0 {
                (*prs).ignore = true;
            }
        }
        _ => {}
    }
}

unsafe fn SpecialFURL(prs: *mut TParser) {
    (*prs).wanthost = true;
    (*(*prs).state).posbyte = (*(*prs).state)
        .posbyte
        .wrapping_sub((*(*prs).state).lenbytetoken);
    (*(*prs).state).poschar = (*(*prs).state)
        .poschar
        .wrapping_sub((*(*prs).state).lenchartoken);
}

unsafe fn SpecialHyphen(prs: *mut TParser) {
    (*(*prs).state).posbyte = (*(*prs).state)
        .posbyte
        .wrapping_sub((*(*prs).state).lenbytetoken);
    (*(*prs).state).poschar = (*(*prs).state)
        .poschar
        .wrapping_sub((*(*prs).state).lenchartoken);
}

unsafe fn SpecialVerVersion(prs: *mut TParser) {
    (*(*prs).state).posbyte = (*(*prs).state)
        .posbyte
        .wrapping_sub((*(*prs).state).lenbytetoken);
    (*(*prs).state).poschar = (*(*prs).state)
        .poschar
        .wrapping_sub((*(*prs).state).lenchartoken);
    (*(*prs).state).lenbytetoken = 0;
    (*(*prs).state).lenchartoken = 0;
}

unsafe fn p_isstophost(prs: *mut TParser) -> c_int {
    if (*prs).wanthost {
        (*prs).wanthost = false;
        return 1;
    }
    0
}

unsafe fn p_isignore(prs: *mut TParser) -> c_int {
    if (*prs).ignore { 1 } else { 0 }
}

unsafe fn p_ishost(prs: *mut TParser) -> c_int {
    let tmpprs: *mut TParser = TParserCopyInit(prs);
    let mut res: c_int = 0;

    (*tmpprs).wanthost = true;

    /*
     * Check stack depth before recursing.  (Since TParserGet() doesn't
     * normally recurse, we put the cost of checking here not there.)
     */
    check_stack_depth();

    if TParserGet(tmpprs) && (*tmpprs).type_ == HOST {
        (*(*prs).state).posbyte = (*(*prs).state).posbyte.wrapping_add((*tmpprs).lenbytetoken);
        (*(*prs).state).poschar = (*(*prs).state).poschar.wrapping_add((*tmpprs).lenchartoken);
        (*(*prs).state).lenbytetoken = (*(*prs).state)
            .lenbytetoken
            .wrapping_add((*tmpprs).lenbytetoken);
        (*(*prs).state).lenchartoken = (*(*prs).state)
            .lenchartoken
            .wrapping_add((*tmpprs).lenchartoken);
        (*(*prs).state).charlen = (*(*tmpprs).state).charlen;
        res = 1;
    }
    TParserCopyClose(tmpprs);

    res
}

unsafe fn p_isURLPath(prs: *mut TParser) -> c_int {
    let tmpprs: *mut TParser = TParserCopyInit(prs);
    let mut res: c_int = 0;

    (*tmpprs).state = newTParserPosition((*tmpprs).state);
    (*(*tmpprs).state).state = TPS_InURLPathFirst;

    /*
     * Check stack depth before recursing.  (Since TParserGet() doesn't
     * normally recurse, we put the cost of checking here not there.)
     */
    check_stack_depth();

    if TParserGet(tmpprs) && (*tmpprs).type_ == URLPATH {
        (*(*prs).state).posbyte = (*(*prs).state).posbyte.wrapping_add((*tmpprs).lenbytetoken);
        (*(*prs).state).poschar = (*(*prs).state).poschar.wrapping_add((*tmpprs).lenchartoken);
        (*(*prs).state).lenbytetoken = (*(*prs).state)
            .lenbytetoken
            .wrapping_add((*tmpprs).lenbytetoken);
        (*(*prs).state).lenchartoken = (*(*prs).state)
            .lenchartoken
            .wrapping_add((*tmpprs).lenchartoken);
        (*(*prs).state).charlen = (*(*tmpprs).state).charlen;
        res = 1;
    }
    TParserCopyClose(tmpprs);

    res
}

/*
 * returns true if current character has zero display length or
 * it's a special sign in several languages. Such characters
 * aren't a word-breaker although they aren't an isalpha.
 * In beginning of word they aren't a part of it.
 */
unsafe fn p_isspecial(prs: *mut TParser) -> c_int {
    /*
     * pg_dsplen could return -1 which means error or control character
     */
    if pg_dsplen((*prs).str.offset((*(*prs).state).posbyte as isize)) == 0 {
        return 1;
    }

    /*
     * Unicode Characters in the 'Mark, Spacing Combining' Category That
     * characters are not alpha although they are not breakers of word too.
     * Check that only in utf encoding, because other encodings aren't
     * supported by postgres or even exists.
     */
    /* PG_UTF8 is an enum constant; GetDatabaseEncoding() returns an int */
    if GetDatabaseEncoding() == PG_UTF8 as c_int {
        static strange_letter: [pg_wchar; 228] = [
            /*
             * use binary search, so elements should be ordered
             */
            0x0903, /* DEVANAGARI SIGN VISARGA */
            0x093E, /* DEVANAGARI VOWEL SIGN AA */
            0x093F, /* DEVANAGARI VOWEL SIGN I */
            0x0940, /* DEVANAGARI VOWEL SIGN II */
            0x0949, /* DEVANAGARI VOWEL SIGN CANDRA O */
            0x094A, /* DEVANAGARI VOWEL SIGN SHORT O */
            0x094B, /* DEVANAGARI VOWEL SIGN O */
            0x094C, /* DEVANAGARI VOWEL SIGN AU */
            0x0982, /* BENGALI SIGN ANUSVARA */
            0x0983, /* BENGALI SIGN VISARGA */
            0x09BE, /* BENGALI VOWEL SIGN AA */
            0x09BF, /* BENGALI VOWEL SIGN I */
            0x09C0, /* BENGALI VOWEL SIGN II */
            0x09C7, /* BENGALI VOWEL SIGN E */
            0x09C8, /* BENGALI VOWEL SIGN AI */
            0x09CB, /* BENGALI VOWEL SIGN O */
            0x09CC, /* BENGALI VOWEL SIGN AU */
            0x09D7, /* BENGALI AU LENGTH MARK */
            0x0A03, /* GURMUKHI SIGN VISARGA */
            0x0A3E, /* GURMUKHI VOWEL SIGN AA */
            0x0A3F, /* GURMUKHI VOWEL SIGN I */
            0x0A40, /* GURMUKHI VOWEL SIGN II */
            0x0A83, /* GUJARATI SIGN VISARGA */
            0x0ABE, /* GUJARATI VOWEL SIGN AA */
            0x0ABF, /* GUJARATI VOWEL SIGN I */
            0x0AC0, /* GUJARATI VOWEL SIGN II */
            0x0AC9, /* GUJARATI VOWEL SIGN CANDRA O */
            0x0ACB, /* GUJARATI VOWEL SIGN O */
            0x0ACC, /* GUJARATI VOWEL SIGN AU */
            0x0B02, /* ORIYA SIGN ANUSVARA */
            0x0B03, /* ORIYA SIGN VISARGA */
            0x0B3E, /* ORIYA VOWEL SIGN AA */
            0x0B40, /* ORIYA VOWEL SIGN II */
            0x0B47, /* ORIYA VOWEL SIGN E */
            0x0B48, /* ORIYA VOWEL SIGN AI */
            0x0B4B, /* ORIYA VOWEL SIGN O */
            0x0B4C, /* ORIYA VOWEL SIGN AU */
            0x0B57, /* ORIYA AU LENGTH MARK */
            0x0BBE, /* TAMIL VOWEL SIGN AA */
            0x0BBF, /* TAMIL VOWEL SIGN I */
            0x0BC1, /* TAMIL VOWEL SIGN U */
            0x0BC2, /* TAMIL VOWEL SIGN UU */
            0x0BC6, /* TAMIL VOWEL SIGN E */
            0x0BC7, /* TAMIL VOWEL SIGN EE */
            0x0BC8, /* TAMIL VOWEL SIGN AI */
            0x0BCA, /* TAMIL VOWEL SIGN O */
            0x0BCB, /* TAMIL VOWEL SIGN OO */
            0x0BCC, /* TAMIL VOWEL SIGN AU */
            0x0BD7, /* TAMIL AU LENGTH MARK */
            0x0C01, /* TELUGU SIGN CANDRABINDU */
            0x0C02, /* TELUGU SIGN ANUSVARA */
            0x0C03, /* TELUGU SIGN VISARGA */
            0x0C41, /* TELUGU VOWEL SIGN U */
            0x0C42, /* TELUGU VOWEL SIGN UU */
            0x0C43, /* TELUGU VOWEL SIGN VOCALIC R */
            0x0C44, /* TELUGU VOWEL SIGN VOCALIC RR */
            0x0C82, /* KANNADA SIGN ANUSVARA */
            0x0C83, /* KANNADA SIGN VISARGA */
            0x0CBE, /* KANNADA VOWEL SIGN AA */
            0x0CC0, /* KANNADA VOWEL SIGN II */
            0x0CC1, /* KANNADA VOWEL SIGN U */
            0x0CC2, /* KANNADA VOWEL SIGN UU */
            0x0CC3, /* KANNADA VOWEL SIGN VOCALIC R */
            0x0CC4, /* KANNADA VOWEL SIGN VOCALIC RR */
            0x0CC7, /* KANNADA VOWEL SIGN EE */
            0x0CC8, /* KANNADA VOWEL SIGN AI */
            0x0CCA, /* KANNADA VOWEL SIGN O */
            0x0CCB, /* KANNADA VOWEL SIGN OO */
            0x0CD5, /* KANNADA LENGTH MARK */
            0x0CD6, /* KANNADA AI LENGTH MARK */
            0x0D02, /* MALAYALAM SIGN ANUSVARA */
            0x0D03, /* MALAYALAM SIGN VISARGA */
            0x0D3E, /* MALAYALAM VOWEL SIGN AA */
            0x0D3F, /* MALAYALAM VOWEL SIGN I */
            0x0D40, /* MALAYALAM VOWEL SIGN II */
            0x0D46, /* MALAYALAM VOWEL SIGN E */
            0x0D47, /* MALAYALAM VOWEL SIGN EE */
            0x0D48, /* MALAYALAM VOWEL SIGN AI */
            0x0D4A, /* MALAYALAM VOWEL SIGN O */
            0x0D4B, /* MALAYALAM VOWEL SIGN OO */
            0x0D4C, /* MALAYALAM VOWEL SIGN AU */
            0x0D57, /* MALAYALAM AU LENGTH MARK */
            0x0D82, /* SINHALA SIGN ANUSVARAYA */
            0x0D83, /* SINHALA SIGN VISARGAYA */
            0x0DCF, /* SINHALA VOWEL SIGN AELA-PILLA */
            0x0DD0, /* SINHALA VOWEL SIGN KETTI AEDA-PILLA */
            0x0DD1, /* SINHALA VOWEL SIGN DIGA AEDA-PILLA */
            0x0DD8, /* SINHALA VOWEL SIGN GAETTA-PILLA */
            0x0DD9, /* SINHALA VOWEL SIGN KOMBUVA */
            0x0DDA, /* SINHALA VOWEL SIGN DIGA KOMBUVA */
            0x0DDB, /* SINHALA VOWEL SIGN KOMBU DEKA */
            0x0DDC, /* SINHALA VOWEL SIGN KOMBUVA HAA AELA-PILLA */
            0x0DDD, /* SINHALA VOWEL SIGN KOMBUVA HAA DIGA
                     * AELA-PILLA */
            0x0DDE, /* SINHALA VOWEL SIGN KOMBUVA HAA GAYANUKITTA */
            0x0DDF, /* SINHALA VOWEL SIGN GAYANUKITTA */
            0x0DF2, /* SINHALA VOWEL SIGN DIGA GAETTA-PILLA */
            0x0DF3, /* SINHALA VOWEL SIGN DIGA GAYANUKITTA */
            0x0F3E, /* TIBETAN SIGN YAR TSHES */
            0x0F3F, /* TIBETAN SIGN MAR TSHES */
            0x0F7F, /* TIBETAN SIGN RNAM BCAD */
            0x102B, /* MYANMAR VOWEL SIGN TALL AA */
            0x102C, /* MYANMAR VOWEL SIGN AA */
            0x1031, /* MYANMAR VOWEL SIGN E */
            0x1038, /* MYANMAR SIGN VISARGA */
            0x103B, /* MYANMAR CONSONANT SIGN MEDIAL YA */
            0x103C, /* MYANMAR CONSONANT SIGN MEDIAL RA */
            0x1056, /* MYANMAR VOWEL SIGN VOCALIC R */
            0x1057, /* MYANMAR VOWEL SIGN VOCALIC RR */
            0x1062, /* MYANMAR VOWEL SIGN SGAW KAREN EU */
            0x1063, /* MYANMAR TONE MARK SGAW KAREN HATHI */
            0x1064, /* MYANMAR TONE MARK SGAW KAREN KE PHO */
            0x1067, /* MYANMAR VOWEL SIGN WESTERN PWO KAREN EU */
            0x1068, /* MYANMAR VOWEL SIGN WESTERN PWO KAREN UE */
            0x1069, /* MYANMAR SIGN WESTERN PWO KAREN TONE-1 */
            0x106A, /* MYANMAR SIGN WESTERN PWO KAREN TONE-2 */
            0x106B, /* MYANMAR SIGN WESTERN PWO KAREN TONE-3 */
            0x106C, /* MYANMAR SIGN WESTERN PWO KAREN TONE-4 */
            0x106D, /* MYANMAR SIGN WESTERN PWO KAREN TONE-5 */
            0x1083, /* MYANMAR VOWEL SIGN SHAN AA */
            0x1084, /* MYANMAR VOWEL SIGN SHAN E */
            0x1087, /* MYANMAR SIGN SHAN TONE-2 */
            0x1088, /* MYANMAR SIGN SHAN TONE-3 */
            0x1089, /* MYANMAR SIGN SHAN TONE-5 */
            0x108A, /* MYANMAR SIGN SHAN TONE-6 */
            0x108B, /* MYANMAR SIGN SHAN COUNCIL TONE-2 */
            0x108C, /* MYANMAR SIGN SHAN COUNCIL TONE-3 */
            0x108F, /* MYANMAR SIGN RUMAI PALAUNG TONE-5 */
            0x17B6, /* KHMER VOWEL SIGN AA */
            0x17BE, /* KHMER VOWEL SIGN OE */
            0x17BF, /* KHMER VOWEL SIGN YA */
            0x17C0, /* KHMER VOWEL SIGN IE */
            0x17C1, /* KHMER VOWEL SIGN E */
            0x17C2, /* KHMER VOWEL SIGN AE */
            0x17C3, /* KHMER VOWEL SIGN AI */
            0x17C4, /* KHMER VOWEL SIGN OO */
            0x17C5, /* KHMER VOWEL SIGN AU */
            0x17C7, /* KHMER SIGN REAHMUK */
            0x17C8, /* KHMER SIGN YUUKALEAPINTU */
            0x1923, /* LIMBU VOWEL SIGN EE */
            0x1924, /* LIMBU VOWEL SIGN AI */
            0x1925, /* LIMBU VOWEL SIGN OO */
            0x1926, /* LIMBU VOWEL SIGN AU */
            0x1929, /* LIMBU SUBJOINED LETTER YA */
            0x192A, /* LIMBU SUBJOINED LETTER RA */
            0x192B, /* LIMBU SUBJOINED LETTER WA */
            0x1930, /* LIMBU SMALL LETTER KA */
            0x1931, /* LIMBU SMALL LETTER NGA */
            0x1933, /* LIMBU SMALL LETTER TA */
            0x1934, /* LIMBU SMALL LETTER NA */
            0x1935, /* LIMBU SMALL LETTER PA */
            0x1936, /* LIMBU SMALL LETTER MA */
            0x1937, /* LIMBU SMALL LETTER RA */
            0x1938, /* LIMBU SMALL LETTER LA */
            0x19B0, /* NEW TAI LUE VOWEL SIGN VOWEL SHORTENER */
            0x19B1, /* NEW TAI LUE VOWEL SIGN AA */
            0x19B2, /* NEW TAI LUE VOWEL SIGN II */
            0x19B3, /* NEW TAI LUE VOWEL SIGN U */
            0x19B4, /* NEW TAI LUE VOWEL SIGN UU */
            0x19B5, /* NEW TAI LUE VOWEL SIGN E */
            0x19B6, /* NEW TAI LUE VOWEL SIGN AE */
            0x19B7, /* NEW TAI LUE VOWEL SIGN O */
            0x19B8, /* NEW TAI LUE VOWEL SIGN OA */
            0x19B9, /* NEW TAI LUE VOWEL SIGN UE */
            0x19BA, /* NEW TAI LUE VOWEL SIGN AY */
            0x19BB, /* NEW TAI LUE VOWEL SIGN AAY */
            0x19BC, /* NEW TAI LUE VOWEL SIGN UY */
            0x19BD, /* NEW TAI LUE VOWEL SIGN OY */
            0x19BE, /* NEW TAI LUE VOWEL SIGN OAY */
            0x19BF, /* NEW TAI LUE VOWEL SIGN UEY */
            0x19C0, /* NEW TAI LUE VOWEL SIGN IY */
            0x19C8, /* NEW TAI LUE TONE MARK-1 */
            0x19C9, /* NEW TAI LUE TONE MARK-2 */
            0x1A19, /* BUGINESE VOWEL SIGN E */
            0x1A1A, /* BUGINESE VOWEL SIGN O */
            0x1A1B, /* BUGINESE VOWEL SIGN AE */
            0x1B04, /* BALINESE SIGN BISAH */
            0x1B35, /* BALINESE VOWEL SIGN TEDUNG */
            0x1B3B, /* BALINESE VOWEL SIGN RA REPA TEDUNG */
            0x1B3D, /* BALINESE VOWEL SIGN LA LENGA TEDUNG */
            0x1B3E, /* BALINESE VOWEL SIGN TALING */
            0x1B3F, /* BALINESE VOWEL SIGN TALING REPA */
            0x1B40, /* BALINESE VOWEL SIGN TALING TEDUNG */
            0x1B41, /* BALINESE VOWEL SIGN TALING REPA TEDUNG */
            0x1B43, /* BALINESE VOWEL SIGN PEPET TEDUNG */
            0x1B44, /* BALINESE ADEG ADEG */
            0x1B82, /* SUNDANESE SIGN PANGWISAD */
            0x1BA1, /* SUNDANESE CONSONANT SIGN PAMINGKAL */
            0x1BA6, /* SUNDANESE VOWEL SIGN PANAELAENG */
            0x1BA7, /* SUNDANESE VOWEL SIGN PANOLONG */
            0x1BAA, /* SUNDANESE SIGN PAMAAEH */
            0x1C24, /* LEPCHA SUBJOINED LETTER YA */
            0x1C25, /* LEPCHA SUBJOINED LETTER RA */
            0x1C26, /* LEPCHA VOWEL SIGN AA */
            0x1C27, /* LEPCHA VOWEL SIGN I */
            0x1C28, /* LEPCHA VOWEL SIGN O */
            0x1C29, /* LEPCHA VOWEL SIGN OO */
            0x1C2A, /* LEPCHA VOWEL SIGN U */
            0x1C2B, /* LEPCHA VOWEL SIGN UU */
            0x1C34, /* LEPCHA CONSONANT SIGN NYIN-DO */
            0x1C35, /* LEPCHA CONSONANT SIGN KANG */
            0xA823, /* SYLOTI NAGRI VOWEL SIGN A */
            0xA824, /* SYLOTI NAGRI VOWEL SIGN I */
            0xA827, /* SYLOTI NAGRI VOWEL SIGN OO */
            0xA880, /* SAURASHTRA SIGN ANUSVARA */
            0xA881, /* SAURASHTRA SIGN VISARGA */
            0xA8B4, /* SAURASHTRA CONSONANT SIGN HAARU */
            0xA8B5, /* SAURASHTRA VOWEL SIGN AA */
            0xA8B6, /* SAURASHTRA VOWEL SIGN I */
            0xA8B7, /* SAURASHTRA VOWEL SIGN II */
            0xA8B8, /* SAURASHTRA VOWEL SIGN U */
            0xA8B9, /* SAURASHTRA VOWEL SIGN UU */
            0xA8BA, /* SAURASHTRA VOWEL SIGN VOCALIC R */
            0xA8BB, /* SAURASHTRA VOWEL SIGN VOCALIC RR */
            0xA8BC, /* SAURASHTRA VOWEL SIGN VOCALIC L */
            0xA8BD, /* SAURASHTRA VOWEL SIGN VOCALIC LL */
            0xA8BE, /* SAURASHTRA VOWEL SIGN E */
            0xA8BF, /* SAURASHTRA VOWEL SIGN EE */
            0xA8C0, /* SAURASHTRA VOWEL SIGN AI */
            0xA8C1, /* SAURASHTRA VOWEL SIGN O */
            0xA8C2, /* SAURASHTRA VOWEL SIGN OO */
            0xA8C3, /* SAURASHTRA VOWEL SIGN AU */
            0xA952, /* REJANG CONSONANT SIGN H */
            0xA953, /* REJANG VIRAMA */
            0xAA2F, /* CHAM VOWEL SIGN O */
            0xAA30, /* CHAM VOWEL SIGN AI */
            0xAA33, /* CHAM CONSONANT SIGN YA */
            0xAA34, /* CHAM CONSONANT SIGN RA */
            0xAA4D, /* CHAM CONSONANT SIGN FINAL H */
        ];
        let mut StopLow: *const pg_wchar = strange_letter.as_ptr();
        let mut StopHigh: *const pg_wchar = strange_letter.as_ptr().add(strange_letter.len());
        let mut StopMiddle: *const pg_wchar;
        let c: pg_wchar;

        c = *(*prs).pgwstr.offset((*(*prs).state).poschar as isize);

        while StopLow < StopHigh {
            StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) >> 1);
            if *StopMiddle == c {
                return 1;
            } else if *StopMiddle < c {
                StopLow = StopMiddle.add(1);
            } else {
                StopHigh = StopMiddle;
            }
        }
    }

    0
}

/*
 * Table of state/action of parser
 */

#[rustfmt::skip]
static actionTPS_Base: [TParserStateActionItem; 13] = [
    action_item(Some(p_isEOF), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'<' as c_char, A_PUSH, TPS_InTagFirst, 0, None),
    action_item(Some(p_isignore), 0, A_NEXT, TPS_InSpace, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InAsciiWord, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InWord, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InUnsignedInt, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InSignedIntFirst, 0, None),
    action_item(Some(p_iseqC), b'+' as c_char, A_PUSH, TPS_InSignedIntFirst, 0, None),
    action_item(Some(p_iseqC), b'&' as c_char, A_PUSH, TPS_InXMLEntityFirst, 0, None),
    action_item(Some(p_iseqC), b'~' as c_char, A_PUSH, TPS_InFileTwiddle, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFileFirst, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InPathFirstFirst, 0, None),
    action_item(None, 0, A_NEXT, TPS_InSpace, 0, None),
];

#[rustfmt::skip]
static actionTPS_InNumWord: [TParserStateActionItem; 8] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, NUMWORD, None),
    action_item(Some(p_isalnum), 0, A_NEXT, TPS_InNumWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InNumWord, 0, None),
    action_item(Some(p_iseqC), b'@' as c_char, A_PUSH, TPS_InEmail, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFileFirst, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InFileNext, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHyphenNumWordFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, NUMWORD, None),
];

#[rustfmt::skip]
static actionTPS_InAsciiWord: [TParserStateActionItem; 15] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, ASCIIWORD, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InHostFirstDomain, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InFileNext, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHyphenAsciiWordFirst, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'@' as c_char, A_PUSH, TPS_InEmail, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_PUSH, TPS_InProtocolFirst, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFileFirst, 0, None),
    action_item(Some(p_isdigit), 0, A_PUSH, TPS_InHost, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InNumWord, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InWord, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, ASCIIWORD, None),
];

#[rustfmt::skip]
static actionTPS_InWord: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, WORD_T, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InNumWord, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHyphenWordFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, WORD_T, None),
];

#[rustfmt::skip]
static actionTPS_InUnsignedInt: [TParserStateActionItem; 14] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, UNSIGNEDINT, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InHostFirstDomain, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InUDecimalFirst, 0, None),
    action_item(Some(p_iseqC), b'e' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(Some(p_iseqC), b'E' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'@' as c_char, A_PUSH, TPS_InEmail, 0, None),
    action_item(Some(p_isasclet), 0, A_PUSH, TPS_InHost, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InNumWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InNumWord, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFileFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, UNSIGNEDINT, None),
];

#[rustfmt::skip]
static actionTPS_InSignedIntFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT | A_CLEAR, TPS_InSignedInt, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InSignedInt: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, SIGNEDINT, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InDecimalFirst, 0, None),
    action_item(Some(p_iseqC), b'e' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(Some(p_iseqC), b'E' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, SIGNEDINT, None),
];

#[rustfmt::skip]
static actionTPS_InSpace: [TParserStateActionItem; 9] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, SPACE, None),
    action_item(Some(p_iseqC), b'<' as c_char, A_BINGO, TPS_Base, SPACE, None),
    action_item(Some(p_isignore), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_BINGO, TPS_Base, SPACE, None),
    action_item(Some(p_iseqC), b'+' as c_char, A_BINGO, TPS_Base, SPACE, None),
    action_item(Some(p_iseqC), b'&' as c_char, A_BINGO, TPS_Base, SPACE, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_BINGO, TPS_Base, SPACE, None),
    action_item(Some(p_isnotalnum), 0, A_NEXT, TPS_InSpace, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, SPACE, None),
];

#[rustfmt::skip]
static actionTPS_InUDecimalFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_CLEAR, TPS_InUDecimal, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InUDecimal: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, DECIMAL_T, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InUDecimal, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InVersionFirst, 0, None),
    action_item(Some(p_iseqC), b'e' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(Some(p_iseqC), b'E' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, DECIMAL_T, None),
];

#[rustfmt::skip]
static actionTPS_InDecimalFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_CLEAR, TPS_InDecimal, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InDecimal: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, DECIMAL_T, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InDecimal, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InVerVersion, 0, None),
    action_item(Some(p_iseqC), b'e' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(Some(p_iseqC), b'E' as c_char, A_PUSH, TPS_InMantissaFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, DECIMAL_T, None),
];

#[rustfmt::skip]
static actionTPS_InVerVersion: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_RERUN, TPS_InSVerVersion, 0, Some(SpecialVerVersion)),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InSVerVersion: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_BINGO | A_CLRALL, TPS_InUnsignedInt, SPACE, None),
    action_item(None, 0, A_NEXT, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InVersionFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_CLEAR, TPS_InVersion, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InVersion: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, VERSIONNUMBER, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InVersion, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InVersionFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, VERSIONNUMBER, None),
];

#[rustfmt::skip]
static actionTPS_InMantissaFirst: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_CLEAR, TPS_InMantissa, 0, None),
    action_item(Some(p_iseqC), b'+' as c_char, A_NEXT, TPS_InMantissaSign, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InMantissaSign, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InMantissaSign: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_CLEAR, TPS_InMantissa, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InMantissa: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, SCIENTIFIC, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InMantissa, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, SCIENTIFIC, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntityFirst: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'#' as c_char, A_NEXT, TPS_InXMLEntityNumFirst, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntity: [TParserStateActionItem; 8] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isalnum), 0, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InXMLEntity, 0, None),
    action_item(Some(p_iseqC), b';' as c_char, A_NEXT, TPS_InXMLEntityEnd, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntityNumFirst: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'x' as c_char, A_NEXT, TPS_InXMLEntityHexNumFirst, 0, None),
    action_item(Some(p_iseqC), b'X' as c_char, A_NEXT, TPS_InXMLEntityHexNumFirst, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InXMLEntityNum, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntityHexNumFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isxdigit), 0, A_NEXT, TPS_InXMLEntityHexNum, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntityNum: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InXMLEntityNum, 0, None),
    action_item(Some(p_iseqC), b';' as c_char, A_NEXT, TPS_InXMLEntityEnd, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntityHexNum: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isxdigit), 0, A_NEXT, TPS_InXMLEntityHexNum, 0, None),
    action_item(Some(p_iseqC), b';' as c_char, A_NEXT, TPS_InXMLEntityEnd, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLEntityEnd: [TParserStateActionItem; 1] = [
    action_item(None, 0, A_BINGO | A_CLEAR, TPS_Base, XMLENTITY, None),
];

#[rustfmt::skip]
static actionTPS_InTagFirst: [TParserStateActionItem; 8] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InTagCloseFirst, 0, None),
    action_item(Some(p_iseqC), b'!' as c_char, A_PUSH, TPS_InCommentFirst, 0, None),
    action_item(Some(p_iseqC), b'?' as c_char, A_PUSH, TPS_InXMLBegin, 0, None),
    action_item(Some(p_isasclet), 0, A_PUSH, TPS_InTagName, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_PUSH, TPS_InTagName, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_PUSH, TPS_InTagName, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InXMLBegin: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    /* <?xml ... */
    /* XXX do we wants states for the m and l ?  Right now this accepts <?xZ */
    action_item(Some(p_iseqC), b'x' as c_char, A_NEXT, TPS_InTag, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagCloseFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InTagName, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagName: [TParserStateActionItem; 10] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    /* <br/> case */
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_InTagBeginEnd, 0, None),
    action_item(Some(p_iseqC), b'>' as c_char, A_NEXT, TPS_InTagEnd, 0, Some(SpecialTags)),
    action_item(Some(p_isspace), 0, A_NEXT, TPS_InTag, 0, Some(SpecialTags)),
    action_item(Some(p_isalnum), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagBeginEnd: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'>' as c_char, A_NEXT, TPS_InTagEnd, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTag: [TParserStateActionItem; 19] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'>' as c_char, A_NEXT, TPS_InTagEnd, 0, Some(SpecialTags)),
    action_item(Some(p_iseqC), b'\'' as c_char, A_NEXT, TPS_InTagEscapeK, 0, None),
    action_item(Some(p_iseqC), b'"' as c_char, A_NEXT, TPS_InTagEscapeKK, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'=' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'#' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'&' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'?' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'%' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'~' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_isspace), 0, A_NEXT, TPS_Null, 0, Some(SpecialTags)),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagEscapeK: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'\\' as c_char, A_PUSH, TPS_InTagBackSleshed, 0, None),
    action_item(Some(p_iseqC), b'\'' as c_char, A_NEXT, TPS_InTag, 0, None),
    action_item(None, 0, A_NEXT, TPS_InTagEscapeK, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagEscapeKK: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'\\' as c_char, A_PUSH, TPS_InTagBackSleshed, 0, None),
    action_item(Some(p_iseqC), b'"' as c_char, A_NEXT, TPS_InTag, 0, None),
    action_item(None, 0, A_NEXT, TPS_InTagEscapeKK, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagBackSleshed: [TParserStateActionItem; 2] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(None, 0, A_MERGE, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InTagEnd: [TParserStateActionItem; 1] = [
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_Base, TAG_T, None),
];

#[rustfmt::skip]
static actionTPS_InCommentFirst: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InCommentLast, 0, None),
    /* <!DOCTYPE ...> */
    action_item(Some(p_iseqC), b'D' as c_char, A_NEXT, TPS_InTag, 0, None),
    action_item(Some(p_iseqC), b'd' as c_char, A_NEXT, TPS_InTag, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InCommentLast: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InComment, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InComment: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InCloseCommentFirst, 0, None),
    action_item(None, 0, A_NEXT, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InCloseCommentFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InCloseCommentLast, 0, None),
    action_item(None, 0, A_NEXT, TPS_InComment, 0, None),
];

#[rustfmt::skip]
static actionTPS_InCloseCommentLast: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'>' as c_char, A_NEXT, TPS_InCommentEnd, 0, None),
    action_item(None, 0, A_NEXT, TPS_InComment, 0, None),
];

#[rustfmt::skip]
static actionTPS_InCommentEnd: [TParserStateActionItem; 1] = [
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_Base, TAG_T, None),
];

#[rustfmt::skip]
static actionTPS_InHostFirstDomain: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHostDomainSecond, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHost, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHostDomainSecond: [TParserStateActionItem; 8] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHostDomain, 0, None),
    action_item(Some(p_isdigit), 0, A_PUSH, TPS_InHost, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InHostFirstDomain, 0, None),
    action_item(Some(p_iseqC), b'@' as c_char, A_PUSH, TPS_InEmail, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHostDomain: [TParserStateActionItem; 12] = [
    action_item(Some(p_isEOF), 0, A_BINGO | A_CLRALL, TPS_Base, HOST, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHostDomain, 0, None),
    action_item(Some(p_isdigit), 0, A_PUSH, TPS_InHost, 0, None),
    action_item(Some(p_iseqC), b':' as c_char, A_PUSH, TPS_InPortFirst, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InHostFirstDomain, 0, None),
    action_item(Some(p_iseqC), b'@' as c_char, A_PUSH, TPS_InEmail, 0, None),
    action_item(Some(p_isdigit), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isstophost), 0, A_BINGO | A_CLRALL, TPS_InURLPathStart, HOST, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFURL, 0, None),
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_Base, HOST, None),
];

#[rustfmt::skip]
static actionTPS_InPortFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InPort, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InPort: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_BINGO | A_CLRALL, TPS_Base, HOST, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InPort, 0, None),
    action_item(Some(p_isstophost), 0, A_BINGO | A_CLRALL, TPS_InURLPathStart, HOST, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFURL, 0, None),
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_Base, HOST, None),
];

#[rustfmt::skip]
static actionTPS_InHostFirstAN: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHost, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHost, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHost: [TParserStateActionItem; 8] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHost, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHost, 0, None),
    action_item(Some(p_iseqC), b'@' as c_char, A_PUSH, TPS_InEmail, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InHostFirstDomain, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_PUSH, TPS_InHostFirstAN, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InEmail: [TParserStateActionItem; 3] = [
    action_item(Some(p_isstophost), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_ishost), 0, A_BINGO | A_CLRALL, TPS_Base, EMAIL, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InFileFirst: [TParserStateActionItem; 7] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_NEXT, TPS_InPathFirst, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'~' as c_char, A_PUSH, TPS_InFileTwiddle, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InFileTwiddle: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_InFileFirst, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InPathFirst: [TParserStateActionItem; 7] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_NEXT, TPS_InPathSecond, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_InFileFirst, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InPathFirstFirst: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_NEXT, TPS_InPathSecond, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_InFileFirst, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InPathSecond: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_BINGO | A_CLEAR, TPS_Base, FILEPATH, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT | A_PUSH, TPS_InFileFirst, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_BINGO | A_CLEAR, TPS_Base, FILEPATH, None),
    action_item(Some(p_isspace), 0, A_BINGO | A_CLEAR, TPS_Base, FILEPATH, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InFile: [TParserStateActionItem; 8] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, FILEPATH, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'.' as c_char, A_PUSH, TPS_InFileNext, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_NEXT, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_PUSH, TPS_InFileFirst, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, FILEPATH, None),
];

#[rustfmt::skip]
static actionTPS_InFileNext: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_CLEAR, TPS_InFile, 0, None),
    action_item(Some(p_isdigit), 0, A_CLEAR, TPS_InFile, 0, None),
    action_item(Some(p_iseqC), b'_' as c_char, A_CLEAR, TPS_InFile, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InURLPathFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isurlchar), 0, A_NEXT, TPS_InURLPath, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InURLPathStart: [TParserStateActionItem; 1] = [
    action_item(None, 0, A_NEXT, TPS_InURLPath, 0, None),
];

#[rustfmt::skip]
static actionTPS_InURLPath: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, URLPATH, None),
    action_item(Some(p_isurlchar), 0, A_NEXT, TPS_InURLPath, 0, None),
    action_item(None, 0, A_BINGO, TPS_Base, URLPATH, None),
];

#[rustfmt::skip]
static actionTPS_InFURL: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isURLPath), 0, A_BINGO | A_CLRALL, TPS_Base, URL_T, Some(SpecialFURL)),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InProtocolFirst: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_InProtocolSecond, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InProtocolSecond: [TParserStateActionItem; 3] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_iseqC), b'/' as c_char, A_NEXT, TPS_InProtocolEnd, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InProtocolEnd: [TParserStateActionItem; 1] = [
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_Base, PROTOCOL, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenAsciiWordFirst: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHyphenAsciiWord, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWord, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenDigitLookahead, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenAsciiWord: [TParserStateActionItem; 7] = [
    action_item(Some(p_isEOF), 0, A_BINGO | A_CLRALL, TPS_InParseHyphen, ASCIIHWORD, Some(SpecialHyphen)),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHyphenAsciiWord, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenWord, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHyphenAsciiWordFirst, 0, None),
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_InParseHyphen, ASCIIHWORD, Some(SpecialHyphen)),
];

#[rustfmt::skip]
static actionTPS_InHyphenWordFirst: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWord, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenDigitLookahead, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenWord: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_BINGO | A_CLRALL, TPS_InParseHyphen, HWORD, Some(SpecialHyphen)),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenWord, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHyphenWordFirst, 0, None),
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_InParseHyphen, HWORD, Some(SpecialHyphen)),
];

#[rustfmt::skip]
static actionTPS_InHyphenNumWordFirst: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenDigitLookahead, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenNumWord: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_BINGO | A_CLRALL, TPS_InParseHyphen, NUMHWORD, Some(SpecialHyphen)),
    action_item(Some(p_isalnum), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InHyphenNumWordFirst, 0, None),
    action_item(None, 0, A_BINGO | A_CLRALL, TPS_InParseHyphen, NUMHWORD, Some(SpecialHyphen)),
];

#[rustfmt::skip]
static actionTPS_InHyphenDigitLookahead: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenDigitLookahead, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenNumWord, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InParseHyphen: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_RERUN, TPS_Base, 0, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHyphenAsciiWordPart, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWordPart, 0, None),
    action_item(Some(p_isdigit), 0, A_PUSH, TPS_InHyphenUnsignedInt, 0, None),
    action_item(Some(p_iseqC), b'-' as c_char, A_PUSH, TPS_InParseHyphenHyphen, 0, None),
    action_item(None, 0, A_RERUN, TPS_Base, 0, None),
];

#[rustfmt::skip]
static actionTPS_InParseHyphenHyphen: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isalnum), 0, A_BINGO | A_CLEAR, TPS_InParseHyphen, SPACE, None),
    action_item(Some(p_isspecial), 0, A_BINGO | A_CLEAR, TPS_InParseHyphen, SPACE, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenWordPart: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, PARTHWORD, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWordPart, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenWordPart, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenNumWordPart, 0, None),
    action_item(None, 0, A_BINGO, TPS_InParseHyphen, PARTHWORD, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenAsciiWordPart: [TParserStateActionItem; 6] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, ASCIIPARTHWORD, None),
    action_item(Some(p_isasclet), 0, A_NEXT, TPS_InHyphenAsciiWordPart, 0, None),
    action_item(Some(p_isalpha), 0, A_NEXT, TPS_InHyphenWordPart, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenWordPart, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_InHyphenNumWordPart, 0, None),
    action_item(None, 0, A_BINGO, TPS_InParseHyphen, ASCIIPARTHWORD, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenNumWordPart: [TParserStateActionItem; 4] = [
    action_item(Some(p_isEOF), 0, A_BINGO, TPS_Base, NUMPARTHWORD, None),
    action_item(Some(p_isalnum), 0, A_NEXT, TPS_InHyphenNumWordPart, 0, None),
    action_item(Some(p_isspecial), 0, A_NEXT, TPS_InHyphenNumWordPart, 0, None),
    action_item(None, 0, A_BINGO, TPS_InParseHyphen, NUMPARTHWORD, None),
];

#[rustfmt::skip]
static actionTPS_InHyphenUnsignedInt: [TParserStateActionItem; 5] = [
    action_item(Some(p_isEOF), 0, A_POP, TPS_Null, 0, None),
    action_item(Some(p_isdigit), 0, A_NEXT, TPS_Null, 0, None),
    action_item(Some(p_isalpha), 0, A_CLEAR, TPS_InHyphenNumWordPart, 0, None),
    action_item(Some(p_isspecial), 0, A_CLEAR, TPS_InHyphenNumWordPart, 0, None),
    action_item(None, 0, A_POP, TPS_Null, 0, None),
];

/*
 * main table of per-state parser actions
 */
#[repr(C)]
struct TParserStateAction {
    action: *const TParserStateActionItem, /* the actual state info */
    state: TParserState,                   /* only for Assert crosscheck */
    #[cfg(WPARSER_TRACE)]
    state_name: *const c_char, /* only for debug printout */
}

/*
 * Actions below is a static table of these.  A Rust static must be Sync,
 * which a struct holding a raw pointer is not by default; every pointer
 * points to one of the static action tables (or a string literal), and
 * nothing writes through it.
 */
unsafe impl Sync for TParserStateAction {}

/*
 * #define TPARSERSTATEACTION(state) \
 *	{ CppConcat(action,state), state [, CppAsString(state)] }
 *
 * The C pastes the table's name together; the caller spells it out.
 */
#[cfg(WPARSER_TRACE)]
macro_rules! TPARSERSTATEACTION {
    ($action:ident, $state:ident) => {
        TParserStateAction {
            action: (&raw const $action).cast::<TParserStateActionItem>(),
            state: $state,
            state_name: concat!(stringify!($state), "\0").as_ptr() as *const c_char,
        }
    };
}
#[cfg(not(WPARSER_TRACE))]
macro_rules! TPARSERSTATEACTION {
    ($action:ident, $state:ident) => {
        TParserStateAction {
            action: (&raw const $action).cast::<TParserStateActionItem>(),
            state: $state,
        }
    };
}

/*
 * order must be the same as in typedef enum {} TParserState!!
 */

#[rustfmt::skip]
static Actions: [TParserStateAction; TPS_Null as usize] = [
    TPARSERSTATEACTION!(actionTPS_Base, TPS_Base),
    TPARSERSTATEACTION!(actionTPS_InNumWord, TPS_InNumWord),
    TPARSERSTATEACTION!(actionTPS_InAsciiWord, TPS_InAsciiWord),
    TPARSERSTATEACTION!(actionTPS_InWord, TPS_InWord),
    TPARSERSTATEACTION!(actionTPS_InUnsignedInt, TPS_InUnsignedInt),
    TPARSERSTATEACTION!(actionTPS_InSignedIntFirst, TPS_InSignedIntFirst),
    TPARSERSTATEACTION!(actionTPS_InSignedInt, TPS_InSignedInt),
    TPARSERSTATEACTION!(actionTPS_InSpace, TPS_InSpace),
    TPARSERSTATEACTION!(actionTPS_InUDecimalFirst, TPS_InUDecimalFirst),
    TPARSERSTATEACTION!(actionTPS_InUDecimal, TPS_InUDecimal),
    TPARSERSTATEACTION!(actionTPS_InDecimalFirst, TPS_InDecimalFirst),
    TPARSERSTATEACTION!(actionTPS_InDecimal, TPS_InDecimal),
    TPARSERSTATEACTION!(actionTPS_InVerVersion, TPS_InVerVersion),
    TPARSERSTATEACTION!(actionTPS_InSVerVersion, TPS_InSVerVersion),
    TPARSERSTATEACTION!(actionTPS_InVersionFirst, TPS_InVersionFirst),
    TPARSERSTATEACTION!(actionTPS_InVersion, TPS_InVersion),
    TPARSERSTATEACTION!(actionTPS_InMantissaFirst, TPS_InMantissaFirst),
    TPARSERSTATEACTION!(actionTPS_InMantissaSign, TPS_InMantissaSign),
    TPARSERSTATEACTION!(actionTPS_InMantissa, TPS_InMantissa),
    TPARSERSTATEACTION!(actionTPS_InXMLEntityFirst, TPS_InXMLEntityFirst),
    TPARSERSTATEACTION!(actionTPS_InXMLEntity, TPS_InXMLEntity),
    TPARSERSTATEACTION!(actionTPS_InXMLEntityNumFirst, TPS_InXMLEntityNumFirst),
    TPARSERSTATEACTION!(actionTPS_InXMLEntityNum, TPS_InXMLEntityNum),
    TPARSERSTATEACTION!(actionTPS_InXMLEntityHexNumFirst, TPS_InXMLEntityHexNumFirst),
    TPARSERSTATEACTION!(actionTPS_InXMLEntityHexNum, TPS_InXMLEntityHexNum),
    TPARSERSTATEACTION!(actionTPS_InXMLEntityEnd, TPS_InXMLEntityEnd),
    TPARSERSTATEACTION!(actionTPS_InTagFirst, TPS_InTagFirst),
    TPARSERSTATEACTION!(actionTPS_InXMLBegin, TPS_InXMLBegin),
    TPARSERSTATEACTION!(actionTPS_InTagCloseFirst, TPS_InTagCloseFirst),
    TPARSERSTATEACTION!(actionTPS_InTagName, TPS_InTagName),
    TPARSERSTATEACTION!(actionTPS_InTagBeginEnd, TPS_InTagBeginEnd),
    TPARSERSTATEACTION!(actionTPS_InTag, TPS_InTag),
    TPARSERSTATEACTION!(actionTPS_InTagEscapeK, TPS_InTagEscapeK),
    TPARSERSTATEACTION!(actionTPS_InTagEscapeKK, TPS_InTagEscapeKK),
    TPARSERSTATEACTION!(actionTPS_InTagBackSleshed, TPS_InTagBackSleshed),
    TPARSERSTATEACTION!(actionTPS_InTagEnd, TPS_InTagEnd),
    TPARSERSTATEACTION!(actionTPS_InCommentFirst, TPS_InCommentFirst),
    TPARSERSTATEACTION!(actionTPS_InCommentLast, TPS_InCommentLast),
    TPARSERSTATEACTION!(actionTPS_InComment, TPS_InComment),
    TPARSERSTATEACTION!(actionTPS_InCloseCommentFirst, TPS_InCloseCommentFirst),
    TPARSERSTATEACTION!(actionTPS_InCloseCommentLast, TPS_InCloseCommentLast),
    TPARSERSTATEACTION!(actionTPS_InCommentEnd, TPS_InCommentEnd),
    TPARSERSTATEACTION!(actionTPS_InHostFirstDomain, TPS_InHostFirstDomain),
    TPARSERSTATEACTION!(actionTPS_InHostDomainSecond, TPS_InHostDomainSecond),
    TPARSERSTATEACTION!(actionTPS_InHostDomain, TPS_InHostDomain),
    TPARSERSTATEACTION!(actionTPS_InPortFirst, TPS_InPortFirst),
    TPARSERSTATEACTION!(actionTPS_InPort, TPS_InPort),
    TPARSERSTATEACTION!(actionTPS_InHostFirstAN, TPS_InHostFirstAN),
    TPARSERSTATEACTION!(actionTPS_InHost, TPS_InHost),
    TPARSERSTATEACTION!(actionTPS_InEmail, TPS_InEmail),
    TPARSERSTATEACTION!(actionTPS_InFileFirst, TPS_InFileFirst),
    TPARSERSTATEACTION!(actionTPS_InFileTwiddle, TPS_InFileTwiddle),
    TPARSERSTATEACTION!(actionTPS_InPathFirst, TPS_InPathFirst),
    TPARSERSTATEACTION!(actionTPS_InPathFirstFirst, TPS_InPathFirstFirst),
    TPARSERSTATEACTION!(actionTPS_InPathSecond, TPS_InPathSecond),
    TPARSERSTATEACTION!(actionTPS_InFile, TPS_InFile),
    TPARSERSTATEACTION!(actionTPS_InFileNext, TPS_InFileNext),
    TPARSERSTATEACTION!(actionTPS_InURLPathFirst, TPS_InURLPathFirst),
    TPARSERSTATEACTION!(actionTPS_InURLPathStart, TPS_InURLPathStart),
    TPARSERSTATEACTION!(actionTPS_InURLPath, TPS_InURLPath),
    TPARSERSTATEACTION!(actionTPS_InFURL, TPS_InFURL),
    TPARSERSTATEACTION!(actionTPS_InProtocolFirst, TPS_InProtocolFirst),
    TPARSERSTATEACTION!(actionTPS_InProtocolSecond, TPS_InProtocolSecond),
    TPARSERSTATEACTION!(actionTPS_InProtocolEnd, TPS_InProtocolEnd),
    TPARSERSTATEACTION!(actionTPS_InHyphenAsciiWordFirst, TPS_InHyphenAsciiWordFirst),
    TPARSERSTATEACTION!(actionTPS_InHyphenAsciiWord, TPS_InHyphenAsciiWord),
    TPARSERSTATEACTION!(actionTPS_InHyphenWordFirst, TPS_InHyphenWordFirst),
    TPARSERSTATEACTION!(actionTPS_InHyphenWord, TPS_InHyphenWord),
    TPARSERSTATEACTION!(actionTPS_InHyphenNumWordFirst, TPS_InHyphenNumWordFirst),
    TPARSERSTATEACTION!(actionTPS_InHyphenNumWord, TPS_InHyphenNumWord),
    TPARSERSTATEACTION!(actionTPS_InHyphenDigitLookahead, TPS_InHyphenDigitLookahead),
    TPARSERSTATEACTION!(actionTPS_InParseHyphen, TPS_InParseHyphen),
    TPARSERSTATEACTION!(actionTPS_InParseHyphenHyphen, TPS_InParseHyphenHyphen),
    TPARSERSTATEACTION!(actionTPS_InHyphenWordPart, TPS_InHyphenWordPart),
    TPARSERSTATEACTION!(actionTPS_InHyphenAsciiWordPart, TPS_InHyphenAsciiWordPart),
    TPARSERSTATEACTION!(actionTPS_InHyphenNumWordPart, TPS_InHyphenNumWordPart),
    TPARSERSTATEACTION!(actionTPS_InHyphenUnsignedInt, TPS_InHyphenUnsignedInt),
];

unsafe fn TParserGet(prs: *mut TParser) -> bool {
    let mut item: *const TParserStateActionItem = null();

    CHECK_FOR_INTERRUPTS();

    Assert!(!(*prs).state.is_null());

    if (*(*prs).state).posbyte >= (*prs).lenstr {
        return false;
    }

    (*prs).token = (*prs).str.offset((*(*prs).state).posbyte as isize);
    (*(*prs).state).pushedAtAction = null();

    /* look at string */
    while (*(*prs).state).posbyte <= (*prs).lenstr {
        if (*(*prs).state).posbyte == (*prs).lenstr {
            (*(*prs).state).charlen = 0;
        } else {
            (*(*prs).state).charlen = if (*prs).charmaxlen == 1 {
                (*prs).charmaxlen
            } else {
                pg_mblen_range(
                    (*prs).str.offset((*(*prs).state).posbyte as isize),
                    (*prs).str.offset((*prs).lenstr as isize),
                )
            };
        }

        Assert!(
            (*(*prs).state)
                .posbyte
                .wrapping_add((*(*prs).state).charlen)
                <= (*prs).lenstr
        );
        /* the enum is unsigned, so the first test is always true, as in the C */
        #[allow(clippy::absurd_extreme_comparisons, unused_comparisons)]
        {
            Assert!((*(*prs).state).state >= TPS_Base && (*(*prs).state).state < TPS_Null);
        }
        Assert!(
            (*Actions.as_ptr().add((*(*prs).state).state as usize)).state == (*(*prs).state).state
        );

        if !(*(*prs).state).pushedAtAction.is_null() {
            /* After a POP, pick up at the next test */
            item = (*(*prs).state).pushedAtAction.add(1);
            (*(*prs).state).pushedAtAction = null();
        } else {
            item = (*Actions.as_ptr().add((*(*prs).state).state as usize)).action;
            Assert!(!item.is_null());
        }

        /* find action by character class */
        while (*item).isclass.is_some() {
            (*prs).c = (*item).c;
            if (*item).isclass.unwrap_unchecked()(prs) != 0 {
                break;
            }
            item = item.add(1);
        }

        #[cfg(WPARSER_TRACE)]
        {
            let mut ptr: *mut TParserPosition;

            fprintf!(stderr, "state ");
            /* indent according to stack depth */
            ptr = (*(*prs).state).prev;
            while !ptr.is_null() {
                fprintf!(stderr, "  ");
                ptr = (*ptr).prev;
            }
            fprintf!(
                stderr,
                "%s ",
                (*Actions.as_ptr().add((*(*prs).state).state as usize)).state_name
            );
            if (*(*prs).state).posbyte < (*prs).lenstr {
                /* the char is promoted to int */
                fprintf!(
                    stderr,
                    "at %c",
                    *(*prs).str.offset((*(*prs).state).posbyte as isize) as c_int
                );
            } else {
                fprintf!(stderr, "at EOF");
            }
            fprintf!(
                stderr,
                " matched rule %d flags%s%s%s%s%s%s%s%s%s%s%s\n",
                item.offset_from((*Actions.as_ptr().add((*(*prs).state).state as usize)).action)
                    as c_int,
                if ((*item).flags as c_int & A_BINGO) != 0 {
                    c" BINGO".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if ((*item).flags as c_int & A_POP) != 0 {
                    c" POP".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if ((*item).flags as c_int & A_PUSH) != 0 {
                    c" PUSH".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if ((*item).flags as c_int & A_RERUN) != 0 {
                    c" RERUN".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if ((*item).flags as c_int & A_CLEAR) != 0 {
                    c" CLEAR".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if ((*item).flags as c_int & A_MERGE) != 0 {
                    c" MERGE".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if ((*item).flags as c_int & A_CLRALL) != 0 {
                    c" CLRALL".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if (*item).tostate != TPS_Null {
                    c" tostate ".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if (*item).tostate != TPS_Null {
                    (*Actions.as_ptr().add((*item).tostate as usize)).state_name
                } else {
                    c"".as_ptr()
                },
                if (*item).type_ > 0 {
                    c" type ".as_ptr()
                } else {
                    c"".as_ptr()
                },
                tok_alias[(*item).type_ as usize].as_ptr()
            );
        }

        /* call special handler if exists */
        if (*item).special.is_some() {
            (*item).special.unwrap_unchecked()(prs);
        }

        /* BINGO, token is found */
        if ((*item).flags as c_int & A_BINGO) != 0 {
            Assert!((*item).type_ > 0);
            (*prs).lenbytetoken = (*(*prs).state).lenbytetoken;
            (*prs).lenchartoken = (*(*prs).state).lenchartoken;
            (*(*prs).state).lenchartoken = 0;
            (*(*prs).state).lenbytetoken = (*(*prs).state).lenchartoken;
            (*prs).type_ = (*item).type_;
        }

        /* do various actions by flags */
        if ((*item).flags as c_int & A_POP) != 0 {
            /* pop stored state in stack */
            let ptr: *mut TParserPosition = (*(*prs).state).prev;

            pfree((*prs).state as *mut c_void);
            (*prs).state = ptr;
            Assert!(!(*prs).state.is_null());
        } else if ((*item).flags as c_int & A_PUSH) != 0 {
            /* push (store) state in stack */
            (*(*prs).state).pushedAtAction = item; /* remember where we push */
            (*prs).state = newTParserPosition((*prs).state);
        } else if ((*item).flags as c_int & A_CLEAR) != 0 {
            /* clear previous pushed state */
            let ptr: *mut TParserPosition;

            Assert!(!(*(*prs).state).prev.is_null());
            ptr = (*(*(*prs).state).prev).prev;
            pfree((*(*prs).state).prev as *mut c_void);
            (*(*prs).state).prev = ptr;
        } else if ((*item).flags as c_int & A_CLRALL) != 0 {
            /* clear all previous pushed state */
            let mut ptr: *mut TParserPosition;

            while !(*(*prs).state).prev.is_null() {
                ptr = (*(*(*prs).state).prev).prev;
                pfree((*(*prs).state).prev as *mut c_void);
                (*(*prs).state).prev = ptr;
            }
        } else if ((*item).flags as c_int & A_MERGE) != 0 {
            /* merge posinfo with current and pushed state */
            let ptr: *mut TParserPosition = (*prs).state;

            Assert!(!(*(*prs).state).prev.is_null());
            (*prs).state = (*(*prs).state).prev;

            (*(*prs).state).posbyte = (*ptr).posbyte;
            (*(*prs).state).poschar = (*ptr).poschar;
            (*(*prs).state).charlen = (*ptr).charlen;
            (*(*prs).state).lenbytetoken = (*ptr).lenbytetoken;
            (*(*prs).state).lenchartoken = (*ptr).lenchartoken;
            pfree(ptr as *mut c_void);
        }

        /* set new state if pointed */
        if (*item).tostate != TPS_Null {
            (*(*prs).state).state = (*item).tostate;
        }

        /* check for go away */
        if ((*item).flags as c_int & A_BINGO) != 0
            || ((*(*prs).state).posbyte >= (*prs).lenstr && ((*item).flags as c_int & A_RERUN) == 0)
        {
            break;
        }

        /* go to beginning of loop if we should rerun or we just restore state */
        if ((*item).flags as c_int & (A_RERUN | A_POP)) != 0 {
            continue;
        }

        /* move forward */
        if (*(*prs).state).charlen != 0 {
            (*(*prs).state).posbyte = (*(*prs).state)
                .posbyte
                .wrapping_add((*(*prs).state).charlen);
            (*(*prs).state).lenbytetoken = (*(*prs).state)
                .lenbytetoken
                .wrapping_add((*(*prs).state).charlen);
            (*(*prs).state).poschar = (*(*prs).state).poschar.wrapping_add(1);
            (*(*prs).state).lenchartoken = (*(*prs).state).lenchartoken.wrapping_add(1);
        }
    }

    !item.is_null() && ((*item).flags as c_int & A_BINGO) != 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prsd_lextype(_fcinfo: FunctionCallInfo) -> Datum {
    let descr: *mut LexDescr = palloc_array::<LexDescr>((LASTNUM + 1) as Size);
    let mut i: c_int;

    i = 1;
    while i <= LASTNUM {
        (*descr.offset((i - 1) as isize)).lexid = i;
        (*descr.offset((i - 1) as isize)).alias = pstrdup(tok_alias[i as usize].as_ptr());
        (*descr.offset((i - 1) as isize)).descr = pstrdup(lex_descr[i as usize].as_ptr());
        i += 1;
    }

    (*descr.offset(LASTNUM as isize)).lexid = 0;

    PointerGetDatum(descr)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prsd_start(fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(TParserInit(
        PG_GETARG_POINTER(fcinfo, 0) as *mut c_char,
        PG_GETARG_INT32(fcinfo, 1),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prsd_nexttoken(fcinfo: FunctionCallInfo) -> Datum {
    let p: *mut TParser = PG_GETARG_POINTER(fcinfo, 0) as *mut TParser;
    let t: *mut *mut c_char = PG_GETARG_POINTER(fcinfo, 1) as *mut *mut c_char;
    let tlen: *mut c_int = PG_GETARG_POINTER(fcinfo, 2) as *mut c_int;

    if !TParserGet(p) {
        return Int32GetDatum(0);
    }

    *t = (*p).token;
    *tlen = (*p).lenbytetoken;

    Int32GetDatum((*p).type_)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prsd_end(fcinfo: FunctionCallInfo) -> Datum {
    let p: *mut TParser = PG_GETARG_POINTER(fcinfo, 0) as *mut TParser;

    TParserClose(p);
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * ts_headline support begins here
 */

/*
 * token type classification macros
 *
 * Each is a private function of the token type, an int (the bit-field
 * promoted).  The C expressions are ints used only as truth values.
 */
fn TS_IDIGNORE(x: c_int) -> bool {
    x == TAG_T || x == PROTOCOL || x == SPACE || x == XMLENTITY
}
fn HLIDREPLACE(x: c_int) -> bool {
    x == TAG_T
}
fn HLIDSKIP(x: c_int) -> bool {
    x == URL_T || x == NUMHWORD || x == ASCIIHWORD || x == HWORD
}
fn XMLHLIDSKIP(x: c_int) -> bool {
    x == URL_T || x == NUMHWORD || x == ASCIIHWORD || x == HWORD
}
fn NONWORDTOKEN(x: c_int) -> bool {
    x == SPACE || HLIDREPLACE(x) || HLIDSKIP(x)
}
fn NOENDTOKEN(x: c_int) -> bool {
    NONWORDTOKEN(x)
        || x == SCIENTIFIC
        || x == VERSIONNUMBER
        || x == DECIMAL_T
        || x == SIGNEDINT
        || x == UNSIGNEDINT
        || TS_IDIGNORE(x)
}

/*
 * Macros useful in headline selection.  These rely on availability of
 * "HeadlineParsedText *prs" describing some text, and "int shortword"
 * describing the "short word" length parameter.
 */

/*
 * prs->words[j], as a pointer: the macros below and the headline code
 * read and write its bit-fields through bindgen's raw accessors.
 */
#[inline(always)]
unsafe fn WORD(prs: *mut HeadlineParsedText, j: c_int) -> *mut HeadlineWordEntry {
    (*prs).words.offset(j as isize)
}

/* the type bit-field, promoted to int */
#[inline(always)]
unsafe fn WTYPE(prs: *mut HeadlineParsedText, j: c_int) -> c_int {
    HeadlineWordEntry::type__raw(WORD(prs, j)) as c_int
}

/* Interesting words are non-repeated search terms */
#[inline(always)]
unsafe fn INTERESTINGWORD(prs: *mut HeadlineParsedText, j: c_int) -> bool {
    !(*WORD(prs, j)).item.is_null() && HeadlineWordEntry::repeated_raw(WORD(prs, j)) == 0
}

/* Don't want to end at a non-word or a short word, unless interesting */
#[inline(always)]
unsafe fn BADENDPOINT(prs: *mut HeadlineParsedText, shortword: c_int, j: c_int) -> bool {
    (NOENDTOKEN(WTYPE(prs, j)) || HeadlineWordEntry::len_raw(WORD(prs, j)) as c_int <= shortword)
        && !INTERESTINGWORD(prs, j)
}

#[repr(C)]
struct CoverPos {
    /* one cover (well, really one fragment) for mark_hl_fragments */
    startpos: int32, /* fragment's starting word index */
    endpos: int32,   /* ending word index (inclusive) */
    poslen: int32,   /* number of interesting words */
    curlen: int32,   /* total number of words */
    chosen: bool,    /* chosen? */
    excluded: bool,  /* excluded? */
}

#[repr(C)]
struct hlCheck {
    /* callback data for checkcondition_HL */
    words: *mut HeadlineWordEntry,
    len: c_int,
}

/*
 * TS_execute callback for matching a tsquery operand to headline words
 *
 * Note: it's tempting to report words[] indexes as pos values to save
 * searching in hlCover; but that would screw up phrase matching, which
 * expects to measure distances in lexemes not tokens.
 *
 * Static in the C, but passed to TS_execute() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn checkcondition_HL(
    opaque: *mut c_void,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let checkval: *mut hlCheck = opaque as *mut hlCheck;
    let mut i: c_int;

    /* scan words array for matching items */
    i = 0;
    while i < (*checkval).len {
        if (*(*checkval).words.offset(i as isize)).item == val {
            /* if data == NULL, don't need to report positions */
            if data.is_null() {
                return TS_YES;
            }

            if (*data).pos.is_null() {
                /* the int count is converted to Size */
                (*data).pos = palloc_array::<WordEntryPos>((*checkval).len as Size);
                (*data).allocated = true;
                (*data).npos = 1;
                *(*data).pos.offset(0) = (*(*checkval).words.offset(i as isize)).pos;
            } else if *(*data).pos.offset(((*data).npos - 1) as isize)
                < (*(*checkval).words.offset(i as isize)).pos
            {
                /* data->pos[data->npos++] = ... */
                *(*data).pos.offset((*data).npos as isize) =
                    (*(*checkval).words.offset(i as isize)).pos;
                (*data).npos += 1;
            }
        }
        i += 1;
    }

    if !data.is_null() && (*data).npos > 0 {
        return TS_YES;
    }

    TS_NO
}

/*
 * hlCover: try to find a substring of prs' word list that satisfies query
 *
 * locations is the result of TS_execute_locations() for the query.
 * We use this to identify plausible subranges of the query.
 *
 * *nextpos is the lexeme position (NOT word index) to start the search
 * at.  Caller should initialize this to zero.  If successful, we'll
 * advance it to the next place to search at.
 *
 * On success, sets *p to first word index and *q to last word index of the
 * cover substring, and returns true.
 *
 * The result is a minimal cover, in the sense that both *p and *q will be
 * words used in the query.
 */
unsafe fn hlCover(
    prs: *mut HeadlineParsedText,
    query: TSQuery,
    locations: *mut List,
    nextpos: *mut c_int,
    p: *mut c_int,
    q: *mut c_int,
) -> bool {
    let mut pos: c_int = *nextpos;

    /* This loop repeats when our selected word-range fails the query */
    loop {
        let mut posb: c_int;
        let mut pose: c_int;
        let mut lc: *mut ListCell;

        /*
         * For each AND'ed query term or phrase, find its first occurrence at
         * or after pos; set pose to the maximum of those positions.
         *
         * We need not consider ORs or NOTs here; see the comments for
         * TS_execute_locations().  Rechecking the match with TS_execute(),
         * below, will deal with any ensuing imprecision.
         */
        pose = -1;
        foreach!(lc, locations, {
            let pdata: *mut ExecPhraseData = *lfirst(lc) as *mut ExecPhraseData;
            let mut first: c_int = -1;

            let mut i: c_int = 0;
            while i < (*pdata).npos {
                /* For phrase matches, use the ending lexeme */
                let endp: c_int = *(*pdata).pos.offset(i as isize) as c_int;

                if endp >= pos {
                    first = endp;
                    break;
                }
                i += 1;
            }
            if first < 0 {
                return false; /* no more matches for this term */
            }
            if first > pose {
                pose = first;
            }
        });

        if pose < 0 {
            return false; /* we only get here if empty list */
        }

        /*
         * Now, for each AND'ed query term or phrase, find its last occurrence
         * at or before pose; set posb to the minimum of those positions.
         *
         * We start posb at INT_MAX - 1 to guarantee no overflow if we compute
         * posb + 1 below.
         */
        posb = INT_MAX - 1;
        foreach!(lc, locations, {
            let pdata: *mut ExecPhraseData = *lfirst(lc) as *mut ExecPhraseData;
            let mut last: c_int = -1;

            let mut i: c_int = (*pdata).npos - 1;
            while i >= 0 {
                /* For phrase matches, use the starting lexeme */
                /* the uint16 is promoted to int */
                let startp: c_int =
                    (*(*pdata).pos.offset(i as isize) as c_int).wrapping_sub((*pdata).width);

                if startp <= pose {
                    last = startp;
                    break;
                }
                i -= 1;
            }
            if last < posb {
                posb = last;
            }
        });

        /*
         * We could end up with posb to the left of pos, in case some phrase
         * match crosses pos.  Try the match starting at pos anyway, since the
         * result of TS_execute_locations is imprecise for phrase matches OR'd
         * with plain matches; that is, if the query is "(A <-> B) | C" then C
         * could match at pos even though the phrase match would have to
         * extend to the left of pos.
         */
        posb = Max(posb, pos);

        /* This test probably always succeeds, but be paranoid */
        if posb <= pose {
            /*
             * posb .. pose is now the shortest, earliest-after-pos range of
             * lexeme positions containing all the query terms.  It will
             * contain all phrase matches, too, except in the corner case
             * described just above.
             *
             * Now convert these lexeme positions to indexes in prs->words[].
             */
            let mut idxb: c_int = -1;
            let mut idxe: c_int = -1;

            let mut i: c_int = 0;
            while i < (*prs).curwords {
                if (*WORD(prs, i)).item.is_null() {
                    i += 1;
                    continue;
                }
                /* the uint16 pos is promoted to int */
                if idxb < 0 && (*WORD(prs, i)).pos as c_int >= posb {
                    idxb = i;
                }
                if (*WORD(prs, i)).pos as c_int <= pose {
                    idxe = i;
                } else {
                    break;
                }
                i += 1;
            }

            /* This test probably always succeeds, but be paranoid */
            if idxb >= 0 && idxe >= idxb {
                /*
                 * Finally, check that the selected range satisfies the query.
                 * This should succeed in all simple cases; but odd cases
                 * involving non-top-level NOT conditions or phrase matches
                 * OR'd with other things could fail, since the result of
                 * TS_execute_locations doesn't fully represent such things.
                 */
                /* uninitialized in the C */
                let mut ch: hlCheck = hlCheck {
                    words: null_mut(),
                    len: 0,
                };

                ch.words = WORD(prs, idxb);
                ch.len = idxe - idxb + 1;
                /* TS_EXEC_EMPTY is an int, converted to the uint32 parameter */
                if TS_execute(
                    GETQUERY(query),
                    &raw mut ch as *mut c_void,
                    TS_EXEC_EMPTY as uint32,
                    Some(checkcondition_HL),
                ) {
                    /* Match!  Advance *nextpos and return the word range. */
                    *nextpos = posb + 1;
                    *p = idxb;
                    *q = idxe;
                    return true;
                }
            }
        }

        /*
         * Advance pos and try again.  Any later workable match must start
         * beyond posb.
         */
        pos = posb + 1;
    }
    /* Can't get here, but stupider compilers complain if we leave it off */
    /* return false; (unreachable in Rust) */
}

/*
 * Apply suitable highlight marking to words selected by headline selector
 *
 * The words from startpos to endpos inclusive are marked per highlightall
 */
unsafe fn mark_fragment(
    prs: *mut HeadlineParsedText,
    highlightall: bool,
    startpos: c_int,
    endpos: c_int,
) {
    let mut i: c_int;

    i = startpos;
    while i <= endpos {
        if !(*WORD(prs, i)).item.is_null() {
            HeadlineWordEntry::set_selected_raw(WORD(prs, i), 1);
        }
        if !highlightall {
            if HLIDREPLACE(WTYPE(prs, i)) {
                HeadlineWordEntry::set_replace_raw(WORD(prs, i), 1);
            } else if HLIDSKIP(WTYPE(prs, i)) {
                HeadlineWordEntry::set_skip_raw(WORD(prs, i), 1);
            }
        } else {
            if XMLHLIDSKIP(WTYPE(prs, i)) {
                HeadlineWordEntry::set_skip_raw(WORD(prs, i), 1);
            }
        }

        HeadlineWordEntry::set_in_raw(
            WORD(prs, i),
            if HeadlineWordEntry::repeated_raw(WORD(prs, i)) != 0 {
                0
            } else {
                1
            },
        );
        i += 1;
    }
}

/*
 * split a cover substring into fragments not longer than max_words
 *
 * At entry, *startpos and *endpos are the (remaining) bounds of the cover
 * substring.  They are updated to hold the bounds of the next fragment.
 *
 * *curlen and *poslen are set to the fragment's length, in words and
 * interesting words respectively.
 */
/* "*endpos = i;" followed by "for (i = *endpos; ...)", as in the C */
#[allow(clippy::almost_swapped)]
unsafe fn get_next_fragment(
    prs: *mut HeadlineParsedText,
    startpos: *mut c_int,
    endpos: *mut c_int,
    curlen: *mut c_int,
    poslen: *mut c_int,
    max_words: c_int,
) {
    let mut i: c_int;

    /*
     * Objective: select a fragment of words between startpos and endpos such
     * that it has at most max_words and both ends have query words. If the
     * startpos and endpos are the endpoints of the cover and the cover has
     * fewer words than max_words, then this function should just return the
     * cover
     */
    /* first move startpos to an item */
    i = *startpos;
    while i <= *endpos {
        *startpos = i;
        if INTERESTINGWORD(prs, i) {
            break;
        }
        i += 1;
    }
    /* cut endpos to have only max_words */
    *curlen = 0;
    *poslen = 0;
    i = *startpos;
    while i <= *endpos && *curlen < max_words {
        if !NONWORDTOKEN(WTYPE(prs, i)) {
            *curlen += 1;
        }
        if INTERESTINGWORD(prs, i) {
            *poslen += 1;
        }
        i += 1;
    }
    /* if the cover was cut then move back endpos to a query item */
    if *endpos > i {
        *endpos = i;
        i = *endpos;
        while i >= *startpos {
            *endpos = i;
            if INTERESTINGWORD(prs, i) {
                break;
            }
            if !NONWORDTOKEN(WTYPE(prs, i)) {
                *curlen -= 1;
            }
            i -= 1;
        }
    }
}

/*
 * Headline selector used when MaxFragments > 0
 *
 * Note: in this mode, highlightall is disregarded for phrase selection;
 * it only controls presentation details.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn mark_hl_fragments(
    prs: *mut HeadlineParsedText,
    query: TSQuery,
    locations: *mut List,
    highlightall: bool,
    shortword: c_int,
    min_words: c_int,
    max_words: c_int,
    max_fragments: c_int,
) {
    let mut poslen: int32 = 0;
    let mut curlen: int32 = 0;
    let mut i: int32;
    let mut f: int32;
    let mut num_f: int32 = 0;
    let mut stretch: int32;
    let mut maxstretch: int32;
    let mut posmarker: int32;

    /* the C's initializers, overwritten before they are read */
    #[allow(unused_assignments)]
    let mut startpos: int32 = 0;
    #[allow(unused_assignments)]
    let mut endpos: int32 = 0;
    let mut nextpos: int32 = 0;
    let mut p: int32 = 0;
    let mut q: int32 = 0;

    let mut numcovers: int32 = 0;
    let mut maxcovers: int32 = 32;

    let mut minI: int32;
    let mut minwords: int32;
    let mut maxitems: int32;
    let mut covers: *mut CoverPos;

    /* int32 * size_t: the int32 is converted to size_t */
    covers = palloc((maxcovers as Size).wrapping_mul(size_of::<CoverPos>())) as *mut CoverPos;

    /* get all covers */
    while hlCover(
        prs,
        query,
        locations,
        &raw mut nextpos,
        &raw mut p,
        &raw mut q,
    ) {
        startpos = p;
        endpos = q;

        /*
         * Break the cover into smaller fragments such that each fragment has
         * at most max_words. Also ensure that each end of each fragment is a
         * query word. This will allow us to stretch the fragment in either
         * direction
         */

        while startpos <= endpos {
            get_next_fragment(
                prs,
                &raw mut startpos,
                &raw mut endpos,
                &raw mut curlen,
                &raw mut poslen,
                max_words,
            );
            if numcovers >= maxcovers {
                maxcovers = maxcovers.wrapping_mul(2);
                covers = repalloc(
                    covers as *mut c_void,
                    size_of::<CoverPos>().wrapping_mul(maxcovers as Size),
                ) as *mut CoverPos;
            }
            (*covers.offset(numcovers as isize)).startpos = startpos;
            (*covers.offset(numcovers as isize)).endpos = endpos;
            (*covers.offset(numcovers as isize)).curlen = curlen;
            (*covers.offset(numcovers as isize)).poslen = poslen;
            (*covers.offset(numcovers as isize)).chosen = false;
            (*covers.offset(numcovers as isize)).excluded = false;
            numcovers += 1;
            startpos = endpos + 1;
            endpos = q;
        }
    }

    /* choose best covers */
    f = 0;
    while f < max_fragments {
        maxitems = 0;
        minwords = PG_INT32_MAX;
        minI = -1;

        /*
         * Choose the cover that contains max items. In case of tie choose the
         * one with smaller number of words.
         */
        i = 0;
        while i < numcovers {
            if !(*covers.offset(i as isize)).chosen
                && !(*covers.offset(i as isize)).excluded
                && (maxitems < (*covers.offset(i as isize)).poslen
                    || (maxitems == (*covers.offset(i as isize)).poslen
                        && minwords > (*covers.offset(i as isize)).curlen))
            {
                maxitems = (*covers.offset(i as isize)).poslen;
                minwords = (*covers.offset(i as isize)).curlen;
                minI = i;
            }
            i += 1;
        }
        /* if a cover was found mark it */
        if minI >= 0 {
            (*covers.offset(minI as isize)).chosen = true;
            /* adjust the size of cover */
            startpos = (*covers.offset(minI as isize)).startpos;
            endpos = (*covers.offset(minI as isize)).endpos;
            curlen = (*covers.offset(minI as isize)).curlen;
            /* stretch the cover if cover size is lower than max_words */
            if curlen < max_words {
                /* divide the stretch on both sides of cover */
                maxstretch = (max_words - curlen) / 2;

                /*
                 * first stretch the startpos stop stretching if 1. we hit the
                 * beginning of document 2. exceed maxstretch 3. we hit an
                 * already marked fragment
                 */
                stretch = 0;
                posmarker = startpos;
                i = startpos - 1;
                while i >= 0
                    && stretch < maxstretch
                    && HeadlineWordEntry::in__raw(WORD(prs, i)) == 0
                {
                    if !NONWORDTOKEN(WTYPE(prs, i)) {
                        curlen += 1;
                        stretch += 1;
                    }
                    posmarker = i;
                    i -= 1;
                }
                /* cut back startpos till we find a good endpoint */
                i = posmarker;
                while i < startpos && BADENDPOINT(prs, shortword, i) {
                    if !NONWORDTOKEN(WTYPE(prs, i)) {
                        curlen -= 1;
                    }
                    i += 1;
                }
                startpos = i;
                /* now stretch the endpos as much as possible */
                posmarker = endpos;
                i = endpos + 1;
                while i < (*prs).curwords
                    && curlen < max_words
                    && HeadlineWordEntry::in__raw(WORD(prs, i)) == 0
                {
                    if !NONWORDTOKEN(WTYPE(prs, i)) {
                        curlen += 1;
                    }
                    posmarker = i;
                    i += 1;
                }
                /* cut back endpos till we find a good endpoint */
                i = posmarker;
                while i > endpos && BADENDPOINT(prs, shortword, i) {
                    if !NONWORDTOKEN(WTYPE(prs, i)) {
                        curlen -= 1;
                    }
                    i -= 1;
                }
                endpos = i;
            }
            (*covers.offset(minI as isize)).startpos = startpos;
            (*covers.offset(minI as isize)).endpos = endpos;
            (*covers.offset(minI as isize)).curlen = curlen;
            /* Mark the chosen fragments (covers) */
            mark_fragment(prs, highlightall, startpos, endpos);
            num_f += 1;
            /* Exclude covers overlapping this one from future consideration */
            i = 0;
            while i < numcovers {
                if i != minI
                    && (((*covers.offset(i as isize)).startpos >= startpos
                        && (*covers.offset(i as isize)).startpos <= endpos)
                        || ((*covers.offset(i as isize)).endpos >= startpos
                            && (*covers.offset(i as isize)).endpos <= endpos)
                        || ((*covers.offset(i as isize)).startpos < startpos
                            && (*covers.offset(i as isize)).endpos > endpos))
                {
                    (*covers.offset(i as isize)).excluded = true;
                }
                i += 1;
            }
        } else {
            break; /* no selectable covers remain */
        }
        f += 1;
    }

    /* show the first min_words words if we have not marked anything */
    if num_f <= 0 {
        curlen = 0;
        startpos = curlen;
        endpos = -1;
        i = 0;
        while i < (*prs).curwords && curlen < min_words {
            if !NONWORDTOKEN(WTYPE(prs, i)) {
                curlen += 1;
            }
            endpos = i;
            i += 1;
        }
        mark_fragment(prs, highlightall, startpos, endpos);
    }

    pfree(covers as *mut c_void);
}

/*
 * Headline selector used when MaxFragments == 0
 */
unsafe fn mark_hl_words(
    prs: *mut HeadlineParsedText,
    query: TSQuery,
    locations: *mut List,
    highlightall: bool,
    shortword: c_int,
    min_words: c_int,
    max_words: c_int,
) {
    let mut nextpos: c_int = 0;
    let mut p: c_int = 0;
    let mut q: c_int = 0;
    let mut bestb: c_int = -1;
    let mut beste: c_int = -1;
    let mut bestlen: c_int = -1;
    let mut bestcover: bool = false;
    let mut pose: c_int;
    let mut posb: c_int;
    let mut poslen: c_int;
    let mut curlen: c_int;
    let mut poscover: bool;
    let mut i: c_int;

    if !highlightall {
        /* examine all covers, select a headline using the best one */
        while hlCover(
            prs,
            query,
            locations,
            &raw mut nextpos,
            &raw mut p,
            &raw mut q,
        ) {
            /*
             * Count words (curlen) and interesting words (poslen) within
             * cover, but stop once we reach max_words.  This step doesn't
             * consider whether that's a good stopping point.  posb and pose
             * are set to the start and end indexes of the possible headline.
             */
            curlen = 0;
            poslen = 0;
            pose = p;
            posb = pose;
            i = p;
            while i <= q && curlen < max_words {
                if !NONWORDTOKEN(WTYPE(prs, i)) {
                    curlen += 1;
                }
                if INTERESTINGWORD(prs, i) {
                    poslen += 1;
                }
                pose = i;
                i += 1;
            }

            if curlen < max_words {
                /*
                 * We have room to lengthen the headline, so search forward
                 * until it's full or we find a good stopping point.  We'll
                 * reconsider the word at "q", then move forward.
                 */
                i -= 1;
                while i < (*prs).curwords && curlen < max_words {
                    if i > q {
                        if !NONWORDTOKEN(WTYPE(prs, i)) {
                            curlen += 1;
                        }
                        if INTERESTINGWORD(prs, i) {
                            poslen += 1;
                        }
                    }
                    pose = i;
                    if BADENDPOINT(prs, shortword, i) {
                        i += 1;
                        continue;
                    }
                    if curlen >= min_words {
                        break;
                    }
                    i += 1;
                }
                if curlen < min_words {
                    /*
                     * Reached end of text and our headline is still shorter
                     * than min_words, so try to extend it to the left.
                     */
                    i = p - 1;
                    while i >= 0 {
                        if !NONWORDTOKEN(WTYPE(prs, i)) {
                            curlen += 1;
                        }
                        if INTERESTINGWORD(prs, i) {
                            poslen += 1;
                        }
                        if curlen >= max_words {
                            break;
                        }
                        if BADENDPOINT(prs, shortword, i) {
                            i -= 1;
                            continue;
                        }
                        if curlen >= min_words {
                            break;
                        }
                        i -= 1;
                    }
                    posb = if i >= 0 { i } else { 0 };
                }
            } else {
                /*
                 * Can't make headline longer, so consider making it shorter
                 * if needed to avoid a bad endpoint.
                 */
                if i > q {
                    i = q;
                }
                while curlen > min_words {
                    if !BADENDPOINT(prs, shortword, i) {
                        break;
                    }
                    if !NONWORDTOKEN(WTYPE(prs, i)) {
                        curlen -= 1;
                    }
                    if INTERESTINGWORD(prs, i) {
                        poslen -= 1;
                    }
                    pose = i - 1;
                    i -= 1;
                }
            }

            /*
             * Check whether the proposed headline includes the original
             * cover; it might not if we trimmed it due to max_words.
             */
            poscover = posb <= p && pose >= q;

            /*
             * Adopt this headline if it's better than the last one, giving
             * highest priority to headlines including the cover, then to
             * headlines with more interesting words, then to headlines with
             * good stopping points.  (Since bestlen is initially -1, we will
             * certainly adopt the first headline.)
             */
            /* the bools are compared as ints */
            if (poscover as c_int) > (bestcover as c_int)
                || (poscover == bestcover && poslen > bestlen)
                || (poscover == bestcover
                    && poslen == bestlen
                    && !BADENDPOINT(prs, shortword, pose)
                    && BADENDPOINT(prs, shortword, beste))
            {
                bestb = posb;
                beste = pose;
                bestlen = poslen;
                bestcover = poscover;
            }
        }

        /*
         * If we found nothing acceptable, select min_words words starting at
         * the beginning.
         */
        if bestlen < 0 {
            curlen = 0;
            pose = -1;
            i = 0;
            while i < (*prs).curwords && curlen < min_words {
                if !NONWORDTOKEN(WTYPE(prs, i)) {
                    curlen += 1;
                }
                pose = i;
                i += 1;
            }
            bestb = 0;
            beste = pose;
        }
    } else {
        /* highlightall mode: headline is whole document */
        bestb = 0;
        beste = (*prs).curwords - 1;
    }

    mark_fragment(prs, highlightall, bestb, beste);
}

/*
 * Default parser's prsheadline function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prsd_headline(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(prsd_headline);
    let prs: *mut HeadlineParsedText = PG_GETARG_POINTER(fcinfo, 0) as *mut HeadlineParsedText;
    let prsoptions: *mut List = PG_GETARG_POINTER(fcinfo, 1) as *mut List;
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let locations: *mut List;

    /* default option values: */
    let mut min_words: c_int = 15;
    let mut max_words: c_int = 35;
    let mut shortword: c_int = 3;
    let mut max_fragments: c_int = 0;
    let mut highlightall: bool = false;
    let mut l: *mut ListCell;
    let startsellen: usize;
    let stopsellen: usize;
    let fragdelimlen: usize;

    /* Extract configuration option values */
    (*prs).startsel = null_mut();
    (*prs).stopsel = null_mut();
    (*prs).fragdelim = null_mut();
    foreach!(l, prsoptions, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;
        let val: *mut c_char = defGetString(defel);

        if pg_strcasecmp((*defel).defname, c"MaxWords".as_ptr()) == 0 {
            max_words = pg_strtoint32(val);
        } else if pg_strcasecmp((*defel).defname, c"MinWords".as_ptr()) == 0 {
            min_words = pg_strtoint32(val);
        } else if pg_strcasecmp((*defel).defname, c"ShortWord".as_ptr()) == 0 {
            shortword = pg_strtoint32(val);
        } else if pg_strcasecmp((*defel).defname, c"MaxFragments".as_ptr()) == 0 {
            max_fragments = pg_strtoint32(val);
        } else if pg_strcasecmp((*defel).defname, c"StartSel".as_ptr()) == 0 {
            (*prs).startsel = pstrdup(val);
        } else if pg_strcasecmp((*defel).defname, c"StopSel".as_ptr()) == 0 {
            (*prs).stopsel = pstrdup(val);
        } else if pg_strcasecmp((*defel).defname, c"FragmentDelimiter".as_ptr()) == 0 {
            (*prs).fragdelim = pstrdup(val);
        } else if pg_strcasecmp((*defel).defname, c"HighlightAll".as_ptr()) == 0 {
            highlightall = pg_strcasecmp(val, c"1".as_ptr()) == 0
                || pg_strcasecmp(val, c"on".as_ptr()) == 0
                || pg_strcasecmp(val, c"true".as_ptr()) == 0
                || pg_strcasecmp(val, c"t".as_ptr()) == 0
                || pg_strcasecmp(val, c"y".as_ptr()) == 0
                || pg_strcasecmp(val, c"yes".as_ptr()) == 0;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unrecognized headline parameter: \"%s\"", (*defel).defname)
            );
        }
    });

    /* in HighlightAll mode these parameters are ignored */
    if !highlightall {
        if min_words >= max_words {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("%s must be less than %s", c"MinWords", c"MaxWords")
            );
        }
        if min_words <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("%s must be positive", c"MinWords")
            );
        }
        if shortword < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("%s must be >= 0", c"ShortWord")
            );
        }
        if max_fragments < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("%s must be >= 0", c"MaxFragments")
            );
        }
    }

    /* Locate words and phrases matching the query */
    if (*query).size > 0 {
        /* uninitialized in the C */
        let mut ch: hlCheck = hlCheck {
            words: null_mut(),
            len: 0,
        };

        ch.words = (*prs).words;
        ch.len = (*prs).curwords;
        /* TS_EXEC_EMPTY is an int, converted to the uint32 parameter */
        locations = TS_execute_locations(
            GETQUERY(query),
            &raw mut ch as *mut c_void,
            TS_EXEC_EMPTY as uint32,
            Some(checkcondition_HL),
        );
    } else {
        locations = NIL; /* empty query matches nothing */
    }

    /* Apply appropriate headline selector */
    if max_fragments == 0 {
        mark_hl_words(
            prs,
            query,
            locations,
            highlightall,
            shortword,
            min_words,
            max_words,
        );
    } else {
        mark_hl_fragments(
            prs,
            query,
            locations,
            highlightall,
            shortword,
            min_words,
            max_words,
            max_fragments,
        );
    }

    /* Fill in default values for string options */
    if (*prs).startsel.is_null() {
        (*prs).startsel = pstrdup(c"<b>".as_ptr());
    }
    if (*prs).stopsel.is_null() {
        (*prs).stopsel = pstrdup(c"</b>".as_ptr());
    }
    if (*prs).fragdelim.is_null() {
        (*prs).fragdelim = pstrdup(c" ... ".as_ptr());
    }

    /* Caller will need these lengths, too */
    startsellen = strlen((*prs).startsel);
    stopsellen = strlen((*prs).stopsel);
    fragdelimlen = strlen((*prs).fragdelim);
    /* the int PG_INT16_MAX is converted to size_t */
    if startsellen > PG_INT16_MAX as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("value for \"%s\" is too long", c"StartSel")
        );
    }
    if stopsellen > PG_INT16_MAX as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("value for \"%s\" is too long", c"StopSel")
        );
    }
    if fragdelimlen > PG_INT16_MAX as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("value for \"%s\" is too long", c"FragmentDelimiter")
        );
    }
    /* the size_t lengths are converted to the int16 fields */
    (*prs).startsellen = startsellen as int16;
    (*prs).stopsellen = stopsellen as int16;
    (*prs).fragdelimlen = fragdelimlen as int16;

    PointerGetDatum(prs)
}
