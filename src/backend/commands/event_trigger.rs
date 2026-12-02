/*-------------------------------------------------------------------------
 *
 * event_trigger.rs
 *	  PostgreSQL EVENT TRIGGER support code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/event_trigger.rs
 *
 * Ported from event_trigger.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(CreateEventTrigger(_));
pg_check_decl!(AlterEventTrigger(_));
pg_check_decl!(AlterEventTriggerOwner(_, _));
pg_check_decl!(AlterEventTriggerOwner_oid(_, _));
pg_check_decl!(get_event_trigger_oid(_, _));
pg_check_decl!(EventTriggerDDLCommandStart(_));
pg_check_decl!(EventTriggerDDLCommandEnd(_));
pg_check_decl!(EventTriggerSQLDrop(_));
pg_check_decl!(EventTriggerOnLogin());
pg_check_decl!(EventTriggerTableRewrite(_, _, _));
pg_check_decl!(EventTriggerSupportsObjectType(_));
pg_check_decl!(EventTriggerSupportsObject(_));
pg_check_decl!(EventTriggerBeginCompleteQuery());
pg_check_decl!(EventTriggerEndCompleteQuery());
pg_check_decl!(trackDroppedObjectsNeeded());
pg_check_decl!(EventTriggerSQLDropAddObject(_, _, _));
pg_check_decl!(pg_event_trigger_dropped_objects(_));
pg_check_decl!(pg_event_trigger_table_rewrite_oid(_));
pg_check_decl!(pg_event_trigger_table_rewrite_reason(_));
pg_check_decl!(EventTriggerInhibitCommandCollection());
pg_check_decl!(EventTriggerUndoInhibitCommandCollection());
pg_check_decl!(EventTriggerCollectSimpleCommand(_, _, _));
pg_check_decl!(EventTriggerAlterTableStart(_));
pg_check_decl!(EventTriggerAlterTableRelid(_));
pg_check_decl!(EventTriggerCollectAlterTableSubcmd(_, _));
pg_check_decl!(EventTriggerAlterTableEnd());
pg_check_decl!(EventTriggerCollectGrant(_));
pg_check_decl!(EventTriggerCollectAlterOpFam(_, _, _, _));
pg_check_decl!(EventTriggerCollectCreateOpClass(_, _, _, _));
pg_check_decl!(EventTriggerCollectAlterTSConfig(_, _, _, _));
pg_check_decl!(EventTriggerCollectAlterDefPrivs(_));
pg_check_decl!(pg_event_trigger_ddl_commands(_));

#[repr(C)]
struct EventTriggerQueryState {
    /* memory context for this state's objects */
    cxt: MemoryContext,

    /* sql_drop */
    SQLDropList: slist_head,
    in_sql_drop: bool,

    /* table_rewrite */
    table_rewrite_oid: Oid,      /* InvalidOid, or set for table_rewrite
                                  * event */
    table_rewrite_reason: c_int, /* AT_REWRITE reason */

    /* Support for command collection */
    commandCollectionInhibited: bool,
    currentCommand: *mut CollectedCommand,
    commandList: *mut List, /* list of CollectedCommand; see
                             * deparse_utility.h */
    previous: *mut EventTriggerQueryState,
}

/*
 * sizeof and offsetof from a C program with these structs, compiled against
 * the oracle's headers (arm64; every LP64 target gives the same).
 */
const _: () = assert!(size_of::<EventTriggerQueryState>() == 56);
const _: () = assert!(offset_of!(EventTriggerQueryState, cxt) == 0);
const _: () = assert!(offset_of!(EventTriggerQueryState, SQLDropList) == 8);
const _: () = assert!(offset_of!(EventTriggerQueryState, in_sql_drop) == 16);
const _: () = assert!(offset_of!(EventTriggerQueryState, table_rewrite_oid) == 20);
const _: () = assert!(offset_of!(EventTriggerQueryState, table_rewrite_reason) == 24);
const _: () = assert!(offset_of!(EventTriggerQueryState, commandCollectionInhibited) == 28);
const _: () = assert!(offset_of!(EventTriggerQueryState, currentCommand) == 32);
const _: () = assert!(offset_of!(EventTriggerQueryState, commandList) == 40);
const _: () = assert!(offset_of!(EventTriggerQueryState, previous) == 48);

static mut currentEventTriggerState: *mut EventTriggerQueryState = null_mut();

/* GUC parameter */
#[unsafe(no_mangle)]
pub static mut event_triggers: bool = true;

/* Support for dropped objects */
#[repr(C)]
struct SQLDropObject {
    address: ObjectAddress,
    schemaname: *const c_char,
    objname: *const c_char,
    objidentity: *const c_char,
    objecttype: *const c_char,
    addrnames: *mut List,
    addrargs: *mut List,
    original: bool,
    normal: bool,
    istemp: bool,
    next: slist_node,
}

const _: () = assert!(size_of::<SQLDropObject>() == 80);
const _: () = assert!(offset_of!(SQLDropObject, address) == 0);
const _: () = assert!(offset_of!(SQLDropObject, schemaname) == 16);
const _: () = assert!(offset_of!(SQLDropObject, objname) == 24);
const _: () = assert!(offset_of!(SQLDropObject, objidentity) == 32);
const _: () = assert!(offset_of!(SQLDropObject, objecttype) == 40);
const _: () = assert!(offset_of!(SQLDropObject, addrnames) == 48);
const _: () = assert!(offset_of!(SQLDropObject, addrargs) == 56);
const _: () = assert!(offset_of!(SQLDropObject, original) == 64);
const _: () = assert!(offset_of!(SQLDropObject, normal) == 65);
const _: () = assert!(offset_of!(SQLDropObject, istemp) == 66);
const _: () = assert!(offset_of!(SQLDropObject, next) == 72);

/*
 * Create an event trigger.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateEventTrigger(stmt: *mut CreateEventTrigStmt) -> Oid {
    pg_func!(CreateEventTrigger);
    let tuple: HeapTuple;
    let funcoid: Oid;
    let funcrettype: Oid;
    let evtowner: Oid = GetUserId();
    let mut lc: *mut ListCell;
    let mut tags: *mut List = null_mut();

    /*
     * It would be nice to allow database owners or even regular users to do
     * this, but there are obvious privilege escalation risks which would have
     * to somehow be plugged first.
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to create event trigger \"%s\"",
                (*stmt).trigname
            ),
            errhint!("Must be superuser to create an event trigger.")
        );
    }

    /* Validate event name. */
    if strcmp((*stmt).eventname, c"ddl_command_start".as_ptr()) != 0
        && strcmp((*stmt).eventname, c"ddl_command_end".as_ptr()) != 0
        && strcmp((*stmt).eventname, c"sql_drop".as_ptr()) != 0
        && strcmp((*stmt).eventname, c"login".as_ptr()) != 0
        && strcmp((*stmt).eventname, c"table_rewrite".as_ptr()) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("unrecognized event name \"%s\"", (*stmt).eventname)
        );
    }

    /* Validate filter conditions. */
    foreach!(lc, (*stmt).whenclause, {
        let def: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*def).defname, c"tag".as_ptr()) == 0 {
            if !tags.is_null() {
                error_duplicate_filter_variable((*def).defname);
            }
            tags = (*def).arg as *mut List;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("unrecognized filter variable \"%s\"", (*def).defname)
            );
        }
    });

    /* Validate tag list, if any. */
    if (strcmp((*stmt).eventname, c"ddl_command_start".as_ptr()) == 0
        || strcmp((*stmt).eventname, c"ddl_command_end".as_ptr()) == 0
        || strcmp((*stmt).eventname, c"sql_drop".as_ptr()) == 0)
        && !tags.is_null()
    {
        validate_ddl_tags(c"tag".as_ptr(), tags);
    } else if strcmp((*stmt).eventname, c"table_rewrite".as_ptr()) == 0 && !tags.is_null() {
        validate_table_rewrite_tags(c"tag".as_ptr(), tags);
    } else if strcmp((*stmt).eventname, c"login".as_ptr()) == 0 && !tags.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("tag filtering is not supported for login event triggers")
        );
    }

    /*
     * Give user a nice error message if an event trigger of the same name
     * already exists.
     */
    tuple = SearchSysCache1(EVENTTRIGGERNAME, CStringGetDatum((*stmt).trigname));
    if HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("event trigger \"%s\" already exists", (*stmt).trigname)
        );
    }

    /* Find and validate the trigger function. */
    funcoid = LookupFuncName((*stmt).funcname, 0, null_mut(), false);
    funcrettype = get_func_rettype(funcoid);
    if funcrettype != EVENT_TRIGGEROID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "function %s must return type %s",
                NameListToString((*stmt).funcname),
                c"event_trigger".as_ptr()
            )
        );
    }

    /* Insert catalog entries. */
    insert_event_trigger_tuple((*stmt).trigname, (*stmt).eventname, evtowner, funcoid, tags)
}

/*
 * Validate DDL command tags.
 */
unsafe fn validate_ddl_tags(filtervar: *const c_char, taglist: *mut List) {
    pg_func!(validate_ddl_tags);
    let mut lc: *mut ListCell;

    foreach!(lc, taglist, {
        let tagstr: *const c_char = strVal(*lfirst(lc));
        let commandTag: CommandTag = GetCommandTagEnum(tagstr);

        if commandTag == CMDTAG_UNKNOWN {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "filter value \"%s\" not recognized for filter variable \"%s\"",
                    tagstr,
                    filtervar
                )
            );
        }
        if !command_tag_event_trigger_ok(commandTag) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /* translator: %s represents an SQL statement name */
                errmsg!("event triggers are not supported for %s", tagstr)
            );
        }
    });
}

/*
 * Validate DDL command tags for event table_rewrite.
 */
#[allow(unused_variables)] /* filtervar is unused in the C too */
unsafe fn validate_table_rewrite_tags(filtervar: *const c_char, taglist: *mut List) {
    pg_func!(validate_table_rewrite_tags);
    let mut lc: *mut ListCell;

    foreach!(lc, taglist, {
        let tagstr: *const c_char = strVal(*lfirst(lc));
        let commandTag: CommandTag = GetCommandTagEnum(tagstr);

        if !command_tag_table_rewrite_ok(commandTag) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /* translator: %s represents an SQL statement name */
                errmsg!("event triggers are not supported for %s", tagstr)
            );
        }
    });
}

/*
 * Complain about a duplicate filter variable.
 */
unsafe fn error_duplicate_filter_variable(defname: *const c_char) {
    pg_func!(error_duplicate_filter_variable);
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("filter variable \"%s\" specified more than once", defname)
    );
}

/*
 * Insert the new pg_event_trigger row and record dependencies.
 */
unsafe fn insert_event_trigger_tuple(
    trigname: *const c_char,
    eventname: *const c_char,
    evtOwner: Oid,
    funcoid: Oid,
    taglist: *mut List,
) -> Oid {
    let tgrel: Relation;
    let trigoid: Oid;
    let tuple: HeapTuple;
    let mut values: [Datum; Natts_pg_event_trigger as usize] = [0; Natts_pg_event_trigger as usize]; /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_event_trigger as usize] =
        [false; Natts_pg_event_trigger as usize]; /* uninitialized in the C */
    let mut evtnamedata = MaybeUninit::<NameData>::uninit();
    let mut evteventdata = MaybeUninit::<NameData>::uninit();
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* Open pg_event_trigger. */
    tgrel = table_open(EventTriggerRelationId as Oid, RowExclusiveLock);

    /* Build the new pg_trigger tuple. */
    trigoid = GetNewOidWithIndex(
        tgrel,
        EventTriggerOidIndexId as Oid,
        Anum_pg_event_trigger_oid as AttrNumber,
    );
    values[(Anum_pg_event_trigger_oid - 1) as usize] = ObjectIdGetDatum(trigoid);
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );
    namestrcpy(evtnamedata.as_mut_ptr(), trigname);
    values[(Anum_pg_event_trigger_evtname - 1) as usize] = NameGetDatum(evtnamedata.as_ptr());
    namestrcpy(evteventdata.as_mut_ptr(), eventname);
    values[(Anum_pg_event_trigger_evtevent - 1) as usize] = NameGetDatum(evteventdata.as_ptr());
    values[(Anum_pg_event_trigger_evtowner - 1) as usize] = ObjectIdGetDatum(evtOwner);
    values[(Anum_pg_event_trigger_evtfoid - 1) as usize] = ObjectIdGetDatum(funcoid);
    values[(Anum_pg_event_trigger_evtenabled - 1) as usize] =
        CharGetDatum(TRIGGER_FIRES_ON_ORIGIN as c_char);
    if taglist == NIL {
        nulls[(Anum_pg_event_trigger_evttags - 1) as usize] = true;
    } else {
        values[(Anum_pg_event_trigger_evttags - 1) as usize] = filter_list_to_array(taglist);
    }

    /* Insert heap tuple. */
    tuple = heap_form_tuple((*tgrel).rd_att, values.as_ptr(), nulls.as_ptr());
    CatalogTupleInsert(tgrel, tuple);
    heap_freetuple(tuple);

    /*
     * Login event triggers have an additional flag in pg_database to enable
     * faster lookups in hot codepaths. Set the flag unless already True.
     */
    if strcmp(eventname, c"login".as_ptr()) == 0 {
        SetDatabaseHasLoginEventTriggers();
    }

    /* Depend on owner. */
    recordDependencyOnOwner(EventTriggerRelationId as Oid, trigoid, evtOwner);

    /* Depend on event trigger function. */
    myself.classId = EventTriggerRelationId as Oid;
    myself.objectId = trigoid;
    myself.objectSubId = 0;
    referenced.classId = ProcedureRelationId as Oid;
    referenced.objectId = funcoid;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* Depend on extension, if any. */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new event trigger */
    InvokeObjectPostCreateHook(EventTriggerRelationId as Oid, trigoid, 0);

    /* Close pg_event_trigger. */
    table_close(tgrel, RowExclusiveLock);

    trigoid
}

/*
 * In the parser, a clause like WHEN tag IN ('cmd1', 'cmd2') is represented
 * by a DefElem whose value is a List of String nodes; in the catalog, we
 * store the list of strings as a text array.  This function transforms the
 * former representation into the latter one.
 *
 * For cleanliness, we store command tags in the catalog as text.  It's
 * possible (although not currently anticipated) that we might have
 * a case-sensitive filter variable in the future, in which case this would
 * need some further adjustment.
 */
unsafe fn filter_list_to_array(filterlist: *mut List) -> Datum {
    let mut lc: *mut ListCell;
    let data: *mut Datum;
    let mut i: c_int = 0;
    let l: c_int = list_length(filterlist);

    /* palloc_array(Datum, l): the int count converted to Size */
    data = palloc_array::<Datum>(l as Size);

    foreach!(lc, filterlist, {
        let value: *const c_char = strVal(*lfirst(lc));
        let result: *mut c_char;
        let mut p: *mut c_char;

        result = pstrdup(value);
        p = result;
        while *p != 0 {
            *p = pg_ascii_toupper(*p as c_uchar) as c_char;
            p = p.add(1);
        }
        /* data[i++]: i counts the list's cells, fewer than l */
        *data.offset(i as isize) = PointerGetDatum(cstring_to_text(result));
        i += 1;
        pfree(result.cast());
    });

    PointerGetDatum(construct_array_builtin(data, l, TEXTOID as Oid))
}

/*
 * Set pg_database.dathasloginevt flag for current database indicating that
 * current database has on login event triggers.
 */
unsafe fn SetDatabaseHasLoginEventTriggers() {
    pg_func!(SetDatabaseHasLoginEventTriggers);
    /* Set dathasloginevt flag in pg_database */
    let db: Form_pg_database;
    let pg_db: Relation = table_open(DatabaseRelationId as Oid, RowExclusiveLock);
    let mut otid: ItemPointerData;
    let tuple: HeapTuple;

    /*
     * Use shared lock to prevent a conflict with EventTriggerOnLogin() trying
     * to reset pg_database.dathasloginevt flag.  Note, this lock doesn't
     * effectively blocks database or other objection.  It's just custom lock
     * tag used to prevent multiple backends changing
     * pg_database.dathasloginevt flag.
     */
    LockSharedObject(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        0,
        AccessExclusiveLock,
    );

    tuple = SearchSysCacheLockedCopy1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for database %u", MyDatabaseId);
    }
    otid = (*tuple).t_self;
    db = GETSTRUCT(tuple) as Form_pg_database;
    if !(*db).dathasloginevt {
        (*db).dathasloginevt = true;
        CatalogTupleUpdate(pg_db, &raw mut otid, tuple);
        CommandCounterIncrement();
    }
    UnlockTuple(pg_db, &raw mut otid, InplaceUpdateTupleLock);
    table_close(pg_db, RowExclusiveLock);
    heap_freetuple(tuple);
}

/*
 * ALTER EVENT TRIGGER foo ENABLE|DISABLE|ENABLE ALWAYS|REPLICA
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterEventTrigger(stmt: *mut AlterEventTrigStmt) -> Oid {
    pg_func!(AlterEventTrigger);
    let tgrel: Relation;
    let tup: HeapTuple;
    let trigoid: Oid;
    let evtForm: Form_pg_event_trigger;
    let tgenabled: c_char = (*stmt).tgenabled;

    tgrel = table_open(EventTriggerRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(EVENTTRIGGERNAME, CStringGetDatum((*stmt).trigname));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("event trigger \"%s\" does not exist", (*stmt).trigname)
        );
    }

    evtForm = GETSTRUCT(tup) as Form_pg_event_trigger;
    trigoid = (*evtForm).oid;

    if !object_ownercheck(EventTriggerRelationId as Oid, trigoid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_EVENT_TRIGGER, (*stmt).trigname);
    }

    /* tuple is a copy, so we can modify it below */
    (*evtForm).evtenabled = tgenabled;

    CatalogTupleUpdate(tgrel, &raw mut (*tup).t_self, tup);

    /*
     * Login event triggers have an additional flag in pg_database to enable
     * faster lookups in hot codepaths. Set the flag unless already True.
     */
    if namestrcmp(&raw mut (*evtForm).evtevent, c"login".as_ptr()) == 0
        && tgenabled as c_int != TRIGGER_DISABLED as c_int
    {
        SetDatabaseHasLoginEventTriggers();
    }

    InvokeObjectPostAlterHook(EventTriggerRelationId as Oid, trigoid, 0);

    /* clean up */
    heap_freetuple(tup);
    table_close(tgrel, RowExclusiveLock);

    trigoid
}

/*
 * Change event trigger's owner -- by name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterEventTriggerOwner(
    name: *const c_char,
    newOwnerId: Oid,
) -> ObjectAddress {
    pg_func!(AlterEventTriggerOwner);
    let evtOid: Oid;
    let tup: HeapTuple;
    let evtForm: Form_pg_event_trigger;
    let rel: Relation;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();

    rel = table_open(EventTriggerRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(EVENTTRIGGERNAME, CStringGetDatum(name));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("event trigger \"%s\" does not exist", name)
        );
    }

    evtForm = GETSTRUCT(tup) as Form_pg_event_trigger;
    evtOid = (*evtForm).oid;

    AlterEventTriggerOwner_internal(rel, tup, newOwnerId);

    ObjectAddressSet(address.as_mut_ptr(), EventTriggerRelationId as Oid, evtOid);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);

    address.assume_init()
}

/*
 * Change event trigger owner, by OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterEventTriggerOwner_oid(trigOid: Oid, newOwnerId: Oid) {
    pg_func!(AlterEventTriggerOwner_oid);
    let tup: HeapTuple;
    let rel: Relation;

    rel = table_open(EventTriggerRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(EVENTTRIGGEROID, ObjectIdGetDatum(trigOid));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("event trigger with OID %u does not exist", trigOid)
        );
    }

    AlterEventTriggerOwner_internal(rel, tup, newOwnerId);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Internal workhorse for changing an event trigger's owner
 */
unsafe fn AlterEventTriggerOwner_internal(rel: Relation, tup: HeapTuple, newOwnerId: Oid) {
    pg_func!(AlterEventTriggerOwner_internal);
    let form: Form_pg_event_trigger;

    form = GETSTRUCT(tup) as Form_pg_event_trigger;

    if (*form).evtowner == newOwnerId {
        return;
    }

    if !object_ownercheck(EventTriggerRelationId as Oid, (*form).oid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_EVENT_TRIGGER,
            NameStr(&raw const (*form).evtname),
        );
    }

    /* New owner must be a superuser */
    if !superuser_arg(newOwnerId) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to change owner of event trigger \"%s\"",
                NameStr(&raw const (*form).evtname)
            ),
            errhint!("The owner of an event trigger must be a superuser.")
        );
    }

    (*form).evtowner = newOwnerId;
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    /* Update owner dependency reference */
    changeDependencyOnOwner(EventTriggerRelationId as Oid, (*form).oid, newOwnerId);

    InvokeObjectPostAlterHook(EventTriggerRelationId as Oid, (*form).oid, 0);
}

/*
 * get_event_trigger_oid - Look up an event trigger by name to find its OID.
 *
 * If missing_ok is false, throw an error if trigger not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_event_trigger_oid(trigname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_event_trigger_oid);
    let oid: Oid;

    oid = GetSysCacheOid1(
        EVENTTRIGGERNAME,
        Anum_pg_event_trigger_oid as AttrNumber,
        CStringGetDatum(trigname),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("event trigger \"%s\" does not exist", trigname)
        );
    }
    oid
}

/*
 * Return true when we want to fire given Event Trigger and false otherwise,
 * filtering on the session replication role and the event trigger registered
 * tags matching.
 */
unsafe fn filter_event_trigger(tag: CommandTag, item: *mut EventTriggerCacheItem) -> bool {
    /*
     * Filter by session replication role, knowing that we never see disabled
     * items down here.
     */
    if SessionReplicationRole == SESSION_REPLICATION_ROLE_REPLICA {
        if (*item).enabled as c_int == TRIGGER_FIRES_ON_ORIGIN as c_int {
            return false;
        }
    } else {
        if (*item).enabled as c_int == TRIGGER_FIRES_ON_REPLICA as c_int {
            return false;
        }
    }

    /* Filter by tags, if any were specified. */
    if !bms_is_empty((*item).tagset) && !bms_is_member(tag as c_int, (*item).tagset) {
        return false;
    }

    /* if we reach that point, we're not filtering out this item */
    true
}

unsafe fn EventTriggerGetTag(parsetree: *mut Node, event: EventTriggerEvent) -> CommandTag {
    if event == EVT_Login {
        CMDTAG_LOGIN
    } else {
        CreateCommandTag(parsetree)
    }
}

/*
 * Setup for running triggers for the given event.  Return value is an OID list
 * of functions to run; if there are any, trigdata is filled with an
 * appropriate EventTriggerData for them to receive.
 */
unsafe fn EventTriggerCommonSetup(
    parsetree: *mut Node,
    event: EventTriggerEvent,
    eventstr: *const c_char,
    trigdata: *mut EventTriggerData,
    unfiltered: bool,
) -> *mut List {
    pg_func!(EventTriggerCommonSetup);
    let tag: CommandTag;
    let cachelist: *mut List;
    let mut lc: *mut ListCell;
    let mut runlist: *mut List = NIL;

    /*
     * We want the list of command tags for which this procedure is actually
     * invoked to match up exactly with the list that CREATE EVENT TRIGGER
     * accepts.  This debugging cross-check will throw an error if this
     * function is invoked for a command tag that CREATE EVENT TRIGGER won't
     * accept.  (Unfortunately, there doesn't seem to be any simple, automated
     * way to verify that CREATE EVENT TRIGGER doesn't accept extra stuff that
     * never reaches this control point.)
     *
     * If this cross-check fails for you, you probably need to either adjust
     * standard_ProcessUtility() not to invoke event triggers for the command
     * type in question, or you need to adjust event_trigger_ok to accept the
     * relevant command tag.
     */
    if ASSERT_CHECKING {
        let dbgtag: CommandTag;

        dbgtag = EventTriggerGetTag(parsetree, event);

        if event == EVT_DDLCommandStart
            || event == EVT_DDLCommandEnd
            || event == EVT_SQLDrop
            || event == EVT_Login
        {
            if !command_tag_event_trigger_ok(dbgtag) {
                elog!(
                    ERROR,
                    "unexpected command tag \"%s\"",
                    GetCommandTagName(dbgtag)
                );
            }
        } else if event == EVT_TableRewrite {
            if !command_tag_table_rewrite_ok(dbgtag) {
                elog!(
                    ERROR,
                    "unexpected command tag \"%s\"",
                    GetCommandTagName(dbgtag)
                );
            }
        }
    }

    /* Use cache to find triggers for this event; fast exit if none. */
    cachelist = EventCacheLookup(event);
    if cachelist == NIL {
        return NIL;
    }

    /* Get the command tag. */
    tag = EventTriggerGetTag(parsetree, event);

    /*
     * Filter list of event triggers by command tag, and copy them into our
     * memory context.  Once we start running the command triggers, or indeed
     * once we do anything at all that touches the catalogs, an invalidation
     * might leave cachelist pointing at garbage, so we must do this before we
     * can do much else.
     */
    foreach!(lc, cachelist, {
        let item: *mut EventTriggerCacheItem = *lfirst(lc) as *mut EventTriggerCacheItem;

        if unfiltered || filter_event_trigger(tag, item) {
            /* We must plan to fire this trigger. */
            runlist = lappend_oid(runlist, (*item).fnoid);
        }
    });

    /* Don't spend any more time on this if no functions to run */
    if runlist == NIL {
        return NIL;
    }

    (*trigdata).type_ = T_EventTriggerData;
    (*trigdata).event = eventstr;
    (*trigdata).parsetree = parsetree;
    (*trigdata).tag = tag;

    runlist
}

/*
 * Fire ddl_command_start triggers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerDDLCommandStart(parsetree: *mut Node) {
    let runlist: *mut List;
    let mut trigdata = MaybeUninit::<EventTriggerData>::uninit();

    /*
     * Event Triggers are completely disabled in standalone mode.  There are
     * (at least) two reasons for this:
     *
     * 1. A sufficiently broken event trigger might not only render the
     * database unusable, but prevent disabling itself to fix the situation.
     * In this scenario, restarting in standalone mode provides an escape
     * hatch.
     *
     * 2. BuildEventTriggerCache relies on systable_beginscan_ordered, and
     * therefore will malfunction if pg_event_trigger's indexes are damaged.
     * To allow recovery from a damaged index, we need some operating mode
     * wherein event triggers are disabled.  (Or we could implement
     * heapscan-and-sort logic for that case, but having disaster recovery
     * scenarios depend on code that's otherwise untested isn't appetizing.)
     *
     * Additionally, event triggers can be disabled with a superuser-only GUC
     * to make fixing database easier as per 1 above.
     */
    if !IsUnderPostmaster || !event_triggers {
        return;
    }

    runlist = EventTriggerCommonSetup(
        parsetree,
        EVT_DDLCommandStart,
        c"ddl_command_start".as_ptr(),
        trigdata.as_mut_ptr(),
        false,
    );
    if runlist == NIL {
        return;
    }

    /* Run the triggers. */
    EventTriggerInvoke(runlist, trigdata.as_mut_ptr());

    /* Cleanup. */
    list_free(runlist);

    /*
     * Make sure anything the event triggers did will be visible to the main
     * command.
     */
    CommandCounterIncrement();
}

/*
 * Fire ddl_command_end triggers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerDDLCommandEnd(parsetree: *mut Node) {
    let runlist: *mut List;
    let mut trigdata = MaybeUninit::<EventTriggerData>::uninit();

    /*
     * See EventTriggerDDLCommandStart for a discussion about why event
     * triggers are disabled in single user mode or via GUC.
     */
    if !IsUnderPostmaster || !event_triggers {
        return;
    }

    /*
     * Also do nothing if our state isn't set up, which it won't be if there
     * weren't any relevant event triggers at the start of the current DDL
     * command.  This test might therefore seem optional, but it's important
     * because EventTriggerCommonSetup might find triggers that didn't exist
     * at the time the command started.  Although this function itself
     * wouldn't crash, the event trigger functions would presumably call
     * pg_event_trigger_ddl_commands which would fail.  Better to do nothing
     * until the next command.
     */
    if currentEventTriggerState.is_null() {
        return;
    }

    runlist = EventTriggerCommonSetup(
        parsetree,
        EVT_DDLCommandEnd,
        c"ddl_command_end".as_ptr(),
        trigdata.as_mut_ptr(),
        false,
    );
    if runlist == NIL {
        return;
    }

    /*
     * Make sure anything the main command did will be visible to the event
     * triggers.
     */
    CommandCounterIncrement();

    /* Run the triggers. */
    EventTriggerInvoke(runlist, trigdata.as_mut_ptr());

    /* Cleanup. */
    list_free(runlist);
}

/*
 * Fire sql_drop triggers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerSQLDrop(parsetree: *mut Node) {
    let runlist: *mut List;
    let mut trigdata = MaybeUninit::<EventTriggerData>::uninit();

    /*
     * See EventTriggerDDLCommandStart for a discussion about why event
     * triggers are disabled in single user mode or via a GUC.
     */
    if !IsUnderPostmaster || !event_triggers {
        return;
    }

    /*
     * Use current state to determine whether this event fires at all.  If
     * there are no triggers for the sql_drop event, then we don't have
     * anything to do here.  Note that dropped object collection is disabled
     * if this is the case, so even if we were to try to run, the list would
     * be empty.
     */
    if currentEventTriggerState.is_null()
        || slist_is_empty(&raw const (*currentEventTriggerState).SQLDropList)
    {
        return;
    }

    runlist = EventTriggerCommonSetup(
        parsetree,
        EVT_SQLDrop,
        c"sql_drop".as_ptr(),
        trigdata.as_mut_ptr(),
        false,
    );

    /*
     * Nothing to do if run list is empty.  Note this typically can't happen,
     * because if there are no sql_drop events, then objects-to-drop wouldn't
     * have been collected in the first place and we would have quit above.
     * But it could occur if event triggers were dropped partway through.
     */
    if runlist == NIL {
        return;
    }

    /*
     * Make sure anything the main command did will be visible to the event
     * triggers.
     */
    CommandCounterIncrement();

    /*
     * Make sure pg_event_trigger_dropped_objects only works when running
     * these triggers.  Use PG_TRY to ensure in_sql_drop is reset even when
     * one trigger fails.  (This is perhaps not necessary, as the currentState
     * variable will be removed shortly by our caller, but it seems better to
     * play safe.)
     */
    (*currentEventTriggerState).in_sql_drop = true;

    /*
     * Run the triggers.  The body writes no local of this function and no
     * static; it takes trigdata's address as a raw pointer, not through
     * MaybeUninit::as_mut_ptr(), so that no &mut reaches a method in it.
     */
    let mut pg_try = PG_TRY(|| {
        EventTriggerInvoke(runlist, (&raw mut trigdata).cast::<EventTriggerData>());
    });
    PG_FINALLY(&mut pg_try);
    {
        (*currentEventTriggerState).in_sql_drop = false;
    }
    PG_END_TRY(pg_try);

    /* Cleanup. */
    list_free(runlist);
}

/*
 * Fire login event triggers if any are present.  The dathasloginevt
 * pg_database flag is left unchanged when an event trigger is dropped to avoid
 * complicating the codepath in the case of multiple event triggers.  This
 * function will instead unset the flag if no trigger is defined.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerOnLogin() {
    pg_func!(EventTriggerOnLogin);
    let mut runlist: *mut List;
    let mut trigdata = MaybeUninit::<EventTriggerData>::uninit();

    /*
     * See EventTriggerDDLCommandStart for a discussion about why event
     * triggers are disabled in single user mode or via a GUC.  We also need a
     * database connection (some background workers don't have it).
     */
    if !IsUnderPostmaster
        || !event_triggers
        || !OidIsValid(MyDatabaseId)
        || !MyDatabaseHasLoginEventTriggers
    {
        return;
    }

    StartTransactionCommand();
    runlist = EventTriggerCommonSetup(
        null_mut(),
        EVT_Login,
        c"login".as_ptr(),
        trigdata.as_mut_ptr(),
        false,
    );

    if runlist != NIL {
        /*
         * Event trigger execution may require an active snapshot.
         */
        PushActiveSnapshot(GetTransactionSnapshot());

        /* Run the triggers. */
        EventTriggerInvoke(runlist, trigdata.as_mut_ptr());

        /* Cleanup. */
        list_free(runlist);

        PopActiveSnapshot();
    }
    /*
     * There is no active login event trigger, but our
     * pg_database.dathasloginevt is set. Try to unset this flag.  We use the
     * lock to prevent concurrent SetDatabaseHasLoginEventTriggers(), but we
     * don't want to hang the connection waiting on the lock.  Thus, we are
     * just trying to acquire the lock conditionally.
     *
     * Skip this on a hot standby: the conditional AccessExclusiveLock on the
     * database object would fail with "cannot acquire lock mode ... while
     * recovery is in progress", which the caller would surface as a FATAL
     * connection error.  On a standby, we cannot (and must not) clear the
     * pg_database flag ourselves; it will be cleared via WAL replay once the
     * primary's next login event trigger run clears it on the primary.
     */
    else if !RecoveryInProgress()
        && ConditionalLockSharedObject(
            DatabaseRelationId as Oid,
            MyDatabaseId,
            0,
            AccessExclusiveLock,
        )
    {
        /*
         * The lock is held.  Now we need to recheck that login event triggers
         * list is still empty.  Once the list is empty, we know that even if
         * there is a backend which concurrently inserts/enables a login event
         * trigger, it will update pg_database.dathasloginevt *afterwards*.
         */
        runlist = EventTriggerCommonSetup(
            null_mut(),
            EVT_Login,
            c"login".as_ptr(),
            trigdata.as_mut_ptr(),
            true,
        );

        if runlist == NIL {
            let pg_db: Relation = table_open(DatabaseRelationId as Oid, RowExclusiveLock);
            let mut tuple: HeapTuple = null_mut(); /* uninitialized in the C */
            let mut state: *mut c_void = null_mut(); /* uninitialized in the C */
            let db: Form_pg_database;
            let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();

            /* Fetch a copy of the tuple to scribble on */
            ScanKeyInit(
                key.as_mut_ptr().cast::<ScanKeyData>(),
                Anum_pg_database_oid as AttrNumber,
                BTEqualStrategyNumber as StrategyNumber,
                F_OIDEQ as RegProcedure,
                ObjectIdGetDatum(MyDatabaseId),
            );

            systable_inplace_update_begin(
                pg_db,
                DatabaseOidIndexId as Oid,
                true,
                null_mut(),
                1,
                key.as_ptr().cast::<ScanKeyData>(),
                &raw mut tuple,
                &raw mut state,
            );

            if !HeapTupleIsValid(tuple) {
                elog!(ERROR, "could not find tuple for database %u", MyDatabaseId);
            }

            db = GETSTRUCT(tuple) as Form_pg_database;
            if (*db).dathasloginevt {
                (*db).dathasloginevt = false;

                /*
                 * Do an "in place" update of the pg_database tuple.  Doing
                 * this instead of regular updates serves two purposes. First,
                 * that avoids possible waiting on the row-level lock. Second,
                 * that avoids dealing with TOAST.
                 */
                systable_inplace_update_finish(state, tuple);
            } else {
                systable_inplace_update_cancel(state);
            }
            table_close(pg_db, RowExclusiveLock);
            heap_freetuple(tuple);
        } else {
            list_free(runlist);
        }
    }
    CommitTransactionCommand();
}

/*
 * Fire table_rewrite triggers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerTableRewrite(
    parsetree: *mut Node,
    tableOid: Oid,
    reason: c_int,
) {
    let runlist: *mut List;
    let mut trigdata = MaybeUninit::<EventTriggerData>::uninit();

    /*
     * See EventTriggerDDLCommandStart for a discussion about why event
     * triggers are disabled in single user mode or via a GUC.
     */
    if !IsUnderPostmaster || !event_triggers {
        return;
    }

    /*
     * Also do nothing if our state isn't set up, which it won't be if there
     * weren't any relevant event triggers at the start of the current DDL
     * command.  This test might therefore seem optional, but it's
     * *necessary*, because EventTriggerCommonSetup might find triggers that
     * didn't exist at the time the command started.
     */
    if currentEventTriggerState.is_null() {
        return;
    }

    runlist = EventTriggerCommonSetup(
        parsetree,
        EVT_TableRewrite,
        c"table_rewrite".as_ptr(),
        trigdata.as_mut_ptr(),
        false,
    );
    if runlist == NIL {
        return;
    }

    /*
     * Make sure pg_event_trigger_table_rewrite_oid only works when running
     * these triggers. Use PG_TRY to ensure table_rewrite_oid is reset even
     * when one trigger fails. (This is perhaps not necessary, as the
     * currentState variable will be removed shortly by our caller, but it
     * seems better to play safe.)
     */
    (*currentEventTriggerState).table_rewrite_oid = tableOid;
    (*currentEventTriggerState).table_rewrite_reason = reason;

    /*
     * Run the triggers.  The body writes no local of this function and no
     * static; it takes trigdata's address as a raw pointer, not through
     * MaybeUninit::as_mut_ptr(), so that no &mut reaches a method in it.
     */
    let mut pg_try = PG_TRY(|| {
        EventTriggerInvoke(runlist, (&raw mut trigdata).cast::<EventTriggerData>());
    });
    PG_FINALLY(&mut pg_try);
    {
        (*currentEventTriggerState).table_rewrite_oid = InvalidOid;
        (*currentEventTriggerState).table_rewrite_reason = 0;
    }
    PG_END_TRY(pg_try);

    /* Cleanup. */
    list_free(runlist);

    /*
     * Make sure anything the event triggers did will be visible to the main
     * command.
     */
    CommandCounterIncrement();
}

/*
 * Invoke each event trigger in a list of event triggers.
 */
unsafe fn EventTriggerInvoke(fn_oid_list: *mut List, trigdata: *mut EventTriggerData) {
    pg_func!(EventTriggerInvoke);
    let context: MemoryContext;
    let oldcontext: MemoryContext;
    let mut lc: *mut ListCell;
    let mut first: bool = true;

    /* Guard against stack overflow due to recursive event trigger */
    check_stack_depth();

    /*
     * Let's evaluate event triggers in their own memory context, so that any
     * leaks get cleaned up promptly.
     */
    context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"event trigger context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcontext = MemoryContextSwitchTo(context);

    /* Call each event trigger. */
    foreach!(lc, fn_oid_list, {
        LOCAL_FCINFO!(fcinfo, 0);
        let fnoid: Oid = lfirst_oid(lc);
        let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();
        let mut fcusage = MaybeUninit::<PgStat_FunctionCallUsage>::uninit();

        elog!(DEBUG1, "EventTriggerInvoke %u", fnoid);

        /*
         * We want each event trigger to be able to see the results of the
         * previous event trigger's action.  Caller is responsible for any
         * command-counter increment that is needed between the event trigger
         * and anything else in the transaction.
         */
        if first {
            first = false;
        } else {
            CommandCounterIncrement();
        }

        /* Look up the function */
        fmgr_info(fnoid, flinfo.as_mut_ptr());

        /* Call the function, passing no arguments but setting a context. */
        InitFunctionCallInfoData(
            fcinfo,
            flinfo.as_mut_ptr(),
            0,
            InvalidOid,
            trigdata as *mut Node,
            null_mut(),
        );
        pgstat_init_function_usage(fcinfo, fcusage.as_mut_ptr());
        FunctionCallInvoke(fcinfo);
        pgstat_end_function_usage(fcusage.as_mut_ptr(), true);

        /* Reclaim memory. */
        MemoryContextReset(context);
    });

    /* Restore old memory context and delete the temporary one. */
    MemoryContextSwitchTo(oldcontext);
    MemoryContextDelete(context);
}

/*
 * Do event triggers support this object type?
 *
 * See also event trigger documentation in event-trigger.sgml.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerSupportsObjectType(obtype: ObjectType) -> bool {
    match obtype {
        OBJECT_DATABASE | OBJECT_TABLESPACE | OBJECT_ROLE | OBJECT_PARAMETER_ACL => {
            /* no support for global objects (except subscriptions) */
            false
        }
        OBJECT_EVENT_TRIGGER => {
            /* no support for event triggers on event triggers */
            false
        }
        _ => true,
    }
}

/*
 * Do event triggers support this object class?
 *
 * See also event trigger documentation in event-trigger.sgml.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerSupportsObject(object: *const ObjectAddress) -> bool {
    match (*object).classId {
        c if c == DatabaseRelationId as Oid
            || c == TableSpaceRelationId as Oid
            || c == AuthIdRelationId as Oid
            || c == AuthMemRelationId as Oid
            || c == ParameterAclRelationId as Oid =>
        {
            /* no support for global objects (except subscriptions) */
            false
        }
        c if c == EventTriggerRelationId as Oid => {
            /* no support for event triggers on event triggers */
            false
        }
        _ => true,
    }
}

/*
 * Prepare event trigger state for a new complete query to run, if necessary;
 * returns whether this was done.  If it was, EventTriggerEndCompleteQuery must
 * be called when the query is done, regardless of whether it succeeds or fails
 * -- so use of a PG_TRY block is mandatory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerBeginCompleteQuery() -> bool {
    let state: *mut EventTriggerQueryState;
    let cxt: MemoryContext;

    /*
     * Currently, sql_drop, table_rewrite, ddl_command_end events are the only
     * reason to have event trigger state at all; so if there are none, don't
     * install one.
     */
    if !trackDroppedObjectsNeeded() {
        return false;
    }

    cxt = AllocSetContextCreate(
        TopMemoryContext,
        c"event trigger state",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    state =
        MemoryContextAlloc(cxt, size_of::<EventTriggerQueryState>()) as *mut EventTriggerQueryState;
    (*state).cxt = cxt;
    slist_init(&raw mut (*state).SQLDropList);
    (*state).in_sql_drop = false;
    (*state).table_rewrite_oid = InvalidOid;

    (*state).commandCollectionInhibited = if !currentEventTriggerState.is_null() {
        (*currentEventTriggerState).commandCollectionInhibited
    } else {
        false
    };
    (*state).currentCommand = null_mut();
    (*state).commandList = NIL;
    (*state).previous = currentEventTriggerState;
    currentEventTriggerState = state;

    true
}

/*
 * Query completed (or errored out) -- clean up local state, return to previous
 * one.
 *
 * Note: it's an error to call this routine if EventTriggerBeginCompleteQuery
 * returned false previously.
 *
 * Note: this might be called in the PG_CATCH block of a failing transaction,
 * so be wary of running anything unnecessary.  (In particular, it's probably
 * unwise to try to allocate memory.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerEndCompleteQuery() {
    let prevstate: *mut EventTriggerQueryState;

    prevstate = (*currentEventTriggerState).previous;

    /* this avoids the need for retail pfree of SQLDropList items: */
    MemoryContextDelete((*currentEventTriggerState).cxt);

    currentEventTriggerState = prevstate;
}

/*
 * Do we need to keep close track of objects being dropped?
 *
 * This is useful because there is a cost to running with them enabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn trackDroppedObjectsNeeded() -> bool {
    /*
     * true if any sql_drop, table_rewrite, ddl_command_end event trigger
     * exists
     */
    (EventCacheLookup(EVT_SQLDrop) != NIL)
        || (EventCacheLookup(EVT_TableRewrite) != NIL)
        || (EventCacheLookup(EVT_DDLCommandEnd) != NIL)
}

/*
 * Support for dropped objects information on event trigger functions.
 *
 * We keep the list of objects dropped by the current command in current
 * state's SQLDropList (comprising SQLDropObject items).  Each time a new
 * command is to start, a clean EventTriggerQueryState is created; commands
 * that drop objects do the dependency.c dance to drop objects, which
 * populates the current state's SQLDropList; when the event triggers are
 * invoked they can consume the list via pg_event_trigger_dropped_objects().
 * When the command finishes, the EventTriggerQueryState is cleared, and
 * the one from the previous command is restored (when no command is in
 * execution, the current state is NULL).
 *
 * All this lets us support the case that an event trigger function drops
 * objects "reentrantly".
 */

/*
 * Register one object as being dropped by the current command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerSQLDropAddObject(
    object: *const ObjectAddress,
    original: bool,
    normal: bool,
) {
    let obj: *mut SQLDropObject;
    let oldcxt: MemoryContext;

    if currentEventTriggerState.is_null() {
        return;
    }

    Assert!(EventTriggerSupportsObject(object));

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    obj = palloc0_object::<SQLDropObject>();
    (*obj).address = *object;
    (*obj).original = original;
    (*obj).normal = normal;

    if (*object).classId == NamespaceRelationId as Oid {
        /* Special handling is needed for temp namespaces */
        if isTempNamespace((*object).objectId) {
            (*obj).istemp = true;
        } else if isAnyTempNamespace((*object).objectId) {
            /* don't report temp schemas except my own */
            pfree(obj.cast());
            MemoryContextSwitchTo(oldcxt);
            return;
        }
        (*obj).objname = get_namespace_name((*object).objectId);
    } else if (*object).classId == AttrDefaultRelationId as Oid {
        /* We treat a column default as temp if its table is temp */
        let colobject: ObjectAddress;

        colobject = GetAttrDefaultColumnAddress((*object).objectId);
        if OidIsValid(colobject.objectId) {
            if !obtain_object_name_namespace(&raw const colobject, obj) {
                pfree(obj.cast());
                MemoryContextSwitchTo(oldcxt);
                return;
            }
        }
    } else if (*object).classId == TriggerRelationId as Oid {
        /* Similarly, a trigger is temp if its table is temp */
        /* Sadly, there's no lsyscache.c support for trigger objects */
        let pg_trigger_rel: Relation;
        let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let sscan: SysScanDesc;
        let tuple: HeapTuple;
        let relid: Oid;

        /* Fetch the trigger's table OID the hard way */
        pg_trigger_rel = table_open(TriggerRelationId as Oid, AccessShareLock);
        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_trigger_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum((*object).objectId),
        );
        sscan = systable_beginscan(
            pg_trigger_rel,
            TriggerOidIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr().cast::<ScanKeyData>(),
        );
        tuple = systable_getnext(sscan);
        if HeapTupleIsValid(tuple) {
            relid = (*(GETSTRUCT(tuple) as Form_pg_trigger)).tgrelid;
        } else {
            relid = InvalidOid; /* shouldn't happen */
        }
        systable_endscan(sscan);
        table_close(pg_trigger_rel, AccessShareLock);
        /* Do nothing if we didn't find the trigger */
        if OidIsValid(relid) {
            /* uninitialized in the C */
            let mut relobject: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };

            relobject.classId = RelationRelationId as Oid;
            relobject.objectId = relid;
            /* Arbitrarily set objectSubId nonzero so as not to fill objname */
            relobject.objectSubId = 1;
            if !obtain_object_name_namespace(&raw const relobject, obj) {
                pfree(obj.cast());
                MemoryContextSwitchTo(oldcxt);
                return;
            }
        }
    } else if (*object).classId == PolicyRelationId as Oid {
        /* Similarly, a policy is temp if its table is temp */
        /* Sadly, there's no lsyscache.c support for policy objects */
        let pg_policy_rel: Relation;
        let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let sscan: SysScanDesc;
        let tuple: HeapTuple;
        let relid: Oid;

        /* Fetch the policy's table OID the hard way */
        pg_policy_rel = table_open(PolicyRelationId as Oid, AccessShareLock);
        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_policy_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum((*object).objectId),
        );
        sscan = systable_beginscan(
            pg_policy_rel,
            PolicyOidIndexId as Oid,
            true,
            null_mut(),
            1,
            skey.as_mut_ptr().cast::<ScanKeyData>(),
        );
        tuple = systable_getnext(sscan);
        if HeapTupleIsValid(tuple) {
            relid = (*(GETSTRUCT(tuple) as Form_pg_policy)).polrelid;
        } else {
            relid = InvalidOid; /* shouldn't happen */
        }
        systable_endscan(sscan);
        table_close(pg_policy_rel, AccessShareLock);
        /* Do nothing if we didn't find the policy */
        if OidIsValid(relid) {
            /* uninitialized in the C */
            let mut relobject: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };

            relobject.classId = RelationRelationId as Oid;
            relobject.objectId = relid;
            /* Arbitrarily set objectSubId nonzero so as not to fill objname */
            relobject.objectSubId = 1;
            if !obtain_object_name_namespace(&raw const relobject, obj) {
                pfree(obj.cast());
                MemoryContextSwitchTo(oldcxt);
                return;
            }
        }
    } else {
        /* Generic handling for all other object classes */
        if !obtain_object_name_namespace(object, obj) {
            /* don't report temp objects except my own */
            pfree(obj.cast());
            MemoryContextSwitchTo(oldcxt);
            return;
        }
    }

    /* object identity, objname and objargs */
    (*obj).objidentity = getObjectIdentityParts(
        &raw const (*obj).address,
        &raw mut (*obj).addrnames,
        &raw mut (*obj).addrargs,
        false,
    );

    /* object type */
    (*obj).objecttype = getObjectTypeDescription(&raw const (*obj).address, false);

    slist_push_head(
        &raw mut (*currentEventTriggerState).SQLDropList,
        &raw mut (*obj).next,
    );

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Fill obj->objname, obj->schemaname, and obj->istemp based on object.
 *
 * Returns true if this object should be reported, false if it should
 * be ignored because it is a temporary object of another session.
 */
unsafe fn obtain_object_name_namespace(
    object: *const ObjectAddress,
    obj: *mut SQLDropObject,
) -> bool {
    /*
     * Obtain schema names from the object's catalog tuple, if one exists;
     * this lets us skip objects in temp schemas.  We trust that
     * ObjectProperty contains all object classes that can be
     * schema-qualified.
     *
     * Currently, this function does nothing for object classes that are not
     * in ObjectProperty, but we might sometime add special cases for that.
     */
    if is_objectclass_supported((*object).classId) {
        let catalog: Relation;
        let tuple: HeapTuple;

        catalog = table_open((*object).classId, AccessShareLock);
        tuple = get_catalog_object_by_oid(
            catalog,
            get_object_attnum_oid((*object).classId),
            (*object).objectId,
        );

        if !tuple.is_null() {
            let mut attnum: AttrNumber;
            let mut datum: Datum;
            let mut isnull: bool = false; /* uninitialized in the C */

            attnum = get_object_attnum_namespace((*object).classId);
            if attnum as c_int != InvalidAttrNumber {
                datum = heap_getattr(
                    tuple,
                    attnum as c_int,
                    RelationGetDescr(catalog),
                    &raw mut isnull,
                );
                if !isnull {
                    let namespaceId: Oid;

                    namespaceId = DatumGetObjectId(datum);
                    /* temp objects are only reported if they are my own */
                    if isTempNamespace(namespaceId) {
                        (*obj).schemaname = c"pg_temp".as_ptr();
                        (*obj).istemp = true;
                    } else if isAnyTempNamespace(namespaceId) {
                        /* no need to fill any fields of *obj */
                        table_close(catalog, AccessShareLock);
                        return false;
                    } else {
                        (*obj).schemaname = get_namespace_name(namespaceId);
                        (*obj).istemp = false;
                    }
                }
            }

            if get_object_namensp_unique((*object).classId) && (*object).objectSubId == 0 {
                attnum = get_object_attnum_name((*object).classId);
                if attnum as c_int != InvalidAttrNumber {
                    datum = heap_getattr(
                        tuple,
                        attnum as c_int,
                        RelationGetDescr(catalog),
                        &raw mut isnull,
                    );
                    if !isnull {
                        (*obj).objname = pstrdup(NameStr(DatumGetName(datum)));
                    }
                }
            }
        }

        table_close(catalog, AccessShareLock);
    }

    true
}

/*
 * pg_event_trigger_dropped_objects
 *
 * Make the list of dropped objects available to the user function run by the
 * Event Trigger.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_event_trigger_dropped_objects(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_event_trigger_dropped_objects);
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut iter: slist_iter = slist_iter { cur: null_mut() }; /* uninitialized in the C */

    /*
     * Protect this function from being called out of context
     */
    if currentEventTriggerState.is_null() || !(*currentEventTriggerState).in_sql_drop {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_EVENT_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "%s can only be called in a sql_drop event trigger function",
                c"pg_event_trigger_dropped_objects()".as_ptr()
            )
        );
    }

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    slist_foreach!(iter, &raw mut (*currentEventTriggerState).SQLDropList, {
        let obj: *mut SQLDropObject;
        /* values[i++]: i counts the twelve columns below */
        let mut i: c_int = 0;
        let mut values: [Datum; 12] = [0; 12];
        let mut nulls: [bool; 12] = [false; 12];

        obj = slist_container!(SQLDropObject, next, iter.cur);

        /* classid */
        values[i as usize] = ObjectIdGetDatum((*obj).address.classId);
        i += 1;

        /* objid */
        values[i as usize] = ObjectIdGetDatum((*obj).address.objectId);
        i += 1;

        /* objsubid */
        values[i as usize] = Int32GetDatum((*obj).address.objectSubId);
        i += 1;

        /* original */
        values[i as usize] = BoolGetDatum((*obj).original);
        i += 1;

        /* normal */
        values[i as usize] = BoolGetDatum((*obj).normal);
        i += 1;

        /* is_temporary */
        values[i as usize] = BoolGetDatum((*obj).istemp);
        i += 1;

        /* object_type */
        values[i as usize] = CStringGetTextDatum((*obj).objecttype);
        i += 1;

        /* schema_name */
        if !(*obj).schemaname.is_null() {
            values[i as usize] = CStringGetTextDatum((*obj).schemaname);
            i += 1;
        } else {
            nulls[i as usize] = true;
            i += 1;
        }

        /* object_name */
        if !(*obj).objname.is_null() {
            values[i as usize] = CStringGetTextDatum((*obj).objname);
            i += 1;
        } else {
            nulls[i as usize] = true;
            i += 1;
        }

        /* object_identity */
        if !(*obj).objidentity.is_null() {
            values[i as usize] = CStringGetTextDatum((*obj).objidentity);
            i += 1;
        } else {
            nulls[i as usize] = true;
            i += 1;
        }

        /* address_names and address_args */
        if !(*obj).addrnames.is_null() {
            values[i as usize] = PointerGetDatum(strlist_to_textarray((*obj).addrnames));
            i += 1;

            if !(*obj).addrargs.is_null() {
                values[i as usize] = PointerGetDatum(strlist_to_textarray((*obj).addrargs));
            } else {
                values[i as usize] = PointerGetDatum(construct_empty_array(TEXTOID as Oid));
            }
        } else {
            nulls[i as usize] = true;
            i += 1;
            nulls[i as usize] = true;
        }
        /* the C's last i++ of the row, never read */

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    });

    0 as Datum
}

/*
 * pg_event_trigger_table_rewrite_oid
 *
 * Make the Oid of the table going to be rewritten available to the user
 * function run by the Event Trigger.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* fcinfo is unused in the C too */
pub unsafe extern "C" fn pg_event_trigger_table_rewrite_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_event_trigger_table_rewrite_oid);
    /*
     * Protect this function from being called out of context
     */
    if currentEventTriggerState.is_null()
        || (*currentEventTriggerState).table_rewrite_oid == InvalidOid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_EVENT_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "%s can only be called in a table_rewrite event trigger function",
                c"pg_event_trigger_table_rewrite_oid()".as_ptr()
            )
        );
    }

    ObjectIdGetDatum((*currentEventTriggerState).table_rewrite_oid)
}

/*
 * pg_event_trigger_table_rewrite_reason
 *
 * Make the rewrite reason available to the user.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* fcinfo is unused in the C too */
pub unsafe extern "C" fn pg_event_trigger_table_rewrite_reason(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_event_trigger_table_rewrite_reason);
    /*
     * Protect this function from being called out of context
     */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).table_rewrite_reason == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_EVENT_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "%s can only be called in a table_rewrite event trigger function",
                c"pg_event_trigger_table_rewrite_reason()".as_ptr()
            )
        );
    }

    Int32GetDatum((*currentEventTriggerState).table_rewrite_reason)
}

/*-------------------------------------------------------------------------
 * Support for DDL command deparsing
 *
 * The routines below enable an event trigger function to obtain a list of
 * DDL commands as they are executed.  There are three main pieces to this
 * feature:
 *
 * 1) Within ProcessUtilitySlow, or some sub-routine thereof, each DDL command
 * adds a struct CollectedCommand representation of itself to the command list,
 * using the routines below.
 *
 * 2) Some time after that, ddl_command_end fires and the command list is made
 * available to the event trigger function via pg_event_trigger_ddl_commands();
 * the complete command details are exposed as a column of type pg_ddl_command.
 *
 * 3) An extension can install a function capable of taking a value of type
 * pg_ddl_command and transform it into some external, user-visible and/or
 * -modifiable representation.
 *-------------------------------------------------------------------------
 */

/*
 * Inhibit DDL command collection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerInhibitCommandCollection() {
    if currentEventTriggerState.is_null() {
        return;
    }

    (*currentEventTriggerState).commandCollectionInhibited = true;
}

/*
 * Re-establish DDL command collection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerUndoInhibitCommandCollection() {
    if currentEventTriggerState.is_null() {
        return;
    }

    (*currentEventTriggerState).commandCollectionInhibited = false;
}

/*
 * EventTriggerCollectSimpleCommand
 *		Save data about a simple DDL command that was just executed
 *
 * address identifies the object being operated on.  secondaryObject is an
 * object address that was related in some way to the executed command; its
 * meaning is command-specific.
 *
 * For instance, for an ALTER obj SET SCHEMA command, objtype is the type of
 * object being moved, objectId is its OID, and secondaryOid is the OID of the
 * old schema.  (The destination schema OID can be obtained by catalog lookup
 * of the object.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectSimpleCommand(
    address: ObjectAddress,
    secondaryObject: ObjectAddress,
    parsetree: *const Node,
) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    command = palloc_object::<CollectedCommand>();

    (*command).type_ = SCT_Simple;
    (*command).in_extension = creating_extension;

    (*command).d.simple.address = address;
    (*command).d.simple.secondaryObject = secondaryObject;
    (*command).parsetree = copyObject(parsetree);

    (*currentEventTriggerState).commandList =
        lappend((*currentEventTriggerState).commandList, command.cast());

    MemoryContextSwitchTo(oldcxt);
}

/*
 * EventTriggerAlterTableStart
 *		Prepare to receive data on an ALTER TABLE command about to be executed
 *
 * Note we don't collect the command immediately; instead we keep it in
 * currentCommand, and only when we're done processing the subcommands we will
 * add it to the command list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerAlterTableStart(parsetree: *const Node) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    command = palloc_object::<CollectedCommand>();

    (*command).type_ = SCT_AlterTable;
    (*command).in_extension = creating_extension;

    (*command).d.alterTable.classId = RelationRelationId as Oid;
    (*command).d.alterTable.objectId = InvalidOid;
    (*command).d.alterTable.subcmds = NIL;
    (*command).parsetree = copyObject(parsetree);

    (*command).parent = (*currentEventTriggerState).currentCommand;
    (*currentEventTriggerState).currentCommand = command;

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Remember the OID of the object being affected by an ALTER TABLE.
 *
 * This is needed because in some cases we don't know the OID until later.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerAlterTableRelid(objectId: Oid) {
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    /*
     * TimescaleDB unfortunately calls AlterTableInternal() while some other
     * DDL command is being collected, i.e. without
     * EventTriggerAlterTableStart() having been called. Ignore such calls
     * instead of dereferencing a NULL pointer.
     */
    if (*currentEventTriggerState).currentCommand.is_null() {
        return;
    }

    (*(*currentEventTriggerState).currentCommand)
        .d
        .alterTable
        .objectId = objectId;
}

/*
 * EventTriggerCollectAlterTableSubcmd
 *		Save data about a single part of an ALTER TABLE.
 *
 * Several different commands go through this path, but apart from ALTER TABLE
 * itself, they are all concerned with AlterTableCmd nodes that are generated
 * internally, so that's all that this code needs to handle at the moment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectAlterTableSubcmd(
    subcmd: *const Node,
    address: ObjectAddress,
) {
    let oldcxt: MemoryContext;
    let newsub: *mut CollectedATSubcmd;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    /* see EventTriggerAlterTableRelid() */
    if (*currentEventTriggerState).currentCommand.is_null() {
        return;
    }

    Assert!(IsA(subcmd, T_AlterTableCmd));
    Assert!(OidIsValid(
        (*(*currentEventTriggerState).currentCommand)
            .d
            .alterTable
            .objectId
    ));

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    newsub = palloc_object::<CollectedATSubcmd>();
    (*newsub).address = address;
    (*newsub).parsetree = copyObject(subcmd);

    (*(*currentEventTriggerState).currentCommand)
        .d
        .alterTable
        .subcmds = lappend(
        (*(*currentEventTriggerState).currentCommand)
            .d
            .alterTable
            .subcmds,
        newsub.cast(),
    );

    MemoryContextSwitchTo(oldcxt);
}

/*
 * EventTriggerAlterTableEnd
 *		Finish up saving an ALTER TABLE command, and add it to command list.
 *
 * FIXME this API isn't considering the possibility that an xact/subxact is
 * aborted partway through.  Probably it's best to add an
 * AtEOSubXact_EventTriggers() to fix this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerAlterTableEnd() {
    let parent: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    parent = (*(*currentEventTriggerState).currentCommand).parent;

    /* If no subcommands, don't collect */
    if (*(*currentEventTriggerState).currentCommand)
        .d
        .alterTable
        .subcmds
        != NIL
    {
        let oldcxt: MemoryContext;

        oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

        (*currentEventTriggerState).commandList = lappend(
            (*currentEventTriggerState).commandList,
            (*currentEventTriggerState).currentCommand.cast(),
        );

        MemoryContextSwitchTo(oldcxt);
    } else {
        pfree((*currentEventTriggerState).currentCommand.cast());
    }

    (*currentEventTriggerState).currentCommand = parent;
}

/*
 * EventTriggerCollectGrant
 *		Save data about a GRANT/REVOKE command being executed
 *
 * This function creates a copy of the InternalGrant, as the original might
 * not have the right lifetime.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectGrant(istmt: *mut InternalGrant) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;
    let icopy: *mut InternalGrant;
    let mut cell: *mut ListCell;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    /*
     * This is tedious, but necessary.
     */
    icopy = palloc_object::<InternalGrant>();
    memcpy(
        icopy.cast::<c_void>(),
        istmt.cast::<c_void>(),
        size_of::<InternalGrant>(),
    );
    (*icopy).objects = list_copy((*istmt).objects);
    (*icopy).grantees = list_copy((*istmt).grantees);
    (*icopy).col_privs = NIL;
    foreach!(cell, (*istmt).col_privs, {
        (*icopy).col_privs = lappend((*icopy).col_privs, copyObject(*lfirst(cell)));
    });

    /* Now collect it, using the copied InternalGrant */
    command = palloc_object::<CollectedCommand>();
    (*command).type_ = SCT_Grant;
    (*command).in_extension = creating_extension;
    (*command).d.grant.istmt = icopy;
    (*command).parsetree = null_mut();

    (*currentEventTriggerState).commandList =
        lappend((*currentEventTriggerState).commandList, command.cast());

    MemoryContextSwitchTo(oldcxt);
}

/*
 * EventTriggerCollectAlterOpFam
 *		Save data about an ALTER OPERATOR FAMILY ADD/DROP command being
 *		executed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectAlterOpFam(
    stmt: *const AlterOpFamilyStmt,
    opfamoid: Oid,
    operators: *mut List,
    procedures: *mut List,
) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    command = palloc_object::<CollectedCommand>();
    (*command).type_ = SCT_AlterOpFamily;
    (*command).in_extension = creating_extension;
    ObjectAddressSet(
        &raw mut (*command).d.opfam.address,
        OperatorFamilyRelationId as Oid,
        opfamoid,
    );
    (*command).d.opfam.operators = operators;
    (*command).d.opfam.procedures = procedures;
    (*command).parsetree = copyObject(stmt) as *mut Node;

    (*currentEventTriggerState).commandList =
        lappend((*currentEventTriggerState).commandList, command.cast());

    MemoryContextSwitchTo(oldcxt);
}

/*
 * EventTriggerCollectCreateOpClass
 *		Save data about a CREATE OPERATOR CLASS command being executed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectCreateOpClass(
    stmt: *const CreateOpClassStmt,
    opcoid: Oid,
    operators: *mut List,
    procedures: *mut List,
) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    command = palloc0_object::<CollectedCommand>();
    (*command).type_ = SCT_CreateOpClass;
    (*command).in_extension = creating_extension;
    ObjectAddressSet(
        &raw mut (*command).d.createopc.address,
        OperatorClassRelationId as Oid,
        opcoid,
    );
    (*command).d.createopc.operators = operators;
    (*command).d.createopc.procedures = procedures;
    (*command).parsetree = copyObject(stmt) as *mut Node;

    (*currentEventTriggerState).commandList =
        lappend((*currentEventTriggerState).commandList, command.cast());

    MemoryContextSwitchTo(oldcxt);
}

/*
 * EventTriggerCollectAlterTSConfig
 *		Save data about an ALTER TEXT SEARCH CONFIGURATION command being
 *		executed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectAlterTSConfig(
    stmt: *const AlterTSConfigurationStmt,
    cfgId: Oid,
    dictIds: *mut Oid,
    ndicts: c_int,
) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    command = palloc0_object::<CollectedCommand>();
    (*command).type_ = SCT_AlterTSConfig;
    (*command).in_extension = creating_extension;
    ObjectAddressSet(
        &raw mut (*command).d.atscfg.address,
        TSConfigRelationId as Oid,
        cfgId,
    );
    if ndicts > 0 {
        /* palloc_array(Oid, ndicts): the int count converted to Size */
        (*command).d.atscfg.dictIds = palloc_array::<Oid>(ndicts as Size);
        /* sizeof(Oid) * ndicts: computed in size_t, as in the C */
        memcpy(
            (*command).d.atscfg.dictIds.cast::<c_void>(),
            dictIds.cast::<c_void>(),
            size_of::<Oid>().wrapping_mul(ndicts as usize),
        );
    }
    (*command).d.atscfg.ndicts = ndicts;
    (*command).parsetree = copyObject(stmt) as *mut Node;

    (*currentEventTriggerState).commandList =
        lappend((*currentEventTriggerState).commandList, command.cast());

    MemoryContextSwitchTo(oldcxt);
}

/*
 * EventTriggerCollectAlterDefPrivs
 *		Save data about an ALTER DEFAULT PRIVILEGES command being
 *		executed
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventTriggerCollectAlterDefPrivs(stmt: *const AlterDefaultPrivilegesStmt) {
    let oldcxt: MemoryContext;
    let command: *mut CollectedCommand;

    /* ignore if event trigger context not set, or collection disabled */
    if currentEventTriggerState.is_null() || (*currentEventTriggerState).commandCollectionInhibited
    {
        return;
    }

    oldcxt = MemoryContextSwitchTo((*currentEventTriggerState).cxt);

    command = palloc0_object::<CollectedCommand>();
    (*command).type_ = SCT_AlterDefaultPrivileges;
    (*command).d.defprivs.objtype = (*(*stmt).action).objtype;
    (*command).in_extension = creating_extension;
    (*command).parsetree = copyObject(stmt) as *mut Node;

    (*currentEventTriggerState).commandList =
        lappend((*currentEventTriggerState).commandList, command.cast());
    MemoryContextSwitchTo(oldcxt);
}

/*
 * In a ddl_command_end event trigger, this function reports the DDL commands
 * being run.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_event_trigger_ddl_commands(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_event_trigger_ddl_commands);
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut lc: *mut ListCell;

    /*
     * Protect this function from being called out of context
     */
    if currentEventTriggerState.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_EVENT_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "%s can only be called in an event trigger function",
                c"pg_event_trigger_ddl_commands()".as_ptr()
            )
        );
    }

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    foreach!(lc, (*currentEventTriggerState).commandList, {
        let cmd: *mut CollectedCommand = *lfirst(lc) as *mut CollectedCommand;
        let mut values: [Datum; 9] = [0; 9]; /* uninitialized in the C */
        let mut nulls: [bool; 9] = [false; 9];
        /* uninitialized in the C */
        let mut addr: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };
        /* values[i++]: i counts the nine columns below */
        let mut i: c_int = 0;

        /*
         * For IF NOT EXISTS commands that attempt to create an existing
         * object, the returned OID is Invalid.  Don't return anything.
         *
         * One might think that a viable alternative would be to look up the
         * Oid of the existing object and run the deparse with that.  But
         * since the parse tree might be different from the one that created
         * the object in the first place, we might not end up in a consistent
         * state anyway.
         */
        if (*cmd).type_ == SCT_Simple && !OidIsValid((*cmd).d.simple.address.objectId) {
            continue;
        }

        match (*cmd).type_ {
            SCT_Simple | SCT_AlterTable | SCT_AlterOpFamily | SCT_CreateOpClass
            | SCT_AlterTSConfig => {
                let identity: *mut c_char;
                let type_: *mut c_char;
                let mut schema: *mut c_char = null_mut();

                if (*cmd).type_ == SCT_Simple {
                    addr = (*cmd).d.simple.address;
                } else if (*cmd).type_ == SCT_AlterTable {
                    ObjectAddressSet(
                        &raw mut addr,
                        (*cmd).d.alterTable.classId,
                        (*cmd).d.alterTable.objectId,
                    );
                } else if (*cmd).type_ == SCT_AlterOpFamily {
                    addr = (*cmd).d.opfam.address;
                } else if (*cmd).type_ == SCT_CreateOpClass {
                    addr = (*cmd).d.createopc.address;
                } else if (*cmd).type_ == SCT_AlterTSConfig {
                    addr = (*cmd).d.atscfg.address;
                }

                /*
                 * If an object was dropped in the same command we may end
                 * up in a situation where we generated a message but can
                 * no longer look for the object information, so skip it
                 * rather than failing.  This can happen for example with
                 * some subcommand combinations of ALTER TABLE.
                 */
                identity = getObjectIdentity(&raw const addr, true);
                if identity.is_null() {
                    continue;
                }

                /* The type can never be NULL. */
                type_ = getObjectTypeDescription(&raw const addr, true);

                /*
                 * Obtain schema name, if any ("pg_temp" if a temp
                 * object). If the object class is not in the supported
                 * list here, we assume it's a schema-less object type,
                 * and thus "schema" remains set to NULL.
                 */
                if is_objectclass_supported(addr.classId) {
                    let nspAttnum: AttrNumber;

                    nspAttnum = get_object_attnum_namespace(addr.classId);
                    if nspAttnum as c_int != InvalidAttrNumber {
                        let catalog: Relation;
                        let objtup: HeapTuple;
                        let schema_oid: Oid;
                        let mut isnull: bool = false; /* uninitialized in the C */

                        catalog = table_open(addr.classId, AccessShareLock);
                        objtup = get_catalog_object_by_oid(
                            catalog,
                            get_object_attnum_oid(addr.classId),
                            addr.objectId,
                        );
                        if !HeapTupleIsValid(objtup) {
                            elog!(
                                ERROR,
                                "cache lookup failed for object %u/%u",
                                addr.classId,
                                addr.objectId
                            );
                        }
                        schema_oid = DatumGetObjectId(heap_getattr(
                            objtup,
                            nspAttnum as c_int,
                            RelationGetDescr(catalog),
                            &raw mut isnull,
                        ));
                        if isnull {
                            elog!(
                                ERROR,
                                "invalid null namespace in object %u/%u/%d",
                                addr.classId,
                                addr.objectId,
                                addr.objectSubId
                            );
                        }
                        schema = get_namespace_name_or_temp(schema_oid);

                        table_close(catalog, AccessShareLock);
                    }
                }

                /* classid */
                values[i as usize] = ObjectIdGetDatum(addr.classId);
                i += 1;
                /* objid */
                values[i as usize] = ObjectIdGetDatum(addr.objectId);
                i += 1;
                /* objsubid */
                values[i as usize] = Int32GetDatum(addr.objectSubId);
                i += 1;
                /* command tag */
                values[i as usize] = CStringGetTextDatum(CreateCommandName((*cmd).parsetree));
                i += 1;
                /* object_type */
                values[i as usize] = CStringGetTextDatum(type_);
                i += 1;
                /* schema */
                if schema.is_null() {
                    nulls[i as usize] = true;
                    i += 1;
                } else {
                    values[i as usize] = CStringGetTextDatum(schema);
                    i += 1;
                }
                /* identity */
                values[i as usize] = CStringGetTextDatum(identity);
                i += 1;
                /* in_extension */
                values[i as usize] = BoolGetDatum((*cmd).in_extension);
                i += 1;
                /* command */
                values[i as usize] = PointerGetDatum(cmd);
                /* the C's last i++ of the row, never read */
            }

            SCT_AlterDefaultPrivileges => {
                /* classid */
                nulls[i as usize] = true;
                i += 1;
                /* objid */
                nulls[i as usize] = true;
                i += 1;
                /* objsubid */
                nulls[i as usize] = true;
                i += 1;
                /* command tag */
                values[i as usize] = CStringGetTextDatum(CreateCommandName((*cmd).parsetree));
                i += 1;
                /* object_type */
                values[i as usize] =
                    CStringGetTextDatum(stringify_adefprivs_objtype((*cmd).d.defprivs.objtype));
                i += 1;
                /* schema */
                nulls[i as usize] = true;
                i += 1;
                /* identity */
                nulls[i as usize] = true;
                i += 1;
                /* in_extension */
                values[i as usize] = BoolGetDatum((*cmd).in_extension);
                i += 1;
                /* command */
                values[i as usize] = PointerGetDatum(cmd);
                /* the C's last i++ of the row, never read */
            }

            SCT_Grant => {
                /* classid */
                nulls[i as usize] = true;
                i += 1;
                /* objid */
                nulls[i as usize] = true;
                i += 1;
                /* objsubid */
                nulls[i as usize] = true;
                i += 1;
                /* command tag */
                values[i as usize] = CStringGetTextDatum(if (*(*cmd).d.grant.istmt).is_grant {
                    c"GRANT".as_ptr()
                } else {
                    c"REVOKE".as_ptr()
                });
                i += 1;
                /* object_type */
                values[i as usize] =
                    CStringGetTextDatum(stringify_grant_objtype((*(*cmd).d.grant.istmt).objtype));
                i += 1;
                /* schema */
                nulls[i as usize] = true;
                i += 1;
                /* identity */
                nulls[i as usize] = true;
                i += 1;
                /* in_extension */
                values[i as usize] = BoolGetDatum((*cmd).in_extension);
                i += 1;
                /* command */
                values[i as usize] = PointerGetDatum(cmd);
                /* the C's last i++ of the row, never read */
            }

            /* the C's switch has no default: other values fall through */
            _ => {}
        }

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    });

    0 as Datum
}

/*
 * Return the ObjectType as a string, as it would appear in GRANT and
 * REVOKE commands.
 */
unsafe fn stringify_grant_objtype(objtype: ObjectType) -> *const c_char {
    pg_func!(stringify_grant_objtype);
    match objtype {
        OBJECT_COLUMN => return c"COLUMN".as_ptr(),
        OBJECT_TABLE => return c"TABLE".as_ptr(),
        OBJECT_SEQUENCE => return c"SEQUENCE".as_ptr(),
        OBJECT_DATABASE => return c"DATABASE".as_ptr(),
        OBJECT_DOMAIN => return c"DOMAIN".as_ptr(),
        OBJECT_FDW => return c"FOREIGN DATA WRAPPER".as_ptr(),
        OBJECT_FOREIGN_SERVER => return c"FOREIGN SERVER".as_ptr(),
        OBJECT_FUNCTION => return c"FUNCTION".as_ptr(),
        OBJECT_LANGUAGE => return c"LANGUAGE".as_ptr(),
        OBJECT_LARGEOBJECT => return c"LARGE OBJECT".as_ptr(),
        OBJECT_SCHEMA => return c"SCHEMA".as_ptr(),
        OBJECT_PARAMETER_ACL => return c"PARAMETER".as_ptr(),
        OBJECT_PROCEDURE => return c"PROCEDURE".as_ptr(),
        OBJECT_ROUTINE => return c"ROUTINE".as_ptr(),
        OBJECT_TABLESPACE => return c"TABLESPACE".as_ptr(),
        OBJECT_TYPE => return c"TYPE".as_ptr(),
        /* these currently aren't used */
        OBJECT_ACCESS_METHOD
        | OBJECT_AGGREGATE
        | OBJECT_AMOP
        | OBJECT_AMPROC
        | OBJECT_ATTRIBUTE
        | OBJECT_CAST
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_DEFAULT
        | OBJECT_DEFACL
        | OBJECT_DOMCONSTRAINT
        | OBJECT_EVENT_TRIGGER
        | OBJECT_EXTENSION
        | OBJECT_FOREIGN_TABLE
        | OBJECT_INDEX
        | OBJECT_MATVIEW
        | OBJECT_OPCLASS
        | OBJECT_OPERATOR
        | OBJECT_OPFAMILY
        | OBJECT_POLICY
        | OBJECT_PUBLICATION
        | OBJECT_PUBLICATION_EXCLUDED_REL
        | OBJECT_PUBLICATION_NAMESPACE
        | OBJECT_PUBLICATION_REL
        | OBJECT_ROLE
        | OBJECT_RULE
        | OBJECT_STATISTIC_EXT
        | OBJECT_SUBSCRIPTION
        | OBJECT_TABCONSTRAINT
        | OBJECT_TRANSFORM
        | OBJECT_TRIGGER
        | OBJECT_TSCONFIGURATION
        | OBJECT_TSDICTIONARY
        | OBJECT_TSPARSER
        | OBJECT_TSTEMPLATE
        | OBJECT_USER_MAPPING
        | OBJECT_VIEW => {
            elog!(ERROR, "unsupported object type: %d", objtype as c_int);
        }
        /* the C's switch has no default: other values fall through */
        _ => {}
    }

    c"???".as_ptr() /* keep compiler quiet */
}

/*
 * Return the ObjectType as a string; as above, but use the spelling
 * in ALTER DEFAULT PRIVILEGES commands instead.  Generally this is just
 * the plural.
 */
unsafe fn stringify_adefprivs_objtype(objtype: ObjectType) -> *const c_char {
    pg_func!(stringify_adefprivs_objtype);
    match objtype {
        OBJECT_COLUMN => return c"COLUMNS".as_ptr(),
        OBJECT_TABLE => return c"TABLES".as_ptr(),
        OBJECT_SEQUENCE => return c"SEQUENCES".as_ptr(),
        OBJECT_DATABASE => return c"DATABASES".as_ptr(),
        OBJECT_DOMAIN => return c"DOMAINS".as_ptr(),
        OBJECT_FDW => return c"FOREIGN DATA WRAPPERS".as_ptr(),
        OBJECT_FOREIGN_SERVER => return c"FOREIGN SERVERS".as_ptr(),
        OBJECT_FUNCTION => return c"FUNCTIONS".as_ptr(),
        OBJECT_LANGUAGE => return c"LANGUAGES".as_ptr(),
        OBJECT_LARGEOBJECT => return c"LARGE OBJECTS".as_ptr(),
        OBJECT_SCHEMA => return c"SCHEMAS".as_ptr(),
        OBJECT_PROCEDURE => return c"PROCEDURES".as_ptr(),
        OBJECT_ROUTINE => return c"ROUTINES".as_ptr(),
        OBJECT_TABLESPACE => return c"TABLESPACES".as_ptr(),
        OBJECT_TYPE => return c"TYPES".as_ptr(),
        /* these currently aren't used */
        OBJECT_ACCESS_METHOD
        | OBJECT_AGGREGATE
        | OBJECT_AMOP
        | OBJECT_AMPROC
        | OBJECT_ATTRIBUTE
        | OBJECT_CAST
        | OBJECT_COLLATION
        | OBJECT_CONVERSION
        | OBJECT_DEFAULT
        | OBJECT_DEFACL
        | OBJECT_DOMCONSTRAINT
        | OBJECT_EVENT_TRIGGER
        | OBJECT_EXTENSION
        | OBJECT_FOREIGN_TABLE
        | OBJECT_INDEX
        | OBJECT_MATVIEW
        | OBJECT_OPCLASS
        | OBJECT_OPERATOR
        | OBJECT_OPFAMILY
        | OBJECT_PARAMETER_ACL
        | OBJECT_POLICY
        | OBJECT_PUBLICATION
        | OBJECT_PUBLICATION_EXCLUDED_REL
        | OBJECT_PUBLICATION_NAMESPACE
        | OBJECT_PUBLICATION_REL
        | OBJECT_ROLE
        | OBJECT_RULE
        | OBJECT_STATISTIC_EXT
        | OBJECT_SUBSCRIPTION
        | OBJECT_TABCONSTRAINT
        | OBJECT_TRANSFORM
        | OBJECT_TRIGGER
        | OBJECT_TSCONFIGURATION
        | OBJECT_TSDICTIONARY
        | OBJECT_TSPARSER
        | OBJECT_TSTEMPLATE
        | OBJECT_USER_MAPPING
        | OBJECT_VIEW => {
            elog!(ERROR, "unsupported object type: %d", objtype as c_int);
        }
        /* the C's switch has no default: other values fall through */
        _ => {}
    }

    c"???".as_ptr() /* keep compiler quiet */
}
