/*-------------------------------------------------------------------------
 *
 * pg_depend.rs
 *	  routines to support manipulation of the pg_depend relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_depend.rs
 *
 * Ported from pg_depend.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(recordDependencyOn(_, _, _));
pg_check_decl!(recordMultipleDependencies(_, _, _, _));
pg_check_decl!(recordDependencyOnCurrentExtension(_, _));
pg_check_decl!(checkMembershipInCurrentExtension(_));
pg_check_decl!(deleteDependencyRecordsFor(_, _, _));
pg_check_decl!(deleteDependencyRecordsForClass(_, _, _, _));
pg_check_decl!(deleteDependencyRecordsForSpecific(_, _, _, _, _));
pg_check_decl!(changeDependencyFor(_, _, _, _, _));
pg_check_decl!(changeDependenciesOf(_, _, _));
pg_check_decl!(changeDependenciesOn(_, _, _));
pg_check_decl!(getExtensionOfObject(_, _));
pg_check_decl!(getAutoExtensionsOfObject(_, _));
pg_check_decl!(getExtensionType(_, _));
pg_check_decl!(sequenceIsOwned(_, _, _, _));
pg_check_decl!(getOwnedSequences(_));
pg_check_decl!(getIdentitySequence(_, _, _));
pg_check_decl!(get_index_constraint(_));
pg_check_decl!(get_index_ref_constraints(_));

/*
 * Record a dependency between 2 objects via their respective ObjectAddress.
 * The first argument is the dependent object, the second the one it
 * references.
 *
 * This simply creates an entry in pg_depend, without any other processing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOn(
    depender: *const ObjectAddress,
    referenced: *const ObjectAddress,
    behavior: DependencyType,
) {
    recordMultipleDependencies(depender, referenced, 1, behavior);
}

/*
 * Record multiple dependencies (of the same kind) for a single dependent
 * object.  This has a little less overhead than recording each separately.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordMultipleDependencies(
    depender: *const ObjectAddress,
    mut referenced: *const ObjectAddress,
    nreferenced: c_int,
    behavior: DependencyType,
) {
    let dependDesc: Relation;
    let mut indstate: CatalogIndexState;
    let slot: *mut *mut TupleTableSlot;
    let mut i: c_int;
    let max_slots: c_int;
    let mut slot_init_count: c_int;
    let mut slot_stored_count: c_int;

    if nreferenced <= 0 {
        return; /* nothing to do */
    }

    /*
     * During bootstrap, do nothing since pg_depend may not exist yet.
     *
     * Objects created during bootstrap are most likely pinned, and the few
     * that are not do not have dependencies on each other, so that there
     * would be no need to make a pg_depend entry anyway.
     */
    if IsBootstrapProcessingMode() {
        return;
    }

    dependDesc = table_open(DependRelationId as Oid, RowExclusiveLock);

    /*
     * Allocate the slots to use, but delay costly initialization until we
     * know that they will be used.
     */
    /* Min() of an int and a size_t compares and yields size_t */
    max_slots = Min(
        nreferenced as usize,
        MAX_CATALOG_MULTI_INSERT_BYTES as usize / size_of::<FormData_pg_depend>(),
    ) as c_int;
    slot = palloc_array::<*mut TupleTableSlot>(max_slots as Size);

    /* Don't open indexes unless we need to make an update */
    indstate = null_mut();

    /* number of slots currently storing tuples */
    slot_stored_count = 0;
    /* number of slots currently initialized */
    slot_init_count = 0;
    i = 0;
    while i < nreferenced {
        /*
         * If the referenced object is pinned by the system, there's no real
         * need to record dependencies on it.  This saves lots of space in
         * pg_depend, so it's worth the time taken to check.
         */
        if isObjectPinned(referenced) {
            i += 1;
            referenced = referenced.add(1);
            continue;
        }

        /*
         * Make sure the new referenced object doesn't go away while we record
         * the dependency.  DROP routines should lock the object exclusively
         * before they check dependencies.
         */
        dependencyLockAndCheckObject((*referenced).classId, (*referenced).objectId);

        if slot_init_count < max_slots {
            *slot.offset(slot_stored_count as isize) =
                MakeSingleTupleTableSlot(RelationGetDescr(dependDesc), &raw const TTSOpsHeapTuple);
            slot_init_count += 1;
        }

        ExecClearTuple(*slot.offset(slot_stored_count as isize));

        /*
         * Record the dependency.  Note we don't bother to check for duplicate
         * dependencies; there's no harm in them.
         */
        let cur: *mut TupleTableSlot = *slot.offset(slot_stored_count as isize);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_refclassid - 1) as isize) =
            ObjectIdGetDatum((*referenced).classId);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_refobjid - 1) as isize) =
            ObjectIdGetDatum((*referenced).objectId);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_refobjsubid - 1) as isize) =
            Int32GetDatum((*referenced).objectSubId);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_deptype - 1) as isize) = CharGetDatum(behavior as c_char);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_classid - 1) as isize) = ObjectIdGetDatum((*depender).classId);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_objid - 1) as isize) = ObjectIdGetDatum((*depender).objectId);
        *(*cur)
            .tts_values
            .offset((Anum_pg_depend_objsubid - 1) as isize) =
            Int32GetDatum((*depender).objectSubId);

        memset(
            (*cur).tts_isnull.cast(),
            false as c_int,
            ((*(*cur).tts_tupleDescriptor).natts as usize).wrapping_mul(size_of::<bool>()),
        );

        ExecStoreVirtualTuple(cur);
        slot_stored_count += 1;

        /* If slots are full, insert a batch of tuples */
        if slot_stored_count == max_slots {
            /* fetch index info only when we know we need it */
            if indstate.is_null() {
                indstate = CatalogOpenIndexes(dependDesc);
            }

            CatalogTuplesMultiInsertWithInfo(dependDesc, slot, slot_stored_count, indstate);
            slot_stored_count = 0;
        }

        i += 1;
        referenced = referenced.add(1);
    }

    /* Insert any tuples left in the buffer */
    if slot_stored_count > 0 {
        /* fetch index info only when we know we need it */
        if indstate.is_null() {
            indstate = CatalogOpenIndexes(dependDesc);
        }

        CatalogTuplesMultiInsertWithInfo(dependDesc, slot, slot_stored_count, indstate);
    }

    if !indstate.is_null() {
        CatalogCloseIndexes(indstate);
    }

    table_close(dependDesc, RowExclusiveLock);

    /* Drop only the number of slots used */
    i = 0;
    while i < slot_init_count {
        ExecDropSingleTupleTableSlot(*slot.offset(i as isize));
        i += 1;
    }
    pfree(slot.cast());
}

/*
 * If we are executing a CREATE EXTENSION operation, mark the given object
 * as being a member of the extension, or check that it already is one.
 * Otherwise, do nothing.
 *
 * This must be called during creation of any user-definable object type
 * that could be a member of an extension.
 *
 * isReplace must be true if the object already existed, and false if it is
 * newly created.  In the former case we insist that it already be a member
 * of the current extension.  In the latter case we can skip checking whether
 * it is already a member of any extension.
 *
 * Note: isReplace = true is typically used when updating an object in
 * CREATE OR REPLACE and similar commands.  We used to allow the target
 * object to not already be an extension member, instead silently absorbing
 * it into the current extension.  However, this was both error-prone
 * (extensions might accidentally overwrite free-standing objects) and
 * a security hazard (since the object would retain its previous ownership).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOnCurrentExtension(
    object: *const ObjectAddress,
    isReplace: bool,
) {
    pg_func!(recordDependencyOnCurrentExtension);

    /* Only whole objects can be extension members */
    Assert!((*object).objectSubId == 0);

    if creating_extension {
        let mut extension = MaybeUninit::<ObjectAddress>::uninit();

        /* Only need to check for existing membership if isReplace */
        if isReplace {
            let oldext: Oid;

            /*
             * Side note: these catalog lookups are safe only because the
             * object is a pre-existing one.  In the not-isReplace case, the
             * caller has most likely not yet done a CommandCounterIncrement
             * that would make the new object visible.
             */
            oldext = getExtensionOfObject((*object).classId, (*object).objectId);
            if OidIsValid(oldext) {
                /* If already a member of this extension, nothing to do */
                if oldext == CurrentExtensionObject {
                    return;
                }
                /* Already a member of some other extension, so reject */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "%s is already a member of extension \"%s\"",
                        getObjectDescription(object, false),
                        get_extension_name(oldext)
                    )
                );
            }
            /* It's a free-standing object, so reject */
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "%s is not a member of extension \"%s\"",
                    getObjectDescription(object, false),
                    get_extension_name(CurrentExtensionObject)
                ),
                errdetail!(
                    "An extension is not allowed to replace an object that it does not own."
                )
            );
        }

        /* OK, record it as a member of CurrentExtensionObject */
        (*extension.as_mut_ptr()).classId = ExtensionRelationId as Oid;
        (*extension.as_mut_ptr()).objectId = CurrentExtensionObject;
        (*extension.as_mut_ptr()).objectSubId = 0;

        recordDependencyOn(object, extension.as_ptr(), DEPENDENCY_EXTENSION);
    }
}

/*
 * If we are executing a CREATE EXTENSION operation, check that the given
 * object is a member of the extension, and throw an error if it isn't.
 * Otherwise, do nothing.
 *
 * This must be called whenever a CREATE IF NOT EXISTS operation (for an
 * object type that can be an extension member) has found that an object of
 * the desired name already exists.  It is insecure for an extension to use
 * IF NOT EXISTS except when the conflicting object is already an extension
 * member; otherwise a hostile user could substitute an object with arbitrary
 * properties.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkMembershipInCurrentExtension(object: *const ObjectAddress) {
    pg_func!(checkMembershipInCurrentExtension);

    /*
     * This is actually the same condition tested in
     * recordDependencyOnCurrentExtension; but we want to issue a
     * differently-worded error, and anyway it would be pretty confusing to
     * call recordDependencyOnCurrentExtension in these circumstances.
     */

    /* Only whole objects can be extension members */
    Assert!((*object).objectSubId == 0);

    if creating_extension {
        let oldext: Oid;

        oldext = getExtensionOfObject((*object).classId, (*object).objectId);
        /* If already a member of this extension, OK */
        if oldext == CurrentExtensionObject {
            return;
        }
        /* Else complain */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "%s is not a member of extension \"%s\"",
                getObjectDescription(object, false),
                get_extension_name(CurrentExtensionObject)
            ),
            errdetail!(
                "An extension may only use CREATE ... IF NOT EXISTS to skip object creation if the conflicting object is one that it already owns."
            )
        );
    }
}

/*
 * deleteDependencyRecordsFor -- delete all records with given depender
 * classId/objectId.  Returns the number of records deleted.
 *
 * This is used when redefining an existing object.  Links leading to the
 * object do not change, and links leading from it will be recreated
 * (possibly with some differences from before).
 *
 * If skipExtensionDeps is true, we do not delete any dependencies that
 * show that the given object is a member of an extension.  This avoids
 * needing a lot of extra logic to fetch and recreate that dependency.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deleteDependencyRecordsFor(
    classId: Oid,
    objectId: Oid,
    skipExtensionDeps: bool,
) -> c_long {
    let mut count: c_long = 0;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        if skipExtensionDeps
            && (*(GETSTRUCT(tup) as Form_pg_depend)).deptype as c_int
                == DEPENDENCY_EXTENSION as c_int
        {
            continue;
        }

        CatalogTupleDelete(depRel, &raw mut (*tup).t_self);
        count += 1;
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    count
}

/*
 * deleteDependencyRecordsForClass -- delete all records with given depender
 * classId/objectId, dependee classId, and deptype.
 * Returns the number of records deleted.
 *
 * This is a variant of deleteDependencyRecordsFor, useful when revoking
 * an object property that is expressed by a dependency record (such as
 * extension membership).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deleteDependencyRecordsForClass(
    classId: Oid,
    objectId: Oid,
    refclassId: Oid,
    deptype: c_char,
) -> c_long {
    let mut count: c_long = 0;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).refclassid == refclassId && (*depform).deptype == deptype {
            CatalogTupleDelete(depRel, &raw mut (*tup).t_self);
            count += 1;
        }
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    count
}

/*
 * deleteDependencyRecordsForSpecific -- delete all records with given depender
 * classId/objectId, dependee classId/objectId, of the given deptype.
 * Returns the number of records deleted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deleteDependencyRecordsForSpecific(
    classId: Oid,
    objectId: Oid,
    deptype: c_char,
    refclassId: Oid,
    refobjectId: Oid,
) -> c_long {
    let mut count: c_long = 0;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).refclassid == refclassId
            && (*depform).refobjid == refobjectId
            && (*depform).deptype == deptype
        {
            CatalogTupleDelete(depRel, &raw mut (*tup).t_self);
            count += 1;
        }
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    count
}

/*
 * Adjust dependency record(s) to point to a different object of the same type
 *
 * classId/objectId specify the referencing object.
 * refClassId/oldRefObjectId specify the old referenced object.
 * newRefObjectId is the new referenced object (must be of class refClassId).
 *
 * Note the lack of objsubid parameters.  If there are subobject references
 * they will all be readjusted.  Also, there is an expectation that we are
 * dealing with NORMAL dependencies: if we have to replace an (implicit)
 * dependency on a pinned object with an explicit dependency on an unpinned
 * one, the new one will be NORMAL.
 *
 * Returns the number of records updated -- zero indicates a problem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn changeDependencyFor(
    classId: Oid,
    objectId: Oid,
    refClassId: Oid,
    oldRefObjectId: Oid,
    newRefObjectId: Oid,
) -> c_long {
    let mut count: c_long = 0;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let mut objAddr = MaybeUninit::<ObjectAddress>::uninit();
    let mut depAddr = MaybeUninit::<ObjectAddress>::uninit();
    let oldIsPinned: bool;
    let newIsPinned: bool;

    /*
     * Check to see if either oldRefObjectId or newRefObjectId is pinned.
     * Pinned objects should not have any dependency entries pointing to them,
     * so in these cases we should add or remove a pg_depend entry, or do
     * nothing at all, rather than update an entry as in the normal case.
     */
    (*objAddr.as_mut_ptr()).classId = refClassId;
    (*objAddr.as_mut_ptr()).objectId = oldRefObjectId;
    (*objAddr.as_mut_ptr()).objectSubId = 0;

    oldIsPinned = isObjectPinned(objAddr.as_ptr());

    (*objAddr.as_mut_ptr()).objectId = newRefObjectId;

    newIsPinned = isObjectPinned(objAddr.as_ptr());

    if oldIsPinned {
        /*
         * If both are pinned, we need do nothing.  However, return 1 not 0,
         * else callers will think this is an error case.
         */
        if newIsPinned {
            return 1;
        }

        /*
         * There is no old dependency record, but we should insert a new one.
         * Assume a normal dependency is wanted.
         */
        (*depAddr.as_mut_ptr()).classId = classId;
        (*depAddr.as_mut_ptr()).objectId = objectId;
        (*depAddr.as_mut_ptr()).objectSubId = 0;
        recordDependencyOn(depAddr.as_ptr(), objAddr.as_ptr(), DEPENDENCY_NORMAL);

        return 1;
    }

    /*
     * Make sure the new referenced object doesn't go away while we record the
     * dependency.
     */
    if !newIsPinned {
        dependencyLockAndCheckObject(refClassId, newRefObjectId);
    }

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    /* There should be existing dependency record(s), so search. */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let mut depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).refclassid == refClassId && (*depform).refobjid == oldRefObjectId {
            if newIsPinned {
                CatalogTupleDelete(depRel, &raw mut (*tup).t_self);
            } else {
                /* make a modifiable copy */
                tup = heap_copytuple(tup);
                depform = GETSTRUCT(tup) as Form_pg_depend;

                (*depform).refobjid = newRefObjectId;

                CatalogTupleUpdate(depRel, &raw mut (*tup).t_self, tup);

                heap_freetuple(tup);
            }

            count += 1;
        }
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    count
}

/*
 * Adjust all dependency records to come from a different object of the same type
 *
 * classId/oldObjectId specify the old referencing object.
 * newObjectId is the new referencing object (must be of class classId).
 *
 * Returns the number of records updated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn changeDependenciesOf(
    classId: Oid,
    oldObjectId: Oid,
    newObjectId: Oid,
) -> c_long {
    let mut count: c_long = 0;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oldObjectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let depform: Form_pg_depend;

        /* make a modifiable copy */
        tup = heap_copytuple(tup);
        depform = GETSTRUCT(tup) as Form_pg_depend;

        (*depform).objid = newObjectId;

        CatalogTupleUpdate(depRel, &raw mut (*tup).t_self, tup);

        heap_freetuple(tup);

        count += 1;
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    count
}

/*
 * Adjust all dependency records to point to a different object of the same type
 *
 * refClassId/oldRefObjectId specify the old referenced object.
 * newRefObjectId is the new referenced object (must be of class refClassId).
 *
 * Returns the number of records updated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn changeDependenciesOn(
    refClassId: Oid,
    oldRefObjectId: Oid,
    newRefObjectId: Oid,
) -> c_long {
    pg_func!(changeDependenciesOn);
    let mut count: c_long = 0;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let mut objAddr = MaybeUninit::<ObjectAddress>::uninit();
    let newIsPinned: bool;

    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    /*
     * If oldRefObjectId is pinned, there won't be any dependency entries on
     * it --- we can't cope in that case.  (This isn't really worth expending
     * code to fix, in current usage; it just means you can't rename stuff out
     * of pg_catalog, which would likely be a bad move anyway.)
     */
    (*objAddr.as_mut_ptr()).classId = refClassId;
    (*objAddr.as_mut_ptr()).objectId = oldRefObjectId;
    (*objAddr.as_mut_ptr()).objectSubId = 0;

    if isObjectPinned(objAddr.as_ptr()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot remove dependency on %s because it is a system object",
                getObjectDescription(objAddr.as_ptr(), false)
            )
        );
    }

    /*
     * We can handle adding a dependency on something pinned, though, since
     * that just means deleting the dependency entry.
     */
    (*objAddr.as_mut_ptr()).objectId = newRefObjectId;

    newIsPinned = isObjectPinned(objAddr.as_ptr());

    /* Now search for dependency records */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(refClassId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oldRefObjectId),
    );

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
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
        if newIsPinned {
            CatalogTupleDelete(depRel, &raw mut (*tup).t_self);
        } else {
            let depform: Form_pg_depend;

            /* make a modifiable copy */
            tup = heap_copytuple(tup);
            depform = GETSTRUCT(tup) as Form_pg_depend;

            (*depform).refobjid = newRefObjectId;

            CatalogTupleUpdate(depRel, &raw mut (*tup).t_self, tup);

            heap_freetuple(tup);
        }

        count += 1;
    }

    systable_endscan(scan);

    table_close(depRel, RowExclusiveLock);

    count
}

/*
 * isObjectPinned()
 *
 * Test if an object is required for basic database functionality.
 *
 * The passed subId, if any, is ignored; we assume that only whole objects
 * are pinned (and that this implies pinning their components).
 */
unsafe fn isObjectPinned(object: *const ObjectAddress) -> bool {
    IsPinnedObject((*object).classId, (*object).objectId)
}

/*
 * dependencyLockAndCheckObject
 *
 * Lock the object that we are about to record a dependency on.  After it's
 * locked, verify that it hasn't been dropped while we weren't looking.  If it
 * has been dropped, throw an an error.
 *
 * If the caller already holds a lock that conflicts with DROP
 * (AccessShareLock or stronger), this does nothing.  Callers should acquire
 * locks already when they look up the referenced objects, but many callers
 * currently do not.  This is a backstop to make sure that we don't record a
 * bogus reference permanently in the catalogs in that case.  In the future,
 * after we have tightened up all the callers to acquire locks earlier, this
 * could just verify that the object is already locked and throw an error if
 * not.
 */
unsafe fn dependencyLockAndCheckObject(classId: Oid, objectId: Oid) {
    pg_func!(dependencyLockAndCheckObject);

    /*
     * Pinned objects cannot be dropped concurrently, and callers checked this
     * already.
     */
    Assert!(!IsPinnedObject(classId, objectId));

    if classId != RelationRelationId as Oid {
        let mut tag = MaybeUninit::<LOCKTAG>::uninit();
        let cache: SysCacheIdentifier;
        let rel: Relation;
        let scan: SysScanDesc;
        let mut skey = MaybeUninit::<ScanKeyData>::uninit();
        let tuple: HeapTuple;

        SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), MyDatabaseId, classId, objectId, 0);

        if LockHeldByMe(tag.as_ptr(), AccessShareLock, true) {
            return;
        }

        /* Assume we should lock the whole object not a sub-object */
        LockDatabaseObject(classId, objectId, 0, AccessShareLock);

        /*
         * Check that the object still exists.  If the catalog has a suitable
         * syscache, check that first.
         */
        cache = get_object_catcache_oid(classId);
        if cache != SYSCACHEID_INVALID {
            if SearchSysCacheExists1(cache, ObjectIdGetDatum(objectId)) {
                return;
            }
        }

        /*
         * If it's not found in the syscache, or there's no suitable syscache
         * we can use, scan the catalog table using SnapshotSelf.  This
         * handles the case that it's an object we just created (for example,
         * if it's a composite type created as part of creating a table).
         */
        rel = table_open(classId, AccessShareLock);

        ScanKeyInit(
            skey.as_mut_ptr(),
            get_object_attnum_oid(classId),
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(objectId),
        );

        scan = systable_beginscan(
            rel,
            get_object_oid_index(classId),
            true,
            SnapshotSelf(),
            1,
            skey.as_mut_ptr(),
        );

        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "referenced %s was concurrently dropped",
                    get_object_class_descr(classId)
                )
            );
        }

        systable_endscan(scan);
        table_close(rel, AccessShareLock);
    } else {
        /*
         * Same logic for pg_class entries, but locking relations is handled
         * by different functions.
         *
         * Callers are more careful with locking relations than other objects,
         * so we should already have a lock on the relation, or on another
         * object that indirectly prevents the relation from being dropped.
         * For example, we might have a strong lock on a table while adding
         * dependency to its index.  However, we cannot detect the indirectly
         * protected case here easily.  To err on the safe side, acquire a
         * lock directly on the relation if we're not holding one already.
         */

        /* all shared relations are pinned */
        Assert!(!IsSharedRelation(objectId));

        if CheckRelationOidLockedByMe(objectId, AccessShareLock, true) {
            return;
        }
        LockRelationOid(objectId, AccessShareLock);

        if SearchSysCacheExists1(RELOID, ObjectIdGetDatum(objectId)) {
            return;
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("referenced relation was concurrently dropped")
        );
    }
}

/*
 * Various special-purpose lookups and manipulations of pg_depend.
 */

/*
 * Find the extension containing the specified object, if any
 *
 * Returns the OID of the extension, or InvalidOid if the object does not
 * belong to any extension.
 *
 * Extension membership is marked by an EXTENSION dependency from the object
 * to the extension.  Note that the result will be indeterminate if pg_depend
 * contains links from this object to more than one extension ... but that
 * should never happen.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getExtensionOfObject(classId: Oid, objectId: Oid) -> Oid {
    let mut result: Oid = InvalidOid;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).refclassid == ExtensionRelationId as Oid
            && (*depform).deptype as c_int == DEPENDENCY_EXTENSION as c_int
        {
            result = (*depform).refobjid;
            break; /* no need to keep scanning */
        }
    }

    systable_endscan(scan);

    table_close(depRel, AccessShareLock);

    result
}

/*
 * Return (possibly NIL) list of extensions that the given object depends on
 * in DEPENDENCY_AUTO_EXTENSION mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getAutoExtensionsOfObject(classId: Oid, objectId: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(objectId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).refclassid == ExtensionRelationId as Oid
            && (*depform).deptype as c_int == DEPENDENCY_AUTO_EXTENSION as c_int
        {
            result = lappend_oid(result, (*depform).refobjid);
        }
    }

    systable_endscan(scan);

    table_close(depRel, AccessShareLock);

    result
}

/*
 * Look up a type belonging to an extension.
 *
 * Returns the type's OID, or InvalidOid if not found.
 *
 * Notice that the type is specified by name only, without a schema.
 * That's because this will typically be used by relocatable extensions
 * which can't make a-priori assumptions about which schema their objects
 * are in.  As long as the extension only defines one type of this name,
 * the answer is unique anyway.
 *
 * We might later add the ability to look up functions, operators, etc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getExtensionType(extensionOid: Oid, typname: *const c_char) -> Oid {
    let mut result: Oid = InvalidOid;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(ExtensionRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(extensionOid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_refobjsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(0),
    );

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).classid == TypeRelationId as Oid
            && (*depform).deptype as c_int == DEPENDENCY_EXTENSION as c_int
        {
            let typoid: Oid = (*depform).objid;
            let typtup: HeapTuple;

            typtup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typoid));
            if !HeapTupleIsValid(typtup) {
                continue; /* should we throw an error? */
            }
            if strcmp(
                NameStr(&raw const (*(GETSTRUCT(typtup) as Form_pg_type)).typname),
                typname,
            ) == 0
            {
                result = typoid;
                ReleaseSysCache(typtup);
                break; /* no need to keep searching */
            }
            ReleaseSysCache(typtup);
        }
    }

    systable_endscan(scan);

    table_close(depRel, AccessShareLock);

    result
}

/*
 * Detect whether a sequence is marked as "owned" by a column
 *
 * An ownership marker is an AUTO or INTERNAL dependency from the sequence to the
 * column.  If we find one, store the identity of the owning column
 * into *tableId and *colId and return true; else return false.
 *
 * Note: if there's more than one such pg_depend entry then you get
 * a random one of them returned into the out parameters.  This should
 * not happen, though.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sequenceIsOwned(
    seqId: Oid,
    deptype: c_char,
    tableId: *mut Oid,
    colId: *mut int32,
) -> bool {
    let mut ret: bool = false;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(seqId),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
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
        let depform: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        if (*depform).refclassid == RelationRelationId as Oid && (*depform).deptype == deptype {
            *tableId = (*depform).refobjid;
            *colId = (*depform).refobjsubid;
            ret = true;
            break; /* no need to keep scanning */
        }
    }

    systable_endscan(scan);

    table_close(depRel, AccessShareLock);

    ret
}

/*
 * Collect a list of OIDs of all sequences owned by the specified relation,
 * and column if specified.  If deptype is not zero, then only find sequences
 * with the specified dependency type.
 */
unsafe fn getOwnedSequences_internal(relid: Oid, attnum: AttrNumber, deptype: c_char) -> *mut List {
    let mut result: *mut List = NIL;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    if attnum != 0 {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_depend_refobjsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum(attnum as int32),
        );
    }

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        if attnum != 0 { 3 } else { 2 },
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let deprec: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        /*
         * We assume any auto or internal dependency of a sequence on a column
         * must be what we are looking for.  (We need the relkind test because
         * indexes can also have auto dependencies on columns.)
         */
        if (*deprec).classid == RelationRelationId as Oid
            && (*deprec).objsubid == 0
            && (*deprec).refobjsubid != 0
            && ((*deprec).deptype as c_int == DEPENDENCY_AUTO as c_int
                || (*deprec).deptype as c_int == DEPENDENCY_INTERNAL as c_int)
            && get_rel_relkind((*deprec).objid) as c_int == RELKIND_SEQUENCE as c_int
        {
            if deptype == 0 || (*deprec).deptype == deptype {
                result = lappend_oid(result, (*deprec).objid);
            }
        }
    }

    systable_endscan(scan);

    table_close(depRel, AccessShareLock);

    result
}

/*
 * Collect a list of OIDs of all sequences owned (identity or serial) by the
 * specified relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getOwnedSequences(relid: Oid) -> *mut List {
    getOwnedSequences_internal(relid, 0, 0)
}

/*
 * Get owned identity sequence, error if not exactly one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getIdentitySequence(
    rel: Relation,
    mut attnum: AttrNumber,
    missing_ok: bool,
) -> Oid {
    pg_func!(getIdentitySequence);
    let mut relid: Oid = RelationGetRelid(rel);
    let seqlist: *mut List;

    /*
     * The identity sequence is associated with the topmost partitioned table,
     * which might have column order different than the given partition.
     */
    if (*RelationGetForm(rel)).relispartition {
        let ancestors: *mut List = get_partition_ancestors(relid);
        let attname: *const c_char = get_attname(relid, attnum, false);

        relid = llast_oid(ancestors);
        attnum = get_attnum(relid, attname);
        if attnum as c_int == InvalidAttrNumber {
            elog!(
                ERROR,
                "cache lookup failed for attribute \"%s\" of relation %u",
                attname,
                relid
            );
        }
        list_free(ancestors);
    }

    seqlist = getOwnedSequences_internal(relid, attnum, DEPENDENCY_INTERNAL as c_char);
    if list_length(seqlist) > 1 {
        elog!(ERROR, "more than one owned sequence found");
    } else if seqlist == NIL {
        if missing_ok {
            return InvalidOid;
        } else {
            elog!(ERROR, "no owned sequence found");
        }
    }

    linitial_oid(seqlist)
}

/*
 * get_index_constraint
 *		Given the OID of an index, return the OID of the owning unique,
 *		primary-key, or exclusion constraint, or InvalidOid if there
 *		is no owning constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_constraint(indexId: Oid) -> Oid {
    let mut constraintId: Oid = InvalidOid;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Search the dependency table for the index */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(indexId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(0),
    );

    scan = systable_beginscan(
        depRel,
        DependDependerIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let deprec: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        /*
         * We assume any internal dependency on a constraint must be what we
         * are looking for.
         */
        if (*deprec).refclassid == ConstraintRelationId as Oid
            && (*deprec).refobjsubid == 0
            && (*deprec).deptype as c_int == DEPENDENCY_INTERNAL as c_int
        {
            constraintId = (*deprec).refobjid;
            break;
        }
    }

    systable_endscan(scan);
    table_close(depRel, AccessShareLock);

    constraintId
}

/*
 * get_index_ref_constraints
 *		Given the OID of an index, return the OID of all foreign key
 *		constraints which reference the index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_index_ref_constraints(indexId: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Search the dependency table for the index */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(indexId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_refobjsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(0),
    );

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let deprec: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        /*
         * We assume any normal dependency from a constraint must be what we
         * are looking for.
         */
        if (*deprec).classid == ConstraintRelationId as Oid
            && (*deprec).objsubid == 0
            && (*deprec).deptype as c_int == DEPENDENCY_NORMAL as c_int
        {
            result = lappend_oid(result, (*deprec).objid);
        }
    }

    systable_endscan(scan);
    table_close(depRel, AccessShareLock);

    result
}
