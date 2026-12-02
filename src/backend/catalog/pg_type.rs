/*-------------------------------------------------------------------------
 *
 * pg_type.rs
 *	  routines to support manipulation of the pg_type relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_type.rs
 *
 * Ported from pg_type.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strlen, strstr};
use pg_sys::*;

pg_check_decl!(TypeShellMake(_, _, _));
pg_check_decl!(TypeCreate(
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
pg_check_decl!(GenerateTypeDependencies(_, _, _, _, _, _, _, _, _));
pg_check_decl!(RenameTypeInternal(_, _, _));
pg_check_decl!(makeArrayTypeName(_, _));
pg_check_decl!(moveArrayTypeName(_, _, _));
pg_check_decl!(makeMultirangeTypeName(_, _));

/* Potentially set by pg_upgrade_support functions */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_pg_type_oid: Oid = InvalidOid;

/* the variable has the type catalog/binary_upgrade.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut Oid; 2] = [
            &raw mut pg_sys::binary_upgrade_next_pg_type_oid,
            &raw mut binary_upgrade_next_pg_type_oid,
        ];
    }
};

/* ----------------------------------------------------------------
 *		TypeShellMake
 *
 *		This procedure inserts a "shell" tuple into the pg_type relation.
 *		The type tuple inserted has valid but dummy values, and its
 *		"typisdefined" field is false indicating it's not really defined.
 *
 *		This is used so that a tuple exists in the catalogs.  The I/O
 *		functions for the type will link to this tuple.  When the full
 *		CREATE TYPE command is issued, the bogus values will be replaced
 *		with correct ones, and "typisdefined" will be set to true.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypeShellMake(
    typeName: *const c_char,
    typeNamespace: Oid,
    ownerId: Oid,
) -> ObjectAddress {
    pg_func!(TypeShellMake);
    let pg_type_desc: Relation;
    let tupDesc: TupleDesc;
    let mut i: c_int;
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_type as usize] = [0; Natts_pg_type as usize];
    let mut nulls: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let typoid: Oid;
    let mut name = MaybeUninit::<NameData>::uninit();
    let mut address = MaybeUninit::<ObjectAddress>::uninit();

    Assert!(!typeName.is_null());

    /*
     * open pg_type
     */
    pg_type_desc = table_open(TypeRelationId as Oid, RowExclusiveLock);
    tupDesc = (*pg_type_desc).rd_att;

    /*
     * initialize our *nulls and *values arrays
     */
    i = 0;
    while i < Natts_pg_type {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum; /* redundant, but safe */
        i += 1;
    }

    /*
     * initialize *values with the type name and dummy values
     *
     * The representational details are the same as int4 ... it doesn't really
     * matter what they are so long as they are consistent.  Also note that we
     * give it typtype = TYPTYPE_PSEUDO as extra insurance that it won't be
     * mistaken for a usable type.
     */
    namestrcpy(name.as_mut_ptr(), typeName);
    values[(Anum_pg_type_typname - 1) as usize] = NameGetDatum(name.as_ptr());
    values[(Anum_pg_type_typnamespace - 1) as usize] = ObjectIdGetDatum(typeNamespace);
    values[(Anum_pg_type_typowner - 1) as usize] = ObjectIdGetDatum(ownerId);
    values[(Anum_pg_type_typlen - 1) as usize] = Int16GetDatum(size_of::<int32>() as int16);
    values[(Anum_pg_type_typbyval - 1) as usize] = BoolGetDatum(true);
    values[(Anum_pg_type_typtype - 1) as usize] = CharGetDatum(TYPTYPE_PSEUDO as c_char);
    values[(Anum_pg_type_typcategory - 1) as usize] =
        CharGetDatum(TYPCATEGORY_PSEUDOTYPE as c_char);
    values[(Anum_pg_type_typispreferred - 1) as usize] = BoolGetDatum(false);
    values[(Anum_pg_type_typisdefined - 1) as usize] = BoolGetDatum(false);
    values[(Anum_pg_type_typdelim - 1) as usize] = CharGetDatum(DEFAULT_TYPDELIM as c_char);
    values[(Anum_pg_type_typrelid - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typsubscript - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typelem - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typarray - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typinput - 1) as usize] = ObjectIdGetDatum(F_SHELL_IN as Oid);
    values[(Anum_pg_type_typoutput - 1) as usize] = ObjectIdGetDatum(F_SHELL_OUT as Oid);
    values[(Anum_pg_type_typreceive - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typsend - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typmodin - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typmodout - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typanalyze - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typalign - 1) as usize] = CharGetDatum(TYPALIGN_INT as c_char);
    values[(Anum_pg_type_typstorage - 1) as usize] = CharGetDatum(TYPSTORAGE_PLAIN as c_char);
    values[(Anum_pg_type_typnotnull - 1) as usize] = BoolGetDatum(false);
    values[(Anum_pg_type_typbasetype - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_type_typtypmod - 1) as usize] = Int32GetDatum(-1);
    values[(Anum_pg_type_typndims - 1) as usize] = Int32GetDatum(0);
    values[(Anum_pg_type_typcollation - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    nulls[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
    nulls[(Anum_pg_type_typdefault - 1) as usize] = true;
    nulls[(Anum_pg_type_typacl - 1) as usize] = true;

    /* Use binary-upgrade override for pg_type.oid? */
    if IsBinaryUpgrade {
        if !OidIsValid(binary_upgrade_next_pg_type_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_type OID value not set when in binary upgrade mode")
            );
        }

        typoid = binary_upgrade_next_pg_type_oid;
        binary_upgrade_next_pg_type_oid = InvalidOid;
    } else {
        typoid = GetNewOidWithIndex(
            pg_type_desc,
            TypeOidIndexId as Oid,
            Anum_pg_type_oid as AttrNumber,
        );
    }

    values[(Anum_pg_type_oid - 1) as usize] = ObjectIdGetDatum(typoid);

    /*
     * create a new type tuple
     */
    tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());

    /*
     * insert the tuple in the relation and get the tuple's oid.
     */
    CatalogTupleInsert(pg_type_desc, tup);

    /*
     * Create dependencies.  We can/must skip this in bootstrap mode.
     */
    if !IsBootstrapProcessingMode() {
        GenerateTypeDependencies(
            tup,
            pg_type_desc,
            null_mut(),
            null_mut(),
            0,
            false,
            false,
            true, /* make extension dependency */
            false,
        );
    }

    /* Post creation hook for new shell type */
    InvokeObjectPostCreateHook(TypeRelationId as Oid, typoid, 0);

    ObjectAddressSet(address.as_mut_ptr(), TypeRelationId as Oid, typoid);

    /*
     * clean up and return the type-oid
     */
    heap_freetuple(tup);
    table_close(pg_type_desc, RowExclusiveLock);

    address.assume_init()
}

/* ----------------------------------------------------------------
 *		TypeCreate
 *
 *		This does all the necessary work needed to define a new type.
 *
 *		Returns the ObjectAddress assigned to the new type.
 *		If newTypeOid is zero (the normal case), a new OID is created;
 *		otherwise we use exactly that OID.
 *
 *		NB: Caller is responsible for ensuring the user has USAGE
 *		on all types defaultTypeBin depends on.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
pub unsafe extern "C" fn TypeCreate(
    newTypeOid: Oid,
    typeName: *const c_char,
    typeNamespace: Oid,
    relationOid: Oid,     /* only for relation rowtypes */
    relationKind: c_char, /* ditto */
    ownerId: Oid,
    internalSize: int16,
    typeType: c_char,
    typeCategory: c_char,
    typePreferred: bool,
    typDelim: c_char,
    inputProcedure: Oid,
    outputProcedure: Oid,
    receiveProcedure: Oid,
    sendProcedure: Oid,
    typmodinProcedure: Oid,
    typmodoutProcedure: Oid,
    analyzeProcedure: Oid,
    subscriptProcedure: Oid,
    elementType: Oid,
    isImplicitArray: bool,
    arrayType: Oid,
    baseType: Oid,
    defaultTypeValue: *const c_char, /* human-readable rep */
    defaultTypeBin: *mut c_char,     /* cooked rep */
    passedByValue: bool,
    alignment: c_char,
    storage: c_char,
    typeMod: int32,
    typNDims: int32, /* Array dimensions for baseType */
    typeNotNull: bool,
    typeCollation: Oid,
) -> ObjectAddress {
    pg_func!(TypeCreate);
    let pg_type_desc: Relation;
    let typeObjectId: Oid;
    let isDependentType: bool;
    let mut rebuildDeps: bool = false;
    let typacl: *mut Acl;
    let mut tup: HeapTuple;
    let mut nulls: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let mut replaces: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let mut values: [Datum; Natts_pg_type as usize] = [0; Natts_pg_type as usize];
    let mut name = MaybeUninit::<NameData>::uninit();
    let mut i: c_int;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();

    /*
     * We assume that the caller validated the arguments individually, but did
     * not check for bad combinations.
     *
     * Validate size specifications: either positive (fixed-length) or -1
     * (varlena) or -2 (cstring).
     */
    if !(internalSize > 0 || internalSize == -1 || internalSize == -2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("invalid type internal size %d", internalSize as c_int)
        );
    }

    if passedByValue {
        /*
         * Pass-by-value types must have a fixed length that is one of the
         * values supported by fetch_att() and store_att_byval(); and the
         * alignment had better agree, too.  All this code must match
         * access/tupmacs.h!
         */
        if internalSize == size_of::<c_char>() as int16 {
            if alignment != TYPALIGN_CHAR as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "alignment \"%c\" is invalid for passed-by-value type of size %d",
                        alignment as c_int,
                        internalSize as c_int
                    )
                );
            }
        } else if internalSize == size_of::<int16>() as int16 {
            if alignment != TYPALIGN_SHORT as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "alignment \"%c\" is invalid for passed-by-value type of size %d",
                        alignment as c_int,
                        internalSize as c_int
                    )
                );
            }
        } else if internalSize == size_of::<int32>() as int16 {
            if alignment != TYPALIGN_INT as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "alignment \"%c\" is invalid for passed-by-value type of size %d",
                        alignment as c_int,
                        internalSize as c_int
                    )
                );
            }
        } else if internalSize == size_of::<int64>() as int16 {
            if alignment != TYPALIGN_DOUBLE as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "alignment \"%c\" is invalid for passed-by-value type of size %d",
                        alignment as c_int,
                        internalSize as c_int
                    )
                );
            }
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "internal size %d is invalid for passed-by-value type",
                    internalSize as c_int
                )
            );
        }
    } else {
        /* varlena types must have int align or better */
        if internalSize == -1
            && !(alignment == TYPALIGN_INT as c_char || alignment == TYPALIGN_DOUBLE as c_char)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "alignment \"%c\" is invalid for variable-length type",
                    alignment as c_int
                )
            );
        }
        /* cstring must have char alignment */
        if internalSize == -2 && !(alignment == TYPALIGN_CHAR as c_char) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "alignment \"%c\" is invalid for variable-length type",
                    alignment as c_int
                )
            );
        }
    }

    /* Only varlena types can be toasted */
    if storage != TYPSTORAGE_PLAIN as c_char && internalSize != -1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("fixed-size types must have storage PLAIN")
        );
    }

    /*
     * This is a dependent type if it's an implicitly-created array type or
     * multirange type, or if it's a relation rowtype that's not a composite
     * type.  For such types we'll leave the ACL empty, and we'll skip
     * creating some dependency records because there will be a dependency
     * already through the depended-on type or relation.  (Caution: this is
     * closely intertwined with some behavior in GenerateTypeDependencies.)
     */
    isDependentType = isImplicitArray
        || typeType == TYPTYPE_MULTIRANGE as c_char
        || (OidIsValid(relationOid) && relationKind != RELKIND_COMPOSITE_TYPE as c_char);

    /*
     * initialize arrays needed for heap_form_tuple or heap_modify_tuple
     */
    i = 0;
    while i < Natts_pg_type {
        nulls[i as usize] = false;
        replaces[i as usize] = true;
        values[i as usize] = 0 as Datum;
        i += 1;
    }

    /*
     * insert data values
     */
    namestrcpy(name.as_mut_ptr(), typeName);
    values[(Anum_pg_type_typname - 1) as usize] = NameGetDatum(name.as_ptr());
    values[(Anum_pg_type_typnamespace - 1) as usize] = ObjectIdGetDatum(typeNamespace);
    values[(Anum_pg_type_typowner - 1) as usize] = ObjectIdGetDatum(ownerId);
    values[(Anum_pg_type_typlen - 1) as usize] = Int16GetDatum(internalSize);
    values[(Anum_pg_type_typbyval - 1) as usize] = BoolGetDatum(passedByValue);
    values[(Anum_pg_type_typtype - 1) as usize] = CharGetDatum(typeType);
    values[(Anum_pg_type_typcategory - 1) as usize] = CharGetDatum(typeCategory);
    values[(Anum_pg_type_typispreferred - 1) as usize] = BoolGetDatum(typePreferred);
    values[(Anum_pg_type_typisdefined - 1) as usize] = BoolGetDatum(true);
    values[(Anum_pg_type_typdelim - 1) as usize] = CharGetDatum(typDelim);
    values[(Anum_pg_type_typrelid - 1) as usize] = ObjectIdGetDatum(relationOid);
    values[(Anum_pg_type_typsubscript - 1) as usize] = ObjectIdGetDatum(subscriptProcedure);
    values[(Anum_pg_type_typelem - 1) as usize] = ObjectIdGetDatum(elementType);
    values[(Anum_pg_type_typarray - 1) as usize] = ObjectIdGetDatum(arrayType);
    values[(Anum_pg_type_typinput - 1) as usize] = ObjectIdGetDatum(inputProcedure);
    values[(Anum_pg_type_typoutput - 1) as usize] = ObjectIdGetDatum(outputProcedure);
    values[(Anum_pg_type_typreceive - 1) as usize] = ObjectIdGetDatum(receiveProcedure);
    values[(Anum_pg_type_typsend - 1) as usize] = ObjectIdGetDatum(sendProcedure);
    values[(Anum_pg_type_typmodin - 1) as usize] = ObjectIdGetDatum(typmodinProcedure);
    values[(Anum_pg_type_typmodout - 1) as usize] = ObjectIdGetDatum(typmodoutProcedure);
    values[(Anum_pg_type_typanalyze - 1) as usize] = ObjectIdGetDatum(analyzeProcedure);
    values[(Anum_pg_type_typalign - 1) as usize] = CharGetDatum(alignment);
    values[(Anum_pg_type_typstorage - 1) as usize] = CharGetDatum(storage);
    values[(Anum_pg_type_typnotnull - 1) as usize] = BoolGetDatum(typeNotNull);
    values[(Anum_pg_type_typbasetype - 1) as usize] = ObjectIdGetDatum(baseType);
    values[(Anum_pg_type_typtypmod - 1) as usize] = Int32GetDatum(typeMod);
    values[(Anum_pg_type_typndims - 1) as usize] = Int32GetDatum(typNDims);
    values[(Anum_pg_type_typcollation - 1) as usize] = ObjectIdGetDatum(typeCollation);

    /*
     * initialize the default binary value for this type.  Check for nulls of
     * course.
     */
    if !defaultTypeBin.is_null() {
        values[(Anum_pg_type_typdefaultbin - 1) as usize] = CStringGetTextDatum(defaultTypeBin);
    } else {
        nulls[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
    }

    /*
     * initialize the default value for this type.
     */
    if !defaultTypeValue.is_null() {
        values[(Anum_pg_type_typdefault - 1) as usize] = CStringGetTextDatum(defaultTypeValue);
    } else {
        nulls[(Anum_pg_type_typdefault - 1) as usize] = true;
    }

    /*
     * Initialize the type's ACL, too.  But dependent types don't get one.
     */
    if isDependentType {
        typacl = null_mut();
    } else {
        typacl = get_user_default_acl(OBJECT_TYPE, ownerId, typeNamespace);
    }
    if !typacl.is_null() {
        values[(Anum_pg_type_typacl - 1) as usize] = PointerGetDatum(typacl);
    } else {
        nulls[(Anum_pg_type_typacl - 1) as usize] = true;
    }

    /*
     * open pg_type and prepare to insert or update a row.
     *
     * NOTE: updating will not work correctly in bootstrap mode; but we don't
     * expect to be overwriting any shell types in bootstrap mode.
     */
    pg_type_desc = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy2(
        TYPENAMENSP,
        CStringGetDatum(typeName),
        ObjectIdGetDatum(typeNamespace),
    );
    if HeapTupleIsValid(tup) {
        let typform: Form_pg_type = GETSTRUCT(tup) as Form_pg_type;

        /*
         * check that the type is not already defined.  It may exist as a
         * shell type, however.
         */
        if (*typform).typisdefined {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", typeName)
            );
        }

        /*
         * shell type must have been created by same owner
         */
        if (*typform).typowner != ownerId {
            aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_TYPE, typeName);
        }

        /* trouble if caller wanted to force the OID */
        if OidIsValid(newTypeOid) {
            elog!(ERROR, "cannot assign new OID to existing shell type");
        }

        replaces[(Anum_pg_type_oid - 1) as usize] = false;

        /*
         * Okay to update existing shell type tuple
         */
        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(pg_type_desc),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );

        CatalogTupleUpdate(pg_type_desc, &raw mut (*tup).t_self, tup);

        typeObjectId = (*typform).oid;

        rebuildDeps = true; /* get rid of shell type's dependencies */
    } else {
        /* Force the OID if requested by caller */
        if OidIsValid(newTypeOid) {
            typeObjectId = newTypeOid;
        }
        /* Use binary-upgrade override for pg_type.oid, if supplied. */
        else if IsBinaryUpgrade {
            if !OidIsValid(binary_upgrade_next_pg_type_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("pg_type OID value not set when in binary upgrade mode")
                );
            }

            typeObjectId = binary_upgrade_next_pg_type_oid;
            binary_upgrade_next_pg_type_oid = InvalidOid;
        } else {
            typeObjectId = GetNewOidWithIndex(
                pg_type_desc,
                TypeOidIndexId as Oid,
                Anum_pg_type_oid as AttrNumber,
            );
        }

        values[(Anum_pg_type_oid - 1) as usize] = ObjectIdGetDatum(typeObjectId);

        tup = heap_form_tuple(
            RelationGetDescr(pg_type_desc),
            values.as_ptr(),
            nulls.as_ptr(),
        );

        CatalogTupleInsert(pg_type_desc, tup);
    }

    /*
     * Create dependencies.  We can/must skip this in bootstrap mode.
     */
    if !IsBootstrapProcessingMode() {
        GenerateTypeDependencies(
            tup,
            pg_type_desc,
            if !defaultTypeBin.is_null() {
                stringToNode(defaultTypeBin) as *mut Node
            } else {
                null_mut()
            },
            typacl as *mut c_void,
            relationKind,
            isImplicitArray,
            isDependentType,
            true, /* make extension dependency */
            rebuildDeps,
        );
    }

    /* Post creation hook for new type */
    InvokeObjectPostCreateHook(TypeRelationId as Oid, typeObjectId, 0);

    ObjectAddressSet(address.as_mut_ptr(), TypeRelationId as Oid, typeObjectId);

    /*
     * finish up
     */
    table_close(pg_type_desc, RowExclusiveLock);

    address.assume_init()
}

/*
 * GenerateTypeDependencies: build the dependencies needed for a type
 *
 * Most of what this function needs to know about the type is passed as the
 * new pg_type row, typeTuple.  We make callers pass the pg_type Relation
 * as well, so that we have easy access to a tuple descriptor for the row.
 *
 * While this is able to extract the defaultExpr and typacl from the tuple,
 * doing so is relatively expensive, and callers may have those values at
 * hand already.  Pass those if handy, otherwise pass NULL.  (typacl is really
 * "Acl *", but we declare it "void *" to avoid including acl.h in pg_type.h.)
 *
 * relationKind and isImplicitArray are likewise somewhat expensive to deduce
 * from the tuple, so we make callers pass those (they're not optional).
 *
 * isDependentType is true if this is an implicit array, multirange, or
 * relation rowtype; that means it doesn't need its own dependencies on owner
 * etc.
 *
 * We make an extension-membership dependency if we're in an extension
 * script and makeExtensionDep is true.
 * makeExtensionDep should be true when creating a new type or replacing a
 * shell type, but not for ALTER TYPE on an existing type.  Passing false
 * causes the type's extension membership to be left alone.
 *
 * rebuild should be true if this is a pre-existing type.  We will remove
 * existing dependencies and rebuild them from scratch.  This is needed for
 * ALTER TYPE, and also when replacing a shell type.  We don't remove any
 * existing extension dependency, though; hence, if makeExtensionDep is also
 * true and we're in an extension script, an error will occur unless the
 * type already belongs to the current extension.  That's the behavior we
 * want when replacing a shell type, which is the only case where both flags
 * are true.
 *
 * NB: Caller is responsible for ensuring the user has USAGE on all types
 * defaultExpr depends on.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
pub unsafe extern "C" fn GenerateTypeDependencies(
    typeTuple: HeapTuple,
    typeCatalog: Relation,
    mut defaultExpr: *mut Node,
    mut typacl: *mut c_void,
    relationKind: c_char, /* only for relation rowtypes */
    isImplicitArray: bool,
    isDependentType: bool,
    makeExtensionDep: bool,
    rebuild: bool,
) {
    let typeForm: Form_pg_type = GETSTRUCT(typeTuple) as Form_pg_type;
    let typeObjectId: Oid = (*typeForm).oid;
    let mut datum: Datum;
    let mut isNull: bool = false;
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let addrs_normal: *mut ObjectAddresses;

    /* Extract defaultExpr if caller didn't pass it */
    if defaultExpr.is_null() {
        datum = heap_getattr(
            typeTuple,
            Anum_pg_type_typdefaultbin,
            RelationGetDescr(typeCatalog),
            &raw mut isNull,
        );
        if !isNull {
            defaultExpr = stringToNode(TextDatumGetCString(datum)) as *mut Node;
        }
    }
    /* Extract typacl if caller didn't pass it */
    if typacl.is_null() {
        datum = heap_getattr(
            typeTuple,
            Anum_pg_type_typacl,
            RelationGetDescr(typeCatalog),
            &raw mut isNull,
        );
        if !isNull {
            typacl = DatumGetAclPCopy(datum) as *mut c_void;
        }
    }

    /* If rebuild, first flush old dependencies, except extension deps */
    if rebuild {
        deleteDependencyRecordsFor(TypeRelationId as Oid, typeObjectId, true);
        deleteSharedDependencyRecordsFor(TypeRelationId as Oid, typeObjectId, 0);
    }

    ObjectAddressSet(myself.as_mut_ptr(), TypeRelationId as Oid, typeObjectId);

    /*
     * Make dependencies on namespace, owner, ACL.
     *
     * Skip these for a dependent type, since it will have such dependencies
     * indirectly through its depended-on type or relation.  An exception is
     * that multiranges need their own namespace dependency, since we don't
     * force them to be in the same schema as their range type.
     */

    /* collects normal dependencies for bulk recording */
    addrs_normal = new_object_addresses();

    if !isDependentType || (*typeForm).typtype == TYPTYPE_MULTIRANGE as c_char {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            NamespaceRelationId as Oid,
            (*typeForm).typnamespace,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if !isDependentType {
        recordDependencyOnOwner(TypeRelationId as Oid, typeObjectId, (*typeForm).typowner);

        recordDependencyOnNewAcl(
            TypeRelationId as Oid,
            typeObjectId,
            0,
            (*typeForm).typowner,
            typacl as *mut Acl,
        );
    }

    /*
     * Make extension dependency if requested.
     *
     * We used to skip this for dependent types, but it seems better to record
     * their extension membership explicitly; otherwise code such as
     * postgres_fdw's shippability test will be fooled.
     */
    if makeExtensionDep {
        recordDependencyOnCurrentExtension(myself.as_ptr(), rebuild);
    }

    /* Normal dependencies on the I/O and support functions */
    if OidIsValid((*typeForm).typinput) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typinput,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typoutput) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typoutput,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typreceive) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typreceive,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typsend) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typsend,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typmodin) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typmodin,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typmodout) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typmodout,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typanalyze) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typanalyze,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    if OidIsValid((*typeForm).typsubscript) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*typeForm).typsubscript,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    /* Normal dependency from a domain to its base type. */
    if OidIsValid((*typeForm).typbasetype) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            (*typeForm).typbasetype,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    /*
     * Normal dependency from a domain to its collation.  We know the default
     * collation is pinned, so don't bother recording it.
     */
    if OidIsValid((*typeForm).typcollation)
        && (*typeForm).typcollation != DEFAULT_COLLATION_OID as Oid
    {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            CollationRelationId as Oid,
            (*typeForm).typcollation,
        );
        add_exact_object_address(referenced.as_ptr(), addrs_normal);
    }

    record_object_address_dependencies(myself.as_ptr(), addrs_normal, DEPENDENCY_NORMAL);
    free_object_addresses(addrs_normal);

    /* Normal dependency on the default expression. */
    if !defaultExpr.is_null() {
        recordDependencyOnExpr(myself.as_ptr(), defaultExpr, NIL, DEPENDENCY_NORMAL);
    }

    /*
     * If the type is a rowtype for a relation, mark it as internally
     * dependent on the relation, *unless* it is a stand-alone composite type
     * relation. For the latter case, we have to reverse the dependency.
     *
     * In the former case, this allows the type to be auto-dropped when the
     * relation is, and not otherwise. And in the latter, of course we get the
     * opposite effect.
     */
    if OidIsValid((*typeForm).typrelid) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            RelationRelationId as Oid,
            (*typeForm).typrelid,
        );

        if relationKind != RELKIND_COMPOSITE_TYPE as c_char {
            recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_INTERNAL);
        } else {
            recordDependencyOn(referenced.as_ptr(), myself.as_ptr(), DEPENDENCY_INTERNAL);
        }
    }

    /*
     * If the type is an implicitly-created array type, mark it as internally
     * dependent on the element type.  Otherwise, if it has an element type,
     * the dependency is a normal one.
     */
    if OidIsValid((*typeForm).typelem) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            (*typeForm).typelem,
        );
        recordDependencyOn(
            myself.as_ptr(),
            referenced.as_ptr(),
            if isImplicitArray {
                DEPENDENCY_INTERNAL
            } else {
                DEPENDENCY_NORMAL
            },
        );
    }

    /*
     * Note: you might expect that we should record an internal dependency of
     * a multirange on its range type here, by analogy with the cases above.
     * But instead, that is done by RangeCreate(), which also handles
     * recording of other range-type-specific dependencies.  That's pretty
     * bogus.  It's okay for now, because there are no cases where we need to
     * regenerate the dependencies of a range or multirange type.  But someday
     * we might need to move that logic here to allow such regeneration.
     */
}

/*
 * RenameTypeInternal
 *		This renames a type, as well as any associated array type.
 *
 * Caller must have already checked privileges.
 *
 * Currently this is used for renaming table rowtypes and for
 * ALTER TYPE RENAME TO command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameTypeInternal(
    typeOid: Oid,
    newTypeName: *const c_char,
    typeNamespace: Oid,
) {
    pg_func!(RenameTypeInternal);
    let pg_type_desc: Relation;
    let tuple: HeapTuple;
    let typ: Form_pg_type;
    let arrayOid: Oid;
    let oldTypeOid: Oid;

    pg_type_desc = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }
    typ = GETSTRUCT(tuple) as Form_pg_type;

    /* We are not supposed to be changing schemas here */
    Assert!(typeNamespace == (*typ).typnamespace);

    arrayOid = (*typ).typarray;

    /* Check for a conflicting type name. */
    oldTypeOid = GetSysCacheOid2(
        TYPENAMENSP,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum(newTypeName),
        ObjectIdGetDatum(typeNamespace),
    );

    /*
     * If there is one, see if it's an autogenerated array type, and if so
     * rename it out of the way.  (But we must skip that for a shell type
     * because moveArrayTypeName will do the wrong thing in that case.)
     * Otherwise, we can at least give a more friendly error than unique-index
     * violation.
     */
    if OidIsValid(oldTypeOid) {
        if get_typisdefined(oldTypeOid) && moveArrayTypeName(oldTypeOid, newTypeName, typeNamespace)
        {
            /* successfully dodged the problem */
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", newTypeName)
            );
        }
    }

    /* OK, do the rename --- tuple is a copy, so OK to scribble on it */
    namestrcpy(&raw mut (*typ).typname, newTypeName);

    CatalogTupleUpdate(pg_type_desc, &raw mut (*tuple).t_self, tuple);

    InvokeObjectPostAlterHook(TypeRelationId as Oid, typeOid, 0);

    heap_freetuple(tuple);
    table_close(pg_type_desc, RowExclusiveLock);

    /*
     * If the type has an array type, recurse to handle that.  But we don't
     * need to do anything more if we already renamed that array type above
     * (which would happen when, eg, renaming "foo" to "_foo").
     */
    if OidIsValid(arrayOid) && arrayOid != oldTypeOid {
        let arrname: *mut c_char = makeArrayTypeName(newTypeName, typeNamespace);

        RenameTypeInternal(arrayOid, arrname, typeNamespace);
        pfree(arrname as *mut c_void);
    }
}

/*
 * makeArrayTypeName
 *	  - given a base type name, make an array type name for it
 *
 * the caller is responsible for pfreeing the result
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeArrayTypeName(
    typeName: *const c_char,
    typeNamespace: Oid,
) -> *mut c_char {
    let mut arr_name: *mut c_char;
    let mut pass: c_int = 0;
    let mut suffix: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

    /*
     * Per ancient Postgres tradition, array type names are made by prepending
     * an underscore to the base type name.  Much client code knows that
     * convention, so don't muck with it.  However, the tradition is less
     * clear about what to do in the corner cases where the resulting name is
     * too long or conflicts with an existing name.  Our current rules are (1)
     * truncate the base name on the right as needed, and (2) if there is a
     * conflict, append another underscore and some digits chosen to make it
     * unique.  This is similar to what ChooseRelationName() does.
     *
     * The actual name generation can be farmed out to makeObjectName() by
     * giving it an empty first name component.
     */

    /* First, try with no numeric suffix */
    arr_name = makeObjectName(c"".as_ptr(), typeName, core::ptr::null());

    loop {
        if !SearchSysCacheExists2(
            TYPENAMENSP,
            CStringGetDatum(arr_name),
            ObjectIdGetDatum(typeNamespace),
        ) {
            break;
        }

        /* That attempt conflicted.  Prepare a new name with some digits. */
        pfree(arr_name as *mut c_void);
        pass = pass.wrapping_add(1);
        snprintf!(
            suffix.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>() as _,
            "%d",
            pass
        );
        arr_name = makeObjectName(c"".as_ptr(), typeName, suffix.as_ptr());
    }

    arr_name
}

/*
 * moveArrayTypeName
 *	  - try to reassign an array type name that the user wants to use.
 *
 * The given type name has been discovered to already exist (with the given
 * OID).  If it is an autogenerated array type, change the array type's name
 * to not conflict.  This allows the user to create type "foo" followed by
 * type "_foo" without problems.  (Of course, there are race conditions if
 * two backends try to create similarly-named types concurrently, but the
 * worst that can happen is an unnecessary failure --- anything we do here
 * will be rolled back if the type creation fails due to conflicting names.)
 *
 * Note that this must be called *before* calling makeArrayTypeName to
 * determine the new type's own array type name; else the latter will
 * certainly pick the same name.
 *
 * Returns true if successfully moved the type, false if not.
 *
 * We also return true if the given type is a shell type.  In this case
 * the type has not been renamed out of the way, but nonetheless it can
 * be expected that TypeCreate will succeed.  This behavior is convenient
 * for most callers --- those that need to distinguish the shell-type case
 * must do their own typisdefined test.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn moveArrayTypeName(
    typeOid: Oid,
    typeName: *const c_char,
    typeNamespace: Oid,
) -> bool {
    let elemOid: Oid;
    let newname: *mut c_char;

    /* We need do nothing if it's a shell type. */
    if !get_typisdefined(typeOid) {
        return true;
    }

    /* Can't change it if it's not an autogenerated array type. */
    elemOid = get_element_type(typeOid);
    if !OidIsValid(elemOid) || get_array_type(elemOid) != typeOid {
        return false;
    }

    /*
     * OK, use makeArrayTypeName to pick an unused modification of the name.
     * Note that since makeArrayTypeName is an iterative process, this will
     * produce a name that it might have produced the first time, had the
     * conflicting type we are about to create already existed.
     */
    newname = makeArrayTypeName(typeName, typeNamespace);

    /* Apply the rename */
    RenameTypeInternal(typeOid, newname, typeNamespace);

    /*
     * We must bump the command counter so that any subsequent use of
     * makeArrayTypeName sees what we just did and doesn't pick the same name.
     */
    CommandCounterIncrement();

    pfree(newname as *mut c_void);

    true
}

/*
 * makeMultirangeTypeName
 *	  - given a range type name, make a multirange type name for it
 *
 * caller is responsible for pfreeing the result
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeMultirangeTypeName(
    rangeTypeName: *const c_char,
    typeNamespace: Oid,
) -> *mut c_char {
    pg_func!(makeMultirangeTypeName);
    let buf: *mut c_char;
    let rangestr: *const c_char;

    /*
     * If the range type name contains "range" then change that to
     * "multirange". Otherwise add "_multirange" to the end.
     */
    rangestr = strstr(rangeTypeName, c"range".as_ptr());
    if !rangestr.is_null() {
        let prefix: *mut c_char =
            pnstrdup(rangeTypeName, rangestr.offset_from(rangeTypeName) as Size);

        buf = psprintf!("%s%s%s", prefix, c"multi".as_ptr(), rangestr);
    } else {
        buf = psprintf!(
            "%s_multirange",
            pnstrdup(rangeTypeName, (NAMEDATALEN - 12) as Size)
        );
    }

    /* clip it at NAMEDATALEN-1 bytes */
    *buf.offset(pg_mbcliplen(buf, strlen(buf) as c_int, NAMEDATALEN - 1) as isize) = 0;

    if SearchSysCacheExists2(
        TYPENAMENSP,
        CStringGetDatum(buf),
        ObjectIdGetDatum(typeNamespace),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("type \"%s\" already exists", buf),
            errdetail!(
                "Failed while creating a multirange type for type \"%s\".",
                rangeTypeName
            ),
            errhint!(
                "You can manually specify a multirange type name using the \"multirange_type_name\" attribute."
            )
        );
    }

    pstrdup(buf)
}
