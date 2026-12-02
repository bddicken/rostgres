/*-------------------------------------------------------------------------
 *
 * pg_config.rs
 *		Expose same output as pg_config except as an SRF
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/pg_config.rs
 *
 * Ported from pg_config.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::size_of_val;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pg_config(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_config(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let configdata: *mut ConfigData;
    let mut configdata_len: usize = 0;
    let mut i: c_int = 0;

    /* initialize our tuplestore */
    InitMaterializedSRF(fcinfo, 0);

    configdata = get_configdata((&raw const my_exec_path).cast(), &raw mut configdata_len);
    /* for (i = 0; i < configdata_len; i++): i is already 0 from its
     * initializer; the int is converted to size_t for the comparison */
    while (i as usize) < configdata_len {
        /* uninitialized in the C; the memsets below set them */
        let mut values: [Datum; 2] = [0; 2];
        let mut nulls: [bool; 2] = [false; 2];

        memset(values.as_mut_ptr().cast(), 0, size_of_val(&values));
        memset(nulls.as_mut_ptr().cast(), 0, size_of_val(&nulls));

        values[0] = CStringGetTextDatum((*configdata.add(i as usize)).name);
        values[1] = CStringGetTextDatum((*configdata.add(i as usize)).setting);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        i += 1;
    }

    return 0 as Datum;
}
