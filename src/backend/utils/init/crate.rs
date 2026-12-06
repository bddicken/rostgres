//! src/backend/utils/init: backend start-up and global variables.
//!
//! One module per ported C file, with the same base name.

#![no_std]
pub mod globals;
pub mod miscinit;
pub mod postinit;
pub mod usercontext;
