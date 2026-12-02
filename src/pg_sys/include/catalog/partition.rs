//! Twins of the macros in src/include/catalog/partition.h.

use crate::*;

/// Seed for hash partitioning.
///
/// `#define HASH_PARTITION_SEED UINT64CONST(0x7A5B22367996DCFD)`
pub const HASH_PARTITION_SEED: uint64 = 0x7A5B22367996DCFD;
