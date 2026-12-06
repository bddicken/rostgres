/*-------------------------------------------------------------------------
 *
 * jit.rs
 *	  Provider independent JIT infrastructure.
 *
 * Code related to loading JIT providers, redirecting calls into JIT providers
 * and error handling.  No code specific to a specific JIT implementation
 * should end up here.
 *
 *
 * Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/jit/jit.rs
 *
 * Ported from jit.c.
 *
 * Port notes.
 *
 * The provider's callbacks are called through the function pointers of the
 * static `provider` struct, with `unwrap_unchecked()` as RULES.md section 3
 * says: the C does not test them for NULL.  The init function is given the
 * static's address as `&raw mut provider`, since a reference to a
 * `static mut` is not allowed.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::mem::transmute;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pg_jit_available(_));
pg_check_decl!(jit_reset_after_error());
pg_check_decl!(jit_release_context(_));
pg_check_decl!(jit_compile_expr(_));
pg_check_decl!(InstrJitAgg(_, _));

/* GUCs */
#[unsafe(no_mangle)]
pub static mut jit_enabled: bool = false;
#[unsafe(no_mangle)]
pub static mut jit_provider: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut jit_debugging_support: bool = false;
#[unsafe(no_mangle)]
pub static mut jit_dump_bitcode: bool = false;
#[unsafe(no_mangle)]
pub static mut jit_expressions: bool = true;
#[unsafe(no_mangle)]
pub static mut jit_profiling_support: bool = false;
#[unsafe(no_mangle)]
pub static mut jit_tuple_deforming: bool = true;
#[unsafe(no_mangle)]
pub static mut jit_above_cost: f64 = 100000.0;
#[unsafe(no_mangle)]
pub static mut jit_inline_above_cost: f64 = 500000.0;
#[unsafe(no_mangle)]
pub static mut jit_optimize_above_cost: f64 = 500000.0;

/* the GUC variables have the types jit/jit.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [&raw mut pg_sys::jit_enabled, &raw mut jit_enabled];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::jit_provider, &raw mut jit_provider];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::jit_debugging_support,
            &raw mut jit_debugging_support,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::jit_dump_bitcode, &raw mut jit_dump_bitcode];
        let _: [*mut bool; 2] = [&raw mut pg_sys::jit_expressions, &raw mut jit_expressions];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::jit_profiling_support,
            &raw mut jit_profiling_support,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::jit_tuple_deforming,
            &raw mut jit_tuple_deforming,
        ];
        let _: [*mut f64; 2] = [&raw mut pg_sys::jit_above_cost, &raw mut jit_above_cost];
        let _: [*mut f64; 2] = [
            &raw mut pg_sys::jit_inline_above_cost,
            &raw mut jit_inline_above_cost,
        ];
        let _: [*mut f64; 2] = [
            &raw mut pg_sys::jit_optimize_above_cost,
            &raw mut jit_optimize_above_cost,
        ];
    }
};

/* zero-initialized, as a C static without an initializer is */
static mut provider: JitProviderCallbacks = JitProviderCallbacks {
    reset_after_error: None,
    release_context: None,
    compile_expr: None,
};
static mut provider_successfully_loaded: bool = false;
static mut provider_failed_loading: bool = false;

/*
 * SQL level function returning whether JIT is available in the current
 * backend. Will attempt to load JIT provider if necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_jit_available(_fcinfo: FunctionCallInfo) -> Datum {
    /* PG_RETURN_BOOL(provider_init()); */
    BoolGetDatum(provider_init())
}

/*
 * Return whether a JIT provider has successfully been loaded, caching the
 * result.
 */
unsafe fn provider_init() -> bool {
    pg_func!(provider_init);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let init: JitProviderInit;

    /* don't even try to load if not enabled */
    if !jit_enabled {
        return false;
    }

    /*
     * Don't retry loading after failing - attempting to load JIT provider
     * isn't cheap.
     */
    if provider_failed_loading {
        return false;
    }
    if provider_successfully_loaded {
        return true;
    }

    /*
     * Check whether shared library exists. We do that check before actually
     * attempting to load the shared library (via load_external_function()),
     * because that'd error out in case the shlib isn't available.
     */
    snprintf!(
        path.as_mut_ptr(),
        MAXPGPATH as usize,
        "%s/%s%s",
        (&raw const pkglib_path).cast::<c_char>(),
        jit_provider,
        DLSUFFIX.as_ptr()
    );
    elog!(
        DEBUG1,
        "probing availability of JIT provider at %s",
        path.as_ptr()
    );
    if !pg_file_exists(path.as_ptr()) {
        elog!(
            DEBUG1,
            "provider not available, disabling JIT for current session"
        );
        provider_failed_loading = true;
        return false;
    }

    /*
     * If loading functions fails, signal failure. We do so because
     * load_external_function() might error out despite the above check if
     * e.g. the library's dependencies aren't installed. We want to signal
     * ERROR in that case, so the user is notified, but we don't want to
     * continually retry.
     */
    provider_failed_loading = true;

    /* and initialize */
    /* (JitProviderInit) load_external_function(...): void * to a function
     * pointer, as the C's cast converts it */
    init = transmute::<*mut c_void, JitProviderInit>(load_external_function(
        path.as_ptr(),
        c"_PG_jit_provider_init".as_ptr(),
        true,
        null_mut(),
    ));
    init.unwrap_unchecked()(&raw mut provider);

    provider_successfully_loaded = true;
    provider_failed_loading = false;

    elog!(
        DEBUG1,
        "successfully loaded JIT provider in current session"
    );

    true
}

/*
 * Reset JIT provider's error handling. This'll be called after an error has
 * been thrown and the main-loop has re-established control.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_reset_after_error() {
    if provider_successfully_loaded {
        provider.reset_after_error.unwrap_unchecked()();
    }
}

/*
 * Release resources required by one JIT context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_release_context(context: *mut JitContext) {
    if provider_successfully_loaded {
        provider.release_context.unwrap_unchecked()(context);
    }

    pfree(context as *mut c_void);
}

/*
 * Ask provider to JIT compile an expression.
 *
 * Returns true if successful, false if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jit_compile_expr(state: *mut ExprState) -> bool {
    /*
     * We can easily create a one-off context for functions without an
     * associated PlanState (and thus EState). But because there's no executor
     * shutdown callback that could deallocate the created function, they'd
     * live to the end of the transactions, where they'd be cleaned up by the
     * resowner machinery. That can lead to a noticeable amount of memory
     * usage, and worse, trigger some quadratic behaviour in gdb. Therefore,
     * at least for now, don't create a JITed function in those circumstances.
     */
    if (*state).parent.is_null() {
        return false;
    }

    /* if no jitting should be performed at all */
    if ((*(*(*state).parent).state).es_jit_flags & PGJIT_PERFORM) == 0 {
        return false;
    }

    /* or if expressions aren't JITed */
    if ((*(*(*state).parent).state).es_jit_flags & PGJIT_EXPR) == 0 {
        return false;
    }

    /* this also takes !jit_enabled into account */
    if provider_init() {
        return provider.compile_expr.unwrap_unchecked()(state);
    }

    false
}

/* Aggregate JIT instrumentation information */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrJitAgg(dst: *mut JitInstrumentation, add: *mut JitInstrumentation) {
    /* size_t arithmetic, which wraps as the C's does */
    (*dst).created_functions = (*dst)
        .created_functions
        .wrapping_add((*add).created_functions);
    INSTR_TIME_ADD(
        &raw mut (*dst).generation_counter,
        (*add).generation_counter,
    );
    INSTR_TIME_ADD(&raw mut (*dst).deform_counter, (*add).deform_counter);
    INSTR_TIME_ADD(&raw mut (*dst).inlining_counter, (*add).inlining_counter);
    INSTR_TIME_ADD(
        &raw mut (*dst).optimization_counter,
        (*add).optimization_counter,
    );
    INSTR_TIME_ADD(&raw mut (*dst).emission_counter, (*add).emission_counter);
}
