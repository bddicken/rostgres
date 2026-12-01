/*-------------------------------------------------------------------------
 *
 * xml.rs
 *	  XML data type support.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/utils/adt/xml.rs
 *
 * Ported from xml.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Generally, XML type support is only available when libxml use was
 * configured during the build.  But even if that is not done, the
 * type and all the functions are available, but most of them will
 * fail.  For one thing, this avoids having to manage variant catalog
 * installations.  But it also has nice effects such as that you can
 * dump a database containing XML type data even if the server is not
 * linked with libxml.  Thus, make sure xml_out() works even if nothing
 * else does.
 */

/*
 * Notes on memory management:
 *
 * Sometimes libxml allocates global structures in the hope that it can reuse
 * them later on.  This makes it impractical to change the xmlMemSetup
 * functions on-the-fly; that is likely to lead to trying to pfree() chunks
 * allocated with malloc() or vice versa.  Since libxml might be used by
 * loadable modules, eg libperl, our only safe choices are to change the
 * functions at postmaster/backend launch or not at all.  Since we'd rather
 * not activate libxml in sessions that might never use it, the latter choice
 * is the preferred one.  However, for debugging purposes it can be awfully
 * handy to constrain libxml's allocations to be done in a specific palloc
 * context, where they're easy to track.  Therefore there is code here that
 * can be enabled in debug builds to redirect libxml's allocations into a
 * special context LibxmlContext.  It's not recommended to turn this on in
 * a production build because of the possibility of bad interactions with
 * external modules.
 */
/* #define USE_LIBXMLCONTEXT */
/*
 * (A developer-only symbol: the code under it is under #[cfg(USE_LIBXMLCONTEXT)],
 * which `RUSTFLAGS="--cfg USE_LIBXMLCONTEXT"` turns on.)
 */

#[cfg(USE_LIBXML)]
use core::ffi::c_void;
use core::ffi::{CStr, c_char, c_int, c_long, c_uchar, c_uint};
use core::mem::MaybeUninit;
#[cfg(USE_LIBXML)]
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{INT_MAX, INT_MIN, SHRT_MAX, SHRT_MIN, isxdigit, memcpy, sscanf, strlen};
#[cfg(USE_LIBXML)]
use pg_sys::libc::{strcmp, strnlen, strspn, strstr};
use pg_sys::*;

/*
 * #ifdef USE_LIBXML
 * #include <libxml/chvalid.h>
 * #include <libxml/entities.h>
 * #include <libxml/parser.h>
 * #include <libxml/parserInternals.h>
 * #include <libxml/tree.h>
 * #include <libxml/uri.h>
 * #include <libxml/xmlerror.h>
 * #include <libxml/xmlsave.h>
 * #include <libxml/xmlversion.h>
 * #include <libxml/xmlwriter.h>
 * #include <libxml/xpath.h>
 * #include <libxml/xpathInternals.h>
 *
 * pg_sys binds these headers (src/pg_sys/system_headers.h, under the same
 * #ifdef), and has twins of the macros of theirs used here
 * (src/pg_sys/include/libxml/).
 */

/*
 * We used to check for xmlStructuredErrorContext via a configure test; but
 * that doesn't work on Windows, so instead use this grottier method of
 * testing the library version number.
 */
/*
 * #if LIBXML_VERSION >= 20704
 * #define HAVE_XMLSTRUCTUREDERRORCONTEXT 1
 * #endif
 *
 * A Rust cfg cannot test a number, so the choice is a constant, tested
 * where the C has #ifdef HAVE_XMLSTRUCTUREDERRORCONTEXT; the code of both
 * branches is compiled.
 */
#[cfg(USE_LIBXML)]
const HAVE_XMLSTRUCTUREDERRORCONTEXT: bool = LIBXML_VERSION >= 20704;

/*
 * libxml2 2.12 decided to insert "const" into the error handler API.
 */
/*
 * #if LIBXML_VERSION >= 21200
 * #define PgXmlErrorPtr const xmlError *
 * #else
 * #define PgXmlErrorPtr xmlErrorPtr
 * #endif
 *
 * A type cannot be chosen by a constant either: pg_sys makes the same test
 * on the headers it binds (src/pg_sys/system_headers.h) and gives the
 * result as the type pg_sys::PgXmlErrorPtr, which is used here.
 */

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut xmlbinary: c_int = XMLBINARY_BASE64 as c_int;
#[unsafe(no_mangle)]
pub static mut xmloption: c_int = XMLOPTION_CONTENT as c_int;

/* the GUC variables have the types utils/xml.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::xmlbinary, &raw mut xmlbinary];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::xmloption, &raw mut xmloption];
    }
};

pg_check_decl!(xml_in(_));
pg_check_decl!(xml_out(_));
pg_check_decl!(xml_recv(_));
pg_check_decl!(xml_send(_));
pg_check_decl!(xmlcomment(_));
pg_check_decl!(xmltext(_));
pg_check_decl!(xmlconcat(_));
pg_check_decl!(xmlconcat2(_));
pg_check_decl!(texttoxml(_));
pg_check_decl!(xmltotext(_));
pg_check_decl!(xmltotext_with_options(_, _, _));
pg_check_decl!(xmlelement(_, _, _, _, _));
pg_check_decl!(xmlparse(_, _, _, _));
pg_check_decl!(xmlpi(_, _, _, _));
pg_check_decl!(xmlroot(_, _, _));
pg_check_decl!(xmlvalidate(_));
pg_check_decl!(xml_is_document(_));
#[cfg(USE_LIBXML)]
pg_check_decl!(pg_xml_init_library());
#[cfg(USE_LIBXML)]
pg_check_decl!(pg_xml_init(_));
#[cfg(USE_LIBXML)]
pg_check_decl!(pg_xml_done(_, _));
#[cfg(USE_LIBXML)]
pg_check_decl!(pg_xml_error_occurred(_));
#[cfg(USE_LIBXML)]
pg_check_decl!(xml_ereport(_, _, _, _));
pg_check_decl!(map_sql_identifier_to_xml_name(_, _, _));
pg_check_decl!(map_xml_name_to_sql_identifier(_));
pg_check_decl!(map_sql_value_to_xml_value(_, _, _));
pg_check_decl!(escape_xml(_));
pg_check_decl!(table_to_xml(_));
pg_check_decl!(query_to_xml(_));
pg_check_decl!(cursor_to_xml(_));
pg_check_decl!(table_to_xmlschema(_));
pg_check_decl!(query_to_xmlschema(_));
pg_check_decl!(cursor_to_xmlschema(_));
pg_check_decl!(table_to_xml_and_xmlschema(_));
pg_check_decl!(query_to_xml_and_xmlschema(_));
pg_check_decl!(schema_to_xml(_));
pg_check_decl!(schema_to_xmlschema(_));
pg_check_decl!(schema_to_xml_and_xmlschema(_));
pg_check_decl!(database_to_xml(_));
pg_check_decl!(database_to_xmlschema(_));
pg_check_decl!(database_to_xml_and_xmlschema(_));
pg_check_decl!(xpath(_));
pg_check_decl!(xmlexists(_));
pg_check_decl!(xpath_exists(_));
pg_check_decl!(xml_is_well_formed(_));
pg_check_decl!(xml_is_well_formed_document(_));
pg_check_decl!(xml_is_well_formed_content(_));

/* random number to identify PgXmlErrorContext */
#[cfg(USE_LIBXML)]
const ERRCXT_MAGIC: c_int = 68275028;

/*
 * utils/xml.h declares PgXmlErrorContext as an incomplete type, which the
 * bindings carry as an opaque struct, pg_sys::PgXmlErrorContext.  The
 * definition here is a type of its own, which shadows the opaque one in
 * this file.  The exported functions take and return
 * pg_sys::PgXmlErrorContext, as their declarations say, and convert the
 * pointer on the way in or out; so do the calls of them in this file.
 */
#[cfg(USE_LIBXML)]
#[repr(C)]
struct PgXmlErrorContext {
    magic: c_int,
    /* strictness argument passed to pg_xml_init */
    strictness: PgXmlStrictness,
    /* current error status and accumulated message, if any */
    err_occurred: bool,
    err_buf: StringInfoData,
    /* previous libxml error handling state (saved by pg_xml_init) */
    saved_errfunc: xmlStructuredErrorFunc,
    saved_errcxt: *mut c_void,
    /* previous libxml entity handler (saved by pg_xml_init) */
    saved_entityfunc: xmlExternalEntityLoader,
}

/*
 * static xmlParserInputPtr xmlPgEntityLoader(const char *URL, const char *ID,
 *                                            xmlParserCtxtPtr ctxt);
 * static void xml_errsave(Node *escontext, PgXmlErrorContext *errcxt,
 *                         int sqlcode, const char *msg);
 * static void xml_errorHandler(void *data, PgXmlErrorPtr error);
 * static int  errdetail_for_xml_code(int code);
 * static void chopStringInfoNewlines(StringInfo str);
 * static void appendStringInfoLineSeparator(StringInfo str);
 *
 * Forward declarations, which Rust does not need.
 */

/* #ifdef USE_LIBXMLCONTEXT */

#[cfg(all(USE_LIBXML, USE_LIBXMLCONTEXT))]
static mut LibxmlContext: MemoryContext = core::ptr::null_mut();

/*
 * static void xml_memory_init(void);
 * static void *xml_palloc(size_t size);
 * static void *xml_repalloc(void *ptr, size_t size);
 * static void xml_pfree(void *ptr);
 * static char *xml_pstrdup(const char *string);
 * #endif							/* USE_LIBXMLCONTEXT */
 *
 * static xmlChar *xml_text2xmlChar(text *in);
 * static int	parse_xml_decl(const xmlChar *str, size_t *lenp,
 *                         xmlChar **version, xmlChar **encoding, int *standalone);
 * static bool print_xml_decl(StringInfo buf, const xmlChar *version,
 *                            pg_enc encoding, int standalone);
 * static bool xml_doctype_in_content(const xmlChar *str);
 * static xmlDocPtr xml_parse(text *data, XmlOptionType xmloption_arg,
 *                            bool preserve_whitespace, int encoding,
 *                            XmlOptionType *parsed_xmloptiontype,
 *                            xmlNodePtr *parsed_nodes,
 *                            Node *escontext);
 * static text *xml_xmlnodetoxmltype(xmlNodePtr cur, PgXmlErrorContext *xmlerrcxt);
 * static int	xml_xpathobjtoxmlarray(xmlXPathObjectPtr xpathobj,
 *                                   ArrayBuildState *astate,
 *                                   PgXmlErrorContext *xmlerrcxt);
 * static xmlChar *pg_xmlCharStrndup(const char *str, size_t len);
 * #endif							/* USE_LIBXML */
 *
 * static void xmldata_root_element_start(StringInfo result, const char *eltname,
 *                                        const char *xmlschema, const char *targetns,
 *                                        bool top_level);
 * static void xmldata_root_element_end(StringInfo result, const char *eltname);
 * static StringInfo query_to_xml_internal(const char *query, char *tablename,
 *                                         const char *xmlschema, bool nulls, bool tableforest,
 *                                         const char *targetns, bool top_level);
 * static const char *map_sql_table_to_xmlschema(TupleDesc tupdesc, Oid relid,
 *                                               bool nulls, bool tableforest, const char *targetns);
 * static const char *map_sql_schema_to_xmlschema_types(Oid nspid,
 *                                                      List *relid_list, bool nulls,
 *                                                      bool tableforest, const char *targetns);
 * static const char *map_sql_catalog_to_xmlschema_types(List *nspid_list,
 *                                                       bool nulls, bool tableforest,
 *                                                       const char *targetns);
 * static const char *map_sql_type_to_xml_name(Oid typeoid, int typmod);
 * static const char *map_sql_typecoll_to_xmlschema_types(List *tupdesc_list);
 * static const char *map_sql_type_to_xmlschema_type(Oid typeoid, int typmod);
 * static void SPI_sql_row_to_xmlelement(uint64 rownum, StringInfo result,
 *                                       char *tablename, bool nulls, bool tableforest,
 *                                       const char *targetns, bool top_level);
 *
 * Forward declarations, which Rust does not need.
 */

/* XMLTABLE support */
/* random number to identify XmlTableContext */
#[cfg(USE_LIBXML)]
const XMLTABLE_CONTEXT_MAGIC: c_int = 46922182;
#[cfg(USE_LIBXML)]
#[repr(C)]
struct XmlTableBuilderData {
    magic: c_int,
    natts: c_int,
    row_count: c_long,
    xmlerrcxt: *mut PgXmlErrorContext,
    ctxt: xmlParserCtxtPtr,
    doc: xmlDocPtr,
    xpathcxt: xmlXPathContextPtr,
    xpathcomp: xmlXPathCompExprPtr,
    xpathobj: xmlXPathObjectPtr,
    xpathscomp: *mut xmlXPathCompExprPtr,
}

/*
 * static void XmlTableInitOpaque(struct TableFuncScanState *state, int natts);
 * static void XmlTableSetDocument(struct TableFuncScanState *state, Datum value);
 * static void XmlTableSetNamespace(struct TableFuncScanState *state, const char *name,
 *                                  const char *uri);
 * static void XmlTableSetRowFilter(struct TableFuncScanState *state, const char *path);
 * static void XmlTableSetColumnFilter(struct TableFuncScanState *state,
 *                                     const char *path, int colnum);
 * static bool XmlTableFetchRow(struct TableFuncScanState *state);
 * static Datum XmlTableGetValue(struct TableFuncScanState *state, int colnum,
 *                               Oid typid, int32 typmod, bool *isnull);
 * static void XmlTableDestroyOpaque(struct TableFuncScanState *state);
 *
 * Forward declarations, which Rust does not need.
 */

#[unsafe(no_mangle)]
pub static XmlTableRoutine: TableFuncRoutine = TableFuncRoutine {
    InitOpaque: Some(XmlTableInitOpaque),
    SetDocument: Some(XmlTableSetDocument),
    SetNamespace: Some(XmlTableSetNamespace),
    SetRowFilter: Some(XmlTableSetRowFilter),
    SetColumnFilter: Some(XmlTableSetColumnFilter),
    FetchRow: Some(XmlTableFetchRow),
    GetValue: Some(XmlTableGetValue),
    DestroyOpaque: Some(XmlTableDestroyOpaque),
};

/* XmlTableRoutine has the type utils/xml.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const TableFuncRoutine; 2] = [
            &raw const pg_sys::XmlTableRoutine,
            &raw const XmlTableRoutine,
        ];
    }
};

/*
 * #define NO_XML_SUPPORT() \
 *     ereport(ERROR, \
 *             (errcode(ERRCODE_FEATURE_NOT_SUPPORTED), \
 *              errmsg("unsupported XML feature"), \
 *              errdetail("This functionality requires the server to be built with libxml support.")))
 *
 * A macro: the error reports the function it is used in.
 */
#[cfg_attr(USE_LIBXML, allow(unused_macros))]
macro_rules! NO_XML_SUPPORT {
    () => {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("unsupported XML feature"),
            errdetail!("This functionality requires the server to be built with libxml support.")
        )
    };
}

/* from SQL/XML:2008 section 4.9 */
const NAMESPACE_XSD: &CStr = c"http://www.w3.org/2001/XMLSchema";
const NAMESPACE_XSI: &CStr = c"http://www.w3.org/2001/XMLSchema-instance";
#[allow(dead_code)] /* unused, as in the C */
const NAMESPACE_SQLXML: &CStr = c"http://standards.iso.org/iso/9075/2003/sqlxml";

#[cfg(USE_LIBXML)]
unsafe fn xmlChar_to_encoding(encoding_name: *const xmlChar) -> c_int {
    pg_func!(xmlChar_to_encoding);
    let encoding: c_int = pg_char_to_encoding(encoding_name as *const c_char);

    if encoding < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "invalid encoding name \"%s\"",
                encoding_name as *const c_char
            )
        );
    }
    encoding
}

/*
 * xml_in uses a plain C string to VARDATA conversion, so for the time being
 * we use the conversion function for the text datatype.
 *
 * This is only acceptable so long as xmltype and text use the same
 * representation.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xml_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xml_in);
    #[cfg(USE_LIBXML)]
    {
        let s: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
        let vardata: *mut xmltype;
        let doc: xmlDocPtr;

        /* Build the result object. */
        vardata = cstring_to_text(s) as *mut xmltype;

        /*
         * Parse the data to check if it is well-formed XML data.
         *
         * Note: we don't need to worry about whether a soft error is detected.
         */
        doc = xml_parse(
            vardata,
            xmloption as XmlOptionType,
            true,
            GetDatabaseEncoding(),
            null_mut(),
            null_mut(),
            (*fcinfo).context,
        );
        if !doc.is_null() {
            xmlFreeDoc(doc);
        }

        PointerGetDatum(vardata)
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    }
}

/* #define PG_XML_DEFAULT_VERSION "1.0" */
#[cfg(USE_LIBXML)]
const PG_XML_DEFAULT_VERSION: &CStr = c"1.0";

/*
 * xml_out_internal uses a plain VARDATA to C string conversion, so for the
 * time being we use the conversion function for the text datatype.
 *
 * This is only acceptable so long as xmltype and text use the same
 * representation.
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe fn xml_out_internal(x: *mut xmltype, target_encoding: pg_enc) -> *mut c_char {
    pg_func!(xml_out_internal);
    let str: *mut c_char = text_to_cstring(x as *mut text);

    #[cfg(USE_LIBXML)]
    {
        let mut len: usize = strlen(str);
        let mut version: *mut xmlChar = null_mut();
        let mut standalone: c_int = 0;
        let res_code: c_int;

        res_code = parse_xml_decl(
            str as *mut xmlChar,
            &raw mut len,
            &raw mut version,
            null_mut(),
            &raw mut standalone,
        );
        if res_code == 0 {
            let mut buf = MaybeUninit::<StringInfoData>::uninit();

            initStringInfo(buf.as_mut_ptr());

            if !print_xml_decl(buf.as_mut_ptr(), version, target_encoding, standalone) {
                /*
                 * If we are not going to produce an XML declaration, eat a single
                 * newline in the original string to prevent empty first lines in
                 * the output.
                 */
                if *str.add(len) == b'\n' as c_char {
                    len += 1;
                }
            }
            appendStringInfoString(buf.as_mut_ptr(), str.add(len));

            pfree(str.cast());

            return (*buf.as_ptr()).data;
        }

        ereport!(
            WARNING,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!("could not parse XML declaration in stored value"),
            errdetail_for_xml_code(res_code)
        );
    }
    str
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xml_out(fcinfo: FunctionCallInfo) -> Datum {
    let x: *mut xmltype = PG_GETARG_XML_P(fcinfo, 0);

    /*
     * xml_out removes the encoding property in all cases.  This is because we
     * cannot control from here whether the datum will be converted to a
     * different client encoding, so we'd do more harm than good by including
     * it.
     */
    CStringGetDatum(xml_out_internal(x, 0))
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xml_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xml_recv);
    #[cfg(USE_LIBXML)]
    {
        let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
        let mut result: *mut xmltype;
        let input: *const c_char;
        let str: *mut c_char;
        let newstr: *mut c_char;
        let nbytes: c_int;
        let doc: xmlDocPtr;
        let mut encodingStr: *mut xmlChar = null_mut();
        let encoding: c_int;

        /*
         * Read the data in raw format. We don't know yet what the encoding is, as
         * that information is embedded in the xml declaration; so we have to
         * parse that before converting to server encoding.
         */
        nbytes = (*buf).len.wrapping_sub((*buf).cursor);
        input = pq_getmsgbytes(buf, nbytes);

        /*
         * We need a null-terminated string to pass to parse_xml_decl().  Rather
         * than make a separate copy, make the temporary result one byte bigger
         * than it needs to be.
         */
        result = palloc(nbytes.wrapping_add(1).wrapping_add(VARHDRSZ) as Size) as *mut xmltype;
        SET_VARSIZE(result, nbytes.wrapping_add(VARHDRSZ) as Size);
        memcpy(VARDATA(result).cast(), input.cast(), nbytes as usize);
        str = VARDATA(result);
        *str.offset(nbytes as isize) = 0;

        parse_xml_decl(
            str as *const xmlChar,
            null_mut(),
            null_mut(),
            &raw mut encodingStr,
            null_mut(),
        );

        /*
         * If encoding wasn't explicitly specified in the XML header, treat it as
         * UTF-8, as that's the default in XML. This is different from xml_in(),
         * where the input has to go through the normal client to server encoding
         * conversion.
         */
        encoding = if !encodingStr.is_null() {
            xmlChar_to_encoding(encodingStr)
        } else {
            PG_UTF8 as c_int
        };

        /*
         * Parse the data to check if it is well-formed XML data.  Assume that
         * xml_parse will throw ERROR if not.
         */
        doc = xml_parse(
            result,
            xmloption as XmlOptionType,
            true,
            encoding,
            null_mut(),
            null_mut(),
            null_mut(),
        );
        xmlFreeDoc(doc);

        /* Now that we know what we're dealing with, convert to server encoding */
        newstr = pg_any_to_server(str, nbytes, encoding);

        if newstr != str {
            pfree(result.cast());
            result = cstring_to_text(newstr) as *mut xmltype;
            pfree(newstr.cast());
        }

        PointerGetDatum(result)
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xml_send(fcinfo: FunctionCallInfo) -> Datum {
    let x: *mut xmltype = PG_GETARG_XML_P(fcinfo, 0);
    let outval: *mut c_char;
    let mut buf = core::mem::MaybeUninit::<StringInfoData>::uninit();

    /*
     * xml_out_internal doesn't convert the encoding, it just prints the right
     * declaration. pq_sendtext will do the conversion.
     */
    outval = xml_out_internal(x, pg_get_client_encoding() as pg_enc);

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendtext(buf.as_mut_ptr(), outval, strlen(outval) as c_int);
    pfree(outval.cast());
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[cfg(USE_LIBXML)]
unsafe fn appendStringInfoText(str: StringInfo, t: *const text) {
    appendBinaryStringInfo(str, VARDATA_ANY(t).cast(), VARSIZE_ANY_EXHDR(t) as c_int);
}

unsafe fn stringinfo_to_xmltype(buf: StringInfo) -> *mut xmltype {
    cstring_to_text_with_len((*buf).data, (*buf).len) as *mut xmltype
}

unsafe fn cstring_to_xmltype(string: *const c_char) -> *mut xmltype {
    cstring_to_text(string) as *mut xmltype
}

#[cfg(USE_LIBXML)]
unsafe fn xmlBuffer_to_xmltype(buf: xmlBufferPtr) -> *mut xmltype {
    cstring_to_text_with_len(xmlBufferContent(buf) as *const c_char, xmlBufferLength(buf))
        as *mut xmltype
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlcomment(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xmlcomment);
    #[cfg(USE_LIBXML)]
    {
        let arg: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let argdata: *mut c_char = VARDATA_ANY(arg);
        let len: c_int = VARSIZE_ANY_EXHDR(arg) as c_int;
        let mut buf = MaybeUninit::<StringInfoData>::uninit();
        let mut i: c_int;

        /* check for "--" in string or "-" at the end */
        i = 1;
        while i < len {
            if *argdata.offset(i as isize) == b'-' as c_char
                && *argdata.offset((i - 1) as isize) == b'-' as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_XML_COMMENT),
                    errmsg!("invalid XML comment")
                );
            }
            i += 1;
        }
        if len > 0 && *argdata.offset((len - 1) as isize) == b'-' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_XML_COMMENT),
                errmsg!("invalid XML comment")
            );
        }

        initStringInfo(buf.as_mut_ptr());
        appendStringInfoString(buf.as_mut_ptr(), c"<!--".as_ptr());
        appendStringInfoText(buf.as_mut_ptr(), arg);
        appendStringInfoString(buf.as_mut_ptr(), c"-->".as_ptr());

        PointerGetDatum(stringinfo_to_xmltype(buf.as_mut_ptr()))
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    }
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmltext(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xmltext);
    #[cfg(USE_LIBXML)]
    {
        let arg: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        /* assigned in the PG_TRY body and read after it: see RULES.md, section 7 */
        let mut result: *mut text = null_mut();
        let mut xmlbuf: *mut xmlChar = null_mut();
        let xmlerrcxt: *mut PgXmlErrorContext;

        /* First we gotta spin up some error handling. */
        xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_ALL).cast::<PgXmlErrorContext>();

        let mut pg_try = PG_TRY(|| {
            xmlbuf = xmlEncodeSpecialChars(null(), xml_text2xmlChar(arg));

            if xmlbuf.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlChar".as_ptr(),
                );
            }

            result = cstring_to_text_with_len(xmlbuf as *const c_char, xmlStrlen(xmlbuf));
        });
        if PG_CATCH(&mut pg_try) {
            if !xmlbuf.is_null() {
                xmlFree(xmlbuf);
            }

            pg_xml_done(xmlerrcxt.cast(), true);
            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        xmlFree(xmlbuf);
        pg_xml_done(xmlerrcxt.cast(), false);

        PointerGetDatum(result)
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    } /* not USE_LIBXML */
}

/*
 * TODO: xmlconcat needs to merge the notations and unparsed entities
 * of the argument values.  Not very important in practice, though.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlconcat(args: *mut List) -> *mut xmltype {
    pg_func!(xmlconcat);
    #[cfg(USE_LIBXML)]
    {
        let mut global_standalone: c_int = 1;
        let mut global_version: *mut xmlChar = null_mut();
        let mut global_version_no_value: bool = false;
        let mut buf = MaybeUninit::<StringInfoData>::uninit();
        let mut v: *mut ListCell;

        initStringInfo(buf.as_mut_ptr());
        foreach!(v, args, {
            let x: *mut xmltype = DatumGetXmlP(PointerGetDatum(*lfirst(v)));
            let mut len: usize;
            let mut version: *mut xmlChar = null_mut();
            let mut standalone: c_int = 0;
            let str: *mut c_char;

            /*
             * The C subtracts in size_t (VARSIZE(x) is a Size); this subtracts
             * in uint32.  The two agree for every valid varlena, whose size is at
             * least VARHDRSZ.
             */
            len = (VARSIZE(x) as uint32).wrapping_sub(VARHDRSZ as uint32) as usize;
            str = text_to_cstring(x as *mut text);

            parse_xml_decl(
                str as *mut xmlChar,
                &raw mut len,
                &raw mut version,
                null_mut(),
                &raw mut standalone,
            );

            if standalone == 0 && global_standalone == 1 {
                global_standalone = 0;
            }
            if standalone < 0 {
                global_standalone = -1;
            }

            if version.is_null() {
                global_version_no_value = true;
            } else if global_version.is_null() {
                global_version = version;
            } else if xmlStrcmp(version, global_version) != 0 {
                global_version_no_value = true;
            }

            appendStringInfoString(buf.as_mut_ptr(), str.add(len));
            pfree(str.cast());
        });

        if !global_version_no_value || global_standalone >= 0 {
            let mut buf2 = MaybeUninit::<StringInfoData>::uninit();

            initStringInfo(buf2.as_mut_ptr());

            print_xml_decl(
                buf2.as_mut_ptr(),
                if !global_version_no_value {
                    global_version
                } else {
                    null_mut()
                },
                0,
                global_standalone,
            );

            appendBinaryStringInfo(
                buf2.as_mut_ptr(),
                (*buf.as_ptr()).data.cast(),
                (*buf.as_ptr()).len,
            );
            buf = buf2;
        }

        stringinfo_to_xmltype(buf.as_mut_ptr())
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return NULL; */
    }
}

/*
 * XMLAGG support
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xmlconcat2(fcinfo: FunctionCallInfo) -> Datum {
    if PG_ARGISNULL(fcinfo, 0) {
        if PG_ARGISNULL(fcinfo, 1) {
            PG_RETURN_NULL!(fcinfo);
        } else {
            PointerGetDatum(PG_GETARG_XML_P(fcinfo, 1))
        }
    } else if PG_ARGISNULL(fcinfo, 1) {
        PointerGetDatum(PG_GETARG_XML_P(fcinfo, 0))
    } else {
        PointerGetDatum(xmlconcat(list_make2(
            PG_GETARG_XML_P(fcinfo, 0),
            PG_GETARG_XML_P(fcinfo, 1),
        )))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texttoxml(fcinfo: FunctionCallInfo) -> Datum {
    let data: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

    PointerGetDatum(xmlparse(
        data,
        xmloption as XmlOptionType,
        true,
        (*fcinfo).context,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xmltotext(fcinfo: FunctionCallInfo) -> Datum {
    let data: *mut xmltype = PG_GETARG_XML_P(fcinfo, 0);

    /* It's actually binary compatible. */
    PointerGetDatum(data as *mut text)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xmltotext_with_options(
    data: *mut xmltype,
    xmloption_arg: XmlOptionType,
    indent: bool,
) -> *mut text {
    pg_func!(xmltotext_with_options);
    /*
     * The locals the PG_TRY body below assigns and the handler or the code
     * after it reads have initializers (RULES.md, section 7); in the C,
     * result has none, and parsed_xmloptiontype and content_nodes are
     * assigned by xml_parse.
     */
    #[cfg(USE_LIBXML)]
    let mut result: *mut text = null_mut();
    #[cfg(USE_LIBXML)]
    let doc: xmlDocPtr;
    #[cfg(USE_LIBXML)]
    let mut parsed_xmloptiontype: XmlOptionType = 0;
    #[cfg(USE_LIBXML)]
    let mut content_nodes: xmlNodePtr = null_mut();
    #[cfg(USE_LIBXML)]
    let mut buf: xmlBufferPtr = null_mut();
    #[cfg(USE_LIBXML)]
    let mut ctxt: xmlSaveCtxtPtr = null_mut();
    /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
    #[cfg(USE_LIBXML)]
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };
    #[cfg(USE_LIBXML)]
    let mut xmlerrcxt: *mut PgXmlErrorContext = null_mut();

    if xmloption_arg != XMLOPTION_DOCUMENT && !indent {
        /*
         * We don't actually need to do anything, so just return the
         * binary-compatible input.  For backwards-compatibility reasons,
         * allow such cases to succeed even without USE_LIBXML.
         */
        return data as *mut text;
    }

    #[cfg(USE_LIBXML)]
    {
        /*
         * Parse the input according to the xmloption.
         *
         * preserve_whitespace is set to false in case we are indenting, otherwise
         * libxml2 will fail to indent elements that have whitespace between them.
         */
        doc = xml_parse(
            data,
            xmloption_arg,
            !indent,
            GetDatabaseEncoding(),
            &raw mut parsed_xmloptiontype,
            &raw mut content_nodes,
            (&raw mut escontext).cast::<Node>(),
        );
        if doc.is_null() || escontext.error_occurred {
            if !doc.is_null() {
                xmlFreeDoc(doc);
            }
            /* A soft error must be failure to conform to XMLOPTION_DOCUMENT */
            ereport!(
                ERROR,
                errcode(ERRCODE_NOT_AN_XML_DOCUMENT),
                errmsg!("not an XML document")
            );
        }

        /* If we weren't asked to indent, we're done. */
        if !indent {
            xmlFreeDoc(doc);
            return data as *mut text;
        }

        /*
         * Otherwise, we gotta spin up some error handling.  Unlike most other
         * routines in this module, we already have a libxml "doc" structure to
         * free, so we need to call pg_xml_init() inside the PG_TRY and be
         * prepared for it to fail (typically due to palloc OOM).
         */
        let mut pg_try = PG_TRY(|| {
            let mut decl_len: usize = 0;
            let close_result: c_int;

            xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_ALL).cast::<PgXmlErrorContext>();

            /* The serialized data will go into this buffer. */
            buf = xmlBufferCreate();

            if buf.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlBuffer".as_ptr(),
                );
            }

            /* Detect whether there's an XML declaration */
            parse_xml_decl(
                xml_text2xmlChar(data),
                &raw mut decl_len,
                null_mut(),
                null_mut(),
                null_mut(),
            );

            /*
             * Emit declaration only if the input had one.  Note: some versions of
             * xmlSaveToBuffer leak memory if a non-null encoding argument is
             * passed, so don't do that.  We don't want any encoding conversion
             * anyway.
             */
            if decl_len == 0 {
                ctxt = xmlSaveToBuffer(buf, null(), (XML_SAVE_NO_DECL | XML_SAVE_FORMAT) as c_int);
            } else {
                ctxt = xmlSaveToBuffer(buf, null(), XML_SAVE_FORMAT as c_int);
            }

            if ctxt.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlSaveCtxt".as_ptr(),
                );
            }

            if parsed_xmloptiontype == XMLOPTION_DOCUMENT {
                /* If it's a document, saving is easy. */
                if xmlSaveDoc(ctxt, doc) == -1 || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_OUT_OF_MEMORY,
                        c"could not save document to xmlBuffer".as_ptr(),
                    );
                }
            } else if !content_nodes.is_null() {
                /*
                 * Deal with the case where we have non-singly-rooted XML.
                 * libxml's dump functions don't work well for that without help.
                 * We build a fake root node that serves as a container for the
                 * content nodes, and then iterate over the nodes.
                 */
                let root: xmlNodePtr;
                let oldroot: xmlNodePtr;
                let newline: xmlNodePtr;

                root = xmlNewNode(null_mut(), c"content-root".as_ptr() as *const xmlChar);
                if root.is_null() || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_OUT_OF_MEMORY,
                        c"could not allocate xml node".as_ptr(),
                    );
                }

                /*
                 * This attaches root to doc, so we need not free it separately...
                 * but instead, we have to free the old root if there was one.
                 */
                oldroot = xmlDocSetRootElement(doc, root);
                if !oldroot.is_null() {
                    xmlFreeNode(oldroot);
                }

                if xmlAddChildList(root, content_nodes).is_null() || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_INTERNAL_ERROR,
                        c"could not append xml node list".as_ptr(),
                    );
                }

                /*
                 * We use this node to insert newlines in the dump.  Note: in at
                 * least some libxml versions, xmlNewDocText would not attach the
                 * node to the document even if we passed it.  Therefore, manage
                 * freeing of this node manually, and pass NULL here to make sure
                 * there's not a dangling link.
                 */
                newline = xmlNewDocText(null(), c"\n".as_ptr() as *const xmlChar);
                if newline.is_null() || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_OUT_OF_MEMORY,
                        c"could not allocate xml node".as_ptr(),
                    );
                }

                let mut node: xmlNodePtr = (*root).children;
                while !node.is_null() {
                    /* insert newlines between nodes */
                    if (*node).type_ != XML_TEXT_NODE && !(*node).prev.is_null() {
                        if xmlSaveTree(ctxt, newline) == -1 || (*xmlerrcxt).err_occurred {
                            xmlFreeNode(newline);
                            xml_ereport(
                                xmlerrcxt.cast(),
                                ERROR,
                                ERRCODE_OUT_OF_MEMORY,
                                c"could not save newline to xmlBuffer".as_ptr(),
                            );
                        }
                    }

                    if xmlSaveTree(ctxt, node) == -1 || (*xmlerrcxt).err_occurred {
                        xmlFreeNode(newline);
                        xml_ereport(
                            xmlerrcxt.cast(),
                            ERROR,
                            ERRCODE_OUT_OF_MEMORY,
                            c"could not save content to xmlBuffer".as_ptr(),
                        );
                    }
                    node = (*node).next;
                }

                xmlFreeNode(newline);
            }

            close_result = xmlSaveClose(ctxt);
            /* xmlSaveClose frees ctxt whether or not it succeeds */
            ctxt = null_mut(); /* don't try to close it again */
            if close_result == -1 || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_INTERNAL_ERROR,
                    c"could not close xmlSaveCtxtPtr".as_ptr(),
                );
            }

            /*
             * xmlDocContentDumpOutput may add a trailing newline, so remove that.
             */
            if xmloption_arg == XMLOPTION_DOCUMENT {
                let str: *const c_char = xmlBufferContent(buf) as *const c_char;
                let mut len: c_int = xmlBufferLength(buf);

                while len > 0
                    && (*str.offset((len - 1) as isize) == b'\n' as c_char
                        || *str.offset((len - 1) as isize) == b'\r' as c_char)
                {
                    len -= 1;
                }

                result = cstring_to_text_with_len(str, len);
            } else {
                result = xmlBuffer_to_xmltype(buf) as *mut text;
            }
        });
        if PG_CATCH(&mut pg_try) {
            if !ctxt.is_null() {
                xmlSaveClose(ctxt);
            }
            if !buf.is_null() {
                xmlBufferFree(buf);
            }
            xmlFreeDoc(doc);

            if !xmlerrcxt.is_null() {
                pg_xml_done(xmlerrcxt.cast(), true);
            }

            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        xmlBufferFree(buf);
        xmlFreeDoc(doc);

        pg_xml_done(xmlerrcxt.cast(), false);

        result
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return NULL; */
    }
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlelement(
    xexpr: *mut XmlExpr,
    named_argvalue: *const Datum,
    named_argnull: *const bool,
    argvalue: *const Datum,
    argnull: *const bool,
) -> *mut xmltype {
    pg_func!(xmlelement);
    #[cfg(USE_LIBXML)]
    {
        /*
         * result, arg and narg are assigned in the PG_TRY body: they have
         * initializers (RULES.md, section 7), which the C's do not.  arg's
         * is overwritten by the first foreach before anything reads it.
         */
        let mut result: *mut xmltype = null_mut();
        let mut named_arg_strings: *mut List;
        let mut arg_strings: *mut List;
        let mut i: c_int;
        #[allow(unused_assignments)]
        let mut arg: *mut ListCell = null_mut();
        let mut narg: *mut ListCell = null_mut();
        let xmlerrcxt: *mut PgXmlErrorContext;
        let mut buf: xmlBufferPtr = null_mut();
        let mut writer: xmlTextWriterPtr = null_mut();

        /*
         * All arguments are already evaluated, and their values are passed in the
         * named_argvalue/named_argnull or argvalue/argnull arrays.  This avoids
         * issues if one of the arguments involves a call to some other function
         * or subsystem that wants to use libxml on its own terms.  We examine the
         * original XmlExpr to identify the numbers and types of the arguments.
         */
        named_arg_strings = NIL;
        i = 0;
        foreach!(arg, (*xexpr).named_args, {
            let e: *mut Expr = *lfirst(arg) as *mut Expr;
            let str: *mut c_char;

            if *named_argnull.offset(i as isize) {
                str = null_mut();
            } else {
                str = map_sql_value_to_xml_value(
                    *named_argvalue.offset(i as isize),
                    exprType(e as *const Node),
                    false,
                );
            }
            named_arg_strings = lappend(named_arg_strings, str.cast());
            i += 1;
        });

        arg_strings = NIL;
        i = 0;
        foreach!(arg, (*xexpr).args, {
            let e: *mut Expr = *lfirst(arg) as *mut Expr;
            let str: *mut c_char;

            /* here we can just forget NULL elements immediately */
            if !*argnull.offset(i as isize) {
                str = map_sql_value_to_xml_value(
                    *argvalue.offset(i as isize),
                    exprType(e as *const Node),
                    true,
                );
                arg_strings = lappend(arg_strings, str.cast());
            }
            i += 1;
        });

        xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_ALL).cast::<PgXmlErrorContext>();

        let mut pg_try = PG_TRY(|| {
            buf = xmlBufferCreate();
            if buf.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlBuffer".as_ptr(),
                );
            }
            writer = xmlNewTextWriterMemory(buf, 0);
            if writer.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlTextWriter".as_ptr(),
                );
            }

            if xmlTextWriterStartElement(writer, (*xexpr).name as *mut xmlChar) < 0
                || (*xmlerrcxt).err_occurred
            {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_INTERNAL_ERROR,
                    c"could not start xml element".as_ptr(),
                );
            }

            forboth!(arg, named_arg_strings, narg, (*xexpr).arg_names, {
                let str: *mut c_char = *lfirst(arg) as *mut c_char;
                let argname: *mut c_char = strVal(*lfirst(narg));

                if !str.is_null() {
                    if xmlTextWriterWriteAttribute(
                        writer,
                        argname as *mut xmlChar,
                        str as *mut xmlChar,
                    ) < 0
                        || (*xmlerrcxt).err_occurred
                    {
                        xml_ereport(
                            xmlerrcxt.cast(),
                            ERROR,
                            ERRCODE_INTERNAL_ERROR,
                            c"could not write xml attribute".as_ptr(),
                        );
                    }
                }
            });

            foreach!(arg, arg_strings, {
                let str: *mut c_char = *lfirst(arg) as *mut c_char;

                if xmlTextWriterWriteRaw(writer, str as *mut xmlChar) < 0
                    || (*xmlerrcxt).err_occurred
                {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_INTERNAL_ERROR,
                        c"could not write raw xml text".as_ptr(),
                    );
                }
            });

            if xmlTextWriterEndElement(writer) < 0 || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_INTERNAL_ERROR,
                    c"could not end xml element".as_ptr(),
                );
            }

            /* we MUST do this now to flush data out to the buffer ... */
            xmlFreeTextWriter(writer);
            writer = null_mut();

            result = xmlBuffer_to_xmltype(buf);
        });
        if PG_CATCH(&mut pg_try) {
            if !writer.is_null() {
                xmlFreeTextWriter(writer);
            }
            if !buf.is_null() {
                xmlBufferFree(buf);
            }

            pg_xml_done(xmlerrcxt.cast(), true);

            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        xmlBufferFree(buf);

        pg_xml_done(xmlerrcxt.cast(), false);

        result
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return NULL; */
    }
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlparse(
    data: *mut text,
    xmloption_arg: XmlOptionType,
    preserve_whitespace: bool,
    escontext: *mut Node,
) -> *mut xmltype {
    pg_func!(xmlparse);
    #[cfg(USE_LIBXML)]
    {
        let doc: xmlDocPtr;

        doc = xml_parse(
            data,
            xmloption_arg,
            preserve_whitespace,
            GetDatabaseEncoding(),
            null_mut(),
            null_mut(),
            escontext,
        );
        if !doc.is_null() {
            xmlFreeDoc(doc);
        }

        if SOFT_ERROR_OCCURRED(escontext) {
            return null_mut();
        }

        data as *mut xmltype
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return NULL; */
    }
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlpi(
    target: *const c_char,
    arg: *mut text,
    arg_is_null: bool,
    result_is_null: *mut bool,
) -> *mut xmltype {
    pg_func!(xmlpi);
    #[cfg(USE_LIBXML)]
    {
        let result: *mut xmltype;
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        if pg_strcasecmp(target, c"xml".as_ptr()) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_XML_PROCESSING_INSTRUCTION),
                errmsg!("invalid XML processing instruction"),
                errdetail!(
                    "XML processing instruction target name cannot be \"%s\".",
                    target
                )
            );
        }

        /*
         * Following the SQL standard, the null check comes after the syntax check
         * above.
         */
        *result_is_null = arg_is_null;
        if *result_is_null {
            return null_mut();
        }

        initStringInfo(buf.as_mut_ptr());

        appendStringInfo!(buf.as_mut_ptr(), "<?%s", target);

        if !arg.is_null() {
            let string: *mut c_char;

            string = text_to_cstring(arg);
            if !strstr(string, c"?>".as_ptr()).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_XML_PROCESSING_INSTRUCTION),
                    errmsg!("invalid XML processing instruction"),
                    errdetail!("XML processing instruction cannot contain \"?>\".")
                );
            }

            appendStringInfoChar(buf.as_mut_ptr(), b' ' as c_char);
            appendStringInfoString(buf.as_mut_ptr(), string.add(strspn(string, c" ".as_ptr())));
            pfree(string.cast());
        }
        appendStringInfoString(buf.as_mut_ptr(), c"?>".as_ptr());

        result = stringinfo_to_xmltype(buf.as_mut_ptr());
        pfree((*buf.as_ptr()).data.cast());
        result
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return NULL; */
    }
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlroot(
    data: *mut xmltype,
    version: *mut text,
    standalone: c_int,
) -> *mut xmltype {
    pg_func!(xmlroot);
    #[cfg(USE_LIBXML)]
    {
        let str: *mut c_char;
        let mut len: usize;
        let mut orig_version: *mut xmlChar = null_mut();
        let mut orig_standalone: c_int = 0;
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        /*
         * The C subtracts in size_t (VARSIZE(data) is a Size); this subtracts
         * in uint32.  The two agree for every valid varlena, whose size is at
         * least VARHDRSZ.
         */
        len = (VARSIZE(data) as uint32).wrapping_sub(VARHDRSZ as uint32) as usize;
        str = text_to_cstring(data as *mut text);

        parse_xml_decl(
            str as *mut xmlChar,
            &raw mut len,
            &raw mut orig_version,
            null_mut(),
            &raw mut orig_standalone,
        );

        if !version.is_null() {
            orig_version = xml_text2xmlChar(version);
        } else {
            orig_version = null_mut();
        }

        /*
         * standalone is an int; the enumerators are int constants in C.
         * Converting the int to the enum's unsigned type keeps every value
         * distinct, so the cases match exactly the values they match in C.
         */
        match standalone as XmlStandaloneType {
            XML_STANDALONE_YES => {
                orig_standalone = 1;
            }
            XML_STANDALONE_NO => {
                orig_standalone = 0;
            }
            XML_STANDALONE_NO_VALUE => {
                orig_standalone = -1;
            }
            XML_STANDALONE_OMITTED => { /* leave original value */ }
            _ => {}
        }

        initStringInfo(buf.as_mut_ptr());
        print_xml_decl(buf.as_mut_ptr(), orig_version, 0, orig_standalone);
        appendStringInfoString(buf.as_mut_ptr(), str.add(len));

        stringinfo_to_xmltype(buf.as_mut_ptr())
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return NULL; */
    }
}

/*
 * Validate document (given as string) against DTD (given as external link)
 *
 * This has been removed because it is a security hole: unprivileged users
 * should not be able to use Postgres to fetch arbitrary external files,
 * which unfortunately is exactly what libxml is willing to do with the DTD
 * parameter.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn xmlvalidate(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xmlvalidate);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("xmlvalidate is not implemented")
    );
    /* return 0; */
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xml_is_document(arg: *mut xmltype) -> bool {
    pg_func!(xml_is_document);
    #[cfg(USE_LIBXML)]
    {
        let doc: xmlDocPtr;
        /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };

        /*
         * We'll report "true" if no soft error is reported by xml_parse().
         */
        doc = xml_parse(
            arg as *mut text,
            XMLOPTION_DOCUMENT,
            true,
            GetDatabaseEncoding(),
            null_mut(),
            null_mut(),
            (&raw mut escontext).cast::<Node>(),
        );
        if !doc.is_null() {
            xmlFreeDoc(doc);
        }

        !escontext.error_occurred
    }
    #[cfg(not(USE_LIBXML))]
    {
        /* not USE_LIBXML */
        NO_XML_SUPPORT!();
        /* return false; */
    } /* not USE_LIBXML */
}

/* #ifdef USE_LIBXML */

/*
 * pg_xml_init_library --- set up for use of libxml
 *
 * This should be called by each function that is about to use libxml
 * facilities but doesn't require error handling.  It initializes libxml
 * and verifies compatibility with the loaded libxml version.  These are
 * once-per-session activities.
 *
 * TODO: xmlChar is utf8-char, make proper tuning (initdb with enc!=utf8 and
 * check)
 */
#[cfg(USE_LIBXML)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xml_init_library() {
    static mut first_time: bool = true;

    if first_time {
        /* Stuff we need do only once per session */

        /*
         * Currently, we have no pure UTF-8 support for internals -- check if
         * we can work.
         */
        /*
         * if (sizeof(char) != sizeof(xmlChar))
         *     ereport(ERROR,
         *             (errmsg("could not initialize XML library"),
         *              errdetail("libxml2 has incompatible char type: sizeof(char)=%zu, sizeof(xmlChar)=%zu.",
         *                        sizeof(char), sizeof(xmlChar))));
         *
         * Both sizes are known when compiling, so this is checked then.
         */
        const _: () = assert!(
            size_of::<c_char>() == size_of::<xmlChar>(),
            "libxml2 has incompatible char type"
        );

        /* #ifdef USE_LIBXMLCONTEXT */
        /* Set up libxml's memory allocation our way */
        #[cfg(USE_LIBXMLCONTEXT)]
        xml_memory_init();
        /* #endif */

        /* Check library compatibility */
        LIBXML_TEST_VERSION();

        first_time = false;
    }
}

/*
 * pg_xml_init --- set up for use of libxml and register an error handler
 *
 * This should be called by each function that is about to use libxml
 * facilities and requires error handling.  It initializes libxml with
 * pg_xml_init_library() and establishes our libxml error handler.
 *
 * strictness determines which errors are reported and which are ignored.
 *
 * Calls to this function MUST be followed by a PG_TRY block that guarantees
 * that pg_xml_done() is called during either normal or error exit.
 *
 * This is exported for use by contrib/xml2, as well as other code that might
 * wish to share use of this module's libxml error handler.
 */
#[cfg(USE_LIBXML)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xml_init(
    strictness: PgXmlStrictness,
) -> *mut pg_sys::PgXmlErrorContext {
    pg_func!(pg_xml_init);
    let errcxt: *mut PgXmlErrorContext;
    let new_errcxt: *mut c_void;

    /* Do one-time setup if needed */
    pg_xml_init_library();

    /* Create error handling context structure */
    errcxt = palloc_object::<PgXmlErrorContext>();
    (*errcxt).magic = ERRCXT_MAGIC;
    (*errcxt).strictness = strictness;
    (*errcxt).err_occurred = false;
    initStringInfo(&raw mut (*errcxt).err_buf);

    /*
     * Save original error handler and install ours. libxml originally didn't
     * distinguish between the contexts for generic and for structured error
     * handlers.  If we're using an old libxml version, we must thus save the
     * generic error context, even though we're using a structured error
     * handler.
     */
    (*errcxt).saved_errfunc = xmlStructuredError();

    if HAVE_XMLSTRUCTUREDERRORCONTEXT {
        (*errcxt).saved_errcxt = xmlStructuredErrorContext();
    } else {
        (*errcxt).saved_errcxt = xmlGenericErrorContext();
    }

    xmlSetStructuredErrorFunc(errcxt.cast::<c_void>(), Some(xml_errorHandler));

    /*
     * Verify that xmlSetStructuredErrorFunc set the context variable we
     * expected it to.  If not, the error context pointer we just saved is not
     * the correct thing to restore, and since that leaves us without a way to
     * restore the context in pg_xml_done, we must fail.
     *
     * The only known situation in which this test fails is if we compile with
     * headers from a libxml2 that doesn't track the structured error context
     * separately (< 2.7.4), but at runtime use a version that does, or vice
     * versa.  The libxml2 authors did not treat that change as constituting
     * an ABI break, so the LIBXML_TEST_VERSION test in pg_xml_init_library
     * fails to protect us from this.
     */

    if HAVE_XMLSTRUCTUREDERRORCONTEXT {
        new_errcxt = xmlStructuredErrorContext();
    } else {
        new_errcxt = xmlGenericErrorContext();
    }

    if new_errcxt != errcxt.cast::<c_void>() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("could not set up XML error handler"),
            errhint!(
                "This probably indicates that the version of libxml2 being used is not compatible with the libxml2 header files that PostgreSQL was built with."
            )
        );
    }

    /*
     * Also, install an entity loader to prevent unwanted fetches of external
     * files and URLs.
     */
    (*errcxt).saved_entityfunc = xmlGetExternalEntityLoader();
    xmlSetExternalEntityLoader(Some(xmlPgEntityLoader));

    errcxt.cast::<pg_sys::PgXmlErrorContext>()
}

/*
 * pg_xml_done --- restore previous libxml error handling
 *
 * Resets libxml's global error-handling state to what it was before
 * pg_xml_init() was called.
 *
 * This routine verifies that all pending errors have been dealt with
 * (in assert-enabled builds, anyway).
 */
#[cfg(USE_LIBXML)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xml_done(errcxt: *mut pg_sys::PgXmlErrorContext, isError: bool) {
    pg_func!(pg_xml_done);
    let errcxt: *mut PgXmlErrorContext = errcxt.cast::<PgXmlErrorContext>();
    let cur_errcxt: *mut c_void;

    /* An assert seems like enough protection here */
    Assert!((*errcxt).magic == ERRCXT_MAGIC);

    /*
     * In a normal exit, there should be no un-handled libxml errors.  But we
     * shouldn't try to enforce this during error recovery, since the longjmp
     * could have been thrown before xml_ereport had a chance to run.
     */
    Assert!(!(*errcxt).err_occurred || isError);

    /*
     * Check that libxml's global state is correct, warn if not.  This is a
     * real test and not an Assert because it has a higher probability of
     * happening.
     */
    if HAVE_XMLSTRUCTUREDERRORCONTEXT {
        cur_errcxt = xmlStructuredErrorContext();
    } else {
        cur_errcxt = xmlGenericErrorContext();
    }

    if cur_errcxt != errcxt.cast::<c_void>() {
        elog!(
            WARNING,
            "libxml error handling state is out of sync with xml.c"
        );
    }

    /* Restore the saved handlers */
    xmlSetStructuredErrorFunc((*errcxt).saved_errcxt, (*errcxt).saved_errfunc);
    xmlSetExternalEntityLoader((*errcxt).saved_entityfunc);

    /*
     * Mark the struct as invalid, just in case somebody somehow manages to
     * call xml_errorHandler or xml_ereport with it.
     */
    (*errcxt).magic = 0;

    /* Release memory */
    pfree((*errcxt).err_buf.data.cast());
    pfree(errcxt.cast());
}

/*
 * pg_xml_error_occurred() --- test the error flag
 */
#[cfg(USE_LIBXML)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_xml_error_occurred(errcxt: *mut pg_sys::PgXmlErrorContext) -> bool {
    let errcxt: *mut PgXmlErrorContext = errcxt.cast::<PgXmlErrorContext>();

    (*errcxt).err_occurred
}

/*
 * SQL/XML allows storing "XML documents" or "XML content".  "XML
 * documents" are specified by the XML specification and are parsed
 * easily by libxml.  "XML content" is specified by SQL/XML as the
 * production "XMLDecl? content".  But libxml can only parse the
 * "content" part, so we have to parse the XML declaration ourselves
 * to complete this.
 */

/*
 * #define CHECK_XML_SPACE(p) \
 *     do { \
 *         if (!xmlIsBlank_ch(*(p))) \
 *             return XML_ERR_SPACE_REQUIRED; \
 *     } while (0)
 *
 * A macro: it returns from the function it is used in.  *(p) is an
 * xmlChar, promoted to int.
 */
#[cfg(USE_LIBXML)]
macro_rules! CHECK_XML_SPACE {
    ($p:expr) => {
        if xmlIsBlank_ch(*($p) as c_int) == 0 {
            return XML_ERR_SPACE_REQUIRED as c_int;
        }
    };
}

/*
 * #define SKIP_XML_SPACE(p) \
 *     while (xmlIsBlank_ch(*(p))) (p)++
 *
 * The macro advances the variable it is given, so the function takes a
 * pointer to it: SKIP_XML_SPACE(p) is SKIP_XML_SPACE(&raw mut p).
 */
#[cfg(USE_LIBXML)]
#[allow(non_snake_case)]
unsafe fn SKIP_XML_SPACE(p: *mut *const xmlChar) {
    while xmlIsBlank_ch(**p as c_int) != 0 {
        *p = (*p).add(1);
    }
}

/* Letter | Digit | '.' | '-' | '_' | ':' | CombiningChar | Extender */
/* Beware of multiple evaluations of argument! */
/*
 * #define PG_XMLISNAMECHAR(c) \
 *     (xmlIsBaseChar_ch(c) || xmlIsIdeographicQ(c) \
 *             || xmlIsDigit_ch(c) \
 *             || c == '.' || c == '-' || c == '_' || c == ':' \
 *             || xmlIsCombiningQ(c) \
 *             || xmlIsExtender_ch(c))
 *
 * Its one use applies it to an int.
 */
#[cfg(USE_LIBXML)]
#[allow(non_snake_case)]
unsafe fn PG_XMLISNAMECHAR(c: c_int) -> c_int {
    (xmlIsBaseChar_ch(c) != 0
        || xmlIsIdeographicQ(c) != 0
        || xmlIsDigit_ch(c) != 0
        || c == b'.' as c_int
        || c == b'-' as c_int
        || c == b'_' as c_int
        || c == b':' as c_int
        || xmlIsCombiningQ(c) != 0
        || xmlIsExtender_ch(c) != 0) as c_int
}

/* pnstrdup, but deal with xmlChar not char; len is measured in xmlChars */
#[cfg(USE_LIBXML)]
unsafe fn xml_pnstrdup(str: *const xmlChar, len: usize) -> *mut xmlChar {
    let result: *mut xmlChar;

    result = palloc(len.wrapping_add(1).wrapping_mul(size_of::<xmlChar>())) as *mut xmlChar;
    memcpy(
        result.cast(),
        str.cast(),
        len.wrapping_mul(size_of::<xmlChar>()),
    );
    *result.add(len) = 0;
    result
}

/* Ditto, except input is char* */
#[cfg(USE_LIBXML)]
unsafe fn pg_xmlCharStrndup(str: *const c_char, len: usize) -> *mut xmlChar {
    let result: *mut xmlChar;

    result = palloc(len.wrapping_add(1).wrapping_mul(size_of::<xmlChar>())) as *mut xmlChar;
    memcpy(result.cast(), str.cast(), len);
    *result.add(len) = b'\0';

    result
}

/*
 * Copy xmlChar string to PostgreSQL-owned memory, freeing the input.
 *
 * The input xmlChar is freed regardless of success of the copy.
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_pstrdup_and_free(str: *mut xmlChar) -> *mut c_char {
    /* assigned in the PG_TRY body: an initializer, which the C's lacks */
    let mut result: *mut c_char = null_mut();

    if !str.is_null() {
        let mut pg_try = PG_TRY(|| {
            result = pstrdup(str as *mut c_char);
        });
        PG_FINALLY(&mut pg_try);
        {
            xmlFree(str);
        }
        PG_END_TRY(pg_try);
    } else {
        result = null_mut();
    }

    result
}

/*
 * str is the null-terminated input string.  Remaining arguments are
 * output arguments; each can be NULL if value is not wanted.
 * version and encoding are returned as locally-palloc'd strings.
 * Result is 0 if OK, an error code if not.
 */
#[cfg(USE_LIBXML)]
unsafe fn parse_xml_decl(
    str: *const xmlChar,
    lenp: *mut usize,
    version: *mut *mut xmlChar,
    encoding: *mut *mut xmlChar,
    standalone: *mut c_int,
) -> c_int {
    let mut p: *const xmlChar;
    let mut save_p: *const xmlChar;
    let len: usize;
    let utf8char: c_int;
    let mut utf8len: c_int;

    /*
     * Only initialize libxml.  We don't need error handling here, but we do
     * need to make sure libxml is initialized before calling any of its
     * functions.  Note that this is safe (and a no-op) if caller has already
     * done pg_xml_init().
     */
    pg_xml_init_library();

    /* Initialize output arguments to "not present" */
    if !version.is_null() {
        *version = null_mut();
    }
    if !encoding.is_null() {
        *encoding = null_mut();
    }
    if !standalone.is_null() {
        *standalone = -1;
    }

    p = str;

    /* the C's "goto finished" is a break out of this block */
    'finished: {
        if xmlStrncmp(p, c"<?xml".as_ptr() as *const xmlChar, 5) != 0 {
            break 'finished;
        }

        /*
         * If next char is a name char, it's a PI like <?xml-stylesheet ...?>
         * rather than an XMLDecl, so we have done what we came to do and found no
         * XMLDecl.
         *
         * We need an input length value for xmlGetUTF8Char, but there's no need
         * to count the whole document size, so use strnlen not strlen.
         */
        utf8len = strnlen(p.add(5) as *const c_char, MAX_MULTIBYTE_CHAR_LEN as usize) as c_int;
        utf8char = xmlGetUTF8Char(p.add(5), &raw mut utf8len);
        if PG_XMLISNAMECHAR(utf8char) != 0 {
            break 'finished;
        }

        p = p.add(5);

        /* version */
        CHECK_XML_SPACE!(p);
        SKIP_XML_SPACE(&raw mut p);
        if xmlStrncmp(p, c"version".as_ptr() as *const xmlChar, 7) != 0 {
            return XML_ERR_VERSION_MISSING as c_int;
        }
        p = p.add(7);
        SKIP_XML_SPACE(&raw mut p);
        if *p != b'=' {
            return XML_ERR_VERSION_MISSING as c_int;
        }
        p = p.add(1);
        SKIP_XML_SPACE(&raw mut p);

        if *p == b'\'' || *p == b'"' {
            let q: *const xmlChar;

            q = xmlStrchr(p.add(1), *p);
            if q.is_null() {
                return XML_ERR_VERSION_MISSING as c_int;
            }

            if !version.is_null() {
                /* q - p - 1 is a ptrdiff_t, at least 0, passed as a size_t */
                *version = xml_pnstrdup(p.add(1), (q.offset_from(p) - 1) as usize);
            }
            p = q.add(1);
        } else {
            return XML_ERR_VERSION_MISSING as c_int;
        }

        /* encoding */
        save_p = p;
        SKIP_XML_SPACE(&raw mut p);
        if xmlStrncmp(p, c"encoding".as_ptr() as *const xmlChar, 8) == 0 {
            CHECK_XML_SPACE!(save_p);
            p = p.add(8);
            SKIP_XML_SPACE(&raw mut p);
            if *p != b'=' {
                return XML_ERR_MISSING_ENCODING as c_int;
            }
            p = p.add(1);
            SKIP_XML_SPACE(&raw mut p);

            if *p == b'\'' || *p == b'"' {
                let q: *const xmlChar;

                q = xmlStrchr(p.add(1), *p);
                if q.is_null() {
                    return XML_ERR_MISSING_ENCODING as c_int;
                }

                if !encoding.is_null() {
                    /* q - p - 1 is a ptrdiff_t, at least 0, passed as a size_t */
                    *encoding = xml_pnstrdup(p.add(1), (q.offset_from(p) - 1) as usize);
                }
                p = q.add(1);
            } else {
                return XML_ERR_MISSING_ENCODING as c_int;
            }
        } else {
            p = save_p;
        }

        /* standalone */
        save_p = p;
        SKIP_XML_SPACE(&raw mut p);
        if xmlStrncmp(p, c"standalone".as_ptr() as *const xmlChar, 10) == 0 {
            CHECK_XML_SPACE!(save_p);
            p = p.add(10);
            SKIP_XML_SPACE(&raw mut p);
            if *p != b'=' {
                return XML_ERR_STANDALONE_VALUE as c_int;
            }
            p = p.add(1);
            SKIP_XML_SPACE(&raw mut p);
            if xmlStrncmp(p, c"'yes'".as_ptr() as *const xmlChar, 5) == 0
                || xmlStrncmp(p, c"\"yes\"".as_ptr() as *const xmlChar, 5) == 0
            {
                if !standalone.is_null() {
                    *standalone = 1;
                }
                p = p.add(5);
            } else if xmlStrncmp(p, c"'no'".as_ptr() as *const xmlChar, 4) == 0
                || xmlStrncmp(p, c"\"no\"".as_ptr() as *const xmlChar, 4) == 0
            {
                if !standalone.is_null() {
                    *standalone = 0;
                }
                p = p.add(4);
            } else {
                return XML_ERR_STANDALONE_VALUE as c_int;
            }
        } else {
            p = save_p;
        }

        SKIP_XML_SPACE(&raw mut p);
        if xmlStrncmp(p, c"?>".as_ptr() as *const xmlChar, 2) != 0 {
            return XML_ERR_XMLDECL_NOT_FINISHED as c_int;
        }
        p = p.add(2);
    }

    /* finished: */
    /* p - str is a ptrdiff_t, at least 0, assigned to a size_t */
    len = p.offset_from(str) as usize;

    p = str;
    while p < str.add(len) {
        if *p as c_int > 127 {
            return XML_ERR_INVALID_CHAR as c_int;
        }
        p = p.add(1);
    }

    if !lenp.is_null() {
        *lenp = len;
    }

    XML_ERR_OK as c_int
}

/*
 * Write an XML declaration.  On output, we adjust the XML declaration
 * as follows.  (These rules are the moral equivalent of the clause
 * "Serialization of an XML value" in the SQL standard.)
 *
 * We try to avoid generating an XML declaration if possible.  This is
 * so that you don't get trivial things like xml '<foo/>' resulting in
 * '<?xml version="1.0"?><foo/>', which would surely be annoying.  We
 * must provide a declaration if the standalone property is specified
 * or if we include an encoding declaration.  If we have a
 * declaration, we must specify a version (XML requires this).
 * Otherwise we only make a declaration if the version is not "1.0",
 * which is the default version specified in SQL:2003.
 */
#[cfg(USE_LIBXML)]
unsafe fn print_xml_decl(
    buf: StringInfo,
    version: *const xmlChar,
    encoding: pg_enc,
    standalone: c_int,
) -> bool {
    if (!version.is_null()
        && strcmp(version as *const c_char, PG_XML_DEFAULT_VERSION.as_ptr()) != 0)
        || (encoding != 0 && encoding != PG_UTF8)
        || standalone != -1
    {
        appendStringInfoString(buf, c"<?xml".as_ptr());

        if !version.is_null() {
            appendStringInfo!(buf, " version=\"%s\"", version as *const c_char);
        } else {
            appendStringInfo!(buf, " version=\"%s\"", PG_XML_DEFAULT_VERSION.as_ptr());
        }

        if encoding != 0 && encoding != PG_UTF8 {
            /*
             * XXX might be useful to convert this to IANA names (ISO-8859-1
             * instead of LATIN1 etc.); needs field experience
             */
            appendStringInfo!(
                buf,
                " encoding=\"%s\"",
                pg_encoding_to_char(encoding as c_int)
            );
        }

        if standalone == 1 {
            appendStringInfoString(buf, c" standalone=\"yes\"".as_ptr());
        } else if standalone == 0 {
            appendStringInfoString(buf, c" standalone=\"no\"".as_ptr());
        }
        appendStringInfoString(buf, c"?>".as_ptr());

        true
    } else {
        false
    }
}

/*
 * Test whether an input that is to be parsed as CONTENT contains a DTD.
 *
 * The SQL/XML:2003 definition of CONTENT ("XMLDecl? content") is not
 * satisfied by a document with a DTD, which is a bit of a wart, as it means
 * the CONTENT type is not a proper superset of DOCUMENT.  SQL/XML:2006 and
 * later fix that, by redefining content with reference to the "more
 * permissive" Document Node of the XQuery/XPath Data Model, such that any
 * DOCUMENT value is indeed also a CONTENT value.  That definition is more
 * useful, as CONTENT becomes usable for parsing input of unknown form (think
 * pg_restore).
 *
 * As used below in parse_xml when parsing for CONTENT, libxml does not give
 * us the 2006+ behavior, but only the 2003; it will choke if the input has
 * a DTD.  But we can provide the 2006+ definition of CONTENT easily enough,
 * by detecting this case first and simply doing the parse as DOCUMENT.
 *
 * A DTD can be found arbitrarily far in, but that would be a contrived case;
 * it will ordinarily start within a few dozen characters.  The only things
 * that can precede it are an XMLDecl (here, the caller will have called
 * parse_xml_decl already), whitespace, comments, and processing instructions.
 * This function need only return true if it sees a valid sequence of such
 * things leading to <!DOCTYPE.  It can simply return false in any other
 * cases, including malformed input; that will mean the input gets parsed as
 * CONTENT as originally planned, with libxml reporting any errors.
 *
 * This is only to be called from xml_parse, when pg_xml_init has already
 * been called.  The input is already in UTF8 encoding.
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_doctype_in_content(str: *const xmlChar) -> bool {
    let mut p: *const xmlChar = str;

    loop {
        let e: *const xmlChar;

        SKIP_XML_SPACE(&raw mut p);
        if *p != b'<' {
            return false;
        }
        p = p.add(1);

        if *p == b'!' {
            p = p.add(1);

            /* if we see <!DOCTYPE, we can return true */
            if xmlStrncmp(p, c"DOCTYPE".as_ptr() as *const xmlChar, 7) == 0 {
                return true;
            }

            /* otherwise, if it's not a comment, fail */
            if xmlStrncmp(p, c"--".as_ptr() as *const xmlChar, 2) != 0 {
                return false;
            }
            /* find end of comment: find -- and a > must follow */
            p = xmlStrstr(p.add(2), c"--".as_ptr() as *const xmlChar);
            if p.is_null() || *p.add(2) != b'>' {
                return false;
            }
            /* advance over comment, and keep scanning */
            p = p.add(3);
            continue;
        }

        /* otherwise, if it's not a PI <?target something?>, fail */
        if *p != b'?' {
            return false;
        }
        p = p.add(1);

        /* find end of PI (the string ?> is forbidden within a PI) */
        e = xmlStrstr(p, c"?>".as_ptr() as *const xmlChar);
        if e.is_null() {
            return false;
        }

        /* advance over PI, keep scanning */
        p = e.add(2);
    }
}

/*
 * Convert a text object to XML internal representation
 *
 * data is the source data (must not be toasted!), encoding is its encoding,
 * and xmloption_arg and preserve_whitespace are options for the
 * transformation.
 *
 * If parsed_xmloptiontype isn't NULL, *parsed_xmloptiontype is set to the
 * XmlOptionType actually used to parse the input (typically the same as
 * xmloption_arg, but a DOCTYPE node in the input can force DOCUMENT mode).
 *
 * If parsed_nodes isn't NULL and we parse in CONTENT mode, the list
 * of parsed nodes from the xmlParseBalancedChunkMemory call will be returned
 * to *parsed_nodes.  (It is caller's responsibility to free that.)
 *
 * Errors normally result in ereport(ERROR), but if escontext is an
 * ErrorSaveContext, then "safe" errors are reported there instead, and the
 * caller must check SOFT_ERROR_OCCURRED() to see whether that happened.
 *
 * Note: it is caller's responsibility to xmlFreeDoc() the result,
 * else a permanent memory leak will ensue!  But note the result could
 * be NULL after a soft error.
 *
 * TODO maybe libxml2's xmlreader is better? (do not construct DOM,
 * yet do not use SAX - see xmlreader.c)
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_parse(
    data: *mut text,
    xmloption_arg: XmlOptionType,
    preserve_whitespace: bool,
    encoding: c_int,
    parsed_xmloptiontype: *mut XmlOptionType,
    parsed_nodes: *mut xmlNodePtr,
    escontext: *mut Node,
) -> xmlDocPtr {
    pg_func!(xml_parse);
    let len: int32;
    let string: *mut xmlChar;
    let utf8string: *mut xmlChar;
    let xmlerrcxt: *mut PgXmlErrorContext;
    /* volatile in the C: written in the PG_TRY body, read after it */
    let mut ctxt: xmlParserCtxtPtr = null_mut();
    let mut doc: xmlDocPtr = null_mut();
    let mut save_keep_blanks: c_int = -1;

    /*
     * This step looks annoyingly redundant, but we must do it to have a
     * null-terminated string in case encoding conversion isn't required.
     */
    len = VARSIZE_ANY_EXHDR(data) as int32; /* will be useful later */
    string = xml_text2xmlChar(data);

    /*
     * If the data isn't UTF8, we must translate before giving it to libxml.
     *
     * XXX ideally, we'd catch any encoding conversion failure and return a
     * soft error.  However, failure to convert to UTF8 should be pretty darn
     * rare, so for now this is left undone.
     */
    utf8string = pg_do_encoding_conversion(string, len, encoding, PG_UTF8 as c_int);

    /* Start up libxml and its parser */
    xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_WELLFORMED).cast::<PgXmlErrorContext>();

    /* Use a TRY block to ensure we clean up correctly */
    let mut pg_try = PG_TRY(|| {
        let mut parse_as_document: bool = false;
        let mut res_code: c_int;
        let mut count: usize = 0;
        let mut version: *mut xmlChar = null_mut();
        let mut standalone: c_int = 0;

        /* the C's "goto fail" is a break out of this block */
        'fail: {
            /* Any errors here are reported as hard ereport's */
            xmlInitParser();

            /* Decide whether to parse as document or content */
            if xmloption_arg == XMLOPTION_DOCUMENT {
                parse_as_document = true;
            } else {
                /* Parse and skip over the XML declaration, if any */
                res_code = parse_xml_decl(
                    utf8string,
                    &raw mut count,
                    &raw mut version,
                    null_mut(),
                    &raw mut standalone,
                );
                if res_code != 0 {
                    errsave!(
                        escontext,
                        errcode(ERRCODE_INVALID_XML_CONTENT),
                        errmsg_internal!("invalid XML content: invalid XML declaration"),
                        errdetail_for_xml_code(res_code)
                    );
                    break 'fail;
                }

                /* Is there a DOCTYPE element? */
                if xml_doctype_in_content(utf8string.add(count)) {
                    parse_as_document = true;
                }
            }

            /* initialize output parameters */
            if !parsed_xmloptiontype.is_null() {
                *parsed_xmloptiontype = if parse_as_document {
                    XMLOPTION_DOCUMENT
                } else {
                    XMLOPTION_CONTENT
                };
            }
            if !parsed_nodes.is_null() {
                *parsed_nodes = null_mut();
            }

            if parse_as_document {
                let options: c_int;

                /* set up parser context used by xmlCtxtReadDoc */
                ctxt = xmlNewParserCtxt();
                if ctxt.is_null() || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_OUT_OF_MEMORY,
                        c"could not allocate parser context".as_ptr(),
                    );
                }

                /*
                 * Select parse options.
                 *
                 * Note that here we try to apply DTD defaults (XML_PARSE_DTDATTR)
                 * according to SQL/XML:2008 GR 10.16.7.d: 'Default values defined
                 * by internal DTD are applied'.  As for external DTDs, we try to
                 * support them too (see SQL/XML:2008 GR 10.16.7.e), but that
                 * doesn't really happen because xmlPgEntityLoader prevents it.
                 */
                options = (XML_PARSE_NOENT
                    | XML_PARSE_DTDATTR
                    | (if preserve_whitespace {
                        0
                    } else {
                        XML_PARSE_NOBLANKS
                    })) as c_int;

                doc = xmlCtxtReadDoc(
                    ctxt,
                    utf8string,
                    null(), /* no URL */
                    c"UTF-8".as_ptr(),
                    options,
                );

                if doc.is_null() || (*xmlerrcxt).err_occurred {
                    /* Use original option to decide which error code to report */
                    if xmloption_arg == XMLOPTION_DOCUMENT {
                        xml_errsave(
                            escontext,
                            xmlerrcxt,
                            ERRCODE_INVALID_XML_DOCUMENT,
                            c"invalid XML document".as_ptr(),
                        );
                    } else {
                        xml_errsave(
                            escontext,
                            xmlerrcxt,
                            ERRCODE_INVALID_XML_CONTENT,
                            c"invalid XML content".as_ptr(),
                        );
                    }
                    break 'fail;
                }
            } else {
                /* set up document that xmlParseBalancedChunkMemory will add to */
                doc = xmlNewDoc(version);
                if doc.is_null() || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_OUT_OF_MEMORY,
                        c"could not allocate XML document".as_ptr(),
                    );
                }

                Assert!((*doc).encoding.is_null());
                (*doc).encoding = xmlStrdup(c"UTF-8".as_ptr() as *const xmlChar);
                if (*doc).encoding.is_null() || (*xmlerrcxt).err_occurred {
                    xml_ereport(
                        xmlerrcxt.cast(),
                        ERROR,
                        ERRCODE_OUT_OF_MEMORY,
                        c"could not allocate XML document".as_ptr(),
                    );
                }
                (*doc).standalone = standalone;

                /* set parse options --- have to do this the ugly way */
                save_keep_blanks = xmlKeepBlanksDefault(if preserve_whitespace { 1 } else { 0 });

                /* allow empty content */
                if *utf8string.add(count) != 0 {
                    res_code = xmlParseBalancedChunkMemory(
                        doc,
                        null_mut(),
                        null_mut(),
                        0,
                        utf8string.add(count),
                        parsed_nodes,
                    );
                    if res_code != 0 || (*xmlerrcxt).err_occurred {
                        xml_errsave(
                            escontext,
                            xmlerrcxt,
                            ERRCODE_INVALID_XML_CONTENT,
                            c"invalid XML content".as_ptr(),
                        );
                        break 'fail;
                    }
                }
            }
        }

        /* fail: */
    });
    if PG_CATCH(&mut pg_try) {
        if save_keep_blanks != -1 {
            xmlKeepBlanksDefault(save_keep_blanks);
        }
        if !doc.is_null() {
            xmlFreeDoc(doc);
        }
        if !ctxt.is_null() {
            xmlFreeParserCtxt(ctxt);
        }

        pg_xml_done(xmlerrcxt.cast(), true);

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    if save_keep_blanks != -1 {
        xmlKeepBlanksDefault(save_keep_blanks);
    }

    if !ctxt.is_null() {
        xmlFreeParserCtxt(ctxt);
    }

    pg_xml_done(xmlerrcxt.cast(), false);

    doc
}

/*
 * xmlChar<->text conversions
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_text2xmlChar(in_: *mut text) -> *mut xmlChar {
    text_to_cstring(in_) as *mut xmlChar
}

/* #ifdef USE_LIBXMLCONTEXT */

/*
 * Manage the special context used for all libxml allocations (but only
 * in special debug builds; see notes at top of file)
 */
#[cfg(all(USE_LIBXML, USE_LIBXMLCONTEXT))]
unsafe fn xml_memory_init() {
    /* Create memory context if not there already */
    if LibxmlContext.is_null() {
        LibxmlContext = AllocSetContextCreate(
            TopMemoryContext,
            c"Libxml context",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* Re-establish the callbacks even if already set */
    xmlMemSetup(
        Some(xml_pfree),
        Some(xml_palloc),
        Some(xml_repalloc),
        Some(xml_pstrdup),
    );
}

/*
 * Wrappers for memory management functions
 */
/* these are passed to libxml2 by xml_memory_init(), hence the C ABI */
#[cfg(all(USE_LIBXML, USE_LIBXMLCONTEXT))]
unsafe extern "C" fn xml_palloc(size: usize) -> *mut c_void {
    MemoryContextAlloc(LibxmlContext, size)
}

#[cfg(all(USE_LIBXML, USE_LIBXMLCONTEXT))]
unsafe extern "C" fn xml_repalloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    repalloc(ptr, size)
}

#[cfg(all(USE_LIBXML, USE_LIBXMLCONTEXT))]
unsafe extern "C" fn xml_pfree(ptr: *mut c_void) {
    /* At least some parts of libxml assume xmlFree(NULL) is allowed */
    if !ptr.is_null() {
        pfree(ptr);
    }
}

#[cfg(all(USE_LIBXML, USE_LIBXMLCONTEXT))]
unsafe extern "C" fn xml_pstrdup(string: *const c_char) -> *mut c_char {
    MemoryContextStrdup(LibxmlContext, string)
}
/* #endif							/* USE_LIBXMLCONTEXT */ */

/*
 * xmlPgEntityLoader --- entity loader callback function
 *
 * Silently prevent any external entity URL from being loaded.  We don't want
 * to throw an error, so instead make the entity appear to expand to an empty
 * string.
 *
 * We would prefer to allow loading entities that exist in the system's
 * global XML catalog; but the available libxml2 APIs make that a complex
 * and fragile task.  For now, just shut down all external access.
 */
/* passed to libxml2 by pg_xml_init(), hence the C ABI */
#[cfg(USE_LIBXML)]
#[allow(unused_variables)]
unsafe extern "C" fn xmlPgEntityLoader(
    URL: *const c_char,
    ID: *const c_char,
    ctxt: xmlParserCtxtPtr,
) -> xmlParserInputPtr {
    xmlNewStringInputStream(ctxt, c"".as_ptr() as *const xmlChar)
}

/*
 * xml_ereport --- report an XML-related error
 *
 * The "msg" is the SQL-level message; some can be adopted from the SQL/XML
 * standard.  This function adds libxml's native error message, if any, as
 * detail.
 *
 * This is exported for modules that want to share the core libxml error
 * handler.  Note that pg_xml_init() *must* have been called previously.
 */
#[cfg(USE_LIBXML)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xml_ereport(
    errcxt: *mut pg_sys::PgXmlErrorContext,
    level: c_int,
    sqlcode: c_int,
    msg: *const c_char,
) {
    pg_func!(xml_ereport);
    let errcxt: *mut PgXmlErrorContext = errcxt.cast::<PgXmlErrorContext>();
    let detail: *mut c_char;

    /* Defend against someone passing us a bogus context struct */
    if (*errcxt).magic != ERRCXT_MAGIC {
        elog!(ERROR, "xml_ereport called with invalid PgXmlErrorContext");
    }

    /* Flag that the current libxml error has been reported */
    (*errcxt).err_occurred = false;

    /* Include detail only if we have some text from libxml */
    if (*errcxt).err_buf.len > 0 {
        detail = (*errcxt).err_buf.data;
    } else {
        detail = null_mut();
    }

    ereport!(
        level,
        errcode(sqlcode),
        errmsg_internal!("%s", msg),
        if !detail.is_null() {
            errdetail_internal!("%s", detail)
        } else {
            0
        }
    );
}

/*
 * xml_errsave --- save an XML-related error
 *
 * If escontext is an ErrorSaveContext, error details are saved into it,
 * and control returns normally.
 *
 * Otherwise, the error is thrown, so that this is equivalent to
 * xml_ereport() with level == ERROR.
 *
 * This should be used only for errors that we're sure we do not need
 * a transaction abort to clean up after.
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_errsave(
    escontext: *mut Node,
    errcxt: *mut PgXmlErrorContext,
    sqlcode: c_int,
    msg: *const c_char,
) {
    pg_func!(xml_errsave);
    let detail: *mut c_char;

    /* Defend against someone passing us a bogus context struct */
    if (*errcxt).magic != ERRCXT_MAGIC {
        elog!(ERROR, "xml_errsave called with invalid PgXmlErrorContext");
    }

    /* Flag that the current libxml error has been reported */
    (*errcxt).err_occurred = false;

    /* Include detail only if we have some text from libxml */
    if (*errcxt).err_buf.len > 0 {
        detail = (*errcxt).err_buf.data;
    } else {
        detail = null_mut();
    }

    errsave!(
        escontext,
        errcode(sqlcode),
        errmsg_internal!("%s", msg),
        if !detail.is_null() {
            errdetail_internal!("%s", detail)
        } else {
            0
        }
    );
}

/*
 * Error handler for libxml errors and warnings
 */
/* passed to libxml2 by pg_xml_init(), hence the C ABI */
#[cfg(USE_LIBXML)]
unsafe extern "C" fn xml_errorHandler(data: *mut c_void, error: PgXmlErrorPtr) {
    pg_func!(xml_errorHandler);
    let xmlerrcxt: *mut PgXmlErrorContext = data as *mut PgXmlErrorContext;
    let ctxt: xmlParserCtxtPtr = (*error).ctxt as xmlParserCtxtPtr;
    let input: xmlParserInputPtr = if !ctxt.is_null() {
        (*ctxt).input
    } else {
        null_mut()
    };
    let node: xmlNodePtr = (*error).node as xmlNodePtr;
    let name: *const xmlChar = if !node.is_null() && (*node).type_ == XML_ELEMENT_NODE {
        (*node).name
    } else {
        null()
    };
    let mut domain: c_int = (*error).domain;
    /* error->level is an xmlErrorLevel, whose values are small: an int */
    let mut level: c_int = (*error).level as c_int;
    let mut errorBuf = MaybeUninit::<StringInfoData>::uninit();

    /*
     * Defend against someone passing us a bogus context struct.
     *
     * We force a backend exit if this check fails because longjmp'ing out of
     * libxml would likely render it unsafe to use further.
     */
    if (*xmlerrcxt).magic != ERRCXT_MAGIC {
        elog!(
            FATAL,
            "xml_errorHandler called with invalid PgXmlErrorContext"
        );
    }

    /*----------
     * Older libxml versions report some errors differently.
     * First, some errors were previously reported as coming from the parser
     * domain but are now reported as coming from the namespace domain.
     * Second, some warnings were upgraded to errors.
     * We attempt to compensate for that here.
     *----------
     */
    /*
     * error->code is an int; the enumerators are int constants in C.
     * Converting the int to the enum's unsigned type keeps every value
     * distinct, so the cases match exactly the values they match in C.
     */
    match (*error).code as xmlParserErrors {
        XML_WAR_NS_URI => {
            level = XML_ERR_ERROR as c_int;
            domain = XML_FROM_NAMESPACE as c_int;
        }

        XML_ERR_NS_DECL_ERROR
        | XML_WAR_NS_URI_RELATIVE
        | XML_WAR_NS_COLUMN
        | XML_NS_ERR_XML_NAMESPACE
        | XML_NS_ERR_UNDEFINED_NAMESPACE
        | XML_NS_ERR_QNAME
        | XML_NS_ERR_ATTRIBUTE_REDEFINED
        | XML_NS_ERR_EMPTY => {
            domain = XML_FROM_NAMESPACE as c_int;
        }
        _ => {}
    }

    /* Decide whether to act on the error or not */
    /* domain is an int: converted as error->code is above */
    match domain as xmlErrorDomain {
        XML_FROM_PARSER => {
            /*
             * XML_ERR_NOT_WELL_BALANCED is typically reported after some
             * other, more on-point error.  Furthermore, libxml2 2.13 reports
             * it under a completely different set of rules than prior
             * versions.  To avoid cross-version behavioral differences,
             * suppress it so long as we already logged some error.
             */
            if (*error).code == XML_ERR_NOT_WELL_BALANCED as c_int && (*xmlerrcxt).err_occurred {
                return;
            }
            /* pg_fallthrough: the code of the next cases, duplicated */

            /*
             * Suppress warnings about undeclared entities.  We need to do
             * this to avoid problems due to not loading DTD definitions.
             */
            if (*error).code == XML_WAR_UNDECLARED_ENTITY as c_int {
                return;
            }

            /* Otherwise, accept error regardless of the parsing purpose */
        }

        XML_FROM_NONE | XML_FROM_MEMORY | XML_FROM_IO => {
            /*
             * Suppress warnings about undeclared entities.  We need to do
             * this to avoid problems due to not loading DTD definitions.
             */
            if (*error).code == XML_WAR_UNDECLARED_ENTITY as c_int {
                return;
            }

            /* Otherwise, accept error regardless of the parsing purpose */
        }

        _ => {
            /* Ignore error if only doing well-formedness check */
            if (*xmlerrcxt).strictness == PG_XML_STRICTNESS_WELLFORMED {
                return;
            }
        }
    }

    /* Prepare error message in errorBuf */
    initStringInfo(errorBuf.as_mut_ptr());

    if (*error).line > 0 {
        appendStringInfo!(errorBuf.as_mut_ptr(), "line %d: ", (*error).line);
    }
    if !name.is_null() {
        appendStringInfo!(errorBuf.as_mut_ptr(), "element %s: ", name as *const c_char);
    }
    if !(*error).message.is_null() {
        appendStringInfoString(errorBuf.as_mut_ptr(), (*error).message);
    } else {
        appendStringInfoString(errorBuf.as_mut_ptr(), c"(no message provided)".as_ptr());
    }

    /*
     * Append context information to errorBuf.
     *
     * xmlParserPrintFileContext() uses libxml's "generic" error handler to
     * write the context.  Since we don't want to duplicate libxml
     * functionality here, we set up a generic error handler temporarily.
     *
     * We use appendStringInfo() directly as libxml's generic error handler.
     * This should work because it has essentially the same signature as
     * libxml expects, namely (void *ptr, const char *msg, ...).
     */
    if !input.is_null() {
        let errFuncSaved: xmlGenericErrorFunc = xmlGenericError();
        let errCtxSaved: *mut c_void = xmlGenericErrorContext();

        /*
         * (xmlGenericErrorFunc) appendStringInfo: the address of the C
         * function appendStringInfo itself, converted to the callback's
         * type, as the C does.
         */
        xmlSetGenericErrorFunc(
            errorBuf.as_mut_ptr().cast::<c_void>(),
            Some(core::mem::transmute::<
                unsafe extern "C" fn(StringInfo, *const c_char, ...),
                unsafe extern "C" fn(*mut c_void, *const c_char, ...),
            >(appendStringInfo)),
        );

        /* Add context information to errorBuf */
        appendStringInfoLineSeparator(errorBuf.as_mut_ptr());

        xmlParserPrintFileContext(input);

        /* Restore generic error func */
        xmlSetGenericErrorFunc(errCtxSaved, errFuncSaved);
    }

    /* Get rid of any trailing newlines in errorBuf */
    chopStringInfoNewlines(errorBuf.as_mut_ptr());

    /*
     * Legacy error handling mode.  err_occurred is never set, we just add the
     * message to err_buf.  This mode exists because the xml2 contrib module
     * uses our error-handling infrastructure, but we don't want to change its
     * behaviour since it's deprecated anyway.  This is also why we don't
     * distinguish between notices, warnings and errors here --- the old-style
     * generic error handler wouldn't have done that either.
     */
    if (*xmlerrcxt).strictness == PG_XML_STRICTNESS_LEGACY {
        appendStringInfoLineSeparator(&raw mut (*xmlerrcxt).err_buf);
        appendBinaryStringInfo(
            &raw mut (*xmlerrcxt).err_buf,
            (*errorBuf.as_ptr()).data.cast(),
            (*errorBuf.as_ptr()).len,
        );

        pfree((*errorBuf.as_ptr()).data.cast());
        return;
    }

    /*
     * We don't want to ereport() here because that'd probably leave libxml in
     * an inconsistent state.  Instead, we remember the error and ereport()
     * from xml_ereport().
     *
     * Warnings and notices can be reported immediately since they won't cause
     * a longjmp() out of libxml.
     */
    if level >= XML_ERR_ERROR as c_int {
        appendStringInfoLineSeparator(&raw mut (*xmlerrcxt).err_buf);
        appendBinaryStringInfo(
            &raw mut (*xmlerrcxt).err_buf,
            (*errorBuf.as_ptr()).data.cast(),
            (*errorBuf.as_ptr()).len,
        );

        (*xmlerrcxt).err_occurred = true;
    } else if level >= XML_ERR_WARNING as c_int {
        ereport!(WARNING, errmsg_internal!("%s", (*errorBuf.as_ptr()).data));
    } else {
        ereport!(NOTICE, errmsg_internal!("%s", (*errorBuf.as_ptr()).data));
    }

    pfree((*errorBuf.as_ptr()).data.cast());
}

/*
 * Convert libxml error codes into textual errdetail messages.
 *
 * This should be called within an ereport or errsave invocation,
 * just as errdetail would be.
 *
 * At the moment, we only need to cover those codes that we
 * may raise in this file.
 */
#[cfg(USE_LIBXML)]
unsafe fn errdetail_for_xml_code(code: c_int) -> c_int {
    let det: *const c_char;

    /* code is an int: converted as in xml_errorHandler */
    match code as xmlParserErrors {
        XML_ERR_INVALID_CHAR => {
            det = c"Invalid character value.".as_ptr(); /* gettext_noop */
        }
        XML_ERR_SPACE_REQUIRED => {
            det = c"Space required.".as_ptr(); /* gettext_noop */
        }
        XML_ERR_STANDALONE_VALUE => {
            det = c"standalone accepts only 'yes' or 'no'.".as_ptr(); /* gettext_noop */
        }
        XML_ERR_VERSION_MISSING => {
            det = c"Malformed declaration: missing version.".as_ptr(); /* gettext_noop */
        }
        XML_ERR_MISSING_ENCODING => {
            det = c"Missing encoding in text declaration.".as_ptr(); /* gettext_noop */
        }
        XML_ERR_XMLDECL_NOT_FINISHED => {
            det = c"Parsing XML declaration: '?>' expected.".as_ptr(); /* gettext_noop */
        }
        _ => {
            det = c"Unrecognized libxml error code: %d.".as_ptr(); /* gettext_noop */
        }
    }

    /*
     * The format is chosen above, so errdetail() is called directly:
     * errdetail! takes only a literal.  Only the last has a conversion, a
     * %d, which matches code.
     */
    errdetail(det, code)
}

/*
 * Remove all trailing newlines from a StringInfo string
 */
#[cfg(USE_LIBXML)]
unsafe fn chopStringInfoNewlines(str: StringInfo) {
    while (*str).len > 0 && *(*str).data.offset(((*str).len - 1) as isize) == b'\n' as c_char {
        (*str).len -= 1;
        *(*str).data.offset((*str).len as isize) = b'\0' as c_char;
    }
}

/*
 * Append a newline after removing any existing trailing newlines
 */
#[cfg(USE_LIBXML)]
unsafe fn appendStringInfoLineSeparator(str: StringInfo) {
    chopStringInfoNewlines(str);
    if (*str).len > 0 {
        appendStringInfoChar(str, b'\n' as c_char);
    }
}

/*
 * Convert one char in the current server encoding to a Unicode codepoint.
 */
#[cfg(USE_LIBXML)]
unsafe fn sqlchar_to_unicode(s: *const c_char) -> pg_wchar {
    let utf8string: *mut c_char;
    let mut ret: [pg_wchar; 2] = [0; 2]; /* need space for trailing zero */

    utf8string = pg_server_to_any(s, pg_mblen_cstr(s), PG_UTF8 as c_int);

    pg_encoding_mb2wchar_with_len(
        PG_UTF8 as c_int,
        utf8string,
        ret.as_mut_ptr(),
        pg_encoding_mblen(PG_UTF8 as c_int, utf8string),
    );

    if utf8string.cast_const() != s {
        pfree(utf8string.cast());
    }

    ret[0]
}

#[cfg(USE_LIBXML)]
unsafe fn is_valid_xml_namefirst(c: pg_wchar) -> bool {
    /* (Letter | '_' | ':') */
    xmlIsBaseCharQ(c) != 0
        || xmlIsIdeographicQ(c) != 0
        || c == b'_' as pg_wchar
        || c == b':' as pg_wchar
}

#[cfg(USE_LIBXML)]
unsafe fn is_valid_xml_namechar(c: pg_wchar) -> bool {
    /* Letter | Digit | '.' | '-' | '_' | ':' | CombiningChar | Extender */
    xmlIsBaseCharQ(c) != 0
        || xmlIsIdeographicQ(c) != 0
        || xmlIsDigitQ(c) != 0
        || c == b'.' as pg_wchar
        || c == b'-' as pg_wchar
        || c == b'_' as pg_wchar
        || c == b':' as pg_wchar
        || xmlIsCombiningQ(c) != 0
        || xmlIsExtenderQ(c) != 0
}
/* #endif							/* USE_LIBXML */ */

/*
 * Map SQL identifier to XML name; see SQL/XML:2008 section 9.1.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn map_sql_identifier_to_xml_name(
    ident: *const c_char,
    fully_escaped: bool,
    escape_period: bool,
) -> *mut c_char {
    pg_func!(map_sql_identifier_to_xml_name);
    #[cfg(USE_LIBXML)]
    {
        let mut buf = MaybeUninit::<StringInfoData>::uninit();
        let mut p: *const c_char;

        /*
         * SQL/XML doesn't make use of this case anywhere, so it's probably a
         * mistake.
         */
        Assert!(fully_escaped || !escape_period);

        initStringInfo(buf.as_mut_ptr());

        p = ident;
        while *p != 0 {
            if *p == b':' as c_char && (p == ident || fully_escaped) {
                appendStringInfoString(buf.as_mut_ptr(), c"_x003A_".as_ptr());
            } else if *p == b'_' as c_char && *p.add(1) == b'x' as c_char {
                appendStringInfoString(buf.as_mut_ptr(), c"_x005F_".as_ptr());
            } else if fully_escaped && p == ident && pg_strncasecmp(p, c"xml".as_ptr(), 3) == 0 {
                if *p == b'x' as c_char {
                    appendStringInfoString(buf.as_mut_ptr(), c"_x0078_".as_ptr());
                } else {
                    appendStringInfoString(buf.as_mut_ptr(), c"_x0058_".as_ptr());
                }
            } else if escape_period && *p == b'.' as c_char {
                appendStringInfoString(buf.as_mut_ptr(), c"_x002E_".as_ptr());
            } else {
                let u: pg_wchar = sqlchar_to_unicode(p);

                if if p == ident {
                    !is_valid_xml_namefirst(u)
                } else {
                    !is_valid_xml_namechar(u)
                } {
                    appendStringInfo!(buf.as_mut_ptr(), "_x%04X_", u as c_uint);
                } else {
                    appendBinaryStringInfo(buf.as_mut_ptr(), p.cast(), pg_mblen_cstr(p));
                }
            }
            p = p.offset(pg_mblen_cstr(p) as isize);
        }

        (*buf.as_ptr()).data
    }
    #[cfg(not(USE_LIBXML))]
    {
        /* not USE_LIBXML */
        NO_XML_SUPPORT!();
        /* return NULL; */
    } /* not USE_LIBXML */
}

/*
 * Map XML name to SQL identifier; see SQL/XML:2008 section 9.3.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn map_xml_name_to_sql_identifier(name: *const c_char) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut p: *const c_char;

    initStringInfo(buf.as_mut_ptr());

    p = name;
    while *p != 0 {
        if *p == b'_' as c_char
            && *p.add(1) == b'x' as c_char
            && isxdigit(*p.add(2) as c_uchar as c_int) != 0
            && isxdigit(*p.add(3) as c_uchar as c_int) != 0
            && isxdigit(*p.add(4) as c_uchar as c_int) != 0
            && isxdigit(*p.add(5) as c_uchar as c_int) != 0
            && *p.add(6) == b'_' as c_char
        {
            let mut cbuf: [c_char; MAX_UNICODE_EQUIVALENT_STRING as usize + 1] =
                [0; MAX_UNICODE_EQUIVALENT_STRING as usize + 1];
            let mut u: c_uint = 0;

            sscanf(p.add(2), c"%X".as_ptr(), &raw mut u);
            pg_unicode_to_server(u, cbuf.as_mut_ptr() as *mut c_uchar);
            appendStringInfoString(buf.as_mut_ptr(), cbuf.as_ptr());
            p = p.add(6);
        } else {
            appendBinaryStringInfo(buf.as_mut_ptr(), p.cast(), pg_mblen_cstr(p));
        }
        p = p.offset(pg_mblen_cstr(p) as isize);
    }

    (*buf.as_ptr()).data
}

/*
 * Map SQL value to XML value; see SQL/XML:2008 section 9.8.
 *
 * When xml_escape_strings is true, then certain characters in string
 * values are replaced by entity references (&lt; etc.), as specified
 * in SQL/XML:2008 section 9.8 GR 9) a) iii).   This is normally what is
 * wanted.  The false case is mainly useful when the resulting value
 * is used with xmlTextWriterWriteAttribute() to write out an
 * attribute, because that function does the escaping itself.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn map_sql_value_to_xml_value(
    value: Datum,
    mut type_: Oid,
    xml_escape_strings: bool,
) -> *mut c_char {
    pg_func!(map_sql_value_to_xml_value);
    if type_is_array_domain(type_) {
        let array: *mut ArrayType;
        let elmtype: Oid;
        let mut elmlen: int16 = 0;
        let mut elmbyval: bool = false;
        let mut elmalign: c_char = 0;
        let mut num_elems: c_int = 0;
        let mut elem_values: *mut Datum = null_mut();
        let mut elem_nulls: *mut bool = null_mut();
        let mut buf = MaybeUninit::<StringInfoData>::uninit();
        let mut i: c_int;

        array = DatumGetArrayTypeP(value);
        elmtype = ARR_ELEMTYPE(array);
        get_typlenbyvalalign(
            elmtype,
            &raw mut elmlen,
            &raw mut elmbyval,
            &raw mut elmalign,
        );

        deconstruct_array(
            array,
            elmtype,
            elmlen as c_int,
            elmbyval,
            elmalign,
            &raw mut elem_values,
            &raw mut elem_nulls,
            &raw mut num_elems,
        );

        initStringInfo(buf.as_mut_ptr());

        i = 0;
        while i < num_elems {
            if *elem_nulls.offset(i as isize) {
                i += 1;
                continue;
            }
            appendStringInfoString(buf.as_mut_ptr(), c"<element>".as_ptr());
            appendStringInfoString(
                buf.as_mut_ptr(),
                map_sql_value_to_xml_value(*elem_values.offset(i as isize), elmtype, true),
            );
            appendStringInfoString(buf.as_mut_ptr(), c"</element>".as_ptr());
            i += 1;
        }

        pfree(elem_values.cast());
        pfree(elem_nulls.cast());

        (*buf.as_ptr()).data
    } else {
        let mut typeOut: Oid = 0;
        let mut isvarlena: bool = false;
        let str: *mut c_char;

        /*
         * Flatten domains; the special-case treatments below should apply to,
         * eg, domains over boolean not just boolean.
         */
        type_ = getBaseType(type_);

        /*
         * Special XSD formatting for some data types
         */
        match type_ {
            t if t == BOOLOID as Oid => {
                if DatumGetBool(value) {
                    return c"true".as_ptr() as *mut c_char;
                } else {
                    return c"false".as_ptr() as *mut c_char;
                }
            }

            t if t == DATEOID as Oid => {
                let date: DateADT;
                let mut tm = MaybeUninit::<pg_tm>::uninit();
                let mut buf: [c_char; MAXDATELEN as usize + 1] = [0; MAXDATELEN as usize + 1];

                date = DatumGetDateADT(value);
                /* XSD doesn't support infinite values */
                if DATE_NOT_FINITE(date) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("date out of range"),
                        errdetail!("XML does not support infinite date values.")
                    );
                }
                j2date(
                    date.wrapping_add(POSTGRES_EPOCH_JDATE),
                    &raw mut (*tm.as_mut_ptr()).tm_year,
                    &raw mut (*tm.as_mut_ptr()).tm_mon,
                    &raw mut (*tm.as_mut_ptr()).tm_mday,
                );
                EncodeDateOnly(tm.as_mut_ptr(), USE_XSD_DATES, buf.as_mut_ptr());

                return pstrdup(buf.as_ptr());
            }

            t if t == TIMESTAMPOID as Oid => {
                let timestamp: Timestamp;
                let mut tm = MaybeUninit::<pg_tm>::uninit();
                let mut fsec: fsec_t = 0;
                let mut buf: [c_char; MAXDATELEN as usize + 1] = [0; MAXDATELEN as usize + 1];

                timestamp = DatumGetTimestamp(value);

                /* XSD doesn't support infinite values */
                if TIMESTAMP_NOT_FINITE(timestamp) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("timestamp out of range"),
                        errdetail!("XML does not support infinite timestamp values.")
                    );
                } else if timestamp2tm(
                    timestamp,
                    null_mut(),
                    tm.as_mut_ptr(),
                    &raw mut fsec,
                    null_mut(),
                    null_mut(),
                ) == 0
                {
                    EncodeDateTime(
                        tm.as_mut_ptr(),
                        fsec,
                        false,
                        0,
                        null(),
                        USE_XSD_DATES,
                        buf.as_mut_ptr(),
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("timestamp out of range")
                    );
                }

                return pstrdup(buf.as_ptr());
            }

            t if t == TIMESTAMPTZOID as Oid => {
                let timestamp: TimestampTz;
                let mut tm = MaybeUninit::<pg_tm>::uninit();
                let mut tz: c_int = 0;
                let mut fsec: fsec_t = 0;
                let mut tzn: *const c_char = null();
                let mut buf: [c_char; MAXDATELEN as usize + 1] = [0; MAXDATELEN as usize + 1];

                timestamp = DatumGetTimestamp(value);

                /* XSD doesn't support infinite values */
                if TIMESTAMP_NOT_FINITE(timestamp) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("timestamp out of range"),
                        errdetail!("XML does not support infinite timestamp values.")
                    );
                } else if timestamp2tm(
                    timestamp,
                    &raw mut tz,
                    tm.as_mut_ptr(),
                    &raw mut fsec,
                    &raw mut tzn,
                    null_mut(),
                ) == 0
                {
                    EncodeDateTime(
                        tm.as_mut_ptr(),
                        fsec,
                        true,
                        tz,
                        tzn,
                        USE_XSD_DATES,
                        buf.as_mut_ptr(),
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                        errmsg!("timestamp out of range")
                    );
                }

                return pstrdup(buf.as_ptr());
            }

            /* #ifdef USE_LIBXML */
            #[cfg(USE_LIBXML)]
            t if t == BYTEAOID as Oid => {
                let bstr: *mut bytea = DatumGetByteaPP(value);
                let xmlerrcxt: *mut PgXmlErrorContext;
                /* volatile in the C: written in the PG_TRY body, read after it */
                let mut buf: xmlBufferPtr = null_mut();
                let mut writer: xmlTextWriterPtr = null_mut();
                /* assigned in the PG_TRY body: an initializer, which the C's lacks */
                let mut result: *mut c_char = null_mut();

                xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_ALL).cast::<PgXmlErrorContext>();

                let mut pg_try = PG_TRY(|| {
                    buf = xmlBufferCreate();
                    if buf.is_null() || (*xmlerrcxt).err_occurred {
                        xml_ereport(
                            xmlerrcxt.cast(),
                            ERROR,
                            ERRCODE_OUT_OF_MEMORY,
                            c"could not allocate xmlBuffer".as_ptr(),
                        );
                    }
                    writer = xmlNewTextWriterMemory(buf, 0);
                    if writer.is_null() || (*xmlerrcxt).err_occurred {
                        xml_ereport(
                            xmlerrcxt.cast(),
                            ERROR,
                            ERRCODE_OUT_OF_MEMORY,
                            c"could not allocate xmlTextWriter".as_ptr(),
                        );
                    }

                    /* VARSIZE_ANY_EXHDR() is passed to an int parameter */
                    if xmlbinary == XMLBINARY_BASE64 as c_int {
                        xmlTextWriterWriteBase64(
                            writer,
                            VARDATA_ANY(bstr),
                            0,
                            VARSIZE_ANY_EXHDR(bstr) as c_int,
                        );
                    } else {
                        xmlTextWriterWriteBinHex(
                            writer,
                            VARDATA_ANY(bstr),
                            0,
                            VARSIZE_ANY_EXHDR(bstr) as c_int,
                        );
                    }

                    /* we MUST do this now to flush data out to the buffer */
                    xmlFreeTextWriter(writer);
                    writer = null_mut();

                    result = pstrdup(xmlBufferContent(buf) as *const c_char);
                });
                if PG_CATCH(&mut pg_try) {
                    if !writer.is_null() {
                        xmlFreeTextWriter(writer);
                    }
                    if !buf.is_null() {
                        xmlBufferFree(buf);
                    }

                    pg_xml_done(xmlerrcxt.cast(), true);

                    PG_RE_THROW();
                }
                PG_END_TRY(pg_try);

                xmlBufferFree(buf);

                pg_xml_done(xmlerrcxt.cast(), false);

                return result;
            }
            /* #endif							/* USE_LIBXML */ */
            _ => {}
        }

        /*
         * otherwise, just use the type's native text representation
         */
        getTypeOutputInfo(type_, &raw mut typeOut, &raw mut isvarlena);
        str = OidOutputFunctionCall(typeOut, value);

        /* ... exactly as-is for XML, and when escaping is not wanted */
        if type_ == XMLOID as Oid || !xml_escape_strings {
            return str;
        }

        /* otherwise, translate special characters as needed */
        escape_xml(str)
    }
}

/*
 * Escape characters in text that have special meanings in XML.
 *
 * Returns a palloc'd string.
 *
 * NB: this is intentionally not dependent on libxml.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn escape_xml(str: *const c_char) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut p: *const c_char;

    initStringInfo(buf.as_mut_ptr());
    p = str;
    while *p != 0 {
        /*
         * *p is a char; converting it to unsigned char keeps every value
         * distinct, so the cases match exactly the characters they match in
         * C.
         */
        match *p as c_uchar {
            b'&' => {
                appendStringInfoString(buf.as_mut_ptr(), c"&amp;".as_ptr());
            }
            b'<' => {
                appendStringInfoString(buf.as_mut_ptr(), c"&lt;".as_ptr());
            }
            b'>' => {
                appendStringInfoString(buf.as_mut_ptr(), c"&gt;".as_ptr());
            }
            b'\r' => {
                appendStringInfoString(buf.as_mut_ptr(), c"&#x0d;".as_ptr());
            }
            _ => {
                appendStringInfoCharMacro(buf.as_mut_ptr(), *p);
            }
        }
        p = p.add(1);
    }
    (*buf.as_ptr()).data
}

unsafe fn _SPI_strdup(s: *const c_char) -> *mut c_char {
    let len: usize = strlen(s).wrapping_add(1);
    let ret: *mut c_char = SPI_palloc(len) as *mut c_char;

    memcpy(ret.cast(), s.cast(), len);
    ret
}

/*
 * SQL to XML mapping functions
 *
 * What follows below was at one point intentionally organized so that
 * you can read along in the SQL/XML standard. The functions are
 * mostly split up the way the clauses lay out in the standards
 * document, and the identifiers are also aligned with the standard
 * text.  Unfortunately, SQL/XML:2006 reordered the clauses
 * differently than SQL/XML:2003, so the order below doesn't make much
 * sense anymore.
 *
 * There are many things going on there:
 *
 * There are two kinds of mappings: Mapping SQL data (table contents)
 * to XML documents, and mapping SQL structure (the "schema") to XML
 * Schema.  And there are functions that do both at the same time.
 *
 * Then you can map a database, a schema, or a table, each in both
 * ways.  This breaks down recursively: Mapping a database invokes
 * mapping schemas, which invokes mapping tables, which invokes
 * mapping rows, which invokes mapping columns, although you can't
 * call the last two from the outside.  Because of this, there are a
 * number of xyz_internal() functions which are to be called both from
 * the function manager wrapper and from some upper layer in a
 * recursive call.
 *
 * See the documentation about what the common function arguments
 * nulls, tableforest, and targetns mean.
 *
 * Some style guidelines for XML output: Use double quotes for quoting
 * XML attributes.  Indent XML elements by two spaces, but remember
 * that a lot of code is called recursively at different levels, so
 * it's better not to indent rather than create output that indents
 * and outdents weirdly.  Add newlines to make the output look nice.
 */

/*
 * Visibility of objects for XML mappings; see SQL/XML:2008 section
 * 4.10.8.
 */

/*
 * Given a query, which must return type oid as first column, produce
 * a list of Oids with the query results.
 */
unsafe fn query_to_oid_list(query: *const c_char) -> *mut List {
    pg_func!(query_to_oid_list);
    let mut i: uint64;
    let mut list: *mut List = NIL;
    let spi_result: c_int;

    spi_result = SPI_execute(query, true, 0);
    if spi_result != SPI_OK_SELECT {
        elog!(
            ERROR,
            "SPI_execute returned %s for %s",
            SPI_result_code_string(spi_result),
            query
        );
    }

    i = 0;
    while i < SPI_processed {
        let oid: Datum;
        let mut isnull: bool = false;

        oid = SPI_getbinval(
            *(*SPI_tuptable).vals.add(i as usize),
            (*SPI_tuptable).tupdesc,
            1,
            &raw mut isnull,
        );
        if !isnull {
            list = lappend_oid(list, DatumGetObjectId(oid));
        }
        i += 1;
    }

    list
}

/*
 * The queries below are pasted together in the C from string literals,
 * CppAsString2() of the relkind constants, and the macros
 * XML_VISIBLE_SCHEMAS_EXCLUDE and XML_VISIBLE_SCHEMAS.  Here each is
 * written out in full, and checked when compiling against the pieces the
 * C pastes together.
 */

/* the pieces concatenated give the whole */
const fn is_pasted(whole: &[u8], pieces: &[&[u8]]) -> bool {
    let mut at = 0;
    let mut k = 0;

    while k < pieces.len() {
        let piece = pieces[k];
        let mut j = 0;

        while j < piece.len() {
            if at >= whole.len() || whole[at] != piece[j] {
                return false;
            }
            at += 1;
            j += 1;
        }
        k += 1;
    }
    at == whole.len()
}

/* CppAsString2(RELKIND_RELATION) etc. are the character literals 'r', 'm', 'v' */
const _: () = assert!(RELKIND_RELATION == b'r' && RELKIND_MATVIEW == b'm' && RELKIND_VIEW == b'v');

/*
 * appendStringInfo(&query, "SELECT oid FROM pg_catalog.pg_class"
 *                  " WHERE relnamespace = %u AND relkind IN ("
 *                  CppAsString2(RELKIND_RELATION) ","
 *                  CppAsString2(RELKIND_MATVIEW) ","
 *                  CppAsString2(RELKIND_VIEW) ")"
 *                  " AND pg_catalog.has_table_privilege (oid, 'SELECT')"
 *                  " ORDER BY relname;", nspid);
 *
 * The format of appendStringInfo! must be a literal, so it is written out
 * there; this is the same text, checked against the pieces.
 */
const _: () = assert!(is_pasted(
    b"SELECT oid FROM pg_catalog.pg_class WHERE relnamespace = %u AND relkind IN ('r','m','v') AND pg_catalog.has_table_privilege (oid, 'SELECT') ORDER BY relname;",
    &[
        b"SELECT oid FROM pg_catalog.pg_class",
        b" WHERE relnamespace = %u AND relkind IN (",
        b"'r'",
        b",",
        b"'m'",
        b",",
        b"'v'",
        b")",
        b" AND pg_catalog.has_table_privilege (oid, 'SELECT')",
        b" ORDER BY relname;",
    ]
));

unsafe fn schema_get_xml_visible_tables(nspid: Oid) -> *mut List {
    let mut query = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(query.as_mut_ptr());
    appendStringInfo!(
        query.as_mut_ptr(),
        "SELECT oid FROM pg_catalog.pg_class WHERE relnamespace = %u AND relkind IN ('r','m','v') AND pg_catalog.has_table_privilege (oid, 'SELECT') ORDER BY relname;",
        nspid
    );

    query_to_oid_list((*query.as_ptr()).data)
}

/*
 * Including the system schemas is probably not useful for a database
 * mapping.
 */
/* #define XML_VISIBLE_SCHEMAS_EXCLUDE "(nspname ~ '^pg_' OR nspname = 'information_schema')" */
const XML_VISIBLE_SCHEMAS_EXCLUDE: &[u8] = b"(nspname ~ '^pg_' OR nspname = 'information_schema')";

/* #define XML_VISIBLE_SCHEMAS "SELECT oid FROM pg_catalog.pg_namespace WHERE pg_catalog.has_schema_privilege (oid, 'USAGE') AND NOT " XML_VISIBLE_SCHEMAS_EXCLUDE */
const XML_VISIBLE_SCHEMAS: &[u8] = b"SELECT oid FROM pg_catalog.pg_namespace WHERE pg_catalog.has_schema_privilege (oid, 'USAGE') AND NOT (nspname ~ '^pg_' OR nspname = 'information_schema')";
const _: () = assert!(is_pasted(
    XML_VISIBLE_SCHEMAS,
    &[
        b"SELECT oid FROM pg_catalog.pg_namespace WHERE pg_catalog.has_schema_privilege (oid, 'USAGE') AND NOT ",
        XML_VISIBLE_SCHEMAS_EXCLUDE,
    ]
));

/* XML_VISIBLE_SCHEMAS " ORDER BY nspname;" */
const DATABASE_XML_VISIBLE_SCHEMAS_QUERY: &CStr = c"SELECT oid FROM pg_catalog.pg_namespace WHERE pg_catalog.has_schema_privilege (oid, 'USAGE') AND NOT (nspname ~ '^pg_' OR nspname = 'information_schema') ORDER BY nspname;";
const _: () = assert!(is_pasted(
    DATABASE_XML_VISIBLE_SCHEMAS_QUERY.to_bytes(),
    &[XML_VISIBLE_SCHEMAS, b" ORDER BY nspname;"]
));

unsafe fn database_get_xml_visible_schemas() -> *mut List {
    query_to_oid_list(DATABASE_XML_VISIBLE_SCHEMAS_QUERY.as_ptr())
}

/*
 * "SELECT oid FROM pg_catalog.pg_class"
 * " WHERE relkind IN ("
 * CppAsString2(RELKIND_RELATION) ","
 * CppAsString2(RELKIND_MATVIEW) ","
 * CppAsString2(RELKIND_VIEW) ")"
 * " AND pg_catalog.has_table_privilege(pg_class.oid, 'SELECT')"
 * " AND relnamespace IN (" XML_VISIBLE_SCHEMAS ");"
 */
const DATABASE_XML_VISIBLE_TABLES_QUERY: &CStr = c"SELECT oid FROM pg_catalog.pg_class WHERE relkind IN ('r','m','v') AND pg_catalog.has_table_privilege(pg_class.oid, 'SELECT') AND relnamespace IN (SELECT oid FROM pg_catalog.pg_namespace WHERE pg_catalog.has_schema_privilege (oid, 'USAGE') AND NOT (nspname ~ '^pg_' OR nspname = 'information_schema'));";
const _: () = assert!(is_pasted(
    DATABASE_XML_VISIBLE_TABLES_QUERY.to_bytes(),
    &[
        b"SELECT oid FROM pg_catalog.pg_class",
        b" WHERE relkind IN (",
        b"'r'",
        b",",
        b"'m'",
        b",",
        b"'v'",
        b")",
        b" AND pg_catalog.has_table_privilege(pg_class.oid, 'SELECT')",
        b" AND relnamespace IN (",
        XML_VISIBLE_SCHEMAS,
        b");",
    ]
));

unsafe fn database_get_xml_visible_tables() -> *mut List {
    /* At the moment there is no order required here. */
    query_to_oid_list(DATABASE_XML_VISIBLE_TABLES_QUERY.as_ptr())
}

/*
 * Map SQL table to XML and/or XML Schema document; see SQL/XML:2008
 * section 9.11.
 */

unsafe fn table_to_xml_internal(
    relid: Oid,
    xmlschema: *const c_char,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
    top_level: bool,
) -> StringInfo {
    let mut query = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(query.as_mut_ptr());
    appendStringInfo!(
        query.as_mut_ptr(),
        "SELECT * FROM %s",
        DatumGetCString(DirectFunctionCall1(regclassout, ObjectIdGetDatum(relid)))
    );
    query_to_xml_internal(
        (*query.as_ptr()).data,
        get_rel_name(relid),
        xmlschema,
        nulls,
        tableforest,
        targetns,
        top_level,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_to_xml(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));

    PointerGetDatum(stringinfo_to_xmltype(table_to_xml_internal(
        relid,
        null(),
        nulls,
        tableforest,
        targetns,
        true,
    )))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_to_xml(fcinfo: FunctionCallInfo) -> Datum {
    let query: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));

    PointerGetDatum(stringinfo_to_xmltype(query_to_xml_internal(
        query,
        null_mut(),
        null(),
        nulls,
        tableforest,
        targetns,
        true,
    )))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cursor_to_xml(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(cursor_to_xml);
    let name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let count: int32 = PG_GETARG_INT32(fcinfo, 1);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 2);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 3);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 4));

    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let portal: Portal;
    let mut i: uint64;

    initStringInfo(result.as_mut_ptr());

    if !tableforest {
        xmldata_root_element_start(
            result.as_mut_ptr(),
            c"table".as_ptr(),
            null(),
            targetns,
            true,
        );
        appendStringInfoChar(result.as_mut_ptr(), b'\n' as c_char);
    }

    SPI_connect();
    portal = SPI_cursor_find(name);
    if portal.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("cursor \"%s\" does not exist", name)
        );
    }

    /* count is an int32, passed to a long parameter */
    SPI_cursor_fetch(portal, true, count as c_long);
    i = 0;
    while i < SPI_processed {
        SPI_sql_row_to_xmlelement(
            i,
            result.as_mut_ptr(),
            null_mut(),
            nulls,
            tableforest,
            targetns,
            true,
        );
        i += 1;
    }

    SPI_finish();

    if !tableforest {
        xmldata_root_element_end(result.as_mut_ptr(), c"table".as_ptr());
    }

    PointerGetDatum(stringinfo_to_xmltype(result.as_mut_ptr()))
}

/*
 * Write the start tag of the root element of a data mapping.
 *
 * top_level means that this is the very top level of the eventual
 * output.  For example, when the user calls table_to_xml, then a call
 * with a table name to this function is the top level.  When the user
 * calls database_to_xml, then a call with a schema name to this
 * function is not the top level.  If top_level is false, then the XML
 * namespace declarations are omitted, because they supposedly already
 * appeared earlier in the output.  Repeating them is not wrong, but
 * it looks ugly.
 */

/* " xmlns:xsi=\"" NAMESPACE_XSI "\"" */
const XMLNS_XSI_ATTRIBUTE: &CStr = c" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";
const _: () = assert!(is_pasted(
    XMLNS_XSI_ATTRIBUTE.to_bytes(),
    &[b" xmlns:xsi=\"", NAMESPACE_XSI.to_bytes(), b"\""]
));

unsafe fn xmldata_root_element_start(
    result: StringInfo,
    eltname: *const c_char,
    xmlschema: *const c_char,
    targetns: *const c_char,
    top_level: bool,
) {
    /* This isn't really wrong but currently makes no sense. */
    Assert!(top_level || xmlschema.is_null());

    appendStringInfo!(result, "<%s", eltname);
    if top_level {
        appendStringInfoString(result, XMLNS_XSI_ATTRIBUTE.as_ptr());
        if strlen(targetns) > 0 {
            appendStringInfo!(result, " xmlns=\"%s\"", targetns);
        }
    }
    if !xmlschema.is_null() {
        /* FIXME: better targets */
        if strlen(targetns) > 0 {
            appendStringInfo!(result, " xsi:schemaLocation=\"%s #\"", targetns);
        } else {
            appendStringInfoString(result, c" xsi:noNamespaceSchemaLocation=\"#\"".as_ptr());
        }
    }
    appendStringInfoString(result, c">\n".as_ptr());
}

unsafe fn xmldata_root_element_end(result: StringInfo, eltname: *const c_char) {
    appendStringInfo!(result, "</%s>\n", eltname);
}

unsafe fn query_to_xml_internal(
    query: *const c_char,
    tablename: *mut c_char,
    xmlschema: *const c_char,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
    top_level: bool,
) -> StringInfo {
    pg_func!(query_to_xml_internal);
    let result: StringInfo;
    let xmltn: *mut c_char;
    let mut i: uint64;

    if !tablename.is_null() {
        xmltn = map_sql_identifier_to_xml_name(tablename, true, false);
    } else {
        xmltn = c"table".as_ptr() as *mut c_char;
    }

    result = makeStringInfo();

    SPI_connect();
    if SPI_execute(query, true, 0) != SPI_OK_SELECT {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_EXCEPTION),
            errmsg!("invalid query")
        );
    }

    if !tableforest {
        xmldata_root_element_start(result, xmltn, xmlschema, targetns, top_level);
        appendStringInfoChar(result, b'\n' as c_char);
    }

    if !xmlschema.is_null() {
        appendStringInfo!(result, "%s\n\n", xmlschema);
    }

    i = 0;
    while i < SPI_processed {
        SPI_sql_row_to_xmlelement(
            i,
            result,
            tablename,
            nulls,
            tableforest,
            targetns,
            top_level,
        );
        i += 1;
    }

    if !tableforest {
        xmldata_root_element_end(result, xmltn);
    }

    SPI_finish();

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_to_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));
    let result: *const c_char;
    let rel: Relation;

    rel = table_open(relid, AccessShareLock as LOCKMODE);
    result = map_sql_table_to_xmlschema((*rel).rd_att, relid, nulls, tableforest, targetns);
    table_close(rel, NoLock as LOCKMODE);

    PointerGetDatum(cstring_to_xmltype(result))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_to_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(query_to_xmlschema);
    let query: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));
    let result: *const c_char;
    let plan: SPIPlanPtr;
    let portal: Portal;

    SPI_connect();

    plan = SPI_prepare(query, 0, null_mut());
    if plan.is_null() {
        elog!(ERROR, "SPI_prepare(\"%s\") failed", query);
    }

    portal = SPI_cursor_open(null(), plan, null_mut(), null(), true);
    if portal.is_null() {
        elog!(ERROR, "SPI_cursor_open(\"%s\") failed", query);
    }

    result = _SPI_strdup(map_sql_table_to_xmlschema(
        (*portal).tupDesc,
        InvalidOid,
        nulls,
        tableforest,
        targetns,
    ));
    SPI_cursor_close(portal);
    SPI_finish();

    PointerGetDatum(cstring_to_xmltype(result))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cursor_to_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(cursor_to_xmlschema);
    let name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));
    let xmlschema: *const c_char;
    let portal: Portal;

    SPI_connect();
    portal = SPI_cursor_find(name);
    if portal.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("cursor \"%s\" does not exist", name)
        );
    }
    if (*portal).tupDesc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_CURSOR_STATE),
            errmsg!("portal \"%s\" does not return tuples", name)
        );
    }

    xmlschema = _SPI_strdup(map_sql_table_to_xmlschema(
        (*portal).tupDesc,
        InvalidOid,
        nulls,
        tableforest,
        targetns,
    ));
    SPI_finish();

    PointerGetDatum(cstring_to_xmltype(xmlschema))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_to_xml_and_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));
    let rel: Relation;
    let xmlschema: *const c_char;

    rel = table_open(relid, AccessShareLock as LOCKMODE);
    xmlschema = map_sql_table_to_xmlschema((*rel).rd_att, relid, nulls, tableforest, targetns);
    table_close(rel, NoLock as LOCKMODE);

    PointerGetDatum(stringinfo_to_xmltype(table_to_xml_internal(
        relid,
        xmlschema,
        nulls,
        tableforest,
        targetns,
        true,
    )))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_to_xml_and_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(query_to_xml_and_xmlschema);
    let query: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));

    let xmlschema: *const c_char;
    let plan: SPIPlanPtr;
    let portal: Portal;

    SPI_connect();

    plan = SPI_prepare(query, 0, null_mut());
    if plan.is_null() {
        elog!(ERROR, "SPI_prepare(\"%s\") failed", query);
    }

    portal = SPI_cursor_open(null(), plan, null_mut(), null(), true);
    if portal.is_null() {
        elog!(ERROR, "SPI_cursor_open(\"%s\") failed", query);
    }

    xmlschema = _SPI_strdup(map_sql_table_to_xmlschema(
        (*portal).tupDesc,
        InvalidOid,
        nulls,
        tableforest,
        targetns,
    ));
    SPI_cursor_close(portal);
    SPI_finish();

    PointerGetDatum(stringinfo_to_xmltype(query_to_xml_internal(
        query,
        null_mut(),
        xmlschema,
        nulls,
        tableforest,
        targetns,
        true,
    )))
}

/*
 * Map SQL schema to XML and/or XML Schema document; see SQL/XML:2008
 * sections 9.13, 9.14.
 */

unsafe fn schema_to_xml_internal(
    nspid: Oid,
    xmlschema: *const c_char,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
    top_level: bool,
) -> StringInfo {
    pg_func!(schema_to_xml_internal);
    let result: StringInfo;
    let nspname: *mut c_char;
    let xmlsn: *mut c_char;
    let relid_list: *mut List;
    let mut cell: *mut ListCell;

    /*
     * The schema may have been dropped concurrently, as we hold no lock on
     * it.  Report that rather than passing a NULL name below.
     */
    nspname = get_namespace_name(nspid);
    if nspname.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_SCHEMA),
            errmsg!("schema with OID %u does not exist", nspid)
        );
    }

    xmlsn = map_sql_identifier_to_xml_name(nspname, true, false);
    result = makeStringInfo();

    xmldata_root_element_start(result, xmlsn, xmlschema, targetns, top_level);
    appendStringInfoChar(result, b'\n' as c_char);

    if !xmlschema.is_null() {
        appendStringInfo!(result, "%s\n\n", xmlschema);
    }

    SPI_connect();

    relid_list = schema_get_xml_visible_tables(nspid);

    foreach!(cell, relid_list, {
        let relid: Oid = lfirst_oid(cell);
        let subres: StringInfo;

        subres = table_to_xml_internal(relid, null(), nulls, tableforest, targetns, false);

        appendBinaryStringInfo(result, (*subres).data.cast(), (*subres).len);
        appendStringInfoChar(result, b'\n' as c_char);
    });

    SPI_finish();

    xmldata_root_element_end(result, xmlsn);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn schema_to_xml(fcinfo: FunctionCallInfo) -> Datum {
    let name: Name = PG_GETARG_NAME(fcinfo, 0);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));

    let schemaname: *mut c_char;
    let nspid: Oid;

    schemaname = NameStr(name);
    nspid = LookupExplicitNamespace(schemaname, false);

    PointerGetDatum(stringinfo_to_xmltype(schema_to_xml_internal(
        nspid,
        null(),
        nulls,
        tableforest,
        targetns,
        true,
    )))
}

/*
 * Write the start element of the root element of an XML Schema mapping.
 */

/*
 * "<xsd:schema\n"
 * "    xmlns:xsd=\"" NAMESPACE_XSD "\""
 */
const XSD_SCHEMA_START: &CStr = c"<xsd:schema\n    xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\"";
const _: () = assert!(is_pasted(
    XSD_SCHEMA_START.to_bytes(),
    &[
        b"<xsd:schema\n",
        b"    xmlns:xsd=\"",
        NAMESPACE_XSD.to_bytes(),
        b"\"",
    ]
));

unsafe fn xsd_schema_element_start(result: StringInfo, targetns: *const c_char) {
    appendStringInfoString(result, XSD_SCHEMA_START.as_ptr());
    if strlen(targetns) > 0 {
        appendStringInfo!(
            result,
            "\n    targetNamespace=\"%s\"\n    elementFormDefault=\"qualified\"",
            targetns
        );
    }
    appendStringInfoString(result, c">\n\n".as_ptr());
}

unsafe fn xsd_schema_element_end(result: StringInfo) {
    appendStringInfoString(result, c"</xsd:schema>".as_ptr());
}

unsafe fn schema_to_xmlschema_internal(
    schemaname: *const c_char,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
) -> StringInfo {
    let nspid: Oid;
    let relid_list: *mut List;
    let mut tupdesc_list: *mut List;
    let mut cell: *mut ListCell;
    let result: StringInfo;

    result = makeStringInfo();

    nspid = LookupExplicitNamespace(schemaname, false);

    xsd_schema_element_start(result, targetns);

    SPI_connect();

    relid_list = schema_get_xml_visible_tables(nspid);

    tupdesc_list = NIL;
    foreach!(cell, relid_list, {
        let rel: Relation;

        rel = table_open(lfirst_oid(cell), AccessShareLock as LOCKMODE);
        tupdesc_list = lappend(tupdesc_list, CreateTupleDescCopy((*rel).rd_att).cast());
        table_close(rel, NoLock as LOCKMODE);
    });

    appendStringInfoString(result, map_sql_typecoll_to_xmlschema_types(tupdesc_list));

    appendStringInfoString(
        result,
        map_sql_schema_to_xmlschema_types(nspid, relid_list, nulls, tableforest, targetns),
    );

    xsd_schema_element_end(result);

    SPI_finish();

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn schema_to_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    let name: Name = PG_GETARG_NAME(fcinfo, 0);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));

    PointerGetDatum(stringinfo_to_xmltype(schema_to_xmlschema_internal(
        NameStr(name),
        nulls,
        tableforest,
        targetns,
    )))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn schema_to_xml_and_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    let name: Name = PG_GETARG_NAME(fcinfo, 0);
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 1);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 2);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 3));
    let schemaname: *mut c_char;
    let nspid: Oid;
    let xmlschema: StringInfo;

    schemaname = NameStr(name);
    nspid = LookupExplicitNamespace(schemaname, false);

    xmlschema = schema_to_xmlschema_internal(schemaname, nulls, tableforest, targetns);

    PointerGetDatum(stringinfo_to_xmltype(schema_to_xml_internal(
        nspid,
        (*xmlschema).data,
        nulls,
        tableforest,
        targetns,
        true,
    )))
}

/*
 * Map SQL database to XML and/or XML Schema document; see SQL/XML:2008
 * sections 9.16, 9.17.
 */

unsafe fn database_to_xml_internal(
    xmlschema: *const c_char,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
) -> StringInfo {
    let result: StringInfo;
    let nspid_list: *mut List;
    let mut cell: *mut ListCell;
    let xmlcn: *mut c_char;

    xmlcn = map_sql_identifier_to_xml_name(get_database_name(MyDatabaseId), true, false);
    result = makeStringInfo();

    xmldata_root_element_start(result, xmlcn, xmlschema, targetns, true);
    appendStringInfoChar(result, b'\n' as c_char);

    if !xmlschema.is_null() {
        appendStringInfo!(result, "%s\n\n", xmlschema);
    }

    SPI_connect();

    nspid_list = database_get_xml_visible_schemas();

    foreach!(cell, nspid_list, {
        let nspid: Oid = lfirst_oid(cell);
        let subres: StringInfo;

        subres = schema_to_xml_internal(nspid, null(), nulls, tableforest, targetns, false);

        appendBinaryStringInfo(result, (*subres).data.cast(), (*subres).len);
        appendStringInfoChar(result, b'\n' as c_char);
    });

    SPI_finish();

    xmldata_root_element_end(result, xmlcn);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn database_to_xml(fcinfo: FunctionCallInfo) -> Datum {
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 0);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 1);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 2));

    PointerGetDatum(stringinfo_to_xmltype(database_to_xml_internal(
        null(),
        nulls,
        tableforest,
        targetns,
    )))
}

unsafe fn database_to_xmlschema_internal(
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
) -> StringInfo {
    let relid_list: *mut List;
    let nspid_list: *mut List;
    let mut tupdesc_list: *mut List;
    let mut cell: *mut ListCell;
    let result: StringInfo;

    result = makeStringInfo();

    xsd_schema_element_start(result, targetns);

    SPI_connect();

    relid_list = database_get_xml_visible_tables();
    nspid_list = database_get_xml_visible_schemas();

    tupdesc_list = NIL;
    foreach!(cell, relid_list, {
        let rel: Relation;

        rel = table_open(lfirst_oid(cell), AccessShareLock as LOCKMODE);
        tupdesc_list = lappend(tupdesc_list, CreateTupleDescCopy((*rel).rd_att).cast());
        table_close(rel, NoLock as LOCKMODE);
    });

    appendStringInfoString(result, map_sql_typecoll_to_xmlschema_types(tupdesc_list));

    appendStringInfoString(
        result,
        map_sql_catalog_to_xmlschema_types(nspid_list, nulls, tableforest, targetns),
    );

    xsd_schema_element_end(result);

    SPI_finish();

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn database_to_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 0);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 1);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 2));

    PointerGetDatum(stringinfo_to_xmltype(database_to_xmlschema_internal(
        nulls,
        tableforest,
        targetns,
    )))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn database_to_xml_and_xmlschema(fcinfo: FunctionCallInfo) -> Datum {
    let nulls: bool = PG_GETARG_BOOL(fcinfo, 0);
    let tableforest: bool = PG_GETARG_BOOL(fcinfo, 1);
    let targetns: *const c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 2));
    let xmlschema: StringInfo;

    xmlschema = database_to_xmlschema_internal(nulls, tableforest, targetns);

    PointerGetDatum(stringinfo_to_xmltype(database_to_xml_internal(
        (*xmlschema).data,
        nulls,
        tableforest,
        targetns,
    )))
}

/*
 * Map a multi-part SQL name to an XML name; see SQL/XML:2008 section
 * 9.2.
 */
unsafe fn map_multipart_sql_identifier_to_xml_name(
    a: *const c_char,
    b: *const c_char,
    c: *const c_char,
    d: *const c_char,
) -> *mut c_char {
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    if !a.is_null() {
        appendStringInfoString(
            result.as_mut_ptr(),
            map_sql_identifier_to_xml_name(a, true, true),
        );
    }
    if !b.is_null() {
        appendStringInfo!(
            result.as_mut_ptr(),
            ".%s",
            map_sql_identifier_to_xml_name(b, true, true)
        );
    }
    if !c.is_null() {
        appendStringInfo!(
            result.as_mut_ptr(),
            ".%s",
            map_sql_identifier_to_xml_name(c, true, true)
        );
    }
    if !d.is_null() {
        appendStringInfo!(
            result.as_mut_ptr(),
            ".%s",
            map_sql_identifier_to_xml_name(d, true, true)
        );
    }

    (*result.as_ptr()).data
}

/*
 * Map an SQL table to an XML Schema document; see SQL/XML:2008
 * section 9.11.
 *
 * Map an SQL table to XML Schema data types; see SQL/XML:2008 section
 * 9.9.
 */
unsafe fn map_sql_table_to_xmlschema(
    tupdesc: TupleDesc,
    relid: Oid,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
) -> *const c_char {
    pg_func!(map_sql_table_to_xmlschema);
    let mut i: c_int;
    let xmltn: *mut c_char;
    let tabletypename: *mut c_char;
    let rowtypename: *mut c_char;
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    if OidIsValid(relid) {
        let tuple: HeapTuple;
        let reltuple: Form_pg_class;

        tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for relation %u", relid);
        }
        reltuple = GETSTRUCT(tuple) as Form_pg_class;

        xmltn =
            map_sql_identifier_to_xml_name(NameStr(&raw const (*reltuple).relname), true, false);

        tabletypename = map_multipart_sql_identifier_to_xml_name(
            c"TableType".as_ptr(),
            get_database_name(MyDatabaseId),
            get_namespace_name((*reltuple).relnamespace),
            NameStr(&raw const (*reltuple).relname),
        );

        rowtypename = map_multipart_sql_identifier_to_xml_name(
            c"RowType".as_ptr(),
            get_database_name(MyDatabaseId),
            get_namespace_name((*reltuple).relnamespace),
            NameStr(&raw const (*reltuple).relname),
        );

        ReleaseSysCache(tuple);
    } else {
        if tableforest {
            xmltn = c"row".as_ptr() as *mut c_char;
        } else {
            xmltn = c"table".as_ptr() as *mut c_char;
        }

        tabletypename = c"TableType".as_ptr() as *mut c_char;
        rowtypename = c"RowType".as_ptr() as *mut c_char;
    }

    xsd_schema_element_start(result.as_mut_ptr(), targetns);

    appendStringInfoString(
        result.as_mut_ptr(),
        map_sql_typecoll_to_xmlschema_types(list_make1(tupdesc)),
    );

    appendStringInfo!(
        result.as_mut_ptr(),
        "<xsd:complexType name=\"%s\">\n  <xsd:sequence>\n",
        rowtypename
    );

    i = 0;
    while i < (*tupdesc).natts {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        if (*att).attisdropped {
            i += 1;
            continue;
        }
        appendStringInfo!(
            result.as_mut_ptr(),
            "    <xsd:element name=\"%s\" type=\"%s\"%s></xsd:element>\n",
            map_sql_identifier_to_xml_name(NameStr(&raw const (*att).attname), true, false),
            map_sql_type_to_xml_name((*att).atttypid, -1),
            if nulls {
                c" nillable=\"true\"".as_ptr()
            } else {
                c" minOccurs=\"0\"".as_ptr()
            }
        );
        i += 1;
    }

    appendStringInfoString(
        result.as_mut_ptr(),
        c"  </xsd:sequence>\n</xsd:complexType>\n\n".as_ptr(),
    );

    if !tableforest {
        appendStringInfo!(
            result.as_mut_ptr(),
            "<xsd:complexType name=\"%s\">\n  <xsd:sequence>\n    <xsd:element name=\"row\" type=\"%s\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>\n  </xsd:sequence>\n</xsd:complexType>\n\n",
            tabletypename,
            rowtypename
        );

        appendStringInfo!(
            result.as_mut_ptr(),
            "<xsd:element name=\"%s\" type=\"%s\"/>\n\n",
            xmltn,
            tabletypename
        );
    } else {
        appendStringInfo!(
            result.as_mut_ptr(),
            "<xsd:element name=\"%s\" type=\"%s\"/>\n\n",
            xmltn,
            rowtypename
        );
    }

    xsd_schema_element_end(result.as_mut_ptr());

    (*result.as_ptr()).data
}

/*
 * Map an SQL schema to XML Schema data types; see SQL/XML:2008
 * section 9.12.
 */
#[allow(unused_variables)] /* nulls and targetns are unused, as in the C */
unsafe fn map_sql_schema_to_xmlschema_types(
    nspid: Oid,
    relid_list: *mut List,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
) -> *const c_char {
    pg_func!(map_sql_schema_to_xmlschema_types);
    let dbname: *mut c_char;
    let nspname: *mut c_char;
    let xmlsn: *mut c_char;
    let schematypename: *mut c_char;
    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let mut cell: *mut ListCell;

    dbname = get_database_name(MyDatabaseId);
    nspname = get_namespace_name(nspid);

    /*
     * The schema may have been dropped concurrently, as we hold no lock on
     * it.  Report that rather than passing a NULL name below.
     */
    if nspname.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_SCHEMA),
            errmsg!("schema with OID %u does not exist", nspid)
        );
    }

    initStringInfo(result.as_mut_ptr());

    xmlsn = map_sql_identifier_to_xml_name(nspname, true, false);

    schematypename =
        map_multipart_sql_identifier_to_xml_name(c"SchemaType".as_ptr(), dbname, nspname, null());

    appendStringInfo!(
        result.as_mut_ptr(),
        "<xsd:complexType name=\"%s\">\n",
        schematypename
    );
    if !tableforest {
        appendStringInfoString(result.as_mut_ptr(), c"  <xsd:all>\n".as_ptr());
    } else {
        appendStringInfoString(result.as_mut_ptr(), c"  <xsd:sequence>\n".as_ptr());
    }

    foreach!(cell, relid_list, {
        let relid: Oid = lfirst_oid(cell);
        let relname: *mut c_char = get_rel_name(relid);
        let xmltn: *mut c_char = map_sql_identifier_to_xml_name(relname, true, false);
        let tabletypename: *mut c_char = map_multipart_sql_identifier_to_xml_name(
            if tableforest {
                c"RowType".as_ptr()
            } else {
                c"TableType".as_ptr()
            },
            dbname,
            nspname,
            relname,
        );

        if !tableforest {
            appendStringInfo!(
                result.as_mut_ptr(),
                "    <xsd:element name=\"%s\" type=\"%s\"/>\n",
                xmltn,
                tabletypename
            );
        } else {
            appendStringInfo!(
                result.as_mut_ptr(),
                "    <xsd:element name=\"%s\" type=\"%s\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>\n",
                xmltn,
                tabletypename
            );
        }
    });

    if !tableforest {
        appendStringInfoString(result.as_mut_ptr(), c"  </xsd:all>\n".as_ptr());
    } else {
        appendStringInfoString(result.as_mut_ptr(), c"  </xsd:sequence>\n".as_ptr());
    }
    appendStringInfoString(result.as_mut_ptr(), c"</xsd:complexType>\n\n".as_ptr());

    appendStringInfo!(
        result.as_mut_ptr(),
        "<xsd:element name=\"%s\" type=\"%s\"/>\n\n",
        xmlsn,
        schematypename
    );

    (*result.as_ptr()).data
}

/*
 * Map an SQL catalog to XML Schema data types; see SQL/XML:2008
 * section 9.15.
 */
#[allow(unused_variables)] /* nulls, tableforest and targetns are unused, as in the C */
unsafe fn map_sql_catalog_to_xmlschema_types(
    nspid_list: *mut List,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
) -> *const c_char {
    let dbname: *mut c_char;
    let xmlcn: *mut c_char;
    let catalogtypename: *mut c_char;
    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let mut cell: *mut ListCell;

    dbname = get_database_name(MyDatabaseId);

    initStringInfo(result.as_mut_ptr());

    xmlcn = map_sql_identifier_to_xml_name(dbname, true, false);

    catalogtypename =
        map_multipart_sql_identifier_to_xml_name(c"CatalogType".as_ptr(), dbname, null(), null());

    appendStringInfo!(
        result.as_mut_ptr(),
        "<xsd:complexType name=\"%s\">\n",
        catalogtypename
    );
    appendStringInfoString(result.as_mut_ptr(), c"  <xsd:all>\n".as_ptr());

    foreach!(cell, nspid_list, {
        let nspid: Oid = lfirst_oid(cell);
        let nspname: *mut c_char = get_namespace_name(nspid);
        let xmlsn: *mut c_char;
        let schematypename: *mut c_char;

        /* Skip a schema that was concurrently dropped; it was not scanned. */
        if nspname.is_null() {
            continue;
        }

        xmlsn = map_sql_identifier_to_xml_name(nspname, true, false);
        schematypename = map_multipart_sql_identifier_to_xml_name(
            c"SchemaType".as_ptr(),
            dbname,
            nspname,
            null(),
        );

        appendStringInfo!(
            result.as_mut_ptr(),
            "    <xsd:element name=\"%s\" type=\"%s\"/>\n",
            xmlsn,
            schematypename
        );
    });

    appendStringInfoString(result.as_mut_ptr(), c"  </xsd:all>\n".as_ptr());
    appendStringInfoString(result.as_mut_ptr(), c"</xsd:complexType>\n\n".as_ptr());

    appendStringInfo!(
        result.as_mut_ptr(),
        "<xsd:element name=\"%s\" type=\"%s\"/>\n\n",
        xmlcn,
        catalogtypename
    );

    (*result.as_ptr()).data
}

/*
 * Map an SQL data type to an XML name; see SQL/XML:2008 section 9.4.
 */
unsafe fn map_sql_type_to_xml_name(typeoid: Oid, typmod: c_int) -> *const c_char {
    pg_func!(map_sql_type_to_xml_name);
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    match typeoid {
        t if t == BPCHAROID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"CHAR".as_ptr());
            } else {
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "CHAR_%d",
                    typmod.wrapping_sub(VARHDRSZ)
                );
            }
        }
        t if t == VARCHAROID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"VARCHAR".as_ptr());
            } else {
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "VARCHAR_%d",
                    typmod.wrapping_sub(VARHDRSZ)
                );
            }
        }
        t if t == NUMERICOID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"NUMERIC".as_ptr());
            } else {
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "NUMERIC_%d_%d",
                    (typmod.wrapping_sub(VARHDRSZ) >> 16) & 0xffff,
                    typmod.wrapping_sub(VARHDRSZ) & 0xffff
                );
            }
        }
        t if t == INT4OID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"INTEGER".as_ptr());
        }
        t if t == INT2OID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"SMALLINT".as_ptr());
        }
        t if t == INT8OID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"BIGINT".as_ptr());
        }
        t if t == FLOAT4OID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"REAL".as_ptr());
        }
        t if t == FLOAT8OID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"DOUBLE".as_ptr());
        }
        t if t == BOOLOID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"BOOLEAN".as_ptr());
        }
        t if t == TIMEOID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"TIME".as_ptr());
            } else {
                appendStringInfo!(result.as_mut_ptr(), "TIME_%d", typmod);
            }
        }
        t if t == TIMETZOID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"TIME_WTZ".as_ptr());
            } else {
                appendStringInfo!(result.as_mut_ptr(), "TIME_WTZ_%d", typmod);
            }
        }
        t if t == TIMESTAMPOID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"TIMESTAMP".as_ptr());
            } else {
                appendStringInfo!(result.as_mut_ptr(), "TIMESTAMP_%d", typmod);
            }
        }
        t if t == TIMESTAMPTZOID as Oid => {
            if typmod == -1 {
                appendStringInfoString(result.as_mut_ptr(), c"TIMESTAMP_WTZ".as_ptr());
            } else {
                appendStringInfo!(result.as_mut_ptr(), "TIMESTAMP_WTZ_%d", typmod);
            }
        }
        t if t == DATEOID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"DATE".as_ptr());
        }
        t if t == XMLOID as Oid => {
            appendStringInfoString(result.as_mut_ptr(), c"XML".as_ptr());
        }
        _ => {
            let tuple: HeapTuple;
            let typtuple: Form_pg_type;

            tuple = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typeoid));
            if !HeapTupleIsValid(tuple) {
                elog!(ERROR, "cache lookup failed for type %u", typeoid);
            }
            typtuple = GETSTRUCT(tuple) as Form_pg_type;

            appendStringInfoString(
                result.as_mut_ptr(),
                map_multipart_sql_identifier_to_xml_name(
                    if (*typtuple).typtype == TYPTYPE_DOMAIN as c_char {
                        c"Domain".as_ptr()
                    } else {
                        c"UDT".as_ptr()
                    },
                    get_database_name(MyDatabaseId),
                    get_namespace_name((*typtuple).typnamespace),
                    NameStr(&raw const (*typtuple).typname),
                ),
            );

            ReleaseSysCache(tuple);
        }
    }

    (*result.as_ptr()).data
}

/*
 * Map a collection of SQL data types to XML Schema data types; see
 * SQL/XML:2008 section 9.7.
 */
unsafe fn map_sql_typecoll_to_xmlschema_types(tupdesc_list: *mut List) -> *const c_char {
    let mut uniquetypes: *mut List = NIL;
    let mut i: c_int;
    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let mut cell0: *mut ListCell;

    /* extract all column types used in the set of TupleDescs */
    foreach!(cell0, tupdesc_list, {
        let tupdesc: TupleDesc = *lfirst(cell0) as TupleDesc;

        i = 0;
        while i < (*tupdesc).natts {
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

            if (*att).attisdropped {
                i += 1;
                continue;
            }
            uniquetypes = list_append_unique_oid(uniquetypes, (*att).atttypid);
            i += 1;
        }
    });

    /*
     * add base types of domains
     *
     * (foreach reads the list it was given, and its length, on every
     * iteration, so it also visits the types appended here, as in the C.)
     */
    foreach!(cell0, uniquetypes, {
        let typid: Oid = lfirst_oid(cell0);
        let basetypid: Oid = getBaseType(typid);

        if basetypid != typid {
            uniquetypes = list_append_unique_oid(uniquetypes, basetypid);
        }
    });

    /* Convert to textual form */
    initStringInfo(result.as_mut_ptr());

    foreach!(cell0, uniquetypes, {
        appendStringInfo!(
            result.as_mut_ptr(),
            "%s\n",
            map_sql_type_to_xmlschema_type(lfirst_oid(cell0), -1)
        );
    });

    (*result.as_ptr()).data
}

/*
 * Map an SQL data type to a named XML Schema data type; see
 * SQL/XML:2008 sections 9.5 and 9.6.
 *
 * (The distinction between 9.5 and 9.6 is basically that 9.6 adds
 * a name attribute, which this function does.  The name-less version
 * 9.5 doesn't appear to be required anywhere.)
 */
unsafe fn map_sql_type_to_xmlschema_type(typeoid: Oid, typmod: c_int) -> *const c_char {
    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let typename: *const c_char = map_sql_type_to_xml_name(typeoid, typmod);

    initStringInfo(result.as_mut_ptr());

    if typeoid == XMLOID as Oid {
        appendStringInfoString(
            result.as_mut_ptr(),
            c"<xsd:complexType mixed=\"true\">\n  <xsd:sequence>\n    <xsd:any name=\"element\" minOccurs=\"0\" maxOccurs=\"unbounded\" processContents=\"skip\"/>\n  </xsd:sequence>\n</xsd:complexType>\n".as_ptr(),
        );
    } else {
        appendStringInfo!(
            result.as_mut_ptr(),
            "<xsd:simpleType name=\"%s\">\n",
            typename
        );

        match typeoid {
            t if t == BPCHAROID as Oid || t == VARCHAROID as Oid || t == TEXTOID as Oid => {
                appendStringInfoString(
                    result.as_mut_ptr(),
                    c"  <xsd:restriction base=\"xsd:string\">\n".as_ptr(),
                );
                if typmod != -1 {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "    <xsd:maxLength value=\"%d\"/>\n",
                        typmod.wrapping_sub(VARHDRSZ)
                    );
                }
                appendStringInfoString(result.as_mut_ptr(), c"  </xsd:restriction>\n".as_ptr());
            }

            t if t == BYTEAOID as Oid => {
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "  <xsd:restriction base=\"xsd:%s\">\n  </xsd:restriction>\n",
                    if xmlbinary == XMLBINARY_BASE64 as c_int {
                        c"base64Binary".as_ptr()
                    } else {
                        c"hexBinary".as_ptr()
                    }
                );
            }

            t if t == NUMERICOID as Oid => {
                if typmod != -1 {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:decimal\">\n    <xsd:totalDigits value=\"%d\"/>\n    <xsd:fractionDigits value=\"%d\"/>\n  </xsd:restriction>\n",
                        (typmod.wrapping_sub(VARHDRSZ) >> 16) & 0xffff,
                        typmod.wrapping_sub(VARHDRSZ) & 0xffff
                    );
                }
            }

            t if t == INT2OID as Oid => {
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "  <xsd:restriction base=\"xsd:short\">\n    <xsd:maxInclusive value=\"%d\"/>\n    <xsd:minInclusive value=\"%d\"/>\n  </xsd:restriction>\n",
                    SHRT_MAX,
                    SHRT_MIN
                );
            }

            t if t == INT4OID as Oid => {
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "  <xsd:restriction base=\"xsd:int\">\n    <xsd:maxInclusive value=\"%d\"/>\n    <xsd:minInclusive value=\"%d\"/>\n  </xsd:restriction>\n",
                    INT_MAX,
                    INT_MIN
                );
            }

            t if t == INT8OID as Oid => {
                /* INT64_FORMAT is "%lld" (RULES.md, section 7) */
                appendStringInfo!(
                    result.as_mut_ptr(),
                    "  <xsd:restriction base=\"xsd:long\">\n    <xsd:maxInclusive value=\"%lld\"/>\n    <xsd:minInclusive value=\"%lld\"/>\n  </xsd:restriction>\n",
                    PG_INT64_MAX,
                    PG_INT64_MIN
                );
            }

            t if t == FLOAT4OID as Oid => {
                appendStringInfoString(
                    result.as_mut_ptr(),
                    c"  <xsd:restriction base=\"xsd:float\"></xsd:restriction>\n".as_ptr(),
                );
            }

            t if t == FLOAT8OID as Oid => {
                appendStringInfoString(
                    result.as_mut_ptr(),
                    c"  <xsd:restriction base=\"xsd:double\"></xsd:restriction>\n".as_ptr(),
                );
            }

            t if t == BOOLOID as Oid => {
                appendStringInfoString(
                    result.as_mut_ptr(),
                    c"  <xsd:restriction base=\"xsd:boolean\"></xsd:restriction>\n".as_ptr(),
                );
            }

            t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                let tz: *const c_char = if typeoid == TIMETZOID as Oid {
                    c"(\\+|-)\\p{Nd}{2}:\\p{Nd}{2}".as_ptr()
                } else {
                    c"".as_ptr()
                };

                if typmod == -1 {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:time\">\n    <xsd:pattern value=\"\\p{Nd}{2}:\\p{Nd}{2}:\\p{Nd}{2}(.\\p{Nd}+)?%s\"/>\n  </xsd:restriction>\n",
                        tz
                    );
                } else if typmod == 0 {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:time\">\n    <xsd:pattern value=\"\\p{Nd}{2}:\\p{Nd}{2}:\\p{Nd}{2}%s\"/>\n  </xsd:restriction>\n",
                        tz
                    );
                } else {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:time\">\n    <xsd:pattern value=\"\\p{Nd}{2}:\\p{Nd}{2}:\\p{Nd}{2}.\\p{Nd}{%d}%s\"/>\n  </xsd:restriction>\n",
                        typmod.wrapping_sub(VARHDRSZ),
                        tz
                    );
                }
            }

            t if t == TIMESTAMPOID as Oid || t == TIMESTAMPTZOID as Oid => {
                let tz: *const c_char = if typeoid == TIMESTAMPTZOID as Oid {
                    c"(\\+|-)\\p{Nd}{2}:\\p{Nd}{2}".as_ptr()
                } else {
                    c"".as_ptr()
                };

                if typmod == -1 {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:dateTime\">\n    <xsd:pattern value=\"\\p{Nd}{4}-\\p{Nd}{2}-\\p{Nd}{2}T\\p{Nd}{2}:\\p{Nd}{2}:\\p{Nd}{2}(.\\p{Nd}+)?%s\"/>\n  </xsd:restriction>\n",
                        tz
                    );
                } else if typmod == 0 {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:dateTime\">\n    <xsd:pattern value=\"\\p{Nd}{4}-\\p{Nd}{2}-\\p{Nd}{2}T\\p{Nd}{2}:\\p{Nd}{2}:\\p{Nd}{2}%s\"/>\n  </xsd:restriction>\n",
                        tz
                    );
                } else {
                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"xsd:dateTime\">\n    <xsd:pattern value=\"\\p{Nd}{4}-\\p{Nd}{2}-\\p{Nd}{2}T\\p{Nd}{2}:\\p{Nd}{2}:\\p{Nd}{2}.\\p{Nd}{%d}%s\"/>\n  </xsd:restriction>\n",
                        typmod.wrapping_sub(VARHDRSZ),
                        tz
                    );
                }
            }

            t if t == DATEOID as Oid => {
                appendStringInfoString(
                    result.as_mut_ptr(),
                    c"  <xsd:restriction base=\"xsd:date\">\n    <xsd:pattern value=\"\\p{Nd}{4}-\\p{Nd}{2}-\\p{Nd}{2}\"/>\n  </xsd:restriction>\n".as_ptr(),
                );
            }

            _ => {
                if get_typtype(typeoid) == TYPTYPE_DOMAIN as c_char {
                    let base_typeoid: Oid;
                    let mut base_typmod: int32 = -1;

                    base_typeoid = getBaseTypeAndTypmod(typeoid, &raw mut base_typmod);

                    appendStringInfo!(
                        result.as_mut_ptr(),
                        "  <xsd:restriction base=\"%s\"/>\n",
                        map_sql_type_to_xml_name(base_typeoid, base_typmod)
                    );
                }
            }
        }
        appendStringInfoString(result.as_mut_ptr(), c"</xsd:simpleType>\n".as_ptr());
    }

    (*result.as_ptr()).data
}

/*
 * Map an SQL row to an XML element, taking the row from the active
 * SPI cursor.  See also SQL/XML:2008 section 9.10.
 */
unsafe fn SPI_sql_row_to_xmlelement(
    rownum: uint64,
    result: StringInfo,
    tablename: *mut c_char,
    nulls: bool,
    tableforest: bool,
    targetns: *const c_char,
    top_level: bool,
) {
    let mut i: c_int;
    let xmltn: *mut c_char;

    if !tablename.is_null() {
        xmltn = map_sql_identifier_to_xml_name(tablename, true, false);
    } else {
        if tableforest {
            xmltn = c"row".as_ptr() as *mut c_char;
        } else {
            xmltn = c"table".as_ptr() as *mut c_char;
        }
    }

    if tableforest {
        xmldata_root_element_start(result, xmltn, null(), targetns, top_level);
    } else {
        appendStringInfoString(result, c"<row>\n".as_ptr());
    }

    i = 1;
    while i <= (*(*SPI_tuptable).tupdesc).natts {
        let colname: *mut c_char;
        let colval: Datum;
        /* no initializer in the C: SPI_getbinval() sets it */
        let mut isnull: bool = false;

        colname =
            map_sql_identifier_to_xml_name(SPI_fname((*SPI_tuptable).tupdesc, i), true, false);
        colval = SPI_getbinval(
            *(*SPI_tuptable).vals.add(rownum as usize),
            (*SPI_tuptable).tupdesc,
            i,
            &raw mut isnull,
        );
        if isnull {
            if nulls {
                appendStringInfo!(result, "  <%s xsi:nil=\"true\"/>\n", colname);
            }
        } else {
            appendStringInfo!(
                result,
                "  <%s>%s</%s>\n",
                colname,
                map_sql_value_to_xml_value(colval, SPI_gettypeid((*SPI_tuptable).tupdesc, i), true),
                colname
            );
        }
        i += 1;
    }

    if tableforest {
        xmldata_root_element_end(result, xmltn);
        appendStringInfoChar(result, b'\n' as c_char);
    } else {
        appendStringInfoString(result, c"</row>\n\n".as_ptr());
    }
}

/*
 * XPath related functions
 */

/* #ifdef USE_LIBXML */

/*
 * Convert XML node to text.
 *
 * For attribute and text nodes, return the escaped text.  For anything else,
 * dump the whole subtree.
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_xmlnodetoxmltype(cur: xmlNodePtr, xmlerrcxt: *mut PgXmlErrorContext) -> *mut text {
    /* assigned in the PG_TRY bodies below and read after them */
    let mut result: *mut xmltype = null_mut();

    if (*cur).type_ != XML_ATTRIBUTE_NODE
        && (*cur).type_ != XML_TEXT_NODE
        && (*cur).type_ != XML_NAMESPACE_DECL
    {
        /* volatile in the C: written in the PG_TRY body, read after it */
        let mut nodefree: Option<unsafe extern "C" fn(xmlNodePtr)> = None;
        let mut buf: xmlBufferPtr = null_mut();
        let mut cur_copy: xmlNodePtr = null_mut();

        let mut pg_try = PG_TRY(|| {
            let bytes: c_int;

            buf = xmlBufferCreate();
            if buf.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlBuffer".as_ptr(),
                );
            }

            /*
             * Produce a dump of the node that we can serialize.  xmlNodeDump
             * does that, but the result of that function won't contain
             * namespace definitions from ancestor nodes, so we first do a
             * xmlCopyNode() which duplicates the node along with its required
             * namespace definitions.
             *
             * Some old libxml2 versions such as 2.7.6 produce partially
             * broken XML_DOCUMENT_NODE nodes (unset content field) when
             * copying them.  xmlNodeDump of such a node works fine, but
             * xmlFreeNode crashes; set us up to call xmlFreeDoc instead.
             */
            cur_copy = xmlCopyNode(cur, 1);
            if cur_copy.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not copy node".as_ptr(),
                );
            }
            /*
             * (void (*) (xmlNodePtr)) xmlFreeDoc: the address of xmlFreeDoc
             * converted to the type of nodefree, as the C does.
             */
            nodefree = if (*cur_copy).type_ == XML_DOCUMENT_NODE {
                Some(core::mem::transmute::<
                    unsafe extern "C" fn(xmlDocPtr),
                    unsafe extern "C" fn(xmlNodePtr),
                >(xmlFreeDoc))
            } else {
                Some(xmlFreeNode)
            };

            bytes = xmlNodeDump(buf, null_mut(), cur_copy, 0, 0);
            if bytes == -1 || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not dump node".as_ptr(),
                );
            }

            result = xmlBuffer_to_xmltype(buf);
        });
        PG_FINALLY(&mut pg_try);
        {
            if nodefree.is_some() {
                nodefree.unwrap_unchecked()(cur_copy);
            }
            if !buf.is_null() {
                xmlBufferFree(buf);
            }
        }
        PG_END_TRY(pg_try);
    } else {
        /* volatile in the C: written in the PG_TRY body, read after it */
        let mut str: *mut xmlChar = null_mut();

        let mut pg_try = PG_TRY(|| {
            let escaped: *mut c_char;

            str = xmlXPathCastNodeToString(cur);
            if str.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate xmlChar".as_ptr(),
                );
            }

            /* Here we rely on XML having the same representation as TEXT */
            escaped = escape_xml(str as *const c_char);

            result = cstring_to_text(escaped) as *mut xmltype;
            pfree(escaped.cast());
        });
        PG_FINALLY(&mut pg_try);
        {
            if !str.is_null() {
                xmlFree(str);
            }
        }
        PG_END_TRY(pg_try);
    }

    result
}

/*
 * Convert an XML XPath object (the result of evaluating an XPath expression)
 * to an array of xml values, which are appended to astate.  The function
 * result value is the number of elements in the array.
 *
 * If "astate" is NULL then we don't generate the array value, but we still
 * return the number of elements it would have had.
 *
 * Nodesets are converted to an array containing the nodes' textual
 * representations.  Primitive values (float, double, string) are converted
 * to a single-element array containing the value's string representation.
 */
#[cfg(USE_LIBXML)]
unsafe fn xml_xpathobjtoxmlarray(
    xpathobj: xmlXPathObjectPtr,
    astate: *mut ArrayBuildState,
    xmlerrcxt: *mut PgXmlErrorContext,
) -> c_int {
    pg_func!(xml_xpathobjtoxmlarray);
    let mut result: c_int = 0;
    let mut datum: Datum;
    let datumtype: Oid;
    let result_str: *mut c_char;

    match (*xpathobj).type_ {
        XPATH_NODESET => {
            if !(*xpathobj).nodesetval.is_null() {
                result = (*(*xpathobj).nodesetval).nodeNr;
                if !astate.is_null() {
                    let mut i: c_int;

                    i = 0;
                    while i < result {
                        datum = PointerGetDatum(xml_xmlnodetoxmltype(
                            *(*(*xpathobj).nodesetval).nodeTab.offset(i as isize),
                            xmlerrcxt,
                        ));
                        accumArrayResult(astate, datum, false, XMLOID as Oid, CurrentMemoryContext);
                        i += 1;
                    }
                }
            }
            return result;
        }

        XPATH_BOOLEAN => {
            if astate.is_null() {
                return 1;
            }
            /* boolval is an int, converted to bool by the call */
            datum = BoolGetDatum((*xpathobj).boolval != 0);
            datumtype = BOOLOID as Oid;
        }

        XPATH_NUMBER => {
            if astate.is_null() {
                return 1;
            }
            datum = Float8GetDatum((*xpathobj).floatval);
            datumtype = FLOAT8OID as Oid;
        }

        XPATH_STRING => {
            if astate.is_null() {
                return 1;
            }
            datum = CStringGetDatum((*xpathobj).stringval as *mut c_char);
            datumtype = CSTRINGOID as Oid;
        }

        _ => {
            /* the enum is passed to %d as an int */
            elog!(
                ERROR,
                "xpath expression result type %d is unsupported",
                (*xpathobj).type_ as c_int
            );
            /* return 0;			/* keep compiler quiet */ */
        }
    }

    /* Common code for scalar-value cases */
    result_str = map_sql_value_to_xml_value(datum, datumtype, true);
    datum = PointerGetDatum(cstring_to_xmltype(result_str));
    accumArrayResult(astate, datum, false, XMLOID as Oid, CurrentMemoryContext);
    1
}

/*
 * Common code for xpath() and xmlexists()
 *
 * Evaluate XPath expression and return number of nodes in res_nitems
 * and array of XML values in astate.  Either of those pointers can be
 * NULL if the corresponding result isn't wanted.
 *
 * It is up to the user to ensure that the XML passed is in fact
 * an XML document - XPath doesn't work easily on fragments without
 * a context node being known.
 */
#[cfg(USE_LIBXML)]
unsafe fn xpath_internal(
    xpath_expr_text: *mut text,
    data: *mut xmltype,
    namespaces: *mut ArrayType,
    res_nitems: *mut c_int,
    astate: *mut ArrayBuildState,
) {
    pg_func!(xpath_internal);
    let xmlerrcxt: *mut PgXmlErrorContext;
    /* volatile in the C: written in the PG_TRY body, read after it */
    let mut ctxt: xmlParserCtxtPtr = null_mut();
    let mut doc: xmlDocPtr = null_mut();
    let mut xpathctx: xmlXPathContextPtr = null_mut();
    let mut xpathcomp: xmlXPathCompExprPtr = null_mut();
    let mut xpathobj: xmlXPathObjectPtr = null_mut();
    let datastr: *mut c_char;
    let len: int32;
    let xpath_len: int32;
    let string: *mut xmlChar;
    let xpath_expr: *mut xmlChar;
    let mut xmldecl_len: usize = 0;
    /* assigned in the PG_TRY body: an initializer, which the C's lacks */
    let mut i: c_int = 0;
    let ndim: c_int;
    /*
     * The next three are set through pointers by deconstruct_array_builtin()
     * or assigned in the else branch: initializers, which the C's lack.
     */
    let mut ns_names_uris: *mut Datum = null_mut();
    let mut ns_names_uris_nulls: *mut bool = null_mut();
    let mut ns_count: c_int = 0;

    /*
     * Namespace mappings are passed as text[].  If an empty array is passed
     * (ndim = 0, "0-dimensional"), then there are no namespace mappings.
     * Else, a 2-dimensional array with length of the second axis being equal
     * to 2 should be passed, i.e., every subarray contains 2 elements, the
     * first element defining the name, the second one the URI.  Example:
     * ARRAY[ARRAY['myns', 'http://example.com'], ARRAY['myns2',
     * 'http://example2.com']].
     */
    ndim = if !namespaces.is_null() {
        ARR_NDIM(namespaces)
    } else {
        0
    };
    if ndim != 0 {
        let dims: *mut c_int;

        dims = ARR_DIMS(namespaces);

        if ndim != 2 || *dims.add(1) != 2 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_EXCEPTION),
                errmsg!("invalid array for XML namespace mapping"),
                errdetail!(
                    "The array must be two-dimensional with length of the second axis equal to 2."
                )
            );
        }

        Assert!(ARR_ELEMTYPE(namespaces) == TEXTOID as Oid);

        deconstruct_array_builtin(
            namespaces,
            TEXTOID as Oid,
            &raw mut ns_names_uris,
            &raw mut ns_names_uris_nulls,
            &raw mut ns_count,
        );

        Assert!((ns_count % 2) == 0); /* checked above */
        ns_count /= 2; /* count pairs only */
    } else {
        ns_names_uris = null_mut();
        ns_names_uris_nulls = null_mut();
        ns_count = 0;
    }

    datastr = VARDATA(data);
    /* VARSIZE(data) - VARHDRSZ is computed in size_t, then stored in an int32 */
    len = VARSIZE(data).wrapping_sub(VARHDRSZ as Size) as int32;
    xpath_len = VARSIZE_ANY_EXHDR(xpath_expr_text) as int32;
    if xpath_len == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_XQUERY),
            errmsg!("empty XPath expression")
        );
    }

    string = pg_xmlCharStrndup(datastr, len as usize);
    xpath_expr = pg_xmlCharStrndup(VARDATA_ANY(xpath_expr_text), xpath_len as usize);

    /*
     * In a UTF8 database, skip any xml declaration, which might assert
     * another encoding.  Ignore parse_xml_decl() failure, letting
     * xmlCtxtReadMemory() report parse errors.  Documentation disclaims
     * xpath() support for non-ASCII data in non-UTF8 databases, so leave
     * those scenarios bug-compatible with historical behavior.
     */
    if GetDatabaseEncoding() == PG_UTF8 as c_int {
        parse_xml_decl(
            string,
            &raw mut xmldecl_len,
            null_mut(),
            null_mut(),
            null_mut(),
        );
    }

    xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_ALL).cast::<PgXmlErrorContext>();

    let mut pg_try = PG_TRY(|| {
        xmlInitParser();

        /*
         * redundant XML parsing (two parsings for the same value during one
         * command execution are possible)
         */
        ctxt = xmlNewParserCtxt();
        if ctxt.is_null() || (*xmlerrcxt).err_occurred {
            xml_ereport(
                xmlerrcxt.cast(),
                ERROR,
                ERRCODE_OUT_OF_MEMORY,
                c"could not allocate parser context".as_ptr(),
            );
        }
        /* len - xmldecl_len is computed in size_t and passed to an int */
        doc = xmlCtxtReadMemory(
            ctxt,
            (string as *const c_char).add(xmldecl_len),
            (len as usize).wrapping_sub(xmldecl_len) as c_int,
            null(),
            null(),
            0,
        );
        if doc.is_null() || (*xmlerrcxt).err_occurred {
            xml_ereport(
                xmlerrcxt.cast(),
                ERROR,
                ERRCODE_INVALID_XML_DOCUMENT,
                c"could not parse XML document".as_ptr(),
            );
        }
        xpathctx = xmlXPathNewContext(doc);
        if xpathctx.is_null() || (*xmlerrcxt).err_occurred {
            xml_ereport(
                xmlerrcxt.cast(),
                ERROR,
                ERRCODE_OUT_OF_MEMORY,
                c"could not allocate XPath context".as_ptr(),
            );
        }
        (*xpathctx).node = doc as xmlNodePtr;

        /* register namespaces, if any */
        if ns_count > 0 {
            i = 0;
            while i < ns_count {
                let ns_name: *mut c_char;
                let ns_uri: *mut c_char;

                if *ns_names_uris_nulls.offset((i * 2) as isize)
                    || *ns_names_uris_nulls.offset((i * 2 + 1) as isize)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                        errmsg!("neither namespace name nor URI may be null")
                    );
                }
                ns_name = TextDatumGetCString(*ns_names_uris.offset((i * 2) as isize));
                ns_uri = TextDatumGetCString(*ns_names_uris.offset((i * 2 + 1) as isize));
                if xmlXPathRegisterNs(
                    xpathctx,
                    ns_name as *const xmlChar,
                    ns_uri as *const xmlChar,
                ) != 0
                {
                    /* is this an internal error??? */
                    ereport!(
                        ERROR,
                        errmsg!(
                            "could not register XML namespace with name \"%s\" and URI \"%s\"",
                            ns_name,
                            ns_uri
                        )
                    );
                }
                i += 1;
            }
        }

        /*
         * Note: here and elsewhere, be careful to use xmlXPathCtxtCompile not
         * xmlXPathCompile.  In libxml2 2.13.3 and older, the latter function
         * fails to defend itself against recursion-to-stack-overflow.  See
         * https://gitlab.gnome.org/GNOME/libxml2/-/issues/799
         */
        xpathcomp = xmlXPathCtxtCompile(xpathctx, xpath_expr);
        if xpathcomp.is_null() || (*xmlerrcxt).err_occurred {
            xml_ereport(
                xmlerrcxt.cast(),
                ERROR,
                ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                c"invalid XPath expression".as_ptr(),
            );
        }

        /*
         * Version 2.6.27 introduces a function named
         * xmlXPathCompiledEvalToBoolean, which would be enough for xmlexists,
         * but we can derive the existence by whether any nodes are returned,
         * thereby preventing a library version upgrade and keeping the code
         * the same.
         */
        xpathobj = xmlXPathCompiledEval(xpathcomp, xpathctx);
        if xpathobj.is_null() || (*xmlerrcxt).err_occurred {
            xml_ereport(
                xmlerrcxt.cast(),
                ERROR,
                ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                c"could not create XPath object".as_ptr(),
            );
        }

        /*
         * Extract the results as requested.
         */
        if !res_nitems.is_null() {
            *res_nitems = xml_xpathobjtoxmlarray(xpathobj, astate, xmlerrcxt);
        } else {
            xml_xpathobjtoxmlarray(xpathobj, astate, xmlerrcxt);
        }
    });
    if PG_CATCH(&mut pg_try) {
        if !xpathobj.is_null() {
            xmlXPathFreeObject(xpathobj);
        }
        if !xpathcomp.is_null() {
            xmlXPathFreeCompExpr(xpathcomp);
        }
        if !xpathctx.is_null() {
            xmlXPathFreeContext(xpathctx);
        }
        if !doc.is_null() {
            xmlFreeDoc(doc);
        }
        if !ctxt.is_null() {
            xmlFreeParserCtxt(ctxt);
        }

        pg_xml_done(xmlerrcxt.cast(), true);

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    xmlXPathFreeObject(xpathobj);
    xmlXPathFreeCompExpr(xpathcomp);
    xmlXPathFreeContext(xpathctx);
    xmlFreeDoc(doc);
    xmlFreeParserCtxt(ctxt);

    pg_xml_done(xmlerrcxt.cast(), false);
}
/* #endif							/* USE_LIBXML */ */

/*
 * Evaluate XPath expression and return array of XML values.
 *
 * As we have no support of XQuery sequences yet, this function seems
 * to be the most useful one (array of XML functions plays a role of
 * some kind of substitution for XQuery sequences).
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xpath(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xpath);
    #[cfg(USE_LIBXML)]
    {
        let xpath_expr_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let data: *mut xmltype = PG_GETARG_XML_P(fcinfo, 1);
        let namespaces: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 2);
        let astate: *mut ArrayBuildState;

        astate = initArrayResult(XMLOID as Oid, CurrentMemoryContext, true);
        xpath_internal(xpath_expr_text, data, namespaces, null_mut(), astate);
        makeArrayResult(astate, CurrentMemoryContext)
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    }
}

/*
 * Determines if the node specified by the supplied XPath exists
 * in a given XML document, returning a boolean.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xmlexists(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xmlexists);
    #[cfg(USE_LIBXML)]
    {
        let xpath_expr_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let data: *mut xmltype = PG_GETARG_XML_P(fcinfo, 1);
        /* set through a pointer by xpath_internal(): an initializer, which the C's lacks */
        let mut res_nitems: c_int = 0;

        xpath_internal(
            xpath_expr_text,
            data,
            null_mut(),
            &raw mut res_nitems,
            null_mut(),
        );

        BoolGetDatum(res_nitems > 0)
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    }
}

/*
 * Determines if the node specified by the supplied XPath exists
 * in a given XML document, returning a boolean. Differs from
 * xmlexists as it supports namespaces and is not defined in SQL/XML.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xpath_exists(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xpath_exists);
    #[cfg(USE_LIBXML)]
    {
        let xpath_expr_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let data: *mut xmltype = PG_GETARG_XML_P(fcinfo, 1);
        let namespaces: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 2);
        /* set through a pointer by xpath_internal(): an initializer, which the C's lacks */
        let mut res_nitems: c_int = 0;

        xpath_internal(
            xpath_expr_text,
            data,
            namespaces,
            &raw mut res_nitems,
            null_mut(),
        );

        BoolGetDatum(res_nitems > 0)
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    }
}

/*
 * Functions for checking well-formed-ness
 */

#[cfg(USE_LIBXML)]
unsafe fn wellformed_xml(data: *mut text, xmloption_arg: XmlOptionType) -> bool {
    let doc: xmlDocPtr;
    /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    /*
     * We'll report "true" if no soft error is reported by xml_parse().
     */
    doc = xml_parse(
        data,
        xmloption_arg,
        true,
        GetDatabaseEncoding(),
        null_mut(),
        null_mut(),
        (&raw mut escontext).cast::<Node>(),
    );
    if !doc.is_null() {
        xmlFreeDoc(doc);
    }

    !escontext.error_occurred
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xml_is_well_formed(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xml_is_well_formed);
    #[cfg(USE_LIBXML)]
    {
        let data: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

        /* the int GUC is converted to XmlOptionType by the call */
        BoolGetDatum(wellformed_xml(data, xmloption as XmlOptionType))
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    } /* not USE_LIBXML */
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xml_is_well_formed_document(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xml_is_well_formed_document);
    #[cfg(USE_LIBXML)]
    {
        let data: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

        BoolGetDatum(wellformed_xml(data, XMLOPTION_DOCUMENT))
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    } /* not USE_LIBXML */
}

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
pub unsafe extern "C" fn xml_is_well_formed_content(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(xml_is_well_formed_content);
    #[cfg(USE_LIBXML)]
    {
        let data: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

        BoolGetDatum(wellformed_xml(data, XMLOPTION_CONTENT))
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    } /* not USE_LIBXML */
}

/*
 * support functions for XMLTABLE
 *
 */
/* #ifdef USE_LIBXML */

/*
 * Returns private data from executor state. Ensure validity by check with
 * MAGIC number.
 */
#[cfg(USE_LIBXML)]
#[inline]
unsafe fn GetXmlTableBuilderPrivateData(
    state: *mut TableFuncScanState,
    fname: *const c_char,
) -> *mut XmlTableBuilderData {
    pg_func!(GetXmlTableBuilderPrivateData);
    let result: *mut XmlTableBuilderData;

    if !IsA(state, T_TableFuncScanState) {
        elog!(ERROR, "%s called with invalid TableFuncScanState", fname);
    }
    result = (*state).opaque as *mut XmlTableBuilderData;
    if (*result).magic != XMLTABLE_CONTEXT_MAGIC {
        elog!(ERROR, "%s called with invalid TableFuncScanState", fname);
    }

    result
}
/* #endif */

/*
 * XmlTableInitOpaque
 *		Fill in TableFuncScanState->opaque for XmlTable processor; initialize
 *		the XML parser.
 *
 * Note: Because we call pg_xml_init() here and pg_xml_done() in
 * XmlTableDestroyOpaque, it is critical for robustness that no other
 * executor nodes run until this node is processed to completion.  Caller
 * must execute this to completion (probably filling a tuplestore to exhaust
 * this node in a single pass) instead of using row-per-call mode.
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableInitOpaque(state: *mut TableFuncScanState, natts: c_int) {
    pg_func!(XmlTableInitOpaque);
    #[cfg(USE_LIBXML)]
    {
        /* volatile in the C: written in the PG_TRY body, read after it */
        let mut ctxt: xmlParserCtxtPtr = null_mut();
        let xtCxt: *mut XmlTableBuilderData;
        let xmlerrcxt: *mut PgXmlErrorContext;

        xtCxt = palloc0_object::<XmlTableBuilderData>();
        (*xtCxt).magic = XMLTABLE_CONTEXT_MAGIC;
        (*xtCxt).natts = natts;
        (*xtCxt).xpathscomp = palloc0_array::<xmlXPathCompExprPtr>(natts as Size);

        xmlerrcxt = pg_xml_init(PG_XML_STRICTNESS_ALL).cast::<PgXmlErrorContext>();

        let mut pg_try = PG_TRY(|| {
            xmlInitParser();

            ctxt = xmlNewParserCtxt();
            if ctxt.is_null() || (*xmlerrcxt).err_occurred {
                xml_ereport(
                    xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate parser context".as_ptr(),
                );
            }
        });
        if PG_CATCH(&mut pg_try) {
            if !ctxt.is_null() {
                xmlFreeParserCtxt(ctxt);
            }

            pg_xml_done(xmlerrcxt.cast(), true);

            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        (*xtCxt).xmlerrcxt = xmlerrcxt;
        (*xtCxt).ctxt = ctxt;

        (*state).opaque = xtCxt.cast();
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
    } /* not USE_LIBXML */
}

/*
 * XmlTableSetDocument
 *		Install the input document
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableSetDocument(state: *mut TableFuncScanState, value: Datum) {
    pg_func!(XmlTableSetDocument);
    #[cfg(USE_LIBXML)]
    {
        let xtCxt: *mut XmlTableBuilderData;
        let xmlval: *mut xmltype = DatumGetXmlP(value);
        let str: *mut c_char;
        let xstr: *mut xmlChar;
        let length: c_int;
        /* volatile in the C: written in the PG_TRY body, read after it */
        let mut doc: xmlDocPtr = null_mut();
        let mut xpathcxt: xmlXPathContextPtr = null_mut();

        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableSetDocument".as_ptr());

        /*
         * Use out function for casting to string (remove encoding property). See
         * comment in xml_out.
         */
        str = xml_out_internal(xmlval, 0);

        /* strlen() is a size_t, stored in an int */
        length = strlen(str) as c_int;
        xstr = pg_xmlCharStrndup(str, length as usize);

        let mut pg_try = PG_TRY(|| {
            doc = xmlCtxtReadMemory(
                (*xtCxt).ctxt,
                xstr as *const c_char,
                length,
                null(),
                null(),
                0,
            );
            if doc.is_null() || (*(*xtCxt).xmlerrcxt).err_occurred {
                xml_ereport(
                    (*xtCxt).xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_INVALID_XML_DOCUMENT,
                    c"could not parse XML document".as_ptr(),
                );
            }
            xpathcxt = xmlXPathNewContext(doc);
            if xpathcxt.is_null() || (*(*xtCxt).xmlerrcxt).err_occurred {
                xml_ereport(
                    (*xtCxt).xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_OUT_OF_MEMORY,
                    c"could not allocate XPath context".as_ptr(),
                );
            }
            (*xpathcxt).node = doc as xmlNodePtr;
        });
        if PG_CATCH(&mut pg_try) {
            if !xpathcxt.is_null() {
                xmlXPathFreeContext(xpathcxt);
            }
            if !doc.is_null() {
                xmlFreeDoc(doc);
            }

            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        (*xtCxt).doc = doc;
        (*xtCxt).xpathcxt = xpathcxt;
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
    } /* not USE_LIBXML */
}

/*
 * XmlTableSetNamespace
 *		Add a namespace declaration
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableSetNamespace(
    state: *mut TableFuncScanState,
    name: *const c_char,
    uri: *const c_char,
) {
    pg_func!(XmlTableSetNamespace);
    #[cfg(USE_LIBXML)]
    {
        let xtCxt: *mut XmlTableBuilderData;

        if name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("DEFAULT namespace is not supported")
            );
        }
        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableSetNamespace".as_ptr());

        if xmlXPathRegisterNs(
            (*xtCxt).xpathcxt,
            pg_xmlCharStrndup(name, strlen(name)),
            pg_xmlCharStrndup(uri, strlen(uri)),
        ) != 0
        {
            xml_ereport(
                (*xtCxt).xmlerrcxt.cast(),
                ERROR,
                ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                c"could not set XML namespace".as_ptr(),
            );
        }
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
    } /* not USE_LIBXML */
}

/*
 * XmlTableSetRowFilter
 *		Install the row-filter Xpath expression.
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableSetRowFilter(state: *mut TableFuncScanState, path: *const c_char) {
    pg_func!(XmlTableSetRowFilter);
    #[cfg(USE_LIBXML)]
    {
        let xtCxt: *mut XmlTableBuilderData;
        let xstr: *mut xmlChar;

        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableSetRowFilter".as_ptr());

        if *path == b'\0' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_XQUERY),
                errmsg!("row path filter must not be empty string")
            );
        }

        xstr = pg_xmlCharStrndup(path, strlen(path));

        /* We require XmlTableSetDocument to have been done already */
        Assert!(!(*xtCxt).xpathcxt.is_null());

        (*xtCxt).xpathcomp = xmlXPathCtxtCompile((*xtCxt).xpathcxt, xstr);
        if (*xtCxt).xpathcomp.is_null() || (*(*xtCxt).xmlerrcxt).err_occurred {
            xml_ereport(
                (*xtCxt).xmlerrcxt.cast(),
                ERROR,
                ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                c"invalid XPath expression".as_ptr(),
            );
        }
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
    } /* not USE_LIBXML */
}

/*
 * XmlTableSetColumnFilter
 *		Install the column-filter Xpath expression, for the given column.
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableSetColumnFilter(
    state: *mut TableFuncScanState,
    path: *const c_char,
    colnum: c_int,
) {
    pg_func!(XmlTableSetColumnFilter);
    #[cfg(USE_LIBXML)]
    {
        let xtCxt: *mut XmlTableBuilderData;
        let xstr: *mut xmlChar;

        Assert!(!path.is_null());

        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableSetColumnFilter".as_ptr());

        if *path == b'\0' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_XQUERY),
                errmsg!("column path filter must not be empty string")
            );
        }

        xstr = pg_xmlCharStrndup(path, strlen(path));

        /* We require XmlTableSetDocument to have been done already */
        Assert!(!(*xtCxt).xpathcxt.is_null());

        *(*xtCxt).xpathscomp.offset(colnum as isize) = xmlXPathCtxtCompile((*xtCxt).xpathcxt, xstr);
        if (*(*xtCxt).xpathscomp.offset(colnum as isize)).is_null()
            || (*(*xtCxt).xmlerrcxt).err_occurred
        {
            xml_ereport(
                (*xtCxt).xmlerrcxt.cast(),
                ERROR,
                ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                c"invalid XPath expression".as_ptr(),
            );
        }
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
    } /* not USE_LIBXML */
}

/*
 * XmlTableFetchRow
 *		Prepare the next "current" tuple for upcoming GetValue calls.
 *		Returns false if the row-filter expression returned no more rows.
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableFetchRow(state: *mut TableFuncScanState) -> bool {
    pg_func!(XmlTableFetchRow);
    #[cfg(USE_LIBXML)]
    {
        let xtCxt: *mut XmlTableBuilderData;

        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableFetchRow".as_ptr());

        /* Propagate our own error context to libxml2 */
        xmlSetStructuredErrorFunc((*xtCxt).xmlerrcxt.cast::<c_void>(), Some(xml_errorHandler));

        if (*xtCxt).xpathobj.is_null() {
            (*xtCxt).xpathobj = xmlXPathCompiledEval((*xtCxt).xpathcomp, (*xtCxt).xpathcxt);
            if (*xtCxt).xpathobj.is_null() || (*(*xtCxt).xmlerrcxt).err_occurred {
                xml_ereport(
                    (*xtCxt).xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                    c"could not create XPath object".as_ptr(),
                );
            }

            (*xtCxt).row_count = 0;
        }

        if (*(*xtCxt).xpathobj).type_ == XPATH_NODESET {
            if !(*(*xtCxt).xpathobj).nodesetval.is_null() {
                /* xtCxt->row_count++ < nodeNr: the int is converted to long */
                let row_count: c_long = (*xtCxt).row_count;

                (*xtCxt).row_count = row_count + 1;
                if row_count < (*(*(*xtCxt).xpathobj).nodesetval).nodeNr as c_long {
                    return true;
                }
            }
        }

        false
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return false; */
    } /* not USE_LIBXML */
}

/*
 * XmlTableGetValue
 *		Return the value for column number 'colnum' for the current row.  If
 *		column -1 is requested, return representation of the whole row.
 *
 * This leaks memory, so be sure to reset often the context in which it's
 * called.
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableGetValue(
    state: *mut TableFuncScanState,
    colnum: c_int,
    typid: Oid,
    typmod: int32,
    isnull: *mut bool,
) -> Datum {
    pg_func!(XmlTableGetValue);
    #[cfg(USE_LIBXML)]
    {
        /* written in the PG_TRY body and read after it */
        let mut result: Datum = 0 as Datum;
        let xtCxt: *mut XmlTableBuilderData;
        /* volatile in the C: written in the PG_TRY body, read after it */
        let mut xpathobj: xmlXPathObjectPtr = null_mut();

        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableGetValue".as_ptr());

        Assert!(
            !(*xtCxt).xpathobj.is_null()
                && (*(*xtCxt).xpathobj).type_ == XPATH_NODESET
                && !(*(*xtCxt).xpathobj).nodesetval.is_null()
        );

        /* Propagate our own error context to libxml2 */
        xmlSetStructuredErrorFunc((*xtCxt).xmlerrcxt.cast::<c_void>(), Some(xml_errorHandler));

        *isnull = false;

        Assert!(!(*(*xtCxt).xpathscomp.offset(colnum as isize)).is_null());

        let mut pg_try = PG_TRY(|| {
            let cur: xmlNodePtr;
            let mut cstr: *mut c_char = null_mut();

            /* Set current node as entry point for XPath evaluation */
            cur = *(*(*(*xtCxt).xpathobj).nodesetval)
                .nodeTab
                .offset(((*xtCxt).row_count - 1) as isize);
            (*(*xtCxt).xpathcxt).node = cur;

            /* Evaluate column path */
            xpathobj = xmlXPathCompiledEval(
                *(*xtCxt).xpathscomp.offset(colnum as isize),
                (*xtCxt).xpathcxt,
            );
            if xpathobj.is_null() || (*(*xtCxt).xmlerrcxt).err_occurred {
                xml_ereport(
                    (*xtCxt).xmlerrcxt.cast(),
                    ERROR,
                    ERRCODE_INVALID_ARGUMENT_FOR_XQUERY,
                    c"could not create XPath object".as_ptr(),
                );
            }

            /*
             * There are four possible cases, depending on the number of nodes
             * returned by the XPath expression and the type of the target column:
             * a) XPath returns no nodes.  b) The target type is XML (return all
             * as XML).  For non-XML return types:  c) One node (return content).
             * d) Multiple nodes (error).
             */
            if (*xpathobj).type_ == XPATH_NODESET {
                let mut count: c_int = 0;

                if !(*xpathobj).nodesetval.is_null() {
                    count = (*(*xpathobj).nodesetval).nodeNr;
                }

                if (*xpathobj).nodesetval.is_null() || count == 0 {
                    *isnull = true;
                } else {
                    if typid == XMLOID as Oid {
                        let mut textstr: *mut text;
                        let mut str = MaybeUninit::<StringInfoData>::uninit();

                        /* Concatenate serialized values */
                        initStringInfo(str.as_mut_ptr());
                        let mut i: c_int = 0;
                        while i < count {
                            textstr = xml_xmlnodetoxmltype(
                                *(*(*xpathobj).nodesetval).nodeTab.offset(i as isize),
                                (*xtCxt).xmlerrcxt,
                            );

                            appendStringInfoText(str.as_mut_ptr(), textstr);
                            i += 1;
                        }
                        cstr = (*str.as_ptr()).data;
                    } else {
                        let str: *mut xmlChar;

                        if count > 1 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_CARDINALITY_VIOLATION),
                                errmsg!("more than one value returned by column XPath expression")
                            );
                        }

                        str = xmlXPathCastNodeSetToString((*xpathobj).nodesetval);
                        cstr = if !str.is_null() {
                            xml_pstrdup_and_free(str)
                        } else {
                            c"".as_ptr() as *mut c_char
                        };
                    }
                }
            } else if (*xpathobj).type_ == XPATH_STRING {
                /* Content should be escaped when target will be XML */
                if typid == XMLOID as Oid {
                    cstr = escape_xml((*xpathobj).stringval as *const c_char);
                } else {
                    cstr = (*xpathobj).stringval as *mut c_char;
                }
            } else if (*xpathobj).type_ == XPATH_BOOLEAN {
                let mut typcategory: c_char = 0;
                let mut typispreferred: bool = false;
                let str: *mut xmlChar;

                /* Allow implicit casting from boolean to numbers */
                get_type_category_preferred(typid, &raw mut typcategory, &raw mut typispreferred);

                if typcategory != TYPCATEGORY_NUMERIC as c_char {
                    str = xmlXPathCastBooleanToString((*xpathobj).boolval);
                } else {
                    str = xmlXPathCastNumberToString(xmlXPathCastBooleanToNumber(
                        (*xpathobj).boolval,
                    ));
                }

                cstr = xml_pstrdup_and_free(str);
            } else if (*xpathobj).type_ == XPATH_NUMBER {
                let str: *mut xmlChar;

                str = xmlXPathCastNumberToString((*xpathobj).floatval);
                cstr = xml_pstrdup_and_free(str);
            } else {
                elog!(ERROR, "unexpected XPath object type %u", (*xpathobj).type_);
            }

            /*
             * By here, either cstr contains the result value, or the isnull flag
             * has been set.
             */
            Assert!(!cstr.is_null() || *isnull);

            if !*isnull {
                result = InputFunctionCall(
                    (*state).in_functions.offset(colnum as isize),
                    cstr,
                    *(*state).typioparams.offset(colnum as isize),
                    typmod,
                );
            }
        });
        PG_FINALLY(&mut pg_try);
        {
            if !xpathobj.is_null() {
                xmlXPathFreeObject(xpathobj);
            }
        }
        PG_END_TRY(pg_try);

        result
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
        /* return 0; */
    } /* not USE_LIBXML */
}

/*
 * XmlTableDestroyOpaque
 *		Release all libxml2 resources
 */
#[cfg_attr(not(USE_LIBXML), allow(unused_variables))]
unsafe extern "C" fn XmlTableDestroyOpaque(state: *mut TableFuncScanState) {
    pg_func!(XmlTableDestroyOpaque);
    #[cfg(USE_LIBXML)]
    {
        let xtCxt: *mut XmlTableBuilderData;

        xtCxt = GetXmlTableBuilderPrivateData(state, c"XmlTableDestroyOpaque".as_ptr());

        /* Propagate our own error context to libxml2 */
        xmlSetStructuredErrorFunc((*xtCxt).xmlerrcxt.cast::<c_void>(), Some(xml_errorHandler));

        if !(*xtCxt).xpathscomp.is_null() {
            let mut i: c_int;

            i = 0;
            while i < (*xtCxt).natts {
                if !(*(*xtCxt).xpathscomp.offset(i as isize)).is_null() {
                    xmlXPathFreeCompExpr(*(*xtCxt).xpathscomp.offset(i as isize));
                }
                i += 1;
            }
        }

        if !(*xtCxt).xpathobj.is_null() {
            xmlXPathFreeObject((*xtCxt).xpathobj);
        }
        if !(*xtCxt).xpathcomp.is_null() {
            xmlXPathFreeCompExpr((*xtCxt).xpathcomp);
        }
        if !(*xtCxt).xpathcxt.is_null() {
            xmlXPathFreeContext((*xtCxt).xpathcxt);
        }
        if !(*xtCxt).doc.is_null() {
            xmlFreeDoc((*xtCxt).doc);
        }
        if !(*xtCxt).ctxt.is_null() {
            xmlFreeParserCtxt((*xtCxt).ctxt);
        }

        pg_xml_done((*xtCxt).xmlerrcxt.cast(), true);

        /* not valid anymore */
        (*xtCxt).magic = 0;
        (*state).opaque = null_mut();
    }
    #[cfg(not(USE_LIBXML))]
    {
        NO_XML_SUPPORT!();
    } /* not USE_LIBXML */
}
