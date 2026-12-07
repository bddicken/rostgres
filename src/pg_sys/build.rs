//! Generates Rust declarations for the backend's C headers with bindgen.
//!
//! Inputs, all overridable from the environment (Meson sets them):
//!   PG_SOURCE_DIR  top of the source tree       (default: two levels up)
//!   PG_BUILD_DIR   Meson build directory        (default: $PG_SOURCE_DIR/build)
//!   BINDGEN        bindgen executable           (default: "bindgen")
//!
//! The build directory is needed for pg_config.h and the other generated
//! headers, so Meson must have produced those first.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Items bindgen would emit that pg_sys defines by hand instead.
///
/// Bindgen evaluates an object-like macro to a bare integer and loses the C
/// type (`((Oid) 0)` comes out as a signed int).  Any constant whose C
/// definition carries a cast, a suffix, sizeof or offsetof belongs here, with
/// a correctly typed twin under include/.
const BLOCKLIST: &[&str] = &[
    // storage/fd.h: 0x80000000, an unsigned int, where it stands in for
    // O_DIRECT (macOS); O_DIRECT, an int, elsewhere.  Typed twin in
    // include/storage/fd.rs.
    "PG_O_DIRECT",
    // common/hashfn_unstable.h
    "FH_SIZEOF_ACCUM",
    // access/brin_page.h
    "REVMAP_CONTENT_SIZE",
    "REVMAP_PAGE_MAXITEMS",
    // access/commit_ts.h
    "SizeOfCommitTsTruncate",
    // access/detoast.h
    "TOAST_POINTER_SIZE",
    "INDIRECT_POINTER_SIZE",
    // access/brin_tuple.h
    "SizeOfBrinTuple",
    // access/brin_xlog.h
    "SizeOfBrinCreateIdx",
    "SizeOfBrinInsert",
    "SizeOfBrinUpdate",
    "SizeOfBrinSamepageUpdate",
    "SizeOfBrinRevmapExtend",
    "SizeOfBrinDesummarize",
    // access/ginblock.h
    "GIN_ITUP_COMPRESSED",
    "GIN_TREE_POSTING",
    "GinDataPageMaxDataSize",
    "GinListPageSize",
    "GinMaxItemSize",
    // access/gist.h
    "GISTMaxIndexTupleSize",
    "GISTMaxIndexKeySize",
    "GistBuildLSN",
    "GEVHDRSZ",
    // access/gist_private.h
    "GIST_SHARE",
    "GIST_EXCLUSIVE",
    "GIST_UNLOCK",
    "BUFFER_PAGE_DATA_OFFSET",
    "GiSTPageSize",
    // access/gistxlog.h
    "SizeOfGistxlogDelete",
    "SizeOfGistxlogPageDelete",
    "SizeOfGistxlogPageReuse",
    // access/hash.h
    "InvalidBucket",
    "ALL_SET",
    // access/hash_xlog.h
    "SizeOfHashInsert",
    "SizeOfHashAddOvflPage",
    "SizeOfHashSplitAllocPage",
    "SizeOfHashSplitComplete",
    "SizeOfHashMovePageContents",
    "SizeOfHashSqueezePage",
    "SizeOfHashDelete",
    "SizeOfHashUpdateMetaPage",
    "SizeOfHashInitMetaPage",
    "SizeOfHashInitBitmapPage",
    "SizeOfHashVacuumOnePage",
    // access/heapam_xlog.h
    "SizeOfHeapTruncate",
    // access/heaptoast.h
    "TOAST_INDEX_TARGET",
    "TOAST_TUPLE_THRESHOLD",
    "TOAST_TUPLE_TARGET",
    "TOAST_TUPLE_TARGET_MAIN",
    "TOAST_MAX_CHUNK_SIZE",
    // access/htup.h
    "HEAPTUPLESIZE",
    // access/htup_details.h
    "MaxHeapTupleSize",
    "MaxHeapTuplesPerPage",
    "SizeofHeapTupleHeader",
    "MINIMAL_TUPLE_OFFSET",
    "MINIMAL_TUPLE_DATA_OFFSET",
    "SizeofMinimalTupleHeader",
    // access/itup.h
    "MaxIndexTuplesPerPage",
    // access/multixact.h
    "FirstMultiXactId",
    "InvalidMultiXactId",
    // added by e47: a cast, offsetof, sizeof.  Typed twins in
    // include/access/multixact.rs.
    "MaxMultiXactId",
    "SizeOfMultiXactCreate",
    "SizeOfMultiXactTruncate",
    // access/multixact_internal.h
    "MULTIXACT_MEMBERGROUP_SIZE",
    // added by e47: sizeof makes each a size_t.  Typed twins in
    // include/access/multixact_internal.rs.
    "MULTIXACT_OFFSETS_PER_PAGE",
    "MULTIXACT_MEMBERGROUPS_PER_PAGE",
    "MULTIXACT_MEMBERS_PER_PAGE",
    // access/nbtree.h: casts, sizeof.  Typed twins in include/access/nbtree.rs.
    "BTMaxItemSize",
    "BTMaxItemSizeNoHeapTid",
    "MaxTIDsPerBTreePage",
    "P_HIKEY",
    "P_FIRSTKEY",
    // access/nbtxlog.h: offsetof() + sizeof(), a size_t in C.  Typed twins
    // in include/access/nbtxlog.rs.
    "SizeOfBtreeInsert",
    "SizeOfBtreeSplit",
    "SizeOfBtreeDedup",
    "SizeOfBtreeReusePage",
    "SizeOfBtreeVacuum",
    "SizeOfBtreeDelete",
    "SizeOfBtreeUpdate",
    "SizeOfBtreeMarkPageHalfDead",
    "SizeOfBtreeUnlinkPage",
    "SizeOfBtreeNewroot",
    // access/spgist_private.h
    "SPGIST_MAGIC_NUMBER",
    "SGITHDRSZ",
    "SGNTHDRSZ",
    "SGDTSIZE",
    "SPGIST_PAGE_CAPACITY",
    // access/spgxlog.h
    "SizeOfSpgxlogMoveLeafs",
    "SizeOfSpgxlogPickSplit",
    "SizeOfSpgxlogVacuumLeaf",
    "SizeOfSpgxlogVacuumRoot",
    "SizeOfSpgxlogVacuumRedirect",
    // access/stratnum.h
    "InvalidStrategy",
    // access/transam.h
    "InvalidTransactionId",
    "BootstrapTransactionId",
    "FrozenTransactionId",
    "FirstNormalTransactionId",
    "MaxTransactionId",
    // access/tupmacs.h: 0x204081U, an unsigned int
    "SPREAD_BITS_MULTIPLIER_32",
    // access/xact.h
    "MinSizeOfXactInvals",
    "XACT_FLAGS_ACCESSEDTEMPNAMESPACE",
    "XACT_FLAGS_ACQUIREDACCESSEXCLUSIVELOCK",
    "XACT_FLAGS_NEEDIMMEDIATECOMMIT",
    "XACT_FLAGS_PIPELINING",
    // bootstrap/bootstrap.h: a global whose name ported code uses for
    // locals (tsvector_op.rs), which a glob import would make a compile
    // error; no ported code needs the global itself.
    "numattr",
    // catalog/partition.h: UINT64CONST.
    "HASH_PARTITION_SEED",
    // executor/instrument_node.h: UINT64CONST
    "PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET",
    // c.h / postgres_ext.h
    "InvalidOid",
    "InvalidSubTransactionId",
    "TopSubTransactionId",
    "FirstCommandId",
    "PG_UINT32_MAX",
    "PG_UINT64_MAX",
    // c.h: ((Oid8) 0) and UINT64_MAX (bindgen gives -1); postgres_ext.h:
    // UINT_MAX, an unsigned int (bindgen gives i64).  Twins in include/c.rs.
    "InvalidOid8",
    "OID8_MAX",
    "OID_MAX",
    "SIZE_T_ALIGN_MASK",
    // common/hashfn_unstable.h
    // common/relpath.h
    "InvalidRelFileNumber",
    // storage/large_object.h: ((int64) INT_MAX * LOBLKSIZE)
    "MAX_LARGE_OBJECT_SIZE",
    // catalog/pg_attribute.h, catalog/pg_class.h: offsetof() + sizeof()
    "ATTRIBUTE_FIXED_PART_SIZE",
    "CLASS_TUPLE_SIZE",
    // catalog/system_fk_info.h: a static array, which bindgen would declare
    // as an extern static that no object file defines.  The table is
    // generated from the header instead; see sys_fk_relationships() below.
    "sys_fk_relationships",
    // commands/dbcommands_xlog.h: offsetof(), a size_t in C.
    "MinSizeOfDbaseDropRec",
    // datatype/timestamp.h
    "USECS_PER_SEC",
    "USECS_PER_DAY",
    "USECS_PER_HOUR",
    "USECS_PER_MINUTE",
    "MIN_TIMESTAMP",
    "END_TIMESTAMP",
    // executor/hashjoin.h: MAXALIGN(sizeof(...))
    "HJTUPLE_OVERHEAD",
    "SKEW_BUCKET_OVERHEAD",
    "HASH_CHUNK_HEADER_SIZE",
    // executor/hashjoin.h: (Size) cast
    "HASH_CHUNK_SIZE",
    "HASH_CHUNK_THRESHOLD",
    // lib/dshash.h: ((dshash_table_handle) InvalidDsaPointer), a uint64
    "DSHASH_HANDLE_INVALID",
    // nodes/tidbitmap.h: MaxHeapTuplesPerPage, which has a cast
    "TBM_MAX_TUPLES_PER_PAGE",
    // portability/instr_time.h: INT64CONST
    "NS_PER_S",
    "NS_PER_MS",
    "NS_PER_US",
    // regex/regex.h: macros that the system's <regex.h> also defines, so
    // that bindgen drops Postgres's definition on some platforms and not on
    // others.  See include/regex/regex.rs.
    "REG_BASIC",
    "REG_EXTENDED",
    "REG_ICASE",
    "REG_NOSUB",
    "REG_NOSPEC",
    "REG_NEWLINE",
    "REG_PEND",
    "REG_DUMP",
    "REG_NOTBOL",
    "REG_NOTEOL",
    "REG_STARTEND",
    "REG_NOMATCH",
    "REG_BADPAT",
    "REG_ECOLLATE",
    "REG_ECTYPE",
    "REG_EESCAPE",
    "REG_ESUBREG",
    "REG_EBRACK",
    "REG_EPAREN",
    "REG_EBRACE",
    "REG_BADBR",
    "REG_ERANGE",
    "REG_ESPACE",
    "REG_BADRPT",
    "REG_ASSERT",
    "REG_INVARG",
    "REG_ATOI",
    "REG_ITOA",
    // regex/regguts.h: CHAR_BIT * sizeof(unsigned), (size_t) 10 and a
    // sizeof expression, all size_t in C.  See include/regex/regguts.rs.
    "UBITS",
    "NINLINECDS",
    "REG_MAX_COMPILE_SPACE",
    // common/relpath.h: a sum of sizeofs (size_t)
    "REL_PATH_STR_MAXLEN",
    // storage/block.h
    "InvalidBlockNumber",
    "MaxBlockNumber",
    // storage/buf_internals.h: UINT64CONST, uint64 in C.  See
    // include/storage/buf_internals.rs.
    "BUF_REFCOUNT_MASK",
    "BUF_USAGECOUNT_MASK",
    "BUF_USAGECOUNT_ONE",
    "BUF_FLAG_MASK",
    "BM_LOCK_VAL_SHARED",
    "BM_LOCK_VAL_SHARE_EXCLUSIVE",
    "BM_LOCK_VAL_EXCLUSIVE",
    "BM_LOCK_MASK",
    "BM_LOCKED",
    "BM_DIRTY",
    "BM_VALID",
    "BM_TAG_VALID",
    "BM_IO_IN_PROGRESS",
    "BM_IO_ERROR",
    "BM_PIN_COUNT_WAITER",
    "BM_CHECKPOINT_NEEDED",
    "BM_PERMANENT",
    "BM_LOCK_HAS_WAITERS",
    "BM_LOCK_WAKE_IN_PROGRESS",
    // storage/bufmgr.h: InvalidBlockNumber, a BlockNumber in C.
    "P_NEW",
    // storage/bufpage.h
    "SizeOfPageHeaderData",
    // storage/dsm_impl.h
    "DSM_HANDLE_INVALID",
    // storage/fsm_internals.h: offsetof, a size_t in C.
    "NodesPerPage",
    "LeafNodesPerPage",
    "SlotsPerFSMPage",
    // storage/itemptr.h: InvalidBlockNumber, a BlockNumber in C.
    "MovedPartitionsBlockNumber",
    // storage/off.h
    "InvalidOffsetNumber",
    "FirstOffsetNumber",
    "MaxOffsetNumber",
    // storage/predicate_internals.h: casts to SerCommitSeqNo (a uint64)
    // and MAXALIGN(sizeof(...)) casts to Size.  Typed twins in
    // include/storage/predicate_internals.rs.
    "InvalidSerCommitSeqNo",
    "RecoverySerCommitSeqNo",
    "FirstNormalSerCommitSeqNo",
    "PredXactListDataSize",
    "RWConflictDataSize",
    "RWConflictPoolHeaderDataSize",
    // storage/procnumber.h
    "MAX_BACKENDS",
    // storage/standby.h: offsetof, a size_t in C.
    "MinSizeOfXactRunningXacts",
    // storage/standbydefs.h: offsetof, a size_t in C.
    "MinSizeOfInvalidations",
    // tsearch/dicts/regis.h: offsetof, a size_t in C.
    "RNHDRSZ",
    // tsearch/dicts/spell.h: offsetof, a size_t in C.
    "SPNHDRSZ",
    "SPELLHDRSZ",
    "ANHRDSZ",
    // tsearch/ts_type.h
    "DATAHDRSIZE",
    "HDRSIZETQ",
    // tsearch/ts_utils.h
    "TSQS_SIGLEN",
    // utils/acl.h: ((AclMode) 0xFFFFFFFF) and ((AclMode) 0xFFFFFFFF << 32)
    // are uint64 in C; bindgen makes them i64 (the second one negative).
    "ACLITEM_ALL_PRIV_BITS",
    "ACLITEM_ALL_GOPTION_BITS",
    // utils/array.h
    "MaxArraySize",
    // utils/date.h
    "DATEVAL_NOBEGIN",
    "DATEVAL_NOEND",
    // utils/dsa.h
    "InvalidDsaPointer",
    "DSA_MIN_SEGMENT_SIZE",
    "DSA_DEFAULT_INIT_SEGMENT_SIZE",
    "DSA_MAX_SEGMENT_SIZE",
    "DSA_HANDLE_INVALID",
    // utils/geo_decls.h: a double constant that bindgen does not emit.
    "EPSILON",
    // utils/inet.h: defined in terms of AF_INET from <sys/socket.h>, which
    // bindgen evaluates on some platforms and not on others.
    "PGSQL_AF_INET",
    "PGSQL_AF_INET6",
    // utils/jsonpath.h: 0x80000000 is an unsigned int in C; bindgen makes
    // it an i64.
    "JSONPATH_LAX",
    // utils/jsonpath.h: offsetof, a size_t in C.
    "JSONPATH_HDRSZ",
    // utils/jsonb.h: 0x80000000 is an unsigned int in C; bindgen makes it
    // an i64.
    "JENTRY_HAS_OFF",
    // libpq/libpq.h: (MaxAllocSize - 1), a size_t.
    "PQ_LARGE_MESSAGE_LIMIT",
    // libpq/pqcomm.h: sizeof(((struct sockaddr_un *) NULL)->sun_path), a
    // size_t; bindgen gives an int.
    "UNIXSOCK_PATH_BUFLEN",
    // utils/memutils.h
    "MaxAllocSize",
    // utils/memutils.h: SIZE_MAX / 2, a size_t; bindgen gives 0.
    "MaxAllocHugeSize",
    // utils/memutils.h: SIZE_MAX, a size_t; bindgen gives -1.
    "InvalidAllocSize",
    // utils/memutils_internal.h: ((((uint64) 1) << 4) - 1), a uint64.
    "MEMORY_CONTEXT_METHODID_MASK",
    // utils/memutils_memorychunk.h: UINT64CONST.
    "MEMORYCHUNK_MAX_VALUE",
    "MEMORYCHUNK_MAX_BLOCKOFFSET",
    // utils/memutils_memorychunk.h: private to the header, which #undefs
    // them at its end; bindgen still emits the ones it can evaluate.  The
    // twins are private to include/utils/memutils_memorychunk.rs, so that,
    // as in C, nothing else can name them.
    "MEMORYCHUNK_BLOCKOFFSET_MASK",
    "MEMORYCHUNK_EXTERNAL_BASEBIT",
    "MEMORYCHUNK_VALUE_BASEBIT",
    "MEMORYCHUNK_BLOCKOFFSET_BASEBIT",
    "MEMORYCHUNK_MAGIC",
    // utils/pg_locale_c.h: a static const array, which bindgen would turn
    // into a reference to an external symbol that does not exist.  Its twin
    // is in include/utils/pg_locale_c.rs.
    "pg_char_properties",
    // utils/relmapper.h: offsetof, a size_t in C.
    "MinSizeOfRelmapUpdate",
    // postmaster/syslogger.h: PIPE_HEADER_SIZE is offsetof(), a size_t in
    // C, and PIPE_MAX_PAYLOAD is cast to int.  Twins in
    // include/postmaster/syslogger.rs.
    "PIPE_HEADER_SIZE",
    "PIPE_MAX_PAYLOAD",
    // utils/pgstat_internal.h: a static const array, as above, and
    // lengthof() of it, a size_t in C; bindgen makes it an i32.  Their twins
    // are in include/utils/pgstat_internal.rs.
    "slru_names",
    "SLRU_NUM_ELEMENTS",
    // Each of these expands to three comma-separated arguments.  Bindgen
    // evaluates that as a comma expression and emits the last one as the
    // value.  See AllocSetContextCreate in include/utils/memutils.rs.
    "ALLOCSET_DEFAULT_SIZES",
    "ALLOCSET_SMALL_SIZES",
    "ALLOCSET_START_SMALL_SIZES",
    // libpq/pqcomm.h: a braced initializer list, which bindgen evaluates
    // as a comma expression (its last element, 'l').  The twin, an array,
    // is in include/libpq/pqcomm.rs.
    "PG_ALPN_PROTOCOL_VECTOR",
    // utils/typcache.h: ((uint64) 1)
    "INVALID_TUPLEDESC_IDENTIFIER",
    // utils/varbit.h
    "VARBITHDRSZ",
    // utils/wait_classes.h: each has a U suffix, an unsigned int in C;
    // bindgen makes them i32.
    "PG_WAIT_LWLOCK",
    "PG_WAIT_LOCK",
    "PG_WAIT_BUFFER",
    "PG_WAIT_ACTIVITY",
    "PG_WAIT_CLIENT",
    "PG_WAIT_EXTENSION",
    "PG_WAIT_IPC",
    "PG_WAIT_TIMEOUT",
    "PG_WAIT_IO",
    "PG_WAIT_INJECTIONPOINT",
    // libxml/globals.h: the variable xmlFree, which has the name of the
    // function-like macro its twin stands for (xmlFree(ptr), a call through
    // the variable, or free(ptr) in Apple's headers).  See
    // include/libxml/globals.rs, which declares the variable itself.
    "xmlFree",
    // varatt.h
    "VARHDRSZ_EXTERNAL",
    "VARHDRSZ_COMPRESSED",
    "VARHDRSZ_SHORT",
    "VARLENA_EXTSIZE_MASK",
    // added by e32
    // c.h
    "InvalidCommandId",
    // access/heapam_xlog.h
    "SizeOfHeapHeader",
    "SizeOfMultiInsertTuple",
    "SizeOfHeapPrune",
    // added by e46
    // access/xlogrecord.h: offsetof and sizeof, size_t in C
    "SizeOfXLogRecord",
    "SizeOfXLogRecordBlockHeader",
    "SizeOfXLogRecordBlockImageHeader",
    "SizeOfXLogRecordBlockCompressHeader",
    "MaxSizeOfXLogRecordBlockHeader",
    "SizeOfXLogRecordDataHeaderShort",
    "SizeOfXLogRecordDataHeaderLong",
    // access/xlog_internal.h: MAXALIGN(sizeof(...)), a uintptr_t
    "SizeOfXLogLongPHD",
    "SizeOfXLogShortPHD",
    // access/xlogdefs.h: ((XLogRecPtr) 1000)
    "FirstNormalUnloggedLSN",
    // added by e50
    // lib/stringinfo.h: bound by hand in include/lib/stringinfo.rs with its
    // va_list as core::ffi::VaList, which has the C type's ABI on every
    // platform (bindgen's va_list is a different Rust type on each);
    // backup/walsummary.c's ReportWalSummaryError passes its own on
    "appendStringInfoVA",
    /* added by e53 */
    // replication/message.h: offsetof(xl_logical_message, message), a size_t
    "SizeOfLogicalMessage",
    // added by e55
    // access/heapam_xlog.h: offsetof and sizeof, size_t in C
    "SizeOfHeapDelete",
    "SizeOfHeapUpdate",
    // access/xact.h: (1U << 5)
    "XACT_XINFO_HAS_ORIGIN",
    // added by e56
    // access/xact.h: offsetof(xl_xact_assignment, xsub), a size_t
    "MinSizeOfXactAssignment",
    // added by e60
    // access/xact.h: (1U << n), unsigned int in C
    "XACT_XINFO_HAS_DBINFO",
    "XACT_XINFO_HAS_SUBXACTS",
    "XACT_XINFO_HAS_RELFILELOCATORS",
    "XACT_XINFO_HAS_INVALS",
    "XACT_XINFO_HAS_TWOPHASE",
    "XACT_XINFO_HAS_AE_LOCKS",
    "XACT_XINFO_HAS_GID",
    "XACT_XINFO_HAS_DROPPED_STATS",
    "XACT_COMPLETION_APPLY_FEEDBACK",
    "XACT_COMPLETION_UPDATE_RELCACHE_FILE",
    "XACT_COMPLETION_FORCE_SYNC_COMMIT",
    // access/xact.h: offsetof and sizeof, size_t in C
    "MinSizeOfXactSubxacts",
    "MinSizeOfXactRelfileLocators",
    "MinSizeOfXactStatsItems",
    "MinSizeOfXactAbort",
    // added by e43
    // access/heapam_xlog.h
    "SizeOfHeapInsert",
    "SizeOfHeapMultiInsert",
    // added by e51
    // access/heapam_xlog.h
    "SizeOfHeapLock",
    "SizeOfHeapLockUpdated",
    "SizeOfHeapConfirm",
    "MinSizeOfHeapInplace",
    // added by e61
    // access/heapam_xlog.h
    "SizeOfHeapNewCid",
    // added by e64
    // access/xlog_internal.h: MAXALIGN(sizeof(...)), a uintptr_t
    // added by el1
    // port.h and utils/elog.h: a va_list parameter, bound by hand with
    // core::ffi::VaList in include/port.rs and include/utils/elog.rs, as
    // appendStringInfoVA is (utils/error/elog.c defines vwrite_stderr and
    // calls pg_vfprintf through port.h's vfprintf)
    "pg_vfprintf",
    "vwrite_stderr",
    // added by s1
    // access/xact.h: offsetof and sizeof, size_t in C
    "MinSizeOfXactCommit",
    // added by pt1
    // port.h: a va_list parameter, bound by hand with core::ffi::VaList in
    // include/port.rs, as pg_vfprintf is (src/port/snprintf.rs defines all
    // four, and the C-variadic pg_snprintf, pg_sprintf, pg_fprintf and
    // pg_printf pass their own list on to them)
    "pg_vsnprintf",
    "pg_vsprintf",
    "pg_vprintf",
    // (pg_vsnprintf is also what access/transam/xlogreader.rs's
    // report_invalid_record and common/psprintf.rs's pvsnprintf call,
    // through port.h's vsnprintf)
    // added by c3
    // port.h and utils/palloc.h: a va_list parameter, bound by hand with
    // core::ffi::VaList in include/port.rs and include/utils/palloc.rs, as
    // appendStringInfoVA is (common/psprintf.c defines pvsnprintf and calls
    // pg_vsnprintf through port.h's vsnprintf)
    "pvsnprintf",
];

/// Items of system headers that ported code uses directly and that bindgen
/// would otherwise leave out, since only Postgres's own headers are
/// allowlisted whole.
///
/// These are declarations whose layout or link name differs by platform
/// (struct stat, and stat(), which is `stat$INODE64` on x86-64 macOS), so
/// they come from the system's own headers rather than from libc.rs.  The
/// headers are included by system_headers.h, or already by c.h.  Each name
/// is an anchored pattern and matches a type, function or constant of that
/// name; the types an item uses (off_t, mode_t, struct timespec) are emitted
/// with it.
const SYSTEM_ALLOWLIST: &[&str] = &[
    // <stdio.h>
    "fread",
    // <lz4.h> (access/common/toast_compression.c, under USE_LZ4)
    "LZ4_compressBound",
    "LZ4_compress_default",
    "LZ4_decompress_safe",
    "LZ4_decompress_safe_partial",
    "LZ4_versionNumber",
    // utils/time/snapmgr.c
    "fwrite",
    "fileno",
    "rename",
    "feof",
    "ferror",
    "fseeko",
    "SEEK_SET",
    "SEEK_CUR",
    "SEEK_END",
    "fgets",
    // utils/activity/pgstat.c: the stats file is written with fputc() and
    // read with fgetc(), skipped over with fseek(), and ends at EOF.
    "fgetc",
    "fputc",
    "fseek",
    "EOF",
    // tcop/postgres.c: interactive_getc() reads the standalone backend's
    // input from stdin with getc(), a function in libc on macOS and glibc.
    "getc",
    // 1024 on macOS, 8192 in glibc: spell.c sizes its buffers with it.
    "BUFSIZ",
    // <fcntl.h>, from c.h: utils/sort/logtape.c and sharedtuplestore.c pass
    // O_RDONLY to BufFileOpenFileSet().
    "O_RDONLY",
    // <fcntl.h>, <unistd.h> and <errno.h>: utils/cache/relmapper.c opens,
    // reads and writes its map file directly.
    "O_WRONLY",
    "O_CREAT",
    "O_TRUNC",
    "read",
    "write",
    "ENOSPC",
    // <sys/stat.h>
    "stat",
    "S_IFMT",
    "S_IFDIR",
    "S_IFREG",
    // catalog/pg_tablespace.c: lstat() (`lstat$INODE64` on x86-64 macOS),
    // readlink() from <unistd.h>, and S_IFLNK for S_ISLNK
    "lstat",
    "readlink",
    "S_IFLNK",
    // utils/time/snapmgr.c: fstat(); unlink() from <unistd.h>, which port.h
    // includes
    "fstat",
    "unlink",
    // commands/tablespace.c: rmdir() and symlink() from <unistd.h>, chmod()
    // from <sys/stat.h>
    "rmdir",
    "symlink",
    "chmod",
    // <libintl.h>, which c.h includes only when ENABLE_NLS is defined; GNU
    // libintl may give gettext a different link name.
    "gettext",
    "ngettext",
    // <sys/socket.h> and <netdb.h>, included by libpq/pqcomm.h: constants
    // whose values differ by platform (AF_INET6 is 30 on macOS, 28 on
    // FreeBSD, 10 on Linux; NI_NUMERICSERV is 8 on macOS, 2 in glibc).
    "AF_INET6",
    "AF_UNIX",
    "NI_MAXSERV",
    "NI_NUMERICSERV",
    // utils/adt/pg_locale_libc.c.  <locale.h> (and <xlocale.h> on macOS)
    // from c.h, <wctype.h> from tsearch/ts_locale.h, <gnu/libc-version.h>
    // from system_headers.h.  locale_t is a pointer to an opaque struct on
    // macOS and to glibc's struct __locale_struct; wint_t is an int on
    // macOS and an unsigned int in glibc.
    "newlocale",
    "freelocale",
    "uselocale",
    "LC_COLLATE_MASK",
    "LC_CTYPE_MASK",
    "strcoll_l",
    "strxfrm_l",
    "mbstowcs",
    "wcstombs",
    "wint_t",
    // macOS only (HAVE_MBSTOWCS_L, HAVE_WCSTOMBS_L); glibc has neither.
    "mbstowcs_l",
    "wcstombs_l",
    // Functions in glibc.  In the macOS SDK they are inline functions of
    // <xlocale/_ctype.h> and <xlocale/___wctype.h>, which bindgen skips;
    // their twins are in libc.rs.
    "isalnum_l",
    "isalpha_l",
    "isdigit_l",
    "isgraph_l",
    "islower_l",
    "isprint_l",
    "ispunct_l",
    "isspace_l",
    "isupper_l",
    "isxdigit_l",
    "tolower_l",
    "toupper_l",
    "iswalnum_l",
    "iswalpha_l",
    "iswdigit_l",
    "iswgraph_l",
    "iswlower_l",
    "iswprint_l",
    "iswpunct_l",
    "iswspace_l",
    "iswupper_l",
    "iswxdigit_l",
    "towlower_l",
    "towupper_l",
    // glibc only: <gnu/libc-version.h>
    "gnu_get_libc_version",
    // utils/adt/pg_locale.c.  <locale.h> from c.h: the LC_ categories,
    // whose values differ by platform (LC_CTYPE is 2 on macOS, 0 in
    // glibc), and LC_ALL_MASK.  <time.h>: struct tm, whose fields after
    // tm_isdst differ by platform, and time(), gmtime_r() and strftime_l()
    // (in <xlocale/_time.h> on macOS).  <stdlib.h>, <string.h>: setenv(),
    // strdup(), free() and strlcpy() (where the C library has none, port.h
    // declares the src/port one, which this pattern matches as well).
    "setlocale",
    "LC_COLLATE",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_ALL_MASK",
    "tm",
    "time",
    "gmtime_r",
    "strftime_l",
    "setenv",
    "strdup",
    "free",
    "strlcpy",
    // utils/init/postinit.c: <signal.h> and <unistd.h> (system_headers.h):
    // kill() with the signal numbers it sends, access() with F_OK.
    "kill",
    "SIGINT",
    "SIGTERM",
    "access",
    "F_OK",
    // utils/mmgr/bump.c, slab.c: the memory managers take their blocks from
    // malloc() (free() is above).
    "malloc",
    // utils/mmgr/aset.c: realloc() of a dedicated single-chunk block
    "realloc",
    // <libintl.h>, under ENABLE_NLS (see gettext above)
    "textdomain",
    "bindtextdomain",
    "bind_textdomain_codeset",
    // macOS only: what the inline functions above call, from <runetype.h>
    // and <xlocale/_ctype.h>
    "_DefaultRuneLocale",
    "__maskrune_l",
    "___tolower_l",
    "___toupper_l",
    // utils/adt/timestamp.c: <sys/time.h>, gettimeofday() and struct
    // timeval, whose tv_usec is an int on macOS and a long in glibc.
    "gettimeofday",
    "timeval",
    // tcop/backend_startup.c: _exit() from <unistd.h> (the startup-packet
    // signal and timeout handlers), gai_strerror() from <netdb.h> (which
    // libpq/pqcomm.h includes), EINTR from <errno.h> (c.h)
    "_exit",
    "gai_strerror",
    "EINTR",
    // utils/fmgr/dfmgr.c.  <dlfcn.h> from system_headers.h (in libc on
    // macOS and in glibc 2.34 and later, in libdl before; the postgres
    // link line has whatever Meson found for dfmgr.c).  RTLD_GLOBAL is 0x8
    // on macOS and 0x100 in glibc.  <sys/stat.h>: dev_t and ino_t, the
    // types of st_dev and st_ino (ino_t is 64 bits on macOS, an unsigned
    // long in glibc).
    "dlopen",
    "dlsym",
    "dlclose",
    "dlerror",
    "RTLD_NOW",
    "RTLD_GLOBAL",
    "dev_t",
    "ino_t",
    // utils/error/assert.c.  fileno() from <stdio.h> and sleep() from
    // <unistd.h>; backtrace() and backtrace_symbols_fd() from <execinfo.h>
    // (system_headers.h), under HAVE_BACKTRACE_SYMBOLS.  Their parameters
    // are ints on macOS and in glibc, size_t in FreeBSD's libexecinfo.
    "sleep",
    "backtrace",
    "backtrace_symbols_fd",
    // utils/misc/tzparser.c: <string.h>, strtok_r()
    "strtok_r",
    // utils/misc/ps_status.c: <stdlib.h>, exit(); <crt_externs.h> on macOS
    // (system_headers.h), _NSGetArgv(); setproctitle() and
    // setproctitle_fast() (<unistd.h> on FreeBSD, <stdlib.h> on NetBSD and
    // OpenBSD), where HAVE_SETPROCTITLE and HAVE_SETPROCTITLE_FAST say the C
    // library has them; on Windows, the event functions of <windows.h> (the
    // build is not UNICODE, so CreateEvent is CreateEventA).
    "exit",
    "_NSGetArgv",
    "setproctitle",
    "setproctitle_fast",
    "HANDLE",
    "CloseHandle",
    "CreateEventA",
    // utils/misc/timeout.c: <sys/time.h>, setitimer(), struct itimerval and
    // ITIMER_REAL (it_value's tv_usec is an int on macOS and a long in
    // glibc); <signal.h>, from c.h: SIGALRM.
    "setitimer",
    "itimerval",
    "ITIMER_REAL",
    "SIGALRM",
    // commands/copyfrom.c: <signal.h>, from c.h: SIGPIPE, which
    // wait_result_is_signal() is asked about (13 on macOS and in glibc).
    "SIGPIPE",
    // utils/init/miscinit.c.  <fcntl.h>: open() and fcntl(), whose flags
    // differ by platform (O_CREAT is 0x200 on macOS, 0100 in glibc).
    // <unistd.h>: read(), write(), pwrite() (pg_pwrite outside Windows),
    // close(), unlink(), chdir(), getppid(), setsid(), geteuid().
    // <signal.h>: kill(), sigprocmask(), SIGQUIT and SIG_SETMASK (3 on
    // macOS, 2 in glibc).  <sys/stat.h>: umask().  <utime.h>: utime() and
    // struct utimbuf.  <stdlib.h>: getenv().  <stdio.h>: fscanf().
    // <string.h>: strlcat() (where the C library has none, port.h declares
    // the src/port one, as for strlcpy).  macOS names some of these
    // differently on x86-64 ($UNIX2003, $NOCANCEL), which bindgen follows.
    "open",
    "fcntl",
    "O_RDWR",
    "O_EXCL",
    "F_SETFD",
    "FD_CLOEXEC",
    "pwrite",
    "close",
    "chdir",
    "getppid",
    "setsid",
    "geteuid",
    "sigprocmask",
    "SIGQUIT",
    "SIG_SETMASK",
    "umask",
    "utime",
    "getenv",
    "fscanf",
    "strlcat",
    // utils/misc/pg_rusage.c: <sys/resource.h>, getrusage() and RUSAGE_SELF
    // (a macro on macOS, an enum constant in glibc, where the parameter's
    // type is that enum).
    "getrusage",
    "RUSAGE_SELF",
    // utils/misc/stack_depth.c: <sys/resource.h>, getrlimit(), struct
    // rlimit, whose rlim_t is a __uint64_t on macOS and an unsigned long in
    // glibc, and RLIMIT_STACK (an enum constant in glibc).  RLIM_INFINITY is
    // a cast expression on both, which bindgen cannot evaluate; its twin is
    // in libc.rs.
    "getrlimit",
    "rlimit",
    "RLIMIT_STACK",
    // utils/misc/help_config.c: <stdlib.h>, exit()
    // commands/copyto.c: <sys/stat.h>, S_IWGRP and S_IWOTH (int constants,
    // 0000020 and 0000002 on macOS, `(S_IWUSR >> 3)` and `(S_IWGRP >> 3)`
    // in glibc) for umask(); <errno.h>, EPIPE.
    "S_IWGRP",
    "S_IWOTH",
    "EPIPE",
    // main/main.c: <stdlib.h>, unsetenv(); <stdio.h>, fputs(); <unistd.h>,
    // getuid().
    "unsetenv",
    "fputs",
    "getuid",
    // postmaster/syslogger.c.  <unistd.h>: pipe(), dup2(), STDOUT_FILENO and
    // STDERR_FILENO.  <stdio.h>: fopen(), fdopen(), fclose(), setvbuf() and
    // ftello() (an off_t, 64 bits on both).  <signal.h>: SIGHUP, SIGUSR1,
    // SIGUSR2 and SIGCHLD (30, 31 and 20 on macOS; 10, 12 and 17 in
    // glibc on arm64 and x86-64).  <errno.h>: ENFILE and EMFILE (23 and
    // 24 on both).  <sys/stat.h>: the permission bits of Log_file_mode
    // (int constants; `(S_IRWXU >> 3)` and the like in glibc).
    "pipe",
    "dup2",
    "STDOUT_FILENO",
    "STDERR_FILENO",
    "fopen",
    "fdopen",
    "fclose",
    "setvbuf",
    "ftello",
    // postmaster/fork_process.c: <unistd.h>, fork() (getpid() is
    // libc.rs's); <sys/time.h>, getitimer() and ITIMER_PROF, under the
    // developer symbol LINUX_PROFILE.  postmaster/interrupt.c: <unistd.h>,
    // _exit().  The auxiliary processes' signal set-up: <signal.h>, SIGHUP,
    // SIGUSR1, SIGUSR2 and SIGCHLD (30, 31 and 20 for the last three on
    // macOS, 10, 12 and 17 in glibc on x86-64 and aarch64).
    "fork",
    "getitimer",
    "ITIMER_PROF",
    "SIGHUP",
    "SIGUSR1",
    "SIGUSR2",
    "SIGCHLD",
    "ENFILE",
    "EMFILE",
    "S_IRUSR",
    "S_IWUSR",
    "S_IRWXU",
    "S_IRWXG",
    "S_IRWXO",
    // postmaster/launch_backend.c, under EXEC_BACKEND: execv() from
    // <unistd.h>.
    "execv",
    // libpq/pqcomm.c.  <sys/socket.h>, <netdb.h>, <netinet/in.h> (from
    // libpq/pqcomm.h) and <netinet/tcp.h>: the socket functions, the
    // address families, socket types, levels and options and getaddrinfo()
    // flags, whose values differ by platform (SOL_SOCKET is 0xffff on macOS
    // and 1 in glibc; IPV6_V6ONLY 27 and 26), and struct sockaddr_un, whose
    // sun_path is 104 bytes on macOS and 108 in glibc (UNIXSOCK_PATH_BUFLEN).
    // TCP_KEEPALIVE is macOS's, TCP_KEEPIDLE and TCP_USER_TIMEOUT Linux's,
    // TCP_KEEPALIVE_THRESHOLD Solaris's: manual_cfgs.h says which exist.
    // NI_MAXHOST and NI_NUMERICHOST (<netdb.h>) are also in libc.rs, by
    // hand, for utils/adt/network.c, which imports them from there by name.
    // <grp.h>: getgrnam() and struct group.  <unistd.h>: chown().
    // <errno.h>: EAGAIN, EWOULDBLOCK (EAGAIN on both), EADDRINUSE (48 on
    // macOS, 98 in glibc).  <gssapi/gssapi.h> (libpq/libpq-be.h, under
    // ENABLE_GSS): gss_delete_sec_context() and gss_release_cred().
    "AF_INET",
    "AI_PASSIVE",
    "NI_MAXHOST",
    "NI_NUMERICHOST",
    "SOCK_STREAM",
    "SOL_SOCKET",
    "SO_KEEPALIVE",
    "SO_REUSEADDR",
    // IPPROTO_TCP and IPPROTO_IPV6 are in libc.rs, by hand: glibc declares
    // each both as an enumerator and as a macro of the same name, and
    // bindgen then emits two constants of one name.
    "IPV6_V6ONLY",
    "TCP_NODELAY",
    "TCP_KEEPIDLE",
    "TCP_KEEPALIVE",
    "TCP_KEEPALIVE_THRESHOLD",
    "TCP_KEEPINTVL",
    "TCP_KEEPCNT",
    "TCP_USER_TIMEOUT",
    "sockaddr_un",
    "getsockname",
    "setsockopt",
    "getsockopt",
    "socket",
    "bind",
    "listen",
    "accept",
    "getgrnam",
    "group",
    "chown",
    "EAGAIN",
    "EWOULDBLOCK",
    "EADDRINUSE",
    "gss_delete_sec_context",
    "gss_release_cred",
    // bootstrap/bootstrap.c uses SIGHUP, SIGINT, SIGTERM and SIGQUIT (all
    // above).  archive/shell_archive.c: <stdlib.h>, system().
    "system",
    // libpq/pqsignal.c: <signal.h>, from c.h: the signals pqinitmask() takes
    // out of BlockSig and StartupBlockSig (SIGQUIT, SIGTERM and SIGALRM are
    // above).  Their numbers differ by platform (SIGBUS is 10 on macOS, 7
    // in glibc on x86-64 and arm64).
    "SIGTRAP",
    "SIGABRT",
    "SIGILL",
    "SIGFPE",
    "SIGSEGV",
    "SIGBUS",
    "SIGSYS",
    "SIGCONT",
    // libpq/be-secure.c: <sys/socket.h>, recv() and send(); it also uses
    // EAGAIN and EWOULDBLOCK (above, with pqcomm.c's).
    "recv",
    "send",
    // libpq/be-secure-common.c: <sys/stat.h>, the permission bits of the
    // key file check; S_IRWXG and S_IRWXO are above, with syslogger.c's.
    "S_IXGRP",
    // libpq/ifaddr.c: <netinet/in.h>, struct sockaddr_in and struct
    // sockaddr_in6 (with sin_len and sin6_len first on macOS, not in
    // glibc); <ifaddrs.h> (system_headers.h), getifaddrs(), freeifaddrs()
    // and struct ifaddrs.
    "sockaddr_in",
    "sockaddr_in6",
    "getifaddrs",
    "freeifaddrs",
    "ifaddrs",
    // libpq/crypt.c: timingsafe_bcmp(), in <string.h> on macOS; where the C
    // library has none, port.h declares the src/port one (as for strlcpy).
    "timingsafe_bcmp",
    // libpq/be-fsstubs.c: <sys/stat.h>, S_IRUSR, S_IWUSR, S_IRGRP and
    // S_IROTH, the mode lo_export() creates its file with (int constants:
    // 0000400, 0000200, 0000040 and 0000004 on macOS; `__S_IREAD`,
    // `__S_IWRITE`, `(S_IRUSR >> 3)` and `(S_IRGRP >> 3)` in glibc).
    "S_IRGRP",
    "S_IROTH",
    // libpq/auth-scram.c: timingsafe_bcmp(), from <string.h> on macOS and
    // FreeBSD; where the C library lacks it (glibc), port.h declares
    // src/port's and the --allowlist-file of src/include binds that.
    // libpq/auth-oauth.c: explicit_bzero(), from <string.h> in glibc and
    // FreeBSD; where the C library lacks it (macOS), port.h declares
    // src/port's and the --allowlist-file of src/include binds that.
    "explicit_bzero",
    // libpq/auth.c.  Ident: socket(), bind(), connect(), send(), recv()
    // from <sys/socket.h>, AI_NUMERICHOST from <netdb.h> and SOCK_STREAM
    // (libpq/pqcomm.h includes both); calloc() from <stdlib.h> (PAM).  Peer:
    // getpeereid() from <unistd.h> (where the C library has none, port.h
    // declares the src/port one), getpwuid_r() and struct passwd from
    // <pwd.h> (system_headers.h), ENOSYS from <errno.h>.
    "connect",
    "AI_NUMERICHOST",
    "calloc",
    "getpeereid",
    "getpwuid_r",
    "passwd",
    "ENOSYS",
    // libpq/auth.c: <security/pam_appl.h> (system_headers.h, under USE_PAM).
    // OpenPAM (macOS, FreeBSD) defines the PAM_ constants as enumerators of
    // anonymous enums, Linux-PAM as macros: the port converts each to int
    // where the C uses it.
    "pam_start",
    "pam_set_item",
    "pam_authenticate",
    "pam_acct_mgmt",
    "pam_end",
    "pam_strerror",
    "pam_handle_t",
    "pam_conv",
    "pam_message",
    "pam_response",
    "PAM_SUCCESS",
    "PAM_CONV_ERR",
    "PAM_MAX_NUM_MSG",
    "PAM_PROMPT_ECHO_OFF",
    "PAM_ERROR_MSG",
    "PAM_TEXT_INFO",
    "PAM_USER",
    "PAM_RHOST",
    "PAM_CONV",
    // libpq/auth.c: <ldap.h> (system_headers.h, under USE_LDAP)
    "LDAP",
    "LDAPMessage",
    "ldap_dn2domain",
    "ldap_domain2hostlist",
    "ldap_memfree",
    "ldap_initialize",
    "ldap_init",
    "ldap_err2string",
    // libpq/hba.c.  <netdb.h>: getaddrinfo(), freeaddrinfo() and struct
    // addrinfo (its members are used by name: their order differs between
    // the platforms), NI_NAMEREQD (4 on macOS, 8 in glibc) and EAI_NONAME
    // (8 on macOS, -2 in glibc).  <ldap.h>: ldap_url_parse(),
    // ldap_free_urldesc(), LDAPURLDesc and LDAP_SCOPE_SUBTREE
    // (`((ber_int_t) 0x0002)`; ber_int_t is int, as hba.c's ldapscope).
    "getaddrinfo",
    "freeaddrinfo",
    "addrinfo",
    "NI_NAMEREQD",
    "EAI_NONAME",
    "ldap_url_parse",
    "ldap_free_urldesc",
    "LDAPURLDesc",
    "LDAP_SCOPE_SUBTREE",
    "ldap_set_option",
    "ldap_get_option",
    "ldap_unbind",
    "ldap_start_tls_s",
    "ldap_simple_bind_s",
    "ldap_search_s",
    "ldap_msgfree",
    "ldap_count_entries",
    "ldap_first_entry",
    "ldap_get_dn",
    "LDAP_VERSION3",
    "LDAP_SUCCESS",
    "LDAP_OPT_PROTOCOL_VERSION",
    "LDAP_OPT_ERROR_NUMBER",
    "LDAP_OPT_DIAGNOSTIC_MESSAGE",
    "LDAP_OPT_ERROR_STRING",
    "LDAP_NO_ATTRS",
    "LDAP_PORT",
    "LDAPS_PORT",
    // libpq/auth.c: <gssapi/gssapi.h> (libpq/pg-gssapi.h, under
    // ENABLE_GSS).  GSS_S_ and GSS_C_DELEG_FLAG are int constants; the
    // GSS_C_NO_ constants, which the header defines as casts of 0 to a
    // pointer type, have twins in libc.rs and are not
    // listed here.
    "gss_accept_sec_context",
    "gss_release_buffer",
    "gss_display_name",
    "GSS_C_DELEG_FLAG",
    "GSS_S_COMPLETE",
    "GSS_S_CONTINUE_NEEDED",
    // libpq/auth.c: <bsd_auth.h> (system_headers.h, under USE_BSD_AUTH)
    "auth_userokay",
    // postmaster/postmaster.c.  <stdio.h>: puts().  <stdlib.h>: srandom().
    // <sys/wait.h> (system_headers.h): waitpid() and WNOHANG (1 on both).
    // <sys/socket.h>: send() and AF_UNSPEC (0 on both).  <fcntl.h>:
    // F_SETFL (4 on both) and O_NONBLOCK (0x4 on macOS, 04000 in glibc).
    // <signal.h>: SIGKILL and SIGABRT (9 and 6 on both), SIGTTIN, SIGTTOU
    // and SIGXFSZ (21, 22 and 25 on both; manual_cfgs.h says whether they
    // exist).  <sys/stat.h>: S_IRGRP and S_IROTH (int constants; `(S_IRUSR
    // >> 3)` and `(S_IRGRP >> 3)` in glibc).  <pthread.h>
    // (system_headers.h, under HAVE_PTHREAD_IS_THREADED_NP, macOS only):
    // pthread_is_threaded_np().  <dns_sd.h> (system_headers.h, under
    // USE_BONJOUR): DNSServiceRegister(), DNSServiceRefSockFD(), the
    // DNSServiceRef and DNSServiceErrorType types and the enum constant
    // kDNSServiceErr_NoError.  <systemd/sd-daemon.h> (system_headers.h,
    // under USE_SYSTEMD): sd_notify().
    "puts",
    "srandom",
    "waitpid",
    "WNOHANG",
    "AF_UNSPEC",
    "F_SETFL",
    "O_NONBLOCK",
    "SIGKILL",
    "SIGTTIN",
    "SIGTTOU",
    "SIGXFSZ",
    "pthread_is_threaded_np",
    "DNSServiceRegister",
    "DNSServiceRefSockFD",
    "DNSServiceRef",
    "DNSServiceErrorType",
    "kDNSServiceErr_NoError",
    "sd_notify",
    // storage/ipc/waiteventset.c.  <signal.h>: SIGURG (16 on macOS, 23 in
    // glibc).  <sys/event.h> (system_headers.h, under HAVE_SYS_EVENT_H):
    // kqueue(), kevent() and struct kevent, the filters (int constants,
    // EVFILT_READ is (-1)), EV_ADD, EV_DELETE and EV_EOF; NOTE_EXIT is in
    // libc.rs, by hand (0x80000000, an unsigned int in C, an i64 from
    // bindgen).  <sys/epoll.h> (under
    // HAVE_SYS_EPOLL_H): epoll_create1(), epoll_ctl(), epoll_wait(), struct
    // epoll_event (packed on x86-64, not on arm64) and EPOLL_CTL_*; the
    // EPOLL* events and EPOLL_CLOEXEC are in libc.rs, by hand, because
    // glibc declares each as an enumerator and a macro of the same name.
    // <sys/signalfd.h> (under HAVE_SYS_SIGNALFD_H): signalfd(); SFD_* are in
    // libc.rs for the same reason.  <poll.h> (under HAVE_POLL_H, port.h's):
    // poll(), struct pollfd and the POLL* events (POLLRDHUP: glibc declares
    // it only under _GNU_SOURCE, which the bindings see on Linux).
    "SIGURG",
    "kqueue",
    "kevent",
    "EVFILT_READ",
    "EVFILT_WRITE",
    "EVFILT_PROC",
    "EVFILT_SIGNAL",
    "EV_ADD",
    "EV_DELETE",
    "EV_EOF",
    "epoll_create1",
    "epoll_ctl",
    "epoll_wait",
    "epoll_event",
    "EPOLL_CTL_ADD",
    "EPOLL_CTL_MOD",
    "EPOLL_CTL_DEL",
    "signalfd",
    "poll",
    "pollfd",
    "POLLIN",
    "POLLOUT",
    "POLLERR",
    "POLLHUP",
    "POLLNVAL",
    "POLLRDHUP",
    // (storage/ipc/shmem.c also uses sysconf(), allowlisted for fd.c)
    // libpq/be-secure-openssl.c: <errno.h>, ECONNRESET (54 on macOS, 104
    // in glibc)
    "ECONNRESET",
    // port/sysv_sema.c.  <sys/ipc.h> and <sys/sem.h> (system_headers.h):
    // semget(), semop() and semctl() (variadic, with a union semun by
    // value for its fourth argument), struct sembuf (whose members come in
    // a different order on macOS and in glibc), union semun (declared by
    // the macOS SDK, HAVE_UNION_SEMUN; glibc leaves it to the program,
    // which declares it with a struct semid_ds pointer: libc.rs names
    // that), key_t, the IPC_ flags (IPC_CREAT 001000 on macOS, 01000 in
    // glibc; IPC_NOWAIT, IPC_RMID, IPC_STAT) and semctl()'s commands
    // (GETPID 4 and GETVAL 5 on macOS, 11 and 12 in glibc; SETVAL 8 and
    // 16).  <unistd.h>: getpid().  <errno.h>: EIDRM (90 on macOS, 43 in
    // glibc), which the C tests with #ifdef (manual_cfgs.h).
    "semget",
    "semop",
    "semctl",
    "sembuf",
    "semun",
    "semid_ds",
    "key_t",
    "IPC_CREAT",
    "IPC_EXCL",
    "IPC_NOWAIT",
    "IPC_RMID",
    "IPC_STAT",
    "GETPID",
    "GETVAL",
    "SETVAL",
    "getpid",
    "EIDRM",
    // port/sysv_shmem.c.  <sys/shm.h>: shmget(), shmat(), shmdt(), shmctl()
    // and struct shmid_ds (struct __shmid_ds_new on macOS, through a macro:
    // libc.rs names it).  <sys/mman.h>: mmap(), munmap(), PROT_READ,
    // PROT_WRITE, MAP_SHARED, MAP_ANONYMOUS (0x1000 on macOS, through
    // MAP_ANON; 0x20 in glibc), MAP_HASSEMAPHORE (0x0200 on macOS; glibc has
    // none, and portability/mem.h defines it as 0), and Linux's
    // MAP_HUGETLB, MAP_HUGE_MASK and MAP_HUGE_SHIFT, which the C tests with
    // #ifdef (manual_cfgs.h).  <errno.h>: ENOMEM.  <stdio.h>: sscanf()
    // (GetHugePageSize(), Linux only).  <stdlib.h>: strtoul() (under
    // EXEC_BACKEND).
    "shmget",
    "shmat",
    "shmdt",
    "shmctl",
    "shmid_ds",
    "mmap",
    "munmap",
    "PROT_READ",
    "PROT_WRITE",
    "MAP_SHARED",
    "MAP_ANONYMOUS",
    "MAP_HASSEMAPHORE",
    "MAP_HUGETLB",
    "MAP_HUGE_MASK",
    "MAP_HUGE_SHIFT",
    "ENOMEM",
    "sscanf",
    "strtoul",
    // port/pg_iovec.h (storage/aio/aio_io.c, through pg_preadv() and
    // pg_pwritev()): pread(), preadv() and pwritev() from <unistd.h> and
    // <sys/uio.h>; pwrite() is above.
    "pread",
    "preadv",
    "pwritev",
    // storage/file/fd.c.  <unistd.h>: fsync(), fdatasync() (c.h declares it
    // where the C library does not, HAVE_DECL_FDATASYNC 0 on macOS),
    // lseek(), dup(), ftruncate(), truncate(), sysconf().  <sys/uio.h> and
    // <unistd.h> (port/pg_iovec.h): pread(), preadv() and pwritev().
    // <sys/stat.h>: mkdir().  <sys/mman.h> (system_headers.h): mmap(),
    // msync(), munmap(), PROT_READ, MAP_SHARED and MS_ASYNC (MAP_FAILED, a
    // cast, is in libc.rs).  <stdio.h>: popen() and pclose() ($UNIX2003 on
    // x86-64 macOS).  <dirent.h>: opendir(), readdir() and closedir()
    // ($INODE64 on x86-64 macOS).  <fcntl.h>: O_CLOEXEC (0x1000000 on
    // macOS, 02000000 in glibc), O_ACCMODE, F_GETFL, F_NOCACHE, F_FULLFSYNC
    // and F_RDADVISE (macOS), O_APPEND, O_DSYNC and O_SYNC for storage/fd.h's
    // check of PG_O_DIRECT (macOS), posix_fadvise() with POSIX_FADV_DONTNEED
    // and POSIX_FADV_WILLNEED, and posix_fallocate() (glibc), and glibc's
    // __O_DIRECT (0200000 on arm64, 040000 on x86-64), which is what O_DIRECT
    // is under _GNU_SOURCE.  The bindings see the C's -D_GNU_SOURCE on Linux
    // (c_feature_macros()); sync_file_range(), SYNC_FILE_RANGE_WRITE and
    // syncfs(), which glibc declares only under it, are in GLIBC_ALLOWLIST.
    // <errno.h>: EOPNOTSUPP (102 on macOS, 95 in glibc), EBADF and
    // EISDIR.  <sys/resource.h>: RLIMIT_NOFILE (8 on macOS, 7 in glibc).
    // _SC_PAGESIZE is in libc.rs: glibc declares it as an enumerator and as
    // a macro.
    "fsync",
    "fdatasync",
    "lseek",
    "dup",
    "ftruncate",
    "truncate",
    "sysconf",
    // (pread, preadv, pwritev, mmap, munmap, PROT_READ and MAP_SHARED are
    // listed above, for storage/aio and port/sysv_shmem.c)
    "mkdir",
    "msync",
    "MS_ASYNC",
    "popen",
    "pclose",
    "opendir",
    "readdir",
    "closedir",
    "O_CLOEXEC",
    "O_ACCMODE",
    "O_DIRECT",
    "__O_DIRECT",
    "O_APPEND",
    "O_DSYNC",
    "O_SYNC",
    "F_GETFL",
    "F_NOCACHE",
    "F_FULLFSYNC",
    "F_RDADVISE",
    "posix_fadvise",
    "POSIX_FADV_DONTNEED",
    "POSIX_FADV_WILLNEED",
    "posix_fallocate",
    "EOPNOTSUPP",
    "EBADF",
    "EISDIR",
    // timezone/strftime.c: 84 on macOS and FreeBSD, 75 in glibc; added by e75
    "EOVERFLOW",
    "RLIMIT_NOFILE",
    // storage/file/copydir.c: copyfile() and COPYFILE_CLONE_FORCE from
    // <copyfile.h> (macOS, HAVE_COPYFILE_H), copy_file_range() from
    // <unistd.h> (Linux and FreeBSD, HAVE_COPY_FILE_RANGE; see
    // system_headers.h for glibc).  Only the platform's own exist.
    "copyfile",
    "COPYFILE_CLONE_FORCE",
    "copy_file_range",
    // storage/ipc/ipc.c: atexit() from <stdlib.h> (c.h); its
    // PROFILE_PID_DIR block also uses mkdir(), allowlisted for fd.c.
    "atexit",
    // storage/ipc/pmsignal.c, under USE_POSTMASTER_DEATH_SIGNAL (Linux,
    // FreeBSD; never macOS): the signal it chooses (SIGINFO on FreeBSD,
    // SIGPWR on Linux) and the call that requests it, prctl() with
    // PR_SET_PDEATHSIG (<sys/prctl.h>, Linux) or procctl() with P_PID and
    // PROC_PDEATHSIG_CTL (<sys/procctl.h>, FreeBSD); storage/pmsignal.h
    // includes both headers where they exist.
    "SIGINFO",
    "SIGPWR",
    "prctl",
    "PR_SET_PDEATHSIG",
    "procctl",
    "P_PID",
    "PROC_PDEATHSIG_CTL",
    // storage/ipc/dsm_impl.c.  <sys/mman.h>: shm_open() (variadic in the
    // macOS SDK, with a mode_t third parameter in glibc) and shm_unlink();
    // MAP_NOSYNC (FreeBSD's; neither the macOS SDK nor glibc has one, and
    // portability/mem.h defines it as 0 there).  <unistd.h>: ftruncate().
    // <fcntl.h>: posix_fallocate() (glibc; the macOS SDK has none, and the
    // C calls it only under HAVE_POSIX_FALLOCATE and __linux__).
    // <sys/ipc.h>: IPC_PRIVATE (0 on macOS and in glibc, through a cast).
    // <errno.h>: EFBIG (27 on both).
    // (ftruncate and posix_fallocate are listed above, for fd.c)
    "shm_open",
    "shm_unlink",
    "MAP_NOSYNC",
    "IPC_PRIVATE",
    "EFBIG",
    // added by e46
    // <lz4.h> (access/transam/xloginsert.c, under USE_LZ4): the twin of
    // LZ4_COMPRESSBOUND() in include/lz4.rs uses it
    "LZ4_MAX_INPUT_SIZE",
    // <zstd.h> (access/transam/xloginsert.c, under USE_ZSTD)
    "ZSTD_compress",
    "ZSTD_isError",
    "ZSTD_CLEVEL_DEFAULT",
    // added by e50
    // <zlib.h> (backup/basebackup_gzip.c, under HAVE_LIBZ); deflateInit2_
    // and ZLIB_VERSION for the twin of deflateInit2() in include/zlib.rs
    "z_stream",
    "z_streamp",
    "deflateInit2_",
    "deflate",
    "deflateEnd",
    "ZLIB_VERSION",
    "Z_DEFLATED",
    "Z_DEFAULT_STRATEGY",
    "Z_DEFAULT_COMPRESSION",
    "Z_OK",
    "Z_STREAM_ERROR",
    "Z_NO_FLUSH",
    "Z_FINISH",
    // added by e50
    // <lz4frame.h> (backup/basebackup_lz4.c, under USE_LZ4)
    "LZ4F_compressionContext_t",
    "LZ4F_preferences_t",
    "LZ4F_blockSizeID_t",
    "LZ4F_errorCode_t",
    "LZ4F_VERSION",
    "LZ4F_isError",
    "LZ4F_getErrorName",
    "LZ4F_compressBound",
    "LZ4F_createCompressionContext",
    "LZ4F_freeCompressionContext",
    "LZ4F_compressBegin",
    "LZ4F_compressUpdate",
    "LZ4F_compressEnd",
    // added by e50
    // <zstd.h> (backup/basebackup_zstd.c, under USE_ZSTD)
    "ZSTD_CCtx",
    "ZSTD_createCCtx",
    "ZSTD_freeCCtx",
    "ZSTD_cParameter",
    "ZSTD_CCtx_setParameter",
    "ZSTD_ResetDirective",
    "ZSTD_CCtx_reset",
    "ZSTD_inBuffer",
    "ZSTD_outBuffer",
    "ZSTD_EndDirective",
    "ZSTD_compressStream2",
    "ZSTD_compressBound",
    "ZSTD_getErrorName",
    // added by e52
    // backup/basebackup.c: <unistd.h>: getegid() (geteuid() is listed above,
    // for miscinit.c), for the tar header of an injected file.
    "getegid",
    // added by g1
    // utils/misc/guc_tables.c: <syslog.h>'s facility codes, the values of
    // syslog_facility_options[] under HAVE_SYSLOG (system_headers.h)
    "LOG_LOCAL0",
    "LOG_LOCAL1",
    "LOG_LOCAL2",
    "LOG_LOCAL3",
    "LOG_LOCAL4",
    "LOG_LOCAL5",
    "LOG_LOCAL6",
    "LOG_LOCAL7",
    // added by el1
    // utils/error/elog.c.  <syslog.h> (system_headers.h, under HAVE_SYSLOG):
    // syslog() (`syslog$DARWIN_EXTSN` on macOS), openlog(), closelog() and
    // the option, facility and priority macros it passes.  <setjmp.h> (c.h):
    // siglongjmp(), whose sigjmp_buf parameter is an int array on macOS and
    // a struct array in glibc.  <stdio.h>: freopen(); <unistd.h>: isatty();
    // <execinfo.h> (under HAVE_EXECINFO_H): backtrace_symbols().  <errno.h>:
    // the error numbers errcode_for_file_access() and
    // errcode_for_socket_access() (port.h's ALL_CONNECTION_FAILURE_ERRNOS)
    // test that nothing else had bound; their values differ by platform.
    "syslog",
    "openlog",
    "closelog",
    "LOG_PID",
    "LOG_NDELAY",
    "LOG_NOWAIT",
    // LOG_LOCAL0: with g1's names, above
    "LOG_DEBUG",
    "LOG_INFO",
    "LOG_NOTICE",
    "LOG_WARNING",
    "LOG_ERR",
    "LOG_CRIT",
    "siglongjmp",
    "freopen",
    "isatty",
    "backtrace_symbols",
    "EROFS",
    "ENOTEMPTY",
    "EIO",
    "ENAMETOOLONG",
    "ECONNABORTED",
    "EHOSTDOWN",
    "EHOSTUNREACH",
    "ENETDOWN",
    "ENETRESET",
    "ENETUNREACH",
    "ETIMEDOUT",
    // <libintl.h>, under ENABLE_NLS (see gettext above): elog.c's
    // EVALUATE_MESSAGE macros translate with the message's domain
    "dgettext",
    "dngettext",
    // added by x1
    // port/posix_sema.c: <semaphore.h> (system_headers.h, under the
    // condition that compiles the file) and EDEADLK (<errno.h>, 35 in
    // glibc, 11 on macOS).
    "sem_t",
    "sem_init",
    "sem_destroy",
    "sem_open",
    "sem_close",
    "sem_unlink",
    "sem_wait",
    "sem_trywait",
    "sem_post",
    "EDEADLK",
    // storage/aio/method_io_uring.c: <liburing.h> (system_headers.h, under
    // IOMETHOD_IO_URING_ENABLED).  Its static inline functions, and the
    // IORING_SETUP_ and IOSQE_ flags (unsigned casts), have twins in
    // include/liburing.rs; the IORING_OP_ codes are the enumerators of
    // enum io_uring_op.
    "io_uring",
    "io_uring_sqe",
    "io_uring_cqe",
    "io_uring_params",
    "io_uring_op",
    "io_uring_sqe_flags_bit",
    "io_uring_queue_init",
    "io_uring_queue_init_mem",
    "io_uring_queue_exit",
    "io_uring_submit",
    "io_uring_wait_cqes",
    "io_uring_peek_batch_cqe",
    // libpq/be-gssapi-common.c and be-secure-gssapi.c: <gssapi/gssapi.h>
    // and <gssapi/gssapi_ext.h> (libpq/pg-gssapi.h, under ENABLE_GSS).
    // GSS_C_NO_OID, GSS_C_NULL_OID (casts of 0 to a pointer) and
    // GSS_ERROR() have twins in libc.rs.
    "gss_display_status",
    "gss_store_cred_into",
    "gss_wrap",
    "gss_unwrap",
    "gss_wrap_size_limit",
    "gss_key_value_element_desc",
    "gss_key_value_set_desc",
    "GSS_C_GSS_CODE",
    "GSS_C_MECH_CODE",
    "GSS_C_INITIATE",
    "GSS_C_QOP_DEFAULT",
    // added by pt1
    // port/strerror.c: the platform's strerror_r() (<string.h>; an int on
    // macOS, STRERROR_R_INT, a char * in glibc under _GNU_SOURCE), which
    // the C reaches after #undef strerror_r; Rust code that means port.h's
    // strerror_r calls pg_strerror_r by that name.  get_errno_symbol()
    // names every <errno.h> code below; their values differ by platform.
    "strerror_r",
    "E2BIG",
    "EACCES",
    "EADDRNOTAVAIL",
    "EAFNOSUPPORT",
    "EALREADY",
    "EBADMSG",
    "EBUSY",
    "ECHILD",
    "ECONNREFUSED",
    "EDOM",
    "EEXIST",
    "EFAULT",
    "EINPROGRESS",
    "EINVAL",
    "EISCONN",
    "ELOOP",
    "EMLINK",
    "EMSGSIZE",
    "ENOBUFS",
    "ENODEV",
    "ENOENT",
    "ENOEXEC",
    "ENOTCONN",
    "ENOTDIR",
    "ENOTSOCK",
    "ENOTSUP",
    "ENOTTY",
    "ENXIO",
    "EPERM",
    "EPROTONOSUPPORT",
    "ERANGE",
    "ESRCH",
    "ETXTBSY",
    "EXDEV",
    // port/snprintf.c: strchrnul() (<string.h>; glibc declares it under
    // _GNU_SOURCE, macOS since 15.4), which dopr() calls where
    // HAVE_DECL_STRCHRNUL is 1
    "strchrnul",
    // port/path.c: getcwd() (<unistd.h>) in make_absolute_path()
    "getcwd",
    // added by xr
    // <zstd.h> (access/transam/xlogreader.c, under USE_ZSTD): RestoreBlockImage()
    "ZSTD_decompress",
    // added by c5
    // common/compression.c (validate_compress_specification(), under
    // USE_ZSTD): <zstd.h>
    "ZSTD_maxCLevel",
    "ZSTD_minCLevel",
    // added by c6
    // common/username.c: getpwuid() from <pwd.h> (system_headers.h)
    "getpwuid",
    // common/exec.c: realpath() from <stdlib.h> (`realpath$DARWIN_EXTSN`
    // on macOS), R_OK and X_OK from <unistd.h> for access(), LC_ALL from
    // <locale.h>
    "realpath",
    "R_OK",
    "X_OK",
    "LC_ALL",
    // common/ip.c: getnameinfo() from <netdb.h>; EAI_FAIL (4 on macOS, -4
    // in glibc) and EAI_MEMORY (6 on macOS, -10 in glibc)
    "getnameinfo",
    "EAI_FAIL",
    "EAI_MEMORY",
    // common/exec.c, under EXEC_BACKEND: personality() and
    // ADDR_NO_RANDOMIZE from <sys/personality.h> (Linux; system_headers.h)
    "personality",
    "ADDR_NO_RANDOMIZE",
    // added by pt3
    // port/pgsleep.c: nanosleep() (<time.h>)
    "nanosleep",
    // port/pgstrsignal.c: strsignal() (<string.h>), under HAVE_STRSIGNAL
    "strsignal",
    // port/pgmkdirp.c: S_IXUSR (<sys/stat.h>), with S_IWUSR above
    "S_IXUSR",
    // port/pqsignal.c: sigaction() and its struct, whose handler members
    // are reached through libc.rs's accessors (sa_handler and sa_sigaction
    // are macros naming union members, which differ by platform); the
    // flags; siginfo_t, whose si_pid and si_uid are macros in glibc (see
    // libc.rs); raise(); NSIG, from which the file sizes its handler table
    "sigaction",
    "SA_RESTART",
    "SA_SIGINFO",
    "SA_NOCLDSTOP",
    "siginfo_t",
    "raise",
    "NSIG",
    // port/chklocale.c: nl_langinfo_l() (<langinfo.h>; on macOS
    // <xlocale/_langinfo.h>, which <langinfo.h> includes); CODESET is in
    // libc.rs, by hand: glibc declares it both as an enumerator and as a
    // macro of the same name
    "nl_langinfo_l",
    "nl_item",
    // port/pg_localeconv_r.c: localeconv_l() (macOS, <xlocale/_locale.h>
    // from <locale.h>; under HAVE_LOCALECONV_L), and glibc's nl_langinfo()
    // items for the members of struct lconv, the enum constants that
    // <langinfo.h> names DECIMAL_POINT and the rest under __USE_GNU (the
    // twins are in libc.rs, under the file's TRANSLATE_FROM_LANGINFO test)
    "localeconv_l",
    "__DECIMAL_POINT",
    "__THOUSANDS_SEP",
    "__GROUPING",
    "__INT_CURR_SYMBOL",
    "__CURRENCY_SYMBOL",
    "__MON_DECIMAL_POINT",
    "__MON_THOUSANDS_SEP",
    "__MON_GROUPING",
    "__POSITIVE_SIGN",
    "__NEGATIVE_SIGN",
    "__INT_FRAC_DIGITS",
    "__FRAC_DIGITS",
    "__P_CS_PRECEDES",
    "__P_SEP_BY_SPACE",
    "__N_CS_PRECEDES",
    "__N_SEP_BY_SPACE",
    "__P_SIGN_POSN",
    "__N_SIGN_POSN",
    // added by pt2
    // port/pg_crc32c_armv8_choose.c and port/pg_popcount_aarch64.c: the
    // CPU feature tests, getauxval() (glibc) or elf_aux_info() (FreeBSD,
    // OpenBSD) from <sys/auxv.h> with AT_HWCAP and the HWCAP bits
    // (system_headers.h, under the C's #if); AT_HWCAP2 and HWCAP2_CRC32 are
    // 32-bit ARM's
    "getauxval",
    "elf_aux_info",
    "AT_HWCAP",
    "AT_HWCAP2",
    "HWCAP_CRC32",
    "HWCAP_PMULL",
    "HWCAP_SVE",
    "HWCAP2_CRC32",
    // port/getpeereid.c: struct ucred and SO_PEERCRED (Linux, glibc's
    // <sys/socket.h> under _GNU_SOURCE); struct xucred, LOCAL_PEERCRED and
    // XUCRED_VERSION (<sys/ucred.h>, Debian GNU/kFreeBSD); getpeerucred()
    // and its accessors (<ucred.h>, Solaris).  getsockopt() and SOL_SOCKET
    // are above.
    "ucred",
    "SO_PEERCRED",
    "xucred",
    "LOCAL_PEERCRED",
    "XUCRED_VERSION",
    "ucred_t",
    "getpeerucred",
    "ucred_geteuid",
    "ucred_getegid",
    "ucred_free",
    // port/pthread_barrier_wait.c (<pthread.h>, which port/pg_pthread.h
    // includes): the mutex and condition variable the replacement barrier
    // is built on
    "pthread_cond_init",
    "pthread_cond_destroy",
    "pthread_cond_broadcast",
    "pthread_cond_wait",
    "pthread_mutex_init",
    "pthread_mutex_destroy",
    "pthread_mutex_lock",
    "pthread_mutex_unlock",
    // port/explicit_bzero.c: memset_explicit() (C23) and explicit_memset()
    // (NetBSD) from <string.h>, where the C library has them; macOS's
    // memset_s() is declared in libc.rs (see there)
    "memset_explicit",
    "explicit_memset",
    // port/pg_numa.c, under USE_LIBNUMA: <numa.h> and <numaif.h>
    // (system_headers.h)
    "get_mempolicy",
    "numa_available",
    "numa_move_pages",
    "numa_max_node",
];

/// Symbols that pg_config_manual.h defines, or not, according to the
/// symbols of pg_config.h, and that make C code differ: MEMORY_CONTEXT_CHECKING
/// and CLOBBER_FREED_MEMORY follow USE_ASSERT_CHECKING (the first also
/// USE_VALGRIND).  MEMORY_CONTEXT_CHECKING changes struct layouts
/// (MemoryChunk's requested_size) and what headers declare, so it cannot be
/// a constant like ASSERT_CHECKING.  The preprocessor makes the test, on the
/// headers bindgen reads: manual_cfgs.h declares a typedef named with
/// MANUAL_CFG_PREFIX for each symbol that is defined.  Each becomes a cfg of
/// pg_sys of the same name and is passed on to the backend crates together
/// with the CONFIG_CFGS (see config_cfgs.rs), so that `#ifdef X` in a ported
/// file is `#[cfg(X)]` there too.
const MANUAL_CFGS: &[&str] = &[
    // nodes/nodes.h (stringToNodeWithLocations) and nodes/readfuncs.h
    // (restore_location_fields); defined in an assert-enabled build
    "DEBUG_NODE_TESTS_ENABLED",
    "MEMORY_CONTEXT_CHECKING",
    "CLOBBER_FREED_MEMORY",
    // Defined on Windows (not Cygwin); a developer may also define it in
    // pg_config_manual.h to test those code paths (a -D in CFLAGS is not
    // seen here).  It also makes NON_EXEC_STATIC variables (c.h) global
    // (utils/misc/injection_point.c: ActiveInjectionPoints).
    "EXEC_BACKEND",
    // Defined in an assert-enabled build, or by a developer; enables the
    // debug_discard_caches GUC's forced cache flushes
    // (utils/cache/inval.c: AcceptInvalidationMessages()).
    "DISCARD_CACHES_ENABLED",
    // Developer symbols that pg_config_manual.h has commented out.  They
    // are listed so that a developer who uncomments one gets the Rust
    // built the same way as the C (USE_VALGRIND then fails to compile where
    // a Valgrind client request has no twin, which is the intent).
    "USE_VALGRIND",
    "RANDOMIZE_ALLOCATED_MEMORY",
    // utils/freepage.h: a developer symbol that nothing defines (a developer
    // adds it to pg_config_manual.h).  It adds a field to FreePageManager,
    // so the bindings must follow it like the C does.
    "FPM_EXTRA_ASSERTS",
    // pg_config_manual.h's developer symbol, commented out there.  It adds
    // fields to struct LWLock (storage/lwlock.h) and declares Trace_lwlocks,
    // Debug_deadlocks, DumpAllLocks() and others (storage/lwlock.h,
    // storage/lock.h), so the bindings must follow it like the C does
    // (storage/lmgr/lwlock.c, proc.c).
    "LOCK_DEBUG",
    // utils/init/postinit.c.  USE_SSL follows from USE_OPENSSL; HAVE_SETSID
    // comes from port.h, everywhere but Windows.
    "USE_SSL",
    "HAVE_SETSID",
    // Not pg_config_manual.h's but port.h's, which defines it on every
    // platform but Windows; utils/misc/stack_depth.c tests it.
    "HAVE_GETRLIMIT",
    // storage/pmsignal.h's, from the system headers (Linux, FreeBSD): it
    // decides between the two definitions of PostmasterIsAlive()
    // (commands/vacuum.c).
    "USE_POSTMASTER_DEATH_SIGNAL",
    // From the system headers storage/pmsignal.h includes (manual_cfgs.h):
    // storage/ipc/pmsignal.c chooses its postmaster-death signal with
    // `#if defined(SIGINFO)` / `#elif defined(SIGPWR)`, and the way to
    // request it with `#if defined(PR_SET_PDEATHSIG)` (Linux) /
    // `#elif defined(PROC_PDEATHSIG_CTL)` (FreeBSD).
    "SIGINFO",
    "SIGPWR",
    "PR_SET_PDEATHSIG",
    "PROC_PDEATHSIG_CTL",
    // From the system headers (manual_cfgs.h): the socket options that
    // libpq/pqcomm.c tests with #ifdef, and __darwin__ (port/darwin.h),
    // which it tests together with TCP_KEEPALIVE.
    "TCP_NODELAY",
    "IPV6_V6ONLY",
    "TCP_KEEPIDLE",
    "TCP_KEEPALIVE_THRESHOLD",
    "TCP_KEEPALIVE",
    "__darwin__",
    "TCP_KEEPINTVL",
    "TCP_KEEPCNT",
    "TCP_USER_TIMEOUT",
    "SIO_KEEPALIVE_VALS",
    // libpq/pqsignal.c: pqinitmask() tests each signal it names with
    // #ifdef (<signal.h>, from c.h; port/win32_port.h on Windows, which
    // defines neither SIGBUS nor SIGSYS).
    "SIGTRAP",
    "SIGABRT",
    "SIGILL",
    "SIGFPE",
    "SIGSEGV",
    "SIGBUS",
    "SIGSYS",
    "SIGCONT",
    "SIGQUIT",
    "SIGTERM",
    "SIGALRM",
    // storage/file/copydir.c: clone_file() tests it with HAVE_COPYFILE
    // (<copyfile.h>, macOS; manual_cfgs.h)
    "COPYFILE_CLONE_FORCE",
    // libpq/ifaddr.c: where there is neither WIN32 nor HAVE_GETIFADDRS, the
    // C includes <sys/ioctl.h> and <net/if.h> and tests these (manual_cfgs.h
    // does the same, under the same conditions, so on a platform with
    // getifaddrs() neither is ever set).
    "SIOCGIFCONF",
    "_SIZEOF_ADDR_IFREQ",
    // port/win32_port.h's (Windows, not Cygwin): libpq/libpq-be.h (Port's
    // gss member) and libpq/auth.c's SSPI authentication.
    "ENABLE_SSPI",
    // pg_config_manual.h's, defined where USE_POSIX_FADVISE is, and
    // port/darwin.h's on macOS: storage/buffer/localbuf.c's
    // PrefetchLocalBuffer() and bufmgr.c's PrefetchSharedBuffer().
    "USE_PREFETCH",
    // The PAM and LDAP headers' (system_headers.h, under USE_PAM and
    // USE_LDAP): libpq/auth.c tests them with #ifdef and #ifndef.
    "_PAM_LEGACY_NONCONST",
    // libpq/hba.c: <ldap.h>'s own symbol for OpenLDAP (system_headers.h)
    "LDAP_API_FEATURE_X_OPENLDAP",
    "LDAP_OPT_DIAGNOSTIC_MESSAGE",
    "LDAP_NO_ATTRS",
    "LDAPS_PORT",
    // From the system headers (manual_cfgs.h): the signals that
    // postmaster/postmaster.c ignores under #ifdef (Windows has none of
    // them).
    "SIGTTIN",
    "SIGTTOU",
    "SIGXFSZ",
    // The OpenSSL headers' (system_headers.h, under USE_OPENSSL).
    // libpq/be-secure-openssl.c tests the first eight with #ifdef; the
    // last two decide what the headers declare, and the twins in
    // include/openssl/ follow them.
    "SSL_OP_NO_RENEGOTIATION",
    "SSL_OP_NO_CLIENT_RENEGOTIATION",
    "SSL_R_VERSION_TOO_HIGH",
    "SSL_R_VERSION_TOO_LOW",
    "ERR_SYSTEM_ERROR",
    "TLS1_1_VERSION",
    "TLS1_2_VERSION",
    "TLS1_3_VERSION",
    "OPENSSL_NO_DEPRECATED_3_0",
    "OPENSSL_NO_FILENAMES",
    // port/sysv_sema.c and port/sysv_shmem.c: from the system headers they
    // include (manual_cfgs.h).  EIDRM (both files), EAGAIN and EWOULDBLOCK
    // (PGSemaphoreTryLock()); MAP_HUGETLB, MAP_HUGE_MASK and MAP_HUGE_SHIFT
    // (Linux's huge pages); HAVE_LINUX_EIDRM_BUG (port/linux.h, through
    // pg_config_os.h); and the compilers' __linux__ and __CYGWIN__.
    "EIDRM",
    "EAGAIN",
    "EWOULDBLOCK",
    "MAP_HUGETLB",
    "MAP_HUGE_MASK",
    "MAP_HUGE_SHIFT",
    "HAVE_LINUX_EIDRM_BUG",
    "__linux__",
    "__CYGWIN__",
    // storage/file/fd.c (manual_cfgs.h): pg_config_manual.h's
    // USE_POSIX_FADVISE (HAVE_DECL_POSIX_FADVISE and HAVE_POSIX_FADVISE),
    // port/darwin.h's HAVE_FSYNC_WRITETHROUGH (HAVE_DECL_F_FULLFSYNC),
    // storage/fd.h's PG_O_DIRECT_USE_F_NOCACHE, and the system headers'
    // POSIX_FADV_DONTNEED, POSIX_FADV_WILLNEED (glibc), MS_ASYNC (macOS and
    // glibc), F_FULLFSYNC, F_NOCACHE (macOS) and O_DIRECT (glibc, under
    // _GNU_SOURCE, which Meson defines on Linux and the bindings see), which
    // fd.c and fd.h test with #if defined().
    "USE_POSIX_FADVISE",
    "HAVE_FSYNC_WRITETHROUGH",
    "PG_O_DIRECT_USE_F_NOCACHE",
    "POSIX_FADV_DONTNEED",
    "POSIX_FADV_WILLNEED",
    "MS_ASYNC",
    "F_FULLFSYNC",
    "F_NOCACHE",
    "O_DIRECT",
    // access/transam/xlog.c's wal_sync_method_options (manual_cfgs.h):
    // <fcntl.h>'s O_SYNC and O_DSYNC.
    "O_SYNC",
    "O_DSYNC",
    // storage/dsm_impl.h derives them from WIN32 and HAVE_SHM_OPEN (port.h,
    // everywhere but Windows): which implementations of dynamic shared
    // memory storage/ipc/dsm_impl.c compiles, and its option table
    // (manual_cfgs.h)
    "USE_DSM_POSIX",
    "USE_DSM_SYSV",
    "USE_DSM_WINDOWS",
    "USE_DSM_MMAP",
    // storage/ipc/waiteventset.c: the wait primitive and the latch wake-up
    // the file chooses with #if blocks of its own, from HAVE_SYS_EPOLL_H,
    // HAVE_KQUEUE, HAVE_POLL (port.h) and HAVE_SYS_SIGNALFD_H; manual_cfgs.h
    // makes the choice with the C's two blocks, unchanged.  POLLRDHUP is
    // <poll.h>'s (glibc's under _GNU_SOURCE).
    "WAIT_USE_EPOLL",
    "WAIT_USE_KQUEUE",
    "WAIT_USE_POLL",
    "WAIT_USE_WIN32",
    "WAIT_USE_SIGNALFD",
    "WAIT_USE_SELF_PIPE",
    "POLLRDHUP",
    // added by x1
    // From the system headers (manual_cfgs.h): <semaphore.h>'s SEM_FAILED,
    // which port/posix_sema.c tests with #ifdef, and <liburing.h>'s
    // IORING_SETUP_NO_MMAP, which storage/aio/method_io_uring.c tests with
    // #if defined(); each header under the condition that compiles the
    // file.
    "SEM_FAILED",
    "IORING_SETUP_NO_MMAP",
    // added by pt1
    // port/snprintf.c (manual_cfgs.h): `#if !HAVE_DECL_STRCHRNUL`, a test
    // of the value pg_config.h gives (0 or 1), not of a definition
    "HAVE_DECL_STRCHRNUL",
    // port/strerror.c's get_errno_symbol() (manual_cfgs.h): the <errno.h>
    // codes it names under #ifdef, and its three tests of one code
    // against another (the C's #if, unchanged)
    "EALREADY",
    "EBADMSG",
    "ELOOP",
    "ENOTSUP",
    "EOVERFLOW",
    "EROFS",
    "ETXTBSY",
    "ENOTEMPTY_NOT_EEXIST",
    "EOPNOTSUPP_NOT_ENOTSUP",
    "EWOULDBLOCK_NOT_EAGAIN",
    // added by pt3
    // port/pqsignal.c: `#ifdef SA_NOCLDSTOP` (<signal.h>)
    "SA_NOCLDSTOP",
    // port/pg_localeconv_r.c: `#ifdef MON_THOUSANDS_SEP` (<langinfo.h>;
    // glibc defines it under __USE_GNU), its TRANSLATE_FROM_LANGINFO
    "MON_THOUSANDS_SEP",
    // added by pt2
    // port/explicit_bzero.c (manual_cfgs.h): `#elif HAVE_DECL_MEMSET_S`, a
    // test of the value pg_config.h gives (0 or 1), not of a definition
    "HAVE_DECL_MEMSET_S",
    // port/getpeereid.c (manual_cfgs.h): which way the peer's credentials
    // are read, from the system headers it includes
    "SO_PEERCRED",
    "LOCAL_PEERCRED",
    // port/pg_crc32c_armv8_choose.c (manual_cfgs.h): pg_pmull_available()
    // tests `defined(HWCAP_PMULL)`, from <sys/auxv.h> where the C includes
    // it
    "HWCAP_PMULL",
];

/// Prefix of the typedefs through which manual_cfgs.h reports the
/// MANUAL_CFGS symbols that are defined.
const MANUAL_CFG_PREFIX: &str = "pg_manual_cfg__";

/// Symbols of pg_config.h that make a header declare something differently,
/// so that the header's twin has to choose the same way the `#if` does.
///
/// Each is passed to the pg_sys crate as a cfg of the same name when
/// pg_config.h defines it: `#if defined(X) || defined(Y)` in the header is
/// `#[cfg(any(X, Y))]` in the twin.
const CONFIG_CFGS: &[&str] = &[
    // Headers that declare a function only in assert-enabled builds
    // (access/tupdesc.h: verify_compact_attribute; utils/relcache.h:
    // AssertCouldGetRelation).  Everything else follows ASSERT_CHECKING.
    "USE_ASSERT_CHECKING",
    // c.h: gettext() and _()
    "ENABLE_NLS",
    // common/int.h
    "HAVE__BUILTIN_OP_OVERFLOW",
    // c.h: HAVE_INT128 follows from it (see pg_add_s64_overflow)
    "PG_INT128_TYPE",
    // port/pg_bitutils.h
    "HAVE_X86_64_POPCNTQ",
    "USE_SVE_POPCNT_WITH_RUNTIME_CHECK",
    // utils/pg_locale.h (the icu member of pg_locale_struct), the ICU
    // headers in system_headers.h, and utils/adt/pg_locale_icu.c
    "USE_ICU",
    // access/common/toast_compression.c: the lz4 functions, and <lz4.h> in
    // system_headers.h
    "USE_LZ4",
    // utils/adt/pg_locale_libc.c: its own mbstowcs_l() and wcstombs_l()
    // where the C library has none
    "HAVE_MBSTOWCS_L",
    "HAVE_WCSTOMBS_L",
    // utils/injection_point.h: INJECTION_POINT() and friends
    "USE_INJECTION_POINTS",
    // the libxml2 headers in system_headers.h, and utils/adt/xml.c
    "USE_LIBXML",
    // storage/s_lock.h: the ARM spinlock is __sync_lock_test_and_set() only
    // where configure found it
    "HAVE_GCC__SYNC_INT32_TAS",
    // port/pg_crc32c.h: the implementation COMP_CRC32C() calls
    "USE_SSE42_CRC32C",
    "USE_SSE42_CRC32C_WITH_RUNTIME_CHECK",
    "USE_ARMV8_CRC32C",
    "USE_LOONGARCH_CRC32C",
    "USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK",
    // storage/page/checksum.c: the AVX2 variant of the page checksum
    "USE_AVX2_WITH_RUNTIME_CHECK",
    "WORDS_BIGENDIAN",
    // c.h: HAVE_PG_INTEGER_CONSTANT_P follows from it (see port/pg_crc32c.rs)
    "HAVE__BUILTIN_CONSTANT_P",
    // utils/error/assert.c: backtrace() and backtrace_symbols_fd()
    "HAVE_BACKTRACE_SYMBOLS",
    // utils/misc/ps_status.c: which way the ps display is updated, and
    // setproctitle() and setproctitle_fast() in libc.rs
    "HAVE_SETPROCTITLE",
    "HAVE_SETPROCTITLE_FAST",
    // libpq/libpq-be.h (Port's GSS members) and utils/init/postinit.c
    "ENABLE_GSS",
    // utils/misc/stack_depth.c: __builtin_frame_address(0) or the address
    // of a local (see builtins.rs)
    "HAVE__BUILTIN_FRAME_ADDRESS",
    // commands/variable.c: check_bonjour() and check_ssl_sni()
    "USE_BONJOUR",
    "HAVE_SSL_CTX_SET_CLIENT_HELLO_CB",
    // libpq/ifaddr.c: which pg_foreach_ifaddr() is compiled, and the size
    // of a struct ifreq in the SIOCGIFCONF one
    "HAVE_GETIFADDRS",
    "HAVE_STRUCT_SOCKADDR_SA_LEN",
    // libpq/auth.c: the authentication methods built in, and the PAM and
    // LDAP headers in system_headers.h
    "USE_PAM",
    "USE_BSD_AUTH",
    "USE_LDAP",
    "HAVE_LDAP_INITIALIZE",
    // postmaster/postmaster.c: sd_notify() and pthread_is_threaded_np(),
    // under these (system_headers.h includes their headers under the same
    // #ifdefs)
    "USE_SYSTEMD",
    "HAVE_PTHREAD_IS_THREADED_NP",
    // libpq/be-secure-openssl.c: built only with OpenSSL (the module of
    // be_libpq is under the same cfg); session tickets and the server
    // certificate's signature algorithm
    "USE_OPENSSL",
    "HAVE_SSL_CTX_SET_NUM_TICKETS",
    "HAVE_X509_GET_SIGNATURE_INFO",
    // src/backend/port: which semaphore and shared memory implementation is
    // compiled (meson.build there; crate.rs selects the ports the same
    // way), and port/sysv_sema.c's own union semun where the system has none
    "USE_SYSV_SEMAPHORES",
    "USE_SYSV_SHARED_MEMORY",
    "HAVE_UNION_SEMUN",
    // storage/aio.h: IOMETHOD_IO_URING_ENABLED, defined when USE_LIBURING is
    // and EXEC_BACKEND (a MANUAL_CFGS symbol) is not; the IoMethod enum,
    // pgaio_uring_ops and storage/aio/aio.c's tables follow it
    "USE_LIBURING",
    // storage/file/fd.c: pg_flush_data()'s sync_file_range() (Linux),
    // SyncDataDirectory()'s syncfs() (Linux), FileFallocate()'s
    // posix_fallocate() (not macOS); storage/fd.h's FileExtendMethod
    "HAVE_SYNC_FILE_RANGE",
    "HAVE_SYNCFS",
    "HAVE_POSIX_FALLOCATE",
    // storage/file/copydir.c: clone_file() uses copyfile() (macOS) or
    // copy_file_range() (Linux, FreeBSD), whichever configure found
    "HAVE_COPYFILE",
    "HAVE_COPY_FILE_RANGE",
    // port/pg_numa.h: pg_numa_touch_mem_if_required() is an inline function
    // with libnuma and an empty macro without (storage/ipc/shmem.c)
    "USE_LIBNUMA",
    // added by e46
    // access/transam/xloginsert.c: the zstd compression of full-page
    // images, and <zstd.h> in system_headers.h
    "USE_ZSTD",
    // added by e50
    // backup/basebackup_gzip.c: the gzip sink, and <zlib.h> in
    // system_headers.h
    "HAVE_LIBZ",
    // added by e75
    // timezone/pgtz.c: pg_TZDIR() returns the system's time zone directory
    // when the build is configured with -Dsystem_tzdata
    "SYSTEMTZDIR",
    // added by g1
    // utils/misc/guc_tables.c: <syslog.h> and syslog_facility_options[]
    // (#ifdef HAVE_SYSLOG); PG_KRB_SRVTAB, the boot value of
    // krb_server_keyfile, which pg_config.h defines when the build has
    // GSSAPI and guc_tables.c defines as "" otherwise (#ifndef)
    "HAVE_SYSLOG",
    "PG_KRB_SRVTAB",
    // utils/error/elog.c (el1) uses HAVE_SYSLOG too: the syslog
    // destination, and <syslog.h> in system_headers.h
    // added by x1
    // src/backend/port: posix_sema.c is compiled under either of these
    // (meson.build there; crate.rs selects the port the same way), and
    // chooses between its two kinds with them
    "USE_UNNAMED_POSIX_SEMAPHORES",
    "USE_NAMED_POSIX_SEMAPHORES",
    // storage/aio/method_io_uring.c: rings in shared memory, where liburing
    // has io_uring_queue_init_mem()
    "HAVE_IO_URING_QUEUE_INIT_MEM",
    // added by pt1
    // port/strerror.c: which strerror_r() the platform has, if any
    "HAVE_STRERROR_R",
    "STRERROR_R_INT",
    // added by c6
    // common/exec.c: pg_disable_aslr() (under EXEC_BACKEND) uses
    // personality() or procctl(), and system_headers.h includes
    // <sys/personality.h> under the first
    "HAVE_SYS_PERSONALITY_H",
    "HAVE_SYS_PROCCTL_H",
    // added by pt3
    // port/pqsignal.c: the wrapper handler's signature and what it reads
    "HAVE_SA_SIGINFO",
    // port/pgstrsignal.c: strsignal(), or the fallback text
    "HAVE_STRSIGNAL",
    // port/pg_localeconv_r.c: localeconv_l(), where nl_langinfo_l() has
    // no lconv items
    "HAVE_LOCALECONV_L",
    // added by pt2
    // src/port/meson.build's replace_funcs_neg: the replacement is compiled
    // where the C library lacks the function (src/port/crate.rs)
    "HAVE_EXPLICIT_BZERO",
    "HAVE_GETPEEREID",
    "HAVE_PTHREAD_BARRIER_WAIT",
    "HAVE_TIMINGSAFE_BCMP",
    // src/port/meson.build's replace_funcs_pos: the CRC-32C variants
    // compiled (src/port/crate.rs; USE_SSE42_CRC32C_WITH_RUNTIME_CHECK and
    // USE_ARMV8_CRC32C* are above), and the PMULL part of
    // port/pg_crc32c_armv8.c
    "USE_SLICING_BY_8_CRC32C",
    "USE_PMULL_CRC32C_WITH_RUNTIME_CHECK",
    // port/pg_crc32c_armv8_choose.c, port/pg_popcount_aarch64.c: how the
    // CPU's features are read
    "HAVE_GETAUXVAL",
    "HAVE_ELF_AUX_INFO",
    // port/explicit_bzero.c: which zeroing function the C library has
    "HAVE_MEMSET_EXPLICIT",
    "HAVE_EXPLICIT_MEMSET",
    // port/getpeereid.c: Solaris's getpeerucred()
    "HAVE_GETPEERUCRED",
];

/// ICU functions that ported code calls, by the names the C source spells.
///
/// ICU's headers rename every function of its C API with a macro
/// (unicode/urename.h): `ucol_open` is really `ucol_open_79`, or whatever
/// suffix U_ICU_ENTRY_POINT_RENAME appends in the ICU the build uses, and no
/// suffix at all where renaming is disabled.  Bindgen sees the declarations
/// after preprocessing, so it emits them under their renamed, linkable
/// names.  Each name listed here is also passed through the same macros
/// (see icu_link_names.h below), and pg_sys re-exports the renamed function
/// under the name listed, so a port writes `ucol_open(...)` as the C does.
/// No version number appears anywhere in this file.
const ICU_FUNCTIONS: &[&str] = &[
    // unicode/uchar.h
    "u_hasBinaryProperty",
    "u_isalnum",
    "u_isalpha",
    "u_isdigit",
    "u_isgraph",
    "u_islower",
    "u_isprint",
    "u_ispunct",
    "u_isspace",
    "u_isupper",
    "u_isxdigit",
    "u_tolower",
    "u_toupper",
    // unicode/ucasemap.h
    "ucasemap_open",
    "ucasemap_utf8FoldCase",
    "ucasemap_utf8ToLower",
    "ucasemap_utf8ToTitle",
    "ucasemap_utf8ToUpper",
    // unicode/ucnv.h
    "ucnv_fromUChars",
    "ucnv_open",
    "ucnv_toUChars",
    // unicode/ucol.h
    "ucol_close",
    "ucol_getRules",
    "ucol_getSortKey",
    "ucol_getVersion",
    "ucol_nextSortKeyPart",
    "ucol_open",
    "ucol_openRules",
    "ucol_setAttribute",
    "ucol_strcoll",
    "ucol_strcollUTF8",
    // unicode/uiter.h
    "uiter_setString",
    "uiter_setUTF8",
    // unicode/uloc.h
    "uloc_canonicalize",
    "uloc_countAvailable",
    "uloc_getAvailable",
    "uloc_getDisplayName",
    "uloc_getLanguage",
    "uloc_toLanguageTag",
    // unicode/ustring.h
    "u_strFoldCase",
    "u_strToLower",
    "u_strToTitle",
    "u_strToUpper",
    "u_strcat",
    "u_strcpy",
    "u_strlen",
    // unicode/utypes.h
    "u_errorName",
    // unicode/uversion.h
    "u_versionToString",
];

/// ICU macro constants that ported code uses.  Each is a plain decimal
/// literal in the ICU headers, so bindgen's `int` is the C type.  The types
/// that the functions above take (UErrorCode, UColAttribute, UProperty and
/// the other enums, with their constants) come with the functions.
const ICU_ALLOWLIST: &[&str] = &[
    // unicode/stringoptions.h
    "U_FOLD_CASE_DEFAULT",
    "U_FOLD_CASE_EXCLUDE_SPECIAL_I",
    // unicode/uchar.h: a string literal, which bindgen makes a byte array
    // with the terminating NUL
    "U_UNICODE_VERSION",
    // unicode/uloc.h
    "ULOC_LANG_CAPACITY",
    // unicode/uvernum.h
    "U_ICU_VERSION_MAJOR_NUM",
    // unicode/uversion.h
    "U_MAX_VERSION_STRING_LENGTH",
];

/// Prefix of the typedefs through which the ICU headers' renaming reaches
/// build.rs: see icu_link_names.h.
const ICU_LINK_NAME_PREFIX: &str = "pg_icu_link_name__";

/// The items of the libxml2 headers (system_headers.h, under USE_LIBXML)
/// that utils/adt/xml.c uses: functions, types, enumerations (each brings
/// its constants) and global variables.  The types that these use (the
/// structs behind xmlDocPtr, xmlNodePtr, xmlError and the others) come with
/// them.  Each name is an anchored pattern.
const LIBXML_ALLOWLIST: &[&str] = &[
    // libxml/chvalid.h: the range tables of the xmlIs*Q macros (their twins
    // are in include/libxml/chvalid.rs)
    "xmlCharInRange",
    "xmlIsBaseCharGroup",
    "xmlIsCombiningGroup",
    "xmlIsDigitGroup",
    "xmlIsExtenderGroup",
    // libxml/globals.h: what the per-thread "global" macros xmlGenericError,
    // xmlGenericErrorContext, xmlStructuredError and
    // xmlStructuredErrorContext expand to, and xmlFree's in a build with
    // LIBXML_THREAD_ALLOC_ENABLED (twins in include/libxml/globals.rs)
    "__xmlFree",
    "__xmlGenericError",
    "__xmlGenericErrorContext",
    "__xmlStructuredError",
    "__xmlStructuredErrorContext",
    // libxml/parser.h
    "xmlCtxtReadDoc",
    "xmlCtxtReadMemory",
    "xmlFreeParserCtxt",
    "xmlGetExternalEntityLoader",
    "xmlInitParser",
    "xmlKeepBlanksDefault",
    "xmlNewParserCtxt",
    "xmlParseBalancedChunkMemory",
    "xmlParserOption",
    "xmlSetExternalEntityLoader",
    "xmlExternalEntityLoader",
    // libxml/parserInternals.h
    "xmlNewStringInputStream",
    // libxml/tree.h
    "xmlAddChildList",
    "xmlBufferContent",
    "xmlBufferCreate",
    "xmlBufferFree",
    "xmlBufferLength",
    "xmlBufferPtr",
    "xmlCopyNode",
    "xmlDocPtr",
    "xmlDocSetRootElement",
    "xmlElementType",
    "xmlFreeDoc",
    "xmlFreeNode",
    "xmlNewDoc",
    "xmlNewDocText",
    "xmlNewNode",
    "xmlNodeDump",
    "xmlNodePtr",
    "xmlParserCtxtPtr",
    "xmlParserInputPtr",
    // libxml/entities.h
    "xmlEncodeSpecialChars",
    // libxml/xmlerror.h
    "xmlError",
    "xmlErrorPtr",
    "xmlErrorDomain",
    "xmlErrorLevel",
    "xmlGenericErrorFunc",
    "xmlParserErrors",
    "xmlParserPrintFileContext",
    "xmlSetGenericErrorFunc",
    "xmlSetStructuredErrorFunc",
    "xmlStructuredErrorFunc",
    // libxml/xmlmemory.h (USE_LIBXMLCONTEXT)
    "xmlMemSetup",
    // libxml/xmlsave.h
    "xmlSaveClose",
    "xmlSaveCtxtPtr",
    "xmlSaveDoc",
    "xmlSaveOption",
    "xmlSaveToBuffer",
    "xmlSaveTree",
    // libxml/xmlstring.h
    "xmlChar",
    "xmlGetUTF8Char",
    "xmlStrchr",
    "xmlStrcmp",
    "xmlStrdup",
    "xmlStrlen",
    "xmlStrncmp",
    "xmlStrstr",
    // libxml/xmlversion.h: LIBXML_TEST_VERSION is a call of xmlCheckVersion
    // (twin in include/libxml/xmlversion.rs)
    "LIBXML_VERSION",
    "xmlCheckVersion",
    // libxml/xmlwriter.h
    "xmlFreeTextWriter",
    "xmlNewTextWriterMemory",
    "xmlTextWriterEndElement",
    "xmlTextWriterPtr",
    "xmlTextWriterStartElement",
    "xmlTextWriterWriteAttribute",
    "xmlTextWriterWriteBase64",
    "xmlTextWriterWriteBinHex",
    "xmlTextWriterWriteRaw",
    // libxml/xpath.h
    "xmlXPathCastBooleanToNumber",
    "xmlXPathCastBooleanToString",
    "xmlXPathCastNodeSetToString",
    "xmlXPathCastNodeToString",
    "xmlXPathCastNumberToString",
    "xmlXPathCompExprPtr",
    "xmlXPathCompiledEval",
    "xmlXPathContextPtr",
    "xmlXPathCtxtCompile",
    "xmlXPathFreeCompExpr",
    "xmlXPathFreeContext",
    "xmlXPathFreeObject",
    "xmlXPathNewContext",
    "xmlXPathObjectPtr",
    "xmlXPathObjectType",
    // libxml/xpathInternals.h
    "xmlXPathRegisterNs",
    // system_headers.h: utils/adt/xml.c's PgXmlErrorPtr, a type chosen by a
    // test of LIBXML_VERSION
    "PgXmlErrorPtr",
];

/// Symbols of libxml2's own configuration (libxml/xmlversion.h) that make
/// its headers declare something differently, so that a twin has to
/// choose the same way the headers' `#if` does.  Like CONFIG_CFGS, each
/// becomes a cfg of pg_sys of the same name when the headers define it,
/// but the test is made by the preprocessor itself, on the headers bindgen
/// reads: system_headers.h declares a typedef named with
/// LIBXML_CFG_PREFIX for each symbol that is defined, and build.rs reads
/// those back from the bindings.  Apple's headers define the last one
/// according to the SDK version, which is why the test cannot be a search
/// of the header's text.
const LIBXML_CFGS: &[&str] = &[
    "LIBXML_THREAD_ENABLED",
    "LIBXML_THREAD_ALLOC_ENABLED",
    "LIBXML_HAS_DEPRECATED_MEMORY_ALLOCATION_FUNCTIONS",
];

/// Prefix of the typedefs through which system_headers.h reports the
/// LIBXML_CFGS symbols the libxml2 headers define.
const LIBXML_CFG_PREFIX: &str = "pg_libxml_cfg__";

/// The items of the OpenSSL headers (common/openssl.h in wrapper.h, and
/// system_headers.h, under USE_OPENSSL) that libpq/be-secure-openssl.c
/// uses: functions, the types it declares variables of, and macro
/// constants.  The types that the functions use (SSL, X509, BIO and the
/// rest, the callback typedefs) come with them.  The function-like macros
/// it uses have twins in include/openssl/, which call the functions and
/// use the constants listed here.  Each name is an anchored pattern.
const OPENSSL_ALLOWLIST: &[&str] = &[
    // openssl/asn1.h
    "ASN1_INTEGER_to_BN",
    "ASN1_STRING_print_ex",
    "ASN1_STRFLGS_ESC_MSB",
    "ASN1_STRFLGS_RFC2253",
    "ASN1_STRFLGS_UTF8_CONVERT",
    // openssl/bio.h (BIO_get_mem_ptr, BIO_get_mem_data, BIO_set_close,
    // BIO_clear_retry_flags, BIO_set_retry_read and BIO_set_retry_write
    // are twins)
    "BIO_clear_flags",
    "BIO_ctrl",
    "BIO_free",
    "BIO_get_data",
    "BIO_get_new_index",
    "BIO_meth_free",
    "BIO_meth_new",
    "BIO_meth_set_ctrl",
    "BIO_meth_set_read",
    "BIO_meth_set_write",
    "BIO_new",
    "BIO_new_mem_buf",
    "BIO_printf",
    "BIO_s_mem",
    "BIO_set_data",
    "BIO_set_flags",
    "BIO_set_init",
    "BIO_write",
    "BIO_CLOSE",
    "BIO_C_GET_BUF_MEM_PTR",
    "BIO_CTRL_EOF",
    "BIO_CTRL_FLUSH",
    "BIO_CTRL_INFO",
    "BIO_CTRL_SET_CLOSE",
    "BIO_FLAGS_READ",
    "BIO_FLAGS_RWS",
    "BIO_FLAGS_SHOULD_RETRY",
    "BIO_FLAGS_WRITE",
    "BIO_TYPE_SOURCE_SINK",
    // openssl/bn.h
    "BN_bn2dec",
    "BN_free",
    // openssl/buffer.h: the BIO_get_mem_ptr() result's fields are read
    "BUF_MEM",
    // openssl/crypto.h (OPENSSL_free is a twin)
    "CRYPTO_free",
    // openssl/dh.h
    "DH_check",
    "DH_free",
    "DH_CHECK_P_NOT_PRIME",
    "DH_CHECK_P_NOT_SAFE_PRIME",
    "DH_NOT_SUITABLE_GENERATOR",
    // openssl/err.h (ERR_GET_REASON and ERR_SYSTEM_ERROR are twins)
    "ERR_clear_error",
    "ERR_get_error",
    "ERR_reason_error_string",
    "ERR_REASON_MASK",
    "ERR_SYSTEM_FLAG",
    "ERR_SYSTEM_MASK",
    // openssl/evp.h (EVP_get_digestbynid is a twin)
    "EVP_get_digestbyname",
    "EVP_sha256",
    "EVP_MAX_MD_SIZE",
    // openssl/obj_mac.h
    "NID_commonName",
    "NID_md5",
    "NID_sha1",
    "NID_undef",
    // openssl/objects.h
    "OBJ_find_sigid_algs",
    "OBJ_nid2ln",
    "OBJ_nid2sn",
    "OBJ_obj2nid",
    // openssl/opensslv.h: include/openssl/mod.rs checks the twins were
    // written for this major version
    "OPENSSL_VERSION_MAJOR",
    // openssl/pem.h
    "PEM_read_DHparams",
    "PEM_read_bio_DHparams",
    // openssl/prov_ssl.h
    "TLS1_VERSION",
    "TLS1_1_VERSION",
    "TLS1_2_VERSION",
    "TLS1_3_VERSION",
    // openssl/ssl.h (SSLv23_method, SSL_CTX_set_mode,
    // SSL_CTX_set_min_proto_version, SSL_CTX_set_max_proto_version,
    // SSL_CTX_set_session_cache_mode, SSL_CTX_set_tmp_dh,
    // SSL_CTX_get0_chain_certs, SSL_CTX_set1_groups_list,
    // SSL_get_peer_certificate, SSL_get_cipher and SSL_get_cipher_bits
    // are twins)
    "SSL_accept",
    "SSL_check_private_key",
    "SSL_CIPHER_get_bits",
    "SSL_CIPHER_get_name",
    "SSL_client_hello_get0_ext",
    "SSL_CTX_check_private_key",
    "SSL_CTX_ctrl",
    "SSL_CTX_free",
    "SSL_CTX_get0_certificate",
    "SSL_CTX_get0_privatekey",
    "SSL_CTX_get_cert_store",
    "SSL_CTX_get_client_CA_list",
    "SSL_CTX_load_verify_locations",
    "SSL_CTX_new",
    "SSL_CTX_set1_cert_store",
    "SSL_CTX_set_alpn_select_cb",
    "SSL_CTX_set_cipher_list",
    "SSL_CTX_set_ciphersuites",
    "SSL_CTX_set_client_CA_list",
    "SSL_CTX_set_client_hello_cb",
    "SSL_CTX_set_default_passwd_cb",
    "SSL_CTX_set_default_passwd_cb_userdata",
    "SSL_CTX_set_info_callback",
    "SSL_CTX_set_num_tickets",
    "SSL_CTX_set_options",
    "SSL_CTX_up_ref",
    "SSL_CTX_use_PrivateKey_file",
    "SSL_CTX_use_certificate_chain_file",
    "SSL_dup_CA_list",
    "SSL_free",
    "SSL_get0_alpn_selected",
    "SSL_get1_peer_certificate",
    "SSL_get_certificate",
    "SSL_get_current_cipher",
    "SSL_get_error",
    "SSL_get_ex_data",
    "SSL_get_ex_data_X509_STORE_CTX_idx",
    "SSL_get_SSL_CTX",
    "SSL_get_version",
    "SSL_load_client_CA_file",
    "SSL_new",
    "SSL_read",
    "SSL_select_next_proto",
    "SSL_set_bio",
    "SSL_set_client_CA_list",
    "SSL_set_ex_data",
    "SSL_set_verify",
    "SSL_shutdown",
    "SSL_state_string_long",
    "SSL_use_cert_and_key",
    "SSL_write",
    "TLS_method",
    "OPENSSL_NPN_NEGOTIATED",
    "SSL_AD_DECODE_ERROR",
    "SSL_AD_INTERNAL_ERROR",
    "SSL_AD_MISSING_EXTENSION",
    "SSL_AD_UNRECOGNIZED_NAME",
    "SSL_CB_ACCEPT_EXIT",
    "SSL_CB_ACCEPT_LOOP",
    "SSL_CB_CONNECT_EXIT",
    "SSL_CB_CONNECT_LOOP",
    "SSL_CB_HANDSHAKE_DONE",
    "SSL_CB_HANDSHAKE_START",
    "SSL_CB_READ_ALERT",
    "SSL_CB_WRITE_ALERT",
    "SSL_CLIENT_HELLO_ERROR",
    "SSL_CLIENT_HELLO_SUCCESS",
    "SSL_CTRL_GET_CHAIN_CERTS",
    "SSL_CTRL_MODE",
    "SSL_CTRL_SET_GROUPS_LIST",
    "SSL_CTRL_SET_MAX_PROTO_VERSION",
    "SSL_CTRL_SET_MIN_PROTO_VERSION",
    "SSL_CTRL_SET_SESS_CACHE_MODE",
    "SSL_CTRL_SET_TMP_DH",
    "SSL_ERROR_NONE",
    "SSL_ERROR_SSL",
    "SSL_ERROR_SYSCALL",
    "SSL_ERROR_WANT_READ",
    "SSL_ERROR_WANT_WRITE",
    "SSL_ERROR_ZERO_RETURN",
    "SSL_FILETYPE_PEM",
    "SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER",
    "SSL_OP_CIPHER_SERVER_PREFERENCE",
    "SSL_OP_NO_CLIENT_RENEGOTIATION",
    "SSL_OP_NO_COMPRESSION",
    "SSL_OP_NO_RENEGOTIATION",
    "SSL_OP_NO_TICKET",
    "SSL_OP_SINGLE_DH_USE",
    "SSL_SESS_CACHE_OFF",
    "SSL_TLSEXT_ERR_ALERT_FATAL",
    "SSL_TLSEXT_ERR_NOACK",
    "SSL_TLSEXT_ERR_OK",
    "SSL_VERIFY_CLIENT_ONCE",
    "SSL_VERIFY_PEER",
    // openssl/sslerr.h
    "SSL_R_BAD_PROTOCOL_VERSION_NUMBER",
    "SSL_R_NO_PROTOCOLS_AVAILABLE",
    "SSL_R_TLSV1_ALERT_PROTOCOL_VERSION",
    "SSL_R_UNKNOWN_PROTOCOL",
    "SSL_R_UNKNOWN_SSL_VERSION",
    "SSL_R_UNSUPPORTED_PROTOCOL",
    "SSL_R_UNSUPPORTED_SSL_VERSION",
    "SSL_R_VERSION_TOO_HIGH",
    "SSL_R_VERSION_TOO_LOW",
    "SSL_R_WRONG_SSL_VERSION",
    "SSL_R_WRONG_VERSION_NUMBER",
    // openssl/tls1.h
    "TLSEXT_NAMETYPE_host_name",
    "TLSEXT_TYPE_server_name",
    // openssl/x509.h
    "X509_digest",
    "X509_free",
    "X509_get_issuer_name",
    "X509_get_serialNumber",
    "X509_get_signature_info",
    "X509_get_signature_nid",
    "X509_get_subject_name",
    "X509_NAME_ENTRY_get_data",
    "X509_NAME_ENTRY_get_object",
    "X509_NAME_entry_count",
    "X509_NAME_get_entry",
    "X509_NAME_get_text_by_NID",
    "X509_NAME_print_ex",
    "XN_FLAG_RFC2253",
    // openssl/x509_vfy.h
    "X509_STORE_CTX_get_current_cert",
    "X509_STORE_CTX_get_error",
    "X509_STORE_CTX_get_error_depth",
    "X509_STORE_CTX_get_ex_data",
    "X509_STORE_load_locations",
    "X509_STORE_set_flags",
    "X509_V_FLAG_CRL_CHECK",
    "X509_V_FLAG_CRL_CHECK_ALL",
    "X509_verify_cert_error_string",
    // added by c6
    // common/cryptohash_openssl.c: <openssl/evp.h> (EVP_MD_CTX_create and
    // EVP_MD_CTX_destroy are twins)
    "EVP_DigestFinal_ex",
    "EVP_DigestInit_ex",
    "EVP_DigestUpdate",
    "EVP_MD_CTX_free",
    "EVP_MD_CTX_new",
    "EVP_md5",
    "EVP_sha1",
    "EVP_sha224",
    "EVP_sha384",
    "EVP_sha512",
    // common/hmac_openssl.c: <openssl/hmac.h>, deprecated in OpenSSL 3 and
    // declared since pg_config.h sets OPENSSL_API_COMPAT to 1.1.1
    "HMAC_CTX_free",
    "HMAC_CTX_new",
    "HMAC_Final",
    "HMAC_Init_ex",
    "HMAC_Update",
    // added by pt2
    // openssl/rand.h: port/pg_strong_random.c (system_headers.h)
    "RAND_bytes",
    "RAND_poll",
    "RAND_status",
    // openssl/crypto.h: port/timingsafe_bcmp.c (system_headers.h)
    "CRYPTO_memcmp",
];

/// Items of the C library's headers bound on glibc only (target_os linux,
/// target_env gnu), in addition to SYSTEM_ALLOWLIST.
///
/// glibc chooses the symbol of some functions by the feature-test macros the
/// C is compiled with: under _GNU_SOURCE (glibc 2.38 and later) strtol() is
/// `__isoc23_strtol`, which accepts C23's `0b` prefix, and guc.c's
/// parse_int() reads integers with base 0.  So on glibc these come from the
/// headers, as the C sees them (c_feature_macros(), redirect_duplicates()),
/// and libc.rs re-exports them; elsewhere libc.rs declares them by hand.
/// They are not in SYSTEM_ALLOWLIST so that the other platforms' bindings
/// stay as they are.  sscanf() and strtoul() are in SYSTEM_ALLOWLIST.
///
/// The last three exist only under _GNU_SOURCE (and only in glibc).
const GLIBC_ALLOWLIST: &[&str] = &[
    // <stdlib.h>: utils/misc/guc.c and others
    "strtol",
    "strtoll",
    "strtoull",
    // <fcntl.h> and <unistd.h>, under __USE_GNU: storage/file/fd.c
    "sync_file_range",
    "SYNC_FILE_RANGE_WRITE",
    "syncfs",
];

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    let source_dir = env::var_os("PG_SOURCE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../.."));
    let source_dir = fs::canonicalize(&source_dir)
        .unwrap_or_else(|e| panic!("PG_SOURCE_DIR {}: {e}", source_dir.display()));
    let build_dir = env::var_os("PG_BUILD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| source_dir.join("build"));
    let build_dir = fs::canonicalize(&build_dir).unwrap_or_else(|e| {
        panic!(
            "PG_BUILD_DIR {}: {e} (configure and build Postgres with Meson first)",
            build_dir.display()
        )
    });

    let src_include = source_dir.join("src/include");
    let build_include = build_dir.join("src/include");
    let pg_config_h = build_include.join("pg_config.h");
    let wrapper = manifest_dir.join("wrapper.h");

    println!("cargo:rerun-if-env-changed=PG_SOURCE_DIR");
    println!("cargo:rerun-if-env-changed=PG_BUILD_DIR");
    println!("cargo:rerun-if-env-changed=BINDGEN");
    println!("cargo:rerun-if-changed={}", wrapper.display());

    let bindings = out_dir.join("bindings.rs");
    let depfile = out_dir.join("bindings.d");
    let bindgen = env::var_os("BINDGEN").unwrap_or_else(|| "bindgen".into());

    let pg_config = fs::read_to_string(&pg_config_h)
        .unwrap_or_else(|e| panic!("{}: {e}", pg_config_h.display()));
    let use_icu = pg_config_defines(&pg_config, "USE_ICU");

    // The C library's feature-test macros as Meson defines them for the C
    // of the server (-D_GNU_SOURCE and -D_FILE_OFFSET_BITS=64 on Linux, none
    // on macOS), so that every bindgen run sees the system headers as the C
    // does: the same constants, types, prototypes and symbols.
    let compile_commands = build_dir.join("compile_commands.json");
    println!("cargo:rerun-if-changed={}", compile_commands.display());
    let c_feature_macros = fs::read_to_string(&compile_commands)
        .map_err(|e| e.to_string())
        .and_then(|text| c_feature_macros(&text))
        .unwrap_or_else(|e| panic!("{}: {e}", compile_commands.display()));
    let glibc = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");

    // The compiler arguments (include directories) of the ICU the build
    // uses, as Meson found it.  system_headers.h includes the ICU headers
    // only when pg_config.h defines USE_ICU.
    let icu_args = if use_icu {
        let deps_json = build_dir.join("meson-info/intro-dependencies.json");
        println!("cargo:rerun-if-changed={}", deps_json.display());
        let text = fs::read_to_string(&deps_json)
            .unwrap_or_else(|e| panic!("{}: {e}", deps_json.display()));
        icu_compile_args(&text).unwrap_or_else(|e| panic!("{}: {e}", deps_json.display()))
    } else {
        Vec::new()
    };

    // libpq/libpq-be.h includes the OpenSSL headers when pg_config.h defines
    // USE_OPENSSL, and libpq/pg-gssapi.h the GSSAPI ones under ENABLE_GSS;
    // the layout of struct Port depends on both.  These are the compiler
    // arguments of those dependencies (the `ssl` and `gssapi` variables of
    // the top-level meson.build), as Meson found them.  Meson may instead
    // have found the library on the default include path without a
    // dependency object; then there is nothing to pass.
    let mut lib_args: Vec<String> = Vec::new();
    //
    // The same for libxml2 (the `libxml` variable), whose headers
    // system_headers.h includes under USE_LIBXML.  On macOS the libxml2 of
    // the SDK has no compiler arguments: its headers are found through
    // -isysroot.  And for lz4 (the `lz4` variable), whose <lz4.h>
    // system_headers.h includes under USE_LZ4, and zstd (the `zstd`
    // variable, added by e46), whose <zstd.h> it includes under USE_ZSTD.
    for (symbol, var) in [
        ("USE_OPENSSL", "ssl"),
        ("ENABLE_GSS", "gssapi"),
        ("USE_LIBXML", "libxml"),
        ("USE_LZ4", "lz4"),
        ("USE_ZSTD", "zstd"),
        // added by e50: zlib (the `zlib` variable), whose <zlib.h>
        // system_headers.h includes under HAVE_LIBZ
        ("HAVE_LIBZ", "zlib"),
        ("USE_PAM", "pam"),
        ("USE_LDAP", "ldap"),
        // added by x1: liburing (the `liburing` variable), whose
        // <liburing.h> system_headers.h and manual_cfgs.h include under
        // IOMETHOD_IO_URING_ENABLED
        ("USE_LIBURING", "liburing"),
        // added by pt2: libnuma (the `libnuma` variable), whose <numa.h> and
        // <numaif.h> system_headers.h includes under USE_LIBNUMA
        ("USE_LIBNUMA", "libnuma"),
    ] {
        if !pg_config_defines(&pg_config, symbol) {
            continue;
        }
        let deps_json = build_dir.join("meson-info/intro-dependencies.json");
        println!("cargo:rerun-if-changed={}", deps_json.display());
        let text = fs::read_to_string(&deps_json)
            .unwrap_or_else(|e| panic!("{}: {e}", deps_json.display()));
        let args = dep_compile_args(&text, &[var])
            .unwrap_or_else(|e| panic!("{}: {e}", deps_json.display()))
            .unwrap_or_default();
        for a in args {
            if !lib_args.contains(&a) {
                lib_args.push(a);
            }
        }
    }

    // One typedef per ICU function, named after the function and the name
    // ICU's headers rename it to.  system_headers.h includes this file after
    // the ICU headers, under USE_ICU.
    let mut link_names_h = String::from(
        "/*\n * icu_link_names.h\n *\t  Generated by src/pg_sys/build.rs from ICU_FUNCTIONS.\n */\n",
    );
    for f in ICU_FUNCTIONS {
        link_names_h.push_str(&format!("PG_ICU_LINK_NAME({f})\n"));
    }
    fs::write(out_dir.join("icu_link_names.h"), link_names_h).unwrap();

    let mut cmd = Command::new(&bindgen);
    cmd.arg(&wrapper)
        .arg("-o")
        .arg(&bindings)
        .arg("--depfile")
        .arg(&depfile)
        .args(["--rust-target", "1.100", "--rust-edition", "2024"])
        .arg("--use-core")
        .arg("--generate-cstr")
        // C enumerators are referred to by their bare names (T_Query, not
        // NodeTag_T_Query).
        .arg("--no-prepend-enum-name")
        // An unsuffixed C integer literal is an int.
        .args(["--default-macro-constant-type", "signed"])
        .arg("--merge-extern-blocks")
        .arg("--no-derive-debug")
        // Maps _Noreturn / pg_noreturn to "-> !".
        .arg("--enable-function-attribute-detection")
        // Lets clang evaluate macros bindgen cannot parse itself, such as the
        // ERRCODE_* constants built with MAKE_SQLSTATE().
        .arg("--clang-macro-fallback")
        .arg("--clang-macro-fallback-build-dir")
        .arg(&out_dir)
        // Only Postgres's own headers; system declarations come from libc.rs.
        .args(["--allowlist-file", ".*/src/include/.*"])
        // Prototypes copied from headers that wrapper.h leaves out.
        .args(["--allowlist-file", ".*/src/pg_sys/extra_decls\\.h"])
        // The C half of PG_TRY (pg_rust_try.c; see include/utils/elog.rs).
        .args(["--allowlist-file", ".*/src/pg_sys/pg_rust_try\\.h"]);
    for item in SYSTEM_ALLOWLIST {
        cmd.args(["--allowlist-item", item]);
    }
    // An ICU function under its name, followed by whatever suffix the
    // renaming appends.
    for f in ICU_FUNCTIONS {
        cmd.args(["--allowlist-function", &format!("{f}(_\\w+)?")]);
    }
    for item in ICU_ALLOWLIST {
        cmd.args(["--allowlist-item", item]);
    }
    cmd.args(["--allowlist-type", &format!("{ICU_LINK_NAME_PREFIX}.*")]);
    for item in LIBXML_ALLOWLIST {
        cmd.args(["--allowlist-item", item]);
    }
    cmd.args(["--allowlist-type", &format!("{LIBXML_CFG_PREFIX}.*")]);
    for item in OPENSSL_ALLOWLIST {
        cmd.args(["--allowlist-item", item]);
    }
    cmd.args(["--allowlist-type", &format!("{MANUAL_CFG_PREFIX}.*")]);
    for item in BLOCKLIST {
        cmd.args(["--blocklist-item", item]);
    }
    if glibc {
        for item in GLIBC_ALLOWLIST {
            cmd.args(["--allowlist-item", item]);
        }
    }
    // glibc under _GNU_SOURCE.  The parameter of getrlimit(), getrusage()
    // and setitimer() is then an enum whose enumerators each have a macro
    // of the same name (`#define RLIMIT_STACK RLIMIT_STACK`); the macros
    // stay at the top level, an int as in C, and the enumerators go into a
    // module, so that the name is not emitted twice.  The address parameter
    // of bind(), connect(), accept() and getsockname() is a transparent
    // union, passed as its first member, which libc.rs gives instead.
    // Neither exists on macOS.
    cmd.args([
        "--constified-enum-module",
        "__rlimit_resource|__rusage_who|__itimer_which",
    ])
    .args(["--blocklist-type", "__SOCKADDR_ARG|__CONST_SOCKADDR_ARG"]);
    cmd.arg("--")
        .args(&c_feature_macros)
        .arg(format!("-I{}", src_include.display()))
        .arg(format!("-I{}", build_include.display()))
        .arg(format!("-I{}", out_dir.display()))
        .args(&icu_args)
        .args(&lib_args);
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && let Some(sdk) = macos_sdk_path()
    {
        cmd.arg("-isysroot").arg(sdk);
    }

    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", Path::new(&bindgen).display()));
    assert!(status.success(), "bindgen failed: {status}");

    // glibc's redirected functions (see redirect_duplicates()).
    let text =
        fs::read_to_string(&bindings).unwrap_or_else(|e| panic!("{}: {e}", bindings.display()));
    let redirected =
        redirect_duplicates(&text).unwrap_or_else(|e| panic!("{}: {e}", bindings.display()));
    if redirected != text {
        fs::write(&bindings, redirected).unwrap();
    }

    // Rebuild when any header bindgen actually read changes.  Cargo copies
    // these paths into the dependency file Meson hands to ninja, so editing
    // a C header rebuilds the Rust side too.
    let deps =
        fs::read_to_string(&depfile).unwrap_or_else(|e| panic!("{}: {e}", depfile.display()));
    for path in depfile_prerequisites(&deps) {
        if !written_here(&path, &out_dir) {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    // src/backend/parser/gramparse.h, the raw parser's private header
    // (base_yy_extra_type, base_yylex, parser_init, base_yyparse), is bound
    // in a translation unit of its own, as parser.c includes it: it includes
    // gram.h, which bison generates from gram.y in the build directory, and
    // whose token names (PATH, TIME, NOT...) collide with declarations of
    // other headers in wrapper.h.  Only the items of gramparse.h are
    // emitted, with the YYSTYPE union of gram.h and its enum yytokentype,
    // the token codes; the types they refer to in src/include (List,
    // core_YYSTYPE...) are the main bindings', which lib.rs brings into
    // scope.  The enum becomes
    // the module `yytokentype`, so that several hundred token names stay out
    // of the crate root.  The numbers are bison's; none is written by hand.
    let gram_wrapper = manifest_dir.join("gram_wrapper.h");
    let gram_bindings = out_dir.join("gram_bindings.rs");
    let gram_depfile = out_dir.join("gram_bindings.d");
    println!("cargo:rerun-if-changed={}", gram_wrapper.display());
    let mut cmd = Command::new(&bindgen);
    cmd.arg(&gram_wrapper)
        .arg("-o")
        .arg(&gram_bindings)
        .arg("--depfile")
        .arg(&gram_depfile)
        .args(["--rust-target", "1.100", "--rust-edition", "2024"])
        .arg("--use-core")
        .arg("--no-prepend-enum-name")
        .args(["--default-macro-constant-type", "signed"])
        .arg("--merge-extern-blocks")
        .arg("--no-derive-debug")
        .arg("--enable-function-attribute-detection")
        .args(["--allowlist-file", ".*/src/backend/parser/gramparse\\.h"])
        // What they refer to in src/include is the main bindings'; what
        // they refer to in gram.h (YYSTYPE, and the structs gram.y defines
        // and gram.h only names) is emitted here.
        .args(["--blocklist-file", ".*/src/include/.*"])
        // Bison 3 also declares base_yyparse() in gram.h, before
        // gramparse.h's own declaration; bindgen would then place it in
        // gram.h, which is not allowlisted.
        .args(["--allowlist-function", "base_yyparse"])
        .args(["--allowlist-type", "YYSTYPE"])
        .args(["--allowlist-type", "yytokentype"])
        .args(["--constified-enum-module", "yytokentype"])
        .arg("--")
        .args(&c_feature_macros)
        .arg(format!("-I{}", src_include.display()))
        .arg(format!("-I{}", build_include.display()))
        .arg(format!(
            "-I{}",
            source_dir.join("src/backend/parser").display()
        ))
        .arg(format!(
            "-I{}",
            build_dir.join("src/backend/parser").display()
        ))
        .args(&icu_args)
        .args(&lib_args);
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && let Some(sdk) = macos_sdk_path()
    {
        cmd.arg("-isysroot").arg(sdk);
    }
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", Path::new(&bindgen).display()));
    assert!(
        status.success(),
        "bindgen failed on gram_wrapper.h: {status}"
    );
    let deps = fs::read_to_string(&gram_depfile)
        .unwrap_or_else(|e| panic!("{}: {e}", gram_depfile.display()));
    for path in depfile_prerequisites(&deps) {
        if !written_here(&path, &out_dir) {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    // added by e75
    // src/timezone's private headers, pgtz.h (with the tzfile.h it
    // includes) and private.h, are bound in a translation unit of their own,
    // as pgtz.c and strftime.c include them: pgtz.h defines `struct state`,
    // and so does regex/regguts.h, which wrapper.h includes.  Only the items
    // of the three headers are emitted (struct state, pg_tz, ttinfo, lsinfo,
    // tzhead, pg_open_tzfile(), tzload(), tzparse(), and the constants);
    // what they refer to in src/include (pg_time_t...) is the main
    // bindings', which lib.rs brings into scope in the module pg_sys::pgtz.
    // The constants of private.h whose definition has a cast or a suffix
    // are left out (RULES.md, section 4); none is used yet.
    let tz_wrapper = manifest_dir.join("tz_wrapper.h");
    let tz_bindings = out_dir.join("tz_bindings.rs");
    let tz_depfile = out_dir.join("tz_bindings.d");
    println!("cargo:rerun-if-changed={}", tz_wrapper.display());
    let mut cmd = Command::new(&bindgen);
    cmd.arg(&tz_wrapper)
        .arg("-o")
        .arg(&tz_bindings)
        .arg("--depfile")
        .arg(&tz_depfile)
        .args(["--rust-target", "1.100", "--rust-edition", "2024"])
        .arg("--use-core")
        .arg("--generate-cstr")
        .arg("--no-prepend-enum-name")
        .args(["--default-macro-constant-type", "signed"])
        .arg("--merge-extern-blocks")
        .arg("--no-derive-debug")
        .arg("--enable-function-attribute-detection")
        .args(["--allowlist-file", ".*/src/timezone/pgtz\\.h"])
        .args(["--allowlist-file", ".*/src/timezone/tzfile\\.h"])
        .args(["--allowlist-file", ".*/src/timezone/private\\.h"])
        // added by lt: localtime.c's detzcode64() computes in uint_fast64_t,
        // a type of <stdint.h> that no header of the three uses
        .args(["--allowlist-type", "uint_fast64_t"])
        .args(["--blocklist-file", ".*/src/include/.*"])
        .args(["--blocklist-item", "SECSPERDAY"])
        .args(["--blocklist-item", "AVGSECSPERYEAR"])
        .args(["--blocklist-item", "SECSPERREPEAT"])
        .args(["--blocklist-item", "TIME_T_MIN"])
        .args(["--blocklist-item", "TIME_T_MAX"])
        .arg("--")
        .args(&c_feature_macros)
        .arg(format!("-I{}", src_include.display()))
        .arg(format!("-I{}", build_include.display()))
        .arg(format!("-I{}", source_dir.join("src/timezone").display()));
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && let Some(sdk) = macos_sdk_path()
    {
        cmd.arg("-isysroot").arg(sdk);
    }
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", Path::new(&bindgen).display()));
    assert!(status.success(), "bindgen failed on tz_wrapper.h: {status}");
    let deps =
        fs::read_to_string(&tz_depfile).unwrap_or_else(|e| panic!("{}: {e}", tz_depfile.display()));
    for path in depfile_prerequisites(&deps) {
        if !written_here(&path, &out_dir) {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    // added by w1
    // Headers that only loadable modules include, each bound in a
    // translation unit of its own into a module of pg_sys that is not
    // glob-imported at the crate root, since what they declare is defined
    // in the module or in a library the module links, never in the server:
    // libpq's client headers (libpq_fe_wrapper.h, module pg_sys::libpq_fe,
    // for libpqwalreceiver) and the Snowball stemmers' (snowball_wrapper.h,
    // module pg_sys::snowball, for dict_snowball).  Only the items of the
    // headers named are emitted (--no-recursive-allowlist); the types they
    // refer to elsewhere (Oid, FILE, MemoryContext...) are the main
    // bindings', which lib.rs brings into scope, so that each is one Rust
    // type.  libpq's client lo_read() and lo_write() are left out: the
    // server's own functions of those names (libpq/be-fsstubs.h) are in
    // the main bindings, and in C the two never meet in one translation
    // unit; no module calls libpq's.
    for (wrapper, output, allowlist, blocklist, include_dirs) in [
        (
            "libpq_fe_wrapper.h",
            "libpq_fe_bindings",
            &[
                ".*/src/interfaces/libpq/libpq-fe\\.h",
                ".*/src/interfaces/libpq/pqexpbuffer\\.h",
                ".*/src/include/libpq/libpq-be-fe\\.h",
            ][..],
            &["lo_read", "lo_write"][..],
            &["src/interfaces/libpq"][..],
        ),
        (
            "snowball_wrapper.h",
            "snowball_bindings",
            &[
                ".*/src/include/snowball/libstemmer/api\\.h",
                ".*/src/include/snowball/libstemmer/stem_[A-Za-z0-9_]*\\.h",
            ][..],
            &[][..],
            &[][..],
        ),
    ] {
        let wrapper = manifest_dir.join(wrapper);
        let module_bindings = out_dir.join(format!("{output}.rs"));
        let module_depfile = out_dir.join(format!("{output}.d"));
        println!("cargo:rerun-if-changed={}", wrapper.display());
        let mut cmd = Command::new(&bindgen);
        cmd.arg(&wrapper)
            .arg("-o")
            .arg(&module_bindings)
            .arg("--depfile")
            .arg(&module_depfile)
            .args(["--rust-target", "1.100", "--rust-edition", "2024"])
            .arg("--use-core")
            .arg("--generate-cstr")
            .arg("--no-prepend-enum-name")
            .args(["--default-macro-constant-type", "signed"])
            .arg("--merge-extern-blocks")
            .arg("--no-derive-debug")
            .arg("--enable-function-attribute-detection")
            .arg("--no-recursive-allowlist");
        for file in allowlist {
            cmd.args(["--allowlist-file", file]);
        }
        for item in blocklist {
            cmd.args(["--blocklist-item", item]);
        }
        cmd.arg("--")
            .args(&c_feature_macros)
            .arg(format!("-I{}", src_include.display()))
            .arg(format!("-I{}", build_include.display()));
        for dir in include_dirs {
            cmd.arg(format!("-I{}", source_dir.join(dir).display()));
        }
        if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
            && let Some(sdk) = macos_sdk_path()
        {
            cmd.arg("-isysroot").arg(sdk);
        }
        let status = cmd
            .status()
            .unwrap_or_else(|e| panic!("could not run {}: {e}", Path::new(&bindgen).display()));
        assert!(
            status.success(),
            "bindgen failed on {}: {status}",
            wrapper.display()
        );
        let deps = fs::read_to_string(&module_depfile)
            .unwrap_or_else(|e| panic!("{}: {e}", module_depfile.display()));
        for path in depfile_prerequisites(&deps) {
            if !written_here(&path, &out_dir) {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }

    // The unsuffixed names of the ICU functions, from the typedefs of
    // icu_link_names.h.
    let text =
        fs::read_to_string(&bindings).unwrap_or_else(|e| panic!("{}: {e}", bindings.display()));
    let icu_names = icu_reexports(&text, if use_icu { ICU_FUNCTIONS } else { &[] })
        .unwrap_or_else(|e| panic!("{}: {e}", bindings.display()));
    fs::write(out_dir.join("icu_names.rs"), icu_names).unwrap();

    // The libxml2 configuration symbols the headers define, from the
    // typedefs system_headers.h declares for them.
    for name in LIBXML_CFGS {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if text.contains(&format!("pub type {LIBXML_CFG_PREFIX}{name} ")) {
            println!("cargo:rustc-cfg={name}");
        }
    }

    // The symbols of pg_config_manual.h that are defined, from the typedefs
    // manual_cfgs.h declares for them.
    let mut manual_defined: Vec<&str> = Vec::new();
    for name in MANUAL_CFGS {
        if text.contains(&format!("pub type {MANUAL_CFG_PREFIX}{name} ")) {
            manual_defined.push(name);
        }
    }

    // storage/lwlocknames.h is generated at build time and consists of
    // macros of the form
    //     #define NameLock (&MainLWLockArray[N].lock)
    // which bindgen cannot translate.  Generate the twins from the header
    // itself, so no lock number is ever copied by hand.
    let lwlocknames_h = build_include.join("storage/lwlocknames.h");
    println!("cargo:rerun-if-changed={}", lwlocknames_h.display());
    let text = fs::read_to_string(&lwlocknames_h)
        .unwrap_or_else(|e| panic!("{}: {e}", lwlocknames_h.display()));
    let mut twins = String::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("#define ") else {
            continue;
        };
        let mut words = rest.split_whitespace();
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        let Some(index) = value
            .strip_prefix("(&MainLWLockArray[")
            .and_then(|v| v.strip_suffix("].lock)"))
            .and_then(|v| v.parse::<usize>().ok())
        else {
            continue;
        };
        twins.push_str(&format!(
            "/// `#define {name} (&MainLWLockArray[{index}].lock)`\n\
             #[inline(always)]\n\
             pub unsafe fn {name}() -> *mut LWLock {{\n\
             \x20   &raw mut (*MainLWLockArray.add({index})).lock\n\
             }}\n\n"
        ));
    }
    assert!(
        !twins.is_empty(),
        "{}: no lock definitions found; has the header's format changed?",
        lwlocknames_h.display()
    );
    fs::write(out_dir.join("lwlocknames.rs"), twins).unwrap();

    // catalog/system_fk_info.h is generated at build time by genbki.pl.  It
    // defines a static const array, sys_fk_relationships[], which bindgen
    // does not emit.  Generate the Rust table from the header itself, so
    // that its contents and order are the C's.
    let system_fk_info_h = build_include.join("catalog/system_fk_info.h");
    println!("cargo:rerun-if-changed={}", system_fk_info_h.display());
    let text = fs::read_to_string(&system_fk_info_h)
        .unwrap_or_else(|e| panic!("{}: {e}", system_fk_info_h.display()));
    let table = sys_fk_relationships(&text)
        .unwrap_or_else(|e| panic!("{}: {e}", system_fk_info_h.display()));
    fs::write(out_dir.join("system_fk_info.rs"), table).unwrap();

    // catalog/syscache_info.h is generated at build time by genbki.pl too.
    // It holds the initializer of syscache.c's static array cacheinfo[],
    // written with syscache.c's own struct cachedesc and KEY() macro, so
    // bindgen cannot bind it.  Generate from it a macro, syscache_info!(),
    // that syscache.rs expands where syscache.c has the #include; every
    // name in it is the header's, resolved against the bindings.
    let syscache_info_h = build_include.join("catalog/syscache_info.h");
    println!("cargo:rerun-if-changed={}", syscache_info_h.display());
    let text = fs::read_to_string(&syscache_info_h)
        .unwrap_or_else(|e| panic!("{}: {e}", syscache_info_h.display()));
    let table =
        syscache_info(&text).unwrap_or_else(|e| panic!("{}: {e}", syscache_info_h.display()));
    fs::write(out_dir.join("syscache_info.rs"), table).unwrap();

    // catalog/schemapg.h is generated at build time by genbki.pl.  It holds
    // the Schema_pg_xxx macros, initializers of FormData_pg_attribute arrays
    // that relcache.c uses for its hardcoded tuple descriptors; bindgen does
    // not bind macros that expand to initializers.  Generate from it one
    // const array per macro, so that no attribute is copied by hand.
    let schemapg_h = build_include.join("catalog/schemapg.h");
    println!("cargo:rerun-if-changed={}", schemapg_h.display());
    let text =
        fs::read_to_string(&schemapg_h).unwrap_or_else(|e| panic!("{}: {e}", schemapg_h.display()));
    let table = schemapg(&text).unwrap_or_else(|e| panic!("{}: {e}", schemapg_h.display()));
    fs::write(out_dir.join("schemapg.rs"), table).unwrap();

    // utils/wait_event_funcs_data.c is generated at build time by
    // src/backend/utils/activity/generate-wait_event_types.pl, and is
    // #included by wait_event_funcs.c inside the initializer of a static
    // array, which bindgen never sees.  Generate the Rust table from the
    // file itself, so that its contents and order are the C's.
    let wait_event_funcs_data_c = build_include.join("utils/wait_event_funcs_data.c");
    println!(
        "cargo:rerun-if-changed={}",
        wait_event_funcs_data_c.display()
    );
    let text = fs::read_to_string(&wait_event_funcs_data_c)
        .unwrap_or_else(|e| panic!("{}: {e}", wait_event_funcs_data_c.display()));
    let table = wait_event_funcs_data(&text)
        .unwrap_or_else(|e| panic!("{}: {e}", wait_event_funcs_data_c.display()));
    fs::write(out_dir.join("wait_event_funcs_data.rs"), table).unwrap();

    // utils/pgstat_wait_event.c is generated at build time by
    // src/backend/utils/activity/generate-wait_event_types.pl, and
    // wait_event.c #includes it: one static function per wait event class,
    // a switch from the class's enum constants to the events' names.
    // Generate the Rust functions from the file itself, so that their cases,
    // names and order are the C's.
    let pgstat_wait_event_c = build_include.join("utils/pgstat_wait_event.c");
    println!("cargo:rerun-if-changed={}", pgstat_wait_event_c.display());
    let text = fs::read_to_string(&pgstat_wait_event_c)
        .unwrap_or_else(|e| panic!("{}: {e}", pgstat_wait_event_c.display()));
    let funcs = pgstat_wait_event_functions(&text)
        .unwrap_or_else(|e| panic!("{}: {e}", pgstat_wait_event_c.display()));
    fs::write(out_dir.join("pgstat_wait_event.rs"), funcs).unwrap();

    // added by g1
    // A file the Meson build generates for a ported file to include (Rust
    // that a generator script writes beside its C output, as
    // gen_guc_tables.pl writes guc_tables.inc.rs for guc_tables.rs), named
    // by its path in the build directory found above.  The macro carries
    // the build directory as a literal, so the including crate needs
    // neither PG_BUILD_DIR nor a build script of its own, and finds the
    // same directory the bindings were generated from.  rustc lists the
    // included file in the including crate's dep-info, so Cargo rebuilds
    // that crate when the file changes, and cargo-build.sh hands the file
    // on to ninja in its dependency file.
    let build_dir_str = build_dir
        .to_str()
        .unwrap_or_else(|| panic!("PG_BUILD_DIR {}: not UTF-8", build_dir.display()));
    fs::write(
        out_dir.join("build_dir.rs"),
        format!(
            "/// `include!` of a file generated in the Meson build directory,\n\
             /// by its path relative to the top of that directory.\n\
             #[macro_export]\n\
             macro_rules! include_from_build_dir {{\n\
             \x20   ($path:literal) => {{\n\
             \x20       include!(concat!({:?}, \"/\", $path));\n\
             \x20   }};\n\
             }}\n",
            build_dir_str
        ),
    )
    .unwrap();

    // Whether the C side was built with assertions.  The Rust Assert! macro
    // must agree with it, independently of the Cargo profile.
    let cassert = pg_config
        .lines()
        .any(|l| l.trim_start().starts_with("#define USE_ASSERT_CHECKING"));
    fs::write(
        out_dir.join("config.rs"),
        format!(
            "/// True when the C side defines USE_ASSERT_CHECKING.\n\
             pub const ASSERT_CHECKING: bool = {cassert};\n"
        ),
    )
    .unwrap();

    let mut defined: Vec<&str> = Vec::new();
    for name in CONFIG_CFGS {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if pg_config_defines(&pg_config, name) {
            println!("cargo:rustc-cfg={name}");
            defined.push(name);
        }
    }
    for name in MANUAL_CFGS {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if manual_defined.contains(name) {
            println!("cargo:rustc-cfg={name}");
            defined.push(name);
        }
    }
    let all_cfgs: Vec<&str> = CONFIG_CFGS.iter().chain(MANUAL_CFGS).copied().collect();

    // The same cfgs for the crates that depend on pg_sys directly: their
    // build scripts (config_cfgs.rs) read these as DEP_PG_SYS_CONFIG_CFGS
    // and DEP_PG_SYS_CONFIG_CFGS_DEFINED.  This is what the `links` key in
    // pg_sys's Cargo.toml is for.
    println!("cargo:config_cfgs={}", all_cfgs.join(","));
    println!("cargo:config_cfgs_defined={}", defined.join(","));

    // added by p1
    // For the build script of a loadable module's crate that binds a header
    // of its own (src/pl/plpgsql/src: plpgsql.h and the bison-generated
    // pl_gram.h, which belong to the module, not to the server): the
    // source and build directories found above, and the arguments after
    // "--" of the bindgen runs here (include directories, the compiler
    // arguments of the libraries the headers include, the SDK), so that
    // clang reads src/include exactly as it does for the main bindings.
    // They reach the module's build script as DEP_PG_SYS_SOURCE_DIR,
    // DEP_PG_SYS_BUILD_DIR and DEP_PG_SYS_CLANG_ARGS, whose elements are
    // separated by the ASCII unit separator (0x1f).
    // The C library's feature-test macros first, as every bindgen run of
    // this script has them (c_feature_macros()).
    let mut clang_args: Vec<String> = c_feature_macros.clone();
    clang_args.push(format!("-I{}", src_include.display()));
    clang_args.push(format!("-I{}", build_include.display()));
    clang_args.extend(icu_args.iter().cloned());
    clang_args.extend(lib_args.iter().cloned());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && let Some(sdk) = macos_sdk_path()
    {
        clang_args.push("-isysroot".to_owned());
        clang_args.push(sdk);
    }
    println!("cargo:source_dir={}", source_dir.display());
    println!("cargo:build_dir={}", build_dir.display());
    println!("cargo:clang_args={}", clang_args.join("\x1f"));
}

/// The compiler arguments of Meson's ICU dependencies (the `icu` and
/// `icu_i18n` variables of the top-level meson.build), from the build's
/// meson-info/intro-dependencies.json.  Those are what the C files that
/// include ICU headers are compiled with.
fn icu_compile_args(json: &str) -> Result<Vec<String>, String> {
    dep_compile_args(json, &["icu", "icu_i18n"])?
        .ok_or_else(|| "pg_config.h defines USE_ICU, but there is no ICU dependency".into())
}

/// The compiler arguments of the Meson dependencies bound to any of the
/// variables `vars` of the top-level meson.build, from the build's
/// meson-info/intro-dependencies.json, each argument once; `None` if there
/// is no such dependency.
fn dep_compile_args(json: &str, vars: &[&str]) -> Result<Option<Vec<String>>, String> {
    let Json::Array(deps) = parse_json(json)? else {
        return Err("not a JSON array".into());
    };
    let mut args: Vec<String> = Vec::new();
    let mut found = false;
    for dep in &deps {
        let matches = dep
            .get("meson_variables")
            .and_then(Json::as_array)
            .is_some_and(|dvars| {
                dvars
                    .iter()
                    .any(|v| v.as_str().is_some_and(|v| vars.contains(&v)))
            });
        if !matches {
            continue;
        }
        found = true;
        let compile_args = dep
            .get("compile_args")
            .and_then(Json::as_array)
            .ok_or_else(|| format!("the {} dependency has no compile_args", vars.join("/")))?;
        for a in compile_args {
            let a = a.as_str().ok_or("compile_args holds a non-string")?;
            if !args.iter().any(|b| b == a) {
                args.push(a.to_owned());
            }
        }
        // Without pkg-config, meson.build declares the dependency from a
        // library it found plus postgres_inc, so that the headers are
        // reached through -Dextra_include_dirs: compile_args is then empty
        // and the directories are listed here.
        if let Some(dirs) = dep.get("include_directories").and_then(Json::as_array) {
            for d in dirs {
                let d = d.as_str().ok_or("include_directories holds a non-string")?;
                let a = format!("-I{d}");
                if !args.contains(&a) {
                    args.push(a);
                }
            }
        }
    }
    Ok(found.then_some(args))
}

/// `pub use` lines that give each ICU function its unsuffixed name.
///
/// icu_link_names.h declares, for each function `f`, a typedef named
/// `pg_icu_link_name__f__g`, where `g` is what the ICU headers' macros turn
/// `f` into; bindgen has emitted those typedefs and the function `g`.
fn icu_reexports(bindings: &str, functions: &[&str]) -> Result<String, String> {
    let mut out = String::from(
        "// The ICU functions under the names the C source spells; generated by\n\
         // build.rs from the renaming in the ICU headers (see ICU_FUNCTIONS).\n",
    );
    for f in functions {
        // The text is searched as a whole and not line by line: without
        // rustfmt in the toolchain, bindgen writes its output unformatted,
        // on one line with a space between every two tokens.
        let ident = |c: char| c == '_' || c.is_ascii_alphanumeric();
        let start = format!("pub type {ICU_LINK_NAME_PREFIX}{f}__");
        let mut found = bindings.match_indices(&start).map(|(at, _)| {
            let rest = &bindings[at + start.len()..];
            &rest[..rest.find(|c: char| !ident(c)).unwrap_or(rest.len())]
        });
        let Some(link_name) = found.next() else {
            return Err(format!("no typedef {ICU_LINK_NAME_PREFIX}{f}__*"));
        };
        if found.next().is_some() {
            return Err(format!(
                "more than one typedef {ICU_LINK_NAME_PREFIX}{f}__*"
            ));
        }
        if link_name.is_empty() {
            return Err(format!("empty link name for {f}"));
        }
        let declaration = format!("pub fn {link_name}");
        if !bindings.match_indices(&declaration).any(|(at, _)| {
            bindings[at + declaration.len()..]
                .trim_start()
                .starts_with('(')
        }) {
            return Err(format!("bindgen emitted no function {link_name} (for {f})"));
        }
        if link_name != *f {
            out.push_str(&format!("pub use self::bindings::{link_name} as {f};\n"));
        }
    }
    Ok(out)
}

/// A JSON value, as much of it as icu_compile_args() needs.
enum Json {
    Null,
    Bool,
    Number,
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }
}

/// A small JSON parser (RFC 8259), for the files Meson writes.  Build
/// scripts in this repository take no crates from outside it.
fn parse_json(text: &str) -> Result<Json, String> {
    let mut p = JsonParser {
        s: text.as_bytes(),
        i: 0,
    };
    let v = p.value()?;
    p.ws();
    if p.i != p.s.len() {
        return Err(format!("trailing characters at offset {}", p.i));
    }
    Ok(v)
}

struct JsonParser<'a> {
    s: &'a [u8],
    i: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self
            .s
            .get(self.i)
            .is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.i += 1;
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("JSON: {what} at offset {}", self.i))
    }

    fn eat(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            Ok(())
        } else {
            self.err(&format!("expected '{}'", c as char))
        }
    }

    fn literal(&mut self, word: &str, v: Json) -> Result<Json, String> {
        if self.s[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            self.err("unexpected word")
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                let mut members = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(Json::Object(members));
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    self.eat(b':')?;
                    members.push((key, self.value()?));
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(Json::Object(members));
                        }
                        _ => return self.err("expected ',' or '}'"),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                let mut elems = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(Json::Array(elems));
                }
                loop {
                    elems.push(self.value()?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Json::Array(elems));
                        }
                        _ => return self.err("expected ',' or ']'"),
                    }
                }
            }
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool),
            Some(b'f') => self.literal("false", Json::Bool),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => {
                while self
                    .s
                    .get(self.i)
                    .is_some_and(|c| matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'))
                {
                    self.i += 1;
                }
                Ok(Json::Number)
            }
            _ => self.err("expected a value"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.s.get(self.i) != Some(&b'"') {
            return self.err("expected a string");
        }
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else {
                return self.err("unterminated string");
            };
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else {
                        return self.err("unterminated string");
                    };
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut unit = self.hex4()?;
                            if (0xD800..0xDC00).contains(&unit)
                                && self.s[self.i..].starts_with(b"\\u")
                            {
                                self.i += 2;
                                let low = self.hex4()?;
                                unit = 0x10000
                                    + ((unit - 0xD800) << 10)
                                    + (low.wrapping_sub(0xDC00) & 0x3FF);
                            }
                            char::from_u32(unit).unwrap_or('\u{FFFD}')
                        }
                        _ => return self.err("bad escape"),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                _ => out.push(c),
            }
        }
        String::from_utf8(out).or_else(|_| self.err("string is not UTF-8"))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .s
            .get(self.i..self.i + 4)
            .ok_or("JSON: short \\u escape")?;
        let digits = std::str::from_utf8(digits).map_err(|e| e.to_string())?;
        let v = u32::from_str_radix(digits, 16).map_err(|e| format!("JSON: {e}"))?;
        self.i += 4;
        Ok(v)
    }
}

/// The Rust twin of `sys_fk_relationships[]` in catalog/system_fk_info.h,
/// whose initializer has one line per element:
///
/// ```text
/// { /* pg_proc */ 1255, /* pg_namespace */ 2615, "{pronamespace}", "{oid}", false, false},
/// ```
///
/// Any line of another form is an error, so that a change in the header's
/// format cannot silently drop or alter an element.
fn sys_fk_relationships(header: &str) -> Result<String, String> {
    const START: &str = "static const SysFKRelationship sys_fk_relationships[] = {";
    let mut lines = header.lines().skip_while(|l| l.trim() != START);
    if lines.next().is_none() {
        return Err(format!(
            "no line \"{START}\"; has the header's format changed?"
        ));
    }
    let mut elems: Vec<String> = Vec::new();
    for line in lines {
        let line = line.trim();
        if line == "};" {
            if elems.is_empty() {
                return Err("sys_fk_relationships[] is empty".into());
            }
            return Ok(format!(
                "/// `static const SysFKRelationship sys_fk_relationships[]`, generated\n\
                 /// from catalog/system_fk_info.h by build.rs.\n\
                 pub static sys_fk_relationships: [SysFKRelationship; {}] = [\n{}];\n",
                elems.len(),
                elems.concat()
            ));
        }
        let bad = || format!("unexpected line in sys_fk_relationships[]: {line}");
        let body = line
            .strip_prefix('{')
            .and_then(|l| l.strip_suffix("},"))
            .ok_or_else(bad)?;
        // Drop the /* catalog name */ comments.
        let mut plain = String::new();
        let mut rest = body;
        while let Some(i) = rest.find("/*") {
            plain.push_str(&rest[..i]);
            let j = rest[i..].find("*/").ok_or_else(bad)?;
            rest = &rest[i + j + 2..];
        }
        plain.push_str(rest);
        // Split at the commas outside the string literals: a column list
        // such as "{adrelid, adnum}" has commas of its own.
        let mut fields: Vec<&str> = Vec::new();
        let mut in_string = false;
        let mut field_start = 0;
        for (i, c) in plain.char_indices() {
            match c {
                '"' => in_string = !in_string,
                ',' if !in_string => {
                    fields.push(plain[field_start..i].trim());
                    field_start = i + 1;
                }
                _ => {}
            }
        }
        if in_string {
            return Err(bad());
        }
        fields.push(plain[field_start..].trim());
        let [fk_table, pk_table, fk_columns, pk_columns, is_array, is_opt] = fields[..] else {
            return Err(bad());
        };
        for oid in [fk_table, pk_table] {
            oid.parse::<u32>().map_err(|_| bad())?;
        }
        for s in [fk_columns, pk_columns] {
            let inner = s
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or_else(bad)?;
            if inner.contains(['"', '\\']) {
                return Err(bad());
            }
        }
        for b in [is_array, is_opt] {
            if b != "true" && b != "false" {
                return Err(bad());
            }
        }
        elems.push(format!(
            "    SysFKRelationship {{\n\
             \x20       fk_table: {fk_table},\n\
             \x20       pk_table: {pk_table},\n\
             \x20       fk_columns: c{fk_columns}.as_ptr(),\n\
             \x20       pk_columns: c{pk_columns}.as_ptr(),\n\
             \x20       is_array: {is_array},\n\
             \x20       is_opt: {is_opt},\n\
             \x20   }},\n"
        ));
    }
    Err("sys_fk_relationships[] has no closing \"};\"".into())
}

/// The Rust twin of the initializer of `cacheinfo[]` in
/// catalog/syscache_info.h, which has one designated element per cache:
///
/// ```text
///     [AMOPOPID] = {
///         AccessMethodOperatorRelationId,
///         AccessMethodOperatorIndexId,
///         KEY(Anum_pg_amop_amopopr, Anum_pg_amop_amoppurpose, Anum_pg_amop_amopfamily),
///         64
///     },
/// ```
///
/// The result is a macro, `syscache_info!()`, that defines `static cacheinfo`
/// of the caller's `struct cachedesc` (syscache.c defines the struct, as in
/// the C).  As in C, each element goes to the index its designator names,
/// elements not named are zero, and the array's length is one more than the
/// largest designator.  KEY(...) gives the number of its arguments and the
/// arguments, the rest of `key[4]` being zero.  Anything of another form is
/// an error, so that a change in the header's format cannot silently drop or
/// alter an element.
fn syscache_info(header: &str) -> Result<String, String> {
    const START: &str = "static const struct cachedesc cacheinfo[] = {";
    let mut lines = header.lines().skip_while(|l| l.trim() != START);
    if lines.next().is_none() {
        return Err(format!(
            "no line \"{START}\"; has the header's format changed?"
        ));
    }
    let is_ident = |s: &str| {
        !s.is_empty()
            && !s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
    };
    // The text of the initializer up to its closing "};", on one line.
    let mut body = String::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "};" {
            closed = true;
            break;
        }
        body.push_str(line.trim());
        body.push(' ');
    }
    if !closed {
        return Err("cacheinfo[] has no closing \"};\"".into());
    }
    let mut designators: Vec<String> = Vec::new();
    let mut elems = String::new();
    let mut rest = body.trim();
    while !rest.is_empty() {
        let bad = || format!("unexpected text in cacheinfo[]: {rest}");
        // [NAME] = { reloid, indoid, KEY(k1, ...), nbuckets },
        let r = rest.strip_prefix('[').ok_or_else(bad)?;
        let (name, r) = r.split_once(']').ok_or_else(bad)?;
        let name = name.trim();
        let r = r.trim_start().strip_prefix('=').ok_or_else(bad)?;
        let r = r.trim_start().strip_prefix('{').ok_or_else(bad)?;
        let (inner, r) = r.split_once('}').ok_or_else(bad)?;
        let r = r.trim_start().strip_prefix(',').ok_or_else(bad)?;
        // Split the element at the commas outside KEY(...).
        let mut fields: Vec<&str> = Vec::new();
        let mut depth = 0;
        let mut field_start = 0;
        for (i, c) in inner.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    fields.push(inner[field_start..i].trim());
                    field_start = i + 1;
                }
                _ => {}
            }
        }
        fields.push(inner[field_start..].trim());
        let [reloid, indoid, key, nbuckets] = fields[..] else {
            return Err(bad());
        };
        let keys: Vec<&str> = key
            .strip_prefix("KEY(")
            .and_then(|k| k.strip_suffix(')'))
            .ok_or_else(bad)?
            .split(',')
            .map(str::trim)
            .collect();
        if !is_ident(name)
            || !is_ident(reloid)
            || !is_ident(indoid)
            || keys.is_empty()
            || keys.len() > 4
            || !keys.iter().all(|k| is_ident(k))
            || nbuckets.parse::<u32>().is_err()
        {
            return Err(bad());
        }
        let mut key_init: Vec<String> = keys
            .iter()
            .map(|k| format!("$crate::{k} as ::core::ffi::c_int"))
            .collect();
        while key_init.len() < 4 {
            key_init.push("0".into());
        }
        elems.push_str(&format!(
            "            t[$crate::{name} as usize] = cachedesc {{\n\
             \x20               reloid: $crate::{reloid} as $crate::Oid,\n\
             \x20               indoid: $crate::{indoid} as $crate::Oid,\n\
             \x20               nkeys: {nkeys},\n\
             \x20               key: [{key}],\n\
             \x20               nbuckets: {nbuckets},\n\
             \x20           }};\n",
            nkeys = keys.len(),
            key = key_init.join(", "),
        ));
        designators.push(format!("$crate::{name}"));
        rest = r.trim_start();
    }
    if designators.is_empty() {
        return Err("cacheinfo[] is empty".into());
    }
    Ok(format!(
        "/// `static const struct cachedesc cacheinfo[] = {{ ... }};`, generated\n\
         /// from catalog/syscache_info.h by build.rs.  Expand it where the C\n\
         /// includes the header, after the definition of `struct cachedesc`.\n\
         #[macro_export]\n\
         macro_rules! syscache_info {{\n\
         \x20   () => {{\n\
         \x20       /* The array's designators, in the order the header gives them. */\n\
         \x20       const cacheinfo_designators: [$crate::SysCacheIdentifier; {n}] = [\n\
         \x20           {designators},\n\
         \x20       ];\n\
         \n\
         \x20       /* The length of the C's array: one more than the largest designator. */\n\
         \x20       const cacheinfo_length: usize = {{\n\
         \x20           let mut len: usize = 0;\n\
         \x20           let mut i = 0;\n\
         \x20           while i < cacheinfo_designators.len() {{\n\
         \x20               if cacheinfo_designators[i] as usize + 1 > len {{\n\
         \x20                   len = cacheinfo_designators[i] as usize + 1;\n\
         \x20               }}\n\
         \x20               i += 1;\n\
         \x20           }}\n\
         \x20           len\n\
         \x20       }};\n\
         \n\
         \x20       static cacheinfo: [cachedesc; cacheinfo_length] = {{\n\
         \x20           const ZERO: cachedesc = cachedesc {{\n\
         \x20               reloid: 0,\n\
         \x20               indoid: 0,\n\
         \x20               nkeys: 0,\n\
         \x20               key: [0; 4],\n\
         \x20               nbuckets: 0,\n\
         \x20           }};\n\
         \x20           let mut t = [ZERO; cacheinfo_length];\n\
         {elems}\
         \x20           t\n\
         \x20       }};\n\
         \x20   }};\n\
         }}\n",
        n = designators.len(),
        designators = designators.join(",\n            "),
    ))
}

/// The Rust twins of the `Schema_pg_xxx` macros of catalog/schemapg.h:
///
/// ```text
/// #define Schema_pg_proc \
/// { 1255, {"oid"}, 26, 4, 1, -1, 0, true, 'i', 'p', '\0', true, false, false, '\0', '\0', false, true, 0, 0 }, \
/// { 1255, {"proname"}, 19, NAMEDATALEN, 2, -1, 0, false, 'c', 'p', '\0', true, false, false, '\0', '\0', false, true, 0, 950 }, \
/// ...
/// ```
///
/// Each element initializes, in order, the twenty fields of
/// FormData_pg_attribute's fixed part, attrelid to attcollation; attname is
/// a brace-enclosed string literal.  Each macro becomes
/// `pub const Schema_pg_xxx: [FormData_pg_attribute; N]`.  A number is
/// written as it stands; an identifier (NAMEDATALEN) is the bindings'
/// constant converted to the field's type, as the C's initializer converts
/// it; a character literal is 'x' or '\0'.  Anything of another form is an
/// error, so that a change in the header's format cannot silently drop or
/// alter an attribute.
fn schemapg(header: &str) -> Result<String, String> {
    /* The fields of FormData_pg_attribute's fixed part, in order, and their
     * kinds: 'n' a number or constant of that type, 'b' bool, 'c' char,
     * 's' the name. */
    const FIELDS: [(&str, &str, char); 20] = [
        ("attrelid", "Oid", 'n'),
        ("attname", "", 's'),
        ("atttypid", "Oid", 'n'),
        ("attlen", "int16", 'n'),
        ("attnum", "int16", 'n'),
        ("atttypmod", "int32", 'n'),
        ("attndims", "int16", 'n'),
        ("attbyval", "", 'b'),
        ("attalign", "", 'c'),
        ("attstorage", "", 'c'),
        ("attcompression", "", 'c'),
        ("attnotnull", "", 'b'),
        ("atthasdef", "", 'b'),
        ("atthasmissing", "", 'b'),
        ("attidentity", "", 'c'),
        ("attgenerated", "", 'c'),
        ("attisdropped", "", 'b'),
        ("attislocal", "", 'b'),
        ("attinhcount", "int16", 'n'),
        ("attcollation", "Oid", 'n'),
    ];
    let is_ident = |s: &str| {
        !s.is_empty()
            && !s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
    };
    let mut out = String::new();
    /* The initializers are positional in the C: a reorder of two fields of
     * pg_attribute.h must fail the build, not map values to wrong fields. */
    out.push_str("const _: () = {\n    use core::mem::offset_of;\n");
    for w in FIELDS.windows(2) {
        out.push_str(&format!(
            "    assert!(offset_of!(FormData_pg_attribute, {}) < offset_of!(FormData_pg_attribute, {}));\n",
            w[0].0, w[1].0
        ));
    }
    out.push_str("};\n\n");
    let mut nmacros = 0;
    let mut lines = header.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix("#define Schema_pg_") else {
            continue;
        };
        let name = rest
            .strip_suffix(" \\")
            .ok_or_else(|| format!("unexpected line: {line}"))?;
        if !is_ident(name) {
            return Err(format!("unexpected line: {line}"));
        }
        let mut elems = String::new();
        let mut n = 0;
        loop {
            let line = lines
                .next()
                .ok_or_else(|| format!("Schema_pg_{name} has no last element"))?;
            let bad = || format!("unexpected line in Schema_pg_{name}: {line}");
            /* "{ ... }, \" for all but the last element, "{ ... }" for it */
            let (elem, last) = match line.strip_suffix(" }, \\") {
                Some(e) => (e, false),
                None => (line.strip_suffix(" }").ok_or_else(bad)?, true),
            };
            let elem = elem.strip_prefix("{ ").ok_or_else(bad)?;
            /* the name, {"xxx"}, is the second field */
            let (first, r) = elem.split_once(", {\"").ok_or_else(bad)?;
            let (attname, r) = r.split_once("\"}, ").ok_or_else(bad)?;
            if !attname
                .chars()
                .all(|c| c == '_' || c.is_ascii_alphanumeric())
            {
                return Err(bad());
            }
            let mut values: Vec<&str> = vec![first, attname];
            values.extend(r.split(", "));
            if values.len() != FIELDS.len() {
                return Err(bad());
            }
            elems.push_str("    FormData_pg_attribute {\n");
            for ((field, ty, kind), v) in FIELDS.iter().zip(values) {
                let init = match kind {
                    's' => format!("schemapg_name(c\"{v}\")"),
                    'b' if v == "true" || v == "false" => v.to_string(),
                    'c' if v == "'\\0'" => "0 as ::core::ffi::c_char".to_string(),
                    'c' if v.len() == 3
                        && v.starts_with('\'')
                        && v.ends_with('\'')
                        && v.as_bytes()[1].is_ascii_alphanumeric() =>
                    {
                        format!("b{v} as ::core::ffi::c_char")
                    }
                    'n' if v.parse::<i64>().is_ok() => format!("{v} as {ty}"),
                    'n' if is_ident(v) => format!("crate::{v} as {ty}"),
                    _ => return Err(bad()),
                };
                elems.push_str(&format!("        {field}: {init},\n"));
            }
            elems.push_str("    },\n");
            n += 1;
            if last {
                break;
            }
        }
        out.push_str(&format!(
            "/// `#define Schema_pg_{name}`, generated from catalog/schemapg.h by build.rs.\n\
             pub const Schema_pg_{name}: [FormData_pg_attribute; {n}] = [\n{elems}];\n\n"
        ));
        nmacros += 1;
    }
    if nmacros == 0 {
        return Err("no Schema_pg_xxx macros; has the header's format changed?".into());
    }
    Ok(out)
}

/// The Rust twin of the initializer elements in utils/wait_event_funcs_data.c:
/// after the file's header comment, one line per element,
///
/// ```text
///     {"Activity", "ArchiverMain", "Waiting in main loop of archiver process"},
/// ```
///
/// Each C string literal may use the escapes \' \" and \\ (the generator
/// writes the first two); any other escape, and any line of another form,
/// is an error, so that a change in the file's format cannot silently drop
/// or alter an element.
fn wait_event_funcs_data(file: &str) -> Result<String, String> {
    let end = file
        .find("*/")
        .ok_or("no header comment; has the file's format changed?")?;
    let mut elems: Vec<String> = Vec::new();
    for line in file[end + 2..].lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let bad = || format!("unexpected line in wait_event_funcs_data.c: {line}");
        let mut rest = line
            .strip_prefix('{')
            .and_then(|l| l.strip_suffix("},"))
            .ok_or_else(bad)?;
        let mut fields: Vec<String> = Vec::new();
        loop {
            rest = rest.strip_prefix('"').ok_or_else(bad)?;
            // The literal's value, re-escaped for a Rust c"..." literal.
            let mut value = String::new();
            let mut chars = rest.char_indices();
            let close = loop {
                match chars.next() {
                    None => return Err(bad()),
                    Some((i, '"')) => break i,
                    Some((_, '\\')) => match chars.next() {
                        Some((_, '\'')) => value.push('\''),
                        Some((_, '"')) => value.push_str("\\\""),
                        Some((_, '\\')) => value.push_str("\\\\"),
                        _ => return Err(bad()),
                    },
                    Some((_, c)) if c.is_ascii() && !c.is_ascii_control() => value.push(c),
                    Some(_) => return Err(bad()),
                }
            };
            fields.push(value);
            rest = &rest[close + 1..];
            if rest.is_empty() {
                break;
            }
            rest = rest.strip_prefix(", ").ok_or_else(bad)?;
        }
        let [type_, name, description] = &fields[..] else {
            return Err(bad());
        };
        elems.push(format!(
            "    [c\"{type_}\", c\"{name}\", c\"{description}\"],\n"
        ));
    }
    if elems.is_empty() {
        return Err("no elements".into());
    }
    Ok(format!(
        "/// The elements of utils/wait_event_funcs_data.c, generated from it by\n\
         /// build.rs: type, name and description of each wait event.\n\
         pub static wait_event_funcs_data: [[&CStr; 3]; {}] = [\n{}];\n",
        elems.len(),
        elems.concat()
    ))
}

/// The Rust twins of the static functions in utils/pgstat_wait_event.c,
/// each of which has exactly this form:
///
/// ```text
/// static const char *
/// pgstat_get_wait_activity(WaitEventActivity w)
/// {
///     const char *event_name = "unknown wait event";
///
///     switch (w)
///     {
///          case WAIT_EVENT_ARCHIVER_MAIN:
///              event_name = "ArchiverMain";
///              break;
///              /* no default case, so that compiler will warn */
///     }
///
///     return event_name;
/// }
/// ```
///
/// Any line of another form is an error, so that a change in the file's
/// format cannot silently drop or alter a case.
fn pgstat_wait_event_functions(file: &str) -> Result<String, String> {
    // Skip the header comment, up to and including its closing line.
    let mut lines = file.lines().map(str::trim).peekable();
    loop {
        match lines.next() {
            Some("*/") => break,
            Some(_) => {}
            None => return Err("no end of the header comment".into()),
        }
    }
    let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut out = String::new();
    let mut nfuncs = 0;
    loop {
        // blank lines between functions
        while lines.peek() == Some(&"") {
            lines.next();
        }
        let Some(first) = lines.next() else { break };
        let bad = |l: &str| format!("unexpected line: {l}");
        if first != "static const char *" {
            return Err(bad(first));
        }
        // pgstat_get_wait_activity(WaitEventActivity w)
        let decl = lines.next().ok_or("unexpected end of file")?;
        let (fname, rest) = decl.split_once('(').ok_or_else(|| bad(decl))?;
        let argtype = rest.strip_suffix(" w)").ok_or_else(|| bad(decl))?;
        if !fname.starts_with("pgstat_get_wait_") || !ident(fname) || !ident(argtype) {
            return Err(bad(decl));
        }
        let mut expect = |want: &str| -> Result<(), String> {
            match lines.next() {
                Some(l) if l == want => Ok(()),
                Some(l) => Err(bad(l)),
                None => Err("unexpected end of file".into()),
            }
        };
        expect("{")?;
        expect("const char *event_name = \"unknown wait event\";")?;
        expect("")?;
        expect("switch (w)")?;
        expect("{")?;
        let mut arms = String::new();
        loop {
            let l = lines.next().ok_or("unexpected end of file")?;
            if l == "/* no default case, so that compiler will warn */" {
                break;
            }
            let constant = l
                .strip_prefix("case ")
                .and_then(|c| c.strip_suffix(':'))
                .filter(|c| ident(c))
                .ok_or_else(|| bad(l))?;
            let l = lines.next().ok_or("unexpected end of file")?;
            let name = l
                .strip_prefix("event_name = \"")
                .and_then(|n| n.strip_suffix("\";"))
                .filter(|n| ident(n))
                .ok_or_else(|| bad(l))?;
            let l = lines.next().ok_or("unexpected end of file")?;
            if l != "break;" {
                return Err(bad(l));
            }
            arms.push_str(&format!(
                "        {constant} => {{\n            event_name = c\"{name}\".as_ptr();\n        }}\n"
            ));
        }
        let mut expect = |want: &str| -> Result<(), String> {
            match lines.next() {
                Some(l) if l == want => Ok(()),
                Some(l) => Err(bad(l)),
                None => Err("unexpected end of file".into()),
            }
        };
        expect("}")?;
        expect("")?;
        expect("return event_name;")?;
        expect("}")?;
        if arms.is_empty() {
            return Err(format!("{fname}() has no cases"));
        }
        out.push_str(&format!(
            "/// `static const char *{fname}({argtype} w)`, generated from\n\
             /// utils/pgstat_wait_event.c by build.rs.  The C's switch has no\n\
             /// default case; a value with no case leaves event_name as it was\n\
             /// initialized.\n\
             pub fn {fname}(w: {argtype}) -> *const c_char {{\n\
             \x20   let mut event_name: *const c_char = c\"unknown wait event\".as_ptr();\n\
             \n\
             \x20   match w {{\n\
             {arms}\
             \x20       _ => {{}}\n\
             \x20   }}\n\
             \n\
             \x20   event_name\n\
             }}\n\n"
        ));
        nfuncs += 1;
    }
    if nfuncs == 0 {
        return Err("no functions found; has the file's format changed?".into());
    }
    Ok(out)
}

/// Whether pg_config.h has a `#define` line for exactly this name.
fn pg_config_defines(pg_config: &str, name: &str) -> bool {
    pg_config.lines().any(|l| {
        let mut words = l.split_whitespace();
        words.next() == Some("#define") && words.next() == Some(name)
    })
}

/// The prerequisites listed in a make-style dependency file
/// ("target: dep dep \\\n dep"), with backslash escapes resolved.
fn depfile_prerequisites(depfile: &str) -> Vec<String> {
    let rest = match depfile.split_once(": ") {
        Some((_target, rest)) => rest,
        None => return Vec::new(),
    };
    let mut deps = Vec::new();
    let mut cur = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                // line continuation
                Some('\n') => {}
                Some(escaped) => cur.push(escaped),
                None => {}
            },
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    deps.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        deps.push(cur);
    }
    deps
}

fn macos_sdk_path() -> Option<String> {
    let out = Command::new("xcrun").arg("--show-sdk-path").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8(out.stdout).ok()?;
    let path = path.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

/// Whether `path` is a file this script itself writes into OUT_DIR
/// (icu_link_names.h, which the headers bindgen reads include), and so no
/// input of the script: it is a function of build.rs alone, whose changes
/// rerun the script anyway.  (added by m1) Listed as rerun-if-changed, it was
/// always newer than the run that wrote it, so every cargo invocation ran
/// this script again and rebuilt every crate; with two invocations in one
/// build (the backend, the loadable modules) each dirtied the other's
/// outputs and ninja did not reach a no-op.
fn written_here(path: &str, out_dir: &Path) -> bool {
    Path::new(path).starts_with(out_dir)
}

/// The options of the C compiler that define or undefine a feature-test
/// macro of the C library (`-D_GNU_SOURCE`, `-D_FILE_OFFSET_BITS=64`: a
/// name that begins with an underscore and a capital letter, which no
/// Postgres macro does), as Meson gives them to the C files of the server
/// (`src/backend/postgres_lib.a.p/`), from the build's
/// compile_commands.json.  Meson defines `_GNU_SOURCE` on Linux
/// (meson.build) and `_FILE_OFFSET_BITS=64` everywhere but macOS and MSVC
/// (its large-file default); none on macOS.  Every one of those files must
/// have the same set: the bindings can see the headers only one way.
fn c_feature_macros(json: &str) -> Result<Vec<String>, String> {
    const SERVER_OBJECTS: &str = "src/backend/postgres_lib.a.p/";
    let Json::Array(entries) = parse_json(json)? else {
        return Err("not a JSON array".into());
    };
    let mut first: Option<(String, Vec<String>)> = None;
    for entry in &entries {
        if !entry
            .get("output")
            .and_then(Json::as_str)
            .is_some_and(|o| o.starts_with(SERVER_OBJECTS))
        {
            continue;
        }
        let file = entry.get("file").and_then(Json::as_str).unwrap_or("?");
        let command = entry
            .get("command")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("{file}: no command"))?;
        let mut macros: Vec<String> = Vec::new();
        for word in command.split_whitespace() {
            let name = match word.strip_prefix("-D").or_else(|| word.strip_prefix("-U")) {
                Some(name) => name,
                None => continue,
            };
            let mut chars = name.chars();
            if chars.next() == Some('_')
                && chars.next().is_some_and(|c| c.is_ascii_uppercase())
                && !macros.iter().any(|m| m == word)
            {
                macros.push(word.to_owned());
            }
        }
        match &first {
            None => first = Some((file.to_owned(), macros)),
            Some((first_file, first_macros)) => {
                let mut a = first_macros.clone();
                let mut b = macros.clone();
                a.sort();
                b.sort();
                if a != b {
                    return Err(format!(
                        "{first_file} is compiled with {first_macros:?} and {file} with \
                         {macros:?}; the bindings can only see the C library one way"
                    ));
                }
            }
        }
    }
    first
        .map(|(_, macros)| macros)
        .ok_or_else(|| format!("no C file of the server ({SERVER_OBJECTS})"))
}

/// glibc declares some functions twice when the C's feature-test macros ask
/// for another version of them: plainly, then again under the same name
/// with an asm label naming the symbol to call (`extern int __REDIRECT
/// (sscanf, (...), __isoc23_sscanf)`).  The C compiler binds every call to
/// the label.  Bindgen emits the second declaration as `sscanf1`, with a
/// `link_name`, and leaves `sscanf` bound to the plain symbol.  This gives
/// the first declaration the same `link_name`, once it has checked that the
/// two declare the same parameters and result, so that a call of `sscanf`
/// calls what the C calls.  Bindings with no such pair (macOS: no
/// `link_name` at all on arm64) come back unchanged.
fn redirect_duplicates(text: &str) -> Result<String, String> {
    const ATTR: &str = "link_name = \"\\u{1}";
    // The declaration `pub fn <name>` that begins at `at`, up to its `;`,
    // without whitespace: its parameters and result.
    fn signature(text: &str, at: usize, name: &str) -> Option<String> {
        let rest = &text[at..];
        let open = rest.find('(')?;
        let end = rest.find(';')?;
        (open < end && rest[..open].split_whitespace().collect::<Vec<_>>() == ["pub", "fn", name])
            .then(|| rest[open..end].split_whitespace().collect())
    }
    let mut inserts: Vec<(usize, String)> = Vec::new();
    let mut pos = 0;
    while let Some(found) = text[pos..].find(ATTR) {
        let start = pos + found + ATTR.len();
        let len = text[start..]
            .find('"')
            .ok_or("unterminated link_name attribute")?;
        let symbol = &text[start..start + len];
        pos = start + len;
        // `"]`, then the declaration it labels
        let after = text[pos + 1..].trim_start();
        let Some(decl) = after.strip_prefix(']') else {
            return Err(format!("link_name {symbol}: no closing bracket"));
        };
        let decl_at = text.len() - decl.trim_start().len();
        let Some(rest) = decl.trim_start().strip_prefix("pub fn") else {
            continue;
        };
        let ident: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        // Bindgen names a second declaration of `name` `name1`, and the
        // label of a glibc redirect ends with the name (`__isoc23_sscanf`);
        // a function whose own name ends in digits (log10, exp2) is no pair.
        let Some(name) = ident.strip_suffix('1') else {
            continue;
        };
        if name.is_empty() || !symbol.ends_with(name) {
            continue;
        }
        // The plain declaration of `name`, if there is one.
        let mut plain: Vec<usize> = Vec::new();
        for (at, _) in text.match_indices("pub fn") {
            if signature(text, at, name).is_some() {
                plain.push(at);
            }
        }
        let [plain_at] = plain[..] else {
            if plain.is_empty() {
                continue;
            }
            return Err(format!("{name} is declared {} times", plain.len()));
        };
        // Its attributes: from the end of the previous declaration or the
        // start of the block (a `{` alone could be the one of `\u{1}`).
        let before = &text[..plain_at];
        let item_start = [
            before.rfind(';').map(|p| p + 1),
            before.rfind("extern \"C\" {").map(|p| p + 12),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        if text[item_start..plain_at].contains("link_name") {
            continue;
        }
        // A function whose name only looks like such a pair (atan, atan2)
        // differs here; it is left alone.
        let ours = signature(text, decl_at, &ident);
        if ours.is_none() || ours != signature(text, plain_at, name) {
            continue;
        }
        inserts.push((plain_at, format!("#[link_name = \"\\u{{1}}{symbol}\"] ")));
    }
    let mut out = text.to_owned();
    inserts.sort();
    for (at, attr) in inserts.into_iter().rev() {
        out.insert_str(at, &attr);
    }
    Ok(out)
}
