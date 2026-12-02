/*-------------------------------------------------------------------------
 *
 * proclang.rs
 *	  PostgreSQL LANGUAGE support code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/proclang.rs
 *
 * Ported from proclang.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;
use core::mem::MaybeUninit;
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(CreateProceduralLanguage(_));
pg_check_decl!(get_language_oid(_, _));

/*
 * CREATE LANGUAGE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateProceduralLanguage(stmt: *mut CreatePLangStmt) -> ObjectAddress {
    pg_func!(CreateProceduralLanguage);

    let languageName: *const c_char = (*stmt).plname;
    let languageOwner: Oid = GetUserId();
    let handlerOid: Oid;
    let inlineOid: Oid;
    let valOid: Oid;
    let funcrettype: Oid;
    /* uninitialized in the C */
    let mut funcargtypes: [Oid; 1] = [0; 1];
    let rel: Relation;
    let tupDesc: TupleDesc;
    let mut values: [Datum; Natts_pg_language as usize];
    let mut nulls: [bool; Natts_pg_language as usize];
    let mut replaces: [bool; Natts_pg_language as usize];
    let mut langname = MaybeUninit::<NameData>::uninit();
    let oldtup: HeapTuple;
    let tup: HeapTuple;
    let langoid: Oid;
    let is_update: bool;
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
    let addrs: *mut ObjectAddresses;

    /*
     * Check permission
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to create custom procedural language")
        );
    }

    /*
     * Lookup the PL handler function and check that it is of the expected
     * return type
     */
    Assert!(!(*stmt).plhandler.is_null());
    handlerOid = LookupFuncName((*stmt).plhandler, 0, null(), false);
    funcrettype = get_func_rettype(handlerOid);
    if funcrettype != LANGUAGE_HANDLEROID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "function %s must return type %s",
                NameListToString((*stmt).plhandler),
                c"language_handler".as_ptr()
            )
        );
    }

    /* validate the inline function */
    if !(*stmt).plinline.is_null() {
        funcargtypes[0] = INTERNALOID as Oid;
        inlineOid = LookupFuncName((*stmt).plinline, 1, funcargtypes.as_ptr(), false);
        /* return value is ignored, so we don't check the type */
    } else {
        inlineOid = InvalidOid;
    }

    /* validate the validator function */
    if !(*stmt).plvalidator.is_null() {
        funcargtypes[0] = OIDOID as Oid;
        valOid = LookupFuncName((*stmt).plvalidator, 1, funcargtypes.as_ptr(), false);
        /* return value is ignored, so we don't check the type */
    } else {
        valOid = InvalidOid;
    }

    /* ok to create it */
    rel = table_open(LanguageRelationId as Oid, RowExclusiveLock);
    tupDesc = RelationGetDescr(rel);

    /* Prepare data to be inserted */
    /* memset(values, 0, ...), memset(nulls, false, ...), memset(replaces, true, ...) */
    values = [0; Natts_pg_language as usize];
    nulls = [false; Natts_pg_language as usize];
    replaces = [true; Natts_pg_language as usize];

    namestrcpy(langname.as_mut_ptr(), languageName);
    values[(Anum_pg_language_lanname - 1) as usize] = NameGetDatum(langname.as_ptr());
    values[(Anum_pg_language_lanowner - 1) as usize] = ObjectIdGetDatum(languageOwner);
    values[(Anum_pg_language_lanispl - 1) as usize] = BoolGetDatum(true);
    values[(Anum_pg_language_lanpltrusted - 1) as usize] = BoolGetDatum((*stmt).pltrusted);
    values[(Anum_pg_language_lanplcallfoid - 1) as usize] = ObjectIdGetDatum(handlerOid);
    values[(Anum_pg_language_laninline - 1) as usize] = ObjectIdGetDatum(inlineOid);
    values[(Anum_pg_language_lanvalidator - 1) as usize] = ObjectIdGetDatum(valOid);
    nulls[(Anum_pg_language_lanacl - 1) as usize] = true;

    /* Check for pre-existing definition */
    oldtup = SearchSysCache1(LANGNAME, PointerGetDatum(languageName));

    if HeapTupleIsValid(oldtup) {
        let oldform: Form_pg_language = GETSTRUCT(oldtup) as Form_pg_language;

        /* There is one; okay to replace it? */
        if !(*stmt).replace {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("language \"%s\" already exists", languageName)
            );
        }

        /* This is currently pointless, since we already checked superuser */
        /*
         * #ifdef NOT_USED
         * if (!object_ownercheck(LanguageRelationId, oldform->oid, languageOwner))
         *     aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_LANGUAGE,
         *                    languageName);
         * #endif
         */

        /*
         * Do not change existing oid, ownership or permissions.  Note
         * dependency-update code below has to agree with this decision.
         */
        replaces[(Anum_pg_language_oid - 1) as usize] = false;
        replaces[(Anum_pg_language_lanowner - 1) as usize] = false;
        replaces[(Anum_pg_language_lanacl - 1) as usize] = false;

        /* Okay, do it... */
        tup = heap_modify_tuple(
            oldtup,
            tupDesc,
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw const (*tup).t_self, tup);

        langoid = (*oldform).oid;
        ReleaseSysCache(oldtup);
        is_update = true;
    } else {
        /* Creating a new language */
        langoid = GetNewOidWithIndex(
            rel,
            LanguageOidIndexId as Oid,
            Anum_pg_language_oid as AttrNumber,
        );
        values[(Anum_pg_language_oid - 1) as usize] = ObjectIdGetDatum(langoid);
        tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsert(rel, tup);
        is_update = false;
    }

    /*
     * Create dependencies for the new language.  If we are updating an
     * existing language, first delete any existing pg_depend entries.
     * (However, since we are not changing ownership or permissions, the
     * shared dependencies do *not* need to change, and we leave them alone.)
     */
    myself.classId = LanguageRelationId as Oid;
    myself.objectId = langoid;
    myself.objectSubId = 0;

    if is_update {
        deleteDependencyRecordsFor(myself.classId, myself.objectId, true);
    }

    /* dependency on owner of language */
    if !is_update {
        recordDependencyOnOwner(myself.classId, myself.objectId, languageOwner);
    }

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, is_update);

    addrs = new_object_addresses();

    /* dependency on the PL handler function */
    ObjectAddressSet(&raw mut referenced, ProcedureRelationId as Oid, handlerOid);
    add_exact_object_address(&raw const referenced, addrs);

    /* dependency on the inline handler function, if any */
    if OidIsValid(inlineOid) {
        ObjectAddressSet(&raw mut referenced, ProcedureRelationId as Oid, inlineOid);
        add_exact_object_address(&raw const referenced, addrs);
    }

    /* dependency on the validator function, if any */
    if OidIsValid(valOid) {
        ObjectAddressSet(&raw mut referenced, ProcedureRelationId as Oid, valOid);
        add_exact_object_address(&raw const referenced, addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    /* Post creation hook for new procedural language */
    InvokeObjectPostCreateHook(LanguageRelationId as Oid, myself.objectId, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * get_language_oid - given a language name, look up the OID
 *
 * If missing_ok is false, throw an error if language name not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_language_oid(langname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_language_oid);

    let oid: Oid;

    oid = GetSysCacheOid1(
        LANGNAME,
        Anum_pg_language_oid as AttrNumber,
        CStringGetDatum(langname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("language \"%s\" does not exist", langname)
        );
    }
    oid
}
