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

/// Accessor for the i'th CompactAttribute element of tupdesc.
///
/// ```c
/// static inline CompactAttribute *
/// TupleDescCompactAttr(TupleDesc tupdesc, int i)
/// {
///     CompactAttribute *cattr = &tupdesc->compact_attrs[i];
///
/// #ifdef USE_ASSERT_CHECKING
///
///     /* Check that the CompactAttribute is correctly populated */
///     verify_compact_attribute(tupdesc, i);
/// #endif
///
///     return cattr;
/// }
/// ```
#[inline(always)]
pub unsafe fn TupleDescCompactAttr(tupdesc: TupleDesc, i: c_int) -> *mut CompactAttribute {
    let cattr: *mut CompactAttribute = (&raw mut (*tupdesc).compact_attrs)
        .cast::<CompactAttribute>()
        .offset(i as isize);

    /* a cfg, not `if ASSERT_CHECKING`: the header declares the function only then */
    #[cfg(USE_ASSERT_CHECKING)]
    {
        /* Check that the CompactAttribute is correctly populated */
        verify_compact_attribute(tupdesc, i);
    }

    cattr
}

/// ```c
/// #define ReleaseTupleDesc(tupdesc) \
///     do { \
///         if ((tupdesc)->tdrefcount >= 0) \
///             DecrTupleDescRefCount(tupdesc); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn ReleaseTupleDesc(tupdesc: TupleDesc) {
    if (*tupdesc).tdrefcount >= 0 {
        DecrTupleDescRefCount(tupdesc);
    }
}

/// ```c
/// #define PinTupleDesc(tupdesc) \
///     do { \
///         if ((tupdesc)->tdrefcount >= 0) \
///             IncrTupleDescRefCount(tupdesc); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn PinTupleDesc(tupdesc: TupleDesc) {
    if (*tupdesc).tdrefcount >= 0 {
        IncrTupleDescRefCount(tupdesc);
    }
}

/// ```c
/// #define TupleDescSize(src) \
///     (offsetof(struct TupleDescData, compact_attrs) + \
///      (src)->natts * sizeof(CompactAttribute) + \
///      (src)->natts * sizeof(FormData_pg_attribute))
/// ```
///
/// natts is an int, converted to size_t for each multiplication; the sum is
/// a size_t.
#[inline(always)]
pub unsafe fn TupleDescSize(src: TupleDesc) -> Size {
    offset_of!(TupleDescData, compact_attrs)
        .wrapping_add(((*src).natts as usize).wrapping_mul(size_of::<CompactAttribute>()))
        .wrapping_add(((*src).natts as usize).wrapping_mul(size_of::<FormData_pg_attribute>()))
}
