# Working on Flashrail

Read [CONTRIBUTING.md](CONTRIBUTING.md) first. It is the architecture,
and it is short. This page is the operational detail underneath it.

Flashrail is the native app in `crates/`. The frozen v0.4.8 Tauri app in
`src-tauri/` and `src/` is Sill, and keeps that name.

## The rule everything else follows

> Rust is the brain. Svelte is the presenter. Tauri is the bridge.

Decide where an operation belongs **before** writing it, and default to
Rust. Ranking, parsing, filtering, caching, persistence, OS work and
action resolution are Rust. Svelte draws, captures input and holds
ephemeral interaction state.

Flashrail is meant to be very capable and nearly free at rest. Before adding
anything that runs, ask what it costs when nobody is using it. The best
answer is nothing.

## Commands

```bash
npm run verify           # everything, before any commit
npm run verify:rust:fast # cargo test --lib, the quick loop
npm run verify:source    # source-shape checks, catches design-system drift
npm run check            # svelte-check
npm run gate:views       # loads real Raycast extensions
npm run extensions:fetch # needed once on a fresh clone for the gate
npm run verify:native-long # the real launcher's long runs, about 10 minutes of the keyboard, then the supervisor at its real thresholds, about 4 more
npm run verify:prices    # AI price and plan tables were re-read within 90 days
```

`verify:native-long` runs at L1.4, before every release, and in any slice that
touches the launcher window's lifecycle or adds a source that calls into
Windows; ordinary `verify:native-real` prints it as NOT RUN.

`verify:prices` also runs at L1.4. When it fails, re-read the named provider's
published prices or plans, update the rows in `ai/pricing.rs` or
`ai/catalog/plans.rs`, then move that block's `_CHECKED` date.

Run the dev build with `tauri dev`, never a hand-rolled dev server.

## Traps that have actually cost time here

**Read the exit code before the summary.** `npm run verify` can print
`426 tests passed` and zero failures and still exit non-zero, because a
different part of the suite failed or never ran.

**Close Flashrail before running the Rust suite.** A running `flashrail.exe` holds
the binary, and cargo fails with `failed to remove file`. Exit code 101
with no test failures is almost always this.

**Most files are CRLF.** Match the file you are editing, or the diff
becomes the whole file.

**Tests that build a `dyn Action` go in `crates/flashrail-core/tests/`.** A
`#[cfg(test)]` module in the library that constructs one aborts the
entire `cargo test --lib` run at load, naming nothing.

**Nothing in `crates/flashrail-core/tests/` is built by `--lib`.** A signature
change leaves those files calling something that no longer exists, and
the quick loop stays green while a full run does not compile. This is
why `verify:rust:fast` runs `cargo check --all-targets` first.

**Tauri denies a command missing from `capabilities/` silently.** No
error, no log, the page renders fine and the feature is dead. A `.catch`
does not help: a denied command *resolves*. Validate the shape of what
comes back rather than trusting the type parameter.

**State is managed between `build()` and `run()`.** Tauri creates every
window before the `setup` hook runs, so state created in `setup` is
already reachable and racing.

**`window.emit` reaches every window.** Scope by putting the target
label in the payload when a message is about one window.

**Never sum `WorkingSetSize` across a process tree.** It counts shared
pages once per process, and a WebView tree shares most of its code. Use
private working set.

## Verification

A test is worth what it catches. When you add or change one, break the
thing it covers and confirm it goes red. Restore with a copy, never
`git checkout`, which has discarded uncommitted work here before.

If a sabotage still passes, that is information: either a second guard
caught it, or the test is asserting less than its name claims. Find out
which before moving on.

Do not claim something is faster, smaller or fixed without a number and
the command that produced it.

## Design system

`src/lib/theme/theme.css` owns every size and colour both surfaces share;
the native launcher mirrors them in `crates/flashrail-native/src/ui/theme.rs`
and its material in `ui/material.rs`, held to the stylesheet by
`theme_parity.rs`. Sizes of drawings only the native launcher makes (the
engine badge, the menu glyph, the Quick AI sparkle, a keycap's metrics) live
beside what draws them in `ui/launcher.rs`. Literal pixel font sizes and
inline accent colours fail `npm run verify:source`.

The look is Brandon's Spectral Monochrome (`DESIGN-DIRECTION-SPECTRAL.md`,
D273, refined by brief 2, D282 to D287), the default theme: monochrome by
foundation, spectral by interaction. The window is smoked glass laid over
Windows' host backdrop (the live blurred desktop, in the window's bottom
composition layer under GPUI's, clipped to the 20 px corner:
`ui/host_backdrop.rs`, vendor hunk H18), with a solid surface wherever
Windows' transparency effects are off, in a remote session or in high
contrast; opaque inks with one meaning each and no accent: selection
is one flat slab, matches are white at a heavier weight. Light is a soft
spill falling from the top bevel's head, a much weaker reflection along the
bottom bevel, and 1px lit runs along both bevels splitting into a faint
spectral fringe at their brightest part. Grain lies only inside that
light, worked out once per window size and scale, never animated. Nothing
draws or animates at rest, and the launcher stays complete with every
effect off ("Reduce effects", Windows' reduced motion). Today's seven
themes stay selectable and keep their accent for selection, matches, focus
and affirmative state.

Restraint is the house style: no glow, bloom or blur beyond that one light
and the compositor's own backdrop blur, 1px separators, no bordered chip
buttons, no toast spam, and do not surface internal machinery as UI. Keys
are spelled out as Windows prints them in quiet keycaps; no macOS symbols.

## Writing a commit message

State what is true after the change, plus any fact somebody editing this later
has to know. Do not argue the case for the change.

A message that explains why the previous state was wrong is writing down one
side of a discussion the reader was not in. It is longest and least useful
exactly where the change came from taste rather than from a defect, because
then there is no defect to describe and the "why" can only be a paraphrase of
somebody's preference.

The test: **would this sentence exist if the code had been written this way on
day one?** An explanation of how a font is converted survives it, because it
describes a mechanism. "The old wording was vague" does not, because there was
no old wording.

The diff already records what changed. The message is for what the diff cannot
show: a constraint, a trap, a reason one of two obvious approaches was not
taken.

## Scope

Do the work asked. When you notice something else worth fixing, say so
rather than folding it into the same change. Unrelated fixes belong in
their own commit with their own reasoning.
