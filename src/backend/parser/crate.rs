//! src/backend/parser: parse analysis.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod analyze;
pub mod parse_agg;
pub mod parse_clause;
pub mod parse_coerce;
pub mod parse_collate;
pub mod parse_cte;
pub mod parse_enr;
pub mod parse_expr;
pub mod parse_func;
pub mod parse_jsontable;
pub mod parse_merge;
pub mod parse_node;
pub mod parse_oper;
pub mod parse_param;
pub mod parse_relation;
pub mod parse_target;
pub mod parse_type;
pub mod parse_utilcmd;
pub mod parser;
pub mod scansup;
