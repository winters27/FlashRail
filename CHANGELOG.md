# Changelog

User-visible changes in each FlashRail release, which was called Sill up to 0.4.8. Entries use standard feature names
and describe the result rather than reproducing commit messages.

`.github/workflows/release.yml` reads the section for the version being tagged
and uses it as the release body, and it refuses to build if the section is not
there. So the order is: `npm run version:set 0.2.0`, write the section below,
commit, then tag.

To write one, start from the diff rather than from memory:

```bash
npm run changelog -- research
```

That prints where the work went, what modules appeared and went away, the new
IPC surface, the dependencies added, and every commit body in full. Use the
relevant subset under recognizable feature labels, with measured results where
available.

## 0.6.0

- **AI Chat & Quick AI:** Native AI Chat now runs directly in FlashRail, with inline Quick AI answers in the launcher (press Tab), Anthropic Claude support alongside Google Gemini and OpenAI, automatic key detection and live model lists showing free vs. paid pricing and per-chat spend, multiple keys per service, thinking effort controls, standing instructions, and full conversation rail management (pin, rename, search, export, edit, and retry in place).
- **Smarter AI tools:** AI Chat can now inspect drive free space, RAM, battery, CPU, displays, running processes, and folder-scoped file sizes/dates, search the web through DuckDuckGo when no SearXNG URL is set, read web pages safely, and pop approval cards for file actions like moving installers to the Recycle Bin.
- **Dedicated Dictation worker:** Local speech models (Cohere Transcribe and Parakeet) now run in a separate `FlashRail Dictation` child process (`flashrail-dictation.exe`) that unloads cleanly after idle time and returns all ONNX memory to Windows immediately, shrinking `flashrail-app.exe` by 21 MB. Settings > Dictation adds a **Keep model warm** slider (default 30 seconds) and an **Unload now** button.
- **Richer Now Playing widget:** Unwraps WebView2 apps (such as StreamNook) to show the real host app name and icon instead of `msedgewebview2`, displays extra album/subtitle metadata when available, uses the real app icon tile when cover art is absent, and adds a corner app badge over album art.
- **Drives & paths above Web Search:** Mounted USB drives, SSDs, and HDDs are now searchable directly by drive letter, volume label, or storage type above Web Search, and typing a drive or folder path puts opening that path and its matching files above Web Search.
- **Launcher, file index & polish:** Fixed a Windows activation race that could leave the launcher visible without keyboard focus while churning the file index (cutting shown-state index CPU from 65% to 14% and hidden idle to 0.1%), quieted Settings notices without the side stripe, restored native Control Panel icons and distinct Store/Settings icons, added retry backoff and a **Review** badge for parked extension updates, and fixed Gemini 3+ tool-call streaming and 503 overload retries.

## 0.5.0

Sill is now **FlashRail**: a new native Windows app, with no browser inside.

- **Files:** Finds them by itself, so Everything is no longer needed.
- **Widgets:** Clock, weather, music and more under the search bar.
- **Extensions:** Raycast extensions and their widgets, from the same store.
- **Dictation:** Parakeet and Cohere Transcribe, running on your PC.
- **Screenshots:** New markup, scrolling capture, recording and pinning.
- **Updates:** One click on the Update button in the launcher.

If Windows says it "protected your PC", choose **More info**, then **Run
anyway**.

**Coming from Sill?** FlashRail installs beside it with fresh settings. Remove
Sill from Windows' installed apps when you're ready.

## 0.4.8

- **Screenshots:** The screen freezes the moment you press the capture key,
  so whatever you were hovering, a tooltip or an open menu, is still there
  to select. An area capture takes its picture from that frozen screen, which
  also ends the faint outline of the selection box that could show up in it.
- **Dictation:** Parakeet is a new local model, listed between small.en and
  medium.en. It runs inside Sill with no separate server, loads the first
  time you dictate and lets go after 30 idle minutes. In tests with long
  pauses it kept every sentence where Whisper dropped some. Vocabulary has no
  effect on it. It makes sill.exe about 22 MB larger.
- **Dictation:** Pasted text goes to the window you were in when you started
  dictating. If Windows refuses the paste, the text is on the clipboard and
  the pill says Copied.

## 0.4.7

- **Screenshots:** Clicking a window to capture it takes exactly the window
  you see. The picture used to start a few pixels left of the window, so a
  band of the invisible resize border ran down the left edge and the same
  width was cut off the right, with a band across the top of a maximised
  window as well. The window previews in the switcher are fixed the same way.

## 0.4.6

- **Dictation:** The local whisper.cpp engine updates on its own schedule
  instead of waiting for a Sill release. When a newer stable build is out,
  Settings shows a dot on Dictation and an Update button at the top of the
  Local server card; nothing installs until it is pressed. The new build
  downloads beside the current one and has to match GitHub's published
  checksum, still accept every option Sill starts it with, and load your model
  before it replaces anything. A dictation being transcribed finishes first.
  A build that fails is removed, the previous engine keeps running, and the
  card says what went wrong.
- **Dictation:** A first local setup installs whisper.cpp's newest release,
  and falls back to 1.9.3 when GitHub cannot be reached or the newest will not
  load a model.
- **Dictation:** Transcriptions sent through OpenRouter are credited to Sill.

## 0.4.5

- **Shortcuts:** Alt+Space can be recorded as a key again, including as the
  summon key. Pressing it in a Settings key recorder used to open the
  window's system menu, which cancelled the recording, and the Space never
  reached the recorder.
- **Launcher:** The AI model pill in the search bar has more room around the
  service mark and the model name.

## 0.4.4

- **Themes:** Each card in the Appearance theme picker previews its own
  theme. The selected row, the text colour and the colour wash on every card
  used to follow whichever theme was applied, so with Oilslick on, all seven
  cards showed Oilslick's wash, and Frost Light's pale card had white text.
  The glass and chroma sliders and the chosen font still carry into the
  previews.
- **Launcher:** The Sill menu button in the bottom left sits flat on the
  footer, like the Open and Actions keys beside it, and lights only on hover
  or while its menu is open.

## 0.4.3

- **Glass:** The fine crosshatch on the window, the action panel, menus and
  the glass controls is gone, on every dark theme. Flat tints were painted
  as one-colour gradients, which the browser engine dithers into a
  two-pixel checker on near-black; they are plain colours now, the same
  shade. Measured 1:1 on the release build, 2x2 checker energy on the
  action panel went from 0.939 to 0.002 and on the launcher from 0.206 to
  0.020.
- **Launcher modes:** Escape in the window switcher followed by the summon
  key opens the root list again instead of the switcher. Pickers, the
  window switcher, system controls, selection actions and the key sheet
  return to the root list once they are done or the launcher hides; lists
  you browse, like clipboard history, still reopen where you left them.
  "Return to the root list" now applies to every mode except a running
  extension, an AI answer or script output. Enter pressed straight after
  typing opens a result for what you typed, never one from the previous
  list, and a clicked row followed by Enter runs once. The footer names what
  Enter does (Switch, Send, Paste, Quit, Move Here) and shows your own
  actions key.
- **Keys:** Delete, `?` and Tab typed into the action panel's filter edit
  the filter; Delete there used to forget the conversation underneath.
  Home and End move the cursor when there is text in the search field.
  Ctrl+Z undoes the last action only while the field still shows what it
  showed when the action ran, and says so. Ctrl+C with text selected in
  clipboard history copies that text. On the key sheet, arrows scroll and
  Escape goes back to where it opened.
- **Approvals:** An Enter that arrives as an approval card appears no longer
  allows it: Allow is greyed for the first 0.7 s, and Shift+Enter or a held
  key never allows. This covers the launcher, AI mode and the AI Chat
  window. The AI asks before reading clipboard history. An extension's
  permission card says when a yes is remembered for that extension.
- **Recycle Bin:** Move to Recycle Bin never deletes permanently. A file on a
  network share, removable drive, CD or RAM disk is refused with a message,
  and one too large for the bin is kept.
- **Settings:** The window fits the screen the pointer is on, including a
  portrait second monitor. The sidebar is grouped into Search, Text, AI,
  Capture & Voice and System. Reset resets only what that panel shows, never
  turns Private mode off, and Web has its own. Enter in the settings search
  opens the first result. Removing an AI provider, an extension, an MCP
  server or an AI Chat conversation asks for a second click. Disabled rows
  are skipped by the keyboard, and screen readers hear the selected panel,
  saves and the result count.
- **Extension store:** When an install grants modules the consent screen did
  not list, the install line names them.
- **Screenshot editor:** Escape with marks on the picture asks first; a
  second Escape within 2 s discards. Closing the editor, including Alt+F4,
  forgets the screenshot.
- **File search:** Typing a query Everything has no hits for no longer opens
  a console window that closed the launcher mid-typing. The command-line
  fallback runs only when Everything cannot be reached, hidden and with a
  time limit.
- **Window switcher and file results:** The list takes the full width until
  there is a preview to show, instead of sitting in the top left beside an
  empty third.
- **Quiet when hidden:** Hiding the launcher from an AI conversation stops
  the orb at once: 0.35% of a core in the 18 s after hiding, down from
  18.8%. Clock widgets stop while hidden, and switching dictation off stops
  its speech engine.
- **Other windows:** A theme change reaches the dictation pill, screenshot
  editor, pins and notes the next time they open. The dictation pill and the
  tray menu appear on the screen in use, inside its taskbar. Confetti is
  skipped under reduced motion.

## 0.4.2

- **Recording a hotkey:** Setting a key while it is still held no longer
  fires it. Recording Alt+Home as the summon key used to summon the launcher
  over the Settings window the moment the key repeated, because the new
  binding was armed on the key-down that recorded it. A chord whose key is
  down when it is bound now waits for that key to be released.

## 0.4.1

- **Clipboard:** Sill no longer empties the clipboard or writes over a copy
  you made while it was working. A shortcut that reads the clipboard
  (Ctrl+Alt+J, K, R by default) pressed with a picture or a file list on the
  clipboard used to leave it empty; a copy made during a transform or a
  snippet paste used to be replaced by the older text Sill put back. Sill now
  keeps the number Windows gives every clipboard change, restores only when
  the last change was its own, and never restores by emptying. Extensions
  and the AI reading the selection, and snippets with a `{selection}`
  placeholder, no longer leave Sill's own copy on your clipboard. A dictated
  transcript that is pasted is no longer recorded in clipboard history as
  though you had copied it. Every write Sill makes to the clipboard, and
  every change the history watcher sees, is one line in `sill.log` with the
  change numbers around it, so a copy that goes missing can be placed
  against what Sill was doing at that moment.
- **Widgets:** The "This machine" widget is gone, and so is the live CPU, RAM
  and Sill MB line under the Widgets row. While the launcher is open, Sill no
  longer walks every process once a second: with the launcher visible on an
  empty query for 60 s, the release build measured 0.21% of one core, down
  from 5.04% on 0.4.0 with the widget pinned, and 5,096 context switches
  instead of 12,752 (`Get-Counter '\Process(sill)\% Processor Time'
  -SampleInterval 1 -MaxSamples 60`, same machine, same day). Clock, World
  clock and Weather are unchanged; a pinned "machine" entry in an existing
  preferences file is ignored.
- **Chrome:** Every floating surface wears the same glass: the launcher's
  popovers, the model chip and menu button, the clipboard bar's filters, the
  store filter, the tooltip, the AI composer and permission card, the
  screenshot editor's toolbar groups, the dictation pill, and the model pill
  in the AI Chat window, which moved from the foot of the side rail into the
  title bar. The Settings, AI Chat and screenshot editor title bars have no
  band of their own any more: the sidebar's line runs to the corner and a
  conversation scrolls under the bar. When one of those windows is behind
  another, its glass goes out.
- **Icons:** The settings panels and the launcher's own rows draw Phosphor
  icons, white on a coloured tile, in place of the rendered plaques and the
  hand-drawn line glyphs. Fourteen muted hues, with related panels sharing
  one. The clipboard kinds and the AI timeline's step marks are Phosphor
  too. The 126 plaque images are gone from the app.

## 0.4.0

- **Search performance:** Search no longer enumerates open windows on every
  keystroke. With 276 open windows, search now takes 22 ms; the previous path
  measured 151 ms for the middle keystroke and 909 ms in the worst case. The
  window list refreshes immediately after the query.
- **Navigation icons:** Extension and settings views now show the icon of the
  item that opened them. The root search view uses a magnifier.
- **Launcher menu:** Sill's logo now identifies the menu button in the lower
  left.
- **Footer widgets:** Clock, battery, and weather widgets remain centered as
  widgets are added or removed.
- **Result actions:** Ranking, pinning, renaming, and shortcut assignment are
  available from each result's action panel and through automation.
- **Theme consistency:** Menus now use the active theme's accent treatment.
- **Extension details:** Detail views now render markdown images.
- **Default window size:** New installations open the launcher at 750 by 509.
  Existing custom window sizes are preserved.
- **License:** Sill 0.4.0 and later use AGPL-3.0-only. Versions up to and
  including 0.3.0 remain available under the MIT License.

## 0.3.0

**The last five things you opened lead the list.** Nothing typed, and what
you were just doing is at the top, under anything you pinned.

**A result is one line.** What used to sit under a name now sits beside it,
slightly larger and on the same baseline. An extension's command also says
which extension it came from, which it never did when the command had a
subtitle of its own: Pokédex's Nature command read "Nature, Mechanics" and
the word Pokédex was nowhere on the row.

**Scrollbars have no arrows.** Windows was drawing a stepper button at each
end of every scrollbar in the application.

**Screenshots in the extension store open.** Click one and it fills the
launcher. Escape puts it back where you were.

**Everything that can have an icon has one.** Every action in the panel, and
the launcher's own commands: Reload Sill Index, Save Workspace, Pick a
Colour, Read a QR Code and the capture commands all wore the gear from
whichever settings page their preferences happened to live on. Emoji wore
the Snippets mark while the emoji settings under it wore a smiley.

**The menu is your theme's colour.** It was the same black on every theme,
and it no longer draws a white ring around itself when it takes the keyboard.

**Confetti looks like paper.** It tumbles, shows its back as it turns, and
lands on the screen you summoned Sill on rather than across every monitor you
own. The first time you ever asked for it, it drew nothing at all.

**The launcher opens a little larger**, at 800 by 549. A fresh install only;
if you have ever changed the size, yours is the one that counts.

**The AI can search the web**, through a SearXNG instance you run yourself.
There is no address in the box to begin with, and with none it says so rather
than reaching for somebody else's server.

## 0.2.0

**A screenshot opens the editor.** It always could, and the setting saying so
was called "After taking one", which is not a thing anybody searches for. It is
now "Open the editor after taking one", it is on unless you turned it off, and
the picture still reaches the clipboard either way.

**The editor draws straight lines and solid shapes, and can put back what you
undid.** Boxes and ellipses fill as well as outline, Ctrl+Y and Ctrl+Shift+Z
both redo, and every tool has a letter: V picks a mark up, B is a box, L a line,
A an arrow, and so on down the row. Each tooltip says which.

**A colour can be taken out of the picture.** The pipette beside the swatches
reads the next pixel you click, and the colour it finds joins the six until you
close the window. The swatch after those opens the system picker for anything
else.

**A marked-up picture can go to a file, or be left floating on top of
everything.** Ctrl+S saves it. The pin is a small window that stays above other
programs until you press Escape or double-click it: drag it anywhere, scroll to
resize it. It is for reading one thing while working in another.

**A picture can be uploaded, with the link copied.** Off until you name a
service, and no account ships with Sill. Imgur needs a client ID you register
yourself; anything else takes an address, the form field to send under, and
where the link sits in the answer, which is the shape services already publish
for ShareX. This is the only thing Sill does that puts a picture of your screen
on a machine that is not yours, it never happens on its own, and private mode
refuses it exactly as it refuses a screenshot.

**A screenshot key that stops working now says why.** Sill takes a global key
two ways, its own keyboard watcher and a registration with Windows behind it,
and some keys Windows will not take at all: the Menu key is one, so it had one
layer instead of two, and nothing said so. The setting now does. A key the
watcher believed was still held could also be swallowed for a press with
nothing happening at all, not even in the program underneath; that is fixed,
and both dead ends write a line naming themselves in Sill's own log file, on
your machine. A screenshot blocked by a
window running as administrator reports itself the way the summon key already
did, instead of doing nothing quietly.

**The dictation pill stops flinching, and shows the wait as a row.** It was one
height while recording and a shorter one the moment it finished, and because it
sits centred in its own window it shrank from the top and bottom at once. It is
one size now, and while the model runs a pulse travels along a row under the
word rather than a shimmer crossing the word itself. It also stays painted:
Windows was being allowed to put that window's renderer to sleep, and it is the
one panel with no other way back on screen.

**Sill checks for updates through `sill.winters.app`, and the checks are
counted.** GitHub still holds the release and still serves the installer; the
address in the middle passes the question through unchanged so there is a way
to know roughly how many people run this, without accounts and without asking.
The count is the day plus a scrambled form of your address with the day mixed
into it, so it changes at midnight and no two days can be joined into a history
of one machine. Sill sends no identifier, the request is the one it always made,
and nothing about what you search for, copy or open is involved. The worker is
in the repository under `updates/`. If it is ever down, Sill asks GitHub
directly and updates carry on.

## 0.1.6

**The update offer shows a hand cursor.** It is the one thing along the bottom
row that can only be pressed with the mouse, and it looked like the labels
beside it, which name keys.

## 0.1.5

**Nothing in Sill itself changed.** To use, this is 0.1.4. What changed is how
a release is made: the build now creates its own release, waits for the tests
that ran on the same commit, and publishes only once they have passed. An
installer that reaches you has been through all of it.

## 0.1.4

**Sill notices a new version within half an hour of it existing.** The check
happens when you open the launcher and an answer used to last a full day, so a
Sill left open since the morning would say it was current all afternoon about a
version released at noon. The only ways out were the button in settings and a
restart.

**A newer Sill is offered as a pill on the bottom row.** It says what pressing
it does and which version it goes to, in one piece rather than a sentence and a
button, which together were wider than the row and arrived with the sentence cut
off mid-word.

## 0.1.3

**An update that fails to download can be tried again.** A download that did
not finish left Sill with nothing to press and no way to look again until it
was restarted, and settings described it as a failed check when the check had
worked. The update stays on offer, the button stays where it was, and settings
says what actually went wrong.

**The launcher stops narrating its own housekeeping.** Sill lets a command's
view go once nobody can see it, and the next time the window opened it said so
on the bottom line. It happens while the window is hidden, there is nothing to
do about it, and the list is already back on screen.

## 0.1.2

**No console window flashes any more.** Starting Sill ran a PowerShell query
while it built its index, and running an extension started Node, and neither
asked Windows to keep its console hidden. Both flashed a black window over
whatever you were doing. Nothing about either was ever meant to be looked at.

**Updates download from a link that is not rate limited.** The manifest pointed
at GitHub's API, which allows sixty unauthenticated requests an hour for a whole
address, so an update could fail with a 403 that explained nothing. It uses the
ordinary download link now.

**About says what is Sill's and what is not.** It credited the framework for the
index and the ranking, which are written here, and implied file search would
fall back to something if Everything were missing. Sill indexes the folders you
point it at; searching the whole disk is Everything's, and needs it running.

## 0.1.1

**Updating works.** An installed Sill can now see that a newer one exists.
The release carries the signed manifest the updater reads, which 0.1.0 shipped
without, so 0.1.0 is the last version that has to be replaced by hand.

Nothing else changed. This release exists to be the one 0.1.0 updates to.

## 0.1.0

The first build with an installer. Everything before this was cloned and
compiled.

**Dates add up.** `today + 3 weeks`, `days until 2026-12-25` and one date
minus another are answered in the list the way a sum is. A date typed on its
own is still a search, and a date that used to reach the calculator as a
subtraction, `2024-08-28` answering 1988, no longer does.

**Past sums come back.** Every answer you press Enter on is kept, fifty at
most, and `sums` lists them with Enter copying the answer again. Nothing is
read until the word is typed.

**A colour typed in one form is offered in the others.** `#ff8800`, `rgb()`
and `hsl()` each answer with the two forms they are not, drawn as a swatch,
and Enter copies. `Pick a Colour` reads one pixel off the screen through the
capture overlay and copies it as hex.

**Ask what time it is somewhere.** `tokyo time` answers with the clock there
and how far ahead it is, from the time zone table Windows already keeps. A
World clock widget shows the cities you choose, and its ticking is the
machine's own clock, so a pinned one costs nothing while the launcher is
hidden.

**One row asks everything to close.** `Quit All Applications` sends every
program with a window the close its own button sends, after saying how many
that is and asking. Anything with unsaved work puts up its own question, and
nothing is terminated. The desktop and Sill are left alone.

**Confetti.** Because it is Friday.

**A quicklink can open a program's own address once you say so.** A link to
`notion://` or another app scheme shows a switch in its editor; turned on, that
one link opens that one scheme. Web, mail and settings addresses never needed
it, the schemes that run code can never have it, and a file you import arrives
with every switch off.

**A clipboard entry can be named, and its text corrected.** Name This Entry
puts a name on a row in place of its first line, and Edit Text fixes the typo
in the thing you copied three times. Both can be taken back with Undo, and an
edit that would turn one entry into another is refused rather than merged.

**The model can be shown a corner of the screen instead of all of it.** A
request to read the screen can name a region, or ask you to drag one out on
the capture overlay, and the approval card says which it is about to read.

**Fonts, with a line set in each.** `font mono` lists the installed faces
whose names hold those words, each row drawn in itself, and Enter copies the
name. The list is read the first time it is asked for and held ten minutes.

**A display's resolution and refresh rate, from the list.** `resolution`
lists the modes the display can be in, `display 2 resolution` the second
display's, and Enter sets one. It asks whether to keep it and goes back by
itself after fifteen seconds if nobody answers, and Undo puts it back later.

**Draw your own window positions and put a key on each.** Settings, under
Shortcuts, takes layouts as fractions of the display: left 0, top 0, width
0.5, height 1 is the left half. Every layout is in the action panel on any
window, and a key sends the window in front to it.

**Tags.** Snippets and quicklinks take tags, a plain word finds a tagged
row, and `tag:work` keeps only those rows. On the clipboard `tag:work` is the
collection of that name.

**QR codes are read off the screen.** `Read a QR Code` drags a box over one
and copies what it says, and any picture in the clipboard history offers the
same from its action panel. What a code holds is copied and named, never
opened: a code on somebody else's page is an address nobody chose to follow.

**`content:` looks inside files.** `notes content:invoice` keeps the notes
that mention it, and each row shows the line rather than the path. Bounded on
purpose at two hundred files, half a megabyte of each and a third of a
second, and it stops the moment you type another letter.

**Convert a picture from its row.** Convert to PNG and Convert to JPEG write
a new file beside the original, so nothing is replaced and Undo simply
removes what was made. Sill reads whatever Windows reads, WebP included, and
HEIC once its two free Store extensions are installed.

**Search knows what changed instead of looking again.** A file created,
renamed or deleted patches the index in place, so a folder somebody is working
in stays current without the walk that used to follow every change. The index
and the ranker now agree on what counts as a match, which was the cause of
results that were found but sorted as though they were not.

**Tab finishes a path.** Typing part of a path and pressing Tab completes it as
far as every match agrees, the way a shell does, with a trailing separator on a
folder so the next Tab reads inside it.

**Three words narrow a file search.** `ext:pdf`, `size:>1mb` and `date:week`
filter what Sill's own index answers with, and they combine, so
`notes ext:md date:month` is the notes touched this month. One on its own is a
question too: `ext:pdf` lists the PDFs. Typing anything else is not slower for
them existing.

**Recently opened files are findable by name.** Windows keeps a note of
everything that has been opened and Sill reads it when a query asks rather than
watching it, so a document in a folder nobody added as a search root is still
one word away.

**The file under the cursor shows what is inside it.** A picture, or the first
screenful of text, once the selection has stopped moving. A path in a subtitle
says where a file is and not what it is, and two files with the same name in
two folders were two rows nobody could tell apart. Folders, programs, archives
and anything whose bytes are still in somebody's cloud are left alone: a
preview never downloads a file and never opens one it cannot show.

**Every action can be given a key, and the keys are listed.** Actions carry
their own shortcut rather than the launcher knowing about four of them, and
Settings > Shortcuts shows every action with the key that runs it, which
Backspace resets and Delete clears. Nothing that destroys anything ships with a
key by default.

**Renaming and moving a file are ordinary actions now**, so a key can be bound
to either, they appear in the activity log, and they can be undone from it.

**Text utilities and unit conversions answer in the row the calculator uses**,
and pressing Enter on an answer copies it.

**Windows, processes and the recycle bin are reachable.** The process list can
end a program, sleep and shut down are rows, and anything that cannot be taken
back asks first.

**Screen readers are told which row is highlighted.** The clipboard, the
extension store, and an extension's own list and grid were silent about it;
so were the three menus. Ten Windows tooltips are gone, replaced with the
window's own, which appear on focus as well as hover. Windows high contrast
gets a focus ring, a selected row and switches back, all of which it used to
delete along with every shadow.

**A hidden launcher does close to nothing.** Renderers suspend twenty seconds
after the window goes away, caches and timers stop when the feature they belong
to is off, dictation stops waking the machine at rest, and the clipboard
history and a conversation both stop growing without bound. Icons are extracted
once rather than once per search, and Node is looked for once rather than on
every extension activation.

**Failures say so.** Something that goes wrong now appears in the window and
keeps appearing until it stops, rather than only reaching `sill.log`. A panic
writes to that log, which in a packaged build is the only place anything can be
said at all.

**Timers are held by Windows, so Sill runs nothing while one is pending.**
Typing `remind me in 20 minutes to call Sam`, or `timer 5m tea`, offers a row
saying when it will arrive; pressing Enter writes a one-off scheduled task and
Windows does the waiting. Nothing in Sill ticks, the reminder survives Sill
being restarted, and the task deletes itself once it has fired. With no timer
set there is no task, so a machine with none of them is a machine where this
feature does not exist.

**Notes, as a prototype that is switched off.** One note at a time, in one
window, found by typing `note` and whatever you remember of it. There are no
folders, no tags and no formatting, which is why it is off in Settings under
General rather than on: turned off, Sill never opens the notes file at all. A
note that cannot be read costs that note rather than the file, and a file that
cannot be read at all is kept beside itself and said out loud rather than
quietly replaced.

**A string somebody else wrote is not an address Sill will open.** Text arriving
from a file, a clipboard entry or an extension is no longer treated as a link
just because it looks like one.

**Cloud files keep their icons without being downloaded.** A OneDrive
placeholder used to be fetched twice over just to draw a row. Paths longer than
260 characters are indexed rather than silently dropped, and a network folder
that is not there no longer holds up indexing while SMB gives up.
