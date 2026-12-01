/*-------------------------------------------------------------------------
 *
 * pgstatfuncs.rs
 *	  Functions for accessing various forms of statistics data
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/pgstatfuncs.rs
 *
 * Ported from pgstatfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::{null_mut, read_volatile};

use pg_sys::libc::{AF_INET, NI_MAXHOST, NI_NUMERICHOST, atoi, memset, strcmp};
use pg_sys::*;

pg_check_decl!(pg_stat_get_analyze_count(_));
pg_check_decl!(pg_stat_get_autoanalyze_count(_));
pg_check_decl!(pg_stat_get_autovacuum_count(_));
pg_check_decl!(pg_stat_get_blocks_fetched(_));
pg_check_decl!(pg_stat_get_blocks_hit(_));
pg_check_decl!(pg_stat_get_dead_tuples(_));
pg_check_decl!(pg_stat_get_ins_since_vacuum(_));
pg_check_decl!(pg_stat_get_live_tuples(_));
pg_check_decl!(pg_stat_get_mod_since_analyze(_));
pg_check_decl!(pg_stat_get_numscans(_));
pg_check_decl!(pg_stat_get_tuples_deleted(_));
pg_check_decl!(pg_stat_get_tuples_fetched(_));
pg_check_decl!(pg_stat_get_tuples_hot_updated(_));
pg_check_decl!(pg_stat_get_tuples_newpage_updated(_));
pg_check_decl!(pg_stat_get_tuples_inserted(_));
pg_check_decl!(pg_stat_get_tuples_returned(_));
pg_check_decl!(pg_stat_get_tuples_updated(_));
pg_check_decl!(pg_stat_get_vacuum_count(_));
pg_check_decl!(pg_stat_get_total_vacuum_time(_));
pg_check_decl!(pg_stat_get_total_autovacuum_time(_));
pg_check_decl!(pg_stat_get_total_analyze_time(_));
pg_check_decl!(pg_stat_get_total_autoanalyze_time(_));
pg_check_decl!(pg_stat_get_last_analyze_time(_));
pg_check_decl!(pg_stat_get_last_autoanalyze_time(_));
pg_check_decl!(pg_stat_get_last_autovacuum_time(_));
pg_check_decl!(pg_stat_get_last_vacuum_time(_));
pg_check_decl!(pg_stat_get_lastscan(_));
pg_check_decl!(pg_stat_get_stat_reset_time(_));
pg_check_decl!(pg_stat_get_function_calls(_));
pg_check_decl!(pg_stat_get_function_total_time(_));
pg_check_decl!(pg_stat_get_function_self_time(_));
pg_check_decl!(pg_stat_get_function_stat_reset_time(_));
pg_check_decl!(pg_stat_get_backend_idset(_));
pg_check_decl!(pg_stat_get_progress_info(_));
pg_check_decl!(pg_stat_get_activity(_));
pg_check_decl!(pg_backend_pid(_));
pg_check_decl!(pg_stat_get_backend_pid(_));
pg_check_decl!(pg_stat_get_backend_dbid(_));
pg_check_decl!(pg_stat_get_backend_userid(_));
pg_check_decl!(pg_stat_get_backend_subxact(_));
pg_check_decl!(pg_stat_get_backend_activity(_));
pg_check_decl!(pg_stat_get_backend_wait_event_type(_));
pg_check_decl!(pg_stat_get_backend_wait_event(_));
pg_check_decl!(pg_stat_get_backend_activity_start(_));
pg_check_decl!(pg_stat_get_backend_xact_start(_));
pg_check_decl!(pg_stat_get_backend_start(_));
pg_check_decl!(pg_stat_get_backend_client_addr(_));
pg_check_decl!(pg_stat_get_backend_client_port(_));
pg_check_decl!(pg_stat_get_db_numbackends(_));
pg_check_decl!(pg_stat_get_db_blocks_fetched(_));
pg_check_decl!(pg_stat_get_db_blocks_hit(_));
pg_check_decl!(pg_stat_get_db_conflict_bufferpin(_));
pg_check_decl!(pg_stat_get_db_conflict_lock(_));
pg_check_decl!(pg_stat_get_db_conflict_snapshot(_));
pg_check_decl!(pg_stat_get_db_conflict_startup_deadlock(_));
pg_check_decl!(pg_stat_get_db_conflict_tablespace(_));
pg_check_decl!(pg_stat_get_db_deadlocks(_));
pg_check_decl!(pg_stat_get_db_sessions(_));
pg_check_decl!(pg_stat_get_db_sessions_abandoned(_));
pg_check_decl!(pg_stat_get_db_sessions_fatal(_));
pg_check_decl!(pg_stat_get_db_sessions_killed(_));
pg_check_decl!(pg_stat_get_db_parallel_workers_to_launch(_));
pg_check_decl!(pg_stat_get_db_parallel_workers_launched(_));
pg_check_decl!(pg_stat_get_db_temp_bytes(_));
pg_check_decl!(pg_stat_get_db_temp_files(_));
pg_check_decl!(pg_stat_get_db_tuples_deleted(_));
pg_check_decl!(pg_stat_get_db_tuples_fetched(_));
pg_check_decl!(pg_stat_get_db_tuples_inserted(_));
pg_check_decl!(pg_stat_get_db_tuples_returned(_));
pg_check_decl!(pg_stat_get_db_tuples_updated(_));
pg_check_decl!(pg_stat_get_db_xact_commit(_));
pg_check_decl!(pg_stat_get_db_xact_rollback(_));
pg_check_decl!(pg_stat_get_db_conflict_logicalslot(_));
pg_check_decl!(pg_stat_get_db_stat_reset_time(_));
pg_check_decl!(pg_stat_get_db_conflict_all(_));
pg_check_decl!(pg_stat_get_db_checksum_failures(_));
pg_check_decl!(pg_stat_get_db_checksum_last_failure(_));
pg_check_decl!(pg_stat_get_db_active_time(_));
pg_check_decl!(pg_stat_get_db_blk_read_time(_));
pg_check_decl!(pg_stat_get_db_blk_write_time(_));
pg_check_decl!(pg_stat_get_db_idle_in_transaction_time(_));
pg_check_decl!(pg_stat_get_db_session_time(_));
pg_check_decl!(pg_stat_get_checkpointer_num_timed(_));
pg_check_decl!(pg_stat_get_checkpointer_num_requested(_));
pg_check_decl!(pg_stat_get_checkpointer_num_performed(_));
pg_check_decl!(pg_stat_get_checkpointer_restartpoints_timed(_));
pg_check_decl!(pg_stat_get_checkpointer_restartpoints_requested(_));
pg_check_decl!(pg_stat_get_checkpointer_restartpoints_performed(_));
pg_check_decl!(pg_stat_get_checkpointer_buffers_written(_));
pg_check_decl!(pg_stat_get_checkpointer_slru_written(_));
pg_check_decl!(pg_stat_get_bgwriter_buf_written_clean(_));
pg_check_decl!(pg_stat_get_bgwriter_maxwritten_clean(_));
pg_check_decl!(pg_stat_get_checkpointer_write_time(_));
pg_check_decl!(pg_stat_get_checkpointer_sync_time(_));
pg_check_decl!(pg_stat_get_checkpointer_stat_reset_time(_));
pg_check_decl!(pg_stat_get_bgwriter_stat_reset_time(_));
pg_check_decl!(pg_stat_get_buf_alloc(_));
pg_check_decl!(pg_stat_get_io(_));
pg_check_decl!(pg_stat_get_backend_io(_));
pg_check_decl!(pg_stat_get_backend_wal(_));
pg_check_decl!(pg_stat_get_wal(_));
pg_check_decl!(pg_stat_get_lock(_));
pg_check_decl!(pg_stat_get_slru(_));
pg_check_decl!(pg_stat_get_xact_numscans(_));
pg_check_decl!(pg_stat_get_xact_tuples_returned(_));
pg_check_decl!(pg_stat_get_xact_tuples_fetched(_));
pg_check_decl!(pg_stat_get_xact_tuples_hot_updated(_));
pg_check_decl!(pg_stat_get_xact_tuples_newpage_updated(_));
pg_check_decl!(pg_stat_get_xact_blocks_fetched(_));
pg_check_decl!(pg_stat_get_xact_blocks_hit(_));
pg_check_decl!(pg_stat_get_xact_tuples_inserted(_));
pg_check_decl!(pg_stat_get_xact_tuples_updated(_));
pg_check_decl!(pg_stat_get_xact_tuples_deleted(_));
pg_check_decl!(pg_stat_get_xact_function_calls(_));
pg_check_decl!(pg_stat_get_xact_function_total_time(_));
pg_check_decl!(pg_stat_get_xact_function_self_time(_));
pg_check_decl!(pg_stat_get_snapshot_timestamp(_));
pg_check_decl!(pg_stat_clear_snapshot(_));
pg_check_decl!(pg_stat_force_next_flush(_));
pg_check_decl!(pg_stat_reset(_));
pg_check_decl!(pg_stat_reset_shared(_));
pg_check_decl!(pg_stat_reset_single_table_counters(_));
pg_check_decl!(pg_stat_reset_single_function_counters(_));
pg_check_decl!(pg_stat_reset_backend_stats(_));
pg_check_decl!(pg_stat_reset_slru(_));
pg_check_decl!(pg_stat_reset_replication_slot(_));
pg_check_decl!(pg_stat_reset_subscription_stats(_));
pg_check_decl!(pg_stat_get_archiver(_));
pg_check_decl!(pg_stat_get_replication_slot(_));
pg_check_decl!(pg_stat_get_subscription_stats(_));
pg_check_decl!(pg_stat_have_stats(_));

/* #define UINT32_ACCESS_ONCE(var)		 ((uint32)(*((volatile uint32 *)&(var)))) */
#[inline(always)]
unsafe fn UINT32_ACCESS_ONCE(var: *const uint32) -> uint32 {
    read_volatile(var)
}

/* #define HAS_PGSTAT_PERMISSIONS(role)	 (has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS) || has_privs_of_role(GetUserId(), role)) */
#[inline(always)]
unsafe fn HAS_PGSTAT_PERMISSIONS(role: Oid) -> bool {
    has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid)
        || has_privs_of_role(GetUserId(), role)
}

/*
 * #define PG_STAT_GET_RELENTRY_INT64(stat)
 *
 * The C pastes the function name together, CppConcat(pg_stat_get_,stat);
 * each use here spells it out (RULES.md, section 4).
 */
macro_rules! PG_STAT_GET_RELENTRY_INT64 {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let relid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: int64;
            let tabentry: *mut PgStat_StatTabEntry;

            tabentry = pgstat_fetch_stat_tabentry(relid);
            if tabentry.is_null() {
                result = 0;
            } else {
                result = (*tabentry).$stat as int64;
            }

            Int64GetDatum(result)
        }
    };
}

/* pg_stat_get_analyze_count */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_analyze_count, analyze_count);

/* pg_stat_get_autoanalyze_count */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_autoanalyze_count, autoanalyze_count);

/* pg_stat_get_autovacuum_count */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_autovacuum_count, autovacuum_count);

/* pg_stat_get_blocks_fetched */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_blocks_fetched, blocks_fetched);

/* pg_stat_get_blocks_hit */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_blocks_hit, blocks_hit);

/* pg_stat_get_dead_tuples */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_dead_tuples, dead_tuples);

/* pg_stat_get_ins_since_vacuum */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_ins_since_vacuum, ins_since_vacuum);

/* pg_stat_get_live_tuples */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_live_tuples, live_tuples);

/* pg_stat_get_mod_since_analyze */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_mod_since_analyze, mod_since_analyze);

/* pg_stat_get_numscans */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_numscans, numscans);

/* pg_stat_get_tuples_deleted */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_deleted, tuples_deleted);

/* pg_stat_get_tuples_fetched */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_fetched, tuples_fetched);

/* pg_stat_get_tuples_hot_updated */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_hot_updated, tuples_hot_updated);

/* pg_stat_get_tuples_newpage_updated */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_newpage_updated, tuples_newpage_updated);

/* pg_stat_get_tuples_inserted */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_inserted, tuples_inserted);

/* pg_stat_get_tuples_returned */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_returned, tuples_returned);

/* pg_stat_get_tuples_updated */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_tuples_updated, tuples_updated);

/* pg_stat_get_vacuum_count */
PG_STAT_GET_RELENTRY_INT64!(pg_stat_get_vacuum_count, vacuum_count);

/* #define PG_STAT_GET_RELENTRY_FLOAT8(stat) */
macro_rules! PG_STAT_GET_RELENTRY_FLOAT8 {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let relid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: f64;
            let tabentry: *mut PgStat_StatTabEntry;

            tabentry = pgstat_fetch_stat_tabentry(relid);
            if tabentry.is_null() {
                result = 0 as f64;
            } else {
                result = (*tabentry).$stat as f64;
            }

            Float8GetDatum(result)
        }
    };
}

/* pg_stat_get_total_vacuum_time */
PG_STAT_GET_RELENTRY_FLOAT8!(pg_stat_get_total_vacuum_time, total_vacuum_time);

/* pg_stat_get_total_autovacuum_time */
PG_STAT_GET_RELENTRY_FLOAT8!(pg_stat_get_total_autovacuum_time, total_autovacuum_time);

/* pg_stat_get_total_analyze_time */
PG_STAT_GET_RELENTRY_FLOAT8!(pg_stat_get_total_analyze_time, total_analyze_time);

/* pg_stat_get_total_autoanalyze_time */
PG_STAT_GET_RELENTRY_FLOAT8!(pg_stat_get_total_autoanalyze_time, total_autoanalyze_time);

/* #define PG_STAT_GET_RELENTRY_TIMESTAMPTZ(stat) */
macro_rules! PG_STAT_GET_RELENTRY_TIMESTAMPTZ {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let relid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: TimestampTz;
            let tabentry: *mut PgStat_StatTabEntry;

            tabentry = pgstat_fetch_stat_tabentry(relid);
            if tabentry.is_null() {
                result = 0;
            } else {
                result = (*tabentry).$stat;
            }

            if result == 0 {
                PG_RETURN_NULL!(fcinfo);
            } else {
                return TimestampTzGetDatum(result);
            }
        }
    };
}

/* pg_stat_get_last_analyze_time */
PG_STAT_GET_RELENTRY_TIMESTAMPTZ!(pg_stat_get_last_analyze_time, last_analyze_time);

/* pg_stat_get_last_autoanalyze_time */
PG_STAT_GET_RELENTRY_TIMESTAMPTZ!(pg_stat_get_last_autoanalyze_time, last_autoanalyze_time);

/* pg_stat_get_last_autovacuum_time */
PG_STAT_GET_RELENTRY_TIMESTAMPTZ!(pg_stat_get_last_autovacuum_time, last_autovacuum_time);

/* pg_stat_get_last_vacuum_time */
PG_STAT_GET_RELENTRY_TIMESTAMPTZ!(pg_stat_get_last_vacuum_time, last_vacuum_time);

/* pg_stat_get_lastscan */
PG_STAT_GET_RELENTRY_TIMESTAMPTZ!(pg_stat_get_lastscan, lastscan);

/* pg_stat_get_stat_reset_time */
PG_STAT_GET_RELENTRY_TIMESTAMPTZ!(pg_stat_get_stat_reset_time, stat_reset_time);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_function_calls(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let funcentry: *mut PgStat_StatFuncEntry;

    funcentry = pgstat_fetch_stat_funcentry(funcid);
    if funcentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }
    Int64GetDatum((*funcentry).numcalls)
}

/* convert counter from microsec to millisec for display */
/* #define PG_STAT_GET_FUNCENTRY_FLOAT8_MS(stat) */
macro_rules! PG_STAT_GET_FUNCENTRY_FLOAT8_MS {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: f64;
            let funcentry: *mut PgStat_StatFuncEntry;

            funcentry = pgstat_fetch_stat_funcentry(funcid);
            if funcentry.is_null() {
                PG_RETURN_NULL!(fcinfo);
            }
            result = ((*funcentry).$stat as f64) / 1000.0;
            Float8GetDatum(result)
        }
    };
}

/* pg_stat_get_function_total_time */
PG_STAT_GET_FUNCENTRY_FLOAT8_MS!(pg_stat_get_function_total_time, total_time);

/* pg_stat_get_function_self_time */
PG_STAT_GET_FUNCENTRY_FLOAT8_MS!(pg_stat_get_function_self_time, self_time);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_function_stat_reset_time(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: TimestampTz;
    let funcentry: *mut PgStat_StatFuncEntry;

    funcentry = pgstat_fetch_stat_funcentry(funcid);
    if funcentry.is_null() {
        result = 0;
    } else {
        result = (*funcentry).stat_reset_timestamp;
    }

    if result == 0 {
        PG_RETURN_NULL!(fcinfo);
    } else {
        return TimestampTzGetDatum(result);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_idset(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut c_int;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        fctx =
            MemoryContextAlloc((*funcctx).multi_call_memory_ctx, size_of::<c_int>()) as *mut c_int;
        (*funcctx).user_fctx = fctx as *mut c_void;

        *fctx.add(0) = 0;
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    fctx = (*funcctx).user_fctx as *mut c_int;

    /* fctx[0] counts at most one past the number of backends */
    *fctx.add(0) += 1;

    /*
     * We recheck pgstat_fetch_stat_numbackends() each time through, just in
     * case the local status data has been refreshed since we started.  It's
     * plenty cheap enough if not.  If a refresh does happen, we'll likely
     * miss or duplicate some backend IDs, but we're content not to crash.
     * (Refreshing midway through such a query would be problematic usage
     * anyway, since the backend IDs we've already returned might no longer
     * refer to extant sessions.)
     */
    if *fctx.add(0) <= pgstat_fetch_stat_numbackends() {
        /* do when there is more left to send */
        let local_beentry: *mut LocalPgBackendStatus =
            pgstat_get_local_beentry_by_index(*fctx.add(0));

        SRF_RETURN_NEXT!(fcinfo, funcctx, Int32GetDatum((*local_beentry).proc_number));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * Returns command progress information for the named command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_progress_info(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_get_progress_info);
    /* #define PG_STAT_GET_PROGRESS_COLS	PGSTAT_NUM_PROGRESS_PARAM + 3 */
    const PG_STAT_GET_PROGRESS_COLS: c_int = PGSTAT_NUM_PROGRESS_PARAM + 3;
    let num_backends: c_int = pgstat_fetch_stat_numbackends();
    let mut curr_backend: c_int;
    let cmd: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let cmdtype: ProgressCommandType;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    /* Translate command name into command type code. */
    if pg_strcasecmp(cmd, c"VACUUM".as_ptr()) == 0 {
        cmdtype = PROGRESS_COMMAND_VACUUM;
    } else if pg_strcasecmp(cmd, c"ANALYZE".as_ptr()) == 0 {
        cmdtype = PROGRESS_COMMAND_ANALYZE;
    } else if pg_strcasecmp(cmd, c"REPACK".as_ptr()) == 0 {
        cmdtype = PROGRESS_COMMAND_REPACK;
    } else if pg_strcasecmp(cmd, c"CREATE INDEX".as_ptr()) == 0 {
        cmdtype = PROGRESS_COMMAND_CREATE_INDEX;
    } else if pg_strcasecmp(cmd, c"BASEBACKUP".as_ptr()) == 0 {
        cmdtype = PROGRESS_COMMAND_BASEBACKUP;
    } else if pg_strcasecmp(cmd, c"COPY".as_ptr()) == 0 {
        cmdtype = PROGRESS_COMMAND_COPY;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid command name: \"%s\"", cmd)
        );
    }

    InitMaterializedSRF(fcinfo, 0);

    /* 1-based index */
    curr_backend = 1;
    while curr_backend <= num_backends {
        let local_beentry: *mut LocalPgBackendStatus;
        let beentry: *mut PgBackendStatus;
        let mut values: [Datum; PG_STAT_GET_PROGRESS_COLS as usize] =
            [0; PG_STAT_GET_PROGRESS_COLS as usize];
        let mut nulls: [bool; PG_STAT_GET_PROGRESS_COLS as usize] =
            [false; PG_STAT_GET_PROGRESS_COLS as usize];
        let mut i: c_int;

        local_beentry = pgstat_get_local_beentry_by_index(curr_backend);
        beentry = &raw mut (*local_beentry).backendStatus;

        /*
         * Report values for only those backends which are running the given
         * command.
         */
        if (*beentry).st_progress_command != cmdtype {
            curr_backend += 1;
            continue;
        }

        /* Value available to all callers */
        values[0] = Int32GetDatum((*beentry).st_procpid);
        values[1] = ObjectIdGetDatum((*beentry).st_databaseid);

        /* show rest of the values including relid only to role members */
        if HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
            values[2] = ObjectIdGetDatum((*beentry).st_progress_command_target);
            i = 0;
            while i < PGSTAT_NUM_PROGRESS_PARAM {
                values[(i + 3) as usize] = Int64GetDatum((*beentry).st_progress_param[i as usize]);
                i += 1;
            }
        } else {
            nulls[2] = true;
            i = 0;
            while i < PGSTAT_NUM_PROGRESS_PARAM {
                nulls[(i + 3) as usize] = true;
                i += 1;
            }
        }

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        curr_backend += 1;
    }

    0 as Datum
}

/*
 * Returns activity of PG backends.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_activity(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_ACTIVITY_COLS	31 */
    const PG_STAT_GET_ACTIVITY_COLS: c_int = 31;
    let num_backends: c_int = pgstat_fetch_stat_numbackends();
    let mut curr_backend: c_int;
    let pid: c_int = if PG_ARGISNULL(fcinfo, 0) {
        -1
    } else {
        PG_GETARG_INT32(fcinfo, 0)
    };
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    InitMaterializedSRF(fcinfo, 0);

    /* 1-based index */
    curr_backend = 1;
    while curr_backend <= num_backends {
        /* for each row */
        let mut values: [Datum; PG_STAT_GET_ACTIVITY_COLS as usize] =
            [0; PG_STAT_GET_ACTIVITY_COLS as usize];
        let mut nulls: [bool; PG_STAT_GET_ACTIVITY_COLS as usize] =
            [false; PG_STAT_GET_ACTIVITY_COLS as usize];
        let local_beentry: *mut LocalPgBackendStatus;
        let beentry: *mut PgBackendStatus;
        let mut proc: *mut PGPROC;
        let mut wait_event_type: *const c_char = null_mut();
        let mut wait_event: *const c_char = null_mut();

        /* Get the next one in the list */
        local_beentry = pgstat_get_local_beentry_by_index(curr_backend);
        beentry = &raw mut (*local_beentry).backendStatus;

        /* If looking for specific PID, ignore all the others */
        if pid != -1 && (*beentry).st_procpid != pid {
            curr_backend += 1;
            continue;
        }

        /* Values available to all callers */
        if (*beentry).st_databaseid != InvalidOid {
            values[0] = ObjectIdGetDatum((*beentry).st_databaseid);
        } else {
            nulls[0] = true;
        }

        values[1] = Int32GetDatum((*beentry).st_procpid);

        if (*beentry).st_userid != InvalidOid {
            values[2] = ObjectIdGetDatum((*beentry).st_userid);
        } else {
            nulls[2] = true;
        }

        if !(*beentry).st_appname.is_null() {
            values[3] = CStringGetTextDatum((*beentry).st_appname);
        } else {
            nulls[3] = true;
        }

        if TransactionIdIsValid((*local_beentry).backend_xid) {
            values[15] = TransactionIdGetDatum((*local_beentry).backend_xid);
        } else {
            nulls[15] = true;
        }

        if TransactionIdIsValid((*local_beentry).backend_xmin) {
            values[16] = TransactionIdGetDatum((*local_beentry).backend_xmin);
        } else {
            nulls[16] = true;
        }

        /* Values only available to role member or pg_read_all_stats */
        if HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
            let clipped_activity: *mut c_char;

            match (*beentry).st_state {
                STATE_STARTING => {
                    values[4] = CStringGetTextDatum(c"starting".as_ptr());
                }
                STATE_IDLE => {
                    values[4] = CStringGetTextDatum(c"idle".as_ptr());
                }
                STATE_RUNNING => {
                    values[4] = CStringGetTextDatum(c"active".as_ptr());
                }
                STATE_IDLEINTRANSACTION => {
                    values[4] = CStringGetTextDatum(c"idle in transaction".as_ptr());
                }
                STATE_FASTPATH => {
                    values[4] = CStringGetTextDatum(c"fastpath function call".as_ptr());
                }
                STATE_IDLEINTRANSACTION_ABORTED => {
                    values[4] = CStringGetTextDatum(c"idle in transaction (aborted)".as_ptr());
                }
                STATE_DISABLED => {
                    values[4] = CStringGetTextDatum(c"disabled".as_ptr());
                }
                STATE_UNDEFINED => {
                    nulls[4] = true;
                }
                /* the C switch has no default */
                _ => {}
            }

            clipped_activity = pgstat_clip_activity((*beentry).st_activity_raw);
            values[5] = CStringGetTextDatum(clipped_activity);
            pfree(clipped_activity as *mut c_void);

            /* leader_pid */
            nulls[29] = true;

            proc = BackendPidGetProc((*beentry).st_procpid);

            if proc.is_null() && ((*beentry).st_backendType != B_BACKEND) {
                /*
                 * For an auxiliary process, retrieve process info from
                 * AuxiliaryProcs stored in shared-memory.
                 */
                proc = AuxiliaryPidGetProc((*beentry).st_procpid);
            }

            /*
             * If a PGPROC entry was retrieved, display wait events and lock
             * group leader or apply leader information if any.  To avoid
             * extra overhead, no extra lock is being held, so there is no
             * guarantee of consistency across multiple rows.
             */
            if !proc.is_null() {
                let raw_wait_event: uint32;
                let leader: *mut PGPROC;

                raw_wait_event = UINT32_ACCESS_ONCE(&raw const (*proc).wait_event_info);
                wait_event_type = pgstat_get_wait_event_type(raw_wait_event);
                wait_event = pgstat_get_wait_event(raw_wait_event);

                leader = (*proc).lockGroupLeader;

                /*
                 * Show the leader only for active parallel workers.  This
                 * leaves the field as NULL for the leader of a parallel group
                 * or the leader of parallel apply workers.
                 */
                if !leader.is_null() && (*leader).pid != (*beentry).st_procpid {
                    values[29] = Int32GetDatum((*leader).pid);
                    nulls[29] = false;
                } else if (*beentry).st_backendType == B_BG_WORKER {
                    let leader_pid: c_int = GetLeaderApplyWorkerPid((*beentry).st_procpid);

                    if leader_pid != InvalidPid {
                        values[29] = Int32GetDatum(leader_pid);
                        nulls[29] = false;
                    }
                }
            }

            if !wait_event_type.is_null() {
                values[6] = CStringGetTextDatum(wait_event_type);
            } else {
                nulls[6] = true;
            }

            if !wait_event.is_null() {
                values[7] = CStringGetTextDatum(wait_event);
            } else {
                nulls[7] = true;
            }

            /*
             * Don't expose transaction time for walsenders; it confuses
             * monitoring, particularly because we don't keep the time up-to-
             * date.
             */
            if (*beentry).st_xact_start_timestamp != 0 && (*beentry).st_backendType != B_WAL_SENDER
            {
                values[8] = TimestampTzGetDatum((*beentry).st_xact_start_timestamp);
            } else {
                nulls[8] = true;
            }

            if (*beentry).st_activity_start_timestamp != 0 {
                values[9] = TimestampTzGetDatum((*beentry).st_activity_start_timestamp);
            } else {
                nulls[9] = true;
            }

            if (*beentry).st_proc_start_timestamp != 0 {
                values[10] = TimestampTzGetDatum((*beentry).st_proc_start_timestamp);
            } else {
                nulls[10] = true;
            }

            if (*beentry).st_state_start_timestamp != 0 {
                values[11] = TimestampTzGetDatum((*beentry).st_state_start_timestamp);
            } else {
                nulls[11] = true;
            }

            /* A zeroed client addr means we don't know */
            if pg_memory_is_all_zeros(&raw const (*beentry).st_clientaddr, size_of::<SockAddr>()) {
                nulls[12] = true;
                nulls[13] = true;
                nulls[14] = true;
            } else {
                if (*beentry).st_clientaddr.addr.ss_family as c_int == AF_INET
                    || (*beentry).st_clientaddr.addr.ss_family as c_int == AF_INET6
                {
                    /* uninitialized in the C, then the first byte set to '\0' */
                    let mut remote_host: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
                    let mut remote_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
                    let ret: c_int;

                    remote_host[0] = b'\0' as c_char;
                    remote_port[0] = b'\0' as c_char;
                    ret = pg_getnameinfo_all(
                        &raw const (*beentry).st_clientaddr.addr,
                        (*beentry).st_clientaddr.salen as c_int,
                        remote_host.as_mut_ptr(),
                        size_of_val(&remote_host) as c_int,
                        remote_port.as_mut_ptr(),
                        size_of_val(&remote_port) as c_int,
                        NI_NUMERICHOST | NI_NUMERICSERV,
                    );
                    if ret == 0 {
                        clean_ipv6_addr(
                            (*beentry).st_clientaddr.addr.ss_family as c_int,
                            remote_host.as_mut_ptr(),
                        );
                        values[12] =
                            DirectFunctionCall1(inet_in, CStringGetDatum(remote_host.as_ptr()));
                        if !(*beentry).st_clienthostname.is_null()
                            && *(*beentry).st_clienthostname.add(0) != 0
                        {
                            values[13] = CStringGetTextDatum((*beentry).st_clienthostname);
                        } else {
                            nulls[13] = true;
                        }
                        values[14] = Int32GetDatum(atoi(remote_port.as_ptr()));
                    } else {
                        nulls[12] = true;
                        nulls[13] = true;
                        nulls[14] = true;
                    }
                } else if (*beentry).st_clientaddr.addr.ss_family as c_int == AF_UNIX {
                    /*
                     * Unix sockets always reports NULL for host and -1 for
                     * port, so it's possible to tell the difference to
                     * connections we have no permissions to view, or with
                     * errors.
                     */
                    nulls[12] = true;
                    nulls[13] = true;
                    values[14] = Int32GetDatum(-1);
                } else {
                    /* Unknown address type, should never happen */
                    nulls[12] = true;
                    nulls[13] = true;
                    nulls[14] = true;
                }
            }
            /* Add backend type */
            if (*beentry).st_backendType == B_BG_WORKER {
                let bgw_type: *const c_char;

                bgw_type = GetBackgroundWorkerTypeByPid((*beentry).st_procpid);
                if !bgw_type.is_null() {
                    values[17] = CStringGetTextDatum(bgw_type);
                } else {
                    nulls[17] = true;
                }
            } else {
                values[17] = CStringGetTextDatum(GetBackendTypeDesc((*beentry).st_backendType));
            }

            /* SSL information */
            if (*beentry).st_ssl {
                values[18] = BoolGetDatum(true); /* ssl */
                values[19] = CStringGetTextDatum((*(*beentry).st_sslstatus).ssl_version.as_ptr());
                values[20] = CStringGetTextDatum((*(*beentry).st_sslstatus).ssl_cipher.as_ptr());
                values[21] = Int32GetDatum((*(*beentry).st_sslstatus).ssl_bits);

                if (*(*beentry).st_sslstatus).ssl_client_dn[0] != 0 {
                    values[22] =
                        CStringGetTextDatum((*(*beentry).st_sslstatus).ssl_client_dn.as_ptr());
                } else {
                    nulls[22] = true;
                }

                if (*(*beentry).st_sslstatus).ssl_client_serial[0] != 0 {
                    values[23] = DirectFunctionCall3(
                        numeric_in,
                        CStringGetDatum((*(*beentry).st_sslstatus).ssl_client_serial.as_ptr()),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(-1),
                    );
                } else {
                    nulls[23] = true;
                }

                if (*(*beentry).st_sslstatus).ssl_issuer_dn[0] != 0 {
                    values[24] =
                        CStringGetTextDatum((*(*beentry).st_sslstatus).ssl_issuer_dn.as_ptr());
                } else {
                    nulls[24] = true;
                }
            } else {
                values[18] = BoolGetDatum(false); /* ssl */
                /* nulls[19] = nulls[20] = nulls[21] = nulls[22] = nulls[23] = nulls[24] = true; */
                nulls[19] = true;
                nulls[20] = true;
                nulls[21] = true;
                nulls[22] = true;
                nulls[23] = true;
                nulls[24] = true;
            }

            /* GSSAPI information */
            if (*beentry).st_gss {
                values[25] = BoolGetDatum((*(*beentry).st_gssstatus).gss_auth); /* gss_auth */
                values[26] = CStringGetTextDatum((*(*beentry).st_gssstatus).gss_princ.as_ptr());
                values[27] = BoolGetDatum((*(*beentry).st_gssstatus).gss_enc); /* GSS Encryption in use */
                values[28] = BoolGetDatum((*(*beentry).st_gssstatus).gss_delegation); /* GSS credentials
             * delegated */
            } else {
                values[25] = BoolGetDatum(false); /* gss_auth */
                nulls[26] = true; /* No GSS principal */
                values[27] = BoolGetDatum(false); /* GSS Encryption not in
                 * use */
                values[28] = BoolGetDatum(false); /* GSS credentials not
                 * delegated */
            }
            if (*beentry).st_query_id == 0i64 {
                nulls[30] = true;
            } else {
                values[30] = Int64GetDatum((*beentry).st_query_id);
            }
        } else {
            /* No permissions to view data about this session */
            values[5] = CStringGetTextDatum(c"<insufficient privilege>".as_ptr());
            nulls[4] = true;
            nulls[6] = true;
            nulls[7] = true;
            nulls[8] = true;
            nulls[9] = true;
            nulls[10] = true;
            nulls[11] = true;
            nulls[12] = true;
            nulls[13] = true;
            nulls[14] = true;
            nulls[17] = true;
            nulls[18] = true;
            nulls[19] = true;
            nulls[20] = true;
            nulls[21] = true;
            nulls[22] = true;
            nulls[23] = true;
            nulls[24] = true;
            nulls[25] = true;
            nulls[26] = true;
            nulls[27] = true;
            nulls[28] = true;
            nulls[29] = true;
            nulls[30] = true;
        }

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );

        /* If only a single backend was requested, and we found it, break. */
        if pid != -1 {
            break;
        }
        curr_backend += 1;
    }

    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_backend_pid(_fcinfo: FunctionCallInfo) -> Datum {
    Int32GetDatum(MyProcPid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_pid(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum((*beentry).st_procpid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_dbid(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    ObjectIdGetDatum((*beentry).st_databaseid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_userid(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    ObjectIdGetDatum((*beentry).st_userid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_subxact(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_SUBXACT_COLS	2 */
    const PG_STAT_GET_SUBXACT_COLS: c_int = 2;
    let tupdesc: TupleDesc;
    let mut values: [Datum; PG_STAT_GET_SUBXACT_COLS as usize] =
        [0; PG_STAT_GET_SUBXACT_COLS as usize];
    let mut nulls: [bool; PG_STAT_GET_SUBXACT_COLS as usize] =
        [false; PG_STAT_GET_SUBXACT_COLS as usize];
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let local_beentry: *mut LocalPgBackendStatus;

    /* Initialise attributes information in the tuple descriptor */
    tupdesc = CreateTemplateTupleDesc(PG_STAT_GET_SUBXACT_COLS);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"subxact_count".as_ptr(),
        INT4OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"subxact_overflow".as_ptr(),
        BOOLOID as Oid,
        -1,
        0,
    );

    TupleDescFinalize(tupdesc);
    BlessTupleDesc(tupdesc);

    local_beentry = pgstat_get_local_beentry_by_proc_number(procNumber);
    if !local_beentry.is_null() {
        /* Fill values and NULLs */
        values[0] = Int32GetDatum((*local_beentry).backend_subxact_count);
        values[1] = BoolGetDatum((*local_beentry).backend_subxact_overflowed);
    } else {
        nulls[0] = true;
        nulls[1] = true;
    }

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_activity(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;
    let activity: *const c_char;
    let clipped_activity: *mut c_char;
    let ret: *mut text;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        activity = c"<backend information not available>".as_ptr();
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        activity = c"<insufficient privilege>".as_ptr();
    } else if *(*beentry).st_activity_raw == b'\0' as c_char {
        activity = c"<command string not enabled>".as_ptr();
    } else {
        activity = (*beentry).st_activity_raw;
    }

    clipped_activity = pgstat_clip_activity(activity);
    ret = cstring_to_text(clipped_activity);
    pfree(clipped_activity as *mut c_void);

    PointerGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_wait_event_type(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;
    let mut proc: *mut PGPROC;
    let mut wait_event_type: *const c_char = null_mut();

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        wait_event_type = c"<backend information not available>".as_ptr();
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        wait_event_type = c"<insufficient privilege>".as_ptr();
    } else {
        proc = BackendPidGetProc((*beentry).st_procpid);
        if proc.is_null() {
            proc = AuxiliaryPidGetProc((*beentry).st_procpid);
        }
        if !proc.is_null() {
            wait_event_type = pgstat_get_wait_event_type((*proc).wait_event_info);
        }
    }

    if wait_event_type.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(cstring_to_text(wait_event_type))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_wait_event(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;
    let mut proc: *mut PGPROC;
    let mut wait_event: *const c_char = null_mut();

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        wait_event = c"<backend information not available>".as_ptr();
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        wait_event = c"<insufficient privilege>".as_ptr();
    } else {
        proc = BackendPidGetProc((*beentry).st_procpid);
        if proc.is_null() {
            proc = AuxiliaryPidGetProc((*beentry).st_procpid);
        }
        if !proc.is_null() {
            wait_event = pgstat_get_wait_event((*proc).wait_event_info);
        }
    }

    if wait_event.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    PointerGetDatum(cstring_to_text(wait_event))
}

#[allow(clippy::if_same_then_else)] /* the two tests are kept as the C has them */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_activity_start(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let result: TimestampTz;
    let beentry: *mut PgBackendStatus;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        PG_RETURN_NULL!(fcinfo);
    }

    result = (*beentry).st_activity_start_timestamp;

    /*
     * No time recorded for start of current query -- this is the case if the
     * user hasn't enabled query-level stats collection.
     */
    if result == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(result)
}

#[allow(clippy::if_same_then_else)] /* the two tests are kept as the C has them */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_xact_start(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let result: TimestampTz;
    let beentry: *mut PgBackendStatus;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        PG_RETURN_NULL!(fcinfo);
    }

    result = (*beentry).st_xact_start_timestamp;

    if result == 0 {
        /* not in a transaction */
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(result)
}

#[allow(clippy::if_same_then_else)] /* the two tests are kept as the C has them */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_start(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let result: TimestampTz;
    let beentry: *mut PgBackendStatus;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        PG_RETURN_NULL!(fcinfo);
    }

    result = (*beentry).st_proc_start_timestamp;

    if result == 0 {
        /* probably can't happen? */
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(result)
}

#[allow(clippy::if_same_then_else)] /* the two tests are kept as the C has them */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_client_addr(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;
    /* uninitialized in the C, then the first byte set to '\0' */
    let mut remote_host: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    let ret: c_int;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* A zeroed client addr means we don't know */
    if pg_memory_is_all_zeros(&raw const (*beentry).st_clientaddr, size_of::<SockAddr>()) {
        PG_RETURN_NULL!(fcinfo);
    }

    match (*beentry).st_clientaddr.addr.ss_family as c_int {
        AF_INET | AF_INET6 => {}
        _ => PG_RETURN_NULL!(fcinfo),
    }

    remote_host[0] = b'\0' as c_char;
    ret = pg_getnameinfo_all(
        &raw const (*beentry).st_clientaddr.addr,
        (*beentry).st_clientaddr.salen as c_int,
        remote_host.as_mut_ptr(),
        size_of_val(&remote_host) as c_int,
        null_mut(),
        0,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    if ret != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    clean_ipv6_addr(
        (*beentry).st_clientaddr.addr.ss_family as c_int,
        remote_host.as_mut_ptr(),
    );

    DirectFunctionCall1(inet_in, CStringGetDatum(remote_host.as_ptr()))
}

#[allow(clippy::if_same_then_else)] /* the two tests are kept as the C has them */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_client_port(fcinfo: FunctionCallInfo) -> Datum {
    let procNumber: int32 = PG_GETARG_INT32(fcinfo, 0);
    let beentry: *mut PgBackendStatus;
    /* uninitialized in the C, then the first byte set to '\0' */
    let mut remote_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
    let ret: c_int;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    } else if !HAS_PGSTAT_PERMISSIONS((*beentry).st_userid) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* A zeroed client addr means we don't know */
    if pg_memory_is_all_zeros(&raw const (*beentry).st_clientaddr, size_of::<SockAddr>()) {
        PG_RETURN_NULL!(fcinfo);
    }

    match (*beentry).st_clientaddr.addr.ss_family as c_int {
        AF_INET | AF_INET6 => {}
        AF_UNIX => return Int32GetDatum(-1),
        _ => PG_RETURN_NULL!(fcinfo),
    }

    remote_port[0] = b'\0' as c_char;
    ret = pg_getnameinfo_all(
        &raw const (*beentry).st_clientaddr.addr,
        (*beentry).st_clientaddr.salen as c_int,
        null_mut(),
        0,
        remote_port.as_mut_ptr(),
        size_of_val(&remote_port) as c_int,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    if ret != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    DirectFunctionCall1(int4in, CStringGetDatum(remote_port.as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_db_numbackends(fcinfo: FunctionCallInfo) -> Datum {
    let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut result: int32;
    let tot_backends: c_int = pgstat_fetch_stat_numbackends();
    let mut idx: c_int;

    result = 0;
    idx = 1;
    while idx <= tot_backends {
        let local_beentry: *mut LocalPgBackendStatus = pgstat_get_local_beentry_by_index(idx);

        if (*local_beentry).backendStatus.st_databaseid == dbid {
            /* bounded by the number of backends */
            result += 1;
        }
        idx += 1;
    }

    Int32GetDatum(result)
}

/* #define PG_STAT_GET_DBENTRY_INT64(stat) */
macro_rules! PG_STAT_GET_DBENTRY_INT64 {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: int64;
            let dbentry: *mut PgStat_StatDBEntry;

            dbentry = pgstat_fetch_stat_dbentry(dbid);
            if dbentry.is_null() {
                result = 0;
            } else {
                result = (*dbentry).$stat as int64;
            }

            Int64GetDatum(result)
        }
    };
}

/* pg_stat_get_db_blocks_fetched */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_blocks_fetched, blocks_fetched);

/* pg_stat_get_db_blocks_hit */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_blocks_hit, blocks_hit);

/* pg_stat_get_db_conflict_bufferpin */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_conflict_bufferpin, conflict_bufferpin);

/* pg_stat_get_db_conflict_lock */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_conflict_lock, conflict_lock);

/* pg_stat_get_db_conflict_snapshot */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_conflict_snapshot, conflict_snapshot);

/* pg_stat_get_db_conflict_startup_deadlock */
PG_STAT_GET_DBENTRY_INT64!(
    pg_stat_get_db_conflict_startup_deadlock,
    conflict_startup_deadlock
);

/* pg_stat_get_db_conflict_tablespace */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_conflict_tablespace, conflict_tablespace);

/* pg_stat_get_db_deadlocks */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_deadlocks, deadlocks);

/* pg_stat_get_db_sessions */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_sessions, sessions);

/* pg_stat_get_db_sessions_abandoned */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_sessions_abandoned, sessions_abandoned);

/* pg_stat_get_db_sessions_fatal */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_sessions_fatal, sessions_fatal);

/* pg_stat_get_db_sessions_killed */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_sessions_killed, sessions_killed);

/* pg_stat_get_db_parallel_workers_to_launch */
PG_STAT_GET_DBENTRY_INT64!(
    pg_stat_get_db_parallel_workers_to_launch,
    parallel_workers_to_launch
);

/* pg_stat_get_db_parallel_workers_launched */
PG_STAT_GET_DBENTRY_INT64!(
    pg_stat_get_db_parallel_workers_launched,
    parallel_workers_launched
);

/* pg_stat_get_db_temp_bytes */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_temp_bytes, temp_bytes);

/* pg_stat_get_db_temp_files */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_temp_files, temp_files);

/* pg_stat_get_db_tuples_deleted */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_tuples_deleted, tuples_deleted);

/* pg_stat_get_db_tuples_fetched */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_tuples_fetched, tuples_fetched);

/* pg_stat_get_db_tuples_inserted */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_tuples_inserted, tuples_inserted);

/* pg_stat_get_db_tuples_returned */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_tuples_returned, tuples_returned);

/* pg_stat_get_db_tuples_updated */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_tuples_updated, tuples_updated);

/* pg_stat_get_db_xact_commit */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_xact_commit, xact_commit);

/* pg_stat_get_db_xact_rollback */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_xact_rollback, xact_rollback);

/* pg_stat_get_db_conflict_logicalslot */
PG_STAT_GET_DBENTRY_INT64!(pg_stat_get_db_conflict_logicalslot, conflict_logicalslot);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_db_stat_reset_time(fcinfo: FunctionCallInfo) -> Datum {
    let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: TimestampTz;
    let dbentry: *mut PgStat_StatDBEntry;

    dbentry = pgstat_fetch_stat_dbentry(dbid);
    if dbentry.is_null() {
        result = 0;
    } else {
        result = (*dbentry).stat_reset_timestamp;
    }

    if result == 0 {
        PG_RETURN_NULL!(fcinfo);
    } else {
        return TimestampTzGetDatum(result);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_db_conflict_all(fcinfo: FunctionCallInfo) -> Datum {
    let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: int64;
    let dbentry: *mut PgStat_StatDBEntry;

    dbentry = pgstat_fetch_stat_dbentry(dbid);
    if dbentry.is_null() {
        result = 0;
    } else {
        result = (*dbentry)
            .conflict_tablespace
            .wrapping_add((*dbentry).conflict_lock)
            .wrapping_add((*dbentry).conflict_snapshot)
            .wrapping_add((*dbentry).conflict_logicalslot)
            .wrapping_add((*dbentry).conflict_bufferpin)
            .wrapping_add((*dbentry).conflict_startup_deadlock) as int64;
    }

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_db_checksum_failures(fcinfo: FunctionCallInfo) -> Datum {
    let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: int64;
    let dbentry: *mut PgStat_StatDBEntry;

    if !DataChecksumsEnabled() {
        PG_RETURN_NULL!(fcinfo);
    }

    dbentry = pgstat_fetch_stat_dbentry(dbid);
    if dbentry.is_null() {
        result = 0;
    } else {
        result = (*dbentry).checksum_failures as int64;
    }

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_db_checksum_last_failure(fcinfo: FunctionCallInfo) -> Datum {
    let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: TimestampTz;
    let dbentry: *mut PgStat_StatDBEntry;

    if !DataChecksumsEnabled() {
        PG_RETURN_NULL!(fcinfo);
    }

    dbentry = pgstat_fetch_stat_dbentry(dbid);
    if dbentry.is_null() {
        result = 0;
    } else {
        result = (*dbentry).last_checksum_failure;
    }

    if result == 0 {
        PG_RETURN_NULL!(fcinfo);
    } else {
        return TimestampTzGetDatum(result);
    }
}

/* convert counter from microsec to millisec for display */
/* #define PG_STAT_GET_DBENTRY_FLOAT8_MS(stat) */
macro_rules! PG_STAT_GET_DBENTRY_FLOAT8_MS {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let dbid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: f64;
            let dbentry: *mut PgStat_StatDBEntry;

            dbentry = pgstat_fetch_stat_dbentry(dbid);
            if dbentry.is_null() {
                result = 0 as f64;
            } else {
                result = ((*dbentry).$stat as f64) / 1000.0;
            }

            Float8GetDatum(result)
        }
    };
}

/* pg_stat_get_db_active_time */
PG_STAT_GET_DBENTRY_FLOAT8_MS!(pg_stat_get_db_active_time, active_time);

/* pg_stat_get_db_blk_read_time */
PG_STAT_GET_DBENTRY_FLOAT8_MS!(pg_stat_get_db_blk_read_time, blk_read_time);

/* pg_stat_get_db_blk_write_time */
PG_STAT_GET_DBENTRY_FLOAT8_MS!(pg_stat_get_db_blk_write_time, blk_write_time);

/* pg_stat_get_db_idle_in_transaction_time */
PG_STAT_GET_DBENTRY_FLOAT8_MS!(
    pg_stat_get_db_idle_in_transaction_time,
    idle_in_transaction_time
);

/* pg_stat_get_db_session_time */
PG_STAT_GET_DBENTRY_FLOAT8_MS!(pg_stat_get_db_session_time, session_time);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_num_timed(_fcinfo: FunctionCallInfo) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).num_timed)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_num_requested(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).num_requested)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_num_performed(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).num_performed)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_restartpoints_timed(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).restartpoints_timed)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_restartpoints_requested(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).restartpoints_requested)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_restartpoints_performed(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).restartpoints_performed)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_buffers_written(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).buffers_written)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_slru_written(_fcinfo: FunctionCallInfo) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_checkpointer()).slru_written)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_bgwriter_buf_written_clean(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_bgwriter()).buf_written_clean)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_bgwriter_maxwritten_clean(_fcinfo: FunctionCallInfo) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_bgwriter()).maxwritten_clean)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_write_time(_fcinfo: FunctionCallInfo) -> Datum {
    /* time is already in msec, just convert to double for presentation */
    Float8GetDatum((*pgstat_fetch_stat_checkpointer()).write_time as f64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_sync_time(_fcinfo: FunctionCallInfo) -> Datum {
    /* time is already in msec, just convert to double for presentation */
    Float8GetDatum((*pgstat_fetch_stat_checkpointer()).sync_time as f64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_checkpointer_stat_reset_time(
    _fcinfo: FunctionCallInfo,
) -> Datum {
    TimestampTzGetDatum((*pgstat_fetch_stat_checkpointer()).stat_reset_timestamp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_bgwriter_stat_reset_time(_fcinfo: FunctionCallInfo) -> Datum {
    TimestampTzGetDatum((*pgstat_fetch_stat_bgwriter()).stat_reset_timestamp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_buf_alloc(_fcinfo: FunctionCallInfo) -> Datum {
    Int64GetDatum((*pgstat_fetch_stat_bgwriter()).buf_alloc)
}

/*
 * When adding a new column to the pg_stat_io view and the
 * pg_stat_get_backend_io() function, add a new enum value here above
 * IO_NUM_COLUMNS.
 */
/* typedef enum io_stat_col; it has a negative member, so its type is int */
type io_stat_col = c_int;
const IO_COL_INVALID: io_stat_col = -1;
const IO_COL_BACKEND_TYPE: io_stat_col = 0;
const IO_COL_OBJECT: io_stat_col = 1;
const IO_COL_CONTEXT: io_stat_col = 2;
const IO_COL_READS: io_stat_col = 3;
const IO_COL_READ_BYTES: io_stat_col = 4;
const IO_COL_READ_TIME: io_stat_col = 5;
const IO_COL_WRITES: io_stat_col = 6;
const IO_COL_WRITE_BYTES: io_stat_col = 7;
const IO_COL_WRITE_TIME: io_stat_col = 8;
const IO_COL_WRITEBACKS: io_stat_col = 9;
const IO_COL_WRITEBACK_TIME: io_stat_col = 10;
const IO_COL_EXTENDS: io_stat_col = 11;
const IO_COL_EXTEND_BYTES: io_stat_col = 12;
const IO_COL_EXTEND_TIME: io_stat_col = 13;
const IO_COL_HITS: io_stat_col = 14;
const IO_COL_EVICTIONS: io_stat_col = 15;
const IO_COL_REUSES: io_stat_col = 16;
const IO_COL_FSYNCS: io_stat_col = 17;
const IO_COL_FSYNC_TIME: io_stat_col = 18;
const IO_COL_RESET_TIME: io_stat_col = 19;
const IO_NUM_COLUMNS: io_stat_col = 20;

/*
 * When adding a new IOOp, add a new io_stat_col and add a case to this
 * function returning the corresponding io_stat_col.
 */
unsafe fn pgstat_get_io_op_index(io_op: IOOp) -> io_stat_col {
    pg_func!(pgstat_get_io_op_index);
    match io_op {
        IOOP_EVICT => return IO_COL_EVICTIONS,
        IOOP_EXTEND => return IO_COL_EXTENDS,
        IOOP_FSYNC => return IO_COL_FSYNCS,
        IOOP_HIT => return IO_COL_HITS,
        IOOP_READ => return IO_COL_READS,
        IOOP_REUSE => return IO_COL_REUSES,
        IOOP_WRITE => return IO_COL_WRITES,
        IOOP_WRITEBACK => return IO_COL_WRITEBACKS,
        _ => {}
    }

    elog!(ERROR, "unrecognized IOOp value: %d", io_op as c_int);
    /* pg_unreachable(); */
}

/*
 * Get the number of the column containing IO bytes for the specified IOOp.
 * If an IOOp is not tracked in bytes, IO_COL_INVALID is returned.
 */
unsafe fn pgstat_get_io_byte_index(io_op: IOOp) -> io_stat_col {
    pg_func!(pgstat_get_io_byte_index);
    match io_op {
        IOOP_EXTEND => return IO_COL_EXTEND_BYTES,
        IOOP_READ => return IO_COL_READ_BYTES,
        IOOP_WRITE => return IO_COL_WRITE_BYTES,
        IOOP_EVICT | IOOP_FSYNC | IOOP_HIT | IOOP_REUSE | IOOP_WRITEBACK => {
            return IO_COL_INVALID;
        }
        _ => {}
    }

    elog!(ERROR, "unrecognized IOOp value: %d", io_op as c_int);
    /* pg_unreachable(); */
}

/*
 * Get the number of the column containing IO times for the specified IOOp.
 * If an op has no associated time, IO_COL_INVALID is returned.
 */
unsafe fn pgstat_get_io_time_index(io_op: IOOp) -> io_stat_col {
    pg_func!(pgstat_get_io_time_index);
    match io_op {
        IOOP_READ => return IO_COL_READ_TIME,
        IOOP_WRITE => return IO_COL_WRITE_TIME,
        IOOP_WRITEBACK => return IO_COL_WRITEBACK_TIME,
        IOOP_EXTEND => return IO_COL_EXTEND_TIME,
        IOOP_FSYNC => return IO_COL_FSYNC_TIME,
        IOOP_EVICT | IOOP_HIT | IOOP_REUSE => return IO_COL_INVALID,
        _ => {}
    }

    elog!(ERROR, "unrecognized IOOp value: %d", io_op as c_int);
    /* pg_unreachable(); */
}

#[inline]
fn pg_stat_us_to_ms(val_ms: PgStat_Counter) -> f64 {
    val_ms as f64 * 0.001f64
}

/*
 * pg_stat_io_build_tuples
 *
 * Helper routine for pg_stat_get_io() and pg_stat_get_backend_io()
 * filling a result tuplestore with one tuple for each object and each
 * context supported by the caller, based on the contents of bktype_stats.
 */
unsafe fn pg_stat_io_build_tuples(
    rsinfo: *mut ReturnSetInfo,
    bktype_stats: *mut PgStat_BktypeIO,
    bktype: BackendType,
    stat_reset_timestamp: TimestampTz,
) {
    let bktype_desc: Datum = CStringGetTextDatum(GetBackendTypeDesc(bktype));

    let mut io_obj: c_int = 0;
    while io_obj < IOOBJECT_NUM_TYPES {
        let obj_name: *const c_char = pgstat_get_io_object_name(io_obj as IOObject);

        let mut io_context: c_int = 0;
        while io_context < IOCONTEXT_NUM_TYPES {
            let context_name: *const c_char = pgstat_get_io_context_name(io_context as IOContext);

            let mut values: [Datum; IO_NUM_COLUMNS as usize] = [0; IO_NUM_COLUMNS as usize];
            let mut nulls: [bool; IO_NUM_COLUMNS as usize] = [false; IO_NUM_COLUMNS as usize];

            /*
             * Some combinations of BackendType, IOObject, and IOContext are
             * not valid for any type of IOOp. In such cases, omit the entire
             * row from the view.
             */
            if !pgstat_tracks_io_object(bktype, io_obj as IOObject, io_context as IOContext) {
                io_context += 1;
                continue;
            }

            values[IO_COL_BACKEND_TYPE as usize] = bktype_desc;
            values[IO_COL_CONTEXT as usize] = CStringGetTextDatum(context_name);
            values[IO_COL_OBJECT as usize] = CStringGetTextDatum(obj_name);
            if stat_reset_timestamp != 0 {
                values[IO_COL_RESET_TIME as usize] = TimestampTzGetDatum(stat_reset_timestamp);
            } else {
                nulls[IO_COL_RESET_TIME as usize] = true;
            }

            let mut io_op: c_int = 0;
            while io_op < IOOP_NUM_TYPES {
                let op_idx: c_int = pgstat_get_io_op_index(io_op as IOOp);
                let time_idx: c_int = pgstat_get_io_time_index(io_op as IOOp);
                let byte_idx: c_int = pgstat_get_io_byte_index(io_op as IOOp);

                /*
                 * Some combinations of BackendType and IOOp, of IOContext and
                 * IOOp, and of IOObject and IOOp are not tracked. Set these
                 * cells in the view NULL.
                 */
                if pgstat_tracks_io_op(
                    bktype,
                    io_obj as IOObject,
                    io_context as IOContext,
                    io_op as IOOp,
                ) {
                    let count: PgStat_Counter = (*bktype_stats).counts[io_obj as usize]
                        [io_context as usize][io_op as usize];

                    values[op_idx as usize] = Int64GetDatum(count);
                } else {
                    nulls[op_idx as usize] = true;
                }

                if !nulls[op_idx as usize] {
                    /* not every operation is timed */
                    if time_idx != IO_COL_INVALID {
                        let time: PgStat_Counter = (*bktype_stats).times[io_obj as usize]
                            [io_context as usize][io_op as usize];

                        values[time_idx as usize] = Float8GetDatum(pg_stat_us_to_ms(time));
                    }

                    /* not every IO is tracked in bytes */
                    if byte_idx != IO_COL_INVALID {
                        /* uninitialized in the C; snprintf() fills it */
                        let mut buf: [c_char; 256] = [0; 256];
                        /* the uint64 counter is converted to PgStat_Counter */
                        let byte: PgStat_Counter = (*bktype_stats).bytes[io_obj as usize]
                            [io_context as usize][io_op as usize]
                            as PgStat_Counter;

                        /* Convert to numeric */
                        snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%lld", byte);
                        values[byte_idx as usize] = DirectFunctionCall3(
                            numeric_in,
                            CStringGetDatum(buf.as_ptr()),
                            ObjectIdGetDatum(0),
                            Int32GetDatum(-1),
                        );
                    }
                } else {
                    if time_idx != IO_COL_INVALID {
                        nulls[time_idx as usize] = true;
                    }
                    if byte_idx != IO_COL_INVALID {
                        nulls[byte_idx as usize] = true;
                    }
                }
                io_op += 1;
            }

            tuplestore_putvalues(
                (*rsinfo).setResult,
                (*rsinfo).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );
            io_context += 1;
        }
        io_obj += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_io(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo;
    let backends_io_stats: *mut PgStat_IO;

    InitMaterializedSRF(fcinfo, 0);
    rsinfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    backends_io_stats = pgstat_fetch_stat_io();

    let mut bktype: c_int = 0;
    while bktype < BACKEND_NUM_TYPES {
        let bktype_stats: *mut PgStat_BktypeIO =
            &raw mut (*backends_io_stats).stats[bktype as usize];

        /*
         * In Assert builds, we can afford an extra loop through all of the
         * counters (in pg_stat_io_build_tuples()), checking that only
         * expected stats are non-zero, since it keeps the non-Assert code
         * cleaner.
         */
        Assert!(pgstat_bktype_io_stats_valid(
            bktype_stats,
            bktype as BackendType
        ));

        /*
         * For those BackendTypes without IO Operation stats, skip
         * representing them in the view altogether.
         */
        if !pgstat_tracks_io_bktype(bktype as BackendType) {
            bktype += 1;
            continue;
        }

        /* save tuples with data from this PgStat_BktypeIO */
        pg_stat_io_build_tuples(
            rsinfo,
            bktype_stats,
            bktype as BackendType,
            (*backends_io_stats).stat_reset_timestamp,
        );
        bktype += 1;
    }

    0 as Datum
}

/*
 * Returns I/O statistics for a backend with given PID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_io(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo;
    /* uninitialized in the C; pgstat_fetch_stat_backend_by_pid() fills it */
    let mut bktype: BackendType = 0;
    let pid: c_int;
    let backend_stats: *mut PgStat_Backend;
    let bktype_stats: *mut PgStat_BktypeIO;

    InitMaterializedSRF(fcinfo, 0);
    rsinfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    pid = PG_GETARG_INT32(fcinfo, 0);
    backend_stats = pgstat_fetch_stat_backend_by_pid(pid, &raw mut bktype);

    if backend_stats.is_null() {
        return 0 as Datum;
    }

    bktype_stats = &raw mut (*backend_stats).io_stats;

    /*
     * In Assert builds, we can afford an extra loop through all of the
     * counters (in pg_stat_io_build_tuples()), checking that only expected
     * stats are non-zero, since it keeps the non-Assert code cleaner.
     */
    Assert!(pgstat_bktype_io_stats_valid(bktype_stats, bktype));

    /* save tuples with data from this PgStat_BktypeIO */
    pg_stat_io_build_tuples(
        rsinfo,
        bktype_stats,
        bktype,
        (*backend_stats).stat_reset_timestamp,
    );
    0 as Datum
}

/*
 * pg_stat_wal_build_tuple
 *
 * Helper routine for pg_stat_get_wal() and pg_stat_get_backend_wal()
 * returning one tuple based on the contents of wal_counters.
 */
unsafe fn pg_stat_wal_build_tuple(
    wal_counters: PgStat_WalCounters,
    stat_reset_timestamp: TimestampTz,
) -> Datum {
    /* #define PG_STAT_WAL_COLS	6 */
    const PG_STAT_WAL_COLS: c_int = 6;
    let tupdesc: TupleDesc;
    let mut values: [Datum; PG_STAT_WAL_COLS as usize] = [0; PG_STAT_WAL_COLS as usize];
    let mut nulls: [bool; PG_STAT_WAL_COLS as usize] = [false; PG_STAT_WAL_COLS as usize];
    /* uninitialized in the C; snprintf() fills it */
    let mut buf: [c_char; 256] = [0; 256];

    /* Initialise attributes information in the tuple descriptor */
    tupdesc = CreateTemplateTupleDesc(PG_STAT_WAL_COLS);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"wal_records".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"wal_fpi".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        3 as AttrNumber,
        c"wal_bytes".as_ptr(),
        NUMERICOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        4 as AttrNumber,
        c"wal_fpi_bytes".as_ptr(),
        NUMERICOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        5 as AttrNumber,
        c"wal_buffers_full".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        6 as AttrNumber,
        c"stats_reset".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );

    TupleDescFinalize(tupdesc);
    BlessTupleDesc(tupdesc);

    /* Fill values and NULLs */
    values[0] = Int64GetDatum(wal_counters.wal_records);
    values[1] = Int64GetDatum(wal_counters.wal_fpi);

    /* Convert to numeric. */
    snprintf!(
        buf.as_mut_ptr(),
        size_of_val(&buf),
        "%llu",
        wal_counters.wal_bytes
    );
    values[2] = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(buf.as_ptr()),
        ObjectIdGetDatum(0),
        Int32GetDatum(-1),
    );

    snprintf!(
        buf.as_mut_ptr(),
        size_of_val(&buf),
        "%llu",
        wal_counters.wal_fpi_bytes
    );
    values[3] = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(buf.as_ptr()),
        ObjectIdGetDatum(0),
        Int32GetDatum(-1),
    );

    values[4] = Int64GetDatum(wal_counters.wal_buffers_full);

    if stat_reset_timestamp != 0 {
        values[5] = TimestampTzGetDatum(stat_reset_timestamp);
    } else {
        nulls[5] = true;
    }

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

/*
 * Returns WAL statistics for a backend with given PID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_backend_wal(fcinfo: FunctionCallInfo) -> Datum {
    let pid: c_int;
    let backend_stats: *mut PgStat_Backend;
    let bktype_stats: PgStat_WalCounters;

    pid = PG_GETARG_INT32(fcinfo, 0);
    backend_stats = pgstat_fetch_stat_backend_by_pid(pid, null_mut());

    if backend_stats.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    bktype_stats = (*backend_stats).wal_counters;

    /* save tuples with data from this PgStat_WalCounters */
    pg_stat_wal_build_tuple(bktype_stats, (*backend_stats).stat_reset_timestamp)
}

/*
 * Returns statistics of WAL activity
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_wal(_fcinfo: FunctionCallInfo) -> Datum {
    let wal_stats: *mut PgStat_WalStats;

    /* Get statistics about WAL activity */
    wal_stats = pgstat_fetch_stat_wal();

    pg_stat_wal_build_tuple((*wal_stats).wal_counters, (*wal_stats).stat_reset_timestamp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_lock(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_LOCK_COLS	5 */
    const PG_STAT_LOCK_COLS: c_int = 5;
    let rsinfo: *mut ReturnSetInfo;
    let lock_stats: *mut PgStat_Lock;

    InitMaterializedSRF(fcinfo, 0);
    rsinfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    lock_stats = pgstat_fetch_stat_lock();

    let mut lcktype: c_int = 0;
    while lcktype <= LOCKTAG_LAST_TYPE {
        let locktypename: *const c_char;
        let mut values: [Datum; PG_STAT_LOCK_COLS as usize] = [0; PG_STAT_LOCK_COLS as usize];
        let nulls: [bool; PG_STAT_LOCK_COLS as usize] = [false; PG_STAT_LOCK_COLS as usize];
        let lck_stats: *mut PgStat_LockEntry = &raw mut (*lock_stats).stats[lcktype as usize];
        let mut i: c_int = 0;

        locktypename =
            *(&raw const LockTagTypeNames as *const *const c_char).offset(lcktype as isize);

        /* values[i++] = ... */
        values[i as usize] = CStringGetTextDatum(locktypename);
        i += 1;
        values[i as usize] = Int64GetDatum((*lck_stats).waits);
        i += 1;
        values[i as usize] = Float8GetDatum(pg_stat_us_to_ms((*lck_stats).wait_time));
        i += 1;
        values[i as usize] = Int64GetDatum((*lck_stats).fastpath_exceeded);
        i += 1;
        values[i as usize] = TimestampTzGetDatum((*lock_stats).stat_reset_timestamp);

        Assert!(i + 1 == PG_STAT_LOCK_COLS);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        lcktype += 1;
    }

    0 as Datum
}

/*
 * Returns statistics of SLRU caches.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_slru(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_SLRU_COLS	9 */
    const PG_STAT_GET_SLRU_COLS: c_int = 9;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut i: c_int;
    let stats: *mut PgStat_SLRUStats;

    InitMaterializedSRF(fcinfo, 0);

    /* request SLRU stats from the cumulative stats system */
    stats = pgstat_fetch_slru();

    i = 0;
    loop {
        /* for each row */
        let mut values: [Datum; PG_STAT_GET_SLRU_COLS as usize] =
            [0; PG_STAT_GET_SLRU_COLS as usize];
        let nulls: [bool; PG_STAT_GET_SLRU_COLS as usize] = [false; PG_STAT_GET_SLRU_COLS as usize];
        let stat: PgStat_SLRUStats;
        let name: *const c_char;

        name = pgstat_get_slru_name(i);

        if name.is_null() {
            break;
        }

        stat = *stats.offset(i as isize);

        values[0] = PointerGetDatum(cstring_to_text(name));
        values[1] = Int64GetDatum(stat.blocks_zeroed);
        values[2] = Int64GetDatum(stat.blocks_hit);
        values[3] = Int64GetDatum(stat.blocks_read);
        values[4] = Int64GetDatum(stat.blocks_written);
        values[5] = Int64GetDatum(stat.blocks_exists);
        values[6] = Int64GetDatum(stat.flush);
        values[7] = Int64GetDatum(stat.truncate);
        values[8] = TimestampTzGetDatum(stat.stat_reset_timestamp);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        i += 1;
    }

    0 as Datum
}

/* #define PG_STAT_GET_XACT_RELENTRY_INT64(stat) */
macro_rules! PG_STAT_GET_XACT_RELENTRY_INT64 {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let relid: Oid = PG_GETARG_OID(fcinfo, 0);
            let result: int64;
            let tabentry: *mut PgStat_TableStatus;

            tabentry = find_tabstat_entry(relid);
            if tabentry.is_null() {
                result = 0;
            } else {
                result = (*tabentry).counts.$stat as int64;
            }

            Int64GetDatum(result)
        }
    };
}

/* pg_stat_get_xact_numscans */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_numscans, numscans);

/* pg_stat_get_xact_tuples_returned */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_tuples_returned, tuples_returned);

/* pg_stat_get_xact_tuples_fetched */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_tuples_fetched, tuples_fetched);

/* pg_stat_get_xact_tuples_hot_updated */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_tuples_hot_updated, tuples_hot_updated);

/* pg_stat_get_xact_tuples_newpage_updated */
PG_STAT_GET_XACT_RELENTRY_INT64!(
    pg_stat_get_xact_tuples_newpage_updated,
    tuples_newpage_updated
);

/* pg_stat_get_xact_blocks_fetched */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_blocks_fetched, blocks_fetched);

/* pg_stat_get_xact_blocks_hit */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_blocks_hit, blocks_hit);

/* pg_stat_get_xact_tuples_inserted */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_tuples_inserted, tuples_inserted);

/* pg_stat_get_xact_tuples_updated */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_tuples_updated, tuples_updated);

/* pg_stat_get_xact_tuples_deleted */
PG_STAT_GET_XACT_RELENTRY_INT64!(pg_stat_get_xact_tuples_deleted, tuples_deleted);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_xact_function_calls(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let funcentry: *mut PgStat_FunctionCounts;

    funcentry = find_funcstat_entry(funcid);
    if funcentry.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }
    Int64GetDatum((*funcentry).numcalls)
}

/* #define PG_STAT_GET_XACT_FUNCENTRY_FLOAT8_MS(stat) */
macro_rules! PG_STAT_GET_XACT_FUNCENTRY_FLOAT8_MS {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
            let funcentry: *mut PgStat_FunctionCounts;

            funcentry = find_funcstat_entry(funcid);
            if funcentry.is_null() {
                PG_RETURN_NULL!(fcinfo);
            }
            Float8GetDatum(INSTR_TIME_GET_MILLISEC((*funcentry).$stat))
        }
    };
}

/* pg_stat_get_xact_function_total_time */
PG_STAT_GET_XACT_FUNCENTRY_FLOAT8_MS!(pg_stat_get_xact_function_total_time, total_time);

/* pg_stat_get_xact_function_self_time */
PG_STAT_GET_XACT_FUNCENTRY_FLOAT8_MS!(pg_stat_get_xact_function_self_time, self_time);

/* Get the timestamp of the current statistics snapshot */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_snapshot_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    /* uninitialized in the C; pgstat_get_stat_snapshot_timestamp() sets it */
    let mut have_snapshot: bool = false;
    let ts: TimestampTz;

    ts = pgstat_get_stat_snapshot_timestamp(&raw mut have_snapshot);

    if !have_snapshot {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(ts)
}

/* Discard the active statistics snapshot */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_clear_snapshot(_fcinfo: FunctionCallInfo) -> Datum {
    pgstat_clear_snapshot();

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Force statistics to be reported at the next occasion */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_force_next_flush(_fcinfo: FunctionCallInfo) -> Datum {
    pgstat_force_next_flush();

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Reset all counters for the current database */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset(_fcinfo: FunctionCallInfo) -> Datum {
    pgstat_reset_counters();

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Reset some shared cluster-wide counters
 *
 * When adding a new reset target, ideally the name should match that in
 * pgstat_kind_builtin_infos, if relevant.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_shared(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_reset_shared);
    #[allow(unused_assignments)] /* the C initializes target and never reads that */
    let mut target: *mut c_char = null_mut();

    if PG_ARGISNULL(fcinfo, 0) {
        /* Reset all the statistics when nothing is specified */
        pgstat_reset_of_kind(PGSTAT_KIND_ARCHIVER as PgStat_Kind);
        pgstat_reset_of_kind(PGSTAT_KIND_BGWRITER as PgStat_Kind);
        pgstat_reset_of_kind(PGSTAT_KIND_CHECKPOINTER as PgStat_Kind);
        pgstat_reset_of_kind(PGSTAT_KIND_IO as PgStat_Kind);
        pgstat_reset_of_kind(PGSTAT_KIND_LOCK as PgStat_Kind);
        XLogPrefetchResetStats();
        pgstat_reset_of_kind(PGSTAT_KIND_SLRU as PgStat_Kind);
        pgstat_reset_of_kind(PGSTAT_KIND_WAL as PgStat_Kind);

        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    target = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));

    if strcmp(target, c"archiver".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_ARCHIVER as PgStat_Kind);
    } else if strcmp(target, c"bgwriter".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_BGWRITER as PgStat_Kind);
    } else if strcmp(target, c"checkpointer".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_CHECKPOINTER as PgStat_Kind);
    } else if strcmp(target, c"io".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_IO as PgStat_Kind);
    } else if strcmp(target, c"lock".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_LOCK as PgStat_Kind);
    } else if strcmp(target, c"recovery_prefetch".as_ptr()) == 0 {
        XLogPrefetchResetStats();
    } else if strcmp(target, c"slru".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_SLRU as PgStat_Kind);
    } else if strcmp(target, c"wal".as_ptr()) == 0 {
        pgstat_reset_of_kind(PGSTAT_KIND_WAL as PgStat_Kind);
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("unrecognized reset target: \"%s\"", target),
            errhint!(
                "Target must be \"archiver\", \"bgwriter\", \"checkpointer\", \"io\", \"lock\", \"recovery_prefetch\", \"slru\", or \"wal\"."
            )
        );
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Reset statistics for a single object, which may be of current
 * database or shared across all databases in the cluster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_single_table_counters(fcinfo: FunctionCallInfo) -> Datum {
    let taboid: Oid = PG_GETARG_OID(fcinfo, 0);
    let dboid: Oid = if IsSharedRelation(taboid) {
        InvalidOid
    } else {
        MyDatabaseId
    };

    pgstat_reset(PGSTAT_KIND_RELATION as PgStat_Kind, dboid, taboid as uint64);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_single_function_counters(fcinfo: FunctionCallInfo) -> Datum {
    let funcoid: Oid = PG_GETARG_OID(fcinfo, 0);

    pgstat_reset(
        PGSTAT_KIND_FUNCTION as PgStat_Kind,
        MyDatabaseId,
        funcoid as uint64,
    );

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Reset statistics of backend with given PID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_backend_stats(fcinfo: FunctionCallInfo) -> Datum {
    let mut proc: *mut PGPROC;
    let beentry: *mut PgBackendStatus;
    let procNumber: ProcNumber;
    let backend_pid: c_int = PG_GETARG_INT32(fcinfo, 0);

    proc = BackendPidGetProc(backend_pid);

    /* This could be an auxiliary process */
    if proc.is_null() {
        proc = AuxiliaryPidGetProc(backend_pid);
    }

    if proc.is_null() {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    procNumber = GetNumberFromPGProc(proc) as ProcNumber;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* Check if the backend type tracks statistics */
    if !pgstat_tracks_backend_bktype((*beentry).st_backendType) {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* the int ProcNumber is converted to uint64, the parameter's type */
    pgstat_reset(
        PGSTAT_KIND_BACKEND as PgStat_Kind,
        InvalidOid,
        procNumber as uint64,
    );

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Reset SLRU counters (a specific one or all of them). */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_slru(fcinfo: FunctionCallInfo) -> Datum {
    #[allow(unused_assignments)] /* the C initializes target and never reads that */
    let mut target: *mut c_char = null_mut();

    if PG_ARGISNULL(fcinfo, 0) {
        pgstat_reset_of_kind(PGSTAT_KIND_SLRU as PgStat_Kind);
    } else {
        target = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
        pgstat_reset_slru(target);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Reset replication slots stats (a specific one or all of them). */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_replication_slot(fcinfo: FunctionCallInfo) -> Datum {
    #[allow(unused_assignments)] /* the C initializes target and never reads that */
    let mut target: *mut c_char = null_mut();

    if PG_ARGISNULL(fcinfo, 0) {
        pgstat_reset_of_kind(PGSTAT_KIND_REPLSLOT as PgStat_Kind);
    } else {
        target = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
        pgstat_reset_replslot(target);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Reset subscription stats (a specific one or all of them) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_reset_subscription_stats(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_reset_subscription_stats);
    let subid: Oid;

    if PG_ARGISNULL(fcinfo, 0) {
        /* Clear all subscription stats */
        pgstat_reset_of_kind(PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind);
    } else {
        subid = PG_GETARG_OID(fcinfo, 0);

        if !OidIsValid(subid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid subscription OID %u", subid)
            );
        }
        pgstat_reset(
            PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
            InvalidOid,
            subid as uint64,
        );
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_archiver(_fcinfo: FunctionCallInfo) -> Datum {
    let tupdesc: TupleDesc;
    let mut values: [Datum; 7] = [0; 7];
    let mut nulls: [bool; 7] = [false; 7];
    let archiver_stats: *mut PgStat_ArchiverStats;

    /* Initialise attributes information in the tuple descriptor */
    tupdesc = CreateTemplateTupleDesc(7);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"archived_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"last_archived_wal".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        3 as AttrNumber,
        c"last_archived_time".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        4 as AttrNumber,
        c"failed_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        5 as AttrNumber,
        c"last_failed_wal".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        6 as AttrNumber,
        c"last_failed_time".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        7 as AttrNumber,
        c"stats_reset".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );

    TupleDescFinalize(tupdesc);
    BlessTupleDesc(tupdesc);

    /* Get statistics about the archiver process */
    archiver_stats = pgstat_fetch_stat_archiver();

    /* Fill values and NULLs */
    values[0] = Int64GetDatum((*archiver_stats).archived_count);
    if (*archiver_stats).last_archived_wal[0] == b'\0' as c_char {
        nulls[1] = true;
    } else {
        values[1] = CStringGetTextDatum((*archiver_stats).last_archived_wal.as_ptr());
    }

    if (*archiver_stats).last_archived_timestamp == 0 {
        nulls[2] = true;
    } else {
        values[2] = TimestampTzGetDatum((*archiver_stats).last_archived_timestamp);
    }

    values[3] = Int64GetDatum((*archiver_stats).failed_count);
    if (*archiver_stats).last_failed_wal[0] == b'\0' as c_char {
        nulls[4] = true;
    } else {
        values[4] = CStringGetTextDatum((*archiver_stats).last_failed_wal.as_ptr());
    }

    if (*archiver_stats).last_failed_timestamp == 0 {
        nulls[5] = true;
    } else {
        values[5] = TimestampTzGetDatum((*archiver_stats).last_failed_timestamp);
    }

    if (*archiver_stats).stat_reset_timestamp == 0 {
        nulls[6] = true;
    } else {
        values[6] = TimestampTzGetDatum((*archiver_stats).stat_reset_timestamp);
    }

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

/*
 * Get the statistics for the replication slot. If the slot statistics is not
 * available, return all-zeroes stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_replication_slot(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_REPLICATION_SLOT_COLS 13 */
    const PG_STAT_GET_REPLICATION_SLOT_COLS: c_int = 13;
    let slotname_text: *mut text = PG_GETARG_TEXT_P(fcinfo, 0);
    let mut slotname = MaybeUninit::<NameData>::uninit();
    let tupdesc: TupleDesc;
    let mut values: [Datum; PG_STAT_GET_REPLICATION_SLOT_COLS as usize] =
        [0; PG_STAT_GET_REPLICATION_SLOT_COLS as usize];
    let mut nulls: [bool; PG_STAT_GET_REPLICATION_SLOT_COLS as usize] =
        [false; PG_STAT_GET_REPLICATION_SLOT_COLS as usize];
    let mut slotent: *mut PgStat_StatReplSlotEntry;
    let mut allzero = MaybeUninit::<PgStat_StatReplSlotEntry>::uninit();

    /* Initialise attributes information in the tuple descriptor */
    tupdesc = CreateTemplateTupleDesc(PG_STAT_GET_REPLICATION_SLOT_COLS);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"slot_name".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"spill_txns".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        3 as AttrNumber,
        c"spill_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        4 as AttrNumber,
        c"spill_bytes".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        5 as AttrNumber,
        c"stream_txns".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        6 as AttrNumber,
        c"stream_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        7 as AttrNumber,
        c"stream_bytes".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        8 as AttrNumber,
        c"mem_exceeded_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        9 as AttrNumber,
        c"total_txns".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        10 as AttrNumber,
        c"total_bytes".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        11 as AttrNumber,
        c"slotsync_skip_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        12 as AttrNumber,
        c"slotsync_last_skip".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        13 as AttrNumber,
        c"stats_reset".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);
    BlessTupleDesc(tupdesc);

    namestrcpy(slotname.as_mut_ptr(), text_to_cstring(slotname_text));
    slotent = pgstat_fetch_replslot(*slotname.as_ptr());
    if slotent.is_null() {
        /*
         * If the slot is not found, initialise its stats. This is possible if
         * the create slot message is lost.
         */
        memset(
            allzero.as_mut_ptr() as *mut c_void,
            0,
            size_of::<PgStat_StatReplSlotEntry>(),
        );
        slotent = allzero.as_mut_ptr();
    }

    values[0] = CStringGetTextDatum(NameStr(slotname.as_ptr()));
    values[1] = Int64GetDatum((*slotent).spill_txns);
    values[2] = Int64GetDatum((*slotent).spill_count);
    values[3] = Int64GetDatum((*slotent).spill_bytes);
    values[4] = Int64GetDatum((*slotent).stream_txns);
    values[5] = Int64GetDatum((*slotent).stream_count);
    values[6] = Int64GetDatum((*slotent).stream_bytes);
    values[7] = Int64GetDatum((*slotent).mem_exceeded_count);
    values[8] = Int64GetDatum((*slotent).total_txns);
    values[9] = Int64GetDatum((*slotent).total_bytes);
    values[10] = Int64GetDatum((*slotent).slotsync_skip_count);

    if (*slotent).slotsync_last_skip == 0 {
        nulls[11] = true;
    } else {
        values[11] = TimestampTzGetDatum((*slotent).slotsync_last_skip);
    }

    if (*slotent).stat_reset_timestamp == 0 {
        nulls[12] = true;
    } else {
        values[12] = TimestampTzGetDatum((*slotent).stat_reset_timestamp);
    }

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

/*
 * Get the subscription statistics for the given subscription. If the
 * subscription statistics is not available, return all-zeros stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_subscription_stats(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_SUBSCRIPTION_STATS_COLS	13 */
    const PG_STAT_GET_SUBSCRIPTION_STATS_COLS: c_int = 13;
    let subid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tupdesc: TupleDesc;
    let mut values: [Datum; PG_STAT_GET_SUBSCRIPTION_STATS_COLS as usize] =
        [0; PG_STAT_GET_SUBSCRIPTION_STATS_COLS as usize];
    let mut nulls: [bool; PG_STAT_GET_SUBSCRIPTION_STATS_COLS as usize] =
        [false; PG_STAT_GET_SUBSCRIPTION_STATS_COLS as usize];
    let mut subentry: *mut PgStat_StatSubEntry;
    let mut allzero = MaybeUninit::<PgStat_StatSubEntry>::uninit();
    let mut i: c_int = 0;

    /* Get subscription stats */
    subentry = pgstat_fetch_stat_subscription(subid);

    /* Initialise attributes information in the tuple descriptor */
    tupdesc = CreateTemplateTupleDesc(PG_STAT_GET_SUBSCRIPTION_STATS_COLS);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"subid".as_ptr(),
        OIDOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"apply_error_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        3 as AttrNumber,
        c"sync_seq_error_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        4 as AttrNumber,
        c"sync_table_error_count".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        5 as AttrNumber,
        c"confl_insert_exists".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        6 as AttrNumber,
        c"confl_update_origin_differs".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        7 as AttrNumber,
        c"confl_update_exists".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        8 as AttrNumber,
        c"confl_update_deleted".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        9 as AttrNumber,
        c"confl_update_missing".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        10 as AttrNumber,
        c"confl_delete_origin_differs".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        11 as AttrNumber,
        c"confl_delete_missing".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        12 as AttrNumber,
        c"confl_multiple_unique_conflicts".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        13 as AttrNumber,
        c"stats_reset".as_ptr(),
        TIMESTAMPTZOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);
    BlessTupleDesc(tupdesc);

    if subentry.is_null() {
        /* If the subscription is not found, initialise its stats */
        memset(
            allzero.as_mut_ptr() as *mut c_void,
            0,
            size_of::<PgStat_StatSubEntry>(),
        );
        subentry = allzero.as_mut_ptr();
    }

    /* subid */
    values[i as usize] = ObjectIdGetDatum(subid);
    i += 1;

    /* apply_error_count */
    values[i as usize] = Int64GetDatum((*subentry).apply_error_count);
    i += 1;

    /* sync_seq_error_count */
    values[i as usize] = Int64GetDatum((*subentry).sync_seq_error_count);
    i += 1;

    /* sync_table_error_count */
    values[i as usize] = Int64GetDatum((*subentry).sync_table_error_count);
    i += 1;

    /* conflict count */
    let mut nconflict: c_int = 0;
    while nconflict < CONFLICT_NUM_TYPES {
        values[i as usize] = Int64GetDatum((*subentry).conflict_count[nconflict as usize]);
        i += 1;
        nconflict += 1;
    }

    /* stats_reset */
    if (*subentry).stat_reset_timestamp == 0 {
        nulls[i as usize] = true;
    } else {
        values[i as usize] = TimestampTzGetDatum((*subentry).stat_reset_timestamp);
    }

    Assert!(i + 1 == PG_STAT_GET_SUBSCRIPTION_STATS_COLS);

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

/*
 * Checks for presence of stats for object with provided kind, database oid,
 * object oid.
 *
 * This is useful for tests, but not really anything else. Therefore not
 * documented.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_have_stats(fcinfo: FunctionCallInfo) -> Datum {
    let stats_type: *mut c_char = text_to_cstring(PG_GETARG_TEXT_P(fcinfo, 0));
    let dboid: Oid = PG_GETARG_OID(fcinfo, 1);
    let objid: uint64 = PG_GETARG_INT64(fcinfo, 2) as uint64;
    let kind: PgStat_Kind = pgstat_get_kind_from_str(stats_type);

    BoolGetDatum(pgstat_have_entry(kind, dboid, objid))
}
