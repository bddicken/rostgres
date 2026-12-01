//! Twins of the inline functions and macros in src/include/access/tupdesc.h.

use core::ffi::*;
use core::mem::{offset_of, size_of};

use crate::*;

/// Calculates the base address of the Form_pg_attribute at the end of the
/// TupleDescData struct.
///
/// ```c
/// #define TupleDescAttrAddress(desc) \
///     (Form_pg_attribute) ((char *) (desc) + \
///      (offsetof(struct TupleDescData, compact_attrs) + \
///      (desc)->natts * sizeof(CompactAttribute)))
/// ```
///
/// natts is an int; it is converted to size_t for the multiplication, and
/// the offset is computed in size_t.
#[inline(always)]
pub unsafe fn TupleDescAttrAddress(desc: TupleDesc) -> Form_pg_attribute {
    (desc as *mut c_char).wrapping_add(
        offset_of!(TupleDescData, compact_attrs)
            .wrapping_add(((*desc).natts as usize).wrapping_mul(size_of::<CompactAttribute>())),
    ) as Form_pg_attribute
}

/// Accessor for the i'th FormData_pg_attribute element of tupdesc.
///
/// ```c
/// static inline FormData_pg_attribute *
/// TupleDescAttr(TupleDesc tupdesc, int i)
/// {
///     FormData_pg_attribute *attrs = TupleDescAttrAddress(tupdesc);
///
///     Assert(i >= 0 && i < tupdesc->natts);
///
///     return &attrs[i];
/// }
/// ```
#[inline(always)]
pub unsafe fn TupleDescAttr(tupdesc: TupleDesc, i: c_int) -> *mut FormData_pg_attribute {
    let attrs: *mut FormData_pg_attribute = TupleDescAttrAddress(tupdesc);

    Assert!(i >= 0 && i < (*tupdesc).natts);

    attrs.offset(i as isize)
}
