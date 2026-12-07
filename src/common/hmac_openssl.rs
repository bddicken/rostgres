/*-------------------------------------------------------------------------
 *
 * hmac_openssl.rs
 *	  Implementation of HMAC with OpenSSL.
 *
 * This should only be used if code is compiled with OpenSSL support.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/hmac_openssl.rs
 *
 * Ported from hmac_openssl.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * Meson compiles the C only when the build has OpenSSL (ssl.found(), which
 * is USE_OPENSSL); crate.rs declares this module under #[cfg(USE_OPENSSL)].
 * The calls into OpenSSL follow the OpenSSL 3 headers (the twins in
 * src/pg_sys/include/openssl/, which refuse another major version:
 * port/DECISIONS.md, 9).
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pg_hmac_create(_));
pg_check_decl!(pg_hmac_init(_, _, _));
pg_check_decl!(pg_hmac_update(_, _, _));
pg_check_decl!(pg_hmac_final(_, _, _));
pg_check_decl!(pg_hmac_free(_));
pg_check_decl!(pg_hmac_error(_));

/*
 * In backend, use an allocation in TopMemoryContext to count for resowner
 * cleanup handling if necessary.  In frontend, use malloc to be able to return
 * a failure status back to the caller.
 */
/*
 * #define USE_RESOWNER_FOR_HMAC: the server's side, which is all this port
 * has; the code under #ifdef USE_RESOWNER_FOR_HMAC is unconditional here.
 */
/* #define ALLOC(size) MemoryContextAlloc(TopMemoryContext, size) */
#[inline(always)]
unsafe fn ALLOC(size: usize) -> *mut c_void {
    MemoryContextAlloc(TopMemoryContext, size)
}
/* #define FREE(ptr) pfree(ptr) */
#[inline(always)]
unsafe fn FREE(ptr: *mut c_void) {
    pfree(ptr)
}
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/* Set of error states */
type pg_hmac_errno = c_uint;
const PG_HMAC_ERROR_NONE: pg_hmac_errno = 0;
const PG_HMAC_ERROR_DEST_LEN: pg_hmac_errno = 1;
const PG_HMAC_ERROR_OPENSSL: pg_hmac_errno = 2;

/* Internal pg_hmac_ctx structure */
/*
 * Defined in the .c file; the bindings carry it as an opaque struct,
 * pg_sys::pg_hmac_ctx.  This definition shadows it in this file, and the
 * exported functions take and return pg_sys::pg_hmac_ctx, as their
 * declarations say, and convert the pointer on the way in or out.
 */
#[repr(C)]
struct pg_hmac_ctx {
    hmacctx: *mut HMAC_CTX,
    type_: pg_cryptohash_type,
    error: pg_hmac_errno,
    errreason: *const c_char,

    resowner: ResourceOwner,
}

/* the C's layout (arm64 and x86-64, macOS and Linux) */
const _: () = assert!(size_of::<pg_hmac_ctx>() == 32);
const _: () = assert!(core::mem::offset_of!(pg_hmac_ctx, hmacctx) == 0);
const _: () = assert!(core::mem::offset_of!(pg_hmac_ctx, type_) == 8);
const _: () = assert!(core::mem::offset_of!(pg_hmac_ctx, error) == 12);
const _: () = assert!(core::mem::offset_of!(pg_hmac_ctx, errreason) == 16);
const _: () = assert!(core::mem::offset_of!(pg_hmac_ctx, resowner) == 24);

/* ResourceOwner callbacks to hold HMAC contexts */
/* static void ResOwnerReleaseHMAC(Datum res); */

static hmac_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"OpenSSL HMAC context".as_ptr(),
    release_phase: RESOURCE_RELEASE_BEFORE_LOCKS,
    release_priority: RELEASE_PRIO_HMAC_CONTEXTS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseHMAC),
    DebugPrint: None, /* the default message is fine */
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline]
unsafe fn ResourceOwnerRememberHMAC(owner: ResourceOwner, ctx: *mut pg_hmac_ctx) {
    ResourceOwnerRemember(owner, PointerGetDatum(ctx), &raw const hmac_resowner_desc);
}
#[inline]
unsafe fn ResourceOwnerForgetHMAC(owner: ResourceOwner, ctx: *mut pg_hmac_ctx) {
    ResourceOwnerForget(owner, PointerGetDatum(ctx), &raw const hmac_resowner_desc);
}

unsafe fn SSLerrmessage(ecode: c_ulong) -> *const c_char {
    if ecode == 0 {
        return null();
    }

    /*
     * This may return NULL, but we would fall back to a default error path if
     * that were the case.
     */
    ERR_reason_error_string(ecode)
}

/*
 * pg_hmac_create
 *
 * Allocate a hash context.  Returns NULL on failure for an OOM.  The
 * backend issues an error, without returning.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hmac_create(type_: pg_cryptohash_type) -> *mut pg_sys::pg_hmac_ctx {
    pg_func!(pg_hmac_create);
    let ctx: *mut pg_hmac_ctx;

    ctx = ALLOC(size_of::<pg_hmac_ctx>()) as *mut pg_hmac_ctx;
    if ctx.is_null() {
        return null_mut();
    }
    memset(ctx as *mut c_void, 0, size_of::<pg_hmac_ctx>());

    (*ctx).type_ = type_;
    (*ctx).error = PG_HMAC_ERROR_NONE;
    (*ctx).errreason = null();

    /*
     * Initialization takes care of assigning the correct type for OpenSSL.
     * Also ensure that there aren't any unconsumed errors in the queue from
     * previous runs.
     */
    ERR_clear_error();

    ResourceOwnerEnlarge(CurrentResourceOwner);

    (*ctx).hmacctx = HMAC_CTX_new();

    if (*ctx).hmacctx.is_null() {
        explicit_bzero(ctx as *mut c_void, size_of::<pg_hmac_ctx>());
        FREE(ctx as *mut c_void);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
        /* return NULL; (reached only by the frontend build, which has no ereport here) */
    }

    (*ctx).resowner = CurrentResourceOwner;
    ResourceOwnerRememberHMAC(CurrentResourceOwner, ctx);

    ctx as *mut pg_sys::pg_hmac_ctx
}

/*
 * pg_hmac_init
 *
 * Initialize a HMAC context.  Returns 0 on success, -1 on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hmac_init(
    ctx: *mut pg_sys::pg_hmac_ctx,
    key: *const uint8,
    len: usize,
) -> c_int {
    let ctx: *mut pg_hmac_ctx = ctx as *mut pg_hmac_ctx;
    let mut status: c_int = 0;

    if ctx.is_null() {
        return -1;
    }

    /* len is a size_t, converted to HMAC_Init_ex()'s int */
    match (*ctx).type_ {
        PG_MD5 => {
            status = HMAC_Init_ex(
                (*ctx).hmacctx,
                key as *const c_void,
                len as c_int,
                EVP_md5(),
                null_mut(),
            );
        }
        PG_SHA1 => {
            status = HMAC_Init_ex(
                (*ctx).hmacctx,
                key as *const c_void,
                len as c_int,
                EVP_sha1(),
                null_mut(),
            );
        }
        PG_SHA224 => {
            status = HMAC_Init_ex(
                (*ctx).hmacctx,
                key as *const c_void,
                len as c_int,
                EVP_sha224(),
                null_mut(),
            );
        }
        PG_SHA256 => {
            status = HMAC_Init_ex(
                (*ctx).hmacctx,
                key as *const c_void,
                len as c_int,
                EVP_sha256(),
                null_mut(),
            );
        }
        PG_SHA384 => {
            status = HMAC_Init_ex(
                (*ctx).hmacctx,
                key as *const c_void,
                len as c_int,
                EVP_sha384(),
                null_mut(),
            );
        }
        PG_SHA512 => {
            status = HMAC_Init_ex(
                (*ctx).hmacctx,
                key as *const c_void,
                len as c_int,
                EVP_sha512(),
                null_mut(),
            );
        }
        _ => {}
    }

    /* OpenSSL internals return 1 on success, 0 on failure */
    if status <= 0 {
        (*ctx).errreason = SSLerrmessage(ERR_get_error());
        (*ctx).error = PG_HMAC_ERROR_OPENSSL;
        return -1;
    }

    0
}

/*
 * pg_hmac_update
 *
 * Update a HMAC context.  Returns 0 on success, -1 on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hmac_update(
    ctx: *mut pg_sys::pg_hmac_ctx,
    data: *const uint8,
    len: usize,
) -> c_int {
    let ctx: *mut pg_hmac_ctx = ctx as *mut pg_hmac_ctx;
    let status: c_int;

    if ctx.is_null() {
        return -1;
    }

    status = HMAC_Update((*ctx).hmacctx, data, len as _);

    /* OpenSSL internals return 1 on success, 0 on failure */
    if status <= 0 {
        (*ctx).errreason = SSLerrmessage(ERR_get_error());
        (*ctx).error = PG_HMAC_ERROR_OPENSSL;
        return -1;
    }
    0
}

/*
 * pg_hmac_final
 *
 * Finalize a HMAC context.  Returns 0 on success, -1 on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hmac_final(
    ctx: *mut pg_sys::pg_hmac_ctx,
    dest: *mut uint8,
    len: usize,
) -> c_int {
    let ctx: *mut pg_hmac_ctx = ctx as *mut pg_hmac_ctx;
    let status: c_int;
    let mut outlen: uint32 = 0; /* uninitialized in the C */

    if ctx.is_null() {
        return -1;
    }

    match (*ctx).type_ {
        PG_MD5 => {
            if len < MD5_DIGEST_LENGTH as usize {
                (*ctx).error = PG_HMAC_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA1 => {
            if len < SHA1_DIGEST_LENGTH as usize {
                (*ctx).error = PG_HMAC_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA224 => {
            if len < PG_SHA224_DIGEST_LENGTH as usize {
                (*ctx).error = PG_HMAC_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA256 => {
            if len < PG_SHA256_DIGEST_LENGTH as usize {
                (*ctx).error = PG_HMAC_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA384 => {
            if len < PG_SHA384_DIGEST_LENGTH as usize {
                (*ctx).error = PG_HMAC_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA512 => {
            if len < PG_SHA512_DIGEST_LENGTH as usize {
                (*ctx).error = PG_HMAC_ERROR_DEST_LEN;
                return -1;
            }
        }
        _ => {}
    }

    status = HMAC_Final((*ctx).hmacctx, dest, &raw mut outlen);

    /* OpenSSL internals return 1 on success, 0 on failure */
    if status <= 0 {
        (*ctx).errreason = SSLerrmessage(ERR_get_error());
        (*ctx).error = PG_HMAC_ERROR_OPENSSL;
        return -1;
    }
    0
}

/*
 * pg_hmac_free
 *
 * Free a HMAC context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hmac_free(ctx: *mut pg_sys::pg_hmac_ctx) {
    let ctx: *mut pg_hmac_ctx = ctx as *mut pg_hmac_ctx;

    if ctx.is_null() {
        return;
    }

    HMAC_CTX_free((*ctx).hmacctx);
    if !(*ctx).resowner.is_null() {
        ResourceOwnerForgetHMAC((*ctx).resowner, ctx);
    }

    explicit_bzero(ctx as *mut c_void, size_of::<pg_hmac_ctx>());
    FREE(ctx as *mut c_void);
}

/*
 * pg_hmac_error
 *
 * Returns a static string providing details about an error that happened
 * during a HMAC computation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hmac_error(ctx: *mut pg_sys::pg_hmac_ctx) -> *const c_char {
    pg_func!(pg_hmac_error);
    let ctx: *mut pg_hmac_ctx = ctx as *mut pg_hmac_ctx;

    if ctx.is_null() {
        return gettext(c"out of memory".as_ptr());
    }

    /*
     * If a reason is provided, rely on it, else fallback to any error code
     * set.
     */
    if !(*ctx).errreason.is_null() {
        return (*ctx).errreason;
    }

    match (*ctx).error {
        PG_HMAC_ERROR_NONE => {
            return gettext(c"success".as_ptr());
        }
        PG_HMAC_ERROR_DEST_LEN => {
            return gettext(c"destination buffer too small".as_ptr());
        }
        PG_HMAC_ERROR_OPENSSL => {
            return gettext(c"OpenSSL failure".as_ptr());
        }
        _ => {}
    }

    Assert!(false); /* cannot be reached */
    gettext(c"success".as_ptr())
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseHMAC(res: Datum) {
    let ctx: *mut pg_hmac_ctx = DatumGetPointer(res) as *mut pg_hmac_ctx;

    (*ctx).resowner = null_mut();
    pg_hmac_free(ctx as *mut pg_sys::pg_hmac_ctx);
}
