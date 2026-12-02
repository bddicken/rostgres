/* -------------------------------------------------------------------------
 *
 * seclabel.rs
 *	  routines to support security label feature.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * Ported from seclabel.c.
 *
 * -------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(ExecSecLabelStmt(_));
pg_check_decl!(GetSecurityLabel(_, _));
pg_check_decl!(SetSecurityLabel(_, _, _));
pg_check_decl!(DeleteSharedSecurityLabel(_, _));
pg_check_decl!(DeleteSecurityLabel(_));
pg_check_decl!(register_label_provider(_, _));

#[repr(C)]
#[derive(Copy, Clone)]
struct LabelProvider {
    provider_name: *const c_char,
    hook: check_object_relabel_type,
}

/* layout as the C compiler gives it (sizeof, offsetof) */
const _: () = assert!(size_of::<LabelProvider>() == 16);
const _: () = assert!(offset_of!(LabelProvider, provider_name) == 0);
const _: () = assert!(offset_of!(LabelProvider, hook) == 8);

static mut label_provider_list: *mut List = NIL;

unsafe fn SecLabelSupportsObjectType(objtype: ObjectType) -> bool {
    match objtype {
        OBJECT_AGGREGATE | OBJECT_COLUMN | OBJECT_DATABASE | OBJECT_DOMAIN
        | OBJECT_EVENT_TRIGGER | OBJECT_FOREIGN_TABLE | OBJECT_FUNCTION | OBJECT_LANGUAGE
        | OBJECT_LARGEOBJECT | OBJECT_MATVIEW | OBJECT_PROCEDURE | OBJECT_PUBLICATION
        | OBJECT_ROLE | OBJECT_ROUTINE | OBJECT_SCHEMA | OBJECT_SEQUENCE | OBJECT_SUBSCRIPTION
        | OBJECT_TABLE | OBJECT_TABLESPACE | OBJECT_TYPE | OBJECT_VIEW => {
            return true;
        }

        OBJECT_ACCESS_METHOD
        | OBJECT_AMOP
        | OBJECT_AMPROC
        | OBJECT_ATTRIBUTE
        | OBJECT_CAST
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_DEFAULT
        | OBJECT_DEFACL
        | OBJECT_DOMCONSTRAINT
        | OBJECT_EXTENSION
        | OBJECT_FDW
        | OBJECT_FOREIGN_SERVER
        | OBJECT_INDEX
        | OBJECT_OPCLASS
        | OBJECT_OPERATOR
        | OBJECT_OPFAMILY
        | OBJECT_PARAMETER_ACL
        | OBJECT_POLICY
        | OBJECT_PUBLICATION_EXCLUDED_REL
        | OBJECT_PUBLICATION_NAMESPACE
        | OBJECT_PUBLICATION_REL
        | OBJECT_RULE
        | OBJECT_STATISTIC_EXT
        | OBJECT_TABCONSTRAINT
        | OBJECT_TRANSFORM
        | OBJECT_TRIGGER
        | OBJECT_TSCONFIGURATION
        | OBJECT_TSDICTIONARY
        | OBJECT_TSPARSER
        | OBJECT_TSTEMPLATE
        | OBJECT_USER_MAPPING => {
            return false;
        }

        /*
         * There's intentionally no default: case here; we want the
         * compiler to warn if a new ObjectType hasn't been handled above.
         */
        _ => {}
    }

    /* Shouldn't get here, but if we do, say "no support" */
    false
}

/*
 * ExecSecLabelStmt --
 *
 * Apply a security label to a database object.
 *
 * Returns the ObjectAddress of the object to which the policy was applied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSecLabelStmt(stmt: *mut SecLabelStmt) -> ObjectAddress {
    pg_func!(ExecSecLabelStmt);

    let mut provider: *mut LabelProvider = null_mut();
    let address: ObjectAddress;
    /* uninitialized in the C; filled in by the callee */
    let mut relation: Relation = null_mut();
    let mut lc: *mut ListCell;
    let missing_ok: bool;

    /*
     * Find the named label provider, or if none specified, check whether
     * there's exactly one, and if so use it.
     */
    if (*stmt).provider.is_null() {
        if label_provider_list == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("no security label providers have been loaded")
            );
        }
        if list_length(label_provider_list) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "must specify provider when multiple security label providers have been loaded"
                )
            );
        }
        provider = *linitial(label_provider_list) as *mut LabelProvider;
    } else {
        foreach!(lc, label_provider_list, {
            let lp: *mut LabelProvider = *lfirst(lc) as *mut LabelProvider;

            if strcmp((*stmt).provider, (*lp).provider_name) == 0 {
                provider = lp;
                break;
            }
        });
        if provider.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "security label provider \"%s\" is not loaded",
                    (*stmt).provider
                )
            );
        }
    }

    if !SecLabelSupportsObjectType((*stmt).objtype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("security labels are not supported for this type of object")
        );
    }

    /*
     * During binary upgrade, allow nonexistent large objects so that we don't
     * have to create them during schema restoration.  pg_upgrade will
     * transfer the contents of pg_largeobject_metadata via COPY or by
     * copying/linking its files from the old cluster later on.
     */
    missing_ok = IsBinaryUpgrade && (*stmt).objtype == OBJECT_LARGEOBJECT;

    /*
     * Translate the parser representation which identifies this object into
     * an ObjectAddress. get_object_address() will throw an error if the
     * object does not exist, and will also acquire a lock on the target to
     * guard against concurrent modifications.
     */
    address = get_object_address(
        (*stmt).objtype,
        (*stmt).object,
        &raw mut relation,
        ShareUpdateExclusiveLock,
        missing_ok,
    );

    /* Require ownership of the target object. */
    check_object_ownership(
        GetUserId(),
        (*stmt).objtype,
        address,
        (*stmt).object,
        relation,
    );

    /* Perform other integrity checks as needed. */
    #[allow(clippy::single_match)] /* the C's switch statement, kept as it is */
    match (*stmt).objtype {
        OBJECT_COLUMN => {
            /*
             * Allow security labels only on columns of tables, views,
             * materialized views, composite types, and foreign tables (which
             * are the only relkinds for which pg_dump will dump labels).
             */
            if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_VIEW as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_COMPOSITE_TYPE as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "cannot set security label on relation \"%s\"",
                        RelationGetRelationName(relation)
                    ),
                    errdetail_relkind_not_supported((*(*relation).rd_rel).relkind)
                );
            }
        }
        _ => {}
    }

    /* Provider gets control here, may throw ERROR to veto new label. */
    (*provider).hook.unwrap_unchecked()(&raw const address, (*stmt).label);

    /* Apply new label. */
    SetSecurityLabel(&raw const address, (*provider).provider_name, (*stmt).label);

    /*
     * If get_object_address() opened the relation for us, we close it to keep
     * the reference count correct - but we retain any locks acquired by
     * get_object_address() until commit time, to guard against concurrent
     * activity.
     */
    if !relation.is_null() {
        relation_close(relation, NoLock);
    }

    address
}

/*
 * GetSharedSecurityLabel returns the security label for a shared object for
 * a given provider, or NULL if there is no such label.
 */
unsafe fn GetSharedSecurityLabel(
    object: *const ObjectAddress,
    provider: *const c_char,
) -> *mut c_char {
    let pg_shseclabel: Relation;
    let mut keys = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let tuple: HeapTuple;
    let datum: Datum;
    /* uninitialized in the C; filled in by the callee */
    let mut isnull: bool = false;
    let mut seclabel: *mut c_char = null_mut();

    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shseclabel_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shseclabel_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_shseclabel_provider as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_TEXTEQ as RegProcedure,
        CStringGetTextDatum(provider),
    );

    pg_shseclabel = table_open(SharedSecLabelRelationId as Oid, AccessShareLock);

    scan = systable_beginscan(
        pg_shseclabel,
        SharedSecLabelObjectIndexId as Oid,
        criticalSharedRelcachesBuilt,
        null_mut(),
        3,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        datum = heap_getattr(
            tuple,
            Anum_pg_shseclabel_label,
            RelationGetDescr(pg_shseclabel),
            &raw mut isnull,
        );
        if !isnull {
            seclabel = TextDatumGetCString(datum);
        }
    }
    systable_endscan(scan);

    table_close(pg_shseclabel, AccessShareLock);

    seclabel
}

/*
 * GetSecurityLabel returns the security label for a shared or database object
 * for a given provider, or NULL if there is no such label.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSecurityLabel(
    object: *const ObjectAddress,
    provider: *const c_char,
) -> *mut c_char {
    let pg_seclabel: Relation;
    let mut keys = MaybeUninit::<[ScanKeyData; 4]>::uninit();
    let scan: SysScanDesc;
    let tuple: HeapTuple;
    let datum: Datum;
    /* uninitialized in the C; filled in by the callee */
    let mut isnull: bool = false;
    let mut seclabel: *mut c_char = null_mut();

    /* Shared objects have their own security label catalog. */
    if IsSharedRelation((*object).classId) {
        return GetSharedSecurityLabel(object, provider);
    }

    /* Must be an unshared object, so examine pg_seclabel. */
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_seclabel_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_seclabel_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_seclabel_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum((*object).objectSubId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(3),
        Anum_pg_seclabel_provider as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_TEXTEQ as RegProcedure,
        CStringGetTextDatum(provider),
    );

    pg_seclabel = table_open(SecLabelRelationId as Oid, AccessShareLock);

    scan = systable_beginscan(
        pg_seclabel,
        SecLabelObjectIndexId as Oid,
        true,
        null_mut(),
        4,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        datum = heap_getattr(
            tuple,
            Anum_pg_seclabel_label,
            RelationGetDescr(pg_seclabel),
            &raw mut isnull,
        );
        if !isnull {
            seclabel = TextDatumGetCString(datum);
        }
    }
    systable_endscan(scan);

    table_close(pg_seclabel, AccessShareLock);

    seclabel
}

/*
 * SetSharedSecurityLabel is a helper function of SetSecurityLabel to
 * handle shared database objects.
 */
unsafe fn SetSharedSecurityLabel(
    object: *const ObjectAddress,
    provider: *const c_char,
    label: *const c_char,
) {
    let pg_shseclabel: Relation;
    let mut keys = MaybeUninit::<[ScanKeyData; 4]>::uninit();
    let scan: SysScanDesc;
    let oldtup: HeapTuple;
    let mut newtup: HeapTuple = null_mut();
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_shseclabel as usize] = [0; Natts_pg_shseclabel as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_shseclabel as usize] = [false; Natts_pg_shseclabel as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_shseclabel as usize] = [false; Natts_pg_shseclabel as usize];

    /* Prepare to form or update a tuple, if necessary. */
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&replaces),
    );
    values[(Anum_pg_shseclabel_objoid - 1) as usize] = ObjectIdGetDatum((*object).objectId);
    values[(Anum_pg_shseclabel_classoid - 1) as usize] = ObjectIdGetDatum((*object).classId);
    values[(Anum_pg_shseclabel_provider - 1) as usize] = CStringGetTextDatum(provider);
    if !label.is_null() {
        values[(Anum_pg_shseclabel_label - 1) as usize] = CStringGetTextDatum(label);
    }

    /* Use the index to search for a matching old tuple */
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shseclabel_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shseclabel_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_shseclabel_provider as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_TEXTEQ as RegProcedure,
        CStringGetTextDatum(provider),
    );

    pg_shseclabel = table_open(SharedSecLabelRelationId as Oid, RowExclusiveLock);

    scan = systable_beginscan(
        pg_shseclabel,
        SharedSecLabelObjectIndexId as Oid,
        true,
        null_mut(),
        3,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    oldtup = systable_getnext(scan);
    if HeapTupleIsValid(oldtup) {
        if label.is_null() {
            CatalogTupleDelete(pg_shseclabel, &raw mut (*oldtup).t_self);
        } else {
            replaces[(Anum_pg_shseclabel_label - 1) as usize] = true;
            newtup = heap_modify_tuple(
                oldtup,
                RelationGetDescr(pg_shseclabel),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );
            CatalogTupleUpdate(pg_shseclabel, &raw const (*oldtup).t_self, newtup);
        }
    }
    systable_endscan(scan);

    /* If we didn't find an old tuple, insert a new one */
    if newtup.is_null() && !label.is_null() {
        newtup = heap_form_tuple(
            RelationGetDescr(pg_shseclabel),
            values.as_ptr(),
            nulls.as_ptr(),
        );
        CatalogTupleInsert(pg_shseclabel, newtup);
    }

    if !newtup.is_null() {
        heap_freetuple(newtup);
    }

    table_close(pg_shseclabel, RowExclusiveLock);
}

/*
 * SetSecurityLabel attempts to set the security label for the specified
 * provider on the specified object to the given value.  NULL means that any
 * existing label should be deleted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetSecurityLabel(
    object: *const ObjectAddress,
    provider: *const c_char,
    label: *const c_char,
) {
    let pg_seclabel: Relation;
    let mut keys = MaybeUninit::<[ScanKeyData; 4]>::uninit();
    let scan: SysScanDesc;
    let oldtup: HeapTuple;
    let mut newtup: HeapTuple = null_mut();
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_seclabel as usize] = [0; Natts_pg_seclabel as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_seclabel as usize] = [false; Natts_pg_seclabel as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_seclabel as usize] = [false; Natts_pg_seclabel as usize];

    /* Shared objects have their own security label catalog. */
    if IsSharedRelation((*object).classId) {
        SetSharedSecurityLabel(object, provider, label);
        return;
    }

    /* Prepare to form or update a tuple, if necessary. */
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&replaces),
    );
    values[(Anum_pg_seclabel_objoid - 1) as usize] = ObjectIdGetDatum((*object).objectId);
    values[(Anum_pg_seclabel_classoid - 1) as usize] = ObjectIdGetDatum((*object).classId);
    values[(Anum_pg_seclabel_objsubid - 1) as usize] = Int32GetDatum((*object).objectSubId);
    values[(Anum_pg_seclabel_provider - 1) as usize] = CStringGetTextDatum(provider);
    if !label.is_null() {
        values[(Anum_pg_seclabel_label - 1) as usize] = CStringGetTextDatum(label);
    }

    /* Use the index to search for a matching old tuple */
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_seclabel_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_seclabel_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_seclabel_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum((*object).objectSubId),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().offset(3),
        Anum_pg_seclabel_provider as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_TEXTEQ as RegProcedure,
        CStringGetTextDatum(provider),
    );

    pg_seclabel = table_open(SecLabelRelationId as Oid, RowExclusiveLock);

    scan = systable_beginscan(
        pg_seclabel,
        SecLabelObjectIndexId as Oid,
        true,
        null_mut(),
        4,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    oldtup = systable_getnext(scan);
    if HeapTupleIsValid(oldtup) {
        if label.is_null() {
            CatalogTupleDelete(pg_seclabel, &raw mut (*oldtup).t_self);
        } else {
            replaces[(Anum_pg_seclabel_label - 1) as usize] = true;
            newtup = heap_modify_tuple(
                oldtup,
                RelationGetDescr(pg_seclabel),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );
            CatalogTupleUpdate(pg_seclabel, &raw const (*oldtup).t_self, newtup);
        }
    }
    systable_endscan(scan);

    /* If we didn't find an old tuple, insert a new one */
    if newtup.is_null() && !label.is_null() {
        newtup = heap_form_tuple(
            RelationGetDescr(pg_seclabel),
            values.as_ptr(),
            nulls.as_ptr(),
        );
        CatalogTupleInsert(pg_seclabel, newtup);
    }

    /* Update indexes, if necessary */
    if !newtup.is_null() {
        heap_freetuple(newtup);
    }

    table_close(pg_seclabel, RowExclusiveLock);
}

/*
 * DeleteSharedSecurityLabel is a helper function of DeleteSecurityLabel
 * to handle shared database objects.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteSharedSecurityLabel(objectId: Oid, classId: Oid) {
    let pg_shseclabel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut oldtup: HeapTuple;

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shseclabel_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shseclabel_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );

    pg_shseclabel = table_open(SharedSecLabelRelationId as Oid, RowExclusiveLock);

    scan = systable_beginscan(
        pg_shseclabel,
        SharedSecLabelObjectIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        oldtup = systable_getnext(scan);
        if !HeapTupleIsValid(oldtup) {
            break;
        }
        CatalogTupleDelete(pg_shseclabel, &raw mut (*oldtup).t_self);
    }
    systable_endscan(scan);

    table_close(pg_shseclabel, RowExclusiveLock);
}

/*
 * DeleteSecurityLabel removes all security labels for an object (and any
 * sub-objects, if applicable).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteSecurityLabel(object: *const ObjectAddress) {
    let pg_seclabel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut oldtup: HeapTuple;
    let nkeys: c_int;

    /* Shared objects have their own security label catalog. */
    if IsSharedRelation((*object).classId) {
        Assert!((*object).objectSubId == 0);
        DeleteSharedSecurityLabel((*object).objectId, (*object).classId);
        return;
    }

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_seclabel_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_seclabel_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    if (*object).objectSubId != 0 {
        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_seclabel_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum((*object).objectSubId),
        );
        nkeys = 3;
    } else {
        nkeys = 2;
    }

    pg_seclabel = table_open(SecLabelRelationId as Oid, RowExclusiveLock);

    scan = systable_beginscan(
        pg_seclabel,
        SecLabelObjectIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        oldtup = systable_getnext(scan);
        if !HeapTupleIsValid(oldtup) {
            break;
        }
        CatalogTupleDelete(pg_seclabel, &raw mut (*oldtup).t_self);
    }
    systable_endscan(scan);

    table_close(pg_seclabel, RowExclusiveLock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_label_provider(
    provider_name: *const c_char,
    hook: check_object_relabel_type,
) {
    let provider: *mut LabelProvider;
    let oldcxt: MemoryContext;

    oldcxt = MemoryContextSwitchTo(TopMemoryContext);
    provider = palloc_object::<LabelProvider>();
    (*provider).provider_name = pstrdup(provider_name);
    (*provider).hook = hook;
    label_provider_list = lappend(label_provider_list, provider.cast());
    MemoryContextSwitchTo(oldcxt);
}
