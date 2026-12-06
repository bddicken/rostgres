/*-------------------------------------------------------------------------
 *
 * percentrepl.rs
 *	  Common routines to replace percent placeholders in strings
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/percentrepl.rs
 *
 * Ported from percentrepl.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{VaList, c_char, c_int};
use core::mem::ManuallyDrop;

use pg_sys::*;

pg_check_decl!(replace_percent_placeholders(_, _, _, ...));

/*
 * replace_percent_placeholders
 *
 * Replace percent-letter placeholders in input string with the supplied
 * values.  For example, to replace %f with foo and %b with bar, call
 *
 * replace_percent_placeholders(instr, "param_name", "bf", bar, foo);
 *
 * The return value is palloc'd.
 *
 * "%%" is replaced by a single "%".
 *
 * This throws an error for an unsupported placeholder or a "%" at the end of
 * the input string.
 *
 * A value may be NULL.  If the corresponding placeholder is found in the
 * input string, it will be treated as if an unsupported placeholder was used.
 * This allows callers to share a "letters" specification but vary the
 * actually supported placeholders at run time.
 *
 * This functions is meant for cases where all the values are readily
 * available or cheap to compute and most invocations will use most values
 * (for example for archive_command).  Also, it requires that all values are
 * strings.  It won't be a good match for things like log prefixes or prompts
 * that use a mix of data types and any invocation will only use a few of the
 * possible values.
 *
 * param_name is the name of the underlying GUC parameter, for error
 * reporting.  At the moment, this function is only used for GUC parameters.
 * If other kinds of uses were added, the error reporting would need to be
 * revised.
 */
/*
 * The C's va_start() and va_end() bracket each lookup of a placeholder, so
 * every lookup reads the variadic arguments from the first.  Here the
 * variadic parameter is the list as started at entry, and is never read
 * itself; each lookup reads a copy of it (va_copy of a list nothing has
 * advanced, which is where the C's va_start puts its list), and the copy's
 * drop is the C's va_end.  Both are in ManuallyDrop: an error leaves this
 * frame by longjmp (port/RULES.md sections 3 and 7).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_percent_placeholders(
    instr: *const c_char,
    param_name: *const c_char,
    letters: *const c_char,
    args: ...
) -> *mut c_char {
    pg_func!(replace_percent_placeholders);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut result: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

    initStringInfo(&raw mut result);

    let mut sp: *const c_char = instr;
    while *sp != 0 {
        if *sp == b'%' as c_char {
            if *sp.offset(1) == b'%' as c_char {
                /* Convert %% to a single % */
                sp = sp.offset(1);
                appendStringInfoChar(&raw mut result, *sp);
            } else if *sp.offset(1) == b'\0' as c_char {
                /* Incomplete escape sequence, expected a character afterward */
                // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid value for parameter \"%s\": \"%s\"",
                        param_name,
                        instr
                    ),
                    errdetail!("String ends unexpectedly after escape character \"%%\".")
                );
            } else {
                /* Look up placeholder character */
                let mut found: bool = false;
                let mut ap: ManuallyDrop<VaList>;

                sp = sp.offset(1);

                /* va_start(ap, letters) */
                ap = ManuallyDrop::new((*args).clone());
                let mut lp: *const c_char = letters;
                while *lp != 0 {
                    let val: *mut c_char = ap.next_arg::<*mut c_char>();

                    if *sp == *lp {
                        if !val.is_null() {
                            appendStringInfoString(&raw mut result, val);
                            found = true;
                        }
                        /* If val is NULL, we will report an error. */
                        break;
                    }
                    lp = lp.offset(1);
                }
                /* va_end(ap) */
                ManuallyDrop::drop(&mut ap);
                if !found {
                    /* Unknown placeholder */
                    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "invalid value for parameter \"%s\": \"%s\"",
                            param_name,
                            instr
                        ),
                        errdetail!(
                            "String contains unexpected placeholder \"%%%c\".",
                            *sp as c_int
                        )
                    );
                }
            }
        } else {
            appendStringInfoChar(&raw mut result, *sp);
        }
        sp = sp.offset(1);
    }

    result.data
}
