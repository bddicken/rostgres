/*-------------------------------------------------------------------------
 *
 * sequence.rs
 *	  PostgreSQL sequences support code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/sequence.rs
 *
 * Ported from sequence.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(DefineSequence(_, _));
pg_check_decl!(ResetSequence(_));
pg_check_decl!(AlterSequence(_, _));
pg_check_decl!(SequenceChangePersistence(_, _));
pg_check_decl!(DeleteSequenceTuple(_));
pg_check_decl!(nextval(_));
pg_check_decl!(nextval_oid(_));
pg_check_decl!(nextval_internal(_, _));
pg_check_decl!(currval_oid(_));
pg_check_decl!(lastval(_));
pg_check_decl!(SetSequence(_, _, _));
pg_check_decl!(setval_oid(_));
pg_check_decl!(setval3_oid(_));
pg_check_decl!(sequence_options(_));
pg_check_decl!(pg_sequence_parameters(_));
pg_check_decl!(pg_get_sequence_data(_));
pg_check_decl!(pg_sequence_last_value(_));
pg_check_decl!(ResetSequenceCaches());

/*
 * We don't want to log each fetching of a value from a sequence,
 * so we pre-log a few fetches in advance. In the event of
 * crash we can lose (skip over) as many values as we pre-logged.
 */
const SEQ_LOG_VALS: c_int = 32;

/*
 * We store a SeqTable item for every sequence we have touched in the current
 * session.  This is needed to hold onto nextval/currval state.  (We can't
 * rely on the relcache, since it's only, well, a cache, and may decide to
 * discard entries.)
 */
#[repr(C)]
struct SeqTableData {
    relid: Oid,                /* pg_class OID of this sequence (hash key) */
    filenumber: RelFileNumber, /* last seen relfilenumber of this sequence */
    lxid: LocalTransactionId,  /* xact in which we last did a seq op */
    last_valid: bool,          /* do we have a valid "last" value? */
    last: int64,               /* value last returned by nextval */
    cached: int64,             /* last value already cached for nextval */
    /* if last != cached, we have not used up all the cached values */
    increment: int64, /* copy of sequence's increment field */
                      /* note that increment is zero until we first do nextval_internal() */
}

/* The C's layout (sizeof/offsetof from a C program built against the headers) */
const _: () = {
    assert!(size_of::<SeqTableData>() == 40);
    assert!(offset_of!(SeqTableData, relid) == 0);
    assert!(offset_of!(SeqTableData, filenumber) == 4);
    assert!(offset_of!(SeqTableData, lxid) == 8);
    assert!(offset_of!(SeqTableData, last_valid) == 12);
    assert!(offset_of!(SeqTableData, last) == 16);
    assert!(offset_of!(SeqTableData, cached) == 24);
    assert!(offset_of!(SeqTableData, increment) == 32);
};

type SeqTable = *mut SeqTableData;

static mut seqhashtab: *mut HTAB = null_mut(); /* hash table for SeqTable items */

/*
 * last_used_seq is updated by nextval() to point to the last used
 * sequence.
 */
static mut last_used_seq: *mut SeqTableData = null_mut();

/*
 * DefineSequence
 *				Creates a new sequence relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineSequence(
    pstate: *mut ParseState,
    seq: *mut CreateSeqStmt,
) -> ObjectAddress {
    pg_func!(DefineSequence);
    /* uninitialized in the C; init_params() fills it in, but for seqrelid */
    let mut seqform = MaybeUninit::<FormData_pg_sequence>::uninit();
    /* uninitialized in the C; init_params() sets each */
    let mut last_value: int64 = 0;
    let mut reset_state: bool = false;
    let mut is_called: bool = false;
    let mut need_seq_rewrite: bool = false;
    let mut owned_by: *mut List = null_mut();
    let stmt: *mut CreateStmt = makeNode::<CreateStmt>(T_CreateStmt);
    /* uninitialized in the C */
    let mut seqoid: Oid = 0;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut rel: Relation;
    let mut tuple: HeapTuple;
    let mut tupDesc: TupleDesc;
    /* uninitialized in the C; the loop below sets every element */
    let mut value: [Datum; SEQ_COL_LASTCOL as usize] = [0; SEQ_COL_LASTCOL as usize];
    let mut null: [bool; SEQ_COL_LASTCOL as usize] = [false; SEQ_COL_LASTCOL as usize];
    /* uninitialized in the C; every element is set below */
    let mut pgs_values: [Datum; Natts_pg_sequence as usize] = [0; Natts_pg_sequence as usize];
    let mut pgs_nulls: [bool; Natts_pg_sequence as usize] = [false; Natts_pg_sequence as usize];
    let mut i: c_int;

    /*
     * If if_not_exists was given and a relation with the same name already
     * exists, bail out. (Note: we needn't check this when not if_not_exists,
     * because DefineRelation will complain anyway.)
     */
    if (*seq).if_not_exists {
        RangeVarGetAndCheckCreationNamespace((*seq).sequence, NoLock, &raw mut seqoid);
        if OidIsValid(seqoid) {
            /*
             * If we are in an extension script, insist that the pre-existing
             * object be a member of the extension, to avoid security risks.
             */
            ObjectAddressSet(&raw mut address, RelationRelationId as Oid, seqoid);
            checkMembershipInCurrentExtension(&raw const address);

            /* OK to skip */
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_TABLE),
                errmsg!(
                    "relation \"%s\" already exists, skipping",
                    (*(*seq).sequence).relname
                )
            );
            return InvalidObjectAddress;
        }
    }

    /* Check and set all option values */
    init_params(
        pstate,
        (*seq).options,
        (*seq).for_identity,
        true,
        seqform.as_mut_ptr(),
        &raw mut last_value,
        &raw mut reset_state,
        &raw mut is_called,
        &raw mut need_seq_rewrite,
        &raw mut owned_by,
    );

    /*
     * Create relation (and fill value[] and null[] for the tuple)
     */
    (*stmt).tableElts = NIL;
    i = SEQ_COL_FIRSTCOL as c_int;
    while i <= SEQ_COL_LASTCOL as c_int {
        let mut coldef: *mut ColumnDef = null_mut();

        match i {
            SEQ_COL_LASTVAL => {
                coldef = makeColumnDef(c"last_value".as_ptr(), INT8OID as Oid, -1, InvalidOid);
                value[(i - 1) as usize] = Int64GetDatumFast(last_value);
            }
            SEQ_COL_LOG => {
                coldef = makeColumnDef(c"log_cnt".as_ptr(), INT8OID as Oid, -1, InvalidOid);
                value[(i - 1) as usize] = Int64GetDatum(0 as int64);
            }
            SEQ_COL_CALLED => {
                coldef = makeColumnDef(c"is_called".as_ptr(), BOOLOID as Oid, -1, InvalidOid);
                value[(i - 1) as usize] = BoolGetDatum(false);
            }
            _ => {}
        }

        (*coldef).is_not_null = true;
        null[(i - 1) as usize] = false;

        (*stmt).tableElts = lappend((*stmt).tableElts, coldef as *mut c_void);
        i += 1;
    }

    (*stmt).relation = (*seq).sequence;
    (*stmt).inhRelations = NIL;
    (*stmt).constraints = NIL;
    (*stmt).options = NIL;
    (*stmt).oncommit = ONCOMMIT_NOOP;
    (*stmt).tablespacename = null_mut();
    (*stmt).if_not_exists = (*seq).if_not_exists;

    address = DefineRelation(
        stmt,
        RELKIND_SEQUENCE as c_char,
        (*seq).ownerId,
        null_mut(),
        null_mut(),
    );
    seqoid = address.objectId;
    Assert!(seqoid != InvalidOid);

    rel = sequence_open(seqoid, AccessExclusiveLock);
    tupDesc = RelationGetDescr(rel);

    /* now initialize the sequence's data */
    tuple = heap_form_tuple(tupDesc, value.as_ptr(), null.as_ptr());
    fill_seq_with_data(rel, tuple);

    /* process OWNED BY if given */
    if !owned_by.is_null() {
        process_owned_by(rel, owned_by, (*seq).for_identity);
    }

    sequence_close(rel, NoLock);

    /* fill in pg_sequence */
    rel = table_open(SequenceRelationId as Oid, RowExclusiveLock);
    tupDesc = RelationGetDescr(rel);

    memset(
        pgs_nulls.as_mut_ptr() as *mut c_void,
        0,
        size_of_val(&pgs_nulls),
    );

    pgs_values[(Anum_pg_sequence_seqrelid - 1) as usize] = ObjectIdGetDatum(seqoid);
    pgs_values[(Anum_pg_sequence_seqtypid - 1) as usize] =
        ObjectIdGetDatum((*seqform.as_ptr()).seqtypid);
    pgs_values[(Anum_pg_sequence_seqstart - 1) as usize] =
        Int64GetDatumFast((*seqform.as_ptr()).seqstart);
    pgs_values[(Anum_pg_sequence_seqincrement - 1) as usize] =
        Int64GetDatumFast((*seqform.as_ptr()).seqincrement);
    pgs_values[(Anum_pg_sequence_seqmax - 1) as usize] =
        Int64GetDatumFast((*seqform.as_ptr()).seqmax);
    pgs_values[(Anum_pg_sequence_seqmin - 1) as usize] =
        Int64GetDatumFast((*seqform.as_ptr()).seqmin);
    pgs_values[(Anum_pg_sequence_seqcache - 1) as usize] =
        Int64GetDatumFast((*seqform.as_ptr()).seqcache);
    pgs_values[(Anum_pg_sequence_seqcycle - 1) as usize] =
        BoolGetDatum((*seqform.as_ptr()).seqcycle);

    tuple = heap_form_tuple(tupDesc, pgs_values.as_ptr(), pgs_nulls.as_ptr());
    CatalogTupleInsert(rel, tuple);

    heap_freetuple(tuple);
    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Reset a sequence to its initial value.
 *
 * The change is made transactionally, so that on failure of the current
 * transaction, the sequence will be restored to its previous state.
 * We do that by creating a whole new relfilenumber for the sequence; so this
 * works much like the rewriting forms of ALTER TABLE.
 *
 * Caller is assumed to have acquired AccessExclusiveLock on the sequence,
 * which must not be released until end of transaction.  Caller is also
 * responsible for permissions checking.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetSequence(seq_relid: Oid) {
    pg_func!(ResetSequence);
    /* uninitialized in the C; init_sequence() sets both */
    let mut seq_rel: Relation = null_mut();
    let mut elm: SeqTable = null_mut();
    let seq: Form_pg_sequence_data;
    /* uninitialized in the C; read_seq_tuple() sets it */
    let mut buf: Buffer = 0;
    /* read_seq_tuple() sets t_data and t_len only */
    let mut seqdatatuple = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: HeapTuple;
    let pgstuple: HeapTuple;
    let pgsform: Form_pg_sequence;
    let startv: int64;

    /*
     * Read the old sequence.  This does a bit more work than really
     * necessary, but it's simple, and we do want to double-check that it's
     * indeed a sequence.
     */
    init_sequence(seq_relid, &raw mut elm, &raw mut seq_rel);
    let _ = read_seq_tuple(seq_rel, &raw mut buf, seqdatatuple.as_mut_ptr());

    pgstuple = SearchSysCache1(SEQRELID, ObjectIdGetDatum(seq_relid));
    if !HeapTupleIsValid(pgstuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", seq_relid);
    }
    pgsform = GETSTRUCT(pgstuple) as Form_pg_sequence;
    startv = (*pgsform).seqstart;
    ReleaseSysCache(pgstuple);

    /*
     * Copy the existing sequence tuple.
     */
    tuple = heap_copytuple(seqdatatuple.as_mut_ptr());

    /* Now we're done with the old page */
    UnlockReleaseBuffer(buf);

    /*
     * Modify the copied tuple to execute the restart (compare the RESTART
     * action in AlterSequence)
     */
    seq = GETSTRUCT(tuple) as Form_pg_sequence_data;
    (*seq).last_value = startv;
    (*seq).is_called = false;
    (*seq).log_cnt = 0;

    /*
     * Create a new storage file for the sequence.
     */
    RelationSetNewRelfilenumber(seq_rel, (*(*seq_rel).rd_rel).relpersistence);

    /*
     * Ensure sequence's relfrozenxid is at 0, since it won't contain any
     * unfrozen XIDs.  Same with relminmxid, since a sequence will never
     * contain multixacts.
     */
    Assert!((*(*seq_rel).rd_rel).relfrozenxid == InvalidTransactionId);
    Assert!((*(*seq_rel).rd_rel).relminmxid == InvalidMultiXactId);

    /*
     * Insert the modified tuple into the new storage file.
     */
    fill_seq_with_data(seq_rel, tuple);

    /* Clear local cache so that we don't think we have cached numbers */
    /* Note that we do not change the currval() state */
    (*elm).cached = (*elm).last;

    sequence_close(seq_rel, NoLock);
}

/*
 * Initialize a sequence's relation with the specified tuple as content
 *
 * This handles unlogged sequences by writing to both the main and the init
 * fork as necessary.
 */
unsafe fn fill_seq_with_data(rel: Relation, tuple: HeapTuple) {
    fill_seq_fork_with_data(rel, tuple, MAIN_FORKNUM);

    if (*(*rel).rd_rel).relpersistence == RELPERSISTENCE_UNLOGGED as c_char {
        let srel: SMgrRelation;

        srel = smgropen((*rel).rd_locator, INVALID_PROC_NUMBER);
        smgrcreate(srel, INIT_FORKNUM, false);
        log_smgrcreate(&raw const (*rel).rd_locator, INIT_FORKNUM);
        fill_seq_fork_with_data(rel, tuple, INIT_FORKNUM);
        FlushRelationBuffers(rel);
        smgrclose(srel);
    }
}

/*
 * Initialize a sequence's relation fork with the specified tuple as content
 */
unsafe fn fill_seq_fork_with_data(rel: Relation, tuple: HeapTuple, forkNum: ForkNumber) {
    pg_func!(fill_seq_fork_with_data);
    let buf: Buffer;
    let page: Page;
    let sm: *mut sequence_magic;
    let offnum: OffsetNumber;

    /* Initialize first page of relation with special magic number */

    buf = ExtendBufferedRel(
        BMR_REL(rel),
        forkNum,
        null_mut(),
        (EB_LOCK_FIRST | EB_SKIP_EXTENSION_LOCK) as uint32,
    );
    Assert!(BufferGetBlockNumber(buf) == 0);

    page = BufferGetPage(buf);

    PageInit(page, BufferGetPageSize(buf), size_of::<sequence_magic>());
    sm = PageGetSpecialPointer(page) as *mut sequence_magic;
    (*sm).magic = SEQ_MAGIC as uint32;

    /* Now insert sequence tuple */

    /*
     * For heap_insert() that'd be done by heap_prepare_insert(), we don't use
     * that here, so have to do it manually (this is necessary, as the
     * heap_form_tuple() in callers will have marked the tuple as a datum
     * tuple, which needs to be unset before inserting).
     */
    (*(*tuple).t_data).t_infomask =
        ((*(*tuple).t_data).t_infomask as c_int & !HEAP_XACT_MASK) as uint16;
    (*(*tuple).t_data).t_infomask2 =
        ((*(*tuple).t_data).t_infomask2 as c_int & !HEAP2_XACT_MASK) as uint16;
    (*(*tuple).t_data).t_infomask =
        ((*(*tuple).t_data).t_infomask as c_int | HEAP_XMAX_INVALID) as uint16;

    /*
     * Since VACUUM does not process sequences, we have to force the tuple to
     * have xmin = FrozenTransactionId now.  Otherwise it would become
     * invisible to SELECTs after 2G transactions.  It is okay to do this
     * because if the current transaction aborts, no other xact will ever
     * examine the sequence tuple anyway.
     *
     * Don't need to unset HEAP_IS_DATUM, it's part of HEAP_XACT_MASK, cleared
     * above.
     */
    HeapTupleHeaderSetXmin((*tuple).t_data, FrozenTransactionId);
    HeapTupleHeaderSetXminFrozen((*tuple).t_data);
    HeapTupleHeaderSetCmin((*tuple).t_data, FirstCommandId);
    HeapTupleHeaderSetXmax((*tuple).t_data, InvalidTransactionId);
    ItemPointerSet(&raw mut (*(*tuple).t_data).t_ctid, 0, FirstOffsetNumber);

    /* check the comment above nextval_internal()'s equivalent call. */
    if RelationNeedsWAL(rel) {
        GetTopTransactionId();
    }

    START_CRIT_SECTION();

    MarkBufferDirty(buf);

    offnum = PageAddItem(
        page,
        (*tuple).t_data as *const c_void,
        (*tuple).t_len as Size,
        InvalidOffsetNumber,
        false,
        false,
    );
    if offnum != FirstOffsetNumber {
        elog!(ERROR, "failed to add sequence tuple to page");
    }

    /* XLOG stuff */
    if RelationNeedsWAL(rel) || forkNum == INIT_FORKNUM {
        let mut xlrec = MaybeUninit::<xl_seq_rec>::uninit();
        let recptr: XLogRecPtr;

        XLogBeginInsert();
        XLogRegisterBuffer(0, buf, REGBUF_WILL_INIT as uint8);

        (*xlrec.as_mut_ptr()).locator = (*rel).rd_locator;

        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_seq_rec>() as uint32,
        );
        XLogRegisterData((*tuple).t_data as *const c_void, (*tuple).t_len);

        recptr = XLogInsert(RM_SEQ_ID as RmgrId, XLOG_SEQ_LOG as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(buf);
}

/*
 * AlterSequence
 *
 * Modify the definition of a sequence relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSequence(
    pstate: *mut ParseState,
    stmt: *mut AlterSeqStmt,
) -> ObjectAddress {
    pg_func!(AlterSequence);
    let relid: Oid;
    /* uninitialized in the C; init_sequence() sets both */
    let mut elm: SeqTable = null_mut();
    let mut seqrel: Relation = null_mut();
    /* uninitialized in the C; read_seq_tuple() sets it */
    let mut buf: Buffer = 0;
    /* read_seq_tuple() sets t_data and t_len only */
    let mut datatuple = MaybeUninit::<HeapTupleData>::uninit();
    let seqform: Form_pg_sequence;
    let newdataform: Form_pg_sequence_data;
    /* uninitialized in the C; init_params() sets both */
    let mut need_seq_rewrite: bool = false;
    let mut owned_by: *mut List = null_mut();
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let rel: Relation;
    let seqtuple: HeapTuple;
    let mut reset_state: bool = false;
    let mut is_called: bool;
    let mut last_value: int64;
    let newdatatuple: HeapTuple;

    /* Open and lock sequence, and check for ownership along the way. */
    relid = RangeVarGetRelidExtended(
        (*stmt).sequence,
        ShareRowExclusiveLock,
        (if (*stmt).missing_ok {
            RVR_MISSING_OK as c_int
        } else {
            0
        }) as uint32,
        Some(RangeVarCallbackOwnsRelation),
        null_mut(),
    );
    if relid == InvalidOid {
        ereport!(
            NOTICE,
            errmsg!(
                "relation \"%s\" does not exist, skipping",
                (*(*stmt).sequence).relname
            )
        );
        return InvalidObjectAddress;
    }

    init_sequence(relid, &raw mut elm, &raw mut seqrel);

    rel = table_open(SequenceRelationId as Oid, RowExclusiveLock);
    seqtuple = SearchSysCacheCopy1(SEQRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(seqtuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", relid);
    }

    seqform = GETSTRUCT(seqtuple) as Form_pg_sequence;

    /* lock page buffer and read tuple into new sequence structure */
    let _ = read_seq_tuple(seqrel, &raw mut buf, datatuple.as_mut_ptr());

    /* copy the existing sequence data tuple, so it can be modified locally */
    newdatatuple = heap_copytuple(datatuple.as_mut_ptr());
    newdataform = GETSTRUCT(newdatatuple) as Form_pg_sequence_data;
    last_value = (*newdataform).last_value;
    is_called = (*newdataform).is_called;

    UnlockReleaseBuffer(buf);

    /* Check and set new values */
    init_params(
        pstate,
        (*stmt).options,
        (*stmt).for_identity,
        false,
        seqform,
        &raw mut last_value,
        &raw mut reset_state,
        &raw mut is_called,
        &raw mut need_seq_rewrite,
        &raw mut owned_by,
    );

    /* If needed, rewrite the sequence relation itself */
    if need_seq_rewrite {
        /* check the comment above nextval_internal()'s equivalent call. */
        if RelationNeedsWAL(seqrel) {
            GetTopTransactionId();
        }

        /*
         * Create a new storage file for the sequence, making the state
         * changes transactional.
         */
        RelationSetNewRelfilenumber(seqrel, (*(*seqrel).rd_rel).relpersistence);

        /*
         * Ensure sequence's relfrozenxid is at 0, since it won't contain any
         * unfrozen XIDs.  Same with relminmxid, since a sequence will never
         * contain multixacts.
         */
        Assert!((*(*seqrel).rd_rel).relfrozenxid == InvalidTransactionId);
        Assert!((*(*seqrel).rd_rel).relminmxid == InvalidMultiXactId);

        /*
         * Insert the modified tuple into the new storage file.
         */
        (*newdataform).last_value = last_value;
        (*newdataform).is_called = is_called;
        if reset_state {
            (*newdataform).log_cnt = 0;
        }
        fill_seq_with_data(seqrel, newdatatuple);
    }

    /* Clear local cache so that we don't think we have cached numbers */
    /* Note that we do not change the currval() state */
    (*elm).cached = (*elm).last;

    /* process OWNED BY if given */
    if !owned_by.is_null() {
        process_owned_by(seqrel, owned_by, (*stmt).for_identity);
    }

    /* update the pg_sequence tuple (we could skip this in some cases...) */
    CatalogTupleUpdate(rel, &raw const (*seqtuple).t_self, seqtuple);

    InvokeObjectPostAlterHook(RelationRelationId as Oid, relid, 0);

    ObjectAddressSet(&raw mut address, RelationRelationId as Oid, relid);

    table_close(rel, RowExclusiveLock);
    sequence_close(seqrel, NoLock);

    address
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SequenceChangePersistence(relid: Oid, newrelpersistence: c_char) {
    /* uninitialized in the C; init_sequence() sets both */
    let mut elm: SeqTable = null_mut();
    let mut seqrel: Relation = null_mut();
    /* uninitialized in the C; read_seq_tuple() sets it */
    let mut buf: Buffer = 0;
    /* read_seq_tuple() sets t_data and t_len only */
    let mut seqdatatuple = MaybeUninit::<HeapTupleData>::uninit();

    /*
     * ALTER SEQUENCE acquires this lock earlier.  If we're processing an
     * owned sequence for ALTER TABLE, lock now.  Without the lock, we'd
     * discard increments from nextval() calls (in other sessions) between
     * this function's buffer unlock and this transaction's commit.
     */
    LockRelationOid(relid, AccessExclusiveLock);
    init_sequence(relid, &raw mut elm, &raw mut seqrel);

    /* check the comment above nextval_internal()'s equivalent call. */
    if RelationNeedsWAL(seqrel) {
        GetTopTransactionId();
    }

    let _ = read_seq_tuple(seqrel, &raw mut buf, seqdatatuple.as_mut_ptr());
    RelationSetNewRelfilenumber(seqrel, newrelpersistence);
    fill_seq_with_data(seqrel, seqdatatuple.as_mut_ptr());
    UnlockReleaseBuffer(buf);

    sequence_close(seqrel, NoLock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteSequenceTuple(relid: Oid) {
    pg_func!(DeleteSequenceTuple);
    let rel: Relation;
    let tuple: HeapTuple;

    rel = table_open(SequenceRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCache1(SEQRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", relid);
    }

    CatalogTupleDelete(rel, &raw const (*tuple).t_self);

    ReleaseSysCache(tuple);
    table_close(rel, RowExclusiveLock);
}

/*
 * Note: nextval with a text argument is no longer exported as a pg_proc
 * entry, but we keep it around to ease porting of C code that may have
 * called the function directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nextval(fcinfo: FunctionCallInfo) -> Datum {
    let seqin: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let sequence: *mut RangeVar;
    let relid: Oid;

    sequence = makeRangeVarFromNameList(textToQualifiedNameList(seqin));

    /*
     * XXX: This is not safe in the presence of concurrent DDL, but acquiring
     * a lock here is more expensive than letting nextval_internal do it,
     * since the latter maintains a cache that keeps us from hitting the lock
     * manager more than once per transaction.  It's not clear whether the
     * performance penalty is material in practice, but for now, we do it this
     * way.
     */
    relid = RangeVarGetRelid(sequence, NoLock, false);

    Int64GetDatum(nextval_internal(relid, true))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nextval_oid(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);

    Int64GetDatum(nextval_internal(relid, true))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nextval_internal(relid: Oid, check_permissions: bool) -> int64 {
    pg_func!(nextval_internal);
    /* uninitialized in the C; init_sequence() sets both */
    let mut elm: SeqTable = null_mut();
    let mut seqrel: Relation = null_mut();
    /* uninitialized in the C; read_seq_tuple() sets it */
    let mut buf: Buffer = 0;
    let page: Page;
    let pgstuple: HeapTuple;
    let pgsform: Form_pg_sequence;
    /* read_seq_tuple() sets t_data and t_len only */
    let mut seqdatatuple = MaybeUninit::<HeapTupleData>::uninit();
    let seq: Form_pg_sequence_data;
    let incby: int64;
    let maxv: int64;
    let minv: int64;
    let cache: int64;
    let mut log: int64;
    let mut fetch: int64;
    let mut last: int64;
    let mut result: int64;
    let mut next: int64;
    let mut rescnt: int64 = 0;
    let cycle: bool;
    let mut logit: bool = false;

    /* open and lock sequence */
    init_sequence(relid, &raw mut elm, &raw mut seqrel);

    if check_permissions
        && pg_class_aclcheck(
            (*elm).relid,
            GetUserId(),
            (ACL_USAGE | ACL_UPDATE) as AclMode,
        ) != ACLCHECK_OK
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied for sequence %s",
                RelationGetRelationName(seqrel)
            )
        );
    }

    /* read-only transactions may only modify temp sequences */
    if !(*seqrel).rd_islocaltemp {
        PreventCommandIfReadOnly(c"nextval()".as_ptr());
    }

    /*
     * Forbid this during parallel operation because, to make it work, the
     * cooperating backends would need to share the backend-local cached
     * sequence information.  Currently, we don't support that.
     */
    PreventCommandIfParallelMode(c"nextval()".as_ptr());

    if (*elm).last != (*elm).cached {
        /* some numbers were cached */
        Assert!((*elm).last_valid);
        Assert!((*elm).increment != 0);
        (*elm).last = (*elm).last.wrapping_add((*elm).increment);
        sequence_close(seqrel, NoLock);
        last_used_seq = elm;
        return (*elm).last;
    }

    pgstuple = SearchSysCache1(SEQRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(pgstuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", relid);
    }
    pgsform = GETSTRUCT(pgstuple) as Form_pg_sequence;
    incby = (*pgsform).seqincrement;
    maxv = (*pgsform).seqmax;
    minv = (*pgsform).seqmin;
    cache = (*pgsform).seqcache;
    cycle = (*pgsform).seqcycle;
    ReleaseSysCache(pgstuple);

    /* lock page buffer and read tuple */
    seq = read_seq_tuple(seqrel, &raw mut buf, seqdatatuple.as_mut_ptr());
    page = BufferGetPage(buf);

    result = (*seq).last_value;
    next = result;
    last = next;
    fetch = cache;
    log = (*seq).log_cnt;

    if !(*seq).is_called {
        rescnt = rescnt.wrapping_add(1); /* return last_value if not is_called */
        fetch = fetch.wrapping_sub(1);
    }

    /*
     * Decide whether we should emit a WAL log record.  If so, force up the
     * fetch count to grab SEQ_LOG_VALS more values than we actually need to
     * cache.  (These will then be usable without logging.)
     *
     * If this is the first nextval after a checkpoint, we must force a new
     * WAL record to be written anyway, else replay starting from the
     * checkpoint would fail to advance the sequence past the logged values.
     * In this case we may as well fetch extra values.
     */
    if log < fetch || !(*seq).is_called {
        /* forced log to satisfy local demand for values */
        log = fetch.wrapping_add(SEQ_LOG_VALS as int64);
        fetch = log;
        logit = true;
    } else {
        let redoptr: XLogRecPtr = GetRedoRecPtr();

        if PageGetLSN(page) <= redoptr {
            /* last update of seq was before checkpoint */
            log = fetch.wrapping_add(SEQ_LOG_VALS as int64);
            fetch = log;
            logit = true;
        }
    }

    while fetch != 0 {
        /* try to fetch cache [+ log ] numbers */
        /*
         * Check MAXVALUE for ascending sequences and MINVALUE for descending
         * sequences
         */
        if incby > 0 {
            /* ascending sequence */
            if (maxv >= 0 && next > maxv.wrapping_sub(incby))
                || (maxv < 0 && next.wrapping_add(incby) > maxv)
            {
                if rescnt > 0 {
                    break; /* stop fetching */
                }
                if !cycle {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SEQUENCE_GENERATOR_LIMIT_EXCEEDED),
                        errmsg!(
                            "nextval: reached maximum value of sequence \"%s\" (%lld)",
                            RelationGetRelationName(seqrel),
                            maxv
                        )
                    );
                }
                next = minv;
            } else {
                next = next.wrapping_add(incby);
            }
        } else {
            /* descending sequence */
            if (minv < 0 && next < minv.wrapping_sub(incby))
                || (minv >= 0 && next.wrapping_add(incby) < minv)
            {
                if rescnt > 0 {
                    break; /* stop fetching */
                }
                if !cycle {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SEQUENCE_GENERATOR_LIMIT_EXCEEDED),
                        errmsg!(
                            "nextval: reached minimum value of sequence \"%s\" (%lld)",
                            RelationGetRelationName(seqrel),
                            minv
                        )
                    );
                }
                next = maxv;
            } else {
                next = next.wrapping_add(incby);
            }
        }
        fetch = fetch.wrapping_sub(1);
        if rescnt < cache {
            log = log.wrapping_sub(1);
            rescnt = rescnt.wrapping_add(1);
            last = next;
            if rescnt == 1 {
                /* if it's first result - */
                result = next; /* it's what to return */
            }
        }
    }

    log = log.wrapping_sub(fetch); /* adjust for any unfetched numbers */
    Assert!(log >= 0);

    /* save info in local cache */
    (*elm).increment = incby;
    (*elm).last = result; /* last returned number */
    (*elm).cached = last; /* last fetched number */
    (*elm).last_valid = true;

    last_used_seq = elm;

    /*
     * If something needs to be WAL logged, acquire an xid, so this
     * transaction's commit will trigger a WAL flush and wait for syncrep.
     * It's sufficient to ensure the toplevel transaction has an xid, no need
     * to assign xids subxacts, that'll already trigger an appropriate wait.
     * (Have to do that here, so we're outside the critical section)
     */
    if logit && RelationNeedsWAL(seqrel) {
        GetTopTransactionId();
    }

    /* ready to change the on-disk (or really, in-buffer) tuple */
    START_CRIT_SECTION();

    /*
     * We must mark the buffer dirty before doing XLogInsert(); see notes in
     * SyncOneBuffer().  However, we don't apply the desired changes just yet.
     * This looks like a violation of the buffer update protocol, but it is in
     * fact safe because we hold exclusive lock on the buffer.  Any other
     * process, including a checkpoint, that tries to examine the buffer
     * contents will block until we release the lock, and then will see the
     * final state that we install below.
     */
    MarkBufferDirty(buf);

    /* XLOG stuff */
    if logit && RelationNeedsWAL(seqrel) {
        let mut xlrec = MaybeUninit::<xl_seq_rec>::uninit();
        let recptr: XLogRecPtr;

        /*
         * We don't log the current state of the tuple, but rather the state
         * as it would appear after "log" more fetches.  This lets us skip
         * that many future WAL records, at the cost that we lose those
         * sequence values if we crash.
         */
        XLogBeginInsert();
        XLogRegisterBuffer(0, buf, REGBUF_WILL_INIT as uint8);

        /* set values that will be saved in xlog */
        (*seq).last_value = next;
        (*seq).is_called = true;
        (*seq).log_cnt = 0;

        (*xlrec.as_mut_ptr()).locator = (*seqrel).rd_locator;

        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_seq_rec>() as uint32,
        );
        XLogRegisterData(
            (*seqdatatuple.as_ptr()).t_data as *const c_void,
            (*seqdatatuple.as_ptr()).t_len,
        );

        recptr = XLogInsert(RM_SEQ_ID as RmgrId, XLOG_SEQ_LOG as uint8);

        PageSetLSN(page, recptr);
    }

    /* Now update sequence tuple to the intended final state */
    (*seq).last_value = last; /* last fetched number */
    (*seq).is_called = true;
    (*seq).log_cnt = log; /* how much is logged */

    END_CRIT_SECTION();

    UnlockReleaseBuffer(buf);

    sequence_close(seqrel, NoLock);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn currval_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(currval_oid);
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: int64;
    /* uninitialized in the C; init_sequence() sets both */
    let mut elm: SeqTable = null_mut();
    let mut seqrel: Relation = null_mut();

    /* open and lock sequence */
    init_sequence(relid, &raw mut elm, &raw mut seqrel);

    if pg_class_aclcheck(
        (*elm).relid,
        GetUserId(),
        (ACL_SELECT | ACL_USAGE) as AclMode,
    ) != ACLCHECK_OK
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied for sequence %s",
                RelationGetRelationName(seqrel)
            )
        );
    }

    if !(*elm).last_valid {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "currval of sequence \"%s\" is not yet defined in this session",
                RelationGetRelationName(seqrel)
            )
        );
    }

    result = (*elm).last;

    sequence_close(seqrel, NoLock);

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lastval(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(lastval);
    let seqrel: Relation;
    let result: int64;

    if last_used_seq.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("lastval is not yet defined in this session")
        );
    }

    /* Someone may have dropped the sequence since the last nextval() */
    if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum((*last_used_seq).relid)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("lastval is not yet defined in this session")
        );
    }

    seqrel = lock_and_open_sequence(last_used_seq);

    /* nextval() must have already been called for this sequence */
    Assert!((*last_used_seq).last_valid);

    if pg_class_aclcheck(
        (*last_used_seq).relid,
        GetUserId(),
        (ACL_SELECT | ACL_USAGE) as AclMode,
    ) != ACLCHECK_OK
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied for sequence %s",
                RelationGetRelationName(seqrel)
            )
        );
    }

    result = (*last_used_seq).last;
    sequence_close(seqrel, NoLock);

    Int64GetDatum(result)
}

/*
 * Main internal procedure that handles 2 & 3 arg forms of SETVAL.
 *
 * Note that the 3 arg version (which sets the is_called flag) is
 * only for use in pg_dump, and setting the is_called flag may not
 * work if multiple users are attached to the database and referencing
 * the sequence (unlikely if pg_dump is restoring it).
 *
 * It is necessary to have the 3 arg version so that pg_dump can
 * restore the state of a sequence exactly during data-only restores -
 * it is the only way to clear the is_called flag in an existing
 * sequence.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetSequence(relid: Oid, next: int64, iscalled: bool) {
    pg_func!(SetSequence);
    /* uninitialized in the C; init_sequence() sets both */
    let mut elm: SeqTable = null_mut();
    let mut seqrel: Relation = null_mut();
    /* uninitialized in the C; read_seq_tuple() sets it */
    let mut buf: Buffer = 0;
    /* read_seq_tuple() sets t_data and t_len only */
    let mut seqdatatuple = MaybeUninit::<HeapTupleData>::uninit();
    let seq: Form_pg_sequence_data;
    let pgstuple: HeapTuple;
    let pgsform: Form_pg_sequence;
    let maxv: int64;
    let minv: int64;

    /* open and lock sequence */
    init_sequence(relid, &raw mut elm, &raw mut seqrel);

    if pg_class_aclcheck((*elm).relid, GetUserId(), ACL_UPDATE as AclMode) != ACLCHECK_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied for sequence %s",
                RelationGetRelationName(seqrel)
            )
        );
    }

    pgstuple = SearchSysCache1(SEQRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(pgstuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", relid);
    }
    pgsform = GETSTRUCT(pgstuple) as Form_pg_sequence;
    maxv = (*pgsform).seqmax;
    minv = (*pgsform).seqmin;
    ReleaseSysCache(pgstuple);

    /* read-only transactions may only modify temp sequences */
    if !(*seqrel).rd_islocaltemp {
        PreventCommandIfReadOnly(c"setval()".as_ptr());
    }

    /*
     * Forbid this during parallel operation because, to make it work, the
     * cooperating backends would need to share the backend-local cached
     * sequence information.  Currently, we don't support that.
     */
    PreventCommandIfParallelMode(c"setval()".as_ptr());

    /* lock page buffer and read tuple */
    seq = read_seq_tuple(seqrel, &raw mut buf, seqdatatuple.as_mut_ptr());

    if (next < minv) || (next > maxv) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!(
                "setval: value %lld is out of bounds for sequence \"%s\" (%lld..%lld)",
                next,
                RelationGetRelationName(seqrel),
                minv,
                maxv
            )
        );
    }

    /* Set the currval() state only if iscalled = true */
    if iscalled {
        (*elm).last = next; /* last returned number */
        (*elm).last_valid = true;
    }

    /* In any case, forget any future cached numbers */
    (*elm).cached = (*elm).last;

    /* check the comment above nextval_internal()'s equivalent call. */
    if RelationNeedsWAL(seqrel) {
        GetTopTransactionId();
    }

    /* ready to change the on-disk (or really, in-buffer) tuple */
    START_CRIT_SECTION();

    (*seq).last_value = next; /* last fetched number */
    (*seq).is_called = iscalled;
    (*seq).log_cnt = 0;

    MarkBufferDirty(buf);

    /* XLOG stuff */
    if RelationNeedsWAL(seqrel) {
        let mut xlrec = MaybeUninit::<xl_seq_rec>::uninit();
        let recptr: XLogRecPtr;
        let page: Page = BufferGetPage(buf);

        XLogBeginInsert();
        XLogRegisterBuffer(0, buf, REGBUF_WILL_INIT as uint8);

        (*xlrec.as_mut_ptr()).locator = (*seqrel).rd_locator;
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_seq_rec>() as uint32,
        );
        XLogRegisterData(
            (*seqdatatuple.as_ptr()).t_data as *const c_void,
            (*seqdatatuple.as_ptr()).t_len,
        );

        recptr = XLogInsert(RM_SEQ_ID as RmgrId, XLOG_SEQ_LOG as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(buf);

    sequence_close(seqrel, NoLock);
}

/*
 * Implement the 2 arg setval procedure.
 * See SetSequence for discussion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setval_oid(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let next: int64 = PG_GETARG_INT64(fcinfo, 1);

    SetSequence(relid, next, true);

    Int64GetDatum(next)
}

/*
 * Implement the 3 arg setval procedure.
 * See SetSequence for discussion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setval3_oid(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let next: int64 = PG_GETARG_INT64(fcinfo, 1);
    let iscalled: bool = PG_GETARG_BOOL(fcinfo, 2);

    SetSequence(relid, next, iscalled);

    Int64GetDatum(next)
}

/*
 * Open the sequence and acquire lock if needed
 *
 * If we haven't touched the sequence already in this transaction,
 * we need to acquire a lock.  We arrange for the lock to
 * be owned by the top transaction, so that we don't need to do it
 * more than once per xact.
 */
unsafe fn lock_and_open_sequence(seq: SeqTable) -> Relation {
    let thislxid: LocalTransactionId = (*MyProc).vxid.lxid;

    /* Get the lock if not already held in this xact */
    if (*seq).lxid != thislxid {
        let currentOwner: ResourceOwner;

        currentOwner = CurrentResourceOwner;
        CurrentResourceOwner = TopTransactionResourceOwner;

        LockRelationOid((*seq).relid, RowExclusiveLock);

        CurrentResourceOwner = currentOwner;

        /* Flag that we have a lock in the current xact */
        (*seq).lxid = thislxid;
    }

    /* We now know we have the lock, and can safely open the rel */
    sequence_open((*seq).relid, NoLock)
}

/*
 * Creates the hash table for storing sequence data
 */
unsafe fn create_seq_hashtable() {
    /* uninitialized in the C; hash_create() reads only what the flags name */
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<SeqTableData>();

    seqhashtab = hash_create(
        c"Sequence values".as_ptr(),
        16,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );
}

/*
 * Given a relation OID, open and lock the sequence.  p_elm and p_rel are
 * output parameters.
 */
unsafe fn init_sequence(relid: Oid, p_elm: *mut SeqTable, p_rel: *mut Relation) {
    let elm: SeqTable;
    let seqrel: Relation;
    /* uninitialized in the C; hash_search() sets it */
    let mut found: bool = false;

    /* Find or create a hash table entry for this sequence */
    if seqhashtab.is_null() {
        create_seq_hashtable();
    }

    elm = hash_search(
        seqhashtab,
        &raw const relid as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as SeqTable;

    /*
     * Initialize the new hash table entry if it did not exist already.
     *
     * NOTE: seqhashtab entries are stored for the life of a backend (unless
     * explicitly discarded with DISCARD). If the sequence itself is deleted
     * then the entry becomes wasted memory, but it's small enough that this
     * should not matter.
     */
    if !found {
        /* relid already filled in */
        (*elm).filenumber = InvalidRelFileNumber;
        (*elm).lxid = InvalidLocalTransactionId as LocalTransactionId;
        (*elm).last_valid = false;
        /* elm->last = elm->cached = 0; */
        (*elm).cached = 0;
        (*elm).last = (*elm).cached;
    }

    /*
     * Open the sequence relation.
     */
    seqrel = lock_and_open_sequence(elm);

    /*
     * If the sequence has been transactionally replaced since we last saw it,
     * discard any cached-but-unissued values.  We do not touch the currval()
     * state, however.
     */
    if (*(*seqrel).rd_rel).relfilenode != (*elm).filenumber {
        (*elm).filenumber = (*(*seqrel).rd_rel).relfilenode;
        (*elm).cached = (*elm).last;
    }

    /* Return results */
    *p_elm = elm;
    *p_rel = seqrel;
}

/*
 * Given an opened sequence relation, lock the page buffer and find the tuple
 *
 * *buf receives the reference to the pinned-and-ex-locked buffer
 * *seqdatatuple receives the reference to the sequence tuple proper
 *		(this arg should point to a local variable of type HeapTupleData)
 *
 * Function's return value points to the data payload of the tuple
 */
unsafe fn read_seq_tuple(
    rel: Relation,
    buf: *mut Buffer,
    seqdatatuple: HeapTuple,
) -> Form_pg_sequence_data {
    pg_func!(read_seq_tuple);
    let page: Page;
    let lp: ItemId;
    let sm: *mut sequence_magic;
    let seq: Form_pg_sequence_data;

    *buf = ReadBuffer(rel, 0);
    LockBuffer(*buf, BUFFER_LOCK_EXCLUSIVE);

    page = BufferGetPage(*buf);
    sm = PageGetSpecialPointer(page) as *mut sequence_magic;

    if (*sm).magic != SEQ_MAGIC as uint32 {
        elog!(
            ERROR,
            "bad magic number in sequence \"%s\": %08X",
            RelationGetRelationName(rel),
            (*sm).magic as c_uint
        );
    }

    lp = PageGetItemId(page, FirstOffsetNumber);
    Assert!(ItemIdIsNormal(lp));

    /* Note we currently only bother to set these two fields of *seqdatatuple */
    (*seqdatatuple).t_data = PageGetItem(page, lp) as HeapTupleHeader;
    (*seqdatatuple).t_len = ItemIdGetLength(lp) as uint32;

    /*
     * Previous releases of Postgres neglected to prevent SELECT FOR UPDATE on
     * a sequence, which would leave a non-frozen XID in the sequence tuple's
     * xmax, which eventually leads to clog access failures or worse. If we
     * see this has happened, clean up after it.  We treat this like a hint
     * bit update, ie, don't bother to WAL-log it, since we can certainly do
     * this again if the update gets lost.
     */
    Assert!(((*(*seqdatatuple).t_data).t_infomask as c_int & HEAP_XMAX_IS_MULTI) == 0);
    if HeapTupleHeaderGetRawXmax((*seqdatatuple).t_data) != InvalidTransactionId {
        HeapTupleHeaderSetXmax((*seqdatatuple).t_data, InvalidTransactionId);
        (*(*seqdatatuple).t_data).t_infomask =
            ((*(*seqdatatuple).t_data).t_infomask as c_int & !HEAP_XMAX_COMMITTED) as uint16;
        (*(*seqdatatuple).t_data).t_infomask =
            ((*(*seqdatatuple).t_data).t_infomask as c_int | HEAP_XMAX_INVALID) as uint16;
        MarkBufferDirtyHint(*buf, true);
    }

    seq = GETSTRUCT(seqdatatuple) as Form_pg_sequence_data;

    seq
}

/*
 * init_params: process the options list of CREATE or ALTER SEQUENCE, and
 * store the values into appropriate fields of seqform, for changes that go
 * into the pg_sequence catalog, and fields for changes to the sequence
 * relation itself (*is_called, *last_value and *reset_state).  Set
 * *need_seq_rewrite to true if we changed any parameters that require
 * rewriting the sequence's relation (interesting for ALTER SEQUENCE).  Also
 * set *owned_by to any OWNED BY option, or to NIL if there is none.  Set
 * *reset_state to true if the internal state of the sequence needs to be
 * reset, affecting future nextval() calls, for example with WAL logging.
 *
 * If isInit is true, fill any unspecified options with default values;
 * otherwise, do not change existing options that aren't explicitly overridden.
 *
 * Note: we force a sequence rewrite whenever we change parameters that affect
 * generation of future sequence values, even if the metadata per se is not
 * changed.  This allows ALTER SEQUENCE to behave transactionally.  Currently,
 * the only option that doesn't cause that is OWNED BY.  It's *necessary* for
 * ALTER SEQUENCE OWNED BY to not rewrite the sequence, because that would
 * break pg_upgrade by causing unwanted changes in the sequence's
 * relfilenumber.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn init_params(
    pstate: *mut ParseState,
    options: *mut List,
    for_identity: bool,
    isInit: bool,
    seqform: Form_pg_sequence,
    last_value: *mut int64,
    reset_state: *mut bool,
    is_called: *mut bool,
    need_seq_rewrite: *mut bool,
    owned_by: *mut *mut List,
) {
    pg_func!(init_params);
    let mut as_type: *mut DefElem = null_mut();
    let mut start_value: *mut DefElem = null_mut();
    let mut restart_value: *mut DefElem = null_mut();
    let mut increment_by: *mut DefElem = null_mut();
    let mut max_value: *mut DefElem = null_mut();
    let mut min_value: *mut DefElem = null_mut();
    let mut cache_value: *mut DefElem = null_mut();
    let mut is_cycled: *mut DefElem = null_mut();
    let mut option: *mut ListCell;
    let mut reset_max_value: bool = false;
    let mut reset_min_value: bool = false;

    *need_seq_rewrite = false;
    *owned_by = NIL;

    foreach!(option, options, {
        let defel: *mut DefElem = *lfirst(option) as *mut DefElem;

        if strcmp((*defel).defname, c"as".as_ptr()) == 0 {
            if !as_type.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            as_type = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"increment".as_ptr()) == 0 {
            if !increment_by.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            increment_by = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"start".as_ptr()) == 0 {
            if !start_value.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            start_value = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"restart".as_ptr()) == 0 {
            if !restart_value.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            restart_value = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"maxvalue".as_ptr()) == 0 {
            if !max_value.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            max_value = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"minvalue".as_ptr()) == 0 {
            if !min_value.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            min_value = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"cache".as_ptr()) == 0 {
            if !cache_value.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            cache_value = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"cycle".as_ptr()) == 0 {
            if !is_cycled.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            is_cycled = defel;
            *need_seq_rewrite = true;
        } else if strcmp((*defel).defname, c"owned_by".as_ptr()) == 0 {
            if !(*owned_by).is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            *owned_by = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"sequence_name".as_ptr()) == 0 {
            /*
             * The parser allows this, but it is only for identity columns, in
             * which case it is filtered out in parse_utilcmd.c.  We only get
             * here if someone puts it into a CREATE SEQUENCE, where it'd be
             * redundant.  (The same is true for the equally-nonstandard
             * LOGGED and UNLOGGED options, but for those, the default error
             * below seems sufficient.)
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("invalid sequence option SEQUENCE NAME"),
                parser_errposition(pstate, (*defel).location)
            );
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    /*
     * We must reset the state of the sequence when isInit or when changing
     * any parameters that would affect future nextval allocations.
     */
    if isInit {
        *reset_state = true;
    }

    /* AS type */
    if !as_type.is_null() {
        let newtypid: Oid = typenameTypeId(pstate, defGetTypeName(as_type));

        if newtypid != INT2OID as Oid && newtypid != INT4OID as Oid && newtypid != INT8OID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                if for_identity {
                    errmsg!("identity column type must be smallint, integer, or bigint")
                } else {
                    errmsg!("sequence type must be smallint, integer, or bigint")
                }
            );
        }

        if !isInit {
            /*
             * When changing type and the old sequence min/max values were the
             * min/max of the old type, adjust sequence min/max values to
             * min/max of new type.  (Otherwise, the user chose explicit
             * min/max values, which we'll leave alone.)
             */
            if ((*seqform).seqtypid == INT2OID as Oid && (*seqform).seqmax == PG_INT16_MAX as int64)
                || ((*seqform).seqtypid == INT4OID as Oid
                    && (*seqform).seqmax == PG_INT32_MAX as int64)
                || ((*seqform).seqtypid == INT8OID as Oid && (*seqform).seqmax == PG_INT64_MAX)
            {
                reset_max_value = true;
            }
            if ((*seqform).seqtypid == INT2OID as Oid && (*seqform).seqmin == PG_INT16_MIN as int64)
                || ((*seqform).seqtypid == INT4OID as Oid
                    && (*seqform).seqmin == PG_INT32_MIN as int64)
                || ((*seqform).seqtypid == INT8OID as Oid && (*seqform).seqmin == PG_INT64_MIN)
            {
                reset_min_value = true;
            }
        }

        (*seqform).seqtypid = newtypid;
    } else if isInit {
        (*seqform).seqtypid = INT8OID as Oid;
    }

    /* INCREMENT BY */
    if !increment_by.is_null() {
        (*seqform).seqincrement = defGetInt64(increment_by);
        if (*seqform).seqincrement == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("INCREMENT must not be zero")
            );
        }
        *reset_state = true;
    } else if isInit {
        (*seqform).seqincrement = 1;
    }

    /* CYCLE */
    if !is_cycled.is_null() {
        (*seqform).seqcycle = boolVal((*is_cycled).arg);
        Assert!(BoolIsValid((*seqform).seqcycle));
        *reset_state = true;
    } else if isInit {
        (*seqform).seqcycle = false;
    }

    /* MAXVALUE (null arg means NO MAXVALUE) */
    if !max_value.is_null() && !(*max_value).arg.is_null() {
        (*seqform).seqmax = defGetInt64(max_value);
        *reset_state = true;
    } else if isInit || !max_value.is_null() || reset_max_value {
        if (*seqform).seqincrement > 0 || reset_max_value {
            /* ascending seq */
            if (*seqform).seqtypid == INT2OID as Oid {
                (*seqform).seqmax = PG_INT16_MAX as int64;
            } else if (*seqform).seqtypid == INT4OID as Oid {
                (*seqform).seqmax = PG_INT32_MAX as int64;
            } else {
                (*seqform).seqmax = PG_INT64_MAX;
            }
        } else {
            (*seqform).seqmax = -1; /* descending seq */
        }
        *reset_state = true;
    }

    /* Validate maximum value.  No need to check INT8 as seqmax is an int64 */
    if ((*seqform).seqtypid == INT2OID as Oid
        && ((*seqform).seqmax < PG_INT16_MIN as int64 || (*seqform).seqmax > PG_INT16_MAX as int64))
        || ((*seqform).seqtypid == INT4OID as Oid
            && ((*seqform).seqmax < PG_INT32_MIN as int64
                || (*seqform).seqmax > PG_INT32_MAX as int64))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "MAXVALUE (%lld) is out of range for sequence data type %s",
                (*seqform).seqmax,
                format_type_be((*seqform).seqtypid)
            )
        );
    }

    /* MINVALUE (null arg means NO MINVALUE) */
    if !min_value.is_null() && !(*min_value).arg.is_null() {
        (*seqform).seqmin = defGetInt64(min_value);
        *reset_state = true;
    } else if isInit || !min_value.is_null() || reset_min_value {
        if (*seqform).seqincrement < 0 || reset_min_value {
            /* descending seq */
            if (*seqform).seqtypid == INT2OID as Oid {
                (*seqform).seqmin = PG_INT16_MIN as int64;
            } else if (*seqform).seqtypid == INT4OID as Oid {
                (*seqform).seqmin = PG_INT32_MIN as int64;
            } else {
                (*seqform).seqmin = PG_INT64_MIN;
            }
        } else {
            (*seqform).seqmin = 1; /* ascending seq */
        }
        *reset_state = true;
    }

    /* Validate minimum value.  No need to check INT8 as seqmin is an int64 */
    if ((*seqform).seqtypid == INT2OID as Oid
        && ((*seqform).seqmin < PG_INT16_MIN as int64 || (*seqform).seqmin > PG_INT16_MAX as int64))
        || ((*seqform).seqtypid == INT4OID as Oid
            && ((*seqform).seqmin < PG_INT32_MIN as int64
                || (*seqform).seqmin > PG_INT32_MAX as int64))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "MINVALUE (%lld) is out of range for sequence data type %s",
                (*seqform).seqmin,
                format_type_be((*seqform).seqtypid)
            )
        );
    }

    /* crosscheck min/max */
    if (*seqform).seqmin >= (*seqform).seqmax {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "MINVALUE (%lld) must be less than MAXVALUE (%lld)",
                (*seqform).seqmin,
                (*seqform).seqmax
            )
        );
    }

    /* START WITH */
    if !start_value.is_null() {
        (*seqform).seqstart = defGetInt64(start_value);
    } else if isInit {
        if (*seqform).seqincrement > 0 {
            (*seqform).seqstart = (*seqform).seqmin; /* ascending seq */
        } else {
            (*seqform).seqstart = (*seqform).seqmax; /* descending seq */
        }
    }

    /* crosscheck START */
    if (*seqform).seqstart < (*seqform).seqmin {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "START value (%lld) cannot be less than MINVALUE (%lld)",
                (*seqform).seqstart,
                (*seqform).seqmin
            )
        );
    }
    if (*seqform).seqstart > (*seqform).seqmax {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "START value (%lld) cannot be greater than MAXVALUE (%lld)",
                (*seqform).seqstart,
                (*seqform).seqmax
            )
        );
    }

    /* RESTART [WITH] */
    if !restart_value.is_null() {
        if !(*restart_value).arg.is_null() {
            *last_value = defGetInt64(restart_value);
        } else {
            *last_value = (*seqform).seqstart;
        }
        *is_called = false;
        *reset_state = true;
    } else if isInit {
        *last_value = (*seqform).seqstart;
        *is_called = false;
    }

    /* crosscheck RESTART (or current value, if changing MIN/MAX) */
    if *last_value < (*seqform).seqmin {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "RESTART value (%lld) cannot be less than MINVALUE (%lld)",
                *last_value,
                (*seqform).seqmin
            )
        );
    }
    if *last_value > (*seqform).seqmax {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "RESTART value (%lld) cannot be greater than MAXVALUE (%lld)",
                *last_value,
                (*seqform).seqmax
            )
        );
    }

    /* CACHE */
    if !cache_value.is_null() {
        (*seqform).seqcache = defGetInt64(cache_value);
        if (*seqform).seqcache <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "CACHE (%lld) must be greater than zero",
                    (*seqform).seqcache
                )
            );
        }
        *reset_state = true;
    } else if isInit {
        (*seqform).seqcache = 1;
    }
}

/*
 * Process an OWNED BY option for CREATE/ALTER SEQUENCE
 *
 * Ownership permissions on the sequence are already checked,
 * but if we are establishing a new owned-by dependency, we must
 * enforce that the referenced table has the same owner and namespace
 * as the sequence.
 */
unsafe fn process_owned_by(seqrel: Relation, owned_by: *mut List, for_identity: bool) {
    pg_func!(process_owned_by);
    let deptype: DependencyType;
    let nnames: c_int;
    let tablerel: Relation;
    let attnum: AttrNumber;

    deptype = if for_identity {
        DEPENDENCY_INTERNAL
    } else {
        DEPENDENCY_AUTO
    };

    nnames = list_length(owned_by);
    Assert!(nnames > 0);
    if nnames == 1 {
        /* Must be OWNED BY NONE */
        if strcmp(strVal(*linitial(owned_by)), c"none".as_ptr()) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("invalid OWNED BY option"),
                errhint!("Specify OWNED BY table.column or OWNED BY NONE.")
            );
        }
        tablerel = null_mut();
        attnum = 0;
    } else {
        let relname: *mut List;
        let attrname: *mut c_char;
        let rel: *mut RangeVar;

        /* Separate relname and attr name */
        relname = list_copy_head(owned_by, nnames.wrapping_sub(1));
        attrname = strVal(*llast(owned_by));

        /* Open and lock rel to ensure it won't go away meanwhile */
        rel = makeRangeVarFromNameList(relname);
        tablerel = relation_openrv(rel, AccessShareLock);

        /* Must be a regular or foreign table */
        if !((*(*tablerel).rd_rel).relkind == RELKIND_RELATION as c_char
            || (*(*tablerel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char
            || (*(*tablerel).rd_rel).relkind == RELKIND_VIEW as c_char
            || (*(*tablerel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "sequence cannot be owned by relation \"%s\"",
                    RelationGetRelationName(tablerel)
                ),
                errdetail_relkind_not_supported((*(*tablerel).rd_rel).relkind)
            );
        }

        /* We insist on same owner and schema */
        if (*(*seqrel).rd_rel).relowner != (*(*tablerel).rd_rel).relowner {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("sequence must have same owner as table it is linked to")
            );
        }
        if RelationGetNamespace(seqrel) != RelationGetNamespace(tablerel) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("sequence must be in same schema as table it is linked to")
            );
        }

        /* Now, fetch the attribute number from the system cache */
        attnum = get_attnum(RelationGetRelid(tablerel), attrname);
        if attnum as c_int == InvalidAttrNumber {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    attrname,
                    RelationGetRelationName(tablerel)
                )
            );
        }
    }

    /*
     * Catch user explicitly running OWNED BY on identity sequence.
     */
    if deptype == DEPENDENCY_AUTO {
        /* uninitialized in the C; sequenceIsOwned() sets both when it returns true */
        let mut tableId: Oid = 0;
        let mut colId: int32 = 0;

        if sequenceIsOwned(
            RelationGetRelid(seqrel),
            DEPENDENCY_INTERNAL as c_char,
            &raw mut tableId,
            &raw mut colId,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot change ownership of identity sequence"),
                errdetail!(
                    "Sequence \"%s\" is linked to table \"%s\".",
                    RelationGetRelationName(seqrel),
                    get_rel_name(tableId)
                )
            );
        }
    }

    /*
     * OK, we are ready to update pg_depend.  First remove any existing
     * dependencies for the sequence, then optionally add a new one.
     */
    deleteDependencyRecordsForClass(
        RelationRelationId as Oid,
        RelationGetRelid(seqrel),
        RelationRelationId as Oid,
        deptype as c_char,
    );

    if !tablerel.is_null() {
        /* uninitialized in the C; every field is set below */
        let mut refobject = MaybeUninit::<ObjectAddress>::uninit();
        let mut depobject = MaybeUninit::<ObjectAddress>::uninit();

        (*refobject.as_mut_ptr()).classId = RelationRelationId as Oid;
        (*refobject.as_mut_ptr()).objectId = RelationGetRelid(tablerel);
        (*refobject.as_mut_ptr()).objectSubId = attnum as int32;
        (*depobject.as_mut_ptr()).classId = RelationRelationId as Oid;
        (*depobject.as_mut_ptr()).objectId = RelationGetRelid(seqrel);
        (*depobject.as_mut_ptr()).objectSubId = 0;
        recordDependencyOn(depobject.as_ptr(), refobject.as_ptr(), deptype);
    }

    /* Done, but hold lock until commit */
    if !tablerel.is_null() {
        relation_close(tablerel, NoLock);
    }
}

/*
 * Return sequence parameters in a list of the form created by the parser.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sequence_options(relid: Oid) -> *mut List {
    pg_func!(sequence_options);
    let pgstuple: HeapTuple;
    let pgsform: Form_pg_sequence;
    let mut options: *mut List = NIL;

    pgstuple = SearchSysCache1(SEQRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(pgstuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", relid);
    }
    pgsform = GETSTRUCT(pgstuple) as Form_pg_sequence;

    /* Use makeFloat() for 64-bit integers, like gram.y does. */
    /* psprintf(INT64_FORMAT, ...): INT64_FORMAT is "%lld" (RULES.md, section 7) */
    options = lappend(
        options,
        makeDefElem(
            c"cache".as_ptr() as *mut c_char,
            makeFloat(psprintf!("%lld", (*pgsform).seqcache)) as *mut Node,
            -1,
        ) as *mut c_void,
    );
    options = lappend(
        options,
        makeDefElem(
            c"cycle".as_ptr() as *mut c_char,
            makeBoolean((*pgsform).seqcycle) as *mut Node,
            -1,
        ) as *mut c_void,
    );
    options = lappend(
        options,
        makeDefElem(
            c"increment".as_ptr() as *mut c_char,
            makeFloat(psprintf!("%lld", (*pgsform).seqincrement)) as *mut Node,
            -1,
        ) as *mut c_void,
    );
    options = lappend(
        options,
        makeDefElem(
            c"maxvalue".as_ptr() as *mut c_char,
            makeFloat(psprintf!("%lld", (*pgsform).seqmax)) as *mut Node,
            -1,
        ) as *mut c_void,
    );
    options = lappend(
        options,
        makeDefElem(
            c"minvalue".as_ptr() as *mut c_char,
            makeFloat(psprintf!("%lld", (*pgsform).seqmin)) as *mut Node,
            -1,
        ) as *mut c_void,
    );
    options = lappend(
        options,
        makeDefElem(
            c"start".as_ptr() as *mut c_char,
            makeFloat(psprintf!("%lld", (*pgsform).seqstart)) as *mut Node,
            -1,
        ) as *mut c_void,
    );

    ReleaseSysCache(pgstuple);

    options
}

/*
 * Return sequence parameters (formerly for use by information schema)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_sequence_parameters(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_sequence_parameters);
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    /* uninitialized in the C; get_call_result_type() sets it */
    let mut tupdesc: TupleDesc = null_mut();
    /* uninitialized in the C; every element is set below */
    let mut values: [Datum; 7] = [0; 7];
    let mut isnull: [bool; 7] = [false; 7];
    let pgstuple: HeapTuple;
    let pgsform: Form_pg_sequence;

    if pg_class_aclcheck(
        relid,
        GetUserId(),
        (ACL_SELECT | ACL_UPDATE | ACL_USAGE) as AclMode,
    ) != ACLCHECK_OK
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied for sequence %s", get_rel_name(relid))
        );
    }

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    memset(isnull.as_mut_ptr() as *mut c_void, 0, size_of_val(&isnull));

    pgstuple = SearchSysCache1(SEQRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(pgstuple) {
        elog!(ERROR, "cache lookup failed for sequence %u", relid);
    }
    pgsform = GETSTRUCT(pgstuple) as Form_pg_sequence;

    values[0] = Int64GetDatum((*pgsform).seqstart);
    values[1] = Int64GetDatum((*pgsform).seqmin);
    values[2] = Int64GetDatum((*pgsform).seqmax);
    values[3] = Int64GetDatum((*pgsform).seqincrement);
    values[4] = BoolGetDatum((*pgsform).seqcycle);
    values[5] = Int64GetDatum((*pgsform).seqcache);
    values[6] = ObjectIdGetDatum((*pgsform).seqtypid);

    ReleaseSysCache(pgstuple);

    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), isnull.as_ptr()))
}

/*
 * Return the sequence tuple along with its page LSN.
 *
 * This is primarily used by pg_dump to efficiently collect sequence data
 * without querying each sequence individually, and is also leveraged by
 * logical replication while synchronizing sequences.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_sequence_data(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_GET_SEQUENCE_DATA_COLS 3 */
    const PG_GET_SEQUENCE_DATA_COLS: c_int = 3;
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let seqrel: Relation;
    let mut values: [Datum; PG_GET_SEQUENCE_DATA_COLS as usize] =
        [0; PG_GET_SEQUENCE_DATA_COLS as usize];
    let mut isnull: [bool; PG_GET_SEQUENCE_DATA_COLS as usize] =
        [false; PG_GET_SEQUENCE_DATA_COLS as usize];
    let mut resultTupleDesc: TupleDesc;
    let resultHeapTuple: HeapTuple;
    let result: Datum;

    resultTupleDesc = CreateTemplateTupleDesc(PG_GET_SEQUENCE_DATA_COLS);
    TupleDescInitEntry(
        resultTupleDesc,
        1 as AttrNumber,
        c"last_value".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        resultTupleDesc,
        2 as AttrNumber,
        c"is_called".as_ptr(),
        BOOLOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        resultTupleDesc,
        3 as AttrNumber,
        c"page_lsn".as_ptr(),
        LSNOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(resultTupleDesc);
    resultTupleDesc = BlessTupleDesc(resultTupleDesc);

    seqrel = try_relation_open(relid, AccessShareLock);

    /*
     * Return all NULLs for missing sequences, sequences for which we lack
     * privileges, other sessions' temporary sequences, and unlogged sequences
     * on standbys.
     */
    if !seqrel.is_null()
        && (*(*seqrel).rd_rel).relkind == RELKIND_SEQUENCE as c_char
        && pg_class_aclcheck(relid, GetUserId(), ACL_SELECT as AclMode) == ACLCHECK_OK
        && !RELATION_IS_OTHER_TEMP(seqrel)
        && (RelationIsPermanent(seqrel) || !RecoveryInProgress())
    {
        /* uninitialized in the C; read_seq_tuple() sets it */
        let mut buf: Buffer = 0;
        /* read_seq_tuple() sets t_data and t_len only */
        let mut seqtuple = MaybeUninit::<HeapTupleData>::uninit();
        let seq: Form_pg_sequence_data;
        let page: Page;

        seq = read_seq_tuple(seqrel, &raw mut buf, seqtuple.as_mut_ptr());
        page = BufferGetPage(buf);

        values[0] = Int64GetDatum((*seq).last_value);
        values[1] = BoolGetDatum((*seq).is_called);
        values[2] = LSNGetDatum(PageGetLSN(page));

        UnlockReleaseBuffer(buf);
    } else {
        memset(
            isnull.as_mut_ptr() as *mut c_void,
            true as c_int,
            size_of_val(&isnull),
        );
    }

    if !seqrel.is_null() {
        relation_close(seqrel, AccessShareLock);
    }

    resultHeapTuple = heap_form_tuple(resultTupleDesc, values.as_ptr(), isnull.as_ptr());
    result = HeapTupleGetDatum(resultHeapTuple);
    result
    /* #undef PG_GET_SEQUENCE_DATA_COLS */
}

/*
 * Return the last value from the sequence
 *
 * Note: This has a completely different meaning than lastval().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_sequence_last_value(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    /* uninitialized in the C; init_sequence() sets both */
    let mut elm: SeqTable = null_mut();
    let mut seqrel: Relation = null_mut();
    let mut is_called: bool = false;
    let mut result: int64 = 0;

    /* open and lock sequence */
    init_sequence(relid, &raw mut elm, &raw mut seqrel);

    /*
     * We return NULL for other sessions' temporary sequences.  The
     * pg_sequences system view already filters those out, but this offers a
     * defense against ERRORs in case someone invokes this function directly.
     *
     * Also, for the benefit of the pg_sequences view, we return NULL for
     * unlogged sequences on standbys and for sequences for which the current
     * user lacks privileges instead of throwing an error.
     */
    if pg_class_aclcheck(relid, GetUserId(), (ACL_SELECT | ACL_USAGE) as AclMode) == ACLCHECK_OK
        && !RELATION_IS_OTHER_TEMP(seqrel)
        && (RelationIsPermanent(seqrel) || !RecoveryInProgress())
    {
        /* uninitialized in the C; read_seq_tuple() sets it */
        let mut buf: Buffer = 0;
        /* read_seq_tuple() sets t_data and t_len only */
        let mut seqtuple = MaybeUninit::<HeapTupleData>::uninit();
        let seq: Form_pg_sequence_data;

        seq = read_seq_tuple(seqrel, &raw mut buf, seqtuple.as_mut_ptr());

        is_called = (*seq).is_called;
        result = (*seq).last_value;

        UnlockReleaseBuffer(buf);
    }
    sequence_close(seqrel, NoLock);

    if is_called {
        Int64GetDatum(result)
    } else {
        PG_RETURN_NULL!(fcinfo)
    }
}

/*
 * Flush cached sequence information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetSequenceCaches() {
    if !seqhashtab.is_null() {
        hash_destroy(seqhashtab);
        seqhashtab = null_mut();
    }

    last_used_seq = null_mut();
}
