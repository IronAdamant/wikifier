# First npm publish and trusted publishing

The release workflow (`.github/workflows/publish.yml`, job `npm`) publishes
five packages after the GitHub Release on every `v*.*.*` tag. npm trusted
publishing (OIDC from GitHub Actions, no token) can only be set up on a
package that already exists, so the owner publishes each package once by
hand, as a `0.0.0` placeholder, and then names this repository's workflow as
its trusted publisher. After that, tags publish with no secret.

The five packages:

| Package | What it holds |
|---|---|
| `@iron_adamant/wikifier` | The launcher: the `wikifier` bin |
| `@iron_adamant/wikifier-linux-x64` | Linux x86_64 binary |
| `@iron_adamant/wikifier-darwin-x64` | macOS Intel binary |
| `@iron_adamant/wikifier-darwin-arm64` | macOS Apple silicon binary |
| `@iron_adamant/wikifier-windows-x64` | Windows x86_64 binary |

Do this once, on a Mac, signed in to npm as an owner of the `@iron_adamant`
scope (`npm whoami` prints the account). Do not run it from inside the
repository: the placeholders are built in a temporary folder.

## 1. Make the five placeholders

```sh
work="$(mktemp -d)"
cd "$work"
for p in wikifier wikifier-linux-x64 wikifier-darwin-x64 \
         wikifier-darwin-arm64 wikifier-windows-x64; do
  mkdir "$p"
  cat > "$p/package.json" <<JSON
{
  "name": "@iron_adamant/$p",
  "version": "0.0.0",
  "description": "Placeholder for trusted publishing setup. Use a later version.",
  "license": "MIT",
  "repository": {
    "type": "git",
    "url": "git+https://github.com/IronAdamant/wikifier.git"
  }
}
JSON
done
ls
```

The placeholders have no `bin` and no `optionalDependencies`, so installing
`0.0.0` by mistake does nothing.

## 2. Publish each placeholder

Still in `$work`. Each command opens the browser for npm's web sign-in (and
two-factor check); finish it there and the publish completes. `script` gives
npm the terminal it wants for that prompt; `< /dev/null` stops it waiting on
the keyboard. The `./` prefix keeps npm from reading the folder name as a
GitHub repository.

```sh
for p in wikifier-linux-x64 wikifier-darwin-x64 wikifier-darwin-arm64 \
         wikifier-windows-x64 wikifier; do
  script -q /dev/null npm publish --access public --auth-type=web "./$p" < /dev/null
done
```

(`script -q /dev/null <command>` is the macOS form. On Linux it is
`script -q -c "<command>" /dev/null`.)

Check all five exist:

```sh
for p in wikifier wikifier-linux-x64 wikifier-darwin-x64 \
         wikifier-darwin-arm64 wikifier-windows-x64; do
  npm view "@iron_adamant/$p" version
done
```

Each prints `0.0.0`.

## 3. Name the release workflow as each package's trusted publisher

```sh
for p in wikifier wikifier-linux-x64 wikifier-darwin-x64 \
         wikifier-darwin-arm64 wikifier-windows-x64; do
  npx -y npm@latest trust github "@iron_adamant/$p" --file publish.yml \
    --repository IronAdamant/wikifier --allow-publish --yes
done
```

`--file` is the workflow file name only, not its path. The package page on
npmjs.com, under Settings, then shows the trusted publisher.

## 4. Release

- Leave the repository secret `NPM_TOKEN` unset (or delete it). When it is
  set the workflow publishes with it instead, and a stale token overrides
  OIDC and fails with E404.
- Push a `v*.*.*` tag. The workflow tests, builds the four binaries,
  publishes the GitHub Release, then publishes the four platform packages
  and the launcher (all `--provenance`).
- To publish a release that already exists (such as `v5.8.0`, made before
  the npm job), run the workflow by hand (Actions, Release, Run workflow)
  with the tag. That runs only the npm job, against the release's own
  archives, checked with its `SHA256SUMS`.

Remove the temporary folder afterwards: `rm -rf "$work"`.
