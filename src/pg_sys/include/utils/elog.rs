//! Twins of the error-reporting macros in src/include/utils/elog.h.
//!
//! C:
//! ```c
//! ereport(ERROR,
//!         (errcode(ERRCODE_DIVISION_BY_ZERO),
//!          errmsg("division by zero: %d", n)));
//! ```
//! Rust:
//! ```ignore
//! pg_func!(my_function);          /* once, at the top of the function */
//! ...
//! ereport!(ERROR,
//!          errcode(ERRCODE_DIVISION_BY_ZERO),
//!          errmsg!("division by zero: %d", n));
//! ```
//!
//! Differences from the C to keep in mind:
//!
//! * The functions that take a format string (errmsg, errdetail, errhint,
//!   ...) are used through the macro of the same name, which checks the
//!   arguments against the format at compile time (see printf.rs).  The
//!   format is a plain string literal; the macro adds the terminating NUL.
//!   Message text must be byte-for-byte what the C has.
//!
//! * C passes `__func__` to errfinish().  Rust has no equivalent, so every
//!   function that reports an error starts with `pg_func!(name)`, giving the
//!   name the C function has.
//!
//! * `ereport!(ERROR, ...)`, and likewise FATAL and PANIC, has type `!`, so
//!   it can end a function the way the C does.  The level must be written as
//!   that bare word for this to apply.
//!
//! ereport(ERROR) leaves by longjmp().  No value with a destructor may be
//! live at a point that can raise an error; see port/RULES.md.
//!
//! PG_TRY / PG_CATCH / PG_FINALLY / PG_END_TRY are at the end of this file.

use core::ffi::*;

use crate::*;

/// `#define TEXTDOMAIN NULL`
pub const TEXTDOMAIN: *const c_char = core::ptr::null();

/// Macro for packing SQLSTATE codes into an int.
///
/// `#define PGSIXBIT(ch) (((ch) - '0') & 0x3F)`
///
/// The C applies it to a `char`, promoted to int; the caller writes the
/// conversion (`ch as c_int`).  The subtraction cannot overflow for a value
/// of a char.
#[inline(always)]
pub fn PGSIXBIT(ch: c_int) -> c_int {
    (ch - b'0' as c_int) & 0x3F
}

/// ```c
/// #define MAKE_SQLSTATE(ch1,ch2,ch3,ch4,ch5)    \
///     (PGSIXBIT(ch1) + (PGSIXBIT(ch2) << 6) + (PGSIXBIT(ch3) << 12) + \
///      (PGSIXBIT(ch4) << 18) + (PGSIXBIT(ch5) << 24))
/// ```
///
/// An int.  Each PGSIXBIT() is at most 0x3F, so the sum is at most
/// 0x3FFFFFFF and neither a shift nor an addition can overflow.
#[inline(always)]
pub fn MAKE_SQLSTATE(ch1: c_int, ch2: c_int, ch3: c_int, ch4: c_int, ch5: c_int) -> c_int {
    PGSIXBIT(ch1)
        + (PGSIXBIT(ch2) << 6)
        + (PGSIXBIT(ch3) << 12)
        + (PGSIXBIT(ch4) << 18)
        + (PGSIXBIT(ch5) << 24)
}

/// Declare the name the enclosing function has in C, for error reports.
#[macro_export]
macro_rules! pg_func {
    ($name:ident) => {
        #[allow(dead_code)]
        const __PG_FUNC__: *const ::core::ffi::c_char =
            ::core::concat!(::core::stringify!($name), "\0")
                .as_ptr()
                .cast();
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __ereport_noreturn {
    ($elevel:expr, $($aux:expr),+) => {{
        if $crate::errstart_cold($elevel, $crate::TEXTDOMAIN) {
            $( $aux; )+
            $crate::errfinish(
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
        $crate::pg_unreachable()
    }};
}

/// ereport
///
/// Report an error, warning or other message.  See the module comment.
#[macro_export]
macro_rules! ereport {
    (ERROR, $($aux:expr),+ $(,)?) => {
        $crate::__ereport_noreturn!($crate::ERROR, $($aux),+)
    };
    (FATAL, $($aux:expr),+ $(,)?) => {
        $crate::__ereport_noreturn!($crate::FATAL, $($aux),+)
    };
    (PANIC, $($aux:expr),+ $(,)?) => {
        $crate::__ereport_noreturn!($crate::PANIC, $($aux),+)
    };
    ($elevel:expr, $($aux:expr),+ $(,)?) => {{
        let __elevel: ::core::ffi::c_int = $elevel;
        if $crate::errstart(__elevel, $crate::TEXTDOMAIN) {
            $( $aux; )+
            $crate::errfinish(
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
        if __elevel >= $crate::ERROR {
            $crate::pg_unreachable()
        }
    }};
}

/// elog
///
/// `#define elog(elevel, ...) ereport(elevel, errmsg_internal(__VA_ARGS__))`
#[macro_export]
macro_rules! elog {
    (ERROR, $($fmt:tt)+) => {
        $crate::ereport!(ERROR, $crate::errmsg_internal!($($fmt)+))
    };
    (FATAL, $($fmt:tt)+) => {
        $crate::ereport!(FATAL, $crate::errmsg_internal!($($fmt)+))
    };
    (PANIC, $($fmt:tt)+) => {
        $crate::ereport!(PANIC, $crate::errmsg_internal!($($fmt)+))
    };
    ($elevel:expr, $($fmt:tt)+) => {
        $crate::ereport!($elevel, $crate::errmsg_internal!($($fmt)+))
    };
}

/// errsave
///
/// Report a "soft" error: one that is stored in `context` if that is an
/// ErrorSaveContext, and thrown like ereport(ERROR) otherwise.
#[macro_export]
macro_rules! errsave {
    ($context:expr, $($aux:expr),+ $(,)?) => {{
        let __context: *mut $crate::Node = $context;
        if $crate::errsave_start(__context, $crate::TEXTDOMAIN) {
            $( $aux; )+
            $crate::errsave_finish(
                __context,
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
    }};
}

/// ereturn
///
/// "ereturn(context, dummy_value, ...);" is exactly the same as
/// "errsave(context, ...); return dummy_value;".
#[macro_export]
macro_rules! ereturn {
    ($context:expr, $dummy_value:expr, $($aux:expr),+ $(,)?) => {{
        $crate::errsave!($context, $($aux),+);
        return $dummy_value;
    }};
}

/// Defines a macro that calls the elog.h function of the same name with a
/// format string checked at compile time.
macro_rules! format_function {
    ($d:tt $($name:ident),+) => {
        $(
            #[macro_export]
            macro_rules! $name {
                ($d($d args:tt)+) => {
                    $crate::__pg_printf!(($crate::$name) () $d($d args)+)
                };
            }
        )+
    };
}

format_function!($
    errmsg,
    errmsg_internal,
    errdetail,
    errdetail_internal,
    errdetail_log,
    errhint,
    errhint_internal,
    errcontext_msg,
    write_stderr
);

/// Calls an elog.h function that takes a singular and a plural format
/// string and a count, `f(fmt_singular, fmt_plural, n, ...)`, checking the
/// arguments against both formats at compile time: the plural one decides
/// how each argument is passed, the singular one must accept the same
/// arguments.  The count is passed as written; the caller converts it to
/// unsigned long, as the C's call does implicitly.
#[macro_export]
#[doc(hidden)]
macro_rules! __pg_printf_plural {
    (@go ($f:path) ($s:expr, $p:expr, $n:expr) ($idx:expr) ($($done:expr,)*)) => {
        $f($s, $p, $n, $($done,)*)
    };
    (@go ($f:path) ($s:expr, $p:expr, $n:expr) ($idx:expr) ($($done:expr,)*)
     $head:expr $(, $rest:expr)*) => {
        $crate::__pg_printf_plural!(@go ($f) ($s, $p, $n) ($idx + 1usize)
            (
                $($done,)*
                <_ as $crate::printf::PrintfArg<{ __PG_FMT.kinds[$idx] }>>::into_abi($head),
            )
            $($rest),*)
    };
    (($f:path) $fmt_singular:literal, $fmt_plural:literal, $n:expr $(, $arg:expr)* $(,)?) => {{
        const __PG_FMT: $crate::printf::Parsed = $crate::printf::parse($fmt_plural);
        const _: () = $crate::printf::check_count(
            &__PG_FMT,
            0usize $(+ $crate::__pg_one!($arg))*,
        );
        /* the singular format, checked against the same arguments; never run */
        if false {
            $crate::__pg_printf!(($crate::errmsg_internal) () $fmt_singular $(, $arg)*);
        }
        $crate::__pg_printf_plural!(@go ($f)
            (
                ::core::concat!($fmt_singular, "\0").as_ptr().cast::<::core::ffi::c_char>(),
                ::core::concat!($fmt_plural, "\0").as_ptr().cast::<::core::ffi::c_char>(),
                $n
            )
            (0usize) () $($arg),*)
    }};
}

/// `errmsg_plural!("singular", "plural", n as c_ulong, args...)`
#[macro_export]
macro_rules! errmsg_plural {
    ($($args:tt)+) => {
        $crate::__pg_printf_plural!(($crate::errmsg_plural) $($args)+)
    };
}

/// `errdetail_plural!("singular", "plural", n as c_ulong, args...)`
#[macro_export]
macro_rules! errdetail_plural {
    ($($args:tt)+) => {
        $crate::__pg_printf_plural!(($crate::errdetail_plural) $($args)+)
    };
}

/// `errdetail_log_plural!("singular", "plural", n as c_ulong, args...)`
#[macro_export]
macro_rules! errdetail_log_plural {
    ($($args:tt)+) => {
        $crate::__pg_printf_plural!(($crate::errdetail_log_plural) $($args)+)
    };
}

/// `errhint_plural!("singular", "plural", n as c_ulong, args...)`
#[macro_export]
macro_rules! errhint_plural {
    ($($args:tt)+) => {
        $crate::__pg_printf_plural!(($crate::errhint_plural) $($args)+)
    };
}

/// `#define errcontext set_errcontext_domain(TEXTDOMAIN), errcontext_msg`
///
/// A comma expression in C: its value is errcontext_msg()'s.  The format is
/// checked as errcontext_msg!'s is.
#[macro_export]
macro_rules! errcontext {
    ($($args:tt)+) => {{
        $crate::set_errcontext_domain($crate::TEXTDOMAIN);
        $crate::errcontext_msg!($($args)+)
    }};
}

/*
 * PG_TRY / PG_CATCH / PG_FINALLY / PG_END_TRY
 *
 * Rust cannot call sigsetjmp() soundly, so the sigsetjmp() stays in C, in
 * pg_rust_try() (src/pg_sys/pg_rust_try.c), which runs the real PG_TRY
 * macros around a call to the body of the TRY block.  Here the body is a
 * closure; the handler or cleanup code stays inline in the enclosing
 * function.  C:
 *
 *		PG_TRY();
 *		{
 *			... body ...
 *		}
 *		PG_CATCH();
 *		{
 *			... handler ...
 *		}
 *		PG_END_TRY();
 *
 * Rust:
 *
 *		let mut pg_try = PG_TRY(|| {
 *			... body ...
 *		});
 *		if PG_CATCH(&mut pg_try) {
 *			... handler ...
 *		}
 *		PG_END_TRY(pg_try);
 *
 * and with PG_FINALLY:
 *
 *		let mut pg_try = PG_TRY(|| {
 *			... body ...
 *		});
 *		PG_FINALLY(&mut pg_try);
 *		{
 *			... cleanup ...
 *		}
 *		PG_END_TRY(pg_try);
 *
 * What each step does to PG_exception_stack and error_context_stack is
 * what the C macros do: both are restored before the handler or cleanup
 * runs, on either path, and again by PG_END_TRY.  PG_END_TRY re-throws an
 * error the body raised unless PG_CATCH took it.
 *
 * The closure captures the enclosing function's locals by reference.  The
 * C has to declare "volatile" any local that the body modifies and the
 * handler reads; the Rust form needs no volatile, provided the rules in
 * port/RULES.md (section 7) are kept.  The reason is in pg_try_body().
 */

/// The state of one PG_TRY block: what the C macros keep in their
/// `_save_exception_stack`, `_save_context_stack` and `_do_rethrow` locals.
///
/// Returned by PG_TRY(), and handed to PG_CATCH() or PG_FINALLY() and then
/// to PG_END_TRY().  It holds two pointers and three flags and has no
/// destructor.  It is deliberately not `Copy`: PG_END_TRY() takes it by
/// value, so ending a block twice, or using it after its end, does not
/// compile.  A block with no PG_END_TRY() at all still compiles;
/// port/tools/try-audit.py, part of the gate, rejects that.
#[must_use = "a PG_TRY needs a PG_CATCH or PG_FINALLY and a PG_END_TRY"]
pub struct PgTry {
    save_exception_stack: *mut sigjmp_buf,
    save_context_stack: *mut ErrorContextCallback,
    /// The body raised an error (the C takes the sigsetjmp() else branch).
    raised: bool,
    /// PG_CATCH() was used.
    catch: bool,
    /// PG_FINALLY() was used.
    finally: bool,
}

/// PG_TRY
///
/// Runs `body` with an error handler set up, as the code between PG_TRY()
/// and PG_CATCH() or PG_FINALLY() runs in C.  On return, on either path,
/// PG_exception_stack and error_context_stack have the values they had on
/// entry.  If the body raised an error, it is still the current error, as
/// it is at the start of a C PG_CATCH() block.
///
/// The body is one closure, written in place.  It must not contain
/// `return`, `?` or a `break` or `continue` out of it, which the C forbids
/// as well.  An error raised in it reports the enclosing function's name
/// (its `pg_func!`).
#[inline(always)]
pub unsafe fn PG_TRY<F: FnMut()>(mut body: F) -> PgTry {
    /* the values pg_rust_try() saves too: nothing runs in between */
    let save_exception_stack = PG_exception_stack;
    let save_context_stack = error_context_stack;
    let raised = pg_rust_try(Some(pg_try_body::<F>), (&raw mut body).cast());
    PgTry {
        save_exception_stack,
        save_context_stack,
        raised,
        catch: false,
        finally: false,
    }
}

/// Calls the body of a PG_TRY block on behalf of pg_rust_try(), and each of
/// the two closures of sigsetjmp_block() and sigsetjmp_if_else() on behalf
/// of their C halves.
///
/// The closure is reached through a raw pointer and called by `&mut`, never
/// moved and called by value.  This matters.  A closure called by value
/// receives its captures as function parameters; a captured `&mut` then
/// carries LLVM's `noalias`, which lets LLVM assume that no function the
/// body calls can see the captured local.  It may then keep the local in a
/// register across a call that raises, or delete a store the handler should
/// see: for `x = 1; may_raise(); x = 2;` it deletes `x = 1`.  Called by
/// `&mut`, only the pointer to the closure is a parameter; each captured
/// reference is loaded from the closure, and LLVM must assume that any C
/// function the body calls can read and write what it points to.  Every
/// store the body itself makes to a captured local then reaches memory
/// before the next call, as for a volatile local in C.
///
/// That holds only for stores written in the body itself.  Two things undo
/// it, and port/RULES.md (section 7) forbids both.  A `move` closure writes
/// to its own copies of the locals, so the handler sees the old values.  And
/// a `&mut` to a captured local handed to a Rust function or method (written
/// `&mut x`, or implied by calling a `&mut self` method on it) is a `noalias`
/// parameter again inside that callee, with the same lost stores.
unsafe extern "C" fn pg_try_body<F: FnMut()>(arg: *mut c_void) {
    let body = arg.cast::<F>();
    (*body)();
}

/// PG_CATCH
///
/// True if the body raised an error; the handler is the block of the `if`
/// this is the condition of.  The error is then still current: the handler
/// re-throws it with PG_RE_THROW(), or copies it with CopyErrorData() and
/// clears it with FlushErrorState(), or aborts the (sub)transaction, as in
/// C.
#[inline(always)]
pub unsafe fn PG_CATCH(pg_try: &mut PgTry) -> bool {
    Assert!(!pg_try.catch && !pg_try.finally);
    pg_try.catch = true;
    pg_try.raised
}

/// PG_FINALLY
///
/// Marks the start of cleanup code that runs whether or not the body
/// raised an error.  PG_END_TRY() re-throws the error after it.
#[inline(always)]
pub unsafe fn PG_FINALLY(pg_try: &mut PgTry) {
    Assert!(!pg_try.catch && !pg_try.finally);
    pg_try.finally = true;
}

/// PG_END_TRY
///
/// After the PG_CATCH() handler or PG_FINALLY() cleanup: re-throws the
/// body's error if PG_CATCH() did not take it, then restores
/// PG_exception_stack and error_context_stack as the C macro does.
#[inline(always)]
pub unsafe fn PG_END_TRY(pg_try: PgTry) {
    Assert!(pg_try.catch || pg_try.finally);
    /* the C's _do_rethrow, which only PG_FINALLY sets */
    if pg_try.raised && !pg_try.catch {
        PG_RE_THROW();
    }
    PG_exception_stack = pg_try.save_exception_stack;
    error_context_stack = pg_try.save_context_stack;
}

/// PG_RE_THROW
///
/// `#define PG_RE_THROW()  pg_re_throw()`
///
/// pg_re_throw() is declared pg_noreturn, but bindgen does not always carry
/// that over (it does not here, on macOS); the allow keeps this compiling
/// cleanly whether or not the binding returns `!`.
#[inline(always)]
#[allow(unreachable_code)]
pub unsafe fn PG_RE_THROW() -> ! {
    pg_re_throw();
    pg_unreachable()
}

/*
 * The sigsetjmp() block at the bottom of the exception stack
 *
 * The main function of a postmaster child (walwriter.c, bgwriter.c,
 * checkpointer.c, autovacuum.c, bgworker.c, walsummarizer.c, slotsync.c,
 * method_worker.c, postgres.c) does not use PG_TRY: it calls sigsetjmp()
 * itself, so that an error during error recovery still has a handler.
 * Rust cannot call sigsetjmp(), so it stays in C, in
 * pg_rust_sigsetjmp_block() (src/pg_sys/pg_rust_try.c), and the two parts
 * of the C, the recovery code and the rest of the function, are closures.
 * C:
 *
 *		sigjmp_buf	local_sigjmp_buf;
 *		...
 *		if (sigsetjmp(local_sigjmp_buf, 1) != 0)
 *		{
 *			... recovery ...
 *		}
 *
 *		PG_exception_stack = &local_sigjmp_buf;
 *		... rest of the function ...
 *
 * Rust:
 *
 *		sigsetjmp_block(
 *			|| {
 *				... recovery ...
 *			},
 *			|| {
 *				/* PG_exception_stack = &local_sigjmp_buf; is sigsetjmp_block's */
 *				... rest of the function ...
 *			},
 *		);
 *
 * pgarch.c has an if/else instead, whose recovery does not go back to the
 * code it interrupted; that is sigsetjmp_if_else():
 *
 *		if (sigsetjmp(local_sigjmp_buf, 1) != 0)
 *		{
 *			... recovery ...
 *		}
 *		else
 *		{
 *			PG_exception_stack = &local_sigjmp_buf;
 *			... body ...
 *		}
 *
 *		sigsetjmp_if_else(
 *			|| {
 *				... recovery ...
 *			},
 *			|| {
 *				/* PG_exception_stack = &local_sigjmp_buf; is sigsetjmp_if_else's */
 *				... body ...
 *			},
 *		);
 *
 * The closures capture the enclosing function's locals as PG_TRY's body
 * does, under the same conditions, and one more: a local that both
 * closures use, and that either of them writes, is reached in both through
 * a raw pointer, and so is a local whose address C holds during the call
 * (port/RULES.md, section 7).
 */

/// The sigsetjmp() block at the bottom of the exception stack:
///
/// ```c
/// if (sigsetjmp(local_sigjmp_buf, 1) != 0)
/// {
///     recovery
/// }
///
/// PG_exception_stack = &local_sigjmp_buf;
/// rest
/// ```
///
/// ```ignore
/// sigsetjmp_block(
///     || {
///         recovery
///     },
///     || {
///         rest
///     },
/// );
/// ```
///
/// `rest` is called first, with PG_exception_stack pointing at a buffer in
/// pg_rust_sigsetjmp_block()'s frame.  Each error raised while it points
/// there (in `rest`, or in `recovery` itself) comes back with the signal
/// mask restored to the one in force at this call, runs `recovery` from its
/// start, and then, if `recovery` returns, `rest` again from its start, as
/// the C goes on to the statements after the block.  If `rest` returns,
/// this returns; the call must then be the last statement of the enclosing
/// function, since PG_exception_stack points into a frame that is gone.
///
/// Neither closure may contain `return`, `?` or a `break` or `continue` out
/// of it.  An error raised in either reports the enclosing function's name
/// (its `pg_func!`).
#[inline(always)]
pub unsafe fn sigsetjmp_block<R: FnMut(), F: FnMut()>(mut recovery: R, mut rest: F) {
    pg_rust_sigsetjmp_block(
        Some(pg_try_body::<R>),
        (&raw mut recovery).cast(),
        Some(pg_try_body::<F>),
        (&raw mut rest).cast(),
    );
}

/// The if/else form of the same block (pgarch.c):
///
/// ```c
/// if (sigsetjmp(local_sigjmp_buf, 1) != 0)
/// {
///     recovery
/// }
/// else
/// {
///     PG_exception_stack = &local_sigjmp_buf;
///     body
/// }
/// ```
///
/// ```ignore
/// sigsetjmp_if_else(
///     || {
///         recovery
///     },
///     || {
///         body
///     },
/// );
/// ```
///
/// `body` is called with PG_exception_stack pointing at a buffer in
/// pg_rust_sigsetjmp_if_else()'s frame.  An error raised while it points
/// there comes back with the signal mask restored to the one in force at
/// this call and runs `recovery` from its start (again, for an error raised
/// in `recovery`); when `recovery` returns, this returns, and `body` is not
/// called again.  Either block must leave PG_exception_stack pointing
/// elsewhere before it returns, as pgarch.c's do.
///
/// The closures are written as for sigsetjmp_block().
#[inline(always)]
pub unsafe fn sigsetjmp_if_else<R: FnMut(), F: FnMut()>(mut recovery: R, mut body: F) {
    pg_rust_sigsetjmp_if_else(
        Some(pg_try_body::<R>),
        (&raw mut recovery).cast(),
        Some(pg_try_body::<F>),
        (&raw mut body).cast(),
    );
}

/* added by el1 */

/// Macro for unpacking SQLSTATE codes.
///
/// `#define PGUNSIXBIT(val) (((val) & 0x3F) + '0')`
///
/// An int, applied to an int; the caller converts it where the C assigns it
/// to a `char`.  The sum is at most 0x3F + '0', so it cannot overflow.
#[inline(always)]
pub fn PGUNSIXBIT(val: c_int) -> c_int {
    (val & 0x3F) + b'0' as c_int
}

unsafe extern "C" {
    /// ```c
    /// extern void vwrite_stderr(const char *fmt, va_list ap) pg_attribute_printf(1, 0);
    /// ```
    ///
    /// Bound by hand (the name is in BLOCKLIST in build.rs) with the C
    /// `va_list` as `core::ffi::VaList`, as appendStringInfoVA is (see
    /// include/lib/stringinfo.rs).  utils/error/elog.rs defines it with the
    /// same type, which its pg_check_decl! ties to this declaration; nothing
    /// checks this declaration against the header, its reviewer does.
    pub fn vwrite_stderr(fmt: *const c_char, ap: VaList<'_>);
}

/* added by c3 */

/// The `sigsetjmp()` of `pg_get_line_append()` (src/common/pg_get_line.c),
/// into a buffer that its caller owns: `PromptInterruptContext.jmpbuf`, which
/// the caller's SIGINT handler `siglongjmp()`s to while
/// `*(prompt_ctx->enabled)` is true.  Not PG_exception_stack, and not an
/// error: the jump is the caller's own way of cancelling a read.
///
/// ```ignore
/// if sigsetjmp_into((*prompt_ctx).jmpbuf, || {
///     body
/// }) {
///     what the C does when sigsetjmp() returns nonzero
/// }
/// ```
///
/// The C sets the buffer and then runs the body in the same frame; here
/// `pg_rust_sigsetjmp_into()` (src/pg_sys/pg_rust_try.c) sets it and calls
/// `body`, and the result is false when `body` returns, true when control
/// came back through the buffer (the signal mask restored to the one in
/// force at this call, as `sigsetjmp(..., 1)` saves it).  The jump abandons
/// the activations of `body` and of what it called, as an error does a
/// `PG_TRY` body's, and it can only start inside a C call the body makes
/// (`fgets()`), the one place the body lets the handler jump.  So the
/// closure is under the same conditions as a `PG_TRY` body (port/RULES.md,
/// section 7): no `move`, no `return`, `break` or `continue` out of it, and
/// no `&mut` to a captured local handed to a Rust function in it;
/// `port/tools/try-audit.py` checks the spelling.
#[must_use = "true when control came back through the buffer: the C's code after the jump is the block of the `if`"]
#[inline(always)]
pub unsafe fn sigsetjmp_into<F: FnMut()>(jmpbuf: *mut c_void, mut body: F) -> bool {
    pg_rust_sigsetjmp_into(jmpbuf, Some(pg_try_body::<F>), (&raw mut body).cast())
}

/* added by pe1 */

/// ```c
/// /* These macros depend on the fact that '0' becomes a zero in PGSIXBIT */
/// #define ERRCODE_TO_CATEGORY(ec)  ((ec) & ((1 << 12) - 1))
/// ```
///
/// Every caller passes an int (an `ErrorData.sqlerrcode` or a condition's
/// `sqlerrstate`), so the twin computes in int, as the C does for them.
#[inline(always)]
pub fn ERRCODE_TO_CATEGORY(ec: c_int) -> c_int {
    ec & ((1 << 12) - 1)
}

/// ```c
/// #define ERRCODE_IS_CATEGORY(ec)  (((ec) & ~((1 << 12) - 1)) == 0)
/// ```
///
/// The C's `==` gives an int that is 0 or 1; the twin returns it as a bool.
#[inline(always)]
pub fn ERRCODE_IS_CATEGORY(ec: c_int) -> bool {
    (ec & !((1 << 12) - 1)) == 0
}
