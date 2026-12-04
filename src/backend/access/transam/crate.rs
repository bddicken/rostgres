//! src/backend/access/transam: transactions and the write-ahead log.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod commit_ts;
pub mod generic_xlog;
pub mod rmgr;
pub mod subtrans;
pub mod timeline;
pub mod transam;
pub mod varsup;
pub mod xlogarchive;
pub mod xlogbackup;
pub mod xlogfuncs;
pub mod xlogutils;
pub mod xlogwait;
