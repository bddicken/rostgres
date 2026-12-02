//! Twins of the inline functions and macros in src/include/executor/executor.h.

use core::ffi::*;

use crate::*;

/// ExecEvalExpr
///
/// Evaluate expression identified by "state" in the execution context
/// given by "econtext".  *isNull is set to the is-null flag for the result,
/// and the Datum value is the function result.
///
/// ```c
/// static inline Datum
/// ExecEvalExpr(ExprState *state,
///              ExprContext *econtext,
///              bool *isNull)
/// {
///     return state->evalfunc(state, econtext, isNull);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecEvalExpr(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isNull: *mut bool,
) -> Datum {
    (*state).evalfunc.unwrap_unchecked()(state, econtext, isNull)
}

/// ExecEvalExprSwitchContext
///
/// Same as ExecEvalExpr, but get into the right allocation context explicitly.
///
/// ```c
/// static inline Datum
/// ExecEvalExprSwitchContext(ExprState *state,
///                           ExprContext *econtext,
///                           bool *isNull)
/// {
///     Datum       retDatum;
///     MemoryContext oldContext;
///
///     oldContext = MemoryContextSwitchTo(econtext->ecxt_per_tuple_memory);
///     retDatum = state->evalfunc(state, econtext, isNull);
///     MemoryContextSwitchTo(oldContext);
///     return retDatum;
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecEvalExprSwitchContext(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isNull: *mut bool,
) -> Datum {
    let retDatum: Datum;
    let oldContext: MemoryContext;

    oldContext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);
    retDatum = (*state).evalfunc.unwrap_unchecked()(state, econtext, isNull);
    MemoryContextSwitchTo(oldContext);
    retDatum
}

/// ExecQual - evaluate a qual prepared with ExecInitQual (possibly via
/// ExecPrepareQual).  Returns true if qual is satisfied, else false.
///
/// ```c
/// static inline bool
/// ExecQual(ExprState *state, ExprContext *econtext)
/// {
///     Datum       ret;
///     bool        isnull;
///
///     /* short-circuit (here and in ExecInitQual) for empty restriction list */
///     if (state == NULL)
///         return true;
///
///     /* verify that expression was compiled using ExecInitQual */
///     Assert(state->flags & EEO_FLAG_IS_QUAL);
///
///     ret = ExecEvalExprSwitchContext(state, econtext, &isnull);
///
///     /* EEOP_QUAL should never return NULL */
///     Assert(!isnull);
///
///     return DatumGetBool(ret);
/// }
/// ```
///
/// isnull has no initializer in the C; the callee always sets it.
#[inline(always)]
pub unsafe fn ExecQual(state: *mut ExprState, econtext: *mut ExprContext) -> bool {
    let ret: Datum;
    let mut isnull: bool = false;

    /* short-circuit (here and in ExecInitQual) for empty restriction list */
    if state.is_null() {
        return true;
    }

    /* verify that expression was compiled using ExecInitQual */
    Assert!(((*state).flags as c_int & EEO_FLAG_IS_QUAL as c_int) != 0);

    ret = ExecEvalExprSwitchContext(state, econtext, &raw mut isnull);

    /* EEOP_QUAL should never return NULL */
    Assert!(!isnull);

    DatumGetBool(ret)
}

/// ExecQualAndReset() - evaluate qual with ExecQual() and reset expression
/// context.
///
/// ```c
/// static inline bool
/// ExecQualAndReset(ExprState *state, ExprContext *econtext)
/// {
///     bool        ret = ExecQual(state, econtext);
///
///     /* inline ResetExprContext, to avoid ordering issue in this file */
///     MemoryContextReset(econtext->ecxt_per_tuple_memory);
///     return ret;
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecQualAndReset(state: *mut ExprState, econtext: *mut ExprContext) -> bool {
    let ret: bool = ExecQual(state, econtext);

    /* inline ResetExprContext, to avoid ordering issue in this file */
    MemoryContextReset((*econtext).ecxt_per_tuple_memory);
    ret
}

/// Reset an expression context's per-output-tuple memory context.
///
/// ```c
/// #define ResetExprContext(econtext) \
///     MemoryContextReset((econtext)->ecxt_per_tuple_memory)
/// ```
#[inline(always)]
pub unsafe fn ResetExprContext(econtext: *mut ExprContext) {
    MemoryContextReset((*econtext).ecxt_per_tuple_memory)
}

/// Get an EState's per-output-tuple exprcontext, making it if first use
///
/// ```c
/// #define GetPerTupleExprContext(estate) \
///     ((estate)->es_per_tuple_exprcontext ? \
///      (estate)->es_per_tuple_exprcontext : \
///      MakePerTupleExprContext(estate))
/// ```
#[inline(always)]
pub unsafe fn GetPerTupleExprContext(estate: *mut EState) -> *mut ExprContext {
    if !(*estate).es_per_tuple_exprcontext.is_null() {
        (*estate).es_per_tuple_exprcontext
    } else {
        MakePerTupleExprContext(estate)
    }
}

/// ```c
/// #define GetPerTupleMemoryContext(estate) \
///     (GetPerTupleExprContext(estate)->ecxt_per_tuple_memory)
/// ```
#[inline(always)]
pub unsafe fn GetPerTupleMemoryContext(estate: *mut EState) -> MemoryContext {
    (*GetPerTupleExprContext(estate)).ecxt_per_tuple_memory
}

/// Reset an EState's per-output-tuple exprcontext, if one's been created
///
/// ```c
/// #define ResetPerTupleExprContext(estate) \
///     do { \
///         if ((estate)->es_per_tuple_exprcontext) \
///             ResetExprContext((estate)->es_per_tuple_exprcontext); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn ResetPerTupleExprContext(estate: *mut EState) {
    if !(*estate).es_per_tuple_exprcontext.is_null() {
        ResetExprContext((*estate).es_per_tuple_exprcontext);
    }
}

/// ```c
/// #define do_text_output_oneline(tstate, str_to_emit) \
///     do { \
///         Datum   values_[1]; \
///         bool    isnull_[1]; \
///         values_[0] = PointerGetDatum(cstring_to_text(str_to_emit)); \
///         isnull_[0] = false; \
///         do_tup_output(tstate, values_, isnull_); \
///         pfree(DatumGetPointer(values_[0])); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn do_text_output_oneline(tstate: *mut TupOutputState, str_to_emit: *const c_char) {
    let mut values_: [Datum; 1] = [0; 1];
    let mut isnull_: [bool; 1] = [false; 1];
    values_[0] = PointerGetDatum(cstring_to_text(str_to_emit));
    isnull_[0] = false;
    do_tup_output(tstate, values_.as_ptr(), isnull_.as_ptr());
    pfree(DatumGetPointer(values_[0]));
}
