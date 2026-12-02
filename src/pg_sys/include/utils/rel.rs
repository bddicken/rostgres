//! Twins of the macros in src/include/utils/rel.h.

use core::ffi::*;

use crate::*;

/// RelationIsValid
///      True iff relation descriptor is valid.
///
/// `#define RelationIsValid(relation) ((relation) != NULL)`
#[inline(always)]
pub fn RelationIsValid(relation: Relation) -> bool {
    !relation.is_null()
}

/// RelationGetRelid
///      Returns the OID of the relation
///
/// `#define RelationGetRelid(relation) ((relation)->rd_id)`
#[inline(always)]
pub unsafe fn RelationGetRelid(relation: Relation) -> Oid {
    (*relation).rd_id
}

/// RelationGetDescr
///      Returns tuple descriptor for a relation.
///
/// `#define RelationGetDescr(relation) ((relation)->rd_att)`
#[inline(always)]
pub unsafe fn RelationGetDescr(relation: Relation) -> TupleDesc {
    (*relation).rd_att
}

/// RelationGetRelationName
///      Returns the rel's name.
///
/// Note that the name is only unique within the containing namespace.
///
/// ```c
/// #define RelationGetRelationName(relation) \
///     (NameStr((relation)->rd_rel->relname))
/// ```
#[inline(always)]
pub unsafe fn RelationGetRelationName(relation: Relation) -> *mut c_char {
    NameStr(&raw const (*(*relation).rd_rel).relname)
}

/// RelationGetNamespace
///      Returns the rel's namespace OID.
///
/// ```c
/// #define RelationGetNamespace(relation) \
///     ((relation)->rd_rel->relnamespace)
/// ```
#[inline(always)]
pub unsafe fn RelationGetNamespace(relation: Relation) -> Oid {
    (*(*relation).rd_rel).relnamespace
}

/// RelationIsPermanent
///      True if relation is permanent.
///
/// ```c
/// #define RelationIsPermanent(relation) \
///     ((relation)->rd_rel->relpersistence == RELPERSISTENCE_PERMANENT)
/// ```
///
/// relpersistence is a char and RELPERSISTENCE_PERMANENT an ASCII character
/// constant, so comparing as char gives the C's answer.
#[inline(always)]
pub unsafe fn RelationIsPermanent(relation: Relation) -> bool {
    (*(*relation).rd_rel).relpersistence == RELPERSISTENCE_PERMANENT as c_char
}

/// RelationGetForm
///      Returns pg_class tuple for a relation.
///
/// `#define RelationGetForm(relation) ((relation)->rd_rel)`
#[inline(always)]
pub unsafe fn RelationGetForm(relation: Relation) -> Form_pg_class {
    (*relation).rd_rel
}

/// RelationGetNumberOfAttributes
///      Returns the total number of attributes in a relation.
///
/// `#define RelationGetNumberOfAttributes(relation) ((relation)->rd_rel->relnatts)`
///
/// relnatts is an int16, the type of the C expression.
#[inline(always)]
pub unsafe fn RelationGetNumberOfAttributes(relation: Relation) -> int16 {
    (*(*relation).rd_rel).relnatts
}

/// IndexRelationGetNumberOfKeyAttributes
///      Returns the number of key attributes in an index.
///
/// ```c
/// #define IndexRelationGetNumberOfKeyAttributes(relation) \
///         ((relation)->rd_index->indnkeyatts)
/// ```
///
/// indnkeyatts is an int16, the type of the C expression.
#[inline(always)]
pub unsafe fn IndexRelationGetNumberOfKeyAttributes(relation: Relation) -> int16 {
    (*(*relation).rd_index).indnkeyatts
}
