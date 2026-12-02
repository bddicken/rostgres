/*-------------------------------------------------------------------------
 *
 * index.rs
 *	  code to create and destroy POSTGRES index relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/index.rs
 *
 * Ported from index.c.
 *
 *
 * INTERFACE ROUTINES
 *		index_create()			- Create a cataloged index relation
 *		index_drop()			- Removes index relation from catalogs
 *		BuildIndexInfo()		- Prepare to insert index tuples
 *		FormIndexDatum()		- Construct datum vector for one index tuple
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(index_check_primary_key(_, _, _, _));
pg_check_decl!(index_create(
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
pg_check_decl!(index_create_copy(_, _, _, _, _));
pg_check_decl!(index_concurrently_build(_, _));
pg_check_decl!(index_concurrently_swap(_, _, _));
pg_check_decl!(index_concurrently_set_dead(_, _));
pg_check_decl!(index_constraint_create(_, _, _, _, _, _, _, _, _));
pg_check_decl!(index_drop(_, _, _));
pg_check_decl!(BuildIndexInfo(_));
pg_check_decl!(BuildDummyIndexInfo(_));
pg_check_decl!(CompareIndexInfo(_, _, _, _, _, _, _));
pg_check_decl!(BuildSpeculativeIndexInfo(_, _));
pg_check_decl!(IsIndexCompatibleAsArbiter(_, _));
pg_check_decl!(FormIndexDatum(_, _, _, _, _));
pg_check_decl!(index_build(_, _, _, _, _, _));
pg_check_decl!(validate_index(_, _, _));
pg_check_decl!(index_set_state_flags(_, _));
pg_check_decl!(IndexGetRelation(_, _));
pg_check_decl!(reindex_index(_, _, _, _, _));
pg_check_decl!(reindex_relation(_, _, _, _));
pg_check_decl!(ReindexIsProcessingHeap(_));
pg_check_decl!(ReindexIsProcessingIndex(_));
pg_check_decl!(ResetReindexState(_));
pg_check_decl!(EstimateReindexStateSpace());
pg_check_decl!(SerializeReindexState(_, _));
pg_check_decl!(RestoreReindexState(_));

/* Potentially set by pg_upgrade_support functions */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_index_pg_class_oid: Oid = InvalidOid;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_index_pg_class_relfilenumber: RelFileNumber =
    InvalidRelFileNumber;

/*
 * Pointer-free representation of variables used when reindexing system
 * catalogs; we use this to propagate those values to parallel workers.
 */
#[repr(C)]
struct SerializedReindexState {
    currentlyReindexedHeap: Oid,
    currentlyReindexedIndex: Oid,
    numPendingReindexedIndexes: c_int,
    pendingReindexedIndexes: [Oid; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* Layout of the C's struct (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<SerializedReindexState>() == 12);
    assert!(core::mem::align_of::<SerializedReindexState>() == 4);
    assert!(offset_of!(SerializedReindexState, currentlyReindexedHeap) == 0);
    assert!(offset_of!(SerializedReindexState, currentlyReindexedIndex) == 4);
    assert!(offset_of!(SerializedReindexState, numPendingReindexedIndexes) == 8);
    assert!(offset_of!(SerializedReindexState, pendingReindexedIndexes) == 12);
};

/* non-export function prototypes: none needed in Rust */

/*
 * relationHasPrimaryKey
 *		See whether an existing relation has a primary key.
 *
 * Caller must have suitable lock on the relation.
 *
 * Note: we intentionally do not check indisvalid here; that's because this
 * is used to enforce the rule that there can be only one indisprimary index,
 * and we want that to be true even if said index is invalid.
 */
unsafe fn relationHasPrimaryKey(rel: Relation) -> bool {
    pg_func!(relationHasPrimaryKey);
    let mut result: bool = false;
    let indexoidlist: *mut List;
    let mut indexoidscan: *mut ListCell;

    /*
     * Get the list of index OIDs for the table from the relcache, and look up
     * each one in the pg_index syscache until we find one marked primary key
     * (hopefully there isn't more than one such).
     */
    indexoidlist = RelationGetIndexList(rel);

    foreach!(indexoidscan, indexoidlist, {
        let indexoid: Oid = lfirst_oid(indexoidscan);
        let indexTuple: HeapTuple;

        indexTuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexoid));
        if !HeapTupleIsValid(indexTuple) {
            /* should not happen */
            elog!(ERROR, "cache lookup failed for index %u", indexoid);
        }
        result = (*(GETSTRUCT(indexTuple) as Form_pg_index)).indisprimary;
        ReleaseSysCache(indexTuple);
        if result {
            break;
        }
    });

    list_free(indexoidlist);

    result
}

/*
 * index_check_primary_key
 *		Apply special checks needed before creating a PRIMARY KEY index
 *
 * This processing used to be in DefineIndex(), but has been split out
 * so that it can be applied during ALTER TABLE ADD PRIMARY KEY USING INDEX.
 *
 * We check for a pre-existing primary key, and that all columns of the index
 * are simple column references (not expressions), and that all those
 * columns are marked NOT NULL.  If not, fail.
 *
 * We used to automatically change unmarked columns to NOT NULL here by doing
 * our own local ALTER TABLE command.  But that doesn't work well if we're
 * executing one subcommand of an ALTER TABLE: the operations may not get
 * performed in the right order overall.  Now we expect that the parser
 * inserted any required ALTER TABLE SET NOT NULL operations before trying
 * to create a primary-key index.
 *
 * Caller had better have at least ShareLock on the table, else the not-null
 * checking isn't trustworthy.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* stmt is unused in the C too */
pub unsafe extern "C" fn index_check_primary_key(
    heapRel: Relation,
    indexInfo: *const IndexInfo,
    is_alter_table: bool,
    stmt: *const IndexStmt,
) {
    pg_func!(index_check_primary_key);
    let mut i: c_int;

    /*
     * If ALTER TABLE or CREATE TABLE .. PARTITION OF, check that there isn't
     * already a PRIMARY KEY.  In CREATE TABLE for an ordinary relation, we
     * have faith that the parser rejected multiple pkey clauses; and CREATE
     * INDEX doesn't have a way to say PRIMARY KEY, so it's no problem either.
     */
    if (is_alter_table || (*(*heapRel).rd_rel).relispartition) && relationHasPrimaryKey(heapRel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!(
                "multiple primary keys for table \"%s\" are not allowed",
                RelationGetRelationName(heapRel)
            )
        );
    }

    /*
     * Indexes created with NULLS NOT DISTINCT cannot be used for primary key
     * constraints. While there is no direct syntax to reach here, it can be
     * done by creating a separate index and attaching it via ALTER TABLE ..
     * USING INDEX.
     */
    if (*indexInfo).ii_NullsNotDistinct {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("primary keys cannot use NULLS NOT DISTINCT indexes")
        );
    }

    /*
     * Check that all of the attributes in a primary key are marked as not
     * null.  (We don't really expect to see that; it'd mean the parser messed
     * up.  But it seems wise to check anyway.)
     */
    i = 0;
    while i < (*indexInfo).ii_NumIndexKeyAttrs {
        let attnum: AttrNumber = *(&raw const (*indexInfo).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize);
        let atttuple: HeapTuple;
        let attform: Form_pg_attribute;

        if attnum == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("primary keys cannot be expressions")
            );
        }

        /* System attributes are never null, so no need to check */
        if attnum < 0 {
            i += 1;
            continue;
        }

        atttuple = SearchSysCache2(
            ATTNUM,
            ObjectIdGetDatum(RelationGetRelid(heapRel)),
            Int16GetDatum(attnum),
        );
        if !HeapTupleIsValid(atttuple) {
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                attnum as c_int,
                RelationGetRelid(heapRel)
            );
        }
        attform = GETSTRUCT(atttuple) as Form_pg_attribute;

        if !(*attform).attnotnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "primary key column \"%s\" is not marked NOT NULL",
                    NameStr(&raw const (*attform).attname)
                )
            );
        }

        ReleaseSysCache(atttuple);
        i += 1;
    }
}

/*
 *		ConstructTupleDescriptor
 *
 * Build an index tuple descriptor for a new index
 */
unsafe fn ConstructTupleDescriptor(
    heapRelation: Relation,
    indexInfo: *const IndexInfo,
    indexColNames: *const List,
    accessMethodId: Oid,
    collationIds: *const Oid,
    opclassIds: *const Oid,
) -> TupleDesc {
    pg_func!(ConstructTupleDescriptor);
    let numatts: c_int = (*indexInfo).ii_NumIndexAttrs;
    let numkeyatts: c_int = (*indexInfo).ii_NumIndexKeyAttrs;
    let mut colnames_item: *mut ListCell = list_head(indexColNames);
    let mut indexpr_item: *mut ListCell = list_head((*indexInfo).ii_Expressions);
    let amroutine: *const IndexAmRoutine;
    let heapTupDesc: TupleDesc;
    let indexTupDesc: TupleDesc;
    let natts: c_int; /* #atts in heap rel --- for error checks */
    let mut i: c_int;

    /* We need access to the index AM's API struct */
    amroutine = GetIndexAmRoutineByAmId(accessMethodId, false);

    /* ... and to the table's tuple descriptor */
    heapTupDesc = RelationGetDescr(heapRelation);
    natts = (*RelationGetForm(heapRelation)).relnatts as c_int;

    /*
     * allocate the new tuple descriptor
     */
    indexTupDesc = CreateTemplateTupleDesc(numatts);

    /*
     * Fill in the pg_attribute row.
     */
    i = 0;
    while i < numatts {
        let atnum: AttrNumber = *(&raw const (*indexInfo).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize);
        let to: Form_pg_attribute = TupleDescAttr(indexTupDesc, i);
        let mut tuple: HeapTuple;
        let mut typeTup: Form_pg_type;
        let opclassTup: Form_pg_opclass;
        let mut keyType: Oid;

        MemSet(to, 0, ATTRIBUTE_FIXED_PART_SIZE);
        (*to).attnum = (i + 1) as int16;
        (*to).attislocal = true;
        (*to).attcollation = if i < numkeyatts {
            *collationIds.offset(i as isize)
        } else {
            InvalidOid
        };

        /*
         * Set the attribute name as specified by caller.
         */
        if colnames_item.is_null() {
            /* shouldn't happen */
            elog!(ERROR, "too few entries in colnames list");
        }
        namestrcpy(
            &raw mut (*to).attname,
            *lfirst(colnames_item) as *const c_char,
        );
        colnames_item = lnext(indexColNames, colnames_item);

        /*
         * For simple index columns, we copy some pg_attribute fields from the
         * parent relation.  For expressions we have to look at the expression
         * result.
         */
        if atnum != 0 {
            /* Simple index column */
            let from: *const FormData_pg_attribute;

            Assert!(atnum > 0); /* should've been caught above */

            if atnum as c_int > natts {
                /* safety check */
                elog!(ERROR, "invalid column number %d", atnum as c_int);
            }
            from = TupleDescAttr(heapTupDesc, AttrNumberGetAttrOffset(atnum));

            (*to).atttypid = (*from).atttypid;
            (*to).attlen = (*from).attlen;
            (*to).attndims = (*from).attndims;
            (*to).atttypmod = (*from).atttypmod;
            (*to).attbyval = (*from).attbyval;
            (*to).attalign = (*from).attalign;
            (*to).attstorage = (*from).attstorage;
            (*to).attcompression = (*from).attcompression;
        } else {
            /* Expressional index */
            let indexkey: *mut Node;

            if indexpr_item.is_null() {
                /* shouldn't happen */
                elog!(ERROR, "too few entries in indexprs list");
            }
            indexkey = *lfirst(indexpr_item) as *mut Node;
            indexpr_item = lnext((*indexInfo).ii_Expressions, indexpr_item);

            /*
             * Lookup the expression type in pg_type for the type length etc.
             */
            keyType = exprType(indexkey);
            tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(keyType));
            if !HeapTupleIsValid(tuple) {
                elog!(ERROR, "cache lookup failed for type %u", keyType);
            }
            typeTup = GETSTRUCT(tuple) as Form_pg_type;

            /*
             * Assign some of the attributes values. Leave the rest.
             */
            (*to).atttypid = keyType;
            (*to).attlen = (*typeTup).typlen;
            (*to).atttypmod = exprTypmod(indexkey);
            (*to).attbyval = (*typeTup).typbyval;
            (*to).attalign = (*typeTup).typalign;
            (*to).attstorage = (*typeTup).typstorage;

            /*
             * For expression columns, set attcompression invalid, since
             * there's no table column from which to copy the value. Whenever
             * we actually need to compress a value, we'll use whatever the
             * current value of default_toast_compression is at that point in
             * time.
             */
            (*to).attcompression = InvalidCompressionMethod as c_char;

            ReleaseSysCache(tuple);

            /*
             * Make sure the expression yields a type that's safe to store in
             * an index.  We need this defense because we have index opclasses
             * for pseudo-types such as "record", and the actually stored type
             * had better be safe; eg, a named composite type is okay, an
             * anonymous record type is not.  The test is the same as for
             * whether a table column is of a safe type (which is why we
             * needn't check for the non-expression case).
             */
            CheckAttributeType(
                NameStr(&raw const (*to).attname),
                (*to).atttypid,
                (*to).attcollation,
                NIL,
                0,
            );
        }

        /*
         * We do not yet have the correct relation OID for the index, so just
         * set it invalid for now.  InitializeAttributeOids() will fix it
         * later.
         */
        (*to).attrelid = InvalidOid;

        /*
         * Check the opclass and index AM to see if either provides a keytype
         * (overriding the attribute type).  Opclass (if exists) takes
         * precedence.
         */
        keyType = (*amroutine).amkeytype;

        if i < (*indexInfo).ii_NumIndexKeyAttrs {
            tuple = SearchSysCache1(CLAOID, ObjectIdGetDatum(*opclassIds.offset(i as isize)));
            if !HeapTupleIsValid(tuple) {
                elog!(
                    ERROR,
                    "cache lookup failed for opclass %u",
                    *opclassIds.offset(i as isize)
                );
            }
            opclassTup = GETSTRUCT(tuple) as Form_pg_opclass;
            if OidIsValid((*opclassTup).opckeytype) {
                keyType = (*opclassTup).opckeytype;
            }

            /*
             * If keytype is specified as ANYELEMENT, and opcintype is
             * ANYARRAY, then the attribute type must be an array (else it'd
             * not have matched this opclass); use its element type.
             *
             * We could also allow ANYCOMPATIBLE/ANYCOMPATIBLEARRAY here, but
             * there seems no need to do so; there's no reason to declare an
             * opclass as taking ANYCOMPATIBLEARRAY rather than ANYARRAY.
             */
            if keyType == ANYELEMENTOID as Oid && (*opclassTup).opcintype == ANYARRAYOID as Oid {
                keyType = get_base_element_type((*to).atttypid);
                if !OidIsValid(keyType) {
                    elog!(
                        ERROR,
                        "could not get element type of array type %u",
                        (*to).atttypid
                    );
                }
            }

            ReleaseSysCache(tuple);
        }

        /*
         * If a key type different from the heap value is specified, update
         * the type-related fields in the index tupdesc.
         */
        if OidIsValid(keyType) && keyType != (*to).atttypid {
            tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(keyType));
            if !HeapTupleIsValid(tuple) {
                elog!(ERROR, "cache lookup failed for type %u", keyType);
            }
            typeTup = GETSTRUCT(tuple) as Form_pg_type;

            (*to).atttypid = keyType;
            (*to).atttypmod = -1;
            (*to).attlen = (*typeTup).typlen;
            (*to).attbyval = (*typeTup).typbyval;
            (*to).attalign = (*typeTup).typalign;
            (*to).attstorage = (*typeTup).typstorage;
            /* As above, use the default compression method in this case */
            (*to).attcompression = InvalidCompressionMethod as c_char;

            ReleaseSysCache(tuple);
        }

        populate_compact_attribute(indexTupDesc, i);
        i += 1;
    }

    TupleDescFinalize(indexTupDesc);

    indexTupDesc
}

/* ----------------------------------------------------------------
 *		InitializeAttributeOids
 * ----------------------------------------------------------------
 */
unsafe fn InitializeAttributeOids(indexRelation: Relation, numatts: c_int, indexoid: Oid) {
    let tupleDescriptor: TupleDesc;
    let mut i: c_int;

    tupleDescriptor = RelationGetDescr(indexRelation);

    i = 0;
    while i < numatts {
        (*TupleDescAttr(tupleDescriptor, i)).attrelid = indexoid;
        i += 1;
    }
}

/* ----------------------------------------------------------------
 *		AppendAttributeTuples
 * ----------------------------------------------------------------
 */
unsafe fn AppendAttributeTuples(
    indexRelation: Relation,
    attopts: *const Datum,
    stattargets: *const NullableDatum,
) {
    let pg_attribute: Relation;
    let indstate: CatalogIndexState;
    let indexTupDesc: TupleDesc;
    let mut attrs_extra: *mut FormExtraData_pg_attribute = null_mut();

    if !attopts.is_null() {
        attrs_extra =
            palloc0_array::<FormExtraData_pg_attribute>((*(*indexRelation).rd_att).natts as Size);

        let mut i: c_int = 0;
        while i < (*(*indexRelation).rd_att).natts {
            if *attopts.offset(i as isize) != 0 {
                (*attrs_extra.offset(i as isize)).attoptions.value = *attopts.offset(i as isize);
            } else {
                (*attrs_extra.offset(i as isize)).attoptions.isnull = true;
            }

            if !stattargets.is_null() {
                (*attrs_extra.offset(i as isize)).attstattarget = *stattargets.offset(i as isize);
            } else {
                (*attrs_extra.offset(i as isize)).attstattarget.isnull = true;
            }
            i += 1;
        }
    }

    /*
     * open the attribute relation and its indexes
     */
    pg_attribute = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    indstate = CatalogOpenIndexes(pg_attribute);

    /*
     * insert data from new index's tupdesc into pg_attribute
     */
    indexTupDesc = RelationGetDescr(indexRelation);

    InsertPgAttributeTuples(
        pg_attribute,
        indexTupDesc,
        InvalidOid,
        attrs_extra,
        indstate,
    );

    CatalogCloseIndexes(indstate);

    table_close(pg_attribute, RowExclusiveLock);
}

/* ----------------------------------------------------------------
 *		UpdateIndexRelation
 *
 * Construct and insert a new entry in the pg_index catalog
 * ----------------------------------------------------------------
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)] /* parentIndexId is unused in the C too */
unsafe fn UpdateIndexRelation(
    indexoid: Oid,
    heapoid: Oid,
    parentIndexId: Oid,
    indexInfo: *const IndexInfo,
    collationOids: *const Oid,
    opclassOids: *const Oid,
    coloptions: *const int16,
    primary: bool,
    isexclusion: bool,
    immediate: bool,
    isvalid: bool,
    isready: bool,
) {
    let indkey: *mut int2vector;
    let indcollation: *mut oidvector;
    let indclass: *mut oidvector;
    let indoption: *mut int2vector;
    let exprsDatum: Datum;
    let predDatum: Datum;
    let mut values = MaybeUninit::<[Datum; Natts_pg_index as usize]>::uninit();
    let mut nulls: [bool; Natts_pg_index as usize] = [false; Natts_pg_index as usize];
    let pg_index: Relation;
    let tuple: HeapTuple;
    let mut i: c_int;

    /*
     * Copy the index key, opclass, and indoption info into arrays (should we
     * make the caller pass them like this to start with?)
     */
    indkey = buildint2vector(core::ptr::null(), (*indexInfo).ii_NumIndexAttrs);
    i = 0;
    while i < (*indexInfo).ii_NumIndexAttrs {
        *(&raw mut (*indkey).values)
            .cast::<int16>()
            .offset(i as isize) = *(&raw const (*indexInfo).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize);
        i += 1;
    }
    indcollation = buildoidvector(collationOids, (*indexInfo).ii_NumIndexKeyAttrs);
    indclass = buildoidvector(opclassOids, (*indexInfo).ii_NumIndexKeyAttrs);
    indoption = buildint2vector(coloptions, (*indexInfo).ii_NumIndexKeyAttrs);

    /*
     * Convert the index expressions (if any) to a text datum
     */
    if (*indexInfo).ii_Expressions != NIL {
        let exprsString: *mut c_char;

        exprsString = nodeToString((*indexInfo).ii_Expressions as *const c_void);
        exprsDatum = CStringGetTextDatum(exprsString);
        pfree(exprsString as *mut c_void);
    } else {
        exprsDatum = 0 as Datum;
    }

    /*
     * Convert the index predicate (if any) to a text datum.  Note we convert
     * implicit-AND format to normal explicit-AND for storage.
     */
    if (*indexInfo).ii_Predicate != NIL {
        let predString: *mut c_char;

        predString = nodeToString(make_ands_explicit((*indexInfo).ii_Predicate) as *const c_void);
        predDatum = CStringGetTextDatum(predString);
        pfree(predString as *mut c_void);
    } else {
        predDatum = 0 as Datum;
    }

    /*
     * open the system catalog index relation
     */
    pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);

    /*
     * Build a pg_index tuple
     */
    let v = values.as_mut_ptr().cast::<Datum>();
    *v.offset((Anum_pg_index_indexrelid - 1) as isize) = ObjectIdGetDatum(indexoid);
    *v.offset((Anum_pg_index_indrelid - 1) as isize) = ObjectIdGetDatum(heapoid);
    *v.offset((Anum_pg_index_indnatts - 1) as isize) =
        Int16GetDatum((*indexInfo).ii_NumIndexAttrs as int16);
    *v.offset((Anum_pg_index_indnkeyatts - 1) as isize) =
        Int16GetDatum((*indexInfo).ii_NumIndexKeyAttrs as int16);
    *v.offset((Anum_pg_index_indisunique - 1) as isize) = BoolGetDatum((*indexInfo).ii_Unique);
    *v.offset((Anum_pg_index_indnullsnotdistinct - 1) as isize) =
        BoolGetDatum((*indexInfo).ii_NullsNotDistinct);
    *v.offset((Anum_pg_index_indisprimary - 1) as isize) = BoolGetDatum(primary);
    *v.offset((Anum_pg_index_indisexclusion - 1) as isize) = BoolGetDatum(isexclusion);
    *v.offset((Anum_pg_index_indimmediate - 1) as isize) = BoolGetDatum(immediate);
    *v.offset((Anum_pg_index_indisclustered - 1) as isize) = BoolGetDatum(false);
    *v.offset((Anum_pg_index_indisvalid - 1) as isize) = BoolGetDatum(isvalid);
    *v.offset((Anum_pg_index_indcheckxmin - 1) as isize) = BoolGetDatum(false);
    *v.offset((Anum_pg_index_indisready - 1) as isize) = BoolGetDatum(isready);
    *v.offset((Anum_pg_index_indislive - 1) as isize) = BoolGetDatum(true);
    *v.offset((Anum_pg_index_indisreplident - 1) as isize) = BoolGetDatum(false);
    *v.offset((Anum_pg_index_indkey - 1) as isize) = PointerGetDatum(indkey);
    *v.offset((Anum_pg_index_indcollation - 1) as isize) = PointerGetDatum(indcollation);
    *v.offset((Anum_pg_index_indclass - 1) as isize) = PointerGetDatum(indclass);
    *v.offset((Anum_pg_index_indoption - 1) as isize) = PointerGetDatum(indoption);
    *v.offset((Anum_pg_index_indexprs - 1) as isize) = exprsDatum;
    if exprsDatum == 0 as Datum {
        nulls[(Anum_pg_index_indexprs - 1) as usize] = true;
    }
    *v.offset((Anum_pg_index_indpred - 1) as isize) = predDatum;
    if predDatum == 0 as Datum {
        nulls[(Anum_pg_index_indpred - 1) as usize] = true;
    }

    tuple = heap_form_tuple(
        RelationGetDescr(pg_index),
        values.as_ptr().cast::<Datum>(),
        nulls.as_ptr(),
    );

    /*
     * insert the tuple into the pg_index catalog
     */
    CatalogTupleInsert(pg_index, tuple);

    /*
     * close the relation and free the tuple
     */
    table_close(pg_index, RowExclusiveLock);
    heap_freetuple(tuple);
}

/*
 * index_create
 *
 * heapRelation: table to build index on (suitably locked by caller)
 * indexRelationName: what it say
 * indexRelationId: normally, pass InvalidOid to let this routine
 *		generate an OID for the index.  During bootstrap this may be
 *		nonzero to specify a preselected OID.
 * parentIndexRelid: if creating an index partition, the OID of the
 *		parent index; otherwise InvalidOid.
 * parentConstraintId: if creating a constraint on a partition, the OID
 *		of the constraint in the parent; otherwise InvalidOid.
 * relFileNumber: normally, pass InvalidRelFileNumber to get new storage.
 *		May be nonzero to attach an existing valid build.
 * indexInfo: same info executor uses to insert into the index
 * indexColNames: column names to use for index (List of char *)
 * accessMethodId: OID of index AM to use
 * tableSpaceId: OID of tablespace to use
 * collationIds: array of collation OIDs, one per index column
 * opclassIds: array of index opclass OIDs, one per index column
 * coloptions: array of per-index-column indoption settings
 * reloptions: AM-specific options
 * flags: bitmask that can include any combination of these bits:
 *		INDEX_CREATE_IS_PRIMARY
 *			the index is a primary key
 *		INDEX_CREATE_ADD_CONSTRAINT:
 *			invoke index_constraint_create also
 *		INDEX_CREATE_SKIP_BUILD:
 *			skip the index_build() step for the moment; caller must do it
 *			later (typically via reindex_index())
 *		INDEX_CREATE_CONCURRENT:
 *			do not lock the table against writers.  The index will be
 *			marked "invalid" and the caller must take additional steps
 *			to fix it up.
 *		INDEX_CREATE_IF_NOT_EXISTS:
 *			do not throw an error if a relation with the same name
 *			already exists.
 *		INDEX_CREATE_PARTITIONED:
 *			create a partitioned index (table must be partitioned)
 *		INDEX_CREATE_SUPPRESS_PROGRESS:
 *			don't report progress during the index build.
 *		INDEX_CREATE_DEFERRABLE:
 *			index supports a deferrable constraint, mark it as
 *			non-immediate (indimmediate = false).
 *
 * constr_flags: flags passed to index_constraint_create
 *		(only if INDEX_CREATE_ADD_CONSTRAINT is set)
 * allow_system_table_mods: allow table to be a system catalog
 * is_internal: if true, post creation hook for new index
 * constraintId: if not NULL, receives OID of created constraint
 *
 * Returns the OID of the created index.
 *
 * NB: Caller is responsible for ensuring the user has USAGE on all types
 * indexInfo->ii_{Expressions,Predicate} depend on.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn index_create(
    heapRelation: Relation,
    indexRelationName: *const c_char,
    mut indexRelationId: Oid,
    parentIndexRelid: Oid,
    parentConstraintId: Oid,
    mut relFileNumber: RelFileNumber,
    indexInfo: *mut IndexInfo,
    indexColNames: *const List,
    accessMethodId: Oid,
    tableSpaceId: Oid,
    collationIds: *const Oid,
    opclassIds: *const Oid,
    opclassOptions: *const Datum,
    coloptions: *const int16,
    stattargets: *const NullableDatum,
    reloptions: Datum,
    flags: uint16,
    constr_flags: uint16,
    allow_system_table_mods: bool,
    is_internal: bool,
    constraintId: *mut Oid,
) -> Oid {
    pg_func!(index_create);
    let heapRelationId: Oid = RelationGetRelid(heapRelation);
    let pg_class: Relation;
    let indexRelation: Relation;
    let indexTupDesc: TupleDesc;
    let shared_relation: bool;
    let mapped_relation: bool;
    let is_exclusion: bool;
    let namespaceId: Oid;
    let mut i: c_int;
    let relpersistence: c_char;
    let isprimary: bool = (flags as c_int & INDEX_CREATE_IS_PRIMARY) != 0;
    let invalid: bool = (flags as c_int & INDEX_CREATE_INVALID) != 0;
    let concurrent: bool = (flags as c_int & INDEX_CREATE_CONCURRENT) != 0;
    let partitioned: bool = (flags as c_int & INDEX_CREATE_PARTITIONED) != 0;
    let progress: bool = (flags as c_int & INDEX_CREATE_SUPPRESS_PROGRESS) == 0;
    let relkind: c_char;
    let mut relfrozenxid: TransactionId = 0;
    let mut relminmxid: MultiXactId = 0;
    let create_storage: bool = !RelFileNumberIsValid(relFileNumber);

    /* constraint flags can only be set when a constraint is requested */
    Assert!((constr_flags == 0) || ((flags as c_int & INDEX_CREATE_ADD_CONSTRAINT) != 0));
    /* partitioned indexes must never be "built" by themselves */
    Assert!(!partitioned || (flags as c_int & INDEX_CREATE_SKIP_BUILD) != 0);

    relkind = if partitioned {
        RELKIND_PARTITIONED_INDEX as c_char
    } else {
        RELKIND_INDEX as c_char
    };
    is_exclusion = !(*indexInfo).ii_ExclusionOps.is_null();

    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    /*
     * The index will be in the same namespace as its parent table, and is
     * shared across databases if and only if the parent is.  Likewise, it
     * will use the relfilenumber map if and only if the parent does; and it
     * inherits the parent's relpersistence.
     */
    namespaceId = RelationGetNamespace(heapRelation);
    shared_relation = (*(*heapRelation).rd_rel).relisshared;
    mapped_relation = RelationIsMapped(heapRelation);
    relpersistence = (*(*heapRelation).rd_rel).relpersistence;

    /*
     * check parameters
     */
    if (*indexInfo).ii_NumIndexAttrs < 1 {
        elog!(ERROR, "must index at least one column");
    }

    if !allow_system_table_mods && IsSystemRelation(heapRelation) && IsNormalProcessingMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("user-defined indexes on system catalog tables are not supported")
        );
    }

    /*
     * Btree text_pattern_ops uses texteq as the equality operator, which is
     * fine as long as the collation is deterministic; texteq then reduces to
     * bitwise equality and so it is semantically compatible with the other
     * operators and functions in that opclass.  But with a nondeterministic
     * collation, texteq could yield results that are incompatible with the
     * actual behavior of the index (which is determined by the opclass's
     * comparison function).  We prevent such problems by refusing creation of
     * an index with that opclass and a nondeterministic collation.
     *
     * The same applies to varchar_pattern_ops and bpchar_pattern_ops.  If we
     * find more cases, we might decide to create a real mechanism for marking
     * opclasses as incompatible with nondeterminism; but for now, this small
     * hack suffices.
     *
     * Another solution is to use a special operator, not texteq, as the
     * equality opclass member; but that is undesirable because it would
     * prevent index usage in many queries that work fine today.
     */
    i = 0;
    while i < (*indexInfo).ii_NumIndexKeyAttrs {
        let collation: Oid = *collationIds.offset(i as isize);
        let opclass: Oid = *opclassIds.offset(i as isize);

        if collation != 0 {
            if (opclass == TEXT_BTREE_PATTERN_OPS_OID as Oid
                || opclass == VARCHAR_BTREE_PATTERN_OPS_OID as Oid
                || opclass == BPCHAR_BTREE_PATTERN_OPS_OID as Oid)
                && !get_collation_isdeterministic(collation)
            {
                let classtup: HeapTuple;

                classtup = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
                if !HeapTupleIsValid(classtup) {
                    elog!(ERROR, "cache lookup failed for operator class %u", opclass);
                }
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "nondeterministic collations are not supported for operator class \"%s\"",
                        NameStr(&raw const (*(GETSTRUCT(classtup) as Form_pg_opclass)).opcname)
                    )
                );
                /* never reached, after the ERROR above; carried over as the C has it */
                #[allow(unreachable_code)]
                {
                    ReleaseSysCache(classtup);
                }
            }
        }
        i += 1;
    }

    /*
     * Concurrent index build on a system catalog is unsafe because we tend to
     * release locks before committing in catalogs.
     */
    if concurrent && IsCatalogRelation(heapRelation) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("concurrent index creation on system catalog tables is not supported")
        );
    }

    /*
     * This case is currently not supported.  There's no way to ask for it in
     * the grammar with CREATE INDEX, but it can happen with REINDEX.
     */
    if concurrent && is_exclusion {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("concurrent index creation for exclusion constraints is not supported")
        );
    }

    /*
     * We cannot allow indexing a shared relation after initdb (because
     * there's no way to make the entry in other databases' pg_class).
     */
    if shared_relation && !IsBootstrapProcessingMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("shared indexes cannot be created after initdb")
        );
    }

    /*
     * Shared relations must be in pg_global, too (last-ditch check)
     */
    if shared_relation && tableSpaceId != GLOBALTABLESPACE_OID as Oid {
        elog!(
            ERROR,
            "shared relations must be placed in pg_global tablespace"
        );
    }

    /*
     * Check for duplicate name (both as to the index, and as to the
     * associated constraint if any).  Such cases would fail on the relevant
     * catalogs' unique indexes anyway, but we prefer to give a friendlier
     * error message.
     */
    if get_relname_relid(indexRelationName, namespaceId) != 0 {
        if (flags as c_int & INDEX_CREATE_IF_NOT_EXISTS) != 0 {
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_TABLE),
                errmsg!(
                    "relation \"%s\" already exists, skipping",
                    indexRelationName
                )
            );
            table_close(pg_class, RowExclusiveLock);
            return InvalidOid;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_TABLE),
            errmsg!("relation \"%s\" already exists", indexRelationName)
        );
    }

    if (flags as c_int & INDEX_CREATE_ADD_CONSTRAINT) != 0
        && ConstraintNameIsUsed(CONSTRAINT_RELATION, heapRelationId, indexRelationName)
    {
        /*
         * INDEX_CREATE_IF_NOT_EXISTS does not apply here, since the
         * conflicting constraint is not an index.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "constraint \"%s\" for relation \"%s\" already exists",
                indexRelationName,
                RelationGetRelationName(heapRelation)
            )
        );
    }

    /*
     * construct tuple descriptor for index tuples
     */
    indexTupDesc = ConstructTupleDescriptor(
        heapRelation,
        indexInfo,
        indexColNames,
        accessMethodId,
        collationIds,
        opclassIds,
    );

    /*
     * Allocate an OID for the index, unless we were told what to use.
     *
     * The OID will be the relfilenumber as well, so make sure it doesn't
     * collide with either pg_class OIDs or existing physical files.
     */
    if !OidIsValid(indexRelationId) {
        /* Use binary-upgrade override for pg_class.oid and relfilenumber */
        if IsBinaryUpgrade {
            if !OidIsValid(binary_upgrade_next_index_pg_class_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("pg_class index OID value not set when in binary upgrade mode")
                );
            }

            indexRelationId = binary_upgrade_next_index_pg_class_oid;
            binary_upgrade_next_index_pg_class_oid = InvalidOid;

            /* Override the index relfilenumber */
            if (relkind == RELKIND_INDEX as c_char)
                && (!RelFileNumberIsValid(binary_upgrade_next_index_pg_class_relfilenumber))
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("index relfilenumber value not set when in binary upgrade mode")
                );
            }
            relFileNumber = binary_upgrade_next_index_pg_class_relfilenumber;
            binary_upgrade_next_index_pg_class_relfilenumber = InvalidRelFileNumber;

            /*
             * Note that we want create_storage = true for binary upgrade. The
             * storage we create here will be replaced later, but we need to
             * have something on disk in the meanwhile.
             */
            Assert!(create_storage);
        } else {
            indexRelationId = GetNewRelFileNumber(tableSpaceId, pg_class, relpersistence);
        }
    }

    /*
     * create the index relation's relcache entry and, if necessary, the
     * physical disk file. (If we fail further down, it's the smgr's
     * responsibility to remove the disk file again, if any.)
     */
    indexRelation = heap_create(
        indexRelationName,
        namespaceId,
        tableSpaceId,
        indexRelationId,
        relFileNumber,
        accessMethodId,
        indexTupDesc,
        relkind,
        relpersistence,
        shared_relation,
        mapped_relation,
        allow_system_table_mods,
        &raw mut relfrozenxid,
        &raw mut relminmxid,
        create_storage,
    );

    Assert!(relfrozenxid == InvalidTransactionId);
    Assert!(relminmxid == InvalidMultiXactId);
    Assert!(indexRelationId == RelationGetRelid(indexRelation));

    /*
     * Obtain exclusive lock on it.  Although no other transactions can see it
     * until we commit, this prevents deadlock-risk complaints from lock
     * manager in cases such as CLUSTER.
     */
    LockRelation(indexRelation, AccessExclusiveLock);

    /*
     * Fill in fields of the index's pg_class entry that are not set correctly
     * by heap_create.
     *
     * XXX should have a cleaner way to create cataloged indexes
     */
    (*(*indexRelation).rd_rel).relowner = (*(*heapRelation).rd_rel).relowner;
    (*(*indexRelation).rd_rel).relam = accessMethodId;
    (*(*indexRelation).rd_rel).relispartition = OidIsValid(parentIndexRelid);

    /*
     * store index's pg_class entry
     */
    InsertPgClassTuple(
        pg_class,
        indexRelation,
        RelationGetRelid(indexRelation),
        0 as Datum,
        reloptions,
    );

    /* done with pg_class */
    table_close(pg_class, RowExclusiveLock);

    /*
     * now update the object id's of all the attribute tuple forms in the
     * index relation's tuple descriptor
     */
    InitializeAttributeOids(
        indexRelation,
        (*indexInfo).ii_NumIndexAttrs,
        indexRelationId,
    );

    /*
     * append ATTRIBUTE tuples for the index
     */
    AppendAttributeTuples(indexRelation, opclassOptions, stattargets);

    /* ----------------
     *	  update pg_index
     *	  (append INDEX tuple)
     *
     *	  Note that this stows away a representation of "predicate".
     *	  (Or, could define a rule to maintain the predicate) --Nels, Feb '92
     * ----------------
     */
    UpdateIndexRelation(
        indexRelationId,
        heapRelationId,
        parentIndexRelid,
        indexInfo,
        collationIds,
        opclassIds,
        coloptions,
        isprimary,
        is_exclusion,
        (constr_flags as c_int & INDEX_CONSTR_CREATE_DEFERRABLE) == 0
            && (flags as c_int & INDEX_CREATE_DEFERRABLE) == 0,
        !concurrent && !invalid,
        !concurrent,
    );

    /*
     * Register relcache invalidation on the indexes' heap relation, to
     * maintain consistency of its index list
     */
    CacheInvalidateRelcache(heapRelation);

    /* update pg_inherits and the parent's relhassubclass, if needed */
    if OidIsValid(parentIndexRelid) {
        StoreSingleInheritance(indexRelationId, parentIndexRelid, 1);
        LockRelationOid(parentIndexRelid, ShareUpdateExclusiveLock);
        SetRelationHasSubclass(parentIndexRelid, true);
    }

    /*
     * Register constraint and dependencies for the index.
     *
     * If the index is from a CONSTRAINT clause, construct a pg_constraint
     * entry.  The index will be linked to the constraint, which in turn is
     * linked to the table.  If it's not a CONSTRAINT, we need to make a
     * dependency directly on the table.
     *
     * We don't need a dependency on the namespace, because there'll be an
     * indirect dependency via our parent table.
     *
     * During bootstrap we can't register any dependencies, and we don't try
     * to make a constraint either.
     */
    if !IsBootstrapProcessingMode() {
        let mut myself: ObjectAddress = zeroed(); /* uninitialized in the C */
        let mut referenced: ObjectAddress = zeroed(); /* uninitialized in the C */
        let mut addrs: *mut ObjectAddresses;

        ObjectAddressSet(&raw mut myself, RelationRelationId as Oid, indexRelationId);

        if (flags as c_int & INDEX_CREATE_ADD_CONSTRAINT) != 0 {
            let constraintType: c_char;
            let localaddr: ObjectAddress;

            if isprimary {
                constraintType = CONSTRAINT_PRIMARY as c_char;
            } else if (*indexInfo).ii_Unique {
                constraintType = CONSTRAINT_UNIQUE as c_char;
            } else if is_exclusion {
                constraintType = CONSTRAINT_EXCLUSION as c_char;
            } else {
                elog!(ERROR, "constraint must be PRIMARY, UNIQUE or EXCLUDE");
                /* keep compiler quiet: never reached, after the ERROR above */
                #[allow(unreachable_code)]
                {
                    constraintType = 0;
                }
            }

            localaddr = index_constraint_create(
                heapRelation,
                indexRelationId,
                parentConstraintId,
                indexInfo,
                indexRelationName,
                constraintType,
                constr_flags,
                allow_system_table_mods,
                is_internal,
            );
            if !constraintId.is_null() {
                *constraintId = localaddr.objectId;
            }
        } else {
            let mut have_simple_col: bool = false;

            addrs = new_object_addresses();

            /* Create auto dependencies on simply-referenced columns */
            i = 0;
            while i < (*indexInfo).ii_NumIndexAttrs {
                if *(&raw const (*indexInfo).ii_IndexAttrNumbers)
                    .cast::<AttrNumber>()
                    .offset(i as isize)
                    != 0
                {
                    ObjectAddressSubSet(
                        &raw mut referenced,
                        RelationRelationId as Oid,
                        heapRelationId,
                        *(&raw const (*indexInfo).ii_IndexAttrNumbers)
                            .cast::<AttrNumber>()
                            .offset(i as isize) as int32,
                    );
                    add_exact_object_address(&raw const referenced, addrs);
                    have_simple_col = true;
                }
                i += 1;
            }

            /*
             * If there are no simply-referenced columns, give the index an
             * auto dependency on the whole table.  In most cases, this will
             * be redundant, but it might not be if the index expressions and
             * predicate contain no Vars or only whole-row Vars.
             */
            if !have_simple_col {
                ObjectAddressSet(
                    &raw mut referenced,
                    RelationRelationId as Oid,
                    heapRelationId,
                );
                add_exact_object_address(&raw const referenced, addrs);
            }

            record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_AUTO);
            free_object_addresses(addrs);
        }

        /*
         * If this is an index partition, create partition dependencies on
         * both the parent index and the table.  (Note: these must be *in
         * addition to*, not instead of, all other dependencies.  Otherwise
         * we'll be short some dependencies after DETACH PARTITION.)
         */
        if OidIsValid(parentIndexRelid) {
            ObjectAddressSet(
                &raw mut referenced,
                RelationRelationId as Oid,
                parentIndexRelid,
            );
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                DEPENDENCY_PARTITION_PRI,
            );

            ObjectAddressSet(
                &raw mut referenced,
                RelationRelationId as Oid,
                heapRelationId,
            );
            recordDependencyOn(
                &raw const myself,
                &raw const referenced,
                DEPENDENCY_PARTITION_SEC,
            );
        }

        /* placeholder for normal dependencies */
        addrs = new_object_addresses();

        /* Store dependency on collations */

        /* The default collation is pinned, so don't bother recording it */
        i = 0;
        while i < (*indexInfo).ii_NumIndexKeyAttrs {
            if OidIsValid(*collationIds.offset(i as isize))
                && *collationIds.offset(i as isize) != DEFAULT_COLLATION_OID as Oid
            {
                ObjectAddressSet(
                    &raw mut referenced,
                    CollationRelationId as Oid,
                    *collationIds.offset(i as isize),
                );
                add_exact_object_address(&raw const referenced, addrs);
            }
            i += 1;
        }

        /* Store dependency on operator classes */
        i = 0;
        while i < (*indexInfo).ii_NumIndexKeyAttrs {
            ObjectAddressSet(
                &raw mut referenced,
                OperatorClassRelationId as Oid,
                *opclassIds.offset(i as isize),
            );
            add_exact_object_address(&raw const referenced, addrs);
            i += 1;
        }

        record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
        free_object_addresses(addrs);

        /* Store dependencies on anything mentioned in index expressions */
        if !(*indexInfo).ii_Expressions.is_null() {
            recordDependencyOnSingleRelExpr(
                &raw const myself,
                (*indexInfo).ii_Expressions as *mut Node,
                heapRelationId,
                DEPENDENCY_NORMAL,
                DEPENDENCY_AUTO,
                false,
            );
        }

        /* Store dependencies on anything mentioned in predicate */
        if !(*indexInfo).ii_Predicate.is_null() {
            recordDependencyOnSingleRelExpr(
                &raw const myself,
                (*indexInfo).ii_Predicate as *mut Node,
                heapRelationId,
                DEPENDENCY_NORMAL,
                DEPENDENCY_AUTO,
                false,
            );
        }
    } else {
        /* Bootstrap mode - assert we weren't asked for constraint support */
        Assert!((flags as c_int & INDEX_CREATE_ADD_CONSTRAINT) == 0);
    }

    /* Post creation hook for new index */
    InvokeObjectPostCreateHookArg(RelationRelationId as Oid, indexRelationId, 0, is_internal);

    /*
     * Advance the command counter so that we can see the newly-entered
     * catalog tuples for the index.
     */
    CommandCounterIncrement();

    /*
     * In bootstrap mode, we have to fill in the index strategy structure with
     * information from the catalogs.  If we aren't bootstrapping, then the
     * relcache entry has already been rebuilt thanks to sinval update during
     * CommandCounterIncrement.
     */
    if IsBootstrapProcessingMode() {
        RelationInitIndexAccessInfo(indexRelation);
    } else {
        Assert!(!(*indexRelation).rd_indexcxt.is_null());
    }

    (*(*indexRelation).rd_index).indnkeyatts = (*indexInfo).ii_NumIndexKeyAttrs as int16;

    /* Validate opclass-specific options */
    if !opclassOptions.is_null() {
        i = 0;
        while i < (*indexInfo).ii_NumIndexKeyAttrs {
            let _ = index_opclass_options(
                indexRelation,
                (i + 1) as AttrNumber,
                *opclassOptions.offset(i as isize),
                true,
            );
            i += 1;
        }
    }

    /*
     * If this is bootstrap (initdb) time, then we don't actually fill in the
     * index yet.  We'll be creating more indexes and classes later, so we
     * delay filling them in until just before we're done with bootstrapping.
     * Similarly, if the caller specified to skip the build then filling the
     * index is delayed till later (ALTER TABLE can save work in some cases
     * with this).  Otherwise, we call the AM routine that constructs the
     * index.
     */
    if IsBootstrapProcessingMode() {
        index_register(heapRelationId, indexRelationId, indexInfo);
    } else if (flags as c_int & INDEX_CREATE_SKIP_BUILD) != 0 {
        /*
         * Caller is responsible for filling the index later on.  However,
         * we'd better make sure that the heap relation is correctly marked as
         * having an index.
         */
        index_update_stats(heapRelation, true, -1.0);
        /* Make the above update visible */
        CommandCounterIncrement();
    } else {
        index_build(
            heapRelation,
            indexRelation,
            indexInfo,
            false,
            true,
            progress,
        );
    }

    /*
     * Close the index; but we keep the lock that we acquired above until end
     * of transaction.  Closing the heap is caller's responsibility.
     */
    index_close(indexRelation, NoLock);

    indexRelationId
}

/*
 * index_create_copy
 *
 * Create an index based on the definition of the one provided by caller.  The
 * index is inserted into catalogs.  'flags' are passed directly to
 * index_create.
 *
 * "tablespaceOid" is the tablespace to use for this index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_create_copy(
    heapRelation: Relation,
    mut flags: uint16,
    oldIndexId: Oid,
    tablespaceOid: Oid,
    newName: *const c_char,
) -> Oid {
    pg_func!(index_create_copy);
    let indexRelation: Relation;
    let oldInfo: *mut IndexInfo;
    let newInfo: *mut IndexInfo;
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut newIndexId: Oid =
        InvalidOid;
    let concurrently: bool = (flags as c_int & INDEX_CREATE_CONCURRENT) != 0;
    let indexTuple: HeapTuple;
    let classTuple: HeapTuple;
    let indclassDatum: Datum;
    let colOptionDatum: Datum;
    let reloptionsDatum: Datum;
    let opclassOptions: *mut Datum;
    let indclass: *mut oidvector;
    let indcoloptions: *mut int2vector;
    let stattargets: *mut NullableDatum;
    let mut isnull: bool = false;
    let mut indexColNames: *mut List = NIL;
    let mut indexExprs: *mut List = NIL;
    let mut indexPreds: *mut List = NIL;
    let indexForm: Form_pg_index;

    indexRelation = index_open(oldIndexId, RowExclusiveLock);

    /* The new index needs some information from the old index */
    oldInfo = BuildIndexInfo(indexRelation);

    /*
     * Concurrent build of an index with exclusion constraints is not
     * supported.
     */
    if !(*oldInfo).ii_ExclusionOps.is_null() && concurrently {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("concurrent index creation for exclusion constraints is not supported")
        );
    }

    /* Get the array of class and column options IDs from index info */
    indexTuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(oldIndexId));
    if !HeapTupleIsValid(indexTuple) {
        elog!(ERROR, "cache lookup failed for index %u", oldIndexId);
    }

    indexForm = GETSTRUCT(indexTuple) as Form_pg_index;

    /* Old index is deferrable, do the same for the new index */
    if !(*indexForm).indimmediate {
        flags = (flags as c_int | INDEX_CREATE_DEFERRABLE) as uint16;
    }

    indclassDatum =
        SysCacheGetAttrNotNull(INDEXRELID, indexTuple, Anum_pg_index_indclass as AttrNumber);
    indclass = DatumGetPointer(indclassDatum) as *mut oidvector;

    colOptionDatum = SysCacheGetAttrNotNull(
        INDEXRELID,
        indexTuple,
        Anum_pg_index_indoption as AttrNumber,
    );
    indcoloptions = DatumGetPointer(colOptionDatum) as *mut int2vector;

    /* Fetch reloptions of index if any */
    classTuple = SearchSysCache1(RELOID, ObjectIdGetDatum(oldIndexId));
    if !HeapTupleIsValid(classTuple) {
        elog!(ERROR, "cache lookup failed for relation %u", oldIndexId);
    }
    reloptionsDatum = SysCacheGetAttr(
        RELOID,
        classTuple,
        Anum_pg_class_reloptions as AttrNumber,
        &raw mut isnull,
    );

    /*
     * Fetch the list of expressions and predicates directly from the
     * catalogs.  This cannot rely on the information from IndexInfo of the
     * old index as these have been flattened for the planner.
     */
    if (*oldInfo).ii_Expressions != NIL {
        let exprDatum: Datum;
        let exprString: *mut c_char;

        exprDatum =
            SysCacheGetAttrNotNull(INDEXRELID, indexTuple, Anum_pg_index_indexprs as AttrNumber);
        exprString = TextDatumGetCString(exprDatum);
        indexExprs = stringToNode(exprString) as *mut List;
        pfree(exprString as *mut c_void);
    }
    if (*oldInfo).ii_Predicate != NIL {
        let predDatum: Datum;
        let predString: *mut c_char;

        predDatum =
            SysCacheGetAttrNotNull(INDEXRELID, indexTuple, Anum_pg_index_indpred as AttrNumber);
        predString = TextDatumGetCString(predDatum);
        indexPreds = stringToNode(predString) as *mut List;

        /* Also convert to implicit-AND format */
        indexPreds = make_ands_implicit(indexPreds as *mut Expr);
        pfree(predString as *mut c_void);
    }

    /*
     * Build the index information for the new index.
     */
    newInfo = makeIndexInfo(
        (*oldInfo).ii_NumIndexAttrs,
        (*oldInfo).ii_NumIndexKeyAttrs,
        (*oldInfo).ii_Am,
        indexExprs,
        indexPreds,
        (*oldInfo).ii_Unique,
        (*oldInfo).ii_NullsNotDistinct,
        !concurrently, /* isready */
        concurrently,  /* concurrent */
        (*(*indexRelation).rd_indam).amsummarizing,
        (*oldInfo).ii_WithoutOverlaps,
    );

    /* fetch exclusion constraint info if any */
    if (*(*indexRelation).rd_index).indisexclusion {
        /*
         * XXX Beware: we're making newInfo point to oldInfo-owned memory.  It
         * would be more orthodox to palloc+memcpy, but we don't need that
         * here at present.
         */
        (*newInfo).ii_ExclusionOps = (*oldInfo).ii_ExclusionOps;
        (*newInfo).ii_ExclusionProcs = (*oldInfo).ii_ExclusionProcs;
        (*newInfo).ii_ExclusionStrats = (*oldInfo).ii_ExclusionStrats;
    }

    /*
     * Extract the list of column names and the column numbers for the new
     * index information.  All this information will be used for the index
     * creation.
     */
    let mut i: c_int = 0;
    while i < (*oldInfo).ii_NumIndexAttrs {
        let indexTupDesc: TupleDesc = RelationGetDescr(indexRelation);
        let att: Form_pg_attribute = TupleDescAttr(indexTupDesc, i);

        indexColNames = lappend(
            indexColNames,
            NameStr(&raw const (*att).attname) as *mut c_void,
        );
        *(&raw mut (*newInfo).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize) = *(&raw const (*oldInfo).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize);
        i += 1;
    }

    /* Extract opclass options for each attribute */
    opclassOptions = palloc0_array::<Datum>((*newInfo).ii_NumIndexAttrs as Size);
    let mut i: c_int = 0;
    while i < (*newInfo).ii_NumIndexAttrs {
        *opclassOptions.offset(i as isize) = get_attoptions(oldIndexId, (i + 1) as int16);
        i += 1;
    }

    /* Extract statistic targets for each attribute */
    stattargets = palloc0_array::<NullableDatum>((*newInfo).ii_NumIndexAttrs as Size);
    let mut i: c_int = 0;
    while i < (*newInfo).ii_NumIndexAttrs {
        let tp: HeapTuple;
        let dat: Datum;

        tp = SearchSysCache2(
            ATTNUM,
            ObjectIdGetDatum(oldIndexId),
            Int16GetDatum((i + 1) as int16),
        );
        if !HeapTupleIsValid(tp) {
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                i + 1,
                oldIndexId
            );
        }
        dat = SysCacheGetAttr(
            ATTNUM,
            tp,
            Anum_pg_attribute_attstattarget as AttrNumber,
            &raw mut isnull,
        );
        ReleaseSysCache(tp);
        (*stattargets.offset(i as isize)).value = dat;
        (*stattargets.offset(i as isize)).isnull = isnull;
        i += 1;
    }

    /*
     * Now create the new index.
     *
     * For a partition index, we adjust the partition dependency later, to
     * ensure a consistent state at all times.  That is why parentIndexRelid
     * is not set here.
     */
    newIndexId = index_create(
        heapRelation,
        newName,
        InvalidOid,           /* indexRelationId */
        InvalidOid,           /* parentIndexRelid */
        InvalidOid,           /* parentConstraintId */
        InvalidRelFileNumber, /* relFileNumber */
        newInfo,
        indexColNames,
        (*(*indexRelation).rd_rel).relam,
        tablespaceOid,
        (*indexRelation).rd_indcollation,
        (&raw const (*indclass).values).cast::<Oid>(),
        opclassOptions,
        (&raw const (*indcoloptions).values).cast::<int16>(),
        stattargets,
        reloptionsDatum,
        flags,
        0,     /* constr_flags */
        true,  /* allow table to be a system catalog? */
        false, /* is_internal? */
        null_mut(),
    );

    /* Close the relations used and clean up */
    index_close(indexRelation, NoLock);
    ReleaseSysCache(indexTuple);
    ReleaseSysCache(classTuple);

    newIndexId
}

/*
 * index_concurrently_build
 *
 * Build index for a concurrent operation.  Low-level locks are taken when
 * this operation is performed to prevent only schema changes, but they need
 * to be kept until the end of the transaction performing this operation.
 * 'indexOid' refers to an index relation OID already created as part of
 * previous processing, and 'heapOid' refers to its parent heap relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_concurrently_build(heapRelationId: Oid, indexRelationId: Oid) {
    let heapRel: Relation;
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let indexRelation: Relation;
    let indexInfo: *mut IndexInfo;

    /* This had better make sure that a snapshot is active */
    Assert!(ActiveSnapshotSet());

    /* Open and lock the parent heap relation */
    heapRel = table_open(heapRelationId, ShareUpdateExclusiveLock);

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations and
     * arrange to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*(*heapRel).rd_rel).relowner,
        save_sec_context | SECURITY_RESTRICTED_OPERATION,
    );
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    indexRelation = index_open(indexRelationId, RowExclusiveLock);

    /*
     * We have to re-build the IndexInfo struct, since it was lost in the
     * commit of the transaction where this concurrent index was created at
     * the catalog level.
     */
    indexInfo = BuildIndexInfo(indexRelation);
    Assert!(!(*indexInfo).ii_ReadyForInserts);
    (*indexInfo).ii_Concurrent = true;
    (*indexInfo).ii_BrokenHotChain = false;

    /* Now build the index */
    index_build(heapRel, indexRelation, indexInfo, false, true, true);

    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    /* Close both the relations, but keep the locks */
    table_close(heapRel, NoLock);
    index_close(indexRelation, NoLock);

    /*
     * Update the pg_index row to mark the index as ready for inserts. Once we
     * commit this transaction, any new transactions that open the table must
     * insert new entries into the index for insertions and non-HOT updates.
     */
    index_set_state_flags(indexRelationId, INDEX_CREATE_SET_READY);
}

/*
 * index_concurrently_swap
 *
 * Swap name, dependencies, and constraints of the old index over to the new
 * index, while marking the old index as invalid and the new as valid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_concurrently_swap(
    newIndexId: Oid,
    oldIndexId: Oid,
    oldName: *const c_char,
) {
    pg_func!(index_concurrently_swap);
    let pg_class: Relation;
    let pg_index: Relation;
    let pg_constraint: Relation;
    let pg_trigger: Relation;
    let oldClassRel: Relation;
    let newClassRel: Relation;
    let oldClassTuple: HeapTuple;
    let newClassTuple: HeapTuple;
    let oldClassForm: Form_pg_class;
    let newClassForm: Form_pg_class;
    let oldIndexTuple: HeapTuple;
    let newIndexTuple: HeapTuple;
    let oldIndexForm: Form_pg_index;
    let newIndexForm: Form_pg_index;
    let isPartition: bool;
    let indexConstraintOid: Oid;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut constraintOids: *mut List = NIL;
    let mut lc: *mut ListCell;

    /*
     * Take a necessary lock on the old and new index before swapping them.
     */
    oldClassRel = relation_open(oldIndexId, ShareUpdateExclusiveLock);
    newClassRel = relation_open(newIndexId, ShareUpdateExclusiveLock);

    /* Now swap names and dependencies of those indexes */
    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    oldClassTuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(oldIndexId));
    if !HeapTupleIsValid(oldClassTuple) {
        elog!(ERROR, "could not find tuple for relation %u", oldIndexId);
    }
    newClassTuple = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(newIndexId));
    if !HeapTupleIsValid(newClassTuple) {
        elog!(ERROR, "could not find tuple for relation %u", newIndexId);
    }

    oldClassForm = GETSTRUCT(oldClassTuple) as Form_pg_class;
    newClassForm = GETSTRUCT(newClassTuple) as Form_pg_class;

    /* Swap the names */
    namestrcpy(
        &raw mut (*newClassForm).relname,
        NameStr(&raw const (*oldClassForm).relname),
    );
    namestrcpy(&raw mut (*oldClassForm).relname, oldName);

    /* Swap the partition flags to track inheritance properly */
    isPartition = (*newClassForm).relispartition;
    (*newClassForm).relispartition = (*oldClassForm).relispartition;
    (*oldClassForm).relispartition = isPartition;

    CatalogTupleUpdate(pg_class, &raw const (*oldClassTuple).t_self, oldClassTuple);
    CatalogTupleUpdate(pg_class, &raw const (*newClassTuple).t_self, newClassTuple);

    heap_freetuple(oldClassTuple);
    heap_freetuple(newClassTuple);

    /* Now swap index info */
    pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);

    oldIndexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(oldIndexId));
    if !HeapTupleIsValid(oldIndexTuple) {
        elog!(ERROR, "could not find tuple for relation %u", oldIndexId);
    }
    newIndexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(newIndexId));
    if !HeapTupleIsValid(newIndexTuple) {
        elog!(ERROR, "could not find tuple for relation %u", newIndexId);
    }

    oldIndexForm = GETSTRUCT(oldIndexTuple) as Form_pg_index;
    newIndexForm = GETSTRUCT(newIndexTuple) as Form_pg_index;

    /*
     * Copy constraint flags from the old index. This is safe because the old
     * index guaranteed uniqueness.
     */
    (*newIndexForm).indisprimary = (*oldIndexForm).indisprimary;
    (*oldIndexForm).indisprimary = false;
    (*newIndexForm).indisexclusion = (*oldIndexForm).indisexclusion;
    (*oldIndexForm).indisexclusion = false;
    (*newIndexForm).indimmediate = (*oldIndexForm).indimmediate;
    (*oldIndexForm).indimmediate = true;

    /* Preserve indisreplident in the new index */
    (*newIndexForm).indisreplident = (*oldIndexForm).indisreplident;

    /* Preserve indisclustered in the new index */
    (*newIndexForm).indisclustered = (*oldIndexForm).indisclustered;

    /*
     * Mark the new index as valid, and the old index as invalid similarly to
     * what index_set_state_flags() does.
     */
    (*newIndexForm).indisvalid = true;
    (*oldIndexForm).indisvalid = false;
    (*oldIndexForm).indisclustered = false;
    (*oldIndexForm).indisreplident = false;

    CatalogTupleUpdate(pg_index, &raw const (*oldIndexTuple).t_self, oldIndexTuple);
    CatalogTupleUpdate(pg_index, &raw const (*newIndexTuple).t_self, newIndexTuple);

    heap_freetuple(oldIndexTuple);
    heap_freetuple(newIndexTuple);

    /*
     * Move constraints and triggers over to the new index
     */

    constraintOids = get_index_ref_constraints(oldIndexId);

    indexConstraintOid = get_index_constraint(oldIndexId);

    if OidIsValid(indexConstraintOid) {
        constraintOids = lappend_oid(constraintOids, indexConstraintOid);
    }

    pg_constraint = table_open(ConstraintRelationId as Oid, RowExclusiveLock);
    pg_trigger = table_open(TriggerRelationId as Oid, RowExclusiveLock);

    foreach!(lc, constraintOids, {
        let constraintTuple: HeapTuple;
        let mut triggerTuple: HeapTuple;
        let conForm: Form_pg_constraint;
        let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let scan: SysScanDesc;
        let constraintOid: Oid = lfirst_oid(lc);

        /* Move the constraint from the old to the new index */
        constraintTuple = SearchSysCacheCopy1(CONSTROID, ObjectIdGetDatum(constraintOid));
        if !HeapTupleIsValid(constraintTuple) {
            elog!(
                ERROR,
                "could not find tuple for constraint %u",
                constraintOid
            );
        }

        conForm = GETSTRUCT(constraintTuple) as Form_pg_constraint;

        if (*conForm).conindid == oldIndexId {
            (*conForm).conindid = newIndexId;

            CatalogTupleUpdate(
                pg_constraint,
                &raw const (*constraintTuple).t_self,
                constraintTuple,
            );
        }

        heap_freetuple(constraintTuple);

        /* Search for trigger records */
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_trigger_tgconstraint as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(constraintOid),
        );

        scan = systable_beginscan(
            pg_trigger,
            TriggerConstraintIndexId as Oid,
            true,
            null_mut(),
            1,
            key.as_mut_ptr().cast::<ScanKeyData>(),
        );

        loop {
            triggerTuple = systable_getnext(scan);
            if !HeapTupleIsValid(triggerTuple) {
                break;
            }
            let mut tgForm: Form_pg_trigger = GETSTRUCT(triggerTuple) as Form_pg_trigger;

            if (*tgForm).tgconstrindid != oldIndexId {
                continue;
            }

            /* Make a modifiable copy */
            triggerTuple = heap_copytuple(triggerTuple);
            tgForm = GETSTRUCT(triggerTuple) as Form_pg_trigger;

            (*tgForm).tgconstrindid = newIndexId;

            CatalogTupleUpdate(pg_trigger, &raw const (*triggerTuple).t_self, triggerTuple);

            heap_freetuple(triggerTuple);
        }

        systable_endscan(scan);
    });

    /*
     * Move comment if any
     */
    {
        let description: Relation;
        let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
        let sd: SysScanDesc;
        let mut tuple: HeapTuple;
        let mut values: [Datum; Natts_pg_description as usize] =
            [0 as Datum; Natts_pg_description as usize];
        let nulls: [bool; Natts_pg_description as usize] = [false; Natts_pg_description as usize];
        let mut replaces: [bool; Natts_pg_description as usize] =
            [false; Natts_pg_description as usize];

        values[(Anum_pg_description_objoid - 1) as usize] = ObjectIdGetDatum(newIndexId);
        replaces[(Anum_pg_description_objoid - 1) as usize] = true;

        let skeyp = skey.as_mut_ptr().cast::<ScanKeyData>();
        ScanKeyInit(
            skeyp.offset(0),
            Anum_pg_description_objoid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(oldIndexId),
        );
        ScanKeyInit(
            skeyp.offset(1),
            Anum_pg_description_classoid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(RelationRelationId as Oid),
        );
        ScanKeyInit(
            skeyp.offset(2),
            Anum_pg_description_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum(0),
        );

        description = table_open(DescriptionRelationId as Oid, RowExclusiveLock);

        sd = systable_beginscan(
            description,
            DescriptionObjIndexId as Oid,
            true,
            null_mut(),
            3,
            skeyp,
        );

        #[allow(clippy::never_loop)] /* the C's while loop ends in a break */
        loop {
            tuple = systable_getnext(sd);
            if tuple.is_null() {
                break;
            }
            tuple = heap_modify_tuple(
                tuple,
                RelationGetDescr(description),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );
            CatalogTupleUpdate(description, &raw const (*tuple).t_self, tuple);

            break; /* Assume there can be only one match */
        }

        systable_endscan(sd);
        table_close(description, NoLock);
    }

    /*
     * Swap inheritance relationship with parent index
     */
    if get_rel_relispartition(oldIndexId) {
        let ancestors: *mut List = get_partition_ancestors(oldIndexId);
        let parentIndexRelid: Oid = linitial_oid(ancestors);

        DeleteInheritsTuple(oldIndexId, parentIndexRelid, false, core::ptr::null());
        StoreSingleInheritance(newIndexId, parentIndexRelid, 1);

        list_free(ancestors);
    }

    /*
     * Swap all dependencies of and on the old index to the new one, and
     * vice-versa.  Note that a call to CommandCounterIncrement() would cause
     * duplicate entries in pg_depend, so this should not be done.
     */
    changeDependenciesOf(RelationRelationId as Oid, newIndexId, oldIndexId);
    changeDependenciesOn(RelationRelationId as Oid, newIndexId, oldIndexId);

    changeDependenciesOf(RelationRelationId as Oid, oldIndexId, newIndexId);
    changeDependenciesOn(RelationRelationId as Oid, oldIndexId, newIndexId);

    /* copy over statistics from old to new index */
    pgstat_copy_relation_stats(newClassRel, oldClassRel);

    /* Copy data of pg_statistic from the old index to the new one */
    CopyStatistics(oldIndexId, newIndexId);

    /* Close relations */
    table_close(pg_class, RowExclusiveLock);
    table_close(pg_index, RowExclusiveLock);
    table_close(pg_constraint, RowExclusiveLock);
    table_close(pg_trigger, RowExclusiveLock);

    /* The lock taken previously is not released until the end of transaction */
    relation_close(oldClassRel, NoLock);
    relation_close(newClassRel, NoLock);
}

/*
 * index_concurrently_set_dead
 *
 * Perform the last invalidation stage of DROP INDEX CONCURRENTLY or REINDEX
 * CONCURRENTLY before actually dropping the index.  After calling this
 * function, the index is seen by all the backends as dead.  Low-level locks
 * taken here are kept until the end of the transaction calling this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_concurrently_set_dead(heapId: Oid, indexId: Oid) {
    let userHeapRelation: Relation;
    let userIndexRelation: Relation;

    /*
     * No more predicate locks will be acquired on this index, and we're about
     * to stop doing inserts into the index which could show conflicts with
     * existing predicate locks, so now is the time to move them to the heap
     * relation.
     */
    userHeapRelation = table_open(heapId, ShareUpdateExclusiveLock);
    userIndexRelation = index_open(indexId, ShareUpdateExclusiveLock);
    TransferPredicateLocksToHeapRelation(userIndexRelation);

    /*
     * Now we are sure that nobody uses the index for queries; they just might
     * have it open for updating it.  So now we can unset indisready and
     * indislive, then wait till nobody could be using it at all anymore.
     */
    index_set_state_flags(indexId, INDEX_DROP_SET_DEAD);

    /*
     * Invalidate the relcache for the table, so that after this commit all
     * sessions will refresh the table's index list.  Forgetting just the
     * index's relcache entry is not enough.
     */
    CacheInvalidateRelcache(userHeapRelation);

    /*
     * Close the relations again, though still holding session lock.
     */
    table_close(userHeapRelation, NoLock);
    index_close(userIndexRelation, NoLock);
}

/*
 * index_constraint_create
 *
 * Set up a constraint associated with an index.  Return the new constraint's
 * address.
 *
 * heapRelation: table owning the index (must be suitably locked by caller)
 * indexRelationId: OID of the index
 * parentConstraintId: if constraint is on a partition, the OID of the
 *		constraint in the parent.
 * indexInfo: same info executor uses to insert into the index
 * constraintName: what it say (generally, should match name of index)
 * constraintType: one of CONSTRAINT_PRIMARY, CONSTRAINT_UNIQUE, or
 *		CONSTRAINT_EXCLUSION
 * flags: bitmask that can include any combination of these bits:
 *		INDEX_CONSTR_CREATE_MARK_AS_PRIMARY: index is a PRIMARY KEY
 *		INDEX_CONSTR_CREATE_DEFERRABLE: constraint is DEFERRABLE
 *		INDEX_CONSTR_CREATE_INIT_DEFERRED: constraint is INITIALLY DEFERRED
 *		INDEX_CONSTR_CREATE_UPDATE_INDEX: update the pg_index row
 *		INDEX_CONSTR_CREATE_REMOVE_OLD_DEPS: remove existing dependencies
 *			of index on table's columns
 *		INDEX_CONSTR_CREATE_WITHOUT_OVERLAPS: constraint uses WITHOUT OVERLAPS
 * allow_system_table_mods: allow table to be a system catalog
 * is_internal: index is constructed due to internal process
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn index_constraint_create(
    heapRelation: Relation,
    indexRelationId: Oid,
    parentConstraintId: Oid,
    indexInfo: *const IndexInfo,
    constraintName: *const c_char,
    constraintType: c_char,
    constr_flags: uint16,
    allow_system_table_mods: bool,
    is_internal: bool,
) -> ObjectAddress {
    pg_func!(index_constraint_create);
    let namespaceId: Oid = RelationGetNamespace(heapRelation);
    let mut myself: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut idxaddr: ObjectAddress = zeroed(); /* uninitialized in the C */
    let conOid: Oid;
    let deferrable: bool;
    let initdeferred: bool;
    let mark_as_primary: bool;
    let islocal: bool;
    let noinherit: bool;
    let is_without_overlaps: bool;
    let inhcount: int16;

    deferrable = (constr_flags as c_int & INDEX_CONSTR_CREATE_DEFERRABLE) != 0;
    initdeferred = (constr_flags as c_int & INDEX_CONSTR_CREATE_INIT_DEFERRED) != 0;
    mark_as_primary = (constr_flags as c_int & INDEX_CONSTR_CREATE_MARK_AS_PRIMARY) != 0;
    is_without_overlaps = (constr_flags as c_int & INDEX_CONSTR_CREATE_WITHOUT_OVERLAPS) != 0;

    /* constraint creation support doesn't work while bootstrapping */
    Assert!(!IsBootstrapProcessingMode());

    /* enforce system-table restriction */
    if !allow_system_table_mods && IsSystemRelation(heapRelation) && IsNormalProcessingMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("user-defined indexes on system catalog tables are not supported")
        );
    }

    /* primary/unique constraints shouldn't have any expressions */
    if !(*indexInfo).ii_Expressions.is_null() && constraintType != CONSTRAINT_EXCLUSION as c_char {
        elog!(ERROR, "constraints cannot have index expressions");
    }

    /*
     * If we're manufacturing a constraint for a pre-existing index, we need
     * to get rid of the existing auto dependencies for the index (the ones
     * that index_create() would have made instead of calling this function).
     *
     * Note: this code would not necessarily do the right thing if the index
     * has any expressions or predicate, but we'd never be turning such an
     * index into a UNIQUE or PRIMARY KEY constraint.
     */
    if (constr_flags as c_int & INDEX_CONSTR_CREATE_REMOVE_OLD_DEPS) != 0 {
        deleteDependencyRecordsForClass(
            RelationRelationId as Oid,
            indexRelationId,
            RelationRelationId as Oid,
            DEPENDENCY_AUTO as c_char,
        );
    }

    if OidIsValid(parentConstraintId) {
        islocal = false;
        inhcount = 1;
        noinherit = false;
    } else {
        islocal = true;
        inhcount = 0;
        noinherit = true;
    }

    /*
     * Construct a pg_constraint entry.
     */
    conOid = CreateConstraintEntry(
        constraintName,
        namespaceId,
        constraintType,
        deferrable,
        initdeferred,
        true, /* Is Enforced */
        true,
        parentConstraintId,
        RelationGetRelid(heapRelation),
        (&raw const (*indexInfo).ii_IndexAttrNumbers).cast::<int16>(),
        (*indexInfo).ii_NumIndexKeyAttrs,
        (*indexInfo).ii_NumIndexAttrs,
        InvalidOid,      /* no domain */
        indexRelationId, /* index OID */
        InvalidOid,      /* no foreign key */
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
        0,
        b' ' as c_char,
        b' ' as c_char,
        core::ptr::null(),
        0,
        b' ' as c_char,
        (*indexInfo).ii_ExclusionOps,
        null_mut(), /* no check constraint */
        core::ptr::null(),
        islocal,
        inhcount,
        noinherit,
        is_without_overlaps,
        is_internal,
    );

    /*
     * Register the index as internally dependent on the constraint.
     *
     * Note that the constraint has a dependency on the table, so we don't
     * need (or want) any direct dependency from the index to the table.
     */
    ObjectAddressSet(&raw mut myself, ConstraintRelationId as Oid, conOid);
    ObjectAddressSet(&raw mut idxaddr, RelationRelationId as Oid, indexRelationId);
    recordDependencyOn(&raw const idxaddr, &raw const myself, DEPENDENCY_INTERNAL);

    /*
     * Also, if this is a constraint on a partition, give it partition-type
     * dependencies on the parent constraint as well as the table.
     */
    if OidIsValid(parentConstraintId) {
        let mut referenced: ObjectAddress = zeroed(); /* uninitialized in the C */

        ObjectAddressSet(
            &raw mut referenced,
            ConstraintRelationId as Oid,
            parentConstraintId,
        );
        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            DEPENDENCY_PARTITION_PRI,
        );
        ObjectAddressSet(
            &raw mut referenced,
            RelationRelationId as Oid,
            RelationGetRelid(heapRelation),
        );
        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            DEPENDENCY_PARTITION_SEC,
        );
    }

    /*
     * If the constraint is deferrable, create the deferred uniqueness
     * checking trigger.  (The trigger will be given an internal dependency on
     * the constraint by CreateTrigger.)
     */
    if deferrable {
        let trigger: *mut CreateTrigStmt = makeNode::<CreateTrigStmt>(T_CreateTrigStmt);

        (*trigger).replace = false;
        (*trigger).isconstraint = true;
        (*trigger).trigname = if constraintType == CONSTRAINT_PRIMARY as c_char {
            c"PK_ConstraintTrigger".as_ptr() as *mut c_char
        } else {
            c"Unique_ConstraintTrigger".as_ptr() as *mut c_char
        };
        (*trigger).relation = null_mut();
        (*trigger).funcname = SystemFuncName(c"unique_key_recheck".as_ptr() as *mut c_char);
        (*trigger).args = NIL;
        (*trigger).row = true;
        (*trigger).timing = TRIGGER_TYPE_AFTER as int16;
        (*trigger).events = (TRIGGER_TYPE_INSERT | TRIGGER_TYPE_UPDATE) as int16;
        (*trigger).columns = NIL;
        (*trigger).whenClause = null_mut();
        (*trigger).transitionRels = NIL;
        (*trigger).deferrable = true;
        (*trigger).initdeferred = initdeferred;
        (*trigger).constrrel = null_mut();

        let _ = CreateTrigger(
            trigger,
            core::ptr::null(),
            RelationGetRelid(heapRelation),
            InvalidOid,
            conOid,
            indexRelationId,
            InvalidOid,
            InvalidOid,
            null_mut(),
            true,
            false,
        );
    }

    /*
     * If needed, mark the index as primary and/or deferred in pg_index.
     *
     * Note: When making an existing index into a constraint, caller must have
     * a table lock that prevents concurrent table updates; otherwise, there
     * is a risk that concurrent readers of the table will miss seeing this
     * index at all.
     */
    if (constr_flags as c_int & INDEX_CONSTR_CREATE_UPDATE_INDEX) != 0
        && (mark_as_primary || deferrable)
    {
        let pg_index: Relation;
        let indexTuple: HeapTuple;
        let indexForm: Form_pg_index;
        let mut dirty: bool = false;
        let mut marked_as_primary: bool = false;

        pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);

        indexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(indexRelationId));
        if !HeapTupleIsValid(indexTuple) {
            elog!(ERROR, "cache lookup failed for index %u", indexRelationId);
        }
        indexForm = GETSTRUCT(indexTuple) as Form_pg_index;

        if mark_as_primary && !(*indexForm).indisprimary {
            (*indexForm).indisprimary = true;
            dirty = true;
            marked_as_primary = true;
        }

        if deferrable && (*indexForm).indimmediate {
            (*indexForm).indimmediate = false;
            dirty = true;
        }

        if dirty {
            CatalogTupleUpdate(pg_index, &raw const (*indexTuple).t_self, indexTuple);

            /*
             * When we mark an existing index as primary, force a relcache
             * flush on its parent table, so that all sessions will become
             * aware that the table now has a primary key.  This is important
             * because it affects some replication behaviors.
             */
            if marked_as_primary {
                CacheInvalidateRelcache(heapRelation);
            }

            InvokeObjectPostAlterHookArg(
                IndexRelationId as Oid,
                indexRelationId,
                0,
                InvalidOid,
                is_internal,
            );
        }

        heap_freetuple(indexTuple);
        table_close(pg_index, RowExclusiveLock);
    }

    myself
}

/*
 *		index_drop
 *
 * NOTE: this routine should now only be called through performDeletion(),
 * else associated dependencies won't be cleaned up.
 *
 * If concurrent is true, do a DROP INDEX CONCURRENTLY.  If concurrent is
 * false but concurrent_lock_mode is true, then do a normal DROP INDEX but
 * take a lock for CONCURRENTLY processing.  That is used as part of REINDEX
 * CONCURRENTLY.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_drop(indexId: Oid, concurrent: bool, concurrent_lock_mode: bool) {
    pg_func!(index_drop);
    let heapId: Oid;
    let mut userHeapRelation: Relation;
    let mut userIndexRelation: Relation;
    let indexRelation: Relation;
    let tuple: HeapTuple;
    let hasexprs: bool;
    let mut heaprelid: LockRelId = zeroed(); /* uninitialized in the C */
    let mut indexrelid: LockRelId = zeroed(); /* uninitialized in the C */
    let mut heaplocktag: LOCKTAG = zeroed(); /* uninitialized in the C */
    let lockmode: LOCKMODE;

    /*
     * A temporary relation uses a non-concurrent DROP.  Other backends can't
     * access a temporary relation, so there's no harm in grabbing a stronger
     * lock (see comments in RemoveRelations), and a non-concurrent DROP is
     * more efficient.
     */
    Assert!(
        get_rel_persistence(indexId) != RELPERSISTENCE_TEMP as c_char
            || (!concurrent && !concurrent_lock_mode)
    );

    /*
     * To drop an index safely, we must grab exclusive lock on its parent
     * table.  Exclusive lock on the index alone is insufficient because
     * another backend might be about to execute a query on the parent table.
     * If it relies on a previously cached list of index OIDs, then it could
     * attempt to access the just-dropped index.  We must therefore take a
     * table lock strong enough to prevent all queries on the table from
     * proceeding until we commit and send out a shared-cache-inval notice
     * that will make them update their index lists.
     *
     * In the concurrent case we avoid this requirement by disabling index use
     * in multiple steps and waiting out any transactions that might be using
     * the index, so we don't need exclusive lock on the parent table. Instead
     * we take ShareUpdateExclusiveLock, to ensure that two sessions aren't
     * doing CREATE/DROP INDEX CONCURRENTLY on the same index.  (We will get
     * AccessExclusiveLock on the index below, once we're sure nobody else is
     * using it.)
     */
    heapId = IndexGetRelation(indexId, false);
    lockmode = if concurrent || concurrent_lock_mode {
        ShareUpdateExclusiveLock
    } else {
        AccessExclusiveLock
    };
    userHeapRelation = table_open(heapId, lockmode);
    userIndexRelation = index_open(indexId, lockmode);

    /*
     * We might still have open queries using it in our own session, which the
     * above locking won't prevent, so test explicitly.
     */
    CheckTableNotInUse(userIndexRelation, c"DROP INDEX".as_ptr());

    /*
     * Drop Index Concurrently is more or less the reverse process of Create
     * Index Concurrently.
     *
     * First we unset indisvalid so queries starting afterwards don't use the
     * index to answer queries anymore.  We have to keep indisready = true so
     * transactions that are still scanning the index can continue to see
     * valid index contents.  For instance, if they are using READ COMMITTED
     * mode, and another transaction makes changes and commits, they need to
     * see those new tuples in the index.
     *
     * After all transactions that could possibly have used the index for
     * queries end, we can unset indisready and indislive, then wait till
     * nobody could be touching it anymore.  (Note: we need indislive because
     * this state must be distinct from the initial state during CREATE INDEX
     * CONCURRENTLY, which has indislive true while indisready and indisvalid
     * are false.  That's because in that state, transactions must examine the
     * index for HOT-safety decisions, while in this state we don't want them
     * to open it at all.)
     *
     * Since all predicate locks on the index are about to be made invalid, we
     * must promote them to predicate locks on the heap.  In the
     * non-concurrent case we can just do that now.  In the concurrent case
     * it's a bit trickier.  The predicate locks must be moved when there are
     * no index scans in progress on the index and no more can subsequently
     * start, so that no new predicate locks can be made on the index.  Also,
     * they must be moved before heap inserts stop maintaining the index, else
     * the conflict with the predicate lock on the index gap could be missed
     * before the lock on the heap relation is in place to detect a conflict
     * based on the heap tuple insert.
     */
    if concurrent {
        /*
         * We must commit our transaction in order to make the first pg_index
         * state update visible to other sessions.  If the DROP machinery has
         * already performed any other actions (removal of other objects,
         * pg_depend entries, etc), the commit would make those actions
         * permanent, which would leave us with inconsistent catalog state if
         * we fail partway through the following sequence.  Since DROP INDEX
         * CONCURRENTLY is restricted to dropping just one index that has no
         * dependencies, we should get here before anything's been done ---
         * but let's check that to be sure.  We can verify that the current
         * transaction has not executed any transactional updates by checking
         * that no XID has been assigned.
         */
        if GetTopTransactionIdIfAny() != InvalidTransactionId {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("DROP INDEX CONCURRENTLY must be first action in transaction")
            );
        }

        /*
         * Mark index invalid by updating its pg_index entry
         */
        index_set_state_flags(indexId, INDEX_DROP_CLEAR_VALID);

        /*
         * Invalidate the relcache for the table, so that after this commit
         * all sessions will refresh any cached plans that might reference the
         * index.
         */
        CacheInvalidateRelcache(userHeapRelation);

        /* save lockrelid and locktag for below, then close but keep locks */
        heaprelid = (*userHeapRelation).rd_lockInfo.lockRelId;
        SET_LOCKTAG_RELATION(&raw mut heaplocktag, heaprelid.dbId, heaprelid.relId);
        indexrelid = (*userIndexRelation).rd_lockInfo.lockRelId;

        table_close(userHeapRelation, NoLock);
        index_close(userIndexRelation, NoLock);

        /*
         * We must commit our current transaction so that the indisvalid
         * update becomes visible to other transactions; then start another.
         * Note that any previously-built data structures are lost in the
         * commit.  The only data we keep past here are the relation IDs.
         *
         * Before committing, get a session-level lock on the table, to ensure
         * that neither it nor the index can be dropped before we finish. This
         * cannot block, even if someone else is waiting for access, because
         * we already have the same lock within our transaction.
         */
        LockRelationIdForSession(&raw mut heaprelid, ShareUpdateExclusiveLock);
        LockRelationIdForSession(&raw mut indexrelid, ShareUpdateExclusiveLock);

        PopActiveSnapshot();
        CommitTransactionCommand();
        StartTransactionCommand();

        /*
         * Now we must wait until no running transaction could be using the
         * index for a query.  Use AccessExclusiveLock here to check for
         * running transactions that hold locks of any kind on the table. Note
         * we do not need to worry about xacts that open the table for reading
         * after this point; they will see the index as invalid when they open
         * the relation.
         *
         * Note: the reason we use actual lock acquisition here, rather than
         * just checking the ProcArray and sleeping, is that deadlock is
         * possible if one of the transactions in question is blocked trying
         * to acquire an exclusive lock on our table.  The lock code will
         * detect deadlock and error out properly.
         *
         * Note: we report progress through WaitForLockers() unconditionally
         * here, even though it will only be used when we're called by REINDEX
         * CONCURRENTLY and not when called by DROP INDEX CONCURRENTLY.
         */
        WaitForLockers(heaplocktag, AccessExclusiveLock, true);

        /*
         * Updating pg_index might involve TOAST table access, so ensure we
         * have a valid snapshot.
         */
        PushActiveSnapshot(GetTransactionSnapshot());

        /* Finish invalidation of index and mark it as dead */
        index_concurrently_set_dead(heapId, indexId);

        PopActiveSnapshot();

        /*
         * Again, commit the transaction to make the pg_index update visible
         * to other sessions.
         */
        CommitTransactionCommand();
        StartTransactionCommand();

        /*
         * Wait till every transaction that saw the old index state has
         * finished.  See above about progress reporting.
         */
        WaitForLockers(heaplocktag, AccessExclusiveLock, true);

        /*
         * Re-open relations to allow us to complete our actions.
         *
         * At this point, nothing should be accessing the index, but lets
         * leave nothing to chance and grab AccessExclusiveLock on the index
         * before the physical deletion.
         */
        userHeapRelation = table_open(heapId, ShareUpdateExclusiveLock);
        userIndexRelation = index_open(indexId, AccessExclusiveLock);
    } else {
        /* Not concurrent, so just transfer predicate locks and we're good */
        TransferPredicateLocksToHeapRelation(userIndexRelation);
    }

    /*
     * Schedule physical removal of the files (if any)
     */
    if RELKIND_HAS_STORAGE((*(*userIndexRelation).rd_rel).relkind) {
        RelationDropStorage(userIndexRelation);
    }

    /* ensure that stats are dropped if transaction commits */
    pgstat_drop_relation(userIndexRelation);

    /*
     * Close and flush the index's relcache entry, to ensure relcache doesn't
     * try to rebuild it while we're deleting catalog entries. We keep the
     * lock though.
     */
    index_close(userIndexRelation, NoLock);

    RelationForgetRelation(indexId);

    /*
     * Updating pg_index might involve TOAST table access, so ensure we have a
     * valid snapshot.
     */
    PushActiveSnapshot(GetTransactionSnapshot());

    /*
     * fix INDEX relation, and check for expressional index
     */
    indexRelation = table_open(IndexRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexId));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for index %u", indexId);
    }

    hasexprs = !heap_attisnull(
        tuple,
        Anum_pg_index_indexprs,
        RelationGetDescr(indexRelation),
    );

    CatalogTupleDelete(indexRelation, &raw const (*tuple).t_self);

    ReleaseSysCache(tuple);
    table_close(indexRelation, RowExclusiveLock);

    PopActiveSnapshot();

    /*
     * if it has any expression columns, we might have stored statistics about
     * them.
     */
    if hasexprs {
        RemoveStatistics(indexId, 0);
    }

    /*
     * fix ATTRIBUTE relation
     */
    DeleteAttributeTuples(indexId);

    /*
     * fix RELATION relation
     */
    DeleteRelationTuple(indexId);

    /*
     * fix INHERITS relation
     */
    DeleteInheritsTuple(indexId, InvalidOid, false, core::ptr::null());

    /*
     * We are presently too lazy to attempt to compute the new correct value
     * of relhasindex (the next VACUUM will fix it if necessary). So there is
     * no need to update the pg_class tuple for the owning relation. But we
     * must send out a shared-cache-inval notice on the owning relation to
     * ensure other backends update their relcache lists of indexes.  (In the
     * concurrent case, this is redundant but harmless.)
     */
    CacheInvalidateRelcache(userHeapRelation);

    /*
     * Close owning rel, but keep lock
     */
    table_close(userHeapRelation, NoLock);

    /*
     * Release the session locks before we go.
     */
    if concurrent {
        UnlockRelationIdForSession(&raw mut heaprelid, ShareUpdateExclusiveLock);
        UnlockRelationIdForSession(&raw mut indexrelid, ShareUpdateExclusiveLock);
    }
}

/* ----------------------------------------------------------------
 *						index_build support
 * ----------------------------------------------------------------
 */

/* ----------------
 *		BuildIndexInfo
 *			Construct an IndexInfo record for an open index
 *
 * IndexInfo stores the information about the index that's needed by
 * FormIndexDatum, which is used for both index_build() and later insertion
 * of individual index tuples.  Normally we build an IndexInfo for an index
 * just once per command, and then use it for (potentially) many tuples.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildIndexInfo(index: Relation) -> *mut IndexInfo {
    pg_func!(BuildIndexInfo);
    let ii: *mut IndexInfo;
    let indexStruct: Form_pg_index = (*index).rd_index;
    let mut i: c_int;
    let numAtts: c_int;

    /* check the number of keys, and copy attr numbers into the IndexInfo */
    numAtts = (*indexStruct).indnatts as c_int;
    if numAtts < 1 || numAtts > INDEX_MAX_KEYS {
        elog!(
            ERROR,
            "invalid indnatts %d for index %u",
            numAtts,
            RelationGetRelid(index)
        );
    }

    /*
     * Create the node, fetching any expressions needed for expressional
     * indexes and index predicate if any.
     */
    ii = makeIndexInfo(
        (*indexStruct).indnatts as c_int,
        (*indexStruct).indnkeyatts as c_int,
        (*(*index).rd_rel).relam,
        RelationGetIndexExpressions(index),
        RelationGetIndexPredicate(index),
        (*indexStruct).indisunique,
        (*indexStruct).indnullsnotdistinct,
        (*indexStruct).indisready,
        false,
        (*(*index).rd_indam).amsummarizing,
        (*indexStruct).indisexclusion && (*indexStruct).indisunique,
    );

    /* fill in attribute numbers */
    i = 0;
    while i < numAtts {
        (*ii).ii_IndexAttrNumbers[i as usize] = *(&raw const (*indexStruct).indkey.values)
            .cast::<int16>()
            .offset(i as isize);
        i += 1;
    }

    /* fetch exclusion constraint info if any */
    if (*indexStruct).indisexclusion {
        RelationGetExclusionInfo(
            index,
            &raw mut (*ii).ii_ExclusionOps,
            &raw mut (*ii).ii_ExclusionProcs,
            &raw mut (*ii).ii_ExclusionStrats,
        );
    }

    ii
}

/* ----------------
 *		BuildDummyIndexInfo
 *			Construct a dummy IndexInfo record for an open index
 *
 * This differs from the real BuildIndexInfo in that it will never run any
 * user-defined code that might exist in index expressions or predicates.
 * Instead of the real index expressions, we return null constants that have
 * the right types/typmods/collations.  Predicates and exclusion clauses are
 * just ignored.  This is sufficient for the purpose of truncating an index,
 * since we will not need to actually evaluate the expressions or predicates;
 * the only thing that's likely to be done with the data is construction of
 * a tupdesc describing the index's rowtype.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildDummyIndexInfo(index: Relation) -> *mut IndexInfo {
    pg_func!(BuildDummyIndexInfo);
    let ii: *mut IndexInfo;
    let indexStruct: Form_pg_index = (*index).rd_index;
    let mut i: c_int;
    let numAtts: c_int;

    /* check the number of keys, and copy attr numbers into the IndexInfo */
    numAtts = (*indexStruct).indnatts as c_int;
    if numAtts < 1 || numAtts > INDEX_MAX_KEYS {
        elog!(
            ERROR,
            "invalid indnatts %d for index %u",
            numAtts,
            RelationGetRelid(index)
        );
    }

    /*
     * Create the node, using dummy index expressions, and pretending there is
     * no predicate.
     */
    ii = makeIndexInfo(
        (*indexStruct).indnatts as c_int,
        (*indexStruct).indnkeyatts as c_int,
        (*(*index).rd_rel).relam,
        RelationGetDummyIndexExpressions(index),
        NIL,
        (*indexStruct).indisunique,
        (*indexStruct).indnullsnotdistinct,
        (*indexStruct).indisready,
        false,
        (*(*index).rd_indam).amsummarizing,
        (*indexStruct).indisexclusion && (*indexStruct).indisunique,
    );

    /* fill in attribute numbers */
    i = 0;
    while i < numAtts {
        (*ii).ii_IndexAttrNumbers[i as usize] = *(&raw const (*indexStruct).indkey.values)
            .cast::<int16>()
            .offset(i as isize);
        i += 1;
    }

    /* We ignore the exclusion constraint if any */

    ii
}

/*
 * CompareIndexInfo
 *		Return whether the properties of two indexes (in different tables)
 *		indicate that they have the "same" definitions.
 *
 * Note: passing collations and opfamilies separately is a kludge.  Adding
 * them to IndexInfo may result in better coding here and elsewhere.
 *
 * Use build_attrmap_by_name(index2, index1) to build the attmap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CompareIndexInfo(
    info1: *const IndexInfo,
    info2: *const IndexInfo,
    collations1: *const Oid,
    collations2: *const Oid,
    opfamilies1: *const Oid,
    opfamilies2: *const Oid,
    attmap: *const AttrMap,
) -> bool {
    pg_func!(CompareIndexInfo);
    let mut i: c_int;

    if (*info1).ii_Unique != (*info2).ii_Unique {
        return false;
    }

    if (*info1).ii_NullsNotDistinct != (*info2).ii_NullsNotDistinct {
        return false;
    }

    /* indexes are only equivalent if they have the same access method */
    if (*info1).ii_Am != (*info2).ii_Am {
        return false;
    }

    /* and same number of attributes */
    if (*info1).ii_NumIndexAttrs != (*info2).ii_NumIndexAttrs {
        return false;
    }

    /* and same number of key attributes */
    if (*info1).ii_NumIndexKeyAttrs != (*info2).ii_NumIndexKeyAttrs {
        return false;
    }

    /*
     * and columns match through the attribute map (actual attribute numbers
     * might differ!)  Note that this checks that index columns that are
     * expressions appear in the same positions.  We will next compare the
     * expressions themselves.
     */
    i = 0;
    while i < (*info1).ii_NumIndexAttrs {
        if (*attmap).maplen
            < *(&raw const (*info2).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(i as isize) as c_int
        {
            elog!(ERROR, "incorrect attribute map");
        }

        /* ignore expressions for now (but check their collation/opfamily) */
        if !(*(&raw const (*info1).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize)
            == InvalidAttrNumber as AttrNumber
            && *(&raw const (*info2).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(i as isize)
                == InvalidAttrNumber as AttrNumber)
        {
            /* fail if just one index has an expression in this column */
            if *(&raw const (*info1).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(i as isize)
                == InvalidAttrNumber as AttrNumber
                || *(&raw const (*info2).ii_IndexAttrNumbers)
                    .cast::<AttrNumber>()
                    .offset(i as isize)
                    == InvalidAttrNumber as AttrNumber
            {
                return false;
            }

            /* both are columns, so check for match after mapping */
            if *(*attmap).attnums.offset(
                (*(&raw const (*info2).ii_IndexAttrNumbers)
                    .cast::<AttrNumber>()
                    .offset(i as isize) as c_int
                    - 1) as isize,
            ) != *(&raw const (*info1).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(i as isize)
            {
                return false;
            }
        }

        /* collation and opfamily are not valid for included columns */
        if i >= (*info1).ii_NumIndexKeyAttrs {
            i += 1;
            continue;
        }

        if *collations1.offset(i as isize) != *collations2.offset(i as isize) {
            return false;
        }
        if *opfamilies1.offset(i as isize) != *opfamilies2.offset(i as isize) {
            return false;
        }
        i += 1;
    }

    /*
     * For expression indexes: either both are expression indexes, or neither
     * is; if they are, make sure the expressions match.
     */
    if ((*info1).ii_Expressions != NIL) != ((*info2).ii_Expressions != NIL) {
        return false;
    }
    if (*info1).ii_Expressions != NIL {
        let mut found_whole_row: bool = false;
        let mapped: *mut Node;

        mapped = map_variable_attnos(
            (*info2).ii_Expressions as *mut Node,
            1,
            0,
            attmap,
            InvalidOid,
            &raw mut found_whole_row,
        );
        if found_whole_row {
            /*
             * we could throw an error here, but seems out of scope for this
             * routine.
             */
            return false;
        }

        if !equal(
            (*info1).ii_Expressions as *const c_void,
            mapped as *const c_void,
        ) {
            return false;
        }
    }

    /* Partial index predicates must be identical, if they exist */
    if ((*info1).ii_Predicate.is_null()) != ((*info2).ii_Predicate.is_null()) {
        return false;
    }
    if !(*info1).ii_Predicate.is_null() {
        let mut found_whole_row: bool = false;
        let mapped: *mut Node;

        mapped = map_variable_attnos(
            (*info2).ii_Predicate as *mut Node,
            1,
            0,
            attmap,
            InvalidOid,
            &raw mut found_whole_row,
        );
        if found_whole_row {
            /*
             * we could throw an error here, but seems out of scope for this
             * routine.
             */
            return false;
        }
        if !equal(
            (*info1).ii_Predicate as *const c_void,
            mapped as *const c_void,
        ) {
            return false;
        }
    }

    /* If they're exclusion indexes, their properties must be identical */
    if ((*info1).ii_ExclusionOps.is_null()) != ((*info2).ii_ExclusionOps.is_null()) {
        return false;
    }
    if !(*info1).ii_ExclusionOps.is_null() {
        i = 0;
        while i < (*info1).ii_NumIndexKeyAttrs {
            if *(*info1).ii_ExclusionOps.offset(i as isize)
                != *(*info2).ii_ExclusionOps.offset(i as isize)
            {
                return false;
            }
            if *(*info1).ii_ExclusionProcs.offset(i as isize)
                != *(*info2).ii_ExclusionProcs.offset(i as isize)
            {
                return false;
            }
            if *(*info1).ii_ExclusionStrats.offset(i as isize)
                != *(*info2).ii_ExclusionStrats.offset(i as isize)
            {
                return false;
            }
            i += 1;
        }
    }

    true
}

/* ----------------
 *		BuildSpeculativeIndexInfo
 *			Add extra state to IndexInfo record
 *
 * For unique indexes, we usually don't want to add info to the IndexInfo for
 * checking uniqueness, since the B-Tree AM handles that directly.  However, in
 * the case of speculative insertion and conflict detection in logical
 * replication, additional support is required.
 *
 * Do this processing here rather than in BuildIndexInfo() to not incur the
 * overhead in the common non-speculative cases.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildSpeculativeIndexInfo(index: Relation, ii: *mut IndexInfo) {
    pg_func!(BuildSpeculativeIndexInfo);
    let indnkeyatts: c_int;
    let mut i: c_int;

    indnkeyatts = IndexRelationGetNumberOfKeyAttributes(index) as c_int;

    /*
     * fetch info for checking unique indexes
     */
    Assert!((*ii).ii_Unique);

    (*ii).ii_UniqueOps = palloc_array::<Oid>(indnkeyatts as Size);
    (*ii).ii_UniqueProcs = palloc_array::<Oid>(indnkeyatts as Size);
    (*ii).ii_UniqueStrats = palloc_array::<uint16>(indnkeyatts as Size);

    /*
     * We have to look up the operator's strategy number.  This provides a
     * cross-check that the operator does match the index.
     */
    /* We need the func OIDs and strategy numbers too */
    i = 0;
    while i < indnkeyatts {
        *(*ii).ii_UniqueStrats.offset(i as isize) = IndexAmTranslateCompareType(
            COMPARE_EQ,
            (*(*index).rd_rel).relam,
            *(*index).rd_opfamily.offset(i as isize),
            false,
        );
        *(*ii).ii_UniqueOps.offset(i as isize) = get_opfamily_member(
            *(*index).rd_opfamily.offset(i as isize),
            *(*index).rd_opcintype.offset(i as isize),
            *(*index).rd_opcintype.offset(i as isize),
            *(*ii).ii_UniqueStrats.offset(i as isize) as int16,
        );
        if !OidIsValid(*(*ii).ii_UniqueOps.offset(i as isize)) {
            elog!(
                ERROR,
                "missing operator %d(%u,%u) in opfamily %u",
                *(*ii).ii_UniqueStrats.offset(i as isize) as c_int,
                *(*index).rd_opcintype.offset(i as isize),
                *(*index).rd_opcintype.offset(i as isize),
                *(*index).rd_opfamily.offset(i as isize)
            );
        }
        *(*ii).ii_UniqueProcs.offset(i as isize) =
            get_opcode(*(*ii).ii_UniqueOps.offset(i as isize));
        i += 1;
    }
}

/* ----------------
 * IsIndexCompatibleAsArbiter
 *		Return true if two indexes of the same table are interchangeable as
 *		speculative insertion arbiters for INSERT ON CONFLICT.
 *
 * To be interchangeable, the two indexes must agree on which tuples conflict,
 * so every property bearing on that must be identical.  Indexes that merely
 * index the same columns can each have their own notion of what a duplicate
 * is, and treating one as arbiter in place of the other would resolve
 * conflicts the other does not have.
 *
 * This is built for REINDEX CONCURRENTLY: while it processes an arbiter
 * index, an exact copy of it built by index_create_copy() exists alongside,
 * and both copies must arbitrate together for all concurrent sessions to
 * agree on the set of arbiters.
 *
 * Properties that do not affect which tuples conflict, such as validity,
 * are deliberately not examined here; callers must check them as needed.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsIndexCompatibleAsArbiter(
    indexRel1: Relation,
    indexRel2: Relation,
) -> bool {
    let indexForm1: Form_pg_index = (*indexRel1).rd_index;
    let indexForm2: Form_pg_index = (*indexRel2).rd_index;

    /* Only indexes of the same relation can be compared. */
    Assert!((*indexForm1).indrelid == (*indexForm2).indrelid);

    /* must match whether they're unique */
    if (*indexForm1).indisunique != (*indexForm2).indisunique {
        return false;
    }

    /* No support currently for comparing exclusion indexes. */
    if (*indexForm1).indisexclusion || (*indexForm2).indisexclusion {
        return false;
    }

    /* a deferrable index detects conflicts at a different time */
    if (*indexForm1).indimmediate != (*indexForm2).indimmediate {
        return false;
    }

    /* the "nulls not distinct" criterion must match */
    if (*indexForm1).indnullsnotdistinct != (*indexForm2).indnullsnotdistinct {
        return false;
    }

    /* number of key attributes must match */
    if (*indexForm1).indnkeyatts != (*indexForm2).indnkeyatts {
        return false;
    }

    /* key columns, and their collations and opfamilies, must match */
    let mut i: c_int = 0;
    while i < (*indexForm1).indnkeyatts as c_int {
        if *(&raw const (*indexForm1).indkey.values)
            .cast::<int16>()
            .offset(i as isize)
            != *(&raw const (*indexForm2).indkey.values)
                .cast::<int16>()
                .offset(i as isize)
        {
            return false;
        }

        if *(*indexRel1).rd_indcollation.offset(i as isize)
            != *(*indexRel2).rd_indcollation.offset(i as isize)
        {
            return false;
        }

        if *(*indexRel1).rd_opfamily.offset(i as isize)
            != *(*indexRel2).rd_opfamily.offset(i as isize)
        {
            return false;
        }
        i += 1;
    }

    /* index expressions and predicate must match */
    if !equal(
        RelationGetIndexExpressions(indexRel1) as *const c_void,
        RelationGetIndexExpressions(indexRel2) as *const c_void,
    ) {
        return false;
    }

    if !equal(
        RelationGetIndexPredicate(indexRel1) as *const c_void,
        RelationGetIndexPredicate(indexRel2) as *const c_void,
    ) {
        return false;
    }

    true
}

/* ----------------
 *		FormIndexDatum
 *			Construct values[] and isnull[] arrays for a new index tuple.
 *
 *	indexInfo		Info about the index
 *	slot			Heap tuple for which we must prepare an index entry
 *	estate			executor state for evaluating any index expressions
 *	values			Array of index Datums (output area)
 *	isnull			Array of is-null indicators (output area)
 *
 * When there are no index expressions, estate may be NULL.  Otherwise it
 * must be supplied, *and* the ecxt_scantuple slot of its per-tuple expr
 * context must point to the heap tuple passed in.
 *
 * Notice we don't actually call index_form_tuple() here; we just prepare
 * its input arrays values[] and isnull[].  This is because the index AM
 * may wish to alter the data before storage.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FormIndexDatum(
    indexInfo: *mut IndexInfo,
    slot: *mut TupleTableSlot,
    estate: *mut EState,
    values: *mut Datum,
    isnull: *mut bool,
) {
    pg_func!(FormIndexDatum);
    let mut indexpr_item: *mut ListCell;
    let mut i: c_int;

    if (*indexInfo).ii_Expressions != NIL && (*indexInfo).ii_ExpressionsState == NIL {
        /* First time through, set up expression evaluation state */
        (*indexInfo).ii_ExpressionsState = ExecPrepareExprList((*indexInfo).ii_Expressions, estate);
        /* Check caller has set up context correctly */
        Assert!((*GetPerTupleExprContext(estate)).ecxt_scantuple == slot);
    }
    indexpr_item = list_head((*indexInfo).ii_ExpressionsState);

    i = 0;
    while i < (*indexInfo).ii_NumIndexAttrs {
        let keycol: c_int = *(&raw const (*indexInfo).ii_IndexAttrNumbers)
            .cast::<AttrNumber>()
            .offset(i as isize) as c_int;
        let iDatum: Datum;
        let mut isNull: bool = false;

        if keycol < 0 {
            iDatum = slot_getsysattr(slot, keycol, &raw mut isNull);
        } else if keycol != 0 {
            /*
             * Plain index column; get the value we need directly from the
             * heap tuple.
             */
            iDatum = slot_getattr(slot, keycol, &raw mut isNull);
        } else {
            /*
             * Index expression --- need to evaluate it.
             */
            if indexpr_item.is_null() {
                elog!(ERROR, "wrong number of index expressions");
            }
            iDatum = ExecEvalExprSwitchContext(
                *lfirst(indexpr_item) as *mut ExprState,
                GetPerTupleExprContext(estate),
                &raw mut isNull,
            );
            indexpr_item = lnext((*indexInfo).ii_ExpressionsState, indexpr_item);
        }
        *values.offset(i as isize) = iDatum;
        *isnull.offset(i as isize) = isNull;
        i += 1;
    }

    if !indexpr_item.is_null() {
        elog!(ERROR, "wrong number of index expressions");
    }
}

/*
 * index_update_stats --- update pg_class entry after CREATE INDEX or REINDEX
 *
 * This routine updates the pg_class row of either an index or its parent
 * relation after CREATE INDEX or REINDEX.  Its rather bizarre API is designed
 * to ensure we can do all the necessary work in just one update.
 *
 * hasindex: set relhasindex to this value
 * reltuples: if >= 0, set reltuples to this value; else no change
 *
 * If reltuples >= 0, relpages, relallvisible, and relallfrozen are also
 * updated (using RelationGetNumberOfBlocks() and visibilitymap_count()).
 *
 * NOTE: an important side-effect of this operation is that an SI invalidation
 * message is sent out to all backends --- including me --- causing relcache
 * entries to be flushed or updated with the new data.  This must happen even
 * if we find that no change is needed in the pg_class row.  When updating
 * a heap entry, this ensures that other backends find out about the new
 * index.  When updating an index, it's important because some index AMs
 * expect a relcache flush to occur after REINDEX.
 */
unsafe fn index_update_stats(rel: Relation, hasindex: bool, mut reltuples: f64) {
    pg_func!(index_update_stats);
    let mut update_stats: bool;
    #[allow(unused_assignments)] /* keep compiler quiet */ let mut relpages: BlockNumber = 0;
    let mut relallvisible: BlockNumber = 0;
    let mut relallfrozen: BlockNumber = 0;
    let relid: Oid = RelationGetRelid(rel);
    let pg_class: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut tuple: HeapTuple = null_mut();
    let mut state: *mut c_void = null_mut();
    let rd_rel: Form_pg_class;
    let mut dirty: bool;

    /*
     * As a special hack, if we are dealing with an empty table and the
     * existing reltuples is -1, we leave that alone.  This ensures that
     * creating an index as part of CREATE TABLE doesn't cause the table to
     * prematurely look like it's been vacuumed.  The rd_rel we modify may
     * differ from rel->rd_rel due to e.g. commit of concurrent GRANT, but the
     * commands that change reltuples take locks conflicting with ours.  (Even
     * if a command changed reltuples under a weaker lock, this affects only
     * statistics for an empty table.)
     */
    if reltuples == 0.0 && (*(*rel).rd_rel).reltuples < 0.0 {
        reltuples = -1.0;
    }

    /*
     * Don't update statistics during binary upgrade, because the indexes are
     * created before the data is moved into place.
     */
    update_stats = reltuples >= 0.0 && !IsBinaryUpgrade;

    /*
     * If autovacuum is off, user may not be expecting table relstats to
     * change.  This can be important when restoring a dump that includes
     * statistics, as the table statistics may be restored before the index is
     * created, and we want to preserve the restored table statistics.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
        || (*(*rel).rd_rel).relkind == RELKIND_TOASTVALUE as c_char
        || (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char
    {
        if AutoVacuumingActive() {
            let options: *mut StdRdOptions = (*rel).rd_options as *mut StdRdOptions;

            if !options.is_null() && !(*options).autovacuum.enabled {
                update_stats = false;
            }
        } else {
            update_stats = false;
        }
    }

    /*
     * Finish I/O and visibility map buffer locks before
     * systable_inplace_update_begin() locks the pg_class buffer.  The rd_rel
     * we modify may differ from rel->rd_rel due to e.g. commit of concurrent
     * GRANT, but no command changes a relkind from non-index to index.  (Even
     * if one did, relallvisible doesn't break functionality.)
     */
    if update_stats {
        relpages = RelationGetNumberOfBlocks(rel);

        if (*(*rel).rd_rel).relkind != RELKIND_INDEX as c_char {
            visibilitymap_count(rel, &raw mut relallvisible, &raw mut relallfrozen);
        }
    }

    /*
     * We always update the pg_class row using a non-transactional,
     * overwrite-in-place update.  There are several reasons for this:
     *
     * 1. In bootstrap mode, we have no choice --- UPDATE wouldn't work.
     *
     * 2. We could be reindexing pg_class itself, in which case we can't move
     * its pg_class row because CatalogTupleInsert/CatalogTupleUpdate might
     * not know about all the indexes yet (see reindex_relation).
     *
     * 3. Because we execute CREATE INDEX with just share lock on the parent
     * rel (to allow concurrent index creations), an ordinary update could
     * suffer a tuple-concurrently-updated failure against another CREATE
     * INDEX committing at about the same time.  We can avoid that by having
     * them both do nontransactional updates (we assume they will both be
     * trying to change the pg_class row to the same thing, so it doesn't
     * matter which goes first).
     *
     * It is safe to use a non-transactional update even though our
     * transaction could still fail before committing.  Setting relhasindex
     * true is safe even if there are no indexes (VACUUM will eventually fix
     * it).  And of course the new relpages and reltuples counts are correct
     * regardless.  However, we don't want to change relpages (or
     * relallvisible) if the caller isn't providing an updated reltuples
     * count, because that would bollix the reltuples/relpages ratio which is
     * what's really important.
     */

    pg_class = table_open(RelationRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_class_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    systable_inplace_update_begin(
        pg_class,
        ClassOidIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_ptr().cast::<ScanKeyData>(),
        &raw mut tuple,
        &raw mut state,
    );

    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "could not find tuple for relation %u", relid);
    }
    rd_rel = GETSTRUCT(tuple) as Form_pg_class;

    /* Should this be a more comprehensive test? */
    Assert!((*rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char);

    /* Apply required updates, if any, to copied tuple */

    dirty = false;
    if (*rd_rel).relhasindex != hasindex {
        (*rd_rel).relhasindex = hasindex;
        dirty = true;
    }

    if update_stats {
        if (*rd_rel).relpages != relpages as int32 {
            (*rd_rel).relpages = relpages as int32;
            dirty = true;
        }
        if (*rd_rel).reltuples != reltuples as float4 {
            (*rd_rel).reltuples = reltuples as float4;
            dirty = true;
        }
        if (*rd_rel).relallvisible != relallvisible as int32 {
            (*rd_rel).relallvisible = relallvisible as int32;
            dirty = true;
        }
        if (*rd_rel).relallfrozen != relallfrozen as int32 {
            (*rd_rel).relallfrozen = relallfrozen as int32;
            dirty = true;
        }
    }

    /*
     * If anything changed, write out the tuple
     */
    if dirty {
        systable_inplace_update_finish(state, tuple);
        /* the above sends transactional and immediate cache inval messages */
    } else {
        systable_inplace_update_cancel(state);

        /*
         * While we didn't change relhasindex, CREATE INDEX needs a
         * transactional inval for when the new index's catalog rows become
         * visible.  Other CREATE INDEX and REINDEX code happens to also queue
         * this inval, but keep this in case rare callers rely on this part of
         * our API contract.
         */
        CacheInvalidateRelcacheByTuple(tuple);
    }

    heap_freetuple(tuple);

    table_close(pg_class, RowExclusiveLock);
}

/*
 * index_build - invoke access-method-specific index build procedure
 *
 * On entry, the index's catalog entries are valid, and its physical disk
 * file has been created but is empty.  We call the AM-specific build
 * procedure to fill in the index contents.  We then update the pg_class
 * entries of the index and heap relation as needed, using statistics
 * returned by ambuild as well as data passed by the caller.
 *
 * isreindex indicates we are recreating a previously-existing index.
 * parallel indicates if parallelism may be useful.
 * progress indicates if the backend should update its progress info.
 *
 * Note: before Postgres 8.2, the passed-in heap and index Relations
 * were automatically closed by this routine.  This is no longer the case.
 * The caller opened 'em, and the caller should close 'em.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_build(
    heapRelation: Relation,
    indexRelation: Relation,
    indexInfo: *mut IndexInfo,
    isreindex: bool,
    parallel: bool,
    progress: bool,
) {
    pg_func!(index_build);
    let stats: *mut IndexBuildResult;
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;

    /*
     * sanity checks
     */
    Assert!(RelationIsValid(indexRelation));
    Assert!(!(*indexRelation).rd_indam.is_null());
    Assert!((*(*indexRelation).rd_indam).ambuild.is_some());
    Assert!((*(*indexRelation).rd_indam).ambuildempty.is_some());

    /*
     * Determine worker process details for parallel CREATE INDEX.  Currently,
     * only btree, GIN, and BRIN have support for parallel builds.
     *
     * Note that planner considers parallel safety for us.
     */
    if parallel && IsNormalProcessingMode() && (*(*indexRelation).rd_indam).amcanbuildparallel {
        (*indexInfo).ii_ParallelWorkers = plan_create_index_workers(
            RelationGetRelid(heapRelation),
            RelationGetRelid(indexRelation),
        );
    }

    if (*indexInfo).ii_ParallelWorkers == 0 {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "building index \"%s\" on table \"%s\" serially",
                RelationGetRelationName(indexRelation),
                RelationGetRelationName(heapRelation)
            )
        );
    } else {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "building index \"%s\" on table \"%s\" with request for %d parallel workers",
                RelationGetRelationName(indexRelation),
                RelationGetRelationName(heapRelation),
                (*indexInfo).ii_ParallelWorkers
            )
        );
    }

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations and
     * arrange to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*(*heapRelation).rd_rel).relowner,
        save_sec_context | SECURITY_RESTRICTED_OPERATION,
    );
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    /* Set up initial progress report status */
    if progress {
        let progress_index: [c_int; 6] = [
            PROGRESS_CREATEIDX_PHASE,
            PROGRESS_CREATEIDX_SUBPHASE,
            PROGRESS_CREATEIDX_TUPLES_DONE,
            PROGRESS_CREATEIDX_TUPLES_TOTAL,
            PROGRESS_SCAN_BLOCKS_DONE,
            PROGRESS_SCAN_BLOCKS_TOTAL,
        ];
        let progress_vals: [int64; 6] = [
            PROGRESS_CREATEIDX_PHASE_BUILD as int64,
            PROGRESS_CREATEIDX_SUBPHASE_INITIALIZE as int64,
            0,
            0,
            0,
            0,
        ];

        pgstat_progress_update_multi_param(6, progress_index.as_ptr(), progress_vals.as_ptr());
    }

    /*
     * Call the access method's build procedure
     */
    stats = (*(*indexRelation).rd_indam).ambuild.unwrap_unchecked()(
        heapRelation,
        indexRelation,
        indexInfo,
    );
    Assert!(!stats.is_null());

    /*
     * If this is an unlogged index, we may need to write out an init fork for
     * it -- but we must first check whether one already exists.  If, for
     * example, an unlogged relation is truncated in the transaction that
     * created it, or truncated twice in a subsequent transaction, the
     * relfilenumber won't change, and nothing needs to be done here.
     */
    if (*(*indexRelation).rd_rel).relpersistence == RELPERSISTENCE_UNLOGGED as c_char
        && !smgrexists(RelationGetSmgr(indexRelation), INIT_FORKNUM)
    {
        smgrcreate(RelationGetSmgr(indexRelation), INIT_FORKNUM, false);
        log_smgrcreate(&raw const (*indexRelation).rd_locator, INIT_FORKNUM);
        (*(*indexRelation).rd_indam).ambuildempty.unwrap_unchecked()(indexRelation);
    }

    /*
     * If we found any potentially broken HOT chains, mark the index as not
     * being usable until the current transaction is below the event horizon.
     * See src/backend/access/heap/README.HOT for discussion.  While it might
     * become safe to use the index earlier based on actual cleanup activity
     * and other active transactions, the test for that would be much more
     * complex and would require some form of blocking, so keep it simple and
     * fast by just using the current transaction.
     *
     * However, when reindexing an existing index, we should do nothing here.
     * Any HOT chains that are broken with respect to the index must predate
     * the index's original creation, so there is no need to change the
     * index's usability horizon.  Moreover, we *must not* try to change the
     * index's pg_index entry while reindexing pg_index itself, and this
     * optimization nicely prevents that.  The more complex rules needed for a
     * reindex are handled separately after this function returns.
     *
     * We also need not set indcheckxmin during a concurrent index build,
     * because we won't set indisvalid true until all transactions that care
     * about the broken HOT chains are gone.
     *
     * Therefore, this code path can only be taken during non-concurrent
     * CREATE INDEX.  Thus the fact that heap_update will set the pg_index
     * tuple's xmin doesn't matter, because that tuple was created in the
     * current transaction anyway.  That also means we don't need to worry
     * about any concurrent readers of the tuple; no other transaction can see
     * it yet.
     */
    if (*indexInfo).ii_BrokenHotChain && !isreindex && !(*indexInfo).ii_Concurrent {
        let indexId: Oid = RelationGetRelid(indexRelation);
        let pg_index: Relation;
        let indexTuple: HeapTuple;
        let indexForm: Form_pg_index;

        pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);

        indexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(indexId));
        if !HeapTupleIsValid(indexTuple) {
            elog!(ERROR, "cache lookup failed for index %u", indexId);
        }
        indexForm = GETSTRUCT(indexTuple) as Form_pg_index;

        /* If it's a new index, indcheckxmin shouldn't be set ... */
        Assert!(!(*indexForm).indcheckxmin);

        (*indexForm).indcheckxmin = true;
        CatalogTupleUpdate(pg_index, &raw const (*indexTuple).t_self, indexTuple);

        heap_freetuple(indexTuple);
        table_close(pg_index, RowExclusiveLock);
    }

    /*
     * Update heap and index pg_class rows
     */
    index_update_stats(heapRelation, true, (*stats).heap_tuples);

    index_update_stats(indexRelation, false, (*stats).index_tuples);

    /* Make the updated catalog row versions visible */
    CommandCounterIncrement();

    /*
     * If it's for an exclusion constraint, make a second pass over the heap
     * to verify that the constraint is satisfied.  We must not do this until
     * the index is fully valid.  (Broken HOT chains shouldn't matter, though;
     * see comments for IndexCheckExclusion.)
     */
    if !(*indexInfo).ii_ExclusionOps.is_null() {
        IndexCheckExclusion(heapRelation, indexRelation, indexInfo);
    }

    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);
}

/*
 * IndexCheckExclusion - verify that a new exclusion constraint is satisfied
 *
 * When creating an exclusion constraint, we first build the index normally
 * and then rescan the heap to check for conflicts.  We assume that we only
 * need to validate tuples that are live according to an up-to-date snapshot,
 * and that these were correctly indexed even in the presence of broken HOT
 * chains.  This should be OK since we are holding at least ShareLock on the
 * table, meaning there can be no uncommitted updates from other transactions.
 * (Note: that wouldn't necessarily work for system catalogs, since many
 * operations release write lock early on the system catalogs.)
 */
unsafe fn IndexCheckExclusion(
    heapRelation: Relation,
    indexRelation: Relation,
    indexInfo: *mut IndexInfo,
) {
    let scan: TableScanDesc;
    let mut values = MaybeUninit::<[Datum; INDEX_MAX_KEYS as usize]>::uninit();
    let mut isnull = MaybeUninit::<[bool; INDEX_MAX_KEYS as usize]>::uninit();
    let predicate: *mut ExprState;
    let slot: *mut TupleTableSlot;
    let estate: *mut EState;
    let econtext: *mut ExprContext;
    let snapshot: Snapshot;

    /*
     * If we are reindexing the target index, mark it as no longer being
     * reindexed, to forestall an Assert in index_beginscan when we try to use
     * the index for probes.  This is OK because the index is now fully valid.
     */
    if ReindexIsCurrentlyProcessingIndex(RelationGetRelid(indexRelation)) {
        ResetReindexProcessing();
    }

    /*
     * Need an EState for evaluation of index expressions and partial-index
     * predicates.  Also a slot to hold the current tuple.
     */
    estate = CreateExecutorState();
    econtext = GetPerTupleExprContext(estate);
    slot = table_slot_create(heapRelation, null_mut());

    /* Arrange for econtext's scan tuple to be the tuple under test */
    (*econtext).ecxt_scantuple = slot;

    /* Set up execution state for predicate, if any. */
    predicate = ExecPrepareQual((*indexInfo).ii_Predicate, estate);

    /*
     * Scan all live tuples in the base relation.
     */
    snapshot = RegisterSnapshot(GetLatestSnapshot());
    scan = table_beginscan_strat(
        heapRelation, /* relation */
        snapshot,     /* snapshot */
        0,            /* number of keys */
        null_mut(),   /* scan key */
        true,         /* buffer access strategy OK */
        true,         /* syncscan OK */
    );

    while table_scan_getnextslot(scan, ForwardScanDirection, slot) {
        CHECK_FOR_INTERRUPTS();

        /*
         * In a partial index, ignore tuples that don't satisfy the predicate.
         */
        if !predicate.is_null() {
            if !ExecQual(predicate, econtext) {
                continue;
            }
        }

        /*
         * Extract index column values, including computing expressions.
         */
        FormIndexDatum(
            indexInfo,
            slot,
            estate,
            values.as_mut_ptr().cast::<Datum>(),
            isnull.as_mut_ptr().cast::<bool>(),
        );

        /*
         * Check that this tuple has no conflicts.
         */
        check_exclusion_constraint(
            heapRelation,
            indexRelation,
            indexInfo,
            &raw const (*slot).tts_tid,
            values.as_ptr().cast::<Datum>(),
            isnull.as_ptr().cast::<bool>(),
            estate,
            true,
        );

        MemoryContextReset((*econtext).ecxt_per_tuple_memory);
    }

    table_endscan(scan);
    UnregisterSnapshot(snapshot);

    ExecDropSingleTupleTableSlot(slot);

    FreeExecutorState(estate);

    /* These may have been pointing to the now-gone estate */
    (*indexInfo).ii_ExpressionsState = NIL;
    (*indexInfo).ii_PredicateState = null_mut();
}

/*
 * validate_index - support code for concurrent index builds
 *
 * We do a concurrent index build by first inserting the catalog entry for the
 * index via index_create(), marking it not indisready and not indisvalid.
 * Then we commit our transaction and start a new one, then we wait for all
 * transactions that could have been modifying the table to terminate.  Now
 * we know that any subsequently-started transactions will see the index and
 * honor its constraints on HOT updates; so while existing HOT-chains might
 * be broken with respect to the index, no currently live tuple will have an
 * incompatible HOT update done to it.  We now build the index normally via
 * index_build(), while holding a weak lock that allows concurrent
 * insert/update/delete.  Also, we index only tuples that are valid
 * as of the start of the scan (see table_index_build_scan), whereas a normal
 * build takes care to include recently-dead tuples.  This is OK because
 * we won't mark the index valid until all transactions that might be able
 * to see those tuples are gone.  The reason for doing that is to avoid
 * bogus unique-index failures due to concurrent UPDATEs (we might see
 * different versions of the same row as being valid when we pass over them,
 * if we used HeapTupleSatisfiesVacuum).  This leaves us with an index that
 * does not contain any tuples added to the table while we built the index.
 *
 * Next, we mark the index "indisready" (but still not "indisvalid") and
 * commit the second transaction and start a third.  Again we wait for all
 * transactions that could have been modifying the table to terminate.  Now
 * we know that any subsequently-started transactions will see the index and
 * insert their new tuples into it.  We then take a new reference snapshot
 * which is passed to validate_index().  Any tuples that are valid according
 * to this snap, but are not in the index, must be added to the index.
 * (Any tuples committed live after the snap will be inserted into the
 * index by their originating transaction.  Any tuples committed dead before
 * the snap need not be indexed, because we will wait out all transactions
 * that might care about them before we mark the index valid.)
 *
 * validate_index() works by first gathering all the TIDs currently in the
 * index, using a bulkdelete callback that just stores the TIDs and doesn't
 * ever say "delete it".  (This should be faster than a plain indexscan;
 * also, not all index AMs support full-index indexscan.)  Then we sort the
 * TIDs, and finally scan the table doing a "merge join" against the TID list
 * to see which tuples are missing from the index.  Thus we will ensure that
 * all tuples valid according to the reference snapshot are in the index.
 *
 * Building a unique index this way is tricky: we might try to insert a
 * tuple that is already dead or is in process of being deleted, and we
 * mustn't have a uniqueness failure against an updated version of the same
 * row.  We could try to check the tuple to see if it's already dead and tell
 * index_insert() not to do the uniqueness check, but that still leaves us
 * with a race condition against an in-progress update.  To handle that,
 * we expect the index AM to recheck liveness of the to-be-inserted tuple
 * before it declares a uniqueness error.
 *
 * After completing validate_index(), we wait until all transactions that
 * were alive at the time of the reference snapshot are gone; this is
 * necessary to be sure there are none left with a transaction snapshot
 * older than the reference (and hence possibly able to see tuples we did
 * not index).  Then we mark the index "indisvalid" and commit.  Subsequent
 * transactions will be able to use it for queries.
 *
 * Doing two full table scans is a brute-force strategy.  We could try to be
 * cleverer, eg storing new tuples in a special area of the table (perhaps
 * making the table append-only by setting use_fsm).  However that would
 * add yet more locking issues.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn validate_index(heapId: Oid, indexId: Oid, snapshot: Snapshot) {
    pg_func!(validate_index);
    let heapRelation: Relation;
    let indexRelation: Relation;
    let indexInfo: *mut IndexInfo;
    let mut ivinfo: IndexVacuumInfo = zeroed(); /* uninitialized in the C */
    let mut state: ValidateIndexState = zeroed(); /* uninitialized in the C */
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;

    {
        let progress_index: [c_int; 5] = [
            PROGRESS_CREATEIDX_PHASE,
            PROGRESS_CREATEIDX_TUPLES_DONE,
            PROGRESS_CREATEIDX_TUPLES_TOTAL,
            PROGRESS_SCAN_BLOCKS_DONE,
            PROGRESS_SCAN_BLOCKS_TOTAL,
        ];
        let progress_vals: [int64; 5] = [
            PROGRESS_CREATEIDX_PHASE_VALIDATE_IDXSCAN as int64,
            0,
            0,
            0,
            0,
        ];

        pgstat_progress_update_multi_param(5, progress_index.as_ptr(), progress_vals.as_ptr());
    }

    /* Open and lock the parent heap relation */
    heapRelation = table_open(heapId, ShareUpdateExclusiveLock);

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations and
     * arrange to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*(*heapRelation).rd_rel).relowner,
        save_sec_context | SECURITY_RESTRICTED_OPERATION,
    );
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    indexRelation = index_open(indexId, RowExclusiveLock);

    /*
     * Fetch info needed for index_insert.  (You might think this should be
     * passed in from DefineIndex, but its copy is long gone due to having
     * been built in a previous transaction.)
     */
    indexInfo = BuildIndexInfo(indexRelation);

    /* mark build is concurrent just for consistency */
    (*indexInfo).ii_Concurrent = true;

    /*
     * Scan the index and gather up all the TIDs into a tuplesort object.
     */
    ivinfo.index = indexRelation;
    ivinfo.heaprel = heapRelation;
    ivinfo.analyze_only = false;
    ivinfo.is_autovacuum = false;
    ivinfo.report_progress = true;
    ivinfo.estimated_count = true;
    ivinfo.message_level = DEBUG2;
    ivinfo.num_heap_tuples = (*(*heapRelation).rd_rel).reltuples as f64;
    ivinfo.strategy = null_mut();

    /*
     * Encode TIDs as int8 values for the sort, rather than directly sorting
     * item pointers.  This can be significantly faster, primarily because TID
     * is a pass-by-reference type on all platforms, whereas int8 is
     * pass-by-value on most platforms.
     */
    state.tuplesort = tuplesort_begin_datum(
        INT8OID as Oid,
        Int8LessOperator as Oid,
        InvalidOid,
        false,
        maintenance_work_mem,
        null_mut(),
        TUPLESORT_NONE,
    );
    /* state.htups = state.itups = state.tups_inserted = 0; */
    state.tups_inserted = 0.0;
    state.itups = state.tups_inserted;
    state.htups = state.itups;

    /* ambulkdelete updates progress metrics */
    let _ = index_bulk_delete(
        &raw mut ivinfo,
        null_mut(),
        Some(validate_index_callback),
        (&raw mut state).cast::<c_void>(),
    );

    /* Execute the sort */
    {
        let progress_index: [c_int; 3] = [
            PROGRESS_CREATEIDX_PHASE,
            PROGRESS_SCAN_BLOCKS_DONE,
            PROGRESS_SCAN_BLOCKS_TOTAL,
        ];
        let progress_vals: [int64; 3] = [PROGRESS_CREATEIDX_PHASE_VALIDATE_SORT as int64, 0, 0];

        pgstat_progress_update_multi_param(3, progress_index.as_ptr(), progress_vals.as_ptr());
    }
    tuplesort_performsort(state.tuplesort);

    /*
     * Now scan the heap and "merge" it with the index
     */
    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE,
        PROGRESS_CREATEIDX_PHASE_VALIDATE_TABLESCAN as int64,
    );
    table_index_validate_scan(
        heapRelation,
        indexRelation,
        indexInfo,
        snapshot,
        &raw mut state,
    );

    /* Done with tuplesort object */
    tuplesort_end(state.tuplesort);

    /* Make sure to release resources cached in indexInfo (if needed). */
    index_insert_cleanup(indexRelation, indexInfo);

    elog!(
        DEBUG2,
        "validate_index found %.0f heap tuples, %.0f index tuples; inserted %.0f missing tuples",
        state.htups,
        state.itups,
        state.tups_inserted
    );

    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    /* Close rels, but keep locks */
    index_close(indexRelation, NoLock);
    table_close(heapRelation, NoLock);
}

/*
 * validate_index_callback - bulkdelete callback to collect the index TIDs
 */
unsafe extern "C" fn validate_index_callback(itemptr: ItemPointer, opaque: *mut c_void) -> bool {
    let state: *mut ValidateIndexState = opaque as *mut ValidateIndexState;
    let encoded: int64 = itemptr_encode(itemptr);

    tuplesort_putdatum((*state).tuplesort, Int64GetDatum(encoded), false);
    (*state).itups += 1.0;
    false /* never actually delete anything */
}

/*
 * index_set_state_flags - adjust pg_index state flags
 *
 * This is used during CREATE/DROP INDEX CONCURRENTLY to adjust the pg_index
 * flags that denote the index's state.
 *
 * Note that CatalogTupleUpdate() sends a cache invalidation message for the
 * tuple, so other sessions will hear about the update as soon as we commit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_set_state_flags(indexId: Oid, action: IndexStateFlagsAction) {
    pg_func!(index_set_state_flags);
    let pg_index: Relation;
    let indexTuple: HeapTuple;
    let indexForm: Form_pg_index;

    /* Open pg_index and fetch a writable copy of the index's tuple */
    pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);

    indexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(indexId));
    if !HeapTupleIsValid(indexTuple) {
        elog!(ERROR, "cache lookup failed for index %u", indexId);
    }
    indexForm = GETSTRUCT(indexTuple) as Form_pg_index;

    /* Perform the requested state change on the copy */
    match action {
        INDEX_CREATE_SET_READY => {
            /* Set indisready during a CREATE INDEX CONCURRENTLY sequence */
            Assert!((*indexForm).indislive);
            Assert!(!(*indexForm).indisready);
            Assert!(!(*indexForm).indisvalid);
            (*indexForm).indisready = true;
        }
        INDEX_CREATE_SET_VALID => {
            /* Set indisvalid during a CREATE INDEX CONCURRENTLY sequence */
            Assert!((*indexForm).indislive);
            Assert!((*indexForm).indisready);
            Assert!(!(*indexForm).indisvalid);
            (*indexForm).indisvalid = true;
        }
        INDEX_DROP_CLEAR_VALID => {
            /*
             * Clear indisvalid during a DROP INDEX CONCURRENTLY sequence
             *
             * If indisready == true we leave it set so the index still gets
             * maintained by active transactions.  We only need to ensure that
             * indisvalid is false.  (We don't assert that either is initially
             * true, though, since we want to be able to retry a DROP INDEX
             * CONCURRENTLY that failed partway through.)
             *
             * Note: the CLUSTER logic assumes that indisclustered cannot be
             * set on any invalid index, so clear that flag too.  For
             * cleanliness, also clear indisreplident.
             */
            (*indexForm).indisvalid = false;
            (*indexForm).indisclustered = false;
            (*indexForm).indisreplident = false;
        }
        INDEX_DROP_SET_DEAD => {
            /*
             * Clear indisready/indislive during DROP INDEX CONCURRENTLY
             *
             * We clear both indisready and indislive, because we not only
             * want to stop updates, we want to prevent sessions from touching
             * the index at all.
             */
            Assert!(!(*indexForm).indisvalid);
            Assert!(!(*indexForm).indisclustered);
            Assert!(!(*indexForm).indisreplident);
            (*indexForm).indisready = false;
            (*indexForm).indislive = false;
        }
        /* the C's switch has no default: any other value changes nothing */
        _ => {}
    }

    /* ... and update it */
    CatalogTupleUpdate(pg_index, &raw const (*indexTuple).t_self, indexTuple);

    table_close(pg_index, RowExclusiveLock);
}

/*
 * IndexGetRelation: given an index's relation OID, get the OID of the
 * relation it is an index on.  Uses the system cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IndexGetRelation(indexId: Oid, missing_ok: bool) -> Oid {
    pg_func!(IndexGetRelation);
    let tuple: HeapTuple;
    let index: Form_pg_index;
    let result: Oid;

    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexId));
    if !HeapTupleIsValid(tuple) {
        if missing_ok {
            return InvalidOid;
        }
        elog!(ERROR, "cache lookup failed for index %u", indexId);
    }
    index = GETSTRUCT(tuple) as Form_pg_index;
    Assert!((*index).indexrelid == indexId);

    result = (*index).indrelid;
    ReleaseSysCache(tuple);
    result
}

/*
 * reindex_index - This routine is used to recreate a single index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reindex_index(
    stmt: *const ReindexStmt,
    indexId: Oid,
    skip_constraint_checks: bool,
    persistence: c_char,
    params: *const ReindexParams,
) {
    pg_func!(reindex_index);
    let iRel: Relation;
    let heapRelation: Relation;
    let heapId: Oid;
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let indexInfo: *mut IndexInfo;
    /*
     * volatile in the C, a leftover: no PG_TRY here reads it after an error,
     * so a plain local behaves the same
     */
    let mut skipped_constraint: bool = false;
    let mut ru0 = MaybeUninit::<PGRUsage>::uninit();
    let progress: bool = ((*params).options & REINDEXOPT_REPORT_PROGRESS as uint32) != 0;
    let mut set_tablespace: bool = false;

    pg_rusage_init(ru0.as_mut_ptr());

    /*
     * Open and lock the parent heap relation.  ShareLock is sufficient since
     * we only need to be sure no schema or data changes are going on.
     */
    heapId = IndexGetRelation(
        indexId,
        ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0,
    );
    /* if relation is missing, leave */
    if !OidIsValid(heapId) {
        return;
    }

    if ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0 {
        heapRelation = try_table_open(heapId, ShareLock);
    } else {
        heapRelation = table_open(heapId, ShareLock);
    }

    /* if relation is gone, leave */
    if heapRelation.is_null() {
        return;
    }

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations and
     * arrange to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*(*heapRelation).rd_rel).relowner,
        save_sec_context | SECURITY_RESTRICTED_OPERATION,
    );
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    if progress {
        let progress_cols: [c_int; 2] = [PROGRESS_CREATEIDX_COMMAND, PROGRESS_CREATEIDX_INDEX_OID];
        let progress_vals: [int64; 2] = [
            PROGRESS_CREATEIDX_COMMAND_REINDEX as int64,
            indexId as int64,
        ];

        pgstat_progress_start_command(PROGRESS_COMMAND_CREATE_INDEX, heapId);
        pgstat_progress_update_multi_param(2, progress_cols.as_ptr(), progress_vals.as_ptr());
    }

    /*
     * Open the target index relation and get an exclusive lock on it, to
     * ensure that no one else is touching this particular index.
     */
    if ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0 {
        iRel = try_index_open(indexId, AccessExclusiveLock);
    } else {
        iRel = index_open(indexId, AccessExclusiveLock);
    }

    /* if index relation is gone, leave */
    if iRel.is_null() {
        /* Roll back any GUC changes */
        AtEOXact_GUC(false, save_nestlevel);

        /* Restore userid and security context */
        SetUserIdAndSecContext(save_userid, save_sec_context);

        /* Close parent heap relation, but keep locks */
        table_close(heapRelation, NoLock);
        return;
    }

    if progress {
        pgstat_progress_update_param(
            PROGRESS_CREATEIDX_ACCESS_METHOD_OID,
            (*(*iRel).rd_rel).relam as int64,
        );
    }

    /*
     * If a statement is available, telling that this comes from a REINDEX
     * command, collect the index for event triggers.
     */
    if !stmt.is_null() {
        let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

        ObjectAddressSet(&raw mut address, RelationRelationId as Oid, indexId);
        EventTriggerCollectSimpleCommand(address, InvalidObjectAddress, stmt as *const Node);
    }

    /*
     * Partitioned indexes should never get processed here, as they have no
     * physical storage.
     */
    if (*(*iRel).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char {
        elog!(
            ERROR,
            "cannot reindex partitioned index \"%s.%s\"",
            get_namespace_name(RelationGetNamespace(iRel)),
            RelationGetRelationName(iRel)
        );
    }

    /*
     * Don't allow reindex on temp tables of other backends ... their local
     * buffer manager is not going to cope.
     */
    if RELATION_IS_OTHER_TEMP(iRel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot reindex temporary tables of other sessions")
        );
    }

    /*
     * Don't allow reindex of an invalid index on TOAST table.  This is a
     * leftover from a failed REINDEX CONCURRENTLY, and if rebuilt it would
     * not be possible to drop it anymore.
     */
    if IsToastNamespace(RelationGetNamespace(iRel)) && !get_index_isvalid(indexId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot reindex invalid index on TOAST table")
        );
    }

    /*
     * System relations cannot be moved even if allow_system_table_mods is
     * enabled to keep things consistent with the concurrent case where all
     * the indexes of a relation are processed in series, including indexes of
     * toast relations.
     *
     * Note that this check is not part of CheckRelationTableSpaceMove() as it
     * gets used for ALTER TABLE SET TABLESPACE that could cascade across
     * toast relations.
     */
    if OidIsValid((*params).tablespaceOid) && IsSystemRelation(iRel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot move system relation \"%s\"",
                RelationGetRelationName(iRel)
            )
        );
    }

    /* Check if the tablespace of this index needs to be changed */
    if OidIsValid((*params).tablespaceOid)
        && CheckRelationTableSpaceMove(iRel, (*params).tablespaceOid)
    {
        set_tablespace = true;
    }

    /*
     * Also check for active uses of the index in the current transaction; we
     * don't want to reindex underneath an open indexscan.
     */
    CheckTableNotInUse(iRel, c"REINDEX INDEX".as_ptr());

    /* Set new tablespace, if requested */
    if set_tablespace {
        /* Update its pg_class row */
        SetRelationTableSpace(iRel, (*params).tablespaceOid, InvalidOid);

        /*
         * Schedule unlinking of the old index storage at transaction commit.
         */
        RelationDropStorage(iRel);
        RelationAssumeNewRelfilelocator(iRel);

        /* Make sure the reltablespace change is visible */
        CommandCounterIncrement();
    }

    /*
     * All predicate locks on the index are about to be made invalid. Promote
     * them to relation locks on the heap.
     */
    TransferPredicateLocksToHeapRelation(iRel);

    /* Fetch info needed for index_build */
    indexInfo = BuildIndexInfo(iRel);

    /* If requested, skip checking uniqueness/exclusion constraints */
    if skip_constraint_checks {
        if (*indexInfo).ii_Unique || !(*indexInfo).ii_ExclusionOps.is_null() {
            skipped_constraint = true;
        }
        (*indexInfo).ii_Unique = false;
        (*indexInfo).ii_ExclusionOps = null_mut();
        (*indexInfo).ii_ExclusionProcs = null_mut();
        (*indexInfo).ii_ExclusionStrats = null_mut();
    }

    /* Suppress use of the target index while rebuilding it */
    SetReindexProcessing(heapId, indexId);

    /* Create a new physical relation for the index */
    RelationSetNewRelfilenumber(iRel, persistence);

    /* Initialize the index and rebuild */
    /* Note: we do not need to re-establish pkey setting */
    index_build(heapRelation, iRel, indexInfo, true, true, progress);

    /* Re-allow use of target index */
    ResetReindexProcessing();

    /*
     * If the index is marked invalid/not-ready/dead (ie, it's from a failed
     * CREATE INDEX CONCURRENTLY, or a DROP INDEX CONCURRENTLY failed midway),
     * and we didn't skip a uniqueness check, we can now mark it valid.  This
     * allows REINDEX to be used to clean up in such cases.
     *
     * We can also reset indcheckxmin, because we have now done a
     * non-concurrent index build, *except* in the case where index_build
     * found some still-broken HOT chains. If it did, and we don't have to
     * change any of the other flags, we just leave indcheckxmin alone (note
     * that index_build won't have changed it, because this is a reindex).
     * This is okay and desirable because not updating the tuple leaves the
     * index's usability horizon (recorded as the tuple's xmin value) the same
     * as it was.
     *
     * But, if the index was invalid/not-ready/dead and there were broken HOT
     * chains, we had better force indcheckxmin true, because the normal
     * argument that the HOT chains couldn't conflict with the index is
     * suspect for an invalid index.  (A conflict is definitely possible if
     * the index was dead.  It probably shouldn't happen otherwise, but let's
     * be conservative.)  In this case advancing the usability horizon is
     * appropriate.
     *
     * Another reason for avoiding unnecessary updates here is that while
     * reindexing pg_index itself, we must not try to update tuples in it.
     * pg_index's indexes should always have these flags in their clean state,
     * so that won't happen.
     */
    if !skipped_constraint {
        let pg_index: Relation;
        let indexTuple: HeapTuple;
        let indexForm: Form_pg_index;
        let index_bad: bool;

        pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock);

        indexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(indexId));
        if !HeapTupleIsValid(indexTuple) {
            elog!(ERROR, "cache lookup failed for index %u", indexId);
        }
        indexForm = GETSTRUCT(indexTuple) as Form_pg_index;

        index_bad = !(*indexForm).indisvalid || !(*indexForm).indisready || !(*indexForm).indislive;
        if index_bad || ((*indexForm).indcheckxmin && !(*indexInfo).ii_BrokenHotChain) {
            if !(*indexInfo).ii_BrokenHotChain {
                (*indexForm).indcheckxmin = false;
            } else if index_bad {
                (*indexForm).indcheckxmin = true;
            }
            (*indexForm).indisvalid = true;
            (*indexForm).indisready = true;
            (*indexForm).indislive = true;
            CatalogTupleUpdate(pg_index, &raw const (*indexTuple).t_self, indexTuple);

            /*
             * Invalidate the relcache for the table, so that after we commit
             * all sessions will refresh the table's index list.  This ensures
             * that if anyone misses seeing the pg_index row during this
             * update, they'll refresh their list before attempting any update
             * on the table.
             */
            CacheInvalidateRelcache(heapRelation);
        }

        table_close(pg_index, RowExclusiveLock);
    }

    /* Log what we did */
    if ((*params).options & REINDEXOPT_VERBOSE as uint32) != 0 {
        ereport!(
            INFO,
            errmsg!("index \"%s\" was reindexed", get_rel_name(indexId)),
            errdetail_internal!("%s", pg_rusage_show(ru0.as_ptr()))
        );
    }

    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    /* Close rels, but keep locks */
    index_close(iRel, NoLock);
    table_close(heapRelation, NoLock);

    if progress {
        pgstat_progress_end_command();
    }
}

/*
 * reindex_relation - This routine is used to recreate all indexes
 * of a relation (and optionally its toast relation too, if any).
 *
 * "flags" is a bitmask that can include any combination of these bits:
 *
 * REINDEX_REL_PROCESS_TOAST: if true, process the toast table too (if any).
 *
 * REINDEX_REL_SUPPRESS_INDEX_USE: if true, the relation was just completely
 * rebuilt by an operation such as VACUUM FULL or CLUSTER, and therefore its
 * indexes are inconsistent with it.  This makes things tricky if the relation
 * is a system catalog that we might consult during the reindexing.  To deal
 * with that case, we mark all of the indexes as pending rebuild so that they
 * won't be trusted until rebuilt.  The caller is required to call us *without*
 * having made the rebuilt table visible by doing CommandCounterIncrement;
 * we'll do CCI after having collected the index list.  (This way we can still
 * use catalog indexes while collecting the list.)
 *
 * REINDEX_REL_CHECK_CONSTRAINTS: if true, recheck unique and exclusion
 * constraint conditions, else don't.  To avoid deadlocks, VACUUM FULL or
 * CLUSTER on a system catalog must omit this flag.  REINDEX should be used to
 * rebuild an index if constraint inconsistency is suspected.  For optimal
 * performance, other callers should include the flag only after transforming
 * the data in a manner that risks a change in constraint validity.
 *
 * REINDEX_REL_FORCE_INDEXES_UNLOGGED: if true, set the persistence of the
 * rebuilt indexes to unlogged.
 *
 * REINDEX_REL_FORCE_INDEXES_PERMANENT: if true, set the persistence of the
 * rebuilt indexes to permanent.
 *
 * Returns true if any indexes were rebuilt (including toast table's index
 * when relevant).  Note that a CommandCounterIncrement will occur after each
 * index rebuild.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reindex_relation(
    stmt: *const ReindexStmt,
    relid: Oid,
    flags: c_int,
    params: *const ReindexParams,
) -> bool {
    pg_func!(reindex_relation);
    let rel: Relation;
    let toast_relid: Oid;
    let indexIds: *mut List;
    let persistence: c_char;
    let mut result: bool = false;
    let mut indexId: *mut ListCell;
    let mut i: c_int;

    /*
     * Open and lock the relation.  ShareLock is sufficient since we only need
     * to prevent schema and data changes in it.  The lock level used here
     * should match ReindexTable().
     */
    if ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0 {
        rel = try_table_open(relid, ShareLock);
    } else {
        rel = table_open(relid, ShareLock);
    }

    /* if relation is gone, leave */
    if rel.is_null() {
        return false;
    }

    /*
     * Partitioned tables should never get processed here, as they have no
     * physical storage.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        elog!(
            ERROR,
            "cannot reindex partitioned table \"%s.%s\"",
            get_namespace_name(RelationGetNamespace(rel)),
            RelationGetRelationName(rel)
        );
    }

    toast_relid = (*(*rel).rd_rel).reltoastrelid;

    /*
     * Get the list of index OIDs for this relation.  (We trust the relcache
     * to get this with a sequential scan if ignoring system indexes.)
     */
    indexIds = RelationGetIndexList(rel);

    if (flags & REINDEX_REL_SUPPRESS_INDEX_USE) != 0 {
        /* Suppress use of all the indexes until they are rebuilt */
        SetReindexPending(indexIds);

        /*
         * Make the new heap contents visible --- now things might be
         * inconsistent!
         */
        CommandCounterIncrement();
    }

    /*
     * Reindex the toast table, if any, before the main table.
     *
     * This helps in cases where a corruption in the toast table's index would
     * otherwise error and stop REINDEX TABLE command when it tries to fetch a
     * toasted datum.  This way. the toast table's index is rebuilt and fixed
     * before it is used for reindexing the main table.
     *
     * It is critical to call reindex_relation() *after* the call to
     * RelationGetIndexList() returning the list of indexes on the relation,
     * because reindex_relation() will call CommandCounterIncrement() after
     * every reindex_index().  See REINDEX_REL_SUPPRESS_INDEX_USE for more
     * details.
     */
    if (flags & REINDEX_REL_PROCESS_TOAST) != 0 && OidIsValid(toast_relid) {
        /*
         * Note that this should fail if the toast relation is missing, so
         * reset REINDEXOPT_MISSING_OK.  Even if a new tablespace is set for
         * the parent relation, the indexes on its toast table are not moved.
         * This rule is enforced by setting tablespaceOid to InvalidOid.
         */
        let mut newparams: ReindexParams = *params;

        newparams.options &= !(REINDEXOPT_MISSING_OK) as uint32;
        newparams.tablespaceOid = InvalidOid;
        result |= reindex_relation(stmt, toast_relid, flags, &raw const newparams);
    }

    /*
     * Compute persistence of indexes: same as that of owning rel, unless
     * caller specified otherwise.
     */
    if (flags & REINDEX_REL_FORCE_INDEXES_UNLOGGED) != 0 {
        persistence = RELPERSISTENCE_UNLOGGED as c_char;
    } else if (flags & REINDEX_REL_FORCE_INDEXES_PERMANENT) != 0 {
        persistence = RELPERSISTENCE_PERMANENT as c_char;
    } else {
        persistence = (*(*rel).rd_rel).relpersistence;
    }

    /* Reindex all the indexes. */
    i = 1;
    foreach!(indexId, indexIds, {
        let indexOid: Oid = lfirst_oid(indexId);
        let indexNamespaceId: Oid = get_rel_namespace(indexOid);

        /*
         * Skip any invalid indexes on a TOAST table.  These can only be
         * duplicate leftovers from a failed REINDEX CONCURRENTLY, and if
         * rebuilt it would not be possible to drop them anymore.
         */
        if IsToastNamespace(indexNamespaceId) && !get_index_isvalid(indexOid) {
            ereport!(
                WARNING,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot reindex invalid index \"%s.%s\" on TOAST table, skipping",
                    get_namespace_name(indexNamespaceId),
                    get_rel_name(indexOid)
                )
            );

            /*
             * Remove this invalid toast index from the reindex pending list,
             * as it is skipped here due to the hard failure that would happen
             * in reindex_index(), should we try to process it.
             */
            if (flags & REINDEX_REL_SUPPRESS_INDEX_USE) != 0 {
                RemoveReindexPending(indexOid);
            }
            continue;
        }

        reindex_index(
            stmt,
            indexOid,
            (flags & REINDEX_REL_CHECK_CONSTRAINTS) == 0,
            persistence,
            params,
        );

        CommandCounterIncrement();

        /* Index should no longer be in the pending list */
        Assert!(!ReindexIsProcessingIndex(indexOid));

        /* Set index rebuild count */
        pgstat_progress_update_param(PROGRESS_REPACK_INDEX_REBUILD_COUNT, i as int64);
        i += 1;
    });

    /*
     * Close rel, but continue to hold the lock.
     */
    table_close(rel, NoLock);

    result |= indexIds != NIL;

    result
}

/* ----------------------------------------------------------------
 *		System index reindexing support
 *
 * When we are busy reindexing a system index, this code provides support
 * for preventing catalog lookups from using that index.  We also make use
 * of this to catch attempted uses of user indexes during reindexing of
 * those indexes.  This information is propagated to parallel workers;
 * attempting to change it during a parallel operation is not permitted.
 * ----------------------------------------------------------------
 */

static mut currentlyReindexedHeap: Oid = InvalidOid;
static mut currentlyReindexedIndex: Oid = InvalidOid;
static mut pendingReindexedIndexes: *mut List = NIL;
static mut reindexingNestLevel: c_int = 0;

/*
 * ReindexIsProcessingHeap
 *		True if heap specified by OID is currently being reindexed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReindexIsProcessingHeap(heapOid: Oid) -> bool {
    heapOid == currentlyReindexedHeap
}

/*
 * ReindexIsCurrentlyProcessingIndex
 *		True if index specified by OID is currently being reindexed.
 */
unsafe fn ReindexIsCurrentlyProcessingIndex(indexOid: Oid) -> bool {
    indexOid == currentlyReindexedIndex
}

/*
 * ReindexIsProcessingIndex
 *		True if index specified by OID is currently being reindexed,
 *		or should be treated as invalid because it is awaiting reindex.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReindexIsProcessingIndex(indexOid: Oid) -> bool {
    indexOid == currentlyReindexedIndex || list_member_oid(pendingReindexedIndexes, indexOid)
}

/*
 * SetReindexProcessing
 *		Set flag that specified heap/index are being reindexed.
 */
unsafe fn SetReindexProcessing(heapOid: Oid, indexOid: Oid) {
    pg_func!(SetReindexProcessing);
    Assert!(OidIsValid(heapOid) && OidIsValid(indexOid));
    /* Reindexing is not re-entrant. */
    if OidIsValid(currentlyReindexedHeap) {
        elog!(ERROR, "cannot reindex while reindexing");
    }
    currentlyReindexedHeap = heapOid;
    currentlyReindexedIndex = indexOid;
    /* Index is no longer "pending" reindex. */
    RemoveReindexPending(indexOid);
    /* This may have been set already, but in case it isn't, do so now. */
    reindexingNestLevel = GetCurrentTransactionNestLevel();
}

/*
 * ResetReindexProcessing
 *		Unset reindexing status.
 */
unsafe fn ResetReindexProcessing() {
    currentlyReindexedHeap = InvalidOid;
    currentlyReindexedIndex = InvalidOid;
    /* reindexingNestLevel remains set till end of (sub)transaction */
}

/*
 * SetReindexPending
 *		Mark the given indexes as pending reindex.
 *
 * NB: we assume that the current memory context stays valid throughout.
 */
unsafe fn SetReindexPending(indexes: *mut List) {
    pg_func!(SetReindexPending);
    /* Reindexing is not re-entrant. */
    if !pendingReindexedIndexes.is_null() {
        elog!(ERROR, "cannot reindex while reindexing");
    }
    if IsInParallelMode() {
        elog!(
            ERROR,
            "cannot modify reindex state during a parallel operation"
        );
    }
    pendingReindexedIndexes = list_copy(indexes);
    reindexingNestLevel = GetCurrentTransactionNestLevel();
}

/*
 * RemoveReindexPending
 *		Remove the given index from the pending list.
 */
unsafe fn RemoveReindexPending(indexOid: Oid) {
    pg_func!(RemoveReindexPending);
    if IsInParallelMode() {
        elog!(
            ERROR,
            "cannot modify reindex state during a parallel operation"
        );
    }
    pendingReindexedIndexes = list_delete_oid(pendingReindexedIndexes, indexOid);
}

/*
 * ResetReindexState
 *		Clear all reindexing state during (sub)transaction abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetReindexState(nestLevel: c_int) {
    /*
     * Because reindexing is not re-entrant, we don't need to cope with nested
     * reindexing states.  We just need to avoid messing up the outer-level
     * state in case a subtransaction fails within a REINDEX.  So checking the
     * current nest level against that of the reindex operation is sufficient.
     */
    if reindexingNestLevel >= nestLevel {
        currentlyReindexedHeap = InvalidOid;
        currentlyReindexedIndex = InvalidOid;

        /*
         * We needn't try to release the contents of pendingReindexedIndexes;
         * that list should be in a transaction-lifespan context, so it will
         * go away automatically.
         */
        pendingReindexedIndexes = NIL;

        reindexingNestLevel = 0;
    }
}

/*
 * EstimateReindexStateSpace
 *		Estimate space needed to pass reindex state to parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateReindexStateSpace() -> Size {
    offset_of!(SerializedReindexState, pendingReindexedIndexes)
        + mul_size(
            size_of::<Oid>(),
            list_length(pendingReindexedIndexes) as Size,
        )
}

/*
 * SerializeReindexState
 *		Serialize reindex state for parallel workers.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* maxsize is unused in the C too */
pub unsafe extern "C" fn SerializeReindexState(maxsize: Size, start_address: *mut c_char) {
    let sistate: *mut SerializedReindexState = start_address as *mut SerializedReindexState;
    let mut c: c_int = 0;
    let mut lc: *mut ListCell;

    (*sistate).currentlyReindexedHeap = currentlyReindexedHeap;
    (*sistate).currentlyReindexedIndex = currentlyReindexedIndex;
    (*sistate).numPendingReindexedIndexes = list_length(pendingReindexedIndexes);
    foreach!(lc, pendingReindexedIndexes, {
        /* sistate->pendingReindexedIndexes[c++] = lfirst_oid(lc); */
        *(&raw mut (*sistate).pendingReindexedIndexes)
            .cast::<Oid>()
            .offset(c as isize) = lfirst_oid(lc);
        c += 1;
    });
}

/*
 * RestoreReindexState
 *		Restore reindex state in a parallel worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreReindexState(reindexstate: *const c_void) {
    let sistate: *const SerializedReindexState = reindexstate as *const SerializedReindexState;
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut c: c_int = 0;
    let oldcontext: MemoryContext;

    currentlyReindexedHeap = (*sistate).currentlyReindexedHeap;
    currentlyReindexedIndex = (*sistate).currentlyReindexedIndex;

    Assert!(pendingReindexedIndexes == NIL);
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    c = 0;
    while c < (*sistate).numPendingReindexedIndexes {
        pendingReindexedIndexes = lappend_oid(
            pendingReindexedIndexes,
            *(&raw const (*sistate).pendingReindexedIndexes)
                .cast::<Oid>()
                .offset(c as isize),
        );
        c += 1;
    }
    MemoryContextSwitchTo(oldcontext);

    /* Note the worker has its own transaction nesting level */
    reindexingNestLevel = GetCurrentTransactionNestLevel();
}
