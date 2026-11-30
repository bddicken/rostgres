#!/bin/sh
# Build the Rust half of the backend and hand it to Meson.
#
# Called by the custom_target in src/backend/meson.build, from the top of the
# build directory.  Cargo decides what needs recompiling; the dependency file
# it writes is passed on to ninja so that this script only runs when a Rust
# source or a C header the bindings were generated from has changed.
#
# usage: cargo-build.sh <cargo> <source-root> <build-root> <profile> <output.a> <depfile>
set -eu

cargo=$1; source_root=$2; build_root=$3; profile=$4; output=$5; depfile=$6

target_dir=$build_root/rust-target

# There are no dependencies outside this repository, so never touch the
# network.
PG_SOURCE_DIR=$source_root PG_BUILD_DIR=$build_root \
	"$cargo" build \
	--manifest-path "$source_root/Cargo.toml" \
	--package oxigres_backend \
	--profile "$profile" \
	--target-dir "$target_dir" \
	--offline

# Cargo names the output directory after the profile, except that the
# built-in "dev" profile builds into "debug".
case $profile in
dev) dir=debug ;;
*) dir=$profile ;;
esac

cp "$target_dir/$dir/liboxigres_backend.a" "$output"

# Cargo's dependency file names its own copy of the library as the target.
# Ninja needs the name of the file it asked for.
sed "1s|^[^:]*:|$output:|" "$target_dir/$dir/liboxigres_backend.d" > "$depfile"
