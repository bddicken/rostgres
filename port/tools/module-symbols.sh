#!/bin/sh
# Each loadable module built from Rust (rust_modules and
# rust_modules_own_target in src/backend/meson.build) against its
# exports.txt, and, where the 19.0 module is installed under .oracle,
# exports.txt and the undefined symbols against the 19.0 module
# (port/RULES.md section 12).
#
# usage: module-symbols.sh <install prefix>
set -eu
prefix=$1
top=$(cd "$(dirname "$0")/../.." && pwd)
oracle=$top/.oracle/install/lib/postgresql
work=$(mktemp -d "$prefix/module-symbols.XXXXXX")
trap 'rm -rf "$work"' EXIT
case $(uname) in
Darwin) ext=dylib u=_ ;;
*) ext=so u= ;;
esac
defined() {
	if [ "$ext" = dylib ]; then
		nm -gU "$1" | awk '{print substr($3, 2)}' | sort
	else
		nm -D --defined-only "$1" | awk '$2 ~ /^[A-Z]$/ && $2 != "U" {print $3}' |
			grep -v -e '^_init$' -e '^_fini$' -e '^__bss_start$' -e '^_edata$' -e '^_end$' | sort
	fi
}
undefined() {
	if [ "$ext" = dylib ]; then
		nm -u "$1" | sort
	else
		nm -D --undefined-only "$1" | awk '{print $2}' | sed 's/@.*//' | sort
	fi
}
# What a module's own copy of Rust's panic path (pg_sys::panic::rust_panic,
# kept wherever a bounds, overflow or pointer check can panic) may add to
# the 19.0 module's undefined symbols: write_stderr, which 19.0's postgres
# exports, and the C library's getpid, abort, and bzero (macOS) or memset
# (port/RULES.md section 12).  Nothing else: in particular no Rust symbol,
# no rust_eh_personality and no pg_rust_try, which only this tree's
# postgres defines.
panic_extras="write_stderr getpid abort bzero memset"
for s in $panic_extras; do echo "$u$s"; done | sort > "$work/allowed"
sed -n -e "/^rust_modules = {/,/^}/s/^ *'\([a-z0-9_]*\)': *'\([^']*\)',*\$/\1 \2/p" \
	-e "/^rust_modules_own_target = {/,/^}/s/^ *'\([a-z0-9_]*\)': *'\([^']*\)',*\$/\1 \2/p" \
	"$top/src/backend/meson.build" > "$work/modules"
[ -s "$work/modules" ] || { echo "module-symbols.sh: no module found in rust_modules"; exit 1; }
# What 19.0's postgres exports, where it is installed (otherwise nothing).
server=$top/.oracle/install/bin/postgres
if [ -f "$server" ]; then defined "$server"; fi | sed "s/^/$u/" | sort > "$work/server"
status=0
count=0
while read -r name dir; do
	lib=$prefix/lib/postgresql/$name.$ext
	[ -f "$lib" ] || lib=$prefix/lib/postgresql/lib$name.$ext
	grep -v '^#' "$top/$dir/exports.txt" | awk 'NF {print $1}' | sort > "$work/listed"
	defined "$lib" > "$work/built"
	if ! cmp -s "$work/listed" "$work/built"; then
		echo "$name: exported symbols differ from exports.txt"
		diff "$work/listed" "$work/built" || true
		status=1
	fi
	# Whether or not the 19.0 module is at hand (on Linux it is not): no
	# reference to Rust's runtime or to anything only this tree's postgres
	# defines may stay undefined.
	undefined "$lib" | grep -E "^${u}(_R|_ZN|rust_|__rust_|pg_rust_|_Unwind_)" > "$work/rt" || true
	if [ -s "$work/rt" ]; then
		echo "$name: Rust runtime symbols left undefined:"
		cat "$work/rt"
		status=1
	fi
	c=$oracle/$(basename "$lib")
	if [ -f "$c" ]; then
		defined "$c" > "$work/c"
		if ! cmp -s "$work/c" "$work/listed"; then
			echo "$name: exports.txt differs from the 19.0 module"
			diff "$work/c" "$work/listed" || true
			status=1
		fi
		undefined "$c" > "$work/cu"
		undefined "$lib" > "$work/ru"
		comm -13 "$work/cu" "$work/ru" | comm -23 - "$work/allowed" > "$work/extra"
		if [ -s "$work/extra" ]; then
			echo "$name: undefined only in the Rust module:"
			cat "$work/extra"
			status=1
		fi
		# A symbol the C module takes from the server and the Rust module
		# does not: a copy of the server's code or state in the module.
		comm -23 "$work/cu" "$work/ru" | comm -12 - "$work/server" > "$work/missing"
		if [ -s "$work/missing" ]; then
			echo "$name: taken from 19.0's postgres by the 19.0 module, not by the Rust module:"
			cat "$work/missing"
			status=1
		fi
	fi
	count=$((count + 1))
done < "$work/modules"
[ $status -eq 0 ] && echo "$count modules built from Rust: exports and undefined symbols as listed"
exit $status
