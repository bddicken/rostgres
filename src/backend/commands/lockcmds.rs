/*-------------------------------------------------------------------------
 *
 * lockcmds.rs
 *	  LOCK command support code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/lockcmds.rs
 *
 * Ported from lockcmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(LockTableCommand(_));

/*
 * LOCK TABLE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockTableCommand(lockstmt: *mut LockStmt) {
    let mut p: *mut ListCell;

    /*
     * Iterate over the list and process the named relations one at a time
     */
    foreach!(p, (*lockstmt).relations, {
        let rv: *mut RangeVar = *lfirst(p) as *mut RangeVar;
        let recurse: bool = (*rv).inh;
        let reloid: Oid;

        /* the int result of the conditional is converted to uint32 */
        reloid = RangeVarGetRelidExtended(
            rv,
            (*lockstmt).mode,
            (if (*lockstmt).nowait {
                RVR_NOWAIT as c_int
            } else {
                0
            }) as uint32,
            Some(RangeVarCallbackForLockTable),
            (&raw mut (*lockstmt).mode) as *mut c_void,
        );

        if get_rel_relkind(reloid) == RELKIND_VIEW as c_char {
            LockViewRecurse(reloid, (*lockstmt).mode, (*lockstmt).nowait, null_mut());
        } else if recurse {
            LockTableRecurse(reloid, (*lockstmt).mode, (*lockstmt).nowait);
        }
    });
}

/*
 * Before acquiring a table lock on the named table, check whether we have
 * permission to do so.
 */
#[allow(unused_variables)]
unsafe extern "C" fn RangeVarCallbackForLockTable(
    rv: *const RangeVar,
    relid: Oid,
    oldrelid: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForLockTable);

    let lockmode: LOCKMODE = *(arg as *mut LOCKMODE);
    let relkind: c_char;
    let relpersistence: c_char;
    let aclresult: AclResult;

    if !OidIsValid(relid) {
        return; /* doesn't exist, so no permissions check */
    }
    relkind = get_rel_relkind(relid);
    if relkind == 0 {
        return; /* woops, concurrently dropped; no permissions
         * check */
    }

    /* Currently, we only allow plain tables or views to be locked */
    if relkind != RELKIND_RELATION as c_char
        && relkind != RELKIND_PARTITIONED_TABLE as c_char
        && relkind != RELKIND_VIEW as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot lock relation \"%s\"", (*rv).relname),
            errdetail_relkind_not_supported(relkind)
        );
    }

    /*
     * Make note if a temporary relation has been accessed in this
     * transaction.
     */
    relpersistence = get_rel_persistence(relid);
    if relpersistence == RELPERSISTENCE_TEMP as c_char {
        /* int |= unsigned int: computed in unsigned int, converted back */
        MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_ACCESSEDTEMPNAMESPACE) as c_int;
    }

    /* Check permissions. */
    aclresult = LockTableAclCheck(relid, lockmode, GetUserId());
    if aclresult != ACLCHECK_OK {
        aclcheck_error(
            aclresult,
            get_relkind_objtype(get_rel_relkind(relid)),
            (*rv).relname,
        );
    }
}

/*
 * Apply LOCK TABLE recursively over an inheritance tree
 *
 * This doesn't check permission to perform LOCK TABLE on the child tables,
 * because getting here means that the user has permission to lock the
 * parent which is enough.
 */
unsafe fn LockTableRecurse(reloid: Oid, lockmode: LOCKMODE, nowait: bool) {
    pg_func!(LockTableRecurse);

    let children: *mut List;
    let mut lc: *mut ListCell;

    children = find_all_inheritors(reloid, NoLock, null_mut());

    foreach!(lc, children, {
        let childreloid: Oid = lfirst_oid(lc);

        /* Parent already locked. */
        if childreloid == reloid {
            continue;
        }

        if !nowait {
            LockRelationOid(childreloid, lockmode);
        } else if !ConditionalLockRelationOid(childreloid, lockmode) {
            /* try to throw error by name; relation could be deleted... */
            let relname: *mut c_char = get_rel_name(childreloid);

            if relname.is_null() {
                continue; /* child concurrently dropped, just skip it */
            }
            ereport!(
                ERROR,
                errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                errmsg!("could not obtain lock on relation \"%s\"", relname)
            );
        }

        /*
         * Even if we got the lock, child might have been concurrently
         * dropped. If so, we can skip it.
         */
        if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum(childreloid)) {
            /* Release useless lock */
            UnlockRelationOid(childreloid, lockmode);
            continue;
        }
    });
}

/*
 * Apply LOCK TABLE recursively over a view
 *
 * All tables and views appearing in the view definition query are locked
 * recursively with the same lock mode.
 */

#[repr(C)]
struct LockViewRecurse_context {
    lockmode: LOCKMODE,        /* lock mode to use */
    nowait: bool,              /* no wait mode */
    check_as_user: Oid,        /* user for checking the privilege */
    viewoid: Oid,              /* OID of the view to be locked */
    ancestor_views: *mut List, /* OIDs of ancestor views */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<LockViewRecurse_context>() == 24);
const _: () = assert!(offset_of!(LockViewRecurse_context, lockmode) == 0);
const _: () = assert!(offset_of!(LockViewRecurse_context, nowait) == 4);
const _: () = assert!(offset_of!(LockViewRecurse_context, check_as_user) == 8);
const _: () = assert!(offset_of!(LockViewRecurse_context, viewoid) == 12);
const _: () = assert!(offset_of!(LockViewRecurse_context, ancestor_views) == 16);

unsafe extern "C" fn LockViewRecurse_walker(
    node: *mut Node,
    context: *mut LockViewRecurse_context,
) -> bool {
    pg_func!(LockViewRecurse_walker);

    if node.is_null() {
        return false;
    }

    if IsA(node, T_Query) {
        let query: *mut Query = node as *mut Query;
        let mut rtable: *mut ListCell;

        foreach!(rtable, (*query).rtable, {
            let rte: *mut RangeTblEntry = *lfirst(rtable) as *mut RangeTblEntry;
            let aclresult: AclResult;

            let relid: Oid = (*rte).relid;
            let relkind: c_char = (*rte).relkind;
            let relname: *mut c_char = get_rel_name(relid);

            /* Currently, we only allow plain tables or views to be locked. */
            if relkind != RELKIND_RELATION as c_char
                && relkind != RELKIND_PARTITIONED_TABLE as c_char
                && relkind != RELKIND_VIEW as c_char
            {
                continue;
            }

            /*
             * We might be dealing with a self-referential view.  If so, we
             * can just stop recursing, since we already locked it.
             */
            if list_member_oid((*context).ancestor_views, relid) {
                continue;
            }

            /*
             * Check permissions as the specified user.  This will either be
             * the view owner or the current user.
             */
            aclresult = LockTableAclCheck(relid, (*context).lockmode, (*context).check_as_user);
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, get_relkind_objtype(relkind), relname);
            }

            /* We have enough rights to lock the relation; do so. */
            if !(*context).nowait {
                LockRelationOid(relid, (*context).lockmode);
            } else if !ConditionalLockRelationOid(relid, (*context).lockmode) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                    errmsg!("could not obtain lock on relation \"%s\"", relname)
                );
            }

            if relkind == RELKIND_VIEW as c_char {
                LockViewRecurse(
                    relid,
                    (*context).lockmode,
                    (*context).nowait,
                    (*context).ancestor_views,
                );
            } else if (*rte).inh {
                LockTableRecurse(relid, (*context).lockmode, (*context).nowait);
            }
        });

        /* QTW_IGNORE_JOINALIASES is an int, the flags parameter's type */
        return query_tree_walker(
            query,
            LockViewRecurse_walker,
            context,
            QTW_IGNORE_JOINALIASES as c_int,
        );
    }

    expression_tree_walker(node, LockViewRecurse_walker, context)
}

/* the last assignment to context.ancestor_views is never read, as in the C */
#[allow(unused_assignments)]
unsafe fn LockViewRecurse(
    reloid: Oid,
    lockmode: LOCKMODE,
    nowait: bool,
    ancestor_views: *mut List,
) {
    /* uninitialized in the C */
    let mut context: LockViewRecurse_context = LockViewRecurse_context {
        lockmode: 0,
        nowait: false,
        check_as_user: 0,
        viewoid: 0,
        ancestor_views: null_mut(),
    };
    let view: Relation;
    let viewquery: *mut Query;

    /* caller has already locked the view */
    view = table_open(reloid, NoLock);
    viewquery = get_view_query(view);

    /*
     * If the view has the security_invoker property set, check permissions as
     * the current user.  Otherwise, check permissions as the view owner.
     */
    context.lockmode = lockmode;
    context.nowait = nowait;
    if RelationHasSecurityInvoker(view) {
        context.check_as_user = GetUserId();
    } else {
        context.check_as_user = (*(*view).rd_rel).relowner;
    }
    context.viewoid = reloid;
    context.ancestor_views = lappend_oid(ancestor_views, reloid);

    LockViewRecurse_walker(viewquery as *mut Node, &raw mut context);

    context.ancestor_views = list_delete_last(context.ancestor_views);

    table_close(view, NoLock);
}

/*
 * Check whether the current user is permitted to lock this relation.
 */
unsafe fn LockTableAclCheck(reloid: Oid, lockmode: LOCKMODE, userid: Oid) -> AclResult {
    let aclresult: AclResult;
    let mut aclmask: AclMode;

    /* any of these privileges permit any lock mode */
    /* the int OR is converted to AclMode (uint64) */
    aclmask = (ACL_MAINTAIN | ACL_UPDATE | ACL_DELETE | ACL_TRUNCATE) as AclMode;

    /* SELECT privileges also permit ACCESS SHARE and below */
    if lockmode <= AccessShareLock {
        aclmask |= ACL_SELECT as AclMode;
    }

    /* INSERT privileges also permit ROW EXCLUSIVE and below */
    if lockmode <= RowExclusiveLock {
        aclmask |= ACL_INSERT as AclMode;
    }

    aclresult = pg_class_aclcheck(reloid, userid, aclmask);

    aclresult
}
