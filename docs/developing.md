# Developing Flashrail

How the repository is built, checked and released. Using Flashrail is in
[guide.md](guide.md) and writing an extension for it is in
[extensions.md](extensions.md).

## Building

Flashrail, the native app, needs the Rust toolchain `rust-toolchain.toml`
pins, the Visual Studio C++ build tools, and Node 20 or newer (for the
extension host and the checks); `npm run verify` also needs Python with
`pip install -r scripts/requirements-brand.txt`.

```bash
npm install
npm --prefix host install
npm run host:build
cargo build -p flashrail-supervisor -p flashrail-native
./target/debug/flashrail.exe
```

`flashrail.exe` is the background process; it starts `flashrail-app.exe`, the
launcher. Flashrail has no installer or release yet. The frozen Sill v0.4.8,
the latest release, builds with the
[Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/):
`npm run tauri dev`, and `npm run tauri build` for its installer.

`npm install` also fetches the interface font. Satoshi is not open source, and
its licence does not allow the file to be redistributed through a repository,
so it is pulled from [Fontshare](https://www.fontshare.com/fonts/satoshi) per
machine instead. Installing offline is fine: the fetch is not fatal and the
interface falls back to Segoe UI Variable until `npm run fonts` picks it up.
Building offline is not, because a packaged copy can only carry the face that
was on disk when it was built, so `npm run build` stops rather than ship
without it. See [resources/NOTICE](../resources/NOTICE).

Optional at runtime: [Everything](https://www.voidtools.com/) for file search.
Without it the launcher offers to install it, and everything else still works.

## Verifying

```bash
npm run verify
```

That runs the extension host tests, `svelte-check`, the web tests, the Rust
suite, a source-shape check, a tree check, and an end-to-end gate that loads
real Raycast extensions.

Those extensions are a sparse checkout of somebody else's repository and are
not committed here, so on a fresh clone the gate has nothing to draw. One
command fetches them:

```bash
npm run extensions:fetch
```

It reads which ones the gate names rather than keeping a list of its own, and
the clone is deliberately not pinned to a commit: a gate that asks whether the
host still renders real extensions cannot answer that from a frozen copy.

`scripts/device-tests.ps1` measures what a build actually costs on a machine.
The budgets it checks against are in [budgets.md](budgets.md).

Performance and low idle resource use are product claims, so the measurements
are published in [benchmark.md](benchmark.md). Each reading includes the
machine, build, date, and command needed to repeat it. The page is generated
from measurement output, and `npm run verify` fails if the committed copy does
not match that output.

```bash
npm run benchmark
```

## The installer

```powershell
cargo build --workspace --release --all-features
npm run host:build
npm run installer
```

That writes `target/installer/FlashRail-<version>-setup.exe`. It needs
[NSIS 3](https://nsis.sourceforge.io) (`winget install NSIS.NSIS`). The script
is [`packaging/installer.nsi`](../packaging/installer.nsi), and it carries
Microsoft's C++ runtime files because a fresh Windows may not have them.

It installs for one person, without administrator rights, into
`%LOCALAPPDATA%\Programs\FlashRail`. `/S` installs or removes silently.

`scripts/try-installer.ps1` installs a setup program for real, installs it
again over the running copy, removes it and checks nothing was left. It uses
your own FlashRail, so your settings are kept unless you pass `-DeleteMyData`.
The `installer` workflow does the same on a clean machine, and running it from
the Actions tab gives you a setup program to try.

The setup program is not signed with a certificate, so Windows SmartScreen
warns the first people who download each version.

## Releasing

```bash
npm run changelog -- research # the diff, to write the entry from
# write the `## 0.5.0` section of CHANGELOG.md, then commit
npm run release 0.5.0
```

That checks the tree, sets the version everywhere it is written, tags and
pushes. [`release.yml`](../.github/workflows/release.yml) then drafts the
release, builds and tries the installer, and publishes it once `verify` has
passed on the same commit.

The version lives in `package.json` and nowhere else by hand; `npm run
verify:source` refuses to let a copy drift. The changelog is written, not
generated, and a tag whose section is missing stops in seconds.

## Screenshots

The README's pictures and its recording are captures of a release build running
as a test instance, over one of Windows' own wallpapers, with nobody's files or
accounts in view. Its two charts draw the numbers in [compare.md](compare.md).

An older script takes a set of raw captures and lays out the social preview:

```powershell
pwsh -File scripts/shoot.ps1
python scripts/shoot-compose.py
```

The first drives a running Flashrail over a generated backdrop and writes raw
captures to `docs/media/raw/`. The second crops them, lays out the social
preview around the logo, and writes `docs/media/`. The logo itself is
`scripts/make-brand.py`'s, made from the mark's vector with every other brand
file. Both refuse to run against a Flashrail
they did not start, and the raw captures are meant to be looked at before
they are committed: the shoot runs against a real install, and a real install
has real windows and a real clipboard.

## Layout

| Path | What is there |
| --- | --- |
| `crates/flashrail-core/src` | Rust. Search, actions, clipboard, snippets, dictation, AI, system control |
| `crates/flashrail-native/src` | Rust on GPUI. Flashrail's launcher window, its tray and its presenter |
| `crates/flashrail-supervisor/src` | Rust. `flashrail.exe`, the background process that starts and watches the launcher |
| `src`, `src-tauri` | Sill v0.4.8, frozen: the Svelte interface and the Tauri shell Flashrail replaces |
| `host` | The Node process that runs Raycast-compatible extensions ([README](../host/README.md)) |
| `scripts` | Build, verify, measurement and screenshot scripts |
| `docs` | The user guide, the extension guide and the performance budgets |

## Design

`src/lib/theme/theme.css` owns every size and colour. A literal pixel font size
or an inline accent colour in a component fails `npm run verify:source`. The
accent is for selection, matches, focus and affirmative state, and nothing else.
