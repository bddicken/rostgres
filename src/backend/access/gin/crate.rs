//! src/backend/access/gin: generalized inverted indexes (GIN).
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod ginarrayproc;
pub mod ginbtree;
pub mod ginbulk;
pub mod ginentrypage;
pub mod ginlogic;
pub mod ginpostinglist;
pub mod ginscan;
pub mod ginutil;
pub mod ginvalidate;
pub mod ginxlog;
