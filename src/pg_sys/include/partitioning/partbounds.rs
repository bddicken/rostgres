//! Twins of the macros in src/include/partitioning/partbounds.h.

use crate::*;

/// `#define partition_bound_accepts_nulls(bi) ((bi)->null_index != -1)`
///
/// The C expression is an int comparison; the twin returns bool, as the
/// other comparison twins do.  A caller that does arithmetic on it writes
/// the conversion to int.
#[inline(always)]
pub unsafe fn partition_bound_accepts_nulls(bi: PartitionBoundInfo) -> bool {
    (*bi).null_index != -1
}

/// `#define partition_bound_has_default(bi) ((bi)->default_index != -1)`
#[inline(always)]
pub unsafe fn partition_bound_has_default(bi: PartitionBoundInfo) -> bool {
    (*bi).default_index != -1
}
