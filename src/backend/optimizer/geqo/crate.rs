//! src/backend/optimizer/geqo: the genetic query optimizer.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod geqo_copy;
pub mod geqo_erx;
pub mod geqo_eval;
pub mod geqo_main;
pub mod geqo_pool;
pub mod geqo_random;
pub mod geqo_recombination;
pub mod geqo_selection;
