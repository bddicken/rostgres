/*
 * rmgr.rs
 *
 * Resource managers definition
 *
 * src/backend/access/transam/rmgr.rs
 *
 * Ported from rmgr.c.
 */

use core::ffi::*;
use core::ptr::null;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(RmgrStartup());
pg_check_decl!(RmgrCleanup());
pg_check_decl!(RmgrNotFound(_));
pg_check_decl!(RegisterCustomRmgr(_, _));
pg_check_decl!(pg_get_wal_resource_managers(_));

/* includes needed for "access/rmgrlist.h" */
/* IWYU pragma: begin_keep */
/* IWYU pragma: end_keep */

/* must be kept in sync with RmgrData definition in xlog_internal.h */
/*
 * #define PG_RMGR(symname,name,redo,desc,identify,startup,cleanup,mask,decode) \
 *	{ name, redo, desc, identify, startup, cleanup, mask, decode },
 *
 * RmgrData	RmgrTable[RM_MAX_ID + 1] = {
 * #include "access/rmgrlist.h"
 * };
 *
 * The entries below are access/rmgrlist.h's PG_RMGR lines, one for one and
 * in the list's order (port/tools checks this by script against the
 * header), each as the macro expands it.  The C initializer gives entries
 * by position, so the list's n'th line is RmgrTable[n]; the entries after
 * the list are zero, as the C's are.
 */
const RmgrList: [RmgrData; 22] = [
    /* PG_RMGR(RM_XLOG_ID, "XLOG", xlog_redo, xlog_desc, xlog_identify, NULL, NULL, NULL, xlog_decode) */
    RmgrData {
        rm_name: c"XLOG".as_ptr(),
        rm_redo: Some(xlog_redo),
        rm_desc: Some(xlog_desc),
        rm_identify: Some(xlog_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: Some(xlog_decode),
    },
    /* PG_RMGR(RM_XACT_ID, "Transaction", xact_redo, xact_desc, xact_identify, NULL, NULL, NULL, xact_decode) */
    RmgrData {
        rm_name: c"Transaction".as_ptr(),
        rm_redo: Some(xact_redo),
        rm_desc: Some(xact_desc),
        rm_identify: Some(xact_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: Some(xact_decode),
    },
    /* PG_RMGR(RM_SMGR_ID, "Storage", smgr_redo, smgr_desc, smgr_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"Storage".as_ptr(),
        rm_redo: Some(smgr_redo),
        rm_desc: Some(smgr_desc),
        rm_identify: Some(smgr_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_CLOG_ID, "CLOG", clog_redo, clog_desc, clog_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"CLOG".as_ptr(),
        rm_redo: Some(clog_redo),
        rm_desc: Some(clog_desc),
        rm_identify: Some(clog_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_DBASE_ID, "Database", dbase_redo, dbase_desc, dbase_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"Database".as_ptr(),
        rm_redo: Some(dbase_redo),
        rm_desc: Some(dbase_desc),
        rm_identify: Some(dbase_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_TBLSPC_ID, "Tablespace", tblspc_redo, tblspc_desc, tblspc_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"Tablespace".as_ptr(),
        rm_redo: Some(tblspc_redo),
        rm_desc: Some(tblspc_desc),
        rm_identify: Some(tblspc_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_MULTIXACT_ID, "MultiXact", multixact_redo, multixact_desc, multixact_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"MultiXact".as_ptr(),
        rm_redo: Some(multixact_redo),
        rm_desc: Some(multixact_desc),
        rm_identify: Some(multixact_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_RELMAP_ID, "RelMap", relmap_redo, relmap_desc, relmap_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"RelMap".as_ptr(),
        rm_redo: Some(relmap_redo),
        rm_desc: Some(relmap_desc),
        rm_identify: Some(relmap_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_STANDBY_ID, "Standby", standby_redo, standby_desc, standby_identify, NULL, NULL, NULL, standby_decode) */
    RmgrData {
        rm_name: c"Standby".as_ptr(),
        rm_redo: Some(standby_redo),
        rm_desc: Some(standby_desc),
        rm_identify: Some(standby_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: Some(standby_decode),
    },
    /* PG_RMGR(RM_HEAP2_ID, "Heap2", heap2_redo, heap2_desc, heap2_identify, NULL, NULL, heap_mask, heap2_decode) */
    RmgrData {
        rm_name: c"Heap2".as_ptr(),
        rm_redo: Some(heap2_redo),
        rm_desc: Some(heap2_desc),
        rm_identify: Some(heap2_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: Some(heap_mask),
        rm_decode: Some(heap2_decode),
    },
    /* PG_RMGR(RM_HEAP_ID, "Heap", heap_redo, heap_desc, heap_identify, NULL, NULL, heap_mask, heap_decode) */
    RmgrData {
        rm_name: c"Heap".as_ptr(),
        rm_redo: Some(heap_redo),
        rm_desc: Some(heap_desc),
        rm_identify: Some(heap_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: Some(heap_mask),
        rm_decode: Some(heap_decode),
    },
    /* PG_RMGR(RM_BTREE_ID, "Btree", btree_redo, btree_desc, btree_identify, btree_xlog_startup, btree_xlog_cleanup, btree_mask, NULL) */
    RmgrData {
        rm_name: c"Btree".as_ptr(),
        rm_redo: Some(btree_redo),
        rm_desc: Some(btree_desc),
        rm_identify: Some(btree_identify),
        rm_startup: Some(btree_xlog_startup),
        rm_cleanup: Some(btree_xlog_cleanup),
        rm_mask: Some(btree_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_HASH_ID, "Hash", hash_redo, hash_desc, hash_identify, NULL, NULL, hash_mask, NULL) */
    RmgrData {
        rm_name: c"Hash".as_ptr(),
        rm_redo: Some(hash_redo),
        rm_desc: Some(hash_desc),
        rm_identify: Some(hash_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: Some(hash_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_GIN_ID, "Gin", gin_redo, gin_desc, gin_identify, gin_xlog_startup, gin_xlog_cleanup, gin_mask, NULL) */
    RmgrData {
        rm_name: c"Gin".as_ptr(),
        rm_redo: Some(gin_redo),
        rm_desc: Some(gin_desc),
        rm_identify: Some(gin_identify),
        rm_startup: Some(gin_xlog_startup),
        rm_cleanup: Some(gin_xlog_cleanup),
        rm_mask: Some(gin_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_GIST_ID, "Gist", gist_redo, gist_desc, gist_identify, gist_xlog_startup, gist_xlog_cleanup, gist_mask, NULL) */
    RmgrData {
        rm_name: c"Gist".as_ptr(),
        rm_redo: Some(gist_redo),
        rm_desc: Some(gist_desc),
        rm_identify: Some(gist_identify),
        rm_startup: Some(gist_xlog_startup),
        rm_cleanup: Some(gist_xlog_cleanup),
        rm_mask: Some(gist_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_SEQ_ID, "Sequence", seq_redo, seq_desc, seq_identify, NULL, NULL, seq_mask, NULL) */
    RmgrData {
        rm_name: c"Sequence".as_ptr(),
        rm_redo: Some(seq_redo),
        rm_desc: Some(seq_desc),
        rm_identify: Some(seq_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: Some(seq_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_SPGIST_ID, "SPGist", spg_redo, spg_desc, spg_identify, spg_xlog_startup, spg_xlog_cleanup, spg_mask, NULL) */
    RmgrData {
        rm_name: c"SPGist".as_ptr(),
        rm_redo: Some(spg_redo),
        rm_desc: Some(spg_desc),
        rm_identify: Some(spg_identify),
        rm_startup: Some(spg_xlog_startup),
        rm_cleanup: Some(spg_xlog_cleanup),
        rm_mask: Some(spg_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_BRIN_ID, "BRIN", brin_redo, brin_desc, brin_identify, NULL, NULL, brin_mask, NULL) */
    RmgrData {
        rm_name: c"BRIN".as_ptr(),
        rm_redo: Some(brin_redo),
        rm_desc: Some(brin_desc),
        rm_identify: Some(brin_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: Some(brin_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_COMMIT_TS_ID, "CommitTs", commit_ts_redo, commit_ts_desc, commit_ts_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"CommitTs".as_ptr(),
        rm_redo: Some(commit_ts_redo),
        rm_desc: Some(commit_ts_desc),
        rm_identify: Some(commit_ts_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_REPLORIGIN_ID, "ReplicationOrigin", replorigin_redo, replorigin_desc, replorigin_identify, NULL, NULL, NULL, NULL) */
    RmgrData {
        rm_name: c"ReplicationOrigin".as_ptr(),
        rm_redo: Some(replorigin_redo),
        rm_desc: Some(replorigin_desc),
        rm_identify: Some(replorigin_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    },
    /* PG_RMGR(RM_GENERIC_ID, "Generic", generic_redo, generic_desc, generic_identify, NULL, NULL, generic_mask, NULL) */
    RmgrData {
        rm_name: c"Generic".as_ptr(),
        rm_redo: Some(generic_redo),
        rm_desc: Some(generic_desc),
        rm_identify: Some(generic_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: Some(generic_mask),
        rm_decode: None,
    },
    /* PG_RMGR(RM_LOGICALMSG_ID, "LogicalMessage", logicalmsg_redo, logicalmsg_desc, logicalmsg_identify, NULL, NULL, NULL, logicalmsg_decode) */
    RmgrData {
        rm_name: c"LogicalMessage".as_ptr(),
        rm_redo: Some(logicalmsg_redo),
        rm_desc: Some(logicalmsg_desc),
        rm_identify: Some(logicalmsg_identify),
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: Some(logicalmsg_decode),
    },
];

/* the list is the built-in resource managers, numbered from 0 as RmgrIds numbers them */
const _: () = assert!(RmgrList.len() == RM_N_BUILTIN_IDS as usize);
const _: () = assert!(RM_N_BUILTIN_IDS as usize <= RM_MAX_ID as usize + 1);

#[unsafe(no_mangle)]
pub static mut RmgrTable: [RmgrData; RM_MAX_ID as usize + 1] = {
    let mut table: [RmgrData; RM_MAX_ID as usize + 1] = [RmgrData {
        rm_name: null(),
        rm_redo: None,
        rm_desc: None,
        rm_identify: None,
        rm_startup: None,
        rm_cleanup: None,
        rm_mask: None,
        rm_decode: None,
    }; RM_MAX_ID as usize + 1];
    let mut i: usize = 0;

    while i < RmgrList.len() {
        table[i] = RmgrList[i];
        i += 1;
    }
    table
};

/* &RmgrTable[rmid] */
#[inline(always)]
unsafe fn RmgrTable_at(rmid: c_int) -> *mut RmgrData {
    (&raw mut RmgrTable)
        .cast::<RmgrData>()
        .offset(rmid as isize)
}

/*
 * Start up all resource managers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RmgrStartup() {
    let mut rmid: c_int = 0;
    while rmid <= RM_MAX_ID {
        /* (the int is converted to the RmgrId parameter; it is at most RM_MAX_ID) */
        if !RmgrIdExists(rmid as RmgrId) {
            rmid += 1;
            continue;
        }

        if (*RmgrTable_at(rmid)).rm_startup.is_some() {
            (*RmgrTable_at(rmid)).rm_startup.unwrap_unchecked()();
        }
        rmid += 1;
    }
}

/*
 * Clean up all resource managers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RmgrCleanup() {
    let mut rmid: c_int = 0;
    while rmid <= RM_MAX_ID {
        /* (the int is converted to the RmgrId parameter; it is at most RM_MAX_ID) */
        if !RmgrIdExists(rmid as RmgrId) {
            rmid += 1;
            continue;
        }

        if (*RmgrTable_at(rmid)).rm_cleanup.is_some() {
            (*RmgrTable_at(rmid)).rm_cleanup.unwrap_unchecked()();
        }
        rmid += 1;
    }
}

/*
 * Emit ERROR when we encounter a record with an RmgrId we don't
 * recognize.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RmgrNotFound(rmid: RmgrId) {
    pg_func!(RmgrNotFound);

    /* (the uint8 is promoted to int for %d) */
    ereport!(
        ERROR,
        errmsg!("resource manager with ID %d not registered", rmid as c_int),
        errhint!(
            "Include the extension module that implements this resource manager in \"shared_preload_libraries\"."
        )
    );
}

/*
 * Register a new custom WAL resource manager.
 *
 * Resource manager IDs must be globally unique across all extensions. Refer
 * to https://wiki.postgresql.org/wiki/CustomWALResourceManagers to reserve a
 * unique RmgrId for your extension, to avoid conflicts with other extension
 * developers. During development, use RM_EXPERIMENTAL_ID to avoid needlessly
 * reserving a new ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterCustomRmgr(rmid: RmgrId, rmgr: *const RmgrData) {
    pg_func!(RegisterCustomRmgr);

    if (*rmgr).rm_name.is_null() || strlen((*rmgr).rm_name) == 0 {
        ereport!(
            ERROR,
            errmsg!("custom resource manager name is invalid"),
            errhint!("Provide a non-empty name for the custom resource manager.")
        );
    }

    /* (the uint8 is converted to the int parameter, and promoted to int for %d) */
    if !RmgrIdIsCustom(rmid as c_int) {
        ereport!(
            ERROR,
            errmsg!(
                "custom resource manager ID %d is out of range",
                rmid as c_int
            ),
            errhint!(
                "Provide a custom resource manager ID between %d and %d.",
                RM_MIN_CUSTOM_ID,
                RM_MAX_CUSTOM_ID
            )
        );
    }

    if !process_shared_preload_libraries_in_progress {
        ereport!(
            ERROR,
            errmsg!(
                "failed to register custom resource manager \"%s\" with ID %d",
                (*rmgr).rm_name,
                rmid as c_int
            ),
            errdetail!(
                "Custom resource manager must be registered while initializing modules in \"shared_preload_libraries\"."
            )
        );
    }

    if !(*RmgrTable_at(rmid as c_int)).rm_name.is_null() {
        ereport!(
            ERROR,
            errmsg!(
                "failed to register custom resource manager \"%s\" with ID %d",
                (*rmgr).rm_name,
                rmid as c_int
            ),
            errdetail!(
                "Custom resource manager \"%s\" already registered with the same ID.",
                (*RmgrTable_at(rmid as c_int)).rm_name
            )
        );
    }

    /* check for existing rmgr with the same name */
    let mut existing_rmid: c_int = 0;
    while existing_rmid <= RM_MAX_ID {
        /* (the int is converted to the RmgrId parameter; it is at most RM_MAX_ID) */
        if !RmgrIdExists(existing_rmid as RmgrId) {
            existing_rmid += 1;
            continue;
        }

        if pg_strcasecmp((*RmgrTable_at(existing_rmid)).rm_name, (*rmgr).rm_name) == 0 {
            ereport!(
                ERROR,
                errmsg!(
                    "failed to register custom resource manager \"%s\" with ID %d",
                    (*rmgr).rm_name,
                    rmid as c_int
                ),
                errdetail!(
                    "Existing resource manager with ID %d has the same name.",
                    existing_rmid
                )
            );
        }
        existing_rmid += 1;
    }

    /* register it */
    *RmgrTable_at(rmid as c_int) = *rmgr;
    ereport!(
        LOG,
        errmsg!(
            "registered custom resource manager \"%s\" with ID %d",
            (*rmgr).rm_name,
            rmid as c_int
        )
    );
}

/* SQL SRF showing loaded resource managers */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_wal_resource_managers(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_GET_RESOURCE_MANAGERS_COLS 3 */
    const PG_GET_RESOURCE_MANAGERS_COLS: usize = 3;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    /* uninitialized in the C; every element is set before each use */
    let mut values: [Datum; PG_GET_RESOURCE_MANAGERS_COLS] = [0; PG_GET_RESOURCE_MANAGERS_COLS];
    let nulls: [bool; PG_GET_RESOURCE_MANAGERS_COLS] = [false; PG_GET_RESOURCE_MANAGERS_COLS];

    InitMaterializedSRF(fcinfo, 0);

    let mut rmid: c_int = 0;
    while rmid <= RM_MAX_ID {
        /* (the int is converted to the RmgrId parameters; it is at most RM_MAX_ID) */
        if !RmgrIdExists(rmid as RmgrId) {
            rmid += 1;
            continue;
        }
        values[0] = Int32GetDatum(rmid);
        values[1] = CStringGetTextDatum(GetRmgr(rmid as RmgrId).rm_name);
        values[2] = BoolGetDatum(RmgrIdIsBuiltin(rmid));
        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        rmid += 1;
    }

    0 as Datum
}
