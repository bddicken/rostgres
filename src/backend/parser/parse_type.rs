/*-------------------------------------------------------------------------
 *
 * parse_type.rs
 *		handle type operations for parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_type.rs
 *
 * Ported from parse_type.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::{strlen, strspn};
use pg_sys::*;

pg_check_decl!(LookupTypeName(_, _, _, _));
pg_check_decl!(LookupTypeNameExtended(_, _, _, _, _));
pg_check_decl!(LookupTypeNameOid(_, _, _));
pg_check_decl!(typenameType(_, _, _));
pg_check_decl!(typenameTypeId(_, _));
pg_check_decl!(typenameTypeIdAndMod(_, _, _, _));
pg_check_decl!(TypeNameToString(_));
pg_check_decl!(TypeNameListToString(_));
pg_check_decl!(LookupCollation(_, _, _));
pg_check_decl!(GetColumnDefCollation(_, _, _));
pg_check_decl!(typeidType(_));
pg_check_decl!(typeTypeId(_));
pg_check_decl!(typeLen(_));
pg_check_decl!(typeByVal(_));
pg_check_decl!(typeTypeName(_));
pg_check_decl!(typeTypeRelid(_));
pg_check_decl!(typeTypeCollation(_));
pg_check_decl!(stringTypeDatum(_, _, _));
pg_check_decl!(typeidTypeRelid(_));
pg_check_decl!(typeOrDomainTypeRelid(_));
pg_check_decl!(typeStringToTypeName(_, _));
pg_check_decl!(parseTypeString(_, _, _, _));

/* (the C's prototype of typenameTypeMod: not needed in Rust) */

/*
 * LookupTypeName
 *		Wrapper for typical case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTypeName(
    pstate: *mut ParseState,
    typeName: *const TypeName,
    typmod_p: *mut int32,
    missing_ok: bool,
) -> Type {
    LookupTypeNameExtended(pstate, typeName, typmod_p, true, missing_ok)
}

/*
 * LookupTypeNameExtended
 *		Given a TypeName object, lookup the pg_type syscache entry of the type.
 *		Returns NULL if no such type can be found.  If the type is found,
 *		the typmod value represented in the TypeName struct is computed and
 *		stored into *typmod_p.
 *
 * NB: on success, the caller must ReleaseSysCache the type tuple when done
 * with it.
 *
 * NB: direct callers of this function MUST check typisdefined before assuming
 * that the type is fully valid.  Most code should go through typenameType
 * or typenameTypeId instead.
 *
 * typmod_p can be passed as NULL if the caller does not care to know the
 * typmod value, but the typmod decoration (if any) will be validated anyway,
 * except in the case where the type is not found.  Note that if the type is
 * found but is a shell, and there is typmod decoration, an error will be
 * thrown --- this is intentional.
 *
 * If temp_ok is false, ignore types in the temporary namespace.  Pass false
 * when the caller will decide, using goodness of fit criteria, whether the
 * typeName is actually a type or something else.  If typeName always denotes
 * a type (or denotes nothing), pass true.
 *
 * pstate is only used for error location info, and may be NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTypeNameExtended(
    pstate: *mut ParseState,
    typeName: *const TypeName,
    typmod_p: *mut int32,
    temp_ok: bool,
    missing_ok: bool,
) -> Type {
    pg_func!(LookupTypeNameExtended);
    let mut typoid: Oid;
    let tup: HeapTuple;
    let typmod: int32;

    if (*typeName).names.is_null() {
        /* We have the OID already if it's an internally generated TypeName */
        typoid = (*typeName).typeOid;
    } else if (*typeName).pct_type {
        /* Handle %TYPE reference to type of an existing field */
        let rel: *mut RangeVar = makeRangeVar(null_mut(), null_mut(), (*typeName).location);
        #[allow(unused_assignments)] /* every case that does not raise sets it */
        let mut field: *mut c_char = null_mut();
        let relid: Oid;
        let attnum: AttrNumber;

        /* deconstruct the name list */
        match list_length((*typeName).names) {
            1 => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "improper %%TYPE reference (too few dotted names): %s",
                        NameListToString((*typeName).names)
                    ),
                    parser_errposition(pstate, (*typeName).location)
                );
            }
            2 => {
                (*rel).relname = strVal(*linitial((*typeName).names));
                field = strVal(*lsecond((*typeName).names));
            }
            3 => {
                (*rel).schemaname = strVal(*linitial((*typeName).names));
                (*rel).relname = strVal(*lsecond((*typeName).names));
                field = strVal(*lthird((*typeName).names));
            }
            4 => {
                (*rel).catalogname = strVal(*linitial((*typeName).names));
                (*rel).schemaname = strVal(*lsecond((*typeName).names));
                (*rel).relname = strVal(*lthird((*typeName).names));
                field = strVal(*lfourth((*typeName).names));
            }
            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "improper %%TYPE reference (too many dotted names): %s",
                        NameListToString((*typeName).names)
                    ),
                    parser_errposition(pstate, (*typeName).location)
                );
            }
        }

        /*
         * Look up the field.
         *
         * XXX: As no lock is taken here, this might fail in the presence of
         * concurrent DDL.  But taking a lock would carry a performance
         * penalty and would also require a permissions check.
         */
        relid = RangeVarGetRelid(rel, NoLock as LOCKMODE, missing_ok);
        attnum = get_attnum(relid, field);
        if attnum == InvalidAttrNumber as AttrNumber {
            if missing_ok {
                typoid = InvalidOid;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!(
                        "column \"%s\" of relation \"%s\" does not exist",
                        field,
                        (*rel).relname
                    ),
                    parser_errposition(pstate, (*typeName).location)
                );
            }
        } else {
            typoid = get_atttype(relid, attnum);

            /* this construct should never have an array indicator */
            Assert!((*typeName).arrayBounds.is_null());

            /* emit nuisance notice (intentionally not errposition'd) */
            ereport!(
                NOTICE,
                errmsg!(
                    "type reference %s converted to %s",
                    TypeNameToString(typeName),
                    format_type_be(typoid)
                )
            );
        }
    } else {
        /* Normal reference to a type name */
        let mut schemaname: *mut c_char = null_mut();
        let mut typname: *mut c_char = null_mut();

        /* deconstruct the name list */
        DeconstructQualifiedName((*typeName).names, &raw mut schemaname, &raw mut typname);

        if !schemaname.is_null() {
            /* Look in specific schema only */
            let namespaceId: Oid;
            let mut pcbstate = MaybeUninit::<ParseCallbackState>::uninit();

            setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, (*typeName).location);

            namespaceId = LookupExplicitNamespace(schemaname, missing_ok);
            if OidIsValid(namespaceId) {
                typoid = GetSysCacheOid2(
                    TYPENAMENSP,
                    Anum_pg_type_oid as AttrNumber,
                    PointerGetDatum(typname),
                    ObjectIdGetDatum(namespaceId),
                );
            } else {
                typoid = InvalidOid;
            }

            cancel_parser_errposition_callback(pcbstate.as_mut_ptr());
        } else {
            /* Unqualified type name, so search the search path */
            typoid = TypenameGetTypidExtended(typname, temp_ok);
        }

        /* If an array reference, return the array type instead */
        if !(*typeName).arrayBounds.is_null() {
            typoid = get_array_type(typoid);
        }
    }

    if !OidIsValid(typoid) {
        if !typmod_p.is_null() {
            *typmod_p = -1;
        }
        return null_mut();
    }

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typoid));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for type %u", typoid);
    }

    typmod = typenameTypeMod(pstate, typeName, tup as Type);

    if !typmod_p.is_null() {
        *typmod_p = typmod;
    }

    tup as Type
}

/*
 * LookupTypeNameOid
 *		Given a TypeName object, lookup the pg_type syscache entry of the type.
 *		Returns InvalidOid if no such type can be found.  If the type is found,
 *		return its Oid.
 *
 * NB: direct callers of this function need to be aware that the type OID
 * returned may correspond to a shell type.  Most code should go through
 * typenameTypeId instead.
 *
 * pstate is only used for error location info, and may be NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupTypeNameOid(
    pstate: *mut ParseState,
    typeName: *const TypeName,
    missing_ok: bool,
) -> Oid {
    pg_func!(LookupTypeNameOid);
    let typoid: Oid;
    let tup: Type;

    tup = LookupTypeName(pstate, typeName, null_mut(), missing_ok);
    if tup.is_null() {
        if !missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type \"%s\" does not exist", TypeNameToString(typeName)),
                parser_errposition(pstate, (*typeName).location)
            );
        }

        return InvalidOid;
    }

    typoid = (*(GETSTRUCT(tup) as Form_pg_type)).oid;
    ReleaseSysCache(tup);

    typoid
}

/*
 * typenameType - given a TypeName, return a Type structure and typmod
 *
 * This is equivalent to LookupTypeName, except that this will report
 * a suitable error message if the type cannot be found or is not defined.
 * Callers of this can therefore assume the result is a fully valid type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typenameType(
    pstate: *mut ParseState,
    typeName: *const TypeName,
    typmod_p: *mut int32,
) -> Type {
    pg_func!(typenameType);
    let tup: Type;

    tup = LookupTypeName(pstate, typeName, typmod_p, false);
    if tup.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type \"%s\" does not exist", TypeNameToString(typeName)),
            parser_errposition(pstate, (*typeName).location)
        );
    }
    if !(*(GETSTRUCT(tup) as Form_pg_type)).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type \"%s\" is only a shell", TypeNameToString(typeName)),
            parser_errposition(pstate, (*typeName).location)
        );
    }
    tup
}

/*
 * typenameTypeId - given a TypeName, return the type's OID
 *
 * This is similar to typenameType, but we only hand back the type OID
 * not the syscache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typenameTypeId(pstate: *mut ParseState, typeName: *const TypeName) -> Oid {
    let typoid: Oid;
    let tup: Type;

    tup = typenameType(pstate, typeName, null_mut());
    typoid = (*(GETSTRUCT(tup) as Form_pg_type)).oid;
    ReleaseSysCache(tup);

    typoid
}

/*
 * typenameTypeIdAndMod - given a TypeName, return the type's OID and typmod
 *
 * This is equivalent to typenameType, but we only hand back the type OID
 * and typmod, not the syscache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typenameTypeIdAndMod(
    pstate: *mut ParseState,
    typeName: *const TypeName,
    typeid_p: *mut Oid,
    typmod_p: *mut int32,
) {
    let tup: Type;

    tup = typenameType(pstate, typeName, typmod_p);
    *typeid_p = (*(GETSTRUCT(tup) as Form_pg_type)).oid;
    ReleaseSysCache(tup);
}

/*
 * typenameTypeMod - given a TypeName, return the internal typmod value
 *
 * This will throw an error if the TypeName includes type modifiers that are
 * illegal for the data type.
 *
 * The actual type OID represented by the TypeName must already have been
 * looked up, and is passed as "typ".
 *
 * pstate is only used for error location info, and may be NULL.
 */
unsafe fn typenameTypeMod(pstate: *mut ParseState, typeName: *const TypeName, typ: Type) -> int32 {
    pg_func!(typenameTypeMod);
    let result: int32;
    let typmodin: Oid;
    let datums: *mut Datum;
    let mut n: c_int;
    let mut l: *mut ListCell;
    let arrtypmod: *mut ArrayType;
    let mut pcbstate = MaybeUninit::<ParseCallbackState>::uninit();

    /* Return prespecified typmod if no typmod expressions */
    if (*typeName).typmods.is_null() {
        return (*typeName).typemod;
    }

    /*
     * Else, type had better accept typmods.  We give a special error message
     * for the shell-type case, since a shell couldn't possibly have a
     * typmodin function.
     */
    if !(*(GETSTRUCT(typ) as Form_pg_type)).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "type modifier cannot be specified for shell type \"%s\"",
                TypeNameToString(typeName)
            ),
            parser_errposition(pstate, (*typeName).location)
        );
    }

    typmodin = (*(GETSTRUCT(typ) as Form_pg_type)).typmodin;

    if typmodin == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!(
                "type modifier is not allowed for type \"%s\"",
                TypeNameToString(typeName)
            ),
            parser_errposition(pstate, (*typeName).location)
        );
    }

    /*
     * Convert the list of raw-grammar-output expressions to a cstring array.
     * Currently, we allow simple numeric constants, string literals, and
     * identifiers; possibly this list could be extended.
     */
    datums = palloc_array::<Datum>(list_length((*typeName).typmods) as Size);
    n = 0;
    foreach!(l, (*typeName).typmods, {
        let tm: *mut Node = *lfirst(l) as *mut Node;
        let mut cstr: *mut c_char = null_mut();

        if IsA(tm, T_A_Const) {
            let ac: *mut A_Const = tm as *mut A_Const;

            if IsA(&raw const (*ac).val, T_Integer) {
                cstr = psprintf!("%d", intVal(&raw const (*ac).val));
            } else if IsA(&raw const (*ac).val, T_Float) {
                /* we can just use the string representation directly. */
                cstr = (*ac).val.fval.fval;
            } else if IsA(&raw const (*ac).val, T_String) {
                /* we can just use the string representation directly. */
                cstr = strVal(&raw const (*ac).val);
            }
        } else if IsA(tm, T_ColumnRef) {
            let cr: *mut ColumnRef = tm as *mut ColumnRef;

            if list_length((*cr).fields) == 1 && IsA(*linitial((*cr).fields), T_String) {
                cstr = strVal(*linitial((*cr).fields));
            }
        }
        if cstr.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("type modifiers must be simple constants or identifiers"),
                parser_errposition(pstate, (*typeName).location)
            );
        }
        *datums.offset(n as isize) = CStringGetDatum(cstr);
        n += 1;
    });

    arrtypmod = construct_array_builtin(datums, n, CSTRINGOID as Oid);

    /* arrange to report location if type's typmodin function fails */
    setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, (*typeName).location);

    result = DatumGetInt32(OidFunctionCall1(typmodin, PointerGetDatum(arrtypmod)));

    cancel_parser_errposition_callback(pcbstate.as_mut_ptr());

    pfree(datums as *mut c_void);
    pfree(arrtypmod as *mut c_void);

    result
}

/*
 * appendTypeNameToBuffer
 *		Append a string representing the name of a TypeName to a StringInfo.
 *		This is the shared guts of TypeNameToString and TypeNameListToString.
 *
 * NB: this must work on TypeNames that do not describe any actual type;
 * it is mostly used for reporting lookup errors.
 */
unsafe fn appendTypeNameToBuffer(typeName: *const TypeName, string: StringInfo) {
    if !(*typeName).names.is_null() {
        /* Emit possibly-qualified name as-is */
        let mut l: *mut ListCell;

        foreach!(l, (*typeName).names, {
            if l != list_head((*typeName).names) {
                appendStringInfoChar(string, b'.' as c_char);
            }
            appendStringInfoString(string, strVal(*lfirst(l)));
        });
    } else {
        /* Look up internally-specified type */
        appendStringInfoString(string, format_type_be((*typeName).typeOid));
    }

    /*
     * Add decoration as needed, but only for fields considered by
     * LookupTypeName
     */
    if (*typeName).pct_type {
        appendStringInfoString(string, c"%TYPE".as_ptr());
    }

    if !(*typeName).arrayBounds.is_null() {
        appendStringInfoString(string, c"[]".as_ptr());
    }
}

/*
 * TypeNameToString
 *		Produce a string representing the name of a TypeName.
 *
 * NB: this must work on TypeNames that do not describe any actual type;
 * it is mostly used for reporting lookup errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypeNameToString(typeName: *const TypeName) -> *mut c_char {
    let mut string = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(string.as_mut_ptr());
    appendTypeNameToBuffer(typeName, string.as_mut_ptr());
    (*string.as_ptr()).data
}

/*
 * TypeNameListToString
 *		Produce a string representing the name(s) of a List of TypeNames
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypeNameListToString(typenames: *mut List) -> *mut c_char {
    let mut string = MaybeUninit::<StringInfoData>::uninit();
    let mut l: *mut ListCell;

    initStringInfo(string.as_mut_ptr());
    foreach!(l, typenames, {
        let typeName: *mut TypeName = lfirst_node::<TypeName>(T_TypeName, l);

        if l != list_head(typenames) {
            appendStringInfoChar(string.as_mut_ptr(), b',' as c_char);
        }
        appendTypeNameToBuffer(typeName, string.as_mut_ptr());
    });
    (*string.as_ptr()).data
}

/*
 * LookupCollation
 *
 * Look up collation by name, return OID, with support for error location.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LookupCollation(
    pstate: *mut ParseState,
    collnames: *mut List,
    location: c_int,
) -> Oid {
    let colloid: Oid;
    let mut pcbstate = MaybeUninit::<ParseCallbackState>::uninit();

    if !pstate.is_null() {
        setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, location);
    }

    colloid = get_collation_oid(collnames, false);

    if !pstate.is_null() {
        cancel_parser_errposition_callback(pcbstate.as_mut_ptr());
    }

    colloid
}

/*
 * GetColumnDefCollation
 *
 * Get the collation to be used for a column being defined, given the
 * ColumnDef node and the previously-determined column type OID.
 *
 * pstate is only used for error location purposes, and can be NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetColumnDefCollation(
    pstate: *mut ParseState,
    coldef: *const ColumnDef,
    typeOid: Oid,
) -> Oid {
    pg_func!(GetColumnDefCollation);
    let result: Oid;
    let typcollation: Oid = get_typcollation(typeOid);
    let mut location: c_int = (*coldef).location;

    if !(*coldef).collClause.is_null() {
        /* We have a raw COLLATE clause, so look up the collation */
        location = (*(*coldef).collClause).location;
        result = LookupCollation(pstate, (*(*coldef).collClause).collname, location);
    } else if OidIsValid((*coldef).collOid) {
        /* Precooked collation spec, use that */
        result = (*coldef).collOid;
    } else {
        /* Use the type's default collation if any */
        result = typcollation;
    }

    /* Complain if COLLATE is applied to an uncollatable type */
    if OidIsValid(result) && !OidIsValid(typcollation) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "collations are not supported by type %s",
                format_type_be(typeOid)
            ),
            parser_errposition(pstate, location)
        );
    }

    result
}

/* return a Type structure, given a type id */
/* NB: caller must ReleaseSysCache the type tuple when done with it */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeidType(id: Oid) -> Type {
    pg_func!(typeidType);
    let tup: HeapTuple;

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(id));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", id);
    }
    tup as Type
}

/* given type (as type struct), return the type OID */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeTypeId(tp: Type) -> Oid {
    pg_func!(typeTypeId);
    if tp.is_null() {
        /* probably useless */
        elog!(ERROR, "typeTypeId() called with NULL type struct");
    }
    (*(GETSTRUCT(tp) as Form_pg_type)).oid
}

/* given type (as type struct), return the length of type */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeLen(t: Type) -> int16 {
    let typ: Form_pg_type;

    typ = GETSTRUCT(t) as Form_pg_type;
    (*typ).typlen
}

/* given type (as type struct), return its 'byval' attribute */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeByVal(t: Type) -> bool {
    let typ: Form_pg_type;

    typ = GETSTRUCT(t) as Form_pg_type;
    (*typ).typbyval
}

/* given type (as type struct), return the type's name */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeTypeName(t: Type) -> *mut c_char {
    let typ: Form_pg_type;

    typ = GETSTRUCT(t) as Form_pg_type;
    /* pstrdup here because result may need to outlive the syscache entry */
    pstrdup(NameStr(&raw const (*typ).typname))
}

/* given type (as type struct), return its 'typrelid' attribute */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeTypeRelid(typ: Type) -> Oid {
    let typtup: Form_pg_type;

    typtup = GETSTRUCT(typ) as Form_pg_type;
    (*typtup).typrelid
}

/* given type (as type struct), return its 'typcollation' attribute */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeTypeCollation(typ: Type) -> Oid {
    let typtup: Form_pg_type;

    typtup = GETSTRUCT(typ) as Form_pg_type;
    (*typtup).typcollation
}

/*
 * Given a type structure and a string, returns the internal representation
 * of that string.  The "string" can be NULL to perform conversion of a NULL
 * (which might result in failure, if the input function rejects NULLs).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stringTypeDatum(tp: Type, string: *mut c_char, atttypmod: int32) -> Datum {
    let typform: Form_pg_type = GETSTRUCT(tp) as Form_pg_type;
    let typinput: Oid = (*typform).typinput;
    let typioparam: Oid = getTypeIOParam(tp);

    OidInputFunctionCall(typinput, string, typioparam, atttypmod)
}

/*
 * Given a typeid, return the type's typrelid (associated relation), if any.
 * Returns InvalidOid if type is not a composite type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeidTypeRelid(type_id: Oid) -> Oid {
    pg_func!(typeidTypeRelid);
    let typeTuple: HeapTuple;
    let type_: Form_pg_type;
    let result: Oid;

    typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_id));
    if !HeapTupleIsValid(typeTuple) {
        elog!(ERROR, "cache lookup failed for type %u", type_id);
    }
    type_ = GETSTRUCT(typeTuple) as Form_pg_type;
    result = (*type_).typrelid;
    ReleaseSysCache(typeTuple);
    result
}

/*
 * Given a typeid, return the type's typrelid (associated relation), if any.
 * Returns InvalidOid if type is not a composite type or a domain over one.
 * This is the same as typeidTypeRelid(getBaseType(type_id)), but faster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeOrDomainTypeRelid(mut type_id: Oid) -> Oid {
    pg_func!(typeOrDomainTypeRelid);
    let mut typeTuple: HeapTuple;
    let mut type_: Form_pg_type;
    let result: Oid;

    loop {
        typeTuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(type_id));
        if !HeapTupleIsValid(typeTuple) {
            elog!(ERROR, "cache lookup failed for type %u", type_id);
        }
        type_ = GETSTRUCT(typeTuple) as Form_pg_type;
        if (*type_).typtype != TYPTYPE_DOMAIN as c_char {
            /* Not a domain, so done looking through domains */
            break;
        }
        /* It is a domain, so examine the base type instead */
        type_id = (*type_).typbasetype;
        ReleaseSysCache(typeTuple);
    }
    result = (*type_).typrelid;
    ReleaseSysCache(typeTuple);
    result
}

/*
 * error context callback for parse failure during parseTypeString()
 */
/* extern "C": elog.c calls it through the error context stack */
unsafe extern "C" fn pts_error_callback(arg: *mut c_void) {
    let str: *const c_char = arg as *const c_char;

    errcontext!("invalid type name \"%s\"", str);
}

/*
 * Given a string that is supposed to be a SQL-compatible type declaration,
 * such as "int4" or "integer" or "character varying(32)", parse
 * the string and return the result as a TypeName.
 *
 * If the string cannot be parsed as a type, an error is raised,
 * unless escontext is an ErrorSaveContext node, in which case we may
 * fill that and return NULL.  But note that the ErrorSaveContext option
 * is mostly aspirational at present: errors detected by the main
 * grammar, rather than here, will still be thrown.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeStringToTypeName(
    str: *const c_char,
    escontext: *mut Node,
) -> *mut TypeName {
    pg_func!(typeStringToTypeName);
    let raw_parsetree_list: *mut List;
    let typeName: *mut TypeName;
    /* uninitialized in the C */
    let mut ptserrcontext: ErrorContextCallback = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    };

    /* the C's "goto fail" jumps to the end of this block */
    'fail: {
        /* make sure we give useful error for empty input */
        if strspn(str, c" \t\n\r\x0C\x0B".as_ptr()) == strlen(str) {
            break 'fail;
        }

        /*
         * Setup error traceback support in case of ereport() during parse
         */
        ptserrcontext.callback = Some(pts_error_callback);
        ptserrcontext.arg = str as *mut c_void; /* unconstify(char *, str) */
        ptserrcontext.previous = error_context_stack;
        error_context_stack = &raw mut ptserrcontext;

        raw_parsetree_list = raw_parser(str, RAW_PARSE_TYPE_NAME);

        error_context_stack = ptserrcontext.previous;

        /* We should get back exactly one TypeName node. */
        Assert!(list_length(raw_parsetree_list) == 1);
        typeName = linitial_node::<TypeName>(T_TypeName, raw_parsetree_list);

        /* The grammar allows SETOF in TypeName, but we don't want that here. */
        if (*typeName).setof {
            break 'fail;
        }

        return typeName;
    }

    /* fail: */
    ereturn!(
        escontext,
        null_mut(),
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("invalid type name \"%s\"", str)
    );
}

/*
 * Given a string that is supposed to be a SQL-compatible type declaration,
 * such as "int4" or "integer" or "character varying(32)", parse
 * the string and convert it to a type OID and type modifier.
 *
 * If escontext is an ErrorSaveContext node, then errors are reported by
 * filling escontext and returning false, instead of throwing them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parseTypeString(
    str: *const c_char,
    typeid_p: *mut Oid,
    typmod_p: *mut int32,
    escontext: *mut Node,
) -> bool {
    pg_func!(parseTypeString);
    let typeName: *mut TypeName;
    let tup: Type;

    typeName = typeStringToTypeName(str, escontext);
    if typeName.is_null() {
        return false;
    }

    tup = LookupTypeName(
        null_mut(),
        typeName,
        typmod_p,
        !escontext.is_null() && IsA(escontext, T_ErrorSaveContext),
    );
    if tup.is_null() {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type \"%s\" does not exist", TypeNameToString(typeName))
        );
    } else {
        let typ: Form_pg_type = GETSTRUCT(tup) as Form_pg_type;

        if !(*typ).typisdefined {
            ReleaseSysCache(tup);
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type \"%s\" is only a shell", TypeNameToString(typeName))
            );
        }
        *typeid_p = (*typ).oid;
        ReleaseSysCache(tup);
    }

    true
}
