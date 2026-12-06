//! Twins of the static inline functions of src/include/libpq/libpq-be-fe.h
//! that libpqwalreceiver.c uses: the memory-context-safe wrapper of a
//! PGresult.
//!
//! The header ends with
//!
//! ```c
//! #define PGresult libpqsrv_PGresult
//! #define PQclear libpqsrv_PQclear
//! #define PQgetResult libpqsrv_PQgetResult
//! #define PQresultStatus libpqsrv_PQresultStatus
//! #define PQresultErrorMessage libpqsrv_PQresultErrorMessage
//! #define PQresultErrorField libpqsrv_PQresultErrorField
//! #define PQcmdStatus libpqsrv_PQcmdStatus
//! #define PQntuples libpqsrv_PQntuples
//! #define PQnfields libpqsrv_PQnfields
//! #define PQgetvalue libpqsrv_PQgetvalue
//! #define PQgetlength libpqsrv_PQgetlength
//! #define PQgetisnull libpqsrv_PQgetisnull
//! #define PQfname libpqsrv_PQfname
//! #define PQcmdTuples libpqsrv_PQcmdTuples
//! ```
//!
//! so that in the C of a module that includes it, each of those names is
//! the wrapper.  The Rust calls the wrapper by its own name: where the C
//! writes `PQclear(res)`, the port writes `libpqsrv_PQclear(res)`, and
//! `PGresult` is `libpqsrv_PGresult`.  Inside the header's own functions,
//! above the defines, the names are libpq's, and so they are here
//! (pg_sys::libpq_fe).  Only the functions the module uses have twins.

use core::ffi::{c_char, c_int, c_void};
use core::ptr;

use pg_sys::libpq_fe::*;
use pg_sys::*;

/// Wrap the given PGresult in a libpqsrv_PGresult object, so that it will
/// go away automatically if the current memory context is reset or deleted.
///
/// To avoid potential memory leaks, backend code must always apply this
/// immediately to the output of any PGresult-yielding libpq function.
#[inline]
pub unsafe fn libpqsrv_PQwrap(res: *mut PGresult) -> *mut libpqsrv_PGresult {
    pg_func!(libpqsrv_PQwrap);
    let bres: *mut libpqsrv_PGresult;
    let ctx: MemoryContext = CurrentMemoryContext;

    /* We pass through a NULL result as-is, since there's nothing to free */
    if res.is_null() {
        return ptr::null_mut();
    }
    /* Attempt to allocate the wrapper ... this had better not throw error */
    bres = MemoryContextAllocExtended(ctx, size_of::<libpqsrv_PGresult>(), MCXT_ALLOC_NO_OOM)
        as *mut libpqsrv_PGresult;
    /* If we failed to allocate a wrapper, free the PGresult before failing */
    if bres.is_null() {
        PQclear(res);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }
    /* Okay, set up the wrapper */
    (*bres).res = res;
    (*bres).ctx = ctx;
    /*
     * bres->cb.func = (MemoryContextCallbackFunction) PQclear;
     *
     * void PQclear(PGresult *res) as void (*)(void *arg): the two differ
     * only in what the pointer parameter points to.
     */
    (*bres).cb.func = core::mem::transmute::<
        unsafe extern "C" fn(*mut PGresult),
        MemoryContextCallbackFunction,
    >(PQclear);
    (*bres).cb.arg = res as *mut c_void;
    MemoryContextRegisterResetCallback(ctx, &raw mut (*bres).cb);
    return bres;
}

/// Free a wrapped PGresult, after detaching it from the memory context.
/// Like PQclear(), allow the argument to be NULL.
#[inline]
pub unsafe fn libpqsrv_PQclear(bres: *mut libpqsrv_PGresult) {
    if !bres.is_null() {
        MemoryContextUnregisterResetCallback((*bres).ctx, &raw mut (*bres).cb);
        PQclear((*bres).res);
        pfree(bres as *mut c_void);
    }
}

/// Convenience wrapper for PQgetResult.
///
/// We could supply wrappers for other PGresult-returning functions too,
/// but at present there's no need.
#[inline]
pub unsafe fn libpqsrv_PQgetResult(conn: *mut PGconn) -> *mut libpqsrv_PGresult {
    return libpqsrv_PQwrap(PQgetResult(conn));
}

/*
 * Accessor functions for libpqsrv_PGresult.  While it's not necessary to use
 * these, they emulate the behavior of the underlying libpq functions when
 * passed a NULL pointer.  This is particularly important for PQresultStatus,
 * which is often the first check on a result.
 */

#[inline]
pub unsafe fn libpqsrv_PQresultStatus(res: *const libpqsrv_PGresult) -> ExecStatusType {
    if res.is_null() {
        return PGRES_FATAL_ERROR;
    }
    return PQresultStatus((*res).res);
}

#[inline]
pub unsafe fn libpqsrv_PQresultErrorField(
    res: *const libpqsrv_PGresult,
    fieldcode: c_int,
) -> *mut c_char {
    if res.is_null() {
        return ptr::null_mut();
    }
    return PQresultErrorField((*res).res, fieldcode);
}

#[inline]
pub unsafe fn libpqsrv_PQntuples(res: *const libpqsrv_PGresult) -> c_int {
    if res.is_null() {
        return 0;
    }
    return PQntuples((*res).res);
}

#[inline]
pub unsafe fn libpqsrv_PQnfields(res: *const libpqsrv_PGresult) -> c_int {
    if res.is_null() {
        return 0;
    }
    return PQnfields((*res).res);
}

#[inline]
pub unsafe fn libpqsrv_PQgetvalue(
    res: *const libpqsrv_PGresult,
    tup_num: c_int,
    field_num: c_int,
) -> *mut c_char {
    if res.is_null() {
        return ptr::null_mut();
    }
    return PQgetvalue((*res).res, tup_num, field_num);
}

#[inline]
pub unsafe fn libpqsrv_PQgetlength(
    res: *const libpqsrv_PGresult,
    tup_num: c_int,
    field_num: c_int,
) -> c_int {
    if res.is_null() {
        return 0;
    }
    return PQgetlength((*res).res, tup_num, field_num);
}

#[inline]
pub unsafe fn libpqsrv_PQgetisnull(
    res: *const libpqsrv_PGresult,
    tup_num: c_int,
    field_num: c_int,
) -> c_int {
    if res.is_null() {
        return 1; /* pretend it is null */
    }
    return PQgetisnull((*res).res, tup_num, field_num);
}

#[inline]
pub unsafe fn libpqsrv_PQfname(res: *const libpqsrv_PGresult, field_num: c_int) -> *mut c_char {
    if res.is_null() {
        return ptr::null_mut();
    }
    return PQfname((*res).res, field_num);
}
