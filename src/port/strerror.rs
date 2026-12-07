/*-------------------------------------------------------------------------
 *
 * strerror.rs
 *	  Replacements for standard strerror() and strerror_r() functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/port/strerror.rs
 *
 * Ported from strerror.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * The platform's strerror_r() is the bindings' (SYSTEM_ALLOWLIST), whose
 * result type follows the C library's headers as the C's does: an int on
 * macOS, where pg_config.h defines STRERROR_R_INT, a char * in glibc under
 * _GNU_SOURCE, where it does not.  The `#ifdef`s on <errno.h> codes in
 * get_errno_symbol() are cfgs that manual_cfgs.h sets with the C's own
 * tests.  The Windows code (win32_socket_strerror() and its call) is under
 * cfg(windows) and has never been compiled.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::*;

pg_check_decl!(pg_strerror(_));
pg_check_decl!(pg_strerror_r(_, _, _));

/*
 * Within this file, "strerror" means the platform's function not pg_strerror,
 * and likewise for "strerror_r"
 */
/*
 * #undef strerror, #undef strerror_r: the bindings' strerror_r is the
 * platform's; pg_strerror_r is this file's.
 */

/*
 * A slightly cleaned-up version of strerror()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strerror(errnum: c_int) -> *mut c_char {
    static mut errorstr_buf: [c_char; PG_STRERROR_R_BUFLEN as usize] =
        [0; PG_STRERROR_R_BUFLEN as usize];

    pg_strerror_r(
        errnum,
        (&raw mut errorstr_buf) as *mut c_char,
        size_of::<[c_char; PG_STRERROR_R_BUFLEN as usize]>(),
    )
}

/*
 * A slightly cleaned-up version of strerror_r()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strerror_r(
    errnum: c_int,
    buf: *mut c_char,
    buflen: usize,
) -> *mut c_char {
    let mut str: *mut c_char;

    /* If it's a Windows Winsock error, that needs special handling */
    #[cfg(windows)]
    {
        /* Winsock error code range, per WinError.h */
        if (10000..=11999).contains(&errnum) {
            return win32_socket_strerror(errnum, buf, buflen);
        }
    }

    /* Try the platform's strerror_r(), or maybe just strerror() */
    str = gnuish_strerror_r(errnum, buf, buflen);

    /*
     * Some strerror()s return an empty string for out-of-range errno.  This
     * is ANSI C spec compliant, but not exactly useful.  Also, we may get
     * back strings of question marks if libc cannot transcode the message to
     * the codeset specified by LC_CTYPE.  If we get nothing useful, first try
     * get_errno_symbol(), and if that fails, print the numeric errno.
     */
    if str.is_null() || *str == b'\0' as c_char || *str == b'?' as c_char {
        str = get_errno_symbol(errnum);
    }

    if str.is_null() {
        /*
         * snprintf is port.h's pg_snprintf.  The format is _()'s result, so
         * the checked snprintf! cannot take it: the message is
         * "operating system error %d" or its translation, which takes the
         * one int passed.
         */
        pg_snprintf(
            buf,
            buflen,
            gettext(c"operating system error %d".as_ptr()),
            errnum,
        );
        str = buf;
    }

    str
}

/*
 * Simple wrapper to emulate GNU strerror_r if what the platform provides is
 * POSIX.  Also, if platform lacks strerror_r altogether, fall back to plain
 * strerror; it might not be very thread-safe, but tough luck.
 */
unsafe fn gnuish_strerror_r(errnum: c_int, buf: *mut c_char, buflen: usize) -> *mut c_char {
    #[cfg(HAVE_STRERROR_R)]
    {
        #[cfg(STRERROR_R_INT)]
        {
            /* POSIX API */
            if strerror_r(errnum, buf, buflen as _) == 0 {
                return buf;
            }
            core::ptr::null_mut() /* let caller deal with failure */
        }
        #[cfg(not(STRERROR_R_INT))]
        {
            /* GNU API */
            strerror_r(errnum, buf, buflen as _)
        }
    }
    #[cfg(not(HAVE_STRERROR_R))]
    {
        /* !HAVE_STRERROR_R */
        let sbuf: *mut c_char = pg_sys::libc::strerror(errnum);

        if sbuf.is_null() {
            /* can this still happen anywhere? */
            return core::ptr::null_mut();
        }
        /* To minimize thread-unsafety hazard, copy into caller's buffer */
        strlcpy(buf, sbuf, buflen as _);
        buf
    }
}

/*
 * Returns a symbol (e.g. "ENOENT") for an errno code.
 * Returns NULL if the code is unrecognized.
 */
/*
 * The C's switch has no two cases of one value (its #ifs see to that), so
 * the order of the arms does not matter here; it is the C's.
 */
fn get_errno_symbol(errnum: c_int) -> *mut c_char {
    let sym: &core::ffi::CStr = match errnum {
        E2BIG => c"E2BIG",
        EACCES => c"EACCES",
        EADDRINUSE => c"EADDRINUSE",
        EADDRNOTAVAIL => c"EADDRNOTAVAIL",
        EAFNOSUPPORT => c"EAFNOSUPPORT",
        #[cfg(EAGAIN)]
        EAGAIN => c"EAGAIN",
        #[cfg(EALREADY)]
        EALREADY => c"EALREADY",
        EBADF => c"EBADF",
        #[cfg(EBADMSG)]
        EBADMSG => c"EBADMSG",
        EBUSY => c"EBUSY",
        ECHILD => c"ECHILD",
        ECONNABORTED => c"ECONNABORTED",
        ECONNREFUSED => c"ECONNREFUSED",
        ECONNRESET => c"ECONNRESET",
        EDEADLK => c"EDEADLK",
        EDOM => c"EDOM",
        EEXIST => c"EEXIST",
        EFAULT => c"EFAULT",
        EFBIG => c"EFBIG",
        EHOSTDOWN => c"EHOSTDOWN",
        EHOSTUNREACH => c"EHOSTUNREACH",
        EIDRM => c"EIDRM",
        EINPROGRESS => c"EINPROGRESS",
        EINTR => c"EINTR",
        EINVAL => c"EINVAL",
        EIO => c"EIO",
        EISCONN => c"EISCONN",
        EISDIR => c"EISDIR",
        #[cfg(ELOOP)]
        ELOOP => c"ELOOP",
        EMFILE => c"EMFILE",
        EMLINK => c"EMLINK",
        EMSGSIZE => c"EMSGSIZE",
        ENAMETOOLONG => c"ENAMETOOLONG",
        ENETDOWN => c"ENETDOWN",
        ENETRESET => c"ENETRESET",
        ENETUNREACH => c"ENETUNREACH",
        ENFILE => c"ENFILE",
        ENOBUFS => c"ENOBUFS",
        ENODEV => c"ENODEV",
        ENOENT => c"ENOENT",
        ENOEXEC => c"ENOEXEC",
        ENOMEM => c"ENOMEM",
        ENOSPC => c"ENOSPC",
        ENOSYS => c"ENOSYS",
        ENOTCONN => c"ENOTCONN",
        ENOTDIR => c"ENOTDIR",
        /* #if defined(ENOTEMPTY) && (ENOTEMPTY != EEXIST): same code on AIX */
        #[cfg(ENOTEMPTY_NOT_EEXIST)]
        ENOTEMPTY => c"ENOTEMPTY",
        ENOTSOCK => c"ENOTSOCK",
        #[cfg(ENOTSUP)]
        ENOTSUP => c"ENOTSUP",
        ENOTTY => c"ENOTTY",
        ENXIO => c"ENXIO",
        /* #if defined(EOPNOTSUPP) && (!defined(ENOTSUP) || (EOPNOTSUPP != ENOTSUP)) */
        #[cfg(EOPNOTSUPP_NOT_ENOTSUP)]
        EOPNOTSUPP => c"EOPNOTSUPP",
        #[cfg(EOVERFLOW)]
        EOVERFLOW => c"EOVERFLOW",
        EPERM => c"EPERM",
        EPIPE => c"EPIPE",
        EPROTONOSUPPORT => c"EPROTONOSUPPORT",
        ERANGE => c"ERANGE",
        #[cfg(EROFS)]
        EROFS => c"EROFS",
        ESRCH => c"ESRCH",
        ETIMEDOUT => c"ETIMEDOUT",
        #[cfg(ETXTBSY)]
        ETXTBSY => c"ETXTBSY",
        /* #if defined(EWOULDBLOCK) && (!defined(EAGAIN) || (EWOULDBLOCK != EAGAIN)) */
        #[cfg(EWOULDBLOCK_NOT_EAGAIN)]
        EWOULDBLOCK => c"EWOULDBLOCK",
        EXDEV => c"EXDEV",
        _ => return core::ptr::null_mut(),
    };

    sym.as_ptr() as *mut c_char
}

/*
 * Every code get_errno_symbol() names under the cfgs it names it under: a
 * name the bindings lacked would make its arm a catch-all binding.
 */
const _: () = {
    let _: [c_int; 52] = [
        E2BIG,
        EACCES,
        EADDRINUSE,
        EADDRNOTAVAIL,
        EAFNOSUPPORT,
        EBADF,
        EBUSY,
        ECHILD,
        ECONNABORTED,
        ECONNREFUSED,
        ECONNRESET,
        EDEADLK,
        EDOM,
        EEXIST,
        EFAULT,
        EFBIG,
        EHOSTDOWN,
        EHOSTUNREACH,
        EIDRM,
        EINPROGRESS,
        EINTR,
        EINVAL,
        EIO,
        EISCONN,
        EISDIR,
        EMFILE,
        EMLINK,
        EMSGSIZE,
        ENAMETOOLONG,
        ENETDOWN,
        ENETRESET,
        ENETUNREACH,
        ENFILE,
        ENOBUFS,
        ENODEV,
        ENOENT,
        ENOEXEC,
        ENOMEM,
        ENOSPC,
        ENOSYS,
        ENOTCONN,
        ENOTDIR,
        ENOTSOCK,
        ENOTTY,
        ENXIO,
        EPERM,
        EPIPE,
        EPROTONOSUPPORT,
        ERANGE,
        ESRCH,
        ETIMEDOUT,
        EXDEV,
    ];
    #[cfg(EAGAIN)]
    let _: c_int = EAGAIN;
    #[cfg(EALREADY)]
    let _: c_int = EALREADY;
    #[cfg(EBADMSG)]
    let _: c_int = EBADMSG;
    #[cfg(ELOOP)]
    let _: c_int = ELOOP;
    #[cfg(ENOTEMPTY_NOT_EEXIST)]
    let _: c_int = ENOTEMPTY;
    #[cfg(ENOTSUP)]
    let _: c_int = ENOTSUP;
    #[cfg(EOPNOTSUPP_NOT_ENOTSUP)]
    let _: c_int = EOPNOTSUPP;
    #[cfg(EOVERFLOW)]
    let _: c_int = EOVERFLOW;
    #[cfg(EROFS)]
    let _: c_int = EROFS;
    #[cfg(ETXTBSY)]
    let _: c_int = ETXTBSY;
    #[cfg(EWOULDBLOCK_NOT_EAGAIN)]
    let _: c_int = EWOULDBLOCK;
};

/*
 * Windows' strerror() doesn't know the Winsock codes, so handle them this way
 */
#[cfg(windows)]
unsafe fn win32_socket_strerror(errnum: c_int, buf: *mut c_char, buflen: usize) -> *mut c_char {
    static mut handleDLL: HANDLE = pg_sys::libc::INVALID_HANDLE_VALUE;

    if handleDLL == pg_sys::libc::INVALID_HANDLE_VALUE {
        handleDLL = LoadLibraryEx(
            c"netmsg.dll".as_ptr(),
            core::ptr::null_mut(),
            DONT_RESOLVE_DLL_REFERENCES | LOAD_LIBRARY_AS_DATAFILE,
        );
        if handleDLL.is_null() {
            snprintf!(
                buf,
                buflen,
                "winsock error %d (could not load netmsg.dll to translate: error code %lu)",
                errnum,
                GetLastError()
            );
            return buf;
        }
    }

    ZeroMemory(buf as *mut core::ffi::c_void, buflen);
    if FormatMessage(
        FORMAT_MESSAGE_IGNORE_INSERTS | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_FROM_HMODULE,
        handleDLL,
        errnum as _,
        MAKELANGID(LANG_ENGLISH, SUBLANG_DEFAULT),
        buf,
        (buflen - 1) as _,
        core::ptr::null_mut(),
    ) == 0
    {
        /* Failed to get id */
        snprintf!(buf, buflen, "unrecognized winsock error %d", errnum);
    }

    buf
}
