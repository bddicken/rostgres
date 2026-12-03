//! src/backend/main: the entry point of the postgres binary.
//!
//! One module per ported C file, with the same base name.

#![no_std]
/* main.rs is a library module here, not a binary crate's root: it defines
 * the C main() of the postgres executable.  The lint is checked before an
 * attribute on the module item would apply. */
#![allow(special_module_name)]

pub mod main;
