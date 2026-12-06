/*-------------------------------------------------------------------------
 *
 * be-gssapi-common.rs
 *     Common code for GSSAPI authentication and encryption
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *       src/backend/libpq/be-gssapi-common.rs
 *
 * Ported from be-gssapi-common.c.  Compiled where the C is, under
 * ENABLE_GSS (crate.rs).  The GSSAPI functions, types and constants come
 * from the bindings of <gssapi/gssapi.h> and <gssapi/gssapi_ext.h>
 * (libpq/pg-gssapi.h); GSS_C_NO_OID and GSS_C_NULL_OID, casts of 0 to a
 * pointer, have twins in pg_sys's libc.rs.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::{GSS_C_NO_OID, GSS_C_NULL_OID, memcpy};
use pg_sys::*;

pg_check_decl!(pg_GSS_error(_, _, _));
pg_check_decl!(pg_store_delegated_credential(_));

/*
 * Fetch all errors of a specific type and append to "s" (buffer of size len).
 * If we obtain more than one string, separate them with spaces.
 * Call once for GSS_CODE and once for MECH_CODE.
 */
unsafe fn pg_GSS_error_int(s: *mut c_char, len: usize, stat: OM_uint32, type_: c_int) {
    pg_func!(pg_GSS_error_int);
    let mut gmsg: MaybeUninit<gss_buffer_desc> = MaybeUninit::uninit();
    let mut i: usize = 0;
    let mut lmin_s: OM_uint32 = 0;
    let mut msg_ctx: OM_uint32 = 0;

    loop {
        if gss_display_status(
            &raw mut lmin_s,
            stat,
            type_,
            GSS_C_NO_OID,
            &raw mut msg_ctx,
            gmsg.as_mut_ptr(),
        ) != GSS_S_COMPLETE as OM_uint32
        {
            break;
        }
        if i > 0 {
            if i < len {
                *s.add(i) = b' ' as c_char;
            }
            i = i.wrapping_add(1);
        }
        if i < len {
            memcpy(
                s.add(i) as *mut c_void,
                (*gmsg.as_ptr()).value,
                Min(len - i, (*gmsg.as_ptr()).length),
            );
        }
        /* lengths come from the GSSAPI library: size_t arithmetic, as the C's */
        i = i.wrapping_add((*gmsg.as_ptr()).length);
        gss_release_buffer(&raw mut lmin_s, gmsg.as_mut_ptr());
        if msg_ctx == 0 {
            break;
        }
    }

    /* add nul termination */
    if i < len {
        *s.add(i) = 0;
    } else {
        elog!(COMMERROR, "incomplete GSS error report");
        *s.add(len - 1) = 0;
    }
}

/*
 * Report the GSSAPI error described by maj_stat/min_stat.
 *
 * errmsg should be an already-translated primary error message.
 * The GSSAPI info is appended as errdetail.
 *
 * The error is always reported with elevel COMMERROR; we daren't try to
 * send it to the client, as that'd likely lead to infinite recursion
 * when elog.c tries to write to the client.
 *
 * To avoid memory allocation, total error size is capped (at 128 bytes for
 * each of major and minor).  No known mechanisms will produce error messages
 * beyond this cap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_GSS_error(
    errmsg: *const c_char,
    maj_stat: OM_uint32,
    min_stat: OM_uint32,
) {
    pg_func!(pg_GSS_error);
    let mut msg_major: [c_char; 128] = [0; 128]; /* uninitialized in the C */
    let mut msg_minor: [c_char; 128] = [0; 128]; /* uninitialized in the C */

    /* Fetch major status message */
    pg_GSS_error_int(
        msg_major.as_mut_ptr(),
        size_of::<[c_char; 128]>(),
        maj_stat,
        GSS_C_GSS_CODE,
    );

    /* Fetch mechanism minor status message */
    pg_GSS_error_int(
        msg_minor.as_mut_ptr(),
        size_of::<[c_char; 128]>(),
        min_stat,
        GSS_C_MECH_CODE,
    );

    /*
     * errmsg_internal, since translation of the first part must be done
     * before calling this function anyway.
     */
    ereport!(
        COMMERROR,
        errmsg_internal!("%s", errmsg),
        errdetail_internal!("%s: %s", msg_major.as_ptr(), msg_minor.as_ptr())
    );
}

/*
 * Store the credentials passed in into the memory cache for later usage.
 *
 * This allows credentials to be delegated to us for us to use to connect
 * to other systems with, using, e.g. postgres_fdw or dblink.
 */
/* #define GSS_MEMORY_CACHE "MEMORY:" */
const GSS_MEMORY_CACHE: &core::ffi::CStr = c"MEMORY:";
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_store_delegated_credential(mut cred: gss_cred_id_t) {
    let mut major: OM_uint32;
    let mut minor: OM_uint32 = 0;
    let mut mech: gss_OID_set = core::ptr::null_mut();
    let mut usage: gss_cred_usage_t = 0;
    let mut cc: MaybeUninit<gss_key_value_element_desc> = MaybeUninit::uninit();
    let mut ccset: MaybeUninit<gss_key_value_set_desc> = MaybeUninit::uninit();

    (*cc.as_mut_ptr()).key = c"ccache".as_ptr();
    (*cc.as_mut_ptr()).value = GSS_MEMORY_CACHE.as_ptr();
    (*ccset.as_mut_ptr()).count = 1;
    (*ccset.as_mut_ptr()).elements = cc.as_mut_ptr();

    /* Make the delegated credential only available to current process */
    major = gss_store_cred_into(
        &raw mut minor,
        cred,
        GSS_C_INITIATE,    /* credential only used for
                            * starting libpq connection */
        GSS_C_NULL_OID,    /* store all */
        true as OM_uint32, /* overwrite */
        true as OM_uint32, /* make default */
        ccset.as_ptr(),
        &raw mut mech,
        &raw mut usage,
    );

    if major != GSS_S_COMPLETE as OM_uint32 {
        pg_GSS_error(c"gss_store_cred".as_ptr(), major, minor);
    }

    /* Credential stored, so we can release our credential handle. */
    major = gss_release_cred(&raw mut minor, &raw mut cred);
    if major != GSS_S_COMPLETE as OM_uint32 {
        pg_GSS_error(c"gss_release_cred".as_ptr(), major, minor);
    }

    /*
     * Set KRB5CCNAME for this backend, so that later calls to
     * gss_acquire_cred will find the delegated credentials we stored.
     */
    setenv(c"KRB5CCNAME".as_ptr(), GSS_MEMORY_CACHE.as_ptr(), 1);
}
