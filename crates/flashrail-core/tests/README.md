# Tests of `flashrail-core`

Every file directly under `tests/` is its own test executable, and so is each
folder holding a `main.rs`. Cargo links each one on its own, so a test lives
here only when it needs a process of its own; every other test is a module of
the library and runs in the library's test binary. `scripts/verify-source.mjs`
fails when the table below and the binaries on disk differ, so two binaries
cannot be merged, or one added, without a row saying why.

## Binaries

| Binary | Why it is separate |
| --- | --- |
| `actions` | builds `dyn Action`s, which reach the dialog plugin's `TaskDialogIndirect`; only `tests/` targets get the Common-Controls 6 manifest from `build.rs` |
| `budgets` | a wall-clock budget must not share a run with other tests |
| `com` | puts its threads into and out of COM apartments and marks one as the UI thread |
| `compare_ranking` | an `#[ignore]` tool pointed at a real profile |
| `core` | the ordinary cases of the brain that need a `Core` or the real process table: `Core::build` on fakes, the thread register, helpers started in jobs, paths, the persisted shapes |
| `expander` | installs a system-wide low-level keyboard hook |
| `exthost` | spawns a real Node and drives the extension host down real pipes |
| `files` | needs a running Everything |
| `icons` | reads this whole machine, in minutes |
| `machine_index` | walks the real Start Menu and packaged apps, in minutes |
| `mcp_bridge` | starts the real `flashrail-mcp-bridge.exe --mcp` and talks to that process |
| `mcp_client` | starts a real MCP server under Node and talks to it as Flashrail does |
| `memory` | installs a counting `#[global_allocator]`, which is per binary, to count what the brain holds |
| `mta` | needs a process in which exactly one thread has joined the multithreaded apartment, and `com::winrt` keeps that apartment for the rest of the process |
| `platform` | makes the process's one `RealPlatform`, whose hotkey handler is the process's, and registers a real hotkey |
| `probes` | the hand-run `#[ignore]` diagnostics, one binary rather than one per probe |
| `reads_the_real_files` | an `#[ignore]` tool pointed at a real profile |
| `real_platform` | makes the process's one `RealPlatform` and runs each case in a child process of its own, moved onto a window station of its own so the clipboard it writes is not the person's |
| `reference_today` | sets the process's git environment (`USERPROFILE`, `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`) to fixture homes, so today's walk reads the fixtures' git configs and none of this machine's |
| `store_audit` | fetches from the network and runs npm |
| `store_install` | fetches from the network and runs npm |
| `window_control` | creates a real window and pumps its messages |

New ordinary cases go in `core` (`tests/core/main.rs`, with its modules
beside it), not in a new binary.

## Process-wide statics

These are the module-level statics of the library that hold state for the
whole process. Two tests in one binary that both set one share it, so a test
that sets one lives in a binary of its own. `Core::build` sets none of them.
Lines are `crates/flashrail-core/src` as the brain arrived.

| Static | Owner | Set by |
| --- | --- | --- |
| `FILE`, `PATH` | `log.rs:44`, `log.rs:45` | `log::open`, once per process |
| `LEVEL` | `log.rs:48` | `log::set_level` |
| `WRITTEN` | `log.rs:255` | every log write |
| `QUERIES` | `everything_ipc.rs:100` | the first Everything query (`tests/files.rs`) |
| `CHORD`, `SENDER`, `TRIGGER_HELD`, `HOOK_INSTALLED`, `KEYS_SEEN`, `TRIGGERS_SEEN`, `OWN_SEEN`, `INJECTED_SEEN`, `CHORD_KEY_SEEN`, `LAST_MODS`, `LISTENING`, `GENERATION` | `dictation/hotkey.rs:310` to `:350` | the dictation hook's install and its callback |
| `KEYS_SEEN` | `snippets/expander.rs:609` | the snippet hook's callback |
| `MADE` | `real_platform.rs` | the process's one `RealPlatform::new` (`tests/platform.rs`) |
| `START` | `snippets/expander.rs:939` | the first `now_ms` call |
| `PREVIOUS_FOREGROUND` | `summon.rs:28` (Windows), `summon.rs:31` (elsewhere) | every summon and restore |
| `WATCHING` | `commands/store.rs:74` | the store's idle watchdog |
| `LIVE`, `BLOCKS`, `MADE`, `PEAK` | `resources.rs` | every allocation, in a binary whose allocator is `resources::Counting` (the app, `tests/memory.rs`); `PEAK` also `resources::reset_peak` |
| `SPAWN_LOCK`, `COUNT` | `helper.rs` | every process start; held only while one is created, so it carries nothing from one test to the next |
| `KEPT` | `com.rs` | the first `com::winrt` off the UI thread, which keeps the multithreaded apartment for the process (`tests/mta.rs`) |

Per-thread state is not listed: `desktops.rs:341`, `everything_ipc.rs:90`,
`com.rs`'s initialisation count and the snippet hook's `HOOKED` are
`thread_local!`, one copy per thread.
