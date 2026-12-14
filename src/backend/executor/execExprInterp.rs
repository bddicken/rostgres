/*-------------------------------------------------------------------------
 *
 * execExprInterp.rs
 *	  Interpreted evaluation of an expression step list.
 *
 * This file provides either a "direct threaded" (for gcc, clang and
 * compatible) or a "switch threaded" (for all compilers) implementation of
 * expression evaluation.  The former is amongst the fastest known methods
 * of interpreting programs without resorting to assembly level work, or
 * just-in-time compilation, but it requires support for computed gotos.
 * The latter is amongst the fastest approaches doable in standard C.
 *
 * In either case we use ExprEvalStep->opcode to dispatch to the code block
 * within ExecInterpExpr() that implements the specific opcode type.
 *
 * Switch-threading uses a plain switch() statement to perform the
 * dispatch.  This has the advantages of being plain C and allowing the
 * compiler to warn if implementation of a specific opcode has been forgotten.
 * The disadvantage is that dispatches will, as commonly implemented by
 * compilers, happen from a single location, requiring more jumps and causing
 * bad branch prediction.
 *
 * In direct threading, we use gcc's label-as-values extension - also adopted
 * by some other compilers - to replace ExprEvalStep->opcode with the address
 * of the block implementing the instruction. Dispatch to the next instruction
 * is done by a "computed goto".  This allows for better branch prediction
 * (as the jumps are happening from different locations) and fewer jumps
 * (as no preparatory jump to a common dispatch location is needed).
 *
 * When using direct threading, ExecReadyInterpretedExpr will replace
 * each step's opcode field with the address of the relevant code block and
 * ExprState->flags will contain EEO_FLAG_DIRECT_THREADED to remember that
 * that's been done.
 *
 * For very simple instructions the overhead of the full interpreter
 * "startup", as minimal as it is, is noticeable.  Therefore
 * ExecReadyInterpretedExpr will choose to implement certain simple
 * opcode patterns using special fast-path routines (ExecJust*).
 *
 * Complex or uncommon instructions are not implemented in-line in
 * ExecInterpExpr(), rather we call out to a helper function appearing later
 * in this file.  For one reason, there'd not be a noticeable performance
 * benefit, but more importantly those complex routines are intended to be
 * shared between different expression evaluation approaches.  For instance
 * a JIT compiler would generate calls to them.  (This is why they are
 * exported rather than being "static" in this file.)
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/execExprInterp.rs
 *
 * Ported from execExprInterp.c.
 *
 * Port notes.
 *
 * PERF: this is the configuration of the C with EEO_USE_COMPUTED_GOTO
 * (as every gcc or clang build compiles it), built from functions, since
 * Rust has no computed goto.  The C's dispatch macros:
 *
 *	#if defined(EEO_USE_COMPUTED_GOTO)
 *
 *	(struct ExprEvalOpLookup, static dispatch_table and
 *	 reverse_dispatch_table[EEOP_LAST])
 *
 *	#define EEO_SWITCH()
 *	#define EEO_CASE(name)		CASE_##name:
 *	#define EEO_DISPATCH()		goto *((void *) op->opcode)
 *	#define EEO_OPCODE(opcode)	((intptr_t) dispatch_table[opcode])
 *
 *	#else							(* !EEO_USE_COMPUTED_GOTO *)
 *	...
 *	#endif							(* EEO_USE_COMPUTED_GOTO *)
 *
 *	#define EEO_NEXT() \
 *		do { \
 *			op++; \
 *			EEO_DISPATCH(); \
 *		} while (0)
 *
 *	#define EEO_JUMP(stepno) \
 *		do { \
 *			op = &state->steps[stepno]; \
 *			EEO_DISPATCH(); \
 *		} while (0)
 *
 * Each EEO_CASE(name) of ExecInterpExpr is a step function CASE_name, in
 * the C's order and with the C's code; ExecInterpExpr's locals are an
 * ExprInterpContext that each step function receives; EEO_DISPATCH(),
 * EEO_NEXT() and EEO_JUMP() are functions that end a step function by
 * calling the next one in tail position, which LLVM compiles as the C's
 * indirect jump; the dispatch table is the static DISPATCH_TABLE, which
 * ExecReadyInterpretedExpr uses to replace each opcode with the address of
 * its step function, setting EEO_FLAG_DIRECT_THREADED; ExecInitInterpreter
 * builds reverse_dispatch_table, which ExecEvalStepOp searches.  On top of
 * the C's design, common sequences of steps run as one step function
 * (EEO_FUSIONS).  The notes above ExprInterpContext and EEO_FUSIONS say
 * more.
 *
 * The C's forward declarations of the static functions have no
 * counterpart.  The fast-path functions and ExecInterpExpr are stored in
 * ExprState->evalfunc_private (a void *), so they are extern "C" without
 * being exported; each *Impl is pg_always_inline in the C and
 * #[inline(always)] here.  fcinfo->args, a flexible array member, is
 * reached through fcinfo_args(), which gives the address of its first
 * element, as the C array decays to.
 *
 *
 * ExecEvalFuncExprFusage and ExecEvalConstraintNotNull are #[inline(never)]
 * so that ExecInterpExpr's stack frame has the C's size (176 bytes on arm64,
 * which the recursion depth of infinite_recurse() in the wire-level replay
 * depends on); the port notes at those two functions say why.  (PERF: with
 * the step functions, ExecInterpExpr's frame is ExprInterpContext and the
 * frame of the step function that makes a call is added to it; the
 * wire-level replay against 19.0 built without cassert still gives the same
 * infinite_recurse() context.)
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_ulong, c_void};
use core::marker::PhantomData;
use core::mem::{MaybeUninit, offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecReadyInterpretedExpr(_));
pg_check_decl!(ExecInterpExprStillValid(_, _, _));
pg_check_decl!(CheckExprStillValid(_, _));
pg_check_decl!(ExecEvalStepOp(_, _));
pg_check_decl!(ExecEvalFuncExprFusage(_, _, _));
pg_check_decl!(ExecEvalFuncExprStrictFusage(_, _, _));
pg_check_decl!(ExecEvalParamExec(_, _, _));
pg_check_decl!(ExecEvalParamExtern(_, _, _));
pg_check_decl!(ExecEvalParamSet(_, _, _));
pg_check_decl!(ExecEvalCoerceViaIOSafe(_, _));
pg_check_decl!(ExecEvalSQLValueFunction(_, _));
pg_check_decl!(ExecEvalCurrentOfExpr(_, _));
pg_check_decl!(ExecEvalNextValueExpr(_, _));
pg_check_decl!(ExecEvalRowNull(_, _, _));
pg_check_decl!(ExecEvalRowNotNull(_, _, _));
pg_check_decl!(ExecEvalArrayExpr(_, _));
pg_check_decl!(ExecEvalArrayCoerce(_, _, _));
pg_check_decl!(ExecEvalRow(_, _));
pg_check_decl!(ExecEvalMinMax(_, _));
pg_check_decl!(ExecEvalFieldSelect(_, _, _));
pg_check_decl!(ExecEvalFieldStoreDeForm(_, _, _));
pg_check_decl!(ExecEvalFieldStoreForm(_, _, _));
pg_check_decl!(ExecEvalConvertRowtype(_, _, _));
pg_check_decl!(ExecEvalScalarArrayOp(_, _));
pg_check_decl!(ExecEvalHashedScalarArrayOp(_, _, _));
pg_check_decl!(ExecEvalConstraintNotNull(_, _));
pg_check_decl!(ExecEvalConstraintCheck(_, _));
pg_check_decl!(ExecEvalXmlExpr(_, _));
pg_check_decl!(ExecEvalJsonConstructor(_, _, _));
pg_check_decl!(ExecEvalJsonIsPredicate(_, _));
pg_check_decl!(ExecEvalJsonExprPath(_, _, _));
pg_check_decl!(ExecEvalJsonCoercion(_, _, _));
pg_check_decl!(ExecEvalJsonCoercionFinish(_, _));
pg_check_decl!(ExecEvalGroupingFunc(_, _));
pg_check_decl!(ExecEvalMergeSupportFunc(_, _, _));
pg_check_decl!(ExecEvalSubPlan(_, _, _));
pg_check_decl!(ExecEvalWholeRowVar(_, _, _));
pg_check_decl!(ExecEvalSysVar(_, _, _, _));
pg_check_decl!(ExecAggInitGroup(_, _, _, _));
pg_check_decl!(ExecAggCopyTransValue(_, _, _, _, _, _));
pg_check_decl!(ExecEvalPreOrderedDistinctSingle(_, _));
pg_check_decl!(ExecEvalPreOrderedDistinctMulti(_, _));
pg_check_decl!(ExecEvalAggOrderedTransDatum(_, _, _));
pg_check_decl!(ExecEvalAggOrderedTransTuple(_, _, _));

/*
 * Use computed-goto-based opcode dispatch when computed gotos are available.
 * But use a separate symbol so that it's easy to adjust locally in this file
 * for development and testing.
 */
/*
 * #ifdef HAVE_COMPUTED_GOTO
 * #define EEO_USE_COMPUTED_GOTO
 * #endif
 *
 * PERF: the port is the configuration with EEO_USE_COMPUTED_GOTO (see the
 * port notes above).
 */

/*
 * Macros for opcode dispatch.
 *
 * EEO_SWITCH - just hides the switch if not in use.
 * EEO_CASE - labels the implementation of named expression step type.
 * EEO_DISPATCH - jump to the implementation of the step type for 'op'.
 * EEO_OPCODE - compute opcode required by used expression evaluation method.
 * EEO_NEXT - increment 'op' and jump to correct next step type.
 * EEO_JUMP - jump to the specified step number within the current expression.
 */
/* (PERF: functions, defined with ExprInterpContext below.) */

/// `fcinfo->args`: the address of the first element of the flexible array
/// member, to which the C array decays.
///
/// Goes through a raw pointer to the member so the result keeps the
/// provenance of the whole allocation.
#[inline(always)]
unsafe fn fcinfo_args(fcinfo: FunctionCallInfo) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>()
}

/*
 * ScalarArrayOpExprHashEntry
 * 		Hash table entry type used during EEOP_HASHED_SCALARARRAYOP
 */
#[repr(C)]
struct ScalarArrayOpExprHashEntry {
    key: Datum,
    status: uint32, /* hash status */
    hash: uint32,   /* hash value (cached) */
}

/* the layout of the C's struct, from a C program compiled against 19.0's headers */
const _: () = {
    assert!(size_of::<ScalarArrayOpExprHashEntry>() == 16);
    assert!(offset_of!(ScalarArrayOpExprHashEntry, key) == 0);
    assert!(offset_of!(ScalarArrayOpExprHashEntry, status) == 8);
    assert!(offset_of!(ScalarArrayOpExprHashEntry, hash) == 12);
};

/*
 * #define SH_PREFIX saophash
 * #define SH_ELEMENT_TYPE ScalarArrayOpExprHashEntry
 * #define SH_KEY_TYPE Datum
 * #define SH_SCOPE static inline
 * #define SH_DECLARE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).  The
 * parameters of the instantiation are the SimpleHash implementation on the
 * type saophash, at the SH_DEFINE block below; the table type the C's
 * SH_DECLARE gives is saophash_hash.  SH_SCOPE, SH_DECLARE and SH_DEFINE
 * have no counterpart.
 */
struct saophash;

/* struct saophash_hash */
type saophash_hash = SH_TYPE<saophash>;

/*
 * static bool saop_hash_element_match(struct saophash_hash *tb, Datum key1,
 *                                     Datum key2);
 * static uint32 saop_element_hash(struct saophash_hash *tb, Datum key);
 */

/*
 * ScalarArrayOpExprHashTable
 *		Hash table for EEOP_HASHED_SCALARARRAYOP
 */
#[repr(C)]
struct ScalarArrayOpExprHashTable {
    hashtab: *mut saophash_hash,                /* underlying hash table */
    op: *mut ExprEvalStep,                      /* struct ExprEvalStep *op */
    hash_finfo: FmgrInfo,                       /* function's lookup data */
    hash_fcinfo_data: FunctionCallInfoBaseData, /* arguments etc */
}

/* the layout of the C's struct, from a C program compiled against 19.0's headers */
const _: () = {
    assert!(size_of::<ScalarArrayOpExprHashTable>() == 96);
    assert!(offset_of!(ScalarArrayOpExprHashTable, hashtab) == 0);
    assert!(offset_of!(ScalarArrayOpExprHashTable, op) == 8);
    assert!(offset_of!(ScalarArrayOpExprHashTable, hash_finfo) == 16);
    assert!(offset_of!(ScalarArrayOpExprHashTable, hash_fcinfo_data) == 64);
};

/* Define parameters for ScalarArrayOpExpr hash table code generation. */
/*
 * #define SH_PREFIX saophash
 * #define SH_ELEMENT_TYPE ScalarArrayOpExprHashEntry
 * #define SH_KEY_TYPE Datum
 * #define SH_KEY key
 * #define SH_HASH_KEY(tb, key) saop_element_hash(tb, key)
 * #define SH_EQUAL(tb, a, b) saop_hash_element_match(tb, a, b)
 * #define SH_SCOPE static inline
 * #define SH_STORE_HASH
 * #define SH_GET_HASH(tb, a) a->hash
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * SH_FILLFACTOR, SH_GROW_MAX_DIB, SH_GROW_MAX_MOVE and
 * SH_GROW_MIN_FILLFACTOR are not defined: the trait's defaults are the
 * header's.  SH_USE_NONDEFAULT_ALLOCATOR is not defined either: the
 * default SH_ALLOCATE and SH_FREE.
 */
impl SimpleHash for saophash {
    type SH_ELEMENT_TYPE = ScalarArrayOpExprHashEntry;
    type SH_KEY_TYPE = Datum;

    const SH_STORE_HASH: bool = true;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"saophash_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"saophash_insert_hash_internal";

    /* SH_KEY key */
    unsafe fn SH_KEY(a: *mut ScalarArrayOpExprHashEntry) -> *mut Datum {
        &raw mut (*a).key
    }

    /*
     * The status member is a uint32.  The C compares it with the SH_STATUS
     * constants in unsigned int and assigns them to it; the conversion to
     * int here gives the same result of each comparison for every value.
     */
    unsafe fn SH_GET_STATUS(a: *mut ScalarArrayOpExprHashEntry) -> c_int {
        (*a).status as c_int
    }

    unsafe fn SH_SET_STATUS(a: *mut ScalarArrayOpExprHashEntry, status: SH_STATUS) {
        (*a).status = status as uint32;
    }

    /* SH_HASH_KEY(tb, key) saop_element_hash(tb, key) */
    unsafe fn SH_HASH_KEY(tb: *mut saophash_hash, key: Datum) -> uint32 {
        saop_element_hash(tb, key)
    }

    /* SH_EQUAL(tb, a, b) saop_hash_element_match(tb, a, b) */
    unsafe fn SH_EQUAL(tb: *mut saophash_hash, a: Datum, b: Datum) -> bool {
        saop_hash_element_match(tb, a, b)
    }

    /* SH_GET_HASH(tb, a) a->hash */
    #[allow(unused_variables)]
    unsafe fn SH_GET_HASH(
        tb: *mut saophash_hash,
        a: *mut ScalarArrayOpExprHashEntry,
    ) -> *mut uint32 {
        &raw mut (*a).hash
    }
}

/* the functions of the template that this file calls, by their C names */
unsafe fn saophash_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut saophash_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn saophash_insert(
    tb: *mut saophash_hash,
    key: Datum,
    found: *mut bool,
) -> *mut ScalarArrayOpExprHashEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn saophash_lookup(tb: *mut saophash_hash, key: Datum) -> *mut ScalarArrayOpExprHashEntry {
    SH_LOOKUP(tb, key)
}

/*
 * Prepare ExprState for interpreted execution.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReadyInterpretedExpr(state: *mut ExprState) {
    /* Ensure one-time interpreter setup has been done */
    ExecInitInterpreter();

    /* Simple validity checks on expression */
    Assert!((*state).steps_len >= 1);
    Assert!(
        (*(*state).steps.offset(((*state).steps_len - 1) as isize)).opcode
            == EEOP_DONE_RETURN as isize
            || (*(*state).steps.offset(((*state).steps_len - 1) as isize)).opcode
                == EEOP_DONE_NO_RETURN as isize
    );

    /*
     * Don't perform redundant initialization. This is unreachable in current
     * cases, but might be hit if there's additional expression evaluation
     * methods that rely on interpreted execution to work.
     */
    if ((*state).flags as c_int & EEO_FLAG_INTERPRETER_INITIALIZED) != 0 {
        return;
    }

    /*
     * First time through, check whether attribute matches Var.  Might not be
     * ok anymore, due to schema changes. We do that by setting up a callback
     * that does checking on the first call, which then sets the evalfunc
     * callback to the actual method of execution.
     */
    (*state).evalfunc = Some(ExecInterpExprStillValid);

    /* DIRECT_THREADED should not already be set */
    Assert!(((*state).flags as c_int & EEO_FLAG_DIRECT_THREADED) == 0);

    /*
     * There shouldn't be any errors before the expression is fully
     * initialized, and even if so, it'd lead to the expression being
     * abandoned.  So we can set the flag now and save some code.
     */
    (*state).flags = ((*state).flags as c_int | EEO_FLAG_INTERPRETER_INITIALIZED) as uint8;

    /*
     * Select fast-path evalfuncs for very simple expressions.  "Starting up"
     * the full interpreter is a measurable overhead for these, and these
     * patterns occur often enough to be worth optimizing.
     */
    if (*state).steps_len == 5 {
        let step0: ExprEvalOp = (*(*state).steps.add(0)).opcode as ExprEvalOp;
        let step1: ExprEvalOp = (*(*state).steps.add(1)).opcode as ExprEvalOp;
        let step2: ExprEvalOp = (*(*state).steps.add(2)).opcode as ExprEvalOp;
        let step3: ExprEvalOp = (*(*state).steps.add(3)).opcode as ExprEvalOp;

        if step0 == EEOP_INNER_FETCHSOME
            && step1 == EEOP_HASHDATUM_SET_INITVAL
            && step2 == EEOP_INNER_VAR
            && step3 == EEOP_HASHDATUM_NEXT32
        {
            /* (void *) ExecJustHashInnerVarWithIV */
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustHashInnerVarWithIV));
            return;
        }
    } else if (*state).steps_len == 4 {
        let step0: ExprEvalOp = (*(*state).steps.add(0)).opcode as ExprEvalOp;
        let step1: ExprEvalOp = (*(*state).steps.add(1)).opcode as ExprEvalOp;
        let step2: ExprEvalOp = (*(*state).steps.add(2)).opcode as ExprEvalOp;

        if step0 == EEOP_OUTER_FETCHSOME && step1 == EEOP_OUTER_VAR && step2 == EEOP_HASHDATUM_FIRST
        {
            /* (void *) ExecJustHashOuterVar */
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustHashOuterVar));
            return;
        } else if step0 == EEOP_INNER_FETCHSOME
            && step1 == EEOP_INNER_VAR
            && step2 == EEOP_HASHDATUM_FIRST
        {
            /* (void *) ExecJustHashInnerVar */
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustHashInnerVar));
            return;
        } else if step0 == EEOP_OUTER_FETCHSOME
            && step1 == EEOP_OUTER_VAR
            && step2 == EEOP_HASHDATUM_FIRST_STRICT
        {
            /* (void *) ExecJustHashOuterVarStrict */
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustHashOuterVarStrict));
            return;
        }
    } else if (*state).steps_len == 3 {
        let step0: ExprEvalOp = (*(*state).steps.add(0)).opcode as ExprEvalOp;
        let step1: ExprEvalOp = (*(*state).steps.add(1)).opcode as ExprEvalOp;

        if step0 == EEOP_INNER_FETCHSOME && step1 == EEOP_INNER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustInnerVar));
            return;
        } else if step0 == EEOP_OUTER_FETCHSOME && step1 == EEOP_OUTER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustOuterVar));
            return;
        } else if step0 == EEOP_SCAN_FETCHSOME && step1 == EEOP_SCAN_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustScanVar));
            return;
        } else if step0 == EEOP_INNER_FETCHSOME && step1 == EEOP_ASSIGN_INNER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustAssignInnerVar));
            return;
        } else if step0 == EEOP_OUTER_FETCHSOME && step1 == EEOP_ASSIGN_OUTER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustAssignOuterVar));
            return;
        } else if step0 == EEOP_SCAN_FETCHSOME && step1 == EEOP_ASSIGN_SCAN_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustAssignScanVar));
            return;
        } else if step0 == EEOP_CASE_TESTVAL
            && (step1 == EEOP_FUNCEXPR_STRICT
                || step1 == EEOP_FUNCEXPR_STRICT_1
                || step1 == EEOP_FUNCEXPR_STRICT_2)
        {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustApplyFuncToCase));
            return;
        } else if step0 == EEOP_INNER_VAR && step1 == EEOP_HASHDATUM_FIRST {
            /* (void *) ExecJustHashInnerVarVirt */
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustHashInnerVarVirt));
            return;
        } else if step0 == EEOP_OUTER_VAR && step1 == EEOP_HASHDATUM_FIRST {
            /* (void *) ExecJustHashOuterVarVirt */
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustHashOuterVarVirt));
            return;
        }
    } else if (*state).steps_len == 2 {
        let step0: ExprEvalOp = (*(*state).steps.add(0)).opcode as ExprEvalOp;

        if step0 == EEOP_CONST {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustConst));
            return;
        } else if step0 == EEOP_INNER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustInnerVarVirt));
            return;
        } else if step0 == EEOP_OUTER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustOuterVarVirt));
            return;
        } else if step0 == EEOP_SCAN_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustScanVarVirt));
            return;
        } else if step0 == EEOP_ASSIGN_INNER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustAssignInnerVarVirt));
            return;
        } else if step0 == EEOP_ASSIGN_OUTER_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustAssignOuterVarVirt));
            return;
        } else if step0 == EEOP_ASSIGN_SCAN_VAR {
            (*state).evalfunc_private =
                transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecJustAssignScanVarVirt));
            return;
        }
    }

    /* #if defined(EEO_USE_COMPUTED_GOTO) */

    /*
     * In the direct-threaded implementation, replace each opcode with the
     * address to jump to.  (Use ExecEvalStepOp() to get back the opcode.)
     *
     * PERF: the C's EEO_USE_COMPUTED_GOTO code; the address is that of the
     * step function (see the notes above ExprInterpContext).
     */
    let mut off: c_int = 0;
    while off < (*state).steps_len {
        let op: *mut ExprEvalStep = (*state).steps.offset(off as isize);

        /*
         * op->opcode = EEO_OPCODE(op->opcode);
         *
         * PERF: or the step function of a fused sequence that starts at op
         * (see EEO_FUSIONS).
         */
        (*op).opcode = EEO_STEPFUNC(state, off);
        off += 1;
    }

    (*state).flags = ((*state).flags as c_int | EEO_FLAG_DIRECT_THREADED) as uint8;

    /* #endif							(* EEO_USE_COMPUTED_GOTO *) */

    (*state).evalfunc_private = transmute::<ExprStateEvalFunc, *mut c_void>(Some(ExecInterpExpr));
}

/*
 * PERF: the C is built with EEO_USE_COMPUTED_GOTO wherever the compiler
 * has labels as values (gcc and clang, so every 19.0 build that matters),
 * and dispatches with one indirect jump at the end of each step's code.
 * Until this change the port was the switch configuration, whose every
 * step ends in a jump back to one shared dispatch block (load the opcode,
 * load the jump table entry, one shared indirect branch), measurably
 * slower than 19.0.  Stable Rust has no computed goto, so this is the
 * direct-threaded configuration built from functions: each EEO_CASE is a
 * step function CASE_EEOP_*, op->opcode holds the step function's address
 * (EEO_OPCODE, done at the end of ExecReadyInterpretedExpr, with
 * EEO_FLAG_DIRECT_THREADED set as the C sets it), and EEO_DISPATCH() is a
 * call of op->opcode in tail position, which LLVM turns into the C's
 * "goto *op->opcode": an indirect branch, without a call or a new stack
 * frame.  What ExecInterpExpr's locals are in the C lives in an
 * ExprInterpContext in ExecInterpExpr's frame, and each step function gets
 * the step and a pointer to it.  The steps run in the same order with the
 * same code as before, so the results, the errors and the order of the
 * errors are the C's.
 *
 * A step function must leave by EEO_NEXT() or EEO_JUMP() in tail position
 * (or return the expression's value), and must not hold the address of a
 * local of its own across that call, else LLVM cannot make it a jump and
 * each step would take a stack frame; cassert builds check the stack
 * pointer at every dispatch (EEO_CHECK_STACK).  Code that needs such a
 * local goes into a function of its own, as the C's helpers already are.
 */

/*
 * PERF: ExecInterpExpr's locals in the C, plus state->steps for EEO_JUMP,
 * shared by the step functions of one evaluation.
 */
#[repr(C)]
struct ExprInterpContext {
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
    steps: *mut ExprEvalStep,
    resultslot: *mut TupleTableSlot,
    innerslot: *mut TupleTableSlot,
    outerslot: *mut TupleTableSlot,
    scanslot: *mut TupleTableSlot,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
}

/* PERF: the type of a step function, CASE_EEOP_* (EEO_CASE). */
type ExprEvalStepFunc = unsafe fn(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum;

/* struct for jump target -> opcode lookup table */
#[repr(C)]
#[derive(Clone, Copy)]
struct ExprEvalOpLookup {
    opcode: *const c_void,
    op: ExprEvalOp,
}

/* to make dispatch_table accessible outside ExecInterpExpr() */
/*
 * PERF: in the C a pointer that ExecInitInterpreter sets from
 * ExecInterpExpr(NULL, NULL, NULL); here the table itself, a constant,
 * at the end of the step functions.  dispatch_table_ready stands for the
 * C's "dispatch_table == NULL" test of whether the reverse table is built.
 */
static mut dispatch_table_ready: bool = false;

/* jump target -> opcode lookup table */
/* PERF: and one entry for each fused sequence, see EEO_FUSIONS */
static mut reverse_dispatch_table: [ExprEvalOpLookup; EEO_NLOOKUP] = [ExprEvalOpLookup {
    opcode: null_mut(),
    op: EEOP_DONE_RETURN,
}; EEO_NLOOKUP];

const EEO_NLOOKUP: usize = EEOP_LAST as usize + EEO_NFUSIONS;

/*
 * PERF: reverse_dispatch_table hashed by address (open addressing, linear
 * probing), built with it by ExecInitInterpreter: each entry is an index in
 * reverse_dispatch_table plus one, or 0 for an empty slot.  ExecEvalStepOp
 * runs for every step of every expression when it is first evaluated
 * (CheckExprStillValid), where the C's bsearch() takes eight probes.
 */
const EEO_NHASH: usize = 2048;

static mut reverse_dispatch_hash: [u16; EEO_NHASH] = [0; EEO_NHASH];

/* PERF: at most half full, and every index fits in a u16 */
const _: () = assert!(EEO_NLOOKUP < EEO_NHASH / 2);

#[inline(always)]
fn EEO_HASH(opcode: *const c_void) -> usize {
    let addr: usize = opcode as usize;

    ((addr >> 2) ^ (addr >> 12)) & (EEO_NHASH - 1)
}

/*
 * EEO_DISPATCH(): goto *((void *) op->opcode).  A call of the step
 * function in tail position, compiled as an indirect branch.
 */
#[inline(always)]
unsafe fn EEO_DISPATCH(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let stepfunc: ExprEvalStepFunc;

    EEO_CHECK_STACK(ctx);
    stepfunc = transmute::<isize, ExprEvalStepFunc>((*op).opcode);
    stepfunc(op, ctx)
}

/* EEO_NEXT(): op++; EEO_DISPATCH(); */
#[inline(always)]
unsafe fn EEO_NEXT(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    EEO_DISPATCH(op.add(1), ctx)
}

/* EEO_JUMP(stepno): op = &state->steps[stepno]; EEO_DISPATCH(); */
#[inline(always)]
unsafe fn EEO_JUMP(ctx: *const ExprInterpContext, stepno: c_int) -> Datum {
    EEO_DISPATCH((*ctx).steps.offset(stepno as isize), ctx)
}

/*
 * PERF: fused steps.
 *
 * In the C every step runs in ExecInterpExpr's one frame.  Here a step
 * function that calls out (a function, a hash function, a transition
 * function, a slot's getsomeattrs) sets up a frame of its own for the call,
 * and every step ends in a dispatch.  For the step sequences that are
 * common (a Var compared with a constant in a qual, nested operators, the
 * grouping equality, an aggregate's transition steps, the last step before
 * EEOP_DONE_*), ExecReadyInterpretedExpr gives the first step of the
 * sequence a step function that runs the whole sequence in one frame and
 * then dispatches to the step after it: EEO_FUSIONS lists them.  Each
 * fused function is built from the steps' own code (the CASE_EEOP_*
 * functions that take a continuation K), so it does exactly what the steps
 * do one after the other; a step that jumps (EEO_JUMP) leaves the sequence
 * there, as it would.  Every step keeps its own step function too (or one
 * fused with its own successors), so a jump to a step in the middle of a
 * sequence runs that step as before.  ExecEvalStepOp() maps a fused
 * function to the opcode of its first step.  (A "sequence" of one step is
 * the step function made for a kernel, see EEO_KERNEL2.)
 */

/* PERF: what a step does after its own code: EEO_NEXT() */
trait EEONext {
    unsafe fn next(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum;
}

/* PERF: EEO_DISPATCH() to the step at op */
struct EEODispatch;

impl EEONext for EEODispatch {
    #[inline(always)]
    unsafe fn next(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
        EEO_DISPATCH(op, ctx)
    }
}

/* PERF: run step S's code for the step at op, then continue with K */
struct EEOThen<S, K>(PhantomData<(S, K)>);

impl<S: EEOStep, K: EEONext> EEONext for EEOThen<S, K> {
    #[inline(always)]
    unsafe fn next(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
        S::run::<K>(op, ctx)
    }
}

/* EEO_NEXT() of a step that can be fused: op++, then K */
#[inline(always)]
unsafe fn EEO_NEXT_THEN<K: EEONext>(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    K::next(op.add(1), ctx)
}

/* PERF: a step that can be fused: its opcode, and its code */
trait EEOStep {
    const OP: ExprEvalOp;
    /* PERF: the kernel the step is made for, see EEO_STEP_KERNEL */
    const KERNEL: u8 = EEO_K_NONE;
    unsafe fn run<K: EEONext>(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum;
}

/* PERF: EEOStep for CASE_EEOP_<name>, as the type <name> */
macro_rules! eeo_step {
    ($($name:ident = $opcode:ident, $func:ident;)*) => {
        $(
            struct $name;

            impl EEOStep for $name {
                const OP: ExprEvalOp = $opcode;

                #[inline(always)]
                unsafe fn run<K: EEONext>(
                    op: *mut ExprEvalStep,
                    ctx: *const ExprInterpContext,
                ) -> Datum {
                    $func::<K>(op, ctx)
                }
            }
        )*
    };
}

eeo_step! {
    S_INNER_FETCHSOME = EEOP_INNER_FETCHSOME, CASE_EEOP_INNER_FETCHSOME;
    S_OUTER_FETCHSOME = EEOP_OUTER_FETCHSOME, CASE_EEOP_OUTER_FETCHSOME;
    S_SCAN_FETCHSOME = EEOP_SCAN_FETCHSOME, CASE_EEOP_SCAN_FETCHSOME;
    S_INNER_VAR = EEOP_INNER_VAR, CASE_EEOP_INNER_VAR;
    S_OUTER_VAR = EEOP_OUTER_VAR, CASE_EEOP_OUTER_VAR;
    S_SCAN_VAR = EEOP_SCAN_VAR, CASE_EEOP_SCAN_VAR;
    S_ASSIGN_OUTER_VAR = EEOP_ASSIGN_OUTER_VAR, CASE_EEOP_ASSIGN_OUTER_VAR;
    S_ASSIGN_SCAN_VAR = EEOP_ASSIGN_SCAN_VAR, CASE_EEOP_ASSIGN_SCAN_VAR;
    S_ASSIGN_TMP = EEOP_ASSIGN_TMP, CASE_EEOP_ASSIGN_TMP;
    S_ASSIGN_TMP_MAKE_RO = EEOP_ASSIGN_TMP_MAKE_RO, CASE_EEOP_ASSIGN_TMP_MAKE_RO;
    S_FUNCEXPR_STRICT_1 = EEOP_FUNCEXPR_STRICT_1, CASE_EEOP_FUNCEXPR_STRICT_1;
    S_FUNCEXPR_STRICT_2 = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2;
    S_QUAL = EEOP_QUAL, CASE_EEOP_QUAL;
    S_JUMP = EEOP_JUMP, CASE_EEOP_JUMP;
    S_JUMP_IF_NOT_TRUE = EEOP_JUMP_IF_NOT_TRUE, CASE_EEOP_JUMP_IF_NOT_TRUE;
    S_JUMP_IF_NOT_NULL = EEOP_JUMP_IF_NOT_NULL, CASE_EEOP_JUMP_IF_NOT_NULL;
    S_NOT_DISTINCT = EEOP_NOT_DISTINCT, CASE_EEOP_NOT_DISTINCT;
    S_NULLIF = EEOP_NULLIF, CASE_EEOP_NULLIF;
    S_DONE_RETURN = EEOP_DONE_RETURN, CASE_EEOP_DONE_RETURN;
    S_DONE_NO_RETURN = EEOP_DONE_NO_RETURN, CASE_EEOP_DONE_NO_RETURN;
    S_HASHDATUM_FIRST = EEOP_HASHDATUM_FIRST, CASE_EEOP_HASHDATUM_FIRST;
    S_HASHDATUM_FIRST_STRICT = EEOP_HASHDATUM_FIRST_STRICT, CASE_EEOP_HASHDATUM_FIRST_STRICT;
    S_HASHDATUM_NEXT32 = EEOP_HASHDATUM_NEXT32, CASE_EEOP_HASHDATUM_NEXT32;
    S_AGG_STRICT_INPUT_CHECK_ARGS_1 =
        EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1, CASE_EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1;
    S_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL;
    S_AGG_PLAIN_TRANS_STRICT_BYVAL =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL;
    S_AGG_PLAIN_TRANS_BYVAL = EEOP_AGG_PLAIN_TRANS_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_BYVAL;
    S_AGG_PLAIN_TRANS_INIT_STRICT_BYREF =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF;
    S_AGG_PLAIN_TRANS_STRICT_BYREF =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYREF, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYREF;
    S_PARAM_CALLBACK = EEOP_PARAM_CALLBACK, CASE_EEOP_PARAM_CALLBACK;
    S_AGGREF = EEOP_AGGREF, CASE_EEOP_AGGREF;
    S_CASE_TESTVAL_EXT = EEOP_CASE_TESTVAL_EXT, CASE_EEOP_CASE_TESTVAL_EXT;
}

/*
 * PERF: EEOStep for the step function of an opcode made for a built-in
 * function's kernel (see EEO_KERNEL2), as the type <name>
 */
macro_rules! eeo_kernel_step {
    ($($name:ident = $opcode:ident, $func:ident, $kernel:ident;)*) => {
        $(
            struct $name;

            impl EEOStep for $name {
                const OP: ExprEvalOp = $opcode;
                const KERNEL: u8 = $kernel;

                #[inline(always)]
                unsafe fn run<K: EEONext>(
                    op: *mut ExprEvalStep,
                    ctx: *const ExprInterpContext,
                ) -> Datum {
                    $func::<$kernel, K>(op, ctx)
                }
            }
        )*
    };
}

eeo_kernel_step! {
    S_FN2_INT4EQ = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4EQ;
    S_FN2_INT4NE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4NE;
    S_FN2_INT4LT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4LT;
    S_FN2_INT4LE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4LE;
    S_FN2_INT4GT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4GT;
    S_FN2_INT4GE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4GE;
    S_FN2_INT4PL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4PL;
    S_FN2_INT4MI = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4MI;
    S_FN2_INT4MUL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4MUL;
    S_FN2_INT4DIV = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4DIV;
    S_FN2_INT4MOD = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4MOD;
    S_FN2_INT4LARGER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4LARGER;
    S_FN2_INT4SMALLER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT4SMALLER;
    S_FN2_INT8EQ = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8EQ;
    S_FN2_INT8NE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8NE;
    S_FN2_INT8LT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8LT;
    S_FN2_INT8LE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8LE;
    S_FN2_INT8GT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8GT;
    S_FN2_INT8GE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8GE;
    S_FN2_INT8PL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8PL;
    S_FN2_INT8MI = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8MI;
    S_FN2_INT8MUL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8MUL;
    S_FN2_INT8LARGER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8LARGER;
    S_FN2_INT8SMALLER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT8SMALLER;
    S_FN2_INT84EQ = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84EQ;
    S_FN2_INT84NE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84NE;
    S_FN2_INT84LT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84LT;
    S_FN2_INT84LE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84LE;
    S_FN2_INT84GT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84GT;
    S_FN2_INT84GE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84GE;
    S_FN2_INT84PL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84PL;
    S_FN2_INT84MI = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT84MI;
    S_FN2_INT48EQ = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT48EQ;
    S_FN2_INT48NE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT48NE;
    S_FN2_INT48LT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT48LT;
    S_FN2_INT48LE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT48LE;
    S_FN2_INT48GT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT48GT;
    S_FN2_INT48GE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT48GE;
    S_FN2_FLOAT8EQ = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8EQ;
    S_FN2_FLOAT8NE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8NE;
    S_FN2_FLOAT8LT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8LT;
    S_FN2_FLOAT8LE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8LE;
    S_FN2_FLOAT8GT = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8GT;
    S_FN2_FLOAT8GE = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8GE;
    S_FN2_FLOAT8PL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8PL;
    S_FN2_FLOAT8MI = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8MI;
    S_FN2_FLOAT8MUL = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8MUL;
    S_FN2_FLOAT8LARGER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8LARGER;
    S_FN2_FLOAT8SMALLER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_FLOAT8SMALLER;
    S_FN2_INT2LARGER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT2LARGER;
    S_FN2_INT2SMALLER = EEOP_FUNCEXPR_STRICT_2, CASE_EEOP_FUNCEXPR_STRICT_2_K, EEO_K_INT2SMALLER;
    S_FN1_INT4UM = EEOP_FUNCEXPR_STRICT_1, CASE_EEOP_FUNCEXPR_STRICT_1_K, EEO_K_INT4UM;
    S_FN1_INT8UM = EEOP_FUNCEXPR_STRICT_1, CASE_EEOP_FUNCEXPR_STRICT_1_K, EEO_K_INT8UM;
    S_FN1_INT8_INT4 = EEOP_FUNCEXPR_STRICT_1, CASE_EEOP_FUNCEXPR_STRICT_1_K, EEO_K_INT8_INT4;
    S_FN1_INT4_INT8 = EEOP_FUNCEXPR_STRICT_1, CASE_EEOP_FUNCEXPR_STRICT_1_K, EEO_K_INT4_INT8;
    S_FN1_FLOAT8_INT4 = EEOP_FUNCEXPR_STRICT_1, CASE_EEOP_FUNCEXPR_STRICT_1_K, EEO_K_FLOAT8_INT4;
    S_TRANS_ISB_INT8INC =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT8INC;
    S_TRANS_ISB_INT8PL =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT8PL;
    S_TRANS_ISB_FLOAT8PL =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_FLOAT8PL;
    S_TRANS_ISB_INT4LARGER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT4LARGER;
    S_TRANS_ISB_INT4SMALLER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT4SMALLER;
    S_TRANS_ISB_INT8LARGER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT8LARGER;
    S_TRANS_ISB_INT8SMALLER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT8SMALLER;
    S_TRANS_ISB_INT2LARGER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT2LARGER;
    S_TRANS_ISB_INT2SMALLER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_INT2SMALLER;
    S_TRANS_ISB_FLOAT8LARGER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_FLOAT8LARGER;
    S_TRANS_ISB_FLOAT8SMALLER =
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K, EEO_K_FLOAT8SMALLER;
    S_TRANS_SB_INT8INC =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT8INC;
    S_TRANS_SB_INT8PL =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT8PL;
    S_TRANS_SB_FLOAT8PL =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_FLOAT8PL;
    S_TRANS_SB_INT4LARGER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT4LARGER;
    S_TRANS_SB_INT4SMALLER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT4SMALLER;
    S_TRANS_SB_INT8LARGER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT8LARGER;
    S_TRANS_SB_INT8SMALLER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT8SMALLER;
    S_TRANS_SB_INT2LARGER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT2LARGER;
    S_TRANS_SB_INT2SMALLER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_INT2SMALLER;
    S_TRANS_SB_FLOAT8LARGER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_FLOAT8LARGER;
    S_TRANS_SB_FLOAT8SMALLER =
        EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K, EEO_K_FLOAT8SMALLER;
    S_TRANS_BV_INT4_SUM = EEOP_AGG_PLAIN_TRANS_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_BYVAL_K, EEO_K_INT4_SUM;
    S_TRANS_BV_INT2_SUM = EEOP_AGG_PLAIN_TRANS_BYVAL, CASE_EEOP_AGG_PLAIN_TRANS_BYVAL_K, EEO_K_INT2_SUM;
}

/* PERF: the step function of a fused sequence of one to four steps */
/* (PERF: of one step: a step function made for a kernel) */
unsafe fn EEO_FUSED1<A: EEOStep>(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    A::run::<EEODispatch>(op, ctx)
}

unsafe fn EEO_FUSED2<A: EEOStep, B: EEOStep>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    A::run::<EEOThen<B, EEODispatch>>(op, ctx)
}

unsafe fn EEO_FUSED3<A: EEOStep, B: EEOStep, C: EEOStep>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    A::run::<EEOThen<B, EEOThen<C, EEODispatch>>>(op, ctx)
}

unsafe fn EEO_FUSED4<A: EEOStep, B: EEOStep, C: EEOStep, D: EEOStep>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    A::run::<EEOThen<B, EEOThen<C, EEOThen<D, EEODispatch>>>>(op, ctx)
}

/* PERF: one fused sequence: its opcodes and its step function */
struct EEOFusion {
    ops: [ExprEvalOp; 4],
    kernels: [u8; 4],
    nops: usize,
    func: ExprEvalStepFunc,
}

const fn fuse1<A: EEOStep>() -> EEOFusion {
    EEOFusion {
        ops: [A::OP, EEOP_LAST, EEOP_LAST, EEOP_LAST],
        kernels: [A::KERNEL, EEO_K_NONE, EEO_K_NONE, EEO_K_NONE],
        nops: 1,
        func: EEO_FUSED1::<A>,
    }
}

const fn fuse2<A: EEOStep, B: EEOStep>() -> EEOFusion {
    EEOFusion {
        ops: [A::OP, B::OP, EEOP_LAST, EEOP_LAST],
        kernels: [A::KERNEL, B::KERNEL, EEO_K_NONE, EEO_K_NONE],
        nops: 2,
        func: EEO_FUSED2::<A, B>,
    }
}

const fn fuse3<A: EEOStep, B: EEOStep, C: EEOStep>() -> EEOFusion {
    EEOFusion {
        ops: [A::OP, B::OP, C::OP, EEOP_LAST],
        kernels: [A::KERNEL, B::KERNEL, C::KERNEL, EEO_K_NONE],
        nops: 3,
        func: EEO_FUSED3::<A, B, C>,
    }
}

const fn fuse4<A: EEOStep, B: EEOStep, C: EEOStep, D: EEOStep>() -> EEOFusion {
    EEOFusion {
        ops: [A::OP, B::OP, C::OP, D::OP],
        kernels: [A::KERNEL, B::KERNEL, C::KERNEL, D::KERNEL],
        nops: 4,
        func: EEO_FUSED4::<A, B, C, D>,
    }
}

/*
 * PERF: the fused sequences, sorted by the opcode of their first step and,
 * for one first step, longest first (the build checks both).
 * ExecReadyInterpretedExpr gives each step the longest sequence that starts
 * with it, else its own step function.  A sequence matches only steps with
 * its kernels (see EEO_KERNEL2): EEO_K_NONE where a step is the opcode's
 * own, the kernel of the S_FN1_*, S_FN2_* and S_TRANS_* steps.  Each
 * kernel step has a sequence of one step (fuse1), which a step with that
 * kernel gets where no longer sequence matches; the sequences of more steps
 * with kernels are the common shapes (a comparison in a qual, an
 * aggregate's input and transition, arithmetic on a column).
 */
#[rustfmt::skip]
static EEO_FUSIONS: [EEOFusion; EEO_NFUSIONS] = [
    fuse3::<S_INNER_FETCHSOME, S_OUTER_FETCHSOME, S_INNER_VAR>(),
    fuse3::<S_INNER_FETCHSOME, S_OUTER_FETCHSOME, S_OUTER_VAR>(),
    fuse3::<S_INNER_FETCHSOME, S_INNER_VAR, S_HASHDATUM_FIRST>(),
    fuse4::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FUNCEXPR_STRICT_2>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_AGG_PLAIN_TRANS_BYVAL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_AGG_PLAIN_TRANS_STRICT_BYVAL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT4PL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT4MI>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT4MUL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT4DIV>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT4MOD>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT8PL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT8MI>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT8MUL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT84PL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_INT84MI>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_FLOAT8PL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_FLOAT8MI>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_FN2_FLOAT8MUL>(),
    fuse3::<S_OUTER_FETCHSOME, S_OUTER_VAR, S_TRANS_BV_INT4_SUM>(),
    fuse2::<S_OUTER_FETCHSOME, S_OUTER_VAR>(),
    fuse2::<S_OUTER_FETCHSOME, S_ASSIGN_OUTER_VAR>(),
    fuse2::<S_OUTER_FETCHSOME, S_AGG_PLAIN_TRANS_STRICT_BYVAL>(),
    fuse2::<S_OUTER_FETCHSOME, S_TRANS_SB_INT8INC>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FUNCEXPR_STRICT_2, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT4EQ, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT4NE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT4LT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT4LE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT4GT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT4GE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT8EQ, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT8NE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT8LT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT8LE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT8GT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT8GE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT84EQ, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT84NE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT84LT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT84LE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT84GT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT84GE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT48EQ, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT48NE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT48LT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT48LE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT48GT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_INT48GE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_FLOAT8EQ, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_FLOAT8NE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_FLOAT8LT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_FLOAT8LE, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_FLOAT8GT, S_QUAL>(),
    fuse4::<S_SCAN_FETCHSOME, S_SCAN_VAR, S_FN2_FLOAT8GE, S_QUAL>(),
    fuse2::<S_SCAN_FETCHSOME, S_SCAN_VAR>(),
    fuse2::<S_SCAN_FETCHSOME, S_ASSIGN_SCAN_VAR>(),
    fuse4::<S_INNER_VAR, S_OUTER_VAR, S_NOT_DISTINCT, S_QUAL>(),
    fuse4::<S_INNER_VAR, S_OUTER_VAR, S_FN2_INT4EQ, S_QUAL>(),
    fuse4::<S_INNER_VAR, S_OUTER_VAR, S_FN2_INT8EQ, S_QUAL>(),
    fuse4::<S_INNER_VAR, S_OUTER_VAR, S_FN2_INT84EQ, S_QUAL>(),
    fuse4::<S_INNER_VAR, S_OUTER_VAR, S_FN2_INT48EQ, S_QUAL>(),
    fuse4::<S_INNER_VAR, S_OUTER_VAR, S_FN2_FLOAT8EQ, S_QUAL>(),
    fuse3::<S_INNER_VAR, S_FN2_INT4EQ, S_QUAL>(),
    fuse3::<S_INNER_VAR, S_FN2_INT8EQ, S_QUAL>(),
    fuse3::<S_INNER_VAR, S_FN2_INT84EQ, S_QUAL>(),
    fuse3::<S_INNER_VAR, S_FN2_INT48EQ, S_QUAL>(),
    fuse3::<S_INNER_VAR, S_FN2_FLOAT8EQ, S_QUAL>(),
    fuse2::<S_INNER_VAR, S_OUTER_VAR>(),
    fuse2::<S_INNER_VAR, S_FUNCEXPR_STRICT_2>(),
    fuse2::<S_INNER_VAR, S_HASHDATUM_NEXT32>(),
    fuse2::<S_INNER_VAR, S_HASHDATUM_FIRST>(),
    fuse4::<S_OUTER_VAR, S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2, S_JUMP_IF_NOT_TRUE>(),
    fuse4::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4EQ, S_QUAL>(),
    fuse4::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8EQ, S_QUAL>(),
    fuse4::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84EQ, S_QUAL>(),
    fuse4::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48EQ, S_QUAL>(),
    fuse4::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8EQ, S_QUAL>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FUNCEXPR_STRICT_2>(),
    fuse3::<S_OUTER_VAR, S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2>(),
    fuse3::<S_OUTER_VAR, S_FUNCEXPR_STRICT_2, S_QUAL>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_STRICT_BYVAL>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_STRICT_BYREF>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_INIT_STRICT_BYREF>(),
    fuse3::<S_OUTER_VAR, S_FUNCEXPR_STRICT_1, S_JUMP>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4EQ>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4NE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4LT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4LE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4GT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT4GE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8EQ>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8NE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8LT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8LE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8GT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT8GE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84EQ>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84NE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84LT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84LE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84GT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT84GE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48EQ>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48NE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48LT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48LE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48GT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_INT48GE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8EQ>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8NE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8LT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8LE>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8GT>(),
    fuse3::<S_OUTER_VAR, S_INNER_VAR, S_FN2_FLOAT8GE>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_SB_INT8INC>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_INT4LARGER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_INT4SMALLER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_INT8LARGER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_INT8SMALLER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_INT2LARGER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_INT2SMALLER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_FLOAT8LARGER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_FLOAT8SMALLER>(),
    fuse3::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_TRANS_ISB_FLOAT8PL>(),
    fuse2::<S_OUTER_VAR, S_FUNCEXPR_STRICT_2>(),
    fuse2::<S_OUTER_VAR, S_FUNCEXPR_STRICT_1>(),
    fuse2::<S_OUTER_VAR, S_HASHDATUM_FIRST_STRICT>(),
    fuse2::<S_OUTER_VAR, S_HASHDATUM_FIRST>(),
    fuse2::<S_OUTER_VAR, S_AGG_PLAIN_TRANS_BYVAL>(),
    fuse2::<S_OUTER_VAR, S_AGG_STRICT_INPUT_CHECK_ARGS_1>(),
    fuse2::<S_OUTER_VAR, S_NULLIF>(),
    fuse2::<S_OUTER_VAR, S_JUMP>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT4PL>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT4MI>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT4MUL>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT4DIV>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT4MOD>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT8PL>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT8MI>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT8MUL>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT84PL>(),
    fuse2::<S_OUTER_VAR, S_FN2_INT84MI>(),
    fuse2::<S_OUTER_VAR, S_FN2_FLOAT8PL>(),
    fuse2::<S_OUTER_VAR, S_FN2_FLOAT8MI>(),
    fuse2::<S_OUTER_VAR, S_FN2_FLOAT8MUL>(),
    fuse2::<S_OUTER_VAR, S_TRANS_BV_INT4_SUM>(),
    fuse2::<S_OUTER_VAR, S_TRANS_BV_INT2_SUM>(),
    fuse4::<S_SCAN_VAR, S_FUNCEXPR_STRICT_2, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT4EQ, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT4NE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT4LT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT4LE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT4GT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT4GE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT8EQ, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT8NE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT8LT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT8LE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT8GT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT8GE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT84EQ, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT84NE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT84LT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT84LE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT84GT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT84GE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT48EQ, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT48NE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT48LT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT48LE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT48GT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_INT48GE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_FLOAT8EQ, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_FLOAT8NE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_FLOAT8LT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_FLOAT8LE, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_FLOAT8GT, S_QUAL, S_DONE_RETURN>(),
    fuse4::<S_SCAN_VAR, S_FN2_FLOAT8GE, S_QUAL, S_DONE_RETURN>(),
    fuse3::<S_SCAN_VAR, S_FUNCEXPR_STRICT_2, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FUNCEXPR_STRICT_2, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4EQ, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4NE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4LT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4LE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4GT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4GE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8EQ, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8NE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8LT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8LE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8GT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8GE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84EQ, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84NE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84LT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84LE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84GT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84GE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT48EQ, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT48NE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT48LT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT48LE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT48GT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT48GE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8EQ, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8NE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8LT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8LE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8GT, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8GE, S_QUAL>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4PL, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4MI, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4MUL, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4DIV, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT4MOD, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8PL, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8MI, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT8MUL, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84PL, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_INT84MI, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8PL, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8MI, S_ASSIGN_TMP>(),
    fuse3::<S_SCAN_VAR, S_FN2_FLOAT8MUL, S_ASSIGN_TMP>(),
    fuse2::<S_SCAN_VAR, S_FUNCEXPR_STRICT_2>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT4PL>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT4MI>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT4MUL>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT4DIV>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT4MOD>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT8PL>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT8MI>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT8MUL>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT84PL>(),
    fuse2::<S_SCAN_VAR, S_FN2_INT84MI>(),
    fuse2::<S_SCAN_VAR, S_FN2_FLOAT8PL>(),
    fuse2::<S_SCAN_VAR, S_FN2_FLOAT8MI>(),
    fuse2::<S_SCAN_VAR, S_FN2_FLOAT8MUL>(),
    fuse2::<S_ASSIGN_OUTER_VAR, S_DONE_NO_RETURN>(),
    fuse2::<S_ASSIGN_SCAN_VAR, S_DONE_NO_RETURN>(),
    fuse2::<S_ASSIGN_SCAN_VAR, S_SCAN_VAR>(),
    fuse2::<S_ASSIGN_SCAN_VAR, S_ASSIGN_SCAN_VAR>(),
    fuse2::<S_ASSIGN_TMP, S_DONE_NO_RETURN>(),
    fuse2::<S_ASSIGN_TMP_MAKE_RO, S_DONE_NO_RETURN>(),
    fuse2::<S_FUNCEXPR_STRICT_1, S_DONE_RETURN>(),
    fuse2::<S_FUNCEXPR_STRICT_1, S_AGG_PLAIN_TRANS_BYVAL>(),
    fuse2::<S_FUNCEXPR_STRICT_1, S_JUMP>(),
    fuse2::<S_FN1_INT4UM, S_DONE_RETURN>(),
    fuse2::<S_FN1_INT8UM, S_DONE_RETURN>(),
    fuse2::<S_FN1_INT8_INT4, S_DONE_RETURN>(),
    fuse2::<S_FN1_INT4_INT8, S_DONE_RETURN>(),
    fuse2::<S_FN1_FLOAT8_INT4, S_DONE_RETURN>(),
    fuse1::<S_FN1_INT4UM>(),
    fuse1::<S_FN1_INT8UM>(),
    fuse1::<S_FN1_INT8_INT4>(),
    fuse1::<S_FN1_INT4_INT8>(),
    fuse1::<S_FN1_FLOAT8_INT4>(),
    fuse3::<S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2, S_JUMP_IF_NOT_TRUE>(),
    fuse3::<S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2, S_QUAL>(),
    fuse3::<S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2, S_AGG_PLAIN_TRANS_BYVAL>(),
    fuse3::<S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2, S_DONE_RETURN>(),
    fuse2::<S_FUNCEXPR_STRICT_2, S_DONE_RETURN>(),
    fuse2::<S_FUNCEXPR_STRICT_2, S_FUNCEXPR_STRICT_2>(),
    fuse2::<S_FUNCEXPR_STRICT_2, S_QUAL>(),
    fuse2::<S_FUNCEXPR_STRICT_2, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FUNCEXPR_STRICT_2, S_ASSIGN_TMP>(),
    fuse2::<S_FUNCEXPR_STRICT_2, S_HASHDATUM_FIRST_STRICT>(),
    fuse2::<S_FN2_INT4EQ, S_QUAL>(),
    fuse2::<S_FN2_INT4NE, S_QUAL>(),
    fuse2::<S_FN2_INT4LT, S_QUAL>(),
    fuse2::<S_FN2_INT4LE, S_QUAL>(),
    fuse2::<S_FN2_INT4GT, S_QUAL>(),
    fuse2::<S_FN2_INT4GE, S_QUAL>(),
    fuse2::<S_FN2_INT8EQ, S_QUAL>(),
    fuse2::<S_FN2_INT8NE, S_QUAL>(),
    fuse2::<S_FN2_INT8LT, S_QUAL>(),
    fuse2::<S_FN2_INT8LE, S_QUAL>(),
    fuse2::<S_FN2_INT8GT, S_QUAL>(),
    fuse2::<S_FN2_INT8GE, S_QUAL>(),
    fuse2::<S_FN2_INT84EQ, S_QUAL>(),
    fuse2::<S_FN2_INT84NE, S_QUAL>(),
    fuse2::<S_FN2_INT84LT, S_QUAL>(),
    fuse2::<S_FN2_INT84LE, S_QUAL>(),
    fuse2::<S_FN2_INT84GT, S_QUAL>(),
    fuse2::<S_FN2_INT84GE, S_QUAL>(),
    fuse2::<S_FN2_INT48EQ, S_QUAL>(),
    fuse2::<S_FN2_INT48NE, S_QUAL>(),
    fuse2::<S_FN2_INT48LT, S_QUAL>(),
    fuse2::<S_FN2_INT48LE, S_QUAL>(),
    fuse2::<S_FN2_INT48GT, S_QUAL>(),
    fuse2::<S_FN2_INT48GE, S_QUAL>(),
    fuse2::<S_FN2_FLOAT8EQ, S_QUAL>(),
    fuse2::<S_FN2_FLOAT8NE, S_QUAL>(),
    fuse2::<S_FN2_FLOAT8LT, S_QUAL>(),
    fuse2::<S_FN2_FLOAT8LE, S_QUAL>(),
    fuse2::<S_FN2_FLOAT8GT, S_QUAL>(),
    fuse2::<S_FN2_FLOAT8GE, S_QUAL>(),
    fuse2::<S_FN2_INT4EQ, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT4NE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT4LT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT4LE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT4GT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT4GE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT8EQ, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT8NE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT8LT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT8LE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT8GT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT8GE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT84EQ, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT84NE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT84LT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT84LE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT84GT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT84GE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT48EQ, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT48NE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT48LT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT48LE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT48GT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT48GE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_FLOAT8EQ, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_FLOAT8NE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_FLOAT8LT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_FLOAT8LE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_FLOAT8GT, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_FLOAT8GE, S_JUMP_IF_NOT_TRUE>(),
    fuse2::<S_FN2_INT4EQ, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4NE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4LT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4LE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4GT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4GE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4PL, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4MI, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4MUL, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4DIV, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4MOD, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4LARGER, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT4SMALLER, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8EQ, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8NE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8LT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8LE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8GT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8GE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8PL, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8MI, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8MUL, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8LARGER, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT8SMALLER, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84EQ, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84NE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84LT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84LE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84GT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84GE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84PL, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT84MI, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT48EQ, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT48NE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT48LT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT48LE, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT48GT, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT48GE, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8EQ, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8NE, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8LT, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8LE, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8GT, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8GE, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8PL, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8MI, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8MUL, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8LARGER, S_DONE_RETURN>(),
    fuse2::<S_FN2_FLOAT8SMALLER, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT2LARGER, S_DONE_RETURN>(),
    fuse2::<S_FN2_INT2SMALLER, S_DONE_RETURN>(),
    fuse1::<S_FN2_INT4EQ>(),
    fuse1::<S_FN2_INT4NE>(),
    fuse1::<S_FN2_INT4LT>(),
    fuse1::<S_FN2_INT4LE>(),
    fuse1::<S_FN2_INT4GT>(),
    fuse1::<S_FN2_INT4GE>(),
    fuse1::<S_FN2_INT4PL>(),
    fuse1::<S_FN2_INT4MI>(),
    fuse1::<S_FN2_INT4MUL>(),
    fuse1::<S_FN2_INT4DIV>(),
    fuse1::<S_FN2_INT4MOD>(),
    fuse1::<S_FN2_INT4LARGER>(),
    fuse1::<S_FN2_INT4SMALLER>(),
    fuse1::<S_FN2_INT8EQ>(),
    fuse1::<S_FN2_INT8NE>(),
    fuse1::<S_FN2_INT8LT>(),
    fuse1::<S_FN2_INT8LE>(),
    fuse1::<S_FN2_INT8GT>(),
    fuse1::<S_FN2_INT8GE>(),
    fuse1::<S_FN2_INT8PL>(),
    fuse1::<S_FN2_INT8MI>(),
    fuse1::<S_FN2_INT8MUL>(),
    fuse1::<S_FN2_INT8LARGER>(),
    fuse1::<S_FN2_INT8SMALLER>(),
    fuse1::<S_FN2_INT84EQ>(),
    fuse1::<S_FN2_INT84NE>(),
    fuse1::<S_FN2_INT84LT>(),
    fuse1::<S_FN2_INT84LE>(),
    fuse1::<S_FN2_INT84GT>(),
    fuse1::<S_FN2_INT84GE>(),
    fuse1::<S_FN2_INT84PL>(),
    fuse1::<S_FN2_INT84MI>(),
    fuse1::<S_FN2_INT48EQ>(),
    fuse1::<S_FN2_INT48NE>(),
    fuse1::<S_FN2_INT48LT>(),
    fuse1::<S_FN2_INT48LE>(),
    fuse1::<S_FN2_INT48GT>(),
    fuse1::<S_FN2_INT48GE>(),
    fuse1::<S_FN2_FLOAT8EQ>(),
    fuse1::<S_FN2_FLOAT8NE>(),
    fuse1::<S_FN2_FLOAT8LT>(),
    fuse1::<S_FN2_FLOAT8LE>(),
    fuse1::<S_FN2_FLOAT8GT>(),
    fuse1::<S_FN2_FLOAT8GE>(),
    fuse1::<S_FN2_FLOAT8PL>(),
    fuse1::<S_FN2_FLOAT8MI>(),
    fuse1::<S_FN2_FLOAT8MUL>(),
    fuse1::<S_FN2_FLOAT8LARGER>(),
    fuse1::<S_FN2_FLOAT8SMALLER>(),
    fuse1::<S_FN2_INT2LARGER>(),
    fuse1::<S_FN2_INT2SMALLER>(),
    fuse2::<S_QUAL, S_DONE_RETURN>(),
    fuse2::<S_PARAM_CALLBACK, S_PARAM_CALLBACK>(),
    fuse2::<S_PARAM_CALLBACK, S_FUNCEXPR_STRICT_2>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4PL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4MI>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4MUL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4DIV>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4MOD>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8PL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8MI>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8MUL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84PL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84MI>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8PL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8MI>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8MUL>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4EQ>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4NE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4LT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4LE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4GT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT4GE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8EQ>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8NE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8LT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8LE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8GT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT8GE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84EQ>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84NE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84LT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84LE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84GT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT84GE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT48EQ>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT48NE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT48LT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT48LE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT48GT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_INT48GE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8EQ>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8NE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8LT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8LE>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8GT>(),
    fuse2::<S_PARAM_CALLBACK, S_FN2_FLOAT8GE>(),
    fuse2::<S_CASE_TESTVAL_EXT, S_FUNCEXPR_STRICT_1>(),
    fuse2::<S_NOT_DISTINCT, S_QUAL>(),
    fuse2::<S_NULLIF, S_JUMP_IF_NOT_NULL>(),
    fuse2::<S_HASHDATUM_FIRST, S_INNER_VAR>(),
    fuse2::<S_HASHDATUM_FIRST_STRICT, S_DONE_RETURN>(),
    fuse2::<S_HASHDATUM_NEXT32, S_DONE_RETURN>(),
    fuse2::<S_AGGREF, S_ASSIGN_TMP>(),
    fuse2::<S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_STRICT_BYREF>(),
    fuse2::<S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL>(),
    fuse2::<S_AGG_STRICT_INPUT_CHECK_ARGS_1, S_AGG_PLAIN_TRANS_INIT_STRICT_BYREF>(),
    fuse2::<S_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, S_OUTER_VAR>(),
    fuse1::<S_TRANS_ISB_INT8INC>(),
    fuse1::<S_TRANS_ISB_INT8PL>(),
    fuse1::<S_TRANS_ISB_FLOAT8PL>(),
    fuse1::<S_TRANS_ISB_INT4LARGER>(),
    fuse1::<S_TRANS_ISB_INT4SMALLER>(),
    fuse1::<S_TRANS_ISB_INT8LARGER>(),
    fuse1::<S_TRANS_ISB_INT8SMALLER>(),
    fuse1::<S_TRANS_ISB_INT2LARGER>(),
    fuse1::<S_TRANS_ISB_INT2SMALLER>(),
    fuse1::<S_TRANS_ISB_FLOAT8LARGER>(),
    fuse1::<S_TRANS_ISB_FLOAT8SMALLER>(),
    fuse2::<S_AGG_PLAIN_TRANS_STRICT_BYVAL, S_DONE_NO_RETURN>(),
    fuse2::<S_AGG_PLAIN_TRANS_STRICT_BYVAL, S_OUTER_VAR>(),
    fuse2::<S_TRANS_SB_INT8INC, S_DONE_NO_RETURN>(),
    fuse2::<S_TRANS_SB_INT8INC, S_OUTER_VAR>(),
    fuse1::<S_TRANS_SB_INT8INC>(),
    fuse1::<S_TRANS_SB_INT8PL>(),
    fuse1::<S_TRANS_SB_FLOAT8PL>(),
    fuse1::<S_TRANS_SB_INT4LARGER>(),
    fuse1::<S_TRANS_SB_INT4SMALLER>(),
    fuse1::<S_TRANS_SB_INT8LARGER>(),
    fuse1::<S_TRANS_SB_INT8SMALLER>(),
    fuse1::<S_TRANS_SB_INT2LARGER>(),
    fuse1::<S_TRANS_SB_INT2SMALLER>(),
    fuse1::<S_TRANS_SB_FLOAT8LARGER>(),
    fuse1::<S_TRANS_SB_FLOAT8SMALLER>(),
    fuse2::<S_AGG_PLAIN_TRANS_BYVAL, S_DONE_NO_RETURN>(),
    fuse2::<S_AGG_PLAIN_TRANS_BYVAL, S_OUTER_VAR>(),
    fuse2::<S_TRANS_BV_INT4_SUM, S_DONE_NO_RETURN>(),
    fuse1::<S_TRANS_BV_INT4_SUM>(),
    fuse1::<S_TRANS_BV_INT2_SUM>(),
    fuse2::<S_AGG_PLAIN_TRANS_INIT_STRICT_BYREF, S_DONE_NO_RETURN>(),
    fuse2::<S_AGG_PLAIN_TRANS_STRICT_BYREF, S_OUTER_VAR>(),
];

const EEO_NFUSIONS: usize = 521;

/*
 * PERF: the build checks that EEO_FUSIONS is sorted by the opcode of the
 * first step and, for one first opcode, longest first.
 */
const _: () = {
    let mut i = 0;

    while i + 1 < EEO_NFUSIONS {
        assert!(
            EEO_FUSIONS[i].ops[0] < EEO_FUSIONS[i + 1].ops[0]
                || (EEO_FUSIONS[i].ops[0] == EEO_FUSIONS[i + 1].ops[0]
                    && EEO_FUSIONS[i].nops >= EEO_FUSIONS[i + 1].nops),
            "EEO_FUSIONS is not sorted by first opcode, longest first"
        );
        i += 1;
    }
    /* the opcodes and kernels fit EEO_FUSION_KEY() */
    assert!((EEOP_LAST as usize) < 256);
};

/* PERF: for each opcode, whether a sequence of EEO_FUSIONS starts with it */
static EEO_STARTS_FUSION: [bool; EEOP_LAST as usize + 1] = {
    let mut starts = [false; EEOP_LAST as usize + 1];
    let mut i = 0;

    while i < EEO_NFUSIONS {
        starts[EEO_FUSIONS[i].ops[0] as usize] = true;
        i += 1;
    }
    starts
};

/*
 * PERF: EEO_FUSIONS indexed by the opcodes and kernels of their first two
 * steps (EEO_FUSION_KEY; for a sequence of one step, EEOP_LAST and
 * EEO_K_NONE stand for the second), built by ExecInitInterpreter with the
 * reverse dispatch table: an open-addressing hash of the keys, each with
 * the run of eeo_fusion_list that lists the sequences with that key, in
 * EEO_FUSIONS's order, so longest first.  EEO_STEPFUNC runs once for every
 * step of every expression that is made ready, and the sequences that
 * start with one opcode are many where kernels multiply them.
 */
#[derive(Clone, Copy)]
struct EEOFusionSlot {
    key: u32, /* EEO_FUSION_KEY() + 1, 0 for an empty slot */
    start: u16,
    count: u16,
}

const EEO_NFHASH: usize = 2048;

const _: () = assert!(EEO_NFUSIONS < EEO_NFHASH / 2);

static mut eeo_fusion_hash: [EEOFusionSlot; EEO_NFHASH] = [EEOFusionSlot {
    key: 0,
    start: 0,
    count: 0,
}; EEO_NFHASH];

/*
 * PERF: what EEO_STEPFUNC compares of each sequence of a key's run: the
 * opcodes and kernels of its third and fourth steps packed as
 * EEO_FUSION_KEY packs two steps (rest), the bytes of them the sequence has
 * (mask), its length and its index in EEO_FUSIONS.  The runs of all keys
 * are contiguous, 12 bytes a sequence: the run of (SCAN_FETCHSOME,
 * SCAN_VAR) is 32 sequences, and reading their EEO_FUSIONS entries, 40
 * bytes each, was where making a one-qual expression ready spent its time.
 */
#[derive(Clone, Copy)]
struct EEOFusionCand {
    rest: u32,
    mask: u32,
    nops: u16,
    f: u16,
}

static mut eeo_fusion_list: [EEOFusionCand; EEO_NFUSIONS] = [EEOFusionCand {
    rest: 0,
    mask: 0,
    nops: 0,
    f: 0,
}; EEO_NFUSIONS];

/* PERF: the EEOFusionCand of EEO_FUSIONS[f] */
fn EEO_FUSION_CAND_OF(f: usize) -> EEOFusionCand {
    let fusion: &EEOFusion = &EEO_FUSIONS[f];
    let mut rest: u32 = 0;
    let mut mask: u32 = 0;

    if fusion.nops >= 3 {
        rest |= EEO_FUSION_KEY(fusion.ops[2], fusion.kernels[2], 0, 0);
        mask |= 0xFFFF_0000;
    }
    if fusion.nops >= 4 {
        rest |= EEO_FUSION_KEY(0, 0, fusion.ops[3], fusion.kernels[3]);
        mask |= 0x0000_FFFF;
    }
    EEOFusionCand {
        rest,
        mask,
        nops: fusion.nops as u16,
        f: f as u16,
    }
}

#[inline(always)]
fn EEO_FUSION_KEY(op0: ExprEvalOp, k0: u8, op1: ExprEvalOp, k1: u8) -> u32 {
    (op0 << 24) | ((k0 as u32) << 16) | (op1 << 8) | k1 as u32
}

/* PERF: the slot of key in eeo_fusion_hash: its own, or the empty one where it would go */
#[inline(always)]
unsafe fn EEO_FUSION_SLOT(key: u32) -> *mut EEOFusionSlot {
    let hash: *mut EEOFusionSlot = (&raw mut eeo_fusion_hash).cast();
    let mut h: usize = (key.wrapping_mul(0x9E37_79B1) >> 21) as usize & (EEO_NFHASH - 1);

    loop {
        let slot: *mut EEOFusionSlot = hash.add(h);

        if (*slot).key == 0 || (*slot).key == key + 1 {
            return slot;
        }
        h = (h + 1) & (EEO_NFHASH - 1);
    }
}

/* PERF: fill eeo_fusion_hash and eeo_fusion_list, see there */
unsafe fn EEO_FUSIONS_INDEX() {
    let list: *mut EEOFusionCand = (&raw mut eeo_fusion_list).cast();
    let hash: *mut EEOFusionSlot = (&raw mut eeo_fusion_hash).cast();
    let mut f: usize;
    let mut h: usize;
    let mut next: u16 = 0;

    /* count the sequences of each key */
    f = 0;
    while f < EEO_NFUSIONS {
        let slot: *mut EEOFusionSlot = EEO_FUSION_SLOT(EEO_FUSION_KEY_OF(f));

        (*slot).key = EEO_FUSION_KEY_OF(f) + 1;
        (*slot).count += 1;
        f += 1;
    }
    /* give each key its run of the list; count is refilled below */
    h = 0;
    while h < EEO_NFHASH {
        let slot: *mut EEOFusionSlot = hash.add(h);

        if (*slot).key != 0 {
            (*slot).start = next;
            next += (*slot).count;
            (*slot).count = 0;
        }
        h += 1;
    }
    /* list each sequence in its key's run, in the order of EEO_FUSIONS */
    f = 0;
    while f < EEO_NFUSIONS {
        let slot: *mut EEOFusionSlot = EEO_FUSION_SLOT(EEO_FUSION_KEY_OF(f));

        *list.add(((*slot).start + (*slot).count) as usize) = EEO_FUSION_CAND_OF(f);
        (*slot).count += 1;
        f += 1;
    }
}

/* PERF: the key of EEO_FUSIONS[f] */
#[inline(always)]
fn EEO_FUSION_KEY_OF(f: usize) -> u32 {
    let fusion: &EEOFusion = &EEO_FUSIONS[f];

    if fusion.nops == 1 {
        EEO_FUSION_KEY(fusion.ops[0], fusion.kernels[0], EEOP_LAST, EEO_K_NONE)
    } else {
        EEO_FUSION_KEY(
            fusion.ops[0],
            fusion.kernels[0],
            fusion.ops[1],
            fusion.kernels[1],
        )
    }
}

/*
 * PERF: the step function for the step at steps[off], whose opcode and
 * those of the steps after it are still ExprEvalOp values: the longest
 * fused sequence of EEO_FUSIONS that starts there, else the step's own
 * (EEO_OPCODE).  A sequence matches where each step has the opcode and the
 * kernel (EEO_K_NONE for a step without one) of the sequence's step at its
 * place.
 */
unsafe fn EEO_STEPFUNC(state: *mut ExprState, off: c_int) -> isize {
    let steps: *mut ExprEvalStep = (*state).steps.offset(off as isize);
    let opcode: ExprEvalOp = (*steps).opcode as ExprEvalOp;
    let left: usize = ((*state).steps_len - off) as usize;
    let kernel: u8;
    let list: *const EEOFusionCand = (&raw const eeo_fusion_list).cast();
    let mut slot: *const EEOFusionSlot;
    let func: isize;

    /* most opcodes start no sequence, and have no kernel */
    if !EEO_STARTS_FUSION[opcode as usize] {
        return DISPATCH_TABLE[opcode as usize] as usize as isize;
    }
    kernel = EEO_STEP_KERNEL(steps);

    'found: {
        if left >= 2 {
            slot = EEO_FUSION_SLOT(EEO_FUSION_KEY(
                opcode,
                kernel,
                (*steps.add(1)).opcode as ExprEvalOp,
                EEO_STEP_KERNEL(steps.add(1)),
            ));

            if (*slot).count > 0 {
                /*
                 * PERF: the third and fourth steps packed as the
                 * sequences' EEOFusionCand.rest; a sequence compares only
                 * the steps it has, and only where nops <= left, so a step
                 * past the end is never compared (and never read).
                 */
                let mut rest: u32 = 0;
                let cands: *const EEOFusionCand = list.add((*slot).start as usize);

                if left >= 3 {
                    rest |= EEO_FUSION_KEY(
                        (*steps.add(2)).opcode as ExprEvalOp,
                        EEO_STEP_KERNEL(steps.add(2)),
                        0,
                        0,
                    );
                }
                if left >= 4 {
                    rest |= EEO_FUSION_KEY(
                        0,
                        0,
                        (*steps.add(3)).opcode as ExprEvalOp,
                        EEO_STEP_KERNEL(steps.add(3)),
                    );
                }

                /* longest first, so the first that matches is the one */
                let mut j: usize = 0;
                while j < (*slot).count as usize {
                    let cand: *const EEOFusionCand = cands.add(j);

                    if (*cand).nops as usize <= left && rest & (*cand).mask == (*cand).rest {
                        func = EEO_FUSIONS[(*cand).f as usize].func as usize as isize;
                        break 'found;
                    }
                    j += 1;
                }
            }
        }

        /* a step with a kernel has its own sequence of one step */
        if kernel != EEO_K_NONE {
            slot = EEO_FUSION_SLOT(EEO_FUSION_KEY(opcode, kernel, EEOP_LAST, EEO_K_NONE));
            if (*slot).count > 0 {
                func = EEO_FUSIONS[(*list.add((*slot).start as usize)).f as usize].func as usize
                    as isize;
                break 'found;
            }
        }

        /* every kernel has a sequence of one step, so this step has none */
        Assert!(kernel == EEO_K_NONE);
        func = DISPATCH_TABLE[opcode as usize] as usize as isize;
    }

    /*
     * PERF: cassert builds check the choice against the first sequence of
     * EEO_FUSIONS (sorted by first opcode, longest first) that matches,
     * which is what the hash and its runs are an index of.
     */
    if ASSERT_CHECKING {
        Assert!(func == EEO_STEPFUNC_SCAN(steps, left));
    }
    func
}

/*
 * PERF: cassert builds only: EEO_STEPFUNC's choice by a scan of all of
 * EEO_FUSIONS, longest first: the first sequence whose steps match, a
 * sequence of one step only for a step with a kernel.
 */
unsafe fn EEO_STEPFUNC_SCAN(steps: *mut ExprEvalStep, left: usize) -> isize {
    let opcode: ExprEvalOp = (*steps).opcode as ExprEvalOp;
    let mut f: usize = 0;

    while f < EEO_NFUSIONS {
        let fusion: &EEOFusion = &EEO_FUSIONS[f];
        let mut k: usize = 0;

        if fusion.nops <= left && !(fusion.nops == 1 && EEO_STEP_KERNEL(steps) == EEO_K_NONE) {
            while k < fusion.nops
                && (*steps.add(k)).opcode as ExprEvalOp == fusion.ops[k]
                && EEO_STEP_KERNEL(steps.add(k)) == fusion.kernels[k]
            {
                k += 1;
            }
            if k == fusion.nops {
                return fusion.func as usize as isize;
            }
        }
        f += 1;
    }
    DISPATCH_TABLE[opcode as usize] as usize as isize
}

/*
 * PERF: cassert builds only.  The C's computed gotos run every step in
 * ExecInterpExpr's one frame; here that holds only if each step function
 * leaves by a jump.  Check that the stack pointer, at each dispatch, is
 * still within a few kilobytes of ExecInterpExpr's frame, so that a step
 * function that LLVM could not end in a jump shows as a failed assertion
 * in the regression tests rather than as stack growth.
 */
#[inline(always)]
#[allow(unused_variables)]
unsafe fn EEO_CHECK_STACK(ctx: *const ExprInterpContext) {
    if ASSERT_CHECKING {
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        {
            let sp: usize;

            #[cfg(target_arch = "aarch64")]
            core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
            #[cfg(target_arch = "x86_64")]
            core::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
            Assert!((ctx as usize).wrapping_sub(sp) < 4096);
        }
    }
}

/*
 * Evaluate expression identified by "state" in the execution context
 * given by "econtext".  *isnull is set to the is-null flag for the result,
 * and the Datum value is the function result.
 *
 * As a special case, return the dispatch table's address if state is NULL.
 * This is used by ExecInitInterpreter to set up the dispatch_table global.
 * (Only applies when EEO_USE_COMPUTED_GOTO is defined.)
 *
 * PERF: the dispatch table is the static DISPATCH_TABLE, so there is no
 * such special case; state is never NULL.
 */
unsafe extern "C" fn ExecInterpExpr(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    let op: *mut ExprEvalStep;
    let ctx: ExprInterpContext;

    Assert!(!state.is_null());
    Assert!(((*state).flags as c_int & EEO_FLAG_DIRECT_THREADED) != 0);

    /* setup state */
    op = (*state).steps;
    ctx = ExprInterpContext {
        state,
        econtext,
        isnull,
        steps: (*state).steps,
        resultslot: (*state).resultslot,
        innerslot: (*econtext).ecxt_innertuple,
        outerslot: (*econtext).ecxt_outertuple,
        scanslot: (*econtext).ecxt_scantuple,
        oldslot: (*econtext).ecxt_oldtuple,
        newslot: (*econtext).ecxt_newtuple,
    };

    /* EEO_DISPATCH() */
    EEO_DISPATCH(op, &raw const ctx)
}

/* EEO_CASE(EEOP_DONE_RETURN) */
#[allow(unused_variables)]
#[inline(always)]
unsafe fn CASE_EEOP_DONE_RETURN<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let isnull: *mut bool = (*ctx).isnull;

    *isnull = (*state).resnull;
    return (*state).resvalue;
}

/* EEO_CASE(EEOP_DONE_NO_RETURN) */
#[allow(unused_variables)]
#[inline(always)]
unsafe fn CASE_EEOP_DONE_NO_RETURN<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let isnull: *mut bool = (*ctx).isnull;

    Assert!(isnull.is_null());
    return 0 as Datum;
}

/* EEO_CASE(EEOP_INNER_FETCHSOME) */
#[inline(always)]
unsafe fn CASE_EEOP_INNER_FETCHSOME<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let innerslot: *mut TupleTableSlot = (*ctx).innerslot;

    CheckOpSlotCompatibility(op, innerslot);

    slot_getsomeattrs(innerslot, (*op).d.fetch.last_var);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_OUTER_FETCHSOME) */
#[inline(always)]
unsafe fn CASE_EEOP_OUTER_FETCHSOME<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let outerslot: *mut TupleTableSlot = (*ctx).outerslot;

    CheckOpSlotCompatibility(op, outerslot);

    slot_getsomeattrs(outerslot, (*op).d.fetch.last_var);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_SCAN_FETCHSOME) */
#[inline(always)]
unsafe fn CASE_EEOP_SCAN_FETCHSOME<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let scanslot: *mut TupleTableSlot = (*ctx).scanslot;

    CheckOpSlotCompatibility(op, scanslot);

    slot_getsomeattrs(scanslot, (*op).d.fetch.last_var);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_OLD_FETCHSOME) */
unsafe fn CASE_EEOP_OLD_FETCHSOME(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let oldslot: *mut TupleTableSlot = (*ctx).oldslot;

    CheckOpSlotCompatibility(op, oldslot);

    slot_getsomeattrs(oldslot, (*op).d.fetch.last_var);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NEW_FETCHSOME) */
unsafe fn CASE_EEOP_NEW_FETCHSOME(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let newslot: *mut TupleTableSlot = (*ctx).newslot;

    CheckOpSlotCompatibility(op, newslot);

    slot_getsomeattrs(newslot, (*op).d.fetch.last_var);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_INNER_VAR) */
#[inline(always)]
unsafe fn CASE_EEOP_INNER_VAR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let innerslot: *mut TupleTableSlot = (*ctx).innerslot;

    let attnum: c_int = (*op).d.var.attnum;

    /*
     * Since we already extracted all referenced columns from the
     * tuple with a FETCHSOME step, we can just grab the value
     * directly out of the slot's decomposed-data arrays.  But let's
     * have an Assert to check that that did happen.
     */
    Assert!(attnum >= 0 && attnum < (*innerslot).tts_nvalid as c_int);
    *(*op).resvalue = *(*innerslot).tts_values.offset(attnum as isize);
    *(*op).resnull = *(*innerslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_OUTER_VAR) */
#[inline(always)]
unsafe fn CASE_EEOP_OUTER_VAR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let outerslot: *mut TupleTableSlot = (*ctx).outerslot;

    let attnum: c_int = (*op).d.var.attnum;

    /* See EEOP_INNER_VAR comments */

    Assert!(attnum >= 0 && attnum < (*outerslot).tts_nvalid as c_int);
    *(*op).resvalue = *(*outerslot).tts_values.offset(attnum as isize);
    *(*op).resnull = *(*outerslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_SCAN_VAR) */
#[inline(always)]
unsafe fn CASE_EEOP_SCAN_VAR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let scanslot: *mut TupleTableSlot = (*ctx).scanslot;

    let attnum: c_int = (*op).d.var.attnum;

    /* See EEOP_INNER_VAR comments */

    Assert!(attnum >= 0 && attnum < (*scanslot).tts_nvalid as c_int);
    *(*op).resvalue = *(*scanslot).tts_values.offset(attnum as isize);
    *(*op).resnull = *(*scanslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_OLD_VAR) */
unsafe fn CASE_EEOP_OLD_VAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let oldslot: *mut TupleTableSlot = (*ctx).oldslot;

    let attnum: c_int = (*op).d.var.attnum;

    /* See EEOP_INNER_VAR comments */

    Assert!(attnum >= 0 && attnum < (*oldslot).tts_nvalid as c_int);
    *(*op).resvalue = *(*oldslot).tts_values.offset(attnum as isize);
    *(*op).resnull = *(*oldslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NEW_VAR) */
unsafe fn CASE_EEOP_NEW_VAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let newslot: *mut TupleTableSlot = (*ctx).newslot;

    let attnum: c_int = (*op).d.var.attnum;

    /* See EEOP_INNER_VAR comments */

    Assert!(attnum >= 0 && attnum < (*newslot).tts_nvalid as c_int);
    *(*op).resvalue = *(*newslot).tts_values.offset(attnum as isize);
    *(*op).resnull = *(*newslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_INNER_SYSVAR) */
unsafe fn CASE_EEOP_INNER_SYSVAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;
    let innerslot: *mut TupleTableSlot = (*ctx).innerslot;

    ExecEvalSysVar(state, op, econtext, innerslot);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_OUTER_SYSVAR) */
unsafe fn CASE_EEOP_OUTER_SYSVAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;
    let outerslot: *mut TupleTableSlot = (*ctx).outerslot;

    ExecEvalSysVar(state, op, econtext, outerslot);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_SCAN_SYSVAR) */
unsafe fn CASE_EEOP_SCAN_SYSVAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;
    let scanslot: *mut TupleTableSlot = (*ctx).scanslot;

    ExecEvalSysVar(state, op, econtext, scanslot);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_OLD_SYSVAR) */
unsafe fn CASE_EEOP_OLD_SYSVAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;
    let oldslot: *mut TupleTableSlot = (*ctx).oldslot;

    ExecEvalSysVar(state, op, econtext, oldslot);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NEW_SYSVAR) */
unsafe fn CASE_EEOP_NEW_SYSVAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;
    let newslot: *mut TupleTableSlot = (*ctx).newslot;

    ExecEvalSysVar(state, op, econtext, newslot);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_WHOLEROW) */
unsafe fn CASE_EEOP_WHOLEROW(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalWholeRowVar(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_INNER_VAR) */
#[inline(always)]
unsafe fn CASE_EEOP_ASSIGN_INNER_VAR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;
    let innerslot: *mut TupleTableSlot = (*ctx).innerslot;

    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let attnum: c_int = (*op).d.assign_var.attnum;

    /*
     * We do not need CheckVarSlotCompatibility here; that was taken
     * care of at compilation time.  But see EEOP_INNER_VAR comments.
     */
    Assert!(attnum >= 0 && attnum < (*innerslot).tts_nvalid as c_int);
    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_values.offset(resultnum as isize) =
        *(*innerslot).tts_values.offset(attnum as isize);
    *(*resultslot).tts_isnull.offset(resultnum as isize) =
        *(*innerslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_OUTER_VAR) */
#[inline(always)]
unsafe fn CASE_EEOP_ASSIGN_OUTER_VAR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;
    let outerslot: *mut TupleTableSlot = (*ctx).outerslot;

    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let attnum: c_int = (*op).d.assign_var.attnum;

    /*
     * We do not need CheckVarSlotCompatibility here; that was taken
     * care of at compilation time.  But see EEOP_INNER_VAR comments.
     */
    Assert!(attnum >= 0 && attnum < (*outerslot).tts_nvalid as c_int);
    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_values.offset(resultnum as isize) =
        *(*outerslot).tts_values.offset(attnum as isize);
    *(*resultslot).tts_isnull.offset(resultnum as isize) =
        *(*outerslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_SCAN_VAR) */
#[inline(always)]
unsafe fn CASE_EEOP_ASSIGN_SCAN_VAR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;
    let scanslot: *mut TupleTableSlot = (*ctx).scanslot;

    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let attnum: c_int = (*op).d.assign_var.attnum;

    /*
     * We do not need CheckVarSlotCompatibility here; that was taken
     * care of at compilation time.  But see EEOP_INNER_VAR comments.
     */
    Assert!(attnum >= 0 && attnum < (*scanslot).tts_nvalid as c_int);
    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_values.offset(resultnum as isize) =
        *(*scanslot).tts_values.offset(attnum as isize);
    *(*resultslot).tts_isnull.offset(resultnum as isize) =
        *(*scanslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_OLD_VAR) */
unsafe fn CASE_EEOP_ASSIGN_OLD_VAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;
    let oldslot: *mut TupleTableSlot = (*ctx).oldslot;

    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let attnum: c_int = (*op).d.assign_var.attnum;

    /*
     * We do not need CheckVarSlotCompatibility here; that was taken
     * care of at compilation time.  But see EEOP_INNER_VAR comments.
     */
    Assert!(attnum >= 0 && attnum < (*oldslot).tts_nvalid as c_int);
    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_values.offset(resultnum as isize) =
        *(*oldslot).tts_values.offset(attnum as isize);
    *(*resultslot).tts_isnull.offset(resultnum as isize) =
        *(*oldslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_NEW_VAR) */
unsafe fn CASE_EEOP_ASSIGN_NEW_VAR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;
    let newslot: *mut TupleTableSlot = (*ctx).newslot;

    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let attnum: c_int = (*op).d.assign_var.attnum;

    /*
     * We do not need CheckVarSlotCompatibility here; that was taken
     * care of at compilation time.  But see EEOP_INNER_VAR comments.
     */
    Assert!(attnum >= 0 && attnum < (*newslot).tts_nvalid as c_int);
    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_values.offset(resultnum as isize) =
        *(*newslot).tts_values.offset(attnum as isize);
    *(*resultslot).tts_isnull.offset(resultnum as isize) =
        *(*newslot).tts_isnull.offset(attnum as isize);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_TMP) */
#[inline(always)]
unsafe fn CASE_EEOP_ASSIGN_TMP<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;

    let resultnum: c_int = (*op).d.assign_tmp.resultnum;

    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_values.offset(resultnum as isize) = (*state).resvalue;
    *(*resultslot).tts_isnull.offset(resultnum as isize) = (*state).resnull;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_ASSIGN_TMP_MAKE_RO) */
#[inline(always)]
unsafe fn CASE_EEOP_ASSIGN_TMP_MAKE_RO<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let resultslot: *mut TupleTableSlot = (*ctx).resultslot;

    let resultnum: c_int = (*op).d.assign_tmp.resultnum;

    Assert!(resultnum >= 0 && resultnum < (*(*resultslot).tts_tupleDescriptor).natts);
    *(*resultslot).tts_isnull.offset(resultnum as isize) = (*state).resnull;
    if !*(*resultslot).tts_isnull.offset(resultnum as isize) {
        *(*resultslot).tts_values.offset(resultnum as isize) =
            MakeExpandedObjectReadOnlyInternal((*state).resvalue);
    } else {
        *(*resultslot).tts_values.offset(resultnum as isize) = (*state).resvalue;
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_CONST) */
#[inline(always)]
unsafe fn CASE_EEOP_CONST<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    *(*op).resnull = (*op).d.constval.isnull;
    *(*op).resvalue = (*op).d.constval.value;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/*
 * Function-call implementations. Arguments have previously been
 * evaluated directly into fcinfo->args.
 *
 * As both STRICT checks and function-usage are noticeable performance
 * wise, and function calls are a very hot-path (they also back
 * operators!), it's worth having so many separate opcodes.
 *
 * Note: the reason for using a temporary variable "d", here and in
 * other places, is that some compilers think "*op->resvalue = f();"
 * requires them to evaluate op->resvalue into a register before
 * calling f(), just in case f() is able to modify op->resvalue
 * somehow.  The extra line of code can save a useless register spill
 * and reload across the function call.
 */
/* EEO_CASE(EEOP_FUNCEXPR) */
#[inline(always)]
unsafe fn CASE_EEOP_FUNCEXPR<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let d: Datum;

    /*
     * PERF: fcinfo is read again from op after the call, where the C uses
     * its local: the same pointer, as nothing writes op->d.func, and one
     * register fewer to keep across the call in this step function.
     */

    (*fcinfo).isnull = false;
    d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
    *(*op).resvalue = d;
    *(*op).resnull = (*(*op).d.func.fcinfo_data).isnull;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* strict function call with more than two arguments */
/* EEO_CASE(EEOP_FUNCEXPR_STRICT) */
unsafe fn CASE_EEOP_FUNCEXPR_STRICT(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let args: *mut NullableDatum = fcinfo_args(fcinfo);
    let nargs: c_int = (*op).d.func.nargs;
    let d: Datum;

    Assert!(nargs > 2);

    /*
     * The C's "goto strictfail" leaves the loop for the label
     * just before its EEO_NEXT(), past the call: here a labelled
     * block that the null test breaks out of.
     */
    'strictfail: {
        /* strict function, so check for NULL args */
        let mut argno: c_int = 0;
        while argno < nargs {
            if (*args.offset(argno as isize)).isnull {
                *(*op).resnull = true;
                break 'strictfail; /* goto strictfail */
            }
            argno += 1;
        }
        (*fcinfo).isnull = false;
        d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
        *(*op).resvalue = d;
        *(*op).resnull = (*(*op).d.func.fcinfo_data).isnull; /* PERF: see EEOP_FUNCEXPR */
    }

    /* strictfail: */
    return EEO_NEXT(op, ctx);
}

/*
 * PERF: built-in functions computed in the step, without fmgr.
 *
 * In 19.0 every function call of an expression, and every call of an
 * aggregate's transition function, goes through fmgr: the step stores the
 * arguments in fcinfo, calls through fn_addr, and the function reads them
 * back from fcinfo.  For the common by-value built-in functions (integer and
 * float comparisons and arithmetic, count(), sum(int4), min() and max() of
 * the by-value types) the step can compute the result itself.  The
 * function is recognised by its OID when the expression is made ready
 * (EEO_STEP_KERNEL), never by its address: fmgr_info() always gives a
 * built-in OID the built-in function (fmgr_isbuiltin(), before any lookup
 * in pg_proc and without any fmgr hook), so the OID says which code 19.0
 * runs.  Such a step is given a step function made for that function's
 * kernel (a CASE_*_K step with the kernel as a constant, alone or in a
 * fused sequence; see EEO_FUSIONS), so the kernel costs no dispatch at run
 * time.  The opcode of the step is unchanged (ExecEvalStepOp maps the step
 * function back to it), and so is everything else in the step.
 *
 * A kernel computes exactly what the function computes, from the same
 * Datums, with the same integer widths and float operations (no
 * reassociation, no fused multiply-add).  Where the function would raise an
 * error (overflow, division by zero) or where its result needs more than a
 * plain operation (an infinite or zero float result), the kernel gives up
 * (None) and the step calls the function through fmgr as 19.0 does, which
 * raises the error itself, with its own message, SQLSTATE and location.
 * Built-in functions are never counted by track_functions (fn_stats is
 * TRACK_FUNC_ALL for them, and a counted call is a *_FUSAGE step, which has
 * no kernel), so nothing that a client can see changes.  Two kernels with
 * the same code would give two step functions with one body, which LLVM
 * may merge: functions whose code is the same share a kernel (date_larger()
 * is int4larger() on the same int32, timestamp_larger() int8larger()).
 */

/* PERF: no kernel: call the function through fmgr */
const EEO_K_NONE: u8 = 0;
/* two arguments, int4 op int4 */
const EEO_K_INT4EQ: u8 = 1;
const EEO_K_INT4NE: u8 = 2;
const EEO_K_INT4LT: u8 = 3;
const EEO_K_INT4LE: u8 = 4;
const EEO_K_INT4GT: u8 = 5;
const EEO_K_INT4GE: u8 = 6;
const EEO_K_INT4PL: u8 = 7;
const EEO_K_INT4MI: u8 = 8;
const EEO_K_INT4MUL: u8 = 9;
const EEO_K_INT4DIV: u8 = 10;
const EEO_K_INT4MOD: u8 = 11;
const EEO_K_INT4LARGER: u8 = 12;
const EEO_K_INT4SMALLER: u8 = 13;
/* int8 op int8 */
const EEO_K_INT8EQ: u8 = 14;
const EEO_K_INT8NE: u8 = 15;
const EEO_K_INT8LT: u8 = 16;
const EEO_K_INT8LE: u8 = 17;
const EEO_K_INT8GT: u8 = 18;
const EEO_K_INT8GE: u8 = 19;
const EEO_K_INT8PL: u8 = 20;
const EEO_K_INT8MI: u8 = 21;
const EEO_K_INT8MUL: u8 = 22;
const EEO_K_INT8LARGER: u8 = 23;
const EEO_K_INT8SMALLER: u8 = 24;
/* int8 op int4 */
const EEO_K_INT84EQ: u8 = 25;
const EEO_K_INT84NE: u8 = 26;
const EEO_K_INT84LT: u8 = 27;
const EEO_K_INT84LE: u8 = 28;
const EEO_K_INT84GT: u8 = 29;
const EEO_K_INT84GE: u8 = 30;
const EEO_K_INT84PL: u8 = 31;
const EEO_K_INT84MI: u8 = 32;
/* int4 op int8 */
const EEO_K_INT48EQ: u8 = 33;
const EEO_K_INT48NE: u8 = 34;
const EEO_K_INT48LT: u8 = 35;
const EEO_K_INT48LE: u8 = 36;
const EEO_K_INT48GT: u8 = 37;
const EEO_K_INT48GE: u8 = 38;
/* float8 op float8 */
const EEO_K_FLOAT8EQ: u8 = 39;
const EEO_K_FLOAT8NE: u8 = 40;
const EEO_K_FLOAT8LT: u8 = 41;
const EEO_K_FLOAT8LE: u8 = 42;
const EEO_K_FLOAT8GT: u8 = 43;
const EEO_K_FLOAT8GE: u8 = 44;
const EEO_K_FLOAT8PL: u8 = 45;
const EEO_K_FLOAT8MI: u8 = 46;
const EEO_K_FLOAT8MUL: u8 = 47;
const EEO_K_FLOAT8LARGER: u8 = 48;
const EEO_K_FLOAT8SMALLER: u8 = 49;
/* int2 min() and max() */
const EEO_K_INT2LARGER: u8 = 50;
const EEO_K_INT2SMALLER: u8 = 51;
/* count(): the second argument, if any, is not read */
const EEO_K_INT8INC: u8 = 56;
/* sum(int4), sum(int2): not strict, used with both arguments not NULL */
const EEO_K_INT4_SUM: u8 = 57;
const EEO_K_INT2_SUM: u8 = 58;
/* one argument */
const EEO_K_INT4UM: u8 = 59;
const EEO_K_INT8UM: u8 = 60;
const EEO_K_INT8_INT4: u8 = 61;
const EEO_K_INT4_INT8: u8 = 62;
const EEO_K_FLOAT8_INT4: u8 = 63;

/*
 * PERF: the kernel of a strict built-in function of two arguments (or of
 * one, for int8inc), by its OID; EEO_K_NONE for any other function.
 */
const fn EEO_KERNEL2_FOR(fn_oid: Oid) -> u8 {
    match fn_oid as i32 {
        F_INT4EQ => EEO_K_INT4EQ,
        F_INT4NE => EEO_K_INT4NE,
        F_INT4LT => EEO_K_INT4LT,
        F_INT4LE => EEO_K_INT4LE,
        F_INT4GT => EEO_K_INT4GT,
        F_INT4GE => EEO_K_INT4GE,
        F_INT4PL => EEO_K_INT4PL,
        F_INT4MI => EEO_K_INT4MI,
        F_INT4MUL => EEO_K_INT4MUL,
        F_INT4DIV => EEO_K_INT4DIV,
        F_INT4MOD => EEO_K_INT4MOD,
        F_INT4LARGER => EEO_K_INT4LARGER,
        F_INT4SMALLER => EEO_K_INT4SMALLER,
        F_INT8EQ => EEO_K_INT8EQ,
        F_INT8NE => EEO_K_INT8NE,
        F_INT8LT => EEO_K_INT8LT,
        F_INT8LE => EEO_K_INT8LE,
        F_INT8GT => EEO_K_INT8GT,
        F_INT8GE => EEO_K_INT8GE,
        F_INT8PL => EEO_K_INT8PL,
        F_INT8MI => EEO_K_INT8MI,
        F_INT8MUL => EEO_K_INT8MUL,
        F_INT8LARGER => EEO_K_INT8LARGER,
        F_INT8SMALLER => EEO_K_INT8SMALLER,
        F_INT84EQ => EEO_K_INT84EQ,
        F_INT84NE => EEO_K_INT84NE,
        F_INT84LT => EEO_K_INT84LT,
        F_INT84LE => EEO_K_INT84LE,
        F_INT84GT => EEO_K_INT84GT,
        F_INT84GE => EEO_K_INT84GE,
        F_INT84PL => EEO_K_INT84PL,
        F_INT84MI => EEO_K_INT84MI,
        F_INT48EQ => EEO_K_INT48EQ,
        F_INT48NE => EEO_K_INT48NE,
        F_INT48LT => EEO_K_INT48LT,
        F_INT48LE => EEO_K_INT48LE,
        F_INT48GT => EEO_K_INT48GT,
        F_INT48GE => EEO_K_INT48GE,
        F_FLOAT8EQ => EEO_K_FLOAT8EQ,
        F_FLOAT8NE => EEO_K_FLOAT8NE,
        F_FLOAT8LT => EEO_K_FLOAT8LT,
        F_FLOAT8LE => EEO_K_FLOAT8LE,
        F_FLOAT8GT => EEO_K_FLOAT8GT,
        F_FLOAT8GE => EEO_K_FLOAT8GE,
        F_FLOAT8PL => EEO_K_FLOAT8PL,
        F_FLOAT8MI => EEO_K_FLOAT8MI,
        F_FLOAT8MUL => EEO_K_FLOAT8MUL,
        F_FLOAT8LARGER => EEO_K_FLOAT8LARGER,
        F_FLOAT8SMALLER => EEO_K_FLOAT8SMALLER,
        F_INT2LARGER => EEO_K_INT2LARGER,
        F_INT2SMALLER => EEO_K_INT2SMALLER,
        /*
         * date_larger(): (dateVal1 > dateVal2) ? dateVal1 : dateVal2 of two
         * DateADTs, which are int32s: int4larger()
         */
        F_DATE_LARGER => EEO_K_INT4LARGER,
        F_DATE_SMALLER => EEO_K_INT4SMALLER,
        /*
         * timestamp_larger() (and timestamptz_larger(), the same C
         * function): timestamp_cmp_internal(dt1, dt2) > 0 ? dt1 : dt2, which
         * compares the int64s: int8larger()
         */
        F_TIMESTAMP_LARGER | F_TIMESTAMPTZ_LARGER => EEO_K_INT8LARGER,
        F_TIMESTAMP_SMALLER | F_TIMESTAMPTZ_SMALLER => EEO_K_INT8SMALLER,
        _ => EEO_K_NONE,
    }
}

/* PERF: the kernel of a strict built-in function of one argument */
const fn EEO_KERNEL1_FOR(fn_oid: Oid) -> u8 {
    match fn_oid as i32 {
        F_INT4UM => EEO_K_INT4UM,
        F_INT8UM => EEO_K_INT8UM,
        F_INT8_INT4 => EEO_K_INT8_INT4,
        F_INT4_INT8 => EEO_K_INT4_INT8,
        F_FLOAT8_INT4 => EEO_K_FLOAT8_INT4,
        _ => EEO_K_NONE,
    }
}

/*
 * PERF: the kernel of an aggregate's by-value transition function (the
 * function in pertrans->transfn, which is the combine function when
 * combining), for a step whose strictness matches the function's.
 */
const fn EEO_TRANS_KERNEL_FOR(fn_oid: Oid, strict: bool) -> u8 {
    if strict {
        match fn_oid as i32 {
            /* count(*) and count(any) */
            F_INT8INC | F_INT8INC_ANY => EEO_K_INT8INC,
            /* min() and max(); sum(float8); combining count() and sum(int4) */
            F_INT4LARGER
            | F_INT4SMALLER
            | F_INT8LARGER
            | F_INT8SMALLER
            | F_INT2LARGER
            | F_INT2SMALLER
            | F_FLOAT8LARGER
            | F_FLOAT8SMALLER
            | F_DATE_LARGER
            | F_DATE_SMALLER
            | F_TIMESTAMP_LARGER
            | F_TIMESTAMPTZ_LARGER
            | F_TIMESTAMP_SMALLER
            | F_TIMESTAMPTZ_SMALLER
            | F_FLOAT8PL
            | F_INT8PL => EEO_KERNEL2_FOR(fn_oid),
            _ => EEO_K_NONE,
        }
    } else {
        match fn_oid as i32 {
            F_INT4_SUM => EEO_K_INT4_SUM,
            F_INT2_SUM => EEO_K_INT2_SUM,
            _ => EEO_K_NONE,
        }
    }
}

/*
 * PERF: the kernels of the functions with OIDs below EEO_KERNEL_NOIDS (all
 * built-in OIDs that have one), by OID: [one argument, two arguments,
 * strict transition function, transition function that is not strict].
 * EEO_STEP_KERNEL runs for steps of every expression made ready.
 */
const EEO_KERNEL_NOIDS: usize = 4096;

static EEO_KERNEL_BY_OID: [[u8; 4]; EEO_KERNEL_NOIDS] = {
    let mut table = [[EEO_K_NONE; 4]; EEO_KERNEL_NOIDS];
    let mut oid = 0;

    while oid < EEO_KERNEL_NOIDS {
        table[oid] = [
            EEO_KERNEL1_FOR(oid as Oid),
            EEO_KERNEL2_FOR(oid as Oid),
            EEO_TRANS_KERNEL_FOR(oid as Oid, true),
            EEO_TRANS_KERNEL_FOR(oid as Oid, false),
        ];
        oid += 1;
    }
    table
};

/* PERF: the kernel of function fn_oid, of kind (an index of EEO_KERNEL_BY_OID) */
#[inline(always)]
fn EEO_KERNEL_OF(fn_oid: Oid, kind: usize) -> u8 {
    if (fn_oid as usize) < EEO_KERNEL_NOIDS {
        EEO_KERNEL_BY_OID[fn_oid as usize][kind]
    } else {
        EEO_K_NONE
    }
}

/*
 * PERF: the kernel for the step at op, whose opcode is still an
 * ExprEvalOp: that of the built-in function the step calls, EEO_K_NONE if
 * it calls none that has a kernel.
 */
#[inline(always)]
unsafe fn EEO_STEP_KERNEL(op: *const ExprEvalStep) -> u8 {
    match (*op).opcode as ExprEvalOp {
        EEOP_FUNCEXPR_STRICT_1 => EEO_KERNEL_OF((*(*op).d.func.finfo).fn_oid, 0),
        EEOP_FUNCEXPR_STRICT_2 => EEO_KERNEL_OF((*(*op).d.func.finfo).fn_oid, 1),
        EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL | EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL => {
            EEO_KERNEL_OF(
                (*(*(*(*op).d.agg_trans.pertrans).transfn_fcinfo).flinfo).fn_oid,
                2,
            )
        }
        EEOP_AGG_PLAIN_TRANS_BYVAL => EEO_KERNEL_OF(
            (*(*(*(*op).d.agg_trans.pertrans).transfn_fcinfo).flinfo).fn_oid,
            3,
        ),
        _ => EEO_K_NONE,
    }
}

/*
 * PERF: a strict function of two arguments, by kernel: a is the first
 * argument, b points to the second (not read by EEO_K_INT8INC, which may
 * have none).  None where the function would do more than the plain
 * operation: the caller then calls it.
 */
#[inline(always)]
unsafe fn EEO_KERNEL2(kernel: u8, a: Datum, b: *const NullableDatum) -> Option<Datum> {
    macro_rules! i4 {
        ($d:expr) => {
            DatumGetInt32($d)
        };
    }
    macro_rules! i8 {
        ($d:expr) => {
            DatumGetInt64($d)
        };
    }
    macro_rules! f8 {
        ($d:expr) => {
            DatumGetFloat8($d)
        };
    }
    macro_rules! bv {
        () => {
            (*b).value
        };
    }

    Some(match kernel {
        /* int4eq() and the others: PG_RETURN_BOOL(arg1 op arg2) */
        EEO_K_INT4EQ => BoolGetDatum(i4!(a) == i4!(bv!())),
        EEO_K_INT4NE => BoolGetDatum(i4!(a) != i4!(bv!())),
        EEO_K_INT4LT => BoolGetDatum(i4!(a) < i4!(bv!())),
        EEO_K_INT4LE => BoolGetDatum(i4!(a) <= i4!(bv!())),
        EEO_K_INT4GT => BoolGetDatum(i4!(a) > i4!(bv!())),
        EEO_K_INT4GE => BoolGetDatum(i4!(a) >= i4!(bv!())),
        /* int4pl() and the others: the error on overflow is the function's */
        EEO_K_INT4PL => Int32GetDatum(i4!(a).checked_add(i4!(bv!()))?),
        EEO_K_INT4MI => Int32GetDatum(i4!(a).checked_sub(i4!(bv!()))?),
        EEO_K_INT4MUL => Int32GetDatum(i4!(a).checked_mul(i4!(bv!()))?),
        EEO_K_INT4DIV => {
            let arg2: int32 = i4!(bv!());

            /* division by zero, and -1, which int4div() treats apart */
            if arg2 == 0 || arg2 == -1 {
                return None;
            }
            Int32GetDatum(i4!(a).wrapping_div(arg2))
        }
        EEO_K_INT4MOD => {
            let arg2: int32 = i4!(bv!());

            if arg2 == 0 || arg2 == -1 {
                return None;
            }
            Int32GetDatum(i4!(a).wrapping_rem(arg2))
        }
        /* int4larger(): (arg1 > arg2) ? arg1 : arg2 */
        EEO_K_INT4LARGER => {
            let arg1: int32 = i4!(a);
            let arg2: int32 = i4!(bv!());

            Int32GetDatum(if arg1 > arg2 { arg1 } else { arg2 })
        }
        EEO_K_INT4SMALLER => {
            let arg1: int32 = i4!(a);
            let arg2: int32 = i4!(bv!());

            Int32GetDatum(if arg1 < arg2 { arg1 } else { arg2 })
        }
        EEO_K_INT8EQ => BoolGetDatum(i8!(a) == i8!(bv!())),
        EEO_K_INT8NE => BoolGetDatum(i8!(a) != i8!(bv!())),
        EEO_K_INT8LT => BoolGetDatum(i8!(a) < i8!(bv!())),
        EEO_K_INT8LE => BoolGetDatum(i8!(a) <= i8!(bv!())),
        EEO_K_INT8GT => BoolGetDatum(i8!(a) > i8!(bv!())),
        EEO_K_INT8GE => BoolGetDatum(i8!(a) >= i8!(bv!())),
        EEO_K_INT8PL => Int64GetDatum(i8!(a).checked_add(i8!(bv!()))?),
        EEO_K_INT8MI => Int64GetDatum(i8!(a).checked_sub(i8!(bv!()))?),
        EEO_K_INT8MUL => Int64GetDatum(i8!(a).checked_mul(i8!(bv!()))?),
        EEO_K_INT8LARGER => {
            let arg1: int64 = i8!(a);
            let arg2: int64 = i8!(bv!());

            Int64GetDatum(if arg1 > arg2 { arg1 } else { arg2 })
        }
        EEO_K_INT8SMALLER => {
            let arg1: int64 = i8!(a);
            let arg2: int64 = i8!(bv!());

            Int64GetDatum(if arg1 < arg2 { arg1 } else { arg2 })
        }
        /* int84eq() and the others: the int4 widened to int64 */
        EEO_K_INT84EQ => BoolGetDatum(i8!(a) == i4!(bv!()) as int64),
        EEO_K_INT84NE => BoolGetDatum(i8!(a) != i4!(bv!()) as int64),
        EEO_K_INT84LT => BoolGetDatum(i8!(a) < i4!(bv!()) as int64),
        EEO_K_INT84LE => BoolGetDatum(i8!(a) <= i4!(bv!()) as int64),
        EEO_K_INT84GT => BoolGetDatum(i8!(a) > i4!(bv!()) as int64),
        EEO_K_INT84GE => BoolGetDatum(i8!(a) >= i4!(bv!()) as int64),
        EEO_K_INT84PL => Int64GetDatum(i8!(a).checked_add(i4!(bv!()) as int64)?),
        EEO_K_INT84MI => Int64GetDatum(i8!(a).checked_sub(i4!(bv!()) as int64)?),
        EEO_K_INT48EQ => BoolGetDatum(i4!(a) as int64 == i8!(bv!())),
        EEO_K_INT48NE => BoolGetDatum(i4!(a) as int64 != i8!(bv!())),
        EEO_K_INT48LT => BoolGetDatum((i4!(a) as int64) < i8!(bv!())),
        EEO_K_INT48LE => BoolGetDatum(i4!(a) as int64 <= i8!(bv!())),
        EEO_K_INT48GT => BoolGetDatum(i4!(a) as int64 > i8!(bv!())),
        EEO_K_INT48GE => BoolGetDatum(i4!(a) as int64 >= i8!(bv!())),
        /* float8eq() and the others: float8_eq() and the others */
        EEO_K_FLOAT8EQ => BoolGetDatum(float8_eq(f8!(a), f8!(bv!()))),
        EEO_K_FLOAT8NE => BoolGetDatum(float8_ne(f8!(a), f8!(bv!()))),
        EEO_K_FLOAT8LT => BoolGetDatum(float8_lt(f8!(a), f8!(bv!()))),
        EEO_K_FLOAT8LE => BoolGetDatum(float8_le(f8!(a), f8!(bv!()))),
        EEO_K_FLOAT8GT => BoolGetDatum(float8_gt(f8!(a), f8!(bv!()))),
        EEO_K_FLOAT8GE => BoolGetDatum(float8_ge(f8!(a), f8!(bv!()))),
        /*
         * float8pl() and the others: float8_pl() and the others, whose
         * result is the plain operation's unless it is infinite (or, for a
         * product, zero), where they may raise an error.
         */
        EEO_K_FLOAT8PL => {
            let result: float8 = f8!(a) + f8!(bv!());

            if result.is_infinite() {
                return None;
            }
            Float8GetDatum(result)
        }
        EEO_K_FLOAT8MI => {
            let result: float8 = f8!(a) - f8!(bv!());

            if result.is_infinite() {
                return None;
            }
            Float8GetDatum(result)
        }
        EEO_K_FLOAT8MUL => {
            let result: float8 = f8!(a) * f8!(bv!());

            if result.is_infinite() || result == 0.0 {
                return None;
            }
            Float8GetDatum(result)
        }
        /* float8larger(): float8_gt(arg1, arg2) ? arg1 : arg2 */
        EEO_K_FLOAT8LARGER => {
            let arg1: float8 = f8!(a);
            let arg2: float8 = f8!(bv!());

            Float8GetDatum(if float8_gt(arg1, arg2) { arg1 } else { arg2 })
        }
        EEO_K_FLOAT8SMALLER => {
            let arg1: float8 = f8!(a);
            let arg2: float8 = f8!(bv!());

            Float8GetDatum(if float8_lt(arg1, arg2) { arg1 } else { arg2 })
        }
        EEO_K_INT2LARGER => {
            let arg1: int16 = DatumGetInt16(a);
            let arg2: int16 = DatumGetInt16(bv!());

            Int16GetDatum(if arg1 > arg2 { arg1 } else { arg2 })
        }
        EEO_K_INT2SMALLER => {
            let arg1: int16 = DatumGetInt16(a);
            let arg2: int16 = DatumGetInt16(bv!());

            Int16GetDatum(if arg1 < arg2 { arg1 } else { arg2 })
        }
        /* int8inc(): arg + 1, the error on overflow is the function's */
        EEO_K_INT8INC => Int64GetDatum(i8!(a).checked_add(1)?),
        /* int4_sum() with both arguments not NULL: oldsum + newval, wrapping */
        EEO_K_INT4_SUM => Int64GetDatum(i8!(a).wrapping_add(i4!(bv!()) as int64)),
        EEO_K_INT2_SUM => Int64GetDatum(i8!(a).wrapping_add(DatumGetInt16(bv!()) as int64)),
        _ => return None,
    })
}

/* PERF: a strict function of one argument, by kernel; see EEO_KERNEL2 */
#[inline(always)]
fn EEO_KERNEL1(kernel: u8, a: Datum) -> Option<Datum> {
    Some(match kernel {
        /* int4um(): -arg, the error for INT_MIN is the function's */
        EEO_K_INT4UM => Int32GetDatum(DatumGetInt32(a).checked_neg()?),
        EEO_K_INT8UM => Int64GetDatum(DatumGetInt64(a).checked_neg()?),
        /* int48(): the int4 widened */
        EEO_K_INT8_INT4 => Int64GetDatum(DatumGetInt32(a) as int64),
        /* int84(): the int8 if it fits, else the function's error */
        EEO_K_INT4_INT8 => Int32GetDatum(int32::try_from(DatumGetInt64(a)).ok()?),
        /* i4tod(): (float8) num */
        EEO_K_FLOAT8_INT4 => Float8GetDatum(DatumGetInt32(a) as float8),
        _ => return None,
    })
}

/*
 * PERF: the step functions made for a kernel.  Each does what its opcode's
 * step does, with the kernel in place of the call through fmgr; where the
 * kernel gives up, or where the step would do more than call the function
 * (a NULL transition value of a function that is not strict, the first
 * input of a group), it ends by jumping to the opcode's own step function
 * (*_CALL, the C's code), which does the whole step as 19.0 does.  So the
 * step that makes the call needs no stack frame of its own.
 */

/* PERF: EEOP_FUNCEXPR_STRICT_1 for a function with kernel KID */
#[inline(always)]
unsafe fn CASE_EEOP_FUNCEXPR_STRICT_1_K<const KID: u8, K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let args: *mut NullableDatum = fcinfo_args((*op).d.func.fcinfo_data);

    /* strict function, so check for NULL args */
    if (*args.add(0)).isnull {
        *(*op).resnull = true;
    } else {
        match EEO_KERNEL1(KID, (*args.add(0)).value) {
            Some(d) => {
                *(*op).resvalue = d;
                *(*op).resnull = false;
            }
            None => return CASE_EEOP_FUNCEXPR_STRICT_1_CALL(op, ctx),
        }
    }
    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* PERF: EEOP_FUNCEXPR_STRICT_2 for a function with kernel KID */
#[inline(always)]
unsafe fn CASE_EEOP_FUNCEXPR_STRICT_2_K<const KID: u8, K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let args: *mut NullableDatum = fcinfo_args((*op).d.func.fcinfo_data);

    /* strict function, so check for NULL args */
    if (*args.add(0)).isnull || (*args.add(1)).isnull {
        *(*op).resnull = true;
    } else {
        match EEO_KERNEL2(KID, (*args.add(0)).value, args.add(1)) {
            Some(d) => {
                *(*op).resvalue = d;
                *(*op).resnull = false;
            }
            None => return CASE_EEOP_FUNCEXPR_STRICT_2_CALL(op, ctx),
        }
    }
    return EEO_NEXT_THEN::<K>(op, ctx);
}

/*
 * PERF: EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, _STRICT_BYVAL and _BYVAL
 * (OPC) for a transition function with kernel KID.  The kernel computes the
 * new transition value from the old one and the input in fcinfo->args[1]
 * (which the steps before this one filled in), as the function would.  A
 * by-value built-in function allocates nothing, so the switch to the
 * per-tuple context is left out, and so are the stores of the old value in
 * fcinfo->args[0] and of fcinfo->isnull: every caller of the transition
 * function stores them before each call, nothing reads them otherwise.
 * The new value is not NULL: the strict functions return an argument or a
 * sum, int4_sum() and int2_sum() a sum when both arguments are not NULL.
 * aggstate's curaggcontext, current_set and curpertrans are set as
 * ExecAggPlainTransByVal() sets them.
 */
#[inline(always)]
unsafe fn EEO_AGG_PLAIN_TRANS_BYVAL_K<const OPC: ExprEvalOp, const KID: u8, K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);
    let args: *mut NullableDatum = fcinfo_args((*pertrans).transfn_fcinfo);

    Assert!((*pertrans).transtypeByVal);

    if OPC == EEOP_AGG_PLAIN_TRANS_BYVAL {
        /* not strict: the kernel is for both arguments not NULL */
        if (*pergroup).transValueIsNull || (*args.add(1)).isnull {
            return CASE_EEOP_AGG_PLAIN_TRANS_BYVAL_CALL(op, ctx);
        }
    } else {
        if OPC == EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL && (*pergroup).noTransValue {
            /* the first input of the group initializes the transition value */
            return CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_CALL(op, ctx);
        }
        /* invoke transition function, unless prevented by strictness */
        if !likely(!(*pergroup).transValueIsNull) {
            return EEO_NEXT_THEN::<K>(op, ctx);
        }
    }

    match EEO_KERNEL2(KID, (*pergroup).transValue, args.add(1)) {
        Some(d) => {
            /* cf. select_current_set() */
            (*aggstate).curaggcontext = (*op).d.agg_trans.aggcontext;
            (*aggstate).current_set = (*op).d.agg_trans.setno;

            /* set up aggstate->curpertrans for AggGetAggref() */
            (*aggstate).curpertrans = pertrans;

            (*pergroup).transValue = d;
            (*pergroup).transValueIsNull = false;
        }
        None => {
            return if OPC == EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL {
                CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_CALL(op, ctx)
            } else if OPC == EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL {
                CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_CALL(op, ctx)
            } else {
                CASE_EEOP_AGG_PLAIN_TRANS_BYVAL_CALL(op, ctx)
            };
        }
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_K<const KID: u8, K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    EEO_AGG_PLAIN_TRANS_BYVAL_K::<EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL, KID, K>(op, ctx)
}

#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_K<const KID: u8, K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    EEO_AGG_PLAIN_TRANS_BYVAL_K::<EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL, KID, K>(op, ctx)
}

#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_BYVAL_K<const KID: u8, K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    EEO_AGG_PLAIN_TRANS_BYVAL_K::<EEOP_AGG_PLAIN_TRANS_BYVAL, KID, K>(op, ctx)
}

/*
 * PERF: the opcode's own step function, out of line: where a kernel step
 * gives up, it jumps here.  That runs the step as 19.0 does and dispatches
 * to the next step, whose own step function (alone or fused with the steps
 * after it) runs the rest of the expression: the same steps in the same
 * order as the rest of a fused sequence would.  Being out of line and
 * ending in a dispatch, it is reached by a jump, so the kernel step needs
 * no stack frame of its own.
 */
macro_rules! eeo_kernel_call {
    ($($name:ident = $func:ident;)*) => {
        $(
            #[inline(never)]
            unsafe fn $name(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
                $func::<EEODispatch>(op, ctx)
            }
        )*
    };
}

eeo_kernel_call! {
    CASE_EEOP_FUNCEXPR_STRICT_1_CALL = CASE_EEOP_FUNCEXPR_STRICT_1;
    CASE_EEOP_FUNCEXPR_STRICT_2_CALL = CASE_EEOP_FUNCEXPR_STRICT_2;
    CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL_CALL = CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL;
    CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL_CALL = CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL;
    CASE_EEOP_AGG_PLAIN_TRANS_BYVAL_CALL = CASE_EEOP_AGG_PLAIN_TRANS_BYVAL;
}

/* strict function call with one argument */
/* EEO_CASE(EEOP_FUNCEXPR_STRICT_1) */
#[inline(always)]
unsafe fn CASE_EEOP_FUNCEXPR_STRICT_1<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let args: *mut NullableDatum = fcinfo_args(fcinfo);

    Assert!((*op).d.func.nargs == 1);

    /* strict function, so check for NULL args */
    if (*args.add(0)).isnull {
        *(*op).resnull = true;
    } else {
        let d: Datum;

        (*fcinfo).isnull = false;
        d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
        *(*op).resvalue = d;
        *(*op).resnull = (*(*op).d.func.fcinfo_data).isnull; /* PERF: see EEOP_FUNCEXPR */
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* strict function call with two arguments */
/* EEO_CASE(EEOP_FUNCEXPR_STRICT_2) */
#[inline(always)]
unsafe fn CASE_EEOP_FUNCEXPR_STRICT_2<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let args: *mut NullableDatum = fcinfo_args(fcinfo);

    Assert!((*op).d.func.nargs == 2);

    /* strict function, so check for NULL args */
    if (*args.add(0)).isnull || (*args.add(1)).isnull {
        *(*op).resnull = true;
    } else {
        let d: Datum;

        (*fcinfo).isnull = false;
        d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
        *(*op).resvalue = d;
        *(*op).resnull = (*(*op).d.func.fcinfo_data).isnull; /* PERF: see EEOP_FUNCEXPR */
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_FUNCEXPR_FUSAGE) */
unsafe fn CASE_EEOP_FUNCEXPR_FUSAGE(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* not common enough to inline */
    ExecEvalFuncExprFusage(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_FUNCEXPR_STRICT_FUSAGE) */
unsafe fn CASE_EEOP_FUNCEXPR_STRICT_FUSAGE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* not common enough to inline */
    ExecEvalFuncExprStrictFusage(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/*
 * If any of its clauses is FALSE, an AND's result is FALSE regardless
 * of the states of the rest of the clauses, so we can stop evaluating
 * and return FALSE immediately.  If none are FALSE and one or more is
 * NULL, we return NULL; otherwise we return TRUE.  This makes sense
 * when you interpret NULL as "don't know": perhaps one of the "don't
 * knows" would have been FALSE if we'd known its value.  Only when
 * all the inputs are known to be TRUE can we state confidently that
 * the AND's result is TRUE.
 */
/*
 * EEO_CASE(EEOP_BOOL_AND_STEP_FIRST), falling through into
 * EEO_CASE(EEOP_BOOL_AND_STEP): one arm for both opcodes, whose
 * first statement runs only for EEOP_BOOL_AND_STEP_FIRST.
 */
#[inline(always)]
unsafe fn CASE_BOOL_AND_STEP_FIRST_OR_BOOL_AND_STEP(
    opcode: ExprEvalOp,
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if opcode == EEOP_BOOL_AND_STEP_FIRST {
        *(*op).d.boolexpr.anynull = false;

        /*
         * EEOP_BOOL_AND_STEP_FIRST resets anynull, otherwise it's the
         * same as EEOP_BOOL_AND_STEP - so fall through to that.
         */

        /* FALL THROUGH */
    }

    /* EEO_CASE(EEOP_BOOL_AND_STEP) */
    if *(*op).resnull {
        *(*op).d.boolexpr.anynull = true;
    } else if !DatumGetBool(*(*op).resvalue) {
        /* result is already set to FALSE, need not change it */
        /* bail out early */
        return EEO_JUMP(ctx, (*op).d.boolexpr.jumpdone);
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_BOOL_AND_STEP_FIRST) */
unsafe fn CASE_EEOP_BOOL_AND_STEP_FIRST(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    CASE_BOOL_AND_STEP_FIRST_OR_BOOL_AND_STEP(EEOP_BOOL_AND_STEP_FIRST, op, ctx)
}

/* EEO_CASE(EEOP_BOOL_AND_STEP) */
unsafe fn CASE_EEOP_BOOL_AND_STEP(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    CASE_BOOL_AND_STEP_FIRST_OR_BOOL_AND_STEP(EEOP_BOOL_AND_STEP, op, ctx)
}

/* EEO_CASE(EEOP_BOOL_AND_STEP_LAST) */
unsafe fn CASE_EEOP_BOOL_AND_STEP_LAST(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if *(*op).resnull {
        /* result is already set to NULL, need not change it */
    } else if !DatumGetBool(*(*op).resvalue) {
        /* result is already set to FALSE, need not change it */

        /*
         * No point jumping early to jumpdone - would be same target
         * (as this is the last argument to the AND expression),
         * except more expensive.
         */
    } else if *(*op).d.boolexpr.anynull {
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;
    } else {
        /* result is already set to TRUE, need not change it */
    }

    return EEO_NEXT(op, ctx);
}

/*
 * If any of its clauses is TRUE, an OR's result is TRUE regardless of
 * the states of the rest of the clauses, so we can stop evaluating
 * and return TRUE immediately.  If none are TRUE and one or more is
 * NULL, we return NULL; otherwise we return FALSE.  This makes sense
 * when you interpret NULL as "don't know": perhaps one of the "don't
 * knows" would have been TRUE if we'd known its value.  Only when all
 * the inputs are known to be FALSE can we state confidently that the
 * OR's result is FALSE.
 */
/*
 * EEO_CASE(EEOP_BOOL_OR_STEP_FIRST), falling through into
 * EEO_CASE(EEOP_BOOL_OR_STEP): one arm for both opcodes, whose
 * first statement runs only for EEOP_BOOL_OR_STEP_FIRST.
 */
#[inline(always)]
unsafe fn CASE_BOOL_OR_STEP_FIRST_OR_BOOL_OR_STEP(
    opcode: ExprEvalOp,
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if opcode == EEOP_BOOL_OR_STEP_FIRST {
        *(*op).d.boolexpr.anynull = false;

        /*
         * EEOP_BOOL_OR_STEP_FIRST resets anynull, otherwise it's the same
         * as EEOP_BOOL_OR_STEP - so fall through to that.
         */

        /* FALL THROUGH */
    }

    /* EEO_CASE(EEOP_BOOL_OR_STEP) */
    if *(*op).resnull {
        *(*op).d.boolexpr.anynull = true;
    } else if DatumGetBool(*(*op).resvalue) {
        /* result is already set to TRUE, need not change it */
        /* bail out early */
        return EEO_JUMP(ctx, (*op).d.boolexpr.jumpdone);
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_BOOL_OR_STEP_FIRST) */
unsafe fn CASE_EEOP_BOOL_OR_STEP_FIRST(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    CASE_BOOL_OR_STEP_FIRST_OR_BOOL_OR_STEP(EEOP_BOOL_OR_STEP_FIRST, op, ctx)
}

/* EEO_CASE(EEOP_BOOL_OR_STEP) */
unsafe fn CASE_EEOP_BOOL_OR_STEP(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    CASE_BOOL_OR_STEP_FIRST_OR_BOOL_OR_STEP(EEOP_BOOL_OR_STEP, op, ctx)
}

/* EEO_CASE(EEOP_BOOL_OR_STEP_LAST) */
unsafe fn CASE_EEOP_BOOL_OR_STEP_LAST(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if *(*op).resnull {
        /* result is already set to NULL, need not change it */
    } else if DatumGetBool(*(*op).resvalue) {
        /* result is already set to TRUE, need not change it */

        /*
         * No point jumping to jumpdone - would be same target (as
         * this is the last argument to the AND expression), except
         * more expensive.
         */
    } else if *(*op).d.boolexpr.anynull {
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;
    } else {
        /* result is already set to FALSE, need not change it */
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_BOOL_NOT_STEP) */
unsafe fn CASE_EEOP_BOOL_NOT_STEP(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    /*
     * Evaluation of 'not' is simple... if expr is false, then return
     * 'true' and vice versa.  It's safe to do this even on a
     * nominally null value, so we ignore resnull; that means that
     * NULL in produces NULL out, which is what we want.
     */
    *(*op).resvalue = BoolGetDatum(!DatumGetBool(*(*op).resvalue));

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_QUAL) */
#[inline(always)]
unsafe fn CASE_EEOP_QUAL<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    /* simplified version of BOOL_AND_STEP for use by ExecQual() */

    /* If argument (also result) is false or null ... */
    if *(*op).resnull || !DatumGetBool(*(*op).resvalue) {
        /* ... bail out early, returning FALSE */
        *(*op).resnull = false;
        *(*op).resvalue = BoolGetDatum(false);
        return EEO_JUMP(ctx, (*op).d.qualexpr.jumpdone);
    }

    /*
     * Otherwise, leave the TRUE value in place, in case this is the
     * last qual.  Then, TRUE is the correct answer.
     */

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_JUMP) */
#[inline(always)]
unsafe fn CASE_EEOP_JUMP<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    /* Unconditionally jump to target step */
    return EEO_JUMP(ctx, (*op).d.jump.jumpdone);
}

/* EEO_CASE(EEOP_JUMP_IF_NULL) */
#[inline(always)]
unsafe fn CASE_EEOP_JUMP_IF_NULL<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    /* Transfer control if current result is null */
    if *(*op).resnull {
        return EEO_JUMP(ctx, (*op).d.jump.jumpdone);
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_JUMP_IF_NOT_NULL) */
#[inline(always)]
unsafe fn CASE_EEOP_JUMP_IF_NOT_NULL<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    /* Transfer control if current result is non-null */
    if !*(*op).resnull {
        return EEO_JUMP(ctx, (*op).d.jump.jumpdone);
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_JUMP_IF_NOT_TRUE) */
#[inline(always)]
unsafe fn CASE_EEOP_JUMP_IF_NOT_TRUE<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    /* Transfer control if current result is null or false */
    if *(*op).resnull || !DatumGetBool(*(*op).resvalue) {
        return EEO_JUMP(ctx, (*op).d.jump.jumpdone);
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_NULLTEST_ISNULL) */
unsafe fn CASE_EEOP_NULLTEST_ISNULL(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    *(*op).resvalue = BoolGetDatum(*(*op).resnull);
    *(*op).resnull = false;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NULLTEST_ISNOTNULL) */
unsafe fn CASE_EEOP_NULLTEST_ISNOTNULL(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    *(*op).resvalue = BoolGetDatum(!*(*op).resnull);
    *(*op).resnull = false;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NULLTEST_ROWISNULL) */
unsafe fn CASE_EEOP_NULLTEST_ROWISNULL(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* out of line implementation: too large */
    ExecEvalRowNull(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NULLTEST_ROWISNOTNULL) */
unsafe fn CASE_EEOP_NULLTEST_ROWISNOTNULL(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* out of line implementation: too large */
    ExecEvalRowNotNull(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* BooleanTest implementations for all booltesttypes */

/* EEO_CASE(EEOP_BOOLTEST_IS_TRUE) */
unsafe fn CASE_EEOP_BOOLTEST_IS_TRUE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if *(*op).resnull {
        *(*op).resvalue = BoolGetDatum(false);
        *(*op).resnull = false;
    }
    /* else, input value is the correct output as well */

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_BOOLTEST_IS_NOT_TRUE) */
unsafe fn CASE_EEOP_BOOLTEST_IS_NOT_TRUE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if *(*op).resnull {
        *(*op).resvalue = BoolGetDatum(true);
        *(*op).resnull = false;
    } else {
        *(*op).resvalue = BoolGetDatum(!DatumGetBool(*(*op).resvalue));
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_BOOLTEST_IS_FALSE) */
unsafe fn CASE_EEOP_BOOLTEST_IS_FALSE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if *(*op).resnull {
        *(*op).resvalue = BoolGetDatum(false);
        *(*op).resnull = false;
    } else {
        *(*op).resvalue = BoolGetDatum(!DatumGetBool(*(*op).resvalue));
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_BOOLTEST_IS_NOT_FALSE) */
unsafe fn CASE_EEOP_BOOLTEST_IS_NOT_FALSE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    if *(*op).resnull {
        *(*op).resvalue = BoolGetDatum(true);
        *(*op).resnull = false;
    }
    /* else, input value is the correct output as well */

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_PARAM_EXEC) */
unsafe fn CASE_EEOP_PARAM_EXEC(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* out of line implementation: too large */
    ExecEvalParamExec(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_PARAM_EXTERN) */
unsafe fn CASE_EEOP_PARAM_EXTERN(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* out of line implementation: too large */
    ExecEvalParamExtern(state, op, econtext);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_PARAM_CALLBACK) */
/*
 * PERF: #[inline(always)] (the step can be fused, see EEO_FUSIONS) also
 * gives this function an attribute that CASE_EEOP_SBSREF_*, whose code is
 * the same at the machine level, lacks, so that LLVM's function merging
 * does not give the two one address: the C's labels have different
 * addresses, and ExecEvalStepOp() tells the opcodes apart by address.
 */
#[inline(always)]
unsafe fn CASE_EEOP_PARAM_CALLBACK<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* allow an extension module to supply a PARAM_EXTERN value */
    (*op).d.cparam.paramfunc.unwrap_unchecked()(state, op, econtext);
    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_PARAM_SET) */
unsafe fn CASE_EEOP_PARAM_SET(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* out of line, unlikely to matter performance-wise */
    ExecEvalParamSet(state, op, econtext);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_CASE_TESTVAL) */
unsafe fn CASE_EEOP_CASE_TESTVAL(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    *(*op).resvalue = *(*op).d.casetest.value;
    *(*op).resnull = *(*op).d.casetest.isnull;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_CASE_TESTVAL_EXT) */
#[inline(always)]
unsafe fn CASE_EEOP_CASE_TESTVAL_EXT<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let econtext: *mut ExprContext = (*ctx).econtext;

    *(*op).resvalue = (*econtext).caseValue_datum;
    *(*op).resnull = (*econtext).caseValue_isNull;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_MAKE_READONLY) */
unsafe fn CASE_EEOP_MAKE_READONLY(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    /*
     * Force a varlena value that might be read multiple times to R/O
     */
    if !*(*op).d.make_readonly.isnull {
        *(*op).resvalue = MakeExpandedObjectReadOnlyInternal(*(*op).d.make_readonly.value);
    }
    *(*op).resnull = *(*op).d.make_readonly.isnull;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_IOCOERCE) */
unsafe fn CASE_EEOP_IOCOERCE(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    /*
     * Evaluate a CoerceViaIO node.  This can be quite a hot path, so
     * inline as much work as possible.  The source value is in our
     * result variable.
     *
     * Also look at ExecEvalCoerceViaIOSafe() if you change anything
     * here.
     */
    let str: *mut c_char;

    /* call output function (similar to OutputFunctionCall) */
    if *(*op).resnull {
        /* output functions are not called on nulls */
        str = null_mut();
    } else {
        let fcinfo_out: FunctionCallInfo;

        fcinfo_out = (*op).d.iocoerce.fcinfo_data_out;
        (*fcinfo_args(fcinfo_out).add(0)).value = *(*op).resvalue;
        (*fcinfo_args(fcinfo_out).add(0)).isnull = false;

        (*fcinfo_out).isnull = false;
        str = DatumGetCString(FunctionCallInvoke(fcinfo_out));

        /* OutputFunctionCall assumes result isn't null */
        Assert!(!(*fcinfo_out).isnull);
    }

    /* call input function (similar to InputFunctionCall) */
    if !(*(*op).d.iocoerce.finfo_in).fn_strict || !str.is_null() {
        let fcinfo_in: FunctionCallInfo;
        let d: Datum;

        fcinfo_in = (*op).d.iocoerce.fcinfo_data_in;
        (*fcinfo_args(fcinfo_in).add(0)).value = PointerGetDatum(str);
        (*fcinfo_args(fcinfo_in).add(0)).isnull = *(*op).resnull;
        /* second and third arguments are already set up */

        (*fcinfo_in).isnull = false;
        d = FunctionCallInvoke(fcinfo_in);
        *(*op).resvalue = d;

        /* Should get null result if and only if str is NULL */
        if str.is_null() {
            Assert!(*(*op).resnull);
            Assert!((*fcinfo_in).isnull);
        } else {
            Assert!(!*(*op).resnull);
            Assert!(!(*fcinfo_in).isnull);
        }
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_IOCOERCE_SAFE) */
unsafe fn CASE_EEOP_IOCOERCE_SAFE(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    ExecEvalCoerceViaIOSafe(state, op);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_DISTINCT) */
unsafe fn CASE_EEOP_DISTINCT(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    /*
     * IS DISTINCT FROM must evaluate arguments (already done into
     * fcinfo->args) to determine whether they are NULL; if either is
     * NULL then the result is determined.  If neither is NULL, then
     * proceed to evaluate the comparison function, which is just the
     * type's standard equality operator.  We need not care whether
     * that function is strict.  Because the handling of nulls is
     * different, we can't just reuse EEOP_FUNCEXPR.
     */
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;

    /* check function arguments for NULLness */
    if (*fcinfo_args(fcinfo).add(0)).isnull && (*fcinfo_args(fcinfo).add(1)).isnull {
        /* Both NULL? Then is not distinct... */
        *(*op).resvalue = BoolGetDatum(false);
        *(*op).resnull = false;
    } else if (*fcinfo_args(fcinfo).add(0)).isnull || (*fcinfo_args(fcinfo).add(1)).isnull {
        /* Only one is NULL? Then is distinct... */
        *(*op).resvalue = BoolGetDatum(true);
        *(*op).resnull = false;
    } else {
        /* Neither null, so apply the equality function */
        let eqresult: Datum;

        (*fcinfo).isnull = false;
        eqresult = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
        /* Must invert result of "="; safe to do even if null */
        *(*op).resvalue = BoolGetDatum(!DatumGetBool(eqresult));
        *(*op).resnull = (*(*op).d.func.fcinfo_data).isnull; /* PERF: see EEOP_FUNCEXPR */
    }

    return EEO_NEXT(op, ctx);
}

/* see EEOP_DISTINCT for comments, this is just inverted */
/* EEO_CASE(EEOP_NOT_DISTINCT) */
#[inline(always)]
unsafe fn CASE_EEOP_NOT_DISTINCT<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;

    if (*fcinfo_args(fcinfo).add(0)).isnull && (*fcinfo_args(fcinfo).add(1)).isnull {
        *(*op).resvalue = BoolGetDatum(true);
        *(*op).resnull = false;
    } else if (*fcinfo_args(fcinfo).add(0)).isnull || (*fcinfo_args(fcinfo).add(1)).isnull {
        *(*op).resvalue = BoolGetDatum(false);
        *(*op).resnull = false;
    } else {
        let eqresult: Datum;

        (*fcinfo).isnull = false;
        eqresult = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
        *(*op).resvalue = eqresult;
        *(*op).resnull = (*(*op).d.func.fcinfo_data).isnull; /* PERF: see EEOP_FUNCEXPR */
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_NULLIF) */
#[inline(always)]
unsafe fn CASE_EEOP_NULLIF<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    /*
     * The arguments are already evaluated into fcinfo->args.
     */
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let save_arg0: Datum = (*fcinfo_args(fcinfo).add(0)).value;

    /* if either argument is NULL they can't be equal */
    if !(*fcinfo_args(fcinfo).add(0)).isnull && !(*fcinfo_args(fcinfo).add(1)).isnull {
        let result: Datum;

        /*
         * If first argument is of varlena type, it might be an
         * expanded datum.  We need to ensure that the value passed to
         * the comparison function is a read-only pointer.  However,
         * if we end by returning the first argument, that will be the
         * original read-write pointer if it was read-write.
         */
        if (*op).d.func.make_ro {
            (*fcinfo_args(fcinfo).add(0)).value = MakeExpandedObjectReadOnlyInternal(save_arg0);
        }

        (*fcinfo).isnull = false;
        result = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);

        /* if the arguments are equal return null */
        if !(*fcinfo).isnull && DatumGetBool(result) {
            *(*op).resvalue = 0 as Datum;
            *(*op).resnull = true;

            return EEO_NEXT_THEN::<K>(op, ctx);
        }
    }

    /* Arguments aren't equal, so return the first one */
    *(*op).resvalue = save_arg0;
    *(*op).resnull = (*fcinfo_args(fcinfo).add(0)).isnull;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_SQLVALUEFUNCTION) */
unsafe fn CASE_EEOP_SQLVALUEFUNCTION(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /*
     * Doesn't seem worthwhile to have an inline implementation
     * efficiency-wise.
     */
    ExecEvalSQLValueFunction(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_CURRENTOFEXPR) */
unsafe fn CASE_EEOP_CURRENTOFEXPR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* error invocation uses space, and shouldn't ever occur */
    ExecEvalCurrentOfExpr(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_NEXTVALUEEXPR) */
unsafe fn CASE_EEOP_NEXTVALUEEXPR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /*
     * Doesn't seem worthwhile to have an inline implementation
     * efficiency-wise.
     */
    ExecEvalNextValueExpr(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_RETURNINGEXPR) */
unsafe fn CASE_EEOP_RETURNINGEXPR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /*
     * The next op actually evaluates the expression.  If the OLD/NEW
     * row doesn't exist, skip that and return NULL.
     */
    if ((*state).flags as c_int & (*op).d.returningexpr.nullflag as c_int) != 0 {
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;

        return EEO_JUMP(ctx, (*op).d.returningexpr.jumpdone);
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ARRAYEXPR) */
unsafe fn CASE_EEOP_ARRAYEXPR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalArrayExpr(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ARRAYCOERCE) */
unsafe fn CASE_EEOP_ARRAYCOERCE(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalArrayCoerce(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ROW) */
unsafe fn CASE_EEOP_ROW(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalRow(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ROWCOMPARE_STEP) */
unsafe fn CASE_EEOP_ROWCOMPARE_STEP(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.rowcompare_step.fcinfo_data;
    let d: Datum;

    /* force NULL result if strict fn and NULL input */
    if (*(*op).d.rowcompare_step.finfo).fn_strict
        && ((*fcinfo_args(fcinfo).add(0)).isnull || (*fcinfo_args(fcinfo).add(1)).isnull)
    {
        *(*op).resnull = true;
        return EEO_JUMP(ctx, (*op).d.rowcompare_step.jumpnull);
    }

    /* Apply comparison function */
    (*fcinfo).isnull = false;
    d = (*op).d.rowcompare_step.fn_addr.unwrap_unchecked()(fcinfo);
    *(*op).resvalue = d;

    /* force NULL result if NULL function result */
    if (*fcinfo).isnull {
        *(*op).resnull = true;
        return EEO_JUMP(ctx, (*op).d.rowcompare_step.jumpnull);
    }
    *(*op).resnull = false;

    /* If unequal, no need to compare remaining columns */
    if DatumGetInt32(*(*op).resvalue) != 0 {
        return EEO_JUMP(ctx, (*op).d.rowcompare_step.jumpdone);
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_ROWCOMPARE_FINAL) */
unsafe fn CASE_EEOP_ROWCOMPARE_FINAL(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let cmpresult: int32 = DatumGetInt32(*(*op).resvalue);
    let cmptype: CompareType = (*op).d.rowcompare_final.cmptype;

    *(*op).resnull = false;
    match cmptype {
        /* EQ and NE cases aren't allowed here */
        COMPARE_LT => {
            *(*op).resvalue = BoolGetDatum(cmpresult < 0);
        }
        COMPARE_LE => {
            *(*op).resvalue = BoolGetDatum(cmpresult <= 0);
        }
        COMPARE_GE => {
            *(*op).resvalue = BoolGetDatum(cmpresult >= 0);
        }
        COMPARE_GT => {
            *(*op).resvalue = BoolGetDatum(cmpresult > 0);
        }
        _ => {
            Assert!(false);
        }
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_MINMAX) */
unsafe fn CASE_EEOP_MINMAX(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalMinMax(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_FIELDSELECT) */
unsafe fn CASE_EEOP_FIELDSELECT(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalFieldSelect(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_FIELDSTORE_DEFORM) */
unsafe fn CASE_EEOP_FIELDSTORE_DEFORM(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalFieldStoreDeForm(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_FIELDSTORE_FORM) */
unsafe fn CASE_EEOP_FIELDSTORE_FORM(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalFieldStoreForm(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_SBSREF_SUBSCRIPTS) */
unsafe fn CASE_EEOP_SBSREF_SUBSCRIPTS(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* Precheck SubscriptingRef subscript(s) */
    if (*op).d.sbsref_subscript.subscriptfunc.unwrap_unchecked()(state, op, econtext) {
        return EEO_NEXT(op, ctx);
    } else {
        /* Subscript is null, short-circuit SubscriptingRef to NULL */
        return EEO_JUMP(ctx, (*op).d.sbsref_subscript.jumpdone);
    }
}

/*
 * EEO_CASE(EEOP_SBSREF_OLD)
 * EEO_CASE(EEOP_SBSREF_ASSIGN)
 * EEO_CASE(EEOP_SBSREF_FETCH)
 */
#[inline(always)]
unsafe fn CASE_SBSREF_OLD_OR_SBSREF_ASSIGN_OR_SBSREF_FETCH(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* Perform a SubscriptingRef fetch or assignment */
    (*op).d.sbsref.subscriptfunc.unwrap_unchecked()(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_SBSREF_OLD) */
unsafe fn CASE_EEOP_SBSREF_OLD(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    CASE_SBSREF_OLD_OR_SBSREF_ASSIGN_OR_SBSREF_FETCH(op, ctx)
}

/* EEO_CASE(EEOP_SBSREF_ASSIGN) */
unsafe fn CASE_EEOP_SBSREF_ASSIGN(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    CASE_SBSREF_OLD_OR_SBSREF_ASSIGN_OR_SBSREF_FETCH(op, ctx)
}

/* EEO_CASE(EEOP_SBSREF_FETCH) */
unsafe fn CASE_EEOP_SBSREF_FETCH(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    CASE_SBSREF_OLD_OR_SBSREF_ASSIGN_OR_SBSREF_FETCH(op, ctx)
}

/* EEO_CASE(EEOP_CONVERT_ROWTYPE) */
unsafe fn CASE_EEOP_CONVERT_ROWTYPE(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalConvertRowtype(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_SCALARARRAYOP) */
unsafe fn CASE_EEOP_SCALARARRAYOP(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalScalarArrayOp(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_HASHED_SCALARARRAYOP) */
unsafe fn CASE_EEOP_HASHED_SCALARARRAYOP(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalHashedScalarArrayOp(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_DOMAIN_TESTVAL) */
/*
 * PERF: #[inline(never)] gives this function an attribute that
 * CASE_EEOP_CASE_TESTVAL, whose code is the same at the machine level, lacks, so that
 * LLVM's function merging does not give the two one address: the C's
 * labels have different addresses, and ExecEvalStepOp() tells the opcodes
 * apart by address.
 */
#[inline(never)]
unsafe fn CASE_EEOP_DOMAIN_TESTVAL(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    *(*op).resvalue = *(*op).d.casetest.value;
    *(*op).resnull = *(*op).d.casetest.isnull;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_DOMAIN_TESTVAL_EXT) */
unsafe fn CASE_EEOP_DOMAIN_TESTVAL_EXT(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let econtext: *mut ExprContext = (*ctx).econtext;

    *(*op).resvalue = (*econtext).domainValue_datum;
    *(*op).resnull = (*econtext).domainValue_isNull;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_DOMAIN_NOTNULL) */
unsafe fn CASE_EEOP_DOMAIN_NOTNULL(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalConstraintNotNull(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_DOMAIN_CHECK) */
unsafe fn CASE_EEOP_DOMAIN_CHECK(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalConstraintCheck(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_HASHDATUM_SET_INITVAL) */
unsafe fn CASE_EEOP_HASHDATUM_SET_INITVAL(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    *(*op).resvalue = (*op).d.hashdatum_initvalue.init_value;
    *(*op).resnull = false;

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_HASHDATUM_FIRST) */
#[inline(always)]
unsafe fn CASE_EEOP_HASHDATUM_FIRST<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.hashdatum.fcinfo_data;

    /*
     * Save the Datum on non-null inputs, otherwise store 0 so that
     * subsequent NEXT32 operations combine with an initialized value.
     */
    if !(*fcinfo_args(fcinfo).add(0)).isnull {
        *(*op).resvalue = (*op).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo);
    } else {
        *(*op).resvalue = 0 as Datum;
    }

    *(*op).resnull = false;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_HASHDATUM_FIRST_STRICT) */
#[inline(always)]
unsafe fn CASE_EEOP_HASHDATUM_FIRST_STRICT<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let fcinfo: FunctionCallInfo = (*op).d.hashdatum.fcinfo_data;

    if (*fcinfo_args(fcinfo).add(0)).isnull {
        /*
         * With strict we have the expression return NULL instead of
         * ignoring NULL input values.  We've nothing more to do after
         * finding a NULL.
         */
        (*state).resnull = true;
        (*state).resvalue = 0 as Datum;
        return EEO_JUMP(ctx, (*op).d.hashdatum.jumpdone);
    }

    /* execute the hash function and save the resulting value */
    *(*op).resvalue = (*op).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo);
    *(*op).resnull = false;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_HASHDATUM_NEXT32) */
#[inline(always)]
unsafe fn CASE_EEOP_HASHDATUM_NEXT32<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let fcinfo: FunctionCallInfo = (*op).d.hashdatum.fcinfo_data;
    let mut existinghash: uint32;

    existinghash = DatumGetUInt32((*(*op).d.hashdatum.iresult).value);
    /* combine successive hash values by rotating */
    existinghash = pg_rotate_left32(existinghash, 1);

    /* leave the hash value alone on NULL inputs */
    if !(*fcinfo_args(fcinfo).add(0)).isnull {
        let hashvalue: uint32;

        /* execute hash func and combine with previous hash value */
        hashvalue = DatumGetUInt32((*op).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo));
        existinghash ^= hashvalue;
    }

    *(*op).resvalue = UInt32GetDatum(existinghash);
    *(*op).resnull = false;

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_HASHDATUM_NEXT32_STRICT) */
unsafe fn CASE_EEOP_HASHDATUM_NEXT32_STRICT(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let fcinfo: FunctionCallInfo = (*op).d.hashdatum.fcinfo_data;

    if (*fcinfo_args(fcinfo).add(0)).isnull {
        /*
         * With strict we have the expression return NULL instead of
         * ignoring NULL input values.  We've nothing more to do after
         * finding a NULL.
         */
        (*state).resnull = true;
        (*state).resvalue = 0 as Datum;
        return EEO_JUMP(ctx, (*op).d.hashdatum.jumpdone);
    } else {
        let mut existinghash: uint32;
        let hashvalue: uint32;

        existinghash = DatumGetUInt32((*(*op).d.hashdatum.iresult).value);
        /* combine successive hash values by rotating */
        existinghash = pg_rotate_left32(existinghash, 1);

        /* execute hash func and combine with previous hash value */
        hashvalue = DatumGetUInt32((*op).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo));
        *(*op).resvalue = UInt32GetDatum(existinghash ^ hashvalue);
        *(*op).resnull = false;
    }

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_XMLEXPR) */
unsafe fn CASE_EEOP_XMLEXPR(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalXmlExpr(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_JSON_CONSTRUCTOR) */
unsafe fn CASE_EEOP_JSON_CONSTRUCTOR(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalJsonConstructor(state, op, econtext);
    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_IS_JSON) */
unsafe fn CASE_EEOP_IS_JSON(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalJsonIsPredicate(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_JSONEXPR_PATH) */
unsafe fn CASE_EEOP_JSONEXPR_PATH(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    return EEO_JUMP(ctx, ExecEvalJsonExprPath(state, op, econtext));
}

/* EEO_CASE(EEOP_JSONEXPR_COERCION) */
unsafe fn CASE_EEOP_JSONEXPR_COERCION(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalJsonCoercion(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_JSONEXPR_COERCION_FINISH) */
unsafe fn CASE_EEOP_JSONEXPR_COERCION_FINISH(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex for an inline implementation */
    ExecEvalJsonCoercionFinish(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_AGGREF) */
#[inline(always)]
unsafe fn CASE_EEOP_AGGREF<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let econtext: *mut ExprContext = (*ctx).econtext;

    /*
     * Returns a Datum whose value is the precomputed aggregate value
     * found in the given expression context.
     */
    let aggno: c_int = (*op).d.aggref.aggno;

    Assert!(!(*econtext).ecxt_aggvalues.is_null());

    *(*op).resvalue = *(*econtext).ecxt_aggvalues.offset(aggno as isize);
    *(*op).resnull = *(*econtext).ecxt_aggnulls.offset(aggno as isize);

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_GROUPING_FUNC) */
unsafe fn CASE_EEOP_GROUPING_FUNC(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    /* too complex/uncommon for an inline implementation */
    ExecEvalGroupingFunc(state, op);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_WINDOW_FUNC) */
unsafe fn CASE_EEOP_WINDOW_FUNC(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let econtext: *mut ExprContext = (*ctx).econtext;

    /*
     * Like Aggref, just return a precomputed value from the econtext.
     */
    let wfunc: *mut WindowFuncExprState = (*op).d.window_func.wfstate;

    Assert!(!(*econtext).ecxt_aggvalues.is_null());

    *(*op).resvalue = *(*econtext).ecxt_aggvalues.offset((*wfunc).wfuncno as isize);
    *(*op).resnull = *(*econtext).ecxt_aggnulls.offset((*wfunc).wfuncno as isize);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_MERGE_SUPPORT_FUNC) */
unsafe fn CASE_EEOP_MERGE_SUPPORT_FUNC(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex/uncommon for an inline implementation */
    ExecEvalMergeSupportFunc(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_SUBPLAN) */
unsafe fn CASE_EEOP_SUBPLAN(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalSubPlan(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* evaluate a strict aggregate deserialization function */
/*
 * EEO_CASE(EEOP_AGG_STRICT_DESERIALIZE), falling through into
 * EEO_CASE(EEOP_AGG_DESERIALIZE): one arm for both opcodes, whose
 * null test runs only for EEOP_AGG_STRICT_DESERIALIZE.
 */
#[inline(always)]
unsafe fn CASE_AGG_STRICT_DESERIALIZE_OR_AGG_DESERIALIZE(
    opcode: ExprEvalOp,
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    if opcode == EEOP_AGG_STRICT_DESERIALIZE {
        /* Don't call a strict deserialization function with NULL input */
        if (*fcinfo_args((*op).d.agg_deserialize.fcinfo_data).add(0)).isnull {
            return EEO_JUMP(ctx, (*op).d.agg_deserialize.jumpnull);
        }

        /* fallthrough */
    }

    /* evaluate aggregate deserialization function (non-strict portion) */
    /* EEO_CASE(EEOP_AGG_DESERIALIZE) */
    let fcinfo: FunctionCallInfo = (*op).d.agg_deserialize.fcinfo_data;
    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let oldContext: MemoryContext;

    /*
     * We run the deserialization functions in per-input-tuple memory
     * context.
     */
    oldContext = MemoryContextSwitchTo((*(*aggstate).tmpcontext).ecxt_per_tuple_memory);
    (*fcinfo).isnull = false;
    *(*op).resvalue = FunctionCallInvoke(fcinfo);
    *(*op).resnull = (*fcinfo).isnull;
    MemoryContextSwitchTo(oldContext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_AGG_STRICT_DESERIALIZE) */
unsafe fn CASE_EEOP_AGG_STRICT_DESERIALIZE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    CASE_AGG_STRICT_DESERIALIZE_OR_AGG_DESERIALIZE(EEOP_AGG_STRICT_DESERIALIZE, op, ctx)
}

/* EEO_CASE(EEOP_AGG_DESERIALIZE) */
unsafe fn CASE_EEOP_AGG_DESERIALIZE(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    CASE_AGG_STRICT_DESERIALIZE_OR_AGG_DESERIALIZE(EEOP_AGG_DESERIALIZE, op, ctx)
}

/*
 * Check that a strict aggregate transition / combination function's
 * input is not NULL.
 */

/* when checking more than one argument */
/* EEO_CASE(EEOP_AGG_STRICT_INPUT_CHECK_ARGS) */
unsafe fn CASE_EEOP_AGG_STRICT_INPUT_CHECK_ARGS(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let args: *mut NullableDatum = (*op).d.agg_strict_input_check.args;
    let nargs: c_int = (*op).d.agg_strict_input_check.nargs;

    Assert!(nargs > 1);

    let mut argno: c_int = 0;
    while argno < nargs {
        if (*args.offset(argno as isize)).isnull {
            return EEO_JUMP(ctx, (*op).d.agg_strict_input_check.jumpnull);
        }
        argno += 1;
    }
    return EEO_NEXT(op, ctx);
}

/* special case for just one argument */
/* EEO_CASE(EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let args: *mut NullableDatum = (*op).d.agg_strict_input_check.args;
    /* PG_USED_FOR_ASSERTS_ONLY */
    let nargs: c_int = (*op).d.agg_strict_input_check.nargs;

    Assert!(nargs == 1);

    if (*args.add(0)).isnull {
        return EEO_JUMP(ctx, (*op).d.agg_strict_input_check.jumpnull);
    }
    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_AGG_STRICT_INPUT_CHECK_NULLS) */
unsafe fn CASE_EEOP_AGG_STRICT_INPUT_CHECK_NULLS(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let nulls: *mut bool = (*op).d.agg_strict_input_check.nulls;
    let nargs: c_int = (*op).d.agg_strict_input_check.nargs;

    let mut argno: c_int = 0;
    while argno < nargs {
        if *nulls.offset(argno as isize) {
            return EEO_JUMP(ctx, (*op).d.agg_strict_input_check.jumpnull);
        }
        argno += 1;
    }
    return EEO_NEXT(op, ctx);
}

/*
 * Check for a NULL pointer to the per-group states.
 */

/* EEO_CASE(EEOP_AGG_PLAIN_PERGROUP_NULLCHECK) */
unsafe fn CASE_EEOP_AGG_PLAIN_PERGROUP_NULLCHECK(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pergroup_allaggs: AggStatePerGroup = *(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_plain_pergroup_nullcheck.setoff as isize);

    if pergroup_allaggs.is_null() {
        return EEO_JUMP(ctx, (*op).d.agg_plain_pergroup_nullcheck.jumpnull);
    }

    return EEO_NEXT(op, ctx);
}

/*
 * Different types of aggregate transition functions are implemented
 * as different types of steps, to avoid incurring unnecessary
 * overhead.  There's a step type for each valid combination of having
 * a by value / by reference transition type, [not] needing to the
 * initialize the transition value for the first row in a group from
 * input, and [not] strict transition function.
 *
 * Could optimize further by splitting off by-reference for
 * fixed-length types, but currently that doesn't seem worth it.
 */

/* EEO_CASE(EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);

    Assert!((*pertrans).transtypeByVal);

    if (*pergroup).noTransValue {
        /* If transValue has not yet been initialized, do so now. */
        ExecAggInitGroup(aggstate, pertrans, pergroup, (*op).d.agg_trans.aggcontext);
        /* copied trans value from input, done this round */
    } else if likely(!(*pergroup).transValueIsNull) {
        /* invoke transition function, unless prevented by strictness */
        ExecAggPlainTransByVal(
            aggstate,
            pertrans,
            pergroup,
            (*op).d.agg_trans.aggcontext,
            (*op).d.agg_trans.setno,
        );
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* see comments above EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL */
/* EEO_CASE(EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);

    Assert!((*pertrans).transtypeByVal);

    if likely(!(*pergroup).transValueIsNull) {
        ExecAggPlainTransByVal(
            aggstate,
            pertrans,
            pergroup,
            (*op).d.agg_trans.aggcontext,
            (*op).d.agg_trans.setno,
        );
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* see comments above EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL */
/* EEO_CASE(EEOP_AGG_PLAIN_TRANS_BYVAL) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_BYVAL<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);

    Assert!((*pertrans).transtypeByVal);

    ExecAggPlainTransByVal(
        aggstate,
        pertrans,
        pergroup,
        (*op).d.agg_trans.aggcontext,
        (*op).d.agg_trans.setno,
    );

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* see comments above EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL */
/* EEO_CASE(EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);

    Assert!(!(*pertrans).transtypeByVal);

    if (*pergroup).noTransValue {
        ExecAggInitGroup(aggstate, pertrans, pergroup, (*op).d.agg_trans.aggcontext);
    } else if likely(!(*pergroup).transValueIsNull) {
        ExecAggPlainTransByRef(
            aggstate,
            pertrans,
            pergroup,
            (*op).d.agg_trans.aggcontext,
            (*op).d.agg_trans.setno,
        );
    }

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* see comments above EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL */
/* EEO_CASE(EEOP_AGG_PLAIN_TRANS_STRICT_BYREF) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYREF<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);

    Assert!(!(*pertrans).transtypeByVal);

    if likely(!(*pergroup).transValueIsNull) {
        ExecAggPlainTransByRef(
            aggstate,
            pertrans,
            pergroup,
            (*op).d.agg_trans.aggcontext,
            (*op).d.agg_trans.setno,
        );
    }
    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* see comments above EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL */
/* EEO_CASE(EEOP_AGG_PLAIN_TRANS_BYREF) */
#[inline(always)]
unsafe fn CASE_EEOP_AGG_PLAIN_TRANS_BYREF<K: EEONext>(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let pergroup: AggStatePerGroup = (*(*aggstate)
        .all_pergroups
        .offset((*op).d.agg_trans.setoff as isize))
    .offset((*op).d.agg_trans.transno as isize);

    Assert!(!(*pertrans).transtypeByVal);

    ExecAggPlainTransByRef(
        aggstate,
        pertrans,
        pergroup,
        (*op).d.agg_trans.aggcontext,
        (*op).d.agg_trans.setno,
    );

    return EEO_NEXT_THEN::<K>(op, ctx);
}

/* EEO_CASE(EEOP_AGG_PRESORTED_DISTINCT_SINGLE) */
unsafe fn CASE_EEOP_AGG_PRESORTED_DISTINCT_SINGLE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let pertrans: AggStatePerTrans = (*op).d.agg_presorted_distinctcheck.pertrans;
    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);

    if ExecEvalPreOrderedDistinctSingle(aggstate, pertrans) {
        return EEO_NEXT(op, ctx);
    } else {
        return EEO_JUMP(ctx, (*op).d.agg_presorted_distinctcheck.jumpdistinct);
    }
}

/* EEO_CASE(EEOP_AGG_PRESORTED_DISTINCT_MULTI) */
unsafe fn CASE_EEOP_AGG_PRESORTED_DISTINCT_MULTI(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;

    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let pertrans: AggStatePerTrans = (*op).d.agg_presorted_distinctcheck.pertrans;

    if ExecEvalPreOrderedDistinctMulti(aggstate, pertrans) {
        return EEO_NEXT(op, ctx);
    } else {
        return EEO_JUMP(ctx, (*op).d.agg_presorted_distinctcheck.jumpdistinct);
    }
}

/* process single-column ordered aggregate datum */
/* EEO_CASE(EEOP_AGG_ORDERED_TRANS_DATUM) */
unsafe fn CASE_EEOP_AGG_ORDERED_TRANS_DATUM(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalAggOrderedTransDatum(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* process multi-column ordered aggregate tuple */
/* EEO_CASE(EEOP_AGG_ORDERED_TRANS_TUPLE) */
unsafe fn CASE_EEOP_AGG_ORDERED_TRANS_TUPLE(
    op: *mut ExprEvalStep,
    ctx: *const ExprInterpContext,
) -> Datum {
    let state: *mut ExprState = (*ctx).state;
    let econtext: *mut ExprContext = (*ctx).econtext;

    /* too complex for an inline implementation */
    ExecEvalAggOrderedTransTuple(state, op, econtext);

    return EEO_NEXT(op, ctx);
}

/* EEO_CASE(EEOP_LAST) */
#[allow(unused_variables)]
unsafe fn CASE_EEOP_LAST(op: *mut ExprEvalStep, ctx: *const ExprInterpContext) -> Datum {
    /* unreachable */
    Assert!(false);
    pg_unreachable() /* goto out_error */
}

/*
 * This array has to be in the same order as enum ExprEvalOp.
 */
/*
 * PERF: the C's dispatch_table inside ExecInterpExpr, of the addresses of
 * its labels; here of the step functions.  DISPATCH_TABLE_OPCODES fails the
 * build if an entry is not at its opcode's index.
 */
static DISPATCH_TABLE: [ExprEvalStepFunc; EEOP_LAST as usize + 1] = [
    CASE_EEOP_DONE_RETURN::<EEODispatch>,
    CASE_EEOP_DONE_NO_RETURN::<EEODispatch>,
    CASE_EEOP_INNER_FETCHSOME::<EEODispatch>,
    CASE_EEOP_OUTER_FETCHSOME::<EEODispatch>,
    CASE_EEOP_SCAN_FETCHSOME::<EEODispatch>,
    CASE_EEOP_OLD_FETCHSOME,
    CASE_EEOP_NEW_FETCHSOME,
    CASE_EEOP_INNER_VAR::<EEODispatch>,
    CASE_EEOP_OUTER_VAR::<EEODispatch>,
    CASE_EEOP_SCAN_VAR::<EEODispatch>,
    CASE_EEOP_OLD_VAR,
    CASE_EEOP_NEW_VAR,
    CASE_EEOP_INNER_SYSVAR,
    CASE_EEOP_OUTER_SYSVAR,
    CASE_EEOP_SCAN_SYSVAR,
    CASE_EEOP_OLD_SYSVAR,
    CASE_EEOP_NEW_SYSVAR,
    CASE_EEOP_WHOLEROW,
    CASE_EEOP_ASSIGN_INNER_VAR::<EEODispatch>,
    CASE_EEOP_ASSIGN_OUTER_VAR::<EEODispatch>,
    CASE_EEOP_ASSIGN_SCAN_VAR::<EEODispatch>,
    CASE_EEOP_ASSIGN_OLD_VAR,
    CASE_EEOP_ASSIGN_NEW_VAR,
    CASE_EEOP_ASSIGN_TMP::<EEODispatch>,
    CASE_EEOP_ASSIGN_TMP_MAKE_RO::<EEODispatch>,
    CASE_EEOP_CONST::<EEODispatch>,
    CASE_EEOP_FUNCEXPR::<EEODispatch>,
    CASE_EEOP_FUNCEXPR_STRICT,
    CASE_EEOP_FUNCEXPR_STRICT_1::<EEODispatch>,
    CASE_EEOP_FUNCEXPR_STRICT_2::<EEODispatch>,
    CASE_EEOP_FUNCEXPR_FUSAGE,
    CASE_EEOP_FUNCEXPR_STRICT_FUSAGE,
    CASE_EEOP_BOOL_AND_STEP_FIRST,
    CASE_EEOP_BOOL_AND_STEP,
    CASE_EEOP_BOOL_AND_STEP_LAST,
    CASE_EEOP_BOOL_OR_STEP_FIRST,
    CASE_EEOP_BOOL_OR_STEP,
    CASE_EEOP_BOOL_OR_STEP_LAST,
    CASE_EEOP_BOOL_NOT_STEP,
    CASE_EEOP_QUAL::<EEODispatch>,
    CASE_EEOP_JUMP::<EEODispatch>,
    CASE_EEOP_JUMP_IF_NULL::<EEODispatch>,
    CASE_EEOP_JUMP_IF_NOT_NULL::<EEODispatch>,
    CASE_EEOP_JUMP_IF_NOT_TRUE::<EEODispatch>,
    CASE_EEOP_NULLTEST_ISNULL,
    CASE_EEOP_NULLTEST_ISNOTNULL,
    CASE_EEOP_NULLTEST_ROWISNULL,
    CASE_EEOP_NULLTEST_ROWISNOTNULL,
    CASE_EEOP_BOOLTEST_IS_TRUE,
    CASE_EEOP_BOOLTEST_IS_NOT_TRUE,
    CASE_EEOP_BOOLTEST_IS_FALSE,
    CASE_EEOP_BOOLTEST_IS_NOT_FALSE,
    CASE_EEOP_PARAM_EXEC,
    CASE_EEOP_PARAM_EXTERN,
    CASE_EEOP_PARAM_CALLBACK::<EEODispatch>,
    CASE_EEOP_PARAM_SET,
    CASE_EEOP_CASE_TESTVAL,
    CASE_EEOP_CASE_TESTVAL_EXT::<EEODispatch>,
    CASE_EEOP_MAKE_READONLY,
    CASE_EEOP_IOCOERCE,
    CASE_EEOP_IOCOERCE_SAFE,
    CASE_EEOP_DISTINCT,
    CASE_EEOP_NOT_DISTINCT::<EEODispatch>,
    CASE_EEOP_NULLIF::<EEODispatch>,
    CASE_EEOP_SQLVALUEFUNCTION,
    CASE_EEOP_CURRENTOFEXPR,
    CASE_EEOP_NEXTVALUEEXPR,
    CASE_EEOP_RETURNINGEXPR,
    CASE_EEOP_ARRAYEXPR,
    CASE_EEOP_ARRAYCOERCE,
    CASE_EEOP_ROW,
    CASE_EEOP_ROWCOMPARE_STEP,
    CASE_EEOP_ROWCOMPARE_FINAL,
    CASE_EEOP_MINMAX,
    CASE_EEOP_FIELDSELECT,
    CASE_EEOP_FIELDSTORE_DEFORM,
    CASE_EEOP_FIELDSTORE_FORM,
    CASE_EEOP_SBSREF_SUBSCRIPTS,
    CASE_EEOP_SBSREF_OLD,
    CASE_EEOP_SBSREF_ASSIGN,
    CASE_EEOP_SBSREF_FETCH,
    CASE_EEOP_DOMAIN_TESTVAL,
    CASE_EEOP_DOMAIN_TESTVAL_EXT,
    CASE_EEOP_DOMAIN_NOTNULL,
    CASE_EEOP_DOMAIN_CHECK,
    CASE_EEOP_HASHDATUM_SET_INITVAL,
    CASE_EEOP_HASHDATUM_FIRST::<EEODispatch>,
    CASE_EEOP_HASHDATUM_FIRST_STRICT::<EEODispatch>,
    CASE_EEOP_HASHDATUM_NEXT32::<EEODispatch>,
    CASE_EEOP_HASHDATUM_NEXT32_STRICT,
    CASE_EEOP_CONVERT_ROWTYPE,
    CASE_EEOP_SCALARARRAYOP,
    CASE_EEOP_HASHED_SCALARARRAYOP,
    CASE_EEOP_XMLEXPR,
    CASE_EEOP_JSON_CONSTRUCTOR,
    CASE_EEOP_IS_JSON,
    CASE_EEOP_JSONEXPR_PATH,
    CASE_EEOP_JSONEXPR_COERCION,
    CASE_EEOP_JSONEXPR_COERCION_FINISH,
    CASE_EEOP_AGGREF::<EEODispatch>,
    CASE_EEOP_GROUPING_FUNC,
    CASE_EEOP_WINDOW_FUNC,
    CASE_EEOP_MERGE_SUPPORT_FUNC,
    CASE_EEOP_SUBPLAN,
    CASE_EEOP_AGG_STRICT_DESERIALIZE,
    CASE_EEOP_AGG_DESERIALIZE,
    CASE_EEOP_AGG_STRICT_INPUT_CHECK_ARGS,
    CASE_EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1::<EEODispatch>,
    CASE_EEOP_AGG_STRICT_INPUT_CHECK_NULLS,
    CASE_EEOP_AGG_PLAIN_PERGROUP_NULLCHECK,
    CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL::<EEODispatch>,
    CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL::<EEODispatch>,
    CASE_EEOP_AGG_PLAIN_TRANS_BYVAL::<EEODispatch>,
    CASE_EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF::<EEODispatch>,
    CASE_EEOP_AGG_PLAIN_TRANS_STRICT_BYREF::<EEODispatch>,
    CASE_EEOP_AGG_PLAIN_TRANS_BYREF::<EEODispatch>,
    CASE_EEOP_AGG_PRESORTED_DISTINCT_SINGLE,
    CASE_EEOP_AGG_PRESORTED_DISTINCT_MULTI,
    CASE_EEOP_AGG_ORDERED_TRANS_DATUM,
    CASE_EEOP_AGG_ORDERED_TRANS_TUPLE,
    CASE_EEOP_LAST,
];

/* StaticAssertDecl(lengthof(dispatch_table) == EEOP_LAST + 1, ...): the array type. */
const DISPATCH_TABLE_OPCODES: [ExprEvalOp; EEOP_LAST as usize + 1] = [
    EEOP_DONE_RETURN,
    EEOP_DONE_NO_RETURN,
    EEOP_INNER_FETCHSOME,
    EEOP_OUTER_FETCHSOME,
    EEOP_SCAN_FETCHSOME,
    EEOP_OLD_FETCHSOME,
    EEOP_NEW_FETCHSOME,
    EEOP_INNER_VAR,
    EEOP_OUTER_VAR,
    EEOP_SCAN_VAR,
    EEOP_OLD_VAR,
    EEOP_NEW_VAR,
    EEOP_INNER_SYSVAR,
    EEOP_OUTER_SYSVAR,
    EEOP_SCAN_SYSVAR,
    EEOP_OLD_SYSVAR,
    EEOP_NEW_SYSVAR,
    EEOP_WHOLEROW,
    EEOP_ASSIGN_INNER_VAR,
    EEOP_ASSIGN_OUTER_VAR,
    EEOP_ASSIGN_SCAN_VAR,
    EEOP_ASSIGN_OLD_VAR,
    EEOP_ASSIGN_NEW_VAR,
    EEOP_ASSIGN_TMP,
    EEOP_ASSIGN_TMP_MAKE_RO,
    EEOP_CONST,
    EEOP_FUNCEXPR,
    EEOP_FUNCEXPR_STRICT,
    EEOP_FUNCEXPR_STRICT_1,
    EEOP_FUNCEXPR_STRICT_2,
    EEOP_FUNCEXPR_FUSAGE,
    EEOP_FUNCEXPR_STRICT_FUSAGE,
    EEOP_BOOL_AND_STEP_FIRST,
    EEOP_BOOL_AND_STEP,
    EEOP_BOOL_AND_STEP_LAST,
    EEOP_BOOL_OR_STEP_FIRST,
    EEOP_BOOL_OR_STEP,
    EEOP_BOOL_OR_STEP_LAST,
    EEOP_BOOL_NOT_STEP,
    EEOP_QUAL,
    EEOP_JUMP,
    EEOP_JUMP_IF_NULL,
    EEOP_JUMP_IF_NOT_NULL,
    EEOP_JUMP_IF_NOT_TRUE,
    EEOP_NULLTEST_ISNULL,
    EEOP_NULLTEST_ISNOTNULL,
    EEOP_NULLTEST_ROWISNULL,
    EEOP_NULLTEST_ROWISNOTNULL,
    EEOP_BOOLTEST_IS_TRUE,
    EEOP_BOOLTEST_IS_NOT_TRUE,
    EEOP_BOOLTEST_IS_FALSE,
    EEOP_BOOLTEST_IS_NOT_FALSE,
    EEOP_PARAM_EXEC,
    EEOP_PARAM_EXTERN,
    EEOP_PARAM_CALLBACK,
    EEOP_PARAM_SET,
    EEOP_CASE_TESTVAL,
    EEOP_CASE_TESTVAL_EXT,
    EEOP_MAKE_READONLY,
    EEOP_IOCOERCE,
    EEOP_IOCOERCE_SAFE,
    EEOP_DISTINCT,
    EEOP_NOT_DISTINCT,
    EEOP_NULLIF,
    EEOP_SQLVALUEFUNCTION,
    EEOP_CURRENTOFEXPR,
    EEOP_NEXTVALUEEXPR,
    EEOP_RETURNINGEXPR,
    EEOP_ARRAYEXPR,
    EEOP_ARRAYCOERCE,
    EEOP_ROW,
    EEOP_ROWCOMPARE_STEP,
    EEOP_ROWCOMPARE_FINAL,
    EEOP_MINMAX,
    EEOP_FIELDSELECT,
    EEOP_FIELDSTORE_DEFORM,
    EEOP_FIELDSTORE_FORM,
    EEOP_SBSREF_SUBSCRIPTS,
    EEOP_SBSREF_OLD,
    EEOP_SBSREF_ASSIGN,
    EEOP_SBSREF_FETCH,
    EEOP_DOMAIN_TESTVAL,
    EEOP_DOMAIN_TESTVAL_EXT,
    EEOP_DOMAIN_NOTNULL,
    EEOP_DOMAIN_CHECK,
    EEOP_HASHDATUM_SET_INITVAL,
    EEOP_HASHDATUM_FIRST,
    EEOP_HASHDATUM_FIRST_STRICT,
    EEOP_HASHDATUM_NEXT32,
    EEOP_HASHDATUM_NEXT32_STRICT,
    EEOP_CONVERT_ROWTYPE,
    EEOP_SCALARARRAYOP,
    EEOP_HASHED_SCALARARRAYOP,
    EEOP_XMLEXPR,
    EEOP_JSON_CONSTRUCTOR,
    EEOP_IS_JSON,
    EEOP_JSONEXPR_PATH,
    EEOP_JSONEXPR_COERCION,
    EEOP_JSONEXPR_COERCION_FINISH,
    EEOP_AGGREF,
    EEOP_GROUPING_FUNC,
    EEOP_WINDOW_FUNC,
    EEOP_MERGE_SUPPORT_FUNC,
    EEOP_SUBPLAN,
    EEOP_AGG_STRICT_DESERIALIZE,
    EEOP_AGG_DESERIALIZE,
    EEOP_AGG_STRICT_INPUT_CHECK_ARGS,
    EEOP_AGG_STRICT_INPUT_CHECK_ARGS_1,
    EEOP_AGG_STRICT_INPUT_CHECK_NULLS,
    EEOP_AGG_PLAIN_PERGROUP_NULLCHECK,
    EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYVAL,
    EEOP_AGG_PLAIN_TRANS_STRICT_BYVAL,
    EEOP_AGG_PLAIN_TRANS_BYVAL,
    EEOP_AGG_PLAIN_TRANS_INIT_STRICT_BYREF,
    EEOP_AGG_PLAIN_TRANS_STRICT_BYREF,
    EEOP_AGG_PLAIN_TRANS_BYREF,
    EEOP_AGG_PRESORTED_DISTINCT_SINGLE,
    EEOP_AGG_PRESORTED_DISTINCT_MULTI,
    EEOP_AGG_ORDERED_TRANS_DATUM,
    EEOP_AGG_ORDERED_TRANS_TUPLE,
    EEOP_LAST,
];
const _: () = {
    let mut i = 0;
    while i < DISPATCH_TABLE_OPCODES.len() {
        assert!(
            DISPATCH_TABLE_OPCODES[i] as usize == i,
            "dispatch table out of order"
        );
        i += 1;
    }
};

/*
 * Expression evaluation callback that performs extra checks before executing
 * the expression. Declared extern so other methods of execution can use it
 * too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInterpExprStillValid(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isNull: *mut bool,
) -> Datum {
    /*
     * First time through, check whether attribute matches Var.  Might not be
     * ok anymore, due to schema changes.
     */
    CheckExprStillValid(state, econtext);

    /* skip the check during further executions */
    /* (ExprStateEvalFunc) state->evalfunc_private */
    (*state).evalfunc = transmute::<*mut c_void, ExprStateEvalFunc>((*state).evalfunc_private);

    /* and actually execute */
    (*state).evalfunc.unwrap_unchecked()(state, econtext, isNull)
}

/*
 * Check that an expression is still valid in the face of potential schema
 * changes since the plan has been created.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckExprStillValid(state: *mut ExprState, econtext: *mut ExprContext) {
    let innerslot: *mut TupleTableSlot;
    let outerslot: *mut TupleTableSlot;
    let scanslot: *mut TupleTableSlot;
    let oldslot: *mut TupleTableSlot;
    let newslot: *mut TupleTableSlot;

    innerslot = (*econtext).ecxt_innertuple;
    outerslot = (*econtext).ecxt_outertuple;
    scanslot = (*econtext).ecxt_scantuple;
    oldslot = (*econtext).ecxt_oldtuple;
    newslot = (*econtext).ecxt_newtuple;

    let mut i: c_int = 0;
    while i < (*state).steps_len {
        let op: *mut ExprEvalStep = (*state).steps.offset(i as isize);

        match ExecEvalStepOp(state, op) {
            EEOP_INNER_VAR => {
                let attnum: c_int = (*op).d.var.attnum;

                CheckVarSlotCompatibility(innerslot, attnum + 1, (*op).d.var.vartype);
            }

            EEOP_OUTER_VAR => {
                let attnum: c_int = (*op).d.var.attnum;

                CheckVarSlotCompatibility(outerslot, attnum + 1, (*op).d.var.vartype);
            }

            EEOP_SCAN_VAR => {
                let attnum: c_int = (*op).d.var.attnum;

                CheckVarSlotCompatibility(scanslot, attnum + 1, (*op).d.var.vartype);
            }

            EEOP_OLD_VAR => {
                let attnum: c_int = (*op).d.var.attnum;

                CheckVarSlotCompatibility(oldslot, attnum + 1, (*op).d.var.vartype);
            }

            EEOP_NEW_VAR => {
                let attnum: c_int = (*op).d.var.attnum;

                CheckVarSlotCompatibility(newslot, attnum + 1, (*op).d.var.vartype);
            }
            _ => {}
        }
        i += 1;
    }
}

/*
 * Check whether a user attribute in a slot can be referenced by a Var
 * expression.  This should succeed unless there have been schema changes
 * since the expression tree has been created.
 */
unsafe fn CheckVarSlotCompatibility(slot: *mut TupleTableSlot, attnum: c_int, vartype: Oid) {
    pg_func!(CheckVarSlotCompatibility);
    /*
     * What we have to check for here is the possibility of an attribute
     * having been dropped or changed in type since the plan tree was created.
     * Ideally the plan will get invalidated and not re-used, but just in
     * case, we keep these defenses.  Fortunately it's sufficient to check
     * once on the first time through.
     *
     * Note: ideally we'd check typmod as well as typid, but that seems
     * impractical at the moment: in many cases the tupdesc will have been
     * generated by ExecTypeFromTL(), and that can't guarantee to generate an
     * accurate typmod in all cases, because some expression node types don't
     * carry typmod.  Fortunately, for precisely that reason, there should be
     * no places with a critical dependency on the typmod of a value.
     *
     * System attributes don't require checking since their types never
     * change.
     */
    if attnum > 0 {
        let slot_tupdesc: TupleDesc = (*slot).tts_tupleDescriptor;
        let attr: Form_pg_attribute;

        if attnum > (*slot_tupdesc).natts {
            /* should never happen */
            elog!(
                ERROR,
                "attribute number %d exceeds number of columns %d",
                attnum,
                (*slot_tupdesc).natts
            );
        }

        attr = TupleDescAttr(slot_tupdesc, attnum - 1);

        /* Internal error: somebody forgot to expand it. */
        if (*attr).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
            elog!(ERROR, "unexpected virtual generated column reference");
        }

        if (*attr).attisdropped {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "attribute %d of type %s has been dropped",
                    attnum,
                    format_type_be((*slot_tupdesc).tdtypeid)
                )
            );
        }

        if vartype != (*attr).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "attribute %d of type %s has wrong type",
                    attnum,
                    format_type_be((*slot_tupdesc).tdtypeid)
                ),
                errdetail!(
                    "Table has type %s, but query expects %s.",
                    format_type_be((*attr).atttypid),
                    format_type_be(vartype)
                )
            );
        }
    }
}

/*
 * Verify that the slot is compatible with a EEOP_*_FETCHSOME operation.
 */
#[allow(unused_variables)] /* without USE_ASSERT_CHECKING the C's body is empty */
unsafe fn CheckOpSlotCompatibility(op: *mut ExprEvalStep, slot: *mut TupleTableSlot) {
    /* #ifdef USE_ASSERT_CHECKING */
    if ASSERT_CHECKING {
        /* there's nothing to check */
        if !(*op).d.fetch.fixed {
            return;
        }

        /*
         * Should probably fixed at some point, but for now it's easier to allow
         * buffer and heap tuples to be used interchangeably.
         */
        if core::ptr::eq((*slot).tts_ops, &raw const TTSOpsBufferHeapTuple)
            && core::ptr::eq((*op).d.fetch.kind, &raw const TTSOpsHeapTuple)
        {
            return;
        }
        if core::ptr::eq((*slot).tts_ops, &raw const TTSOpsHeapTuple)
            && core::ptr::eq((*op).d.fetch.kind, &raw const TTSOpsBufferHeapTuple)
        {
            return;
        }

        /*
         * At the moment we consider it OK if a virtual slot is used instead of a
         * specific type of slot, as a virtual slot never needs to be deformed.
         */
        if core::ptr::eq((*slot).tts_ops, &raw const TTSOpsVirtual) {
            return;
        }

        Assert!(core::ptr::eq((*op).d.fetch.kind, (*slot).tts_ops));
    }
    /* #endif */
}

/*
 * get_cached_rowtype: utility function to lookup a rowtype tupdesc
 *
 * type_id, typmod: identity of the rowtype
 * rowcache: space for caching identity info
 *		(rowcache->cacheptr must be initialized to NULL)
 * changed: if not NULL, *changed is set to true on any update
 *
 * The returned TupleDesc is not guaranteed pinned; caller must pin it
 * to use it across any operation that might incur cache invalidation,
 * including for example detoasting of input tuples.
 * (The TupleDesc is always refcounted, so just use IncrTupleDescRefCount.)
 *
 * NOTE: because composite types can change contents, we must be prepared
 * to re-do this during any node execution; cannot call just once during
 * expression initialization.
 */
unsafe fn get_cached_rowtype(
    type_id: Oid,
    typmod: int32,
    rowcache: *mut ExprEvalRowtypeCache,
    changed: *mut bool,
) -> TupleDesc {
    pg_func!(get_cached_rowtype);
    if type_id != RECORDOID as Oid {
        /*
         * It's a named composite type, so use the regular typcache.  Do a
         * lookup first time through, or if the composite type changed.  Note:
         * "tupdesc_id == 0" may look redundant, but it protects against the
         * admittedly-theoretical possibility that type_id was RECORDOID the
         * last time through, so that the cacheptr isn't TypeCacheEntry *.
         */
        let mut typentry: *mut TypeCacheEntry = (*rowcache).cacheptr as *mut TypeCacheEntry;

        if unlikely(
            typentry.is_null()
                || (*rowcache).tupdesc_id == 0
                || (*typentry).tupDesc_identifier != (*rowcache).tupdesc_id,
        ) {
            typentry = lookup_type_cache(type_id, TYPECACHE_TUPDESC);
            if (*typentry).tupDesc.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("type %s is not composite", format_type_be(type_id))
                );
            }
            (*rowcache).cacheptr = typentry as *mut c_void;
            (*rowcache).tupdesc_id = (*typentry).tupDesc_identifier;
            if !changed.is_null() {
                *changed = true;
            }
        }
        (*typentry).tupDesc
    } else {
        /*
         * A RECORD type, once registered, doesn't change for the life of the
         * backend.  So we don't need a typcache entry as such, which is good
         * because there isn't one.  It's possible that the caller is asking
         * about a different type than before, though.
         */
        let mut tupDesc: TupleDesc = (*rowcache).cacheptr as TupleDesc;

        if unlikely(
            tupDesc.is_null()
                || (*rowcache).tupdesc_id != 0
                || type_id != (*tupDesc).tdtypeid
                || typmod != (*tupDesc).tdtypmod,
        ) {
            tupDesc = lookup_rowtype_tupdesc(type_id, typmod);
            /* Drop pin acquired by lookup_rowtype_tupdesc */
            ReleaseTupleDesc(tupDesc);
            (*rowcache).cacheptr = tupDesc as *mut c_void;
            (*rowcache).tupdesc_id = 0; /* not a valid value for non-RECORD */
            if !changed.is_null() {
                *changed = true;
            }
        }
        tupDesc
    }
}

/*
 * Fast-path functions, for very simple expressions
 */

/* implementation of ExecJust(Inner|Outer|Scan)Var */
#[inline(always)]
unsafe fn ExecJustVarImpl(
    state: *mut ExprState,
    slot: *mut TupleTableSlot,
    isnull: *mut bool,
) -> Datum {
    let op: *mut ExprEvalStep = (*state).steps.add(1);
    let attnum: c_int = (*op).d.var.attnum + 1;

    CheckOpSlotCompatibility((*state).steps.add(0), slot);

    /*
     * Since we use slot_getattr(), we don't need to implement the FETCHSOME
     * step explicitly, and we also needn't Assert that the attnum is in range
     * --- slot_getattr() will take care of any problems.
     */
    slot_getattr(slot, attnum, isnull)
}

/* Simple reference to inner Var */
unsafe extern "C" fn ExecJustInnerVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustVarImpl(state, (*econtext).ecxt_innertuple, isnull)
}

/* Simple reference to outer Var */
unsafe extern "C" fn ExecJustOuterVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustVarImpl(state, (*econtext).ecxt_outertuple, isnull)
}

/* Simple reference to scan Var */
unsafe extern "C" fn ExecJustScanVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustVarImpl(state, (*econtext).ecxt_scantuple, isnull)
}

/* implementation of ExecJustAssign(Inner|Outer|Scan)Var */
#[inline(always)]
#[allow(unused_variables)] /* isnull is unused, as in the C */
unsafe fn ExecJustAssignVarImpl(
    state: *mut ExprState,
    inslot: *mut TupleTableSlot,
    isnull: *mut bool,
) -> Datum {
    let op: *mut ExprEvalStep = (*state).steps.add(1);
    let attnum: c_int = (*op).d.assign_var.attnum + 1;
    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let outslot: *mut TupleTableSlot = (*state).resultslot;

    CheckOpSlotCompatibility((*state).steps.add(0), inslot);

    /*
     * We do not need CheckVarSlotCompatibility here; that was taken care of
     * at compilation time.
     *
     * Since we use slot_getattr(), we don't need to implement the FETCHSOME
     * step explicitly, and we also needn't Assert that the attnum is in range
     * --- slot_getattr() will take care of any problems.  Nonetheless, check
     * that resultnum is in range.
     */
    Assert!(resultnum >= 0 && resultnum < (*(*outslot).tts_tupleDescriptor).natts);
    *(*outslot).tts_values.offset(resultnum as isize) = slot_getattr(
        inslot,
        attnum,
        (*outslot).tts_isnull.offset(resultnum as isize),
    );
    0 as Datum
}

/* Evaluate inner Var and assign to appropriate column of result tuple */
unsafe extern "C" fn ExecJustAssignInnerVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustAssignVarImpl(state, (*econtext).ecxt_innertuple, isnull)
}

/* Evaluate outer Var and assign to appropriate column of result tuple */
unsafe extern "C" fn ExecJustAssignOuterVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustAssignVarImpl(state, (*econtext).ecxt_outertuple, isnull)
}

/* Evaluate scan Var and assign to appropriate column of result tuple */
unsafe extern "C" fn ExecJustAssignScanVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustAssignVarImpl(state, (*econtext).ecxt_scantuple, isnull)
}

/* Evaluate CASE_TESTVAL and apply a strict function to it */
#[allow(unused_variables)] /* econtext is unused, as in the C */
unsafe extern "C" fn ExecJustApplyFuncToCase(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    let mut op: *mut ExprEvalStep = (*state).steps.add(0);
    let fcinfo: FunctionCallInfo;
    let args: *mut NullableDatum;
    let nargs: c_int;
    let d: Datum;

    /*
     * XXX with some redesign of the CaseTestExpr mechanism, maybe we could
     * get rid of this data shuffling?
     */
    *(*op).resvalue = *(*op).d.casetest.value;
    *(*op).resnull = *(*op).d.casetest.isnull;

    op = op.add(1);

    nargs = (*op).d.func.nargs;
    fcinfo = (*op).d.func.fcinfo_data;
    args = fcinfo_args(fcinfo);

    /* strict function, so check for NULL args */
    let mut argno: c_int = 0;
    while argno < nargs {
        if (*args.offset(argno as isize)).isnull {
            *isnull = true;
            return 0 as Datum;
        }
        argno += 1;
    }
    (*fcinfo).isnull = false;
    d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
    *isnull = (*fcinfo).isnull;
    d
}

/* Simple Const expression */
#[allow(unused_variables)] /* econtext is unused, as in the C */
unsafe extern "C" fn ExecJustConst(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    let op: *mut ExprEvalStep = (*state).steps.add(0);

    *isnull = (*op).d.constval.isnull;
    (*op).d.constval.value
}

/* implementation of ExecJust(Inner|Outer|Scan)VarVirt */
#[inline(always)]
unsafe fn ExecJustVarVirtImpl(
    state: *mut ExprState,
    slot: *mut TupleTableSlot,
    isnull: *mut bool,
) -> Datum {
    let op: *mut ExprEvalStep = (*state).steps.add(0);
    let attnum: c_int = (*op).d.var.attnum;

    /*
     * As it is guaranteed that a virtual slot is used, there never is a need
     * to perform tuple deforming (nor would it be possible). Therefore
     * execExpr.c has not emitted an EEOP_*_FETCHSOME step. Verify, as much as
     * possible, that that determination was accurate.
     */
    Assert!(TTS_IS_VIRTUAL(slot));
    Assert!(TTS_FIXED(slot));
    Assert!(attnum >= 0 && attnum < (*slot).tts_nvalid as c_int);

    *isnull = *(*slot).tts_isnull.offset(attnum as isize);

    *(*slot).tts_values.offset(attnum as isize)
}

/* Like ExecJustInnerVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustInnerVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustVarVirtImpl(state, (*econtext).ecxt_innertuple, isnull)
}

/* Like ExecJustOuterVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustOuterVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustVarVirtImpl(state, (*econtext).ecxt_outertuple, isnull)
}

/* Like ExecJustScanVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustScanVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustVarVirtImpl(state, (*econtext).ecxt_scantuple, isnull)
}

/* implementation of ExecJustAssign(Inner|Outer|Scan)VarVirt */
#[inline(always)]
#[allow(unused_variables)] /* isnull is unused, as in the C */
unsafe fn ExecJustAssignVarVirtImpl(
    state: *mut ExprState,
    inslot: *mut TupleTableSlot,
    isnull: *mut bool,
) -> Datum {
    let op: *mut ExprEvalStep = (*state).steps.add(0);
    let attnum: c_int = (*op).d.assign_var.attnum;
    let resultnum: c_int = (*op).d.assign_var.resultnum;
    let outslot: *mut TupleTableSlot = (*state).resultslot;

    /* see ExecJustVarVirtImpl for comments */

    Assert!(TTS_IS_VIRTUAL(inslot));
    Assert!(TTS_FIXED(inslot));
    Assert!(attnum >= 0 && attnum < (*inslot).tts_nvalid as c_int);
    Assert!(resultnum >= 0 && resultnum < (*(*outslot).tts_tupleDescriptor).natts);

    *(*outslot).tts_values.offset(resultnum as isize) =
        *(*inslot).tts_values.offset(attnum as isize);
    *(*outslot).tts_isnull.offset(resultnum as isize) =
        *(*inslot).tts_isnull.offset(attnum as isize);

    0 as Datum
}

/* Like ExecJustAssignInnerVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustAssignInnerVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustAssignVarVirtImpl(state, (*econtext).ecxt_innertuple, isnull)
}

/* Like ExecJustAssignOuterVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustAssignOuterVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustAssignVarVirtImpl(state, (*econtext).ecxt_outertuple, isnull)
}

/* Like ExecJustAssignScanVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustAssignScanVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustAssignVarVirtImpl(state, (*econtext).ecxt_scantuple, isnull)
}

/*
 * implementation for hashing an inner Var, seeding with an initial value.
 */
unsafe extern "C" fn ExecJustHashInnerVarWithIV(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    let fetchop: *mut ExprEvalStep = (*state).steps.add(0);
    let setivop: *mut ExprEvalStep = (*state).steps.add(1);
    let innervar: *mut ExprEvalStep = (*state).steps.add(2);
    let hashop: *mut ExprEvalStep = (*state).steps.add(3);
    let fcinfo: FunctionCallInfo = (*hashop).d.hashdatum.fcinfo_data;
    let attnum: c_int = (*innervar).d.var.attnum;
    let mut hashkey: uint32;

    CheckOpSlotCompatibility(fetchop, (*econtext).ecxt_innertuple);
    slot_getsomeattrs((*econtext).ecxt_innertuple, (*fetchop).d.fetch.last_var);

    (*fcinfo_args(fcinfo).add(0)).value = *(*(*econtext).ecxt_innertuple)
        .tts_values
        .offset(attnum as isize);
    (*fcinfo_args(fcinfo).add(0)).isnull = *(*(*econtext).ecxt_innertuple)
        .tts_isnull
        .offset(attnum as isize);

    hashkey = DatumGetUInt32((*setivop).d.hashdatum_initvalue.init_value);
    hashkey = pg_rotate_left32(hashkey, 1);

    if !(*fcinfo_args(fcinfo).add(0)).isnull {
        let hashvalue: uint32;

        hashvalue = DatumGetUInt32((*hashop).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo));
        hashkey ^= hashvalue;
    }

    *isnull = false;
    UInt32GetDatum(hashkey)
}

/* implementation of ExecJustHash(Inner|Outer)Var */
#[inline(always)]
unsafe fn ExecJustHashVarImpl(
    state: *mut ExprState,
    slot: *mut TupleTableSlot,
    isnull: *mut bool,
) -> Datum {
    let fetchop: *mut ExprEvalStep = (*state).steps.add(0);
    let var: *mut ExprEvalStep = (*state).steps.add(1);
    let hashop: *mut ExprEvalStep = (*state).steps.add(2);
    let fcinfo: FunctionCallInfo = (*hashop).d.hashdatum.fcinfo_data;
    let attnum: c_int = (*var).d.var.attnum;

    CheckOpSlotCompatibility(fetchop, slot);
    slot_getsomeattrs(slot, (*fetchop).d.fetch.last_var);

    (*fcinfo_args(fcinfo).add(0)).value = *(*slot).tts_values.offset(attnum as isize);
    (*fcinfo_args(fcinfo).add(0)).isnull = *(*slot).tts_isnull.offset(attnum as isize);

    *isnull = false;

    if !(*fcinfo_args(fcinfo).add(0)).isnull {
        (*hashop).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo)
    } else {
        0 as Datum
    }
}

/* implementation for hashing an outer Var */
unsafe extern "C" fn ExecJustHashOuterVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustHashVarImpl(state, (*econtext).ecxt_outertuple, isnull)
}

/* implementation for hashing an inner Var */
unsafe extern "C" fn ExecJustHashInnerVar(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustHashVarImpl(state, (*econtext).ecxt_innertuple, isnull)
}

/* implementation of ExecJustHash(Inner|Outer)VarVirt */
#[inline(always)]
unsafe fn ExecJustHashVarVirtImpl(
    state: *mut ExprState,
    slot: *mut TupleTableSlot,
    isnull: *mut bool,
) -> Datum {
    let var: *mut ExprEvalStep = (*state).steps.add(0);
    let hashop: *mut ExprEvalStep = (*state).steps.add(1);
    let fcinfo: FunctionCallInfo = (*hashop).d.hashdatum.fcinfo_data;
    let attnum: c_int = (*var).d.var.attnum;

    (*fcinfo_args(fcinfo).add(0)).value = *(*slot).tts_values.offset(attnum as isize);
    (*fcinfo_args(fcinfo).add(0)).isnull = *(*slot).tts_isnull.offset(attnum as isize);

    *isnull = false;

    if !(*fcinfo_args(fcinfo).add(0)).isnull {
        (*hashop).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo)
    } else {
        0 as Datum
    }
}

/* Like ExecJustHashInnerVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustHashInnerVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustHashVarVirtImpl(state, (*econtext).ecxt_innertuple, isnull)
}

/* Like ExecJustHashOuterVar, optimized for virtual slots */
unsafe extern "C" fn ExecJustHashOuterVarVirt(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    ExecJustHashVarVirtImpl(state, (*econtext).ecxt_outertuple, isnull)
}

/*
 * implementation for hashing an outer Var.  Returns NULL on NULL input.
 */
unsafe extern "C" fn ExecJustHashOuterVarStrict(
    state: *mut ExprState,
    econtext: *mut ExprContext,
    isnull: *mut bool,
) -> Datum {
    let fetchop: *mut ExprEvalStep = (*state).steps.add(0);
    let var: *mut ExprEvalStep = (*state).steps.add(1);
    let hashop: *mut ExprEvalStep = (*state).steps.add(2);
    let fcinfo: FunctionCallInfo = (*hashop).d.hashdatum.fcinfo_data;
    let attnum: c_int = (*var).d.var.attnum;

    CheckOpSlotCompatibility(fetchop, (*econtext).ecxt_outertuple);
    slot_getsomeattrs((*econtext).ecxt_outertuple, (*fetchop).d.fetch.last_var);

    (*fcinfo_args(fcinfo).add(0)).value = *(*(*econtext).ecxt_outertuple)
        .tts_values
        .offset(attnum as isize);
    (*fcinfo_args(fcinfo).add(0)).isnull = *(*(*econtext).ecxt_outertuple)
        .tts_isnull
        .offset(attnum as isize);

    if !(*fcinfo_args(fcinfo).add(0)).isnull {
        *isnull = false;
        (*hashop).d.hashdatum.fn_addr.unwrap_unchecked()(fcinfo)
    } else {
        /* return NULL on NULL input */
        *isnull = true;
        0 as Datum
    }
}

/* #if defined(EEO_USE_COMPUTED_GOTO) */

/*
 * Comparator used when building address->opcode lookup table for
 * ExecEvalStepOp() in the threaded dispatch case.
 */
unsafe extern "C" fn dispatch_compare_ptr(a: *const c_void, b: *const c_void) -> c_int {
    let la: *const ExprEvalOpLookup = a as *const ExprEvalOpLookup;
    let lb: *const ExprEvalOpLookup = b as *const ExprEvalOpLookup;

    if (*la).opcode < (*lb).opcode {
        return -1;
    } else if (*la).opcode > (*lb).opcode {
        return 1;
    }
    0
}

/* #endif */

/*
 * Do one-time initialization of interpretation machinery.
 */
unsafe fn ExecInitInterpreter() {
    /* #if defined(EEO_USE_COMPUTED_GOTO) */
    /* Set up externally-visible pointer to dispatch table */
    /* PERF: if (dispatch_table == NULL); see dispatch_table_ready */
    if !dispatch_table_ready {
        let table: *mut ExprEvalOpLookup = (&raw mut reverse_dispatch_table).cast();

        dispatch_table_ready = true;

        /* build reverse lookup table */
        let mut i: c_int = 0;
        while i < EEOP_LAST as c_int {
            (*table.offset(i as isize)).opcode = DISPATCH_TABLE[i as usize] as *const c_void;
            (*table.offset(i as isize)).op = i as ExprEvalOp;
            i += 1;
        }
        /* PERF: the index of the fused sequences, see eeo_fusion_hash */
        EEO_FUSIONS_INDEX();

        /* PERF: a fused sequence stands for the opcode of its first step */
        let mut f: usize = 0;
        while f < EEO_NFUSIONS {
            (*table.add(EEOP_LAST as usize + f)).opcode = EEO_FUSIONS[f].func as *const c_void;
            (*table.add(EEOP_LAST as usize + f)).op = EEO_FUSIONS[f].ops[0];
            f += 1;
        }

        /* make it bsearch()able */
        qsort(
            table,
            EEO_NLOOKUP, /* nmembers; PERF: with the fused sequences */
            size_of::<ExprEvalOpLookup>(),
            dispatch_compare_ptr,
        );

        /*
         * PERF: and hash it (see reverse_dispatch_hash).  Where addresses
         * are equal, the first entry of the sorted table is the one found,
         * as bsearch() may return any of them.
         */
        let hash: *mut u16 = (&raw mut reverse_dispatch_hash).cast();
        let mut e: usize = 0;
        while e < EEO_NLOOKUP {
            let opcode: *const c_void = (*table.add(e)).opcode;
            let mut h: usize = EEO_HASH(opcode);

            loop {
                let slot: u16 = *hash.add(h);

                if slot == 0 {
                    *hash.add(h) = (e + 1) as u16;
                    break;
                }
                if (*table.add(slot as usize - 1)).opcode == opcode {
                    break;
                }
                h = (h + 1) & (EEO_NHASH - 1);
            }
            e += 1;
        }
    }
    /* #endif */
}

/*
 * Function to return the opcode of an expression step.
 *
 * When direct-threading is in use, ExprState->opcode isn't easily
 * decipherable. This function returns the appropriate enum member.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalStepOp(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
) -> ExprEvalOp {
    /* #if defined(EEO_USE_COMPUTED_GOTO) */
    if ((*state).flags as c_int & EEO_FLAG_DIRECT_THREADED) != 0 {
        let mut key: ExprEvalOpLookup = ExprEvalOpLookup {
            opcode: null_mut(),
            op: EEOP_DONE_RETURN,
        };
        let res: *mut ExprEvalOpLookup;

        key.opcode = (*op).opcode as *const c_void;

        /*
         * res = bsearch(&key, reverse_dispatch_table, EEOP_LAST, sizeof(...),
         *				 dispatch_compare_ptr);
         *
         * PERF: a lookup of the same table through reverse_dispatch_hash,
         * which finds the entry bsearch() finds.  Where entries are equal
         * (the three EEOP_SBSREF_* opcodes share a step function, as they
         * share a label in the C), bsearch() may return any of them, and
         * this returns the first.
         */
        res = {
            let table: *const ExprEvalOpLookup = (&raw const reverse_dispatch_table).cast();
            let hash: *const u16 = (&raw const reverse_dispatch_hash).cast();
            let mut h: usize = EEO_HASH(key.opcode);
            let mut found: *mut ExprEvalOpLookup = null_mut();

            loop {
                let slot: u16 = *hash.add(h);

                if slot == 0 {
                    break;
                }
                if (*table.add(slot as usize - 1)).opcode == key.opcode {
                    found = table.add(slot as usize - 1) as *mut ExprEvalOpLookup;
                    break;
                }
                h = (h + 1) & (EEO_NHASH - 1);
            }
            found
        };
        Assert!(!res.is_null()); /* unknown ops shouldn't get looked up */
        return (*res).op;
    }
    /* #endif */
    (*op).opcode as ExprEvalOp
}

/*
 * Out-of-line helper functions for complex instructions.
 */

/*
 * Evaluate EEOP_FUNCEXPR_FUSAGE
 */
/*
 * Port note: #[inline(never)] keeps this function out of ExecInterpExpr,
 * so that ExecInterpExpr's stack frame is the C's, 176 bytes on arm64.  The
 * recursion depth reached by infinite_recurse() in the wire-level replay
 * (the error context has one line per level) depends on the frame of every
 * function in the cycle, and ExecInterpExpr is one of them.  The C build
 * dispatches with computed goto; the switch of this port keeps the jump
 * table's address in a callee-saved register throughout the loop, which
 * costs ExecInterpExpr one 8-byte spill slot that the C's frame does not
 * have.  Inlined here, this function's 32-byte PgStat_FunctionCallUsage
 * would be the largest object sharing a stack slot in ExecInterpExpr (the
 * next is the 24-byte HeapTupleData of ExecEvalFieldStoreDeForm), so
 * keeping it out of line gives the 8 bytes back: 7 slots of 8 bytes plus
 * 24 is 80 bytes of locals, the C's 80 (6 slots plus the 32-byte
 * PgStat_FunctionCallUsage), and with rustc inlining it the frame was 192
 * bytes.  See also ExecEvalConstraintNotNull.  clang inlines this function
 * into ExecInterpExpr; nothing else differs.  (PERF: written when
 * ExecInterpExpr was the switch; now that each step is a function of its
 * own, keeping this one out of line also keeps its 32-byte local out of
 * CASE_EEOP_FUNCEXPR_FUSAGE, which must end in a jump.)
 */
#[unsafe(no_mangle)]
#[inline(never)] /* see the port note above */
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalFuncExprFusage(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let mut fcusage: MaybeUninit<PgStat_FunctionCallUsage> = MaybeUninit::uninit();
    let d: Datum;

    pgstat_init_function_usage(fcinfo, fcusage.as_mut_ptr());

    (*fcinfo).isnull = false;
    d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
    *(*op).resvalue = d;
    *(*op).resnull = (*fcinfo).isnull;

    pgstat_end_function_usage(fcusage.as_mut_ptr(), true);
}

/*
 * Evaluate EEOP_FUNCEXPR_STRICT_FUSAGE
 */
#[unsafe(no_mangle)]
/*
 * PERF: kept out of its step function, CASE_EEOP_FUNCEXPR_STRICT_FUSAGE: inlined there, its
 * locals whose address is taken would keep LLVM from ending the step
 * function in a jump (see the notes above ExprInterpContext).
 */
#[inline(never)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalFuncExprStrictFusage(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let fcinfo: FunctionCallInfo = (*op).d.func.fcinfo_data;
    let mut fcusage: MaybeUninit<PgStat_FunctionCallUsage> = MaybeUninit::uninit();
    let args: *mut NullableDatum = fcinfo_args(fcinfo);
    let nargs: c_int = (*op).d.func.nargs;
    let d: Datum;

    /* strict function, so check for NULL args */
    let mut argno: c_int = 0;
    while argno < nargs {
        if (*args.offset(argno as isize)).isnull {
            *(*op).resnull = true;
            return;
        }
        argno += 1;
    }

    pgstat_init_function_usage(fcinfo, fcusage.as_mut_ptr());

    (*fcinfo).isnull = false;
    d = (*op).d.func.fn_addr.unwrap_unchecked()(fcinfo);
    *(*op).resvalue = d;
    *(*op).resnull = (*fcinfo).isnull;

    pgstat_end_function_usage(fcusage.as_mut_ptr(), true);
}

/*
 * Evaluate a PARAM_EXEC parameter.
 *
 * PARAM_EXEC params (internal executor parameters) are stored in the
 * ecxt_param_exec_vals array, and can be accessed by array index.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalParamExec(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let prm: *mut ParamExecData;

    prm = (*econtext)
        .ecxt_param_exec_vals
        .offset((*op).d.param.paramid as isize);
    if unlikely(!(*prm).execPlan.is_null()) {
        /* Parameter not evaluated yet, so go do it */
        ExecSetParamPlan((*prm).execPlan.cast::<SubPlanState>(), econtext);
        /* ExecSetParamPlan should have processed this param... */
        Assert!((*prm).execPlan.is_null());
    }
    *(*op).resvalue = (*prm).value;
    *(*op).resnull = (*prm).isnull;
}

/*
 * Evaluate a PARAM_EXTERN parameter.
 *
 * PARAM_EXTERN parameters must be sought in ecxt_param_list_info.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalParamExtern(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(ExecEvalParamExtern);
    let paramInfo: ParamListInfo = (*econtext).ecxt_param_list_info;
    let paramId: c_int = (*op).d.param.paramid;

    if likely(!paramInfo.is_null() && paramId > 0 && paramId <= (*paramInfo).numParams) {
        let prm: *mut ParamExternData;
        let mut prmdata: MaybeUninit<ParamExternData> = MaybeUninit::uninit();

        /* give hook a chance in case parameter is dynamic */
        if (*paramInfo).paramFetch.is_some() {
            prm = (*paramInfo).paramFetch.unwrap_unchecked()(
                paramInfo,
                paramId,
                false,
                prmdata.as_mut_ptr(),
            );
        } else {
            /* &paramInfo->params[paramId - 1]; paramId > 0 here */
            prm = (&raw mut (*paramInfo).params)
                .cast::<ParamExternData>()
                .offset((paramId - 1) as isize);
        }

        if likely(OidIsValid((*prm).ptype)) {
            /* safety check in case hook did something unexpected */
            if unlikely((*prm).ptype != (*op).d.param.paramtype) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!(
                        "type of parameter %d (%s) does not match that when preparing the plan (%s)",
                        paramId,
                        format_type_be((*prm).ptype),
                        format_type_be((*op).d.param.paramtype)
                    )
                );
            }
            *(*op).resvalue = (*prm).value;
            *(*op).resnull = (*prm).isnull;
            return;
        }
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_UNDEFINED_OBJECT),
        errmsg!("no value found for parameter %d", paramId)
    );
}

/*
 * Set value of a param (currently always PARAM_EXEC) from
 * op->res{value,null}.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalParamSet(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let prm: *mut ParamExecData;

    prm = (*econtext)
        .ecxt_param_exec_vals
        .offset((*op).d.param.paramid as isize);

    /* Shouldn't have a pending evaluation anymore */
    Assert!((*prm).execPlan.is_null());

    (*prm).value = *(*op).resvalue;
    (*prm).isnull = *(*op).resnull;
}

/*
 * Evaluate a CoerceViaIO node in soft-error mode.
 *
 * The source value is in op's result variable.
 *
 * Note: This implements EEOP_IOCOERCE_SAFE. If you change anything here,
 * also look at the inline code for EEOP_IOCOERCE.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalCoerceViaIOSafe(state: *mut ExprState, op: *mut ExprEvalStep) {
    let str: *mut c_char;

    /* call output function (similar to OutputFunctionCall) */
    if *(*op).resnull {
        /* output functions are not called on nulls */
        str = null_mut();
    } else {
        let fcinfo_out: FunctionCallInfo;

        fcinfo_out = (*op).d.iocoerce.fcinfo_data_out;
        (*fcinfo_args(fcinfo_out).add(0)).value = *(*op).resvalue;
        (*fcinfo_args(fcinfo_out).add(0)).isnull = false;

        (*fcinfo_out).isnull = false;
        str = DatumGetCString(FunctionCallInvoke(fcinfo_out));

        /* OutputFunctionCall assumes result isn't null */
        Assert!(!(*fcinfo_out).isnull);
    }

    /* call input function (similar to InputFunctionCallSafe) */
    if !(*(*op).d.iocoerce.finfo_in).fn_strict || !str.is_null() {
        let fcinfo_in: FunctionCallInfo;

        fcinfo_in = (*op).d.iocoerce.fcinfo_data_in;
        (*fcinfo_args(fcinfo_in).add(0)).value = PointerGetDatum(str);
        (*fcinfo_args(fcinfo_in).add(0)).isnull = *(*op).resnull;
        /* second and third arguments are already set up */

        /* ErrorSaveContext must be present. */
        Assert!(IsA((*fcinfo_in).context, T_ErrorSaveContext));

        (*fcinfo_in).isnull = false;
        *(*op).resvalue = FunctionCallInvoke(fcinfo_in);

        if SOFT_ERROR_OCCURRED((*fcinfo_in).context) {
            *(*op).resnull = true;
            *(*op).resvalue = 0 as Datum;
            return;
        }

        /* Should get null result if and only if str is NULL */
        if str.is_null() {
            Assert!(*(*op).resnull);
        } else {
            Assert!(!*(*op).resnull);
        }
    }
}

/*
 * Evaluate a SQLValueFunction expression.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalSQLValueFunction(state: *mut ExprState, op: *mut ExprEvalStep) {
    LOCAL_FCINFO!(fcinfo, 0);
    let svf: *mut SQLValueFunction = (*op).d.sqlvaluefunction.svf;

    *(*op).resnull = false;

    /*
     * Note: current_schema() can return NULL.  current_user() etc currently
     * cannot, but might as well code those cases the same way for safety.
     */
    match (*svf).op {
        SVFOP_CURRENT_DATE => {
            *(*op).resvalue = DateADTGetDatum(GetSQLCurrentDate());
        }
        SVFOP_CURRENT_TIME | SVFOP_CURRENT_TIME_N => {
            *(*op).resvalue = TimeTzADTPGetDatum(GetSQLCurrentTime((*svf).typmod));
        }
        SVFOP_CURRENT_TIMESTAMP | SVFOP_CURRENT_TIMESTAMP_N => {
            *(*op).resvalue = TimestampTzGetDatum(GetSQLCurrentTimestamp((*svf).typmod));
        }
        SVFOP_LOCALTIME | SVFOP_LOCALTIME_N => {
            *(*op).resvalue = TimeADTGetDatum(GetSQLLocalTime((*svf).typmod));
        }
        SVFOP_LOCALTIMESTAMP | SVFOP_LOCALTIMESTAMP_N => {
            *(*op).resvalue = TimestampGetDatum(GetSQLLocalTimestamp((*svf).typmod));
        }
        SVFOP_CURRENT_ROLE | SVFOP_CURRENT_USER | SVFOP_USER => {
            InitFunctionCallInfoData(fcinfo, null_mut(), 0, InvalidOid, null_mut(), null_mut());
            *(*op).resvalue = current_user(fcinfo);
            *(*op).resnull = (*fcinfo).isnull;
        }
        SVFOP_SESSION_USER => {
            InitFunctionCallInfoData(fcinfo, null_mut(), 0, InvalidOid, null_mut(), null_mut());
            *(*op).resvalue = session_user(fcinfo);
            *(*op).resnull = (*fcinfo).isnull;
        }
        SVFOP_CURRENT_CATALOG => {
            InitFunctionCallInfoData(fcinfo, null_mut(), 0, InvalidOid, null_mut(), null_mut());
            *(*op).resvalue = current_database(fcinfo);
            *(*op).resnull = (*fcinfo).isnull;
        }
        SVFOP_CURRENT_SCHEMA => {
            InitFunctionCallInfoData(fcinfo, null_mut(), 0, InvalidOid, null_mut(), null_mut());
            *(*op).resvalue = current_schema(fcinfo);
            *(*op).resnull = (*fcinfo).isnull;
        }
        /* the C's switch has no default */
        _ => {}
    }
}

/*
 * Raise error if a CURRENT OF expression is evaluated.
 *
 * The planner should convert CURRENT OF into a TidScan qualification, or some
 * other special handling in a ForeignScan node.  So we have to be able to do
 * ExecInitExpr on a CurrentOfExpr, but we shouldn't ever actually execute it.
 * If we get here, we suppose we must be dealing with CURRENT OF on a foreign
 * table whose FDW doesn't handle it, and complain accordingly.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and op are unused, as in the C */
pub unsafe extern "C" fn ExecEvalCurrentOfExpr(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalCurrentOfExpr);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("WHERE CURRENT OF is not supported for this table type")
    );
}

/*
 * Evaluate NextValueExpr.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalNextValueExpr(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalNextValueExpr);
    let newval: int64 = nextval_internal((*op).d.nextvalueexpr.seqid, false);

    match (*op).d.nextvalueexpr.seqtypid {
        t if t == INT2OID as Oid => {
            *(*op).resvalue = Int16GetDatum(newval as int16);
        }
        t if t == INT4OID as Oid => {
            *(*op).resvalue = Int32GetDatum(newval as int32);
        }
        t if t == INT8OID as Oid => {
            *(*op).resvalue = Int64GetDatum(newval);
        }
        _ => {
            elog!(
                ERROR,
                "unsupported sequence type %u",
                (*op).d.nextvalueexpr.seqtypid
            );
        }
    }
    *(*op).resnull = false;
}

/*
 * Evaluate NullTest / IS NULL for rows.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalRowNull(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    ExecEvalRowNullInt(state, op, econtext, true);
}

/*
 * Evaluate NullTest / IS NOT NULL for rows.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalRowNotNull(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    ExecEvalRowNullInt(state, op, econtext, false);
}

/* Common code for IS [NOT] NULL on a row value */
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
unsafe fn ExecEvalRowNullInt(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
    checkisnull: bool,
) {
    let value: Datum = *(*op).resvalue;
    let isnull: bool = *(*op).resnull;
    let tuple: HeapTupleHeader;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupDesc: TupleDesc;
    let mut tmptup: HeapTupleData = core::mem::zeroed(); /* uninitialized in the C */

    *(*op).resnull = false;

    /* NULL row variables are treated just as NULL scalar columns */
    if isnull {
        *(*op).resvalue = BoolGetDatum(checkisnull);
        return;
    }

    /*
     * The SQL standard defines IS [NOT] NULL for a non-null rowtype argument
     * as:
     *
     * "R IS NULL" is true if every field is the null value.
     *
     * "R IS NOT NULL" is true if no field is the null value.
     *
     * This definition is (apparently intentionally) not recursive; so our
     * tests on the fields are primitive attisnull tests, not recursive checks
     * to see if they are all-nulls or no-nulls rowtypes.
     *
     * The standard does not consider the possibility of zero-field rows, but
     * here we consider them to vacuously satisfy both predicates.
     */

    tuple = DatumGetHeapTupleHeader(value);

    tupType = HeapTupleHeaderGetTypeId(tuple);
    tupTypmod = HeapTupleHeaderGetTypMod(tuple);

    /* Lookup tupdesc if first time through or if type changes */
    tupDesc = get_cached_rowtype(
        tupType,
        tupTypmod,
        &raw mut (*op).d.nulltest_row.rowcache,
        null_mut(),
    );

    /*
     * heap_attisnull needs a HeapTuple not a bare HeapTupleHeader.
     */
    tmptup.t_len = HeapTupleHeaderGetDatumLength(tuple);
    tmptup.t_data = tuple;

    /*
     * NB: It's not necessary to call heap_datum_check() here: Even if the
     * tupledesc and tuple are mismatched, no invalid memory accesses or other
     * type unsafety occur. It seems useful to be able to test for which
     * attributes are actually set when encountering invalid datums.
     */

    let mut att: c_int = 1;
    while att <= (*tupDesc).natts {
        /* ignore dropped columns */
        if CompactAttribute::attisdropped_raw(TupleDescCompactAttr(tupDesc, att - 1)) {
            att += 1;
            continue;
        }
        if heap_attisnull(&raw mut tmptup, att, tupDesc) {
            /* null field disproves IS NOT NULL */
            if !checkisnull {
                *(*op).resvalue = BoolGetDatum(false);
                return;
            }
        } else {
            /* non-null field disproves IS NULL */
            if checkisnull {
                *(*op).resvalue = BoolGetDatum(false);
                return;
            }
        }
        att += 1;
    }

    *(*op).resvalue = BoolGetDatum(true);
}

/*
 * Evaluate an ARRAY[] expression.
 *
 * The individual array elements (or subarrays) have already been evaluated
 * into op->d.arrayexpr.elemvalues[]/elemnulls[].
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalArrayExpr(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalArrayExpr);
    let result: *mut ArrayType;
    let element_type: Oid = (*op).d.arrayexpr.elemtype;
    let nelems: c_int = (*op).d.arrayexpr.nelems;
    let mut ndims: c_int = 0;
    let mut dims: [c_int; MAXDIM as usize] = [0; MAXDIM as usize]; /* uninitialized in the C */
    let mut lbs: [c_int; MAXDIM as usize] = [0; MAXDIM as usize]; /* uninitialized in the C */

    /* Set non-null as default */
    *(*op).resnull = false;

    if !(*op).d.arrayexpr.multidims {
        /* Elements are presumably of scalar type */
        let dvalues: *mut Datum = (*op).d.arrayexpr.elemvalues;
        let dnulls: *mut bool = (*op).d.arrayexpr.elemnulls;

        /* setup for 1-D array of the given length */
        ndims = 1;
        dims[0] = nelems;
        lbs[0] = 1;

        result = construct_md_array(
            dvalues,
            dnulls,
            ndims,
            (&raw mut dims).cast::<c_int>(),
            (&raw mut lbs).cast::<c_int>(),
            element_type,
            (*op).d.arrayexpr.elemlength as c_int,
            (*op).d.arrayexpr.elembyval,
            (*op).d.arrayexpr.elemalign,
        );
    } else {
        /* Must be nested array expressions */
        let mut nbytes: c_int = 0;
        let nitems: c_int;
        let mut outer_nelems: c_int = 0;
        let mut elem_ndims: c_int = 0;
        let mut elem_dims: *mut c_int = null_mut();
        let mut elem_lbs: *mut c_int = null_mut();
        let mut firstone: bool = true;
        let mut havenulls: bool = false;
        let mut haveempty: bool = false;
        let subdata: *mut *mut c_char;
        let subbitmaps: *mut *mut uint8;
        let subbytes: *mut c_int;
        let subnitems: *mut c_int;
        let dataoffset: int32;
        let mut dat: *mut c_char;
        let mut iitem: c_int;

        subdata =
            palloc((nelems as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;
        subbitmaps =
            palloc((nelems as Size).wrapping_mul(size_of::<*mut uint8>())) as *mut *mut uint8;
        subbytes = palloc((nelems as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
        subnitems = palloc((nelems as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;

        /* loop through and get data area from each element */
        let mut elemoff: c_int = 0;
        while elemoff < nelems {
            let arraydatum: Datum;
            let eisnull: bool;
            let array: *mut ArrayType;
            let this_ndims: c_int;

            arraydatum = *(*op).d.arrayexpr.elemvalues.offset(elemoff as isize);
            eisnull = *(*op).d.arrayexpr.elemnulls.offset(elemoff as isize);

            /* temporarily ignore null subarrays */
            if eisnull {
                haveempty = true;
                elemoff += 1;
                continue;
            }

            array = DatumGetArrayTypeP(arraydatum);

            /* run-time double-check on element type */
            if element_type != ARR_ELEMTYPE(array) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("cannot merge incompatible arrays"),
                    errdetail!(
                        "Array with element type %s cannot be included in ARRAY construct with element type %s.",
                        format_type_be(ARR_ELEMTYPE(array)),
                        format_type_be(element_type)
                    )
                );
            }

            this_ndims = ARR_NDIM(array);
            /* temporarily ignore zero-dimensional subarrays */
            if this_ndims <= 0 {
                haveempty = true;
                elemoff += 1;
                continue;
            }

            if firstone {
                /* Get sub-array details from first member */
                elem_ndims = this_ndims;
                ndims = elem_ndims.wrapping_add(1);
                if ndims <= 0 || ndims > MAXDIM {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!(
                            "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                            ndims,
                            MAXDIM
                        )
                    );
                }

                elem_dims =
                    palloc((elem_ndims as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
                memcpy(
                    elem_dims.cast::<c_void>(),
                    ARR_DIMS(array).cast::<c_void>(),
                    (elem_ndims as Size).wrapping_mul(size_of::<c_int>()),
                );
                elem_lbs =
                    palloc((elem_ndims as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
                memcpy(
                    elem_lbs.cast::<c_void>(),
                    ARR_LBOUND(array).cast::<c_void>(),
                    (elem_ndims as Size).wrapping_mul(size_of::<c_int>()),
                );

                firstone = false;
            } else {
                /* Check other sub-arrays are compatible */
                if elem_ndims != this_ndims
                    || memcmp(
                        elem_dims.cast::<c_void>(),
                        ARR_DIMS(array).cast::<c_void>(),
                        (elem_ndims as Size).wrapping_mul(size_of::<c_int>()),
                    ) != 0
                    || memcmp(
                        elem_lbs.cast::<c_void>(),
                        ARR_LBOUND(array).cast::<c_void>(),
                        (elem_ndims as Size).wrapping_mul(size_of::<c_int>()),
                    ) != 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                        errmsg!(
                            "multidimensional arrays must have array expressions with matching dimensions"
                        )
                    );
                }
            }

            *subdata.offset(outer_nelems as isize) = ARR_DATA_PTR(array);
            *subbitmaps.offset(outer_nelems as isize) = ARR_NULLBITMAP(array);
            *subbytes.offset(outer_nelems as isize) =
                ARR_SIZE(array).wrapping_sub(ARR_DATA_OFFSET(array)) as c_int;
            nbytes = nbytes.wrapping_add(*subbytes.offset(outer_nelems as isize));
            /* check for overflow of total request */
            if !AllocSizeIsValid(nbytes as Size) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!(
                        "array size exceeds the maximum allowed (%d)",
                        MaxAllocSize as c_int
                    )
                );
            }
            *subnitems.offset(outer_nelems as isize) = ArrayGetNItems(this_ndims, ARR_DIMS(array));
            havenulls |= ARR_HASNULL(array);
            outer_nelems += 1;
            elemoff += 1;
        }

        /*
         * If all items were null or empty arrays, return an empty array;
         * otherwise, if some were and some weren't, raise error.  (Note: we
         * must special-case this somehow to avoid trying to generate a 1-D
         * array formed from empty arrays.  It's not ideal...)
         */
        if haveempty {
            if ndims == 0 {
                /* didn't find any nonempty array */
                *(*op).resvalue = PointerGetDatum(construct_empty_array(element_type));
                return;
            }
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!(
                    "multidimensional arrays must have array expressions with matching dimensions"
                )
            );
        }

        /* setup for multi-D array */
        dims[0] = outer_nelems;
        lbs[0] = 1;
        let mut i: c_int = 1;
        while i < ndims {
            /* dims[i] = elem_dims[i - 1]; lbs[i] = elem_lbs[i - 1]; i < ndims <= MAXDIM */
            *(&raw mut dims).cast::<c_int>().offset(i as isize) =
                *elem_dims.offset((i - 1) as isize);
            *(&raw mut lbs).cast::<c_int>().offset(i as isize) = *elem_lbs.offset((i - 1) as isize);
            i += 1;
        }

        /* check for subscript overflow */
        nitems = ArrayGetNItems(ndims, (&raw const dims).cast::<c_int>());
        ArrayCheckBounds(
            ndims,
            (&raw const dims).cast::<c_int>(),
            (&raw const lbs).cast::<c_int>(),
        );

        if havenulls {
            dataoffset = ARR_OVERHEAD_WITHNULLS(ndims, nitems) as int32;
            nbytes = nbytes.wrapping_add(dataoffset);
        } else {
            dataoffset = 0; /* marker for no null bitmap */
            /* int += size_t: computed in size_t */
            nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndims)) as c_int;
        }

        result = palloc0(nbytes as Size) as *mut ArrayType;
        SET_VARSIZE(result, nbytes as Size);
        (*result).ndim = ndims;
        (*result).dataoffset = dataoffset;
        (*result).elemtype = element_type;
        memcpy(
            ARR_DIMS(result).cast::<c_void>(),
            (&raw const dims).cast::<c_void>(),
            (ndims as Size).wrapping_mul(size_of::<c_int>()),
        );
        memcpy(
            ARR_LBOUND(result).cast::<c_void>(),
            (&raw const lbs).cast::<c_void>(),
            (ndims as Size).wrapping_mul(size_of::<c_int>()),
        );

        dat = ARR_DATA_PTR(result);
        iitem = 0;
        let mut i: c_int = 0;
        while i < outer_nelems {
            memcpy(
                dat.cast::<c_void>(),
                (*subdata.offset(i as isize)).cast::<c_void>(),
                *subbytes.offset(i as isize) as Size,
            );
            dat = dat.offset(*subbytes.offset(i as isize) as isize);
            if havenulls {
                array_bitmap_copy(
                    ARR_NULLBITMAP(result),
                    iitem,
                    *subbitmaps.offset(i as isize),
                    0,
                    *subnitems.offset(i as isize),
                );
            }
            iitem = iitem.wrapping_add(*subnitems.offset(i as isize));
            i += 1;
        }
    }

    *(*op).resvalue = PointerGetDatum(result);
}

/*
 * Evaluate an ArrayCoerceExpr expression.
 *
 * Source array is in step's result variable.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalArrayCoerce(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let arraydatum: Datum;

    /* NULL array -> NULL result */
    if *(*op).resnull {
        return;
    }

    arraydatum = *(*op).resvalue;

    /*
     * If it's binary-compatible, modify the element type in the array header,
     * but otherwise leave the array as we received it.
     */
    if (*op).d.arraycoerce.elemexprstate.is_null() {
        /* Detoast input array if necessary, and copy in any case */
        let array: *mut ArrayType = DatumGetArrayTypePCopy(arraydatum);

        /* ARR_ELEMTYPE(array) = */
        (*array).elemtype = (*op).d.arraycoerce.resultelemtype;
        *(*op).resvalue = PointerGetDatum(array);
        return;
    }

    /*
     * Use array_map to apply the sub-expression to each array element.
     */
    *(*op).resvalue = array_map(
        arraydatum,
        (*op).d.arraycoerce.elemexprstate,
        econtext,
        (*op).d.arraycoerce.resultelemtype,
        (*op).d.arraycoerce.amstate,
    );
}

/*
 * Evaluate a ROW() expression.
 *
 * The individual columns have already been evaluated into
 * op->d.row.elemvalues[]/elemnulls[].
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalRow(state: *mut ExprState, op: *mut ExprEvalStep) {
    let tuple: HeapTuple;

    /* build tuple from evaluated field values */
    tuple = heap_form_tuple(
        (*op).d.row.tupdesc,
        (*op).d.row.elemvalues,
        (*op).d.row.elemnulls,
    );

    *(*op).resvalue = HeapTupleGetDatum(tuple);
    *(*op).resnull = false;
}

/*
 * Evaluate GREATEST() or LEAST() expression (note this is *not* MIN()/MAX()).
 *
 * All of the to-be-compared expressions have already been evaluated into
 * op->d.minmax.values[]/nulls[].
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalMinMax(state: *mut ExprState, op: *mut ExprEvalStep) {
    let values: *mut Datum = (*op).d.minmax.values;
    let nulls: *mut bool = (*op).d.minmax.nulls;
    let fcinfo: FunctionCallInfo = (*op).d.minmax.fcinfo_data;
    let operator: MinMaxOp = (*op).d.minmax.op;

    /* set at initialization */
    Assert!(!(*fcinfo_args(fcinfo).add(0)).isnull);
    Assert!(!(*fcinfo_args(fcinfo).add(1)).isnull);

    /* default to null result */
    *(*op).resnull = true;

    let mut off: c_int = 0;
    while off < (*op).d.minmax.nelems {
        /* ignore NULL inputs */
        if *nulls.offset(off as isize) {
            off += 1;
            continue;
        }

        if *(*op).resnull {
            /* first nonnull input, adopt value */
            *(*op).resvalue = *values.offset(off as isize);
            *(*op).resnull = false;
        } else {
            let cmpresult: c_int;

            /* apply comparison function */
            (*fcinfo_args(fcinfo).add(0)).value = *(*op).resvalue;
            (*fcinfo_args(fcinfo).add(1)).value = *values.offset(off as isize);

            (*fcinfo).isnull = false;
            cmpresult = DatumGetInt32(FunctionCallInvoke(fcinfo));
            if (*fcinfo).isnull {
                /* probably should not happen */
                off += 1;
                continue;
            }

            #[allow(clippy::if_same_then_else)] /* the C's two branches */
            if cmpresult > 0 && operator == IS_LEAST {
                *(*op).resvalue = *values.offset(off as isize);
            } else if cmpresult < 0 && operator == IS_GREATEST {
                *(*op).resvalue = *values.offset(off as isize);
            }
        }
        off += 1;
    }
}

/*
 * Evaluate a FieldSelect node.
 *
 * Source record is in step's result variable.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalFieldSelect(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(ExecEvalFieldSelect);
    let fieldnum: AttrNumber = (*op).d.fieldselect.fieldnum;
    let tupDatum: Datum;
    let tuple: HeapTupleHeader;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupDesc: TupleDesc;
    let attr: Form_pg_attribute;
    let mut tmptup: HeapTupleData = core::mem::zeroed(); /* uninitialized in the C */

    /* NULL record -> NULL result */
    if *(*op).resnull {
        return;
    }

    tupDatum = *(*op).resvalue;

    /* We can special-case expanded records for speed */
    if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(tupDatum)) {
        let erh: *mut ExpandedRecordHeader = DatumGetEOHP(tupDatum) as *mut ExpandedRecordHeader;

        Assert!((*erh).er_magic == ER_MAGIC);

        /* Extract record's TupleDesc */
        tupDesc = expanded_record_get_tupdesc(erh);

        /*
         * Find field's attr record.  Note we don't support system columns
         * here: a datum tuple doesn't have valid values for most of the
         * interesting system columns anyway.
         */
        if fieldnum <= 0 {
            /* should never happen */
            elog!(
                ERROR,
                "unsupported reference to system column %d in FieldSelect",
                fieldnum as c_int
            );
        }
        if fieldnum as c_int > (*tupDesc).natts {
            /* should never happen */
            elog!(
                ERROR,
                "attribute number %d exceeds number of columns %d",
                fieldnum as c_int,
                (*tupDesc).natts
            );
        }
        attr = TupleDescAttr(tupDesc, fieldnum as c_int - 1);

        /* Check for dropped column, and force a NULL result if so */
        if (*attr).attisdropped {
            *(*op).resnull = true;
            return;
        }

        /* Check for type mismatch --- possible after ALTER COLUMN TYPE? */
        /* As in CheckVarSlotCompatibility, we should but can't check typmod */
        if (*op).d.fieldselect.resulttype != (*attr).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("attribute %d has wrong type", fieldnum as c_int),
                errdetail!(
                    "Table has type %s, but query expects %s.",
                    format_type_be((*attr).atttypid),
                    format_type_be((*op).d.fieldselect.resulttype)
                )
            );
        }

        /* extract the field */
        *(*op).resvalue = expanded_record_get_field(erh, fieldnum as c_int, (*op).resnull);
    } else {
        /* Get the composite datum and extract its type fields */
        tuple = DatumGetHeapTupleHeader(tupDatum);

        tupType = HeapTupleHeaderGetTypeId(tuple);
        tupTypmod = HeapTupleHeaderGetTypMod(tuple);

        /* Lookup tupdesc if first time through or if type changes */
        tupDesc = get_cached_rowtype(
            tupType,
            tupTypmod,
            &raw mut (*op).d.fieldselect.rowcache,
            null_mut(),
        );

        /*
         * Find field's attr record.  Note we don't support system columns
         * here: a datum tuple doesn't have valid values for most of the
         * interesting system columns anyway.
         */
        if fieldnum <= 0 {
            /* should never happen */
            elog!(
                ERROR,
                "unsupported reference to system column %d in FieldSelect",
                fieldnum as c_int
            );
        }
        if fieldnum as c_int > (*tupDesc).natts {
            /* should never happen */
            elog!(
                ERROR,
                "attribute number %d exceeds number of columns %d",
                fieldnum as c_int,
                (*tupDesc).natts
            );
        }
        attr = TupleDescAttr(tupDesc, fieldnum as c_int - 1);

        /* Check for dropped column, and force a NULL result if so */
        if (*attr).attisdropped {
            *(*op).resnull = true;
            return;
        }

        /* Check for type mismatch --- possible after ALTER COLUMN TYPE? */
        /* As in CheckVarSlotCompatibility, we should but can't check typmod */
        if (*op).d.fieldselect.resulttype != (*attr).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("attribute %d has wrong type", fieldnum as c_int),
                errdetail!(
                    "Table has type %s, but query expects %s.",
                    format_type_be((*attr).atttypid),
                    format_type_be((*op).d.fieldselect.resulttype)
                )
            );
        }

        /* heap_getattr needs a HeapTuple not a bare HeapTupleHeader */
        tmptup.t_len = HeapTupleHeaderGetDatumLength(tuple);
        tmptup.t_data = tuple;

        /* extract the field */
        *(*op).resvalue = heap_getattr(&raw mut tmptup, fieldnum as c_int, tupDesc, (*op).resnull);
    }
}

/*
 * Deform source tuple, filling in the step's values/nulls arrays, before
 * evaluating individual new values as part of a FieldStore expression.
 * Subsequent steps will overwrite individual elements of the values/nulls
 * arrays with the new field values, and then FIELDSTORE_FORM will build the
 * new tuple value.
 *
 * Source record is in step's result variable.
 */
#[unsafe(no_mangle)]
/*
 * PERF: kept out of its step function, CASE_EEOP_FIELDSTORE_DEFORM: inlined there, its
 * locals whose address is taken would keep LLVM from ending the step
 * function in a jump (see the notes above ExprInterpContext).
 */
#[inline(never)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalFieldStoreDeForm(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    if *(*op).resnull {
        /* Convert null input tuple into an all-nulls row */
        memset(
            (*op).d.fieldstore.nulls.cast::<c_void>(),
            true as c_int,
            ((*(*op).d.fieldstore.tupdesc).natts as Size).wrapping_mul(size_of::<bool>()),
        );
    } else {
        /*
         * heap_deform_tuple needs a HeapTuple not a bare HeapTupleHeader. We
         * set all the fields in the struct just in case.
         */
        let tupDatum: Datum = *(*op).resvalue;
        let tuphdr: HeapTupleHeader;
        let mut tmptup: HeapTupleData = core::mem::zeroed(); /* uninitialized in the C */

        tuphdr = DatumGetHeapTupleHeader(tupDatum);
        tmptup.t_len = HeapTupleHeaderGetDatumLength(tuphdr);
        ItemPointerSetInvalid(&raw mut tmptup.t_self);
        tmptup.t_tableOid = InvalidOid;
        tmptup.t_data = tuphdr;

        heap_deform_tuple(
            &raw mut tmptup,
            (*op).d.fieldstore.tupdesc,
            (*op).d.fieldstore.values,
            (*op).d.fieldstore.nulls,
        );
    }
}

/*
 * Compute the new composite datum after each individual field value of a
 * FieldStore expression has been evaluated.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalFieldStoreForm(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let tuple: HeapTuple;

    tuple = heap_form_tuple(
        (*op).d.fieldstore.tupdesc,
        (*op).d.fieldstore.values,
        (*op).d.fieldstore.nulls,
    );

    *(*op).resvalue = HeapTupleGetDatum(tuple);
    *(*op).resnull = false;
}

/*
 * Evaluate a rowtype coercion operation.
 * This may require rearranging field positions.
 *
 * Source record is in step's result variable.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalConvertRowtype(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let result: HeapTuple;
    let tupDatum: Datum;
    let tuple: HeapTupleHeader;
    let mut tmptup: HeapTupleData = core::mem::zeroed(); /* uninitialized in the C */
    let indesc: TupleDesc;
    let outdesc: TupleDesc;
    let mut changed: bool = false;

    /* NULL in -> NULL out */
    if *(*op).resnull {
        return;
    }

    tupDatum = *(*op).resvalue;
    tuple = DatumGetHeapTupleHeader(tupDatum);

    /*
     * Lookup tupdescs if first time through or if type changes.  We'd better
     * pin them since type conversion functions could do catalog lookups and
     * hence cause cache invalidation.
     */
    indesc = get_cached_rowtype(
        (*op).d.convert_rowtype.inputtype,
        -1,
        (*op).d.convert_rowtype.incache,
        &raw mut changed,
    );
    IncrTupleDescRefCount(indesc);
    outdesc = get_cached_rowtype(
        (*op).d.convert_rowtype.outputtype,
        -1,
        (*op).d.convert_rowtype.outcache,
        &raw mut changed,
    );
    IncrTupleDescRefCount(outdesc);

    /*
     * We used to be able to assert that incoming tuples are marked with
     * exactly the rowtype of indesc.  However, now that ExecEvalWholeRowVar
     * might change the tuples' marking to plain RECORD due to inserting
     * aliases, we can only make this weak test:
     */
    Assert!(
        HeapTupleHeaderGetTypeId(tuple) == (*indesc).tdtypeid
            || HeapTupleHeaderGetTypeId(tuple) == RECORDOID as Oid
    );

    /* if first time through, or after change, initialize conversion map */
    if changed {
        let old_cxt: MemoryContext;

        /* allocate map in long-lived memory context */
        old_cxt = MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);

        /* prepare map from old to new attribute numbers */
        (*op).d.convert_rowtype.map = convert_tuples_by_name(indesc, outdesc);

        MemoryContextSwitchTo(old_cxt);
    }

    /* Following steps need a HeapTuple not a bare HeapTupleHeader */
    tmptup.t_len = HeapTupleHeaderGetDatumLength(tuple);
    tmptup.t_data = tuple;

    if !(*op).d.convert_rowtype.map.is_null() {
        /* Full conversion with attribute rearrangement needed */
        result = execute_attr_map_tuple(&raw mut tmptup, (*op).d.convert_rowtype.map);
        /* Result already has appropriate composite-datum header fields */
        *(*op).resvalue = HeapTupleGetDatum(result);
    } else {
        let resulthdr: HeapTupleHeader;

        /*
         * The tuple is physically compatible as-is, but we need to insert the
         * destination rowtype OID in its composite-datum header field, so we
         * have to copy it anyway.  heap_copy_tuple_as_datum() is convenient
         * for making the physical copy.  Note that we aren't expecting to
         * have to flatten any toasted fields: the input was a composite
         * datum, so it shouldn't contain any.  So heap_copy_tuple_as_datum()
         * is overkill here, but its check for external fields is cheap.
         *
         * Copying with indesc verifies that the tuple could be deformed with
         * indesc, which is crucial, as otherwise we would not detect cases
         * where the input tuple and the input tupledesc have gotten out of
         * sync (when executing the attribute map, deforming the tuple does
         * that).  indesc is known to be compatible with outdesc (otherwise
         * we'd have a map), so heap_tuple_set_datum() can then relabel the
         * copy with outdesc's header fields without verifying it against
         * outdesc, which would be more expensive.
         */
        *(*op).resvalue = heap_copy_tuple_as_datum(&raw mut tmptup, indesc);
        resulthdr = DatumGetPointer(*(*op).resvalue) as HeapTupleHeader;
        heap_tuple_set_datum(resulthdr, outdesc, HeapTupleHeaderGetDatumLength(resulthdr));
    }

    DecrTupleDescRefCount(indesc);
    DecrTupleDescRefCount(outdesc);
}

/*
 * Evaluate "scalar op ANY/ALL (array)".
 *
 * Source array is in our result area, scalar arg is already evaluated into
 * fcinfo->args[0].
 *
 * The operator always yields boolean, and we combine the results across all
 * array elements using OR and AND (for ANY and ALL respectively).  Of course
 * we short-circuit as soon as the result is known.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalScalarArrayOp(state: *mut ExprState, op: *mut ExprEvalStep) {
    let fcinfo: FunctionCallInfo = (*op).d.scalararrayop.fcinfo_data;
    let useOr: bool = (*op).d.scalararrayop.useOr;
    let strictfunc: bool = (*(*op).d.scalararrayop.finfo).fn_strict;
    let arr: *mut ArrayType;
    let nitems: c_int;
    let mut result: Datum = 0 as Datum; /* uninitialized in the C */
    let mut resultnull: bool = false; /* uninitialized in the C */

    /*
     * If the array is NULL then we return NULL --- it's not very meaningful
     * to do anything else, even if the operator isn't strict.
     */
    if *(*op).resnull {
        return;
    }

    /* Else okay to fetch and detoast the array */
    /* PERF: DatumGetArrayTypeP() in 19.0; see saop_array_fast() */
    arr = saop_array_fast(*(*op).resvalue);

    /*
     * If the array is empty, we return either FALSE or TRUE per the useOr
     * flag.  This is correct even if the scalar is NULL; since we would
     * evaluate the operator zero times, it matters not whether it would want
     * to return NULL.
     */
    /* PERF: ArrayGetNItems() in 19.0; see saop_nitems_fast() */
    nitems = saop_nitems_fast(ARR_NDIM(arr), ARR_DIMS(arr));
    if nitems <= 0 {
        *(*op).resvalue = BoolGetDatum(!useOr);
        *(*op).resnull = false;
        return;
    }

    /*
     * If the scalar is NULL, and the function is strict, return NULL; no
     * point in iterating the loop.
     */
    if (*fcinfo_args(fcinfo).add(0)).isnull && strictfunc {
        *(*op).resnull = true;
        return;
    }

    /*
     * We arrange to look up info about the element type only once per series
     * of calls, assuming the element type doesn't change underneath us.
     */
    if (*op).d.scalararrayop.element_type != ARR_ELEMTYPE(arr) {
        get_typlenbyvalalign(
            ARR_ELEMTYPE(arr),
            &raw mut (*op).d.scalararrayop.typlen,
            &raw mut (*op).d.scalararrayop.typbyval,
            &raw mut (*op).d.scalararrayop.typalign,
        );
        (*op).d.scalararrayop.element_type = ARR_ELEMTYPE(arr);
    }

    ExecEvalArrayCompareInternal(
        fcinfo,
        arr,
        (*op).d.scalararrayop.typlen,
        (*op).d.scalararrayop.typbyval,
        (*op).d.scalararrayop.typalign,
        useOr,
        &raw mut result,
        &raw mut resultnull,
    );

    *(*op).resvalue = result;
    *(*op).resnull = resultnull;
}

/*
 * Shared helper for ExecEvalScalarArrayOp() and the NULL-LHS fallback for
 * non-strict ExecEvalHashedScalarArrayOp().
 *
 * Callers must handle the strict LHS-is-NULL; return NULL fast path prior to
 * calling this.
 */
#[inline(always)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn ExecEvalArrayCompareInternal(
    fcinfo: FunctionCallInfo,
    arr: *mut ArrayType,
    typlen: int16,
    typbyval: bool,
    typalign: c_char,
    useOr: bool,
    result: *mut Datum,
    resultnull: *mut bool,
) {
    let typalignby: uint8 = typalign_to_alignby(typalign);
    let nitems: c_int;
    let mut s: *mut c_char;
    let mut bitmap: *mut uint8;
    let mut bitmask: c_int;
    let strictfunc: bool = (*(*fcinfo).flinfo).fn_strict;
    /* PERF: not in 19.0; see saop_call() */
    let fn_oid: Oid = (*(*fcinfo).flinfo).fn_oid;
    let skernel: u8 = if strictfunc {
        SAOP_STRING_KERNEL_FOR(fn_oid)
    } else {
        SAOP_S_NONE
    };
    let kernel2: u8 = if strictfunc {
        EEO_KERNEL_OF(fn_oid, 1)
    } else {
        EEO_K_NONE
    };
    let mut left: SaopLeft = SaopLeft {
        state: SAOP_LEFT_UNKNOWN,
        data: null_mut(),
        len: 0,
    };

    /* PERF: ArrayGetNItems() in 19.0; see saop_nitems_fast() */
    nitems = saop_nitems_fast(ARR_NDIM(arr), ARR_DIMS(arr));

    /* Initialize result appropriately depending on useOr */
    *result = BoolGetDatum(!useOr);
    *resultnull = false;

    /* Loop over the array elements */
    s = ARR_DATA_PTR(arr) as *mut c_char;
    bitmap = ARR_NULLBITMAP(arr);
    bitmask = 1;

    let mut i: c_int = 0;
    while i < nitems {
        let elt: Datum;
        let thisresult: Datum;

        /* Get array element, checking for NULL */
        if !bitmap.is_null() && (*bitmap as c_int & bitmask) == 0 {
            (*fcinfo_args(fcinfo).add(1)).value = 0 as Datum;
            (*fcinfo_args(fcinfo).add(1)).isnull = true;
        } else {
            elt = fetch_att(s, typbyval, typlen as c_int);
            s = s.with_addr(att_addlength_pointer(s.addr(), typlen as c_int, s));
            s = s.with_addr(att_nominal_alignby(s.addr(), typalignby as usize));
            (*fcinfo_args(fcinfo).add(1)).value = elt;
            (*fcinfo_args(fcinfo).add(1)).isnull = false;
        }

        /* Call comparison function */
        if (*fcinfo_args(fcinfo).add(1)).isnull && strictfunc {
            (*fcinfo).isnull = true;
            thisresult = 0 as Datum;
        } else {
            (*fcinfo).isnull = false;
            /* PERF: a call through fn_addr in 19.0; see saop_call() */
            thisresult = saop_call(fcinfo, skernel, kernel2, &raw mut left);
        }

        /* Combine results per OR or AND semantics */
        if (*fcinfo).isnull {
            *resultnull = true;
        } else if useOr {
            if DatumGetBool(thisresult) {
                *result = BoolGetDatum(true);
                *resultnull = false;
                break; /* needn't look at any more elements */
            }
        } else {
            if !DatumGetBool(thisresult) {
                *result = BoolGetDatum(false);
                *resultnull = false;
                break; /* needn't look at any more elements */
            }
        }

        /* advance bitmap pointer if any */
        if !bitmap.is_null() {
            bitmask <<= 1;
            if bitmask == 0x100 {
                bitmap = bitmap.add(1);
                bitmask = 1;
            }
        }
        i += 1;
    }
}

/*
 * PERF: DatumGetArrayTypeP() (pg_detoast_datum()) without the call when the
 * array is not toasted, compressed or short-header: pg_detoast_datum()
 * returns such a datum unchanged and calls detoast_attr() for any other,
 * which is what is done here.
 */
#[inline(always)]
unsafe fn saop_array_fast(X: Datum) -> *mut ArrayType {
    let p: *mut varlena = DatumGetPointer(X) as *mut varlena;

    if VARATT_IS_EXTENDED(p) {
        detoast_attr(p) as *mut ArrayType
    } else {
        p as *mut ArrayType
    }
}

/*
 * PERF: ArrayGetNItems(ndim, dims) without the call for the arrays of zero
 * or one dimension whose size is in range: ArrayGetNItemsSafe() returns 0
 * for ndim <= 0 and, for one dimension of size 0 to MaxArraySize, that
 * size.  Anything else (more dimensions, a size out of range, which raises
 * an error) goes to ArrayGetNItems() as in 19.0.
 */
#[inline(always)]
unsafe fn saop_nitems_fast(ndim: c_int, dims: *const c_int) -> c_int {
    if ndim <= 0 {
        0
    } else if ndim == 1 && *dims >= 0 && (*dims as Size) <= MaxArraySize {
        *dims
    } else {
        ArrayGetNItems(ndim, dims)
    }
}

/*
 * PERF: the comparison of "scalar op ANY/ALL (array)" without fmgr.
 *
 * 19.0 calls the operator's function through fn_addr for each element.
 * When the function is strict (so both arguments are not NULL when it is
 * called) and is a built-in one with an EEO_KERNEL2 kernel (int4eq() and
 * the other integer and float comparisons; see EEO_KERNEL2), the kernel
 * computes its result, or gives up and the function is called.  When it is
 * bpchareq(), bpcharne(), texteq() or textne(), saop_string() computes the
 * result, or gives up and the function is called.  Built-in functions are
 * recognised by OID, as EEO_STEP_KERNEL does (fmgr_info() gives a built-in
 * OID the built-in function, without any fmgr hook), and are not counted by
 * track_functions.
 */
const SAOP_S_NONE: u8 = 0;
const SAOP_S_BPCHAREQ: u8 = 1;
const SAOP_S_BPCHARNE: u8 = 2;
const SAOP_S_TEXTEQ: u8 = 3;
const SAOP_S_TEXTNE: u8 = 4;

#[inline(always)]
fn SAOP_STRING_KERNEL_FOR(fn_oid: Oid) -> u8 {
    match fn_oid as i32 {
        F_BPCHAREQ => SAOP_S_BPCHAREQ,
        F_BPCHARNE => SAOP_S_BPCHARNE,
        F_TEXTEQ => SAOP_S_TEXTEQ,
        F_TEXTNE => SAOP_S_TEXTNE,
        _ => SAOP_S_NONE,
    }
}

/* PERF: what saop_string() knows of the scalar (left) argument */
const SAOP_LEFT_UNKNOWN: u8 = 0;
const SAOP_LEFT_FAST: u8 = 1;
const SAOP_LEFT_CALL: u8 = 2;

struct SaopLeft {
    state: u8,
    /* when state is SAOP_LEFT_FAST: the data and the length compared */
    data: *const c_char,
    len: c_int,
}

#[inline(always)]
unsafe fn saop_call(
    fcinfo: FunctionCallInfo,
    skernel: u8,
    kernel2: u8,
    left: *mut SaopLeft,
) -> Datum {
    if skernel != SAOP_S_NONE {
        if let Some(d) = saop_string(fcinfo, skernel, left) {
            return d;
        }
    } else if kernel2 != EEO_K_NONE {
        let args: *mut NullableDatum = fcinfo_args(fcinfo);

        if let Some(d) = EEO_KERNEL2(kernel2, (*args.add(0)).value, args.add(1)) {
            return d;
        }
    }
    (*(*fcinfo).flinfo).fn_addr.unwrap_unchecked()(fcinfo)
}

/*
 * PERF: bpchareq(), bpcharne(), texteq() and textne() (varchar.c,
 * varlena.c), for both arguments not NULL, as the strict function is called.
 * Each of them, when neither argument is compressed or external (so
 * fetching them detoasts nothing and cannot fail), first checks the
 * collation (check_collation_set(): an error if it is not valid), then
 * gets its locale with pg_newlocale_from_collation() (here through
 * saop_locale()); if the locale is deterministic, the result is whether
 * the two strings are bytewise equal
 * (texteq() compares the lengths from toast_raw_datum_size(), which for
 * such values are the data lengths plus VARHDRSZ, and then the bytes; the
 * bpchar functions compare the lengths and bytes without trailing spaces,
 * bcTruelen()); otherwise it is varstr_cmp(), and the function is called.
 * The same is done here for the scalar argument once per array (the
 * collation and the scalar do not change between elements), and the
 * collation and locale are looked up when the function would first look
 * them up, at the first element that is compared: an error is raised by
 * the same call at the same point.  None (the function is called) when an
 * argument is compressed or external, the collation is not valid (the
 * function raises the error), or the locale is not deterministic.
 */
/*
 * PERF: a one-entry cache in front of pg_newlocale_from_collation() for
 * saop_string(), as varlena.rs keeps for the string functions (the executor
 * cannot reach that one).  pg_newlocale_from_collation() returns, for a
 * given valid collation OID, the same pointer every time it returns at all:
 * default_locale (set once), &c_locale, or the locale of the CollationCache
 * entry, which lives in TopMemoryContext and is never removed or replaced
 * (pg_locale.c).  A call that raises an error stores nothing here, so it is
 * repeated next time as in 19.0.  Backends are single-threaded.
 */
static mut saop_locale_collid: Oid = InvalidOid;
static mut saop_locale_cached: pg_locale_t = null_mut();

#[inline(always)]
unsafe fn saop_locale(collid: Oid) -> pg_locale_t {
    if collid == saop_locale_collid && OidIsValid(collid) {
        return saop_locale_cached;
    }

    let locale: pg_locale_t = pg_newlocale_from_collation(collid);

    saop_locale_collid = collid;
    saop_locale_cached = locale;
    locale
}

#[inline(always)]
unsafe fn saop_string(fcinfo: FunctionCallInfo, skernel: u8, left: *mut SaopLeft) -> Option<Datum> {
    let args: *mut NullableDatum = fcinfo_args(fcinfo);
    let b: *mut varlena = DatumGetPointer((*args.add(1)).value) as *mut varlena;
    let bpchar: bool = skernel == SAOP_S_BPCHAREQ || skernel == SAOP_S_BPCHARNE;
    let blen: c_int;
    let equal: bool;

    if VARATT_IS_COMPRESSED(b) || VARATT_IS_EXTERNAL(b) {
        return None;
    }
    if (*left).state == SAOP_LEFT_UNKNOWN {
        let a: *mut varlena = DatumGetPointer((*args.add(0)).value) as *mut varlena;
        let collid: Oid = (*fcinfo).fncollation;

        if VARATT_IS_COMPRESSED(a)
            || VARATT_IS_EXTERNAL(a)
            || !OidIsValid(collid)
            || !(*saop_locale(collid)).deterministic
        {
            (*left).state = SAOP_LEFT_CALL;
        } else {
            (*left).state = SAOP_LEFT_FAST;
            (*left).data = VARDATA_ANY(a);
            (*left).len = VARSIZE_ANY_EXHDR(a) as c_int;
            if bpchar {
                (*left).len = bpchar_truelen_fast((*left).data, (*left).len);
            }
        }
    }
    if (*left).state != SAOP_LEFT_FAST {
        return None;
    }

    blen = if bpchar {
        bpchar_truelen_fast(VARDATA_ANY(b), VARSIZE_ANY_EXHDR(b) as c_int)
    } else {
        VARSIZE_ANY_EXHDR(b) as c_int
    };
    equal = blen == (*left).len
        && memeq_small(
            (*left).data as *const c_void,
            VARDATA_ANY(b) as *const c_void,
            blen as usize,
        );

    Some(BoolGetDatum(
        if skernel == SAOP_S_BPCHAREQ || skernel == SAOP_S_TEXTEQ {
            equal
        } else {
            !equal
        },
    ))
}

/*
 * Hash function for scalar array hash op elements.
 *
 * We use the element type's default hash opclass, and the column collation
 * if the type is collation-sensitive.
 */
unsafe fn saop_element_hash(tb: *mut saophash_hash, key: Datum) -> uint32 {
    let elements_tab: *mut ScalarArrayOpExprHashTable =
        (*tb).private_data as *mut ScalarArrayOpExprHashTable;
    let fcinfo: FunctionCallInfo = &raw mut (*elements_tab).hash_fcinfo_data;
    let hash: Datum;

    (*fcinfo_args(fcinfo).add(0)).value = key;
    (*fcinfo_args(fcinfo).add(0)).isnull = false;

    hash = (*elements_tab).hash_finfo.fn_addr.unwrap_unchecked()(fcinfo);

    DatumGetUInt32(hash)
}

/*
 * Matching function for scalar array hash op elements, to be used in hashtable
 * lookups.
 */
unsafe fn saop_hash_element_match(tb: *mut saophash_hash, key1: Datum, key2: Datum) -> bool {
    let result: Datum;

    let elements_tab: *mut ScalarArrayOpExprHashTable =
        (*tb).private_data as *mut ScalarArrayOpExprHashTable;
    let fcinfo: FunctionCallInfo = (*(*elements_tab).op).d.hashedscalararrayop.fcinfo_data;

    (*fcinfo_args(fcinfo).add(0)).value = key1;
    (*fcinfo_args(fcinfo).add(0)).isnull = false;
    (*fcinfo_args(fcinfo).add(1)).value = key2;
    (*fcinfo_args(fcinfo).add(1)).isnull = false;

    result = (*(*(*elements_tab).op).d.hashedscalararrayop.finfo)
        .fn_addr
        .unwrap_unchecked()(fcinfo);

    DatumGetBool(result)
}

/*
 * Evaluate "scalar op ANY (const array)".
 *
 * Similar to ExecEvalScalarArrayOp, but optimized for faster repeat lookups
 * by building a hashtable on the first lookup.  This hashtable will be reused
 * by subsequent lookups.  Unlike ExecEvalScalarArrayOp, this version only
 * supports OR semantics.
 *
 * Source array is in our result area, scalar arg is already evaluated into
 * fcinfo->args[0].
 *
 * The operator always yields boolean.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalHashedScalarArrayOp(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    /* the bindings' opaque struct ScalarArrayOpExprHashTable, defined in this file */
    let mut elements_tab: *mut ScalarArrayOpExprHashTable = (*op)
        .d
        .hashedscalararrayop
        .elements_tab
        .cast::<ScalarArrayOpExprHashTable>();
    let fcinfo: FunctionCallInfo = (*op).d.hashedscalararrayop.fcinfo_data;
    let inclause: bool = (*op).d.hashedscalararrayop.inclause;
    let strictfunc: bool = (*(*op).d.hashedscalararrayop.finfo).fn_strict;
    let scalar: Datum = (*fcinfo_args(fcinfo).add(0)).value;
    let scalar_isnull: bool = (*fcinfo_args(fcinfo).add(0)).isnull;
    let mut result: Datum = 0 as Datum; /* uninitialized in the C */
    let mut resultnull: bool = false; /* uninitialized in the C */
    let mut hashfound: bool = false; /* uninitialized in the C */

    /* We don't setup a hashed scalar array op if the array const is null. */
    Assert!(!*(*op).resnull);

    /*
     * If the scalar is NULL, and the function is strict, return NULL; no
     * point in executing the search.
     */
    if scalar_isnull && strictfunc {
        *(*op).resnull = true;
        return;
    }

    /* Build the hash table on first evaluation */
    if elements_tab.is_null() {
        let saop: *mut ScalarArrayOpExpr;
        let mut typlen: int16 = 0; /* uninitialized in the C */
        let mut typbyval: bool = false; /* uninitialized in the C */
        let mut typalign: c_char = 0; /* uninitialized in the C */
        let typalignby: uint8;
        let nitems: c_int;
        let mut has_nulls: bool = false;
        let mut s: *mut c_char;
        let mut bitmap: *mut uint8;
        let mut bitmask: c_int;
        let oldcontext: MemoryContext;
        let arr: *mut ArrayType;

        saop = (*op).d.hashedscalararrayop.saop;

        arr = DatumGetArrayTypeP(*(*op).resvalue);
        nitems = ArrayGetNItems(ARR_NDIM(arr), ARR_DIMS(arr));

        get_typlenbyvalalign(
            ARR_ELEMTYPE(arr),
            &raw mut typlen,
            &raw mut typbyval,
            &raw mut typalign,
        );
        typalignby = typalign_to_alignby(typalign);

        oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);

        elements_tab = palloc0(
            offset_of!(ScalarArrayOpExprHashTable, hash_fcinfo_data) + SizeForFunctionCallInfo(1),
        ) as *mut ScalarArrayOpExprHashTable;
        (*op).d.hashedscalararrayop.elements_tab = elements_tab.cast();
        (*elements_tab).op = op;

        fmgr_info((*saop).hashfuncid, &raw mut (*elements_tab).hash_finfo);
        fmgr_info_set_expr(saop as *mut Node, &raw mut (*elements_tab).hash_finfo);

        InitFunctionCallInfoData(
            &raw mut (*elements_tab).hash_fcinfo_data,
            &raw mut (*elements_tab).hash_finfo,
            1,
            (*saop).inputcollid,
            null_mut(),
            null_mut(),
        );

        /*
         * Create the hash table sizing it according to the number of elements
         * in the array.  This does assume that the array has no duplicates.
         * If the array happens to contain many duplicate values then it'll
         * just mean that we sized the table a bit on the large side.
         */
        (*elements_tab).hashtab = saophash_create(
            CurrentMemoryContext,
            nitems as uint32,
            elements_tab as *mut c_void,
        );

        MemoryContextSwitchTo(oldcontext);

        s = ARR_DATA_PTR(arr) as *mut c_char;
        bitmap = ARR_NULLBITMAP(arr);
        bitmask = 1;
        let mut i: c_int = 0;
        while i < nitems {
            /* Get array element, checking for NULL. */
            if !bitmap.is_null() && (*bitmap as c_int & bitmask) == 0 {
                has_nulls = true;
            } else {
                let element: Datum;

                element = fetch_att(s, typbyval, typlen as c_int);
                s = s.with_addr(att_addlength_pointer(s.addr(), typlen as c_int, s));
                s = s.with_addr(att_nominal_alignby(s.addr(), typalignby as usize));

                saophash_insert((*elements_tab).hashtab, element, &raw mut hashfound);
            }

            /* Advance bitmap pointer if any. */
            if !bitmap.is_null() {
                bitmask <<= 1;
                if bitmask == 0x100 {
                    bitmap = bitmap.add(1);
                    bitmask = 1;
                }
            }
            i += 1;
        }

        /*
         * Remember if we had any nulls so that we know if we need to execute
         * non-strict functions with a null lhs value if no match is found.
         */
        (*op).d.hashedscalararrayop.has_nulls = has_nulls;

        /*
         * When we have a non-strict equality function, check and cache the
         * result from looking up a NULL.  Non-strict functions are free to
         * treat a NULL as equal to any other value, e.g. a 0 or an empty
         * string.  Here we perform a linear search over the array and cache
         * the outcome so that we can use that result any time we receive a
         * NULL.
         */
        if !strictfunc {
            let mut null_lhs_result: bool;

            (*fcinfo_args(fcinfo).add(0)).value = 0 as Datum;
            (*fcinfo_args(fcinfo).add(0)).isnull = true;

            ExecEvalArrayCompareInternal(
                fcinfo,
                arr,
                typlen,
                typbyval,
                typalign,
                true,
                &raw mut result,
                &raw mut resultnull,
            );

            null_lhs_result = DatumGetBool(result);

            /* invert non-NULL results for NOT IN */
            if !resultnull && !inclause {
                null_lhs_result = !null_lhs_result;
            }

            (*op).d.hashedscalararrayop.null_lhs_isnull = resultnull;
            (*op).d.hashedscalararrayop.null_lhs_result = null_lhs_result;
        }
    }

    /*
     * When looking up an SQL NULL value with non-strict functions, we defer
     * to the value we cached when building the hash table.
     */
    if scalar_isnull {
        Assert!(!strictfunc);

        *(*op).resnull = (*op).d.hashedscalararrayop.null_lhs_isnull;
        *(*op).resvalue = BoolGetDatum((*op).d.hashedscalararrayop.null_lhs_result);
        return;
    }

    /* Check the hash to see if we have a match. */
    hashfound = !saophash_lookup((*elements_tab).hashtab, scalar).is_null();

    /* the result depends on if the clause is an IN or NOT IN clause */
    if inclause {
        result = BoolGetDatum(hashfound); /* IN */
    } else {
        result = BoolGetDatum(!hashfound); /* NOT IN */
    }

    resultnull = false;

    /*
     * If we didn't find a match in the array, we still might need to handle
     * the possibility of null values.  We didn't put any NULLs into the
     * hashtable, but instead marked if we found any when building the table
     * in has_nulls.
     */
    if !hashfound && (*op).d.hashedscalararrayop.has_nulls {
        if strictfunc {
            /*
             * We have nulls in the array so a non-null lhs and no match must
             * yield NULL.
             */
            result = 0 as Datum;
            resultnull = true;
        } else {
            /*
             * Execute function will null rhs just once.
             *
             * The hash lookup path will have scribbled on the lhs argument so
             * we need to set it up also (even though we entered this function
             * with it already set).
             */
            (*fcinfo_args(fcinfo).add(0)).value = scalar;
            (*fcinfo_args(fcinfo).add(0)).isnull = scalar_isnull;
            (*fcinfo_args(fcinfo).add(1)).value = 0 as Datum;
            (*fcinfo_args(fcinfo).add(1)).isnull = true;

            result = (*(*op).d.hashedscalararrayop.finfo)
                .fn_addr
                .unwrap_unchecked()(fcinfo);
            resultnull = (*fcinfo).isnull;

            /*
             * Reverse the result for NOT IN clauses since the above function
             * is the equality function and we need not-equals.
             */
            if !inclause {
                result = BoolGetDatum(!DatumGetBool(result));
            }
        }
    }

    *(*op).resvalue = result;
    *(*op).resnull = resultnull;
}

/*
 * Evaluate a NOT NULL domain constraint.
 */
/*
 * Port note: #[inline(never)] keeps this function out of ExecInterpExpr, as
 * clang keeps it out of the C's.  Inlined there, its errmsg() call, whose
 * variadic argument is passed on the stack on arm64 macOS, gives
 * ExecInterpExpr an outgoing-argument slot, and with it a frame of 192
 * bytes instead of the C's 176, which changes the recursion depth reached
 * by infinite_recurse() in the wire-level replay.  See the port note at
 * ExecEvalFuncExprFusage.
 */
#[unsafe(no_mangle)]
#[inline(never)] /* see the port note above */
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalConstraintNotNull(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalConstraintNotNull);
    if *(*op).resnull {
        errsave!(
            (*op).d.domaincheck.escontext as *mut Node,
            errcode(ERRCODE_NOT_NULL_VIOLATION),
            errmsg!(
                "domain %s does not allow null values",
                format_type_be((*op).d.domaincheck.resulttype)
            ),
            errdatatype((*op).d.domaincheck.resulttype)
        );
    }
}

/*
 * Evaluate a CHECK domain constraint.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalConstraintCheck(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalConstraintCheck);
    if !*(*op).d.domaincheck.checknull && !DatumGetBool(*(*op).d.domaincheck.checkvalue) {
        errsave!(
            (*op).d.domaincheck.escontext as *mut Node,
            errcode(ERRCODE_CHECK_VIOLATION),
            errmsg!(
                "value for domain %s violates check constraint \"%s\"",
                format_type_be((*op).d.domaincheck.resulttype),
                (*op).d.domaincheck.constraintname
            ),
            errdomainconstraint(
                (*op).d.domaincheck.resulttype,
                (*op).d.domaincheck.constraintname
            )
        );
    }
}

/*
 * Evaluate the various forms of XmlExpr.
 *
 * Arguments have been evaluated into named_argvalue/named_argnull
 * and/or argvalue/argnull arrays.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalXmlExpr(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalXmlExpr);
    let xexpr: *mut XmlExpr = (*op).d.xmlexpr.xexpr;
    let mut value: Datum;

    *(*op).resnull = true; /* until we get a result */
    *(*op).resvalue = 0 as Datum;

    match (*xexpr).op {
        IS_XMLCONCAT => {
            let argvalue: *mut Datum = (*op).d.xmlexpr.argvalue;
            let argnull: *mut bool = (*op).d.xmlexpr.argnull;
            let mut values: *mut List = NIL;

            let mut i: c_int = 0;
            while i < list_length((*xexpr).args) {
                if !*argnull.offset(i as isize) {
                    values = lappend(values, DatumGetPointer(*argvalue.offset(i as isize)));
                }
                i += 1;
            }

            if values != NIL {
                *(*op).resvalue = PointerGetDatum(xmlconcat(values));
                *(*op).resnull = false;
            }
        }

        IS_XMLFOREST => {
            let argvalue: *mut Datum = (*op).d.xmlexpr.named_argvalue;
            let argnull: *mut bool = (*op).d.xmlexpr.named_argnull;
            let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
            let mut lc: *mut ListCell;
            let mut lc2: *mut ListCell;
            let mut i: c_int;

            initStringInfo(buf.as_mut_ptr());

            i = 0;
            forboth!(lc, (*xexpr).named_args, lc2, (*xexpr).arg_names, {
                let e: *mut Expr = *lfirst(lc) as *mut Expr;
                let argname: *mut c_char = strVal(*lfirst(lc2));

                if !*argnull.offset(i as isize) {
                    value = *argvalue.offset(i as isize);
                    appendStringInfo!(
                        buf.as_mut_ptr(),
                        "<%s>%s</%s>",
                        argname,
                        map_sql_value_to_xml_value(value, exprType(e as *mut Node), true),
                        argname
                    );
                    *(*op).resnull = false;
                }
                i += 1;
            });

            if !*(*op).resnull {
                let result: *mut text;

                result = cstring_to_text_with_len((*buf.as_ptr()).data, (*buf.as_ptr()).len);
                *(*op).resvalue = PointerGetDatum(result);
            }

            pfree((*buf.as_ptr()).data.cast::<c_void>());
        }

        IS_XMLELEMENT => {
            *(*op).resvalue = PointerGetDatum(xmlelement(
                xexpr,
                (*op).d.xmlexpr.named_argvalue,
                (*op).d.xmlexpr.named_argnull,
                (*op).d.xmlexpr.argvalue,
                (*op).d.xmlexpr.argnull,
            ));
            *(*op).resnull = false;
        }

        IS_XMLPARSE => {
            let argvalue: *mut Datum = (*op).d.xmlexpr.argvalue;
            let argnull: *mut bool = (*op).d.xmlexpr.argnull;
            let data: *mut text;
            let preserve_whitespace: bool;

            /* arguments are known to be text, bool */
            Assert!(list_length((*xexpr).args) == 2);

            if *argnull.add(0) {
                return;
            }
            value = *argvalue.add(0);
            data = DatumGetTextPP(value);

            if *argnull.add(1) {
                /* probably can't happen */
                return;
            }
            value = *argvalue.add(1);
            preserve_whitespace = DatumGetBool(value);

            *(*op).resvalue = PointerGetDatum(xmlparse(
                data,
                (*xexpr).xmloption,
                preserve_whitespace,
                null_mut(),
            ));
            *(*op).resnull = false;
        }

        IS_XMLPI => {
            let arg: *mut text;
            let isnull: bool;

            /* optional argument is known to be text */
            Assert!(list_length((*xexpr).args) <= 1);

            if !(*xexpr).args.is_null() {
                isnull = *(*op).d.xmlexpr.argnull.add(0);
                if isnull {
                    arg = null_mut();
                } else {
                    arg = DatumGetTextPP(*(*op).d.xmlexpr.argvalue.add(0));
                }
            } else {
                arg = null_mut();
                isnull = false;
            }

            *(*op).resvalue = PointerGetDatum(xmlpi((*xexpr).name, arg, isnull, (*op).resnull));
        }

        IS_XMLROOT => {
            let argvalue: *mut Datum = (*op).d.xmlexpr.argvalue;
            let argnull: *mut bool = (*op).d.xmlexpr.argnull;
            let data: *mut xmltype;
            let version: *mut text;
            let standalone: c_int;

            /* arguments are known to be xml, text, int */
            Assert!(list_length((*xexpr).args) == 3);

            if *argnull.add(0) {
                return;
            }
            data = DatumGetXmlP(*argvalue.add(0));

            if *argnull.add(1) {
                version = null_mut();
            } else {
                version = DatumGetTextPP(*argvalue.add(1));
            }

            Assert!(!*argnull.add(2)); /* always present */
            standalone = DatumGetInt32(*argvalue.add(2));

            *(*op).resvalue = PointerGetDatum(xmlroot(data, version, standalone));
            *(*op).resnull = false;
        }

        IS_XMLSERIALIZE => {
            let argvalue: *mut Datum = (*op).d.xmlexpr.argvalue;
            let argnull: *mut bool = (*op).d.xmlexpr.argnull;

            /* argument type is known to be xml */
            Assert!(list_length((*xexpr).args) == 1);

            if *argnull.add(0) {
                return;
            }
            value = *argvalue.add(0);

            *(*op).resvalue = PointerGetDatum(xmltotext_with_options(
                DatumGetXmlP(value),
                (*xexpr).xmloption,
                (*xexpr).indent,
            ));
            *(*op).resnull = false;
        }

        IS_DOCUMENT => {
            let argvalue: *mut Datum = (*op).d.xmlexpr.argvalue;
            let argnull: *mut bool = (*op).d.xmlexpr.argnull;

            /* optional argument is known to be xml */
            Assert!(list_length((*xexpr).args) == 1);

            if *argnull.add(0) {
                return;
            }
            value = *argvalue.add(0);

            *(*op).resvalue = BoolGetDatum(xml_is_document(DatumGetXmlP(value)));
            *(*op).resnull = false;
        }

        _ => {
            elog!(ERROR, "unrecognized XML operation");
        }
    }
}

/*
 * Evaluate a JSON constructor expression.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalJsonConstructor(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(ExecEvalJsonConstructor);
    let res: Datum;
    let jcstate: *mut JsonConstructorExprState = (*op).d.json_constructor.jcstate;
    let ctor: *mut JsonConstructorExpr = (*jcstate).constructor;
    let is_jsonb: bool = (*(*(*ctor).returning).format).format_type == JS_FORMAT_JSONB;
    let mut isnull: bool = false;

    if (*ctor).type_ == JSCTOR_JSON_ARRAY {
        res = (if is_jsonb {
            jsonb_build_array_worker
        } else {
            json_build_array_worker
        })(
            (*jcstate).nargs,
            (*jcstate).arg_values,
            (*jcstate).arg_nulls,
            (*jcstate).arg_types,
            (*(*jcstate).constructor).absent_on_null,
        );
    } else if (*ctor).type_ == JSCTOR_JSON_OBJECT {
        res = (if is_jsonb {
            jsonb_build_object_worker
        } else {
            json_build_object_worker
        })(
            (*jcstate).nargs,
            (*jcstate).arg_values,
            (*jcstate).arg_nulls,
            (*jcstate).arg_types,
            (*(*jcstate).constructor).absent_on_null,
            (*(*jcstate).constructor).unique,
        );
    } else if (*ctor).type_ == JSCTOR_JSON_SCALAR {
        if *(*jcstate).arg_nulls.add(0) {
            res = 0 as Datum;
            isnull = true;
        } else {
            let value: Datum = *(*jcstate).arg_values.add(0);
            let outfuncid: Oid = (*(*jcstate).arg_type_cache.add(0)).outfuncid;
            let category: JsonTypeCategory =
                (*(*jcstate).arg_type_cache.add(0)).category as JsonTypeCategory;

            if is_jsonb {
                res = datum_to_jsonb(value, category, outfuncid);
            } else {
                res = datum_to_json(value, category, outfuncid);
            }
        }
    } else if (*ctor).type_ == JSCTOR_JSON_PARSE {
        if *(*jcstate).arg_nulls.add(0) {
            res = 0 as Datum;
            isnull = true;
        } else {
            let value: Datum = *(*jcstate).arg_values.add(0);
            let js: *mut text = DatumGetTextP(value);

            if is_jsonb {
                res = jsonb_from_text(js, true);
            } else {
                let _ = json_validate(js, true, true);
                res = value;
            }
        }
    } else {
        elog!(
            ERROR,
            "invalid JsonConstructorExpr type %d",
            (*ctor).type_ as c_int
        );
    }

    *(*op).resvalue = res;
    *(*op).resnull = isnull;
}

/*
 * Evaluate a IS JSON predicate.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalJsonIsPredicate(state: *mut ExprState, op: *mut ExprEvalStep) {
    let pred: *mut JsonIsPredicate = (*op).d.is_json.pred;
    let js: Datum = *(*op).resvalue;
    let exprtype: Oid = (*pred).exprBaseType;
    let mut res: bool;

    if *(*op).resnull {
        *(*op).resvalue = BoolGetDatum(false);
        return;
    }

    if exprtype == TEXTOID as Oid || exprtype == JSONOID as Oid {
        let json: *mut text = DatumGetTextP(js);

        if (*pred).item_type == JS_TYPE_ANY {
            res = true;
        } else {
            match json_get_first_token(json, false) {
                JSON_TOKEN_OBJECT_START => {
                    res = (*pred).item_type == JS_TYPE_OBJECT;
                }
                JSON_TOKEN_ARRAY_START => {
                    res = (*pred).item_type == JS_TYPE_ARRAY;
                }
                JSON_TOKEN_STRING | JSON_TOKEN_NUMBER | JSON_TOKEN_TRUE | JSON_TOKEN_FALSE
                | JSON_TOKEN_NULL => {
                    res = (*pred).item_type == JS_TYPE_SCALAR;
                }
                _ => {
                    res = false;
                }
            }
        }

        /*
         * Do full parsing pass only for uniqueness check or for JSON text
         * validation.
         */
        if res && ((*pred).unique_keys || exprtype == TEXTOID as Oid) {
            res = json_validate(json, (*pred).unique_keys, false);
        }
    } else if exprtype == JSONBOID as Oid {
        if (*pred).item_type == JS_TYPE_ANY {
            res = true;
        } else {
            let jb: *mut Jsonb = DatumGetJsonbP(js);

            match (*pred).item_type {
                JS_TYPE_OBJECT => {
                    res = JB_ROOT_IS_OBJECT(jb);
                }
                JS_TYPE_ARRAY => {
                    res = JB_ROOT_IS_ARRAY(jb) && !JB_ROOT_IS_SCALAR(jb);
                }
                JS_TYPE_SCALAR => {
                    res = JB_ROOT_IS_ARRAY(jb) && JB_ROOT_IS_SCALAR(jb);
                }
                _ => {
                    res = false;
                }
            }
        }

        /* Key uniqueness check is redundant for jsonb */
    } else {
        res = false;
    }

    *(*op).resvalue = BoolGetDatum(res);
}

/*
 * Evaluate a jsonpath against a document, whose values (if not NULL) have been
 * saved in op->d.jsonexpr.jsestate.
 *
 * This step is reached even if the document or the jsonpath is NULL, so that
 * JsonExprState.error and JsonExprState.empty are reset for every row before
 * the ON ERROR / ON EMPTY steps look at them.  In that case, the result is
 * NULL and jsonpath evaluation is skipped, as are the ON ERROR / ON EMPTY
 * steps; the NULL is still passed through the coercion steps, if any, so that
 * the constraints of a RETURNING domain type are checked.
 *
 * If an error occurs during JsonPath* evaluation or when coercing its result
 * to the RETURNING type, JsonExprState.error is set to true, provided the
 * ON ERROR behavior is not ERROR.  Similarly, if JsonPath{Query|Value}() found
 * no matching items, JsonExprState.empty is set to true, provided the ON EMPTY
 * behavior is not ERROR.  That is to signal to the subsequent steps that check
 * those flags to return the ON ERROR / ON EMPTY expression.
 *
 * Return value is the step address to be performed next.  It will be one of
 * jump_error, jump_empty, jump_eval_coercion, or jump_end, all given in
 * op->d.jsonexpr.jsestate.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalJsonExprPath(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) -> c_int {
    pg_func!(ExecEvalJsonExprPath);
    let jsestate: *mut JsonExprState = (*op).d.jsonexpr.jsestate;
    let jsexpr: *mut JsonExpr = (*jsestate).jsexpr;
    let item: Datum;
    let path: *mut JsonPath;
    let throw_error: bool = (*(*jsexpr).on_error).btype == JSON_BEHAVIOR_ERROR;
    let mut error: bool = false;
    let mut empty: bool = false;
    let jump_eval_coercion: c_int = (*jsestate).jump_eval_coercion;
    let mut val_string: *mut c_char = null_mut();

    /* Set error/empty to false. */
    memset(
        (&raw mut (*jsestate).error).cast::<c_void>(),
        0,
        size_of::<NullableDatum>(),
    );
    memset(
        (&raw mut (*jsestate).empty).cast::<c_void>(),
        0,
        size_of::<NullableDatum>(),
    );

    /* Also reset ErrorSaveContext contents for the next row. */
    if (*jsestate).escontext.details_wanted {
        (*jsestate).escontext.error_data = null_mut();
        (*jsestate).escontext.details_wanted = false;
    }
    (*jsestate).escontext.error_occurred = false;

    /*
     * Return NULL if formatted_expr or pathspec is NULL, skipping the ON
     * ERROR and ON EMPTY steps.  If the RETURNING type is a domain with
     * constraints, the NULL must still be coerced to it so that the
     * constraints are checked.
     */
    if (*jsestate).formatted_expr.isnull || (*jsestate).pathspec.isnull {
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;

        if jump_eval_coercion >= 0 {
            return jump_eval_coercion;
        } else {
            return (*jsestate).jump_end;
        }
    }

    item = (*jsestate).formatted_expr.value;
    path = DatumGetJsonPathP((*jsestate).pathspec.value);

    match (*jsexpr).op {
        JSON_EXISTS_OP => {
            let exists: bool = JsonPathExists(
                item,
                path,
                if !throw_error {
                    &raw mut error
                } else {
                    null_mut()
                },
                (*jsestate).args,
            );

            if !error {
                *(*op).resnull = false;
                *(*op).resvalue = BoolGetDatum(exists);
            }
        }

        JSON_QUERY_OP => {
            *(*op).resvalue = JsonPathQuery(
                item,
                path,
                (*jsexpr).wrapper,
                &raw mut empty,
                if !throw_error {
                    &raw mut error
                } else {
                    null_mut()
                },
                (*jsestate).args,
                (*jsexpr).column_name,
            );

            *(*op).resnull = DatumGetPointer(*(*op).resvalue).is_null();
        }

        JSON_VALUE_OP => {
            let jbv: *mut JsonbValue = JsonPathValue(
                item,
                path,
                &raw mut empty,
                if !throw_error {
                    &raw mut error
                } else {
                    null_mut()
                },
                (*jsestate).args,
                (*jsexpr).column_name,
            );

            if jbv.is_null() {
                /* Will be coerced with json_populate_type(), if needed. */
                *(*op).resvalue = 0 as Datum;
                *(*op).resnull = true;
            } else if !error && !empty {
                if (*(*jsexpr).returning).typid == JSONOID as Oid
                    || (*(*jsexpr).returning).typid == JSONBOID as Oid
                {
                    val_string = DatumGetCString(DirectFunctionCall1(
                        jsonb_out,
                        JsonbPGetDatum(JsonbValueToJsonb(jbv)),
                    ));
                    *(*op).resnull = false;
                } else if (*jsexpr).use_json_coercion {
                    *(*op).resvalue = JsonbPGetDatum(JsonbValueToJsonb(jbv));
                    *(*op).resnull = false;
                } else {
                    /* ExecGetJsonValueItemString() sets *op->resnull. */
                    val_string = ExecGetJsonValueItemString(jbv, (*op).resnull);

                    /*
                     * Simply convert to the default RETURNING type (text)
                     * if no coercion needed.
                     */
                    if !(*jsexpr).use_io_coercion {
                        *(*op).resvalue = DirectFunctionCall1(textin, CStringGetDatum(val_string));
                    }
                }
            }
        }

        /* JSON_TABLE_OP can't happen here */
        _ => {
            elog!(
                ERROR,
                "unrecognized SQL/JSON expression op %d",
                (*jsexpr).op as c_int
            );
            /* return false; (not reached: elog(ERROR) does not return) */
        }
    }

    /*
     * Coerce the result value to the RETURNING type by calling its input
     * function.
     */
    if !*(*op).resnull && (*jsexpr).use_io_coercion {
        let fcinfo: FunctionCallInfo;

        Assert!(jump_eval_coercion == -1);
        fcinfo = (*jsestate).input_fcinfo;
        Assert!(!fcinfo.is_null());
        Assert!(!val_string.is_null());
        (*fcinfo_args(fcinfo).add(0)).value = PointerGetDatum(val_string);
        (*fcinfo_args(fcinfo).add(0)).isnull = *(*op).resnull;

        /*
         * Second and third arguments are already set up in
         * ExecInitJsonExpr().
         */

        (*fcinfo).isnull = false;
        *(*op).resvalue = FunctionCallInvoke(fcinfo);
        if SOFT_ERROR_OCCURRED(&raw const (*jsestate).escontext) {
            error = true;
        }
    }

    /*
     * When setting up the ErrorSaveContext (if needed) for capturing the
     * errors that occur when coercing the JsonBehavior expression, set
     * details_wanted to be able to show the actual error message as the
     * DETAIL of the error message that tells that it is the JsonBehavior
     * expression that caused the error; see ExecEvalJsonCoercionFinish().
     */

    /* Handle ON EMPTY. */
    if empty {
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;
        if !(*jsexpr).on_empty.is_null() {
            if (*(*jsexpr).on_empty).btype != JSON_BEHAVIOR_ERROR {
                (*jsestate).empty.value = BoolGetDatum(true);
                /* Set up to catch coercion errors of the ON EMPTY value. */
                (*jsestate).escontext.error_occurred = false;
                (*jsestate).escontext.details_wanted = true;
                /* Jump to end if the ON EMPTY behavior is to return NULL */
                return if (*jsestate).jump_empty >= 0 {
                    (*jsestate).jump_empty
                } else {
                    (*jsestate).jump_end
                };
            }
        } else if (*(*jsexpr).on_error).btype != JSON_BEHAVIOR_ERROR {
            (*jsestate).error.value = BoolGetDatum(true);
            /* Set up to catch coercion errors of the ON ERROR value. */
            (*jsestate).escontext.error_occurred = false;
            (*jsestate).escontext.details_wanted = true;
            Assert!(!throw_error);
            /* Jump to end if the ON ERROR behavior is to return NULL */
            return if (*jsestate).jump_error >= 0 {
                (*jsestate).jump_error
            } else {
                (*jsestate).jump_end
            };
        }

        if !(*jsexpr).column_name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_NO_SQL_JSON_ITEM),
                errmsg!(
                    "no SQL/JSON item found for specified path of column \"%s\"",
                    (*jsexpr).column_name
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_NO_SQL_JSON_ITEM),
                errmsg!("no SQL/JSON item found for specified path")
            );
        }
    }

    /*
     * ON ERROR. Wouldn't get here if the behavior is ERROR, because they
     * would have already been thrown.
     */
    if error {
        Assert!(!throw_error);
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;
        (*jsestate).error.value = BoolGetDatum(true);
        /* Set up to catch coercion errors of the ON ERROR value. */
        (*jsestate).escontext.error_occurred = false;
        (*jsestate).escontext.details_wanted = true;
        /* Jump to end if the ON ERROR behavior is to return NULL */
        return if (*jsestate).jump_error >= 0 {
            (*jsestate).jump_error
        } else {
            (*jsestate).jump_end
        };
    }

    if jump_eval_coercion >= 0 {
        jump_eval_coercion
    } else {
        (*jsestate).jump_end
    }
}

/*
 * Convert the given JsonbValue to its C string representation
 *
 * *resnull is set if the JsonbValue is a jbvNull.
 */
unsafe fn ExecGetJsonValueItemString(item: *mut JsonbValue, resnull: *mut bool) -> *mut c_char {
    pg_func!(ExecGetJsonValueItemString);
    *resnull = false;

    /* get coercion state reference and datum of the corresponding SQL type */
    match (*item).type_ {
        jbvNull => {
            *resnull = true;
            null_mut()
        }

        jbvString => {
            let str: *mut c_char =
                palloc((*item).val.string.len.wrapping_add(1) as Size) as *mut c_char;

            memcpy(
                str.cast::<c_void>(),
                (*item).val.string.val.cast::<c_void>(),
                (*item).val.string.len as Size,
            );
            *str.offset((*item).val.string.len as isize) = b'\0' as c_char;
            str
        }

        jbvNumeric => DatumGetCString(DirectFunctionCall1(
            numeric_out,
            NumericGetDatum((*item).val.numeric),
        )),

        jbvBool => DatumGetCString(DirectFunctionCall1(
            boolout,
            BoolGetDatum((*item).val.boolean),
        )),

        jbvDatetime => {
            match (*item).val.datetime.typid {
                t if t == DATEOID as Oid => {
                    DatumGetCString(DirectFunctionCall1(date_out, (*item).val.datetime.value))
                }
                t if t == TIMEOID as Oid => {
                    DatumGetCString(DirectFunctionCall1(time_out, (*item).val.datetime.value))
                }
                t if t == TIMETZOID as Oid => {
                    DatumGetCString(DirectFunctionCall1(timetz_out, (*item).val.datetime.value))
                }
                t if t == TIMESTAMPOID as Oid => DatumGetCString(DirectFunctionCall1(
                    timestamp_out,
                    (*item).val.datetime.value,
                )),
                t if t == TIMESTAMPTZOID as Oid => DatumGetCString(DirectFunctionCall1(
                    timestamptz_out,
                    (*item).val.datetime.value,
                )),
                _ => {
                    elog!(
                        ERROR,
                        "unexpected jsonb datetime type oid %u",
                        (*item).val.datetime.typid
                    );
                }
            }
            /* break; (not reached: every case returns or raises an error) */
        }

        jbvArray | jbvObject | jbvBinary => DatumGetCString(DirectFunctionCall1(
            jsonb_out,
            JsonbPGetDatum(JsonbValueToJsonb(item)),
        )),

        _ => {
            elog!(
                ERROR,
                "unexpected jsonb value type %d",
                (*item).type_ as c_int
            );
        }
    }

    /*
     * Assert(false);
     * *resnull = true;
     * return NULL;
     *
     * (not reached: every case of the switch returns or raises an error)
     */
}

/*
 * Coerce a jsonb value produced by ExecEvalJsonExprPath() or an ON ERROR /
 * ON EMPTY behavior expression to the target type.
 *
 * Any soft errors that occur here will be checked by
 * EEOP_JSONEXPR_COERCION_FINISH that will run after this.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalJsonCoercion(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let escontext: *mut ErrorSaveContext = (*op).d.jsonexpr_coercion.escontext;

    /*
     * If an error was saved while evaluating the ON ERROR or ON EMPTY DEFAULT
     * expression whose result we are to coerce, that result is going to be
     * discarded when the following COERCION_FINISH step throws the error.
     * Don't coerce it; doing so might throw a hard error or overwrite the
     * saved error.
     */
    if SOFT_ERROR_OCCURRED(escontext) {
        *(*op).resnull = true;
        *(*op).resvalue = 0 as Datum;
        return;
    }

    /*
     * Prepare to call json_populate_type() to coerce the boolean result of
     * JSON_EXISTS_OP to the target type.  If the target type is integer or a
     * domain over integer, call the boolean-to-integer cast function instead,
     * because the integer's input function (which is what
     * json_populate_type() calls to coerce to scalar target types) doesn't
     * accept boolean literals as valid input.  We only have a special case
     * for integer and domains thereof as it seems common to use those types
     * for EXISTS columns in JSON_TABLE().
     */
    if (*op).d.jsonexpr_coercion.exists_coerce {
        if (*op).d.jsonexpr_coercion.exists_cast_to_int {
            /* Check domain constraints if any. */
            if (*op).d.jsonexpr_coercion.exists_check_domain
                && !domain_check_safe(
                    *(*op).resvalue,
                    *(*op).resnull,
                    (*op).d.jsonexpr_coercion.targettype,
                    &raw mut (*op).d.jsonexpr_coercion.json_coercion_cache,
                    (*econtext).ecxt_per_query_memory,
                    escontext as *mut Node,
                )
            {
                *(*op).resnull = true;
                *(*op).resvalue = 0 as Datum;
            } else {
                *(*op).resvalue = DirectFunctionCall1(bool_int4, *(*op).resvalue);
            }
            return;
        }

        *(*op).resvalue = DirectFunctionCall1(
            jsonb_in,
            if DatumGetBool(*(*op).resvalue) {
                CStringGetDatum(c"true".as_ptr())
            } else {
                CStringGetDatum(c"false".as_ptr())
            },
        );
    }

    *(*op).resvalue = json_populate_type(
        *(*op).resvalue,
        JSONBOID as Oid,
        (*op).d.jsonexpr_coercion.targettype,
        (*op).d.jsonexpr_coercion.targettypmod,
        &raw mut (*op).d.jsonexpr_coercion.json_coercion_cache,
        (*econtext).ecxt_per_query_memory,
        (*op).resnull,
        (*op).d.jsonexpr_coercion.omit_quotes,
        escontext as *mut Node,
    );
}

unsafe fn GetJsonBehaviorValueString(behavior: *mut JsonBehavior) -> *mut c_char {
    /*
     * The order of array elements must correspond to the order of
     * JsonBehaviorType members.
     */
    let behavior_names: [*const c_char; 9] = [
        c"NULL".as_ptr(),
        c"ERROR".as_ptr(),
        c"EMPTY".as_ptr(),
        c"TRUE".as_ptr(),
        c"FALSE".as_ptr(),
        c"UNKNOWN".as_ptr(),
        c"EMPTY ARRAY".as_ptr(),
        c"EMPTY OBJECT".as_ptr(),
        c"DEFAULT".as_ptr(),
    ];

    /* behavior_names[behavior->btype], read through a pointer as the C does */
    pstrdup(*behavior_names.as_ptr().offset((*behavior).btype as isize))
}

/*
 * Checks if an error occurred in ExecEvalJsonCoercion().  If so, this sets
 * JsonExprState.error to trigger the ON ERROR handling steps, unless the
 * error is thrown when coercing a JsonBehavior value.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalJsonCoercionFinish(state: *mut ExprState, op: *mut ExprEvalStep) {
    pg_func!(ExecEvalJsonCoercionFinish);
    let jsestate: *mut JsonExprState = (*op).d.jsonexpr.jsestate;

    if SOFT_ERROR_OCCURRED(&raw const (*jsestate).escontext) {
        /*
         * jsestate->error or jsestate->empty being set means that the error
         * occurred when coercing the JsonBehavior value.  Throw the error in
         * that case with the actual coercion error message shown in the
         * DETAIL part.
         */
        if DatumGetBool((*jsestate).error.value) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                /*- translator: first %s is a SQL/JSON clause (e.g. ON ERROR) */
                errmsg!(
                    "could not coerce %s expression (%s) to the RETURNING type",
                    c"ON ERROR".as_ptr(),
                    GetJsonBehaviorValueString((*(*jsestate).jsexpr).on_error)
                ),
                errdetail!("%s", (*(*jsestate).escontext.error_data).message)
            );
        } else if DatumGetBool((*jsestate).empty.value) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                /*- translator: first %s is a SQL/JSON clause (e.g. ON ERROR) */
                errmsg!(
                    "could not coerce %s expression (%s) to the RETURNING type",
                    c"ON EMPTY".as_ptr(),
                    GetJsonBehaviorValueString((*(*jsestate).jsexpr).on_empty)
                ),
                errdetail!("%s", (*(*jsestate).escontext.error_data).message)
            );
        }

        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;

        (*jsestate).error.value = BoolGetDatum(true);

        /*
         * Reset for next use such as for catching errors when coercing a
         * JsonBehavior expression.
         */
        (*jsestate).escontext.error_occurred = false;
        (*jsestate).escontext.details_wanted = true;
    }
}

/*
 * ExecEvalGroupingFunc
 *
 * Computes a bitmask with a bit for each (unevaluated) argument expression
 * (rightmost arg is least significant bit).
 *
 * A bit is set if the corresponding expression is NOT part of the set of
 * grouping expressions in the current grouping set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalGroupingFunc(state: *mut ExprState, op: *mut ExprEvalStep) {
    let aggstate: *mut AggState = castNode::<AggState, _>(T_AggState, (*state).parent);
    let mut result: c_int = 0;
    let grouped_cols: *mut Bitmapset = (*aggstate).grouped_cols;
    let mut lc: *mut ListCell;

    foreach!(lc, (*op).d.grouping_func.clauses, {
        let attnum: c_int = *lfirst_int(lc);

        result <<= 1;

        if !bms_is_member(attnum, grouped_cols) {
            result |= 1;
        }
    });

    *(*op).resvalue = Int32GetDatum(result);
    *(*op).resnull = false;
}

/*
 * ExecEvalMergeSupportFunc
 *
 * Returns information about the current MERGE action for its RETURNING list.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* econtext is unused, as in the C */
pub unsafe extern "C" fn ExecEvalMergeSupportFunc(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(ExecEvalMergeSupportFunc);
    let mtstate: *mut ModifyTableState =
        castNode::<ModifyTableState, _>(T_ModifyTableState, (*state).parent);
    let relaction: *mut MergeActionState = (*mtstate).mt_merge_action;

    if relaction.is_null() {
        elog!(ERROR, "no merge action in progress");
    }

    /* Return the MERGE action ("INSERT", "UPDATE", or "DELETE") */
    match (*(*relaction).mas_action).commandType {
        CMD_INSERT => {
            *(*op).resvalue = PointerGetDatum(cstring_to_text_with_len(c"INSERT".as_ptr(), 6));
            *(*op).resnull = false;
        }
        CMD_UPDATE => {
            *(*op).resvalue = PointerGetDatum(cstring_to_text_with_len(c"UPDATE".as_ptr(), 6));
            *(*op).resnull = false;
        }
        CMD_DELETE => {
            *(*op).resvalue = PointerGetDatum(cstring_to_text_with_len(c"DELETE".as_ptr(), 6));
            *(*op).resnull = false;
        }
        CMD_NOTHING => {
            elog!(ERROR, "unexpected merge action: DO NOTHING");
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized commandType: %d",
                (*(*relaction).mas_action).commandType as c_int
            );
        }
    }
}

/*
 * Hand off evaluation of a subplan to nodeSubplan.c
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state is unused, as in the C */
pub unsafe extern "C" fn ExecEvalSubPlan(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sstate: *mut SubPlanState = (*op).d.subplan.sstate;

    /* could potentially be nested, so make sure there's enough stack */
    check_stack_depth();

    *(*op).resvalue = ExecSubPlan(sstate, econtext, (*op).resnull);
}

/*
 * Evaluate a wholerow Var expression.
 *
 * Returns a Datum whose value is the value of a whole-row range variable
 * with respect to given expression context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalWholeRowVar(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(ExecEvalWholeRowVar);
    let variable: *mut Var = (*op).d.wholerow.var;
    let mut slot: *mut TupleTableSlot = null_mut();
    let output_tupdesc: TupleDesc;
    let oldcontext: MemoryContext;
    let dtuple: HeapTupleHeader;
    let tuple: HeapTuple;

    /* This was checked by ExecInitExpr */
    Assert!((*variable).varattno as c_int == InvalidAttrNumber as c_int);

    /* Get the input slot we want */
    match (*variable).varno {
        INNER_VAR => {
            /* get the tuple from the inner node */
            slot = (*econtext).ecxt_innertuple;
        }

        OUTER_VAR => {
            /* get the tuple from the outer node */
            slot = (*econtext).ecxt_outertuple;
        }

        /* INDEX_VAR is handled by default case */
        _ => {
            /*
             * Get the tuple from the relation being scanned.
             *
             * By default, this uses the "scan" tuple slot, but a wholerow Var
             * in the RETURNING list may explicitly refer to OLD/NEW.  If the
             * OLD/NEW row doesn't exist, we just return NULL.
             */
            match (*variable).varreturningtype {
                VAR_RETURNING_DEFAULT => {
                    slot = (*econtext).ecxt_scantuple;
                }

                VAR_RETURNING_OLD => {
                    if ((*state).flags as c_int & EEO_FLAG_OLD_IS_NULL) != 0 {
                        *(*op).resvalue = 0 as Datum;
                        *(*op).resnull = true;
                        return;
                    }
                    slot = (*econtext).ecxt_oldtuple;
                }

                VAR_RETURNING_NEW => {
                    if ((*state).flags as c_int & EEO_FLAG_NEW_IS_NULL) != 0 {
                        *(*op).resvalue = 0 as Datum;
                        *(*op).resnull = true;
                        return;
                    }
                    slot = (*econtext).ecxt_newtuple;
                }

                /* the C's switch has no default */
                _ => {}
            }
        }
    }

    /* Apply the junkfilter if any */
    if !(*op).d.wholerow.junkFilter.is_null() {
        slot = ExecFilterJunk((*op).d.wholerow.junkFilter, slot);
    }

    /*
     * If first time through, obtain tuple descriptor and check compatibility.
     *
     * XXX: It'd be great if this could be moved to the expression
     * initialization phase, but due to using slots that's currently not
     * feasible.
     */
    if (*op).d.wholerow.first {
        /* optimistically assume we don't need slow path */
        (*op).d.wholerow.slow = false;

        /*
         * If the Var identifies a named composite type, we must check that
         * the actual tuple type is compatible with it.
         */
        if (*variable).vartype != RECORDOID as Oid {
            let var_tupdesc: TupleDesc;
            let slot_tupdesc: TupleDesc;

            /*
             * We really only care about numbers of attributes and data types.
             * Also, we can ignore type mismatch on columns that are dropped
             * in the destination type, so long as (1) the physical storage
             * matches or (2) the actual column value is NULL.  Case (1) is
             * helpful in some cases involving out-of-date cached plans, while
             * case (2) is expected behavior in situations such as an INSERT
             * into a table with dropped columns (the planner typically
             * generates an INT4 NULL regardless of the dropped column type).
             * If we find a dropped column and cannot verify that case (1)
             * holds, we have to use the slow path to check (2) for each row.
             *
             * If vartype is a domain over composite, just look through that
             * to the base composite type.
             */
            var_tupdesc = lookup_rowtype_tupdesc_domain((*variable).vartype, -1, false);

            slot_tupdesc = (*slot).tts_tupleDescriptor;

            if (*var_tupdesc).natts != (*slot_tupdesc).natts {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("table row type and query-specified row type do not match"),
                    errdetail_plural!(
                        "Table row contains %d attribute, but query expects %d.",
                        "Table row contains %d attributes, but query expects %d.",
                        (*slot_tupdesc).natts as c_ulong,
                        (*slot_tupdesc).natts,
                        (*var_tupdesc).natts
                    )
                );
            }

            let mut i: c_int = 0;
            while i < (*var_tupdesc).natts {
                let vattr: Form_pg_attribute = TupleDescAttr(var_tupdesc, i);
                let sattr: Form_pg_attribute = TupleDescAttr(slot_tupdesc, i);

                if (*vattr).atttypid == (*sattr).atttypid {
                    i += 1;
                    continue; /* no worries */
                }
                if !(*vattr).attisdropped {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("table row type and query-specified row type do not match"),
                        errdetail!(
                            "Table has type %s at ordinal position %d, but query expects %s.",
                            format_type_be((*sattr).atttypid),
                            i + 1,
                            format_type_be((*vattr).atttypid)
                        )
                    );
                }

                if (*vattr).attlen != (*sattr).attlen || (*vattr).attalign != (*sattr).attalign {
                    (*op).d.wholerow.slow = true; /* need to check for nulls */
                }
                i += 1;
            }

            /*
             * Use the variable's declared rowtype as the descriptor for the
             * output values.  In particular, we *must* absorb any
             * attisdropped markings.
             */
            oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);
            output_tupdesc = CreateTupleDescCopy(var_tupdesc);
            MemoryContextSwitchTo(oldcontext);

            ReleaseTupleDesc(var_tupdesc);
        } else {
            /*
             * In the RECORD case, we use the input slot's rowtype as the
             * descriptor for the output values, modulo possibly assigning new
             * column names below.
             */
            oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);
            output_tupdesc = CreateTupleDescCopy((*slot).tts_tupleDescriptor);
            MemoryContextSwitchTo(oldcontext);

            /*
             * It's possible that the input slot is a relation scan slot and
             * so is marked with that relation's rowtype.  But we're supposed
             * to be returning RECORD, so reset to that.
             */
            (*output_tupdesc).tdtypeid = RECORDOID as Oid;
            (*output_tupdesc).tdtypmod = -1;

            /*
             * We already got the correct physical datatype info above, but
             * now we should try to find the source RTE and adopt its column
             * aliases, since it's unlikely that the input slot has the
             * desired names.
             *
             * If we can't locate the RTE, assume the column names we've got
             * are OK.  (As of this writing, the only cases where we can't
             * locate the RTE are in execution of trigger WHEN clauses, and
             * then the Var will have the trigger's relation's rowtype, so its
             * names are fine.)  Also, if the creator of the RTE didn't bother
             * to fill in an eref field, assume our column names are OK. (This
             * happens in COPY, and perhaps other places.)
             */
            /* int <= Index: compared in unsigned int */
            if !(*econtext).ecxt_estate.is_null()
                && ((*variable).varno as Index) <= (*(*econtext).ecxt_estate).es_range_table_size
            {
                let rte: *mut RangeTblEntry =
                    exec_rt_fetch((*variable).varno as Index, (*econtext).ecxt_estate);

                if !(*rte).eref.is_null() {
                    ExecTypeSetColNames(output_tupdesc, (*(*rte).eref).colnames);
                }
            }
        }

        /* Bless the tupdesc if needed, and save it in the execution state */
        (*op).d.wholerow.tupdesc = BlessTupleDesc(output_tupdesc);

        (*op).d.wholerow.first = false;
    }

    /*
     * Make sure all columns of the slot are accessible in the slot's
     * Datum/isnull arrays.
     */
    slot_getallattrs(slot);

    if (*op).d.wholerow.slow {
        /* Check to see if any dropped attributes are non-null */
        let tupleDesc: TupleDesc = (*slot).tts_tupleDescriptor;
        let var_tupdesc: TupleDesc = (*op).d.wholerow.tupdesc;

        Assert!((*var_tupdesc).natts == (*tupleDesc).natts);

        let mut i: c_int = 0;
        while i < (*var_tupdesc).natts {
            let vattr: *mut CompactAttribute = TupleDescCompactAttr(var_tupdesc, i);
            let sattr: *mut CompactAttribute = TupleDescCompactAttr(tupleDesc, i);

            if !CompactAttribute::attisdropped_raw(vattr) {
                i += 1;
                continue; /* already checked non-dropped cols */
            }
            if *(*slot).tts_isnull.offset(i as isize) {
                i += 1;
                continue; /* null is always okay */
            }
            if (*vattr).attlen != (*sattr).attlen || (*vattr).attalignby != (*sattr).attalignby {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("table row type and query-specified row type do not match"),
                    errdetail!(
                        "Physical storage mismatch on dropped attribute at ordinal position %d.",
                        i + 1
                    )
                );
            }
            i += 1;
        }
    }

    /*
     * Build a composite datum, making sure any toasted fields get detoasted.
     *
     * (Note: it is critical that we not change the slot's state here.)
     */
    tuple = toast_build_flattened_tuple(
        (*slot).tts_tupleDescriptor,
        (*slot).tts_values,
        (*slot).tts_isnull,
    );
    dtuple = (*tuple).t_data;

    /*
     * Label the datum with the composite type info we identified before.
     *
     * (Note: we could skip doing this by passing op->d.wholerow.tupdesc to
     * the tuple build step; but that seems a tad risky so let's not.)
     *
     * XXX: What is the risk mentioned here? Not following... If the tuple
     * descriptors disagree, we're royally screwed, regardless of which
     * tupledesc is used for heap_tuple_set_datum()?
     */
    heap_tuple_set_datum(dtuple, (*op).d.wholerow.tupdesc, (*tuple).t_len);

    *(*op).resvalue = PointerGetDatum(dtuple);
    *(*op).resnull = false;
}

#[unsafe(no_mangle)]
#[allow(unused_variables)] /* econtext is unused, as in the C */
pub unsafe extern "C" fn ExecEvalSysVar(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
    slot: *mut TupleTableSlot,
) {
    pg_func!(ExecEvalSysVar);
    let d: Datum;

    /* OLD/NEW system attribute is NULL if OLD/NEW row is NULL */
    if ((*op).d.var.varreturningtype == VAR_RETURNING_OLD
        && ((*state).flags as c_int & EEO_FLAG_OLD_IS_NULL) != 0)
        || ((*op).d.var.varreturningtype == VAR_RETURNING_NEW
            && ((*state).flags as c_int & EEO_FLAG_NEW_IS_NULL) != 0)
    {
        *(*op).resvalue = 0 as Datum;
        *(*op).resnull = true;
        return;
    }

    /* slot_getsysattr has sufficient defenses against bad attnums */
    d = slot_getsysattr(slot, (*op).d.var.attnum, (*op).resnull);
    *(*op).resvalue = d;
    /* this ought to be unreachable, but it's cheap enough to check */
    if unlikely(*(*op).resnull) {
        elog!(ERROR, "failed to fetch attribute from slot");
    }
}

/*
 * Transition value has not been initialized. This is the first non-NULL input
 * value for a group. We use it as the initial value for transValue.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* aggstate is unused, as in the C */
pub unsafe extern "C" fn ExecAggInitGroup(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroup: AggStatePerGroup,
    aggcontext: *mut ExprContext,
) {
    let fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
    let oldContext: MemoryContext;

    /*
     * We must copy the datum into aggcontext if it is pass-by-ref. We do not
     * need to pfree the old transValue, since it's NULL.  (We already checked
     * that the agg's input type is binary-compatible with its transtype, so
     * straight copy here is OK.)
     */
    oldContext = MemoryContextSwitchTo((*aggcontext).ecxt_per_tuple_memory);
    (*pergroup).transValue = datumCopy(
        (*fcinfo_args(fcinfo).add(1)).value,
        (*pertrans).transtypeByVal,
        (*pertrans).transtypeLen as c_int,
    );
    (*pergroup).transValueIsNull = false;
    (*pergroup).noTransValue = false;
    MemoryContextSwitchTo(oldContext);
}

/*
 * Ensure that the new transition value is stored in the aggcontext,
 * rather than the per-tuple context.  This should be invoked only when
 * we know (a) the transition data type is pass-by-reference, and (b)
 * the newValue is distinct from the oldValue.
 *
 * NB: This can change the current memory context.
 *
 * We copy the presented newValue into the aggcontext, except when the datum
 * points to a R/W expanded object that is already a child of the aggcontext,
 * in which case we need not copy.  We then delete the oldValue, if not null.
 *
 * If the presented datum points to a R/W expanded object that is a child of
 * some other context, ideally we would just reparent it under the aggcontext.
 * Unfortunately, that doesn't work easily, and it wouldn't help anyway for
 * aggregate-aware transfns.  We expect that a transfn that deals in expanded
 * objects and is aware of the memory management conventions for aggregate
 * transition values will (1) on first call, return a R/W expanded object that
 * is already in the right context, allowing us to do nothing here, and (2) on
 * subsequent calls, modify and return that same object, so that control
 * doesn't even reach here.  However, if we have a generic transfn that
 * returns a new R/W expanded object (probably in the per-tuple context),
 * reparenting that result would cause problems.  We'd pass that R/W object to
 * the next invocation of the transfn, and then it would be at liberty to
 * change or delete that object, and if it deletes it then our own attempt to
 * delete the now-old transvalue afterwards would be a double free.  We avoid
 * this problem by forcing the stored transvalue to always be a flat
 * non-expanded object unless the transfn is visibly doing aggregate-aware
 * memory management.  This is somewhat inefficient, but the best answer to
 * that is to write a smarter transfn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAggCopyTransValue(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    mut newValue: Datum,
    newValueIsNull: bool,
    oldValue: Datum,
    oldValueIsNull: bool,
) -> Datum {
    Assert!(newValue != oldValue);

    if !newValueIsNull {
        MemoryContextSwitchTo((*(*aggstate).curaggcontext).ecxt_per_tuple_memory);
        if DatumIsReadWriteExpandedObject(newValue, false, (*pertrans).transtypeLen)
            && MemoryContextGetParent((*DatumGetEOHP(newValue)).eoh_context) == CurrentMemoryContext
        {
            /* do nothing */
        } else {
            newValue = datumCopy(
                newValue,
                (*pertrans).transtypeByVal,
                (*pertrans).transtypeLen as c_int,
            );
        }
    } else {
        /*
         * Ensure that AggStatePerGroup->transValue ends up being 0, so
         * callers can safely compare newValue/oldValue without having to
         * check their respective nullness.
         */
        newValue = 0 as Datum;
    }

    if !oldValueIsNull {
        if DatumIsReadWriteExpandedObject(oldValue, false, (*pertrans).transtypeLen) {
            DeleteExpandedObject(oldValue);
        } else {
            pfree(DatumGetPointer(oldValue));
        }
    }

    newValue
}

/*
 * ExecEvalPreOrderedDistinctSingle
 *		Returns true when the aggregate transition value Datum is distinct
 *		from the previous input Datum and returns false when the input Datum
 *		matches the previous input Datum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalPreOrderedDistinctSingle(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
) -> bool {
    let value: Datum = (*fcinfo_args((*pertrans).transfn_fcinfo).add(1)).value;
    let isnull: bool = (*fcinfo_args((*pertrans).transfn_fcinfo).add(1)).isnull;

    if !(*pertrans).haslast
        || (*pertrans).lastisnull != isnull
        || (!isnull
            && !DatumGetBool(FunctionCall2Coll(
                &raw mut (*pertrans).equalfnOne,
                (*pertrans).aggCollation,
                (*pertrans).lastdatum,
                value,
            )))
    {
        if (*pertrans).haslast && !(*pertrans).inputtypeByVal && !(*pertrans).lastisnull {
            pfree(DatumGetPointer((*pertrans).lastdatum));
        }

        (*pertrans).haslast = true;
        if !isnull {
            let oldContext: MemoryContext;

            oldContext = MemoryContextSwitchTo((*(*aggstate).curaggcontext).ecxt_per_tuple_memory);

            (*pertrans).lastdatum = datumCopy(
                value,
                (*pertrans).inputtypeByVal,
                (*pertrans).inputtypeLen as c_int,
            );

            MemoryContextSwitchTo(oldContext);
        } else {
            (*pertrans).lastdatum = 0 as Datum;
        }
        (*pertrans).lastisnull = isnull;
        return true;
    }

    false
}

/*
 * ExecEvalPreOrderedDistinctMulti
 *		Returns true when the aggregate input is distinct from the previous
 *		input and returns false when the input matches the previous input, or
 *		when there was no previous input.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEvalPreOrderedDistinctMulti(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
) -> bool {
    let tmpcontext: *mut ExprContext = (*aggstate).tmpcontext;
    let mut isdistinct: bool = false; /* for now */
    let save_outer: *mut TupleTableSlot;
    let save_inner: *mut TupleTableSlot;

    let mut i: c_int = 0;
    while i < (*pertrans).numTransInputs {
        /* i + 1 <= numTransInputs, the number of arguments after the first */
        *(*(*pertrans).sortslot).tts_values.offset(i as isize) =
            (*fcinfo_args((*pertrans).transfn_fcinfo).offset((i + 1) as isize)).value;
        *(*(*pertrans).sortslot).tts_isnull.offset(i as isize) =
            (*fcinfo_args((*pertrans).transfn_fcinfo).offset((i + 1) as isize)).isnull;
        i += 1;
    }

    ExecClearTuple((*pertrans).sortslot);
    (*(*pertrans).sortslot).tts_nvalid = (*pertrans).numInputs as AttrNumber;
    ExecStoreVirtualTuple((*pertrans).sortslot);

    /* save the previous slots before we overwrite them */
    save_outer = (*tmpcontext).ecxt_outertuple;
    save_inner = (*tmpcontext).ecxt_innertuple;

    (*tmpcontext).ecxt_outertuple = (*pertrans).sortslot;
    (*tmpcontext).ecxt_innertuple = (*pertrans).uniqslot;

    if !(*pertrans).haslast || !ExecQual((*pertrans).equalfnMulti, tmpcontext) {
        if (*pertrans).haslast {
            ExecClearTuple((*pertrans).uniqslot);
        }

        (*pertrans).haslast = true;
        ExecCopySlot((*pertrans).uniqslot, (*pertrans).sortslot);

        isdistinct = true;
    }

    /* restore the original slots */
    (*tmpcontext).ecxt_outertuple = save_outer;
    (*tmpcontext).ecxt_innertuple = save_inner;

    isdistinct
}

/*
 * Invoke ordered transition function, with a datum argument.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalAggOrderedTransDatum(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let setno: c_int = (*op).d.agg_trans.setno;

    tuplesort_putdatum(
        *(*pertrans).sortstates.offset(setno as isize),
        *(*op).resvalue,
        *(*op).resnull,
    );
}

/*
 * Invoke ordered transition function, with a tuple argument.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* state and econtext are unused, as in the C */
pub unsafe extern "C" fn ExecEvalAggOrderedTransTuple(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let pertrans: AggStatePerTrans = (*op).d.agg_trans.pertrans;
    let setno: c_int = (*op).d.agg_trans.setno;

    ExecClearTuple((*pertrans).sortslot);
    (*(*pertrans).sortslot).tts_nvalid = (*pertrans).numInputs as AttrNumber;
    ExecStoreVirtualTuple((*pertrans).sortslot);
    tuplesort_puttupleslot(
        *(*pertrans).sortstates.offset(setno as isize),
        (*pertrans).sortslot,
    );
}

/* implementation of transition function invocation for byval types */
#[inline(always)]
unsafe fn ExecAggPlainTransByVal(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroup: AggStatePerGroup,
    aggcontext: *mut ExprContext,
    setno: c_int,
) {
    let fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
    let oldContext: MemoryContext;
    let newVal: Datum;

    /* cf. select_current_set() */
    (*aggstate).curaggcontext = aggcontext;
    (*aggstate).current_set = setno;

    /* set up aggstate->curpertrans for AggGetAggref() */
    (*aggstate).curpertrans = pertrans;

    /* invoke transition function in per-tuple context */
    oldContext = MemoryContextSwitchTo((*(*aggstate).tmpcontext).ecxt_per_tuple_memory);

    (*fcinfo_args(fcinfo).add(0)).value = (*pergroup).transValue;
    (*fcinfo_args(fcinfo).add(0)).isnull = (*pergroup).transValueIsNull;
    (*fcinfo).isnull = false; /* just in case transfn doesn't set it */

    newVal = FunctionCallInvoke(fcinfo);

    (*pergroup).transValue = newVal;
    (*pergroup).transValueIsNull = (*fcinfo).isnull;

    MemoryContextSwitchTo(oldContext);
}

/* implementation of transition function invocation for byref types */
#[inline(always)]
unsafe fn ExecAggPlainTransByRef(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroup: AggStatePerGroup,
    aggcontext: *mut ExprContext,
    setno: c_int,
) {
    let fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
    let oldContext: MemoryContext;
    let mut newVal: Datum;

    /* cf. select_current_set() */
    (*aggstate).curaggcontext = aggcontext;
    (*aggstate).current_set = setno;

    /* set up aggstate->curpertrans for AggGetAggref() */
    (*aggstate).curpertrans = pertrans;

    /* invoke transition function in per-tuple context */
    oldContext = MemoryContextSwitchTo((*(*aggstate).tmpcontext).ecxt_per_tuple_memory);

    (*fcinfo_args(fcinfo).add(0)).value = (*pergroup).transValue;
    (*fcinfo_args(fcinfo).add(0)).isnull = (*pergroup).transValueIsNull;
    (*fcinfo).isnull = false; /* just in case transfn doesn't set it */

    newVal = FunctionCallInvoke(fcinfo);

    /*
     * For pass-by-ref datatype, must copy the new value into aggcontext and
     * free the prior transValue.  But if transfn returned a pointer to its
     * first input, we don't need to do anything.
     *
     * It's safe to compare newVal with pergroup->transValue without regard
     * for either being NULL, because ExecAggCopyTransValue takes care to set
     * transValue to 0 when NULL. Otherwise we could end up accidentally not
     * reparenting, when the transValue has the same numerical value as
     * newValue, despite being NULL.  This is a somewhat hot path, making it
     * undesirable to instead solve this with another branch for the common
     * case of the transition function returning its (modified) input
     * argument.
     */
    if DatumGetPointer(newVal) != DatumGetPointer((*pergroup).transValue) {
        newVal = ExecAggCopyTransValue(
            aggstate,
            pertrans,
            newVal,
            (*fcinfo).isnull,
            (*pergroup).transValue,
            (*pergroup).transValueIsNull,
        );
    }

    (*pergroup).transValue = newVal;
    (*pergroup).transValueIsNull = (*fcinfo).isnull;

    MemoryContextSwitchTo(oldContext);
}
