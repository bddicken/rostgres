/*
 *	pg_upgrade_support.rs
 *
 *	server-side functions to set backend global variables
 *	to control oid and relfilenumber assignment, and do other special
 *	hacks needed for pg_upgrade.
 *
 *	Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *	src/backend/utils/adt/pg_upgrade_support.rs
 *
 *	Ported from pg_upgrade_support.c.
 */

use core::ffi::{c_char, c_int};
use core::mem::{offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(binary_upgrade_set_next_pg_tablespace_oid(_));
pg_check_decl!(binary_upgrade_set_next_pg_type_oid(_));
pg_check_decl!(binary_upgrade_set_next_array_pg_type_oid(_));
pg_check_decl!(binary_upgrade_set_next_multirange_pg_type_oid(_));
pg_check_decl!(binary_upgrade_set_next_multirange_array_pg_type_oid(_));
pg_check_decl!(binary_upgrade_set_next_heap_pg_class_oid(_));
pg_check_decl!(binary_upgrade_set_next_heap_relfilenode(_));
pg_check_decl!(binary_upgrade_set_next_index_pg_class_oid(_));
pg_check_decl!(binary_upgrade_set_next_index_relfilenode(_));
pg_check_decl!(binary_upgrade_set_next_toast_pg_class_oid(_));
pg_check_decl!(binary_upgrade_set_next_toast_relfilenode(_));
pg_check_decl!(binary_upgrade_set_next_attribute_versions(_));
pg_check_decl!(binary_upgrade_set_next_pg_enum_oid(_));
pg_check_decl!(binary_upgrade_set_next_pg_authid_oid(_));
pg_check_decl!(binary_upgrade_create_empty_extension(_));
pg_check_decl!(binary_upgrade_set_record_init_privs(_));
pg_check_decl!(binary_upgrade_set_missing_value(_));
pg_check_decl!(binary_upgrade_check_logical_slot_pending_wal(_));
pg_check_decl!(binary_upgrade_add_sub_rel_state(_));
pg_check_decl!(binary_upgrade_replorigin_advance(_));
pg_check_decl!(binary_upgrade_create_conflict_detection_slot(_));

/*
 * #define CHECK_IS_BINARY_UPGRADE									\
 * do {															\
 * 	if (!IsBinaryUpgrade)										\
 * 		ereport(ERROR,											\
 * 				(errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),	\
 * 				 errmsg("function can only be called when server is in binary upgrade mode"))); \
 * } while (0)
 *
 * Used as a statement, "CHECK_IS_BINARY_UPGRADE!();", in a function that
 * has declared its name with pg_func!.
 */
macro_rules! CHECK_IS_BINARY_UPGRADE {
    () => {
        if !IsBinaryUpgrade {
            ereport!(
                ERROR,
                errcode(ERRCODE_CANT_CHANGE_RUNTIME_PARAM),
                errmsg!("function can only be called when server is in binary upgrade mode")
            );
        }
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_pg_tablespace_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_pg_tablespace_oid);
    let tbspoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_pg_tablespace_oid = tbspoid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_pg_type_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_set_next_pg_type_oid);
    let typoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_pg_type_oid = typoid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_array_pg_type_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_array_pg_type_oid);
    let typoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_array_pg_type_oid = typoid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_multirange_pg_type_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_multirange_pg_type_oid);
    let typoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_mrng_pg_type_oid = typoid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_multirange_array_pg_type_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_multirange_array_pg_type_oid);
    let typoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_mrng_array_pg_type_oid = typoid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_heap_pg_class_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_heap_pg_class_oid);
    let reloid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_heap_pg_class_oid = reloid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_heap_relfilenode(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_heap_relfilenode);
    let relfilenumber: RelFileNumber = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_heap_pg_class_relfilenumber = relfilenumber;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_index_pg_class_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_index_pg_class_oid);
    let reloid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_index_pg_class_oid = reloid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_index_relfilenode(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_index_relfilenode);
    let relfilenumber: RelFileNumber = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_index_pg_class_relfilenumber = relfilenumber;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_toast_pg_class_oid(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_toast_pg_class_oid);
    let reloid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_toast_pg_class_oid = reloid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_toast_relfilenode(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_toast_relfilenode);
    let relfilenumber: RelFileNumber = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_toast_pg_class_relfilenumber = relfilenumber;

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Supply the attribute versions, for the next relation to be created, from
 * the old cluster. See SetBinaryUpgradeAttributeVersions().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_attribute_versions(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_set_next_attribute_versions);
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let mut elmlen: int16 = 0;
    let mut elmbyval: bool = false;
    let mut elmalign: c_char = 0;
    let mut elems: *mut Datum = null_mut();
    let mut nelems: c_int = 0;
    let versions: *mut BinaryUpgradeAttributeVersions;

    CHECK_IS_BINARY_UPGRADE!();

    if array_contains_nulls(array) {
        elog!(ERROR, "null attribute version value is not allowed");
    }

    get_typlenbyvalalign(
        LSNOID as Oid,
        &raw mut elmlen,
        &raw mut elmbyval,
        &raw mut elmalign,
    );
    /* elmlen is an int16, promoted to the int parameter */
    deconstruct_array(
        array,
        LSNOID as Oid,
        elmlen as c_int,
        elmbyval,
        elmalign,
        &raw mut elems,
        null_mut(),
        &raw mut nelems,
    );

    /*
     * The array has to outlive this statement, as it is consumed by the next
     * one.  Should that statement fail, the versions stay pending and would
     * be applied to the next relation created instead.  That cannot happen in
     * practice: pg_upgrade restores with pg_restore --exit-on-error, so a
     * failed CREATE ends the restore.
     */
    /*
     * The size is computed in size_t: nelems is converted to size_t for the
     * multiplication, wrapping.
     */
    versions = MemoryContextAlloc(
        TopMemoryContext,
        offset_of!(BinaryUpgradeAttributeVersions, versions)
            .wrapping_add((nelems as usize).wrapping_mul(size_of::<XLogRecPtr>())),
    ) as *mut BinaryUpgradeAttributeVersions;
    (*versions).natts = nelems;
    /* for (int i = 0; i < nelems; i++) */
    let mut i: c_int = 0;
    while i < nelems {
        /* versions->versions[i] = DatumGetLSN(elems[i]); */
        *(&raw mut (*versions).versions)
            .cast::<XLogRecPtr>()
            .offset(i as isize) = DatumGetLSN(*elems.offset(i as isize));
        i += 1;
    }

    if !binary_upgrade_next_attribute_versions.is_null() {
        pfree(binary_upgrade_next_attribute_versions as *mut core::ffi::c_void);
    }
    binary_upgrade_next_attribute_versions = versions;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_pg_enum_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_set_next_pg_enum_oid);
    let enumoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_pg_enum_oid = enumoid;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_next_pg_authid_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_set_next_pg_authid_oid);
    let authoid: Oid = PG_GETARG_OID(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_next_pg_authid_oid = authoid;
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_create_empty_extension(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_create_empty_extension);
    let extName: *mut text;
    let schemaName: *mut text;
    let relocatable: bool;
    let extVersion: *mut text;
    let extConfig: Datum;
    let extCondition: Datum;
    let mut requiredExtensions: *mut List;

    CHECK_IS_BINARY_UPGRADE!();

    /* We must check these things before dereferencing the arguments */
    if PG_ARGISNULL(fcinfo, 0)
        || PG_ARGISNULL(fcinfo, 1)
        || PG_ARGISNULL(fcinfo, 2)
        || PG_ARGISNULL(fcinfo, 3)
    {
        elog!(
            ERROR,
            "null argument to binary_upgrade_create_empty_extension is not allowed"
        );
    }

    extName = PG_GETARG_TEXT_PP(fcinfo, 0);
    schemaName = PG_GETARG_TEXT_PP(fcinfo, 1);
    relocatable = PG_GETARG_BOOL(fcinfo, 2);
    extVersion = PG_GETARG_TEXT_PP(fcinfo, 3);

    if PG_ARGISNULL(fcinfo, 4) {
        extConfig = PointerGetDatum(null_mut::<c_char>());
    } else {
        extConfig = PG_GETARG_DATUM(fcinfo, 4);
    }

    if PG_ARGISNULL(fcinfo, 5) {
        extCondition = PointerGetDatum(null_mut::<c_char>());
    } else {
        extCondition = PG_GETARG_DATUM(fcinfo, 5);
    }

    requiredExtensions = NIL;
    if !PG_ARGISNULL(fcinfo, 6) {
        let textArray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 6);
        let mut textDatums: *mut Datum = null_mut();
        let mut ndatums: c_int = 0;
        let mut i: c_int;

        deconstruct_array_builtin(
            textArray,
            TEXTOID as Oid,
            &raw mut textDatums,
            null_mut(),
            &raw mut ndatums,
        );
        /* for (i = 0; i < ndatums; i++) */
        i = 0;
        while i < ndatums {
            let extName: *mut c_char = TextDatumGetCString(*textDatums.offset(i as isize));
            let extOid: Oid = get_extension_oid(extName, false);

            requiredExtensions = lappend_oid(requiredExtensions, extOid);
            i += 1;
        }
    }

    InsertExtensionTuple(
        text_to_cstring(extName),
        GetUserId(),
        get_namespace_oid(text_to_cstring(schemaName), false),
        relocatable,
        text_to_cstring(extVersion),
        extConfig,
        extCondition,
        requiredExtensions,
    );

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_record_init_privs(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_set_record_init_privs);
    let record_init_privs: bool = PG_GETARG_BOOL(fcinfo, 0);

    CHECK_IS_BINARY_UPGRADE!();
    binary_upgrade_record_init_privs = record_init_privs;

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_set_missing_value(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_set_missing_value);
    let table_id: Oid = PG_GETARG_OID(fcinfo, 0);
    let attname: *mut text = PG_GETARG_TEXT_P(fcinfo, 1);
    let value: *mut text = PG_GETARG_TEXT_P(fcinfo, 2);
    let cattname: *mut c_char = text_to_cstring(attname);
    let cvalue: *mut c_char = text_to_cstring(value);

    CHECK_IS_BINARY_UPGRADE!();
    SetAttrMissing(table_id, cattname, cvalue);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Verify the given slot has already consumed all the WAL changes.
 *
 * Returns true if there are no decodable WAL records after the
 * confirmed_flush_lsn. Otherwise false.
 *
 * This is a special purpose function to ensure that the given slot can be
 * upgraded without data loss.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_check_logical_slot_pending_wal(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_check_logical_slot_pending_wal);
    let slot_name: Name;
    let end_of_wal: XLogRecPtr;
    let scan_cutoff_lsn: XLogRecPtr;
    let last_pending_wal: XLogRecPtr;

    CHECK_IS_BINARY_UPGRADE!();

    /*
     * Binary upgrades only allowed super-user connections so we must have
     * permission to use replication slots.
     */
    Assert!(has_rolreplication(GetUserId()));

    slot_name = PG_GETARG_NAME(fcinfo, 0);
    scan_cutoff_lsn = PG_GETARG_LSN(fcinfo, 1);

    /* Acquire the given slot */
    ReplicationSlotAcquire(NameStr(slot_name), true, true);

    Assert!(SlotIsLogical(MyReplicationSlot));

    /* Slots must be valid as otherwise we won't be able to scan the WAL */
    Assert!((*MyReplicationSlot).data.invalidated == RS_INVAL_NONE);

    end_of_wal = GetFlushRecPtr(null_mut());
    last_pending_wal = LogicalReplicationSlotCheckPendingWal(end_of_wal, scan_cutoff_lsn);

    /* Clean up */
    ReplicationSlotRelease();

    if XLogRecPtrIsValid(last_pending_wal) {
        /* PG_RETURN_LSN(last_pending_wal) */
        LSNGetDatum(last_pending_wal)
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * binary_upgrade_add_sub_rel_state
 *
 * Add the relation with the specified relation state to pg_subscription_rel
 * catalog.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_add_sub_rel_state(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_add_sub_rel_state);
    let subrel: Relation;
    let rel: Relation;
    let subid: Oid;
    let subname: *mut c_char;
    let relid: Oid;
    let relstate: c_char;
    let sublsn: XLogRecPtr;

    CHECK_IS_BINARY_UPGRADE!();

    /* We must check these things before dereferencing the arguments */
    if PG_ARGISNULL(fcinfo, 0) || PG_ARGISNULL(fcinfo, 1) || PG_ARGISNULL(fcinfo, 2) {
        elog!(
            ERROR,
            "null argument to binary_upgrade_add_sub_rel_state is not allowed"
        );
    }

    subname = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    relid = PG_GETARG_OID(fcinfo, 1);
    relstate = PG_GETARG_CHAR(fcinfo, 2);
    /* the int constant is converted to the XLogRecPtr type of the expression */
    sublsn = if PG_ARGISNULL(fcinfo, 3) {
        InvalidXLogRecPtr as XLogRecPtr
    } else {
        PG_GETARG_LSN(fcinfo, 3)
    };

    subrel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);
    subid = get_subscription_oid(subname, false);
    rel = relation_open(relid, AccessShareLock);

    /*
     * Since there are no concurrent ALTER/DROP SUBSCRIPTION commands during
     * the upgrade process, and the apply worker (which builds cache based on
     * the subscription catalog) is not running, the locks can be released
     * immediately.
     */
    AddSubscriptionRelState(subid, relid, relstate, sublsn, false);
    relation_close(rel, AccessShareLock);
    table_close(subrel, RowExclusiveLock);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * binary_upgrade_replorigin_advance
 *
 * Update the remote_lsn for the subscriber's replication origin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_upgrade_replorigin_advance(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_upgrade_replorigin_advance);
    let rel: Relation;
    let subid: Oid;
    let subname: *mut c_char;
    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let node: ReplOriginId;
    let remote_commit: XLogRecPtr;

    CHECK_IS_BINARY_UPGRADE!();

    /*
     * We must ensure a non-NULL subscription name before dereferencing the
     * arguments.
     */
    if PG_ARGISNULL(fcinfo, 0) {
        elog!(
            ERROR,
            "null argument to binary_upgrade_replorigin_advance is not allowed"
        );
    }

    subname = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* the int constant is converted to the XLogRecPtr type of the expression */
    remote_commit = if PG_ARGISNULL(fcinfo, 1) {
        InvalidXLogRecPtr as XLogRecPtr
    } else {
        PG_GETARG_LSN(fcinfo, 1)
    };

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock);
    subid = get_subscription_oid(subname, false);

    ReplicationOriginNameForLogicalRep(
        subid,
        InvalidOid,
        originname.as_mut_ptr(),
        size_of_val(&originname),
    );

    /* Lock to prevent the replication origin from vanishing */
    LockRelationOid(ReplicationOriginRelationId as Oid, RowExclusiveLock);
    node = replorigin_by_name(originname.as_ptr(), false);

    /*
     * The server will be stopped after setting up the objects in the new
     * cluster and the origins will be flushed during the shutdown checkpoint.
     * This will ensure that the latest LSN values for origin will be
     * available after the upgrade.
     */
    replorigin_advance(
        node,
        remote_commit,
        InvalidXLogRecPtr as XLogRecPtr,
        false, /* backward */
        false, /* WAL log */
    );

    UnlockRelationOid(ReplicationOriginRelationId as Oid, RowExclusiveLock);
    table_close(rel, RowExclusiveLock);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * binary_upgrade_create_conflict_detection_slot
 *
 * Create a replication slot to retain information necessary for conflict
 * detection such as dead tuples, commit timestamps, and origins.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn binary_upgrade_create_conflict_detection_slot(
    fcinfo: FunctionCallInfo,
) -> Datum {
    pg_func!(binary_upgrade_create_conflict_detection_slot);
    CHECK_IS_BINARY_UPGRADE!();

    CreateConflictDetectionSlot();

    ReplicationSlotRelease();

    /* PG_RETURN_VOID() */
    0 as Datum
}
