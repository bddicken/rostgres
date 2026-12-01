//! Twins of the macros and inline functions in src/include/utils/jsonb.h.

use core::ffi::*;

use crate::*;

/* convenience macros for accessing the root container in a Jsonb datum */

/// `#define JB_ROOT_COUNT(jbp_) (*(uint32 *) VARDATA(jbp_) & JB_CMASK)`
///
/// JB_CMASK is an int; the `&` is computed in uint32.
#[inline(always)]
pub unsafe fn JB_ROOT_COUNT<T>(jbp_: *const T) -> uint32 {
    *(VARDATA(jbp_) as *mut uint32) & JB_CMASK as uint32
}

/// `#define JB_ROOT_IS_OBJECT(jbp_) ((*(uint32 *) VARDATA(jbp_) & JB_FOBJECT) != 0)`
#[inline(always)]
pub unsafe fn JB_ROOT_IS_OBJECT<T>(jbp_: *const T) -> bool {
    (*(VARDATA(jbp_) as *mut uint32) & JB_FOBJECT as uint32) != 0
}

/// `#define JB_ROOT_IS_ARRAY(jbp_) ((*(uint32 *) VARDATA(jbp_) & JB_FARRAY) != 0)`
#[inline(always)]
pub unsafe fn JB_ROOT_IS_ARRAY<T>(jbp_: *const T) -> bool {
    (*(VARDATA(jbp_) as *mut uint32) & JB_FARRAY as uint32) != 0
}

/* Convenience macros */

/// ```c
/// static inline Jsonb *
/// DatumGetJsonbP(Datum d)
/// {
///     return (Jsonb *) PG_DETOAST_DATUM(d);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetJsonbP(d: Datum) -> *mut Jsonb {
    PG_DETOAST_DATUM(d) as *mut Jsonb
}

/// `#define PG_GETARG_JSONB_P(x) DatumGetJsonbP(PG_GETARG_DATUM(x))`
#[inline(always)]
pub unsafe fn PG_GETARG_JSONB_P(fcinfo: FunctionCallInfo, x: usize) -> *mut Jsonb {
    DatumGetJsonbP(PG_GETARG_DATUM(fcinfo, x))
}

/// ```c
/// static inline Jsonb *
/// DatumGetJsonbPCopy(Datum d)
/// {
///     return (Jsonb *) PG_DETOAST_DATUM_COPY(d);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetJsonbPCopy(d: Datum) -> *mut Jsonb {
    PG_DETOAST_DATUM_COPY(d) as *mut Jsonb
}

/// `#define PG_GETARG_JSONB_P_COPY(x) DatumGetJsonbPCopy(PG_GETARG_DATUM(x))`
#[inline(always)]
pub unsafe fn PG_GETARG_JSONB_P_COPY(fcinfo: FunctionCallInfo, x: usize) -> *mut Jsonb {
    DatumGetJsonbPCopy(PG_GETARG_DATUM(fcinfo, x))
}

/// `#define JENTRY_HAS_OFF 0x80000000`
///
/// The literal does not fit an int, so in C it is an unsigned int.  Bindgen
/// gives it an i64.
pub const JENTRY_HAS_OFF: c_uint = 0x80000000;

/// `#define JBE_OFFLENFLD(je_) ((je_) & JENTRY_OFFLENMASK)`
///
/// Applied to a JEntry (uint32); JENTRY_OFFLENMASK is an int, so the `&` is
/// computed in uint32.
#[inline(always)]
pub fn JBE_OFFLENFLD(je_: JEntry) -> uint32 {
    je_ & JENTRY_OFFLENMASK as uint32
}

/// `#define JBE_HAS_OFF(je_) (((je_) & JENTRY_HAS_OFF) != 0)`
#[inline(always)]
pub fn JBE_HAS_OFF(je_: JEntry) -> bool {
    (je_ & JENTRY_HAS_OFF) != 0
}

/// `#define JBE_ISSTRING(je_) (((je_) & JENTRY_TYPEMASK) == JENTRY_ISSTRING)`
#[inline(always)]
pub fn JBE_ISSTRING(je_: JEntry) -> bool {
    (je_ & JENTRY_TYPEMASK as uint32) == JENTRY_ISSTRING as uint32
}

/// `#define JBE_ISNUMERIC(je_) (((je_) & JENTRY_TYPEMASK) == JENTRY_ISNUMERIC)`
#[inline(always)]
pub fn JBE_ISNUMERIC(je_: JEntry) -> bool {
    (je_ & JENTRY_TYPEMASK as uint32) == JENTRY_ISNUMERIC as uint32
}

/// `#define JBE_ISCONTAINER(je_) (((je_) & JENTRY_TYPEMASK) == JENTRY_ISCONTAINER)`
#[inline(always)]
pub fn JBE_ISCONTAINER(je_: JEntry) -> bool {
    (je_ & JENTRY_TYPEMASK as uint32) == JENTRY_ISCONTAINER as uint32
}

/// `#define JBE_ISNULL(je_) (((je_) & JENTRY_TYPEMASK) == JENTRY_ISNULL)`
#[inline(always)]
pub fn JBE_ISNULL(je_: JEntry) -> bool {
    (je_ & JENTRY_TYPEMASK as uint32) == JENTRY_ISNULL as uint32
}

/// `#define JBE_ISBOOL_TRUE(je_) (((je_) & JENTRY_TYPEMASK) == JENTRY_ISBOOL_TRUE)`
#[inline(always)]
pub fn JBE_ISBOOL_TRUE(je_: JEntry) -> bool {
    (je_ & JENTRY_TYPEMASK as uint32) == JENTRY_ISBOOL_TRUE as uint32
}

/// `#define JBE_ISBOOL_FALSE(je_) (((je_) & JENTRY_TYPEMASK) == JENTRY_ISBOOL_FALSE)`
#[inline(always)]
pub fn JBE_ISBOOL_FALSE(je_: JEntry) -> bool {
    (je_ & JENTRY_TYPEMASK as uint32) == JENTRY_ISBOOL_FALSE as uint32
}

/// ```c
/// #define JBE_ADVANCE_OFFSET(offset, je) \
///     do { \
///         JEntry  je_ = (je); \
///         if (JBE_HAS_OFF(je_)) \
///             (offset) = JBE_OFFLENFLD(je_); \
///         else \
///             (offset) += JBE_OFFLENFLD(je_); \
///     } while(0)
/// ```
///
/// `offset` is an lvalue in C, a pointer here.  Every caller's offset is a
/// uint32, so the `+=` wraps as unsigned arithmetic does in C.
#[inline(always)]
pub unsafe fn JBE_ADVANCE_OFFSET(offset: *mut uint32, je: JEntry) {
    let je_: JEntry = je;
    if JBE_HAS_OFF(je_) {
        *offset = JBE_OFFLENFLD(je_);
    } else {
        *offset = (*offset).wrapping_add(JBE_OFFLENFLD(je_));
    }
}

/// `#define JsonContainerSize(jc) ((jc)->header & JB_CMASK)`
///
/// header is a uint32 and JB_CMASK an int, so the result is a uint32.
#[inline(always)]
pub unsafe fn JsonContainerSize(jc: *const JsonbContainer) -> uint32 {
    (*jc).header & JB_CMASK as uint32
}

/// `#define JsonContainerIsScalar(jc) (((jc)->header & JB_FSCALAR) != 0)`
#[inline(always)]
pub unsafe fn JsonContainerIsScalar(jc: *const JsonbContainer) -> bool {
    ((*jc).header & JB_FSCALAR as uint32) != 0
}

/// `#define JsonContainerIsObject(jc) (((jc)->header & JB_FOBJECT) != 0)`
#[inline(always)]
pub unsafe fn JsonContainerIsObject(jc: *const JsonbContainer) -> bool {
    ((*jc).header & JB_FOBJECT as uint32) != 0
}

/// `#define JsonContainerIsArray(jc) (((jc)->header & JB_FARRAY) != 0)`
#[inline(always)]
pub unsafe fn JsonContainerIsArray(jc: *const JsonbContainer) -> bool {
    ((*jc).header & JB_FARRAY as uint32) != 0
}

/// ```c
/// #define IsAJsonbScalar(jsonbval)    (((jsonbval)->type >= jbvNull && \
///                                       (jsonbval)->type <= jbvBool) || \
///                                       (jsonbval)->type == jbvDatetime)
/// ```
///
/// The enum is unsigned, so the first comparison is always true; it is kept
/// as the C has it.
#[inline(always)]
#[allow(unused_comparisons, clippy::absurd_extreme_comparisons)]
pub unsafe fn IsAJsonbScalar(jsonbval: *const JsonbValue) -> bool {
    ((*jsonbval).type_ >= jbvNull && (*jsonbval).type_ <= jbvBool)
        || (*jsonbval).type_ == jbvDatetime
}

/// `#define JB_ROOT_IS_SCALAR(jbp_) ((*(uint32 *) VARDATA(jbp_) & JB_FSCALAR) != 0)`
#[inline(always)]
pub unsafe fn JB_ROOT_IS_SCALAR<T>(jbp_: *const T) -> bool {
    (*(VARDATA(jbp_) as *mut uint32) & JB_FSCALAR as uint32) != 0
}

/// ```c
/// static inline Datum
/// JsonbPGetDatum(const Jsonb *p)
/// {
///     return PointerGetDatum(p);
/// }
/// ```
#[inline(always)]
pub fn JsonbPGetDatum(p: *const Jsonb) -> Datum {
    PointerGetDatum(p)
}
