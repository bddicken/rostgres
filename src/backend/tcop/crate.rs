//! src/backend/tcop: the traffic cop: the backend's main loop, portals and utility commands.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod backend_startup;
pub mod cmdtag;
pub mod dest;
pub mod fastpath;
pub mod postgres;
pub mod pquery;
pub mod utility;
