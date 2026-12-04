//! src/backend/backup: base backups and WAL summaries.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod backup_manifest;
pub mod basebackup;
pub mod basebackup_copy;
pub mod basebackup_gzip;
pub mod basebackup_incremental;
pub mod basebackup_lz4;
pub mod basebackup_progress;
pub mod basebackup_server;
pub mod basebackup_sink;
pub mod basebackup_target;
pub mod basebackup_throttle;
pub mod basebackup_zstd;
pub mod walsummary;
pub mod walsummaryfuncs;
