//! src/backend/catalog: the system catalogs and their manipulation routines.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod aclchk;
pub mod catalog;
pub mod dependency;
pub mod heap;
pub mod index;
pub mod indexing;
pub mod namespace;
pub mod objectaccess;
pub mod objectaddress;
pub mod partition;
pub mod pg_aggregate;
pub mod pg_attrdef;
pub mod pg_cast;
pub mod pg_class;
pub mod pg_collation;
pub mod pg_constraint;
pub mod pg_conversion;
pub mod pg_db_role_setting;
pub mod pg_depend;
pub mod pg_enum;
pub mod pg_inherits;
pub mod pg_largeobject;
pub mod pg_namespace;
pub mod pg_operator;
pub mod pg_parameter_acl;
pub mod pg_proc;
pub mod pg_publication;
pub mod pg_range;
pub mod pg_shdepend;
pub mod pg_subscription;
pub mod pg_tablespace;
pub mod pg_type;
pub mod storage;
pub mod toasting;
