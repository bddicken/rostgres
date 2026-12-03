/*-------------------------------------------------------------------------
 *
 * amvalidate.rs
 *	  Support routines for index access methods' amvalidate and
 *	  amadjustmembers functions.
 *
 * Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/index/amvalidate.rs
 *
 * Ported from amvalidate.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{VaList, c_char, c_int, c_void};
use core::mem::ManuallyDrop;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(identify_opfamily_groups(_, _));
pg_check_decl!(check_amproc_signature(_, _, _, _, _, ...));
pg_check_decl!(check_amoptsproc_signature(_));
pg_check_decl!(check_amop_signature(_, _, _, _));
pg_check_decl!(opclass_for_family_datatype(_, _, _));
pg_check_decl!(opfamily_can_sort_type(_, _));

/* &catlist->members[i]->tuple, through the flexible array member */
#[inline(always)]
unsafe fn catlist_member_tuple(catlist: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**(&raw mut (*catlist).members)
        .cast::<*mut CatCTup>()
        .offset(i as isize))
    .tuple
}

/*
 * identify_opfamily_groups() returns a List of OpFamilyOpFuncGroup structs,
 * one for each combination of lefttype/righttype present in the family's
 * operator and support function lists.  If amopstrategy K is present for
 * this datatype combination, we set bit 1 << K in operatorset, and similarly
 * for the support functions.  With uint64 fields we can handle operator and
 * function numbers up to 63, which is plenty for the foreseeable future.
 *
 * The given CatCLists are expected to represent a single opfamily fetched
 * from the AMOPSTRATEGY and AMPROCNUM caches, so that they will be in
 * order by those caches' second and third cache keys, namely the datatypes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn identify_opfamily_groups(
    oprlist: *mut CatCList,
    proclist: *mut CatCList,
) -> *mut List {
    pg_func!(identify_opfamily_groups);
    let mut result: *mut List = NIL;
    let mut thisgroup: *mut OpFamilyOpFuncGroup;
    let mut oprform: Form_pg_amop;
    let mut procform: Form_pg_amproc;
    let mut io: c_int;
    let mut ip: c_int;

    /* We need the lists to be ordered; should be true in normal operation */
    if !(*oprlist).ordered || !(*proclist).ordered {
        elog!(
            ERROR,
            "cannot validate operator family without ordered data"
        );
    }

    /*
     * Advance through the lists concurrently.  Thanks to the ordering, we
     * should see all operators and functions of a given datatype pair
     * consecutively.
     */
    thisgroup = null_mut();
    ip = 0;
    io = ip;
    if io < (*oprlist).n_members {
        oprform = GETSTRUCT(catlist_member_tuple(oprlist, io)) as Form_pg_amop;
        io += 1;
    } else {
        oprform = null_mut();
    }
    if ip < (*proclist).n_members {
        procform = GETSTRUCT(catlist_member_tuple(proclist, ip)) as Form_pg_amproc;
        ip += 1;
    } else {
        procform = null_mut();
    }

    while !oprform.is_null() || !procform.is_null() {
        if !oprform.is_null()
            && !thisgroup.is_null()
            && (*oprform).amoplefttype == (*thisgroup).lefttype
            && (*oprform).amoprighttype == (*thisgroup).righttype
        {
            /* Operator belongs to current group; include it and advance */

            /* Ignore strategy numbers outside supported range */
            if (*oprform).amopstrategy as c_int > 0 && ((*oprform).amopstrategy as c_int) < 64 {
                (*thisgroup).operatorset |= (1 as uint64) << (*oprform).amopstrategy;
            }

            if io < (*oprlist).n_members {
                oprform = GETSTRUCT(catlist_member_tuple(oprlist, io)) as Form_pg_amop;
                io += 1;
            } else {
                oprform = null_mut();
            }
            continue;
        }

        if !procform.is_null()
            && !thisgroup.is_null()
            && (*procform).amproclefttype == (*thisgroup).lefttype
            && (*procform).amprocrighttype == (*thisgroup).righttype
        {
            /* Procedure belongs to current group; include it and advance */

            /* Ignore function numbers outside supported range */
            if (*procform).amprocnum as c_int > 0 && ((*procform).amprocnum as c_int) < 64 {
                (*thisgroup).functionset |= (1 as uint64) << (*procform).amprocnum;
            }

            if ip < (*proclist).n_members {
                procform = GETSTRUCT(catlist_member_tuple(proclist, ip)) as Form_pg_amproc;
                ip += 1;
            } else {
                procform = null_mut();
            }
            continue;
        }

        /* Time for a new group */
        thisgroup = palloc_object::<OpFamilyOpFuncGroup>();
        if !oprform.is_null()
            && (procform.is_null()
                || ((*oprform).amoplefttype < (*procform).amproclefttype
                    || ((*oprform).amoplefttype == (*procform).amproclefttype
                        && (*oprform).amoprighttype < (*procform).amprocrighttype)))
        {
            (*thisgroup).lefttype = (*oprform).amoplefttype;
            (*thisgroup).righttype = (*oprform).amoprighttype;
        } else {
            (*thisgroup).lefttype = (*procform).amproclefttype;
            (*thisgroup).righttype = (*procform).amprocrighttype;
        }
        (*thisgroup).functionset = 0;
        (*thisgroup).operatorset = (*thisgroup).functionset;
        result = lappend(result, thisgroup as *mut c_void);
    }

    result
}

/*
 * Validate the signature (argument and result types) of an opclass support
 * function.  Return true if OK, false if not.
 *
 * The "..." represents maxargs argument-type OIDs.  If "exact" is true, they
 * must match the function arg types exactly, else only binary-coercibly.
 * In any case the function result type must match restype exactly.
 */
/*
 * The C's va_list is the variadic parameter itself (`args`), which Rust
 * starts at entry, where the C's va_start comes after the first lookup; the
 * order is not observable.  A VaList has a destructor (a no-op va_end), and
 * an error longjmps through this frame (from SearchSysCache1's caller below
 * and from IsBinaryCoercible's catalog lookups), so it is moved into a
 * ManuallyDrop at once: the frame then holds nothing with a destructor
 * (RULES.md section 7), and the C's va_end is the explicit drop where the C
 * has it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_amproc_signature(
    funcid: Oid,
    restype: Oid,
    exact: bool,
    minargs: c_int,
    maxargs: c_int,
    args: ...
) -> bool {
    pg_func!(check_amproc_signature);
    let mut ap: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut result: bool = true;
    let tp: HeapTuple;
    let procform: Form_pg_proc;
    let mut i: c_int;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    procform = GETSTRUCT(tp) as Form_pg_proc;

    /* pronargs is an int16, promoted to int against minargs and maxargs */
    if (*procform).prorettype != restype
        || (*procform).proretset
        || ((*procform).pronargs as c_int) < minargs
        || (*procform).pronargs as c_int > maxargs
    {
        result = false;
    }

    /* va_start(ap, maxargs): done at entry, above */
    i = 0;
    while i < maxargs {
        let argtype: Oid = ap.next_arg::<Oid>();

        if i >= (*procform).pronargs as c_int {
            i += 1;
            continue;
        }
        if if exact {
            argtype
                != *(&raw const (*procform).proargtypes.values)
                    .cast::<Oid>()
                    .offset(i as isize)
        } else {
            !IsBinaryCoercible(
                argtype,
                *(&raw const (*procform).proargtypes.values)
                    .cast::<Oid>()
                    .offset(i as isize),
            )
        } {
            result = false;
        }
        i += 1;
    }
    /* va_end(ap) */
    ManuallyDrop::drop(&mut ap);

    ReleaseSysCache(tp);
    result
}

/*
 * Validate the signature of an opclass options support function, that should
 * be 'void(internal)'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_amoptsproc_signature(funcid: Oid) -> bool {
    check_amproc_signature(funcid, VOIDOID as Oid, true, 1, 1, INTERNALOID as Oid)
}

/*
 * Validate the signature (argument and result types) of an opclass operator.
 * Return true if OK, false if not.
 *
 * Currently, we can hard-wire this as accepting only binary operators.  Also,
 * we can insist on exact type matches, since the given lefttype/righttype
 * come from pg_amop and should always match the operator exactly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_amop_signature(
    opno: Oid,
    restype: Oid,
    lefttype: Oid,
    righttype: Oid,
) -> bool {
    pg_func!(check_amop_signature);
    let mut result: bool = true;
    let tp: HeapTuple;
    let opform: Form_pg_operator;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if !HeapTupleIsValid(tp) {
        /* shouldn't happen */
        elog!(ERROR, "cache lookup failed for operator %u", opno);
    }
    opform = GETSTRUCT(tp) as Form_pg_operator;

    if (*opform).oprresult != restype
        || (*opform).oprkind != b'b' as c_char
        || (*opform).oprleft != lefttype
        || (*opform).oprright != righttype
    {
        result = false;
    }

    ReleaseSysCache(tp);
    result
}

/*
 * Get the OID of the opclass belonging to an opfamily and accepting
 * the specified type as input type.  Returns InvalidOid if no such opclass.
 *
 * If there is more than one such opclass, you get a random one of them.
 * Since that shouldn't happen, we don't waste cycles checking.
 *
 * We could look up the AM's OID from the opfamily, but all existing callers
 * know that or can get it without an extra lookup, so we make them pass it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opclass_for_family_datatype(
    amoid: Oid,
    opfamilyoid: Oid,
    datatypeoid: Oid,
) -> Oid {
    let mut result: Oid = InvalidOid;
    let opclist: *mut CatCList;
    let mut i: c_int;

    /*
     * We search through all the AM's opclasses to see if one matches.  This
     * is a bit inefficient but there is no better index available.  It also
     * saves making an explicit check that the opfamily belongs to the AM.
     */
    opclist = SearchSysCacheList1(CLAAMNAMENSP, ObjectIdGetDatum(amoid));

    i = 0;
    while i < (*opclist).n_members {
        let classtup: HeapTuple = catlist_member_tuple(opclist, i);
        let classform: Form_pg_opclass = GETSTRUCT(classtup) as Form_pg_opclass;

        if (*classform).opcfamily == opfamilyoid && (*classform).opcintype == datatypeoid {
            result = (*classform).oid;
            break;
        }
        i += 1;
    }

    ReleaseCatCacheList(opclist);

    result
}

/*
 * Is the datatype a legitimate input type for the btree opfamily?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn opfamily_can_sort_type(opfamilyoid: Oid, datatypeoid: Oid) -> bool {
    OidIsValid(opclass_for_family_datatype(
        BTREE_AM_OID as Oid,
        opfamilyoid,
        datatypeoid,
    ))
}
