#!/bin/sh
# Runs the host tests natively, then under Miri for i686 (the kernel's word size) and x86_64.
set -e
manifest="$(cd "$(dirname "$0")" && pwd)/Cargo.toml"
toolchain="+$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$(dirname "$manifest")/../../rust-toolchain.toml")"
cd "${TMPDIR:-/tmp}"
cargo "$toolchain" test --manifest-path "$manifest" "$@"
cargo "$toolchain" test --manifest-path "$manifest" --release "$@"
for target in i686-unknown-linux-gnu x86_64-unknown-linux-gnu; do
	MIRIFLAGS="-Zmiri-permissive-provenance" \
		cargo "$toolchain" miri test --manifest-path "$manifest" --target "$target" "$@"
done
