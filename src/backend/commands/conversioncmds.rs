/*-------------------------------------------------------------------------
 *
 * conversioncmds.rs
 *	  conversion creation command support code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/conversioncmds.rs
 *
 * Ported from conversioncmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(CreateConversionCommand(_));

/*
 * CREATE CONVERSION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateConversionCommand(stmt: *mut CreateConversionStmt) -> ObjectAddress {
    pg_func!(CreateConversionCommand);

    let namespaceId: Oid;
    let mut conversion_name: *mut c_char = null_mut();
    let mut aclresult: AclResult;
    let from_encoding: c_int;
    let to_encoding: c_int;
    let funcoid: Oid;
    let from_encoding_name: *const c_char = (*stmt).for_encoding_name;
    let to_encoding_name: *const c_char = (*stmt).to_encoding_name;
    let func_name: *mut List = (*stmt).func_name;
    /* each int constant is converted to Oid */
    static funcargs: [Oid; 6] = [
        INT4OID as Oid,
        INT4OID as Oid,
        CSTRINGOID as Oid,
        INTERNALOID as Oid,
        INT4OID as Oid,
        BOOLOID as Oid,
    ];
    /* uninitialized in the C */
    let mut result: [c_char; 1] = [0; 1];
    let funcresult: Datum;

    /* Convert list of names to a name and namespace */
    namespaceId =
        QualifiedNameGetCreationNamespace((*stmt).conversion_name, &raw mut conversion_name);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        namespaceId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
    }

    /* Check the encoding names */
    from_encoding = pg_char_to_encoding(from_encoding_name);
    if from_encoding < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("source encoding \"%s\" does not exist", from_encoding_name)
        );
    }

    to_encoding = pg_char_to_encoding(to_encoding_name);
    if to_encoding < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "destination encoding \"%s\" does not exist",
                to_encoding_name
            )
        );
    }

    /*
     * We consider conversions to or from SQL_ASCII to be meaningless.  (If
     * you wish to change this, note that pg_do_encoding_conversion() and its
     * sister functions have hard-wired fast paths for any conversion in which
     * the source or target encoding is SQL_ASCII, so that an encoding
     * conversion function declared for such a case will never be used.)
     */
    /* the enum constant is compared as an int */
    if from_encoding == PG_SQL_ASCII as c_int || to_encoding == PG_SQL_ASCII as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("encoding conversion to or from \"SQL_ASCII\" is not supported")
        );
    }

    /*
     * Check the existence of the conversion function. Function name could be
     * a qualified name.
     */
    /* sizeof(funcargs) / sizeof(Oid), a size_t, is converted to int */
    funcoid = LookupFuncName(
        func_name,
        (size_of_val(&funcargs) / size_of::<Oid>()) as c_int,
        funcargs.as_ptr(),
        false,
    );

    /* Check it returns int4, else it's probably the wrong function */
    if get_func_rettype(funcoid) != INT4OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "encoding conversion function %s must return type %s",
                NameListToString(func_name),
                c"integer".as_ptr()
            )
        );
    }

    /* Check we have EXECUTE rights for the function */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        funcoid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, NameListToString(func_name));
    }

    /*
     * Check that the conversion function is suitable for the requested source
     * and target encodings. We do that by calling the function with an empty
     * string; the conversion function should throw an error if it can't
     * perform the requested conversion.
     */
    funcresult = OidFunctionCall6(
        funcoid,
        Int32GetDatum(from_encoding),
        Int32GetDatum(to_encoding),
        CStringGetDatum(c"".as_ptr()),
        CStringGetDatum(result.as_mut_ptr()),
        Int32GetDatum(0),
        BoolGetDatum(false),
    );

    /*
     * The function should return 0 for empty input. Might as well check that,
     * too.
     */
    if DatumGetInt32(funcresult) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "encoding conversion function %s returned incorrect result for empty input",
                NameListToString(func_name)
            )
        );
    }

    /*
     * All seem ok, go ahead (possible failure would be a duplicate conversion
     * name)
     */
    ConversionCreate(
        conversion_name,
        namespaceId,
        GetUserId(),
        from_encoding,
        to_encoding,
        funcoid,
        (*stmt).def,
    )
}
