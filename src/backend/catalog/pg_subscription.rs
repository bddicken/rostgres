/*-------------------------------------------------------------------------
 *
 * pg_subscription.rs
 *		replication subscriptions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/backend/catalog/pg_subscription.rs
 *
 * Ported from pg_subscription.c.
 *
 * Port notes.
 *
 * The C's forward declaration of textarray_to_stringlist has no
 * counterpart.  `_("...")` inside appendStringInfo! translates the format,
 * as the C does.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(GetPublicationsStr(_, _, _));
pg_check_decl!(GetSubscription(_, _));
pg_check_decl!(SubscriptionConninfo(_));
pg_check_decl!(CountDBSubscriptions(_));
pg_check_decl!(DisableSubscription(_));
pg_check_decl!(AddSubscriptionRelState(_, _, _, _, _));
pg_check_decl!(UpdateSubscriptionRelState(_, _, _, _, _));
pg_check_decl!(GetSubscriptionRelState(_, _, _));
pg_check_decl!(RemoveSubscriptionRel(_, _));
pg_check_decl!(HasSubscriptionTables(_));
pg_check_decl!(GetSubscriptionRelations(_, _, _, _));
pg_check_decl!(UpdateDeadTupleRetentionStatus(_, _));

/*
 * Add a comma-separated list of publication names to the 'dest' string.
 *
 * If quote_literal is true, the returned list can be used to construct an SQL
 * command, thus no translation is applied.  Otherwise, the string can be used
 * to create a user-facing message, so translatable quote marks are added.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPublicationsStr(
    publications: *mut List,
    dest: StringInfo,
    quote_literal: bool,
) {
    let mut lc: *mut ListCell;
    let mut first: bool = true;

    Assert!(publications != NIL);

    foreach!(lc, publications, {
        let pubname: *mut c_char = strVal(*lfirst(lc));

        if quote_literal {
            if !first {
                appendStringInfoString(dest, c", ".as_ptr());
            }
            appendStringInfoString(dest, quote_literal_cstr(pubname));
        } else if first {
            appendStringInfo!(dest, _("\"%s\""), pubname);
        } else {
            appendStringInfo!(dest, _(", \"%s\""), pubname);
        }

        first = false;
    });
}

/*
 * Fetch the subscription from the syscache.
 *
 * Callers that need conninfo must call SubscriptionConninfo().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSubscription(subid: Oid, missing_ok: bool) -> *mut Subscription {
    pg_func!(GetSubscription);
    let tup: HeapTuple;
    let sub: *mut Subscription;
    let subform: Form_pg_subscription;
    let mut datum: Datum;
    let mut isnull: bool = false;
    let cxt: MemoryContext;
    let oldcxt: MemoryContext;

    tup = SearchSysCache1(SUBSCRIPTIONOID, ObjectIdGetDatum(subid));

    if !HeapTupleIsValid(tup) {
        if missing_ok {
            return null_mut();
        }

        elog!(ERROR, "cache lookup failed for subscription %u", subid);
    }

    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"subscription",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(cxt);

    subform = GETSTRUCT(tup) as Form_pg_subscription;

    /*
     * It's only safe to access subscriptions from another database from the
     * launcher process, which does not call GetSubscription().
     */
    Assert!((*subform).subdbid == MyDatabaseId);

    sub = palloc0_object::<Subscription>();
    (*sub).cxt = cxt;
    (*sub).oid = subid;
    (*sub).dbid = (*subform).subdbid;
    (*sub).skiplsn = (*subform).subskiplsn;
    (*sub).name = pstrdup(NameStr(&raw const (*subform).subname));
    (*sub).owner = (*subform).subowner;
    (*sub).enabled = (*subform).subenabled;
    (*sub).binary = (*subform).subbinary;
    (*sub).stream = (*subform).substream;
    (*sub).twophasestate = (*subform).subtwophasestate;
    (*sub).disableonerr = (*subform).subdisableonerr;
    (*sub).passwordrequired = (*subform).subpasswordrequired;
    (*sub).runasowner = (*subform).subrunasowner;
    (*sub).failover = (*subform).subfailover;
    (*sub).retaindeadtuples = (*subform).subretaindeadtuples;
    (*sub).maxretention = (*subform).submaxretention;
    (*sub).retentionactive = (*subform).subretentionactive;

    /* Get slotname */
    datum = SysCacheGetAttr(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subslotname as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        (*sub).slotname = pstrdup(NameStr(DatumGetName(datum)));
    } else {
        (*sub).slotname = null_mut();
    }

    /* Get synccommit */
    datum = SysCacheGetAttrNotNull(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subsynccommit as AttrNumber,
    );
    (*sub).synccommit = TextDatumGetCString(datum);

    /* Get walrcvtimeout */
    datum = SysCacheGetAttrNotNull(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subwalrcvtimeout as AttrNumber,
    );
    (*sub).walrcvtimeout = TextDatumGetCString(datum);

    /* Get publications */
    datum = SysCacheGetAttrNotNull(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_subpublications as AttrNumber,
    );
    (*sub).publications = textarray_to_stringlist(DatumGetArrayTypeP(datum));

    /* Get origin */
    datum = SysCacheGetAttrNotNull(
        SUBSCRIPTIONOID,
        tup,
        Anum_pg_subscription_suborigin as AttrNumber,
    );
    (*sub).origin = TextDatumGetCString(datum);

    /* Is the subscription owner a superuser? */
    (*sub).ownersuperuser = superuser_arg((*sub).owner);

    ReleaseSysCache(tup);

    MemoryContextSwitchTo(oldcxt);

    sub
}

/*
 * Generate the connection string for a subscription.
 *
 * This is deliberately separate from GetSubscription() because resolving
 * conninfo for a server-based subscription has its own error paths (foreign
 * server USAGE, user mapping, ForeignServerConnectionString()).  Keeping it
 * separate lets a caller load the subscription and decide whether a
 * connection is actually needed, and check things such as whether the
 * subscription is enabled, before risking those errors.  Callers that never
 * connect thus never hit them, which matters during restore.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SubscriptionConninfo(sub: *mut Subscription) -> *mut c_char {
    pg_func!(SubscriptionConninfo);
    let tup: HeapTuple;
    let subform: Form_pg_subscription;
    let datum: Datum;
    let conninfo: *mut c_char;

    tup = SearchSysCache1(SUBSCRIPTIONOID, ObjectIdGetDatum((*sub).oid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for subscription %u", (*sub).oid);
    }

    subform = GETSTRUCT(tup) as Form_pg_subscription;

    if OidIsValid((*subform).subserver) {
        let server: *mut ForeignServer;
        let aclresult: AclResult;

        server = GetForeignServer((*subform).subserver);

        aclresult = object_aclcheck(
            ForeignServerRelationId as Oid,
            (*subform).subserver,
            (*sub).owner,
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "subscription owner \"%s\" does not have permission on foreign server \"%s\"",
                    GetUserNameFromId((*sub).owner, false),
                    (*server).servername
                )
            );
        }

        conninfo = ForeignServerConnectionString((*sub).owner, server);
    } else {
        datum = SysCacheGetAttrNotNull(
            SUBSCRIPTIONOID,
            tup,
            Anum_pg_subscription_subconninfo as AttrNumber,
        );
        conninfo = TextDatumGetCString(datum);
    }

    ReleaseSysCache(tup);

    conninfo
}

/*
 * Return number of subscriptions defined in given database.
 * Used by dropdb() to check if database can indeed be dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CountDBSubscriptions(dbid: Oid) -> c_int {
    let mut nsubs: c_int = 0;
    let rel: Relation;
    let mut scankey = MaybeUninit::<ScanKeyData>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        scankey.as_mut_ptr(),
        Anum_pg_subscription_subdbid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(dbid),
    );

    scan = systable_beginscan(rel, InvalidOid, false, null_mut(), 1, scankey.as_mut_ptr());

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        nsubs += 1;
    }

    systable_endscan(scan);

    table_close(rel, NoLock as LOCKMODE);

    nsubs
}

/*
 * Disable the given subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DisableSubscription(subid: Oid) {
    pg_func!(DisableSubscription);
    let rel: Relation;
    /* uninitialized in the C; the memsets below set them */
    let mut nulls: [bool; Natts_pg_subscription as usize] = [false; Natts_pg_subscription as usize];
    let mut replaces: [bool; Natts_pg_subscription as usize] =
        [false; Natts_pg_subscription as usize];
    let mut values: [Datum; Natts_pg_subscription as usize] = [0; Natts_pg_subscription as usize];
    let mut tup: HeapTuple;

    /* Look up the subscription in the catalog */
    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tup = SearchSysCacheCopy1(SUBSCRIPTIONOID, ObjectIdGetDatum(subid));

    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for subscription %u", subid);
    }

    /* Must only modify subscriptions belonging to the current database. */
    Assert!((*(GETSTRUCT(tup) as Form_pg_subscription)).subdbid == MyDatabaseId);

    LockSharedObject(
        SubscriptionRelationId as Oid,
        subid,
        0,
        AccessShareLock as LOCKMODE,
    );

    /* Form a new tuple. */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&replaces),
    );

    /* Set the subscription to disabled. */
    values[(Anum_pg_subscription_subenabled - 1) as usize] = BoolGetDatum(false);
    replaces[(Anum_pg_subscription_subenabled - 1) as usize] = true;

    /* Update the catalog */
    tup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);
    heap_freetuple(tup);

    table_close(rel, NoLock as LOCKMODE);
}

/*
 * Convert text array to list of strings.
 *
 * Note: the resulting list of strings is pallocated here.
 */
unsafe fn textarray_to_stringlist(textarray: *mut ArrayType) -> *mut List {
    let mut elems: *mut Datum = null_mut();
    let mut nelems: c_int = 0;
    let mut i: c_int;
    let mut res: *mut List = NIL;

    deconstruct_array_builtin(
        textarray,
        TEXTOID as Oid,
        &raw mut elems,
        null_mut(),
        &raw mut nelems,
    );

    if nelems == 0 {
        return NIL;
    }

    i = 0;
    while i < nelems {
        res = lappend(
            res,
            makeString(TextDatumGetCString(*elems.offset(i as isize))) as *mut c_void,
        );
        i += 1;
    }

    res
}

/*
 * Add new state record for a subscription table.
 *
 * If retain_lock is true, then don't release the locks taken in this function.
 * We normally release the locks at the end of transaction but in binary-upgrade
 * mode, we expect to release those immediately.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddSubscriptionRelState(
    subid: Oid,
    relid: Oid,
    state: c_char,
    sublsn: XLogRecPtr,
    retain_lock: bool,
) {
    pg_func!(AddSubscriptionRelState);
    let rel: Relation;
    let mut tup: HeapTuple;
    /* uninitialized in the C; the memsets below set them */
    let mut nulls: [bool; Natts_pg_subscription_rel as usize] =
        [false; Natts_pg_subscription_rel as usize];
    let mut values: [Datum; Natts_pg_subscription_rel as usize] =
        [0; Natts_pg_subscription_rel as usize];

    LockSharedObject(
        SubscriptionRelationId as Oid,
        subid,
        0,
        AccessShareLock as LOCKMODE,
    );

    rel = table_open(
        SubscriptionRelRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    /* Try finding existing mapping. */
    tup = SearchSysCacheCopy2(
        SUBSCRIPTIONRELMAP,
        ObjectIdGetDatum(relid),
        ObjectIdGetDatum(subid),
    );
    if HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "subscription relation %u in subscription %u already exists",
            relid,
            subid
        );
    }

    /* Form the tuple. */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );
    values[(Anum_pg_subscription_rel_srsubid - 1) as usize] = ObjectIdGetDatum(subid);
    values[(Anum_pg_subscription_rel_srrelid - 1) as usize] = ObjectIdGetDatum(relid);
    values[(Anum_pg_subscription_rel_srsubstate - 1) as usize] = CharGetDatum(state);
    if XLogRecPtrIsValid(sublsn) {
        values[(Anum_pg_subscription_rel_srsublsn - 1) as usize] = LSNGetDatum(sublsn);
    } else {
        nulls[(Anum_pg_subscription_rel_srsublsn - 1) as usize] = true;
    }

    tup = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

    /* Insert tuple into catalog. */
    CatalogTupleInsert(rel, tup);

    heap_freetuple(tup);

    /* Cleanup. */
    if retain_lock {
        table_close(rel, NoLock as LOCKMODE);
    } else {
        table_close(rel, RowExclusiveLock as LOCKMODE);
        UnlockSharedObject(
            SubscriptionRelationId as Oid,
            subid,
            0,
            AccessShareLock as LOCKMODE,
        );
    }
}

/*
 * Update the state of a subscription table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateSubscriptionRelState(
    subid: Oid,
    relid: Oid,
    state: c_char,
    sublsn: XLogRecPtr,
    already_locked: bool,
) {
    pg_func!(UpdateSubscriptionRelState);
    let rel: Relation;
    let mut tup: HeapTuple;
    /* uninitialized in the C; the memsets below set them */
    let mut nulls: [bool; Natts_pg_subscription_rel as usize] =
        [false; Natts_pg_subscription_rel as usize];
    let mut values: [Datum; Natts_pg_subscription_rel as usize] =
        [0; Natts_pg_subscription_rel as usize];
    let mut replaces: [bool; Natts_pg_subscription_rel as usize] =
        [false; Natts_pg_subscription_rel as usize];

    if already_locked {
        if ASSERT_CHECKING {
            let mut tag = MaybeUninit::<LOCKTAG>::uninit();

            Assert!(CheckRelationOidLockedByMe(
                SubscriptionRelRelationId as Oid,
                RowExclusiveLock as LOCKMODE,
                true
            ));
            SET_LOCKTAG_OBJECT(
                tag.as_mut_ptr(),
                InvalidOid,
                SubscriptionRelationId as uint32,
                subid,
                0,
            );
            Assert!(LockHeldByMe(
                tag.as_ptr(),
                AccessShareLock as LOCKMODE,
                true
            ));
        }

        rel = table_open(SubscriptionRelRelationId as Oid, NoLock as LOCKMODE);
    } else {
        LockSharedObject(
            SubscriptionRelationId as Oid,
            subid,
            0,
            AccessShareLock as LOCKMODE,
        );
        rel = table_open(
            SubscriptionRelRelationId as Oid,
            RowExclusiveLock as LOCKMODE,
        );
    }

    /* Try finding existing mapping. */
    tup = SearchSysCacheCopy2(
        SUBSCRIPTIONRELMAP,
        ObjectIdGetDatum(relid),
        ObjectIdGetDatum(subid),
    );
    if !HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "subscription relation %u in subscription %u does not exist",
            relid,
            subid
        );
    }

    /* Update the tuple. */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&replaces),
    );

    replaces[(Anum_pg_subscription_rel_srsubstate - 1) as usize] = true;
    values[(Anum_pg_subscription_rel_srsubstate - 1) as usize] = CharGetDatum(state);

    replaces[(Anum_pg_subscription_rel_srsublsn - 1) as usize] = true;
    if XLogRecPtrIsValid(sublsn) {
        values[(Anum_pg_subscription_rel_srsublsn - 1) as usize] = LSNGetDatum(sublsn);
    } else {
        nulls[(Anum_pg_subscription_rel_srsublsn - 1) as usize] = true;
    }

    tup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );

    /* Update the catalog. */
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    /* Cleanup. */
    table_close(rel, NoLock as LOCKMODE);
}

/*
 * Get state of subscription table.
 *
 * Returns SUBREL_STATE_UNKNOWN when the table is not in the subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSubscriptionRelState(
    subid: Oid,
    relid: Oid,
    sublsn: *mut XLogRecPtr,
) -> c_char {
    let tup: HeapTuple;
    let substate: c_char;
    let mut isnull: bool = false;
    let d: Datum;
    let rel: Relation;

    /*
     * This is to avoid the race condition with AlterSubscription which tries
     * to remove this relstate.
     */
    rel = table_open(
        SubscriptionRelRelationId as Oid,
        AccessShareLock as LOCKMODE,
    );

    /* Try finding the mapping. */
    tup = SearchSysCache2(
        SUBSCRIPTIONRELMAP,
        ObjectIdGetDatum(relid),
        ObjectIdGetDatum(subid),
    );

    if !HeapTupleIsValid(tup) {
        table_close(rel, AccessShareLock as LOCKMODE);
        *sublsn = InvalidXLogRecPtr as XLogRecPtr;
        return SUBREL_STATE_UNKNOWN as c_char;
    }

    /* Get the state. */
    substate = (*(GETSTRUCT(tup) as Form_pg_subscription_rel)).srsubstate;

    /* Get the LSN */
    d = SysCacheGetAttr(
        SUBSCRIPTIONRELMAP,
        tup,
        Anum_pg_subscription_rel_srsublsn as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        *sublsn = InvalidXLogRecPtr as XLogRecPtr;
    } else {
        *sublsn = DatumGetLSN(d);
    }

    /* Cleanup */
    ReleaseSysCache(tup);

    table_close(rel, AccessShareLock as LOCKMODE);

    substate
}

/*
 * Drop subscription relation mapping. These can be for a particular
 * subscription, or for a particular relation, or both.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveSubscriptionRel(subid: Oid, relid: Oid) {
    pg_func!(RemoveSubscriptionRel);
    let rel: Relation;
    let scan: TableScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut tup: HeapTuple;
    let mut nkeys: c_int = 0;

    rel = table_open(
        SubscriptionRelRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    if OidIsValid(subid) {
        ScanKeyInit(
            skey.as_mut_ptr()
                .cast::<ScanKeyData>()
                .offset(nkeys as isize),
            Anum_pg_subscription_rel_srsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(subid),
        );
        nkeys += 1;
    }

    if OidIsValid(relid) {
        ScanKeyInit(
            skey.as_mut_ptr()
                .cast::<ScanKeyData>()
                .offset(nkeys as isize),
            Anum_pg_subscription_rel_srrelid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(relid),
        );
        nkeys += 1;
    }

    /* Do the search and delete what we found. */
    scan = table_beginscan_catalog(rel, nkeys, skey.as_mut_ptr().cast::<ScanKeyData>());
    loop {
        tup = heap_getnext(scan, ForwardScanDirection);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let subrel: Form_pg_subscription_rel;

        subrel = GETSTRUCT(tup) as Form_pg_subscription_rel;

        /*
         * We don't allow to drop the relation mapping when the table
         * synchronization is in progress unless the caller updates the
         * corresponding subscription as well. This is to ensure that we don't
         * leave tablesync slots or origins in the system when the
         * corresponding table is dropped. For sequences, however, it's ok to
         * drop them since no separate slots or origins are created during
         * synchronization.
         */
        if !OidIsValid(subid)
            && (*subrel).srsubstate != SUBREL_STATE_READY as c_char
            && get_rel_relkind((*subrel).srrelid) != RELKIND_SEQUENCE as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not drop relation mapping for subscription \"%s\"",
                    get_subscription_name((*subrel).srsubid, false)
                ),
                errdetail!(
                    "Table synchronization for relation \"%s\" is in progress and is in state \"%c\".",
                    get_rel_name(relid),
                    (*subrel).srsubstate as c_int
                ),
                /*
                 * translator: first %s is a SQL ALTER command and second %s is a
                 * SQL DROP command
                 */
                errhint!(
                    "Use %s to enable subscription if not already enabled or use %s to drop the subscription.",
                    c"ALTER SUBSCRIPTION ... ENABLE".as_ptr(),
                    c"DROP SUBSCRIPTION ...".as_ptr()
                )
            );
        }

        CatalogTupleDelete(rel, &raw mut (*tup).t_self);
    }
    table_endscan(scan);

    table_close(rel, RowExclusiveLock as LOCKMODE);
}

/*
 * Does the subscription have any tables?
 *
 * Use this function only to know true/false, and when you have no need for the
 * List returned by GetSubscriptionRelations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HasSubscriptionTables(subid: Oid) -> bool {
    let rel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let mut has_subtables: bool = false;

    rel = table_open(
        SubscriptionRelRelationId as Oid,
        AccessShareLock as LOCKMODE,
    );

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_subscription_rel_srsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(subid),
    );

    scan = systable_beginscan(
        rel,
        InvalidOid,
        false,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let subrel: Form_pg_subscription_rel;
        let relkind: c_char;

        subrel = GETSTRUCT(tup) as Form_pg_subscription_rel;
        relkind = get_rel_relkind((*subrel).srrelid);

        if relkind == RELKIND_RELATION as c_char || relkind == RELKIND_PARTITIONED_TABLE as c_char {
            has_subtables = true;
            break;
        }
    }

    /* Cleanup */
    systable_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    has_subtables
}

/*
 * Get the relations for the subscription.
 *
 * If not_ready is true, return only the relations that are not in a ready
 * state, otherwise return all the relations of the subscription.  The
 * returned list is palloc'ed in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSubscriptionRelations(
    subid: Oid,
    tables: bool,
    sequences: bool,
    not_ready: bool,
) -> *mut List {
    pg_func!(GetSubscriptionRelations);
    let mut res: *mut List = NIL;
    let rel: Relation;
    let mut tup: HeapTuple;
    let mut nkeys: c_int = 0;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;

    /* One or both of 'tables' and 'sequences' must be true. */
    Assert!(tables || sequences);

    rel = table_open(
        SubscriptionRelRelationId as Oid,
        AccessShareLock as LOCKMODE,
    );

    ScanKeyInit(
        skey.as_mut_ptr()
            .cast::<ScanKeyData>()
            .offset(nkeys as isize),
        Anum_pg_subscription_rel_srsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(subid),
    );
    nkeys += 1;

    if not_ready {
        ScanKeyInit(
            skey.as_mut_ptr()
                .cast::<ScanKeyData>()
                .offset(nkeys as isize),
            Anum_pg_subscription_rel_srsubstate as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_CHARNE as RegProcedure,
            CharGetDatum(SUBREL_STATE_READY as c_char),
        );
        nkeys += 1;
    }

    scan = systable_beginscan(
        rel,
        InvalidOid,
        false,
        null_mut(),
        nkeys,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let subrel: Form_pg_subscription_rel;
        let relstate: *mut SubscriptionRelState;
        let d: Datum;
        let mut isnull: bool = false;
        let relkind: c_char;

        subrel = GETSTRUCT(tup) as Form_pg_subscription_rel;

        relkind = get_rel_relkind((*subrel).srrelid);

        /* The relation may have been dropped concurrently. */
        if relkind == b'\0' as c_char {
            continue;
        }

        /*
         * The relation must be either a sequence or a table. Anything else
         * indicates an unexpected relation kind for a subscription relation.
         */
        if relkind == RELKIND_SEQUENCE as c_char {
            /* Skip sequences if they were not requested */
            if !sequences {
                continue;
            }
        } else if relkind == RELKIND_RELATION as c_char
            || relkind == RELKIND_PARTITIONED_TABLE as c_char
        {
            /* Skip tables if they were not requested */
            if !tables {
                continue;
            }
        } else {
            elog!(
                ERROR,
                "unexpected relkind \"%c\" for relation %u in subscription %u",
                relkind as c_int,
                (*subrel).srrelid,
                subid
            );
        }

        relstate = palloc_object::<SubscriptionRelState>();
        (*relstate).relid = (*subrel).srrelid;
        (*relstate).state = (*subrel).srsubstate;
        d = SysCacheGetAttr(
            SUBSCRIPTIONRELMAP,
            tup,
            Anum_pg_subscription_rel_srsublsn as AttrNumber,
            &raw mut isnull,
        );
        if isnull {
            (*relstate).lsn = InvalidXLogRecPtr as XLogRecPtr;
        } else {
            (*relstate).lsn = DatumGetLSN(d);
        }

        res = lappend(res, relstate as *mut c_void);
    }

    /* Cleanup */
    systable_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    res
}

/*
 * Update the dead tuple retention status for the given subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateDeadTupleRetentionStatus(subid: Oid, active: bool) {
    pg_func!(UpdateDeadTupleRetentionStatus);
    let rel: Relation;
    /* uninitialized in the C; the memsets below set them */
    let mut nulls: [bool; Natts_pg_subscription as usize] = [false; Natts_pg_subscription as usize];
    let mut replaces: [bool; Natts_pg_subscription as usize] =
        [false; Natts_pg_subscription as usize];
    let mut values: [Datum; Natts_pg_subscription as usize] = [0; Natts_pg_subscription as usize];
    let mut tup: HeapTuple;

    /* Look up the subscription in the catalog */
    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tup = SearchSysCacheCopy1(SUBSCRIPTIONOID, ObjectIdGetDatum(subid));

    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for subscription %u", subid);
    }

    /* Must only modify subscriptions belonging to the current database. */
    Assert!((*(GETSTRUCT(tup) as Form_pg_subscription)).subdbid == MyDatabaseId);

    LockSharedObject(
        SubscriptionRelationId as Oid,
        subid,
        0,
        AccessShareLock as LOCKMODE,
    );

    /* Form a new tuple. */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&replaces),
    );

    /* Set the subscription to disabled. */
    values[(Anum_pg_subscription_subretentionactive - 1) as usize] = BoolGetDatum(active);
    replaces[(Anum_pg_subscription_subretentionactive - 1) as usize] = true;

    /* Update the catalog */
    tup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);
    heap_freetuple(tup);

    table_close(rel, NoLock as LOCKMODE);
}
