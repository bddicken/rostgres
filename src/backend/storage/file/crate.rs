//! src/backend/storage/file: file access: virtual file descriptors, temporary files.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod buffile;
pub mod copydir;
pub mod fd;
pub mod fileset;
pub mod reinit;
pub mod sharedfileset;
