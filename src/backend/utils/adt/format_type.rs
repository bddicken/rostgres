/*-------------------------------------------------------------------------
 *
 * format_type.rs
 *	  Display type names "nicely".
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/format_type.rs
 *
 * Ported from format_type.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{strcat, strlen};
use pg_sys::*;

pg_check_decl!(format_type(_));
pg_check_decl!(format_type_extended(_, _, _));
pg_check_decl!(format_type_be(_));
pg_check_decl!(format_type_be_qualified(_));
pg_check_decl!(format_type_with_typemod(_, _));
pg_check_decl!(type_maximum_size(_, _));
pg_check_decl!(oidvectortypes(_));

/*
 * SQL function: format_type(type_oid, typemod)
 *
 * `type_oid' is from pg_type.oid, `typemod' is from
 * pg_attribute.atttypmod. This function will get the type name and
 * format it and the modifier to canonical SQL format, if the type is
 * a standard type. Otherwise you just get pg_type.typname back,
 * double quoted if it contains funny characters or matches a keyword.
 *
 * If typemod is NULL then we are formatting a type name in a context where
 * no typemod is available, eg a function argument or result type.  This
 * yields a slightly different result from specifying typemod = -1 in some
 * cases.  Given typemod = -1 we feel compelled to produce an output that
 * the parser will interpret as having typemod -1, so that pg_dump will
 * produce CREATE TABLE commands that recreate the original state.  But
 * given NULL typemod, we assume that the parser's interpretation of
 * typemod doesn't matter, and so we are willing to output a slightly
 * "prettier" representation of the same type.  For example, type = bpchar
 * and typemod = NULL gets you "character", whereas typemod = -1 gets you
 * "bpchar" --- the former will be interpreted as character(1) by the
 * parser, which does not yield typemod -1.
 *
 * XXX encoding a meaning in typemod = NULL is ugly; it'd have been
 * cleaner to make two functions of one and two arguments respectively.
 * Not worth changing it now, however.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_type(fcinfo: FunctionCallInfo) -> Datum {
    let type_oid: Oid;
    let typemod: int32;
    let result: *mut c_char;
    /* the int constant is converted to uint16 */
    let mut flags: uint16 = FORMAT_TYPE_ALLOW_INVALID as uint16;

    /* Since this function is not strict, we must test for null args */
    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }

    type_oid = PG_GETARG_OID(fcinfo, 0);

    if PG_ARGISNULL(fcinfo, 1) {
        typemod = -1;
    } else {
        typemod = PG_GETARG_INT32(fcinfo, 1);
        /* computed in int, converted back to uint16 */
        flags = (flags as c_int | FORMAT_TYPE_TYPEMOD_GIVEN) as uint16;
    }

    result = format_type_extended(type_oid, typemod, flags);

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(cstring_to_text(result))
}

/*
 * format_type_extended
 *		Generate a possibly-qualified type name.
 *
 * The default behavior is to only qualify if the type is not in the search
 * path, to ignore the given typmod, and to raise an error if a non-existent
 * type_oid is given.
 *
 * The following bits in 'flags' modify the behavior:
 * - FORMAT_TYPE_TYPEMOD_GIVEN
 *			include the typmod in the output (typmod could still be -1 though)
 * - FORMAT_TYPE_ALLOW_INVALID
 *			if the type OID is invalid or unknown, return ??? or such instead
 *			of failing
 * - FORMAT_TYPE_INVALID_AS_NULL
 *			if the type OID is invalid or unknown, return NULL instead of ???
 *			or such
 * - FORMAT_TYPE_FORCE_QUALIFY
 *			always schema-qualify type names, regardless of search_path
 *
 * Note that TYPEMOD_GIVEN is not interchangeable with "typemod == -1";
 * see the comments above for format_type().
 *
 * Returns a palloc'd string, or NULL.
 */
/*
 * Each "flags & FORMAT_TYPE_xxx" promotes flags to int, the type of the
 * constants.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_type_extended(
    mut type_oid: Oid,
    typemod: int32,
    flags: uint16,
) -> *mut c_char {
    pg_func!(format_type_extended);
    let mut tuple: HeapTuple;
    let mut typeform: Form_pg_type;
    let array_base_type: Oid;
    let is_array: bool;
    let mut buf: *mut c_char;
    let with_typemod: bool;

    if type_oid == InvalidOid {
        if (flags as c_int & FORMAT_TYPE_INVALID_AS_NULL) != 0 {
            return null_mut();
        } else if (flags as c_int & FORMAT_TYPE_ALLOW_INVALID) != 0 {
            return pstrdup(c"-".as_ptr());
        }
    }

    tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_oid));
    if !HeapTupleIsValid(tuple) {
        if (flags as c_int & FORMAT_TYPE_INVALID_AS_NULL) != 0 {
            return null_mut();
        } else if (flags as c_int & FORMAT_TYPE_ALLOW_INVALID) != 0 {
            return pstrdup(c"???".as_ptr());
        } else {
            elog!(ERROR, "cache lookup failed for type %u", type_oid);
        }
    }
    typeform = GETSTRUCT(tuple) as Form_pg_type;

    /*
     * Check if it's a "true" array type.  Pseudo-array types such as "name"
     * shouldn't get deconstructed.  Also check the toast property, and don't
     * deconstruct "plain storage" array types --- this is because we don't
     * want to show oidvector as oid[].
     */
    array_base_type = (*typeform).typelem;

    if IsTrueArrayType(typeform) && (*typeform).typstorage != TYPSTORAGE_PLAIN as c_char {
        /* Switch our attention to the array element type */
        ReleaseSysCache(tuple);
        tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(array_base_type));
        if !HeapTupleIsValid(tuple) {
            if (flags as c_int & FORMAT_TYPE_INVALID_AS_NULL) != 0 {
                return null_mut();
            } else if (flags as c_int & FORMAT_TYPE_ALLOW_INVALID) != 0 {
                return pstrdup(c"???[]".as_ptr());
            } else {
                elog!(ERROR, "cache lookup failed for type %u", type_oid);
            }
        }
        typeform = GETSTRUCT(tuple) as Form_pg_type;
        type_oid = array_base_type;
        is_array = true;
    } else {
        is_array = false;
    }

    with_typemod = (flags as c_int & FORMAT_TYPE_TYPEMOD_GIVEN) != 0 && (typemod >= 0);

    /*
     * See if we want to special-case the output for certain built-in types.
     * Note that these special cases should all correspond to special
     * productions in gram.y, to ensure that the type name will be taken as a
     * system type, not a user type of the same name.
     *
     * If we do not provide a special-case output here, the type name will be
     * handled the same way as a user type name --- in particular, it will be
     * double-quoted if it matches any lexer keyword.  This behavior is
     * essential for some cases, such as types "bit" and "char".
     */
    buf = null_mut(); /* flag for no special case */

    /* switch (type_oid): each case label is an int constant converted to Oid */
    match type_oid {
        t if t == BITOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"bit".as_ptr(), typemod, (*typeform).typmodout);
            } else if (flags as c_int & FORMAT_TYPE_TYPEMOD_GIVEN) != 0 {
                /*
                 * bit with typmod -1 is not the same as BIT, which means
                 * BIT(1) per SQL spec.  Report it as the quoted typename so
                 * that parser will not assign a bogus typmod.
                 */
            } else {
                buf = pstrdup(c"bit".as_ptr());
            }
        }

        t if t == BOOLOID as Oid => {
            buf = pstrdup(c"boolean".as_ptr());
        }

        t if t == BPCHAROID as Oid => {
            if with_typemod {
                buf = printTypmod(c"character".as_ptr(), typemod, (*typeform).typmodout);
            } else if (flags as c_int & FORMAT_TYPE_TYPEMOD_GIVEN) != 0 {
                /*
                 * bpchar with typmod -1 is not the same as CHARACTER, which
                 * means CHARACTER(1) per SQL spec.  Report it as bpchar so
                 * that parser will not assign a bogus typmod.
                 */
            } else {
                buf = pstrdup(c"character".as_ptr());
            }
        }

        t if t == FLOAT4OID as Oid => {
            buf = pstrdup(c"real".as_ptr());
        }

        t if t == FLOAT8OID as Oid => {
            buf = pstrdup(c"double precision".as_ptr());
        }

        t if t == INT2OID as Oid => {
            buf = pstrdup(c"smallint".as_ptr());
        }

        t if t == INT4OID as Oid => {
            buf = pstrdup(c"integer".as_ptr());
        }

        t if t == INT8OID as Oid => {
            buf = pstrdup(c"bigint".as_ptr());
        }

        t if t == NUMERICOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"numeric".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"numeric".as_ptr());
            }
        }

        t if t == INTERVALOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"interval".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"interval".as_ptr());
            }
        }

        t if t == TIMEOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"time".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"time without time zone".as_ptr());
            }
        }

        t if t == TIMETZOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"time".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"time with time zone".as_ptr());
            }
        }

        t if t == TIMESTAMPOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"timestamp".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"timestamp without time zone".as_ptr());
            }
        }

        t if t == TIMESTAMPTZOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"timestamp".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"timestamp with time zone".as_ptr());
            }
        }

        t if t == VARBITOID as Oid => {
            if with_typemod {
                buf = printTypmod(c"bit varying".as_ptr(), typemod, (*typeform).typmodout);
            } else {
                buf = pstrdup(c"bit varying".as_ptr());
            }
        }

        t if t == VARCHAROID as Oid => {
            if with_typemod {
                buf = printTypmod(
                    c"character varying".as_ptr(),
                    typemod,
                    (*typeform).typmodout,
                );
            } else {
                buf = pstrdup(c"character varying".as_ptr());
            }
        }

        t if t == JSONOID as Oid => {
            buf = pstrdup(c"json".as_ptr());
        }

        _ => {}
    }

    if buf.is_null() {
        /*
         * Default handling: report the name as it appears in the catalog.
         * Here, we must qualify the name if it is not visible in the search
         * path or if caller requests it; and we must double-quote it if it's
         * not a standard identifier or if it matches any keyword.
         */
        let nspname: *mut c_char;
        let typname: *mut c_char;

        if (flags as c_int & FORMAT_TYPE_FORCE_QUALIFY) == 0 && TypeIsVisible(type_oid) {
            nspname = null_mut();
        } else {
            nspname = get_namespace_name_or_temp((*typeform).typnamespace);
        }

        typname = NameStr(&raw const (*typeform).typname);

        buf = quote_qualified_identifier(nspname, typname);

        if with_typemod {
            buf = printTypmod(buf, typemod, (*typeform).typmodout);
        }
    }

    if is_array {
        buf = psprintf!("%s[]", buf);
    }

    ReleaseSysCache(tuple);

    buf
}

/*
 * This version is for use within the backend in error messages, etc.
 * One difference is that it will fail for an invalid type.
 *
 * The result is always a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_type_be(type_oid: Oid) -> *mut c_char {
    format_type_extended(type_oid, -1, 0)
}

/*
 * This version returns a name that is always qualified (unless it's one
 * of the SQL-keyword type names, such as TIMESTAMP WITH TIME ZONE).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_type_be_qualified(type_oid: Oid) -> *mut c_char {
    /* the int constant is converted to the uint16 parameter */
    format_type_extended(type_oid, -1, FORMAT_TYPE_FORCE_QUALIFY as uint16)
}

/*
 * This version allows a nondefault typemod to be specified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_type_with_typemod(type_oid: Oid, typemod: int32) -> *mut c_char {
    /* the int constant is converted to the uint16 parameter */
    format_type_extended(type_oid, typemod, FORMAT_TYPE_TYPEMOD_GIVEN as uint16)
}

/*
 * Add typmod decoration to the basic type name
 */
unsafe fn printTypmod(typname: *const c_char, typmod: int32, typmodout: Oid) -> *mut c_char {
    let res: *mut c_char;

    /* Shouldn't be called if typmod is -1 */
    Assert!(typmod >= 0);

    if typmodout == InvalidOid {
        /* Default behavior: just print the integer typmod with parens */
        res = psprintf!("%s(%d)", typname, typmod);
    } else {
        /* Use the type-specific typmodout procedure */
        let tmstr: *mut c_char;

        tmstr = DatumGetCString(OidFunctionCall1(typmodout, Int32GetDatum(typmod)));
        res = psprintf!("%s%s", typname, tmstr);
    }

    res
}

/*
 * type_maximum_size --- determine maximum width of a variable-width column
 *
 * If the max width is indeterminate, return -1.  In particular, we return
 * -1 for any type not known to this routine.  We assume the caller has
 * already determined that the type is a variable-width type, so it's not
 * necessary to look up the type's pg_type tuple here.
 *
 * This may appear unrelated to format_type(), but in fact the two routines
 * share knowledge of the encoding of typmod for different types, so it's
 * convenient to keep them together.  (XXX now that most of this knowledge
 * has been pushed out of format_type into the typmodout functions, it's
 * interesting to wonder if it's worth trying to factor this code too...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_maximum_size(type_oid: Oid, typemod: int32) -> int32 {
    if typemod < 0 {
        return -1;
    }

    /* switch (type_oid): each case label is an int constant converted to Oid */
    match type_oid {
        t if t == BPCHAROID as Oid || t == VARCHAROID as Oid => {
            /* typemod includes varlena header */

            /* typemod is in characters not bytes */
            /* computed in int32 (VARHDRSZ is an int32), wrapping */
            return (typemod - VARHDRSZ)
                .wrapping_mul(pg_encoding_max_length(GetDatabaseEncoding()))
                .wrapping_add(VARHDRSZ);
        }

        t if t == NUMERICOID as Oid => {
            return numeric_maximum_size(typemod);
        }

        t if t == VARBITOID as Oid || t == BITOID as Oid => {
            /* typemod is the (max) number of bits */
            /*
             * The quotient is an int; adding 2 * sizeof(int32) converts it
             * to size_t, and the return converts the sum to int32.
             */
            return ((typemod.wrapping_add(BITS_PER_BYTE - 1) / BITS_PER_BYTE) as usize)
                .wrapping_add(2 * size_of::<int32>()) as int32;
        }

        _ => {}
    }

    /* Unknown type, or unlimited-width type such as 'text' */
    -1
}

/*
 * oidvectortypes			- converts a vector of type OIDs to "typname" list
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidvectortypes(fcinfo: FunctionCallInfo) -> Datum {
    let oidArray: *mut oidvector = PG_GETARG_POINTER(fcinfo, 0) as *mut oidvector;
    let mut result: *mut c_char;
    let numargs: c_int;
    let mut num: c_int;
    let mut total: usize;
    let mut left: usize;

    /* validate input before fetching dim1 */
    check_valid_oidvector(oidArray);
    numargs = (*oidArray).dim1;

    /* computed in int, wrapping, then converted to size_t */
    total = 20_i32.wrapping_mul(numargs).wrapping_add(1) as usize;
    result = palloc(total) as *mut c_char;
    *result.add(0) = b'\0' as c_char;
    left = total.wrapping_sub(1);

    /* for (num = 0; num < numargs; num++) */
    num = 0;
    while num < numargs {
        /* oidArray->values[num], through the flexible array member */
        let typename: *mut c_char = format_type_extended(
            *(&raw const (*oidArray).values)
                .cast::<Oid>()
                .offset(num as isize),
            -1,
            FORMAT_TYPE_ALLOW_INVALID as uint16,
        );
        let slen: usize = strlen(typename);

        if left < slen.wrapping_add(2) {
            total = total.wrapping_add(slen.wrapping_add(2));
            result = repalloc(result as *mut c_void, total) as *mut c_char;
            left = left.wrapping_add(slen.wrapping_add(2));
        }

        if num > 0 {
            strcat(result, c", ".as_ptr());
            left = left.wrapping_sub(2);
        }
        strcat(result, typename);
        left = left.wrapping_sub(slen);
        num += 1;
    }

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(cstring_to_text(result))
}
