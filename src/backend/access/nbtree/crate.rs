//! src/backend/access/nbtree: B-tree indexes.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod nbtcompare;
pub mod nbtdedup;
pub mod nbtinsert;
pub mod nbtpage;
pub mod nbtreadpage;
pub mod nbtsplitloc;
pub mod nbtvalidate;
pub mod nbtxlog;
