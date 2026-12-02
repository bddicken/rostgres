//! Twins of the static inline functions in src/include/utils/partcache.h.

use core::ffi::*;

use crate::*;

/*
 * PartitionKey inquiry functions
 */

/// ```c
/// static inline int
/// get_partition_strategy(PartitionKey key)
/// {
///     return key->strategy;
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_strategy(key: PartitionKey) -> c_int {
    (*key).strategy as c_int
}

/// ```c
/// static inline int
/// get_partition_natts(PartitionKey key)
/// {
///     return key->partnatts;
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_natts(key: PartitionKey) -> c_int {
    (*key).partnatts as c_int
}

/// ```c
/// static inline List *
/// get_partition_exprs(PartitionKey key)
/// {
///     return key->partexprs;
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_exprs(key: PartitionKey) -> *mut List {
    (*key).partexprs
}

/*
 * PartitionKey inquiry functions - one column
 */

/// ```c
/// static inline int16
/// get_partition_col_attnum(PartitionKey key, int col)
/// {
///     return key->partattrs[col];
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_col_attnum(key: PartitionKey, col: c_int) -> int16 {
    *(*key).partattrs.offset(col as isize)
}

/// ```c
/// static inline Oid
/// get_partition_col_typid(PartitionKey key, int col)
/// {
///     return key->parttypid[col];
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_col_typid(key: PartitionKey, col: c_int) -> Oid {
    *(*key).parttypid.offset(col as isize)
}

/// ```c
/// static inline int32
/// get_partition_col_typmod(PartitionKey key, int col)
/// {
///     return key->parttypmod[col];
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_col_typmod(key: PartitionKey, col: c_int) -> int32 {
    *(*key).parttypmod.offset(col as isize)
}

/// ```c
/// static inline Oid
/// get_partition_col_collation(PartitionKey key, int col)
/// {
///     return key->partcollation[col];
/// }
/// ```
#[inline(always)]
pub unsafe fn get_partition_col_collation(key: PartitionKey, col: c_int) -> Oid {
    *(*key).partcollation.offset(col as isize)
}
