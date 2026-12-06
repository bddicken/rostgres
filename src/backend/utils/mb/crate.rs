//! src/backend/utils/mb: multibyte encodings and conversion between them.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod conv;
pub mod mbutils;
pub mod stringinfo_mb;
pub mod wstrcmp;
pub mod wstrncmp;
