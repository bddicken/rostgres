//! Twins of the macros in src/include/catalog/pg_opfamily.h.

use crate::*;

/// This does not account for non-core opfamilies that might accept boolean
///
/// ```c
/// #define IsBuiltinBooleanOpfamily(opfamily) \
///     ((opfamily) == BOOL_BTREE_FAM_OID || (opfamily) == BOOL_HASH_FAM_OID)
/// ```
///
/// The two OIDs are bare integers in pg_opfamily_d.h; the comparison with an
/// Oid converts them to Oid.
#[inline(always)]
pub fn IsBuiltinBooleanOpfamily(opfamily: Oid) -> bool {
    opfamily == BOOL_BTREE_FAM_OID as Oid || opfamily == BOOL_HASH_FAM_OID as Oid
}
