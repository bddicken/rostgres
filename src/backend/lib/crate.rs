//! src/backend/lib: general-purpose data structures.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod bipartite_match;
pub mod bloomfilter;
pub mod dshash;
pub mod hyperloglog;
pub mod ilist;
pub mod integerset;
pub mod knapsack;
pub mod pairingheap;
pub mod rbtree;
