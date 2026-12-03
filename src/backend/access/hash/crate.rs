//! src/backend/access/hash: hash indexes.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod hash;
pub mod hash_xlog;
pub mod hashfunc;
pub mod hashinsert;
pub mod hashovfl;
pub mod hashpage;
pub mod hashsearch;
pub mod hashsort;
pub mod hashutil;
pub mod hashvalidate;
