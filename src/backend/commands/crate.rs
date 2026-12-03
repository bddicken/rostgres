//! src/backend/commands: the SQL commands.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod aggregatecmds;
pub mod alter;
pub mod amcmds;
pub mod analyze;
#[path = "async.rs"]
pub mod async_;
pub mod collationcmds;
pub mod comment;
pub mod constraint;
pub mod conversioncmds;
pub mod copy;
pub mod copyfrom;
pub mod copyfromparse;
pub mod copyto;
pub mod createas;
pub mod dbcommands;
pub mod define;
pub mod discard;
pub mod dropcmds;
pub mod event_trigger;
pub mod explain;
pub mod explain_dr;
pub mod explain_format;
pub mod explain_state;
pub mod extension;
pub mod foreigncmds;
pub mod functioncmds;
pub mod indexcmds;
pub mod lockcmds;
pub mod matview;
pub mod opclasscmds;
pub mod operatorcmds;
pub mod policy;
pub mod portalcmds;
pub mod prepare;
pub mod proclang;
pub mod publicationcmds;
pub mod repack;
pub mod repack_worker;
pub mod schemacmds;
pub mod seclabel;
pub mod sequence;
pub mod sequence_xlog;
pub mod statscmds;
pub mod subscriptioncmds;
pub mod tablecmds;
pub mod tablespace;
pub mod trigger;
pub mod tsearchcmds;
pub mod typecmds;
pub mod user;
pub mod vacuum;
pub mod vacuumparallel;
pub mod variable;
pub mod view;
pub mod wait;
