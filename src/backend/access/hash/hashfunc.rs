/*-------------------------------------------------------------------------
 *
 * hashfunc.rs
 *	  Support functions for hash access method.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/hash/hashfunc.rs
 *
 * NOTES
 *	  These functions are stored in pg_amproc.  For each operator class
 *	  defined for hash indexes, they compute the hash value of the argument.
 *
 *	  Additional hash functions appear in /utils/adt/ files for various
 *	  specialized datatypes.
 *
 *	  It is expected that every bit of a hash function's 32-bit result is
 *	  as random as every other; failure to ensure this is likely to lead
 *	  to poor performance of hash joins, for example.  In most cases a hash
 *	  function should use hash_any() or its variant hash_uint32().
 *
 * Ported from hashfunc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{isnan, strlen};
use pg_sys::*;

pg_check_decl!(hashchar(_));
pg_check_decl!(hashcharextended(_));
pg_check_decl!(hashint2(_));
pg_check_decl!(hashint2extended(_));
pg_check_decl!(hashint4(_));
pg_check_decl!(hashint4extended(_));
pg_check_decl!(hashint8(_));
pg_check_decl!(hashint8extended(_));
pg_check_decl!(hashoid(_));
pg_check_decl!(hashoidextended(_));
pg_check_decl!(hashenum(_));
pg_check_decl!(hashenumextended(_));
pg_check_decl!(hashfloat4(_));
pg_check_decl!(hashfloat4extended(_));
pg_check_decl!(hashfloat8(_));
pg_check_decl!(hashfloat8extended(_));
pg_check_decl!(hashoidvector(_));
pg_check_decl!(hashoidvectorextended(_));
pg_check_decl!(hashname(_));
pg_check_decl!(hashnameextended(_));
pg_check_decl!(hashtext(_));
pg_check_decl!(hashtextextended(_));
pg_check_decl!(hashvarlena(_));
pg_check_decl!(hashvarlenaextended(_));
pg_check_decl!(hashbytea(_));
pg_check_decl!(hashbyteaextended(_));

/*
 * Datatype-specific hash functions.
 *
 * These support both hash indexes and hash joins.
 *
 *
 * NOTE: some of these are also used by catcache operations, without
 * any direct connection to hash indexes.  Also, the common hash_any
 * routine is also used by dynahash tables.
 */

/* Note: this is used for both "char" and boolean datatypes */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashchar(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_CHAR(fcinfo, 0) as int32 as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashcharextended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_CHAR(fcinfo, 0) as int32 as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashint2(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_INT16(fcinfo, 0) as int32 as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashint2extended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_INT16(fcinfo, 0) as int32 as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashint4(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_INT32(fcinfo, 0) as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashint4extended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_INT32(fcinfo, 0) as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashint8(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * The idea here is to produce a hash value compatible with the values
     * produced by hashint4 and hashint2 for logically equal inputs; this is
     * necessary to support cross-type hash joins across these input types.
     * Since all three types are signed, we can xor the high half of the int8
     * value if the sign is positive, or the complement of the high half when
     * the sign is negative.
     */
    let val: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut lohalf: uint32 = val as uint32;
    let hihalf: uint32 = (val >> 32) as uint32;

    lohalf ^= if val >= 0 { hihalf } else { !hihalf };

    hash_uint32(lohalf)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashint8extended(fcinfo: FunctionCallInfo) -> Datum {
    /* Same approach as hashint8 */
    let val: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut lohalf: uint32 = val as uint32;
    let hihalf: uint32 = (val >> 32) as uint32;

    lohalf ^= if val >= 0 { hihalf } else { !hihalf };

    hash_uint32_extended(lohalf, PG_GETARG_INT64(fcinfo, 1) as uint64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoid(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_OID(fcinfo, 0) as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoidextended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_OID(fcinfo, 0) as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashenum(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_OID(fcinfo, 0) as uint32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashenumextended(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32_extended(
        PG_GETARG_OID(fcinfo, 0) as uint32,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashfloat4(fcinfo: FunctionCallInfo) -> Datum {
    let key: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let mut key8: float8;

    /*
     * On IEEE-float machines, minus zero and zero have different bit patterns
     * but should compare as equal.  We must ensure that they have the same
     * hash value, which is most reliably done this way:
     */
    if key == 0 as float4 {
        return UInt32GetDatum(0);
    }

    /*
     * To support cross-type hashing of float8 and float4, we want to return
     * the same hash value hashfloat8 would produce for an equal float8 value.
     * So, widen the value to float8 and hash that.  (We must do this rather
     * than have hashfloat8 try to narrow its value to float4; that could fail
     * on overflow.)
     */
    key8 = key as float8;

    /*
     * Similarly, NaNs can have different bit patterns but they should all
     * compare as equal.  For backwards-compatibility reasons we force them to
     * have the hash value of a standard float8 NaN.  (You'd think we could
     * replace key with a float4 NaN and then widen it; but on some old
     * platforms, that way produces a different bit pattern.)
     */
    if isnan(key8) != 0 {
        key8 = get_float8_nan();
    }

    hash_any(
        (&raw const key8) as *const c_uchar,
        size_of::<float8>() as c_int,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashfloat4extended(fcinfo: FunctionCallInfo) -> Datum {
    let key: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;
    let mut key8: float8;

    /* Same approach as hashfloat4 */
    if key == 0 as float4 {
        return UInt64GetDatum(seed);
    }
    key8 = key as float8;
    if isnan(key8) != 0 {
        key8 = get_float8_nan();
    }

    hash_any_extended(
        (&raw const key8) as *const c_uchar,
        size_of::<float8>() as c_int,
        seed,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashfloat8(fcinfo: FunctionCallInfo) -> Datum {
    let mut key: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    /*
     * On IEEE-float machines, minus zero and zero have different bit patterns
     * but should compare as equal.  We must ensure that they have the same
     * hash value, which is most reliably done this way:
     */
    if key == 0 as float8 {
        return UInt32GetDatum(0);
    }

    /*
     * Similarly, NaNs can have different bit patterns but they should all
     * compare as equal.  For backwards-compatibility reasons we force them to
     * have the hash value of a standard NaN.
     */
    if isnan(key) != 0 {
        key = get_float8_nan();
    }

    hash_any(
        (&raw const key) as *const c_uchar,
        size_of::<float8>() as c_int,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashfloat8extended(fcinfo: FunctionCallInfo) -> Datum {
    let mut key: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;

    /* Same approach as hashfloat8 */
    if key == 0 as float8 {
        return UInt64GetDatum(seed);
    }
    if isnan(key) != 0 {
        key = get_float8_nan();
    }

    hash_any_extended(
        (&raw const key) as *const c_uchar,
        size_of::<float8>() as c_int,
        seed,
    )
}

/*
 * The key length `key->dim1 * sizeof(Oid)` is an int converted to size_t
 * and multiplied in size_t, then converted to hash_any()'s int parameter.
 * check_valid_oidvector() has rejected a negative or huge dim1 by then.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoidvector(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut oidvector = PG_GETARG_POINTER(fcinfo, 0) as *mut oidvector;

    check_valid_oidvector(key);
    hash_any(
        (&raw const (*key).values) as *const c_uchar,
        ((*key).dim1 as usize).wrapping_mul(size_of::<Oid>()) as c_int,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoidvectorextended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut oidvector = PG_GETARG_POINTER(fcinfo, 0) as *mut oidvector;

    check_valid_oidvector(key);
    hash_any_extended(
        (&raw const (*key).values) as *const c_uchar,
        ((*key).dim1 as usize).wrapping_mul(size_of::<Oid>()) as c_int,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashname(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut c_char = NameStr(PG_GETARG_NAME(fcinfo, 0));

    hash_any(key as *const c_uchar, strlen(key) as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashnameextended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut c_char = NameStr(PG_GETARG_NAME(fcinfo, 0));

    hash_any_extended(
        key as *const c_uchar,
        strlen(key) as c_int,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashtext(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hashtext);
    let key: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mylocale: pg_locale_t;
    let result: Datum;

    if collid == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for string hashing"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    mylocale = pg_newlocale_from_collation(collid);

    if (*mylocale).deterministic {
        result = hash_any(
            VARDATA_ANY(key) as *const c_uchar,
            VARSIZE_ANY_EXHDR(key) as c_int,
        );
    } else {
        let bsize: Size;
        let rsize: Size;
        let buf: *mut c_char;
        let keydata: *const c_char = VARDATA_ANY(key);
        let keylen: usize = VARSIZE_ANY_EXHDR(key);

        bsize = pg_strnxfrm(null_mut(), 0, keydata, keylen, mylocale);
        buf = palloc(bsize.wrapping_add(1)) as *mut c_char;

        rsize = pg_strnxfrm(buf, bsize.wrapping_add(1), keydata, keylen, mylocale);

        /* the second call may return a smaller value than the first */
        if rsize > bsize {
            elog!(ERROR, "pg_strnxfrm() returned unexpected result");
        }

        /*
         * In principle, there's no reason to include the terminating NUL
         * character in the hash, but it was done before and the behavior must
         * be preserved.
         */
        result = hash_any(buf as *const uint8, rsize.wrapping_add(1) as c_int);

        pfree(buf as *mut c_void);
    }

    /* Avoid leaking memory for toasted inputs */
    PG_FREE_IF_COPY(fcinfo, key, 0);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashtextextended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hashtextextended);
    let key: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mylocale: pg_locale_t;
    let result: Datum;

    if collid == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for string hashing"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    mylocale = pg_newlocale_from_collation(collid);

    if (*mylocale).deterministic {
        result = hash_any_extended(
            VARDATA_ANY(key) as *const c_uchar,
            VARSIZE_ANY_EXHDR(key) as c_int,
            PG_GETARG_INT64(fcinfo, 1) as uint64,
        );
    } else {
        let bsize: Size;
        let rsize: Size;
        let buf: *mut c_char;
        let keydata: *const c_char = VARDATA_ANY(key);
        let keylen: usize = VARSIZE_ANY_EXHDR(key);

        bsize = pg_strnxfrm(null_mut(), 0, keydata, keylen, mylocale);
        buf = palloc(bsize.wrapping_add(1)) as *mut c_char;

        rsize = pg_strnxfrm(buf, bsize.wrapping_add(1), keydata, keylen, mylocale);

        /* the second call may return a smaller value than the first */
        if rsize > bsize {
            elog!(ERROR, "pg_strnxfrm() returned unexpected result");
        }

        /*
         * In principle, there's no reason to include the terminating NUL
         * character in the hash, but it was done before and the behavior must
         * be preserved.
         */
        result = hash_any_extended(
            buf as *const uint8,
            rsize.wrapping_add(1) as c_int,
            PG_GETARG_INT64(fcinfo, 1) as uint64,
        );

        pfree(buf as *mut c_void);
    }

    PG_FREE_IF_COPY(fcinfo, key, 0);

    result
}

/*
 * hashvarlena() can be used for any varlena datatype in which there are
 * no non-significant bits, ie, distinct bitpatterns never compare as equal.
 *
 * (However, you need to define an SQL-level wrapper function around it with
 * the concrete input data type; otherwise hashvalidate() won't accept it.
 * Moreover, at least for built-in types, a C-level wrapper function is also
 * recommended; otherwise, the opr_sanity test will get upset.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashvarlena(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut varlena = PG_GETARG_VARLENA_PP(fcinfo, 0);
    let result: Datum;

    result = hash_any(
        VARDATA_ANY(key) as *const c_uchar,
        VARSIZE_ANY_EXHDR(key) as c_int,
    );

    /* Avoid leaking memory for toasted inputs */
    PG_FREE_IF_COPY(fcinfo, key, 0);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashvarlenaextended(fcinfo: FunctionCallInfo) -> Datum {
    let key: *mut varlena = PG_GETARG_VARLENA_PP(fcinfo, 0);
    let result: Datum;

    result = hash_any_extended(
        VARDATA_ANY(key) as *const c_uchar,
        VARSIZE_ANY_EXHDR(key) as c_int,
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    );

    PG_FREE_IF_COPY(fcinfo, key, 0);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbytea(fcinfo: FunctionCallInfo) -> Datum {
    hashvarlena(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbyteaextended(fcinfo: FunctionCallInfo) -> Datum {
    hashvarlenaextended(fcinfo)
}
