/*-------------------------------------------------------------------------
 *
 * dropcmds.rs
 *	  handle various "DROP" operations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/dropcmds.rs
 *
 * Ported from dropcmds.c.
 *
 * Port notes.
 *
 * gettext_noop("...") is the bare literal, as the C macro expands to it.
 * The NOTICE at the end of does_not_exist_skipping() takes its format from
 * a variable, so it calls errmsg() directly (errmsg! takes only a literal).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RemoveObjects(_));

/*
 * Drop one or more objects.
 *
 * We don't currently handle all object types here.  Relations, for example,
 * require special handling, because (for example) indexes have additional
 * locking requirements.
 *
 * We look up all the objects first, and then delete them in a single
 * performMultipleDeletions() call.  This avoids unnecessary DROP RESTRICT
 * errors if there are dependencies between them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveObjects(stmt: *mut DropStmt) {
    pg_func!(RemoveObjects);

    let objects: *mut ObjectAddresses;
    let mut cell1: *mut ListCell;

    objects = new_object_addresses();

    foreach!(cell1, (*stmt).objects, {
        let address: ObjectAddress;
        let object: *mut Node = *lfirst(cell1) as *mut Node;
        let mut relation: Relation = null_mut();
        let namespaceId: Oid;

        /* Get an ObjectAddress for the object. */
        address = get_object_address(
            (*stmt).removeType,
            object,
            &raw mut relation,
            AccessExclusiveLock,
            (*stmt).missing_ok,
        );

        /*
         * Issue NOTICE if supplied object was not found.  Note this is only
         * relevant in the missing_ok case, because otherwise
         * get_object_address would have thrown an error.
         */
        if !OidIsValid(address.objectId) {
            Assert!((*stmt).missing_ok);
            does_not_exist_skipping((*stmt).removeType, object);
            continue;
        }

        /*
         * Although COMMENT ON FUNCTION, SECURITY LABEL ON FUNCTION, etc. are
         * happy to operate on an aggregate as on any other function, we have
         * historically not allowed this for DROP FUNCTION.
         */
        if (*stmt).removeType == OBJECT_FUNCTION {
            if get_func_prokind(address.objectId) == PROKIND_AGGREGATE as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "\"%s\" is an aggregate function",
                        NameListToString(
                            (*castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object)).objname
                        )
                    ),
                    errhint!("Use DROP AGGREGATE to drop aggregate functions.")
                );
            }
        }

        /* Check permissions. */
        namespaceId = get_object_namespace(&raw const address);
        if !OidIsValid(namespaceId)
            || !object_ownercheck(NamespaceRelationId as Oid, namespaceId, GetUserId())
        {
            check_object_ownership(GetUserId(), (*stmt).removeType, address, object, relation);
        }

        /*
         * Make note if a temporary namespace has been accessed in this
         * transaction.
         */
        if OidIsValid(namespaceId) && isTempNamespace(namespaceId) {
            MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_ACCESSEDTEMPNAMESPACE) as c_int;
        }

        /* Release any relcache reference count, but keep lock until commit. */
        if !relation.is_null() {
            table_close(relation, NoLock);
        }

        add_exact_object_address(&raw const address, objects);
    });

    /* Here we really delete them. */
    performMultipleDeletions(objects, (*stmt).behavior, 0);

    free_object_addresses(objects);
}

/*
 * owningrel_does_not_exist_skipping
 *		Subroutine for RemoveObjects
 *
 * After determining that a specification for a rule or trigger returns that
 * the specified object does not exist, test whether its owning relation, and
 * its schema, exist or not; if they do, return false --- the trigger or rule
 * itself is missing instead.  If the owning relation or its schema do not
 * exist, fill the error message format string and name, and return true.
 */
unsafe fn owningrel_does_not_exist_skipping(
    object: *mut List,
    msg: *mut *const c_char,
    name: *mut *mut c_char,
) -> bool {
    let parent_object: *mut List;
    let parent_rel: *mut RangeVar;

    parent_object = list_copy_head(object, list_length(object).wrapping_sub(1));

    if schema_does_not_exist_skipping(parent_object, msg, name) {
        return true;
    }

    parent_rel = makeRangeVarFromNameList(parent_object);

    if !OidIsValid(RangeVarGetRelid(parent_rel, NoLock, true)) {
        *msg = c"relation \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
        *name = NameListToString(parent_object);

        return true;
    }

    false
}

/*
 * schema_does_not_exist_skipping
 *		Subroutine for RemoveObjects
 *
 * After determining that a specification for a schema-qualifiable object
 * refers to an object that does not exist, test whether the specified schema
 * exists or not.  If no schema was specified, or if the schema does exist,
 * return false -- the object itself is missing instead.  If the specified
 * schema does not exist, fill the error message format string and the
 * specified schema name, and return true.
 */
unsafe fn schema_does_not_exist_skipping(
    object: *mut List,
    msg: *mut *const c_char,
    name: *mut *mut c_char,
) -> bool {
    let rel: *mut RangeVar;

    rel = makeRangeVarFromNameList(object);

    if !(*rel).schemaname.is_null() && !OidIsValid(LookupNamespaceNoError((*rel).schemaname)) {
        *msg = c"schema \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
        *name = (*rel).schemaname;

        return true;
    }

    false
}

/*
 * type_in_list_does_not_exist_skipping
 *		Subroutine for RemoveObjects
 *
 * After determining that a specification for a function, cast, aggregate or
 * operator returns that the specified object does not exist, test whether the
 * involved datatypes, and their schemas, exist or not; if they do, return
 * false --- the original object itself is missing instead.  If the datatypes
 * or schemas do not exist, fill the error message format string and the
 * missing name, and return true.
 *
 * First parameter is a list of TypeNames.
 */
unsafe fn type_in_list_does_not_exist_skipping(
    typenames: *mut List,
    msg: *mut *const c_char,
    name: *mut *mut c_char,
) -> bool {
    let mut l: *mut ListCell;

    foreach!(l, typenames, {
        let typeName: *mut TypeName = lfirst_node::<TypeName>(T_TypeName, l);

        if !typeName.is_null() {
            if !OidIsValid(LookupTypeNameOid(null_mut(), typeName, true)) {
                /* type doesn't exist, try to find why */
                if schema_does_not_exist_skipping((*typeName).names, msg, name) {
                    return true;
                }

                *msg = c"type \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                *name = TypeNameToString(typeName);

                return true;
            }
        }
    });

    false
}

/*
 * does_not_exist_skipping
 *		Subroutine for RemoveObjects
 *
 * Generate a NOTICE stating that the named object was not found, and is
 * being skipped.  This is only relevant when "IF EXISTS" is used; otherwise,
 * get_object_address() in RemoveObjects would have thrown an ERROR.
 */
unsafe fn does_not_exist_skipping(objtype: ObjectType, object: *mut Node) {
    pg_func!(does_not_exist_skipping);

    let mut msg: *const c_char = null_mut();
    let mut name: *mut c_char = null_mut();
    let mut args: *mut c_char = null_mut();

    match objtype {
        OBJECT_ACCESS_METHOD => {
            msg = c"access method \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_TYPE | OBJECT_DOMAIN => {
            let typ: *mut TypeName = castNode::<TypeName, Node>(T_TypeName, object);

            if !schema_does_not_exist_skipping((*typ).names, &raw mut msg, &raw mut name) {
                msg = c"type \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = TypeNameToString(typ);
            }
        }
        OBJECT_COLLATION => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"collation \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_CONVERSION => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"conversion \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_SCHEMA => {
            msg = c"schema \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_STATISTIC_EXT => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"statistics object \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_TSPARSER => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"text search parser \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_TSDICTIONARY => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"text search dictionary \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_TSTEMPLATE => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"text search template \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_TSCONFIGURATION => {
            if !schema_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"text search configuration \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString(castNode::<List, Node>(T_List, object));
            }
        }
        OBJECT_EXTENSION => {
            msg = c"extension \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_FUNCTION => {
            let owa: *mut ObjectWithArgs =
                castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object);

            if !schema_does_not_exist_skipping((*owa).objname, &raw mut msg, &raw mut name)
                && !type_in_list_does_not_exist_skipping(
                    (*owa).objargs,
                    &raw mut msg,
                    &raw mut name,
                )
            {
                msg = c"function %s(%s) does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString((*owa).objname);
                args = TypeNameListToString((*owa).objargs);
            }
        }
        OBJECT_PROCEDURE => {
            let owa: *mut ObjectWithArgs =
                castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object);

            if !schema_does_not_exist_skipping((*owa).objname, &raw mut msg, &raw mut name)
                && !type_in_list_does_not_exist_skipping(
                    (*owa).objargs,
                    &raw mut msg,
                    &raw mut name,
                )
            {
                msg = c"procedure %s(%s) does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString((*owa).objname);
                args = TypeNameListToString((*owa).objargs);
            }
        }
        OBJECT_ROUTINE => {
            let owa: *mut ObjectWithArgs =
                castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object);

            if !schema_does_not_exist_skipping((*owa).objname, &raw mut msg, &raw mut name)
                && !type_in_list_does_not_exist_skipping(
                    (*owa).objargs,
                    &raw mut msg,
                    &raw mut name,
                )
            {
                msg = c"routine %s(%s) does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString((*owa).objname);
                args = TypeNameListToString((*owa).objargs);
            }
        }
        OBJECT_AGGREGATE => {
            let owa: *mut ObjectWithArgs =
                castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object);

            if !schema_does_not_exist_skipping((*owa).objname, &raw mut msg, &raw mut name)
                && !type_in_list_does_not_exist_skipping(
                    (*owa).objargs,
                    &raw mut msg,
                    &raw mut name,
                )
            {
                msg = c"aggregate %s(%s) does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString((*owa).objname);
                args = TypeNameListToString((*owa).objargs);
            }
        }
        OBJECT_OPERATOR => {
            let owa: *mut ObjectWithArgs =
                castNode::<ObjectWithArgs, Node>(T_ObjectWithArgs, object);

            if !schema_does_not_exist_skipping((*owa).objname, &raw mut msg, &raw mut name)
                && !type_in_list_does_not_exist_skipping(
                    (*owa).objargs,
                    &raw mut msg,
                    &raw mut name,
                )
            {
                msg = c"operator %s does not exist, skipping".as_ptr(); /* gettext_noop */
                name = NameListToString((*owa).objname);
            }
        }
        OBJECT_LANGUAGE => {
            msg = c"language \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_CAST => {
            if !type_in_list_does_not_exist_skipping(
                list_make1(*linitial(castNode::<List, Node>(T_List, object))),
                &raw mut msg,
                &raw mut name,
            ) && !type_in_list_does_not_exist_skipping(
                list_make1(*lsecond(castNode::<List, Node>(T_List, object))),
                &raw mut msg,
                &raw mut name,
            ) {
                /* XXX quote or no quote? */
                msg = c"cast from type %s to type %s does not exist, skipping".as_ptr(); /* gettext_noop */
                name = TypeNameToString(linitial_node::<TypeName>(
                    T_TypeName,
                    castNode::<List, Node>(T_List, object),
                ));
                args = TypeNameToString(lsecond_node::<TypeName>(
                    T_TypeName,
                    castNode::<List, Node>(T_List, object),
                ));
            }
        }
        OBJECT_TRANSFORM => {
            if !type_in_list_does_not_exist_skipping(
                list_make1(*linitial(castNode::<List, Node>(T_List, object))),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"transform for type %s language \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = TypeNameToString(linitial_node::<TypeName>(
                    T_TypeName,
                    castNode::<List, Node>(T_List, object),
                ));
                args = strVal(*lsecond(castNode::<List, Node>(T_List, object)));
            }
        }
        OBJECT_TRIGGER => {
            if !owningrel_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"trigger \"%s\" for relation \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = strVal(*llast(castNode::<List, Node>(T_List, object)));
                args = NameListToString(list_copy_head(
                    castNode::<List, Node>(T_List, object),
                    list_length(castNode::<List, Node>(T_List, object)).wrapping_sub(1),
                ));
            }
        }
        OBJECT_POLICY => {
            if !owningrel_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"policy \"%s\" for relation \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = strVal(*llast(castNode::<List, Node>(T_List, object)));
                args = NameListToString(list_copy_head(
                    castNode::<List, Node>(T_List, object),
                    list_length(castNode::<List, Node>(T_List, object)).wrapping_sub(1),
                ));
            }
        }
        OBJECT_EVENT_TRIGGER => {
            msg = c"event trigger \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_RULE => {
            if !owningrel_does_not_exist_skipping(
                castNode::<List, Node>(T_List, object),
                &raw mut msg,
                &raw mut name,
            ) {
                msg = c"rule \"%s\" for relation \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
                name = strVal(*llast(castNode::<List, Node>(T_List, object)));
                args = NameListToString(list_copy_head(
                    castNode::<List, Node>(T_List, object),
                    list_length(castNode::<List, Node>(T_List, object)).wrapping_sub(1),
                ));
            }
        }
        OBJECT_FDW => {
            msg = c"foreign-data wrapper \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_FOREIGN_SERVER => {
            msg = c"server \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }
        OBJECT_OPCLASS => {
            let opcname: *mut List = list_copy_tail(castNode::<List, Node>(T_List, object), 1);

            if !schema_does_not_exist_skipping(opcname, &raw mut msg, &raw mut name) {
                msg = c"operator class \"%s\" does not exist for access method \"%s\", skipping"
                    .as_ptr(); /* gettext_noop */
                name = NameListToString(opcname);
                args = strVal(*linitial(castNode::<List, Node>(T_List, object)));
            }
        }
        OBJECT_OPFAMILY => {
            let opfname: *mut List = list_copy_tail(castNode::<List, Node>(T_List, object), 1);

            if !schema_does_not_exist_skipping(opfname, &raw mut msg, &raw mut name) {
                msg = c"operator family \"%s\" does not exist for access method \"%s\", skipping"
                    .as_ptr(); /* gettext_noop */
                name = NameListToString(opfname);
                args = strVal(*linitial(castNode::<List, Node>(T_List, object)));
            }
        }
        OBJECT_PUBLICATION => {
            msg = c"publication \"%s\" does not exist, skipping".as_ptr(); /* gettext_noop */
            name = strVal(object);
        }

        OBJECT_COLUMN | OBJECT_DATABASE | OBJECT_FOREIGN_TABLE | OBJECT_INDEX | OBJECT_MATVIEW
        | OBJECT_ROLE | OBJECT_SEQUENCE | OBJECT_SUBSCRIPTION | OBJECT_TABLE
        | OBJECT_TABLESPACE | OBJECT_VIEW => {
            /*
             * These are handled elsewhere, so if someone gets here the code
             * is probably wrong or should be revisited.
             */
            elog!(ERROR, "unsupported object type: %d", objtype as c_int);
        }

        OBJECT_AMOP
        | OBJECT_AMPROC
        | OBJECT_ATTRIBUTE
        | OBJECT_DEFAULT
        | OBJECT_DEFACL
        | OBJECT_DOMCONSTRAINT
        | OBJECT_LARGEOBJECT
        | OBJECT_PARAMETER_ACL
        | OBJECT_PUBLICATION_EXCLUDED_REL
        | OBJECT_PUBLICATION_NAMESPACE
        | OBJECT_PUBLICATION_REL
        | OBJECT_TABCONSTRAINT
        | OBJECT_USER_MAPPING => {
            /* These are currently not used or needed. */
            elog!(ERROR, "unsupported object type: %d", objtype as c_int);
        }

        /* no default, to let compiler warn about missing case */
        _ => {}
    }
    if msg.is_null() {
        elog!(ERROR, "unrecognized object type: %d", objtype as c_int);
    }

    /*
     * msg is one of the formats set above; each takes one %s for name, and
     * the ones that set args take a second %s for it.
     */
    if args.is_null() {
        ereport!(NOTICE, errmsg(msg, name));
    } else {
        ereport!(NOTICE, errmsg(msg, name, args));
    }
}
