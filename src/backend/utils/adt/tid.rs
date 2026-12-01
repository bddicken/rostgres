/*-------------------------------------------------------------------------
 *
 * tid.rs
 *	  Functions for the built-in type tuple id
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tid.rs
 *
 * NOTES
 *	  input routine largely stolen from boxin().
 *
 * Ported from tid.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ulong};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{USHRT_MAX, errno, strcmp, strtoul};
use pg_sys::*;

pg_check_decl!(tidin(_));
pg_check_decl!(tidout(_));
pg_check_decl!(tidrecv(_));
pg_check_decl!(tidsend(_));
pg_check_decl!(tideq(_));
pg_check_decl!(tidne(_));
pg_check_decl!(tidlt(_));
pg_check_decl!(tidle(_));
pg_check_decl!(tidgt(_));
pg_check_decl!(tidge(_));
pg_check_decl!(bttidcmp(_));
pg_check_decl!(tidlarger(_));
pg_check_decl!(tidsmaller(_));
pg_check_decl!(hashtid(_));
pg_check_decl!(hashtidextended(_));
pg_check_decl!(tid_block(_));
pg_check_decl!(tid_offset(_));
pg_check_decl!(currtid_byrelname(_));

/*
 * #define LDELIM			'('
 * #define RDELIM			')'
 * #define DELIM			','
 *
 * Character constants, compared only with chars; all are ASCII, so the
 * comparison as char gives the C's answer.
 */
const LDELIM: c_char = b'(' as c_char;
const RDELIM: c_char = b')' as c_char;
const DELIM: c_char = b',' as c_char;
/* #define NTIDARGS		2 */
const NTIDARGS: c_int = 2;

/* ----------------------------------------------------------------
 *		tidin
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tidin);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut p: *mut c_char;
    let mut coord: [*mut c_char; NTIDARGS as usize] = [null_mut(); NTIDARGS as usize];
    let mut i: c_int;
    let result: ItemPointer;
    let blockNumber: BlockNumber;
    let offsetNumber: OffsetNumber;
    let mut badp: *mut c_char = null_mut();
    let mut cvt: c_ulong;

    /* for (i = 0, p = str; *p && i < NTIDARGS && *p != RDELIM; p++) */
    i = 0;
    p = str;
    while *p != 0 && i < NTIDARGS && *p != RDELIM {
        if *p == DELIM || (*p == LDELIM && i == 0) {
            /* coord[i++] = p + 1; */
            coord[i as usize] = p.add(1);
            i += 1;
        }
        p = p.add(1);
    }

    if i < NTIDARGS {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"tid", str)
        );
    }

    *errno() = 0;
    cvt = strtoul(coord[0], &raw mut badp, 10);
    if *errno() != 0 || *badp != DELIM {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"tid", str)
        );
    }
    blockNumber = cvt as BlockNumber;

    /*
     * Cope with possibility that unsigned long is wider than BlockNumber, in
     * which case strtoul will not raise an error for some values that are out
     * of the range of BlockNumber.  (See similar code in uint32in_subr().)
     */
    /* #if SIZEOF_LONG > 4 */
    if SIZEOF_LONG > 4 && cvt != blockNumber as c_ulong && cvt != (blockNumber as int32) as c_ulong
    {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"tid", str)
        );
    }
    /* #endif */

    cvt = strtoul(coord[1], &raw mut badp, 10);
    /* USHRT_MAX is an int, converted to unsigned long */
    if *errno() != 0 || *badp != RDELIM || cvt > USHRT_MAX as c_ulong {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"tid", str)
        );
    }
    offsetNumber = cvt as OffsetNumber;

    result = palloc_object::<ItemPointerData>();

    ItemPointerSet(result, blockNumber, offsetNumber);

    ItemPointerGetDatum(result)
}

/* ----------------------------------------------------------------
 *		tidout
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidout(fcinfo: FunctionCallInfo) -> Datum {
    let itemPtr: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let blockNumber: BlockNumber;
    let offsetNumber: OffsetNumber;
    let mut buf: [c_char; 32] = [0; 32];

    blockNumber = ItemPointerGetBlockNumberNoCheck(itemPtr);
    offsetNumber = ItemPointerGetOffsetNumberNoCheck(itemPtr);

    /* Perhaps someday we should output this as a record. */
    /* offsetNumber is promoted to int; its value is the same as unsigned */
    snprintf!(
        buf.as_mut_ptr(),
        size_of_val(&buf),
        "(%u,%u)",
        blockNumber,
        offsetNumber as c_uint
    );

    CStringGetDatum(pstrdup(buf.as_ptr()))
}

/*
 *		tidrecv			- converts external binary format to tid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: ItemPointer;
    let blockNumber: BlockNumber;
    let offsetNumber: OffsetNumber;

    blockNumber = pq_getmsgint(buf, size_of::<BlockNumber>() as c_int) as BlockNumber;
    /* the unsigned int result is truncated by the assignment */
    offsetNumber = pq_getmsgint(buf, size_of::<OffsetNumber>() as c_int) as OffsetNumber;

    result = palloc_object::<ItemPointerData>();

    ItemPointerSet(result, blockNumber, offsetNumber);

    ItemPointerGetDatum(result)
}

/*
 *		tidsend			- converts tid to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidsend(fcinfo: FunctionCallInfo) -> Datum {
    let itemPtr: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), ItemPointerGetBlockNumberNoCheck(itemPtr));
    pq_sendint16(buf.as_mut_ptr(), ItemPointerGetOffsetNumberNoCheck(itemPtr));
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tideq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    BoolGetDatum(ItemPointerCompare(arg1, arg2) == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    BoolGetDatum(ItemPointerCompare(arg1, arg2) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidlt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    BoolGetDatum(ItemPointerCompare(arg1, arg2) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidle(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    BoolGetDatum(ItemPointerCompare(arg1, arg2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidgt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    BoolGetDatum(ItemPointerCompare(arg1, arg2) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    BoolGetDatum(ItemPointerCompare(arg1, arg2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttidcmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    Int32GetDatum(ItemPointerCompare(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidlarger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    ItemPointerGetDatum(if ItemPointerCompare(arg1, arg2) >= 0 {
        arg1
    } else {
        arg2
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tidsmaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    let arg2: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);

    ItemPointerGetDatum(if ItemPointerCompare(arg1, arg2) <= 0 {
        arg1
    } else {
        arg2
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashtid(fcinfo: FunctionCallInfo) -> Datum {
    let key: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);

    /*
     * While you'll probably have a lot of trouble with a compiler that
     * insists on appending pad space to struct ItemPointerData, we can at
     * least make this code work, by not using sizeof(ItemPointerData).
     * Instead rely on knowing the sizes of the component fields.
     */
    /* the size_t sum is converted to the int parameter */
    hash_any(
        key as *const u8,
        (size_of::<BlockIdData>() + size_of::<OffsetNumber>()) as c_int,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashtidextended(fcinfo: FunctionCallInfo) -> Datum {
    let key: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);
    /* the int64 argument is converted to uint64 */
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;

    /* As above */
    hash_any_extended(
        key as *const u8,
        (size_of::<BlockIdData>() + size_of::<OffsetNumber>()) as c_int,
        seed,
    )
}

/*
 * Extract the block number from a TID
 *
 * Returns int8 because BlockNumber is uint32, which exceeds the range of int4.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tid_block(fcinfo: FunctionCallInfo) -> Datum {
    let tid: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);

    /* need to use NoCheck, as tidin allows InvalidBlockNumber */
    Int64GetDatum(ItemPointerGetBlockNumberNoCheck(tid) as int64)
}

/*
 * Extract the offset number from a TID
 *
 * Returns int4 because OffsetNumber is uint16, which exceeds the range of
 * int2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tid_offset(fcinfo: FunctionCallInfo) -> Datum {
    let tid: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 0);

    /* need to use NoCheck, as tidin allows InvalidOffsetNumber */
    Int32GetDatum(ItemPointerGetOffsetNumberNoCheck(tid) as int32)
}

/*
 *	Functions to get latest tid of a specified tuple.
 *
 *	Maybe these implementations should be moved to another place
 */

/*
 * Utility wrapper for current CTID functions.
 *		Returns the latest version of a tuple pointing at "tid" for
 *		relation "rel".
 */
unsafe fn currtid_internal(rel: Relation, tid: *const ItemPointerData) -> ItemPointer {
    pg_func!(currtid_internal);
    let result: ItemPointer;
    let aclresult: AclResult;
    let snapshot: Snapshot;
    let scan: TableScanDesc;

    result = palloc_object::<ItemPointerData>();

    /* ACL_SELECT is an int, converted to the AclMode parameter */
    aclresult = pg_class_aclcheck(RelationGetRelid(rel), GetUserId(), ACL_SELECT as AclMode);
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            get_relkind_objtype((*(*rel).rd_rel).relkind),
            RelationGetRelationName(rel),
        );
    }

    if (*(*rel).rd_rel).relkind == RELKIND_VIEW as c_char {
        return currtid_for_view(rel, tid);
    }

    if !RELKIND_HAS_STORAGE((*(*rel).rd_rel).relkind) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot look at latest visible tid for relation \"%s.%s\"",
                get_namespace_name(RelationGetNamespace(rel)),
                RelationGetRelationName(rel)
            )
        );
    }

    /* Temporary and unlogged relations are inaccessible during recovery. */
    if !RelationIsPermanent(rel) && RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary or unlogged relations during recovery")
        );
    }

    ItemPointerCopy(tid, result);

    snapshot = RegisterSnapshot(GetLatestSnapshot());
    scan = table_beginscan_tid(rel, snapshot);
    table_tuple_get_latest_tid(scan, result);
    table_endscan(scan);
    UnregisterSnapshot(snapshot);

    result
}

/*
 *	Handle CTIDs of views.
 *		CTID should be defined in the view and it must
 *		correspond to the CTID of a base relation.
 */
unsafe fn currtid_for_view(viewrel: Relation, tid: *const ItemPointerData) -> ItemPointer {
    pg_func!(currtid_for_view);
    let att: TupleDesc = RelationGetDescr(viewrel);
    let rulelock: *mut RuleLock;
    let mut rewrite: *mut RewriteRule;
    let mut i: c_int;
    let natts: c_int = (*att).natts;
    let mut tididx: c_int = -1;

    /* for (i = 0; i < natts; i++) */
    i = 0;
    while i < natts {
        let attr: Form_pg_attribute = TupleDescAttr(att, i);

        if strcmp(NameStr(&raw const (*attr).attname), c"ctid".as_ptr()) == 0 {
            if (*attr).atttypid != TIDOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("ctid isn't of type TID")
                );
            }
            tididx = i;
            break;
        }
        i += 1;
    }
    if tididx < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("currtid cannot handle views with no CTID")
        );
    }
    rulelock = (*viewrel).rd_rules;
    if rulelock.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("the view has no rules")
        );
    }
    /* for (i = 0; i < rulelock->numLocks; i++) */
    i = 0;
    while i < (*rulelock).numLocks {
        rewrite = *(*rulelock).rules.offset(i as isize);
        if (*rewrite).event == CMD_SELECT {
            let query: *mut Query;
            let tle: *mut TargetEntry;

            if list_length((*rewrite).actions) != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("only one select rule is allowed in views")
                );
            }
            query = *linitial((*rewrite).actions) as *mut Query;
            /* the int is converted to the AttrNumber parameter */
            tle = get_tle_by_resno((*query).targetList, (tididx + 1) as AttrNumber);
            if !tle.is_null() && !(*tle).expr.is_null() && IsA((*tle).expr, T_Var) {
                let var: *mut Var = (*tle).expr as *mut Var;
                let rte: *mut RangeTblEntry;

                /* varattno is promoted to int for the comparison */
                if !IS_SPECIAL_VARNO((*var).varno)
                    && (*var).varattno as c_int == SelfItemPointerAttributeNumber
                {
                    rte = rt_fetch((*var).varno, (*query).rtable);
                    if !rte.is_null() {
                        let result: ItemPointer;
                        let rel: Relation;

                        rel = table_open((*rte).relid, AccessShareLock);
                        result = currtid_internal(rel, tid);
                        table_close(rel, AccessShareLock);
                        return result;
                    }
                }
            }
            break;
        }
        i += 1;
    }
    elog!(ERROR, "currtid cannot handle this view");
    /* return NULL; -- not needed, elog(ERROR) does not return */
}

/*
 * currtid_byrelname
 *		Get the latest tuple version of the tuple pointing at a CTID, for a
 *		given relation name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currtid_byrelname(fcinfo: FunctionCallInfo) -> Datum {
    let relname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let tid: ItemPointer = PG_GETARG_ITEMPOINTER(fcinfo, 1);
    let result: ItemPointer;
    let relrv: *mut RangeVar;
    let rel: Relation;

    relrv = makeRangeVarFromNameList(textToQualifiedNameList(relname));
    rel = table_openrv(relrv, AccessShareLock);

    /* grab the latest tuple version associated to this CTID */
    result = currtid_internal(rel, tid);

    table_close(rel, AccessShareLock);

    ItemPointerGetDatum(result)
}
