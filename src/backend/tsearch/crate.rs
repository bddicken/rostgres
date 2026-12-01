//! src/backend/tsearch: text search: parsers, dictionaries and their support.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod dict;
pub mod dict_ispell;
pub mod dict_simple;
pub mod dict_synonym;
pub mod dict_thesaurus;
pub mod regis;
pub mod spell;
pub mod to_tsany;
pub mod ts_locale;
pub mod ts_parse;
pub mod ts_selfuncs;
pub mod ts_typanalyze;
pub mod ts_utils;
pub mod wparser;
pub mod wparser_def;
