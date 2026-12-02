/*-------------------------------------------------------------------------
 *
 * pg_enum.rs
 *	  routines to support manipulation of the pg_enum relation
 *
 * Copyright (c) 2006-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_enum.rs
 *
 * Ported from pg_enum.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  sort_order_cmp is a private `unsafe extern "C" fn`, since
 * qsort() calls it through a function pointer; nothing compares its
 * address.  AddEnumLabel's backward `goto restart` is a labelled loop
 * (RULES.md, section 8).  The C's `volatile float4 midpoint` is written and
 * read with write_volatile/read_volatile, as the C's accesses are volatile.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{memset, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(EnumValuesCreate(_, _));
pg_check_decl!(EnumValuesDelete(_));
pg_check_decl!(AddEnumLabel(_, _, _, _, _));
pg_check_decl!(RenameEnumLabel(_, _, _));
pg_check_decl!(EnumUncommitted(_));
pg_check_decl!(AtEOXact_Enum());
pg_check_decl!(EstimateUncommittedEnumsSpace());
pg_check_decl!(SerializeUncommittedEnums(_, _));
pg_check_decl!(RestoreUncommittedEnums(_));

/* Potentially set by pg_upgrade_support functions */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_pg_enum_oid: Oid = InvalidOid;

/* the variable has the type catalog/binary_upgrade.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut Oid; 2] = [
            &raw mut pg_sys::binary_upgrade_next_pg_enum_oid,
            &raw mut binary_upgrade_next_pg_enum_oid,
        ];
    }
};

/*
 * We keep two transaction-lifespan hash tables, one containing the OIDs
 * of enum types made in the current transaction, and one containing the
 * OIDs of enum values created during the current transaction by
 * AddEnumLabel (but only if their enum type is not in the first hash).
 *
 * We disallow using enum values in the second hash until the transaction is
 * committed; otherwise, they might get into indexes where we can't clean
 * them up, and then if the transaction rolls back we have a broken index.
 * (See comments for check_safe_enum_use() in enum.c.)  Values created by
 * EnumValuesCreate are *not* entered into the table; we assume those are
 * created during CREATE TYPE, so they can't go away unless the enum type
 * itself does.
 *
 * The motivation for treating enum values as safe if their type OID is
 * in the first hash is to allow CREATE TYPE AS ENUM; ALTER TYPE ADD VALUE;
 * followed by a use of the value in the same transaction.  This pattern
 * is really just as safe as creating the value during CREATE TYPE.
 * We need to support this because pg_dump in binary upgrade mode produces
 * commands like that.  But currently we only support it when the commands
 * are at the outermost transaction level, which is as much as we need for
 * pg_dump.  We could track subtransaction nesting of the commands to
 * analyze things more precisely, but for now we don't bother.
 */
static mut uncommitted_enum_types: *mut HTAB = null_mut();
static mut uncommitted_enum_values: *mut HTAB = null_mut();

/* &list->members[i]->tuple, through the flexible array member */
#[inline(always)]
unsafe fn catlist_member_tuple(list: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**(&raw mut (*list).members)
        .cast::<*mut CatCTup>()
        .offset(i as isize))
    .tuple
}

/*
 * EnumValuesCreate
 *		Create an entry in pg_enum for each of the supplied enum values.
 *
 * vals is a list of String values.
 *
 * We assume that this is called only by CREATE TYPE AS ENUM, and that it
 * will be called even if the vals list is empty.  So we can enter the
 * enum type's OID into uncommitted_enum_types here, rather than needing
 * another entry point to do it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EnumValuesCreate(enumTypeOid: Oid, vals: *mut List) {
    pg_func!(EnumValuesCreate);
    let pg_enum: Relation;
    let oids: *mut Oid;
    let mut elemno: c_int;
    let num_elems: c_int;
    let mut lc: *mut ListCell;
    let mut slotCount: c_int = 0;
    let nslots: c_int;
    let indstate: CatalogIndexState;
    let slot: *mut *mut TupleTableSlot;

    /*
     * Remember the type OID as being made in the current transaction, but not
     * if we're in a subtransaction.  (We could remember the OID anyway, in
     * case a subsequent ALTER ADD VALUE occurs at outer level.  But that
     * usage pattern seems unlikely enough that we'd probably just be wasting
     * hashtable maintenance effort.)
     */
    if GetCurrentTransactionNestLevel() == 1 {
        if uncommitted_enum_types.is_null() {
            init_uncommitted_enum_types();
        }
        let _ = hash_search(
            uncommitted_enum_types,
            (&raw const enumTypeOid).cast::<c_void>(),
            HASH_ENTER,
            null_mut(),
        );
    }

    num_elems = list_length(vals);

    pg_enum = table_open(EnumRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Allocate OIDs for the enum's members.
     *
     * While this method does not absolutely guarantee that we generate no
     * duplicate OIDs (since we haven't entered each oid into the table before
     * allocating the next), trouble could only occur if the OID counter wraps
     * all the way around before we finish. Which seems unlikely.
     */
    oids = palloc_array::<Oid>(num_elems as Size);

    elemno = 0;
    while elemno < num_elems {
        /*
         * We assign even-numbered OIDs to all the new enum labels.  This
         * tells the comparison functions the OIDs are in the correct sort
         * order and can be compared directly.
         */
        let mut new_oid: Oid;

        loop {
            new_oid = GetNewOidWithIndex(
                pg_enum,
                EnumOidIndexId as Oid,
                Anum_pg_enum_oid as AttrNumber,
            );
            if (new_oid & 1) == 0 {
                break;
            }
        }
        *oids.offset(elemno as isize) = new_oid;
        elemno += 1;
    }

    /* sort them, just in case OID counter wrapped from high to low */
    qsort(oids, num_elems as usize, size_of::<Oid>(), oid_cmp);

    /* and make the entries */
    indstate = CatalogOpenIndexes(pg_enum);

    /* allocate the slots to use and initialize them */
    nslots = Min(
        num_elems as Size,
        MAX_CATALOG_MULTI_INSERT_BYTES as Size / size_of::<FormData_pg_enum>(),
    ) as c_int;
    slot = palloc_array::<*mut TupleTableSlot>(nslots as Size);
    {
        let mut i: c_int = 0;
        while i < nslots {
            *slot.offset(i as isize) =
                MakeSingleTupleTableSlot(RelationGetDescr(pg_enum), &raw const TTSOpsHeapTuple);
            i += 1;
        }
    }

    elemno = 0;
    foreach!(lc, vals, {
        let lab: *mut c_char = strVal(*lfirst(lc));
        let enumlabel: Name = palloc0(NAMEDATALEN as Size) as Name;
        let mut lc2: *mut ListCell;

        /*
         * labels are stored in a name field, for easier syscache lookup, so
         * check the length to make sure it's within range.
         */
        if strlen(lab) > (NAMEDATALEN - 1) as usize {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_NAME),
                errmsg!("invalid enum label \"%s\"", lab),
                errdetail!("Labels must be %d bytes or less.", NAMEDATALEN - 1)
            );
        }

        /*
         * Check for duplicate labels. The unique index on pg_enum would catch
         * that anyway, but we prefer a friendlier error message.
         */
        foreach!(lc2, vals, {
            /* Only need to compare lc to earlier entries */
            if lc2 == lc {
                break;
            }

            if strcmp(lab, strVal(*lfirst(lc2))) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_OBJECT),
                    errmsg!("enum label \"%s\" used more than once", lab)
                );
            }
        });

        /* OK, construct a tuple for this label */
        let s: *mut TupleTableSlot = *slot.offset(slotCount as isize);
        ExecClearTuple(s);

        memset(
            (*s).tts_isnull as *mut c_void,
            false as c_int,
            ((*(*s).tts_tupleDescriptor).natts as Size).wrapping_mul(size_of::<bool>()),
        );

        *(*s).tts_values.offset((Anum_pg_enum_oid - 1) as isize) =
            ObjectIdGetDatum(*oids.offset(elemno as isize));
        *(*s)
            .tts_values
            .offset((Anum_pg_enum_enumtypid - 1) as isize) = ObjectIdGetDatum(enumTypeOid);
        *(*s)
            .tts_values
            .offset((Anum_pg_enum_enumsortorder - 1) as isize) =
            Float4GetDatum((elemno + 1) as float4);

        namestrcpy(enumlabel, lab);
        *(*s)
            .tts_values
            .offset((Anum_pg_enum_enumlabel - 1) as isize) = NameGetDatum(enumlabel);

        ExecStoreVirtualTuple(s);
        slotCount += 1;

        /* if slots are full, insert a batch of tuples */
        if slotCount == nslots {
            CatalogTuplesMultiInsertWithInfo(pg_enum, slot, slotCount, indstate);
            slotCount = 0;
        }

        elemno += 1;
    });

    /* Insert any tuples left in the buffer */
    if slotCount > 0 {
        CatalogTuplesMultiInsertWithInfo(pg_enum, slot, slotCount, indstate);
    }

    /* clean up */
    pfree(oids as *mut c_void);
    {
        let mut i: c_int = 0;
        while i < nslots {
            ExecDropSingleTupleTableSlot(*slot.offset(i as isize));
            i += 1;
        }
    }
    CatalogCloseIndexes(indstate);
    table_close(pg_enum, RowExclusiveLock as LOCKMODE);
}

/*
 * EnumValuesDelete
 *		Remove all the pg_enum entries for the specified enum type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EnumValuesDelete(enumTypeOid: Oid) {
    let pg_enum: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    pg_enum = table_open(EnumRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_enum_enumtypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(enumTypeOid),
    );

    scan = systable_beginscan(
        pg_enum,
        EnumTypIdLabelIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        CatalogTupleDelete(pg_enum, &raw mut (*tup).t_self);
    }

    systable_endscan(scan);

    table_close(pg_enum, RowExclusiveLock as LOCKMODE);
}

/*
 * Initialize the uncommitted enum types table for this transaction.
 */
unsafe fn init_uncommitted_enum_types() {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    (*hash_ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<Oid>();
    (*hash_ctl.as_mut_ptr()).hcxt = TopTransactionContext;
    uncommitted_enum_types = hash_create(
        c"Uncommitted enum types".as_ptr(),
        32,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );
}

/*
 * Initialize the uncommitted enum values table for this transaction.
 */
unsafe fn init_uncommitted_enum_values() {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    (*hash_ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<Oid>();
    (*hash_ctl.as_mut_ptr()).hcxt = TopTransactionContext;
    uncommitted_enum_values = hash_create(
        c"Uncommitted enum values".as_ptr(),
        32,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );
}

/*
 * AddEnumLabel
 *		Add a new label to the enum set. By default it goes at
 *		the end, but the user can choose to place it before or
 *		after any existing set member.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddEnumLabel(
    enumTypeOid: Oid,
    newVal: *const c_char,
    neighbor: *const c_char,
    newValIsAfter: bool,
    skipIfExists: bool,
) {
    pg_func!(AddEnumLabel);
    let pg_enum: Relation;
    let mut newOid: Oid;
    /* uninitialized in the C; every element is assigned below */
    let mut values: [Datum; Natts_pg_enum as usize] = [0; Natts_pg_enum as usize];
    /* uninitialized in the C; the memset below sets it */
    let mut nulls: [bool; Natts_pg_enum as usize] = [false; Natts_pg_enum as usize];
    let mut enumlabel = MaybeUninit::<NameData>::uninit();
    let mut enum_tup: HeapTuple;
    let newelemorder: float4;
    let mut existing: *mut HeapTuple;
    let mut list: *mut CatCList;
    let mut nelems: c_int;
    let mut i: c_int;

    /* check length of new label is ok */
    if strlen(newVal) > (NAMEDATALEN - 1) as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid enum label \"%s\"", newVal),
            errdetail!("Labels must be %d bytes or less.", NAMEDATALEN - 1)
        );
    }

    /*
     * Acquire a lock on the enum type, which we won't release until commit.
     * This ensures that two backends aren't concurrently modifying the same
     * enum type.  Without that, we couldn't be sure to get a consistent view
     * of the enum members via the syscache.  Note that this does not block
     * other backends from inspecting the type; see comments for
     * RenumberEnumType.
     */
    LockDatabaseObject(
        TypeRelationId as Oid,
        enumTypeOid,
        0,
        ExclusiveLock as LOCKMODE,
    );

    /*
     * Check if label is already in use.  The unique index on pg_enum would
     * catch this anyway, but we prefer a friendlier error message, and
     * besides we need a check to support IF NOT EXISTS.
     */
    enum_tup = SearchSysCache2(
        ENUMTYPOIDNAME,
        ObjectIdGetDatum(enumTypeOid),
        CStringGetDatum(newVal),
    );
    if HeapTupleIsValid(enum_tup) {
        ReleaseSysCache(enum_tup);
        if skipIfExists {
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("enum label \"%s\" already exists, skipping", newVal)
            );
            return;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("enum label \"%s\" already exists", newVal)
            );
        }
    }

    pg_enum = table_open(EnumRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* If we have to renumber the existing members, we restart from here */
    'restart: loop {
        /* Get the list of existing members of the enum */
        list = SearchSysCacheList1(ENUMTYPOIDNAME, ObjectIdGetDatum(enumTypeOid));
        nelems = (*list).n_members;

        /* Sort the existing members by enumsortorder */
        existing = palloc_array::<HeapTuple>(nelems as Size);
        i = 0;
        while i < nelems {
            *existing.offset(i as isize) = catlist_member_tuple(list, i);
            i += 1;
        }

        qsort(
            existing,
            nelems as usize,
            size_of::<HeapTuple>(),
            sort_order_cmp,
        );

        if neighbor.is_null() {
            /*
             * Put the new label at the end of the list. No change to existing
             * tuples is required.
             */
            if nelems > 0 {
                let en: Form_pg_enum =
                    GETSTRUCT(*existing.offset((nelems - 1) as isize)) as Form_pg_enum;

                newelemorder = (*en).enumsortorder + 1 as float4;
            } else {
                newelemorder = 1 as float4;
            }
        } else {
            /* BEFORE or AFTER was specified */
            let mut nbr_index: c_int;
            let other_nbr_index: c_int;
            let nbr_en: Form_pg_enum;
            let other_nbr_en: Form_pg_enum;

            /* Locate the neighbor element */
            nbr_index = 0;
            while nbr_index < nelems {
                let en: Form_pg_enum =
                    GETSTRUCT(*existing.offset(nbr_index as isize)) as Form_pg_enum;

                if strcmp(NameStr(&raw const (*en).enumlabel), neighbor) == 0 {
                    break;
                }
                nbr_index += 1;
            }
            if nbr_index >= nelems {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("\"%s\" is not an existing enum label", neighbor)
                );
            }
            nbr_en = GETSTRUCT(*existing.offset(nbr_index as isize)) as Form_pg_enum;

            /*
             * Attempt to assign an appropriate enumsortorder value: one less than
             * the smallest member, one more than the largest member, or halfway
             * between two existing members.
             *
             * In the "halfway" case, because of the finite precision of float4,
             * we might compute a value that's actually equal to one or the other
             * of its neighbors.  In that case we renumber the existing members
             * and try again.
             */
            if newValIsAfter {
                other_nbr_index = nbr_index + 1;
            } else {
                other_nbr_index = nbr_index - 1;
            }

            if other_nbr_index < 0 {
                newelemorder = (*nbr_en).enumsortorder - 1 as float4;
            } else if other_nbr_index >= nelems {
                newelemorder = (*nbr_en).enumsortorder + 1 as float4;
            } else {
                /*
                 * The midpoint value computed here has to be rounded to float4
                 * precision, else our equality comparisons against the adjacent
                 * values are meaningless.  The most portable way of forcing that
                 * to happen with non-C-standard-compliant compilers is to store
                 * it into a volatile variable.
                 */
                let mut midpoint: float4 = 0.0;

                other_nbr_en =
                    GETSTRUCT(*existing.offset(other_nbr_index as isize)) as Form_pg_enum;
                write_volatile(
                    &raw mut midpoint,
                    ((*nbr_en).enumsortorder + (*other_nbr_en).enumsortorder) / 2 as float4,
                );

                if read_volatile(&raw const midpoint) == (*nbr_en).enumsortorder
                    || read_volatile(&raw const midpoint) == (*other_nbr_en).enumsortorder
                {
                    RenumberEnumType(pg_enum, existing, nelems);
                    /* Clean up and start over */
                    pfree(existing as *mut c_void);
                    ReleaseCatCacheList(list);
                    continue 'restart;
                }

                newelemorder = read_volatile(&raw const midpoint);
            }
        }
        break;
    }

    /* Get a new OID for the new label */
    if IsBinaryUpgrade {
        if !OidIsValid(binary_upgrade_next_pg_enum_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_enum OID value not set when in binary upgrade mode")
            );
        }

        /*
         * Use binary-upgrade override for pg_enum.oid, if supplied. During
         * binary upgrade, all pg_enum.oid's are set this way so they are
         * guaranteed to be consistent.
         */
        if !neighbor.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("ALTER TYPE ADD BEFORE/AFTER is incompatible with binary upgrade")
            );
        }

        newOid = binary_upgrade_next_pg_enum_oid;
        binary_upgrade_next_pg_enum_oid = InvalidOid;
    } else {
        /*
         * Normal case: we need to allocate a new Oid for the value.
         *
         * We want to give the new element an even-numbered Oid if it's safe,
         * which is to say it compares correctly to all pre-existing even
         * numbered Oids in the enum.  Otherwise, we must give it an odd Oid.
         */
        loop {
            let mut sorts_ok: bool;

            /* Get a new OID (different from all existing pg_enum tuples) */
            newOid = GetNewOidWithIndex(
                pg_enum,
                EnumOidIndexId as Oid,
                Anum_pg_enum_oid as AttrNumber,
            );

            /*
             * Detect whether it sorts correctly relative to existing
             * even-numbered labels of the enum.  We can ignore existing
             * labels with odd Oids, since a comparison involving one of those
             * will not take the fast path anyway.
             */
            sorts_ok = true;
            i = 0;
            while i < nelems {
                let exists_tup: HeapTuple = *existing.offset(i as isize);
                let exists_en: Form_pg_enum = GETSTRUCT(exists_tup) as Form_pg_enum;
                let exists_oid: Oid = (*exists_en).oid;

                if (exists_oid & 1) != 0 {
                    i += 1;
                    continue; /* ignore odd Oids */
                }

                if (*exists_en).enumsortorder < newelemorder {
                    /* should sort before */
                    if exists_oid >= newOid {
                        sorts_ok = false;
                        break;
                    }
                } else {
                    /* should sort after */
                    if exists_oid <= newOid {
                        sorts_ok = false;
                        break;
                    }
                }
                i += 1;
            }

            if sorts_ok {
                /* If it's even and sorts OK, we're done. */
                if (newOid & 1) == 0 {
                    break;
                }

                /*
                 * If it's odd, and sorts OK, loop back to get another OID and
                 * try again.  Probably, the next available even OID will sort
                 * correctly too, so it's worth trying.
                 */
            } else {
                /*
                 * If it's odd, and does not sort correctly, we're done.
                 * (Probably, the next available even OID would sort
                 * incorrectly too, so no point in trying again.)
                 */
                if (newOid & 1) != 0 {
                    break;
                }

                /*
                 * If it's even, and does not sort correctly, loop back to get
                 * another OID and try again.  (We *must* reject this case.)
                 */
            }
        }
    }

    /* Done with info about existing members */
    pfree(existing as *mut c_void);
    ReleaseCatCacheList(list);

    /* Create the new pg_enum entry */
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );
    values[(Anum_pg_enum_oid - 1) as usize] = ObjectIdGetDatum(newOid);
    values[(Anum_pg_enum_enumtypid - 1) as usize] = ObjectIdGetDatum(enumTypeOid);
    values[(Anum_pg_enum_enumsortorder - 1) as usize] = Float4GetDatum(newelemorder);
    namestrcpy(enumlabel.as_mut_ptr(), newVal);
    values[(Anum_pg_enum_enumlabel - 1) as usize] = NameGetDatum(enumlabel.as_ptr());
    enum_tup = heap_form_tuple(RelationGetDescr(pg_enum), values.as_ptr(), nulls.as_ptr());
    CatalogTupleInsert(pg_enum, enum_tup);
    heap_freetuple(enum_tup);

    table_close(pg_enum, RowExclusiveLock as LOCKMODE);

    /*
     * If the enum type itself is uncommitted, we need not enter the new enum
     * value into uncommitted_enum_values, because the type won't survive if
     * the value doesn't.  (This is basically the same reasoning as for values
     * made directly by CREATE TYPE AS ENUM.)  However, apply this rule only
     * when we are not inside a subtransaction; if we're more deeply nested
     * than the CREATE TYPE then the conclusion doesn't hold.  We could expend
     * more effort to track the subtransaction level of CREATE TYPE, but for
     * now we're only concerned about making the world safe for pg_dump in
     * binary upgrade mode, and that won't use subtransactions.
     */
    if GetCurrentTransactionNestLevel() == 1 && EnumTypeUncommitted(enumTypeOid) {
        return;
    }

    /* Set up the uncommitted values table if not already done in this tx */
    if uncommitted_enum_values.is_null() {
        init_uncommitted_enum_values();
    }

    /* Add the new value to the table */
    let _ = hash_search(
        uncommitted_enum_values,
        (&raw const newOid).cast::<c_void>(),
        HASH_ENTER,
        null_mut(),
    );
}

/*
 * RenameEnumLabel
 *		Rename a label in an enum set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameEnumLabel(
    enumTypeOid: Oid,
    oldVal: *const c_char,
    newVal: *const c_char,
) {
    pg_func!(RenameEnumLabel);
    let pg_enum: Relation;
    let mut enum_tup: HeapTuple;
    let mut en: Form_pg_enum;
    let list: *mut CatCList;
    let nelems: c_int;
    let mut old_tup: HeapTuple;
    let mut found_new: bool;
    let mut i: c_int;

    /* check length of new label is ok */
    if strlen(newVal) > (NAMEDATALEN - 1) as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid enum label \"%s\"", newVal),
            errdetail!("Labels must be %d bytes or less.", NAMEDATALEN - 1)
        );
    }

    /*
     * Acquire a lock on the enum type, which we won't release until commit.
     * This ensures that two backends aren't concurrently modifying the same
     * enum type.  Since we are not changing the type's sort order, this is
     * probably not really necessary, but there seems no reason not to take
     * the lock to be sure.
     */
    LockDatabaseObject(
        TypeRelationId as Oid,
        enumTypeOid,
        0,
        ExclusiveLock as LOCKMODE,
    );

    pg_enum = table_open(EnumRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /* Get the list of existing members of the enum */
    list = SearchSysCacheList1(ENUMTYPOIDNAME, ObjectIdGetDatum(enumTypeOid));
    nelems = (*list).n_members;

    /*
     * Locate the element to rename and check if the new label is already in
     * use.  (The unique index on pg_enum would catch that anyway, but we
     * prefer a friendlier error message.)
     */
    old_tup = null_mut();
    found_new = false;
    i = 0;
    while i < nelems {
        enum_tup = catlist_member_tuple(list, i);
        en = GETSTRUCT(enum_tup) as Form_pg_enum;
        if strcmp(NameStr(&raw const (*en).enumlabel), oldVal) == 0 {
            old_tup = enum_tup;
        }
        if strcmp(NameStr(&raw const (*en).enumlabel), newVal) == 0 {
            found_new = true;
        }
        i += 1;
    }
    if old_tup.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("\"%s\" is not an existing enum label", oldVal)
        );
    }
    if found_new {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("enum label \"%s\" already exists", newVal)
        );
    }

    /* OK, make a writable copy of old tuple */
    enum_tup = heap_copytuple(old_tup);
    en = GETSTRUCT(enum_tup) as Form_pg_enum;

    ReleaseCatCacheList(list);

    /* Update the pg_enum entry */
    namestrcpy(&raw mut (*en).enumlabel, newVal);
    CatalogTupleUpdate(pg_enum, &raw mut (*enum_tup).t_self, enum_tup);
    heap_freetuple(enum_tup);

    table_close(pg_enum, RowExclusiveLock as LOCKMODE);
}

/*
 * Test if the given type OID is in the table of uncommitted enum types.
 */
unsafe fn EnumTypeUncommitted(typ_id: Oid) -> bool {
    let mut found: bool = false;

    /* If we've made no uncommitted types table, it's not in the table */
    if uncommitted_enum_types.is_null() {
        return false;
    }

    /* Else, is it in the table? */
    let _ = hash_search(
        uncommitted_enum_types,
        (&raw const typ_id).cast::<c_void>(),
        HASH_FIND,
        &raw mut found,
    );
    found
}

/*
 * Test if the given enum value is in the table of uncommitted enum values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EnumUncommitted(enum_id: Oid) -> bool {
    let mut found: bool = false;

    /* If we've made no uncommitted values table, it's not in the table */
    if uncommitted_enum_values.is_null() {
        return false;
    }

    /* Else, is it in the table? */
    let _ = hash_search(
        uncommitted_enum_values,
        (&raw const enum_id).cast::<c_void>(),
        HASH_FIND,
        &raw mut found,
    );
    found
}

/*
 * Clean up enum stuff after end of top-level transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Enum() {
    /*
     * Reset the uncommitted tables, as all our tuples are now committed. The
     * memory will go away automatically when TopTransactionContext is freed;
     * it's sufficient to clear our pointers.
     */
    uncommitted_enum_types = null_mut();
    uncommitted_enum_values = null_mut();
}

/*
 * RenumberEnumType
 *		Renumber existing enum elements to have sort positions 1..n.
 *
 * We avoid doing this unless absolutely necessary; in most installations
 * it will never happen.  The reason is that updating existing pg_enum
 * entries creates hazards for other backends that are concurrently reading
 * pg_enum.  Although system catalog scans now use MVCC semantics, the
 * syscache machinery might read different pg_enum entries under different
 * snapshots, so some other backend might get confused about the proper
 * ordering if a concurrent renumbering occurs.
 *
 * We therefore make the following choices:
 *
 * 1. Any code that is interested in the enumsortorder values MUST read
 * all the relevant pg_enum entries with a single MVCC snapshot, or else
 * acquire lock on the enum type to prevent concurrent execution of
 * AddEnumLabel().
 *
 * 2. Code that is not examining enumsortorder can use a syscache
 * (for example, enum_in and enum_out do so).
 */
unsafe fn RenumberEnumType(pg_enum: Relation, existing: *mut HeapTuple, nelems: c_int) {
    let mut i: c_int;

    /*
     * We should only need to increase existing elements' enumsortorders,
     * never decrease them.  Therefore, work from the end backwards, to avoid
     * unwanted uniqueness violations.
     */
    i = nelems - 1;
    while i >= 0 {
        let newtup: HeapTuple;
        let en: Form_pg_enum;
        let newsortorder: float4;

        newtup = heap_copytuple(*existing.offset(i as isize));
        en = GETSTRUCT(newtup) as Form_pg_enum;

        newsortorder = (i + 1) as float4;
        if (*en).enumsortorder != newsortorder {
            (*en).enumsortorder = newsortorder;

            CatalogTupleUpdate(pg_enum, &raw mut (*newtup).t_self, newtup);
        }

        heap_freetuple(newtup);
        i -= 1;
    }

    /* Make the updates visible */
    CommandCounterIncrement();
}

/* qsort comparison function for tuples by sort order */
unsafe extern "C" fn sort_order_cmp(p1: *const c_void, p2: *const c_void) -> c_int {
    let v1: HeapTuple = *(p1 as *const HeapTuple);
    let v2: HeapTuple = *(p2 as *const HeapTuple);
    let en1: Form_pg_enum = GETSTRUCT(v1) as Form_pg_enum;
    let en2: Form_pg_enum = GETSTRUCT(v2) as Form_pg_enum;

    if (*en1).enumsortorder < (*en2).enumsortorder {
        -1
    } else if (*en1).enumsortorder > (*en2).enumsortorder {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateUncommittedEnumsSpace() -> Size {
    let mut entries: usize = 0;

    if !uncommitted_enum_types.is_null() {
        entries = entries.wrapping_add(hash_get_num_entries(uncommitted_enum_types) as usize);
    }
    if !uncommitted_enum_values.is_null() {
        entries = entries.wrapping_add(hash_get_num_entries(uncommitted_enum_values) as usize);
    }

    /* Add two for the terminators. */
    size_of::<Oid>().wrapping_mul(entries.wrapping_add(2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializeUncommittedEnums(space: *mut c_void, size: Size) {
    let mut serialized: *mut Oid = space as *mut Oid;

    /*
     * Make sure the hash tables haven't changed in size since the caller
     * reserved the space.
     */
    Assert!(size == EstimateUncommittedEnumsSpace());

    /* Write out all the OIDs from the types hash table, if there is one. */
    if !uncommitted_enum_types.is_null() {
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
        let mut value: *mut Oid;

        hash_seq_init(status.as_mut_ptr(), uncommitted_enum_types);
        loop {
            value = hash_seq_search(status.as_mut_ptr()) as *mut Oid;
            if value.is_null() {
                break;
            }
            *serialized = *value;
            serialized = serialized.add(1);
        }
    }

    /* Write out the terminator. */
    *serialized = InvalidOid;
    serialized = serialized.add(1);

    /* Write out all the OIDs from the values hash table, if there is one. */
    if !uncommitted_enum_values.is_null() {
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
        let mut value: *mut Oid;

        hash_seq_init(status.as_mut_ptr(), uncommitted_enum_values);
        loop {
            value = hash_seq_search(status.as_mut_ptr()) as *mut Oid;
            if value.is_null() {
                break;
            }
            *serialized = *value;
            serialized = serialized.add(1);
        }
    }

    /* Write out the terminator. */
    *serialized = InvalidOid;
    serialized = serialized.add(1);

    /*
     * Make sure the amount of space we actually used matches what was
     * estimated.
     */
    Assert!(serialized as *mut c_char == (space as *mut c_char).wrapping_add(size));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreUncommittedEnums(space: *mut c_void) {
    let mut serialized: *mut Oid = space as *mut Oid;

    Assert!(uncommitted_enum_types.is_null());
    Assert!(uncommitted_enum_values.is_null());

    /*
     * If either list is empty then don't even bother to create that hash
     * table.  This is the common case, since most transactions don't create
     * or alter enums.
     */
    if OidIsValid(*serialized) {
        /* Read all the types into a new hash table. */
        init_uncommitted_enum_types();
        loop {
            let _ = hash_search(
                uncommitted_enum_types,
                serialized as *const c_void,
                HASH_ENTER,
                null_mut(),
            );
            serialized = serialized.add(1);
            if !OidIsValid(*serialized) {
                break;
            }
        }
    }
    serialized = serialized.add(1);
    if OidIsValid(*serialized) {
        /* Read all the values into a new hash table. */
        init_uncommitted_enum_values();
        loop {
            let _ = hash_search(
                uncommitted_enum_values,
                serialized as *const c_void,
                HASH_ENTER,
                null_mut(),
            );
            serialized = serialized.add(1);
            if !OidIsValid(*serialized) {
                break;
            }
        }
    }
}
