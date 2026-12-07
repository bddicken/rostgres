/*-------------------------------------------------------------------------
 *
 * encnames.rs
 *	  Encoding names and routines for working with them.
 *
 * Portions Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/encnames.rs
 *
 * Ported from encnames.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The C includes "c.h", <ctype.h>, <unistd.h> and "mb/pg_wchar.h"; it has
 * no #ifdef FRONTEND of its own.  Under the header's `#if
 * defined(USE_PRIVATE_ENCODING_FUNCS) || !defined(FRONTEND)`, the server's
 * object defines pg_char_to_encoding, pg_encoding_to_char,
 * pg_valid_server_encoding and pg_valid_server_encoding_id under names
 * ending in "_private" (`#define pg_char_to_encoding
 * pg_char_to_encoding_private` and the rest); the Rust is written with
 * those names.
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint};
use core::ptr::null;

use pg_sys::libc::{isalnum, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(is_encoding_supported_by_icu(_));
pg_check_decl!(get_encoding_name_for_icu(_));
pg_check_decl!(pg_valid_client_encoding(_));
pg_check_decl!(pg_valid_server_encoding_private(_));
pg_check_decl!(pg_valid_server_encoding_id_private(_));
pg_check_decl!(pg_char_to_encoding_private(_));
pg_check_decl!(pg_encoding_to_char_private(_));

/* ----------
 * All encoding names, sorted:		 *** A L P H A B E T I C ***
 *
 * All names must be without irrelevant chars, search routines use
 * isalnum() chars only. It means ISO-8859-1, iso_8859-1 and Iso8859_1
 * are always converted to 'iso88591'. All must be lower case.
 *
 * The table doesn't contain 'cs' aliases (like csISOLatin1). It's needed?
 *
 * Karel Zak, Aug 2001
 * ----------
 */
#[repr(C)]
struct pg_encname {
    name: *const c_char,
    encoding: pg_enc,
}

/*
 * The C's positional initializer, one element per line.  StaticConst: the
 * element type holds a pointer (port/RULES.md section 12).
 */
#[rustfmt::skip]
static pg_encname_tbl: StaticConst<[pg_encname; 80]> = StaticConst([
    pg_encname { name: c"abc".as_ptr(), encoding: PG_WIN1258 }, /* alias for WIN1258 */
    pg_encname { name: c"alt".as_ptr(), encoding: PG_WIN866 }, /* IBM866 */
    pg_encname { name: c"big5".as_ptr(), encoding: PG_BIG5 }, /* Big5; Chinese for Taiwan multibyte set */
    pg_encname { name: c"euccn".as_ptr(), encoding: PG_EUC_CN }, /* EUC-CN; Extended Unix Code for simplified
                                 * Chinese */
    pg_encname { name: c"eucjis2004".as_ptr(), encoding: PG_EUC_JIS_2004 }, /* EUC-JIS-2004; Extended UNIX Code fixed
                                 * Width for Japanese, standard JIS X 0213 */
    pg_encname { name: c"eucjp".as_ptr(), encoding: PG_EUC_JP }, /* EUC-JP; Extended UNIX Code fixed Width for
                                 * Japanese, standard OSF */
    pg_encname { name: c"euckr".as_ptr(), encoding: PG_EUC_KR }, /* EUC-KR; Extended Unix Code for Korean
                                 * precomposed (Wansung) encoding, standard KS
                                 * X 1001 */
    pg_encname { name: c"euctw".as_ptr(), encoding: PG_EUC_TW }, /* EUC-TW; Extended Unix Code for
                                 *
                                 * traditional Chinese */
    pg_encname { name: c"gb18030".as_ptr(), encoding: PG_GB18030 }, /* GB18030;GB18030 */
    pg_encname { name: c"gbk".as_ptr(), encoding: PG_GBK }, /* GBK; Chinese Windows CodePage 936
                                 * simplified Chinese */
    pg_encname { name: c"iso88591".as_ptr(), encoding: PG_LATIN1 }, /* ISO-8859-1; RFC1345,KXS2 */
    pg_encname { name: c"iso885910".as_ptr(), encoding: PG_LATIN6 }, /* ISO-8859-10; RFC1345,KXS2 */
    pg_encname { name: c"iso885913".as_ptr(), encoding: PG_LATIN7 }, /* ISO-8859-13; RFC1345,KXS2 */
    pg_encname { name: c"iso885914".as_ptr(), encoding: PG_LATIN8 }, /* ISO-8859-14; RFC1345,KXS2 */
    pg_encname { name: c"iso885915".as_ptr(), encoding: PG_LATIN9 }, /* ISO-8859-15; RFC1345,KXS2 */
    pg_encname { name: c"iso885916".as_ptr(), encoding: PG_LATIN10 }, /* ISO-8859-16; RFC1345,KXS2 */
    pg_encname { name: c"iso88592".as_ptr(), encoding: PG_LATIN2 }, /* ISO-8859-2; RFC1345,KXS2 */
    pg_encname { name: c"iso88593".as_ptr(), encoding: PG_LATIN3 }, /* ISO-8859-3; RFC1345,KXS2 */
    pg_encname { name: c"iso88594".as_ptr(), encoding: PG_LATIN4 }, /* ISO-8859-4; RFC1345,KXS2 */
    pg_encname { name: c"iso88595".as_ptr(), encoding: PG_ISO_8859_5 }, /* ISO-8859-5; RFC1345,KXS2 */
    pg_encname { name: c"iso88596".as_ptr(), encoding: PG_ISO_8859_6 }, /* ISO-8859-6; RFC1345,KXS2 */
    pg_encname { name: c"iso88597".as_ptr(), encoding: PG_ISO_8859_7 }, /* ISO-8859-7; RFC1345,KXS2 */
    pg_encname { name: c"iso88598".as_ptr(), encoding: PG_ISO_8859_8 }, /* ISO-8859-8; RFC1345,KXS2 */
    pg_encname { name: c"iso88599".as_ptr(), encoding: PG_LATIN5 }, /* ISO-8859-9; RFC1345,KXS2 */
    pg_encname { name: c"johab".as_ptr(), encoding: PG_JOHAB }, /* JOHAB; Korean combining (Johab) encoding,
                                 * standard KS X 1001 annex 3 */
    pg_encname { name: c"koi8".as_ptr(), encoding: PG_KOI8R }, /* _dirty_ alias for KOI8-R (backward
                                 * compatibility) */
    pg_encname { name: c"koi8r".as_ptr(), encoding: PG_KOI8R }, /* KOI8-R; RFC1489 */
    pg_encname { name: c"koi8u".as_ptr(), encoding: PG_KOI8U }, /* KOI8-U; RFC2319 */
    pg_encname { name: c"latin1".as_ptr(), encoding: PG_LATIN1 }, /* alias for ISO-8859-1 */
    pg_encname { name: c"latin10".as_ptr(), encoding: PG_LATIN10 }, /* alias for ISO-8859-16 */
    pg_encname { name: c"latin2".as_ptr(), encoding: PG_LATIN2 }, /* alias for ISO-8859-2 */
    pg_encname { name: c"latin3".as_ptr(), encoding: PG_LATIN3 }, /* alias for ISO-8859-3 */
    pg_encname { name: c"latin4".as_ptr(), encoding: PG_LATIN4 }, /* alias for ISO-8859-4 */
    pg_encname { name: c"latin5".as_ptr(), encoding: PG_LATIN5 }, /* alias for ISO-8859-9 */
    pg_encname { name: c"latin6".as_ptr(), encoding: PG_LATIN6 }, /* alias for ISO-8859-10 */
    pg_encname { name: c"latin7".as_ptr(), encoding: PG_LATIN7 }, /* alias for ISO-8859-13 */
    pg_encname { name: c"latin8".as_ptr(), encoding: PG_LATIN8 }, /* alias for ISO-8859-14 */
    pg_encname { name: c"latin9".as_ptr(), encoding: PG_LATIN9 }, /* alias for ISO-8859-15 */
    pg_encname { name: c"mskanji".as_ptr(), encoding: PG_SJIS }, /* alias for Shift_JIS */
    pg_encname { name: c"shiftjis".as_ptr(), encoding: PG_SJIS }, /* Shift_JIS; JIS X 0202-1991 */

    pg_encname { name: c"shiftjis2004".as_ptr(), encoding: PG_SHIFT_JIS_2004 }, /* SHIFT-JIS-2004; Shift JIS for Japanese,
                                 * standard JIS X 0213 */
    pg_encname { name: c"sjis".as_ptr(), encoding: PG_SJIS }, /* alias for Shift_JIS */
    pg_encname { name: c"sqlascii".as_ptr(), encoding: PG_SQL_ASCII },
    pg_encname { name: c"tcvn".as_ptr(), encoding: PG_WIN1258 }, /* alias for WIN1258 */
    pg_encname { name: c"tcvn5712".as_ptr(), encoding: PG_WIN1258 }, /* alias for WIN1258 */
    pg_encname { name: c"uhc".as_ptr(), encoding: PG_UHC }, /* UHC; Unified Hangul Code, Microsoft Windows
                                 * CodePage 949; superset of EUC-KR covering
                                 * all 11,172 precomposed Hangul syllables */
    pg_encname { name: c"unicode".as_ptr(), encoding: PG_UTF8 }, /* alias for UTF8 */
    pg_encname { name: c"utf8".as_ptr(), encoding: PG_UTF8 }, /* alias for UTF8 */
    pg_encname { name: c"vscii".as_ptr(), encoding: PG_WIN1258 }, /* alias for WIN1258 */
    pg_encname { name: c"win".as_ptr(), encoding: PG_WIN1251 }, /* _dirty_ alias for windows-1251 (backward
                                 * compatibility) */
    pg_encname { name: c"win1250".as_ptr(), encoding: PG_WIN1250 }, /* alias for Windows-1250 */
    pg_encname { name: c"win1251".as_ptr(), encoding: PG_WIN1251 }, /* alias for Windows-1251 */
    pg_encname { name: c"win1252".as_ptr(), encoding: PG_WIN1252 }, /* alias for Windows-1252 */
    pg_encname { name: c"win1253".as_ptr(), encoding: PG_WIN1253 }, /* alias for Windows-1253 */
    pg_encname { name: c"win1254".as_ptr(), encoding: PG_WIN1254 }, /* alias for Windows-1254 */
    pg_encname { name: c"win1255".as_ptr(), encoding: PG_WIN1255 }, /* alias for Windows-1255 */
    pg_encname { name: c"win1256".as_ptr(), encoding: PG_WIN1256 }, /* alias for Windows-1256 */
    pg_encname { name: c"win1257".as_ptr(), encoding: PG_WIN1257 }, /* alias for Windows-1257 */
    pg_encname { name: c"win1258".as_ptr(), encoding: PG_WIN1258 }, /* alias for Windows-1258 */
    pg_encname { name: c"win866".as_ptr(), encoding: PG_WIN866 }, /* IBM866 */
    pg_encname { name: c"win874".as_ptr(), encoding: PG_WIN874 }, /* alias for Windows-874 */
    pg_encname { name: c"win932".as_ptr(), encoding: PG_SJIS }, /* alias for Shift_JIS */
    pg_encname { name: c"win936".as_ptr(), encoding: PG_GBK }, /* alias for GBK */
    pg_encname { name: c"win949".as_ptr(), encoding: PG_UHC }, /* alias for UHC */
    pg_encname { name: c"win950".as_ptr(), encoding: PG_BIG5 }, /* alias for BIG5 */
    pg_encname { name: c"windows1250".as_ptr(), encoding: PG_WIN1250 }, /* Windows-1251; Microsoft */
    pg_encname { name: c"windows1251".as_ptr(), encoding: PG_WIN1251 }, /* Windows-1251; Microsoft */
    pg_encname { name: c"windows1252".as_ptr(), encoding: PG_WIN1252 }, /* Windows-1252; Microsoft */
    pg_encname { name: c"windows1253".as_ptr(), encoding: PG_WIN1253 }, /* Windows-1253; Microsoft */
    pg_encname { name: c"windows1254".as_ptr(), encoding: PG_WIN1254 }, /* Windows-1254; Microsoft */
    pg_encname { name: c"windows1255".as_ptr(), encoding: PG_WIN1255 }, /* Windows-1255; Microsoft */
    pg_encname { name: c"windows1256".as_ptr(), encoding: PG_WIN1256 }, /* Windows-1256; Microsoft */
    pg_encname { name: c"windows1257".as_ptr(), encoding: PG_WIN1257 }, /* Windows-1257; Microsoft */
    pg_encname { name: c"windows1258".as_ptr(), encoding: PG_WIN1258 }, /* Windows-1258; Microsoft */
    pg_encname { name: c"windows866".as_ptr(), encoding: PG_WIN866 }, /* IBM866 */
    pg_encname { name: c"windows874".as_ptr(), encoding: PG_WIN874 }, /* Windows-874; Microsoft */
    pg_encname { name: c"windows932".as_ptr(), encoding: PG_SJIS }, /* alias for Shift_JIS */
    pg_encname { name: c"windows936".as_ptr(), encoding: PG_GBK }, /* alias for GBK */
    pg_encname { name: c"windows949".as_ptr(), encoding: PG_UHC }, /* alias for UHC */
    pg_encname { name: c"windows950".as_ptr(), encoding: PG_BIG5 }, /* alias for BIG5 */
]);

/* ----------
 * These are "official" encoding names.
 * ----------
 */
/*
 * #ifndef WIN32
 * #define DEF_ENC2NAME(name, codepage) { #name, PG_##name }
 * #else
 * #define DEF_ENC2NAME(name, codepage) { #name, PG_##name, codepage }
 * #endif
 *
 * The C pastes PG_##name; the caller spells it out (port/RULES.md section
 * 4).  The name is the macro argument's spelling, NUL-terminated.  Only the
 * non-WIN32 arm is compiled by any supported build; pg_enc2name has no
 * codepage member there.
 */
macro_rules! DEF_ENC2NAME {
    ($name:ident, $enc:expr, $codepage:expr) => {
        pg_enc2name {
            name: concat!(stringify!($name), "\0").as_ptr() as *const c_char,
            encoding: $enc,
        }
    };
}

/*
 * The C initializes these arrays with designators (`[PG_SQL_ASCII] =
 * ...`); each array is one longer than its last designator, and an element
 * no designator names ([PG_UNUSED_1]) is zero: a NULL name and encoding 0,
 * or a NULL pointer.  Here each array starts as all zero elements and every
 * designated element is assigned in the C's order, at compile time.
 */
const PG_ENC2NAME_ZERO: pg_enc2name = pg_enc2name {
    name: null(),
    encoding: 0,
};

#[unsafe(no_mangle)]
#[rustfmt::skip]
pub static pg_enc2name_tbl: StaticConst<[pg_enc2name; PG_SHIFT_JIS_2004 as usize + 1]> = StaticConst({
	let mut t = [PG_ENC2NAME_ZERO; PG_SHIFT_JIS_2004 as usize + 1];
	t[PG_SQL_ASCII as usize] = DEF_ENC2NAME!(SQL_ASCII, PG_SQL_ASCII, 0);
	t[PG_EUC_JP as usize] = DEF_ENC2NAME!(EUC_JP, PG_EUC_JP, 20932);
	t[PG_EUC_CN as usize] = DEF_ENC2NAME!(EUC_CN, PG_EUC_CN, 20936);
	t[PG_EUC_KR as usize] = DEF_ENC2NAME!(EUC_KR, PG_EUC_KR, 51949);
	t[PG_EUC_TW as usize] = DEF_ENC2NAME!(EUC_TW, PG_EUC_TW, 0);
	t[PG_EUC_JIS_2004 as usize] = DEF_ENC2NAME!(EUC_JIS_2004, PG_EUC_JIS_2004, 20932);
	t[PG_UTF8 as usize] = DEF_ENC2NAME!(UTF8, PG_UTF8, 65001);
	t[PG_LATIN1 as usize] = DEF_ENC2NAME!(LATIN1, PG_LATIN1, 28591);
	t[PG_LATIN2 as usize] = DEF_ENC2NAME!(LATIN2, PG_LATIN2, 28592);
	t[PG_LATIN3 as usize] = DEF_ENC2NAME!(LATIN3, PG_LATIN3, 28593);
	t[PG_LATIN4 as usize] = DEF_ENC2NAME!(LATIN4, PG_LATIN4, 28594);
	t[PG_LATIN5 as usize] = DEF_ENC2NAME!(LATIN5, PG_LATIN5, 28599);
	t[PG_LATIN6 as usize] = DEF_ENC2NAME!(LATIN6, PG_LATIN6, 0);
	t[PG_LATIN7 as usize] = DEF_ENC2NAME!(LATIN7, PG_LATIN7, 0);
	t[PG_LATIN8 as usize] = DEF_ENC2NAME!(LATIN8, PG_LATIN8, 0);
	t[PG_LATIN9 as usize] = DEF_ENC2NAME!(LATIN9, PG_LATIN9, 28605);
	t[PG_LATIN10 as usize] = DEF_ENC2NAME!(LATIN10, PG_LATIN10, 0);
	t[PG_WIN1256 as usize] = DEF_ENC2NAME!(WIN1256, PG_WIN1256, 1256);
	t[PG_WIN1258 as usize] = DEF_ENC2NAME!(WIN1258, PG_WIN1258, 1258);
	t[PG_WIN866 as usize] = DEF_ENC2NAME!(WIN866, PG_WIN866, 866);
	t[PG_WIN874 as usize] = DEF_ENC2NAME!(WIN874, PG_WIN874, 874);
	t[PG_KOI8R as usize] = DEF_ENC2NAME!(KOI8R, PG_KOI8R, 20866);
	t[PG_WIN1251 as usize] = DEF_ENC2NAME!(WIN1251, PG_WIN1251, 1251);
	t[PG_WIN1252 as usize] = DEF_ENC2NAME!(WIN1252, PG_WIN1252, 1252);
	t[PG_ISO_8859_5 as usize] = DEF_ENC2NAME!(ISO_8859_5, PG_ISO_8859_5, 28595);
	t[PG_ISO_8859_6 as usize] = DEF_ENC2NAME!(ISO_8859_6, PG_ISO_8859_6, 28596);
	t[PG_ISO_8859_7 as usize] = DEF_ENC2NAME!(ISO_8859_7, PG_ISO_8859_7, 28597);
	t[PG_ISO_8859_8 as usize] = DEF_ENC2NAME!(ISO_8859_8, PG_ISO_8859_8, 28598);
	t[PG_WIN1250 as usize] = DEF_ENC2NAME!(WIN1250, PG_WIN1250, 1250);
	t[PG_WIN1253 as usize] = DEF_ENC2NAME!(WIN1253, PG_WIN1253, 1253);
	t[PG_WIN1254 as usize] = DEF_ENC2NAME!(WIN1254, PG_WIN1254, 1254);
	t[PG_WIN1255 as usize] = DEF_ENC2NAME!(WIN1255, PG_WIN1255, 1255);
	t[PG_WIN1257 as usize] = DEF_ENC2NAME!(WIN1257, PG_WIN1257, 1257);
	t[PG_KOI8U as usize] = DEF_ENC2NAME!(KOI8U, PG_KOI8U, 21866);
	t[PG_SJIS as usize] = DEF_ENC2NAME!(SJIS, PG_SJIS, 932);
	t[PG_BIG5 as usize] = DEF_ENC2NAME!(BIG5, PG_BIG5, 950);
	t[PG_GBK as usize] = DEF_ENC2NAME!(GBK, PG_GBK, 936);
	t[PG_UHC as usize] = DEF_ENC2NAME!(UHC, PG_UHC, 949);
	t[PG_GB18030 as usize] = DEF_ENC2NAME!(GB18030, PG_GB18030, 54936);
	t[PG_JOHAB as usize] = DEF_ENC2NAME!(JOHAB, PG_JOHAB, 0);
	t[PG_SHIFT_JIS_2004 as usize] = DEF_ENC2NAME!(SHIFT_JIS_2004, PG_SHIFT_JIS_2004, 932);
	t
});

/* ----------
 * These are encoding names for gettext.
 * ----------
 */
/* `const char *pg_enc2gettext_tbl[]`: the pointers are not const */
#[unsafe(no_mangle)]
#[rustfmt::skip]
pub static mut pg_enc2gettext_tbl: [*const c_char; PG_SHIFT_JIS_2004 as usize + 1] = {
	let mut t = [null(); PG_SHIFT_JIS_2004 as usize + 1];
	t[PG_SQL_ASCII as usize] = c"US-ASCII".as_ptr();
	t[PG_UTF8 as usize] = c"UTF-8".as_ptr();
	t[PG_LATIN1 as usize] = c"LATIN1".as_ptr();
	t[PG_LATIN2 as usize] = c"LATIN2".as_ptr();
	t[PG_LATIN3 as usize] = c"LATIN3".as_ptr();
	t[PG_LATIN4 as usize] = c"LATIN4".as_ptr();
	t[PG_ISO_8859_5 as usize] = c"ISO-8859-5".as_ptr();
	t[PG_ISO_8859_6 as usize] = c"ISO_8859-6".as_ptr();
	t[PG_ISO_8859_7 as usize] = c"ISO-8859-7".as_ptr();
	t[PG_ISO_8859_8 as usize] = c"ISO-8859-8".as_ptr();
	t[PG_LATIN5 as usize] = c"LATIN5".as_ptr();
	t[PG_LATIN6 as usize] = c"LATIN6".as_ptr();
	t[PG_LATIN7 as usize] = c"LATIN7".as_ptr();
	t[PG_LATIN8 as usize] = c"LATIN8".as_ptr();
	t[PG_LATIN9 as usize] = c"LATIN-9".as_ptr();
	t[PG_LATIN10 as usize] = c"LATIN10".as_ptr();
	t[PG_KOI8R as usize] = c"KOI8-R".as_ptr();
	t[PG_KOI8U as usize] = c"KOI8-U".as_ptr();
	t[PG_WIN1250 as usize] = c"CP1250".as_ptr();
	t[PG_WIN1251 as usize] = c"CP1251".as_ptr();
	t[PG_WIN1252 as usize] = c"CP1252".as_ptr();
	t[PG_WIN1253 as usize] = c"CP1253".as_ptr();
	t[PG_WIN1254 as usize] = c"CP1254".as_ptr();
	t[PG_WIN1255 as usize] = c"CP1255".as_ptr();
	t[PG_WIN1256 as usize] = c"CP1256".as_ptr();
	t[PG_WIN1257 as usize] = c"CP1257".as_ptr();
	t[PG_WIN1258 as usize] = c"CP1258".as_ptr();
	t[PG_WIN866 as usize] = c"CP866".as_ptr();
	t[PG_WIN874 as usize] = c"CP874".as_ptr();
	t[PG_EUC_CN as usize] = c"EUC-CN".as_ptr();
	t[PG_EUC_JP as usize] = c"EUC-JP".as_ptr();
	t[PG_EUC_KR as usize] = c"EUC-KR".as_ptr();
	t[PG_EUC_TW as usize] = c"EUC-TW".as_ptr();
	t[PG_EUC_JIS_2004 as usize] = c"EUC-JP".as_ptr();
	t[PG_SJIS as usize] = c"SHIFT-JIS".as_ptr();
	t[PG_BIG5 as usize] = c"BIG5".as_ptr();
	t[PG_GBK as usize] = c"GBK".as_ptr();
	t[PG_UHC as usize] = c"UHC".as_ptr();
	t[PG_GB18030 as usize] = c"GB18030".as_ptr();
	t[PG_JOHAB as usize] = c"JOHAB".as_ptr();
	t[PG_SHIFT_JIS_2004 as usize] = c"SHIFT_JISX0213".as_ptr();
	t
};

/* pg_enc2name_tbl and pg_enc2gettext_tbl have the types mb/pg_wchar.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [pg_enc2name; 0] = &raw const pg_sys::pg_enc2name_tbl;
        let _: *const [pg_enc2name; PG_SHIFT_JIS_2004 as usize + 1] = &raw const pg_enc2name_tbl.0;
        let _: *const [*const c_char; 0] = &raw const pg_sys::pg_enc2gettext_tbl;
        let _: *const [*const c_char; PG_SHIFT_JIS_2004 as usize + 1] =
            &raw const pg_enc2gettext_tbl;
    }
};

/*
 * Table of encoding names for ICU (currently covers backend encodings only)
 *
 * Reference: <https://ssl.icu-project.org/icu-bin/convexp>
 *
 * NULL entries are not supported by ICU, or their mapping is unclear.
 */
#[rustfmt::skip]
static pg_enc2icu_tbl: StaticConst<[*const c_char; PG_KOI8U as usize + 1]> = StaticConst({
	let mut t = [null(); PG_KOI8U as usize + 1];
	t[PG_SQL_ASCII as usize] = null();
	t[PG_EUC_JP as usize] = c"EUC-JP".as_ptr();
	t[PG_EUC_CN as usize] = c"EUC-CN".as_ptr();
	t[PG_EUC_KR as usize] = c"EUC-KR".as_ptr();
	t[PG_EUC_TW as usize] = c"EUC-TW".as_ptr();
	t[PG_EUC_JIS_2004 as usize] = null();
	t[PG_UTF8 as usize] = c"UTF-8".as_ptr();
	t[PG_LATIN1 as usize] = c"ISO-8859-1".as_ptr();
	t[PG_LATIN2 as usize] = c"ISO-8859-2".as_ptr();
	t[PG_LATIN3 as usize] = c"ISO-8859-3".as_ptr();
	t[PG_LATIN4 as usize] = c"ISO-8859-4".as_ptr();
	t[PG_LATIN5 as usize] = c"ISO-8859-9".as_ptr();
	t[PG_LATIN6 as usize] = c"ISO-8859-10".as_ptr();
	t[PG_LATIN7 as usize] = c"ISO-8859-13".as_ptr();
	t[PG_LATIN8 as usize] = c"ISO-8859-14".as_ptr();
	t[PG_LATIN9 as usize] = c"ISO-8859-15".as_ptr();
	t[PG_LATIN10 as usize] = null();
	t[PG_WIN1256 as usize] = c"CP1256".as_ptr();
	t[PG_WIN1258 as usize] = c"CP1258".as_ptr();
	t[PG_WIN866 as usize] = c"CP866".as_ptr();
	t[PG_WIN874 as usize] = null();
	t[PG_KOI8R as usize] = c"KOI8-R".as_ptr();
	t[PG_WIN1251 as usize] = c"CP1251".as_ptr();
	t[PG_WIN1252 as usize] = c"CP1252".as_ptr();
	t[PG_ISO_8859_5 as usize] = c"ISO-8859-5".as_ptr();
	t[PG_ISO_8859_6 as usize] = c"ISO-8859-6".as_ptr();
	t[PG_ISO_8859_7 as usize] = c"ISO-8859-7".as_ptr();
	t[PG_ISO_8859_8 as usize] = c"ISO-8859-8".as_ptr();
	t[PG_WIN1250 as usize] = c"CP1250".as_ptr();
	t[PG_WIN1253 as usize] = c"CP1253".as_ptr();
	t[PG_WIN1254 as usize] = c"CP1254".as_ptr();
	t[PG_WIN1255 as usize] = c"CP1255".as_ptr();
	t[PG_WIN1257 as usize] = c"CP1257".as_ptr();
	t[PG_KOI8U as usize] = c"KOI8-U".as_ptr();
	t
});

/*
 * StaticAssertDecl(lengthof(pg_enc2icu_tbl) == PG_ENCODING_BE_LAST + 1,
 *				 "pg_enc2icu_tbl incomplete");
 */
const _: () = assert!(
    pg_enc2icu_tbl.0.len() == PG_ENCODING_BE_LAST as usize + 1,
    "pg_enc2icu_tbl incomplete"
);

/*
 * Is this encoding supported by ICU?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_encoding_supported_by_icu(encoding: c_int) -> bool {
    if !PG_VALID_BE_ENCODING(encoding) {
        return false;
    }
    !pg_enc2icu_tbl.0[encoding as usize].is_null()
}

/*
 * Returns ICU's name for encoding, or NULL if not supported
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_encoding_name_for_icu(encoding: c_int) -> *const c_char {
    if !PG_VALID_BE_ENCODING(encoding) {
        return null();
    }
    pg_enc2icu_tbl.0[encoding as usize]
}

/* ----------
 * Encoding checks, for error returns -1 else encoding id
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_valid_client_encoding(name: *const c_char) -> c_int {
    let enc: c_int;

    enc = pg_char_to_encoding_private(name);
    if enc < 0 {
        return -1;
    }

    if !PG_VALID_FE_ENCODING(enc) {
        return -1;
    }

    enc
}

/* pg_valid_server_encoding in the C, which the header renames */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_valid_server_encoding_private(name: *const c_char) -> c_int {
    let enc: c_int;

    enc = pg_char_to_encoding_private(name);
    if enc < 0 {
        return -1;
    }

    if !PG_VALID_BE_ENCODING(enc) {
        return -1;
    }

    enc
}

/* pg_valid_server_encoding_id in the C, which the header renames */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_valid_server_encoding_id_private(encoding: c_int) -> c_int {
    PG_VALID_BE_ENCODING(encoding) as c_int
}

/*
 * Remove irrelevant chars from encoding name, store at *newkey
 *
 * (Caller's responsibility to provide a large enough buffer)
 */
unsafe fn clean_encoding_name(key: *const c_char, newkey: *mut c_char) -> *mut c_char {
    let mut p: *const c_char;
    let mut np: *mut c_char;

    p = key;
    np = newkey;
    while *p != b'\0' as c_char {
        if isalnum(*p as c_uchar as c_int) != 0 {
            if *p >= b'A' as c_char && *p <= b'Z' as c_char {
                /* *p + 'a' - 'A' is computed in int and stored as a char */
                *np = (*p as c_int + b'a' as c_int - b'A' as c_int) as c_char;
            } else {
                *np = *p;
            }
            np = np.add(1);
        }
        p = p.add(1);
    }
    *np = b'\0' as c_char;
    newkey
}

/*
 * Search encoding by encoding name
 *
 * Returns encoding ID, or -1 if not recognized
 */
/* pg_char_to_encoding in the C, which the header renames */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_char_to_encoding_private(name: *const c_char) -> c_int {
    let nel: c_uint = pg_encname_tbl.0.len() as c_uint; /* lengthof(pg_encname_tbl) */
    let mut base: *const pg_encname = pg_encname_tbl.0.as_ptr();
    let mut last: *const pg_encname = base.add(nel as usize).sub(1);
    let mut position: *const pg_encname;
    let mut result: c_int;
    let mut buff: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize]; /* uninitialized in the C */
    let key: *mut c_char;

    if name.is_null() || *name == b'\0' as c_char {
        return -1;
    }

    if strlen(name) >= NAMEDATALEN as usize {
        return -1; /* it's certainly not in the table */
    }

    key = clean_encoding_name(name, buff.as_mut_ptr());

    while last >= base {
        position = base.offset(last.offset_from(base) >> 1);
        /* the two chars are promoted to int: signed or not as char is */
        result = *key.add(0) as c_int - *(*position).name.add(0) as c_int;

        if result == 0 {
            result = strcmp(key, (*position).name);
            if result == 0 {
                return (*position).encoding as c_int;
            }
        }
        if result < 0 {
            last = position.wrapping_sub(1);
        } else {
            base = position.add(1);
        }
    }
    -1
}

/* pg_encoding_to_char in the C, which the header renames */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_to_char_private(encoding: c_int) -> *const c_char {
    if PG_VALID_ENCODING(encoding) {
        let p: *const pg_enc2name = pg_enc2name_tbl.0.as_ptr().add(encoding as usize);

        Assert!(encoding == (*p).encoding as c_int);
        return (*p).name;
    }
    c"".as_ptr()
}
