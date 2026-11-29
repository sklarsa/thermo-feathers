#!/bin/sh
# Host tests for src/lib.rs, with plain rustc, against the qwp-embedded rev Cargo.toml pins, so
# they test the same library the firmware builds with. `just test` and CI both run this.
# QWP_EMBEDDED=<checkout> tests against that checkout instead, as it is (for work on the library).
set -e
cd "$(dirname "$0")/.."
line=$(grep '^qwp-embedded ' Cargo.toml)
url=$(echo "$line" | sed -n 's/.*git *= *"\([^"]*\)".*/\1/p')
rev=$(echo "$line" | sed -n 's/.*rev *= *"\([0-9a-f]*\)".*/\1/p')
[ -n "$url" ] && [ -n "$rev" ] || { echo "no git url and rev for qwp-embedded in Cargo.toml" >&2; exit 1; }
grep -q "rev = \"$rev\"" questdb-test/Cargo.toml || {
    echo "questdb-test/Cargo.toml pins another qwp-embedded rev than Cargo.toml's $rev" >&2
    exit 1
}

if [ -n "$QWP_EMBEDDED" ]; then
    qwp=$QWP_EMBEDDED
    have=$(git -C "$qwp" rev-parse HEAD 2>/dev/null || echo unknown)
    [ "$have" = "$rev" ] || echo "note: $qwp is at $have, Cargo.toml pins $rev" >&2
else
    qwp=target/qwp-embedded-$rev
    if [ ! -f "$qwp/src/lib.rs" ]; then
        rm -rf "$qwp"
        git init -q "$qwp"
        git -C "$qwp" fetch -q --depth 1 "$url" "$rev"
        git -C "$qwp" checkout -q FETCH_HEAD
    fi
fi

t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
# +stable: rust-toolchain.toml pins the Xtensa toolchain
rustc +stable --edition 2024 --crate-type rlib --crate-name qwp_embedded "$qwp/src/lib.rs" -o "$t/libqwp_embedded.rlib"
rustc +stable --edition 2024 --test src/lib.rs --extern qwp_embedded="$t/libqwp_embedded.rlib" -o "$t/thermo-tests"
"$t/thermo-tests" "$@"
