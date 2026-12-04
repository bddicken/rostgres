/*-------------------------------------------------------------------------
 *
 * basebackup_target.rs
 *	  Base backups can be "targeted", which means that they can be sent
 *	  somewhere other than to the client which requested the backup.
 *	  Furthermore, new targets can be defined by extensions. This file
 *	  contains code to support that functionality.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_target.rs
 *
 * Ported from basebackup_target.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(BaseBackupAddTarget(_, _, _));
pg_check_decl!(BaseBackupGetTargetHandle(_, _));
pg_check_decl!(BaseBackupGetSink(_, _));

#[repr(C)]
struct BaseBackupTargetType {
    name: *mut c_char,
    check_detail: Option<unsafe extern "C" fn(*mut c_char, *mut c_char) -> *mut c_void>,
    get_sink: Option<unsafe extern "C" fn(*mut bbsink, *mut c_void) -> *mut bbsink>,
}

/*
 * backup/basebackup_target.h declares BaseBackupTargetHandle as an
 * incomplete type, which the bindings carry as an opaque struct,
 * pg_sys::BaseBackupTargetHandle.  The definition here is a type of its own,
 * which shadows the opaque one in this file.  The exported functions take
 * and return pg_sys::BaseBackupTargetHandle, as their declarations say, and
 * convert the pointer on the way in or out.
 */
#[repr(C)]
struct BaseBackupTargetHandle {
    type_: *mut BaseBackupTargetType,
    detail_arg: *mut c_void,
}

/* The layouts of the C's structs (sizeof/offsetof of the C, arm64 macOS). */
const _: () = assert!(align_of::<BaseBackupTargetType>() == 8);
const _: () = assert!(offset_of!(BaseBackupTargetType, name) == 0);
const _: () = assert!(offset_of!(BaseBackupTargetType, check_detail) == 8);
const _: () = assert!(offset_of!(BaseBackupTargetType, get_sink) == 16);
const _: () = assert!(size_of::<BaseBackupTargetType>() == 24);
const _: () = assert!(align_of::<BaseBackupTargetHandle>() == 8);
const _: () = assert!(offset_of!(BaseBackupTargetHandle, type_) == 0);
const _: () = assert!(offset_of!(BaseBackupTargetHandle, detail_arg) == 8);
const _: () = assert!(size_of::<BaseBackupTargetHandle>() == 16);

/*
 * blackhole_get_sink, server_get_sink, reject_target_detail and
 * server_check_detail are static in the C, but their addresses are stored
 * in the table below, so they have the C ABI.
 *
 * The table is not const in the C: BaseBackupTargetTypeList points into it,
 * and BaseBackupAddTarget() updates an entry it finds there by name.
 */
static mut builtin_backup_targets: [BaseBackupTargetType; 3] = [
    BaseBackupTargetType {
        name: c"blackhole".as_ptr() as *mut c_char,
        check_detail: Some(reject_target_detail),
        get_sink: Some(blackhole_get_sink),
    },
    BaseBackupTargetType {
        name: c"server".as_ptr() as *mut c_char,
        check_detail: Some(server_check_detail),
        get_sink: Some(server_get_sink),
    },
    /* { NULL }: the remaining members zero */
    BaseBackupTargetType {
        name: null_mut(),
        check_detail: None,
        get_sink: None,
    },
];

static mut BaseBackupTargetTypeList: *mut List = NIL;

/*
 * Add a new base backup target type.
 *
 * This is intended for use by server extensions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BaseBackupAddTarget(
    name: *mut c_char,
    check_detail: Option<unsafe extern "C" fn(*mut c_char, *mut c_char) -> *mut c_void>,
    get_sink: Option<unsafe extern "C" fn(*mut bbsink, *mut c_void) -> *mut bbsink>,
) {
    let newtype: *mut BaseBackupTargetType;
    let oldcontext: MemoryContext;
    let mut lc: *mut ListCell;

    /* If the target list is not yet initialized, do that first. */
    if BaseBackupTargetTypeList == NIL {
        initialize_target_list();
    }

    /* Search the target type list for an existing entry with this name. */
    foreach!(lc, BaseBackupTargetTypeList, {
        let ttype: *mut BaseBackupTargetType = *lfirst(lc) as *mut BaseBackupTargetType;

        if strcmp((*ttype).name, name) == 0 {
            /*
             * We found one, so update it.
             *
             * It is probably not a great idea to call BaseBackupAddTarget for
             * the same name multiple times, but if it happens, this seems
             * like the sanest behavior.
             */
            (*ttype).check_detail = check_detail;
            (*ttype).get_sink = get_sink;
            return;
        }
    });

    /*
     * We use TopMemoryContext for allocations here to make sure that the data
     * we need doesn't vanish under us; that's also why we copy the target
     * name into a newly-allocated chunk of memory.
     */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    newtype = palloc_object::<BaseBackupTargetType>();
    (*newtype).name = pstrdup(name);
    (*newtype).check_detail = check_detail;
    (*newtype).get_sink = get_sink;
    BaseBackupTargetTypeList = lappend(BaseBackupTargetTypeList, newtype as *mut c_void);
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Look up a base backup target and validate the target_detail.
 *
 * Extensions that define new backup targets will probably define a new
 * type of bbsink to match. Validation of the target_detail can be performed
 * either in the check_detail routine called here, or in the bbsink
 * constructor, which will be called from BaseBackupGetSink. It's mostly
 * a matter of taste, but the check_detail function runs somewhat earlier.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BaseBackupGetTargetHandle(
    target: *mut c_char,
    target_detail: *mut c_char,
) -> *mut pg_sys::BaseBackupTargetHandle {
    pg_func!(BaseBackupGetTargetHandle);
    let mut lc: *mut ListCell;

    /* If the target list is not yet initialized, do that first. */
    if BaseBackupTargetTypeList == NIL {
        initialize_target_list();
    }

    /* Search the target type list for a match. */
    foreach!(lc, BaseBackupTargetTypeList, {
        let ttype: *mut BaseBackupTargetType = *lfirst(lc) as *mut BaseBackupTargetType;

        if strcmp((*ttype).name, target) == 0 {
            let handle: *mut BaseBackupTargetHandle;

            /* Found the target. */
            handle = palloc_object::<BaseBackupTargetHandle>();
            (*handle).type_ = ttype;
            (*handle).detail_arg = (*ttype).check_detail.unwrap_unchecked()(target, target_detail);

            return handle as *mut pg_sys::BaseBackupTargetHandle;
        }
    });

    /* Did not find the target. */
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("unrecognized target: \"%s\"", target)
    );

    /* keep compiler quiet */
    /* return NULL; */
}

/*
 * Construct a bbsink that will implement the backup target.
 *
 * The get_sink function does all the real work, so all we have to do here
 * is call it with the correct arguments. Whatever the check_detail function
 * returned is here passed through to the get_sink function. This lets those
 * two functions communicate with each other, if they wish. If not, the
 * check_detail function can simply return the target_detail and let the
 * get_sink function take it from there.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BaseBackupGetSink(
    handle: *mut pg_sys::BaseBackupTargetHandle,
    next_sink: *mut bbsink,
) -> *mut bbsink {
    let handle: *mut BaseBackupTargetHandle = handle as *mut BaseBackupTargetHandle;

    (*(*handle).type_).get_sink.unwrap_unchecked()(next_sink, (*handle).detail_arg)
}

/*
 * Load predefined target types into BaseBackupTargetTypeList.
 */
unsafe fn initialize_target_list() {
    let mut ttype: *mut BaseBackupTargetType =
        (&raw mut builtin_backup_targets).cast::<BaseBackupTargetType>();
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    while !(*ttype).name.is_null() {
        BaseBackupTargetTypeList = lappend(BaseBackupTargetTypeList, ttype as *mut c_void);
        ttype = ttype.add(1);
    }
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Normally, a get_sink function should construct and return a new bbsink that
 * implements the backup target, but the 'blackhole' target just throws the
 * data away. We could implement that by adding a bbsink that does nothing
 * but forward, but it's even cheaper to implement that by not adding a bbsink
 * at all.
 */
#[allow(unused_variables)]
unsafe extern "C" fn blackhole_get_sink(
    next_sink: *mut bbsink,
    detail_arg: *mut c_void,
) -> *mut bbsink {
    next_sink
}

/*
 * Create a bbsink implementing a server-side backup.
 */
unsafe extern "C" fn server_get_sink(
    next_sink: *mut bbsink,
    detail_arg: *mut c_void,
) -> *mut bbsink {
    /* the void * converted to the char * parameter */
    bbsink_server_new(next_sink, detail_arg as *mut c_char)
}

/*
 * Implement target-detail checking for a target that does not accept a
 * detail.
 */
unsafe extern "C" fn reject_target_detail(
    target: *mut c_char,
    target_detail: *mut c_char,
) -> *mut c_void {
    pg_func!(reject_target_detail);
    if !target_detail.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("target \"%s\" does not accept a target detail", target)
        );
    }

    null_mut()
}

/*
 * Implement target-detail checking for a server-side backup.
 *
 * target_detail should be the name of the directory to which the backup
 * should be written, but we don't check that here. Rather, that check,
 * as well as the necessary permissions checking, happens in bbsink_server_new.
 */
unsafe extern "C" fn server_check_detail(
    target: *mut c_char,
    target_detail: *mut c_char,
) -> *mut c_void {
    pg_func!(server_check_detail);
    if target_detail.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("target \"%s\" requires a target detail", target)
        );
    }

    target_detail as *mut c_void
}
