//! src/backend/utils/adt: built-in data types and their functions.
//!
//! One module per ported C file, with the same base name.  `bool` and `char`
//! are also the names of primitive types, so those two modules get a trailing
//! underscore; the file names still match the C.

#![no_std]

#[path = "bool.rs"]
pub mod bool_;
pub mod cryptohashfuncs;
pub mod expandeddatum;
pub mod geo_selfuncs;
pub mod multixactfuncs;
pub mod oid8;
pub mod quote;
pub mod skipsupport;
pub mod trigfuncs;
pub mod version;
pub mod waitfuncs;
