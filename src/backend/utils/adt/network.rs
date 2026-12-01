/*
 *	PostgreSQL type definitions for the INET and CIDR types.
 *
 *	src/backend/utils/adt/network.rs
 *
 *	Jon Postel RIP 16 Oct 1998
 *
 * Ported from network.c.
 */

use core::ffi::{c_char, c_double, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{AF_INET, NI_MAXHOST, NI_NUMERICHOST, memcmp, memcpy, strchr, strlen};
use pg_sys::*;

pg_check_decl!(inet_in(_));
pg_check_decl!(cidr_in(_));
pg_check_decl!(inet_out(_));
pg_check_decl!(cidr_out(_));
pg_check_decl!(inet_recv(_));
pg_check_decl!(cidr_recv(_));
pg_check_decl!(inet_send(_));
pg_check_decl!(cidr_send(_));
pg_check_decl!(inet_to_cidr(_));
pg_check_decl!(inet_set_masklen(_));
pg_check_decl!(cidr_set_masklen(_));
pg_check_decl!(cidr_set_masklen_internal(_, _));
pg_check_decl!(network_cmp(_));
pg_check_decl!(network_sortsupport(_));
pg_check_decl!(network_lt(_));
pg_check_decl!(network_le(_));
pg_check_decl!(network_eq(_));
pg_check_decl!(network_ge(_));
pg_check_decl!(network_gt(_));
pg_check_decl!(network_ne(_));
pg_check_decl!(network_smaller(_));
pg_check_decl!(network_larger(_));
pg_check_decl!(hashinet(_));
pg_check_decl!(hashinetextended(_));
pg_check_decl!(network_sub(_));
pg_check_decl!(network_subeq(_));
pg_check_decl!(network_sup(_));
pg_check_decl!(network_supeq(_));
pg_check_decl!(network_overlap(_));
pg_check_decl!(network_subset_support(_));
pg_check_decl!(network_host(_));
pg_check_decl!(network_show(_));
pg_check_decl!(inet_abbrev(_));
pg_check_decl!(cidr_abbrev(_));
pg_check_decl!(network_masklen(_));
pg_check_decl!(network_family(_));
pg_check_decl!(network_broadcast(_));
pg_check_decl!(network_network(_));
pg_check_decl!(network_netmask(_));
pg_check_decl!(network_hostmask(_));
pg_check_decl!(inet_same_family(_));
pg_check_decl!(inet_merge(_));
pg_check_decl!(convert_network_to_scalar(_, _, _));
pg_check_decl!(bitncmp(_, _, _));
pg_check_decl!(bitncommon(_, _, _));
pg_check_decl!(network_scan_first(_));
pg_check_decl!(network_scan_last(_));
pg_check_decl!(inet_client_addr(_));
pg_check_decl!(inet_client_port(_));
pg_check_decl!(inet_server_addr(_));
pg_check_decl!(inet_server_port(_));
pg_check_decl!(inetnot(_));
pg_check_decl!(inetand(_));
pg_check_decl!(inetor(_));
pg_check_decl!(inetpl(_));
pg_check_decl!(inetmi_int8(_));
pg_check_decl!(inetmi(_));
pg_check_decl!(clean_ipv6_addr(_, _));

/*
 * An IPv4 netmask size is a value in the range of 0 - 32, which is
 * represented with 6 bits in inet/cidr abbreviated keys where possible.
 *
 * An IPv4 inet/cidr abbreviated key can use up to 25 bits for subnet
 * component.
 */
/* #define ABBREV_BITS_INET4_NETMASK_SIZE	6 */
const ABBREV_BITS_INET4_NETMASK_SIZE: c_int = 6;
/* #define ABBREV_BITS_INET4_SUBNET		25 */
const ABBREV_BITS_INET4_SUBNET: c_int = 25;

/*
 * The size of the local buffers that hold a formatted address:
 * sizeof("xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:255.255.255.255/128")
 */
const INET_TMP_LEN: usize = b"xxxx:xxxx:xxxx:xxxx:xxxx:xxxx:255.255.255.255/128\0".len();

/* sortsupport for inet/cidr */
#[repr(C)]
struct network_sortsupport_state {
    input_count: int64, /* number of non-null values seen */
    estimating: bool,   /* true if estimating cardinality */

    abbr_card: hyperLogLogState, /* cardinality estimator */
}

/*
 * Common INET/CIDR input routine
 */
unsafe fn network_in(src: *mut c_char, is_cidr: bool, escontext: *mut Node) -> *mut inet {
    pg_func!(network_in);
    let bits: c_int;
    let dst: *mut inet;

    dst = palloc0_object::<inet>();

    /*
     * First, check to see if this is an IPv6 or IPv4 address.  IPv6 addresses
     * will have a : somewhere in them (several, in fact) so if there is one
     * present, assume it's V6, otherwise assume it's V4.
     */

    if !strchr(src, b':' as c_int).is_null() {
        *ip_family(dst) = PGSQL_AF_INET6 as c_uchar;
    } else {
        *ip_family(dst) = PGSQL_AF_INET as c_uchar;
    }

    bits = pg_inet_net_pton(
        *ip_family(dst) as c_int,
        src,
        ip_addr(dst) as *mut c_void,
        (if is_cidr { ip_addrsize(dst) } else { -1 }) as usize,
    );
    if (bits < 0) || (bits > ip_maxbits(dst)) {
        ereturn!(
            escontext,
            null_mut(),
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            /* translator: first %s is inet or cidr */
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                if is_cidr { c"cidr" } else { c"inet" },
                src
            )
        );
    }

    /*
     * Error check: CIDR values must not have any bits set beyond the masklen.
     */
    if is_cidr {
        if !addressOK(ip_addr(dst), bits, *ip_family(dst) as c_int) {
            ereturn!(
                escontext,
                null_mut(),
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid cidr value: \"%s\"", src),
                errdetail!("Value has bits set to right of mask.")
            );
        }
    }

    *ip_bits(dst) = bits as c_uchar;
    SET_INET_VARSIZE(dst);

    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_in(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    InetPGetDatum(network_in(src, false, (*fcinfo).context))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_in(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    InetPGetDatum(network_in(src, true, (*fcinfo).context))
}

/*
 * Common INET/CIDR output routine
 */
unsafe fn network_out(src: *mut inet, is_cidr: bool) -> *mut c_char {
    pg_func!(network_out);
    /* uninitialized in the C */
    let mut tmp: [c_char; INET_TMP_LEN] = [0; INET_TMP_LEN];
    let dst: *mut c_char;
    let len: c_int;

    dst = pg_inet_net_ntop(
        *ip_family(src) as c_int,
        ip_addr(src) as *const c_void,
        *ip_bits(src) as c_int,
        tmp.as_mut_ptr(),
        size_of_val(&tmp),
    );
    if dst.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("could not format inet value: %m")
        );
    }

    /* For CIDR, add /n if not present */
    if is_cidr && strchr(tmp.as_ptr(), b'/' as c_int).is_null() {
        len = strlen(tmp.as_ptr()) as c_int;
        snprintf!(
            tmp.as_mut_ptr().offset(len as isize),
            size_of_val(&tmp) - len as usize,
            "/%u",
            *ip_bits(src) as c_uint
        );
    }

    pstrdup(tmp.as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_out(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);

    CStringGetDatum(network_out(src, false))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_out(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);

    CStringGetDatum(network_out(src, true))
}

/*
 *		network_recv		- converts external binary format to inet
 *
 * The external representation is (one byte apiece for)
 * family, bits, is_cidr, address length, address in network byte order.
 *
 * Presence of is_cidr is largely for historical reasons, though it might
 * allow some code-sharing on the client side.  We send it correctly on
 * output, but ignore the value on input.
 */
#[allow(unused_assignments)] /* the C stores is_cidr in i and never reads it */
unsafe fn network_recv(buf: StringInfo, is_cidr: bool) -> *mut inet {
    pg_func!(network_recv);
    let addr: *mut inet;
    let addrptr: *mut c_char;
    let bits: c_int;
    let nb: c_int;
    let mut i: c_int;

    /* make sure any unused bits in a CIDR value are zeroed */
    addr = palloc0_object::<inet>();

    *ip_family(addr) = pq_getmsgbyte(buf) as c_uchar;
    if *ip_family(addr) as c_int != PGSQL_AF_INET && *ip_family(addr) as c_int != PGSQL_AF_INET6 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            /* translator: %s is inet or cidr */
            errmsg!(
                "invalid address family in external \"%s\" value",
                if is_cidr { c"cidr" } else { c"inet" }
            )
        );
    }
    bits = pq_getmsgbyte(buf);
    if bits < 0 || bits > ip_maxbits(addr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            /* translator: %s is inet or cidr */
            errmsg!(
                "invalid bits in external \"%s\" value",
                if is_cidr { c"cidr" } else { c"inet" }
            )
        );
    }
    *ip_bits(addr) = bits as c_uchar;
    i = pq_getmsgbyte(buf); /* ignore is_cidr */
    nb = pq_getmsgbyte(buf);
    if nb != ip_addrsize(addr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            /* translator: %s is inet or cidr */
            errmsg!(
                "invalid length in external \"%s\" value",
                if is_cidr { c"cidr" } else { c"inet" }
            )
        );
    }

    addrptr = ip_addr(addr) as *mut c_char;
    i = 0;
    while i < nb {
        *addrptr.offset(i as isize) = pq_getmsgbyte(buf) as c_char;
        i += 1;
    }

    /*
     * Error check: CIDR values must not have any bits set beyond the masklen.
     */
    if is_cidr {
        if !addressOK(ip_addr(addr), bits, *ip_family(addr) as c_int) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                errmsg!("invalid external \"cidr\" value"),
                errdetail!("Value has bits set to right of mask.")
            );
        }
    }

    SET_INET_VARSIZE(addr);

    addr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    InetPGetDatum(network_recv(buf, false))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    InetPGetDatum(network_recv(buf, true))
}

/*
 *		network_send		- converts inet to binary format
 */
unsafe fn network_send(addr: *mut inet, is_cidr: bool) -> *mut bytea {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let addrptr: *mut c_char;
    let nb: c_int;
    let mut i: c_int;

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendbyte(buf.as_mut_ptr(), *ip_family(addr));
    pq_sendbyte(buf.as_mut_ptr(), *ip_bits(addr));
    pq_sendbyte(buf.as_mut_ptr(), is_cidr as uint8);
    nb = ip_addrsize(addr);
    pq_sendbyte(buf.as_mut_ptr(), nb as uint8);
    addrptr = ip_addr(addr) as *mut c_char;
    i = 0;
    while i < nb {
        pq_sendbyte(buf.as_mut_ptr(), *addrptr.offset(i as isize) as uint8);
        i += 1;
    }
    pq_endtypsend(buf.as_mut_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_send(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(network_send(addr, false))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_send(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(network_send(addr, true))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_to_cidr(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inet_to_cidr);
    let src: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let bits: c_int;

    bits = *ip_bits(src) as c_int;

    /* safety check */
    if (bits < 0) || (bits > ip_maxbits(src)) {
        elog!(ERROR, "invalid inet bit length: %d", bits);
    }

    InetPGetDatum(cidr_set_masklen_internal(src, bits))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_set_masklen(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inet_set_masklen);
    let src: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let mut bits: c_int = PG_GETARG_INT32(fcinfo, 1);
    let dst: *mut inet;

    if bits == -1 {
        bits = ip_maxbits(src);
    }

    if (bits < 0) || (bits > ip_maxbits(src)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid mask length: %d", bits)
        );
    }

    /* clone the original data */
    dst = palloc(VARSIZE_ANY(src)) as *mut inet;
    memcpy(dst as *mut c_void, src as *const c_void, VARSIZE_ANY(src));

    *ip_bits(dst) = bits as c_uchar;

    InetPGetDatum(dst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_set_masklen(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(cidr_set_masklen);
    let src: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let mut bits: c_int = PG_GETARG_INT32(fcinfo, 1);

    if bits == -1 {
        bits = ip_maxbits(src);
    }

    if (bits < 0) || (bits > ip_maxbits(src)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid mask length: %d", bits)
        );
    }

    InetPGetDatum(cidr_set_masklen_internal(src, bits))
}

/*
 * Copy src and set mask length to 'bits' (which must be valid for the family)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_set_masklen_internal(src: *const inet, bits: c_int) -> *mut inet {
    let dst: *mut inet = palloc0_object::<inet>();

    *ip_family(dst) = *ip_family(src);
    *ip_bits(dst) = bits as c_uchar;

    if bits > 0 {
        Assert!(bits <= ip_maxbits(dst));

        /* Clone appropriate bytes of the address, leaving the rest 0 */
        memcpy(
            ip_addr(dst) as *mut c_void,
            ip_addr(src) as *const c_void,
            ((bits + 7) / 8) as usize,
        );

        /* Clear any unwanted bits in the last partial byte */
        if bits % 8 != 0 {
            let p: *mut c_uchar = ip_addr(dst).offset((bits / 8) as isize);

            *p = (*p as c_int & !(0xFF >> (bits % 8))) as c_uchar;
        }
    }

    /* Set varlena header correctly */
    SET_INET_VARSIZE(dst);

    dst
}

/*
 *	Basic comparison function for sorting and inet/cidr comparisons.
 *
 * Comparison is first on the common bits of the network part, then on
 * the length of the network part, and then on the whole unmasked address.
 * The effect is that the network part is the major sort key, and for
 * equal network parts we sort on the host part.  Note this is only sane
 * for CIDR if address bits to the right of the mask are guaranteed zero;
 * otherwise logically-equal CIDRs might compare different.
 */

unsafe fn network_cmp_internal(a1: *mut inet, a2: *mut inet) -> int32 {
    if *ip_family(a1) == *ip_family(a2) {
        let mut order: c_int;

        order = bitncmp(
            ip_addr(a1),
            ip_addr(a2),
            Min(*ip_bits(a1) as c_int, *ip_bits(a2) as c_int),
        );
        if order != 0 {
            return order;
        }
        order = (*ip_bits(a1) as c_int) - (*ip_bits(a2) as c_int);
        if order != 0 {
            return order;
        }
        return bitncmp(ip_addr(a1), ip_addr(a2), ip_maxbits(a1));
    }

    *ip_family(a1) as c_int - *ip_family(a2) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    Int32GetDatum(network_cmp_internal(a1, a2))
}

/*
 * SortSupport strategy routine
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(network_fast_cmp);
    (*ssup).ssup_extra = null_mut();

    if (*ssup).abbreviate {
        let uss: *mut network_sortsupport_state;
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

        uss = palloc_object::<network_sortsupport_state>();
        (*uss).input_count = 0;
        (*uss).estimating = true;
        initHyperLogLog(&raw mut (*uss).abbr_card, 10);

        (*ssup).ssup_extra = uss as *mut c_void;

        (*ssup).comparator = Some(ssup_datum_unsigned_cmp);
        (*ssup).abbrev_converter = Some(network_abbrev_convert);
        (*ssup).abbrev_abort = Some(network_abbrev_abort);
        (*ssup).abbrev_full_comparator = Some(network_fast_cmp);

        MemoryContextSwitchTo(oldcontext);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SortSupport comparison func
 *
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 * Likewise network_abbrev_abort and network_abbrev_convert.
 */
#[allow(unused_variables)]
unsafe extern "C" fn network_fast_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut inet = DatumGetInetPP(x);
    let arg2: *mut inet = DatumGetInetPP(y);

    network_cmp_internal(arg1, arg2)
}

/*
 * Callback for estimating effectiveness of abbreviated key optimization.
 *
 * We pay no attention to the cardinality of the non-abbreviated data, because
 * there is no equality fast-path within authoritative inet comparator.
 */
unsafe extern "C" fn network_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    pg_func!(network_abbrev_abort);
    let uss: *mut network_sortsupport_state = (*ssup).ssup_extra as *mut network_sortsupport_state;
    let abbr_card: c_double;

    if memtupcount < 10000 || (*uss).input_count < 10000 || !(*uss).estimating {
        return false;
    }

    abbr_card = estimateHyperLogLog(&raw mut (*uss).abbr_card);

    /*
     * If we have >100k distinct values, then even if we were sorting many
     * billion rows we'd likely still break even, and the penalty of undoing
     * that many rows of abbrevs would probably not be worth it. At this point
     * we stop counting because we know that we're now fully committed.
     */
    if abbr_card > 100000.0 {
        if trace_sort {
            elog!(
                LOG,
                "network_abbrev: estimation ends at cardinality %f after %lld values (%d rows)",
                abbr_card,
                (*uss).input_count,
                memtupcount
            );
        }
        (*uss).estimating = false;
        return false;
    }

    /*
     * Target minimum cardinality is 1 per ~2k of non-null inputs. 0.5 row
     * fudge factor allows us to abort earlier on genuinely pathological data
     * where we've had exactly one abbreviated value in the first 2k
     * (non-null) rows.
     */
    if abbr_card < (*uss).input_count as c_double / 2000.0 + 0.5 {
        if trace_sort {
            elog!(
                LOG,
                "network_abbrev: aborting abbreviation at cardinality %f below threshold %f after %lld values (%d rows)",
                abbr_card,
                (*uss).input_count as c_double / 2000.0 + 0.5,
                (*uss).input_count,
                memtupcount
            );
        }
        return true;
    }

    if trace_sort {
        elog!(
            LOG,
            "network_abbrev: cardinality %f after %lld values (%d rows)",
            abbr_card,
            (*uss).input_count,
            memtupcount
        );
    }

    false
}

/*
 * SortSupport conversion routine. Converts original inet/cidr representation
 * to abbreviated key representation that works with simple 3-way unsigned int
 * comparisons. The network_cmp_internal() rules for sorting inet/cidr datums
 * are followed by abbreviated comparisons by an encoding scheme that
 * conditions keys through careful use of padding.
 *
 * Some background: inet values have three major components (take for example
 * the address 1.2.3.4/24):
 *
 *     * A network, or netmasked bits (1.2.3.0).
 *     * A netmask size (/24).
 *     * A subnet, or bits outside of the netmask (0.0.0.4).
 *
 * cidr values are the same except that with only the first two components --
 * all their subnet bits *must* be zero (1.2.3.0/24).
 *
 * IPv4 and IPv6 are identical in this makeup, with the difference being that
 * IPv4 addresses have a maximum of 32 bits compared to IPv6's 128 bits, so in
 * IPv6 each part may be larger.
 *
 * inet/cidr types compare using these sorting rules. If inequality is detected
 * at any step, comparison is finished. If any rule is a tie, the algorithm
 * drops through to the next to break it:
 *
 *     1. IPv4 always appears before IPv6.
 *     2. Network bits are compared.
 *     3. Netmask size is compared.
 *     4. All bits are compared (having made it here, we know that both
 *        netmasked bits and netmask size are equal, so we're in effect only
 *        comparing subnet bits).
 *
 * When generating abbreviated keys for SortSupport, we pack as much as we can
 * into a datum while ensuring that when comparing those keys as integers,
 * these rules will be respected. Exact contents depend on IP family:
 *
 * IPv4
 * ----
 *
 * We have space to store all netmasked bits, followed by the netmask size,
 * followed by 25 bits of the subnet (25 bits is usually more than enough in
 * practice). cidr datums always have all-zero subnet bits.
 *
 * +----------+-----------------------+--------------+--------------------+
 * | 1 bit IP |    32 bits network    |    6 bits    |   25 bits subnet   |
 * |  family  |        (full)         | network size |    (truncated)     |
 * +----------+-----------------------+--------------+--------------------+
 *
 * IPv6
 * ----
 *
 * +----------+---------------------------------+
 * | 1 bit IP |         63 bits network         |    (up to 65 bits
 * |  family  |           (truncated)           |   network omitted)
 * +----------+---------------------------------+
 */
unsafe extern "C" fn network_abbrev_convert(original: Datum, ssup: SortSupport) -> Datum {
    let uss: *mut network_sortsupport_state = (*ssup).ssup_extra as *mut network_sortsupport_state;
    let authoritative: *mut inet = DatumGetInetPP(original);
    let mut res: Datum;
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut ipaddr_datum: Datum = 0;
    let subnet_bitmask: Datum;
    let mut network: Datum;
    let mut subnet_size: c_int;

    Assert!(
        *ip_family(authoritative) as c_int == PGSQL_AF_INET
            || *ip_family(authoritative) as c_int == PGSQL_AF_INET6
    );

    /*
     * Get an unsigned integer representation of the IP address by taking its
     * first 4 or 8 bytes. Always take all 4 bytes of an IPv4 address. Take
     * the first 8 bytes of an IPv6 address.
     *
     * We're consuming an array of unsigned char, so byteswap on little endian
     * systems (an inet's ipaddr field stores the most significant byte
     * first).
     */
    if *ip_family(authoritative) as c_int == PGSQL_AF_INET {
        /* uninitialized in the C; Rust needs a value before &raw mut */
        let mut ipaddr_datum32: uint32 = 0;

        memcpy(
            (&raw mut ipaddr_datum32) as *mut c_void,
            ip_addr(authoritative) as *const c_void,
            size_of::<uint32>(),
        );

        /*
         * Must byteswap on little-endian machines
         *
         * #ifndef WORDS_BIGENDIAN, which pg_config.h defines exactly when the
         * target is big-endian.
         */
        #[cfg(target_endian = "little")]
        {
            ipaddr_datum = pg_bswap32(ipaddr_datum32) as Datum;
        }
        #[cfg(target_endian = "big")]
        {
            ipaddr_datum = ipaddr_datum32 as Datum;
        }

        /* Initialize result without setting ipfamily bit */
        res = 0 as Datum;
    } else {
        memcpy(
            (&raw mut ipaddr_datum) as *mut c_void,
            ip_addr(authoritative) as *const c_void,
            size_of::<Datum>(),
        );

        /* Must byteswap on little-endian machines */
        ipaddr_datum = DatumBigEndianToNative(ipaddr_datum);

        /* Initialize result with ipfamily (most significant) bit set */
        res = (1 as Datum) << (size_of::<Datum>() * BITS_PER_BYTE as usize - 1);
    }

    /*
     * ipaddr_datum must be "split": high order bits go in "network" component
     * of abbreviated key (often with zeroed bits at the end due to masking),
     * while low order bits go in "subnet" component when there is space for
     * one. This is often accomplished by generating a temp datum subnet
     * bitmask, which we may reuse later when generating the subnet bits
     * themselves.
     *
     * The number of bits in subnet is used to generate a datum subnet
     * bitmask. For example, with a /24 IPv4 datum there are 8 subnet bits
     * (since 32 - 24 is 8), so the final subnet bitmask is B'1111 1111'. We
     * need explicit handling for cases where the ipaddr bits cannot all fit
     * in a datum, though (otherwise we'd incorrectly mask the network
     * component with IPv6 values).
     */
    subnet_size = ip_maxbits(authoritative) - *ip_bits(authoritative) as c_int;
    Assert!(subnet_size >= 0);
    /* subnet size must work with prefix ipaddr cases */
    /* computed in size_t, the int converted to it, and stored back */
    subnet_size = ((subnet_size as usize) % (size_of::<Datum>() * BITS_PER_BYTE as usize)) as c_int;
    if *ip_bits(authoritative) as c_int == 0 {
        /* Fit as many ipaddr bits as possible into subnet */
        subnet_bitmask = (0 as Datum).wrapping_sub(1);
        network = 0;
    } else if (*ip_bits(authoritative) as usize) < size_of::<Datum>() * BITS_PER_BYTE as usize {
        /* Split ipaddr bits between network and subnet */
        subnet_bitmask = ((1 as Datum) << subnet_size).wrapping_sub(1);
        network = ipaddr_datum & !subnet_bitmask;
    } else {
        /* Fit as many ipaddr bits as possible into network */
        subnet_bitmask = 0;
        network = ipaddr_datum;
    }

    if *ip_family(authoritative) as c_int == PGSQL_AF_INET {
        /*
         * IPv4: keep all 32 netmasked bits, netmask size, and most
         * significant 25 subnet bits
         */
        let mut netmask_size: Datum = *ip_bits(authoritative) as Datum;
        let mut subnet: Datum;

        /*
         * Shift left 31 bits: 6 bits netmask size + 25 subnet bits.
         *
         * We don't make any distinction between network bits that are zero
         * due to masking and "true"/non-masked zero bits.  An abbreviated
         * comparison that is resolved by comparing a non-masked and non-zero
         * bit to a masked/zeroed bit is effectively resolved based on
         * ip_bits(), even though the comparison won't reach the netmask_size
         * bits.
         */
        network <<= ABBREV_BITS_INET4_NETMASK_SIZE + ABBREV_BITS_INET4_SUBNET;

        /* Shift size to make room for subnet bits at the end */
        netmask_size <<= ABBREV_BITS_INET4_SUBNET;

        /* Extract subnet bits without shifting them */
        subnet = ipaddr_datum & subnet_bitmask;

        /*
         * If we have more than 25 subnet bits, we can't fit everything. Shift
         * subnet down to avoid clobbering bits that are only supposed to be
         * used for netmask_size.
         *
         * Discarding the least significant subnet bits like this is correct
         * because abbreviated comparisons that are resolved at the subnet
         * level must have had equal netmask_size/ip_bits() values in order to
         * get that far.
         */
        if subnet_size > ABBREV_BITS_INET4_SUBNET {
            subnet >>= subnet_size - ABBREV_BITS_INET4_SUBNET;
        }

        /*
         * Assemble the final abbreviated key without clobbering the ipfamily
         * bit that must remain a zero.
         */
        res |= network | netmask_size | subnet;
    } else {
        /*
         * IPv6: Use as many of the netmasked bits as will fit in final
         * abbreviated key. Avoid clobbering the ipfamily bit that was set
         * earlier.
         */
        res |= network >> 1;
    }

    (*uss).input_count += 1;

    /* Hash abbreviated key */
    if (*uss).estimating {
        let tmp: uint32;

        tmp = DatumGetUInt32(res) ^ (DatumGetUInt64(res) >> 32) as uint32;

        addHyperLogLog(&raw mut (*uss).abbr_card, DatumGetUInt32(hash_uint32(tmp)));
    }

    res
}

/*
 *	Boolean ordering tests.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_lt(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(network_cmp_internal(a1, a2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_le(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(network_cmp_internal(a1, a2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_eq(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(network_cmp_internal(a1, a2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_ge(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(network_cmp_internal(a1, a2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_gt(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(network_cmp_internal(a1, a2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_ne(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(network_cmp_internal(a1, a2) != 0)
}

/*
 * MIN/MAX support functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if network_cmp_internal(a1, a2) < 0 {
        InetPGetDatum(a1)
    } else {
        InetPGetDatum(a2)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_larger(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if network_cmp_internal(a1, a2) > 0 {
        InetPGetDatum(a1)
    } else {
        InetPGetDatum(a2)
    }
}

/*
 * Support function for hash indexes on inet/cidr.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashinet(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let addrsize: c_int = ip_addrsize(addr);

    /* XXX this assumes there are no pad bytes in the data structure */
    hash_any(VARDATA_ANY(addr) as *const c_uchar, addrsize + 2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashinetextended(fcinfo: FunctionCallInfo) -> Datum {
    let addr: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let addrsize: c_int = ip_addrsize(addr);

    hash_any_extended(
        VARDATA_ANY(addr) as *const c_uchar,
        addrsize + 2,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

/*
 *	Boolean network-inclusion tests.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_sub(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if *ip_family(a1) == *ip_family(a2) {
        return BoolGetDatum(
            (*ip_bits(a1) as c_int) > (*ip_bits(a2) as c_int)
                && bitncmp(ip_addr(a1), ip_addr(a2), *ip_bits(a2) as c_int) == 0,
        );
    }

    BoolGetDatum(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_subeq(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if *ip_family(a1) == *ip_family(a2) {
        return BoolGetDatum(
            (*ip_bits(a1) as c_int) >= (*ip_bits(a2) as c_int)
                && bitncmp(ip_addr(a1), ip_addr(a2), *ip_bits(a2) as c_int) == 0,
        );
    }

    BoolGetDatum(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_sup(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if *ip_family(a1) == *ip_family(a2) {
        return BoolGetDatum(
            (*ip_bits(a1) as c_int) < (*ip_bits(a2) as c_int)
                && bitncmp(ip_addr(a1), ip_addr(a2), *ip_bits(a1) as c_int) == 0,
        );
    }

    BoolGetDatum(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_supeq(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if *ip_family(a1) == *ip_family(a2) {
        return BoolGetDatum(
            (*ip_bits(a1) as c_int) <= (*ip_bits(a2) as c_int)
                && bitncmp(ip_addr(a1), ip_addr(a2), *ip_bits(a1) as c_int) == 0,
        );
    }

    BoolGetDatum(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_overlap(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    if *ip_family(a1) == *ip_family(a2) {
        return BoolGetDatum(
            bitncmp(
                ip_addr(a1),
                ip_addr(a2),
                Min(*ip_bits(a1) as c_int, *ip_bits(a2) as c_int),
            ) == 0,
        );
    }

    BoolGetDatum(false)
}

/*
 * Planner support function for network subset/superset operators
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_subset_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestIndexCondition) {
        /* Try to convert operator/function call to index conditions */
        let req: *mut SupportRequestIndexCondition = rawreq as *mut SupportRequestIndexCondition;

        if is_opclause((*req).node) {
            let clause: *mut OpExpr = (*req).node as *mut OpExpr;

            Assert!(list_length((*clause).args) == 2);
            ret = match_network_function(
                *linitial((*clause).args) as *mut Node,
                *lsecond((*clause).args) as *mut Node,
                (*req).indexarg,
                (*req).funcid,
                (*req).opfamily,
            ) as *mut Node;
        } else if is_funcclause((*req).node) {
            /* be paranoid */
            let clause: *mut FuncExpr = (*req).node as *mut FuncExpr;

            Assert!(list_length((*clause).args) == 2);
            ret = match_network_function(
                *linitial((*clause).args) as *mut Node,
                *lsecond((*clause).args) as *mut Node,
                (*req).indexarg,
                (*req).funcid,
                (*req).opfamily,
            ) as *mut Node;
        }
    }

    PointerGetDatum(ret)
}

/*
 * match_network_function
 *	  Try to generate an indexqual for a network subset/superset function.
 *
 * This layer is just concerned with identifying the function and swapping
 * the arguments if necessary.
 */
unsafe fn match_network_function(
    leftop: *mut Node,
    rightop: *mut Node,
    indexarg: c_int,
    funcid: Oid,
    opfamily: Oid,
) -> *mut List {
    match funcid {
        f if f == F_NETWORK_SUB as Oid => {
            /* indexkey must be on the left */
            if indexarg != 0 {
                return NIL;
            }
            match_network_subset(leftop, rightop, false, opfamily)
        }

        f if f == F_NETWORK_SUBEQ as Oid => {
            /* indexkey must be on the left */
            if indexarg != 0 {
                return NIL;
            }
            match_network_subset(leftop, rightop, true, opfamily)
        }

        f if f == F_NETWORK_SUP as Oid => {
            /* indexkey must be on the right */
            if indexarg != 1 {
                return NIL;
            }
            match_network_subset(rightop, leftop, false, opfamily)
        }

        f if f == F_NETWORK_SUPEQ as Oid => {
            /* indexkey must be on the right */
            if indexarg != 1 {
                return NIL;
            }
            match_network_subset(rightop, leftop, true, opfamily)
        }

        _ => {
            /*
             * We'd only get here if somebody attached this support function
             * to an unexpected function.  Maybe we should complain, but for
             * now, do nothing.
             */
            NIL
        }
    }
}

/*
 * match_network_subset
 *	  Try to generate an indexqual for a network subset function.
 */
unsafe fn match_network_subset(
    leftop: *mut Node,
    rightop: *mut Node,
    is_eq: bool,
    opfamily: Oid,
) -> *mut List {
    let mut result: *mut List;
    let rightopval: Datum;
    let datatype: Oid = INETOID as Oid;
    let opr1oid: Oid;
    let opr2oid: Oid;
    let opr1right: Datum;
    let opr2right: Datum;
    let mut expr: *mut Expr;

    /*
     * Can't do anything with a non-constant or NULL comparison value.
     *
     * Note that since we restrict ourselves to cases with a hard constant on
     * the RHS, it's a-fortiori a pseudoconstant, and we don't need to worry
     * about verifying that.
     */
    if !IsA(rightop, T_Const) || (*(rightop as *mut Const)).constisnull {
        return NIL;
    }
    rightopval = (*(rightop as *mut Const)).constvalue;

    /*
     * create clause "key >= network_scan_first( rightopval )", or ">" if the
     * operator disallows equality.
     */
    opr1oid = get_opfamily_member_for_cmptype(
        opfamily,
        datatype,
        datatype,
        if is_eq { COMPARE_GE } else { COMPARE_GT },
    );
    if opr1oid == InvalidOid {
        return NIL;
    }

    opr1right = network_scan_first(rightopval);

    expr = make_opclause(
        opr1oid,
        BOOLOID as Oid,
        false,
        leftop as *mut Expr,
        makeConst(
            datatype, -1, InvalidOid, /* not collatable */
            -1, opr1right, false, false,
        ) as *mut Expr,
        InvalidOid,
        InvalidOid,
    );
    result = list_make1(expr);

    /* create clause "key <= network_scan_last( rightopval )" */

    opr2oid = get_opfamily_member_for_cmptype(opfamily, datatype, datatype, COMPARE_LE);
    if opr2oid == InvalidOid {
        return NIL;
    }

    opr2right = network_scan_last(rightopval);

    expr = make_opclause(
        opr2oid,
        BOOLOID as Oid,
        false,
        leftop as *mut Expr,
        makeConst(
            datatype, -1, InvalidOid, /* not collatable */
            -1, opr2right, false, false,
        ) as *mut Expr,
        InvalidOid,
        InvalidOid,
    );
    result = lappend(result, expr as *mut c_void);

    result
}

/*
 * Extract data from a network datatype.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_host(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(network_host);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let ptr: *mut c_char;
    /* uninitialized in the C */
    let mut tmp: [c_char; INET_TMP_LEN] = [0; INET_TMP_LEN];

    /* force display of max bits, regardless of masklen... */
    if pg_inet_net_ntop(
        *ip_family(ip) as c_int,
        ip_addr(ip) as *const c_void,
        ip_maxbits(ip),
        tmp.as_mut_ptr(),
        size_of_val(&tmp),
    )
    .is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("could not format inet value: %m")
        );
    }

    /* Suppress /n if present (shouldn't happen now) */
    ptr = strchr(tmp.as_ptr(), b'/' as c_int);
    if !ptr.is_null() {
        *ptr = b'\0' as c_char;
    }

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(cstring_to_text(tmp.as_ptr()))
}

/*
 * network_show implements the inet and cidr casts to text.  This is not
 * quite the same behavior as network_out, hence we can't drop it in favor
 * of CoerceViaIO.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_show(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(network_show);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let len: c_int;
    /* uninitialized in the C */
    let mut tmp: [c_char; INET_TMP_LEN] = [0; INET_TMP_LEN];

    if pg_inet_net_ntop(
        *ip_family(ip) as c_int,
        ip_addr(ip) as *const c_void,
        ip_maxbits(ip),
        tmp.as_mut_ptr(),
        size_of_val(&tmp),
    )
    .is_null()
    {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("could not format inet value: %m")
        );
    }

    /* Add /n if not present (which it won't be) */
    if strchr(tmp.as_ptr(), b'/' as c_int).is_null() {
        len = strlen(tmp.as_ptr()) as c_int;
        snprintf!(
            tmp.as_mut_ptr().offset(len as isize),
            size_of_val(&tmp) - len as usize,
            "/%u",
            *ip_bits(ip) as c_uint
        );
    }

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(cstring_to_text(tmp.as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_abbrev(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inet_abbrev);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut c_char;
    /* uninitialized in the C */
    let mut tmp: [c_char; INET_TMP_LEN] = [0; INET_TMP_LEN];

    dst = pg_inet_net_ntop(
        *ip_family(ip) as c_int,
        ip_addr(ip) as *const c_void,
        *ip_bits(ip) as c_int,
        tmp.as_mut_ptr(),
        size_of_val(&tmp),
    );

    if dst.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("could not format inet value: %m")
        );
    }

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(cstring_to_text(tmp.as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidr_abbrev(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(cidr_abbrev);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut c_char;
    /* uninitialized in the C */
    let mut tmp: [c_char; INET_TMP_LEN] = [0; INET_TMP_LEN];

    dst = pg_inet_cidr_ntop(
        *ip_family(ip) as c_int,
        ip_addr(ip) as *const c_void,
        *ip_bits(ip) as c_int,
        tmp.as_mut_ptr(),
        size_of_val(&tmp),
    );

    if dst.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("could not format cidr value: %m")
        );
    }

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(cstring_to_text(tmp.as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_masklen(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);

    Int32GetDatum(*ip_bits(ip) as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_family(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);

    match *ip_family(ip) as c_int {
        PGSQL_AF_INET => Int32GetDatum(4),
        PGSQL_AF_INET6 => Int32GetDatum(6),
        _ => Int32GetDatum(0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_broadcast(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut inet;
    let mut byte: c_int;
    let mut bits: c_int;
    let maxbytes: c_int;
    let mut mask: c_uchar;
    let a: *mut c_uchar;
    let b: *mut c_uchar;

    /* make sure any unused bits are zeroed */
    dst = palloc0_object::<inet>();

    maxbytes = ip_addrsize(ip);
    bits = *ip_bits(ip) as c_int;
    a = ip_addr(ip);
    b = ip_addr(dst);

    byte = 0;
    while byte < maxbytes {
        if bits >= 8 {
            mask = 0x00;
            bits -= 8;
        } else if bits == 0 {
            mask = 0xff;
        } else {
            mask = (0xff >> bits) as c_uchar;
            bits = 0;
        }

        *b.offset(byte as isize) = *a.offset(byte as isize) | mask;
        byte += 1;
    }

    *ip_family(dst) = *ip_family(ip);
    *ip_bits(dst) = *ip_bits(ip);
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_network(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut inet;
    let mut byte: c_int;
    let mut bits: c_int;
    let mut mask: c_uchar;
    let a: *mut c_uchar;
    let b: *mut c_uchar;

    /* make sure any unused bits are zeroed */
    dst = palloc0_object::<inet>();

    bits = *ip_bits(ip) as c_int;
    a = ip_addr(ip);
    b = ip_addr(dst);

    byte = 0;

    while bits != 0 {
        if bits >= 8 {
            mask = 0xff;
            bits -= 8;
        } else {
            mask = (0xff << (8 - bits)) as c_uchar;
            bits = 0;
        }

        *b.offset(byte as isize) = *a.offset(byte as isize) & mask;
        byte += 1;
    }

    *ip_family(dst) = *ip_family(ip);
    *ip_bits(dst) = *ip_bits(ip);
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_netmask(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut inet;
    let mut byte: c_int;
    let mut bits: c_int;
    let mut mask: c_uchar;
    let b: *mut c_uchar;

    /* make sure any unused bits are zeroed */
    dst = palloc0_object::<inet>();

    bits = *ip_bits(ip) as c_int;
    b = ip_addr(dst);

    byte = 0;

    while bits != 0 {
        if bits >= 8 {
            mask = 0xff;
            bits -= 8;
        } else {
            mask = (0xff << (8 - bits)) as c_uchar;
            bits = 0;
        }

        *b.offset(byte as isize) = mask;
        byte += 1;
    }

    *ip_family(dst) = *ip_family(ip);
    *ip_bits(dst) = ip_maxbits(ip) as c_uchar;
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_hostmask(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut inet;
    let mut byte: c_int;
    let mut bits: c_int;
    let maxbytes: c_int;
    let mut mask: c_uchar;
    let b: *mut c_uchar;

    /* make sure any unused bits are zeroed */
    dst = palloc0_object::<inet>();

    maxbytes = ip_addrsize(ip);
    bits = ip_maxbits(ip) - *ip_bits(ip) as c_int;
    b = ip_addr(dst);

    byte = maxbytes - 1;

    while bits != 0 {
        if bits >= 8 {
            mask = 0xff;
            bits -= 8;
        } else {
            mask = (0xff >> (8 - bits)) as c_uchar;
            bits = 0;
        }

        *b.offset(byte as isize) = mask;
        byte -= 1;
    }

    *ip_family(dst) = *ip_family(ip);
    *ip_bits(dst) = ip_maxbits(ip) as c_uchar;
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

/*
 * Returns true if the addresses are from the same family, or false.  Used to
 * check that we can create a network which contains both of the networks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_same_family(fcinfo: FunctionCallInfo) -> Datum {
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);

    BoolGetDatum(*ip_family(a1) == *ip_family(a2))
}

/*
 * Returns the smallest CIDR which contains both of the inputs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_merge(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inet_merge);
    let a1: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let a2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);
    let commonbits: c_int;

    if *ip_family(a1) != *ip_family(a2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot merge addresses from different families")
        );
    }

    commonbits = bitncommon(
        ip_addr(a1),
        ip_addr(a2),
        Min(*ip_bits(a1) as c_int, *ip_bits(a2) as c_int),
    );

    InetPGetDatum(cidr_set_masklen_internal(a1, commonbits))
}

/*
 * Convert a value of a network datatype to an approximate scalar value.
 * This is used for estimating selectivities of inequality operators
 * involving network types.
 *
 * On failure (e.g., unsupported typid), set *failure to true;
 * otherwise, that variable is not changed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_network_to_scalar(
    value: Datum,
    typid: Oid,
    failure: *mut bool,
) -> c_double {
    match typid {
        t if t == INETOID as Oid || t == CIDROID as Oid => {
            let ip: *mut inet = DatumGetInetPP(value);
            let len: c_int;
            let mut res: c_double;
            let mut i: c_int;

            /*
             * Note that we don't use the full address for IPv6.
             */
            if *ip_family(ip) as c_int == PGSQL_AF_INET {
                len = 4;
            } else {
                len = 5;
            }

            res = *ip_family(ip) as c_double;
            i = 0;
            while i < len {
                res *= 256 as c_double;
                res += *ip_addr(ip).offset(i as isize) as c_double;
                i += 1;
            }
            return res;
        }
        t if t == MACADDROID as Oid => {
            let mac: *mut macaddr = DatumGetMacaddrP(value);
            let mut res: c_double;

            res = (((*mac).a as c_int) << 16 | ((*mac).b as c_int) << 8 | ((*mac).c as c_int))
                as c_double;
            res *= (256 * 256 * 256) as c_double;
            res += (((*mac).d as c_int) << 16 | ((*mac).e as c_int) << 8 | ((*mac).f as c_int))
                as c_double;
            return res;
        }
        t if t == MACADDR8OID as Oid => {
            let mac: *mut macaddr8 = DatumGetMacaddr8P(value);
            let mut res: c_double;

            /*
             * Each byte is promoted to int before the shift; a first byte
             * with its high bit set shifts into the sign bit, and the int is
             * negative, as in the compiled C.
             */
            res = (((*mac).a as c_int) << 24
                | ((*mac).b as c_int) << 16
                | ((*mac).c as c_int) << 8
                | ((*mac).d as c_int)) as c_double;
            res *= (256 as c_double) * 256 as c_double * 256 as c_double * 256 as c_double;
            res += (((*mac).e as c_int) << 24
                | ((*mac).f as c_int) << 16
                | ((*mac).g as c_int) << 8
                | ((*mac).h as c_int)) as c_double;
            return res;
        }
        _ => {}
    }

    *failure = true;
    0 as c_double
}

/*
 * int
 * bitncmp(l, r, n)
 *		compare bit masks l and r, for n bits.
 * return:
 *		<0, >0, or 0 in the libc tradition.
 * note:
 *		network byte order assumed.  this means 192.5.5.240/28 has
 *		0x11110000 in its fourth octet.
 * author:
 *		Paul Vixie (ISC), June 1996
 */
/*
 * Never inlined: the result of memcmp() reaches the client unnormalized
 * (network_cmp returns it), so the libc call must stay a call.  Inlined
 * where n is a constant (ip_maxbits() after branch splitting), LLVM expands
 * memcmp() into loads and compares that return -1 or 1, while the C (where
 * the length stays a runtime value) returns libc's byte difference.
 */
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitncmp(l: *const c_uchar, r: *const c_uchar, n: c_int) -> c_int {
    let mut lb: c_uint;
    let mut rb: c_uint;
    let x: c_int;
    let mut b: c_int;

    b = n / 8;
    x = memcmp(l as *const c_void, r as *const c_void, b as usize);
    if x != 0 || (n % 8) == 0 {
        return x;
    }

    lb = *l.offset(b as isize) as c_uint;
    rb = *r.offset(b as isize) as c_uint;
    b = n % 8;
    while b > 0 {
        if IS_HIGHBIT_SET(lb as c_char) != IS_HIGHBIT_SET(rb as c_char) {
            if IS_HIGHBIT_SET(lb as c_char) != 0 {
                return 1;
            }
            return -1;
        }
        lb <<= 1;
        rb <<= 1;
        b -= 1;
    }
    0
}

/*
 * bitncommon: compare bit masks l and r, for up to n bits.
 *
 * Returns the number of leading bits that match (0 to n).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bitncommon(l: *const c_uchar, r: *const c_uchar, n: c_int) -> c_int {
    let mut byte: c_int;
    let mut nbits: c_int;

    /* number of bits to examine in last byte */
    nbits = n % 8;

    /* check whole bytes */
    byte = 0;
    while byte < n / 8 {
        if *l.offset(byte as isize) != *r.offset(byte as isize) {
            /* at least one bit in the last byte is not common */
            nbits = 7;
            break;
        }
        byte += 1;
    }

    /* check bits in last partial byte */
    if nbits != 0 {
        /* calculate diff of first non-matching bytes */
        let diff: c_uint =
            (*l.offset(byte as isize) as c_int ^ *r.offset(byte as isize) as c_int) as c_uint;

        /* compare the bits from the most to the least */
        while (diff >> (8 - nbits)) != 0 {
            nbits -= 1;
        }
    }

    (8 * byte) + nbits
}

/*
 * Verify a CIDR address is OK (doesn't have bits set past the masklen)
 */
unsafe fn addressOK(a: *mut c_uchar, bits: c_int, family: c_int) -> bool {
    let mut byte: c_int;
    let nbits: c_int;
    let maxbits: c_int;
    let maxbytes: c_int;
    let mut mask: c_uchar;

    if family == PGSQL_AF_INET {
        maxbits = 32;
        maxbytes = 4;
    } else {
        maxbits = 128;
        maxbytes = 16;
    }
    Assert!(bits <= maxbits);

    if bits == maxbits {
        return true;
    }

    byte = bits / 8;

    nbits = bits % 8;
    mask = 0xff;
    if bits != 0 {
        mask = (mask as c_int >> nbits) as c_uchar;
    }

    while byte < maxbytes {
        if (*a.offset(byte as isize) as c_int & mask as c_int) != 0 {
            return false;
        }
        mask = 0xff;
        byte += 1;
    }

    true
}

/*
 * These functions are used by planner to generate indexscan limits
 * for clauses a << b and a <<= b
 */

/* return the minimal value for an IP on a given network */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_scan_first(in_: Datum) -> Datum {
    DirectFunctionCall1(network_network, in_)
}

/*
 * return "last" IP on a given network. It's the broadcast address,
 * however, masklen has to be set to its max bits, since
 * 192.168.0.255/24 is considered less than 192.168.0.255/32
 *
 * inet_set_masklen() hacked to max out the masklength to 128 for IPv6
 * and 32 for IPv4 when given '-1' as argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn network_scan_last(in_: Datum) -> Datum {
    DirectFunctionCall2(
        inet_set_masklen,
        DirectFunctionCall1(network_broadcast, in_),
        Int32GetDatum(-1),
    )
}

/*
 * IP address that the client is connecting from (NULL if Unix socket)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_client_addr(fcinfo: FunctionCallInfo) -> Datum {
    let port: *mut Port = MyProcPort;
    /* uninitialized in the C */
    let mut remote_host: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    let ret: c_int;

    if port.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    match (*port).raddr.addr.ss_family as c_int {
        AF_INET | AF_INET6 => {}
        _ => PG_RETURN_NULL!(fcinfo),
    }

    remote_host[0] = b'\0' as c_char;

    ret = pg_getnameinfo_all(
        &raw const (*port).raddr.addr,
        (*port).raddr.salen as c_int,
        remote_host.as_mut_ptr(),
        size_of_val(&remote_host) as c_int,
        null_mut(),
        0,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    if ret != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    clean_ipv6_addr(
        (*port).raddr.addr.ss_family as c_int,
        remote_host.as_mut_ptr(),
    );

    InetPGetDatum(network_in(remote_host.as_mut_ptr(), false, null_mut()))
}

/*
 * port that the client is connecting from (NULL if Unix socket)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_client_port(fcinfo: FunctionCallInfo) -> Datum {
    let port: *mut Port = MyProcPort;
    /* uninitialized in the C */
    let mut remote_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
    let ret: c_int;

    if port.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    match (*port).raddr.addr.ss_family as c_int {
        AF_INET | AF_INET6 => {}
        _ => PG_RETURN_NULL!(fcinfo),
    }

    remote_port[0] = b'\0' as c_char;

    ret = pg_getnameinfo_all(
        &raw const (*port).raddr.addr,
        (*port).raddr.salen as c_int,
        null_mut(),
        0,
        remote_port.as_mut_ptr(),
        size_of_val(&remote_port) as c_int,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    if ret != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    DirectFunctionCall1(int4in, CStringGetDatum(remote_port.as_ptr()))
}

/*
 * IP address that the server accepted the connection on (NULL if Unix socket)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_server_addr(fcinfo: FunctionCallInfo) -> Datum {
    let port: *mut Port = MyProcPort;
    /* uninitialized in the C */
    let mut local_host: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    let ret: c_int;

    if port.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    match (*port).laddr.addr.ss_family as c_int {
        AF_INET | AF_INET6 => {}
        _ => PG_RETURN_NULL!(fcinfo),
    }

    local_host[0] = b'\0' as c_char;

    ret = pg_getnameinfo_all(
        &raw const (*port).laddr.addr,
        (*port).laddr.salen as c_int,
        local_host.as_mut_ptr(),
        size_of_val(&local_host) as c_int,
        null_mut(),
        0,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    if ret != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    clean_ipv6_addr(
        (*port).laddr.addr.ss_family as c_int,
        local_host.as_mut_ptr(),
    );

    InetPGetDatum(network_in(local_host.as_mut_ptr(), false, null_mut()))
}

/*
 * port that the server accepted the connection on (NULL if Unix socket)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_server_port(fcinfo: FunctionCallInfo) -> Datum {
    let port: *mut Port = MyProcPort;
    /* uninitialized in the C */
    let mut local_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
    let ret: c_int;

    if port.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    match (*port).laddr.addr.ss_family as c_int {
        AF_INET | AF_INET6 => {}
        _ => PG_RETURN_NULL!(fcinfo),
    }

    local_port[0] = b'\0' as c_char;

    ret = pg_getnameinfo_all(
        &raw const (*port).laddr.addr,
        (*port).laddr.salen as c_int,
        null_mut(),
        0,
        local_port.as_mut_ptr(),
        size_of_val(&local_port) as c_int,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    if ret != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    DirectFunctionCall1(int4in, CStringGetDatum(local_port.as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inetnot(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let dst: *mut inet;

    dst = palloc0_object::<inet>();

    {
        let mut nb: c_int = ip_addrsize(ip);
        let pip: *mut c_uchar = ip_addr(ip);
        let pdst: *mut c_uchar = ip_addr(dst);

        /* while (--nb >= 0) */
        loop {
            nb -= 1;
            if nb < 0 {
                break;
            }
            *pdst.offset(nb as isize) = !*pip.offset(nb as isize);
        }
    }
    *ip_bits(dst) = *ip_bits(ip);

    *ip_family(dst) = *ip_family(ip);
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inetand(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inetand);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let ip2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);
    let dst: *mut inet;

    dst = palloc0_object::<inet>();

    if *ip_family(ip) != *ip_family(ip2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot AND inet values of different sizes")
        );
    } else {
        let mut nb: c_int = ip_addrsize(ip);
        let pip: *mut c_uchar = ip_addr(ip);
        let pip2: *mut c_uchar = ip_addr(ip2);
        let pdst: *mut c_uchar = ip_addr(dst);

        /* while (--nb >= 0) */
        loop {
            nb -= 1;
            if nb < 0 {
                break;
            }
            *pdst.offset(nb as isize) = *pip.offset(nb as isize) & *pip2.offset(nb as isize);
        }
    }
    *ip_bits(dst) = Max(*ip_bits(ip) as c_int, *ip_bits(ip2) as c_int) as c_uchar;

    *ip_family(dst) = *ip_family(ip);
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inetor(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inetor);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let ip2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);
    let dst: *mut inet;

    dst = palloc0_object::<inet>();

    if *ip_family(ip) != *ip_family(ip2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot OR inet values of different sizes")
        );
    } else {
        let mut nb: c_int = ip_addrsize(ip);
        let pip: *mut c_uchar = ip_addr(ip);
        let pip2: *mut c_uchar = ip_addr(ip2);
        let pdst: *mut c_uchar = ip_addr(dst);

        /* while (--nb >= 0) */
        loop {
            nb -= 1;
            if nb < 0 {
                break;
            }
            *pdst.offset(nb as isize) = *pip.offset(nb as isize) | *pip2.offset(nb as isize);
        }
    }
    *ip_bits(dst) = Max(*ip_bits(ip) as c_int, *ip_bits(ip2) as c_int) as c_uchar;

    *ip_family(dst) = *ip_family(ip);
    SET_INET_VARSIZE(dst);

    InetPGetDatum(dst)
}

unsafe fn internal_inetpl(ip: *mut inet, mut addend: int64) -> *mut inet {
    pg_func!(internal_inetpl);
    let dst: *mut inet;

    dst = palloc0_object::<inet>();

    {
        let mut nb: c_int = ip_addrsize(ip);
        let pip: *mut c_uchar = ip_addr(ip);
        let pdst: *mut c_uchar = ip_addr(dst);
        let mut carry: c_int = 0;

        /* while (--nb >= 0) */
        loop {
            nb -= 1;
            if nb < 0 {
                break;
            }
            carry = (*pip.offset(nb as isize) as c_int)
                .wrapping_add((addend & 0xFF) as c_int)
                .wrapping_add(carry);
            *pdst.offset(nb as isize) = (carry & 0xFF) as c_uchar;
            carry >>= 8;

            /*
             * We have to be careful about right-shifting addend because
             * right-shift isn't portable for negative values, while simply
             * dividing by 256 doesn't work (the standard rounding is in the
             * wrong direction, besides which there may be machines out there
             * that round the wrong way).  So, explicitly clear the low-order
             * byte to remove any doubt about the correct result of the
             * division, and then divide rather than shift.
             */
            addend &= !(0xFF as int64);
            addend /= 0x100;
        }

        /*
         * At this point we should have addend and carry both zero if original
         * addend was >= 0, or addend -1 and carry 1 if original addend was <
         * 0.  Anything else means overflow.
         */
        if !((addend == 0 && carry == 0) || (addend == -1 && carry == 1)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("result is out of range")
            );
        }
    }

    *ip_bits(dst) = *ip_bits(ip);
    *ip_family(dst) = *ip_family(ip);
    SET_INET_VARSIZE(dst);

    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inetpl(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let addend: int64 = PG_GETARG_INT64(fcinfo, 1);

    InetPGetDatum(internal_inetpl(ip, addend))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inetmi_int8(fcinfo: FunctionCallInfo) -> Datum {
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let addend: int64 = PG_GETARG_INT64(fcinfo, 1);

    InetPGetDatum(internal_inetpl(ip, addend.wrapping_neg()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inetmi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inetmi);
    let ip: *mut inet = PG_GETARG_INET_PP(fcinfo, 0);
    let ip2: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);
    let mut res: int64 = 0;

    if *ip_family(ip) != *ip_family(ip2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot subtract inet values of different sizes")
        );
    } else {
        /*
         * We form the difference using the traditional complement, increment,
         * and add rule, with the increment part being handled by starting the
         * carry off at 1.  If you don't think integer arithmetic is done in
         * two's complement, too bad.
         */
        let mut nb: c_int = ip_addrsize(ip);
        let mut byte: c_int = 0;
        let pip: *mut c_uchar = ip_addr(ip);
        let pip2: *mut c_uchar = ip_addr(ip2);
        let mut carry: c_int = 1;

        /* while (--nb >= 0) */
        loop {
            nb -= 1;
            if nb < 0 {
                break;
            }
            let lobyte: c_int;

            carry = (*pip.offset(nb as isize) as c_int)
                .wrapping_add(!(*pip2.offset(nb as isize) as c_int) & 0xFF)
                .wrapping_add(carry);
            lobyte = carry & 0xFF;
            /* byte is converted to size_t for the comparison */
            if (byte as usize) < size_of::<int64>() {
                res |= (lobyte as int64) << (byte * 8);
            } else {
                /*
                 * Input wider than int64: check for overflow.  All bytes to
                 * the left of what will fit should be 0 or 0xFF, depending on
                 * sign of the now-complete result.
                 */
                if if res < 0 { lobyte != 0xFF } else { lobyte != 0 } {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                        errmsg!("result is out of range")
                    );
                }
            }
            carry >>= 8;
            byte += 1;
        }

        /*
         * If input is narrower than int64, overflow is not possible, but we
         * have to do proper sign extension.
         *
         * The int64 res is converted to uint64 for the |, and the result back
         * to int64 on assignment.
         */
        if carry == 0 && (byte as usize) < size_of::<int64>() {
            res = ((res as uint64) | (((-1 as int64) as uint64) << (byte * 8))) as int64;
        }
    }

    Int64GetDatum(res)
}

/*
 * clean_ipv6_addr --- remove any '%zone' part from an IPv6 address string
 *
 * XXX This should go away someday!
 *
 * This is a kluge needed because we don't yet support zones in stored inet
 * values.  Since the result of getnameinfo() might include a zone spec,
 * call this to remove it anywhere we want to feed getnameinfo's output to
 * network_in.  Beats failing entirely.
 *
 * An alternative approach would be to let network_in ignore %-parts for
 * itself, but that would mean we'd silently drop zone specs in user input,
 * which seems not such a good idea.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clean_ipv6_addr(addr_family: c_int, addr: *mut c_char) {
    if addr_family == AF_INET6 {
        let pct: *mut c_char = strchr(addr, b'%' as c_int);

        if !pct.is_null() {
            *pct = b'\0' as c_char;
        }
    }
}
