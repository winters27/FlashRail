<!-- markdownlint-disable MD013 MD033 MD041 -->
<p align="center">
  <img src="docs/media/logo.png" width="112" alt="FlashRail">
</p>

<h1 align="center">FlashRail</h1>

<p align="center">
  <strong>The open-source Raycast alternative for Windows.</strong>
</p>

<p align="center">
  Raycast's extensions and their widgets included. Your own AI, if you want one.<br>
  Native Rust from the search index to the pixels, with no browser inside.
</p>

<p align="center">
  <a href="https://github.com/winters27/FlashRail/actions/workflows/verify.yml"><img
    src="https://img.shields.io/github/actions/workflow/status/winters27/FlashRail/verify.yml?branch=main&label=verify"
    alt="verify"></a>
  <a href="LICENSE"><img
    src="https://img.shields.io/github/license/winters27/FlashRail"
    alt="AGPL-3.0"></a>
  <a href="https://github.com/winters27/FlashRail/stargazers"><img
    src="https://img.shields.io/github/stars/winters27/FlashRail?style=flat"
    alt="stars"></a>
  <img src="https://img.shields.io/badge/native-Rust%20%2B%20GPUI-CE422B?logo=rust&logoColor=white"
    alt="Native Rust and GPUI">
  <img src="https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white"
    alt="Windows 11">
</p>

<p align="center">
  <a href="#build-it">Build it</a>
  &nbsp;·&nbsp;
  <a href="docs/guide.md">Guide</a>
  &nbsp;·&nbsp;
  <a href="docs/extensions.md">Extensions</a>
  &nbsp;·&nbsp;
  <a href="docs/mcp.md">MCP</a>
  &nbsp;·&nbsp;
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <img src="docs/media/hero.png" width="860"
    alt="FlashRail's welcome, with the launcher and its widgets: a clock, the weather and the song that is playing">
</p>

Tap the **Windows key**, type, press Enter. FlashRail finds apps, files, open
windows, settings and clipboard history, and then does something with them:
rename the file, tile the window, paste the third thing you copied, ask a
question, run an extension. Win + E, Win + R and the rest keep working.

> [!NOTE]
> FlashRail has no installer yet. It runs every day on real machines, and for
> now you [build it yourself](#build-it). The releases on this repository are
> **Sill**, the earlier app FlashRail replaces.

## Raycast's extensions, on Windows

<img src="docs/media/extension.png" width="620"
  alt="An extension's grid of colours drawn in the launcher, with its action and shortcut along the bottom">

Search Raycast's own store from the launcher and install from there. Each
command runs in a Node worker of its own, and what it describes is drawn by
FlashRail's native lists, grids, forms and details, with the same keys as
everything else.

- **Widgets too.** An extension's widgets sit in your row beside the built-in
  ones.
- **You decide what they touch.** An extension asks before it uses the network,
  your files or other programs, and you can take any of it back.
- **Scripts as well.** Raycast script commands in PowerShell, cmd, bash or
  Python run as they are.

Not every extension works. Some need macOS, and part of the API is not here
yet. [The extension guide](docs/extensions.md) lists support name by name, and
the build fails if that list stops matching the code.

## Widgets under the search bar

<img src="docs/media/widgets.png" width="860"
  alt="Choosing widgets: the launcher's row on top, and a clock, world clock, weather and now playing to pick from">

A clock, a world clock, the weather, and what is playing with its cover and
buttons, plus whatever your extensions bring. Drag to move them, drag the gap to
resize them. They show until you type.

## Your own AI, if you want it

<img src="docs/media/chat.png" width="860"
  alt="The chat window: a question about code, the file the model read, and its answer with a code block">

Type a question, press Tab, and it is answered in the launcher. A chat window
holds the longer ones.

- Use your own key for **OpenAI, Anthropic, Google Gemini, xAI or OpenRouter**,
  any server that speaks OpenAI's API, your **Claude Code** install, or a local
  model through **Ollama**.
- Windows encrypts the keys on your PC.
- The model can read what you share with it. Anything that changes your machine
  waits for you to approve it.
- [MCP servers](docs/mcp.md) add their tools to the action panel, and FlashRail
  can be an MCP server itself.

Leave it off and nothing about the rest changes.

## Fast, and quiet

FlashRail keeps its own index of your drives instead of asking Windows Search.
On a drive holding 1,461,118 files and folders, the index answers in:

| Query | Half of them within | 95% within |
| --- | ---: | ---: |
| One word | 0.03 ms | 0.21 ms |
| Several words | 0.35 ms | 0.74 ms |
| A word with a typo | 0.51 ms | 0.98 ms |
| An extension filter | 0.02 ms | 0.12 ms |

A new file can be found about 41 ms after it is written. Hidden, the launcher
woke the processor zero times and wrote nothing to disk over the five seconds
measured.

<sub>Release build, one Windows 11 PC, 9 December 2026, 20 results a query. The
times are the index's own, before drawing. The harness is
<a href="crates/flashrail-index/tests/f17_measure.rs">f17_measure.rs</a>.</sub>

## Everything else it does

<img src="docs/media/capture.png" width="620"
  alt="Picking an area of the screen, with drawing tools beside it and Pin, Save, Record and Copy under it">

| | |
| --- | --- |
| **Screenshots** | Pick an area, draw on it, pin it, record it, read its text or a QR code, or scroll a long page into one picture |
| **Clipboard** | Text, images and files, searchable and pinnable. What password managers mark as confidential is never kept, and text that looks like a secret is skipped |
| **Dictation** | Hold a key and talk. Speech is turned into text on your PC, or by a service you choose |
| **Windows** | Switch, tile and move open windows, and save whole arrangements as workspaces |
| **Text** | Snippets that expand as you type, quicklinks, emoji, and reading aloud |
| **Answers** | Sums, units, dates and colours, as you type them |
| **Controls** | Volume per app, audio output, Wi-Fi, Bluetooth and dark mode |

## Make it yours

<img src="docs/media/themes.png" width="860"
  alt="Eight themes to choose from, each shown as a small launcher, and a switch between the expanded and compact window">

Eight themes, a full window or just the search bar, and every shortcut can be
changed. Press `?` on an empty search field to see the ones you have.

## Build it

You need Windows 11, Node 20 or newer, the Visual Studio C++ build tools, and
[rustup](https://rustup.rs), which fetches the compiler this repository pins.

```powershell
git clone https://github.com/winters27/FlashRail
cd FlashRail
npm install
npm --prefix host install
npm run host:build
cargo build --release -p flashrail-supervisor -p flashrail-native
.\target\release\flashrail.exe
```

`flashrail.exe` stays in the background and starts the launcher,
`flashrail-app.exe`. The first start walks you through the key that opens it,
the look, and your widgets. [Developing FlashRail](docs/developing.md) covers
testing and measuring.

## Ask for things from outside

```text
flashrail://run/flashrail.launch?target=C:\Users\me\Notes
flashrail run flashrail.file.recycle C:\Users\me\old.txt
```

Anything that changes your machine shows the whole action and its target, and
waits for your yes.

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) is the
architecture, and it is short. Changes pass `npm run verify`.

FlashRail is the app in `crates/`. `src-tauri/` and `src/` hold Sill 0.4.8, the
earlier version, kept as it was.

## License

FlashRail, and Sill from 0.4.0, are licensed under
[AGPL-3.0-only](LICENSE). Sill up to 0.3.0 remains under the MIT License.
Third-party terms are in [resources/NOTICE](resources/NOTICE).

FlashRail is an independent project. It is not affiliated with or endorsed by
Raycast, whose name and store belong to Raycast Technologies. The pictures on
this page use sample data.

Copyright (c) 2026 Brandon Winters.
