/*-------------------------------------------------------------------------
 *
 * pg_shdepend.rs
 *	  routines to support manipulation of the pg_shdepend relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_shdepend.rs
 *
 * Ported from pg_shdepend.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(recordSharedDependencyOn(_, _, _));
pg_check_decl!(recordDependencyOnOwner(_, _, _));
pg_check_decl!(changeDependencyOnOwner(_, _, _));
pg_check_decl!(recordDependencyOnTablespace(_, _, _));
pg_check_decl!(changeDependencyOnTablespace(_, _, _));
pg_check_decl!(updateAclDependencies(_, _, _, _, _, _, _, _));
pg_check_decl!(updateInitAclDependencies(_, _, _, _, _, _, _));
pg_check_decl!(checkSharedDependencies(_, _, _, _));
pg_check_decl!(copyTemplateDependencies(_, _));
pg_check_decl!(dropDatabaseDependencies(_));
pg_check_decl!(deleteSharedDependencyRecordsFor(_, _, _));
pg_check_decl!(shdepLockAndCheckObject(_, _));
pg_check_decl!(shdepDropOwned(_, _));
pg_check_decl!(shdepReassignOwned(_, _));

type SharedDependencyObjectType = c_uint;
const LOCAL_OBJECT: SharedDependencyObjectType = 0;
const SHARED_OBJECT: SharedDependencyObjectType = 1;
const REMOTE_OBJECT: SharedDependencyObjectType = 2;

#[repr(C)]
struct ShDependObjectInfo {
    object: ObjectAddress,
    deptype: c_char,
    objtype: SharedDependencyObjectType,
}

/*
 * Layouts of the private structs, as the C compiler lays them out (sizes and
 * offsets from a C program compiled against the 19.0 headers).
 */
const _: () = assert!(size_of::<SharedDependencyObjectType>() == 4);
const _: () = assert!(size_of::<ShDependObjectInfo>() == 20);
const _: () = assert!(offset_of!(ShDependObjectInfo, object) == 0);
const _: () = assert!(offset_of!(ShDependObjectInfo, deptype) == 12);
const _: () = assert!(offset_of!(ShDependObjectInfo, objtype) == 16);
const _: () = assert!(size_of::<remoteDep>() == 8);
const _: () = assert!(offset_of!(remoteDep, dbOid) == 0);
const _: () = assert!(offset_of!(remoteDep, count) == 4);

/*
 * recordSharedDependencyOn
 *
 * Record a dependency between 2 objects via their respective ObjectAddresses.
 * The first argument is the dependent object, the second the one it
 * references (which must be a shared object).
 *
 * This locks the referenced object and makes sure it still exists.
 * Then it creates an entry in pg_shdepend.  The lock is kept until
 * the end of the transaction.
 *
 * Dependencies on pinned objects are not recorded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordSharedDependencyOn(
    depender: *mut ObjectAddress,
    referenced: *mut ObjectAddress,
    deptype: SharedDependencyType,
) {
    let sdepRel: Relation;

    /*
     * Objects in pg_shdepend can't have SubIds.
     */
    Assert!((*depender).objectSubId == 0);
    Assert!((*referenced).objectSubId == 0);

    /*
     * During bootstrap, do nothing since pg_shdepend may not exist yet.
     * initdb will fill in appropriate pg_shdepend entries after bootstrap.
     */
    if IsBootstrapProcessingMode() {
        return;
    }

    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    /* If the referenced object is pinned, do nothing. */
    if !IsPinnedObject((*referenced).classId, (*referenced).objectId) {
        shdepAddDependency(
            sdepRel,
            (*depender).classId,
            (*depender).objectId,
            (*depender).objectSubId,
            (*referenced).classId,
            (*referenced).objectId,
            deptype,
        );
    }

    table_close(sdepRel, RowExclusiveLock);
}

/*
 * recordDependencyOnOwner
 *
 * A convenient wrapper of recordSharedDependencyOn -- register the specified
 * user as owner of the given object.
 *
 * Note: it's the caller's responsibility to ensure that there isn't an owner
 * entry for the object already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOnOwner(classId: Oid, objectId: Oid, owner: Oid) {
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();

    (*myself.as_mut_ptr()).classId = classId;
    (*myself.as_mut_ptr()).objectId = objectId;
    (*myself.as_mut_ptr()).objectSubId = 0;

    (*referenced.as_mut_ptr()).classId = AuthIdRelationId as Oid;
    (*referenced.as_mut_ptr()).objectId = owner;
    (*referenced.as_mut_ptr()).objectSubId = 0;

    recordSharedDependencyOn(
        myself.as_mut_ptr(),
        referenced.as_mut_ptr(),
        SHARED_DEPENDENCY_OWNER,
    );
}

/*
 * shdepChangeDep
 *
 * Update shared dependency records to account for an updated referenced
 * object.  This is an internal workhorse for operations such as changing
 * an object's owner.
 *
 * There must be no more than one existing entry for the given dependent
 * object and dependency type!	So in practice this can only be used for
 * updating SHARED_DEPENDENCY_OWNER and SHARED_DEPENDENCY_TABLESPACE
 * entries, which should have that property.
 *
 * If there is no previous entry, we assume it was referencing a PINned
 * object, so we create a new entry.  If the new referenced object is
 * PINned, we don't create an entry (and drop the old one, if any).
 * (For tablespaces, we don't record dependencies in certain cases, so
 * there are other possible reasons for entries to be missing.)
 *
 * sdepRel must be the pg_shdepend relation, already opened and suitably
 * locked.
 */
unsafe fn shdepChangeDep(
    sdepRel: Relation,
    classid: Oid,
    objid: Oid,
    objsubid: int32,
    refclassid: Oid,
    refobjid: Oid,
    deptype: SharedDependencyType,
) {
    pg_func!(shdepChangeDep);
    let dbid: Oid = classIdGetDbId(classid);
    let mut oldtup: HeapTuple = null_mut();
    let mut scantup: HeapTuple;
    let mut key = MaybeUninit::<[ScanKeyData; 4]>::uninit();
    let scan: SysScanDesc;

    /*
     * Make sure the new referenced object doesn't go away while we record the
     * dependency.
     */
    shdepLockAndCheckObject(refclassid, refobjid);

    /*
     * Look for a previous entry
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdepend_dbid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(dbid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shdepend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_shdepend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(3),
        Anum_pg_shdepend_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(objsubid),
    );

    scan = systable_beginscan(
        sdepRel,
        SharedDependDependerIndexId as Oid,
        true,
        null_mut(),
        4,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        scantup = systable_getnext(scan);
        if scantup.is_null() {
            break;
        }
        /* Ignore if not of the target dependency type */
        if (*(GETSTRUCT(scantup) as Form_pg_shdepend)).deptype as SharedDependencyType != deptype {
            continue;
        }
        /* Caller screwed up if multiple matches */
        if !oldtup.is_null() {
            elog!(
                ERROR,
                "multiple pg_shdepend entries for object %u/%u/%d deptype %c",
                classid,
                objid,
                objsubid,
                deptype as c_int
            );
        }
        oldtup = heap_copytuple(scantup);
    }

    systable_endscan(scan);

    if IsPinnedObject(refclassid, refobjid) {
        /* No new entry needed, so just delete existing entry if any */
        if !oldtup.is_null() {
            CatalogTupleDelete(sdepRel, &raw mut (*oldtup).t_self);
        }
    } else if !oldtup.is_null() {
        /* Need to update existing entry */
        let shForm: Form_pg_shdepend = GETSTRUCT(oldtup) as Form_pg_shdepend;

        /* Since oldtup is a copy, we can just modify it in-memory */
        (*shForm).refclassid = refclassid;
        (*shForm).refobjid = refobjid;

        CatalogTupleUpdate(sdepRel, &raw mut (*oldtup).t_self, oldtup);
    } else {
        /* Need to insert new entry */
        let mut values: [Datum; Natts_pg_shdepend as usize] = zeroed(); /* uninitialized in the C */
        let mut nulls: [bool; Natts_pg_shdepend as usize] = zeroed(); /* uninitialized in the C */

        memset(
            nulls.as_mut_ptr().cast::<c_void>(),
            false as c_int,
            size_of_val(&nulls),
        );

        values[(Anum_pg_shdepend_dbid - 1) as usize] = ObjectIdGetDatum(dbid);
        values[(Anum_pg_shdepend_classid - 1) as usize] = ObjectIdGetDatum(classid);
        values[(Anum_pg_shdepend_objid - 1) as usize] = ObjectIdGetDatum(objid);
        values[(Anum_pg_shdepend_objsubid - 1) as usize] = Int32GetDatum(objsubid);

        values[(Anum_pg_shdepend_refclassid - 1) as usize] = ObjectIdGetDatum(refclassid);
        values[(Anum_pg_shdepend_refobjid - 1) as usize] = ObjectIdGetDatum(refobjid);
        values[(Anum_pg_shdepend_deptype - 1) as usize] = CharGetDatum(deptype as c_char);

        /*
         * we are reusing oldtup just to avoid declaring a new variable, but
         * it's certainly a new tuple
         */
        oldtup = heap_form_tuple(RelationGetDescr(sdepRel), values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsert(sdepRel, oldtup);
    }

    if !oldtup.is_null() {
        heap_freetuple(oldtup);
    }
}

/*
 * changeDependencyOnOwner
 *
 * Update the shared dependencies to account for the new owner.
 *
 * Note: we don't need an objsubid argument because only whole objects
 * have owners.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn changeDependencyOnOwner(classId: Oid, objectId: Oid, newOwnerId: Oid) {
    let sdepRel: Relation;

    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    /* Adjust the SHARED_DEPENDENCY_OWNER entry */
    shdepChangeDep(
        sdepRel,
        classId,
        objectId,
        0,
        AuthIdRelationId as Oid,
        newOwnerId,
        SHARED_DEPENDENCY_OWNER,
    );

    /*----------
     * There should never be a SHARED_DEPENDENCY_ACL entry for the owner,
     * so get rid of it if there is one.  This can happen if the new owner
     * was previously granted some rights to the object.
     *
     * This step is analogous to aclnewowner's removal of duplicate entries
     * in the ACL.  We have to do it to handle this scenario:
     *		A grants some rights on an object to B
     *		ALTER OWNER changes the object's owner to B
     *		ALTER OWNER changes the object's owner to C
     * The third step would remove all mention of B from the object's ACL,
     * but we'd still have a SHARED_DEPENDENCY_ACL for B if we did not do
     * things this way.
     *
     * The rule against having a SHARED_DEPENDENCY_ACL entry for the owner
     * allows us to fix things up in just this one place, without having
     * to make the various ALTER OWNER routines each know about it.
     *----------
     */
    shdepDropDependency(
        sdepRel,
        classId,
        objectId,
        0,
        true,
        AuthIdRelationId as Oid,
        newOwnerId,
        SHARED_DEPENDENCY_ACL,
    );

    /*
     * However, nothing need be done about SHARED_DEPENDENCY_INITACL entries,
     * since those exist whether or not the role is the object's owner, and
     * ALTER OWNER does not modify the underlying pg_init_privs entry.
     */

    table_close(sdepRel, RowExclusiveLock);
}

/*
 * recordDependencyOnTablespace
 *
 * A convenient wrapper of recordSharedDependencyOn -- register the specified
 * tablespace as default for the given object.
 *
 * Note: it's the caller's responsibility to ensure that there isn't a
 * tablespace entry for the object already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOnTablespace(
    classId: Oid,
    objectId: Oid,
    tablespace: Oid,
) {
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();

    ObjectAddressSet(myself.as_mut_ptr(), classId, objectId);
    ObjectAddressSet(
        referenced.as_mut_ptr(),
        TableSpaceRelationId as Oid,
        tablespace,
    );

    recordSharedDependencyOn(
        myself.as_mut_ptr(),
        referenced.as_mut_ptr(),
        SHARED_DEPENDENCY_TABLESPACE,
    );
}

/*
 * changeDependencyOnTablespace
 *
 * Update the shared dependencies to account for the new tablespace.
 *
 * Note: we don't need an objsubid argument because only whole objects
 * have tablespaces.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn changeDependencyOnTablespace(
    classId: Oid,
    objectId: Oid,
    newTablespaceId: Oid,
) {
    let sdepRel: Relation;

    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    if newTablespaceId != DEFAULTTABLESPACE_OID as Oid && newTablespaceId != InvalidOid {
        shdepChangeDep(
            sdepRel,
            classId,
            objectId,
            0,
            TableSpaceRelationId as Oid,
            newTablespaceId,
            SHARED_DEPENDENCY_TABLESPACE,
        );
    } else {
        shdepDropDependency(
            sdepRel,
            classId,
            objectId,
            0,
            true,
            InvalidOid,
            InvalidOid,
            SHARED_DEPENDENCY_INVALID,
        );
    }

    table_close(sdepRel, RowExclusiveLock);
}

/*
 * getOidListDiff
 *		Helper for updateAclDependencies.
 *
 * Takes two Oid arrays and removes elements that are common to both arrays,
 * leaving just those that are in one input but not the other.
 * We assume both arrays have been sorted and de-duped.
 */
unsafe fn getOidListDiff(list1: *mut Oid, nlist1: *mut c_int, list2: *mut Oid, nlist2: *mut c_int) {
    let mut in1: c_int;
    let mut in2: c_int;
    let mut out1: c_int;
    let mut out2: c_int;

    out2 = 0;
    out1 = out2;
    in2 = out1;
    in1 = in2;
    while in1 < *nlist1 && in2 < *nlist2 {
        if *list1.offset(in1 as isize) == *list2.offset(in2 as isize) {
            /* skip over duplicates */
            in1 += 1;
            in2 += 1;
        } else if *list1.offset(in1 as isize) < *list2.offset(in2 as isize) {
            /* list1[in1] is not in list2 */
            *list1.offset(out1 as isize) = *list1.offset(in1 as isize);
            out1 += 1;
            in1 += 1;
        } else {
            /* list2[in2] is not in list1 */
            *list2.offset(out2 as isize) = *list2.offset(in2 as isize);
            out2 += 1;
            in2 += 1;
        }
    }

    /* any remaining list1 entries are not in list2 */
    while in1 < *nlist1 {
        *list1.offset(out1 as isize) = *list1.offset(in1 as isize);
        out1 += 1;
        in1 += 1;
    }

    /* any remaining list2 entries are not in list1 */
    while in2 < *nlist2 {
        *list2.offset(out2 as isize) = *list2.offset(in2 as isize);
        out2 += 1;
        in2 += 1;
    }

    *nlist1 = out1;
    *nlist2 = out2;
}

/*
 * updateAclDependencies
 *		Update the pg_shdepend info for an object's ACL during GRANT/REVOKE.
 *
 * classId, objectId, objsubId: identify the object whose ACL this is
 * ownerId: role owning the object
 * noldmembers, oldmembers: array of roleids appearing in old ACL
 * nnewmembers, newmembers: array of roleids appearing in new ACL
 *
 * We calculate the differences between the new and old lists of roles,
 * and then insert or delete from pg_shdepend as appropriate.
 *
 * Note that we can't just insert all referenced roles blindly during GRANT,
 * because we would end up with duplicate registered dependencies.  We could
 * check for existence of the tuples before inserting, but that seems to be
 * more expensive than what we are doing here.  Likewise we can't just delete
 * blindly during REVOKE, because the user may still have other privileges.
 * It is also possible that REVOKE actually adds dependencies, due to
 * instantiation of a formerly implicit default ACL (although at present,
 * all such dependencies should be for the owning role, which we ignore here).
 *
 * NOTE: Both input arrays must be sorted and de-duped.  (Typically they
 * are extracted from an ACL array by aclmembers(), which takes care of
 * both requirements.)	The arrays are pfreed before return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn updateAclDependencies(
    classId: Oid,
    objectId: Oid,
    objsubId: int32,
    ownerId: Oid,
    noldmembers: c_int,
    oldmembers: *mut Oid,
    nnewmembers: c_int,
    newmembers: *mut Oid,
) {
    updateAclDependenciesWorker(
        classId,
        objectId,
        objsubId,
        ownerId,
        SHARED_DEPENDENCY_ACL,
        noldmembers,
        oldmembers,
        nnewmembers,
        newmembers,
    );
}

/*
 * updateInitAclDependencies
 *		Update the pg_shdepend info for a pg_init_privs entry.
 *
 * Exactly like updateAclDependencies, except we are considering a
 * pg_init_privs ACL for the specified object.  Since recording of
 * pg_init_privs role dependencies is the same for owners and non-owners,
 * we do not need an ownerId argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn updateInitAclDependencies(
    classId: Oid,
    objectId: Oid,
    objsubId: int32,
    noldmembers: c_int,
    oldmembers: *mut Oid,
    nnewmembers: c_int,
    newmembers: *mut Oid,
) {
    updateAclDependenciesWorker(
        classId,
        objectId,
        objsubId,
        InvalidOid, /* ownerId will not be consulted */
        SHARED_DEPENDENCY_INITACL,
        noldmembers,
        oldmembers,
        nnewmembers,
        newmembers,
    );
}

/* Common code for the above two functions */
#[allow(clippy::too_many_arguments)]
unsafe fn updateAclDependenciesWorker(
    classId: Oid,
    objectId: Oid,
    objsubId: int32,
    ownerId: Oid,
    deptype: SharedDependencyType,
    mut noldmembers: c_int,
    oldmembers: *mut Oid,
    mut nnewmembers: c_int,
    newmembers: *mut Oid,
) {
    let sdepRel: Relation;
    let mut i: c_int;

    /*
     * Remove entries that are common to both lists; those represent existing
     * dependencies we don't need to change.
     *
     * OK to overwrite the inputs since we'll pfree them anyway.
     */
    getOidListDiff(
        oldmembers,
        &raw mut noldmembers,
        newmembers,
        &raw mut nnewmembers,
    );

    if noldmembers > 0 || nnewmembers > 0 {
        sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

        /* Add new dependencies that weren't already present */
        i = 0;
        while i < nnewmembers {
            let roleid: Oid = *newmembers.offset(i as isize);

            /*
             * For SHARED_DEPENDENCY_ACL entries, skip the owner: she has an
             * OWNER shdep entry instead.  (This is not just a space
             * optimization; it makes ALTER OWNER easier.  See notes in
             * changeDependencyOnOwner.)  But for INITACL entries, we record
             * the owner too.
             */
            if deptype == SHARED_DEPENDENCY_ACL && roleid == ownerId {
                i += 1;
                continue;
            }

            /* Skip pinned roles; they don't need dependency entries */
            if IsPinnedObject(AuthIdRelationId as Oid, roleid) {
                i += 1;
                continue;
            }

            shdepAddDependency(
                sdepRel,
                classId,
                objectId,
                objsubId,
                AuthIdRelationId as Oid,
                roleid,
                deptype,
            );
            i += 1;
        }

        /* Drop no-longer-used old dependencies */
        i = 0;
        while i < noldmembers {
            let roleid: Oid = *oldmembers.offset(i as isize);

            /* Skip the owner for ACL entries, same as above */
            if deptype == SHARED_DEPENDENCY_ACL && roleid == ownerId {
                i += 1;
                continue;
            }

            /* Skip pinned roles */
            if IsPinnedObject(AuthIdRelationId as Oid, roleid) {
                i += 1;
                continue;
            }

            shdepDropDependency(
                sdepRel,
                classId,
                objectId,
                objsubId,
                false, /* exact match on objsubId */
                AuthIdRelationId as Oid,
                roleid,
                deptype,
            );
            i += 1;
        }

        table_close(sdepRel, RowExclusiveLock);
    }

    if !oldmembers.is_null() {
        pfree(oldmembers.cast::<c_void>());
    }
    if !newmembers.is_null() {
        pfree(newmembers.cast::<c_void>());
    }
}

/*
 * A struct to keep track of dependencies found in other databases.
 */
#[repr(C)]
struct remoteDep {
    dbOid: Oid,
    count: c_int,
}

/*
 * qsort comparator for ShDependObjectInfo items
 */
unsafe extern "C" fn shared_dependency_comparator(a: *const c_void, b: *const c_void) -> c_int {
    let obja: *const ShDependObjectInfo = a as *const ShDependObjectInfo;
    let objb: *const ShDependObjectInfo = b as *const ShDependObjectInfo;

    /*
     * Primary sort key is OID ascending.
     */
    if (*obja).object.objectId < (*objb).object.objectId {
        return -1;
    }
    if (*obja).object.objectId > (*objb).object.objectId {
        return 1;
    }

    /*
     * Next sort on catalog ID, in case identical OIDs appear in different
     * catalogs.  Sort direction is pretty arbitrary here.
     */
    if (*obja).object.classId < (*objb).object.classId {
        return -1;
    }
    if (*obja).object.classId > (*objb).object.classId {
        return 1;
    }

    /*
     * Sort on object subId.
     *
     * We sort the subId as an unsigned int so that 0 (the whole object) will
     * come first.
     */
    if ((*obja).object.objectSubId as c_uint) < ((*objb).object.objectSubId as c_uint) {
        return -1;
    }
    if ((*obja).object.objectSubId as c_uint) > ((*objb).object.objectSubId as c_uint) {
        return 1;
    }

    /*
     * Last, sort on deptype, in case the same object has multiple dependency
     * types.  (Note that there's no need to consider objtype, as that's
     * determined by the catalog OID.)
     */
    if ((*obja).deptype as c_int) < ((*objb).deptype as c_int) {
        return -1;
    }
    if ((*obja).deptype as c_int) > ((*objb).deptype as c_int) {
        return 1;
    }

    0
}

/*
 * checkSharedDependencies
 *
 * Check whether there are shared dependency entries for a given shared
 * object; return true if so.
 *
 * In addition, return a string containing a newline-separated list of object
 * descriptions that depend on the shared object, or NULL if none is found.
 * We actually return two such strings; the "detail" result is suitable for
 * returning to the client as an errdetail() string, and is limited in size.
 * The "detail_log" string is potentially much longer, and should be emitted
 * to the server log only.
 *
 * We can find three different kinds of dependencies: dependencies on objects
 * of the current database; dependencies on shared objects; and dependencies
 * on objects local to other databases.  We can (and do) provide descriptions
 * of the two former kinds of objects, but we can't do that for "remote"
 * objects, so we just provide a count of them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkSharedDependencies(
    classId: Oid,
    objectId: Oid,
    detail_msg: *mut *mut c_char,
    detail_log_msg: *mut *mut c_char,
) -> bool {
    pg_func!(checkSharedDependencies);
    let sdepRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let mut numReportedDeps: c_int = 0;
    let mut numNotReportedDeps: c_int = 0;
    let mut numNotReportedDbs: c_int = 0;
    let mut remDeps: *mut List = null_mut();
    let mut cell: *mut ListCell;
    let mut object: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut objects: *mut ShDependObjectInfo;
    let mut numobjects: c_int;
    let mut allocedobjects: c_int;
    let mut descs: StringInfoData = zeroed(); /* uninitialized in the C */
    let mut alldescs: StringInfoData = zeroed(); /* uninitialized in the C */

    /* This case can be dispatched quickly */
    if IsPinnedObject(classId, objectId) {
        object.classId = classId;
        object.objectId = objectId;
        object.objectSubId = 0;
        ereport!(
            ERROR,
            errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
            errmsg!(
                "cannot drop %s because it is required by the database system",
                getObjectDescription(&raw const object, false)
            )
        );
    }

    /*
     * We limit the number of dependencies reported to the client to
     * MAX_REPORTED_DEPS, since client software may not deal well with
     * enormous error strings.  The server log always gets a full report.
     *
     * For stability of regression test results, we sort local and shared
     * objects by OID before reporting them.  We don't worry about the order
     * in which other databases are reported, though.
     */
    const MAX_REPORTED_DEPS: c_int = 100;

    allocedobjects = 128; /* arbitrary initial array size */
    objects = palloc((allocedobjects as Size).wrapping_mul(size_of::<ShDependObjectInfo>()))
        as *mut ShDependObjectInfo;
    numobjects = 0;
    initStringInfo(&raw mut descs);
    initStringInfo(&raw mut alldescs);

    sdepRel = table_open(SharedDependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdepend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shdepend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        sdepRel,
        SharedDependReferenceIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let sdepForm: Form_pg_shdepend = GETSTRUCT(tup) as Form_pg_shdepend;

        object.classId = (*sdepForm).classid;
        object.objectId = (*sdepForm).objid;
        object.objectSubId = (*sdepForm).objsubid;

        /*
         * If it's a dependency local to this database or it's a shared
         * object, add it to the objects array.
         *
         * If it's a remote dependency, keep track of it so we can report the
         * number of them later.
         */
        if (*sdepForm).dbid == MyDatabaseId || (*sdepForm).dbid == InvalidOid {
            if numobjects >= allocedobjects {
                allocedobjects = allocedobjects.wrapping_mul(2);
                objects = repalloc(
                    objects.cast::<c_void>(),
                    (allocedobjects as Size).wrapping_mul(size_of::<ShDependObjectInfo>()),
                ) as *mut ShDependObjectInfo;
            }
            (*objects.offset(numobjects as isize)).object = object;
            (*objects.offset(numobjects as isize)).deptype = (*sdepForm).deptype;
            (*objects.offset(numobjects as isize)).objtype = if (*sdepForm).dbid == MyDatabaseId {
                LOCAL_OBJECT
            } else {
                SHARED_OBJECT
            };
            numobjects += 1;
        } else {
            /* It's not local nor shared, so it must be remote. */
            let mut dep: *mut remoteDep;
            let mut stored: bool = false;

            /*
             * XXX this info is kept on a simple List.  Maybe it's not good
             * for performance, but using a hash table seems needlessly
             * complex.  The expected number of databases is not high anyway,
             * I suppose.
             */
            foreach!(cell, remDeps, {
                dep = *lfirst(cell) as *mut remoteDep;
                if (*dep).dbOid == (*sdepForm).dbid {
                    (*dep).count += 1;
                    stored = true;
                    break;
                }
            });
            if !stored {
                dep = palloc_object::<remoteDep>();
                (*dep).dbOid = (*sdepForm).dbid;
                (*dep).count = 1;
                remDeps = lappend(remDeps, dep.cast::<c_void>());
            }
        }
    }

    systable_endscan(scan);

    table_close(sdepRel, AccessShareLock);

    /*
     * Sort and report local and shared objects.
     */
    if numobjects > 1 {
        qsort(
            objects,
            numobjects as usize,
            size_of::<ShDependObjectInfo>(),
            shared_dependency_comparator,
        );
    }

    let mut i: c_int = 0;
    while i < numobjects {
        if numReportedDeps < MAX_REPORTED_DEPS {
            numReportedDeps += 1;
            storeObjectDescription(
                &raw mut descs,
                (*objects.offset(i as isize)).objtype,
                &raw mut (*objects.offset(i as isize)).object,
                (*objects.offset(i as isize)).deptype as SharedDependencyType,
                0,
            );
        } else {
            numNotReportedDeps += 1;
        }
        storeObjectDescription(
            &raw mut alldescs,
            (*objects.offset(i as isize)).objtype,
            &raw mut (*objects.offset(i as isize)).object,
            (*objects.offset(i as isize)).deptype as SharedDependencyType,
            0,
        );
        i += 1;
    }

    /*
     * Summarize dependencies in remote databases.
     */
    foreach!(cell, remDeps, {
        let dep: *mut remoteDep = *lfirst(cell) as *mut remoteDep;

        object.classId = DatabaseRelationId as Oid;
        object.objectId = (*dep).dbOid;
        object.objectSubId = 0;

        if numReportedDeps < MAX_REPORTED_DEPS {
            numReportedDeps += 1;
            storeObjectDescription(
                &raw mut descs,
                REMOTE_OBJECT,
                &raw mut object,
                SHARED_DEPENDENCY_INVALID,
                (*dep).count,
            );
        } else {
            numNotReportedDbs += 1;
        }
        storeObjectDescription(
            &raw mut alldescs,
            REMOTE_OBJECT,
            &raw mut object,
            SHARED_DEPENDENCY_INVALID,
            (*dep).count,
        );
    });

    pfree(objects.cast::<c_void>());
    list_free_deep(remDeps);

    if descs.len == 0 {
        pfree(descs.data.cast::<c_void>());
        pfree(alldescs.data.cast::<c_void>());
        *detail_log_msg = null_mut();
        *detail_msg = *detail_log_msg;
        return false;
    }

    if numNotReportedDeps > 0 {
        appendStringInfo!(
            &raw mut descs,
            ngettext(
                "\nand %d other object (see server log for list)",
                "\nand %d other objects (see server log for list)",
                numNotReportedDeps as c_ulong
            ),
            numNotReportedDeps
        );
    }
    if numNotReportedDbs > 0 {
        appendStringInfo!(
            &raw mut descs,
            ngettext(
                "\nand objects in %d other database (see server log for list)",
                "\nand objects in %d other databases (see server log for list)",
                numNotReportedDbs as c_ulong
            ),
            numNotReportedDbs
        );
    }

    *detail_msg = descs.data;
    *detail_log_msg = alldescs.data;
    true
}

/*
 * copyTemplateDependencies
 *
 * Routine to create the initial shared dependencies of a new database.
 * We simply copy the dependencies from the template database.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copyTemplateDependencies(templateDbId: Oid, newDbId: Oid) {
    let sdepRel: Relation;
    let sdepDesc: TupleDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let indstate: CatalogIndexState;
    let slot: *mut *mut TupleTableSlot;
    let max_slots: c_int;
    let mut slot_init_count: c_int;
    let mut slot_stored_count: c_int;

    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);
    sdepDesc = RelationGetDescr(sdepRel);

    /*
     * Allocate the slots to use, but delay costly initialization until we
     * know that they will be used.
     */
    max_slots =
        (MAX_CATALOG_MULTI_INSERT_BYTES as usize / size_of::<FormData_pg_shdepend>()) as c_int;
    slot = palloc_array::<*mut TupleTableSlot>(max_slots as Size);

    indstate = CatalogOpenIndexes(sdepRel);

    /* Scan all entries with dbid = templateDbId */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdepend_dbid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(templateDbId),
    );

    scan = systable_beginscan(
        sdepRel,
        SharedDependDependerIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* number of slots currently storing tuples */
    slot_stored_count = 0;
    /* number of slots currently initialized */
    slot_init_count = 0;

    /*
     * Copy the entries of the original database, changing the database Id to
     * that of the new database.  Note that because we are not copying rows
     * with dbId == 0 (ie, rows describing dependent shared objects) we won't
     * copy the ownership dependency of the template database itself; this is
     * what we want.
     */
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let shdep: Form_pg_shdepend;

        if slot_init_count < max_slots {
            *slot.offset(slot_stored_count as isize) =
                MakeSingleTupleTableSlot(sdepDesc, &raw const TTSOpsHeapTuple);
            slot_init_count += 1;
        }

        ExecClearTuple(*slot.offset(slot_stored_count as isize));

        memset(
            (**slot.offset(slot_stored_count as isize))
                .tts_isnull
                .cast::<c_void>(),
            false as c_int,
            ((*(**slot.offset(slot_stored_count as isize)).tts_tupleDescriptor).natts as Size)
                .wrapping_mul(size_of::<bool>()),
        );

        shdep = GETSTRUCT(tup) as Form_pg_shdepend;

        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_dbid - 1) as isize) = ObjectIdGetDatum(newDbId);
        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_classid - 1) as isize) = ObjectIdGetDatum((*shdep).classid);
        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_objid - 1) as isize) = ObjectIdGetDatum((*shdep).objid);
        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_objsubid - 1) as isize) = Int32GetDatum((*shdep).objsubid);
        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_refclassid - 1) as isize) =
            ObjectIdGetDatum((*shdep).refclassid);
        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_refobjid - 1) as isize) = ObjectIdGetDatum((*shdep).refobjid);
        *(**slot.offset(slot_stored_count as isize))
            .tts_values
            .offset((Anum_pg_shdepend_deptype - 1) as isize) = CharGetDatum((*shdep).deptype);

        ExecStoreVirtualTuple(*slot.offset(slot_stored_count as isize));
        slot_stored_count += 1;

        /* If slots are full, insert a batch of tuples */
        if slot_stored_count == max_slots {
            CatalogTuplesMultiInsertWithInfo(sdepRel, slot, slot_stored_count, indstate);
            slot_stored_count = 0;
        }
    }

    /* Insert any tuples left in the buffer */
    if slot_stored_count > 0 {
        CatalogTuplesMultiInsertWithInfo(sdepRel, slot, slot_stored_count, indstate);
    }

    systable_endscan(scan);

    CatalogCloseIndexes(indstate);
    table_close(sdepRel, RowExclusiveLock);

    /* Drop only the number of slots used */
    let mut i: c_int = 0;
    while i < slot_init_count {
        ExecDropSingleTupleTableSlot(*slot.offset(i as isize));
        i += 1;
    }
    pfree(slot.cast::<c_void>());
}

/*
 * dropDatabaseDependencies
 *
 * Delete pg_shdepend entries corresponding to a database that's being
 * dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dropDatabaseDependencies(databaseId: Oid) {
    let sdepRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    /*
     * First, delete all the entries that have the database Oid in the dbid
     * field.
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdepend_dbid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(databaseId),
    );
    /* We leave the other index fields unspecified */

    scan = systable_beginscan(
        sdepRel,
        SharedDependDependerIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        CatalogTupleDelete(sdepRel, &raw mut (*tup).t_self);
    }

    systable_endscan(scan);

    /* Now delete all entries corresponding to the database itself */
    shdepDropDependency(
        sdepRel,
        DatabaseRelationId as Oid,
        databaseId,
        0,
        true,
        InvalidOid,
        InvalidOid,
        SHARED_DEPENDENCY_INVALID,
    );

    table_close(sdepRel, RowExclusiveLock);
}

/*
 * deleteSharedDependencyRecordsFor
 *
 * Delete all pg_shdepend entries corresponding to an object that's being
 * dropped or modified.  The object is assumed to be either a shared object
 * or local to the current database (the classId tells us which).
 *
 * If objectSubId is zero, we are deleting a whole object, so get rid of
 * pg_shdepend entries for subobjects as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deleteSharedDependencyRecordsFor(
    classId: Oid,
    objectId: Oid,
    objectSubId: int32,
) {
    let sdepRel: Relation;

    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    shdepDropDependency(
        sdepRel,
        classId,
        objectId,
        objectSubId,
        objectSubId == 0,
        InvalidOid,
        InvalidOid,
        SHARED_DEPENDENCY_INVALID,
    );

    table_close(sdepRel, RowExclusiveLock);
}

/*
 * shdepAddDependency
 *		Internal workhorse for inserting into pg_shdepend
 *
 * sdepRel must be the pg_shdepend relation, already opened and suitably
 * locked.
 */
unsafe fn shdepAddDependency(
    sdepRel: Relation,
    classId: Oid,
    objectId: Oid,
    objsubId: int32,
    refclassId: Oid,
    refobjId: Oid,
    deptype: SharedDependencyType,
) {
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_shdepend as usize] = zeroed(); /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_shdepend as usize] = zeroed(); /* uninitialized in the C */

    /*
     * Make sure the object doesn't go away while we record the dependency on
     * it.  DROP routines should lock the object exclusively before they check
     * shared dependencies.
     */
    shdepLockAndCheckObject(refclassId, refobjId);

    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of_val(&nulls),
    );

    /*
     * Form the new tuple and record the dependency.
     */
    values[(Anum_pg_shdepend_dbid - 1) as usize] = ObjectIdGetDatum(classIdGetDbId(classId));
    values[(Anum_pg_shdepend_classid - 1) as usize] = ObjectIdGetDatum(classId);
    values[(Anum_pg_shdepend_objid - 1) as usize] = ObjectIdGetDatum(objectId);
    values[(Anum_pg_shdepend_objsubid - 1) as usize] = Int32GetDatum(objsubId);

    values[(Anum_pg_shdepend_refclassid - 1) as usize] = ObjectIdGetDatum(refclassId);
    values[(Anum_pg_shdepend_refobjid - 1) as usize] = ObjectIdGetDatum(refobjId);
    values[(Anum_pg_shdepend_deptype - 1) as usize] = CharGetDatum(deptype as c_char);

    tup = heap_form_tuple((*sdepRel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(sdepRel, tup);

    /* clean up */
    heap_freetuple(tup);
}

/*
 * shdepDropDependency
 *		Internal workhorse for deleting entries from pg_shdepend.
 *
 * We drop entries having the following properties:
 *	dependent object is the one identified by classId/objectId/objsubId
 *	if refclassId isn't InvalidOid, it must match the entry's refclassid
 *	if refobjId isn't InvalidOid, it must match the entry's refobjid
 *	if deptype isn't SHARED_DEPENDENCY_INVALID, it must match entry's deptype
 *
 * If drop_subobjects is true, we ignore objsubId and consider all entries
 * matching classId/objectId.
 *
 * sdepRel must be the pg_shdepend relation, already opened and suitably
 * locked.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn shdepDropDependency(
    sdepRel: Relation,
    classId: Oid,
    objectId: Oid,
    objsubId: int32,
    drop_subobjects: bool,
    refclassId: Oid,
    refobjId: Oid,
    deptype: SharedDependencyType,
) {
    let mut key = MaybeUninit::<[ScanKeyData; 4]>::uninit();
    let nkeys: c_int;
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Scan for entries matching the dependent object */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdepend_dbid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classIdGetDbId(classId)),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shdepend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_shdepend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );
    if drop_subobjects {
        nkeys = 3;
    } else {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(3),
            Anum_pg_shdepend_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum(objsubId),
        );
        nkeys = 4;
    }

    scan = systable_beginscan(
        sdepRel,
        SharedDependDependerIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let shdepForm: Form_pg_shdepend = GETSTRUCT(tup) as Form_pg_shdepend;

        /* Filter entries according to additional parameters */
        if OidIsValid(refclassId) && (*shdepForm).refclassid != refclassId {
            continue;
        }
        if OidIsValid(refobjId) && (*shdepForm).refobjid != refobjId {
            continue;
        }
        if deptype != SHARED_DEPENDENCY_INVALID
            && (*shdepForm).deptype as SharedDependencyType != deptype
        {
            continue;
        }

        /* OK, delete it */
        CatalogTupleDelete(sdepRel, &raw mut (*tup).t_self);
    }

    systable_endscan(scan);
}

/*
 * classIdGetDbId
 *
 * Get the database Id that should be used in pg_shdepend, given the OID
 * of the catalog containing the object.  For shared objects, it's 0
 * (InvalidOid); for all other objects, it's the current database Id.
 */
unsafe fn classIdGetDbId(classId: Oid) -> Oid {
    let dbId: Oid;

    if IsSharedRelation(classId) {
        dbId = InvalidOid;
    } else {
        dbId = MyDatabaseId;
    }

    dbId
}

/*
 * shdepLockAndCheckObject
 *
 * Acquire an AccessShareLock on a shared object and verify that it still
 * exists.  This is used when recording a dependency or performing another
 * operation that must protect the object against a concurrent DROP.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shdepLockAndCheckObject(classId: Oid, objectId: Oid) {
    pg_func!(shdepLockAndCheckObject);
    /* AccessShareLock is sufficient to prevent a concurrent DROP. */
    LockSharedObject(classId, objectId, 0, AccessShareLock);

    match classId {
        c if c == AuthIdRelationId as Oid => {
            if !SearchSysCacheExists1(AUTHOID, ObjectIdGetDatum(objectId)) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("role %u was concurrently dropped", objectId)
                );
            }
        }

        c if c == TableSpaceRelationId as Oid => {
            /* For lack of a syscache on pg_tablespace, do this: */
            let tablespace: *mut c_char = get_tablespace_name(objectId);

            if tablespace.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("tablespace %u was concurrently dropped", objectId)
                );
            }
            pfree(tablespace.cast::<c_void>());
        }

        c if c == DatabaseRelationId as Oid => {
            /* For lack of a syscache on pg_database, do this: */
            let database: *mut c_char = get_database_name(objectId);

            if database.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("database %u was concurrently dropped", objectId)
                );
            }
            pfree(database.cast::<c_void>());
        }

        _ => {
            elog!(ERROR, "unrecognized shared classId: %u", classId);
        }
    }
}

/*
 * storeObjectDescription
 *		Append the description of a dependent object to "descs"
 *
 * While searching for dependencies of a shared object, we stash the
 * descriptions of dependent objects we find in a single string, which we
 * later pass to ereport() in the DETAIL field when somebody attempts to
 * drop a referenced shared object.
 *
 * When type is LOCAL_OBJECT or SHARED_OBJECT, we expect object to be the
 * dependent object, deptype is the dependency type, and count is not used.
 * When type is REMOTE_OBJECT, we expect object to be the database object,
 * and count to be nonzero; deptype is not used in this case.
 */
unsafe fn storeObjectDescription(
    descs: StringInfo,
    type_: SharedDependencyObjectType,
    object: *mut ObjectAddress,
    deptype: SharedDependencyType,
    count: c_int,
) {
    pg_func!(storeObjectDescription);
    let objdesc: *mut c_char = getObjectDescription(object, false);

    /*
     * An object being dropped concurrently doesn't need to be reported.
     */
    if objdesc.is_null() {
        return;
    }

    /* separate entries with a newline */
    if (*descs).len != 0 {
        appendStringInfoChar(descs, b'\n' as c_char);
    }

    match type_ {
        LOCAL_OBJECT | SHARED_OBJECT => {
            if deptype == SHARED_DEPENDENCY_OWNER {
                appendStringInfo!(descs, _("owner of %s"), objdesc);
            } else if deptype == SHARED_DEPENDENCY_ACL {
                appendStringInfo!(descs, _("privileges for %s"), objdesc);
            } else if deptype == SHARED_DEPENDENCY_INITACL {
                appendStringInfo!(descs, _("initial privileges for %s"), objdesc);
            } else if deptype == SHARED_DEPENDENCY_POLICY {
                appendStringInfo!(descs, _("target of %s"), objdesc);
            } else if deptype == SHARED_DEPENDENCY_TABLESPACE {
                appendStringInfo!(descs, _("tablespace for %s"), objdesc);
            } else {
                elog!(ERROR, "unrecognized dependency type: %d", deptype as c_int);
            }
        }

        REMOTE_OBJECT => {
            /* translator: %s will always be "database %s" */
            appendStringInfo!(
                descs,
                ngettext("%d object in %s", "%d objects in %s", count as c_ulong),
                count,
                objdesc
            );
        }

        _ => {
            elog!(ERROR, "unrecognized object type: %d", type_ as c_int);
        }
    }

    pfree(objdesc.cast::<c_void>());
}

/*
 * shdepDropOwned
 *
 * Drop the objects owned by any one of the given RoleIds.  If a role has
 * access to an object, the grant will be removed as well (but the object
 * will not, of course).
 *
 * We can revoke grants immediately while doing the scan, but drops are
 * saved up and done all at once with performMultipleDeletions.  This
 * is necessary so that we don't get failures from trying to delete
 * interdependent objects in the wrong order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shdepDropOwned(roleids: *mut List, behavior: DropBehavior) {
    pg_func!(shdepDropOwned);
    let sdepRel: Relation;
    let mut cell: *mut ListCell;
    let deleteobjs: *mut ObjectAddresses;

    deleteobjs = new_object_addresses();

    /*
     * We don't need this strong a lock here, but we'll call routines that
     * acquire RowExclusiveLock.  Better get that right now to avoid potential
     * deadlock failures.
     */
    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    /*
     * For each role, find the dependent objects and drop them using the
     * regular (non-shared) dependency management.
     */
    foreach!(cell, roleids, {
        let roleid: Oid = lfirst_oid(cell);
        let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
        let scan: SysScanDesc;
        let mut tuple: HeapTuple;

        /* Doesn't work for pinned objects */
        if IsPinnedObject(AuthIdRelationId as Oid, roleid) {
            let mut obj = MaybeUninit::<ObjectAddress>::uninit();

            (*obj.as_mut_ptr()).classId = AuthIdRelationId as Oid;
            (*obj.as_mut_ptr()).objectId = roleid;
            (*obj.as_mut_ptr()).objectSubId = 0;

            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "cannot drop objects owned by %s because they are required by the database system",
                    getObjectDescription(obj.as_ptr(), false)
                )
            );
        }

        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_shdepend_refclassid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(AuthIdRelationId as Oid),
        );
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
            Anum_pg_shdepend_refobjid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(roleid),
        );

        scan = systable_beginscan(
            sdepRel,
            SharedDependReferenceIndexId as Oid,
            true,
            null_mut(),
            2,
            key.as_mut_ptr().cast::<ScanKeyData>(),
        );

        loop {
            tuple = systable_getnext(scan);
            if tuple.is_null() {
                break;
            }
            let sdepForm: Form_pg_shdepend = GETSTRUCT(tuple) as Form_pg_shdepend;
            let mut obj: ObjectAddress = zeroed(); /* uninitialized in the C */

            /*
             * We only operate on shared objects and objects in the current
             * database
             */
            if (*sdepForm).dbid != MyDatabaseId && (*sdepForm).dbid != InvalidOid {
                continue;
            }

            /*
             * A "break" of the C's switch is a "break 'case" here.
             */
            match (*sdepForm).deptype as c_int {
                /* Shouldn't happen */
                d if d == SHARED_DEPENDENCY_INVALID as c_int => {
                    elog!(ERROR, "unexpected dependency type");
                }
                d if d == SHARED_DEPENDENCY_POLICY as c_int => 'case: {
                    /*
                     * Try to remove role from policy; if that would leave the
                     * policy with no roles, remove the policy.
                     */
                    if !RemoveRoleFromObjectPolicy(roleid, (*sdepForm).classid, (*sdepForm).objid) {
                        obj.classId = (*sdepForm).classid;
                        obj.objectId = (*sdepForm).objid;
                        obj.objectSubId = (*sdepForm).objsubid;

                        /*
                         * Acquire lock on object, then verify this dependency
                         * is still relevant.  If not, the object might have
                         * been dropped or the policy modified.  Ignore the
                         * object in that case.
                         */
                        AcquireDeletionLock(&raw const obj, 0);
                        if !systable_recheck_tuple(scan, tuple) {
                            ReleaseDeletionLock(&raw const obj);
                            break 'case;
                        }
                        add_exact_object_address(&raw const obj, deleteobjs);
                    }
                }
                /*
                 * SHARED_DEPENDENCY_ACL falls through to
                 * SHARED_DEPENDENCY_OWNER for role grants.
                 */
                d if d == SHARED_DEPENDENCY_ACL as c_int
                    || d == SHARED_DEPENDENCY_OWNER as c_int =>
                'case: {
                    if d == SHARED_DEPENDENCY_ACL as c_int {
                        /*
                         * Dependencies on role grants are recorded using
                         * SHARED_DEPENDENCY_ACL, but unlike a regular ACL list
                         * which stores all permissions for a particular object in
                         * a single ACL array, there's a separate catalog row for
                         * each grant - so removing the grant just means removing
                         * the entire row.
                         */
                        if (*sdepForm).classid != AuthMemRelationId as Oid {
                            /*
                             * Lock tablespaces before updating their catalog
                             * tuple.
                             */
                            if (*sdepForm).classid == TableSpaceRelationId as Oid {
                                LockSharedObject(
                                    (*sdepForm).classid,
                                    (*sdepForm).objid,
                                    0,
                                    AccessShareLock,
                                );
                                if !systable_recheck_tuple(scan, tuple) {
                                    UnlockSharedObject(
                                        (*sdepForm).classid,
                                        (*sdepForm).objid,
                                        0,
                                        AccessShareLock,
                                    );
                                    break 'case;
                                }
                            }
                            RemoveRoleFromObjectACL(roleid, (*sdepForm).classid, (*sdepForm).objid);
                            break 'case;
                        }
                        /* pg_fallthrough */
                    }

                    /* case SHARED_DEPENDENCY_OWNER: */

                    /*
                     * Save it for deletion below, if it's a local object or a
                     * role grant. Other shared objects, such as databases,
                     * should not be removed here.
                     */
                    if (*sdepForm).dbid == MyDatabaseId
                        || (*sdepForm).classid == AuthMemRelationId as Oid
                    {
                        obj.classId = (*sdepForm).classid;
                        obj.objectId = (*sdepForm).objid;
                        obj.objectSubId = (*sdepForm).objsubid;
                        /* as above */
                        AcquireDeletionLock(&raw const obj, 0);
                        if !systable_recheck_tuple(scan, tuple) {
                            ReleaseDeletionLock(&raw const obj);
                            break 'case;
                        }
                        add_exact_object_address(&raw const obj, deleteobjs);
                    }
                }
                d if d == SHARED_DEPENDENCY_INITACL as c_int => {
                    /*
                     * Any mentions of the role that remain in pg_init_privs
                     * entries are just dropped.  This is the same policy as
                     * we apply to regular ACLs.
                     */

                    /* Shouldn't see a role grant here */
                    Assert!((*sdepForm).classid != AuthMemRelationId as Oid);
                    RemoveRoleFromInitPriv(
                        roleid,
                        (*sdepForm).classid,
                        (*sdepForm).objid,
                        (*sdepForm).objsubid,
                    );
                }
                _ => {}
            }
        }

        systable_endscan(scan);
    });

    /*
     * For stability of deletion-report ordering, sort the objects into
     * approximate reverse creation order before deletion.  (This might also
     * make the deletion go a bit faster, since there's less chance of having
     * to rearrange the objects due to dependencies.)
     */
    sort_object_addresses(deleteobjs);

    /* the dependency mechanism does the actual work */
    performMultipleDeletions(deleteobjs, behavior, 0);

    table_close(sdepRel, RowExclusiveLock);

    free_object_addresses(deleteobjs);
}

/*
 * shdepReassignOwned
 *
 * Change the owner of objects owned by any of the roles in roleids to
 * newrole.  Grants are not touched.
 *
 * This must check the same GetUserId() privileges as individual ALTER
 * ... OWNER TO commands.
 *
 * This should also check the same newrole privileges as ALTER ... OWNER TO
 * commands.  XXX Today, unlike ALTER TABLE and ALTER TYPE, this doesn't
 * require newrole to have CREATE privilege on the containing schema.
 * Long-term, remove the newrole privilege checks from ALTER ... OWNER TO or
 * cover them here.  The newrole checks are intended to enforce that altering
 * the owner doesn't do anything you couldn't do by dropping and recreating
 * the object.  Failing to achieve that goal is a bug but not a vulnerability.
 *
 * There's also an ambiguity in the "same newrole privileges" goal.  When
 * running more than one ALTER ... OWNER TO, order of commands can affect
 * success of privilege checks.  For example, ALTER SCHEMA ... OWNER TO can
 * change the success or failure of privilege checks in future ALTER FUNCTION
 * ... OWNER.  ALTER DATABASE ... OWNER TO can change future ALTER PUBLICATION
 * ... OWNER.  This operation runs ownership changes in an unspecified order,
 * currently tied to catalog tuple physical order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shdepReassignOwned(roleids: *mut List, newrole: Oid) {
    pg_func!(shdepReassignOwned);
    let sdepRel: Relation;
    let mut cell: *mut ListCell;

    /*
     * We don't need this strong a lock here, but we'll call routines that
     * acquire RowExclusiveLock.  Better get that right now to avoid potential
     * deadlock problems.
     */
    sdepRel = table_open(SharedDependRelationId as Oid, RowExclusiveLock);

    foreach!(cell, roleids, {
        let scan: SysScanDesc;
        let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
        let mut tuple: HeapTuple;
        let roleid: Oid = lfirst_oid(cell);

        /* Refuse to work on pinned roles */
        if IsPinnedObject(AuthIdRelationId as Oid, roleid) {
            let mut obj = MaybeUninit::<ObjectAddress>::uninit();

            (*obj.as_mut_ptr()).classId = AuthIdRelationId as Oid;
            (*obj.as_mut_ptr()).objectId = roleid;
            (*obj.as_mut_ptr()).objectSubId = 0;

            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "cannot reassign ownership of objects owned by %s because they are required by the database system",
                    getObjectDescription(obj.as_ptr(), false)
                )
            );

            /*
             * There's no need to tell the whole truth, which is that we
             * didn't track these dependencies at all ...
             */
        }

        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_shdepend_refclassid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(AuthIdRelationId as Oid),
        );
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
            Anum_pg_shdepend_refobjid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(roleid),
        );

        scan = systable_beginscan(
            sdepRel,
            SharedDependReferenceIndexId as Oid,
            true,
            null_mut(),
            2,
            key.as_mut_ptr().cast::<ScanKeyData>(),
        );

        loop {
            tuple = systable_getnext(scan);
            if tuple.is_null() {
                break;
            }
            let sdepForm: Form_pg_shdepend = GETSTRUCT(tuple) as Form_pg_shdepend;
            let cxt: MemoryContext;
            let oldcxt: MemoryContext;

            /*
             * We only operate on shared objects and objects in the current
             * database
             */
            if (*sdepForm).dbid != MyDatabaseId && (*sdepForm).dbid != InvalidOid {
                continue;
            }

            /*
             * The various DDL routines called here tend to leak memory in
             * CurrentMemoryContext.  That's not a problem when they're only
             * called once per command; but in this usage where we might be
             * touching many objects, it can amount to a serious memory leak.
             * Fix that by running each call in a short-lived context.
             */
            cxt = AllocSetContextCreate(
                CurrentMemoryContext,
                c"shdepReassignOwned",
                /* ALLOCSET_DEFAULT_SIZES */
                ALLOCSET_DEFAULT_MINSIZE as Size,
                ALLOCSET_DEFAULT_INITSIZE as Size,
                ALLOCSET_DEFAULT_MAXSIZE as Size,
            );
            oldcxt = MemoryContextSwitchTo(cxt);

            /* Perform the appropriate processing */
            match (*sdepForm).deptype as c_int {
                d if d == SHARED_DEPENDENCY_OWNER as c_int => 'case: {
                    /* Lock tablespaces before updating their catalog tuple. */
                    if (*sdepForm).classid == TableSpaceRelationId as Oid {
                        LockSharedObject(
                            (*sdepForm).classid,
                            (*sdepForm).objid,
                            0,
                            AccessShareLock,
                        );
                        if !systable_recheck_tuple(scan, tuple) {
                            UnlockSharedObject(
                                (*sdepForm).classid,
                                (*sdepForm).objid,
                                0,
                                AccessShareLock,
                            );
                            break 'case;
                        }
                    }
                    shdepReassignOwned_Owner(sdepForm, roleid, newrole);
                }
                d if d == SHARED_DEPENDENCY_INITACL as c_int => {
                    shdepReassignOwned_InitAcl(sdepForm, roleid, newrole);
                }
                d if d == SHARED_DEPENDENCY_ACL as c_int
                    || d == SHARED_DEPENDENCY_POLICY as c_int
                    || d == SHARED_DEPENDENCY_TABLESPACE as c_int =>
                { /* Nothing to do for these entry types */ }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized dependency type: %d",
                        (*sdepForm).deptype as c_int
                    );
                }
            }

            /* Clean up */
            MemoryContextSwitchTo(oldcxt);
            MemoryContextDelete(cxt);

            /* Make sure the next iteration will see my changes */
            CommandCounterIncrement();
        }

        systable_endscan(scan);
    });

    table_close(sdepRel, RowExclusiveLock);
}

/*
 * shdepReassignOwned_Owner
 *
 * shdepReassignOwned's processing of SHARED_DEPENDENCY_OWNER entries
 */
unsafe fn shdepReassignOwned_Owner(sdepForm: Form_pg_shdepend, oldrole: Oid, newrole: Oid) {
    pg_func!(shdepReassignOwned_Owner);
    /* mirror AlterDatabaseOwner() privilege check */
    if (*sdepForm).classid == DatabaseRelationId as Oid
        && oldrole != newrole
        && !have_createdb_privilege()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to change owner of database")
        );
    }

    /* Issue the appropriate ALTER OWNER call */
    match (*sdepForm).classid {
        c if c == TypeRelationId as Oid => {
            AlterTypeOwner_oid((*sdepForm).objid, newrole, true);
        }

        c if c == NamespaceRelationId as Oid => {
            AlterSchemaOwner_oid((*sdepForm).objid, newrole);
        }

        c if c == RelationRelationId as Oid => {
            /*
             * Pass recursing = true so that we don't fail on indexes, owned
             * sequences, etc when we happen to visit them before their parent
             * table.
             */
            ATExecChangeOwner((*sdepForm).objid, newrole, true, AccessExclusiveLock);
        }

        c if c == DefaultAclRelationId as Oid => {
            /*
             * Ignore default ACLs; they should be handled by DROP OWNED, not
             * REASSIGN OWNED.
             */
        }

        c if c == UserMappingRelationId as Oid => { /* ditto */ }

        c if c == ForeignServerRelationId as Oid => {
            AlterForeignServerOwner_oid((*sdepForm).objid, newrole);
        }

        c if c == ForeignDataWrapperRelationId as Oid => {
            AlterForeignDataWrapperOwner_oid((*sdepForm).objid, newrole);
        }

        c if c == EventTriggerRelationId as Oid => {
            AlterEventTriggerOwner_oid((*sdepForm).objid, newrole);
        }

        c if c == PublicationRelationId as Oid => {
            AlterPublicationOwner_oid((*sdepForm).objid, newrole);
        }

        c if c == SubscriptionRelationId as Oid => {
            AlterSubscriptionOwner_oid((*sdepForm).objid, newrole);
        }

        /* Generic alter owner cases */
        c if c == CollationRelationId as Oid
            || c == ConversionRelationId as Oid
            || c == OperatorRelationId as Oid
            || c == ProcedureRelationId as Oid
            || c == LanguageRelationId as Oid
            || c == LargeObjectRelationId as Oid
            || c == OperatorFamilyRelationId as Oid
            || c == OperatorClassRelationId as Oid
            || c == ExtensionRelationId as Oid
            || c == StatisticExtRelationId as Oid
            || c == TableSpaceRelationId as Oid
            || c == DatabaseRelationId as Oid
            || c == TSConfigRelationId as Oid
            || c == TSDictionaryRelationId as Oid =>
        {
            AlterObjectOwner_internal((*sdepForm).classid, (*sdepForm).objid, newrole);
        }

        _ => {
            elog!(ERROR, "unexpected classid %u", (*sdepForm).classid);
        }
    }
}

/*
 * shdepReassignOwned_InitAcl
 *
 * shdepReassignOwned's processing of SHARED_DEPENDENCY_INITACL entries
 */
unsafe fn shdepReassignOwned_InitAcl(sdepForm: Form_pg_shdepend, oldrole: Oid, newrole: Oid) {
    /*
     * Currently, REASSIGN OWNED replaces mentions of oldrole with newrole in
     * pg_init_privs entries, just as it does in the object's regular ACL.
     * This is less than ideal, since pg_init_privs ought to retain a
     * historical record of the situation at the end of CREATE EXTENSION.
     * However, there are two big stumbling blocks to doing something
     * different:
     *
     * 1. If we don't replace the references, what is to happen if the old
     * role gets dropped?  (DROP OWNED's current answer is to just delete the
     * pg_init_privs entry, which is surely ahistorical.)
     *
     * 2. It's unlikely that pg_dump will cope nicely with pg_init_privs
     * entries that are based on a different owner than the object now has ---
     * the more so given that pg_init_privs doesn't record the original owner
     * explicitly.  (This problem actually exists anyway given that a bare
     * ALTER OWNER won't update pg_init_privs, but we don't need REASSIGN
     * OWNED making it worse.)
     */
    ReplaceRoleInInitPriv(
        oldrole,
        newrole,
        (*sdepForm).classid,
        (*sdepForm).objid,
        (*sdepForm).objsubid,
    );
}
