/*-------------------------------------------------------------------------
 * relpath.rs
 *		Shared frontend/backend code to compute pathnames of relation files
 *
 * This module also contains some logic associated with fork names.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/relpath.rs
 *
 * Ported from relpath.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int};

use pg_sys::libc::{strcmp, strlen, strncmp, strnlen};
use pg_sys::*;

pg_check_decl!(forkname_to_number(_));
pg_check_decl!(forkname_chars(_, _));
pg_check_decl!(GetDatabasePath(_, _));
pg_check_decl!(GetRelationPath(_, _, _, _, _));

/*
 * Lookup table of fork name by fork number.
 *
 * If you add a new entry, remember to update the errhint in
 * forkname_to_number() below, and update the SGML documentation for
 * pg_relation_size().
 */
/*
 * The C's designated initializers ([MAIN_FORKNUM] = "main", ...) are written
 * in fork-number order; the check below ties each position to its fork
 * number.  A `const char *const` array: a StaticConst (port/RULES.md,
 * section 12), whose bytes are the array's.
 */
#[unsafe(no_mangle)]
pub static forkNames: StaticConst<[*const c_char; MAX_FORKNUM as usize + 1]> = StaticConst([
    c"main".as_ptr(), /* [MAIN_FORKNUM] */
    c"fsm".as_ptr(),  /* [FSM_FORKNUM] */
    c"vm".as_ptr(),   /* [VISIBILITYMAP_FORKNUM] */
    c"init".as_ptr(), /* [INIT_FORKNUM] */
]);

const _: () = assert!(
    MAIN_FORKNUM == 0
        && FSM_FORKNUM == 1
        && VISIBILITYMAP_FORKNUM == 2
        && INIT_FORKNUM == 3
        && MAX_FORKNUM == INIT_FORKNUM as _
);

/*
 * StaticAssertDecl(lengthof(forkNames) == (MAX_FORKNUM + 1),
 *                  "array length mismatch");
 * (the array's length is MAX_FORKNUM + 1 by its type)
 */

/*
 * forkname_to_number - look up fork number by name
 *
 * In backend, we throw an error for no match; in frontend, we just
 * return InvalidForkNumber.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn forkname_to_number(forkName: *const c_char) -> ForkNumber {
    pg_func!(forkname_to_number);
    let mut forkNum: ForkNumber;

    forkNum = 0;
    while forkNum as c_int <= MAX_FORKNUM as c_int {
        if strcmp(forkNames.0[forkNum as usize], forkName) == 0 {
            return forkNum;
        }
        forkNum += 1;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        errmsg!("invalid fork name"),
        errhint!("Valid fork names are \"main\", \"fsm\", \"vm\", and \"init\".")
    );

    #[allow(unreachable_code)]
    InvalidForkNumber
}

/*
 * forkname_chars
 *		We use this to figure out whether a filename could be a relation
 *		fork (as opposed to an oddly named stray file that somehow ended
 *		up in the database directory).  If the passed string begins with
 *		a fork name (other than the main fork name), we return its length,
 *		and set *fork (if not NULL) to the fork number.  If not, we return 0.
 *
 * Note that the present coding assumes that there are no fork names which
 * are prefixes of other fork names.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn forkname_chars(str: *const c_char, fork: *mut ForkNumber) -> c_int {
    let mut forkNum: ForkNumber;

    forkNum = 1;
    while forkNum as c_int <= MAX_FORKNUM as c_int {
        let len: c_int = strlen(forkNames.0[forkNum as usize]) as c_int;

        if strncmp(forkNames.0[forkNum as usize], str, len as usize) == 0 {
            if !fork.is_null() {
                *fork = forkNum;
            }
            return len;
        }
        forkNum += 1;
    }
    if !fork.is_null() {
        *fork = InvalidForkNumber;
    }
    0
}

/*
 * GetDatabasePath - construct path to a database directory
 *
 * Result is a palloc'd string.
 *
 * XXX this must agree with GetRelationPath()!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetDatabasePath(dbOid: Oid, spcOid: Oid) -> *mut c_char {
    pg_func!(GetDatabasePath);
    if spcOid == GLOBALTABLESPACE_OID as Oid {
        /* Shared system relations live in {datadir}/global */
        Assert!(dbOid == 0);
        pstrdup(c"global".as_ptr())
    } else if spcOid == DEFAULTTABLESPACE_OID as Oid {
        /* The default tablespace is {datadir}/base */
        psprintf!("base/%u", dbOid)
    } else {
        /* All other tablespaces are accessed via symlinks */
        psprintf!(
            "%s/%u/%s/%u",
            PG_TBLSPC_DIR,
            spcOid,
            TABLESPACE_VERSION_DIRECTORY,
            dbOid
        )
    }
}

/*
 * GetRelationPath - construct path to a relation's file
 *
 * The result is returned in-place as a struct, to make it suitable for use in
 * critical sections etc.
 *
 * Note: ideally, procNumber would be declared as type ProcNumber, but
 * relpath.h would have to include a backend-only header to do that; doesn't
 * seem worth the trouble considering ProcNumber is just int anyway.
 */
/*
 * forkNames[forkNumber] is read as the C reads it, with no range check:
 * every caller passes a valid fork number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRelationPath(
    dbOid: Oid,
    spcOid: Oid,
    relNumber: RelFileNumber,
    procNumber: c_int,
    forkNumber: ForkNumber,
) -> RelPathStr {
    pg_func!(GetRelationPath);
    /* uninitialized in the C; only the string up to its NUL is defined */
    let mut rp: RelPathStr = core::mem::zeroed();

    if spcOid == GLOBALTABLESPACE_OID as Oid {
        /* Shared system relations live in {datadir}/global */
        Assert!(dbOid == 0);
        Assert!(procNumber == INVALID_PROC_NUMBER as c_int);
        if forkNumber != MAIN_FORKNUM {
            sprintf!(
                rp.str_.as_mut_ptr(),
                "global/%u_%s",
                relNumber,
                fork_name(forkNumber)
            );
        } else {
            sprintf!(rp.str_.as_mut_ptr(), "global/%u", relNumber);
        }
    } else if spcOid == DEFAULTTABLESPACE_OID as Oid {
        /* The default tablespace is {datadir}/base */
        if procNumber == INVALID_PROC_NUMBER as c_int {
            if forkNumber != MAIN_FORKNUM {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "base/%u/%u_%s",
                    dbOid,
                    relNumber,
                    fork_name(forkNumber)
                );
            } else {
                sprintf!(rp.str_.as_mut_ptr(), "base/%u/%u", dbOid, relNumber);
            }
        } else {
            if forkNumber != MAIN_FORKNUM {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "base/%u/t%d_%u_%s",
                    dbOid,
                    procNumber,
                    relNumber,
                    fork_name(forkNumber)
                );
            } else {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "base/%u/t%d_%u",
                    dbOid,
                    procNumber,
                    relNumber
                );
            }
        }
    } else {
        /* All other tablespaces are accessed via symlinks */
        if procNumber == INVALID_PROC_NUMBER as c_int {
            if forkNumber != MAIN_FORKNUM {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "%s/%u/%s/%u/%u_%s",
                    PG_TBLSPC_DIR,
                    spcOid,
                    TABLESPACE_VERSION_DIRECTORY,
                    dbOid,
                    relNumber,
                    fork_name(forkNumber)
                );
            } else {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "%s/%u/%s/%u/%u",
                    PG_TBLSPC_DIR,
                    spcOid,
                    TABLESPACE_VERSION_DIRECTORY,
                    dbOid,
                    relNumber
                );
            }
        } else {
            if forkNumber != MAIN_FORKNUM {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "%s/%u/%s/%u/t%d_%u_%s",
                    PG_TBLSPC_DIR,
                    spcOid,
                    TABLESPACE_VERSION_DIRECTORY,
                    dbOid,
                    procNumber,
                    relNumber,
                    fork_name(forkNumber)
                );
            } else {
                sprintf!(
                    rp.str_.as_mut_ptr(),
                    "%s/%u/%s/%u/t%d_%u",
                    PG_TBLSPC_DIR,
                    spcOid,
                    TABLESPACE_VERSION_DIRECTORY,
                    dbOid,
                    procNumber,
                    relNumber
                );
            }
        }
    }

    Assert!(strnlen(rp.str_.as_ptr(), REL_PATH_STR_MAXLEN + 1) <= REL_PATH_STR_MAXLEN);

    rp
}

/* forkNames[forkNumber], unchecked as in the C */
#[inline(always)]
unsafe fn fork_name(forkNumber: ForkNumber) -> *const c_char {
    *forkNames.0.as_ptr().offset(forkNumber as isize)
}

/* forkNames has the element type its header (common/relpath.h) declares. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [*const c_char; 0] = &raw const pg_sys::forkNames;
        let _: *const [*const c_char; MAX_FORKNUM as usize + 1] = &raw const forkNames.0;
    }
};
