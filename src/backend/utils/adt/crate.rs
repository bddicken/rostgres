//! src/backend/utils/adt: built-in data types and their functions.
//!
//! One module per ported C file, with the same base name.  `bool` and `char`
//! are also the names of primitive types, so those two modules get a trailing
//! underscore; the file names still match the C.

#![no_std]

pub mod arrayutils;
pub mod ascii;
#[path = "bool.rs"]
pub mod bool_;
#[path = "char.rs"]
pub mod char_;
pub mod cryptohashfuncs;
pub mod expandeddatum;
pub mod geo_selfuncs;
pub mod inet_cidr_ntop;
pub mod jsonb_op;
pub mod mcxtfuncs;
pub mod multixactfuncs;
pub mod name;
pub mod oid8;
pub mod partitionfuncs;
pub mod pg_locale_builtin;
pub mod pg_lsn;
pub mod pseudorandomfuncs;
pub mod pseudotypes;
pub mod quote;
pub mod skipsupport;
pub mod trigfuncs;
pub mod tsginidx;
pub mod tsquery_gist;
pub mod tsquery_op;
pub mod version;
pub mod waitfuncs;
