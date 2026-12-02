//! src/backend/optimizer/path: path generation.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod allpaths;
pub mod clausesel;
pub mod costsize;
pub mod equivclass;
pub mod indxpath;
pub mod joinpath;
pub mod joinrels;
pub mod pathkeys;
pub mod tidpath;
