/*-------------------------------------------------------------------------
 *
 * amcmds.rs
 *	  Routines for SQL commands that manipulate access methods.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/amcmds.rs
 *
 * Ported from amcmds.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(CreateAccessMethod(_));
pg_check_decl!(get_index_am_oid(_, _));
pg_check_decl!(get_table_am_oid(_, _));
pg_check_decl!(get_am_oid(_, _));
pg_check_decl!(get_am_name(_));

/*
 * CreateAccessMethod
 *		Registers a new access method.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateAccessMethod(stmt: *mut CreateAmStmt) -> ObjectAddress {
    pg_func!(CreateAccessMethod);

    let rel: Relation;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut amoid: Oid;
    let amhandler: Oid;
    let nulls: [bool; Natts_pg_am as usize];
    let mut values: [Datum; Natts_pg_am as usize];
    let tup: HeapTuple;

    rel = table_open(AccessMethodRelationId as Oid, RowExclusiveLock);

    /* Must be superuser */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to create access method \"%s\"",
                (*stmt).amname
            ),
            errhint!("Must be superuser to create an access method.")
        );
    }

    /* Check if name is used */
    amoid = GetSysCacheOid1(
        AMNAME,
        Anum_pg_am_oid as AttrNumber,
        CStringGetDatum((*stmt).amname),
    );
    if OidIsValid(amoid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("access method \"%s\" already exists", (*stmt).amname)
        );
    }

    /*
     * Get the handler function oid, verifying the AM type while at it.
     */
    amhandler = lookup_am_handler_func((*stmt).handler_name, (*stmt).amtype);

    /*
     * Insert tuple into pg_am.
     */
    /* memset(values, 0, ...), memset(nulls, false, ...) */
    values = [0; Natts_pg_am as usize];
    nulls = [false; Natts_pg_am as usize];

    amoid = GetNewOidWithIndex(rel, AmOidIndexId as Oid, Anum_pg_am_oid as AttrNumber);
    values[(Anum_pg_am_oid - 1) as usize] = ObjectIdGetDatum(amoid);
    values[(Anum_pg_am_amname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).amname));
    values[(Anum_pg_am_amhandler - 1) as usize] = ObjectIdGetDatum(amhandler);
    values[(Anum_pg_am_amtype - 1) as usize] = CharGetDatum((*stmt).amtype);

    tup = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tup);
    heap_freetuple(tup);

    myself.classId = AccessMethodRelationId as Oid;
    myself.objectId = amoid;
    myself.objectSubId = 0;

    /* Record dependency on handler function */
    referenced.classId = ProcedureRelationId as Oid;
    referenced.objectId = amhandler;
    referenced.objectSubId = 0;

    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    recordDependencyOnCurrentExtension(&raw const myself, false);

    InvokeObjectPostCreateHook(AccessMethodRelationId as Oid, amoid, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * get_am_type_oid
 *		Worker for various get_am_*_oid variants
 *
 * If missing_ok is false, throw an error if access method not found.  If
 * true, just return InvalidOid.
 *
 * If amtype is not '\0', an error is raised if the AM found is not of the
 * given type.
 */
unsafe fn get_am_type_oid(amname: *const c_char, amtype: c_char, missing_ok: bool) -> Oid {
    pg_func!(get_am_type_oid);

    let tup: HeapTuple;
    let mut oid: Oid = InvalidOid;

    tup = SearchSysCache1(AMNAME, CStringGetDatum(amname));
    if HeapTupleIsValid(tup) {
        let amform: Form_pg_am = GETSTRUCT(tup) as Form_pg_am;

        if amtype != b'\0' as c_char && (*amform).amtype != amtype {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "access method \"%s\" is not of type %s",
                    NameStr(&raw mut (*amform).amname),
                    get_am_type_string(amtype)
                )
            );
        }

        oid = (*amform).oid;
        ReleaseSysCache(tup);
    }

    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("access method \"%s\" does not exist", amname)
        );
    }
    oid
}

/*
 * get_index_am_oid - given an access method name, look up its OID
 *		and verify it corresponds to an index AM.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_am_oid(amname: *const c_char, missing_ok: bool) -> Oid {
    get_am_type_oid(amname, AMTYPE_INDEX as c_char, missing_ok)
}

/*
 * get_table_am_oid - given an access method name, look up its OID
 *		and verify it corresponds to a table AM.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_table_am_oid(amname: *const c_char, missing_ok: bool) -> Oid {
    get_am_type_oid(amname, AMTYPE_TABLE as c_char, missing_ok)
}

/*
 * get_am_oid - given an access method name, look up its OID.
 *		The type is not checked.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_am_oid(amname: *const c_char, missing_ok: bool) -> Oid {
    get_am_type_oid(amname, b'\0' as c_char, missing_ok)
}

/*
 * get_am_name - given an access method OID, look up its name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_am_name(amOid: Oid) -> *mut c_char {
    let tup: HeapTuple;
    let mut result: *mut c_char = null_mut();

    tup = SearchSysCache1(AMOID, ObjectIdGetDatum(amOid));
    if HeapTupleIsValid(tup) {
        let amform: Form_pg_am = GETSTRUCT(tup) as Form_pg_am;

        result = pstrdup(NameStr(&raw mut (*amform).amname));
        ReleaseSysCache(tup);
    }
    result
}

/*
 * Convert single-character access method type into string for error reporting.
 */
unsafe fn get_am_type_string(amtype: c_char) -> *const c_char {
    pg_func!(get_am_type_string);

    /* AMTYPE_INDEX and AMTYPE_TABLE are char constants */
    match amtype {
        c if c == AMTYPE_INDEX as c_char => c"INDEX".as_ptr(),
        c if c == AMTYPE_TABLE as c_char => c"TABLE".as_ptr(),
        _ => {
            /* shouldn't happen */
            /* the char is promoted to int for %c */
            elog!(ERROR, "invalid access method type '%c'", amtype as c_int);
            /* return NULL; keep compiler quiet: elog!(ERROR) has type ! */
        }
    }
}

/*
 * Convert a handler function name to an Oid.  If the return type of the
 * function doesn't match the given AM type, an error is raised.
 *
 * This function either return valid function Oid or throw an error.
 */
unsafe fn lookup_am_handler_func(handler_name: *mut List, amtype: c_char) -> Oid {
    pg_func!(lookup_am_handler_func);

    let handlerOid: Oid;
    let funcargtypes: [Oid; 1] = [INTERNALOID as Oid];
    #[allow(unused_assignments)]
    let mut expectedType: Oid = InvalidOid;

    if handler_name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("handler function is not specified")
        );
    }

    /* handlers have one argument of type internal */
    handlerOid = LookupFuncName(handler_name, 1, funcargtypes.as_ptr(), false);

    /* check that handler has the correct return type */
    /* AMTYPE_INDEX and AMTYPE_TABLE are char constants */
    match amtype {
        c if c == AMTYPE_INDEX as c_char => {
            expectedType = INDEX_AM_HANDLEROID as Oid;
        }
        c if c == AMTYPE_TABLE as c_char => {
            expectedType = TABLE_AM_HANDLEROID as Oid;
        }
        _ => {
            /* the char is promoted to int for %c */
            elog!(
                ERROR,
                "unrecognized access method type \"%c\"",
                amtype as c_int
            );
        }
    }

    if get_func_rettype(handlerOid) != expectedType {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "function %s must return type %s",
                get_func_name(handlerOid),
                format_type_extended(expectedType, -1, 0)
            )
        );
    }

    handlerOid
}
