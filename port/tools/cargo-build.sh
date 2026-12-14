#!/bin/sh
# Build Rust static libraries and hand them to Meson.
#
# Called by the custom_targets in src/backend/meson.build, from the top of
# the build directory: once for the Rust half of the backend
# (librostgres_backend.a, linked into postgres), and once for all the
# loadable modules built from Rust (one static library per module, each
# linked into its module; port/RULES.md section 12); and by the target of
# each module that has one of its own (src/pl/plpgsql/src/meson.build).  Each call is one
# cargo invocation, for every package it names.  Cargo decides what needs
# recompiling; the dependency files it writes are merged and passed on to
# ninja, so that this script only runs when a Rust source, a file a build
# script reads, or a C header the bindings were generated from has changed.
#
# usage: cargo-build.sh [--rustflags <flags>]
#                       <cargo> <source-root> <build-root> <profile> <depfile>
#                       <package> <output.a> [<package> <output.a> ...]
#
# The library of package P is libP.a (the packages' names have no '-').
# The depfile names the first output as its target.
#
# --rustflags (only for -Drostgres_pgo, src/backend/meson.build): flags
# added to RUSTFLAGS for the libraries' crates.  Cargo is then given the
# host as --target, so that build scripts and proc macros, which run during
# the build, are compiled without them (not instrumented, not looking for
# their functions in the profile).  Without the option nothing differs.
set -eu

rustflags=""
if [ "$1" = --rustflags ]; then
	rustflags=$2
	shift 2
fi

cargo=$1; source_root=$2; build_root=$3; profile=$4; depfile=$5
shift 5

target_dir=$build_root/rust-target
target_opt=""
if [ -n "$rustflags" ]; then
	host=$("${RUSTC:-rustc}" -vV | sed -n 's/^host: //p')
	target_opt="--target $host"
	RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$rustflags"
	export RUSTFLAGS
fi

packages=""
i=0
for arg in "$@"; do
	if [ $((i % 2)) = 0 ]; then
		packages="$packages --package $arg"
	fi
	i=$((i + 1))
done

# There are no dependencies outside this repository, so never touch the
# network.
# shellcheck disable=SC2086
PG_SOURCE_DIR=$source_root PG_BUILD_DIR=$build_root \
	"$cargo" build \
	--manifest-path "$source_root/Cargo.toml" \
	$packages \
	--profile "$profile" \
	--target-dir "$target_dir" \
	$target_opt \
	--offline

# On Linux the Rust standard library's compiler_builtins, which every static
# library built here carries, defines a set of the C library's math
# functions (cbrt, sqrt, floor, fmod, rint, fma and their float variants)
# as weak symbols.  The backend links its library in whole, and a
# definition in the program wins over the C library's, so every call of
# these, from the Rust and from the C, would go to compiler_builtins
# instead of glibc, as 19.0's do not: its cbrt() differs from glibc's in
# the last bit for about half of all arguments.  A module's library is
# linked as an ordinary archive, but a call from the module would still be
# resolved by the archive's weak definition before the C library's.  Make
# them local to their objects.  The names of compiler_builtins' own helpers
# begin with "__" and are left alone.  macOS has no such definitions.
localize_builtins() {
	case $(uname -s) in
	Linux)
		localize=$(nm -A "$1" 2>/dev/null |
			awk '$2 == "W" && $1 ~ /compiler_builtins/ && $3 !~ /^__/ { print "--localize-symbol=" $3 }' |
			sort -u)
		if [ -n "$localize" ]; then
			# shellcheck disable=SC2086 # one option per word
			objcopy $localize "$1"
		fi
		;;
	esac
}

# -Cprofile-generate: the LLVM profiler runtime the instrumented code calls.
# rustc links its profiler_builtins into programs and shared libraries it
# links itself, not into a static library, so its C objects are added to
# each library here; postgres loads its library whole, and a module's -u
# __llvm_profile_runtime (src/backend/meson.build) pulls the runtime in.
# Taking rustc's own copy guarantees the runtime of rustc's LLVM.
add_profiler_runtime() {
	case $rustflags in *-Cprofile-generate*) ;; *) return ;; esac
	sysroot=$("${RUSTC:-rustc}" --print sysroot)
	set -- "$1" "$sysroot/lib/rustlib/$host/lib/"libprofiler_builtins-*.rlib
	if [ ! -f "$2" ]; then
		echo "cargo-build.sh: no profiler_builtins in rustc's sysroot ($sysroot)" >&2
		exit 1
	fi
	rt=$(mktemp -d "${TMPDIR:-/tmp}/profrt.XXXXXX")
	(cd "$rt" && ar x "$2" && rm -f lib.rmeta* ./*.rcgu.o)
	ar rs "$1" "$rt"/*.o 2>/dev/null
	rm -rf "$rt"
}

# Cargo names the output directory after the profile, except that the
# built-in "dev" profile builds into "debug".
case $profile in
dev) dir=debug ;;
*) dir=$profile ;;
esac
# With --target, cargo builds into a directory named for the target.
[ -z "$target_opt" ] || dir=$host/$dir

# Cargo's dependency file names its own copy of the library as the target.
# Ninja needs the name of a file it asked for: the first output, with the
# dependencies of every library, on one line.
first=""
deps=""
while [ $# -gt 0 ]; do
	package=$1; output=$2; shift 2
	cp "$target_dir/$dir/lib$package.a" "$output"
	localize_builtins "$output"
	add_profiler_runtime "$output"
	[ -n "$first" ] || first=$output
	deps="$deps $target_dir/$dir/lib$package.d"
done
{
	printf '%s:' "$first"
	for d in $deps; do
		sed "1s|^[^:]*:||" "$d" | tr -d '\n'
	done
	echo
} > "$depfile"
