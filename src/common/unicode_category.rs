/*-------------------------------------------------------------------------
 * unicode_category.rs
 *		Determine general category and character properties of Unicode
 *		characters. Encoding must be UTF8, where we assume that the char32_t
 *		representation is a code point.
 *
 * Portions Copyright (c) 2017-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/unicode_category.rs
 *
 * Ported from unicode_category.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.  The tables of common/unicode_category_table.h are
 * translated into Rust at build time (src/common/unicode/tables_to_rust.rs)
 * and included where the C includes the header.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int};

use pg_sys::*;

pg_check_decl!(unicode_category(_));
pg_check_decl!(pg_u_prop_alphabetic(_));
pg_check_decl!(pg_u_prop_lowercase(_));
pg_check_decl!(pg_u_prop_uppercase(_));
pg_check_decl!(pg_u_prop_cased(_));
pg_check_decl!(pg_u_prop_case_ignorable(_));
pg_check_decl!(pg_u_prop_white_space(_));
pg_check_decl!(pg_u_prop_hex_digit(_));
pg_check_decl!(pg_u_prop_join_control(_));
pg_check_decl!(pg_u_isdigit(_, _));
pg_check_decl!(pg_u_isalpha(_));
pg_check_decl!(pg_u_isalnum(_, _));
pg_check_decl!(pg_u_isword(_));
pg_check_decl!(pg_u_isupper(_));
pg_check_decl!(pg_u_islower(_));
pg_check_decl!(pg_u_isblank(_));
pg_check_decl!(pg_u_iscntrl(_));
pg_check_decl!(pg_u_isgraph(_));
pg_check_decl!(pg_u_isprint(_));
pg_check_decl!(pg_u_ispunct(_, _));
pg_check_decl!(pg_u_isspace(_));
pg_check_decl!(pg_u_isxdigit(_, _));
pg_check_decl!(unicode_category_string(_));
pg_check_decl!(unicode_category_abbrev(_));

/* #include "common/unicode_category_table.h" */
include!(concat!(env!("OUT_DIR"), "/unicode_category_table.rs"));

/*
 * Create bitmasks from pg_unicode_category values for efficient comparison of
 * multiple categories. For instance, PG_U_MN_MASK is a bitmask representing
 * the general category Mn; and PG_U_M_MASK represents general categories Mn,
 * Me, and Mc.
 *
 * The number of Unicode General Categories should never grow, so a 32-bit
 * mask is fine.
 */
/*
 * #define PG_U_CATEGORY_MASK(X) ((uint32)(1 << (X)))
 *
 * 1 << X is computed in int; X is a category, at most 29.
 */
const fn PG_U_CATEGORY_MASK(X: pg_unicode_category) -> uint32 {
    (1 << X) as uint32
}

/* #define PG_U_LU_MASK PG_U_CATEGORY_MASK(PG_U_UPPERCASE_LETTER) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_LU_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_UPPERCASE_LETTER);
/* #define PG_U_LL_MASK PG_U_CATEGORY_MASK(PG_U_LOWERCASE_LETTER) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_LL_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_LOWERCASE_LETTER);
/* #define PG_U_LT_MASK PG_U_CATEGORY_MASK(PG_U_TITLECASE_LETTER) */
const PG_U_LT_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_TITLECASE_LETTER);
/* #define PG_U_LC_MASK (PG_U_LU_MASK|PG_U_LL_MASK|PG_U_LT_MASK) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_LC_MASK: uint32 = PG_U_LU_MASK | PG_U_LL_MASK | PG_U_LT_MASK;
/* #define PG_U_LM_MASK PG_U_CATEGORY_MASK(PG_U_MODIFIER_LETTER) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_LM_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_MODIFIER_LETTER);
/* #define PG_U_LO_MASK PG_U_CATEGORY_MASK(PG_U_OTHER_LETTER) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_LO_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_OTHER_LETTER);
/* #define PG_U_L_MASK (PG_U_LU_MASK|PG_U_LL_MASK|PG_U_LT_MASK|PG_U_LM_MASK| PG_U_LO_MASK) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_L_MASK: uint32 =
    PG_U_LU_MASK | PG_U_LL_MASK | PG_U_LT_MASK | PG_U_LM_MASK | PG_U_LO_MASK;
/* #define PG_U_MN_MASK PG_U_CATEGORY_MASK(PG_U_NONSPACING_MARK) */
const PG_U_MN_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_NONSPACING_MARK);
/* #define PG_U_ME_MASK PG_U_CATEGORY_MASK(PG_U_ENCLOSING_MARK) */
const PG_U_ME_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_ENCLOSING_MARK);
/* #define PG_U_MC_MASK PG_U_CATEGORY_MASK(PG_U_SPACING_MARK) */
const PG_U_MC_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_SPACING_MARK);
/* #define PG_U_M_MASK (PG_U_MN_MASK|PG_U_MC_MASK|PG_U_ME_MASK) */
const PG_U_M_MASK: uint32 = PG_U_MN_MASK | PG_U_MC_MASK | PG_U_ME_MASK;
/* #define PG_U_ND_MASK PG_U_CATEGORY_MASK(PG_U_DECIMAL_NUMBER) */
const PG_U_ND_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_DECIMAL_NUMBER);
/* #define PG_U_NL_MASK PG_U_CATEGORY_MASK(PG_U_LETTER_NUMBER) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_NL_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_LETTER_NUMBER);
/* #define PG_U_NO_MASK PG_U_CATEGORY_MASK(PG_U_OTHER_NUMBER) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_NO_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_OTHER_NUMBER);
/* #define PG_U_N_MASK (PG_U_ND_MASK|PG_U_NL_MASK|PG_U_NO_MASK) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_N_MASK: uint32 = PG_U_ND_MASK | PG_U_NL_MASK | PG_U_NO_MASK;
/* #define PG_U_PC_MASK PG_U_CATEGORY_MASK(PG_U_CONNECTOR_PUNCTUATION) */
const PG_U_PC_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_CONNECTOR_PUNCTUATION);
/* #define PG_U_PD_MASK PG_U_CATEGORY_MASK(PG_U_DASH_PUNCTUATION) */
const PG_U_PD_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_DASH_PUNCTUATION);
/* #define PG_U_PS_MASK PG_U_CATEGORY_MASK(PG_U_OPEN_PUNCTUATION) */
const PG_U_PS_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_OPEN_PUNCTUATION);
/* #define PG_U_PE_MASK PG_U_CATEGORY_MASK(PG_U_CLOSE_PUNCTUATION) */
const PG_U_PE_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_CLOSE_PUNCTUATION);
/* #define PG_U_PI_MASK PG_U_CATEGORY_MASK(PG_U_INITIAL_PUNCTUATION) */
const PG_U_PI_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_INITIAL_PUNCTUATION);
/* #define PG_U_PF_MASK PG_U_CATEGORY_MASK(PG_U_FINAL_PUNCTUATION) */
const PG_U_PF_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_FINAL_PUNCTUATION);
/* #define PG_U_PO_MASK PG_U_CATEGORY_MASK(PG_U_OTHER_PUNCTUATION) */
const PG_U_PO_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_OTHER_PUNCTUATION);
/* #define PG_U_P_MASK (PG_U_PC_MASK|PG_U_PD_MASK|PG_U_PS_MASK|PG_U_PE_MASK| PG_U_PI_MASK|PG_U_PF_MASK|PG_U_PO_MASK) */
const PG_U_P_MASK: uint32 = PG_U_PC_MASK
    | PG_U_PD_MASK
    | PG_U_PS_MASK
    | PG_U_PE_MASK
    | PG_U_PI_MASK
    | PG_U_PF_MASK
    | PG_U_PO_MASK;
/* #define PG_U_SM_MASK PG_U_CATEGORY_MASK(PG_U_MATH_SYMBOL) */
const PG_U_SM_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_MATH_SYMBOL);
/* #define PG_U_SC_MASK PG_U_CATEGORY_MASK(PG_U_CURRENCY_SYMBOL) */
const PG_U_SC_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_CURRENCY_SYMBOL);
/* #define PG_U_SK_MASK PG_U_CATEGORY_MASK(PG_U_MODIFIER_SYMBOL) */
const PG_U_SK_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_MODIFIER_SYMBOL);
/* #define PG_U_SO_MASK PG_U_CATEGORY_MASK(PG_U_OTHER_SYMBOL) */
const PG_U_SO_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_OTHER_SYMBOL);
/* #define PG_U_S_MASK (PG_U_SM_MASK|PG_U_SC_MASK|PG_U_SK_MASK|PG_U_SO_MASK) */
const PG_U_S_MASK: uint32 = PG_U_SM_MASK | PG_U_SC_MASK | PG_U_SK_MASK | PG_U_SO_MASK;
/* #define PG_U_ZS_MASK PG_U_CATEGORY_MASK(PG_U_SPACE_SEPARATOR) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_ZS_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_SPACE_SEPARATOR);
/* #define PG_U_ZL_MASK PG_U_CATEGORY_MASK(PG_U_LINE_SEPARATOR) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_ZL_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_LINE_SEPARATOR);
/* #define PG_U_ZP_MASK PG_U_CATEGORY_MASK(PG_U_PARAGRAPH_SEPARATOR) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_ZP_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_PARAGRAPH_SEPARATOR);
/* #define PG_U_Z_MASK (PG_U_ZS_MASK|PG_U_ZL_MASK|PG_U_ZP_MASK) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_Z_MASK: uint32 = PG_U_ZS_MASK | PG_U_ZL_MASK | PG_U_ZP_MASK;
/* #define PG_U_CC_MASK PG_U_CATEGORY_MASK(PG_U_CONTROL) */
const PG_U_CC_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_CONTROL);
/* #define PG_U_CF_MASK PG_U_CATEGORY_MASK(PG_U_FORMAT) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_CF_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_FORMAT);
/* #define PG_U_CS_MASK PG_U_CATEGORY_MASK(PG_U_SURROGATE) */
const PG_U_CS_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_SURROGATE);
/* #define PG_U_CO_MASK PG_U_CATEGORY_MASK(PG_U_PRIVATE_USE) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_CO_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_PRIVATE_USE);
/* #define PG_U_CN_MASK PG_U_CATEGORY_MASK(PG_U_UNASSIGNED) */
const PG_U_CN_MASK: uint32 = PG_U_CATEGORY_MASK(PG_U_UNASSIGNED);
/* #define PG_U_C_MASK (PG_U_CC_MASK|PG_U_CF_MASK|PG_U_CS_MASK|PG_U_CO_MASK| PG_U_CN_MASK) */
#[allow(dead_code)] /* unused in the C too */
const PG_U_C_MASK: uint32 =
    PG_U_CC_MASK | PG_U_CF_MASK | PG_U_CS_MASK | PG_U_CO_MASK | PG_U_CN_MASK;

/* #define PG_U_CHARACTER_TAB 0x09: an int, compared with a char32_t */
const PG_U_CHARACTER_TAB: char32_t = 0x09;

/*
 * Unicode general category for the given codepoint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_category(code: char32_t) -> pg_unicode_category {
    let mut min: c_int = 0;
    let mut mid: c_int;
    /* lengthof(unicode_categories) - 1: a size_t, assigned to an int */
    let mut max: c_int = (unicode_categories.len() - 1) as c_int;

    Assert!(code <= 0x10ffff);

    if code < 0x80 {
        return unicode_opt_ascii[code as usize].category as pg_unicode_category;
    }

    while max >= min {
        mid = (min + max) / 2;
        if code > unicode_categories[mid as usize].last {
            min = mid + 1;
        } else if code < unicode_categories[mid as usize].first {
            max = mid - 1;
        } else {
            return unicode_categories[mid as usize].category as pg_unicode_category;
        }
    }

    PG_U_UNASSIGNED
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_alphabetic(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_ALPHABETIC) != 0;
    }

    range_search(
        unicode_alphabetic.as_ptr(),
        unicode_alphabetic.len(), /* lengthof(unicode_alphabetic) */
        code,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_lowercase(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_LOWERCASE) != 0;
    }

    range_search(
        unicode_lowercase.as_ptr(),
        unicode_lowercase.len(), /* lengthof(unicode_lowercase) */
        code,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_uppercase(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_UPPERCASE) != 0;
    }

    range_search(
        unicode_uppercase.as_ptr(),
        unicode_uppercase.len(), /* lengthof(unicode_uppercase) */
        code,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_cased(code: char32_t) -> bool {
    let category_mask: uint32;

    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_CASED) != 0;
    }

    category_mask = PG_U_CATEGORY_MASK(unicode_category(code));

    (category_mask & PG_U_LT_MASK) != 0 || pg_u_prop_lowercase(code) || pg_u_prop_uppercase(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_case_ignorable(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_CASE_IGNORABLE)
            != 0;
    }

    range_search(
        unicode_case_ignorable.as_ptr(),
        unicode_case_ignorable.len(), /* lengthof(unicode_case_ignorable) */
        code,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_white_space(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_WHITE_SPACE) != 0;
    }

    range_search(
        unicode_white_space.as_ptr(),
        unicode_white_space.len(), /* lengthof(unicode_white_space) */
        code,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_hex_digit(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_HEX_DIGIT) != 0;
    }

    range_search(
        unicode_hex_digit.as_ptr(),
        unicode_hex_digit.len(), /* lengthof(unicode_hex_digit) */
        code,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_prop_join_control(code: char32_t) -> bool {
    if code < 0x80 {
        return (unicode_opt_ascii[code as usize].properties as c_int & PG_U_PROP_JOIN_CONTROL)
            != 0;
    }

    range_search(
        unicode_join_control.as_ptr(),
        unicode_join_control.len(), /* lengthof(unicode_join_control) */
        code,
    )
}

/*
 * The following functions implement the Compatibility Properties described
 * at: http://www.unicode.org/reports/tr18/#Compatibility_Properties
 *
 * If 'posix' is true, implements the "POSIX Compatible" variant, otherwise
 * the "Standard" variant.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isdigit(code: char32_t, posix: bool) -> bool {
    if posix {
        b'0' as char32_t <= code && code <= b'9' as char32_t
    } else {
        unicode_category(code) == PG_U_DECIMAL_NUMBER
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isalpha(code: char32_t) -> bool {
    pg_u_prop_alphabetic(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isalnum(code: char32_t, posix: bool) -> bool {
    pg_u_isalpha(code) || pg_u_isdigit(code, posix)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isword(code: char32_t) -> bool {
    let category_mask: uint32 = PG_U_CATEGORY_MASK(unicode_category(code));

    (category_mask & (PG_U_M_MASK | PG_U_ND_MASK | PG_U_PC_MASK)) != 0
        || pg_u_isalpha(code)
        || pg_u_prop_join_control(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isupper(code: char32_t) -> bool {
    pg_u_prop_uppercase(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_islower(code: char32_t) -> bool {
    pg_u_prop_lowercase(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isblank(code: char32_t) -> bool {
    code == PG_U_CHARACTER_TAB || unicode_category(code) == PG_U_SPACE_SEPARATOR
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_iscntrl(code: char32_t) -> bool {
    unicode_category(code) == PG_U_CONTROL
}

#[allow(clippy::needless_bool)] /* the C's if, return false; return true */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isgraph(code: char32_t) -> bool {
    let category_mask: uint32 = PG_U_CATEGORY_MASK(unicode_category(code));

    if (category_mask & (PG_U_CC_MASK | PG_U_CS_MASK | PG_U_CN_MASK)) != 0 || pg_u_isspace(code) {
        return false;
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isprint(code: char32_t) -> bool {
    let category: pg_unicode_category = unicode_category(code);

    if category == PG_U_CONTROL {
        return false;
    }

    pg_u_isgraph(code) || pg_u_isblank(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_ispunct(code: char32_t, posix: bool) -> bool {
    let category_mask: uint32;

    if posix {
        if pg_u_isalpha(code) {
            return false;
        }

        category_mask = PG_U_CATEGORY_MASK(unicode_category(code));
        (category_mask & (PG_U_P_MASK | PG_U_S_MASK)) != 0
    } else {
        category_mask = PG_U_CATEGORY_MASK(unicode_category(code));

        (category_mask & PG_U_P_MASK) != 0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isspace(code: char32_t) -> bool {
    pg_u_prop_white_space(code)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_u_isxdigit(code: char32_t, posix: bool) -> bool {
    if posix {
        (b'0' as char32_t <= code && code <= b'9' as char32_t)
            || (b'A' as char32_t <= code && code <= b'F' as char32_t)
            || (b'a' as char32_t <= code && code <= b'f' as char32_t)
    } else {
        unicode_category(code) == PG_U_DECIMAL_NUMBER || pg_u_prop_hex_digit(code)
    }
}

/*
 * Description of Unicode general category.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_category_string(category: pg_unicode_category) -> *const c_char {
    match category {
        PG_U_UNASSIGNED => return c"Unassigned".as_ptr(),
        PG_U_UPPERCASE_LETTER => return c"Uppercase_Letter".as_ptr(),
        PG_U_LOWERCASE_LETTER => return c"Lowercase_Letter".as_ptr(),
        PG_U_TITLECASE_LETTER => return c"Titlecase_Letter".as_ptr(),
        PG_U_MODIFIER_LETTER => return c"Modifier_Letter".as_ptr(),
        PG_U_OTHER_LETTER => return c"Other_Letter".as_ptr(),
        PG_U_NONSPACING_MARK => return c"Nonspacing_Mark".as_ptr(),
        PG_U_ENCLOSING_MARK => return c"Enclosing_Mark".as_ptr(),
        PG_U_SPACING_MARK => return c"Spacing_Mark".as_ptr(),
        PG_U_DECIMAL_NUMBER => return c"Decimal_Number".as_ptr(),
        PG_U_LETTER_NUMBER => return c"Letter_Number".as_ptr(),
        PG_U_OTHER_NUMBER => return c"Other_Number".as_ptr(),
        PG_U_SPACE_SEPARATOR => return c"Space_Separator".as_ptr(),
        PG_U_LINE_SEPARATOR => return c"Line_Separator".as_ptr(),
        PG_U_PARAGRAPH_SEPARATOR => return c"Paragraph_Separator".as_ptr(),
        PG_U_CONTROL => return c"Control".as_ptr(),
        PG_U_FORMAT => return c"Format".as_ptr(),
        PG_U_PRIVATE_USE => return c"Private_Use".as_ptr(),
        PG_U_SURROGATE => return c"Surrogate".as_ptr(),
        PG_U_DASH_PUNCTUATION => return c"Dash_Punctuation".as_ptr(),
        PG_U_OPEN_PUNCTUATION => return c"Open_Punctuation".as_ptr(),
        PG_U_CLOSE_PUNCTUATION => return c"Close_Punctuation".as_ptr(),
        PG_U_CONNECTOR_PUNCTUATION => return c"Connector_Punctuation".as_ptr(),
        PG_U_OTHER_PUNCTUATION => return c"Other_Punctuation".as_ptr(),
        PG_U_MATH_SYMBOL => return c"Math_Symbol".as_ptr(),
        PG_U_CURRENCY_SYMBOL => return c"Currency_Symbol".as_ptr(),
        PG_U_MODIFIER_SYMBOL => return c"Modifier_Symbol".as_ptr(),
        PG_U_OTHER_SYMBOL => return c"Other_Symbol".as_ptr(),
        PG_U_INITIAL_PUNCTUATION => return c"Initial_Punctuation".as_ptr(),
        PG_U_FINAL_PUNCTUATION => return c"Final_Punctuation".as_ptr(),
        _ => {}
    }

    Assert!(false);
    c"Unrecognized".as_ptr() /* keep compiler quiet */
}

/*
 * Short code for Unicode general category.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_category_abbrev(category: pg_unicode_category) -> *const c_char {
    match category {
        PG_U_UNASSIGNED => return c"Cn".as_ptr(),
        PG_U_UPPERCASE_LETTER => return c"Lu".as_ptr(),
        PG_U_LOWERCASE_LETTER => return c"Ll".as_ptr(),
        PG_U_TITLECASE_LETTER => return c"Lt".as_ptr(),
        PG_U_MODIFIER_LETTER => return c"Lm".as_ptr(),
        PG_U_OTHER_LETTER => return c"Lo".as_ptr(),
        PG_U_NONSPACING_MARK => return c"Mn".as_ptr(),
        PG_U_ENCLOSING_MARK => return c"Me".as_ptr(),
        PG_U_SPACING_MARK => return c"Mc".as_ptr(),
        PG_U_DECIMAL_NUMBER => return c"Nd".as_ptr(),
        PG_U_LETTER_NUMBER => return c"Nl".as_ptr(),
        PG_U_OTHER_NUMBER => return c"No".as_ptr(),
        PG_U_SPACE_SEPARATOR => return c"Zs".as_ptr(),
        PG_U_LINE_SEPARATOR => return c"Zl".as_ptr(),
        PG_U_PARAGRAPH_SEPARATOR => return c"Zp".as_ptr(),
        PG_U_CONTROL => return c"Cc".as_ptr(),
        PG_U_FORMAT => return c"Cf".as_ptr(),
        PG_U_PRIVATE_USE => return c"Co".as_ptr(),
        PG_U_SURROGATE => return c"Cs".as_ptr(),
        PG_U_DASH_PUNCTUATION => return c"Pd".as_ptr(),
        PG_U_OPEN_PUNCTUATION => return c"Ps".as_ptr(),
        PG_U_CLOSE_PUNCTUATION => return c"Pe".as_ptr(),
        PG_U_CONNECTOR_PUNCTUATION => return c"Pc".as_ptr(),
        PG_U_OTHER_PUNCTUATION => return c"Po".as_ptr(),
        PG_U_MATH_SYMBOL => return c"Sm".as_ptr(),
        PG_U_CURRENCY_SYMBOL => return c"Sc".as_ptr(),
        PG_U_MODIFIER_SYMBOL => return c"Sk".as_ptr(),
        PG_U_OTHER_SYMBOL => return c"So".as_ptr(),
        PG_U_INITIAL_PUNCTUATION => return c"Pi".as_ptr(),
        PG_U_FINAL_PUNCTUATION => return c"Pf".as_ptr(),
        _ => {}
    }

    Assert!(false);
    c"??".as_ptr() /* keep compiler quiet */
}

/*
 * Binary search to test if given codepoint exists in one of the ranges in the
 * given table.
 */
unsafe fn range_search(tbl: *const pg_unicode_range, size: usize, code: char32_t) -> bool {
    let mut min: c_int = 0;
    let mut mid: c_int;
    let mut max: c_int = size.wrapping_sub(1) as c_int;

    Assert!(code <= 0x10ffff);

    while max >= min {
        mid = (min + max) / 2;
        if code > (*tbl.offset(mid as isize)).last {
            min = mid + 1;
        } else if code < (*tbl.offset(mid as isize)).first {
            max = mid - 1;
        } else {
            return true;
        }
    }

    false
}
