//! Twins of src/include/access/syncscan.h.

/*
 * ```c
 * #ifdef TRACE_SYNCSCAN
 * extern PGDLLIMPORT bool trace_syncscan;
 * #endif
 * ```
 *
 * TRACE_SYNCSCAN is a developer-only symbol of pg_config_manual.h that no
 * supported build defines, so bindgen never sees this declaration.  It is
 * written out here under the cfg of the same name for the trace_syncscan
 * entry of the table utils/misc/guc_tables.rs includes.
 */
#[cfg(TRACE_SYNCSCAN)]
unsafe extern "C" {
    pub static mut trace_syncscan: bool;
}
