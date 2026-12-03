/*-------------------------------------------------------------------------
 *
 * ginvalidate.rs
 *	  Opclass validator for GIN.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginvalidate.rs
 *
 * Ported from ginvalidate.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(ginvalidate(_));
pg_check_decl!(ginadjustmembers(_, _, _, _));

/*
 * Validator for a GIN opclass.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginvalidate(opclassoid: Oid) -> bool {
    pg_func!(ginvalidate);
    let mut result: bool = true;
    let classtup: HeapTuple;
    let classform: Form_pg_opclass;
    let opfamilyoid: Oid;
    let opcintype: Oid;
    let mut opckeytype: Oid;
    let opclassname: *mut c_char;
    let opfamilyname: *mut c_char;
    let proclist: *mut CatCList;
    let oprlist: *mut CatCList;
    let grouplist: *mut List;
    let mut opclassgroup: *mut OpFamilyOpFuncGroup;
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /* Fetch opclass information */
    classtup = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclassoid));
    if !HeapTupleIsValid(classtup) {
        elog!(
            ERROR,
            "cache lookup failed for operator class %u",
            opclassoid
        );
    }
    classform = GETSTRUCT(classtup) as Form_pg_opclass;

    opfamilyoid = (*classform).opcfamily;
    opcintype = (*classform).opcintype;
    opckeytype = (*classform).opckeytype;
    if !OidIsValid(opckeytype) {
        opckeytype = opcintype;
    }
    opclassname = NameStr(&raw const (*classform).opcname);

    /* Fetch opfamily information */
    opfamilyname = get_opfamily_name(opfamilyoid, false);

    /* Fetch all operators and support functions of the opfamily */
    oprlist = SearchSysCacheList1(AMOPSTRATEGY, ObjectIdGetDatum(opfamilyoid));
    proclist = SearchSysCacheList1(AMPROCNUM, ObjectIdGetDatum(opfamilyoid));

    /* Check individual support functions */
    i = 0;
    while i < (*proclist).n_members {
        /* &proclist->members[i]->tuple, through the flexible array member */
        let proctup: HeapTuple = &raw mut (**(&raw mut (*proclist).members)
            .cast::<*mut CatCTup>()
            .offset(i as isize))
        .tuple;
        let procform: Form_pg_amproc = GETSTRUCT(proctup) as Form_pg_amproc;
        let ok: bool;

        /*
         * All GIN support functions should be registered with matching
         * left/right types
         */
        if (*procform).amproclefttype != (*procform).amprocrighttype {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains support function %s with different left and right input types",
                    opfamilyname,
                    c"gin".as_ptr(),
                    format_procedure((*procform).amproc)
                )
            );
            result = false;
        }

        /*
         * We can't check signatures except within the specific opclass, since
         * we need to know the associated opckeytype in many cases.
         */
        if (*procform).amproclefttype != opcintype {
            i += 1;
            continue;
        }

        /* Check procedure numbers and function signatures */
        match (*procform).amprocnum as c_int {
            GIN_COMPARE_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INT4OID as Oid,
                    false,
                    2,
                    2,
                    opckeytype,
                    opckeytype,
                );
            }
            GIN_EXTRACTVALUE_PROC => {
                /* Some opclasses omit nullFlags */
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    false,
                    2,
                    3,
                    opcintype,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIN_EXTRACTQUERY_PROC => {
                /* Some opclasses omit nullFlags and searchMode */
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    false,
                    5,
                    7,
                    opcintype,
                    INTERNALOID as Oid,
                    INT2OID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIN_CONSISTENT_PROC => {
                /* Some opclasses omit queryKeys and nullFlags */
                ok = check_amproc_signature(
                    (*procform).amproc,
                    BOOLOID as Oid,
                    false,
                    6,
                    8,
                    INTERNALOID as Oid,
                    INT2OID as Oid,
                    opcintype,
                    INT4OID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIN_COMPARE_PARTIAL_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INT4OID as Oid,
                    false,
                    4,
                    4,
                    opckeytype,
                    opckeytype,
                    INT2OID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIN_TRICONSISTENT_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    CHAROID as Oid,
                    false,
                    7,
                    7,
                    INTERNALOID as Oid,
                    INT2OID as Oid,
                    opcintype,
                    INT4OID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIN_OPTIONS_PROC => {
                ok = check_amoptsproc_signature((*procform).amproc);
            }
            _ => {
                ereport!(
                    INFO,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator family \"%s\" of access method %s contains function %s with invalid support number %d",
                        opfamilyname,
                        c"gin".as_ptr(),
                        format_procedure((*procform).amproc),
                        (*procform).amprocnum as c_int
                    )
                );
                result = false;
                i += 1;
                continue; /* don't want additional message */
            }
        }

        if !ok {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains function %s with wrong signature for support number %d",
                    opfamilyname,
                    c"gin".as_ptr(),
                    format_procedure((*procform).amproc),
                    (*procform).amprocnum as c_int
                )
            );
            result = false;
        }
        i += 1;
    }

    /* Check individual operators */
    i = 0;
    while i < (*oprlist).n_members {
        /* &oprlist->members[i]->tuple, through the flexible array member */
        let oprtup: HeapTuple = &raw mut (**(&raw mut (*oprlist).members)
            .cast::<*mut CatCTup>()
            .offset(i as isize))
        .tuple;
        let oprform: Form_pg_amop = GETSTRUCT(oprtup) as Form_pg_amop;

        /* TODO: Check that only allowed strategy numbers exist */
        if ((*oprform).amopstrategy as c_int) < 1 || (*oprform).amopstrategy as c_int > 63 {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains operator %s with invalid strategy number %d",
                    opfamilyname,
                    c"gin".as_ptr(),
                    format_operator((*oprform).amopopr),
                    (*oprform).amopstrategy as c_int
                )
            );
            result = false;
        }

        /* gin doesn't support ORDER BY operators */
        if (*oprform).amoppurpose as c_int != AMOP_SEARCH as c_int
            || OidIsValid((*oprform).amopsortfamily)
        {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains invalid ORDER BY specification for operator %s",
                    opfamilyname,
                    c"gin".as_ptr(),
                    format_operator((*oprform).amopopr)
                )
            );
            result = false;
        }

        /* Check operator signature --- same for all gin strategies */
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
                    c"gin".as_ptr(),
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
         * There is not a lot we can do to check the operator sets, since each
         * GIN opclass is more or less a law unto itself, and some contain
         * only operators that are binary-compatible with the opclass datatype
         * (meaning that empty operator sets can be OK).  That case also means
         * that we shouldn't insist on nonempty function sets except for the
         * opclass's own group.
         */
    });

    /* Check that the originally-named opclass is complete */
    i = 1;
    while i <= GINNProcs {
        if !opclassgroup.is_null() && ((*opclassgroup).functionset & ((1 as uint64) << i)) != 0 {
            i += 1;
            continue; /* got it */
        }
        if i == GIN_COMPARE_PROC || i == GIN_COMPARE_PARTIAL_PROC || i == GIN_OPTIONS_PROC {
            i += 1;
            continue; /* optional method */
        }
        if i == GIN_CONSISTENT_PROC || i == GIN_TRICONSISTENT_PROC {
            i += 1;
            continue; /* don't need both, see check below loop */
        }
        ereport!(
            INFO,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "operator class \"%s\" of access method %s is missing support function %d",
                opclassname,
                c"gin".as_ptr(),
                i
            )
        );
        result = false;
        i += 1;
    }
    if opclassgroup.is_null()
        || (((*opclassgroup).functionset & ((1 << GIN_CONSISTENT_PROC) as uint64)) == 0
            && ((*opclassgroup).functionset & ((1 << GIN_TRICONSISTENT_PROC) as uint64)) == 0)
    {
        ereport!(
            INFO,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "operator class \"%s\" of access method %s is missing support function %d or %d",
                opclassname,
                c"gin".as_ptr(),
                GIN_CONSISTENT_PROC,
                GIN_TRICONSISTENT_PROC
            )
        );
        result = false;
    }

    ReleaseCatCacheList(proclist);
    ReleaseCatCacheList(oprlist);
    ReleaseSysCache(classtup);

    result
}

/*
 * Prechecking function for adding operators/functions to a GIN opfamily.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginadjustmembers(
    opfamilyoid: Oid,
    _opclassoid: Oid,
    operators: *mut List,
    functions: *mut List,
) {
    pg_func!(ginadjustmembers);
    let mut lc: *mut ListCell;

    /*
     * Operator members of a GIN opfamily should never have hard dependencies,
     * since their connection to the opfamily depends only on what the support
     * functions think, and that can be altered.  For consistency, we make all
     * soft dependencies point to the opfamily, though a soft dependency on
     * the opclass would work as well in the CREATE OPERATOR CLASS case.
     */
    foreach!(lc, operators, {
        let op: *mut OpFamilyMember = *lfirst(lc) as *mut OpFamilyMember;

        (*op).ref_is_hard = false;
        (*op).ref_is_family = true;
        (*op).refobjid = opfamilyoid;
    });

    /*
     * Required support functions should have hard dependencies.  Preferably
     * those are just dependencies on the opclass, but if we're in ALTER
     * OPERATOR FAMILY, we leave the dependency pointing at the whole
     * opfamily.  (Given that GIN opclasses generally don't share opfamilies,
     * it seems unlikely to be worth working harder.)
     */
    foreach!(lc, functions, {
        let op: *mut OpFamilyMember = *lfirst(lc) as *mut OpFamilyMember;

        match (*op).number {
            GIN_EXTRACTVALUE_PROC | GIN_EXTRACTQUERY_PROC => {
                /* Required support function */
                (*op).ref_is_hard = true;
            }
            GIN_COMPARE_PROC
            | GIN_CONSISTENT_PROC
            | GIN_COMPARE_PARTIAL_PROC
            | GIN_TRICONSISTENT_PROC
            | GIN_OPTIONS_PROC => {
                /* Optional, so force it to be a soft family dependency */
                (*op).ref_is_hard = false;
                (*op).ref_is_family = true;
                (*op).refobjid = opfamilyoid;
            }
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "support function number %d is invalid for access method %s",
                        (*op).number,
                        c"gin".as_ptr()
                    )
                );
            }
        }
    });
}
