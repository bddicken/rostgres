//! Twins of the macros in src/include/access/brin.h.

use core::ffi::*;

use crate::*;

/// ```c
/// #define BrinGetPagesPerRange(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_INDEX && \
///                  relation->rd_rel->relam == BRIN_AM_OID), \
///      (relation)->rd_options ? \
///      ((BrinOptions *) (relation)->rd_options)->pagesPerRange : \
///       BRIN_DEFAULT_PAGES_PER_RANGE)
/// ```
///
/// The arms are a BlockNumber and an int: the result is a BlockNumber.
#[inline(always)]
pub unsafe fn BrinGetPagesPerRange(relation: Relation) -> BlockNumber {
    crate::Assert!(
        (*(*relation).rd_rel).relkind == RELKIND_INDEX as c_char
            && (*(*relation).rd_rel).relam == BRIN_AM_OID as Oid
    );
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut BrinOptions)).pagesPerRange
    } else {
        BRIN_DEFAULT_PAGES_PER_RANGE as BlockNumber
    }
}

/// ```c
/// #define BrinGetAutoSummarize(relation) \
///     (AssertMacro(relation->rd_rel->relkind == RELKIND_INDEX && \
///                  relation->rd_rel->relam == BRIN_AM_OID), \
///      (relation)->rd_options ? \
///      ((BrinOptions *) (relation)->rd_options)->autosummarize : \
///       false)
/// ```
///
/// The conditional mixes a bool and `false` (an int): its type is int, 0 or 1,
/// which every caller stores in a bool.
#[inline(always)]
pub unsafe fn BrinGetAutoSummarize(relation: Relation) -> bool {
    Assert!(
        (*(*relation).rd_rel).relkind == RELKIND_INDEX as c_char
            && (*(*relation).rd_rel).relam == BRIN_AM_OID as Oid
    );
    if !(*relation).rd_options.is_null() {
        (*((*relation).rd_options as *mut BrinOptions)).autosummarize
    } else {
        false
    }
}
