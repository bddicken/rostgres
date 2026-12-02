/*-------------------------------------------------------------------------
 *
 * collationcmds.rs
 *	  collation-related commands support code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/collationcmds.rs
 *
 * Ported from collationcmds.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The C includes <unicode/uloc.h> under #ifdef USE_ICU; the ICU functions
 * come from pg_sys (ICU_FUNCTIONS in src/pg_sys/build.rs).
 *
 * #ifdef WIN32 is #[cfg(windows)].  READ_LOCALE_A_OUTPUT, which the C
 * defines when WIN32 is not defined, is #[cfg(not(windows))], and
 * ENUM_SYSTEM_LOCALE, which it defines under WIN32, is #[cfg(windows)].
 * pg_sys has no declarations of the Windows API (WideCharToMultiByte(),
 * EnumSystemLocalesEx() and the rest) yet, so a Windows build fails to
 * compile in the #[cfg(windows)] code below until they are added.
 */

use core::ffi::{c_char, c_int, c_void};
#[cfg(not(windows))]
use core::mem::size_of;
use core::mem::size_of_val;
use core::ptr::null_mut;

#[cfg(not(windows))]
use pg_sys::libc::strlen;
use pg_sys::libc::{memset, strcmp};
#[cfg(windows)]
use pg_sys::libc::{strchr, strcpy};
use pg_sys::*;

pg_check_decl!(DefineCollation(_, _, _, _));
pg_check_decl!(IsThereCollationInNamespace(_, _));
pg_check_decl!(AlterCollation(_));
pg_check_decl!(pg_collation_actual_version(_));
pg_check_decl!(pg_import_system_collations(_));

#[cfg(not(windows))]
#[repr(C)]
struct CollAliasData {
    localename: *mut c_char, /* name of locale, as per "locale -a" */
    alias: *mut c_char,      /* shortened alias for same */
    enc: c_int,              /* encoding */
}

/* Layout of the C struct (sizeof and offsetof, LP64) */
#[cfg(not(windows))]
const _: () = {
    assert!(size_of::<CollAliasData>() == 24);
    assert!(core::mem::offset_of!(CollAliasData, localename) == 0);
    assert!(core::mem::offset_of!(CollAliasData, alias) == 8);
    assert!(core::mem::offset_of!(CollAliasData, enc) == 16);
};

/*
 * CREATE COLLATION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineCollation(
    pstate: *mut ParseState,
    names: *mut List,
    parameters: *mut List,
    if_not_exists: bool,
) -> ObjectAddress {
    pg_func!(DefineCollation);

    let mut collName: *mut c_char = null_mut();
    let collNamespace: Oid;
    let aclresult: AclResult;
    let mut pl: *mut ListCell;
    let mut fromEl: *mut DefElem = null_mut();
    let mut localeEl: *mut DefElem = null_mut();
    let mut lccollateEl: *mut DefElem = null_mut();
    let mut lcctypeEl: *mut DefElem = null_mut();
    let mut providerEl: *mut DefElem = null_mut();
    let mut deterministicEl: *mut DefElem = null_mut();
    let mut rulesEl: *mut DefElem = null_mut();
    let mut versionEl: *mut DefElem = null_mut();
    let mut collcollate: *mut c_char;
    let mut collctype: *mut c_char;
    let mut colllocale: *const c_char;
    let mut collicurules: *mut c_char;
    let collisdeterministic: bool;
    let collencoding: c_int;
    let collprovider: c_char;
    let mut collversion: *mut c_char = null_mut();
    let newoid: Oid;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    collNamespace = QualifiedNameGetCreationNamespace(names, &raw mut collName);

    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        collNamespace,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(collNamespace));
    }

    foreach!(pl, parameters, {
        let defel: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, pl);
        let defelp: *mut *mut DefElem;

        if strcmp((*defel).defname, c"from".as_ptr()) == 0 {
            defelp = &raw mut fromEl;
        } else if strcmp((*defel).defname, c"locale".as_ptr()) == 0 {
            defelp = &raw mut localeEl;
        } else if strcmp((*defel).defname, c"lc_collate".as_ptr()) == 0 {
            defelp = &raw mut lccollateEl;
        } else if strcmp((*defel).defname, c"lc_ctype".as_ptr()) == 0 {
            defelp = &raw mut lcctypeEl;
        } else if strcmp((*defel).defname, c"provider".as_ptr()) == 0 {
            defelp = &raw mut providerEl;
        } else if strcmp((*defel).defname, c"deterministic".as_ptr()) == 0 {
            defelp = &raw mut deterministicEl;
        } else if strcmp((*defel).defname, c"rules".as_ptr()) == 0 {
            defelp = &raw mut rulesEl;
        } else if strcmp((*defel).defname, c"version".as_ptr()) == 0 {
            defelp = &raw mut versionEl;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "collation attribute \"%s\" not recognized",
                    (*defel).defname
                ),
                parser_errposition(pstate, (*defel).location)
            );
            /* break;  unreachable */
        }
        if !(*defelp).is_null() {
            errorConflictingDefElem(defel, pstate);
        }
        *defelp = defel;
    });

    if !localeEl.is_null() && (!lccollateEl.is_null() || !lcctypeEl.is_null()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("conflicting or redundant options"),
            errdetail!("LOCALE cannot be specified together with LC_COLLATE or LC_CTYPE.")
        );
    }

    if !fromEl.is_null() && list_length(parameters) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("conflicting or redundant options"),
            errdetail!("FROM cannot be specified together with any other options.")
        );
    }

    if !fromEl.is_null() {
        let collid: Oid;
        let tp: HeapTuple;
        let mut datum: Datum;
        let mut isnull: bool = false;

        collid = get_collation_oid(defGetQualifiedName(fromEl), false);
        tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
        if !HeapTupleIsValid(tp) {
            elog!(ERROR, "cache lookup failed for collation %u", collid);
        }

        collprovider = (*(GETSTRUCT(tp) as Form_pg_collation)).collprovider;
        collisdeterministic = (*(GETSTRUCT(tp) as Form_pg_collation)).collisdeterministic;
        collencoding = (*(GETSTRUCT(tp) as Form_pg_collation)).collencoding;

        datum = SysCacheGetAttr(
            COLLOID,
            tp,
            Anum_pg_collation_collcollate as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            collcollate = TextDatumGetCString(datum);
        } else {
            collcollate = null_mut();
        }

        datum = SysCacheGetAttr(
            COLLOID,
            tp,
            Anum_pg_collation_collctype as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            collctype = TextDatumGetCString(datum);
        } else {
            collctype = null_mut();
        }

        datum = SysCacheGetAttr(
            COLLOID,
            tp,
            Anum_pg_collation_colllocale as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            colllocale = TextDatumGetCString(datum);
        } else {
            colllocale = null_mut();
        }

        /*
         * When the ICU locale comes from an existing collation, do not
         * canonicalize to a language tag.
         */

        datum = SysCacheGetAttr(
            COLLOID,
            tp,
            Anum_pg_collation_collicurules as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            collicurules = TextDatumGetCString(datum);
        } else {
            collicurules = null_mut();
        }

        ReleaseSysCache(tp);

        /*
         * Copying the "default" collation is not allowed because most code
         * checks for DEFAULT_COLLATION_OID instead of COLLPROVIDER_DEFAULT,
         * and so having a second collation with COLLPROVIDER_DEFAULT would
         * not work and potentially confuse or crash some code.  This could be
         * fixed with some legwork.
         */
        if collprovider == COLLPROVIDER_DEFAULT as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("collation \"default\" cannot be copied")
            );
        }
    } else {
        let mut collproviderstr: *mut c_char = null_mut();

        collcollate = null_mut();
        collctype = null_mut();
        colllocale = null_mut();
        collicurules = null_mut();

        if !providerEl.is_null() {
            collproviderstr = defGetString(providerEl);
        }

        if !deterministicEl.is_null() {
            collisdeterministic = defGetBoolean(deterministicEl);
        } else {
            collisdeterministic = true;
        }

        if !rulesEl.is_null() {
            collicurules = defGetString(rulesEl);
        }

        if !versionEl.is_null() {
            collversion = defGetString(versionEl);
        }

        if !collproviderstr.is_null() {
            if pg_strcasecmp(collproviderstr, c"builtin".as_ptr()) == 0 {
                collprovider = COLLPROVIDER_BUILTIN as c_char;
            } else if pg_strcasecmp(collproviderstr, c"icu".as_ptr()) == 0 {
                collprovider = COLLPROVIDER_ICU as c_char;
            } else if pg_strcasecmp(collproviderstr, c"libc".as_ptr()) == 0 {
                collprovider = COLLPROVIDER_LIBC as c_char;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("unrecognized collation provider: %s", collproviderstr)
                );
            }
        } else {
            collprovider = COLLPROVIDER_LIBC as c_char;
        }

        if !localeEl.is_null() {
            if collprovider == COLLPROVIDER_LIBC as c_char {
                collcollate = defGetString(localeEl);
                collctype = defGetString(localeEl);
            } else {
                colllocale = defGetString(localeEl);
            }
        }

        if !lccollateEl.is_null() {
            collcollate = defGetString(lccollateEl);
        }

        if !lcctypeEl.is_null() {
            collctype = defGetString(lcctypeEl);
        }

        if collprovider == COLLPROVIDER_BUILTIN as c_char {
            if colllocale.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("parameter \"%s\" must be specified", c"locale".as_ptr())
                );
            }

            colllocale = builtin_validate_locale(GetDatabaseEncoding(), colllocale);
        } else if collprovider == COLLPROVIDER_LIBC as c_char {
            if collcollate.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("parameter \"%s\" must be specified", c"lc_collate".as_ptr())
                );
            }

            if collctype.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("parameter \"%s\" must be specified", c"lc_ctype".as_ptr())
                );
            }
        } else if collprovider == COLLPROVIDER_ICU as c_char {
            if colllocale.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("parameter \"%s\" must be specified", c"locale".as_ptr())
                );
            }

            /*
             * During binary upgrade, preserve the locale string. Otherwise,
             * canonicalize to a language tag.
             */
            if !IsBinaryUpgrade {
                let langtag: *mut c_char = icu_language_tag(colllocale, icu_validation_level);

                if !langtag.is_null() && strcmp(colllocale, langtag) != 0 {
                    ereport!(
                        NOTICE,
                        errmsg!(
                            "using standard form \"%s\" for ICU locale \"%s\"",
                            langtag,
                            colllocale
                        )
                    );

                    colllocale = langtag;
                }
            }

            icu_validate_locale(colllocale);
        }

        /*
         * Nondeterministic collations are currently only supported with ICU
         * because that's the only case where it can actually make a
         * difference. So we can save writing the code for the other
         * providers.
         */
        if !collisdeterministic && collprovider != COLLPROVIDER_ICU as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("nondeterministic collations not supported with this provider")
            );
        }

        if !collicurules.is_null() && collprovider != COLLPROVIDER_ICU as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("ICU rules cannot be specified unless locale provider is ICU")
            );
        }

        if collprovider == COLLPROVIDER_BUILTIN as c_char {
            collencoding = builtin_locale_encoding(colllocale);
        } else if collprovider == COLLPROVIDER_ICU as c_char {
            /*
             * We could create ICU collations with collencoding == database
             * encoding, but it seems better to use -1 so that it matches the
             * way initdb would create ICU collations.  However, only allow
             * one to be created when the current database's encoding is
             * supported.  Otherwise the collation is useless, plus we get
             * surprising behaviors like not being able to drop the collation.
             *
             * Skip this test when !USE_ICU, because the error we want to
             * throw for that isn't thrown till later.
             */
            #[cfg(USE_ICU)]
            if !is_encoding_supported_by_icu(GetDatabaseEncoding()) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("current database's encoding is not supported with this provider")
                );
            }
            collencoding = -1;
        } else {
            collencoding = GetDatabaseEncoding();
            check_encoding_locale_matches(collencoding, collcollate, collctype);
        }
    }

    if collversion.is_null() {
        let locale: *const c_char;

        if collprovider == COLLPROVIDER_LIBC as c_char {
            locale = collcollate;
        } else {
            locale = colllocale;
        }

        collversion = get_collation_actual_version(collprovider, locale);
    }

    newoid = CollationCreate(
        collName,
        collNamespace,
        GetUserId(),
        collprovider,
        collisdeterministic,
        collencoding,
        collcollate,
        collctype,
        colllocale,
        collicurules,
        collversion,
        if_not_exists,
        false, /* not quiet */
    );

    if !OidIsValid(newoid) {
        return InvalidObjectAddress;
    }

    /* Check that the locales can be loaded. */
    CommandCounterIncrement();
    let _ = pg_newlocale_from_collation(newoid);

    ObjectAddressSet(&raw mut address, CollationRelationId as Oid, newoid);

    address
}

/*
 * Subroutine for ALTER COLLATION SET SCHEMA and RENAME
 *
 * Is there a collation with the same name of the given collation already in
 * the given namespace?  If so, raise an appropriate error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsThereCollationInNamespace(collname: *const c_char, nspOid: Oid) {
    pg_func!(IsThereCollationInNamespace);

    /* make sure the name doesn't already exist in new schema */
    if SearchSysCacheExists3(
        COLLNAMEENCNSP,
        CStringGetDatum(collname),
        Int32GetDatum(GetDatabaseEncoding()),
        ObjectIdGetDatum(nspOid),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "collation \"%s\" for encoding \"%s\" already exists in schema \"%s\"",
                collname,
                GetDatabaseEncodingName(),
                get_namespace_name(nspOid)
            )
        );
    }

    /* mustn't match an any-encoding entry, either */
    if SearchSysCacheExists3(
        COLLNAMEENCNSP,
        CStringGetDatum(collname),
        Int32GetDatum(-1),
        ObjectIdGetDatum(nspOid),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "collation \"%s\" already exists in schema \"%s\"",
                collname,
                get_namespace_name(nspOid)
            )
        );
    }
}

/*
 * ALTER COLLATION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterCollation(stmt: *mut AlterCollationStmt) -> ObjectAddress {
    pg_func!(AlterCollation);

    let rel: Relation;
    let collOid: Oid;
    let mut tup: HeapTuple;
    let collForm: Form_pg_collation;
    let mut datum: Datum;
    let mut isnull: bool = false;
    let oldversion: *mut c_char;
    let newversion: *mut c_char;
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    rel = table_open(CollationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    collOid = get_collation_oid((*stmt).collname, false);

    if collOid == DEFAULT_COLLATION_OID as Oid {
        ereport!(
            ERROR,
            errmsg!("cannot refresh version of default collation"),
            /* translator: %s is an SQL command */
            errhint!(
                "Use %s instead.",
                c"ALTER DATABASE ... REFRESH COLLATION VERSION".as_ptr()
            )
        );
    }

    if !object_ownercheck(CollationRelationId as Oid, collOid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_COLLATION,
            NameListToString((*stmt).collname),
        );
    }

    tup = SearchSysCacheCopy1(COLLOID, ObjectIdGetDatum(collOid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for collation %u", collOid);
    }

    collForm = GETSTRUCT(tup) as Form_pg_collation;
    datum = SysCacheGetAttr(
        COLLOID,
        tup,
        Anum_pg_collation_collversion as AttrNumber,
        &raw mut isnull,
    );
    oldversion = if isnull {
        null_mut()
    } else {
        TextDatumGetCString(datum)
    };

    if (*collForm).collprovider == COLLPROVIDER_LIBC as c_char {
        datum = SysCacheGetAttrNotNull(COLLOID, tup, Anum_pg_collation_collcollate as AttrNumber);
    } else {
        datum = SysCacheGetAttrNotNull(COLLOID, tup, Anum_pg_collation_colllocale as AttrNumber);
    }

    newversion = get_collation_actual_version((*collForm).collprovider, TextDatumGetCString(datum));

    /* cannot change from NULL to non-NULL or vice versa */
    if (oldversion.is_null() && !newversion.is_null())
        || (!oldversion.is_null() && newversion.is_null())
    {
        elog!(ERROR, "invalid collation version change");
    } else if !oldversion.is_null() && !newversion.is_null() && strcmp(newversion, oldversion) != 0
    {
        let mut nulls: [bool; Natts_pg_collation as usize] = [false; Natts_pg_collation as usize];
        let mut replaces: [bool; Natts_pg_collation as usize] =
            [false; Natts_pg_collation as usize];
        let mut values: [Datum; Natts_pg_collation as usize] = [0; Natts_pg_collation as usize];

        ereport!(
            NOTICE,
            errmsg!("changing version from %s to %s", oldversion, newversion)
        );

        memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );
        memset(
            replaces.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&replaces),
        );

        values[(Anum_pg_collation_collversion - 1) as usize] = CStringGetTextDatum(newversion);
        replaces[(Anum_pg_collation_collversion - 1) as usize] = true;

        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
    } else {
        ereport!(NOTICE, errmsg!("version has not changed"));
    }

    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    InvokeObjectPostAlterHook(CollationRelationId as Oid, collOid, 0);

    ObjectAddressSet(&raw mut address, CollationRelationId as Oid, collOid);

    heap_freetuple(tup);
    table_close(rel, NoLock as LOCKMODE);

    address
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_collation_actual_version(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_collation_actual_version);

    let collid: Oid = PG_GETARG_OID(fcinfo, 0);
    let provider: c_char;
    let locale: *mut c_char;
    let version: *mut c_char;
    let datum: Datum;

    if collid == DEFAULT_COLLATION_OID as Oid {
        /* retrieve from pg_database */

        let dbtup: HeapTuple = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));

        if !HeapTupleIsValid(dbtup) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("database with OID %u does not exist", MyDatabaseId)
            );
        }

        provider = (*(GETSTRUCT(dbtup) as Form_pg_database)).datlocprovider;

        if provider == COLLPROVIDER_LIBC as c_char {
            datum = SysCacheGetAttrNotNull(
                DATABASEOID,
                dbtup,
                Anum_pg_database_datcollate as AttrNumber,
            );
            locale = TextDatumGetCString(datum);
        } else {
            datum = SysCacheGetAttrNotNull(
                DATABASEOID,
                dbtup,
                Anum_pg_database_datlocale as AttrNumber,
            );
            locale = TextDatumGetCString(datum);
        }

        ReleaseSysCache(dbtup);
    } else {
        /* retrieve from pg_collation */

        let colltp: HeapTuple = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));

        if !HeapTupleIsValid(colltp) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("collation with OID %u does not exist", collid)
            );
        }

        provider = (*(GETSTRUCT(colltp) as Form_pg_collation)).collprovider;
        Assert!(provider != COLLPROVIDER_DEFAULT as c_char);

        if provider == COLLPROVIDER_LIBC as c_char {
            datum = SysCacheGetAttrNotNull(
                COLLOID,
                colltp,
                Anum_pg_collation_collcollate as AttrNumber,
            );
            locale = TextDatumGetCString(datum);
        } else {
            datum =
                SysCacheGetAttrNotNull(COLLOID, colltp, Anum_pg_collation_colllocale as AttrNumber);
            locale = TextDatumGetCString(datum);
        }

        ReleaseSysCache(colltp);
    }

    version = get_collation_actual_version(provider, locale);
    if !version.is_null() {
        /* PG_RETURN_TEXT_P() */
        PointerGetDatum(cstring_to_text(version))
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/* will we use "locale -a" in pg_import_system_collations? */
/* #if !defined(WIN32): #define READ_LOCALE_A_OUTPUT, written #[cfg(not(windows))] */

/* will we use EnumSystemLocalesEx in pg_import_system_collations? */
/* #ifdef WIN32: #define ENUM_SYSTEM_LOCALE, written #[cfg(windows)] */

/* #ifdef READ_LOCALE_A_OUTPUT */
/*
 * "Normalize" a libc locale name, stripping off encoding tags such as
 * ".utf8" (e.g., "en_US.utf8" -> "en_US", but "br_FR.iso885915@euro"
 * -> "br_FR@euro").  Return true if a new, different name was
 * generated.
 */
#[cfg(not(windows))]
unsafe fn normalize_libc_locale_name(new: *mut c_char, old: *const c_char) -> bool {
    let mut n: *mut c_char = new;
    let mut o: *const c_char = old;
    let mut changed: bool = false;

    while *o != 0 {
        if *o == b'.' as c_char {
            /* skip over encoding tag such as ".utf8" or ".UTF-8" */
            o = o.add(1);
            while (*o >= b'A' as c_char && *o <= b'Z' as c_char)
                || (*o >= b'a' as c_char && *o <= b'z' as c_char)
                || (*o >= b'0' as c_char && *o <= b'9' as c_char)
                || (*o == b'-' as c_char)
            {
                o = o.add(1);
            }
            changed = true;
        } else {
            /* *n++ = *o++; */
            *n = *o;
            n = n.add(1);
            o = o.add(1);
        }
    }
    *n = b'\0' as c_char;

    changed
}

/*
 * qsort comparator for CollAliasData items
 */
#[cfg(not(windows))]
unsafe extern "C" fn cmpaliases(a: *const c_void, b: *const c_void) -> c_int {
    let ca: *const CollAliasData = a as *const CollAliasData;
    let cb: *const CollAliasData = b as *const CollAliasData;

    /* comparing localename is enough because other fields are derived */
    strcmp((*ca).localename, (*cb).localename)
}
/* #endif: READ_LOCALE_A_OUTPUT */

/* #ifdef USE_ICU */
/*
 * Get a comment (specifically, the display name) for an ICU locale.
 * The result is a palloc'd string, or NULL if we can't get a comment
 * or find that it's not all ASCII.  (We can *not* accept non-ASCII
 * comments, because the contents of template0 must be encoding-agnostic.)
 */
#[cfg(USE_ICU)]
unsafe fn get_icu_locale_comment(localename: *const c_char) -> *mut c_char {
    let mut status: UErrorCode;
    let mut displayname: [UChar; 128] = [0; 128];
    let len_uchar: int32;
    let mut i: int32;
    let result: *mut c_char;

    status = U_ZERO_ERROR;
    len_uchar = uloc_getDisplayName(
        localename,
        c"en".as_ptr(),
        displayname.as_mut_ptr(),
        displayname.len() as int32, /* lengthof(displayname) */
        &raw mut status,
    );
    if U_FAILURE(status) {
        return null_mut(); /* no good reason to raise an error */
    }

    /* Check for non-ASCII comment (can't use pg_is_ascii for this) */
    i = 0;
    while i < len_uchar {
        if *displayname.as_ptr().offset(i as isize) as c_int > 127 {
            return null_mut();
        }
        i += 1;
    }

    /* OK, transcribe */
    result = palloc(len_uchar.wrapping_add(1) as usize) as *mut c_char;
    i = 0;
    while i < len_uchar {
        *result.offset(i as isize) = *displayname.as_ptr().offset(i as isize) as c_char;
        i += 1;
    }
    *result.offset(len_uchar as isize) = b'\0' as c_char;

    result
}
/* #endif: USE_ICU */

/*
 * Create a new collation using the input locale 'locale'. (subroutine for
 * pg_import_system_collations())
 *
 * 'nspid' is the namespace id where the collation will be created.
 *
 * 'nvalidp' is incremented if the locale has a valid encoding.
 *
 * 'ncreatedp' is incremented if the collation is actually created.  If the
 * collation already exists it will quietly do nothing.
 *
 * The returned value is the encoding of the locale, -1 if the locale is not
 * valid for creating a collation.
 *
 */
/* pg_attribute_unused() */
#[allow(dead_code)]
unsafe fn create_collation_from_locale(
    locale: *const c_char,
    nspid: c_int,
    nvalidp: *mut c_int,
    ncreatedp: *mut c_int,
) -> c_int {
    pg_func!(create_collation_from_locale);

    let enc: c_int;
    let collid: Oid;

    /*
     * Some systems have locale names that don't consist entirely of ASCII
     * letters (such as "bokm&aring;l" or "fran&ccedil;ais"). This is pretty
     * silly, since we need the locale itself to interpret the non-ASCII
     * characters. We can't do much with those, so we filter them out.
     */
    if !pg_is_ascii(locale) {
        elog!(
            DEBUG1,
            "skipping locale with non-ASCII name: \"%s\"",
            locale
        );
        return -1;
    }

    enc = pg_get_encoding_from_locale(locale, false);
    if enc < 0 {
        elog!(
            DEBUG1,
            "skipping locale with unrecognized encoding: \"%s\"",
            locale
        );
        return -1;
    }
    if !PG_VALID_BE_ENCODING(enc) {
        elog!(
            DEBUG1,
            "skipping locale with client-only encoding: \"%s\"",
            locale
        );
        return -1;
    }
    if enc == PG_SQL_ASCII as c_int {
        return -1; /* C/POSIX are already in the catalog */
    }

    /* count valid locales found in operating system */
    *nvalidp = (*nvalidp).wrapping_add(1);

    /*
     * Create a collation named the same as the locale, but quietly doing
     * nothing if it already exists.  This is the behavior we need even at
     * initdb time, because some versions of "locale -a" can report the same
     * locale name more than once.  And it's convenient for later import runs,
     * too, since you just about always want to add on new locales without a
     * lot of chatter about existing ones.
     */
    collid = CollationCreate(
        locale,
        nspid as Oid,
        GetUserId(),
        COLLPROVIDER_LIBC as c_char,
        true,
        enc,
        locale,
        locale,
        null_mut(),
        null_mut(),
        get_collation_actual_version(COLLPROVIDER_LIBC as c_char, locale),
        true,
        true,
    );
    if OidIsValid(collid) {
        *ncreatedp = (*ncreatedp).wrapping_add(1);

        /* Must do CCI between inserts to handle duplicates correctly */
        CommandCounterIncrement();
    }

    enc
}

/* #ifdef ENUM_SYSTEM_LOCALE */
/* parameter to be passed to the callback function win32_read_locale() */
#[cfg(windows)]
#[repr(C)]
struct CollParam {
    nspid: Oid,
    ncreatedp: *mut c_int,
    nvalidp: *mut c_int,
}

/* Layout of the C struct (sizeof and offsetof, 64-bit Windows) */
#[cfg(windows)]
const _: () = {
    assert!(core::mem::size_of::<CollParam>() == 24);
    assert!(core::mem::offset_of!(CollParam, nspid) == 0);
    assert!(core::mem::offset_of!(CollParam, ncreatedp) == 8);
    assert!(core::mem::offset_of!(CollParam, nvalidp) == 16);
};

/*
 * Callback function for EnumSystemLocalesEx() in
 * pg_import_system_collations().  Creates a collation for every valid locale
 * and a POSIX alias collation.
 *
 * The callback contract is to return TRUE to continue enumerating and FALSE
 * to stop enumerating.  We always want to continue.
 */
#[cfg(windows)]
unsafe extern "system" fn win32_read_locale(pStr: LPWSTR, dwFlags: DWORD, lparam: LPARAM) -> BOOL {
    pg_func!(win32_read_locale);

    let param: *mut CollParam = lparam as *mut CollParam;
    let mut localebuf: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let result: c_int;
    let enc: c_int;

    let _ = dwFlags;

    result = WideCharToMultiByte(
        CP_ACP,
        0,
        pStr,
        -1,
        localebuf.as_mut_ptr(),
        NAMEDATALEN,
        null_mut(),
        null_mut(),
    );

    if result == 0 {
        if GetLastError() == ERROR_INSUFFICIENT_BUFFER {
            elog!(
                DEBUG1,
                "skipping locale with too-long name: \"%s\"",
                localebuf.as_ptr()
            );
        }
        return TRUE;
    }
    if localebuf[0] == b'\0' as c_char {
        return TRUE;
    }

    enc = create_collation_from_locale(
        localebuf.as_ptr(),
        (*param).nspid as c_int,
        (*param).nvalidp,
        (*param).ncreatedp,
    );
    if enc < 0 {
        return TRUE;
    }

    /*
     * Windows will use hyphens between language and territory, where POSIX
     * uses an underscore. Simply create a POSIX alias.
     */
    if !strchr(localebuf.as_ptr(), b'-' as c_int).is_null() {
        let mut alias: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
        let collid: Oid;

        strcpy(alias.as_mut_ptr(), localebuf.as_ptr());
        let mut p: *mut c_char = alias.as_mut_ptr();
        while *p != 0 {
            if *p == b'-' as c_char {
                *p = b'_' as c_char;
            }
            p = p.add(1);
        }

        collid = CollationCreate(
            alias.as_ptr(),
            (*param).nspid,
            GetUserId(),
            COLLPROVIDER_LIBC as c_char,
            true,
            enc,
            localebuf.as_ptr(),
            localebuf.as_ptr(),
            null_mut(),
            null_mut(),
            get_collation_actual_version(COLLPROVIDER_LIBC as c_char, localebuf.as_ptr()),
            true,
            true,
        );
        if OidIsValid(collid) {
            *(*param).ncreatedp = (*(*param).ncreatedp).wrapping_add(1);

            CommandCounterIncrement();
        }
    }

    TRUE
}
/* #endif: ENUM_SYSTEM_LOCALE */

/*
 * pg_import_system_collations: add known system collations to pg_collation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_import_system_collations(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_import_system_collations);

    let nspid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut ncreated: c_int = 0;

    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to import system collations")
        );
    }

    if !SearchSysCacheExists1(NAMESPACEOID, ObjectIdGetDatum(nspid)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_SCHEMA),
            errmsg!("schema with OID %u does not exist", nspid)
        );
    }

    /* Load collations known to libc, using "locale -a" to enumerate them */
    /* #ifdef READ_LOCALE_A_OUTPUT */
    #[cfg(not(windows))]
    {
        let locale_a_handle: *mut FILE;
        let mut localebuf: [c_char; LOCALE_NAME_BUFLEN as usize] = [0; LOCALE_NAME_BUFLEN as usize];
        let mut nvalid: c_int = 0;
        let mut collid: Oid;
        let mut aliases: *mut CollAliasData;
        let mut naliases: c_int;
        let mut maxaliases: c_int;
        let mut i: c_int;

        /* expansible array of aliases */
        maxaliases = 100;
        aliases = palloc((maxaliases as usize).wrapping_mul(size_of::<CollAliasData>()))
            as *mut CollAliasData;
        naliases = 0;

        locale_a_handle = OpenPipeStream(c"locale -a".as_ptr(), c"r".as_ptr());
        if locale_a_handle.is_null() {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not execute command \"%s\": %m",
                    c"locale -a".as_ptr()
                )
            );
        }

        while !fgets(
            localebuf.as_mut_ptr(),
            size_of_val(&localebuf) as c_int,
            locale_a_handle,
        )
        .is_null()
        {
            let len: usize;
            let enc: c_int;
            let mut alias: [c_char; LOCALE_NAME_BUFLEN as usize] = [0; LOCALE_NAME_BUFLEN as usize];

            len = strlen(localebuf.as_ptr());

            /* len - 1: len > 0 here */
            if len == 0 || *localebuf.as_ptr().add(len - 1) != b'\n' as c_char {
                elog!(
                    DEBUG1,
                    "skipping locale with too-long name: \"%s\"",
                    localebuf.as_ptr()
                );
                continue;
            }
            *localebuf.as_mut_ptr().add(len - 1) = b'\0' as c_char;

            enc = create_collation_from_locale(
                localebuf.as_ptr(),
                nspid as c_int,
                &raw mut nvalid,
                &raw mut ncreated,
            );
            if enc < 0 {
                continue;
            }

            /*
             * Generate aliases such as "en_US" in addition to "en_US.utf8"
             * for ease of use.  Note that collation names are unique per
             * encoding only, so this doesn't clash with "en_US" for LATIN1,
             * say.
             *
             * However, it might conflict with a name we'll see later in the
             * "locale -a" output.  So save up the aliases and try to add them
             * after we've read all the output.
             */
            if normalize_libc_locale_name(alias.as_mut_ptr(), localebuf.as_ptr()) {
                if naliases >= maxaliases {
                    maxaliases = maxaliases.wrapping_mul(2);
                    aliases = repalloc(
                        aliases as *mut c_void,
                        (maxaliases as usize).wrapping_mul(size_of::<CollAliasData>()),
                    ) as *mut CollAliasData;
                }
                (*aliases.offset(naliases as isize)).localename = pstrdup(localebuf.as_ptr());
                (*aliases.offset(naliases as isize)).alias = pstrdup(alias.as_ptr());
                (*aliases.offset(naliases as isize)).enc = enc;
                /* naliases < maxaliases here */
                naliases += 1;
            }
        }

        /*
         * We don't check the return value of this, because we want to support
         * the case where there "locale" command does not exist.  (This is
         * unusual but can happen on minimalized Linux distributions, for
         * example.)  We will warn below if no locales could be found.
         */
        ClosePipeStream(locale_a_handle);

        /*
         * Before processing the aliases, sort them by locale name.  The point
         * here is that if "locale -a" gives us multiple locale names with the
         * same encoding and base name, say "en_US.utf8" and "en_US.utf-8", we
         * want to pick a deterministic one of them.  First in ASCII sort
         * order is a good enough rule.  (Before PG 10, the code corresponding
         * to this logic in initdb.c had an additional ordering rule, to
         * prefer the locale name exactly matching the alias, if any.  We
         * don't need to consider that here, because we would have already
         * created such a pg_collation entry above, and that one will win.)
         */
        if naliases > 1 {
            qsort(
                aliases,
                naliases as usize,
                size_of::<CollAliasData>(),
                cmpaliases,
            );
        }

        /* Now add aliases, ignoring any that match pre-existing entries */
        i = 0;
        while i < naliases {
            let locale: *mut c_char = (*aliases.offset(i as isize)).localename;
            let alias: *mut c_char = (*aliases.offset(i as isize)).alias;
            let enc: c_int = (*aliases.offset(i as isize)).enc;

            collid = CollationCreate(
                alias,
                nspid,
                GetUserId(),
                COLLPROVIDER_LIBC as c_char,
                true,
                enc,
                locale,
                locale,
                null_mut(),
                null_mut(),
                get_collation_actual_version(COLLPROVIDER_LIBC as c_char, locale),
                true,
                true,
            );
            if OidIsValid(collid) {
                ncreated = ncreated.wrapping_add(1);

                CommandCounterIncrement();
            }
            i += 1;
        }

        /* Give a warning if "locale -a" seems to be malfunctioning */
        if nvalid == 0 {
            ereport!(WARNING, errmsg!("no usable system locales were found"));
        }
    }
    /* #endif: READ_LOCALE_A_OUTPUT */

    /*
     * Load collations known to ICU
     *
     * We use uloc_countAvailable()/uloc_getAvailable() rather than
     * ucol_countAvailable()/ucol_getAvailable().  The former returns a full
     * set of language+region combinations, whereas the latter only returns
     * language+region combinations if they are distinct from the language's
     * base collation.  So there might not be a de-DE or en-GB, which would be
     * confusing.
     */
    /* #ifdef USE_ICU */
    #[cfg(USE_ICU)]
    {
        let mut i: c_int;

        /*
         * Start the loop at -1 to sneak in the root locale without too much
         * code duplication.
         */
        i = -1;
        while i < uloc_countAvailable() {
            let name: *const c_char;
            let langtag: *mut c_char;
            let icucomment: *mut c_char;
            let collid: Oid;

            if i == -1 {
                name = c"".as_ptr(); /* ICU root locale */
            } else {
                name = uloc_getAvailable(i);
            }

            langtag = icu_language_tag(name, ERROR as c_int);

            /*
             * Be paranoid about not allowing any non-ASCII strings into
             * pg_collation
             */
            if !pg_is_ascii(langtag) {
                i += 1;
                continue;
            }

            collid = CollationCreate(
                psprintf!("%s-x-icu", langtag),
                nspid,
                GetUserId(),
                COLLPROVIDER_ICU as c_char,
                true,
                -1,
                null_mut(),
                null_mut(),
                langtag,
                null_mut(),
                get_collation_actual_version(COLLPROVIDER_ICU as c_char, langtag),
                true,
                true,
            );
            if OidIsValid(collid) {
                ncreated = ncreated.wrapping_add(1);

                CommandCounterIncrement();

                icucomment = get_icu_locale_comment(name);
                if !icucomment.is_null() {
                    CreateComments(collid, CollationRelationId as Oid, 0, icucomment);
                }
            }
            i += 1;
        }
    }
    /* #endif: USE_ICU */

    /* Load collations known to WIN32 */
    /* #ifdef ENUM_SYSTEM_LOCALE */
    #[cfg(windows)]
    {
        let mut nvalid: c_int = 0;
        /* uninitialized in the C */
        let mut param: CollParam = CollParam {
            nspid: 0,
            ncreatedp: null_mut(),
            nvalidp: null_mut(),
        };

        param.nspid = nspid;
        param.ncreatedp = &raw mut ncreated;
        param.nvalidp = &raw mut nvalid;

        /*
         * Enumerate the locales that are either installed on or supported by
         * the OS.
         */
        if EnumSystemLocalesEx(
            Some(win32_read_locale),
            LOCALE_ALL,
            &raw mut param as LPARAM,
            null_mut(),
        ) == 0
        {
            _dosmaperr(GetLastError());
        }

        /* Give a warning if EnumSystemLocalesEx seems to be malfunctioning */
        if nvalid == 0 {
            ereport!(WARNING, errmsg!("no usable system locales were found"));
        }
    }
    /* #endif: ENUM_SYSTEM_LOCALE */

    /* PG_RETURN_INT32() */
    Int32GetDatum(ncreated)
}
