/*-------------------------------------------------------------------------
 *
 * hbafuncs.rs
 *	  Support functions for SQL views of authentication files.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/hbafuncs.rs
 *
 * Ported from hbafuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{NI_MAXHOST, NI_NUMERICHOST, memset};
use pg_sys::*;

pg_check_decl!(pg_hba_file_rules(_));
pg_check_decl!(pg_ident_file_mappings(_));

/*
 * This macro specifies the maximum number of authentication options
 * that are possible with any given authentication method that is supported.
 * Currently LDAP supports 12, and there are 3 that are not dependent on
 * the auth method here.  It may not actually be possible to set all of them
 * at the same time, but we'll set the macro value high enough to be
 * conservative and avoid warnings from static analysis tools.
 */
const MAX_HBA_OPTIONS: c_int = 15;

/*
 * Create a text array listing the options specified in the HBA line.
 * Return NULL if no options are specified.
 */
unsafe fn get_hba_options(hba: *mut HbaLine) -> *mut ArrayType {
    let mut noptions: c_int;
    /* uninitialized in the C; only the first noptions elements are read */
    let mut options: [Datum; MAX_HBA_OPTIONS as usize] = [0; MAX_HBA_OPTIONS as usize];

    /*
     * options[noptions++] = value.  noptions cannot pass MAX_HBA_OPTIONS:
     * the conditions below admit at most 15 options for any one
     * auth_method (the Assert at the end checks it).
     */
    macro_rules! add_option {
        ($value:expr) => {{
            options[noptions as usize] = $value;
            noptions += 1;
        }};
    }

    noptions = 0;

    if (*hba).auth_method == uaGSS || (*hba).auth_method == uaSSPI {
        if (*hba).include_realm {
            add_option!(CStringGetTextDatum(c"include_realm=true".as_ptr()));
        }

        if !(*hba).krb_realm.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "krb_realm=%s",
                (*hba).krb_realm
            )));
        }
    }

    if !(*hba).usermap.is_null() {
        add_option!(CStringGetTextDatum(psprintf!("map=%s", (*hba).usermap)));
    }

    if (*hba).clientcert != clientCertOff {
        add_option!(CStringGetTextDatum(psprintf!(
            "clientcert=%s",
            if (*hba).clientcert == clientCertCA {
                c"verify-ca".as_ptr()
            } else {
                c"verify-full".as_ptr()
            }
        )));
    }

    if !(*hba).pamservice.is_null() {
        add_option!(CStringGetTextDatum(psprintf!(
            "pamservice=%s",
            (*hba).pamservice
        )));
    }

    if (*hba).auth_method == uaLDAP {
        if !(*hba).ldapserver.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapserver=%s",
                (*hba).ldapserver
            )));
        }

        if (*hba).ldapport != 0 {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapport=%d",
                (*hba).ldapport
            )));
        }

        if !(*hba).ldapscheme.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapscheme=%s",
                (*hba).ldapscheme
            )));
        }

        if (*hba).ldaptls {
            add_option!(CStringGetTextDatum(c"ldaptls=true".as_ptr()));
        }

        if !(*hba).ldapprefix.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapprefix=%s",
                (*hba).ldapprefix
            )));
        }

        if !(*hba).ldapsuffix.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapsuffix=%s",
                (*hba).ldapsuffix
            )));
        }

        if !(*hba).ldapbasedn.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapbasedn=%s",
                (*hba).ldapbasedn
            )));
        }

        if !(*hba).ldapbinddn.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapbinddn=%s",
                (*hba).ldapbinddn
            )));
        }

        if !(*hba).ldapbindpasswd.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapbindpasswd=%s",
                (*hba).ldapbindpasswd
            )));
        }

        if !(*hba).ldapsearchattribute.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapsearchattribute=%s",
                (*hba).ldapsearchattribute
            )));
        }

        if !(*hba).ldapsearchfilter.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapsearchfilter=%s",
                (*hba).ldapsearchfilter
            )));
        }

        if (*hba).ldapscope != 0 {
            add_option!(CStringGetTextDatum(psprintf!(
                "ldapscope=%d",
                (*hba).ldapscope
            )));
        }
    }

    if (*hba).auth_method == uaOAuth {
        if !(*hba).oauth_issuer.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "issuer=%s",
                (*hba).oauth_issuer
            )));
        }

        if !(*hba).oauth_scope.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "scope=%s",
                (*hba).oauth_scope
            )));
        }

        if !(*hba).oauth_validator.is_null() {
            add_option!(CStringGetTextDatum(psprintf!(
                "validator=%s",
                (*hba).oauth_validator
            )));
        }

        if (*hba).oauth_skip_usermap {
            add_option!(CStringGetTextDatum(psprintf!(
                "delegate_ident_mapping=true"
            )));
        }
    }

    /* If you add more options, consider increasing MAX_HBA_OPTIONS. */
    Assert!(noptions <= MAX_HBA_OPTIONS);

    if noptions > 0 {
        /* TEXTOID is an int, converted to Oid by the call */
        construct_array_builtin(options.as_mut_ptr(), noptions, TEXTOID as Oid)
    } else {
        null_mut()
    }
}

/* Number of columns in pg_hba_file_rules view */
const NUM_PG_HBA_FILE_RULES_ATTS: c_int = 11;

/*
 * fill_hba_line
 *		Build one row of pg_hba_file_rules view, add it to tuplestore.
 *
 * tuple_store: where to store data
 * tupdesc: tuple descriptor for the view
 * rule_number: unique identifier among all valid rules
 * filename: configuration file name (must always be valid)
 * lineno: line number of configuration file (must always be valid)
 * hba: parsed line data (can be NULL, in which case err_msg should be set)
 * err_msg: error message (NULL if none)
 *
 * Note: leaks memory, but we don't care since this is run in a short-lived
 * memory context.
 */
unsafe fn fill_hba_line(
    tuple_store: *mut Tuplestorestate,
    tupdesc: TupleDesc,
    rule_number: c_int,
    filename: *mut c_char,
    lineno: c_int,
    hba: *mut HbaLine,
    err_msg: *const c_char,
) {
    let mut values: [Datum; NUM_PG_HBA_FILE_RULES_ATTS as usize] =
        [0; NUM_PG_HBA_FILE_RULES_ATTS as usize];
    let mut nulls: [bool; NUM_PG_HBA_FILE_RULES_ATTS as usize] =
        [false; NUM_PG_HBA_FILE_RULES_ATTS as usize];
    /* uninitialized in the C */
    let mut buffer: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    let tuple: HeapTuple;
    let mut index: c_int;
    let mut lc: *mut ListCell;
    let mut typestr: *const c_char;
    let mut addrstr: *const c_char;
    let mut maskstr: *const c_char;
    let options: *mut ArrayType;

    /*
     * values[index++] = value and nulls[index++] = true.  index counts the
     * columns filled so far and never passes NUM_PG_HBA_FILE_RULES_ATTS.
     */
    macro_rules! set_value {
        ($value:expr) => {{
            values[index as usize] = $value;
            index += 1;
        }};
    }
    macro_rules! set_null {
        () => {{
            nulls[index as usize] = true;
            index += 1;
        }};
    }

    Assert!((*tupdesc).natts == NUM_PG_HBA_FILE_RULES_ATTS);

    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));
    index = 0;

    /* rule_number, nothing on error */
    if !err_msg.is_null() {
        set_null!();
    } else {
        set_value!(Int32GetDatum(rule_number));
    }

    /* file_name */
    set_value!(CStringGetTextDatum(filename));

    /* line_number */
    set_value!(Int32GetDatum(lineno));

    if !hba.is_null() {
        /* type */
        /* Avoid a default: case so compiler will warn about missing cases */
        typestr = null();
        match (*hba).conntype {
            ctLocal => {
                typestr = c"local".as_ptr();
            }
            ctHost => {
                typestr = c"host".as_ptr();
            }
            ctHostSSL => {
                typestr = c"hostssl".as_ptr();
            }
            ctHostNoSSL => {
                typestr = c"hostnossl".as_ptr();
            }
            ctHostGSS => {
                typestr = c"hostgssenc".as_ptr();
            }
            ctHostNoGSS => {
                typestr = c"hostnogssenc".as_ptr();
            }
            /* a value outside the enum: the C's switch does nothing */
            _ => {}
        }
        if !typestr.is_null() {
            set_value!(CStringGetTextDatum(typestr));
        } else {
            set_null!();
        }

        /* database */
        if !(*hba).databases.is_null() {
            /*
             * Flatten AuthToken list to string list.  It might seem that we
             * should re-quote any quoted tokens, but that has been rejected
             * on the grounds that it makes it harder to compare the array
             * elements to other system catalogs.  That makes entries like
             * "all" or "samerole" formally ambiguous ... but users who name
             * databases/roles that way are inflicting their own pain.
             */
            let mut names: *mut List = NIL;

            foreach!(lc, (*hba).databases, {
                let tok: *mut AuthToken = *lfirst(lc) as *mut AuthToken;

                names = lappend(names, (*tok).string as *mut c_void);
            });
            set_value!(PointerGetDatum(strlist_to_textarray(names)));
        } else {
            set_null!();
        }

        /* user */
        if !(*hba).roles.is_null() {
            /* Flatten AuthToken list to string list; see comment above */
            let mut roles: *mut List = NIL;

            foreach!(lc, (*hba).roles, {
                let tok: *mut AuthToken = *lfirst(lc) as *mut AuthToken;

                roles = lappend(roles, (*tok).string as *mut c_void);
            });
            set_value!(PointerGetDatum(strlist_to_textarray(roles)));
        } else {
            set_null!();
        }

        /* address and netmask */
        /* Avoid a default: case so compiler will warn about missing cases */
        /* addrstr = maskstr = NULL; */
        maskstr = null();
        addrstr = maskstr;
        match (*hba).ip_cmp_method {
            ipCmpMask => {
                if !(*hba).hostname.is_null() {
                    addrstr = (*hba).hostname;
                } else {
                    /*
                     * Note: if pg_getnameinfo_all fails, it'll set buffer to
                     * "???", which we want to return.
                     */
                    if (*hba).addrlen > 0 {
                        /*
                         * sizeof(buffer) is converted to int by the call; the
                         * sa_family_t is converted to int by the other.
                         */
                        if pg_getnameinfo_all(
                            &raw const (*hba).addr,
                            (*hba).addrlen,
                            buffer.as_mut_ptr(),
                            size_of_val(&buffer) as c_int,
                            null_mut(),
                            0,
                            NI_NUMERICHOST,
                        ) == 0
                        {
                            clean_ipv6_addr((*hba).addr.ss_family as c_int, buffer.as_mut_ptr());
                        }
                        addrstr = pstrdup(buffer.as_ptr());
                    }
                    if (*hba).masklen > 0 {
                        /* as above */
                        if pg_getnameinfo_all(
                            &raw const (*hba).mask,
                            (*hba).masklen,
                            buffer.as_mut_ptr(),
                            size_of_val(&buffer) as c_int,
                            null_mut(),
                            0,
                            NI_NUMERICHOST,
                        ) == 0
                        {
                            clean_ipv6_addr((*hba).mask.ss_family as c_int, buffer.as_mut_ptr());
                        }
                        maskstr = pstrdup(buffer.as_ptr());
                    }
                }
            }
            ipCmpAll => {
                addrstr = c"all".as_ptr();
            }
            ipCmpSameHost => {
                addrstr = c"samehost".as_ptr();
            }
            ipCmpSameNet => {
                addrstr = c"samenet".as_ptr();
            }
            /* a value outside the enum: the C's switch does nothing */
            _ => {}
        }
        if !addrstr.is_null() {
            set_value!(CStringGetTextDatum(addrstr));
        } else {
            set_null!();
        }
        if !maskstr.is_null() {
            set_value!(CStringGetTextDatum(maskstr));
        } else {
            set_null!();
        }

        /* auth_method */
        set_value!(CStringGetTextDatum(hba_authname((*hba).auth_method)));

        /* options */
        options = get_hba_options(hba);
        /* the C increments index here and never reads it again */
        #[allow(unused_assignments)]
        if !options.is_null() {
            set_value!(PointerGetDatum(options));
        } else {
            set_null!();
        }
    } else {
        /* no parsing result, so set relevant fields to nulls */
        /* true is converted to int by the call; the size is computed in size_t */
        memset(
            nulls.as_mut_ptr().add(3) as *mut c_void,
            true as c_int,
            ((NUM_PG_HBA_FILE_RULES_ATTS - 4) as usize).wrapping_mul(size_of::<bool>()),
        );
    }

    /* error */
    if !err_msg.is_null() {
        values[(NUM_PG_HBA_FILE_RULES_ATTS - 1) as usize] = CStringGetTextDatum(err_msg);
    } else {
        nulls[(NUM_PG_HBA_FILE_RULES_ATTS - 1) as usize] = true;
    }

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    tuplestore_puttuple(tuple_store, tuple);
}

/*
 * fill_hba_view
 *		Read the pg_hba.conf file and fill the tuplestore with view records.
 */
unsafe fn fill_hba_view(tuple_store: *mut Tuplestorestate, tupdesc: TupleDesc) {
    let file: *mut FILE;
    let mut hba_lines: *mut List = NIL;
    let mut line: *mut ListCell;
    let mut rule_number: c_int = 0;
    let hbacxt: MemoryContext;
    let oldcxt: MemoryContext;

    /*
     * In the unlikely event that we can't open pg_hba.conf, we throw an
     * error, rather than trying to report it via some sort of view entry.
     * (Most other error conditions should result in a message in a view
     * entry.)
     */
    file = open_auth_file(HbaFileName, ERROR, 0, null_mut());

    tokenize_auth_file(HbaFileName, file, &raw mut hba_lines, DEBUG3, 0);

    /* Now parse all the lines */
    hbacxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"hba parser context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(hbacxt);
    foreach!(line, hba_lines, {
        let tok_line: *mut TokenizedAuthLine = *lfirst(line) as *mut TokenizedAuthLine;
        let mut hbaline: *mut HbaLine = null_mut();

        /* don't parse lines that already have errors */
        if (*tok_line).err_msg.is_null() {
            hbaline = parse_hba_line(tok_line, DEBUG3);
        }

        /* No error, set a new rule number */
        if (*tok_line).err_msg.is_null() {
            rule_number = rule_number.wrapping_add(1);
        }

        fill_hba_line(
            tuple_store,
            tupdesc,
            rule_number,
            (*tok_line).file_name,
            (*tok_line).line_num,
            hbaline,
            (*tok_line).err_msg,
        );
    });

    /* Free tokenizer memory */
    free_auth_file(file, 0);
    /* Free parse_hba_line memory */
    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(hbacxt);
}

/*
 * pg_hba_file_rules
 *
 * SQL-accessible set-returning function to return all the entries in the
 * pg_hba.conf file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_hba_file_rules(fcinfo: FunctionCallInfo) -> Datum {
    let rsi: *mut ReturnSetInfo;

    /*
     * Build tuplestore to hold the result rows.  We must use the Materialize
     * mode to be safe against HBA file changes while the cursor is open. It's
     * also more efficient than having to look up our current position in the
     * parsed list every time.
     */
    InitMaterializedSRF(fcinfo, 0);

    /* Fill the tuplestore */
    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    fill_hba_view((*rsi).setResult, (*rsi).setDesc);

    PG_RETURN_NULL!(fcinfo);
}

/* Number of columns in pg_ident_file_mappings view */
const NUM_PG_IDENT_FILE_MAPPINGS_ATTS: c_int = 7;

/*
 * fill_ident_line: build one row of pg_ident_file_mappings view, add it to
 * tuplestore
 *
 * tuple_store: where to store data
 * tupdesc: tuple descriptor for the view
 * map_number: unique identifier among all valid maps
 * filename: configuration file name (must always be valid)
 * lineno: line number of configuration file (must always be valid)
 * ident: parsed line data (can be NULL, in which case err_msg should be set)
 * err_msg: error message (NULL if none)
 *
 * Note: leaks memory, but we don't care since this is run in a short-lived
 * memory context.
 */
unsafe fn fill_ident_line(
    tuple_store: *mut Tuplestorestate,
    tupdesc: TupleDesc,
    map_number: c_int,
    filename: *mut c_char,
    lineno: c_int,
    ident: *mut IdentLine,
    err_msg: *const c_char,
) {
    let mut values: [Datum; NUM_PG_IDENT_FILE_MAPPINGS_ATTS as usize] =
        [0; NUM_PG_IDENT_FILE_MAPPINGS_ATTS as usize];
    let mut nulls: [bool; NUM_PG_IDENT_FILE_MAPPINGS_ATTS as usize] =
        [false; NUM_PG_IDENT_FILE_MAPPINGS_ATTS as usize];
    let tuple: HeapTuple;
    let mut index: c_int;

    /* as in fill_hba_line */
    macro_rules! set_value {
        ($value:expr) => {{
            values[index as usize] = $value;
            index += 1;
        }};
    }
    macro_rules! set_null {
        () => {{
            nulls[index as usize] = true;
            index += 1;
        }};
    }

    Assert!((*tupdesc).natts == NUM_PG_IDENT_FILE_MAPPINGS_ATTS);

    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));
    index = 0;

    /* map_number, nothing on error */
    if !err_msg.is_null() {
        set_null!();
    } else {
        set_value!(Int32GetDatum(map_number));
    }

    /* file_name */
    set_value!(CStringGetTextDatum(filename));

    /* line_number */
    set_value!(Int32GetDatum(lineno));

    if !ident.is_null() {
        set_value!(CStringGetTextDatum((*ident).usermap));
        set_value!(CStringGetTextDatum((*(*ident).system_user).string));
        #[allow(unused_assignments)] /* the C increments index and never reads it again */
        {
            set_value!(CStringGetTextDatum((*(*ident).pg_user).string));
        }
    } else {
        /* no parsing result, so set relevant fields to nulls */
        /* true is converted to int by the call; the size is computed in size_t */
        memset(
            nulls.as_mut_ptr().add(3) as *mut c_void,
            true as c_int,
            ((NUM_PG_IDENT_FILE_MAPPINGS_ATTS - 4) as usize).wrapping_mul(size_of::<bool>()),
        );
    }

    /* error */
    if !err_msg.is_null() {
        values[(NUM_PG_IDENT_FILE_MAPPINGS_ATTS - 1) as usize] = CStringGetTextDatum(err_msg);
    } else {
        nulls[(NUM_PG_IDENT_FILE_MAPPINGS_ATTS - 1) as usize] = true;
    }

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());
    tuplestore_puttuple(tuple_store, tuple);
}

/*
 * Read the pg_ident.conf file and fill the tuplestore with view records.
 */
unsafe fn fill_ident_view(tuple_store: *mut Tuplestorestate, tupdesc: TupleDesc) {
    let file: *mut FILE;
    let mut ident_lines: *mut List = NIL;
    let mut line: *mut ListCell;
    let mut map_number: c_int = 0;
    let identcxt: MemoryContext;
    let oldcxt: MemoryContext;

    /*
     * In the unlikely event that we can't open pg_ident.conf, we throw an
     * error, rather than trying to report it via some sort of view entry.
     * (Most other error conditions should result in a message in a view
     * entry.)
     */
    file = open_auth_file(IdentFileName, ERROR, 0, null_mut());

    tokenize_auth_file(IdentFileName, file, &raw mut ident_lines, DEBUG3, 0);

    /* Now parse all the lines */
    identcxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ident parser context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(identcxt);
    foreach!(line, ident_lines, {
        let tok_line: *mut TokenizedAuthLine = *lfirst(line) as *mut TokenizedAuthLine;
        let mut identline: *mut IdentLine = null_mut();

        /* don't parse lines that already have errors */
        if (*tok_line).err_msg.is_null() {
            identline = parse_ident_line(tok_line, DEBUG3);
        }

        /* no error, set a new mapping number */
        if (*tok_line).err_msg.is_null() {
            map_number = map_number.wrapping_add(1);
        }

        fill_ident_line(
            tuple_store,
            tupdesc,
            map_number,
            (*tok_line).file_name,
            (*tok_line).line_num,
            identline,
            (*tok_line).err_msg,
        );
    });

    /* Free tokenizer memory */
    free_auth_file(file, 0);
    /* Free parse_ident_line memory */
    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(identcxt);
}

/*
 * SQL-accessible SRF to return all the entries in the pg_ident.conf file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ident_file_mappings(fcinfo: FunctionCallInfo) -> Datum {
    let rsi: *mut ReturnSetInfo;

    /*
     * Build tuplestore to hold the result rows.  We must use the Materialize
     * mode to be safe against HBA file changes while the cursor is open. It's
     * also more efficient than having to look up our current position in the
     * parsed list every time.
     */
    InitMaterializedSRF(fcinfo, 0);

    /* Fill the tuplestore */
    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    fill_ident_view((*rsi).setResult, (*rsi).setDesc);

    PG_RETURN_NULL!(fcinfo);
}
