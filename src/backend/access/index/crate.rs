//! src/backend/access/index: the index access method interface.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod amapi;
pub mod amvalidate;
pub mod genam;
pub mod indexam;
