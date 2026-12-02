/*
 * pg_db_role_setting.rs
 *		Routines to support manipulation of the pg_db_role_setting relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/backend/catalog/pg_db_role_setting.rs
 *
 * Ported from pg_db_role_setting.c.
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(AlterSetting(_, _, _));
pg_check_decl!(DropSetting(_, _));
pg_check_decl!(ApplySetting(_, _, _, _, _));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterSetting(databaseid: Oid, roleid: Oid, setstmt: *mut VariableSetStmt) {
    let valuestr: *mut c_char;
    let tuple: HeapTuple;
    let rel: Relation;
    let mut scankey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;

    valuestr = ExtractSetVariableArgs(setstmt);

    /* Get the old tuple, if any. */

    rel = table_open(DbRoleSettingRelationId as Oid, RowExclusiveLock);
    ScanKeyInit(
        scankey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_db_role_setting_setdatabase as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(databaseid),
    );
    ScanKeyInit(
        scankey.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_db_role_setting_setrole as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(roleid),
    );
    scan = systable_beginscan(
        rel,
        DbRoleSettingDatidRolidIndexId as Oid,
        true,
        null_mut(),
        2,
        scankey.as_mut_ptr().cast::<ScanKeyData>(),
    );
    tuple = systable_getnext(scan);

    /*
     * There are three cases:
     *
     * - in RESET ALL, request GUC to reset the settings array and update the
     * catalog if there's anything left, delete it otherwise
     *
     * - in other commands, if there's a tuple in pg_db_role_setting, update
     * it; if it ends up empty, delete it
     *
     * - otherwise, insert a new pg_db_role_setting tuple, but only if the
     * command is not RESET
     */
    if (*setstmt).kind == VAR_RESET_ALL {
        if HeapTupleIsValid(tuple) {
            let mut new: *mut ArrayType = null_mut();
            let datum: Datum;
            let mut isnull: bool = false;

            datum = heap_getattr(
                tuple,
                Anum_pg_db_role_setting_setconfig,
                RelationGetDescr(rel),
                &raw mut isnull,
            );

            if !isnull {
                new = GUCArrayReset(DatumGetArrayTypeP(datum));
            }

            if !new.is_null() {
                let mut repl_val: [Datum; Natts_pg_db_role_setting as usize] =
                    [0; Natts_pg_db_role_setting as usize];
                let mut repl_null: [bool; Natts_pg_db_role_setting as usize] =
                    [false; Natts_pg_db_role_setting as usize];
                let mut repl_repl: [bool; Natts_pg_db_role_setting as usize] =
                    [false; Natts_pg_db_role_setting as usize];
                let newtuple: HeapTuple;

                memset(
                    repl_repl.as_mut_ptr() as *mut c_void,
                    false as c_int,
                    size_of_val(&repl_repl),
                );

                repl_val[(Anum_pg_db_role_setting_setconfig - 1) as usize] = PointerGetDatum(new);
                repl_repl[(Anum_pg_db_role_setting_setconfig - 1) as usize] = true;
                repl_null[(Anum_pg_db_role_setting_setconfig - 1) as usize] = false;

                newtuple = heap_modify_tuple(
                    tuple,
                    RelationGetDescr(rel),
                    repl_val.as_ptr(),
                    repl_null.as_ptr(),
                    repl_repl.as_ptr(),
                );
                CatalogTupleUpdate(rel, &raw const (*tuple).t_self, newtuple);
            } else {
                CatalogTupleDelete(rel, &raw const (*tuple).t_self);
            }
        }
    } else if HeapTupleIsValid(tuple) {
        let mut repl_val: [Datum; Natts_pg_db_role_setting as usize] =
            [0; Natts_pg_db_role_setting as usize];
        let mut repl_null: [bool; Natts_pg_db_role_setting as usize] =
            [false; Natts_pg_db_role_setting as usize];
        let mut repl_repl: [bool; Natts_pg_db_role_setting as usize] =
            [false; Natts_pg_db_role_setting as usize];
        let newtuple: HeapTuple;
        let datum: Datum;
        let mut isnull: bool = false;
        let mut a: *mut ArrayType;

        memset(
            repl_repl.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&repl_repl),
        );
        repl_repl[(Anum_pg_db_role_setting_setconfig - 1) as usize] = true;
        repl_null[(Anum_pg_db_role_setting_setconfig - 1) as usize] = false;

        /* Extract old value of setconfig */
        datum = heap_getattr(
            tuple,
            Anum_pg_db_role_setting_setconfig,
            RelationGetDescr(rel),
            &raw mut isnull,
        );
        a = if isnull {
            null_mut()
        } else {
            DatumGetArrayTypeP(datum)
        };

        /* Update (valuestr is NULL in RESET cases) */
        if !valuestr.is_null() {
            a = GUCArrayAdd(a, (*setstmt).name, valuestr);
        } else {
            a = GUCArrayDelete(a, (*setstmt).name);
        }

        if !a.is_null() {
            repl_val[(Anum_pg_db_role_setting_setconfig - 1) as usize] = PointerGetDatum(a);

            newtuple = heap_modify_tuple(
                tuple,
                RelationGetDescr(rel),
                repl_val.as_ptr(),
                repl_null.as_ptr(),
                repl_repl.as_ptr(),
            );
            CatalogTupleUpdate(rel, &raw const (*tuple).t_self, newtuple);
        } else {
            CatalogTupleDelete(rel, &raw const (*tuple).t_self);
        }
    } else if !valuestr.is_null() {
        /* non-null valuestr means it's not RESET, so insert a new tuple */
        let newtuple: HeapTuple;
        let mut values: [Datum; Natts_pg_db_role_setting as usize] =
            [0; Natts_pg_db_role_setting as usize];
        let mut nulls: [bool; Natts_pg_db_role_setting as usize] =
            [false; Natts_pg_db_role_setting as usize];
        let a: *mut ArrayType;

        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );

        a = GUCArrayAdd(null_mut(), (*setstmt).name, valuestr);

        values[(Anum_pg_db_role_setting_setdatabase - 1) as usize] = ObjectIdGetDatum(databaseid);
        values[(Anum_pg_db_role_setting_setrole - 1) as usize] = ObjectIdGetDatum(roleid);
        values[(Anum_pg_db_role_setting_setconfig - 1) as usize] = PointerGetDatum(a);
        newtuple = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

        CatalogTupleInsert(rel, newtuple);
    } else {
        /*
         * RESET doesn't need to change any state if there's no pre-existing
         * pg_db_role_setting entry, but for consistency we should still check
         * that the option is valid and we're allowed to set it.
         */
        let _ = GUCArrayDelete(null_mut(), (*setstmt).name);
    }

    InvokeObjectPostAlterHookArg(DbRoleSettingRelationId as Oid, databaseid, 0, roleid, false);

    systable_endscan(scan);

    /* Close pg_db_role_setting, but keep lock till commit */
    table_close(rel, NoLock);
}

/*
 * Drop some settings from the catalog.  These can be for a particular
 * database, or for a particular role.  (It is of course possible to do both
 * too, but it doesn't make sense for current uses.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropSetting(databaseid: Oid, roleid: Oid) {
    let relsetting: Relation;
    let scan: TableScanDesc;
    let mut keys = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut tup: HeapTuple;
    let mut numkeys: c_int = 0;

    relsetting = table_open(DbRoleSettingRelationId as Oid, RowExclusiveLock);

    if OidIsValid(databaseid) {
        ScanKeyInit(
            keys.as_mut_ptr()
                .cast::<ScanKeyData>()
                .offset(numkeys as isize),
            Anum_pg_db_role_setting_setdatabase as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(databaseid),
        );
        numkeys += 1;
    }
    if OidIsValid(roleid) {
        ScanKeyInit(
            keys.as_mut_ptr()
                .cast::<ScanKeyData>()
                .offset(numkeys as isize),
            Anum_pg_db_role_setting_setrole as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(roleid),
        );
        numkeys += 1;
    }

    scan = table_beginscan_catalog(relsetting, numkeys, keys.as_mut_ptr().cast::<ScanKeyData>());
    loop {
        tup = heap_getnext(scan, ForwardScanDirection);
        if !HeapTupleIsValid(tup) {
            break;
        }
        CatalogTupleDelete(relsetting, &raw const (*tup).t_self);
    }
    table_endscan(scan);

    table_close(relsetting, RowExclusiveLock);
}

/*
 * Scan pg_db_role_setting looking for applicable settings, and load them on
 * the current process.
 *
 * relsetting is pg_db_role_setting, already opened and locked.
 *
 * Note: we only consider setting for the exact databaseid/roleid combination.
 * This probably needs to be called more than once, with InvalidOid passed as
 * databaseid/roleid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplySetting(
    snapshot: Snapshot,
    databaseid: Oid,
    roleid: Oid,
    relsetting: Relation,
    source: GucSource,
) {
    let scan: SysScanDesc;
    let mut keys = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut tup: HeapTuple;

    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_db_role_setting_setdatabase as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(databaseid),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_db_role_setting_setrole as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(roleid),
    );

    scan = systable_beginscan(
        relsetting,
        DbRoleSettingDatidRolidIndexId as Oid,
        true,
        snapshot,
        2,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let mut isnull: bool = false;
        let datum: Datum;

        datum = heap_getattr(
            tup,
            Anum_pg_db_role_setting_setconfig,
            RelationGetDescr(relsetting),
            &raw mut isnull,
        );

        if !isnull {
            let a: *mut ArrayType = DatumGetArrayTypeP(datum);

            /*
             * We process all the options at SUSET level.  We assume that the
             * right to insert an option into pg_db_role_setting was checked
             * when it was inserted.
             */
            ProcessGUCArray(a, PGC_SUSET, source, GUC_ACTION_SET);
        }
    }

    systable_endscan(scan);
}
