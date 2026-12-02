/*-------------------------------------------------------------------------
 *
 * pg_publication.rs
 *		publication C API manipulation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/backend/catalog/pg_publication.rs
 *
 * Ported from pg_publication.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(is_publishable_relation(_));
pg_check_decl!(pg_relation_is_publishable(_));
pg_check_decl!(is_schema_publication(_));
pg_check_decl!(is_table_publication(_));
pg_check_decl!(check_and_fetch_column_list(_, _, _, _));
pg_check_decl!(GetPubPartitionOptionRelations(_, _, _));
pg_check_decl!(GetTopMostAncestorInPublication(_, _, _));
pg_check_decl!(publication_add_relation(_, _, _, _));
pg_check_decl!(pub_collist_validate(_, _));
pg_check_decl!(pub_collist_to_bitmapset(_, _, _));
pg_check_decl!(pub_form_cols_map(_, _));
pg_check_decl!(publication_add_schema(_, _, _));
pg_check_decl!(GetRelationIncludedPublications(_));
pg_check_decl!(GetRelationExcludedPublications(_));
pg_check_decl!(RelationHasPublication(_));
pg_check_decl!(GetIncludedPublicationRelations(_, _));
pg_check_decl!(GetExcludedPublicationTables(_, _));
pg_check_decl!(GetAllTablesPublications());
pg_check_decl!(GetAllPublicationRelations(_, _, _));
pg_check_decl!(GetPublicationSchemas(_));
pg_check_decl!(GetSchemaPublications(_));
pg_check_decl!(GetSchemaPublicationRelations(_, _));
pg_check_decl!(GetAllSchemaPublicationRelations(_, _));
pg_check_decl!(GetPublication(_));
pg_check_decl!(GetPublicationByName(_, _));
pg_check_decl!(pg_get_publication_tables_a(_));
pg_check_decl!(pg_get_publication_tables_b(_));
pg_check_decl!(pg_get_publication_sequences(_));

/* Records association between publication and published table */
#[repr(C)]
struct published_rel {
    relid: Oid, /* OID of published table */
    pubid: Oid, /* OID of publication that publishes this
                 * table. */
}

/* sizeof and offsetof from the C */
const _: () = assert!(size_of::<published_rel>() == 8);
const _: () = assert!(offset_of!(published_rel, relid) == 0);
const _: () = assert!(offset_of!(published_rel, pubid) == 4);

/*
 * Check if relation can be in given publication and throws appropriate
 * error if not.
 */
unsafe fn check_publication_add_relation(pri: *mut PublicationRelInfo) {
    pg_func!(check_publication_add_relation);
    let targetrel: Relation = (*pri).relation;
    let relname: *const c_char;
    let errormsg: *const c_char;

    if (*pri).except {
        /*
         * The name parts must not be quoted here, because the message already
         * encloses the whole name in double quotes.
         */
        relname = psprintf!(
            "%s.%s",
            get_namespace_name(RelationGetNamespace(targetrel)),
            RelationGetRelationName(targetrel)
        );
        errormsg = c"cannot specify relation \"%s\" in the publication EXCEPT clause".as_ptr(); /* gettext_noop */
    } else {
        relname = RelationGetRelationName(targetrel);
        errormsg = c"cannot add relation \"%s\" to publication".as_ptr(); /* gettext_noop */
    }

    /*
     * The format comes from a variable, so errmsg() is called directly:
     * errmsg! takes only a literal.  Both formats have one %s, matching
     * relname.
     */

    /* If in EXCEPT clause, must be root partitioned table */
    if (*pri).except && (*(*targetrel).rd_rel).relispartition {
        if PartitionHasPendingDetach(RelationGetRelid(targetrel)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg(errormsg, relname),
                errdetail!(
                    "This operation is not supported for partitions with an incomplete detach."
                ),
                errhint!(
                    "Use ALTER TABLE ... DETACH PARTITION ... FINALIZE to complete the pending detach operation."
                )
            );
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg(errormsg, relname),
            errdetail!("This operation is not supported for individual partitions.")
        );
    }

    /* Must be a regular or partitioned table */
    if (*RelationGetForm(targetrel)).relkind as c_int != RELKIND_RELATION as c_int
        && (*RelationGetForm(targetrel)).relkind as c_int != RELKIND_PARTITIONED_TABLE as c_int
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg(errormsg, relname),
            errdetail_relkind_not_supported((*RelationGetForm(targetrel)).relkind)
        );
    }

    /* Can't be system table */
    if IsCatalogRelation(targetrel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg(errormsg, relname),
            errdetail!("This operation is not supported for system tables.")
        );
    }

    /* UNLOGGED and TEMP relations cannot be part of publication. */
    if (*(*targetrel).rd_rel).relpersistence as c_int == RELPERSISTENCE_TEMP as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg(errormsg, relname),
            errdetail!("This operation is not supported for temporary tables.")
        );
    } else if (*(*targetrel).rd_rel).relpersistence as c_int == RELPERSISTENCE_UNLOGGED as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg(errormsg, relname),
            errdetail!("This operation is not supported for unlogged tables.")
        );
    }
}

/*
 * Check if schema can be in given publication and throw appropriate error if
 * not.
 */
unsafe fn check_publication_add_schema(schemaid: Oid) {
    pg_func!(check_publication_add_schema);

    /* Can't be system namespace */
    if IsCatalogNamespace(schemaid) || IsToastNamespace(schemaid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "cannot add schema \"%s\" to publication",
                get_namespace_name(schemaid)
            ),
            errdetail!("This operation is not supported for system schemas.")
        );
    }

    /* Can't be temporary namespace */
    if isAnyTempNamespace(schemaid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "cannot add schema \"%s\" to publication",
                get_namespace_name(schemaid)
            ),
            errdetail!("Temporary schemas cannot be replicated.")
        );
    }
}

/*
 * Returns if relation represented by oid and Form_pg_class entry
 * is publishable.
 *
 * Does same checks as check_publication_add_relation() above except for
 * RELKIND_SEQUENCE, but does not need relation to be opened and also does
 * not throw errors. Here, the additional check is to support ALL SEQUENCES
 * publication.
 *
 * XXX  This also excludes all tables with relid < FirstNormalObjectId,
 * ie all tables created during initdb.  This mainly affects the preinstalled
 * information_schema.  IsCatalogRelationOid() only excludes tables with
 * relid < FirstUnpinnedObjectId, making that test rather redundant,
 * but really we should get rid of the FirstNormalObjectId test not
 * IsCatalogRelationOid.  We can't do so today because we don't want
 * information_schema tables to be considered publishable; but this test
 * is really inadequate for that, since the information_schema could be
 * dropped and reloaded and then it'll be considered publishable.  The best
 * long-term solution may be to add a "relispublishable" bool to pg_class,
 * and depend on that instead of OID checks.
 */
unsafe fn is_publishable_class(relid: Oid, reltuple: Form_pg_class) -> bool {
    ((*reltuple).relkind as c_int == RELKIND_RELATION as c_int
        || (*reltuple).relkind as c_int == RELKIND_PARTITIONED_TABLE as c_int
        || (*reltuple).relkind as c_int == RELKIND_SEQUENCE as c_int)
        && !IsCatalogRelationOid(relid)
        && (*reltuple).relpersistence as c_int == RELPERSISTENCE_PERMANENT as c_int
        && relid >= FirstNormalObjectId as Oid
}

/*
 * Another variant of is_publishable_class(), taking a Relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_publishable_relation(rel: Relation) -> bool {
    is_publishable_class(RelationGetRelid(rel), (*rel).rd_rel)
}

/*
 * Similar to is_publishable_class() but checks whether the given OID
 * is a publishable "table" or not.
 */
unsafe fn is_publishable_table(tableoid: Oid) -> bool {
    let tuple: HeapTuple;
    let relform: Form_pg_class;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(tableoid));
    if !HeapTupleIsValid(tuple) {
        return false;
    }

    relform = GETSTRUCT(tuple) as Form_pg_class;

    /*
     * is_publishable_class() includes sequences, so we need to explicitly
     * check the relkind to filter them out here.
     */
    if (*relform).relkind as c_int != RELKIND_SEQUENCE as c_int
        && is_publishable_class(tableoid, relform)
    {
        ReleaseSysCache(tuple);
        return true;
    }

    ReleaseSysCache(tuple);
    false
}

/*
 * SQL-callable variant of the above
 *
 * This returns null when the relation does not exist.  This is intended to be
 * used for example in psql to avoid gratuitous errors when there are
 * concurrent catalog changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_relation_is_publishable(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tuple: HeapTuple;
    let result: bool;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        PG_RETURN_NULL!(fcinfo);
    }
    result = is_publishable_class(relid, GETSTRUCT(tuple) as Form_pg_class);
    ReleaseSysCache(tuple);
    BoolGetDatum(result)
}

/*
 * Returns true if the ancestor is in the list of published relations.
 * Otherwise, returns false.
 */
unsafe fn is_ancestor_member_tableinfos(ancestor: Oid, table_infos: *mut List) -> bool {
    let mut lc: *mut ListCell;

    foreach!(lc, table_infos, {
        let relid: Oid = (*(*lfirst(lc) as *mut published_rel)).relid;

        if relid == ancestor {
            return true;
        }
    });

    false
}

/*
 * Filter out the partitions whose parent tables are also present in the list.
 */
unsafe fn filter_partitions(mut table_infos: *mut List) {
    let mut lc: *mut ListCell;

    foreach!(lc, table_infos, lc__state, {
        let mut skip: bool = false;
        let mut ancestors: *mut List = NIL;
        let mut lc2: *mut ListCell;
        let table_info: *mut published_rel = *lfirst(lc) as *mut published_rel;

        if get_rel_relispartition((*table_info).relid) {
            ancestors = get_partition_ancestors((*table_info).relid);
        }

        foreach!(lc2, ancestors, {
            let ancestor: Oid = lfirst_oid(lc2);

            if is_ancestor_member_tableinfos(ancestor, table_infos) {
                skip = true;
                break;
            }
        });

        if skip {
            table_infos = foreach_delete_current!(table_infos, lc__state);
        }
    });
}

/*
 * Returns true if any schema is associated with the publication, false if no
 * schema is associated with the publication.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_schema_publication(pubid: Oid) -> bool {
    let pubschsrel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let tup: HeapTuple;
    let result: bool;

    pubschsrel = table_open(PublicationNamespaceRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_publication_namespace_pnpubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(pubid),
    );

    scan = systable_beginscan(
        pubschsrel,
        PublicationNamespacePnnspidPnpubidIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );
    tup = systable_getnext(scan);
    result = HeapTupleIsValid(tup);

    systable_endscan(scan);
    table_close(pubschsrel, AccessShareLock);

    result
}

/*
 * Returns true if the publication has explicitly included relation (i.e.,
 * not marked as EXCEPT).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_table_publication(pubid: Oid) -> bool {
    let pubrelsrel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let tup: HeapTuple;
    let mut result: bool = false;

    pubrelsrel = table_open(PublicationRelRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_publication_rel_prpubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(pubid),
    );

    scan = systable_beginscan(
        pubrelsrel,
        PublicationRelPrpubidIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );
    tup = systable_getnext(scan);
    if HeapTupleIsValid(tup) {
        let pubrel: Form_pg_publication_rel;

        pubrel = GETSTRUCT(tup) as Form_pg_publication_rel;

        /*
         * For any publication, pg_publication_rel contains either only EXCEPT
         * entries or only explicitly included tables. Therefore, examining
         * the first tuple is sufficient to determine table inclusion.
         */
        result = !(*pubrel).prexcept;
    }

    systable_endscan(scan);
    table_close(pubrelsrel, AccessShareLock);

    result
}

/*
 * Returns true if the relation has column list associated with the
 * publication, false otherwise.
 *
 * If a column list is found, the corresponding bitmap is returned through the
 * cols parameter, if provided. The bitmap is constructed within the given
 * memory context (mcxt).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_and_fetch_column_list(
    pub_: *mut Publication,
    relid: Oid,
    mcxt: MemoryContext,
    cols: *mut *mut Bitmapset,
) -> bool {
    let cftuple: HeapTuple;
    let mut found: bool = false;

    if (*pub_).alltables {
        return false;
    }

    cftuple = SearchSysCache2(
        PUBLICATIONRELMAP,
        ObjectIdGetDatum(relid),
        ObjectIdGetDatum((*pub_).oid),
    );
    if HeapTupleIsValid(cftuple) {
        let cfdatum: Datum;
        let mut isnull: bool = false;

        /* Lookup the column list attribute. */
        cfdatum = SysCacheGetAttr(
            PUBLICATIONRELMAP,
            cftuple,
            Anum_pg_publication_rel_prattrs as AttrNumber,
            &raw mut isnull,
        );

        /* Was a column list found? */
        if !isnull {
            /* Build the column list bitmap in the given memory context. */
            if !cols.is_null() {
                *cols = pub_collist_to_bitmapset(*cols, cfdatum, mcxt);
            }

            found = true;
        }

        ReleaseSysCache(cftuple);
    }

    found
}

/*
 * Gets the relations based on the publication partition option for a specified
 * relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPubPartitionOptionRelations(
    mut result: *mut List,
    pub_partopt: PublicationPartOpt,
    relid: Oid,
) -> *mut List {
    if get_rel_relkind(relid) as c_int == RELKIND_PARTITIONED_TABLE as c_int
        && pub_partopt != PUBLICATION_PART_ROOT
    {
        let all_parts: *mut List = find_all_inheritors(relid, NoLock, null_mut());

        if pub_partopt == PUBLICATION_PART_ALL {
            result = list_concat(result, all_parts);
        } else if pub_partopt == PUBLICATION_PART_LEAF {
            let mut lc: *mut ListCell;

            foreach!(lc, all_parts, {
                let partOid: Oid = lfirst_oid(lc);

                if get_rel_relkind(partOid) as c_int != RELKIND_PARTITIONED_TABLE as c_int {
                    result = lappend_oid(result, partOid);
                }
            });
        } else {
            Assert!(false);
        }
    } else {
        result = lappend_oid(result, relid);
    }

    result
}

/*
 * Returns the relid of the topmost ancestor that is published via this
 * publication if any and set its ancestor level to ancestor_level,
 * otherwise returns InvalidOid.
 *
 * The ancestor_level value allows us to compare the results for multiple
 * publications, and decide which value is higher up.
 *
 * Note that the list of ancestors should be ordered such that the topmost
 * ancestor is at the end of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTopMostAncestorInPublication(
    puboid: Oid,
    ancestors: *mut List,
    ancestor_level: *mut c_int,
) -> Oid {
    let mut lc: *mut ListCell;
    let mut topmost_relid: Oid = InvalidOid;
    let mut level: c_int = 0;

    /*
     * Find the "topmost" ancestor that is in this publication.
     */
    foreach!(lc, ancestors, {
        let ancestor: Oid = lfirst_oid(lc);
        let apubids: *mut List = GetRelationIncludedPublications(ancestor);
        let mut aschemaPubids: *mut List = NIL;

        level += 1;

        if list_member_oid(apubids, puboid) {
            topmost_relid = ancestor;

            if !ancestor_level.is_null() {
                *ancestor_level = level;
            }
        } else {
            aschemaPubids = GetSchemaPublications(get_rel_namespace(ancestor));
            if list_member_oid(aschemaPubids, puboid) {
                topmost_relid = ancestor;

                if !ancestor_level.is_null() {
                    *ancestor_level = level;
                }
            }
        }

        list_free(apubids);
        list_free(aschemaPubids);
    });

    topmost_relid
}

/*
 * attnumstoint2vector
 *		Convert a Bitmapset of AttrNumbers into an int2vector.
 *
 * AttrNumber numbers are 0-based, i.e., not offset by
 * FirstLowInvalidHeapAttributeNumber.
 */
unsafe fn attnumstoint2vector(attrs: *mut Bitmapset) -> *mut int2vector {
    let result: *mut int2vector;
    let n: c_int = bms_num_members(attrs);
    let mut i: c_int = -1;
    let mut j: c_int = 0;

    result = buildint2vector(null_mut(), n);

    loop {
        i = bms_next_member(attrs, i);
        if i < 0 {
            break;
        }
        Assert!(i <= PG_INT16_MAX);

        /* result->values[j++], through the flexible array member */
        *(&raw mut (*result).values)
            .cast::<int16>()
            .offset(j as isize) = i as int16;
        j += 1;
    }

    result
}

/*
 * Insert new publication / relation mapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn publication_add_relation(
    pubid: Oid,
    pri: *mut PublicationRelInfo,
    if_not_exists: bool,
    alter_stmt: *mut AlterPublicationStmt,
) -> ObjectAddress {
    pg_func!(publication_add_relation);
    let rel: Relation;
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_publication_rel as usize] =
        [0; Natts_pg_publication_rel as usize]; /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_publication_rel as usize] =
        [false; Natts_pg_publication_rel as usize]; /* uninitialized in the C */
    let targetrel: Relation = (*pri).relation;
    let relid: Oid = RelationGetRelid(targetrel);
    let pubreloid: Oid;
    let attnums: *mut Bitmapset;
    let pub_: *mut Publication = GetPublication(pubid);
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let mut relids: *mut List = NIL;
    let mut i: c_int;
    let inval_except_table: bool;

    rel = table_open(PublicationRelRelationId as Oid, RowExclusiveLock);

    /*
     * Check for duplicates. Note that this does not really prevent
     * duplicates, it's here just to provide nicer error message in common
     * case. The real protection is the unique key on the catalog.
     */
    if SearchSysCacheExists2(
        PUBLICATIONRELMAP,
        ObjectIdGetDatum(relid),
        ObjectIdGetDatum(pubid),
    ) {
        table_close(rel, RowExclusiveLock);

        if if_not_exists {
            return InvalidObjectAddress;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "relation \"%s\" is already member of publication \"%s\"",
                RelationGetRelationName(targetrel),
                (*pub_).name
            )
        );
    }

    check_publication_add_relation(pri);

    /* Validate and translate column names into a Bitmapset of attnums. */
    attnums = pub_collist_validate((*pri).relation, (*pri).columns);

    /* Form a tuple. */
    memset(values.as_mut_ptr().cast(), 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );

    pubreloid = GetNewOidWithIndex(
        rel,
        PublicationRelObjectIndexId as Oid,
        Anum_pg_publication_rel_oid as AttrNumber,
    );
    values[(Anum_pg_publication_rel_oid - 1) as usize] = ObjectIdGetDatum(pubreloid);
    values[(Anum_pg_publication_rel_prpubid - 1) as usize] = ObjectIdGetDatum(pubid);
    values[(Anum_pg_publication_rel_prrelid - 1) as usize] = ObjectIdGetDatum(relid);
    values[(Anum_pg_publication_rel_prexcept - 1) as usize] = BoolGetDatum((*pri).except);

    /* Add qualifications, if available */
    if !(*pri).whereClause.is_null() {
        values[(Anum_pg_publication_rel_prqual - 1) as usize] =
            CStringGetTextDatum(nodeToString((*pri).whereClause.cast()));
    } else {
        nulls[(Anum_pg_publication_rel_prqual - 1) as usize] = true;
    }

    /* Add column list, if available */
    if !(*pri).columns.is_null() {
        values[(Anum_pg_publication_rel_prattrs - 1) as usize] =
            PointerGetDatum(attnumstoint2vector(attnums));
    } else {
        nulls[(Anum_pg_publication_rel_prattrs - 1) as usize] = true;
    }

    tup = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

    /* Insert tuple into catalog. */
    CatalogTupleInsert(rel, tup);
    heap_freetuple(tup);

    /* Register dependencies as needed */
    ObjectAddressSet(
        myself.as_mut_ptr(),
        PublicationRelRelationId as Oid,
        pubreloid,
    );

    /* Add dependency on the publication */
    ObjectAddressSet(referenced.as_mut_ptr(), PublicationRelationId as Oid, pubid);
    recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_AUTO);

    /* Add dependency on the relation */
    ObjectAddressSet(referenced.as_mut_ptr(), RelationRelationId as Oid, relid);
    recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_AUTO);

    /* Add dependency on the objects mentioned in the qualifications */
    if !(*pri).whereClause.is_null() {
        CheckUsageOnTypesInSingleRelExpr((*pri).whereClause, relid, GetUserId());
        recordDependencyOnSingleRelExpr(
            myself.as_ptr(),
            (*pri).whereClause,
            relid,
            DEPENDENCY_NORMAL,
            DEPENDENCY_NORMAL,
            false,
        );
    }

    /* Add dependency on the columns, if any are listed */
    i = -1;
    loop {
        i = bms_next_member(attnums, i);
        if i < 0 {
            break;
        }
        ObjectAddressSubSet(referenced.as_mut_ptr(), RelationRelationId as Oid, relid, i);
        recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_NORMAL);
    }

    /* Close the table. */
    table_close(rel, RowExclusiveLock);

    /*
     * Determine whether EXCEPT tables require explicit relcache invalidation.
     *
     * For CREATE PUBLICATION with EXCEPT tables, invalidation is skipped
     * here, as CreatePublication() function invalidates all relations as part
     * of defining a FOR ALL TABLES publication.
     *
     * For ALTER PUBLICATION, invalidation is needed only when adding an
     * EXCEPT table to a publication already marked as ALL TABLES. For
     * publications that were originally empty or defined as ALL SEQUENCES and
     * are being converted to ALL TABLES, invalidation is skipped here, as
     * AlterPublicationAllFlags() function invalidates all relations while
     * marking the publication as ALL TABLES publication.
     */
    inval_except_table = !alter_stmt.is_null()
        && (*pub_).alltables
        && ((*alter_stmt).for_all_tables && (*pri).except);

    if !(*pri).except || inval_except_table {
        /*
         * Invalidate relcache so that publication info is rebuilt.
         *
         * For the partitioned tables, we must invalidate all partitions
         * contained in the respective partition hierarchies, not just the one
         * explicitly mentioned in the publication. This is required because
         * we implicitly publish the child tables when the parent table is
         * published.
         */
        relids = GetPubPartitionOptionRelations(relids, PUBLICATION_PART_ALL, relid);

        InvalidatePublicationRels(relids);
    }

    myself.assume_init()
}

/*
 * pub_collist_validate
 *		Process and validate the 'columns' list and ensure the columns are all
 *		valid to use for a publication.  Checks for and raises an ERROR for
 *		any unknown columns, system columns, duplicate columns, or virtual
 *		generated columns.
 *
 * Looks up each column's attnum and returns a 0-based Bitmapset of the
 * corresponding attnums.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pub_collist_validate(
    targetrel: Relation,
    columns: *mut List,
) -> *mut Bitmapset {
    pg_func!(pub_collist_validate);
    let mut set: *mut Bitmapset = null_mut();
    let mut lc: *mut ListCell;
    let tupdesc: TupleDesc = RelationGetDescr(targetrel);

    foreach!(lc, columns, {
        let colname: *mut c_char = strVal(*lfirst(lc));
        let attnum: AttrNumber = get_attnum(RelationGetRelid(targetrel), colname);

        if attnum as c_int == InvalidAttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    colname,
                    RelationGetRelationName(targetrel)
                )
            );
        }

        if !AttrNumberIsForUserDefinedAttr(attnum) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                errmsg!(
                    "cannot use system column \"%s\" in publication column list",
                    colname
                )
            );
        }

        if (*TupleDescAttr(tupdesc, attnum as c_int - 1)).attgenerated as c_int
            == ATTRIBUTE_GENERATED_VIRTUAL as c_int
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                errmsg!(
                    "cannot use virtual generated column \"%s\" in publication column list",
                    colname
                )
            );
        }

        if bms_is_member(attnum as c_int, set) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "duplicate column \"%s\" in publication column list",
                    colname
                )
            );
        }

        set = bms_add_member(set, attnum as c_int);
    });

    set
}

/*
 * Transform a column list (represented by an array Datum) to a bitmapset.
 *
 * If columns isn't NULL, add the column numbers to that set.
 *
 * If mcxt isn't NULL, build the bitmapset in that context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pub_collist_to_bitmapset(
    columns: *mut Bitmapset,
    pubcols: Datum,
    mcxt: MemoryContext,
) -> *mut Bitmapset {
    let mut result: *mut Bitmapset = columns;
    let arr: *mut ArrayType;
    let nelems: c_int;
    let elems: *mut int16;
    let mut oldcxt: MemoryContext = null_mut();

    arr = DatumGetArrayTypeP(pubcols);
    nelems = *ARR_DIMS(arr).offset(0);
    elems = ARR_DATA_PTR(arr) as *mut int16;

    /* If a memory context was specified, switch to it. */
    if !mcxt.is_null() {
        oldcxt = MemoryContextSwitchTo(mcxt);
    }

    let mut i: c_int = 0;
    while i < nelems {
        result = bms_add_member(result, *elems.offset(i as isize) as c_int);
        i += 1;
    }

    if !mcxt.is_null() {
        MemoryContextSwitchTo(oldcxt);
    }

    result
}

/*
 * Returns a bitmap representing the columns of the specified table.
 *
 * Generated columns are included if include_gencols_type is
 * PUBLISH_GENCOLS_STORED.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pub_form_cols_map(
    relation: Relation,
    include_gencols_type: PublishGencolsType,
) -> *mut Bitmapset {
    let mut result: *mut Bitmapset = null_mut();
    let desc: TupleDesc = RelationGetDescr(relation);

    let mut i: c_int = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        if (*att).attgenerated != 0 {
            /* We only support replication of STORED generated cols. */
            if (*att).attgenerated as c_int != ATTRIBUTE_GENERATED_STORED as c_int {
                i += 1;
                continue;
            }

            /* User hasn't requested to replicate STORED generated cols. */
            if include_gencols_type != PUBLISH_GENCOLS_STORED {
                i += 1;
                continue;
            }
        }

        result = bms_add_member(result, (*att).attnum as c_int);
        i += 1;
    }

    result
}

/*
 * Insert new publication / schema mapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn publication_add_schema(
    pubid: Oid,
    schemaid: Oid,
    if_not_exists: bool,
) -> ObjectAddress {
    pg_func!(publication_add_schema);
    let rel: Relation;
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_publication_namespace as usize] =
        [0; Natts_pg_publication_namespace as usize]; /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_publication_namespace as usize] =
        [false; Natts_pg_publication_namespace as usize]; /* uninitialized in the C */
    let psschid: Oid;
    let pub_: *mut Publication = GetPublication(pubid);
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut schemaRels: *mut List = NIL;
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();

    rel = table_open(PublicationNamespaceRelationId as Oid, RowExclusiveLock);

    /*
     * Check for duplicates. Note that this does not really prevent
     * duplicates, it's here just to provide nicer error message in common
     * case. The real protection is the unique key on the catalog.
     */
    if SearchSysCacheExists2(
        PUBLICATIONNAMESPACEMAP,
        ObjectIdGetDatum(schemaid),
        ObjectIdGetDatum(pubid),
    ) {
        table_close(rel, RowExclusiveLock);

        if if_not_exists {
            return InvalidObjectAddress;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "schema \"%s\" is already member of publication \"%s\"",
                get_namespace_name(schemaid),
                (*pub_).name
            )
        );
    }

    check_publication_add_schema(schemaid);

    /* Form a tuple */
    memset(values.as_mut_ptr().cast(), 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );

    psschid = GetNewOidWithIndex(
        rel,
        PublicationNamespaceObjectIndexId as Oid,
        Anum_pg_publication_namespace_oid as AttrNumber,
    );
    values[(Anum_pg_publication_namespace_oid - 1) as usize] = ObjectIdGetDatum(psschid);
    values[(Anum_pg_publication_namespace_pnpubid - 1) as usize] = ObjectIdGetDatum(pubid);
    values[(Anum_pg_publication_namespace_pnnspid - 1) as usize] = ObjectIdGetDatum(schemaid);

    tup = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

    /* Insert tuple into catalog */
    CatalogTupleInsert(rel, tup);
    heap_freetuple(tup);

    ObjectAddressSet(
        myself.as_mut_ptr(),
        PublicationNamespaceRelationId as Oid,
        psschid,
    );

    /* Add dependency on the publication */
    ObjectAddressSet(referenced.as_mut_ptr(), PublicationRelationId as Oid, pubid);
    recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_AUTO);

    /* Add dependency on the schema */
    ObjectAddressSet(
        referenced.as_mut_ptr(),
        NamespaceRelationId as Oid,
        schemaid,
    );
    recordDependencyOn(myself.as_ptr(), referenced.as_ptr(), DEPENDENCY_AUTO);

    /* Close the table */
    table_close(rel, RowExclusiveLock);

    /*
     * Invalidate relcache so that publication info is rebuilt. See
     * publication_add_relation for why we need to consider all the
     * partitions.
     */
    schemaRels = GetSchemaPublicationRelations(schemaid, PUBLICATION_PART_ALL);
    InvalidatePublicationRels(schemaRels);

    myself.assume_init()
}

/* &catlist->members[i]->tuple, through the flexible array member */
#[inline(always)]
unsafe fn catlist_member_tuple(catlist: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**(&raw mut (*catlist).members)
        .cast::<*mut CatCTup>()
        .offset(i as isize))
    .tuple
}

/*
 * Internal function to get the list of publication oids for a relation.
 *
 * If except_flag is true, returns the list of publication that specified the
 * relation in the EXCEPT clause; otherwise, returns the list of publications
 * in which relation is included.
 */
unsafe fn get_relation_publications(relid: Oid, except_flag: bool) -> *mut List {
    let mut result: *mut List = NIL;
    let pubrellist: *mut CatCList;

    /* Find all publications associated with the relation. */
    pubrellist = SearchSysCacheList1(PUBLICATIONRELMAP, ObjectIdGetDatum(relid));
    let mut i: c_int = 0;
    while i < (*pubrellist).n_members {
        let tup: HeapTuple = catlist_member_tuple(pubrellist, i);
        let pubrel: Form_pg_publication_rel = GETSTRUCT(tup) as Form_pg_publication_rel;
        let pubid: Oid = (*pubrel).prpubid;

        if (*pubrel).prexcept == except_flag {
            result = lappend_oid(result, pubid);
        }
        i += 1;
    }

    ReleaseSysCacheList(pubrellist);

    result
}

/*
 * Gets list of publication oids for a relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRelationIncludedPublications(relid: Oid) -> *mut List {
    get_relation_publications(relid, false)
}

/*
 * Gets list of publication oids which has relation in the EXCEPT clause.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRelationExcludedPublications(relid: Oid) -> *mut List {
    get_relation_publications(relid, true)
}

/*
 * Check whether the relation is referenced by any publication, either as a
 * published relation or in a publication's EXCEPT clause.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationHasPublication(relid: Oid) -> bool {
    let pubrellist: *mut CatCList;
    let found: bool;

    pubrellist = SearchSysCacheList1(PUBLICATIONRELMAP, ObjectIdGetDatum(relid));
    found = (*pubrellist).n_members > 0;

    ReleaseSysCacheList(pubrellist);

    found
}

/*
 * Internal function to get the list of relation oids for a publication.
 *
 * If except_flag is true, returns the list of relations specified in the
 * EXCEPT clause of the publication; otherwise, returns the list of relations
 * included in the publication.
 */
unsafe fn get_publication_relations(
    pubid: Oid,
    pub_partopt: PublicationPartOpt,
    except_flag: bool,
) -> *mut List {
    let mut result: *mut List;
    let pubrelsrel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Find all relations associated with the publication. */
    pubrelsrel = table_open(PublicationRelRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_publication_rel_prpubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(pubid),
    );

    scan = systable_beginscan(
        pubrelsrel,
        PublicationRelPrpubidIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );

    result = NIL;
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let pubrel: Form_pg_publication_rel;

        pubrel = GETSTRUCT(tup) as Form_pg_publication_rel;

        if except_flag == (*pubrel).prexcept {
            result = GetPubPartitionOptionRelations(result, pub_partopt, (*pubrel).prrelid);
        }
    }

    systable_endscan(scan);
    table_close(pubrelsrel, AccessShareLock);

    /* Now sort and de-duplicate the result list */
    list_sort(result, Some(list_oid_cmp));
    list_deduplicate_oid(result);

    result
}

/*
 * Gets list of relation oids that are associated with a publication.
 *
 * This should only be used FOR TABLE publications, the FOR ALL TABLES/SEQUENCES
 * should use GetAllPublicationRelations().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetIncludedPublicationRelations(
    pubid: Oid,
    pub_partopt: PublicationPartOpt,
) -> *mut List {
    Assert!(!(*GetPublication(pubid)).alltables);

    get_publication_relations(pubid, pub_partopt, false)
}

/*
 * Gets list of table oids that were specified in the EXCEPT clause for a
 * publication.
 *
 * This should only be used FOR ALL TABLES publications.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetExcludedPublicationTables(
    pubid: Oid,
    pub_partopt: PublicationPartOpt,
) -> *mut List {
    Assert!((*GetPublication(pubid)).alltables);

    get_publication_relations(pubid, pub_partopt, true)
}

/*
 * Gets list of publication oids for publications marked as FOR ALL TABLES.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAllTablesPublications() -> *mut List {
    let mut result: *mut List;
    let rel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Find all publications that are marked as for all tables. */
    rel = table_open(PublicationRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_publication_puballtables as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_BOOLEQ as RegProcedure,
        BoolGetDatum(true),
    );

    scan = systable_beginscan(rel, InvalidOid, false, null_mut(), 1, scankey.as_mut_ptr());

    result = NIL;
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let oid: Oid = (*(GETSTRUCT(tup) as Form_pg_publication)).oid;

        result = lappend_oid(result, oid);
    }

    systable_endscan(scan);
    table_close(rel, AccessShareLock);

    result
}

/*
 * Gets list of all relations published by FOR ALL TABLES/SEQUENCES
 * publication.
 *
 * If the publication publishes partition changes via their respective root
 * partitioned tables, we must exclude partitions in favor of including the
 * root partitioned tables. This is not applicable to FOR ALL SEQUENCES
 * publication.
 *
 * For a FOR ALL TABLES publication, the returned list excludes tables mentioned
 * in the EXCEPT clause.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAllPublicationRelations(
    pubid: Oid,
    relkind: c_char,
    pubviaroot: bool,
) -> *mut List {
    let classRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut scan: TableScanDesc;
    let mut tuple: HeapTuple;
    let mut result: *mut List = NIL;
    let mut exceptlist: *mut List = NIL;

    Assert!(!(relkind as c_int == RELKIND_SEQUENCE as c_int && pubviaroot));

    /* EXCEPT filtering applies only to relations, not sequences */
    if relkind as c_int == RELKIND_RELATION as c_int {
        exceptlist = GetExcludedPublicationTables(
            pubid,
            if pubviaroot {
                PUBLICATION_PART_ROOT
            } else {
                PUBLICATION_PART_LEAF
            },
        );
    }

    classRel = table_open(RelationRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_class_relkind as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_CHAREQ as RegProcedure,
        CharGetDatum(relkind),
    );

    scan = table_beginscan_catalog(classRel, 1, key.as_mut_ptr().cast::<ScanKeyData>());

    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let relForm: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;
        let relid: Oid = (*relForm).oid;

        if is_publishable_class(relid, relForm)
            && !((*relForm).relispartition && pubviaroot)
            && !list_member_oid(exceptlist, relid)
        {
            result = lappend_oid(result, relid);
        }
    }

    table_endscan(scan);

    if pubviaroot {
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_class_relkind as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_CHAREQ as RegProcedure,
            CharGetDatum(RELKIND_PARTITIONED_TABLE as c_char),
        );

        scan = table_beginscan_catalog(classRel, 1, key.as_mut_ptr().cast::<ScanKeyData>());

        loop {
            tuple = heap_getnext(scan, ForwardScanDirection);
            if tuple.is_null() {
                break;
            }
            let relForm: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;
            let relid: Oid = (*relForm).oid;

            if is_publishable_class(relid, relForm)
                && !(*relForm).relispartition
                && !list_member_oid(exceptlist, relid)
            {
                result = lappend_oid(result, relid);
            }
        }

        table_endscan(scan);
    }

    table_close(classRel, AccessShareLock);
    result
}

/*
 * Gets the list of schema oids for a publication.
 *
 * This should only be used FOR TABLES IN SCHEMA publications.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPublicationSchemas(pubid: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let pubschsrel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Find all schemas associated with the publication */
    pubschsrel = table_open(PublicationNamespaceRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_publication_namespace_pnpubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(pubid),
    );

    scan = systable_beginscan(
        pubschsrel,
        PublicationNamespacePnnspidPnpubidIndexId as Oid,
        true,
        null_mut(),
        1,
        scankey.as_mut_ptr(),
    );
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let pubsch: Form_pg_publication_namespace;

        pubsch = GETSTRUCT(tup) as Form_pg_publication_namespace;

        result = lappend_oid(result, (*pubsch).pnnspid);
    }

    systable_endscan(scan);
    table_close(pubschsrel, AccessShareLock);

    result
}

/*
 * Gets the list of publication oids associated with a specified schema.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSchemaPublications(schemaid: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let pubschlist: *mut CatCList;
    let mut i: c_int;

    /* Find all publications associated with the schema */
    pubschlist = SearchSysCacheList1(PUBLICATIONNAMESPACEMAP, ObjectIdGetDatum(schemaid));
    i = 0;
    while i < (*pubschlist).n_members {
        let tup: HeapTuple = catlist_member_tuple(pubschlist, i);
        let pubid: Oid = (*(GETSTRUCT(tup) as Form_pg_publication_namespace)).pnpubid;

        result = lappend_oid(result, pubid);
        i += 1;
    }

    ReleaseSysCacheList(pubschlist);

    result
}

/*
 * Get the list of publishable relation oids for a specified schema.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSchemaPublicationRelations(
    schemaid: Oid,
    pub_partopt: PublicationPartOpt,
) -> *mut List {
    let classRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;
    let mut result: *mut List = NIL;

    Assert!(OidIsValid(schemaid));

    classRel = table_open(RelationRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_class_relnamespace as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(schemaid),
    );

    /* get all the relations present in the specified schema */
    scan = table_beginscan_catalog(classRel, 1, key.as_mut_ptr().cast::<ScanKeyData>());
    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let relForm: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;
        let relid: Oid = (*relForm).oid;
        let relkind: c_char;

        if !is_publishable_class(relid, relForm) {
            continue;
        }

        relkind = get_rel_relkind(relid);
        if relkind as c_int == RELKIND_RELATION as c_int {
            result = lappend_oid(result, relid);
        } else if relkind as c_int == RELKIND_PARTITIONED_TABLE as c_int {
            let mut partitionrels: *mut List = NIL;

            /*
             * It is quite possible that some of the partitions are in a
             * different schema than the parent table, so we need to get such
             * partitions separately.
             */
            partitionrels =
                GetPubPartitionOptionRelations(partitionrels, pub_partopt, (*relForm).oid);
            result = list_concat_unique_oid(result, partitionrels);
        }
    }

    table_endscan(scan);
    table_close(classRel, AccessShareLock);
    result
}

/*
 * Gets the list of all relations published by FOR TABLES IN SCHEMA
 * publication.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAllSchemaPublicationRelations(
    pubid: Oid,
    pub_partopt: PublicationPartOpt,
) -> *mut List {
    let mut result: *mut List = NIL;
    let pubschemalist: *mut List = GetPublicationSchemas(pubid);
    let mut cell: *mut ListCell;

    foreach!(cell, pubschemalist, {
        let schemaid: Oid = lfirst_oid(cell);
        let mut schemaRels: *mut List = NIL;

        schemaRels = GetSchemaPublicationRelations(schemaid, pub_partopt);
        result = list_concat(result, schemaRels);
    });

    result
}

/*
 * Get publication using oid
 *
 * The Publication struct and its data are palloc'ed here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPublication(pubid: Oid) -> *mut Publication {
    pg_func!(GetPublication);
    let tup: HeapTuple;
    let pub_: *mut Publication;
    let pubform: Form_pg_publication;

    tup = SearchSysCache1(PUBLICATIONOID, ObjectIdGetDatum(pubid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for publication %u", pubid);
    }

    pubform = GETSTRUCT(tup) as Form_pg_publication;

    pub_ = palloc_object::<Publication>();
    (*pub_).oid = pubid;
    (*pub_).name = pstrdup(NameStr(&raw const (*pubform).pubname));
    (*pub_).alltables = (*pubform).puballtables;
    (*pub_).allsequences = (*pubform).puballsequences;
    (*pub_).pubactions.pubinsert = (*pubform).pubinsert;
    (*pub_).pubactions.pubupdate = (*pubform).pubupdate;
    (*pub_).pubactions.pubdelete = (*pubform).pubdelete;
    (*pub_).pubactions.pubtruncate = (*pubform).pubtruncate;
    (*pub_).pubviaroot = (*pubform).pubviaroot;
    /* char to the enum's unsigned type, as the C assignment converts it */
    (*pub_).pubgencols_type = (*pubform).pubgencols as PublishGencolsType;

    ReleaseSysCache(tup);

    pub_
}

/*
 * Get Publication using name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPublicationByName(
    pubname: *const c_char,
    missing_ok: bool,
) -> *mut Publication {
    let oid: Oid;

    oid = get_publication_oid(pubname, missing_ok);

    if OidIsValid(oid) {
        GetPublication(oid)
    } else {
        null_mut()
    }
}

/*
 * A helper function for pg_get_publication_tables() to check whether the
 * table with the given relid is published in the specified publication.
 *
 * This function evaluates the effective published OID based on the
 * publish_via_partition_root setting, rather than just checking catalog entries
 * (e.g., pg_publication_rel). For instance, when publish_via_partition_root is
 * false, it returns false for a parent partitioned table and returns true
 * for its leaf partitions, even if the parent is the one explicitly added
 * to the publication.
 *
 * For performance reasons, this function avoids the overhead of constructing
 * the complete list of published tables during the evaluation. It can execute
 * quickly even when the publication contains a large number of relations.
 *
 * Note: this leaks memory for the ancestors list into the current memory
 * context.
 */
unsafe fn is_table_publishable_in_publication(relid: Oid, pub_: *mut Publication) -> bool {
    let relispartition: bool;
    let mut ancestors: *mut List = NIL;

    /*
     * For non-pubviaroot publications, a partitioned table is never the
     * effective published OID; only its leaf partitions can be.
     */
    if !(*pub_).pubviaroot && get_rel_relkind(relid) as c_int == RELKIND_PARTITIONED_TABLE as c_int
    {
        return false;
    }

    relispartition = get_rel_relispartition(relid);

    if relispartition {
        ancestors = get_partition_ancestors(relid);
    }

    if (*pub_).alltables {
        /*
         * ALL TABLES with pubviaroot includes only regular tables or top-most
         * partitioned tables -- never child partitions.
         */
        if (*pub_).pubviaroot && relispartition {
            return false;
        }

        /*
         * For ALL TABLES publications, the table is published unless it
         * appears in the EXCEPT clause. Only the top-most can appear in the
         * EXCEPT clause, so exclusion must be evaluated at the top-most
         * ancestor if it has. These publications store only EXCEPT'ed tables
         * in pg_publication_rel, so checking existence is sufficient.
         *
         * Note that this existence check below would incorrectly return true
         * (published) for partitions when pubviaroot is enabled; however,
         * that case is already caught and returned false by the above check.
         */
        return !SearchSysCacheExists2(
            PUBLICATIONRELMAP,
            ObjectIdGetDatum(if !ancestors.is_null() {
                llast_oid(ancestors)
            } else {
                relid
            }),
            ObjectIdGetDatum((*pub_).oid),
        );
    }

    /*
     * Non-ALL-TABLE publication cases.
     *
     * A table is published if it (or a containing schema) was explicitly
     * added, or if it is a partition whose ancestor was added.
     */

    /*
     * If an ancestor is published, the partition's status depends on
     * publish_via_partition_root value.
     *
     * If it's true, the ancestor's relation OID is the effective published
     * OID, so the partition itself should be excluded (return false).
     *
     * If it's false, the partition is covered by its ancestor's presence in
     * the publication, it should be included (return true).
     */
    if relispartition
        && OidIsValid(GetTopMostAncestorInPublication(
            (*pub_).oid,
            ancestors,
            null_mut(),
        ))
    {
        return !(*pub_).pubviaroot;
    }

    /*
     * Check whether the table is explicitly published via pg_publication_rel
     * or pg_publication_namespace.
     */
    SearchSysCacheExists2(
        PUBLICATIONRELMAP,
        ObjectIdGetDatum(relid),
        ObjectIdGetDatum((*pub_).oid),
    ) || SearchSysCacheExists2(
        PUBLICATIONNAMESPACEMAP,
        ObjectIdGetDatum(get_rel_namespace(relid)),
        ObjectIdGetDatum((*pub_).oid),
    )
}

/*
 * Helper function to get information of the tables in the given
 * publication(s).
 *
 * If filter_by_relid is true, only the row(s) for target_relid is returned;
 * if target_relid does not exist or is not part of the publications, zero
 * rows are returned.  If filter_by_relid is false, rows for all tables
 * within the specified publications are returned and target_relid is
 * ignored.
 *
 * Returns pubid, relid, column list, and row filter for each table.
 */
unsafe fn pg_get_publication_tables(
    fcinfo: FunctionCallInfo,
    pubnames: *mut ArrayType,
    target_relid: Oid,
    filter_by_relid: bool,
    pub_missing_ok: bool,
) -> Datum {
    const NUM_PUBLICATION_TABLES_ELEM: usize = 4;

    /*
     * State carried across SRF calls. We track the index ourselves instead of
     * using funcctx->call_cntr, so that concurrently dropped tables can be
     * skipped without emitting a row.
     */
    #[repr(C)]
    struct publication_tables_state {
        table_infos: *mut List, /* list of published_rel */
        curr_idx: c_int,        /* current index into table_infos */
    }

    /* sizeof and offsetof from the C */
    const _: () = assert!(size_of::<publication_tables_state>() == 16);
    const _: () = assert!(offset_of!(publication_tables_state, table_infos) == 0);
    const _: () = assert!(offset_of!(publication_tables_state, curr_idx) == 8);

    let mut funcctx: *mut FuncCallContext;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut ptstate: *mut publication_tables_state = null_mut();

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let tupdesc: TupleDesc;
        let oldcontext: MemoryContext;
        let mut table_infos: *mut List = NIL;
        let mut elems: *mut Datum = null_mut(); /* uninitialized in the C */
        let mut nelems: c_int = 0; /* uninitialized in the C */
        let mut i: c_int;
        let mut viaroot: bool = false;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * Preliminary check if the specified table can be published in the
         * first place. If not, we can return early without checking the given
         * publications and the table.
         */
        if filter_by_relid && !is_publishable_table(target_relid) {
            SRF_RETURN_DONE!(fcinfo, funcctx);
        }

        /* switch to memory context appropriate for multiple function calls */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /*
         * Deconstruct the parameter into elements where each element is a
         * publication name.
         */
        deconstruct_array_builtin(
            pubnames,
            TEXTOID as Oid,
            &raw mut elems,
            null_mut(),
            &raw mut nelems,
        );

        /* Get Oids of tables from each publication. */
        i = 0;
        while i < nelems {
            let pub_elem: *mut Publication;
            let mut pub_elem_tables: *mut List = NIL;
            let mut lc: *mut ListCell;

            pub_elem = GetPublicationByName(
                TextDatumGetCString(*elems.offset(i as isize)),
                pub_missing_ok,
            );

            if pub_elem.is_null() {
                i += 1;
                continue;
            }

            if filter_by_relid {
                /* Check if the given table is published for the publication */
                if is_table_publishable_in_publication(target_relid, pub_elem) {
                    pub_elem_tables = list_make1_oid(target_relid);
                }
            } else {
                /*
                 * Publications support partitioned tables. If
                 * publish_via_partition_root is false, all changes are
                 * replicated using leaf partition identity and schema, so we
                 * only need those. Otherwise, get the partitioned table
                 * itself.
                 */
                if (*pub_elem).alltables {
                    pub_elem_tables = GetAllPublicationRelations(
                        (*pub_elem).oid,
                        RELKIND_RELATION as c_char,
                        (*pub_elem).pubviaroot,
                    );
                } else {
                    let relids: *mut List;
                    let schemarelids: *mut List;

                    relids = GetIncludedPublicationRelations(
                        (*pub_elem).oid,
                        if (*pub_elem).pubviaroot {
                            PUBLICATION_PART_ROOT
                        } else {
                            PUBLICATION_PART_LEAF
                        },
                    );
                    schemarelids = GetAllSchemaPublicationRelations(
                        (*pub_elem).oid,
                        if (*pub_elem).pubviaroot {
                            PUBLICATION_PART_ROOT
                        } else {
                            PUBLICATION_PART_LEAF
                        },
                    );
                    pub_elem_tables = list_concat_unique_oid(relids, schemarelids);
                }
            }

            /*
             * Record the published table and the corresponding publication so
             * that we can get row filters and column lists later.
             *
             * When a table is published by multiple publications, to obtain
             * all row filters and column lists, the structure related to this
             * table will be recorded multiple times.
             */
            foreach!(lc, pub_elem_tables, {
                let table_info: *mut published_rel = palloc_object::<published_rel>();

                (*table_info).relid = lfirst_oid(lc);
                (*table_info).pubid = (*pub_elem).oid;
                table_infos = lappend(table_infos, table_info.cast());
            });

            /* At least one publication is using publish_via_partition_root. */
            if (*pub_elem).pubviaroot {
                viaroot = true;
            }
            i += 1;
        }

        /*
         * If the publication publishes partition changes via their respective
         * root partitioned tables, we must exclude partitions in favor of
         * including the root partitioned tables. Otherwise, the function
         * could return both the child and parent tables which could cause
         * data of the child table to be double-published on the subscriber
         * side.
         */
        if viaroot {
            filter_partitions(table_infos);
        }

        /* Construct a tuple descriptor for the result rows. */
        tupdesc = CreateTemplateTupleDesc(NUM_PUBLICATION_TABLES_ELEM as c_int);
        TupleDescInitEntry(
            tupdesc,
            1 as AttrNumber,
            c"pubid".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            2 as AttrNumber,
            c"relid".as_ptr(),
            OIDOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            3 as AttrNumber,
            c"attrs".as_ptr(),
            INT2VECTOROID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            4 as AttrNumber,
            c"qual".as_ptr(),
            PG_NODE_TREEOID as Oid,
            -1,
            0,
        );

        TupleDescFinalize(tupdesc);
        (*funcctx).tuple_desc = BlessTupleDesc(tupdesc);

        /* Store the state to be used across SRF calls. */
        ptstate = palloc_object::<publication_tables_state>();
        (*ptstate).table_infos = table_infos;
        (*ptstate).curr_idx = 0;
        (*funcctx).user_fctx = ptstate.cast();

        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    ptstate = (*funcctx).user_fctx as *mut publication_tables_state;

    while (*ptstate).curr_idx < list_length((*ptstate).table_infos) {
        let mut pubtuple: HeapTuple = null_mut();
        let rettuple: HeapTuple;
        let pub_: *mut Publication;
        let table_info: *mut published_rel =
            list_nth((*ptstate).table_infos, (*ptstate).curr_idx) as *mut published_rel;
        let relid: Oid = (*table_info).relid;
        let rel: Relation;
        let schemaid: Oid;
        let mut values: [Datum; NUM_PUBLICATION_TABLES_ELEM] = [0; NUM_PUBLICATION_TABLES_ELEM];
        let mut nulls: [bool; NUM_PUBLICATION_TABLES_ELEM] = [false; NUM_PUBLICATION_TABLES_ELEM];

        /* Advance the index for the next call. */
        (*ptstate).curr_idx += 1;

        /*
         * The table OIDs were collected earlier, so a table may have been
         * dropped before we get here. try_table_open() returns NULL if it is
         * already gone, in which case we skip it; such tables are simply
         * absent from the result set, which is the expected point-in-time
         * behavior.
         */
        rel = try_table_open(relid, AccessShareLock);
        if rel.is_null() {
            continue;
        }

        /*
         * Form tuple with appropriate data.
         */

        pub_ = GetPublication((*table_info).pubid);

        values[0] = ObjectIdGetDatum((*pub_).oid);
        values[1] = ObjectIdGetDatum(relid);

        /*
         * We don't consider row filters or column lists for FOR ALL TABLES or
         * FOR TABLES IN SCHEMA publications.
         */
        schemaid = RelationGetNamespace(rel);
        if !(*pub_).alltables
            && !SearchSysCacheExists2(
                PUBLICATIONNAMESPACEMAP,
                ObjectIdGetDatum(schemaid),
                ObjectIdGetDatum((*pub_).oid),
            )
        {
            pubtuple = SearchSysCacheCopy2(
                PUBLICATIONRELMAP,
                ObjectIdGetDatum(relid),
                ObjectIdGetDatum((*pub_).oid),
            );
        }

        if HeapTupleIsValid(pubtuple) {
            /* Lookup the column list attribute. */
            values[2] = SysCacheGetAttr(
                PUBLICATIONRELMAP,
                pubtuple,
                Anum_pg_publication_rel_prattrs as AttrNumber,
                &raw mut nulls[2],
            );

            /* Null indicates no filter. */
            values[3] = SysCacheGetAttr(
                PUBLICATIONRELMAP,
                pubtuple,
                Anum_pg_publication_rel_prqual as AttrNumber,
                &raw mut nulls[3],
            );
        } else {
            nulls[2] = true;
            nulls[3] = true;
        }

        /* Show all columns when the column list is not specified. */
        if nulls[2] {
            let mut nattnums: c_int = 0;
            let attnums: *mut int16;
            let desc: TupleDesc = RelationGetDescr(rel);
            let mut i: c_int;

            attnums = palloc_array::<int16>((*desc).natts as Size);

            i = 0;
            while i < (*desc).natts {
                let att: Form_pg_attribute = TupleDescAttr(desc, i);

                if (*att).attisdropped {
                    i += 1;
                    continue;
                }

                if (*att).attgenerated != 0 {
                    /* We only support replication of STORED generated cols. */
                    if (*att).attgenerated as c_int != ATTRIBUTE_GENERATED_STORED as c_int {
                        i += 1;
                        continue;
                    }

                    /*
                     * User hasn't requested to replicate STORED generated
                     * cols.
                     */
                    if (*pub_).pubgencols_type != PUBLISH_GENCOLS_STORED {
                        i += 1;
                        continue;
                    }
                }

                *attnums.offset(nattnums as isize) = (*att).attnum;
                nattnums += 1;
                i += 1;
            }

            if nattnums > 0 {
                values[2] = PointerGetDatum(buildint2vector(attnums, nattnums));
                nulls[2] = false;
            }
        }

        table_close(rel, AccessShareLock);

        rettuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());

        SRF_RETURN_NEXT!(fcinfo, funcctx, HeapTupleGetDatum(rettuple));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_publication_tables_a(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * Get information for all tables in the given publications.
     * filter_by_relid is false so all tables are returned; pub_missing_ok is
     * false for backward compatibility.
     */
    pg_get_publication_tables(
        fcinfo,
        PG_GETARG_ARRAYTYPE_P(fcinfo, 0),
        InvalidOid,
        false,
        false,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_publication_tables_b(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * Get information for the specified table in the given publications. The
     * SQL-level function is declared STRICT, so target_relid is guaranteed to
     * be non-NULL here.
     */
    pg_get_publication_tables(
        fcinfo,
        PG_GETARG_ARRAYTYPE_P(fcinfo, 0),
        PG_GETARG_OID(fcinfo, 1),
        true,
        true,
    )
}

/*
 * Returns Oids of sequences in a publication.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_publication_sequences(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut sequences: *mut List = NIL;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let pubname: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
        let publication: *mut Publication;
        let oldcontext: MemoryContext;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /* switch to memory context appropriate for multiple function calls */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        publication = GetPublicationByName(pubname, false);

        if (*publication).allsequences {
            sequences =
                GetAllPublicationRelations((*publication).oid, RELKIND_SEQUENCE as c_char, false);
        }

        (*funcctx).user_fctx = sequences.cast::<c_void>();

        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    sequences = (*funcctx).user_fctx as *mut List;

    /* int list_length() against uint64 call_cntr: compared as uint64 */
    if (*funcctx).call_cntr < list_length(sequences) as uint64 {
        /* uint64 to the int parameter, as the C's argument passing converts */
        let relid: Oid = list_nth_oid(sequences, (*funcctx).call_cntr as c_int);

        SRF_RETURN_NEXT!(fcinfo, funcctx, ObjectIdGetDatum(relid));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}
