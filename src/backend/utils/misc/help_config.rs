/*-------------------------------------------------------------------------
 * help_config.rs
 *
 * Displays available options under grand unified configuration scheme
 *
 * Options whose flag bits are set to GUC_NO_SHOW_ALL, GUC_NOT_IN_SAMPLE,
 * or GUC_DISALLOW_IN_FILE are not displayed, unless the user specifically
 * requests that variable by name
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/help_config.rs
 *
 * Ported from help_config.c.
 *
 * Port notes.
 *
 * The C's forward declarations of printMixedStruct() and displayStruct()
 * have no counterpart.  _() is written gettext(), its expansion.  The
 * enum fields context and group index the name tables as unsigned values,
 * converted to size_t.  The union of the type-specific fields is bindgen's
 * __bindgen_anon_1.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(GucInfoMain());

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GucInfoMain() {
    let guc_vars: *mut *mut config_generic;
    let mut numOpts: c_int = 0;

    /* Initialize the GUC hash table */
    build_guc_variables();

    guc_vars = get_guc_variables(&raw mut numOpts);

    let mut i: c_int = 0;
    while i < numOpts {
        let var: *const config_generic = *guc_vars.offset(i as isize);

        if displayStruct(var) {
            printMixedStruct(var);
        }
        i += 1;
    }

    exit(0);
}

/*
 * This function will return true if the struct passed to it
 * should be displayed to the user.
 */
unsafe fn displayStruct(structToDisplay: *const config_generic) -> bool {
    return !(((*structToDisplay).flags
        & (GUC_NO_SHOW_ALL | GUC_NOT_IN_SAMPLE | GUC_DISALLOW_IN_FILE))
        != 0);
}

/*
 * This function prints out the generic struct passed to it. It will print out
 * a different format, depending on what the user wants to see.
 */
unsafe fn printMixedStruct(structToPrint: *const config_generic) {
    printf!(
        "%s\t%s\t%s\t",
        (*structToPrint).name,
        *(&raw const GucContext_Names)
            .cast::<*const core::ffi::c_char>()
            .add((*structToPrint).context as usize),
        gettext(
            *(&raw const config_group_names)
                .cast::<*const core::ffi::c_char>()
                .add((*structToPrint).group as usize)
        )
    );

    match (*structToPrint).vartype {
        PGC_BOOL => {
            printf!(
                "BOOLEAN\t%s\t\t\t",
                if (*structToPrint).__bindgen_anon_1._bool.reset_val as c_int == 0 {
                    c"FALSE".as_ptr()
                } else {
                    c"TRUE".as_ptr()
                }
            );
        }

        PGC_INT => {
            printf!(
                "INTEGER\t%d\t%d\t%d\t",
                (*structToPrint).__bindgen_anon_1._int.reset_val,
                (*structToPrint).__bindgen_anon_1._int.min,
                (*structToPrint).__bindgen_anon_1._int.max
            );
        }

        PGC_REAL => {
            printf!(
                "REAL\t%g\t%g\t%g\t",
                (*structToPrint).__bindgen_anon_1._real.reset_val,
                (*structToPrint).__bindgen_anon_1._real.min,
                (*structToPrint).__bindgen_anon_1._real.max
            );
        }

        PGC_STRING => {
            printf!(
                "STRING\t%s\t\t\t",
                if !(*structToPrint).__bindgen_anon_1._string.boot_val.is_null() {
                    (*structToPrint).__bindgen_anon_1._string.boot_val
                } else {
                    c"".as_ptr()
                }
            );
        }

        PGC_ENUM => {
            printf!(
                "ENUM\t%s\t\t\t",
                config_enum_lookup_by_value(
                    structToPrint,
                    (*structToPrint).__bindgen_anon_1._enum.boot_val
                )
            );
        }

        _ => {
            write_stderr(c"internal error: unrecognized run-time parameter type\n".as_ptr());
        }
    }

    printf!(
        "%s\t%s\n",
        if (*structToPrint).short_desc.is_null() {
            c"".as_ptr()
        } else {
            gettext((*structToPrint).short_desc) as *const core::ffi::c_char
        },
        if (*structToPrint).long_desc.is_null() {
            c"".as_ptr()
        } else {
            gettext((*structToPrint).long_desc) as *const core::ffi::c_char
        }
    );
}
