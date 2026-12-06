#!/bin/sh
# Build Rust static libraries and hand them to Meson.
#
# Called by the custom_targets in src/backend/meson.build, from the top of
# the build directory: once for the Rust half of the backend
# (liboxigres_backend.a, linked into postgres), and once for all the
# loadable modules built from Rust (one static library per module, each
# linked into its module; port/RULES.md section 12); and by the target of
# each module that has one of its own (src/pl/plpgsql/src/meson.build).  Each call is one
# cargo invocation, for every package it names.  Cargo decides what needs
# recompiling; the dependency files it writes are merged and passed on to
# ninja, so that this script only runs when a Rust source, a file a build
# script reads, or a C header the bindings were generated from has changed.
#
# usage: cargo-build.sh <cargo> <source-root> <build-root> <profile> <depfile>
#                       <package> <output.a> [<package> <output.a> ...]
#
# The library of package P is libP.a (the packages' names have no '-').
# The depfile names the first output as its target.
set -eu

cargo=$1; source_root=$2; build_root=$3; profile=$4; depfile=$5
shift 5

target_dir=$build_root/rust-target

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
	--offline

# Cargo names the output directory after the profile, except that the
# built-in "dev" profile builds into "debug".
case $profile in
dev) dir=debug ;;
*) dir=$profile ;;
esac

# Cargo's dependency file names its own copy of the library as the target.
# Ninja needs the name of a file it asked for: the first output, with the
# dependencies of every library, on one line.
first=""
deps=""
while [ $# -gt 0 ]; do
	package=$1; output=$2; shift 2
	cp "$target_dir/$dir/lib$package.a" "$output"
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
