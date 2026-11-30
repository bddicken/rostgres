//! src/backend/utils/adt: built-in data types and their functions.
//!
//! One module per ported C file, with the same base name.  `bool` and `char`
//! are also the names of primitive types, so those two modules get a trailing
//! underscore; the file names still match the C.

#![no_std]

#[path = "bool.rs"]
pub mod bool_;
pub mod quote;
