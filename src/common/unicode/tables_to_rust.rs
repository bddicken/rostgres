/*
 * tables_to_rust.rs
 *	  Translate the generated Unicode tables (src/include/common/unicode_*.h)
 *	  into Rust, for the build script of src/common's crate (be_common).
 *
 * The headers stay the one source of the tables: they are written by the
 * generate-unicode_*.pl scripts of this directory from the Unicode data
 * files, checked in, and #included by the C of src/common, which frontend
 * programs still compile (port/DECISIONS.md, decisions 3 and 7).  The
 * scripts cannot run at build time (they need the Unicode files), so the
 * Rust port's copy is made from the checked-in header by this translator,
 * at each build.  A build script includes this file and calls
 * unicode_tables_to_rust() with the directory of the headers and the names
 * of those it needs; each becomes OUT_DIR/<name>.rs, which the port
 * includes where the C has its #include:
 *
 *	   include!(concat!(env!("OUT_DIR"), "/unicode_case_table.rs"));
 *
 * Nothing generated is checked in.
 *
 * What a header may hold, and what each becomes (anything else is an error
 * here, so that a change in a generator's output fails the build rather
 * than being translated wrongly):
 *
 * - Comments: dropped.
 * - #include of another table header (it is translated too, and included
 *	 at the same place) or of a header pg_sys binds (unicode_norm.h,
 *	 unicode_case.h, unicode_category.h: nothing; the port imports pg_sys).
 * - #define and typedef: each must be one this file knows, letter for
 *	 letter (whitespace aside); it becomes the Rust written beside it in
 *	 KNOWN below.  The struct types are #[repr(C)] with the C's fields in
 *	 the C's order; the bit-field struct pg_unicode_normprops is one 32-bit
 *	 unit with the layout clang and gcc give it on a little-endian target.
 * - static const <type> <name>[<n>] = { ... }; and the same without [<n>]
 *	 or with [] (the length is then the number of elements): a private
 *	 static of the same name and type.  Initializers follow C: elements in
 *	 order, [index] = and .field = designators, anything left out is zero;
 *	 nested braces must be written out (no brace elision: no table has
 *	 any).  A lone number becomes that literal, typed by its field, so that
 *	 rustc rejects a value that does not fit; any other expression (names,
 *	 |, <<, parentheses) becomes (expr) as <field type> (a lone name: name
 *	 as <field type>), the conversion the C makes.  A struct holding pointers becomes a pg_sys::StaticConst; a
 *	 pointer is the address of a table of this file, a function pointer one
 *	 of its hash functions.
 * - static int <name>(const void *key) { ... }: a perfect hash function
 *	 exactly as src/tools/PerfectHash.pm writes it with a fixed key length;
 *	 it becomes the function that PerfectHash.pm's Rust output writes for
 *	 the same parameters and table (an unsafe extern "C" fn, as the C's
 *	 address is stored in a function pointer).
 * - static inline uint16 case_index(char32_t cp) { ... }: the range search
 *	 generate-unicode_case_table.pl writes: nested if/else on comparisons
 *	 of cp with constants, and return case_map[...] or return 0.  It
 *	 becomes the same if/else; the C's unsigned arithmetic on cp wraps
 *	 (it never does, behind the comparisons), and so does the Rust's.
 *
 * The output was compared element by element and byte by byte with what
 * clang makes of the headers (the side-by-side test of the c3 port).
 */

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Num(String),
    Punct(String),
    Directive(String),
}

impl Tok {
    fn text(&self) -> &str {
        match self {
            Tok::Ident(s) | Tok::Num(s) | Tok::Punct(s) | Tok::Directive(s) => s,
        }
    }
}

fn fail(file: &str, msg: &str) -> ! {
    panic!("tables_to_rust: {file}: {msg}");
}

/// The C subset of the headers, as tokens; comments dropped, each
/// preprocessor line one Directive token (whitespace collapsed).
fn tokenize(file: &str, src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            match src[i + 2..].find("*/") {
                Some(e) => i = i + 2 + e + 2,
                None => fail(file, "unterminated comment"),
            }
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'#' {
            if !line_start {
                fail(file, "# not at the start of a line");
            }
            let mut text = String::new();
            loop {
                while i < b.len() && b[i] != b'\n' {
                    text.push(b[i] as char);
                    i += 1;
                }
                if text.ends_with('\\') {
                    text.pop();
                    i += 1;
                    continue;
                }
                break;
            }
            /* a comment at the end of a directive is dropped */
            if let Some(p) = text.find("/*") {
                let rest = &text[p..];
                if !rest.contains("*/") {
                    /* the comment goes on: skip to its end */
                    match src[i..].find("*/") {
                        Some(e) => i = i + e + 2,
                        None => fail(file, "unterminated comment"),
                    }
                }
                text.truncate(p);
            }
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            toks.push(Tok::Directive(text));
            continue;
        }
        line_start = false;
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            toks.push(Tok::Ident(src[s..i].to_string()));
            continue;
        }
        if c.is_ascii_digit() {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let n = &src[s..i];
            let ok = if let Some(h) = n.strip_prefix("0x").or_else(|| n.strip_prefix("0X")) {
                !h.is_empty() && h.bytes().all(|x| x.is_ascii_hexdigit())
            } else {
                n.bytes().all(|x| x.is_ascii_digit()) && (n == "0" || !n.starts_with('0'))
            };
            if !ok {
                fail(file, &format!("number of a form this translator does not know: {n}"));
            }
            toks.push(Tok::Num(n.to_string()));
            continue;
        }
        if let Some(p) = ["<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "++", "--", "->"]
            .iter()
            .find(|p| src[i..].starts_with(**p))
        {
            toks.push(Tok::Punct(p.to_string()));
            i += 2;
            continue;
        }
        if b"{}[]()=,;*|&+-<>%.!:".contains(&c) {
            toks.push(Tok::Punct((c as char).to_string()));
            i += 1;
            continue;
        }
        fail(file, &format!("character this translator does not know: {:?}", c as char));
    }
    toks
}

/* ---------- types ---------- */

#[derive(Clone, Copy, Debug)]
enum FieldTy {
    /// a scalar of the named pg_sys type
    Scalar(&'static str),
    /// a 2-dimensional array of scalars: [[T; inner]; outer]
    Array2(&'static str, usize, usize),
    /// a pointer to the element type of a table of this file
    Ptr,
    /// a function pointer, to a hash function of this file
    FnPtr,
}

struct StructDef {
    name: &'static str,
    fields: &'static [(&'static str, FieldTy)],
    /// a constructor taking the fields in order, for the bit-field struct
    ctor: Option<&'static str>,
    /// holds pointers: the static is a pg_sys::StaticConst
    has_ptrs: bool,
}

const STRUCTS: &[StructDef] = &[
    StructDef {
        name: "pg_unicode_decomposition",
        fields: &[
            ("codepoint", FieldTy::Scalar("uint32")),
            ("comb_class", FieldTy::Scalar("uint8")),
            ("dec_size_flags", FieldTy::Scalar("uint8")),
            ("dec_index", FieldTy::Scalar("uint16")),
        ],
        ctor: None,
        has_ptrs: false,
    },
    StructDef {
        name: "pg_unicode_decompinfo",
        fields: &[("decomps", FieldTy::Ptr), ("hash", FieldTy::FnPtr), ("num_decomps", FieldTy::Scalar("::core::ffi::c_int"))],
        ctor: None,
        has_ptrs: true,
    },
    StructDef {
        name: "pg_unicode_recompinfo",
        fields: &[
            ("inverse_lookup", FieldTy::Ptr),
            ("hash", FieldTy::FnPtr),
            ("num_recomps", FieldTy::Scalar("::core::ffi::c_int")),
        ],
        ctor: None,
        has_ptrs: true,
    },
    StructDef {
        name: "pg_unicode_normprops",
        fields: &[
            ("codepoint", FieldTy::Scalar("::core::ffi::c_uint")),
            ("quickcheck", FieldTy::Scalar("::core::ffi::c_int")),
        ],
        ctor: Some("pg_unicode_normprops::new"),
        has_ptrs: false,
    },
    StructDef {
        name: "pg_unicode_norminfo",
        fields: &[
            ("normprops", FieldTy::Ptr),
            ("hash", FieldTy::FnPtr),
            ("num_normprops", FieldTy::Scalar("::core::ffi::c_int")),
        ],
        ctor: None,
        has_ptrs: true,
    },
    StructDef {
        name: "pg_special_case",
        fields: &[
            ("conditions", FieldTy::Scalar("int16")),
            /* char32_t map[NCaseKind][MAX_CASE_EXPANSION] */
            ("map", FieldTy::Array2("char32_t", 4, 3)),
        ],
        ctor: None,
        has_ptrs: false,
    },
    StructDef {
        name: "pg_category_range",
        fields: &[
            ("first", FieldTy::Scalar("char32_t")),
            ("last", FieldTy::Scalar("char32_t")),
            ("category", FieldTy::Scalar("uint8")),
        ],
        ctor: None,
        has_ptrs: false,
    },
    StructDef {
        name: "pg_unicode_range",
        fields: &[("first", FieldTy::Scalar("char32_t")), ("last", FieldTy::Scalar("char32_t"))],
        ctor: None,
        has_ptrs: false,
    },
    StructDef {
        name: "pg_unicode_properties",
        fields: &[("category", FieldTy::Scalar("uint8")), ("properties", FieldTy::Scalar("uint8"))],
        ctor: None,
        has_ptrs: false,
    },
];

const SCALARS: &[&str] = &["uint8", "uint16", "uint32", "int16", "char32_t"];

/// The array designators the tables use: CaseKind's enumerators.
const DESIGNATORS: &[(&str, usize)] = &[("CaseLower", 0), ("CaseTitle", 1), ("CaseUpper", 2), ("CaseFold", 3)];

/// Every #define and typedef the headers may hold: the C, whitespace
/// collapsed to single spaces between tokens, and its Rust.
const KNOWN: &[(&str, &str)] = &[
    /* unicode_norm_table.h */
    (
        "typedef struct { uint32 codepoint ; uint8 comb_class ; uint8 dec_size_flags ; uint16 dec_index ; } pg_unicode_decomposition ;",
        "#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types, dead_code)]
struct pg_unicode_decomposition {
    codepoint: uint32,      /* Unicode codepoint */
    comb_class: uint8,      /* combining class of character */
    dec_size_flags: uint8,  /* size and flags of decomposition code list */
    dec_index: uint16,      /* index into UnicodeDecomp_codepoints, or the
                             * decomposition itself if DECOMP_INLINE */
}
",
    ),
    (
        "#define DECOMP_NO_COMPOSE 0x80",
        "#[allow(dead_code)]
const DECOMP_NO_COMPOSE: ::core::ffi::c_int = 0x80; /* don't use for re-composition */
",
    ),
    (
        "#define DECOMP_INLINE 0x40",
        "#[allow(dead_code)]
const DECOMP_INLINE: ::core::ffi::c_int = 0x40; /* decomposition is stored inline in dec_index */
",
    ),
    (
        "#define DECOMP_COMPAT 0x20",
        "#[allow(dead_code)]
const DECOMP_COMPAT: ::core::ffi::c_int = 0x20; /* compatibility mapping */
",
    ),
    (
        "#define DECOMPOSITION_SIZE(x) ((x)->dec_size_flags & 0x1F)",
        "/* uint8 promoted to int, and the int result */
#[allow(non_snake_case, dead_code)]
#[inline(always)]
unsafe fn DECOMPOSITION_SIZE(x: *const pg_unicode_decomposition) -> ::core::ffi::c_int {
    (*x).dec_size_flags as ::core::ffi::c_int & 0x1F
}
",
    ),
    (
        "#define DECOMPOSITION_NO_COMPOSE(x) (((x)->dec_size_flags & (DECOMP_NO_COMPOSE | DECOMP_COMPAT)) != 0)",
        "/* a comparison: the int 0 or 1, used as a truth value (port/RULES.md, 4) */
#[allow(non_snake_case, dead_code)]
#[inline(always)]
unsafe fn DECOMPOSITION_NO_COMPOSE(x: *const pg_unicode_decomposition) -> bool {
    ((*x).dec_size_flags as ::core::ffi::c_int & (DECOMP_NO_COMPOSE | DECOMP_COMPAT)) != 0
}
",
    ),
    (
        "#define DECOMPOSITION_IS_INLINE(x) (((x)->dec_size_flags & DECOMP_INLINE) != 0)",
        "/* a comparison: the int 0 or 1, used as a truth value (port/RULES.md, 4) */
#[allow(non_snake_case, dead_code)]
#[inline(always)]
unsafe fn DECOMPOSITION_IS_INLINE(x: *const pg_unicode_decomposition) -> bool {
    ((*x).dec_size_flags as ::core::ffi::c_int & DECOMP_INLINE) != 0
}
",
    ),
    (
        "#define DECOMPOSITION_IS_COMPAT(x) (((x)->dec_size_flags & DECOMP_COMPAT) != 0)",
        "/* a comparison: the int 0 or 1, used as a truth value (port/RULES.md, 4) */
#[allow(non_snake_case, dead_code)]
#[inline(always)]
unsafe fn DECOMPOSITION_IS_COMPAT(x: *const pg_unicode_decomposition) -> bool {
    ((*x).dec_size_flags as ::core::ffi::c_int & DECOMP_COMPAT) != 0
}
",
    ),
    /* unicode_norm_hashfunc.h */
    (
        "typedef int ( * cp_hash_func ) ( const void * key ) ;",
        "/* Typedef for perfect hash functions */
#[allow(non_camel_case_types)]
type cp_hash_func =
    ::core::option::Option<unsafe extern \"C\" fn(key: *const ::core::ffi::c_void) -> ::core::ffi::c_int>;
",
    ),
    (
        "typedef struct { const pg_unicode_decomposition * decomps ; cp_hash_func hash ; int num_decomps ; } pg_unicode_decompinfo ;",
        "/* Information for lookups with perfect hash functions */
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_unicode_decompinfo {
    decomps: *const pg_unicode_decomposition,
    hash: cp_hash_func,
    num_decomps: ::core::ffi::c_int,
}
",
    ),
    (
        "typedef struct { const uint16 * inverse_lookup ; cp_hash_func hash ; int num_recomps ; } pg_unicode_recompinfo ;",
        "#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_unicode_recompinfo {
    inverse_lookup: *const uint16,
    hash: cp_hash_func,
    num_recomps: ::core::ffi::c_int,
}
",
    ),
    /* unicode_normprops_table.h */
    (
        "typedef struct { unsigned int codepoint : 21 ; signed int quickcheck : 4 ; } pg_unicode_normprops ;",
        "/*
 * Normalization quick check entry for codepoint.  We use a bit field
 * here to save space.
 *
 * typedef struct
 * {
 *     unsigned int codepoint:21;
 *     signed int  quickcheck:4;   (really UnicodeNormalizationQC)
 * } pg_unicode_normprops;
 *
 * Both fields share one unsigned int: on a little-endian target clang and
 * gcc put codepoint in its bits 0 to 20 and quickcheck in bits 21 to 24.
 * A big-endian target allocates them from the other end: not written.
 */
#[cfg(not(target_endian = \"little\"))]
compile_error!(\"pg_unicode_normprops: the bit-field layout of a big-endian target is not written\");
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_unicode_normprops {
    bits: ::core::ffi::c_uint,
}
#[allow(dead_code)]
impl pg_unicode_normprops {
    /// The initializer {codepoint, quickcheck}: each value is converted to
    /// its bit-field as a C assignment does, keeping the low bits.
    const fn new(codepoint: ::core::ffi::c_uint, quickcheck: ::core::ffi::c_int) -> Self {
        pg_unicode_normprops {
            bits: (codepoint & 0x1F_FFFF) | ((quickcheck as ::core::ffi::c_uint & 0xF) << 21),
        }
    }
    /// codepoint: an unsigned field narrower than int, which C promotes to
    /// int where it is read; it is at most 0x1FFFFF.
    fn codepoint(&self) -> ::core::ffi::c_int {
        (self.bits & 0x1F_FFFF) as ::core::ffi::c_int
    }
    /// quickcheck: a signed 4-bit field, sign-extended where it is read.
    fn quickcheck(&self) -> ::core::ffi::c_int {
        ((self.bits << 7) as ::core::ffi::c_int) >> 28
    }
}
",
    ),
    (
        "typedef int ( * qc_hash_func ) ( const void * key ) ;",
        "/* Typedef for hash function on quick check table */
#[allow(non_camel_case_types)]
type qc_hash_func =
    ::core::option::Option<unsafe extern \"C\" fn(key: *const ::core::ffi::c_void) -> ::core::ffi::c_int>;
",
    ),
    (
        "typedef struct { const pg_unicode_normprops * normprops ; qc_hash_func hash ; int num_normprops ; } pg_unicode_norminfo ;",
        "/* Information for quick check lookup with perfect hash function */
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_unicode_norminfo {
    normprops: *const pg_unicode_normprops,
    hash: qc_hash_func,
    num_normprops: ::core::ffi::c_int,
}
",
    ),
    /* unicode_case_table.h */
    (
        "#define MAX_CASE_EXPANSION 3",
        "/*
 * The maximum number of codepoints that can result from case mapping
 * of a single character. See Unicode section 5.18 \"Case Mappings\".
 */
#[allow(dead_code)]
const MAX_CASE_EXPANSION: ::core::ffi::c_int = 3;
",
    ),
    (
        "#define PG_U_FINAL_SIGMA (1 << 0)",
        "/*
 * Case mapping condition flags. For now, only Final_Sigma is supported.
 *
 * See Unicode Context Specification for Casing.
 */
#[allow(dead_code)]
const PG_U_FINAL_SIGMA: ::core::ffi::c_int = 1 << 0;
",
    ),
    (
        "typedef enum { CaseLower = 0 , CaseTitle = 1 , CaseUpper = 2 , CaseFold = 3 , NCaseKind } CaseKind ;",
        "/* an enum of non-negative values: unsigned int, as bindgen gives it */
#[allow(non_camel_case_types)]
type CaseKind = ::core::ffi::c_uint;
#[allow(non_upper_case_globals, dead_code)]
const CaseLower: CaseKind = 0;
#[allow(non_upper_case_globals, dead_code)]
const CaseTitle: CaseKind = 1;
#[allow(non_upper_case_globals, dead_code)]
const CaseUpper: CaseKind = 2;
#[allow(non_upper_case_globals, dead_code)]
const CaseFold: CaseKind = 3;
#[allow(non_upper_case_globals, dead_code)]
const NCaseKind: CaseKind = 4;
",
    ),
    (
        "typedef struct { int16 conditions ; char32_t map [ NCaseKind ] [ MAX_CASE_EXPANSION ] ; } pg_special_case ;",
        "#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_special_case {
    conditions: int16,
    map: [[char32_t; MAX_CASE_EXPANSION as usize]; NCaseKind as usize],
}
",
    ),
    /* unicode_category_table.h */
    (
        "typedef struct { char32_t first ; char32_t last ; uint8 category ; } pg_category_range ;",
        "#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_category_range {
    first: char32_t,  /* Unicode codepoint */
    last: char32_t,   /* Unicode codepoint */
    category: uint8,  /* General Category */
}
",
    ),
    (
        "typedef struct { char32_t first ; char32_t last ; } pg_unicode_range ;",
        "#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_unicode_range {
    first: char32_t,  /* Unicode codepoint */
    last: char32_t,   /* Unicode codepoint */
}
",
    ),
    (
        "typedef struct { uint8 category ; uint8 properties ; } pg_unicode_properties ;",
        "#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types)]
struct pg_unicode_properties {
    category: uint8,
    properties: uint8,
}
",
    ),
    ("#define PG_U_PROP_ALPHABETIC (1 << 0)", "const PG_U_PROP_ALPHABETIC: ::core::ffi::c_int = 1 << 0;\n"),
    ("#define PG_U_PROP_LOWERCASE (1 << 1)", "const PG_U_PROP_LOWERCASE: ::core::ffi::c_int = 1 << 1;\n"),
    ("#define PG_U_PROP_UPPERCASE (1 << 2)", "const PG_U_PROP_UPPERCASE: ::core::ffi::c_int = 1 << 2;\n"),
    ("#define PG_U_PROP_CASED (1 << 3)", "const PG_U_PROP_CASED: ::core::ffi::c_int = 1 << 3;\n"),
    ("#define PG_U_PROP_CASE_IGNORABLE (1 << 4)", "const PG_U_PROP_CASE_IGNORABLE: ::core::ffi::c_int = 1 << 4;\n"),
    ("#define PG_U_PROP_WHITE_SPACE (1 << 5)", "const PG_U_PROP_WHITE_SPACE: ::core::ffi::c_int = 1 << 5;\n"),
    ("#define PG_U_PROP_JOIN_CONTROL (1 << 6)", "const PG_U_PROP_JOIN_CONTROL: ::core::ffi::c_int = 1 << 6;\n"),
    ("#define PG_U_PROP_HEX_DIGIT (1 << 7)", "const PG_U_PROP_HEX_DIGIT: ::core::ffi::c_int = 1 << 7;\n"),
];

/// #include lines a header may have: the header named, and what it becomes.
fn include_rust(file: &str, d: &str, todo: &mut Vec<String>) -> String {
    let name = match d.strip_prefix("#include \"common/").and_then(|r| r.strip_suffix('"')) {
        Some(n) => n,
        None => fail(file, &format!("#include of a form this translator does not know: {d}")),
    };
    match name {
        /* bound by pg_sys, which the including port imports */
        "unicode_norm.h" | "unicode_case.h" | "unicode_category.h" => format!("/* {d}: pg_sys */\n"),
        "unicode_norm_table.h" => {
            todo.push(name.to_string());
            format!(
                "/* {d} */\ninclude!(concat!(env!(\"OUT_DIR\"), \"/{}.rs\"));\n",
                name.trim_end_matches(".h")
            )
        }
        _ => fail(file, &format!("#include of a header this translator does not know: {d}")),
    }
}

/* ---------- initializers ---------- */

#[derive(Debug)]
enum Init {
    Expr(Vec<Tok>),
    List(Vec<(Option<Desig>, Init)>),
}

#[derive(Debug)]
enum Desig {
    Index(String),
    Field(String),
}

struct P<'a> {
    file: &'a str,
    t: &'a [Tok],
    i: usize,
}

impl P<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn next(&mut self) -> Tok {
        match self.t.get(self.i) {
            Some(t) => {
                self.i += 1;
                t.clone()
            }
            None => fail(self.file, "unexpected end of file"),
        }
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Some(t) if !matches!(t, Tok::Directive(_)) && t.text() == s)
    }
    fn expect(&mut self, s: &str) {
        let t = self.next();
        if matches!(t, Tok::Directive(_)) || t.text() != s {
            fail(self.file, &format!("expected `{s}`, found `{}`", t.text()));
        }
    }
    fn ident(&mut self) -> String {
        match self.next() {
            Tok::Ident(s) => s,
            t => fail(self.file, &format!("expected a name, found `{}`", t.text())),
        }
    }
    fn num(&mut self) -> String {
        match self.next() {
            Tok::Num(s) => s,
            t => fail(self.file, &format!("expected a number, found `{}`", t.text())),
        }
    }
    /// Tokens up to (not including) the next `;` at depth 0, with the
    /// `;`, as one string with single spaces.
    fn statement_text(&mut self) -> String {
        let mut out = Vec::new();
        let mut depth = 0;
        loop {
            let t = self.next();
            let s = t.text().to_string();
            if s == "{" || s == "(" || s == "[" {
                depth += 1;
            } else if s == "}" || s == ")" || s == "]" {
                depth -= 1;
            }
            out.push(s.clone());
            if s == ";" && depth == 0 {
                break;
            }
        }
        out.join(" ")
    }
    fn init(&mut self) -> Init {
        if !self.is("{") {
            let mut e = Vec::new();
            let mut depth = 0;
            loop {
                match self.peek() {
                    Some(t) if depth == 0 && (t.text() == "," || t.text() == "}" || t.text() == ";") => break,
                    Some(t) => {
                        if t.text() == "(" {
                            depth += 1;
                        } else if t.text() == ")" {
                            depth -= 1;
                        }
                        e.push(t.clone());
                        self.i += 1;
                    }
                    None => fail(self.file, "unexpected end of file in an initializer"),
                }
            }
            if e.is_empty() {
                fail(self.file, "empty initializer");
            }
            return Init::Expr(e);
        }
        self.expect("{");
        let mut elems = Vec::new();
        loop {
            if self.is("}") {
                self.i += 1;
                break;
            }
            let desig = if self.is("[") {
                self.i += 1;
                let t = self.next();
                self.expect("]");
                self.expect("=");
                Some(Desig::Index(t.text().to_string()))
            } else if self.is(".") {
                self.i += 1;
                let f = self.ident();
                self.expect("=");
                Some(Desig::Field(f))
            } else {
                None
            };
            let v = self.init();
            elems.push((desig, v));
            if self.is(",") {
                self.i += 1;
            } else if !self.is("}") {
                let t = self.next();
                fail(self.file, &format!("expected `,` or `}}` in an initializer, found `{}`", t.text()));
            }
        }
        Init::List(elems)
    }
}

/// A scalar initializer as Rust: a lone number is its literal, which its
/// field's type types; anything else is (expr) as T.
fn scalar(file: &str, e: &[Tok], ty: &str) -> String {
    if e.len() == 1 {
        if let Tok::Num(n) = &e[0] {
            return n.clone();
        }
    }
    if e.len() == 2 && e[0].text() == "-" {
        if let Tok::Num(n) = &e[1] {
            return format!("-{n}");
        }
    }
    if e.len() == 1 {
        if let Tok::Ident(n) = &e[0] {
            return format!("{n} as {ty}");
        }
    }
    let mut s = String::new();
    for t in e {
        match t {
            Tok::Ident(x) | Tok::Num(x) => {
                if !s.is_empty() && !s.ends_with('(') {
                    s.push(' ');
                }
                s.push_str(x);
            }
            Tok::Punct(p) if ["|", "<<", "-"].contains(&p.as_str()) => {
                s.push(' ');
                s.push_str(p);
            }
            Tok::Punct(p) if p == "(" => {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push('(');
            }
            Tok::Punct(p) if p == ")" => s.push(')'),
            _ => fail(file, &format!("expression of a form this translator does not know: {e:?}")),
        }
    }
    format!("({s}) as {ty}")
}

fn zero_value(_ty: &str) -> String {
    "0".to_string()
}

fn find_struct(name: &str) -> Option<&'static StructDef> {
    STRUCTS.iter().find(|s| s.name == name)
}

/// Lay out a list initializer for `n` slots (designators by index name or
/// number), in C's order; `None` where nothing is given (zero).
fn slots<'a>(file: &str, list: &'a [(Option<Desig>, Init)], n: Option<usize>, names: Option<&[&str]>) -> Vec<Option<&'a Init>> {
    let mut out: Vec<Option<&Init>> = Vec::new();
    let mut pos = 0usize;
    for (d, v) in list {
        match d {
            None => {}
            Some(Desig::Index(ix)) => {
                pos = match DESIGNATORS.iter().find(|(nm, _)| nm == ix) {
                    Some((_, v)) => *v,
                    None => match ix.parse::<usize>() {
                        Ok(v) => v,
                        Err(_) => fail(file, &format!("array designator this translator does not know: [{ix}]")),
                    },
                };
                if names.is_some() {
                    fail(file, "an array designator in a struct initializer");
                }
            }
            Some(Desig::Field(f)) => {
                let names = match names {
                    Some(nm) => nm,
                    None => fail(file, "a field designator in an array initializer"),
                };
                pos = match names.iter().position(|x| x == f) {
                    Some(p) => p,
                    None => fail(file, &format!("no field {f}")),
                };
            }
        }
        if let Some(n) = n {
            if pos >= n {
                fail(file, &format!("too many initializers (more than {n})"));
            }
        }
        while out.len() <= pos {
            out.push(None);
        }
        if out[pos].is_some() {
            fail(file, "an element initialized twice");
        }
        out[pos] = Some(v);
        pos += 1;
    }
    if let Some(n) = n {
        while out.len() < n {
            out.push(None);
        }
    }
    out
}

fn struct_value(file: &str, sd: &StructDef, init: Option<&Init>, tables: &HashMap<String, String>, funcs: &[String]) -> String {
    let list: &[(Option<Desig>, Init)] = match init {
        None => &[],
        Some(Init::List(l)) => l,
        Some(Init::Expr(_)) => fail(file, &format!("a scalar initializer for struct {} (brace elision)", sd.name)),
    };
    let names: Vec<&str> = sd.fields.iter().map(|f| f.0).collect();
    let sl = slots(file, list, Some(sd.fields.len()), Some(&names));
    let mut vals = Vec::new();
    for ((fname, fty), v) in sd.fields.iter().zip(sl) {
        let s = match fty {
            FieldTy::Scalar(t) => match v {
                None => zero_value(t),
                Some(Init::Expr(e)) => scalar(file, e, t),
                Some(Init::List(_)) => fail(file, &format!("braces around the scalar {}.{fname}", sd.name)),
            },
            FieldTy::Array2(t, outer, inner) => {
                let l: &[(Option<Desig>, Init)] = match v {
                    None => &[],
                    Some(Init::List(l)) => l,
                    Some(Init::Expr(_)) => fail(file, &format!("a scalar initializer for the array {}.{fname}", sd.name)),
                };
                let rows = slots(file, l, Some(*outer), None);
                let mut rs = Vec::new();
                for r in rows {
                    let l2: &[(Option<Desig>, Init)] = match r {
                        None => &[],
                        Some(Init::List(l2)) => l2,
                        Some(Init::Expr(_)) => fail(file, &format!("a scalar initializer for a row of {}.{fname}", sd.name)),
                    };
                    let cells = slots(file, l2, Some(*inner), None);
                    let cs: Vec<String> = cells
                        .into_iter()
                        .map(|c| match c {
                            None => zero_value(t),
                            Some(Init::Expr(e)) => scalar(file, e, t),
                            Some(Init::List(_)) => fail(file, "braces around a scalar"),
                        })
                        .collect();
                    rs.push(format!("[{}]", cs.join(", ")));
                }
                format!("[{}]", rs.join(", "))
            }
            FieldTy::Ptr => match v {
                Some(Init::Expr(e)) if e.len() == 1 && tables.contains_key(e[0].text()) => {
                    format!("(&raw const {}).cast::<{}>()", e[0].text(), tables[e[0].text()])
                }
                _ => fail(file, &format!("{}.{fname} is not the name of a table of this file", sd.name)),
            },
            FieldTy::FnPtr => match v {
                Some(Init::Expr(e)) if e.len() == 1 && funcs.iter().any(|f| f == e[0].text()) => {
                    format!("Some({})", e[0].text())
                }
                _ => fail(file, &format!("{}.{fname} is not the name of a hash function of this file", sd.name)),
            },
        };
        vals.push((fname, s));
    }
    match sd.ctor {
        Some(c) => format!("{c}({})", vals.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(", ")),
        None => format!(
            "{} {{ {} }}",
            sd.name,
            vals.iter().map(|(f, s)| format!("{f}: {s}")).collect::<Vec<_>>().join(", ")
        ),
    }
}

/* ---------- functions ---------- */

/// static int NAME(const void *key) { ... } as PerfectHash.pm writes it
/// with fixed_key_length (after `static int`).
fn hash_function(p: &mut P, out: &mut String) -> String {
    let name = p.ident();
    for s in ["(", "const", "void", "*", "key", ")", "{", "static", "const"] {
        p.expect(s);
    }
    let elemtype = p.ident();
    if !["int16", "int32"].contains(&elemtype.as_str()) {
        fail(p.file, &format!("{name}: hash table element type {elemtype}"));
    }
    p.expect("h");
    p.expect("[");
    let n: usize = p.num().parse().unwrap();
    p.expect("]");
    p.expect("=");
    let tab = match p.init() {
        Init::List(l) => l,
        _ => fail(p.file, "hash table"),
    };
    p.expect(";");
    let mut vals = Vec::new();
    for (d, v) in &tab {
        match (d, v) {
            (None, Init::Expr(e)) => {
                let s = scalar(p.file, e, &elemtype);
                if s.contains(" as ") {
                    fail(p.file, &format!("{name}: hash table element {e:?}"));
                }
                vals.push(s);
            }
            _ => fail(p.file, &format!("{name}: hash table element of a form this translator does not know")),
        }
    }
    if vals.len() != n {
        fail(p.file, &format!("{name}: {} hash table elements, not {n}", vals.len()));
    }
    for s in ["const", "unsigned", "char", "*", "k", "=", "(", "const", "unsigned", "char", "*", ")", "key", ";", "size_t", "keylen", "="] {
        p.expect(s);
    }
    let keylen = p.num();
    for s in [";", "uint32", "a", "="] {
        p.expect(s);
    }
    let seed1 = p.num();
    for s in [";", "uint32", "b", "="] {
        p.expect(s);
    }
    let seed2 = p.num();
    for s in [";", "while", "(", "keylen", "--", ")", "{", "unsigned", "char", "c", "=", "*", "k", "++", ";", "a", "=", "a", "*"] {
        p.expect(s);
    }
    let mult1 = p.num();
    for s in ["+", "c", ";", "b", "=", "b", "*"] {
        p.expect(s);
    }
    let mult2 = p.num();
    for s in ["+", "c", ";", "}", "return", "h", "[", "a", "%"] {
        p.expect(s);
    }
    let n1: usize = p.num().parse().unwrap();
    for s in ["]", "+", "h", "[", "b", "%"] {
        p.expect(s);
    }
    let n2: usize = p.num().parse().unwrap();
    for s in ["]", ";", "}"] {
        p.expect(s);
    }
    if n1 != n || n2 != n {
        fail(p.file, &format!("{name}: modulus {n1}/{n2} is not the table length {n}"));
    }
    /* the text of PerfectHash.pm's _rust_hash_function, fixed key length */
    let _ = writeln!(out, "/* Perfect hash function {name} */");
    out.push_str("#[allow(non_snake_case, non_upper_case_globals)]\n");
    let _ = writeln!(
        out,
        "unsafe extern \"C\" fn {name}(key: *const ::core::ffi::c_void) -> ::core::ffi::c_int {{"
    );
    let _ = writeln!(out, "    static h: [pg_sys::{elemtype}; {n}] = [");
    for (i, v) in vals.iter().enumerate() {
        if i % 8 == 0 {
            out.push_str("       ");
        }
        let _ = write!(out, " {v},");
        if i % 8 == 7 || i == n - 1 {
            out.push('\n');
        }
    }
    out.push_str("    ];\n\n");
    out.push_str("    let mut k: *const ::core::ffi::c_uchar = key as *const ::core::ffi::c_uchar;\n");
    let _ = writeln!(out, "    let mut keylen: usize = {keylen};");
    let _ = writeln!(out, "    let mut a: pg_sys::uint32 = {seed1};");
    let _ = writeln!(out, "    let mut b: pg_sys::uint32 = {seed2};\n");
    out.push_str("    /* while (keylen--); keylen is not read after the loop */\n");
    out.push_str("    while keylen > 0 {\n");
    out.push_str("        keylen -= 1;\n");
    out.push_str("        let c: ::core::ffi::c_uchar = *k;\n");
    out.push_str("        k = k.add(1);\n\n");
    let _ = writeln!(out, "        a = a.wrapping_mul({mult1}).wrapping_add(c as pg_sys::uint32);");
    let _ = writeln!(out, "        b = b.wrapping_mul({mult2}).wrapping_add(c as pg_sys::uint32);");
    out.push_str("    }\n");
    let _ = writeln!(
        out,
        "    (h[(a % {n}) as usize] as ::core::ffi::c_int).wrapping_add(h[(b % {n}) as usize] as ::core::ffi::c_int)"
    );
    out.push_str("}\n\n");
    name
}

/// case_index: `static inline uint16 case_index(char32_t cp) { ... }` (after
/// `static inline uint16`).
fn case_index(p: &mut P, out: &mut String) {
    for s in ["case_index", "(", "char32_t", "cp", ")"] {
        p.expect(s);
    }
    out.push_str("/*\n * case_index()\n *\n * Given a code point, compute the index in the case_map at which we can find\n * the offset into the mapping tables.\n */\n");
    out.push_str("#[allow(clippy::needless_return, clippy::collapsible_else_if)]\n");
    out.push_str("#[inline]\nfn case_index(cp: char32_t) -> uint16 {\n");
    block(p, out, 1);
    out.push_str("}\n\n");
}

fn block(p: &mut P, out: &mut String, depth: usize) {
    p.expect("{");
    while !p.is("}") {
        stmt(p, out, depth);
    }
    p.expect("}");
}

fn stmt(p: &mut P, out: &mut String, depth: usize) {
    let ind = "    ".repeat(depth);
    if p.is("if") {
        p.i += 1;
        let c = cond(p);
        let _ = writeln!(out, "{ind}if {c} {{");
        block(p, out, depth + 1);
        let _ = write!(out, "{ind}}}");
        while p.is("else") {
            p.i += 1;
            if p.is("if") {
                p.i += 1;
                let c = cond(p);
                let _ = writeln!(out, " else if {c} {{");
                block(p, out, depth + 1);
                let _ = write!(out, "{ind}}}");
            } else {
                out.push_str(" else {\n");
                block(p, out, depth + 1);
                let _ = write!(out, "{ind}}}");
                break;
            }
        }
        out.push('\n');
        return;
    }
    p.expect("return");
    if p.is("case_map") {
        p.i += 1;
        p.expect("[");
        p.expect("cp");
        if p.is("]") {
            p.i += 1;
            let _ = writeln!(out, "{ind}return case_map[cp as usize];");
        } else {
            p.expect("-");
            let lo = p.num();
            p.expect("+");
            let off = p.num();
            p.expect("]");
            let _ = writeln!(out, "{ind}return case_map[cp.wrapping_sub({lo}).wrapping_add({off}) as usize];");
        }
    } else {
        let n = p.num();
        let _ = writeln!(out, "{ind}return {n};");
    }
    p.expect(";");
}

fn cond(p: &mut P) -> String {
    p.expect("(");
    let mut parts = Vec::new();
    loop {
        p.expect("cp");
        let op = p.next();
        if !["<", ">", "<=", ">="].contains(&op.text()) {
            fail(p.file, &format!("case_index: comparison `{}`", op.text()));
        }
        let n = p.num();
        parts.push(format!("cp {} {n}", op.text()));
        if p.is("&&") {
            p.i += 1;
            continue;
        }
        break;
    }
    p.expect(")");
    parts.join(" && ")
}

/* ---------- the header ---------- */

fn translate(dir: &Path, name: &str, out_dir: &Path, todo: &mut Vec<String>) {
    let path = dir.join(name);
    println!("cargo:rerun-if-changed={}", path.display());
    let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let file = name;
    let toks = tokenize(file, &src);
    let known: HashMap<&str, &str> = KNOWN.iter().cloned().collect();
    let mut p = P { file, t: &toks, i: 0 };
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated from src/include/common/{name} by src/common/unicode/tables_to_rust.rs.  Do not edit.\n"
    );
    /* table name -> element type, of the tables written so far */
    let mut tables: HashMap<String, String> = HashMap::new();
    let mut funcs: Vec<String> = Vec::new();
    while let Some(t) = p.peek().cloned() {
        match t {
            Tok::Directive(d) => {
                p.i += 1;
                if d.starts_with("#include ") {
                    out.push_str(&include_rust(file, &d, todo));
                    if d.contains("unicode_norm_table.h") {
                        /* its tables are this file's too */
                        tables.insert("UnicodeDecompMain".into(), "pg_unicode_decomposition".into());
                    }
                } else {
                    match known.get(d.as_str()) {
                        Some(r) => out.push_str(r),
                        None => fail(file, &format!("a #define this translator does not know: {d}")),
                    }
                }
                out.push('\n');
            }
            Tok::Ident(ref s) if s == "typedef" => {
                let text = p.statement_text();
                match known.get(text.as_str()) {
                    Some(r) => out.push_str(r),
                    None => fail(file, &format!("a typedef this translator does not know: {text}")),
                }
                out.push('\n');
            }
            Tok::Ident(ref s) if s == "static" => {
                p.i += 1;
                if p.is("int") {
                    p.i += 1;
                    let f = hash_function(&mut p, &mut out);
                    funcs.push(f);
                    continue;
                }
                if p.is("inline") {
                    p.i += 1;
                    p.expect("uint16");
                    case_index(&mut p, &mut out);
                    continue;
                }
                p.expect("const");
                let ty = p.ident();
                let tname = p.ident();
                let mut len: Option<Option<usize>> = None;
                if p.is("[") {
                    p.i += 1;
                    if p.is("]") {
                        len = Some(None);
                    } else {
                        len = Some(Some(p.num().parse().unwrap()));
                    }
                    p.expect("]");
                }
                p.expect("=");
                let init = p.init();
                p.expect(";");
                let sd = find_struct(&ty);
                if sd.is_none() && !SCALARS.contains(&ty.as_str()) {
                    fail(file, &format!("{tname}: element type {ty} this translator does not know"));
                }
                match len {
                    None => {
                        let sd = match sd {
                            Some(sd) => sd,
                            None => fail(file, &format!("{tname}: a scalar static")),
                        };
                        let v = struct_value(file, sd, Some(&init), &tables, &funcs);
                        if sd.has_ptrs {
                            let _ = writeln!(
                                out,
                                "#[allow(non_upper_case_globals)]\nstatic {tname}: pg_sys::StaticConst<{ty}> = pg_sys::StaticConst({v});\n"
                            );
                        } else {
                            let _ = writeln!(out, "#[allow(non_upper_case_globals)]\nstatic {tname}: {ty} = {v};\n");
                        }
                    }
                    Some(n) => {
                        let list = match &init {
                            Init::List(l) => l,
                            Init::Expr(_) => fail(file, &format!("{tname}: an array without braces")),
                        };
                        let sl = slots(file, list, n, None);
                        let n = sl.len();
                        let _ = writeln!(out, "#[allow(non_upper_case_globals)]\nstatic {tname}: [{ty}; {n}] = [");
                        for v in sl {
                            let s = match sd {
                                Some(sd) => struct_value(file, sd, v, &tables, &funcs),
                                None => match v {
                                    None => zero_value(&ty),
                                    Some(Init::Expr(e)) => scalar(file, e, &ty),
                                    Some(Init::List(_)) => fail(file, &format!("{tname}: braces around a scalar")),
                                },
                            };
                            let _ = writeln!(out, "    {s},");
                        }
                        out.push_str("];\n\n");
                        tables.insert(tname.clone(), ty.clone());
                    }
                }
            }
            t => fail(file, &format!("a declaration this translator does not know, at `{}`", t.text())),
        }
    }
    let dest = out_dir.join(format!("{}.rs", name.trim_end_matches(".h")));
    std::fs::write(&dest, out).unwrap_or_else(|e| panic!("{}: {e}", dest.display()));
}

/// Translate the headers named (and the table headers they include) from
/// `dir` into OUT_DIR.
pub fn unicode_tables_to_rust(dir: &Path, names: &[&str]) {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let mut todo: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    let mut done: Vec<String> = Vec::new();
    while let Some(n) = todo.pop() {
        if done.contains(&n) {
            continue;
        }
        translate(dir, &n, &out_dir, &mut todo);
        done.push(n);
    }
}
