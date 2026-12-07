/*-------------------------------------------------------------------------
 *
 * cryptohash_openssl.rs
 *	  Set of wrapper routines on top of OpenSSL to support cryptographic
 *	  hash functions.
 *
 * This should only be used if code is compiled with OpenSSL support.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		  src/common/cryptohash_openssl.rs
 *
 * Ported from cryptohash_openssl.c.  The C file stays in the tree for the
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

pg_check_decl!(pg_cryptohash_create(_));
pg_check_decl!(pg_cryptohash_init(_));
pg_check_decl!(pg_cryptohash_update(_, _, _));
pg_check_decl!(pg_cryptohash_final(_, _, _));
pg_check_decl!(pg_cryptohash_free(_));
pg_check_decl!(pg_cryptohash_error(_));

/*
 * In the backend, use an allocation in TopMemoryContext to count for
 * resowner cleanup handling.  In the frontend, use malloc to be able
 * to return a failure status back to the caller.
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
type pg_cryptohash_errno = c_uint;
const PG_CRYPTOHASH_ERROR_NONE: pg_cryptohash_errno = 0;
const PG_CRYPTOHASH_ERROR_DEST_LEN: pg_cryptohash_errno = 1;
const PG_CRYPTOHASH_ERROR_OPENSSL: pg_cryptohash_errno = 2;

/*
 * Internal pg_cryptohash_ctx structure.
 *
 * This tracks the resource owner associated to each EVP context data
 * for the backend.
 */
/*
 * Defined in the .c file; the bindings carry it as an opaque struct,
 * pg_sys::pg_cryptohash_ctx.  This definition shadows it in this file, and
 * the exported functions take and return pg_sys::pg_cryptohash_ctx, as
 * their declarations say, and convert the pointer on the way in or out.
 */
#[repr(C)]
struct pg_cryptohash_ctx {
    type_: pg_cryptohash_type,
    error: pg_cryptohash_errno,
    errreason: *const c_char,

    evpctx: *mut EVP_MD_CTX,

    resowner: ResourceOwner,
}

/* the C's layout (arm64 and x86-64, macOS and Linux) */
const _: () = assert!(size_of::<pg_cryptohash_ctx>() == 32);
const _: () = assert!(core::mem::offset_of!(pg_cryptohash_ctx, type_) == 0);
const _: () = assert!(core::mem::offset_of!(pg_cryptohash_ctx, error) == 4);
const _: () = assert!(core::mem::offset_of!(pg_cryptohash_ctx, errreason) == 8);
const _: () = assert!(core::mem::offset_of!(pg_cryptohash_ctx, evpctx) == 16);
const _: () = assert!(core::mem::offset_of!(pg_cryptohash_ctx, resowner) == 24);

/* ResourceOwner callbacks to hold cryptohash contexts */
/* static void ResOwnerReleaseCryptoHash(Datum res); */

static cryptohash_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"OpenSSL cryptohash context".as_ptr(),
    release_phase: RESOURCE_RELEASE_BEFORE_LOCKS,
    release_priority: RELEASE_PRIO_CRYPTOHASH_CONTEXTS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseCryptoHash),
    DebugPrint: None, /* the default message is fine */
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline]
unsafe fn ResourceOwnerRememberCryptoHash(owner: ResourceOwner, ctx: *mut pg_cryptohash_ctx) {
    ResourceOwnerRemember(
        owner,
        PointerGetDatum(ctx),
        &raw const cryptohash_resowner_desc,
    );
}
#[inline]
unsafe fn ResourceOwnerForgetCryptoHash(owner: ResourceOwner, ctx: *mut pg_cryptohash_ctx) {
    ResourceOwnerForget(
        owner,
        PointerGetDatum(ctx),
        &raw const cryptohash_resowner_desc,
    );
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
 * pg_cryptohash_create
 *
 * Allocate a hash context.  Returns NULL on failure for an OOM.  The
 * backend issues an error, without returning.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cryptohash_create(
    type_: pg_cryptohash_type,
) -> *mut pg_sys::pg_cryptohash_ctx {
    pg_func!(pg_cryptohash_create);
    let ctx: *mut pg_cryptohash_ctx;

    /*
     * Make sure that the resource owner has space to remember this reference.
     * This can error out with "out of memory", so do this before any other
     * allocation to avoid leaking.
     */
    ResourceOwnerEnlarge(CurrentResourceOwner);

    ctx = ALLOC(size_of::<pg_cryptohash_ctx>()) as *mut pg_cryptohash_ctx;
    if ctx.is_null() {
        return null_mut();
    }
    memset(ctx as *mut c_void, 0, size_of::<pg_cryptohash_ctx>());
    (*ctx).type_ = type_;
    (*ctx).error = PG_CRYPTOHASH_ERROR_NONE;
    (*ctx).errreason = null();

    /*
     * Initialization takes care of assigning the correct type for OpenSSL.
     * Also ensure that there aren't any unconsumed errors in the queue from
     * previous runs.
     */
    ERR_clear_error();
    (*ctx).evpctx = EVP_MD_CTX_create();

    if (*ctx).evpctx.is_null() {
        explicit_bzero(ctx as *mut c_void, size_of::<pg_cryptohash_ctx>());
        FREE(ctx as *mut c_void);
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    (*ctx).resowner = CurrentResourceOwner;
    ResourceOwnerRememberCryptoHash(CurrentResourceOwner, ctx);

    ctx as *mut pg_sys::pg_cryptohash_ctx
}

/*
 * pg_cryptohash_init
 *
 * Initialize a hash context.  Returns 0 on success, and -1 on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cryptohash_init(ctx: *mut pg_sys::pg_cryptohash_ctx) -> c_int {
    let ctx: *mut pg_cryptohash_ctx = ctx as *mut pg_cryptohash_ctx;
    let mut status: c_int = 0;

    if ctx.is_null() {
        return -1;
    }

    match (*ctx).type_ {
        PG_MD5 => {
            status = EVP_DigestInit_ex((*ctx).evpctx, EVP_md5(), null_mut());
        }
        PG_SHA1 => {
            status = EVP_DigestInit_ex((*ctx).evpctx, EVP_sha1(), null_mut());
        }
        PG_SHA224 => {
            status = EVP_DigestInit_ex((*ctx).evpctx, EVP_sha224(), null_mut());
        }
        PG_SHA256 => {
            status = EVP_DigestInit_ex((*ctx).evpctx, EVP_sha256(), null_mut());
        }
        PG_SHA384 => {
            status = EVP_DigestInit_ex((*ctx).evpctx, EVP_sha384(), null_mut());
        }
        PG_SHA512 => {
            status = EVP_DigestInit_ex((*ctx).evpctx, EVP_sha512(), null_mut());
        }
        _ => {}
    }

    /* OpenSSL internals return 1 on success, 0 on failure */
    if status <= 0 {
        (*ctx).errreason = SSLerrmessage(ERR_get_error());
        (*ctx).error = PG_CRYPTOHASH_ERROR_OPENSSL;

        /*
         * The OpenSSL error queue should normally be empty since we've
         * consumed an error, but cipher initialization can in FIPS-enabled
         * OpenSSL builds generate two errors so clear the queue here as well.
         */
        ERR_clear_error();
        return -1;
    }
    0
}

/*
 * pg_cryptohash_update
 *
 * Update a hash context.  Returns 0 on success, and -1 on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cryptohash_update(
    ctx: *mut pg_sys::pg_cryptohash_ctx,
    data: *const uint8,
    len: usize,
) -> c_int {
    let ctx: *mut pg_cryptohash_ctx = ctx as *mut pg_cryptohash_ctx;
    let status: c_int;

    if ctx.is_null() {
        return -1;
    }

    status = EVP_DigestUpdate((*ctx).evpctx, data as *const c_void, len as _);

    /* OpenSSL internals return 1 on success, 0 on failure */
    if status <= 0 {
        (*ctx).errreason = SSLerrmessage(ERR_get_error());
        (*ctx).error = PG_CRYPTOHASH_ERROR_OPENSSL;
        return -1;
    }
    0
}

/*
 * pg_cryptohash_final
 *
 * Finalize a hash context.  Returns 0 on success, and -1 on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cryptohash_final(
    ctx: *mut pg_sys::pg_cryptohash_ctx,
    dest: *mut uint8,
    len: usize,
) -> c_int {
    let ctx: *mut pg_cryptohash_ctx = ctx as *mut pg_cryptohash_ctx;
    let status: c_int;

    if ctx.is_null() {
        return -1;
    }

    match (*ctx).type_ {
        PG_MD5 => {
            if len < MD5_DIGEST_LENGTH as usize {
                (*ctx).error = PG_CRYPTOHASH_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA1 => {
            if len < SHA1_DIGEST_LENGTH as usize {
                (*ctx).error = PG_CRYPTOHASH_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA224 => {
            if len < PG_SHA224_DIGEST_LENGTH as usize {
                (*ctx).error = PG_CRYPTOHASH_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA256 => {
            if len < PG_SHA256_DIGEST_LENGTH as usize {
                (*ctx).error = PG_CRYPTOHASH_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA384 => {
            if len < PG_SHA384_DIGEST_LENGTH as usize {
                (*ctx).error = PG_CRYPTOHASH_ERROR_DEST_LEN;
                return -1;
            }
        }
        PG_SHA512 => {
            if len < PG_SHA512_DIGEST_LENGTH as usize {
                (*ctx).error = PG_CRYPTOHASH_ERROR_DEST_LEN;
                return -1;
            }
        }
        _ => {}
    }

    status = EVP_DigestFinal_ex((*ctx).evpctx, dest, null_mut());

    /* OpenSSL internals return 1 on success, 0 on failure */
    if status <= 0 {
        (*ctx).errreason = SSLerrmessage(ERR_get_error());
        (*ctx).error = PG_CRYPTOHASH_ERROR_OPENSSL;
        return -1;
    }
    0
}

/*
 * pg_cryptohash_free
 *
 * Free a hash context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cryptohash_free(ctx: *mut pg_sys::pg_cryptohash_ctx) {
    let ctx: *mut pg_cryptohash_ctx = ctx as *mut pg_cryptohash_ctx;

    if ctx.is_null() {
        return;
    }

    EVP_MD_CTX_destroy((*ctx).evpctx);

    if !(*ctx).resowner.is_null() {
        ResourceOwnerForgetCryptoHash((*ctx).resowner, ctx);
    }

    explicit_bzero(ctx as *mut c_void, size_of::<pg_cryptohash_ctx>());
    FREE(ctx as *mut c_void);
}

/*
 * pg_cryptohash_error
 *
 * Returns a static string providing details about an error that
 * happened during a computation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_cryptohash_error(ctx: *mut pg_sys::pg_cryptohash_ctx) -> *const c_char {
    pg_func!(pg_cryptohash_error);
    let ctx: *mut pg_cryptohash_ctx = ctx as *mut pg_cryptohash_ctx;

    /*
     * This implementation would never fail because of an out-of-memory error,
     * except when creating the context.
     */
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
        PG_CRYPTOHASH_ERROR_NONE => {
            return gettext(c"success".as_ptr());
        }
        PG_CRYPTOHASH_ERROR_DEST_LEN => {
            return gettext(c"destination buffer too small".as_ptr());
        }
        PG_CRYPTOHASH_ERROR_OPENSSL => {
            return gettext(c"OpenSSL failure".as_ptr());
        }
        _ => {}
    }

    Assert!(false); /* cannot be reached */
    gettext(c"success".as_ptr())
}

/* ResourceOwner callbacks */

unsafe extern "C" fn ResOwnerReleaseCryptoHash(res: Datum) {
    let ctx: *mut pg_cryptohash_ctx = DatumGetPointer(res) as *mut pg_cryptohash_ctx;

    (*ctx).resowner = null_mut();
    pg_cryptohash_free(ctx as *mut pg_sys::pg_cryptohash_ctx);
}
