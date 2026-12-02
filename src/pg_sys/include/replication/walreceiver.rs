//! Twins of the macros and inline functions in
//! src/include/replication/walreceiver.h.
//!
//! The `walrcv_*` macros call through the table of function pointers that
//! libpqwalreceiver installs in `WalReceiverFunctions`.  As RULES.md section
//! 3 says for calls through a C function pointer, the twins do not test the
//! table or the pointer for NULL, since the C does not.

use core::ffi::*;

use crate::*;

/// ```c
/// #define walrcv_connect(conninfo, replication, logical, must_use_password, appname, err) \
///     WalReceiverFunctions->walrcv_connect(conninfo, replication, logical, must_use_password, appname, err)
/// ```
#[inline(always)]
pub unsafe fn walrcv_connect(
    conninfo: *const c_char,
    replication: bool,
    logical: bool,
    must_use_password: bool,
    appname: *const c_char,
    err: *mut *mut c_char,
) -> *mut WalReceiverConn {
    (*WalReceiverFunctions).walrcv_connect.unwrap_unchecked()(
        conninfo,
        replication,
        logical,
        must_use_password,
        appname,
        err,
    )
}

/// ```c
/// #define walrcv_check_conninfo(conninfo, must_use_password) \
///     WalReceiverFunctions->walrcv_check_conninfo(conninfo, must_use_password)
/// ```
#[inline(always)]
pub unsafe fn walrcv_check_conninfo(conninfo: *const c_char, must_use_password: bool) {
    (*WalReceiverFunctions)
        .walrcv_check_conninfo
        .unwrap_unchecked()(conninfo, must_use_password)
}

/// ```c
/// #define walrcv_server_version(conn) \
///     WalReceiverFunctions->walrcv_server_version(conn)
/// ```
#[inline(always)]
pub unsafe fn walrcv_server_version(conn: *mut WalReceiverConn) -> c_int {
    (*WalReceiverFunctions)
        .walrcv_server_version
        .unwrap_unchecked()(conn)
}

/// ```c
/// #define walrcv_create_slot(conn, slotname, temporary, two_phase, failover, snapshot_action, lsn) \
///     WalReceiverFunctions->walrcv_create_slot(conn, slotname, temporary, two_phase, failover, snapshot_action, lsn)
/// ```
#[inline(always)]
pub unsafe fn walrcv_create_slot(
    conn: *mut WalReceiverConn,
    slotname: *const c_char,
    temporary: bool,
    two_phase: bool,
    failover: bool,
    snapshot_action: CRSSnapshotAction,
    lsn: *mut XLogRecPtr,
) -> *mut c_char {
    (*WalReceiverFunctions)
        .walrcv_create_slot
        .unwrap_unchecked()(
        conn,
        slotname,
        temporary,
        two_phase,
        failover,
        snapshot_action,
        lsn,
    )
}

/// ```c
/// #define walrcv_alter_slot(conn, slotname, failover, two_phase) \
///     WalReceiverFunctions->walrcv_alter_slot(conn, slotname, failover, two_phase)
/// ```
#[inline(always)]
pub unsafe fn walrcv_alter_slot(
    conn: *mut WalReceiverConn,
    slotname: *const c_char,
    failover: *const bool,
    two_phase: *const bool,
) {
    (*WalReceiverFunctions).walrcv_alter_slot.unwrap_unchecked()(
        conn, slotname, failover, two_phase,
    )
}

/// ```c
/// #define walrcv_exec(conn, exec, nRetTypes, retTypes) \
///     WalReceiverFunctions->walrcv_exec(conn, exec, nRetTypes, retTypes)
/// ```
#[inline(always)]
pub unsafe fn walrcv_exec(
    conn: *mut WalReceiverConn,
    exec: *const c_char,
    nRetTypes: c_int,
    retTypes: *const Oid,
) -> *mut WalRcvExecResult {
    (*WalReceiverFunctions).walrcv_exec.unwrap_unchecked()(conn, exec, nRetTypes, retTypes)
}

/// ```c
/// #define walrcv_disconnect(conn) \
///     WalReceiverFunctions->walrcv_disconnect(conn)
/// ```
#[inline(always)]
pub unsafe fn walrcv_disconnect(conn: *mut WalReceiverConn) {
    (*WalReceiverFunctions).walrcv_disconnect.unwrap_unchecked()(conn)
}

/// ```c
/// static inline void
/// walrcv_clear_result(WalRcvExecResult *walres)
/// {
///     if (!walres)
///         return;
///
///     if (walres->err)
///         pfree(walres->err);
///
///     if (walres->tuplestore)
///         tuplestore_end(walres->tuplestore);
///
///     if (walres->tupledesc)
///         FreeTupleDesc(walres->tupledesc);
///
///     pfree(walres);
/// }
/// ```
#[inline(always)]
pub unsafe fn walrcv_clear_result(walres: *mut WalRcvExecResult) {
    if walres.is_null() {
        return;
    }

    if !(*walres).err.is_null() {
        pfree((*walres).err as *mut c_void);
    }

    if !(*walres).tuplestore.is_null() {
        tuplestore_end((*walres).tuplestore);
    }

    if !(*walres).tupledesc.is_null() {
        FreeTupleDesc((*walres).tupledesc);
    }

    pfree(walres as *mut c_void);
}
