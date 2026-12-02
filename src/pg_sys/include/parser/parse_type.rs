//! Twins of the macros in src/include/parser/parse_type.h.

use crate::*;

/// `#define ISCOMPLEX(typeid) (typeOrDomainTypeRelid(typeid) != InvalidOid)`
#[inline(always)]
pub unsafe fn ISCOMPLEX(typeid: Oid) -> bool {
    typeOrDomainTypeRelid(typeid) != InvalidOid
}
