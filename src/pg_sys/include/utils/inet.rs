//! Twins of the macros and inline functions in src/include/utils/inet.h.

use core::ffi::*;

use crate::libc::AF_INET;
use crate::*;

/*
 * We use these values for the "family" field.
 *
 * Referencing all of the non-AF_INET types to AF_INET lets us work on
 * machines which did not have the appropriate address family (like
 * inet6 addresses when AF_INET6 wasn't present) but didn't cause a
 * dump/reload requirement.  Pre-7.4 databases used AF_INET for the family
 * type on disk.
 *
 * Both are int expressions in C.  inet.h does not include <sys/socket.h>
 * itself, so whether bindgen can evaluate them depends on what the other
 * headers in wrapper.h happen to include on the platform.  They are in
 * BLOCKLIST so that these twins are the only definitions either way.
 */

/// `#define PGSQL_AF_INET (AF_INET + 0)`
#[allow(clippy::identity_op)]
pub const PGSQL_AF_INET: c_int = AF_INET + 0;

/// `#define PGSQL_AF_INET6 (AF_INET + 1)`
pub const PGSQL_AF_INET6: c_int = AF_INET + 1;

/*
 *	Access macros.  We use VARDATA_ANY so that we can process short-header
 *	varlena values without detoasting them.  This requires a trick:
 *	VARDATA_ANY assumes the varlena header is already filled in, which is
 *	not the case when constructing a new value (until SET_INET_VARSIZE is
 *	called, which we typically can't do till the end).  Therefore, we
 *	always initialize the newly-allocated value to zeroes (using palloc0).
 *	A zero length word will look like the not-1-byte case to VARDATA_ANY,
 *	and so we correctly construct an uncompressed value.
 *
 *	Note that ip_addrsize(), ip_maxbits(), and SET_INET_VARSIZE() require
 *	the family field to be set correctly.
 *
 * ip_family(), ip_bits() and ip_addr() are lvalues in C (network.c assigns
 * through them), so their twins return the address of the field, to be
 * dereferenced where the C reads or assigns it.  The fields are unsigned
 * char; where the C reads one in an expression it is promoted to int, and
 * the caller writes that promotion.  ip_addr() names an array, which decays
 * to a pointer to its first byte wherever the C uses it, so its twin returns
 * that pointer and is not dereferenced.
 */

/// `#define ip_family(inetptr) (((inet_struct *) VARDATA_ANY(inetptr))->family)`
#[inline(always)]
pub unsafe fn ip_family(inetptr: *const inet) -> *mut c_uchar {
    &raw mut (*(VARDATA_ANY(inetptr) as *mut inet_struct)).family
}

/// `#define ip_bits(inetptr) (((inet_struct *) VARDATA_ANY(inetptr))->bits)`
#[inline(always)]
pub unsafe fn ip_bits(inetptr: *const inet) -> *mut c_uchar {
    &raw mut (*(VARDATA_ANY(inetptr) as *mut inet_struct)).bits
}

/// `#define ip_addr(inetptr) (((inet_struct *) VARDATA_ANY(inetptr))->ipaddr)`
#[inline(always)]
pub unsafe fn ip_addr(inetptr: *const inet) -> *mut c_uchar {
    (&raw mut (*(VARDATA_ANY(inetptr) as *mut inet_struct)).ipaddr).cast::<c_uchar>()
}

/// ```c
/// #define ip_addrsize(inetptr) \
///     (ip_family(inetptr) == PGSQL_AF_INET ? 4 : 16)
/// ```
///
/// The family is promoted to int for the comparison; the result is an int.
#[inline(always)]
pub unsafe fn ip_addrsize(inetptr: *const inet) -> c_int {
    if *ip_family(inetptr) as c_int == PGSQL_AF_INET {
        4
    } else {
        16
    }
}

/// `#define ip_maxbits(inetptr) (ip_family(inetptr) == PGSQL_AF_INET ? 32 : 128)`
///
/// The family is promoted to int for the comparison; the result is an int.
#[inline(always)]
pub unsafe fn ip_maxbits(inetptr: *const inet) -> c_int {
    if *ip_family(inetptr) as c_int == PGSQL_AF_INET {
        32
    } else {
        128
    }
}

/// ```c
/// #define SET_INET_VARSIZE(dst) \
///     SET_VARSIZE(dst, VARHDRSZ + offsetof(inet_struct, ipaddr) + \
///                 ip_addrsize(dst))
/// ```
///
/// VARHDRSZ is an int32 and offsetof a size_t, so the sum is computed in
/// size_t, the int from ip_addrsize being converted to it.
#[inline(always)]
pub unsafe fn SET_INET_VARSIZE(dst: *mut inet) {
    SET_VARSIZE(
        dst,
        (VARHDRSZ as Size)
            .wrapping_add(core::mem::offset_of!(inet_struct, ipaddr))
            .wrapping_add(ip_addrsize(dst) as Size),
    );
}

/*
 * fmgr interface macros
 */

/// ```c
/// static inline inet *
/// DatumGetInetPP(Datum X)
/// {
///     return (inet *) PG_DETOAST_DATUM_PACKED(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetInetPP(X: Datum) -> *mut inet {
    PG_DETOAST_DATUM_PACKED(X) as *mut inet
}

/// ```c
/// static inline Datum
/// InetPGetDatum(const inet *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_INET_P(x) return InetPGetDatum(x)` is written
/// `return InetPGetDatum(x)`.
#[inline(always)]
pub fn InetPGetDatum(X: *const inet) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_INET_PP(n) DatumGetInetPP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_INET_PP(fcinfo: FunctionCallInfo, n: usize) -> *mut inet {
    DatumGetInetPP(PG_GETARG_DATUM(fcinfo, n))
}

/// macaddr is a fixed-length pass-by-reference datatype
///
/// ```c
/// static inline macaddr *
/// DatumGetMacaddrP(Datum X)
/// {
///     return (macaddr *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetMacaddrP(X: Datum) -> *mut macaddr {
    DatumGetPointer(X) as *mut macaddr
}

/// ```c
/// static inline Datum
/// MacaddrPGetDatum(const macaddr *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_MACADDR_P(x) return MacaddrPGetDatum(x)` is written
/// `return MacaddrPGetDatum(x)`.
#[inline(always)]
pub fn MacaddrPGetDatum(X: *const macaddr) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_MACADDR_P(n) DatumGetMacaddrP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_MACADDR_P(fcinfo: FunctionCallInfo, n: usize) -> *mut macaddr {
    DatumGetMacaddrP(PG_GETARG_DATUM(fcinfo, n))
}

/// macaddr8 is a fixed-length pass-by-reference datatype
///
/// ```c
/// static inline macaddr8 *
/// DatumGetMacaddr8P(Datum X)
/// {
///     return (macaddr8 *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetMacaddr8P(X: Datum) -> *mut macaddr8 {
    DatumGetPointer(X) as *mut macaddr8
}

/// ```c
/// static inline Datum
/// Macaddr8PGetDatum(const macaddr8 *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_MACADDR8_P(x) return Macaddr8PGetDatum(x)` is written
/// `return Macaddr8PGetDatum(x)`.
#[inline(always)]
pub fn Macaddr8PGetDatum(X: *const macaddr8) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_MACADDR8_P(n) DatumGetMacaddr8P(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_MACADDR8_P(fcinfo: FunctionCallInfo, n: usize) -> *mut macaddr8 {
    DatumGetMacaddr8P(PG_GETARG_DATUM(fcinfo, n))
}
