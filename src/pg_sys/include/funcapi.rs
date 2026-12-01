//! Twins of the macros and inline functions in src/include/funcapi.h.
//!
//! The SRF macros refer to a variable named `fcinfo` implicitly, as the fmgr.h
//! macros do, and their twins take it as their first argument in the same
//! way: `SRF_RETURN_NEXT(funcctx, result)` becomes
//! `SRF_RETURN_NEXT!(fcinfo, funcctx, result)`.
//!
//! The ones that return from the calling function are macros.

use crate::*;

/// HeapTupleGetDatum(HeapTuple tuple) - convert a HeapTuple to a Datum.
#[inline(always)]
pub unsafe fn HeapTupleGetDatum(tuple: *const HeapTupleData) -> Datum {
    HeapTupleHeaderGetDatum((*tuple).t_data)
}

/// `#define SRF_IS_FIRSTCALL() (fcinfo->flinfo->fn_extra == NULL)`
#[inline(always)]
pub unsafe fn SRF_IS_FIRSTCALL(fcinfo: FunctionCallInfo) -> bool {
    (*(*fcinfo).flinfo).fn_extra.is_null()
}

/// `#define SRF_FIRSTCALL_INIT() init_MultiFuncCall(fcinfo)`
#[inline(always)]
pub unsafe fn SRF_FIRSTCALL_INIT(fcinfo: FunctionCallInfo) -> *mut FuncCallContext {
    init_MultiFuncCall(fcinfo)
}

/// `#define SRF_PERCALL_SETUP() per_MultiFuncCall(fcinfo)`
#[inline(always)]
pub unsafe fn SRF_PERCALL_SETUP(fcinfo: FunctionCallInfo) -> *mut FuncCallContext {
    per_MultiFuncCall(fcinfo)
}

/// ```c
/// #define SRF_RETURN_NEXT(_funcctx, _result) \
///     do { \
///         ReturnSetInfo      *rsi; \
///         (_funcctx)->call_cntr++; \
///         rsi = (ReturnSetInfo *) fcinfo->resultinfo; \
///         rsi->isDone = ExprMultipleResult; \
///         PG_RETURN_DATUM(_result); \
///     } while (0)
/// ```
///
/// `_result` is evaluated last, after the counter and isDone are set, as in
/// the C.  call_cntr is a uint64, so the increment wraps.
#[macro_export]
macro_rules! SRF_RETURN_NEXT {
    ($fcinfo:expr, $_funcctx:expr, $_result:expr) => {{
        let __fcinfo: $crate::FunctionCallInfo = $fcinfo;
        let __funcctx: *mut $crate::FuncCallContext = $_funcctx;
        let rsi: *mut $crate::ReturnSetInfo;
        (*__funcctx).call_cntr = (*__funcctx).call_cntr.wrapping_add(1);
        rsi = (*__fcinfo).resultinfo as *mut $crate::ReturnSetInfo;
        (*rsi).isDone = $crate::ExprMultipleResult;
        return $_result;
    }};
}

/// ```c
/// #define  SRF_RETURN_DONE(_funcctx) \
///     do { \
///         ReturnSetInfo      *rsi; \
///         end_MultiFuncCall(fcinfo, _funcctx); \
///         rsi = (ReturnSetInfo *) fcinfo->resultinfo; \
///         rsi->isDone = ExprEndResult; \
///         PG_RETURN_NULL(); \
///     } while (0)
/// ```
#[macro_export]
macro_rules! SRF_RETURN_DONE {
    ($fcinfo:expr, $_funcctx:expr) => {{
        let __fcinfo: $crate::FunctionCallInfo = $fcinfo;
        let rsi: *mut $crate::ReturnSetInfo;
        $crate::end_MultiFuncCall(__fcinfo, $_funcctx);
        rsi = (*__fcinfo).resultinfo as *mut $crate::ReturnSetInfo;
        (*rsi).isDone = $crate::ExprEndResult;
        $crate::PG_RETURN_NULL!(__fcinfo);
    }};
}
