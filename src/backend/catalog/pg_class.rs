/*-------------------------------------------------------------------------
 *
 * pg_class.rs
 *	  routines to support manipulation of the pg_class relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_class.rs
 *
 * Ported from pg_class.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::*;

pg_check_decl!(errdetail_relkind_not_supported(_));

/*
 * Issue an errdetail() informing that the relkind is not supported for this
 * operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdetail_relkind_not_supported(relkind: c_char) -> c_int {
    pg_func!(errdetail_relkind_not_supported);

    /* the RELKIND_* constants are ASCII characters; compared as unsigned bytes */
    match relkind as u8 {
        RELKIND_RELATION => errdetail!("This operation is not supported for tables."),
        RELKIND_INDEX => errdetail!("This operation is not supported for indexes."),
        RELKIND_SEQUENCE => errdetail!("This operation is not supported for sequences."),
        RELKIND_TOASTVALUE => errdetail!("This operation is not supported for TOAST tables."),
        RELKIND_VIEW => errdetail!("This operation is not supported for views."),
        RELKIND_MATVIEW => errdetail!("This operation is not supported for materialized views."),
        RELKIND_COMPOSITE_TYPE => {
            errdetail!("This operation is not supported for composite types.")
        }
        RELKIND_FOREIGN_TABLE => errdetail!("This operation is not supported for foreign tables."),
        RELKIND_PARTITIONED_TABLE => {
            errdetail!("This operation is not supported for partitioned tables.")
        }
        RELKIND_PARTITIONED_INDEX => {
            errdetail!("This operation is not supported for partitioned indexes.")
        }
        _ => {
            /* the char is promoted to int for %c */
            elog!(ERROR, "unrecognized relkind: '%c'", relkind as c_int);
            #[allow(unreachable_code)]
            0
        }
    }
}
