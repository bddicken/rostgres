//! src/backend/access/common: code shared by the access methods: tuples, descriptors, reloptions, TOAST.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod attmap;
pub mod bufmask;
pub mod detoast;
pub mod heaptuple;
pub mod indextuple;
pub mod printsimple;
pub mod printtup;
pub mod relation;
pub mod reloptions;
pub mod scankey;
pub mod session;
pub mod syncscan;
pub mod tidstore;
pub mod toast_compression;
pub mod toast_internals;
pub mod tupconvert;
pub mod tupdesc;
