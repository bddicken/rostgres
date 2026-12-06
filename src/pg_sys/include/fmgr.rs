//! Twins of the macros in src/include/fmgr.h.
//!
//! The C macros refer to a variable named `fcinfo` implicitly.  Rust macros
//! cannot see the caller's locals, so the twins take `fcinfo` as their first
//! argument: `PG_GETARG_BOOL(0)` becomes `PG_GETARG_BOOL(fcinfo, 0)`.
//!
//! The PG_RETURN_xxx() macros have no twins except PG_RETURN_NULL.  Write
//! `return BoolGetDatum(x);` and so on.

use core::ffi::*;

use crate::*;

/// Convenience macro for setting the fn_expr field
///
/// ```c
/// #define fmgr_info_set_expr(expr, finfo) \
///     ((finfo)->fn_expr = (expr))
/// ```
///
/// fn_expr is an fmNodePtr, which is `struct Node *`.  The value is that of the C
/// assignment expression.
#[inline(always)]
pub unsafe fn fmgr_info_set_expr(expr: *mut Node, finfo: *mut FmgrInfo) -> *mut Node {
    (*finfo).fn_expr = expr;
    (*finfo).fn_expr
}

/// `#define PG_GET_COLLATION() (fcinfo->fncollation)`
#[inline(always)]
pub unsafe fn PG_GET_COLLATION(fcinfo: FunctionCallInfo) -> Oid {
    (*fcinfo).fncollation
}

/// `#define PG_NARGS() (fcinfo->nargs)`
#[inline(always)]
pub unsafe fn PG_NARGS(fcinfo: FunctionCallInfo) -> i16 {
    (*fcinfo).nargs
}

/// Address of `fcinfo->args[n]`.
///
/// Goes through a raw pointer to the flexible array member so the result
/// keeps the provenance of the whole allocation.
#[inline(always)]
unsafe fn arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/// `#define PG_ARGISNULL(n) (fcinfo->args[n].isnull)`
///
/// If function is not marked "proisstrict" in pg_proc, it must check for
/// null arguments using this macro.
#[inline(always)]
pub unsafe fn PG_ARGISNULL(fcinfo: FunctionCallInfo, n: usize) -> bool {
    (*arg(fcinfo, n)).isnull
}

/// `#define PG_GETARG_DATUM(n) (fcinfo->args[n].value)`
#[inline(always)]
pub unsafe fn PG_GETARG_DATUM(fcinfo: FunctionCallInfo, n: usize) -> Datum {
    (*arg(fcinfo, n)).value
}

/// `#define PG_GETARG_INT16(n) DatumGetInt16(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_INT16(fcinfo: FunctionCallInfo, n: usize) -> int16 {
    DatumGetInt16(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_INT32(n) DatumGetInt32(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_INT32(fcinfo: FunctionCallInfo, n: usize) -> int32 {
    DatumGetInt32(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_UINT32(n) DatumGetUInt32(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_UINT32(fcinfo: FunctionCallInfo, n: usize) -> uint32 {
    DatumGetUInt32(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_UINT16(n) DatumGetUInt16(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_UINT16(fcinfo: FunctionCallInfo, n: usize) -> uint16 {
    DatumGetUInt16(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_BOOL(n) DatumGetBool(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_BOOL(fcinfo: FunctionCallInfo, n: usize) -> bool {
    DatumGetBool(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_CHAR(n) DatumGetChar(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_CHAR(fcinfo: FunctionCallInfo, n: usize) -> c_char {
    DatumGetChar(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_OID(n) DatumGetObjectId(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_OID(fcinfo: FunctionCallInfo, n: usize) -> Oid {
    DatumGetObjectId(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_POINTER(n) DatumGetPointer(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_POINTER(fcinfo: FunctionCallInfo, n: usize) -> Pointer {
    DatumGetPointer(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_CSTRING(n) DatumGetCString(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_CSTRING(fcinfo: FunctionCallInfo, n: usize) -> *mut c_char {
    DatumGetCString(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_NAME(n) DatumGetName(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_NAME(fcinfo: FunctionCallInfo, n: usize) -> Name {
    DatumGetName(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_FLOAT4(n) DatumGetFloat4(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_FLOAT4(fcinfo: FunctionCallInfo, n: usize) -> float4 {
    DatumGetFloat4(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_FLOAT8(n) DatumGetFloat8(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_FLOAT8(fcinfo: FunctionCallInfo, n: usize) -> float8 {
    DatumGetFloat8(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_INT64(n) DatumGetInt64(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_INT64(fcinfo: FunctionCallInfo, n: usize) -> int64 {
    DatumGetInt64(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// #define PG_DETOAST_DATUM(datum) \
///     pg_detoast_datum((varlena *) DatumGetPointer(datum))
/// ```
#[inline(always)]
pub unsafe fn PG_DETOAST_DATUM(datum: Datum) -> *mut varlena {
    pg_detoast_datum(DatumGetPointer(datum) as *mut varlena)
}

/// `#define PG_GETARG_VARLENA_P(n) PG_DETOAST_DATUM(PG_GETARG_DATUM(n))`
///
/// use this if you want the input datum de-toasted
#[inline(always)]
pub unsafe fn PG_GETARG_VARLENA_P(fcinfo: FunctionCallInfo, n: usize) -> *mut varlena {
    PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_VARLENA_PP(n) PG_DETOAST_DATUM_PACKED(PG_GETARG_DATUM(n))`
///
/// use this if you want the input datum de-toasted, and can handle a
/// short-header input
#[inline(always)]
pub unsafe fn PG_GETARG_VARLENA_PP(fcinfo: FunctionCallInfo, n: usize) -> *mut varlena {
    PG_DETOAST_DATUM_PACKED(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_OID8(n) DatumGetObjectId8(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_OID8(fcinfo: FunctionCallInfo, n: usize) -> Oid8 {
    DatumGetObjectId8(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_TRANSACTIONID(n) DatumGetTransactionId(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TRANSACTIONID(fcinfo: FunctionCallInfo, n: usize) -> TransactionId {
    DatumGetTransactionId(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// #define PG_DETOAST_DATUM_COPY(datum) \
///     pg_detoast_datum_copy((varlena *) DatumGetPointer(datum))
/// ```
#[inline(always)]
pub unsafe fn PG_DETOAST_DATUM_COPY(datum: Datum) -> *mut varlena {
    pg_detoast_datum_copy(DatumGetPointer(datum) as *mut varlena)
}

/// `#define PG_DETOAST_DATUM_PACKED(datum)`
#[inline(always)]
pub unsafe fn PG_DETOAST_DATUM_PACKED(datum: Datum) -> *mut varlena {
    pg_detoast_datum_packed(DatumGetPointer(datum) as *mut varlena)
}

/// ```c
/// #define PG_DETOAST_DATUM_SLICE(datum,f,c) \
///     pg_detoast_datum_slice((varlena *) DatumGetPointer(datum), \
///     (int32) (f), (int32) (c))
/// ```
///
/// The twin takes `f` and `c` as int32; the caller writes the `(int32)`
/// conversion where its operands have another type.
#[inline(always)]
pub unsafe fn PG_DETOAST_DATUM_SLICE(datum: Datum, f: int32, c: int32) -> *mut varlena {
    pg_detoast_datum_slice(DatumGetPointer(datum) as *mut varlena, f, c)
}

/// `#define DatumGetByteaPCopy(X) ((bytea *) PG_DETOAST_DATUM_COPY(X))`
#[inline(always)]
pub unsafe fn DatumGetByteaPCopy(X: Datum) -> *mut bytea {
    PG_DETOAST_DATUM_COPY(X) as *mut bytea
}

/// `#define DatumGetByteaPSlice(X,m,n) ((bytea *) PG_DETOAST_DATUM_SLICE(X,m,n))`
#[inline(always)]
pub unsafe fn DatumGetByteaPSlice(X: Datum, m: int32, n: int32) -> *mut bytea {
    PG_DETOAST_DATUM_SLICE(X, m, n) as *mut bytea
}

/// `#define PG_GETARG_BYTEA_P_COPY(n) DatumGetByteaPCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_BYTEA_P_COPY(fcinfo: FunctionCallInfo, n: usize) -> *mut bytea {
    DatumGetByteaPCopy(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define DatumGetByteaP(X) ((bytea *) PG_DETOAST_DATUM(X))`
#[inline(always)]
pub unsafe fn DatumGetByteaP(X: Datum) -> *mut bytea {
    PG_DETOAST_DATUM(X) as *mut bytea
}

/// `#define PG_GETARG_BYTEA_P(n) DatumGetByteaP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_BYTEA_P(fcinfo: FunctionCallInfo, n: usize) -> *mut bytea {
    DatumGetByteaP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define DatumGetByteaPP(X) ((bytea *) PG_DETOAST_DATUM_PACKED(X))`
#[inline(always)]
pub unsafe fn DatumGetByteaPP(X: Datum) -> *mut bytea {
    PG_DETOAST_DATUM_PACKED(X)
}

/// `#define DatumGetTextPP(X) ((text *) PG_DETOAST_DATUM_PACKED(X))`
#[inline(always)]
pub unsafe fn DatumGetTextPP(X: Datum) -> *mut text {
    PG_DETOAST_DATUM_PACKED(X)
}

/// `#define PG_GETARG_BYTEA_PP(n) DatumGetByteaPP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_BYTEA_PP(fcinfo: FunctionCallInfo, n: usize) -> *mut bytea {
    DatumGetByteaPP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_TEXT_PP(n) DatumGetTextPP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TEXT_PP(fcinfo: FunctionCallInfo, n: usize) -> *mut text {
    DatumGetTextPP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define DatumGetBpCharPP(X) ((BpChar *) PG_DETOAST_DATUM_PACKED(X))`
#[inline(always)]
pub unsafe fn DatumGetBpCharPP(X: Datum) -> *mut BpChar {
    PG_DETOAST_DATUM_PACKED(X)
}

/// `#define DatumGetVarCharPP(X) ((VarChar *) PG_DETOAST_DATUM_PACKED(X))`
#[inline(always)]
pub unsafe fn DatumGetVarCharPP(X: Datum) -> *mut VarChar {
    PG_DETOAST_DATUM_PACKED(X)
}

/// `#define PG_GETARG_BPCHAR_PP(n) DatumGetBpCharPP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_BPCHAR_PP(fcinfo: FunctionCallInfo, n: usize) -> *mut BpChar {
    DatumGetBpCharPP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_VARCHAR_PP(n) DatumGetVarCharPP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_VARCHAR_PP(fcinfo: FunctionCallInfo, n: usize) -> *mut VarChar {
    DatumGetVarCharPP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_HEAPTUPLEHEADER(n) DatumGetHeapTupleHeader(PG_GETARG_DATUM(n))`
///
/// DatumGetHeapTupleHeader is a function (heaptuple.c), declared in fmgr.h.
#[inline(always)]
pub unsafe fn PG_GETARG_HEAPTUPLEHEADER(
    fcinfo: FunctionCallInfo,
    n: usize,
) -> *mut HeapTupleHeaderData {
    DatumGetHeapTupleHeader(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define DatumGetTextP(X) ((text *) PG_DETOAST_DATUM(X))`
#[inline(always)]
pub unsafe fn DatumGetTextP(X: Datum) -> *mut text {
    PG_DETOAST_DATUM(X) as *mut text
}

/// `#define PG_GETARG_TEXT_P(n) DatumGetTextP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TEXT_P(fcinfo: FunctionCallInfo, n: usize) -> *mut text {
    DatumGetTextP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define DatumGetTextPCopy(X) ((text *) PG_DETOAST_DATUM_COPY(X))`
#[inline(always)]
pub unsafe fn DatumGetTextPCopy(X: Datum) -> *mut text {
    PG_DETOAST_DATUM_COPY(X) as *mut text
}

/// `#define DatumGetTextPSlice(X,m,n) ((text *) PG_DETOAST_DATUM_SLICE(X,m,n))`
#[inline(always)]
pub unsafe fn DatumGetTextPSlice(X: Datum, m: int32, n: int32) -> *mut text {
    PG_DETOAST_DATUM_SLICE(X, m, n) as *mut text
}

/// `#define PG_GETARG_TEXT_P_COPY(n) DatumGetTextPCopy(PG_GETARG_DATUM(n))`
///
/// And we also offer variants that return an OK-to-write copy
#[inline(always)]
pub unsafe fn PG_GETARG_TEXT_P_COPY(fcinfo: FunctionCallInfo, n: usize) -> *mut text {
    DatumGetTextPCopy(PG_GETARG_DATUM(fcinfo, n))
}

/// Support for cleaning up detoasted copies of inputs.  This must only
/// be used for pass-by-ref datatypes, and normally would only be used
/// for toastable types.  If the given pointer is different from the
/// original argument, assume it's a palloc'd detoasted copy, and pfree it.
/// NOTE: most functions on toastable types do not have to worry about this,
/// but we currently require that support functions for indexes not leak
/// memory.
///
/// ```c
/// #define PG_FREE_IF_COPY(ptr,n) \
///     do { \
///         if ((ptr) != PG_GETARG_POINTER(n)) \
///             pfree(ptr); \
///     } while (0)
/// ```
///
/// The comparison is between a typed pointer and a `void *`; the typed one
/// is converted.
#[inline(always)]
pub unsafe fn PG_FREE_IF_COPY<T>(fcinfo: FunctionCallInfo, ptr: *mut T, n: usize) {
    if ptr as Pointer != PG_GETARG_POINTER(fcinfo, n) {
        pfree(ptr as *mut c_void);
    }
}

/// `#define PG_RETURN_NULL() do { fcinfo->isnull = true; return (Datum) 0; } while (0)`
///
/// To return a NULL do this.
#[macro_export]
macro_rules! PG_RETURN_NULL {
    ($fcinfo:expr) => {{
        (*$fcinfo).isnull = true;
        return 0 as $crate::Datum;
    }};
}

/// `#define DirectFunctionCall1(func, arg1) DirectFunctionCall1Coll(func, InvalidOid, arg1)`
#[inline(always)]
pub unsafe fn DirectFunctionCall1(
    func: unsafe extern "C" fn(FunctionCallInfo) -> Datum,
    arg1: Datum,
) -> Datum {
    DirectFunctionCall1Coll(Some(func), InvalidOid, arg1)
}

/// ```c
/// #define DirectFunctionCall2(func, arg1, arg2) \
///     DirectFunctionCall2Coll(func, InvalidOid, arg1, arg2)
/// ```
#[inline(always)]
pub unsafe fn DirectFunctionCall2(
    func: unsafe extern "C" fn(FunctionCallInfo) -> Datum,
    arg1: Datum,
    arg2: Datum,
) -> Datum {
    DirectFunctionCall2Coll(Some(func), InvalidOid, arg1, arg2)
}

/// ```c
/// #define DirectFunctionCall3(func, arg1, arg2, arg3) \
///     DirectFunctionCall3Coll(func, InvalidOid, arg1, arg2, arg3)
/// ```
#[inline(always)]
pub unsafe fn DirectFunctionCall3(
    func: unsafe extern "C" fn(FunctionCallInfo) -> Datum,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
) -> Datum {
    DirectFunctionCall3Coll(Some(func), InvalidOid, arg1, arg2, arg3)
}

/// ```c
/// #define DirectFunctionCall4(func, arg1, arg2, arg3, arg4) \
///     DirectFunctionCall4Coll(func, InvalidOid, arg1, arg2, arg3, arg4)
/// ```
#[inline(always)]
pub unsafe fn DirectFunctionCall4(
    func: unsafe extern "C" fn(FunctionCallInfo) -> Datum,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
) -> Datum {
    DirectFunctionCall4Coll(Some(func), InvalidOid, arg1, arg2, arg3, arg4)
}

/// ```c
/// #define DirectFunctionCall5(func, arg1, arg2, arg3, arg4, arg5) \
///     DirectFunctionCall5Coll(func, InvalidOid, arg1, arg2, arg3, arg4, arg5)
/// ```
#[inline(always)]
pub unsafe fn DirectFunctionCall5(
    func: unsafe extern "C" fn(FunctionCallInfo) -> Datum,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
) -> Datum {
    DirectFunctionCall5Coll(Some(func), InvalidOid, arg1, arg2, arg3, arg4, arg5)
}

/// ```c
/// #define FunctionCall1(flinfo, arg1) \
///     FunctionCall1Coll(flinfo, InvalidOid, arg1)
/// ```
#[inline(always)]
pub unsafe fn FunctionCall1(flinfo: *mut FmgrInfo, arg1: Datum) -> Datum {
    FunctionCall1Coll(flinfo, InvalidOid, arg1)
}

/// ```c
/// #define FunctionCall2(flinfo, arg1, arg2) \
///     FunctionCall2Coll(flinfo, InvalidOid, arg1, arg2)
/// ```
#[inline(always)]
pub unsafe fn FunctionCall2(flinfo: *mut FmgrInfo, arg1: Datum, arg2: Datum) -> Datum {
    FunctionCall2Coll(flinfo, InvalidOid, arg1, arg2)
}

/// ```c
/// #define FunctionCall3(flinfo, arg1, arg2, arg3) \
///     FunctionCall3Coll(flinfo, InvalidOid, arg1, arg2, arg3)
/// ```
#[inline(always)]
pub unsafe fn FunctionCall3(flinfo: *mut FmgrInfo, arg1: Datum, arg2: Datum, arg3: Datum) -> Datum {
    FunctionCall3Coll(flinfo, InvalidOid, arg1, arg2, arg3)
}

/// ```c
/// #define FunctionCall4(flinfo, arg1, arg2, arg3, arg4) \
///     FunctionCall4Coll(flinfo, InvalidOid, arg1, arg2, arg3, arg4)
/// ```
#[inline(always)]
pub unsafe fn FunctionCall4(
    flinfo: *mut FmgrInfo,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
) -> Datum {
    FunctionCall4Coll(flinfo, InvalidOid, arg1, arg2, arg3, arg4)
}

/// ```c
/// #define FunctionCall6(flinfo, arg1, arg2, arg3, arg4, arg5, arg6) \
///     FunctionCall6Coll(flinfo, InvalidOid, arg1, arg2, arg3, arg4, arg5, arg6)
/// ```
#[inline(always)]
pub unsafe fn FunctionCall6(
    flinfo: *mut FmgrInfo,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
) -> Datum {
    FunctionCall6Coll(flinfo, InvalidOid, arg1, arg2, arg3, arg4, arg5, arg6)
}

/// ```c
/// #define OidFunctionCall0(functionId) \
///     OidFunctionCall0Coll(functionId, InvalidOid)
/// ```
#[inline(always)]
pub unsafe fn OidFunctionCall0(functionId: Oid) -> Datum {
    OidFunctionCall0Coll(functionId, InvalidOid)
}

/// ```c
/// #define OidFunctionCall1(functionId, arg1) \
///     OidFunctionCall1Coll(functionId, InvalidOid, arg1)
/// ```
#[inline(always)]
pub unsafe fn OidFunctionCall1(functionId: Oid, arg1: Datum) -> Datum {
    OidFunctionCall1Coll(functionId, InvalidOid, arg1)
}

/// ```c
/// #define OidFunctionCall2(functionId, arg1, arg2) \
///     OidFunctionCall2Coll(functionId, InvalidOid, arg1, arg2)
/// ```
#[inline(always)]
pub unsafe fn OidFunctionCall2(functionId: Oid, arg1: Datum, arg2: Datum) -> Datum {
    OidFunctionCall2Coll(functionId, InvalidOid, arg1, arg2)
}

/// ```c
/// #define OidFunctionCall3(functionId, arg1, arg2, arg3) \
///     OidFunctionCall3Coll(functionId, InvalidOid, arg1, arg2, arg3)
/// ```
#[inline(always)]
pub unsafe fn OidFunctionCall3(functionId: Oid, arg1: Datum, arg2: Datum, arg3: Datum) -> Datum {
    OidFunctionCall3Coll(functionId, InvalidOid, arg1, arg2, arg3)
}

/// ```c
/// #define OidFunctionCall6(functionId, arg1, arg2, arg3, arg4, arg5, arg6) \
///     OidFunctionCall6Coll(functionId, InvalidOid, arg1, arg2, arg3, arg4, arg5, arg6)
/// ```
#[inline(always)]
pub unsafe fn OidFunctionCall6(
    functionId: Oid,
    arg1: Datum,
    arg2: Datum,
    arg3: Datum,
    arg4: Datum,
    arg5: Datum,
    arg6: Datum,
) -> Datum {
    OidFunctionCall6Coll(functionId, InvalidOid, arg1, arg2, arg3, arg4, arg5, arg6)
}

/// Space needed for a FunctionCallInfoBaseData struct with sufficient space
/// for `nargs` arguments.
///
/// ```c
/// #define SizeForFunctionCallInfo(nargs) \
///     (offsetof(FunctionCallInfoBaseData, args) + \
///      sizeof(NullableDatum) * (nargs))
/// ```
///
/// nargs is converted to size_t by the multiplication, and the sum is a
/// size_t.  A `const fn`, because LOCAL_FCINFO uses it as an array length.
#[inline(always)]
pub const fn SizeForFunctionCallInfo(nargs: c_int) -> usize {
    core::mem::offset_of!(FunctionCallInfoBaseData, args)
        .wrapping_add(core::mem::size_of::<NullableDatum>().wrapping_mul(nargs as usize))
}

/// The anonymous union LOCAL_FCINFO declares, with the size of its char
/// array as a parameter: `N` is `SizeForFunctionCallInfo(nargs)`.
///
/// ```c
/// union
/// {
///     FunctionCallInfoBaseData fcinfo;
///     /* ensure enough space for nargs args is available */
///     char fcinfo_data[SizeForFunctionCallInfo(nargs)];
/// } name##data;
/// ```
#[repr(C)]
pub union LocalFcinfoData<const N: usize> {
    pub fcinfo: core::mem::ManuallyDrop<FunctionCallInfoBaseData>,
    /* ensure enough space for nargs args is available */
    pub fcinfo_data: [c_char; N],
}

/// This macro ensures that `name` points to a stack-allocated
/// FunctionCallInfoBaseData struct with sufficient space for `nargs` arguments.
///
/// ```c
/// #define LOCAL_FCINFO(name, nargs) \
///     /* use union with FunctionCallInfoBaseData to guarantee alignment */ \
///     union \
///     { \
///         FunctionCallInfoBaseData fcinfo; \
///         /* ensure enough space for nargs args is available */ \
///         char fcinfo_data[SizeForFunctionCallInfo(nargs)]; \
///     } name##data; \
///     FunctionCallInfo name = &name##data.fcinfo
/// ```
///
/// Used as a statement, `LOCAL_FCINFO!(locfcinfo, 3);`, it declares the
/// pointer `name` in the caller's scope.  The union is uninitialized, as in
/// C; it is a hidden local of the macro that lives as long as `name` does.
/// `nargs` must be a constant expression, as it must be in C.
#[macro_export]
macro_rules! LOCAL_FCINFO {
    ($name:ident, $nargs:expr) => {
        let mut __fcinfo_data = ::core::mem::MaybeUninit::<
            $crate::LocalFcinfoData<{ $crate::SizeForFunctionCallInfo($nargs) }>,
        >::uninit();
        let $name: $crate::FunctionCallInfo = __fcinfo_data
            .as_mut_ptr()
            .cast::<$crate::FunctionCallInfoBaseData>();
    };
}

/// This macro initializes all the fields of a FunctionCallInfoBaseData except
/// for the args[] array.
///
/// ```c
/// #define InitFunctionCallInfoData(Fcinfo, Flinfo, Nargs, Collation, Context, Resultinfo) \
///     do { \
///         (Fcinfo).flinfo = (Flinfo); \
///         (Fcinfo).context = (Context); \
///         (Fcinfo).resultinfo = (Resultinfo); \
///         (Fcinfo).fncollation = (Collation); \
///         (Fcinfo).isnull = false; \
///         (Fcinfo).nargs = (Nargs); \
///     } while (0)
/// ```
///
/// The C macro takes the struct itself, an lvalue; the twin takes its
/// address: `InitFunctionCallInfoData(*fcinfo, ...)` is written
/// `InitFunctionCallInfoData(fcinfo, ...)`.  Nargs is assigned to a short
/// field; the twin takes it in that type.  Context and Resultinfo go to
/// fields of type fmNodePtr, which is `struct Node *`.
#[inline(always)]
pub unsafe fn InitFunctionCallInfoData(
    Fcinfo: FunctionCallInfo,
    Flinfo: *mut FmgrInfo,
    Nargs: c_short,
    Collation: Oid,
    Context: *mut Node,
    Resultinfo: *mut Node,
) {
    (*Fcinfo).flinfo = Flinfo;
    (*Fcinfo).context = Context;
    (*Fcinfo).resultinfo = Resultinfo;
    (*Fcinfo).fncollation = Collation;
    (*Fcinfo).isnull = false;
    (*Fcinfo).nargs = Nargs;
}

/// This macro invokes a function given a filled-in FunctionCallInfoBaseData
/// struct.  The macro result is the returned Datum --- but note that
/// caller must still check fcinfo->isnull!  Also, if function is strict,
/// it is caller's responsibility to verify that no null arguments are present
/// before calling.
///
/// `#define FunctionCallInvoke(fcinfo) ((* (fcinfo)->flinfo->fn_addr) (fcinfo))`
///
/// The C does not test fn_addr for NULL, so neither does the twin.
#[inline(always)]
pub unsafe fn FunctionCallInvoke(fcinfo: FunctionCallInfo) -> Datum {
    (*(*fcinfo).flinfo).fn_addr.unwrap_unchecked()(fcinfo)
}

/// `#define PG_HAS_OPCLASS_OPTIONS() has_fn_opclass_options(fcinfo->flinfo)`
#[inline(always)]
pub unsafe fn PG_HAS_OPCLASS_OPTIONS(fcinfo: FunctionCallInfo) -> bool {
    has_fn_opclass_options((*fcinfo).flinfo)
}

/// `#define PG_GET_OPCLASS_OPTIONS() get_fn_opclass_options(fcinfo->flinfo)`
#[inline(always)]
pub unsafe fn PG_GET_OPCLASS_OPTIONS(fcinfo: FunctionCallInfo) -> *mut bytea {
    get_fn_opclass_options((*fcinfo).flinfo)
}

/// ```c
/// #define FmgrHookIsNeeded(fn_oid) \
///     (!needs_fmgr_hook ? false : (*needs_fmgr_hook)(fn_oid))
/// ```
///
/// The C reads the hook variable twice, for the test and for the call; so
/// does the twin, by value through a raw pointer (catalog/objectaccess.rs).
#[inline(always)]
pub unsafe fn FmgrHookIsNeeded(fn_oid: Oid) -> bool {
    if (&raw const needs_fmgr_hook).read().is_none() {
        false
    } else {
        (&raw const needs_fmgr_hook).read().unwrap_unchecked()(fn_oid)
    }
}

/// ```c
/// #define PG_MODULE_ABI_DATA \
/// { \
///     PG_VERSION_NUM / 100, \
///     FUNC_MAX_ARGS, \
///     INDEX_MAX_KEYS, \
///     NAMEDATALEN, \
///     FLOAT8PASSBYVAL, \
///     FMGR_ABI_EXTRA, \
/// }
/// ```
///
/// Macro to fill the ABI fields.  The C macro is a brace initializer, which
/// bindgen does not evaluate; the twin is the value it initializes.  The
/// string fills `abi_extra` as a C string initializer does: its bytes, then
/// zeroes to the end of the array.  The compile-time check on the length is
/// fmgr.h's
/// `StaticAssertDecl(sizeof(FMGR_ABI_EXTRA) <= sizeof(((Pg_abi_values *) 0)->abi_extra), ...)`.
pub const PG_MODULE_ABI_DATA: Pg_abi_values = Pg_abi_values {
    version: PG_VERSION_NUM / 100,
    funcmaxargs: FUNC_MAX_ARGS,
    indexmaxkeys: INDEX_MAX_KEYS,
    namedatalen: NAMEDATALEN,
    float8byval: FLOAT8PASSBYVAL,
    abi_extra: abi_extra_init(FMGR_ABI_EXTRA),
};

/// The `abi_extra` array that the string initializer `FMGR_ABI_EXTRA` gives.
const fn abi_extra_init(s: &CStr) -> [c_char; 32] {
    let b = s.to_bytes_with_nul();
    let mut a: [c_char; 32] = [0; 32];
    let mut i = 0;

    if b.len() > a.len() {
        panic!("FMGR_ABI_EXTRA too long");
    }
    while i < b.len() {
        a[i] = b[i] as c_char;
        i += 1;
    }
    a
}

/* added by m1 */

/// ```c
/// #define PG_FUNCTION_INFO_V1(funcname) \
/// extern PGDLLEXPORT Datum funcname(PG_FUNCTION_ARGS); \
/// extern PGDLLEXPORT const Pg_finfo_record * CppConcat(pg_finfo_,funcname)(void); \
/// const Pg_finfo_record * \
/// CppConcat(pg_finfo_,funcname) (void) \
/// { \
///     static const Pg_finfo_record my_finfo = { 1 }; \
///     return &my_finfo; \
/// } \
/// extern int no_such_variable
/// ```
///
/// Macro to build an info function associated with the given function
/// name, for a loadable module.  Written `PG_FUNCTION_INFO_V1!(funcname);`
/// at the C's place.  A macro because it defines items.
///
/// * The C's extern declaration of `funcname` becomes a compile-time check
///   that `funcname` has the type `PG_FUNCTION_ARGS` gives a function
///   returning `Datum`; the function itself is defined by the port as
///   `#[unsafe(no_mangle)] pub unsafe extern "C" fn funcname(fcinfo:
///   FunctionCallInfo) -> Datum`.
/// * The info function is exported under the name `pg_finfo_<funcname>`
///   that the C pastes together, through `export_name`, so the caller
///   writes `funcname` once, as in the C; its Rust name is private.  It
///   returns the address of a static record `{ 1 }`, as the C does.
/// * PGDLLEXPORT (default visibility) has no Rust counterpart: a module's
///   exports are set by its `exports.txt` (port/RULES.md, section 12).
#[macro_export]
macro_rules! PG_FUNCTION_INFO_V1 {
    ($funcname:ident) => {
        /* extern PGDLLEXPORT Datum funcname(PG_FUNCTION_ARGS); */
        const _: unsafe extern "C" fn($crate::FunctionCallInfo) -> $crate::Datum = $funcname;

        const _: () = {
            #[unsafe(export_name = concat!("pg_finfo_", stringify!($funcname)))]
            extern "C" fn pg_finfo() -> *const $crate::Pg_finfo_record {
                static my_finfo: $crate::Pg_finfo_record =
                    $crate::Pg_finfo_record { api_version: 1 };
                &raw const my_finfo
            }
        };
    };
}

/// ```c
/// #define PG_MODULE_MAGIC_DATA(...) \
/// { \
///     .len = sizeof(Pg_magic_struct), \
///     .abi_fields = PG_MODULE_ABI_DATA, \
///     __VA_ARGS__ \
/// }
///
/// #define PG_MODULE_MAGIC_EXT(...) \
/// extern PGDLLEXPORT const Pg_magic_struct *PG_MAGIC_FUNCTION_NAME(void); \
/// const Pg_magic_struct * \
/// PG_MAGIC_FUNCTION_NAME(void) \
/// { \
///     static const Pg_magic_struct Pg_magic_data = \
///         PG_MODULE_MAGIC_DATA(__VA_ARGS__); \
///     return &Pg_magic_data; \
/// } \
/// extern int no_such_variable
/// ```
///
/// The module magic block, with additional fields given as field
/// initializers.  Written as in the C, each value a C string literal:
///
/// ```ignore
/// PG_MODULE_MAGIC_EXT!(
///     .name = c"utf8_and_big5",
///     .version = PG_VERSION
/// );
/// ```
///
/// A macro because it defines items.  `Pg_magic_func`
/// (`PG_MAGIC_FUNCTION_NAME`) returns the address of a static
/// `Pg_magic_struct` whose bytes are the C's: `len` is
/// `sizeof(Pg_magic_struct)` converted to `int`, `abi_fields` is
/// `PG_MODULE_ABI_DATA`, the fields given point at the strings, and the
/// remaining fields are zero, as a C designated initializer leaves them.
/// The struct has no padding (72 bytes on the 64-bit targets the port
/// supports).  Only `const char *` fields can be given, as the only ones
/// fmgr.h has (`name`, `version`); a NULL value, as the plain
/// `PG_MODULE_MAGIC` writes, is not accepted (no twin of that yet).
#[macro_export]
macro_rules! PG_MODULE_MAGIC_EXT {
    ($(. $field:ident = $value:expr),* $(,)?) => {
        /* extern PGDLLEXPORT const Pg_magic_struct *PG_MAGIC_FUNCTION_NAME(void); */
        #[unsafe(no_mangle)]
        pub extern "C" fn Pg_magic_func() -> *const $crate::Pg_magic_struct {
            static Pg_magic_data: $crate::StaticConst<$crate::Pg_magic_struct> =
                $crate::StaticConst({
                    /* zero, then the fields PG_MODULE_MAGIC_DATA() sets */
                    let mut m: $crate::Pg_magic_struct = unsafe { ::core::mem::zeroed() };
                    m.len = ::core::mem::size_of::<$crate::Pg_magic_struct>() as ::core::ffi::c_int;
                    m.abi_fields = $crate::PG_MODULE_ABI_DATA;
                    $(
                        m.$field = {
                            let s: &'static ::core::ffi::CStr = $value;
                            s.as_ptr()
                        };
                    )*
                    m
                });
            &raw const Pg_magic_data.0
        }
    };
}
