//! Twins of the macros in src/include/lib/pairingheap.h.

use crate::pairingheap;

/// Resets the heap to be empty.
///
/// `#define pairingheap_reset(h) ((h)->ph_root = NULL)`
#[inline(always)]
pub unsafe fn pairingheap_reset(h: *mut pairingheap) {
    (*h).ph_root = core::ptr::null_mut();
}

/// Is the heap empty?
///
/// `#define pairingheap_is_empty(h) ((h)->ph_root == NULL)`
#[inline(always)]
pub unsafe fn pairingheap_is_empty(h: *const pairingheap) -> bool {
    (*h).ph_root.is_null()
}

/// Is there exactly one node in the heap?
///
/// ```c
/// #define pairingheap_is_singular(h) \
///     ((h)->ph_root && (h)->ph_root->first_child == NULL)
/// ```
#[inline(always)]
pub unsafe fn pairingheap_is_singular(h: *const pairingheap) -> bool {
    !(*h).ph_root.is_null() && (*(*h).ph_root).first_child.is_null()
}

/// Given a pointer to a pairingheap_node, return a pointer to the struct
/// that contains it.
///
/// ```c
/// #define pairingheap_container(type, membername, ptr) \
///     (StaticAssertVariableIsOfTypeMacro(ptr, pairingheap_node *), \
///      StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, pairingheap_node),  \
///      ((type *) ((char *) (ptr) - offsetof(type, membername))))
/// ```
///
/// The two static assertions are the type annotations of the bindings.
#[macro_export]
macro_rules! pairingheap_container {
    ($type:ty, $membername:ident, $ptr:expr) => {{
        let __ptr: *mut $crate::pairingheap_node = $ptr;
        let __container: *mut $type = (__ptr as *mut ::core::ffi::c_char)
            .sub(::core::mem::offset_of!($type, $membername))
            as *mut $type;
        let _: *mut $crate::pairingheap_node = &raw mut (*__container).$membername;
        __container
    }};
}

/// Like pairingheap_container, but used when the pointer is 'const ptr'
///
/// ```c
/// #define pairingheap_const_container(type, membername, ptr) \
///     (StaticAssertVariableIsOfTypeMacro(ptr, const pairingheap_node *), \
///      StaticAssertVariableIsOfTypeMacro(((type *) NULL)->membername, pairingheap_node),  \
///      ((const type *) ((const char *) (ptr) - offsetof(type, membername))))
/// ```
#[macro_export]
macro_rules! pairingheap_const_container {
    ($type:ty, $membername:ident, $ptr:expr) => {{
        let __ptr: *const $crate::pairingheap_node = $ptr;
        let __container: *const $type = (__ptr as *const ::core::ffi::c_char)
            .sub(::core::mem::offset_of!($type, $membername))
            as *const $type;
        let _: *const $crate::pairingheap_node = &raw const (*__container).$membername;
        __container
    }};
}
