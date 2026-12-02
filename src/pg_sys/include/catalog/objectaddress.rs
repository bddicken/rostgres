//! Twins of the macros in src/include/catalog/objectaddress.h.

use crate::*;

/// The C macro assigns to the fields of `addr`, an lvalue; the twin takes
/// its address.
///
/// ```c
/// #define ObjectAddressSubSet(addr, class_id, object_id, object_sub_id) \
///     do { \
///         (addr).classId = (class_id); \
///         (addr).objectId = (object_id); \
///         (addr).objectSubId = (object_sub_id); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn ObjectAddressSubSet(
    addr: *mut ObjectAddress,
    class_id: Oid,
    object_id: Oid,
    object_sub_id: int32,
) {
    (*addr).classId = class_id;
    (*addr).objectId = object_id;
    (*addr).objectSubId = object_sub_id;
}

/// ```c
/// #define ObjectAddressSet(addr, class_id, object_id) \
///     ObjectAddressSubSet(addr, class_id, object_id, 0)
/// ```
#[inline(always)]
pub unsafe fn ObjectAddressSet(addr: *mut ObjectAddress, class_id: Oid, object_id: Oid) {
    ObjectAddressSubSet(addr, class_id, object_id, 0)
}
