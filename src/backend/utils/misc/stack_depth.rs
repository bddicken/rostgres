/*-------------------------------------------------------------------------
 *
 * stack_depth.rs
 *	  Functions for monitoring and limiting process stack depth
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/stack_depth.rs
 *
 * Ported from stack_depth.c.
 *
 * Port notes.
 *
 * ssize_t is bindgen's isize.  __builtin_frame_address(0) is the twin in
 * pg_sys's builtins.rs, which reads the stack pointer (see there for how
 * its value compares with the C's).  HAVE__BUILTIN_FRAME_ADDRESS (pg_config.h)
 * and HAVE_GETRLIMIT (port.h, every platform but Windows) are cfgs passed on
 * by pg_sys.  The address of the local `char` of the other branch is taken
 * with `&raw mut`, so the local lives on the stack as the C's does.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

#[cfg(HAVE__BUILTIN_FRAME_ADDRESS)]
use pg_sys::builtins::__builtin_frame_address;
#[cfg(HAVE_GETRLIMIT)]
use pg_sys::libc::{RLIM_INFINITY, SSIZE_MAX};
use pg_sys::*;

pg_check_decl!(set_stack_base());
pg_check_decl!(restore_stack_base(_));
pg_check_decl!(check_stack_depth());
pg_check_decl!(stack_is_too_deep());
pg_check_decl!(check_max_stack_depth(_, _, _));
pg_check_decl!(assign_max_stack_depth(_, _));
pg_check_decl!(get_stack_depth_rlimit());

/* GUC variable for maximum stack depth (measured in kilobytes) */
#[unsafe(no_mangle)]
pub static mut max_stack_depth: c_int = 100;

/* max_stack_depth converted to bytes for speed of checking */
static mut max_stack_depth_bytes: isize = 100 * 1024_isize;

/*
 * Stack base pointer -- initialized by set_stack_base(), which
 * should be called from main().
 */
static mut stack_base_ptr: *mut c_char = null_mut();

/*
 * set_stack_base: set up reference point for stack depth checking
 *
 * Returns the old reference point, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_stack_base() -> pg_stack_base_t {
    #[cfg(not(HAVE__BUILTIN_FRAME_ADDRESS))]
    let mut stack_base: c_char = 0;
    let old: pg_stack_base_t;

    old = stack_base_ptr;

    /*
     * Set up reference point for stack depth checking.  On recent gcc we use
     * __builtin_frame_address() to avoid a warning about storing a local
     * variable's address in a long-lived variable.  This is also important
     * with address sanitizer, see comment in stack_is_too_deep().
     */
    #[cfg(HAVE__BUILTIN_FRAME_ADDRESS)]
    {
        stack_base_ptr = __builtin_frame_address::<0>() as *mut c_char;
    }
    #[cfg(not(HAVE__BUILTIN_FRAME_ADDRESS))]
    {
        stack_base_ptr = &raw mut stack_base;
    }

    return old;
}

/*
 * restore_stack_base: restore reference point for stack depth checking
 *
 * This can be used after set_stack_base() to restore the old value. This
 * is currently only used in PL/Java. When PL/Java calls a backend function
 * from different thread, the thread's stack is at a different location than
 * the main thread's stack, so it sets the base pointer before the call, and
 * restores it afterwards.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn restore_stack_base(base: pg_stack_base_t) {
    stack_base_ptr = base;
}

/*
 * check_stack_depth/stack_is_too_deep: check for excessively deep recursion
 *
 * This should be called someplace in any recursive routine that might possibly
 * recurse deep enough to overflow the stack.  Most Unixen treat stack
 * overflow as an unrecoverable SIGSEGV, so we want to error out ourselves
 * before hitting the hardware limit.
 *
 * check_stack_depth() just throws an error summarily.  stack_is_too_deep()
 * can be used by code that wants to handle the error condition itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_stack_depth() {
    pg_func!(check_stack_depth);
    if stack_is_too_deep() {
        ereport!(
            ERROR,
            errcode(ERRCODE_STATEMENT_TOO_COMPLEX),
            errmsg!("stack depth limit exceeded"),
            errhint!(
                "Increase the configuration parameter \"max_stack_depth\" (currently %dkB), after ensuring the platform's stack depth limit is adequate.",
                max_stack_depth
            )
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn stack_is_too_deep() -> bool {
    #[cfg(not(HAVE__BUILTIN_FRAME_ADDRESS))]
    let mut stack_top_loc: c_char = 0;
    let mut stack_depth: isize;
    let stack_address: *mut c_char;

    /*
     * With address sanitizer's stack-use-after-return check, stack variables
     * are moved to heap allocations, to allow to detect references to the
     * memory at a later time. That would break our stack-depth check. Luckily
     * __builtin_frame_address() works correctly, even under asan.
     */
    #[cfg(not(HAVE__BUILTIN_FRAME_ADDRESS))]
    {
        stack_address = &raw mut stack_top_loc;
    }
    #[cfg(HAVE__BUILTIN_FRAME_ADDRESS)]
    {
        stack_address = __builtin_frame_address::<0>() as *mut c_char;
    }

    /*
     * Compute distance from reference point to my stack frame.
     */
    stack_depth = (stack_base_ptr as isize).wrapping_sub(stack_address as isize);

    /*
     * Take abs value, since stacks grow up on some machines, down on others
     */
    if stack_depth < 0 {
        stack_depth = stack_depth.wrapping_neg();
    }

    /*
     * Trouble?
     *
     * The test on stack_base_ptr prevents us from erroring out if called
     * before that's been set.  Logically it should be done first, but putting
     * it last avoids wasting cycles during normal cases.
     */
    if stack_depth > max_stack_depth_bytes && !stack_base_ptr.is_null() {
        return true;
    }

    return false;
}

/* GUC check hook for max_stack_depth */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_max_stack_depth(
    newval: *mut c_int,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    let newval_bytes: isize = (*newval as isize).wrapping_mul(1024);
    let stack_rlimit: isize = get_stack_depth_rlimit();

    if stack_rlimit > 0 && newval_bytes > stack_rlimit - STACK_DEPTH_SLOP as isize {
        GUC_check_errdetail!(
            "\"max_stack_depth\" must not exceed %zdkB.",
            (stack_rlimit - STACK_DEPTH_SLOP as isize) / 1024
        );
        GUC_check_errhint!(
            "Increase the platform's stack depth limit via \"ulimit -s\" or local equivalent."
        );
        return false;
    }
    return true;
}

/* GUC assign hook for max_stack_depth */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_max_stack_depth(newval: c_int, _extra: *mut c_void) {
    let newval_bytes: isize = (newval as isize).wrapping_mul(1024);

    max_stack_depth_bytes = newval_bytes;
}

/*
 * Obtain platform stack depth limit (in bytes)
 *
 * Return -1 if unknown
 *
 * Note: we choose to use ssize_t not size_t as the result type because
 * callers compute values that could theoretically go negative,
 * such as "result - STACK_DEPTH_SLOP".
 */
/* the C's two branches that both give SSIZE_MAX are kept */
#[allow(clippy::if_same_then_else)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_stack_depth_rlimit() -> isize {
    #[cfg(HAVE_GETRLIMIT)]
    {
        static mut val: isize = 0;

        /* This won't change after process launch, so check just once */
        if val == 0 {
            let mut rlim = core::mem::MaybeUninit::<rlimit>::uninit();

            if getrlimit(RLIMIT_STACK as _, rlim.as_mut_ptr()) < 0 {
                val = -1;
            } else if (*rlim.as_ptr()).rlim_cur == RLIM_INFINITY {
                val = SSIZE_MAX;
            }
            /* rlim_cur is probably of an unsigned type, so check for overflow */
            else if (*rlim.as_ptr()).rlim_cur >= SSIZE_MAX as rlim_t {
                val = SSIZE_MAX;
            } else {
                val = (*rlim.as_ptr()).rlim_cur as isize;
            }
        }
        return val;
    }
    #[cfg(not(HAVE_GETRLIMIT))]
    {
        /* On Windows we set the backend stack size in src/backend/Makefile */
        return WIN32_STACK_RLIMIT as isize;
    }
}
