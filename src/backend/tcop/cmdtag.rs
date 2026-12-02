/*-------------------------------------------------------------------------
 *
 * cmdtag.rs
 *	  Data and routines for commandtag names and enumeration.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/tcop/cmdtag.rs
 *
 * Ported from cmdtag.c.
 *
 * Port notes.
 *
 * tag_behavior is built, as in the C, from the rows of tcop/cmdtaglist.h.
 * The rows below are that header's PG_CMDTAG lines copied verbatim, in
 * order, inside the invocation of a private macro that does what the C's
 * PG_CMDTAG does: one CommandTagBehavior per row, with namelen set to
 * sizeof(name) - 1.  The same macro checks at compile time that the k-th
 * row's symbol is the enum value k that the bindings give it (the C enum
 * CommandTag is built from the same header), so the enum values index the
 * table as in the C.  The names and flags were compared with the header by
 * script.  The table is static const in the C; a Rust static must be Sync,
 * which a struct holding a raw pointer is not, and every name points to a
 * string literal that nothing writes through.
 *
 * The C indexes tag_behavior with the CommandTag it is given, unchecked;
 * the port does the same with pointer arithmetic.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{offset_of, size_of};

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(InitializeQueryCompletion(_));
pg_check_decl!(GetCommandTagName(_));
pg_check_decl!(GetCommandTagNameAndLen(_, _));
pg_check_decl!(command_tag_display_rowcount(_));
pg_check_decl!(command_tag_event_trigger_ok(_));
pg_check_decl!(command_tag_table_rewrite_ok(_));
pg_check_decl!(GetCommandTagEnum(_));
pg_check_decl!(BuildQueryCompletionString(_, _, _));

#[repr(C)]
struct CommandTagBehavior {
    name: *const c_char, /* tag name, e.g. "SELECT" */
    namelen: uint8,      /* set to strlen(name) */
    event_trigger_ok: bool,
    table_rewrite_ok: bool,
    display_rowcount: bool, /* should the number of rows affected be
                             * shown in the command completion string */
}

/* The C's layout (clang and gcc, LP64): a pointer and four bytes. */
const _: () = assert!(size_of::<CommandTagBehavior>() == 16);
const _: () = assert!(offset_of!(CommandTagBehavior, name) == 0);
const _: () = assert!(offset_of!(CommandTagBehavior, namelen) == 8);
const _: () = assert!(offset_of!(CommandTagBehavior, event_trigger_ok) == 9);
const _: () = assert!(offset_of!(CommandTagBehavior, table_rewrite_ok) == 10);
const _: () = assert!(offset_of!(CommandTagBehavior, display_rowcount) == 11);

/*
 * #define PG_CMDTAG(tag, name, evtrgok, rwrok, rowcnt) \
 *	{ name, (uint8) (sizeof(name) - 1), evtrgok, rwrok, rowcnt },
 *
 * static const CommandTagBehavior tag_behavior[] = {
 * #include "tcop/cmdtaglist.h"
 * };
 */
macro_rules! tag_behavior_from_cmdtaglist {
    ($(PG_CMDTAG($tag:ident, $name:literal, $evtrgok:literal, $rwrok:literal, $rowcnt:literal))*) => {
        struct TagBehavior([CommandTagBehavior; [$($tag),*].len()]);

        unsafe impl Sync for TagBehavior {}

        static tag_behavior: TagBehavior = TagBehavior([$(
            CommandTagBehavior {
                name: concat!($name, "\0").as_ptr().cast::<c_char>(),
                namelen: (concat!($name, "\0").len() - 1) as uint8,
                event_trigger_ok: $evtrgok,
                table_rewrite_ok: $rwrok,
                display_rowcount: $rowcnt,
            },
        )*]);

        /* the k-th row is enum CommandTag's value k */
        const _: () = {
            let tags: [CommandTag; [$($tag),*].len()] = [$($tag),*];
            let mut k: usize = 0;
            while k < tags.len() {
                assert!(tags[k] as usize == k);
                k += 1;
            }
        };
    };
}

tag_behavior_from_cmdtaglist! {
    PG_CMDTAG(CMDTAG_UNKNOWN, "???", false, false, false)
    PG_CMDTAG(CMDTAG_ALTER_ACCESS_METHOD, "ALTER ACCESS METHOD", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_AGGREGATE, "ALTER AGGREGATE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_CAST, "ALTER CAST", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_COLLATION, "ALTER COLLATION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_CONSTRAINT, "ALTER CONSTRAINT", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_CONVERSION, "ALTER CONVERSION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_DATABASE, "ALTER DATABASE", false, false, false)
    PG_CMDTAG(CMDTAG_ALTER_DEFAULT_PRIVILEGES, "ALTER DEFAULT PRIVILEGES", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_DOMAIN, "ALTER DOMAIN", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_EVENT_TRIGGER, "ALTER EVENT TRIGGER", false, false, false)
    PG_CMDTAG(CMDTAG_ALTER_EXTENSION, "ALTER EXTENSION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_FOREIGN_DATA_WRAPPER, "ALTER FOREIGN DATA WRAPPER", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_FOREIGN_TABLE, "ALTER FOREIGN TABLE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_FUNCTION, "ALTER FUNCTION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_INDEX, "ALTER INDEX", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_LANGUAGE, "ALTER LANGUAGE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_LARGE_OBJECT, "ALTER LARGE OBJECT", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_MATERIALIZED_VIEW, "ALTER MATERIALIZED VIEW", true, true, false)
    PG_CMDTAG(CMDTAG_ALTER_OPERATOR, "ALTER OPERATOR", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_OPERATOR_CLASS, "ALTER OPERATOR CLASS", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_OPERATOR_FAMILY, "ALTER OPERATOR FAMILY", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_POLICY, "ALTER POLICY", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_PROCEDURE, "ALTER PROCEDURE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_PUBLICATION, "ALTER PUBLICATION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_ROLE, "ALTER ROLE", false, false, false)
    PG_CMDTAG(CMDTAG_ALTER_ROUTINE, "ALTER ROUTINE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_RULE, "ALTER RULE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_SCHEMA, "ALTER SCHEMA", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_SEQUENCE, "ALTER SEQUENCE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_SERVER, "ALTER SERVER", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_STATISTICS, "ALTER STATISTICS", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_SUBSCRIPTION, "ALTER SUBSCRIPTION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_SYSTEM, "ALTER SYSTEM", false, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TABLE, "ALTER TABLE", true, true, false)
    PG_CMDTAG(CMDTAG_ALTER_TABLESPACE, "ALTER TABLESPACE", false, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TEXT_SEARCH_CONFIGURATION, "ALTER TEXT SEARCH CONFIGURATION", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TEXT_SEARCH_DICTIONARY, "ALTER TEXT SEARCH DICTIONARY", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TEXT_SEARCH_PARSER, "ALTER TEXT SEARCH PARSER", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TEXT_SEARCH_TEMPLATE, "ALTER TEXT SEARCH TEMPLATE", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TRANSFORM, "ALTER TRANSFORM", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TRIGGER, "ALTER TRIGGER", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_TYPE, "ALTER TYPE", true, true, false)
    PG_CMDTAG(CMDTAG_ALTER_USER_MAPPING, "ALTER USER MAPPING", true, false, false)
    PG_CMDTAG(CMDTAG_ALTER_VIEW, "ALTER VIEW", true, false, false)
    PG_CMDTAG(CMDTAG_ANALYZE, "ANALYZE", false, false, false)
    PG_CMDTAG(CMDTAG_BEGIN, "BEGIN", false, false, false)
    PG_CMDTAG(CMDTAG_CALL, "CALL", false, false, false)
    PG_CMDTAG(CMDTAG_CHECKPOINT, "CHECKPOINT", false, false, false)
    PG_CMDTAG(CMDTAG_CLOSE, "CLOSE", false, false, false)
    PG_CMDTAG(CMDTAG_CLOSE_CURSOR, "CLOSE CURSOR", false, false, false)
    PG_CMDTAG(CMDTAG_CLOSE_CURSOR_ALL, "CLOSE CURSOR ALL", false, false, false)
    PG_CMDTAG(CMDTAG_CLUSTER, "CLUSTER", false, false, false)
    PG_CMDTAG(CMDTAG_COMMENT, "COMMENT", true, false, false)
    PG_CMDTAG(CMDTAG_COMMIT, "COMMIT", false, false, false)
    PG_CMDTAG(CMDTAG_COMMIT_PREPARED, "COMMIT PREPARED", false, false, false)
    PG_CMDTAG(CMDTAG_COPY, "COPY", false, false, true)
    PG_CMDTAG(CMDTAG_COPY_FROM, "COPY FROM", false, false, false)
    PG_CMDTAG(CMDTAG_CREATE_ACCESS_METHOD, "CREATE ACCESS METHOD", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_AGGREGATE, "CREATE AGGREGATE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_CAST, "CREATE CAST", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_COLLATION, "CREATE COLLATION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_CONSTRAINT, "CREATE CONSTRAINT", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_CONVERSION, "CREATE CONVERSION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_DATABASE, "CREATE DATABASE", false, false, false)
    PG_CMDTAG(CMDTAG_CREATE_DOMAIN, "CREATE DOMAIN", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_EVENT_TRIGGER, "CREATE EVENT TRIGGER", false, false, false)
    PG_CMDTAG(CMDTAG_CREATE_EXTENSION, "CREATE EXTENSION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_FOREIGN_DATA_WRAPPER, "CREATE FOREIGN DATA WRAPPER", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_FOREIGN_TABLE, "CREATE FOREIGN TABLE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_FUNCTION, "CREATE FUNCTION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_INDEX, "CREATE INDEX", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_LANGUAGE, "CREATE LANGUAGE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_MATERIALIZED_VIEW, "CREATE MATERIALIZED VIEW", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_OPERATOR, "CREATE OPERATOR", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_OPERATOR_CLASS, "CREATE OPERATOR CLASS", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_OPERATOR_FAMILY, "CREATE OPERATOR FAMILY", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_POLICY, "CREATE POLICY", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_PROCEDURE, "CREATE PROCEDURE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_PUBLICATION, "CREATE PUBLICATION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_ROLE, "CREATE ROLE", false, false, false)
    PG_CMDTAG(CMDTAG_CREATE_ROUTINE, "CREATE ROUTINE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_RULE, "CREATE RULE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_SCHEMA, "CREATE SCHEMA", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_SEQUENCE, "CREATE SEQUENCE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_SERVER, "CREATE SERVER", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_STATISTICS, "CREATE STATISTICS", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_SUBSCRIPTION, "CREATE SUBSCRIPTION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TABLE, "CREATE TABLE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TABLE_AS, "CREATE TABLE AS", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TABLESPACE, "CREATE TABLESPACE", false, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TEXT_SEARCH_CONFIGURATION, "CREATE TEXT SEARCH CONFIGURATION", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TEXT_SEARCH_DICTIONARY, "CREATE TEXT SEARCH DICTIONARY", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TEXT_SEARCH_PARSER, "CREATE TEXT SEARCH PARSER", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TEXT_SEARCH_TEMPLATE, "CREATE TEXT SEARCH TEMPLATE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TRANSFORM, "CREATE TRANSFORM", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TRIGGER, "CREATE TRIGGER", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_TYPE, "CREATE TYPE", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_USER_MAPPING, "CREATE USER MAPPING", true, false, false)
    PG_CMDTAG(CMDTAG_CREATE_VIEW, "CREATE VIEW", true, false, false)
    PG_CMDTAG(CMDTAG_DEALLOCATE, "DEALLOCATE", false, false, false)
    PG_CMDTAG(CMDTAG_DEALLOCATE_ALL, "DEALLOCATE ALL", false, false, false)
    PG_CMDTAG(CMDTAG_DECLARE_CURSOR, "DECLARE CURSOR", false, false, false)
    PG_CMDTAG(CMDTAG_DELETE, "DELETE", false, false, true)
    PG_CMDTAG(CMDTAG_DISCARD, "DISCARD", false, false, false)
    PG_CMDTAG(CMDTAG_DISCARD_ALL, "DISCARD ALL", false, false, false)
    PG_CMDTAG(CMDTAG_DISCARD_PLANS, "DISCARD PLANS", false, false, false)
    PG_CMDTAG(CMDTAG_DISCARD_SEQUENCES, "DISCARD SEQUENCES", false, false, false)
    PG_CMDTAG(CMDTAG_DISCARD_TEMP, "DISCARD TEMP", false, false, false)
    PG_CMDTAG(CMDTAG_DO, "DO", false, false, false)
    PG_CMDTAG(CMDTAG_DROP_ACCESS_METHOD, "DROP ACCESS METHOD", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_AGGREGATE, "DROP AGGREGATE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_CAST, "DROP CAST", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_COLLATION, "DROP COLLATION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_CONSTRAINT, "DROP CONSTRAINT", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_CONVERSION, "DROP CONVERSION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_DATABASE, "DROP DATABASE", false, false, false)
    PG_CMDTAG(CMDTAG_DROP_DOMAIN, "DROP DOMAIN", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_EVENT_TRIGGER, "DROP EVENT TRIGGER", false, false, false)
    PG_CMDTAG(CMDTAG_DROP_EXTENSION, "DROP EXTENSION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_FOREIGN_DATA_WRAPPER, "DROP FOREIGN DATA WRAPPER", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_FOREIGN_TABLE, "DROP FOREIGN TABLE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_FUNCTION, "DROP FUNCTION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_INDEX, "DROP INDEX", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_LANGUAGE, "DROP LANGUAGE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_MATERIALIZED_VIEW, "DROP MATERIALIZED VIEW", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_OPERATOR, "DROP OPERATOR", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_OPERATOR_CLASS, "DROP OPERATOR CLASS", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_OPERATOR_FAMILY, "DROP OPERATOR FAMILY", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_OWNED, "DROP OWNED", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_POLICY, "DROP POLICY", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_PROCEDURE, "DROP PROCEDURE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_PUBLICATION, "DROP PUBLICATION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_ROLE, "DROP ROLE", false, false, false)
    PG_CMDTAG(CMDTAG_DROP_ROUTINE, "DROP ROUTINE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_RULE, "DROP RULE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_SCHEMA, "DROP SCHEMA", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_SEQUENCE, "DROP SEQUENCE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_SERVER, "DROP SERVER", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_STATISTICS, "DROP STATISTICS", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_SUBSCRIPTION, "DROP SUBSCRIPTION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TABLE, "DROP TABLE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TABLESPACE, "DROP TABLESPACE", false, false, false)
    PG_CMDTAG(CMDTAG_DROP_TEXT_SEARCH_CONFIGURATION, "DROP TEXT SEARCH CONFIGURATION", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TEXT_SEARCH_DICTIONARY, "DROP TEXT SEARCH DICTIONARY", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TEXT_SEARCH_PARSER, "DROP TEXT SEARCH PARSER", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TEXT_SEARCH_TEMPLATE, "DROP TEXT SEARCH TEMPLATE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TRANSFORM, "DROP TRANSFORM", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TRIGGER, "DROP TRIGGER", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_TYPE, "DROP TYPE", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_USER_MAPPING, "DROP USER MAPPING", true, false, false)
    PG_CMDTAG(CMDTAG_DROP_VIEW, "DROP VIEW", true, false, false)
    PG_CMDTAG(CMDTAG_EXECUTE, "EXECUTE", false, false, false)
    PG_CMDTAG(CMDTAG_EXPLAIN, "EXPLAIN", false, false, false)
    PG_CMDTAG(CMDTAG_FETCH, "FETCH", false, false, true)
    PG_CMDTAG(CMDTAG_GRANT, "GRANT", true, false, false)
    PG_CMDTAG(CMDTAG_GRANT_ROLE, "GRANT ROLE", false, false, false)
    PG_CMDTAG(CMDTAG_IMPORT_FOREIGN_SCHEMA, "IMPORT FOREIGN SCHEMA", true, false, false)
    PG_CMDTAG(CMDTAG_INSERT, "INSERT", false, false, true)
    PG_CMDTAG(CMDTAG_LISTEN, "LISTEN", false, false, false)
    PG_CMDTAG(CMDTAG_LOAD, "LOAD", false, false, false)
    PG_CMDTAG(CMDTAG_LOCK_TABLE, "LOCK TABLE", false, false, false)
    PG_CMDTAG(CMDTAG_LOGIN, "LOGIN", true, false, false)
    PG_CMDTAG(CMDTAG_MERGE, "MERGE", false, false, true)
    PG_CMDTAG(CMDTAG_MOVE, "MOVE", false, false, true)
    PG_CMDTAG(CMDTAG_NOTIFY, "NOTIFY", false, false, false)
    PG_CMDTAG(CMDTAG_PREPARE, "PREPARE", false, false, false)
    PG_CMDTAG(CMDTAG_PREPARE_TRANSACTION, "PREPARE TRANSACTION", false, false, false)
    PG_CMDTAG(CMDTAG_REASSIGN_OWNED, "REASSIGN OWNED", false, false, false)
    PG_CMDTAG(CMDTAG_REFRESH_MATERIALIZED_VIEW, "REFRESH MATERIALIZED VIEW", true, false, false)
    PG_CMDTAG(CMDTAG_REINDEX, "REINDEX", true, false, false)
    PG_CMDTAG(CMDTAG_RELEASE, "RELEASE", false, false, false)
    PG_CMDTAG(CMDTAG_REPACK, "REPACK", false, false, false)
    PG_CMDTAG(CMDTAG_RESET, "RESET", false, false, false)
    PG_CMDTAG(CMDTAG_REVOKE, "REVOKE", true, false, false)
    PG_CMDTAG(CMDTAG_REVOKE_ROLE, "REVOKE ROLE", false, false, false)
    PG_CMDTAG(CMDTAG_ROLLBACK, "ROLLBACK", false, false, false)
    PG_CMDTAG(CMDTAG_ROLLBACK_PREPARED, "ROLLBACK PREPARED", false, false, false)
    PG_CMDTAG(CMDTAG_SAVEPOINT, "SAVEPOINT", false, false, false)
    PG_CMDTAG(CMDTAG_SECURITY_LABEL, "SECURITY LABEL", true, false, false)
    PG_CMDTAG(CMDTAG_SELECT, "SELECT", false, false, true)
    PG_CMDTAG(CMDTAG_SELECT_FOR_KEY_SHARE, "SELECT FOR KEY SHARE", false, false, false)
    PG_CMDTAG(CMDTAG_SELECT_FOR_NO_KEY_UPDATE, "SELECT FOR NO KEY UPDATE", false, false, false)
    PG_CMDTAG(CMDTAG_SELECT_FOR_SHARE, "SELECT FOR SHARE", false, false, false)
    PG_CMDTAG(CMDTAG_SELECT_FOR_UPDATE, "SELECT FOR UPDATE", false, false, false)
    PG_CMDTAG(CMDTAG_SELECT_INTO, "SELECT INTO", true, false, false)
    PG_CMDTAG(CMDTAG_SET, "SET", false, false, false)
    PG_CMDTAG(CMDTAG_SET_CONSTRAINTS, "SET CONSTRAINTS", false, false, false)
    PG_CMDTAG(CMDTAG_SHOW, "SHOW", false, false, false)
    PG_CMDTAG(CMDTAG_START_TRANSACTION, "START TRANSACTION", false, false, false)
    PG_CMDTAG(CMDTAG_TRUNCATE_TABLE, "TRUNCATE TABLE", false, false, false)
    PG_CMDTAG(CMDTAG_UNLISTEN, "UNLISTEN", false, false, false)
    PG_CMDTAG(CMDTAG_UPDATE, "UPDATE", false, false, true)
    PG_CMDTAG(CMDTAG_VACUUM, "VACUUM", false, false, false)
    PG_CMDTAG(CMDTAG_WAIT, "WAIT", false, false, false)
}

/* lengthof(tag_behavior) */
const tag_behavior_len: usize = tag_behavior.0.len();

/* &tag_behavior[commandTag], unchecked as in the C */
#[inline(always)]
unsafe fn tag_behavior_entry(commandTag: CommandTag) -> *const CommandTagBehavior {
    tag_behavior.0.as_ptr().add(commandTag as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeQueryCompletion(qc: *mut QueryCompletion) {
    (*qc).commandTag = CMDTAG_UNKNOWN;
    (*qc).nprocessed = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCommandTagName(commandTag: CommandTag) -> *const c_char {
    (*tag_behavior_entry(commandTag)).name
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCommandTagNameAndLen(
    commandTag: CommandTag,
    len: *mut Size,
) -> *const c_char {
    *len = (*tag_behavior_entry(commandTag)).namelen as Size;
    (*tag_behavior_entry(commandTag)).name
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn command_tag_display_rowcount(commandTag: CommandTag) -> bool {
    (*tag_behavior_entry(commandTag)).display_rowcount
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn command_tag_event_trigger_ok(commandTag: CommandTag) -> bool {
    (*tag_behavior_entry(commandTag)).event_trigger_ok
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn command_tag_table_rewrite_ok(commandTag: CommandTag) -> bool {
    (*tag_behavior_entry(commandTag)).table_rewrite_ok
}

/*
 * Search CommandTag by name
 *
 * Returns CommandTag, or CMDTAG_UNKNOWN if not recognized
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCommandTagEnum(commandname: *const c_char) -> CommandTag {
    let mut base: *const CommandTagBehavior;
    let mut last: *const CommandTagBehavior;
    let mut position: *const CommandTagBehavior;
    let mut result: c_int;

    if commandname.is_null() || *commandname == b'\0' as c_char {
        return CMDTAG_UNKNOWN;
    }

    base = tag_behavior.0.as_ptr();
    last = tag_behavior.0.as_ptr().add(tag_behavior_len - 1);
    while last >= base {
        position = base.offset(last.offset_from(base) >> 1);
        result = pg_strcasecmp(commandname, (*position).name);
        if result == 0 {
            return position.offset_from(tag_behavior.0.as_ptr()) as CommandTag;
        } else if result < 0 {
            /* one before the table's first row, as in the C, when position is it */
            last = position.wrapping_sub(1);
        } else {
            base = position.wrapping_add(1);
        }
    }
    CMDTAG_UNKNOWN
}

/*
 * BuildQueryCompletionString
 *		Build a string containing the command tag name with the
 *		QueryCompletion's nprocessed for command tags with display_rowcount
 *		set.  Returns the strlen of the constructed string.
 *
 * The caller must ensure that buff is at least COMPLETION_TAG_BUFSIZE bytes.
 *
 * If nameonly is true, then the constructed string will contain only the tag
 * name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildQueryCompletionString(
    buff: *mut c_char,
    qc: *const QueryCompletion,
    nameonly: bool,
) -> Size {
    let tag: CommandTag = (*qc).commandTag;
    let mut taglen: Size = 0;
    let tagname: *const c_char = GetCommandTagNameAndLen(tag, &raw mut taglen);
    let mut bufp: *mut c_char;

    /*
     * We assume the tagname is plain ASCII and therefore requires no encoding
     * conversion.
     */
    memcpy(buff.cast(), tagname.cast(), taglen);
    bufp = buff.add(taglen);

    /* ensure that the tagname isn't long enough to overrun the buffer */
    Assert!(taglen <= (COMPLETION_TAG_BUFSIZE - MAXINT8LEN - 4) as Size);

    /*
     * In PostgreSQL versions 11 and earlier, it was possible to create a
     * table WITH OIDS.  When inserting into such a table, INSERT used to
     * include the Oid of the inserted record in the completion tag.  To
     * maintain compatibility in the wire protocol, we now write a "0" (for
     * InvalidOid) in the location where we once wrote the new record's Oid.
     */
    if command_tag_display_rowcount(tag) && !nameonly {
        if tag == CMDTAG_INSERT {
            *bufp = b' ' as c_char;
            bufp = bufp.add(1);
            *bufp = b'0' as c_char;
            bufp = bufp.add(1);
        }
        *bufp = b' ' as c_char;
        bufp = bufp.add(1);
        bufp = bufp.offset(pg_ulltoa_n((*qc).nprocessed, bufp) as isize);
    }

    /* and finally, NUL terminate the string */
    *bufp = b'\0' as c_char;

    Assert!(bufp.offset_from(buff) as usize == strlen(buff));

    bufp.offset_from(buff) as Size
}
