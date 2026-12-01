/*-------------------------------------------------------------------------
 *
 * name.rs
 *	  Functions for the built-in type "name".
 *
 * name replaces char16 and is carefully implemented so that it
 * is a string of physical length NAMEDATALEN.
 * DO NOT use hard-coded constants anywhere
 * always use NAMEDATALEN as the symbolic constant!   - jolly 8/21/95
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/name.rs
 *
 * Ported from name.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::{memcpy, strlen, strncmp, strncpy};
use pg_sys::*;

pg_check_decl!(namein(_));
pg_check_decl!(nameout(_));
pg_check_decl!(namerecv(_));
pg_check_decl!(namesend(_));
pg_check_decl!(nameeq(_));
pg_check_decl!(namene(_));
pg_check_decl!(namelt(_));
pg_check_decl!(namele(_));
pg_check_decl!(namegt(_));
pg_check_decl!(namege(_));
pg_check_decl!(btnamecmp(_));
pg_check_decl!(btnamesortsupport(_));
pg_check_decl!(namestrcpy(_, _));
pg_check_decl!(namestrcmp(_, _));
pg_check_decl!(current_user(_));
pg_check_decl!(session_user(_));
pg_check_decl!(current_schema(_));
pg_check_decl!(current_schemas(_));
pg_check_decl!(nameconcatoid(_));

/*****************************************************************************
 *	 USER I/O ROUTINES (none)												 *
 *****************************************************************************/

/*
 *		namein	- converts cstring to internal representation
 *
 *		Note:
 *				[Old] Currently if strlen(s) < NAMEDATALEN, the extra chars are nulls
 *				Now, always NULL terminated
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn namein(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: Name;
    let mut len: c_int;

    len = strlen(s) as c_int;

    /* Truncate oversize input */
    if len >= NAMEDATALEN {
        len = pg_mbcliplen(s, len, NAMEDATALEN - 1);
    }

    /* We use palloc0 here to ensure result is zero-padded */
    result = palloc0(NAMEDATALEN as Size) as Name;
    memcpy(
        NameStr(result) as *mut c_void,
        s as *const c_void,
        len as usize,
    );

    NameGetDatum(result)
}

/*
 *		nameout - converts internal representation to cstring
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameout(fcinfo: FunctionCallInfo) -> Datum {
    let s: Name = PG_GETARG_NAME(fcinfo, 0);

    CStringGetDatum(pstrdup(NameStr(s)))
}

/*
 *		namerecv			- converts external binary format to name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn namerecv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(namerecv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: Name;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    if nbytes >= NAMEDATALEN {
        ereport!(
            ERROR,
            errcode(ERRCODE_NAME_TOO_LONG),
            errmsg!("identifier too long"),
            errdetail!("Identifier must be less than %d characters.", NAMEDATALEN)
        );
    }
    result = palloc0(NAMEDATALEN as Size) as *mut NameData;
    memcpy(result as *mut c_void, str as *const c_void, nbytes as usize);
    pfree(str as *mut c_void);
    NameGetDatum(result)
}

/*
 *		namesend			- converts name to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn namesend(fcinfo: FunctionCallInfo) -> Datum {
    let s: Name = PG_GETARG_NAME(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendtext(buf.as_mut_ptr(), NameStr(s), strlen(NameStr(s)) as c_int);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*****************************************************************************
 *	 COMPARISON/SORTING ROUTINES											 *
 *****************************************************************************/

/*
 *		nameeq	- returns 1 iff arguments are equal
 *		namene	- returns 1 iff arguments are not equal
 *		namelt	- returns 1 iff a < b
 *		namele	- returns 1 iff a <= b
 *		namegt	- returns 1 iff a > b
 *		namege	- returns 1 iff a >= b
 *
 * Note that the use of strncmp with NAMEDATALEN limit is mostly historical;
 * strcmp would do as well, because we do not allow NAME values that don't
 * have a '\0' terminator.  Whatever might be past the terminator is not
 * considered relevant to comparisons.
 */
unsafe fn namecmp(arg1: Name, arg2: Name, collid: Oid) -> c_int {
    /* Fast path for common case used in system catalogs */
    if collid == C_COLLATION_OID as Oid {
        return strncmp(NameStr(arg1), NameStr(arg2), NAMEDATALEN as usize);
    }

    /* Else rely on the varstr infrastructure */
    varstr_cmp(
        NameStr(arg1),
        strlen(NameStr(arg1)) as c_int,
        NameStr(arg2),
        strlen(NameStr(arg2)) as c_int,
        collid,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameeq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    BoolGetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namene(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    BoolGetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namelt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    BoolGetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namele(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    BoolGetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namegt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    BoolGetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namege(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    BoolGetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btnamecmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);

    Int32GetDatum(namecmp(arg1, arg2, PG_GET_COLLATION(fcinfo)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btnamesortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;
    let collid: Oid = (*ssup).ssup_collation;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

    /* Use generic string SortSupport */
    varstr_sortsupport(ssup, NAMEOID as Oid, collid);

    MemoryContextSwitchTo(oldcontext);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*****************************************************************************
 *	 MISCELLANEOUS PUBLIC ROUTINES											 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namestrcpy(name: Name, str: *const c_char) {
    /* NB: We need to zero-pad the destination. */
    strncpy(NameStr(name), str, NAMEDATALEN as usize);
    *NameStr(name).add((NAMEDATALEN - 1) as usize) = b'\0' as c_char;
}

/*
 * Compare a NAME to a C string
 *
 * Assumes C collation always; be careful when using this for
 * anything but equality checks!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn namestrcmp(name: Name, str: *const c_char) -> c_int {
    if name.is_null() && str.is_null() {
        return 0;
    }
    if name.is_null() {
        return -1; /* NULL < anything */
    }
    if str.is_null() {
        return 1; /* NULL < anything */
    }
    strncmp(NameStr(name), str, NAMEDATALEN as usize)
}

/*
 * SQL-functions CURRENT_USER, SESSION_USER
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn current_user(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall1(
        namein,
        CStringGetDatum(GetUserNameFromId(GetUserId(), false)),
    )
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn session_user(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall1(
        namein,
        CStringGetDatum(GetUserNameFromId(GetSessionUserId(), false)),
    )
}

/*
 * SQL-functions CURRENT_SCHEMA, CURRENT_SCHEMAS
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn current_schema(fcinfo: FunctionCallInfo) -> Datum {
    let search_path: *mut List = fetch_search_path(false);
    let nspname: *mut c_char;

    if search_path == NIL {
        PG_RETURN_NULL!(fcinfo);
    }
    nspname = get_namespace_name(linitial_oid(search_path));
    list_free(search_path);
    if nspname.is_null() {
        PG_RETURN_NULL!(fcinfo); /* recently-deleted namespace? */
    }
    DirectFunctionCall1(namein, CStringGetDatum(nspname))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn current_schemas(fcinfo: FunctionCallInfo) -> Datum {
    let search_path: *mut List = fetch_search_path(PG_GETARG_BOOL(fcinfo, 0));
    let mut l: *mut ListCell;
    let names: *mut Datum;
    let mut i: c_int;
    let array: *mut ArrayType;

    /* int * size_t is computed in size_t */
    names =
        palloc((list_length(search_path) as usize).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    i = 0;
    foreach!(l, search_path, {
        let nspname: *mut c_char;

        nspname = get_namespace_name(lfirst_oid(l));
        if !nspname.is_null() {
            /* watch out for deleted namespace */
            *names.add(i as usize) = DirectFunctionCall1(namein, CStringGetDatum(nspname));
            i += 1;
        }
    });
    list_free(search_path);

    array = construct_array_builtin(names, i, NAMEOID as Oid);

    PointerGetDatum(array)
}

/*
 * SQL-function nameconcatoid(name, oid) returns name
 *
 * This is used in the information_schema to produce specific_name columns,
 * which are supposed to be unique per schema.  We achieve that (in an ugly
 * way) by appending the object's OID.  The result is the same as
 *		($1::text || '_' || $2::text)::name
 * except that, if it would not fit in NAMEDATALEN, we make it do so by
 * truncating the name input (not the oid).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameconcatoid(fcinfo: FunctionCallInfo) -> Datum {
    let nam: Name = PG_GETARG_NAME(fcinfo, 0);
    let oid: Oid = PG_GETARG_OID(fcinfo, 1);
    let result: Name;
    let mut suffix: [c_char; 20] = [0; 20];
    let suflen: c_int;
    let mut namlen: c_int;

    suflen = snprintf!(
        (&raw mut suffix).cast::<c_char>(),
        size_of::<[c_char; 20]>(),
        "_%u",
        oid
    );
    namlen = strlen(NameStr(nam)) as c_int;

    /* Truncate oversize input by truncating name part, not suffix */
    if namlen.wrapping_add(suflen) >= NAMEDATALEN {
        namlen = pg_mbcliplen(NameStr(nam), namlen, (NAMEDATALEN - 1).wrapping_sub(suflen));
    }

    /* We use palloc0 here to ensure result is zero-padded */
    result = palloc0(NAMEDATALEN as Size) as Name;
    memcpy(
        NameStr(result) as *mut c_void,
        NameStr(nam) as *const c_void,
        namlen as usize,
    );
    memcpy(
        NameStr(result).offset(namlen as isize) as *mut c_void,
        (&raw const suffix).cast::<c_void>(),
        suflen as usize,
    );

    NameGetDatum(result)
}
