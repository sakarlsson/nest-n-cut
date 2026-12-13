#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
root=$PWD
source_dir=$root/solidcraft-plugin/selected-faces-dxf-src
package_dir=$root/target/solidcraft-plugin/selected-faces-dxf
archive=$root/target/solidcraft-plugin/selected-faces-dxf.zip

cargo build --locked --release --target wasm32-unknown-unknown \
    --manifest-path "$source_dir/Cargo.toml" --target-dir "$root/target/solidcraft-plugin/cargo"
mkdir -p "$package_dir"
cp -- solidcraft-plugin/selected-faces-dxf/plugin.json "$package_dir/"
cp -R -- solidcraft-plugin/selected-faces-dxf/tests "$package_dir/"
wasm-tools component new \
    "$root/target/solidcraft-plugin/cargo/wasm32-unknown-unknown/release/selected_faces_dxf.wasm" \
    -o "$package_dir/selected-faces-dxf.wasm"
solidcraft-cli plugin check "$package_dir"
solidcraft-cli plugin test "$package_dir" --require-cases
temporary=$(mktemp -d "$root/target/solidcraft-plugin/package.XXXXXX")
trap 'rm -rf -- "$temporary"' EXIT
(
    cd -- "$package_dir"
    zip -q "$temporary/selected-faces-dxf.zip" plugin.json selected-faces-dxf.wasm
)
solidcraft-cli plugin check "$temporary/selected-faces-dxf.zip"
mv -f -- "$temporary/selected-faces-dxf.zip" "$archive"
printf '%s\n' "$archive"
