//! Twins of the macros in src/include/storage/ipc.h.

use core::ffi::*;

use crate::*;

/// PG_ENSURE_ERROR_CLEANUP / PG_END_ENSURE_ERROR_CLEANUP
///
/// Runs `body` so that `cleanup_function(0, arg)` is called both if it
/// raises an error (the error is then re-thrown) and if the backend exits
/// (FATAL or proc_exit) while it runs.  The C writes this as two macros
/// around a block:
///
/// ```c
/// #define PG_ENSURE_ERROR_CLEANUP(cleanup_function, arg)  \
///     do { \
///         before_shmem_exit(cleanup_function, arg); \
///         PG_TRY()
///
/// #define PG_END_ENSURE_ERROR_CLEANUP(cleanup_function, arg)  \
///         cancel_before_shmem_exit(cleanup_function, arg); \
///         PG_CATCH(); \
///         { \
///             cancel_before_shmem_exit(cleanup_function, arg); \
///             cleanup_function (0, arg); \
///             PG_RE_THROW(); \
///         } \
///         PG_END_TRY(); \
///     } while (0)
/// ```
///
/// The Rust form is one call, with the block between the two macros as a
/// closure written in place:
///
/// ```ignore
/// PG_ENSURE_ERROR_CLEANUP(Some(cleanup), PointerGetDatum(&raw const params), || {
///     body;
/// });
/// ```
///
/// `cleanup_function` and `arg` are those of both C macros, which callers
/// always give the same.  The C evaluates them several times; here they are
/// evaluated once, which is the same, since the C's header asks callers
/// for arguments without side effects.
///
/// `body` runs as the body of a PG_TRY block (it is called from inside
/// one, by `&mut`, as PG_TRY calls its own closure), so everything
/// port/RULES.md section 7 says of a PG_TRY body applies to it:
///
/// - It must not contain `return`, `?`, or a `break` or `continue` to a
///   loop outside it; a `return` would end the body as if it had finished,
///   and the cleanup would be cancelled.
/// - Every local of the caller that the body writes must be declared with
///   an initializer (a C local first assigned in the body gets the zero
///   value).
/// - The closure must not be a `move` closure: it would write to its own
///   copies of the locals.
/// - Inside the body, no `&mut` to such a local, or to any part of it,
///   may reach a Rust function or method (written out, or implied by a
///   `&mut self` method call); use `&raw mut` instead.
///
/// port/tools/try-audit.py checks the PG_TRY block here, not the callers'
/// closures: the reviewer checks those by hand.
#[inline(always)]
pub unsafe fn PG_ENSURE_ERROR_CLEANUP<F: FnMut()>(
    cleanup_function: pg_on_exit_callback,
    arg: Datum,
    mut body: F,
) {
    before_shmem_exit(cleanup_function, arg);
    let mut pg_try = PG_TRY(|| {
        body();
        cancel_before_shmem_exit(cleanup_function, arg);
    });
    if PG_CATCH(&mut pg_try) {
        cancel_before_shmem_exit(cleanup_function, arg);
        cleanup_function.unwrap_unchecked()(0 as c_int, arg);
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);
}
