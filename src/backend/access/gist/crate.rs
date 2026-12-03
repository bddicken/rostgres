//! src/backend/access/gist: generalized search trees (GiST).
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod gist;
pub mod gistbuild;
pub mod gistbuildbuffers;
pub mod gistget;
pub mod gistproc;
pub mod gistscan;
pub mod gistsplit;
pub mod gistutil;
pub mod gistvacuum;
pub mod gistvalidate;
pub mod gistxlog;
