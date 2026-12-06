/*-------------------------------------------------------------------------
 *
 * readfuncs.rs
 *	  Reader functions for Postgres tree nodes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/readfuncs.rs
 *
 * Ported from readfuncs.c.  The C #includes readfuncs.funcs.c and
 * readfuncs.switch.c, which gen_node_support.pl writes; this file includes
 * their Rust twins, readfuncs.funcs.rs and readfuncs.switch.rs, which the
 * script writes beside them in the build directory.
 *
 * NOTES
 *	  Parse location fields are written out by outfuncs.c, but only for
 *	  debugging use.  When reading a location field, we normally discard
 *	  the stored value and set the location field to -1 (ie, "unknown").
 *	  This is because nodes coming from a stored rule should not be thought
 *	  to have a known location in the current query's text.
 *
 *	  However, if restore_location_fields is true, we do restore location
 *	  fields from the string.  This is currently intended only for use by the
 *	  debug_write_read_parse_plan_trees test code, which doesn't want to cause
 *	  any change in the node contents.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]
/*
 * The C's read macros set token on every field, and a function's last
 * value of it is often not read; the C compiler does not warn about that.
 */
#![allow(unused_assignments)]

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{atof, atoi, atol, memcmp, memcpy, strncmp, strtol, strtoul};
use pg_sys::*;

pg_check_decl!(readBitmapset());
pg_check_decl!(parseNodeString());
pg_check_decl!(readDatum(_));
pg_check_decl!(readAttrNumberCols(_));
pg_check_decl!(readOidCols(_));
pg_check_decl!(readIntCols(_));
pg_check_decl!(readBoolCols(_));

/*
 * Macros to simplify reading of different kinds of fields.  Use these
 * wherever possible to reduce the chance for silly typos.  Note that these
 * hard-wire conventions about the names of the local variables in a Read
 * routine.
 *
 * (The Rust macros take those locals, local_node, token and length, as
 * their first arguments, and the ones that declare them take the names to
 * declare; the field is named as in the C, see node_field! in crate.rs.)
 */

/* Macros for declaring appropriate local variables */

/* A few guys need only local_node */
macro_rules! READ_LOCALS_NO_FIELDS {
    ($local_node:ident, $nodeTypeName:ident, $tag:ident) => {
        let $local_node: *mut $nodeTypeName = makeNode::<$nodeTypeName>($tag);
    };
}

/* And a few guys need only the pg_strtok support fields */
macro_rules! READ_TEMP_LOCALS {
    ($token:ident, $length:ident) => {
        /* a reader of one field sets it once */
        #[allow(unused_mut)]
        let mut $token: *const c_char;
        /* uninitialized in the C; every reader sets it before reading it */
        let mut $length: c_int = 0;
    };
}

/* ... but most need both */
macro_rules! READ_LOCALS {
    ($local_node:ident, $token:ident, $length:ident, $nodeTypeName:ident, $tag:ident) => {
        READ_LOCALS_NO_FIELDS!($local_node, $nodeTypeName, $tag);
        READ_TEMP_LOCALS!($token, $length);
    };
}

/* Read an integer field (anything written as ":fldname %d") */
macro_rules! READ_INT_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = atoi($token) as _;
    };
}

/* Read an unsigned integer field (anything written as ":fldname %u") */
macro_rules! READ_UINT_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = atoui($token) as _;
    };
}

/* Read a signed integer field (anything written using INT64_FORMAT) */
macro_rules! READ_INT64_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = strtoi64($token, null_mut(), 10) as _;
    };
}

/* Read an unsigned integer field (anything written using UINT64_FORMAT) */
macro_rules! READ_UINT64_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = strtou64($token, null_mut(), 10) as _;
    };
}

/* Read a long integer field (anything written as ":fldname %ld") */
macro_rules! READ_LONG_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = atol($token) as _;
    };
}

/* Read an OID field (don't hard-wire assumption that OID is same as uint) */
macro_rules! READ_OID_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = atooid($token) as _;
    };
}

/* Read a char field (ie, one ascii character) */
macro_rules! READ_CHAR_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        /* avoid overhead of calling debackslash() for one char */
        node_field!($local_node, $($fldname).+) = if $length == 0 {
            b'\0' as c_char
        } else if *$token == b'\\' as c_char {
            *$token.add(1)
        } else {
            *$token
        };
    };
}

/* Read an enumerated-type field that was written as an integer code */
macro_rules! READ_ENUM_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+, $enumtype:ty) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = atoi($token) as $enumtype;
    };
}

/* Read a float field */
macro_rules! READ_FLOAT_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = atof($token);
    };
}

/* Read a boolean field */
macro_rules! READ_BOOL_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = strtobool($token);
    };
}

/* Read a character-string field */
macro_rules! READ_STRING_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = nullable_string($token, $length);
    };
}

/* Read a parse location field (and possibly throw away the value) */
#[cfg(DEBUG_NODE_TESTS_ENABLED)]
macro_rules! READ_LOCATION_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        node_field!($local_node, $($fldname).+) = if restore_location_fields {
            atoi($token)
        } else {
            -1
        };
    };
}
#[cfg(not(DEBUG_NODE_TESTS_ENABLED))]
macro_rules! READ_LOCATION_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        $token = pg_strtok(&raw mut $length); /* get field value */
        let _ = $token; /* in case not used elsewhere */
        node_field!($local_node, $($fldname).+) = -1; /* set field to "unknown" */
    };
}

/* Read a Node field */
macro_rules! READ_NODE_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        let _ = $token; /* in case not used elsewhere */
        node_field!($local_node, $($fldname).+) = nodeRead(null(), 0) as _;
    };
}

/* Read a bitmapset field */
macro_rules! READ_BITMAPSET_FIELD {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        let _ = $token; /* in case not used elsewhere */
        node_field!($local_node, $($fldname).+) = _readBitmapset();
    };
}

/* Read an attribute number array */
macro_rules! READ_ATTRNUMBER_ARRAY {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+, $len:expr) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        node_field!($local_node, $($fldname).+) = readAttrNumberCols(($len) as c_int);
    };
}

/* Read an oid array */
macro_rules! READ_OID_ARRAY {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+, $len:expr) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        node_field!($local_node, $($fldname).+) = readOidCols(($len) as c_int);
    };
}

/* Read an int array */
macro_rules! READ_INT_ARRAY {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+, $len:expr) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        node_field!($local_node, $($fldname).+) = readIntCols(($len) as c_int);
    };
}

/* Read a bool array */
macro_rules! READ_BOOL_ARRAY {
    ($local_node:ident, $token:ident, $length:ident, $($fldname:tt).+, $len:expr) => {
        $token = pg_strtok(&raw mut $length); /* skip :fldname */
        node_field!($local_node, $($fldname).+) = readBoolCols(($len) as c_int);
    };
}

/* Routine exit */
macro_rules! READ_DONE {
    ($local_node:ident) => {
        return $local_node
    };
}

/*
 * NOTE: use atoi() to read values written with %d, or atoui() to read
 * values written with %u in outfuncs.c.  An exception is OID values,
 * for which use atooid().  (As of 7.1, outfuncs.c writes OIDs as %u,
 * but this will probably change in the future.)
 */
/* #define atoui(x)  ((unsigned int) strtoul((x), NULL, 10)) */
#[inline(always)]
unsafe fn atoui(x: *const c_char) -> c_uint {
    strtoul(x, null_mut(), 10) as c_uint
}

/* #define strtobool(x)  ((*(x) == 't') ? true : false) */
#[inline(always)]
unsafe fn strtobool(x: *const c_char) -> bool {
    *x == b't' as c_char
}

unsafe fn nullable_string(token: *const c_char, length: c_int) -> *mut c_char {
    /* outToken emits <> for NULL, and pg_strtok makes that an empty string */
    if length == 0 {
        return null_mut();
    }
    /* outToken emits "" for empty string */
    if length == 2 && *token == b'"' as c_char && *token.add(1) == b'"' as c_char {
        return pstrdup(c"".as_ptr());
    }
    /* otherwise, we must remove protective backslashes added by outToken */
    debackslash(token, length)
}

/*
 * _readBitmapset
 *
 * Note: this code is used in contexts where we know that a Bitmapset
 * is expected.  There is equivalent code in nodeRead() that can read a
 * Bitmapset when we come across one in other contexts.
 */
unsafe fn _readBitmapset() -> *mut Bitmapset {
    pg_func!(_readBitmapset);
    let mut result: *mut Bitmapset = null_mut();

    READ_TEMP_LOCALS!(token, length);

    token = pg_strtok(&raw mut length);
    if token.is_null() {
        elog!(ERROR, "incomplete Bitmapset structure");
    }
    if length != 1 || *token != b'(' as c_char {
        elog!(ERROR, "unrecognized token: \"%.*s\"", length, token);
    }

    token = pg_strtok(&raw mut length);
    if token.is_null() {
        elog!(ERROR, "incomplete Bitmapset structure");
    }
    if length != 1 || *token != b'b' as c_char {
        elog!(ERROR, "unrecognized token: \"%.*s\"", length, token);
    }

    loop {
        let val: c_int;
        let mut endptr: *mut c_char = null_mut();

        token = pg_strtok(&raw mut length);
        if token.is_null() {
            elog!(ERROR, "unterminated Bitmapset structure");
        }
        if length == 1 && *token == b')' as c_char {
            break;
        }
        val = strtol(token, &raw mut endptr, 10) as c_int;
        if !core::ptr::eq(endptr, token.offset(length as isize)) {
            elog!(ERROR, "unrecognized integer: \"%.*s\"", length, token);
        }
        result = bms_add_member(result, val);
    }

    result
}

/*
 * We export this function for use by extensions that define extensible nodes.
 * That's somewhat historical, though, because calling nodeRead() will work.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn readBitmapset() -> *mut Bitmapset {
    _readBitmapset()
}

/* #include "readfuncs.funcs.c" */
pg_sys::include_from_build_dir!("src/include/nodes/readfuncs.funcs.rs");

/*
 * Support functions for nodes with custom_read_write attribute or
 * special_read_write attribute
 */

unsafe fn _readConst() -> *mut Const {
    READ_LOCALS!(local_node, token, length, Const, T_Const);

    READ_OID_FIELD!(local_node, token, length, consttype);
    READ_INT_FIELD!(local_node, token, length, consttypmod);
    READ_OID_FIELD!(local_node, token, length, constcollid);
    READ_INT_FIELD!(local_node, token, length, constlen);
    READ_BOOL_FIELD!(local_node, token, length, constbyval);
    READ_BOOL_FIELD!(local_node, token, length, constisnull);
    READ_LOCATION_FIELD!(local_node, token, length, location);

    token = pg_strtok(&raw mut length); /* skip :constvalue */
    if (*local_node).constisnull {
        token = pg_strtok(&raw mut length); /* skip "<>" */
    } else {
        (*local_node).constvalue = readDatum((*local_node).constbyval);
    }

    READ_DONE!(local_node);
}

unsafe fn _readBoolExpr() -> *mut BoolExpr {
    pg_func!(_readBoolExpr);
    READ_LOCALS!(local_node, token, length, BoolExpr, T_BoolExpr);

    /* do-it-yourself enum representation */
    token = pg_strtok(&raw mut length); /* skip :boolop */
    token = pg_strtok(&raw mut length); /* get field value */
    if length == 3 && strncmp(token, c"and".as_ptr(), 3) == 0 {
        (*local_node).boolop = AND_EXPR;
    } else if length == 2 && strncmp(token, c"or".as_ptr(), 2) == 0 {
        (*local_node).boolop = OR_EXPR;
    } else if length == 3 && strncmp(token, c"not".as_ptr(), 3) == 0 {
        (*local_node).boolop = NOT_EXPR;
    } else {
        elog!(ERROR, "unrecognized boolop \"%.*s\"", length, token);
    }

    READ_NODE_FIELD!(local_node, token, length, args);
    READ_LOCATION_FIELD!(local_node, token, length, location);

    READ_DONE!(local_node);
}

unsafe fn _readA_Const() -> *mut A_Const {
    pg_func!(_readA_Const);
    READ_LOCALS!(local_node, token, length, A_Const, T_A_Const);

    /* We expect either NULL or :val here */
    token = pg_strtok(&raw mut length);
    if length == 4 && strncmp(token, c"NULL".as_ptr(), 4) == 0 {
        (*local_node).isnull = true;
    } else {
        let tmp: *mut ValUnion = nodeRead(null(), 0) as *mut ValUnion;

        /* To forestall valgrind complaints, copy only the valid data */
        match nodeTag(tmp) {
            T_Integer => {
                memcpy(
                    &raw mut (*local_node).val as *mut c_void,
                    tmp as *const c_void,
                    size_of::<Integer>(),
                );
            }
            T_Float => {
                memcpy(
                    &raw mut (*local_node).val as *mut c_void,
                    tmp as *const c_void,
                    size_of::<Float>(),
                );
            }
            T_Boolean => {
                memcpy(
                    &raw mut (*local_node).val as *mut c_void,
                    tmp as *const c_void,
                    size_of::<Boolean>(),
                );
            }
            T_String => {
                memcpy(
                    &raw mut (*local_node).val as *mut c_void,
                    tmp as *const c_void,
                    size_of::<String>(),
                );
            }
            T_BitString => {
                memcpy(
                    &raw mut (*local_node).val as *mut c_void,
                    tmp as *const c_void,
                    size_of::<BitString>(),
                );
            }
            _ => {
                elog!(ERROR, "unrecognized node type: %d", nodeTag(tmp) as c_int);
            }
        }
    }

    READ_LOCATION_FIELD!(local_node, token, length, location);

    READ_DONE!(local_node);
}

unsafe fn _readRangeTblEntry() -> *mut RangeTblEntry {
    pg_func!(_readRangeTblEntry);
    READ_LOCALS!(local_node, token, length, RangeTblEntry, T_RangeTblEntry);

    READ_NODE_FIELD!(local_node, token, length, alias);
    READ_NODE_FIELD!(local_node, token, length, eref);
    READ_ENUM_FIELD!(local_node, token, length, rtekind, RTEKind);

    match (*local_node).rtekind {
        RTE_RELATION => {
            READ_OID_FIELD!(local_node, token, length, relid);
            READ_BOOL_FIELD!(local_node, token, length, inh);
            READ_CHAR_FIELD!(local_node, token, length, relkind);
            READ_INT_FIELD!(local_node, token, length, rellockmode);
            READ_UINT_FIELD!(local_node, token, length, perminfoindex);
            READ_NODE_FIELD!(local_node, token, length, tablesample);
        }
        RTE_SUBQUERY => {
            READ_NODE_FIELD!(local_node, token, length, subquery);
            READ_BOOL_FIELD!(local_node, token, length, security_barrier);
            /* we re-use these RELATION fields, too: */
            READ_OID_FIELD!(local_node, token, length, relid);
            READ_BOOL_FIELD!(local_node, token, length, inh);
            READ_CHAR_FIELD!(local_node, token, length, relkind);
            READ_INT_FIELD!(local_node, token, length, rellockmode);
            READ_UINT_FIELD!(local_node, token, length, perminfoindex);
        }
        RTE_JOIN => {
            READ_ENUM_FIELD!(local_node, token, length, jointype, JoinType);
            READ_INT_FIELD!(local_node, token, length, joinmergedcols);
            READ_NODE_FIELD!(local_node, token, length, joinaliasvars);
            READ_NODE_FIELD!(local_node, token, length, joinleftcols);
            READ_NODE_FIELD!(local_node, token, length, joinrightcols);
            READ_NODE_FIELD!(local_node, token, length, join_using_alias);
        }
        RTE_FUNCTION => {
            READ_NODE_FIELD!(local_node, token, length, functions);
            READ_BOOL_FIELD!(local_node, token, length, funcordinality);
        }
        RTE_TABLEFUNC => {
            READ_NODE_FIELD!(local_node, token, length, tablefunc);
            /* The RTE must have a copy of the column type info, if any */
            if !(*local_node).tablefunc.is_null() {
                let tf: *mut TableFunc = (*local_node).tablefunc;

                (*local_node).coltypes = (*tf).coltypes;
                (*local_node).coltypmods = (*tf).coltypmods;
                (*local_node).colcollations = (*tf).colcollations;
            }
        }
        RTE_VALUES => {
            READ_NODE_FIELD!(local_node, token, length, values_lists);
            READ_NODE_FIELD!(local_node, token, length, coltypes);
            READ_NODE_FIELD!(local_node, token, length, coltypmods);
            READ_NODE_FIELD!(local_node, token, length, colcollations);
        }
        RTE_CTE => {
            READ_STRING_FIELD!(local_node, token, length, ctename);
            READ_UINT_FIELD!(local_node, token, length, ctelevelsup);
            READ_BOOL_FIELD!(local_node, token, length, self_reference);
            READ_NODE_FIELD!(local_node, token, length, coltypes);
            READ_NODE_FIELD!(local_node, token, length, coltypmods);
            READ_NODE_FIELD!(local_node, token, length, colcollations);
        }
        RTE_NAMEDTUPLESTORE => {
            READ_STRING_FIELD!(local_node, token, length, enrname);
            READ_FLOAT_FIELD!(local_node, token, length, enrtuples);
            READ_NODE_FIELD!(local_node, token, length, coltypes);
            READ_NODE_FIELD!(local_node, token, length, coltypmods);
            READ_NODE_FIELD!(local_node, token, length, colcollations);
            /* we re-use these RELATION fields, too: */
            READ_OID_FIELD!(local_node, token, length, relid);
        }
        RTE_RESULT => { /* no extra fields */ }
        RTE_GROUP => {
            READ_NODE_FIELD!(local_node, token, length, groupexprs);
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized RTE kind: %d",
                (*local_node).rtekind as c_int
            );
        }
    }

    READ_BOOL_FIELD!(local_node, token, length, lateral);
    READ_BOOL_FIELD!(local_node, token, length, inFromCl);
    READ_NODE_FIELD!(local_node, token, length, securityQuals);

    READ_DONE!(local_node);
}

unsafe fn _readA_Expr() -> *mut A_Expr {
    pg_func!(_readA_Expr);
    READ_LOCALS!(local_node, token, length, A_Expr, T_A_Expr);

    token = pg_strtok(&raw mut length);

    if length == 3 && strncmp(token, c"ANY".as_ptr(), 3) == 0 {
        (*local_node).kind = AEXPR_OP_ANY;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 3 && strncmp(token, c"ALL".as_ptr(), 3) == 0 {
        (*local_node).kind = AEXPR_OP_ALL;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 8 && strncmp(token, c"DISTINCT".as_ptr(), 8) == 0 {
        (*local_node).kind = AEXPR_DISTINCT;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 12 && strncmp(token, c"NOT_DISTINCT".as_ptr(), 12) == 0 {
        (*local_node).kind = AEXPR_NOT_DISTINCT;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 6 && strncmp(token, c"NULLIF".as_ptr(), 6) == 0 {
        (*local_node).kind = AEXPR_NULLIF;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 2 && strncmp(token, c"IN".as_ptr(), 2) == 0 {
        (*local_node).kind = AEXPR_IN;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 4 && strncmp(token, c"LIKE".as_ptr(), 4) == 0 {
        (*local_node).kind = AEXPR_LIKE;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 5 && strncmp(token, c"ILIKE".as_ptr(), 5) == 0 {
        (*local_node).kind = AEXPR_ILIKE;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 7 && strncmp(token, c"SIMILAR".as_ptr(), 7) == 0 {
        (*local_node).kind = AEXPR_SIMILAR;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 7 && strncmp(token, c"BETWEEN".as_ptr(), 7) == 0 {
        (*local_node).kind = AEXPR_BETWEEN;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 11 && strncmp(token, c"NOT_BETWEEN".as_ptr(), 11) == 0 {
        (*local_node).kind = AEXPR_NOT_BETWEEN;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 11 && strncmp(token, c"BETWEEN_SYM".as_ptr(), 11) == 0 {
        (*local_node).kind = AEXPR_BETWEEN_SYM;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 15 && strncmp(token, c"NOT_BETWEEN_SYM".as_ptr(), 15) == 0 {
        (*local_node).kind = AEXPR_NOT_BETWEEN_SYM;
        READ_NODE_FIELD!(local_node, token, length, name);
    } else if length == 5 && strncmp(token, c":name".as_ptr(), 5) == 0 {
        (*local_node).kind = AEXPR_OP;
        (*local_node).name = nodeRead(null(), 0) as *mut List;
    } else {
        elog!(ERROR, "unrecognized A_Expr kind: \"%.*s\"", length, token);
    }

    READ_NODE_FIELD!(local_node, token, length, lexpr);
    READ_NODE_FIELD!(local_node, token, length, rexpr);
    READ_LOCATION_FIELD!(local_node, token, length, rexpr_list_start);
    READ_LOCATION_FIELD!(local_node, token, length, rexpr_list_end);
    READ_LOCATION_FIELD!(local_node, token, length, location);

    READ_DONE!(local_node);
}

unsafe fn _readExtensibleNode() -> *mut ExtensibleNode {
    pg_func!(_readExtensibleNode);
    let methods: *const ExtensibleNodeMethods;
    let local_node: *mut ExtensibleNode;
    let extnodename: *const c_char;

    READ_TEMP_LOCALS!(token, length);

    token = pg_strtok(&raw mut length); /* skip :extnodename */
    token = pg_strtok(&raw mut length); /* get extnodename */

    extnodename = nullable_string(token, length);
    if extnodename.is_null() {
        elog!(ERROR, "extnodename has to be supplied");
    }
    methods = GetExtensibleNodeMethods(extnodename, false);

    local_node = newNode((*methods).node_size, T_ExtensibleNode) as *mut ExtensibleNode;
    (*local_node).extnodename = extnodename;

    /* deserialize the private fields */
    (*methods).nodeRead.unwrap_unchecked()(local_node);

    READ_DONE!(local_node);
}

/*
 * #define MATCH(tokname, namelen) \
 *	(length == namelen && memcmp(token, tokname, namelen) == 0)
 *
 * (The C defines it in parseNodeString(), before the #include of
 * readfuncs.switch.c.)
 */
macro_rules! MATCH {
    ($token:ident, $length:ident, $tokname:literal, $namelen:literal) => {
        ($length == $namelen
            && memcmp(
                $token as *const c_void,
                concat!($tokname, "\0").as_ptr() as *const c_void,
                $namelen as usize,
            ) == 0)
    };
}

/* #include "readfuncs.switch.c": the macro readfuncs_switch!, used below */
pg_sys::include_from_build_dir!("src/include/nodes/readfuncs.switch.rs");

/*
 * parseNodeString
 *
 * Given a character string representing a node tree, parseNodeString creates
 * the internal node structure.
 *
 * The string to be read must already have been loaded into pg_strtok().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parseNodeString() -> *mut Node {
    pg_func!(parseNodeString);
    READ_TEMP_LOCALS!(token, length);

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    token = pg_strtok(&raw mut length);

    readfuncs_switch!(token, length);

    elog!(ERROR, "badly formatted node string \"%.32s\"...", token);
    /* return NULL;				keep compiler quiet */
}

/*
 * readDatum
 *
 * Given a string representation of a constant, recreate the appropriate
 * Datum.  The string representation embeds length info, but not byValue,
 * so we must be told that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn readDatum(typbyval: bool) -> Datum {
    pg_func!(readDatum);
    let length: Size;
    /* uninitialized in the C; pg_strtok() sets it */
    let mut tokenLength: c_int = 0;
    let mut token: *const c_char;
    let mut res: Datum;
    let s: *mut c_char;

    /*
     * read the actual length of the value
     */
    token = pg_strtok(&raw mut tokenLength);
    length = atoui(token) as Size;

    token = pg_strtok(&raw mut tokenLength); /* read the '[' */
    if token.is_null() || *token != b'[' as c_char {
        elog!(
            ERROR,
            "expected \"[\" to start datum, but got \"%s\"; length = %zu",
            if !token.is_null() {
                token
            } else {
                c"[NULL]".as_ptr()
            },
            length
        );
    }

    if typbyval {
        if length > size_of::<Datum>() as Size {
            elog!(ERROR, "byval datum but length = %zu", length);
        }
        res = 0 as Datum;
        s = (&raw mut res) as *mut c_char;
        let mut i: Size = 0;
        while i < size_of::<Datum>() as Size {
            token = pg_strtok(&raw mut tokenLength);
            *s.add(i) = atoi(token) as c_char;
            i += 1;
        }
    } else if length == 0 {
        /* else if (length <= 0): length is a Size */
        res = 0 as Datum;
    } else {
        s = palloc(length) as *mut c_char;
        let mut i: Size = 0;
        while i < length {
            token = pg_strtok(&raw mut tokenLength);
            *s.add(i) = atoi(token) as c_char;
            i += 1;
        }
        res = PointerGetDatum(s as *const c_void);
    }

    token = pg_strtok(&raw mut tokenLength); /* read the ']' */
    if token.is_null() || *token != b']' as c_char {
        elog!(
            ERROR,
            "expected \"]\" to end datum, but got \"%s\"; length = %zu",
            if !token.is_null() {
                token
            } else {
                c"[NULL]".as_ptr()
            },
            length
        );
    }

    res
}

/*
 * common implementation for scalar-array-reading functions
 *
 * The data format is either "<>" for a NULL pointer (in which case numCols
 * is ignored) or "(item item item)" where the number of items must equal
 * numCols.  The convfunc must be okay with stopping at whitespace or a
 * right parenthesis, since pg_strtok won't null-terminate the token.
 */
macro_rules! READ_SCALAR_ARRAY {
    ($fnname:ident, $datatype:ty, $convfunc:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $fnname(numCols: c_int) -> *mut $datatype {
            pg_func!($fnname);
            let vals: *mut $datatype;
            READ_TEMP_LOCALS!(token, length);
            token = pg_strtok(&raw mut length);
            if token.is_null() {
                elog!(ERROR, "incomplete scalar array");
            }
            if length == 0 {
                return null_mut(); /* it was "<>", so return NULL pointer */
            }
            if length != 1 || *token != b'(' as c_char {
                elog!(ERROR, "unrecognized token: \"%.*s\"", length, token);
            }
            vals = palloc((numCols as Size).wrapping_mul(size_of::<$datatype>())) as *mut $datatype;
            let mut i: c_int = 0;
            while i < numCols {
                token = pg_strtok(&raw mut length);
                if token.is_null() || *token == b')' as c_char {
                    elog!(ERROR, "incomplete scalar array");
                }
                *vals.offset(i as isize) = $convfunc(token) as _;
                i += 1;
            }
            token = pg_strtok(&raw mut length);
            if token.is_null() || length != 1 || *token != b')' as c_char {
                elog!(ERROR, "incomplete scalar array");
            }
            vals
        }
    };
}

/*
 * Note: these functions are exported in nodes.h for possible use by
 * extensions, so don't mess too much with their names or API.
 */
READ_SCALAR_ARRAY!(readAttrNumberCols, int16, atoi);
READ_SCALAR_ARRAY!(readOidCols, Oid, atooid);
/* outfuncs.c has writeIndexCols, but we don't yet need that here */
/* READ_SCALAR_ARRAY(readIndexCols, Index, atoui) */
READ_SCALAR_ARRAY!(readIntCols, c_int, atoi);
READ_SCALAR_ARRAY!(readBoolCols, bool, strtobool);
