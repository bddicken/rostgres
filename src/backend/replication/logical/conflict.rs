/*-------------------------------------------------------------------------
 * conflict.rs
 *	   Support routines for logging conflicts.
 *
 * Copyright (c) 2024-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/conflict.rs
 *
 * This file contains the code for logging conflicts on the subscriber during
 * logical replication.
 *
 * Ported from conflict.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(GetTupleTransactionInfo(_, _, _, _));
pg_check_decl!(ReportApplyConflict(_, _, _, _, _, _, _));
pg_check_decl!(InitConflictIndexes(_));

static ConflictTypeNames: [&CStr; 8] = [
    /* [CT_INSERT_EXISTS] = */ c"insert_exists",
    /* [CT_UPDATE_ORIGIN_DIFFERS] = */ c"update_origin_differs",
    /* [CT_UPDATE_EXISTS] = */ c"update_exists",
    /* [CT_UPDATE_DELETED] = */ c"update_deleted",
    /* [CT_UPDATE_MISSING] = */ c"update_missing",
    /* [CT_DELETE_ORIGIN_DIFFERS] = */ c"delete_origin_differs",
    /* [CT_DELETE_MISSING] = */ c"delete_missing",
    /* [CT_MULTIPLE_UNIQUE_CONFLICTS] = */ c"multiple_unique_conflicts",
];

/* the C's designated initializers, checked against the enum's values */
const _: () = assert!(CT_INSERT_EXISTS == 0);
const _: () = assert!(CT_UPDATE_ORIGIN_DIFFERS == 1);
const _: () = assert!(CT_UPDATE_EXISTS == 2);
const _: () = assert!(CT_UPDATE_DELETED == 3);
const _: () = assert!(CT_UPDATE_MISSING == 4);
const _: () = assert!(CT_DELETE_ORIGIN_DIFFERS == 5);
const _: () = assert!(CT_DELETE_MISSING == 6);
const _: () = assert!(CT_MULTIPLE_UNIQUE_CONFLICTS == 7);

/*
 * static int	errcode_apply_conflict(ConflictType type);
 * static void errdetail_apply_conflict(EState *estate,
 *									 ResultRelInfo *relinfo,
 *									 ConflictType type,
 *									 TupleTableSlot *searchslot,
 *									 TupleTableSlot *localslot,
 *									 TupleTableSlot *remoteslot,
 *									 Oid indexoid, TransactionId localxmin,
 *									 ReplOriginId localorigin,
 *									 TimestampTz localts, StringInfo err_msg);
 * static void get_tuple_desc(EState *estate, ResultRelInfo *relinfo,
 *						   ConflictType type, char **key_desc,
 *						   TupleTableSlot *localslot, char **local_desc,
 *						   TupleTableSlot *remoteslot, char **remote_desc,
 *						   TupleTableSlot *searchslot, char **search_desc,
 *						   Oid indexoid);
 * static char *build_index_value_desc(EState *estate, Relation localrel,
 *									TupleTableSlot *slot, Oid indexoid);
 */

/*
 * Get the xmin and commit timestamp data (origin and timestamp) associated
 * with the provided local row.
 *
 * Return true if the commit timestamp data was found, false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTupleTransactionInfo(
    localslot: *mut TupleTableSlot,
    xmin: *mut TransactionId,
    localorigin: *mut ReplOriginId,
    localts: *mut TimestampTz,
) -> bool {
    pg_func!(GetTupleTransactionInfo);
    let xminDatum: Datum;
    let mut isnull: bool = false;

    xminDatum = slot_getsysattr(localslot, MinTransactionIdAttributeNumber, &raw mut isnull);
    *xmin = DatumGetTransactionId(xminDatum);
    Assert!(!isnull);

    /*
     * The commit timestamp data is not available if track_commit_timestamp is
     * disabled.
     */
    if !track_commit_timestamp {
        *localorigin = InvalidReplOriginId as ReplOriginId;
        *localts = 0;
        return false;
    }

    TransactionIdGetCommitTsData(*xmin, localts, localorigin)
}

/*
 * This function is used to report a conflict while applying replication
 * changes.
 *
 * 'searchslot' should contain the tuple used to search the local row to be
 * updated or deleted.
 *
 * 'remoteslot' should contain the remote new tuple, if any.
 *
 * conflicttuples is a list of local rows that caused the conflict and the
 * conflict related information. See ConflictTupleInfo.
 *
 * The caller must ensure that all the indexes passed in ConflictTupleInfo are
 * locked so that we can fetch and display the conflicting key values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReportApplyConflict(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    elevel: c_int,
    type_: ConflictType,
    searchslot: *mut TupleTableSlot,
    remoteslot: *mut TupleTableSlot,
    conflicttuples: *mut List,
) {
    pg_func!(ReportApplyConflict);
    let localrel: Relation = (*relinfo).ri_RelationDesc;
    let mut err_detail = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(err_detail.as_mut_ptr());

    /* Form errdetail message by combining conflicting tuples information. */
    foreach_ptr!(
        ConflictTupleInfo,
        conflicttuple,
        conflicttuple__state,
        conflicttuples,
        {
            errdetail_apply_conflict(
                estate,
                relinfo,
                type_,
                searchslot,
                (*conflicttuple).slot,
                remoteslot,
                (*conflicttuple).indexoid,
                (*conflicttuple).xmin,
                (*conflicttuple).origin,
                (*conflicttuple).ts,
                err_detail.as_mut_ptr(),
            );
        }
    );

    pgstat_report_subscription_conflict((*MySubscription).oid, type_);

    /* ConflictTypeNames[type] */
    ereport!(
        elevel,
        errcode_apply_conflict(type_),
        errmsg!(
            "conflict detected on relation \"%s.%s\": conflict=%s",
            get_namespace_name(RelationGetNamespace(localrel)),
            RelationGetRelationName(localrel),
            (*ConflictTypeNames.as_ptr().add(type_ as usize)).as_ptr()
        ),
        errdetail_internal!("%s", (*err_detail.as_mut_ptr()).data)
    );
}

/*
 * Find all unique indexes to check for a conflict and store them into
 * ResultRelInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitConflictIndexes(relInfo: *mut ResultRelInfo) {
    let mut uniqueIndexes: *mut List = NIL;

    let mut i: c_int = 0;
    while i < (*relInfo).ri_NumIndices {
        let indexRelation: Relation = *(*relInfo).ri_IndexRelationDescs.offset(i as isize);

        if indexRelation.is_null() {
            i += 1;
            continue;
        }

        /* Detect conflict only for unique indexes */
        if !(**(*relInfo).ri_IndexRelationInfo.offset(i as isize)).ii_Unique {
            i += 1;
            continue;
        }

        /* Don't support conflict detection for deferrable index */
        if !(*(*indexRelation).rd_index).indimmediate {
            i += 1;
            continue;
        }

        uniqueIndexes = lappend_oid(uniqueIndexes, RelationGetRelid(indexRelation));
        i += 1;
    }

    (*relInfo).ri_onConflictArbiterIndexes = uniqueIndexes;
}

/*
 * Add SQLSTATE error code to the current conflict report.
 */
unsafe fn errcode_apply_conflict(type_: ConflictType) -> c_int {
    pg_func!(errcode_apply_conflict);
    match type_ {
        CT_INSERT_EXISTS | CT_UPDATE_EXISTS | CT_MULTIPLE_UNIQUE_CONFLICTS => {
            return errcode(ERRCODE_UNIQUE_VIOLATION);
        }
        CT_UPDATE_ORIGIN_DIFFERS
        | CT_UPDATE_MISSING
        | CT_DELETE_ORIGIN_DIFFERS
        | CT_UPDATE_DELETED
        | CT_DELETE_MISSING => {
            return errcode(ERRCODE_T_R_SERIALIZATION_FAILURE);
        }
        /* the C's switch names every value and has no default */
        _ => {}
    }

    Assert!(false);
    0 /* silence compiler warning */
}

/*
 * Helper function to build the additional details for conflicting key,
 * local row, remote row, and replica identity columns.
 */
unsafe fn append_tuple_value_detail(buf: StringInfo, tuple_values: *mut List) {
    pg_func!(append_tuple_value_detail);
    let mut first: bool = true;

    Assert!(!buf.is_null() && tuple_values != NIL);

    foreach_ptr!(c_char, tuple_value, tuple_value__state, tuple_values, {
        /*
         * Skip if the value is NULL. This means the current user does not
         * have enough permissions to see all columns in the table. See
         * get_tuple_desc().
         */
        if tuple_value.is_null() {
            continue;
        }

        /* standard SQL punctuation, not translated */
        if !first {
            appendStringInfoString(buf, c", ".as_ptr());
        }

        appendStringInfoString(buf, tuple_value);
        first = false;
    });
}

/*
 * Add an errdetail() line showing conflict detail.
 *
 * The DETAIL line comprises of two parts:
 * 1. Explanation of the conflict type, including the origin and commit
 *    timestamp of the local row.
 * 2. Display of conflicting key, local row, remote new row, and replica
 *    identity columns, if any. The remote old row is excluded as its
 *    information is covered in the replica identity columns.
 */
#[allow(clippy::too_many_arguments)] /* the C's parameters */
unsafe fn errdetail_apply_conflict(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    type_: ConflictType,
    searchslot: *mut TupleTableSlot,
    localslot: *mut TupleTableSlot,
    remoteslot: *mut TupleTableSlot,
    indexoid: Oid,
    localxmin: TransactionId,
    localorigin: ReplOriginId,
    localts: TimestampTz,
    err_msg: StringInfo,
) {
    pg_func!(errdetail_apply_conflict);
    let mut err_detail = MaybeUninit::<StringInfoData>::uninit();
    let mut tuple_buf = MaybeUninit::<StringInfoData>::uninit();
    /* uninitialized in the C; replorigin_by_oid() sets it before any use */
    let mut origin_name: *mut c_char = null_mut();
    let mut key_desc: *mut c_char = null_mut();
    let mut local_desc: *mut c_char = null_mut();
    let mut remote_desc: *mut c_char = null_mut();
    let mut search_desc: *mut c_char = null_mut();

    let err_detail_p: StringInfo = err_detail.as_mut_ptr();
    let tuple_buf_p: StringInfo = tuple_buf.as_mut_ptr();

    /* Get key, replica identity, remote, and local value data */
    get_tuple_desc(
        estate,
        relinfo,
        type_,
        &raw mut key_desc,
        localslot,
        &raw mut local_desc,
        remoteslot,
        &raw mut remote_desc,
        searchslot,
        &raw mut search_desc,
        indexoid,
    );

    initStringInfo(err_detail_p);
    initStringInfo(tuple_buf_p);

    /* Construct a detailed message describing the type of conflict */
    match type_ {
        CT_INSERT_EXISTS | CT_UPDATE_EXISTS | CT_MULTIPLE_UNIQUE_CONFLICTS => {
            Assert!(
                OidIsValid(indexoid)
                    && CheckRelationOidLockedByMe(indexoid, RowExclusiveLock as LOCKMODE, true)
            );

            if (*err_msg).len == 0 {
                append_tuple_value_detail(tuple_buf_p, list_make2(remote_desc, search_desc));

                if (*tuple_buf_p).len != 0 {
                    appendStringInfo!(
                        err_detail_p,
                        _("Could not apply remote change: %s.\n"),
                        (*tuple_buf_p).data
                    );
                } else {
                    appendStringInfo!(err_detail_p, _("Could not apply remote change.\n"));
                }

                resetStringInfo(tuple_buf_p);
            }

            append_tuple_value_detail(tuple_buf_p, list_make2(key_desc, local_desc));

            if localts != 0 {
                if localorigin == InvalidReplOriginId as ReplOriginId {
                    if (*tuple_buf_p).len != 0 {
                        appendStringInfo!(
                            err_detail_p,
                            _(
                                "Key already exists in unique index \"%s\", modified locally in transaction %u at %s: %s."
                            ),
                            get_rel_name(indexoid),
                            localxmin,
                            timestamptz_to_str(localts),
                            (*tuple_buf_p).data
                        );
                    } else {
                        appendStringInfo!(
                            err_detail_p,
                            _(
                                "Key already exists in unique index \"%s\", modified locally in transaction %u at %s."
                            ),
                            get_rel_name(indexoid),
                            localxmin,
                            timestamptz_to_str(localts)
                        );
                    }
                } else if replorigin_by_oid(localorigin, true, &raw mut origin_name) {
                    if (*tuple_buf_p).len != 0 {
                        appendStringInfo!(
                            err_detail_p,
                            _(
                                "Key already exists in unique index \"%s\", modified by origin \"%s\" in transaction %u at %s: %s."
                            ),
                            get_rel_name(indexoid),
                            origin_name,
                            localxmin,
                            timestamptz_to_str(localts),
                            (*tuple_buf_p).data
                        );
                    } else {
                        appendStringInfo!(
                            err_detail_p,
                            _(
                                "Key already exists in unique index \"%s\", modified by origin \"%s\" in transaction %u at %s."
                            ),
                            get_rel_name(indexoid),
                            origin_name,
                            localxmin,
                            timestamptz_to_str(localts)
                        );
                    }
                }
                /*
                 * The origin that modified this row has been removed. This
                 * can happen if the origin was created by a different apply
                 * worker and its associated subscription and origin were
                 * dropped after updating the row, or if the origin was
                 * manually dropped by the user.
                 */
                else if (*tuple_buf_p).len != 0 {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Key already exists in unique index \"%s\", modified by a non-existent origin in transaction %u at %s: %s."
                        ),
                        get_rel_name(indexoid),
                        localxmin,
                        timestamptz_to_str(localts),
                        (*tuple_buf_p).data
                    );
                } else {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Key already exists in unique index \"%s\", modified by a non-existent origin in transaction %u at %s."
                        ),
                        get_rel_name(indexoid),
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
            } else if (*tuple_buf_p).len != 0 {
                appendStringInfo!(
                    err_detail_p,
                    _("Key already exists in unique index \"%s\", modified in transaction %u: %s."),
                    get_rel_name(indexoid),
                    localxmin,
                    (*tuple_buf_p).data
                );
            } else {
                appendStringInfo!(
                    err_detail_p,
                    _("Key already exists in unique index \"%s\", modified in transaction %u."),
                    get_rel_name(indexoid),
                    localxmin
                );
            }
        }

        CT_UPDATE_ORIGIN_DIFFERS => {
            append_tuple_value_detail(
                tuple_buf_p,
                list_make3(local_desc, remote_desc, search_desc),
            );

            if localorigin == InvalidReplOriginId as ReplOriginId {
                if (*tuple_buf_p).len != 0 {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Updating the row that was modified locally in transaction %u at %s: %s."
                        ),
                        localxmin,
                        timestamptz_to_str(localts),
                        (*tuple_buf_p).data
                    );
                } else {
                    appendStringInfo!(
                        err_detail_p,
                        _("Updating the row that was modified locally in transaction %u at %s."),
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
            } else if replorigin_by_oid(localorigin, true, &raw mut origin_name) {
                if (*tuple_buf_p).len != 0 {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Updating the row that was modified by a different origin \"%s\" in transaction %u at %s: %s."
                        ),
                        origin_name,
                        localxmin,
                        timestamptz_to_str(localts),
                        (*tuple_buf_p).data
                    );
                } else {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Updating the row that was modified by a different origin \"%s\" in transaction %u at %s."
                        ),
                        origin_name,
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
            }
            /* The origin that modified this row has been removed. */
            else if (*tuple_buf_p).len != 0 {
                appendStringInfo!(
                    err_detail_p,
                    _(
                        "Updating the row that was modified by a non-existent origin in transaction %u at %s: %s."
                    ),
                    localxmin,
                    timestamptz_to_str(localts),
                    (*tuple_buf_p).data
                );
            } else {
                appendStringInfo!(
                    err_detail_p,
                    _(
                        "Updating the row that was modified by a non-existent origin in transaction %u at %s."
                    ),
                    localxmin,
                    timestamptz_to_str(localts)
                );
            }
        }

        CT_UPDATE_DELETED => {
            append_tuple_value_detail(tuple_buf_p, list_make2(remote_desc, search_desc));

            if (*tuple_buf_p).len != 0 {
                appendStringInfo!(
                    err_detail_p,
                    _("Could not find the row to be updated: %s.\n"),
                    (*tuple_buf_p).data
                );
            } else {
                appendStringInfo!(err_detail_p, _("Could not find the row to be updated.\n"));
            }

            if localts != 0 {
                if localorigin == InvalidReplOriginId as ReplOriginId {
                    appendStringInfo!(
                        err_detail_p,
                        _("The row to be updated was deleted locally in transaction %u at %s."),
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                } else if replorigin_by_oid(localorigin, true, &raw mut origin_name) {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "The row to be updated was deleted by a different origin \"%s\" in transaction %u at %s."
                        ),
                        origin_name,
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
                /* The origin that modified this row has been removed. */
                else {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "The row to be updated was deleted by a non-existent origin in transaction %u at %s."
                        ),
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
            } else {
                appendStringInfoString(
                    err_detail_p,
                    gettext(c"The row to be updated was deleted.".as_ptr()),
                );
            }
        }

        CT_UPDATE_MISSING => {
            append_tuple_value_detail(tuple_buf_p, list_make2(remote_desc, search_desc));

            if (*tuple_buf_p).len != 0 {
                appendStringInfo!(
                    err_detail_p,
                    _("Could not find the row to be updated: %s."),
                    (*tuple_buf_p).data
                );
            } else {
                appendStringInfo!(err_detail_p, _("Could not find the row to be updated."));
            }
        }

        CT_DELETE_ORIGIN_DIFFERS => {
            append_tuple_value_detail(
                tuple_buf_p,
                list_make3(local_desc, remote_desc, search_desc),
            );

            if localorigin == InvalidReplOriginId as ReplOriginId {
                if (*tuple_buf_p).len != 0 {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Deleting the row that was modified locally in transaction %u at %s: %s."
                        ),
                        localxmin,
                        timestamptz_to_str(localts),
                        (*tuple_buf_p).data
                    );
                } else {
                    appendStringInfo!(
                        err_detail_p,
                        _("Deleting the row that was modified locally in transaction %u at %s."),
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
            } else if replorigin_by_oid(localorigin, true, &raw mut origin_name) {
                if (*tuple_buf_p).len != 0 {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Deleting the row that was modified by a different origin \"%s\" in transaction %u at %s: %s."
                        ),
                        origin_name,
                        localxmin,
                        timestamptz_to_str(localts),
                        (*tuple_buf_p).data
                    );
                } else {
                    appendStringInfo!(
                        err_detail_p,
                        _(
                            "Deleting the row that was modified by a different origin \"%s\" in transaction %u at %s."
                        ),
                        origin_name,
                        localxmin,
                        timestamptz_to_str(localts)
                    );
                }
            }
            /* The origin that modified this row has been removed. */
            else if (*tuple_buf_p).len != 0 {
                appendStringInfo!(
                    err_detail_p,
                    _(
                        "Deleting the row that was modified by a non-existent origin in transaction %u at %s: %s."
                    ),
                    localxmin,
                    timestamptz_to_str(localts),
                    (*tuple_buf_p).data
                );
            } else {
                appendStringInfo!(
                    err_detail_p,
                    _(
                        "Deleting the row that was modified by a non-existent origin in transaction %u at %s."
                    ),
                    localxmin,
                    timestamptz_to_str(localts)
                );
            }
        }

        CT_DELETE_MISSING => {
            append_tuple_value_detail(tuple_buf_p, list_make1(search_desc));

            if (*tuple_buf_p).len != 0 {
                appendStringInfo!(
                    err_detail_p,
                    _("Could not find the row to be deleted: %s."),
                    (*tuple_buf_p).data
                );
            } else {
                appendStringInfo!(err_detail_p, _("Could not find the row to be deleted."));
            }
        }

        /* the C's switch names every value and has no default */
        _ => {}
    }

    Assert!((*err_detail_p).len > 0);

    /*
     * Insert a blank line to visually separate the new detail line from the
     * existing ones.
     */
    if (*err_msg).len > 0 {
        appendStringInfoChar(err_msg, b'\n' as c_char);
    }

    appendStringInfoString(err_msg, (*err_detail_p).data);
}

/*
 * Extract conflicting key, local row, remote row, and replica identity
 * columns. Results are set at xxx_desc.
 *
 * If the output is NULL, it indicates that the current user lacks permissions
 * to view the columns involved.
 */
#[allow(clippy::too_many_arguments)] /* the C's parameters */
unsafe fn get_tuple_desc(
    estate: *mut EState,
    relinfo: *mut ResultRelInfo,
    type_: ConflictType,
    key_desc: *mut *mut c_char,
    localslot: *mut TupleTableSlot,
    local_desc: *mut *mut c_char,
    remoteslot: *mut TupleTableSlot,
    remote_desc: *mut *mut c_char,
    searchslot: *mut TupleTableSlot,
    search_desc: *mut *mut c_char,
    indexoid: Oid,
) {
    pg_func!(get_tuple_desc);
    let localrel: Relation = (*relinfo).ri_RelationDesc;
    let relid: Oid = RelationGetRelid(localrel);
    let tupdesc: TupleDesc = RelationGetDescr(localrel);
    #[allow(unused_assignments)] /* the C's initializer */ let mut desc: *mut c_char = null_mut();

    Assert!(
        (!localslot.is_null() && !local_desc.is_null())
            || (!remoteslot.is_null() && !remote_desc.is_null())
            || (!searchslot.is_null() && !search_desc.is_null())
    );

    /*
     * Report the conflicting key values in the case of a unique constraint
     * violation.
     */
    if type_ == CT_INSERT_EXISTS
        || type_ == CT_UPDATE_EXISTS
        || type_ == CT_MULTIPLE_UNIQUE_CONFLICTS
    {
        Assert!(OidIsValid(indexoid) && !localslot.is_null());

        desc = build_index_value_desc(estate, localrel, localslot, indexoid);

        if !desc.is_null() {
            *key_desc = psprintf!(_("key %s"), desc);
        }
    }

    if !localslot.is_null() {
        /*
         * The 'modifiedCols' only applies to the new tuple, hence we pass
         * NULL for the local row.
         */
        desc = ExecBuildSlotValueDescription(relid, localslot, tupdesc, null_mut(), 64);

        if !desc.is_null() {
            *local_desc = psprintf!(_("local row %s"), desc);
        }
    }

    if !remoteslot.is_null() {
        let modifiedCols: *mut Bitmapset;

        /*
         * Although logical replication doesn't maintain the bitmap for the
         * columns being inserted, we still use it to create 'modifiedCols'
         * for consistency with other calls to ExecBuildSlotValueDescription.
         *
         * Note that generated columns are formed locally on the subscriber.
         */
        modifiedCols = bms_union(
            ExecGetInsertedCols(relinfo, estate),
            ExecGetUpdatedCols(relinfo, estate),
        );
        desc = ExecBuildSlotValueDescription(relid, remoteslot, tupdesc, modifiedCols, 64);

        if !desc.is_null() {
            *remote_desc = psprintf!(_("remote row %s"), desc);
        }
    }

    if !searchslot.is_null() {
        /*
         * Note that while index other than replica identity may be used (see
         * IsIndexUsableForReplicaIdentityFull for details) to find the tuple
         * when applying update or delete, such an index scan may not result
         * in a unique tuple and we still compare the complete tuple in such
         * cases, thus such indexes are not used here.
         *
         * XXX This can disagree with the index the apply worker searched by,
         * see FindReplTupleInLocalRel(). It may not even be one that
         * ExecOpenIndices() locked.
         */
        let replica_index: Oid = GetRelationIdentityOrPK(localrel);

        Assert!(type_ != CT_INSERT_EXISTS);

        /*
         * If the table has a valid replica identity index, build the index
         * key value string. Otherwise, construct the full tuple value for
         * REPLICA IDENTITY FULL cases.
         */
        if OidIsValid(replica_index) {
            desc = build_index_value_desc(estate, localrel, searchslot, replica_index);
        } else {
            desc = ExecBuildSlotValueDescription(relid, searchslot, tupdesc, null_mut(), 64);
        }

        if !desc.is_null() {
            if OidIsValid(replica_index) {
                *search_desc = psprintf!(_("replica identity %s"), desc);
            } else {
                *search_desc = psprintf!(_("replica identity full %s"), desc);
            }
        }
    }
}

/*
 * Helper functions to construct a string describing the contents of an index
 * entry. See BuildIndexValueDescription for details.
 *
 * The caller must ensure that the index with the OID 'indexoid' is locked so
 * that we can fetch and display the conflicting key value.
 */
unsafe fn build_index_value_desc(
    estate: *mut EState,
    localrel: Relation,
    slot: *mut TupleTableSlot,
    indexoid: Oid,
) -> *mut c_char {
    pg_func!(build_index_value_desc);
    let index_value: *mut c_char;
    let indexDesc: Relation;
    let mut values = MaybeUninit::<[Datum; INDEX_MAX_KEYS as usize]>::uninit();
    let mut isnull = MaybeUninit::<[bool; INDEX_MAX_KEYS as usize]>::uninit();
    let mut tableslot: *mut TupleTableSlot = slot;

    if tableslot.is_null() {
        return null_mut();
    }

    Assert!(CheckRelationOidLockedByMe(
        indexoid,
        RowExclusiveLock as LOCKMODE,
        true
    ));

    indexDesc = index_open(indexoid, NoLock as LOCKMODE);

    /*
     * If the slot is a virtual slot, copy it into a heap tuple slot as
     * FormIndexDatum only works with heap tuple slots.
     */
    if TTS_IS_VIRTUAL(slot) {
        tableslot = table_slot_create(localrel, &raw mut (*estate).es_tupleTable);
        tableslot = ExecCopySlot(tableslot, slot);
    }

    /*
     * Initialize ecxt_scantuple for potential use in FormIndexDatum when
     * index expressions are present.
     */
    (*GetPerTupleExprContext(estate)).ecxt_scantuple = tableslot;

    /*
     * The values/nulls arrays passed to BuildIndexValueDescription should be
     * the results of FormIndexDatum, which are the "raw" input to the index
     * AM.
     */
    FormIndexDatum(
        BuildIndexInfo(indexDesc),
        tableslot,
        estate,
        values.as_mut_ptr().cast(),
        isnull.as_mut_ptr().cast(),
    );

    index_value =
        BuildIndexValueDescription(indexDesc, values.as_ptr().cast(), isnull.as_ptr().cast());

    index_close(indexDesc, NoLock as LOCKMODE);

    index_value
}
