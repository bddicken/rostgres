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

/* added by e58 */

/// ```c
/// #define AllowCascadeReplication() (EnableHotStandby && max_wal_senders > 0)
/// ```
///
/// The C expression is an int used as a truth value.  A function, since the
/// macro reads two variables each time it is used.
#[inline(always)]
pub unsafe fn AllowCascadeReplication() -> bool {
    EnableHotStandby && max_wal_senders > 0
}

/* added by e65 */

/// ```c
/// #define walrcv_get_conninfo(conn) \
///     WalReceiverFunctions->walrcv_get_conninfo(conn)
/// ```
#[inline(always)]
pub unsafe fn walrcv_get_conninfo(conn: *mut WalReceiverConn) -> *mut c_char {
    (*WalReceiverFunctions)
        .walrcv_get_conninfo
        .unwrap_unchecked()(conn)
}

/// ```c
/// #define walrcv_get_senderinfo(conn, sender_host, sender_port) \
///     WalReceiverFunctions->walrcv_get_senderinfo(conn, sender_host, sender_port)
/// ```
#[inline(always)]
pub unsafe fn walrcv_get_senderinfo(
    conn: *mut WalReceiverConn,
    sender_host: *mut *mut c_char,
    sender_port: *mut c_int,
) {
    (*WalReceiverFunctions)
        .walrcv_get_senderinfo
        .unwrap_unchecked()(conn, sender_host, sender_port)
}

/// ```c
/// #define walrcv_identify_system(conn, primary_tli, server_lsn) \
///     WalReceiverFunctions->walrcv_identify_system(conn, primary_tli, server_lsn)
/// ```
#[inline(always)]
pub unsafe fn walrcv_identify_system(
    conn: *mut WalReceiverConn,
    primary_tli: *mut TimeLineID,
    server_lsn: *mut XLogRecPtr,
) -> *mut c_char {
    (*WalReceiverFunctions)
        .walrcv_identify_system
        .unwrap_unchecked()(conn, primary_tli, server_lsn)
}

/// ```c
/// #define walrcv_readtimelinehistoryfile(conn, tli, filename, content, size) \
///     WalReceiverFunctions->walrcv_readtimelinehistoryfile(conn, tli, filename, content, size)
/// ```
#[inline(always)]
pub unsafe fn walrcv_readtimelinehistoryfile(
    conn: *mut WalReceiverConn,
    tli: TimeLineID,
    filename: *mut *mut c_char,
    content: *mut *mut c_char,
    size: *mut c_int,
) {
    (*WalReceiverFunctions)
        .walrcv_readtimelinehistoryfile
        .unwrap_unchecked()(conn, tli, filename, content, size)
}

/// ```c
/// #define walrcv_startstreaming(conn, options) \
///     WalReceiverFunctions->walrcv_startstreaming(conn, options)
/// ```
#[inline(always)]
pub unsafe fn walrcv_startstreaming(
    conn: *mut WalReceiverConn,
    options: *const WalRcvStreamOptions,
) -> bool {
    (*WalReceiverFunctions)
        .walrcv_startstreaming
        .unwrap_unchecked()(conn, options)
}

/// ```c
/// #define walrcv_endstreaming(conn, next_tli) \
///     WalReceiverFunctions->walrcv_endstreaming(conn, next_tli)
/// ```
#[inline(always)]
pub unsafe fn walrcv_endstreaming(conn: *mut WalReceiverConn, next_tli: *mut TimeLineID) {
    (*WalReceiverFunctions)
        .walrcv_endstreaming
        .unwrap_unchecked()(conn, next_tli)
}

/// ```c
/// #define walrcv_receive(conn, buffer, wait_fd) \
///     WalReceiverFunctions->walrcv_receive(conn, buffer, wait_fd)
/// ```
#[inline(always)]
pub unsafe fn walrcv_receive(
    conn: *mut WalReceiverConn,
    buffer: *mut *mut c_char,
    wait_fd: *mut pgsocket,
) -> c_int {
    (*WalReceiverFunctions).walrcv_receive.unwrap_unchecked()(conn, buffer, wait_fd)
}

/// ```c
/// #define walrcv_send(conn, buffer, nbytes) \
///     WalReceiverFunctions->walrcv_send(conn, buffer, nbytes)
/// ```
#[inline(always)]
pub unsafe fn walrcv_send(conn: *mut WalReceiverConn, buffer: *const c_char, nbytes: c_int) {
    (*WalReceiverFunctions).walrcv_send.unwrap_unchecked()(conn, buffer, nbytes)
}

/// ```c
/// #define walrcv_get_backend_pid(conn) \
///     WalReceiverFunctions->walrcv_get_backend_pid(conn)
/// ```
#[inline(always)]
pub unsafe fn walrcv_get_backend_pid(conn: *mut WalReceiverConn) -> pid_t {
    (*WalReceiverFunctions)
        .walrcv_get_backend_pid
        .unwrap_unchecked()(conn)
}

/* added by e66 */

/// ```c
/// #define walrcv_get_dbname_from_conninfo(conninfo) \
///     WalReceiverFunctions->walrcv_get_dbname_from_conninfo(conninfo)
/// ```
#[inline(always)]
pub unsafe fn walrcv_get_dbname_from_conninfo(conninfo: *const c_char) -> *mut c_char {
    (*WalReceiverFunctions)
        .walrcv_get_dbname_from_conninfo
        .unwrap_unchecked()(conninfo)
}
