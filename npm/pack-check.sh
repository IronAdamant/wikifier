#!/usr/bin/env bash
# Pack every npm package, then run the launcher against the local release binary.
# Usage: from anywhere, after `cargo build --release --locked`.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

os="$(uname -s)"
mach="$(uname -m)"
ext=""
case "$os" in
  Linux)
    case "$mach" in
      x86_64) id=linux-x64 ;;
      *) echo "no npm package for linux $mach"; exit 1 ;;
    esac
    ;;
  Darwin)
    case "$mach" in
      x86_64) id=darwin-x64 ;;
      arm64) id=darwin-arm64 ;;
      *) echo "unsupported darwin $mach"; exit 1 ;;
    esac
    ;;
  MINGW*|MSYS*|CYGWIN*)
    id=windows-x64
    ext=".exe"
    ;;
  *)
    echo "unsupported $os $mach"
    exit 1
    ;;
esac

ver="$(grep -m 1 '^version = ' Cargo.toml | cut -d '"' -f 2)"
export VER="$ver"

node -e '
const fs = require("fs");
const pkg = JSON.parse(fs.readFileSync("npm/wikifier/package.json", "utf8"));
if (pkg.dependencies && Object.keys(pkg.dependencies).length) throw new Error("dependencies");
const optional = Object.keys(pkg.optionalDependencies || {}).sort();
const expect = [
  "@iron_adamant/wikifier-darwin-arm64",
  "@iron_adamant/wikifier-darwin-x64",
  "@iron_adamant/wikifier-linux-x64",
  "@iron_adamant/wikifier-windows-x64",
];
if (optional.join("\n") !== expect.join("\n")) throw new Error("optionalDependencies");
const ver = process.env.VER;
if (pkg.version !== ver) throw new Error("version: Cargo.toml " + ver + ", package.json " + pkg.version);
for (const name of expect) {
  if (pkg.optionalDependencies[name] !== ver) throw new Error("version of " + name + " in optionalDependencies");
  const dir = "npm/" + name.replace("@iron_adamant/", "");
  const plat = JSON.parse(fs.readFileSync(dir + "/package.json", "utf8"));
  if (plat.name !== name) throw new Error("name in " + dir);
  if (plat.version !== ver) throw new Error("version " + plat.version + " in " + dir);
}
'

stage="$(mktemp -d)"
out="$(mktemp -d)"
work="$(mktemp -d)"
cleanup() { rm -rf "$stage" "$out" "$work"; }
trap cleanup EXIT

cp -a "$root/npm/." "$stage/"
pkg="wikifier-${id}"
src="target/release/wikifier${ext}"
if [ ! -f "$src" ]; then
  echo "missing $src. Run: cargo build --release --locked"
  exit 1
fi
cp "$src" "$stage/$pkg/wikifier${ext}"
if [ -z "$ext" ]; then
  chmod +x "$stage/$pkg/wikifier${ext}"
fi

shopt -s nullglob
dirs=("$stage"/wikifier "$stage"/wikifier-*)
if [ "${#dirs[@]}" -ne 5 ]; then
  echo "expected 5 npm packages, found ${#dirs[@]}"
  exit 1
fi
for dir in "${dirs[@]}"; do
  npm pack --quiet --pack-destination "$out" "$dir" >/dev/null
done

main_tgz="$out/iron_adamant-wikifier-${ver}.tgz"
plat_tgz="$out/iron_adamant-${pkg}-${ver}.tgz"
test -f "$main_tgz"
test -f "$plat_tgz"
main_list="$(tar -tzf "$main_tgz")"
plat_list="$(tar -tzf "$plat_tgz")"
[[ "$main_list" == *"package/bin/wikifier.js"* ]]
[[ "$plat_list" == *"package/wikifier${ext}"* ]]

mkdir -p "$work/node_modules/@iron_adamant"
tar -xzf "$main_tgz" -C "$work/node_modules/@iron_adamant"
mv "$work/node_modules/@iron_adamant/package" "$work/node_modules/@iron_adamant/wikifier"
tar -xzf "$plat_tgz" -C "$work/node_modules/@iron_adamant"
mv "$work/node_modules/@iron_adamant/package" "$work/node_modules/@iron_adamant/$pkg"

launcher="$work/node_modules/@iron_adamant/wikifier/bin/wikifier.js"
version_out="$(node "$launcher" --version)"
[[ "$version_out" == "wikifier ${ver}" ]]

# Run the server in an empty folder so the check never touches this repository.
empty="$work/empty"
mkdir -p "$empty"
req='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"ci","version":"0"}}}'
resp="$(cd "$empty" && printf '%s\n' "$req" | node "$launcher" mcp)"
[[ "$resp" == *'"serverInfo":{"name":"wikifier","version":"'"${ver}"'"}'* ]]

echo "npm pack ok ($pkg)"
