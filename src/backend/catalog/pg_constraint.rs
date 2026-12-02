/*-------------------------------------------------------------------------
 *
 * pg_constraint.rs
 *	  routines to support manipulation of the pg_constraint relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_constraint.rs
 *
 * Ported from pg_constraint.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(CreateConstraintEntry(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));
pg_check_decl!(ConstraintNameIsUsed(_, _, _));
pg_check_decl!(ConstraintNameExists(_, _));
pg_check_decl!(ChooseConstraintName(_, _, _, _, _));
pg_check_decl!(findNotNullConstraintAttnum(_, _));
pg_check_decl!(findNotNullConstraint(_, _));
pg_check_decl!(findDomainNotNullConstraint(_));
pg_check_decl!(extractNotNullColumn(_));
pg_check_decl!(AdjustNotNullInheritance(_, _, _, _, _, _));
pg_check_decl!(RelationGetNotNullConstraints(_, _, _));
pg_check_decl!(RemoveConstraintById(_));
pg_check_decl!(RenameConstraintById(_, _));
pg_check_decl!(AlterConstraintNamespaces(_, _, _, _, _));
pg_check_decl!(ConstraintSetParentConstraint(_, _, _));
pg_check_decl!(get_relation_constraint_oid(_, _, _));
pg_check_decl!(get_relation_constraint_attnos(_, _, _, _));
pg_check_decl!(get_relation_idx_constraint_oid(_, _));
pg_check_decl!(get_domain_constraint_oid(_, _, _));
pg_check_decl!(get_primary_key_attnos(_, _, _));
pg_check_decl!(DeconstructFkConstraintRow(_, _, _, _, _, _, _, _, _));
pg_check_decl!(FindFKPeriodOpers(_, _, _, _));
pg_check_decl!(check_functional_grouping(_, _, _, _, _));

/*
 * CreateConstraintEntry
 *	Create a constraint table entry.
 *
 * Subsidiary records (such as triggers or indexes to implement the
 * constraint) are *not* created here.  But we do make dependency links
 * from the constraint to the things it depends on.
 *
 * The new constraint's OID is returned.
 *
 * NB: Caller is responsible for ensuring the user has USAGE on all types
 * conExpr depends on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateConstraintEntry(
    constraintName: *const c_char,
    constraintNamespace: Oid,
    constraintType: c_char,
    isDeferrable: bool,
    isDeferred: bool,
    isEnforced: bool,
    isValidated: bool,
    parentConstrId: Oid,
    relId: Oid,
    constraintKey: *const int16,
    constraintNKeys: c_int,
    constraintNTotalKeys: c_int,
    domainId: Oid,
    indexRelId: Oid,
    foreignRelId: Oid,
    foreignKey: *const int16,
    pfEqOp: *const Oid,
    ppEqOp: *const Oid,
    ffEqOp: *const Oid,
    foreignNKeys: c_int,
    foreignUpdateType: c_char,
    foreignDeleteType: c_char,
    fkDeleteSetCols: *const int16,
    numFkDeleteSetCols: c_int,
    foreignMatchType: c_char,
    exclOp: *const Oid,
    conExpr: *mut Node,
    conBin: *const c_char,
    conIsLocal: bool,
    conInhCount: int16,
    conNoInherit: bool,
    conPeriod: bool,
    is_internal: bool,
) -> Oid {
    let conDesc: Relation;
    let conOid: Oid;
    let tup: HeapTuple;
    let mut nulls: [bool; Natts_pg_constraint as usize] = [false; Natts_pg_constraint as usize]; /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_constraint as usize] = [0; Natts_pg_constraint as usize]; /* uninitialized in the C */
    let conkeyArray: *mut ArrayType;
    let confkeyArray: *mut ArrayType;
    let conpfeqopArray: *mut ArrayType;
    let conppeqopArray: *mut ArrayType;
    let conffeqopArray: *mut ArrayType;
    let conexclopArray: *mut ArrayType;
    let confdelsetcolsArray: *mut ArrayType;
    let mut cname = MaybeUninit::<NameData>::uninit();
    let mut i: c_int;
    let mut conobject = MaybeUninit::<ObjectAddress>::uninit();
    let addrs_auto: *mut ObjectAddresses;
    let addrs_normal: *mut ObjectAddresses;

    /* Only CHECK or FOREIGN KEY constraint can be not enforced */
    Assert!(
        isEnforced
            || constraintType as c_int == CONSTRAINT_CHECK as c_int
            || constraintType as c_int == CONSTRAINT_FOREIGN as c_int
    );
    /* NOT ENFORCED constraint must be NOT VALID */
    Assert!(isEnforced || !isValidated);

    conDesc = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    Assert!(!constraintName.is_null());
    namestrcpy(cname.as_mut_ptr(), constraintName);

    /*
     * Convert C arrays into Postgres arrays.
     */
    if constraintNKeys > 0 {
        let conkey: *mut Datum;

        /* int * size_t is computed in size_t */
        conkey = palloc((constraintNKeys as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        i = 0;
        while i < constraintNKeys {
            *conkey.offset(i as isize) = Int16GetDatum(*constraintKey.offset(i as isize));
            i += 1;
        }
        conkeyArray = construct_array_builtin(conkey, constraintNKeys, INT2OID as Oid);
    } else {
        conkeyArray = null_mut();
    }

    if foreignNKeys > 0 {
        let fkdatums: *mut Datum;
        let nkeys: c_int = Max(foreignNKeys, numFkDeleteSetCols);

        /* int * size_t is computed in size_t */
        fkdatums = palloc((nkeys as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        i = 0;
        while i < foreignNKeys {
            *fkdatums.offset(i as isize) = Int16GetDatum(*foreignKey.offset(i as isize));
            i += 1;
        }
        confkeyArray = construct_array_builtin(fkdatums, foreignNKeys, INT2OID as Oid);
        i = 0;
        while i < foreignNKeys {
            *fkdatums.offset(i as isize) = ObjectIdGetDatum(*pfEqOp.offset(i as isize));
            i += 1;
        }
        conpfeqopArray = construct_array_builtin(fkdatums, foreignNKeys, OIDOID as Oid);
        i = 0;
        while i < foreignNKeys {
            *fkdatums.offset(i as isize) = ObjectIdGetDatum(*ppEqOp.offset(i as isize));
            i += 1;
        }
        conppeqopArray = construct_array_builtin(fkdatums, foreignNKeys, OIDOID as Oid);
        i = 0;
        while i < foreignNKeys {
            *fkdatums.offset(i as isize) = ObjectIdGetDatum(*ffEqOp.offset(i as isize));
            i += 1;
        }
        conffeqopArray = construct_array_builtin(fkdatums, foreignNKeys, OIDOID as Oid);

        if numFkDeleteSetCols > 0 {
            i = 0;
            while i < numFkDeleteSetCols {
                *fkdatums.offset(i as isize) = Int16GetDatum(*fkDeleteSetCols.offset(i as isize));
                i += 1;
            }
            confdelsetcolsArray =
                construct_array_builtin(fkdatums, numFkDeleteSetCols, INT2OID as Oid);
        } else {
            confdelsetcolsArray = null_mut();
        }
    } else {
        confkeyArray = null_mut();
        conpfeqopArray = null_mut();
        conppeqopArray = null_mut();
        conffeqopArray = null_mut();
        confdelsetcolsArray = null_mut();
    }

    if !exclOp.is_null() {
        let opdatums: *mut Datum;

        /* int * size_t is computed in size_t */
        opdatums = palloc((constraintNKeys as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        i = 0;
        while i < constraintNKeys {
            *opdatums.offset(i as isize) = ObjectIdGetDatum(*exclOp.offset(i as isize));
            i += 1;
        }
        conexclopArray = construct_array_builtin(opdatums, constraintNKeys, OIDOID as Oid);
    } else {
        conexclopArray = null_mut();
    }

    /* initialize nulls and values */
    i = 0;
    while i < Natts_pg_constraint {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum;
        i += 1;
    }

    conOid = GetNewOidWithIndex(
        conDesc,
        ConstraintOidIndexId as Oid,
        Anum_pg_constraint_oid as AttrNumber,
    );
    values[(Anum_pg_constraint_oid - 1) as usize] = ObjectIdGetDatum(conOid);
    values[(Anum_pg_constraint_conname - 1) as usize] = NameGetDatum(cname.as_ptr());
    values[(Anum_pg_constraint_connamespace - 1) as usize] = ObjectIdGetDatum(constraintNamespace);
    values[(Anum_pg_constraint_contype - 1) as usize] = CharGetDatum(constraintType);
    values[(Anum_pg_constraint_condeferrable - 1) as usize] = BoolGetDatum(isDeferrable);
    values[(Anum_pg_constraint_condeferred - 1) as usize] = BoolGetDatum(isDeferred);
    values[(Anum_pg_constraint_conenforced - 1) as usize] = BoolGetDatum(isEnforced);
    values[(Anum_pg_constraint_convalidated - 1) as usize] = BoolGetDatum(isValidated);
    values[(Anum_pg_constraint_conrelid - 1) as usize] = ObjectIdGetDatum(relId);
    values[(Anum_pg_constraint_contypid - 1) as usize] = ObjectIdGetDatum(domainId);
    values[(Anum_pg_constraint_conindid - 1) as usize] = ObjectIdGetDatum(indexRelId);
    values[(Anum_pg_constraint_conparentid - 1) as usize] = ObjectIdGetDatum(parentConstrId);
    values[(Anum_pg_constraint_confrelid - 1) as usize] = ObjectIdGetDatum(foreignRelId);
    values[(Anum_pg_constraint_confupdtype - 1) as usize] = CharGetDatum(foreignUpdateType);
    values[(Anum_pg_constraint_confdeltype - 1) as usize] = CharGetDatum(foreignDeleteType);
    values[(Anum_pg_constraint_confmatchtype - 1) as usize] = CharGetDatum(foreignMatchType);
    values[(Anum_pg_constraint_conislocal - 1) as usize] = BoolGetDatum(conIsLocal);
    values[(Anum_pg_constraint_coninhcount - 1) as usize] = Int16GetDatum(conInhCount);
    values[(Anum_pg_constraint_connoinherit - 1) as usize] = BoolGetDatum(conNoInherit);
    values[(Anum_pg_constraint_conperiod - 1) as usize] = BoolGetDatum(conPeriod);

    if !conkeyArray.is_null() {
        values[(Anum_pg_constraint_conkey - 1) as usize] = PointerGetDatum(conkeyArray);
    } else {
        nulls[(Anum_pg_constraint_conkey - 1) as usize] = true;
    }

    if !confkeyArray.is_null() {
        values[(Anum_pg_constraint_confkey - 1) as usize] = PointerGetDatum(confkeyArray);
    } else {
        nulls[(Anum_pg_constraint_confkey - 1) as usize] = true;
    }

    if !conpfeqopArray.is_null() {
        values[(Anum_pg_constraint_conpfeqop - 1) as usize] = PointerGetDatum(conpfeqopArray);
    } else {
        nulls[(Anum_pg_constraint_conpfeqop - 1) as usize] = true;
    }

    if !conppeqopArray.is_null() {
        values[(Anum_pg_constraint_conppeqop - 1) as usize] = PointerGetDatum(conppeqopArray);
    } else {
        nulls[(Anum_pg_constraint_conppeqop - 1) as usize] = true;
    }

    if !conffeqopArray.is_null() {
        values[(Anum_pg_constraint_conffeqop - 1) as usize] = PointerGetDatum(conffeqopArray);
    } else {
        nulls[(Anum_pg_constraint_conffeqop - 1) as usize] = true;
    }

    if !confdelsetcolsArray.is_null() {
        values[(Anum_pg_constraint_confdelsetcols - 1) as usize] =
            PointerGetDatum(confdelsetcolsArray);
    } else {
        nulls[(Anum_pg_constraint_confdelsetcols - 1) as usize] = true;
    }

    if !conexclopArray.is_null() {
        values[(Anum_pg_constraint_conexclop - 1) as usize] = PointerGetDatum(conexclopArray);
    } else {
        nulls[(Anum_pg_constraint_conexclop - 1) as usize] = true;
    }

    if !conBin.is_null() {
        values[(Anum_pg_constraint_conbin - 1) as usize] = CStringGetTextDatum(conBin);
    } else {
        nulls[(Anum_pg_constraint_conbin - 1) as usize] = true;
    }

    tup = heap_form_tuple(RelationGetDescr(conDesc), values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(conDesc, tup);

    ObjectAddressSet(conobject.as_mut_ptr(), ConstraintRelationId as Oid, conOid);

    table_close(conDesc, RowExclusiveLock);

    /* Handle set of auto dependencies */
    addrs_auto = new_object_addresses();

    if OidIsValid(relId) {
        /*
         * Register auto dependency from constraint to owning relation, or to
         * specific column(s) if any are mentioned.
         */
        let mut relobject = MaybeUninit::<ObjectAddress>::uninit();

        if constraintNTotalKeys > 0 {
            i = 0;
            while i < constraintNTotalKeys {
                ObjectAddressSubSet(
                    relobject.as_mut_ptr(),
                    RelationRelationId as Oid,
                    relId,
                    *constraintKey.offset(i as isize) as int32,
                );
                add_exact_object_address(relobject.as_ptr(), addrs_auto);
                i += 1;
            }
        } else {
            ObjectAddressSet(relobject.as_mut_ptr(), RelationRelationId as Oid, relId);
            add_exact_object_address(relobject.as_ptr(), addrs_auto);
        }
    }

    if OidIsValid(domainId) {
        /*
         * Register auto dependency from constraint to owning domain
         */
        let mut domobject = MaybeUninit::<ObjectAddress>::uninit();

        ObjectAddressSet(domobject.as_mut_ptr(), TypeRelationId as Oid, domainId);
        add_exact_object_address(domobject.as_ptr(), addrs_auto);
    }

    record_object_address_dependencies(conobject.as_ptr(), addrs_auto, DEPENDENCY_AUTO);
    free_object_addresses(addrs_auto);

    /* Handle set of normal dependencies */
    addrs_normal = new_object_addresses();

    if OidIsValid(foreignRelId) {
        /*
         * Register normal dependency from constraint to foreign relation, or
         * to specific column(s) if any are mentioned.
         */
        let mut relobject = MaybeUninit::<ObjectAddress>::uninit();

        if foreignNKeys > 0 {
            i = 0;
            while i < foreignNKeys {
                ObjectAddressSubSet(
                    relobject.as_mut_ptr(),
                    RelationRelationId as Oid,
                    foreignRelId,
                    *foreignKey.offset(i as isize) as int32,
                );
                add_exact_object_address(relobject.as_ptr(), addrs_normal);
                i += 1;
            }
        } else {
            ObjectAddressSet(
                relobject.as_mut_ptr(),
                RelationRelationId as Oid,
                foreignRelId,
            );
            add_exact_object_address(relobject.as_ptr(), addrs_normal);
        }
    }

    if OidIsValid(indexRelId) && constraintType as c_int == CONSTRAINT_FOREIGN as c_int {
        /*
         * Register normal dependency on the unique index that supports a
         * foreign-key constraint.  (Note: for indexes associated with unique
         * or primary-key constraints, the dependency runs the other way, and
         * is not made here.)
         */
        let mut relobject = MaybeUninit::<ObjectAddress>::uninit();

        ObjectAddressSet(
            relobject.as_mut_ptr(),
            RelationRelationId as Oid,
            indexRelId,
        );
        add_exact_object_address(relobject.as_ptr(), addrs_normal);
    }

    if foreignNKeys > 0 {
        /*
         * Register normal dependencies on the equality operators that support
         * a foreign-key constraint.  If the PK and FK types are the same then
         * all three operators for a column are the same; otherwise they are
         * different.
         */
        let mut oprobject = MaybeUninit::<ObjectAddress>::uninit();

        (*oprobject.as_mut_ptr()).classId = OperatorRelationId as Oid;
        (*oprobject.as_mut_ptr()).objectSubId = 0;

        i = 0;
        while i < foreignNKeys {
            (*oprobject.as_mut_ptr()).objectId = *pfEqOp.offset(i as isize);
            add_exact_object_address(oprobject.as_ptr(), addrs_normal);
            if *ppEqOp.offset(i as isize) != *pfEqOp.offset(i as isize) {
                (*oprobject.as_mut_ptr()).objectId = *ppEqOp.offset(i as isize);
                add_exact_object_address(oprobject.as_ptr(), addrs_normal);
            }
            if *ffEqOp.offset(i as isize) != *pfEqOp.offset(i as isize) {
                (*oprobject.as_mut_ptr()).objectId = *ffEqOp.offset(i as isize);
                add_exact_object_address(oprobject.as_ptr(), addrs_normal);
            }
            i += 1;
        }
    }

    record_object_address_dependencies(conobject.as_ptr(), addrs_normal, DEPENDENCY_NORMAL);
    free_object_addresses(addrs_normal);

    /*
     * We don't bother to register dependencies on the exclusion operators of
     * an exclusion constraint.  We assume they are members of the opclass
     * supporting the index, so there's an indirect dependency via that. (This
     * would be pretty dicey for cross-type operators, but exclusion operators
     * can never be cross-type.)
     */

    if !conExpr.is_null() {
        /*
         * Register dependencies from constraint to objects mentioned in CHECK
         * expression.
         */
        recordDependencyOnSingleRelExpr(
            conobject.as_ptr(),
            conExpr,
            relId,
            DEPENDENCY_NORMAL,
            DEPENDENCY_NORMAL,
            false,
        );
    }

    /* Post creation hook for new constraint */
    InvokeObjectPostCreateHookArg(ConstraintRelationId as Oid, conOid, 0, is_internal);

    conOid
}

/*
 * Test whether given name is currently used as a constraint name
 * for the given object (relation or domain).
 *
 * This is used to decide whether to accept a user-specified constraint name.
 * It is deliberately not the same test as ChooseConstraintName uses to decide
 * whether an auto-generated name is OK: here, we will allow it unless there
 * is an identical constraint name in use *on the same object*.
 *
 * NB: Caller should hold exclusive lock on the given object, else
 * this test can be fooled by concurrent additions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConstraintNameIsUsed(
    conCat: ConstraintCategory,
    objId: Oid,
    conname: *const c_char,
) -> bool {
    let found: bool;
    let conDesc: Relation;
    let conscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();

    conDesc = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(if conCat == CONSTRAINT_RELATION {
            objId
        } else {
            InvalidOid
        }),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(if conCat == CONSTRAINT_DOMAIN {
            objId
        } else {
            InvalidOid
        }),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(conname),
    );

    conscan = systable_beginscan(
        conDesc,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    found = HeapTupleIsValid(systable_getnext(conscan));

    systable_endscan(conscan);
    table_close(conDesc, AccessShareLock);

    found
}

/*
 * Does any constraint of the given name exist in the given namespace?
 *
 * This is used for code that wants to match ChooseConstraintName's rule
 * that we should avoid autogenerating duplicate constraint names within a
 * namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConstraintNameExists(conname: *const c_char, namespaceid: Oid) -> bool {
    let found: bool;
    let conDesc: Relation;
    let conscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();

    conDesc = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(conname),
    );

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_connamespace as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(namespaceid),
    );

    conscan = systable_beginscan(
        conDesc,
        ConstraintNameNspIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    found = HeapTupleIsValid(systable_getnext(conscan));

    systable_endscan(conscan);
    table_close(conDesc, AccessShareLock);

    found
}

/*
 * Select a nonconflicting name for a new constraint.
 *
 * The objective here is to choose a name that is unique within the
 * specified namespace.  Postgres does not require this, but the SQL
 * spec does, and some apps depend on it.  Therefore we avoid choosing
 * default names that so conflict.
 *
 * name1, name2, and label are used the same way as for makeObjectName(),
 * except that the label can't be NULL; digits will be appended to the label
 * if needed to create a name that is unique within the specified namespace.
 * If the given label is empty, we only consider names that include at least
 * one added digit.
 *
 * 'others' can be a list of string names already chosen within the current
 * command (but not yet reflected into the catalogs); we will not choose
 * a duplicate of one of these either.
 *
 * Note: it is theoretically possible to get a collision anyway, if someone
 * else chooses the same name concurrently.  This is fairly unlikely to be
 * a problem in practice, especially if one is holding an exclusive lock on
 * the relation identified by name1.
 *
 * Returns a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ChooseConstraintName(
    name1: *const c_char,
    name2: *const c_char,
    label: *const c_char,
    namespaceid: Oid,
    others: *mut List,
) -> *mut c_char {
    let mut pass: c_int = 0;
    let mut conname: *mut c_char;
    let mut modlabel: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize]; /* uninitialized in the C */
    let conDesc: Relation;
    let mut conscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut found: bool;
    let mut l: *mut ListCell;

    conDesc = table_open(ConstraintRelationId as Oid, AccessShareLock);

    /* try the unmodified label first, unless it's empty */
    if *label.offset(0) != b'\0' as c_char {
        strlcpy(
            modlabel.as_mut_ptr(),
            label,
            size_of::<[c_char; NAMEDATALEN as usize]>() as _,
        );
    } else {
        pass += 1;
        snprintf!(
            modlabel.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>(),
            "%s%d",
            label,
            pass
        );
    }

    loop {
        conname = makeObjectName(name1, name2, modlabel.as_ptr());

        found = false;

        foreach!(l, others, {
            if strcmp(*lfirst(l) as *mut c_char, conname) == 0 {
                found = true;
                break;
            }
        });

        if !found {
            ScanKeyInit(
                skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
                Anum_pg_constraint_conname as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_NAMEEQ as RegProcedure,
                CStringGetDatum(conname),
            );

            ScanKeyInit(
                skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
                Anum_pg_constraint_connamespace as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(namespaceid),
            );

            conscan = systable_beginscan(
                conDesc,
                ConstraintNameNspIndexId as Oid,
                true,
                null_mut(),
                2,
                skey.as_mut_ptr().cast::<ScanKeyData>(),
            );

            found = HeapTupleIsValid(systable_getnext(conscan));

            systable_endscan(conscan);
        }

        if !found {
            break;
        }

        /* found a conflict, so try a new name component */
        pfree(conname.cast());
        pass += 1;
        snprintf!(
            modlabel.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>(),
            "%s%d",
            label,
            pass
        );
    }

    table_close(conDesc, AccessShareLock);

    conname
}

/*
 * Find and return a copy of the pg_constraint tuple that implements a
 * (possibly not valid) not-null constraint for the given column of the
 * given relation.  If no such constraint exists, return NULL.
 *
 * XXX This would be easier if we had pg_attribute.notnullconstr with the OID
 * of the constraint that implements the not-null constraint for that column.
 * I'm not sure it's worth the catalog bloat and de-normalization, however.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn findNotNullConstraintAttnum(relid: Oid, attnum: AttrNumber) -> HeapTuple {
    let pg_constraint: Relation;
    let mut conTup: HeapTuple;
    let mut retval: HeapTuple = null_mut();
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();

    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    loop {
        conTup = systable_getnext(scan);
        if !HeapTupleIsValid(conTup) {
            break;
        }
        let con: Form_pg_constraint = GETSTRUCT(conTup) as Form_pg_constraint;
        let conkey: AttrNumber;

        /*
         * We're looking for a NOTNULL constraint with the column we're
         * looking for as the sole element in conkey.
         */
        if (*con).contype as c_int != CONSTRAINT_NOTNULL as c_int {
            continue;
        }

        conkey = extractNotNullColumn(conTup);
        if conkey != attnum {
            continue;
        }

        /* Found it */
        retval = heap_copytuple(conTup);
        break;
    }

    systable_endscan(scan);
    table_close(pg_constraint, AccessShareLock);

    retval
}

/*
 * Find and return a copy of the pg_constraint tuple that implements a
 * (possibly not valid) not-null constraint for the given column of the
 * given relation.
 * If no such column or no such constraint exists, return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn findNotNullConstraint(relid: Oid, colname: *const c_char) -> HeapTuple {
    let attnum: AttrNumber;

    attnum = get_attnum(relid, colname);
    if attnum as c_int <= InvalidAttrNumber {
        return null_mut();
    }

    findNotNullConstraintAttnum(relid, attnum)
}

/*
 * Find and return the pg_constraint tuple that implements a validated
 * not-null constraint for the given domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn findDomainNotNullConstraint(typid: Oid) -> HeapTuple {
    let pg_constraint: Relation;
    let mut conTup: HeapTuple;
    let mut retval: HeapTuple = null_mut();
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();

    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(typid),
    );
    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );

    loop {
        conTup = systable_getnext(scan);
        if !HeapTupleIsValid(conTup) {
            break;
        }
        let con: Form_pg_constraint = GETSTRUCT(conTup) as Form_pg_constraint;

        /*
         * We're looking for a NOTNULL constraint that's marked validated.
         */
        if (*con).contype as c_int != CONSTRAINT_NOTNULL as c_int {
            continue;
        }
        if !(*con).convalidated {
            continue;
        }

        /* Found it */
        retval = heap_copytuple(conTup);
        break;
    }

    systable_endscan(scan);
    table_close(pg_constraint, AccessShareLock);

    retval
}

/*
 * Given a pg_constraint tuple for a not-null constraint, return the column
 * number it is for.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extractNotNullColumn(constrTup: HeapTuple) -> AttrNumber {
    pg_func!(extractNotNullColumn);
    let adatum: Datum;
    let arr: *mut ArrayType;

    /* only tuples for not-null constraints should be given */
    Assert!(
        (*(GETSTRUCT(constrTup) as Form_pg_constraint)).contype as c_int
            == CONSTRAINT_NOTNULL as c_int
    );

    adatum = SysCacheGetAttrNotNull(
        CONSTROID,
        constrTup,
        Anum_pg_constraint_conkey as AttrNumber,
    );
    arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
    if ARR_NDIM(arr) != 1
        || ARR_HASNULL(arr)
        || ARR_ELEMTYPE(arr) != INT2OID as Oid
        || *ARR_DIMS(arr).offset(0) != 1
    {
        elog!(ERROR, "conkey is not a 1-D smallint array");
    }

    /* We leak the detoasted datum, but we don't care */

    *(ARR_DATA_PTR(arr) as *mut AttrNumber).offset(0)
}

/*
 * AdjustNotNullInheritance
 *		Adjust inheritance status for a single not-null constraint
 *
 * If no not-null constraint is found for the column, return false.
 * Caller can create one.
 *
 * If a constraint exists but the connoinherit flag is not what the caller
 * wants, throw an error about the incompatibility.  If the desired
 * constraint is valid but the existing constraint is not valid, also
 * throw an error about that (the opposite case is acceptable).  If
 * the proposed constraint has a different name, also throw an error.
 *
 * If everything checks out, we adjust conislocal/coninhcount and return
 * true.  If is_local is true we flip conislocal true, or do nothing if
 * it's already true; otherwise we increment coninhcount by 1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AdjustNotNullInheritance(
    relid: Oid,
    attnum: AttrNumber,
    new_conname: *const c_char,
    is_local: bool,
    is_no_inherit: bool,
    is_notvalid: bool,
) -> bool {
    pg_func!(AdjustNotNullInheritance);
    let tup: HeapTuple;

    tup = findNotNullConstraintAttnum(relid, attnum);
    if HeapTupleIsValid(tup) {
        let pg_constraint: Relation;
        let conform: Form_pg_constraint;
        let mut changed: bool = false;

        pg_constraint = table_open(ConstraintRelationId as Oid, RowExclusiveLock);
        conform = GETSTRUCT(tup) as Form_pg_constraint;

        /*
         * If the NO INHERIT flag we're asked for doesn't match what the
         * existing constraint has, throw an error.
         */
        if is_no_inherit != (*conform).connoinherit {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot change NO INHERIT status of NOT NULL constraint \"%s\" on relation \"%s\"",
                    NameStr(&raw const (*conform).conname),
                    get_rel_name(relid)
                ),
                errhint!(
                    "You might need to make the existing constraint inheritable using %s.",
                    c"ALTER TABLE ... ALTER CONSTRAINT ... INHERIT"
                )
            );
        }

        /*
         * Throw an error if the existing constraint is NOT VALID and caller
         * wants a valid one.
         */
        if !is_notvalid && !(*conform).convalidated {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "incompatible NOT VALID constraint \"%s\" on relation \"%s\"",
                    NameStr(&raw const (*conform).conname),
                    get_rel_name(relid)
                ),
                errhint!(
                    "You might need to validate it using %s.",
                    c"ALTER TABLE ... VALIDATE CONSTRAINT"
                )
            );
        }

        /*
         * If, for a new constraint that is being defined locally (i.e., not
         * being passed down via inheritance), a name was specified, then
         * verify that the existing constraint has the same name.  Otherwise
         * throw an error.  Names of inherited constraints are ignored because
         * they are not directly user-specified, so matching is not important.
         */
        if is_local
            && !new_conname.is_null()
            && strcmp(new_conname, NameStr(&raw const (*conform).conname)) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot create not-null constraint \"%s\" on column \"%s\" of table \"%s\"",
                    new_conname,
                    get_attname(relid, attnum, false),
                    get_rel_name(relid)
                ),
                errdetail!(
                    "A not-null constraint named \"%s\" already exists for this column.",
                    NameStr(&raw const (*conform).conname)
                )
            );
        }

        if !is_local {
            if pg_add_s16_overflow((*conform).coninhcount, 1, &raw mut (*conform).coninhcount) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many inheritance parents")
                );
            }
            changed = true;
        } else if !(*conform).conislocal {
            (*conform).conislocal = true;
            changed = true;
        }

        if changed {
            CatalogTupleUpdate(pg_constraint, &raw mut (*tup).t_self, tup);
        }

        table_close(pg_constraint, RowExclusiveLock);

        return true;
    }

    false
}

/*
 * RelationGetNotNullConstraints
 *		Return the list of not-null constraints for the given rel
 *
 * Caller can request cooked constraints, or raw.
 *
 * This is seldom needed, so we just scan pg_constraint each time.
 *
 * 'include_noinh' determines whether to include NO INHERIT constraints or not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationGetNotNullConstraints(
    relid: Oid,
    cooked: bool,
    include_noinh: bool,
) -> *mut List {
    let mut notnulls: *mut List = NIL;
    let constrRel: Relation;
    let mut htup: HeapTuple;
    let conscan: SysScanDesc;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();

    constrRel = table_open(ConstraintRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    conscan = systable_beginscan(
        constrRel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        htup = systable_getnext(conscan);
        if !HeapTupleIsValid(htup) {
            break;
        }
        let conForm: Form_pg_constraint = GETSTRUCT(htup) as Form_pg_constraint;
        let colnum: AttrNumber;

        if (*conForm).contype as c_int != CONSTRAINT_NOTNULL as c_int {
            continue;
        }
        if (*conForm).connoinherit && !include_noinh {
            continue;
        }

        colnum = extractNotNullColumn(htup);

        if cooked {
            let cooked: *mut CookedConstraint;

            cooked = palloc_object::<CookedConstraint>();

            (*cooked).contype = CONSTR_NOTNULL;
            (*cooked).conoid = (*conForm).oid;
            (*cooked).name = pstrdup(NameStr(&raw const (*conForm).conname));
            (*cooked).attnum = colnum;
            (*cooked).expr = null_mut();
            (*cooked).is_enforced = true;
            (*cooked).skip_validation = !(*conForm).convalidated;
            (*cooked).is_local = true;
            (*cooked).inhcount = 0;
            (*cooked).is_no_inherit = (*conForm).connoinherit;

            notnulls = lappend(notnulls, cooked.cast());
        } else {
            let constr: *mut Constraint;

            constr = makeNode::<Constraint>(T_Constraint);
            (*constr).contype = CONSTR_NOTNULL;
            (*constr).conname = pstrdup(NameStr(&raw const (*conForm).conname));
            (*constr).deferrable = false;
            (*constr).initdeferred = false;
            (*constr).location = -1;
            (*constr).keys = list_make1(makeString(get_attname(relid, colnum, false)));
            (*constr).is_enforced = true;
            (*constr).skip_validation = !(*conForm).convalidated;
            (*constr).initially_valid = true;
            (*constr).is_no_inherit = (*conForm).connoinherit;
            notnulls = lappend(notnulls, constr.cast());
        }
    }

    systable_endscan(conscan);
    table_close(constrRel, AccessShareLock);

    notnulls
}

/*
 * Delete a single constraint record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveConstraintById(conId: Oid) {
    pg_func!(RemoveConstraintById);
    let conDesc: Relation;
    let tup: HeapTuple;
    let con: Form_pg_constraint;

    conDesc = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(conId));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for constraint %u", conId);
    }
    con = GETSTRUCT(tup) as Form_pg_constraint;

    /*
     * Special processing depending on what the constraint is for.
     */
    if OidIsValid((*con).conrelid) {
        let rel: Relation;

        /*
         * If the constraint is for a relation, open and exclusive-lock the
         * relation it's for.
         */
        rel = table_open((*con).conrelid, AccessExclusiveLock);

        /*
         * We need to update the relchecks count if it is a check constraint
         * being dropped.  This update will force backends to rebuild relcache
         * entries when we commit.
         */
        if (*con).contype as c_int == CONSTRAINT_CHECK as c_int {
            let pgrel: Relation;
            let relTup: HeapTuple;
            let classForm: Form_pg_class;

            pgrel = table_open(RelationRelationId as Oid, RowExclusiveLock);
            relTup = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum((*con).conrelid));
            if !HeapTupleIsValid(relTup) {
                elog!(
                    ERROR,
                    "cache lookup failed for relation %u",
                    (*con).conrelid
                );
            }
            classForm = GETSTRUCT(relTup) as Form_pg_class;

            if (*classForm).relchecks > 0 {
                /* relchecks > 0, so the decrement cannot wrap */
                (*classForm).relchecks -= 1;
            } else {
                /* should not happen */
                elog!(
                    WARNING,
                    "relation \"%s\" has relchecks = %d",
                    RelationGetRelationName(rel),
                    (*classForm).relchecks as c_int
                );
            }

            CatalogTupleUpdate(pgrel, &raw mut (*relTup).t_self, relTup);

            heap_freetuple(relTup);

            table_close(pgrel, RowExclusiveLock);
        }

        /* Keep lock on constraint's rel until end of xact */
        table_close(rel, NoLock);
    } else if OidIsValid((*con).contypid) {
        /*
         * XXX for now, do nothing special when dropping a domain constraint
         *
         * Probably there should be some form of locking on the domain type,
         * but we have no such concept at the moment.
         */
    } else {
        elog!(ERROR, "constraint %u is not of a known type", conId);
    }

    /* Fry the constraint itself */
    CatalogTupleDelete(conDesc, &raw mut (*tup).t_self);

    /* Clean up */
    ReleaseSysCache(tup);
    table_close(conDesc, RowExclusiveLock);
}

/*
 * RenameConstraintById
 *		Rename a constraint.
 *
 * Note: this isn't intended to be a user-exposed function; it doesn't check
 * permissions etc.  Currently this is only invoked when renaming an index
 * that is associated with a constraint, but it's made a little more general
 * than that with the expectation of someday having ALTER TABLE RENAME
 * CONSTRAINT.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameConstraintById(conId: Oid, newname: *const c_char) {
    pg_func!(RenameConstraintById);
    let conDesc: Relation;
    let tuple: HeapTuple;
    let con: Form_pg_constraint;

    conDesc = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(CONSTROID, ObjectIdGetDatum(conId));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for constraint %u", conId);
    }
    con = GETSTRUCT(tuple) as Form_pg_constraint;

    /*
     * For user-friendliness, check whether the name is already in use.
     */
    if OidIsValid((*con).conrelid)
        && ConstraintNameIsUsed(CONSTRAINT_RELATION, (*con).conrelid, newname)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "constraint \"%s\" for relation \"%s\" already exists",
                newname,
                get_rel_name((*con).conrelid)
            )
        );
    }
    if OidIsValid((*con).contypid)
        && ConstraintNameIsUsed(CONSTRAINT_DOMAIN, (*con).contypid, newname)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "constraint \"%s\" for domain %s already exists",
                newname,
                format_type_be((*con).contypid)
            )
        );
    }

    /* OK, do the rename --- tuple is a copy, so OK to scribble on it */
    namestrcpy(&raw mut (*con).conname, newname);

    CatalogTupleUpdate(conDesc, &raw mut (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(ConstraintRelationId as Oid, conId, 0);

    heap_freetuple(tuple);
    table_close(conDesc, RowExclusiveLock);
}

/*
 * AlterConstraintNamespaces
 *		Find any constraints belonging to the specified object,
 *		and move them to the specified new namespace.
 *
 * isType indicates whether the owning object is a type or a relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterConstraintNamespaces(
    ownerId: Oid,
    oldNspId: Oid,
    newNspId: Oid,
    isType: bool,
    objsMoved: *mut ObjectAddresses,
) {
    let conRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    conRel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(if isType { InvalidOid } else { ownerId }),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(if isType { ownerId } else { InvalidOid }),
    );

    scan = systable_beginscan(
        conRel,
        ConstraintRelidTypidNameIndexId as Oid,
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
        let mut conform: Form_pg_constraint = GETSTRUCT(tup) as Form_pg_constraint;
        let mut thisobj = MaybeUninit::<ObjectAddress>::uninit();

        ObjectAddressSet(
            thisobj.as_mut_ptr(),
            ConstraintRelationId as Oid,
            (*conform).oid,
        );

        if object_address_present(thisobj.as_ptr(), objsMoved) {
            continue;
        }

        /* Don't update if the object is already part of the namespace */
        if (*conform).connamespace == oldNspId && oldNspId != newNspId {
            tup = heap_copytuple(tup);
            conform = GETSTRUCT(tup) as Form_pg_constraint;

            (*conform).connamespace = newNspId;

            CatalogTupleUpdate(conRel, &raw mut (*tup).t_self, tup);

            /*
             * Note: currently, the constraint will not have its own
             * dependency on the namespace, so we don't need to do
             * changeDependencyFor().
             */
        }

        InvokeObjectPostAlterHook(ConstraintRelationId as Oid, (*thisobj.as_ptr()).objectId, 0);

        add_exact_object_address(thisobj.as_ptr(), objsMoved);
    }

    systable_endscan(scan);

    table_close(conRel, RowExclusiveLock);
}

/*
 * ConstraintSetParentConstraint
 *		Set a partition's constraint as child of its parent constraint,
 *		or remove the linkage if parentConstrId is InvalidOid.
 *
 * This updates the constraint's pg_constraint row to show it as inherited, and
 * adds PARTITION dependencies to prevent the constraint from being deleted
 * on its own.  Alternatively, reverse that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConstraintSetParentConstraint(
    childConstrId: Oid,
    parentConstrId: Oid,
    childTableId: Oid,
) {
    pg_func!(ConstraintSetParentConstraint);
    let constrRel: Relation;
    let constrForm: Form_pg_constraint;
    let tuple: HeapTuple;
    let newtup: HeapTuple;
    let mut depender = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();

    constrRel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);
    tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(childConstrId));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for constraint %u",
            childConstrId
        );
    }
    newtup = heap_copytuple(tuple);
    constrForm = GETSTRUCT(newtup) as Form_pg_constraint;
    if OidIsValid(parentConstrId) {
        /* don't allow setting parent for a constraint that already has one */
        Assert!((*constrForm).coninhcount == 0);
        if (*constrForm).conparentid != InvalidOid {
            elog!(
                ERROR,
                "constraint %u already has a parent constraint",
                childConstrId
            );
        }

        (*constrForm).conislocal = false;
        if pg_add_s16_overflow(
            (*constrForm).coninhcount,
            1,
            &raw mut (*constrForm).coninhcount,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("too many inheritance parents")
            );
        }

        (*constrForm).conparentid = parentConstrId;

        CatalogTupleUpdate(constrRel, &raw mut (*tuple).t_self, newtup);

        ObjectAddressSet(
            depender.as_mut_ptr(),
            ConstraintRelationId as Oid,
            childConstrId,
        );

        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ConstraintRelationId as Oid,
            parentConstrId,
        );
        recordDependencyOn(
            depender.as_ptr(),
            referenced.as_ptr(),
            DEPENDENCY_PARTITION_PRI,
        );

        ObjectAddressSet(
            referenced.as_mut_ptr(),
            RelationRelationId as Oid,
            childTableId,
        );
        recordDependencyOn(
            depender.as_ptr(),
            referenced.as_ptr(),
            DEPENDENCY_PARTITION_SEC,
        );
    } else {
        /* int16 decrement in int, converted back: wraps as the C's does */
        (*constrForm).coninhcount = (*constrForm).coninhcount.wrapping_sub(1);
        (*constrForm).conislocal = true;
        (*constrForm).conparentid = InvalidOid;

        /* Make sure there's no further inheritance. */
        Assert!((*constrForm).coninhcount == 0);

        CatalogTupleUpdate(constrRel, &raw mut (*tuple).t_self, newtup);

        deleteDependencyRecordsForClass(
            ConstraintRelationId as Oid,
            childConstrId,
            ConstraintRelationId as Oid,
            DEPENDENCY_PARTITION_PRI as c_char,
        );
        deleteDependencyRecordsForClass(
            ConstraintRelationId as Oid,
            childConstrId,
            RelationRelationId as Oid,
            DEPENDENCY_PARTITION_SEC as c_char,
        );
    }

    ReleaseSysCache(tuple);
    table_close(constrRel, RowExclusiveLock);
}

/*
 * get_relation_constraint_oid
 *		Find a constraint on the specified relation with the specified name.
 *		Returns constraint's OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_constraint_oid(
    relid: Oid,
    conname: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_relation_constraint_oid);
    let pg_constraint: Relation;
    let tuple: HeapTuple;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut conOid: Oid = InvalidOid;

    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(conname),
    );

    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        conOid = (*(GETSTRUCT(tuple) as Form_pg_constraint)).oid;
    }

    systable_endscan(scan);

    /* If no such constraint exists, complain */
    if !OidIsValid(conOid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" for table \"%s\" does not exist",
                conname,
                get_rel_name(relid)
            )
        );
    }

    table_close(pg_constraint, AccessShareLock);

    conOid
}

/*
 * get_relation_constraint_attnos
 *		Find a constraint on the specified relation with the specified name
 *		and return the constrained columns.
 *
 * Returns a Bitmapset of the column attnos of the constrained columns, with
 * attnos being offset by FirstLowInvalidHeapAttributeNumber so that system
 * columns can be represented.
 *
 * *constraintOid is set to the OID of the constraint, or InvalidOid on
 * failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_constraint_attnos(
    relid: Oid,
    conname: *const c_char,
    missing_ok: bool,
    constraintOid: *mut Oid,
) -> *mut Bitmapset {
    pg_func!(get_relation_constraint_attnos);
    let mut conattnos: *mut Bitmapset = null_mut();
    let pg_constraint: Relation;
    let tuple: HeapTuple;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();

    /* Set *constraintOid, to avoid complaints about uninitialized vars */
    *constraintOid = InvalidOid;

    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(conname),
    );

    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        let adatum: Datum;
        let mut isNull: bool = false;

        *constraintOid = (*(GETSTRUCT(tuple) as Form_pg_constraint)).oid;

        /* Extract the conkey array, ie, attnums of constrained columns */
        adatum = heap_getattr(
            tuple,
            Anum_pg_constraint_conkey,
            RelationGetDescr(pg_constraint),
            &raw mut isNull,
        );
        if !isNull {
            let arr: *mut ArrayType;
            let numcols: c_int;
            let attnums: *mut int16;
            let mut i: c_int;

            arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
            numcols = *ARR_DIMS(arr).offset(0);
            if ARR_NDIM(arr) != 1
                || numcols < 0
                || ARR_HASNULL(arr)
                || ARR_ELEMTYPE(arr) != INT2OID as Oid
            {
                elog!(ERROR, "conkey is not a 1-D smallint array");
            }
            attnums = ARR_DATA_PTR(arr) as *mut int16;

            /* Construct the result value */
            i = 0;
            while i < numcols {
                conattnos = bms_add_member(
                    conattnos,
                    *attnums.offset(i as isize) as c_int - FirstLowInvalidHeapAttributeNumber,
                );
                i += 1;
            }
        }
    }

    systable_endscan(scan);

    /* If no such constraint exists, complain */
    if !OidIsValid(*constraintOid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" for table \"%s\" does not exist",
                conname,
                get_rel_name(relid)
            )
        );
    }

    table_close(pg_constraint, AccessShareLock);

    conattnos
}

/*
 * Return the OID of the constraint enforced by the given index in the
 * given relation; or InvalidOid if no such index is cataloged.
 *
 * Much like get_constraint_index, this function is concerned only with the
 * one constraint that "owns" the given index.  Therefore, constraints of
 * types other than unique, primary-key, and exclusion are ignored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_idx_constraint_oid(relationId: Oid, indexId: Oid) -> Oid {
    let pg_constraint: Relation;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<ScanKeyData>::uninit();
    let mut tuple: HeapTuple;
    let mut constraintId: Oid = InvalidOid;

    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relationId),
    );
    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr(),
    );
    loop {
        tuple = systable_getnext(scan);
        if tuple.is_null() {
            break;
        }
        let constrForm: Form_pg_constraint;

        constrForm = GETSTRUCT(tuple) as Form_pg_constraint;

        /* See above */
        if (*constrForm).contype as c_int != CONSTRAINT_PRIMARY as c_int
            && (*constrForm).contype as c_int != CONSTRAINT_UNIQUE as c_int
            && (*constrForm).contype as c_int != CONSTRAINT_EXCLUSION as c_int
        {
            continue;
        }

        if (*constrForm).conindid == indexId {
            constraintId = (*constrForm).oid;
            break;
        }
    }
    systable_endscan(scan);

    table_close(pg_constraint, AccessShareLock);
    constraintId
}

/*
 * get_domain_constraint_oid
 *		Find a constraint on the specified domain with the specified name.
 *		Returns constraint's OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_domain_constraint_oid(
    typid: Oid,
    conname: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_domain_constraint_oid);
    let pg_constraint: Relation;
    let tuple: HeapTuple;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut conOid: Oid = InvalidOid;

    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(typid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(conname),
    );

    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        conOid = (*(GETSTRUCT(tuple) as Form_pg_constraint)).oid;
    }

    systable_endscan(scan);

    /* If no such constraint exists, complain */
    if !OidIsValid(conOid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" for domain %s does not exist",
                conname,
                format_type_be(typid)
            )
        );
    }

    table_close(pg_constraint, AccessShareLock);

    conOid
}

/*
 * get_primary_key_attnos
 *		Identify the columns in a relation's primary key, if any.
 *
 * Returns a Bitmapset of the column attnos of the primary key's columns,
 * with attnos being offset by FirstLowInvalidHeapAttributeNumber so that
 * system columns can be represented.
 *
 * If there is no primary key, return NULL.  We also return NULL if the pkey
 * constraint is deferrable and deferrableOk is false.
 *
 * *constraintOid is set to the OID of the pkey constraint, or InvalidOid
 * on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_primary_key_attnos(
    relid: Oid,
    deferrableOk: bool,
    constraintOid: *mut Oid,
) -> *mut Bitmapset {
    pg_func!(get_primary_key_attnos);
    let mut pkattnos: *mut Bitmapset = null_mut();
    let pg_constraint: Relation;
    let mut tuple: HeapTuple;
    let scan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();

    /* Set *constraintOid, to avoid complaints about uninitialized vars */
    *constraintOid = InvalidOid;

    /* Scan pg_constraint for constraints of the target rel */
    pg_constraint = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );

    scan = systable_beginscan(
        pg_constraint,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        let con: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;
        let adatum: Datum;
        let mut isNull: bool = false;
        let arr: *mut ArrayType;
        let attnums: *mut int16;
        let numkeys: c_int;
        let mut i: c_int;

        /* Skip constraints that are not PRIMARY KEYs */
        if (*con).contype as c_int != CONSTRAINT_PRIMARY as c_int {
            continue;
        }

        /*
         * If the primary key is deferrable, but we've been instructed to
         * ignore deferrable constraints, then we might as well give up
         * searching, since there can only be a single primary key on a table.
         */
        if (*con).condeferrable && !deferrableOk {
            break;
        }

        /* Extract the conkey array, ie, attnums of PK's columns */
        adatum = heap_getattr(
            tuple,
            Anum_pg_constraint_conkey,
            RelationGetDescr(pg_constraint),
            &raw mut isNull,
        );
        if isNull {
            elog!(
                ERROR,
                "null conkey for constraint %u",
                (*(GETSTRUCT(tuple) as Form_pg_constraint)).oid
            );
        }
        arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
        numkeys = *ARR_DIMS(arr).offset(0);
        if ARR_NDIM(arr) != 1
            || numkeys < 0
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != INT2OID as Oid
        {
            elog!(ERROR, "conkey is not a 1-D smallint array");
        }
        attnums = ARR_DATA_PTR(arr) as *mut int16;

        /* Construct the result value */
        i = 0;
        while i < numkeys {
            pkattnos = bms_add_member(
                pkattnos,
                *attnums.offset(i as isize) as c_int - FirstLowInvalidHeapAttributeNumber,
            );
            i += 1;
        }
        *constraintOid = (*(GETSTRUCT(tuple) as Form_pg_constraint)).oid;

        /* No need to search further */
        break;
    }

    systable_endscan(scan);

    table_close(pg_constraint, AccessShareLock);

    pkattnos
}

/*
 * Extract data from the pg_constraint tuple of a foreign-key constraint.
 *
 * All arguments save the first are output arguments.  All output arguments
 * other than numfks, conkey and confkey can be passed as NULL if caller
 * doesn't need them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeconstructFkConstraintRow(
    tuple: HeapTuple,
    numfks: *mut c_int,
    conkey: *mut AttrNumber,
    confkey: *mut AttrNumber,
    pf_eq_oprs: *mut Oid,
    pp_eq_oprs: *mut Oid,
    ff_eq_oprs: *mut Oid,
    num_fk_del_set_cols: *mut c_int,
    fk_del_set_cols: *mut AttrNumber,
) {
    pg_func!(DeconstructFkConstraintRow);
    let mut adatum: Datum;
    let mut isNull: bool = false;
    let mut arr: *mut ArrayType;
    let numkeys: c_int;

    /*
     * We expect the arrays to be 1-D arrays of the right types; verify that.
     * We don't need to use deconstruct_array() since the array data is just
     * going to look like a C array of values.
     */
    adatum = SysCacheGetAttrNotNull(CONSTROID, tuple, Anum_pg_constraint_conkey as AttrNumber);
    arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
    if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != INT2OID as Oid {
        elog!(ERROR, "conkey is not a 1-D smallint array");
    }
    numkeys = *ARR_DIMS(arr).offset(0);
    if numkeys <= 0 || numkeys > INDEX_MAX_KEYS {
        elog!(
            ERROR,
            "foreign key constraint cannot have %d columns",
            numkeys
        );
    }
    /* int * size_t is computed in size_t; numkeys is in 1..INDEX_MAX_KEYS */
    memcpy(
        conkey.cast::<c_void>(),
        ARR_DATA_PTR(arr).cast::<c_void>(),
        numkeys as usize * size_of::<int16>(),
    );
    if arr.cast::<c_void>() != DatumGetPointer(adatum) {
        pfree(arr.cast()); /* free de-toasted copy, if any */
    }

    adatum = SysCacheGetAttrNotNull(CONSTROID, tuple, Anum_pg_constraint_confkey as AttrNumber);
    arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
    if ARR_NDIM(arr) != 1
        || *ARR_DIMS(arr).offset(0) != numkeys
        || ARR_HASNULL(arr)
        || ARR_ELEMTYPE(arr) != INT2OID as Oid
    {
        elog!(ERROR, "confkey is not a 1-D smallint array");
    }
    memcpy(
        confkey.cast::<c_void>(),
        ARR_DATA_PTR(arr).cast::<c_void>(),
        numkeys as usize * size_of::<int16>(),
    );
    if arr.cast::<c_void>() != DatumGetPointer(adatum) {
        pfree(arr.cast()); /* free de-toasted copy, if any */
    }

    if !pf_eq_oprs.is_null() {
        adatum =
            SysCacheGetAttrNotNull(CONSTROID, tuple, Anum_pg_constraint_conpfeqop as AttrNumber);
        arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
        /* see TryReuseForeignKey if you change the test below */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr).offset(0) != numkeys
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != OIDOID as Oid
        {
            elog!(ERROR, "conpfeqop is not a 1-D Oid array");
        }
        memcpy(
            pf_eq_oprs.cast::<c_void>(),
            ARR_DATA_PTR(arr).cast::<c_void>(),
            numkeys as usize * size_of::<Oid>(),
        );
        if arr.cast::<c_void>() != DatumGetPointer(adatum) {
            pfree(arr.cast()); /* free de-toasted copy, if any */
        }
    }

    if !pp_eq_oprs.is_null() {
        adatum =
            SysCacheGetAttrNotNull(CONSTROID, tuple, Anum_pg_constraint_conppeqop as AttrNumber);
        arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr).offset(0) != numkeys
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != OIDOID as Oid
        {
            elog!(ERROR, "conppeqop is not a 1-D Oid array");
        }
        memcpy(
            pp_eq_oprs.cast::<c_void>(),
            ARR_DATA_PTR(arr).cast::<c_void>(),
            numkeys as usize * size_of::<Oid>(),
        );
        if arr.cast::<c_void>() != DatumGetPointer(adatum) {
            pfree(arr.cast()); /* free de-toasted copy, if any */
        }
    }

    if !ff_eq_oprs.is_null() {
        adatum =
            SysCacheGetAttrNotNull(CONSTROID, tuple, Anum_pg_constraint_conffeqop as AttrNumber);
        arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr).offset(0) != numkeys
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != OIDOID as Oid
        {
            elog!(ERROR, "conffeqop is not a 1-D Oid array");
        }
        memcpy(
            ff_eq_oprs.cast::<c_void>(),
            ARR_DATA_PTR(arr).cast::<c_void>(),
            numkeys as usize * size_of::<Oid>(),
        );
        if arr.cast::<c_void>() != DatumGetPointer(adatum) {
            pfree(arr.cast()); /* free de-toasted copy, if any */
        }
    }

    if !fk_del_set_cols.is_null() {
        adatum = SysCacheGetAttr(
            CONSTROID,
            tuple,
            Anum_pg_constraint_confdelsetcols as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            *num_fk_del_set_cols = 0;
        } else {
            let num_delete_cols: c_int;

            arr = DatumGetArrayTypeP(adatum); /* ensure not toasted */
            if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != INT2OID as Oid {
                elog!(ERROR, "confdelsetcols is not a 1-D smallint array");
            }
            num_delete_cols = *ARR_DIMS(arr).offset(0);
            /* int * size_t is computed in size_t */
            memcpy(
                fk_del_set_cols.cast::<c_void>(),
                ARR_DATA_PTR(arr).cast::<c_void>(),
                (num_delete_cols as usize).wrapping_mul(size_of::<int16>()),
            );
            if arr.cast::<c_void>() != DatumGetPointer(adatum) {
                pfree(arr.cast()); /* free de-toasted copy, if any */
            }

            *num_fk_del_set_cols = num_delete_cols;
        }
    }

    *numfks = numkeys;
}

/*
 * FindFKPeriodOpers -
 *
 * Looks up the operator oids used for the PERIOD part of a temporal foreign key.
 * The opclass should be the opclass of that PERIOD element.
 * Everything else is an output: containedbyoperoid is the ContainedBy operator for
 * types matching the PERIOD element.
 * aggedcontainedbyoperoid is also a ContainedBy operator,
 * but one whose rhs is a multirange.
 * That way foreign keys can compare fkattr <@ range_agg(pkattr).
 * intersectoperoid is used by NO ACTION constraints to trim the range being considered
 * to just what was updated/deleted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindFKPeriodOpers(
    opclass: Oid,
    containedbyoperoid: *mut Oid,
    aggedcontainedbyoperoid: *mut Oid,
    intersectoperoid: *mut Oid,
) {
    pg_func!(FindFKPeriodOpers);
    let mut opfamily: Oid = InvalidOid;
    let mut opcintype: Oid = InvalidOid;
    let mut strat: StrategyNumber = 0; /* uninitialized in the C */

    /* Make sure we have a range or multirange. */
    if get_opclass_opfamily_and_input_type(opclass, &raw mut opfamily, &raw mut opcintype) {
        if opcintype != ANYRANGEOID as Oid && opcintype != ANYMULTIRANGEOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("invalid type for PERIOD part of foreign key"),
                errdetail!("Only range and multirange are supported.")
            );
        }
    } else {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }

    /*
     * Look up the ContainedBy operator whose lhs and rhs are the opclass's
     * type. We use this to optimize RI checks: if the new value includes all
     * of the old value, then we can treat the attribute as if it didn't
     * change, and skip the RI check.
     */
    GetOperatorFromCompareType(
        opclass,
        InvalidOid,
        COMPARE_CONTAINED_BY,
        containedbyoperoid,
        &raw mut strat,
    );

    /*
     * Now look up the ContainedBy operator. Its left arg must be the type of
     * the column (or rather of the opclass). Its right arg must match the
     * return type of the support proc.
     */
    GetOperatorFromCompareType(
        opclass,
        ANYMULTIRANGEOID as Oid,
        COMPARE_CONTAINED_BY,
        aggedcontainedbyoperoid,
        &raw mut strat,
    );

    match opcintype {
        x if x == ANYRANGEOID as Oid => {
            *intersectoperoid = OID_RANGE_INTERSECT_RANGE_OP as Oid;
        }
        x if x == ANYMULTIRANGEOID as Oid => {
            *intersectoperoid = OID_MULTIRANGE_INTERSECT_MULTIRANGE_OP as Oid;
        }
        _ => {
            elog!(ERROR, "unexpected opcintype: %u", opcintype);
        }
    }
}

/*
 * Determine whether a relation can be proven functionally dependent on
 * a set of grouping columns.  If so, return true and add the pg_constraint
 * OIDs of the constraints needed for the proof to the *constraintDeps list.
 *
 * grouping_columns is a list of grouping expressions, in which columns of
 * the rel of interest are Vars with the indicated varno/varlevelsup.
 *
 * Currently we only check to see if the rel has a primary key that is a
 * subset of the grouping_columns.  We could also use plain unique constraints
 * if all their columns are known not null, but there's a problem: we need
 * to be able to represent the not-null-ness as part of the constraints added
 * to *constraintDeps.  FIXME whenever not-null constraints get represented
 * in pg_constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_functional_grouping(
    relid: Oid,
    varno: Index,
    varlevelsup: Index,
    grouping_columns: *mut List,
    constraintDeps: *mut *mut List,
) -> bool {
    let pkattnos: *mut Bitmapset;
    let mut groupbyattnos: *mut Bitmapset;
    let mut constraintOid: Oid = InvalidOid; /* uninitialized in the C */
    let mut gl: *mut ListCell;

    /* If the rel has no PK, then we can't prove functional dependency */
    pkattnos = get_primary_key_attnos(relid, false, &raw mut constraintOid);
    if pkattnos.is_null() {
        return false;
    }

    /* Identify all the rel's columns that appear in grouping_columns */
    groupbyattnos = null_mut();
    foreach!(gl, grouping_columns, {
        let gvar: *mut Var = *lfirst(gl) as *mut Var;

        /* int varno against Index varno: compared as unsigned, as in C */
        if IsA(gvar, T_Var) && (*gvar).varno as Index == varno && (*gvar).varlevelsup == varlevelsup
        {
            groupbyattnos = bms_add_member(
                groupbyattnos,
                (*gvar).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
            );
        }
    });

    if bms_is_subset(pkattnos, groupbyattnos) {
        /* The PK is a subset of grouping_columns, so we win */
        *constraintDeps = lappend_oid(*constraintDeps, constraintOid);
        return true;
    }

    false
}
