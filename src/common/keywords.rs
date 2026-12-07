/*-------------------------------------------------------------------------
 *
 * keywords.rs
 *	  PostgreSQL's list of SQL keywords
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/keywords.rs
 *
 * Ported from keywords.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.  The keyword list is the Rust output of src/tools/gen_keywordlist.pl
 * (common_kwlist in src/common/meson.build, with --extern), included where
 * the C includes kwlist_d.h; its X-macro kwlist! stands for the C's
 * #include of parser/kwlist.h.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

/* the three variables have the types common/keywords.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ScanKeywordList; 2] =
            [&raw const pg_sys::ScanKeywords, &raw const ScanKeywords.0];
        let _: [*const uint8; 2] = [
            (&raw const pg_sys::ScanKeywordCategories).cast::<uint8>(),
            ScanKeywordCategories.as_ptr(),
        ];
        let _: [*const bool; 2] = [
            (&raw const pg_sys::ScanKeywordBareLabel).cast::<bool>(),
            ScanKeywordBareLabel.as_ptr(),
        ];
    }
};

/* ScanKeywordList lookup data for SQL keywords */

/* #include "kwlist_d.h" */
pg_sys::include_from_build_dir!("src/common/kwlist_d.rs");

/* Keyword categories for SQL keywords */

/*
 * #define PG_KEYWORD(kwname, value, category, collabel) category,
 *
 * The categories are the int macros of common/keywords.h, converted to
 * uint8 by the initializer.
 */
macro_rules! PG_KEYWORD {
    ($kwname:literal, $value:ident, $category:ident, $collabel:ident) => {
        $category as uint8
    };
}

#[unsafe(no_mangle)]
pub static ScanKeywordCategories: [uint8; SCANKEYWORDS_NUM_KEYWORDS as usize] =
    /* #include "parser/kwlist.h" */
    kwlist!(PG_KEYWORD);

/* #undef PG_KEYWORD */

/* Keyword can-be-bare-label flags for SQL keywords */

/*
 * #define PG_KEYWORD(kwname, value, category, collabel) collabel,
 *
 * #define BARE_LABEL true
 * #define AS_LABEL false
 */
macro_rules! PG_KEYWORD {
    ($kwname:literal, $value:ident, $category:ident, BARE_LABEL) => {
        true
    };
    ($kwname:literal, $value:ident, $category:ident, AS_LABEL) => {
        false
    };
}

#[unsafe(no_mangle)]
pub static ScanKeywordBareLabel: [bool; SCANKEYWORDS_NUM_KEYWORDS as usize] =
    /* #include "parser/kwlist.h" */
    kwlist!(PG_KEYWORD);

/* #undef PG_KEYWORD */
/* #undef BARE_LABEL */
/* #undef AS_LABEL */
