/*-------------------------------------------------------------------------
 *
 * dependency.rs
 *	  Routines to support inter-object dependencies.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/catalog/dependency.rs
 *
 * Ported from dependency.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(performDeletion(_, _, _));
pg_check_decl!(performMultipleDeletions(_, _, _));
pg_check_decl!(AcquireDeletionLock(_, _));
pg_check_decl!(ReleaseDeletionLock(_));
pg_check_decl!(recordDependencyOnExpr(_, _, _, _));
pg_check_decl!(collectDependenciesOfExpr(_, _, _));
pg_check_decl!(recordDependencyOnSingleRelExpr(_, _, _, _, _, _));
pg_check_decl!(CheckUsageOnTypesInExpr(_, _, _));
pg_check_decl!(CheckUsageOnTypesInSingleRelExpr(_, _, _));
pg_check_decl!(CheckTypeDependencyInExpr(_, _, _));
pg_check_decl!(CheckTypeDependencyInSingleRelExpr(_, _, _));
pg_check_decl!(find_temp_object(_, _, _));
pg_check_decl!(query_uses_temp_object(_, _));
pg_check_decl!(new_object_addresses());
pg_check_decl!(add_exact_object_address(_, _));
pg_check_decl!(object_address_present(_, _));
pg_check_decl!(record_object_address_dependencies(_, _, _));
pg_check_decl!(sort_object_addresses(_));
pg_check_decl!(free_object_addresses(_));

/*
 * Deletion processing requires additional state for each ObjectAddress that
 * it's planning to delete.  For simplicity and code-sharing we make the
 * ObjectAddresses code support arrays with or without this extra state.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct ObjectAddressExtra {
    flags: c_int,            /* bitmask, see bit definitions below */
    dependee: ObjectAddress, /* object whose deletion forced this one */
}

/* ObjectAddressExtra flag bits */
const DEPFLAG_ORIGINAL: c_int = 0x0001; /* an original deletion target */
const DEPFLAG_NORMAL: c_int = 0x0002; /* reached via normal dependency */
const DEPFLAG_AUTO: c_int = 0x0004; /* reached via auto dependency */
const DEPFLAG_INTERNAL: c_int = 0x0008; /* reached via internal dependency */
const DEPFLAG_PARTITION: c_int = 0x0010; /* reached via partition dependency */
const DEPFLAG_EXTENSION: c_int = 0x0020; /* reached via extension dependency */
const DEPFLAG_REVERSE: c_int = 0x0040; /* reverse internal/extension link */
const DEPFLAG_IS_PART: c_int = 0x0080; /* has a partition dependency */
const DEPFLAG_SUBOBJECT: c_int = 0x0100; /* subobject of another deletable object */

/* expansible list of ObjectAddresses */
#[repr(C)]
struct ObjectAddresses {
    refs: *mut ObjectAddress,        /* => palloc'd array */
    extras: *mut ObjectAddressExtra, /* => palloc'd array, or NULL if not used */
    numrefs: c_int,                  /* current number of references */
    maxrefs: c_int,                  /* current size of palloc'd array(s) */
}

/* typedef ObjectAddresses appears in dependency.h */

/* threaded list of ObjectAddresses, for recursion detection */
#[repr(C)]
struct ObjectAddressStack {
    object: *const ObjectAddress,  /* object being visited */
    flags: c_int,                  /* its current flag bits */
    next: *mut ObjectAddressStack, /* next outer stack level */
}

/* temporary storage in findDependentObjects */
#[repr(C)]
struct ObjectAddressAndFlags {
    obj: ObjectAddress, /* object to be deleted --- MUST BE FIRST */
    subflags: c_int,    /* flags to pass down when recursing to obj */
}

/* for find_expr_references_walker */
#[repr(C)]
struct find_expr_references_context {
    addrs: *mut ObjectAddresses, /* addresses being accumulated */
    rtables: *mut List,          /* list of rangetables to resolve Vars */
}

/*
 * Layouts of the structs above, as the C compiler lays them out (sizes and
 * offsets from a C program compiled against the 19.0 headers, on a 64-bit
 * platform).
 */
const _: () = assert!(size_of::<ObjectAddressExtra>() == 16);
const _: () = assert!(offset_of!(ObjectAddressExtra, flags) == 0);
const _: () = assert!(offset_of!(ObjectAddressExtra, dependee) == 4);
const _: () = assert!(size_of::<ObjectAddresses>() == 24);
const _: () = assert!(offset_of!(ObjectAddresses, refs) == 0);
const _: () = assert!(offset_of!(ObjectAddresses, extras) == 8);
const _: () = assert!(offset_of!(ObjectAddresses, numrefs) == 16);
const _: () = assert!(offset_of!(ObjectAddresses, maxrefs) == 20);
const _: () = assert!(size_of::<ObjectAddressStack>() == 24);
const _: () = assert!(offset_of!(ObjectAddressStack, object) == 0);
const _: () = assert!(offset_of!(ObjectAddressStack, flags) == 8);
const _: () = assert!(offset_of!(ObjectAddressStack, next) == 16);
const _: () = assert!(size_of::<ObjectAddressAndFlags>() == 16);
const _: () = assert!(offset_of!(ObjectAddressAndFlags, obj) == 0);
const _: () = assert!(offset_of!(ObjectAddressAndFlags, subflags) == 12);
const _: () = assert!(size_of::<find_expr_references_context>() == 16);
const _: () = assert!(offset_of!(find_expr_references_context, addrs) == 0);
const _: () = assert!(offset_of!(find_expr_references_context, rtables) == 8);

/*
 * Go through the objects given running the final actions on them, and execute
 * the actual deletion.
 */
unsafe fn deleteObjectsInList(
    targetObjects: *mut ObjectAddresses,
    depRel: *mut Relation,
    flags: c_int,
) {
    let mut i: c_int;

    /*
     * Keep track of objects for event triggers, if necessary.
     */
    if trackDroppedObjectsNeeded() && (flags & PERFORM_DELETION_INTERNAL) == 0 {
        i = 0;
        while i < (*targetObjects).numrefs {
            let thisobj: *const ObjectAddress = (*targetObjects).refs.offset(i as isize);
            let extra: *const ObjectAddressExtra = (*targetObjects).extras.offset(i as isize);
            let mut original: bool = false;
            let mut normal: bool = false;

            if ((*extra).flags & DEPFLAG_ORIGINAL) != 0 {
                original = true;
            }
            if ((*extra).flags & DEPFLAG_NORMAL) != 0 {
                normal = true;
            }
            if ((*extra).flags & DEPFLAG_REVERSE) != 0 {
                normal = true;
            }

            if EventTriggerSupportsObject(thisobj) {
                EventTriggerSQLDropAddObject(thisobj, original, normal);
            }
            i += 1;
        }
    }

    /*
     * Delete all the objects in the proper order, except that if told to, we
     * should skip the original object(s).
     */
    i = 0;
    while i < (*targetObjects).numrefs {
        let thisobj: *mut ObjectAddress = (*targetObjects).refs.offset(i as isize);
        let thisextra: *mut ObjectAddressExtra = (*targetObjects).extras.offset(i as isize);

        if (flags & PERFORM_DELETION_SKIP_ORIGINAL) != 0
            && ((*thisextra).flags & DEPFLAG_ORIGINAL) != 0
        {
            i += 1;
            continue;
        }

        deleteOneObject(thisobj, depRel, flags);
        i += 1;
    }
}

/*
 * performDeletion: attempt to drop the specified object.  If CASCADE
 * behavior is specified, also drop any dependent objects (recursively).
 * If RESTRICT behavior is specified, error out if there are any dependent
 * objects, except for those that should be implicitly dropped anyway
 * according to the dependency type.
 *
 * This is the outer control routine for all forms of DROP that drop objects
 * that can participate in dependencies.  Note that performMultipleDeletions
 * is a variant on the same theme; if you change anything here you'll likely
 * need to fix that too.
 *
 * Bits in the flags argument can include:
 *
 * PERFORM_DELETION_INTERNAL: indicates that the drop operation is not the
 * direct result of a user-initiated action.  For example, when a temporary
 * schema is cleaned out so that a new backend can use it, or when a column
 * default is dropped as an intermediate step while adding a new one, that's
 * an internal operation.  On the other hand, when we drop something because
 * the user issued a DROP statement against it, that's not internal. Currently
 * this suppresses calling event triggers and making some permissions checks.
 *
 * PERFORM_DELETION_CONCURRENTLY: perform the drop concurrently.  This does
 * not currently work for anything except dropping indexes; don't set it for
 * other object types or you may get strange results.
 *
 * PERFORM_DELETION_QUIETLY: reduce message level from NOTICE to DEBUG2.
 *
 * PERFORM_DELETION_SKIP_ORIGINAL: do not delete the specified object(s),
 * but only what depends on it/them.
 *
 * PERFORM_DELETION_SKIP_EXTENSIONS: do not delete extensions, even when
 * deleting objects that are part of an extension.  This should generally
 * be used only when dropping temporary objects.
 *
 * PERFORM_DELETION_CONCURRENT_LOCK: perform the drop normally but with a lock
 * as if it were concurrent.  This is used by REINDEX CONCURRENTLY.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn performDeletion(
    object: *const ObjectAddress,
    behavior: DropBehavior,
    flags: c_int,
) {
    let mut depRel: Relation;
    let targetObjects: *mut ObjectAddresses;

    /*
     * We save some cycles by opening pg_depend just once and passing the
     * Relation pointer down to all the recursive deletion steps.
     */
    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    /*
     * Acquire deletion lock on the target object.  (Ideally the caller has
     * done this already, but many places are sloppy about it.)
     */
    AcquireDeletionLock(object, 0);

    /*
     * Construct a list of objects to delete (ie, the given object plus
     * everything directly or indirectly dependent on it).
     */
    targetObjects = new_object_addresses() as *mut ObjectAddresses;

    findDependentObjects(
        object,
        DEPFLAG_ORIGINAL,
        flags,
        null_mut(), /* empty stack */
        targetObjects,
        null_mut(), /* no pendingObjects */
        &raw mut depRel,
    );

    /*
     * Check if deletion is allowed, and report about cascaded deletes.
     */
    reportDependentObjects(targetObjects, behavior, flags, object);

    /* do the deed */
    deleteObjectsInList(targetObjects, &raw mut depRel, flags);

    /* And clean up */
    free_object_addresses(targetObjects as *mut pg_sys::ObjectAddresses);

    table_close(depRel, RowExclusiveLock);
}

/*
 * performMultipleDeletions: Similar to performDeletion, but act on multiple
 * objects at once.
 *
 * The main difference from issuing multiple performDeletion calls is that the
 * list of objects that would be implicitly dropped, for each object to be
 * dropped, is the union of the implicit-object list for all objects.  This
 * makes each check be more relaxed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn performMultipleDeletions(
    objects: *const pg_sys::ObjectAddresses,
    behavior: DropBehavior,
    flags: c_int,
) {
    let objects = objects as *const ObjectAddresses;
    let mut depRel: Relation;
    let targetObjects: *mut ObjectAddresses;
    let mut i: c_int;

    /* No work if no objects... */
    if (*objects).numrefs <= 0 {
        return;
    }

    /*
     * We save some cycles by opening pg_depend just once and passing the
     * Relation pointer down to all the recursive deletion steps.
     */
    depRel = table_open(DependRelationId as Oid, RowExclusiveLock);

    /*
     * Construct a list of objects to delete (ie, the given objects plus
     * everything directly or indirectly dependent on them).  Note that
     * because we pass the whole objects list as pendingObjects context, we
     * won't get a failure from trying to delete an object that is internally
     * dependent on another one in the list; we'll just skip that object and
     * delete it when we reach its owner.
     */
    targetObjects = new_object_addresses() as *mut ObjectAddresses;

    i = 0;
    while i < (*objects).numrefs {
        let thisobj: *const ObjectAddress = (*objects).refs.offset(i as isize);

        /*
         * Acquire deletion lock on each target object.  (Ideally the caller
         * has done this already, but many places are sloppy about it.)
         */
        AcquireDeletionLock(thisobj, flags);

        findDependentObjects(
            thisobj,
            DEPFLAG_ORIGINAL,
            flags,
            null_mut(), /* empty stack */
            targetObjects,
            objects,
            &raw mut depRel,
        );
        i += 1;
    }

    /*
     * Check if deletion is allowed, and report about cascaded deletes.
     *
     * If there's exactly one object being deleted, report it the same way as
     * in performDeletion(), else we have to be vaguer.
     */
    reportDependentObjects(
        targetObjects,
        behavior,
        flags,
        if (*objects).numrefs == 1 {
            (*objects).refs
        } else {
            null_mut()
        },
    );

    /* do the deed */
    deleteObjectsInList(targetObjects, &raw mut depRel, flags);

    /* And clean up */
    free_object_addresses(targetObjects as *mut pg_sys::ObjectAddresses);

    table_close(depRel, RowExclusiveLock);
}

/*
 * findDependentObjects - find all objects that depend on 'object'
 *
 * For every object that depends on the starting object, acquire a deletion
 * lock on the object, add it to targetObjects (if not already there),
 * and recursively find objects that depend on it.  An object's dependencies
 * will be placed into targetObjects before the object itself; this means
 * that the finished list's order represents a safe deletion order.
 *
 * The caller must already have a deletion lock on 'object' itself,
 * but must not have added it to targetObjects.  (Note: there are corner
 * cases where we won't add the object either, and will also release the
 * caller-taken lock.  This is a bit ugly, but the API is set up this way
 * to allow easy rechecking of an object's liveness after we lock it.  See
 * notes within the function.)
 *
 * When dropping a whole object (subId = 0), we find dependencies for
 * its sub-objects too.
 *
 *	object: the object to add to targetObjects and find dependencies on
 *	objflags: flags to be ORed into the object's targetObjects entry
 *	flags: PERFORM_DELETION_xxx flags for the deletion operation as a whole
 *	stack: list of objects being visited in current recursion; topmost item
 *			is the object that we recursed from (NULL for external callers)
 *	targetObjects: list of objects that are scheduled to be deleted
 *	pendingObjects: list of other objects slated for destruction, but
 *			not necessarily in targetObjects yet (can be NULL if none)
 *	*depRel: already opened pg_depend relation
 *
 * Note: objflags describes the reason for visiting this particular object
 * at this time, and is not passed down when recursing.  The flags argument
 * is passed down, since it describes what we're doing overall.
 */
unsafe fn findDependentObjects(
    object: *const ObjectAddress,
    mut objflags: c_int,
    flags: c_int,
    stack: *mut ObjectAddressStack,
    targetObjects: *mut ObjectAddresses,
    pendingObjects: *const ObjectAddresses,
    depRel: *mut Relation,
) {
    pg_func!(findDependentObjects);
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut nkeys: c_int;
    let mut scan: SysScanDesc;
    let mut tup: HeapTuple;
    let mut otherObject: ObjectAddress = zeroed();
    let mut owningObject: ObjectAddress = zeroed();
    let mut partitionObject: ObjectAddress = zeroed();
    let mut dependentObjects: *mut ObjectAddressAndFlags;
    let mut numDependentObjects: c_int;
    let mut maxDependentObjects: c_int;
    let mut mystack: ObjectAddressStack = zeroed(); /* uninitialized in the C */
    let mut extra: ObjectAddressExtra = zeroed(); /* uninitialized in the C */

    /*
     * If the target object is already being visited in an outer recursion
     * level, just report the current objflags back to that level and exit.
     * This is needed to avoid infinite recursion in the face of circular
     * dependencies.
     *
     * The stack check alone would result in dependency loops being broken at
     * an arbitrary point, ie, the first member object of the loop to be
     * visited is the last one to be deleted.  This is obviously unworkable.
     * However, the check for internal dependency below guarantees that we
     * will not break a loop at an internal dependency: if we enter the loop
     * at an "owned" object we will switch and start at the "owning" object
     * instead.  We could probably hack something up to avoid breaking at an
     * auto dependency, too, if we had to.  However there are no known cases
     * where that would be necessary.
     */
    if stack_address_present_add_flags(object, objflags, stack) {
        return;
    }

    /*
     * since this function recurses, it could be driven to stack overflow,
     * because of the deep dependency tree, not only due to dependency loops.
     */
    check_stack_depth();

    /*
     * It's also possible that the target object has already been completely
     * processed and put into targetObjects.  If so, again we just add the
     * specified objflags to its entry and return.
     *
     * (Note: in these early-exit cases we could release the caller-taken
     * lock, since the object is presumably now locked multiple times; but it
     * seems not worth the cycles.)
     */
    if object_address_present_add_flags(object, objflags, targetObjects) {
        return;
    }

    /*
     * If the target object is pinned, we can just error out immediately; it
     * won't have any objects recorded as depending on it.
     */
    if IsPinnedObject((*object).classId, (*object).objectId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
            errmsg!(
                "cannot drop %s because it is required by the database system",
                getObjectDescription(object, false)
            )
        );
    }

    /*
     * The target object might be internally dependent on some other object
     * (its "owner"), and/or be a member of an extension (also considered its
     * owner).  If so, and if we aren't recursing from the owning object, we
     * have to transform this deletion request into a deletion request of the
     * owning object.  (We'll eventually recurse back to this object, but the
     * owning object has to be visited first so it will be deleted after.) The
     * way to find out about this is to scan the pg_depend entries that show
     * what this object depends on.
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    if (*object).objectSubId != 0 {
        /* Consider only dependencies of this sub-object */
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_depend_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum((*object).objectSubId),
        );
        nkeys = 3;
    } else {
        /* Consider dependencies of this object and any sub-objects it has */
        nkeys = 2;
    }

    scan = systable_beginscan(
        *depRel,
        DependDependerIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* initialize variables that loop may fill */
    memset(
        (&raw mut owningObject).cast::<c_void>(),
        0,
        size_of::<ObjectAddress>(),
    );
    memset(
        (&raw mut partitionObject).cast::<c_void>(),
        0,
        size_of::<ObjectAddress>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let foundDep: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        otherObject.classId = (*foundDep).refclassid;
        otherObject.objectId = (*foundDep).refobjid;
        otherObject.objectSubId = (*foundDep).refobjsubid;

        /*
         * When scanning dependencies of a whole object, we may find rows
         * linking sub-objects of the object to the object itself.  (Normally,
         * such a dependency is implicit, but we must make explicit ones in
         * some cases involving partitioning.)  We must ignore such rows to
         * avoid infinite recursion.
         */
        if otherObject.classId == (*object).classId
            && otherObject.objectId == (*object).objectId
            && (*object).objectSubId == 0
        {
            continue;
        }

        match (*foundDep).deptype as c_int {
            d if d == DEPENDENCY_NORMAL as c_int
                || d == DEPENDENCY_AUTO as c_int
                || d == DEPENDENCY_AUTO_EXTENSION as c_int =>
            { /* no problem */ }

            /*
             * DEPENDENCY_EXTENSION falls through to DEPENDENCY_INTERNAL; a
             * "break" of the C's switch is a "break 'case" here.
             */
            d if d == DEPENDENCY_EXTENSION as c_int || d == DEPENDENCY_INTERNAL as c_int => 'case: {
                if d == DEPENDENCY_EXTENSION as c_int {
                    /*
                     * If told to, ignore EXTENSION dependencies altogether.  This
                     * flag is normally used to prevent dropping extensions during
                     * temporary-object cleanup, even if a temp object was created
                     * during an extension script.
                     */
                    if (flags & PERFORM_DELETION_SKIP_EXTENSIONS) != 0 {
                        break 'case;
                    }

                    /*
                     * If the other object is the extension currently being
                     * created/altered, ignore this dependency and continue with
                     * the deletion.  This allows dropping of an extension's
                     * objects within the extension's scripts, as well as corner
                     * cases such as dropping a transient object created within
                     * such a script.
                     */
                    if creating_extension
                        && otherObject.classId == ExtensionRelationId as Oid
                        && otherObject.objectId == CurrentExtensionObject
                    {
                        break 'case;
                    }

                    /* Otherwise, treat this like an internal dependency */
                    /* pg_fallthrough */
                }

                /* case DEPENDENCY_INTERNAL: */

                /*
                 * This object is part of the internal implementation of
                 * another object, or is part of the extension that is the
                 * other object.  We have three cases:
                 *
                 * 1. At the outermost recursion level, we must disallow the
                 * DROP.  However, if the owning object is listed in
                 * pendingObjects, just release the caller's lock and return;
                 * we'll eventually complete the DROP when we reach that entry
                 * in the pending list.
                 *
                 * Note: the above statement is true only if this pg_depend
                 * entry still exists by then; in principle, therefore, we
                 * could miss deleting an item the user told us to delete.
                 * However, no inconsistency can result: since we're at outer
                 * level, there is no object depending on this one.
                 */
                if stack.is_null() {
                    if !pendingObjects.is_null()
                        && object_address_present(
                            &raw const otherObject,
                            pendingObjects as *const pg_sys::ObjectAddresses,
                        )
                    {
                        systable_endscan(scan);
                        /* need to release caller's lock; see notes below */
                        ReleaseDeletionLock(object);
                        return;
                    }

                    /*
                     * We postpone actually issuing the error message until
                     * after this loop, so that we can make the behavior
                     * independent of the ordering of pg_depend entries, at
                     * least if there's not more than one INTERNAL and one
                     * EXTENSION dependency.  (If there's more, we'll complain
                     * about a random one of them.)  Prefer to complain about
                     * EXTENSION, since that's generally a more important
                     * dependency.
                     */
                    if !OidIsValid(owningObject.classId)
                        || (*foundDep).deptype as c_int == DEPENDENCY_EXTENSION as c_int
                    {
                        owningObject = otherObject;
                    }
                    break 'case;
                }

                /*
                 * 2. When recursing from the other end of this dependency,
                 * it's okay to continue with the deletion.  This holds when
                 * recursing from a whole object that includes the nominal
                 * other end as a component, too.  Since there can be more
                 * than one "owning" object, we have to allow matches that are
                 * more than one level down in the stack.
                 */
                if stack_address_present_add_flags(&raw const otherObject, 0, stack) {
                    break 'case;
                }

                /*
                 * 3. Not all the owning objects have been visited, so
                 * transform this deletion request into a delete of this
                 * owning object.
                 *
                 * First, release caller's lock on this object and get
                 * deletion lock on the owning object.  (We must release
                 * caller's lock to avoid deadlock against a concurrent
                 * deletion of the owning object.)
                 */
                ReleaseDeletionLock(object);
                AcquireDeletionLock(&raw const otherObject, 0);

                /*
                 * The owning object might have been deleted while we waited
                 * to lock it; if so, neither it nor the current object are
                 * interesting anymore.  We test this by checking the
                 * pg_depend entry (see notes below).
                 */
                if !systable_recheck_tuple(scan, tup) {
                    systable_endscan(scan);
                    ReleaseDeletionLock(&raw const otherObject);
                    return;
                }

                /*
                 * One way or the other, we're done with the scan; might as
                 * well close it down before recursing, to reduce peak
                 * resource consumption.
                 */
                systable_endscan(scan);

                /*
                 * Okay, recurse to the owning object instead of proceeding.
                 *
                 * We do not need to stack the current object; we want the
                 * traversal order to be as if the original reference had
                 * linked to the owning object instead of this one.
                 *
                 * The dependency type is a "reverse" dependency: we need to
                 * delete the owning object if this one is to be deleted, but
                 * this linkage is never a reason for an automatic deletion.
                 */
                findDependentObjects(
                    &raw const otherObject,
                    DEPFLAG_REVERSE,
                    flags,
                    stack,
                    targetObjects,
                    pendingObjects,
                    depRel,
                );

                /*
                 * The current target object should have been added to
                 * targetObjects while processing the owning object; but it
                 * probably got only the flag bits associated with the
                 * dependency we're looking at.  We need to add the objflags
                 * that were passed to this recursion level, too, else we may
                 * get a bogus failure in reportDependentObjects (if, for
                 * example, we were called due to a partition dependency).
                 *
                 * If somehow the current object didn't get scheduled for
                 * deletion, bleat.  (That would imply that somebody deleted
                 * this dependency record before the recursion got to it.)
                 * Another idea would be to reacquire lock on the current
                 * object and resume trying to delete it, but it seems not
                 * worth dealing with the race conditions inherent in that.
                 */
                if !object_address_present_add_flags(object, objflags, targetObjects) {
                    elog!(
                        ERROR,
                        "deletion of owning object %s failed to delete %s",
                        getObjectDescription(&raw const otherObject, false),
                        getObjectDescription(object, false)
                    );
                }

                /* And we're done here. */
                return;
            }

            d if d == DEPENDENCY_PARTITION_PRI as c_int => {
                /*
                 * Remember that this object has a partition-type dependency.
                 * After the dependency scan, we'll complain if we didn't find
                 * a reason to delete one of its partition dependencies.
                 */
                objflags |= DEPFLAG_IS_PART;

                /*
                 * Also remember the primary partition owner, for error
                 * messages.  If there are multiple primary owners (which
                 * there should not be), we'll report a random one of them.
                 */
                partitionObject = otherObject;
            }

            d if d == DEPENDENCY_PARTITION_SEC as c_int => {
                /*
                 * Only use secondary partition owners in error messages if we
                 * find no primary owner (which probably shouldn't happen).
                 */
                if (objflags & DEPFLAG_IS_PART) == 0 {
                    partitionObject = otherObject;
                }

                /*
                 * Remember that this object has a partition-type dependency.
                 * After the dependency scan, we'll complain if we didn't find
                 * a reason to delete one of its partition dependencies.
                 */
                objflags |= DEPFLAG_IS_PART;
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized dependency type '%c' for %s",
                    (*foundDep).deptype as c_int,
                    getObjectDescription(object, false)
                );
            }
        }
    }

    systable_endscan(scan);

    /*
     * If we found an INTERNAL or EXTENSION dependency when we're at outer
     * level, complain about it now.  If we also found a PARTITION dependency,
     * we prefer to report the PARTITION dependency.  This is arbitrary but
     * seems to be more useful in practice.
     */
    if OidIsValid(owningObject.classId) {
        let otherObjDesc: *mut c_char;

        if OidIsValid(partitionObject.classId) {
            otherObjDesc = getObjectDescription(&raw const partitionObject, false);
        } else {
            otherObjDesc = getObjectDescription(&raw const owningObject, false);
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
            errmsg!(
                "cannot drop %s because %s requires it",
                getObjectDescription(object, false),
                otherObjDesc
            ),
            errhint!("You can drop %s instead.", otherObjDesc)
        );
    }

    /*
     * Next, identify all objects that directly depend on the current object.
     * To ensure predictable deletion order, we collect them up in
     * dependentObjects and sort the list before actually recursing.  (The
     * deletion order would be valid in any case, but doing this ensures
     * consistent output from DROP CASCADE commands, which is helpful for
     * regression testing.)
     */
    maxDependentObjects = 128; /* arbitrary initial allocation */
    dependentObjects = palloc_array::<ObjectAddressAndFlags>(maxDependentObjects as Size);
    numDependentObjects = 0;

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    if (*object).objectSubId != 0 {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_depend_refobjsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum((*object).objectSubId),
        );
        nkeys = 3;
    } else {
        nkeys = 2;
    }

    scan = systable_beginscan(
        *depRel,
        DependReferenceIndexId as Oid,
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
        let foundDep: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;
        let subflags: c_int;

        otherObject.classId = (*foundDep).classid;
        otherObject.objectId = (*foundDep).objid;
        otherObject.objectSubId = (*foundDep).objsubid;

        /*
         * If what we found is a sub-object of the current object, just ignore
         * it.  (Normally, such a dependency is implicit, but we must make
         * explicit ones in some cases involving partitioning.)
         */
        if otherObject.classId == (*object).classId
            && otherObject.objectId == (*object).objectId
            && (*object).objectSubId == 0
        {
            continue;
        }

        /*
         * Must lock the dependent object before recursing to it.
         */
        AcquireDeletionLock(&raw const otherObject, 0);

        /*
         * The dependent object might have been deleted while we waited to
         * lock it; if so, we don't need to do anything more with it. We can
         * test this cheaply and independently of the object's type by seeing
         * if the pg_depend tuple we are looking at is still live. (If the
         * object got deleted, the tuple would have been deleted too.)
         */
        if !systable_recheck_tuple(scan, tup) {
            /* release the now-useless lock */
            ReleaseDeletionLock(&raw const otherObject);
            /* and continue scanning for dependencies */
            continue;
        }

        /*
         * Check that the dependent object is not in a shared catalog, which
         * is not supported by doDeletion().
         */
        if IsSharedRelation(otherObject.classId) {
            let otherObjDesc: *mut c_char = getObjectDescription(&raw const otherObject, false);

            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "cannot drop %s because %s depends on it",
                    getObjectDescription(object, false),
                    otherObjDesc
                ),
                errhint!("Drop %s first.", otherObjDesc)
            );
        }

        /*
         * We do need to delete it, so identify objflags to be passed down,
         * which depend on the dependency type.
         */
        match (*foundDep).deptype as c_int {
            d if d == DEPENDENCY_NORMAL as c_int => {
                subflags = DEPFLAG_NORMAL;
            }
            d if d == DEPENDENCY_AUTO as c_int || d == DEPENDENCY_AUTO_EXTENSION as c_int => {
                subflags = DEPFLAG_AUTO;
            }
            d if d == DEPENDENCY_INTERNAL as c_int => {
                subflags = DEPFLAG_INTERNAL;
            }
            d if d == DEPENDENCY_PARTITION_PRI as c_int
                || d == DEPENDENCY_PARTITION_SEC as c_int =>
            {
                subflags = DEPFLAG_PARTITION;
            }
            d if d == DEPENDENCY_EXTENSION as c_int => {
                subflags = DEPFLAG_EXTENSION;
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized dependency type '%c' for %s",
                    (*foundDep).deptype as c_int,
                    getObjectDescription(object, false)
                );
                /* subflags = 0;  keep compiler quiet */
            }
        }

        /* And add it to the pending-objects list */
        if numDependentObjects >= maxDependentObjects {
            /* enlarge array if needed */
            maxDependentObjects = maxDependentObjects.wrapping_mul(2);
            dependentObjects = repalloc(
                dependentObjects.cast::<c_void>(),
                (maxDependentObjects as Size).wrapping_mul(size_of::<ObjectAddressAndFlags>()),
            ) as *mut ObjectAddressAndFlags;
        }

        (*dependentObjects.offset(numDependentObjects as isize)).obj = otherObject;
        (*dependentObjects.offset(numDependentObjects as isize)).subflags = subflags;
        numDependentObjects += 1;
    }

    systable_endscan(scan);

    /*
     * Now we can sort the dependent objects into a stable visitation order.
     * It's safe to use object_address_comparator here since the obj field is
     * first within ObjectAddressAndFlags.
     */
    if numDependentObjects > 1 {
        qsort(
            dependentObjects,
            numDependentObjects as usize,
            size_of::<ObjectAddressAndFlags>(),
            object_address_comparator,
        );
    }

    /*
     * Now recurse to the dependent objects.  We must visit them first since
     * they have to be deleted before the current object.
     */
    mystack.object = object; /* set up a new stack level */
    mystack.flags = objflags;
    mystack.next = stack;

    let mut i: c_int = 0;
    while i < numDependentObjects {
        let depObj: *mut ObjectAddressAndFlags = dependentObjects.offset(i as isize);

        findDependentObjects(
            &raw const (*depObj).obj,
            (*depObj).subflags,
            flags,
            &raw mut mystack,
            targetObjects,
            pendingObjects,
            depRel,
        );
        i += 1;
    }

    pfree(dependentObjects.cast::<c_void>());

    /*
     * Finally, we can add the target object to targetObjects.  Be careful to
     * include any flags that were passed back down to us from inner recursion
     * levels.  Record the "dependee" as being either the most important
     * partition owner if there is one, else the object we recursed from, if
     * any.  (The logic in reportDependentObjects() is such that it can only
     * need one of those objects.)
     */
    extra.flags = mystack.flags;
    if (extra.flags & DEPFLAG_IS_PART) != 0 {
        extra.dependee = partitionObject;
    } else if !stack.is_null() {
        extra.dependee = *(*stack).object;
    } else {
        memset(
            (&raw mut extra.dependee).cast::<c_void>(),
            0,
            size_of::<ObjectAddress>(),
        );
    }
    add_exact_object_address_extra(object, &raw const extra, targetObjects);
}

/*
 * reportDependentObjects - report about dependencies, and fail if RESTRICT
 *
 * Tell the user about dependent objects that we are going to delete
 * (or would need to delete, but are prevented by RESTRICT mode);
 * then error out if there are any and it's not CASCADE mode.
 *
 *	targetObjects: list of objects that are scheduled to be deleted
 *	behavior: RESTRICT or CASCADE
 *	flags: other flags for the deletion operation
 *	origObject: base object of deletion, or NULL if not available
 *		(the latter case occurs in DROP OWNED)
 */
unsafe fn reportDependentObjects(
    targetObjects: *const ObjectAddresses,
    behavior: DropBehavior,
    flags: c_int,
    origObject: *const ObjectAddress,
) {
    pg_func!(reportDependentObjects);
    let msglevel: c_int = if (flags & PERFORM_DELETION_QUIETLY) != 0 {
        DEBUG2
    } else {
        NOTICE
    };
    let mut ok: bool = true;
    let mut clientdetail: StringInfoData = zeroed(); /* uninitialized in the C */
    let mut logdetail: StringInfoData = zeroed(); /* uninitialized in the C */
    let mut numReportedClient: c_int = 0;
    let mut numNotReportedClient: c_int = 0;
    let mut i: c_int;

    /*
     * If we need to delete any partition-dependent objects, make sure that
     * we're deleting at least one of their partition dependencies, too. That
     * can be detected by checking that we reached them by a PARTITION
     * dependency at some point.
     *
     * We just report the first such object, as in most cases the only way to
     * trigger this complaint is to explicitly try to delete one partition of
     * a partitioned object.
     */
    i = 0;
    while i < (*targetObjects).numrefs {
        let extra: *const ObjectAddressExtra = (*targetObjects).extras.offset(i as isize);

        if ((*extra).flags & DEPFLAG_IS_PART) != 0 && ((*extra).flags & DEPFLAG_PARTITION) == 0 {
            let object: *const ObjectAddress = (*targetObjects).refs.offset(i as isize);
            let otherObjDesc: *mut c_char =
                getObjectDescription(&raw const (*extra).dependee, false);

            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "cannot drop %s because %s requires it",
                    getObjectDescription(object, false),
                    otherObjDesc
                ),
                errhint!("You can drop %s instead.", otherObjDesc)
            );
        }
        i += 1;
    }

    /*
     * If no error is to be thrown, and the msglevel is too low to be shown to
     * either client or server log, there's no need to do any of the rest of
     * the work.
     */
    if behavior == DROP_CASCADE && !message_level_is_interesting(msglevel) {
        return;
    }

    /*
     * We limit the number of dependencies reported to the client to
     * MAX_REPORTED_DEPS, since client software may not deal well with
     * enormous error strings.  The server log always gets a full report.
     */
    const MAX_REPORTED_DEPS: c_int = 100;

    initStringInfo(&raw mut clientdetail);
    initStringInfo(&raw mut logdetail);

    /*
     * We process the list back to front (ie, in dependency order not deletion
     * order), since this makes for a more understandable display.
     */
    i = (*targetObjects).numrefs - 1;
    while i >= 0 {
        let obj: *const ObjectAddress = (*targetObjects).refs.offset(i as isize);
        let extra: *const ObjectAddressExtra = (*targetObjects).extras.offset(i as isize);
        let objDesc: *mut c_char;

        /* Ignore the original deletion target(s) */
        if ((*extra).flags & DEPFLAG_ORIGINAL) != 0 {
            i -= 1;
            continue;
        }

        /* Also ignore sub-objects; we'll report the whole object elsewhere */
        if ((*extra).flags & DEPFLAG_SUBOBJECT) != 0 {
            i -= 1;
            continue;
        }

        objDesc = getObjectDescription(obj, false);

        /* An object being dropped concurrently doesn't need to be reported */
        if objDesc.is_null() {
            i -= 1;
            continue;
        }

        /*
         * If, at any stage of the recursive search, we reached the object via
         * an AUTO, INTERNAL, PARTITION, or EXTENSION dependency, then it's
         * okay to delete it even in RESTRICT mode.
         */
        if ((*extra).flags
            & (DEPFLAG_AUTO | DEPFLAG_INTERNAL | DEPFLAG_PARTITION | DEPFLAG_EXTENSION))
            != 0
        {
            /*
             * auto-cascades are reported at DEBUG2, not msglevel.  We don't
             * try to combine them with the regular message because the
             * results are too confusing when client_min_messages and
             * log_min_messages are different.
             */
            ereport!(
                DEBUG2,
                errmsg_internal!("drop auto-cascades to %s", objDesc)
            );
        } else if behavior == DROP_RESTRICT {
            let otherDesc: *mut c_char = getObjectDescription(&raw const (*extra).dependee, false);

            if !otherDesc.is_null() {
                if numReportedClient < MAX_REPORTED_DEPS {
                    /* separate entries with a newline */
                    if clientdetail.len != 0 {
                        appendStringInfoChar(&raw mut clientdetail, b'\n' as c_char);
                    }
                    appendStringInfo!(
                        &raw mut clientdetail,
                        _("%s depends on %s"),
                        objDesc,
                        otherDesc
                    );
                    numReportedClient += 1;
                } else {
                    numNotReportedClient += 1;
                }
                /* separate entries with a newline */
                if logdetail.len != 0 {
                    appendStringInfoChar(&raw mut logdetail, b'\n' as c_char);
                }
                appendStringInfo!(
                    &raw mut logdetail,
                    _("%s depends on %s"),
                    objDesc,
                    otherDesc
                );
                pfree(otherDesc.cast::<c_void>());
            } else {
                numNotReportedClient += 1;
            }
            ok = false;
        } else {
            if numReportedClient < MAX_REPORTED_DEPS {
                /* separate entries with a newline */
                if clientdetail.len != 0 {
                    appendStringInfoChar(&raw mut clientdetail, b'\n' as c_char);
                }
                appendStringInfo!(&raw mut clientdetail, _("drop cascades to %s"), objDesc);
                numReportedClient += 1;
            } else {
                numNotReportedClient += 1;
            }
            /* separate entries with a newline */
            if logdetail.len != 0 {
                appendStringInfoChar(&raw mut logdetail, b'\n' as c_char);
            }
            appendStringInfo!(&raw mut logdetail, _("drop cascades to %s"), objDesc);
        }

        pfree(objDesc.cast::<c_void>());
        i -= 1;
    }

    if numNotReportedClient > 0 {
        appendStringInfo!(
            &raw mut clientdetail,
            ngettext(
                "\nand %d other object (see server log for list)",
                "\nand %d other objects (see server log for list)",
                numNotReportedClient as c_ulong
            ),
            numNotReportedClient
        );
    }

    if !ok {
        if !origObject.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!(
                    "cannot drop %s because other objects depend on it",
                    getObjectDescription(origObject, false)
                ),
                errdetail_internal!("%s", clientdetail.data),
                errdetail_log!("%s", logdetail.data),
                errhint!("Use DROP ... CASCADE to drop the dependent objects too.")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
                errmsg!("cannot drop desired object(s) because other objects depend on them"),
                errdetail_internal!("%s", clientdetail.data),
                errdetail_log!("%s", logdetail.data),
                errhint!("Use DROP ... CASCADE to drop the dependent objects too.")
            );
        }
    } else if numReportedClient > 1 {
        ereport!(
            msglevel,
            errmsg_plural!(
                "drop cascades to %d other object",
                "drop cascades to %d other objects",
                (numReportedClient + numNotReportedClient) as c_ulong,
                numReportedClient + numNotReportedClient
            ),
            errdetail_internal!("%s", clientdetail.data),
            errdetail_log!("%s", logdetail.data)
        );
    } else if numReportedClient == 1 {
        /* we just use the single item as-is */
        ereport!(msglevel, errmsg_internal!("%s", clientdetail.data));
    }

    pfree(clientdetail.data.cast::<c_void>());
    pfree(logdetail.data.cast::<c_void>());
}

/*
 * Drop an object by OID.  Works for most catalogs, if no special processing
 * is needed.
 */
unsafe fn DropObjectById(object: *const ObjectAddress) {
    pg_func!(DropObjectById);
    let cacheId: SysCacheIdentifier;
    let rel: Relation;
    let tup: HeapTuple;

    cacheId = get_object_catcache_oid((*object).classId);

    rel = table_open((*object).classId, RowExclusiveLock);

    /*
     * Use the system cache for the oid column, if one exists.
     */
    if cacheId >= 0 {
        tup = SearchSysCache1(cacheId, ObjectIdGetDatum((*object).objectId));
        if !HeapTupleIsValid(tup) {
            elog!(
                ERROR,
                "cache lookup failed for %s %u",
                get_object_class_descr((*object).classId),
                (*object).objectId
            );
        }

        CatalogTupleDelete(rel, &raw mut (*tup).t_self);

        ReleaseSysCache(tup);
    } else {
        let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;

        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            get_object_attnum_oid((*object).classId),
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum((*object).objectId),
        );

        scan = systable_beginscan(
            rel,
            get_object_oid_index((*object).classId),
            true,
            null_mut(),
            1,
            skey.as_mut_ptr().cast::<ScanKeyData>(),
        );

        /* we expect exactly one match */
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            elog!(
                ERROR,
                "could not find tuple for %s %u",
                get_object_class_descr((*object).classId),
                (*object).objectId
            );
        }

        CatalogTupleDelete(rel, &raw mut (*tup).t_self);

        systable_endscan(scan);
    }

    table_close(rel, RowExclusiveLock);
}

/*
 * deleteOneObject: delete a single object for performDeletion.
 *
 * *depRel is the already-open pg_depend relation.
 */
unsafe fn deleteOneObject(object: *const ObjectAddress, depRel: *mut Relation, flags: c_int) {
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let nkeys: c_int;
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* DROP hook of the objects being removed */
    InvokeObjectDropHookArg(
        (*object).classId,
        (*object).objectId,
        (*object).objectSubId,
        flags,
    );

    /*
     * Close depRel if we are doing a drop concurrently.  The object deletion
     * subroutine will commit the current transaction, so we can't keep the
     * relation open across doDeletion().
     */
    if (flags & PERFORM_DELETION_CONCURRENTLY) != 0 {
        table_close(*depRel, RowExclusiveLock);
    }

    /*
     * Delete the object itself, in an object-type-dependent way.
     *
     * We used to do this after removing the outgoing dependency links, but it
     * seems just as reasonable to do it beforehand.  In the concurrent case
     * we *must* do it in this order, because we can't make any transactional
     * updates before calling doDeletion() --- they'd get committed right
     * away, which is not cool if the deletion then fails.
     */
    doDeletion(object, flags);

    /*
     * Reopen depRel if we closed it above
     */
    if (flags & PERFORM_DELETION_CONCURRENTLY) != 0 {
        *depRel = table_open(DependRelationId as Oid, RowExclusiveLock);
    }

    /*
     * Now remove any pg_depend records that link from this object to others.
     * (Any records linking to this object should be gone already.)
     *
     * When dropping a whole object (subId = 0), remove all pg_depend records
     * for its sub-objects too.
     */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_classid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_objid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    if (*object).objectSubId != 0 {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_depend_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum((*object).objectSubId),
        );
        nkeys = 3;
    } else {
        nkeys = 2;
    }

    scan = systable_beginscan(
        *depRel,
        DependDependerIndexId as Oid,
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
        CatalogTupleDelete(*depRel, &raw mut (*tup).t_self);
    }

    systable_endscan(scan);

    /*
     * Delete shared dependency references related to this object.  Again, if
     * subId = 0, remove records for sub-objects too.
     */
    deleteSharedDependencyRecordsFor((*object).classId, (*object).objectId, (*object).objectSubId);

    /*
     * Delete any comments, security labels, or initial privileges associated
     * with this object.  (This is a convenient place to do these things,
     * rather than having every object type know to do it.)  As above, all
     * these functions must remove records for sub-objects too if the subid is
     * zero.
     */
    DeleteComments((*object).objectId, (*object).classId, (*object).objectSubId);
    DeleteSecurityLabel(object);
    DeleteInitPrivs(object);

    /*
     * CommandCounterIncrement here to ensure that preceding changes are all
     * visible to the next deletion step.
     */
    CommandCounterIncrement();

    /*
     * And we're done!
     */
}

/*
 * doDeletion: actually delete a single object
 */
unsafe fn doDeletion(object: *const ObjectAddress, flags: c_int) {
    pg_func!(doDeletion);
    match (*object).classId {
        c if c == RelationRelationId as Oid => {
            let relKind: c_char = get_rel_relkind((*object).objectId);

            if relKind == RELKIND_INDEX as c_char || relKind == RELKIND_PARTITIONED_INDEX as c_char
            {
                let concurrent: bool = (flags & PERFORM_DELETION_CONCURRENTLY) != 0;
                let concurrent_lock_mode: bool = (flags & PERFORM_DELETION_CONCURRENT_LOCK) != 0;

                Assert!((*object).objectSubId == 0);
                index_drop((*object).objectId, concurrent, concurrent_lock_mode);
            } else if (*object).objectSubId != 0 {
                RemoveAttributeById((*object).objectId, (*object).objectSubId as AttrNumber);
            } else {
                heap_drop_with_catalog((*object).objectId);
            }

            /*
             * for a sequence, in addition to dropping the heap, also
             * delete pg_sequence tuple
             */
            if relKind == RELKIND_SEQUENCE as c_char {
                DeleteSequenceTuple((*object).objectId);
            }
        }

        c if c == ProcedureRelationId as Oid => {
            RemoveFunctionById((*object).objectId);
        }

        c if c == TypeRelationId as Oid => {
            RemoveTypeById((*object).objectId);
        }

        c if c == ConstraintRelationId as Oid => {
            RemoveConstraintById((*object).objectId);
        }

        c if c == AttrDefaultRelationId as Oid => {
            RemoveAttrDefaultById((*object).objectId);
        }

        c if c == LargeObjectRelationId as Oid => {
            LargeObjectDrop((*object).objectId);
        }

        c if c == OperatorRelationId as Oid => {
            RemoveOperatorById((*object).objectId);
        }

        c if c == RewriteRelationId as Oid => {
            RemoveRewriteRuleById((*object).objectId);
        }

        c if c == TriggerRelationId as Oid => {
            RemoveTriggerById((*object).objectId);
        }

        c if c == StatisticExtRelationId as Oid => {
            RemoveStatisticsById((*object).objectId);
        }

        c if c == TSConfigRelationId as Oid => {
            RemoveTSConfigurationById((*object).objectId);
        }

        c if c == ExtensionRelationId as Oid => {
            RemoveExtensionById((*object).objectId);
        }

        c if c == PolicyRelationId as Oid => {
            RemovePolicyById((*object).objectId);
        }

        c if c == PublicationNamespaceRelationId as Oid => {
            RemovePublicationSchemaById((*object).objectId);
        }

        c if c == PublicationRelRelationId as Oid => {
            RemovePublicationRelById((*object).objectId);
        }

        c if c == PublicationRelationId as Oid => {
            RemovePublicationById((*object).objectId);
        }

        c if c == CastRelationId as Oid
            || c == CollationRelationId as Oid
            || c == ConversionRelationId as Oid
            || c == LanguageRelationId as Oid
            || c == OperatorClassRelationId as Oid
            || c == OperatorFamilyRelationId as Oid
            || c == AccessMethodRelationId as Oid
            || c == AccessMethodOperatorRelationId as Oid
            || c == AccessMethodProcedureRelationId as Oid
            || c == NamespaceRelationId as Oid
            || c == TSParserRelationId as Oid
            || c == TSDictionaryRelationId as Oid
            || c == TSTemplateRelationId as Oid
            || c == ForeignDataWrapperRelationId as Oid
            || c == ForeignServerRelationId as Oid
            || c == UserMappingRelationId as Oid
            || c == DefaultAclRelationId as Oid
            || c == EventTriggerRelationId as Oid
            || c == TransformRelationId as Oid
            || c == AuthMemRelationId as Oid =>
        {
            DropObjectById(object);
        }

        /*
         * These global object types are not supported here.
         */
        c if c == AuthIdRelationId as Oid
            || c == DatabaseRelationId as Oid
            || c == TableSpaceRelationId as Oid
            || c == SubscriptionRelationId as Oid
            || c == ParameterAclRelationId as Oid =>
        {
            elog!(ERROR, "global objects cannot be deleted by doDeletion");
        }

        _ => {
            elog!(ERROR, "unsupported object class: %u", (*object).classId);
        }
    }
}

/*
 * AcquireDeletionLock - acquire a suitable lock for deleting an object
 *
 * Accepts the same flags as performDeletion (though currently only
 * PERFORM_DELETION_CONCURRENTLY does anything).
 *
 * We use LockRelation for relations, and otherwise LockSharedObject or
 * LockDatabaseObject as appropriate for the object type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AcquireDeletionLock(object: *const ObjectAddress, flags: c_int) {
    if (*object).classId == RelationRelationId as Oid {
        /*
         * In DROP INDEX CONCURRENTLY, take only ShareUpdateExclusiveLock on
         * the index for the moment.  index_drop() will promote the lock once
         * it's safe to do so.  In all other cases we need full exclusive
         * lock.
         */
        if (flags & PERFORM_DELETION_CONCURRENTLY) != 0 {
            LockRelationOid((*object).objectId, ShareUpdateExclusiveLock);
        } else {
            LockRelationOid((*object).objectId, AccessExclusiveLock);
        }
    } else if IsSharedRelation((*object).classId) {
        LockSharedObject(
            (*object).classId,
            (*object).objectId,
            0,
            AccessExclusiveLock,
        );
    } else {
        /* assume we should lock the whole object not a sub-object */
        LockDatabaseObject(
            (*object).classId,
            (*object).objectId,
            0,
            AccessExclusiveLock,
        );
    }
}

/*
 * ReleaseDeletionLock - release an object deletion lock
 *
 * Companion to AcquireDeletionLock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleaseDeletionLock(object: *const ObjectAddress) {
    if (*object).classId == RelationRelationId as Oid {
        UnlockRelationOid((*object).objectId, AccessExclusiveLock);
    } else if IsSharedRelation((*object).classId) {
        UnlockSharedObject(
            (*object).classId,
            (*object).objectId,
            0,
            AccessExclusiveLock,
        );
    } else {
        /* assume we should lock the whole object not a sub-object */
        UnlockDatabaseObject(
            (*object).classId,
            (*object).objectId,
            0,
            AccessExclusiveLock,
        );
    }
}

/*
 * recordDependencyOnExpr - find expression dependencies
 *
 * This is used to find the dependencies of rules, constraint expressions,
 * etc.
 *
 * Given an expression or query in node-tree form, find all the objects
 * it refers to (tables, columns, operators, functions, etc).  Record
 * a dependency of the specified type from the given depender object
 * to each object mentioned in the expression.
 *
 * rtable is the rangetable to be used to interpret Vars with varlevelsup=0.
 * It can be NIL if no such variables are expected.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOnExpr(
    depender: *const ObjectAddress,
    expr: *mut Node,
    rtable: *mut List,
    behavior: DependencyType,
) {
    let addrs: *mut ObjectAddresses;

    addrs = new_object_addresses() as *mut ObjectAddresses;

    /* Collect all dependencies from the expression */
    collectDependenciesOfExpr(addrs as *mut pg_sys::ObjectAddresses, expr, rtable);

    /* Remove duplicates */
    eliminate_duplicate_dependencies(addrs);

    /* And record 'em */
    recordMultipleDependencies(depender, (*addrs).refs, (*addrs).numrefs, behavior);

    free_object_addresses(addrs as *mut pg_sys::ObjectAddresses);
}

/*
 * collectDependenciesOfExpr - collect expression dependencies
 *
 * This function analyzes an expression or query in node-tree form to
 * find all the objects it refers to (tables, columns, operators,
 * functions, etc.) and adds them to the provided ObjectAddresses
 * structure. Unlike recordDependencyOnExpr, this function does not
 * immediately record the dependencies, allowing the caller to add to,
 * filter, or modify the collected dependencies before recording them.
 *
 * rtable is the rangetable to be used to interpret Vars with varlevelsup=0.
 * It can be NIL if no such variables are expected.
 *
 * Note: the returned list may well contain duplicates.  The caller should
 * de-duplicate before recording the dependencies.  Within this file, callers
 * must call eliminate_duplicate_dependencies().  External callers typically
 * go through record_object_address_dependencies() which will see to that.
 * This choice allows collecting dependencies from multiple sources without
 * redundant de-duplication work.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn collectDependenciesOfExpr(
    addrs: *mut pg_sys::ObjectAddresses,
    expr: *mut Node,
    rtable: *mut List,
) {
    let addrs = addrs as *mut ObjectAddresses;
    let mut context = MaybeUninit::<find_expr_references_context>::uninit();

    (*context.as_mut_ptr()).addrs = addrs;

    /* Set up interpretation for Vars at varlevelsup = 0 */
    (*context.as_mut_ptr()).rtables = list_make1(rtable);

    /* Scan the expression tree for referenceable objects */
    find_expr_references_walker(expr, context.as_mut_ptr());
}

/*
 * recordDependencyOnSingleRelExpr - find expression dependencies
 *
 * As above, but only one relation is expected to be referenced (with
 * varno = 1 and varlevelsup = 0).  Pass the relation OID instead of a
 * range table.  An additional frammish is that dependencies on that
 * relation's component columns will be marked with 'self_behavior',
 * whereas 'behavior' is used for everything else; also, if 'reverse_self'
 * is true, those dependencies are reversed so that the columns are made
 * to depend on the table not vice versa.
 *
 * NOTE: the caller should ensure that a whole-table dependency on the
 * specified relation is created separately, if one is needed.  In particular,
 * a whole-row Var "relation.*" will not cause this routine to emit any
 * dependency item.  This is appropriate behavior for subexpressions of an
 * ordinary query, so other cases need to cope as necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recordDependencyOnSingleRelExpr(
    depender: *const ObjectAddress,
    expr: *mut Node,
    relId: Oid,
    behavior: DependencyType,
    self_behavior: DependencyType,
    reverse_self: bool,
) {
    let mut context: find_expr_references_context = zeroed(); /* uninitialized in the C */
    let mut rte: RangeTblEntry = zeroed();

    if expr.is_null() {
        return;
    }

    context.addrs = new_object_addresses() as *mut ObjectAddresses;

    /* We gin up a rather bogus rangetable list to handle Vars */
    rte.type_ = T_RangeTblEntry;
    rte.rtekind = RTE_RELATION;
    rte.relid = relId;
    rte.relkind = RELKIND_RELATION as c_char; /* no need for exactness here */
    rte.rellockmode = AccessShareLock;

    context.rtables = list_make1(list_make1(&raw mut rte));

    /* Scan the expression tree for referenceable objects */
    find_expr_references_walker(expr, &raw mut context);

    /* Also add a dependency to the result type */
    if IsA(expr, T_List) {
        let mut l: *mut ListCell;

        foreach!(l, expr as *mut List, {
            add_object_address(
                TypeRelationId as Oid,
                exprType(*lfirst(l) as *const Node),
                0,
                context.addrs,
            );
        });
    } else {
        add_object_address(TypeRelationId as Oid, exprType(expr), 0, context.addrs);
    }

    /* Remove any duplicates */
    eliminate_duplicate_dependencies(context.addrs);

    /* Separate self-dependencies if necessary */
    if (behavior != self_behavior || reverse_self) && (*context.addrs).numrefs > 0 {
        let self_addrs: *mut ObjectAddresses;
        let mut outobj: *mut ObjectAddress;
        let mut oldref: c_int;
        let mut outrefs: c_int;

        self_addrs = new_object_addresses() as *mut ObjectAddresses;

        outobj = (*context.addrs).refs;
        outrefs = 0;
        oldref = 0;
        while oldref < (*context.addrs).numrefs {
            let thisobj: *mut ObjectAddress = (*context.addrs).refs.offset(oldref as isize);

            if (*thisobj).classId == RelationRelationId as Oid && (*thisobj).objectId == relId {
                /* Move this ref into self_addrs */
                add_exact_object_address(thisobj, self_addrs as *mut pg_sys::ObjectAddresses);
            } else {
                /* Keep it in context.addrs */
                *outobj = *thisobj;
                outobj = outobj.add(1);
                outrefs += 1;
            }
            oldref += 1;
        }
        (*context.addrs).numrefs = outrefs;

        /* Record the self-dependencies with the appropriate direction */
        if !reverse_self {
            recordMultipleDependencies(
                depender,
                (*self_addrs).refs,
                (*self_addrs).numrefs,
                self_behavior,
            );
        } else {
            /* Can't use recordMultipleDependencies, so do it the hard way */
            let mut selfref: c_int;

            selfref = 0;
            while selfref < (*self_addrs).numrefs {
                let thisobj: *mut ObjectAddress = (*self_addrs).refs.offset(selfref as isize);

                recordDependencyOn(thisobj, depender, self_behavior);
                selfref += 1;
            }
        }

        free_object_addresses(self_addrs as *mut pg_sys::ObjectAddresses);
    }

    /* Record the external dependencies */
    recordMultipleDependencies(
        depender,
        (*context.addrs).refs,
        (*context.addrs).numrefs,
        behavior,
    );

    free_object_addresses(context.addrs as *mut pg_sys::ObjectAddresses);
}

/*
 * We require USAGE on a type to store a dependency on it.  This helper
 * function does the appropriate privilege checks.
 *
 * NB: Other objects have privileges of their own, but recording those
 * dependencies doesn't require holding them.  For example, an expression may
 * reference a function for which the user lacks EXECUTE.  Instead, EXECUTE is
 * checked when the function is executed.
 */
unsafe fn check_usage_on_types(addrs: *mut ObjectAddresses, roleid: Oid) {
    let mut i: c_int = 0;
    while i < (*addrs).numrefs {
        let ref_: *mut ObjectAddress = (*addrs).refs.offset(i as isize);
        let aclresult: AclResult;

        if (*ref_).classId != TypeRelationId as Oid {
            i += 1;
            continue;
        }

        /* we don't record dependencies on pinned types */
        if IsPinnedObject((*ref_).classId, (*ref_).objectId) {
            i += 1;
            continue;
        }

        aclresult = object_aclcheck(
            (*ref_).classId,
            (*ref_).objectId,
            roleid,
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error_type(aclresult, (*ref_).objectId);
        }
        i += 1;
    }
}

/*
 * CheckUsageOnTypesInExpr - require USAGE on all types named by an expression
 *
 * rtable is the rangetable for interpreting Vars (or NIL if none are
 * expected).  roleid is the role whose USAGE is required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckUsageOnTypesInExpr(expr: *mut Node, rtable: *mut List, roleid: Oid) {
    let addrs: *mut ObjectAddresses = new_object_addresses() as *mut ObjectAddresses;

    collectDependenciesOfExpr(addrs as *mut pg_sys::ObjectAddresses, expr, rtable);
    eliminate_duplicate_dependencies(addrs);
    check_usage_on_types(addrs, roleid);
    free_object_addresses(addrs as *mut pg_sys::ObjectAddresses);
}

/*
 * CheckUsageOnTypesInSingleRelExpr - as above, for a single-rel expression
 *
 * Like recordDependencyOnSingleRelExpr(), this handles expressions whose Vars
 * all refer to one relation.  roleid is the role whose USAGE is required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckUsageOnTypesInSingleRelExpr(
    expr: *mut Node,
    relId: Oid,
    roleid: Oid,
) {
    let mut context: find_expr_references_context = zeroed(); /* uninitialized in the C */
    let mut rte: RangeTblEntry = zeroed();

    if expr.is_null() {
        return;
    }

    context.addrs = new_object_addresses() as *mut ObjectAddresses;

    /* We gin up a rather bogus rangetable list to handle Vars */
    rte.type_ = T_RangeTblEntry;
    rte.rtekind = RTE_RELATION;
    rte.relid = relId;
    rte.relkind = RELKIND_RELATION as c_char;
    rte.rellockmode = AccessShareLock;
    context.rtables = list_make1(list_make1(&raw mut rte));

    find_expr_references_walker(expr, &raw mut context);

    /* Also check USAGE on the result type */
    if IsA(expr, T_List) {
        let mut l: *mut ListCell;

        foreach!(l, expr as *mut List, {
            add_object_address(
                TypeRelationId as Oid,
                exprType(*lfirst(l) as *const Node),
                0,
                context.addrs,
            );
        });
    } else {
        add_object_address(TypeRelationId as Oid, exprType(expr), 0, context.addrs);
    }

    eliminate_duplicate_dependencies(context.addrs);
    check_usage_on_types(context.addrs, roleid);
    free_object_addresses(context.addrs as *mut pg_sys::ObjectAddresses);
}

/*
 * CheckTypeDependencyInExpr - does 'expr' depend on the given type?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckTypeDependencyInExpr(
    expr: *mut Node,
    rtable: *mut List,
    typeId: Oid,
) -> bool {
    let addrs: *mut ObjectAddresses = new_object_addresses() as *mut ObjectAddresses;
    let mut typeAddr = MaybeUninit::<ObjectAddress>::uninit();
    let result: bool;

    collectDependenciesOfExpr(addrs as *mut pg_sys::ObjectAddresses, expr, rtable);

    ObjectAddressSet(typeAddr.as_mut_ptr(), TypeRelationId as Oid, typeId);
    result = object_address_present(typeAddr.as_ptr(), addrs as *const pg_sys::ObjectAddresses);
    free_object_addresses(addrs as *mut pg_sys::ObjectAddresses);

    result
}

/*
 * CheckTypeDependencyInSingleRelExpr - as above, for a single-rel expression
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckTypeDependencyInSingleRelExpr(
    expr: *mut Node,
    relId: Oid,
    typeId: Oid,
) -> bool {
    let mut rte: RangeTblEntry = zeroed();

    /* We gin up a rather bogus rangetable list to handle Vars */
    rte.type_ = T_RangeTblEntry;
    rte.rtekind = RTE_RELATION;
    rte.relid = relId;
    rte.relkind = RELKIND_RELATION as c_char;
    rte.rellockmode = AccessShareLock;

    CheckTypeDependencyInExpr(expr, list_make1(&raw mut rte), typeId)
}

/*
 * Recursively search an expression tree for object references.
 *
 * Note: in many cases we do not need to create dependencies on the datatypes
 * involved in an expression, because we'll have an indirect dependency via
 * some other object.  For instance Var nodes depend on a column which depends
 * on the datatype, and OpExpr nodes depend on the operator which depends on
 * the datatype.  However we do need a type dependency if there is no such
 * indirect dependency, as for example in Const and CoerceToDomain nodes.
 *
 * Similarly, we don't need to create dependencies on collations except where
 * the collation is being freshly introduced to the expression.
 */
unsafe extern "C" fn find_expr_references_walker(
    node: *mut Node,
    context: *mut find_expr_references_context,
) -> bool {
    pg_func!(find_expr_references_walker);
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let rtable: *mut List;
        let rte: *mut RangeTblEntry;

        /* Find matching rtable entry, or complain if not found */
        if (*var).varlevelsup >= list_length((*context).rtables) as Index {
            elog!(ERROR, "invalid varlevelsup %d", (*var).varlevelsup as c_int);
        }
        rtable = list_nth((*context).rtables, (*var).varlevelsup as c_int) as *mut List;
        if (*var).varno <= 0 || (*var).varno > list_length(rtable) {
            elog!(ERROR, "invalid varno %d", (*var).varno);
        }
        rte = rt_fetch((*var).varno, rtable);

        /*
         * A whole-row Var references no specific columns, so adds no new
         * dependency.  (We assume that there is a whole-table dependency
         * arising from each underlying rangetable entry.  While we could
         * record such a dependency when finding a whole-row Var that
         * references a relation directly, it's quite unclear how to extend
         * that to whole-row Vars for JOINs, so it seems better to leave the
         * responsibility with the range table.  Note that this poses some
         * risks for identifying dependencies of stand-alone expressions:
         * whole-table references may need to be created separately.)
         */
        if (*var).varattno as c_int == InvalidAttrNumber {
            return false;
        }
        if (*rte).rtekind == RTE_RELATION {
            /* If it's a plain relation, reference this column */
            add_object_address(
                RelationRelationId as Oid,
                (*rte).relid,
                (*var).varattno as int32,
                (*context).addrs,
            );
        } else if (*rte).rtekind == RTE_FUNCTION {
            /* Might need to add a dependency on a composite type's column */
            /* (done out of line, because it's a bit bulky) */
            process_function_rte_ref(rte, (*var).varattno, context);
        }

        /*
         * Vars referencing other RTE types require no additional work.  In
         * particular, a join alias Var can be ignored, because it must
         * reference a merged USING column.  The relevant join input columns
         * will also be referenced in the join qual, and any type coercion
         * functions involved in the alias expression will be dealt with when
         * we scan the RTE itself.
         */
        return false;
    } else if IsA(node, T_Const) {
        let con: *mut Const = node as *mut Const;
        let objoid: Oid;

        /* A constant must depend on the constant's datatype */
        add_object_address(TypeRelationId as Oid, (*con).consttype, 0, (*context).addrs);

        /*
         * We must also depend on the constant's collation: it could be
         * different from the datatype's, if a CollateExpr was const-folded to
         * a simple constant.  However we can save work in the most common
         * case where the collation is "default", since we know that's pinned.
         */
        if OidIsValid((*con).constcollid) && (*con).constcollid != DEFAULT_COLLATION_OID as Oid {
            add_object_address(
                CollationRelationId as Oid,
                (*con).constcollid,
                0,
                (*context).addrs,
            );
        }

        /*
         * If it's a regclass or similar literal referring to an existing
         * object, add a reference to that object.  (Currently, only the
         * regclass and regconfig cases have any likely use, but we may as
         * well handle all the OID-alias datatypes consistently.)
         */
        if !(*con).constisnull {
            match (*con).consttype {
                t if t == REGPROCOID as Oid || t == REGPROCEDUREOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(PROCOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(ProcedureRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }
                t if t == REGOPEROID as Oid || t == REGOPERATOROID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(OPEROID, ObjectIdGetDatum(objoid)) {
                        add_object_address(OperatorRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }
                t if t == REGCLASSOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(RELOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(RelationRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }
                t if t == REGTYPEOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(TYPEOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(TypeRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }
                t if t == REGCOLLATIONOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(COLLOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(CollationRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }
                t if t == REGCONFIGOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(TSCONFIGOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(TSConfigRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }
                t if t == REGDICTIONARYOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(TSDICTOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(
                            TSDictionaryRelationId as Oid,
                            objoid,
                            0,
                            (*context).addrs,
                        );
                    }
                }

                t if t == REGNAMESPACEOID as Oid => {
                    objoid = DatumGetObjectId((*con).constvalue);
                    if SearchSysCacheExists1(NAMESPACEOID, ObjectIdGetDatum(objoid)) {
                        add_object_address(NamespaceRelationId as Oid, objoid, 0, (*context).addrs);
                    }
                }

                /*
                 * Dependencies for regrole should be shared among all
                 * databases, so explicitly inhibit to have dependencies.
                 */
                t if t == REGROLEOID as Oid => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "constant of the type %s cannot be used here",
                            c"regrole".as_ptr()
                        )
                    );
                }

                /*
                 * Dependencies for regdatabase should be shared among all
                 * databases, so explicitly inhibit to have dependencies.
                 */
                t if t == REGDATABASEOID as Oid => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "constant of the type %s cannot be used here",
                            c"regdatabase".as_ptr()
                        )
                    );
                }
                _ => {}
            }
        }
        return false;
    } else if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        /* A parameter must depend on the parameter's datatype */
        add_object_address(
            TypeRelationId as Oid,
            (*param).paramtype,
            0,
            (*context).addrs,
        );
        /* and its collation, just as for Consts */
        if OidIsValid((*param).paramcollid) && (*param).paramcollid != DEFAULT_COLLATION_OID as Oid
        {
            add_object_address(
                CollationRelationId as Oid,
                (*param).paramcollid,
                0,
                (*context).addrs,
            );
        }
    } else if IsA(node, T_FuncExpr) {
        let funcexpr: *mut FuncExpr = node as *mut FuncExpr;

        add_object_address(
            ProcedureRelationId as Oid,
            (*funcexpr).funcid,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_OpExpr) {
        let opexpr: *mut OpExpr = node as *mut OpExpr;

        add_object_address(
            OperatorRelationId as Oid,
            (*opexpr).opno,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_DistinctExpr) {
        let distinctexpr: *mut DistinctExpr = node as *mut DistinctExpr;

        add_object_address(
            OperatorRelationId as Oid,
            (*distinctexpr).opno,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_NullIfExpr) {
        let nullifexpr: *mut NullIfExpr = node as *mut NullIfExpr;

        add_object_address(
            OperatorRelationId as Oid,
            (*nullifexpr).opno,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_ScalarArrayOpExpr) {
        let opexpr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

        add_object_address(
            OperatorRelationId as Oid,
            (*opexpr).opno,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_Aggref) {
        let aggref: *mut Aggref = node as *mut Aggref;

        add_object_address(
            ProcedureRelationId as Oid,
            (*aggref).aggfnoid,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_WindowFunc) {
        let wfunc: *mut WindowFunc = node as *mut WindowFunc;

        add_object_address(
            ProcedureRelationId as Oid,
            (*wfunc).winfnoid,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    } else if IsA(node, T_SubscriptingRef) {
        let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;

        /*
         * The refexpr should provide adequate dependency on refcontainertype,
         * and that type in turn depends on refelemtype.  However, a custom
         * subscripting handler might set refrestype to something different
         * from either of those, in which case we'd better record it.
         */
        if (*sbsref).refrestype != (*sbsref).refcontainertype
            && (*sbsref).refrestype != (*sbsref).refelemtype
        {
            add_object_address(
                TypeRelationId as Oid,
                (*sbsref).refrestype,
                0,
                (*context).addrs,
            );
        }
        /* fall through to examine arguments */
    } else if IsA(node, T_SubPlan) {
        /* Extra work needed here if we ever need this case */
        elog!(ERROR, "already-planned subqueries not supported");
    } else if IsA(node, T_FieldSelect) {
        let fselect: *mut FieldSelect = node as *mut FieldSelect;
        let argtype: Oid = getBaseType(exprType((*fselect).arg as *mut Node));
        let reltype: Oid = get_typ_typrelid(argtype);

        /*
         * We need a dependency on the specific column named in FieldSelect,
         * assuming we can identify the pg_class OID for it.  (Probably we
         * always can at the moment, but in future it might be possible for
         * argtype to be RECORDOID.)  If we can make a column dependency then
         * we shouldn't need a dependency on the column's type; but if we
         * can't, make a dependency on the type, as it might not appear
         * anywhere else in the expression.
         */
        if OidIsValid(reltype) {
            add_object_address(
                RelationRelationId as Oid,
                reltype,
                (*fselect).fieldnum as int32,
                (*context).addrs,
            );
        } else {
            add_object_address(
                TypeRelationId as Oid,
                (*fselect).resulttype,
                0,
                (*context).addrs,
            );
        }
        /* the collation might not be referenced anywhere else, either */
        if OidIsValid((*fselect).resultcollid)
            && (*fselect).resultcollid != DEFAULT_COLLATION_OID as Oid
        {
            add_object_address(
                CollationRelationId as Oid,
                (*fselect).resultcollid,
                0,
                (*context).addrs,
            );
        }
    } else if IsA(node, T_FieldStore) {
        let fstore: *mut FieldStore = node as *mut FieldStore;
        let reltype: Oid = get_typ_typrelid((*fstore).resulttype);

        /* similar considerations to FieldSelect, but multiple column(s) */
        if OidIsValid(reltype) {
            let mut l: *mut ListCell;

            foreach!(l, (*fstore).fieldnums, {
                add_object_address(
                    RelationRelationId as Oid,
                    reltype,
                    *lfirst_int(l),
                    (*context).addrs,
                );
            });
        } else {
            add_object_address(
                TypeRelationId as Oid,
                (*fstore).resulttype,
                0,
                (*context).addrs,
            );
        }
    } else if IsA(node, T_RelabelType) {
        let relab: *mut RelabelType = node as *mut RelabelType;

        /* since there is no function dependency, need to depend on type */
        add_object_address(
            TypeRelationId as Oid,
            (*relab).resulttype,
            0,
            (*context).addrs,
        );
        /* the collation might not be referenced anywhere else, either */
        if OidIsValid((*relab).resultcollid)
            && (*relab).resultcollid != DEFAULT_COLLATION_OID as Oid
        {
            add_object_address(
                CollationRelationId as Oid,
                (*relab).resultcollid,
                0,
                (*context).addrs,
            );
        }
    } else if IsA(node, T_CoerceViaIO) {
        let iocoerce: *mut CoerceViaIO = node as *mut CoerceViaIO;

        /* since there is no exposed function, need to depend on type */
        add_object_address(
            TypeRelationId as Oid,
            (*iocoerce).resulttype,
            0,
            (*context).addrs,
        );
        /* the collation might not be referenced anywhere else, either */
        if OidIsValid((*iocoerce).resultcollid)
            && (*iocoerce).resultcollid != DEFAULT_COLLATION_OID as Oid
        {
            add_object_address(
                CollationRelationId as Oid,
                (*iocoerce).resultcollid,
                0,
                (*context).addrs,
            );
        }
    } else if IsA(node, T_ArrayCoerceExpr) {
        let acoerce: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;

        /* as above, depend on type */
        add_object_address(
            TypeRelationId as Oid,
            (*acoerce).resulttype,
            0,
            (*context).addrs,
        );
        /* the collation might not be referenced anywhere else, either */
        if OidIsValid((*acoerce).resultcollid)
            && (*acoerce).resultcollid != DEFAULT_COLLATION_OID as Oid
        {
            add_object_address(
                CollationRelationId as Oid,
                (*acoerce).resultcollid,
                0,
                (*context).addrs,
            );
        }
        /* fall through to examine arguments */
    } else if IsA(node, T_ConvertRowtypeExpr) {
        let cvt: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;

        /* since there is no function dependency, need to depend on type */
        add_object_address(
            TypeRelationId as Oid,
            (*cvt).resulttype,
            0,
            (*context).addrs,
        );
    } else if IsA(node, T_CollateExpr) {
        let coll: *mut CollateExpr = node as *mut CollateExpr;

        add_object_address(
            CollationRelationId as Oid,
            (*coll).collOid,
            0,
            (*context).addrs,
        );
    } else if IsA(node, T_RowExpr) {
        let rowexpr: *mut RowExpr = node as *mut RowExpr;

        add_object_address(
            TypeRelationId as Oid,
            (*rowexpr).row_typeid,
            0,
            (*context).addrs,
        );
    } else if IsA(node, T_RowCompareExpr) {
        let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;
        let mut l: *mut ListCell;

        foreach!(l, (*rcexpr).opnos, {
            add_object_address(
                OperatorRelationId as Oid,
                lfirst_oid(l),
                0,
                (*context).addrs,
            );
        });
        foreach!(l, (*rcexpr).opfamilies, {
            add_object_address(
                OperatorFamilyRelationId as Oid,
                lfirst_oid(l),
                0,
                (*context).addrs,
            );
        });
        /* fall through to examine arguments */
    } else if IsA(node, T_CoerceToDomain) {
        let cd: *mut CoerceToDomain = node as *mut CoerceToDomain;

        add_object_address(TypeRelationId as Oid, (*cd).resulttype, 0, (*context).addrs);
    } else if IsA(node, T_NextValueExpr) {
        let nve: *mut NextValueExpr = node as *mut NextValueExpr;

        add_object_address(RelationRelationId as Oid, (*nve).seqid, 0, (*context).addrs);
    } else if IsA(node, T_OnConflictExpr) {
        let onconflict: *mut OnConflictExpr = node as *mut OnConflictExpr;

        if OidIsValid((*onconflict).constraint) {
            add_object_address(
                ConstraintRelationId as Oid,
                (*onconflict).constraint,
                0,
                (*context).addrs,
            );
        }
        /* fall through to examine arguments */
    } else if IsA(node, T_SortGroupClause) {
        let sgc: *mut SortGroupClause = node as *mut SortGroupClause;

        add_object_address(OperatorRelationId as Oid, (*sgc).eqop, 0, (*context).addrs);
        if OidIsValid((*sgc).sortop) {
            add_object_address(
                OperatorRelationId as Oid,
                (*sgc).sortop,
                0,
                (*context).addrs,
            );
        }
        return false;
    } else if IsA(node, T_WindowClause) {
        let wc: *mut WindowClause = node as *mut WindowClause;

        if OidIsValid((*wc).startInRangeFunc) {
            add_object_address(
                ProcedureRelationId as Oid,
                (*wc).startInRangeFunc,
                0,
                (*context).addrs,
            );
        }
        if OidIsValid((*wc).endInRangeFunc) {
            add_object_address(
                ProcedureRelationId as Oid,
                (*wc).endInRangeFunc,
                0,
                (*context).addrs,
            );
        }
        if OidIsValid((*wc).inRangeColl) && (*wc).inRangeColl != DEFAULT_COLLATION_OID as Oid {
            add_object_address(
                CollationRelationId as Oid,
                (*wc).inRangeColl,
                0,
                (*context).addrs,
            );
        }
        /* fall through to examine substructure */
    } else if IsA(node, T_CTECycleClause) {
        let cc: *mut CTECycleClause = node as *mut CTECycleClause;

        if OidIsValid((*cc).cycle_mark_type) {
            add_object_address(
                TypeRelationId as Oid,
                (*cc).cycle_mark_type,
                0,
                (*context).addrs,
            );
        }
        if OidIsValid((*cc).cycle_mark_collation) {
            add_object_address(
                CollationRelationId as Oid,
                (*cc).cycle_mark_collation,
                0,
                (*context).addrs,
            );
        }
        if OidIsValid((*cc).cycle_mark_neop) {
            add_object_address(
                OperatorRelationId as Oid,
                (*cc).cycle_mark_neop,
                0,
                (*context).addrs,
            );
        }
        /* fall through to examine substructure */
    } else if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let query: *mut Query = node as *mut Query;
        let mut lc: *mut ListCell;
        let result: bool;

        /*
         * Add whole-relation refs for each plain relation mentioned in the
         * subquery's rtable, and ensure we add refs for any type-coercion
         * functions used in join alias lists.
         *
         * Note: query_tree_walker takes care of recursing into RTE_FUNCTION
         * RTEs, subqueries, etc, so no need to do that here.  But we must
         * tell it not to visit join alias lists, or we'll add refs for join
         * input columns whether or not they are actually used in our query.
         *
         * Note: we don't need to worry about collations mentioned in
         * RTE_VALUES or RTE_CTE RTEs, because those must just duplicate
         * collations referenced in other parts of the Query.  We do have to
         * worry about collations mentioned in RTE_FUNCTION, but we take care
         * of those when we recurse to the RangeTblFunction node(s).
         */
        foreach!(lc, (*query).rtable, {
            let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;

            match (*rte).rtekind {
                RTE_RELATION => {
                    add_object_address(
                        RelationRelationId as Oid,
                        (*rte).relid,
                        0,
                        (*context).addrs,
                    );
                }
                RTE_JOIN => {
                    /*
                     * Examine joinaliasvars entries only for merged JOIN
                     * USING columns.  Only those entries could contain
                     * type-coercion functions.  Also, their join input
                     * columns must be referenced in the join quals, so this
                     * won't accidentally add refs to otherwise-unused join
                     * input columns.  (We want to ref the type coercion
                     * functions even if the merged column isn't explicitly
                     * used anywhere, to protect possible expansion of the
                     * join RTE as a whole-row var, and because it seems like
                     * a bad idea to allow dropping a function that's present
                     * in our query tree, whether or not it could get called.)
                     */
                    (*context).rtables =
                        lcons((*query).rtable.cast::<c_void>(), (*context).rtables);
                    let mut i: c_int = 0;
                    while i < (*rte).joinmergedcols {
                        let aliasvar: *mut Node = list_nth((*rte).joinaliasvars, i) as *mut Node;

                        if !IsA(aliasvar, T_Var) {
                            find_expr_references_walker(aliasvar, context);
                        }
                        i += 1;
                    }
                    (*context).rtables = list_delete_first((*context).rtables);
                }
                RTE_NAMEDTUPLESTORE => {
                    /*
                     * Cataloged objects cannot depend on tuplestores, because
                     * those have no cataloged representation.  For now we can
                     * call the tuplestore a "transition table" because that's
                     * the only kind exposed to SQL, but someday we might have
                     * to work harder.
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "transition table \"%s\" cannot be referenced in a persistent object",
                            (*(*rte).eref).aliasname
                        )
                    );
                }
                _ => { /* Other RTE types can be ignored here */ }
            }
        });

        /*
         * If the query is an INSERT or UPDATE, we should create a dependency
         * on each target column, to prevent the specific target column from
         * being dropped.  Although we will visit the TargetEntry nodes again
         * during query_tree_walker, we won't have enough context to do this
         * conveniently, so do it here.
         */
        if (*query).commandType == CMD_INSERT || (*query).commandType == CMD_UPDATE {
            let rte: *mut RangeTblEntry;

            if (*query).resultRelation <= 0
                || (*query).resultRelation > list_length((*query).rtable)
            {
                elog!(ERROR, "invalid resultRelation %d", (*query).resultRelation);
            }
            rte = rt_fetch((*query).resultRelation, (*query).rtable);
            if (*rte).rtekind == RTE_RELATION {
                foreach!(lc, (*query).targetList, {
                    let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

                    if (*tle).resjunk {
                        continue; /* ignore junk tlist items */
                    }
                    add_object_address(
                        RelationRelationId as Oid,
                        (*rte).relid,
                        (*tle).resno as int32,
                        (*context).addrs,
                    );
                });
            }
        }

        /*
         * Add dependencies on constraints listed in query's constraintDeps
         */
        foreach!(lc, (*query).constraintDeps, {
            add_object_address(
                ConstraintRelationId as Oid,
                lfirst_oid(lc),
                0,
                (*context).addrs,
            );
        });

        /* Examine substructure of query */
        (*context).rtables = lcons((*query).rtable.cast::<c_void>(), (*context).rtables);
        result = query_tree_walker(
            query,
            find_expr_references_walker,
            context,
            QTW_IGNORE_JOINALIASES | QTW_EXAMINE_SORTGROUP,
        );
        (*context).rtables = list_delete_first((*context).rtables);
        return result;
    } else if IsA(node, T_SetOperationStmt) {
        let setop: *mut SetOperationStmt = node as *mut SetOperationStmt;

        /* we need to look at the groupClauses for operator references */
        find_expr_references_walker((*setop).groupClauses as *mut Node, context);
        /* fall through to examine child nodes */
    } else if IsA(node, T_RangeTblFunction) {
        let rtfunc: *mut RangeTblFunction = node as *mut RangeTblFunction;
        let mut ct: *mut ListCell;

        /*
         * Add refs for any datatypes and collations used in a column
         * definition list for a RECORD function.  (For other cases, it should
         * be enough to depend on the function itself.)
         */
        foreach!(ct, (*rtfunc).funccoltypes, {
            add_object_address(TypeRelationId as Oid, lfirst_oid(ct), 0, (*context).addrs);
        });
        foreach!(ct, (*rtfunc).funccolcollations, {
            let collid: Oid = lfirst_oid(ct);

            if OidIsValid(collid) && collid != DEFAULT_COLLATION_OID as Oid {
                add_object_address(CollationRelationId as Oid, collid, 0, (*context).addrs);
            }
        });
    } else if IsA(node, T_TableFunc) {
        let tf: *mut TableFunc = node as *mut TableFunc;
        let mut ct: *mut ListCell;

        /*
         * Add refs for the datatypes and collations used in the TableFunc.
         */
        foreach!(ct, (*tf).coltypes, {
            add_object_address(TypeRelationId as Oid, lfirst_oid(ct), 0, (*context).addrs);
        });
        foreach!(ct, (*tf).colcollations, {
            let collid: Oid = lfirst_oid(ct);

            if OidIsValid(collid) && collid != DEFAULT_COLLATION_OID as Oid {
                add_object_address(CollationRelationId as Oid, collid, 0, (*context).addrs);
            }
        });
    } else if IsA(node, T_TableSampleClause) {
        let tsc: *mut TableSampleClause = node as *mut TableSampleClause;

        add_object_address(
            ProcedureRelationId as Oid,
            (*tsc).tsmhandler,
            0,
            (*context).addrs,
        );
        /* fall through to examine arguments */
    }

    expression_tree_walker(node, find_expr_references_walker, context)
}

/*
 * find_expr_references_walker subroutine: handle a Var reference
 * to an RTE_FUNCTION RTE
 */
unsafe fn process_function_rte_ref(
    rte: *mut RangeTblEntry,
    attnum: AttrNumber,
    context: *mut find_expr_references_context,
) {
    pg_func!(process_function_rte_ref);
    let mut atts_done: c_int = 0;
    let mut lc: *mut ListCell;

    /*
     * Identify which RangeTblFunction produces this attnum, and see if it
     * returns a composite type.  If so, we'd better make a dependency on the
     * referenced column of the composite type (or actually, of its associated
     * relation).
     */
    foreach!(lc, (*rte).functions, {
        let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;

        if attnum as c_int > atts_done
            && attnum as c_int <= atts_done.wrapping_add((*rtfunc).funccolcount)
        {
            let tupdesc: TupleDesc;

            /* If it has a coldeflist, it certainly returns RECORD */
            if !(*rtfunc).funccolnames.is_null() {
                tupdesc = null_mut(); /* no need to work hard */
            } else {
                tupdesc = get_expr_result_tupdesc((*rtfunc).funcexpr, true);
            }
            if !tupdesc.is_null() && (*tupdesc).tdtypeid != RECORDOID as Oid {
                /*
                 * Named composite type, so individual columns could get
                 * dropped.  Make a dependency on this specific column.
                 */
                let reltype: Oid = get_typ_typrelid((*tupdesc).tdtypeid);

                Assert!((attnum as c_int).wrapping_sub(atts_done) <= (*tupdesc).natts);
                if OidIsValid(reltype) {
                    /* can this fail? */
                    add_object_address(
                        RelationRelationId as Oid,
                        reltype,
                        (attnum as c_int).wrapping_sub(atts_done),
                        (*context).addrs,
                    );
                }
                return;
            }
            /* Nothing to do; function's result type is handled elsewhere */
            return;
        }
        atts_done = atts_done.wrapping_add((*rtfunc).funccolcount);
    });

    /* If we get here, must be looking for the ordinality column */
    if (*rte).funcordinality && attnum as c_int == atts_done.wrapping_add(1) {
        return;
    }

    /* this probably can't happen ... */
    ereport!(
        ERROR,
        errcode(ERRCODE_UNDEFINED_COLUMN),
        errmsg!(
            "column %d of relation \"%s\" does not exist",
            attnum as c_int,
            (*(*rte).eref).aliasname
        )
    );
}

/*
 * find_temp_object - search an array of dependency references for temp objects
 *
 * Scan an ObjectAddresses array for references to temporary objects (objects
 * in temporary namespaces), ignoring those in our own temp namespace if
 * local_temp_okay is true.  If one is found, return true after storing its
 * address in *foundobj.
 *
 * Current callers only use this to deliver helpful notices, so reporting
 * one such object seems sufficient.  We return the first one, which should
 * be a stable result for a given query since it depends only on the order
 * in which this module searches query trees.  (However, it's important to
 * call this before de-duplicating the objects, else OID order would affect
 * the result.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_temp_object(
    addrs: *const pg_sys::ObjectAddresses,
    local_temp_okay: bool,
    foundobj: *mut ObjectAddress,
) -> bool {
    let addrs = addrs as *const ObjectAddresses;
    let mut i: c_int = 0;
    while i < (*addrs).numrefs {
        let thisobj: *const ObjectAddress = (*addrs).refs.offset(i as isize);
        let objnamespace: Oid;

        /*
         * Use get_object_namespace() to see if this object belongs to a
         * schema.  If not, we can skip it.
         */
        objnamespace = get_object_namespace(thisobj);

        /*
         * If the object is in a temporary namespace, complain, except if
         * local_temp_okay and it's our own temp namespace.
         */
        if OidIsValid(objnamespace)
            && isAnyTempNamespace(objnamespace)
            && !(local_temp_okay && isTempNamespace(objnamespace))
        {
            *foundobj = *thisobj;
            return true;
        }
        i += 1;
    }
    false
}

/*
 * query_uses_temp_object - convenience wrapper for find_temp_object
 *
 * If the Query includes any use of a temporary object, fill *temp_object
 * with the address of one such object and return true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_uses_temp_object(
    query: *mut Query,
    temp_object: *mut ObjectAddress,
) -> bool {
    let result: bool;
    let addrs: *mut pg_sys::ObjectAddresses;

    addrs = new_object_addresses();

    /* Collect all dependencies from the Query */
    collectDependenciesOfExpr(addrs, query as *mut Node, null_mut());

    /* Look for one that is temp */
    result = find_temp_object(addrs, false, temp_object);

    free_object_addresses(addrs);

    result
}

/*
 * Given an array of dependency references, eliminate any duplicates.
 */
unsafe fn eliminate_duplicate_dependencies(addrs: *mut ObjectAddresses) {
    let mut priorobj: *mut ObjectAddress;
    let mut oldref: c_int;
    let mut newrefs: c_int;

    /*
     * We can't sort if the array has "extra" data, because there's no way to
     * keep it in sync.  Fortunately that combination of features is not
     * needed.
     */
    Assert!((*addrs).extras.is_null());

    if (*addrs).numrefs <= 1 {
        return; /* nothing to do */
    }

    /* Sort the refs so that duplicates are adjacent */
    qsort(
        (*addrs).refs,
        (*addrs).numrefs as usize,
        size_of::<ObjectAddress>(),
        object_address_comparator,
    );

    /* Remove dups */
    priorobj = (*addrs).refs;
    newrefs = 1;
    oldref = 1;
    while oldref < (*addrs).numrefs {
        let thisobj: *mut ObjectAddress = (*addrs).refs.offset(oldref as isize);

        if (*priorobj).classId == (*thisobj).classId && (*priorobj).objectId == (*thisobj).objectId
        {
            if (*priorobj).objectSubId == (*thisobj).objectSubId {
                oldref += 1;
                continue; /* identical, so drop thisobj */
            }

            /*
             * If we have a whole-object reference and a reference to a part
             * of the same object, we don't need the whole-object reference
             * (for example, we don't need to reference both table foo and
             * column foo.bar).  The whole-object reference will always appear
             * first in the sorted list.
             */
            if (*priorobj).objectSubId == 0 {
                /* replace whole ref with partial */
                (*priorobj).objectSubId = (*thisobj).objectSubId;
                oldref += 1;
                continue;
            }
        }
        /* Not identical, so add thisobj to output set */
        priorobj = priorobj.add(1);
        *priorobj = *thisobj;
        newrefs += 1;
        oldref += 1;
    }

    (*addrs).numrefs = newrefs;
}

/*
 * qsort comparator for ObjectAddress items
 */
unsafe extern "C" fn object_address_comparator(a: *const c_void, b: *const c_void) -> c_int {
    let obja: *const ObjectAddress = a as *const ObjectAddress;
    let objb: *const ObjectAddress = b as *const ObjectAddress;

    /*
     * Primary sort key is OID descending.  Most of the time, this will result
     * in putting newer objects before older ones, which is likely to be the
     * right order to delete in.
     */
    if (*obja).objectId > (*objb).objectId {
        return -1;
    }
    if (*obja).objectId < (*objb).objectId {
        return 1;
    }

    /*
     * Next sort on catalog ID, in case identical OIDs appear in different
     * catalogs.  Sort direction is pretty arbitrary here.
     */
    if (*obja).classId < (*objb).classId {
        return -1;
    }
    if (*obja).classId > (*objb).classId {
        return 1;
    }

    /*
     * Last, sort on object subId.
     *
     * We sort the subId as an unsigned int so that 0 (the whole object) will
     * come first.  This is essential for eliminate_duplicate_dependencies,
     * and is also the best order for findDependentObjects.
     */
    if ((*obja).objectSubId as c_uint) < ((*objb).objectSubId as c_uint) {
        return -1;
    }
    if ((*obja).objectSubId as c_uint) > ((*objb).objectSubId as c_uint) {
        return 1;
    }
    0
}

/*
 * Routines for handling an expansible array of ObjectAddress items.
 *
 * new_object_addresses: create a new ObjectAddresses array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn new_object_addresses() -> *mut pg_sys::ObjectAddresses {
    let addrs: *mut ObjectAddresses;

    addrs = palloc_object::<ObjectAddresses>();

    (*addrs).numrefs = 0;
    (*addrs).maxrefs = 32;
    (*addrs).refs = palloc_array::<ObjectAddress>((*addrs).maxrefs as Size);
    (*addrs).extras = null_mut(); /* until/unless needed */

    addrs as *mut pg_sys::ObjectAddresses
}

/*
 * Add an entry to an ObjectAddresses array.
 */
unsafe fn add_object_address(
    classId: Oid,
    objectId: Oid,
    subId: int32,
    addrs: *mut ObjectAddresses,
) {
    let item: *mut ObjectAddress;

    /* enlarge array if needed */
    if (*addrs).numrefs >= (*addrs).maxrefs {
        (*addrs).maxrefs = (*addrs).maxrefs.wrapping_mul(2);
        (*addrs).refs = repalloc(
            (*addrs).refs.cast::<c_void>(),
            ((*addrs).maxrefs as Size).wrapping_mul(size_of::<ObjectAddress>()),
        ) as *mut ObjectAddress;
        Assert!((*addrs).extras.is_null());
    }
    /* record this item */
    item = (*addrs).refs.offset((*addrs).numrefs as isize);
    (*item).classId = classId;
    (*item).objectId = objectId;
    (*item).objectSubId = subId;
    (*addrs).numrefs += 1;
}

/*
 * Add an entry to an ObjectAddresses array.
 *
 * As above, but specify entry exactly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_exact_object_address(
    object: *const ObjectAddress,
    addrs: *mut pg_sys::ObjectAddresses,
) {
    let addrs = addrs as *mut ObjectAddresses;
    let item: *mut ObjectAddress;

    /* enlarge array if needed */
    if (*addrs).numrefs >= (*addrs).maxrefs {
        (*addrs).maxrefs = (*addrs).maxrefs.wrapping_mul(2);
        (*addrs).refs = repalloc(
            (*addrs).refs.cast::<c_void>(),
            ((*addrs).maxrefs as Size).wrapping_mul(size_of::<ObjectAddress>()),
        ) as *mut ObjectAddress;
        Assert!((*addrs).extras.is_null());
    }
    /* record this item */
    item = (*addrs).refs.offset((*addrs).numrefs as isize);
    *item = *object;
    (*addrs).numrefs += 1;
}

/*
 * Add an entry to an ObjectAddresses array.
 *
 * As above, but specify entry exactly and provide some "extra" data too.
 */
unsafe fn add_exact_object_address_extra(
    object: *const ObjectAddress,
    extra: *const ObjectAddressExtra,
    addrs: *mut ObjectAddresses,
) {
    let item: *mut ObjectAddress;
    let itemextra: *mut ObjectAddressExtra;

    /* allocate extra space if first time */
    if (*addrs).extras.is_null() {
        (*addrs).extras =
            palloc(((*addrs).maxrefs as Size).wrapping_mul(size_of::<ObjectAddressExtra>()))
                as *mut ObjectAddressExtra;
    }

    /* enlarge array if needed */
    if (*addrs).numrefs >= (*addrs).maxrefs {
        (*addrs).maxrefs = (*addrs).maxrefs.wrapping_mul(2);
        (*addrs).refs = repalloc(
            (*addrs).refs.cast::<c_void>(),
            ((*addrs).maxrefs as Size).wrapping_mul(size_of::<ObjectAddress>()),
        ) as *mut ObjectAddress;
        (*addrs).extras = repalloc(
            (*addrs).extras.cast::<c_void>(),
            ((*addrs).maxrefs as Size).wrapping_mul(size_of::<ObjectAddressExtra>()),
        ) as *mut ObjectAddressExtra;
    }
    /* record this item */
    item = (*addrs).refs.offset((*addrs).numrefs as isize);
    *item = *object;
    itemextra = (*addrs).extras.offset((*addrs).numrefs as isize);
    *itemextra = *extra;
    (*addrs).numrefs += 1;
}

/*
 * Test whether an object is present in an ObjectAddresses array.
 *
 * We return "true" if object is a subobject of something in the array, too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn object_address_present(
    object: *const ObjectAddress,
    addrs: *const pg_sys::ObjectAddresses,
) -> bool {
    let addrs = addrs as *const ObjectAddresses;
    let mut i: c_int;

    i = (*addrs).numrefs - 1;
    while i >= 0 {
        let thisobj: *const ObjectAddress = (*addrs).refs.offset(i as isize);

        if (*object).classId == (*thisobj).classId && (*object).objectId == (*thisobj).objectId {
            if (*object).objectSubId == (*thisobj).objectSubId || (*thisobj).objectSubId == 0 {
                return true;
            }
        }
        i -= 1;
    }

    false
}

/*
 * As above, except that if the object is present then also OR the given
 * flags into its associated extra data (which must exist).
 */
unsafe fn object_address_present_add_flags(
    object: *const ObjectAddress,
    flags: c_int,
    addrs: *mut ObjectAddresses,
) -> bool {
    let mut result: bool = false;
    let mut i: c_int;

    i = (*addrs).numrefs - 1;
    while i >= 0 {
        let thisobj: *mut ObjectAddress = (*addrs).refs.offset(i as isize);

        if (*object).classId == (*thisobj).classId && (*object).objectId == (*thisobj).objectId {
            if (*object).objectSubId == (*thisobj).objectSubId {
                let thisextra: *mut ObjectAddressExtra = (*addrs).extras.offset(i as isize);

                (*thisextra).flags |= flags;
                result = true;
            } else if (*thisobj).objectSubId == 0 {
                /*
                 * We get here if we find a need to delete a column after
                 * having already decided to drop its whole table.  Obviously
                 * we no longer need to drop the subobject, so report that we
                 * found the subobject in the array.  But don't plaster its
                 * flags on the whole object.
                 */
                result = true;
            } else if (*object).objectSubId == 0 {
                /*
                 * We get here if we find a need to delete a whole table after
                 * having already decided to drop one of its columns.  We
                 * can't report that the whole object is in the array, but we
                 * should mark the subobject with the whole object's flags.
                 *
                 * It might seem attractive to physically delete the column's
                 * array entry, or at least mark it as no longer needing
                 * separate deletion.  But that could lead to, e.g., dropping
                 * the column's datatype before we drop the table, which does
                 * not seem like a good idea.  This is a very rare situation
                 * in practice, so we just take the hit of doing a separate
                 * DROP COLUMN action even though we know we're gonna delete
                 * the table later.
                 *
                 * What we can do, though, is mark this as a subobject so that
                 * we don't report it separately, which is confusing because
                 * it's unpredictable whether it happens or not.  But do so
                 * only if flags != 0 (flags == 0 is a read-only probe).
                 *
                 * Because there could be other subobjects of this object in
                 * the array, this case means we always have to loop through
                 * the whole array; we cannot exit early on a match.
                 */
                let thisextra: *mut ObjectAddressExtra = (*addrs).extras.offset(i as isize);

                if flags != 0 {
                    (*thisextra).flags |= flags | DEPFLAG_SUBOBJECT;
                }
            }
        }
        i -= 1;
    }

    result
}

/*
 * Similar to above, except we search an ObjectAddressStack.
 */
unsafe fn stack_address_present_add_flags(
    object: *const ObjectAddress,
    flags: c_int,
    stack: *mut ObjectAddressStack,
) -> bool {
    let mut result: bool = false;
    let mut stackptr: *mut ObjectAddressStack;

    stackptr = stack;
    while !stackptr.is_null() {
        let thisobj: *const ObjectAddress = (*stackptr).object;

        if (*object).classId == (*thisobj).classId && (*object).objectId == (*thisobj).objectId {
            if (*object).objectSubId == (*thisobj).objectSubId {
                (*stackptr).flags |= flags;
                result = true;
            } else if (*thisobj).objectSubId == 0 {
                /*
                 * We're visiting a column with whole table already on stack.
                 * As in object_address_present_add_flags(), we can skip
                 * further processing of the subobject, but we don't want to
                 * propagate flags for the subobject to the whole object.
                 */
                result = true;
            } else if (*object).objectSubId == 0 {
                /*
                 * We're visiting a table with column already on stack.  As in
                 * object_address_present_add_flags(), we should propagate
                 * flags for the whole object to each of its subobjects.
                 */
                if flags != 0 {
                    (*stackptr).flags |= flags | DEPFLAG_SUBOBJECT;
                }
            }
        }
        stackptr = (*stackptr).next;
    }

    result
}

/*
 * Record multiple dependencies from an ObjectAddresses array, after first
 * removing any duplicates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_object_address_dependencies(
    depender: *const ObjectAddress,
    referenced: *mut pg_sys::ObjectAddresses,
    behavior: DependencyType,
) {
    let referenced = referenced as *mut ObjectAddresses;
    eliminate_duplicate_dependencies(referenced);
    recordMultipleDependencies(
        depender,
        (*referenced).refs,
        (*referenced).numrefs,
        behavior,
    );
}

/*
 * Sort the items in an ObjectAddresses array.
 *
 * The major sort key is OID-descending, so that newer objects will be listed
 * first in most cases.  This is primarily useful for ensuring stable outputs
 * from regression tests; it's not recommended if the order of the objects is
 * determined by user input, such as the order of targets in a DROP command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sort_object_addresses(addrs: *mut pg_sys::ObjectAddresses) {
    let addrs = addrs as *mut ObjectAddresses;
    if (*addrs).numrefs > 1 {
        qsort(
            (*addrs).refs,
            (*addrs).numrefs as usize,
            size_of::<ObjectAddress>(),
            object_address_comparator,
        );
    }
}

/*
 * Clean up when done with an ObjectAddresses array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_object_addresses(addrs: *mut pg_sys::ObjectAddresses) {
    let addrs = addrs as *mut ObjectAddresses;
    pfree((*addrs).refs.cast::<c_void>());
    if !(*addrs).extras.is_null() {
        pfree((*addrs).extras.cast::<c_void>());
    }
    pfree(addrs.cast::<c_void>());
}

/*
 * delete initial ACL for extension objects
 */
unsafe fn DeleteInitPrivs(object: *const ObjectAddress) {
    let relation: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let nkeys: c_int;
    let scan: SysScanDesc;
    let mut oldtuple: HeapTuple;

    relation = table_open(InitPrivsRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_init_privs_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).objectId),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_init_privs_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*object).classId),
    );
    if (*object).objectSubId != 0 {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_init_privs_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum((*object).objectSubId),
        );
        nkeys = 3;
    } else {
        nkeys = 2;
    }

    scan = systable_beginscan(
        relation,
        InitPrivsObjIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        oldtuple = systable_getnext(scan);
        if !HeapTupleIsValid(oldtuple) {
            break;
        }
        CatalogTupleDelete(relation, &raw mut (*oldtuple).t_self);
    }

    systable_endscan(scan);

    table_close(relation, RowExclusiveLock);
}
