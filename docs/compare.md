# FlashRail compared

FlashRail is a free, open-source launcher for Windows 11, written in Rust. People
usually come to it from Raycast, Everything, PowerToys Run or Flow Launcher. This
page says where it is better, where it is not, and how each number was measured.

## FlashRail and Raycast

Raycast is a launcher for Mac and Windows with a large extension store and a paid
Pro plan. FlashRail runs extensions from that same store, on Windows only.

| Left alone for five minutes | FlashRail | Raycast 2.16.2 |
| --- | ---: | ---: |
| Memory | 69.5 MB | 403.5 MB |
| Processor time | 0.125 s | 2.906 s |
| Programs running | 2 | 10 |
| Space on disk | 215 MB | 543 MB |

| | FlashRail | Raycast for Windows |
| --- | --- | --- |
| Price | Free | Free, or $10 a month for Pro |
| Source code | Open | Closed |
| Raycast extensions | Many, from the same store | All of them |
| Your own AI key, or AI on your PC | Free | Needs Pro |
| Speech to text | Free, no word limit | 2,000 words free, then Pro |
| Clipboard history | As long as you like | 3 months free, then Pro |
| Themes | Eight, free | Custom themes need Pro |
| Mac version | No | Yes |

Raycast's side is from its [pricing page](https://www.raycast.com/pricing) and
manual on 12 December 2026.

Choose **FlashRail** if you want open source, your own AI key or a local model
without paying, unlimited speech to text, or something light.

Choose **Raycast** if you need every extension to work, a Mac version or shared
team features.

## FlashRail and Everything

Everything lists the files on your drives and finds them by name. FlashRail does
that too, and is also a launcher.

Both apps were given the same four folders (`C:\Windows`, `C:\Program Files`,
`C:\Program Files (x86)` and `C:\ProgramData`) with nothing left out: 531,548
files and folders in FlashRail, 548,555 in Everything. Each time below is the
middle one of all the searches of its kind.

| Search for the first 20 | FlashRail | Everything 1.4.1 |
| --- | ---: | ---: |
| One word | 0.12 ms | 9.25 ms |
| One letter | 0.44 ms | 3.76 ms |
| Several words | 2.22 ms | 9.34 ms |
| By file type | 0.03 ms | 0.70 ms |
| By folder | 11.8 ms | 27.5 ms |
| By size or date | 0.03 ms | 0.53 ms |

Everything also counts every match, which FlashRail does not, and that is part of
the difference.

On the screen, with the whole PC listed, from pressing a letter:

| | FlashRail | Everything 1.4.1 |
| --- | ---: | ---: |
| First change in the list | 28 ms | 87 ms |
| List finished | 34 ms | 101 ms |
| List finished, 19 letters of 20 within | 89 ms | 142 ms |
| Memory | 69.5 MB | 519.7 MB |

Here each app listed what it normally would: 1.5 million files and folders in
FlashRail, which leaves out junk such as `node_modules`, and 6.3 million in
Everything.

Choose **Everything** if you want a full table of every file, including system
files, with columns to sort. FlashRail is slower when it is told to list
everything: after 14 minutes it was still sorting the full 6.3 million, which
Everything had ready in about 7.

## FlashRail, PowerToys Run and Flow Launcher

These two are open source as well. We have not measured them side by side, so
there are no numbers here. What FlashRail adds is Raycast's extensions and
widgets, its own file search, clipboard history, screenshots, window layouts,
speech to text and AI in one app.

## How we measured

- **When and where:** 12 December 2026, one Windows 11 PC with a Ryzen 7 5800X3D,
  an RTX 3080 Ti and a 4K screen. Release builds.
- **At rest:** both launchers running side by side and not touched for five
  minutes. Memory is what belongs to each app alone, added over all its programs,
  read ten times.
- **On the screen:** a script pressed real keys and read the pixels of the result
  list about every 8 ms. Opening was timed 25 times and typing over 84 letters of
  ten searches. "Finished" means nothing in the list changed for another quarter
  of a second.
- **Searches:** FlashRail's come from
  [f17_measure.rs](../crates/flashrail-index/tests/f17_measure.rs). Everything's
  were timed through its own interface for other programs, without drawing.
- **Raycast's typing speed** was not measured.

Numbers on your PC will differ. If you measure something else, open an issue and
we will add it.

## The simulated PCs

FlashRail's file search is tested against a simulated PC whose files keep being
made, moved, renamed and deleted while it crashes, loses power, fills its disk or
refuses to answer. Every answer is checked against a simple version known to be
right. Each simulated PC can be replayed exactly from its number, so any failure
can be repeated and fixed.

| 12 December 2026 | |
| --- | ---: |
| Simulated PCs | 10,000 |
| Steps taken on them | 10,000,000 |
| Crashes and power cuts | 429,444 |
| Searches checked | 435,394,345 |
| Wrong answers | 0 |
| Histories of changed folder settings, checked apart | 500,000 |

The test is `index_equals_model_real_long` in
[harness.rs](../crates/flashrail-index/tests/harness.rs).
