//! src/backend/utils/adt: built-in data types and their functions.
//!
//! One module per ported C file, with the same base name.  `bool` and `char`
//! are also the names of primitive types, and `enum` is a keyword, so those
//! modules get a trailing underscore; the file names still match the C.

#![no_std]

pub mod amutils;
pub mod array_expanded;
pub mod array_selfuncs;
pub mod array_typanalyze;
pub mod arraysubs;
pub mod arrayutils;
pub mod ascii;
#[path = "bool.rs"]
pub mod bool_;
pub mod cash;
#[path = "char.rs"]
pub mod char_;
pub mod cryptohashfuncs;
pub mod datum;
pub mod dbsize;
pub mod domains;
pub mod encode;
#[path = "enum.rs"]
pub mod enum_;
pub mod expandeddatum;
pub mod format_type;
pub mod genfile;
pub mod geo_selfuncs;
pub mod geo_spgist;
pub mod hbafuncs;
pub mod inet_cidr_ntop;
pub mod inet_net_pton;
pub mod jsonb_op;
pub mod jsonbsubs;
pub mod levenshtein;
pub mod like;
pub mod like_match;
pub mod lockfuncs;
pub mod mac;
pub mod mac8;
pub mod mcxtfuncs;
pub mod misc;
pub mod multirangetypes_selfuncs;
pub mod multixactfuncs;
pub mod name;
pub mod network_gist;
pub mod network_selfuncs;
pub mod network_spgist;
pub mod numutils;
pub mod oid;
pub mod oid8;
pub mod oracle_compat;
pub mod partitionfuncs;
pub mod pg_dependencies;
pub mod pg_locale_builtin;
pub mod pg_lsn;
pub mod pg_ndistinct;
pub mod pg_upgrade_support;
pub mod pseudorandomfuncs;
pub mod pseudotypes;
pub mod quote;
pub mod rangetypes_selfuncs;
pub mod rangetypes_spgist;
pub mod rangetypes_typanalyze;
pub mod skipsupport;
pub mod tid;
pub mod trigfuncs;
pub mod tsginidx;
pub mod tsgistidx;
pub mod tsquery_cleanup;
pub mod tsquery_gist;
pub mod tsquery_op;
pub mod tsquery_rewrite;
pub mod tsquery_util;
pub mod tsrank;
pub mod tsvector;
pub mod tsvector_parser;
pub mod uuid;
pub mod varchar;
pub mod version;
pub mod waitfuncs;
pub mod windowfuncs;
pub mod xid;
pub mod xid8funcs;
