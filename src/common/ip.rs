/*-------------------------------------------------------------------------
 *
 * ip.rs
 *	  IPv6-aware network access.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/ip.rs
 *
 * This file and the IPV6 implementation were initially provided by
 * Nigel Kukard <nkukard@lbsd.net>, Linux Based Systems Design
 * http://www.lbsd.net.
 *
 * Ported from ip.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(pg_getaddrinfo_all(_, _, _, _));
pg_check_decl!(pg_freeaddrinfo_all(_, _));
pg_check_decl!(pg_getnameinfo_all(_, _, _, _, _, _, _));

/*
 * static int	getaddrinfo_unix(const char *path,
 *							 const struct addrinfo *hintsp,
 *							 struct addrinfo **result);
 *
 * static int	getnameinfo_unix(const struct sockaddr_un *sa, int salen,
 *							 char *node, int nodelen,
 *							 char *service, int servicelen,
 *							 int flags);
 */

/*
 *	pg_getaddrinfo_all - get address info for Unix, IPv4 and IPv6 sockets
 *
 * The API of this routine differs from the standard getaddrinfo() definition
 * in that it requires a valid hintp, a null pointer is not allowed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_getaddrinfo_all(
    hostname: *const c_char,
    servname: *const c_char,
    hintp: *const addrinfo,
    result: *mut *mut addrinfo,
) -> c_int {
    let rc: c_int;

    /* not all versions of getaddrinfo() zero *result on failure */
    *result = null_mut();

    if (*hintp).ai_family == AF_UNIX as c_int {
        return getaddrinfo_unix(servname, hintp, result);
    }

    /* NULL has special meaning to getaddrinfo(). */
    rc = getaddrinfo(
        if hostname.is_null() || *hostname.offset(0) == b'\0' as c_char {
            null()
        } else {
            hostname
        },
        servname,
        hintp,
        result,
    );

    rc
}

/*
 *	pg_freeaddrinfo_all - free addrinfo structures for IPv4, IPv6, or Unix
 *
 * Note: the ai_family field of the original hint structure must be passed
 * so that we can tell whether the addrinfo struct was built by the system's
 * getaddrinfo() routine or our own getaddrinfo_unix() routine.  Some versions
 * of getaddrinfo() might be willing to return AF_UNIX addresses, so it's
 * not safe to look at ai_family in the addrinfo itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_freeaddrinfo_all(hint_ai_family: c_int, mut ai: *mut addrinfo) {
    if hint_ai_family == AF_UNIX as c_int {
        /* struct was built by getaddrinfo_unix (see pg_getaddrinfo_all) */
        while !ai.is_null() {
            let p: *mut addrinfo = ai;

            ai = (*ai).ai_next;
            free((*p).ai_addr as *mut c_void);
            free(p as *mut c_void);
        }
    } else {
        /* struct was built by getaddrinfo() */
        if !ai.is_null() {
            freeaddrinfo(ai);
        }
    }
}

/*
 *	pg_getnameinfo_all - get name info for Unix, IPv4 and IPv6 sockets
 *
 * The API of this routine differs from the standard getnameinfo() definition
 * in two ways: first, the addr parameter is declared as sockaddr_storage
 * rather than struct sockaddr, and second, the node and service fields are
 * guaranteed to be filled with something even on failure return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_getnameinfo_all(
    addr: *const sockaddr_storage,
    salen: c_int,
    node: *mut c_char,
    nodelen: c_int,
    service: *mut c_char,
    servicelen: c_int,
    flags: c_int,
) -> c_int {
    let rc: c_int;

    if !addr.is_null() && (*addr).ss_family as c_int == AF_UNIX as c_int {
        rc = getnameinfo_unix(
            addr as *const sockaddr_un,
            salen,
            node,
            nodelen,
            service,
            servicelen,
            flags,
        );
    } else {
        rc = getnameinfo(
            addr as *const sockaddr,
            salen as socklen_t,
            node,
            nodelen as socklen_t,
            service,
            servicelen as socklen_t,
            flags,
        );
    }

    if rc != 0 {
        if !node.is_null() {
            strlcpy(node, c"???".as_ptr(), nodelen as _);
        }
        if !service.is_null() {
            strlcpy(service, c"???".as_ptr(), servicelen as _);
        }
    }

    rc
}

/* sizeof(unp->sun_path): 104 bytes on macOS, 108 in glibc */
#[inline(always)]
fn sizeof_unp_sun_path() -> usize {
    let un: sockaddr_un = unsafe { core::mem::zeroed() };
    size_of_val(&un.sun_path)
}

/* -------
 *	getaddrinfo_unix - get unix socket info using IPv6-compatible API
 *
 *	Bugs: only one addrinfo is set even though hintsp is NULL or
 *		  ai_socktype is 0
 *		  AI_CANONNAME is not supported.
 * -------
 */
unsafe fn getaddrinfo_unix(
    path: *const c_char,
    hintsp: *const addrinfo,
    result: *mut *mut addrinfo,
) -> c_int {
    let mut hints: addrinfo = core::mem::zeroed(); /* = {0} */
    let aip: *mut addrinfo;
    let unp: *mut sockaddr_un;

    *result = null_mut();

    if strlen(path) >= sizeof_unp_sun_path() {
        return EAI_FAIL as c_int;
    }

    if hintsp.is_null() {
        hints.ai_family = AF_UNIX as c_int;
        hints.ai_socktype = SOCK_STREAM as c_int;
    } else {
        memcpy(
            (&raw mut hints) as *mut c_void,
            hintsp as *const c_void,
            size_of::<addrinfo>(),
        );
    }

    if hints.ai_socktype == 0 {
        hints.ai_socktype = SOCK_STREAM as c_int;
    }

    if hints.ai_family != AF_UNIX as c_int {
        /* shouldn't have been called */
        return EAI_FAIL as c_int;
    }

    aip = calloc(1, size_of::<addrinfo>() as _) as *mut addrinfo;
    if aip.is_null() {
        return EAI_MEMORY as c_int;
    }

    unp = calloc(1, size_of::<sockaddr_un>() as _) as *mut sockaddr_un;
    if unp.is_null() {
        free(aip as *mut c_void);
        return EAI_MEMORY as c_int;
    }

    (*aip).ai_family = AF_UNIX as c_int;
    (*aip).ai_socktype = hints.ai_socktype;
    (*aip).ai_protocol = hints.ai_protocol;
    (*aip).ai_next = null_mut();
    (*aip).ai_canonname = null_mut();
    *result = aip;

    (*unp).sun_family = AF_UNIX as sa_family_t;
    (*aip).ai_addr = unp as *mut sockaddr;
    (*aip).ai_addrlen = size_of::<sockaddr_un>() as socklen_t;

    strcpy((&raw mut (*unp).sun_path).cast::<c_char>(), path);

    /*
     * If the supplied path starts with @, replace that with a zero byte for
     * the internal representation.  In that mode, the entire sun_path is the
     * address, including trailing zero bytes.  But we set the address length
     * to only include the length of the original string.  That way the
     * trailing zero bytes won't show up in any network or socket lists of the
     * operating system.  This is just a convention, also followed by other
     * packages.
     */
    if *path.offset(0) == b'@' as c_char {
        (*unp).sun_path[0] = b'\0' as c_char;
        (*aip).ai_addrlen = (offset_of!(sockaddr_un, sun_path) + strlen(path)) as socklen_t;
    }

    0
}

/*
 * Convert an address to a hostname.
 */
unsafe fn getnameinfo_unix(
    sa: *const sockaddr_un,
    _salen: c_int,
    node: *mut c_char,
    nodelen: c_int,
    service: *mut c_char,
    servicelen: c_int,
    _flags: c_int,
) -> c_int {
    let mut ret: c_int;

    /* Invalid arguments. */
    if sa.is_null()
        || (*sa).sun_family as c_int != AF_UNIX as c_int
        || (node.is_null() && service.is_null())
    {
        return EAI_FAIL as c_int;
    }

    if !node.is_null() {
        ret = snprintf!(node, nodelen as usize, "%s", c"[local]".as_ptr());
        if ret < 0 || ret >= nodelen {
            return EAI_MEMORY as c_int;
        }
    }

    if !service.is_null() {
        /*
         * Check whether it looks like an abstract socket, but it could also
         * just be an empty string.
         */
        if (*sa).sun_path[0] == b'\0' as c_char && (*sa).sun_path[1] != b'\0' as c_char {
            ret = snprintf!(
                service,
                servicelen as usize,
                "@%s",
                (&raw const (*sa).sun_path).cast::<c_char>().offset(1)
            );
        } else {
            ret = snprintf!(
                service,
                servicelen as usize,
                "%s",
                (&raw const (*sa).sun_path).cast::<c_char>()
            );
        }
        if ret < 0 || ret >= servicelen {
            return EAI_MEMORY as c_int;
        }
    }

    0
}
