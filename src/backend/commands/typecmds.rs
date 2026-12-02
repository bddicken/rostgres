/*-------------------------------------------------------------------------
 *
 * typecmds.rs
 *	  Routines for SQL commands that manipulate types (and domains).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/typecmds.rs
 *
 * DESCRIPTION
 *	  The "DefineFoo" routines take the parse tree and pick out the
 *	  appropriate arguments/flags, passing the results to the
 *	  corresponding "FooCreate" routines (in src/backend/catalog) that do
 *	  the actual catalog-munging.  These routines also verify permission
 *	  of the user to execute the command.
 *
 * NOTES
 *	  These things must be defined and committed in the following order:
 *		"create function":
 *				input/output, recv/send functions
 *		"create type":
 *				type
 *		"create operator":
 *				operators
 *
 * Ported from typecmds.c.
 *
 * Port notes.
 *
 * The C's "#ifdef NOT_USED" blocks are not compiled in any build and are
 * kept as comments.  The C's "break" after an ereport(ERROR) in
 * DefineDomain's switch is unreachable and left out.  A switch on
 * ConstrType with no default gets a "_ => {}" arm that the C's enum makes
 * unreachable.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(DefineType(_, _, _));
pg_check_decl!(RemoveTypeById(_));
pg_check_decl!(DefineDomain(_, _));
pg_check_decl!(DefineEnum(_));
pg_check_decl!(AlterEnum(_));
pg_check_decl!(DefineRange(_, _));
pg_check_decl!(AssignTypeArrayOid());
pg_check_decl!(AssignTypeMultirangeOid());
pg_check_decl!(AssignTypeMultirangeArrayOid());
pg_check_decl!(DefineCompositeType(_, _));
pg_check_decl!(AlterDomainDefault(_, _));
pg_check_decl!(AlterDomainNotNull(_, _));
pg_check_decl!(AlterDomainDropConstraint(_, _, _, _));
pg_check_decl!(AlterDomainAddConstraint(_, _, _, _));
pg_check_decl!(AlterDomainValidateConstraint(_, _));
pg_check_decl!(checkDomainOwner(_));
pg_check_decl!(RenameType(_));
pg_check_decl!(AlterTypeOwner(_, _, _));
pg_check_decl!(AlterTypeOwner_oid(_, _, _));
pg_check_decl!(AlterTypeOwnerInternal(_, _));
pg_check_decl!(AlterTypeNamespace(_, _, _, _));
pg_check_decl!(AlterTypeNamespace_oid(_, _, _, _));
pg_check_decl!(AlterTypeNamespaceInternal(_, _, _, _, _, _));
pg_check_decl!(AlterType(_));

/* result structure for get_rels_with_domain() */
#[repr(C)]
struct RelToCheck {
    rel: Relation, /* opened and locked relation */
    natts: c_int,  /* number of attributes of interest */
    atts: *mut c_int, /* attribute numbers */
                   /* atts[] is of allocated length RelationGetNumberOfAttributes(rel) */
}

/* the C's layout: sizeof and offsetof from a C program built against 19.0's headers */
const _: () = assert!(size_of::<RelToCheck>() == 24);
const _: () = assert!(offset_of!(RelToCheck, rel) == 0);
const _: () = assert!(offset_of!(RelToCheck, natts) == 8);
const _: () = assert!(offset_of!(RelToCheck, atts) == 16);

/* parameter structure for AlterTypeRecurse() */
#[repr(C)]
struct AlterTypeRecurseParams {
    /* Flags indicating which type attributes to update */
    updateStorage: bool,
    updateReceive: bool,
    updateSend: bool,
    updateTypmodin: bool,
    updateTypmodout: bool,
    updateAnalyze: bool,
    updateSubscript: bool,
    /* New values for relevant attributes */
    storage: c_char,
    receiveOid: Oid,
    sendOid: Oid,
    typmodinOid: Oid,
    typmodoutOid: Oid,
    analyzeOid: Oid,
    subscriptOid: Oid,
}

/* the C's layout: sizeof and offsetof from a C program built against 19.0's headers */
const _: () = assert!(size_of::<AlterTypeRecurseParams>() == 32);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateStorage) == 0);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateReceive) == 1);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateSend) == 2);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateTypmodin) == 3);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateTypmodout) == 4);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateAnalyze) == 5);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, updateSubscript) == 6);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, storage) == 7);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, receiveOid) == 8);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, sendOid) == 12);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, typmodinOid) == 16);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, typmodoutOid) == 20);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, analyzeOid) == 24);
const _: () = assert!(offset_of!(AlterTypeRecurseParams, subscriptOid) == 28);

/* Potentially set by pg_upgrade_support functions */
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_array_pg_type_oid: Oid = InvalidOid;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_mrng_pg_type_oid: Oid = InvalidOid;
#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_mrng_array_pg_type_oid: Oid = InvalidOid;

/* the variables have the type commands/typecmds.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut Oid; 6] = [
            &raw mut pg_sys::binary_upgrade_next_array_pg_type_oid,
            &raw mut binary_upgrade_next_array_pg_type_oid,
            &raw mut pg_sys::binary_upgrade_next_mrng_pg_type_oid,
            &raw mut binary_upgrade_next_mrng_pg_type_oid,
            &raw mut pg_sys::binary_upgrade_next_mrng_array_pg_type_oid,
            &raw mut binary_upgrade_next_mrng_array_pg_type_oid,
        ];
    }
};

/*
 * DefineType
 *		Registers a new base type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineType(
    pstate: *mut ParseState,
    names: *mut List,
    parameters: *mut List,
) -> ObjectAddress {
    pg_func!(DefineType);
    let mut typeName: *mut c_char = null_mut();
    let typeNamespace: Oid;
    let mut internalLength: int16 = -1; /* default: variable-length */
    let mut inputName: *mut List = NIL;
    let mut outputName: *mut List = NIL;
    let mut receiveName: *mut List = NIL;
    let mut sendName: *mut List = NIL;
    let mut typmodinName: *mut List = NIL;
    let mut typmodoutName: *mut List = NIL;
    let mut analyzeName: *mut List = NIL;
    let mut subscriptName: *mut List = NIL;
    let mut category: c_char = TYPCATEGORY_USER as c_char;
    let mut preferred: bool = false;
    let mut delimiter: c_char = DEFAULT_TYPDELIM as c_char;
    let mut elemType: Oid = InvalidOid;
    let mut defaultValue: *mut c_char = null_mut();
    let mut byValue: bool = false;
    let mut alignment: c_char = TYPALIGN_INT as c_char; /* default alignment */
    let mut storage: c_char = TYPSTORAGE_PLAIN as c_char; /* default TOAST storage method */
    let mut collation: Oid = InvalidOid;
    let mut likeTypeEl: *mut DefElem = null_mut();
    let mut internalLengthEl: *mut DefElem = null_mut();
    let mut inputNameEl: *mut DefElem = null_mut();
    let mut outputNameEl: *mut DefElem = null_mut();
    let mut receiveNameEl: *mut DefElem = null_mut();
    let mut sendNameEl: *mut DefElem = null_mut();
    let mut typmodinNameEl: *mut DefElem = null_mut();
    let mut typmodoutNameEl: *mut DefElem = null_mut();
    let mut analyzeNameEl: *mut DefElem = null_mut();
    let mut subscriptNameEl: *mut DefElem = null_mut();
    let mut categoryEl: *mut DefElem = null_mut();
    let mut preferredEl: *mut DefElem = null_mut();
    let mut delimiterEl: *mut DefElem = null_mut();
    let mut elemTypeEl: *mut DefElem = null_mut();
    let mut defaultValueEl: *mut DefElem = null_mut();
    let mut byValueEl: *mut DefElem = null_mut();
    let mut alignmentEl: *mut DefElem = null_mut();
    let mut storageEl: *mut DefElem = null_mut();
    let mut collatableEl: *mut DefElem = null_mut();
    let inputOid: Oid;
    let outputOid: Oid;
    let mut receiveOid: Oid = InvalidOid;
    let mut sendOid: Oid = InvalidOid;
    let mut typmodinOid: Oid = InvalidOid;
    let mut typmodoutOid: Oid = InvalidOid;
    let mut analyzeOid: Oid = InvalidOid;
    let mut subscriptOid: Oid = InvalidOid;
    let array_type: *mut c_char;
    let array_oid: Oid;
    let mut typoid: Oid;
    let mut pl: *mut ListCell;
    let address: ObjectAddress;

    /*
     * As of Postgres 8.4, we require superuser privilege to create a base
     * type.  This is simple paranoia: there are too many ways to mess up the
     * system with an incorrect type definition (for instance, representation
     * parameters that don't match what the C code expects).  In practice it
     * takes superuser privilege to create the I/O functions, and so the
     * former requirement that you own the I/O functions pretty much forced
     * superuserness anyway.  We're just making doubly sure here.
     *
     * XXX re-enable NOT_USED code sections below if you remove this test.
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to create a base type")
        );
    }

    /* Convert list of names to a name and namespace */
    typeNamespace = QualifiedNameGetCreationNamespace(names, &raw mut typeName);

    /*
     * #ifdef NOT_USED
     *	XXX this is unnecessary given the superuser check above
     *	Check we have creation rights in target namespace
     *	aclresult = object_aclcheck(NamespaceRelationId, typeNamespace, GetUserId(), ACL_CREATE);
     *	if (aclresult != ACLCHECK_OK)
     *		aclcheck_error(aclresult, OBJECT_SCHEMA,
     *					   get_namespace_name(typeNamespace));
     * #endif
     */

    /*
     * Look to see if type already exists.
     */
    typoid = GetSysCacheOid2(
        TYPENAMENSP,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum(typeName),
        ObjectIdGetDatum(typeNamespace),
    );

    /*
     * If it's not a shell, see if it's an autogenerated array type, and if so
     * rename it out of the way.
     */
    if OidIsValid(typoid) && get_typisdefined(typoid) {
        if moveArrayTypeName(typoid, typeName, typeNamespace) {
            typoid = InvalidOid;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", typeName)
            );
        }
    }

    /*
     * If this command is a parameterless CREATE TYPE, then we're just here to
     * make a shell type, so do that (or fail if there already is a shell).
     */
    if parameters == NIL {
        if OidIsValid(typoid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", typeName)
            );
        }

        address = TypeShellMake(typeName, typeNamespace, GetUserId());
        return address;
    }

    /*
     * Otherwise, we must already have a shell type, since there is no other
     * way that the I/O functions could have been created.
     */
    if !OidIsValid(typoid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("type \"%s\" does not exist", typeName),
            errhint!(
                "Create the type as a shell type, then create its I/O functions, then do a full CREATE TYPE."
            )
        );
    }

    /* Extract the parameters from the parameter list */
    foreach!(pl, parameters, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;
        let defelp: *mut *mut DefElem;

        if strcmp((*defel).defname, c"like".as_ptr()) == 0 {
            defelp = &raw mut likeTypeEl;
        } else if strcmp((*defel).defname, c"internallength".as_ptr()) == 0 {
            defelp = &raw mut internalLengthEl;
        } else if strcmp((*defel).defname, c"input".as_ptr()) == 0 {
            defelp = &raw mut inputNameEl;
        } else if strcmp((*defel).defname, c"output".as_ptr()) == 0 {
            defelp = &raw mut outputNameEl;
        } else if strcmp((*defel).defname, c"receive".as_ptr()) == 0 {
            defelp = &raw mut receiveNameEl;
        } else if strcmp((*defel).defname, c"send".as_ptr()) == 0 {
            defelp = &raw mut sendNameEl;
        } else if strcmp((*defel).defname, c"typmod_in".as_ptr()) == 0 {
            defelp = &raw mut typmodinNameEl;
        } else if strcmp((*defel).defname, c"typmod_out".as_ptr()) == 0 {
            defelp = &raw mut typmodoutNameEl;
        } else if strcmp((*defel).defname, c"analyze".as_ptr()) == 0
            || strcmp((*defel).defname, c"analyse".as_ptr()) == 0
        {
            defelp = &raw mut analyzeNameEl;
        } else if strcmp((*defel).defname, c"subscript".as_ptr()) == 0 {
            defelp = &raw mut subscriptNameEl;
        } else if strcmp((*defel).defname, c"category".as_ptr()) == 0 {
            defelp = &raw mut categoryEl;
        } else if strcmp((*defel).defname, c"preferred".as_ptr()) == 0 {
            defelp = &raw mut preferredEl;
        } else if strcmp((*defel).defname, c"delimiter".as_ptr()) == 0 {
            defelp = &raw mut delimiterEl;
        } else if strcmp((*defel).defname, c"element".as_ptr()) == 0 {
            defelp = &raw mut elemTypeEl;
        } else if strcmp((*defel).defname, c"default".as_ptr()) == 0 {
            defelp = &raw mut defaultValueEl;
        } else if strcmp((*defel).defname, c"passedbyvalue".as_ptr()) == 0 {
            defelp = &raw mut byValueEl;
        } else if strcmp((*defel).defname, c"alignment".as_ptr()) == 0 {
            defelp = &raw mut alignmentEl;
        } else if strcmp((*defel).defname, c"storage".as_ptr()) == 0 {
            defelp = &raw mut storageEl;
        } else if strcmp((*defel).defname, c"collatable".as_ptr()) == 0 {
            defelp = &raw mut collatableEl;
        } else {
            /* WARNING, not ERROR, for historical backwards-compatibility */
            ereport!(
                WARNING,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("type attribute \"%s\" not recognized", (*defel).defname),
                parser_errposition(pstate, (*defel).location)
            );
            continue;
        }
        if !(*defelp).is_null() {
            errorConflictingDefElem(defel, pstate);
        }
        *defelp = defel;
    });

    /*
     * Now interpret the options; we do this separately so that LIKE can be
     * overridden by other options regardless of the ordering in the parameter
     * list.
     */
    if !likeTypeEl.is_null() {
        let likeType: Type;
        let likeForm: Form_pg_type;

        likeType = typenameType(pstate, defGetTypeName(likeTypeEl), null_mut());
        likeForm = GETSTRUCT(likeType) as Form_pg_type;
        internalLength = (*likeForm).typlen;
        byValue = (*likeForm).typbyval;
        alignment = (*likeForm).typalign;
        storage = (*likeForm).typstorage;
        ReleaseSysCache(likeType);
    }
    if !internalLengthEl.is_null() {
        internalLength = defGetTypeLength(internalLengthEl) as int16;
    }
    if !inputNameEl.is_null() {
        inputName = defGetQualifiedName(inputNameEl);
    }
    if !outputNameEl.is_null() {
        outputName = defGetQualifiedName(outputNameEl);
    }
    if !receiveNameEl.is_null() {
        receiveName = defGetQualifiedName(receiveNameEl);
    }
    if !sendNameEl.is_null() {
        sendName = defGetQualifiedName(sendNameEl);
    }
    if !typmodinNameEl.is_null() {
        typmodinName = defGetQualifiedName(typmodinNameEl);
    }
    if !typmodoutNameEl.is_null() {
        typmodoutName = defGetQualifiedName(typmodoutNameEl);
    }
    if !analyzeNameEl.is_null() {
        analyzeName = defGetQualifiedName(analyzeNameEl);
    }
    if !subscriptNameEl.is_null() {
        subscriptName = defGetQualifiedName(subscriptNameEl);
    }
    if !categoryEl.is_null() {
        let p: *mut c_char = defGetString(categoryEl);

        category = *p;
        /* restrict to non-control ASCII */
        if (category as c_int) < 32 || (category as c_int) > 126 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid type category \"%s\": must be simple ASCII", p)
            );
        }
    }
    if !preferredEl.is_null() {
        preferred = defGetBoolean(preferredEl);
    }
    if !delimiterEl.is_null() {
        let p: *mut c_char = defGetString(delimiterEl);

        delimiter = *p;
        /* XXX shouldn't we restrict the delimiter? */
    }
    if !elemTypeEl.is_null() {
        elemType = typenameTypeId(null_mut(), defGetTypeName(elemTypeEl));
        /* disallow arrays of pseudotypes */
        if get_typtype(elemType) == TYPTYPE_PSEUDO as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("array element type cannot be %s", format_type_be(elemType))
            );
        }
    }
    if !defaultValueEl.is_null() {
        defaultValue = defGetString(defaultValueEl);
    }
    if !byValueEl.is_null() {
        byValue = defGetBoolean(byValueEl);
    }
    if !alignmentEl.is_null() {
        let a: *mut c_char = defGetString(alignmentEl);

        /*
         * Note: if argument was an unquoted identifier, parser will have
         * applied translations to it, so be prepared to recognize translated
         * type names as well as the nominal form.
         */
        if pg_strcasecmp(a, c"double".as_ptr()) == 0
            || pg_strcasecmp(a, c"float8".as_ptr()) == 0
            || pg_strcasecmp(a, c"pg_catalog.float8".as_ptr()) == 0
        {
            alignment = TYPALIGN_DOUBLE as c_char;
        } else if pg_strcasecmp(a, c"int4".as_ptr()) == 0
            || pg_strcasecmp(a, c"pg_catalog.int4".as_ptr()) == 0
        {
            alignment = TYPALIGN_INT as c_char;
        } else if pg_strcasecmp(a, c"int2".as_ptr()) == 0
            || pg_strcasecmp(a, c"pg_catalog.int2".as_ptr()) == 0
        {
            alignment = TYPALIGN_SHORT as c_char;
        } else if pg_strcasecmp(a, c"char".as_ptr()) == 0
            || pg_strcasecmp(a, c"pg_catalog.bpchar".as_ptr()) == 0
        {
            alignment = TYPALIGN_CHAR as c_char;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("alignment \"%s\" not recognized", a)
            );
        }
    }
    if !storageEl.is_null() {
        let a: *mut c_char = defGetString(storageEl);

        if pg_strcasecmp(a, c"plain".as_ptr()) == 0 {
            storage = TYPSTORAGE_PLAIN as c_char;
        } else if pg_strcasecmp(a, c"external".as_ptr()) == 0 {
            storage = TYPSTORAGE_EXTERNAL as c_char;
        } else if pg_strcasecmp(a, c"extended".as_ptr()) == 0 {
            storage = TYPSTORAGE_EXTENDED as c_char;
        } else if pg_strcasecmp(a, c"main".as_ptr()) == 0 {
            storage = TYPSTORAGE_MAIN as c_char;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("storage \"%s\" not recognized", a)
            );
        }
    }
    if !collatableEl.is_null() {
        collation = if defGetBoolean(collatableEl) {
            DEFAULT_COLLATION_OID as Oid
        } else {
            InvalidOid
        };
    }

    /*
     * make sure we have our required definitions
     */
    if inputName == NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("type input function must be specified")
        );
    }
    if outputName == NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("type output function must be specified")
        );
    }

    if typmodinName == NIL && typmodoutName != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type modifier output function is useless without a type modifier input function"
            )
        );
    }

    /*
     * Convert I/O proc names to OIDs
     */
    inputOid = findTypeInputFunction(inputName, typoid);
    outputOid = findTypeOutputFunction(outputName, typoid);
    if !receiveName.is_null() {
        receiveOid = findTypeReceiveFunction(receiveName, typoid);
    }
    if !sendName.is_null() {
        sendOid = findTypeSendFunction(sendName, typoid);
    }

    /*
     * Convert typmodin/out function proc names to OIDs.
     */
    if !typmodinName.is_null() {
        typmodinOid = findTypeTypmodinFunction(typmodinName);
    }
    if !typmodoutName.is_null() {
        typmodoutOid = findTypeTypmodoutFunction(typmodoutName);
    }

    /*
     * Convert analysis function proc name to an OID. If no analysis function
     * is specified, we'll use zero to select the built-in default algorithm.
     */
    if !analyzeName.is_null() {
        analyzeOid = findTypeAnalyzeFunction(analyzeName, typoid);
    }

    /*
     * Likewise look up the subscripting function if any.  If it is not
     * specified, but a typelem is specified, allow that if
     * raw_array_subscript_handler can be used.  (This is for backwards
     * compatibility; maybe someday we should throw an error instead.)
     */
    if !subscriptName.is_null() {
        subscriptOid = findTypeSubscriptingFunction(subscriptName, typoid);
    } else if OidIsValid(elemType) {
        if internalLength > 0 && !byValue && get_typlen(elemType) > 0 {
            subscriptOid = F_RAW_ARRAY_SUBSCRIPT_HANDLER as Oid;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("element type cannot be specified without a subscripting function")
            );
        }
    }

    /*
     * Check permissions on functions.  We choose to require the creator/owner
     * of a type to also own the underlying functions.  Since creating a type
     * is tantamount to granting public execute access on the functions, the
     * minimum sane check would be for execute-with-grant-option.  But we
     * don't have a way to make the type go away if the grant option is
     * revoked, so ownership seems better.
     *
     * XXX For now, this is all unnecessary given the superuser check above.
     * If we ever relax that, these calls likely should be moved into
     * findTypeInputFunction et al, where they could be shared by AlterType.
     */
    /*
     * #ifdef NOT_USED
     *	if (inputOid && !object_ownercheck(ProcedureRelationId, inputOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(inputName));
     *	if (outputOid && !object_ownercheck(ProcedureRelationId, outputOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(outputName));
     *	if (receiveOid && !object_ownercheck(ProcedureRelationId, receiveOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(receiveName));
     *	if (sendOid && !object_ownercheck(ProcedureRelationId, sendOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(sendName));
     *	if (typmodinOid && !object_ownercheck(ProcedureRelationId, typmodinOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(typmodinName));
     *	if (typmodoutOid && !object_ownercheck(ProcedureRelationId, typmodoutOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(typmodoutName));
     *	if (analyzeOid && !object_ownercheck(ProcedureRelationId, analyzeOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(analyzeName));
     *	if (subscriptOid && !object_ownercheck(ProcedureRelationId, subscriptOid, GetUserId()))
     *		aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION,
     *					   NameListToString(subscriptName));
     * #endif
     */

    /*
     * OK, we're done checking, time to make the type.  We must assign the
     * array type OID ahead of calling TypeCreate, since the base type and
     * array type each refer to the other.
     */
    array_oid = AssignTypeArrayOid();

    /*
     * now have TypeCreate do all the real work.
     *
     * Note: the pg_type.oid is stored in user tables as array elements (base
     * types) in ArrayType and in composite types in DatumTupleFields.  This
     * oid must be preserved by binary upgrades.
     */
    address = TypeCreate(
        InvalidOid,             /* no predetermined type OID */
        typeName,               /* type name */
        typeNamespace,          /* namespace */
        InvalidOid,             /* relation oid (n/a here) */
        0,                      /* relation kind (ditto) */
        GetUserId(),            /* owner's ID */
        internalLength,         /* internal size */
        TYPTYPE_BASE as c_char, /* type-type (base type) */
        category,               /* type-category */
        preferred,              /* is it a preferred type? */
        delimiter,              /* array element delimiter */
        inputOid,               /* input procedure */
        outputOid,              /* output procedure */
        receiveOid,             /* receive procedure */
        sendOid,                /* send procedure */
        typmodinOid,            /* typmodin procedure */
        typmodoutOid,           /* typmodout procedure */
        analyzeOid,             /* analyze procedure */
        subscriptOid,           /* subscript procedure */
        elemType,               /* element type ID */
        false,                  /* this is not an implicit array type */
        array_oid,              /* array type we are about to create */
        InvalidOid,             /* base type ID (only for domains) */
        defaultValue,           /* default type value */
        null_mut(),             /* no binary form available */
        byValue,                /* passed by value */
        alignment,              /* required alignment */
        storage,                /* TOAST strategy */
        -1,                     /* typMod (Domains only) */
        0,                      /* Array Dimensions of typbasetype */
        false,                  /* Type NOT NULL */
        collation,              /* type's collation */
    );
    Assert!(typoid == address.objectId);

    /*
     * Create the array type that goes with it.
     */
    array_type = makeArrayTypeName(typeName, typeNamespace);

    /* alignment must be TYPALIGN_INT or TYPALIGN_DOUBLE for arrays */
    alignment = if alignment == TYPALIGN_DOUBLE as c_char {
        TYPALIGN_DOUBLE as c_char
    } else {
        TYPALIGN_INT as c_char
    };

    TypeCreate(
        array_oid,                        /* force assignment of this type OID */
        array_type,                       /* type name */
        typeNamespace,                    /* namespace */
        InvalidOid,                       /* relation oid (n/a here) */
        0,                                /* relation kind (ditto) */
        GetUserId(),                      /* owner's ID */
        -1,                               /* internal size (always varlena) */
        TYPTYPE_BASE as c_char,           /* type-type (base type) */
        TYPCATEGORY_ARRAY as c_char,      /* type-category (array) */
        false,                            /* array types are never preferred */
        delimiter,                        /* array element delimiter */
        F_ARRAY_IN as Oid,                /* input procedure */
        F_ARRAY_OUT as Oid,               /* output procedure */
        F_ARRAY_RECV as Oid,              /* receive procedure */
        F_ARRAY_SEND as Oid,              /* send procedure */
        typmodinOid,                      /* typmodin procedure */
        typmodoutOid,                     /* typmodout procedure */
        F_ARRAY_TYPANALYZE as Oid,        /* analyze procedure */
        F_ARRAY_SUBSCRIPT_HANDLER as Oid, /* array subscript procedure */
        typoid,                           /* element type ID */
        true,                             /* yes this is an array type */
        InvalidOid,                       /* no further array type */
        InvalidOid,                       /* base type ID */
        null(),                           /* never a default type value */
        null_mut(),                       /* binary default isn't sent either */
        false,                            /* never passed by value */
        alignment,                        /* see above */
        TYPSTORAGE_EXTENDED as c_char,    /* ARRAY is always toastable */
        -1,                               /* typMod (Domains only) */
        0,                                /* Array dimensions of typbasetype */
        false,                            /* Type NOT NULL */
        collation,                        /* type's collation */
    );

    pfree(array_type as *mut c_void);

    address
}

/*
 * Guts of type deletion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveTypeById(typeOid: Oid) {
    pg_func!(RemoveTypeById);
    let relation: Relation;
    let tup: HeapTuple;

    relation = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }

    CatalogTupleDelete(relation, &raw mut (*tup).t_self);

    /*
     * If it is an enum, delete the pg_enum entries too; we don't bother with
     * making dependency entries for those, so it has to be done "by hand"
     * here.
     */
    if (*(GETSTRUCT(tup) as Form_pg_type)).typtype == TYPTYPE_ENUM as c_char {
        EnumValuesDelete(typeOid);
    }

    /*
     * If it is a range type, delete the pg_range entry too; we don't bother
     * with making a dependency entry for that, so it has to be done "by hand"
     * here.
     */
    if (*(GETSTRUCT(tup) as Form_pg_type)).typtype == TYPTYPE_RANGE as c_char {
        RangeDelete(typeOid);
    }

    ReleaseSysCache(tup);

    table_close(relation, RowExclusiveLock);
}

/*
 * DefineDomain
 *		Registers a new domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineDomain(
    pstate: *mut ParseState,
    stmt: *mut CreateDomainStmt,
) -> ObjectAddress {
    pg_func!(DefineDomain);
    let mut domainName: *mut c_char = null_mut();
    let domainArrayName: *mut c_char;
    let domainNamespace: Oid;
    let mut aclresult: AclResult;
    let internalLength: int16;
    let inputProcedure: Oid;
    let outputProcedure: Oid;
    let receiveProcedure: Oid;
    let sendProcedure: Oid;
    let analyzeProcedure: Oid;
    let byValue: bool;
    let category: c_char;
    let delimiter: c_char;
    let mut alignment: c_char;
    let storage: c_char;
    let typtype: c_char;
    let mut datum: Datum;
    let mut isnull: bool = false;
    let mut defaultValue: *mut c_char = null_mut();
    let mut defaultValueBin: *mut c_char = null_mut();
    let mut saw_default: bool = false;
    let mut typNotNull: bool = false;
    let mut nullDefined: bool = false;
    let typNDims: int32 = list_length((*(*stmt).typeName).arrayBounds);
    let typeTup: HeapTuple;
    let schema: *mut List = (*stmt).constraints;
    let mut listptr: *mut ListCell;
    let basetypeoid: Oid;
    let old_type_oid: Oid;
    let domaincoll: Oid;
    let domainArrayOid: Oid;
    let baseType: Form_pg_type;
    let mut basetypeMod: int32 = 0;
    let baseColl: Oid;
    let address: ObjectAddress;

    /* Convert list of names to a name and namespace */
    domainNamespace = QualifiedNameGetCreationNamespace((*stmt).domainname, &raw mut domainName);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        domainNamespace,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            OBJECT_SCHEMA,
            get_namespace_name(domainNamespace),
        );
    }

    if InSecurityRestrictedOperation() && isAnyTempNamespace(domainNamespace) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "cannot create a type in a temporary schema within security-restricted operation"
            )
        );
    }

    /*
     * Check for collision with an existing type name.  If there is one and
     * it's an autogenerated array, we can rename it out of the way.
     */
    old_type_oid = GetSysCacheOid2(
        TYPENAMENSP,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum(domainName),
        ObjectIdGetDatum(domainNamespace),
    );
    if OidIsValid(old_type_oid) {
        if !moveArrayTypeName(old_type_oid, domainName, domainNamespace) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", domainName)
            );
        }
    }

    /*
     * Look up the base type.
     */
    typeTup = typenameType(pstate, (*stmt).typeName, &raw mut basetypeMod);
    baseType = GETSTRUCT(typeTup) as Form_pg_type;
    basetypeoid = (*baseType).oid;

    /*
     * Base type must be a plain base type, a composite type, another domain,
     * an enum or a range type.  Domains over pseudotypes would create a
     * security hole.  (It would be shorter to code this to just check for
     * pseudotypes; but it seems safer to call out the specific typtypes that
     * are supported, rather than assume that all future typtypes would be
     * automatically supported.)
     */
    typtype = (*baseType).typtype;
    if typtype != TYPTYPE_BASE as c_char
        && typtype != TYPTYPE_COMPOSITE as c_char
        && typtype != TYPTYPE_DOMAIN as c_char
        && typtype != TYPTYPE_ENUM as c_char
        && typtype != TYPTYPE_RANGE as c_char
        && typtype != TYPTYPE_MULTIRANGE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "\"%s\" is not a valid base type for a domain",
                TypeNameToString((*stmt).typeName)
            ),
            parser_errposition(pstate, (*(*stmt).typeName).location)
        );
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        basetypeoid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, basetypeoid);
    }

    /*
     * Collect the properties of the new domain.  Some are inherited from the
     * base type, some are not.  If you change any of this inheritance
     * behavior, be sure to update AlterTypeRecurse() to match!
     */

    /*
     * Identify the collation if any
     */
    baseColl = (*baseType).typcollation;
    if !(*stmt).collClause.is_null() {
        domaincoll = get_collation_oid((*(*stmt).collClause).collname, false);
    } else {
        domaincoll = baseColl;
    }

    /* Complain if COLLATE is applied to an uncollatable type */
    if OidIsValid(domaincoll) && !OidIsValid(baseColl) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "collations are not supported by type %s",
                format_type_be(basetypeoid)
            ),
            parser_errposition(pstate, (*(*stmt).typeName).location)
        );
    }

    /* passed by value */
    byValue = (*baseType).typbyval;

    /* Required Alignment */
    alignment = (*baseType).typalign;

    /* TOAST Strategy */
    storage = (*baseType).typstorage;

    /* Storage Length */
    internalLength = (*baseType).typlen;

    /* Type Category */
    category = (*baseType).typcategory;

    /* Array element Delimiter */
    delimiter = (*baseType).typdelim;

    /* I/O Functions */
    inputProcedure = F_DOMAIN_IN as Oid;
    outputProcedure = (*baseType).typoutput;
    receiveProcedure = F_DOMAIN_RECV as Oid;
    sendProcedure = (*baseType).typsend;

    /* Domains never accept typmods, so no typmodin/typmodout needed */

    /* Analysis function */
    analyzeProcedure = (*baseType).typanalyze;

    /*
     * Domains don't need a subscript function, since they are not
     * subscriptable on their own.  If the base type is subscriptable, the
     * parser will reduce the type to the base type before subscripting.
     */

    /* Inherited default value */
    datum = SysCacheGetAttr(
        TYPEOID,
        typeTup,
        Anum_pg_type_typdefault as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        defaultValue = TextDatumGetCString(datum);
    }

    /* Inherited default binary value */
    datum = SysCacheGetAttr(
        TYPEOID,
        typeTup,
        Anum_pg_type_typdefaultbin as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        defaultValueBin = TextDatumGetCString(datum);
    }

    /*
     * Run through constraints manually to avoid the additional processing
     * conducted by DefineRelation() and friends.
     */
    foreach!(listptr, schema, {
        let constr: *mut Constraint = *lfirst(listptr) as *mut Constraint;

        if !IsA(constr, T_Constraint) {
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag(constr) as c_int
            );
        }
        match (*constr).contype {
            CONSTR_DEFAULT => {
                /*
                 * The inherited default value may be overridden by the user
                 * with the DEFAULT <expr> clause ... but only once.
                 */
                if saw_default {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("multiple default expressions"),
                        parser_errposition(pstate, (*constr).location)
                    );
                }
                saw_default = true;

                if !(*constr).raw_expr.is_null() {
                    let defaultExpr: *mut Node;

                    /*
                     * Cook the constr->raw_expr into an expression. Note:
                     * name is strictly for error message
                     */
                    defaultExpr = cookDefault(
                        pstate,
                        (*constr).raw_expr,
                        basetypeoid,
                        basetypeMod,
                        domainName,
                        0,
                    );

                    /*
                     * If the expression is just a NULL constant, we treat it
                     * like not having a default.
                     *
                     * Note that if the basetype is another domain, we'll see
                     * a CoerceToDomain expr here and not discard the default.
                     * This is critical because the domain default needs to be
                     * retained to override any default that the base domain
                     * might have.
                     */
                    if defaultExpr.is_null()
                        || (IsA(defaultExpr, T_Const) && (*(defaultExpr as *mut Const)).constisnull)
                    {
                        defaultValue = null_mut();
                        defaultValueBin = null_mut();
                    } else {
                        /*
                         * Expression must be stored as a nodeToString result,
                         * but we also require a valid textual representation
                         * (mainly to make life easier for pg_dump).
                         */
                        defaultValue = deparse_expression(defaultExpr, NIL, false, false);
                        defaultValueBin = nodeToString(defaultExpr as *const c_void);
                    }
                } else {
                    /* No default (can this still happen?) */
                    defaultValue = null_mut();
                    defaultValueBin = null_mut();
                }
            }

            CONSTR_NOTNULL => {
                if nullDefined {
                    if !typNotNull {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!("conflicting NULL/NOT NULL constraints"),
                            parser_errposition(pstate, (*constr).location)
                        );
                    }

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("redundant NOT NULL constraint definition"),
                        parser_errposition(pstate, (*constr).location)
                    );
                }
                if (*constr).is_no_inherit {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("not-null constraints for domains cannot be marked NO INHERIT"),
                        parser_errposition(pstate, (*constr).location)
                    );
                }
                typNotNull = true;
                nullDefined = true;
            }

            CONSTR_NULL => {
                if nullDefined && typNotNull {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("conflicting NULL/NOT NULL constraints"),
                        parser_errposition(pstate, (*constr).location)
                    );
                }
                typNotNull = false;
                nullDefined = true;
            }

            CONSTR_CHECK => {
                /*
                 * Check constraints are handled after domain creation, as
                 * they require the Oid of the domain; at this point we can
                 * only check that they're not marked NO INHERIT, because that
                 * would be bogus.
                 */
                if (*constr).is_no_inherit {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("check constraints for domains cannot be marked NO INHERIT"),
                        parser_errposition(pstate, (*constr).location)
                    );
                }
            }

            /*
             * All else are error cases
             */
            CONSTR_UNIQUE => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("unique constraints not possible for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            CONSTR_PRIMARY => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("primary key constraints not possible for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            CONSTR_EXCLUSION => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("exclusion constraints not possible for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            CONSTR_FOREIGN => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("foreign key constraints not possible for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            CONSTR_ATTR_DEFERRABLE
            | CONSTR_ATTR_NOT_DEFERRABLE
            | CONSTR_ATTR_DEFERRED
            | CONSTR_ATTR_IMMEDIATE => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("specifying constraint deferrability not supported for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            CONSTR_GENERATED | CONSTR_IDENTITY => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("specifying GENERATED not supported for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            CONSTR_ATTR_ENFORCED | CONSTR_ATTR_NOT_ENFORCED => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("specifying constraint enforceability not supported for domains"),
                    parser_errposition(pstate, (*constr).location)
                );
            }

            /* no default, to let compiler warn about missing case */
            _ => {}
        }
    });

    /*
     * The below call to TypeCreate() calls GenerateTypeDependencies(), which
     * adds the dependencies on types.  We are responsible for checking USAGE.
     */
    if !defaultValueBin.is_null() {
        CheckUsageOnTypesInExpr(stringToNode(defaultValueBin) as *mut Node, NIL, GetUserId());
    }

    /* Allocate OID for array type */
    domainArrayOid = AssignTypeArrayOid();

    /*
     * Have TypeCreate do all the real work.
     */
    address = TypeCreate(
        InvalidOid,               /* no predetermined type OID */
        domainName,               /* type name */
        domainNamespace,          /* namespace */
        InvalidOid,               /* relation oid (n/a here) */
        0,                        /* relation kind (ditto) */
        GetUserId(),              /* owner's ID */
        internalLength,           /* internal size */
        TYPTYPE_DOMAIN as c_char, /* type-type (domain type) */
        category,                 /* type-category */
        false,                    /* domain types are never preferred */
        delimiter,                /* array element delimiter */
        inputProcedure,           /* input procedure */
        outputProcedure,          /* output procedure */
        receiveProcedure,         /* receive procedure */
        sendProcedure,            /* send procedure */
        InvalidOid,               /* typmodin procedure - none */
        InvalidOid,               /* typmodout procedure - none */
        analyzeProcedure,         /* analyze procedure */
        InvalidOid,               /* subscript procedure - none */
        InvalidOid,               /* no array element type */
        false,                    /* this isn't an array */
        domainArrayOid,           /* array type we are about to create */
        basetypeoid,              /* base type ID */
        defaultValue,             /* default type value (text) */
        defaultValueBin,          /* default type value (binary) */
        byValue,                  /* passed by value */
        alignment,                /* required alignment */
        storage,                  /* TOAST strategy */
        basetypeMod,              /* typeMod value */
        typNDims,                 /* Array dimensions for base type */
        typNotNull,               /* Type NOT NULL */
        domaincoll,               /* type's collation */
    );

    /*
     * Create the array type that goes with it.
     */
    domainArrayName = makeArrayTypeName(domainName, domainNamespace);

    /* alignment must be TYPALIGN_INT or TYPALIGN_DOUBLE for arrays */
    alignment = if alignment == TYPALIGN_DOUBLE as c_char {
        TYPALIGN_DOUBLE as c_char
    } else {
        TYPALIGN_INT as c_char
    };

    TypeCreate(
        domainArrayOid,                   /* force assignment of this type OID */
        domainArrayName,                  /* type name */
        domainNamespace,                  /* namespace */
        InvalidOid,                       /* relation oid (n/a here) */
        0,                                /* relation kind (ditto) */
        GetUserId(),                      /* owner's ID */
        -1,                               /* internal size (always varlena) */
        TYPTYPE_BASE as c_char,           /* type-type (base type) */
        TYPCATEGORY_ARRAY as c_char,      /* type-category (array) */
        false,                            /* array types are never preferred */
        delimiter,                        /* array element delimiter */
        F_ARRAY_IN as Oid,                /* input procedure */
        F_ARRAY_OUT as Oid,               /* output procedure */
        F_ARRAY_RECV as Oid,              /* receive procedure */
        F_ARRAY_SEND as Oid,              /* send procedure */
        InvalidOid,                       /* typmodin procedure - none */
        InvalidOid,                       /* typmodout procedure - none */
        F_ARRAY_TYPANALYZE as Oid,        /* analyze procedure */
        F_ARRAY_SUBSCRIPT_HANDLER as Oid, /* array subscript procedure */
        address.objectId,                 /* element type ID */
        true,                             /* yes this is an array type */
        InvalidOid,                       /* no further array type */
        InvalidOid,                       /* base type ID */
        null(),                           /* never a default type value */
        null_mut(),                       /* binary default isn't sent either */
        false,                            /* never passed by value */
        alignment,                        /* see above */
        TYPSTORAGE_EXTENDED as c_char,    /* ARRAY is always toastable */
        -1,                               /* typMod (Domains only) */
        0,                                /* Array dimensions of typbasetype */
        false,                            /* Type NOT NULL */
        domaincoll,                       /* type's collation */
    );

    pfree(domainArrayName as *mut c_void);

    /*
     * Process constraints which refer to the domain ID returned by TypeCreate
     */
    foreach!(listptr, schema, {
        let constr: *mut Constraint = *lfirst(listptr) as *mut Constraint;

        /* it must be a Constraint, per check above */

        match (*constr).contype {
            CONSTR_CHECK => {
                domainAddCheckConstraint(
                    address.objectId,
                    domainNamespace,
                    basetypeoid,
                    basetypeMod,
                    constr,
                    domainName,
                    null_mut(),
                    false,
                );
            }

            CONSTR_NOTNULL => {
                domainAddNotNullConstraint(
                    address.objectId,
                    domainNamespace,
                    basetypeoid,
                    basetypeMod,
                    constr,
                    domainName,
                    null_mut(),
                );
            }

            /* Other constraint types were fully processed above */
            _ => {}
        }

        /* CCI so we can detect duplicate constraint names */
        CommandCounterIncrement();
    });

    /*
     * Now we can clean up.
     */
    ReleaseSysCache(typeTup);

    address
}

/*
 * DefineEnum
 *		Registers a new enum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineEnum(stmt: *mut CreateEnumStmt) -> ObjectAddress {
    pg_func!(DefineEnum);
    let mut enumName: *mut c_char = null_mut();
    let enumArrayName: *mut c_char;
    let enumNamespace: Oid;
    let aclresult: AclResult;
    let old_type_oid: Oid;
    let enumArrayOid: Oid;
    let enumTypeAddr: ObjectAddress;

    /* Convert list of names to a name and namespace */
    enumNamespace = QualifiedNameGetCreationNamespace((*stmt).typeName, &raw mut enumName);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        enumNamespace,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(enumNamespace));
    }

    if InSecurityRestrictedOperation() && isAnyTempNamespace(enumNamespace) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "cannot create a type in a temporary schema within security-restricted operation"
            )
        );
    }

    /*
     * Check for collision with an existing type name.  If there is one and
     * it's an autogenerated array, we can rename it out of the way.
     */
    old_type_oid = GetSysCacheOid2(
        TYPENAMENSP,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum(enumName),
        ObjectIdGetDatum(enumNamespace),
    );
    if OidIsValid(old_type_oid) {
        if !moveArrayTypeName(old_type_oid, enumName, enumNamespace) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", enumName)
            );
        }
    }

    /* Allocate OID for array type */
    enumArrayOid = AssignTypeArrayOid();

    /* Create the pg_type entry */
    enumTypeAddr = TypeCreate(
        InvalidOid,                 /* no predetermined type OID */
        enumName,                   /* type name */
        enumNamespace,              /* namespace */
        InvalidOid,                 /* relation oid (n/a here) */
        0,                          /* relation kind (ditto) */
        GetUserId(),                /* owner's ID */
        size_of::<Oid>() as int16,  /* internal size */
        TYPTYPE_ENUM as c_char,     /* type-type (enum type) */
        TYPCATEGORY_ENUM as c_char, /* type-category (enum type) */
        false,                      /* enum types are never preferred */
        DEFAULT_TYPDELIM as c_char, /* array element delimiter */
        F_ENUM_IN as Oid,           /* input procedure */
        F_ENUM_OUT as Oid,          /* output procedure */
        F_ENUM_RECV as Oid,         /* receive procedure */
        F_ENUM_SEND as Oid,         /* send procedure */
        InvalidOid,                 /* typmodin procedure - none */
        InvalidOid,                 /* typmodout procedure - none */
        InvalidOid,                 /* analyze procedure - default */
        InvalidOid,                 /* subscript procedure - none */
        InvalidOid,                 /* element type ID */
        false,                      /* this is not an array type */
        enumArrayOid,               /* array type we are about to create */
        InvalidOid,                 /* base type ID (only for domains) */
        null(),                     /* never a default type value */
        null_mut(),                 /* binary default isn't sent either */
        true,                       /* always passed by value */
        TYPALIGN_INT as c_char,     /* int alignment */
        TYPSTORAGE_PLAIN as c_char, /* TOAST strategy always plain */
        -1,                         /* typMod (Domains only) */
        0,                          /* Array dimensions of typbasetype */
        false,                      /* Type NOT NULL */
        InvalidOid,                 /* type's collation */
    );

    /* Enter the enum's values into pg_enum */
    EnumValuesCreate(enumTypeAddr.objectId, (*stmt).vals);

    /*
     * Create the array type that goes with it.
     */
    enumArrayName = makeArrayTypeName(enumName, enumNamespace);

    TypeCreate(
        enumArrayOid,                     /* force assignment of this type OID */
        enumArrayName,                    /* type name */
        enumNamespace,                    /* namespace */
        InvalidOid,                       /* relation oid (n/a here) */
        0,                                /* relation kind (ditto) */
        GetUserId(),                      /* owner's ID */
        -1,                               /* internal size (always varlena) */
        TYPTYPE_BASE as c_char,           /* type-type (base type) */
        TYPCATEGORY_ARRAY as c_char,      /* type-category (array) */
        false,                            /* array types are never preferred */
        DEFAULT_TYPDELIM as c_char,       /* array element delimiter */
        F_ARRAY_IN as Oid,                /* input procedure */
        F_ARRAY_OUT as Oid,               /* output procedure */
        F_ARRAY_RECV as Oid,              /* receive procedure */
        F_ARRAY_SEND as Oid,              /* send procedure */
        InvalidOid,                       /* typmodin procedure - none */
        InvalidOid,                       /* typmodout procedure - none */
        F_ARRAY_TYPANALYZE as Oid,        /* analyze procedure */
        F_ARRAY_SUBSCRIPT_HANDLER as Oid, /* array subscript procedure */
        enumTypeAddr.objectId,            /* element type ID */
        true,                             /* yes this is an array type */
        InvalidOid,                       /* no further array type */
        InvalidOid,                       /* base type ID */
        null(),                           /* never a default type value */
        null_mut(),                       /* binary default isn't sent either */
        false,                            /* never passed by value */
        TYPALIGN_INT as c_char,           /* enums have int align, so do their arrays */
        TYPSTORAGE_EXTENDED as c_char,    /* ARRAY is always toastable */
        -1,                               /* typMod (Domains only) */
        0,                                /* Array dimensions of typbasetype */
        false,                            /* Type NOT NULL */
        InvalidOid,                       /* type's collation */
    );

    pfree(enumArrayName as *mut c_void);

    enumTypeAddr
}

/*
 * AlterEnum
 *		Adds a new label to an existing enum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterEnum(stmt: *mut AlterEnumStmt) -> ObjectAddress {
    pg_func!(AlterEnum);
    let enum_type_oid: Oid;
    let typename: *mut TypeName;
    let tup: HeapTuple;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList((*stmt).typeName);
    enum_type_oid = typenameTypeId(null_mut(), typename);

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(enum_type_oid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", enum_type_oid);
    }

    /* Check it's an enum and check user has permission to ALTER the enum */
    checkEnumOwner(tup);

    ReleaseSysCache(tup);

    if !(*stmt).oldVal.is_null() {
        /* Rename an existing label */
        RenameEnumLabel(enum_type_oid, (*stmt).oldVal, (*stmt).newVal);
    } else {
        /* Add a new label */
        AddEnumLabel(
            enum_type_oid,
            (*stmt).newVal,
            (*stmt).newValNeighbor,
            (*stmt).newValIsAfter,
            (*stmt).skipIfNewValExists,
        );
    }

    InvokeObjectPostAlterHook(TypeRelationId as Oid, enum_type_oid, 0);

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, enum_type_oid);

    address
}

/*
 * checkEnumOwner
 *
 * Check that the type is actually an enum and that the current user
 * has permission to do ALTER TYPE on it.  Throw an error if not.
 */
unsafe fn checkEnumOwner(tup: HeapTuple) {
    pg_func!(checkEnumOwner);
    let typTup: Form_pg_type = GETSTRUCT(tup) as Form_pg_type;

    /* Check that this is actually an enum */
    if (*typTup).typtype != TYPTYPE_ENUM as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not an enum", format_type_be((*typTup).oid))
        );
    }

    /* Permission check: must own type */
    if !object_ownercheck(TypeRelationId as Oid, (*typTup).oid, GetUserId()) {
        aclcheck_error_type(ACLCHECK_NOT_OWNER, (*typTup).oid);
    }
}

/*
 * DefineRange
 *		Registers a new range type.
 *
 * Perhaps it might be worthwhile to set pg_type.typelem to the base type,
 * and likewise on multiranges to set it to the range type. But having a
 * non-zero typelem is treated elsewhere as a synonym for being an array,
 * and users might have queries with that same assumption.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineRange(
    pstate: *mut ParseState,
    stmt: *mut CreateRangeStmt,
) -> ObjectAddress {
    pg_func!(DefineRange);
    let mut typeName: *mut c_char = null_mut();
    let typeNamespace: Oid;
    let mut typoid: Oid;
    let rangeArrayName: *mut c_char;
    let mut multirangeTypeName: *mut c_char = null_mut();
    let multirangeArrayName: *mut c_char;
    let mut multirangeNamespace: Oid = InvalidOid;
    let rangeArrayOid: Oid;
    let multirangeOid: Oid;
    let multirangeArrayOid: Oid;
    let mut rangeSubtype: Oid = InvalidOid;
    let mut rangeSubOpclassName: *mut List = NIL;
    let mut rangeCollationName: *mut List = NIL;
    let mut rangeCanonicalName: *mut List = NIL;
    let mut rangeSubtypeDiffName: *mut List = NIL;
    let rangeSubOpclass: Oid;
    let rangeCollation: Oid;
    let rangeCanonical: regproc;
    let rangeSubtypeDiff: regproc;
    let mut subtyplen: int16 = 0;
    let mut subtypbyval: bool = false;
    let mut subtypalign: c_char = 0;
    let alignment: c_char;
    let mut aclresult: AclResult;
    let mut lc: *mut ListCell;
    let address: ObjectAddress;
    let mltrngaddress: ObjectAddress; /* PG_USED_FOR_ASSERTS_ONLY */
    let mut rangeConstruct2Oid: Oid = InvalidOid;
    let mut rangeConstruct3Oid: Oid = InvalidOid;
    let mut mltrngConstruct0Oid: Oid = InvalidOid;
    let mut mltrngConstruct1Oid: Oid = InvalidOid;
    let mut mltrngConstruct2Oid: Oid = InvalidOid;
    let castFuncOid: Oid;

    /* Convert list of names to a name and namespace */
    typeNamespace = QualifiedNameGetCreationNamespace((*stmt).typeName, &raw mut typeName);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        typeNamespace,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(typeNamespace));
    }

    if InSecurityRestrictedOperation() && isAnyTempNamespace(typeNamespace) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "cannot create a type in a temporary schema within security-restricted operation"
            )
        );
    }

    /*
     * Look to see if type already exists.
     */
    typoid = GetSysCacheOid2(
        TYPENAMENSP,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum(typeName),
        ObjectIdGetDatum(typeNamespace),
    );

    /*
     * If it's not a shell, see if it's an autogenerated array type, and if so
     * rename it out of the way.
     */
    if OidIsValid(typoid) && get_typisdefined(typoid) {
        if moveArrayTypeName(typoid, typeName, typeNamespace) {
            typoid = InvalidOid;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("type \"%s\" already exists", typeName)
            );
        }
    }

    /*
     * Unlike DefineType(), we don't insist on a shell type existing first, as
     * it's only needed if the user wants to specify a canonical function.
     */

    /* Extract the parameters from the parameter list */
    foreach!(lc, (*stmt).params, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*defel).defname, c"subtype".as_ptr()) == 0 {
            if OidIsValid(rangeSubtype) {
                errorConflictingDefElem(defel, pstate);
            }
            /* we can look up the subtype name immediately */
            rangeSubtype = typenameTypeId(null_mut(), defGetTypeName(defel));
        } else if strcmp((*defel).defname, c"subtype_opclass".as_ptr()) == 0 {
            if rangeSubOpclassName != NIL {
                errorConflictingDefElem(defel, pstate);
            }
            rangeSubOpclassName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"collation".as_ptr()) == 0 {
            if rangeCollationName != NIL {
                errorConflictingDefElem(defel, pstate);
            }
            rangeCollationName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"canonical".as_ptr()) == 0 {
            if rangeCanonicalName != NIL {
                errorConflictingDefElem(defel, pstate);
            }
            rangeCanonicalName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"subtype_diff".as_ptr()) == 0 {
            if rangeSubtypeDiffName != NIL {
                errorConflictingDefElem(defel, pstate);
            }
            rangeSubtypeDiffName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"multirange_type_name".as_ptr()) == 0 {
            if !multirangeTypeName.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            /* we can look up the subtype name immediately */
            multirangeNamespace = QualifiedNameGetCreationNamespace(
                defGetQualifiedName(defel),
                &raw mut multirangeTypeName,
            );

            /* Check we have creation rights in target namespace */
            aclresult = object_aclcheck(
                NamespaceRelationId as Oid,
                multirangeNamespace,
                GetUserId(),
                ACL_CREATE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(
                    aclresult,
                    OBJECT_SCHEMA,
                    get_namespace_name(multirangeNamespace),
                );
            }

            if InSecurityRestrictedOperation() && isAnyTempNamespace(multirangeNamespace) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "cannot create a type in a temporary schema within security-restricted operation"
                    )
                );
            }
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("type attribute \"%s\" not recognized", (*defel).defname)
            );
        }
    });

    /* Must have a subtype */
    if !OidIsValid(rangeSubtype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("type attribute \"subtype\" is required")
        );
    }
    /* disallow ranges of pseudotypes */
    if get_typtype(rangeSubtype) == TYPTYPE_PSEUDO as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("range subtype cannot be %s", format_type_be(rangeSubtype))
        );
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        rangeSubtype,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, rangeSubtype);
    }

    /* Identify subopclass */
    rangeSubOpclass = findRangeSubOpclass(rangeSubOpclassName, rangeSubtype);

    /* Identify collation to use, if any */
    if type_is_collatable(rangeSubtype) {
        if rangeCollationName != NIL {
            rangeCollation = get_collation_oid(rangeCollationName, false);
        } else {
            rangeCollation = get_typcollation(rangeSubtype);
        }
    } else {
        if rangeCollationName != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("range collation specified but subtype does not support collation")
            );
        }
        rangeCollation = InvalidOid;
    }

    /* Identify support functions, if provided */
    if rangeCanonicalName != NIL {
        if !OidIsValid(typoid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cannot specify a canonical function without a pre-created shell type"),
                errhint!(
                    "Create the type as a shell type, then create its canonicalization function, then do a full CREATE TYPE."
                )
            );
        }
        rangeCanonical = findRangeCanonicalFunction(rangeCanonicalName, typoid);
    } else {
        rangeCanonical = InvalidOid;
    }

    if rangeSubtypeDiffName != NIL {
        rangeSubtypeDiff = findRangeSubtypeDiffFunction(rangeSubtypeDiffName, rangeSubtype);
    } else {
        rangeSubtypeDiff = InvalidOid;
    }

    get_typlenbyvalalign(
        rangeSubtype,
        &raw mut subtyplen,
        &raw mut subtypbyval,
        &raw mut subtypalign,
    );

    /* alignment must be TYPALIGN_INT or TYPALIGN_DOUBLE for ranges */
    alignment = if subtypalign == TYPALIGN_DOUBLE as c_char {
        TYPALIGN_DOUBLE as c_char
    } else {
        TYPALIGN_INT as c_char
    };

    /* Allocate OID for array type, its multirange, and its multirange array */
    rangeArrayOid = AssignTypeArrayOid();
    multirangeOid = AssignTypeMultirangeOid();
    multirangeArrayOid = AssignTypeMultirangeArrayOid();

    /* Create the pg_type entry */
    address = TypeCreate(
        InvalidOid,                    /* no predetermined type OID */
        typeName,                      /* type name */
        typeNamespace,                 /* namespace */
        InvalidOid,                    /* relation oid (n/a here) */
        0,                             /* relation kind (ditto) */
        GetUserId(),                   /* owner's ID */
        -1,                            /* internal size (always varlena) */
        TYPTYPE_RANGE as c_char,       /* type-type (range type) */
        TYPCATEGORY_RANGE as c_char,   /* type-category (range type) */
        false,                         /* range types are never preferred */
        DEFAULT_TYPDELIM as c_char,    /* array element delimiter */
        F_RANGE_IN as Oid,             /* input procedure */
        F_RANGE_OUT as Oid,            /* output procedure */
        F_RANGE_RECV as Oid,           /* receive procedure */
        F_RANGE_SEND as Oid,           /* send procedure */
        InvalidOid,                    /* typmodin procedure - none */
        InvalidOid,                    /* typmodout procedure - none */
        F_RANGE_TYPANALYZE as Oid,     /* analyze procedure */
        InvalidOid,                    /* subscript procedure - none */
        InvalidOid,                    /* element type ID - none */
        false,                         /* this is not an array type */
        rangeArrayOid,                 /* array type we are about to create */
        InvalidOid,                    /* base type ID (only for domains) */
        null(),                        /* never a default type value */
        null_mut(),                    /* no binary form available either */
        false,                         /* never passed by value */
        alignment,                     /* alignment */
        TYPSTORAGE_EXTENDED as c_char, /* TOAST strategy (always extended) */
        -1,                            /* typMod (Domains only) */
        0,                             /* Array dimensions of typbasetype */
        false,                         /* Type NOT NULL */
        InvalidOid,                    /* type's collation (ranges never have one) */
    );
    Assert!(typoid == InvalidOid || typoid == address.objectId);
    typoid = address.objectId;

    /* Create the multirange that goes with it */
    if !multirangeTypeName.is_null() {
        let old_typoid: Oid;

        /*
         * Look to see if multirange type already exists.
         */
        old_typoid = GetSysCacheOid2(
            TYPENAMENSP,
            Anum_pg_type_oid as AttrNumber,
            CStringGetDatum(multirangeTypeName),
            ObjectIdGetDatum(multirangeNamespace),
        );

        /*
         * If it's not a shell, see if it's an autogenerated array type, and
         * if so rename it out of the way.
         */
        if OidIsValid(old_typoid) && get_typisdefined(old_typoid) {
            if !moveArrayTypeName(old_typoid, multirangeTypeName, multirangeNamespace) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_OBJECT),
                    errmsg!("type \"%s\" already exists", multirangeTypeName)
                );
            }
        }
    } else {
        /* Generate multirange name automatically */
        multirangeNamespace = typeNamespace;
        multirangeTypeName = makeMultirangeTypeName(typeName, multirangeNamespace);
    }

    mltrngaddress = TypeCreate(
        multirangeOid,                  /* force assignment of this type OID */
        multirangeTypeName,             /* type name */
        multirangeNamespace,            /* namespace */
        InvalidOid,                     /* relation oid (n/a here) */
        0,                              /* relation kind (ditto) */
        GetUserId(),                    /* owner's ID */
        -1,                             /* internal size (always varlena) */
        TYPTYPE_MULTIRANGE as c_char,   /* type-type (multirange type) */
        TYPCATEGORY_RANGE as c_char,    /* type-category (range type) */
        false,                          /* multirange types are never preferred */
        DEFAULT_TYPDELIM as c_char,     /* array element delimiter */
        F_MULTIRANGE_IN as Oid,         /* input procedure */
        F_MULTIRANGE_OUT as Oid,        /* output procedure */
        F_MULTIRANGE_RECV as Oid,       /* receive procedure */
        F_MULTIRANGE_SEND as Oid,       /* send procedure */
        InvalidOid,                     /* typmodin procedure - none */
        InvalidOid,                     /* typmodout procedure - none */
        F_MULTIRANGE_TYPANALYZE as Oid, /* analyze procedure */
        InvalidOid,                     /* subscript procedure - none */
        InvalidOid,                     /* element type ID - none */
        false,                          /* this is not an array type */
        multirangeArrayOid,             /* array type we are about to create */
        InvalidOid,                     /* base type ID (only for domains) */
        null(),                         /* never a default type value */
        null_mut(),                     /* no binary form available either */
        false,                          /* never passed by value */
        alignment,                      /* alignment */
        b'x' as c_char,                 /* TOAST strategy (always extended) */
        -1,                             /* typMod (Domains only) */
        0,                              /* Array dimensions of typbasetype */
        false,                          /* Type NOT NULL */
        InvalidOid,                     /* type's collation (ranges never have one) */
    );
    Assert!(multirangeOid == mltrngaddress.objectId);

    /*
     * Create the array type that goes with it.
     */
    rangeArrayName = makeArrayTypeName(typeName, typeNamespace);

    TypeCreate(
        rangeArrayOid,                    /* force assignment of this type OID */
        rangeArrayName,                   /* type name */
        typeNamespace,                    /* namespace */
        InvalidOid,                       /* relation oid (n/a here) */
        0,                                /* relation kind (ditto) */
        GetUserId(),                      /* owner's ID */
        -1,                               /* internal size (always varlena) */
        TYPTYPE_BASE as c_char,           /* type-type (base type) */
        TYPCATEGORY_ARRAY as c_char,      /* type-category (array) */
        false,                            /* array types are never preferred */
        DEFAULT_TYPDELIM as c_char,       /* array element delimiter */
        F_ARRAY_IN as Oid,                /* input procedure */
        F_ARRAY_OUT as Oid,               /* output procedure */
        F_ARRAY_RECV as Oid,              /* receive procedure */
        F_ARRAY_SEND as Oid,              /* send procedure */
        InvalidOid,                       /* typmodin procedure - none */
        InvalidOid,                       /* typmodout procedure - none */
        F_ARRAY_TYPANALYZE as Oid,        /* analyze procedure */
        F_ARRAY_SUBSCRIPT_HANDLER as Oid, /* array subscript procedure */
        typoid,                           /* element type ID */
        true,                             /* yes this is an array type */
        InvalidOid,                       /* no further array type */
        InvalidOid,                       /* base type ID */
        null(),                           /* never a default type value */
        null_mut(),                       /* binary default isn't sent either */
        false,                            /* never passed by value */
        alignment,                        /* alignment - same as range's */
        TYPSTORAGE_EXTENDED as c_char,    /* ARRAY is always toastable */
        -1,                               /* typMod (Domains only) */
        0,                                /* Array dimensions of typbasetype */
        false,                            /* Type NOT NULL */
        InvalidOid,                       /* typcollation */
    );

    pfree(rangeArrayName as *mut c_void);

    /* Create the multirange's array type */

    multirangeArrayName = makeArrayTypeName(multirangeTypeName, typeNamespace);

    TypeCreate(
        multirangeArrayOid,               /* force assignment of this type OID */
        multirangeArrayName,              /* type name */
        multirangeNamespace,              /* namespace */
        InvalidOid,                       /* relation oid (n/a here) */
        0,                                /* relation kind (ditto) */
        GetUserId(),                      /* owner's ID */
        -1,                               /* internal size (always varlena) */
        TYPTYPE_BASE as c_char,           /* type-type (base type) */
        TYPCATEGORY_ARRAY as c_char,      /* type-category (array) */
        false,                            /* array types are never preferred */
        DEFAULT_TYPDELIM as c_char,       /* array element delimiter */
        F_ARRAY_IN as Oid,                /* input procedure */
        F_ARRAY_OUT as Oid,               /* output procedure */
        F_ARRAY_RECV as Oid,              /* receive procedure */
        F_ARRAY_SEND as Oid,              /* send procedure */
        InvalidOid,                       /* typmodin procedure - none */
        InvalidOid,                       /* typmodout procedure - none */
        F_ARRAY_TYPANALYZE as Oid,        /* analyze procedure */
        F_ARRAY_SUBSCRIPT_HANDLER as Oid, /* array subscript procedure */
        multirangeOid,                    /* element type ID */
        true,                             /* yes this is an array type */
        InvalidOid,                       /* no further array type */
        InvalidOid,                       /* base type ID */
        null(),                           /* never a default type value */
        null_mut(),                       /* binary default isn't sent either */
        false,                            /* never passed by value */
        alignment,                        /* alignment - same as range's */
        b'x' as c_char,                   /* ARRAY is always toastable */
        -1,                               /* typMod (Domains only) */
        0,                                /* Array dimensions of typbasetype */
        false,                            /* Type NOT NULL */
        InvalidOid,                       /* typcollation */
    );

    /* Ensure these new types are visible to ProcedureCreate */
    CommandCounterIncrement();

    /* And create the constructor functions for this range type */
    makeRangeConstructors(
        typeName,
        typeNamespace,
        typoid,
        rangeSubtype,
        &raw mut rangeConstruct2Oid,
        &raw mut rangeConstruct3Oid,
    );
    makeMultirangeConstructors(
        multirangeTypeName,
        typeNamespace,
        multirangeOid,
        typoid,
        rangeArrayOid,
        &raw mut mltrngConstruct0Oid,
        &raw mut mltrngConstruct1Oid,
        &raw mut mltrngConstruct2Oid,
    );
    castFuncOid = mltrngConstruct1Oid;

    /* Create the entry in pg_range */
    RangeCreate(
        typoid,
        rangeSubtype,
        rangeCollation,
        rangeSubOpclass,
        rangeCanonical,
        rangeSubtypeDiff,
        multirangeOid,
        rangeConstruct2Oid,
        rangeConstruct3Oid,
        mltrngConstruct0Oid,
        mltrngConstruct1Oid,
        mltrngConstruct2Oid,
    );

    /* Create cast from the range type to its multirange type */
    CastCreate(
        typoid,
        multirangeOid,
        castFuncOid,
        InvalidOid,
        InvalidOid,
        COERCION_CODE_EXPLICIT as c_char,
        COERCION_METHOD_FUNCTION as c_char,
        DEPENDENCY_INTERNAL,
    );

    pfree(multirangeArrayName as *mut c_void);

    address
}

/*
 * Because there may exist several range types over the same subtype, the
 * range type can't be uniquely determined from the subtype.  So it's
 * impossible to define a polymorphic constructor; we have to generate new
 * constructor functions explicitly for each range type.
 *
 * We actually define 2 functions, with 2 through 3 arguments.  This is just
 * to offer more convenience for the user.
 *
 * The OIDs of the created functions are returned through the pointer
 * arguments.
 */
unsafe fn makeRangeConstructors(
    name: *const c_char,
    namespace: Oid,
    rangeOid: Oid,
    subtype: Oid,
    rangeConstruct2_p: *mut Oid,
    rangeConstruct3_p: *mut Oid,
) {
    static prosrc: [&CStr; 2] = [c"range_constructor2", c"range_constructor3"];
    static pronargs: [c_int; 2] = [2, 3];

    let mut constructorArgTypes: [Oid; 3] = [0; 3];
    let mut myself: ObjectAddress;
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut i: c_int;

    constructorArgTypes[0] = subtype;
    constructorArgTypes[1] = subtype;
    constructorArgTypes[2] = TEXTOID as Oid;

    referenced.classId = TypeRelationId as Oid;
    referenced.objectId = rangeOid;
    referenced.objectSubId = 0;

    i = 0;
    while (i as usize) < prosrc.len() {
        let constructorArgTypesVector: *mut oidvector;

        constructorArgTypesVector =
            buildoidvector(constructorArgTypes.as_ptr(), pronargs[i as usize]);

        myself = ProcedureCreate(
            name,                             /* name: same as range type */
            namespace,                        /* namespace */
            false,                            /* replace */
            false,                            /* returns set */
            rangeOid,                         /* return type */
            BOOTSTRAP_SUPERUSERID as Oid,     /* proowner */
            INTERNALlanguageId as Oid,        /* language */
            F_FMGR_INTERNAL_VALIDATOR as Oid, /* language validator */
            prosrc[i as usize].as_ptr(),      /* prosrc */
            null(),                           /* probin */
            null_mut(),                       /* prosqlbody */
            PROKIND_FUNCTION as c_char,
            false,                             /* security_definer */
            false,                             /* leakproof */
            false,                             /* isStrict */
            PROVOLATILE_IMMUTABLE as c_char,   /* volatility */
            PROPARALLEL_SAFE as c_char,        /* parallel safety */
            constructorArgTypesVector,         /* parameterTypes */
            PointerGetDatum(null::<c_void>()), /* allParameterTypes */
            PointerGetDatum(null::<c_void>()), /* parameterModes */
            PointerGetDatum(null::<c_void>()), /* parameterNames */
            NIL,                               /* parameterDefaults */
            PointerGetDatum(null::<c_void>()), /* trftypes */
            NIL,                               /* trfoids */
            PointerGetDatum(null::<c_void>()), /* proconfig */
            InvalidOid,                        /* prosupport */
            1.0,                               /* procost */
            0.0,                               /* prorows */
        );

        /*
         * Make the constructors internally-dependent on the range type so
         * that they go away silently when the type is dropped.  Note that
         * pg_dump depends on this choice to avoid dumping the constructors.
         */
        recordDependencyOn(
            &raw const myself,
            &raw const referenced,
            DEPENDENCY_INTERNAL,
        );

        if pronargs[i as usize] == 2 {
            *rangeConstruct2_p = myself.objectId;
        } else if pronargs[i as usize] == 3 {
            *rangeConstruct3_p = myself.objectId;
        }
        i += 1;
    }
}

/*
 * We make a separate multirange constructor for each range type
 * so its name can include the base type, like range constructors do.
 * If we had an anyrangearray polymorphic type we could use it here,
 * but since each type has its own constructor name there's no need.
 *
 * The OIDs of the created functions are returned through the pointer
 * arguments.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn makeMultirangeConstructors(
    name: *const c_char,
    namespace: Oid,
    multirangeOid: Oid,
    rangeOid: Oid,
    rangeArrayOid: Oid,
    mltrngConstruct0_p: *mut Oid,
    mltrngConstruct1_p: *mut Oid,
    mltrngConstruct2_p: *mut Oid,
) {
    let mut myself: ObjectAddress;
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut argtypes: *mut oidvector;
    let mut allParamTypes: Datum;
    let allParameterTypes: *mut ArrayType;
    let mut paramModes: Datum;
    let parameterModes: *mut ArrayType;

    referenced.classId = TypeRelationId as Oid;
    referenced.objectId = multirangeOid;
    referenced.objectSubId = 0;

    /* 0-arg constructor - for empty multiranges */
    argtypes = buildoidvector(null(), 0);
    myself = ProcedureCreate(
        name, /* name: same as multirange type */
        namespace,
        false,                        /* replace */
        false,                        /* returns set */
        multirangeOid,                /* return type */
        BOOTSTRAP_SUPERUSERID as Oid, /* proowner */
        INTERNALlanguageId as Oid,    /* language */
        F_FMGR_INTERNAL_VALIDATOR as Oid,
        c"multirange_constructor0".as_ptr(), /* prosrc */
        null(),                              /* probin */
        null_mut(),                          /* prosqlbody */
        PROKIND_FUNCTION as c_char,
        false,                             /* security_definer */
        false,                             /* leakproof */
        true,                              /* isStrict */
        PROVOLATILE_IMMUTABLE as c_char,   /* volatility */
        PROPARALLEL_SAFE as c_char,        /* parallel safety */
        argtypes,                          /* parameterTypes */
        PointerGetDatum(null::<c_void>()), /* allParameterTypes */
        PointerGetDatum(null::<c_void>()), /* parameterModes */
        PointerGetDatum(null::<c_void>()), /* parameterNames */
        NIL,                               /* parameterDefaults */
        PointerGetDatum(null::<c_void>()), /* trftypes */
        NIL,                               /* trfoids */
        PointerGetDatum(null::<c_void>()), /* proconfig */
        InvalidOid,                        /* prosupport */
        1.0,                               /* procost */
        0.0,                               /* prorows */
    );

    /*
     * Make the constructor internally-dependent on the multirange type so
     * that they go away silently when the type is dropped.  Note that pg_dump
     * depends on this choice to avoid dumping the constructors.
     */
    recordDependencyOn(
        &raw const myself,
        &raw const referenced,
        DEPENDENCY_INTERNAL,
    );
    *mltrngConstruct0_p = myself.objectId;
    pfree(argtypes as *mut c_void);

    /*
     * 1-arg constructor - for casts
     *
     * In theory we shouldn't need both this and the vararg (n-arg)
     * constructor, but having a separate 1-arg function lets us define casts
     * against it.
     */
    argtypes = buildoidvector(&raw const rangeOid, 1);
    myself = ProcedureCreate(
        name, /* name: same as multirange type */
        namespace,
        false,                        /* replace */
        false,                        /* returns set */
        multirangeOid,                /* return type */
        BOOTSTRAP_SUPERUSERID as Oid, /* proowner */
        INTERNALlanguageId as Oid,    /* language */
        F_FMGR_INTERNAL_VALIDATOR as Oid,
        c"multirange_constructor1".as_ptr(), /* prosrc */
        null(),                              /* probin */
        null_mut(),                          /* prosqlbody */
        PROKIND_FUNCTION as c_char,
        false,                             /* security_definer */
        false,                             /* leakproof */
        true,                              /* isStrict */
        PROVOLATILE_IMMUTABLE as c_char,   /* volatility */
        PROPARALLEL_SAFE as c_char,        /* parallel safety */
        argtypes,                          /* parameterTypes */
        PointerGetDatum(null::<c_void>()), /* allParameterTypes */
        PointerGetDatum(null::<c_void>()), /* parameterModes */
        PointerGetDatum(null::<c_void>()), /* parameterNames */
        NIL,                               /* parameterDefaults */
        PointerGetDatum(null::<c_void>()), /* trftypes */
        NIL,                               /* trfoids */
        PointerGetDatum(null::<c_void>()), /* proconfig */
        InvalidOid,                        /* prosupport */
        1.0,                               /* procost */
        0.0,                               /* prorows */
    );
    /* ditto */
    recordDependencyOn(
        &raw const myself,
        &raw const referenced,
        DEPENDENCY_INTERNAL,
    );
    *mltrngConstruct1_p = myself.objectId;
    pfree(argtypes as *mut c_void);

    /* n-arg constructor - vararg */
    argtypes = buildoidvector(&raw const rangeArrayOid, 1);
    allParamTypes = ObjectIdGetDatum(rangeArrayOid);
    allParameterTypes = construct_array_builtin(&raw mut allParamTypes, 1, OIDOID as Oid);
    paramModes = CharGetDatum(FUNC_PARAM_VARIADIC as c_char);
    parameterModes = construct_array_builtin(&raw mut paramModes, 1, CHAROID as Oid);
    myself = ProcedureCreate(
        name, /* name: same as multirange type */
        namespace,
        false,                        /* replace */
        false,                        /* returns set */
        multirangeOid,                /* return type */
        BOOTSTRAP_SUPERUSERID as Oid, /* proowner */
        INTERNALlanguageId as Oid,    /* language */
        F_FMGR_INTERNAL_VALIDATOR as Oid,
        c"multirange_constructor2".as_ptr(), /* prosrc */
        null(),                              /* probin */
        null_mut(),                          /* prosqlbody */
        PROKIND_FUNCTION as c_char,
        false,                              /* security_definer */
        false,                              /* leakproof */
        true,                               /* isStrict */
        PROVOLATILE_IMMUTABLE as c_char,    /* volatility */
        PROPARALLEL_SAFE as c_char,         /* parallel safety */
        argtypes,                           /* parameterTypes */
        PointerGetDatum(allParameterTypes), /* allParameterTypes */
        PointerGetDatum(parameterModes),    /* parameterModes */
        PointerGetDatum(null::<c_void>()),  /* parameterNames */
        NIL,                                /* parameterDefaults */
        PointerGetDatum(null::<c_void>()),  /* trftypes */
        NIL,                                /* trfoids */
        PointerGetDatum(null::<c_void>()),  /* proconfig */
        InvalidOid,                         /* prosupport */
        1.0,                                /* procost */
        0.0,                                /* prorows */
    );
    /* ditto */
    recordDependencyOn(
        &raw const myself,
        &raw const referenced,
        DEPENDENCY_INTERNAL,
    );
    *mltrngConstruct2_p = myself.objectId;
    pfree(argtypes as *mut c_void);
    pfree(allParameterTypes as *mut c_void);
    pfree(parameterModes as *mut c_void);
}

/*
 * Find suitable I/O and other support functions for a type.
 *
 * typeOid is the type's OID (which will already exist, if only as a shell
 * type).
 */

unsafe fn findTypeInputFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findTypeInputFunction);
    let mut argList: [Oid; 3] = [0; 3];
    let mut procOid: Oid;
    let procOid2: Oid;

    /*
     * Input functions can take a single argument of type CSTRING, or three
     * arguments (string, typioparam OID, typmod).  Whine about ambiguity if
     * both forms exist.
     */
    argList[0] = CSTRINGOID as Oid;
    argList[1] = OIDOID as Oid;
    argList[2] = INT4OID as Oid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    procOid2 = LookupFuncName(procname, 3, argList.as_ptr(), true);
    if OidIsValid(procOid) {
        if OidIsValid(procOid2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_AMBIGUOUS_FUNCTION),
                errmsg!(
                    "type input function %s has multiple matches",
                    NameListToString(procname)
                )
            );
        }
    } else {
        procOid = procOid2;
        /* If not found, reference the 1-argument signature in error msg */
        if !OidIsValid(procOid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "function %s does not exist",
                    func_signature_string(procname, 1, NIL, argList.as_ptr())
                )
            );
        }
    }

    /* Input functions must return the target type. */
    if get_func_rettype(procOid) != typeOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type input function %s must return type %s",
                NameListToString(procname),
                format_type_be(typeOid)
            )
        );
    }

    /*
     * Print warnings if any of the type's I/O functions are marked volatile.
     * There is a general assumption that I/O functions are stable or
     * immutable; this allows us for example to mark record_in/record_out
     * stable rather than volatile.  Ideally we would throw errors not just
     * warnings here; but since this check is new as of 9.5, and since the
     * volatility marking might be just an error-of-omission and not a true
     * indication of how the function behaves, we'll let it pass as a warning
     * for now.
     */
    if func_volatile(procOid) == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type input function %s should not be volatile",
                NameListToString(procname)
            )
        );
    }

    procOid
}

unsafe fn findTypeOutputFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findTypeOutputFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;

    /*
     * Output functions always take a single argument of the type and return
     * cstring.
     */
    argList[0] = typeOid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != CSTRINGOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type output function %s must return type %s",
                NameListToString(procname),
                c"cstring".as_ptr()
            )
        );
    }

    /* Just a warning for now, per comments in findTypeInputFunction */
    if func_volatile(procOid) == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type output function %s should not be volatile",
                NameListToString(procname)
            )
        );
    }

    procOid
}

unsafe fn findTypeReceiveFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findTypeReceiveFunction);
    let mut argList: [Oid; 3] = [0; 3];
    let mut procOid: Oid;
    let procOid2: Oid;

    /*
     * Receive functions can take a single argument of type INTERNAL, or three
     * arguments (internal, typioparam OID, typmod).  Whine about ambiguity if
     * both forms exist.
     */
    argList[0] = INTERNALOID as Oid;
    argList[1] = OIDOID as Oid;
    argList[2] = INT4OID as Oid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    procOid2 = LookupFuncName(procname, 3, argList.as_ptr(), true);
    if OidIsValid(procOid) {
        if OidIsValid(procOid2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_AMBIGUOUS_FUNCTION),
                errmsg!(
                    "type receive function %s has multiple matches",
                    NameListToString(procname)
                )
            );
        }
    } else {
        procOid = procOid2;
        /* If not found, reference the 1-argument signature in error msg */
        if !OidIsValid(procOid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "function %s does not exist",
                    func_signature_string(procname, 1, NIL, argList.as_ptr())
                )
            );
        }
    }

    /* Receive functions must return the target type. */
    if get_func_rettype(procOid) != typeOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type receive function %s must return type %s",
                NameListToString(procname),
                format_type_be(typeOid)
            )
        );
    }

    /* Just a warning for now, per comments in findTypeInputFunction */
    if func_volatile(procOid) == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type receive function %s should not be volatile",
                NameListToString(procname)
            )
        );
    }

    procOid
}

unsafe fn findTypeSendFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findTypeSendFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;

    /*
     * Send functions always take a single argument of the type and return
     * bytea.
     */
    argList[0] = typeOid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != BYTEAOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type send function %s must return type %s",
                NameListToString(procname),
                c"bytea".as_ptr()
            )
        );
    }

    /* Just a warning for now, per comments in findTypeInputFunction */
    if func_volatile(procOid) == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type send function %s should not be volatile",
                NameListToString(procname)
            )
        );
    }

    procOid
}

unsafe fn findTypeTypmodinFunction(procname: *mut List) -> Oid {
    pg_func!(findTypeTypmodinFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;

    /*
     * typmodin functions always take one cstring[] argument and return int4.
     */
    argList[0] = CSTRINGARRAYOID as Oid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != INT4OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "typmod_in function %s must return type %s",
                NameListToString(procname),
                c"integer".as_ptr()
            )
        );
    }

    /* Just a warning for now, per comments in findTypeInputFunction */
    if func_volatile(procOid) == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type modifier input function %s should not be volatile",
                NameListToString(procname)
            )
        );
    }

    procOid
}

unsafe fn findTypeTypmodoutFunction(procname: *mut List) -> Oid {
    pg_func!(findTypeTypmodoutFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;

    /*
     * typmodout functions always take one int4 argument and return cstring.
     */
    argList[0] = INT4OID as Oid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != CSTRINGOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "typmod_out function %s must return type %s",
                NameListToString(procname),
                c"cstring".as_ptr()
            )
        );
    }

    /* Just a warning for now, per comments in findTypeInputFunction */
    if func_volatile(procOid) == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type modifier output function %s should not be volatile",
                NameListToString(procname)
            )
        );
    }

    procOid
}

#[allow(unused_variables)] /* typeOid is unused, as in the C */
unsafe fn findTypeAnalyzeFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findTypeAnalyzeFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;

    /*
     * Analyze functions always take one INTERNAL argument and return bool.
     */
    argList[0] = INTERNALOID as Oid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != BOOLOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type analyze function %s must return type %s",
                NameListToString(procname),
                c"boolean".as_ptr()
            )
        );
    }

    procOid
}

#[allow(unused_variables)] /* typeOid is unused, as in the C */
unsafe fn findTypeSubscriptingFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findTypeSubscriptingFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;

    /*
     * Subscripting support functions always take one INTERNAL argument and
     * return INTERNAL.  (The argument is not used, but we must have it to
     * maintain type safety.)
     */
    argList[0] = INTERNALOID as Oid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != INTERNALOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "type subscripting function %s must return type %s",
                NameListToString(procname),
                c"internal".as_ptr()
            )
        );
    }

    /*
     * We disallow array_subscript_handler() from being selected explicitly,
     * since that must only be applied to autogenerated array types.
     */
    if procOid == F_ARRAY_SUBSCRIPT_HANDLER as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "user-defined types cannot use subscripting function %s",
                NameListToString(procname)
            )
        );
    }

    procOid
}

/*
 * Find suitable support functions and opclasses for a range type.
 */

/*
 * Find named btree opclass for subtype, or default btree opclass if
 * opcname is NIL.
 */
unsafe fn findRangeSubOpclass(opcname: *mut List, subtype: Oid) -> Oid {
    pg_func!(findRangeSubOpclass);
    let opcid: Oid;
    let opInputType: Oid;

    if opcname != NIL {
        opcid = get_opclass_oid(BTREE_AM_OID as Oid, opcname, false);

        /*
         * Verify that the operator class accepts this datatype. Note we will
         * accept binary compatibility.
         */
        opInputType = get_opclass_input_type(opcid);
        if !IsBinaryCoercible(subtype, opInputType) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "operator class \"%s\" does not accept data type %s",
                    NameListToString(opcname),
                    format_type_be(subtype)
                )
            );
        }
    } else {
        opcid = GetDefaultOpClass(subtype, BTREE_AM_OID as Oid);
        if !OidIsValid(opcid) {
            /* We spell the error message identically to ResolveOpClass */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "data type %s has no default operator class for access method \"%s\"",
                    format_type_be(subtype),
                    c"btree".as_ptr()
                ),
                errhint!(
                    "You must specify an operator class for the range type or define a default operator class for the subtype."
                )
            );
        }
    }

    opcid
}

unsafe fn findRangeCanonicalFunction(procname: *mut List, typeOid: Oid) -> Oid {
    pg_func!(findRangeCanonicalFunction);
    let mut argList: [Oid; 1] = [0; 1];
    let procOid: Oid;
    let aclresult: AclResult;

    /*
     * Range canonical functions must take and return the range type, and must
     * be immutable.
     */
    argList[0] = typeOid;

    procOid = LookupFuncName(procname, 1, argList.as_ptr(), true);

    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != typeOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "range canonical function %s must return range type",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    if func_volatile(procOid) != PROVOLATILE_IMMUTABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "range canonical function %s must be immutable",
                func_signature_string(procname, 1, NIL, argList.as_ptr())
            )
        );
    }

    /* Also, range type's creator must have permission to call function */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        procOid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(procOid));
    }

    procOid
}

unsafe fn findRangeSubtypeDiffFunction(procname: *mut List, subtype: Oid) -> Oid {
    pg_func!(findRangeSubtypeDiffFunction);
    let mut argList: [Oid; 2] = [0; 2];
    let procOid: Oid;
    let aclresult: AclResult;

    /*
     * Range subtype diff functions must take two arguments of the subtype,
     * must return float8, and must be immutable.
     */
    argList[0] = subtype;
    argList[1] = subtype;

    procOid = LookupFuncName(procname, 2, argList.as_ptr(), true);

    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procname, 2, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != FLOAT8OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "range subtype diff function %s must return type %s",
                func_signature_string(procname, 2, NIL, argList.as_ptr()),
                c"double precision".as_ptr()
            )
        );
    }

    if func_volatile(procOid) != PROVOLATILE_IMMUTABLE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "range subtype diff function %s must be immutable",
                func_signature_string(procname, 2, NIL, argList.as_ptr())
            )
        );
    }

    /* Also, range type's creator must have permission to call function */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        procOid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(procOid));
    }

    procOid
}

/*
 *	AssignTypeArrayOid
 *
 *	Pre-assign the type's array OID for use in pg_type.typarray
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AssignTypeArrayOid() -> Oid {
    pg_func!(AssignTypeArrayOid);
    let type_array_oid: Oid;

    /* Use binary-upgrade override for pg_type.typarray? */
    if IsBinaryUpgrade {
        if !OidIsValid(binary_upgrade_next_array_pg_type_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_type array OID value not set when in binary upgrade mode")
            );
        }

        type_array_oid = binary_upgrade_next_array_pg_type_oid;
        binary_upgrade_next_array_pg_type_oid = InvalidOid;
    } else {
        let pg_type: Relation = table_open(TypeRelationId as Oid, AccessShareLock);

        type_array_oid = GetNewOidWithIndex(
            pg_type,
            TypeOidIndexId as Oid,
            Anum_pg_type_oid as AttrNumber,
        );
        table_close(pg_type, AccessShareLock);
    }

    type_array_oid
}

/*
 *	AssignTypeMultirangeOid
 *
 *	Pre-assign the range type's multirange OID for use in pg_type.oid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AssignTypeMultirangeOid() -> Oid {
    pg_func!(AssignTypeMultirangeOid);
    let type_multirange_oid: Oid;

    /* Use binary-upgrade override for pg_type.oid? */
    if IsBinaryUpgrade {
        if !OidIsValid(binary_upgrade_next_mrng_pg_type_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_type multirange OID value not set when in binary upgrade mode")
            );
        }

        type_multirange_oid = binary_upgrade_next_mrng_pg_type_oid;
        binary_upgrade_next_mrng_pg_type_oid = InvalidOid;
    } else {
        let pg_type: Relation = table_open(TypeRelationId as Oid, AccessShareLock);

        type_multirange_oid = GetNewOidWithIndex(
            pg_type,
            TypeOidIndexId as Oid,
            Anum_pg_type_oid as AttrNumber,
        );
        table_close(pg_type, AccessShareLock);
    }

    type_multirange_oid
}

/*
 *	AssignTypeMultirangeArrayOid
 *
 *	Pre-assign the range type's multirange array OID for use in pg_type.typarray
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AssignTypeMultirangeArrayOid() -> Oid {
    pg_func!(AssignTypeMultirangeArrayOid);
    let type_multirange_array_oid: Oid;

    /* Use binary-upgrade override for pg_type.oid? */
    if IsBinaryUpgrade {
        if !OidIsValid(binary_upgrade_next_mrng_array_pg_type_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_type multirange array OID value not set when in binary upgrade mode")
            );
        }

        type_multirange_array_oid = binary_upgrade_next_mrng_array_pg_type_oid;
        binary_upgrade_next_mrng_array_pg_type_oid = InvalidOid;
    } else {
        let pg_type: Relation = table_open(TypeRelationId as Oid, AccessShareLock);

        type_multirange_array_oid = GetNewOidWithIndex(
            pg_type,
            TypeOidIndexId as Oid,
            Anum_pg_type_oid as AttrNumber,
        );
        table_close(pg_type, AccessShareLock);
    }

    type_multirange_array_oid
}

/*-------------------------------------------------------------------
 * DefineCompositeType
 *
 * Create a Composite Type relation.
 * `DefineRelation' does all the work, we just provide the correct
 * arguments!
 *
 * If the relation already exists, then 'DefineRelation' will abort
 * the xact...
 *
 * Return type is the new type's object address.
 *-------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCompositeType(
    typevar: *mut RangeVar,
    coldeflist: *mut List,
) -> ObjectAddress {
    pg_func!(DefineCompositeType);
    let createStmt: *mut CreateStmt = makeNode::<CreateStmt>(T_CreateStmt);
    let old_type_oid: Oid;
    let typeNamespace: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * now set the parameters for keys/inheritance etc. All of these are
     * uninteresting for composite types...
     */
    (*createStmt).relation = typevar;
    (*createStmt).tableElts = coldeflist;
    (*createStmt).inhRelations = NIL;
    (*createStmt).constraints = NIL;
    (*createStmt).options = NIL;
    (*createStmt).oncommit = ONCOMMIT_NOOP;
    (*createStmt).tablespacename = null_mut();
    (*createStmt).if_not_exists = false;

    /*
     * Check for collision with an existing type name. If there is one and
     * it's an autogenerated array, we can rename it out of the way.  This
     * check is here mainly to get a better error message about a "type"
     * instead of below about a "relation".
     */
    typeNamespace =
        RangeVarGetAndCheckCreationNamespace((*createStmt).relation, NoLock, null_mut());
    RangeVarAdjustRelationPersistence((*createStmt).relation, typeNamespace);
    old_type_oid = GetSysCacheOid2(
        TYPENAMENSP,
        Anum_pg_type_oid as AttrNumber,
        CStringGetDatum((*(*createStmt).relation).relname),
        ObjectIdGetDatum(typeNamespace),
    );
    if OidIsValid(old_type_oid) {
        if !moveArrayTypeName(
            old_type_oid,
            (*(*createStmt).relation).relname,
            typeNamespace,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "type \"%s\" already exists",
                    (*(*createStmt).relation).relname
                )
            );
        }
    }

    /*
     * Finally create the relation.  This also creates the type.
     */
    DefineRelation(
        createStmt,
        RELKIND_COMPOSITE_TYPE as c_char,
        InvalidOid,
        &raw mut address,
        null(),
    );

    address
}

/*
 * AlterDomainDefault
 *
 * Routine implementing ALTER DOMAIN SET/DROP DEFAULT statements.
 *
 * Returns ObjectAddress of the modified domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDomainDefault(
    names: *mut List,
    defaultRaw: *mut Node,
) -> ObjectAddress {
    pg_func!(AlterDomainDefault);
    let typename: *mut TypeName;
    let domainoid: Oid;
    let tup: HeapTuple;
    let pstate: *mut ParseState;
    let rel: Relation;
    let defaultValue: *mut c_char;
    let mut defaultExpr: *mut Node = null_mut(); /* NULL if no default specified */
    let mut new_record: [Datum; Natts_pg_type as usize] = [0; Natts_pg_type as usize];
    let mut new_record_nulls: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let mut new_record_repl: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let newtuple: HeapTuple;
    let typTup: Form_pg_type;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    domainoid = typenameTypeId(null_mut(), typename);

    /* Look up the domain in the type table */
    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(domainoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", domainoid);
    }
    typTup = GETSTRUCT(tup) as Form_pg_type;

    /* Check it's a domain and check user has permission for ALTER DOMAIN */
    checkDomainOwner(tup);

    /* Setup new tuple */

    /* Store the new default into the tuple */
    if !defaultRaw.is_null() {
        /* Create a dummy ParseState for transformExpr */
        pstate = make_parsestate(null_mut());

        /*
         * Cook the colDef->raw_expr into an expression. Note: Name is
         * strictly for error message
         */
        defaultExpr = cookDefault(
            pstate,
            defaultRaw,
            (*typTup).typbasetype,
            (*typTup).typtypmod,
            NameStr(&raw const (*typTup).typname),
            0,
        );

        /*
         * If the expression is just a NULL constant, we treat the command
         * like ALTER ... DROP DEFAULT.  (But see note for same test in
         * DefineDomain.)
         */
        if defaultExpr.is_null()
            || (IsA(defaultExpr, T_Const) && (*(defaultExpr as *mut Const)).constisnull)
        {
            /* Default is NULL, drop it */
            defaultExpr = null_mut();
            new_record_nulls[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
            new_record_repl[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
            new_record_nulls[(Anum_pg_type_typdefault - 1) as usize] = true;
            new_record_repl[(Anum_pg_type_typdefault - 1) as usize] = true;
        } else {
            /*
             * The below call to GenerateTypeDependencies() creates the
             * dependencies on types.  We are responsible for checking USAGE.
             */
            CheckUsageOnTypesInExpr(defaultExpr, NIL, GetUserId());

            /*
             * Expression must be stored as a nodeToString result, but we also
             * require a valid textual representation (mainly to make life
             * easier for pg_dump).
             */
            defaultValue = deparse_expression(defaultExpr, NIL, false, false);

            /*
             * Form an updated tuple with the new default and write it back.
             */
            new_record[(Anum_pg_type_typdefaultbin - 1) as usize] =
                CStringGetTextDatum(nodeToString(defaultExpr as *const c_void));

            new_record_repl[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
            new_record[(Anum_pg_type_typdefault - 1) as usize] = CStringGetTextDatum(defaultValue);
            new_record_repl[(Anum_pg_type_typdefault - 1) as usize] = true;
        }
    } else {
        /* ALTER ... DROP DEFAULT */
        new_record_nulls[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
        new_record_repl[(Anum_pg_type_typdefaultbin - 1) as usize] = true;
        new_record_nulls[(Anum_pg_type_typdefault - 1) as usize] = true;
        new_record_repl[(Anum_pg_type_typdefault - 1) as usize] = true;
    }

    newtuple = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        new_record.as_ptr(),
        new_record_nulls.as_ptr(),
        new_record_repl.as_ptr(),
    );

    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, newtuple);

    /* Rebuild dependencies */
    GenerateTypeDependencies(
        newtuple,
        rel,
        defaultExpr,
        null_mut(), /* don't have typacl handy */
        0,          /* relation kind is n/a */
        false,      /* a domain isn't an implicit array */
        false,      /* nor is it any kind of dependent type */
        false,      /* don't touch extension membership */
        true,       /* We do need to rebuild dependencies */
    );

    InvokeObjectPostAlterHook(TypeRelationId as Oid, domainoid, 0);

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, domainoid);

    /* Clean up */
    table_close(rel, RowExclusiveLock);
    heap_freetuple(newtuple);

    address
}

/*
 * AlterDomainNotNull
 *
 * Routine implementing ALTER DOMAIN SET/DROP NOT NULL statements.
 *
 * Returns ObjectAddress of the modified domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDomainNotNull(names: *mut List, notNull: bool) -> ObjectAddress {
    pg_func!(AlterDomainNotNull);
    let typename: *mut TypeName;
    let domainoid: Oid;
    let typrel: Relation;
    let tup: HeapTuple;
    let typTup: Form_pg_type;
    let mut address: ObjectAddress = InvalidObjectAddress;

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    domainoid = typenameTypeId(null_mut(), typename);

    /* Look up the domain in the type table */
    typrel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(domainoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", domainoid);
    }
    typTup = GETSTRUCT(tup) as Form_pg_type;

    /* Check it's a domain and check user has permission for ALTER DOMAIN */
    checkDomainOwner(tup);

    /* Is the domain already set to the desired constraint? */
    if (*typTup).typnotnull == notNull {
        table_close(typrel, RowExclusiveLock);
        return address;
    }

    if notNull {
        let constr: *mut Constraint;

        constr = makeNode::<Constraint>(T_Constraint);
        (*constr).contype = CONSTR_NOTNULL;
        (*constr).initially_valid = true;
        (*constr).location = -1;

        domainAddNotNullConstraint(
            domainoid,
            (*typTup).typnamespace,
            (*typTup).typbasetype,
            (*typTup).typtypmod,
            constr,
            NameStr(&raw const (*typTup).typname),
            null_mut(),
        );

        validateDomainNotNullConstraint(domainoid);
    } else {
        let conTup: HeapTuple;
        /* uninitialized in the C */
        let mut conobj: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        conTup = findDomainNotNullConstraint(domainoid);
        if conTup.is_null() {
            elog!(
                ERROR,
                "could not find not-null constraint on domain \"%s\"",
                NameStr(&raw const (*typTup).typname)
            );
        }

        ObjectAddressSet(
            &raw mut conobj,
            ConstraintRelationId as Oid,
            (*(GETSTRUCT(conTup) as Form_pg_constraint)).oid,
        );
        performDeletion(&raw const conobj, DROP_RESTRICT, 0);
    }

    /*
     * Okay to update pg_type row.  We can scribble on typTup because it's a
     * copy.
     */
    (*typTup).typnotnull = notNull;

    CatalogTupleUpdate(typrel, &raw mut (*tup).t_self, tup);

    InvokeObjectPostAlterHook(TypeRelationId as Oid, domainoid, 0);

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, domainoid);

    /* Clean up */
    heap_freetuple(tup);
    table_close(typrel, RowExclusiveLock);

    address
}

/*
 * AlterDomainDropConstraint
 *
 * Implements the ALTER DOMAIN DROP CONSTRAINT statement
 *
 * Returns ObjectAddress of the modified domain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDomainDropConstraint(
    names: *mut List,
    constrName: *const c_char,
    behavior: DropBehavior,
    missing_ok: bool,
) -> ObjectAddress {
    pg_func!(AlterDomainDropConstraint);
    let typename: *mut TypeName;
    let domainoid: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    let conrel: Relation;
    let conscan: SysScanDesc;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let contup: HeapTuple;
    let mut found: bool = false;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    domainoid = typenameTypeId(null_mut(), typename);

    /* Look up the domain in the type table */
    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(domainoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", domainoid);
    }

    /* Check it's a domain and check user has permission for ALTER DOMAIN */
    checkDomainOwner(tup);

    /* Grab an appropriate lock on the pg_constraint relation */
    conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    /* Find and remove the target constraint */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(domainoid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(constrName),
    );

    conscan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    contup = systable_getnext(conscan);
    if !contup.is_null() {
        let construct: Form_pg_constraint = GETSTRUCT(contup) as Form_pg_constraint;
        /* uninitialized in the C */
        let mut conobj: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        if (*construct).contype == CONSTRAINT_NOTNULL as c_char {
            (*(GETSTRUCT(tup) as Form_pg_type)).typnotnull = false;
            CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);
        }

        conobj.classId = ConstraintRelationId as Oid;
        conobj.objectId = (*construct).oid;
        conobj.objectSubId = 0;

        performDeletion(&raw const conobj, behavior, 0);
        found = true;
    }

    /* Clean up after the scan */
    systable_endscan(conscan);
    table_close(conrel, RowExclusiveLock);

    if !found {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "constraint \"%s\" of domain \"%s\" does not exist",
                    constrName,
                    TypeNameToString(typename)
                )
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "constraint \"%s\" of domain \"%s\" does not exist, skipping",
                    constrName,
                    TypeNameToString(typename)
                )
            );
        }
    }

    /*
     * We must send out an sinval message for the domain, to ensure that any
     * dependent plans get rebuilt.  Since this command doesn't change the
     * domain's pg_type row, that won't happen automatically; do it manually.
     */
    CacheInvalidateHeapTuple(rel, tup, null_mut());

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, domainoid);

    /* Clean up */
    table_close(rel, RowExclusiveLock);

    address
}

/*
 * AlterDomainAddConstraint
 *
 * Implements the ALTER DOMAIN .. ADD CONSTRAINT statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDomainAddConstraint(
    names: *mut List,
    newConstraint: *mut Node,
    constrAddr: *mut ObjectAddress,
    is_readd: bool,
) -> ObjectAddress {
    pg_func!(AlterDomainAddConstraint);
    let typename: *mut TypeName;
    let domainoid: Oid;
    let typrel: Relation;
    let tup: HeapTuple;
    let typTup: Form_pg_type;
    let constr: *mut Constraint;
    let ccbin: *mut c_char;
    let mut address: ObjectAddress = InvalidObjectAddress;

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    domainoid = typenameTypeId(null_mut(), typename);

    /* Look up the domain in the type table */
    typrel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(domainoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", domainoid);
    }
    typTup = GETSTRUCT(tup) as Form_pg_type;

    /* Check it's a domain and check user has permission for ALTER DOMAIN */
    checkDomainOwner(tup);

    if !IsA(newConstraint, T_Constraint) {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(newConstraint) as c_int
        );
    }

    constr = newConstraint as *mut Constraint;

    /* enforced by parser */
    Assert!((*constr).contype == CONSTR_CHECK || (*constr).contype == CONSTR_NOTNULL);

    if (*constr).contype == CONSTR_CHECK {
        /*
         * First, process the constraint expression and add an entry to
         * pg_constraint.
         */

        ccbin = domainAddCheckConstraint(
            domainoid,
            (*typTup).typnamespace,
            (*typTup).typbasetype,
            (*typTup).typtypmod,
            constr,
            NameStr(&raw const (*typTup).typname),
            constrAddr,
            is_readd,
        );

        /*
         * If requested to validate the constraint, test all values stored in
         * the attributes based on the domain the constraint is being added
         * to.
         */
        if !(*constr).skip_validation {
            validateDomainCheckConstraint(domainoid, ccbin);
        }

        /*
         * We must send out an sinval message for the domain, to ensure that
         * any dependent plans get rebuilt.  Since this command doesn't change
         * the domain's pg_type row, that won't happen automatically; do it
         * manually.
         */
        CacheInvalidateHeapTuple(typrel, tup, null_mut());
    } else if (*constr).contype == CONSTR_NOTNULL {
        /* Is the domain already set NOT NULL? */
        if (*typTup).typnotnull {
            table_close(typrel, RowExclusiveLock);
            return address;
        }
        domainAddNotNullConstraint(
            domainoid,
            (*typTup).typnamespace,
            (*typTup).typbasetype,
            (*typTup).typtypmod,
            constr,
            NameStr(&raw const (*typTup).typname),
            constrAddr,
        );

        if !(*constr).skip_validation {
            validateDomainNotNullConstraint(domainoid);
        }

        (*typTup).typnotnull = true;
        CatalogTupleUpdate(typrel, &raw mut (*tup).t_self, tup);
    }

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, domainoid);

    /* Clean up */
    table_close(typrel, RowExclusiveLock);

    address
}

/*
 * AlterDomainValidateConstraint
 *
 * Implements the ALTER DOMAIN .. VALIDATE CONSTRAINT statement.
 *
 * Return value is the address of the validated constraint.  If the constraint
 * was already validated, InvalidObjectAddress is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterDomainValidateConstraint(
    names: *mut List,
    constrName: *const c_char,
) -> ObjectAddress {
    pg_func!(AlterDomainValidateConstraint);
    let typename: *mut TypeName;
    let domainoid: Oid;
    let typrel: Relation;
    let conrel: Relation;
    let tup: HeapTuple;
    let con: Form_pg_constraint;
    let copy_con: Form_pg_constraint;
    let conbin: *mut c_char;
    let scan: SysScanDesc;
    let val: Datum;
    let tuple: HeapTuple;
    let copyTuple: HeapTuple;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let mut address: ObjectAddress = InvalidObjectAddress;

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    domainoid = typenameTypeId(null_mut(), typename);

    /* Look up the domain in the type table */
    typrel = table_open(TypeRelationId as Oid, AccessShareLock);

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(domainoid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", domainoid);
    }

    /* Check it's a domain and check user has permission for ALTER DOMAIN */
    checkDomainOwner(tup);

    /*
     * Find and check the target constraint
     */
    conrel = table_open(ConstraintRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(InvalidOid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_constraint_contypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(domainoid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_constraint_conname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(constrName),
    );

    scan = systable_beginscan(
        conrel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There can be at most one matching row */
    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "constraint \"%s\" of domain \"%s\" does not exist",
                constrName,
                TypeNameToString(typename)
            )
        );
    }

    con = GETSTRUCT(tuple) as Form_pg_constraint;
    if (*con).contype != CONSTRAINT_CHECK as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "constraint \"%s\" of domain \"%s\" is not a check constraint",
                constrName,
                TypeNameToString(typename)
            )
        );
    }

    if !(*con).convalidated {
        val = SysCacheGetAttrNotNull(CONSTROID, tuple, Anum_pg_constraint_conbin as AttrNumber);
        conbin = TextDatumGetCString(val);

        validateDomainCheckConstraint(domainoid, conbin);

        /*
         * Now update the catalog, while we have the door open.
         */
        copyTuple = heap_copytuple(tuple);
        copy_con = GETSTRUCT(copyTuple) as Form_pg_constraint;
        (*copy_con).convalidated = true;
        CatalogTupleUpdate(conrel, &raw mut (*copyTuple).t_self, copyTuple);

        InvokeObjectPostAlterHook(ConstraintRelationId as Oid, (*con).oid, 0);

        ObjectAddressSet(&raw mut address, TypeRelationId as Oid, domainoid);

        heap_freetuple(copyTuple);
    }

    systable_endscan(scan);

    table_close(typrel, AccessShareLock);
    table_close(conrel, RowExclusiveLock);

    ReleaseSysCache(tup);

    address
}

/*
 * Verify that all columns currently using the domain are not null.
 */
unsafe fn validateDomainNotNullConstraint(domainoid: Oid) {
    pg_func!(validateDomainNotNullConstraint);
    let rels: *mut List;
    let mut rt: *mut ListCell;

    /* Fetch relation list with attributes based on this domain */
    /* ShareLock is sufficient to prevent concurrent data changes */

    rels = get_rels_with_domain(domainoid, ShareLock);

    foreach!(rt, rels, {
        let rtc: *mut RelToCheck = *lfirst(rt) as *mut RelToCheck;
        let testrel: Relation = (*rtc).rel;
        let tupdesc: TupleDesc = RelationGetDescr(testrel);
        let slot: *mut TupleTableSlot;
        let scan: TableScanDesc;
        let snapshot: Snapshot;

        /* Scan all tuples in this relation */
        snapshot = RegisterSnapshot(GetLatestSnapshot());
        scan = table_beginscan(testrel, snapshot, 0, null_mut(), SO_NONE as uint32);
        slot = table_slot_create(testrel, null_mut());
        while table_scan_getnextslot(scan, ForwardScanDirection, slot) {
            let mut i: c_int;

            /* Test attributes that are of the domain */
            i = 0;
            while i < (*rtc).natts {
                /* i < natts <= the allocated length of atts */
                let attnum: c_int = *(*rtc).atts.offset(i as isize);
                /* attnum is a column number from 1 to the relation's natts */
                let attr: Form_pg_attribute = TupleDescAttr(tupdesc, attnum - 1);

                if slot_attisnull(slot, attnum) {
                    /*
                     * In principle the auxiliary information for this error
                     * should be errdatatype(), but errtablecol() seems
                     * considerably more useful in practice.  Since this code
                     * only executes in an ALTER DOMAIN command, the client
                     * should already know which domain is in question.
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NOT_NULL_VIOLATION),
                        errmsg!(
                            "column \"%s\" of table \"%s\" contains null values",
                            NameStr(&raw const (*attr).attname),
                            RelationGetRelationName(testrel)
                        ),
                        errtablecol(testrel, attnum)
                    );
                }
                i += 1;
            }
        }
        ExecDropSingleTupleTableSlot(slot);
        table_endscan(scan);
        UnregisterSnapshot(snapshot);

        /* Close each rel after processing, but keep lock */
        table_close(testrel, NoLock);
    });
}

/*
 * Verify that all columns currently using the domain satisfy the given check
 * constraint expression.
 */
unsafe fn validateDomainCheckConstraint(domainoid: Oid, ccbin: *const c_char) {
    pg_func!(validateDomainCheckConstraint);
    let expr: *mut Expr = stringToNode(ccbin) as *mut Expr;
    let rels: *mut List;
    let mut rt: *mut ListCell;
    let estate: *mut EState;
    let econtext: *mut ExprContext;
    let exprstate: *mut ExprState;

    /* Need an EState to run ExecEvalExpr */
    estate = CreateExecutorState();
    econtext = GetPerTupleExprContext(estate);

    /* build execution state for expr */
    exprstate = ExecPrepareExpr(expr, estate);

    /* Fetch relation list with attributes based on this domain */
    /* ShareLock is sufficient to prevent concurrent data changes */

    rels = get_rels_with_domain(domainoid, ShareLock);

    foreach!(rt, rels, {
        let rtc: *mut RelToCheck = *lfirst(rt) as *mut RelToCheck;
        let testrel: Relation = (*rtc).rel;
        let tupdesc: TupleDesc = RelationGetDescr(testrel);
        let slot: *mut TupleTableSlot;
        let scan: TableScanDesc;
        let snapshot: Snapshot;

        /* Scan all tuples in this relation */
        snapshot = RegisterSnapshot(GetLatestSnapshot());
        scan = table_beginscan(testrel, snapshot, 0, null_mut(), SO_NONE as uint32);
        slot = table_slot_create(testrel, null_mut());
        while table_scan_getnextslot(scan, ForwardScanDirection, slot) {
            let mut i: c_int;

            /* Test attributes that are of the domain */
            i = 0;
            while i < (*rtc).natts {
                /* i < natts <= the allocated length of atts */
                let attnum: c_int = *(*rtc).atts.offset(i as isize);
                let d: Datum;
                let mut isNull: bool = false;
                let conResult: Datum;

                d = slot_getattr(slot, attnum, &raw mut isNull);

                (*econtext).domainValue_datum = d;
                (*econtext).domainValue_isNull = isNull;

                conResult = ExecEvalExprSwitchContext(exprstate, econtext, &raw mut isNull);

                if !isNull && !DatumGetBool(conResult) {
                    /* attnum is a column number from 1 to the relation's natts */
                    let attr: Form_pg_attribute = TupleDescAttr(tupdesc, attnum - 1);

                    /*
                     * In principle the auxiliary information for this error
                     * should be errdomainconstraint(), but errtablecol()
                     * seems considerably more useful in practice.  Since this
                     * code only executes in an ALTER DOMAIN command, the
                     * client should already know which domain is in question,
                     * and which constraint too.
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_CHECK_VIOLATION),
                        errmsg!(
                            "column \"%s\" of table \"%s\" contains values that violate the new constraint",
                            NameStr(&raw const (*attr).attname),
                            RelationGetRelationName(testrel)
                        ),
                        errtablecol(testrel, attnum)
                    );
                }
                i += 1;
            }

            ResetExprContext(econtext);
        }
        ExecDropSingleTupleTableSlot(slot);
        table_endscan(scan);
        UnregisterSnapshot(snapshot);

        /* Hold relation lock till commit (XXX bad for concurrency) */
        table_close(testrel, NoLock);
    });

    FreeExecutorState(estate);
}

/*
 * get_rels_with_domain
 *
 * Fetch all relations / attributes which are using the domain
 *
 * The result is a list of RelToCheck structs, one for each distinct
 * relation, each containing one or more attribute numbers that are of
 * the domain type.  We have opened each rel and acquired the specified lock
 * type on it.
 *
 * We support nested domains by including attributes that are of derived
 * domain types.  Current callers do not need to distinguish between attributes
 * that are of exactly the given domain and those that are of derived domains.
 *
 * XXX this is completely broken because there is no way to lock the domain
 * to prevent columns from being added or dropped while our command runs.
 * We can partially protect against column drops by locking relations as we
 * come across them, but there is still a race condition (the window between
 * seeing a pg_depend entry and acquiring lock on the relation it references).
 * Also, holding locks on all these relations simultaneously creates a non-
 * trivial risk of deadlock.  We can minimize but not eliminate the deadlock
 * risk by using the weakest suitable lock (ShareLock for most callers).
 *
 * XXX the API for this is not sufficient to support checking domain values
 * that are inside container types, such as composite types, arrays, or
 * ranges.  Currently we just error out if a container type containing the
 * target domain is stored anywhere.
 *
 * Generally used for retrieving a list of tests when adding
 * new constraints to a domain.
 */
unsafe fn get_rels_with_domain(domainOid: Oid, lockmode: LOCKMODE) -> *mut List {
    let mut result: *mut List = NIL;
    let domainTypeName: *mut c_char = format_type_be(domainOid);
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let depScan: SysScanDesc;
    let mut depTup: HeapTuple;

    Assert!(lockmode != NoLock);

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /*
     * We scan pg_depend to find those things that depend on the domain. (We
     * assume we can ignore refobjsubid for a domain.)
     */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(TypeRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(domainOid),
    );

    depScan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        depTup = systable_getnext(depScan);
        if !HeapTupleIsValid(depTup) {
            break;
        }
        let pg_depend: Form_pg_depend = GETSTRUCT(depTup) as Form_pg_depend;
        let mut rtc: *mut RelToCheck = null_mut();
        let mut rellist: *mut ListCell;
        let pg_att: Form_pg_attribute;
        let mut ptr: c_int;

        /* Check for directly dependent types */
        if (*pg_depend).classid == TypeRelationId as Oid {
            if get_typtype((*pg_depend).objid) == TYPTYPE_DOMAIN as c_char {
                /*
                 * This is a sub-domain, so recursively add dependent columns
                 * to the output list.  This is a bit inefficient since we may
                 * fail to combine RelToCheck entries when attributes of the
                 * same rel have different derived domain types, but it's
                 * probably not worth improving.
                 */
                result = list_concat(result, get_rels_with_domain((*pg_depend).objid, lockmode));
            } else {
                /*
                 * Otherwise, it is some container type using the domain, so
                 * fail if there are any columns of this type.
                 */
                find_composite_type_dependencies((*pg_depend).objid, null_mut(), domainTypeName);
            }
            continue;
        }

        /* Else, ignore dependees that aren't user columns of relations */
        /* (we assume system columns are never of domain types) */
        if (*pg_depend).classid != RelationRelationId as Oid || (*pg_depend).objsubid <= 0 {
            continue;
        }

        /* See if we already have an entry for this relation */
        foreach!(rellist, result, {
            let rt: *mut RelToCheck = *lfirst(rellist) as *mut RelToCheck;

            if RelationGetRelid((*rt).rel) == (*pg_depend).objid {
                rtc = rt;
                break;
            }
        });

        if rtc.is_null() {
            /* First attribute found for this relation */
            let rel: Relation;

            /* Acquire requested lock on relation */
            rel = relation_open((*pg_depend).objid, lockmode);

            /*
             * Check to see if rowtype is stored anyplace as a composite-type
             * column; if so we have to fail, for now anyway.
             */
            if OidIsValid((*(*rel).rd_rel).reltype) {
                find_composite_type_dependencies(
                    (*(*rel).rd_rel).reltype,
                    null_mut(),
                    domainTypeName,
                );
            }

            /*
             * Otherwise, we can ignore relations except those with both
             * storage and user-chosen column types.
             *
             * XXX If an index-only scan could satisfy "col::some_domain" from
             * a suitable expression index, this should also check expression
             * index columns.
             */
            if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
                && (*(*rel).rd_rel).relkind != RELKIND_MATVIEW as c_char
            {
                relation_close(rel, lockmode);
                continue;
            }

            /* Build the RelToCheck entry with enough space for all atts */
            rtc = palloc_object::<RelToCheck>();
            (*rtc).rel = rel;
            (*rtc).natts = 0;
            (*rtc).atts = palloc_array::<c_int>(RelationGetNumberOfAttributes(rel) as Size);
            result = lappend(result, rtc as *mut c_void);
        }

        /*
         * Confirm column has not been dropped, and is of the expected type.
         * This defends against an ALTER DROP COLUMN occurring just before we
         * acquired lock ... but if the whole table were dropped, we'd still
         * have a problem.
         */
        if (*pg_depend).objsubid > RelationGetNumberOfAttributes((*rtc).rel) as int32 {
            continue;
        }
        /* objsubid is from 1 to the relation's natts here */
        pg_att = TupleDescAttr((*(*rtc).rel).rd_att, (*pg_depend).objsubid - 1);
        if (*pg_att).attisdropped || (*pg_att).atttypid != domainOid {
            continue;
        }

        /*
         * Okay, add column to result.  We store the columns in column-number
         * order; this is just a hack to improve predictability of regression
         * test output ...
         */
        Assert!((*rtc).natts < RelationGetNumberOfAttributes((*rtc).rel) as c_int);

        /* natts is below the relation's natts, the allocated length of atts */
        ptr = (*rtc).natts;
        (*rtc).natts += 1;
        while ptr > 0 && *(*rtc).atts.offset((ptr - 1) as isize) > (*pg_depend).objsubid {
            *(*rtc).atts.offset(ptr as isize) = *(*rtc).atts.offset((ptr - 1) as isize);
            ptr -= 1;
        }
        *(*rtc).atts.offset(ptr as isize) = (*pg_depend).objsubid;
    }

    systable_endscan(depScan);

    relation_close(depRel, AccessShareLock);

    result
}

/*
 * checkDomainOwner
 *
 * Check that the type is actually a domain and that the current user
 * has permission to do ALTER DOMAIN on it.  Throw an error if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkDomainOwner(tup: HeapTuple) {
    pg_func!(checkDomainOwner);
    let typTup: Form_pg_type = GETSTRUCT(tup) as Form_pg_type;

    /* Check that this is actually a domain */
    if (*typTup).typtype != TYPTYPE_DOMAIN as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not a domain", format_type_be((*typTup).oid))
        );
    }

    /* Permission check: must own type */
    if !object_ownercheck(TypeRelationId as Oid, (*typTup).oid, GetUserId()) {
        aclcheck_error_type(ACLCHECK_NOT_OWNER, (*typTup).oid);
    }
}

/*
 * domainAddCheckConstraint - code shared between CREATE and ALTER DOMAIN
 */
#[allow(clippy::too_many_arguments)]
unsafe fn domainAddCheckConstraint(
    domainOid: Oid,
    domainNamespace: Oid,
    baseTypeOid: Oid,
    typMod: c_int,
    constr: *mut Constraint,
    domainName: *const c_char,
    constrAddr: *mut ObjectAddress,
    is_readd: bool,
) -> *mut c_char {
    pg_func!(domainAddCheckConstraint);
    let mut expr: *mut Node;
    let ccbin: *mut c_char;
    let pstate: *mut ParseState;
    let domVal: *mut CoerceToDomainValue;
    let ccoid: Oid;

    Assert!((*constr).contype == CONSTR_CHECK);

    /*
     * Assign or validate constraint name
     */
    if !(*constr).conname.is_null() {
        if ConstraintNameIsUsed(CONSTRAINT_DOMAIN, domainOid, (*constr).conname) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "constraint \"%s\" for domain \"%s\" already exists",
                    (*constr).conname,
                    domainName
                )
            );
        }
    } else {
        (*constr).conname =
            ChooseConstraintName(domainName, null(), c"check".as_ptr(), domainNamespace, NIL);
    }

    /*
     * Convert the A_EXPR in raw_expr into an EXPR
     */
    pstate = make_parsestate(null_mut());

    /*
     * Set up a CoerceToDomainValue to represent the occurrence of VALUE in
     * the expression.  Note that it will appear to have the type of the base
     * type, not the domain.  This seems correct since within the check
     * expression, we should not assume the input value can be considered a
     * member of the domain.
     */
    domVal = makeNode::<CoerceToDomainValue>(T_CoerceToDomainValue);
    (*domVal).typeId = baseTypeOid;
    (*domVal).typeMod = typMod;
    (*domVal).collation = get_typcollation(baseTypeOid);
    (*domVal).location = -1; /* will be set when/if used */

    (*pstate).p_pre_columnref_hook = Some(replace_domain_constraint_value);
    (*pstate).p_ref_hook_state = domVal as *mut c_void;

    expr = transformExpr(pstate, (*constr).raw_expr, EXPR_KIND_DOMAIN_CHECK);

    /*
     * Make sure it yields a boolean result.
     */
    expr = coerce_to_boolean(pstate, expr, c"CHECK".as_ptr());

    /*
     * Fix up collation information.
     */
    assign_expr_collations(pstate, expr);

    /*
     * The below call to CreateConstraintEntry() creates the dependencies on
     * types.  We are responsible for checking USAGE.
     */
    if !is_readd {
        CheckUsageOnTypesInExpr(expr, NIL, GetUserId());
    }

    /*
     * Domains don't allow variables (this is probably dead code now that
     * add_missing_from is history, but let's be sure).
     */
    if (*pstate).p_rtable != NIL || contain_var_clause(expr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!("cannot use table references in domain check constraint")
        );
    }

    /*
     * Convert to string form for storage.
     */
    ccbin = nodeToString(expr as *const c_void);

    /*
     * Store the constraint in pg_constraint
     */
    ccoid = CreateConstraintEntry(
        (*constr).conname,          /* Constraint Name */
        domainNamespace,            /* namespace */
        CONSTRAINT_CHECK as c_char, /* Constraint Type */
        false,                      /* Is Deferrable */
        false,                      /* Is Deferred */
        true,                       /* Is Enforced */
        !(*constr).skip_validation, /* Is Validated */
        InvalidOid,                 /* no parent constraint */
        InvalidOid,                 /* not a relation constraint */
        null(),
        0,
        0,
        domainOid,  /* domain constraint */
        InvalidOid, /* no associated index */
        InvalidOid, /* Foreign key fields */
        null(),
        null(),
        null(),
        null(),
        0,
        b' ' as c_char,
        b' ' as c_char,
        null(),
        0,
        b' ' as c_char,
        null(), /* not an exclusion constraint */
        expr,   /* Tree form of check constraint */
        ccbin,  /* Binary form of check constraint */
        true,   /* is local */
        0,      /* inhcount */
        false,  /* connoinherit */
        false,  /* conperiod */
        false,  /* is_internal */
    );
    if !constrAddr.is_null() {
        ObjectAddressSet(constrAddr, ConstraintRelationId as Oid, ccoid);
    }

    /*
     * Return the compiled constraint expression so the calling routine can
     * perform any additional required tests.
     */
    ccbin
}

/* Parser pre_columnref_hook for domain CHECK constraint parsing */
unsafe extern "C" fn replace_domain_constraint_value(
    pstate: *mut ParseState,
    cref: *mut ColumnRef,
) -> *mut Node {
    /*
     * Check for a reference to "value", and if that's what it is, replace
     * with a CoerceToDomainValue as prepared for us by
     * domainAddCheckConstraint. (We handle VALUE as a name, not a keyword, to
     * avoid breaking a lot of applications that have used VALUE as a column
     * name in the past.)
     */
    if list_length((*cref).fields) == 1 {
        let field1: *mut Node = *linitial((*cref).fields) as *mut Node;
        let colname: *mut c_char;

        colname = strVal(field1);
        if strcmp(colname, c"value".as_ptr()) == 0 {
            let domVal: *mut CoerceToDomainValue =
                copyObject((*pstate).p_ref_hook_state) as *mut CoerceToDomainValue;

            /* Propagate location knowledge, if any */
            (*domVal).location = (*cref).location;
            return domVal as *mut Node;
        }
    }
    null_mut()
}

/*
 * domainAddNotNullConstraint - code shared between CREATE and ALTER DOMAIN
 */
#[allow(unused_variables)] /* baseTypeOid and typMod are unused, as in the C */
unsafe fn domainAddNotNullConstraint(
    domainOid: Oid,
    domainNamespace: Oid,
    baseTypeOid: Oid,
    typMod: c_int,
    constr: *mut Constraint,
    domainName: *const c_char,
    constrAddr: *mut ObjectAddress,
) {
    pg_func!(domainAddNotNullConstraint);
    let ccoid: Oid;

    Assert!((*constr).contype == CONSTR_NOTNULL);

    /*
     * Assign or validate constraint name
     */
    if !(*constr).conname.is_null() {
        if ConstraintNameIsUsed(CONSTRAINT_DOMAIN, domainOid, (*constr).conname) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "constraint \"%s\" for domain \"%s\" already exists",
                    (*constr).conname,
                    domainName
                )
            );
        }
    } else {
        (*constr).conname = ChooseConstraintName(
            domainName,
            null(),
            c"not_null".as_ptr(),
            domainNamespace,
            NIL,
        );
    }

    /*
     * Store the constraint in pg_constraint
     */
    ccoid = CreateConstraintEntry(
        (*constr).conname,            /* Constraint Name */
        domainNamespace,              /* namespace */
        CONSTRAINT_NOTNULL as c_char, /* Constraint Type */
        false,                        /* Is Deferrable */
        false,                        /* Is Deferred */
        true,                         /* Is Enforced */
        !(*constr).skip_validation,   /* Is Validated */
        InvalidOid,                   /* no parent constraint */
        InvalidOid,                   /* not a relation constraint */
        null(),
        0,
        0,
        domainOid,  /* domain constraint */
        InvalidOid, /* no associated index */
        InvalidOid, /* Foreign key fields */
        null(),
        null(),
        null(),
        null(),
        0,
        b' ' as c_char,
        b' ' as c_char,
        null(),
        0,
        b' ' as c_char,
        null(), /* not an exclusion constraint */
        null_mut(),
        null(),
        true,  /* is local */
        0,     /* inhcount */
        false, /* connoinherit */
        false, /* conperiod */
        false, /* is_internal */
    );

    if !constrAddr.is_null() {
        ObjectAddressSet(constrAddr, ConstraintRelationId as Oid, ccoid);
    }
}

/*
 * Execute ALTER TYPE RENAME
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameType(stmt: *mut RenameStmt) -> ObjectAddress {
    pg_func!(RenameType);
    let names: *mut List = castNode::<List, Node>(T_List, (*stmt).object);
    let newTypeName: *const c_char = (*stmt).newname;
    let typename: *mut TypeName;
    let typeOid: Oid;
    let rel: Relation;
    let tup: HeapTuple;
    let typTup: Form_pg_type;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    typeOid = typenameTypeId(null_mut(), typename);

    /* Look up the type in the type table */
    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }
    typTup = GETSTRUCT(tup) as Form_pg_type;

    /* check permissions on type */
    if !object_ownercheck(TypeRelationId as Oid, typeOid, GetUserId()) {
        aclcheck_error_type(ACLCHECK_NOT_OWNER, typeOid);
    }

    /* ALTER DOMAIN used on a non-domain? */
    if (*stmt).renameType == OBJECT_DOMAIN && (*typTup).typtype != TYPTYPE_DOMAIN as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not a domain", format_type_be(typeOid))
        );
    }

    /*
     * If it's a composite type, we need to check that it really is a
     * free-standing composite type, and not a table's rowtype. We want people
     * to use ALTER TABLE not ALTER TYPE for that case.
     */
    if (*typTup).typtype == TYPTYPE_COMPOSITE as c_char
        && get_rel_relkind((*typTup).typrelid) != RELKIND_COMPOSITE_TYPE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is a table's row type", format_type_be(typeOid)),
            /* translator: %s is an SQL ALTER command */
            errhint!("Use %s instead.", c"ALTER TABLE".as_ptr())
        );
    }

    /* don't allow direct alteration of array types, either */
    if IsTrueArrayType(typTup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot alter array type %s", format_type_be(typeOid)),
            errhint!(
                "You can alter type %s, which will alter the array type as well.",
                format_type_be((*typTup).typelem)
            )
        );
    }

    /* we do allow separate renaming of multirange types, though */

    /*
     * If type is composite we need to rename associated pg_class entry too.
     * RenameRelationInternal will call RenameTypeInternal automatically.
     */
    if (*typTup).typtype == TYPTYPE_COMPOSITE as c_char {
        RenameRelationInternal((*typTup).typrelid, newTypeName, false, false);
    } else {
        RenameTypeInternal(typeOid, newTypeName, (*typTup).typnamespace);
    }

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, typeOid);
    /* Clean up */
    table_close(rel, RowExclusiveLock);

    address
}

/*
 * Change the owner of a type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTypeOwner(
    names: *mut List,
    newOwnerId: Oid,
    objecttype: ObjectType,
) -> ObjectAddress {
    pg_func!(AlterTypeOwner);
    let typename: *mut TypeName;
    let typeOid: Oid;
    let rel: Relation;
    let mut tup: HeapTuple;
    let newtup: HeapTuple;
    let typTup: Form_pg_type;
    let aclresult: AclResult;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);

    /* Use LookupTypeName here so that shell types can be processed */
    tup = LookupTypeName(null_mut(), typename, null_mut(), false);
    if tup.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type \"%s\" does not exist", TypeNameToString(typename))
        );
    }
    typeOid = typeTypeId(tup);

    /* Copy the syscache entry so we can scribble on it below */
    newtup = heap_copytuple(tup);
    ReleaseSysCache(tup);
    tup = newtup;
    typTup = GETSTRUCT(tup) as Form_pg_type;

    /* Don't allow ALTER DOMAIN on a type */
    if objecttype == OBJECT_DOMAIN && (*typTup).typtype != TYPTYPE_DOMAIN as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not a domain", format_type_be(typeOid))
        );
    }

    /*
     * If it's a composite type, we need to check that it really is a
     * free-standing composite type, and not a table's rowtype. We want people
     * to use ALTER TABLE not ALTER TYPE for that case.
     */
    if (*typTup).typtype == TYPTYPE_COMPOSITE as c_char
        && get_rel_relkind((*typTup).typrelid) != RELKIND_COMPOSITE_TYPE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is a table's row type", format_type_be(typeOid)),
            /* translator: %s is an SQL ALTER command */
            errhint!("Use %s instead.", c"ALTER TABLE".as_ptr())
        );
    }

    /* don't allow direct alteration of array types, either */
    if IsTrueArrayType(typTup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot alter array type %s", format_type_be(typeOid)),
            errhint!(
                "You can alter type %s, which will alter the array type as well.",
                format_type_be((*typTup).typelem)
            )
        );
    }

    /* don't allow direct alteration of multirange types, either */
    if (*typTup).typtype == TYPTYPE_MULTIRANGE as c_char {
        let rangetype: Oid = get_multirange_range(typeOid);

        /* We don't expect get_multirange_range to fail, but cope if so */
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot alter multirange type %s", format_type_be(typeOid)),
            if OidIsValid(rangetype) {
                errhint!(
                    "You can alter type %s, which will alter the multirange type as well.",
                    format_type_be(rangetype)
                )
            } else {
                0
            }
        );
    }

    /*
     * If the new owner is the same as the existing owner, consider the
     * command to have succeeded.  This is for dump restoration purposes.
     */
    if (*typTup).typowner != newOwnerId {
        /* Superusers can always do it */
        if !superuser() {
            /* Otherwise, must be owner of the existing object */
            if !object_ownercheck(TypeRelationId as Oid, (*typTup).oid, GetUserId()) {
                aclcheck_error_type(ACLCHECK_NOT_OWNER, (*typTup).oid);
            }

            /* Must be able to become new owner */
            check_can_set_role(GetUserId(), newOwnerId);

            /* New owner must have CREATE privilege on namespace */
            aclresult = object_aclcheck(
                NamespaceRelationId as Oid,
                (*typTup).typnamespace,
                newOwnerId,
                ACL_CREATE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(
                    aclresult,
                    OBJECT_SCHEMA,
                    get_namespace_name((*typTup).typnamespace),
                );
            }
        }

        AlterTypeOwner_oid(typeOid, newOwnerId, true);
    }

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, typeOid);

    /* Clean up */
    table_close(rel, RowExclusiveLock);

    address
}

/*
 * AlterTypeOwner_oid - change type owner unconditionally
 *
 * This function recurses to handle dependent types (arrays and multiranges).
 * It invokes any necessary access object hooks.  If hasDependEntry is true,
 * this function modifies the pg_shdepend entry appropriately (this should be
 * passed as false only for table rowtypes and dependent types).
 *
 * This is used by ALTER TABLE/TYPE OWNER commands, as well as by REASSIGN
 * OWNED BY.  It assumes the caller has done all needed checks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTypeOwner_oid(typeOid: Oid, newOwnerId: Oid, hasDependEntry: bool) {
    pg_func!(AlterTypeOwner_oid);
    let rel: Relation;
    let tup: HeapTuple;
    let typTup: Form_pg_type;

    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }
    typTup = GETSTRUCT(tup) as Form_pg_type;

    /*
     * If it's a composite type, invoke ATExecChangeOwner so that we fix up
     * the pg_class entry properly.  That will call back to
     * AlterTypeOwnerInternal to take care of the pg_type entry(s).
     */
    if (*typTup).typtype == TYPTYPE_COMPOSITE as c_char {
        ATExecChangeOwner((*typTup).typrelid, newOwnerId, true, AccessExclusiveLock);
    } else {
        AlterTypeOwnerInternal(typeOid, newOwnerId);
    }

    /* Update owner dependency reference */
    if hasDependEntry {
        changeDependencyOnOwner(TypeRelationId as Oid, typeOid, newOwnerId);
    }

    InvokeObjectPostAlterHook(TypeRelationId as Oid, typeOid, 0);

    ReleaseSysCache(tup);
    table_close(rel, RowExclusiveLock);
}

/*
 * AlterTypeOwnerInternal - bare-bones type owner change.
 *
 * This routine simply modifies the owner of a pg_type entry, and recurses
 * to handle any dependent types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTypeOwnerInternal(typeOid: Oid, newOwnerId: Oid) {
    pg_func!(AlterTypeOwnerInternal);
    let rel: Relation;
    let mut tup: HeapTuple;
    let typTup: Form_pg_type;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_type as usize] = [0; Natts_pg_type as usize];
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let newAcl: *mut Acl;
    let aclDatum: Datum;
    let mut isNull: bool = false;

    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }
    typTup = GETSTRUCT(tup) as Form_pg_type;

    memset(
        repl_null.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&repl_null),
    );
    memset(
        repl_repl.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&repl_repl),
    );

    repl_repl[(Anum_pg_type_typowner - 1) as usize] = true;
    repl_val[(Anum_pg_type_typowner - 1) as usize] = ObjectIdGetDatum(newOwnerId);

    aclDatum = heap_getattr(
        tup,
        Anum_pg_type_typacl as c_int,
        RelationGetDescr(rel),
        &raw mut isNull,
    );
    /* Null ACLs do not require changes */
    if !isNull {
        newAcl = aclnewowner(DatumGetAclP(aclDatum), (*typTup).typowner, newOwnerId);
        repl_repl[(Anum_pg_type_typacl - 1) as usize] = true;
        repl_val[(Anum_pg_type_typacl - 1) as usize] = PointerGetDatum(newAcl);
    }

    tup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    /* If it has an array type, update that too */
    if OidIsValid((*typTup).typarray) {
        AlterTypeOwnerInternal((*typTup).typarray, newOwnerId);
    }

    /* If it is a range type, update the associated multirange too */
    if (*typTup).typtype == TYPTYPE_RANGE as c_char {
        let multirange_typeid: Oid = get_range_multirange(typeOid);

        if !OidIsValid(multirange_typeid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not find multirange type for data type %s",
                    format_type_be(typeOid)
                )
            );
        }
        AlterTypeOwnerInternal(multirange_typeid, newOwnerId);
    }

    /* Clean up */
    table_close(rel, RowExclusiveLock);
}

/*
 * Execute ALTER TYPE SET SCHEMA
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTypeNamespace(
    names: *mut List,
    newschema: *const c_char,
    objecttype: ObjectType,
    oldschema: *mut Oid,
) -> ObjectAddress {
    pg_func!(AlterTypeNamespace);
    let typename: *mut TypeName;
    let typeOid: Oid;
    let nspOid: Oid;
    let oldNspOid: Oid;
    let objsMoved: *mut ObjectAddresses;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList(names);
    typeOid = typenameTypeId(null_mut(), typename);

    /* Don't allow ALTER DOMAIN on a non-domain type */
    if objecttype == OBJECT_DOMAIN && get_typtype(typeOid) != TYPTYPE_DOMAIN as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not a domain", format_type_be(typeOid))
        );
    }

    /* get schema OID and check its permissions */
    nspOid = LookupCreationNamespace(newschema);

    objsMoved = new_object_addresses();
    oldNspOid = AlterTypeNamespace_oid(typeOid, nspOid, false, objsMoved);
    free_object_addresses(objsMoved);

    if !oldschema.is_null() {
        *oldschema = oldNspOid;
    }

    ObjectAddressSet(&raw mut myself, TypeRelationId as Oid, typeOid);

    myself
}

/*
 * ALTER TYPE SET SCHEMA, where the caller has already looked up the OIDs
 * of the type and the target schema and checked the schema's privileges.
 *
 * If ignoreDependent is true, we silently ignore dependent types
 * (array types and table rowtypes) rather than raising errors.
 *
 * This entry point is exported for use by AlterObjectNamespace_oid,
 * which doesn't want errors when it passes OIDs of dependent types.
 *
 * Returns the type's old namespace OID, or InvalidOid if we did nothing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTypeNamespace_oid(
    typeOid: Oid,
    nspOid: Oid,
    ignoreDependent: bool,
    objsMoved: *mut ObjectAddresses,
) -> Oid {
    pg_func!(AlterTypeNamespace_oid);
    let elemOid: Oid;

    /* check permissions on type */
    if !object_ownercheck(TypeRelationId as Oid, typeOid, GetUserId()) {
        aclcheck_error_type(ACLCHECK_NOT_OWNER, typeOid);
    }

    /* don't allow direct alteration of array types */
    elemOid = get_element_type(typeOid);
    if OidIsValid(elemOid) && get_array_type(elemOid) == typeOid {
        if ignoreDependent {
            return InvalidOid;
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot alter array type %s", format_type_be(typeOid)),
            errhint!(
                "You can alter type %s, which will alter the array type as well.",
                format_type_be(elemOid)
            )
        );
    }

    /* and do the work */
    AlterTypeNamespaceInternal(
        typeOid,
        nspOid,
        false,           /* isImplicitArray */
        ignoreDependent, /* ignoreDependent */
        true,            /* errorOnTableType */
        objsMoved,
    )
}

/*
 * Move specified type to new namespace.
 *
 * Caller must have already checked privileges.
 *
 * The function automatically recurses to process the type's array type,
 * if any.  isImplicitArray should be true only when doing this internal
 * recursion (outside callers must never try to move an array type directly).
 *
 * If ignoreDependent is true, we silently don't process table types.
 *
 * If errorOnTableType is true, the function errors out if the type is
 * a table type.  ALTER TABLE has to be used to move a table to a new
 * namespace.  (This flag is ignored if ignoreDependent is true.)
 *
 * We also do nothing if the type is already listed in *objsMoved.
 * After a successful move, we add the type to *objsMoved.
 *
 * Returns the type's old namespace OID, or InvalidOid if we did nothing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTypeNamespaceInternal(
    typeOid: Oid,
    nspOid: Oid,
    isImplicitArray: bool,
    ignoreDependent: bool,
    errorOnTableType: bool,
    objsMoved: *mut ObjectAddresses,
) -> Oid {
    pg_func!(AlterTypeNamespaceInternal);
    let rel: Relation;
    let tup: HeapTuple;
    let typform: Form_pg_type;
    let oldNspOid: Oid;
    let arrayOid: Oid;
    let isCompositeType: bool;
    /* uninitialized in the C */
    let mut thisobj: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * Make sure we haven't moved this object previously.
     */
    thisobj.classId = TypeRelationId as Oid;
    thisobj.objectId = typeOid;
    thisobj.objectSubId = 0;

    if object_address_present(&raw const thisobj, objsMoved) {
        return InvalidOid;
    }

    rel = table_open(TypeRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }
    typform = GETSTRUCT(tup) as Form_pg_type;

    oldNspOid = (*typform).typnamespace;
    arrayOid = (*typform).typarray;

    /* If the type is already there, we scan skip these next few checks. */
    if oldNspOid != nspOid {
        /* common checks on switching namespaces */
        CheckSetNamespace(oldNspOid, nspOid);

        /* check for duplicate name (more friendly than unique-index failure) */
        if SearchSysCacheExists2(
            TYPENAMENSP,
            NameGetDatum(&raw const (*typform).typname),
            ObjectIdGetDatum(nspOid),
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "type \"%s\" already exists in schema \"%s\"",
                    NameStr(&raw const (*typform).typname),
                    get_namespace_name(nspOid)
                )
            );
        }
    }

    /* Detect whether type is a composite type (but not a table rowtype) */
    isCompositeType = (*typform).typtype == TYPTYPE_COMPOSITE as c_char
        && get_rel_relkind((*typform).typrelid) == RELKIND_COMPOSITE_TYPE as c_char;

    /* Enforce not-table-type if requested */
    if (*typform).typtype == TYPTYPE_COMPOSITE as c_char && !isCompositeType {
        if ignoreDependent {
            table_close(rel, RowExclusiveLock);
            return InvalidOid;
        }
        if errorOnTableType {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("%s is a table's row type", format_type_be(typeOid)),
                /* translator: %s is an SQL ALTER command */
                errhint!("Use %s instead.", c"ALTER TABLE".as_ptr())
            );
        }
    }

    if oldNspOid != nspOid {
        /* OK, modify the pg_type row */

        /* tup is a copy, so we can scribble directly on it */
        (*typform).typnamespace = nspOid;

        CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);
    }

    /*
     * Composite types have pg_class entries.
     *
     * We need to modify the pg_class tuple as well to reflect the change of
     * schema.
     */
    if isCompositeType {
        let classRel: Relation;

        classRel = table_open(RelationRelationId as Oid, RowExclusiveLock);

        AlterRelationNamespaceInternal(
            classRel,
            (*typform).typrelid,
            oldNspOid,
            nspOid,
            false,
            objsMoved,
        );

        table_close(classRel, RowExclusiveLock);

        /*
         * Check for constraints associated with the composite type (we don't
         * currently support this, but probably will someday).
         */
        AlterConstraintNamespaces((*typform).typrelid, oldNspOid, nspOid, false, objsMoved);
    } else {
        /* If it's a domain, it might have constraints */
        if (*typform).typtype == TYPTYPE_DOMAIN as c_char {
            AlterConstraintNamespaces(typeOid, oldNspOid, nspOid, true, objsMoved);
        }
    }

    /*
     * Update dependency on schema, if any --- a table rowtype has not got
     * one, and neither does an implicit array.
     */
    if oldNspOid != nspOid
        && (isCompositeType || (*typform).typtype != TYPTYPE_COMPOSITE as c_char)
        && !isImplicitArray
    {
        if changeDependencyFor(
            TypeRelationId as Oid,
            typeOid,
            NamespaceRelationId as Oid,
            oldNspOid,
            nspOid,
        ) != 1
        {
            elog!(
                ERROR,
                "could not change schema dependency for type \"%s\"",
                format_type_be(typeOid)
            );
        }
    }

    InvokeObjectPostAlterHook(TypeRelationId as Oid, typeOid, 0);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);

    add_exact_object_address(&raw const thisobj, objsMoved);

    /* Recursively alter the associated array type, if any */
    if OidIsValid(arrayOid) {
        AlterTypeNamespaceInternal(
            arrayOid, nspOid, true,  /* isImplicitArray */
            false, /* ignoreDependent */
            true,  /* errorOnTableType */
            objsMoved,
        );
    }

    oldNspOid
}

/*
 * AlterType
 *		ALTER TYPE <type> SET (option = ...)
 *
 * NOTE: the set of changes that can be allowed here is constrained by many
 * non-obvious implementation restrictions.  Tread carefully when considering
 * adding new flexibility.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterType(stmt: *mut AlterTypeStmt) -> ObjectAddress {
    pg_func!(AlterType);
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let catalog: Relation;
    let typename: *mut TypeName;
    let tup: HeapTuple;
    let typeOid: Oid;
    let typForm: Form_pg_type;
    let mut requireSuper: bool = false;
    /* uninitialized in the C */
    let mut atparams: AlterTypeRecurseParams = core::mem::zeroed();
    let mut pl: *mut ListCell;

    catalog = table_open(TypeRelationId as Oid, RowExclusiveLock);

    /* Make a TypeName so we can use standard type lookup machinery */
    typename = makeTypeNameFromNameList((*stmt).typeName);
    tup = typenameType(null_mut(), typename, null_mut());

    typeOid = typeTypeId(tup);
    typForm = GETSTRUCT(tup) as Form_pg_type;

    /* Process options */
    memset(
        (&raw mut atparams) as *mut c_void,
        0,
        size_of::<AlterTypeRecurseParams>(),
    );
    foreach!(pl, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(pl) as *mut DefElem;

        if strcmp((*defel).defname, c"storage".as_ptr()) == 0 {
            let a: *mut c_char = defGetString(defel);

            if pg_strcasecmp(a, c"plain".as_ptr()) == 0 {
                atparams.storage = TYPSTORAGE_PLAIN as c_char;
            } else if pg_strcasecmp(a, c"external".as_ptr()) == 0 {
                atparams.storage = TYPSTORAGE_EXTERNAL as c_char;
            } else if pg_strcasecmp(a, c"extended".as_ptr()) == 0 {
                atparams.storage = TYPSTORAGE_EXTENDED as c_char;
            } else if pg_strcasecmp(a, c"main".as_ptr()) == 0 {
                atparams.storage = TYPSTORAGE_MAIN as c_char;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("storage \"%s\" not recognized", a)
                );
            }

            /*
             * Validate the storage request.  If the type isn't varlena, it
             * certainly doesn't support non-PLAIN storage.
             */
            if atparams.storage != TYPSTORAGE_PLAIN as c_char && (*typForm).typlen != -1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("fixed-size types must have storage PLAIN")
                );
            }

            /*
             * Switching from PLAIN to non-PLAIN is allowed, but it requires
             * superuser, since we can't validate that the type's C functions
             * will support it.  Switching from non-PLAIN to PLAIN is
             * disallowed outright, because it's not practical to ensure that
             * no tables have toasted values of the type.  Switching among
             * different non-PLAIN settings is OK, since it just constitutes a
             * change in the strategy requested for columns created in the
             * future.
             */
            if atparams.storage != TYPSTORAGE_PLAIN as c_char
                && (*typForm).typstorage == TYPSTORAGE_PLAIN as c_char
            {
                requireSuper = true;
            } else if atparams.storage == TYPSTORAGE_PLAIN as c_char
                && (*typForm).typstorage != TYPSTORAGE_PLAIN as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("cannot change type's storage to PLAIN")
                );
            }

            atparams.updateStorage = true;
        } else if strcmp((*defel).defname, c"receive".as_ptr()) == 0 {
            if !(*defel).arg.is_null() {
                atparams.receiveOid = findTypeReceiveFunction(defGetQualifiedName(defel), typeOid);
            } else {
                atparams.receiveOid = InvalidOid; /* NONE, remove function */
            }
            atparams.updateReceive = true;
            /* Replacing an I/O function requires superuser. */
            requireSuper = true;
        } else if strcmp((*defel).defname, c"send".as_ptr()) == 0 {
            if !(*defel).arg.is_null() {
                atparams.sendOid = findTypeSendFunction(defGetQualifiedName(defel), typeOid);
            } else {
                atparams.sendOid = InvalidOid; /* NONE, remove function */
            }
            atparams.updateSend = true;
            /* Replacing an I/O function requires superuser. */
            requireSuper = true;
        } else if strcmp((*defel).defname, c"typmod_in".as_ptr()) == 0 {
            if !(*defel).arg.is_null() {
                atparams.typmodinOid = findTypeTypmodinFunction(defGetQualifiedName(defel));
            } else {
                atparams.typmodinOid = InvalidOid; /* NONE, remove function */
            }
            atparams.updateTypmodin = true;
            /* Replacing an I/O function requires superuser. */
            requireSuper = true;
        } else if strcmp((*defel).defname, c"typmod_out".as_ptr()) == 0 {
            if !(*defel).arg.is_null() {
                atparams.typmodoutOid = findTypeTypmodoutFunction(defGetQualifiedName(defel));
            } else {
                atparams.typmodoutOid = InvalidOid; /* NONE, remove function */
            }
            atparams.updateTypmodout = true;
            /* Replacing an I/O function requires superuser. */
            requireSuper = true;
        } else if strcmp((*defel).defname, c"analyze".as_ptr()) == 0 {
            if !(*defel).arg.is_null() {
                atparams.analyzeOid = findTypeAnalyzeFunction(defGetQualifiedName(defel), typeOid);
            } else {
                atparams.analyzeOid = InvalidOid; /* NONE, remove function */
            }
            atparams.updateAnalyze = true;
            /* Replacing an analyze function requires superuser. */
            requireSuper = true;
        } else if strcmp((*defel).defname, c"subscript".as_ptr()) == 0 {
            if !(*defel).arg.is_null() {
                atparams.subscriptOid =
                    findTypeSubscriptingFunction(defGetQualifiedName(defel), typeOid);
            } else {
                atparams.subscriptOid = InvalidOid; /* NONE, remove function */
            }
            atparams.updateSubscript = true;
            /* Replacing a subscript function requires superuser. */
            requireSuper = true;
        }
        /*
         * The rest of the options that CREATE accepts cannot be changed.
         * Check for them so that we can give a meaningful error message.
         */
        else if strcmp((*defel).defname, c"input".as_ptr()) == 0
            || strcmp((*defel).defname, c"output".as_ptr()) == 0
            || strcmp((*defel).defname, c"internallength".as_ptr()) == 0
            || strcmp((*defel).defname, c"passedbyvalue".as_ptr()) == 0
            || strcmp((*defel).defname, c"alignment".as_ptr()) == 0
            || strcmp((*defel).defname, c"like".as_ptr()) == 0
            || strcmp((*defel).defname, c"category".as_ptr()) == 0
            || strcmp((*defel).defname, c"preferred".as_ptr()) == 0
            || strcmp((*defel).defname, c"default".as_ptr()) == 0
            || strcmp((*defel).defname, c"element".as_ptr()) == 0
            || strcmp((*defel).defname, c"delimiter".as_ptr()) == 0
            || strcmp((*defel).defname, c"collatable".as_ptr()) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("type attribute \"%s\" cannot be changed", (*defel).defname)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("type attribute \"%s\" not recognized", (*defel).defname)
            );
        }
    });

    /*
     * Permissions check.  Require superuser if we decided the command
     * requires that, else must own the type.
     */
    if requireSuper {
        if !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("must be superuser to alter a type")
            );
        }
    } else {
        if !object_ownercheck(TypeRelationId as Oid, typeOid, GetUserId()) {
            aclcheck_error_type(ACLCHECK_NOT_OWNER, typeOid);
        }
    }

    /*
     * We disallow all forms of ALTER TYPE SET on types that aren't plain base
     * types.  It would for example be highly unsafe, not to mention
     * pointless, to change the send/receive functions for a composite type.
     * Moreover, pg_dump has no support for changing these properties on
     * non-base types.  We might weaken this someday, but not now.
     *
     * Note: if you weaken this enough to allow composite types, be sure to
     * adjust the GenerateTypeDependencies call in AlterTypeRecurse.
     */
    if (*typForm).typtype != TYPTYPE_BASE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not a base type", format_type_be(typeOid))
        );
    }

    /*
     * For the same reasons, don't allow direct alteration of array types.
     */
    if IsTrueArrayType(typForm) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("%s is not a base type", format_type_be(typeOid))
        );
    }

    /* OK, recursively update this type and any arrays/domains over it */
    AlterTypeRecurse(typeOid, false, tup, catalog, &raw mut atparams);

    /* Clean up */
    ReleaseSysCache(tup);

    table_close(catalog, RowExclusiveLock);

    ObjectAddressSet(&raw mut address, TypeRelationId as Oid, typeOid);

    address
}

/*
 * AlterTypeRecurse: one recursion step for AlterType()
 *
 * Apply the changes specified by "atparams" to the type identified by
 * "typeOid", whose existing pg_type tuple is "tup".  If necessary,
 * recursively update its array type as well.  Then search for any domains
 * over this type, and recursively apply (most of) the same changes to those
 * domains.
 *
 * We need this because the system generally assumes that a domain inherits
 * many properties from its base type.  See DefineDomain() above for details
 * of what is inherited.  Arrays inherit a smaller number of properties,
 * but not none.
 *
 * There's a race condition here, in that some other transaction could
 * concurrently add another domain atop this base type; we'd miss updating
 * that one.  Hence, be wary of allowing ALTER TYPE to change properties for
 * which it'd be really fatal for a domain to be out of sync with its base
 * type (typlen, for example).  In practice, races seem unlikely to be an
 * issue for plausible use-cases for ALTER TYPE.  If one does happen, it could
 * be fixed by re-doing the same ALTER TYPE once all prior transactions have
 * committed.
 */
unsafe fn AlterTypeRecurse(
    typeOid: Oid,
    isImplicitArray: bool,
    tup: HeapTuple,
    catalog: Relation,
    atparams: *mut AlterTypeRecurseParams,
) {
    pg_func!(AlterTypeRecurse);
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_type as usize] = [0; Natts_pg_type as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_type as usize] = [false; Natts_pg_type as usize];
    let newtup: HeapTuple;
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut domainTup: HeapTuple;

    /* Since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* Update the current type's tuple */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));
    memset(
        replaces.as_mut_ptr() as *mut c_void,
        0,
        size_of_val(&replaces),
    );

    if (*atparams).updateStorage {
        replaces[(Anum_pg_type_typstorage - 1) as usize] = true;
        values[(Anum_pg_type_typstorage - 1) as usize] = CharGetDatum((*atparams).storage);
    }
    if (*atparams).updateReceive {
        replaces[(Anum_pg_type_typreceive - 1) as usize] = true;
        values[(Anum_pg_type_typreceive - 1) as usize] = ObjectIdGetDatum((*atparams).receiveOid);
    }
    if (*atparams).updateSend {
        replaces[(Anum_pg_type_typsend - 1) as usize] = true;
        values[(Anum_pg_type_typsend - 1) as usize] = ObjectIdGetDatum((*atparams).sendOid);
    }
    if (*atparams).updateTypmodin {
        replaces[(Anum_pg_type_typmodin - 1) as usize] = true;
        values[(Anum_pg_type_typmodin - 1) as usize] = ObjectIdGetDatum((*atparams).typmodinOid);
    }
    if (*atparams).updateTypmodout {
        replaces[(Anum_pg_type_typmodout - 1) as usize] = true;
        values[(Anum_pg_type_typmodout - 1) as usize] = ObjectIdGetDatum((*atparams).typmodoutOid);
    }
    if (*atparams).updateAnalyze {
        replaces[(Anum_pg_type_typanalyze - 1) as usize] = true;
        values[(Anum_pg_type_typanalyze - 1) as usize] = ObjectIdGetDatum((*atparams).analyzeOid);
    }
    if (*atparams).updateSubscript {
        replaces[(Anum_pg_type_typsubscript - 1) as usize] = true;
        values[(Anum_pg_type_typsubscript - 1) as usize] =
            ObjectIdGetDatum((*atparams).subscriptOid);
    }

    newtup = heap_modify_tuple(
        tup,
        RelationGetDescr(catalog),
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );

    CatalogTupleUpdate(catalog, &raw mut (*newtup).t_self, newtup);

    /* Rebuild dependencies for this type */
    GenerateTypeDependencies(
        newtup,
        catalog,
        null_mut(),      /* don't have defaultExpr handy */
        null_mut(),      /* don't have typacl handy */
        0,               /* we rejected composite types above */
        isImplicitArray, /* it might be an array */
        isImplicitArray, /* dependent iff it's array */
        false,           /* don't touch extension membership */
        true,
    );

    InvokeObjectPostAlterHook(TypeRelationId as Oid, typeOid, 0);

    /*
     * Arrays inherit their base type's typmodin and typmodout, but none of
     * the other properties we're concerned with here.  Recurse to the array
     * type if needed.
     */
    if !isImplicitArray && ((*atparams).updateTypmodin || (*atparams).updateTypmodout) {
        let arrtypoid: Oid = (*(GETSTRUCT(newtup) as Form_pg_type)).typarray;

        if OidIsValid(arrtypoid) {
            let arrtup: HeapTuple;
            /* uninitialized in the C */
            let mut arrparams: AlterTypeRecurseParams = core::mem::zeroed();

            arrtup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(arrtypoid));
            if !HeapTupleIsValid(arrtup) {
                elog!(ERROR, "cache lookup failed for type %u", arrtypoid);
            }

            memset(
                (&raw mut arrparams) as *mut c_void,
                0,
                size_of::<AlterTypeRecurseParams>(),
            );
            arrparams.updateTypmodin = (*atparams).updateTypmodin;
            arrparams.updateTypmodout = (*atparams).updateTypmodout;
            arrparams.typmodinOid = (*atparams).typmodinOid;
            arrparams.typmodoutOid = (*atparams).typmodoutOid;

            AlterTypeRecurse(arrtypoid, true, arrtup, catalog, &raw mut arrparams);

            ReleaseSysCache(arrtup);
        }
    }

    /*
     * Now we need to recurse to domains.  However, some properties are not
     * inherited by domains, so clear the update flags for those.
     */
    (*atparams).updateReceive = false; /* domains use F_DOMAIN_RECV */
    (*atparams).updateTypmodin = false; /* domains don't have typmods */
    (*atparams).updateTypmodout = false;
    (*atparams).updateSubscript = false; /* domains don't have subscriptors */

    /* Skip the scan if nothing remains to be done */
    if !((*atparams).updateStorage || (*atparams).updateSend || (*atparams).updateAnalyze) {
        return;
    }

    /* Search pg_type for possible domains over this type */
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_type_typbasetype as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(typeOid),
    );

    scan = systable_beginscan(
        catalog,
        InvalidOid,
        false,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        domainTup = systable_getnext(scan);
        if domainTup.is_null() {
            break;
        }
        let domainForm: Form_pg_type = GETSTRUCT(domainTup) as Form_pg_type;

        /*
         * Shouldn't have a nonzero typbasetype in a non-domain, but let's
         * check
         */
        if (*domainForm).typtype != TYPTYPE_DOMAIN as c_char {
            continue;
        }

        AlterTypeRecurse((*domainForm).oid, false, domainTup, catalog, atparams);
    }

    systable_endscan(scan);
}
