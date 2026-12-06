#!/bin/sh
# Each loadable module built from Rust (rust_modules in
# src/backend/meson.build) against its exports.txt, and, where the 19.0
# module is installed under .oracle, exports.txt and the undefined symbols
# against the 19.0 module (port/RULES.md section 12).
#
# usage: module-symbols.sh <install prefix>
set -eu
prefix=$1
top=$(cd "$(dirname "$0")/../.." && pwd)
oracle=$top/.oracle/install/lib/postgresql
work=$(mktemp -d "$prefix/module-symbols.XXXXXX")
trap 'rm -rf "$work"' EXIT
case $(uname) in
Darwin) ext=dylib ;;
*) ext=so ;;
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
sed -n "/^rust_modules = {/,/^}/s/^ *'\([a-z0-9_]*\)': *'\([^']*\)',*\$/\1 \2/p" \
	"$top/src/backend/meson.build" > "$work/modules"
[ -s "$work/modules" ] || { echo "module-symbols.sh: no module found in rust_modules"; exit 1; }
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
		if [ -n "$(comm -13 "$work/cu" "$work/ru")" ]; then
			echo "$name: undefined only in the Rust module:"
			comm -13 "$work/cu" "$work/ru"
			status=1
		fi
	fi
	count=$((count + 1))
done < "$work/modules"
[ $status -eq 0 ] && echo "$count modules built from Rust: exports and undefined symbols as listed"
exit $status
