//! src/backend/access/table: the table access method interface.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod table;
pub mod tableam;
pub mod tableamapi;
pub mod toast_helper;
