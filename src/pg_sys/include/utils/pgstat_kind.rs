//! Twins of the macros in src/include/utils/pgstat_kind.h.

use crate::*;

/// `#define PgStat_Kind uint32`
///
/// A macro, not a typedef, so bindgen writes uint32 wherever the header
/// says PgStat_Kind.
pub type PgStat_Kind = uint32;

/// ```c
/// static inline bool
/// pgstat_is_kind_builtin(PgStat_Kind kind)
/// {
///     return kind >= PGSTAT_KIND_BUILTIN_MIN && kind <= PGSTAT_KIND_BUILTIN_MAX;
/// }
/// ```
///
/// The int constants are converted to uint32 by the usual arithmetic
/// conversions.
#[inline(always)]
pub fn pgstat_is_kind_builtin(kind: PgStat_Kind) -> bool {
    kind >= PGSTAT_KIND_BUILTIN_MIN as uint32 && kind <= PGSTAT_KIND_BUILTIN_MAX as uint32
}

/// ```c
/// static inline bool
/// pgstat_is_kind_custom(PgStat_Kind kind)
/// {
///     return kind >= PGSTAT_KIND_CUSTOM_MIN && kind <= PGSTAT_KIND_CUSTOM_MAX;
/// }
/// ```
#[inline(always)]
pub fn pgstat_is_kind_custom(kind: PgStat_Kind) -> bool {
    kind >= PGSTAT_KIND_CUSTOM_MIN as uint32 && kind <= PGSTAT_KIND_CUSTOM_MAX as uint32
}
