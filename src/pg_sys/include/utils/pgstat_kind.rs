//! Twins of the macros in src/include/utils/pgstat_kind.h.

use crate::*;

/// `#define PgStat_Kind uint32`
///
/// A macro, not a typedef, so bindgen writes uint32 wherever the header
/// says PgStat_Kind.
pub type PgStat_Kind = uint32;
