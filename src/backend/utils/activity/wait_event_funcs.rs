/*------------------------------------------------------------------------
 *
 * wait_event_funcs.rs
 *	  Functions for accessing wait event data.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/wait_event_funcs.rs
 *
 * Ported from wait_event_funcs.c.
 *
 *------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(pg_get_wait_events(_));

/*
 * Each wait event has one corresponding entry in this structure, fed to
 * the SQL function of this file.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct WaitEventDataEntry {
    type_: *const c_char,
    name: *const c_char,
    description: *const c_char,
}

/* The C's anonymous struct: three pointers, 24 bytes on 64-bit platforms. */
const _: () = {
    assert!(size_of::<WaitEventDataEntry>() == 3 * size_of::<*const c_char>());
    assert!(offset_of!(WaitEventDataEntry, type_) == 0);
    assert!(offset_of!(WaitEventDataEntry, name) == size_of::<*const c_char>());
    assert!(offset_of!(WaitEventDataEntry, description) == 2 * size_of::<*const c_char>());
};

/*
 * A Rust static must be Sync, which a struct holding raw pointers is not by
 * default; every pointer in the table points to a string literal and
 * nothing ever writes through it.
 */
unsafe impl Sync for WaitEventDataEntry {}

/*
 * static const struct { ... } waitEventData[] =
 * {
 * #include "utils/wait_event_funcs_data.c"
 *     /* end of list */
 *     {NULL, NULL, NULL}
 * };
 *
 * The elements of the generated file come from wait_event_funcs_data in
 * pg_sys, which src/pg_sys/build.rs generates from the same file.
 */
static waitEventData: [WaitEventDataEntry; wait_event_funcs_data.len() + 1] = {
    let mut data = [WaitEventDataEntry {
        type_: null(),
        name: null(),
        description: null(),
    }; wait_event_funcs_data.len() + 1];
    let mut i = 0;
    while i < wait_event_funcs_data.len() {
        data[i] = WaitEventDataEntry {
            type_: wait_event_funcs_data[i][0].as_ptr(),
            name: wait_event_funcs_data[i][1].as_ptr(),
            description: wait_event_funcs_data[i][2].as_ptr(),
        };
        i += 1;
    }
    /* end of list: the last element stays {NULL, NULL, NULL} */
    data
};

/*
 * pg_get_wait_events
 *
 * List information about wait events (type, name and description).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_wait_events(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_GET_WAIT_EVENTS_COLS 3 */
    const PG_GET_WAIT_EVENTS_COLS: usize = 3;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut waiteventnames: *mut *mut c_char;
    let mut nbwaitevents: c_int = 0;

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    /* Iterate over the list of wait events */
    /* the list ends with a NULL type, so idx stays in bounds */
    let mut idx: usize = 0;
    while !waitEventData[idx].type_.is_null() {
        let mut values: [Datum; PG_GET_WAIT_EVENTS_COLS] = [0; PG_GET_WAIT_EVENTS_COLS];
        let nulls: [bool; PG_GET_WAIT_EVENTS_COLS] = [false; PG_GET_WAIT_EVENTS_COLS];

        values[0] = CStringGetTextDatum(waitEventData[idx].type_);
        values[1] = CStringGetTextDatum(waitEventData[idx].name);
        values[2] = CStringGetTextDatum(waitEventData[idx].description);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        idx += 1;
    }

    /* Handle custom wait events for extensions */
    waiteventnames = GetWaitEventCustomNames(PG_WAIT_EXTENSION, &raw mut nbwaitevents);

    let mut idx: c_int = 0;
    while idx < nbwaitevents {
        let mut buf = MaybeUninit::<StringInfoData>::uninit();
        let mut values: [Datum; PG_GET_WAIT_EVENTS_COLS] = [0; PG_GET_WAIT_EVENTS_COLS];
        let nulls: [bool; PG_GET_WAIT_EVENTS_COLS] = [false; PG_GET_WAIT_EVENTS_COLS];

        values[0] = CStringGetTextDatum(c"Extension".as_ptr());
        values[1] = CStringGetTextDatum(*waiteventnames.offset(idx as isize));

        initStringInfo(buf.as_mut_ptr());
        appendStringInfo!(
            buf.as_mut_ptr(),
            "Waiting for custom wait event \"%s\" defined by extension module",
            *waiteventnames.offset(idx as isize)
        );

        values[2] = CStringGetTextDatum((*buf.as_ptr()).data);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        idx += 1;
    }

    /* Likewise for injection points */
    waiteventnames = GetWaitEventCustomNames(PG_WAIT_INJECTIONPOINT, &raw mut nbwaitevents);

    let mut idx: c_int = 0;
    while idx < nbwaitevents {
        let mut buf = MaybeUninit::<StringInfoData>::uninit();
        let mut values: [Datum; PG_GET_WAIT_EVENTS_COLS] = [0; PG_GET_WAIT_EVENTS_COLS];
        let nulls: [bool; PG_GET_WAIT_EVENTS_COLS] = [false; PG_GET_WAIT_EVENTS_COLS];

        values[0] = CStringGetTextDatum(c"InjectionPoint".as_ptr());
        values[1] = CStringGetTextDatum(*waiteventnames.offset(idx as isize));

        initStringInfo(buf.as_mut_ptr());
        appendStringInfo!(
            buf.as_mut_ptr(),
            "Waiting for injection point \"%s\"",
            *waiteventnames.offset(idx as isize)
        );

        values[2] = CStringGetTextDatum((*buf.as_ptr()).data);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        idx += 1;
    }

    0 as Datum
}
