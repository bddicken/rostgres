/*-------------------------------------------------------------------------
 *
 * ifaddr.rs
 *	  IP netmask calculations, and enumerating network interfaces.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/ifaddr.rs
 *
 * This file and the IPV6 implementation were initially provided by
 * Nigel Kukard <nkukard@lbsd.net>, Linux Based Systems Design
 * http://www.lbsd.net.
 *
 * Ported from ifaddr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

#[allow(unused_imports)]
use pg_sys::libc::{AF_INET, IN6_IS_ADDR_UNSPECIFIED, INADDR_ANY, memcpy, memset, s6_addr, strtol};
use pg_sys::*;

pg_check_decl!(pg_range_sockaddr(_, _, _));
pg_check_decl!(pg_sockaddr_cidr_mask(_, _, _));
pg_check_decl!(pg_foreach_ifaddr(_, _));

/*
 * pg_range_sockaddr - is addr within the subnet specified by netaddr/netmask ?
 *
 * Note: caller must already have verified that all three addresses are
 * in the same address family; and AF_UNIX addresses are not supported.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_range_sockaddr(
    addr: *const sockaddr_storage,
    netaddr: *const sockaddr_storage,
    netmask: *const sockaddr_storage,
) -> c_int {
    /* ss_family (sa_family_t) is promoted to int for the comparisons */
    if (*addr).ss_family as c_int == AF_INET {
        range_sockaddr_AF_INET(
            addr as *const sockaddr_in,
            netaddr as *const sockaddr_in,
            netmask as *const sockaddr_in,
        )
    } else if (*addr).ss_family as c_int == AF_INET6 {
        range_sockaddr_AF_INET6(
            addr as *const sockaddr_in6,
            netaddr as *const sockaddr_in6,
            netmask as *const sockaddr_in6,
        )
    } else {
        0
    }
}

unsafe fn range_sockaddr_AF_INET(
    addr: *const sockaddr_in,
    netaddr: *const sockaddr_in,
    netmask: *const sockaddr_in,
) -> c_int {
    if (((*addr).sin_addr.s_addr ^ (*netaddr).sin_addr.s_addr) & (*netmask).sin_addr.s_addr) == 0 {
        1
    } else {
        0
    }
}

unsafe fn range_sockaddr_AF_INET6(
    addr: *const sockaddr_in6,
    netaddr: *const sockaddr_in6,
    netmask: *const sockaddr_in6,
) -> c_int {
    let mut i: c_int;

    i = 0;
    while i < 16 {
        /* the uint8 bytes are promoted to int */
        if (((*s6_addr(&raw const (*addr).sin6_addr))[i as usize] as c_int
            ^ (*s6_addr(&raw const (*netaddr).sin6_addr))[i as usize] as c_int)
            & (*s6_addr(&raw const (*netmask).sin6_addr))[i as usize] as c_int)
            != 0
        {
            return 0;
        }
        i += 1;
    }

    1
}

/*
 *	pg_sockaddr_cidr_mask - make a network mask of the appropriate family
 *	  and required number of significant bits
 *
 * numbits can be null, in which case the mask is fully set.
 *
 * The resulting mask is placed in *mask, which had better be big enough.
 *
 * Return value is 0 if okay, -1 if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_sockaddr_cidr_mask(
    mask: *mut sockaddr_storage,
    numbits: *mut c_char,
    family: c_int,
) -> c_int {
    let mut bits: c_long;
    let mut endptr: *mut c_char = null_mut();

    if numbits.is_null() {
        bits = if family == AF_INET { 32 } else { 128 };
    } else {
        bits = strtol(numbits, &raw mut endptr, 10);
        if *numbits == b'\0' as c_char || *endptr != b'\0' as c_char {
            return -1;
        }
    }

    match family {
        AF_INET => {
            /* uninitialized in the C; set by the memset() below */
            let mut mask4: sockaddr_in = core::mem::zeroed();
            let maskl: c_long;

            if bits < 0 || bits > 32 {
                return -1;
            }
            memset(
                (&raw mut mask4).cast::<c_void>(),
                0,
                size_of::<sockaddr_in>(),
            );
            /* avoid "x << 32", which is not portable */
            if bits > 0 {
                /*
                 * unsigned long arithmetic, converted to long; bits is 1 to
                 * 32 here, so the shift is 0 to 31
                 */
                maskl = ((0xffffffff as c_ulong) << (32 - bits as c_int) & 0xffffffff as c_ulong)
                    as c_long;
            } else {
                maskl = 0;
            }
            /* long converted to uint32 */
            mask4.sin_addr.s_addr = pg_hton32(maskl as uint32);
            memcpy(
                mask.cast::<c_void>(),
                (&raw const mask4).cast::<c_void>(),
                size_of::<sockaddr_in>(),
            );
        }

        AF_INET6 => {
            /* uninitialized in the C; set by the memset() below */
            let mut mask6: sockaddr_in6 = core::mem::zeroed();
            let mut i: c_int;

            if bits < 0 || bits > 128 {
                return -1;
            }
            memset(
                (&raw mut mask6).cast::<c_void>(),
                0,
                size_of::<sockaddr_in6>(),
            );
            i = 0;
            while i < 16 {
                if bits <= 0 {
                    (*s6_addr(&raw mut mask6.sin6_addr))[i as usize] = 0;
                } else if bits >= 8 {
                    (*s6_addr(&raw mut mask6.sin6_addr))[i as usize] = 0xff;
                } else {
                    /* an int, converted to uint8; bits is 1 to 7 here */
                    (*s6_addr(&raw mut mask6.sin6_addr))[i as usize] =
                        ((0xff << (8 - bits as c_int)) & 0xff) as uint8;
                }
                /* bits goes from at most 128 down by 8 sixteen times */
                bits -= 8;
                i += 1;
            }
            memcpy(
                mask.cast::<c_void>(),
                (&raw const mask6).cast::<c_void>(),
                size_of::<sockaddr_in6>(),
            );
        }

        _ => {
            return -1;
        }
    }

    /* int converted to sa_family_t */
    (*mask).ss_family = family as sa_family_t;
    0
}

/*
 * Run the callback function for the addr/mask, after making sure the
 * mask is sane for the addr.
 */
#[allow(dead_code)]
unsafe fn run_ifaddr_callback(
    callback: PgIfAddrCallback,
    cb_data: *mut c_void,
    addr: *mut sockaddr,
    mut mask: *mut sockaddr,
) {
    let mut fullmask: MaybeUninit<sockaddr_storage> = MaybeUninit::uninit();

    if addr.is_null() {
        return;
    }

    /* Check that the mask is valid */
    if !mask.is_null() {
        if (*mask).sa_family != (*addr).sa_family {
            mask = null_mut();
        } else if (*mask).sa_family as c_int == AF_INET {
            if (*(mask as *mut sockaddr_in)).sin_addr.s_addr == INADDR_ANY {
                mask = null_mut();
            }
        } else if (*mask).sa_family as c_int == AF_INET6 {
            if IN6_IS_ADDR_UNSPECIFIED(&raw const (*(mask as *mut sockaddr_in6)).sin6_addr) != 0 {
                mask = null_mut();
            }
        }
    }

    /* If mask is invalid, generate our own fully-set mask */
    if mask.is_null() {
        pg_sockaddr_cidr_mask(
            fullmask.as_mut_ptr(),
            null_mut(),
            (*addr).sa_family as c_int,
        );
        mask = fullmask.as_mut_ptr() as *mut sockaddr;
    }

    callback.unwrap_unchecked()(addr, mask, cb_data);
}

/*
 * The Win32 version below, and the two for platforms with neither WIN32 nor
 * HAVE_GETIFADDRS, are not compiled on the platforms the port is built on
 * (macOS and Linux both have getifaddrs()).  The Winsock names, and the
 * <sys/ioctl.h> and <net/if.h> names of the SIOCGIFCONF version (struct
 * ifconf, struct ifreq with its ifr_addr macro, ioctl() and its requests,
 * socket(), close(), realloc() and free()), have no bindings or twins yet:
 * a build on such a platform fails to compile here until they are added.
 */

/*
 * Enumerate the system's network interface addresses and call the callback
 * for each one.  Returns 0 if successful, -1 if trouble.
 *
 * This version is for Win32.  Uses the Winsock 2 functions (ie: ws2_32.dll)
 */
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_foreach_ifaddr(
    callback: PgIfAddrCallback,
    cb_data: *mut c_void,
) -> c_int {
    let mut ptr: *mut INTERFACE_INFO;
    let mut ii: *mut INTERFACE_INFO = null_mut();
    let mut length: c_ulong = 0;
    let mut i: c_ulong;
    let mut n_ii: c_ulong = 0;
    let sock: SOCKET;
    let mut error: c_int;

    sock = WSASocket(AF_INET, SOCK_DGRAM, 0, null_mut(), 0, 0);
    if sock == INVALID_SOCKET {
        return -1;
    }

    while n_ii < 1024 {
        n_ii += 64;
        ptr = realloc(
            ii as *mut c_void,
            size_of::<INTERFACE_INFO>() * n_ii as usize,
        ) as *mut INTERFACE_INFO;
        if ptr.is_null() {
            free(ii as *mut c_void);
            closesocket(sock);
            *errno() = ENOMEM;
            return -1;
        }

        ii = ptr;
        if WSAIoctl(
            sock,
            SIO_GET_INTERFACE_LIST,
            null_mut(),
            0,
            ii as *mut c_void,
            (n_ii as usize * size_of::<INTERFACE_INFO>()) as c_ulong,
            &raw mut length,
            null_mut(),
            None,
        ) == SOCKET_ERROR
        {
            error = WSAGetLastError();
            if error == WSAEFAULT || error == WSAENOBUFS {
                continue; /* need to make the buffer bigger */
            }
            closesocket(sock);
            free(ii as *mut c_void);
            return -1;
        }

        break;
    }

    i = 0;
    while i < length / size_of::<INTERFACE_INFO>() as c_ulong {
        run_ifaddr_callback(
            callback,
            cb_data,
            (&raw mut (*ii.offset(i as isize)).iiAddress) as *mut sockaddr,
            (&raw mut (*ii.offset(i as isize)).iiNetmask) as *mut sockaddr,
        );
        i += 1;
    }

    closesocket(sock);
    free(ii as *mut c_void);
    0
}

/*
 * Enumerate the system's network interface addresses and call the callback
 * for each one.  Returns 0 if successful, -1 if trouble.
 *
 * This version uses the getifaddrs() interface, which is available on
 * BSDs, macOS, Solaris, illumos and Linux.
 */
#[cfg(all(not(windows), HAVE_GETIFADDRS))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_foreach_ifaddr(
    callback: PgIfAddrCallback,
    cb_data: *mut c_void,
) -> c_int {
    let mut ifa: *mut ifaddrs = null_mut();
    let mut l: *mut ifaddrs;

    if getifaddrs(&raw mut ifa) < 0 {
        return -1;
    }

    l = ifa;
    while !l.is_null() {
        run_ifaddr_callback(callback, cb_data, (*l).ifa_addr, (*l).ifa_netmask);
        l = (*l).ifa_next;
    }

    freeifaddrs(ifa);
    0
}

/*
 * Remaining Unixes use SIOCGIFCONF. Some only return IPv4 information
 * here, so this is the least preferred method. Note that there is no
 * standard way to iterate the struct ifreq returned in the array.
 * On some OSs the structures are padded large enough for any address,
 * on others you have to calculate the size of the struct ifreq.
 */

/* Some OSs have _SIZEOF_ADDR_IFREQ, so just use that */
/* (that one would be the system header's, as a twin in libc.rs) */
#[cfg(all(not(windows), not(HAVE_GETIFADDRS), SIOCGIFCONF, _SIZEOF_ADDR_IFREQ))]
use pg_sys::libc::_SIZEOF_ADDR_IFREQ;

/* Calculate based on sockaddr.sa_len */
/*
 * #define _SIZEOF_ADDR_IFREQ(ifr) \
 *		((ifr).ifr_addr.sa_len > sizeof(struct sockaddr) ? \
 *		 (sizeof(struct ifreq) - sizeof(struct sockaddr) + \
 *		  (ifr).ifr_addr.sa_len) : sizeof(struct ifreq))
 *
 * (sa_len, a uint8, compared with and added to size_t values)
 */
#[cfg(all(
    not(windows),
    not(HAVE_GETIFADDRS),
    SIOCGIFCONF,
    not(_SIZEOF_ADDR_IFREQ),
    HAVE_STRUCT_SOCKADDR_SA_LEN
))]
unsafe fn _SIZEOF_ADDR_IFREQ(ifr: *const ifreq) -> usize {
    if (*ifr_addr(ifr)).sa_len as usize > size_of::<sockaddr>() {
        size_of::<ifreq>() - size_of::<sockaddr>() + (*ifr_addr(ifr)).sa_len as usize
    } else {
        size_of::<ifreq>()
    }
}

/* Padded ifreq structure, simple */
/*
 * #define _SIZEOF_ADDR_IFREQ(ifr) \
 *	sizeof (struct ifreq)
 */
#[cfg(all(
    not(windows),
    not(HAVE_GETIFADDRS),
    SIOCGIFCONF,
    not(_SIZEOF_ADDR_IFREQ),
    not(HAVE_STRUCT_SOCKADDR_SA_LEN)
))]
unsafe fn _SIZEOF_ADDR_IFREQ(_ifr: *const ifreq) -> usize {
    size_of::<ifreq>()
}

/*
 * Enumerate the system's network interface addresses and call the callback
 * for each one.  Returns 0 if successful, -1 if trouble.
 *
 * This version uses ioctl(SIOCGIFCONF).
 *
 * (`x.ifr_addr` is a macro of <net/if.h> naming a member of a union in
 * struct ifreq; it is written ifr_addr(&x), as an accessor twin in libc.rs
 * would be.)
 */
#[cfg(all(not(windows), not(HAVE_GETIFADDRS), SIOCGIFCONF))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_foreach_ifaddr(
    callback: PgIfAddrCallback,
    cb_data: *mut c_void,
) -> c_int {
    /* uninitialized in the C */
    let mut ifc: ifconf = core::mem::zeroed();
    let mut ifr: *mut ifreq;
    let end: *mut ifreq;
    /* uninitialized in the C */
    let mut addr: ifreq = core::mem::zeroed();
    /* uninitialized in the C */
    let mut mask: ifreq = core::mem::zeroed();
    let mut ptr: *mut c_char;
    let mut buffer: *mut c_char = null_mut();
    let mut n_buffer: usize = 1024;
    let sock: pgsocket;

    sock = socket(AF_INET, SOCK_DGRAM, 0);
    if sock == PGINVALID_SOCKET {
        return -1;
    }

    while n_buffer < 1024 * 100 {
        n_buffer += 1024;
        ptr = realloc(buffer as *mut c_void, n_buffer) as *mut c_char;
        if ptr.is_null() {
            free(buffer as *mut c_void);
            close(sock);
            *errno() = ENOMEM;
            return -1;
        }

        memset((&raw mut ifc).cast::<c_void>(), 0, size_of::<ifconf>());
        buffer = ptr;
        ifc.ifc_buf = buffer;
        /* size_t converted to int */
        ifc.ifc_len = n_buffer as c_int;

        if ioctl(sock, SIOCGIFCONF, &raw mut ifc) < 0 {
            if *errno() == EINVAL {
                continue;
            }
            free(buffer as *mut c_void);
            close(sock);
            return -1;
        }

        /*
         * Some Unixes try to return as much data as possible, with no
         * indication of whether enough space allocated. Don't believe we have
         * it all unless there's lots of slop.
         */
        /* (int compared with size_t: converted to size_t) */
        if (ifc.ifc_len as usize) < n_buffer - 1024 {
            break;
        }
    }

    end = buffer.offset(ifc.ifc_len as isize) as *mut ifreq;
    ifr = ifc.ifc_req;
    while ifr < end {
        memcpy(
            (&raw mut addr).cast::<c_void>(),
            ifr as *const c_void,
            size_of::<ifreq>(),
        );
        memcpy(
            (&raw mut mask).cast::<c_void>(),
            ifr as *const c_void,
            size_of::<ifreq>(),
        );
        if ioctl(sock, SIOCGIFADDR, &raw mut addr, size_of::<ifreq>()) == 0
            && ioctl(sock, SIOCGIFNETMASK, &raw mut mask, size_of::<ifreq>()) == 0
        {
            run_ifaddr_callback(
                callback,
                cb_data,
                ifr_addr(&raw mut addr),
                ifr_addr(&raw mut mask),
            );
        }
        ifr = (ifr as *mut c_char).add(_SIZEOF_ADDR_IFREQ(ifr)) as *mut ifreq;
    }

    free(buffer as *mut c_void);
    close(sock);
    0
}

/*
 * Enumerate the system's network interface addresses and call the callback
 * for each one.  Returns 0 if successful, -1 if trouble.
 *
 * This version is our fallback if there's no known way to get the
 * interface addresses.  Just return the standard loopback addresses.
 */
#[cfg(all(not(windows), not(HAVE_GETIFADDRS), not(SIOCGIFCONF)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_foreach_ifaddr(
    callback: PgIfAddrCallback,
    cb_data: *mut c_void,
) -> c_int {
    /* uninitialized in the C; each is set by a memset() below */
    let mut addr: sockaddr_in = core::mem::zeroed();
    let mut mask: sockaddr_storage = core::mem::zeroed();
    let mut addr6: sockaddr_in6 = core::mem::zeroed();

    /* addr 127.0.0.1/8 */
    memset(
        (&raw mut addr).cast::<c_void>(),
        0,
        size_of::<sockaddr_in>(),
    );
    /* int converted to sa_family_t */
    addr.sin_family = AF_INET as sa_family_t;
    addr.sin_addr.s_addr = pg_ntoh32(0x7f000001);
    memset(
        (&raw mut mask).cast::<c_void>(),
        0,
        size_of::<sockaddr_storage>(),
    );
    pg_sockaddr_cidr_mask(&raw mut mask, c"8".as_ptr() as *mut c_char, AF_INET);
    run_ifaddr_callback(
        callback,
        cb_data,
        (&raw mut addr) as *mut sockaddr,
        (&raw mut mask) as *mut sockaddr,
    );

    /* addr ::1/128 */
    memset(
        (&raw mut addr6).cast::<c_void>(),
        0,
        size_of::<sockaddr_in6>(),
    );
    addr6.sin6_family = AF_INET6 as sa_family_t;
    (*s6_addr(&raw mut addr6.sin6_addr))[15] = 1;
    memset(
        (&raw mut mask).cast::<c_void>(),
        0,
        size_of::<sockaddr_storage>(),
    );
    pg_sockaddr_cidr_mask(&raw mut mask, c"128".as_ptr() as *mut c_char, AF_INET6);
    run_ifaddr_callback(
        callback,
        cb_data,
        (&raw mut addr6) as *mut sockaddr,
        (&raw mut mask) as *mut sockaddr,
    );

    0
}
