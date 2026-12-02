/*-------------------------------------------------------------------------
 *
 * opclasscmds.rs
 *
 *	  Routines for opclass (and opfamily) manipulation commands
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/opclasscmds.rs
 *
 * Ported from opclasscmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{SHRT_MAX, memset, strcmp};
use pg_sys::*;

pg_check_decl!(get_opfamily_oid(_, _, _));
pg_check_decl!(get_opclass_oid(_, _, _));
pg_check_decl!(DefineOpClass(_));
pg_check_decl!(DefineOpFamily(_));
pg_check_decl!(AlterOpFamily(_));
pg_check_decl!(IsThereOpClassInNamespace(_, _, _));
pg_check_decl!(IsThereOpFamilyInNamespace(_, _, _));

/// An ObjectAddress the C declares without an initializer and fills in,
/// field by field, before every use.
const fn uninit_address() -> ObjectAddress {
    ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    }
}

/// `procform->proargtypes.values[n]`: proargtypes is an oidvector, whose
/// values member is a flexible array.
#[inline(always)]
unsafe fn proargtype(procform: Form_pg_proc, n: usize) -> Oid {
    *(&raw const (*procform).proargtypes.values)
        .cast::<Oid>()
        .add(n)
}

/*
 * OpFamilyCacheLookup
 *		Look up an existing opfamily by name.
 *
 * Returns a syscache tuple reference, or NULL if not found.
 */
unsafe fn OpFamilyCacheLookup(amID: Oid, opfamilyname: *mut List, missing_ok: bool) -> HeapTuple {
    pg_func!(OpFamilyCacheLookup);
    /* uninitialized in the C; DeconstructQualifiedName() sets both */
    let mut schemaname: *mut c_char = null_mut();
    let mut opfname: *mut c_char = null_mut();
    let htup: HeapTuple;

    /* deconstruct the name list */
    DeconstructQualifiedName(opfamilyname, &raw mut schemaname, &raw mut opfname);

    if !schemaname.is_null() {
        /* Look in specific schema only */
        let namespaceId: Oid;

        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if !OidIsValid(namespaceId) {
            htup = null_mut();
        } else {
            htup = SearchSysCache3(
                OPFAMILYAMNAMENSP,
                ObjectIdGetDatum(amID),
                PointerGetDatum(opfname as *const c_void),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* Unqualified opfamily name, so search the search path */
        let opfID: Oid = OpfamilynameGetOpfid(amID, opfname);

        if !OidIsValid(opfID) {
            htup = null_mut();
        } else {
            htup = SearchSysCache1(OPFAMILYOID, ObjectIdGetDatum(opfID));
        }
    }

    if !HeapTupleIsValid(htup) && !missing_ok {
        let amtup: HeapTuple;

        amtup = SearchSysCache1(AMOID, ObjectIdGetDatum(amID));
        if !HeapTupleIsValid(amtup) {
            elog!(ERROR, "cache lookup failed for access method %u", amID);
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "operator family \"%s\" does not exist for access method \"%s\"",
                NameListToString(opfamilyname),
                NameStr(&raw const (*(GETSTRUCT(amtup) as Form_pg_am)).amname)
            )
        );
    }

    htup
}

/*
 * get_opfamily_oid
 *	  find an opfamily OID by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opfamily_oid(
    amID: Oid,
    opfamilyname: *mut List,
    missing_ok: bool,
) -> Oid {
    let htup: HeapTuple;
    let opfamform: Form_pg_opfamily;
    let opfID: Oid;

    htup = OpFamilyCacheLookup(amID, opfamilyname, missing_ok);
    if !HeapTupleIsValid(htup) {
        return InvalidOid;
    }
    opfamform = GETSTRUCT(htup) as Form_pg_opfamily;
    opfID = (*opfamform).oid;
    ReleaseSysCache(htup);

    opfID
}

/*
 * OpClassCacheLookup
 *		Look up an existing opclass by name.
 *
 * Returns a syscache tuple reference, or NULL if not found.
 */
unsafe fn OpClassCacheLookup(amID: Oid, opclassname: *mut List, missing_ok: bool) -> HeapTuple {
    pg_func!(OpClassCacheLookup);
    /* uninitialized in the C; DeconstructQualifiedName() sets both */
    let mut schemaname: *mut c_char = null_mut();
    let mut opcname: *mut c_char = null_mut();
    let htup: HeapTuple;

    /* deconstruct the name list */
    DeconstructQualifiedName(opclassname, &raw mut schemaname, &raw mut opcname);

    if !schemaname.is_null() {
        /* Look in specific schema only */
        let namespaceId: Oid;

        namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
        if !OidIsValid(namespaceId) {
            htup = null_mut();
        } else {
            htup = SearchSysCache3(
                CLAAMNAMENSP,
                ObjectIdGetDatum(amID),
                PointerGetDatum(opcname as *const c_void),
                ObjectIdGetDatum(namespaceId),
            );
        }
    } else {
        /* Unqualified opclass name, so search the search path */
        let opcID: Oid = OpclassnameGetOpcid(amID, opcname);

        if !OidIsValid(opcID) {
            htup = null_mut();
        } else {
            htup = SearchSysCache1(CLAOID, ObjectIdGetDatum(opcID));
        }
    }

    if !HeapTupleIsValid(htup) && !missing_ok {
        let amtup: HeapTuple;

        amtup = SearchSysCache1(AMOID, ObjectIdGetDatum(amID));
        if !HeapTupleIsValid(amtup) {
            elog!(ERROR, "cache lookup failed for access method %u", amID);
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "operator class \"%s\" does not exist for access method \"%s\"",
                NameListToString(opclassname),
                NameStr(&raw const (*(GETSTRUCT(amtup) as Form_pg_am)).amname)
            )
        );
    }

    htup
}

/*
 * get_opclass_oid
 *	  find an opclass OID by possibly qualified name
 *
 * If not found, returns InvalidOid if missing_ok, else throws error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_opclass_oid(
    amID: Oid,
    opclassname: *mut List,
    missing_ok: bool,
) -> Oid {
    let htup: HeapTuple;
    let opcform: Form_pg_opclass;
    let opcID: Oid;

    htup = OpClassCacheLookup(amID, opclassname, missing_ok);
    if !HeapTupleIsValid(htup) {
        return InvalidOid;
    }
    opcform = GETSTRUCT(htup) as Form_pg_opclass;
    opcID = (*opcform).oid;
    ReleaseSysCache(htup);

    opcID
}

/*
 * CreateOpFamily
 *		Internal routine to make the catalog entry for a new operator family.
 *
 * Caller must have done permissions checks etc. already.
 */
unsafe fn CreateOpFamily(
    stmt: *mut CreateOpFamilyStmt,
    opfname: *const c_char,
    namespaceoid: Oid,
    amoid: Oid,
) -> ObjectAddress {
    pg_func!(CreateOpFamily);
    let opfamilyoid: Oid;
    let rel: Relation;
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_opfamily as usize] = [0; Natts_pg_opfamily as usize];
    let mut nulls: [bool; Natts_pg_opfamily as usize] = [false; Natts_pg_opfamily as usize];
    let mut opfName = MaybeUninit::<NameData>::uninit();
    let mut myself: ObjectAddress = uninit_address();
    let mut referenced: ObjectAddress = uninit_address();

    rel = table_open(OperatorFamilyRelationId as Oid, RowExclusiveLock);

    /*
     * Make sure there is no existing opfamily of this name (this is just to
     * give a more friendly error message than "duplicate key").
     */
    if SearchSysCacheExists3(
        OPFAMILYAMNAMENSP,
        ObjectIdGetDatum(amoid),
        CStringGetDatum(opfname),
        ObjectIdGetDatum(namespaceoid),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "operator family \"%s\" for access method \"%s\" already exists",
                opfname,
                (*stmt).amname
            )
        );
    }

    /*
     * Okay, let's create the pg_opfamily entry.
     */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );

    opfamilyoid = GetNewOidWithIndex(
        rel,
        OpfamilyOidIndexId as Oid,
        Anum_pg_opfamily_oid as AttrNumber,
    );
    values[(Anum_pg_opfamily_oid - 1) as usize] = ObjectIdGetDatum(opfamilyoid);
    values[(Anum_pg_opfamily_opfmethod - 1) as usize] = ObjectIdGetDatum(amoid);
    namestrcpy(opfName.as_mut_ptr(), opfname);
    values[(Anum_pg_opfamily_opfname - 1) as usize] = NameGetDatum(opfName.as_ptr());
    values[(Anum_pg_opfamily_opfnamespace - 1) as usize] = ObjectIdGetDatum(namespaceoid);
    values[(Anum_pg_opfamily_opfowner - 1) as usize] = ObjectIdGetDatum(GetUserId());

    tup = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tup);

    heap_freetuple(tup);

    /*
     * Create dependencies for the opfamily proper.
     */
    myself.classId = OperatorFamilyRelationId as Oid;
    myself.objectId = opfamilyoid;
    myself.objectSubId = 0;

    /* dependency on access method */
    referenced.classId = AccessMethodRelationId as Oid;
    referenced.objectId = amoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_AUTO);

    /* dependency on namespace */
    referenced.classId = NamespaceRelationId as Oid;
    referenced.objectId = namespaceoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* dependency on owner */
    recordDependencyOnOwner(OperatorFamilyRelationId as Oid, opfamilyoid, GetUserId());

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Report the new operator family to possibly interested event triggers */
    EventTriggerCollectSimpleCommand(myself, InvalidObjectAddress, stmt as *const Node);

    /* Post creation hook for new operator family */
    InvokeObjectPostCreateHook(OperatorFamilyRelationId as Oid, opfamilyoid, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * DefineOpClass
 *		Define a new index operator class.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineOpClass(stmt: *mut CreateOpClassStmt) -> ObjectAddress {
    pg_func!(DefineOpClass);
    /* uninitialized in the C; QualifiedNameGetCreationNamespace() sets it */
    let mut opcname: *mut c_char = null_mut(); /* name of opclass we're creating */
    let amoid: Oid; /* our AM's oid */
    let typeoid: Oid; /* indexable datatype oid */
    let mut storageoid: Oid; /* storage datatype oid, if any */
    let namespaceoid: Oid; /* namespace to create opclass in */
    let opfamilyoid: Oid; /* oid of containing opfamily */
    let opclassoid: Oid; /* oid of opclass we create */
    let mut maxOpNumber: c_int; /* amstrategies value */
    let optsProcNumber: c_int; /* amoptsprocnum value */
    let maxProcNumber: c_int; /* amsupport value */
    let amstorage: bool; /* amstorage flag */
    let mut isDefault: bool = (*stmt).isDefault;
    let mut operators: *mut List; /* OpFamilyMember list for operators */
    let mut procedures: *mut List; /* OpFamilyMember list for support procs */
    let mut l: *mut ListCell;
    let rel: Relation;
    let mut tup: HeapTuple;
    let amform: Form_pg_am;
    let amroutine: *const IndexAmRoutine;
    let mut values: [Datum; Natts_pg_opclass as usize] = [0; Natts_pg_opclass as usize];
    let mut nulls: [bool; Natts_pg_opclass as usize] = [false; Natts_pg_opclass as usize];
    let aclresult: AclResult;
    let mut opcName = MaybeUninit::<NameData>::uninit();
    let mut myself: ObjectAddress = uninit_address();
    let mut referenced: ObjectAddress = uninit_address();

    /* Convert list of names to a name and namespace */
    namespaceoid = QualifiedNameGetCreationNamespace((*stmt).opclassname, &raw mut opcname);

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

    /* Get necessary info about access method */
    tup = SearchSysCache1(AMNAME, CStringGetDatum((*stmt).amname));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("access method \"%s\" does not exist", (*stmt).amname)
        );
    }

    amform = GETSTRUCT(tup) as Form_pg_am;
    amoid = (*amform).oid;
    amroutine = GetIndexAmRoutineByAmId(amoid, false);
    ReleaseSysCache(tup);

    maxOpNumber = (*amroutine).amstrategies as c_int;
    /* if amstrategies is zero, just enforce that op numbers fit in int16 */
    if maxOpNumber <= 0 {
        maxOpNumber = SHRT_MAX;
    }
    maxProcNumber = (*amroutine).amsupport as c_int;
    optsProcNumber = (*amroutine).amoptsprocnum as c_int;
    amstorage = (*amroutine).amstorage;

    /* XXX Should we make any privilege check against the AM? */

    /*
     * The question of appropriate permissions for CREATE OPERATOR CLASS is
     * interesting.  Creating an opclass is tantamount to granting public
     * execute access on the functions involved, since the index machinery
     * generally does not check access permission before using the functions.
     * A minimum expectation therefore is that the caller have execute
     * privilege with grant option.  Since we don't have a way to make the
     * opclass go away if the grant option is revoked, we choose instead to
     * require ownership of the functions.  It's also not entirely clear what
     * permissions should be required on the datatype, but ownership seems
     * like a safe choice.
     *
     * Currently, we require superuser privileges to create an opclass. This
     * seems necessary because we have no way to validate that the offered set
     * of operators and functions are consistent with the AM's expectations.
     * It would be nice to provide such a check someday, if it can be done
     * without solving the halting problem :-(
     *
     * XXX re-enable NOT_USED code sections below if you remove this test.
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to create an operator class")
        );
    }

    /* Look up the datatype */
    typeoid = typenameTypeId(null_mut(), (*stmt).datatype);

    #[cfg(NOT_USED)]
    {
        /* XXX this is unnecessary given the superuser check above */
        /* Check we have ownership of the datatype */
        if !object_ownercheck(TypeRelationId as Oid, typeoid, GetUserId()) {
            aclcheck_error_type(ACLCHECK_NOT_OWNER, typeoid);
        }
    }

    /*
     * Look up the containing operator family, or create one if FAMILY option
     * was omitted and there's not a match already.
     */
    if !(*stmt).opfamilyname.is_null() {
        opfamilyoid = get_opfamily_oid(amoid, (*stmt).opfamilyname, false);
    } else {
        /* Lookup existing family of same name and namespace */
        tup = SearchSysCache3(
            OPFAMILYAMNAMENSP,
            ObjectIdGetDatum(amoid),
            PointerGetDatum(opcname as *const c_void),
            ObjectIdGetDatum(namespaceoid),
        );
        if HeapTupleIsValid(tup) {
            opfamilyoid = (*(GETSTRUCT(tup) as Form_pg_opfamily)).oid;

            /*
             * XXX given the superuser check above, there's no need for an
             * ownership check here
             */
            ReleaseSysCache(tup);
        } else {
            let opfstmt: *mut CreateOpFamilyStmt;
            let tmpAddr: ObjectAddress;

            opfstmt = makeNode::<CreateOpFamilyStmt>(T_CreateOpFamilyStmt);
            (*opfstmt).opfamilyname = (*stmt).opclassname;
            (*opfstmt).amname = (*stmt).amname;

            /*
             * Create it ... again no need for more permissions ...
             */
            tmpAddr = CreateOpFamily(opfstmt, opcname, namespaceoid, amoid);
            opfamilyoid = tmpAddr.objectId;
        }
    }

    operators = NIL;
    procedures = NIL;

    /* Storage datatype is optional */
    storageoid = InvalidOid;

    /*
     * Scan the "items" list to obtain additional info.
     */
    foreach!(l, (*stmt).items, {
        let item: *mut CreateOpClassItem = lfirst_node::<CreateOpClassItem>(T_CreateOpClassItem, l);
        let operOid: Oid;
        let funcOid: Oid;
        let sortfamilyOid: Oid;
        let member: *mut OpFamilyMember;

        match (*item).itemtype {
            OPCLASS_ITEM_OPERATOR => {
                if (*item).number <= 0 || (*item).number > maxOpNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "invalid operator number %d, must be between 1 and %d",
                            (*item).number,
                            maxOpNumber
                        )
                    );
                }
                if (*(*item).name).objargs != NIL {
                    operOid = LookupOperWithArgs((*item).name, false);
                } else {
                    /* Default to binary op on input datatype */
                    operOid = LookupOperName(
                        null_mut(),
                        (*(*item).name).objname,
                        typeoid,
                        typeoid,
                        false,
                        -1,
                    );
                }

                if !(*item).order_family.is_null() {
                    sortfamilyOid =
                        get_opfamily_oid(BTREE_AM_OID as Oid, (*item).order_family, false);
                } else {
                    sortfamilyOid = InvalidOid;
                }

                #[cfg(NOT_USED)]
                {
                    /* XXX this is unnecessary given the superuser check above */
                    /* Caller must own operator and its underlying function */
                    if !object_ownercheck(OperatorRelationId as Oid, operOid, GetUserId()) {
                        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_OPERATOR, get_opname(operOid));
                    }
                    funcOid = get_opcode(operOid);
                    if !object_ownercheck(ProcedureRelationId as Oid, funcOid, GetUserId()) {
                        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION, get_func_name(funcOid));
                    }
                }

                /* Save the info */
                member = palloc0_object::<OpFamilyMember>();
                (*member).is_func = false;
                (*member).object = operOid;
                (*member).number = (*item).number;
                (*member).sortfamily = sortfamilyOid;
                assignOperTypes(member, amoid, typeoid);
                addFamilyMember(&raw mut operators, member);
            }
            OPCLASS_ITEM_FUNCTION => {
                if (*item).number <= 0 || (*item).number > maxProcNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "invalid function number %d, must be between 1 and %d",
                            (*item).number,
                            maxProcNumber
                        )
                    );
                }
                funcOid = LookupFuncWithArgs(OBJECT_FUNCTION, (*item).name, false);
                #[cfg(NOT_USED)]
                {
                    /* XXX this is unnecessary given the superuser check above */
                    /* Caller must own function */
                    if !object_ownercheck(ProcedureRelationId as Oid, funcOid, GetUserId()) {
                        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION, get_func_name(funcOid));
                    }
                }
                /* Save the info */
                member = palloc0_object::<OpFamilyMember>();
                (*member).is_func = true;
                (*member).object = funcOid;
                (*member).number = (*item).number;

                /* allow overriding of the function's actual arg types */
                if !(*item).class_args.is_null() {
                    processTypesSpec(
                        (*item).class_args,
                        &raw mut (*member).lefttype,
                        &raw mut (*member).righttype,
                    );
                }

                assignProcTypes(member, amoid, typeoid, optsProcNumber);
                addFamilyMember(&raw mut procedures, member);
            }
            OPCLASS_ITEM_STORAGETYPE => {
                if OidIsValid(storageoid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("storage type specified more than once")
                    );
                }
                storageoid = typenameTypeId(null_mut(), (*item).storedtype);

                #[cfg(NOT_USED)]
                {
                    /* XXX this is unnecessary given the superuser check above */
                    /* Check we have ownership of the datatype */
                    if !object_ownercheck(TypeRelationId as Oid, storageoid, GetUserId()) {
                        aclcheck_error_type(ACLCHECK_NOT_OWNER, storageoid);
                    }
                }
            }
            _ => {
                elog!(ERROR, "unrecognized item type: %d", (*item).itemtype);
            }
        }
    });

    /*
     * If storagetype is specified, make sure it's legal.
     */
    if OidIsValid(storageoid) {
        /* Just drop the spec if same as column datatype */
        if storageoid == typeoid {
            storageoid = InvalidOid;
        } else if !amstorage {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "storage type cannot be different from data type for access method \"%s\"",
                    (*stmt).amname
                )
            );
        }
    }

    rel = table_open(OperatorClassRelationId as Oid, RowExclusiveLock);

    /*
     * Make sure there is no existing opclass of this name (this is just to
     * give a more friendly error message than "duplicate key").
     */
    if SearchSysCacheExists3(
        CLAAMNAMENSP,
        ObjectIdGetDatum(amoid),
        CStringGetDatum(opcname),
        ObjectIdGetDatum(namespaceoid),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "operator class \"%s\" for access method \"%s\" already exists",
                opcname,
                (*stmt).amname
            )
        );
    }

    /*
     * HACK: if we're trying to create btree_gist's gist_inet_ops or
     * gist_cidr_ops during a binary upgrade, avoid failure in the next stanza
     * by silently making the new opclass non-default.  Without this kluge, we
     * would fail to upgrade databases containing pre-1.9 versions of
     * contrib/btree_gist.  We can remove it sometime in the far future when
     * we don't expect any such databases to exist.  (The result of this hack
     * is that the installed version of btree_gist will approximate btree_gist
     * 1.9, how closely depending on whether it's 1.8 or something older.
     * ALTER EXTENSION UPDATE can be used to bring it up to real 1.9.)
     */
    if isDefault && IsBinaryUpgrade {
        if amoid == GIST_AM_OID as Oid
            && ((typeoid == INETOID as Oid && strcmp(opcname, c"gist_inet_ops".as_ptr()) == 0)
                || (typeoid == CIDROID as Oid && strcmp(opcname, c"gist_cidr_ops".as_ptr()) == 0))
        {
            isDefault = false;
        }
    }

    /*
     * If we are creating a default opclass, check there isn't one already.
     * (Note we do not restrict this test to visible opclasses; this ensures
     * that typcache.c can find unique solutions to its questions.)
     */
    if isDefault {
        let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;

        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_opclass_opcmethod as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(amoid),
        );

        scan = systable_beginscan(
            rel,
            OpclassAmNameNspIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr().cast::<ScanKeyData>(),
        );

        loop {
            tup = systable_getnext(scan);
            if !HeapTupleIsValid(tup) {
                break;
            }
            let opclass: Form_pg_opclass = GETSTRUCT(tup) as Form_pg_opclass;

            if (*opclass).opcintype == typeoid && (*opclass).opcdefault {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_OBJECT),
                    errmsg!(
                        "could not make operator class \"%s\" be default for type %s",
                        opcname,
                        TypeNameToString((*stmt).datatype)
                    ),
                    errdetail!(
                        "Operator class \"%s\" already is the default.",
                        NameStr(&raw const (*opclass).opcname)
                    )
                );
            }
        }

        systable_endscan(scan);
    }

    /*
     * Okay, let's create the pg_opclass entry.
     */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );

    opclassoid = GetNewOidWithIndex(
        rel,
        OpclassOidIndexId as Oid,
        Anum_pg_opclass_oid as AttrNumber,
    );
    values[(Anum_pg_opclass_oid - 1) as usize] = ObjectIdGetDatum(opclassoid);
    values[(Anum_pg_opclass_opcmethod - 1) as usize] = ObjectIdGetDatum(amoid);
    namestrcpy(opcName.as_mut_ptr(), opcname);
    values[(Anum_pg_opclass_opcname - 1) as usize] = NameGetDatum(opcName.as_ptr());
    values[(Anum_pg_opclass_opcnamespace - 1) as usize] = ObjectIdGetDatum(namespaceoid);
    values[(Anum_pg_opclass_opcowner - 1) as usize] = ObjectIdGetDatum(GetUserId());
    values[(Anum_pg_opclass_opcfamily - 1) as usize] = ObjectIdGetDatum(opfamilyoid);
    values[(Anum_pg_opclass_opcintype - 1) as usize] = ObjectIdGetDatum(typeoid);
    values[(Anum_pg_opclass_opcdefault - 1) as usize] = BoolGetDatum(isDefault);
    values[(Anum_pg_opclass_opckeytype - 1) as usize] = ObjectIdGetDatum(storageoid);

    tup = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tup);

    heap_freetuple(tup);

    /*
     * Now that we have the opclass OID, set up default dependency info for
     * the pg_amop and pg_amproc entries.  Historically, CREATE OPERATOR CLASS
     * has created hard dependencies on the opclass, so that's what we use.
     */
    foreach!(l, operators, {
        let op: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;

        (*op).ref_is_hard = true;
        (*op).ref_is_family = false;
        (*op).refobjid = opclassoid;
    });
    foreach!(l, procedures, {
        let proc_: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;

        (*proc_).ref_is_hard = true;
        (*proc_).ref_is_family = false;
        (*proc_).refobjid = opclassoid;
    });

    /*
     * Let the index AM editorialize on the dependency choices.  It could also
     * do further validation on the operators and functions, if it likes.
     */
    if (*amroutine).amadjustmembers.is_some() {
        (*amroutine).amadjustmembers.unwrap_unchecked()(
            opfamilyoid,
            opclassoid,
            operators,
            procedures,
        );
    }

    /*
     * Now add tuples to pg_amop and pg_amproc tying in the operators and
     * functions.  Dependencies on them are inserted, too.
     */
    storeOperators((*stmt).opfamilyname, amoid, opfamilyoid, operators, false);
    storeProcedures((*stmt).opfamilyname, amoid, opfamilyoid, procedures, false);

    /* let event triggers know what happened */
    EventTriggerCollectCreateOpClass(stmt, opclassoid, operators, procedures);

    /*
     * Create dependencies for the opclass proper.  Note: we do not need a
     * dependency link to the AM, because that exists through the opfamily.
     */
    myself.classId = OperatorClassRelationId as Oid;
    myself.objectId = opclassoid;
    myself.objectSubId = 0;

    /* dependency on namespace */
    referenced.classId = NamespaceRelationId as Oid;
    referenced.objectId = namespaceoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* dependency on opfamily */
    referenced.classId = OperatorFamilyRelationId as Oid;
    referenced.objectId = opfamilyoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_AUTO);

    /* dependency on indexed datatype */
    referenced.classId = TypeRelationId as Oid;
    referenced.objectId = typeoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* dependency on storage datatype */
    if OidIsValid(storageoid) {
        referenced.classId = TypeRelationId as Oid;
        referenced.objectId = storageoid;
        referenced.objectSubId = 0;
        recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);
    }

    /* dependency on owner */
    recordDependencyOnOwner(OperatorClassRelationId as Oid, opclassoid, GetUserId());

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new operator class */
    InvokeObjectPostCreateHook(OperatorClassRelationId as Oid, opclassoid, 0);

    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * DefineOpFamily
 *		Define a new index operator family.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineOpFamily(stmt: *mut CreateOpFamilyStmt) -> ObjectAddress {
    pg_func!(DefineOpFamily);
    /* uninitialized in the C; QualifiedNameGetCreationNamespace() sets it */
    let mut opfname: *mut c_char = null_mut(); /* name of opfamily we're creating */
    let amoid: Oid; /* our AM's oid */
    let namespaceoid: Oid; /* namespace to create opfamily in */
    let aclresult: AclResult;

    /* Convert list of names to a name and namespace */
    namespaceoid = QualifiedNameGetCreationNamespace((*stmt).opfamilyname, &raw mut opfname);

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

    /* Get access method OID, throwing an error if it doesn't exist. */
    amoid = get_index_am_oid((*stmt).amname, false);

    /* XXX Should we make any privilege check against the AM? */

    /*
     * Currently, we require superuser privileges to create an opfamily. See
     * comments in DefineOpClass.
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to create an operator family")
        );
    }

    /* Insert pg_opfamily catalog entry */
    CreateOpFamily(stmt, opfname, namespaceoid, amoid)
}

/*
 * AlterOpFamily
 *		Add or remove operators/procedures within an existing operator family.
 *
 * Note: this implements only ALTER OPERATOR FAMILY ... ADD/DROP.  Some
 * other commands called ALTER OPERATOR FAMILY exist, but go through
 * different code paths.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterOpFamily(stmt: *mut AlterOpFamilyStmt) -> Oid {
    pg_func!(AlterOpFamily);
    let amoid: Oid; /* our AM's oid */
    let opfamilyoid: Oid; /* oid of opfamily */
    let mut maxOpNumber: c_int; /* amstrategies value */
    let optsProcNumber: c_int; /* amoptsprocnum value */
    let maxProcNumber: c_int; /* amsupport value */
    let tup: HeapTuple;
    let amform: Form_pg_am;
    let amroutine: *const IndexAmRoutine;

    /* Get necessary info about access method */
    tup = SearchSysCache1(AMNAME, CStringGetDatum((*stmt).amname));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("access method \"%s\" does not exist", (*stmt).amname)
        );
    }

    amform = GETSTRUCT(tup) as Form_pg_am;
    amoid = (*amform).oid;
    amroutine = GetIndexAmRoutineByAmId(amoid, false);
    ReleaseSysCache(tup);

    maxOpNumber = (*amroutine).amstrategies as c_int;
    /* if amstrategies is zero, just enforce that op numbers fit in int16 */
    if maxOpNumber <= 0 {
        maxOpNumber = SHRT_MAX;
    }
    maxProcNumber = (*amroutine).amsupport as c_int;
    optsProcNumber = (*amroutine).amoptsprocnum as c_int;

    /* XXX Should we make any privilege check against the AM? */

    /* Look up the opfamily */
    opfamilyoid = get_opfamily_oid(amoid, (*stmt).opfamilyname, false);

    /*
     * Currently, we require superuser privileges to alter an opfamily.
     *
     * XXX re-enable NOT_USED code sections below if you remove this test.
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to alter an operator family")
        );
    }

    /*
     * ADD and DROP cases need separate code from here on down.
     */
    if (*stmt).isDrop {
        AlterOpFamilyDrop(
            stmt,
            amoid,
            opfamilyoid,
            maxOpNumber,
            maxProcNumber,
            (*stmt).items,
        );
    } else {
        AlterOpFamilyAdd(
            stmt,
            amoid,
            opfamilyoid,
            maxOpNumber,
            maxProcNumber,
            optsProcNumber,
            (*stmt).items,
        );
    }

    opfamilyoid
}

/*
 * ADD part of ALTER OP FAMILY
 */
#[allow(clippy::too_many_arguments)]
unsafe fn AlterOpFamilyAdd(
    stmt: *mut AlterOpFamilyStmt,
    amoid: Oid,
    opfamilyoid: Oid,
    maxOpNumber: c_int,
    maxProcNumber: c_int,
    optsProcNumber: c_int,
    items: *mut List,
) {
    pg_func!(AlterOpFamilyAdd);
    let amroutine: *const IndexAmRoutine = GetIndexAmRoutineByAmId(amoid, false);
    let mut operators: *mut List; /* OpFamilyMember list for operators */
    let mut procedures: *mut List; /* OpFamilyMember list for support procs */
    let mut l: *mut ListCell;

    operators = NIL;
    procedures = NIL;

    /*
     * Scan the "items" list to obtain additional info.
     */
    foreach!(l, items, {
        let item: *mut CreateOpClassItem = lfirst_node::<CreateOpClassItem>(T_CreateOpClassItem, l);
        let operOid: Oid;
        let funcOid: Oid;
        let sortfamilyOid: Oid;
        let member: *mut OpFamilyMember;

        match (*item).itemtype {
            OPCLASS_ITEM_OPERATOR => {
                if (*item).number <= 0 || (*item).number > maxOpNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "invalid operator number %d, must be between 1 and %d",
                            (*item).number,
                            maxOpNumber
                        )
                    );
                }
                if (*(*item).name).objargs != NIL {
                    operOid = LookupOperWithArgs((*item).name, false);
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "operator argument types must be specified in ALTER OPERATOR FAMILY"
                        )
                    );
                    /* operOid = InvalidOid; keep compiler quiet: ereport!(ERROR) is `!` */
                }

                if !(*item).order_family.is_null() {
                    sortfamilyOid =
                        get_opfamily_oid(BTREE_AM_OID as Oid, (*item).order_family, false);
                } else {
                    sortfamilyOid = InvalidOid;
                }

                #[cfg(NOT_USED)]
                {
                    /* XXX this is unnecessary given the superuser check above */
                    /* Caller must own operator and its underlying function */
                    if !object_ownercheck(OperatorRelationId as Oid, operOid, GetUserId()) {
                        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_OPERATOR, get_opname(operOid));
                    }
                    funcOid = get_opcode(operOid);
                    if !object_ownercheck(ProcedureRelationId as Oid, funcOid, GetUserId()) {
                        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION, get_func_name(funcOid));
                    }
                }

                /* Save the info */
                member = palloc0_object::<OpFamilyMember>();
                (*member).is_func = false;
                (*member).object = operOid;
                (*member).number = (*item).number;
                (*member).sortfamily = sortfamilyOid;
                /* We can set up dependency fields immediately */
                /* Historically, ALTER ADD has created soft dependencies */
                (*member).ref_is_hard = false;
                (*member).ref_is_family = true;
                (*member).refobjid = opfamilyoid;
                assignOperTypes(member, amoid, InvalidOid);
                addFamilyMember(&raw mut operators, member);
            }
            OPCLASS_ITEM_FUNCTION => {
                if (*item).number <= 0 || (*item).number > maxProcNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "invalid function number %d, must be between 1 and %d",
                            (*item).number,
                            maxProcNumber
                        )
                    );
                }
                funcOid = LookupFuncWithArgs(OBJECT_FUNCTION, (*item).name, false);
                #[cfg(NOT_USED)]
                {
                    /* XXX this is unnecessary given the superuser check above */
                    /* Caller must own function */
                    if !object_ownercheck(ProcedureRelationId as Oid, funcOid, GetUserId()) {
                        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION, get_func_name(funcOid));
                    }
                }

                /* Save the info */
                member = palloc0_object::<OpFamilyMember>();
                (*member).is_func = true;
                (*member).object = funcOid;
                (*member).number = (*item).number;
                /* We can set up dependency fields immediately */
                /* Historically, ALTER ADD has created soft dependencies */
                (*member).ref_is_hard = false;
                (*member).ref_is_family = true;
                (*member).refobjid = opfamilyoid;

                /* allow overriding of the function's actual arg types */
                if !(*item).class_args.is_null() {
                    processTypesSpec(
                        (*item).class_args,
                        &raw mut (*member).lefttype,
                        &raw mut (*member).righttype,
                    );
                }

                assignProcTypes(member, amoid, InvalidOid, optsProcNumber);
                addFamilyMember(&raw mut procedures, member);
            }
            OPCLASS_ITEM_STORAGETYPE => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("STORAGE cannot be specified in ALTER OPERATOR FAMILY")
                );
            }
            _ => {
                elog!(ERROR, "unrecognized item type: %d", (*item).itemtype);
            }
        }
    });

    /*
     * Let the index AM editorialize on the dependency choices.  It could also
     * do further validation on the operators and functions, if it likes.
     */
    if (*amroutine).amadjustmembers.is_some() {
        (*amroutine).amadjustmembers.unwrap_unchecked()(
            opfamilyoid,
            InvalidOid, /* no specific opclass */
            operators,
            procedures,
        );
    }

    /*
     * Add tuples to pg_amop and pg_amproc tying in the operators and
     * functions.  Dependencies on them are inserted, too.
     */
    storeOperators((*stmt).opfamilyname, amoid, opfamilyoid, operators, true);
    storeProcedures((*stmt).opfamilyname, amoid, opfamilyoid, procedures, true);

    /* make information available to event triggers */
    EventTriggerCollectAlterOpFam(stmt, opfamilyoid, operators, procedures);
}

/*
 * DROP part of ALTER OP FAMILY
 */
#[allow(clippy::wildcard_in_or_patterns)] /* the C's case label falling through to default */
unsafe fn AlterOpFamilyDrop(
    stmt: *mut AlterOpFamilyStmt,
    amoid: Oid,
    opfamilyoid: Oid,
    maxOpNumber: c_int,
    maxProcNumber: c_int,
    items: *mut List,
) {
    pg_func!(AlterOpFamilyDrop);
    let mut operators: *mut List; /* OpFamilyMember list for operators */
    let mut procedures: *mut List; /* OpFamilyMember list for support procs */
    let mut l: *mut ListCell;

    operators = NIL;
    procedures = NIL;

    /*
     * Scan the "items" list to obtain additional info.
     */
    foreach!(l, items, {
        let item: *mut CreateOpClassItem = lfirst_node::<CreateOpClassItem>(T_CreateOpClassItem, l);
        /* uninitialized in the C; processTypesSpec() sets both */
        let mut lefttype: Oid = 0;
        let mut righttype: Oid = 0;
        let member: *mut OpFamilyMember;

        match (*item).itemtype {
            OPCLASS_ITEM_OPERATOR => {
                if (*item).number <= 0 || (*item).number > maxOpNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "invalid operator number %d, must be between 1 and %d",
                            (*item).number,
                            maxOpNumber
                        )
                    );
                }
                processTypesSpec((*item).class_args, &raw mut lefttype, &raw mut righttype);
                /* Save the info */
                member = palloc0_object::<OpFamilyMember>();
                (*member).is_func = false;
                (*member).number = (*item).number;
                (*member).lefttype = lefttype;
                (*member).righttype = righttype;
                addFamilyMember(&raw mut operators, member);
            }
            OPCLASS_ITEM_FUNCTION => {
                if (*item).number <= 0 || (*item).number > maxProcNumber {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "invalid function number %d, must be between 1 and %d",
                            (*item).number,
                            maxProcNumber
                        )
                    );
                }
                processTypesSpec((*item).class_args, &raw mut lefttype, &raw mut righttype);
                /* Save the info */
                member = palloc0_object::<OpFamilyMember>();
                (*member).is_func = true;
                (*member).number = (*item).number;
                (*member).lefttype = lefttype;
                (*member).righttype = righttype;
                addFamilyMember(&raw mut procedures, member);
            }
            /* OPCLASS_ITEM_STORAGETYPE falls through to default */
            OPCLASS_ITEM_STORAGETYPE | _ => {
                /* grammar prevents this from appearing */
                elog!(ERROR, "unrecognized item type: %d", (*item).itemtype);
            }
        }
    });

    /*
     * Remove tuples from pg_amop and pg_amproc.
     */
    dropOperators((*stmt).opfamilyname, amoid, opfamilyoid, operators);
    dropProcedures((*stmt).opfamilyname, amoid, opfamilyoid, procedures);

    /* make information available to event triggers */
    EventTriggerCollectAlterOpFam(stmt, opfamilyoid, operators, procedures);
}

/*
 * Deal with explicit arg types used in ALTER ADD/DROP
 */
unsafe fn processTypesSpec(args: *mut List, lefttype: *mut Oid, righttype: *mut Oid) {
    pg_func!(processTypesSpec);
    let mut typeName: *mut TypeName;

    Assert!(args != NIL);

    typeName = *linitial(args) as *mut TypeName;
    *lefttype = typenameTypeId(null_mut(), typeName);

    if list_length(args) > 1 {
        typeName = *lsecond(args) as *mut TypeName;
        *righttype = typenameTypeId(null_mut(), typeName);
    } else {
        *righttype = *lefttype;
    }

    if list_length(args) > 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("one or two argument types must be specified")
        );
    }
}

/*
 * Determine the lefttype/righttype to assign to an operator,
 * and do any validity checking we can manage.
 */
#[allow(unused_variables)] /* typeoid is unused, as in the C */
unsafe fn assignOperTypes(member: *mut OpFamilyMember, amoid: Oid, typeoid: Oid) {
    pg_func!(assignOperTypes);
    let optup: Operator;
    let opform: Form_pg_operator;

    /* Fetch the operator definition */
    optup = SearchSysCache1(OPEROID, ObjectIdGetDatum((*member).object));
    if !HeapTupleIsValid(optup) {
        elog!(
            ERROR,
            "cache lookup failed for operator %u",
            (*member).object
        );
    }
    opform = GETSTRUCT(optup) as Form_pg_operator;

    /*
     * Opfamily operators must be binary.
     */
    if (*opform).oprkind != b'b' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("index operators must be binary")
        );
    }

    if OidIsValid((*member).sortfamily) {
        /*
         * Ordering op, check index supports that.  (We could perhaps also
         * check that the operator returns a type supported by the sortfamily,
         * but that seems more trouble than it's worth here.  If it does not,
         * the operator will never be matchable to any ORDER BY clause, but no
         * worse consequences can ensue.  Also, trying to check that would
         * create an ordering hazard during dump/reload: it's possible that
         * the family has been created but not yet populated with the required
         * operators.)
         */
        if !(*GetIndexAmRoutineByAmId(amoid, false)).amcanorderbyop {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "access method \"%s\" does not support ordering operators",
                    get_am_name(amoid)
                )
            );
        }
    } else {
        /*
         * Search operators must return boolean.
         */
        if (*opform).oprresult != BOOLOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("index search operators must return boolean")
            );
        }
    }

    /*
     * If lefttype/righttype isn't specified, use the operator's input types
     */
    if !OidIsValid((*member).lefttype) {
        (*member).lefttype = (*opform).oprleft;
    }
    if !OidIsValid((*member).righttype) {
        (*member).righttype = (*opform).oprright;
    }

    ReleaseSysCache(optup);
}

/*
 * Determine the lefttype/righttype to assign to a support procedure,
 * and do any validity checking we can manage.
 */
unsafe fn assignProcTypes(
    member: *mut OpFamilyMember,
    amoid: Oid,
    typeoid: Oid,
    opclassOptsProcNum: c_int,
) {
    pg_func!(assignProcTypes);
    let proctup: HeapTuple;
    let procform: Form_pg_proc;

    /* Fetch the procedure definition */
    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum((*member).object));
    if !HeapTupleIsValid(proctup) {
        elog!(
            ERROR,
            "cache lookup failed for function %u",
            (*member).object
        );
    }
    procform = GETSTRUCT(proctup) as Form_pg_proc;

    /* Check the signature of the opclass options parsing function */
    if (*member).number == opclassOptsProcNum {
        if OidIsValid(typeoid) {
            if (OidIsValid((*member).lefttype) && (*member).lefttype != typeoid)
                || (OidIsValid((*member).righttype) && (*member).righttype != typeoid)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "associated data types for operator class options parsing functions must match opclass input type"
                    )
                );
            }
        } else if (*member).lefttype != (*member).righttype {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "left and right associated data types for operator class options parsing functions must match"
                )
            );
        }

        if (*procform).prorettype != VOIDOID as Oid
            || (*procform).pronargs != 1
            || proargtype(procform, 0) != INTERNALOID as Oid
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("invalid operator class options parsing function"),
                errhint!(
                    "Valid signature of operator class options parsing function is %s.",
                    c"(internal) RETURNS void".as_ptr()
                )
            );
        }
    }
    /*
     * Ordering comparison procs must be 2-arg procs returning int4.  Ordering
     * sortsupport procs must take internal and return void.  Ordering
     * in_range procs must be 5-arg procs returning bool.  Ordering equalimage
     * procs must take 1 arg and return bool.  Hashing support proc 1 must be
     * a 1-arg proc returning int4, while proc 2 must be a 2-arg proc
     * returning int8. Otherwise we don't know.
     */
    else if (*GetIndexAmRoutineByAmId(amoid, false)).amcanorder {
        if (*member).number == BTORDER_PROC {
            if (*procform).pronargs != 2 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering comparison functions must have two arguments")
                );
            }
            if (*procform).prorettype != INT4OID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering comparison functions must return integer")
                );
            }

            /*
             * If lefttype/righttype isn't specified, use the proc's input
             * types
             */
            if !OidIsValid((*member).lefttype) {
                (*member).lefttype = proargtype(procform, 0);
            }
            if !OidIsValid((*member).righttype) {
                (*member).righttype = proargtype(procform, 1);
            }
        } else if (*member).number == BTSORTSUPPORT_PROC {
            if (*procform).pronargs != 1 || proargtype(procform, 0) != INTERNALOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering sort support functions must accept type \"internal\"")
                );
            }
            if (*procform).prorettype != VOIDOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering sort support functions must return void")
                );
            }

            /*
             * Can't infer lefttype/righttype from proc, so use default rule
             */
        } else if (*member).number == BTINRANGE_PROC {
            if (*procform).pronargs != 5 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering in_range functions must have five arguments")
                );
            }
            if (*procform).prorettype != BOOLOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering in_range functions must return boolean")
                );
            }

            /*
             * If lefttype/righttype isn't specified, use the proc's input
             * types (we look at the test-value and offset arguments)
             */
            if !OidIsValid((*member).lefttype) {
                (*member).lefttype = proargtype(procform, 0);
            }
            if !OidIsValid((*member).righttype) {
                (*member).righttype = proargtype(procform, 2);
            }
        } else if (*member).number == BTEQUALIMAGE_PROC {
            if (*procform).pronargs != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering equal image functions must have one argument")
                );
            }
            if (*procform).prorettype != BOOLOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering equal image functions must return boolean")
                );
            }

            /*
             * pg_amproc functions are indexed by (lefttype, righttype), but
             * an equalimage function can only be called at CREATE INDEX time.
             * The same opclass opcintype OID is always used for lefttype and
             * righttype.  Providing a cross-type routine isn't sensible.
             * Reject cross-type ALTER OPERATOR FAMILY ...  ADD FUNCTION 4
             * statements here.
             */
            if (*member).lefttype != (*member).righttype {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("ordering equal image functions must not be cross-type")
                );
            }
        } else if (*member).number == BTSKIPSUPPORT_PROC {
            if (*procform).pronargs != 1 || proargtype(procform, 0) != INTERNALOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("btree skip support functions must accept type \"internal\"")
                );
            }
            if (*procform).prorettype != VOIDOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("btree skip support functions must return void")
                );
            }

            /*
             * pg_amproc functions are indexed by (lefttype, righttype), but a
             * skip support function doesn't make sense in cross-type
             * scenarios.  The same opclass opcintype OID is always used for
             * lefttype and righttype.  Providing a cross-type routine isn't
             * sensible.  Reject cross-type ALTER OPERATOR FAMILY ...  ADD
             * FUNCTION 6 statements here.
             */
            if (*member).lefttype != (*member).righttype {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("btree skip support functions must not be cross-type")
                );
            }
        }
    } else if (*GetIndexAmRoutineByAmId(amoid, false)).amcanhash {
        if (*member).number == HASHSTANDARD_PROC {
            if (*procform).pronargs != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("hash function 1 must have one argument")
                );
            }
            if (*procform).prorettype != INT4OID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("hash function 1 must return integer")
                );
            }
        } else if (*member).number == HASHEXTENDED_PROC {
            if (*procform).pronargs != 2 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("hash function 2 must have two arguments")
                );
            }
            if (*procform).prorettype != INT8OID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("hash function 2 must return bigint")
                );
            }
        }

        /*
         * If lefttype/righttype isn't specified, use the proc's input type
         */
        if !OidIsValid((*member).lefttype) {
            (*member).lefttype = proargtype(procform, 0);
        }
        if !OidIsValid((*member).righttype) {
            (*member).righttype = proargtype(procform, 0);
        }
    }

    /*
     * The default in CREATE OPERATOR CLASS is to use the class' opcintype as
     * lefttype and righttype.  In CREATE or ALTER OPERATOR FAMILY, opcintype
     * isn't available, so make the user specify the types.
     */
    if !OidIsValid((*member).lefttype) {
        (*member).lefttype = typeoid;
    }
    if !OidIsValid((*member).righttype) {
        (*member).righttype = typeoid;
    }

    if !OidIsValid((*member).lefttype) || !OidIsValid((*member).righttype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("associated data types must be specified for index support function")
        );
    }

    ReleaseSysCache(proctup);
}

/*
 * Add a new family member to the appropriate list, after checking for
 * duplicated strategy or proc number.
 */
unsafe fn addFamilyMember(list: *mut *mut List, member: *mut OpFamilyMember) {
    pg_func!(addFamilyMember);
    let mut l: *mut ListCell;

    foreach!(l, *list, {
        let old: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;

        if (*old).number == (*member).number
            && (*old).lefttype == (*member).lefttype
            && (*old).righttype == (*member).righttype
        {
            if (*member).is_func {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "function number %d for (%s,%s) appears more than once",
                        (*member).number,
                        format_type_be((*member).lefttype),
                        format_type_be((*member).righttype)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator number %d for (%s,%s) appears more than once",
                        (*member).number,
                        format_type_be((*member).lefttype),
                        format_type_be((*member).righttype)
                    )
                );
            }
        }
    });
    *list = lappend(*list, member as *mut c_void);
}

/*
 * Dump the operators to pg_amop
 *
 * We also make dependency entries in pg_depend for the pg_amop entries.
 */
unsafe fn storeOperators(
    opfamilyname: *mut List,
    amoid: Oid,
    opfamilyoid: Oid,
    operators: *mut List,
    isAdd: bool,
) {
    pg_func!(storeOperators);
    let rel: Relation;
    let mut values: [Datum; Natts_pg_amop as usize] = [0; Natts_pg_amop as usize];
    let mut nulls: [bool; Natts_pg_amop as usize] = [false; Natts_pg_amop as usize];
    let mut tup: HeapTuple;
    let mut entryoid: Oid;
    let mut myself: ObjectAddress = uninit_address();
    let mut referenced: ObjectAddress = uninit_address();
    let mut l: *mut ListCell;

    rel = table_open(AccessMethodOperatorRelationId as Oid, RowExclusiveLock);

    foreach!(l, operators, {
        let op: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;
        let oppurpose: c_char;

        /*
         * If adding to an existing family, check for conflict with an
         * existing pg_amop entry (just to give a nicer error message)
         */
        if isAdd
            && SearchSysCacheExists4(
                AMOPSTRATEGY,
                ObjectIdGetDatum(opfamilyoid),
                ObjectIdGetDatum((*op).lefttype),
                ObjectIdGetDatum((*op).righttype),
                Int16GetDatum((*op).number as int16),
            )
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "operator %d(%s,%s) already exists in operator family \"%s\"",
                    (*op).number,
                    format_type_be((*op).lefttype),
                    format_type_be((*op).righttype),
                    NameListToString(opfamilyname)
                )
            );
        }

        oppurpose = if OidIsValid((*op).sortfamily) {
            AMOP_ORDER
        } else {
            AMOP_SEARCH
        } as c_char;

        /* Create the pg_amop entry */
        memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );

        entryoid = GetNewOidWithIndex(
            rel,
            AccessMethodOperatorOidIndexId as Oid,
            Anum_pg_amop_oid as AttrNumber,
        );
        values[(Anum_pg_amop_oid - 1) as usize] = ObjectIdGetDatum(entryoid);
        values[(Anum_pg_amop_amopfamily - 1) as usize] = ObjectIdGetDatum(opfamilyoid);
        values[(Anum_pg_amop_amoplefttype - 1) as usize] = ObjectIdGetDatum((*op).lefttype);
        values[(Anum_pg_amop_amoprighttype - 1) as usize] = ObjectIdGetDatum((*op).righttype);
        values[(Anum_pg_amop_amopstrategy - 1) as usize] = Int16GetDatum((*op).number as int16);
        values[(Anum_pg_amop_amoppurpose - 1) as usize] = CharGetDatum(oppurpose);
        values[(Anum_pg_amop_amopopr - 1) as usize] = ObjectIdGetDatum((*op).object);
        values[(Anum_pg_amop_amopmethod - 1) as usize] = ObjectIdGetDatum(amoid);
        values[(Anum_pg_amop_amopsortfamily - 1) as usize] = ObjectIdGetDatum((*op).sortfamily);

        tup = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

        CatalogTupleInsert(rel, tup);

        heap_freetuple(tup);

        /* Make its dependencies */
        myself.classId = AccessMethodOperatorRelationId as Oid;
        myself.objectId = entryoid;
        myself.objectSubId = 0;

        referenced.classId = OperatorRelationId as Oid;
        referenced.objectId = (*op).object;
        referenced.objectSubId = 0;

        /* see comments in amapi.h about dependency strength */
        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            if (*op).ref_is_hard {
                DEPENDENCY_NORMAL
            } else {
                DEPENDENCY_AUTO
            },
        );

        referenced.classId = if (*op).ref_is_family {
            OperatorFamilyRelationId
        } else {
            OperatorClassRelationId
        } as Oid;
        referenced.objectId = (*op).refobjid;
        referenced.objectSubId = 0;

        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            if (*op).ref_is_hard {
                DEPENDENCY_INTERNAL
            } else {
                DEPENDENCY_AUTO
            },
        );

        if typeDepNeeded((*op).lefttype, op) {
            referenced.classId = TypeRelationId as Oid;
            referenced.objectId = (*op).lefttype;
            referenced.objectSubId = 0;

            /* see comments in amapi.h about dependency strength */
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                if (*op).ref_is_hard {
                    DEPENDENCY_NORMAL
                } else {
                    DEPENDENCY_AUTO
                },
            );
        }

        if (*op).lefttype != (*op).righttype && typeDepNeeded((*op).righttype, op) {
            referenced.classId = TypeRelationId as Oid;
            referenced.objectId = (*op).righttype;
            referenced.objectSubId = 0;

            /* see comments in amapi.h about dependency strength */
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                if (*op).ref_is_hard {
                    DEPENDENCY_NORMAL
                } else {
                    DEPENDENCY_AUTO
                },
            );
        }

        /* A search operator also needs a dep on the referenced opfamily */
        if OidIsValid((*op).sortfamily) {
            referenced.classId = OperatorFamilyRelationId as Oid;
            referenced.objectId = (*op).sortfamily;
            referenced.objectSubId = 0;

            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                if (*op).ref_is_hard {
                    DEPENDENCY_NORMAL
                } else {
                    DEPENDENCY_AUTO
                },
            );
        }

        /* Post create hook of this access method operator */
        InvokeObjectPostCreateHook(AccessMethodOperatorRelationId as Oid, entryoid, 0);
    });

    table_close(rel, RowExclusiveLock);
}

/*
 * Dump the procedures (support routines) to pg_amproc
 *
 * We also make dependency entries in pg_depend for the pg_amproc entries.
 */
#[allow(unused_variables)] /* amoid is unused, as in the C */
unsafe fn storeProcedures(
    opfamilyname: *mut List,
    amoid: Oid,
    opfamilyoid: Oid,
    procedures: *mut List,
    isAdd: bool,
) {
    pg_func!(storeProcedures);
    let rel: Relation;
    let mut values: [Datum; Natts_pg_amproc as usize] = [0; Natts_pg_amproc as usize];
    let mut nulls: [bool; Natts_pg_amproc as usize] = [false; Natts_pg_amproc as usize];
    let mut tup: HeapTuple;
    let mut entryoid: Oid;
    let mut myself: ObjectAddress = uninit_address();
    let mut referenced: ObjectAddress = uninit_address();
    let mut l: *mut ListCell;

    rel = table_open(AccessMethodProcedureRelationId as Oid, RowExclusiveLock);

    foreach!(l, procedures, {
        let proc_: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;

        /*
         * If adding to an existing family, check for conflict with an
         * existing pg_amproc entry (just to give a nicer error message)
         */
        if isAdd
            && SearchSysCacheExists4(
                AMPROCNUM,
                ObjectIdGetDatum(opfamilyoid),
                ObjectIdGetDatum((*proc_).lefttype),
                ObjectIdGetDatum((*proc_).righttype),
                Int16GetDatum((*proc_).number as int16),
            )
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "function %d(%s,%s) already exists in operator family \"%s\"",
                    (*proc_).number,
                    format_type_be((*proc_).lefttype),
                    format_type_be((*proc_).righttype),
                    NameListToString(opfamilyname)
                )
            );
        }

        /* Create the pg_amproc entry */
        memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );

        entryoid = GetNewOidWithIndex(
            rel,
            AccessMethodProcedureOidIndexId as Oid,
            Anum_pg_amproc_oid as AttrNumber,
        );
        values[(Anum_pg_amproc_oid - 1) as usize] = ObjectIdGetDatum(entryoid);
        values[(Anum_pg_amproc_amprocfamily - 1) as usize] = ObjectIdGetDatum(opfamilyoid);
        values[(Anum_pg_amproc_amproclefttype - 1) as usize] = ObjectIdGetDatum((*proc_).lefttype);
        values[(Anum_pg_amproc_amprocrighttype - 1) as usize] =
            ObjectIdGetDatum((*proc_).righttype);
        values[(Anum_pg_amproc_amprocnum - 1) as usize] = Int16GetDatum((*proc_).number as int16);
        values[(Anum_pg_amproc_amproc - 1) as usize] = ObjectIdGetDatum((*proc_).object);

        tup = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

        CatalogTupleInsert(rel, tup);

        heap_freetuple(tup);

        /* Make its dependencies */
        myself.classId = AccessMethodProcedureRelationId as Oid;
        myself.objectId = entryoid;
        myself.objectSubId = 0;

        referenced.classId = ProcedureRelationId as Oid;
        referenced.objectId = (*proc_).object;
        referenced.objectSubId = 0;

        /* see comments in amapi.h about dependency strength */
        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            if (*proc_).ref_is_hard {
                DEPENDENCY_NORMAL
            } else {
                DEPENDENCY_AUTO
            },
        );

        referenced.classId = if (*proc_).ref_is_family {
            OperatorFamilyRelationId
        } else {
            OperatorClassRelationId
        } as Oid;
        referenced.objectId = (*proc_).refobjid;
        referenced.objectSubId = 0;

        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            if (*proc_).ref_is_hard {
                DEPENDENCY_INTERNAL
            } else {
                DEPENDENCY_AUTO
            },
        );

        if typeDepNeeded((*proc_).lefttype, proc_) {
            referenced.classId = TypeRelationId as Oid;
            referenced.objectId = (*proc_).lefttype;
            referenced.objectSubId = 0;

            /* see comments in amapi.h about dependency strength */
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                if (*proc_).ref_is_hard {
                    DEPENDENCY_NORMAL
                } else {
                    DEPENDENCY_AUTO
                },
            );
        }

        if (*proc_).lefttype != (*proc_).righttype && typeDepNeeded((*proc_).righttype, proc_) {
            referenced.classId = TypeRelationId as Oid;
            referenced.objectId = (*proc_).righttype;
            referenced.objectSubId = 0;

            /* see comments in amapi.h about dependency strength */
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                if (*proc_).ref_is_hard {
                    DEPENDENCY_NORMAL
                } else {
                    DEPENDENCY_AUTO
                },
            );
        }

        /* Post create hook of access method procedure */
        InvokeObjectPostCreateHook(AccessMethodProcedureRelationId as Oid, entryoid, 0);
    });

    table_close(rel, RowExclusiveLock);
}

/*
 * Detect whether a pg_amop or pg_amproc entry needs an explicit dependency
 * on its lefttype or righttype.
 *
 * We make such a dependency unless the entry has an indirect dependency
 * via its referenced operator or function.  That's nearly always true
 * for operators, but might well not be true for support functions.
 */
unsafe fn typeDepNeeded(typid: Oid, member: *mut OpFamilyMember) -> bool {
    let mut result: bool = true;

    /*
     * If the type is pinned, we don't need a dependency.  This is a bit of a
     * layering violation perhaps (recordDependencyOn would ignore the request
     * anyway), but it's a cheap test and will frequently save a syscache
     * lookup here.
     */
    if IsPinnedObject(TypeRelationId as Oid, typid) {
        return false;
    }

    /* Nope, so check the input types of the function or operator. */
    if (*member).is_func {
        /* uninitialized in the C; get_func_signature() sets both */
        let mut argtypes: *mut Oid = null_mut();
        let mut nargs: c_int = 0;

        let _ = get_func_signature((*member).object, &raw mut argtypes, &raw mut nargs);
        let mut i: c_int = 0;
        while i < nargs {
            if typid == *argtypes.offset(i as isize) {
                result = false; /* match, no dependency needed */
                break;
            }
            i += 1;
        }
        pfree(argtypes as *mut c_void);
    } else {
        /* uninitialized in the C; op_input_types() sets both */
        let mut lefttype: Oid = 0;
        let mut righttype: Oid = 0;

        op_input_types((*member).object, &raw mut lefttype, &raw mut righttype);
        if typid == lefttype || typid == righttype {
            result = false; /* match, no dependency needed */
        }
    }
    result
}

/*
 * Remove operator entries from an opfamily.
 *
 * Note: this is only allowed for "loose" members of an opfamily, hence
 * behavior is always RESTRICT.
 */
#[allow(unused_variables)] /* amoid is unused, as in the C */
unsafe fn dropOperators(
    opfamilyname: *mut List,
    amoid: Oid,
    opfamilyoid: Oid,
    operators: *mut List,
) {
    pg_func!(dropOperators);
    let mut l: *mut ListCell;

    foreach!(l, operators, {
        let op: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;
        let amopid: Oid;
        let mut object: ObjectAddress = uninit_address();

        amopid = GetSysCacheOid4(
            AMOPSTRATEGY,
            Anum_pg_amop_oid as AttrNumber,
            ObjectIdGetDatum(opfamilyoid),
            ObjectIdGetDatum((*op).lefttype),
            ObjectIdGetDatum((*op).righttype),
            Int16GetDatum((*op).number as int16),
        );
        if !OidIsValid(amopid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "operator %d(%s,%s) does not exist in operator family \"%s\"",
                    (*op).number,
                    format_type_be((*op).lefttype),
                    format_type_be((*op).righttype),
                    NameListToString(opfamilyname)
                )
            );
        }

        object.classId = AccessMethodOperatorRelationId as Oid;
        object.objectId = amopid;
        object.objectSubId = 0;

        performDeletion(&raw const object, DROP_RESTRICT, 0);
    });
}

/*
 * Remove procedure entries from an opfamily.
 *
 * Note: this is only allowed for "loose" members of an opfamily, hence
 * behavior is always RESTRICT.
 */
#[allow(unused_variables)] /* amoid is unused, as in the C */
unsafe fn dropProcedures(
    opfamilyname: *mut List,
    amoid: Oid,
    opfamilyoid: Oid,
    procedures: *mut List,
) {
    pg_func!(dropProcedures);
    let mut l: *mut ListCell;

    foreach!(l, procedures, {
        let op: *mut OpFamilyMember = *lfirst(l) as *mut OpFamilyMember;
        let amprocid: Oid;
        let mut object: ObjectAddress = uninit_address();

        amprocid = GetSysCacheOid4(
            AMPROCNUM,
            Anum_pg_amproc_oid as AttrNumber,
            ObjectIdGetDatum(opfamilyoid),
            ObjectIdGetDatum((*op).lefttype),
            ObjectIdGetDatum((*op).righttype),
            Int16GetDatum((*op).number as int16),
        );
        if !OidIsValid(amprocid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "function %d(%s,%s) does not exist in operator family \"%s\"",
                    (*op).number,
                    format_type_be((*op).lefttype),
                    format_type_be((*op).righttype),
                    NameListToString(opfamilyname)
                )
            );
        }

        object.classId = AccessMethodProcedureRelationId as Oid;
        object.objectId = amprocid;
        object.objectSubId = 0;

        performDeletion(&raw const object, DROP_RESTRICT, 0);
    });
}

/*
 * Subroutine for ALTER OPERATOR CLASS SET SCHEMA/RENAME
 *
 * Is there an operator class with the given name and signature already
 * in the given namespace?	If so, raise an appropriate error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsThereOpClassInNamespace(
    opcname: *const c_char,
    opcmethod: Oid,
    opcnamespace: Oid,
) {
    pg_func!(IsThereOpClassInNamespace);
    /* make sure the new name doesn't exist */
    if SearchSysCacheExists3(
        CLAAMNAMENSP,
        ObjectIdGetDatum(opcmethod),
        CStringGetDatum(opcname),
        ObjectIdGetDatum(opcnamespace),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "operator class \"%s\" for access method \"%s\" already exists in schema \"%s\"",
                opcname,
                get_am_name(opcmethod),
                get_namespace_name(opcnamespace)
            )
        );
    }
}

/*
 * Subroutine for ALTER OPERATOR FAMILY SET SCHEMA/RENAME
 *
 * Is there an operator family with the given name and signature already
 * in the given namespace?	If so, raise an appropriate error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsThereOpFamilyInNamespace(
    opfname: *const c_char,
    opfmethod: Oid,
    opfnamespace: Oid,
) {
    pg_func!(IsThereOpFamilyInNamespace);
    /* make sure the new name doesn't exist */
    if SearchSysCacheExists3(
        OPFAMILYAMNAMENSP,
        ObjectIdGetDatum(opfmethod),
        CStringGetDatum(opfname),
        ObjectIdGetDatum(opfnamespace),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "operator family \"%s\" for access method \"%s\" already exists in schema \"%s\"",
                opfname,
                get_am_name(opfmethod),
                get_namespace_name(opfnamespace)
            )
        );
    }
}
