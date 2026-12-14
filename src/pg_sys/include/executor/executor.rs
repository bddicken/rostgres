//! Twins of the inline functions and macros in src/include/executor/executor.h.

use core::ffi::*;

use crate::*;

/// Return size of the hash bucket. Useful for estimating memory usage.
///
/// ```c
/// static inline size_t
/// TupleHashEntrySize(void)
/// {
///     return sizeof(TupleHashEntryData);
/// }
/// ```
#[inline(always)]
pub fn TupleHashEntrySize() -> usize {
    size_of::<TupleHashEntryData>()
}

/// Return tuple from hash entry.
///
/// ```c
/// static inline MinimalTuple
/// TupleHashEntryGetTuple(TupleHashEntry entry)
/// {
///     return entry->firstTuple;
/// }
/// ```
#[inline(always)]
pub unsafe fn TupleHashEntryGetTuple(entry: TupleHashEntry) -> MinimalTuple {
    (*entry).firstTuple
}

/// Get a pointer into the additional space allocated for this entry. The
/// memory will be maxaligned and zeroed.
///
/// The amount of space available is the additionalsize requested in the call
/// to BuildTupleHashTable(). If additionalsize was specified as zero, return
/// NULL.
///
/// ```c
/// static inline void *
/// TupleHashEntryGetAdditional(TupleHashTable hashtable, TupleHashEntry entry)
/// {
///     if (hashtable->additionalsize > 0)
///         return (char *) entry->firstTuple - hashtable->additionalsize;
///     else
///         return NULL;
/// }
/// ```
///
/// Returns `void *`; the caller casts it to the type it stores there.
#[inline(always)]
pub unsafe fn TupleHashEntryGetAdditional(
    hashtable: TupleHashTable,
    entry: TupleHashEntry,
) -> *mut c_void {
    if (*hashtable).additionalsize > 0 {
        ((*entry).firstTuple as *mut c_char).wrapping_sub((*hashtable).additionalsize)
            as *mut c_void
    } else {
        core::ptr::null_mut()
    }
}

/// ExecProcNode
///
/// Execute the given node to return a(nother) tuple.
///
/// ```c
/// static inline TupleTableSlot *
/// ExecProcNode(PlanState *node)
/// {
///     if (node->chgParam != NULL) /* something changed? */
///         ExecReScan(node);       /* let ReScan handle this */
///
///     return node->ExecProcNode(node);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecProcNode(node: *mut PlanState) -> *mut TupleTableSlot {
    if !(*node).chgParam.is_null() {
        /* something changed? */
        ExecReScan(node); /* let ReScan handle this */
    }

    (*node).ExecProcNode.unwrap_unchecked()(node)
}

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

/// ExecEvalExprNoReturn
///
/// Like ExecEvalExpr(), but for cases where no return value is expected,
/// because the side-effects of expression evaluation are what's desired. This
/// is e.g. used for projection and aggregate transition computation.
///
/// Evaluate expression identified by "state" in the execution context
/// given by "econtext".
///
/// ```c
/// static inline void
/// ExecEvalExprNoReturn(ExprState *state,
///                      ExprContext *econtext)
/// {
///     PG_USED_FOR_ASSERTS_ONLY Datum retDatum;
///
///     retDatum = state->evalfunc(state, econtext, NULL);
///
///     Assert(retDatum == (Datum) 0);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecEvalExprNoReturn(state: *mut ExprState, econtext: *mut ExprContext) {
    let retDatum: Datum; /* PG_USED_FOR_ASSERTS_ONLY */

    retDatum = (*state).evalfunc.unwrap_unchecked()(state, econtext, core::ptr::null_mut());

    Assert!(retDatum == 0 as Datum);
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

/// ExecEvalExprNoReturnSwitchContext
///
/// Same as ExecEvalExprNoReturn, but get into the right allocation context
/// explicitly.
///
/// ```c
/// static inline void
/// ExecEvalExprNoReturnSwitchContext(ExprState *state,
///                                   ExprContext *econtext)
/// {
///     MemoryContext oldContext;
///
///     oldContext = MemoryContextSwitchTo(econtext->ecxt_per_tuple_memory);
///     ExecEvalExprNoReturn(state, econtext);
///     MemoryContextSwitchTo(oldContext);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecEvalExprNoReturnSwitchContext(state: *mut ExprState, econtext: *mut ExprContext) {
    let oldContext: MemoryContext;

    oldContext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);
    ExecEvalExprNoReturn(state, econtext);
    MemoryContextSwitchTo(oldContext);
}

/// ExecProject
///
/// Projects a tuple based on projection info and stores it in the slot passed
/// to ExecBuildProjectionInfo().
///
/// Note: the result is always a virtual tuple; therefore it may reference
/// the contents of the exprContext's scan tuples and/or temporary results
/// constructed in the exprContext.  If the caller wishes the result to be
/// valid longer than that data will be valid, he must call ExecMaterializeSlot
/// on the result slot.
///
/// ```c
/// static inline TupleTableSlot *
/// ExecProject(ProjectionInfo *projInfo)
/// {
///     ExprContext *econtext = projInfo->pi_exprContext;
///     ExprState  *state = &projInfo->pi_state;
///     TupleTableSlot *slot = state->resultslot;
///
///     /*
///      * Clear any former contents of the result slot.  This makes it safe for
///      * us to use the slot's Datum/isnull arrays as workspace.
///      */
///     ExecClearTuple(slot);
///
///     /* Run the expression */
///     ExecEvalExprNoReturnSwitchContext(state, econtext);
///
///     /*
///      * Successfully formed a result row.  Mark the result slot as containing a
///      * valid virtual tuple (inlined version of ExecStoreVirtualTuple()).
///      */
///     slot->tts_flags &= ~TTS_FLAG_EMPTY;
///     slot->tts_nvalid = slot->tts_tupleDescriptor->natts;
///
///     return slot;
/// }
/// ```
///
/// tts_flags is a uint16, promoted to int for the `&=` with the int
/// `~TTS_FLAG_EMPTY`; natts is an int stored into the AttrNumber tts_nvalid.
#[inline(always)]
pub unsafe fn ExecProject(projInfo: *mut ProjectionInfo) -> *mut TupleTableSlot {
    let econtext: *mut ExprContext = (*projInfo).pi_exprContext;
    let state: *mut ExprState = &raw mut (*projInfo).pi_state;
    let slot: *mut TupleTableSlot = (*state).resultslot;

    /*
     * Clear any former contents of the result slot.  This makes it safe for
     * us to use the slot's Datum/isnull arrays as workspace.
     */
    ExecClearTuple(slot);

    /* Run the expression */
    ExecEvalExprNoReturnSwitchContext(state, econtext);

    /*
     * Successfully formed a result row.  Mark the result slot as containing a
     * valid virtual tuple (inlined version of ExecStoreVirtualTuple()).
     */
    (*slot).tts_flags = ((*slot).tts_flags as c_int & !(TTS_FLAG_EMPTY as c_int)) as uint16;
    (*slot).tts_nvalid = (*(*slot).tts_tupleDescriptor).natts as AttrNumber;

    slot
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
    let context: MemoryContext = (*econtext).ecxt_per_tuple_memory;

    /*
     * PERF: 19.0 calls MemoryContextReset() for every tuple.  That function
     * does nothing when the context has no children and nothing was
     * allocated since the last reset (`firstchild` is NULL and `isReset` is
     * set), which is the usual case in a scan loop.  Test those two fields
     * here and call it only when it has something to do: the effect is the
     * same, without the call.
     */
    if (*context).firstchild.is_null() && (*context).isReset {
        return;
    }
    MemoryContextReset(context)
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

/// ExecGetJunkAttribute
///
/// Given a junk filter's input tuple (slot) and a junk attribute's number
/// previously found by ExecFindJunkAttribute, extract & return the value and
/// isNull flag of the attribute.
///
/// ```c
/// static inline Datum
/// ExecGetJunkAttribute(TupleTableSlot *slot, AttrNumber attno, bool *isNull)
/// {
///     Assert(attno > 0);
///     return slot_getattr(slot, attno, isNull);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExecGetJunkAttribute(
    slot: *mut TupleTableSlot,
    attno: AttrNumber,
    isNull: *mut bool,
) -> Datum {
    Assert!(attno > 0);
    slot_getattr(slot, attno as c_int, isNull)
}

/// ```c
/// static inline RangeTblEntry *
/// exec_rt_fetch(Index rti, EState *estate)
/// {
///     return (RangeTblEntry *) list_nth(estate->es_range_table, rti - 1);
/// }
/// ```
///
/// `rti - 1` is computed in unsigned int (Index) and converted to list_nth's
/// int parameter.
#[inline(always)]
pub unsafe fn exec_rt_fetch(rti: Index, estate: *mut EState) -> *mut RangeTblEntry {
    list_nth((*estate).es_range_table, rti.wrapping_sub(1) as c_int) as *mut RangeTblEntry
}

/// `#define EvalPlanQualSetSlot(epqstate, slot)  ((epqstate)->origslot = (slot))`
///
/// The value of the C expression (the slot) is never used by callers; the
/// twin returns nothing.
#[inline(always)]
pub unsafe fn EvalPlanQualSetSlot(epqstate: *mut EPQState, slot: *mut TupleTableSlot) {
    (*epqstate).origslot = slot;
}
