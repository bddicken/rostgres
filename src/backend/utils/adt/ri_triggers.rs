/*-------------------------------------------------------------------------
 *
 * ri_triggers.rs
 *
 *	Generic trigger procedures for referential integrity constraint
 *	checks.
 *
 *	Note about memory management: the private hashtables kept here live
 *	across query and transaction boundaries, in fact they live as long as
 *	the backend does.  This works because the hashtable structures
 *	themselves are allocated by dynahash.c in its permanent DynaHashCxt,
 *	and the SPI plans they point to are saved using SPI_keepplan().
 *	There is not currently any provision for throwing away a no-longer-needed
 *	plan --- consider improving this someday.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * src/backend/utils/adt/ri_triggers.rs
 *
 * Ported from ri_triggers.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(RI_FKey_check_ins(_));
pg_check_decl!(RI_FKey_check_upd(_));
pg_check_decl!(RI_FKey_noaction_del(_));
pg_check_decl!(RI_FKey_restrict_del(_));
pg_check_decl!(RI_FKey_noaction_upd(_));
pg_check_decl!(RI_FKey_restrict_upd(_));
pg_check_decl!(RI_FKey_cascade_del(_));
pg_check_decl!(RI_FKey_cascade_upd(_));
pg_check_decl!(RI_FKey_setnull_del(_));
pg_check_decl!(RI_FKey_setnull_upd(_));
pg_check_decl!(RI_FKey_setdefault_del(_));
pg_check_decl!(RI_FKey_setdefault_upd(_));
pg_check_decl!(RI_FKey_pk_upd_check_required(_, _, _, _));
pg_check_decl!(RI_FKey_fk_upd_check_required(_, _, _, _));
pg_check_decl!(RI_Initial_Check(_, _, _));
pg_check_decl!(RI_PartitionRemove_Check(_, _, _));
pg_check_decl!(RI_FKey_trigger_type(_));
pg_check_decl!(AtEOXact_RI(_));

/*
 * Local definitions
 */

/* `#define RI_MAX_NUMKEYS INDEX_MAX_KEYS`: an int, as INDEX_MAX_KEYS is */
const RI_MAX_NUMKEYS: c_int = INDEX_MAX_KEYS;

const RI_INIT_CONSTRAINTHASHSIZE: c_int = 64;
const RI_INIT_QUERYHASHSIZE: c_int = RI_INIT_CONSTRAINTHASHSIZE * 4;

const RI_KEYS_ALL_NULL: c_int = 0;
const RI_KEYS_SOME_NULL: c_int = 1;
const RI_KEYS_NONE_NULL: c_int = 2;

/* RI query type codes */
/* these queries are executed against the PK (referenced) table: */
const RI_PLAN_CHECK_LOOKUPPK: c_int = 1;
const RI_PLAN_CHECK_LOOKUPPK_FROM_PK: c_int = 2;
const RI_PLAN_LAST_ON_PK: c_int = RI_PLAN_CHECK_LOOKUPPK_FROM_PK;
/* these queries are executed against the FK (referencing) table: */
const RI_PLAN_CASCADE_ONDELETE: c_int = 3;
const RI_PLAN_CASCADE_ONUPDATE: c_int = 4;
const RI_PLAN_NO_ACTION: c_int = 5;
/* For RESTRICT, the same plan can be used for both ON DELETE and ON UPDATE triggers. */
const RI_PLAN_RESTRICT: c_int = 6;
const RI_PLAN_SETNULL_ONDELETE: c_int = 7;
const RI_PLAN_SETNULL_ONUPDATE: c_int = 8;
const RI_PLAN_SETDEFAULT_ONDELETE: c_int = 9;
const RI_PLAN_SETDEFAULT_ONUPDATE: c_int = 10;

/* both ints, as NAMEDATALEN is */
const MAX_QUOTED_NAME_LEN: c_int = NAMEDATALEN * 2 + 3;
const MAX_QUOTED_REL_NAME_LEN: c_int = MAX_QUOTED_NAME_LEN * 2;

/// `#define RIAttName(rel, attnum) NameStr(*attnumAttName(rel, attnum))`
///
/// attnumAttName() returns a const NameData *, so the macro's value is a
/// const char *.  The callers pass an int16 attnum, promoted to int.
#[inline(always)]
unsafe fn RIAttName(rel: Relation, attnum: c_int) -> *const c_char {
    NameStr(attnumAttName(rel, attnum))
}

/// `#define RIAttType(rel, attnum) attnumTypeId(rel, attnum)`
#[inline(always)]
unsafe fn RIAttType(rel: Relation, attnum: c_int) -> Oid {
    attnumTypeId(rel, attnum)
}

/// `#define RIAttCollation(rel, attnum) attnumCollationId(rel, attnum)`
#[inline(always)]
unsafe fn RIAttCollation(rel: Relation, attnum: c_int) -> Oid {
    attnumCollationId(rel, attnum)
}

const RI_TRIGTYPE_INSERT: c_int = 1;
const RI_TRIGTYPE_UPDATE: c_int = 2;
const RI_TRIGTYPE_DELETE: c_int = 3;

/*
 * typedef struct FastPathMeta FastPathMeta;
 *
 * A forward declaration of the struct defined below; Rust needs none.
 */

/* Eligibility checks that require the referenced table and index to be open. */
/*
 * typedef enum { ... } RI_FastPathState;
 *
 * The enumerators are written as constants of the enum's type, which is
 * unsigned int (no enumerator is negative), as bindgen writes C enums.
 */
type RI_FastPathState = c_uint;
const RI_FASTPATH_UNKNOWN: RI_FastPathState = 0;
const RI_FASTPATH_USABLE: RI_FastPathState = 1;
const RI_FASTPATH_UNUSABLE: RI_FastPathState = 2;

/*
 * RI_ConstraintInfo
 *
 * Information extracted from an FK pg_constraint entry.  This is cached in
 * ri_constraint_cache.
 *
 * Note that pf/pp/ff_eq_oprs may hold the overlaps operator instead of equals
 * for the PERIOD part of a temporal foreign key.
 */
#[repr(C)]
struct RI_ConstraintInfo {
    constraint_id: Oid, /* OID of pg_constraint entry (hash key) */
    valid: bool,        /* successfully initialized? */
    constraint_root_id: Oid, /* OID of topmost ancestor constraint;
                         * same as constraint_id if not inherited */
    oidHashValue: uint32,  /* hash value of constraint_id */
    rootHashValue: uint32, /* hash value of constraint_root_id */
    conname: NameData,     /* name of the FK constraint */
    pk_relid: Oid,         /* referenced relation */
    fk_relid: Oid,         /* referencing relation */
    confupdtype: c_char,   /* foreign key's ON UPDATE action */
    confdeltype: c_char,   /* foreign key's ON DELETE action */
    ndelsetcols: c_int,    /* number of columns referenced in ON DELETE
                            * SET clause */
    confdelsetcols: [int16; RI_MAX_NUMKEYS as usize], /* attnums of cols to set on
                                                       * delete */
    confmatchtype: c_char,                        /* foreign key's match type */
    hasperiod: bool,                              /* if the foreign key uses PERIOD */
    nkeys: c_int,                                 /* number of key columns */
    pk_attnums: [int16; RI_MAX_NUMKEYS as usize], /* attnums of referenced cols */
    fk_attnums: [int16; RI_MAX_NUMKEYS as usize], /* attnums of referencing cols */
    pf_eq_oprs: [Oid; RI_MAX_NUMKEYS as usize],   /* equality operators (PK = FK) */
    pp_eq_oprs: [Oid; RI_MAX_NUMKEYS as usize],   /* equality operators (PK = PK) */
    ff_eq_oprs: [Oid; RI_MAX_NUMKEYS as usize],   /* equality operators (FK = FK) */
    period_contained_by_oper: Oid,                /* anyrange <@ anyrange (or
                                                   * multiranges) */
    agged_period_contained_by_oper: Oid, /* fkattr <@ range_agg(pkattr) */
    period_intersect_oper: Oid,          /* anyrange * anyrange (or
                                          * multiranges) */
    valid_link: dlist_node, /* Link in list of valid entries */

    conindid: Oid,
    pk_is_partitioned: bool,
    fastpath_state: RI_FastPathState, /* populated lazily under lock */

    fpmeta: *mut FastPathMeta,
}

/* Fast-path metadata for RI checks on foreign key referencing tables */
#[repr(C)]
struct FastPathMeta {
    regops: [RegProcedure; RI_MAX_NUMKEYS as usize],
    subtypes: [Oid; RI_MAX_NUMKEYS as usize],
    strats: [c_int; RI_MAX_NUMKEYS as usize],
    index_attnos: [AttrNumber; RI_MAX_NUMKEYS as usize], /* index column positions */

    /* Link in ri_fpmeta_dead_list while awaiting deferred release */
    next_dead: *mut FastPathMeta,
}

/*
 * RI_QueryKey
 *
 * The key identifying a prepared SPI plan in our query hashtable
 */
#[repr(C)]
struct RI_QueryKey {
    constr_id: Oid,        /* OID of pg_constraint entry */
    constr_queryno: int32, /* query type ID, see RI_PLAN_XXX above */
}

/*
 * RI_QueryHashEntry
 */
#[repr(C)]
struct RI_QueryHashEntry {
    key: RI_QueryKey,
    plan: SPIPlanPtr,
}

/*
 * RI_CompareKey
 *
 * The key identifying an entry showing how to compare two values
 */
#[repr(C)]
struct RI_CompareKey {
    eq_opr: Oid, /* the equality operator to apply */
    typeid: Oid, /* the data type to apply it to */
}

/*
 * RI_CompareHashEntry
 */
#[repr(C)]
struct RI_CompareHashEntry {
    key: RI_CompareKey,
    valid: bool,               /* successfully initialized? */
    eq_opr_finfo: FmgrInfo,    /* call info for equality fn */
    cast_func_finfo: FmgrInfo, /* in case we must coerce input */
}

/*
 * The layouts above must be the C's: RI_QueryKey and RI_CompareKey are
 * dynahash keys hashed and compared as raw bytes (HASH_BLOBS), and the hash
 * entries begin with their keys.  The sizes and offsets were measured from
 * the C struct definitions compiled on an LP64 platform (arm64 macOS; the
 * types involved have the same sizes and alignments on x86-64 Linux).
 */
const _: () = {
    assert!(size_of::<RI_FastPathState>() == 4);

    assert!(size_of::<RI_ConstraintInfo>() == 736);
    assert!(offset_of!(RI_ConstraintInfo, constraint_id) == 0);
    assert!(offset_of!(RI_ConstraintInfo, valid) == 4);
    assert!(offset_of!(RI_ConstraintInfo, constraint_root_id) == 8);
    assert!(offset_of!(RI_ConstraintInfo, oidHashValue) == 12);
    assert!(offset_of!(RI_ConstraintInfo, rootHashValue) == 16);
    assert!(offset_of!(RI_ConstraintInfo, conname) == 20);
    assert!(offset_of!(RI_ConstraintInfo, pk_relid) == 84);
    assert!(offset_of!(RI_ConstraintInfo, fk_relid) == 88);
    assert!(offset_of!(RI_ConstraintInfo, confupdtype) == 92);
    assert!(offset_of!(RI_ConstraintInfo, confdeltype) == 93);
    assert!(offset_of!(RI_ConstraintInfo, ndelsetcols) == 96);
    assert!(offset_of!(RI_ConstraintInfo, confdelsetcols) == 100);
    assert!(offset_of!(RI_ConstraintInfo, confmatchtype) == 164);
    assert!(offset_of!(RI_ConstraintInfo, hasperiod) == 165);
    assert!(offset_of!(RI_ConstraintInfo, nkeys) == 168);
    assert!(offset_of!(RI_ConstraintInfo, pk_attnums) == 172);
    assert!(offset_of!(RI_ConstraintInfo, fk_attnums) == 236);
    assert!(offset_of!(RI_ConstraintInfo, pf_eq_oprs) == 300);
    assert!(offset_of!(RI_ConstraintInfo, pp_eq_oprs) == 428);
    assert!(offset_of!(RI_ConstraintInfo, ff_eq_oprs) == 556);
    assert!(offset_of!(RI_ConstraintInfo, period_contained_by_oper) == 684);
    assert!(offset_of!(RI_ConstraintInfo, agged_period_contained_by_oper) == 688);
    assert!(offset_of!(RI_ConstraintInfo, period_intersect_oper) == 692);
    assert!(offset_of!(RI_ConstraintInfo, valid_link) == 696);
    assert!(offset_of!(RI_ConstraintInfo, conindid) == 712);
    assert!(offset_of!(RI_ConstraintInfo, pk_is_partitioned) == 716);
    assert!(offset_of!(RI_ConstraintInfo, fastpath_state) == 720);
    assert!(offset_of!(RI_ConstraintInfo, fpmeta) == 728);

    assert!(size_of::<FastPathMeta>() == 456);
    assert!(offset_of!(FastPathMeta, regops) == 0);
    assert!(offset_of!(FastPathMeta, subtypes) == 128);
    assert!(offset_of!(FastPathMeta, strats) == 256);
    assert!(offset_of!(FastPathMeta, index_attnos) == 384);
    assert!(offset_of!(FastPathMeta, next_dead) == 448);

    assert!(size_of::<RI_QueryKey>() == 8);
    assert!(offset_of!(RI_QueryKey, constr_id) == 0);
    assert!(offset_of!(RI_QueryKey, constr_queryno) == 4);
    assert!(size_of::<RI_QueryHashEntry>() == 16);
    assert!(offset_of!(RI_QueryHashEntry, key) == 0);
    assert!(offset_of!(RI_QueryHashEntry, plan) == 8);

    assert!(size_of::<RI_CompareKey>() == 8);
    assert!(offset_of!(RI_CompareKey, eq_opr) == 0);
    assert!(offset_of!(RI_CompareKey, typeid) == 4);
    assert!(size_of::<RI_CompareHashEntry>() == 112);
    assert!(offset_of!(RI_CompareHashEntry, key) == 0);
    assert!(offset_of!(RI_CompareHashEntry, valid) == 8);
    assert!(offset_of!(RI_CompareHashEntry, eq_opr_finfo) == 16);
    assert!(offset_of!(RI_CompareHashEntry, cast_func_finfo) == 64);
};

/*
 * Local data
 */
static mut ri_constraint_cache: *mut HTAB = null_mut();
static mut ri_query_cache: *mut HTAB = null_mut();
static mut ri_compare_cache: *mut HTAB = null_mut();
static mut ri_constraint_cache_valid_list: dclist_head = unsafe { zeroed() };

/*
 * FastPathMeta objects detached from their cache entry by invalidation, but
 * possibly still referenced by an RI check further up the stack.  Released
 * by AtEOXact_RI(), where no such reference can exist.  See
 * InvalidateConstraintCacheCallBack().
 */
static mut ri_fpmeta_dead_list: *mut FastPathMeta = null_mut();

/*
 * Stack of the plans being executed by ri_PerformCheck() calls currently
 * running, i.e. RI queries whose SPI_execute_snapshot() has not returned.
 * Innermost of those appears last in the array.  A plan that
 * ri_FetchPreparedPlan() finds invalid cannot be freed while it is on this
 * stack.  It instead goes on ri_plan_dead_list and is freed by
 * ri_FreeDeadPlans() once it is no longer on the stack, which is checked
 * whenever a check finishes normally, or by AtEOXact_RI() at the latest.
 * Both live in TopMemoryContext.
 *
 * ri_PerformCheck() pops its plan whether the query returns or an error
 * is thrown, by restoring the depth it saw at push time, so the stack is
 * exact at all times.  A plan on the stack is never freed until the stack
 * is cut back past it, so no entry can dangle.
 */
static mut ri_executing_plans: *mut SPIPlanPtr = null_mut();
static mut ri_executing_depth: c_int = 0;
static mut ri_executing_maxdepth: c_int = 0;
static mut ri_plan_dead_list: *mut List = NIL;

/*
 * Local function prototypes
 *
 * The C forward-declares its static functions here (ri_Check_Pk_Match,
 * ri_restrict, ri_set, quoteOneName, quoteRelationName, ri_GenerateQual,
 * ri_GenerateQualCollation, ri_NullCheck, ri_BuildQueryKey, ri_KeysEqual,
 * ri_CompareWithCast, ri_InitHashTables, InvalidateConstraintCacheCallBack,
 * ri_FetchPreparedPlan, ri_HashPreparedPlan, ri_PushExecutingPlan,
 * ri_PlanIsExecuting, ri_FreeDeadPlans, ri_HashCompareOp, ri_CheckTrigger,
 * ri_FetchConstraintInfo, ri_LoadConstraintInfo, get_ri_constraint_root,
 * ri_PlanCheck, ri_PerformCheck, ri_FastPathCheck, ri_FastPathProbeOne,
 * ri_LockPKTuple, ri_fastpath_is_applicable, ri_check_fastpath_index,
 * ri_CheckPermissions, recheck_matched_pk_tuple,
 * ri_CheckFunctionPermissions, build_index_scankeys,
 * ri_populate_fastpath_metadata, ri_ExtractValues and the pg_noreturn
 * ri_ReportViolation).  Rust needs no forward declarations.
 */

/*
 * RI_FKey_check -
 *
 * Check foreign key existence (combined for INSERT and UPDATE).
 */
unsafe fn RI_FKey_check(trigdata: *mut TriggerData) -> Datum {
    pg_func!(RI_FKey_check);
    let riinfo: *mut RI_ConstraintInfo;
    let fk_rel: Relation;
    let pk_rel: Relation;
    let newslot: *mut TupleTableSlot;
    let mut qkey = MaybeUninit::<RI_QueryKey>::uninit();
    let mut qplan: SPIPlanPtr;

    riinfo = ri_FetchConstraintInfo((*trigdata).tg_trigger, (*trigdata).tg_relation, false);

    if TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event) {
        newslot = (*trigdata).tg_newslot;
    } else {
        newslot = (*trigdata).tg_trigslot;
    }

    /*
     * We should not even consider checking the row if it is no longer valid,
     * since it was either deleted (so the deferred check should be skipped)
     * or updated (in which case only the latest version of the row should be
     * checked).  Test its liveness according to SnapshotSelf.  We need pin
     * and lock on the buffer to call HeapTupleSatisfiesVisibility.  Caller
     * should be holding pin, but not lock.
     */
    if !table_tuple_satisfies_snapshot((*trigdata).tg_relation, newslot, SnapshotSelf()) {
        return PointerGetDatum(null_mut::<c_void>());
    }

    fk_rel = (*trigdata).tg_relation;

    match ri_NullCheck(RelationGetDescr(fk_rel), newslot, riinfo, false) {
        RI_KEYS_ALL_NULL => {
            /*
             * No further check needed - an all-NULL key passes every type of
             * foreign key constraint.
             */
            return PointerGetDatum(null_mut::<c_void>());
        }

        RI_KEYS_SOME_NULL => {
            /*
             * This is the only case that differs between the three kinds of
             * MATCH.
             *
             * The C switches on the char confmatchtype; the cases are char
             * constants, compared here in char.
             */
            match (*riinfo).confmatchtype {
                m if m == FKCONSTR_MATCH_FULL as c_char => {
                    /*
                     * Not allowed - MATCH FULL says either all or none of the
                     * attributes can be NULLs
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FOREIGN_KEY_VIOLATION),
                        errmsg!(
                            "insert or update on table \"%s\" violates foreign key constraint \"%s\"",
                            RelationGetRelationName(fk_rel),
                            NameStr(&raw const (*riinfo).conname)
                        ),
                        errdetail!(
                            "MATCH FULL does not allow mixing of null and nonnull key values."
                        ),
                        errtableconstraint(fk_rel, NameStr(&raw const (*riinfo).conname))
                    );
                    /* return PointerGetDatum(NULL); -- not reached */
                }

                m if m == FKCONSTR_MATCH_SIMPLE as c_char => {
                    /*
                     * MATCH SIMPLE - if ANY column is null, the key passes
                     * the constraint.
                     */
                    return PointerGetDatum(null_mut::<c_void>());
                }

                #[cfg(NOT_USED)]
                m if m == FKCONSTR_MATCH_PARTIAL as c_char => {
                    /*
                     * MATCH PARTIAL - all non-null columns must match. (not
                     * implemented, can be done by modifying the query below
                     * to only include non-null columns, or by writing a
                     * special version here)
                     */
                    /* break; */
                }

                _ => {}
            }

            /*
             * The C falls through from here into the RI_KEYS_NONE_NULL case,
             * whose only statement is its break: control goes on below the
             * switch.
             */
        }

        RI_KEYS_NONE_NULL => {
            /*
             * Have a full qualified key - continue below for all three kinds
             * of MATCH.
             */
        }

        _ => {}
    }

    /*
     * Fast path: probe the PK unique index directly, bypassing SPI.
     *
     * For non-partitioned, non-temporal FKs, we can skip the SPI machinery
     * (plan cache, executor setup, etc.) and do a direct index scan + tuple
     * lock.  This is semantically equivalent to the SPI path below but avoids
     * the per-row executor overhead.
     *
     * ri_FastPathCheck() reports the violation itself if no matching PK row
     * is found.  It returns false if the checks made after opening the
     * relations, on the index and on whether the FK values need a coercion to
     * reach the equality operator's input type, require a SPI fallback.
     */
    if ri_fastpath_is_applicable(riinfo) && ri_FastPathCheck(riinfo, fk_rel, newslot) {
        return PointerGetDatum(null_mut::<c_void>());
    }

    SPI_connect();

    /*
     * pk_rel is opened in RowShareLock mode since that's what our eventual
     * SELECT FOR KEY SHARE will get on it.
     */
    pk_rel = table_open((*riinfo).pk_relid, RowShareLock);

    /* Fetch or prepare a saved plan for the real check */
    ri_BuildQueryKey(qkey.as_mut_ptr(), riinfo, RI_PLAN_CHECK_LOOKUPPK);

    qplan = ri_FetchPreparedPlan(qkey.as_mut_ptr());
    if qplan.is_null() {
        let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
        let mut pkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut attname: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];
        let mut paramname: [c_char; 16] = [0; 16];
        let mut querysep: *const c_char;
        let mut queryoids: [Oid; RI_MAX_NUMKEYS as usize] = [0; RI_MAX_NUMKEYS as usize];
        let pk_only: *const c_char;

        /* ----------
         * The query string built is
         *	SELECT 1 FROM [ONLY] <pktable> x WHERE pkatt1 = $1 [AND ...]
         *		   FOR KEY SHARE OF x
         * The type id's for the $ parameters are those of the
         * corresponding FK attributes.
         *
         * But for temporal FKs we need to make sure
         * the FK's range is completely covered.
         * So we use this query instead:
         *  SELECT 1
         *	FROM	(
         *		SELECT pkperiodatt AS r
         *		FROM   [ONLY] pktable x
         *		WHERE  pkatt1 = $1 [AND ...]
         *		AND    pkperiodatt && $n
         *		FOR KEY SHARE OF x
         *	) x1
         *  HAVING $n <@ range_agg(x1.r)
         * Note if FOR KEY SHARE ever allows GROUP BY and HAVING
         * we can make this a bit simpler.
         * ----------
         */
        initStringInfo(querybuf.as_mut_ptr());
        pk_only = if (*(*pk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"".as_ptr()
        } else {
            c"ONLY ".as_ptr()
        };
        quoteRelationName(pkrelname.as_mut_ptr(), pk_rel);
        if (*riinfo).hasperiod {
            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(
                    pk_rel,
                    (*riinfo).pk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
                ),
            );

            appendStringInfo!(
                querybuf.as_mut_ptr(),
                "SELECT 1 FROM (SELECT %s AS r FROM %s%s x",
                attname.as_ptr(),
                pk_only,
                pkrelname.as_ptr()
            );
        } else {
            appendStringInfo!(
                querybuf.as_mut_ptr(),
                "SELECT 1 FROM %s%s x",
                pk_only,
                pkrelname.as_ptr()
            );
        }
        querysep = c"WHERE".as_ptr();
        let mut i: c_int = 0;
        while i < (*riinfo).nkeys {
            let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
            let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int),
            );
            sprintf!(paramname.as_mut_ptr(), "$%d", i + 1);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                querysep,
                attname.as_ptr(),
                pk_type,
                (*riinfo).pf_eq_oprs[i as usize],
                paramname.as_ptr(),
                fk_type,
            );
            querysep = c"AND".as_ptr();
            queryoids[i as usize] = fk_type;
            i += 1;
        }
        appendStringInfoString(querybuf.as_mut_ptr(), c" FOR KEY SHARE OF x".as_ptr());
        if (*riinfo).hasperiod {
            let fk_type: Oid = RIAttType(
                fk_rel,
                (*riinfo).fk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
            );

            appendStringInfoString(querybuf.as_mut_ptr(), c") x1 HAVING ".as_ptr());
            sprintf!(paramname.as_mut_ptr(), "$%d", (*riinfo).nkeys);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                c"".as_ptr(),
                paramname.as_ptr(),
                fk_type,
                (*riinfo).agged_period_contained_by_oper,
                c"pg_catalog.range_agg".as_ptr(),
                ANYMULTIRANGEOID as Oid,
            );
            appendStringInfoString(querybuf.as_mut_ptr(), c"(x1.r)".as_ptr());
        }

        /* Prepare and save the plan */
        qplan = ri_PlanCheck(
            (*querybuf.as_ptr()).data,
            (*riinfo).nkeys,
            queryoids.as_mut_ptr(),
            qkey.as_mut_ptr(),
            fk_rel,
            pk_rel,
        );
    }

    /*
     * Now check that foreign key exists in PK table
     *
     * XXX detectNewRows must be true when a partitioned table is on the
     * referenced side.  The reason is that our snapshot must be fresh in
     * order for the hack in find_inheritance_children() to work.
     */
    ri_PerformCheck(
        riinfo,
        qkey.as_mut_ptr(),
        qplan,
        fk_rel,
        pk_rel,
        null_mut(),
        newslot,
        false,
        (*(*pk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char,
        SPI_OK_SELECT,
    );

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    table_close(pk_rel, RowShareLock);

    PointerGetDatum(null_mut::<c_void>())
}

/*
 * RI_FKey_check_ins -
 *
 * Check foreign key existence at insert event on FK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_check_ins(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_check_ins".as_ptr(), RI_TRIGTYPE_INSERT);

    /* Share code with UPDATE case. */
    RI_FKey_check((*fcinfo).context as *mut TriggerData)
}

/*
 * RI_FKey_check_upd -
 *
 * Check foreign key existence at update event on FK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_check_upd(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_check_upd".as_ptr(), RI_TRIGTYPE_UPDATE);

    /* Share code with INSERT case. */
    RI_FKey_check((*fcinfo).context as *mut TriggerData)
}

/*
 * ri_Check_Pk_Match
 *
 * Check to see if another PK row has been created that provides the same
 * key values as the "oldslot" that's been modified or deleted in our trigger
 * event.  Returns true if a match is found in the PK table.
 *
 * We assume the caller checked that the oldslot contains no NULL key values,
 * since otherwise a match is impossible.
 */
unsafe fn ri_Check_Pk_Match(
    pk_rel: Relation,
    fk_rel: Relation,
    oldslot: *mut TupleTableSlot,
    riinfo: *const RI_ConstraintInfo,
) -> bool {
    pg_func!(ri_Check_Pk_Match);
    let mut qplan: SPIPlanPtr;
    let mut qkey = MaybeUninit::<RI_QueryKey>::uninit();
    let result: bool;

    /* Only called for non-null rows */
    Assert!(ri_NullCheck(RelationGetDescr(pk_rel), oldslot, riinfo, true) == RI_KEYS_NONE_NULL);

    SPI_connect();

    /*
     * Fetch or prepare a saved plan for checking PK table with values coming
     * from a PK row
     */
    ri_BuildQueryKey(qkey.as_mut_ptr(), riinfo, RI_PLAN_CHECK_LOOKUPPK_FROM_PK);

    qplan = ri_FetchPreparedPlan(qkey.as_mut_ptr());
    if qplan.is_null() {
        let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
        let mut pkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut attname: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];
        let mut paramname: [c_char; 16] = [0; 16];
        let mut querysep: *const c_char;
        let pk_only: *const c_char;
        let mut queryoids: [Oid; RI_MAX_NUMKEYS as usize] = [0; RI_MAX_NUMKEYS as usize];

        /* ----------
         * The query string built is
         *	SELECT 1 FROM [ONLY] <pktable> x WHERE pkatt1 = $1 [AND ...]
         *		   FOR KEY SHARE OF x
         * The type id's for the $ parameters are those of the
         * PK attributes themselves.
         *
         * But for temporal FKs we need to make sure
         * the old PK's range is completely covered.
         * So we use this query instead:
         *  SELECT 1
         *  FROM    (
         *	  SELECT pkperiodatt AS r
         *	  FROM   [ONLY] pktable x
         *	  WHERE  pkatt1 = $1 [AND ...]
         *	  AND    pkperiodatt && $n
         *	  FOR KEY SHARE OF x
         *  ) x1
         *  HAVING $n <@ range_agg(x1.r)
         * Note if FOR KEY SHARE ever allows GROUP BY and HAVING
         * we can make this a bit simpler.
         * ----------
         */
        initStringInfo(querybuf.as_mut_ptr());
        pk_only = if (*(*pk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"".as_ptr()
        } else {
            c"ONLY ".as_ptr()
        };
        quoteRelationName(pkrelname.as_mut_ptr(), pk_rel);
        if (*riinfo).hasperiod {
            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(
                    pk_rel,
                    (*riinfo).pk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
                ),
            );

            appendStringInfo!(
                querybuf.as_mut_ptr(),
                "SELECT 1 FROM (SELECT %s AS r FROM %s%s x",
                attname.as_ptr(),
                pk_only,
                pkrelname.as_ptr()
            );
        } else {
            appendStringInfo!(
                querybuf.as_mut_ptr(),
                "SELECT 1 FROM %s%s x",
                pk_only,
                pkrelname.as_ptr()
            );
        }
        querysep = c"WHERE".as_ptr();
        let mut i: c_int = 0;
        while i < (*riinfo).nkeys {
            let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int),
            );
            sprintf!(paramname.as_mut_ptr(), "$%d", i + 1);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                querysep,
                attname.as_ptr(),
                pk_type,
                (*riinfo).pp_eq_oprs[i as usize],
                paramname.as_ptr(),
                pk_type,
            );
            querysep = c"AND".as_ptr();
            queryoids[i as usize] = pk_type;
            i += 1;
        }
        appendStringInfoString(querybuf.as_mut_ptr(), c" FOR KEY SHARE OF x".as_ptr());
        if (*riinfo).hasperiod {
            let fk_type: Oid = RIAttType(
                fk_rel,
                (*riinfo).fk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
            );

            appendStringInfoString(querybuf.as_mut_ptr(), c") x1 HAVING ".as_ptr());
            sprintf!(paramname.as_mut_ptr(), "$%d", (*riinfo).nkeys);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                c"".as_ptr(),
                paramname.as_ptr(),
                fk_type,
                (*riinfo).agged_period_contained_by_oper,
                c"pg_catalog.range_agg".as_ptr(),
                ANYMULTIRANGEOID as Oid,
            );
            appendStringInfoString(querybuf.as_mut_ptr(), c"(x1.r)".as_ptr());
        }

        /* Prepare and save the plan */
        qplan = ri_PlanCheck(
            (*querybuf.as_ptr()).data,
            (*riinfo).nkeys,
            queryoids.as_mut_ptr(),
            qkey.as_mut_ptr(),
            fk_rel,
            pk_rel,
        );
    }

    /*
     * We have a plan now. Run it.
     */
    result = ri_PerformCheck(
        riinfo,
        qkey.as_mut_ptr(),
        qplan,
        fk_rel,
        pk_rel,
        oldslot,
        null_mut(),
        false,
        true, /* treat like update */
        SPI_OK_SELECT,
    );

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    result
}

/*
 * RI_FKey_noaction_del -
 *
 * Give an error and roll back the current transaction if the
 * delete has resulted in a violation of the given referential
 * integrity constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_noaction_del(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_noaction_del".as_ptr(), RI_TRIGTYPE_DELETE);

    /* Share code with RESTRICT/UPDATE cases. */
    ri_restrict((*fcinfo).context as *mut TriggerData, true)
}

/*
 * RI_FKey_restrict_del -
 *
 * Restrict delete from PK table to rows unreferenced by foreign key.
 *
 * The SQL standard intends that this referential action occur exactly when
 * the delete is performed, rather than after.  This appears to be
 * the only difference between "NO ACTION" and "RESTRICT".  In Postgres
 * we still implement this as an AFTER trigger, but it's non-deferrable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_restrict_del(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_restrict_del".as_ptr(), RI_TRIGTYPE_DELETE);

    /* Share code with NO ACTION/UPDATE cases. */
    ri_restrict((*fcinfo).context as *mut TriggerData, false)
}

/*
 * RI_FKey_noaction_upd -
 *
 * Give an error and roll back the current transaction if the
 * update has resulted in a violation of the given referential
 * integrity constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_noaction_upd(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_noaction_upd".as_ptr(), RI_TRIGTYPE_UPDATE);

    /* Share code with RESTRICT/DELETE cases. */
    ri_restrict((*fcinfo).context as *mut TriggerData, true)
}

/*
 * RI_FKey_restrict_upd -
 *
 * Restrict update of PK to rows unreferenced by foreign key.
 *
 * The SQL standard intends that this referential action occur exactly when
 * the update is performed, rather than after.  This appears to be
 * the only difference between "NO ACTION" and "RESTRICT".  In Postgres
 * we still implement this as an AFTER trigger, but it's non-deferrable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_restrict_upd(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_restrict_upd".as_ptr(), RI_TRIGTYPE_UPDATE);

    /* Share code with NO ACTION/DELETE cases. */
    ri_restrict((*fcinfo).context as *mut TriggerData, false)
}

/*
 * ri_restrict -
 *
 * Common code for ON DELETE RESTRICT, ON DELETE NO ACTION,
 * ON UPDATE RESTRICT, and ON UPDATE NO ACTION.
 */
unsafe fn ri_restrict(trigdata: *mut TriggerData, is_no_action: bool) -> Datum {
    pg_func!(ri_restrict);
    let riinfo: *const RI_ConstraintInfo;
    let fk_rel: Relation;
    let pk_rel: Relation;
    let oldslot: *mut TupleTableSlot;
    let mut qkey = MaybeUninit::<RI_QueryKey>::uninit();
    let mut qplan: SPIPlanPtr;

    riinfo = ri_FetchConstraintInfo((*trigdata).tg_trigger, (*trigdata).tg_relation, true);

    /*
     * Get the relation descriptors of the FK and PK tables and the old tuple.
     *
     * fk_rel is opened in RowShareLock mode since that's what our eventual
     * SELECT FOR KEY SHARE will get on it.
     */
    fk_rel = table_open((*riinfo).fk_relid, RowShareLock);
    pk_rel = (*trigdata).tg_relation;
    oldslot = (*trigdata).tg_trigslot;

    /*
     * If another PK row now exists providing the old key values, we should
     * not do anything.  However, this check should only be made in the NO
     * ACTION case; in RESTRICT cases we don't wish to allow another row to be
     * substituted.
     *
     * If the foreign key has PERIOD, we incorporate looking for replacement
     * rows in the main SQL query below, so we needn't do it here.
     */
    if is_no_action && !(*riinfo).hasperiod && ri_Check_Pk_Match(pk_rel, fk_rel, oldslot, riinfo) {
        table_close(fk_rel, RowShareLock);
        return PointerGetDatum(null_mut::<c_void>());
    }

    SPI_connect();

    /*
     * Fetch or prepare a saved plan for the restrict lookup (it's the same
     * query for delete and update cases)
     */
    ri_BuildQueryKey(
        qkey.as_mut_ptr(),
        riinfo,
        if is_no_action {
            RI_PLAN_NO_ACTION
        } else {
            RI_PLAN_RESTRICT
        },
    );

    qplan = ri_FetchPreparedPlan(qkey.as_mut_ptr());
    if qplan.is_null() {
        let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
        let mut pkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut fkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut attname: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];
        let mut periodattname: [c_char; MAX_QUOTED_NAME_LEN as usize] =
            [0; MAX_QUOTED_NAME_LEN as usize];
        let mut paramname: [c_char; 16] = [0; 16];
        let mut querysep: *const c_char;
        let mut queryoids: [Oid; RI_MAX_NUMKEYS as usize] = [0; RI_MAX_NUMKEYS as usize];
        let fk_only: *const c_char;

        /* ----------
         * The query string built is
         *	SELECT 1 FROM [ONLY] <fktable> x WHERE $1 = fkatt1 [AND ...]
         *		   FOR KEY SHARE OF x
         * The type id's for the $ parameters are those of the
         * corresponding PK attributes.
         * ----------
         */
        initStringInfo(querybuf.as_mut_ptr());
        fk_only = if (*(*fk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"".as_ptr()
        } else {
            c"ONLY ".as_ptr()
        };
        quoteRelationName(fkrelname.as_mut_ptr(), fk_rel);
        appendStringInfo!(
            querybuf.as_mut_ptr(),
            "SELECT 1 FROM %s%s x",
            fk_only,
            fkrelname.as_ptr()
        );
        querysep = c"WHERE".as_ptr();
        let mut i: c_int = 0;
        while i < (*riinfo).nkeys {
            let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
            let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
            );
            sprintf!(paramname.as_mut_ptr(), "$%d", i + 1);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                querysep,
                paramname.as_ptr(),
                pk_type,
                (*riinfo).pf_eq_oprs[i as usize],
                attname.as_ptr(),
                fk_type,
            );
            querysep = c"AND".as_ptr();
            queryoids[i as usize] = pk_type;
            i += 1;
        }

        /*----------
         * For temporal foreign keys, a reference could still be valid if the
         * referenced range didn't change too much.  Also if a referencing
         * range extends past the current PK row, we don't want to check that
         * part: some other PK row should fulfill it.  We only want to check
         * the part matching the PK record we've changed.  Therefore to find
         * invalid records we do this:
         *
         * SELECT 1 FROM [ONLY] <fktable> x WHERE $1 = x.fkatt1 [AND ...]
         * -- begin temporal
         * AND $n && x.fkperiod
         * AND NOT coalesce((x.fkperiod * $n) <@
         *  (SELECT range_agg(r)
         *   FROM (SELECT y.pkperiod r
         *         FROM [ONLY] <pktable> y
         *         WHERE $1 = y.pkatt1 [AND ...] AND $n && y.pkperiod
         *         FOR KEY SHARE OF y) y2), false)
         * -- end temporal
         * FOR KEY SHARE OF x
         *
         * We need the coalesce in case the first subquery returns no rows.
         * We need the second subquery because FOR KEY SHARE doesn't support
         * aggregate queries.
         */
        if (*riinfo).hasperiod && is_no_action {
            let pk_period_type: Oid = RIAttType(
                pk_rel,
                (*riinfo).pk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
            );
            let fk_period_type: Oid = RIAttType(
                fk_rel,
                (*riinfo).fk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
            );
            let mut intersectbuf = MaybeUninit::<StringInfoData>::uninit();
            let mut replacementsbuf = MaybeUninit::<StringInfoData>::uninit();
            let pk_only: *mut c_char =
                if (*(*pk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
                    c"".as_ptr().cast_mut()
                } else {
                    c"ONLY ".as_ptr().cast_mut()
                };

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(
                    fk_rel,
                    (*riinfo).fk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
                ),
            );
            sprintf!(paramname.as_mut_ptr(), "$%d", (*riinfo).nkeys);

            appendStringInfoString(querybuf.as_mut_ptr(), c" AND NOT coalesce(".as_ptr());

            /* Intersect the fk with the old pk range */
            initStringInfo(intersectbuf.as_mut_ptr());
            appendStringInfoChar(intersectbuf.as_mut_ptr(), b'(' as c_char);
            ri_GenerateQual(
                intersectbuf.as_mut_ptr(),
                c"".as_ptr(),
                attname.as_ptr(),
                fk_period_type,
                (*riinfo).period_intersect_oper,
                paramname.as_ptr(),
                pk_period_type,
            );
            appendStringInfoChar(intersectbuf.as_mut_ptr(), b')' as c_char);

            /* Find the remaining history */
            initStringInfo(replacementsbuf.as_mut_ptr());
            appendStringInfoString(
                replacementsbuf.as_mut_ptr(),
                c"(SELECT pg_catalog.range_agg(r) FROM ".as_ptr(),
            );

            quoteOneName(
                periodattname.as_mut_ptr(),
                RIAttName(
                    pk_rel,
                    (*riinfo).pk_attnums[((*riinfo).nkeys - 1) as usize] as c_int,
                ),
            );
            quoteRelationName(pkrelname.as_mut_ptr(), pk_rel);
            appendStringInfo!(
                replacementsbuf.as_mut_ptr(),
                "(SELECT y.%s r FROM %s%s y",
                periodattname.as_ptr(),
                pk_only,
                pkrelname.as_ptr()
            );

            /* Restrict pk rows to what matches */
            querysep = c"WHERE".as_ptr();
            let mut i: c_int = 0;
            while i < (*riinfo).nkeys {
                let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);

                quoteOneName(
                    attname.as_mut_ptr(),
                    RIAttName(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int),
                );
                sprintf!(paramname.as_mut_ptr(), "$%d", i + 1);
                ri_GenerateQual(
                    replacementsbuf.as_mut_ptr(),
                    querysep,
                    paramname.as_ptr(),
                    pk_type,
                    (*riinfo).pp_eq_oprs[i as usize],
                    attname.as_ptr(),
                    pk_type,
                );
                querysep = c"AND".as_ptr();
                queryoids[i as usize] = pk_type;
                i += 1;
            }
            appendStringInfoString(
                replacementsbuf.as_mut_ptr(),
                c" FOR KEY SHARE OF y) y2)".as_ptr(),
            );

            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                c"".as_ptr(),
                (*intersectbuf.as_ptr()).data,
                fk_period_type,
                (*riinfo).agged_period_contained_by_oper,
                (*replacementsbuf.as_ptr()).data,
                ANYMULTIRANGEOID as Oid,
            );
            /* end of coalesce: */
            appendStringInfoString(querybuf.as_mut_ptr(), c", false)".as_ptr());
        }

        appendStringInfoString(querybuf.as_mut_ptr(), c" FOR KEY SHARE OF x".as_ptr());

        /* Prepare and save the plan */
        qplan = ri_PlanCheck(
            (*querybuf.as_ptr()).data,
            (*riinfo).nkeys,
            queryoids.as_mut_ptr(),
            qkey.as_mut_ptr(),
            fk_rel,
            pk_rel,
        );
    }

    /*
     * We have a plan now. Run it to check for existing references.
     */
    ri_PerformCheck(
        riinfo,
        qkey.as_mut_ptr(),
        qplan,
        fk_rel,
        pk_rel,
        oldslot,
        null_mut(),
        !is_no_action,
        true, /* must detect new rows */
        SPI_OK_SELECT,
    );

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    table_close(fk_rel, RowShareLock);

    PointerGetDatum(null_mut::<c_void>())
}

/*
 * RI_FKey_cascade_del -
 *
 * Cascaded delete foreign key references at delete event on PK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_cascade_del(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(RI_FKey_cascade_del);
    let trigdata: *mut TriggerData = (*fcinfo).context as *mut TriggerData;
    let riinfo: *const RI_ConstraintInfo;
    let fk_rel: Relation;
    let pk_rel: Relation;
    let oldslot: *mut TupleTableSlot;
    let mut qkey = MaybeUninit::<RI_QueryKey>::uninit();
    let mut qplan: SPIPlanPtr;

    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_cascade_del".as_ptr(), RI_TRIGTYPE_DELETE);

    riinfo = ri_FetchConstraintInfo((*trigdata).tg_trigger, (*trigdata).tg_relation, true);

    /*
     * Get the relation descriptors of the FK and PK tables and the old tuple.
     *
     * fk_rel is opened in RowExclusiveLock mode since that's what our
     * eventual DELETE will get on it.
     */
    fk_rel = table_open((*riinfo).fk_relid, RowExclusiveLock);
    pk_rel = (*trigdata).tg_relation;
    oldslot = (*trigdata).tg_trigslot;

    SPI_connect();

    /* Fetch or prepare a saved plan for the cascaded delete */
    ri_BuildQueryKey(qkey.as_mut_ptr(), riinfo, RI_PLAN_CASCADE_ONDELETE);

    qplan = ri_FetchPreparedPlan(qkey.as_mut_ptr());
    if qplan.is_null() {
        let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
        let mut fkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut attname: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];
        let mut paramname: [c_char; 16] = [0; 16];
        let mut querysep: *const c_char;
        let mut queryoids: [Oid; RI_MAX_NUMKEYS as usize] = [0; RI_MAX_NUMKEYS as usize];
        let fk_only: *const c_char;

        /* ----------
         * The query string built is
         *	DELETE FROM [ONLY] <fktable> WHERE $1 = fkatt1 [AND ...]
         * The type id's for the $ parameters are those of the
         * corresponding PK attributes.
         * ----------
         */
        initStringInfo(querybuf.as_mut_ptr());
        fk_only = if (*(*fk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"".as_ptr()
        } else {
            c"ONLY ".as_ptr()
        };
        quoteRelationName(fkrelname.as_mut_ptr(), fk_rel);
        appendStringInfo!(
            querybuf.as_mut_ptr(),
            "DELETE FROM %s%s",
            fk_only,
            fkrelname.as_ptr()
        );
        querysep = c"WHERE".as_ptr();
        let mut i: c_int = 0;
        while i < (*riinfo).nkeys {
            let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
            let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
            );
            sprintf!(paramname.as_mut_ptr(), "$%d", i + 1);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                querysep,
                paramname.as_ptr(),
                pk_type,
                (*riinfo).pf_eq_oprs[i as usize],
                attname.as_ptr(),
                fk_type,
            );
            querysep = c"AND".as_ptr();
            queryoids[i as usize] = pk_type;
            i += 1;
        }

        /* Prepare and save the plan */
        qplan = ri_PlanCheck(
            (*querybuf.as_ptr()).data,
            (*riinfo).nkeys,
            queryoids.as_mut_ptr(),
            qkey.as_mut_ptr(),
            fk_rel,
            pk_rel,
        );
    }

    /*
     * We have a plan now. Build up the arguments from the key values in the
     * deleted PK tuple and delete the referencing rows
     */
    ri_PerformCheck(
        riinfo,
        qkey.as_mut_ptr(),
        qplan,
        fk_rel,
        pk_rel,
        oldslot,
        null_mut(),
        false,
        true, /* must detect new rows */
        SPI_OK_DELETE,
    );

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    table_close(fk_rel, RowExclusiveLock);

    PointerGetDatum(null_mut::<c_void>())
}

/*
 * RI_FKey_cascade_upd -
 *
 * Cascaded update foreign key references at update event on PK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_cascade_upd(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(RI_FKey_cascade_upd);
    let trigdata: *mut TriggerData = (*fcinfo).context as *mut TriggerData;
    let riinfo: *const RI_ConstraintInfo;
    let fk_rel: Relation;
    let pk_rel: Relation;
    let newslot: *mut TupleTableSlot;
    let oldslot: *mut TupleTableSlot;
    let mut qkey = MaybeUninit::<RI_QueryKey>::uninit();
    let mut qplan: SPIPlanPtr;

    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_cascade_upd".as_ptr(), RI_TRIGTYPE_UPDATE);

    riinfo = ri_FetchConstraintInfo((*trigdata).tg_trigger, (*trigdata).tg_relation, true);

    /*
     * Get the relation descriptors of the FK and PK tables and the new and
     * old tuple.
     *
     * fk_rel is opened in RowExclusiveLock mode since that's what our
     * eventual UPDATE will get on it.
     */
    fk_rel = table_open((*riinfo).fk_relid, RowExclusiveLock);
    pk_rel = (*trigdata).tg_relation;
    newslot = (*trigdata).tg_newslot;
    oldslot = (*trigdata).tg_trigslot;

    SPI_connect();

    /* Fetch or prepare a saved plan for the cascaded update */
    ri_BuildQueryKey(qkey.as_mut_ptr(), riinfo, RI_PLAN_CASCADE_ONUPDATE);

    qplan = ri_FetchPreparedPlan(qkey.as_mut_ptr());
    if qplan.is_null() {
        let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
        let mut qualbuf = MaybeUninit::<StringInfoData>::uninit();
        let mut fkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut attname: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];
        let mut paramname: [c_char; 16] = [0; 16];
        let mut querysep: *const c_char;
        let mut qualsep: *const c_char;
        let mut queryoids: [Oid; (RI_MAX_NUMKEYS * 2) as usize] =
            [0; (RI_MAX_NUMKEYS * 2) as usize];
        let fk_only: *const c_char;

        /* ----------
         * The query string built is
         *	UPDATE [ONLY] <fktable> SET fkatt1 = $1 [, ...]
         *			WHERE $n = fkatt1 [AND ...]
         * The type id's for the $ parameters are those of the
         * corresponding PK attributes.  Note that we are assuming
         * there is an assignment cast from the PK to the FK type;
         * else the parser will fail.
         * ----------
         */
        initStringInfo(querybuf.as_mut_ptr());
        initStringInfo(qualbuf.as_mut_ptr());
        fk_only = if (*(*fk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"".as_ptr()
        } else {
            c"ONLY ".as_ptr()
        };
        quoteRelationName(fkrelname.as_mut_ptr(), fk_rel);
        appendStringInfo!(
            querybuf.as_mut_ptr(),
            "UPDATE %s%s SET",
            fk_only,
            fkrelname.as_ptr()
        );
        querysep = c"".as_ptr();
        qualsep = c"WHERE".as_ptr();
        let mut i: c_int = 0;
        let mut j: c_int = (*riinfo).nkeys;
        while i < (*riinfo).nkeys {
            let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
            let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
            );
            appendStringInfo!(
                querybuf.as_mut_ptr(),
                "%s %s = $%d",
                querysep,
                attname.as_ptr(),
                i + 1
            );
            sprintf!(paramname.as_mut_ptr(), "$%d", j + 1);
            ri_GenerateQual(
                qualbuf.as_mut_ptr(),
                qualsep,
                paramname.as_ptr(),
                pk_type,
                (*riinfo).pf_eq_oprs[i as usize],
                attname.as_ptr(),
                fk_type,
            );
            querysep = c",".as_ptr();
            qualsep = c"AND".as_ptr();
            queryoids[i as usize] = pk_type;
            queryoids[j as usize] = pk_type;
            i += 1;
            j += 1;
        }
        appendBinaryStringInfo(
            querybuf.as_mut_ptr(),
            (*qualbuf.as_ptr()).data as *const c_void,
            (*qualbuf.as_ptr()).len,
        );

        /* Prepare and save the plan */
        qplan = ri_PlanCheck(
            (*querybuf.as_ptr()).data,
            (*riinfo).nkeys * 2,
            queryoids.as_mut_ptr(),
            qkey.as_mut_ptr(),
            fk_rel,
            pk_rel,
        );
    }

    /*
     * We have a plan now. Run it to update the existing references.
     */
    ri_PerformCheck(
        riinfo,
        qkey.as_mut_ptr(),
        qplan,
        fk_rel,
        pk_rel,
        oldslot,
        newslot,
        false,
        true, /* must detect new rows */
        SPI_OK_UPDATE,
    );

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    table_close(fk_rel, RowExclusiveLock);

    PointerGetDatum(null_mut::<c_void>())
}

/*
 * RI_FKey_setnull_del -
 *
 * Set foreign key references to NULL values at delete event on PK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_setnull_del(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_setnull_del".as_ptr(), RI_TRIGTYPE_DELETE);

    /* Share code with UPDATE case */
    ri_set(
        (*fcinfo).context as *mut TriggerData,
        true,
        RI_TRIGTYPE_DELETE,
    )
}

/*
 * RI_FKey_setnull_upd -
 *
 * Set foreign key references to NULL at update event on PK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_setnull_upd(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(fcinfo, c"RI_FKey_setnull_upd".as_ptr(), RI_TRIGTYPE_UPDATE);

    /* Share code with DELETE case */
    ri_set(
        (*fcinfo).context as *mut TriggerData,
        true,
        RI_TRIGTYPE_UPDATE,
    )
}

/*
 * RI_FKey_setdefault_del -
 *
 * Set foreign key references to defaults at delete event on PK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_setdefault_del(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(
        fcinfo,
        c"RI_FKey_setdefault_del".as_ptr(),
        RI_TRIGTYPE_DELETE,
    );

    /* Share code with UPDATE case */
    ri_set(
        (*fcinfo).context as *mut TriggerData,
        false,
        RI_TRIGTYPE_DELETE,
    )
}

/*
 * RI_FKey_setdefault_upd -
 *
 * Set foreign key references to defaults at update event on PK table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_setdefault_upd(fcinfo: FunctionCallInfo) -> Datum {
    /* Check that this is a valid trigger call on the right time and event. */
    ri_CheckTrigger(
        fcinfo,
        c"RI_FKey_setdefault_upd".as_ptr(),
        RI_TRIGTYPE_UPDATE,
    );

    /* Share code with DELETE case */
    ri_set(
        (*fcinfo).context as *mut TriggerData,
        false,
        RI_TRIGTYPE_UPDATE,
    )
}

/*
 * ri_set -
 *
 * Common code for ON DELETE SET NULL, ON DELETE SET DEFAULT, ON UPDATE SET
 * NULL, and ON UPDATE SET DEFAULT.
 */
unsafe fn ri_set(trigdata: *mut TriggerData, is_set_null: bool, tgkind: c_int) -> Datum {
    pg_func!(ri_set);
    let riinfo: *const RI_ConstraintInfo;
    let fk_rel: Relation;
    let pk_rel: Relation;
    let oldslot: *mut TupleTableSlot;
    let mut qkey = MaybeUninit::<RI_QueryKey>::uninit();
    let mut qplan: SPIPlanPtr;
    let queryno: int32;

    riinfo = ri_FetchConstraintInfo((*trigdata).tg_trigger, (*trigdata).tg_relation, true);

    /*
     * Get the relation descriptors of the FK and PK tables and the old tuple.
     *
     * fk_rel is opened in RowExclusiveLock mode since that's what our
     * eventual UPDATE will get on it.
     */
    fk_rel = table_open((*riinfo).fk_relid, RowExclusiveLock);
    pk_rel = (*trigdata).tg_relation;
    oldslot = (*trigdata).tg_trigslot;

    SPI_connect();

    /*
     * Fetch or prepare a saved plan for the trigger.
     */
    match tgkind {
        RI_TRIGTYPE_UPDATE => {
            queryno = if is_set_null {
                RI_PLAN_SETNULL_ONUPDATE
            } else {
                RI_PLAN_SETDEFAULT_ONUPDATE
            };
        }
        RI_TRIGTYPE_DELETE => {
            queryno = if is_set_null {
                RI_PLAN_SETNULL_ONDELETE
            } else {
                RI_PLAN_SETDEFAULT_ONDELETE
            };
        }
        _ => {
            elog!(ERROR, "invalid tgkind passed to ri_set");
        }
    }

    ri_BuildQueryKey(qkey.as_mut_ptr(), riinfo, queryno);

    qplan = ri_FetchPreparedPlan(qkey.as_mut_ptr());
    if qplan.is_null() {
        let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
        let mut fkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
            [0; MAX_QUOTED_REL_NAME_LEN as usize];
        let mut attname: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];
        let mut paramname: [c_char; 16] = [0; 16];
        let mut querysep: *const c_char;
        let mut qualsep: *const c_char;
        let mut queryoids: [Oid; RI_MAX_NUMKEYS as usize] = [0; RI_MAX_NUMKEYS as usize];
        let fk_only: *const c_char;
        let num_cols_to_set: c_int;
        let set_cols: *const int16;

        match tgkind {
            RI_TRIGTYPE_UPDATE => {
                num_cols_to_set = (*riinfo).nkeys;
                set_cols = (&raw const (*riinfo).fk_attnums).cast::<int16>();
            }
            RI_TRIGTYPE_DELETE => {
                /*
                 * If confdelsetcols are present, then we only update the
                 * columns specified in that array, otherwise we update all
                 * the referencing columns.
                 */
                if (*riinfo).ndelsetcols != 0 {
                    num_cols_to_set = (*riinfo).ndelsetcols;
                    set_cols = (&raw const (*riinfo).confdelsetcols).cast::<int16>();
                } else {
                    num_cols_to_set = (*riinfo).nkeys;
                    set_cols = (&raw const (*riinfo).fk_attnums).cast::<int16>();
                }
            }
            _ => {
                elog!(ERROR, "invalid tgkind passed to ri_set");
            }
        }

        /* ----------
         * The query string built is
         *	UPDATE [ONLY] <fktable> SET fkatt1 = {NULL|DEFAULT} [, ...]
         *			WHERE $1 = fkatt1 [AND ...]
         * The type id's for the $ parameters are those of the
         * corresponding PK attributes.
         * ----------
         */
        initStringInfo(querybuf.as_mut_ptr());
        fk_only = if (*(*fk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"".as_ptr()
        } else {
            c"ONLY ".as_ptr()
        };
        quoteRelationName(fkrelname.as_mut_ptr(), fk_rel);
        appendStringInfo!(
            querybuf.as_mut_ptr(),
            "UPDATE %s%s SET",
            fk_only,
            fkrelname.as_ptr()
        );

        /*
         * Add assignment clauses
         */
        querysep = c"".as_ptr();
        let mut i: c_int = 0;
        while i < num_cols_to_set {
            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(fk_rel, *set_cols.offset(i as isize) as c_int),
            );
            appendStringInfo!(
                querybuf.as_mut_ptr(),
                "%s %s = %s",
                querysep,
                attname.as_ptr(),
                if is_set_null {
                    c"NULL".as_ptr()
                } else {
                    c"DEFAULT".as_ptr()
                }
            );
            querysep = c",".as_ptr();
            i += 1;
        }

        /*
         * Add WHERE clause
         */
        qualsep = c"WHERE".as_ptr();
        let mut i: c_int = 0;
        while i < (*riinfo).nkeys {
            let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
            let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

            quoteOneName(
                attname.as_mut_ptr(),
                RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
            );

            sprintf!(paramname.as_mut_ptr(), "$%d", i + 1);
            ri_GenerateQual(
                querybuf.as_mut_ptr(),
                qualsep,
                paramname.as_ptr(),
                pk_type,
                (*riinfo).pf_eq_oprs[i as usize],
                attname.as_ptr(),
                fk_type,
            );
            qualsep = c"AND".as_ptr();
            queryoids[i as usize] = pk_type;
            i += 1;
        }

        /* Prepare and save the plan */
        qplan = ri_PlanCheck(
            (*querybuf.as_ptr()).data,
            (*riinfo).nkeys,
            queryoids.as_mut_ptr(),
            qkey.as_mut_ptr(),
            fk_rel,
            pk_rel,
        );
    }

    /*
     * We have a plan now. Run it to update the existing references.
     */
    ri_PerformCheck(
        riinfo,
        qkey.as_mut_ptr(),
        qplan,
        fk_rel,
        pk_rel,
        oldslot,
        null_mut(),
        false,
        true, /* must detect new rows */
        SPI_OK_UPDATE,
    );

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    table_close(fk_rel, RowExclusiveLock);

    if is_set_null {
        return PointerGetDatum(null_mut::<c_void>());
    } else {
        /*
         * If we just deleted or updated the PK row whose key was equal to the
         * FK columns' default values, and a referencing row exists in the FK
         * table, we would have updated that row to the same values it already
         * had --- and RI_FKey_fk_upd_check_required would hence believe no
         * check is necessary.  So we need to do another lookup now and in
         * case a reference still exists, abort the operation.  That is
         * already implemented in the NO ACTION trigger, so just run it. (This
         * recheck is only needed in the SET DEFAULT case, since CASCADE would
         * remove such rows in case of a DELETE operation or would change the
         * FK key values in case of an UPDATE, while SET NULL is certain to
         * result in rows that satisfy the FK constraint.)
         */
        return ri_restrict(trigdata, true);
    }
}

/*
 * RI_FKey_pk_upd_check_required -
 *
 * Check if we really need to fire the RI trigger for an update or delete to a PK
 * relation.  This is called by the AFTER trigger queue manager to see if
 * it can skip queuing an instance of an RI trigger.  Returns true if the
 * trigger must be fired, false if we can prove the constraint will still
 * be satisfied.
 *
 * newslot will be NULL if this is called for a delete.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_pk_upd_check_required(
    trigger: *mut Trigger,
    pk_rel: Relation,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
) -> bool {
    let riinfo: *const RI_ConstraintInfo;

    riinfo = ri_FetchConstraintInfo(trigger, pk_rel, true);

    /*
     * If any old key value is NULL, the row could not have been referenced by
     * an FK row, so no check is needed.
     */
    if ri_NullCheck(RelationGetDescr(pk_rel), oldslot, riinfo, true) != RI_KEYS_NONE_NULL {
        return false;
    }

    /* If all old and new key values are equal, no check is needed */
    if !newslot.is_null() && ri_KeysEqual(pk_rel, oldslot, newslot, riinfo, true) {
        return false;
    }

    /* Else we need to fire the trigger. */
    true
}

/*
 * RI_FKey_fk_upd_check_required -
 *
 * Check if we really need to fire the RI trigger for an update to an FK
 * relation.  This is called by the AFTER trigger queue manager to see if
 * it can skip queuing an instance of an RI trigger.  Returns true if the
 * trigger must be fired, false if we can prove the constraint will still
 * be satisfied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_fk_upd_check_required(
    trigger: *mut Trigger,
    fk_rel: Relation,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
) -> bool {
    let riinfo: *const RI_ConstraintInfo;
    let ri_nullcheck: c_int;

    /*
     * AfterTriggerSaveEvent() handles things such that this function is never
     * called for partitioned tables.
     */
    Assert!((*(*fk_rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char);

    riinfo = ri_FetchConstraintInfo(trigger, fk_rel, false);

    ri_nullcheck = ri_NullCheck(RelationGetDescr(fk_rel), newslot, riinfo, false);

    /*
     * If all new key values are NULL, the row satisfies the constraint, so no
     * check is needed.
     */
    if ri_nullcheck == RI_KEYS_ALL_NULL {
        return false;
    }
    /*
     * If some new key values are NULL, the behavior depends on the match
     * type.
     */
    else if ri_nullcheck == RI_KEYS_SOME_NULL {
        /*
         * The C switches on the char confmatchtype; the cases are char
         * constants, compared here in char.
         */
        match (*riinfo).confmatchtype {
            m if m == FKCONSTR_MATCH_SIMPLE as c_char => {
                /*
                 * If any new key value is NULL, the row must satisfy the
                 * constraint, so no check is needed.
                 */
                return false;
            }

            m if m == FKCONSTR_MATCH_PARTIAL as c_char => {
                /*
                 * Don't know, must run full check.
                 */
            }

            m if m == FKCONSTR_MATCH_FULL as c_char => {
                /*
                 * If some new key values are NULL, the row fails the
                 * constraint.  We must not throw error here, because the row
                 * might get invalidated before the constraint is to be
                 * checked, but we should queue the event to apply the check
                 * later.
                 */
                return true;
            }

            _ => {}
        }
    }

    /*
     * Continues here for no new key values are NULL, or we couldn't decide
     * yet.
     */

    /*
     * If the original row was inserted by our own transaction, we must fire
     * the trigger whether or not the keys are equal.  This is because our
     * UPDATE will invalidate the INSERT so that the INSERT RI trigger will
     * not do anything; so we had better do the UPDATE check.  (We could skip
     * this if we knew the INSERT trigger already fired, but there is no easy
     * way to know that.)
     */
    if slot_is_current_xact_tuple(oldslot) {
        return true;
    }

    /* If all old and new key values are equal, no check is needed */
    if ri_KeysEqual(fk_rel, oldslot, newslot, riinfo, false) {
        return false;
    }

    /* Else we need to fire the trigger. */
    true
}

/*
 * RI_Initial_Check -
 *
 * Check an entire table for non-matching values using a single query.
 * This is not a trigger procedure, but is called during ALTER TABLE
 * ADD FOREIGN KEY to validate the initial table contents.
 *
 * We expect that the caller has made provision to prevent any problems
 * caused by concurrent actions. This could be either by locking rel and
 * pkrel at ShareRowExclusiveLock or higher, or by otherwise ensuring
 * that triggers implementing the checks are already active.
 * Hence, we do not need to lock individual rows for the check.
 *
 * If the check fails because the current user doesn't have permissions
 * to read both tables, return false to let our caller know that they will
 * need to do something else to check the constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_Initial_Check(
    trigger: *mut Trigger,
    fk_rel: Relation,
    pk_rel: Relation,
) -> bool {
    pg_func!(RI_Initial_Check);
    let riinfo: *const RI_ConstraintInfo;
    let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
    let mut pkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
        [0; MAX_QUOTED_REL_NAME_LEN as usize];
    let mut fkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
        [0; MAX_QUOTED_REL_NAME_LEN as usize];
    let mut pkattname: [c_char; (MAX_QUOTED_NAME_LEN + 3) as usize] =
        [0; (MAX_QUOTED_NAME_LEN + 3) as usize];
    let mut fkattname: [c_char; (MAX_QUOTED_NAME_LEN + 3) as usize] =
        [0; (MAX_QUOTED_NAME_LEN + 3) as usize];
    let mut rte: *mut RangeTblEntry;
    let pk_perminfo: *mut RTEPermissionInfo;
    let fk_perminfo: *mut RTEPermissionInfo;
    let mut rtes: *mut List = NIL;
    let mut perminfos: *mut List = NIL;
    let mut sep: *const c_char;
    let fk_only: *const c_char;
    let pk_only: *const c_char;
    let save_nestlevel: c_int;
    let mut workmembuf: [c_char; 32] = [0; 32];
    let spi_result: c_int;
    let qplan: SPIPlanPtr;

    riinfo = ri_FetchConstraintInfo(trigger, fk_rel, false);

    /*
     * Check to make sure current user has enough permissions to do the test
     * query.  (If not, caller can fall back to the trigger method, which
     * works because it changes user IDs on the fly.)
     *
     * XXX are there any other show-stopper conditions to check?
     */
    pk_perminfo = makeNode::<RTEPermissionInfo>(T_RTEPermissionInfo);
    (*pk_perminfo).relid = RelationGetRelid(pk_rel);
    (*pk_perminfo).requiredPerms = ACL_SELECT as AclMode;
    perminfos = lappend(perminfos, pk_perminfo as *mut c_void);
    rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    (*rte).rtekind = RTE_RELATION;
    (*rte).relid = RelationGetRelid(pk_rel);
    (*rte).relkind = (*(*pk_rel).rd_rel).relkind;
    (*rte).rellockmode = AccessShareLock;
    (*rte).perminfoindex = list_length(perminfos) as Index;
    rtes = lappend(rtes, rte as *mut c_void);

    fk_perminfo = makeNode::<RTEPermissionInfo>(T_RTEPermissionInfo);
    (*fk_perminfo).relid = RelationGetRelid(fk_rel);
    (*fk_perminfo).requiredPerms = ACL_SELECT as AclMode;
    perminfos = lappend(perminfos, fk_perminfo as *mut c_void);
    rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    (*rte).rtekind = RTE_RELATION;
    (*rte).relid = RelationGetRelid(fk_rel);
    (*rte).relkind = (*(*fk_rel).rd_rel).relkind;
    (*rte).rellockmode = AccessShareLock;
    (*rte).perminfoindex = list_length(perminfos) as Index;
    rtes = lappend(rtes, rte as *mut c_void);

    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let mut attno: c_int;

        attno = (*riinfo).pk_attnums[i as usize] as c_int - FirstLowInvalidHeapAttributeNumber;
        (*pk_perminfo).selectedCols = bms_add_member((*pk_perminfo).selectedCols, attno);

        attno = (*riinfo).fk_attnums[i as usize] as c_int - FirstLowInvalidHeapAttributeNumber;
        (*fk_perminfo).selectedCols = bms_add_member((*fk_perminfo).selectedCols, attno);
        i += 1;
    }

    if !ExecCheckPermissions(rtes, perminfos, false) {
        return false;
    }

    /*
     * Also punt if RLS is enabled on either table unless this role has the
     * bypassrls right or is the table owner of the table(s) involved which
     * have RLS enabled.
     */
    if !has_bypassrls_privilege(GetUserId())
        && (((*(*pk_rel).rd_rel).relrowsecurity
            && !object_ownercheck(
                RelationRelationId as Oid,
                RelationGetRelid(pk_rel),
                GetUserId(),
            ))
            || ((*(*fk_rel).rd_rel).relrowsecurity
                && !object_ownercheck(
                    RelationRelationId as Oid,
                    RelationGetRelid(fk_rel),
                    GetUserId(),
                )))
    {
        return false;
    }

    /*----------
     * The query string built is:
     *	SELECT fk.keycols FROM [ONLY] relname fk
     *	 LEFT OUTER JOIN [ONLY] pkrelname pk
     *	 ON (pk.pkkeycol1=fk.keycol1 [AND ...])
     *	 WHERE pk.pkkeycol1 IS NULL AND
     * For MATCH SIMPLE:
     *	 (fk.keycol1 IS NOT NULL [AND ...])
     * For MATCH FULL:
     *	 (fk.keycol1 IS NOT NULL [OR ...])
     *
     * We attach COLLATE clauses to the operators when comparing columns
     * that have different collations.
     *----------
     */
    initStringInfo(querybuf.as_mut_ptr());
    appendStringInfoString(querybuf.as_mut_ptr(), c"SELECT ".as_ptr());
    sep = c"".as_ptr();
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        quoteOneName(
            fkattname.as_mut_ptr(),
            RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
        );
        appendStringInfo!(querybuf.as_mut_ptr(), "%sfk.%s", sep, fkattname.as_ptr());
        sep = c", ".as_ptr();
        i += 1;
    }

    quoteRelationName(pkrelname.as_mut_ptr(), pk_rel);
    quoteRelationName(fkrelname.as_mut_ptr(), fk_rel);
    fk_only = if (*(*fk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        c"".as_ptr()
    } else {
        c"ONLY ".as_ptr()
    };
    pk_only = if (*(*pk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        c"".as_ptr()
    } else {
        c"ONLY ".as_ptr()
    };
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        " FROM %s%s fk LEFT OUTER JOIN %s%s pk ON",
        fk_only,
        fkrelname.as_ptr(),
        pk_only,
        pkrelname.as_ptr()
    );

    strcpy(pkattname.as_mut_ptr(), c"pk.".as_ptr());
    strcpy(fkattname.as_mut_ptr(), c"fk.".as_ptr());
    sep = c"(".as_ptr();
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
        let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);
        let pk_coll: Oid = RIAttCollation(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
        let fk_coll: Oid = RIAttCollation(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

        quoteOneName(
            pkattname.as_mut_ptr().add(3),
            RIAttName(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int),
        );
        quoteOneName(
            fkattname.as_mut_ptr().add(3),
            RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
        );
        ri_GenerateQual(
            querybuf.as_mut_ptr(),
            sep,
            pkattname.as_ptr(),
            pk_type,
            (*riinfo).pf_eq_oprs[i as usize],
            fkattname.as_ptr(),
            fk_type,
        );
        if pk_coll != fk_coll {
            ri_GenerateQualCollation(querybuf.as_mut_ptr(), pk_coll);
        }
        sep = c"AND".as_ptr();
        i += 1;
    }

    /*
     * It's sufficient to test any one pk attribute for null to detect a join
     * failure.
     */
    quoteOneName(
        pkattname.as_mut_ptr(),
        RIAttName(pk_rel, (*riinfo).pk_attnums[0] as c_int),
    );
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        ") WHERE pk.%s IS NULL AND (",
        pkattname.as_ptr()
    );

    sep = c"".as_ptr();
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        quoteOneName(
            fkattname.as_mut_ptr(),
            RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
        );
        appendStringInfo!(
            querybuf.as_mut_ptr(),
            "%sfk.%s IS NOT NULL",
            sep,
            fkattname.as_ptr()
        );
        /*
         * The C switches on the char confmatchtype; the cases are char
         * constants, compared here in char.
         */
        match (*riinfo).confmatchtype {
            m if m == FKCONSTR_MATCH_SIMPLE as c_char => {
                sep = c" AND ".as_ptr();
            }
            m if m == FKCONSTR_MATCH_FULL as c_char => {
                sep = c" OR ".as_ptr();
            }
            _ => {}
        }
        i += 1;
    }
    appendStringInfoChar(querybuf.as_mut_ptr(), b')' as c_char);

    /*
     * Temporarily increase work_mem so that the check query can be executed
     * more efficiently.  It seems okay to do this because the query is simple
     * enough to not use a multiple of work_mem, and one typically would not
     * have many large foreign-key validations happening concurrently.  So
     * this seems to meet the criteria for being considered a "maintenance"
     * operation, and accordingly we use maintenance_work_mem.  However, we
     * must also set hash_mem_multiplier to 1, since it is surely not okay to
     * let that get applied to the maintenance_work_mem value.
     *
     * We use the equivalent of a function SET option to allow the setting to
     * persist for exactly the duration of the check query.  guc.c also takes
     * care of undoing the setting on error.
     */
    save_nestlevel = NewGUCNestLevel();

    snprintf!(
        workmembuf.as_mut_ptr(),
        size_of::<[c_char; 32]>(),
        "%d",
        maintenance_work_mem
    );
    set_config_option(
        c"work_mem".as_ptr(),
        workmembuf.as_ptr(),
        PGC_USERSET,
        PGC_S_SESSION,
        GUC_ACTION_SAVE,
        true,
        0,
        false,
    );
    set_config_option(
        c"hash_mem_multiplier".as_ptr(),
        c"1".as_ptr(),
        PGC_USERSET,
        PGC_S_SESSION,
        GUC_ACTION_SAVE,
        true,
        0,
        false,
    );

    SPI_connect();

    /*
     * Generate the plan.  We don't need to cache it, and there are no
     * arguments to the plan.
     */
    qplan = SPI_prepare((*querybuf.as_ptr()).data, 0, null_mut());

    if qplan.is_null() {
        elog!(
            ERROR,
            "SPI_prepare returned %s for %s",
            SPI_result_code_string(SPI_result),
            (*querybuf.as_ptr()).data
        );
    }

    /*
     * Run the plan.  For safety we force a current snapshot to be used. (In
     * transaction-snapshot mode, this arguably violates transaction isolation
     * rules, but we really haven't got much choice.) We don't need to
     * register the snapshot, because SPI_execute_snapshot will see to it. We
     * need at most one tuple returned, so pass limit = 1.
     */
    spi_result = SPI_execute_snapshot(
        qplan,
        null_mut(),
        null_mut(),
        GetLatestSnapshot(),
        InvalidSnapshot,
        true,
        false,
        1,
    );

    /* Check result */
    if spi_result != SPI_OK_SELECT {
        elog!(
            ERROR,
            "SPI_execute_snapshot returned %s",
            SPI_result_code_string(spi_result)
        );
    }

    /* Did we find a tuple violating the constraint? */
    if SPI_processed > 0 {
        let slot: *mut TupleTableSlot;
        let tuple: HeapTuple = *(*SPI_tuptable).vals.offset(0);
        let tupdesc: TupleDesc = (*SPI_tuptable).tupdesc;
        let mut fake_riinfo = MaybeUninit::<RI_ConstraintInfo>::uninit();

        slot = MakeSingleTupleTableSlot(tupdesc, &raw const TTSOpsVirtual);

        heap_deform_tuple(tuple, tupdesc, (*slot).tts_values, (*slot).tts_isnull);
        ExecStoreVirtualTuple(slot);

        /*
         * The columns to look at in the result tuple are 1..N, not whatever
         * they are in the fk_rel.  Hack up riinfo so that the subroutines
         * called here will behave properly.
         *
         * In addition to this, we have to pass the correct tupdesc to
         * ri_ReportViolation, overriding its normal habit of using the pk_rel
         * or fk_rel's tupdesc.
         */
        memcpy(
            fake_riinfo.as_mut_ptr().cast::<c_void>(),
            riinfo.cast::<c_void>(),
            size_of::<RI_ConstraintInfo>(),
        );
        let mut i: c_int = 0;
        while i < (*fake_riinfo.as_ptr()).nkeys {
            (*fake_riinfo.as_mut_ptr()).fk_attnums[i as usize] = (i + 1) as int16;
            i += 1;
        }

        /*
         * If it's MATCH FULL, and there are any nulls in the FK keys,
         * complain about that rather than the lack of a match.  MATCH FULL
         * disallows partially-null FK rows.
         */
        if (*fake_riinfo.as_ptr()).confmatchtype == FKCONSTR_MATCH_FULL as c_char
            && ri_NullCheck(tupdesc, slot, fake_riinfo.as_ptr(), false) != RI_KEYS_NONE_NULL
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FOREIGN_KEY_VIOLATION),
                errmsg!(
                    "insert or update on table \"%s\" violates foreign key constraint \"%s\"",
                    RelationGetRelationName(fk_rel),
                    NameStr(&raw const (*fake_riinfo.as_ptr()).conname)
                ),
                errdetail!("MATCH FULL does not allow mixing of null and nonnull key values."),
                errtableconstraint(fk_rel, NameStr(&raw const (*fake_riinfo.as_ptr()).conname))
            );
        }

        /*
         * We tell ri_ReportViolation we were doing the RI_PLAN_CHECK_LOOKUPPK
         * query, which isn't true, but will cause it to use
         * fake_riinfo.fk_attnums as we need.
         */
        ri_ReportViolation(
            fake_riinfo.as_ptr(),
            pk_rel,
            fk_rel,
            slot,
            tupdesc,
            RI_PLAN_CHECK_LOOKUPPK,
            false,
            false,
        );

        /*
         * ExecDropSingleTupleTableSlot(slot); -- not reached: ri_ReportViolation
         * is pg_noreturn
         */
    }

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    /*
     * Restore work_mem and hash_mem_multiplier.
     */
    AtEOXact_GUC(true, save_nestlevel);

    true
}

/*
 * RI_PartitionRemove_Check -
 *
 * Verify no referencing values exist, when a partition is detached on
 * the referenced side of a foreign key constraint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_PartitionRemove_Check(
    trigger: *mut Trigger,
    fk_rel: Relation,
    pk_rel: Relation,
) {
    pg_func!(RI_PartitionRemove_Check);
    let riinfo: *const RI_ConstraintInfo;
    let mut querybuf = MaybeUninit::<StringInfoData>::uninit();
    let constraintDef: *mut c_char;
    let mut pkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
        [0; MAX_QUOTED_REL_NAME_LEN as usize];
    let mut fkrelname: [c_char; MAX_QUOTED_REL_NAME_LEN as usize] =
        [0; MAX_QUOTED_REL_NAME_LEN as usize];
    let mut pkattname: [c_char; (MAX_QUOTED_NAME_LEN + 3) as usize] =
        [0; (MAX_QUOTED_NAME_LEN + 3) as usize];
    let mut fkattname: [c_char; (MAX_QUOTED_NAME_LEN + 3) as usize] =
        [0; (MAX_QUOTED_NAME_LEN + 3) as usize];
    let mut sep: *const c_char;
    let fk_only: *const c_char;
    let save_nestlevel: c_int;
    let mut workmembuf: [c_char; 32] = [0; 32];
    let spi_result: c_int;
    let qplan: SPIPlanPtr;
    let mut i: c_int;

    riinfo = ri_FetchConstraintInfo(trigger, fk_rel, false);

    /*
     * We don't check permissions before displaying the error message, on the
     * assumption that the user detaching the partition must have enough
     * privileges to examine the table contents anyhow.
     */

    /*----------
     * The query string built is:
     *  SELECT fk.keycols FROM [ONLY] relname fk
     *    JOIN pkrelname pk
     *    ON (pk.pkkeycol1=fk.keycol1 [AND ...])
     *    WHERE (<partition constraint>) AND
     * For MATCH SIMPLE:
     *   (fk.keycol1 IS NOT NULL [AND ...])
     * For MATCH FULL:
     *   (fk.keycol1 IS NOT NULL [OR ...])
     *
     * We attach COLLATE clauses to the operators when comparing columns
     * that have different collations.
     *----------
     */
    initStringInfo(querybuf.as_mut_ptr());
    appendStringInfoString(querybuf.as_mut_ptr(), c"SELECT ".as_ptr());
    sep = c"".as_ptr();
    i = 0;
    while i < (*riinfo).nkeys {
        quoteOneName(
            fkattname.as_mut_ptr(),
            RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
        );
        appendStringInfo!(querybuf.as_mut_ptr(), "%sfk.%s", sep, fkattname.as_ptr());
        sep = c", ".as_ptr();
        i += 1;
    }

    quoteRelationName(pkrelname.as_mut_ptr(), pk_rel);
    quoteRelationName(fkrelname.as_mut_ptr(), fk_rel);
    fk_only = if (*(*fk_rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        c"".as_ptr()
    } else {
        c"ONLY ".as_ptr()
    };
    appendStringInfo!(
        querybuf.as_mut_ptr(),
        " FROM %s%s fk JOIN %s pk ON",
        fk_only,
        fkrelname.as_ptr(),
        pkrelname.as_ptr()
    );
    strcpy(pkattname.as_mut_ptr(), c"pk.".as_ptr());
    strcpy(fkattname.as_mut_ptr(), c"fk.".as_ptr());
    sep = c"(".as_ptr();
    i = 0;
    while i < (*riinfo).nkeys {
        let pk_type: Oid = RIAttType(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
        let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);
        let pk_coll: Oid = RIAttCollation(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int);
        let fk_coll: Oid = RIAttCollation(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);

        quoteOneName(
            pkattname.as_mut_ptr().add(3),
            RIAttName(pk_rel, (*riinfo).pk_attnums[i as usize] as c_int),
        );
        quoteOneName(
            fkattname.as_mut_ptr().add(3),
            RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
        );
        ri_GenerateQual(
            querybuf.as_mut_ptr(),
            sep,
            pkattname.as_ptr(),
            pk_type,
            (*riinfo).pf_eq_oprs[i as usize],
            fkattname.as_ptr(),
            fk_type,
        );
        if pk_coll != fk_coll {
            ri_GenerateQualCollation(querybuf.as_mut_ptr(), pk_coll);
        }
        sep = c"AND".as_ptr();
        i += 1;
    }

    /*
     * Start the WHERE clause with the partition constraint (except if this is
     * the default partition and there's no other partition, because the
     * partition constraint is the empty string in that case.)
     */
    constraintDef =
        pg_get_partconstrdef_string(RelationGetRelid(pk_rel), c"pk".as_ptr().cast_mut());
    if !constraintDef.is_null() && *constraintDef.offset(0) != 0 {
        appendStringInfo!(querybuf.as_mut_ptr(), ") WHERE %s AND (", constraintDef);
    } else {
        appendStringInfoString(querybuf.as_mut_ptr(), c") WHERE (".as_ptr());
    }

    sep = c"".as_ptr();
    i = 0;
    while i < (*riinfo).nkeys {
        quoteOneName(
            fkattname.as_mut_ptr(),
            RIAttName(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int),
        );
        appendStringInfo!(
            querybuf.as_mut_ptr(),
            "%sfk.%s IS NOT NULL",
            sep,
            fkattname.as_ptr()
        );
        /*
         * The C switches on the char confmatchtype; the cases are char
         * constants, compared here in char.
         */
        match (*riinfo).confmatchtype {
            m if m == FKCONSTR_MATCH_SIMPLE as c_char => {
                sep = c" AND ".as_ptr();
            }
            m if m == FKCONSTR_MATCH_FULL as c_char => {
                sep = c" OR ".as_ptr();
            }
            _ => {}
        }
        i += 1;
    }
    appendStringInfoChar(querybuf.as_mut_ptr(), b')' as c_char);

    /*
     * Temporarily increase work_mem so that the check query can be executed
     * more efficiently.  It seems okay to do this because the query is simple
     * enough to not use a multiple of work_mem, and one typically would not
     * have many large foreign-key validations happening concurrently.  So
     * this seems to meet the criteria for being considered a "maintenance"
     * operation, and accordingly we use maintenance_work_mem.  However, we
     * must also set hash_mem_multiplier to 1, since it is surely not okay to
     * let that get applied to the maintenance_work_mem value.
     *
     * We use the equivalent of a function SET option to allow the setting to
     * persist for exactly the duration of the check query.  guc.c also takes
     * care of undoing the setting on error.
     */
    save_nestlevel = NewGUCNestLevel();

    snprintf!(
        workmembuf.as_mut_ptr(),
        size_of::<[c_char; 32]>(),
        "%d",
        maintenance_work_mem
    );
    set_config_option(
        c"work_mem".as_ptr(),
        workmembuf.as_ptr(),
        PGC_USERSET,
        PGC_S_SESSION,
        GUC_ACTION_SAVE,
        true,
        0,
        false,
    );
    set_config_option(
        c"hash_mem_multiplier".as_ptr(),
        c"1".as_ptr(),
        PGC_USERSET,
        PGC_S_SESSION,
        GUC_ACTION_SAVE,
        true,
        0,
        false,
    );

    SPI_connect();

    /*
     * Generate the plan.  We don't need to cache it, and there are no
     * arguments to the plan.
     */
    qplan = SPI_prepare((*querybuf.as_ptr()).data, 0, null_mut());

    if qplan.is_null() {
        elog!(
            ERROR,
            "SPI_prepare returned %s for %s",
            SPI_result_code_string(SPI_result),
            (*querybuf.as_ptr()).data
        );
    }

    /*
     * Run the plan.  For safety we force a current snapshot to be used. (In
     * transaction-snapshot mode, this arguably violates transaction isolation
     * rules, but we really haven't got much choice.) We don't need to
     * register the snapshot, because SPI_execute_snapshot will see to it. We
     * need at most one tuple returned, so pass limit = 1.
     */
    spi_result = SPI_execute_snapshot(
        qplan,
        null_mut(),
        null_mut(),
        GetLatestSnapshot(),
        InvalidSnapshot,
        true,
        false,
        1,
    );

    /* Check result */
    if spi_result != SPI_OK_SELECT {
        elog!(
            ERROR,
            "SPI_execute_snapshot returned %s",
            SPI_result_code_string(spi_result)
        );
    }

    /* Did we find a tuple that would violate the constraint? */
    if SPI_processed > 0 {
        let slot: *mut TupleTableSlot;
        let tuple: HeapTuple = *(*SPI_tuptable).vals.offset(0);
        let tupdesc: TupleDesc = (*SPI_tuptable).tupdesc;
        let mut fake_riinfo = MaybeUninit::<RI_ConstraintInfo>::uninit();

        slot = MakeSingleTupleTableSlot(tupdesc, &raw const TTSOpsVirtual);

        heap_deform_tuple(tuple, tupdesc, (*slot).tts_values, (*slot).tts_isnull);
        ExecStoreVirtualTuple(slot);

        /*
         * The columns to look at in the result tuple are 1..N, not whatever
         * they are in the fk_rel.  Hack up riinfo so that ri_ReportViolation
         * will behave properly.
         *
         * In addition to this, we have to pass the correct tupdesc to
         * ri_ReportViolation, overriding its normal habit of using the pk_rel
         * or fk_rel's tupdesc.
         */
        memcpy(
            fake_riinfo.as_mut_ptr().cast::<c_void>(),
            riinfo.cast::<c_void>(),
            size_of::<RI_ConstraintInfo>(),
        );
        i = 0;
        while i < (*fake_riinfo.as_ptr()).nkeys {
            (*fake_riinfo.as_mut_ptr()).pk_attnums[i as usize] = (i + 1) as int16;
            i += 1;
        }

        ri_ReportViolation(
            fake_riinfo.as_ptr(),
            pk_rel,
            fk_rel,
            slot,
            tupdesc,
            0,
            false,
            true,
        );
    }

    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    /*
     * Restore work_mem and hash_mem_multiplier.
     */
    AtEOXact_GUC(true, save_nestlevel);
}

/* ----------
 * Local functions below
 * ----------
 */

/*
 * quoteOneName --- safely quote a single SQL name
 *
 * buffer must be MAX_QUOTED_NAME_LEN long (includes room for \0)
 */
unsafe fn quoteOneName(mut buffer: *mut c_char, mut name: *const c_char) {
    /* Rather than trying to be smart, just always quote it. */
    *buffer = b'"' as c_char;
    buffer = buffer.add(1);
    while *name != 0 {
        if *name == b'"' as c_char {
            *buffer = b'"' as c_char;
            buffer = buffer.add(1);
        }
        *buffer = *name;
        buffer = buffer.add(1);
        name = name.add(1);
    }
    *buffer = b'"' as c_char;
    buffer = buffer.add(1);
    *buffer = 0;
}

/*
 * quoteRelationName --- safely quote a fully qualified relation name
 *
 * buffer must be MAX_QUOTED_REL_NAME_LEN long (includes room for \0)
 */
unsafe fn quoteRelationName(mut buffer: *mut c_char, rel: Relation) {
    quoteOneName(buffer, get_namespace_name(RelationGetNamespace(rel)));
    buffer = buffer.add(strlen(buffer));
    *buffer = b'.' as c_char;
    buffer = buffer.add(1);
    quoteOneName(buffer, RelationGetRelationName(rel));
}

/*
 * ri_GenerateQual --- generate a WHERE clause equating two variables
 *
 * This basically appends " sep leftop op rightop" to buf, adding casts
 * and schema qualification as needed to ensure that the parser will select
 * the operator we specify.  leftop and rightop should be parenthesized
 * if they aren't variables or parameters.
 */
unsafe fn ri_GenerateQual(
    buf: StringInfo,
    sep: *const c_char,
    leftop: *const c_char,
    leftoptype: Oid,
    opoid: Oid,
    rightop: *const c_char,
    rightoptype: Oid,
) {
    appendStringInfo!(buf, " %s ", sep);
    generate_operator_clause(buf, leftop, leftoptype, opoid, rightop, rightoptype);
}

/*
 * ri_GenerateQualCollation --- add a COLLATE spec to a WHERE clause
 *
 * We only have to use this function when directly comparing the referencing
 * and referenced columns, if they are of different collations; else the
 * parser will fail to resolve the collation to use.  We don't need to use
 * this function for RI queries that compare a variable to a $n parameter.
 * Since parameter symbols always have default collation, the effect will be
 * to use the variable's collation.
 *
 * Note that we require that the collations of the referencing and the
 * referenced column have the same notion of equality: Either they have to
 * both be deterministic or else they both have to be the same.  (See also
 * ATAddForeignKeyConstraint().)
 */
unsafe fn ri_GenerateQualCollation(buf: StringInfo, collation: Oid) {
    pg_func!(ri_GenerateQualCollation);
    let tp: HeapTuple;
    let colltup: Form_pg_collation;
    let collname: *mut c_char;
    let mut onename: [c_char; MAX_QUOTED_NAME_LEN as usize] = [0; MAX_QUOTED_NAME_LEN as usize];

    /* Nothing to do if it's a noncollatable data type */
    if !OidIsValid(collation) {
        return;
    }

    tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collation));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for collation %u", collation);
    }
    colltup = GETSTRUCT(tp) as Form_pg_collation;
    collname = NameStr(&raw const (*colltup).collname);

    /*
     * We qualify the name always, for simplicity and to ensure the query is
     * not search-path-dependent.
     */
    quoteOneName(
        onename.as_mut_ptr(),
        get_namespace_name((*colltup).collnamespace),
    );
    appendStringInfo!(buf, " COLLATE %s", onename.as_ptr());
    quoteOneName(onename.as_mut_ptr(), collname);
    appendStringInfo!(buf, ".%s", onename.as_ptr());

    ReleaseSysCache(tp);
}

/* ----------
 * ri_BuildQueryKey -
 *
 *	Construct a hashtable key for a prepared SPI plan of an FK constraint.
 *
 *		key: output argument, *key is filled in based on the other arguments
 *		riinfo: info derived from pg_constraint entry
 *		constr_queryno: an internal number identifying the query type
 *			(see RI_PLAN_XXX constants at head of file)
 * ----------
 */
unsafe fn ri_BuildQueryKey(
    key: *mut RI_QueryKey,
    riinfo: *const RI_ConstraintInfo,
    constr_queryno: int32,
) {
    /*
     * Inherited constraints with a common ancestor can share ri_query_cache
     * entries for all query types except RI_PLAN_CHECK_LOOKUPPK_FROM_PK.
     * Except in that case, the query processes the other table involved in
     * the FK constraint (i.e., not the table on which the trigger has been
     * fired), and so it will be the same for all members of the inheritance
     * tree.  So we may use the root constraint's OID in the hash key, rather
     * than the constraint's own OID.  This avoids creating duplicate SPI
     * plans, saving lots of work and memory when there are many partitions
     * with similar FK constraints.
     *
     * (Note that we must still have a separate RI_ConstraintInfo for each
     * constraint, because partitions can have different column orders,
     * resulting in different pk_attnums[] or fk_attnums[] array contents.)
     *
     * We assume struct RI_QueryKey contains no padding bytes, else we'd need
     * to use memset to clear them.
     */
    if constr_queryno != RI_PLAN_CHECK_LOOKUPPK_FROM_PK {
        (*key).constr_id = (*riinfo).constraint_root_id;
    } else {
        (*key).constr_id = (*riinfo).constraint_id;
    }
    (*key).constr_queryno = constr_queryno;
}

/*
 * Check that RI trigger function was called in expected context
 */
unsafe fn ri_CheckTrigger(fcinfo: FunctionCallInfo, funcname: *const c_char, tgkind: c_int) {
    pg_func!(ri_CheckTrigger);
    let trigdata: *mut TriggerData = (*fcinfo).context as *mut TriggerData;

    if !CALLED_AS_TRIGGER(fcinfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "function \"%s\" was not called by trigger manager",
                funcname
            )
        );
    }

    /*
     * Check proper event
     */
    if !TRIGGER_FIRED_AFTER((*trigdata).tg_event)
        || TRIGGER_FIRED_FOR_ROW((*trigdata).tg_event) == 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!("function \"%s\" must be fired AFTER ROW", funcname)
        );
    }

    match tgkind {
        RI_TRIGTYPE_INSERT => {
            if !TRIGGER_FIRED_BY_INSERT((*trigdata).tg_event) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                    errmsg!("function \"%s\" must be fired for INSERT", funcname)
                );
            }
        }
        RI_TRIGTYPE_UPDATE => {
            if !TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                    errmsg!("function \"%s\" must be fired for UPDATE", funcname)
                );
            }
        }
        RI_TRIGTYPE_DELETE => {
            if !TRIGGER_FIRED_BY_DELETE((*trigdata).tg_event) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
                    errmsg!("function \"%s\" must be fired for DELETE", funcname)
                );
            }
        }
        _ => {}
    }
}

/*
 * Fetch the RI_ConstraintInfo struct for the trigger's FK constraint.
 */
unsafe fn ri_FetchConstraintInfo(
    trigger: *mut Trigger,
    trig_rel: Relation,
    rel_is_pk: bool,
) -> *mut RI_ConstraintInfo {
    pg_func!(ri_FetchConstraintInfo);
    let constraintOid: Oid = (*trigger).tgconstraint;
    let riinfo: *mut RI_ConstraintInfo;

    /*
     * Check that the FK constraint's OID is available; it might not be if
     * we've been invoked via an ordinary trigger or an old-style "constraint
     * trigger".
     */
    if !OidIsValid(constraintOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "no pg_constraint entry for trigger \"%s\" on table \"%s\"",
                (*trigger).tgname,
                RelationGetRelationName(trig_rel)
            ),
            errhint!(
                "Remove this referential integrity trigger and its mates, then do ALTER TABLE ADD CONSTRAINT."
            )
        );
    }

    /* Find or create a hashtable entry for the constraint */
    riinfo = ri_LoadConstraintInfo(constraintOid);

    /* Do some easy cross-checks against the trigger call data */
    if rel_is_pk {
        if (*riinfo).fk_relid != (*trigger).tgconstrrelid
            || (*riinfo).pk_relid != RelationGetRelid(trig_rel)
        {
            elog!(
                ERROR,
                "wrong pg_constraint entry for trigger \"%s\" on table \"%s\"",
                (*trigger).tgname,
                RelationGetRelationName(trig_rel)
            );
        }
    } else {
        if (*riinfo).fk_relid != RelationGetRelid(trig_rel)
            || (*riinfo).pk_relid != (*trigger).tgconstrrelid
        {
            elog!(
                ERROR,
                "wrong pg_constraint entry for trigger \"%s\" on table \"%s\"",
                (*trigger).tgname,
                RelationGetRelationName(trig_rel)
            );
        }
    }

    if (*riinfo).confmatchtype != FKCONSTR_MATCH_FULL as c_char
        && (*riinfo).confmatchtype != FKCONSTR_MATCH_PARTIAL as c_char
        && (*riinfo).confmatchtype != FKCONSTR_MATCH_SIMPLE as c_char
    {
        elog!(
            ERROR,
            "unrecognized confmatchtype: %d",
            (*riinfo).confmatchtype as c_int
        );
    }

    if (*riinfo).confmatchtype == FKCONSTR_MATCH_PARTIAL as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("MATCH PARTIAL not yet implemented")
        );
    }

    riinfo
}

/*
 * Fetch or create the RI_ConstraintInfo struct for an FK constraint.
 */
unsafe fn ri_LoadConstraintInfo(constraintOid: Oid) -> *mut RI_ConstraintInfo {
    pg_func!(ri_LoadConstraintInfo);
    let riinfo: *mut RI_ConstraintInfo;
    /* set by hash_search() */
    let mut found: bool = false;
    let tup: HeapTuple;
    let conForm: Form_pg_constraint;

    /*
     * On the first call initialize the hashtable
     */
    if ri_constraint_cache.is_null() {
        ri_InitHashTables();
    }

    /*
     * Find or create a hash entry.  If we find a valid one, just return it.
     */
    riinfo = hash_search(
        ri_constraint_cache,
        (&raw const constraintOid).cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut RI_ConstraintInfo;
    if !found {
        (*riinfo).valid = false;
    } else if (*riinfo).valid {
        return riinfo;
    }

    /*
     * Fetch the pg_constraint row so we can fill in the entry.
     */
    tup = SearchSysCache1(CONSTROID, ObjectIdGetDatum(constraintOid));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(
            ERROR,
            "cache lookup failed for constraint %u",
            constraintOid
        );
    }
    conForm = GETSTRUCT(tup) as Form_pg_constraint;

    if (*conForm).contype != CONSTRAINT_FOREIGN as c_char {
        /* should not happen */
        elog!(
            ERROR,
            "constraint %u is not a foreign key constraint",
            constraintOid
        );
    }

    /* And extract data */
    Assert!((*riinfo).constraint_id == constraintOid);
    if OidIsValid((*conForm).conparentid) {
        (*riinfo).constraint_root_id = get_ri_constraint_root((*conForm).conparentid);
    } else {
        (*riinfo).constraint_root_id = constraintOid;
    }
    (*riinfo).oidHashValue = GetSysCacheHashValue1(CONSTROID, ObjectIdGetDatum(constraintOid));
    (*riinfo).rootHashValue =
        GetSysCacheHashValue1(CONSTROID, ObjectIdGetDatum((*riinfo).constraint_root_id));
    memcpy(
        (&raw mut (*riinfo).conname).cast::<c_void>(),
        (&raw const (*conForm).conname).cast::<c_void>(),
        size_of::<NameData>(),
    );
    (*riinfo).pk_relid = (*conForm).confrelid;
    (*riinfo).fk_relid = (*conForm).conrelid;
    (*riinfo).confupdtype = (*conForm).confupdtype;
    (*riinfo).confdeltype = (*conForm).confdeltype;
    (*riinfo).confmatchtype = (*conForm).confmatchtype;
    (*riinfo).hasperiod = (*conForm).conperiod;

    DeconstructFkConstraintRow(
        tup,
        &raw mut (*riinfo).nkeys,
        (&raw mut (*riinfo).fk_attnums).cast::<AttrNumber>(),
        (&raw mut (*riinfo).pk_attnums).cast::<AttrNumber>(),
        (&raw mut (*riinfo).pf_eq_oprs).cast::<Oid>(),
        (&raw mut (*riinfo).pp_eq_oprs).cast::<Oid>(),
        (&raw mut (*riinfo).ff_eq_oprs).cast::<Oid>(),
        &raw mut (*riinfo).ndelsetcols,
        (&raw mut (*riinfo).confdelsetcols).cast::<AttrNumber>(),
    );

    /*
     * For temporal FKs, get the operators and functions we need. We ask the
     * opclass of the PK element for these. This all gets cached (as does the
     * generated plan), so there's no performance issue.
     */
    if (*riinfo).hasperiod {
        let opclass: Oid = get_index_column_opclass((*conForm).conindid, (*riinfo).nkeys);

        FindFKPeriodOpers(
            opclass,
            &raw mut (*riinfo).period_contained_by_oper,
            &raw mut (*riinfo).agged_period_contained_by_oper,
            &raw mut (*riinfo).period_intersect_oper,
        );
    }

    /* Metadata used by fast path. */
    (*riinfo).conindid = (*conForm).conindid;
    (*riinfo).pk_is_partitioned =
        get_rel_relkind((*riinfo).pk_relid) == RELKIND_PARTITIONED_TABLE as c_char;
    (*riinfo).fastpath_state = RI_FASTPATH_UNKNOWN;

    ReleaseSysCache(tup);

    /*
     * For efficient processing of invalidation messages below, we keep a
     * doubly-linked count list of all currently valid entries.
     */
    dclist_push_tail(
        &raw mut ri_constraint_cache_valid_list,
        &raw mut (*riinfo).valid_link,
    );

    (*riinfo).valid = true;

    (*riinfo).fpmeta = null_mut();

    riinfo
}

/*
 * get_ri_constraint_root
 *		Returns the OID of the constraint's root parent
 */
unsafe fn get_ri_constraint_root(mut constrOid: Oid) -> Oid {
    pg_func!(get_ri_constraint_root);
    loop {
        let tuple: HeapTuple;
        let constrParentOid: Oid;

        tuple = SearchSysCache1(CONSTROID, ObjectIdGetDatum(constrOid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for constraint %u", constrOid);
        }
        constrParentOid = (*(GETSTRUCT(tuple) as Form_pg_constraint)).conparentid;
        ReleaseSysCache(tuple);
        if !OidIsValid(constrParentOid) {
            break; /* we reached the root constraint */
        }
        constrOid = constrParentOid;
    }
    constrOid
}

/*
 * Callback for pg_constraint, pg_amop and pg_cast inval events
 *
 * While most syscache callbacks just flush all their entries, pg_constraint
 * gets enough update traffic that it's probably worth being smarter.
 * Invalidate any ri_constraint_cache entry associated with the syscache
 * entry with the specified hash value, or all entries if hashvalue == 0.
 *
 * Note: at the time a cache invalidation message is processed there may be
 * active references to the cache.  Because of this we never remove entries
 * from the cache, but only mark them invalid, which is harmless to active
 * uses.  (Any query using an entry should hold a lock sufficient to keep that
 * data from changing under it --- but we may get cache flushes anyway.)
 *
 * The fast-path metadata hanging off an entry is subject to the same rule.
 * We unlink it so that the next check rebuilds it, but the object itself is
 * only queued here and is actually released by AtEOXact_RI().
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer (SyscacheCallbackFunction), so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn InvalidateConstraintCacheCallBack(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    mut hashvalue: uint32,
) {
    let mut iter: dlist_mutable_iter = zeroed();

    Assert!(!ri_constraint_cache.is_null());

    /*
     * pg_amop changes can affect any constraint's fast-path metadata, and
     * this pg_amop hashvalue can't be matched against the pg_constraint-keyed
     * cache entries, so flush them all via the match-everything path below as
     * the large-list reset below does.  Being selective would mean mapping
     * the change back to the affected constraints, not worth it for DDL this
     * rare.
     */
    if cacheid == AMOPOPID {
        hashvalue = 0;
    }

    /*
     * Likewise for pg_cast: whether a constraint's FK values are
     * binary-coercible to the operator's input type, which decides fast-path
     * eligibility, can depend on a binary cast, which may be replaced.
     */
    if cacheid == CASTSOURCETARGET {
        hashvalue = 0;
    }

    /*
     * If the list of currently valid entries gets excessively large, we mark
     * them all invalid so we can empty the list.  This arrangement avoids
     * O(N^2) behavior in situations where a session touches many foreign keys
     * and also does many ALTER TABLEs, such as a restore from pg_dump.
     *
     * dclist_count() is a uint32, so the comparison is made in uint32.
     */
    if dclist_count(&raw const ri_constraint_cache_valid_list) > 1000 {
        hashvalue = 0; /* pretend it's a cache reset */
    }

    dclist_foreach_modify!(iter, &raw mut ri_constraint_cache_valid_list, {
        let riinfo: *mut RI_ConstraintInfo =
            dclist_container!(RI_ConstraintInfo, valid_link, iter.cur);

        /*
         * We must invalidate not only entries directly matching the given
         * hash value, but also child entries, in case the invalidation
         * affects a root constraint.
         */
        if hashvalue == 0
            || (*riinfo).oidHashValue == hashvalue
            || (*riinfo).rootHashValue == hashvalue
        {
            (*riinfo).valid = false;

            /*
             * Detach any fast-path metadata so that the next check
             * repopulates it, but do not free it here.  ri_FastPathCheck()
             * copies riinfo->fpmeta into a local and then does catalog
             * lookups, index scans, tuple locking, and calls equality
             * functions, all of which can accept invalidation messages and
             * reach this callback.  Freeing now would leave it reading freed
             * memory.  Queue it instead; AtEOXact_RI() releases it once no RI
             * check can be running.
             */
            if !(*riinfo).fpmeta.is_null() {
                (*(*riinfo).fpmeta).next_dead = ri_fpmeta_dead_list;
                ri_fpmeta_dead_list = (*riinfo).fpmeta;
                (*riinfo).fpmeta = null_mut();
            }

            /* Remove invalidated entries from the list, too */
            dclist_delete_from(&raw mut ri_constraint_cache_valid_list, iter.cur);
        }
    });
}

/*
 * Prepare execution plan for a query to enforce an RI restriction
 */
unsafe fn ri_PlanCheck(
    querystr: *const c_char,
    nargs: c_int,
    argtypes: *mut Oid,
    qkey: *mut RI_QueryKey,
    fk_rel: Relation,
    pk_rel: Relation,
) -> SPIPlanPtr {
    pg_func!(ri_PlanCheck);
    let qplan: SPIPlanPtr;
    let query_rel: Relation;
    /* both set by GetUserIdAndSecContext() */
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;

    /*
     * Use the query type code to determine whether the query is run against
     * the PK or FK table; we'll do the check as that table's owner
     */
    if (*qkey).constr_queryno <= RI_PLAN_LAST_ON_PK {
        query_rel = pk_rel;
    } else {
        query_rel = fk_rel;
    }

    /* Switch to proper UID to perform check as */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*RelationGetForm(query_rel)).relowner,
        save_sec_context | SECURITY_LOCAL_USERID_CHANGE | SECURITY_NOFORCE_RLS,
    );

    /* Create the plan */
    qplan = SPI_prepare(querystr, nargs, argtypes);

    if qplan.is_null() {
        elog!(
            ERROR,
            "SPI_prepare returned %s for %s",
            SPI_result_code_string(SPI_result),
            querystr
        );
    }

    /* Restore UID and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    /* Save the plan */
    SPI_keepplan(qplan);
    ri_HashPreparedPlan(qkey, qplan);

    qplan
}

/*
 * Perform a query to enforce an RI restriction
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ri_PerformCheck(
    riinfo: *const RI_ConstraintInfo,
    qkey: *mut RI_QueryKey,
    qplan: SPIPlanPtr,
    fk_rel: Relation,
    pk_rel: Relation,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
    is_restrict: bool,
    detectNewRows: bool,
    expect_OK: c_int,
) -> bool {
    pg_func!(ri_PerformCheck);
    let query_rel: Relation;
    let source_rel: Relation;
    let source_is_pk: bool;
    let test_snapshot: Snapshot;
    let crosscheck_snapshot: Snapshot;
    let limit: c_int;
    /* written in the PG_TRY body and read after it */
    let mut spi_result: c_int = 0;
    let exec_depth: c_int;
    /* both set by GetUserIdAndSecContext() */
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let mut vals: [Datum; (RI_MAX_NUMKEYS * 2) as usize] = [0; (RI_MAX_NUMKEYS * 2) as usize];
    let mut nulls: [c_char; (RI_MAX_NUMKEYS * 2) as usize] = [0; (RI_MAX_NUMKEYS * 2) as usize];

    /*
     * Use the query type code to determine whether the query is run against
     * the PK or FK table; we'll do the check as that table's owner
     */
    if (*qkey).constr_queryno <= RI_PLAN_LAST_ON_PK {
        query_rel = pk_rel;
    } else {
        query_rel = fk_rel;
    }

    /*
     * The values for the query are taken from the table on which the trigger
     * is called - it is normally the other one with respect to query_rel. An
     * exception is ri_Check_Pk_Match(), which uses the PK table for both (and
     * sets queryno to RI_PLAN_CHECK_LOOKUPPK_FROM_PK).  We might eventually
     * need some less klugy way to determine this.
     */
    if (*qkey).constr_queryno == RI_PLAN_CHECK_LOOKUPPK {
        source_rel = fk_rel;
        source_is_pk = false;
    } else {
        source_rel = pk_rel;
        source_is_pk = true;
    }

    /* Extract the parameters to be passed into the query */
    if !newslot.is_null() {
        ri_ExtractValues(
            source_rel,
            newslot,
            riinfo,
            source_is_pk,
            vals.as_mut_ptr(),
            nulls.as_mut_ptr(),
        );
        if !oldslot.is_null() {
            ri_ExtractValues(
                source_rel,
                oldslot,
                riinfo,
                source_is_pk,
                vals.as_mut_ptr().offset((*riinfo).nkeys as isize),
                nulls.as_mut_ptr().offset((*riinfo).nkeys as isize),
            );
        }
    } else {
        ri_ExtractValues(
            source_rel,
            oldslot,
            riinfo,
            source_is_pk,
            vals.as_mut_ptr(),
            nulls.as_mut_ptr(),
        );
    }

    /*
     * In READ COMMITTED mode, we just need to use an up-to-date regular
     * snapshot, and we will see all rows that could be interesting. But in
     * transaction-snapshot mode, we can't change the transaction snapshot. If
     * the caller passes detectNewRows == false then it's okay to do the query
     * with the transaction snapshot; otherwise we use a current snapshot, and
     * tell the executor to error out if it finds any rows under the current
     * snapshot that wouldn't be visible per the transaction snapshot.  Note
     * that SPI_execute_snapshot will register the snapshots, so we don't need
     * to bother here.
     */
    if IsolationUsesXactSnapshot() && detectNewRows {
        CommandCounterIncrement(); /* be sure all my own work is visible */
        test_snapshot = GetLatestSnapshot();
        crosscheck_snapshot = GetTransactionSnapshot();
    } else {
        /* the default SPI behavior is okay */
        test_snapshot = InvalidSnapshot;
        crosscheck_snapshot = InvalidSnapshot;
    }

    /*
     * If this is a select query (e.g., for a 'no action' or 'restrict'
     * trigger), we only need to see if there is a single row in the table,
     * matching the key.  Otherwise, limit = 0 - because we want the query to
     * affect ALL the matching rows.
     */
    limit = if expect_OK == SPI_OK_SELECT { 1 } else { 0 };

    /* Switch to proper UID to perform check as */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*RelationGetForm(query_rel)).relowner,
        save_sec_context | SECURITY_LOCAL_USERID_CHANGE | SECURITY_NOFORCE_RLS,
    );

    /*
     * Finally we can run the query.
     *
     * Set fire_triggers to false to ensure that AFTER triggers are queued in
     * the outer query's after-trigger context and fire after all RI updates
     * on the same row are complete, rather than immediately.
     *
     * The plan is on the stack of executing plans while the query runs, so
     * that a nested check finding it invalid does not free it; see
     * ri_FetchPreparedPlan().  Pop it even if the query throws an error, so
     * that, whatever catches the error, the stack holds only the plans still
     * executing.  We don't free anything in the finally block, so if the
     * query throws an error, whatever was queued while it ran stays queued.
     * The next check that finishes normally frees it, once no check is
     * executing it, or at the latest AtEOXact_RI() does.
     */
    exec_depth = ri_PushExecutingPlan(qplan);
    let mut pg_try = PG_TRY(|| {
        spi_result = SPI_execute_snapshot(
            qplan,
            (&raw mut vals).cast::<Datum>(),
            (&raw mut nulls).cast::<c_char>(),
            test_snapshot,
            crosscheck_snapshot,
            false,
            false,
            limit as c_long,
        );
    });
    PG_FINALLY(&mut pg_try);
    {
        /* Pop qplan, whether the query returned normally or threw an error. */
        ri_executing_depth = exec_depth;
    }
    PG_END_TRY(pg_try);

    /* Restore UID and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    /*
     * Free the queued plans that no check is executing any more, which may
     * include qplan itself now that it is popped.  Checks further up the
     * stack may still be executing others, which stay queued.
     */
    if ri_plan_dead_list != NIL {
        ri_FreeDeadPlans();
    }

    /* Check result */
    if spi_result < 0 {
        elog!(
            ERROR,
            "SPI_execute_snapshot returned %s",
            SPI_result_code_string(spi_result)
        );
    }

    if expect_OK >= 0 && spi_result != expect_OK {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!(
                "referential integrity query on \"%s\" from constraint \"%s\" on \"%s\" gave unexpected result",
                RelationGetRelationName(pk_rel),
                NameStr(&raw const (*riinfo).conname),
                RelationGetRelationName(fk_rel)
            ),
            errhint!("This is most likely due to a rule having rewritten the query.")
        );
    }

    /* XXX wouldn't it be clearer to do this part at the caller? */
    if (*qkey).constr_queryno != RI_PLAN_CHECK_LOOKUPPK_FROM_PK
        && expect_OK == SPI_OK_SELECT
        && (SPI_processed == 0) == ((*qkey).constr_queryno == RI_PLAN_CHECK_LOOKUPPK)
    {
        ri_ReportViolation(
            riinfo,
            pk_rel,
            fk_rel,
            if !newslot.is_null() { newslot } else { oldslot },
            null_mut(),
            (*qkey).constr_queryno,
            is_restrict,
            false,
        );
    }

    SPI_processed != 0
}

/*
 * ri_FastPathCheck
 *		Perform per row FK existence check via direct index probe,
 *		bypassing SPI.
 *
 * Return false if the index is unsuitable, so the caller can use SPI.
 * Otherwise, report any violation via ri_ReportViolation(), or return true
 * after a successful check.
 */
unsafe fn ri_FastPathCheck(
    mut riinfo: *mut RI_ConstraintInfo,
    fk_rel: Relation,
    newslot: *mut TupleTableSlot,
) -> bool {
    let pk_rel: Relation;
    let idx_rel: Relation;
    let scandesc: IndexScanDesc;
    let slot: *mut TupleTableSlot;
    let mut pk_vals: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut pk_nulls: [c_char; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut skey: [ScanKeyData; INDEX_MAX_KEYS as usize] = zeroed();
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut found: bool = false;
    /* both set by GetUserIdAndSecContext() */
    let mut saved_userid: Oid = 0;
    let mut saved_sec_context: c_int = 0;
    let snapshot: Snapshot;
    let fpmeta: *mut FastPathMeta;

    INJECTION_POINT(c"ri-before-pk-lock".as_ptr(), null_mut());

    pk_rel = table_open((*riinfo).pk_relid, RowShareLock);

    /*
     * The row lock taken below is refused in a read-only transaction unless
     * the referenced table is temporary, as ExecCheckXactReadOnly() refuses
     * the SPI path's SELECT ... FOR KEY SHARE.
     */
    if XactReadOnly && !isTempNamespace(RelationGetNamespace(pk_rel)) {
        PreventCommandIfReadOnly(c"SELECT FOR KEY SHARE".as_ptr());
    }

    /*
     * Advance the command counter so the check sees the effects of prior
     * triggers in this statement, as SPI does when executing the query issued
     * by ri_PerformCheck().  Do this after locking the referenced relation
     * and before reloading the constraint information, so local invalidations
     * are processed under the lock.
     */
    CommandCounterIncrement();

    /* Re-read the constraint under that lock. */
    riinfo = ri_LoadConstraintInfo((*riinfo).constraint_id);

    idx_rel = index_open((*riinfo).conindid, AccessShareLock);

    if !ri_check_fastpath_index(riinfo, fk_rel, pk_rel, idx_rel) {
        index_close(idx_rel, NoLock);
        table_close(pk_rel, NoLock);
        return false;
    }

    /*
     * Only now take the snapshot the scan will use.  Acquiring it before
     * table_open() would let an unbounded amount of time pass while we wait
     * for the lock, during which another transaction can commit the very row
     * we are about to look for.  The scan would not see it and the check
     * would report a violation for a key that exists.
     *
     * The SPI path does not have this problem: for this check it passes
     * InvalidSnapshot, so SPI takes the snapshot after the
     * referenced-relation lock has been acquired.
     *
     * Make this snapshot active too, as SPI does.  STABLE equality functions
     * use the active snapshot, so leaving the outer query's snapshot active
     * could hide changes made by earlier triggers even though the index scan
     * can see them.
     */
    snapshot = RegisterSnapshot(GetTransactionSnapshot());
    PushActiveSnapshot(snapshot);

    slot = table_slot_create(pk_rel, null_mut());

    GetUserIdAndSecContext(&raw mut saved_userid, &raw mut saved_sec_context);
    SetUserIdAndSecContext(
        (*RelationGetForm(pk_rel)).relowner,
        saved_sec_context | SECURITY_LOCAL_USERID_CHANGE | SECURITY_NOFORCE_RLS,
    );
    ri_CheckPermissions(riinfo, pk_rel);

    /*
     * Begin the scan under the switched user id, so that any access method
     * code invoked by index_beginscan() runs as the PK relation's owner.  For
     * btree this has no functional consequence, but it keeps the ordering
     * correct for out-of-tree access methods.
     */
    scandesc = index_beginscan(
        pk_rel,
        idx_rel,
        snapshot,
        null_mut(),
        (*riinfo).nkeys,
        0,
        SO_NONE as uint32,
    );

    if (*riinfo).fpmeta.is_null() {
        /* Reload to ensure it's valid. */
        riinfo = ri_LoadConstraintInfo((*riinfo).constraint_id);
        ri_populate_fastpath_metadata(riinfo, idx_rel);
    }

    /*
     * Use our own pointer to the metadata from here on.  The permission
     * checks below look up catalog entries and so can process invalidation
     * messages, which detach riinfo->fpmeta (see
     * InvalidateConstraintCacheCallBack()); the detached object stays valid
     * until AtEOXact_RI().
     */
    fpmeta = (*riinfo).fpmeta;
    Assert!(!fpmeta.is_null());
    ri_CheckFunctionPermissions(riinfo, fpmeta);
    ri_ExtractValues(
        fk_rel,
        newslot,
        riinfo,
        false,
        pk_vals.as_mut_ptr(),
        pk_nulls.as_mut_ptr(),
    );
    build_index_scankeys(riinfo, fpmeta, idx_rel, pk_vals.as_ptr(), skey.as_mut_ptr());
    found = ri_FastPathProbeOne(
        pk_rel,
        idx_rel,
        scandesc,
        slot,
        snapshot,
        riinfo,
        skey.as_mut_ptr(),
        (*riinfo).nkeys,
    );
    SetUserIdAndSecContext(saved_userid, saved_sec_context);
    index_endscan(scandesc);
    ExecDropSingleTupleTableSlot(slot);
    UnregisterSnapshot(snapshot);
    PopActiveSnapshot();

    if !found {
        ri_ReportViolation(
            riinfo,
            pk_rel,
            fk_rel,
            newslot,
            null_mut(),
            RI_PLAN_CHECK_LOOKUPPK,
            false,
            false,
        );
    }

    index_close(idx_rel, NoLock);
    table_close(pk_rel, NoLock);
    true
}

/*
 * ri_FastPathProbeOne
 *		Probe the PK index for one set of scan keys, lock the matching
 *		tuple
 *
 * Returns true if a matching PK row was found, locked, and (if
 * applicable) visible to the transaction snapshot.
 */
#[allow(clippy::too_many_arguments, unused_variables)] /* riinfo is unused, as in the C */
unsafe fn ri_FastPathProbeOne(
    pk_rel: Relation,
    idx_rel: Relation,
    scandesc: IndexScanDesc,
    slot: *mut TupleTableSlot,
    snapshot: Snapshot,
    riinfo: *const RI_ConstraintInfo,
    skey: *mut ScanKeyData,
    nkeys: c_int,
) -> bool {
    let mut found: bool = false;

    index_rescan(scandesc, skey, nkeys, null_mut(), 0);

    if index_getnext_slot(scandesc, ForwardScanDirection, slot) {
        /* set by ri_LockPKTuple() */
        let mut concurrently_updated: bool = false;

        if ri_LockPKTuple(pk_rel, slot, snapshot, &raw mut concurrently_updated) {
            if concurrently_updated {
                found = recheck_matched_pk_tuple(idx_rel, skey, nkeys, slot);
            } else {
                found = true;
            }
        }
    }

    found
}

/*
 * ri_LockPKTuple
 *		Lock a PK tuple found by the fast-path index scan.
 *
 * Calls table_tuple_lock() directly with handling specific to RI checks.
 * Returns true if the tuple was successfully locked.
 *
 * Sets *concurrently_updated to true if the locked tuple was reached
 * by following an update chain (tmfd.traversed), indicating the caller
 * should recheck the key.
 */
unsafe fn ri_LockPKTuple(
    pk_rel: Relation,
    slot: *mut TupleTableSlot,
    snap: Snapshot,
    concurrently_updated: *mut bool,
) -> bool {
    pg_func!(ri_LockPKTuple);
    let mut tmfd = MaybeUninit::<TM_FailureData>::uninit();
    let result: TM_Result;
    let mut lockflags: c_int = TUPLE_LOCK_FLAG_LOCK_UPDATE_IN_PROGRESS;

    *concurrently_updated = false;

    if !IsolationUsesXactSnapshot() {
        lockflags |= TUPLE_LOCK_FLAG_FIND_LAST_VERSION;
    }

    /*
     * Lock as of the command ID the scan's snapshot was taken with, as
     * ExecLockRows() uses the es_output_cid fixed when its query started.
     * User code run during the scan, such as an equality function, may have
     * advanced the current command ID since; with that, a row it updated
     * would look updated by an earlier command (TM_Invisible) rather than by
     * this one (TM_SelfModified).
     */
    result = table_tuple_lock(
        pk_rel,
        &raw mut (*slot).tts_tid,
        snap,
        slot,
        (*snap).curcid,
        LockTupleKeyShare,
        LockWaitBlock,
        lockflags as uint8,
        tmfd.as_mut_ptr(),
    );

    match result {
        TM_Ok => {
            if (*tmfd.as_ptr()).traversed {
                *concurrently_updated = true;
            }
            true
        }

        TM_Deleted => {
            if IsolationUsesXactSnapshot() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                    errmsg!("could not serialize access due to concurrent delete")
                );
            }
            false
        }

        TM_Updated => {
            if IsolationUsesXactSnapshot() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                    errmsg!("could not serialize access due to concurrent update")
                );
            }

            /*
             * In READ COMMITTED, FIND_LAST_VERSION should have chased the
             * chain rather than returning TM_Updated.  As in ExecLockRows(),
             * treat this as an unexpected result.
             */
            elog!(ERROR, "unexpected table_tuple_lock status: %u", result);
            /* break; -- not reached */
        }

        TM_SelfModified => {
            /*
             * As in ExecLockRows(), ignore a tuple updated or deleted by the
             * current command or a later command in this transaction.
             */
            false
        }

        TM_Invisible => {
            elog!(ERROR, "attempted to lock invisible tuple");
            /* break; -- not reached */
        }

        _ => {
            elog!(ERROR, "unrecognized table_tuple_lock status: %u", result);
            /* break; -- not reached */
        }
    }

    /* return false; -- keep compiler quiet: every arm returns or throws */
}

/*
 * Apply the cheap checks that depend only on riinfo; this runs for every
 * row.  Checks that need the referenced index or catalog lookups are made
 * once by ri_check_fastpath_index(), which caches the result in
 * fastpath_state; an unknown state still needs it before using the fast
 * path.
 */
unsafe fn ri_fastpath_is_applicable(riinfo: *const RI_ConstraintInfo) -> bool {
    /*
     * Partitioned referenced tables are skipped for simplicity, since they
     * require routing the probe through the correct partition using
     * PartitionDirectory.
     */
    if (*riinfo).pk_is_partitioned {
        return false;
    }

    /*
     * Temporal foreign keys use range overlap and containment semantics (&&,
     * <@, range_agg()) that inherently involve aggregation and multiple-row
     * reasoning, so they stay on the SPI path.
     */
    if (*riinfo).hasperiod {
        return false;
    }

    (*riinfo).fastpath_state != RI_FASTPATH_UNUSABLE
}

/*
 * Check eligibility that depends on the index or on the FK column types
 * lazily, like fast-path scan metadata.  Cache both success and failure until
 * the constraint information is reloaded.
 *
 * The caller has locked the referenced table, reloaded conindid, and opened
 * the index.  Looking up index properties in ri_LoadConstraintInfo() would
 * race with REINDEX CONCURRENTLY dropping an index read before that lock.
 * The index-property checks use the held relation descriptors, and the check
 * of the FK column types uses fk_rel.
 */
unsafe fn ri_check_fastpath_index(
    mut riinfo: *mut RI_ConstraintInfo,
    fk_rel: Relation,
    pk_rel: Relation,
    idx_rel: Relation,
) -> bool {
    /* Opening the index can have processed further invalidations. */
    if !(*riinfo).valid {
        riinfo = ri_LoadConstraintInfo((*riinfo).constraint_id);
    }

    if (*riinfo).fastpath_state != RI_FASTPATH_UNKNOWN {
        return (*riinfo).fastpath_state == RI_FASTPATH_USABLE;
    }

    /*
     * The fast path probes the referenced index directly.  A foreign key's
     * referenced index need not be a primary key; transformFkeyCheckAttrs()
     * accepts any unique index, so an out-of-tree amcanunique access method
     * could reach here.  Restrict the fast path to btree; other access
     * methods fall back to SPI.
     */
    if (*(*idx_rel).rd_rel).relam != BTREE_AM_OID as Oid {
        (*riinfo).fastpath_state = RI_FASTPATH_UNUSABLE;
        return false;
    }

    /*
     * Leave comparisons with a different index and referenced-column
     * collation to SPI.  Map index keys to table attributes because the FK
     * columns need not be listed in index order.  Ignore INCLUDE columns.
     */
    let mut i: c_int = 0;
    while i < (*(*idx_rel).rd_index).indnkeyatts as c_int {
        let attnum: AttrNumber = *(&raw const (*(*idx_rel).rd_index).indkey.values)
            .cast::<int16>()
            .offset(i as isize);

        if *(*idx_rel).rd_indcollation.offset(i as isize) != RIAttCollation(pk_rel, attnum as c_int)
        {
            (*riinfo).fastpath_state = RI_FASTPATH_UNUSABLE;
            return false;
        }
        i += 1;
    }

    /*
     * The equality operator stored in pg_constraint must still be an equality
     * member of the index opfamily.  When it is not, the direct fast-path
     * probe errors, so mark the fast path unusable and fall back to SPI,
     * which uses the same operator in a query where the planner simply
     * declines the index.
     */
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let mut idx_col: c_int;

        idx_col = 0;
        while idx_col < (*(*idx_rel).rd_index).indnkeyatts as c_int {
            if *(&raw const (*(*idx_rel).rd_index).indkey.values)
                .cast::<int16>()
                .offset(idx_col as isize)
                == (*riinfo).pk_attnums[i as usize]
            {
                break;
            }
            idx_col += 1;
        }
        Assert!(idx_col < (*(*idx_rel).rd_index).indnkeyatts as c_int);

        if get_op_opfamily_strategy(
            (*riinfo).pf_eq_oprs[i as usize],
            *(*idx_rel).rd_opfamily.offset(idx_col as isize),
        ) != BTEqualStrategyNumber
        {
            (*riinfo).fastpath_state = RI_FASTPATH_UNUSABLE;
            return false;
        }
        i += 1;
    }

    /*
     * The fast path passes FK values to the equality operator as they are, so
     * it needs the FK type to be binary-coercible to the operator's right
     * input type.  That covers cross-type operators, which take the FK type
     * directly, domains, and binary-compatible types.  Any other coercion is
     * left to SPI, which applies it as part of the query.
     */
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let fk_type: Oid = RIAttType(fk_rel, (*riinfo).fk_attnums[i as usize] as c_int);
        /* both set by op_input_types() */
        let mut lefttype: Oid = 0;
        let mut righttype: Oid = 0;

        op_input_types(
            (*riinfo).pf_eq_oprs[i as usize],
            &raw mut lefttype,
            &raw mut righttype,
        );
        if !IsBinaryCoercible(fk_type, righttype) {
            (*riinfo).fastpath_state = RI_FASTPATH_UNUSABLE;
            return false;
        }
        i += 1;
    }

    (*riinfo).fastpath_state = RI_FASTPATH_USABLE;
    true
}

/*
 * ri_CheckPermissions
 *		Check permissions for the SELECT ... FOR KEY SHARE used by the SPI
 *		path, as the referenced table's owner.
 *
 * Go through ExecCheckPermissions() with a manufactured range table so that
 * ExecutorCheckPerms_hook gets control, as it does for the query the SPI
 * path executes.
 */
unsafe fn ri_CheckPermissions(riinfo: *const RI_ConstraintInfo, query_rel: Relation) {
    let aclresult: AclResult;
    /* ACL_SELECT | ACL_SELECT_FOR_UPDATE is an int, converted to AclMode */
    let requiredPerms: AclMode = (ACL_SELECT | ACL_SELECT_FOR_UPDATE) as AclMode;
    let rte: *mut RangeTblEntry;
    let perminfo: *mut RTEPermissionInfo;

    /* USAGE on schema. */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        RelationGetNamespace(query_rel),
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            OBJECT_SCHEMA,
            get_namespace_name(RelationGetNamespace(query_rel)),
        );
    }

    /*
     * SELECT is needed only on the referenced key columns.  FOR KEY SHARE
     * also needs UPDATE privilege, which may be granted on any column; leave
     * updatedCols empty as the SPI query does.
     */
    perminfo = makeNode::<RTEPermissionInfo>(T_RTEPermissionInfo);
    (*perminfo).relid = RelationGetRelid(query_rel);
    (*perminfo).requiredPerms = requiredPerms;
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let attno: c_int =
            (*riinfo).pk_attnums[i as usize] as c_int - FirstLowInvalidHeapAttributeNumber;

        (*perminfo).selectedCols = bms_add_member((*perminfo).selectedCols, attno);
        i += 1;
    }

    rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    (*rte).rtekind = RTE_RELATION;
    (*rte).relid = RelationGetRelid(query_rel);
    (*rte).relkind = (*(*query_rel).rd_rel).relkind;
    (*rte).rellockmode = RowShareLock;
    (*rte).perminfoindex = 1;

    let _ = ExecCheckPermissions(list_make1(rte), list_make1(perminfo), true);
}

/*
 * recheck_matched_pk_tuple
 *		After following an update chain (tmfd.traversed), verify that
 *		the locked PK tuple still matches the original search keys.
 *
 * A non-key update (e.g. changing a non-PK column) creates a new tuple version
 * that we've now locked, but the key is unchanged -- that's fine.  A key
 * update means the value we were looking for is gone, so we should treat it as
 * not found.
 */
unsafe fn recheck_matched_pk_tuple(
    idxrel: Relation,
    skeys: *mut ScanKeyData,
    nkeys: c_int,
    new_slot: *mut TupleTableSlot,
) -> bool {
    /*
     * TODO: BuildIndexInfo does a syscache lookup + palloc on every call.
     * This only fires on the concurrent-update path (tmfd.traversed), which
     * should be rare, so the cost is acceptable for now.  If profiling shows
     * otherwise, cache the IndexInfo in FastPathMeta.
     */
    let indexInfo: *mut IndexInfo = BuildIndexInfo(idxrel);
    let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    let mut matched: bool = true;

    /* PK indexes never have these. */
    Assert!((*indexInfo).ii_Expressions == NIL && (*indexInfo).ii_ExclusionOps.is_null());

    /* Form the index values and isnull flags given the table tuple. */
    Assert!(nkeys == (*indexInfo).ii_NumIndexKeyAttrs);
    FormIndexDatum(
        indexInfo,
        new_slot,
        null_mut(),
        values.as_mut_ptr(),
        isnull.as_mut_ptr(),
    );
    let mut i: c_int = 0;
    while i < nkeys {
        let skey: *mut ScanKeyData = skeys.offset(i as isize);

        /*
         * A foreign key may reference a nullable unique column, so the
         * version we chased the update chain to may have a NULL in a key
         * column.  A NULL never equals the value we searched for, so treat it
         * as no match, as the SPI path's requalification would.
         */
        if isnull[i as usize]
            || !DatumGetBool(FunctionCall2Coll(
                &raw mut (*skey).sk_func,
                (*skey).sk_collation,
                values[i as usize],
                (*skey).sk_argument,
            ))
        {
            matched = false;
            break;
        }
        i += 1;
    }

    matched
}

/*
 * ri_CheckFunctionPermissions
 *		Check EXECUTE privilege on the functions the fast path invokes on the
 *		FK values, as the referenced table's owner.
 *
 * This parallels the checks ExecInitFunc() performs when the SPI path
 * initializes its generated query, where the equality operator's function
 * appears in the WHERE clause.  The fast path is not used when the FK values
 * need coercion (see ri_check_fastpath_index()), so that is the only function
 * to check.  Call with the user id already switched to the referenced table's
 * owner.
 */
unsafe fn ri_CheckFunctionPermissions(
    riinfo: *const RI_ConstraintInfo,
    fpmeta: *const FastPathMeta,
) {
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let funcid: Oid = (*fpmeta).regops[i as usize];
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            ProcedureRelationId as Oid,
            funcid,
            GetUserId(),
            ACL_EXECUTE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(funcid));
        }
        InvokeFunctionExecuteHook(funcid);
        i += 1;
    }
}

/*
 * build_index_scankeys
 *		Build ScanKeys for a direct index probe of the PK's unique index.
 *
 * Uses operator procedures and strategy numbers cached by
 * ri_populate_fastpath_metadata() rather than looking them up on each
 * invocation.  The FK values are used as they are: the fast path is only
 * used when they need no coercion to the operator's input type.
 */
unsafe fn build_index_scankeys(
    riinfo: *const RI_ConstraintInfo,
    fpmeta: *const FastPathMeta,
    idx_rel: Relation,
    pk_vals: *const Datum,
    skeys: ScanKey,
) {
    Assert!(!fpmeta.is_null());

    /*
     * Set up ScanKeys for the index scan. This is essentially how
     * ExecIndexBuildScanKeys() sets them up.  Use the cached index_attnos and
     * the corresponding collation since FK columns may be in a different
     * order than PK index columns.  Place each scan key at the array position
     * corresponding to its index column, since btree requires keys to be
     * ordered by attribute number.
     */
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let pkattrno: AttrNumber = (*fpmeta).index_attnos[i as usize];
        let skey_pos: c_int = pkattrno as c_int - 1; /* 0-based array position */

        ScanKeyEntryInitialize(
            skeys.offset(skey_pos as isize),
            0,
            pkattrno,
            (*fpmeta).strats[i as usize] as StrategyNumber,
            (*fpmeta).subtypes[i as usize],
            *(*idx_rel).rd_indcollation.offset(skey_pos as isize),
            (*fpmeta).regops[i as usize],
            *pk_vals.offset(i as isize),
        );
        i += 1;
    }
}

/*
 * ri_populate_fastpath_metadata
 *		Cache per-key metadata needed by build_index_scankeys().
 *
 * Looks up the operator procedure OID and index strategy/subtype for each
 * key column.  Called lazily on first use and persists for the lifetime of
 * the RI_ConstraintInfo entry.
 */
unsafe fn ri_populate_fastpath_metadata(riinfo: *mut RI_ConstraintInfo, idx_rel: Relation) {
    let fpmeta: *mut FastPathMeta;
    let oldcxt: MemoryContext = MemoryContextSwitchTo(TopMemoryContext);

    Assert!(!riinfo.is_null() && (*riinfo).valid);
    Assert!((*riinfo).fpmeta.is_null());

    fpmeta = palloc_object::<FastPathMeta>();
    (*fpmeta).next_dead = null_mut();

    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let eq_opr: Oid = (*riinfo).pf_eq_oprs[i as usize];
        /* set by get_op_opfamily_properties() */
        let mut lefttype: Oid = 0;
        let mut idx_col: c_int;

        /*
         * Find the index column position for this constraint key.  The FK
         * constraint may reference columns in a different order than they
         * appear in the PK index, so we must map pk_attnums[i] to the
         * corresponding index column position.
         */
        idx_col = 0;
        while idx_col < (*riinfo).nkeys {
            if *(&raw const (*(*idx_rel).rd_index).indkey.values)
                .cast::<int16>()
                .offset(idx_col as isize)
                == (*riinfo).pk_attnums[i as usize]
            {
                break;
            }
            idx_col += 1;
        }
        Assert!(idx_col < (*riinfo).nkeys);

        /* 1-based attribute number */
        (*fpmeta).index_attnos[i as usize] = (idx_col + 1) as AttrNumber;

        (*fpmeta).regops[i as usize] = get_opcode(eq_opr);

        get_op_opfamily_properties(
            eq_opr,
            *(*idx_rel).rd_opfamily.offset(idx_col as isize),
            false,
            (&raw mut (*fpmeta).strats)
                .cast::<c_int>()
                .offset(i as isize),
            &raw mut lefttype,
            (&raw mut (*fpmeta).subtypes)
                .cast::<Oid>()
                .offset(i as isize),
        );
        i += 1;
    }

    (*riinfo).fpmeta = fpmeta;
    MemoryContextSwitchTo(oldcxt);
}

/*
 * Extract fields from a tuple into Datum/nulls arrays
 */
#[allow(unused_variables)] /* rel is unused, as in the C */
unsafe fn ri_ExtractValues(
    rel: Relation,
    slot: *mut TupleTableSlot,
    riinfo: *const RI_ConstraintInfo,
    rel_is_pk: bool,
    vals: *mut Datum,
    nulls: *mut c_char,
) {
    let attnums: *const int16;
    /* set by slot_getattr() */
    let mut isnull: bool = false;

    if rel_is_pk {
        attnums = (&raw const (*riinfo).pk_attnums).cast::<int16>();
    } else {
        attnums = (&raw const (*riinfo).fk_attnums).cast::<int16>();
    }

    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        *vals.offset(i as isize) =
            slot_getattr(slot, *attnums.offset(i as isize) as c_int, &raw mut isnull);
        *nulls.offset(i as isize) = if isnull {
            b'n' as c_char
        } else {
            b' ' as c_char
        };
        i += 1;
    }
}

/*
 * Produce an error report
 *
 * If the failed constraint was on insert/update to the FK table,
 * we want the key names and values extracted from there, and the error
 * message to look like 'key blah is not present in PK'.
 * Otherwise, the attr names and values come from the PK table and the
 * message looks like 'key blah is still referenced from FK'.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ri_ReportViolation(
    riinfo: *const RI_ConstraintInfo,
    pk_rel: Relation,
    fk_rel: Relation,
    violatorslot: *mut TupleTableSlot,
    mut tupdesc: TupleDesc,
    queryno: c_int,
    is_restrict: bool,
    partgone: bool,
) -> ! {
    pg_func!(ri_ReportViolation);
    let mut key_names = MaybeUninit::<StringInfoData>::uninit();
    let mut key_values = MaybeUninit::<StringInfoData>::uninit();
    let onfk: bool;
    let attnums: *const int16;
    let rel_oid: Oid;
    let mut aclresult: AclResult;
    let mut has_perm: bool = true;

    /*
     * Determine which relation to complain about.  If tupdesc wasn't passed
     * by caller, assume the violator tuple came from there.
     */
    onfk = queryno == RI_PLAN_CHECK_LOOKUPPK;
    if onfk {
        attnums = (&raw const (*riinfo).fk_attnums).cast::<int16>();
        rel_oid = (*fk_rel).rd_id;
        if tupdesc.is_null() {
            tupdesc = (*fk_rel).rd_att;
        }
    } else {
        attnums = (&raw const (*riinfo).pk_attnums).cast::<int16>();
        rel_oid = (*pk_rel).rd_id;
        if tupdesc.is_null() {
            tupdesc = (*pk_rel).rd_att;
        }
    }

    /*
     * Check permissions- if the user does not have access to view the data in
     * any of the key columns then we don't include the errdetail() below.
     *
     * Check if RLS is enabled on the relation first.  If so, we don't return
     * any specifics to avoid leaking data.
     *
     * Check table-level permissions next and, failing that, column-level
     * privileges.
     *
     * When a partition at the referenced side is being detached/dropped, we
     * needn't check, since the user must be the table owner anyway.
     */
    if partgone {
        has_perm = true;
    } else if check_enable_rls(rel_oid, InvalidOid, true) != RLS_ENABLED as c_int {
        aclresult = pg_class_aclcheck(rel_oid, GetUserId(), ACL_SELECT as AclMode);
        if aclresult != ACLCHECK_OK {
            /* Try for column-level permissions */
            let mut idx: c_int = 0;
            while idx < (*riinfo).nkeys {
                aclresult = pg_attribute_aclcheck(
                    rel_oid,
                    *attnums.offset(idx as isize),
                    GetUserId(),
                    ACL_SELECT as AclMode,
                );

                /* No access to the key */
                if aclresult != ACLCHECK_OK {
                    has_perm = false;
                    break;
                }
                idx += 1;
            }
        }
    } else {
        has_perm = false;
    }

    if has_perm {
        /* Get printable versions of the keys involved */
        initStringInfo(key_names.as_mut_ptr());
        initStringInfo(key_values.as_mut_ptr());
        let mut idx: c_int = 0;
        while idx < (*riinfo).nkeys {
            let fnum: c_int = *attnums.offset(idx as isize) as c_int;
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, fnum - 1);
            let name: *mut c_char;
            let val: *mut c_char;
            let datum: Datum;
            /* set by slot_getattr() */
            let mut isnull: bool = false;

            name = NameStr(&raw const (*att).attname);

            datum = slot_getattr(violatorslot, fnum, &raw mut isnull);
            if !isnull {
                /* both set by getTypeOutputInfo() */
                let mut foutoid: Oid = 0;
                let mut typisvarlena: bool = false;

                getTypeOutputInfo((*att).atttypid, &raw mut foutoid, &raw mut typisvarlena);
                val = OidOutputFunctionCall(foutoid, datum);
            } else {
                val = c"null".as_ptr().cast_mut();
            }

            if idx > 0 {
                appendStringInfoString(key_names.as_mut_ptr(), c", ".as_ptr());
                appendStringInfoString(key_values.as_mut_ptr(), c", ".as_ptr());
            }
            appendStringInfoString(key_names.as_mut_ptr(), name);
            appendStringInfoString(key_values.as_mut_ptr(), val);
            idx += 1;
        }
    }

    if partgone {
        ereport!(
            ERROR,
            errcode(ERRCODE_FOREIGN_KEY_VIOLATION),
            errmsg!(
                "removing partition \"%s\" violates foreign key constraint \"%s\"",
                RelationGetRelationName(pk_rel),
                NameStr(&raw const (*riinfo).conname)
            ),
            errdetail!(
                "Key (%s)=(%s) is still referenced from table \"%s\".",
                (*key_names.as_ptr()).data,
                (*key_values.as_ptr()).data,
                RelationGetRelationName(fk_rel)
            ),
            errtableconstraint(fk_rel, NameStr(&raw const (*riinfo).conname))
        );
    } else if onfk {
        ereport!(
            ERROR,
            errcode(ERRCODE_FOREIGN_KEY_VIOLATION),
            errmsg!(
                "insert or update on table \"%s\" violates foreign key constraint \"%s\"",
                RelationGetRelationName(fk_rel),
                NameStr(&raw const (*riinfo).conname)
            ),
            if has_perm {
                errdetail!(
                    "Key (%s)=(%s) is not present in table \"%s\".",
                    (*key_names.as_ptr()).data,
                    (*key_values.as_ptr()).data,
                    RelationGetRelationName(pk_rel)
                )
            } else {
                errdetail!(
                    "Key is not present in table \"%s\".",
                    RelationGetRelationName(pk_rel)
                )
            },
            errtableconstraint(fk_rel, NameStr(&raw const (*riinfo).conname))
        );
    } else if is_restrict {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESTRICT_VIOLATION),
            errmsg!(
                "update or delete on table \"%s\" violates RESTRICT setting of foreign key constraint \"%s\" on table \"%s\"",
                RelationGetRelationName(pk_rel),
                NameStr(&raw const (*riinfo).conname),
                RelationGetRelationName(fk_rel)
            ),
            if has_perm {
                errdetail!(
                    "Key (%s)=(%s) is referenced from table \"%s\".",
                    (*key_names.as_ptr()).data,
                    (*key_values.as_ptr()).data,
                    RelationGetRelationName(fk_rel)
                )
            } else {
                errdetail!(
                    "Key is referenced from table \"%s\".",
                    RelationGetRelationName(fk_rel)
                )
            },
            errtableconstraint(fk_rel, NameStr(&raw const (*riinfo).conname))
        );
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_FOREIGN_KEY_VIOLATION),
            errmsg!(
                "update or delete on table \"%s\" violates foreign key constraint \"%s\" on table \"%s\"",
                RelationGetRelationName(pk_rel),
                NameStr(&raw const (*riinfo).conname),
                RelationGetRelationName(fk_rel)
            ),
            if has_perm {
                errdetail!(
                    "Key (%s)=(%s) is still referenced from table \"%s\".",
                    (*key_names.as_ptr()).data,
                    (*key_values.as_ptr()).data,
                    RelationGetRelationName(fk_rel)
                )
            } else {
                errdetail!(
                    "Key is still referenced from table \"%s\".",
                    RelationGetRelationName(fk_rel)
                )
            },
            errtableconstraint(fk_rel, NameStr(&raw const (*riinfo).conname))
        );
    }
}

/*
 * ri_NullCheck -
 *
 * Determine the NULL state of all key values in a tuple
 *
 * Returns one of RI_KEYS_ALL_NULL, RI_KEYS_NONE_NULL or RI_KEYS_SOME_NULL.
 */
#[allow(unused_variables)] /* tupDesc is unused, as in the C */
unsafe fn ri_NullCheck(
    tupDesc: TupleDesc,
    slot: *mut TupleTableSlot,
    riinfo: *const RI_ConstraintInfo,
    rel_is_pk: bool,
) -> c_int {
    let attnums: *const int16;
    let mut allnull: bool = true;
    let mut nonenull: bool = true;

    if rel_is_pk {
        attnums = (&raw const (*riinfo).pk_attnums).cast::<int16>();
    } else {
        attnums = (&raw const (*riinfo).fk_attnums).cast::<int16>();
    }

    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        if slot_attisnull(slot, *attnums.offset(i as isize) as c_int) {
            nonenull = false;
        } else {
            allnull = false;
        }
        i += 1;
    }

    if allnull {
        return RI_KEYS_ALL_NULL;
    }

    if nonenull {
        return RI_KEYS_NONE_NULL;
    }

    RI_KEYS_SOME_NULL
}

/*
 * ri_InitHashTables -
 *
 * Initialize our internal hash tables.
 */
unsafe fn ri_InitHashTables() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<RI_ConstraintInfo>();
    ri_constraint_cache = hash_create(
        c"RI constraint cache".as_ptr(),
        RI_INIT_CONSTRAINTHASHSIZE as int64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );

    /* Arrange to flush cache on pg_constraint, pg_amop or pg_cast changes */
    CacheRegisterSyscacheCallback(
        CONSTROID,
        Some(InvalidateConstraintCacheCallBack),
        0 as Datum,
    );
    CacheRegisterSyscacheCallback(
        AMOPOPID,
        Some(InvalidateConstraintCacheCallBack),
        0 as Datum,
    );
    CacheRegisterSyscacheCallback(
        CASTSOURCETARGET,
        Some(InvalidateConstraintCacheCallBack),
        0 as Datum,
    );

    (*ctl.as_mut_ptr()).keysize = size_of::<RI_QueryKey>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<RI_QueryHashEntry>();
    ri_query_cache = hash_create(
        c"RI query cache".as_ptr(),
        RI_INIT_QUERYHASHSIZE as int64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );

    (*ctl.as_mut_ptr()).keysize = size_of::<RI_CompareKey>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<RI_CompareHashEntry>();
    ri_compare_cache = hash_create(
        c"RI compare cache".as_ptr(),
        RI_INIT_QUERYHASHSIZE as int64,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );
}

/*
 * ri_FetchPreparedPlan -
 *
 * Lookup for a query key in our private hash table of prepared
 * and saved SPI execution plans. Return the plan if found or NULL.
 */
unsafe fn ri_FetchPreparedPlan(key: *mut RI_QueryKey) -> SPIPlanPtr {
    let entry: *mut RI_QueryHashEntry;
    let plan: SPIPlanPtr;

    /*
     * On the first call initialize the hashtable
     */
    if ri_query_cache.is_null() {
        ri_InitHashTables();
    }

    /*
     * Lookup for the key
     */
    entry = hash_search(ri_query_cache, key.cast::<c_void>(), HASH_FIND, null_mut())
        as *mut RI_QueryHashEntry;
    if entry.is_null() {
        return null_mut();
    }

    /*
     * Check whether the plan is still valid.  If it isn't, we don't want to
     * simply rely on plancache.c to regenerate it; rather we should start
     * from scratch and rebuild the query text too.  This is to cover cases
     * such as table/column renames.  We depend on the plancache machinery to
     * detect possible invalidations, though.
     *
     * CAUTION: this check is only trustworthy if the caller has already
     * locked both FK and PK rels.
     */
    plan = (*entry).plan;
    if !plan.is_null() && SPI_plan_is_valid(plan) {
        return plan;
    }

    /*
     * Otherwise, detach the stale plan from the entry so that the caller's
     * replacement can be hashed under the same key, and free it if we can.
     *
     * We can't if an RI check further up the stack is executing this very
     * plan.  The check's query can run user-defined code (a cast function
     * applied to the FK values, or a trigger fired by a cascaded update or
     * delete, say) whose DML fires another RI check for the same constraint,
     * and hence the same query key, before the outer SPI_execute_snapshot()
     * returns.  If the plan has been invalidated in between, freeing it here
     * would pull the SPIPlan out from under the outer _SPI_execute_plan(). So
     * in that case queue it on ri_plan_dead_list, to be freed once no check
     * is executing it any more.
     */
    (*entry).plan = null_mut();
    if !plan.is_null() {
        if !ri_PlanIsExecuting(plan) {
            SPI_freeplan(plan);
        } else {
            let oldcxt: MemoryContext = MemoryContextSwitchTo(TopMemoryContext);

            ri_plan_dead_list = lappend(ri_plan_dead_list, plan.cast::<c_void>());
            MemoryContextSwitchTo(oldcxt);
        }
    }

    null_mut()
}

/*
 * ri_HashPreparedPlan -
 *
 * Add another plan to our private SPI query plan hashtable.
 */
unsafe fn ri_HashPreparedPlan(key: *mut RI_QueryKey, plan: SPIPlanPtr) {
    let entry: *mut RI_QueryHashEntry;
    /* set by hash_search() */
    let mut found: bool = false;

    /*
     * On the first call initialize the hashtable
     */
    if ri_query_cache.is_null() {
        ri_InitHashTables();
    }

    /*
     * Add the new plan.  We might be overwriting an entry previously found
     * invalid by ri_FetchPreparedPlan.
     */
    entry = hash_search(
        ri_query_cache,
        key.cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut RI_QueryHashEntry;
    Assert!(!found || (*entry).plan.is_null());
    (*entry).plan = plan;
}

/*
 * ri_PushExecutingPlan -
 *
 * Record that ri_PerformCheck() is about to execute plan.  Returns the depth
 * of the stack before the push; the caller pops by setting
 * ri_executing_depth back to it when SPI_execute_snapshot() returns or
 * throws an error.
 */
unsafe fn ri_PushExecutingPlan(plan: SPIPlanPtr) -> c_int {
    let depth: c_int = ri_executing_depth;

    if ri_executing_depth >= ri_executing_maxdepth {
        let newmax: c_int = Max(8, ri_executing_maxdepth * 2);

        /* newmax * sizeof(SPIPlanPtr) is computed in size_t */
        if ri_executing_plans.is_null() {
            ri_executing_plans = MemoryContextAlloc(
                TopMemoryContext,
                (newmax as Size).wrapping_mul(size_of::<SPIPlanPtr>()),
            ) as *mut SPIPlanPtr;
        } else {
            ri_executing_plans = repalloc(
                ri_executing_plans.cast::<c_void>(),
                (newmax as Size).wrapping_mul(size_of::<SPIPlanPtr>()),
            ) as *mut SPIPlanPtr;
        }
        ri_executing_maxdepth = newmax;
    }
    *ri_executing_plans.offset(ri_executing_depth as isize) = plan;
    ri_executing_depth += 1;

    depth
}

/*
 * ri_PlanIsExecuting -
 *
 * Is plan being executed by an ri_PerformCheck() call in progress?  The
 * stack is as deep as RI checks nest, so a linear scan is fine.
 */
unsafe fn ri_PlanIsExecuting(plan: SPIPlanPtr) -> bool {
    let mut i: c_int = 0;
    while i < ri_executing_depth {
        if *ri_executing_plans.offset(i as isize) == plan {
            return true;
        }
        i += 1;
    }
    false
}

/*
 * ri_FreeDeadPlans -
 *
 * Free the plans queued on ri_plan_dead_list that no RI check is executing
 * any more, keeping the others queued.  With the stack empty, that is all of
 * them.
 */
unsafe fn ri_FreeDeadPlans() {
    let mut plans: *mut List = ri_plan_dead_list;
    let mut lc: *mut ListCell;

    /*
     * Detach the list from the static before freeing, so that an error while
     * freeing a plan does not leave a dangling pointer to a half-freed plan
     * in it.  Not expected, but we may be called from the abort path, where
     * no further cleanup pass would come to fix that up.
     */
    ri_plan_dead_list = NIL;

    foreach!(lc, plans, lc__state, {
        let plan: SPIPlanPtr = *lfirst(lc) as SPIPlanPtr;

        if ri_PlanIsExecuting(plan) {
            continue;
        }
        SPI_freeplan(plan);
        plans = foreach_delete_current!(plans, lc__state);
    });

    /* Put back whatever is still executing, if any. */
    Assert!(plans == NIL || ri_executing_depth > 0);
    ri_plan_dead_list = plans;
}

/*
 * ri_KeysEqual -
 *
 * Check if all key values in OLD and NEW are "equivalent":
 * For normal FKs we check for equality.
 * For temporal FKs we check that the PK side is a superset of its old value,
 * or the FK side is a subset of its old value.
 *
 * Note: at some point we might wish to redefine this as checking for
 * "IS NOT DISTINCT" rather than "=", that is, allow two nulls to be
 * considered equal.  Currently there is no need since all callers have
 * previously found at least one of the rows to contain no nulls.
 */
unsafe fn ri_KeysEqual(
    rel: Relation,
    oldslot: *mut TupleTableSlot,
    newslot: *mut TupleTableSlot,
    riinfo: *const RI_ConstraintInfo,
    rel_is_pk: bool,
) -> bool {
    let attnums: *const int16;

    if rel_is_pk {
        attnums = (&raw const (*riinfo).pk_attnums).cast::<int16>();
    } else {
        attnums = (&raw const (*riinfo).fk_attnums).cast::<int16>();
    }

    /* XXX: could be worthwhile to fetch all necessary attrs at once */
    let mut i: c_int = 0;
    while i < (*riinfo).nkeys {
        let oldvalue: Datum;
        let newvalue: Datum;
        /* set by slot_getattr() */
        let mut isnull: bool = false;

        /*
         * Get one attribute's oldvalue. If it is NULL - they're not equal.
         */
        oldvalue = slot_getattr(
            oldslot,
            *attnums.offset(i as isize) as c_int,
            &raw mut isnull,
        );
        if isnull {
            return false;
        }

        /*
         * Get one attribute's newvalue. If it is NULL - they're not equal.
         */
        newvalue = slot_getattr(
            newslot,
            *attnums.offset(i as isize) as c_int,
            &raw mut isnull,
        );
        if isnull {
            return false;
        }

        if rel_is_pk {
            /*
             * If we are looking at the PK table, then do a bytewise
             * comparison.  We must propagate PK changes if the value is
             * changed to one that "looks" different but would compare as
             * equal using the equality operator.  This only makes a
             * difference for ON UPDATE CASCADE, but for consistency we treat
             * all changes to the PK the same.
             */
            let att: *mut CompactAttribute = TupleDescCompactAttr(
                (*oldslot).tts_tupleDescriptor,
                *attnums.offset(i as isize) as c_int - 1,
            );

            if !datum_image_eq(oldvalue, newvalue, (*att).attbyval, (*att).attlen as c_int) {
                return false;
            }
        } else {
            let eq_opr: Oid;

            /*
             * When comparing the PERIOD columns we can skip the check
             * whenever the referencing column stayed equal or shrank, so test
             * with the contained-by operator instead.
             */
            if (*riinfo).hasperiod && i == (*riinfo).nkeys - 1 {
                eq_opr = (*riinfo).period_contained_by_oper;
            } else {
                eq_opr = (*riinfo).ff_eq_oprs[i as usize];
            }

            /*
             * For the FK table, compare with the appropriate equality
             * operator.  Changes that compare equal will still satisfy the
             * constraint after the update.
             */
            if !ri_CompareWithCast(
                eq_opr,
                RIAttType(rel, *attnums.offset(i as isize) as c_int),
                RIAttCollation(rel, *attnums.offset(i as isize) as c_int),
                newvalue,
                oldvalue,
            ) {
                return false;
            }
        }
        i += 1;
    }

    true
}

/*
 * ri_CompareWithCast -
 *
 * Call the appropriate comparison operator for two values.
 * Normally this is equality, but for the PERIOD part of foreign keys
 * it is ContainedBy, so the order of lhs vs rhs is significant.
 * See below for how the collation is applied.
 *
 * NB: we have already checked that neither value is null.
 */
unsafe fn ri_CompareWithCast(
    eq_opr: Oid,
    typeid: Oid,
    collid: Oid,
    mut lhs: Datum,
    mut rhs: Datum,
) -> bool {
    let entry: *mut RI_CompareHashEntry = ri_HashCompareOp(eq_opr, typeid);

    /* Do we need to cast the values? */
    if OidIsValid((*entry).cast_func_finfo.fn_oid) {
        let castfunc: Oid = (*entry).cast_func_finfo.fn_oid;
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            ProcedureRelationId as Oid,
            castfunc,
            GetUserId(),
            ACL_EXECUTE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(castfunc));
        }
        InvokeFunctionExecuteHook(castfunc);

        lhs = FunctionCall3(
            &raw mut (*entry).cast_func_finfo,
            lhs,
            Int32GetDatum(-1),   /* typmod */
            BoolGetDatum(false), /* implicit coercion */
        );
        rhs = FunctionCall3(
            &raw mut (*entry).cast_func_finfo,
            rhs,
            Int32GetDatum(-1),   /* typmod */
            BoolGetDatum(false), /* implicit coercion */
        );
    }

    /*
     * Apply the comparison operator.
     *
     * Note: This function is part of a call stack that determines whether an
     * update to a row is significant enough that it needs checking or action
     * on the other side of a foreign-key constraint.  Therefore, the
     * comparison here would need to be done with the collation of the *other*
     * table.  For simplicity (e.g., we might not even have the other table
     * open), we'll use our own collation.  This is fine because we require
     * that both collations have the same notion of equality (either they are
     * both deterministic or else they are both the same).
     *
     * With range/multirangetypes, the collation of the base type is stored as
     * part of the rangetype (pg_range.rngcollation), and always used, so
     * there is no danger of inconsistency even using a non-equals operator.
     * But if we support arbitrary types with PERIOD, we should perhaps just
     * always force a re-check.
     */
    DatumGetBool(FunctionCall2Coll(
        &raw mut (*entry).eq_opr_finfo,
        collid,
        lhs,
        rhs,
    ))
}

/*
 * ri_HashCompareOp -
 *
 * See if we know how to compare two values, and create a new hash entry
 * if not.
 */
unsafe fn ri_HashCompareOp(eq_opr: Oid, typeid: Oid) -> *mut RI_CompareHashEntry {
    pg_func!(ri_HashCompareOp);
    let mut key: RI_CompareKey = zeroed();
    let entry: *mut RI_CompareHashEntry;
    /* set by hash_search() */
    let mut found: bool = false;

    /*
     * On the first call initialize the hashtable
     */
    if ri_compare_cache.is_null() {
        ri_InitHashTables();
    }

    /*
     * Find or create a hash entry.  Note we're assuming RI_CompareKey
     * contains no struct padding.
     */
    key.eq_opr = eq_opr;
    key.typeid = typeid;
    entry = hash_search(
        ri_compare_cache,
        (&raw const key).cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut RI_CompareHashEntry;
    if !found {
        (*entry).valid = false;
    }

    /*
     * If not already initialized, do so.  Since we'll keep this hash entry
     * for the life of the backend, put any subsidiary info for the function
     * cache structs into TopMemoryContext.
     */
    if !(*entry).valid {
        /* lefttype and righttype are set by op_input_types() */
        let mut lefttype: Oid = 0;
        let mut righttype: Oid = 0;
        /* set below or by find_coercion_pathway() */
        let mut castfunc: Oid = 0;
        let pathtype: CoercionPathType;

        /* We always need to know how to call the equality operator */
        fmgr_info_cxt(
            get_opcode(eq_opr),
            &raw mut (*entry).eq_opr_finfo,
            TopMemoryContext,
        );

        /*
         * If we chose to use a cast from FK to PK type, we may have to apply
         * the cast function to get to the operator's input type.
         *
         * XXX eventually it would be good to support array-coercion cases
         * here and in ri_CompareWithCast().  At the moment there is no point
         * because cases involving nonidentical array types will be rejected
         * at constraint creation time.
         *
         * XXX perhaps also consider supporting CoerceViaIO?  No need at the
         * moment since that will never be generated for implicit coercions.
         */
        op_input_types(eq_opr, &raw mut lefttype, &raw mut righttype);
        Assert!(lefttype == righttype);
        if typeid == lefttype {
            castfunc = InvalidOid; /* simplest case */
        } else {
            pathtype =
                find_coercion_pathway(lefttype, typeid, COERCION_IMPLICIT, &raw mut castfunc);
            if pathtype != COERCION_PATH_FUNC && pathtype != COERCION_PATH_RELABELTYPE {
                /*
                 * The declared input type of the eq_opr might be a
                 * polymorphic type such as ANYARRAY or ANYENUM, or other
                 * special cases such as RECORD; find_coercion_pathway
                 * currently doesn't subsume these special cases.
                 */
                if !IsBinaryCoercible(typeid, lefttype) {
                    elog!(
                        ERROR,
                        "no conversion function from %s to %s",
                        format_type_be(typeid),
                        format_type_be(lefttype)
                    );
                }
            }
        }
        if OidIsValid(castfunc) {
            fmgr_info_cxt(
                castfunc,
                &raw mut (*entry).cast_func_finfo,
                TopMemoryContext,
            );
        } else {
            (*entry).cast_func_finfo.fn_oid = InvalidOid;
        }
        (*entry).valid = true;
    }

    entry
}

/*
 * Given a trigger function OID, determine whether it is an RI trigger,
 * and if so whether it is attached to PK or FK relation.
 *
 * The C switches on the Oid; the case labels, plain int constants, are
 * converted to Oid for the comparison.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RI_FKey_trigger_type(tgfoid: Oid) -> c_int {
    match tgfoid {
        t if t == F_RI_FKEY_CASCADE_DEL as Oid
            || t == F_RI_FKEY_CASCADE_UPD as Oid
            || t == F_RI_FKEY_RESTRICT_DEL as Oid
            || t == F_RI_FKEY_RESTRICT_UPD as Oid
            || t == F_RI_FKEY_SETNULL_DEL as Oid
            || t == F_RI_FKEY_SETNULL_UPD as Oid
            || t == F_RI_FKEY_SETDEFAULT_DEL as Oid
            || t == F_RI_FKEY_SETDEFAULT_UPD as Oid
            || t == F_RI_FKEY_NOACTION_DEL as Oid
            || t == F_RI_FKEY_NOACTION_UPD as Oid =>
        {
            return RI_TRIGGER_PK;
        }

        t if t == F_RI_FKEY_CHECK_INS as Oid || t == F_RI_FKEY_CHECK_UPD as Oid => {
            return RI_TRIGGER_FK;
        }

        _ => {}
    }

    RI_TRIGGER_NONE
}

/*
 * AtEOXact_RI
 *		End-of-transaction cleanup for referential integrity.
 *
 * This releases objects that were detached from the RI caches during the
 * transaction but could not be freed on the spot, because an RI check
 * further up the stack might still have been using them:
 *
 * - fast-path metadata detached by InvalidateConstraintCacheCallBack(),
 *   queued on ri_fpmeta_dead_list;
 *
 * - SPI plans found invalid by ri_FetchPreparedPlan() while a check was
 *   executing them, queued on ri_plan_dead_list.  These are normally freed
 *   as soon as the check executing them finishes; we only see them here if
 *   an error interrupted that check and no later check finished normally in
 *   the transaction.
 *
 * Here no RI check can be in progress, so both can be released.  The
 * release is the same on the commit and the abort path; isCommit only
 * decides whether we can assert that the stack of executing plans is empty.
 *
 * There is no AtEOSubXact_RI() counterpart.  Nothing here is scoped to a
 * subtransaction: a detached object stays reachable from its dead list
 * whichever subtransaction detached it, and a check using one may be
 * running at an outer level, so releasing at subtransaction end would be
 * unsafe as well as unnecessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_RI(isCommit: bool) {
    while !ri_fpmeta_dead_list.is_null() {
        let dead: *mut FastPathMeta = ri_fpmeta_dead_list;

        ri_fpmeta_dead_list = (*dead).next_dead;
        pfree(dead.cast::<c_void>());
    }

    /*
     * No RI check can be in progress here, so clear the stack.  On commit it
     * must be empty already, since ri_PerformCheck() pops its plan whether
     * the query returns or throws.  On abort it may not be, because a FATAL
     * error skips those pops.
     */
    Assert!(ri_executing_depth == 0 || !isCommit);
    ri_executing_depth = 0;
    if ri_plan_dead_list != NIL {
        ri_FreeDeadPlans();
    }
}
