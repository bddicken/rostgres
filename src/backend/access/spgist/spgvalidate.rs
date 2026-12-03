/*-------------------------------------------------------------------------
 *
 * spgvalidate.rs
 *	  Opclass validator for SP-GiST.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgvalidate.rs
 *
 * Ported from spgvalidate.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{size_of, zeroed};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(spgvalidate(_));
pg_check_decl!(spgadjustmembers(_, _, _, _));

/*
 * Validator for an SP-GiST opclass.
 *
 * Some of the checks done here cover the whole opfamily, and therefore are
 * redundant when checking each opclass in a family.  But they don't run long
 * enough to be much of a problem, so we accept the duplication rather than
 * complicate the amvalidate API.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgvalidate(opclassoid: Oid) -> bool {
    pg_func!(spgvalidate);
    let mut result: bool = true;
    let classtup: HeapTuple;
    let classform: Form_pg_opclass;
    let opfamilyoid: Oid;
    let opcintype: Oid;
    let opckeytype: Oid;
    let opclassname: *mut c_char;
    let opfamilyname: *mut c_char;
    let proclist: *mut CatCList;
    let oprlist: *mut CatCList;
    let grouplist: *mut List;
    let mut opclassgroup: *mut OpFamilyOpFuncGroup;
    let mut i: c_int;
    let mut lc: *mut ListCell;
    let mut configIn: spgConfigIn = zeroed(); /* uninitialized in the C */
    let mut configOut: spgConfigOut = zeroed(); /* uninitialized in the C */
    let mut configOutLefttype: Oid = InvalidOid;
    let mut configOutRighttype: Oid = InvalidOid;
    let mut configOutLeafType: Oid = InvalidOid;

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
    opclassname = NameStr(&raw const (*classform).opcname);

    /* Fetch opfamily information */
    opfamilyname = get_opfamily_name(opfamilyoid, false);

    /* Fetch all operators and support functions of the opfamily */
    oprlist = SearchSysCacheList1(AMOPSTRATEGY, ObjectIdGetDatum(opfamilyoid));
    proclist = SearchSysCacheList1(AMPROCNUM, ObjectIdGetDatum(opfamilyoid));
    grouplist = identify_opfamily_groups(oprlist, proclist);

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
         * All SP-GiST support functions should be registered with matching
         * left/right types
         */
        if (*procform).amproclefttype != (*procform).amprocrighttype {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains support function %s with different left and right input types",
                    opfamilyname,
                    c"spgist".as_ptr(),
                    format_procedure((*procform).amproc)
                )
            );
            result = false;
        }

        /* Check procedure numbers and function signatures */
        match (*procform).amprocnum as c_int {
            SPGIST_CONFIG_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    VOIDOID as Oid,
                    true,
                    2,
                    2,
                    INTERNALOID,
                    INTERNALOID,
                );
                configIn.attType = (*procform).amproclefttype;
                memset(
                    (&raw mut configOut).cast::<c_void>(),
                    0,
                    size_of::<spgConfigOut>(),
                );

                OidFunctionCall2(
                    (*procform).amproc,
                    PointerGetDatum(&raw mut configIn),
                    PointerGetDatum(&raw mut configOut),
                );

                configOutLefttype = (*procform).amproclefttype;
                configOutRighttype = (*procform).amprocrighttype;

                /* Default leaf type is opckeytype or input type */
                if OidIsValid(opckeytype) {
                    configOutLeafType = opckeytype;
                } else {
                    configOutLeafType = (*procform).amproclefttype;
                }

                /* If some other leaf datum type is specified, warn */
                if OidIsValid(configOut.leafType) && configOutLeafType != configOut.leafType {
                    ereport!(
                        INFO,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "SP-GiST leaf data type %s does not match declared type %s",
                            format_type_be(configOut.leafType),
                            format_type_be(configOutLeafType)
                        )
                    );
                    result = false;
                    configOutLeafType = configOut.leafType;
                }

                /*
                 * When leaf and attribute types are the same, compress
                 * function is not required and we set corresponding bit in
                 * functionset for later group consistency check.
                 */
                if configOutLeafType == configIn.attType {
                    foreach!(lc, grouplist, {
                        let group: *mut OpFamilyOpFuncGroup =
                            *lfirst(lc) as *mut OpFamilyOpFuncGroup;

                        if (*group).lefttype == (*procform).amproclefttype
                            && (*group).righttype == (*procform).amprocrighttype
                        {
                            (*group).functionset |= (1 as uint64) << SPGIST_COMPRESS_PROC;
                            break;
                        }
                    });
                }
            }
            SPGIST_CHOOSE_PROC | SPGIST_PICKSPLIT_PROC | SPGIST_INNER_CONSISTENT_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    VOIDOID as Oid,
                    true,
                    2,
                    2,
                    INTERNALOID,
                    INTERNALOID,
                );
            }
            SPGIST_LEAF_CONSISTENT_PROC => {
                ok = check_amproc_signature(
                    (*procform).amproc,
                    BOOLOID as Oid,
                    true,
                    2,
                    2,
                    INTERNALOID,
                    INTERNALOID,
                );
            }
            SPGIST_COMPRESS_PROC => {
                if configOutLefttype != (*procform).amproclefttype
                    || configOutRighttype != (*procform).amprocrighttype
                {
                    ok = false;
                } else {
                    ok = check_amproc_signature(
                        (*procform).amproc,
                        configOutLeafType,
                        true,
                        1,
                        1,
                        (*procform).amproclefttype,
                    );
                }
            }
            SPGIST_OPTIONS_PROC => {
                ok = check_amoptsproc_signature((*procform).amproc);
            }
            _ => {
                ereport!(
                    INFO,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator family \"%s\" of access method %s contains function %s with invalid support number %d",
                        opfamilyname,
                        c"spgist".as_ptr(),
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
                    c"spgist".as_ptr(),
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
        let op_rettype: Oid;

        /* TODO: Check that only allowed strategy numbers exist */
        if ((*oprform).amopstrategy as c_int) < 1 || (*oprform).amopstrategy as c_int > 63 {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s contains operator %s with invalid strategy number %d",
                    opfamilyname,
                    c"spgist".as_ptr(),
                    format_operator((*oprform).amopopr),
                    (*oprform).amopstrategy as c_int
                )
            );
            result = false;
        }

        /* spgist supports ORDER BY operators */
        if (*oprform).amoppurpose != AMOP_SEARCH as c_char {
            /* ... and operator result must match the claimed btree opfamily */
            op_rettype = get_op_rettype((*oprform).amopopr);
            if !opfamily_can_sort_type((*oprform).amopsortfamily, op_rettype) {
                ereport!(
                    INFO,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!(
                        "operator family \"%s\" of access method %s contains invalid ORDER BY specification for operator %s",
                        opfamilyname,
                        c"spgist".as_ptr(),
                        format_operator((*oprform).amopopr)
                    )
                );
                result = false;
            }
        } else {
            op_rettype = BOOLOID as Oid;
        }

        /* Check operator signature --- same for all spgist strategies */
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
                    c"spgist".as_ptr(),
                    format_operator((*oprform).amopopr)
                )
            );
            result = false;
        }
        i += 1;
    }

    /* Now check for inconsistent groups of operators/functions */
    opclassgroup = core::ptr::null_mut();
    foreach!(lc, grouplist, {
        let thisgroup: *mut OpFamilyOpFuncGroup = *lfirst(lc) as *mut OpFamilyOpFuncGroup;

        /* Remember the group exactly matching the test opclass */
        if (*thisgroup).lefttype == opcintype && (*thisgroup).righttype == opcintype {
            opclassgroup = thisgroup;
        }

        /*
         * Complain if there are any datatype pairs with functions but no
         * operators.  This is about the best we can do for now to detect
         * missing operators.
         */
        if (*thisgroup).operatorset == 0 {
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s is missing operator(s) for types %s and %s",
                    opfamilyname,
                    c"spgist".as_ptr(),
                    format_type_be((*thisgroup).lefttype),
                    format_type_be((*thisgroup).righttype)
                )
            );
            result = false;
        }

        /*
         * Complain if we're missing functions for any datatype, remembering
         * that SP-GiST doesn't use cross-type support functions.
         */
        if (*thisgroup).lefttype != (*thisgroup).righttype {
            continue;
        }

        i = 1;
        while i <= SPGISTNProc {
            if ((*thisgroup).functionset & ((1 as uint64) << i)) != 0 {
                i += 1;
                continue; /* got it */
            }
            if i == SPGIST_OPTIONS_PROC {
                i += 1;
                continue; /* optional method */
            }
            ereport!(
                INFO,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "operator family \"%s\" of access method %s is missing support function %d for type %s",
                    opfamilyname,
                    c"spgist".as_ptr(),
                    i,
                    format_type_be((*thisgroup).lefttype)
                )
            );
            result = false;
            i += 1;
        }
    });

    /* Check that the originally-named opclass is supported */
    /* (if group is there, we already checked it adequately above) */
    if opclassgroup.is_null() {
        ereport!(
            INFO,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "operator class \"%s\" of access method %s is missing operator(s)",
                opclassname,
                c"spgist".as_ptr()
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
 * Prechecking function for adding operators/functions to an SP-GiST opfamily.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgadjustmembers(
    opfamilyoid: Oid,
    _opclassoid: Oid,
    operators: *mut List,
    functions: *mut List,
) {
    pg_func!(spgadjustmembers);
    let mut lc: *mut ListCell;

    /*
     * Operator members of an SP-GiST opfamily should never have hard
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
     * opfamily.  (Given that SP-GiST opclasses generally don't share
     * opfamilies, it seems unlikely to be worth working harder.)
     */
    foreach!(lc, functions, {
        let op: *mut OpFamilyMember = *lfirst(lc) as *mut OpFamilyMember;

        match (*op).number {
            SPGIST_CONFIG_PROC
            | SPGIST_CHOOSE_PROC
            | SPGIST_PICKSPLIT_PROC
            | SPGIST_INNER_CONSISTENT_PROC
            | SPGIST_LEAF_CONSISTENT_PROC => {
                /* Required support function */
                (*op).ref_is_hard = true;
            }
            SPGIST_COMPRESS_PROC | SPGIST_OPTIONS_PROC => {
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
                        c"spgist".as_ptr()
                    )
                );
            }
        }
    });
}
