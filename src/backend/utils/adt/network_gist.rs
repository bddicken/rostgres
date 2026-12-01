/*-------------------------------------------------------------------------
 *
 * network_gist.rs
 *	  GiST support for network types.
 *
 * The key thing to understand about this code is the definition of the
 * "union" of a set of INET/CIDR values.  It works like this:
 * 1. If the values are not all of the same IP address family, the "union"
 * is a dummy value with family number zero, minbits zero, commonbits zero,
 * address all zeroes.  Otherwise:
 * 2. The union has the common IP address family number.
 * 3. The union's minbits value is the smallest netmask length ("ip_bits")
 * of all the input values.
 * 4. Let C be the number of leading address bits that are in common among
 * all the input values (C ranges from 0 to ip_maxbits for the family).
 * 5. The union's commonbits value is C.
 * 6. The union's address value is the same as the common prefix for its
 * first C bits, and is zeroes to the right of that.  The physical width
 * of the address value is ip_maxbits for the address family.
 *
 * In a leaf index entry (representing a single key), commonbits is equal to
 * ip_maxbits for the address family, minbits is the same as the represented
 * value's ip_bits, and the address is equal to the represented address.
 * Although it may appear that we're wasting a byte by storing the union
 * format and not just the represented INET/CIDR value in leaf keys, the
 * extra byte is actually "free" because of alignment considerations.
 *
 * Note that this design tracks minbits and commonbits independently; in any
 * given union value, either might be smaller than the other.  This does not
 * help us much when descending the tree, because of the way inet comparison
 * is defined: at non-leaf nodes we can't compare more than minbits bits
 * even if we know them.  However, it greatly improves the quality of split
 * decisions.  Preliminary testing suggests that searches are as much as
 * twice as fast as for a simpler design in which a single field doubles as
 * the common prefix length and the minimum ip_bits value.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/network_gist.rs
 *
 * Ported from network_gist.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_float, c_int, c_uchar, c_void};
use core::mem::{offset_of, size_of};

use pg_sys::libc::{memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(inet_gist_consistent(_));
pg_check_decl!(inet_gist_union(_));
pg_check_decl!(inet_gist_compress(_));
pg_check_decl!(inet_gist_fetch(_));
pg_check_decl!(inet_gist_penalty(_));
pg_check_decl!(inet_gist_picksplit(_));
pg_check_decl!(inet_gist_same(_));

/*
 * Operator strategy numbers used in the GiST inet_ops opclass
 */
/* #define INETSTRAT_OVERLAPS		RTOverlapStrategyNumber */
const INETSTRAT_OVERLAPS: c_int = RTOverlapStrategyNumber;
/* #define INETSTRAT_EQ			RTEqualStrategyNumber */
const INETSTRAT_EQ: c_int = RTEqualStrategyNumber;
/* #define INETSTRAT_NE			RTNotEqualStrategyNumber */
const INETSTRAT_NE: c_int = RTNotEqualStrategyNumber;
/* #define INETSTRAT_LT			RTLessStrategyNumber */
const INETSTRAT_LT: c_int = RTLessStrategyNumber;
/* #define INETSTRAT_LE			RTLessEqualStrategyNumber */
const INETSTRAT_LE: c_int = RTLessEqualStrategyNumber;
/* #define INETSTRAT_GT			RTGreaterStrategyNumber */
const INETSTRAT_GT: c_int = RTGreaterStrategyNumber;
/* #define INETSTRAT_GE			RTGreaterEqualStrategyNumber */
const INETSTRAT_GE: c_int = RTGreaterEqualStrategyNumber;
/* #define INETSTRAT_SUB			RTSubStrategyNumber */
const INETSTRAT_SUB: c_int = RTSubStrategyNumber;
/* #define INETSTRAT_SUBEQ			RTSubEqualStrategyNumber */
const INETSTRAT_SUBEQ: c_int = RTSubEqualStrategyNumber;
/* #define INETSTRAT_SUP			RTSuperStrategyNumber */
const INETSTRAT_SUP: c_int = RTSuperStrategyNumber;
/* #define INETSTRAT_SUPEQ			RTSuperEqualStrategyNumber */
const INETSTRAT_SUPEQ: c_int = RTSuperEqualStrategyNumber;

/*
 * Representation of a GiST INET/CIDR index key.  This is not identical to
 * INET/CIDR because we need to keep track of the length of the common address
 * prefix as well as the minimum netmask length.  However, as long as it
 * follows varlena header rules, the core GiST code won't know the difference.
 * For simplicity we always use 1-byte-header varlena format.
 */
#[repr(C)]
struct GistInetKey {
    va_header: uint8,      /* varlena header --- don't touch directly */
    family: c_uchar,       /* PGSQL_AF_INET, PGSQL_AF_INET6, or zero */
    minbits: c_uchar,      /* minimum number of bits in netmask */
    commonbits: c_uchar,   /* number of common prefix bits in addresses */
    ipaddr: [c_uchar; 16], /* up to 128 bits of common address */
}

/* #define DatumGetInetKeyP(X) ((GistInetKey *) DatumGetPointer(X)) */
#[inline(always)]
fn DatumGetInetKeyP(X: Datum) -> *mut GistInetKey {
    DatumGetPointer(X) as *mut GistInetKey
}

/* #define InetKeyPGetDatum(X) PointerGetDatum(X) */
#[allow(dead_code)] /* the C defines it and never uses it */
#[inline(always)]
fn InetKeyPGetDatum(X: *const GistInetKey) -> Datum {
    PointerGetDatum(X)
}

/*
 * Access macros; not really exciting, but we use these for notational
 * consistency with access to INET/CIDR values.  Note that family-zero values
 * are stored with 4 bytes of address, not 16.
 *
 * The first four are lvalues in the C; these return the field's address,
 * dereferenced where the C reads or assigns it.  gk_ip_addr is an array,
 * which decays to a pointer to its first element wherever it is used.
 */
/* #define gk_ip_family(gkptr)		((gkptr)->family) */
#[inline(always)]
unsafe fn gk_ip_family(gkptr: *mut GistInetKey) -> *mut c_uchar {
    &raw mut (*gkptr).family
}

/* #define gk_ip_minbits(gkptr)	((gkptr)->minbits) */
#[inline(always)]
unsafe fn gk_ip_minbits(gkptr: *mut GistInetKey) -> *mut c_uchar {
    &raw mut (*gkptr).minbits
}

/* #define gk_ip_commonbits(gkptr) ((gkptr)->commonbits) */
#[inline(always)]
unsafe fn gk_ip_commonbits(gkptr: *mut GistInetKey) -> *mut c_uchar {
    &raw mut (*gkptr).commonbits
}

/* #define gk_ip_addr(gkptr)		((gkptr)->ipaddr) */
#[inline(always)]
unsafe fn gk_ip_addr(gkptr: *mut GistInetKey) -> *mut c_uchar {
    (&raw mut (*gkptr).ipaddr).cast::<c_uchar>()
}

/*
 * #define ip_family_maxbits(fam)	((fam) == PGSQL_AF_INET6 ? 128 : 32)
 *
 * fam is an int, or an unsigned char promoted to int; the result is an int.
 */
#[inline(always)]
fn ip_family_maxbits(fam: c_int) -> c_int {
    if fam == PGSQL_AF_INET6 { 128 } else { 32 }
}

/* These require that the family field has been set: */
/*
 * #define gk_ip_addrsize(gkptr) \
 *	(gk_ip_family(gkptr) == PGSQL_AF_INET6 ? 16 : 4)
 */
#[inline(always)]
unsafe fn gk_ip_addrsize(gkptr: *mut GistInetKey) -> c_int {
    if *gk_ip_family(gkptr) as c_int == PGSQL_AF_INET6 {
        16
    } else {
        4
    }
}

/*
 * #define gk_ip_maxbits(gkptr) \
 *	ip_family_maxbits(gk_ip_family(gkptr))
 */
#[inline(always)]
unsafe fn gk_ip_maxbits(gkptr: *mut GistInetKey) -> c_int {
    ip_family_maxbits(*gk_ip_family(gkptr) as c_int)
}

/*
 * #define SET_GK_VARSIZE(dst) \
 *	SET_VARSIZE_SHORT(dst, offsetof(GistInetKey, ipaddr) + gk_ip_addrsize(dst))
 *
 * The int from gk_ip_addrsize is converted to size_t for the sum.
 */
#[inline(always)]
unsafe fn SET_GK_VARSIZE(dst: *mut GistInetKey) {
    SET_VARSIZE_SHORT(
        dst,
        offset_of!(GistInetKey, ipaddr).wrapping_add(gk_ip_addrsize(dst) as Size),
    );
}

/*
 * The GiST query consistency check
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(inet_gist_consistent);
    let ent: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: *mut inet = PG_GETARG_INET_PP(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /*
     * #ifdef NOT_USED
     * Oid			subtype = PG_GETARG_OID(3);
     * #endif
     */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let key: *mut GistInetKey = DatumGetInetKeyP((*ent).key);
    let mut minbits: c_int;
    let mut order: c_int;

    /* All operators served by this function are exact. */
    *recheck = false;

    /*
     * Check 0: different families
     *
     * If key represents multiple address families, its children could match
     * anything.  This can only happen on an inner index page.
     */
    if *gk_ip_family(key) as c_int == 0 {
        Assert!(GIST_LEAF(ent) == 0);
        return BoolGetDatum(true);
    }

    /*
     * Check 1: different families
     *
     * Matching families do not help any of the strategies.
     */
    if *gk_ip_family(key) as c_int != *ip_family(query) as c_int {
        /* strategy is promoted to int for the switch */
        match strategy as c_int {
            INETSTRAT_LT | INETSTRAT_LE => {
                if (*gk_ip_family(key) as c_int) < *ip_family(query) as c_int {
                    return BoolGetDatum(true);
                }
            }

            INETSTRAT_GE | INETSTRAT_GT => {
                if *gk_ip_family(key) as c_int > *ip_family(query) as c_int {
                    return BoolGetDatum(true);
                }
            }

            INETSTRAT_NE => {
                return BoolGetDatum(true);
            }
            _ => {}
        }
        /* For all other cases, we can be sure there is no match */
        return BoolGetDatum(false);
    }

    /*
     * Check 2: network bit count
     *
     * Network bit count (ip_bits) helps to check leaves for sub network and
     * sup network operators.  At non-leaf nodes, we know every child value
     * has ip_bits >= gk_ip_minbits(key), so we can avoid descending in some
     * cases too.
     */
    match strategy as c_int {
        INETSTRAT_SUB => {
            if GIST_LEAF(ent) != 0 && *gk_ip_minbits(key) as c_int <= *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }

        INETSTRAT_SUBEQ => {
            if GIST_LEAF(ent) != 0 && (*gk_ip_minbits(key) as c_int) < *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }

        INETSTRAT_SUPEQ | INETSTRAT_EQ => {
            if *gk_ip_minbits(key) as c_int > *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }

        INETSTRAT_SUP => {
            if *gk_ip_minbits(key) as c_int >= *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }
        _ => {}
    }

    /*
     * Check 3: common network bits
     *
     * Compare available common prefix bits to the query, but not beyond
     * either the query's netmask or the minimum netmask among the represented
     * values.  If these bits don't match the query, we have our answer (and
     * may or may not need to descend, depending on the operator).  If they do
     * match, and we are not at a leaf, we descend in all cases.
     *
     * Note this is the final check for operators that only consider the
     * network part of the address.
     */
    /* the unsigned chars are promoted to int for Min */
    minbits = Min(
        *gk_ip_commonbits(key) as c_int,
        *gk_ip_minbits(key) as c_int,
    );
    minbits = Min(minbits, *ip_bits(query) as c_int);

    order = bitncmp(gk_ip_addr(key), ip_addr(query), minbits);

    match strategy as c_int {
        INETSTRAT_SUB | INETSTRAT_SUBEQ | INETSTRAT_OVERLAPS | INETSTRAT_SUPEQ | INETSTRAT_SUP => {
            return BoolGetDatum(order == 0);
        }

        INETSTRAT_LT | INETSTRAT_LE => {
            if order > 0 {
                return BoolGetDatum(false);
            }
            if order < 0 || GIST_LEAF(ent) == 0 {
                return BoolGetDatum(true);
            }
        }

        INETSTRAT_EQ => {
            if order != 0 {
                return BoolGetDatum(false);
            }
            if GIST_LEAF(ent) == 0 {
                return BoolGetDatum(true);
            }
        }

        INETSTRAT_GE | INETSTRAT_GT => {
            if order < 0 {
                return BoolGetDatum(false);
            }
            if order > 0 || GIST_LEAF(ent) == 0 {
                return BoolGetDatum(true);
            }
        }

        INETSTRAT_NE => {
            if order != 0 || GIST_LEAF(ent) == 0 {
                return BoolGetDatum(true);
            }
        }
        _ => {}
    }

    /*
     * Remaining checks are only for leaves and basic comparison strategies.
     * See network_cmp_internal() in network.c for the implementation we need
     * to match.  Note that in a leaf key, commonbits should equal the address
     * length, so we compared the whole network parts above.
     */
    Assert!(GIST_LEAF(ent) != 0);

    /*
     * Check 4: network bit count
     *
     * Next step is to compare netmask widths.
     */
    match strategy as c_int {
        INETSTRAT_LT | INETSTRAT_LE => {
            if (*gk_ip_minbits(key) as c_int) < *ip_bits(query) as c_int {
                return BoolGetDatum(true);
            }
            if *gk_ip_minbits(key) as c_int > *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }

        INETSTRAT_EQ => {
            if *gk_ip_minbits(key) as c_int != *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }

        INETSTRAT_GE | INETSTRAT_GT => {
            if *gk_ip_minbits(key) as c_int > *ip_bits(query) as c_int {
                return BoolGetDatum(true);
            }
            if (*gk_ip_minbits(key) as c_int) < *ip_bits(query) as c_int {
                return BoolGetDatum(false);
            }
        }

        INETSTRAT_NE => {
            if *gk_ip_minbits(key) as c_int != *ip_bits(query) as c_int {
                return BoolGetDatum(true);
            }
        }
        _ => {}
    }

    /*
     * Check 5: whole address
     *
     * Netmask bit counts are the same, so check all the address bits.
     */
    order = bitncmp(gk_ip_addr(key), ip_addr(query), gk_ip_maxbits(key));

    match strategy as c_int {
        INETSTRAT_LT => {
            return BoolGetDatum(order < 0);
        }

        INETSTRAT_LE => {
            return BoolGetDatum(order <= 0);
        }

        INETSTRAT_EQ => {
            return BoolGetDatum(order == 0);
        }

        INETSTRAT_GE => {
            return BoolGetDatum(order >= 0);
        }

        INETSTRAT_GT => {
            return BoolGetDatum(order > 0);
        }

        INETSTRAT_NE => {
            return BoolGetDatum(order != 0);
        }
        _ => {}
    }

    elog!(ERROR, "unknown strategy for inet GiST");
    /* PG_RETURN_BOOL(false);		keep compiler quiet */
}

/*
 * Calculate parameters of the union of some GistInetKeys.
 *
 * Examine the keys in elements m..n inclusive of the GISTENTRY array,
 * and compute these output parameters:
 * *minfamily_p = minimum IP address family number
 * *maxfamily_p = maximum IP address family number
 * *minbits_p = minimum netmask width
 * *commonbits_p = number of leading bits in common among the addresses
 *
 * minbits and commonbits are forced to zero if there's more than one
 * address family.
 */
unsafe fn calc_inet_union_params(
    ent: *mut GISTENTRY,
    m: c_int,
    n: c_int,
    minfamily_p: *mut c_int,
    maxfamily_p: *mut c_int,
    minbits_p: *mut c_int,
    commonbits_p: *mut c_int,
) {
    let mut minfamily: c_int;
    let mut maxfamily: c_int;
    let mut minbits: c_int;
    let mut commonbits: c_int;
    let addr: *mut c_uchar;
    let mut tmp: *mut GistInetKey;
    let mut i: c_int;

    /* Must be at least one key. */
    Assert!(m <= n);

    /* Initialize variables using the first key. */
    tmp = DatumGetInetKeyP((*ent.offset(m as isize)).key);
    /* minfamily = maxfamily = gk_ip_family(tmp); */
    maxfamily = *gk_ip_family(tmp) as c_int;
    minfamily = maxfamily;
    minbits = *gk_ip_minbits(tmp) as c_int;
    commonbits = *gk_ip_commonbits(tmp) as c_int;
    addr = gk_ip_addr(tmp);

    /* Scan remaining keys. */
    i = m + 1;
    while i <= n {
        tmp = DatumGetInetKeyP((*ent.offset(i as isize)).key);

        /* Determine range of family numbers */
        if minfamily > *gk_ip_family(tmp) as c_int {
            minfamily = *gk_ip_family(tmp) as c_int;
        }
        if maxfamily < *gk_ip_family(tmp) as c_int {
            maxfamily = *gk_ip_family(tmp) as c_int;
        }

        /* Find minimum minbits */
        if minbits > *gk_ip_minbits(tmp) as c_int {
            minbits = *gk_ip_minbits(tmp) as c_int;
        }

        /* Find minimum number of bits in common */
        if commonbits > *gk_ip_commonbits(tmp) as c_int {
            commonbits = *gk_ip_commonbits(tmp) as c_int;
        }
        if commonbits > 0 {
            commonbits = bitncommon(addr, gk_ip_addr(tmp), commonbits);
        }
        i += 1;
    }

    /* Force minbits/commonbits to zero if more than one family. */
    if minfamily != maxfamily {
        /* minbits = commonbits = 0; */
        commonbits = 0;
        minbits = commonbits;
    }

    *minfamily_p = minfamily;
    *maxfamily_p = maxfamily;
    *minbits_p = minbits;
    *commonbits_p = commonbits;
}

/*
 * Same as above, but the GISTENTRY elements to examine are those with
 * indices listed in the offsets[] array.
 */
unsafe fn calc_inet_union_params_indexed(
    ent: *mut GISTENTRY,
    offsets: *mut OffsetNumber,
    noffsets: c_int,
    minfamily_p: *mut c_int,
    maxfamily_p: *mut c_int,
    minbits_p: *mut c_int,
    commonbits_p: *mut c_int,
) {
    let mut minfamily: c_int;
    let mut maxfamily: c_int;
    let mut minbits: c_int;
    let mut commonbits: c_int;
    let addr: *mut c_uchar;
    let mut tmp: *mut GistInetKey;
    let mut i: c_int;

    /* Must be at least one key. */
    Assert!(noffsets > 0);

    /* Initialize variables using the first key. */
    tmp = DatumGetInetKeyP((*ent.offset(*offsets.offset(0) as isize)).key);
    /* minfamily = maxfamily = gk_ip_family(tmp); */
    maxfamily = *gk_ip_family(tmp) as c_int;
    minfamily = maxfamily;
    minbits = *gk_ip_minbits(tmp) as c_int;
    commonbits = *gk_ip_commonbits(tmp) as c_int;
    addr = gk_ip_addr(tmp);

    /* Scan remaining keys. */
    i = 1;
    while i < noffsets {
        tmp = DatumGetInetKeyP((*ent.offset(*offsets.offset(i as isize) as isize)).key);

        /* Determine range of family numbers */
        if minfamily > *gk_ip_family(tmp) as c_int {
            minfamily = *gk_ip_family(tmp) as c_int;
        }
        if maxfamily < *gk_ip_family(tmp) as c_int {
            maxfamily = *gk_ip_family(tmp) as c_int;
        }

        /* Find minimum minbits */
        if minbits > *gk_ip_minbits(tmp) as c_int {
            minbits = *gk_ip_minbits(tmp) as c_int;
        }

        /* Find minimum number of bits in common */
        if commonbits > *gk_ip_commonbits(tmp) as c_int {
            commonbits = *gk_ip_commonbits(tmp) as c_int;
        }
        if commonbits > 0 {
            commonbits = bitncommon(addr, gk_ip_addr(tmp), commonbits);
        }
        i += 1;
    }

    /* Force minbits/commonbits to zero if more than one family. */
    if minfamily != maxfamily {
        /* minbits = commonbits = 0; */
        commonbits = 0;
        minbits = commonbits;
    }

    *minfamily_p = minfamily;
    *maxfamily_p = maxfamily;
    *minbits_p = minbits;
    *commonbits_p = commonbits;
}

/*
 * Construct a GistInetKey representing a union value.
 *
 * Inputs are the family/minbits/commonbits values to use, plus a pointer to
 * the address field of one of the union inputs.  (Since we're going to copy
 * just the bits-in-common, it doesn't matter which one.)
 */
unsafe fn build_inet_union_key(
    family: c_int,
    minbits: c_int,
    commonbits: c_int,
    addr: *mut c_uchar,
) -> *mut GistInetKey {
    let result: *mut GistInetKey;

    /* Make sure any unused bits are zeroed. */
    result = palloc0_object::<GistInetKey>();

    /* each int is converted to unsigned char by the assignment */
    *gk_ip_family(result) = family as c_uchar;
    *gk_ip_minbits(result) = minbits as c_uchar;
    *gk_ip_commonbits(result) = commonbits as c_uchar;

    /* Clone appropriate bytes of the address. */
    if commonbits > 0 {
        /* the int byte count is converted to size_t */
        memcpy(
            gk_ip_addr(result) as *mut c_void,
            addr as *const c_void,
            ((commonbits + 7) / 8) as usize,
        );
    }

    /* Clean any unwanted bits in the last partial byte. */
    if commonbits % 8 != 0 {
        /*
         * gk_ip_addr(result)[commonbits / 8] &= ~(0xFF >> (commonbits % 8));
         * the byte is promoted to int for the &, and the result truncated
         * back by the assignment.
         */
        let p: *mut c_uchar = gk_ip_addr(result).offset((commonbits / 8) as isize);
        *p = (*p as c_int & !(0xFF >> (commonbits % 8))) as c_uchar;
    }

    /* Set varlena header correctly. */
    SET_GK_VARSIZE(result);

    result
}

/*
 * The GiST union function
 *
 * See comments at head of file for the definition of the union.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_union(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    let mut minfamily: c_int = 0;
    let mut maxfamily: c_int = 0;
    let mut minbits: c_int = 0;
    let mut commonbits: c_int = 0;
    let addr: *mut c_uchar;
    let tmp: *mut GistInetKey;
    let result: *mut GistInetKey;

    /* Determine parameters of the union. */
    calc_inet_union_params(
        ent,
        0,
        (*entryvec).n - 1,
        &raw mut minfamily,
        &raw mut maxfamily,
        &raw mut minbits,
        &raw mut commonbits,
    );

    /* If more than one family, emit family number zero. */
    if minfamily != maxfamily {
        minfamily = 0;
    }

    /* Initialize address using the first key. */
    tmp = DatumGetInetKeyP((*ent.offset(0)).key);
    addr = gk_ip_addr(tmp);

    /* Construct the union value. */
    result = build_inet_union_key(minfamily, minbits, commonbits, addr);

    PointerGetDatum(result)
}

/*
 * The GiST compress function
 *
 * Convert an inet value to GistInetKey.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let retval: *mut GISTENTRY;

    if (*entry).leafkey {
        retval = palloc_object::<GISTENTRY>();
        if !DatumGetPointer((*entry).key).is_null() {
            /* "in" in the C; a keyword in Rust */
            let in_: *mut inet = DatumGetInetPP((*entry).key);
            let r: *mut GistInetKey;

            r = palloc0_object::<GistInetKey>();

            *gk_ip_family(r) = *ip_family(in_);
            *gk_ip_minbits(r) = *ip_bits(in_);
            /* the int is converted to unsigned char by the assignment */
            *gk_ip_commonbits(r) = gk_ip_maxbits(r) as c_uchar;
            /* the int byte count is converted to size_t */
            memcpy(
                gk_ip_addr(r) as *mut c_void,
                ip_addr(in_) as *const c_void,
                gk_ip_addrsize(r) as usize,
            );
            SET_GK_VARSIZE(r);

            gistentryinit(
                retval,
                PointerGetDatum(r),
                (*entry).rel,
                (*entry).page,
                (*entry).offset,
                false,
            );
        } else {
            gistentryinit(
                retval,
                0 as Datum,
                (*entry).rel,
                (*entry).page,
                (*entry).offset,
                false,
            );
        }
    } else {
        retval = entry;
    }
    PointerGetDatum(retval)
}

/*
 * We do not need a decompress function, because the other GiST inet
 * support functions work with the GistInetKey representation.
 */

/*
 * The GiST fetch function
 *
 * Reconstruct the original inet datum from a GistInetKey.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_fetch(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let key: *mut GistInetKey = DatumGetInetKeyP((*entry).key);
    let retval: *mut GISTENTRY;
    let dst: *mut inet;

    dst = palloc0_object::<inet>();

    *ip_family(dst) = *gk_ip_family(key);
    *ip_bits(dst) = *gk_ip_minbits(key);
    /* the int byte count is converted to size_t */
    memcpy(
        ip_addr(dst) as *mut c_void,
        gk_ip_addr(key) as *const c_void,
        ip_addrsize(dst) as usize,
    );
    SET_INET_VARSIZE(dst);

    retval = palloc_object::<GISTENTRY>();
    gistentryinit(
        retval,
        InetPGetDatum(dst),
        (*entry).rel,
        (*entry).page,
        (*entry).offset,
        false,
    );

    PointerGetDatum(retval)
}

/*
 * The GiST page split penalty function
 *
 * Charge a large penalty if address family doesn't match, or a somewhat
 * smaller one if the new value would degrade the union's minbits
 * (minimum netmask width).  Otherwise, penalty is inverse of the
 * new number of common address bits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_penalty(fcinfo: FunctionCallInfo) -> Datum {
    let origent: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let newent: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 1) as *mut GISTENTRY;
    let penalty: *mut c_float = PG_GETARG_POINTER(fcinfo, 2) as *mut c_float;
    let orig: *mut GistInetKey = DatumGetInetKeyP((*origent).key);
    let new: *mut GistInetKey = DatumGetInetKeyP((*newent).key);
    let commonbits: c_int;

    if *gk_ip_family(orig) as c_int == *gk_ip_family(new) as c_int {
        if *gk_ip_minbits(orig) as c_int <= *gk_ip_minbits(new) as c_int {
            /* the unsigned chars are promoted to int for Min */
            commonbits = bitncommon(
                gk_ip_addr(orig),
                gk_ip_addr(new),
                Min(
                    *gk_ip_commonbits(orig) as c_int,
                    *gk_ip_commonbits(new) as c_int,
                ),
            );
            if commonbits > 0 {
                /* the int is converted to float for the division */
                *penalty = 1.0f32 / commonbits as c_float;
            } else {
                *penalty = 2.0;
            }
        } else {
            *penalty = 3.0;
        }
    } else {
        *penalty = 4.0;
    }

    PointerGetDatum(penalty)
}

/*
 * The GiST PickSplit method
 *
 * There are two ways to split. First one is to split by address families,
 * if there are multiple families appearing in the input.
 *
 * The second and more common way is to split by addresses. To achieve this,
 * determine the number of leading bits shared by all the keys, then split on
 * the next bit.  (We don't currently consider the netmask widths while doing
 * this; should we?)  If we fail to get a nontrivial split that way, split
 * 50-50.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let splitvec: *mut GIST_SPLITVEC = PG_GETARG_POINTER(fcinfo, 1) as *mut GIST_SPLITVEC;
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    /* these four are filled in by calc_inet_union_params() */
    let mut minfamily: c_int = 0;
    let mut maxfamily: c_int = 0;
    let mut minbits: c_int = 0;
    let mut commonbits: c_int = 0;
    let mut addr: *mut c_uchar;
    let mut tmp: *mut GistInetKey;
    let left_union: *mut GistInetKey;
    let right_union: *mut GistInetKey;
    let maxoff: c_int;
    let nbytes: c_int;
    let mut i: OffsetNumber;
    let left: *mut OffsetNumber;
    let right: *mut OffsetNumber;

    maxoff = (*entryvec).n - 1;
    /*
     * The int is converted to size_t for the product, which is converted
     * back to int by the assignment.
     */
    nbytes = ((maxoff + 1) as usize).wrapping_mul(size_of::<OffsetNumber>()) as c_int;

    /* the int is converted to Size, palloc's parameter */
    left = palloc(nbytes as Size) as *mut OffsetNumber;
    right = palloc(nbytes as Size) as *mut OffsetNumber;

    (*splitvec).spl_left = left;
    (*splitvec).spl_right = right;

    (*splitvec).spl_nleft = 0;
    (*splitvec).spl_nright = 0;

    /* Determine parameters of the union of all the inputs. */
    /* FirstOffsetNumber is converted to int, the parameter's type */
    calc_inet_union_params(
        ent,
        FirstOffsetNumber as c_int,
        maxoff,
        &raw mut minfamily,
        &raw mut maxfamily,
        &raw mut minbits,
        &raw mut commonbits,
    );

    if minfamily != maxfamily {
        /* Multiple families, so split by family. */
        /* i is promoted to int for the comparison with maxoff */
        i = FirstOffsetNumber;
        while (i as c_int) <= maxoff {
            /*
             * If there's more than 2 families, all but maxfamily go into the
             * left union.  This could only happen if the inputs include some
             * IPv4, some IPv6, and some already-multiple-family unions.
             */
            tmp = DatumGetInetKeyP((*ent.offset(i as isize)).key);
            if *gk_ip_family(tmp) as c_int != maxfamily {
                /* left[splitvec->spl_nleft++] = i; */
                *left.offset((*splitvec).spl_nleft as isize) = i;
                (*splitvec).spl_nleft += 1;
            } else {
                /* right[splitvec->spl_nright++] = i; */
                *right.offset((*splitvec).spl_nright as isize) = i;
                (*splitvec).spl_nright += 1;
            }
            i = OffsetNumberNext(i);
        }
    } else {
        /*
         * Split on the next bit after the common bits.  If that yields a
         * trivial split, try the next bit position to the right.  Repeat till
         * success; or if we run out of bits, do an arbitrary 50-50 split.
         */
        let maxbits: c_int = ip_family_maxbits(minfamily);

        while commonbits < maxbits {
            /* Split using the commonbits'th bit position. */
            let bitbyte: c_int = commonbits / 8;
            let bitmask: c_int = 0x80 >> (commonbits % 8);

            /* splitvec->spl_nleft = splitvec->spl_nright = 0; */
            (*splitvec).spl_nright = 0;
            (*splitvec).spl_nleft = (*splitvec).spl_nright;

            i = FirstOffsetNumber;
            while (i as c_int) <= maxoff {
                tmp = DatumGetInetKeyP((*ent.offset(i as isize)).key);
                addr = gk_ip_addr(tmp);
                /* the byte is promoted to int for the & */
                if (*addr.offset(bitbyte as isize) as c_int & bitmask) == 0 {
                    /* left[splitvec->spl_nleft++] = i; */
                    *left.offset((*splitvec).spl_nleft as isize) = i;
                    (*splitvec).spl_nleft += 1;
                } else {
                    /* right[splitvec->spl_nright++] = i; */
                    *right.offset((*splitvec).spl_nright as isize) = i;
                    (*splitvec).spl_nright += 1;
                }
                i = OffsetNumberNext(i);
            }

            if (*splitvec).spl_nleft > 0 && (*splitvec).spl_nright > 0 {
                break; /* success */
            }
            commonbits += 1;
        }

        if commonbits >= maxbits {
            /* Failed ... do a 50-50 split. */
            /* splitvec->spl_nleft = splitvec->spl_nright = 0; */
            (*splitvec).spl_nright = 0;
            (*splitvec).spl_nleft = (*splitvec).spl_nright;

            i = FirstOffsetNumber;
            while (i as c_int) <= maxoff / 2 {
                /* left[splitvec->spl_nleft++] = i; */
                *left.offset((*splitvec).spl_nleft as isize) = i;
                (*splitvec).spl_nleft += 1;
                i = OffsetNumberNext(i);
            }
            while (i as c_int) <= maxoff {
                /* right[splitvec->spl_nright++] = i; */
                *right.offset((*splitvec).spl_nright as isize) = i;
                (*splitvec).spl_nright += 1;
                i = OffsetNumberNext(i);
            }
        }
    }

    /*
     * Compute the union value for each side from scratch.  In most cases we
     * could approximate the union values with what we already know, but this
     * ensures that each side has minbits and commonbits set as high as
     * possible.
     */
    calc_inet_union_params_indexed(
        ent,
        left,
        (*splitvec).spl_nleft,
        &raw mut minfamily,
        &raw mut maxfamily,
        &raw mut minbits,
        &raw mut commonbits,
    );
    if minfamily != maxfamily {
        minfamily = 0;
    }
    tmp = DatumGetInetKeyP((*ent.offset(*left.offset(0) as isize)).key);
    addr = gk_ip_addr(tmp);
    left_union = build_inet_union_key(minfamily, minbits, commonbits, addr);
    (*splitvec).spl_ldatum = PointerGetDatum(left_union);

    calc_inet_union_params_indexed(
        ent,
        right,
        (*splitvec).spl_nright,
        &raw mut minfamily,
        &raw mut maxfamily,
        &raw mut minbits,
        &raw mut commonbits,
    );
    if minfamily != maxfamily {
        minfamily = 0;
    }
    tmp = DatumGetInetKeyP((*ent.offset(*right.offset(0) as isize)).key);
    addr = gk_ip_addr(tmp);
    right_union = build_inet_union_key(minfamily, minbits, commonbits, addr);
    (*splitvec).spl_rdatum = PointerGetDatum(right_union);

    PointerGetDatum(splitvec)
}

/*
 * The GiST equality function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_gist_same(fcinfo: FunctionCallInfo) -> Datum {
    let left: *mut GistInetKey = DatumGetInetKeyP(PG_GETARG_DATUM(fcinfo, 0));
    let right: *mut GistInetKey = DatumGetInetKeyP(PG_GETARG_DATUM(fcinfo, 1));
    let result: *mut bool = PG_GETARG_POINTER(fcinfo, 2) as *mut bool;

    /* the int byte count is converted to size_t for memcmp */
    *result = *gk_ip_family(left) as c_int == *gk_ip_family(right) as c_int
        && *gk_ip_minbits(left) as c_int == *gk_ip_minbits(right) as c_int
        && *gk_ip_commonbits(left) as c_int == *gk_ip_commonbits(right) as c_int
        && memcmp(
            gk_ip_addr(left) as *const c_void,
            gk_ip_addr(right) as *const c_void,
            gk_ip_addrsize(left) as usize,
        ) == 0;

    PointerGetDatum(result)
}
