//! Twins of the inline functions in src/include/optimizer/geqo_gene.h.

use crate::*;

/// ```c
/// static inline bool
/// fitness_is_valid(Fitness fitness)
/// {
///     return fitness.disabled_nodes < INT_MAX || fitness.cost < DBL_MAX;
/// }
/// ```
#[inline(always)]
pub fn fitness_is_valid(fitness: Fitness) -> bool {
    fitness.disabled_nodes < libc::INT_MAX || fitness.cost < libc::DBL_MAX
}

/// ```c
/// static inline int
/// fitness_compare(Fitness fitness1, Fitness fitness2)
/// {
///     if (fitness1.disabled_nodes != fitness2.disabled_nodes)
///         return fitness1.disabled_nodes < fitness2.disabled_nodes ? -1 : 1;
///     if (fitness1.cost != fitness2.cost)
///         return fitness1.cost < fitness2.cost ? -1 : 1;
///     return 0;
/// }
/// ```
#[inline(always)]
pub fn fitness_compare(fitness1: Fitness, fitness2: Fitness) -> core::ffi::c_int {
    if fitness1.disabled_nodes != fitness2.disabled_nodes {
        return if fitness1.disabled_nodes < fitness2.disabled_nodes {
            -1
        } else {
            1
        };
    }
    if fitness1.cost != fitness2.cost {
        return if fitness1.cost < fitness2.cost { -1 } else { 1 };
    }
    0
}
