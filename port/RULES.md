# Porting rules

Version 1, written from the first four ports (`ilist`, `pairingheap`, `bool`, `quote`),
with additions from the ports since.
These rules bind every port until the cleanup phase (PLAN.md, phase F). When a port
teaches something new, add it here in the same change.

The goal of a port is not good Rust. It is Rust that a reviewer can hold next to the
C and check line by line, and that behaves identically in every case where the C's
behaviour is defined, including the ones that look like accidents.

## 1. Unit of work

- One segment of the queue per commit: a few files, or one group of functions from a
  large file. That is the unit the gate tests. Each `.c` file is deleted (`git rm`)
  and removed from its `meson.build` in the commit that adds its port.
- Meson is the only supported build. The Makefiles are left as upstream has them, to
  keep merges clean, and are expected not to work.
- The Rust file sits next to the C it replaces and has the same base name:
  `src/backend/utils/adt/bool.c` becomes `src/backend/utils/adt/bool.rs`.
- Each backend subsystem directory is a crate (`Cargo.toml` plus `crate.rs`), listed
  in the root `Cargo.toml` and pulled in by `src/backend/crate.rs`.
- Subsystem crates depend only on `pg_sys`. They call each other through the
  `extern "C"` declarations in `pg_sys`, exactly as C files call each other through
  headers. This is what lets files be ported in any order.

## 2. Shape of a ported file

- Keep the file header comment, adding `Ported from <name>.c.`
- Keep every comment, in place, as `/* ... */`. Keep function order.
- Keep every name: functions, parameters, locals, struct fields. `str`, `type` and
  similar are legal Rust value names except for keywords; for a keyword append `_`.
- Declare locals where the C declares them, with their C types, and assign where the
  C assigns. Do not merge declaration and first assignment.
- A C local with no initializer that Rust insists on initializing gets a zero value.
  A struct that is filled in by a callee is a `MaybeUninit`. A struct whose fields
  the function itself goes on to read and write, so that `MaybeUninit` would turn
  every access into `(*x.as_mut_ptr()).f`, may instead be zeroed, with the comment
  `/* uninitialized in the C */` on the declaration (`jsonpath_exec.rs`,
  `numeric.rs`); it is still passed on as `&raw mut x`.
- `use pg_sys::*;` and then use the same identifiers the C uses.
- A table that the C writes out (`pg_bitutils.rs`, `pg_crc32c_sb8.rs`) keeps
  the C's rows under `#[rustfmt::skip]` on that item. A `#[cfg]` above a
  `pub mod` line in a `crate.rs` stays on one line, as `land.py` and
  `postmerge.py` need; where it is longer than rustfmt's 100 columns,
  `#[rustfmt::skip]` goes on the line above it. That attribute also keeps
  `cargo fmt` out of the module's file altogether, so such a file is checked
  with `rustfmt --edition 2024 --check <file>.rs` before each commit that
  touches it (`pg_crc32c_sb8.rs`; `port/tools/gate.sh` does it).

## 3. Functions

- A function with external linkage:
  `#[unsafe(no_mangle)] pub unsafe extern "C" fn name(...)`, with the exact C
  signature, plus one `pg_check_decl!(name(_, _));` line near the top of the file.
  That macro fails the build if the signature differs from the header's.
- A `static` function: a private `unsafe fn` with the Rust ABI.
- A `static` function whose address the C stores in a function pointer or
  passes as one (the function in `ps.ExecProcNode`, a scan access or recheck
  method, a `DestReceiver` callback, a walker, a comparator) is a private
  `unsafe extern "C" fn` with the C's own parameter and result types, stored
  as `Some(f)`. Where the C casts it to a pointer type with different
  parameter types (`(ExecScanAccessMtd) FooNext`), the port writes
  `transmute::<unsafe extern "C" fn(<the function's own types>) -> R, <target type>>(f)`
  under a comment quoting the C cast. The target is the bindings'
  `Option<unsafe extern "C" fn ...>` type itself. The two types must agree
  in ABI, number of parameters and result type, and differ only in what a
  pointer parameter points to. The reviewer checks each pair.
  One exception, where the C itself passes a function with a different
  number of parameters (the `USE_MEDIAN` code of `spgquadtreeproc.c` gives
  `qsort()` comparators of three parameters): the port transmutes to the
  type the callee takes, under a comment quoting the C's call, and does
  not reshape the function. Allowed only in code that no supported build
  compiles (a developer-only `cfg`).
- Calling through a C function pointer (`Option<unsafe extern "C" fn>` in the
  bindings): `ptr.unwrap_unchecked()(args)`. The C does not test for NULL, so neither
  does the port; the cassert profile still traps on it.
- Where the C compares a function pointer with a function's address
  (`ssup->comparator == ssup_datum_signed_cmp` in `tuplesort.c`,
  `hashp->hash == string_hash` in `dynahash.c`), the port compares with the
  exported symbol's address too, under
  `#[allow(unpredictable_function_pointer_comparisons)]`. This is only right
  while that function has one address and shares it with no other: rustc marks
  every function `unnamed_addr`, so LLVM's function-merging pass may give two
  functions with identical bodies the same address: in one module always, and
  under LTO across crates once inlining has made two bodies the same (tried
  with fat LTO: `btoid8fastcmp` became `ssup_datum_unsigned_cmp`, and
  `btoid8sortsupport` then handed tuplesort the latter's address). Where the
  twin is local, its symbol disappears and every use of it becomes a use of the
  survivor. LLVM never merges two functions in different sections, so a Rust
  function whose address is compared gets a section of its own, one line
  directly above its `fn`:
  `#[unsafe(link_section = pg_sys::fn_address_section!("tag"))]`, with a tag
  of at most 9 characters that no other function has. That is all a porter
  does. The C's own functions need nothing (clang neither marks them
  `unnamed_addr` nor merges them).
- `port/tools/fn-address-check.py` runs in the build once postgres is linked
  and fails it until that holds. It finds the compared functions twice: in the
  Rust source (`== Some(f)`, `!= Some(f as <fn type>)`,
  `fn_addr_eq(p, f as <fn type>)`, `f as usize ==`, either way round), and in
  postgres's machine code, whatever the source: a function's address put in a
  register and carried, along any path of the function, to a comparison
  (scalar or vector), in the Rust or in the C. So a comparison of two pointers
  that inlining has made a comparison with a constant counts too
  (`UnregisterExprContextCallback` inlined into `fmgr_sql` compares with
  `ShutdownSQLFunction`): every such function the Rust defines must be in its
  section in the Rust library, alone, and no other symbol in postgres may have
  its address. Where two functions are compared with each other, one of them
  in its section is enough. Its error message names the function and where it
  is compared; add the attribute it asks for. A comparison the check cannot see
  is a lookup keyed by an address (the interpreter's, below); do not add one
  without a check of its own.
- The expression interpreter keeps a step function's address in each step and
  maps it back to the opcode through a table keyed by address
  (`ExecEvalStepOp`), and each step ends by jumping to the next one. The same
  check reads `DISPATCH_TABLE` and `EEO_FUSIONS` from the source and fails the
  build unless every entry has its own function and address in postgres (only
  opcodes that share a label in the C, written as one `CASE_A_OR_B_OR_C`
  helper, may share one), none is a thunk to another, and no step function
  has a path from a call to a return through nothing but its epilogue (a
  dispatch that did not become a jump). Cassert builds also check the stack
  depth at every dispatch (`EEO_CHECK_STACK`). A step function that would
  share its body with another needs an attribute to tell them apart (see the
  `PERF:` notes in `execExprInterp.rs`), not a section: Mach-O allows 255
  sections in all.
- The Rust of a build without cassert is built with thin LTO (`Cargo.toml`;
  Meson's option `rostgres_lto`, `auto` by default, which means without
  cassert only; `-Drostgres_lto=enabled` gives a cassert build LTO too, and
  the check above holds there as well): each static library is optimized as a
  whole, across its crates, so a function's body may end up inlined into a
  caller in another crate. A cassert build goes without by default because LTO
  makes an incremental build after a change to one file more than twice as
  slow. LTO is among the Rust crates
  only; the C and the Rust are never optimized together (no linker-plugin
  LTO). Where a frame size matters (section 7, `PG_TRY`; `#[inline(never)]` and
  `#[inline(always)]` put where the stack depth at which a check fires had to
  be the C's), the attribute holds across crates as it does within one. Not
  fat LTO: it makes the backend's library one object, and
  `port/tools/shared-c-check.py` needs to see each crate's objects (its check
  4 fails the build when it cannot).
- fmgr entry points are found by OID or by name, never by address, so SQL
  functions with identical bodies (`int8inc_any` and `int8inc_float8_float8`;
  `pg_copy_logical_replication_slot_a`, `_b` and `_c`) may share an address
  after rustc merges them.
- An exported C-variadic function (`check_amproc_signature` in
  `amvalidate.c`) is defined as one: `unsafe extern "C" fn f(…, args: ...)`,
  which the toolchain in use (rustc 1.100) accepts without a feature gate.
  Its first statement after `pg_func!` is
  `let mut ap: ManuallyDrop<VaList> = ManuallyDrop::new(args);`: a `VaList`
  has a destructor, and an error may leave the frame by `longjmp` (section
  7). Each `va_arg(ap, T)` is `ap.next_arg::<T>()` with `T` the C's promoted
  type; the C's `va_end(ap)` is `ManuallyDrop::drop(&mut ap)` at the C's
  place. Rust starts the list at entry, where the C's `va_start` may come
  later; that is not observable. The `pg_check_decl!` ends in `...`. Checked
  so far on arm64 macOS and arm64 Linux only; `elog.c` stays as section 8 of
  `port/INSTRUCTIONS.md` says until the owner decides.
- Where the C hands its argument list on (`va_start(ap, fmt); n =
  appendStringInfoVA(&buf, fmt, ap); va_end(ap);`, once or in a retry loop:
  `ReportWalSummaryError` in `walsummary.c`), the variadic parameter is kept
  unread in a `ManuallyDrop<VaList>` and each call receives `(*args).clone()`.
  That is `va_copy` of a list nothing has advanced, so it stands for a fresh
  `va_start`; the callee consumes the copy. The callee is declared as section
  4 says. Run on arm64 macOS and arm64 Linux; right for x86-64 by the
  toolchain's own description of `VaList`, where nothing has run it.
- Where the C calls `va_start(ap, last)` more than once and reads the list
  itself (`replace_percent_placeholders` in `percentrepl.c`), the variadic
  parameter is kept unread in a `ManuallyDrop<VaList>`; each `va_start` is
  `ap = ManuallyDrop::new((*args).clone())`, each `va_arg` is
  `ap.next_arg::<T>()`, and `va_end` is `ManuallyDrop::drop(&mut ap)` at the
  C's place.
- A `static` C-variadic function (`report_invalid_record` in `xlogreader.c`)
  is defined as one too: a private `unsafe extern "C" fn f(…, args: ...)`,
  with no `pg_check_decl!`, that treats its list as the bullets above say.
  Where the C gives it `pg_attribute_printf`, the file has a local
  `macro_rules!` of the function's name that expands to
  `pg_sys::__pg_printf!((f) (fixed arguments) "format", arguments…)`, and
  every call goes through it, so that each format is checked against its
  arguments as the C compiler checks them. Ports made earlier in the macro
  form of section 4 stay as they are.
- A function the C compiles for a CPU extension
  (`pg_attribute_target("arch=armv8-a+sve")`, `"+crypto"`, or the `crc`
  sub-library's `cflags_crc`) gets `#[target_feature(enable = "...")]` with
  the Rust name of that extension (`"sve"`, `"aes"` for PMULL, `"crc"`) and
  is reached only after the C's run-time check. Where `core::arch` has no
  stable intrinsics for it (the SVE intrinsics of `<arm_sve.h>`, behind
  `stdarch_aarch64_sve` in rustc 1.100), the function's body is one
  `core::arch::asm!` block that holds the C's loops, one instruction per
  intrinsic as the C compiler emits it, each under a comment quoting the C
  statement. Every register the block writes is an operand or a clobber
  (vector registers by their `z` names, `out("z0") _`, which Rust treats as
  `v0`; predicates as `out("p0") _`; `ffr` if it is written), and its
  options are only those true of it (`readonly` when it reads memory, never
  `nomem` then; `pure` only for a block with outputs and no side effects;
  `preserves_flags` only without `cmp`/`whilelt`). Such a function is tested
  under `qemu-aarch64 -cpu max,sve-default-vector-length=N` for N = 16, 64,
  128 and 256 (128 to 2048 bits) and with `sve=off`, because no machine here
  has SVE. A C `__asm` is carried over as `asm!` with the same template:
  `"=w"` is `lateout(vreg)`, `"=&w"` `out(vreg)`, `"+w"` `inout(vreg)`,
  `"w"` `in(vreg)`; an `__asm` that is neither `volatile` nor clobbers
  `"memory"` is `options(pure, nomem, nostack)`.

## 4. Headers and `pg_sys`

- A declaration the port needs comes from a header listed in
  `src/pg_sys/wrapper.h`. Add the header there; do not write `extern` blocks in
  ported files.
- A declaration that a header makes only under a developer-only `#ifdef`
  (section 8), which bindgen therefore never sees (`XLOG_DEBUG` in
  `access/xlog.h`, under `WAL_DEBUG`), is written by hand in the twin file
  that mirrors that header, as an `unsafe extern "C"` block under
  `#[cfg(NAME)]` with the header's lines quoted above it; never in a
  ported file.
- A function whose parameter is a `va_list` (`appendStringInfoVA`) is named
  in `BLOCKLIST` and declared by hand in the twin file that mirrors its
  header, in an `unsafe extern "C"` block, with the `va_list` as
  `core::ffi::VaList<'_>` and the header's prototype quoted above it.
  Bindgen's `va_list` is a different Rust type on each platform; `VaList`
  has the C type's layout and calling convention on each, the
  array-to-pointer decay on x86-64 included. Nothing checks such a
  declaration against the header: its reviewer does.
- Bindgen does not translate `static inline` functions or function-like macros. Each
  one gets a hand-written twin in `src/pg_sys/include/`, at the path mirroring the
  header's, with the same name and the C body carried over.
- A twin is a function, generic where the C takes `void *`. It is a macro only when
  the C macro changes control flow (`PG_RETURN_NULL!`, `ereport!`).
- A twin of a macro whose C value is a comparison, a `!= 0` test or a
  `&&`/`||` of such (an int that is always 0 or 1: `SpGistBlockIsRoot`,
  `GinPageIsLeaf`) may return `bool` when every caller uses it as a truth
  value, compares it with another such value or assigns it to a `bool`.
  A caller that does arithmetic with it, or stores it in an integer,
  writes `as c_int`. The reviewer checks each use.
- The fmgr macros that use `fcinfo` implicitly take it explicitly:
  `PG_GETARG_BOOL(fcinfo, 0)`. `PG_RETURN_xxx(v)` is written `return XxxGetDatum(v)`.
- **Macro constants lose their C type.** Bindgen evaluates `((Oid) 0)` or
  `offsetof(...)` to a bare `i32`. Any constant whose C definition has a cast, a
  suffix, `sizeof` or `offsetof` needs a typed twin, and its name goes in `BLOCKLIST`
  in `src/pg_sys/build.rs`. Check this for every constant a port uses.
  `port/tools/const-audit.py` (part of the gate) reports uses that were missed.
- The return type of a twin is the type of the C expression, not what looks tidy.
  Callers do arithmetic on it.
- A macro local to the `.c` file becomes a private function with the C expression
  carried over. If the C applies it to operands of different widths, make it generic
  so each call site computes in the width the C expression has there. A macro used
  as an lvalue returns a pointer, dereferenced where the C reads it.
- Where the C assigns through a header macro whose twin reads a value
  (`outerPlanState(x) = e`, `innerPlanState(x) = e`), the port writes the
  macro's expansion as the assignment, `(*(x as *mut PlanState)).lefttree = e;`,
  under the comment `/* outerPlanState(x) = */`.
- A twin of `Min`, `Max` or any other macro that mixes operand types takes both
  arguments in one type. The caller writes out the usual arithmetic conversions.
- Where a header chooses between declarations with an `#if` on a `pg_config.h`
  symbol, bindgen follows the `#if` and the twin must too. List the symbol in
  `CONFIG_CFGS` in `src/pg_sys/build.rs`; it becomes a cfg of the same name inside
  `pg_sys`. Write both branches.
- A ported file with an `#ifdef` on such a symbol (`#ifdef USE_ICU`) puts the same code
  under `#[cfg(NAME)]` and the `#else` code under `#[cfg(not(NAME))]`. A cfg set by
  `pg_sys`'s build script does not reach other crates by itself: the crate names
  `src/pg_sys/config_cfgs.rs` as its build script (`build = ...` in its `Cargo.toml`),
  which passes on every `CONFIG_CFGS` symbol through Cargo's `links` metadata. Compile
  once against a `pg_config.h` without the symbol before committing.
- An `#if` on a library's version number (`U_ICU_VERSION_MAJOR_NUM >= 53`) cannot be a
  cfg. The test becomes a `const` bool, or an `if` on the constant where the C has a
  plain `if`; the code of both branches is compiled.
- ICU functions are called by the names the C spells (`ucol_open`), never by the
  versioned link names ICU's headers rename them to (`ucol_open_79`). List each in
  `ICU_FUNCTIONS` in `src/pg_sys/build.rs`, which binds it and re-exports it under the
  plain name; ICU macro constants go in `ICU_ALLOWLIST`. Nothing may depend on the ICU
  version: macOS and Linux builds use different ones.
- A struct the header only declares (`typedef struct bloom_filter bloom_filter;`,
  defined in the `.c`) is an opaque type in the bindings. The port defines the
  struct itself, `#[repr(C)]`, under the same name, which shadows the opaque one in
  that file. Exported functions are written with `pg_sys::name` in their
  signatures, as `pg_check_decl!` requires, and convert the pointer once on entry
  or at the return. A flexible array member is a `[T; 0]` field, addressed with
  `&raw mut`.
- A simplehash element whose status member is not a `char` (`ECDerivesEntry`,
  `TupleHashEntryData`: `uint32`) does not implement `SH_STATUS_MEMBER`; it
  implements `SH_GET_STATUS` as `(*a).status as c_int` and `SH_SET_STATUS` as
  `(*a).status = status as <type>`, and never casts a pointer to the status
  member to `*mut c_char`. A table that implements neither `SH_STATUS_MEMBER` nor
  the two accessors is rejected by `cargo build` in every profile, through
  the associated constant `SH_STATUS_MEMBER_MISSING`, but not by `cargo
  check` or clippy, so build the workspace before committing such an
  instantiation. (A compile-time guard in a default trait body must depend
  on `Self`: an inline `const { panic!() }` that does not is evaluated when
  `pg_sys` itself is built optimised, which is the profile Meson uses and
  clippy does not.)
- A twin that itself reports an error (`typalign_to_alignby`) cannot use
  `errmsg!` and friends by name: inside `pg_sys` those generated macros are not
  nameable. Write `crate::ereport!(ERROR, crate::__pg_printf!((crate::errmsg_internal) () "format", args))`,
  which keeps the format check.
- A bit-field is read and written through bindgen's raw-pointer accessors
  (`WordEntry::len_raw(p)`, `WordEntry::set_len_raw(p, v)`). A bit-field of an
  unsigned type narrower than `int` is promoted to `int` where the C reads it, so
  the read is written `WordEntry::len_raw(p) as c_int`; the setters keep the low
  bits, as a C assignment to the field does.
- The SIMD selection symbols of `port/simd.h` (`USE_SSE2`, `USE_NEON`,
  `USE_NO_SIMD`) come from the compiler's target, not from `pg_config.h`. Their
  twins choose with `cfg(target_arch = ...)` and `target_feature`, not
  `CONFIG_CFGS`, and carry every branch the header has.
- A macro that pastes tokens gets the pasted name spelled out by the caller:
  `IsA(ptr, TriggerData)` is `IsA(ptr, T_TriggerData)`.
- A macro that expands to a comma-separated argument list (`ALLOCSET_SMALL_SIZES`)
  has no twin. Write its elements at the call, each with its conversion, under a
  comment naming the macro, and put the macro's name in `BLOCKLIST`: bindgen
  evaluates it as a comma expression and emits only the last element.
- An item from a system header whose layout or link name is platform-specific
  (`struct stat`, `fseeko`, `S_IFMT`) is taken from bindgen, not declared by hand.
  Its header goes in `src/pg_sys/system_headers.h` and its name in
  `SYSTEM_ALLOWLIST` in `src/pg_sys/build.rs`. A macro that names a struct field
  (`st_mtime`) becomes a per-platform accessor twin in `libc.rs`; a platform with no
  twin must fail to compile.
- An `#include` that a C file makes under its own `#if` goes into
  `system_headers.h` or `manual_cfgs.h` under that `#if` and also under the
  condition that makes Meson compile the file (or, for an `#ifdef` arm inside
  a file every platform compiles, the arm's condition): those headers are read
  on every platform, and a header that exists only on one CPU
  (`<asm/hwcap.h>`) breaks bindgen everywhere else.
- Bindgen sees the system headers with the feature-test macros Meson gives the C
  (`-D_GNU_SOURCE`, `-D_FILE_OFFSET_BITS=64` on Linux; build.rs reads them from
  `compile_commands.json`), so constants, layouts, prototypes and link names are
  the C's. A function glibc redirects (`strtol` is `__isoc23_strtol` under
  `_GNU_SOURCE`, `fopen` is `fopen64` under `_FILE_OFFSET_BITS=64`) must not be
  declared by hand in `libc.rs` for glibc: bind it (`SYSTEM_ALLOWLIST`, or
  `GLIBC_ALLOWLIST` where adding it for macOS would change the macOS bindings)
  and re-export it from `libc.rs`. After a Linux build,
  `port/tools/libc-symbols.py` compares the C library symbols `postgres`
  imports with 19.0's; a difference that is not in `port/libc-symbols.tsv`
  fails it. A redirect is never an explained difference.
- String literals that C pastes together with a macro (`XLOGDIR "/archive_status"`)
  are written out in full, with a compile-time check against the constant.
- Where bindgen's type for a system function's parameter differs by platform
  (`c_ulong` on one, `usize` on another), convert at the call with `as _`.
- Relative pointers (`utils/relptr.h`): the twins in
  `src/pg_sys/include/utils/relptr.rs` follow the header's branch for
  compilers without `typeof`, so `relptr_access` returns a pointer of the
  type the caller asks for and `relptr_store` takes any pointer. The C's
  typed union would reject a wrong pointee type at compile time; the twin
  does not. At each call, the result type must be the type the relptr was
  declared with (`relptr_declare(T, name)`), and the reviewer checks every
  call by hand.
- A static variadic function of the C (`appendJSONKeyValueFmt` in
  `jsonlog.c`) could not be defined in stable Rust when it was ported (see
  section 3 for the form an exported or static one takes now). It became a
  private macro
  with the function's name that formats through the checked twin of the
  function the C's body is built on (`psprintf!` there) and passes the
  result to a private function holding the rest of the body. Allowed only
  where the C's body is that formatting loop line for line, so that
  allocations, their order and `errno` handling stay the same; the port's
  comment quotes the C's loop.
  The same form is allowed where the C's body has code before the
  formatting call as well (`do_serialize` in `guc.c`): the macro calls a
  private function holding the code before, then the checked twin
  (`snprintf!` for the C's `vsnprintf`; both are `pg_vsnprintf`), then a
  private function holding the rest; each helper names the C function in
  `pg_func!`. The macro evaluates its arguments after the first helper,
  where the C evaluates them before the call, so an argument that can raise
  an error or change `errno` is bound to a local before the macro. A C call
  whose computed format contains no `%` (`b ? "true" : "false"`) becomes one
  literal call per branch; a computed format with a `%` is not allowed.
- A C file that `#include`s what a generator script writes at build time
  (`guc_tables.c` includes `guc_tables.inc.c` from `gen_guc_tables.pl`;
  `port/DECISIONS.md`, decision 7): the script gains a Rust output beside
  its C output, in the same Meson custom target, and the C output stays
  byte for byte what it was. The Rust output is a generated header for
  Meson, so it is written before cargo runs. The ported file includes it
  where the C has the `#include`, with
  `pg_sys::include_from_build_dir!("src/include/...")`, which names the
  file in the build directory the bindings come from; rustc lists it in the
  crate's dep-info, so Cargo and ninja rebuild when it changes. The
  generated items resolve names through the ported file's imports, as the
  C's do through its headers. `const-audit.py` scans these files too. The
  C values the script copies (`boot_val => 'INT_MAX / 2'`) are translated
  by the script, not by hand; see its comment for the rules.
  The including crate uses `src/pg_sys/config_cfgs.rs` as its build
  script, so that the generated `#[cfg]`s mean what the C's `#ifdef`s do.
  Every developer-only `#ifdef` arm of the generated output gets the twins
  it needs and is compiled once under `--cfg` (section 8). Any cargo run
  against a build directory (clippy, `cargo check`) needs `ninja` to have
  written the generated file first (the gate does it).
- Where the C `#include`s generated code inside a function or a `switch`
  (`copyfuncs.switch.c` and the other `*.switch.c` of
  `gen_node_support.pl`), the Rust output cannot be included there: a
  `match` cannot take its arms from `include!`. The script writes instead
  a `macro_rules!` that expands to the whole `match`: the generated arms
  first, in the C's order, then the arms the ported file passes as tokens,
  which are the C's `case`s after the `#include` and its `default:` as `_`
  (`copyfuncs_switch!(from, retval, T_List => { ... } _ => { ... })`). A
  generated list of statements (`readfuncs.switch.c`) becomes a macro that
  expands to them. The ported file includes the macro's file with
  `pg_sys::include_from_build_dir!` at item level before the function and
  invokes the macro where the C has the `#include`.
- The Rust output mirrors the C output line for line: beside each `print`
  of the C stands the `print` of its Rust twin, at the same point of the
  script, so that the two files can be held side by side. A macro of the
  C file that the generated code calls and that uses the generated
  function's locals implicitly (`COPY_SCALAR_FIELD(fld)` uses `newnode` and
  `from`) becomes a `macro_rules!` of the same name in the ported file
  that takes those locals first (`COPY_SCALAR_FIELD!(newnode, from, fld)`),
  as the fmgr macros take `fcinfo`. One that declares locals
  (`READ_LOCALS`) is given their names, and a name the C pastes together
  is spelled out by the script (`T_Alias`; `_jumbleRangeTblEntry_eref` in
  `JUMBLE_CUSTOM!`).
- Generated code, and the macros it calls, reach a struct field as
  `node_field!(p, f)` (`src/backend/nodes/crate.rs`), with `f` spelled as
  in the C and dotted for a field of a field (`plan.targetlist`,
  `val.node.type`). The macro maps a field name that is a Rust keyword to
  the bindings' name (`type_`, `override_`); the C's spelling is also the
  label that `outfuncs` writes and `readfuncs` reads (`stringify!`).
  `sizeof(p->f)` is `size_of_pointee(&raw const node_field!(p, f))`, which
  makes no reference.
- A backend-private header that includes a bison-generated one
  (`src/backend/parser/gramparse.h` includes `gram.h`) is bound in a bindgen
  run of its own (`src/pg_sys/gram_wrapper.h`, module `pg_sys::gramparse`),
  with `.*/src/include/.*` blocklisted so that every type it refers to comes
  from the main bindings. Token codes come from `pg_sys::yytokentype` and
  are used as `yytokentype::X as c_int`: bison 2.3 gives the enum `c_uint`,
  bison 3 gives `c_int`. No token number is written by hand. The Rust target
  depends on the bison target in Meson (`backend_parser` in
  `rostgres_backend`'s `depends:`).
- A private header outside `src/include` whose names clash with the main
  bindings (`src/timezone/pgtz.h` defines a `struct state`, as
  `regex/regguts.h` does, and the full `struct pg_tz` that `pgtime.h`
  leaves opaque) is bound the same way: a run of its own
  (`src/pg_sys/tz_wrapper.h`, module `pg_sys::pgtz`) with the header's
  directory on the include path, `.*/src/include/.*` blocklisted, and its
  typed constants blocklisted as `BLOCKLIST` would. The module is not
  glob-exported. Ported files import its names from `pg_sys::pgtz`, and
  only the prototypes that `pg_check_decl!` needs are re-exported at the
  crate root by name. Twins of such a header's macros go in
  `src/pg_sys/include/<dir>/<header>.rs` (`include/timezone/private.rs`)
  and are re-exported from that module only. Where the main bindings keep
  the struct opaque, exported functions use `pg_sys::<name>` in their
  signatures and convert the pointer, as for a struct defined in the `.c`.
  A crate outside `src/backend` (`src/timezone`, `src/common`, `src/port`) names `config_cfgs.rs` by
  its own relative path, is listed in the root `Cargo.toml` and
  `src/backend/Cargo.toml`, and is pulled in by `src/backend/crate.rs` like
  any other. `port/tools/try-audit.py`, `const-audit.py` and `postmerge.py`
  name the directories they scan: a crate in a new place is added there in
  the same change.
  A crate that also needs generation steps (`be_common`) has its own
  `build.rs` that repeats `config_cfgs.rs`'s cfg block exactly and calls
  each translator (`src/common/unicode/mbinterval_to_rust.rs`), as the
  conversion modules' build scripts call `map_to_rust.rs`.
- A message whose format is a variable in the C (`errmsg(errormsg, relname)`
  in `pg_publication.c`) calls the C `errmsg()` directly, since the
  `errmsg!` macro takes a literal and checks it at compile time. Say in a
  comment which formats can reach the call and that each takes the
  arguments passed.
- A twin whose C body is undefined for an argument a caller really passes
  computes what the compiled C gives on x86-64 and arm64, and its doc
  comment says for which inputs, why, and what that result is.
  `pg_rotate_right32(word, 0)` is the case: the header's
  `(word >> n) | (word << (32 - n))` shifts by 32, compiled C returns
  `word`, a plain Rust shift would trap, and `ExecHashGetBucketAndBatch`
  calls it so whenever a hash table has one bucket and several batches. The
  twin uses `wrapping_shr` and `wrapping_shl`. A twin all of whose callers
  pass arguments the C defines (`pg_rotate_left32`: constants from 1 to 31)
  keeps the header's body.

## 5. Integers

C's rules apply, written out.

- `(T) x` is `x as T`. Rust's `as` between integer types truncates and sign-extends
  exactly as a C cast does.
- Write every implicit C conversion as an explicit `as`, in the place C applies it:
  argument passing, assignment, and the usual arithmetic conversions. `int - size_t`
  is computed in `size_t`; `uint32 - int32` in `uint32`.
- Postgres is compiled with `-fwrapv`, so signed overflow wraps. Any arithmetic on a
  value that comes from data (lengths, counts, SQL values, anything a user can
  influence) uses `wrapping_add` and friends, or `checked_*` where the C uses
  `pg_add_s32_overflow()` and friends.
- Plain `+ - *` is for loop counters and indexes that are bounded by construction.
  The `cassert` Cargo profile enables overflow checks, so a plain operator that does
  overflow traps instead of silently diverging from the C.
- "Bounded by construction" means every caller guarantees the bound. A field
  that can hold a converted special value is data: a Var's `varnosyn` is an
  `Index` that holds `(Index) OUTER_VAR` for a special varno, so
  `varnosyn += rtoffset` wraps in the C and must be `wrapping_add`
  (`setrefs.rs`; the plain form aborted the backend in two regression
  tests). A porter's report lists every plain operator on a value that is
  not a loop counter, with what bounds it; the reviewer checks the list.
  When unsure, wrap: it is always what the C does.
- `char` is `c_char`, whose signedness differs by platform, as in C. Compare against
  `b'x' as c_char`. Pass to `isspace()` and friends as `c as c_uchar as c_int`.
- `int128` is 8-byte aligned in Postgres (`c.h` gives the typedef
  `pg_attribute_aligned(MAXIMUM_ALIGNOF)`), but the bindings' `int128`/`INT128` is
  Rust's `i128`, which needs 16, and `palloc` guarantees only 8. An `INT128` local
  or by-value argument is fine. A Rust struct that mirrors a C struct with an
  `int128` field is `#[repr(C, packed(8))]`, which gives the C's layout exactly
  (`Int128AggState` in `numeric.rs`); its `int128` fields are copied by value or
  passed as `&raw mut` to the `common/int128.rs` twins, never borrowed (the
  compiler rejects the borrow). A twin that takes `*mut INT128` or
  `*const INT128` reads and writes it with `read_unaligned`/`write_unaligned`.

### Floating point

- Keep the C's order of operations and write each int/double conversion as `as`,
  where C applies it.
- `<math.h>` functions are called from `pg_sys::libc`, never replaced by `f64`
  methods.
- Write `a * b + c` as it stands. The C is built with `-ffp-contract=off`
  (`port/tools/pg-configure.sh`), so the compiler does not fuse it into one
  multiply-add, and Rust never does. Call `fma()` only where the C source does.
- `(int) d` is `d as c_int`. It agrees with C wherever C defines the result. Out of
  range or NaN, C is undefined and Rust saturates (NaN gives 0). What compiled C
  does in practice differs by CPU: arm64 saturates like Rust, x86-64 yields
  `INT_MIN`. Where an out-of-range value can really reach the conversion, use
  `pg_sys::cconv::double_to_int_as_c`, which gives the compiled C's result on each
  CPU, and say so in the port's report. Where the code before the conversion
  keeps the value in range (a range test, as in `dtoi4`), a plain `as` is right;
  say in a comment what keeps it in range.
- A C `bool` field of a WAL record, a page or a file is read as a Rust `bool`,
  as the redo code does (`isCatalogRel` in `nbtxlog.rs`, `transactional` in
  `decode.rs`). Every writer stores 0 or 1 and a record is covered by its CRC;
  a byte other than 0 or 1 is undefined in the C as well, where the compiler
  loads a `_Bool` on the same assumption.
- A field that the C reads in place from bytes of WAL, a page or a file is
  read with a plain `(*p).f` only where every input that reaches the read
  leaves `p` aligned for it: a page header at the start of a `palloc`ed page
  buffer, a record header in `readRecordBuf`, a decoded record's own
  `header`. Where the offset comes from the data or from a caller, the C's
  load can be misaligned (`XLogDecodeNextRecord` reads `xl_tot_len`, and
  `ValidXLogRecordHeader` the rest of the header, at whatever page offset
  `XLogBeginRead` was given). arm64 and x86-64 perform such a load, and the
  cassert profile traps on it in Rust. Such a field is read with
  `(&raw const (*p).f).read_unaligned()`, and a whole struct (the C's
  `x = *p`) with `p.read_unaligned()`, never through a reference, under a
  comment naming the input that misaligns it. Where the C copies with
  `memcpy` (`COPY_HEADER_FIELD` in `DecodeXLogRecord`), so does the port. The
  bytes read are the C's, including any the C reads past the end of its
  buffer.

## 6. Memory

- Backend crates are `#![no_std]` and do not link `alloc`. There is no `Box`, `Vec`
  or `String`. Memory comes from `palloc` and the memory-context functions.
- No type with a destructor (`Drop`) anywhere in backend code. See section 7.
- Take the address of a field with `&raw mut (*p).field`, not `&mut`. References
  assert aliasing guarantees the C never promised.

## 7. Errors

- `ereport(ERROR, ...)` leaves by `longjmp`. Jumping over a Rust frame is defined
  only if that frame has nothing to drop. Section 6 guarantees that.
- Use the macros in `pg_sys`: `ereport!`, `elog!`, `errsave!`, `ereturn!`, and
  `errmsg!`, `errdetail!`, `errhint!` and the rest for anything taking a format.
  The C's extra parentheses around the auxiliary calls are dropped.
- Format strings are checked against their arguments at compile time, including
  signedness. Add the cast the C leaves implicit. `"%" PRId64` becomes `%lld` with an
  `i64`; `"%" PRIu64` becomes `%llu` with a `u64`.
- Message text, SQLSTATE, detail, hint and context are byte-for-byte the C's.
- Every function that reports an error starts with `pg_func!(c_function_name);`. It
  supplies what C gets from `__func__`.
- `ereport!(ERROR, ...)`, `FATAL` and `PANIC` have type `!` when the level is written
  as that bare word.
- A computed level (`ereport(c ? FATAL : DEBUG2, ...)`,
  `elog(ignore ? WARNING : PANIC, ...)`) is written as the same choice in
  the level position: `ereport!(if c { FATAL } else { DEBUG2 }, ...)`. The
  macro then has type `()` and ends with `if level >= ERROR {
  pg_unreachable() }`. That statement is never reached, since `errstart()`
  only raises a level and `errfinish()` does not return at ERROR or above.
  Keep the code the C has after the report.
- No panics. No `unwrap()`, `expect()`, or indexing with an unchecked value. A panic
  aborts the process and the postmaster restarts the cluster. `Assert(x)` is
  `Assert!(x)`, which follows the C build's `USE_ASSERT_CHECKING`.
- A C statement after `elog(ERROR)` that exists only to satisfy the C
  compiler (`return SpGistErrorOffsetNumber;` in `spgscan.c`) is kept at
  its place, under `#[allow(unreachable_code)]`, or quoted in a comment at
  its place (`/* return NULL; keep compiler quiet */`).
- The C library's `assert(x)` (`<assert.h>`, lower case) is a different check: it
  is compiled in whenever NDEBUG is not defined, which is every Meson build of
  Postgres. Import it by name, `use pg_sys::libc::assert;`, which shadows Rust's
  panicking `assert!`, and give the function a `pg_func!` line.

### `PG_TRY`, `PG_CATCH`, `PG_FINALLY`

`PG_TRY` is built on `sigsetjmp()`, a function that returns twice, and Rust
cannot call such a function safely. So the `sigsetjmp()` stays in C, in
`pg_rust_try()` (`src/pg_sys/pg_rust_try.c`), and the body of the TRY block
becomes a Rust closure that it calls. An error in the body jumps back into that
C function, which returns to the Rust code as an ordinary call. The handler or
cleanup code stays inline in the ported function. The twins are in
`src/pg_sys/include/utils/elog.rs`.

```c
PG_TRY();
{
    body;
}
PG_CATCH();
{
    handler;
}
PG_END_TRY();
```
```rust
let mut pg_try = PG_TRY(|| {
    body;
});
if PG_CATCH(&mut pg_try) {
    handler;
}
PG_END_TRY(pg_try);
```
and with `PG_FINALLY`:
```c
PG_TRY();
{
    body;
}
PG_FINALLY();
{
    cleanup;
}
PG_END_TRY();
```
```rust
let mut pg_try = PG_TRY(|| {
    body;
});
PG_FINALLY(&mut pg_try);
{
    cleanup;
}
PG_END_TRY(pg_try);
```

- The C's `PG_TRY(2)` (a suffix for nested blocks) is a second variable,
  `pg_try2`. A block nested in the body is a `PG_TRY` inside the closure; one
  nested in a handler or in cleanup code is written inline there.
- `PG_CATCH(&mut pg_try)` is the whole condition of its `if`, never part of a
  larger one: it must be called on both paths.
- Every `PG_TRY` is followed by exactly one `PG_CATCH` or `PG_FINALLY`, and then
  `PG_END_TRY`, in the same block, as in the C. These have the C macros' effect
  on `PG_exception_stack` and `error_context_stack` on every path, and
  `PG_END_TRY` re-throws after a `PG_FINALLY` if the body raised.
- The handler calls what the C calls: `PG_RE_THROW()` (type `!`),
  `CopyErrorData()`, `FlushErrorState()`, `FreeErrorData()`, `ReThrowError()`:
  ```rust
  if PG_CATCH(&mut pg_try) {
      MemoryContextSwitchTo(oldcontext);
      edata = CopyErrorData();
      FlushErrorState();
      ...
  }
  ```
- An error raised in the body reports the enclosing function's name: the
  `pg_func!` at the top of the function covers the closure.
- Forbidden in the body, as in the C: `return`, `?`, and `break` or `continue`
  to a loop outside it. In a closure a `return` still compiles, and would quietly
  end the body as if it had finished. Never write one.
- The closure captures the function's locals by reference; the handler, the
  cleanup code and the code after `PG_END_TRY` use them as usual. The C has to
  declare `volatile` a local that the body changes and that is read after an
  error; in Rust such a local is an ordinary `let mut`, with no volatile
  access. That is correct only under the three conditions below, and they
  apply to every local the body writes, whether or not the C marks it
  `volatile` (the C is not always marked correctly):
  - It is declared with an initializer. A closure cannot capture an
    uninitialized local, so a C local first assigned in the body gets the zero
    value of section 2.
  - The closure is never a `move` closure. A `move` closure writes to its own
    copies of the locals, and the handler sees the old values.
  - Inside the body, no `&mut` to the local, or to any part of it, reaches a
    Rust function or method. That covers `&mut x`, `&mut x.field` and
    `&mut x[i]` as arguments, and also what is not written out: calling a
    method that takes `&mut self` on it. Use `&raw mut x` (as section 6 says
    anyway) and write through the pointer. A `&mut` parameter lets LLVM assume
    that nothing the callee calls can see the local, so it may keep the value
    in a register across a call that raises, or drop a store, and the handler
    then reads a stale value. Passing `&raw mut x` to a C function is fine.

  The reason the plain capture is safe is in `pg_try_body()` in `elog.rs`: the
  closure is called through a pointer, so LLVM must assume any C function the
  body calls can read and write what it captured, and every store the body
  itself makes reaches memory before the next call. This was checked in the
  generated code and in a backend by the author and again by a reviewer;
  calling the closure by value, a `move` closure, and a `&mut self` method
  each lost stores.
- `port/tools/try-audit.py` (part of the gate) rejects what compiles but is
  wrong: a block with no `PG_END_TRY` (after `PG_FINALLY` that would swallow
  the error), a `move` closure, a `return` in the body, and any spelling other
  than the one above. It cannot see a `&mut` handed to a function in the body;
  the reviewer checks that.
- `PG_ENSURE_ERROR_CLEANUP` (`storage/ipc.h`) has a twin built on these, in
  `src/pg_sys/include/storage/ipc.rs`: a function taking the body closure. It
  is `before_shmem_exit(f, arg)`; a `PG_TRY` whose body ends with
  `cancel_before_shmem_exit(f, arg)`; a `PG_CATCH` that calls
  `cancel_before_shmem_exit(f, arg)`, `f(0, arg)` and `PG_RE_THROW()`; and
  `PG_END_TRY`. The body closure is under the same conditions as a `PG_TRY`
  body.
- None of this exists after phase F (PLAN.md), when errors become Rust
  unwinding and a TRY block becomes `catch_unwind`.

### The `sigsetjmp()` block at the bottom of the exception stack

Most postmaster children's main functions (`postgres.c`, `walwriter.c`,
`bgwriter.c`, `checkpointer.c`, `autovacuum.c` twice, `bgworker.c`,
`walsummarizer.c`, `slotsync.c`, `method_worker.c`) do not use `PG_TRY` for
their error handler. Neither does `pgarch.c`'s `pgarch_archiveXlog()`. They
call `sigsetjmp(local_sigjmp_buf, 1)` themselves and point `PG_exception_stack`
at their own buffer, so that an error raised during error recovery still has a
handler.

As for `PG_TRY`, the `sigsetjmp()` stays in C. `pg_rust_sigsetjmp_block()` and
`pg_rust_sigsetjmp_if_else()` in `src/pg_sys/pg_rust_try.c` hold the buffer.
The recovery code, and the code that runs under the handler, become two
closures. The twins are `sigsetjmp_block()` and `sigsetjmp_if_else()` in
`src/pg_sys/include/utils/elog.rs`.

```c
sigjmp_buf	local_sigjmp_buf;
...
if (sigsetjmp(local_sigjmp_buf, 1) != 0)
{
    recovery;
}

/* We can now handle ereport(ERROR) */
PG_exception_stack = &local_sigjmp_buf;
rest of the function;
}
```
```rust
/* sigjmp_buf local_sigjmp_buf: in sigsetjmp_block() */
...
sigsetjmp_block(
    || {
        recovery;
    },
    || {
        /* We can now handle ereport(ERROR) */
        /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_block's) */
        rest of the function;
    },
);
}
```

and the if/else form (`pgarch.c`), whose recovery does not go back to the code
it interrupted:

```c
if (sigsetjmp(local_sigjmp_buf, 1) != 0)
{
    recovery;
}
else
{
    PG_exception_stack = &local_sigjmp_buf;
    body;
}
code after;
```
```rust
sigsetjmp_if_else(
    || {
        recovery;
    },
    || {
        /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_if_else's) */
        body;
    },
);
code after;
```

**What the twins do on each path is what the C does.**

- First pass: `sigsetjmp(…, 1)` saves the signal mask in force at the call
  (`PG_TRY` passes 0), and the recovery closure is not called.
  `PG_exception_stack` is set to the C function's buffer, and the second
  closure is called.
- Every error raised while `PG_exception_stack` points there, in the second
  closure or in the recovery code itself, comes back with the saved mask and
  calls the recovery closure from its top.
- With `sigsetjmp_block`, when recovery returns, `PG_exception_stack` is set
  again and the rest is called again from its top. The C re-executes the
  statements after the `if` in the same way.
- With `sigsetjmp_if_else`, the twin returns after recovery instead.
- Neither twin touches `error_context_stack`, `InterruptHoldoffCount` or
  anything else. The recovery code resets them by hand, as in C.

**Shape.**

- The code before the `if` stays before the call, in the enclosing function.
- With `sigsetjmp_block`, every statement after the `if` block, to the end of
  the function, is in the second closure. The call is the last statement of the
  function's body: not of an `if`, a loop or another closure.
  - When the rest returns, `PG_exception_stack` points into the C helper's
    frame, which is gone, and the enclosing function returns at once. The C
    function likewise returns with `PG_exception_stack` pointing at its own
    dead buffer.
  - These functions are `pg_noreturn` in the headers. Their bindings return
    `()`, and the port declares them so.
- With `sigsetjmp_if_else`, the first closure is the `if` block, and the second
  is the `else` block without its first statement. The code after the if/else
  stays after the call.
  - Both blocks must point `PG_exception_stack` elsewhere before they end, as
    `pgarch.c`'s do. The buffer ends with the call, where the C's lives until
    its function returns.
- The comment and the assignment `PG_exception_stack = &local_sigjmp_buf;` stay
  at the top of the second closure, as comments.
- Forbidden in either closure, as in a `PG_TRY` body: `return`, `?`, `break` or
  `continue` to a loop outside it, and `move`. The recovery code may end in
  `proc_exit()`, or raise again; it then runs again from its top, as in C.
- `pg_rust_sigsetjmp_block()`, `pg_rust_sigsetjmp_if_else()` and
  `pg_rust_try()` are never called directly. The twins are called only by their
  own names, never through `use … as`.

**Locals.**

1. Every local the C declares before the `if` is declared in the enclosing
   function, where the C declares it (section 2), with an initializer: the zero
   value where the C has none. A local the C declares in the code after the
   block is declared at the same place inside the second closure. A local of
   the enclosing function that the rest changes therefore keeps, on the next
   pass, the last value stored to it.
2. The three conditions of `PG_TRY` apply to every local that either closure
   writes, whether or not the C marks it `volatile`:
   - It has an initializer.
   - Neither closure is a `move` closure.
   - Inside either closure, no `&mut` to the local, or to any part of it,
     reaches a Rust function or method. That includes the implicit `&mut self`
     of a method call.
3. A local that both closures use, and that either of them writes, is reached
   in both through one raw pointer, taken in the enclosing function before the
   call: `let x_p = &raw mut x;` (`x.as_mut_ptr()` for a `MaybeUninit`).
   - Every use inside either closure is `*x_p`, `(*x_p).field` or `&raw mut
     (*x_p).field`. No reference is made from it.
   - The enclosing function does not use `x` itself from the taking of `x_p` to
     the end of the call. After a `sigsetjmp_if_else` it reads `x` directly.
   - Never a `Cell`, never a `&mut` made by hand. The compiler rejects a plain
     capture of such a local in both closures, so the only choice left is
     between this form and a wrong one.
   - Examples: `postgres.c`'s `idle_in_transaction_timeout_enabled` and
     `idle_session_timeout_enabled`; `method_worker.c`'s `error_ioh` and
     `error_errno`; `bgwriter.c`'s `wb_context`; `pgarch.c`'s `ret`.
4. A local whose address the enclosing function hands to C before the call,
   where C can reach it during the call, is used inside the closures only
   through that same raw pointer, as in 3, even if only one closure uses it.
   The example is `method_worker.c`'s `errcallback`, pushed onto
   `error_context_stack` before the block, whose `.arg` the rest writes while
   error reporting may read it.
5. A local that the closures only read, written only before the call, is
   captured plainly, by one closure or by both: `walwriter.c`'s
   `walwriter_context`, `pgarch.c`'s `oldcontext`.
6. Non-`volatile` C locals carried across a jump have no defined C value, and
   the port reports what the oracle gives. This covers C locals that the rest
   writes and reads again on a later pass, such as `walsummarizer.c`'s
   `switch_lsn`, `num_descendant_tlis` and `descendant_tlis`.
   - Their value after the jump is indeterminate in C. The Rust gives the last
     value stored.
   - Compiled C gives the last value stored if the compiler kept the variable
     in memory; GCC does that for every variable live across a `sigsetjmp`.
   - If the compiler kept it in a callee-saved register, the jump restores the
     value it had at the `sigsetjmp`, and clang at -O2 can do that.
   - The porter disassembles the oracle's function for each such local and says
     in the report which value 19.0 gives on macOS. Where that differs from the
     Rust, the difference goes in the ledger notes and in `port/HANDOFF.md`, as
     an item for `compat/EXEMPTIONS.md`.
   - Do not "fix" it by resetting the local in the recovery code: that would
     differ from a GCC-built 19.0.

**Why this is sound, and what it relies on.**

- **Every jump into the helper's buffer starts inside a call to C**, made from
  one of the closures directly or through Rust callees: `ereport`, `elog`,
  `pg_re_throw`.
  - No signal handler raises an error in the middle of Rust code.
  - The only handler that raises, `FloatExceptionHandler` on SIGFPE, fires on a
    trapping instruction, and Rust integer arithmetic never traps: division by
    zero and division overflow are checked and panic. So it can fire only
    inside a C callee.
- **Stores reach memory before every call.** Each closure is called by the C
  helper through a pointer to it (`pg_try_body()`). The captured references are
  therefore loaded from an object C can reach, and LLVM must assume that every
  C function a closure calls may read and write each captured local, and each
  local reached through a captured raw pointer.
  - Every store a closure makes itself reaches memory before its next call.
    Every read after a call is reloaded.
  - Conditions 2 to 4 keep it that way. A `&mut` parameter, a `move` copy, or a
    reference that C does not know about would each let LLVM keep a value in a
    register across a call that raises.
- **An abandoned activation is treated as returned.** A jump out of a closure
  abandons its activation, and those of the Rust functions it called, as if
  they had returned at the call that raised.
  - They hold nothing with a destructor (section 6), and every reborrow they
    made ends with them.
  - The closure objects and the locals live in the enclosing function's frame.
    That frame is the helper's caller, and a jump to the helper never abandons
    it.
  - The next call of a closure reborrows from the same pointer as the first.
- **The helper itself is safe across the jump.**
  - Its parameters are not changed after `sigsetjmp()`, so their values after
    the jump are determinate (C11 7.13.2.1).
  - It is `pg_noinline`, and there is no LTO between C and Rust (section 3).
  - Its last call is never a tail call, because the buffer's address escapes
    into `PG_exception_stack`.
  - The Rust caller sees an ordinary call that returns at most once. It never
    returns after `proc_exit()`, or after a jump to a handler further out,
    which abandons the caller's frame as a jump out of a `PG_TRY` body does.

**`port/tools/try-audit.py` rejects:**

- any spelling other than the above;
- a `move` closure;
- a `return` in either closure;
- a `sigsetjmp_block` that is not the last statement of its function's body;
- any direct use of the C halves;
- a twin named other than in a call.

It cannot see the locals, or whether the if/else blocks reset
`PG_exception_stack`. The reviewer checks both, site by site.

### A `sigsetjmp()` into a buffer the caller owns

`pg_get_line_append()` (`src/common/pg_get_line.c`) calls
`sigsetjmp(*((sigjmp_buf *) prompt_ctx->jmpbuf), 1)` into its caller's
`PromptInterruptContext` buffer, which the caller's SIGINT handler
`siglongjmp()`s to while `*(prompt_ctx->enabled)` is true, and then runs
its read loop in the same frame. Not an error, and not
`PG_exception_stack`. The `sigsetjmp()` stays in C, in
`pg_rust_sigsetjmp_into()` (`src/pg_sys/pg_rust_try.c`); the twin is
`sigsetjmp_into(buffer, || { body })` in `include/utils/elog.rs`, which
runs `body` with the buffer set and is true when control came back
through it:

```rust
if sigsetjmp_into((*prompt_ctx).jmpbuf, || {
    got_newline = read_loop(stream, buf, prompt_ctx, orig_len);
}) {
    what the C does after the jump
}
```

The closure is under the conditions of a `PG_TRY` body (no `move`, no
`return`, no `&mut` to a captured local handed to a Rust function in
it), and `try-audit.py` checks the spelling. Where the C runs the same
code with and without the `sigsetjmp()` (`prompt_ctx` may be NULL), that
code becomes one private function that both paths call, so it is
written once. The handler jumps only while the body has `*enabled` set:
during its `fgets()` call and, as in C, in the few instructions on either
side of it, between the store of `true` and the call and between the
call's return and the store of `false`. Those instructions are Rust, not
a C call; a jump there abandons the closure as a jump out of `fgets()`
does, and nothing they write is read after the jump. The result must be
the condition of an `if`, as above; `try-audit.py` rejects any other use.

## 8. Control flow

- `switch` becomes `match`. A fall-through case becomes an or-pattern or duplicated
  code; say which in a comment if it is not obvious.
- `while (n-- > 0)` becomes `while n > 0 { n -= 1; ... }` only if `n` is not read
  after the loop. Say so in a comment.
- `for (init; cond; step)` becomes `init; while cond { ...; step; }`, with the step
  repeated before every `continue`.
- `goto label` backwards to retry becomes a labelled `loop` with `continue 'label`
  where the C jumps and a `break` at the end of the body. Calls keep their order.
- `goto label` forwards (to shared exit code: `failed:`, `out_locked:`,
  `out_unlocked:` in `heap_lock_tuple`) becomes a labelled block that ends
  where the C's label stands, with `break 'label` at each `goto`; labels
  that follow one another nest, the first label innermost, so that the code
  after each label runs for every path that reaches it, fall-through
  included. Every statement and call stays at its place. A flag that skips
  code is the weaker form (it was used once, in `heapgettup`).
- `#ifdef USE_ASSERT_CHECKING` becomes `if ASSERT_CHECKING { ... }`. The
  exception is a block that names something the headers declare only in
  assert-enabled builds (`verify_compact_attribute`): the name does not exist
  in the other build's bindings, so the block goes under
  `#[cfg(USE_ASSERT_CHECKING)]`, which is one of the `CONFIG_CFGS`. Where a
  header gives a function an empty inline body for builds without assertions
  (`AssertCouldGetRelation`), the twin is that empty function under
  `#[cfg(not(USE_ASSERT_CHECKING))]`, and callers call it unconditionally, as
  the C does.
- Code under a developer-only `#ifdef` that no supported build defines
  (`ILIST_DEBUG`, `PAIRINGHEAP_DEBUG`) is ported under a `#[cfg(NAME)]` of the same
  name, registered in the root `Cargo.toml`. Compile it once with
  `RUSTFLAGS="--cfg NAME"` before committing.
  Code under such an `#ifdef` that does not compile in the C either (it
  names a field or function 19.0 no longer has, as `pages_removed` in the
  `NOT_USED` block of `spgvacuum.c`) is quoted in a comment at its place,
  with a sentence saying why, instead of being put under a cfg.
- Computed goto. Where the C has two configurations, one of them built on
  `goto *address` (`execExprInterp.c` under `EEO_USE_COMPUTED_GOTO`), the
  Rust is the other configuration, exactly as the C preprocesses with the
  macro undefined: there the interpreter is a `match` on the opcode inside
  a loop, the opcodes stay enum values, and the code that exists only to
  build or search the table of label addresses is not ported. Quote both
  branches of the C's macros in a comment and say which one the Rust is.
  Results are the same in both configurations; nobody has measured the
  speed.

## 9. Things that must be the C's, bit for bit

Each of these has an obvious Rust substitute that produces different observable
behaviour. Do not use the substitute.

| Area | Rule |
|---|---|
| libc functions | If the C calls `isspace`, `strtod`, `strcoll`, the port calls the same function (declared in `pg_sys::libc`). `u8::is_ascii_whitespace` does not count vertical tab. |
| Sorting | `qsort` and `sort_template.h`, ported exactly. Never `slice::sort`. Order of equal elements is visible in query results. |
| Hashing | Bit-identical. Hash values are stored in indexes and decide hash partitions. |
| Formatting numbers | `src/port/snprintf.c` and the shortest-float code in `src/common`. Never `format!` or `core::fmt` for anything a client can see. |
| Text | Bytes in the server encoding. Never `str` or `String` for user data. |
| Random numbers, time zones, regex | The in-tree implementations. No crates. |
| Padding | Zero what the C zeroes before bytes reach a page or WAL record. Where the C registers a struct it left uninitialized on its stack, so that padding bytes inside the registered length reach the WAL record with whatever the stack held, the port zeroes the struct (`let mut x: T = core::mem::zeroed(); /* uninitialized in the C; zeroed so its padding is deterministic */`, or `MaybeUninit::zeroed()`) and fills it field by field as the C does. That is not a difference: the C's bytes are indeterminate and nothing reads them. The porter lists each such record with its padding bytes, a side-by-side test masks them, and the reviewer checks the positions against the struct layout and that every other registered byte is assigned. |
| `memcmp`, `strcmp` | Call the libc function, as the C does. Only the sign of the result is defined; do not normalize it to -1/0/1 and do not rely on its magnitude. |
| Allocation sizes | Compute the size in the type the C does, wraparound included. A wrapped size is rejected by `palloc` with a message that contains the number. |

## 10. Before porting a file

Look the file up in `port/ledger.tsv`. Low line or branch coverage means the
upstream tests will not notice much, so read the port against the C with extra
care and say so in the ledger's notes column.

Stronger pre-port checks (bug injection with `port/tools/mutate.py`, new tests
for uncovered branches) are deferred; see PLAN.md, section 5.

## 11. Before committing a port

1. `cargo fmt --all --check` and `cargo clippy --workspace` are clean.
2. `port/tests/pg_sys-checks.sh` passes, if the checking macros of `pg_sys`
   were touched (`printf.rs`, the `ereport!`/`elog!` family in `elog.rs`,
   `pg_check_decl!`, `pg_func!`): the script tests that those macros still
   reject what they must, and nothing else. A port that only adds twins,
   headers or allowlist entries does not need it. It takes a quarter of an
   hour or more when several agents share the machine, so a porter runs it
   in the foreground or not at all; the integrator runs it for each batch
   that changed those files.
3. `port/tools/pg-test.sh build` passes with the same counts as the oracle baseline
   in `port/BASELINE.md`.
4. `compat/run-regress.sh` reports the recordings identical.
5. `port/docker/test.sh` passes on Linux.
6. `port/tools/ledger.py` has been run and the ledger shows the file as `ported`.

## 12. Loadable modules

A C file that the build links into a loadable module rather than into
`postgres` (the conversion procedures, `plpgsql`, `pgoutput`, `pgrepack`,
`libpqwalreceiver`, `dict_snowball`: `port/DECISIONS.md`, decision 5) is
ported into a crate of its own per module, which Meson links into the same
`shared_module`, under the same name and installed in the same place. The
server must not be able to tell the module from the C one. Written from
the first twelve, the conversion procedures (`utf8_and_*`,
`latin2_and_win1250`).

**The crate.** In the module's directory, next to the C it replaces:

- `Cargo.toml`: package `mod_<module>`, `crate-type = ["staticlib"]`,
  `path = "crate.rs"`, `[dependencies] pg_sys.workspace = true` and
  nothing else of the backend; listed in the root `Cargo.toml`.
- `crate.rs`: `#![no_std]`, `pg_sys::pg_panic_handler!();` (a static
  library must have its own panic handler; the body is
  `pg_sys::panic::rust_panic()`, the server's own, which holds no state),
  and `pub mod <file>;` for each ported file.
- `exports.txt`: the symbols the module exports, one per line with a
  number (`src/tools/gen_export.pl` format, as libpq's; no blank lines,
  `gen_export.pl` rejects them), exactly the C
  module's: `nm -gU` of the 19.0 module on macOS, `nm -D --defined-only`
  on Linux. For a C module that is `Pg_magic_func`, each function of a
  `PG_FUNCTION_INFO_V1` and its `pg_finfo_` function, `_PG_init` or
  `_PG_output_plugin_init` where the C defines it, and every function the
  module's header declares `PGDLLEXPORT` (`plpgsql.h`). Everything else is
  hidden, as `-fvisibility=hidden` hides it in the C; a `#[no_mangle]`
  function that is not in the list is local to the module, like a C
  function without `PGDLLEXPORT`.
- `build.rs` only where the module needs generated Rust (the conversion
  maps, below).

**The ported file.** As any other, plus:

- `PG_MODULE_MAGIC_EXT!(.name = c"<module>", .version = PG_VERSION);` at
  the C's place (twin in `include/fmgr.rs`). It defines `Pg_magic_func`
  returning a static `Pg_magic_struct` with the C's bytes.
- `PG_FUNCTION_INFO_V1!(f);` at the C's place for each SQL-callable
  function: it checks that `f` has the type `PG_FUNCTION_ARGS` gives and
  exports `pg_finfo_f`, whose record is `{ 1 }`. The function itself is
  `#[unsafe(no_mangle)] pub unsafe extern "C" fn f(fcinfo:
  FunctionCallInfo) -> Datum`. No header declares it, so there is no
  `pg_check_decl!` for it.
- A `static const` object whose type holds pointers (a radix tree, the
  magic block, a table of function pointers) is a
  `static X: StaticConst<T> = StaticConst(T { ... })` (`include/c.rs`),
  its address `&raw const X.0`.
- Code the module calls in the server (`LocalToUtf`, `elog`, `palloc`)
  is declared by `pg_sys` and stays undefined in the module,
  to be resolved against `postgres` when it is loaded, exactly as the C
  module's calls are. No state of the server is compiled into a module;
  copies of `pg_sys` twins can be, as a header's inline functions are
  into each C file.

**What a module may need from outside.** Its undefined symbols are the C
module's, each bound to the same library (`nm -m`: `from executable`,
`from libpq`), and nothing more than the panic path's symbols listed
under "The Rust runtime in a module". In particular, none that only this
tree's `postgres` defines: `rust_eh_personality`, `rust_begin_unwind`,
`_Unwind_*`, `__rust_*`, a mangled Rust name, or a shim the C module does
not call. A module must load into a 19.0 server. If `core` code the
module keeps references `rust_eh_personality`, the crate defines it as
`src/backend/crate.rs` does (the export list hides it). On Linux, a Rust
module may have `NEEDED libc.so.6` and a versioned `__cxa_finalize` where
the C module has none (`port/DECISIONS.md`, 5); any other extra `NEEDED`
entry or versioned symbol is a finding.

**The Rust runtime in a module.** The checks stay on in every module
crate (no `[profile.cassert.package.mod_*]` section): a module keeps its
own copy of whatever of Rust's runtime its code reaches (`core`'s panic
functions, which bounds, overflow, null and alignment checks call;
`pg_sys::panic::rust_panic` and the panic handler; compiler-rt helpers),
and none of it is resolved against `postgres`. On macOS every module's
static library is passed a second time as `-Wl,-force_load,<archive>`
(`rust_mod_load_fmt` in `src/backend/meson.build`, applied in the
`pg_rust_mod_args` loop and, for a module with its own cargo target, in
its `meson.build`): ld64 otherwise binds a symbol that the
`-bundle_loader` exports to `postgres` instead of loading the archive
member that defines it, whatever the order of the two on the line;
force-loaded members are objects of the link, whose definitions always
win, and `-dead_strip` then drops whatever no export reaches. On Linux
nothing is added: `postgres` is not on the link line and GNU ld takes the
archive's members. Every module crate's `crate.rs` defines
`rust_eh_personality` as `src/backend/crate.rs` does, next to
`pg_sys::pg_panic_handler!();` (the `core` code a module keeps refers to
it; `exports.txt` never lists it; unreferenced, it is dead-stripped). A
module whose Rust uses `PG_TRY`, `sigsetjmp_block` or `sigsetjmp_if_else`
adds `rust_mod_try_sources` (`src/pg_sys/pg_rust_try.c`) to its C
sources, since 19.0's `postgres` has no `pg_rust_try`. A module's
undefined symbols are then the C module's plus at most what the panic
path needs: `write_stderr` (exported by 19.0's `postgres`) and the C
library's `getpid`, `abort`, and `bzero` (macOS) or `memset`; never a
mangled Rust name, `rust_eh_personality`, `rust_begin_unwind`,
`_Unwind_*` or `pg_rust_*`. `port/tools/module-symbols.sh` (run by the
gate) fails on anything else, and on a symbol that the 19.0 module takes
from `postgres` and the Rust module does not. Accepted cost: on arm64
macOS ld64 keeps compiler-rt's outline-atomic helpers (`lse_*.o`, about
100 hidden, unreferenced functions, and the flag
`__aarch64_have_lse_atomics`, which nothing initialises and nothing in a
module reads). A panic in module code reports exactly as one in the
server (same function body, through the server's `write_stderr`, then
`abort()`). Section 5's rules on plain operators apply to module crates
as to the backend.

**A module's own header.** A header that belongs to the module
(`plpgsql.h`, and the generated `pl_gram.h`) is bound by the module
crate's own build script, with `pg_sys`'s clang arguments (handed over
through cargo's `links` metadata) and everything under `src/include`
blocklisted, so that a server type is `pg_sys`'s one type. Its twins live
in the module crate, in a file named after the header. Where the header
defines `TEXTDOMAIN`, the crate has its own `ereport!`, `elog!`,
`errsave!`, `ereturn!`, `errcontext!` and `GUC_check_err*!` (the bodies of
`pg_sys`'s with the module's domain), and no file of the module takes
those from `pg_sys`; `_(x)` is `dgettext(TEXTDOMAIN.as_ptr(), x)`. Both
globs in scope make a name that both crates have (`yytokentype`,
`YYSTYPE`, `TEXTDOMAIN`) an ambiguity error: import such a name
explicitly from the module crate.

**What a module may export.** Exactly the 19.0 module's exports, as
`exports.txt`, written from `nm` of the module under `.oracle/install`,
never from reading the C. Never a symbol that `postgres` also defines: on
ELF the module's own calls would then go to the server's copy, and on
macOS to the module's. The link fails if `exports.txt` names a symbol the
module does not define. `port/tools/module-symbols.sh`, run by the gate,
compares the installed module with `exports.txt` and with the 19.0
module.

**State in a module.** A variable at file scope with external linkage
that C of the module references (`pl_gram.c`) is `#[unsafe(no_mangle)]
static mut` in the crate. One the C declares `static` is a plain `static
mut`. Neither is in `exports.txt` unless the 19.0 module exports it. A
function-local `static` in a `pg_sys` macro or twin expands into the
module crate, as a header's `static` does into each C file: list each in
the report. Nothing relies on `#[used]` or a constructor (on ELF `#[used]`
does not survive `--gc-sections`; on macOS it does): whatever must stay
is reached from an export. A callback the module registers with the
server and later cancels or compares (`before_shmem_exit` and
`cancel_before_shmem_exit`) is a function of the module crate, never of
`pg_sys`.

**Swap test, both ways.** The Rust-built module loaded by a 19.0 server,
and the 19.0 module loaded by this tree's server; each loads (the magic
block is checked) and does its work. This shows an undefined symbol that
only this tree defines.

**The build.** `src/backend/meson.build` lists every Rust module in
`rust_modules` (name: crate directory), defines one custom target,
`rostgres_modules`, that builds all their static libraries in one cargo
invocation for the modules under `src/backend`
(`port/tools/cargo-build.sh`; a module whose crate needs files generated
in its own directory, as plpgsql's needs `pl_gram.h`, has a cargo target
of its own in its `meson.build`, defined after those files, with
`depends: rostgres_rust_depends + [<generated targets>]`), and gives each module its
`shared_module` arguments in `pg_rust_mod_args[name]`: `pg_mod_args`, the
static library as `link_with`, and link arguments that

- make the export list from `exports.txt` (`gen_export_kwargs`,
  `export_fmt`),
- name each export with `-u` (macOS) or `--require-defined` (Linux),
  which pulls the module's own code out of the archive (ld64 would do it
  for the export list alone, GNU ld does not) and fails the link when
  `exports.txt` names a symbol the crate does not define,
- and dead-strip (`-dead_strip`, `--gc-sections`).

The archive holds the crate and, after it, all of `pg_sys`, `core` and
`compiler_builtins`; linked as an ordinary archive, only the members
reachable from the exports are taken, and dead-stripping then drops each
function and object that no export reaches. What remains of `pg_sys` and
`core` is what the module calls: functions and constant tables, never
mutable state (`pg_sys` defines no `static mut` and no `#[no_mangle]`
item; its `static mut` items are declarations of the server's variables,
which stay undefined in the module). The module's own `meson.build`
then has

```meson
backend_targets += shared_module('<module>', <C sources, if any>,
  kwargs: pg_rust_mod_args['<module>'],
)
```

with any argument of its own added to the dictionary (`'name_prefix':
'lib'`, `'dependencies': pg_rust_mod_args[n]['dependencies'] + [libpq]`,
`'include_directories'`). C that belongs to the module (generated code:
`pl_gram.c`, the Snowball stemmers) stays in its sources and is compiled
as before; the Rust and the C call each other by their symbols inside the
module, and the export list hides them as the C's
`-fvisibility=hidden` did.

**Checks for each module** (the porter's, and the reviewer's): the
exported symbols of the C-built and the Rust-built module are equal, name
for name; so are the undefined ones, each from the same library
(`nm -m` on macOS says `from executable`, `from libpq`); every symbol the
Rust module defines is listed in the report, with what it is; the bytes
of `Pg_magic_struct` and of each data object the C defines are the C's.
The integrator runs the module's tests after `meson install` (the
`setup` suite installs the modules into `tmp_install`).

**Generated tables.** The conversion maps
(`src/backend/utils/mb/Unicode/*.map`) are C initialisers written by
`UCS_to_*.pl` and stay the only source of the tables. A conversion
module's `build.rs` includes `src/backend/utils/mb/Unicode/map_to_rust.rs`
and calls `map_to_rust(&["<name>.map", ...])` with the maps the C
`#include`s; each becomes `OUT_DIR/<name>.rs`, included by the port at the
C's `#include`. Nothing generated is checked in. The translation keeps
every name and value, pads short initialisers with zeros as C does,
rejects anything it does not know, and leaves the range checks to the
Rust compiler; the twelve modules' tables were compared byte for byte
with the C compiler's.

## 13. Files that frontend programs also compile

The server links the Rust port of such a file; the C file stays in the
tree, unchanged, and is compiled only for the frontend programs and
libraries, which are C (`port/DECISIONS.md`, decision 3). They are the
files of `src/common` and `src/port` that the server compiles, the 22 of
`access/rmgrdesc`, `xlogreader.c`, `xlogstats.c` and
`src/timezone/localtime.c`. The files of those directories that the
server does not compile at all (`zic.c`, `fe_memutils.c`, `logging.c`,
`restricted_token.c`, `sprompt.c`: decision 4) are not ported, and
`land.py` refuses them.

**What is ported.** What the server compiles, and nothing else:

- The configuration is the server's: `FRONTEND` is not defined, and
  neither are the frontend variants' own definitions
  (`USE_PRIVATE_ENCODING_FUNCS` of `libpgcommon`, `JSONAPI_USE_PQEXPBUFFER`
  of `libpgcommon_shlib`). Of each `#ifdef FRONTEND` and `#ifndef
  FRONTEND`, only the server's side is ported. Where the C has a frontend
  arm (the `#else` of an `#ifndef FRONTEND`, an `#ifdef FRONTEND` block, a
  function that exists only under `FRONTEND`, the `postgres_fe.h` side of
  the includes), the Rust has this one line in its place, at its
  indentation:
  `// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).`
  An `#ifdef FRONTEND` in a header (`XLogStats`'s `startptr` and
  `endptr`) needs nothing: bindgen reads the headers as the server
  compiles them.
- The header comment's "Ported from" sentence says that the C file stays
  for the frontend programs (`percentrepl.rs`).
- Exported names are the C's, as everywhere, and no more: the Rust
  defines exactly the global symbols that the server's build of the C
  defines on that platform. A function that both sides call is one name;
  in the server it is the Rust, in a frontend program the C.
- A file that Meson compiles only on some platforms or configurations (the
  replacement functions of `replace_funcs_neg`, the CRC files of
  `replace_funcs_pos`, the three files of decision 14) is declared in its
  `crate.rs` under the `cfg` of the `pg_config.h` symbol that Meson tests
  (`#[cfg(not(HAVE_EXPLICIT_BZERO))]`, `#[cfg(USE_ARMV8_CRC32C)]`), with
  the symbol added to `CONFIG_CFGS` in `src/pg_sys/build.rs`, so that the
  crate compiles the Rust exactly where Meson compiled the C for the
  server. Its name in `pgport_sources_rust` and its line in
  `port/shared-c.tsv` are not conditional: Meson matches the list by name
  and ignores a name that it does not compile on this platform. The Rust
  is checked only on the platform that compiles it, so such a file is
  built and tested on that platform (decision 14: the Linux container).
- A file that a sub-library compiles with flags of its own gets their
  effect from the build, never written in by hand: `config_info.c`'s
  `VAL_*` strings through a file generated into the build directory (none
  exists yet; its porter adds it), and the `crc` sub-library's CPU flags
  (`cflags_crc`) as `#[target_feature(enable = "...")]` on that file's
  functions only. A file that includes a generated table (`keywords.c`:
  `kwlist_d.h`) takes it from the generator's Rust output
  (`gen_keywordlist.pl --rust`), as `pl_scanner.rs` does.

**Landing.** `port/tools/land.py --shared PATH.c`, once the `.rs` is
written:

- adds the file to the server's list of files it takes from Rust:
  `backend_sources_rust` in `src/backend/meson.build` for `src/backend`
  and `src/timezone`, `common_sources_rust` in `src/common/meson.build`,
  `pgport_sources_rust` in `src/port/meson.build`; one list per place,
  whichever list or sub-library of that place compiles the file. The
  frontend programs' own lists (`rmgr_desc_sources`, `xlogreader_sources`,
  `timezone_localtime_source`, the frontend variants of `libpgcommon` and
  `libpgport`) are not touched;
- adds `pub mod <name>;` to the directory's `crate.rs` (a `cfg` above it,
  where one is needed, is added by hand);
- adds the file, with the SHA-256 of the C file, to `port/shared-c.tsv`.

The C file is neither changed nor deleted. Without `--shared`, `land.py`
refuses a file that looks shared; with it, a file of `src/backend` or
`src/timezone` that does not.

**What the build checks.** `port/tools/shared-c-check.py` runs before
`postgres` is linked. It reads the listed files compiled once more as the
server compiles them, with each sub-library's own flags, into libraries
that nothing links (`postgres_rust_c`, `libpgcommon_srv_c`,
`libpgport_srv_c`), and fails the build when:

- Meson leaves out of the server a file that `port/shared-c.tsv` does not
  list;
- the Rust library does not define every global symbol that the server's
  build of a listed file defines;
- a C library that the server links on demand (`libpgcommon_srv`,
  `libpgport_srv`) still defines a symbol that the Rust defines: the
  linker would take the Rust and drop the C without a word;
- `be_common`, `be_pgport` or `be_access_rmgrdesc` defines an unmangled
  global symbol that no listed file's C defines in this build: an export
  the C does not have, or the Rust of a file that Meson does not compile
  on this platform.

A backend file left in `postgres_lib` beside its Rust is a duplicate
symbol at the link.

**Later changes to the C.** `port/tools/ledger.py` (and so the gate) fails
when a listed C file differs from its checksum, is gone, or has no `.rs`
next to it, and when a C file of `src/common` or `src/port` has a `.rs`
next to it but is not listed. An upstream change to a listed C file is
made to the Rust in the same commit, and the file's line in
`port/shared-c.tsv` gets the new checksum (`shasum -a 256 PATH.c` on
macOS, `sha256sum PATH.c` on Linux). The ledger counts a listed file with
its `.rs` as `ported`.

**To reverse** (decision 3): remove the file's name from the Meson list,
its `pub mod` line and its line of `port/shared-c.tsv`.

Once every file the server compiles from `src/common` (or `src/port`)
is Rust, Meson makes no `libpgcommon_srv` (`libpgport_srv`) at all: an
empty static library is an error on macOS. `common_srv` (`pgport_srv`)
is then an empty list, and the check above still compares the Rust with
the C built for it (`libpgcommon_srv_c`).

Twins of a private header of `src/common` or `src/port` that only that
directory's files include (`ryu_common.h`, `d2s_intrinsics.h`) are private
modules of the crate, listed after its `pub mod` lines.
