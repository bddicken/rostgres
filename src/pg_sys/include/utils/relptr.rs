//! Twins of the macros and inline functions in src/include/utils/relptr.h.
//!
//! `relptr(type)` declares a union of a `type *` (`relptr_type`, there only
//! for the type checks of the macros) and a `Size` (`relptr_off`), which is
//! all that is ever stored: the offset from a base address plus one, so that
//! 0 means NULL.  Bindgen turns each `relptr_declare(type, relptrtype)` into
//! a union of that name; each one the bindings contain is listed below with
//! `impl_relptr!`, which makes it a `Relptr`.
//!
//! The macros' type checks (`StaticAssertVariableIsOfTypeMacro`, and the
//! `typeof` casts under HAVE_TYPEOF) have no effect on the code.  The twins
//! follow the `#else` branches, which work with `void *`: `relptr_access`
//! returns a pointer of whatever type the caller assigns it to, and
//! `relptr_store` takes a pointer of any type.  A file that defines the
//! struct a relative pointer points to (freepage.c's `FreePageBtree`) can
//! then use its own definition, as RULES.md, section 4, requires.

use core::ffi::*;

use crate::*;

/// A union declared with `relptr(type)`: one whose stored value is
/// `relptr_off`.
///
/// # Safety
///
/// The implementing type is a `#[repr(C)]` union with a `relptr_off: Size`
/// field; `impl_relptr!` is the only implementation.
pub unsafe trait Relptr: Copy {
    /// `(rp).relptr_off`
    fn relptr_off(self) -> Size;
    /// `&(rp).relptr_off`
    ///
    /// # Safety
    ///
    /// `rp` points to a relative pointer.
    unsafe fn relptr_off_ptr(rp: *mut Self) -> *mut Size;
}

macro_rules! impl_relptr {
    ($($t:ident),* $(,)?) => {
        $(
            unsafe impl Relptr for $t {
                #[inline(always)]
                fn relptr_off(self) -> Size {
                    unsafe { self.relptr_off }
                }
                #[inline(always)]
                unsafe fn relptr_off_ptr(rp: *mut Self) -> *mut Size {
                    unsafe { &raw mut (*rp).relptr_off }
                }
            }
        )*
    };
}

/* src/include/utils/freepage.h */
impl_relptr!(
    RelptrFreePageBtree,
    RelptrFreePageManager,
    RelptrFreePageSpanLeader,
);

/// ```c
/// #define relptr_access(base, rp) \
///     (StaticAssertVariableIsOfTypeMacro(base, char *), \
///      (void *) ((rp).relptr_off == 0 ? NULL : (base) + (rp).relptr_off - 1))
/// ```
///
/// The address is computed as the C computes it, `(base + off) - 1`, with
/// wrapping pointer arithmetic (`base` may be NULL for backend-private
/// memory).
#[inline(always)]
pub fn relptr_access<R: Relptr, T>(base: *mut c_char, rp: R) -> *mut T {
    if rp.relptr_off() == 0 {
        core::ptr::null_mut()
    } else {
        base.wrapping_add(rp.relptr_off())
            .wrapping_sub(1)
            .cast::<T>()
    }
}

/// `#define relptr_is_null(rp) ((rp).relptr_off == 0)`
#[inline(always)]
pub fn relptr_is_null<R: Relptr>(rp: R) -> bool {
    rp.relptr_off() == 0
}

/// `#define relptr_offset(rp) ((rp).relptr_off - 1)`
///
/// Computed in `Size`: wraps to SIZE_MAX for a NULL relative pointer.
#[inline(always)]
pub fn relptr_offset<R: Relptr>(rp: R) -> Size {
    rp.relptr_off().wrapping_sub(1)
}

/// ```c
/// static inline Size
/// relptr_store_eval(char *base, char *val)
/// ```
#[inline(always)]
pub unsafe fn relptr_store_eval(base: *mut c_char, val: *mut c_char) -> Size {
    if val.is_null() {
        0
    } else {
        Assert!(val >= base);
        /* val - base is a ptrdiff_t; the sum is converted to Size */
        (val.addr().wrapping_sub(base.addr()) as isize).wrapping_add(1) as Size
    }
}

/// ```c
/// #define relptr_store(base, rp, val) \
///     (StaticAssertVariableIsOfTypeMacro(base, char *), \
///      (rp).relptr_off = relptr_store_eval((base), (char *) (val)))
/// ```
///
/// `rp` is the lvalue, passed by address.
#[inline(always)]
pub unsafe fn relptr_store<R: Relptr, T>(base: *mut c_char, rp: *mut R, val: *mut T) {
    unsafe { *R::relptr_off_ptr(rp) = relptr_store_eval(base, val.cast::<c_char>()) };
}

/// `#define relptr_copy(rp1, rp2) ((rp1).relptr_off = (rp2).relptr_off)`
///
/// `rp1` is the lvalue, passed by address.
#[inline(always)]
pub unsafe fn relptr_copy<R: Relptr>(rp1: *mut R, rp2: R) {
    unsafe { *R::relptr_off_ptr(rp1) = rp2.relptr_off() };
}
