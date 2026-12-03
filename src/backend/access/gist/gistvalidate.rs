/*-------------------------------------------------------------------------
 *
 * gistvalidate.rs
 *	  Opclass validator for GiST.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gistvalidate.rs
 *
 * Ported from gistvalidate.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(gistvalidate(_));
pg_check_decl!(gistadjustmembers(_, _, _, _));

/* &catlist->members[i]->tuple, through the flexible array member */
#[inline(always)]
unsafe fn catlist_member_tuple(catlist: *mut CatCList, i: c_int) -> HeapTuple {
    &raw mut (**(&raw mut (*catlist).members)
        .cast::<*mut CatCTup>()
        .offset(i as isize))
    .tuple
}

/*
 * Validator for a GiST opclass.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistvalidate(opclassoid: Oid) -> bool {
    pg_func!(gistvalidate);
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
        let proctup: HeapTuple = catlist_member_tuple(proclist, i);
        let procform: Form_pg_amproc = GETSTRUCT(proctup) as Form_pg_amproc;
        let ok: bool;

        /*
         * All GiST support functions should be registered with matching
         * left/right types
         */
        if (*procform).amproclefttype != (*procform).amprocrighttype {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains support function %s with different left and right input types",
                    opfamilyname,
                    c"gist".as_ptr(),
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
        /* switch on an int16, promoted to int */
        match (*procform).amprocnum as c_int {
            GIST_CONSISTENT_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    BOOLOID as Oid,
                    false,
                    5,
                    5,
                    INTERNALOID as Oid,
                    opcintype,
                    INT2OID as Oid,
                    OIDOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIST_UNION_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    opckeytype,
                    false,
                    2,
                    2,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIST_COMPRESS_PROC | GIST_DECOMPRESS_PROC | GIST_FETCH_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    true,
                    1,
                    1,
                    INTERNALOID as Oid,
                );
            }
            GIST_PENALTY_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    true,
                    3,
                    3,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIST_PICKSPLIT_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    true,
                    2,
                    2,
                    INTERNALOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIST_EQUAL_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INTERNALOID as Oid,
                    false,
                    3,
                    3,
                    opckeytype,
                    opckeytype,
                    INTERNALOID as Oid,
                );
            }
            GIST_DISTANCE_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    FLOAT8OID as Oid,
                    false,
                    5,
                    5,
                    INTERNALOID as Oid,
                    opcintype,
                    INT2OID as Oid,
                    OIDOID as Oid,
                    INTERNALOID as Oid,
                );
            }
            GIST_OPTIONS_PROC => {
                ok = check_amoptsproc_signature((*procform).amproc);
            }
            GIST_SORTSUPPORT_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    VOIDOID as Oid,
                    true,
                    1,
                    1,
                    INTERNALOID as Oid,
                );
            }
            GIST_TRANSLATE_CMPTYPE_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    INT2OID as Oid,
                    true,
                    1,
                    1,
                    INT4OID as Oid,
                ) && (*procform).amproclefttype == ANYOID as Oid
                    && (*procform).amprocrighttype == ANYOID as Oid;
            }
            _ => {
                ereport!(
                    INFO,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator family \"%s\" of access method %s contains function %s with invalid support number %d",
                        opfamilyname,
                        c"gist".as_ptr(),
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
                    c"gist".as_ptr(),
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
        let oprtup: HeapTuple = catlist_member_tuple(oprlist, i);
        let oprform: Form_pg_amop = GETSTRUCT(oprtup) as Form_pg_amop;
        let op_rettype: Oid;

        /* TODO: Check that only allowed strategy numbers exist */
        if ((*oprform).amopstrategy as c_int) < 1 {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains operator %s with invalid strategy number %d",
                    opfamilyname,
                    c"gist".as_ptr(),
                    format_operator((*oprform).amopopr),
                    (*oprform).amopstrategy as c_int
                )
            );
            result = false;
        }

        /* GiST supports ORDER BY operators */
        if (*oprform).amoppurpose as c_int != AMOP_SEARCH as c_int {
            /* ... but must have matching distance proc */
            if !OidIsValid(get_opfamily_proc(
                opfamilyoid,
                (*oprform).amoplefttype,
                (*oprform).amoplefttype,
                GIST_DISTANCE_PROC as int16,
            )) {
                ereport!(
                    INFO,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator family \"%s\" of access method %s contains unsupported ORDER BY specification for operator %s",
                        opfamilyname,
                        c"gist".as_ptr(),
                        format_operator((*oprform).amopopr)
                    )
                );
                result = false;
            }
            /* ... and operator result must match the claimed btree opfamily */
            op_rettype = get_op_rettype((*oprform).amopopr);
            if !opfamily_can_sort_type((*oprform).amopsortfamily, op_rettype) {
                ereport!(
                    INFO,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator family \"%s\" of access method %s contains incorrect ORDER BY opfamily specification for operator %s",
                        opfamilyname,
                        c"gist".as_ptr(),
                        format_operator((*oprform).amopopr)
                    )
                );
                result = false;
            }
        } else {
            /* Search operators must always return bool */
            op_rettype = BOOLOID as Oid;
        }

        /* Check operator signature */
        if !check_amop_signature(
            (*oprform).amopopr,
            op_rettype,
            (*oprform).amoplefttype,
            (*oprform).amoprighttype,
        ) {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains operator %s with wrong signature",
                    opfamilyname,
                    c"gist".as_ptr(),
                    format_operator((*oprform).amopopr)
                )
            );
            result = false;
        }
        i += 1;
    }

    /* Now check for inconsistent groups of operators/functions */
    grouplist = identify_opfamily_groups(oprlist, proclist);
    opclassgroup = null_mut();
    foreach!(lc, grouplist, {
        let thisgroup: *mut OpFamilyOpFuncGroup = *lfirst(lc) as *mut OpFamilyOpFuncGroup;

        /* Remember the group exactly matching the test opclass */
        if (*thisgroup).lefttype == opcintype && (*thisgroup).righttype == opcintype {
            opclassgroup = thisgroup;
        }

        /*
         * There is not a lot we can do to check the operator sets, since each
         * GiST opclass is more or less a law unto itself, and some contain
         * only operators that are binary-compatible with the opclass datatype
         * (meaning that empty operator sets can be OK).  That case also means
         * that we shouldn't insist on nonempty function sets except for the
         * opclass's own group.
         */
    });

    /* Check that the originally-named opclass is complete */
    /* i runs from 1 to GISTNProcs (12): the shift cannot overflow */
    i = 1;
    while i <= GISTNProcs as c_int {
        if !opclassgroup.is_null() && ((*opclassgroup).functionset & ((1 as uint64) << i)) != 0 {
            i += 1;
            continue; /* got it */
        }
        if i == GIST_DISTANCE_PROC
            || i == GIST_FETCH_PROC
            || i == GIST_COMPRESS_PROC
            || i == GIST_DECOMPRESS_PROC
            || i == GIST_OPTIONS_PROC
            || i == GIST_SORTSUPPORT_PROC
            || i == GIST_TRANSLATE_CMPTYPE_PROC
        {
            i += 1;
            continue; /* optional methods */
        }
        ereport!(
            INFO,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "operator class \"%s\" of access method %s is missing support function %d",
                opclassname,
                c"gist".as_ptr(),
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

/*
 * Prechecking function for adding operators/functions to a GiST opfamily.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* opclassoid, as in the C */
pub unsafe extern "C" fn gistadjustmembers(
    opfamilyoid: Oid,
    opclassoid: Oid,
    operators: *mut List,
    functions: *mut List,
) {
    pg_func!(gistadjustmembers);
    let mut lc: *mut ListCell;

    /*
     * Operator members of a GiST opfamily should never have hard
     * dependencies, since their connection to the opfamily depends only on
     * what the support functions think, and that can be altered.  For
     * consistency, we make all soft dependencies point to the opfamily,
     * though a soft dependency on the opclass would work as well in the
     * CREATE OPERATOR CLASS case.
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
     * opfamily.  (Given that GiST opclasses generally don't share opfamilies,
     * it seems unlikely to be worth working harder.)
     */
    foreach!(lc, functions, {
        let op: *mut OpFamilyMember = *lfirst(lc) as *mut OpFamilyMember;

        match (*op).number {
            GIST_CONSISTENT_PROC | GIST_UNION_PROC | GIST_PENALTY_PROC | GIST_PICKSPLIT_PROC
            | GIST_EQUAL_PROC => {
                /* Required support function */
                (*op).ref_is_hard = true;
            }
            GIST_COMPRESS_PROC
            | GIST_DECOMPRESS_PROC
            | GIST_DISTANCE_PROC
            | GIST_FETCH_PROC
            | GIST_OPTIONS_PROC
            | GIST_SORTSUPPORT_PROC
            | GIST_TRANSLATE_CMPTYPE_PROC => {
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
                        c"gist".as_ptr()
                    )
                );
            }
        }
    });
}
