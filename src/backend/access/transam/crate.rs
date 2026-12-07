//! src/backend/access/transam: transactions and the write-ahead log.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod clog;
pub mod commit_ts;
pub mod generic_xlog;
pub mod multixact;
pub mod parallel;
pub mod rmgr;
pub mod slru;
pub mod subtrans;
pub mod timeline;
pub mod transam;
pub mod twophase;
pub mod twophase_rmgr;
pub mod varsup;
pub mod xact;
pub mod xlog;
pub mod xlogarchive;
pub mod xlogbackup;
pub mod xlogfuncs;
pub mod xloginsert;
pub mod xlogprefetcher;
pub mod xlogreader;
pub mod xlogrecovery;
pub mod xlogstats;
pub mod xlogutils;
pub mod xlogwait;
