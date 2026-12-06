//! The loadable module `plpgsql` (PL/pgSQL), being ported from C.
//!
//! A static library that Meson links into the module `plpgsql`, with the
//! exports listed in exports.txt (port/RULES.md, section 12), beside the
//! module's files that are still C and the bison-generated `pl_gram.c`.
//! The Rust and the C call each other by their symbols inside the module;
//! the export list hides every symbol that 19.0's module does not export.
//!
//! `plpgsql` holds the bindings of `plpgsql.h` and `pl_gram.h`, which the
//! build script generates, and the twins of `plpgsql.h`'s macros; each
//! ported file imports them with `use crate::plpgsql::*;` after
//! `use pg_sys::*;`.

#![no_std]

pg_sys::pg_panic_handler!();

/// The unwinding "personality" routine, as src/backend/crate.rs defines it.
///
/// Nothing in the module unwinds (every profile sets panic = "abort"), but
/// the precompiled core library was built with unwinding enabled, and the
/// parts of it that the module keeps (the panic functions that bounds and
/// overflow checks call) carry a reference to this symbol.  Undefined, it
/// would bind to the one in this tree's postgres, which 19.0's does not
/// have, and the module must load into 19.0 (port/RULES.md, section 12).
/// exports.txt does not list it, so it is the module's own.  It is never
/// called.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

pub mod pl_comp;
pub mod pl_funcs;
pub mod pl_handler;
pub mod pl_scanner;
pub mod plpgsql;
