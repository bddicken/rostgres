/*-------------------------------------------------------------------------
 *
 * pg_operator.rs
 *	  routines to support manipulation of the pg_operator relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_operator.rs
 *
 * Ported from pg_operator.c.
 *
 * NOTES
 *	  these routines moved here from commands/define.c and somewhat cleaned up.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::{strchr, strcmp, strlen, strspn, strstr};
use pg_sys::*;

pg_check_decl!(OperatorLookup(_, _, _, _));
pg_check_decl!(OperatorCreate(_, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(OperatorValidateParams(_, _, _, _, _, _, _, _, _));
pg_check_decl!(UpdateOperatorLinks(_, _, _, _, _));
pg_check_decl!(OperatorUpd(_, _, _, _));
pg_check_decl!(makeOperatorDependencies(_, _, _));

/*
 * Check whether a proposed operator name is legal
 *
 * This had better match the behavior of parser/scan.l!
 *
 * We need this because the parser is not smart enough to check that
 * the arguments of CREATE OPERATOR's COMMUTATOR, NEGATOR, etc clauses
 * are operator names rather than some other lexical entity.
 */
#[allow(clippy::needless_bool)] /* as the C has it */
unsafe fn validOperatorName(name: *const c_char) -> bool {
    let len: usize = strlen(name);

    /* Can't be empty or too long */
    if len == 0 || len >= NAMEDATALEN as usize {
        return false;
    }

    /* Can't contain any invalid characters */
    /* Test string here should match op_chars in scan.l */
    if strspn(name, c"~!@#^&|`?+-*/%<>=".as_ptr()) != len {
        return false;
    }

    /* Can't contain slash-star or dash-dash (comment starts) */
    if !strstr(name, c"/*".as_ptr()).is_null() || !strstr(name, c"--".as_ptr()).is_null() {
        return false;
    }

    /*
     * For SQL standard compatibility, '+' and '-' cannot be the last char of
     * a multi-char operator unless the operator contains chars that are not
     * in SQL operators. The idea is to lex '=-' as two operators, but not to
     * forbid operator names like '?-' that could not be sequences of standard
     * SQL operators.
     */
    if len > 1 && (*name.add(len - 1) == b'+' as c_char || *name.add(len - 1) == b'-' as c_char) {
        let mut ic: c_int;

        /* len - 2 is computed in size_t and converted to int */
        ic = (len - 2) as c_int;
        while ic >= 0 {
            if !strchr(c"~!@#^&|`?%".as_ptr(), *name.offset(ic as isize) as c_int).is_null() {
                break;
            }
            ic -= 1;
        }
        if ic < 0 {
            return false; /* nope, not valid */
        }
    }

    /* != isn't valid either, because parser will convert it to <> */
    if strcmp(name, c"!=".as_ptr()) == 0 {
        return false;
    }

    true
}

/*
 * OperatorGet
 *
 *		finds an operator given an exact specification (name, namespace,
 *		left and right type IDs).
 *
 *		*defined is set true if defined (not a shell)
 */
unsafe fn OperatorGet(
    operatorName: *const c_char,
    operatorNamespace: Oid,
    leftObjectId: Oid,
    rightObjectId: Oid,
    defined: *mut bool,
) -> Oid {
    let tup: HeapTuple;
    let operatorObjectId: Oid;

    tup = SearchSysCache4(
        OPERNAMENSP,
        PointerGetDatum(operatorName),
        ObjectIdGetDatum(leftObjectId),
        ObjectIdGetDatum(rightObjectId),
        ObjectIdGetDatum(operatorNamespace),
    );
    if HeapTupleIsValid(tup) {
        let oprform: Form_pg_operator = GETSTRUCT(tup) as Form_pg_operator;

        operatorObjectId = (*oprform).oid;
        *defined = RegProcedureIsValid((*oprform).oprcode);
        ReleaseSysCache(tup);
    } else {
        operatorObjectId = InvalidOid;
        *defined = false;
    }

    operatorObjectId
}

/*
 * OperatorLookup
 *
 *		looks up an operator given a possibly-qualified name and
 *		left and right type IDs.
 *
 *		*defined is set true if defined (not a shell)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OperatorLookup(
    operatorName: *mut List,
    leftObjectId: Oid,
    rightObjectId: Oid,
    defined: *mut bool,
) -> Oid {
    let operatorObjectId: Oid;
    let oprcode: RegProcedure;

    operatorObjectId = LookupOperName(
        null_mut(),
        operatorName,
        leftObjectId,
        rightObjectId,
        true,
        -1,
    );
    if !OidIsValid(operatorObjectId) {
        *defined = false;
        return InvalidOid;
    }

    oprcode = get_opcode(operatorObjectId);
    *defined = RegProcedureIsValid(oprcode);

    operatorObjectId
}

/*
 * OperatorShellMake
 *		Make a "shell" entry for a not-yet-existing operator.
 */
unsafe fn OperatorShellMake(
    operatorName: *const c_char,
    operatorNamespace: Oid,
    leftTypeId: Oid,
    rightTypeId: Oid,
) -> Oid {
    pg_func!(OperatorShellMake);
    let pg_operator_desc: Relation;
    let operatorObjectId: Oid;
    let mut i: c_int;
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_operator as usize] = [0; Natts_pg_operator as usize];
    let mut nulls: [bool; Natts_pg_operator as usize] = [false; Natts_pg_operator as usize];
    let mut oname = MaybeUninit::<NameData>::uninit();
    let tupDesc: TupleDesc;

    /*
     * validate operator name
     */
    if !validOperatorName(operatorName) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("\"%s\" is not a valid operator name", operatorName)
        );
    }

    /*
     * open pg_operator
     */
    pg_operator_desc = table_open(OperatorRelationId as Oid, RowExclusiveLock);
    tupDesc = (*pg_operator_desc).rd_att;

    /*
     * initialize our *nulls and *values arrays
     */
    i = 0;
    while i < Natts_pg_operator {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum; /* redundant, but safe */
        i += 1;
    }

    /*
     * initialize values[] with the operator name and input data types. Note
     * that oprcode is set to InvalidOid, indicating it's a shell.
     */
    operatorObjectId = GetNewOidWithIndex(
        pg_operator_desc,
        OperatorOidIndexId as Oid,
        Anum_pg_operator_oid as AttrNumber,
    );
    values[(Anum_pg_operator_oid - 1) as usize] = ObjectIdGetDatum(operatorObjectId);
    namestrcpy(oname.as_mut_ptr(), operatorName);
    values[(Anum_pg_operator_oprname - 1) as usize] = NameGetDatum(oname.as_ptr());
    values[(Anum_pg_operator_oprnamespace - 1) as usize] = ObjectIdGetDatum(operatorNamespace);
    values[(Anum_pg_operator_oprowner - 1) as usize] = ObjectIdGetDatum(GetUserId());
    values[(Anum_pg_operator_oprkind - 1) as usize] =
        CharGetDatum((if leftTypeId != 0 { b'b' } else { b'l' }) as c_char);
    values[(Anum_pg_operator_oprcanmerge - 1) as usize] = BoolGetDatum(false);
    values[(Anum_pg_operator_oprcanhash - 1) as usize] = BoolGetDatum(false);
    values[(Anum_pg_operator_oprleft - 1) as usize] = ObjectIdGetDatum(leftTypeId);
    values[(Anum_pg_operator_oprright - 1) as usize] = ObjectIdGetDatum(rightTypeId);
    values[(Anum_pg_operator_oprresult - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_operator_oprcom - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_operator_oprnegate - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_operator_oprcode - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_operator_oprrest - 1) as usize] = ObjectIdGetDatum(InvalidOid);
    values[(Anum_pg_operator_oprjoin - 1) as usize] = ObjectIdGetDatum(InvalidOid);

    /*
     * create a new operator tuple
     */
    tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());

    /*
     * insert our "shell" operator tuple
     */
    CatalogTupleInsert(pg_operator_desc, tup);

    /* Add dependencies for the entry */
    makeOperatorDependencies(tup, true, false);

    heap_freetuple(tup);

    /* Post creation hook for new shell operator */
    InvokeObjectPostCreateHook(OperatorRelationId as Oid, operatorObjectId, 0);

    /*
     * Make sure the tuple is visible for subsequent lookups/updates.
     */
    CommandCounterIncrement();

    /*
     * close the operator relation and return the oid.
     */
    table_close(pg_operator_desc, RowExclusiveLock);

    operatorObjectId
}

/*
 * OperatorCreate
 *
 * "X" indicates an optional argument (i.e. one that can be NULL or 0)
 *		operatorName			name for new operator
 *		operatorNamespace		namespace for new operator
 *		leftTypeId				X left type ID
 *		rightTypeId				right type ID
 *		procedureId				procedure ID for operator
 *		commutatorName			X commutator operator
 *		negatorName				X negator operator
 *		restrictionId			X restriction selectivity procedure ID
 *		joinId					X join selectivity procedure ID
 *		canMerge				merge join can be used with this operator
 *		canHash					hash join can be used with this operator
 *
 * The caller should have validated properties and permissions for the
 * objects passed as OID references.  We must handle the commutator and
 * negator operator references specially, however, since those need not
 * exist beforehand.
 *
 * This routine gets complicated because it allows the user to
 * specify operators that do not exist.  For example, if operator
 * "op" is being defined, the negator operator "negop" and the
 * commutator "commop" can also be defined without specifying
 * any information other than their names.  Since in order to
 * add "op" to the PG_OPERATOR catalog, all the Oid's for these
 * operators must be placed in the fields of "op", a forward
 * declaration is done on the commutator and negator operators.
 * This is called creating a shell, and its main effect is to
 * create a tuple in the PG_OPERATOR catalog with minimal
 * information about the operator (just its name and types).
 * Forward declaration is used only for this purpose, it is
 * not available to the user as it is for type definition.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
pub unsafe extern "C" fn OperatorCreate(
    operatorName: *const c_char,
    operatorNamespace: Oid,
    leftTypeId: Oid,
    rightTypeId: Oid,
    procedureId: Oid,
    commutatorName: *mut List,
    negatorName: *mut List,
    restrictionId: Oid,
    joinId: Oid,
    canMerge: bool,
    canHash: bool,
) -> ObjectAddress {
    pg_func!(OperatorCreate);
    let pg_operator_desc: Relation;
    let mut tup: HeapTuple;
    let isUpdate: bool;
    let mut nulls: [bool; Natts_pg_operator as usize] = [false; Natts_pg_operator as usize];
    let mut replaces: [bool; Natts_pg_operator as usize] = [false; Natts_pg_operator as usize];
    let mut values: [Datum; Natts_pg_operator as usize] = [0; Natts_pg_operator as usize];
    let mut operatorObjectId: Oid;
    let mut operatorAlreadyDefined: bool = false;
    let operResultType: Oid;
    let mut commutatorId: Oid;
    let mut negatorId: Oid;
    let oldCommutatorId: Oid;
    let oldNegatorId: Oid;
    let mut selfCommutator: bool = false;
    let mut oname = MaybeUninit::<NameData>::uninit();
    let mut i: c_int;
    let address: ObjectAddress;

    pg_operator_desc = table_open(OperatorRelationId as Oid, RowExclusiveLock);

    /*
     * Sanity checks
     */
    if !validOperatorName(operatorName) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("\"%s\" is not a valid operator name", operatorName)
        );
    }

    operResultType = get_func_rettype(procedureId);

    operatorObjectId = OperatorGet(
        operatorName,
        operatorNamespace,
        leftTypeId,
        rightTypeId,
        &raw mut operatorAlreadyDefined,
    );

    if operatorAlreadyDefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_FUNCTION),
            errmsg!("operator %s already exists", operatorName)
        );
    }

    /*
     * At this point, if operatorObjectId is not InvalidOid then we are
     * filling in a previously-created shell.  Insist that the user own any
     * such shell.
     *
     * We used to test object_ownercheck() here, allowing a superuser to
     * overwrite shells created by ordinary users, and also allowing those
     * users to mount trojan-horse attacks against the superuser by installing
     * unexpected commutator/negator links.  Now we insist that both sides of
     * a commutator/negator pair be created by exactly the same role.  They
     * can be reassigned to other owners later, however, so the tests below
     * are still object_ownercheck().  This is important to avoid breaking
     * pg_dump.
     */
    if OidIsValid(operatorObjectId) && get_opowner(operatorObjectId) != GetUserId() {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_OPERATOR, operatorName);
    }

    /*
     * If we are replacing an operator shell, it's highly likely that it has
     * oprcom and/or oprnegate filled in already (else there would have been
     * no reason to make the shell).  Fetch a copy of the shell tuple, which
     * we'll need below anyway to do heap_modify_tuple, and grab the old
     * commutator/negator values out of it.
     */
    if OidIsValid(operatorObjectId) {
        let t: Form_pg_operator;

        tup = SearchSysCacheCopy1(OPEROID, ObjectIdGetDatum(operatorObjectId));
        if !HeapTupleIsValid(tup) {
            elog!(
                ERROR,
                "cache lookup failed for operator %u",
                operatorObjectId
            );
        }
        t = GETSTRUCT(tup) as Form_pg_operator;
        oldCommutatorId = (*t).oprcom;
        oldNegatorId = (*t).oprnegate;
    } else {
        tup = null_mut();
        oldNegatorId = InvalidOid;
        oldCommutatorId = oldNegatorId;
    }

    /*
     * Set up the other operators.  If they do not currently exist, create
     * shells in order to get ObjectId's.
     */

    if !commutatorName.is_null() {
        /* commutator has reversed arg types */
        commutatorId = get_other_operator(
            commutatorName,
            rightTypeId,
            leftTypeId,
            operatorName,
            operatorNamespace,
            leftTypeId,
            rightTypeId,
        );

        /* Permission check: must own other operator */
        if OidIsValid(commutatorId)
            && !object_ownercheck(OperatorRelationId as Oid, commutatorId, GetUserId())
        {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_OPERATOR,
                NameListToString(commutatorName),
            );
        }

        /*
         * If self-linkage to the new operator is requested, we'll fix it
         * below.  (In case of self-linkage to an existing shell operator, we
         * need do nothing special.)
         */
        if !OidIsValid(commutatorId) {
            selfCommutator = true;
        }
    } else {
        commutatorId = InvalidOid;
    }

    if !negatorName.is_null() {
        /* negator has same arg types */
        negatorId = get_other_operator(
            negatorName,
            leftTypeId,
            rightTypeId,
            operatorName,
            operatorNamespace,
            leftTypeId,
            rightTypeId,
        );

        /* Permission check: must own other operator */
        if OidIsValid(negatorId)
            && !object_ownercheck(OperatorRelationId as Oid, negatorId, GetUserId())
        {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_OPERATOR,
                NameListToString(negatorName),
            );
        }

        /*
         * Prevent self negation, as it doesn't make sense.  It's self
         * negation if result is InvalidOid (negator would be the same
         * operator but it doesn't exist yet) or operatorObjectId (we are
         * replacing a shell that would need to be its own negator).
         */
        if !OidIsValid(negatorId) || negatorId == operatorObjectId {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("operator cannot be its own negator")
            );
        }
    } else {
        negatorId = InvalidOid;
    }

    /*
     * If we had a pre-existing oprcom setting, we must not change it, else
     * we'd break the reciprocal linkage to whatever oprcom points at.
     */
    if OidIsValid(oldCommutatorId) {
        if !OidIsValid(commutatorId) {
            commutatorId = oldCommutatorId;
        } else if oldCommutatorId != commutatorId {
            /* Be paranoid about the possibility that it's a dangling link */
            let otherop: *mut c_char = get_opname(oldCommutatorId);

            if !otherop.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "commutator operator %s is already the commutator of operator %s",
                        otherop,
                        operatorName
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "commutator operator %u is already the commutator of operator %s",
                        oldCommutatorId,
                        operatorName
                    )
                );
            }
        }
    }

    /*
     * If we had a pre-existing oprnegate setting, we must not change it, else
     * we'd break the reciprocal linkage to whatever oprnegate points at.
     */
    if OidIsValid(oldNegatorId) {
        if !OidIsValid(negatorId) {
            negatorId = oldNegatorId;
        } else if oldNegatorId != negatorId {
            /* Be paranoid about the possibility that it's a dangling link */
            let otherop: *mut c_char = get_opname(oldNegatorId);

            if !otherop.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "negator operator %s is already the negator of operator %s",
                        otherop,
                        operatorName
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "negator operator %u is already the negator of operator %s",
                        oldNegatorId,
                        operatorName
                    )
                );
            }
        }
    }

    /*
     * Now that we know commutatorId and negatorId for sure, we can finish our
     * sanity checks.
     */
    OperatorValidateParams(
        leftTypeId,
        rightTypeId,
        operResultType,
        OidIsValid(commutatorId),
        OidIsValid(negatorId),
        OidIsValid(restrictionId),
        OidIsValid(joinId),
        canMerge,
        canHash,
    );

    /*
     * set up values in the operator tuple
     */

    i = 0;
    while i < Natts_pg_operator {
        values[i as usize] = 0 as Datum;
        replaces[i as usize] = true;
        nulls[i as usize] = false;
        i += 1;
    }

    namestrcpy(oname.as_mut_ptr(), operatorName);
    values[(Anum_pg_operator_oprname - 1) as usize] = NameGetDatum(oname.as_ptr());
    values[(Anum_pg_operator_oprnamespace - 1) as usize] = ObjectIdGetDatum(operatorNamespace);
    values[(Anum_pg_operator_oprowner - 1) as usize] = ObjectIdGetDatum(GetUserId());
    values[(Anum_pg_operator_oprkind - 1) as usize] =
        CharGetDatum((if leftTypeId != 0 { b'b' } else { b'l' }) as c_char);
    values[(Anum_pg_operator_oprcanmerge - 1) as usize] = BoolGetDatum(canMerge);
    values[(Anum_pg_operator_oprcanhash - 1) as usize] = BoolGetDatum(canHash);
    values[(Anum_pg_operator_oprleft - 1) as usize] = ObjectIdGetDatum(leftTypeId);
    values[(Anum_pg_operator_oprright - 1) as usize] = ObjectIdGetDatum(rightTypeId);
    values[(Anum_pg_operator_oprresult - 1) as usize] = ObjectIdGetDatum(operResultType);
    values[(Anum_pg_operator_oprcom - 1) as usize] = ObjectIdGetDatum(commutatorId);
    values[(Anum_pg_operator_oprnegate - 1) as usize] = ObjectIdGetDatum(negatorId);
    values[(Anum_pg_operator_oprcode - 1) as usize] = ObjectIdGetDatum(procedureId);
    values[(Anum_pg_operator_oprrest - 1) as usize] = ObjectIdGetDatum(restrictionId);
    values[(Anum_pg_operator_oprjoin - 1) as usize] = ObjectIdGetDatum(joinId);

    /*
     * If we are replacing an operator shell, update; else insert
     */
    if operatorObjectId != 0 {
        isUpdate = true;

        /* tup was fetched above */
        replaces[(Anum_pg_operator_oid - 1) as usize] = false;
        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(pg_operator_desc),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );

        CatalogTupleUpdate(pg_operator_desc, &raw mut (*tup).t_self, tup);
    } else {
        isUpdate = false;

        operatorObjectId = GetNewOidWithIndex(
            pg_operator_desc,
            OperatorOidIndexId as Oid,
            Anum_pg_operator_oid as AttrNumber,
        );
        values[(Anum_pg_operator_oid - 1) as usize] = ObjectIdGetDatum(operatorObjectId);

        tup = heap_form_tuple(
            RelationGetDescr(pg_operator_desc),
            values.as_ptr(),
            nulls.as_ptr(),
        );

        CatalogTupleInsert(pg_operator_desc, tup);
    }

    /* Add dependencies for the entry */
    address = makeOperatorDependencies(tup, true, isUpdate);

    /*
     * If a commutator and/or negator link is provided, update the other
     * operator(s) to point at this one, if they don't already have a link.
     * This supports an alternative style of operator definition wherein the
     * user first defines one operator without giving negator or commutator,
     * then defines the other operator of the pair with the proper commutator
     * or negator attribute.  That style doesn't require creation of a shell,
     * and it's the only style that worked right before Postgres version 6.5.
     * This code also takes care of the situation where the new operator is
     * its own commutator.
     */
    if selfCommutator {
        commutatorId = operatorObjectId;
    }

    if OidIsValid(commutatorId) || OidIsValid(negatorId) {
        UpdateOperatorLinks(
            operatorObjectId,
            commutatorId,
            negatorId,
            operResultType,
            false,
        );
    }

    /* Post creation hook for new operator */
    InvokeObjectPostCreateHook(OperatorRelationId as Oid, operatorObjectId, 0);

    table_close(pg_operator_desc, RowExclusiveLock);

    address
}

/*
 * OperatorValidateParams
 *
 * Check that an operator with argument types leftTypeId and rightTypeId,
 * returning operResultType, can have the attributes that are set to true.
 * Raise an error for any disallowed attribute.
 *
 * Note: in ALTER OPERATOR, we only bother to pass "true" for attributes
 * the command is trying to set, not those that may already be set.
 * This is OK as long as the attribute checks are independent.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
pub unsafe extern "C" fn OperatorValidateParams(
    leftTypeId: Oid,
    rightTypeId: Oid,
    operResultType: Oid,
    hasCommutator: bool,
    hasNegator: bool,
    hasRestrictionSelectivity: bool,
    hasJoinSelectivity: bool,
    canMerge: bool,
    canHash: bool,
) {
    pg_func!(OperatorValidateParams);
    if !(OidIsValid(leftTypeId) && OidIsValid(rightTypeId)) {
        /* If it's not a binary op, these things mustn't be set: */
        if hasCommutator {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only binary operators can have commutators")
            );
        }
        if hasJoinSelectivity {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only binary operators can have join selectivity")
            );
        }
        if canMerge {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only binary operators can merge join")
            );
        }
        if canHash {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only binary operators can hash")
            );
        }
    }

    if operResultType != BOOLOID as Oid {
        /* If it's not a boolean op, these things mustn't be set: */
        if hasNegator {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only boolean operators can have negators")
            );
        }
        if hasRestrictionSelectivity {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only boolean operators can have restriction selectivity")
            );
        }
        if hasJoinSelectivity {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only boolean operators can have join selectivity")
            );
        }
        if canMerge {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only boolean operators can merge join")
            );
        }
        if canHash {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only boolean operators can hash")
            );
        }
    }
}

/*
 * Try to lookup another operator (commutator, etc); return its OID
 *
 * If not found, check to see if it would be the same operator we are trying
 * to define; if so, return InvalidOid.  (Caller must decide whether
 * that is sensible.)  If it is not the same operator, create a shell
 * operator.
 */
unsafe fn get_other_operator(
    otherOp: *mut List,
    otherLeftTypeId: Oid,
    otherRightTypeId: Oid,
    operatorName: *const c_char,
    operatorNamespace: Oid,
    leftTypeId: Oid,
    rightTypeId: Oid,
) -> Oid {
    let mut other_oid: Oid;
    let mut otherDefined: bool = false;
    let mut otherName: *mut c_char = null_mut();
    let otherNamespace: Oid;
    let aclresult: AclResult;

    other_oid = OperatorLookup(
        otherOp,
        otherLeftTypeId,
        otherRightTypeId,
        &raw mut otherDefined,
    );

    if OidIsValid(other_oid) {
        /* other op already in catalogs */
        return other_oid;
    }

    otherNamespace = QualifiedNameGetCreationNamespace(otherOp, &raw mut otherName);

    if strcmp(otherName, operatorName) == 0
        && otherNamespace == operatorNamespace
        && otherLeftTypeId == leftTypeId
        && otherRightTypeId == rightTypeId
    {
        /* self-linkage to new operator; caller must handle this */
        return InvalidOid;
    }

    /* not in catalogs, different from operator, so make shell */

    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        otherNamespace,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(otherNamespace));
    }

    other_oid = OperatorShellMake(otherName, otherNamespace, otherLeftTypeId, otherRightTypeId);
    other_oid
}

/*
 * UpdateOperatorLinks
 *	Update the commutator and negator back-links for an operator being
 *	created/altered/deleted.
 *
 *	baseId: OID of the operator that is the direct target of the change
 *	commId: its oprcom value (possibly InvalidOid)
 *	negId: its oprnegate value (possibly InvalidOid)
 *	oprResultId: its oprresult value (InvalidOid if a shell)
 *	isDelete: true if we are deleting the baseId operator
 *
 *	When isDelete is false, we update the referenced operators to link
 *	back to the given operator, after checking that they return the
 *	same data type as the given operator.
 *	When isDelete is true, update those operators' links to be InvalidOid.
 *
 *	The !isDelete case solves a problem for users who need to insert two new
 *	operators that are the negator or commutator of each other, while the
 *	isDelete case is needed so as not to leave dangling OID links behind
 *	after dropping an operator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateOperatorLinks(
    baseId: Oid,
    commId: Oid,
    negId: Oid,
    oprResultId: Oid,
    isDelete: bool,
) {
    pg_func!(UpdateOperatorLinks);
    let pg_operator_desc: Relation;
    let mut tup: HeapTuple;

    /*
     * If we're making an operator into its own commutator, then we need a
     * command-counter increment here, since we've just inserted the tuple
     * we're about to update.  But when we're dropping an operator, we can
     * skip this because we're at the beginning of the command.
     */
    if !isDelete {
        CommandCounterIncrement();
    }

    /* Open the relation. */
    pg_operator_desc = table_open(OperatorRelationId as Oid, RowExclusiveLock);

    /* Get a writable copy of the commutator's tuple. */
    if OidIsValid(commId) {
        tup = SearchSysCacheCopy1(OPEROID, ObjectIdGetDatum(commId));
    } else {
        tup = null_mut();
    }

    /* Check and update the commutator's tuple if need be. */
    if HeapTupleIsValid(tup) {
        let t: Form_pg_operator = GETSTRUCT(tup) as Form_pg_operator;
        let mut update_commutator: bool = false;

        /*
         * We can skip doing an update if the commutator's oprcom field is
         * already what we want.  While that's not expected in the isDelete
         * case, it's perfectly possible when filling in a shell operator.
         */
        if isDelete && OidIsValid((*t).oprcom) {
            (*t).oprcom = InvalidOid;
            update_commutator = true;
        } else if !isDelete && (*t).oprcom != baseId {
            /*
             * If commutator's oprcom field is already set to point to some
             * third operator, it's an error.  Changing its link would be
             * unsafe, and letting the inconsistency stand would not be good
             * either.  This might be indicative of catalog corruption, so
             * don't assume t->oprcom is necessarily a valid operator.
             */
            if OidIsValid((*t).oprcom) {
                let thirdop: *mut c_char = get_opname((*t).oprcom);

                if !thirdop.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "commutator operator %s is already the commutator of operator %s",
                            NameStr(&raw const (*t).oprname),
                            thirdop
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "commutator operator %s is already the commutator of operator %u",
                            NameStr(&raw const (*t).oprname),
                            (*t).oprcom
                        )
                    );
                }
            }

            (*t).oprcom = baseId;
            update_commutator = true;
        }

        /*
         * If we are installing an oprcom link, or one is already present,
         * verify that the operators return the same data type; unless one or
         * both is a shell, in which case we can't check yet.  (We'll check in
         * some future pass through this code when both become defined.  Since
         * this might indeed be that call, we must check even if not changing
         * the tuple.)
         */
        if (*t).oprcom == baseId
            && OidIsValid(oprResultId)
            && OidIsValid((*t).oprresult)
            && oprResultId != (*t).oprresult
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "commutator operator %s does not return the same data type as operator %s",
                    NameStr(&raw const (*t).oprname),
                    get_opname(baseId)
                )
            );
        }

        /* If any columns were found to need modification, update tuple. */
        if update_commutator {
            CatalogTupleUpdate(pg_operator_desc, &raw mut (*tup).t_self, tup);

            /*
             * Do CCI to make the updated tuple visible.  We must do this in
             * case the commutator is also the negator.  (Which would be a
             * logic error on the operator definer's part, but that's not a
             * good reason to fail here.)  We would need a CCI anyway in the
             * deletion case for a self-commutator with no negator.
             */
            CommandCounterIncrement();
        }
    }

    /*
     * Similarly find, check, and update the negator, if any.
     */
    if OidIsValid(negId) {
        tup = SearchSysCacheCopy1(OPEROID, ObjectIdGetDatum(negId));
    } else {
        tup = null_mut();
    }

    if HeapTupleIsValid(tup) {
        let t: Form_pg_operator = GETSTRUCT(tup) as Form_pg_operator;
        let mut update_negator: bool = false;

        /*
         * We can skip doing an update if the negator's oprnegate field is
         * already what we want.  While that's not expected in the isDelete
         * case, it's perfectly possible when filling in a shell operator.
         */
        if isDelete && OidIsValid((*t).oprnegate) {
            (*t).oprnegate = InvalidOid;
            update_negator = true;
        } else if !isDelete && (*t).oprnegate != baseId {
            /*
             * If negator's oprnegate field is already set to point to some
             * third operator, it's an error.  Changing its link would be
             * unsafe, and letting the inconsistency stand would not be good
             * either.  This might be indicative of catalog corruption, so
             * don't assume t->oprnegate is necessarily a valid operator.
             */
            if OidIsValid((*t).oprnegate) {
                let thirdop: *mut c_char = get_opname((*t).oprnegate);

                if !thirdop.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "negator operator %s is already the negator of operator %s",
                            NameStr(&raw const (*t).oprname),
                            thirdop
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "negator operator %s is already the negator of operator %u",
                            NameStr(&raw const (*t).oprname),
                            (*t).oprnegate
                        )
                    );
                }
            }

            (*t).oprnegate = baseId;
            update_negator = true;
        }

        /*
         * If we are installing an oprnegate link, or one is already present,
         * verify that the operators return the same data type; unless one or
         * both is a shell, in which case we can't check yet.  (We'll check in
         * some future pass through this code when both become defined.  Since
         * this might indeed be that call, we must check even if not changing
         * the tuple.)
         */
        if (*t).oprnegate == baseId
            && OidIsValid(oprResultId)
            && OidIsValid((*t).oprresult)
            && oprResultId != (*t).oprresult
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "negator operator %s does not return the same data type as operator %s",
                    NameStr(&raw const (*t).oprname),
                    get_opname(baseId)
                )
            );
        }

        /* If any columns were found to need modification, update tuple. */
        if update_negator {
            CatalogTupleUpdate(pg_operator_desc, &raw mut (*tup).t_self, tup);

            /*
             * In the deletion case, do CCI to make the updated tuple visible.
             * We must do this in case the operator is its own negator. (Which
             * would be a logic error on the operator definer's part, but
             * that's not a good reason to fail here.)
             */
            if isDelete {
                CommandCounterIncrement();
            }
        }
    }

    /* Close relation and release catalog lock. */
    table_close(pg_operator_desc, RowExclusiveLock);
}

/*
 * OperatorUpd
 *	Legacy function to avoid an ABI break.
 *
 * This is the same as UpdateOperatorLinks except it will not make any
 * result-datatype cross-checks.  It will be dropped in v20.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OperatorUpd(baseId: Oid, commId: Oid, negId: Oid, isDelete: bool) {
    UpdateOperatorLinks(baseId, commId, negId, InvalidOid, isDelete);
}

/*
 * Create dependencies for an operator (either a freshly inserted
 * complete operator, a new shell operator, a just-updated shell,
 * or an operator that's being modified by ALTER OPERATOR).
 *
 * makeExtensionDep should be true when making a new operator or
 * replacing a shell, false for ALTER OPERATOR.  Passing false
 * will prevent any change in the operator's extension membership.
 *
 * NB: the OidIsValid tests in this routine are necessary, in case
 * the given operator is a shell.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeOperatorDependencies(
    tuple: HeapTuple,
    makeExtensionDep: bool,
    isUpdate: bool,
) -> ObjectAddress {
    let oper: Form_pg_operator = GETSTRUCT(tuple) as Form_pg_operator;
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let addrs: *mut ObjectAddresses;

    ObjectAddressSet(myself.as_mut_ptr(), OperatorRelationId as Oid, (*oper).oid);

    /*
     * If we are updating the operator, delete any existing entries, except
     * for extension membership which should remain the same.
     */
    if isUpdate {
        deleteDependencyRecordsFor(
            (*myself.as_ptr()).classId,
            (*myself.as_ptr()).objectId,
            true,
        );
        deleteSharedDependencyRecordsFor(
            (*myself.as_ptr()).classId,
            (*myself.as_ptr()).objectId,
            0,
        );
    }

    addrs = new_object_addresses();

    /* Dependency on namespace */
    if OidIsValid((*oper).oprnamespace) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            NamespaceRelationId as Oid,
            (*oper).oprnamespace,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Dependency on left type */
    if OidIsValid((*oper).oprleft) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            (*oper).oprleft,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Dependency on right type */
    if OidIsValid((*oper).oprright) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            (*oper).oprright,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Dependency on result type */
    if OidIsValid((*oper).oprresult) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            (*oper).oprresult,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /*
     * NOTE: we do not consider the operator to depend on the associated
     * operators oprcom and oprnegate.  We do not want to delete this operator
     * if those go away, but only reset the link fields; which is not a
     * function that the dependency logic can handle.  (It's taken care of
     * manually within RemoveOperatorById, instead.)
     */

    /* Dependency on implementation function */
    if OidIsValid((*oper).oprcode) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*oper).oprcode,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Dependency on restriction selectivity function */
    if OidIsValid((*oper).oprrest) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*oper).oprrest,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* Dependency on join selectivity function */
    if OidIsValid((*oper).oprjoin) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            (*oper).oprjoin,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    record_object_address_dependencies(myself.as_ptr(), addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    /* Dependency on owner */
    recordDependencyOnOwner(OperatorRelationId as Oid, (*oper).oid, (*oper).oprowner);

    /* Dependency on extension */
    if makeExtensionDep {
        recordDependencyOnCurrentExtension(myself.as_ptr(), isUpdate);
    }

    myself.assume_init()
}

/*
 * get_opowner
 *
 *		Returns the oid of the operator's owner role, given the operator oid.
 *		Returns InvalidOid if no such operator.
 *
 * If this is ever needed anywhere else, it should move to lsyscache.c.
 */
unsafe fn get_opowner(opno: Oid) -> Oid {
    let tp: HeapTuple;

    tp = SearchSysCache1(OPEROID, ObjectIdGetDatum(opno));
    if HeapTupleIsValid(tp) {
        let optup: Form_pg_operator = GETSTRUCT(tp) as Form_pg_operator;
        let result: Oid;

        result = (*optup).oprowner;
        ReleaseSysCache(tp);
        result
    } else {
        InvalidOid
    }
}
