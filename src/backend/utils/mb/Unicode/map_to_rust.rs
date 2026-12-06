/*
 * map_to_rust.rs
 *	  Translate the conversion maps (*.map in this directory) into Rust, for
 *	  the build scripts of the conversion modules ported to Rust.
 *
 * The .map files stay the one source of the conversion tables: they are C
 * initialisers, written by the UCS_to_*.pl scripts and #included by the C
 * conversion modules.  A Rust conversion module's build script includes
 * this file and calls map_to_rust() with the names of the maps that the C
 * module #includes.  Each map becomes OUT_DIR/<name>.rs, which the port
 * includes where the C has its #include:
 *
 *	   include!(concat!(env!("OUT_DIR"), "/big5_to_utf8.rs"));
 *
 * Nothing generated is checked in.
 *
 * The translation keeps every name, every element and every value, and
 * gives each object the bytes the C compiler gives it.  A .map file has
 * four kinds of declaration, all "static const" (there is nothing else in
 * the 76 files of 19.0, and anything else is an error here):
 *
 *	 static const uint16 NAME[N];		a forward declaration of a table
 *	 static const uint32 NAME[N];
 *	 static const uint16 NAME[N] = { v, ... };		  the table
 *	 static const uint32 NAME[N] = { v, ... };
 *	 static const pg_mb_radix_tree NAME = { p16, p32, v, ... };
 *	 static const pg_utf_to_local_combined NAME[N] = { {v, v, v}, ... };
 *	 static const pg_local_to_utf_combined NAME[N] = { {v, v, v}, ... };
 *
 * A table becomes a private `static NAME: [pg_sys::uintNN; N]`; the C pads
 * a short initializer with zeros, and so does this; a long one is an error
 * in C and here.  A value that does not fit its element's type is an error
 * here (C would convert it; no map has one).  The radix tree, whose two
 * pointers make the type not Sync, becomes a `static NAME:
 * pg_sys::StaticConst<pg_sys::pg_mb_radix_tree>`, the struct initialised
 * by field name in the order of the struct's declaration in
 * src/include/mb/pg_wchar.h, which is the order of the C's positional
 * initializer; a NULL pointer is a null pointer, a name is the address of
 * that table.  The combined maps become arrays of the struct, field by
 * field in declaration order.
 *
 * The Rust compiler then checks what the C compiler would: every field
 * named once, a pointer to a table of the right element type, every value
 * in its field's range (overflowing literals are an error).
 */

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Fields of pg_mb_radix_tree, in their order in pg_wchar.h.  The first two
/// are the pointers.
const RADIX_TREE_FIELDS: [&str; 26] = [
    "chars16",
    "chars32",
    "b1root",
    "b1_lower",
    "b1_upper",
    "b2root",
    "b2_1_lower",
    "b2_1_upper",
    "b2_2_lower",
    "b2_2_upper",
    "b3root",
    "b3_1_lower",
    "b3_1_upper",
    "b3_2_lower",
    "b3_2_upper",
    "b3_3_lower",
    "b3_3_upper",
    "b4root",
    "b4_1_lower",
    "b4_1_upper",
    "b4_2_lower",
    "b4_2_upper",
    "b4_3_lower",
    "b4_3_upper",
    "b4_4_lower",
    "b4_4_upper",
];

/// Fields of the two combined-character structs, in their order in
/// pg_wchar.h.
const UTF_TO_LOCAL_COMBINED_FIELDS: [&str; 3] = ["utf1", "utf2", "code"];
const LOCAL_TO_UTF_COMBINED_FIELDS: [&str; 3] = ["code", "utf1", "utf2"];

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(u64),
    Punct(char),
}

/// An initializer: a scalar or a braced list.
#[derive(Debug)]
enum Init {
    Num(u64),
    Ident(String),
    List(Vec<Init>),
}

fn fail(file: &Path, msg: &str) -> ! {
    panic!("{}: {}", file.display(), msg);
}

/// C integer constant: decimal, octal or hexadecimal, with an optional
/// u/U/l/L suffix.
fn parse_number(file: &Path, s: &str) -> u64 {
    let digits = s.trim_end_matches(['u', 'U', 'l', 'L']);
    let v = if let Some(h) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        u64::from_str_radix(h, 16)
    } else if digits.len() > 1 && digits.starts_with('0') {
        u64::from_str_radix(&digits[1..], 8)
    } else {
        digits.parse::<u64>()
    };
    v.unwrap_or_else(|_| fail(file, &format!("bad number {s}")))
}

fn tokenize(file: &Path, text: &str) -> Vec<Tok> {
    let b = text.as_bytes();
    let mut i = 0;
    let mut toks = Vec::new();

    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"/*") {
            match text[i + 2..].find("*/") {
                Some(e) => i = i + 2 + e + 2,
                None => fail(file, "unterminated comment"),
            }
        } else if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            toks.push(Tok::Ident(text[s..i].to_string()));
        } else if c.is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_alphanumeric() {
                i += 1;
            }
            toks.push(Tok::Num(parse_number(file, &text[s..i])));
        } else if b"{}[];=,".contains(&c) {
            toks.push(Tok::Punct(c as char));
            i += 1;
        } else {
            fail(file, &format!("unexpected character {:?}", c as char));
        }
    }
    toks
}

struct Parser<'a> {
    file: &'a Path,
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Tok {
        let t = self
            .toks
            .get(self.pos)
            .cloned()
            .unwrap_or_else(|| fail(self.file, "unexpected end of file"));
        self.pos += 1;
        t
    }

    fn expect_punct(&mut self, p: char) {
        let t = self.next();
        if t != Tok::Punct(p) {
            fail(self.file, &format!("expected '{p}', found {t:?}"));
        }
    }

    fn expect_ident(&mut self) -> String {
        match self.next() {
            Tok::Ident(s) => s,
            t => fail(self.file, &format!("expected a name, found {t:?}")),
        }
    }

    fn init(&mut self) -> Init {
        match self.next() {
            Tok::Num(v) => Init::Num(v),
            Tok::Ident(s) => Init::Ident(s),
            Tok::Punct('{') => {
                let mut items = Vec::new();
                loop {
                    if self.peek() == Some(&Tok::Punct('}')) {
                        self.next();
                        break;
                    }
                    items.push(self.init());
                    match self.next() {
                        Tok::Punct(',') => {}
                        Tok::Punct('}') => break,
                        t => fail(self.file, &format!("expected ',' or '}}', found {t:?}")),
                    }
                }
                Init::List(items)
            }
            t => fail(self.file, &format!("unexpected {t:?} in an initializer")),
        }
    }
}

/// The value of a scalar initializer for an integer object of `bits` bits.
fn int_value(file: &Path, what: &str, init: &Init, bits: u32) -> u64 {
    match init {
        Init::Num(v) => {
            if bits < 64 && *v >> bits != 0 {
                fail(file, &format!("{what}: {v:#x} does not fit in {bits} bits"));
            }
            *v
        }
        _ => fail(file, &format!("{what}: expected a number, found {init:?}")),
    }
}

/// The elements of an array initializer of declared length n.
fn array_items<'a>(file: &Path, name: &str, init: &'a Init, n: usize) -> &'a [Init] {
    match init {
        Init::List(items) if items.len() <= n => items,
        Init::List(_) => fail(file, &format!("{name}: more initializers than elements")),
        _ => fail(file, &format!("{name}: expected a braced list")),
    }
}

/// A struct initializer of the given fields, as Rust field initializers.
/// Missing trailing members are zero, as in C.
fn struct_fields(file: &Path, what: &str, init: &Init, fields: &[&str]) -> String {
    let items = match init {
        Init::List(items) if items.len() <= fields.len() => items,
        _ => fail(file, &format!("{what}: bad struct initializer")),
    };
    let mut out = String::new();
    for (k, f) in fields.iter().enumerate() {
        let v = match items.get(k) {
            Some(i) => int_value(file, what, i, 32),
            None => 0,
        };
        write!(out, "{f}: {v:#x}, ").unwrap();
    }
    out
}

/// Translate one .map file; returns the Rust text.
fn translate(file: &Path, text: &str) -> String {
    let mut p = Parser {
        file,
        toks: tokenize(file, text),
        pos: 0,
    };
    let mut out = String::new();
    /* length of each declared table, to check definitions against */
    let mut declared: Vec<(String, String, Option<usize>)> = Vec::new();

    writeln!(
        out,
        "/* Generated from {} by src/backend/utils/mb/Unicode/map_to_rust.rs.  Do not edit. */\n",
        file.file_name().unwrap().to_string_lossy()
    )
    .unwrap();

    while p.peek().is_some() {
        for kw in ["static", "const"] {
            if p.expect_ident() != kw {
                fail(file, &format!("expected '{kw}'"));
            }
        }
        let ty = p.expect_ident();
        let name = p.expect_ident();
        let mut len: Option<usize> = None;
        if p.peek() == Some(&Tok::Punct('[')) {
            p.next();
            match p.next() {
                Tok::Num(n) => len = Some(n as usize),
                t => fail(
                    file,
                    &format!("{name}: expected an array length, found {t:?}"),
                ),
            }
            p.expect_punct(']');
        }

        /* a declaration must agree with any earlier one of the same name */
        if let Some((_, t, l)) = declared.iter().find(|(n, _, _)| *n == name) {
            if *t != ty || *l != len {
                fail(file, &format!("{name}: declarations disagree"));
            }
        } else {
            declared.push((name.clone(), ty.clone(), len));
        }

        match p.next() {
            Tok::Punct(';') => continue,
            Tok::Punct('=') => {}
            t => fail(file, &format!("{name}: expected ';' or '=', found {t:?}")),
        }
        let init = p.init();
        p.expect_punct(';');

        match (ty.as_str(), len) {
            ("uint16" | "uint32", Some(n)) => {
                let bits = if ty == "uint16" { 16 } else { 32 };
                let items = array_items(file, &name, &init, n);
                writeln!(out, "static {name}: [pg_sys::{ty}; {n}] = [").unwrap();
                for k in 0..n {
                    let v = match items.get(k) {
                        Some(i) => int_value(file, &name, i, bits),
                        None => 0,
                    };
                    writeln!(out, "    {v:#x},").unwrap();
                }
                writeln!(out, "];\n").unwrap();
            }
            ("pg_mb_radix_tree", None) => {
                let items = match &init {
                    Init::List(items) if items.len() == RADIX_TREE_FIELDS.len() => items,
                    _ => fail(
                        file,
                        &format!("{name}: expected {} initializers", RADIX_TREE_FIELDS.len()),
                    ),
                };
                writeln!(
                    out,
                    "static {name}: pg_sys::StaticConst<pg_sys::pg_mb_radix_tree> =\n    pg_sys::StaticConst(pg_sys::pg_mb_radix_tree {{"
                )
                .unwrap();
                for (k, f) in RADIX_TREE_FIELDS.iter().enumerate() {
                    if k < 2 {
                        /* const uint16 *chars16; const uint32 *chars32; */
                        let v = match &items[k] {
                            Init::Ident(s) if s == "NULL" => "::core::ptr::null()".to_string(),
                            Init::Ident(s) => format!("{s}.as_ptr()"),
                            Init::Num(0) => "::core::ptr::null()".to_string(),
                            i => fail(file, &format!("{name}.{f}: bad pointer {i:?}")),
                        };
                        writeln!(out, "        {f}: {v},").unwrap();
                    } else {
                        /* b?root are uint32, the bounds uint8 */
                        let bits = if f.ends_with("root") { 32 } else { 8 };
                        let v = int_value(file, &format!("{name}.{f}"), &items[k], bits);
                        writeln!(out, "        {f}: {v:#x},").unwrap();
                    }
                }
                writeln!(out, "    }});\n").unwrap();
            }
            ("pg_utf_to_local_combined" | "pg_local_to_utf_combined", Some(n)) => {
                let fields: &[&str] = if ty == "pg_utf_to_local_combined" {
                    &UTF_TO_LOCAL_COMBINED_FIELDS
                } else {
                    &LOCAL_TO_UTF_COMBINED_FIELDS
                };
                let items = array_items(file, &name, &init, n);
                writeln!(out, "static {name}: [pg_sys::{ty}; {n}] = [").unwrap();
                for k in 0..n {
                    let f = match items.get(k) {
                        Some(i) => struct_fields(file, &name, i, fields),
                        None => struct_fields(file, &name, &Init::List(Vec::new()), fields),
                    };
                    writeln!(out, "    pg_sys::{ty} {{ {f}}},").unwrap();
                }
                writeln!(out, "];\n").unwrap();
            }
            _ => fail(
                file,
                &format!("{name}: unexpected declaration of type {ty}"),
            ),
        }
    }

    /* every forward declaration has its definition, as the C needs */
    for (n, _, _) in &declared {
        if !out.contains(&format!("static {n}: ")) {
            fail(file, &format!("{n}: declared but not defined"));
        }
    }
    out
}

/// Translate the named .map files of src/backend/utils/mb/Unicode into
/// OUT_DIR/<name>.rs.  Called from a conversion module's build script.
#[allow(dead_code)]
fn map_to_rust(maps: &[&str]) {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let unicode = manifest.join("../../Unicode");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    println!("cargo::rerun-if-changed=build.rs");
    println!(
        "cargo::rerun-if-changed={}",
        unicode.join("map_to_rust.rs").display()
    );
    for m in maps {
        let file = unicode.join(m);
        println!("cargo::rerun-if-changed={}", file.display());
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| fail(&file, &e.to_string()));
        let rust = translate(&file, &text);
        let out = out_dir.join(Path::new(m).with_extension("rs"));
        std::fs::write(&out, rust).unwrap_or_else(|e| fail(&out, &e.to_string()));
    }
}
