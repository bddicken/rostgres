/*-------------------------------------------------------------------------
 *
 * jsonb_op.rs
 *	 Special operators for jsonb only, used by various index access methods
 *
 * Copyright (c) 2014-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/jsonb_op.rs
 *
 * Ported from jsonb_op.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::{MaybeUninit, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(jsonb_exists(_));
pg_check_decl!(jsonb_exists_any(_));
pg_check_decl!(jsonb_exists_all(_));
pg_check_decl!(jsonb_contains(_));
pg_check_decl!(jsonb_contained(_));
pg_check_decl!(jsonb_ne(_));
pg_check_decl!(jsonb_lt(_));
pg_check_decl!(jsonb_gt(_));
pg_check_decl!(jsonb_le(_));
pg_check_decl!(jsonb_ge(_));
pg_check_decl!(jsonb_eq(_));
pg_check_decl!(jsonb_cmp(_));
pg_check_decl!(jsonb_hash(_));
pg_check_decl!(jsonb_hash_extended(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_exists(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let key: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut kval: JsonbValue = zeroed();
    #[allow(unused_assignments)]
    let mut v: *mut JsonbValue = null_mut();

    /*
     * We only match Object keys (which are naturally always Strings), or
     * string elements in arrays.  In particular, we do not match non-string
     * scalar elements.  Existence of a key/element is only considered at the
     * top level.  No recursion occurs.
     */
    kval.type_ = jbvString;
    kval.val.string.val = VARDATA_ANY(key);
    kval.val.string.len = VARSIZE_ANY_EXHDR(key) as c_int;

    v = findJsonbValueFromContainer(
        &raw mut (*jb).root,
        (JB_FOBJECT | JB_FARRAY) as uint32,
        &raw mut kval,
    );

    BoolGetDatum(!v.is_null())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_exists_any(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let keys: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let mut i: c_int;
    let mut key_datums: *mut Datum = null_mut();
    let mut key_nulls: *mut bool = null_mut();
    let mut elem_count: c_int = 0;

    deconstruct_array_builtin(
        keys,
        TEXTOID as Oid,
        &raw mut key_datums,
        &raw mut key_nulls,
        &raw mut elem_count,
    );

    i = 0;
    while i < elem_count {
        let mut strVal: JsonbValue = zeroed();

        if *key_nulls.offset(i as isize) {
            i += 1;
            continue;
        }

        strVal.type_ = jbvString;
        /* We rely on the array elements not being toasted */
        strVal.val.string.val = VARDATA_ANY(DatumGetPointer(*key_datums.offset(i as isize)));
        strVal.val.string.len =
            VARSIZE_ANY_EXHDR(DatumGetPointer(*key_datums.offset(i as isize))) as c_int;

        if !findJsonbValueFromContainer(
            &raw mut (*jb).root,
            (JB_FOBJECT | JB_FARRAY) as uint32,
            &raw mut strVal,
        )
        .is_null()
        {
            return BoolGetDatum(true);
        }
        i += 1;
    }

    BoolGetDatum(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_exists_all(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let keys: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let mut i: c_int;
    let mut key_datums: *mut Datum = null_mut();
    let mut key_nulls: *mut bool = null_mut();
    let mut elem_count: c_int = 0;

    deconstruct_array_builtin(
        keys,
        TEXTOID as Oid,
        &raw mut key_datums,
        &raw mut key_nulls,
        &raw mut elem_count,
    );

    i = 0;
    while i < elem_count {
        let mut strVal: JsonbValue = zeroed();

        if *key_nulls.offset(i as isize) {
            i += 1;
            continue;
        }

        strVal.type_ = jbvString;
        /* We rely on the array elements not being toasted */
        strVal.val.string.val = VARDATA_ANY(DatumGetPointer(*key_datums.offset(i as isize)));
        strVal.val.string.len =
            VARSIZE_ANY_EXHDR(DatumGetPointer(*key_datums.offset(i as isize))) as c_int;

        if findJsonbValueFromContainer(
            &raw mut (*jb).root,
            (JB_FOBJECT | JB_FARRAY) as uint32,
            &raw mut strVal,
        )
        .is_null()
        {
            return BoolGetDatum(false);
        }
        i += 1;
    }

    BoolGetDatum(true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_contains(fcinfo: FunctionCallInfo) -> Datum {
    let val: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let tmpl: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);

    let mut it1: *mut JsonbIterator;
    let mut it2: *mut JsonbIterator;

    if JB_ROOT_IS_OBJECT(val) != JB_ROOT_IS_OBJECT(tmpl) {
        return BoolGetDatum(false);
    }

    it1 = JsonbIteratorInit(&raw mut (*val).root);
    it2 = JsonbIteratorInit(&raw mut (*tmpl).root);

    BoolGetDatum(JsonbDeepContains(&raw mut it1, &raw mut it2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_contained(fcinfo: FunctionCallInfo) -> Datum {
    /* Commutator of "contains" */
    let tmpl: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let val: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);

    let mut it1: *mut JsonbIterator;
    let mut it2: *mut JsonbIterator;

    if JB_ROOT_IS_OBJECT(val) != JB_ROOT_IS_OBJECT(tmpl) {
        return BoolGetDatum(false);
    }

    it1 = JsonbIteratorInit(&raw mut (*val).root);
    it2 = JsonbIteratorInit(&raw mut (*tmpl).root);

    BoolGetDatum(JsonbDeepContains(&raw mut it1, &raw mut it2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_ne(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: bool;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root) != 0;

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    BoolGetDatum(res)
}

/*
 * B-Tree operator class operators, support function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_lt(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: bool;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root) < 0;

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_gt(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: bool;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root) > 0;

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_le(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: bool;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root) <= 0;

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_ge(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: bool;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root) >= 0;

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_eq(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: bool;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root) == 0;

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let jba: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let res: c_int;

    res = compareJsonbContainers(&raw mut (*jba).root, &raw mut (*jbb).root);

    PG_FREE_IF_COPY(fcinfo, jba, 0);
    PG_FREE_IF_COPY(fcinfo, jbb, 1);
    Int32GetDatum(res)
}

/*
 * Hash operator class jsonb hashing function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_hash(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_hash);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;
    let mut hash: uint32 = 0;

    if JB_ROOT_COUNT(jb) == 0 {
        return Int32GetDatum(0);
    }

    it = JsonbIteratorInit(&raw mut (*jb).root);

    /* while ((r = JsonbIteratorNext(&it, &v, false)) != WJB_DONE) */
    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if r == WJB_DONE {
            break;
        }

        match r {
            /* Rotation is left to JsonbHashScalarValue() */
            WJB_BEGIN_ARRAY => {
                hash ^= JB_FARRAY as uint32;
            }
            WJB_BEGIN_OBJECT => {
                hash ^= JB_FOBJECT as uint32;
            }
            WJB_KEY | WJB_VALUE | WJB_ELEM => {
                JsonbHashScalarValue(v.as_ptr(), &raw mut hash);
            }
            WJB_END_ARRAY | WJB_END_OBJECT => {}
            _ => {
                elog!(ERROR, "invalid JsonbIteratorNext rc: %d", r as c_int);
            }
        }
    }

    PG_FREE_IF_COPY(fcinfo, jb, 0);
    /* hash is a uint32; Int32GetDatum() takes an int32 */
    Int32GetDatum(hash as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_hash_extended);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;
    let mut hash: uint64 = 0;

    if JB_ROOT_COUNT(jb) == 0 {
        return UInt64GetDatum(seed);
    }

    it = JsonbIteratorInit(&raw mut (*jb).root);

    /* while ((r = JsonbIteratorNext(&it, &v, false)) != WJB_DONE) */
    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if r == WJB_DONE {
            break;
        }

        match r {
            /* Rotation is left to JsonbHashScalarValueExtended() */
            WJB_BEGIN_ARRAY => {
                hash ^= ((JB_FARRAY as uint64) << 32) | (JB_FARRAY as uint64);
            }
            WJB_BEGIN_OBJECT => {
                hash ^= ((JB_FOBJECT as uint64) << 32) | (JB_FOBJECT as uint64);
            }
            WJB_KEY | WJB_VALUE | WJB_ELEM => {
                JsonbHashScalarValueExtended(v.as_ptr(), &raw mut hash, seed);
            }
            WJB_END_ARRAY | WJB_END_OBJECT => {}
            _ => {
                elog!(ERROR, "invalid JsonbIteratorNext rc: %d", r as c_int);
            }
        }
    }

    PG_FREE_IF_COPY(fcinfo, jb, 0);
    UInt64GetDatum(hash)
}
