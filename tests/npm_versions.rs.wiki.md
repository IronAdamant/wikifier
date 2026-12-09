# tests/npm_versions.rs

**Role:** Keeps the npm packages on the crate's version, so a release tag publishes one version everywhere.

`npm_packages_match_the_crate_version` reads `npm/wikifier/package.json` and the four platform packages (`linux-x64`, `darwin-x64`, `darwin-arm64`, `windows-x64`) and expects each `version` to equal `CARGO_PKG_VERSION`, the launcher's `wikifier` bin to be `bin/wikifier.js`, and every `optionalDependencies` entry to name its platform package at that version. It compares whole lines, with no JSON parser. `npm/pack-check.sh` checks the same with node and also packs and runs the launcher.
