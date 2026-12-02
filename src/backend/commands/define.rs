/*-------------------------------------------------------------------------
 *
 * define.rs
 *	  Support routines for various kinds of object creation.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/define.rs
 *
 * DESCRIPTION
 *	  Support routines for dealing with DefElem nodes.
 *
 * Ported from define.c.
 *
 * The C's unreachable "return ...; keep compiler quiet" after a switch whose
 * every branch returns or raises an error has no counterpart:
 * ereport!(ERROR, ...) and elog!(ERROR, ...) have type `!`.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_int};

use pg_sys::*;

pg_check_decl!(defGetString(_));
pg_check_decl!(defGetNumeric(_));
pg_check_decl!(defGetBoolean(_));
pg_check_decl!(defGetInt32(_));
pg_check_decl!(defGetInt64(_));
pg_check_decl!(defGetObjectId(_));
pg_check_decl!(defGetQualifiedName(_));
pg_check_decl!(defGetTypeName(_));
pg_check_decl!(defGetTypeLength(_));
pg_check_decl!(defGetStringList(_));
pg_check_decl!(errorConflictingDefElem(_, _));

/*
 * Extract a string value (otherwise uninterpreted) from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetString(def: *mut DefElem) -> *mut c_char {
    pg_func!(defGetString);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a parameter", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_Integer => psprintf!("%d", intVal((*def).arg)),
        T_Float => (*castNode::<Float, Node>(T_Float, (*def).arg)).fval,
        /* a string literal returned as a char * */
        T_Boolean => {
            if boolVal((*def).arg) {
                c"true".as_ptr() as *mut c_char
            } else {
                c"false".as_ptr() as *mut c_char
            }
        }
        T_String => strVal((*def).arg),
        T_TypeName => TypeNameToString((*def).arg as *mut TypeName),
        T_List => NameListToString((*def).arg as *mut List),
        T_A_Star => pstrdup(c"*".as_ptr()),
        _ => elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag((*def).arg) as c_int
        ),
    }
}

/*
 * Extract a numeric value (actually double) from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetNumeric(def: *mut DefElem) -> c_double {
    pg_func!(defGetNumeric);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_Integer => intVal((*def).arg) as c_double,
        T_Float => floatVal((*def).arg),
        _ => ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        ),
    }
}

/*
 * Extract a boolean value from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetBoolean(def: *mut DefElem) -> bool {
    pg_func!(defGetBoolean);

    /*
     * If no parameter value given, assume "true" is meant.
     */
    if (*def).arg.is_null() {
        return true;
    }

    /*
     * Allow 0, 1, "true", "false", "on", "off"
     */
    match nodeTag((*def).arg) {
        T_Integer => match intVal((*def).arg) {
            0 => return false,
            1 => return true,
            _ => { /* otherwise, error out below */ }
        },
        _ => {
            let sval: *mut c_char = defGetString(def);

            /*
             * The set of strings accepted here should match up with the
             * grammar's opt_boolean_or_string production.
             */
            if pg_strcasecmp(sval, c"true".as_ptr()) == 0 {
                return true;
            }
            if pg_strcasecmp(sval, c"false".as_ptr()) == 0 {
                return false;
            }
            if pg_strcasecmp(sval, c"on".as_ptr()) == 0 {
                return true;
            }
            if pg_strcasecmp(sval, c"off".as_ptr()) == 0 {
                return false;
            }
        }
    }
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("%s requires a Boolean value", (*def).defname)
    );
}

/*
 * Extract an int32 value from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetInt32(def: *mut DefElem) -> int32 {
    pg_func!(defGetInt32);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires an integer value", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_Integer => intVal((*def).arg) as int32,
        _ => ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires an integer value", (*def).defname)
        ),
    }
}

/*
 * Extract an int64 value from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetInt64(def: *mut DefElem) -> int64 {
    pg_func!(defGetInt64);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_Integer => intVal((*def).arg) as int64,
        T_Float => {
            /*
             * Values too large for int4 will be represented as Float
             * constants by the lexer.  Accept these if they are valid int8
             * strings.
             */
            DatumGetInt64(DirectFunctionCall1(
                int8in,
                CStringGetDatum((*castNode::<Float, Node>(T_Float, (*def).arg)).fval),
            ))
        }
        _ => ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        ),
    }
}

/*
 * Extract an OID value from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetObjectId(def: *mut DefElem) -> Oid {
    pg_func!(defGetObjectId);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_Integer => intVal((*def).arg) as Oid,
        T_Float => {
            /*
             * Values too large for int4 will be represented as Float
             * constants by the lexer.  Accept these if they are valid OID
             * strings.
             */
            DatumGetObjectId(DirectFunctionCall1(
                oidin,
                CStringGetDatum((*castNode::<Float, Node>(T_Float, (*def).arg)).fval),
            ))
        }
        _ => ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        ),
    }
}

/*
 * Extract a possibly-qualified name (as a List of Strings) from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetQualifiedName(def: *mut DefElem) -> *mut List {
    pg_func!(defGetQualifiedName);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a parameter", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_TypeName => (*((*def).arg as *mut TypeName)).names,
        T_List => (*def).arg as *mut List,
        T_String => {
            /* Allow quoted name for backwards compatibility */
            list_make1((*def).arg)
        }
        _ => ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("argument of %s must be a name", (*def).defname)
        ),
    }
}

/*
 * Extract a TypeName from a DefElem.
 *
 * Note: we do not accept a List arg here, because the parser will only
 * return a bare List when the name looks like an operator name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetTypeName(def: *mut DefElem) -> *mut TypeName {
    pg_func!(defGetTypeName);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a parameter", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_TypeName => (*def).arg as *mut TypeName,
        T_String => {
            /* Allow quoted typename for backwards compatibility */
            makeTypeNameFromNameList(list_make1((*def).arg))
        }
        _ => ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("argument of %s must be a type name", (*def).defname)
        ),
    }
}

/*
 * Extract a type length indicator (either absolute bytes, or
 * -1 for "variable") from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetTypeLength(def: *mut DefElem) -> c_int {
    pg_func!(defGetTypeLength);

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a parameter", (*def).defname)
        );
    }
    match nodeTag((*def).arg) {
        T_Integer => return intVal((*def).arg),
        T_Float => {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("%s requires an integer value", (*def).defname)
            );
        }
        T_String => {
            if pg_strcasecmp(strVal((*def).arg), c"variable".as_ptr()) == 0 {
                return -1; /* variable length */
            }
        }
        T_TypeName => {
            /* cope if grammar chooses to believe "variable" is a typename */
            if pg_strcasecmp(
                TypeNameToString((*def).arg as *mut TypeName),
                c"variable".as_ptr(),
            ) == 0
            {
                return -1; /* variable length */
            }
        }
        T_List => { /* must be an operator name */ }
        _ => elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag((*def).arg) as c_int
        ),
    }
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!(
            "invalid argument for %s: \"%s\"",
            (*def).defname,
            defGetString(def)
        )
    );
}

/*
 * Extract a list of string values (otherwise uninterpreted) from a DefElem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn defGetStringList(def: *mut DefElem) -> *mut List {
    pg_func!(defGetStringList);

    let mut cell: *mut ListCell;

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a parameter", (*def).defname)
        );
    }
    if !IsA((*def).arg, T_List) {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag((*def).arg) as c_int
        );
    }

    foreach!(cell, (*def).arg as *mut List, {
        let str: *mut Node = *lfirst(cell) as *mut Node;

        if !IsA(str, T_String) {
            elog!(
                ERROR,
                "unexpected node type in name list: %d",
                nodeTag(str) as c_int
            );
        }
    });

    (*def).arg as *mut List
}

/*
 * Raise an error about a conflicting DefElem.
 */
/*
 * pg_noreturn in the header; the bindings declare it returning void, so the
 * port does too (HANDOFF.md, open items).  The body never returns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errorConflictingDefElem(defel: *mut DefElem, pstate: *mut ParseState) {
    pg_func!(errorConflictingDefElem);

    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("conflicting or redundant options"),
        parser_errposition(pstate, (*defel).location)
    );
}
