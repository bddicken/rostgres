#!/bin/sh
# Check that pg_sys's compile-time checks reject what they are meant to
# reject, and accept what they are meant to accept.
#
# These macros stand in for checks a C compiler does (format strings against
# their arguments, definitions against header declarations).  If one of them
# silently stopped checking, nothing else would notice.
#
# usage: port/tests/pg_sys-checks.sh [BUILD-DIR]     (default: build)
set -eu

top=$(cd "$(dirname "$0")/../.." && pwd)
build=${1:-$top/build}
case $build in /*) ;; *) build=$PWD/$build ;; esac

work=$(mktemp -d "${TMPDIR:-/tmp}/pg_sys-checks.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
cat >"$work/Cargo.toml" <<TOML
[package]
name = "pg_sys_checks"
version = "0.0.0"
edition = "2024"
[dependencies]
pg_sys = { path = "$top/src/pg_sys" }
[workspace]
[profile.dev]
panic = "abort"
TOML

failures=0

# check accept|reject NAME CODE
check() {
	want=$1; name=$2; code=$3
	{
		echo '#![no_std]'
		echo '#![allow(unsafe_op_in_unsafe_fn, non_snake_case, unused)]'
		echo 'use core::ffi::*;'
		echo 'use pg_sys::*;'
		echo "$code"
	} >"$work/src/lib.rs"
	if PG_SOURCE_DIR=$top PG_BUILD_DIR=$build \
		cargo check --quiet --offline --manifest-path "$work/Cargo.toml" \
		--target-dir "$work/target" >"$work/out" 2>&1; then
		got=accept
	else
		got=reject
	fi
	if [ "$got" = "$want" ]; then
		echo "ok      $name"
	else
		echo "FAILED  $name: expected $want, got $got"
		sed 's/^/        /' "$work/out" | head -20
		failures=$((failures + 1))
	fi
}

# Format strings
check accept "every conversion class" \
	'pub unsafe fn f(s: *const c_char, p: *mut c_void) { pg_func!(f); ereport!(WARNING, errcode(ERRCODE_WARNING), errmsg!("%s %d %u %lld %llu %zu %zd %f %p %c %5.2f %*d %%", s, 1 as c_int, 2 as c_uint, 3i64, 4u64, 5usize, 6isize, 7.0f64, p, 8 as c_int, 9.0f64, 3 as c_int, 4 as c_int)); }'
check accept "CStr for %s" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%s", c"x")); }'
check accept "%m takes no argument" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("could not open file: %m")); }'
check reject "int passed for %s" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%s", 1 as c_int)); }'
check reject "64-bit integer passed for %d" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%d", 1i64)); }'
check reject "int passed for %lld" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%lld", 1 as c_int)); }'
check reject "unsigned passed for %d" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%d", 1 as c_uint)); }'
check reject "u8 passed for %d" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%d", 1u8)); }'
check reject "too few arguments" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%s %d", c"x")); }'
check reject "too many arguments" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("x", c"x")); }'
check reject "missing argument for * width" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%*d", 1 as c_int)); }'
check reject "unknown conversion" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%y", 1 as c_int)); }'
check reject "positional argument" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%1$s", c"x")); }'
# What src/port/snprintf.c does not implement must not compile either.
check reject "space flag" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("% d", 1 as c_int)); }'
check reject "# flag" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%#x", 1 as c_uint)); }'
check reject "t length modifier" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%td", 1isize)); }'
check reject "%F conversion" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%F", 1.0f64)); }'
check reject "%a conversion" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("%a", 1.0f64)); }'
check reject "format ends inside a conversion" \
	'pub unsafe fn f() { pg_func!(f); ereport!(WARNING, errmsg!("100%")); }'

# Error macros
check reject "ereport without pg_func" \
	'pub unsafe fn f() { ereport!(WARNING, errmsg!("x")); }'
check accept "elog(ERROR) ends a function that returns a value" \
	'pub unsafe fn f() -> c_int { pg_func!(f); elog!(ERROR, "x %d", 1 as c_int) }'
check reject "elog(WARNING) does not" \
	'pub unsafe fn f() -> c_int { pg_func!(f); elog!(WARNING, "x") }'
check accept "ereturn" \
	'pub unsafe fn f(ctx: *mut Node) -> c_int { pg_func!(f); ereturn!(ctx, 0, errcode(ERRCODE_INVALID_TEXT_REPRESENTATION), errmsg!("x")); }'

# PG_TRY (the behaviour is tested in a backend; these check the spelling)
check accept "PG_TRY with PG_CATCH, nested PG_TRY with PG_FINALLY, ereport in the body" \
	'pub unsafe fn f() { pg_func!(f); let mut n: c_int = 0; let mut pg_try = PG_TRY(|| { let mut pg_try2 = PG_TRY(|| { n = 1; elog!(ERROR, "x"); }); PG_FINALLY(&mut pg_try2); { n += 1; } PG_END_TRY(pg_try2); }); if PG_CATCH(&mut pg_try) { FlushErrorState(); if n == 2 { PG_RE_THROW(); } } PG_END_TRY(pg_try); }'
check reject "PG_TRY whose result is dropped" \
	'#[deny(unused_must_use)] pub unsafe fn f() { PG_TRY(|| {}); }'
check reject "PG_END_TRY twice for one block" \
	'pub unsafe fn f() { let mut pg_try = PG_TRY(|| {}); if PG_CATCH(&mut pg_try) {} PG_END_TRY(pg_try); PG_END_TRY(pg_try); }'
check reject "PG_TRY body that yields a value" \
	'pub unsafe fn f() { let mut pg_try = PG_TRY(|| 1); if PG_CATCH(&mut pg_try) {} PG_END_TRY(pg_try); }'

# Definitions against header declarations
check accept "definition matches the header" \
	'#[unsafe(no_mangle)] pub unsafe extern "C" fn pairingheap_free(heap: *mut pairingheap) {} pg_check_decl!(pairingheap_free(_));'
check reject "wrong parameter type" \
	'#[unsafe(no_mangle)] pub unsafe extern "C" fn pairingheap_free(heap: *mut c_void) {} pg_check_decl!(pairingheap_free(_));'
check reject "wrong return type" \
	'#[unsafe(no_mangle)] pub unsafe extern "C" fn pairingheap_first(heap: *mut pairingheap) -> *mut c_void { core::ptr::null_mut() } pg_check_decl!(pairingheap_first(_));'
check reject "wrong number of parameters" \
	'#[unsafe(no_mangle)] pub unsafe extern "C" fn pairingheap_free(heap: *mut pairingheap, x: c_int) {} pg_check_decl!(pairingheap_free(_, _));'
check reject "not extern C" \
	'#[unsafe(no_mangle)] pub unsafe fn pairingheap_free(heap: *mut pairingheap) {} pg_check_decl!(pairingheap_free(_));'

# regex/regguts.h and regex/regcustom.h (include/regex/regguts.rs, regcustom.rs)
check accept "regex chr is pg_wchar, the bindings' pg_regex_chr is the same type" \
	'pub fn f(c: chr) -> pg_wchar { c } pub fn g(c: pg_regex_chr) -> chr { c } pub fn h(d: colordesc) -> chr { d.firstchr }'
check accept "UBITS, NINLINECDS and REG_MAX_COMPILE_SPACE are size_t" \
	'pub fn f() -> usize { UBITS + NINLINECDS + REG_MAX_COMPILE_SPACE }'
check reject "UBITS is not an int" \
	'pub fn f() -> c_int { UBITS }'
check reject "GETCOLOR takes a chr, not an int" \
	'pub unsafe fn f(cm: *mut colormap) -> color { GETCOLOR(cm, 1 as c_int) }'
check accept "GETCOLOR returns a color" \
	'pub unsafe fn f(cm: *mut colormap, c: chr) -> color { GETCOLOR(cm, c) }'
check reject "BSET takes an int state number" \
	'pub unsafe fn f(uv: *mut c_uint) -> c_uint { BSET(uv, 1usize) }'

if [ "$failures" -ne 0 ]; then
	echo "$failures check(s) failed"
	exit 1
fi
echo "all checks behaved as expected"
