//! Twins of the macros in src/include/utils/acl.h.
//!
//! AclMode is a uint64 (nodes/parsenodes.h).  The privilege bits there
//! (`ACL_INSERT` is `(1<<0)`, ...), the `ACL_ALL_RIGHTS_*` masks, which are
//! ORs of them, `N_ACL_RIGHTS`, `ACL_NO_RIGHTS`, `ACL_ID_PUBLIC` and the
//! `ACL_MODECHG_*` codes are plain ints in C, as bindgen has them; callers
//! convert them where the C does.  The `ACL_*_CHR` characters are char
//! constants (C type int), which bindgen emits as u8 with the right value;
//! callers compare them with a char read as `as u8` or `as c_int`.  Only the
//! two constants below carry a cast and need typed twins.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// `#define ACLITEM_ALL_PRIV_BITS ((AclMode) 0xFFFFFFFF)`
///
/// An AclMode (uint64) of value 0x00000000FFFFFFFF.  Bindgen makes it an i64.
pub const ACLITEM_ALL_PRIV_BITS: AclMode = 0xFFFFFFFF as AclMode;

/// `#define ACLITEM_ALL_GOPTION_BITS ((AclMode) 0xFFFFFFFF << 32)`
///
/// The cast binds tighter than the shift, so the shift is done in AclMode
/// (uint64): 0xFFFFFFFF00000000.  Bindgen makes it the i64 -4294967296.
pub const ACLITEM_ALL_GOPTION_BITS: AclMode = (0xFFFFFFFF as AclMode) << 32;

/// `#define ACLITEM_GET_PRIVS(item) ((item).ai_privs & 0xFFFFFFFF)`
///
/// 0xFFFFFFFF is an unsigned int, converted to uint64 by the `&`; the result
/// is an AclMode.
#[inline(always)]
pub fn ACLITEM_GET_PRIVS(item: AclItem) -> AclMode {
    item.ai_privs & 0xFFFFFFFF_u32 as AclMode
}

/// `#define ACLITEM_GET_GOPTIONS(item) (((item).ai_privs >> 32) & 0xFFFFFFFF)`
#[inline(always)]
pub fn ACLITEM_GET_GOPTIONS(item: AclItem) -> AclMode {
    (item.ai_privs >> 32) & 0xFFFFFFFF_u32 as AclMode
}

/// `#define ACLITEM_GET_RIGHTS(item) ((item).ai_privs)`
#[inline(always)]
pub fn ACLITEM_GET_RIGHTS(item: AclItem) -> AclMode {
    item.ai_privs
}

/// `#define ACL_GRANT_OPTION_FOR(privs) (((AclMode) (privs) & 0xFFFFFFFF) << 32)`
///
/// The argument is cast to AclMode; the caller writes that cast as `as
/// AclMode` (an int argument is sign-extended, as the C cast does).  It is a
/// `const fn` so that the static `priv_map` tables of acl.c can use it.
#[inline(always)]
pub const fn ACL_GRANT_OPTION_FOR(privs: AclMode) -> AclMode {
    (privs & 0xFFFFFFFF_u32 as AclMode) << 32
}

/// `#define ACL_OPTION_TO_PRIVS(privs) (((AclMode) (privs) >> 32) & 0xFFFFFFFF)`
///
/// The argument is cast to AclMode; the caller writes that cast.
#[inline(always)]
pub fn ACL_OPTION_TO_PRIVS(privs: AclMode) -> AclMode {
    (privs >> 32) & 0xFFFFFFFF_u32 as AclMode
}

/// ```c
/// #define ACLITEM_SET_PRIVS(item,privs) \
///   ((item).ai_privs = ((item).ai_privs & ~((AclMode) 0xFFFFFFFF)) | \
///                      ((AclMode) (privs) & 0xFFFFFFFF))
/// ```
///
/// `item` is an lvalue, so the twin takes a pointer to it.  `privs` is cast
/// to AclMode; the caller writes that cast.
#[inline(always)]
pub unsafe fn ACLITEM_SET_PRIVS(item: *mut AclItem, privs: AclMode) {
    (*item).ai_privs =
        ((*item).ai_privs & !(0xFFFFFFFF as AclMode)) | (privs & 0xFFFFFFFF_u32 as AclMode);
}

/// ```c
/// #define ACLITEM_SET_GOPTIONS(item,goptions) \
///   ((item).ai_privs = ((item).ai_privs & ~(((AclMode) 0xFFFFFFFF) << 32)) | \
///                      (((AclMode) (goptions) & 0xFFFFFFFF) << 32))
/// ```
#[inline(always)]
pub unsafe fn ACLITEM_SET_GOPTIONS(item: *mut AclItem, goptions: AclMode) {
    (*item).ai_privs = ((*item).ai_privs & !((0xFFFFFFFF as AclMode) << 32))
        | ((goptions & 0xFFFFFFFF_u32 as AclMode) << 32);
}

/// `#define ACLITEM_SET_RIGHTS(item,rights) ((item).ai_privs = (AclMode) (rights))`
#[inline(always)]
pub unsafe fn ACLITEM_SET_RIGHTS(item: *mut AclItem, rights: AclMode) {
    (*item).ai_privs = rights;
}

/// ```c
/// #define ACLITEM_SET_PRIVS_GOPTIONS(item,privs,goptions) \
///   ((item).ai_privs = ((AclMode) (privs) & 0xFFFFFFFF) | \
///                      (((AclMode) (goptions) & 0xFFFFFFFF) << 32))
/// ```
#[inline(always)]
pub unsafe fn ACLITEM_SET_PRIVS_GOPTIONS(item: *mut AclItem, privs: AclMode, goptions: AclMode) {
    (*item).ai_privs =
        (privs & 0xFFFFFFFF_u32 as AclMode) | ((goptions & 0xFFFFFFFF_u32 as AclMode) << 32);
}

/// `#define ACL_NUM(ACL) (ARR_DIMS(ACL)[0])`
///
/// An int.  (Where the C assigns to it, it writes `ARR_DIMS(acl)[0]`.)
#[inline(always)]
pub unsafe fn ACL_NUM(ACL: *const Acl) -> c_int {
    *ARR_DIMS(ACL)
}

/// `#define ACL_DAT(ACL) ((AclItem *) ARR_DATA_PTR(ACL))`
#[inline(always)]
pub unsafe fn ACL_DAT(ACL: *const Acl) -> *mut AclItem {
    ARR_DATA_PTR(ACL) as *mut AclItem
}

/// `#define ACL_N_SIZE(N) (ARR_OVERHEAD_NONULLS(1) + ((N) * sizeof(AclItem)))`
///
/// Every use passes an int.  The multiplication by a size_t converts it to
/// size_t (sign-extended), and the sum is computed in size_t, wrapping.
#[inline(always)]
pub fn ACL_N_SIZE(N: c_int) -> Size {
    ARR_OVERHEAD_NONULLS(1).wrapping_add((N as usize).wrapping_mul(size_of::<AclItem>()))
}

/// `#define ACL_SIZE(ACL) ARR_SIZE(ACL)`
#[inline(always)]
pub unsafe fn ACL_SIZE(ACL: *const Acl) -> Size {
    ARR_SIZE(ACL)
}

/* fmgr macros for these types */

/// `#define DatumGetAclItemP(X) ((AclItem *) DatumGetPointer(X))`
#[inline(always)]
pub fn DatumGetAclItemP(X: Datum) -> *mut AclItem {
    DatumGetPointer(X) as *mut AclItem
}

/// `#define PG_GETARG_ACLITEM_P(n) DatumGetAclItemP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_ACLITEM_P(fcinfo: FunctionCallInfo, n: usize) -> *mut AclItem {
    DatumGetAclItemP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define DatumGetAclP(X) ((Acl *) PG_DETOAST_DATUM(X))`
#[inline(always)]
pub unsafe fn DatumGetAclP(X: Datum) -> *mut Acl {
    PG_DETOAST_DATUM(X) as *mut Acl
}

/// `#define DatumGetAclPCopy(X) ((Acl *) PG_DETOAST_DATUM_COPY(X))`
#[inline(always)]
pub unsafe fn DatumGetAclPCopy(X: Datum) -> *mut Acl {
    PG_DETOAST_DATUM_COPY(X) as *mut Acl
}

/// `#define PG_GETARG_ACL_P(n) DatumGetAclP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_ACL_P(fcinfo: FunctionCallInfo, n: usize) -> *mut Acl {
    DatumGetAclP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_ACL_P_COPY(n) DatumGetAclPCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_ACL_P_COPY(fcinfo: FunctionCallInfo, n: usize) -> *mut Acl {
    DatumGetAclPCopy(PG_GETARG_DATUM(fcinfo, n))
}

/* PG_RETURN_ACLITEM_P(x) and PG_RETURN_ACL_P(x) are PG_RETURN_POINTER(x):
 * written `return PointerGetDatum(x)` (RULES.md section 4). */
