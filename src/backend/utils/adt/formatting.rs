/*-------------------------------------------------------------------------
 * formatting.rs
 *
 * src/backend/utils/adt/formatting.rs
 *
 *
 *	 Portions Copyright (c) 1999-2026, PostgreSQL Global Development Group
 *
 *
 *	 TO_CHAR(); TO_TIMESTAMP(); TO_DATE(); TO_NUMBER();
 *
 *	 The PostgreSQL routines for a timestamp/int/float/numeric formatting,
 *	 inspired by the Oracle TO_CHAR() / TO_DATE() / TO_NUMBER() routines.
 *
 *
 *	 Cache & Memory:
 *	Routines use (itself) internal cache for format pictures.
 *
 *	The cache uses a static buffer and is persistent across transactions.  If
 *	the format-picture is bigger than the cache buffer, the parser is called
 *	always.
 *
 *	 NOTE for Number version:
 *	All in this version is implemented as keywords ( => not used
 *	suffixes), because a format picture is for *one* item (number)
 *	only. It not is as a timestamp version, where each keyword (can)
 *	has suffix.
 *
 *	 NOTE for Timestamp routines:
 *	In this module the POSIX 'struct tm' type is *not* used, but rather
 *	PgSQL type, which has tm_mon based on one (*non* zero) and
 *	year *not* based on 1900, but is used full year number.
 *	Module supports AD / BC / AM / PM.
 *
 *	Supported types for to_char():
 *
 *		Timestamp, Numeric, int4, int8, float4, float8
 *
 *	Supported types for reverse conversion:
 *
 *		Timestamp	- to_timestamp()
 *		Date		- to_date()
 *		Numeric		- to_number()
 *
 *
 *	Karel Zak
 *
 * TODO
 *	- better number building (formatting) / parsing, now it isn't
 *		  ideal code
 *	- use Assert()
 *	- add support for number spelling
 *	- add support for string to string formatting (we must be better
 *	  than Oracle :-),
 *		to_char('Hello', 'X X X X X') -> 'H e l l o'
 *
 * Ported from formatting.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{
    CStr, c_char, c_double, c_float, c_int, c_long, c_longlong, c_uchar, c_uint, c_void,
};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    DBL_DIG, ERANGE, FLT_DIG, INT_MAX, INT_MIN, abs, errno, fabs, isalpha, isdigit, isinf, isnan,
    isspace, memcpy, memset, pow, rint, sscanf, strcat, strchr, strcmp, strcpy, strlen, strncmp,
    strnlen, strtol,
};
use pg_sys::*;

pg_check_decl!(str_tolower(_, _, _));
pg_check_decl!(str_toupper(_, _, _));
pg_check_decl!(str_initcap(_, _, _));
pg_check_decl!(str_casefold(_, _, _));
pg_check_decl!(asc_tolower(_, _));
pg_check_decl!(asc_toupper(_, _));
pg_check_decl!(asc_initcap(_, _));
pg_check_decl!(timestamp_to_char(_));
pg_check_decl!(timestamptz_to_char(_));
pg_check_decl!(interval_to_char(_));
pg_check_decl!(to_timestamp(_));
pg_check_decl!(to_date(_));
pg_check_decl!(parse_datetime(_, _, _, _, _, _, _, _));
pg_check_decl!(datetime_format_has_tz(_));
pg_check_decl!(numeric_to_number(_));
pg_check_decl!(numeric_to_char(_));
pg_check_decl!(int4_to_char(_));
pg_check_decl!(int8_to_char(_));
pg_check_decl!(float4_to_char(_));
pg_check_decl!(float8_to_char(_));

/* #define DEBUG_elog_output	DEBUG3 */
#[cfg(DEBUG_TO_FROM_CHAR)]
const DEBUG_elog_output: c_int = DEBUG3 as c_int;

/*
 * Routines flags
 */
const DCH_FLAG: c_int = 0x1; /* DATE-TIME flag	*/
const NUM_FLAG: c_int = 0x2; /* NUMBER flag	*/
const STD_FLAG: c_int = 0x4; /* STANDARD flag	*/

/*
 * KeyWord Index (ascii from position 32 (' ') to 126 (~))
 */
const KeyWord_INDEX_SIZE: c_int = b'~' as c_int - b' ' as c_int;
/* #define KeyWord_INDEX_FILTER(_c)	((_c) <= ' ' || (_c) >= '~' ? 0 : 1) */
#[inline(always)]
fn KeyWord_INDEX_FILTER(_c: c_char) -> c_int {
    if _c as c_int <= b' ' as c_int || _c as c_int >= b'~' as c_int {
        0
    } else {
        1
    }
}

/*
 * Maximal length of one node
 */
const DCH_MAX_ITEM_SIZ: c_int = 12; /* max localized day name		*/
const NUM_MAX_ITEM_SIZ: c_int = 8; /* roman number (RN has 15 chars)	*/

const MAX_L10N_DATA: c_int = 80; /* max localized day or month name */

/*
 * Format parser structs
 */

type KeySuffixType = c_uint;
const SUFFTYPE_PREFIX: KeySuffixType = 1;
const SUFFTYPE_POSTFIX: KeySuffixType = 2;

#[repr(C)]
struct KeySuffix {
    name: *const c_char,  /* suffix string		*/
    len: usize,           /* suffix length		*/
    id: c_int,            /* used in node->suffix */
    type_: KeySuffixType, /* prefix / postfix		*/
}

/*
 * DCH_suff below is a static table of these.  A Rust static must be Sync,
 * which a struct holding a raw pointer is not by default; every name points
 * to a string literal (or is NULL) and nothing writes through it.
 */
unsafe impl Sync for KeySuffix {}

/*
 * FromCharDateMode
 *
 * This value is used to nominate one of several distinct (and mutually
 * exclusive) date conventions that a keyword can belong to.
 */
type FromCharDateMode = c_uint;
const FROM_CHAR_DATE_NONE: FromCharDateMode = 0; /* Value does not affect date mode. */
const FROM_CHAR_DATE_GREGORIAN: FromCharDateMode = 1; /* Gregorian (day, month, year) style date */
const FROM_CHAR_DATE_ISOWEEK: FromCharDateMode = 2; /* ISO 8601 week date */

#[repr(C)]
struct KeyWord {
    name: *const c_char,
    len: usize,
    id: c_int,
    is_digit: bool,
    date_mode: FromCharDateMode,
}

/* As for KeySuffix: the keyword tables are statics of string literals. */
unsafe impl Sync for KeyWord {}

type FormatNodeType = c_uint;
const NODE_TYPE_END: FormatNodeType = 1;
const NODE_TYPE_ACTION: FormatNodeType = 2;
const NODE_TYPE_CHAR: FormatNodeType = 3;
const NODE_TYPE_SEPARATOR: FormatNodeType = 4;
const NODE_TYPE_SPACE: FormatNodeType = 5;

#[repr(C)]
struct FormatNode {
    type_: FormatNodeType,
    character: [c_char; (MAX_MULTIBYTE_CHAR_LEN + 1) as usize], /* if type is CHAR */
    suffix: uint8,       /* keyword prefix/suffix code, if any
                          * (DCH_SUFFIX_*) */
    key: *const KeyWord, /* if type is ACTION */
}

/*
 * The C's tables of strings are arrays of pointers to string literals.  A
 * Rust static must be Sync, which an array of raw pointers is not by
 * default; each pointer here points to a string literal (or is NULL) and
 * nothing writes through it.  The wrapper is transparent, so a table has the
 * layout of the C array; `.0` is the array.
 */
#[repr(transparent)]
struct ConstNames<const N: usize>([*const c_char; N]);

unsafe impl<const N: usize> Sync for ConstNames<N> {}

/*
 * Full months
 */
static months_full: ConstNames<13> = ConstNames([
    c"January".as_ptr(),
    c"February".as_ptr(),
    c"March".as_ptr(),
    c"April".as_ptr(),
    c"May".as_ptr(),
    c"June".as_ptr(),
    c"July".as_ptr(),
    c"August".as_ptr(),
    c"September".as_ptr(),
    c"October".as_ptr(),
    c"November".as_ptr(),
    c"December".as_ptr(),
    null(),
]);

static days_short: ConstNames<8> = ConstNames([
    c"Sun".as_ptr(),
    c"Mon".as_ptr(),
    c"Tue".as_ptr(),
    c"Wed".as_ptr(),
    c"Thu".as_ptr(),
    c"Fri".as_ptr(),
    c"Sat".as_ptr(),
    null(),
]);

/*
 * AD / BC
 *
 *	There is no 0 AD.  Years go from 1 BC to 1 AD, so we make it
 *	positive and map year == -1 to year zero, and shift all negative
 *	years up one.  For interval years, we just return the year.
 */
/* #define ADJUST_YEAR(year, is_interval)	((is_interval) ? (year) : ((year) <= 0 ? -((year) - 1) : (year))) */
#[inline(always)]
fn ADJUST_YEAR(year: c_int, is_interval: bool) -> c_int {
    if is_interval {
        year
    } else {
        if year <= 0 {
            year.wrapping_sub(1).wrapping_neg()
        } else {
            year
        }
    }
}

const A_D_STR: &CStr = c"A.D.";
const a_d_STR: &CStr = c"a.d.";
const AD_STR: &CStr = c"AD";
const ad_STR: &CStr = c"ad";

const B_C_STR: &CStr = c"B.C.";
const b_c_STR: &CStr = c"b.c.";
const BC_STR: &CStr = c"BC";
const bc_STR: &CStr = c"bc";

/*
 * AD / BC strings for seq_search.
 *
 * These are given in two variants, a long form with periods and a standard
 * form without.
 *
 * The array is laid out such that matches for AD have an even index, and
 * matches for BC have an odd index.  So the boolean value for BC is given by
 * taking the array index of the match, modulo 2.
 */
static adbc_strings: ConstNames<5> = ConstNames([
    ad_STR.as_ptr(),
    bc_STR.as_ptr(),
    AD_STR.as_ptr(),
    BC_STR.as_ptr(),
    null(),
]);
static adbc_strings_long: ConstNames<5> = ConstNames([
    a_d_STR.as_ptr(),
    b_c_STR.as_ptr(),
    A_D_STR.as_ptr(),
    B_C_STR.as_ptr(),
    null(),
]);

/*
 * AM / PM
 */
const A_M_STR: &CStr = c"A.M.";
const a_m_STR: &CStr = c"a.m.";
const AM_STR: &CStr = c"AM";
const am_STR: &CStr = c"am";

const P_M_STR: &CStr = c"P.M.";
const p_m_STR: &CStr = c"p.m.";
const PM_STR: &CStr = c"PM";
const pm_STR: &CStr = c"pm";

/*
 * AM / PM strings for seq_search.
 *
 * These are given in two variants, a long form with periods and a standard
 * form without.
 *
 * The array is laid out such that matches for AM have an even index, and
 * matches for PM have an odd index.  So the boolean value for PM is given by
 * taking the array index of the match, modulo 2.
 */
static ampm_strings: ConstNames<5> = ConstNames([
    am_STR.as_ptr(),
    pm_STR.as_ptr(),
    AM_STR.as_ptr(),
    PM_STR.as_ptr(),
    null(),
]);
static ampm_strings_long: ConstNames<5> = ConstNames([
    a_m_STR.as_ptr(),
    p_m_STR.as_ptr(),
    A_M_STR.as_ptr(),
    P_M_STR.as_ptr(),
    null(),
]);

/*
 * Months in roman-numeral
 * (Must be in reverse order for seq_search (in FROM_CHAR), because
 *	'VIII' must have higher precedence than 'V')
 */
static rm_months_upper: ConstNames<13> = ConstNames([
    c"XII".as_ptr(),
    c"XI".as_ptr(),
    c"X".as_ptr(),
    c"IX".as_ptr(),
    c"VIII".as_ptr(),
    c"VII".as_ptr(),
    c"VI".as_ptr(),
    c"V".as_ptr(),
    c"IV".as_ptr(),
    c"III".as_ptr(),
    c"II".as_ptr(),
    c"I".as_ptr(),
    null(),
]);

static rm_months_lower: ConstNames<13> = ConstNames([
    c"xii".as_ptr(),
    c"xi".as_ptr(),
    c"x".as_ptr(),
    c"ix".as_ptr(),
    c"viii".as_ptr(),
    c"vii".as_ptr(),
    c"vi".as_ptr(),
    c"v".as_ptr(),
    c"iv".as_ptr(),
    c"iii".as_ptr(),
    c"ii".as_ptr(),
    c"i".as_ptr(),
    null(),
]);

/*
 * Roman numerals
 */
static rm1: ConstNames<10> = ConstNames([
    c"I".as_ptr(),
    c"II".as_ptr(),
    c"III".as_ptr(),
    c"IV".as_ptr(),
    c"V".as_ptr(),
    c"VI".as_ptr(),
    c"VII".as_ptr(),
    c"VIII".as_ptr(),
    c"IX".as_ptr(),
    null(),
]);
static rm10: ConstNames<10> = ConstNames([
    c"X".as_ptr(),
    c"XX".as_ptr(),
    c"XXX".as_ptr(),
    c"XL".as_ptr(),
    c"L".as_ptr(),
    c"LX".as_ptr(),
    c"LXX".as_ptr(),
    c"LXXX".as_ptr(),
    c"XC".as_ptr(),
    null(),
]);
static rm100: ConstNames<10> = ConstNames([
    c"C".as_ptr(),
    c"CC".as_ptr(),
    c"CCC".as_ptr(),
    c"CD".as_ptr(),
    c"D".as_ptr(),
    c"DC".as_ptr(),
    c"DCC".as_ptr(),
    c"DCCC".as_ptr(),
    c"CM".as_ptr(),
    null(),
]);

/*
 * MACRO: Check if the current and next characters form a valid subtraction
 * combination for roman numerals.
 */
/*
 * #define IS_VALID_SUB_COMB(curr, next) \
 *	(((curr) == 'I' && ((next) == 'V' || (next) == 'X')) || \
 *	 ((curr) == 'X' && ((next) == 'L' || (next) == 'C')) || \
 *	 ((curr) == 'C' && ((next) == 'D' || (next) == 'M')))
 */
#[inline(always)]
fn IS_VALID_SUB_COMB(curr: c_char, next: c_char) -> bool {
    (curr == b'I' as c_char && (next == b'V' as c_char || next == b'X' as c_char))
        || (curr == b'X' as c_char && (next == b'L' as c_char || next == b'C' as c_char))
        || (curr == b'C' as c_char && (next == b'D' as c_char || next == b'M' as c_char))
}

/*
 * MACRO: Roman numeral value, or 0 if character isn't a roman numeral.
 */
/*
 * #define ROMAN_VAL(r) \
 *	((r) == 'I' ? 1 : \
 *	 (r) == 'V' ? 5 : \
 *	 (r) == 'X' ? 10 : \
 *	 (r) == 'L' ? 50 : \
 *	 (r) == 'C' ? 100 : \
 *	 (r) == 'D' ? 500 : \
 *	 (r) == 'M' ? 1000 : 0)
 */
#[inline(always)]
fn ROMAN_VAL(r: c_char) -> c_int {
    if r == b'I' as c_char {
        1
    } else if r == b'V' as c_char {
        5
    } else if r == b'X' as c_char {
        10
    } else if r == b'L' as c_char {
        50
    } else if r == b'C' as c_char {
        100
    } else if r == b'D' as c_char {
        500
    } else if r == b'M' as c_char {
        1000
    } else {
        0
    }
}

/*
 * 'MMMDCCCLXXXVIII' (3888) is the longest valid roman numeral (15 characters).
 */
const MAX_ROMAN_LEN: c_int = 15;

/*
 * Ordinal postfixes
 */
static numTH: ConstNames<5> = ConstNames([
    c"ST".as_ptr(),
    c"ND".as_ptr(),
    c"RD".as_ptr(),
    c"TH".as_ptr(),
    null(),
]);
static numth: ConstNames<5> = ConstNames([
    c"st".as_ptr(),
    c"nd".as_ptr(),
    c"rd".as_ptr(),
    c"th".as_ptr(),
    null(),
]);

/*
 * Flags & Options:
 */
type TH_Case = c_uint;
const TH_UPPER: TH_Case = 1;
const TH_LOWER: TH_Case = 2;

/* The C enum has a negative member, so its type is int. */
type NUMDesc_lsign = c_int;
const NUM_LSIGN_PRE: NUMDesc_lsign = -1;
const NUM_LSIGN_POST: NUMDesc_lsign = 1;
const NUM_LSIGN_NONE: NUMDesc_lsign = 0;

/*
 * Number description struct
 */
#[repr(C)]
struct NUMDesc {
    pre: c_int,           /* (count) numbers before decimal */
    post: c_int,          /* (count) numbers after decimal */
    lsign: NUMDesc_lsign, /* want locales sign */
    flag: c_int,          /* number parameters (NUM_F_*) */
    pre_lsign_num: c_int, /* tmp value for lsign */
    multi: c_int,         /* multiplier for 'V' */
    zero_start: c_int,    /* position of first zero */
    zero_end: c_int,      /* position of last zero */
    need_locale: bool,    /* needs it locale */
}

/*
 * Flags for NUMBER version
 */
const NUM_F_DECIMAL: c_int = 1 << 1;
const NUM_F_LDECIMAL: c_int = 1 << 2;
const NUM_F_ZERO: c_int = 1 << 3;
const NUM_F_BLANK: c_int = 1 << 4;
const NUM_F_FILLMODE: c_int = 1 << 5;
const NUM_F_LSIGN: c_int = 1 << 6;
const NUM_F_BRACKET: c_int = 1 << 7;
const NUM_F_MINUS: c_int = 1 << 8;
const NUM_F_PLUS: c_int = 1 << 9;
const NUM_F_ROMAN: c_int = 1 << 10;
const NUM_F_MULTI: c_int = 1 << 11;
const NUM_F_PLUS_POST: c_int = 1 << 12;
const NUM_F_MINUS_POST: c_int = 1 << 13;
const NUM_F_EEEE: c_int = 1 << 14;

/*
 * Tests
 *
 * Each is the C's int-valued expression; callers test it against 0.
 */
/* #define IS_DECIMAL(_f)	((_f)->flag & NUM_F_DECIMAL) */
#[inline(always)]
unsafe fn IS_DECIMAL(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_DECIMAL
}
/* #define IS_LDECIMAL(_f) ((_f)->flag & NUM_F_LDECIMAL) */
#[inline(always)]
unsafe fn IS_LDECIMAL(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_LDECIMAL
}
/* #define IS_ZERO(_f) ((_f)->flag & NUM_F_ZERO) */
#[inline(always)]
unsafe fn IS_ZERO(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_ZERO
}
/* #define IS_BLANK(_f)	((_f)->flag & NUM_F_BLANK) */
#[inline(always)]
unsafe fn IS_BLANK(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_BLANK
}
/* #define IS_FILLMODE(_f) ((_f)->flag & NUM_F_FILLMODE) */
#[inline(always)]
unsafe fn IS_FILLMODE(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_FILLMODE
}
/* #define IS_BRACKET(_f)	((_f)->flag & NUM_F_BRACKET) */
#[inline(always)]
unsafe fn IS_BRACKET(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_BRACKET
}
/* #define IS_MINUS(_f)	((_f)->flag & NUM_F_MINUS) */
#[inline(always)]
unsafe fn IS_MINUS(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_MINUS
}
/* #define IS_LSIGN(_f)	((_f)->flag & NUM_F_LSIGN) */
#[inline(always)]
unsafe fn IS_LSIGN(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_LSIGN
}
/* #define IS_PLUS(_f) ((_f)->flag & NUM_F_PLUS) */
#[inline(always)]
unsafe fn IS_PLUS(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_PLUS
}
/* #define IS_ROMAN(_f)	((_f)->flag & NUM_F_ROMAN) */
#[inline(always)]
unsafe fn IS_ROMAN(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_ROMAN
}
/* #define IS_MULTI(_f)	((_f)->flag & NUM_F_MULTI) */
#[inline(always)]
unsafe fn IS_MULTI(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_MULTI
}
/* #define IS_EEEE(_f)		((_f)->flag & NUM_F_EEEE) */
#[inline(always)]
unsafe fn IS_EEEE(_f: *const NUMDesc) -> c_int {
    (*_f).flag & NUM_F_EEEE
}

/*
 * Format picture cache
 *
 * We will cache datetime format pictures up to DCH_CACHE_SIZE bytes long;
 * likewise number format pictures up to NUM_CACHE_SIZE bytes long.
 *
 * For simplicity, the cache entries are fixed-size, so they allow for the
 * worst case of a FormatNode for each byte in the picture string.
 *
 * The CACHE_SIZE constants are computed to make sizeof(DCHCacheEntry) and
 * sizeof(NUMCacheEntry) be powers of 2, or just less than that, so that
 * we don't waste too much space by palloc'ing them individually.  Be sure
 * to adjust those macros if you add fields to those structs.
 *
 * The max number of entries in each cache is DCH_CACHE_ENTRIES
 * resp. NUM_CACHE_ENTRIES.
 */
const DCH_CACHE_OVERHEAD: usize = MAXALIGN(size_of::<bool>() + size_of::<c_int>());
const NUM_CACHE_OVERHEAD: usize =
    MAXALIGN(size_of::<bool>() + size_of::<c_int>() + size_of::<NUMDesc>());

const DCH_CACHE_SIZE: usize =
    (2048 - DCH_CACHE_OVERHEAD) / (size_of::<FormatNode>() + size_of::<c_char>()) - 1;
const NUM_CACHE_SIZE: usize =
    (1024 - NUM_CACHE_OVERHEAD) / (size_of::<FormatNode>() + size_of::<c_char>()) - 1;

const DCH_CACHE_ENTRIES: c_int = 20;
const NUM_CACHE_ENTRIES: c_int = 20;

#[repr(C)]
struct DCHCacheEntry {
    format: [FormatNode; DCH_CACHE_SIZE + 1],
    str: [c_char; DCH_CACHE_SIZE + 1],
    std: bool,
    valid: bool,
    age: c_int,
}

#[repr(C)]
struct NUMCacheEntry {
    format: [FormatNode; NUM_CACHE_SIZE + 1],
    str: [c_char; NUM_CACHE_SIZE + 1],
    valid: bool,
    age: c_int,
    Num: NUMDesc,
}

/* global cache for date/time format pictures */
static mut DCHCache: [*mut DCHCacheEntry; DCH_CACHE_ENTRIES as usize] =
    [null_mut(); DCH_CACHE_ENTRIES as usize];
static mut n_DCHCache: c_int = 0; /* current number of entries */
static mut DCHCounter: c_int = 0; /* aging-event counter */

/* global cache for number format pictures */
static mut NUMCache: [*mut NUMCacheEntry; NUM_CACHE_ENTRIES as usize] =
    [null_mut(); NUM_CACHE_ENTRIES as usize];
static mut n_NUMCache: c_int = 0; /* current number of entries */
static mut NUMCounter: c_int = 0; /* aging-event counter */

/*
 * For char->date/time conversion
 */
#[repr(C)]
struct TmFromChar {
    mode: FromCharDateMode,
    hh: c_int,
    pm: c_int,
    mi: c_int,
    ss: c_int,
    ssss: c_int,
    d: c_int, /* stored as 1-7, Sunday = 1, 0 means missing */
    dd: c_int,
    ddd: c_int,
    mm: c_int,
    ms: c_int,
    year: c_int,
    bc: c_int,
    ww: c_int,
    w: c_int,
    cc: c_int,
    j: c_int,
    us: c_int,
    yysz: c_int,         /* is it YY or YYYY ? */
    clock_12_hour: bool, /* 12 or 24 hour clock? */
    tzsign: c_int,       /* +1, -1, or 0 if no TZH/TZM fields */
    tzh: c_int,
    tzm: c_int,
    ff: c_int,             /* fractional precision */
    has_tz: bool,          /* was there a TZ field? */
    gmtoffset: c_int,      /* GMT offset of fixed-offset zone abbrev */
    tzp: *mut pg_tz,       /* pg_tz for dynamic abbrev */
    abbrev: *const c_char, /* dynamic abbrev */
}

/* do_to_timestamp's timezone info output */
#[repr(C)]
struct fmt_tz {
    has_tz: bool,     /* was there any TZ/TZH/TZM field? */
    gmtoffset: c_int, /* GMT offset in seconds */
}

/*
 * Debug
 */
#[cfg(DEBUG_TO_FROM_CHAR)]
macro_rules! DEBUG_TMFC {
    ($X:expr) => {{
        let _X: *const TmFromChar = $X;
        elog!(
            DEBUG_elog_output,
            "TMFC:\nmode %d\nhh %d\npm %d\nmi %d\nss %d\nssss %d\nd %d\ndd %d\nddd %d\nmm %d\nms: %d\nyear %d\nbc %d\nww %d\nw %d\ncc %d\nj %d\nus: %d\nyysz: %d\nclock: %d",
            (*_X).mode as c_int,
            (*_X).hh,
            (*_X).pm,
            (*_X).mi,
            (*_X).ss,
            (*_X).ssss,
            (*_X).d,
            (*_X).dd,
            (*_X).ddd,
            (*_X).mm,
            (*_X).ms,
            (*_X).year,
            (*_X).bc,
            (*_X).ww,
            (*_X).w,
            (*_X).cc,
            (*_X).j,
            (*_X).us,
            (*_X).yysz,
            (*_X).clock_12_hour as c_int
        );
    }};
}
#[cfg(DEBUG_TO_FROM_CHAR)]
macro_rules! DEBUG_TM {
    ($X:expr) => {{
        let _X: *const pg_tm = $X;
        elog!(
            DEBUG_elog_output,
            "TM:\nsec %d\nyear %d\nmin %d\nwday %d\nhour %d\nyday %d\nmday %d\nnisdst %d\nmon %d\n",
            (*_X).tm_sec,
            (*_X).tm_year,
            (*_X).tm_min,
            (*_X).tm_wday,
            (*_X).tm_hour,
            (*_X).tm_yday,
            (*_X).tm_mday,
            (*_X).tm_isdst,
            (*_X).tm_mon
        );
    }};
}
#[cfg(not(DEBUG_TO_FROM_CHAR))]
macro_rules! DEBUG_TMFC {
    ($X:expr) => {};
}
#[cfg(not(DEBUG_TO_FROM_CHAR))]
macro_rules! DEBUG_TM {
    ($X:expr) => {};
}

/*
 * Datetime to char conversion
 *
 * To support intervals as well as timestamps, we use a custom "tm" struct
 * that is almost like struct pg_tm, but has a 64-bit tm_hour field.
 * We omit the tm_isdst and tm_zone fields, which are not used here.
 */
#[repr(C)]
struct fmt_tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: int64,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_gmtoff: c_long,
}

#[repr(C)]
struct TmToChar {
    tm: fmt_tm,         /* almost the classic 'tm' struct */
    fsec: fsec_t,       /* fractional seconds */
    tzn: *const c_char, /* timezone */
}

/* #define tmtcTm(_X)	(&(_X)->tm) */
#[inline(always)]
unsafe fn tmtcTm(_X: *mut TmToChar) -> *mut fmt_tm {
    &raw mut (*_X).tm
}
/* #define tmtcTzn(_X) ((_X)->tzn); an lvalue, so a pointer to the field */
#[inline(always)]
unsafe fn tmtcTzn(_X: *mut TmToChar) -> *mut *const c_char {
    &raw mut (*_X).tzn
}
/* #define tmtcFsec(_X)	((_X)->fsec); an lvalue, so a pointer to the field */
#[inline(always)]
unsafe fn tmtcFsec(_X: *mut TmToChar) -> *mut fsec_t {
    &raw mut (*_X).fsec
}

/* Note: this is used to copy pg_tm to fmt_tm, so not quite a bitwise copy */
/*
 * #define COPY_tm(_DST, _SRC) \
 * do {	\
 *	(_DST)->tm_sec = (_SRC)->tm_sec; \
 *	(_DST)->tm_min = (_SRC)->tm_min; \
 *	(_DST)->tm_hour = (_SRC)->tm_hour; \
 *	(_DST)->tm_mday = (_SRC)->tm_mday; \
 *	(_DST)->tm_mon = (_SRC)->tm_mon; \
 *	(_DST)->tm_year = (_SRC)->tm_year; \
 *	(_DST)->tm_wday = (_SRC)->tm_wday; \
 *	(_DST)->tm_yday = (_SRC)->tm_yday; \
 *	(_DST)->tm_gmtoff = (_SRC)->tm_gmtoff; \
 * } while(0)
 */
#[inline(always)]
unsafe fn COPY_tm(_DST: *mut fmt_tm, _SRC: *const pg_tm) {
    (*_DST).tm_sec = (*_SRC).tm_sec;
    (*_DST).tm_min = (*_SRC).tm_min;
    (*_DST).tm_hour = (*_SRC).tm_hour as int64;
    (*_DST).tm_mday = (*_SRC).tm_mday;
    (*_DST).tm_mon = (*_SRC).tm_mon;
    (*_DST).tm_year = (*_SRC).tm_year;
    (*_DST).tm_wday = (*_SRC).tm_wday;
    (*_DST).tm_yday = (*_SRC).tm_yday;
    (*_DST).tm_gmtoff = (*_SRC).tm_gmtoff as c_long;
}

/*
 * ZERO_tm is applied to both struct pg_tm and struct fmt_tm; this trait
 * gives it the two fields it sets in either.
 */
trait ZeroTm {
    unsafe fn tm_mday(p: *mut Self) -> *mut c_int;
    unsafe fn tm_mon(p: *mut Self) -> *mut c_int;
}

impl ZeroTm for pg_tm {
    unsafe fn tm_mday(p: *mut Self) -> *mut c_int {
        &raw mut (*p).tm_mday
    }
    unsafe fn tm_mon(p: *mut Self) -> *mut c_int {
        &raw mut (*p).tm_mon
    }
}

impl ZeroTm for fmt_tm {
    unsafe fn tm_mday(p: *mut Self) -> *mut c_int {
        &raw mut (*p).tm_mday
    }
    unsafe fn tm_mon(p: *mut Self) -> *mut c_int {
        &raw mut (*p).tm_mon
    }
}

/* Caution: this is used to zero both pg_tm and fmt_tm structs */
/*
 * #define ZERO_tm(_X) \
 * do {	\
 *	memset(_X, 0, sizeof(*(_X))); \
 *	(_X)->tm_mday = (_X)->tm_mon = 1; \
 * } while(0)
 */
#[inline(always)]
unsafe fn ZERO_tm<T: ZeroTm>(_X: *mut T) {
    memset(_X as *mut c_void, 0, size_of::<T>());
    *T::tm_mon(_X) = 1;
    *T::tm_mday(_X) = *T::tm_mon(_X);
}

/*
 * #define ZERO_tmtc(_X) \
 * do { \
 *	ZERO_tm( tmtcTm(_X) ); \
 *	tmtcFsec(_X) = 0; \
 *	tmtcTzn(_X) = NULL; \
 * } while(0)
 */
#[inline(always)]
unsafe fn ZERO_tmtc(_X: *mut TmToChar) {
    ZERO_tm(tmtcTm(_X));
    *tmtcFsec(_X) = 0;
    *tmtcTzn(_X) = null();
}

/*
 *	to_char(time) appears to to_char() as an interval, so this check
 *	is really for interval and time data types.
 *
 * The C macro reads the caller's is_interval; here it is passed in.  It is a
 * macro so that the error reports the calling function's name.
 */
macro_rules! INVALID_FOR_INTERVAL {
    ($is_interval:expr) => {
        if $is_interval {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!("invalid format specification for an interval value"),
                errhint!("Intervals are not tied to specific calendar dates.")
            );
        }
    };
}

/*****************************************************************************
 *			KeyWord definitions
 *****************************************************************************/

/*
 * Suffixes (FormatNode.suffix is an OR of these codes)
 */
const DCH_SUFFIX_FM: c_int = 0x01;
const DCH_SUFFIX_TH: c_int = 0x02;
const DCH_SUFFIX_th: c_int = 0x04;
const DCH_SUFFIX_SP: c_int = 0x08;
const DCH_SUFFIX_TM: c_int = 0x10;

/*
 * Suffix tests
 */
#[inline]
fn IS_SUFFIX_TH(_s: uint8) -> bool {
    (_s as c_int & DCH_SUFFIX_TH) != 0
}

#[inline]
fn IS_SUFFIX_th(_s: uint8) -> bool {
    (_s as c_int & DCH_SUFFIX_th) != 0
}

#[inline]
fn IS_SUFFIX_THth(_s: uint8) -> bool {
    IS_SUFFIX_TH(_s) || IS_SUFFIX_th(_s)
}

#[inline]
fn SUFFIX_TH_TYPE(_s: uint8) -> TH_Case {
    if (_s as c_int & DCH_SUFFIX_TH) != 0 {
        TH_UPPER
    } else {
        TH_LOWER
    }
}

/* Oracle toggles FM behavior, we don't; see docs. */
#[inline]
fn IS_SUFFIX_FM(_s: uint8) -> bool {
    (_s as c_int & DCH_SUFFIX_FM) != 0
}

#[inline]
fn IS_SUFFIX_TM(_s: uint8) -> bool {
    (_s as c_int & DCH_SUFFIX_TM) != 0
}

/*
 * Suffixes definition for DATE-TIME TO/FROM CHAR
 */
const TM_SUFFIX_LEN: c_int = 2;

/* One entry of DCH_suff: the C's {name, len, id, type} initializer. */
const fn suff(name: &CStr, len: usize, id: c_int, type_: KeySuffixType) -> KeySuffix {
    KeySuffix {
        name: name.as_ptr(),
        len,
        id,
        type_,
    }
}

static DCH_suff: [KeySuffix; 8] = [
    suff(c"FM", 2, DCH_SUFFIX_FM, SUFFTYPE_PREFIX),
    suff(c"fm", 2, DCH_SUFFIX_FM, SUFFTYPE_PREFIX),
    suff(
        c"TM",
        TM_SUFFIX_LEN as usize,
        DCH_SUFFIX_TM,
        SUFFTYPE_PREFIX,
    ),
    suff(c"tm", 2, DCH_SUFFIX_TM, SUFFTYPE_PREFIX),
    suff(c"TH", 2, DCH_SUFFIX_TH, SUFFTYPE_POSTFIX),
    suff(c"th", 2, DCH_SUFFIX_th, SUFFTYPE_POSTFIX),
    suff(c"SP", 2, DCH_SUFFIX_SP, SUFFTYPE_POSTFIX),
    /* last */
    KeySuffix {
        name: null(),
        len: 0,
        id: 0,
        type_: 0,
    },
];

/*
 * Format-pictures (KeyWord).
 *
 * The KeyWord field; alphabetic sorted, *BUT* strings alike is sorted
 *		  complicated -to-> easy:
 *
 *	(example: "DDD","DD","Day","D" )
 *
 * (this specific sort needs the algorithm for sequential search for strings,
 * which not has exact end; -> How keyword is in "HH12blabla" ? - "HH"
 * or "HH12"? You must first try "HH12", because "HH" is in string, but
 * it is not good.
 *
 * (!)
 *	 - Position for the keyword is similar as position in the enum DCH/NUM_poz.
 * (!)
 *
 * For fast search is used the 'int index[]', index is ascii table from position
 * 32 (' ') to 126 (~), in this index is DCH_ / NUM_ enums for each ASCII
 * position or -1 if char is not used in the KeyWord. Search example for
 * string "MM":
 *	1)	see in index to index['M' - 32],
 *	2)	take keywords position (enum DCH_MI) from index
 *	3)	run sequential search in keywords[] from this position
 */

/*
 * DCH_poz and NUM_poz: the C uses only the enumeration constants, which have
 * type int in C, and never the enum types themselves; so the constants are
 * c_int here.
 */
type DCH_poz = c_int;
const DCH_A_D: DCH_poz = 0;
const DCH_A_M: DCH_poz = 1;
const DCH_AD: DCH_poz = 2;
const DCH_AM: DCH_poz = 3;
const DCH_B_C: DCH_poz = 4;
const DCH_BC: DCH_poz = 5;
const DCH_CC: DCH_poz = 6;
const DCH_DAY: DCH_poz = 7;
const DCH_DDD: DCH_poz = 8;
const DCH_DD: DCH_poz = 9;
const DCH_DY: DCH_poz = 10;
const DCH_Day: DCH_poz = 11;
const DCH_Dy: DCH_poz = 12;
const DCH_D: DCH_poz = 13;
const DCH_FF1: DCH_poz = 14; /* FFn codes must be consecutive */
const DCH_FF2: DCH_poz = 15;
const DCH_FF3: DCH_poz = 16;
const DCH_FF4: DCH_poz = 17;
const DCH_FF5: DCH_poz = 18;
const DCH_FF6: DCH_poz = 19;
const DCH_FX: DCH_poz = 20; /* global suffix */
const DCH_HH24: DCH_poz = 21;
const DCH_HH12: DCH_poz = 22;
const DCH_HH: DCH_poz = 23;
const DCH_IDDD: DCH_poz = 24;
const DCH_ID: DCH_poz = 25;
const DCH_IW: DCH_poz = 26;
const DCH_IYYY: DCH_poz = 27;
const DCH_IYY: DCH_poz = 28;
const DCH_IY: DCH_poz = 29;
const DCH_I: DCH_poz = 30;
const DCH_J: DCH_poz = 31;
const DCH_MI: DCH_poz = 32;
const DCH_MM: DCH_poz = 33;
const DCH_MONTH: DCH_poz = 34;
const DCH_MON: DCH_poz = 35;
const DCH_MS: DCH_poz = 36;
const DCH_Month: DCH_poz = 37;
const DCH_Mon: DCH_poz = 38;
const DCH_OF: DCH_poz = 39;
const DCH_P_M: DCH_poz = 40;
const DCH_PM: DCH_poz = 41;
const DCH_Q: DCH_poz = 42;
const DCH_RM: DCH_poz = 43;
const DCH_SSSSS: DCH_poz = 44;
const DCH_SSSS: DCH_poz = 45;
const DCH_SS: DCH_poz = 46;
const DCH_TZH: DCH_poz = 47;
const DCH_TZM: DCH_poz = 48;
const DCH_TZ: DCH_poz = 49;
const DCH_US: DCH_poz = 50;
const DCH_WW: DCH_poz = 51;
const DCH_W: DCH_poz = 52;
const DCH_Y_YYY: DCH_poz = 53;
const DCH_YYYY: DCH_poz = 54;
const DCH_YYY: DCH_poz = 55;
const DCH_YY: DCH_poz = 56;
const DCH_Y: DCH_poz = 57;
const DCH_a_d: DCH_poz = 58;
const DCH_a_m: DCH_poz = 59;
const DCH_ad: DCH_poz = 60;
const DCH_am: DCH_poz = 61;
const DCH_b_c: DCH_poz = 62;
const DCH_bc: DCH_poz = 63;
const DCH_cc: DCH_poz = 64;
const DCH_day: DCH_poz = 65;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ddd: DCH_poz = 66;
#[allow(dead_code)] /* never used, as in the C */
const DCH_dd: DCH_poz = 67;
const DCH_dy: DCH_poz = 68;
#[allow(dead_code)] /* never used, as in the C */
const DCH_d: DCH_poz = 69;
const DCH_ff1: DCH_poz = 70;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ff2: DCH_poz = 71;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ff3: DCH_poz = 72;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ff4: DCH_poz = 73;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ff5: DCH_poz = 74;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ff6: DCH_poz = 75;
#[allow(dead_code)] /* never used, as in the C */
const DCH_fx: DCH_poz = 76;
const DCH_hh24: DCH_poz = 77;
#[allow(dead_code)] /* never used, as in the C */
const DCH_hh12: DCH_poz = 78;
#[allow(dead_code)] /* never used, as in the C */
const DCH_hh: DCH_poz = 79;
const DCH_iddd: DCH_poz = 80;
#[allow(dead_code)] /* never used, as in the C */
const DCH_id: DCH_poz = 81;
#[allow(dead_code)] /* never used, as in the C */
const DCH_iw: DCH_poz = 82;
#[allow(dead_code)] /* never used, as in the C */
const DCH_iyyy: DCH_poz = 83;
#[allow(dead_code)] /* never used, as in the C */
const DCH_iyy: DCH_poz = 84;
#[allow(dead_code)] /* never used, as in the C */
const DCH_iy: DCH_poz = 85;
#[allow(dead_code)] /* never used, as in the C */
const DCH_i: DCH_poz = 86;
const DCH_j: DCH_poz = 87;
const DCH_mi: DCH_poz = 88;
#[allow(dead_code)] /* never used, as in the C */
const DCH_mm: DCH_poz = 89;
const DCH_month: DCH_poz = 90;
const DCH_mon: DCH_poz = 91;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ms: DCH_poz = 92;
const DCH_of: DCH_poz = 93;
const DCH_p_m: DCH_poz = 94;
const DCH_pm: DCH_poz = 95;
const DCH_q: DCH_poz = 96;
const DCH_rm: DCH_poz = 97;
const DCH_sssss: DCH_poz = 98;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ssss: DCH_poz = 99;
#[allow(dead_code)] /* never used, as in the C */
const DCH_ss: DCH_poz = 100;
const DCH_tzh: DCH_poz = 101;
#[allow(dead_code)] /* never used, as in the C */
const DCH_tzm: DCH_poz = 102;
const DCH_tz: DCH_poz = 103;
const DCH_us: DCH_poz = 104;
const DCH_ww: DCH_poz = 105;
#[allow(dead_code)] /* never used, as in the C */
const DCH_w: DCH_poz = 106;
const DCH_y_yyy: DCH_poz = 107;
#[allow(dead_code)] /* never used, as in the C */
const DCH_yyyy: DCH_poz = 108;
#[allow(dead_code)] /* never used, as in the C */
const DCH_yyy: DCH_poz = 109;
#[allow(dead_code)] /* never used, as in the C */
const DCH_yy: DCH_poz = 110;
#[allow(dead_code)] /* never used, as in the C */
const DCH_y: DCH_poz = 111;

/* last */
const _DCH_last_: DCH_poz = 112;

type NUM_poz = c_int;
const NUM_COMMA: NUM_poz = 0;
const NUM_DEC: NUM_poz = 1;
const NUM_0: NUM_poz = 2;
const NUM_9: NUM_poz = 3;
const NUM_B: NUM_poz = 4;
const NUM_C: NUM_poz = 5;
const NUM_D: NUM_poz = 6;
const NUM_E: NUM_poz = 7;
const NUM_FM: NUM_poz = 8;
const NUM_G: NUM_poz = 9;
const NUM_L: NUM_poz = 10;
const NUM_MI: NUM_poz = 11;
const NUM_PL: NUM_poz = 12;
const NUM_PR: NUM_poz = 13;
const NUM_RN: NUM_poz = 14;
const NUM_SG: NUM_poz = 15;
const NUM_SP: NUM_poz = 16;
const NUM_S: NUM_poz = 17;
const NUM_TH: NUM_poz = 18;
const NUM_V: NUM_poz = 19;
const NUM_b: NUM_poz = 20;
const NUM_c: NUM_poz = 21;
const NUM_d: NUM_poz = 22;
const NUM_e: NUM_poz = 23;
const NUM_fm: NUM_poz = 24;
const NUM_g: NUM_poz = 25;
const NUM_l: NUM_poz = 26;
const NUM_mi: NUM_poz = 27;
const NUM_pl: NUM_poz = 28;
#[allow(dead_code)] /* never used, as in the C */
const NUM_pr: NUM_poz = 29;
const NUM_rn: NUM_poz = 30;
const NUM_sg: NUM_poz = 31;
#[allow(dead_code)] /* never used, as in the C */
const NUM_sp: NUM_poz = 32;
#[allow(dead_code)] /* never used, as in the C */
const NUM_s: NUM_poz = 33;
const NUM_th: NUM_poz = 34;
const NUM_v: NUM_poz = 35;

/* last */
const _NUM_last_: NUM_poz = 36;

/* One entry of DCH_keywords: the C's {name, len, id, is_digit, date_mode}. */
const fn kw(
    name: &CStr,
    len: usize,
    id: c_int,
    is_digit: bool,
    date_mode: FromCharDateMode,
) -> KeyWord {
    KeyWord {
        name: name.as_ptr(),
        len,
        id,
        is_digit,
        date_mode,
    }
}

/*
 * One entry of NUM_keywords: the C's {name, len, id}, whose omitted
 * is_digit and date_mode are zero.
 */
const fn kw3(name: &CStr, len: usize, id: c_int) -> KeyWord {
    KeyWord {
        name: name.as_ptr(),
        len,
        id,
        is_digit: false,
        date_mode: 0,
    }
}

/* The terminator of both keyword tables: {NULL, 0, 0, 0, 0} */
const KW_LAST: KeyWord = KeyWord {
    name: null(),
    len: 0,
    id: 0,
    is_digit: false,
    date_mode: 0,
};

/*
 * KeyWords for DATE-TIME version
 */
static DCH_keywords: [KeyWord; 113] = [
    /*	name, len, id, is_digit, date_mode */
    kw(c"A.D.", 4, DCH_A_D, false, FROM_CHAR_DATE_NONE), /* A */
    kw(c"A.M.", 4, DCH_A_M, false, FROM_CHAR_DATE_NONE),
    kw(c"AD", 2, DCH_AD, false, FROM_CHAR_DATE_NONE),
    kw(c"AM", 2, DCH_AM, false, FROM_CHAR_DATE_NONE),
    kw(c"B.C.", 4, DCH_B_C, false, FROM_CHAR_DATE_NONE), /* B */
    kw(c"BC", 2, DCH_BC, false, FROM_CHAR_DATE_NONE),
    kw(c"CC", 2, DCH_CC, true, FROM_CHAR_DATE_NONE), /* C */
    kw(c"DAY", 3, DCH_DAY, false, FROM_CHAR_DATE_NONE), /* D */
    kw(c"DDD", 3, DCH_DDD, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"DD", 2, DCH_DD, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"DY", 2, DCH_DY, false, FROM_CHAR_DATE_NONE),
    kw(c"Day", 3, DCH_Day, false, FROM_CHAR_DATE_NONE),
    kw(c"Dy", 2, DCH_Dy, false, FROM_CHAR_DATE_NONE),
    kw(c"D", 1, DCH_D, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"FF1", 3, DCH_FF1, true, FROM_CHAR_DATE_NONE), /* F */
    kw(c"FF2", 3, DCH_FF2, true, FROM_CHAR_DATE_NONE),
    kw(c"FF3", 3, DCH_FF3, true, FROM_CHAR_DATE_NONE),
    kw(c"FF4", 3, DCH_FF4, true, FROM_CHAR_DATE_NONE),
    kw(c"FF5", 3, DCH_FF5, true, FROM_CHAR_DATE_NONE),
    kw(c"FF6", 3, DCH_FF6, true, FROM_CHAR_DATE_NONE),
    kw(c"FX", 2, DCH_FX, false, FROM_CHAR_DATE_NONE),
    kw(c"HH24", 4, DCH_HH24, true, FROM_CHAR_DATE_NONE), /* H */
    kw(c"HH12", 4, DCH_HH12, true, FROM_CHAR_DATE_NONE),
    kw(c"HH", 2, DCH_HH, true, FROM_CHAR_DATE_NONE),
    kw(c"IDDD", 4, DCH_IDDD, true, FROM_CHAR_DATE_ISOWEEK), /* I */
    kw(c"ID", 2, DCH_ID, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"IW", 2, DCH_IW, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"IYYY", 4, DCH_IYYY, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"IYY", 3, DCH_IYY, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"IY", 2, DCH_IY, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"I", 1, DCH_I, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"J", 1, DCH_J, true, FROM_CHAR_DATE_NONE), /* J */
    kw(c"MI", 2, DCH_MI, true, FROM_CHAR_DATE_NONE), /* M */
    kw(c"MM", 2, DCH_MM, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"MONTH", 5, DCH_MONTH, false, FROM_CHAR_DATE_GREGORIAN),
    kw(c"MON", 3, DCH_MON, false, FROM_CHAR_DATE_GREGORIAN),
    kw(c"MS", 2, DCH_MS, true, FROM_CHAR_DATE_NONE),
    kw(c"Month", 5, DCH_Month, false, FROM_CHAR_DATE_GREGORIAN),
    kw(c"Mon", 3, DCH_Mon, false, FROM_CHAR_DATE_GREGORIAN),
    kw(c"OF", 2, DCH_OF, false, FROM_CHAR_DATE_NONE), /* O */
    kw(c"P.M.", 4, DCH_P_M, false, FROM_CHAR_DATE_NONE), /* P */
    kw(c"PM", 2, DCH_PM, false, FROM_CHAR_DATE_NONE),
    kw(c"Q", 1, DCH_Q, true, FROM_CHAR_DATE_NONE), /* Q */
    kw(c"RM", 2, DCH_RM, false, FROM_CHAR_DATE_GREGORIAN), /* R */
    kw(c"SSSSS", 5, DCH_SSSS, true, FROM_CHAR_DATE_NONE), /* S */
    kw(c"SSSS", 4, DCH_SSSS, true, FROM_CHAR_DATE_NONE),
    kw(c"SS", 2, DCH_SS, true, FROM_CHAR_DATE_NONE),
    kw(c"TZH", 3, DCH_TZH, false, FROM_CHAR_DATE_NONE), /* T */
    kw(c"TZM", 3, DCH_TZM, true, FROM_CHAR_DATE_NONE),
    kw(c"TZ", 2, DCH_TZ, false, FROM_CHAR_DATE_NONE),
    kw(c"US", 2, DCH_US, true, FROM_CHAR_DATE_NONE), /* U */
    kw(c"WW", 2, DCH_WW, true, FROM_CHAR_DATE_GREGORIAN), /* W */
    kw(c"W", 1, DCH_W, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"Y,YYY", 5, DCH_Y_YYY, true, FROM_CHAR_DATE_GREGORIAN), /* Y */
    kw(c"YYYY", 4, DCH_YYYY, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"YYY", 3, DCH_YYY, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"YY", 2, DCH_YY, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"Y", 1, DCH_Y, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"a.d.", 4, DCH_a_d, false, FROM_CHAR_DATE_NONE), /* a */
    kw(c"a.m.", 4, DCH_a_m, false, FROM_CHAR_DATE_NONE),
    kw(c"ad", 2, DCH_ad, false, FROM_CHAR_DATE_NONE),
    kw(c"am", 2, DCH_am, false, FROM_CHAR_DATE_NONE),
    kw(c"b.c.", 4, DCH_b_c, false, FROM_CHAR_DATE_NONE), /* b */
    kw(c"bc", 2, DCH_bc, false, FROM_CHAR_DATE_NONE),
    kw(c"cc", 2, DCH_CC, true, FROM_CHAR_DATE_NONE), /* c */
    kw(c"day", 3, DCH_day, false, FROM_CHAR_DATE_NONE), /* d */
    kw(c"ddd", 3, DCH_DDD, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"dd", 2, DCH_DD, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"dy", 2, DCH_dy, false, FROM_CHAR_DATE_NONE),
    kw(c"d", 1, DCH_D, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"ff1", 3, DCH_FF1, true, FROM_CHAR_DATE_NONE), /* f */
    kw(c"ff2", 3, DCH_FF2, true, FROM_CHAR_DATE_NONE),
    kw(c"ff3", 3, DCH_FF3, true, FROM_CHAR_DATE_NONE),
    kw(c"ff4", 3, DCH_FF4, true, FROM_CHAR_DATE_NONE),
    kw(c"ff5", 3, DCH_FF5, true, FROM_CHAR_DATE_NONE),
    kw(c"ff6", 3, DCH_FF6, true, FROM_CHAR_DATE_NONE),
    kw(c"fx", 2, DCH_FX, false, FROM_CHAR_DATE_NONE),
    kw(c"hh24", 4, DCH_HH24, true, FROM_CHAR_DATE_NONE), /* h */
    kw(c"hh12", 4, DCH_HH12, true, FROM_CHAR_DATE_NONE),
    kw(c"hh", 2, DCH_HH, true, FROM_CHAR_DATE_NONE),
    kw(c"iddd", 4, DCH_IDDD, true, FROM_CHAR_DATE_ISOWEEK), /* i */
    kw(c"id", 2, DCH_ID, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"iw", 2, DCH_IW, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"iyyy", 4, DCH_IYYY, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"iyy", 3, DCH_IYY, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"iy", 2, DCH_IY, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"i", 1, DCH_I, true, FROM_CHAR_DATE_ISOWEEK),
    kw(c"j", 1, DCH_J, true, FROM_CHAR_DATE_NONE), /* j */
    kw(c"mi", 2, DCH_MI, true, FROM_CHAR_DATE_NONE), /* m */
    kw(c"mm", 2, DCH_MM, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"month", 5, DCH_month, false, FROM_CHAR_DATE_GREGORIAN),
    kw(c"mon", 3, DCH_mon, false, FROM_CHAR_DATE_GREGORIAN),
    kw(c"ms", 2, DCH_MS, true, FROM_CHAR_DATE_NONE),
    kw(c"of", 2, DCH_OF, false, FROM_CHAR_DATE_NONE), /* o */
    kw(c"p.m.", 4, DCH_p_m, false, FROM_CHAR_DATE_NONE), /* p */
    kw(c"pm", 2, DCH_pm, false, FROM_CHAR_DATE_NONE),
    kw(c"q", 1, DCH_Q, true, FROM_CHAR_DATE_NONE), /* q */
    kw(c"rm", 2, DCH_rm, false, FROM_CHAR_DATE_GREGORIAN), /* r */
    kw(c"sssss", 5, DCH_SSSS, true, FROM_CHAR_DATE_NONE), /* s */
    kw(c"ssss", 4, DCH_SSSS, true, FROM_CHAR_DATE_NONE),
    kw(c"ss", 2, DCH_SS, true, FROM_CHAR_DATE_NONE),
    kw(c"tzh", 3, DCH_TZH, false, FROM_CHAR_DATE_NONE), /* t */
    kw(c"tzm", 3, DCH_TZM, true, FROM_CHAR_DATE_NONE),
    kw(c"tz", 2, DCH_tz, false, FROM_CHAR_DATE_NONE),
    kw(c"us", 2, DCH_US, true, FROM_CHAR_DATE_NONE), /* u */
    kw(c"ww", 2, DCH_WW, true, FROM_CHAR_DATE_GREGORIAN), /* w */
    kw(c"w", 1, DCH_W, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"y,yyy", 5, DCH_Y_YYY, true, FROM_CHAR_DATE_GREGORIAN), /* y */
    kw(c"yyyy", 4, DCH_YYYY, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"yyy", 3, DCH_YYY, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"yy", 2, DCH_YY, true, FROM_CHAR_DATE_GREGORIAN),
    kw(c"y", 1, DCH_Y, true, FROM_CHAR_DATE_GREGORIAN),
    /* last */
    KW_LAST,
];

/*
 * KeyWords for NUMBER version
 *
 * The is_digit and date_mode fields are not relevant here.
 */
static NUM_keywords: [KeyWord; 37] = [
    /*	name, len, id			is in Index */
    kw3(c",", 1, NUM_COMMA), /* , */
    kw3(c".", 1, NUM_DEC),   /* . */
    kw3(c"0", 1, NUM_0),     /* 0 */
    kw3(c"9", 1, NUM_9),     /* 9 */
    kw3(c"B", 1, NUM_B),     /* B */
    kw3(c"C", 1, NUM_C),     /* C */
    kw3(c"D", 1, NUM_D),     /* D */
    kw3(c"EEEE", 4, NUM_E),  /* E */
    kw3(c"FM", 2, NUM_FM),   /* F */
    kw3(c"G", 1, NUM_G),     /* G */
    kw3(c"L", 1, NUM_L),     /* L */
    kw3(c"MI", 2, NUM_MI),   /* M */
    kw3(c"PL", 2, NUM_PL),   /* P */
    kw3(c"PR", 2, NUM_PR),
    kw3(c"RN", 2, NUM_RN), /* R */
    kw3(c"SG", 2, NUM_SG), /* S */
    kw3(c"SP", 2, NUM_SP),
    kw3(c"S", 1, NUM_S),
    kw3(c"TH", 2, NUM_TH),  /* T */
    kw3(c"V", 1, NUM_V),    /* V */
    kw3(c"b", 1, NUM_B),    /* b */
    kw3(c"c", 1, NUM_C),    /* c */
    kw3(c"d", 1, NUM_D),    /* d */
    kw3(c"eeee", 4, NUM_E), /* e */
    kw3(c"fm", 2, NUM_FM),  /* f */
    kw3(c"g", 1, NUM_G),    /* g */
    kw3(c"l", 1, NUM_L),    /* l */
    kw3(c"mi", 2, NUM_MI),  /* m */
    kw3(c"pl", 2, NUM_PL),  /* p */
    kw3(c"pr", 2, NUM_PR),
    kw3(c"rn", 2, NUM_rn), /* r */
    kw3(c"sg", 2, NUM_SG), /* s */
    kw3(c"sp", 2, NUM_SP),
    kw3(c"s", 1, NUM_S),
    kw3(c"th", 2, NUM_th), /* t */
    kw3(c"v", 1, NUM_V),   /* v */
    /* last */
    KW_LAST,
];

/*
 * KeyWords index for DATE-TIME version
 */
#[rustfmt::skip]
static DCH_index: [c_int; KeyWord_INDEX_SIZE as usize] = [
/*
 * 0    1    2    3    4    5    6    7    8    9
 */
    /*---- first 0..31 chars are skipped ----*/

    -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, DCH_A_D, DCH_B_C, DCH_CC, DCH_DAY, -1,
    DCH_FF1, -1, DCH_HH24, DCH_IDDD, DCH_J, -1, -1, DCH_MI, -1, DCH_OF,
    DCH_P_M, DCH_Q, DCH_RM, DCH_SSSSS, DCH_TZH, DCH_US, -1, DCH_WW, -1, DCH_Y_YYY,
    -1, -1, -1, -1, -1, -1, -1, DCH_a_d, DCH_b_c, DCH_cc,
    DCH_day, -1, DCH_ff1, -1, DCH_hh24, DCH_iddd, DCH_j, -1, -1, DCH_mi,
    -1, DCH_of, DCH_p_m, DCH_q, DCH_rm, DCH_sssss, DCH_tzh, DCH_us, -1, DCH_ww,
    -1, DCH_y_yyy, -1, -1, -1, -1,

    /*---- chars over 126 are skipped ----*/
];

/*
 * KeyWords index for NUMBER version
 */
#[rustfmt::skip]
static NUM_index: [c_int; KeyWord_INDEX_SIZE as usize] = [
/*
 * 0    1    2    3    4    5    6    7    8    9
 */
    /*---- first 0..31 chars are skipped ----*/

    -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, NUM_COMMA, -1, NUM_DEC, -1, NUM_0, -1,
    -1, -1, -1, -1, -1, -1, -1, NUM_9, -1, -1,
    -1, -1, -1, -1, -1, -1, NUM_B, NUM_C, NUM_D, NUM_E,
    NUM_FM, NUM_G, -1, -1, -1, -1, NUM_L, NUM_MI, -1, -1,
    NUM_PL, -1, NUM_RN, NUM_SG, NUM_TH, -1, NUM_V, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, NUM_b, NUM_c,
    NUM_d, NUM_e, NUM_fm, NUM_g, -1, -1, -1, -1, NUM_l, NUM_mi,
    -1, -1, NUM_pl, -1, NUM_rn, NUM_sg, NUM_th, -1, NUM_v, -1,
    -1, -1, -1, -1, -1, -1,

    /*---- chars over 126 are skipped ----*/
];

/*
 * Number processor struct
 */
#[repr(C)]
struct NUMProc {
    is_to_char: bool,
    Num: *mut NUMDesc, /* number description		*/

    sign: c_int,           /* '-' or '+'			*/
    sign_wrote: c_int,     /* was sign write		*/
    num_count: c_int,      /* number of write digits	*/
    num_in: c_int,         /* is inside number		*/
    num_curr: c_int,       /* current position in number	*/
    out_pre_spaces: c_int, /* spaces before first digit	*/

    read_dec: c_int,  /* to_number - was read dec. point	*/
    read_post: c_int, /* to_number - number of dec. digit */
    read_pre: c_int,  /* to_number - number non-dec. digit */

    number: *mut c_char,   /* string with number	*/
    number_p: *mut c_char, /* pointer to current number position */
    inout: *mut c_char,    /* in / out buffer	*/
    inout_p: *mut c_char,  /* pointer to current inout position */

    last_relevant: *const c_char, /* last relevant number after decimal point */

    L_negative_sign: *const c_char, /* Locale */
    L_positive_sign: *const c_char,
    decimal: *const c_char,
    L_thousands_sep: *const c_char,
    L_currency_symbol: *const c_char,
}

/* Return flags for DCH_from_char() */
const DCH_DATED: c_int = 0x01;
const DCH_TIMED: c_int = 0x02;
const DCH_ZONED: c_int = 0x04;

/*
 * These macros are used in NUM_processor() and its subsidiary routines.
 * OVERLOAD_TEST: true if we've reached end of input string
 * AMOUNT_TEST(s): true if at least s bytes remain in string
 *
 * The C macros read the caller's Np and input_len; here they are passed in.
 * In AMOUNT_TEST, s is converted to size_t by the caller, as the C's
 * subtraction from the size_t input_len does.
 */
/* #define OVERLOAD_TEST	(Np->inout_p >= Np->inout + input_len) */
#[inline(always)]
unsafe fn OVERLOAD_TEST(Np: *const NUMProc, input_len: usize) -> bool {
    (*Np).inout_p >= (*Np).inout.wrapping_add(input_len)
}
/* #define AMOUNT_TEST(s)	(Np->inout_p <= Np->inout + (input_len - (s))) */
#[inline(always)]
unsafe fn AMOUNT_TEST(Np: *const NUMProc, input_len: usize, s: usize) -> bool {
    (*Np).inout_p <= (*Np).inout.wrapping_add(input_len.wrapping_sub(s))
}

/*
 * Functions
 *
 * The C declares its static functions here, before their definitions.  Rust
 * needs no forward declarations: index_seq_search, suff_search,
 * is_separator_char, NUMDesc_prepare, parse_format, DCH_to_char,
 * DCH_from_char, dump_index and dump_node (under DEBUG_TO_FROM_CHAR),
 * get_th, str_numth, adjust_partial_year_to_2020, strspace_len,
 * from_char_set_mode, from_char_set_int, from_char_parse_int_len,
 * from_char_parse_int, seq_search_ascii, seq_search_localized,
 * from_char_seq_search, do_to_timestamp, fill_str, NUM_cache,
 * int_to_roman, roman_to_int, NUM_prepare_locale, get_last_relevant_decnum,
 * NUM_numpart_from_char, NUM_numpart_to_char, NUM_add_locale_symbol,
 * NUM_processor, DCH_cache_getnew, DCH_cache_search, DCH_cache_fetch,
 * NUM_cache_getnew, NUM_cache_search and NUM_cache_fetch.
 */

/*
 * Fast sequential search, use index for data selection which
 * go to seq. cycle (it is very fast for unwanted strings)
 * (can't be used binary search in format parsing)
 */
unsafe fn index_seq_search(
    str: *const c_char,
    kw: *const KeyWord,
    index: *const c_int,
) -> *const KeyWord {
    let poz: c_int;

    if KeyWord_INDEX_FILTER(*str) == 0 {
        return null();
    }

    poz = *index.offset((*str as c_int - b' ' as c_int) as isize);
    if poz > -1 {
        let mut k: *const KeyWord = kw.offset(poz as isize);

        loop {
            if strncmp(str, (*k).name, (*k).len) == 0 {
                return k;
            }
            k = k.add(1);
            if (*k).name.is_null() {
                return null();
            }
            if !(*str == *(*k).name) {
                break;
            }
        }
    }
    null()
}

unsafe fn suff_search(
    str: *const c_char,
    suf: *const KeySuffix,
    type_: KeySuffixType,
) -> *const KeySuffix {
    let mut s: *const KeySuffix = suf;
    while !(*s).name.is_null() {
        if (*s).type_ != type_ {
            s = s.add(1);
            continue;
        }

        if strncmp(str, (*s).name, (*s).len) == 0 {
            return s;
        }
        s = s.add(1);
    }
    null()
}

unsafe fn is_separator_char(str: *const c_char) -> bool {
    /* ASCII printable character, but not letter or digit */
    *str as c_int > 0x20
        && (*str as c_int) < 0x7F
        && !(*str >= b'A' as c_char && *str <= b'Z' as c_char)
        && !(*str >= b'a' as c_char && *str <= b'z' as c_char)
        && !(*str >= b'0' as c_char && *str <= b'9' as c_char)
}

/*
 * Prepare NUMDesc (number description struct) via FormatNode struct
 */
unsafe fn NUMDesc_prepare(num: *mut NUMDesc, n: *mut FormatNode) {
    pg_func!(NUMDesc_prepare);

    if (*n).type_ != NODE_TYPE_ACTION {
        return;
    }

    if IS_EEEE(num) != 0 && (*(*n).key).id != NUM_E {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("\"EEEE\" must be the last pattern used")
        );
    }

    match (*(*n).key).id {
        NUM_9 => 'case: {
            if IS_BRACKET(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("\"9\" must be ahead of \"PR\"")
                );
            }
            if IS_MULTI(num) != 0 {
                (*num).multi = (*num).multi.wrapping_add(1);
                break 'case;
            }
            if IS_DECIMAL(num) != 0 {
                (*num).post = (*num).post.wrapping_add(1);
            } else {
                (*num).pre = (*num).pre.wrapping_add(1);
            }
        }

        NUM_0 => {
            if IS_BRACKET(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("\"0\" must be ahead of \"PR\"")
                );
            }
            if IS_ZERO(num) == 0 && IS_DECIMAL(num) == 0 {
                (*num).flag |= NUM_F_ZERO;
                (*num).zero_start = (*num).pre.wrapping_add(1);
            }
            if IS_DECIMAL(num) == 0 {
                (*num).pre = (*num).pre.wrapping_add(1);
            } else {
                (*num).post = (*num).post.wrapping_add(1);
            }

            (*num).zero_end = (*num).pre.wrapping_add((*num).post);
        }

        NUM_B => {
            if (*num).pre == 0 && (*num).post == 0 && IS_ZERO(num) == 0 {
                (*num).flag |= NUM_F_BLANK;
            }
        }

        /* NUM_D falls through to NUM_DEC; the shared code is duplicated */
        NUM_D | NUM_DEC => {
            if (*(*n).key).id == NUM_D {
                (*num).flag |= NUM_F_LDECIMAL;
                (*num).need_locale = true;
            }
            if IS_DECIMAL(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("multiple decimal points")
                );
            }
            if IS_MULTI(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"V\" and decimal point together")
                );
            }
            (*num).flag |= NUM_F_DECIMAL;
        }

        NUM_FM => {
            (*num).flag |= NUM_F_FILLMODE;
        }

        NUM_S => {
            if IS_LSIGN(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"S\" twice")
                );
            }
            if IS_PLUS(num) != 0 || IS_MINUS(num) != 0 || IS_BRACKET(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"S\" and \"PL\"/\"MI\"/\"SG\"/\"PR\" together")
                );
            }
            if IS_DECIMAL(num) == 0 {
                (*num).lsign = NUM_LSIGN_PRE;
                (*num).pre_lsign_num = (*num).pre;
                (*num).need_locale = true;
                (*num).flag |= NUM_F_LSIGN;
            } else if (*num).lsign == NUM_LSIGN_NONE {
                (*num).lsign = NUM_LSIGN_POST;
                (*num).need_locale = true;
                (*num).flag |= NUM_F_LSIGN;
            }
        }

        NUM_MI => {
            if IS_LSIGN(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"S\" and \"MI\" together")
                );
            }
            (*num).flag |= NUM_F_MINUS;
            if IS_DECIMAL(num) != 0 {
                (*num).flag |= NUM_F_MINUS_POST;
            }
        }

        NUM_PL => {
            if IS_LSIGN(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"S\" and \"PL\" together")
                );
            }
            (*num).flag |= NUM_F_PLUS;
            if IS_DECIMAL(num) != 0 {
                (*num).flag |= NUM_F_PLUS_POST;
            }
        }

        NUM_SG => {
            if IS_LSIGN(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"S\" and \"SG\" together")
                );
            }
            (*num).flag |= NUM_F_MINUS;
            (*num).flag |= NUM_F_PLUS;
        }

        NUM_PR => {
            if IS_LSIGN(num) != 0 || IS_PLUS(num) != 0 || IS_MINUS(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"PR\" and \"S\"/\"PL\"/\"MI\"/\"SG\" together")
                );
            }
            (*num).flag |= NUM_F_BRACKET;
        }

        NUM_rn | NUM_RN => {
            if IS_ROMAN(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"RN\" twice")
                );
            }
            (*num).flag |= NUM_F_ROMAN;
        }

        NUM_L | NUM_G => {
            (*num).need_locale = true;
        }

        NUM_V => {
            if IS_DECIMAL(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"V\" and decimal point together")
                );
            }
            (*num).flag |= NUM_F_MULTI;
        }

        NUM_E => {
            if IS_EEEE(num) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("cannot use \"EEEE\" twice")
                );
            }
            if IS_BLANK(num) != 0
                || IS_FILLMODE(num) != 0
                || IS_LSIGN(num) != 0
                || IS_BRACKET(num) != 0
                || IS_MINUS(num) != 0
                || IS_PLUS(num) != 0
                || IS_ROMAN(num) != 0
                || IS_MULTI(num) != 0
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("\"EEEE\" is incompatible with other formats"),
                    errdetail!(
                        "\"EEEE\" may only be used together with digit and decimal point patterns."
                    )
                );
            }
            (*num).flag |= NUM_F_EEEE;
        }

        _ => {}
    }

    if IS_ROMAN(num) != 0 && ((*num).flag & !(NUM_F_ROMAN | NUM_F_FILLMODE)) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("\"RN\" is incompatible with other formats"),
            errdetail!("\"RN\" may only be used together with \"FM\".")
        );
    }
}

/*
 * Format parser, search small keywords and keyword's suffixes, and make
 * format-node tree.
 *
 * for DATE-TIME & NUMBER version
 */
unsafe fn parse_format(
    node: *mut FormatNode,
    mut str: *const c_char,
    kw: *const KeyWord,
    suf: *const KeySuffix,
    index: *const c_int,
    flags: uint32,
    Num: *mut NUMDesc,
) {
    pg_func!(parse_format);
    let mut n: *mut FormatNode;

    #[cfg(DEBUG_TO_FROM_CHAR)]
    elog!(DEBUG_elog_output, "to_char/number(): run parser");

    n = node;

    while *str != 0 {
        let mut suffix: c_int = 0;
        let mut s: *const KeySuffix;

        /*
         * Prefix
         */
        if (flags & DCH_FLAG as uint32) != 0 {
            s = suff_search(str, suf, SUFFTYPE_PREFIX);
            if !s.is_null() {
                suffix |= (*s).id;
                if (*s).len != 0 {
                    str = str.add((*s).len);
                }
            }
        }

        /*
         * Keyword
         *
         * The C assigns n->key inside the condition, after testing *str.
         */
        let found_key: bool = if *str != 0 {
            (*n).key = index_seq_search(str, kw, index);
            !(*n).key.is_null()
        } else {
            false
        };
        if found_key {
            (*n).type_ = NODE_TYPE_ACTION;
            (*n).suffix = suffix as uint8;
            if (*(*n).key).len != 0 {
                str = str.add((*(*n).key).len);
            }

            /*
             * NUM version: Prepare global NUMDesc struct
             */
            if (flags & NUM_FLAG as uint32) != 0 {
                NUMDesc_prepare(Num, n);
            }

            /*
             * Postfix
             */
            if (flags & DCH_FLAG as uint32) != 0 && *str != 0 {
                s = suff_search(str, suf, SUFFTYPE_POSTFIX);
                if !s.is_null() {
                    (*n).suffix = ((*n).suffix as c_int | (*s).id) as uint8;
                    if (*s).len != 0 {
                        str = str.add((*s).len);
                    }
                }
            }

            n = n.add(1);
        } else if *str != 0 {
            let mut chlen: c_int;

            if (flags & STD_FLAG as uint32) != 0 && *str != b'"' as c_char {
                /*
                 * Standard mode, allow only following separators: "-./,':; ".
                 * However, we support double quotes even in standard mode
                 * (see below).  This is our extension of standard mode.
                 */
                if strchr(c"-./,':; ".as_ptr(), *str as c_int).is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                        errmsg!(
                            "invalid datetime format separator: \"%s\"",
                            pnstrdup(str, pg_mblen_cstr(str) as Size)
                        )
                    );
                }

                if *str == b' ' as c_char {
                    (*n).type_ = NODE_TYPE_SPACE;
                } else {
                    (*n).type_ = NODE_TYPE_SEPARATOR;
                }

                (*n).character[0] = *str;
                (*n).character[1] = b'\0' as c_char;
                (*n).key = null();
                (*n).suffix = 0;
                n = n.add(1);
                str = str.add(1);
            } else if *str == b'"' as c_char {
                /*
                 * Process double-quoted literal string, if any
                 */
                str = str.add(1);
                while *str != 0 {
                    if *str == b'"' as c_char {
                        str = str.add(1);
                        break;
                    }
                    /* backslash quotes the next character, if any */
                    if *str == b'\\' as c_char && *str.add(1) != 0 {
                        str = str.add(1);
                    }
                    chlen = pg_mblen_cstr(str);
                    (*n).type_ = NODE_TYPE_CHAR;
                    memcpy(
                        (&raw mut (*n).character) as *mut c_void,
                        str as *const c_void,
                        chlen as usize,
                    );
                    *((&raw mut (*n).character) as *mut c_char).offset(chlen as isize) =
                        b'\0' as c_char;
                    (*n).key = null();
                    (*n).suffix = 0;
                    n = n.add(1);
                    str = str.offset(chlen as isize);
                }
            } else {
                /*
                 * Outside double-quoted strings, backslash is only special if
                 * it immediately precedes a double quote.
                 */
                if *str == b'\\' as c_char && *str.add(1) == b'"' as c_char {
                    str = str.add(1);
                }
                chlen = pg_mblen_cstr(str);

                if (flags & DCH_FLAG as uint32) != 0 && is_separator_char(str) {
                    (*n).type_ = NODE_TYPE_SEPARATOR;
                } else if isspace(*str as c_uchar as c_int) != 0 {
                    (*n).type_ = NODE_TYPE_SPACE;
                } else {
                    (*n).type_ = NODE_TYPE_CHAR;
                }

                memcpy(
                    (&raw mut (*n).character) as *mut c_void,
                    str as *const c_void,
                    chlen as usize,
                );
                *((&raw mut (*n).character) as *mut c_char).offset(chlen as isize) =
                    b'\0' as c_char;
                (*n).key = null();
                (*n).suffix = 0;
                n = n.add(1);
                str = str.offset(chlen as isize);
            }
        }
    }

    (*n).type_ = NODE_TYPE_END;
    (*n).suffix = 0;
}

/*
 * DEBUG: Dump the FormatNode Tree (debug)
 */
/* #define DUMP_THth(_suf) (IS_SUFFIX_TH(_suf) ? "TH" : (IS_SUFFIX_th(_suf) ? "th" : " ")) */
#[cfg(DEBUG_TO_FROM_CHAR)]
fn DUMP_THth(_suf: uint8) -> *const c_char {
    if IS_SUFFIX_TH(_suf) {
        c"TH".as_ptr()
    } else if IS_SUFFIX_th(_suf) {
        c"th".as_ptr()
    } else {
        c" ".as_ptr()
    }
}
/* #define DUMP_FM(_suf)	(IS_SUFFIX_FM(_suf) ? "FM" : " ") */
#[cfg(DEBUG_TO_FROM_CHAR)]
fn DUMP_FM(_suf: uint8) -> *const c_char {
    if IS_SUFFIX_FM(_suf) {
        c"FM".as_ptr()
    } else {
        c" ".as_ptr()
    }
}

#[cfg(DEBUG_TO_FROM_CHAR)]
#[allow(dead_code)] /* not called anywhere, as in the C */
unsafe fn dump_node(node: *mut FormatNode, max: c_int) {
    pg_func!(dump_node);
    let mut n: *mut FormatNode;
    let mut a: c_int;

    elog!(DEBUG_elog_output, "to_from-char(): DUMP FORMAT");

    a = 0;
    n = node;
    while a <= max {
        if (*n).type_ == NODE_TYPE_ACTION {
            elog!(
                DEBUG_elog_output,
                "%d:\t NODE_TYPE_ACTION '%s'\t(%s,%s)",
                a,
                (*(*n).key).name,
                DUMP_THth((*n).suffix),
                DUMP_FM((*n).suffix)
            );
        } else if (*n).type_ == NODE_TYPE_CHAR {
            elog!(
                DEBUG_elog_output,
                "%d:\t NODE_TYPE_CHAR '%s'",
                a,
                (&raw const (*n).character) as *const c_char
            );
        } else if (*n).type_ == NODE_TYPE_END {
            elog!(DEBUG_elog_output, "%d:\t NODE_TYPE_END", a);
            return;
        } else {
            elog!(DEBUG_elog_output, "%d:\t unknown NODE!", a);
        }
        n = n.add(1);
        a += 1;
    }
}

/*****************************************************************************
 *			Private utils
 *****************************************************************************/

/*
 * Return ST/ND/RD/TH for simple (1..9) numbers
 */
unsafe fn get_th(num: *const c_char, type_: TH_Case) -> *const c_char {
    pg_func!(get_th);
    let len: usize = strlen(num);
    let mut last: c_char;

    Assert!(len > 0);

    /* num[len - 1]: with len == 0 the C reads the byte before num */
    last = *num.wrapping_add(len.wrapping_sub(1));
    if isdigit(last as c_uchar as c_int) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("\"%s\" is not a number", num)
        );
    }

    /*
     * All "teens" (<x>1[0-9]) get 'TH/th', while <x>[02-9][123] still get
     * 'ST/st', 'ND/nd', 'RD/rd', respectively
     */
    if len > 1 && *num.add(len - 2) == b'1' as c_char {
        last = 0;
    }

    match last as u8 {
        b'1' => {
            if type_ == TH_UPPER {
                return numTH.0[0];
            }
            numth.0[0]
        }
        b'2' => {
            if type_ == TH_UPPER {
                return numTH.0[1];
            }
            numth.0[1]
        }
        b'3' => {
            if type_ == TH_UPPER {
                return numTH.0[2];
            }
            numth.0[2]
        }
        _ => {
            if type_ == TH_UPPER {
                return numTH.0[3];
            }
            numth.0[3]
        }
    }
}

/*
 * Convert string-number to ordinal string-number
 */
unsafe fn str_numth(dest: *mut c_char, num: *const c_char, type_: TH_Case) -> *mut c_char {
    if !core::ptr::eq(dest, num) {
        strcpy(dest, num);
    }
    strcat(dest, get_th(num, type_));
    dest
}

/*****************************************************************************
 *			upper/lower/initcap functions
 *****************************************************************************/

/*
 * collation-aware, wide-character-aware lower function
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn str_tolower(
    buff: *const c_char,
    nbytes: usize,
    collid: Oid,
) -> *mut c_char {
    pg_func!(str_tolower);
    let result: *mut c_char;
    let mylocale: pg_locale_t;

    if buff.is_null() {
        return null_mut();
    }

    if !OidIsValid(collid) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!(
                "could not determine which collation to use for %s function",
                c"lower()".as_ptr()
            ),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    mylocale = pg_newlocale_from_collation(collid);

    /* C/POSIX collations use this path regardless of database encoding */
    if (*mylocale).ctype_is_c {
        result = asc_tolower(buff, nbytes);
    } else {
        let src: *const c_char = buff;
        let srclen: usize = nbytes;
        let mut dstsize: usize;
        let mut dst: *mut c_char;
        let mut needed: usize;

        /* first try buffer of equal size plus terminating NUL */
        dstsize = srclen.wrapping_add(1);
        dst = palloc(dstsize) as *mut c_char;

        needed = pg_strlower(dst, dstsize, src, srclen, mylocale);
        if needed.wrapping_add(1) > dstsize {
            /* grow buffer if needed and retry */
            dstsize = needed.wrapping_add(1);
            dst = repalloc(dst as *mut c_void, dstsize) as *mut c_char;
            needed = pg_strlower(dst, dstsize, src, srclen, mylocale);
            Assert!(needed.wrapping_add(1) <= dstsize);
        }

        Assert!(*dst.add(needed) == b'\0' as c_char);
        result = dst;
    }

    result
}

/*
 * collation-aware, wide-character-aware upper function
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn str_toupper(
    buff: *const c_char,
    nbytes: usize,
    collid: Oid,
) -> *mut c_char {
    pg_func!(str_toupper);
    let result: *mut c_char;
    let mylocale: pg_locale_t;

    if buff.is_null() {
        return null_mut();
    }

    if !OidIsValid(collid) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!(
                "could not determine which collation to use for %s function",
                c"upper()".as_ptr()
            ),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    mylocale = pg_newlocale_from_collation(collid);

    /* C/POSIX collations use this path regardless of database encoding */
    if (*mylocale).ctype_is_c {
        result = asc_toupper(buff, nbytes);
    } else {
        let src: *const c_char = buff;
        let srclen: usize = nbytes;
        let mut dstsize: usize;
        let mut dst: *mut c_char;
        let mut needed: usize;

        /* first try buffer of equal size plus terminating NUL */
        dstsize = srclen.wrapping_add(1);
        dst = palloc(dstsize) as *mut c_char;

        needed = pg_strupper(dst, dstsize, src, srclen, mylocale);
        if needed.wrapping_add(1) > dstsize {
            /* grow buffer if needed and retry */
            dstsize = needed.wrapping_add(1);
            dst = repalloc(dst as *mut c_void, dstsize) as *mut c_char;
            needed = pg_strupper(dst, dstsize, src, srclen, mylocale);
            Assert!(needed.wrapping_add(1) <= dstsize);
        }

        Assert!(*dst.add(needed) == b'\0' as c_char);
        result = dst;
    }

    result
}

/*
 * collation-aware, wide-character-aware initcap function
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn str_initcap(
    buff: *const c_char,
    nbytes: usize,
    collid: Oid,
) -> *mut c_char {
    pg_func!(str_initcap);
    let result: *mut c_char;
    let mylocale: pg_locale_t;

    if buff.is_null() {
        return null_mut();
    }

    if !OidIsValid(collid) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!(
                "could not determine which collation to use for %s function",
                c"initcap()".as_ptr()
            ),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    mylocale = pg_newlocale_from_collation(collid);

    /* C/POSIX collations use this path regardless of database encoding */
    if (*mylocale).ctype_is_c {
        result = asc_initcap(buff, nbytes);
    } else {
        let src: *const c_char = buff;
        let srclen: usize = nbytes;
        let mut dstsize: usize;
        let mut dst: *mut c_char;
        let mut needed: usize;

        /* first try buffer of equal size plus terminating NUL */
        dstsize = srclen.wrapping_add(1);
        dst = palloc(dstsize) as *mut c_char;

        needed = pg_strtitle(dst, dstsize, src, srclen, mylocale);
        if needed.wrapping_add(1) > dstsize {
            /* grow buffer if needed and retry */
            dstsize = needed.wrapping_add(1);
            dst = repalloc(dst as *mut c_void, dstsize) as *mut c_char;
            needed = pg_strtitle(dst, dstsize, src, srclen, mylocale);
            Assert!(needed.wrapping_add(1) <= dstsize);
        }

        Assert!(*dst.add(needed) == b'\0' as c_char);
        result = dst;
    }

    result
}

/*
 * collation-aware, wide-character-aware case folding
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn str_casefold(
    buff: *const c_char,
    nbytes: usize,
    collid: Oid,
) -> *mut c_char {
    pg_func!(str_casefold);
    let result: *mut c_char;
    let mylocale: pg_locale_t;

    if buff.is_null() {
        return null_mut();
    }

    if !OidIsValid(collid) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!(
                "could not determine which collation to use for %s function",
                c"casefold()".as_ptr()
            ),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    if GetDatabaseEncoding() != PG_UTF8 as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("Unicode case folding can only be performed if server encoding is UTF8")
        );
    }

    mylocale = pg_newlocale_from_collation(collid);

    /* C/POSIX collations use this path regardless of database encoding */
    if (*mylocale).ctype_is_c {
        result = asc_tolower(buff, nbytes);
    } else {
        let src: *const c_char = buff;
        let srclen: usize = nbytes;
        let mut dstsize: usize;
        let mut dst: *mut c_char;
        let mut needed: usize;

        /* first try buffer of equal size plus terminating NUL */
        dstsize = srclen.wrapping_add(1);
        dst = palloc(dstsize) as *mut c_char;

        needed = pg_strfold(dst, dstsize, src, srclen, mylocale);
        if needed.wrapping_add(1) > dstsize {
            /* grow buffer if needed and retry */
            dstsize = needed.wrapping_add(1);
            dst = repalloc(dst as *mut c_void, dstsize) as *mut c_char;
            needed = pg_strfold(dst, dstsize, src, srclen, mylocale);
            Assert!(needed.wrapping_add(1) <= dstsize);
        }

        Assert!(*dst.add(needed) == b'\0' as c_char);
        result = dst;
    }

    result
}

/*
 * ASCII-only lower function
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn asc_tolower(buff: *const c_char, nbytes: usize) -> *mut c_char {
    let result: *mut c_char;

    if buff.is_null() {
        return null_mut();
    }

    /*
     * PERF: 19.0 does result = pnstrdup(buff, nbytes), then maps each byte
     * of result up to its terminator.  pnstrdup() copies the
     * strnlen(buff, nbytes) bytes before any NUL into palloc(len + 1) and
     * terminates them, so the bytes mapped are exactly those len bytes.
     * Here the same allocation is filled with the mapped bytes in one pass.
     */
    let len: usize = strnlen(buff, nbytes);

    result = palloc(len + 1) as *mut c_char;
    ascii_tolower_copy(result, buff, len);
    *result.add(len) = b'\0' as c_char;

    result
}

/*
 * ASCII-only upper function
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn asc_toupper(buff: *const c_char, nbytes: usize) -> *mut c_char {
    let result: *mut c_char;

    if buff.is_null() {
        return null_mut();
    }

    /*
     * PERF: 19.0 does result = pnstrdup(buff, nbytes), then maps each byte
     * of result up to its terminator.  pnstrdup() copies the
     * strnlen(buff, nbytes) bytes before any NUL into palloc(len + 1) and
     * terminates them, so the bytes mapped are exactly those len bytes.
     * Here the same allocation is filled with the mapped bytes in one pass.
     */
    let len: usize = strnlen(buff, nbytes);

    result = palloc(len + 1) as *mut c_char;
    ascii_toupper_copy(result, buff, len);
    *result.add(len) = b'\0' as c_char;

    result
}

/*
 * ASCII-only initcap function
 *
 * We pass the number of bytes so we can pass varlena and char*
 * to this function.  The result is a palloc'd, null-terminated string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn asc_initcap(buff: *const c_char, nbytes: usize) -> *mut c_char {
    let result: *mut c_char;
    let mut wasalnum: c_int = false as c_int;

    if buff.is_null() {
        return null_mut();
    }

    result = pnstrdup(buff, nbytes);

    let mut p: *mut c_char = result;
    while *p != 0 {
        let c: c_char;

        if wasalnum != 0 {
            c = pg_ascii_tolower(*p as c_uchar) as c_char;
            *p = c;
        } else {
            c = pg_ascii_toupper(*p as c_uchar) as c_char;
            *p = c;
        }
        /* we don't trust isalnum() here */
        wasalnum = ((c >= b'A' as c_char && c <= b'Z' as c_char)
            || (c >= b'a' as c_char && c <= b'z' as c_char)
            || (c >= b'0' as c_char && c <= b'9' as c_char)) as c_int;
        p = p.add(1);
    }

    result
}

/*
 * PERF: no counterpart in 19.0.  dst[i] = pg_ascii_tolower(src[i]) (resp.
 * pg_ascii_toupper) for i in 0..len, as a counted loop over the bytes that
 * the compiler can vectorise.  dst and src may be the same, not otherwise
 * overlapping.
 */
#[inline]
pub(crate) unsafe fn ascii_tolower_copy(dst: *mut c_char, src: *const c_char, len: usize) {
    for i in 0..len {
        let c: u8 = *src.add(i) as u8;

        *dst.add(i) = (if c.wrapping_sub(b'A') < 26 {
            c + (b'a' - b'A')
        } else {
            c
        }) as c_char;
    }
}

#[inline]
pub(crate) unsafe fn ascii_toupper_copy(dst: *mut c_char, src: *const c_char, len: usize) {
    for i in 0..len {
        let c: u8 = *src.add(i) as u8;

        *dst.add(i) = (if c.wrapping_sub(b'a') < 26 {
            c - (b'a' - b'A')
        } else {
            c
        }) as c_char;
    }
}

/* convenience routines for when the input is null-terminated */

unsafe fn str_tolower_z(buff: *const c_char, collid: Oid) -> *mut c_char {
    str_tolower(buff, strlen(buff), collid)
}

unsafe fn str_toupper_z(buff: *const c_char, collid: Oid) -> *mut c_char {
    str_toupper(buff, strlen(buff), collid)
}

unsafe fn str_initcap_z(buff: *const c_char, collid: Oid) -> *mut c_char {
    str_initcap(buff, strlen(buff), collid)
}

unsafe fn asc_tolower_z(buff: *const c_char) -> *mut c_char {
    asc_tolower(buff, strlen(buff))
}

unsafe fn asc_toupper_z(buff: *const c_char) -> *mut c_char {
    asc_toupper(buff, strlen(buff))
}

/* asc_initcap_z is not currently needed */

/*
 * Skip TM / th in FROM_CHAR
 *
 * If IS_SUFFIX_THth is on, skip two chars, assuming there are two available
 */
/*
 * #define SKIP_THth(ptr, _suf) \
 *	do { \
 *		if (IS_SUFFIX_THth(_suf)) \
 *		{ \
 *			if (*(ptr)) (ptr) += pg_mblen_cstr(ptr); \
 *			if (*(ptr)) (ptr) += pg_mblen_cstr(ptr); \
 *		} \
 *	} while (0)
 */
macro_rules! SKIP_THth {
    ($ptr:ident, $suf:expr) => {{
        if IS_SUFFIX_THth($suf) {
            if *$ptr != 0 {
                $ptr = $ptr.offset(pg_mblen_cstr($ptr) as isize);
            }
            if *$ptr != 0 {
                $ptr = $ptr.offset(pg_mblen_cstr($ptr) as isize);
            }
        }
    }};
}

/*
 * DEBUG: Call for debug and for index checking; (Show ASCII char
 * and defined keyword for each used position
 */
#[cfg(DEBUG_TO_FROM_CHAR)]
unsafe fn dump_index(k: *const KeyWord, index: *const c_int) {
    pg_func!(dump_index);
    let mut count: c_int = 0;
    let mut free_i: c_int = 0;

    elog!(DEBUG_elog_output, "TO-FROM_CHAR: Dump KeyWord Index:");

    let mut i: c_int = 0;
    while i < KeyWord_INDEX_SIZE {
        if *index.offset(i as isize) != -1 {
            elog!(
                DEBUG_elog_output,
                "\t%c: %s, ",
                i + 32,
                (*k.offset(*index.offset(i as isize) as isize)).name
            );
            count += 1;
        } else {
            free_i += 1;
            elog!(
                DEBUG_elog_output,
                "\t(%d) %c %d",
                i,
                i + 32,
                *index.offset(i as isize)
            );
        }
        i += 1;
    }
    elog!(
        DEBUG_elog_output,
        "\n\t\tUsed positions: %d,\n\t\tFree positions: %d",
        count,
        free_i
    );
}

/*
 * Return true if next format picture is not digit value
 */
unsafe fn is_next_separator(mut n: *mut FormatNode) -> bool {
    if (*n).type_ == NODE_TYPE_END {
        return false;
    }

    if (*n).type_ == NODE_TYPE_ACTION && IS_SUFFIX_THth((*n).suffix) {
        return true;
    }

    /*
     * Next node
     */
    n = n.add(1);

    /* end of format string is treated like a non-digit separator */
    if (*n).type_ == NODE_TYPE_END {
        return true;
    }

    if (*n).type_ == NODE_TYPE_ACTION {
        if (*(*n).key).is_digit {
            return false;
        }

        return true;
    } else if (*n).character[1] == b'\0' as c_char
        && isdigit((*n).character[0] as c_uchar as c_int) != 0
    {
        return false;
    }

    true /* some non-digit input (separator) */
}

fn adjust_partial_year_to_2020(year: c_int) -> c_int {
    /*
     * Adjust all dates toward 2020; this is effectively what happens when we
     * assume '70' is 1970 and '69' is 2069.
     */
    /* Force 0-69 into the 2000's */
    if year < 70 {
        return year.wrapping_add(2000);
    }
    /* Force 70-99 into the 1900's */
    else if year < 100 {
        return year.wrapping_add(1900);
    }
    /* Force 100-519 into the 2000's */
    else if year < 520 {
        return year.wrapping_add(2000);
    }
    /* Force 520-999 into the 1000's */
    else if year < 1000 {
        return year.wrapping_add(1000);
    } else {
        return year;
    }
}

unsafe fn strspace_len(mut str: *const c_char) -> usize {
    let mut len: usize = 0;

    while *str != 0 && isspace(*str as c_uchar as c_int) != 0 {
        str = str.add(1);
        len += 1;
    }
    len
}

/*
 * Set the date mode of a from-char conversion.
 *
 * Puke if the date mode has already been set, and the caller attempts to set
 * it to a conflicting mode.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
unsafe fn from_char_set_mode(
    tmfc: *mut TmFromChar,
    mode: FromCharDateMode,
    escontext: *mut Node,
) -> bool {
    pg_func!(from_char_set_mode);

    if mode != FROM_CHAR_DATE_NONE {
        if (*tmfc).mode == FROM_CHAR_DATE_NONE {
            (*tmfc).mode = mode;
        } else if (*tmfc).mode != mode {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!("invalid combination of date conventions"),
                errhint!(
                    "Do not mix Gregorian and ISO week date conventions in a formatting template."
                )
            );
        }
    }
    true
}

/*
 * Set the integer pointed to by 'dest' to the given value.
 *
 * Puke if the destination integer has previously been set to some other
 * non-zero value.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
unsafe fn from_char_set_int(
    dest: *mut c_int,
    value: c_int,
    node: *const FormatNode,
    escontext: *mut Node,
) -> bool {
    pg_func!(from_char_set_int);

    if *dest != 0 && *dest != value {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_DATETIME_FORMAT),
            errmsg!(
                "conflicting values for \"%s\" field in formatting string",
                (*(*node).key).name
            ),
            errdetail!("This value contradicts a previous setting for the same field type.")
        );
    }
    *dest = value;
    true
}

/*
 * Read a single integer from the source string, into the int pointed to by
 * 'dest'. If 'dest' is NULL, the result is discarded.
 *
 * In fixed-width mode (the node does not have the FM suffix), consume at most
 * 'len' characters.  However, any leading whitespace isn't counted in 'len'.
 *
 * We use strtol() to recover the integer value from the source string, in
 * accordance with the given FormatNode.
 *
 * If the conversion completes successfully, src will have been advanced to
 * point at the character immediately following the last character used in the
 * conversion.
 *
 * Returns the number of characters consumed, or -1 on error (if escontext
 * points to an ErrorSaveContext; otherwise errors are thrown).
 *
 * Note that from_char_parse_int() provides a more convenient wrapper where
 * the length of the field is the same as the length of the format keyword (as
 * with DD and MI).
 */
unsafe fn from_char_parse_int_len(
    dest: *mut c_int,
    src: *mut *const c_char,
    len: usize,
    node: *mut FormatNode,
    escontext: *mut Node,
) -> c_int {
    pg_func!(from_char_parse_int_len);
    let result: c_long;
    let mut copy: [c_char; (DCH_MAX_ITEM_SIZ + 1) as usize] = [0; (DCH_MAX_ITEM_SIZ + 1) as usize];
    let init: *const c_char = *src;
    let mut used: usize;

    /*
     * Skip any whitespace before parsing the integer.
     */
    *src = (*src).add(strspace_len(*src));

    Assert!(len <= DCH_MAX_ITEM_SIZ as usize);
    used = strlcpy(copy.as_mut_ptr(), *src, len.wrapping_add(1) as _) as usize;

    if IS_SUFFIX_FM((*node).suffix) || is_next_separator(node) {
        /*
         * This node is in Fill Mode, or the next node is known to be a
         * non-digit value, so we just slurp as many characters as we can get.
         */
        let mut endptr: *mut c_char = null_mut();

        *errno() = 0;
        result = strtol(init, &raw mut endptr, 10);
        *src = endptr;
    } else {
        /*
         * We need to pull exactly the number of characters given in 'len' out
         * of the string, and convert those.
         */
        let mut last: *mut c_char = null_mut();

        if used < len {
            ereturn!(
                escontext,
                -1,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!(
                    "source string too short for \"%s\" formatting field",
                    (*(*node).key).name
                ),
                errdetail!(
                    "Field requires %zu characters, but only %zu remain.",
                    len,
                    used
                ),
                errhint!(
                    "If your source string is not fixed-width, try using the \"FM\" modifier."
                )
            );
        }

        *errno() = 0;
        result = strtol(copy.as_ptr(), &raw mut last, 10);
        used = last.offset_from(copy.as_ptr()) as usize;

        if used > 0 && used < len {
            ereturn!(
                escontext,
                -1,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!(
                    "invalid value \"%s\" for \"%s\"",
                    copy.as_ptr(),
                    (*(*node).key).name
                ),
                errdetail!(
                    "Field requires %zu characters, but only %zu could be parsed.",
                    len,
                    used
                ),
                errhint!(
                    "If your source string is not fixed-width, try using the \"FM\" modifier."
                )
            );
        }

        *src = (*src).add(used);
    }

    if *src == init {
        ereturn!(
            escontext,
            -1,
            errcode(ERRCODE_INVALID_DATETIME_FORMAT),
            errmsg!(
                "invalid value \"%s\" for \"%s\"",
                copy.as_ptr(),
                (*(*node).key).name
            ),
            errdetail!("Value must be an integer.")
        );
    }

    if *errno() == ERANGE || result < INT_MIN as c_long || result > INT_MAX as c_long {
        ereturn!(
            escontext,
            -1,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!(
                "value for \"%s\" in source string is out of range",
                (*(*node).key).name
            ),
            errdetail!("Value must be in the range %d to %d.", INT_MIN, INT_MAX)
        );
    }

    if !dest.is_null() {
        /* (int) result: the range test above keeps it in range */
        if !from_char_set_int(dest, result as c_int, node, escontext) {
            return -1;
        }
    }

    (*src).offset_from(init) as c_int
}

/*
 * Call from_char_parse_int_len(), using the length of the format keyword as
 * the expected length of the field.
 *
 * Don't call this function if the field differs in length from the format
 * keyword (as with HH24; the keyword length is 4, but the field length is 2).
 * In such cases, call from_char_parse_int_len() instead to specify the
 * required length explicitly.
 */
unsafe fn from_char_parse_int(
    dest: *mut c_int,
    src: *mut *const c_char,
    node: *mut FormatNode,
    escontext: *mut Node,
) -> c_int {
    from_char_parse_int_len(dest, src, (*(*node).key).len, node, escontext)
}

/*
 * Sequentially search null-terminated "array" for a case-insensitive match
 * to the initial character(s) of "name".
 *
 * Returns array index of match, or -1 for no match.
 *
 * *len is set to the length of the match, or 0 for no match.
 *
 * Case-insensitivity is defined per pg_ascii_tolower, so this is only
 * suitable for comparisons to ASCII strings.
 */
unsafe fn seq_search_ascii(
    name: *const c_char,
    array: *const *const c_char,
    len: *mut usize,
) -> c_int {
    let firstc: c_uchar;

    *len = 0;

    /* empty string can't match anything */
    if *name == 0 {
        return -1;
    }

    /* we handle first char specially to gain some speed */
    firstc = pg_ascii_tolower(*name as c_uchar);

    let mut a: *const *const c_char = array;
    while !(*a).is_null() {
        /* compare first chars */
        if pg_ascii_tolower(**a as c_uchar) != firstc {
            a = a.add(1);
            continue;
        }

        /* compare rest of string */
        let mut p: *const c_char = (*a).add(1);
        let mut n: *const c_char = name.add(1);
        loop {
            /* return success if we matched whole array entry */
            if *p == b'\0' as c_char {
                *len = n.offset_from(name) as usize;
                return a.offset_from(array) as c_int;
            }
            /* else, must have another character in "name" ... */
            if *n == b'\0' as c_char {
                break;
            }
            /* ... and it must match */
            if pg_ascii_tolower(*p as c_uchar) != pg_ascii_tolower(*n as c_uchar) {
                break;
            }
            p = p.add(1);
            n = n.add(1);
        }
        a = a.add(1);
    }

    -1
}

/*
 * Compare 'name' with 'element' in a case-insensitive way, by first
 * converting 'name' to upper case, then lower case. ('element' is already
 * case-folded that way.)
 *
 * A helper function for seq_search_localized().
 */
unsafe fn casefold_str_cmp(
    name: *const c_char,
    name_len: usize,
    element: *const c_char,
    element_len: usize,
    mylocale: pg_locale_t,
) -> bool {
    /* element_len is unused, as in the C */
    let _ = element_len;

    /*
     * 'name' is expected to fit in MAX_L10N_DATA, even with the case
     * conversions.
     */
    let mut upper_substr: [c_char; MAX_L10N_DATA as usize] = [0; MAX_L10N_DATA as usize];
    let upper_substr_len: usize;
    let mut lower_substr: [c_char; MAX_L10N_DATA as usize] = [0; MAX_L10N_DATA as usize];
    let lower_substr_len: usize;

    upper_substr_len = pg_strupper(
        upper_substr.as_mut_ptr(),
        size_of_val(&upper_substr),
        name,
        name_len,
        mylocale,
    );
    if upper_substr_len > size_of_val(&upper_substr) - 1 {
        return false; /* shouldn't happen */
    }
    lower_substr_len = pg_strlower(
        lower_substr.as_mut_ptr(),
        size_of_val(&lower_substr),
        upper_substr.as_ptr(),
        upper_substr_len,
        mylocale,
    );
    if lower_substr_len > size_of_val(&lower_substr) - 1 {
        return false; /* shouldn't happen */
    }

    strcmp(lower_substr.as_ptr(), element) == 0
}

/*
 * Sequentially search an array of possibly non-English words for
 * a case-insensitive match to the initial character(s) of "name".
 *
 * This has the same API as seq_search_ascii(), but we use a more general
 * case-folding transformation to achieve case-insensitivity.  Case folding
 * is done per the rules of the collation identified by "collid".
 *
 * The array is treated as const, but we don't declare it that way because
 * the arrays exported by pg_locale.c aren't const.
 */
unsafe fn seq_search_localized(
    name: *const c_char,
    array: *mut *mut c_char,
    len: *mut usize,
    collid: Oid,
) -> c_int {
    let name_len: usize = strlen(name);
    let name_end: *const c_char = name.add(name_len);
    let upper_name: *mut c_char;
    let lower_name: *mut c_char;
    let mylocale: pg_locale_t;

    *len = 0;

    /* empty string can't match anything */
    if *name == 0 {
        return -1;
    }

    /*
     * The case-folding processing done below is fairly expensive, so before
     * doing that, make a quick pass to see if there is an exact match.
     */
    let mut a: *mut *mut c_char = array;
    while !(*a).is_null() {
        let element_len: usize = strlen(*a);

        if strncmp(name, *a, element_len) == 0 {
            *len = element_len;
            return a.offset_from(array) as c_int;
        }
        a = a.add(1);
    }

    mylocale = pg_newlocale_from_collation(collid);

    /*
     * Fold to upper case, then to lower case, so that we can match reliably
     * even in languages in which case conversions are not injective.
     */
    upper_name = str_toupper(name, name_len, collid);
    lower_name = str_tolower(upper_name, strlen(upper_name), collid);
    pfree(upper_name as *mut c_void);

    let mut a: *mut *mut c_char = array;
    while !(*a).is_null() {
        let mut upper_element: [c_char; MAX_L10N_DATA as usize] = [0; MAX_L10N_DATA as usize];
        let upper_element_len: usize;
        let mut lower_element: [c_char; MAX_L10N_DATA as usize] = [0; MAX_L10N_DATA as usize];
        let lower_element_len: usize;

        /* Likewise upper/lower-case array element */
        upper_element_len = pg_strupper(
            upper_element.as_mut_ptr(),
            size_of_val(&upper_element),
            *a,
            strlen(*a),
            mylocale,
        );
        if upper_element_len > size_of_val(&upper_element) - 1 {
            a = a.add(1);
            continue; /* shouldn't happen */
        }
        lower_element_len = pg_strlower(
            lower_element.as_mut_ptr(),
            size_of_val(&lower_element),
            upper_element.as_ptr(),
            upper_element_len,
            mylocale,
        );
        if lower_element_len > size_of_val(&lower_element) - 1 {
            a = a.add(1);
            continue; /* shouldn't happen */
        }

        /* Is 'lower_element' a prefix of 'lower_name' ? */
        if strncmp(lower_name, lower_element.as_ptr(), lower_element_len) == 0 {
            /*
             * We have a match, but we still need to figure out how long the
             * match is.  The case conversions could have changed the lengths
             * of either string, or both.
             */
            let mut ep: *const c_char;
            let element_end: *const c_char;
            let mut element_nchars: usize;
            let mut substr_len: usize;
            let mut substr_nchars: usize;

            /*
             * First, check the easy case that the string matches as whole.
             */
            if strlen(lower_name) == lower_element_len {
                *len = name_len;
                pfree(lower_name as *mut c_void);
                return a.offset_from(array) as c_int;
            }

            /*
             * Another good guess is that the case conversions did not change
             * the number of characters.
             */

            /* count characters in the element */
            ep = lower_element.as_ptr();
            element_end = lower_element.as_ptr().add(lower_element_len);
            element_nchars = 0;
            while ep < element_end {
                ep = ep.offset(pg_mblen_range(ep, element_end) as isize);
                element_nchars += 1;
            }

            /*
             * count the byte length of a substring of 'name' having the same
             * character count as the element
             */
            substr_len = 0;
            substr_nchars = 0;
            while substr_nchars < element_nchars && substr_len < name_len {
                substr_len = substr_len
                    .wrapping_add(pg_mblen_range(name.add(substr_len), name_end) as usize);
                substr_nchars += 1;
            }

            if casefold_str_cmp(
                name,
                substr_len,
                lower_element.as_ptr(),
                lower_element_len,
                mylocale,
            ) {
                *len = substr_len;
                pfree(lower_name as *mut c_void);
                return a.offset_from(array) as c_int;
            }

            /*
             * As last resort, try the case conversion and comparison for
             * every substring from the beginning of the original string until
             * we find a match.
             */
            substr_len = 0;
            while substr_len < name_len {
                substr_len = substr_len
                    .wrapping_add(pg_mblen_range(name.add(substr_len), name_end) as usize);

                if casefold_str_cmp(
                    name,
                    substr_len,
                    lower_element.as_ptr(),
                    lower_element_len,
                    mylocale,
                ) {
                    *len = substr_len;
                    pfree(lower_name as *mut c_void);
                    return a.offset_from(array) as c_int;
                }
            }
        }
        a = a.add(1);
    }

    pfree(lower_name as *mut c_void);
    -1
}

/*
 * Perform a sequential search in 'array' (or 'localized_array', if that's
 * not NULL) for an entry matching the first character(s) of the 'src'
 * string case-insensitively.
 *
 * The 'array' is presumed to be English words (all-ASCII), but
 * if 'localized_array' is supplied, that might be non-English
 * so we need a more expensive case-folding transformation
 * (which will follow the rules of the collation 'collid').
 *
 * If a match is found, copy the array index of the match into the integer
 * pointed to by 'dest' and advance 'src' to the end of the part of the string
 * which matched.
 *
 * Returns true on match, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 *
 * 'node' is used only for error reports: node->key->name identifies the
 * field type we were searching for.
 */
unsafe fn from_char_seq_search(
    dest: *mut c_int,
    src: *mut *const c_char,
    array: *const *const c_char,
    localized_array: *mut *mut c_char,
    collid: Oid,
    node: *mut FormatNode,
    escontext: *mut Node,
) -> bool {
    pg_func!(from_char_seq_search);
    let mut len: usize = 0;

    if localized_array.is_null() {
        *dest = seq_search_ascii(*src, array, &raw mut len);
    } else {
        *dest = seq_search_localized(*src, localized_array, &raw mut len, collid);
    }

    /* C: len <= 0, on a size_t */
    if len == 0 {
        /*
         * In the error report, truncate the string at the next whitespace (if
         * any) to avoid including irrelevant data.
         */
        let copy: *mut c_char = pstrdup(*src);

        let mut c: *mut c_char = copy;
        while *c != 0 {
            if scanner_isspace(*c) {
                *c = b'\0' as c_char;
                break;
            }
            c = c.add(1);
        }

        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_DATETIME_FORMAT),
            errmsg!("invalid value \"%s\" for \"%s\"", copy, (*(*node).key).name),
            errdetail!("The given value did not match any of the allowed values for this field.")
        );
    }
    *src = (*src).add(len);
    true
}

/*
 * Process a TmToChar struct as denoted by a list of FormatNodes.
 * The formatted data is written to the string pointed to by 'out'.
 */
unsafe fn DCH_to_char(
    node: *mut FormatNode,
    is_interval: bool,
    in_: *mut TmToChar,
    out: *mut c_char,
    collid: Oid,
) {
    pg_func!(DCH_to_char);
    let mut s: *mut c_char;
    let tm: *mut fmt_tm = &raw mut (*in_).tm;
    let mut i: c_int;

    /* cache localized days and months */
    cache_locale_time();

    s = out;
    let mut n: *mut FormatNode = node;
    while (*n).type_ != NODE_TYPE_END {
        if (*n).type_ != NODE_TYPE_ACTION {
            strcpy(s, (&raw const (*n).character).cast::<c_char>());
            s = s.add(strlen(s));
            n = n.add(1);
            continue;
        }

        match (*(*n).key).id {
            DCH_A_M | DCH_P_M => {
                strcpy(
                    s,
                    if (*tm).tm_hour % HOURS_PER_DAY as int64 >= (HOURS_PER_DAY / 2) as int64 {
                        P_M_STR.as_ptr()
                    } else {
                        A_M_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_AM | DCH_PM => {
                strcpy(
                    s,
                    if (*tm).tm_hour % HOURS_PER_DAY as int64 >= (HOURS_PER_DAY / 2) as int64 {
                        PM_STR.as_ptr()
                    } else {
                        AM_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_a_m | DCH_p_m => {
                strcpy(
                    s,
                    if (*tm).tm_hour % HOURS_PER_DAY as int64 >= (HOURS_PER_DAY / 2) as int64 {
                        p_m_STR.as_ptr()
                    } else {
                        a_m_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_am | DCH_pm => {
                strcpy(
                    s,
                    if (*tm).tm_hour % HOURS_PER_DAY as int64 >= (HOURS_PER_DAY / 2) as int64 {
                        pm_STR.as_ptr()
                    } else {
                        am_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_HH | DCH_HH12 => {
                /*
                 * display time as shown on a 12-hour clock, even for
                 * intervals
                 */
                sprintf!(
                    s,
                    "%0*lld",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if (*tm).tm_hour >= 0 {
                        2
                    } else {
                        3
                    },
                    if (*tm).tm_hour % (HOURS_PER_DAY / 2) as int64 == 0 {
                        (HOURS_PER_DAY / 2) as c_longlong
                    } else {
                        ((*tm).tm_hour % (HOURS_PER_DAY / 2) as int64) as c_longlong
                    }
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_HH24 => {
                sprintf!(
                    s,
                    "%0*lld",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if (*tm).tm_hour >= 0 {
                        2
                    } else {
                        3
                    },
                    (*tm).tm_hour as c_longlong
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_MI => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if (*tm).tm_min >= 0 {
                        2
                    } else {
                        3
                    },
                    (*tm).tm_min
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_SS => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if (*tm).tm_sec >= 0 {
                        2
                    } else {
                        3
                    },
                    (*tm).tm_sec
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }

            /*
             * #define DCH_to_char_fsec(frac_fmt, frac_val) \
             *		sprintf(s, frac_fmt, (int) (frac_val)); \
             *		if (IS_SUFFIX_THth(n->suffix)) \
             *			str_numth(s, s, SUFFIX_TH_TYPE(n->suffix)); \
             *		s += strlen(s)
             *
             * expanded at each use; the format must be a literal for the
             * compile-time check.
             */
            DCH_FF1 => {
                /* tenth of second */
                sprintf!(s, "%01d", ((*in_).fsec / 100000) as c_int);
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_FF2 => {
                /* hundredth of second */
                sprintf!(s, "%02d", ((*in_).fsec / 10000) as c_int);
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_FF3 | DCH_MS => {
                /* millisecond */
                sprintf!(s, "%03d", ((*in_).fsec / 1000) as c_int);
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_FF4 => {
                /* tenth of a millisecond */
                sprintf!(s, "%04d", ((*in_).fsec / 100) as c_int);
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_FF5 => {
                /* hundredth of a millisecond */
                sprintf!(s, "%05d", ((*in_).fsec / 10) as c_int);
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_FF6 | DCH_US => {
                /* microsecond */
                sprintf!(s, "%06d", (*in_).fsec as c_int);
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            /* #undef DCH_to_char_fsec */
            DCH_SSSS => {
                sprintf!(
                    s,
                    "%lld",
                    ((*tm)
                        .tm_hour
                        .wrapping_mul(SECS_PER_HOUR as int64)
                        .wrapping_add((*tm).tm_min.wrapping_mul(SECS_PER_MINUTE) as int64)
                        .wrapping_add((*tm).tm_sec as int64)) as c_longlong
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_tz => {
                INVALID_FOR_INTERVAL!(is_interval);
                if !(*tmtcTzn(in_)).is_null() {
                    /*
                     * We assume here that timezone abbreviations aren't
                     * localized, so ASCII-only downcasing is sufficient.
                     */
                    let p: *mut c_char = asc_tolower_z(*tmtcTzn(in_));

                    if strlen(p) <= (*(*n).key).len * DCH_MAX_ITEM_SIZ as usize {
                        strcpy(s, p);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("time zone format value too long")
                        );
                    }
                    pfree(p as *mut c_void);
                    s = s.add(strlen(s));
                }
            }
            DCH_TZ => {
                INVALID_FOR_INTERVAL!(is_interval);
                if !(*tmtcTzn(in_)).is_null() {
                    let p: *const c_char = *tmtcTzn(in_);

                    if strlen(p) <= (*(*n).key).len * DCH_MAX_ITEM_SIZ as usize {
                        strcpy(s, p);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("time zone format value too long")
                        );
                    }
                    s = s.add(strlen(s));
                }
            }
            DCH_TZH => {
                INVALID_FOR_INTERVAL!(is_interval);
                sprintf!(
                    s,
                    "%c%02d",
                    if (*tm).tm_gmtoff >= 0 {
                        b'+' as c_int
                    } else {
                        b'-' as c_int
                    },
                    abs((*tm).tm_gmtoff as c_int) / SECS_PER_HOUR
                );
                s = s.add(strlen(s));
            }
            DCH_TZM => {
                INVALID_FOR_INTERVAL!(is_interval);
                sprintf!(
                    s,
                    "%02d",
                    (abs((*tm).tm_gmtoff as c_int) % SECS_PER_HOUR) / SECS_PER_MINUTE
                );
                s = s.add(strlen(s));
            }
            DCH_OF => {
                INVALID_FOR_INTERVAL!(is_interval);
                sprintf!(
                    s,
                    "%c%0*d",
                    if (*tm).tm_gmtoff >= 0 {
                        b'+' as c_int
                    } else {
                        b'-' as c_int
                    },
                    if IS_SUFFIX_FM((*n).suffix) { 0 } else { 2 },
                    abs((*tm).tm_gmtoff as c_int) / SECS_PER_HOUR
                );
                s = s.add(strlen(s));
                if abs((*tm).tm_gmtoff as c_int) % SECS_PER_HOUR != 0 {
                    sprintf!(
                        s,
                        ":%02d",
                        (abs((*tm).tm_gmtoff as c_int) % SECS_PER_HOUR) / SECS_PER_MINUTE
                    );
                    s = s.add(strlen(s));
                }
            }
            DCH_A_D | DCH_B_C => {
                INVALID_FOR_INTERVAL!(is_interval);
                strcpy(
                    s,
                    if (*tm).tm_year <= 0 {
                        B_C_STR.as_ptr()
                    } else {
                        A_D_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_AD | DCH_BC => {
                INVALID_FOR_INTERVAL!(is_interval);
                strcpy(
                    s,
                    if (*tm).tm_year <= 0 {
                        BC_STR.as_ptr()
                    } else {
                        AD_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_a_d | DCH_b_c => {
                INVALID_FOR_INTERVAL!(is_interval);
                strcpy(
                    s,
                    if (*tm).tm_year <= 0 {
                        b_c_STR.as_ptr()
                    } else {
                        a_d_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_ad | DCH_bc => {
                INVALID_FOR_INTERVAL!(is_interval);
                strcpy(
                    s,
                    if (*tm).tm_year <= 0 {
                        bc_STR.as_ptr()
                    } else {
                        ad_STR.as_ptr()
                    },
                );
                s = s.add(strlen(s));
            }
            DCH_MONTH => 'case: {
                INVALID_FOR_INTERVAL!(is_interval);
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_toupper_z(
                        *(&raw const localized_full_months)
                            .cast::<*mut c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -9 },
                        asc_toupper_z(*months_full.0.as_ptr().offset(((*tm).tm_mon - 1) as isize))
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_Month => 'case: {
                INVALID_FOR_INTERVAL!(is_interval);
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_initcap_z(
                        *(&raw const localized_full_months)
                            .cast::<*mut c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -9 },
                        *months_full.0.as_ptr().offset(((*tm).tm_mon - 1) as isize)
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_month => 'case: {
                INVALID_FOR_INTERVAL!(is_interval);
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_tolower_z(
                        *(&raw const localized_full_months)
                            .cast::<*mut c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -9 },
                        asc_tolower_z(*months_full.0.as_ptr().offset(((*tm).tm_mon - 1) as isize))
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_MON => 'case: {
                INVALID_FOR_INTERVAL!(is_interval);
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_toupper_z(
                        *(&raw const localized_abbrev_months)
                            .cast::<*mut c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    strcpy(
                        s,
                        asc_toupper_z(
                            *(&raw const months)
                                .cast::<*const c_char>()
                                .offset(((*tm).tm_mon - 1) as isize),
                        ),
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_Mon => 'case: {
                INVALID_FOR_INTERVAL!(is_interval);
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_initcap_z(
                        *(&raw const localized_abbrev_months)
                            .cast::<*mut c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    strcpy(
                        s,
                        *(&raw const months)
                            .cast::<*const c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_mon => 'case: {
                INVALID_FOR_INTERVAL!(is_interval);
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_tolower_z(
                        *(&raw const localized_abbrev_months)
                            .cast::<*mut c_char>()
                            .offset(((*tm).tm_mon - 1) as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    strcpy(
                        s,
                        asc_tolower_z(
                            *(&raw const months)
                                .cast::<*const c_char>()
                                .offset(((*tm).tm_mon - 1) as isize),
                        ),
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_MM => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if (*tm).tm_mon >= 0 {
                        2
                    } else {
                        3
                    },
                    (*tm).tm_mon
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_DAY => {
                INVALID_FOR_INTERVAL!(is_interval);
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_toupper_z(
                        *(&raw const localized_full_days)
                            .cast::<*mut c_char>()
                            .offset((*tm).tm_wday as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -9 },
                        asc_toupper_z(
                            *(&raw const days)
                                .cast::<*const c_char>()
                                .offset((*tm).tm_wday as isize)
                        )
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_Day => {
                INVALID_FOR_INTERVAL!(is_interval);
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_initcap_z(
                        *(&raw const localized_full_days)
                            .cast::<*mut c_char>()
                            .offset((*tm).tm_wday as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -9 },
                        *(&raw const days)
                            .cast::<*const c_char>()
                            .offset((*tm).tm_wday as isize)
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_day => {
                INVALID_FOR_INTERVAL!(is_interval);
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_tolower_z(
                        *(&raw const localized_full_days)
                            .cast::<*mut c_char>()
                            .offset((*tm).tm_wday as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -9 },
                        asc_tolower_z(
                            *(&raw const days)
                                .cast::<*const c_char>()
                                .offset((*tm).tm_wday as isize)
                        )
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_DY => {
                INVALID_FOR_INTERVAL!(is_interval);
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_toupper_z(
                        *(&raw const localized_abbrev_days)
                            .cast::<*mut c_char>()
                            .offset((*tm).tm_wday as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    strcpy(
                        s,
                        asc_toupper_z(*days_short.0.as_ptr().offset((*tm).tm_wday as isize)),
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_Dy => {
                INVALID_FOR_INTERVAL!(is_interval);
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_initcap_z(
                        *(&raw const localized_abbrev_days)
                            .cast::<*mut c_char>()
                            .offset((*tm).tm_wday as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    strcpy(s, *days_short.0.as_ptr().offset((*tm).tm_wday as isize));
                }
                s = s.add(strlen(s));
            }
            DCH_dy => {
                INVALID_FOR_INTERVAL!(is_interval);
                if IS_SUFFIX_TM((*n).suffix) {
                    let str: *mut c_char = str_tolower_z(
                        *(&raw const localized_abbrev_days)
                            .cast::<*mut c_char>()
                            .offset((*tm).tm_wday as isize),
                        collid,
                    );

                    if strlen(str)
                        <= ((*(*n).key).len + TM_SUFFIX_LEN as usize) * DCH_MAX_ITEM_SIZ as usize
                    {
                        strcpy(s, str);
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                            errmsg!("localized string format value too long")
                        );
                    }
                } else {
                    strcpy(
                        s,
                        asc_tolower_z(*days_short.0.as_ptr().offset((*tm).tm_wday as isize)),
                    );
                }
                s = s.add(strlen(s));
            }
            DCH_DDD | DCH_IDDD => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) { 0 } else { 3 },
                    if (*(*n).key).id == DCH_DDD {
                        (*tm).tm_yday
                    } else {
                        date2isoyearday((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday)
                    }
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_DD => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) { 0 } else { 2 },
                    (*tm).tm_mday
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_D => {
                INVALID_FOR_INTERVAL!(is_interval);
                sprintf!(s, "%d", (*tm).tm_wday.wrapping_add(1));
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_ID => {
                INVALID_FOR_INTERVAL!(is_interval);
                sprintf!(s, "%d", if (*tm).tm_wday == 0 { 7 } else { (*tm).tm_wday });
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_WW => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) { 0 } else { 2 },
                    ((*tm).tm_yday.wrapping_sub(1) / 7).wrapping_add(1)
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_IW => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) { 0 } else { 2 },
                    date2isoweek((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday)
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_Q => 'case: {
                if (*tm).tm_mon == 0 {
                    break 'case;
                }
                sprintf!(s, "%d", ((*tm).tm_mon.wrapping_sub(1) / 3).wrapping_add(1));
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_CC => {
                if is_interval {
                    /* straight calculation */
                    i = (*tm).tm_year / 100;
                } else {
                    if (*tm).tm_year > 0 {
                        /* Century 20 == 1901 - 2000 */
                        i = ((*tm).tm_year - 1) / 100 + 1;
                    } else {
                        /* Century 6BC == 600BC - 501BC */
                        i = (*tm).tm_year / 100 - 1;
                    }
                }
                if i <= 99 && i >= -99 {
                    sprintf!(
                        s,
                        "%0*d",
                        if IS_SUFFIX_FM((*n).suffix) {
                            0
                        } else if i >= 0 {
                            2
                        } else {
                            3
                        },
                        i
                    );
                } else {
                    sprintf!(s, "%d", i);
                }
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_Y_YYY => {
                i = ADJUST_YEAR((*tm).tm_year, is_interval) / 1000;
                sprintf!(
                    s,
                    "%d,%03d",
                    i,
                    ADJUST_YEAR((*tm).tm_year, is_interval).wrapping_sub(i.wrapping_mul(1000))
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_YYYY | DCH_IYYY => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if ADJUST_YEAR((*tm).tm_year, is_interval) >= 0 {
                        4
                    } else {
                        5
                    },
                    if (*(*n).key).id == DCH_YYYY {
                        ADJUST_YEAR((*tm).tm_year, is_interval)
                    } else {
                        ADJUST_YEAR(
                            date2isoyear((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday),
                            is_interval,
                        )
                    }
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_YYY | DCH_IYY => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if ADJUST_YEAR((*tm).tm_year, is_interval) >= 0 {
                        3
                    } else {
                        4
                    },
                    (if (*(*n).key).id == DCH_YYY {
                        ADJUST_YEAR((*tm).tm_year, is_interval)
                    } else {
                        ADJUST_YEAR(
                            date2isoyear((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday),
                            is_interval,
                        )
                    }) % 1000
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_YY | DCH_IY => {
                sprintf!(
                    s,
                    "%0*d",
                    if IS_SUFFIX_FM((*n).suffix) {
                        0
                    } else if ADJUST_YEAR((*tm).tm_year, is_interval) >= 0 {
                        2
                    } else {
                        3
                    },
                    (if (*(*n).key).id == DCH_YY {
                        ADJUST_YEAR((*tm).tm_year, is_interval)
                    } else {
                        ADJUST_YEAR(
                            date2isoyear((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday),
                            is_interval,
                        )
                    }) % 100
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_Y | DCH_I => {
                sprintf!(
                    s,
                    "%1d",
                    (if (*(*n).key).id == DCH_Y {
                        ADJUST_YEAR((*tm).tm_year, is_interval)
                    } else {
                        ADJUST_YEAR(
                            date2isoyear((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday),
                            is_interval,
                        )
                    }) % 10
                );
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            /* DCH_RM falls through to DCH_rm: an or-pattern */
            DCH_RM | DCH_rm => 'case: {
                /*
                 * For intervals, values like '12 month' will be reduced to 0
                 * month and some years.  These should be processed.
                 */
                if (*tm).tm_mon == 0 && (*tm).tm_year == 0 {
                    break 'case;
                } else {
                    /* the C initializes mon to 0, which every branch below overwrites */
                    let mon: c_int;
                    /*
                     * The C names this local "months", shadowing datetime.h's
                     * months[]; a Rust let binding cannot shadow a static.
                     */
                    let months_: *const *const c_char;

                    if (*(*n).key).id == DCH_RM {
                        months_ = rm_months_upper.0.as_ptr();
                    } else {
                        months_ = rm_months_lower.0.as_ptr();
                    }

                    /*
                     * Compute the position in the roman-numeral array.  Note
                     * that the contents of the array are reversed, December
                     * being first and January last.
                     */
                    if (*tm).tm_mon == 0 {
                        /*
                         * This case is special, and tracks the case of full
                         * interval years.
                         */
                        mon = if (*tm).tm_year >= 0 {
                            0
                        } else {
                            MONTHS_PER_YEAR - 1
                        };
                    } else if (*tm).tm_mon < 0 {
                        /*
                         * Negative case.  In this case, the calculation is
                         * reversed, where -1 means December, -2 November,
                         * etc.
                         */
                        /* C: -1 * (tm->tm_mon + 1); tm_mon is negative here */
                        mon = -((*tm).tm_mon + 1);
                    } else {
                        /*
                         * Common case, with a strictly positive value.  The
                         * position in the array matches with the value of
                         * tm_mon.
                         */
                        mon = MONTHS_PER_YEAR - (*tm).tm_mon;
                    }

                    sprintf!(
                        s,
                        "%*s",
                        if IS_SUFFIX_FM((*n).suffix) { 0 } else { -4 },
                        *months_.offset(mon as isize)
                    );
                    s = s.add(strlen(s));
                }
            }
            DCH_W => {
                sprintf!(s, "%d", ((*tm).tm_mday.wrapping_sub(1) / 7).wrapping_add(1));
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            DCH_J => {
                sprintf!(s, "%d", date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday));
                if IS_SUFFIX_THth((*n).suffix) {
                    str_numth(s, s, SUFFIX_TH_TYPE((*n).suffix));
                }
                s = s.add(strlen(s));
            }
            _ => {}
        }
        n = n.add(1);
    }

    *s = b'\0' as c_char;
}

/*
 * Process the string 'in' as denoted by the array of FormatNodes 'node[]'.
 * The TmFromChar struct pointed to by 'out' is populated with the results.
 *
 * 'collid' identifies the collation to use, if needed.
 * 'std' specifies standard parsing mode.
 *
 * If escontext points to an ErrorSaveContext, data errors will be reported
 * by filling that struct; the caller must test SOFT_ERROR_OCCURRED() to see
 * whether an error occurred.  Otherwise, errors are thrown.
 *
 * Note: we currently don't have any to_interval() function, so there
 * is no need here for INVALID_FOR_INTERVAL checks.
 */
unsafe fn DCH_from_char(
    node: *mut FormatNode,
    in_: *const c_char,
    out: *mut TmFromChar,
    collid: Oid,
    std: bool,
    escontext: *mut Node,
) {
    pg_func!(DCH_from_char);
    let mut n: *mut FormatNode;
    let mut s: *const c_char;
    let mut len: c_int;
    let mut value: c_int = 0;
    let mut fx_mode: bool = std;

    /* number of extra skipped characters (more than given in format string) */
    let mut extra_skip: c_int = 0;

    /* cache localized days and months */
    cache_locale_time();

    n = node;
    s = in_;
    while (*n).type_ != NODE_TYPE_END && *s != b'\0' as c_char {
        /*
         * Ignore spaces at the beginning of the string and before fields when
         * not in FX (fixed width) mode.
         */
        if !fx_mode
            && ((*n).type_ != NODE_TYPE_ACTION || (*(*n).key).id != DCH_FX)
            && ((*n).type_ == NODE_TYPE_ACTION || n == node)
        {
            while *s != b'\0' as c_char && isspace(*s as c_uchar as c_int) != 0 {
                s = s.add(1);
                extra_skip = extra_skip.wrapping_add(1);
            }
        }

        if (*n).type_ == NODE_TYPE_SPACE || (*n).type_ == NODE_TYPE_SEPARATOR {
            if std {
                /*
                 * Standard mode requires strict matching between format
                 * string separators/spaces and input string.
                 */
                Assert!((*n).character[0] != 0 && (*n).character[1] == 0);

                if *s == (*n).character[0] {
                    s = s.add(1);
                } else {
                    /* ereturn(escontext,, ...): no dummy value in a void function */
                    errsave!(
                        escontext,
                        errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                        errmsg!(
                            "unmatched format separator \"%c\"",
                            (*n).character[0] as c_int
                        )
                    );
                    return;
                }
            } else if !fx_mode {
                /*
                 * In non FX (fixed format) mode one format string space or
                 * separator match to one space or separator in input string.
                 * Or match nothing if there is no space or separator in the
                 * current position of input string.
                 */
                extra_skip = extra_skip.wrapping_sub(1);
                if isspace(*s as c_uchar as c_int) != 0 || is_separator_char(s) {
                    s = s.add(1);
                    extra_skip = extra_skip.wrapping_add(1);
                }
            } else {
                /*
                 * In FX mode, on format string space or separator we consume
                 * exactly one character from input string.  Notice we don't
                 * insist that the consumed character match the format's
                 * character.
                 */
                s = s.offset(pg_mblen_cstr(s) as isize);
            }
            n = n.add(1);
            continue;
        } else if (*n).type_ != NODE_TYPE_ACTION {
            /*
             * Text character, so consume one character from input string.
             * Notice we don't insist that the consumed character match the
             * format's character.
             */
            if !fx_mode {
                /*
                 * In non FX mode we might have skipped some extra characters
                 * (more than specified in format string) before.  In this
                 * case we don't skip input string character, because it might
                 * be part of field.
                 */
                if extra_skip > 0 {
                    extra_skip -= 1;
                } else {
                    s = s.offset(pg_mblen_cstr(s) as isize);
                }
            } else {
                let chlen: c_int = pg_mblen_cstr(s);

                /*
                 * Standard mode requires strict match of format characters.
                 */
                if std
                    && (*n).type_ == NODE_TYPE_CHAR
                    && strncmp(
                        s,
                        (&raw const (*n).character).cast::<c_char>(),
                        chlen as usize,
                    ) != 0
                {
                    /* ereturn(escontext,, ...): no dummy value in a void function */
                    errsave!(
                        escontext,
                        errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                        errmsg!(
                            "unmatched format character \"%s\"",
                            (&raw const (*n).character).cast::<c_char>()
                        )
                    );
                    return;
                }

                s = s.offset(chlen as isize);
            }
            n = n.add(1);
            continue;
        }

        if !from_char_set_mode(out, (*(*n).key).date_mode, escontext) {
            return;
        }

        match (*(*n).key).id {
            DCH_FX => {
                fx_mode = true;
            }
            DCH_A_M | DCH_P_M | DCH_a_m | DCH_p_m => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    ampm_strings_long.0.as_ptr(),
                    null_mut(),
                    InvalidOid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).pm, value % 2, n, escontext) {
                    return;
                }
                (*out).clock_12_hour = true;
            }
            DCH_AM | DCH_PM | DCH_am | DCH_pm => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    ampm_strings.0.as_ptr(),
                    null_mut(),
                    InvalidOid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).pm, value % 2, n, escontext) {
                    return;
                }
                (*out).clock_12_hour = true;
            }
            DCH_HH | DCH_HH12 => {
                if from_char_parse_int_len(&raw mut (*out).hh, &raw mut s, 2, n, escontext) < 0 {
                    return;
                }
                (*out).clock_12_hour = true;
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_HH24 => {
                if from_char_parse_int_len(&raw mut (*out).hh, &raw mut s, 2, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_MI => {
                if from_char_parse_int(&raw mut (*out).mi, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_SS => {
                if from_char_parse_int(&raw mut (*out).ss, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_MS => {
                /* millisecond */
                len = from_char_parse_int_len(&raw mut (*out).ms, &raw mut s, 3, n, escontext);
                if len < 0 {
                    return;
                }

                /*
                 * 25 is 0.25 and 250 is 0.25 too; 025 is 0.025 and not 0.25
                 */
                (*out).ms = (*out).ms.wrapping_mul(if len == 1 {
                    100
                } else if len == 2 {
                    10
                } else {
                    1
                });

                SKIP_THth!(s, (*n).suffix);
            }
            /*
             * DCH_FF1..DCH_FF6 fall through to DCH_US: an or-pattern, with
             * the FFn-only statement under a test of the id.
             */
            DCH_FF1 | DCH_FF2 | DCH_FF3 | DCH_FF4 | DCH_FF5 | DCH_FF6 | DCH_US => {
                if (*(*n).key).id != DCH_US {
                    (*out).ff = (*(*n).key).id - DCH_FF1 + 1;
                }
                /* microsecond */
                len = from_char_parse_int_len(
                    &raw mut (*out).us,
                    &raw mut s,
                    if (*(*n).key).id == DCH_US {
                        6
                    } else {
                        (*out).ff as usize
                    },
                    n,
                    escontext,
                );
                if len < 0 {
                    return;
                }

                (*out).us = (*out).us.wrapping_mul(if len == 1 {
                    100000
                } else if len == 2 {
                    10000
                } else if len == 3 {
                    1000
                } else if len == 4 {
                    100
                } else if len == 5 {
                    10
                } else {
                    1
                });

                SKIP_THth!(s, (*n).suffix);
            }
            DCH_SSSS => {
                if from_char_parse_int(&raw mut (*out).ssss, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            /*
             * DCH_tz and DCH_TZ fall through to DCH_OF unless they matched an
             * abbreviation: an or-pattern, with the TZ-only part under a test
             * of the id, leaving the case with break 'case.
             */
            DCH_tz | DCH_TZ | DCH_OF => 'case: {
                if (*(*n).key).id != DCH_OF {
                    let tzlen: c_int;

                    tzlen = DecodeTimezoneAbbrevPrefix(
                        s,
                        &raw mut (*out).gmtoffset,
                        &raw mut (*out).tzp,
                    );
                    if tzlen > 0 {
                        (*out).has_tz = true;
                        /* we only need the zone abbrev for DYNTZ case */
                        if !(*out).tzp.is_null() {
                            (*out).abbrev = pnstrdup(s, tzlen as Size);
                        }
                        (*out).tzsign = 0; /* drop any earlier TZH/TZM info */
                        s = s.offset(tzlen as isize);
                        break 'case;
                    } else if isalpha(*s as c_uchar as c_int) != 0 {
                        /*
                         * It doesn't match any abbreviation, but it starts
                         * with a letter.  OF format certainly won't succeed;
                         * assume it's a misspelled abbreviation and complain
                         * accordingly.
                         */
                        /* ereturn(escontext,, ...): no dummy value in a void function */
                        errsave!(
                            escontext,
                            errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                            errmsg!("invalid value \"%s\" for \"%s\"", s, (*(*n).key).name),
                            errdetail!("Time zone abbreviation is not recognized.")
                        );
                        return;
                    }
                    /* otherwise parse it like OF */
                }
                /* OF is equivalent to TZH or TZH:TZM */
                /* see TZH comments below */
                if *s == b'+' as c_char || *s == b'-' as c_char || *s == b' ' as c_char {
                    (*out).tzsign = if *s == b'-' as c_char { -1 } else { 1 };
                    s = s.add(1);
                } else {
                    if extra_skip > 0 && *s.sub(1) == b'-' as c_char {
                        (*out).tzsign = -1;
                    } else {
                        (*out).tzsign = 1;
                    }
                }
                if from_char_parse_int_len(&raw mut (*out).tzh, &raw mut s, 2, n, escontext) < 0 {
                    return;
                }
                if *s == b':' as c_char {
                    s = s.add(1);
                    if from_char_parse_int_len(&raw mut (*out).tzm, &raw mut s, 2, n, escontext) < 0
                    {
                        return;
                    }
                }
            }
            DCH_TZH => {
                /*
                 * Value of TZH might be negative.  And the issue is that we
                 * might swallow minus sign as the separator.  So, if we have
                 * skipped more characters than specified in the format
                 * string, then we consider prepending last skipped minus to
                 * TZH.
                 */
                if *s == b'+' as c_char || *s == b'-' as c_char || *s == b' ' as c_char {
                    (*out).tzsign = if *s == b'-' as c_char { -1 } else { 1 };
                    s = s.add(1);
                } else {
                    if extra_skip > 0 && *s.sub(1) == b'-' as c_char {
                        (*out).tzsign = -1;
                    } else {
                        (*out).tzsign = 1;
                    }
                }

                if from_char_parse_int_len(&raw mut (*out).tzh, &raw mut s, 2, n, escontext) < 0 {
                    return;
                }
            }
            DCH_TZM => {
                /* assign positive timezone sign if TZH was not seen before */
                if (*out).tzsign == 0 {
                    (*out).tzsign = 1;
                }
                if from_char_parse_int_len(&raw mut (*out).tzm, &raw mut s, 2, n, escontext) < 0 {
                    return;
                }
            }
            DCH_A_D | DCH_B_C | DCH_a_d | DCH_b_c => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    adbc_strings_long.0.as_ptr(),
                    null_mut(),
                    InvalidOid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).bc, value % 2, n, escontext) {
                    return;
                }
            }
            DCH_AD | DCH_BC | DCH_ad | DCH_bc => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    adbc_strings.0.as_ptr(),
                    null_mut(),
                    InvalidOid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).bc, value % 2, n, escontext) {
                    return;
                }
            }
            DCH_MONTH | DCH_Month | DCH_month => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    months_full.0.as_ptr(),
                    if IS_SUFFIX_TM((*n).suffix) {
                        (&raw mut localized_full_months).cast::<*mut c_char>()
                    } else {
                        null_mut()
                    },
                    collid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).mm, value + 1, n, escontext) {
                    return;
                }
            }
            DCH_MON | DCH_Mon | DCH_mon => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    (&raw const months).cast::<*const c_char>(),
                    if IS_SUFFIX_TM((*n).suffix) {
                        (&raw mut localized_abbrev_months).cast::<*mut c_char>()
                    } else {
                        null_mut()
                    },
                    collid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).mm, value + 1, n, escontext) {
                    return;
                }
            }
            DCH_MM => {
                if from_char_parse_int(&raw mut (*out).mm, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_DAY | DCH_Day | DCH_day => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    (&raw const days).cast::<*const c_char>(),
                    if IS_SUFFIX_TM((*n).suffix) {
                        (&raw mut localized_full_days).cast::<*mut c_char>()
                    } else {
                        null_mut()
                    },
                    collid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).d, value, n, escontext) {
                    return;
                }
                (*out).d = (*out).d.wrapping_add(1);
            }
            DCH_DY | DCH_Dy | DCH_dy => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    days_short.0.as_ptr(),
                    if IS_SUFFIX_TM((*n).suffix) {
                        (&raw mut localized_abbrev_days).cast::<*mut c_char>()
                    } else {
                        null_mut()
                    },
                    collid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).d, value, n, escontext) {
                    return;
                }
                (*out).d = (*out).d.wrapping_add(1);
            }
            DCH_DDD => {
                if from_char_parse_int(&raw mut (*out).ddd, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_IDDD => {
                if from_char_parse_int_len(&raw mut (*out).ddd, &raw mut s, 3, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_DD => {
                if from_char_parse_int(&raw mut (*out).dd, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_D => {
                if from_char_parse_int(&raw mut (*out).d, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_ID => {
                if from_char_parse_int_len(&raw mut (*out).d, &raw mut s, 1, n, escontext) < 0 {
                    return;
                }
                /* Shift numbering to match Gregorian where Sunday = 1 */
                (*out).d = (*out).d.wrapping_add(1);
                if (*out).d > 7 {
                    (*out).d = 1;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_WW | DCH_IW => {
                if from_char_parse_int(&raw mut (*out).ww, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_Q => {
                /*
                 * We ignore 'Q' when converting to date because it is unclear
                 * which date in the quarter to use, and some people specify
                 * both quarter and month, so if it was honored it might
                 * conflict with the supplied month. That is also why we don't
                 * throw an error.
                 *
                 * We still parse the source string for an integer, but it
                 * isn't stored anywhere in 'out'.
                 */
                if from_char_parse_int(null_mut(), &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_CC => {
                if from_char_parse_int(&raw mut (*out).cc, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_Y_YYY => {
                let matched: c_int;
                let mut years: c_int = 0;
                let mut millennia: c_int = 0;
                let mut nch: c_int = 0;

                matched = sscanf(
                    s,
                    c"%d,%03d%n".as_ptr(),
                    &raw mut millennia,
                    &raw mut years,
                    &raw mut nch,
                );
                if matched < 2 {
                    /* ereturn(escontext,, ...): no dummy value in a void function */
                    errsave!(
                        escontext,
                        errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                        errmsg!("invalid value \"%s\" for \"%s\"", s, c"Y,YYY".as_ptr())
                    );
                    return;
                }

                /* years += (millennia * 1000); */
                if pg_mul_s32_overflow(millennia, 1000, &raw mut millennia)
                    || pg_add_s32_overflow(years, millennia, &raw mut years)
                {
                    /* ereturn(escontext,, ...): no dummy value in a void function */
                    errsave!(
                        escontext,
                        errcode(ERRCODE_DATETIME_FIELD_OVERFLOW),
                        errmsg!(
                            "value for \"%s\" in source string is out of range",
                            c"Y,YYY".as_ptr()
                        )
                    );
                    return;
                }

                if !from_char_set_int(&raw mut (*out).year, years, n, escontext) {
                    return;
                }
                (*out).yysz = 4;
                s = s.offset(nch as isize);
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_YYYY | DCH_IYYY => {
                if from_char_parse_int(&raw mut (*out).year, &raw mut s, n, escontext) < 0 {
                    return;
                }
                (*out).yysz = 4;
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_YYY | DCH_IYY => {
                len = from_char_parse_int(&raw mut (*out).year, &raw mut s, n, escontext);
                if len < 0 {
                    return;
                }
                if len < 4 {
                    (*out).year = adjust_partial_year_to_2020((*out).year);
                }
                (*out).yysz = 3;
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_YY | DCH_IY => {
                len = from_char_parse_int(&raw mut (*out).year, &raw mut s, n, escontext);
                if len < 0 {
                    return;
                }
                if len < 4 {
                    (*out).year = adjust_partial_year_to_2020((*out).year);
                }
                (*out).yysz = 2;
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_Y | DCH_I => {
                len = from_char_parse_int(&raw mut (*out).year, &raw mut s, n, escontext);
                if len < 0 {
                    return;
                }
                if len < 4 {
                    (*out).year = adjust_partial_year_to_2020((*out).year);
                }
                (*out).yysz = 1;
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_RM | DCH_rm => {
                if !from_char_seq_search(
                    &raw mut value,
                    &raw mut s,
                    rm_months_lower.0.as_ptr(),
                    null_mut(),
                    InvalidOid,
                    n,
                    escontext,
                ) {
                    return;
                }
                if !from_char_set_int(&raw mut (*out).mm, MONTHS_PER_YEAR - value, n, escontext) {
                    return;
                }
            }
            DCH_W => {
                if from_char_parse_int(&raw mut (*out).w, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            DCH_J => {
                if from_char_parse_int(&raw mut (*out).j, &raw mut s, n, escontext) < 0 {
                    return;
                }
                SKIP_THth!(s, (*n).suffix);
            }
            _ => {}
        }

        /* Ignore all spaces after fields */
        if !fx_mode {
            extra_skip = 0;
            while *s != b'\0' as c_char && isspace(*s as c_uchar as c_int) != 0 {
                s = s.add(1);
                extra_skip = extra_skip.wrapping_add(1);
            }
        }
        n = n.add(1);
    }

    /*
     * Standard parsing mode doesn't allow unmatched format patterns or
     * trailing characters in the input string.
     */
    if std {
        if (*n).type_ != NODE_TYPE_END {
            /* ereturn(escontext,, ...): no dummy value in a void function */
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!("input string is too short for datetime format")
            );
            return;
        }

        while *s != b'\0' as c_char && isspace(*s as c_uchar as c_int) != 0 {
            s = s.add(1);
        }

        if *s != b'\0' as c_char {
            /* ereturn(escontext,, ...): no dummy value in a void function */
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                errmsg!("trailing characters remain in input string after datetime format")
            );
            return;
        }
    }
}

/*
 * The invariant for DCH cache entry management is that DCHCounter is equal
 * to the maximum age value among the existing entries, and we increment it
 * whenever an access occurs.  If we approach overflow, deal with that by
 * halving all the age values, so that we retain a fairly accurate idea of
 * which entries are oldest.
 */
#[inline]
unsafe fn DCH_prevent_counter_overflow() {
    if DCHCounter >= (INT_MAX - 1) {
        let DCHCache_p: *mut *mut DCHCacheEntry = (&raw mut DCHCache).cast::<*mut DCHCacheEntry>();
        let mut i: c_int = 0;
        while i < n_DCHCache {
            (**DCHCache_p.add(i as usize)).age >>= 1;
            i += 1;
        }
        DCHCounter >>= 1;
    }
}

/*
 * Get mask of date/time/zone components present in format nodes.
 */
unsafe fn DCH_datetime_type(node: *mut FormatNode) -> c_int {
    let mut flags: c_int = 0;

    let mut n: *mut FormatNode = node;
    while (*n).type_ != NODE_TYPE_END {
        if (*n).type_ != NODE_TYPE_ACTION {
            n = n.add(1);
            continue;
        }

        match (*(*n).key).id {
            DCH_FX => {}
            DCH_A_M | DCH_P_M | DCH_a_m | DCH_p_m | DCH_AM | DCH_PM | DCH_am | DCH_pm | DCH_HH
            | DCH_HH12 | DCH_HH24 | DCH_MI | DCH_SS | DCH_MS /* millisecond */
            | DCH_US /* microsecond */ | DCH_FF1 | DCH_FF2 | DCH_FF3 | DCH_FF4 | DCH_FF5
            | DCH_FF6 | DCH_SSSS => {
                flags |= DCH_TIMED;
            }
            DCH_tz | DCH_TZ | DCH_OF | DCH_TZH | DCH_TZM => {
                flags |= DCH_ZONED;
            }
            DCH_A_D | DCH_B_C | DCH_a_d | DCH_b_c | DCH_AD | DCH_BC | DCH_ad | DCH_bc
            | DCH_MONTH | DCH_Month | DCH_month | DCH_MON | DCH_Mon | DCH_mon | DCH_MM
            | DCH_DAY | DCH_Day | DCH_day | DCH_DY | DCH_Dy | DCH_dy | DCH_DDD | DCH_IDDD
            | DCH_DD | DCH_D | DCH_ID | DCH_WW | DCH_Q | DCH_CC | DCH_Y_YYY | DCH_YYYY
            | DCH_IYYY | DCH_YYY | DCH_IYY | DCH_YY | DCH_IY | DCH_Y | DCH_I | DCH_RM
            | DCH_rm | DCH_W | DCH_J => {
                flags |= DCH_DATED;
            }
            _ => {}
        }
        n = n.add(1);
    }

    flags
}

/* select a DCHCacheEntry to hold the given format picture */
unsafe fn DCH_cache_getnew(str: *const c_char, std: bool) -> *mut DCHCacheEntry {
    pg_func!(DCH_cache_getnew);
    let DCHCache_p: *mut *mut DCHCacheEntry = (&raw mut DCHCache).cast::<*mut DCHCacheEntry>();
    let mut ent: *mut DCHCacheEntry;

    /* Ensure we can advance DCHCounter below */
    DCH_prevent_counter_overflow();

    /*
     * If cache is full, remove oldest entry (or recycle first not-valid one)
     */
    if n_DCHCache >= DCH_CACHE_ENTRIES {
        let mut old: *mut DCHCacheEntry = *DCHCache_p.add(0);

        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(DEBUG_elog_output, "cache is full (%d)", n_DCHCache);
        if (*old).valid {
            let mut i: c_int = 1;
            while i < DCH_CACHE_ENTRIES {
                ent = *DCHCache_p.add(i as usize);
                if !(*ent).valid {
                    old = ent;
                    break;
                }
                if (*ent).age < (*old).age {
                    old = ent;
                }
                i += 1;
            }
        }
        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(
            DEBUG_elog_output,
            "OLD: '%s' AGE: %d",
            (&raw const (*old).str).cast::<c_char>(),
            (*old).age
        );
        (*old).valid = false;
        strlcpy(
            (&raw mut (*old).str).cast::<c_char>(),
            str,
            (DCH_CACHE_SIZE + 1) as _,
        );
        DCHCounter += 1;
        (*old).age = DCHCounter;
        /* caller is expected to fill format, then set valid */
        return old;
    } else {
        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(DEBUG_elog_output, "NEW (%d)", n_DCHCache);
        Assert!((*DCHCache_p.add(n_DCHCache as usize)).is_null());
        ent = MemoryContextAllocZero(TopMemoryContext, size_of::<DCHCacheEntry>())
            as *mut DCHCacheEntry;
        *DCHCache_p.add(n_DCHCache as usize) = ent;
        (*ent).valid = false;
        strlcpy(
            (&raw mut (*ent).str).cast::<c_char>(),
            str,
            (DCH_CACHE_SIZE + 1) as _,
        );
        (*ent).std = std;
        DCHCounter += 1;
        (*ent).age = DCHCounter;
        /* caller is expected to fill format, then set valid */
        n_DCHCache += 1;
        return ent;
    }
}

/* look for an existing DCHCacheEntry matching the given format picture */
unsafe fn DCH_cache_search(str: *const c_char, std: bool) -> *mut DCHCacheEntry {
    let DCHCache_p: *mut *mut DCHCacheEntry = (&raw mut DCHCache).cast::<*mut DCHCacheEntry>();

    /* Ensure we can advance DCHCounter below */
    DCH_prevent_counter_overflow();

    let mut i: c_int = 0;
    while i < n_DCHCache {
        let ent: *mut DCHCacheEntry = *DCHCache_p.add(i as usize);

        if (*ent).valid
            && strcmp((&raw const (*ent).str).cast::<c_char>(), str) == 0
            && (*ent).std == std
        {
            DCHCounter += 1;
            (*ent).age = DCHCounter;
            return ent;
        }
        i += 1;
    }

    null_mut()
}

/* Find or create a DCHCacheEntry for the given format picture */
unsafe fn DCH_cache_fetch(str: *const c_char, std: bool) -> *mut DCHCacheEntry {
    let mut ent: *mut DCHCacheEntry;

    ent = DCH_cache_search(str, std);
    if ent.is_null() {
        /*
         * Not in the cache, must run parser and save a new format-picture to
         * the cache.  Do not mark the cache entry valid until parsing
         * succeeds.
         */
        ent = DCH_cache_getnew(str, std);

        parse_format(
            (&raw mut (*ent).format).cast::<FormatNode>(),
            str,
            DCH_keywords.as_ptr(),
            DCH_suff.as_ptr(),
            DCH_index.as_ptr(),
            (DCH_FLAG | if std { STD_FLAG } else { 0 }) as uint32,
            null_mut(),
        );

        (*ent).valid = true;
    }
    ent
}

/*
 * Format a date/time or interval into a string according to fmt.
 * We parse fmt into a list of FormatNodes.  This is then passed to DCH_to_char
 * for formatting.
 */
unsafe fn datetime_to_char_body(
    tmtc: *mut TmToChar,
    fmt: *const text,
    is_interval: bool,
    collid: Oid,
) -> *mut text {
    let format: *mut FormatNode;
    let fmt_str: *mut c_char;
    let result: *mut c_char;
    let incache: bool;
    let fmt_len: usize;
    let res: *mut text;

    /*
     * Convert fmt to C string
     */
    fmt_str = text_to_cstring(fmt);
    fmt_len = strlen(fmt_str);

    /*
     * Allocate workspace for result as C string
     */
    result = palloc(mul_size(fmt_len, DCH_MAX_ITEM_SIZ as Size).wrapping_add(1)) as *mut c_char;
    *result = b'\0' as c_char;

    if fmt_len > DCH_CACHE_SIZE {
        /*
         * Allocate new memory if format picture is bigger than static cache
         * and do not use cache (call parser always)
         */
        incache = false;

        format = palloc_array::<FormatNode>(fmt_len.wrapping_add(1));

        parse_format(
            format,
            fmt_str,
            DCH_keywords.as_ptr(),
            DCH_suff.as_ptr(),
            DCH_index.as_ptr(),
            DCH_FLAG as uint32,
            null_mut(),
        );
    } else {
        /*
         * Use cache buffers
         */
        let ent: *mut DCHCacheEntry = DCH_cache_fetch(fmt_str, false);

        incache = true;
        format = (&raw mut (*ent).format).cast::<FormatNode>();
    }

    /* The real work is here */
    DCH_to_char(format, is_interval, tmtc, result, collid);

    if !incache {
        pfree(format as *mut c_void);
    }

    pfree(fmt_str as *mut c_void);

    /* convert C-string result to TEXT format */
    res = cstring_to_text(result);

    pfree(result as *mut c_void);
    res
}

/****************************************************************************
 *				Public routines
 ***************************************************************************/

/*
 * TIMESTAMP to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_to_char(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_to_char);
    let dt: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let res: *mut text;
    let mut tmtc = MaybeUninit::<TmToChar>::uninit();
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tt: *mut pg_tm = tt.as_mut_ptr();
    let tm: *mut fmt_tm;
    let thisdate: c_int;

    if VARSIZE_ANY_EXHDR(fmt) == 0 || TIMESTAMP_NOT_FINITE(dt) {
        PG_RETURN_NULL!(fcinfo);
    }

    ZERO_tmtc(tmtc.as_mut_ptr());
    tm = tmtcTm(tmtc.as_mut_ptr());

    if timestamp2tm(
        dt,
        null_mut(),
        tt,
        tmtcFsec(tmtc.as_mut_ptr()),
        null_mut(),
        null_mut(),
    ) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    /* calculate wday and yday, because timestamp2tm doesn't */
    thisdate = date2j((*tt).tm_year, (*tt).tm_mon, (*tt).tm_mday);
    (*tt).tm_wday = thisdate.wrapping_add(1) % 7;
    (*tt).tm_yday = thisdate
        .wrapping_sub(date2j((*tt).tm_year, 1, 1))
        .wrapping_add(1);

    COPY_tm(tm, tt);

    res = datetime_to_char_body(tmtc.as_mut_ptr(), fmt, false, PG_GET_COLLATION(fcinfo));
    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_to_char(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_to_char);
    let dt: TimestampTz = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let res: *mut text;
    let mut tmtc = MaybeUninit::<TmToChar>::uninit();
    let mut tz: c_int = 0;
    let mut tt = MaybeUninit::<pg_tm>::uninit();
    let tt: *mut pg_tm = tt.as_mut_ptr();
    let tm: *mut fmt_tm;
    let thisdate: c_int;

    if VARSIZE_ANY_EXHDR(fmt) == 0 || TIMESTAMP_NOT_FINITE(dt) {
        PG_RETURN_NULL!(fcinfo);
    }

    ZERO_tmtc(tmtc.as_mut_ptr());
    tm = tmtcTm(tmtc.as_mut_ptr());

    if timestamp2tm(
        dt,
        &raw mut tz,
        tt,
        tmtcFsec(tmtc.as_mut_ptr()),
        tmtcTzn(tmtc.as_mut_ptr()),
        null_mut(),
    ) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    /* calculate wday and yday, because timestamp2tm doesn't */
    thisdate = date2j((*tt).tm_year, (*tt).tm_mon, (*tt).tm_mday);
    (*tt).tm_wday = thisdate.wrapping_add(1) % 7;
    (*tt).tm_yday = thisdate
        .wrapping_sub(date2j((*tt).tm_year, 1, 1))
        .wrapping_add(1);

    COPY_tm(tm, tt);

    res = datetime_to_char_body(tmtc.as_mut_ptr(), fmt, false, PG_GET_COLLATION(fcinfo));
    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(res)
}

/*
 * INTERVAL to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn interval_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let it: *mut Interval = PG_GETARG_INTERVAL_P(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let res: *mut text;
    let mut tmtc = MaybeUninit::<TmToChar>::uninit();
    let tm: *mut fmt_tm;
    let mut tt = MaybeUninit::<pg_itm>::uninit();
    let itm: *mut pg_itm = tt.as_mut_ptr();

    if VARSIZE_ANY_EXHDR(fmt) == 0 || INTERVAL_NOT_FINITE(it) {
        PG_RETURN_NULL!(fcinfo);
    }

    ZERO_tmtc(tmtc.as_mut_ptr());
    tm = tmtcTm(tmtc.as_mut_ptr());

    interval2itm(*it, itm);
    (*tmtc.as_mut_ptr()).fsec = (*itm).tm_usec;
    (*tm).tm_sec = (*itm).tm_sec;
    (*tm).tm_min = (*itm).tm_min;
    (*tm).tm_hour = (*itm).tm_hour;
    (*tm).tm_mday = (*itm).tm_mday;
    (*tm).tm_mon = (*itm).tm_mon;
    (*tm).tm_year = (*itm).tm_year;

    /* wday is meaningless, yday approximates the total span in days */
    (*tm).tm_yday = (*tm)
        .tm_year
        .wrapping_mul(MONTHS_PER_YEAR)
        .wrapping_add((*tm).tm_mon)
        .wrapping_mul(DAYS_PER_MONTH)
        .wrapping_add((*tm).tm_mday);

    res = datetime_to_char_body(tmtc.as_mut_ptr(), fmt, true, PG_GET_COLLATION(fcinfo));
    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(res)
}

/*
 * TO_TIMESTAMP()
 *
 * Make Timestamp from date_str which is formatted at argument 'fmt'
 * ( to_timestamp is reverse to_char() )
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(to_timestamp);
    let date_txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mut result: Timestamp = 0;
    let mut tz: c_int;
    let mut tm = MaybeUninit::<pg_tm>::uninit();
    let mut ftz = MaybeUninit::<fmt_tz>::uninit();
    let mut fsec: fsec_t = 0;
    let mut fprec: c_int = 0;

    do_to_timestamp(
        date_txt,
        fmt,
        collid,
        false,
        tm.as_mut_ptr(),
        &raw mut fsec,
        ftz.as_mut_ptr(),
        &raw mut fprec,
        null_mut(),
        null_mut(),
    );

    /* Use the specified time zone, if any. */
    if (*ftz.as_ptr()).has_tz {
        tz = (*ftz.as_ptr()).gmtoffset;
    } else {
        tz = DetermineTimeZoneOffset(tm.as_mut_ptr(), session_timezone);
    }

    if tm2timestamp(tm.as_mut_ptr(), fsec, &raw mut tz, &raw mut result) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("timestamp out of range")
        );
    }

    /* Use the specified fractional precision, if any. */
    if fprec != 0 {
        AdjustTimestampForTypmod(&raw mut result, fprec, null_mut());
    }

    TimestampGetDatum(result)
}

/*
 * TO_DATE
 *	Make Date from date_str which is formatted at argument 'fmt'
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_date(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(to_date);
    let date_txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let result: DateADT;
    let mut tm = MaybeUninit::<pg_tm>::uninit();
    let mut ftz = MaybeUninit::<fmt_tz>::uninit();
    let mut fsec: fsec_t = 0;

    do_to_timestamp(
        date_txt,
        fmt,
        collid,
        false,
        tm.as_mut_ptr(),
        &raw mut fsec,
        ftz.as_mut_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
    );
    let tm: *mut pg_tm = tm.as_mut_ptr();

    /* Prevent overflow in Julian-day routines */
    if !IS_VALID_JULIAN((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range: \"%s\"", text_to_cstring(date_txt))
        );
    }

    result = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) - POSTGRES_EPOCH_JDATE;

    /* Now check for just-out-of-range dates */
    if !IS_VALID_DATE(result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
            errmsg!("date out of range: \"%s\"", text_to_cstring(date_txt))
        );
    }

    DateADTGetDatum(result)
}

/*
 * Convert the 'date_txt' input to a datetime type using argument 'fmt'
 * as a format string.  The collation 'collid' may be used for case-folding
 * rules in some cases.  'strict' specifies standard parsing mode.
 *
 * The actual data type (returned in 'typid', 'typmod') is determined by
 * the presence of date/time/zone components in the format string.
 *
 * When a timezone component is present, the corresponding offset is
 * returned in '*tz'.
 *
 * If escontext points to an ErrorSaveContext, data errors will be reported
 * by filling that struct; the caller must test SOFT_ERROR_OCCURRED() to see
 * whether an error occurred.  Otherwise, errors are thrown.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_datetime(
    date_txt: *mut text,
    fmt: *mut text,
    collid: Oid,
    strict: bool,
    typid: *mut Oid,
    typmod: *mut int32,
    tz: *mut c_int,
    escontext: *mut Node,
) -> Datum {
    pg_func!(parse_datetime);
    let mut tm = MaybeUninit::<pg_tm>::uninit();
    let mut ftz = MaybeUninit::<fmt_tz>::uninit();
    let mut fsec: fsec_t = 0;
    let mut fprec: c_int = 0;
    let mut flags: uint32 = 0;

    if !do_to_timestamp(
        date_txt,
        fmt,
        collid,
        strict,
        tm.as_mut_ptr(),
        &raw mut fsec,
        ftz.as_mut_ptr(),
        &raw mut fprec,
        &raw mut flags,
        escontext,
    ) {
        return 0 as Datum;
    }
    let tm: *mut pg_tm = tm.as_mut_ptr();
    let ftz: *mut fmt_tz = ftz.as_mut_ptr();

    *typmod = if fprec != 0 { fprec } else { -1 }; /* fractional part precision */

    if (flags & DCH_DATED as uint32) != 0 {
        if (flags & DCH_TIMED as uint32) != 0 {
            if (flags & DCH_ZONED as uint32) != 0 {
                let mut result: TimestampTz = 0;

                if (*ftz).has_tz {
                    *tz = (*ftz).gmtoffset;
                } else {
                    /*
                     * Time zone is present in format string, but not in input
                     * string.  Assuming do_to_timestamp() triggers no error
                     * this should be possible only in non-strict case.
                     */
                    Assert!(!strict);

                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                        errmsg!("missing time zone in input string for type timestamptz")
                    );
                }

                if tm2timestamp(tm, fsec, tz, &raw mut result) != 0 {
                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("timestamptz out of range")
                    );
                }

                AdjustTimestampForTypmod(&raw mut result, *typmod, escontext);

                *typid = TIMESTAMPTZOID as Oid;
                return TimestampTzGetDatum(result);
            } else {
                let mut result: Timestamp = 0;

                if tm2timestamp(tm, fsec, null_mut(), &raw mut result) != 0 {
                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("timestamp out of range")
                    );
                }

                AdjustTimestampForTypmod(&raw mut result, *typmod, escontext);

                *typid = TIMESTAMPOID as Oid;
                return TimestampGetDatum(result);
            }
        } else {
            if (flags & DCH_ZONED as uint32) != 0 {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                    errmsg!("datetime format is zoned but not timed")
                );
            } else {
                let result: DateADT;

                /* Prevent overflow in Julian-day routines */
                if !IS_VALID_JULIAN((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) {
                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("date out of range: \"%s\"", text_to_cstring(date_txt))
                    );
                }

                result = date2j((*tm).tm_year, (*tm).tm_mon, (*tm).tm_mday) - POSTGRES_EPOCH_JDATE;

                /* Now check for just-out-of-range dates */
                if !IS_VALID_DATE(result) {
                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("date out of range: \"%s\"", text_to_cstring(date_txt))
                    );
                }

                *typid = DATEOID as Oid;
                return DateADTGetDatum(result);
            }
        }
    } else if (flags & DCH_TIMED as uint32) != 0 {
        if (flags & DCH_ZONED as uint32) != 0 {
            let result: *mut TimeTzADT = palloc_object::<TimeTzADT>();

            if (*ftz).has_tz {
                *tz = (*ftz).gmtoffset;
            } else {
                /*
                 * Time zone is present in format string, but not in input
                 * string.  Assuming do_to_timestamp() triggers no error this
                 * should be possible only in non-strict case.
                 */
                Assert!(!strict);

                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                    errmsg!("missing time zone in input string for type timetz")
                );
            }

            if tm2timetz(tm, fsec, *tz, result) != 0 {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timetz out of range")
                );
            }

            AdjustTimeForTypmod(&raw mut (*result).time, *typmod);

            *typid = TIMETZOID as Oid;
            return TimeTzADTPGetDatum(result);
        } else {
            let mut result: TimeADT = 0;

            if tm2time(tm, fsec, &raw mut result) != 0 {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("time out of range")
                );
            }

            AdjustTimeForTypmod(&raw mut result, *typmod);

            *typid = TIMEOID as Oid;
            return TimeADTGetDatum(result);
        }
    } else {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_DATETIME_FORMAT),
            errmsg!("datetime format is not dated and not timed")
        );
    }
}

/*
 * Parses the datetime format string in 'fmt_str' and returns true if it
 * contains a timezone specifier, false if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datetime_format_has_tz(fmt_str: *const c_char) -> bool {
    let incache: bool;
    let fmt_len: usize = strlen(fmt_str);
    let result: c_int;
    let format: *mut FormatNode;

    if fmt_len > DCH_CACHE_SIZE {
        /*
         * Allocate new memory if format picture is bigger than static cache
         * and do not use cache (call parser always)
         */
        incache = false;

        format = palloc_array::<FormatNode>(fmt_len.wrapping_add(1));

        parse_format(
            format,
            fmt_str,
            DCH_keywords.as_ptr(),
            DCH_suff.as_ptr(),
            DCH_index.as_ptr(),
            DCH_FLAG as uint32,
            null_mut(),
        );
    } else {
        /*
         * Use cache buffers
         */
        let ent: *mut DCHCacheEntry = DCH_cache_fetch(fmt_str, false);

        incache = true;
        format = (&raw mut (*ent).format).cast::<FormatNode>();
    }

    result = DCH_datetime_type(format);

    if !incache {
        pfree(format as *mut c_void);
    }

    (result & DCH_ZONED) != 0
}

/*
 * do_to_timestamp: shared code for to_timestamp and to_date
 *
 * Parse the 'date_txt' according to 'fmt', return results as a struct pg_tm,
 * fractional seconds, struct fmt_tz, and fractional precision.
 *
 * 'collid' identifies the collation to use, if needed.
 * 'std' specifies standard parsing mode.
 *
 * Bit mask of date/time/zone components found in 'fmt' is returned in 'flags',
 * if that is not NULL.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).  Note that currently,
 * soft-error behavior is provided for bad data but not bad format.
 *
 * We parse 'fmt' into a list of FormatNodes, which is then passed to
 * DCH_from_char to populate a TmFromChar with the parsed contents of
 * 'date_txt'.
 *
 * The TmFromChar is then analysed and converted into the final results in
 * struct 'tm', 'fsec', struct 'tz', and 'fprec'.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn do_to_timestamp(
    date_txt: *const text,
    fmt: *const text,
    collid: Oid,
    std: bool,
    tm: *mut pg_tm,
    fsec: *mut fsec_t,
    tz: *mut fmt_tz,
    fprec: *mut c_int,
    flags: *mut uint32,
    escontext: *mut Node,
) -> bool {
    pg_func!(do_to_timestamp);
    let mut format: *mut FormatNode = null_mut();
    /* TmFromChar tmfc = {0}: every field zero */
    let mut tmfc: TmFromChar = core::mem::zeroed();
    let fmt_len: c_int;
    let date_str: *mut c_char;
    let mut fmask: c_int;
    let mut incache: bool = false;

    Assert!(!tm.is_null());
    Assert!(!fsec.is_null());

    date_str = text_to_cstring(date_txt);

    ZERO_tm(tm);
    *fsec = 0;
    (*tz).has_tz = false;
    if !fprec.is_null() {
        *fprec = 0;
    }
    if !flags.is_null() {
        *flags = 0;
    }
    fmask = 0; /* bit mask for ValidateDate() */

    fmt_len = VARSIZE_ANY_EXHDR(fmt) as c_int;

    /*
     * The C's "goto fail" jumps to the end of this block, followed by the
     * failure exit; the success exit returns from inside it.
     */
    'fail: {
        if fmt_len != 0 {
            let fmt_str: *mut c_char;

            fmt_str = text_to_cstring(fmt);

            if fmt_len as usize > DCH_CACHE_SIZE {
                /*
                 * Allocate new memory if format picture is bigger than static
                 * cache and do not use cache (call parser always)
                 */
                format = palloc_array::<FormatNode>(fmt_len.wrapping_add(1) as Size);

                parse_format(
                    format,
                    fmt_str,
                    DCH_keywords.as_ptr(),
                    DCH_suff.as_ptr(),
                    DCH_index.as_ptr(),
                    (DCH_FLAG | if std { STD_FLAG } else { 0 }) as uint32,
                    null_mut(),
                );
            } else {
                /*
                 * Use cache buffers
                 */
                let ent: *mut DCHCacheEntry = DCH_cache_fetch(fmt_str, std);

                incache = true;
                format = (&raw mut (*ent).format).cast::<FormatNode>();
            }

            /* #ifdef DEBUG_TO_FROM_CHAR */
            /* dump_node(format, fmt_len); */
            /* dump_index(DCH_keywords, DCH_index); */
            /* #endif */

            DCH_from_char(format, date_str, &raw mut tmfc, collid, std, escontext);
            pfree(fmt_str as *mut c_void);
            if SOFT_ERROR_OCCURRED(escontext) {
                break 'fail;
            }

            if !flags.is_null() {
                *flags = DCH_datetime_type(format) as uint32;
            }

            if !incache {
                pfree(format as *mut c_void);
                format = null_mut();
            }
        }

        DEBUG_TMFC!(&raw const tmfc);

        /*
         * Convert to_date/to_timestamp input fields to standard 'tm'
         */
        if tmfc.ssss != 0 {
            let mut x: c_int = tmfc.ssss;

            (*tm).tm_hour = x / SECS_PER_HOUR;
            x %= SECS_PER_HOUR;
            (*tm).tm_min = x / SECS_PER_MINUTE;
            x %= SECS_PER_MINUTE;
            (*tm).tm_sec = x;
        }

        if tmfc.ss != 0 {
            (*tm).tm_sec = tmfc.ss;
        }
        if tmfc.mi != 0 {
            (*tm).tm_min = tmfc.mi;
        }
        if tmfc.hh != 0 {
            (*tm).tm_hour = tmfc.hh;
        }

        if tmfc.clock_12_hour {
            if (*tm).tm_hour < 1 || (*tm).tm_hour > HOURS_PER_DAY / 2 {
                errsave!(
                    escontext,
                    errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                    errmsg!(
                        "hour \"%d\" is invalid for the 12-hour clock",
                        (*tm).tm_hour
                    ),
                    errhint!("Use the 24-hour clock, or give an hour between 1 and 12.")
                );
                break 'fail;
            }

            if tmfc.pm != 0 && (*tm).tm_hour < HOURS_PER_DAY / 2 {
                (*tm).tm_hour += HOURS_PER_DAY / 2;
            } else if tmfc.pm == 0 && (*tm).tm_hour == HOURS_PER_DAY / 2 {
                (*tm).tm_hour = 0;
            }
        }

        if tmfc.year != 0 {
            /*
             * If CC and YY (or Y) are provided, use YY as 2 low-order digits for
             * the year in the given century.  Keep in mind that the 21st century
             * AD runs from 2001-2100, not 2000-2099; 6th century BC runs from
             * 600BC to 501BC.
             */
            if tmfc.cc != 0 && tmfc.yysz <= 2 {
                if tmfc.bc != 0 {
                    tmfc.cc = tmfc.cc.wrapping_neg();
                }
                (*tm).tm_year = tmfc.year % 100;
                if (*tm).tm_year != 0 {
                    let mut tmp: c_int;

                    if tmfc.cc >= 0 {
                        /* tm->tm_year += (tmfc.cc - 1) * 100; */
                        tmp = tmfc.cc - 1;
                        if pg_mul_s32_overflow(tmp, 100, &raw mut tmp)
                            || pg_add_s32_overflow((*tm).tm_year, tmp, &raw mut (*tm).tm_year)
                        {
                            DateTimeParseError(
                                DTERR_FIELD_OVERFLOW,
                                null_mut(),
                                text_to_cstring(date_txt),
                                c"timestamp".as_ptr(),
                                escontext,
                            );
                            break 'fail;
                        }
                    } else {
                        /* tm->tm_year = (tmfc.cc + 1) * 100 - tm->tm_year + 1; */
                        tmp = tmfc.cc + 1;
                        if pg_mul_s32_overflow(tmp, 100, &raw mut tmp)
                            || pg_sub_s32_overflow(tmp, (*tm).tm_year, &raw mut tmp)
                            || pg_add_s32_overflow(tmp, 1, &raw mut (*tm).tm_year)
                        {
                            DateTimeParseError(
                                DTERR_FIELD_OVERFLOW,
                                null_mut(),
                                text_to_cstring(date_txt),
                                c"timestamp".as_ptr(),
                                escontext,
                            );
                            break 'fail;
                        }
                    }
                } else {
                    /* find century year for dates ending in "00" */
                    (*tm).tm_year =
                        tmfc.cc
                            .wrapping_mul(100)
                            .wrapping_add(if tmfc.cc >= 0 { 0 } else { 1 });
                }
            } else {
                /* If a 4-digit year is provided, we use that and ignore CC. */
                (*tm).tm_year = tmfc.year;
                if tmfc.bc != 0 {
                    (*tm).tm_year = (*tm).tm_year.wrapping_neg();
                }
                /* correct for our representation of BC years */
                if (*tm).tm_year < 0 {
                    (*tm).tm_year += 1;
                }
            }
            fmask |= DTK_M(YEAR);
        } else if tmfc.cc != 0 {
            /* use first year of century */
            if tmfc.bc != 0 {
                tmfc.cc = tmfc.cc.wrapping_neg();
            }
            if tmfc.cc >= 0 {
                /* +1 because 21st century started in 2001 */
                /* tm->tm_year = (tmfc.cc - 1) * 100 + 1; */
                if pg_mul_s32_overflow(tmfc.cc - 1, 100, &raw mut (*tm).tm_year)
                    || pg_add_s32_overflow((*tm).tm_year, 1, &raw mut (*tm).tm_year)
                {
                    DateTimeParseError(
                        DTERR_FIELD_OVERFLOW,
                        null_mut(),
                        text_to_cstring(date_txt),
                        c"timestamp".as_ptr(),
                        escontext,
                    );
                    break 'fail;
                }
            } else {
                /* +1 because year == 599 is 600 BC */
                /* tm->tm_year = tmfc.cc * 100 + 1; */
                if pg_mul_s32_overflow(tmfc.cc, 100, &raw mut (*tm).tm_year)
                    || pg_add_s32_overflow((*tm).tm_year, 1, &raw mut (*tm).tm_year)
                {
                    DateTimeParseError(
                        DTERR_FIELD_OVERFLOW,
                        null_mut(),
                        text_to_cstring(date_txt),
                        c"timestamp".as_ptr(),
                        escontext,
                    );
                    break 'fail;
                }
            }
            fmask |= DTK_M(YEAR);
        }

        if tmfc.j != 0 {
            j2date(
                tmfc.j,
                &raw mut (*tm).tm_year,
                &raw mut (*tm).tm_mon,
                &raw mut (*tm).tm_mday,
            );
            fmask |= DTK_DATE_M;
        }

        if tmfc.ww != 0 {
            if tmfc.mode == FROM_CHAR_DATE_ISOWEEK {
                /*
                 * If tmfc.d is not set, then the date is left at the beginning of
                 * the ISO week (Monday).
                 */
                if tmfc.d != 0 {
                    isoweekdate2date(
                        tmfc.ww,
                        tmfc.d,
                        &raw mut (*tm).tm_year,
                        &raw mut (*tm).tm_mon,
                        &raw mut (*tm).tm_mday,
                    );
                } else {
                    isoweek2date(
                        tmfc.ww,
                        &raw mut (*tm).tm_year,
                        &raw mut (*tm).tm_mon,
                        &raw mut (*tm).tm_mday,
                    );
                }
                fmask |= DTK_DATE_M;
            } else {
                /* tmfc.ddd = (tmfc.ww - 1) * 7 + 1; */
                if pg_sub_s32_overflow(tmfc.ww, 1, &raw mut tmfc.ddd)
                    || pg_mul_s32_overflow(tmfc.ddd, 7, &raw mut tmfc.ddd)
                    || pg_add_s32_overflow(tmfc.ddd, 1, &raw mut tmfc.ddd)
                {
                    DateTimeParseError(
                        DTERR_FIELD_OVERFLOW,
                        null_mut(),
                        date_str,
                        c"timestamp".as_ptr(),
                        escontext,
                    );
                    break 'fail;
                }
            }
        }

        if tmfc.w != 0 {
            /* tmfc.dd = (tmfc.w - 1) * 7 + 1; */
            if pg_sub_s32_overflow(tmfc.w, 1, &raw mut tmfc.dd)
                || pg_mul_s32_overflow(tmfc.dd, 7, &raw mut tmfc.dd)
                || pg_add_s32_overflow(tmfc.dd, 1, &raw mut tmfc.dd)
            {
                DateTimeParseError(
                    DTERR_FIELD_OVERFLOW,
                    null_mut(),
                    date_str,
                    c"timestamp".as_ptr(),
                    escontext,
                );
                break 'fail;
            }
        }
        if tmfc.dd != 0 {
            (*tm).tm_mday = tmfc.dd;
            fmask |= DTK_M(DAY);
        }
        if tmfc.mm != 0 {
            (*tm).tm_mon = tmfc.mm;
            fmask |= DTK_M(MONTH);
        }

        if tmfc.ddd != 0 && ((*tm).tm_mon <= 1 || (*tm).tm_mday <= 1) {
            /*
             * The month and day field have not been set, so we use the
             * day-of-year field to populate them.  Depending on the date mode,
             * this field may be interpreted as a Gregorian day-of-year, or an ISO
             * week date day-of-year.
             */

            if (*tm).tm_year == 0 && tmfc.bc == 0 {
                errsave!(
                    escontext,
                    errcode(ERRCODE_INVALID_DATETIME_FORMAT),
                    errmsg!("cannot calculate day of year without year information")
                );
                break 'fail;
            }

            if tmfc.mode == FROM_CHAR_DATE_ISOWEEK {
                let j0: c_int; /* zeroth day of the ISO year, in Julian */

                j0 = isoweek2j((*tm).tm_year, 1).wrapping_sub(1);

                j2date(
                    j0.wrapping_add(tmfc.ddd),
                    &raw mut (*tm).tm_year,
                    &raw mut (*tm).tm_mon,
                    &raw mut (*tm).tm_mday,
                );
                fmask |= DTK_DATE_M;
            } else {
                let y: *const c_int;
                let mut i: c_int;

                static ysum: [[c_int; 13]; 2] = [
                    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365],
                    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366],
                ];

                /* isleap() is 0 or 1 */
                y = ysum[isleap((*tm).tm_year) as usize].as_ptr();

                i = 1;
                while i <= MONTHS_PER_YEAR {
                    if tmfc.ddd <= *y.add(i as usize) {
                        break;
                    }
                    i += 1;
                }
                if (*tm).tm_mon <= 1 {
                    (*tm).tm_mon = i;
                }

                if (*tm).tm_mday <= 1 {
                    (*tm).tm_mday = tmfc.ddd.wrapping_sub(*y.add((i - 1) as usize));
                }

                fmask |= DTK_M(MONTH) | DTK_M(DAY);
            }
        }

        if tmfc.ms != 0 {
            let mut tmp: c_int = 0;

            /* *fsec += tmfc.ms * 1000; */
            if pg_mul_s32_overflow(tmfc.ms, 1000, &raw mut tmp)
                || pg_add_s32_overflow(*fsec, tmp, fsec)
            {
                DateTimeParseError(
                    DTERR_FIELD_OVERFLOW,
                    null_mut(),
                    date_str,
                    c"timestamp".as_ptr(),
                    escontext,
                );
                break 'fail;
            }
        }
        if tmfc.us != 0 {
            *fsec = (*fsec).wrapping_add(tmfc.us);
        }
        if !fprec.is_null() {
            *fprec = tmfc.ff; /* fractional precision, if specified */
        }

        /* Range-check date fields according to bit mask computed above */
        if fmask != 0 {
            /* We already dealt with AD/BC, so pass isjulian = true */
            let dterr: c_int = ValidateDate(fmask, true, false, false, tm);

            if dterr != 0 {
                /*
                 * Force the error to be DTERR_FIELD_OVERFLOW even if ValidateDate
                 * said DTERR_MD_FIELD_OVERFLOW, because we don't want to print an
                 * irrelevant hint about datestyle.
                 */
                DateTimeParseError(
                    DTERR_FIELD_OVERFLOW,
                    null_mut(),
                    date_str,
                    c"timestamp".as_ptr(),
                    escontext,
                );
                break 'fail;
            }
        }

        /* Range-check time fields too */
        if (*tm).tm_hour < 0
            || (*tm).tm_hour >= HOURS_PER_DAY
            || (*tm).tm_min < 0
            || (*tm).tm_min >= MINS_PER_HOUR
            || (*tm).tm_sec < 0
            || (*tm).tm_sec >= SECS_PER_MINUTE
            || (*fsec as int64) < 0
            || *fsec as int64 >= USECS_PER_SEC
        {
            DateTimeParseError(
                DTERR_FIELD_OVERFLOW,
                null_mut(),
                date_str,
                c"timestamp".as_ptr(),
                escontext,
            );
            break 'fail;
        }

        /*
         * If timezone info was present, reduce it to a GMT offset.  (We cannot do
         * this until we've filled all of the tm struct, since the zone's offset
         * might be time-varying.)
         */
        if tmfc.tzsign != 0 {
            /* TZH and/or TZM fields */
            if tmfc.tzh < 0
                || tmfc.tzh > MAX_TZDISP_HOUR
                || tmfc.tzm < 0
                || tmfc.tzm >= MINS_PER_HOUR
            {
                DateTimeParseError(
                    DTERR_TZDISP_OVERFLOW,
                    null_mut(),
                    date_str,
                    c"timestamp".as_ptr(),
                    escontext,
                );
                break 'fail;
            }

            (*tz).has_tz = true;
            (*tz).gmtoffset = (tmfc.tzh * MINS_PER_HOUR + tmfc.tzm) * SECS_PER_MINUTE;
            /* note we are flipping the sign convention here */
            if tmfc.tzsign > 0 {
                (*tz).gmtoffset = -(*tz).gmtoffset;
            }
        } else if tmfc.has_tz {
            /* TZ field */
            (*tz).has_tz = true;
            if tmfc.tzp.is_null() {
                /* fixed-offset abbreviation; flip the sign convention */
                (*tz).gmtoffset = tmfc.gmtoffset.wrapping_neg();
            } else {
                /* dynamic-offset abbreviation, resolve using specified time */
                (*tz).gmtoffset = DetermineTimeZoneAbbrevOffset(tm, tmfc.abbrev, tmfc.tzp);
            }
        }

        DEBUG_TM!(tm);

        if !format.is_null() && !incache {
            pfree(format as *mut c_void);
        }
        pfree(date_str as *mut c_void);

        return true;
    }

    /* fail: */
    if !format.is_null() && !incache {
        pfree(format as *mut c_void);
    }
    pfree(date_str as *mut c_void);

    false
}

/**********************************************************************
 *	the NUMBER version part
 *********************************************************************/

/*
 * Fill str with character c max times, and add terminating \0.  (So max+1
 * bytes are written altogether!)
 */
unsafe fn fill_str(str: *mut c_char, c: c_int, max: c_int) {
    memset(str as *mut c_void, c, max as usize);
    *str.offset(max as isize) = b'\0' as c_char;
}

/* This works the same as DCH_prevent_counter_overflow */
#[inline]
unsafe fn NUM_prevent_counter_overflow() {
    if NUMCounter >= (INT_MAX - 1) {
        let NUMCache_p: *mut *mut NUMCacheEntry = (&raw mut NUMCache).cast::<*mut NUMCacheEntry>();
        let mut i: c_int = 0;
        while i < n_NUMCache {
            (**NUMCache_p.add(i as usize)).age >>= 1;
            i += 1;
        }
        NUMCounter >>= 1;
    }
}

/* select a NUMCacheEntry to hold the given format picture */
unsafe fn NUM_cache_getnew(str: *const c_char) -> *mut NUMCacheEntry {
    pg_func!(NUM_cache_getnew);
    let NUMCache_p: *mut *mut NUMCacheEntry = (&raw mut NUMCache).cast::<*mut NUMCacheEntry>();
    let mut ent: *mut NUMCacheEntry;

    /* Ensure we can advance NUMCounter below */
    NUM_prevent_counter_overflow();

    /*
     * If cache is full, remove oldest entry (or recycle first not-valid one)
     */
    if n_NUMCache >= NUM_CACHE_ENTRIES {
        let mut old: *mut NUMCacheEntry = *NUMCache_p.add(0);

        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(DEBUG_elog_output, "Cache is full (%d)", n_NUMCache);
        if (*old).valid {
            let mut i: c_int = 1;
            while i < NUM_CACHE_ENTRIES {
                ent = *NUMCache_p.add(i as usize);
                if !(*ent).valid {
                    old = ent;
                    break;
                }
                if (*ent).age < (*old).age {
                    old = ent;
                }
                i += 1;
            }
        }
        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(
            DEBUG_elog_output,
            "OLD: \"%s\" AGE: %d",
            (&raw const (*old).str).cast::<c_char>(),
            (*old).age
        );
        (*old).valid = false;
        strlcpy(
            (&raw mut (*old).str).cast::<c_char>(),
            str,
            (NUM_CACHE_SIZE + 1) as _,
        );
        NUMCounter += 1;
        (*old).age = NUMCounter;
        /* caller is expected to fill format and Num, then set valid */
        old
    } else {
        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(DEBUG_elog_output, "NEW (%d)", n_NUMCache);
        Assert!((*NUMCache_p.add(n_NUMCache as usize)).is_null());
        ent = MemoryContextAllocZero(TopMemoryContext, size_of::<NUMCacheEntry>())
            as *mut NUMCacheEntry;
        *NUMCache_p.add(n_NUMCache as usize) = ent;
        (*ent).valid = false;
        strlcpy(
            (&raw mut (*ent).str).cast::<c_char>(),
            str,
            (NUM_CACHE_SIZE + 1) as _,
        );
        NUMCounter += 1;
        (*ent).age = NUMCounter;
        /* caller is expected to fill format and Num, then set valid */
        n_NUMCache += 1;
        ent
    }
}

/* look for an existing NUMCacheEntry matching the given format picture */
unsafe fn NUM_cache_search(str: *const c_char) -> *mut NUMCacheEntry {
    let NUMCache_p: *mut *mut NUMCacheEntry = (&raw mut NUMCache).cast::<*mut NUMCacheEntry>();

    /* Ensure we can advance NUMCounter below */
    NUM_prevent_counter_overflow();

    let mut i: c_int = 0;
    while i < n_NUMCache {
        let ent: *mut NUMCacheEntry = *NUMCache_p.add(i as usize);

        if (*ent).valid && strcmp((&raw const (*ent).str).cast::<c_char>(), str) == 0 {
            NUMCounter += 1;
            (*ent).age = NUMCounter;
            return ent;
        }
        i += 1;
    }

    null_mut()
}

/* Find or create a NUMCacheEntry for the given format picture */
unsafe fn NUM_cache_fetch(str: *const c_char) -> *mut NUMCacheEntry {
    let mut ent: *mut NUMCacheEntry;

    ent = NUM_cache_search(str);
    if ent.is_null() {
        /*
         * Not in the cache, must run parser and save a new format-picture to
         * the cache.  Do not mark the cache entry valid until parsing
         * succeeds.
         */
        ent = NUM_cache_getnew(str);

        memset(
            (&raw mut (*ent).Num) as *mut c_void,
            0,
            size_of::<NUMDesc>(),
        );

        parse_format(
            (&raw mut (*ent).format).cast::<FormatNode>(),
            str,
            NUM_keywords.as_ptr(),
            null(),
            NUM_index.as_ptr(),
            NUM_FLAG as uint32,
            &raw mut (*ent).Num,
        );

        (*ent).valid = true;
    }
    ent
}

/*
 * Cache routine for NUM to_char version
 */
unsafe fn NUM_cache(
    len: c_int,
    Num: *mut NUMDesc,
    pars_str: *const text,
    shouldFree: *mut bool,
) -> *mut FormatNode {
    let format: *mut FormatNode; /* "= NULL" in the C; that value is never read */
    let str: *mut c_char;

    str = text_to_cstring(pars_str);

    if len as usize > NUM_CACHE_SIZE {
        /*
         * Allocate new memory if format picture is bigger than static cache
         * and do not use cache (call parser always)
         */
        format = palloc_array::<FormatNode>(len.wrapping_add(1) as Size);

        *shouldFree = true;

        memset(Num as *mut c_void, 0, size_of::<NUMDesc>());

        parse_format(
            format,
            str,
            NUM_keywords.as_ptr(),
            null(),
            NUM_index.as_ptr(),
            NUM_FLAG as uint32,
            Num,
        );
    } else {
        /*
         * Use cache buffers
         */
        let ent: *mut NUMCacheEntry = NUM_cache_fetch(str);

        *shouldFree = false;

        format = (&raw mut (*ent).format).cast::<FormatNode>();

        /*
         * Copy cache to used struct
         */
        (*Num).flag = (*ent).Num.flag;
        (*Num).lsign = (*ent).Num.lsign;
        (*Num).pre = (*ent).Num.pre;
        (*Num).post = (*ent).Num.post;
        (*Num).pre_lsign_num = (*ent).Num.pre_lsign_num;
        (*Num).need_locale = (*ent).Num.need_locale;
        (*Num).multi = (*ent).Num.multi;
        (*Num).zero_start = (*ent).Num.zero_start;
        (*Num).zero_end = (*ent).Num.zero_end;
    }

    #[cfg(DEBUG_TO_FROM_CHAR)]
    {
        /* dump_node(format, len); */
        dump_index(NUM_keywords.as_ptr(), NUM_index.as_ptr());
    }

    pfree(str as *mut c_void);
    format
}

/*
 * Convert integer to Roman numerals
 * Result is upper-case and not blank-padded (NUM_processor converts as needed)
 * If input is out-of-range, produce '###############'
 */
unsafe fn int_to_roman(number: c_int) -> *mut c_char {
    let mut len: c_int;
    let mut num: c_int;
    let result: *mut c_char;
    let mut numstr: [c_char; 12] = [0; 12];

    result = palloc((MAX_ROMAN_LEN + 1) as Size) as *mut c_char;
    *result = b'\0' as c_char;

    /*
     * This range limit is the same as in Oracle(TM).  The difficulty with
     * handling 4000 or more is that we'd need to use more than 3 "M"'s, and
     * more than 3 of the same digit isn't considered a valid Roman string.
     */
    if number > 3999 || number < 1 {
        fill_str(result, b'#' as c_int, MAX_ROMAN_LEN);
        return result;
    }

    /* Convert to decimal, then examine each digit */
    len = snprintf!(numstr.as_mut_ptr(), size_of_val(&numstr) as _, "%d", number);
    Assert!(len > 0 && len <= 4);

    let mut p: *mut c_char = numstr.as_mut_ptr();
    while *p != b'\0' as c_char {
        num = *p as c_int - (b'0' as c_int + 1);
        if num < 0 {
            /* ignore zeroes */
            p = p.add(1);
            len -= 1;
            continue;
        }
        /* switch on current column position */
        match len {
            4 => {
                /* while (num-- >= 0); num is not read after the loop */
                while num >= 0 {
                    num -= 1;
                    strcat(result, c"M".as_ptr());
                }
            }
            3 => {
                strcat(result, *rm100.0.as_ptr().offset(num as isize));
            }
            2 => {
                strcat(result, *rm10.0.as_ptr().offset(num as isize));
            }
            1 => {
                strcat(result, *rm1.0.as_ptr().offset(num as isize));
            }
            _ => {}
        }
        p = p.add(1);
        len -= 1;
    }
    result
}

/*
 * Convert a roman numeral (standard form) to an integer.
 * Result is an integer between 1 and 3999.
 * Np->inout_p is advanced past the characters consumed.
 *
 * If input is invalid, return -1.
 */
unsafe fn roman_to_int(Np: *mut NUMProc, input_len: usize) -> c_int {
    let mut result: c_int = 0;
    let mut len: usize;
    let mut romanChars: [c_char; MAX_ROMAN_LEN as usize] = [0; MAX_ROMAN_LEN as usize];
    let mut romanValues: [c_int; MAX_ROMAN_LEN as usize] = [0; MAX_ROMAN_LEN as usize];
    let mut repeatCount: c_int = 1;
    let mut vCount: c_int = 0;
    let mut lCount: c_int = 0;
    let mut dCount: c_int = 0;
    let mut subtractionEncountered: bool = false;
    let mut lastSubtractedValue: c_int = 0;

    /*
     * Skip any leading whitespace.  Perhaps we should limit the amount of
     * space skipped to MAX_ROMAN_LEN, but that seems unnecessarily picky.
     */
    while !OVERLOAD_TEST(Np, input_len) && isspace(*(*Np).inout_p as c_uchar as c_int) != 0 {
        (*Np).inout_p = (*Np).inout_p.add(1);
    }

    /*
     * Collect and decode valid roman numerals, consuming at most
     * MAX_ROMAN_LEN characters.  We do this in a separate loop to avoid
     * repeated decoding and because the main loop needs to know when it's at
     * the last numeral.
     */
    len = 0;
    while len < MAX_ROMAN_LEN as usize && !OVERLOAD_TEST(Np, input_len) {
        let currChar: c_char = pg_ascii_toupper(*(*Np).inout_p as c_uchar) as c_char;
        let currValue: c_int = ROMAN_VAL(currChar);

        if currValue == 0 {
            break; /* Not a valid roman numeral. */
        }
        romanChars[len] = currChar;
        romanValues[len] = currValue;
        (*Np).inout_p = (*Np).inout_p.add(1);
        len += 1;
    }

    if len == 0 {
        return -1; /* No valid roman numerals. */
    }

    /* Check for valid combinations and compute the represented value. */
    let mut i: usize = 0;
    while i < len {
        let currChar: c_char = romanChars[i];
        let currValue: c_int = romanValues[i];

        /*
         * Ensure no numeral greater than or equal to the subtracted numeral
         * appears after a subtraction.
         */
        if subtractionEncountered && currValue >= lastSubtractedValue {
            return -1;
        }

        /*
         * V, L, and D should not appear before a larger numeral, nor should
         * they be repeated.
         */
        if (vCount != 0 && currValue >= ROMAN_VAL(b'V' as c_char))
            || (lCount != 0 && currValue >= ROMAN_VAL(b'L' as c_char))
            || (dCount != 0 && currValue >= ROMAN_VAL(b'D' as c_char))
        {
            return -1;
        }
        if currChar == b'V' as c_char {
            vCount += 1;
        } else if currChar == b'L' as c_char {
            lCount += 1;
        } else if currChar == b'D' as c_char {
            dCount += 1;
        }

        if i < len - 1 {
            /* Compare current numeral to next numeral. */
            let nextChar: c_char = romanChars[i + 1];
            let nextValue: c_int = romanValues[i + 1];

            /*
             * If the current value is less than the next value, handle
             * subtraction. Verify valid subtractive combinations and update
             * the result accordingly.
             */
            if currValue < nextValue {
                if !IS_VALID_SUB_COMB(currChar, nextChar) {
                    return -1;
                }

                /*
                 * Reject cases where same numeral is repeated with
                 * subtraction (e.g. 'MCCM' or 'DCCCD').
                 */
                if repeatCount > 1 {
                    return -1;
                }

                /*
                 * We are going to skip nextChar, so first make checks needed
                 * for V, L, and D.  These are the same as we'd have applied
                 * if we reached nextChar without a subtraction.
                 */
                if (vCount != 0 && nextValue >= ROMAN_VAL(b'V' as c_char))
                    || (lCount != 0 && nextValue >= ROMAN_VAL(b'L' as c_char))
                    || (dCount != 0 && nextValue >= ROMAN_VAL(b'D' as c_char))
                {
                    return -1;
                }
                if nextChar == b'V' as c_char {
                    vCount += 1;
                } else if nextChar == b'L' as c_char {
                    lCount += 1;
                } else if nextChar == b'D' as c_char {
                    dCount += 1;
                }

                /*
                 * Skip the next numeral as it is part of the subtractive
                 * combination.
                 */
                i += 1;

                /* Update state. */
                repeatCount = 1;
                subtractionEncountered = true;
                lastSubtractedValue = currValue;
                result += nextValue - currValue;
            } else {
                /* For same numerals, check for repetition. */
                if currChar == nextChar {
                    repeatCount += 1;
                    if repeatCount > 3 {
                        return -1;
                    }
                } else {
                    repeatCount = 1;
                }
                result += currValue;
            }
        } else {
            /* This is the last numeral; just add it to the result. */
            result += currValue;
        }
        i += 1;
    }

    result
}

/*
 * Locale
 */
unsafe fn NUM_prepare_locale(Np: *mut NUMProc) {
    if (*(*Np).Num).need_locale {
        let lconv: *mut lconv;

        /*
         * Get locales
         */
        lconv = PGLC_localeconv();

        /*
         * Positive / Negative number sign
         */
        if !(*lconv).negative_sign.is_null() && *(*lconv).negative_sign != 0 {
            (*Np).L_negative_sign = (*lconv).negative_sign;
        } else {
            (*Np).L_negative_sign = c"-".as_ptr();
        }

        if !(*lconv).positive_sign.is_null() && *(*lconv).positive_sign != 0 {
            (*Np).L_positive_sign = (*lconv).positive_sign;
        } else {
            (*Np).L_positive_sign = c"+".as_ptr();
        }

        /*
         * Number decimal point
         */
        if !(*lconv).decimal_point.is_null() && *(*lconv).decimal_point != 0 {
            (*Np).decimal = (*lconv).decimal_point;
        } else {
            (*Np).decimal = c".".as_ptr();
        }

        if IS_LDECIMAL((*Np).Num) == 0 {
            (*Np).decimal = c".".as_ptr();
        }

        /*
         * Number thousands separator
         *
         * Some locales (e.g. broken glibc pt_BR), have a comma for decimal,
         * but "" for thousands_sep, so we set the thousands_sep too.
         * http://archives.postgresql.org/pgsql-hackers/2007-11/msg00772.php
         */
        if !(*lconv).thousands_sep.is_null() && *(*lconv).thousands_sep != 0 {
            (*Np).L_thousands_sep = (*lconv).thousands_sep;
        }
        /* Make sure thousands separator doesn't match decimal point symbol. */
        else if strcmp((*Np).decimal, c",".as_ptr()) != 0 {
            (*Np).L_thousands_sep = c",".as_ptr();
        } else {
            (*Np).L_thousands_sep = c".".as_ptr();
        }

        /*
         * Currency symbol
         */
        if !(*lconv).currency_symbol.is_null() && *(*lconv).currency_symbol != 0 {
            (*Np).L_currency_symbol = (*lconv).currency_symbol;
        } else {
            (*Np).L_currency_symbol = c" ".as_ptr();
        }
    } else {
        /*
         * Default values
         */
        (*Np).L_negative_sign = c"-".as_ptr();
        (*Np).L_positive_sign = c"+".as_ptr();
        (*Np).decimal = c".".as_ptr();

        (*Np).L_thousands_sep = c",".as_ptr();
        (*Np).L_currency_symbol = c" ".as_ptr();
    }
}

/*
 * Return pointer of last relevant number after decimal point
 *	12.0500 --> last relevant is '5'
 *	12.0000 --> last relevant is '.'
 * If there is no decimal point, return NULL (which will result in same
 * behavior as if FM hadn't been specified).
 */
unsafe fn get_last_relevant_decnum(num: *const c_char) -> *const c_char {
    pg_func!(get_last_relevant_decnum);
    let mut result: *const c_char;
    let mut p: *const c_char = strchr(num, b'.' as c_int);

    #[cfg(DEBUG_TO_FROM_CHAR)]
    elog!(DEBUG_elog_output, "get_last_relevant_decnum()");

    if p.is_null() {
        return null();
    }

    result = p;

    loop {
        p = p.add(1);
        if *p == 0 {
            break;
        }
        if *p != b'0' as c_char {
            result = p;
        }
    }

    result
}

/*
 * Number extraction for TO_NUMBER()
 */
unsafe fn NUM_numpart_from_char(Np: *mut NUMProc, id: c_int, input_len: usize) {
    pg_func!(NUM_numpart_from_char);
    let mut isread: bool = false;

    #[cfg(DEBUG_TO_FROM_CHAR)]
    elog!(
        DEBUG_elog_output,
        " --- scan start --- id=%s",
        if id == NUM_0 || id == NUM_9 {
            c"NUM_0/9".as_ptr()
        } else if id == NUM_DEC {
            c"NUM_DEC".as_ptr()
        } else {
            c"???".as_ptr()
        }
    );

    if OVERLOAD_TEST(Np, input_len) {
        return;
    }

    if *(*Np).inout_p == b' ' as c_char {
        (*Np).inout_p = (*Np).inout_p.add(1);
    }

    if OVERLOAD_TEST(Np, input_len) {
        return;
    }

    /*
     * read sign before number
     */
    if *(*Np).number == b' ' as c_char
        && (id == NUM_0 || id == NUM_9)
        && (*Np).read_pre.wrapping_add((*Np).read_post) == 0
    {
        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(
            DEBUG_elog_output,
            "Try read sign (%c), locale positive: %s, negative: %s",
            *(*Np).inout_p as c_int,
            (*Np).L_positive_sign,
            (*Np).L_negative_sign
        );

        /*
         * locale sign
         */
        if IS_LSIGN((*Np).Num) != 0 && (*(*Np).Num).lsign == NUM_LSIGN_PRE {
            let mut x: usize;

            #[cfg(DEBUG_TO_FROM_CHAR)]
            elog!(
                DEBUG_elog_output,
                "Try read locale pre-sign (%c)",
                *(*Np).inout_p as c_int
            );
            /* the C assigns x inside each condition */
            x = strlen((*Np).L_negative_sign);
            if x != 0
                && AMOUNT_TEST(Np, input_len, x)
                && strncmp((*Np).inout_p, (*Np).L_negative_sign, x) == 0
            {
                (*Np).inout_p = (*Np).inout_p.add(x);
                *(*Np).number = b'-' as c_char;
            } else {
                x = strlen((*Np).L_positive_sign);
                if x != 0
                    && AMOUNT_TEST(Np, input_len, x)
                    && strncmp((*Np).inout_p, (*Np).L_positive_sign, x) == 0
                {
                    (*Np).inout_p = (*Np).inout_p.add(x);
                    *(*Np).number = b'+' as c_char;
                }
            }
        } else {
            #[cfg(DEBUG_TO_FROM_CHAR)]
            elog!(
                DEBUG_elog_output,
                "Try read simple sign (%c)",
                *(*Np).inout_p as c_int
            );

            /*
             * simple + - < >
             */
            if *(*Np).inout_p == b'-' as c_char
                || (IS_BRACKET((*Np).Num) != 0 && *(*Np).inout_p == b'<' as c_char)
            {
                *(*Np).number = b'-' as c_char; /* set - */
                (*Np).inout_p = (*Np).inout_p.add(1);
            } else if *(*Np).inout_p == b'+' as c_char {
                *(*Np).number = b'+' as c_char; /* set + */
                (*Np).inout_p = (*Np).inout_p.add(1);
            }
        }
    }

    if OVERLOAD_TEST(Np, input_len) {
        return;
    }

    #[cfg(DEBUG_TO_FROM_CHAR)]
    elog!(
        DEBUG_elog_output,
        "Scan for numbers (%c), current number: '%s'",
        *(*Np).inout_p as c_int,
        (*Np).number
    );

    /*
     * read digit or decimal point
     */
    if isdigit(*(*Np).inout_p as c_uchar as c_int) != 0 {
        if (*Np).read_dec != 0 && (*Np).read_post == (*(*Np).Num).post {
            return;
        }

        *(*Np).number_p = *(*Np).inout_p;
        (*Np).number_p = (*Np).number_p.add(1);

        if (*Np).read_dec != 0 {
            (*Np).read_post = (*Np).read_post.wrapping_add(1);
        } else {
            (*Np).read_pre = (*Np).read_pre.wrapping_add(1);
        }

        isread = true;

        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(
            DEBUG_elog_output,
            "Read digit (%c)",
            *(*Np).inout_p as c_int
        );
    } else if IS_DECIMAL((*Np).Num) != 0 && (*Np).read_dec == false as c_int {
        /*
         * We need not test IS_LDECIMAL(Np->Num) explicitly here, because
         * Np->decimal is always just "." if we don't have a D format token.
         * So we just unconditionally match to Np->decimal.
         */
        let x: usize = strlen((*Np).decimal);

        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(
            DEBUG_elog_output,
            "Try read decimal point (%c)",
            *(*Np).inout_p as c_int
        );
        if x != 0 && AMOUNT_TEST(Np, input_len, x) && strncmp((*Np).inout_p, (*Np).decimal, x) == 0
        {
            (*Np).inout_p = (*Np).inout_p.add(x - 1);
            *(*Np).number_p = b'.' as c_char;
            (*Np).number_p = (*Np).number_p.add(1);
            (*Np).read_dec = true as c_int;
            isread = true;
        }
    }

    if OVERLOAD_TEST(Np, input_len) {
        return;
    }

    /*
     * Read sign behind "last" number
     *
     * We need sign detection because determine exact position of post-sign is
     * difficult:
     *
     * FM9999.9999999S	   -> 123.001- 9.9S			   -> .5- FM9.999999MI ->
     * 5.01-
     */
    if *(*Np).number == b' ' as c_char && (*Np).read_pre.wrapping_add((*Np).read_post) > 0 {
        /*
         * locale sign (NUM_S) is always anchored behind a last number, if: -
         * locale sign expected - last read char was NUM_0/9 or NUM_DEC - and
         * next char is not digit
         */
        if IS_LSIGN((*Np).Num) != 0
            && isread
            && (*Np).inout_p.wrapping_add(1) < (*Np).inout.wrapping_add(input_len)
            && isdigit(*(*Np).inout_p.add(1) as c_uchar as c_int) == 0
        {
            let mut x: usize;
            let tmp: *mut c_char = (*Np).inout_p;
            (*Np).inout_p = (*Np).inout_p.add(1);

            #[cfg(DEBUG_TO_FROM_CHAR)]
            elog!(
                DEBUG_elog_output,
                "Try read locale post-sign (%c)",
                *(*Np).inout_p as c_int
            );
            /* the C assigns x inside each condition */
            x = strlen((*Np).L_negative_sign);
            if x != 0
                && AMOUNT_TEST(Np, input_len, x)
                && strncmp((*Np).inout_p, (*Np).L_negative_sign, x) == 0
            {
                (*Np).inout_p = (*Np).inout_p.add(x - 1); /* -1 .. NUM_processor() do inout_p++ */
                *(*Np).number = b'-' as c_char;
            } else {
                x = strlen((*Np).L_positive_sign);
                if x != 0
                    && AMOUNT_TEST(Np, input_len, x)
                    && strncmp((*Np).inout_p, (*Np).L_positive_sign, x) == 0
                {
                    (*Np).inout_p = (*Np).inout_p.add(x - 1); /* -1 .. NUM_processor() do inout_p++ */
                    *(*Np).number = b'+' as c_char;
                }
            }
            if *(*Np).number == b' ' as c_char {
                /* no sign read */
                (*Np).inout_p = tmp;
            }
        }
        /*
         * try read non-locale sign, which happens only if format is not exact
         * and we cannot determine sign position of MI/PL/SG, an example:
         *
         * FM9.999999MI			   -> 5.01-
         *
         * if (.... && IS_LSIGN(Np->Num)==false) prevents read wrong formats
         * like to_number('1 -', '9S') where sign is not anchored to last
         * number.
         */
        else if !isread
            && IS_LSIGN((*Np).Num) == false as c_int
            && (IS_PLUS((*Np).Num) != 0 || IS_MINUS((*Np).Num) != 0)
        {
            #[cfg(DEBUG_TO_FROM_CHAR)]
            elog!(
                DEBUG_elog_output,
                "Try read simple post-sign (%c)",
                *(*Np).inout_p as c_int
            );

            /*
             * simple + -
             */
            if *(*Np).inout_p == b'-' as c_char || *(*Np).inout_p == b'+' as c_char {
                /* NUM_processor() do inout_p++ */
                *(*Np).number = *(*Np).inout_p;
            }
        }
    }
}

/*
 * #define IS_PREDEC_SPACE(_n) \
 *		(IS_ZERO((_n)->Num)==false && \
 *		 (_n)->number == (_n)->number_p && \
 *		 *(_n)->number == '0' && \
 *				 (_n)->Num->post != 0)
 */
#[inline(always)]
unsafe fn IS_PREDEC_SPACE(_n: *const NUMProc) -> bool {
    IS_ZERO((*_n).Num) == false as c_int
        && (*_n).number == (*_n).number_p
        && *(*_n).number == b'0' as c_char
        && (*(*_n).Num).post != 0
}

/*
 * Add digit or sign to number-string
 */
unsafe fn NUM_numpart_to_char(Np: *mut NUMProc, id: c_int) {
    pg_func!(NUM_numpart_to_char);
    let mut end: c_int;

    if IS_ROMAN((*Np).Num) != 0 {
        return;
    }

    /* Note: in this elog() output not set '\0' in 'inout' */

    #[cfg(DEBUG_TO_FROM_CHAR)]
    {
        /*
         * Np->num_curr is number of current item in format-picture, it is not
         * current position in inout!
         */
        elog!(
            DEBUG_elog_output,
            "SIGN_WROTE: %d, CURRENT: %d, NUMBER_P: \"%s\", INOUT: \"%s\"",
            (*Np).sign_wrote,
            (*Np).num_curr,
            (*Np).number_p,
            (*Np).inout
        );
    }
    (*Np).num_in = false as c_int;

    /*
     * Write sign if real number will write to output Note: IS_PREDEC_SPACE()
     * handle "9.9" --> " .1"
     */
    if (*Np).sign_wrote == false as c_int
        && ((*Np).num_curr >= (*Np).out_pre_spaces
            || (IS_ZERO((*Np).Num) != 0 && (*(*Np).Num).zero_start == (*Np).num_curr))
        && (!IS_PREDEC_SPACE(Np)
            || (!(*Np).last_relevant.is_null() && *(*Np).last_relevant == b'.' as c_char))
    {
        if IS_LSIGN((*Np).Num) != 0 {
            if (*(*Np).Num).lsign == NUM_LSIGN_PRE {
                NUM_add_locale_symbol(
                    Np,
                    if (*Np).sign == b'-' as c_int {
                        (*Np).L_negative_sign
                    } else {
                        (*Np).L_positive_sign
                    },
                );
                (*Np).sign_wrote = true as c_int;
            }
        } else if IS_BRACKET((*Np).Num) != 0 {
            *(*Np).inout_p = if (*Np).sign == b'+' as c_int {
                b' ' as c_char
            } else {
                b'<' as c_char
            };
            (*Np).inout_p = (*Np).inout_p.add(1);
            (*Np).sign_wrote = true as c_int;
        } else if (*Np).sign == b'+' as c_int {
            if IS_FILLMODE((*Np).Num) == 0 {
                *(*Np).inout_p = b' ' as c_char; /* Write + */
                (*Np).inout_p = (*Np).inout_p.add(1);
            }
            (*Np).sign_wrote = true as c_int;
        } else if (*Np).sign == b'-' as c_int {
            /* Write - */
            *(*Np).inout_p = b'-' as c_char;
            (*Np).inout_p = (*Np).inout_p.add(1);
            (*Np).sign_wrote = true as c_int;
        }
    }

    /*
     * digits / FM / Zero / Dec. point
     */
    if id == NUM_9 || id == NUM_0 || id == NUM_D || id == NUM_DEC {
        if (*Np).num_curr < (*Np).out_pre_spaces
            && ((*(*Np).Num).zero_start > (*Np).num_curr || IS_ZERO((*Np).Num) == 0)
        {
            /*
             * Write blank space
             */
            if IS_FILLMODE((*Np).Num) == 0 {
                *(*Np).inout_p = b' ' as c_char; /* Write ' ' */
                (*Np).inout_p = (*Np).inout_p.add(1);
            }
        } else if IS_ZERO((*Np).Num) != 0
            && (*Np).num_curr < (*Np).out_pre_spaces
            && (*(*Np).Num).zero_start <= (*Np).num_curr
        {
            /*
             * Write ZERO
             */
            *(*Np).inout_p = b'0' as c_char; /* Write '0' */
            (*Np).inout_p = (*Np).inout_p.add(1);
            (*Np).num_in = true as c_int;
        } else {
            /*
             * Write Decimal point
             */
            if *(*Np).number_p == b'.' as c_char {
                #[allow(clippy::if_same_then_else)] /* as the C has it */
                if (*Np).last_relevant.is_null() || *(*Np).last_relevant != b'.' as c_char {
                    NUM_add_locale_symbol(Np, (*Np).decimal); /* Write DEC/D */
                }
                /*
                 * Ora 'n' -- FM9.9 --> 'n.'
                 */
                else if IS_FILLMODE((*Np).Num) != 0
                    && !(*Np).last_relevant.is_null()
                    && *(*Np).last_relevant == b'.' as c_char
                {
                    NUM_add_locale_symbol(Np, (*Np).decimal); /* Write DEC/D */
                }
            } else {
                /*
                 * Write Digits
                 */
                if !(*Np).last_relevant.is_null()
                    && (*Np).number_p as *const c_char > (*Np).last_relevant
                    && id != NUM_0
                {
                }
                /*
                 * '0.1' -- 9.9 --> '  .1'
                 */
                else if IS_PREDEC_SPACE(Np) {
                    if IS_FILLMODE((*Np).Num) == 0 {
                        *(*Np).inout_p = b' ' as c_char;
                        (*Np).inout_p = (*Np).inout_p.add(1);
                    }
                    /*
                     * '0' -- FM9.9 --> '0.'
                     */
                    else if !(*Np).last_relevant.is_null()
                        && *(*Np).last_relevant == b'.' as c_char
                    {
                        *(*Np).inout_p = b'0' as c_char;
                        (*Np).inout_p = (*Np).inout_p.add(1);
                    }
                } else if *(*Np).number_p != 0 {
                    *(*Np).inout_p = *(*Np).number_p; /* Write DIGIT */
                    (*Np).inout_p = (*Np).inout_p.add(1);
                    (*Np).num_in = true as c_int;
                }
            }
            /* do not advance past end of string */
            if *(*Np).number_p != 0 {
                (*Np).number_p = (*Np).number_p.add(1);
            }
        }

        end = (*Np)
            .num_count
            .wrapping_add(if (*Np).out_pre_spaces != 0 { 1 } else { 0 })
            .wrapping_add(if IS_DECIMAL((*Np).Num) != 0 { 1 } else { 0 });

        if !(*Np).last_relevant.is_null()
            && core::ptr::eq((*Np).last_relevant, (*Np).number_p as *const c_char)
        {
            end = (*Np).num_curr;
        }

        if (*Np).num_curr.wrapping_add(1) == end {
            if (*Np).sign_wrote == true as c_int && IS_BRACKET((*Np).Num) != 0 {
                *(*Np).inout_p = if (*Np).sign == b'+' as c_int {
                    b' ' as c_char
                } else {
                    b'>' as c_char
                };
                (*Np).inout_p = (*Np).inout_p.add(1);
            } else if IS_LSIGN((*Np).Num) != 0 && (*(*Np).Num).lsign == NUM_LSIGN_POST {
                NUM_add_locale_symbol(
                    Np,
                    if (*Np).sign == b'-' as c_int {
                        (*Np).L_negative_sign
                    } else {
                        (*Np).L_positive_sign
                    },
                );
            }
        }
    }

    (*Np).num_curr = (*Np).num_curr.wrapping_add(1);
}

/*
 * Append locale-specific symbol to Np->inout.
 * Note we don't null-terminate the output
 */
unsafe fn NUM_add_locale_symbol(Np: *mut NUMProc, pattern: *const c_char) {
    let mut pattern_len: usize = strlen(pattern);

    /* Truncate symbol if it's potentially too long */
    if unlikely(pattern_len > NUM_MAX_ITEM_SIZ as usize) {
        pattern_len = pg_mbcliplen(pattern, pattern_len as c_int, NUM_MAX_ITEM_SIZ) as usize;
    }
    memcpy(
        (*Np).inout_p as *mut c_void,
        pattern as *const c_void,
        pattern_len,
    );
    (*Np).inout_p = (*Np).inout_p.add(pattern_len);
}

/*
 * Skip over "n" input characters, but only if they aren't numeric data
 */
unsafe fn NUM_eat_non_data_chars(Np: *mut NUMProc, mut n: c_int, input_len: usize) {
    let end: *const c_char = (*Np).inout.wrapping_add(input_len);

    /* while (n-- > 0); n is not read after the loop */
    while n > 0 {
        n -= 1;
        if OVERLOAD_TEST(Np, input_len) {
            break; /* end of input */
        }
        if !strchr(c"0123456789.,+-".as_ptr(), *(*Np).inout_p as c_int).is_null() {
            break; /* it's a data character */
        }
        (*Np).inout_p = (*Np)
            .inout_p
            .offset(pg_mblen_range((*Np).inout_p, end) as isize);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn NUM_processor(
    node: *mut FormatNode,
    Num: *mut NUMDesc,
    inout: *mut c_char,
    number: *mut c_char,
    input_len: usize,
    to_char_out_pre_spaces: c_int,
    sign: c_int,
    is_to_char: bool,
    collid: Oid,
) -> *mut c_char {
    pg_func!(NUM_processor);
    let mut n: *mut FormatNode;
    let mut _Np = MaybeUninit::<NUMProc>::uninit();
    let Np: *mut NUMProc = _Np.as_mut_ptr();
    let mut pattern: *const c_char;
    let mut pattern_len: usize;

    /* collid is unused, as in the C */
    let _ = collid;

    MemSet(Np as *mut c_void, 0, size_of::<NUMProc>());

    (*Np).Num = Num;
    (*Np).is_to_char = is_to_char;
    (*Np).number = number;
    (*Np).inout = inout;
    (*Np).last_relevant = null();
    (*Np).read_post = 0;
    (*Np).read_pre = 0;
    (*Np).read_dec = false as c_int;

    if (*(*Np).Num).zero_start != 0 {
        (*(*Np).Num).zero_start = (*(*Np).Num).zero_start.wrapping_sub(1);
    }

    if IS_EEEE((*Np).Num) != 0 {
        if !(*Np).is_to_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("\"EEEE\" not supported for input")
            );
        }
        return strcpy(inout, number);
    }

    /*
     * Sign
     */
    if is_to_char {
        (*Np).sign = sign;

        /* MI/PL/SG - write sign itself and not in number */
        if IS_PLUS((*Np).Num) != 0 || IS_MINUS((*Np).Num) != 0 {
            if IS_PLUS((*Np).Num) != 0 && IS_MINUS((*Np).Num) == false as c_int {
                (*Np).sign_wrote = false as c_int; /* need sign */
            } else {
                (*Np).sign_wrote = true as c_int; /* needn't sign */
            }
        } else {
            if (*Np).sign != b'-' as c_int {
                if IS_FILLMODE((*Np).Num) != 0 {
                    (*(*Np).Num).flag &= !NUM_F_BRACKET;
                }
            }

            if (*Np).sign == b'+' as c_int
                && IS_FILLMODE((*Np).Num) != 0
                && IS_LSIGN((*Np).Num) == false as c_int
            {
                (*Np).sign_wrote = true as c_int; /* needn't sign */
            } else {
                (*Np).sign_wrote = false as c_int; /* need sign */
            }

            if (*(*Np).Num).lsign == NUM_LSIGN_PRE && (*(*Np).Num).pre == (*(*Np).Num).pre_lsign_num
            {
                (*(*Np).Num).lsign = NUM_LSIGN_POST;
            }
        }
    } else {
        (*Np).sign = false as c_int;
    }

    /*
     * Count
     */
    (*Np).num_count = (*(*Np).Num)
        .post
        .wrapping_add((*(*Np).Num).pre)
        .wrapping_sub(1);

    if is_to_char {
        (*Np).out_pre_spaces = to_char_out_pre_spaces;

        if IS_FILLMODE((*Np).Num) != 0 && IS_DECIMAL((*Np).Num) != 0 {
            (*Np).last_relevant = get_last_relevant_decnum((*Np).number);

            /*
             * If any '0' specifiers are present, make sure we don't strip
             * those digits.  But don't advance last_relevant beyond the last
             * character of the Np->number string, which is a hazard if the
             * number got shortened due to precision limitations.
             */
            if !(*Np).last_relevant.is_null() && (*(*Np).Num).zero_end > (*Np).out_pre_spaces {
                let mut last_zero_pos: usize;
                let last_zero: *mut c_char;

                /* note that Np->number cannot be zero-length here */
                last_zero_pos = strlen((*Np).number).wrapping_sub(1);
                /* Min(size_t, int): the int is converted to size_t */
                last_zero_pos = Min(
                    last_zero_pos,
                    (*(*Np).Num).zero_end.wrapping_sub((*Np).out_pre_spaces) as usize,
                );
                last_zero = (*Np).number.wrapping_add(last_zero_pos);
                if (*Np).last_relevant < last_zero as *const c_char {
                    (*Np).last_relevant = last_zero;
                }
            }
        }

        if (*Np).sign_wrote == false as c_int && (*Np).out_pre_spaces == 0 {
            (*Np).num_count = (*Np).num_count.wrapping_add(1);
        }
    } else {
        (*Np).out_pre_spaces = 0;
        *(*Np).number = b' ' as c_char; /* sign space */
        *(*Np).number.add(1) = b'\0' as c_char;
    }

    (*Np).num_in = 0;
    (*Np).num_curr = 0;

    #[cfg(DEBUG_TO_FROM_CHAR)]
    elog!(
        DEBUG_elog_output,
        "\n\tSIGN: '%c'\n\tNUM: '%s'\n\tPRE: %d\n\tPOST: %d\n\tNUM_COUNT: %d\n\tNUM_PRE: %d\n\tSIGN_WROTE: %s\n\tZERO: %s\n\tZERO_START: %d\n\tZERO_END: %d\n\tLAST_RELEVANT: %s\n\tBRACKET: %s\n\tPLUS: %s\n\tMINUS: %s\n\tFILLMODE: %s\n\tROMAN: %s\n\tEEEE: %s",
        (*Np).sign,
        (*Np).number,
        (*(*Np).Num).pre,
        (*(*Np).Num).post,
        (*Np).num_count,
        (*Np).out_pre_spaces,
        if (*Np).sign_wrote != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        if IS_ZERO((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        (*(*Np).Num).zero_start,
        (*(*Np).Num).zero_end,
        if !(*Np).last_relevant.is_null() {
            (*Np).last_relevant
        } else {
            c"<not set>".as_ptr()
        },
        if IS_BRACKET((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        if IS_PLUS((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        if IS_MINUS((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        if IS_FILLMODE((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        if IS_ROMAN((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        },
        if IS_EEEE((*Np).Num) != 0 {
            c"Yes".as_ptr()
        } else {
            c"No".as_ptr()
        }
    );

    /*
     * Locale
     */
    NUM_prepare_locale(Np);

    /*
     * Processor direct cycle
     */
    if (*Np).is_to_char {
        (*Np).number_p = (*Np).number;
    } else {
        (*Np).number_p = (*Np).number.add(1); /* first char is space for sign */
    }

    n = node;
    (*Np).inout_p = (*Np).inout;
    while (*n).type_ != NODE_TYPE_END {
        if !(*Np).is_to_char {
            /*
             * Check at least one byte remains to be scanned.  (In actions
             * below, must use AMOUNT_TEST if we want to read more bytes than
             * that.)
             */
            if OVERLOAD_TEST(Np, input_len) {
                break;
            }
        }

        /*
         * Format pictures actions
         */
        if (*n).type_ == NODE_TYPE_ACTION {
            /*
             * Create/read digit/zero/blank/sign/special-case
             *
             * 'NUM_S' note: The locale sign is anchored to number and we
             * read/write it when we work with first or last number
             * (NUM_0/NUM_9).  This is why NUM_S is missing in switch().
             *
             * Notice the "Np->inout_p++" at the bottom of the loop.  This is
             * why most of the actions advance inout_p one less than you might
             * expect.  In cases where we don't want that increment to happen,
             * a switch case ends with "continue" not "break".
             *
             * Here a C "continue" is `n = n.add(1); continue;` (the for()
             * step) and a C "break" out of the switch falls to the
             * increment below the match.
             */
            match (*(*n).key).id {
                NUM_9 | NUM_0 | NUM_DEC | NUM_D => {
                    if (*Np).is_to_char {
                        NUM_numpart_to_char(Np, (*(*n).key).id);
                        n = n.add(1);
                        continue; /* for() */
                    } else {
                        NUM_numpart_from_char(Np, (*(*n).key).id, input_len);
                        /* switch() case: */
                    }
                }

                NUM_COMMA => {
                    if (*Np).is_to_char {
                        if (*Np).num_in == 0 {
                            if IS_FILLMODE((*Np).Num) != 0 {
                                n = n.add(1);
                                continue;
                            } else {
                                *(*Np).inout_p = b' ' as c_char;
                            }
                        } else {
                            *(*Np).inout_p = b',' as c_char;
                        }
                    } else {
                        if (*Np).num_in == 0 {
                            if IS_FILLMODE((*Np).Num) != 0 {
                                n = n.add(1);
                                continue;
                            }
                        }
                        if *(*Np).inout_p != b',' as c_char {
                            n = n.add(1);
                            continue;
                        }
                    }
                }

                NUM_G => {
                    pattern = (*Np).L_thousands_sep;
                    pattern_len = strlen(pattern);
                    if (*Np).is_to_char {
                        /* Truncate symbol if it's potentially too long */
                        if unlikely(pattern_len > NUM_MAX_ITEM_SIZ as usize) {
                            pattern_len =
                                pg_mbcliplen(pattern, pattern_len as c_int, NUM_MAX_ITEM_SIZ)
                                    as usize;
                        }
                        if (*Np).num_in == 0 {
                            if IS_FILLMODE((*Np).Num) != 0 {
                                n = n.add(1);
                                continue;
                            } else {
                                /* just in case there are MB chars */
                                pattern_len =
                                    pg_mbstrlen_with_len(pattern, pattern_len as c_int) as usize;
                                memset((*Np).inout_p as *mut c_void, b' ' as c_int, pattern_len);
                                (*Np).inout_p =
                                    (*Np).inout_p.wrapping_add(pattern_len.wrapping_sub(1));
                            }
                        } else {
                            memcpy(
                                (*Np).inout_p as *mut c_void,
                                pattern as *const c_void,
                                pattern_len,
                            );
                            (*Np).inout_p = (*Np).inout_p.wrapping_add(pattern_len.wrapping_sub(1));
                        }
                    } else {
                        /* Here we do not truncate the symbol ... */
                        if (*Np).num_in == 0 {
                            if IS_FILLMODE((*Np).Num) != 0 {
                                n = n.add(1);
                                continue;
                            }
                        }

                        /*
                         * Because L_thousands_sep typically contains data
                         * characters (either '.' or ','), we can't use
                         * NUM_eat_non_data_chars here.  Instead skip only if
                         * the input matches L_thousands_sep.
                         */
                        if AMOUNT_TEST(Np, input_len, pattern_len)
                            && strncmp((*Np).inout_p, pattern, pattern_len) == 0
                        {
                            (*Np).inout_p = (*Np).inout_p.wrapping_add(pattern_len.wrapping_sub(1));
                        } else {
                            n = n.add(1);
                            continue;
                        }
                    }
                }

                NUM_L => {
                    pattern = (*Np).L_currency_symbol;
                    if (*Np).is_to_char {
                        /* Truncate symbol if it's potentially too long */
                        pattern_len = strlen(pattern);
                        if unlikely(pattern_len > NUM_MAX_ITEM_SIZ as usize) {
                            pattern_len =
                                pg_mbcliplen(pattern, pattern_len as c_int, NUM_MAX_ITEM_SIZ)
                                    as usize;
                        }

                        memcpy(
                            (*Np).inout_p as *mut c_void,
                            pattern as *const c_void,
                            pattern_len,
                        );
                        (*Np).inout_p = (*Np).inout_p.wrapping_add(pattern_len.wrapping_sub(1));
                    } else {
                        /* Here we do not truncate the symbol ... */
                        NUM_eat_non_data_chars(Np, pg_mbstrlen(pattern), input_len);
                        n = n.add(1);
                        continue;
                    }
                }

                NUM_RN | NUM_rn => {
                    if (*Np).is_to_char {
                        let number_p: *const c_char;

                        if (*(*n).key).id == NUM_rn {
                            number_p = asc_tolower_z((*Np).number_p);
                        } else {
                            number_p = (*Np).number_p;
                        }
                        if IS_FILLMODE((*Np).Num) != 0 {
                            strcpy((*Np).inout_p, number_p);
                        } else {
                            sprintf!((*Np).inout_p, "%15s", number_p);
                        }
                        (*Np).inout_p = (*Np)
                            .inout_p
                            .wrapping_add(strlen((*Np).inout_p).wrapping_sub(1));
                    } else {
                        let roman_result: c_int = roman_to_int(Np, input_len);
                        let numlen: c_int;

                        if roman_result < 0 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                                errmsg!("invalid Roman numeral")
                            );
                        }
                        numlen = sprintf!((*Np).number_p, "%d", roman_result);
                        (*Np).number_p = (*Np).number_p.offset(numlen as isize);
                        (*(*Np).Num).pre = numlen;
                        (*(*Np).Num).post = 0;
                        n = n.add(1);
                        continue; /* roman_to_int ate all the chars */
                    }
                }

                NUM_th => {
                    if IS_ROMAN((*Np).Num) != 0
                        || *(*Np).number == b'#' as c_char
                        || (*Np).sign == b'-' as c_int
                        || IS_DECIMAL((*Np).Num) != 0
                    {
                        n = n.add(1);
                        continue;
                    }

                    if (*Np).is_to_char {
                        strcpy((*Np).inout_p, get_th((*Np).number, TH_LOWER));
                        (*Np).inout_p = (*Np).inout_p.add(1);
                    } else {
                        /* All variants of 'th' occupy 2 characters */
                        NUM_eat_non_data_chars(Np, 2, input_len);
                        n = n.add(1);
                        continue;
                    }
                }

                NUM_TH => {
                    if IS_ROMAN((*Np).Num) != 0
                        || *(*Np).number == b'#' as c_char
                        || (*Np).sign == b'-' as c_int
                        || IS_DECIMAL((*Np).Num) != 0
                    {
                        n = n.add(1);
                        continue;
                    }

                    if (*Np).is_to_char {
                        strcpy((*Np).inout_p, get_th((*Np).number, TH_UPPER));
                        (*Np).inout_p = (*Np).inout_p.add(1);
                    } else {
                        /* All variants of 'TH' occupy 2 characters */
                        NUM_eat_non_data_chars(Np, 2, input_len);
                        n = n.add(1);
                        continue;
                    }
                }

                NUM_MI => {
                    if (*Np).is_to_char {
                        if (*Np).sign == b'-' as c_int {
                            *(*Np).inout_p = b'-' as c_char;
                        } else if IS_FILLMODE((*Np).Num) != 0 {
                            n = n.add(1);
                            continue;
                        } else {
                            *(*Np).inout_p = b' ' as c_char;
                        }
                    } else {
                        if *(*Np).inout_p == b'-' as c_char {
                            *(*Np).number = b'-' as c_char;
                        } else {
                            NUM_eat_non_data_chars(Np, 1, input_len);
                            n = n.add(1);
                            continue;
                        }
                    }
                }

                NUM_PL => {
                    if (*Np).is_to_char {
                        if (*Np).sign == b'+' as c_int {
                            *(*Np).inout_p = b'+' as c_char;
                        } else if IS_FILLMODE((*Np).Num) != 0 {
                            n = n.add(1);
                            continue;
                        } else {
                            *(*Np).inout_p = b' ' as c_char;
                        }
                    } else {
                        if *(*Np).inout_p == b'+' as c_char {
                            *(*Np).number = b'+' as c_char;
                        } else {
                            NUM_eat_non_data_chars(Np, 1, input_len);
                            n = n.add(1);
                            continue;
                        }
                    }
                }

                NUM_SG => {
                    if (*Np).is_to_char {
                        *(*Np).inout_p = (*Np).sign as c_char;
                    } else {
                        if *(*Np).inout_p == b'-' as c_char {
                            *(*Np).number = b'-' as c_char;
                        } else if *(*Np).inout_p == b'+' as c_char {
                            *(*Np).number = b'+' as c_char;
                        } else {
                            NUM_eat_non_data_chars(Np, 1, input_len);
                            n = n.add(1);
                            continue;
                        }
                    }
                }

                _ => {
                    n = n.add(1);
                    continue;
                }
            }
        } else {
            /*
             * In TO_CHAR, non-pattern characters in the format are copied to
             * the output.  In TO_NUMBER, we skip one input character for each
             * non-pattern format character, whether or not it matches the
             * format character.
             */
            if (*Np).is_to_char {
                strcpy((*Np).inout_p, (&raw const (*n).character).cast::<c_char>());
                (*Np).inout_p = (*Np).inout_p.add(strlen((*Np).inout_p));
            } else {
                (*Np).inout_p = (*Np)
                    .inout_p
                    .offset(
                        pg_mblen_range((*Np).inout_p, (*Np).inout.wrapping_add(input_len)) as isize,
                    );
            }
            n = n.add(1);
            continue;
        }
        (*Np).inout_p = (*Np).inout_p.wrapping_add(1);
        n = n.add(1);
    }

    if (*Np).is_to_char {
        *(*Np).inout_p = b'\0' as c_char;
        (*Np).inout
    } else {
        if *(*Np).number_p.wrapping_sub(1) == b'.' as c_char {
            *(*Np).number_p.wrapping_sub(1) = b'\0' as c_char;
        } else {
            *(*Np).number_p = b'\0' as c_char;
        }

        /*
         * Correction - precision of dec. number
         */
        (*(*Np).Num).post = (*Np).read_post;

        #[cfg(DEBUG_TO_FROM_CHAR)]
        elog!(DEBUG_elog_output, "TO_NUMBER (number): '%s'", (*Np).number);
        (*Np).number
    }
}

/*
 * MACRO: Start part of NUM - for all NUM's to_char variants
 *	(sorry, but I hate copy same code - macro is better..)
 *
 * #define NUM_TOCHAR_prepare \
 * do { \
 *	int len = VARSIZE_ANY_EXHDR(fmt); \
 *	if (len <= 0 || len >= (INT_MAX-VARHDRSZ)/NUM_MAX_ITEM_SIZ)		\
 *		PG_RETURN_TEXT_P(cstring_to_text("")); \
 *	result	= (text *) palloc0((len * NUM_MAX_ITEM_SIZ) + 1 + VARHDRSZ);	\
 *	format	= NUM_cache(len, &Num, fmt, &shouldFree);		\
 * } while (0)
 *
 * The C macro reads and sets the caller's locals; here they are passed in.
 * It returns from the caller, so it is a macro.
 */
macro_rules! NUM_TOCHAR_prepare {
    ($fmt:ident, $result:ident, $format:ident, $Num:ident, $shouldFree:ident) => {{
        let len: c_int = VARSIZE_ANY_EXHDR($fmt) as c_int;
        if len <= 0 || len >= (INT_MAX - VARHDRSZ) / NUM_MAX_ITEM_SIZ {
            return PointerGetDatum(cstring_to_text(c"".as_ptr()));
        }
        $result = palloc0(((len * NUM_MAX_ITEM_SIZ) + 1 + VARHDRSZ) as Size) as *mut text;
        $format = NUM_cache(len, $Num, $fmt, &raw mut $shouldFree);
    }};
}

/*
 * MACRO: Finish part of NUM
 *
 * #define NUM_TOCHAR_finish \
 * do { \
 *	size_t	len; \
 *									\
 *	NUM_processor(format, &Num, VARDATA(result), numstr, 0, out_pre_spaces, sign, true, PG_GET_COLLATION()); \
 *									\
 *	if (shouldFree)					\
 *		pfree(format);				\
 *									\
 *	(comment below)
 *	len = strlen(VARDATA(result));	\
 *	SET_VARSIZE(result, len + VARHDRSZ); \
 * } while (0)
 *
 * The C macro reads the caller's locals; here they are passed in.
 */
#[allow(clippy::too_many_arguments)]
#[inline(always)]
unsafe fn NUM_TOCHAR_finish(
    fcinfo: FunctionCallInfo,
    format: *mut FormatNode,
    Num: *mut NUMDesc,
    result: *mut text,
    numstr: *mut c_char,
    out_pre_spaces: c_int,
    sign: c_int,
    shouldFree: bool,
) {
    let len: usize;

    NUM_processor(
        format,
        Num,
        VARDATA(result),
        numstr,
        0,
        out_pre_spaces,
        sign,
        true,
        PG_GET_COLLATION(fcinfo),
    );

    if shouldFree {
        pfree(format as *mut c_void);
    }

    /*
     * Convert null-terminated representation of result to standard text.
     * The result is usually much bigger than it needs to be, but there
     * seems little point in realloc'ing it smaller.
     */
    len = strlen(VARDATA(result));
    SET_VARSIZE(result, len.wrapping_add(VARHDRSZ as usize));
}

/*
 * NUMERIC to_number() (convert string to numeric)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_to_number(fcinfo: FunctionCallInfo) -> Datum {
    let value: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut Num = MaybeUninit::<NUMDesc>::uninit();
    let Num: *mut NUMDesc = Num.as_mut_ptr();
    let mut result: Datum;
    let format: *mut FormatNode;
    let numstr: *mut c_char;
    let mut shouldFree: bool = false;
    let len: c_int; /* "= 0" in the C; that value is never read */
    let scale: c_int;
    let precision: c_int;

    len = VARSIZE_ANY_EXHDR(fmt) as c_int;

    if len <= 0 || len >= INT_MAX / NUM_MAX_ITEM_SIZ {
        PG_RETURN_NULL!(fcinfo);
    }

    format = NUM_cache(len, Num, fmt, &raw mut shouldFree);

    numstr = palloc(((len * NUM_MAX_ITEM_SIZ) + 1) as Size) as *mut c_char;

    NUM_processor(
        format,
        Num,
        VARDATA_ANY(value),
        numstr,
        VARSIZE_ANY_EXHDR(value),
        0,
        0,
        false,
        PG_GET_COLLATION(fcinfo),
    );

    scale = (*Num).post;
    precision = (*Num).pre.wrapping_add((*Num).multi).wrapping_add(scale);

    if shouldFree {
        pfree(format as *mut c_void);
    }

    result = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(numstr),
        ObjectIdGetDatum(InvalidOid),
        Int32GetDatum(((precision << 16) | scale).wrapping_add(VARHDRSZ)),
    );

    if IS_MULTI(Num) != 0 {
        let x: Numeric;
        let a: Numeric = int64_to_numeric(10);
        let b: Numeric = int64_to_numeric((*Num).multi.wrapping_neg() as int64);

        x = DatumGetNumeric(DirectFunctionCall2(
            numeric_power,
            NumericGetDatum(a),
            NumericGetDatum(b),
        ));
        result = DirectFunctionCall2(numeric_mul, result, NumericGetDatum(x));
    }

    pfree(numstr as *mut c_void);
    result
}

/*
 * NUMERIC to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let value: Numeric = PG_GETARG_NUMERIC(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut Num = MaybeUninit::<NUMDesc>::uninit();
    let Num: *mut NUMDesc = Num.as_mut_ptr();
    let format: *mut FormatNode;
    let result: *mut text;
    let mut shouldFree: bool = false;
    let mut out_pre_spaces: c_int = 0;
    let mut sign: c_int = 0;
    let mut numstr: *mut c_char;
    let orgnum: *mut c_char;
    let p: *mut c_char;

    NUM_TOCHAR_prepare!(fmt, result, format, Num, shouldFree);

    /*
     * On DateType depend part (numeric)
     */
    if IS_ROMAN(Num) != 0 {
        let mut intvalue: int32;
        /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };

        /* Round and convert to int */
        intvalue = numeric_int4_safe(value, &raw mut escontext as *mut Node);
        /* On overflow, just use PG_INT32_MAX; int_to_roman will cope */
        if escontext.error_occurred {
            intvalue = PG_INT32_MAX;
        }
        numstr = int_to_roman(intvalue);
    } else if IS_EEEE(Num) != 0 {
        orgnum = numeric_out_sci(value, (*Num).post);

        /*
         * numeric_out_sci() does not emit a sign for positive numbers.  We
         * need to add a space in this case so that positive and negative
         * numbers are aligned.  Also must check for NaN/infinity cases, which
         * we handle the same way as in float8_to_char.
         */
        if strcmp(orgnum, c"NaN".as_ptr()) == 0
            || strcmp(orgnum, c"Infinity".as_ptr()) == 0
            || strcmp(orgnum, c"-Infinity".as_ptr()) == 0
        {
            /*
             * Allow 6 characters for the leading sign, the decimal point,
             * "e", the exponent's sign and two exponent digits.
             */
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(7) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(6),
            );
            *numstr = b' ' as c_char;
            *numstr.offset((*Num).pre as isize).add(1) = b'.' as c_char;
        } else if *orgnum != b'-' as c_char {
            numstr = palloc(strlen(orgnum).wrapping_add(2)) as *mut c_char;
            *numstr = b' ' as c_char;
            strcpy(numstr.add(1), orgnum);
        } else {
            numstr = orgnum;
        }
    } else {
        let numstr_pre_len: usize;
        let mut val: Numeric = value;
        let mut x: Numeric;

        if IS_MULTI(Num) != 0 {
            let a: Numeric = int64_to_numeric(10);
            let b: Numeric = int64_to_numeric((*Num).multi as int64);

            x = DatumGetNumeric(DirectFunctionCall2(
                numeric_power,
                NumericGetDatum(a),
                NumericGetDatum(b),
            ));
            val = DatumGetNumeric(DirectFunctionCall2(
                numeric_mul,
                NumericGetDatum(value),
                NumericGetDatum(x),
            ));
            (*Num).pre = (*Num).pre.wrapping_add((*Num).multi);
        }

        x = DatumGetNumeric(DirectFunctionCall2(
            numeric_round,
            NumericGetDatum(val),
            Int32GetDatum((*Num).post),
        ));
        orgnum = DatumGetCString(DirectFunctionCall1(numeric_out, NumericGetDatum(x)));

        if *orgnum == b'-' as c_char {
            sign = b'-' as c_int;
            numstr = orgnum.add(1);
        } else {
            sign = b'+' as c_int;
            numstr = orgnum;
        }

        p = strchr(numstr, b'.' as c_int);
        if !p.is_null() {
            numstr_pre_len = p.offset_from(numstr) as usize;
        } else {
            numstr_pre_len = strlen(numstr);
        }

        /* needs padding? */
        if numstr_pre_len < (*Num).pre as usize {
            out_pre_spaces = ((*Num).pre as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        /* overflowed prefix digit format? */
        else if numstr_pre_len > (*Num).pre as usize {
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(2) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(1),
            );
            *numstr.offset((*Num).pre as isize) = b'.' as c_char;
        }
    }

    NUM_TOCHAR_finish(
        fcinfo,
        format,
        Num,
        result,
        numstr,
        out_pre_spaces,
        sign,
        shouldFree,
    );
    PointerGetDatum(result)
}

/*
 * INT4 to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let mut value: int32 = PG_GETARG_INT32(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut Num = MaybeUninit::<NUMDesc>::uninit();
    let Num: *mut NUMDesc = Num.as_mut_ptr();
    let format: *mut FormatNode;
    let result: *mut text;
    let mut shouldFree: bool = false;
    let mut out_pre_spaces: c_int = 0;
    let mut sign: c_int = 0;
    let mut numstr: *mut c_char;
    let mut orgnum: *mut c_char;

    NUM_TOCHAR_prepare!(fmt, result, format, Num, shouldFree);

    /*
     * On DateType depend part (int32)
     */
    if IS_ROMAN(Num) != 0 {
        numstr = int_to_roman(value);
    } else if IS_EEEE(Num) != 0 {
        /* we can do it easily because float8 won't lose any precision */
        let val: float8 = value as float8;

        orgnum = psprintf!("%+.*e", (*Num).post, val);

        /*
         * Swap a leading positive sign for a space.
         */
        if *orgnum == b'+' as c_char {
            *orgnum = b' ' as c_char;
        }

        numstr = orgnum;
    } else {
        let numstr_pre_len: usize;

        if IS_MULTI(Num) != 0 {
            let multi: c_double = pow(10 as c_double, (*Num).multi as c_double);

            value = DatumGetInt32(DirectFunctionCall2(
                int4mul,
                Int32GetDatum(value),
                DirectFunctionCall1(dtoi4, Float8GetDatum(multi)),
            ));
            (*Num).pre = (*Num).pre.wrapping_add((*Num).multi);
        }

        orgnum = DatumGetCString(DirectFunctionCall1(int4out, Int32GetDatum(value)));

        if *orgnum == b'-' as c_char {
            sign = b'-' as c_int;
            orgnum = orgnum.add(1);
        } else {
            sign = b'+' as c_int;
        }

        numstr_pre_len = strlen(orgnum);

        /* post-decimal digits?  Pad out with zeros. */
        if (*Num).post != 0 {
            numstr = palloc(
                numstr_pre_len
                    .wrapping_add((*Num).post as usize)
                    .wrapping_add(2),
            ) as *mut c_char;
            strcpy(numstr, orgnum);
            *numstr.add(numstr_pre_len) = b'.' as c_char;
            memset(
                numstr.add(numstr_pre_len).add(1) as *mut c_void,
                b'0' as c_int,
                (*Num).post as usize,
            );
            *numstr
                .add(numstr_pre_len)
                .offset((*Num).post as isize)
                .add(1) = b'\0' as c_char;
        } else {
            numstr = orgnum;
        }

        /* needs padding? */
        if numstr_pre_len < (*Num).pre as usize {
            out_pre_spaces = ((*Num).pre as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        /* overflowed prefix digit format? */
        else if numstr_pre_len > (*Num).pre as usize {
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(2) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(1),
            );
            *numstr.offset((*Num).pre as isize) = b'.' as c_char;
        }
    }

    NUM_TOCHAR_finish(
        fcinfo,
        format,
        Num,
        result,
        numstr,
        out_pre_spaces,
        sign,
        shouldFree,
    );
    PointerGetDatum(result)
}

/*
 * INT8 to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let mut value: int64 = PG_GETARG_INT64(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut Num = MaybeUninit::<NUMDesc>::uninit();
    let Num: *mut NUMDesc = Num.as_mut_ptr();
    let format: *mut FormatNode;
    let result: *mut text;
    let mut shouldFree: bool = false;
    let mut out_pre_spaces: c_int = 0;
    let mut sign: c_int = 0;
    let mut numstr: *mut c_char;
    let mut orgnum: *mut c_char;

    NUM_TOCHAR_prepare!(fmt, result, format, Num, shouldFree);

    /*
     * On DateType depend part (int64)
     */
    if IS_ROMAN(Num) != 0 {
        let intvalue: int32;

        /* On overflow, just use PG_INT32_MAX; int_to_roman will cope */
        if value <= PG_INT32_MAX as int64 && value >= PG_INT32_MIN as int64 {
            intvalue = value as int32;
        } else {
            intvalue = PG_INT32_MAX;
        }
        numstr = int_to_roman(intvalue);
    } else if IS_EEEE(Num) != 0 {
        /* to avoid loss of precision, must go via numeric not float8 */
        orgnum = numeric_out_sci(int64_to_numeric(value), (*Num).post);

        /*
         * numeric_out_sci() does not emit a sign for positive numbers.  We
         * need to add a space in this case so that positive and negative
         * numbers are aligned.  We don't have to worry about NaN/inf here.
         */
        if *orgnum != b'-' as c_char {
            numstr = palloc(strlen(orgnum).wrapping_add(2)) as *mut c_char;
            *numstr = b' ' as c_char;
            strcpy(numstr.add(1), orgnum);
        } else {
            numstr = orgnum;
        }
    } else {
        let numstr_pre_len: usize;

        if IS_MULTI(Num) != 0 {
            let multi: c_double = pow(10 as c_double, (*Num).multi as c_double);

            value = DatumGetInt64(DirectFunctionCall2(
                int8mul,
                Int64GetDatum(value),
                DirectFunctionCall1(dtoi8, Float8GetDatum(multi)),
            ));
            (*Num).pre = (*Num).pre.wrapping_add((*Num).multi);
        }

        orgnum = DatumGetCString(DirectFunctionCall1(int8out, Int64GetDatum(value)));

        if *orgnum == b'-' as c_char {
            sign = b'-' as c_int;
            orgnum = orgnum.add(1);
        } else {
            sign = b'+' as c_int;
        }

        numstr_pre_len = strlen(orgnum);

        /* post-decimal digits?  Pad out with zeros. */
        if (*Num).post != 0 {
            numstr = palloc(
                numstr_pre_len
                    .wrapping_add((*Num).post as usize)
                    .wrapping_add(2),
            ) as *mut c_char;
            strcpy(numstr, orgnum);
            *numstr.add(numstr_pre_len) = b'.' as c_char;
            memset(
                numstr.add(numstr_pre_len).add(1) as *mut c_void,
                b'0' as c_int,
                (*Num).post as usize,
            );
            *numstr
                .add(numstr_pre_len)
                .offset((*Num).post as isize)
                .add(1) = b'\0' as c_char;
        } else {
            numstr = orgnum;
        }

        /* needs padding? */
        if numstr_pre_len < (*Num).pre as usize {
            out_pre_spaces = ((*Num).pre as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        /* overflowed prefix digit format? */
        else if numstr_pre_len > (*Num).pre as usize {
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(2) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(1),
            );
            *numstr.offset((*Num).pre as isize) = b'.' as c_char;
        }
    }

    NUM_TOCHAR_finish(
        fcinfo,
        format,
        Num,
        result,
        numstr,
        out_pre_spaces,
        sign,
        shouldFree,
    );
    PointerGetDatum(result)
}

/*
 * FLOAT4 to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let mut value: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut Num = MaybeUninit::<NUMDesc>::uninit();
    let Num: *mut NUMDesc = Num.as_mut_ptr();
    let format: *mut FormatNode;
    let result: *mut text;
    let mut shouldFree: bool = false;
    let mut out_pre_spaces: c_int = 0;
    let mut sign: c_int = 0;
    let mut numstr: *mut c_char;
    let p: *mut c_char;

    NUM_TOCHAR_prepare!(fmt, result, format, Num, shouldFree);

    if IS_ROMAN(Num) != 0 {
        let intvalue: int32;

        /* See notes in ftoi4() */
        /* rint() takes and returns a double; the result is stored back in float */
        value = rint(value as c_double) as float4;
        /* On overflow, just use PG_INT32_MAX; int_to_roman will cope */
        /* isnan() of a float: widening to double keeps a NaN a NaN */
        if isnan(value as c_double) == 0 && FLOAT4_FITS_IN_INT32(value) {
            /* in range: the test above leaves only values the conversion defines */
            intvalue = value as int32;
        } else {
            intvalue = PG_INT32_MAX;
        }
        numstr = int_to_roman(intvalue);
    } else if IS_EEEE(Num) != 0 {
        if isnan(value as c_double) != 0 || isinf(value as c_double) != 0 {
            /*
             * Allow 6 characters for the leading sign, the decimal point,
             * "e", the exponent's sign and two exponent digits.
             */
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(7) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(6),
            );
            *numstr = b' ' as c_char;
            *numstr.offset((*Num).pre as isize).add(1) = b'.' as c_char;
        } else {
            /* the float is promoted to double for the variadic call */
            numstr = psprintf!("%+.*e", (*Num).post, value as c_double);

            /*
             * Swap a leading positive sign for a space.
             */
            if *numstr == b'+' as c_char {
                *numstr = b' ' as c_char;
            }
        }
    } else {
        let mut val: float4 = value;
        let mut orgnum: *mut c_char;
        let mut numstr_pre_len: usize;

        if IS_MULTI(Num) != 0 {
            /* pow() returns a double, stored in a float */
            let multi: c_float = pow(10 as c_double, (*Num).multi as c_double) as c_float;

            val = value * multi;
            (*Num).pre = (*Num).pre.wrapping_add((*Num).multi);
        }

        orgnum = psprintf!("%.0f", fabs(val as c_double));
        numstr_pre_len = strlen(orgnum);

        /* adjust post digits to fit max float digits */
        if numstr_pre_len >= FLT_DIG as usize {
            (*Num).post = 0;
        } else if numstr_pre_len.wrapping_add((*Num).post as usize) > FLT_DIG as usize {
            (*Num).post = (FLT_DIG as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        /* the float is promoted to double for the variadic call */
        orgnum = psprintf!("%.*f", (*Num).post, val as c_double);

        if *orgnum == b'-' as c_char {
            /* < 0 */
            sign = b'-' as c_int;
            numstr = orgnum.add(1);
        } else {
            sign = b'+' as c_int;
            numstr = orgnum;
        }

        p = strchr(numstr, b'.' as c_int);
        if !p.is_null() {
            numstr_pre_len = p.offset_from(numstr) as usize;
        } else {
            numstr_pre_len = strlen(numstr);
        }

        /* needs padding? */
        if numstr_pre_len < (*Num).pre as usize {
            out_pre_spaces = ((*Num).pre as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        /* overflowed prefix digit format? */
        else if numstr_pre_len > (*Num).pre as usize {
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(2) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(1),
            );
            *numstr.offset((*Num).pre as isize) = b'.' as c_char;
        }
    }

    NUM_TOCHAR_finish(
        fcinfo,
        format,
        Num,
        result,
        numstr,
        out_pre_spaces,
        sign,
        shouldFree,
    );
    PointerGetDatum(result)
}

/*
 * FLOAT8 to_char()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_to_char(fcinfo: FunctionCallInfo) -> Datum {
    let mut value: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let fmt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut Num = MaybeUninit::<NUMDesc>::uninit();
    let Num: *mut NUMDesc = Num.as_mut_ptr();
    let format: *mut FormatNode;
    let result: *mut text;
    let mut shouldFree: bool = false;
    let mut out_pre_spaces: c_int = 0;
    let mut sign: c_int = 0;
    let mut numstr: *mut c_char;
    let p: *mut c_char;

    NUM_TOCHAR_prepare!(fmt, result, format, Num, shouldFree);

    if IS_ROMAN(Num) != 0 {
        let intvalue: int32;

        /* See notes in dtoi4() */
        value = rint(value);
        /* On overflow, just use PG_INT32_MAX; int_to_roman will cope */
        if isnan(value) == 0 && FLOAT8_FITS_IN_INT32(value) {
            /* in range: the test above leaves only values the conversion defines */
            intvalue = value as int32;
        } else {
            intvalue = PG_INT32_MAX;
        }
        numstr = int_to_roman(intvalue);
    } else if IS_EEEE(Num) != 0 {
        if isnan(value) != 0 || isinf(value) != 0 {
            /*
             * Allow 6 characters for the leading sign, the decimal point,
             * "e", the exponent's sign and two exponent digits.
             */
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(7) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(6),
            );
            *numstr = b' ' as c_char;
            *numstr.offset((*Num).pre as isize).add(1) = b'.' as c_char;
        } else {
            numstr = psprintf!("%+.*e", (*Num).post, value);

            /*
             * Swap a leading positive sign for a space.
             */
            if *numstr == b'+' as c_char {
                *numstr = b' ' as c_char;
            }
        }
    } else {
        let mut val: float8 = value;
        let mut orgnum: *mut c_char;
        let mut numstr_pre_len: usize;

        if IS_MULTI(Num) != 0 {
            let multi: c_double = pow(10 as c_double, (*Num).multi as c_double);

            val = value * multi;
            (*Num).pre = (*Num).pre.wrapping_add((*Num).multi);
        }

        orgnum = psprintf!("%.0f", fabs(val));
        numstr_pre_len = strlen(orgnum);

        /* adjust post digits to fit max double digits */
        if numstr_pre_len >= DBL_DIG as usize {
            (*Num).post = 0;
        } else if numstr_pre_len.wrapping_add((*Num).post as usize) > DBL_DIG as usize {
            (*Num).post = (DBL_DIG as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        orgnum = psprintf!("%.*f", (*Num).post, val);

        if *orgnum == b'-' as c_char {
            /* < 0 */
            sign = b'-' as c_int;
            numstr = orgnum.add(1);
        } else {
            sign = b'+' as c_int;
            numstr = orgnum;
        }

        p = strchr(numstr, b'.' as c_int);
        if !p.is_null() {
            numstr_pre_len = p.offset_from(numstr) as usize;
        } else {
            numstr_pre_len = strlen(numstr);
        }

        /* needs padding? */
        if numstr_pre_len < (*Num).pre as usize {
            out_pre_spaces = ((*Num).pre as usize).wrapping_sub(numstr_pre_len) as c_int;
        }
        /* overflowed prefix digit format? */
        else if numstr_pre_len > (*Num).pre as usize {
            numstr =
                palloc((*Num).pre.wrapping_add((*Num).post).wrapping_add(2) as Size) as *mut c_char;
            fill_str(
                numstr,
                b'#' as c_int,
                (*Num).pre.wrapping_add((*Num).post).wrapping_add(1),
            );
            *numstr.offset((*Num).pre as isize) = b'.' as c_char;
        }
    }

    NUM_TOCHAR_finish(
        fcinfo,
        format,
        Num,
        result,
        numstr,
        out_pre_spaces,
        sign,
        shouldFree,
    );
    PointerGetDatum(result)
}
