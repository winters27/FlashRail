<!-- markdownlint-disable MD013 MD033 MD041 -->
<p align="center">
  <img src="docs/media/logo.png" width="96" alt="FlashRail logo">
</p>

<h1 align="center">FlashRail</h1>

<p align="center">
  <strong>The open-source Raycast alternative for Windows.</strong><br>
  Open apps, find files, run Raycast extensions, ask your own AI, and talk instead of typing.<br>
  Free. A native Rust app, with no browser hiding inside.
</p>

<p align="center">
  <a href="https://github.com/winters27/FlashRail/releases/latest"><strong>Download for Windows 11</strong></a> · <a href="docs/guide.md">User guide</a> · <a href="docs/compare.md">Comparisons</a>
</p>

<p align="center">
  <img src="docs/media/hero.webp" width="100%"
    alt="FlashRail in use: it opens with a clock, weather and an extension's widget, finds Terminal, switches dark mode, answers 18% of 240, then runs the Pokédex extension from Raycast's store">
</p>

<p align="center"><sub>Recorded on a real Windows 11 desktop, at normal speed.</sub></p>

<table align="center">
  <tr>
    <td align="center"><h3>28 ms</h3>from pressing the key<br>to being open</td>
    <td align="center"><h3>34 ms</h3>from typing a letter<br>to the finished list</td>
    <td align="center"><h3>70 MB</h3>of memory at rest,<br>with your whole PC listed</td>
    <td align="center"><h3>$0</h3>for all of it,<br>with no paid plan</td>
  </tr>
</table>

## Lighter than Raycast

<img src="docs/media/numbers.png" width="100%"
  alt="In the background for five minutes: memory, FlashRail 70 MB and Raycast 404 MB. Processor time, 0.1 and 2.9 seconds. Programs running, 2 and 10. Space on disk, 215 and 543 MB">

| | FlashRail | Raycast for Windows |
| --- | --- | --- |
| **Price** | Free | Free, or $10 a month for Pro |
| **Source code** | Open | Closed |
| **Raycast extensions** | Many, from the same store | All of them |
| **Use your own AI key** | Free | Needs Pro |
| **AI running on your own PC** | Free | Needs Pro |
| **Speech to text** | Free, no word limit | 2,000 words free, then Pro |
| **Clipboard history** | As long as you like | 3 months free, then Pro |
| **Themes** | Eight, free | Custom themes need Pro |
| **Widgets** | Yes | Yes |
| **Mac version** | No | Yes |

<sub>Raycast's side is from its <a href="https://www.raycast.com/pricing">pricing page</a> and manual on 12 December 2026.</sub>

## Faster than Everything

<img src="docs/media/everything.png" width="100%"
  alt="Finding files: one word in the same 530,000 files, FlashRail 0.1 ms and Everything 9.3 ms. Several words, 2.2 and 9.3 ms. Typing a letter until the list is finished, 34 and 101 ms. Memory with the whole PC listed, 70 and 520 MB">

FlashRail keeps its own list of every file on your PC and puts the one you most likely want at the top. It forgives typos, and it never needs administrator rights.

It leaves junk folders out unless you ask for them, so on our PC it lists 1.5 million files where Everything lists 6.3 million. If you want every last system file, Everything is still great at that. [How we measured](docs/compare.md).

## Talk instead of typing

<img src="docs/media/dictation.png" width="100%"
  alt="FlashRail's Dictation settings, with two speech models that run on your PC, and cloud transcription under More engines">

Press a shortcut in **any app**, speak, and your words are typed where your cursor is. It's built in: pick a speech model once and you're set.

- **Private by default.** A speech model runs on your own PC, so your voice never leaves it. Once it has downloaded (520 MB or 640 MB), it works offline.
- **Pick your model.** Parakeet and Cohere Transcribe for speed, or four sizes of Whisper.
- **Or use your own key.** OpenAI, Groq, OpenRouter, or a server you run.
- **No word limit, no subscription.** You can also look back through everything you've said.

## Raycast's extensions and widgets

<img src="docs/media/extension.png" width="100%"
  alt="The Pokédex extension from Raycast's store running in FlashRail">

This is the Pokédex extension straight from Raycast's store, running in FlashRail. Browse the store from the launcher, pick one, and install it there.

Each extension has to ask before it uses the internet, your files or other programs. Some only work on a Mac, and a few features are still missing. [See what works](docs/extensions.md).

<img src="docs/media/widgets.png" width="100%"
  alt="FlashRail's widgets: a clock with the week, a world clock with London and Tokyo, and the weather for the next hours">

Widgets sit right under the search bar: clock, world clock, weather, what's playing, and any widget your extensions bring.

## Your own AI, if you want it

Type a question, press Tab, and read the answer right there. Longer chats get their own window.

Use a key from **OpenAI, Anthropic, Google, xAI or OpenRouter**, your **Claude Code** login, or a model on your own PC through **Ollama** or **LM Studio**. It asks before it changes anything on your PC. Don't want AI? Leave it off, and it stays out of your way.

## Everything else in the box

| | |
| --- | --- |
| **Screenshots** | Grab an area, draw on it, record it, copy the text in it, or capture a whole scrolling page |
| **Clipboard** | Find anything you copied. Passwords from password managers are never saved |
| **Windows** | Switch, snap and arrange your open windows, and bring back whole layouts |
| **Typing** | Short words that expand into long text, emoji, and reading aloud |
| **Quick answers** | Sums, percentages, units, dates and colors as you type |
| **Controls** | Volume for each app, Wi-Fi, Bluetooth and dark mode |

<img src="docs/media/themes.png" width="100%"
  alt="FlashRail's Appearance settings with its themes: Spectral, Frost, Frost Light, Oilslick, Graphite, Ember and more">

## Tested by breaking it

A program that lists every file on your PC has to survive crashes and power cuts. So we run FlashRail's file search through thousands of simulated PCs that keep failing on purpose.

| Simulated PCs | Things that happened to them | Crashes and power cuts | Searches checked | Wrong answers |
| ---: | ---: | ---: | ---: | ---: |
| 10,000 | 10,000,000 | 429,444 | 435,394,345 | **0** |

<sub>Run on 12 December 2026 against this version. Another 5,800 automatic tests cover the rest of the app.</sub>

## Get it

**[Download FlashRail for Windows 11](https://github.com/winters27/FlashRail/releases/latest)**, then open the `setup` file. There are no questions to answer and no administrator password: it installs in about ten seconds and opens.

Tap the **Windows key** to use it. A short welcome helps you pick your shortcut, look and widgets. Win + E, Win + R and the rest still work as before.

> [!NOTE]
> Windows may say it "protected your PC", because the installer isn't signed with a paid certificate yet. Choose **More info**, then **Run anyway**.

When there's a new version, an **Update** button appears at the bottom of the launcher. One click downloads it, checks it really came from here, and reopens FlashRail on the new version.

Don't like it? Remove it from Windows' installed apps. It asks whether to keep your settings, and leaves nothing running behind.

<details>
<summary>Build it yourself</summary>

You need [Node](https://nodejs.org) 20 or newer, the [Visual Studio C++ build tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) and [Rust](https://rustup.rs).

```powershell
git clone https://github.com/winters27/FlashRail
cd FlashRail
npm install
npm --prefix host install
npm run host:build
cargo build --workspace --release --all-features
.\target\release\flashrail.exe
```

`npm run installer` makes the setup file. See [Building and testing](docs/developing.md).

</details>

## Common questions

**Is there an open-source alternative to Raycast for Windows?**
Yes, FlashRail. It's a free launcher for Windows 11 that runs extensions from Raycast's own store.

**Is there a launcher written in Rust?**
FlashRail is. The search, the windows and everything you see are Rust. There's no Electron and no web page inside. Extensions run in Node, because that's what Raycast extensions are written for.

**Can it replace Everything, PowerToys Run or Flow Launcher?**
For opening apps and finding files, yes. It also does clipboard history, screenshots, window layouts, speech to text and AI in the same place.

**Does it send my data anywhere?**
Your files, clipboard and voice stay on your PC. Something only goes out when you use a feature that needs it, like a web search, an extension, the weather or a cloud AI you set up, and when FlashRail checks for an update.

**Does it work on Windows 10, Mac or Linux?**
Not today. Windows 11 only.

## More

[User guide](docs/guide.md) · [Extensions](docs/extensions.md) · [Comparisons and how we measured](docs/compare.md) · [AI tools (MCP)](docs/mcp.md) · [Building and testing](docs/developing.md) · [Contributing](CONTRIBUTING.md)

Free under the [AGPL-3.0 license](LICENSE). Third-party licenses are in [resources/NOTICE](resources/NOTICE). FlashRail is independent and isn't connected to or endorsed by Raycast, voidtools or Nintendo, whose names and artwork belong to them.

Copyright (c) 2026 Brandon Winters.
