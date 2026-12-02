/*-------------------------------------------------------------------------
 *
 * tsearchcmds.rs
 *
 *	  Routines for tsearch manipulation commands
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/tsearchcmds.rs
 *
 * Ported from tsearchcmds.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{errno, isspace, memset, strchr, strcmp, strtod};
use pg_sys::*;

pg_check_decl!(DefineTSParser(_, _));
pg_check_decl!(DefineTSDictionary(_, _));
pg_check_decl!(AlterTSDictionary(_));
pg_check_decl!(DefineTSTemplate(_, _));
pg_check_decl!(DefineTSConfiguration(_, _, _));
pg_check_decl!(RemoveTSConfigurationById(_));
pg_check_decl!(AlterTSConfiguration(_));
pg_check_decl!(serialize_deflist(_));
pg_check_decl!(deserialize_deflist(_));

/* Single entry of List returned by getTokenTypes() */
#[repr(C)]
struct TSTokenTypeItem {
    num: c_int,        /* token type number */
    name: *mut c_char, /* token type name */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<TSTokenTypeItem>() == 16);
const _: () = assert!(offset_of!(TSTokenTypeItem, num) == 0);
const _: () = assert!(offset_of!(TSTokenTypeItem, name) == 8);

/* uninitialized in the C */
const ZERO_ADDRESS: ObjectAddress = ObjectAddress {
    classId: 0,
    objectId: 0,
    objectSubId: 0,
};

/* --------------------- TS Parser commands ------------------------ */

/*
 * lookup a parser support function and return its OID (as a Datum)
 *
 * attnum is the pg_ts_parser column the function will go into
 */
unsafe fn get_ts_parser_func(defel: *mut DefElem, attnum: c_int) -> Datum {
    pg_func!(get_ts_parser_func);

    let funcName: *mut List = defGetQualifiedName(defel);
    let mut typeId: [Oid; 3] = [0; 3]; /* uninitialized in the C */
    let mut retTypeId: Oid;
    let nargs: c_int;
    let procOid: Oid;

    retTypeId = INTERNALOID as Oid; /* correct for most */
    typeId[0] = INTERNALOID as Oid;
    match attnum {
        Anum_pg_ts_parser_prsstart => {
            nargs = 2;
            typeId[1] = INT4OID as Oid;
        }
        Anum_pg_ts_parser_prstoken => {
            nargs = 3;
            typeId[1] = INTERNALOID as Oid;
            typeId[2] = INTERNALOID as Oid;
        }
        Anum_pg_ts_parser_prsend => {
            nargs = 1;
            retTypeId = VOIDOID as Oid;
        }
        Anum_pg_ts_parser_prsheadline => {
            nargs = 3;
            typeId[1] = INTERNALOID as Oid;
            typeId[2] = TSQUERYOID as Oid;
        }
        Anum_pg_ts_parser_prslextype => {
            nargs = 1;

            /*
             * Note: because the lextype method returns type internal, it must
             * have an internal-type argument for security reasons.  The
             * argument is not actually used, but is just passed as a zero.
             */
        }
        _ => {
            /* should not be here */
            elog!(
                ERROR,
                "unrecognized attribute for text search parser: %d",
                attnum
            );
            /* nargs = 0;	keep compiler quiet */
        }
    }

    procOid = LookupFuncName(funcName, nargs, typeId.as_ptr(), false);
    if get_func_rettype(procOid) != retTypeId {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "function %s should return type %s",
                func_signature_string(funcName, nargs, NIL, typeId.as_ptr()),
                format_type_be(retTypeId)
            )
        );
    }

    ObjectIdGetDatum(procOid)
}

/*
 * make pg_depend entries for a new pg_ts_parser entry
 *
 * Return value is the address of said new entry.
 */
unsafe fn makeParserDependencies(tuple: HeapTuple) -> ObjectAddress {
    let prs: Form_pg_ts_parser = GETSTRUCT(tuple) as Form_pg_ts_parser;
    let mut myself: ObjectAddress = ZERO_ADDRESS;
    let mut referenced: ObjectAddress = ZERO_ADDRESS;
    let addrs: *mut ObjectAddresses;

    ObjectAddressSet(&raw mut myself, TSParserRelationId as Oid, (*prs).oid);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    addrs = new_object_addresses();

    /* dependency on namespace */
    ObjectAddressSet(
        &raw mut referenced,
        NamespaceRelationId as Oid,
        (*prs).prsnamespace,
    );
    add_exact_object_address(&raw const referenced, addrs);

    /* dependencies on functions */
    ObjectAddressSet(
        &raw mut referenced,
        ProcedureRelationId as Oid,
        (*prs).prsstart,
    );
    add_exact_object_address(&raw const referenced, addrs);

    referenced.objectId = (*prs).prstoken;
    add_exact_object_address(&raw const referenced, addrs);

    referenced.objectId = (*prs).prsend;
    add_exact_object_address(&raw const referenced, addrs);

    referenced.objectId = (*prs).prslextype;
    add_exact_object_address(&raw const referenced, addrs);

    if OidIsValid((*prs).prsheadline) {
        referenced.objectId = (*prs).prsheadline;
        add_exact_object_address(&raw const referenced, addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    myself
}

/*
 * CREATE TEXT SEARCH PARSER
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineTSParser(names: *mut List, parameters: *mut List) -> ObjectAddress {
    pg_func!(DefineTSParser);

    let mut prsname: *mut c_char = null_mut();
    let mut pl: *mut ListCell;
    let prsRel: Relation;
    let tup: HeapTuple;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_ts_parser as usize] = [0; Natts_pg_ts_parser as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_ts_parser as usize] = [false; Natts_pg_ts_parser as usize];
    let mut pname = MaybeUninit::<NameData>::uninit();
    let prsOid: Oid;
    let namespaceoid: Oid;
    let address: ObjectAddress;

    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to create text search parsers")
        );
    }

    prsRel = table_open(TSParserRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Convert list of names to a name and namespace */
    namespaceoid = QualifiedNameGetCreationNamespace(names, &raw mut prsname);

    /* initialize tuple fields with name/namespace */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );

    prsOid = GetNewOidWithIndex(
        prsRel,
        TSParserOidIndexId as Oid,
        Anum_pg_ts_parser_oid as AttrNumber,
    );
    values[(Anum_pg_ts_parser_oid - 1) as usize] = ObjectIdGetDatum(prsOid);
    namestrcpy(pname.as_mut_ptr(), prsname);
    values[(Anum_pg_ts_parser_prsname - 1) as usize] = NameGetDatum(pname.as_ptr());
    values[(Anum_pg_ts_parser_prsnamespace - 1) as usize] = ObjectIdGetDatum(namespaceoid);

    /*
     * loop over the definition list and extract the information we need.
     */
    foreach!(pl, parameters, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;

        if strcmp((*defel).defname, c"start".as_ptr()) == 0 {
            values[(Anum_pg_ts_parser_prsstart - 1) as usize] =
                get_ts_parser_func(defel, Anum_pg_ts_parser_prsstart);
        } else if strcmp((*defel).defname, c"gettoken".as_ptr()) == 0 {
            values[(Anum_pg_ts_parser_prstoken - 1) as usize] =
                get_ts_parser_func(defel, Anum_pg_ts_parser_prstoken);
        } else if strcmp((*defel).defname, c"end".as_ptr()) == 0 {
            values[(Anum_pg_ts_parser_prsend - 1) as usize] =
                get_ts_parser_func(defel, Anum_pg_ts_parser_prsend);
        } else if strcmp((*defel).defname, c"headline".as_ptr()) == 0 {
            values[(Anum_pg_ts_parser_prsheadline - 1) as usize] =
                get_ts_parser_func(defel, Anum_pg_ts_parser_prsheadline);
        } else if strcmp((*defel).defname, c"lextypes".as_ptr()) == 0 {
            values[(Anum_pg_ts_parser_prslextype - 1) as usize] =
                get_ts_parser_func(defel, Anum_pg_ts_parser_prslextype);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "text search parser parameter \"%s\" not recognized",
                    (*defel).defname
                )
            );
        }
    });

    /*
     * Validation
     */
    if !OidIsValid(DatumGetObjectId(
        values[(Anum_pg_ts_parser_prsstart - 1) as usize],
    )) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search parser start method is required")
        );
    }

    if !OidIsValid(DatumGetObjectId(
        values[(Anum_pg_ts_parser_prstoken - 1) as usize],
    )) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search parser gettoken method is required")
        );
    }

    if !OidIsValid(DatumGetObjectId(
        values[(Anum_pg_ts_parser_prsend - 1) as usize],
    )) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search parser end method is required")
        );
    }

    if !OidIsValid(DatumGetObjectId(
        values[(Anum_pg_ts_parser_prslextype - 1) as usize],
    )) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search parser lextypes method is required")
        );
    }

    /*
     * Looks good, insert
     */
    tup = heap_form_tuple((*prsRel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(prsRel, tup);

    address = makeParserDependencies(tup);

    /* Post creation hook for new text search parser */
    InvokeObjectPostCreateHook(TSParserRelationId as Oid, prsOid, 0);

    heap_freetuple(tup);

    table_close(prsRel, RowExclusiveLock as LOCKMODE);

    address
}

/* ---------------------- TS Dictionary commands -----------------------*/

/*
 * make pg_depend entries for a new pg_ts_dict entry
 *
 * Return value is address of the new entry
 */
unsafe fn makeDictionaryDependencies(tuple: HeapTuple) -> ObjectAddress {
    let dict: Form_pg_ts_dict = GETSTRUCT(tuple) as Form_pg_ts_dict;
    let mut myself: ObjectAddress = ZERO_ADDRESS;
    let mut referenced: ObjectAddress = ZERO_ADDRESS;
    let addrs: *mut ObjectAddresses;

    ObjectAddressSet(&raw mut myself, TSDictionaryRelationId as Oid, (*dict).oid);

    /* dependency on owner */
    recordDependencyOnOwner(myself.classId, myself.objectId, (*dict).dictowner);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    addrs = new_object_addresses();

    /* dependency on namespace */
    ObjectAddressSet(
        &raw mut referenced,
        NamespaceRelationId as Oid,
        (*dict).dictnamespace,
    );
    add_exact_object_address(&raw const referenced, addrs);

    /* dependency on template */
    ObjectAddressSet(
        &raw mut referenced,
        TSTemplateRelationId as Oid,
        (*dict).dicttemplate,
    );
    add_exact_object_address(&raw const referenced, addrs);

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    myself
}

/*
 * verify that a template's init method accepts a proposed option list
 */
unsafe fn verify_dictoptions(tmplId: Oid, mut dictoptions: *mut List) {
    pg_func!(verify_dictoptions);

    let tup: HeapTuple;
    let tform: Form_pg_ts_template;
    let initmethod: Oid;

    /*
     * Suppress this test when running in a standalone backend.  This is a
     * hack to allow initdb to create prefab dictionaries that might not
     * actually be usable in template1's encoding (due to using external files
     * that can't be translated into template1's encoding).  We want to create
     * them anyway, since they might be usable later in other databases.
     */
    if !IsUnderPostmaster {
        return;
    }

    tup = SearchSysCache1(TSTEMPLATEOID, ObjectIdGetDatum(tmplId));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(
            ERROR,
            "cache lookup failed for text search template %u",
            tmplId
        );
    }
    tform = GETSTRUCT(tup) as Form_pg_ts_template;

    initmethod = (*tform).tmplinit;

    if !OidIsValid(initmethod) {
        /* If there is no init method, disallow any options */
        if !dictoptions.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "text search template \"%s\" does not accept options",
                    NameStr(&raw const (*tform).tmplname)
                )
            );
        }
    } else {
        /*
         * Copy the options just in case init method thinks it can scribble on
         * them ...
         */
        dictoptions = copyObject(dictoptions);

        /*
         * Call the init method and see if it complains.  We don't worry about
         * it leaking memory, since our command will soon be over anyway.
         */
        let _ = OidFunctionCall1(initmethod, PointerGetDatum(dictoptions));
    }

    ReleaseSysCache(tup);
}

/*
 * CREATE TEXT SEARCH DICTIONARY
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineTSDictionary(
    names: *mut List,
    parameters: *mut List,
) -> ObjectAddress {
    pg_func!(DefineTSDictionary);

    let mut pl: *mut ListCell;
    let dictRel: Relation;
    let tup: HeapTuple;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_ts_dict as usize] = [0; Natts_pg_ts_dict as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_ts_dict as usize] = [false; Natts_pg_ts_dict as usize];
    let mut dname = MaybeUninit::<NameData>::uninit();
    let mut templId: Oid = InvalidOid;
    let mut dictoptions: *mut List = NIL;
    let dictOid: Oid;
    let namespaceoid: Oid;
    let aclresult: AclResult;
    let mut dictname: *mut c_char = null_mut();
    let address: ObjectAddress;

    /* Convert list of names to a name and namespace */
    namespaceoid = QualifiedNameGetCreationNamespace(names, &raw mut dictname);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        namespaceoid,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceoid));
    }

    /*
     * loop over the definition list and extract the information we need.
     */
    foreach!(pl, parameters, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;

        if strcmp((*defel).defname, c"template".as_ptr()) == 0 {
            templId = get_ts_template_oid(defGetQualifiedName(defel), false);
        } else {
            /* Assume it's an option for the dictionary itself */
            dictoptions = lappend(dictoptions, defel as *mut c_void);
        }
    });

    /*
     * Validation
     */
    if !OidIsValid(templId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search template is required")
        );
    }

    verify_dictoptions(templId, dictoptions);

    dictRel = table_open(TSDictionaryRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Looks good, insert
     */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );

    dictOid = GetNewOidWithIndex(
        dictRel,
        TSDictionaryOidIndexId as Oid,
        Anum_pg_ts_dict_oid as AttrNumber,
    );
    values[(Anum_pg_ts_dict_oid - 1) as usize] = ObjectIdGetDatum(dictOid);
    namestrcpy(dname.as_mut_ptr(), dictname);
    values[(Anum_pg_ts_dict_dictname - 1) as usize] = NameGetDatum(dname.as_ptr());
    values[(Anum_pg_ts_dict_dictnamespace - 1) as usize] = ObjectIdGetDatum(namespaceoid);
    values[(Anum_pg_ts_dict_dictowner - 1) as usize] = ObjectIdGetDatum(GetUserId());
    values[(Anum_pg_ts_dict_dicttemplate - 1) as usize] = ObjectIdGetDatum(templId);
    if !dictoptions.is_null() {
        values[(Anum_pg_ts_dict_dictinitoption - 1) as usize] =
            PointerGetDatum(serialize_deflist(dictoptions));
    } else {
        nulls[(Anum_pg_ts_dict_dictinitoption - 1) as usize] = true;
    }

    tup = heap_form_tuple((*dictRel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(dictRel, tup);

    address = makeDictionaryDependencies(tup);

    /* Post creation hook for new text search dictionary */
    InvokeObjectPostCreateHook(TSDictionaryRelationId as Oid, dictOid, 0);

    heap_freetuple(tup);

    table_close(dictRel, RowExclusiveLock as LOCKMODE);

    address
}

/*
 * ALTER TEXT SEARCH DICTIONARY
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTSDictionary(stmt: *mut AlterTSDictionaryStmt) -> ObjectAddress {
    pg_func!(AlterTSDictionary);

    let tup: HeapTuple;
    let newtup: HeapTuple;
    let rel: Relation;
    let dictId: Oid;
    let mut pl: *mut ListCell;
    let mut dictoptions: *mut List;
    let opt: Datum;
    let mut isnull: bool = false;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_ts_dict as usize] = [0; Natts_pg_ts_dict as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_ts_dict as usize] = [false; Natts_pg_ts_dict as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_ts_dict as usize] = [false; Natts_pg_ts_dict as usize];
    let mut address: ObjectAddress = ZERO_ADDRESS;

    dictId = get_ts_dict_oid((*stmt).dictname, false);

    rel = table_open(TSDictionaryRelationId as Oid, RowExclusiveLock as LOCKMODE);

    tup = SearchSysCache1(TSDICTOID, ObjectIdGetDatum(dictId));

    if !HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "cache lookup failed for text search dictionary %u",
            dictId
        );
    }

    /* must be owner */
    if !object_ownercheck(TSDictionaryRelationId as Oid, dictId, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_TSDICTIONARY,
            NameListToString((*stmt).dictname),
        );
    }

    /* deserialize the existing set of options */
    opt = SysCacheGetAttr(
        TSDICTOID,
        tup,
        Anum_pg_ts_dict_dictinitoption as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        dictoptions = NIL;
    } else {
        dictoptions = deserialize_deflist(opt);
    }

    /*
     * Modify the options list as per specified changes
     */
    foreach!(pl, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;
        let mut cell: *mut ListCell;

        /*
         * Remove any matches ...
         */
        foreach!(cell, dictoptions, cell__state, {
            let oldel: *mut DefElem = *lfirst(cell) as *mut DefElem;

            if strcmp((*oldel).defname, (*defel).defname) == 0 {
                dictoptions = foreach_delete_current!(dictoptions, cell__state);
            }
        });

        /*
         * and add new value if it's got one
         */
        if !(*defel).arg.is_null() {
            dictoptions = lappend(dictoptions, defel as *mut c_void);
        }
    });

    /*
     * Validate
     */
    verify_dictoptions(
        (*(GETSTRUCT(tup) as Form_pg_ts_dict)).dicttemplate,
        dictoptions,
    );

    /*
     * Looks good, update
     */
    memset(
        repl_val.as_mut_ptr() as *mut c_void,
        0,
        size_of_val(&repl_val),
    );
    memset(
        repl_null.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&repl_null),
    );
    memset(
        repl_repl.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&repl_repl),
    );

    if !dictoptions.is_null() {
        repl_val[(Anum_pg_ts_dict_dictinitoption - 1) as usize] =
            PointerGetDatum(serialize_deflist(dictoptions));
    } else {
        repl_null[(Anum_pg_ts_dict_dictinitoption - 1) as usize] = true;
    }
    repl_repl[(Anum_pg_ts_dict_dictinitoption - 1) as usize] = true;

    newtup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(rel, &raw const (*newtup).t_self, newtup);

    InvokeObjectPostAlterHook(TSDictionaryRelationId as Oid, dictId, 0);

    ObjectAddressSet(&raw mut address, TSDictionaryRelationId as Oid, dictId);

    /*
     * NOTE: because we only support altering the options, not the template,
     * there is no need to update dependencies.  This might have to change if
     * the options ever reference inside-the-database objects.
     */

    heap_freetuple(newtup);
    ReleaseSysCache(tup);

    table_close(rel, RowExclusiveLock as LOCKMODE);

    address
}

/* ---------------------- TS Template commands -----------------------*/

/*
 * lookup a template support function and return its OID (as a Datum)
 *
 * attnum is the pg_ts_template column the function will go into
 */
unsafe fn get_ts_template_func(defel: *mut DefElem, attnum: c_int) -> Datum {
    pg_func!(get_ts_template_func);

    let funcName: *mut List = defGetQualifiedName(defel);
    let mut typeId: [Oid; 4] = [0; 4]; /* uninitialized in the C */
    let retTypeId: Oid;
    let nargs: c_int;
    let procOid: Oid;

    retTypeId = INTERNALOID as Oid;
    typeId[0] = INTERNALOID as Oid;
    typeId[1] = INTERNALOID as Oid;
    typeId[2] = INTERNALOID as Oid;
    typeId[3] = INTERNALOID as Oid;
    match attnum {
        Anum_pg_ts_template_tmplinit => {
            nargs = 1;
        }
        Anum_pg_ts_template_tmpllexize => {
            nargs = 4;
        }
        _ => {
            /* should not be here */
            elog!(
                ERROR,
                "unrecognized attribute for text search template: %d",
                attnum
            );
            /* nargs = 0;	keep compiler quiet */
        }
    }

    procOid = LookupFuncName(funcName, nargs, typeId.as_ptr(), false);
    if get_func_rettype(procOid) != retTypeId {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "function %s should return type %s",
                func_signature_string(funcName, nargs, NIL, typeId.as_ptr()),
                format_type_be(retTypeId)
            )
        );
    }

    ObjectIdGetDatum(procOid)
}

/*
 * make pg_depend entries for a new pg_ts_template entry
 */
unsafe fn makeTSTemplateDependencies(tuple: HeapTuple) -> ObjectAddress {
    let tmpl: Form_pg_ts_template = GETSTRUCT(tuple) as Form_pg_ts_template;
    let mut myself: ObjectAddress = ZERO_ADDRESS;
    let mut referenced: ObjectAddress = ZERO_ADDRESS;
    let addrs: *mut ObjectAddresses;

    ObjectAddressSet(&raw mut myself, TSTemplateRelationId as Oid, (*tmpl).oid);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    addrs = new_object_addresses();

    /* dependency on namespace */
    ObjectAddressSet(
        &raw mut referenced,
        NamespaceRelationId as Oid,
        (*tmpl).tmplnamespace,
    );
    add_exact_object_address(&raw const referenced, addrs);

    /* dependencies on functions */
    ObjectAddressSet(
        &raw mut referenced,
        ProcedureRelationId as Oid,
        (*tmpl).tmpllexize,
    );
    add_exact_object_address(&raw const referenced, addrs);

    if OidIsValid((*tmpl).tmplinit) {
        referenced.objectId = (*tmpl).tmplinit;
        add_exact_object_address(&raw const referenced, addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    myself
}

/*
 * CREATE TEXT SEARCH TEMPLATE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineTSTemplate(
    names: *mut List,
    parameters: *mut List,
) -> ObjectAddress {
    pg_func!(DefineTSTemplate);

    let mut pl: *mut ListCell;
    let tmplRel: Relation;
    let tup: HeapTuple;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_ts_template as usize] = [0; Natts_pg_ts_template as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_ts_template as usize] = [false; Natts_pg_ts_template as usize];
    let mut dname = MaybeUninit::<NameData>::uninit();
    let mut i: c_int;
    let tmplOid: Oid;
    let namespaceoid: Oid;
    let mut tmplname: *mut c_char = null_mut();
    let address: ObjectAddress;

    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to create text search templates")
        );
    }

    /* Convert list of names to a name and namespace */
    namespaceoid = QualifiedNameGetCreationNamespace(names, &raw mut tmplname);

    tmplRel = table_open(TSTemplateRelationId as Oid, RowExclusiveLock as LOCKMODE);

    i = 0;
    while i < Natts_pg_ts_template {
        nulls[i as usize] = false;
        values[i as usize] = ObjectIdGetDatum(InvalidOid);
        i += 1;
    }

    tmplOid = GetNewOidWithIndex(
        tmplRel,
        TSTemplateOidIndexId as Oid,
        Anum_pg_ts_dict_oid as AttrNumber,
    );
    values[(Anum_pg_ts_template_oid - 1) as usize] = ObjectIdGetDatum(tmplOid);
    namestrcpy(dname.as_mut_ptr(), tmplname);
    values[(Anum_pg_ts_template_tmplname - 1) as usize] = NameGetDatum(dname.as_ptr());
    values[(Anum_pg_ts_template_tmplnamespace - 1) as usize] = ObjectIdGetDatum(namespaceoid);

    /*
     * loop over the definition list and extract the information we need.
     */
    foreach!(pl, parameters, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;

        if strcmp((*defel).defname, c"init".as_ptr()) == 0 {
            values[(Anum_pg_ts_template_tmplinit - 1) as usize] =
                get_ts_template_func(defel, Anum_pg_ts_template_tmplinit);
            nulls[(Anum_pg_ts_template_tmplinit - 1) as usize] = false;
        } else if strcmp((*defel).defname, c"lexize".as_ptr()) == 0 {
            values[(Anum_pg_ts_template_tmpllexize - 1) as usize] =
                get_ts_template_func(defel, Anum_pg_ts_template_tmpllexize);
            nulls[(Anum_pg_ts_template_tmpllexize - 1) as usize] = false;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "text search template parameter \"%s\" not recognized",
                    (*defel).defname
                )
            );
        }
    });

    /*
     * Validation
     */
    if !OidIsValid(DatumGetObjectId(
        values[(Anum_pg_ts_template_tmpllexize - 1) as usize],
    )) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search template lexize method is required")
        );
    }

    /*
     * Looks good, insert
     */
    tup = heap_form_tuple((*tmplRel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(tmplRel, tup);

    address = makeTSTemplateDependencies(tup);

    /* Post creation hook for new text search template */
    InvokeObjectPostCreateHook(TSTemplateRelationId as Oid, tmplOid, 0);

    heap_freetuple(tup);

    table_close(tmplRel, RowExclusiveLock as LOCKMODE);

    address
}

/* ---------------------- TS Configuration commands -----------------------*/

/*
 * Finds syscache tuple of configuration.
 * Returns NULL if no such cfg.
 */
unsafe fn GetTSConfigTuple(names: *mut List) -> HeapTuple {
    pg_func!(GetTSConfigTuple);

    let tup: HeapTuple;
    let cfgId: Oid;

    cfgId = get_ts_config_oid(names, true);
    if !OidIsValid(cfgId) {
        return null_mut();
    }

    tup = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum(cfgId));

    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(
            ERROR,
            "cache lookup failed for text search configuration %u",
            cfgId
        );
    }

    tup
}

/*
 * make pg_depend entries for a new or updated pg_ts_config entry
 *
 * Pass opened pg_ts_config_map relation if there might be any config map
 * entries for the config.
 */
unsafe fn makeConfigurationDependencies(
    tuple: HeapTuple,
    removeOld: bool,
    mapRel: Relation,
) -> ObjectAddress {
    let cfg: Form_pg_ts_config = GETSTRUCT(tuple) as Form_pg_ts_config;
    let addrs: *mut ObjectAddresses;
    let mut myself: ObjectAddress = ZERO_ADDRESS;
    let mut referenced: ObjectAddress = ZERO_ADDRESS;

    myself.classId = TSConfigRelationId as Oid;
    myself.objectId = (*cfg).oid;
    myself.objectSubId = 0;

    /* for ALTER case, first flush old dependencies, except extension deps */
    if removeOld {
        deleteDependencyRecordsFor(myself.classId, myself.objectId, true);
        deleteSharedDependencyRecordsFor(myself.classId, myself.objectId, 0);
    }

    /*
     * We use an ObjectAddresses list to remove possible duplicate
     * dependencies from the config map info.  The pg_ts_config items
     * shouldn't be duplicates, but might as well fold them all into one call.
     */
    addrs = new_object_addresses();

    /* dependency on namespace */
    referenced.classId = NamespaceRelationId as Oid;
    referenced.objectId = (*cfg).cfgnamespace;
    referenced.objectSubId = 0;
    add_exact_object_address(&raw const referenced, addrs);

    /* dependency on owner */
    recordDependencyOnOwner(myself.classId, myself.objectId, (*cfg).cfgowner);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, removeOld);

    /* dependency on parser */
    referenced.classId = TSParserRelationId as Oid;
    referenced.objectId = (*cfg).cfgparser;
    referenced.objectSubId = 0;
    add_exact_object_address(&raw const referenced, addrs);

    /* dependencies on dictionaries listed in config map */
    if !mapRel.is_null() {
        let mut skey = MaybeUninit::<ScanKeyData>::uninit();
        let scan: SysScanDesc;
        let mut maptup: HeapTuple;

        /* CCI to ensure we can see effects of caller's changes */
        CommandCounterIncrement();

        ScanKeyInit(
            skey.as_mut_ptr(),
            Anum_pg_ts_config_map_mapcfg as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(myself.objectId),
        );

        scan = systable_beginscan(
            mapRel,
            TSConfigMapIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr(),
        );

        loop {
            maptup = systable_getnext(scan);
            if !HeapTupleIsValid(maptup) {
                break;
            }
            let cfgmap: Form_pg_ts_config_map = GETSTRUCT(maptup) as Form_pg_ts_config_map;

            referenced.classId = TSDictionaryRelationId as Oid;
            referenced.objectId = (*cfgmap).mapdict;
            referenced.objectSubId = 0;
            add_exact_object_address(&raw const referenced, addrs);
        }

        systable_endscan(scan);
    }

    /* Record 'em (this includes duplicate elimination) */
    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);

    free_object_addresses(addrs);

    myself
}

/*
 * CREATE TEXT SEARCH CONFIGURATION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineTSConfiguration(
    names: *mut List,
    parameters: *mut List,
    copied: *mut ObjectAddress,
) -> ObjectAddress {
    pg_func!(DefineTSConfiguration);

    let cfgRel: Relation;
    let mut mapRel: Relation = null_mut();
    let mut tup: HeapTuple;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_ts_config as usize] = [0; Natts_pg_ts_config as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_ts_config as usize] = [false; Natts_pg_ts_config as usize];
    let aclresult: AclResult;
    let namespaceoid: Oid;
    let mut cfgname: *mut c_char = null_mut();
    let mut cname = MaybeUninit::<NameData>::uninit();
    let mut sourceOid: Oid = InvalidOid;
    let mut prsOid: Oid = InvalidOid;
    let cfgOid: Oid;
    let mut pl: *mut ListCell;
    let address: ObjectAddress;

    /* Convert list of names to a name and namespace */
    namespaceoid = QualifiedNameGetCreationNamespace(names, &raw mut cfgname);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        namespaceoid,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceoid));
    }

    /*
     * loop over the definition list and extract the information we need.
     */
    foreach!(pl, parameters, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;

        if strcmp((*defel).defname, c"parser".as_ptr()) == 0 {
            prsOid = get_ts_parser_oid(defGetQualifiedName(defel), false);
        } else if strcmp((*defel).defname, c"copy".as_ptr()) == 0 {
            sourceOid = get_ts_config_oid(defGetQualifiedName(defel), false);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "text search configuration parameter \"%s\" not recognized",
                    (*defel).defname
                )
            );
        }
    });

    if OidIsValid(sourceOid) && OidIsValid(prsOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("cannot specify both PARSER and COPY options")
        );
    }

    /* make copied tsconfig available to callers */
    if !copied.is_null() && OidIsValid(sourceOid) {
        ObjectAddressSet(copied, TSConfigRelationId as Oid, sourceOid);
    }

    /*
     * Look up source config if given.
     */
    if OidIsValid(sourceOid) {
        let cfg: Form_pg_ts_config;

        tup = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum(sourceOid));
        if !HeapTupleIsValid(tup) {
            elog!(
                ERROR,
                "cache lookup failed for text search configuration %u",
                sourceOid
            );
        }

        cfg = GETSTRUCT(tup) as Form_pg_ts_config;

        /* use source's parser */
        prsOid = (*cfg).cfgparser;

        ReleaseSysCache(tup);
    }

    /*
     * Validation
     */
    if !OidIsValid(prsOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("text search parser is required")
        );
    }

    cfgRel = table_open(TSConfigRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Looks good, build tuple and insert
     */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );

    cfgOid = GetNewOidWithIndex(
        cfgRel,
        TSConfigOidIndexId as Oid,
        Anum_pg_ts_config_oid as AttrNumber,
    );
    values[(Anum_pg_ts_config_oid - 1) as usize] = ObjectIdGetDatum(cfgOid);
    namestrcpy(cname.as_mut_ptr(), cfgname);
    values[(Anum_pg_ts_config_cfgname - 1) as usize] = NameGetDatum(cname.as_ptr());
    values[(Anum_pg_ts_config_cfgnamespace - 1) as usize] = ObjectIdGetDatum(namespaceoid);
    values[(Anum_pg_ts_config_cfgowner - 1) as usize] = ObjectIdGetDatum(GetUserId());
    values[(Anum_pg_ts_config_cfgparser - 1) as usize] = ObjectIdGetDatum(prsOid);

    tup = heap_form_tuple((*cfgRel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(cfgRel, tup);

    if OidIsValid(sourceOid) {
        /*
         * Copy token-dicts map from source config
         */
        let mut skey = MaybeUninit::<ScanKeyData>::uninit();
        let scan: SysScanDesc;
        let mut maptup: HeapTuple;
        let mapDesc: TupleDesc;
        let slot: *mut *mut TupleTableSlot;
        let indstate: CatalogIndexState;
        let max_slots: c_int;
        let mut slot_init_count: c_int;
        let mut slot_stored_count: c_int;

        mapRel = table_open(TSConfigMapRelationId as Oid, RowExclusiveLock as LOCKMODE);
        mapDesc = RelationGetDescr(mapRel);

        indstate = CatalogOpenIndexes(mapRel);

        /*
         * Allocate the slots to use, but delay costly initialization until we
         * know that they will be used.
         */
        /* int / size_t is computed in size_t, then converted to int */
        max_slots = ((MAX_CATALOG_MULTI_INSERT_BYTES as Size)
            / size_of::<FormData_pg_ts_config_map>()) as c_int;
        slot = palloc_array::<*mut TupleTableSlot>(max_slots as Size);

        ScanKeyInit(
            skey.as_mut_ptr(),
            Anum_pg_ts_config_map_mapcfg as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(sourceOid),
        );

        scan = systable_beginscan(
            mapRel,
            TSConfigMapIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr(),
        );

        /* number of slots currently storing tuples */
        slot_stored_count = 0;
        /* number of slots currently initialized */
        slot_init_count = 0;

        loop {
            maptup = systable_getnext(scan);
            if !HeapTupleIsValid(maptup) {
                break;
            }
            let cfgmap: Form_pg_ts_config_map = GETSTRUCT(maptup) as Form_pg_ts_config_map;
            let cur: *mut *mut TupleTableSlot = slot.offset(slot_stored_count as isize);

            if slot_init_count < max_slots {
                *cur = MakeSingleTupleTableSlot(mapDesc, &raw const TTSOpsHeapTuple);
                slot_init_count += 1;
            }

            ExecClearTuple(*cur);

            memset(
                (**cur).tts_isnull as *mut c_void,
                false as c_int,
                ((*(**cur).tts_tupleDescriptor).natts as Size).wrapping_mul(size_of::<bool>()),
            );

            *(**cur)
                .tts_values
                .offset((Anum_pg_ts_config_map_mapcfg - 1) as isize) = ObjectIdGetDatum(cfgOid);
            *(**cur)
                .tts_values
                .offset((Anum_pg_ts_config_map_maptokentype - 1) as isize) =
                Int32GetDatum((*cfgmap).maptokentype);
            *(**cur)
                .tts_values
                .offset((Anum_pg_ts_config_map_mapseqno - 1) as isize) =
                Int32GetDatum((*cfgmap).mapseqno);
            *(**cur)
                .tts_values
                .offset((Anum_pg_ts_config_map_mapdict - 1) as isize) =
                ObjectIdGetDatum((*cfgmap).mapdict);

            ExecStoreVirtualTuple(*cur);
            slot_stored_count += 1;

            /* If slots are full, insert a batch of tuples */
            if slot_stored_count == max_slots {
                CatalogTuplesMultiInsertWithInfo(mapRel, slot, slot_stored_count, indstate);
                slot_stored_count = 0;
            }
        }

        /* Insert any tuples left in the buffer */
        if slot_stored_count > 0 {
            CatalogTuplesMultiInsertWithInfo(mapRel, slot, slot_stored_count, indstate);
        }

        let mut i: c_int = 0;
        while i < slot_init_count {
            ExecDropSingleTupleTableSlot(*slot.offset(i as isize));
            i += 1;
        }

        systable_endscan(scan);
        CatalogCloseIndexes(indstate);
    }

    address = makeConfigurationDependencies(tup, false, mapRel);

    /* Post creation hook for new text search configuration */
    InvokeObjectPostCreateHook(TSConfigRelationId as Oid, cfgOid, 0);

    heap_freetuple(tup);

    if !mapRel.is_null() {
        table_close(mapRel, RowExclusiveLock as LOCKMODE);
    }
    table_close(cfgRel, RowExclusiveLock as LOCKMODE);

    address
}

/*
 * Guts of TS configuration deletion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveTSConfigurationById(cfgId: Oid) {
    pg_func!(RemoveTSConfigurationById);

    let relCfg: Relation;
    let relMap: Relation;
    let mut tup: HeapTuple;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;

    /* Remove the pg_ts_config entry */
    relCfg = table_open(TSConfigRelationId as Oid, RowExclusiveLock as LOCKMODE);

    tup = SearchSysCache1(TSCONFIGOID, ObjectIdGetDatum(cfgId));

    if !HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "cache lookup failed for text search dictionary %u",
            cfgId
        );
    }

    CatalogTupleDelete(relCfg, &raw const (*tup).t_self);

    ReleaseSysCache(tup);

    table_close(relCfg, RowExclusiveLock as LOCKMODE);

    /* Remove any pg_ts_config_map entries */
    relMap = table_open(TSConfigMapRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_ts_config_map_mapcfg as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(cfgId),
    );

    scan = systable_beginscan(
        relMap,
        TSConfigMapIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        CatalogTupleDelete(relMap, &raw const (*tup).t_self);
    }

    systable_endscan(scan);

    table_close(relMap, RowExclusiveLock as LOCKMODE);
}

/*
 * ALTER TEXT SEARCH CONFIGURATION - main entry point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTSConfiguration(
    stmt: *mut AlterTSConfigurationStmt,
) -> ObjectAddress {
    pg_func!(AlterTSConfiguration);

    let tup: HeapTuple;
    let cfgId: Oid;
    let relMap: Relation;
    let mut address: ObjectAddress = ZERO_ADDRESS;

    /* Find the configuration */
    tup = GetTSConfigTuple((*stmt).cfgname);
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search configuration \"%s\" does not exist",
                NameListToString((*stmt).cfgname)
            )
        );
    }

    cfgId = (*(GETSTRUCT(tup) as Form_pg_ts_config)).oid;

    /* must be owner */
    if !object_ownercheck(TSConfigRelationId as Oid, cfgId, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_TSCONFIGURATION,
            NameListToString((*stmt).cfgname),
        );
    }

    relMap = table_open(TSConfigMapRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Add or drop mappings */
    if !(*stmt).dicts.is_null() {
        MakeConfigurationMapping(stmt, tup, relMap);
    } else if !(*stmt).tokentype.is_null() {
        DropConfigurationMapping(stmt, tup, relMap);
    }

    /* Update dependencies */
    makeConfigurationDependencies(tup, true, relMap);

    InvokeObjectPostAlterHook(TSConfigRelationId as Oid, cfgId, 0);

    ObjectAddressSet(&raw mut address, TSConfigRelationId as Oid, cfgId);

    table_close(relMap, RowExclusiveLock as LOCKMODE);

    ReleaseSysCache(tup);

    address
}

/*
 * Check whether a token type name is a member of a TSTokenTypeItem list.
 */
unsafe fn tstoken_list_member(token_name: *mut c_char, tokens: *mut List) -> bool {
    let mut c: *mut ListCell;
    let mut found: bool = false;

    foreach!(c, tokens, {
        let ts: *mut TSTokenTypeItem = *lfirst(c) as *mut TSTokenTypeItem;

        if strcmp(token_name, (*ts).name) == 0 {
            found = true;
            break;
        }
    });

    found
}

/*
 * Translate a list of token type names to a list of unique TSTokenTypeItem.
 *
 * Duplicated entries list are removed from tokennames.
 */
unsafe fn getTokenTypes(prsId: Oid, tokennames: *mut List) -> *mut List {
    pg_func!(getTokenTypes);

    let prs: *mut TSParserCacheEntry = lookup_ts_parser_cache(prsId);
    let list: *mut LexDescr;
    let mut result: *mut List = NIL;
    let ntoken: c_int;
    let mut tn: *mut ListCell;

    ntoken = list_length(tokennames);
    if ntoken == 0 {
        return NIL;
    }

    if !OidIsValid((*prs).lextypeOid) {
        elog!(
            ERROR,
            "method lextype isn't defined for text search parser %u",
            prsId
        );
    }

    /* lextype takes one dummy argument */
    list = DatumGetPointer(OidFunctionCall1((*prs).lextypeOid, 0 as Datum)) as *mut LexDescr;

    foreach!(tn, tokennames, {
        let val: *mut String = lfirst_node::<String>(T_String, tn);
        let mut found: bool = false;
        let mut j: c_int;

        /* Skip if this token is already in the result */
        if tstoken_list_member(strVal(val), result) {
            continue;
        }

        j = 0;
        while !list.is_null() && (*list.offset(j as isize)).lexid != 0 {
            if strcmp(strVal(val), (*list.offset(j as isize)).alias) == 0 {
                let ts: *mut TSTokenTypeItem = palloc0_object::<TSTokenTypeItem>();

                (*ts).num = (*list.offset(j as isize)).lexid;
                (*ts).name = pstrdup(strVal(val));
                result = lappend(result, ts as *mut c_void);
                found = true;
                break;
            }
            j += 1;
        }
        if !found {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("token type \"%s\" does not exist", strVal(val))
            );
        }
    });

    result
}

/*
 * ALTER TEXT SEARCH CONFIGURATION ADD/ALTER MAPPING
 */
unsafe fn MakeConfigurationMapping(
    stmt: *mut AlterTSConfigurationStmt,
    tup: HeapTuple,
    relMap: Relation,
) {
    let tsform: Form_pg_ts_config;
    let cfgId: Oid;
    /* uninitialized in the C */
    let mut skey: [ScanKeyData; 2] = core::mem::zeroed();
    let mut scan: SysScanDesc;
    let mut maptup: HeapTuple;
    let mut i: c_int;
    let mut j: c_int;
    let prsId: Oid;
    let tokens: *mut List; /* = NIL in the C, assigned before it is read */
    let ntoken: c_int;
    let dictIds: *mut Oid;
    let ndict: c_int;
    let mut c: *mut ListCell;
    let indstate: CatalogIndexState;

    tsform = GETSTRUCT(tup) as Form_pg_ts_config;
    cfgId = (*tsform).oid;
    prsId = (*tsform).cfgparser;

    tokens = getTokenTypes(prsId, (*stmt).tokentype);
    ntoken = list_length(tokens);

    if (*stmt).override_ {
        /*
         * delete maps for tokens if they exist and command was ALTER
         */
        foreach!(c, tokens, {
            let ts: *mut TSTokenTypeItem = *lfirst(c) as *mut TSTokenTypeItem;

            ScanKeyInit(
                skey.as_mut_ptr(),
                Anum_pg_ts_config_map_mapcfg as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(cfgId),
            );
            ScanKeyInit(
                skey.as_mut_ptr().offset(1),
                Anum_pg_ts_config_map_maptokentype as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_INT4EQ as RegProcedure,
                Int32GetDatum((*ts).num),
            );

            scan = systable_beginscan(
                relMap,
                TSConfigMapIndexId as Oid,
                true,
                null_mut(),
                2,
                skey.as_mut_ptr(),
            );

            loop {
                maptup = systable_getnext(scan);
                if !HeapTupleIsValid(maptup) {
                    break;
                }
                CatalogTupleDelete(relMap, &raw const (*maptup).t_self);
            }

            systable_endscan(scan);
        });
    }

    /*
     * Convert list of dictionary names to array of dict OIDs
     */
    ndict = list_length((*stmt).dicts);
    dictIds = palloc_array::<Oid>(ndict as Size);
    i = 0;
    foreach!(c, (*stmt).dicts, {
        let names: *mut List = *lfirst(c) as *mut List;

        *dictIds.offset(i as isize) = get_ts_dict_oid(names, false);
        i += 1;
    });

    indstate = CatalogOpenIndexes(relMap);

    if (*stmt).replace {
        /*
         * Replace a specific dictionary in existing entries
         */
        let dictOld: Oid = *dictIds.offset(0);
        let dictNew: Oid = *dictIds.offset(1);

        ScanKeyInit(
            skey.as_mut_ptr(),
            Anum_pg_ts_config_map_mapcfg as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(cfgId),
        );

        scan = systable_beginscan(
            relMap,
            TSConfigMapIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr(),
        );

        loop {
            maptup = systable_getnext(scan);
            if !HeapTupleIsValid(maptup) {
                break;
            }
            let cfgmap: Form_pg_ts_config_map = GETSTRUCT(maptup) as Form_pg_ts_config_map;

            /*
             * check if it's one of target token types
             */
            if !tokens.is_null() {
                let mut tokmatch: bool = false;

                foreach!(c, tokens, {
                    let ts: *mut TSTokenTypeItem = *lfirst(c) as *mut TSTokenTypeItem;

                    if (*cfgmap).maptokentype == (*ts).num {
                        tokmatch = true;
                        break;
                    }
                });
                if !tokmatch {
                    continue;
                }
            }

            /*
             * replace dictionary if match
             */
            if (*cfgmap).mapdict == dictOld {
                /* uninitialized in the C */
                let mut repl_val: [Datum; Natts_pg_ts_config_map as usize] =
                    [0; Natts_pg_ts_config_map as usize];
                /* uninitialized in the C */
                let mut repl_null: [bool; Natts_pg_ts_config_map as usize] =
                    [false; Natts_pg_ts_config_map as usize];
                /* uninitialized in the C */
                let mut repl_repl: [bool; Natts_pg_ts_config_map as usize] =
                    [false; Natts_pg_ts_config_map as usize];
                let newtup: HeapTuple;

                memset(
                    repl_val.as_mut_ptr() as *mut c_void,
                    0,
                    size_of_val(&repl_val),
                );
                memset(
                    repl_null.as_mut_ptr() as *mut c_void,
                    false as c_int,
                    size_of_val(&repl_null),
                );
                memset(
                    repl_repl.as_mut_ptr() as *mut c_void,
                    false as c_int,
                    size_of_val(&repl_repl),
                );

                repl_val[(Anum_pg_ts_config_map_mapdict - 1) as usize] = ObjectIdGetDatum(dictNew);
                repl_repl[(Anum_pg_ts_config_map_mapdict - 1) as usize] = true;

                newtup = heap_modify_tuple(
                    maptup,
                    RelationGetDescr(relMap),
                    repl_val.as_ptr(),
                    repl_null.as_ptr(),
                    repl_repl.as_ptr(),
                );
                CatalogTupleUpdateWithInfo(relMap, &raw const (*newtup).t_self, newtup, indstate);
            }
        }

        systable_endscan(scan);
    } else {
        let slot: *mut *mut TupleTableSlot;
        let mut slotCount: c_int = 0;
        let nslots: c_int;

        /* Allocate the slots to use and initialize them */
        /*
         * Min(int, size_t): the int product is converted to size_t for the
         * comparison, and the result to int by the assignment
         */
        nslots = Min(
            ntoken.wrapping_mul(ndict) as Size,
            (MAX_CATALOG_MULTI_INSERT_BYTES as Size) / size_of::<FormData_pg_ts_config_map>(),
        ) as c_int;
        slot = palloc_array::<*mut TupleTableSlot>(nslots as Size);
        i = 0;
        while i < nslots {
            *slot.offset(i as isize) =
                MakeSingleTupleTableSlot(RelationGetDescr(relMap), &raw const TTSOpsHeapTuple);
            i += 1;
        }

        /*
         * Insertion of new entries
         */
        foreach!(c, tokens, {
            let ts: *mut TSTokenTypeItem = *lfirst(c) as *mut TSTokenTypeItem;

            j = 0;
            while j < ndict {
                let cur: *mut *mut TupleTableSlot = slot.offset(slotCount as isize);

                ExecClearTuple(*cur);

                memset(
                    (**cur).tts_isnull as *mut c_void,
                    false as c_int,
                    ((*(**cur).tts_tupleDescriptor).natts as Size).wrapping_mul(size_of::<bool>()),
                );

                *(**cur)
                    .tts_values
                    .offset((Anum_pg_ts_config_map_mapcfg - 1) as isize) = ObjectIdGetDatum(cfgId);
                *(**cur)
                    .tts_values
                    .offset((Anum_pg_ts_config_map_maptokentype - 1) as isize) =
                    Int32GetDatum((*ts).num);
                *(**cur)
                    .tts_values
                    .offset((Anum_pg_ts_config_map_mapseqno - 1) as isize) = Int32GetDatum(j + 1);
                *(**cur)
                    .tts_values
                    .offset((Anum_pg_ts_config_map_mapdict - 1) as isize) =
                    ObjectIdGetDatum(*dictIds.offset(j as isize));

                ExecStoreVirtualTuple(*cur);
                slotCount += 1;

                /* If slots are full, insert a batch of tuples */
                if slotCount == nslots {
                    CatalogTuplesMultiInsertWithInfo(relMap, slot, slotCount, indstate);
                    slotCount = 0;
                }
                j += 1;
            }
        });

        /* Insert any tuples left in the buffer */
        if slotCount > 0 {
            CatalogTuplesMultiInsertWithInfo(relMap, slot, slotCount, indstate);
        }

        i = 0;
        while i < nslots {
            ExecDropSingleTupleTableSlot(*slot.offset(i as isize));
            i += 1;
        }
    }

    /* clean up */
    CatalogCloseIndexes(indstate);

    EventTriggerCollectAlterTSConfig(stmt, cfgId, dictIds, ndict);
}

/*
 * ALTER TEXT SEARCH CONFIGURATION DROP MAPPING
 */
unsafe fn DropConfigurationMapping(
    stmt: *mut AlterTSConfigurationStmt,
    tup: HeapTuple,
    relMap: Relation,
) {
    pg_func!(DropConfigurationMapping);

    let tsform: Form_pg_ts_config;
    let cfgId: Oid;
    /* uninitialized in the C */
    let mut skey: [ScanKeyData; 2] = core::mem::zeroed();
    let mut scan: SysScanDesc;
    let mut maptup: HeapTuple;
    let prsId: Oid;
    let tokens: *mut List; /* = NIL in the C, assigned before it is read */
    let mut c: *mut ListCell;

    tsform = GETSTRUCT(tup) as Form_pg_ts_config;
    cfgId = (*tsform).oid;
    prsId = (*tsform).cfgparser;

    tokens = getTokenTypes(prsId, (*stmt).tokentype);

    foreach!(c, tokens, {
        let ts: *mut TSTokenTypeItem = *lfirst(c) as *mut TSTokenTypeItem;
        let mut found: bool = false;

        ScanKeyInit(
            skey.as_mut_ptr(),
            Anum_pg_ts_config_map_mapcfg as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(cfgId),
        );
        ScanKeyInit(
            skey.as_mut_ptr().offset(1),
            Anum_pg_ts_config_map_maptokentype as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum((*ts).num),
        );

        scan = systable_beginscan(
            relMap,
            TSConfigMapIndexId as Oid,
            true,
            null_mut(),
            2,
            skey.as_mut_ptr(),
        );

        loop {
            maptup = systable_getnext(scan);
            if !HeapTupleIsValid(maptup) {
                break;
            }
            CatalogTupleDelete(relMap, &raw const (*maptup).t_self);
            found = true;
        }

        systable_endscan(scan);

        if !found {
            if !(*stmt).missing_ok {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("mapping for token type \"%s\" does not exist", (*ts).name)
                );
            } else {
                ereport!(
                    NOTICE,
                    errmsg!(
                        "mapping for token type \"%s\" does not exist, skipping",
                        (*ts).name
                    )
                );
            }
        }
    });

    EventTriggerCollectAlterTSConfig(stmt, cfgId, null_mut(), 0);
}

/*
 * Serialize dictionary options, producing a TEXT datum from a List of DefElem
 *
 * This is used to form the value stored in pg_ts_dict.dictinitoption.
 * For the convenience of pg_dump, the output is formatted exactly as it
 * would need to appear in CREATE TEXT SEARCH DICTIONARY to reproduce the
 * same options.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn serialize_deflist(deflist: *mut List) -> *mut text {
    let result: *mut text;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut l: *mut ListCell;

    initStringInfo(buf.as_mut_ptr());

    foreach!(l, deflist, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;
        let mut val: *mut c_char = defGetString(defel);

        appendStringInfo!(
            buf.as_mut_ptr(),
            "%s = ",
            quote_identifier((*defel).defname)
        );

        /*
         * If the value is a T_Integer or T_Float, emit it without quotes,
         * otherwise with quotes.  This is essential to allow correct
         * reconstruction of the node type as well as the value.
         */
        if IsA((*defel).arg, T_Integer) || IsA((*defel).arg, T_Float) {
            appendStringInfoString(buf.as_mut_ptr(), val);
        } else {
            /* If backslashes appear, force E syntax to quote them safely */
            if !strchr(val, b'\\' as c_int).is_null() {
                appendStringInfoChar(buf.as_mut_ptr(), ESCAPE_STRING_SYNTAX as c_char);
            }
            appendStringInfoChar(buf.as_mut_ptr(), b'\'' as c_char);
            while *val != 0 {
                let ch: c_char = *val;

                val = val.offset(1);
                if SQL_STR_DOUBLE(ch, true) {
                    appendStringInfoChar(buf.as_mut_ptr(), ch);
                }
                appendStringInfoChar(buf.as_mut_ptr(), ch);
            }
            appendStringInfoChar(buf.as_mut_ptr(), b'\'' as c_char);
        }
        if !lnext(deflist, l).is_null() {
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
        }
    });

    result = cstring_to_text_with_len((*buf.as_ptr()).data, (*buf.as_ptr()).len);
    pfree((*buf.as_ptr()).data as *mut c_void);
    result
}

/*
 * Deserialize dictionary options, reconstructing a List of DefElem from TEXT
 *
 * This is also used for prsheadline options, so for backward compatibility
 * we need to accept a few things serialize_deflist() will never emit:
 * in particular, unquoted and double-quoted strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deserialize_deflist(txt: Datum) -> *mut List {
    pg_func!(deserialize_deflist);

    let in_: *mut text = DatumGetTextPP(txt); /* in case it's toasted */
    let mut result: *mut List = NIL;
    let len: c_int = VARSIZE_ANY_EXHDR(in_) as c_int;
    let mut ptr: *mut c_char;
    let endptr: *mut c_char;
    let workspace: *mut c_char;
    let mut wsptr: *mut c_char = null_mut();
    let mut startvalue: *mut c_char = null_mut();
    type ds_state = c_uint;
    const CS_WAITKEY: ds_state = 0;
    const CS_INKEY: ds_state = 1;
    const CS_INQKEY: ds_state = 2;
    const CS_WAITEQ: ds_state = 3;
    const CS_WAITVALUE: ds_state = 4;
    const CS_INSQVALUE: ds_state = 5;
    const CS_INDQVALUE: ds_state = 6;
    const CS_INWVALUE: ds_state = 7;
    let mut state: ds_state = CS_WAITKEY;

    /* int + 1 is computed in int, then converted to size_t */
    workspace = palloc(len.wrapping_add(1) as Size) as *mut c_char; /* certainly enough room */
    ptr = VARDATA_ANY(in_);
    endptr = ptr.offset(len as isize);
    while ptr < endptr {
        match state {
            CS_WAITKEY => {
                if isspace(*ptr as c_uchar as c_int) != 0 || *ptr == b',' as c_char {
                    ptr = ptr.offset(1);
                    continue;
                }
                if *ptr == b'"' as c_char {
                    wsptr = workspace;
                    state = CS_INQKEY;
                } else {
                    wsptr = workspace;
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                    state = CS_INKEY;
                }
            }
            CS_INKEY => {
                if isspace(*ptr as c_uchar as c_int) != 0 {
                    *wsptr = 0;
                    wsptr = wsptr.offset(1);
                    state = CS_WAITEQ;
                } else if *ptr == b'=' as c_char {
                    *wsptr = 0;
                    wsptr = wsptr.offset(1);
                    state = CS_WAITVALUE;
                } else {
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                }
            }
            CS_INQKEY => {
                if *ptr == b'"' as c_char {
                    if ptr.offset(1) < endptr && *ptr.offset(1) == b'"' as c_char {
                        /* copy only one of the two quotes */
                        *wsptr = *ptr;
                        wsptr = wsptr.offset(1);
                        ptr = ptr.offset(1);
                    } else {
                        *wsptr = 0;
                        wsptr = wsptr.offset(1);
                        state = CS_WAITEQ;
                    }
                } else {
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                }
            }
            CS_WAITEQ => {
                if *ptr == b'=' as c_char {
                    state = CS_WAITVALUE;
                } else if isspace(*ptr as c_uchar as c_int) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "invalid parameter list format: \"%s\"",
                            text_to_cstring(in_)
                        )
                    );
                }
            }
            CS_WAITVALUE => {
                if *ptr == b'\'' as c_char {
                    startvalue = wsptr;
                    state = CS_INSQVALUE;
                } else if *ptr == b'E' as c_char
                    && ptr.offset(1) < endptr
                    && *ptr.offset(1) == b'\'' as c_char
                {
                    ptr = ptr.offset(1);
                    startvalue = wsptr;
                    state = CS_INSQVALUE;
                } else if *ptr == b'"' as c_char {
                    startvalue = wsptr;
                    state = CS_INDQVALUE;
                } else if isspace(*ptr as c_uchar as c_int) == 0 {
                    startvalue = wsptr;
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                    state = CS_INWVALUE;
                }
            }
            CS_INSQVALUE => {
                if *ptr == b'\'' as c_char {
                    if ptr.offset(1) < endptr && *ptr.offset(1) == b'\'' as c_char {
                        /* copy only one of the two quotes */
                        *wsptr = *ptr;
                        wsptr = wsptr.offset(1);
                        ptr = ptr.offset(1);
                    } else {
                        *wsptr = 0;
                        wsptr = wsptr.offset(1);
                        result = lappend(
                            result,
                            buildDefItem(workspace, startvalue, true) as *mut c_void,
                        );
                        state = CS_WAITKEY;
                    }
                } else if *ptr == b'\\' as c_char {
                    if ptr.offset(1) < endptr && *ptr.offset(1) == b'\\' as c_char {
                        /* copy only one of the two backslashes */
                        *wsptr = *ptr;
                        wsptr = wsptr.offset(1);
                        ptr = ptr.offset(1);
                    } else {
                        *wsptr = *ptr;
                        wsptr = wsptr.offset(1);
                    }
                } else {
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                }
            }
            CS_INDQVALUE => {
                if *ptr == b'"' as c_char {
                    if ptr.offset(1) < endptr && *ptr.offset(1) == b'"' as c_char {
                        /* copy only one of the two quotes */
                        *wsptr = *ptr;
                        wsptr = wsptr.offset(1);
                        ptr = ptr.offset(1);
                    } else {
                        *wsptr = 0;
                        wsptr = wsptr.offset(1);
                        result = lappend(
                            result,
                            buildDefItem(workspace, startvalue, true) as *mut c_void,
                        );
                        state = CS_WAITKEY;
                    }
                } else {
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                }
            }
            CS_INWVALUE => {
                if *ptr == b',' as c_char || isspace(*ptr as c_uchar as c_int) != 0 {
                    *wsptr = 0;
                    wsptr = wsptr.offset(1);
                    result = lappend(
                        result,
                        buildDefItem(workspace, startvalue, false) as *mut c_void,
                    );
                    state = CS_WAITKEY;
                } else {
                    *wsptr = *ptr;
                    wsptr = wsptr.offset(1);
                }
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized deserialize_deflist state: %d",
                    state as c_int
                );
            }
        }
        ptr = ptr.offset(1);
    }

    if state == CS_INWVALUE {
        *wsptr = 0; /* *wsptr++ in the C; the incremented pointer is never read */
        result = lappend(
            result,
            buildDefItem(workspace, startvalue, false) as *mut c_void,
        );
    } else if state != CS_WAITKEY {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "invalid parameter list format: \"%s\"",
                text_to_cstring(in_)
            )
        );
    }

    pfree(workspace as *mut c_void);

    result
}

/*
 * Build one DefElem for deserialize_deflist
 */
unsafe fn buildDefItem(name: *const c_char, val: *const c_char, was_quoted: bool) -> *mut DefElem {
    /* If input was quoted, always emit as string */
    if !was_quoted && *val.offset(0) != 0 {
        let v: c_int;
        let mut endptr: *mut c_char = null_mut();

        /* Try to parse as an integer */
        *errno() = 0;
        v = strtoint(val, &raw mut endptr, 10);
        if *errno() == 0 && *endptr == 0 {
            return makeDefElem(pstrdup(name), makeInteger(v) as *mut Node, -1);
        }
        /* Nope, how about as a float? */
        *errno() = 0;
        let _ = strtod(val, &raw mut endptr);
        if *errno() == 0 && *endptr == 0 {
            return makeDefElem(pstrdup(name), makeFloat(pstrdup(val)) as *mut Node, -1);
        }

        if strcmp(val, c"true".as_ptr()) == 0 {
            return makeDefElem(pstrdup(name), makeBoolean(true) as *mut Node, -1);
        }
        if strcmp(val, c"false".as_ptr()) == 0 {
            return makeDefElem(pstrdup(name), makeBoolean(false) as *mut Node, -1);
        }
    }
    /* Just make it a string */
    makeDefElem(pstrdup(name), makeString(pstrdup(val)) as *mut Node, -1)
}
