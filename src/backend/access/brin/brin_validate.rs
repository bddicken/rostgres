/*-------------------------------------------------------------------------
 *
 * brin_validate.c
 *	  Opclass validator for BRIN.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_validate.rs
 *
 * Ported from brin_validate.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};

use pg_sys::*;

pg_check_decl!(brinvalidate(_));

/* &list->members[i]->tuple */
#[inline(always)]
unsafe fn member_tuple(list: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**((&raw mut (*list).members) as *mut *mut CatCTup).offset(i as isize)).tuple
}

/*
 * Validator for a BRIN opclass.
 *
 * Some of the checks done here cover the whole opfamily, and therefore are
 * redundant when checking each opclass in a family.  But they don't run long
 * enough to be much of a problem, so we accept the duplication rather than
 * complicate the amvalidate API.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brinvalidate(opclassoid: Oid) -> bool {
    pg_func!(brinvalidate);

    let mut result: bool = true;
    let classtup: HeapTuple;
    let classform: Form_pg_opclass;
    let opfamilyoid: Oid;
    let opcintype: Oid;
    let opclassname: *mut c_char;
    let opfamilyname: *mut c_char;
    let proclist: *mut CatCList;
    let oprlist: *mut CatCList;
    let mut allfuncs: uint64 = 0;
    let mut allops: uint64 = 0;
    let grouplist: *mut List;
    let mut opclassgroup: *mut OpFamilyOpFuncGroup;
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /* Fetch opclass information */
    classtup = SearchSysCache1(CLAOID as c_int, ObjectIdGetDatum(opclassoid));
    if !HeapTupleIsValid(classtup) {
        elog!(
            ERROR,
            "cache lookup failed for operator class %u",
            opclassoid as c_uint
        );
    }
    classform = GETSTRUCT(classtup) as Form_pg_opclass;

    opfamilyoid = (*classform).opcfamily;
    opcintype = (*classform).opcintype;
    opclassname = NameStr(&raw mut (*classform).opcname);

    /* Fetch opfamily information */
    opfamilyname = get_opfamily_name(opfamilyoid, false);

    /* Fetch all operators and support functions of the opfamily */
    oprlist = SearchSysCacheList1(AMOPSTRATEGY as c_int, ObjectIdGetDatum(opfamilyoid));
    proclist = SearchSysCacheList1(AMPROCNUM as c_int, ObjectIdGetDatum(opfamilyoid));

    /* Check individual support functions */
    i = 0;
    while i < (*proclist).n_members {
        let proctup: HeapTuple = member_tuple(proclist, i);
        let procform: Form_pg_amproc = GETSTRUCT(proctup) as Form_pg_amproc;
        let ok: bool;

        /* Check procedure numbers and function signatures */
        match (*procform).amprocnum as c_int {
            BRIN_PROCNUM_OPCINFO => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    true,
                    1,
                    1,
                    INTERNALOID as Oid,
                );
            }
            BRIN_PROCNUM_ADDVALUE => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    BOOLOID as Oid,
                    true,
                    4,
                    4,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            BRIN_PROCNUM_CONSISTENT => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    BOOLOID as Oid,
                    true,
                    3,
                    4,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INT4OID as Oid,
                );
            }
            BRIN_PROCNUM_UNION => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    BOOLOID as Oid,
                    true,
                    3,
                    3,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            BRIN_PROCNUM_OPTIONS => {
                ok = check_amoptsproc_signature((*procform).amproc);
            }
            _ => {
                /* Complain if it's not a valid optional proc number */
                if ((*procform).amprocnum as c_int) < BRIN_FIRST_OPTIONAL_PROCNUM
                    || (*procform).amprocnum as c_int > BRIN_LAST_OPTIONAL_PROCNUM
                {
                    /* the int16 is promoted to int for %d */
                    ereport!(
                        INFO,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "operator family \"%s\" of access method %s contains function %s with invalid support number %d",
                            opfamilyname,
                            c"brin".as_ptr(),
                            format_procedure((*procform).amproc),
                            (*procform).amprocnum as c_int
                        )
                    );
                    result = false;
                    i += 1;
                    continue; /* omit bad proc numbers from allfuncs */
                }
                /* Can't check signatures of optional procs, so assume OK */
                ok = true;
            }
        }

        if !ok {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains function %s with wrong signature for support number %d",
                    opfamilyname,
                    c"brin".as_ptr(),
                    format_procedure((*procform).amproc),
                    (*procform).amprocnum as c_int
                )
            );
            result = false;
        }

        /* Track all valid procedure numbers seen in opfamily */
        /* amprocnum is 1 to 5 or 11 to 15 here, so the shift is in range */
        allfuncs |= (1 as uint64) << (*procform).amprocnum;
        i += 1;
    }

    /* Check individual operators */
    i = 0;
    while i < (*oprlist).n_members {
        let oprtup: HeapTuple = member_tuple(oprlist, i);
        let oprform: Form_pg_amop = GETSTRUCT(oprtup) as Form_pg_amop;

        /* Check that only allowed strategy numbers exist */
        if ((*oprform).amopstrategy as c_int) < 1 || (*oprform).amopstrategy as c_int > 63 {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains operator %s with invalid strategy number %d",
                    opfamilyname,
                    c"brin".as_ptr(),
                    format_operator((*oprform).amopopr),
                    (*oprform).amopstrategy as c_int
                )
            );
            result = false;
        } else {
            /*
             * The set of operators supplied varies across BRIN opfamilies.
             * Our plan is to identify all operator strategy numbers used in
             * the opfamily and then complain about datatype combinations that
             * are missing any operator(s).  However, consider only numbers
             * that appear in some non-cross-type case, since cross-type
             * operators may have unique strategies.  (This is not a great
             * heuristic, in particular an erroneous number used in a
             * cross-type operator will not get noticed; but the core BRIN
             * opfamilies are messy enough to make it necessary.)
             */
            if (*oprform).amoplefttype == (*oprform).amoprighttype {
                /* amopstrategy is 1 to 63 here, so the shift is in range */
                allops |= (1 as uint64) << (*oprform).amopstrategy;
            }
        }

        /* brin doesn't support ORDER BY operators */
        if (*oprform).amoppurpose != AMOP_SEARCH as c_char || OidIsValid((*oprform).amopsortfamily)
        {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains invalid ORDER BY specification for operator %s",
                    opfamilyname,
                    c"brin".as_ptr(),
                    format_operator((*oprform).amopopr)
                )
            );
            result = false;
        }

        /* Check operator signature --- same for all brin strategies */
        if !check_amop_signature(
            (*oprform).amopopr,
            BOOLOID as Oid,
            (*oprform).amoplefttype,
            (*oprform).amoprighttype,
        ) {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains operator %s with wrong signature",
                    opfamilyname,
                    c"brin".as_ptr(),
                    format_operator((*oprform).amopopr)
                )
            );
            result = false;
        }
        i += 1;
    }

    /* Now check for inconsistent groups of operators/functions */
    grouplist = identify_opfamily_groups(oprlist, proclist);
    opclassgroup = core::ptr::null_mut();
    foreach!(lc, grouplist, {
        let thisgroup: *mut OpFamilyOpFuncGroup = *lfirst(lc) as *mut OpFamilyOpFuncGroup;

        /* Remember the group exactly matching the test opclass */
        if (*thisgroup).lefttype == opcintype && (*thisgroup).righttype == opcintype {
            opclassgroup = thisgroup;
        }

        /*
         * Some BRIN opfamilies expect cross-type support functions to exist,
         * and some don't.  We don't know exactly which are which, so if we
         * find a cross-type operator for which there are no support functions
         * at all, let it pass.  (Don't expect that all operators exist for
         * such cross-type cases, either.)
         */
        if (*thisgroup).functionset == 0 && (*thisgroup).lefttype != (*thisgroup).righttype {
            continue;
        }

        /*
         * Else complain if there seems to be an incomplete set of either
         * operators or support functions for this datatype pair.
         */
        if (*thisgroup).operatorset != allops {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s is missing operator(s) for types %s and %s",
                    opfamilyname,
                    c"brin".as_ptr(),
                    format_type_be((*thisgroup).lefttype),
                    format_type_be((*thisgroup).righttype)
                )
            );
            result = false;
        }
        if (*thisgroup).functionset != allfuncs {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s is missing support function(s) for types %s and %s",
                    opfamilyname,
                    c"brin".as_ptr(),
                    format_type_be((*thisgroup).lefttype),
                    format_type_be((*thisgroup).righttype)
                )
            );
            result = false;
        }
    });

    /* Check that the originally-named opclass is complete */
    if opclassgroup.is_null() || (*opclassgroup).operatorset != allops {
        ereport!(
            INFO,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "operator class \"%s\" of access method %s is missing operator(s)",
                opclassname,
                c"brin".as_ptr()
            )
        );
        result = false;
    }
    i = 1;
    while i <= BRIN_MANDATORY_NPROCS {
        /* int64 << int, converted to uint64 for the & */
        if !opclassgroup.is_null()
            && ((*opclassgroup).functionset & ((1 as int64) << i) as uint64) != 0
        {
            i += 1;
            continue; /* got it */
        }
        ereport!(
            INFO,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "operator class \"%s\" of access method %s is missing support function %d",
                opclassname,
                c"brin".as_ptr(),
                i
            )
        );
        result = false;
        i += 1;
    }

    ReleaseCatCacheList(proclist);
    ReleaseCatCacheList(oprlist);
    ReleaseSysCache(classtup);

    result
}
