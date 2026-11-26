"""Builds Flashrail's list of Windows Settings and Control Panel rows from what Windows says.

    python -I scripts/windows-settings.py --capture        read this PC's Windows into capture.json
    python -I scripts/windows-settings.py                  build list.json and history.json
    python -I scripts/windows-settings.py --take-headers F take the header probe's output F
    python -I scripts/windows-settings.py --check          fail on any byte a rebuild would change
    python -I scripts/windows-settings.py --cases          the script's own cases alone

Everything lives in `resources/windows-settings/` (SECTION-CS2 2.3), UTF-8 with no byte-order
mark, LF, keys sorted:

- `capture.json`: what this PC's Windows says (`--capture`, read-only on the machine): the newer
  settings search cache's entries, `SystemSettings.dll`'s page addresses paired with their pages
  by the code that references both, the names of groups and pages, the Control Panel applets,
  all 260 tasks of the task file in `shell32.dll.mun`, the consoles and what Windows Tools opens.
- `flashrail.json`: a person's decisions, from the build's proposals: each page's address, group
  and hardware kind, entry targets, Windows Security addresses, the header the probe read for
  every address (`--take-headers`), names, successors, retired ids and each condition kind's
  handling.
- `history.json`: every id the list ever shipped, with its last-shipped record. Ids are only
  added.
- `list.json`: the shipped list, embedded by `settings_catalog`.

The build refuses to write anything unless every rule of 2.6 holds. `--check` rebuilds from the
committed inputs and compares bytes (run by `npm run verify:windows-settings`), then runs its
own cases on small fixtures. `--capture` and the header probe read the machine and are never run
by verify: a Windows update would turn verify red for nobody to act on.

The build also writes `target/windows-settings/to-confirm.json`, the addresses with no recorded
header, which `tests/probes/probe_settings_headers.rs` reads; and the pairing fixture
`pairing-fixture.bin`, a synthetic x64 image both this script and the Rust reader pair to the
table `flashrail.json` declares (CHECK-DELTA-CS2-R6-DESIGN M4).
"""

import hashlib
import json
import re
import struct
import sys
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HERE = ROOT / "resources" / "windows-settings"
TARGET = ROOT / "target" / "windows-settings"

SECURITY_HOST = "{6E6DDBCB-9C89-434B-A994-D5F22239523B}"
COMMAND_HOST = "{12B1697E-D3A0-4DBC-B568-CCF64A3F934D}"
FORM = "@{windows?ms-resource://Windows.UI.SettingsAppThreshold/SystemSettings/Resources/%s/DisplayName}"
NAMESPACE = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\ControlPanel\NameSpace"
CACHE_BOUND = 16 * 1024 * 1024
LEAST_PAGES = 120
NEEDS = ("none", "battery", "touchpad", "pen", "touch", "mobile")
HANDLINGS = ("check", "holds", "fails")


class Refused(Exception):
    """A rule failed: the message names what and why."""


# ---------------------------------------------------------------------------------------------
# Shared readers: the search cache and the PE pairing, pure over bytes, used by the capture and
# by the cases (the Rust reader does the same in `settings_catalog/`).
# ---------------------------------------------------------------------------------------------


def plain(value):
    """A cache value with every `{"Type": n, "Value": v}` wrapper taken off, at every level."""
    if isinstance(value, dict):
        if set(value) == {"Type", "Value"}:
            return plain(value["Value"])
        return {key: plain(inner) for key, inner in value.items()}
    if isinstance(value, list):
        return [plain(inner) for inner in value]
    return value


def cache_entries(text):
    """Every entry of a search cache's text, plain, its id without `.settingcontent-ms`.

    Elements that are not objects are skipped (the newer cache holds one stray string)."""
    data = json.loads(text)
    if not isinstance(data, list):
        raise Refused("the settings cache is not a JSON array")
    out = []
    for element in data:
        if not isinstance(element, dict):
            continue
        entry = plain(element)
        ident = entry.get("System.ParsingName")
        if not isinstance(ident, str):
            continue
        if ident.endswith(".settingcontent-ms"):
            ident = ident[: -len(".settingcontent-ms")]
        entry["System.ParsingName"] = ident
        out.append(entry)
    return out


def is_classic(ident):
    return ident.lower().startswith(("classic_", "aaa_classic_"))


def page_ids(entry):
    """An entry's page ids: `SettingPaths` in order, then the top-level page id."""
    pages = []
    for path in entry.get("SettingPaths") or []:
        page = path.get("System.Setting.PageID") if isinstance(path, dict) else None
        if isinstance(page, str) and page not in pages:
            pages.append(page)
    top = entry.get("System.Setting.PageID")
    if isinstance(top, str) and top not in pages:
        pages.append(top)
    return pages


PRINTABLE_RUN = re.compile(rb"(?:[\x20-\x7e]\x00){4,}\x00\x00")
ADDRESS = re.compile(r"ms-settings:[A-Za-z0-9_-]*")
PAGE = re.compile(r"SettingsPage[A-Za-z0-9_]*")


def pe_sections(data):
    """The machine and each section's (virtual address, raw offset, raw size) by name."""
    if len(data) < 0x40 or data[:2] != b"MZ":
        raise Refused("not an MZ image")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if pe + 24 > len(data) or data[pe : pe + 4] != b"PE\0\0":
        raise Refused("no PE header inside the file")
    machine, count = struct.unpack_from("<HH", data, pe + 4)
    if machine != 0x8664:
        raise Refused(f"machine {machine:#x} is not x64")
    optional = struct.unpack_from("<H", data, pe + 20)[0]
    table = pe + 24 + optional
    if table + 40 * count > len(data):
        raise Refused("the section table passes the end of the file")
    sections = {}
    for k in range(count):
        name, _, va, size, raw = struct.unpack_from("<8sIIII", data, table + 40 * k)
        if raw + size > len(data):
            raise Refused("a section's raw range passes the end of the file")
        sections[name.rstrip(b"\0").decode("ascii", "replace")] = (va, raw, size)
    for need in (".text", ".rdata"):
        if need not in sections:
            raise Refused(f"no {need} section")
    return machine, sections


def pair_pages(data, least=LEAST_PAGES):
    """`SystemSettings.dll`'s page addresses by the code that references them (N4, 6.3).

    In `.rdata`, every UTF-16 run of four or more printable ASCII characters ended by a NUL that
    is an `ms-settings:` address or a `SettingsPage` id, keyed by its RVA. In `.text`, every
    `48 8D` or `4C 8D` with a `[rip+disp32]` operand whose target is one of those strings. Each
    address reference takes the nearest page reference at most two references and 64 bytes
    before it. Answers `(strings, pages)`: every address string, and each page's aliases in the
    order the code names them."""
    _, sections = pe_sections(data)
    va, raw, size = sections[".rdata"]
    rdata = data[raw : raw + size]
    strings = {}
    for match in PRINTABLE_RUN.finditer(rdata):
        if match.start() % 2:
            continue
        text = match.group(0)[:-2].decode("utf-16le")
        if ADDRESS.fullmatch(text) or PAGE.fullmatch(text):
            strings[va + match.start()] = text
    tva, traw, tsize = sections[".text"]
    text = data[traw : traw + tsize]
    refs = []
    for match in re.finditer(rb"[\x48\x4c]\x8d", text):
        at = match.start()
        if at + 7 > len(text) or text[at + 2] & 0xC7 != 0x05:
            continue
        target = tva + at + 7 + struct.unpack_from("<i", text, at + 3)[0]
        if target in strings:
            refs.append((tva + at, strings[target]))
    pages = {}
    for n, (at, name) in enumerate(refs):
        if not name.startswith("ms-settings:"):
            continue
        for back in (1, 2):
            if n - back < 0:
                break
            before, page = refs[n - back]
            if at - before > 64:
                break
            if page.startswith("SettingsPage"):
                alias = name[len("ms-settings:") :]
                held = pages.setdefault(page, [])
                if alias not in held:
                    held.append(alias)
                break
    if len(pages) < least:
        raise Refused(f"only {len(pages)} pages paired, fewer than {least}")
    addresses = sorted({s for s in strings.values() if s.startswith("ms-settings:")})
    return addresses, pages


# ---------------------------------------------------------------------------------------------
# The capture: this PC's Windows, read-only.
# ---------------------------------------------------------------------------------------------


def stamp(path):
    data = path.read_bytes()
    return {
        "path": str(path),
        "size": len(data),
        "written": int(path.stat().st_mtime),
        "sha256": hashlib.sha256(data).hexdigest(),
    }


def shcond(condition):
    """A Classic entry's `shcond://v1#Name;invert;Param;Value;...` as a condition record."""
    body = condition.split("#", 1)[1]
    parts = body.split(";")
    record = {"kind": parts[0], "invert": parts[1] == "1" if len(parts) > 1 else False}
    params = {}
    for k in range(2, len(parts) - 1, 2):
        params[parts[k]] = parts[k + 1]
    if params:
        record["params"] = params
    return record


def split_cache(entries):
    """A cache's entries as the capture keeps them: every entry that is not Classic (Settings,
    Windows Security, the command entry), and the Classic entries' conditions by the task or
    applet they name."""
    settings, classic = [], {}
    for entry in entries:
        ident = entry["System.ParsingName"]
        condition = entry.get("System.Setting.Condition")
        if is_classic(ident):
            # A task's entry names the task; an applet's own entry names only its page, the applet.
            setting = (entry.get("System.Setting.SettingID") or entry.get("System.Setting.PageID") or ident).upper()
            classic[setting] = {
                "condition": shcond(condition) if isinstance(condition, str) else None,
                "name": entry.get("System.Comment"),
                "context": entry.get("System.AppUserModel.ActivationContext"),
            }
            continue
        settings.append(
            {
                "id": ident,
                "name": entry.get("System.Comment"),
                "keywords": entry.get("System.HighKeywords") or "",
                "pages": page_ids(entry),
                "host": entry.get("System.Setting.HostID"),
                "context": entry.get("System.AppUserModel.ActivationContext"),
            }
        )
    return settings, classic


def newest(candidates):
    """Of `(path, last-write time)` pairs, the path written last (2.4)."""
    return max(candidates, key=lambda pair: pair[1])[0]


ALL_TASKS = "shell:::{ED7BA470-8E54-465E-825C-99712043E01C}"
ALL_ITEMS = "shell:::{21EC2020-3AEA-1069-A2DD-08002B30309D}"


def shell_names():
    """The names the shell itself lists in All Tasks and All Control Panel Items on this PC,
    read through `Shell.Application` (read-only, no window): Windows' own answer to every
    condition, which the build's report compares the list with (CHECK-DELTA-DIFF-CS2 M2)."""
    import subprocess

    script = (
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; $s = New-Object -ComObject Shell.Application; "
        "foreach ($f in @('%s', '%s')) { '#' + $f; $s.NameSpace($f).Items() | ForEach-Object { $_.Name } }"
        % (ALL_TASKS, ALL_ITEMS)
    )
    done = subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
        capture_output=True,
        check=False,
    )
    if done.returncode != 0:
        raise Refused(f"the shell's lists could not be read: {done.stderr.decode('utf-8', 'replace')}")
    lists, at = {ALL_TASKS: [], ALL_ITEMS: []}, None
    for line in done.stdout.decode("utf-8-sig", "replace").splitlines():
        line = line.strip()
        if line.startswith("#shell:::"):
            at = line[1:]
        elif line and at:
            lists[at].append(line)
    if not lists[ALL_TASKS] or not lists[ALL_ITEMS]:
        raise Refused("the shell listed no tasks or no Control Panel items")
    return {"tasks": sorted(set(lists[ALL_TASKS])), "items": sorted(set(lists[ALL_ITEMS]))}


def capture():
    """Reads this PC's Windows into `capture.json`. Opens no window and starts no program."""
    import ctypes
    import os
    import winreg
    import xml.etree.ElementTree as ET
    from ctypes import wintypes

    root = Path(os.environ.get("SystemRoot", r"C:\Windows"))
    local = Path(os.environ["LOCALAPPDATA"]) / "Packages"
    caches = [
        local / "windows.immersivecontrolpanel_cw5n1h2txyewy" / "LocalState" / "DeviceSearchCache" / "SettingsCache.txt",
        local / "MicrosoftWindows.Client.CBS_cw5n1h2txyewy" / "TempState" / "SettingsCache.txt",
    ]
    present = [path for path in caches if path.is_file()]
    if not present:
        raise Refused("neither settings search cache exists")
    chosen = newest([(path, path.stat().st_mtime) for path in present])
    if chosen.stat().st_size > CACHE_BOUND:
        raise Refused(f"{chosen} is over 16 MB")
    entries = cache_entries(chosen.read_text(encoding="utf-8-sig"))

    dll = root / "ImmersiveControlPanel" / "SystemSettings.dll"
    addresses, pages = pair_pages(dll.read_bytes())

    load = ctypes.windll.shlwapi.SHLoadIndirectString
    load.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_uint, ctypes.c_void_p]

    def resolve(source):
        buffer = ctypes.create_unicode_buffer(2048)
        return buffer.value if load(source, buffer, 2048, None) == 0 and buffer.value else None

    shell32 = str(root / "System32" / "shell32.dll")

    def resolve_ref(ref):
        if not ref.startswith("@"):
            return ref
        named = ref[1:]
        if named.lower().startswith("shell32.dll,"):
            named = shell32 + named[len("shell32.dll") :]
        return resolve("@" + named)

    settings, classic = split_cache(entries)

    # The groups are the DLL's own `SettingsPageGroup` ids.
    dll_text = dll.read_bytes().decode("utf-16le", "replace")
    groups = {}
    for group in sorted(set(re.findall(r"SettingsPageGroup[A-Za-z0-9_]+", dll_text))):
        groups[group] = resolve(FORM % group)
    page_names = {}
    for page in sorted(set(pages) | {p for e in settings for p in e["pages"] if p.startswith("SettingsPage")}):
        page_names[page] = resolve(FORM % page)

    # The applets the NameSpace keys name, in both hives and both views.
    def read(hive, path, name):
        # The 64-bit view first; an applet only the 32-bit NameSpace lists is registered there.
        for view in (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY):
            try:
                with winreg.OpenKey(hive, path, 0, winreg.KEY_READ | view) as key:
                    return winreg.QueryValueEx(key, name)[0]
            except OSError:
                continue
        return None

    found = {}
    for hive, hive_name in ((winreg.HKEY_LOCAL_MACHINE, "HKLM"), (winreg.HKEY_CURRENT_USER, "HKCU")):
        for view, bits in ((winreg.KEY_WOW64_64KEY, 64), (winreg.KEY_WOW64_32KEY, 32)):
            try:
                key = winreg.OpenKey(hive, NAMESPACE, 0, winreg.KEY_READ | view)
            except OSError:
                continue
            with key:
                k = 0
                while True:
                    try:
                        clsid = winreg.EnumKey(key, k)
                    except OSError:
                        break
                    k += 1
                    found.setdefault(clsid.upper(), []).append(f"{hive_name}{bits}")
    applets = []
    for clsid, where in sorted(found.items()):
        path = "CLSID\\" + clsid
        canonical = read(winreg.HKEY_CLASSES_ROOT, path, "System.ApplicationName")
        localized = read(winreg.HKEY_CLASSES_ROOT, path, "LocalizedString")
        name = None
        if isinstance(localized, str):
            # `#immutable1` after a reference is the shell's own marker, which the loader refuses.
            localized = localized.split("#", 1)[0]
            name = resolve(localized) or resolve(localized.replace("SysWOW64", "System32"))
        icon = read(winreg.HKEY_CLASSES_ROOT, path + "\\DefaultIcon", "")
        module = read(winreg.HKEY_CLASSES_ROOT, path + "\\InProcServer32", "")
        held = classic.get(clsid, {})
        applets.append(
            {
                "clsid": clsid,
                "canonical": canonical,
                "name": name,
                "where": sorted(set(where)),
                "icon": icon,
                "module": module,
                "condition": held.get("condition"),
            }
        )

    # The one task-file block in shell32.dll.mun.
    mun = root / "SystemResources" / "shell32.dll.mun"
    data = mun.read_bytes()
    opening = b'<applications xmlns="http://schemas.microsoft.com/windows/cpltasks/v1"'
    starts = [m.start() for m in re.finditer(re.escape(opening), data)]
    if len(starts) != 1:
        raise Refused(f"{len(starts)} task files in shell32.dll.mun, not one")
    end = data.index(b"</applications>", starts[0]) + len(b"</applications>")
    xml = ET.fromstring(data[starts[0] : end].decode("utf-8"))
    ns = {
        "c": "http://schemas.microsoft.com/windows/cpltasks/v1",
        "sh": "http://schemas.microsoft.com/windows/tasks/v1",
        "sh2": "http://schemas.microsoft.com/windows/tasks/v2",
    }
    tasks = []
    for application in xml.findall("c:application", ns):
        applet = application.get("id").upper()
        for task in application.iter("{%s}task" % ns["sh"]):
            # A category's `idref` names a task defined elsewhere in its application.
            if task.get("id") is None:
                continue
            name_ref = task.find("sh:name", ns).text.strip()
            keywords = []
            for ref in task.findall("sh:keywords", ns):
                said = resolve_ref(ref.text.strip()) if ref.text else None
                if said:
                    keywords.append(said)
            record = {
                "id": task.get("id").upper(),
                "applet": applet,
                "name": resolve_ref(name_ref),
                "keywords": keywords,
                "needsElevation": task.get("needsElevation") == "true",
            }
            panel = task.find("sh2:controlpanel", ns)
            command = task.find("sh:command", ns)
            if panel is not None:
                record["controlpanel"] = {"name": panel.get("name"), "page": panel.get("page")}
            elif command is not None:
                record["command"] = command.text.strip()
            conditions = []
            for condition in task.iter("{%s}condition" % ns["sh"]):
                one = {
                    "kind": condition.get("name").split("#", 1)[1],
                    "invert": condition.get("invert") == "true",
                }
                params = {p.get("name"): p.get("value") for p in condition.findall("sh:parameter", ns)}
                if params:
                    one["params"] = params
                conditions.append(one)
            record["conditions"] = conditions
            tasks.append(record)

    # Every console in System32, by its own title; the consoles Windows Tools' shortcuts open.
    consoles = {}
    for msc in sorted((root / "System32").glob("*.msc")):
        text = msc.read_bytes().decode("utf-8", "replace")
        title = None
        visual = re.search(r'<String Name="ApplicationTitle" ID="(\d+)"', text) or re.search(
            r"ApplicationTitle[^>]*ID=\"(\d+)\"", text
        )
        if visual:
            found_string = re.search(r'<String ID="%s"[^>]*>([^<]*)</String>' % visual.group(1), text)
            if found_string:
                title = found_string.group(1)
        consoles[msc.name.lower()] = title
    tools = set()
    folder = Path(os.environ.get("ProgramData", r"C:\ProgramData")) / "Microsoft" / "Windows" / "Start Menu" / "Programs" / "Administrative Tools"
    for link in sorted(folder.glob("*.lnk")):
        raw = link.read_bytes()
        for encoded in (raw.decode("latin-1"), raw.decode("utf-16le", "replace")):
            for console in re.findall(r"([A-Za-z0-9_.-]+\.msc)", encoded):
                tools.add(console.lower())

    shell = shell_names()

    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") as key:
        build = winreg.QueryValueEx(key, "CurrentBuild")[0]
        ubr = winreg.QueryValueEx(key, "UBR")[0]
        edition = winreg.QueryValueEx(key, "EditionID")[0]
    language = ctypes.create_unicode_buffer(85)
    ctypes.windll.kernel32.LCIDToLocaleName(ctypes.windll.kernel32.GetUserDefaultUILanguage(), language, 85, 0)

    out = {
        "version": 1,
        "windows": {"build": f"{build}.{ubr}", "language": language.value, "edition": edition},
        "sources": {
            "cache": stamp(chosen),
            "otherCaches": [stamp(path) for path in present if path != chosen],
            "dll": stamp(dll),
            "taskFile": stamp(mun),
        },
        "settings": settings,
        "classic": {key: value for key, value in sorted(classic.items())},
        "addresses": addresses,
        "pairing": {page: aliases for page, aliases in sorted(pages.items())},
        "groups": groups,
        "pageNames": page_names,
        "applets": applets,
        "tasks": tasks,
        "consoles": consoles,
        "tools": sorted(tools),
        "shell": shell,
    }
    write_json(HERE / "capture.json", out)
    print(
        f"captured {len(settings)} entries ({len(classic)} Classic), {len(addresses)} addresses on "
        f"{len(pages)} pages, {len(applets)} applets, {len(tasks)} tasks, {len(consoles)} consoles"
    )


# ---------------------------------------------------------------------------------------------
# The build: capture, decisions and history in, the list out. Pure, so the cases can run it.
# ---------------------------------------------------------------------------------------------

SETTINGS_APP = "%SystemRoot%\\ImmersiveControlPanel\\SystemSettings.exe"
CONTROL = "%SystemRoot%\\System32\\control.exe"
MMC = "%SystemRoot%\\System32\\mmc.exe"
EXPLORER = "%SystemRoot%\\explorer.exe"
SECURITY_ICON = "%SystemRoot%\\System32\\SecurityHealthSystray.exe"
KIND_ORDER = {"applet": 0, "task": 1, "console": 2, "settings": 3, "security": 3, "control": 0, "kept": 3, "home": 3}


def fold(title):
    """A title for comparing: NFKD, lower case, letters and digits only, then a trailing
    "settings" or "page" removed (5.3)."""
    text = "".join(ch for ch in unicodedata.normalize("NFKD", title).lower() if ch.isalnum())
    for tail in ("settings", "page"):
        if text.endswith(tail) and len(text) > len(tail):
            return text[: -len(tail)]
    return text


def is_action(alias):
    """An address that does something rather than showing a page (2.6 rule 2)."""
    alias = alias.lower()
    return (
        "-launch" in alias
        or "prompt" in alias
        or alias.endswith(("-action", "-direct", "-optin", "-provisioning", "-addphone", "-repairtoken"))
    )


def extends_another(alias, aliases):
    return any(other != alias and alias.startswith(other + "-") for other in aliases)


def keywords_of(texts):
    """Windows' keywords as one list: split on `;`, trimmed, two letters or fewer dropped,
    repeats dropped, first spelling kept."""
    out, seen = [], set()
    for text in texts:
        for word in (text or "").split(";"):
            word = word.strip()
            if len(word) <= 2 or word.lower() in seen:
                continue
            seen.add(word.lower())
            out.append(word)
    return out


def system_path(path):
    """A path with `%windir%`, `%systemroot%` or the Windows folder written `%SystemRoot%`."""
    if path is None:
        return None
    path = path.replace("/", "\\")
    for prefix in ("%windir%", "%systemroot%", "c:\\windows"):
        if path.lower().startswith(prefix):
            return "%SystemRoot%" + path[len(prefix) :]
    return path


def icon_file(resource):
    """An icon resource written `file,index`, kept as `file,index` with the file in `%SystemRoot%`
    form: a library such as imageres.dll holds hundreds of icons, and its first is not this one."""
    if not resource:
        return None
    file, _, index = resource.partition(",")
    file = system_path(file.strip().strip('"'))
    index = index.strip()
    return f"{file},{index}" if re.fullmatch(r"-?\d+", index) else file


def in32(name):
    return "%SystemRoot%\\System32\\" + name


PAGE_MARKS = {
    "desk.cpl": ("display", "display-advanced", "display-advancedgraphics", "screenrotation", "nightlight"),
    "mmsys.cpl": ("sound", "sound-devices", "apps-volume"),
    "main.cpl": ("mousetouchpad", "mouse", "devices-touchpad"),
    "printui.dll": ("printers",),
    "timedate.cpl": ("dateandtime",),
    "intl.cpl": ("regionformatting", "regionlanguage", "regionlanguage-languageoptions"),
    "powercfg.cpl": ("powersleep", "batterysaver", "batterysaver-settings", "batterysaver-usagedetails"),
    "rstrui.exe": ("recovery",),
    "cleanmgr.exe": ("storagesense", "storagepolicies"),
    "OptionalFeatures.exe": ("optionalfeatures",),
    "appwiz.cpl": ("appsfeatures", "appsfeatures-app", "defaultapps"),
    "sysdm.cpl": ("about",),
    "Magnify.exe": ("easeofaccess-magnifier",),
    "Narrator.exe": ("easeofaccess-narrator",),
    "osk.exe": ("easeofaccess-keyboard",),
    "SearchIndexer.exe": ("search", "search-permissions"),
}
GROUP_MARKS = {
    "SettingsPageGroupPCSystem": "sysdm.cpl",
    "SettingsPageGroupDevices": "hdwwiz.cpl",
    "SettingsPageGroupNetwork": "ncpa.cpl",
    "SettingsPageGroupPersonalization": "themecpl.dll",
    "SettingsPageGroupApps": "appwiz.cpl",
    "SettingsPageGroupAccounts": "netplwiz.exe",
    "SettingsPageGroupTimeRegion": "timedate.cpl",
    "SettingsPageGroupGaming": "joy.cpl",
    "SettingsPageGroupEaseOfAccess": "Magnify.exe",
    "SettingsPageGroupPrivacy": "SecurityHealthSystray.exe",
    "SettingsPageGroupRestore": "wscui.cpl",
    "SettingsPageGroupSecurity": "wscui.cpl",
}


def page_mark(address, group):
    """A Settings page's icon, most specific first: the page's own applet, its group's mark,
    then the Settings app (today's chain, `area_icon` taught the groups)."""
    alias = address[len("ms-settings:") :] if address.startswith("ms-settings:") else None
    if alias is not None:
        for file, aliases in PAGE_MARKS.items():
            if alias in aliases:
                return in32(file)
    if group in GROUP_MARKS:
        return in32(GROUP_MARKS[group])
    return SETTINGS_APP


def norm_command(text):
    """A command in the one form today's commands and the new rows' opens compare in (5.3)."""
    text = text.strip().replace("/", "\\") if not text.lower().startswith(("ms-settings", "windowsdefender")) else text.strip()
    low = text.lower()
    if low.startswith(("ms-settings", "windowsdefender", "ms-availablenetworks")):
        return low
    for prefix in ("%windir%\\system32\\", "%systemroot%\\system32\\", "%windir%\\", "%systemroot%\\"):
        low = low.replace(prefix, "")
    program, _, rest = low.partition(" ")
    if program.endswith(".exe"):
        program = program[: -len(".exe")]
    rest = " ".join(rest.split())
    if program == "mmc" and rest.endswith(".msc"):
        return rest
    return (program + " " + rest).strip()


def open_text(opened):
    if "url" in opened:
        return opened["url"]
    return (opened["program"] + " " + opened["parameters"]).strip()


def working_open(command):
    """Today's command as a row of the list opens it (5.3 step 5): an address, or a program
    under `%SystemRoot%` with Windows' parameter text."""
    text = command.strip()
    if ":" in text.split(" ")[0] and not text.startswith("%"):
        return {"url": text}
    text = text.replace("/", "\\") if text.lower().startswith("%windir%") else text
    program, _, rest = text.partition(" ")
    low = program.lower()
    if low.endswith(".msc"):
        return {"program": MMC, "parameters": in32(program)}
    if low in ("control", "control.exe"):
        return {"program": CONTROL, "parameters": rest}
    if low in ("explorer", "explorer.exe"):
        return {"program": EXPLORER, "parameters": rest}
    if low.startswith("%"):
        return {"program": system_path(program), "parameters": rest}
    if not low.endswith(".exe"):
        program += ".exe"
    return {"program": in32(program), "parameters": rest}


def parse_task_command(text):
    """A task's command as `OpenCommand`, or None for one the list does not ship."""
    text = text.strip()
    if text.lower().startswith("shell:::"):
        return {"program": EXPLORER, "parameters": text}
    if re.match(r"^[a-z][a-z0-9+.-]*:", text, re.I):
        return {"url": text}
    match = re.match(r"^(\S+?\.exe)(?: (.*))?$", text, re.I)
    if not match:
        return None
    return {"program": system_path(match.group(1)), "parameters": (match.group(2) or "").strip()}


def program_ok(opened):
    """2.6 rule 1 for a program."""
    program, parameters = opened["program"], opened["parameters"]
    if not program.startswith("%SystemRoot%\\") or not program.lower().endswith(".exe"):
        return False
    if '"' in parameters or "\t" in parameters:
        return False
    stripped = re.sub(r"%SystemRoot%|%windir%", "", parameters, flags=re.I)
    return "%" not in stripped


def url_ok(url):
    """2.6 rule 1 for an address."""
    if url.startswith("ms-settings:"):
        return re.fullmatch(r"ms-settings:[A-Za-z0-9_-]*", url) is not None
    if url.startswith("windowsdefender:"):
        return re.fullmatch(r"windowsdefender:(//[A-Za-z]+)?", url) is not None
    return url == "ms-availablenetworks:"


def check_handlings(handlings):
    """Every kind's handling is one of `HANDLINGS`; `COMCondition`'s is one decision per class
    instead (CHECK-DELTA-DIFF-CS2 M2): `holds`, `fails` or a `when` check."""
    for kind, handling in handlings.items():
        if kind == "comcondition":
            if not isinstance(handling, dict):
                raise Refused("COMCondition's handling is not one decision per COM class")
            for clsid, decision in handling.items():
                if decision not in ("holds", "fails") and not isinstance(decision, dict):
                    raise Refused(f"the COM class {clsid}'s decision {decision!r} is not holds, fails or a check")
        elif handling not in HANDLINGS:
            raise Refused(f"the condition kind {kind}'s handling {handling!r} is not one of {HANDLINGS}")


def condition_when(condition, handlings):
    """A Windows condition as a `when` check, or True (holds) or False (fails) when its kind
    is a fixed decision (3.3). An unknown kind stops the build (rule 4).

    `COMCondition` asks Windows whether a COM class says yes, which no registry read answers
    (none of the five classes is registered in HKCR on a Professional PC whose shell lists
    BitLocker): each class has its own decision, and an undecided class stops the build."""
    kind = condition["kind"]
    handling = handlings.get(kind.lower())
    if handling is None:
        raise Refused(f"rule 4: the condition kind {kind} has no handling in flashrail.json")
    invert = condition.get("invert", False)
    params = {k.lower(): v for k, v in (condition.get("params") or {}).items()}
    low = kind.lower()
    if low == "comcondition":
        clsid = params["clsid"].upper()
        decision = handling.get(clsid)
        if decision is None:
            raise Refused(f"rule 4: the COM class {clsid} has no decision in flashrail.json")
        if decision in ("holds", "fails"):
            return (decision == "holds") != invert
        check = dict(decision)
        if invert:
            check["not"] = not check.get("not", False)
        if not check.get("not"):
            check.pop("not", None)
        return check
    if handling in ("holds", "fails"):
        return (handling == "holds") != invert
    if low == "regkeyexists":
        check = {"key": params["regkey"]}
    elif low == "regvalexists":
        check = {"key": params["regkey"], "value": params["regval"]}
    elif low == "regvalequals":
        check = {"key": params["regkey"], "value": params["regval"], "equals": params["regvalexpected"]}
    elif low == "skuequals":
        sku = params["sku"].lower()
        check = {"edition": "home" if sku == "anyhome" else sku}
    elif low in ("ismobilepc", "ispresentationsettingsenabled", "ismobilitycenterenabled"):
        check = {"is": "mobile"}
    elif low == "ispenavailable":
        check = {"is": "pen"}
    elif low == "istouchavailable":
        check = {"is": "touch"}
    elif low == "istabletpc":
        check = {"is": "digitizer"}
    elif low == "ismachineondomain":
        check = {"is": "domain"}
    elif low == "ismachinenotondomainanddomainisavail":
        check, invert = {"is": "domain"}, not invert
    else:
        raise Refused(f"rule 4: the condition kind {kind} is marked check but has no check")
    if invert:
        check["not"] = True
    return check


def resolve_conditions(conditions, handlings):
    """The `when` checks of `conditions`, or None when one of them fails for good."""
    when = []
    for condition in conditions:
        verdict = condition_when(condition, handlings)
        if verdict is False:
            return None, condition["kind"]
        if verdict is not True and verdict not in when:
            when.append(verdict)
    return when, None


def applet_key(applet):
    where = applet["where"]
    hive = "HKEY_LOCAL_MACHINE" if any(w.startswith("HKLM") for w in where) else "HKEY_CURRENT_USER"
    prefix = "HKLM" if hive == "HKEY_LOCAL_MACHINE" else "HKCU"
    check = {"key": f"{hive}\\{NAMESPACE}\\{applet['clsid']}"}
    if f"{prefix}64" not in where:
        check["view"] = 32
    return check


def own_namespace(condition, applet):
    """Whether `condition` is a `RegkeyExists` of `applet`'s own NameSpace key."""
    own = {f"{hive}\\{NAMESPACE}\\{applet['clsid']}".lower() for hive in ("HKEY_LOCAL_MACHINE", "HKEY_CURRENT_USER")}
    regkey = {k.lower(): v for k, v in (condition.get("params") or {}).items()}.get("regkey", "")
    return condition["kind"].lower() == "regkeyexists" and regkey.lower() in own


def classic_opens_task(context, task):
    """Whether a Classic entry's `context` opens what `task` opens: its command, or its applet
    and page."""
    if "command" in task:
        return norm_command(context) == norm_command(task["command"])
    panel = task["controlpanel"]
    named = panel["name"] + ("\\" + panel["page"] if panel.get("page") else "")
    return context.lower() == named.lower()


def applet_when(applet, handlings, decided):
    """What an applet needs to show, which its tasks need too (CHECK-DELTA-DIFF-CS2 M2, m2): its
    NameSpace key in the view it is registered in, its Classic condition, and a person's checks
    for it (`applets` in `flashrail.json`); `(None, kind)` when the condition fails for good.

    A Classic `RegkeyExists` naming the applet's own NameSpace key is the key check already, in
    the right view (Indexing Options is registered only in the 32-bit view, where a 64-bit read
    finds nothing); any other registry check is read in the view the applet is registered in."""
    when = [applet_key(applet)]
    condition = applet.get("condition")
    if condition:
        if not own_namespace(condition, applet):
            more, failed = resolve_conditions([condition], handlings)
            if more is None:
                return None, failed
            view = when[0].get("view")
            for check in more:
                if view and "key" in check and not check["key"].upper().startswith("HKEY_CLASSES_ROOT"):
                    check = dict(check, view=view)
                if check not in when:
                    when.append(check)
    for check in (decided.get(applet.get("canonical") or "", {}) or {}).get("when", []):
        if check not in when:
            when.append(check)
    return when, None


def humanize_title(record):
    return record.get("title") or (record.get("last") or {}).get("title") or ""


def build(capture, decisions, history, previous, proposals=None, pending=None):
    """The list, the history, the addresses to confirm and the report.

    Raises `Refused` naming the rule when a rule of 2.6 fails; nothing is written then.
    `proposals` gathers what a person should decide, whether or not the build stops; with
    `pending`, an address with no recorded header is listed there instead of stopping."""
    report = []
    proposals = {} if proposals is None else proposals
    left = {}

    def leave(reason, what):
        left.setdefault(reason, []).append(what)

    pages_decided = decisions.get("pages", {})
    groups = {g: n for g, n in capture["groups"].items() if n}
    groups.update(decisions.get("groups", {}))
    pairing = capture["pairing"]
    addresses = set(capture["addresses"])
    handlings = {k.lower(): v for k, v in decisions.get("conditions", {}).items()}
    if isinstance(handlings.get("comcondition"), dict):
        handlings["comcondition"] = {k.upper(): v for k, v in handlings["comcondition"].items()}
    check_handlings(handlings)
    applet_decisions = decisions.get("applets", {})
    names = decisions.get("names", {})
    entry_targets = decisions.get("entryTargets", {})
    today = history.get("ids", {})
    today_by_address = {}
    for ident, record in today.items():
        # Today's catalog: the records the history was seeded with.
        command = record.get("command") or ""
        if command.startswith("ms-settings:"):
            today_by_address.setdefault(command, []).append(ident)

    def page_aliases(page):
        return pairing.get(page) or []

    def group_name(group):
        return groups.get(group, "")

    # Settings entries.
    rows = []
    for page, decided in pages_decided.items():
        if decided.get("needs", "none") not in NEEDS:
            raise Refused(f"the page {page} needs {decided.get('needs')!r}, not one of {NEEDS}")
    for entry in capture["settings"]:
        if entry["host"] is not None:
            continue
        name = entry["name"]
        if not name or name.startswith("@"):
            leave("no name", entry["id"])
            continue
        page = next((p for p in entry["pages"] if p in pages_decided), None)
        if page is None:
            leave("no confirmed page", entry["id"])
            for candidate in entry["pages"]:
                proposals.setdefault("pages", {}).setdefault(candidate, propose_page(candidate, capture, history))
            continue
        decided = pages_decided[page]
        target = decided["address"]
        alias = entry_targets.get(entry["id"])
        if alias is not None:
            target = "ms-settings:" + alias
        else:
            # An entry target is proposed where today's catalog has a row at one of the page's
            # aliases whose title folds equal to the entry's (M3).
            for other in page_aliases(page):
                for ident in today_by_address.get("ms-settings:" + other, []):
                    if fold(humanize_title(today[ident])) == fold(name) and "ms-settings:" + other != target:
                        proposals.setdefault("entryTargets", {})[entry["id"]] = other
        scope_aliases = set(page_aliases(page)) | {target[len("ms-settings:") :]}
        when = [] if decided.get("needs", "none") == "none" else [{"is": decided["needs"]}]
        rows.append(
            {
                "kind": "settings",
                "key": entry["id"],
                "source": "settings",
                "title": name,
                "group": decided["group"],
                "area": group_name(decided["group"]),
                "page": page,
                "open": {"url": target},
                "scopes": ["settings"] + sorted("page:" + a for a in scope_aliases if a),
                "words": keywords_of([entry["keywords"]]),
                "when": when,
                "icon": page_mark(target, decided["group"]),
            }
        )
    # Twins: one folded title and one target are one row, keywords merged, the lower id kept.
    rows.sort(key=lambda r: r["key"])
    twins = {}
    kept_rows = []
    for row in rows:
        twin = (fold(row["title"]), row["open"]["url"])
        if twin in twins:
            held = twins[twin]
            held["words"] = keywords_of([";".join(held["words"]), ";".join(row["words"])])
            leave("a twin of another entry", row["key"])
            continue
        twins[twin] = row
        kept_rows.append(row)
    rows = kept_rows
    # "Group › Page" when two rows of one group share a title.
    by_group_title = {}
    for row in rows:
        by_group_title.setdefault((row["group"], fold(row["title"])), []).append(row)
    for clash in by_group_title.values():
        if len(clash) > 1:
            for row in clash:
                page_name = capture["pageNames"].get(row["page"]) or ""
                if page_name and row["area"]:
                    row["area"] = f"{row['area']} \u203a {page_name}"

    # Windows Security.
    security = decisions.get("security", {})
    for entry in capture["settings"]:
        if entry["host"] != SECURITY_HOST:
            continue
        context = entry["context"] or "None"
        address = security.get(context) or ("windowsdefender:" if context == "None" else "windowsdefender://" + context)
        rows.append(
            {
                "kind": "security",
                "key": entry["id"],
                "source": "settings",
                "title": entry["name"],
                "area": "Windows Security",
                "open": {"url": address},
                "scopes": ["security"],
                "words": keywords_of([entry["keywords"]]),
                "when": [],
                "icon": SECURITY_ICON,
            }
        )

    # Control Panel itself.
    for entry in capture["settings"]:
        if entry["host"] == COMMAND_HOST:
            rows.append(
                {
                    "kind": "control",
                    "key": entry["id"],
                    "source": "control-panel",
                    "title": entry["name"],
                    "area": "",
                    "open": {"program": CONTROL, "parameters": ""},
                    "scopes": ["control-panel"],
                    "words": keywords_of([entry["keywords"]]),
                    "when": [],
                    "icon": CONTROL,
                }
            )

    # Applets.
    # An applet whose name Windows does not resolve takes a person's (Indexing Options).
    applets = {
        a["clsid"]: dict(a, name=a["name"] or names.get("applet:" + a["canonical"]))
        for a in capture["applets"]
        if (a["canonical"] or "").startswith("Microsoft.")
    }
    by_canonical = {a["canonical"].lower(): a for a in applets.values()}
    for applet in applets.values():
        if not applet["name"]:
            proposals.setdefault("names", {})["applet:" + applet["canonical"]] = applet["canonical"][len("Microsoft.") :]
            leave("no name", applet["clsid"])
            continue
        when, failed = applet_when(applet, handlings, applet_decisions)
        if when is None:
            leave(f"condition {failed}", applet["canonical"])
            continue
        rows.append(
            {
                "kind": "applet",
                "key": applet["clsid"],
                "source": "control-panel",
                "title": applet["name"],
                "area": "",
                "open": {"program": CONTROL, "parameters": "/name " + applet["canonical"]},
                "scopes": ["control-panel"],
                "words": [],
                "when": when,
                "icon": icon_file(applet["icon"]) or CONTROL,
            }
        )

    # Tasks.
    all_applets = {a["clsid"]: applets.get(a["clsid"], a) for a in capture["applets"]}
    for task in capture["tasks"]:
        owner = all_applets.get(task["applet"])
        when = []
        if "controlpanel" in task:
            named = by_canonical.get(task["controlpanel"]["name"].lower())
            if named is None:
                leave("its applet is not one of Windows' own", task["id"])
                continue
            parameters = "/name " + named["canonical"]
            if task["controlpanel"].get("page"):
                parameters += " /page " + task["controlpanel"]["page"]
            opened = {"program": CONTROL, "parameters": parameters}
            owner = named
        else:
            if task["command"].lower().startswith("%programfiles%"):
                leave("a program outside %SystemRoot%", task["id"])
                continue
            opened = parse_task_command(task["command"])
            if opened is None:
                leave("a command the list cannot open", task["id"])
                continue
            if "url" in opened:
                if opened["url"].lower().startswith("mshelp:"):
                    leave("Windows Help (no handler since Windows 10)", task["id"])
                    continue
                if not url_ok(opened["url"]):
                    leave("an address the list does not open", task["id"])
                    continue
            else:
                if opened["program"].lower().endswith("\\msdt.exe"):
                    leave("an MSDT troubleshooter", task["id"])
                    continue
                if not opened["program"].startswith("%SystemRoot%\\"):
                    leave("a program outside %SystemRoot%", task["id"])
                    continue
                when.append({"file": opened["program"]})
                # A console's file too: `gpedit.msc` is missing on Home (D266).
                for token in opened["parameters"].split():
                    if token.lower().endswith(".msc") and token.startswith("%"):
                        when.append({"file": system_path(token)})
        # A task shows where its applet shows, whichever way it opens (m2).
        if owner is not None:
            needed, failed = applet_when(owner, handlings, applet_decisions)
            if needed is None:
                leave(f"condition {failed}", task["id"])
                continue
            when += [m for m in needed if m not in when]
        # The task's own Classic entry carries the condition Windows' search shows it under,
        # which the task file can lack ("Send or receive a file": `IsIrDASupported`); only where
        # the entry opens what the task opens (Windows' search opens Get Help for "Find and fix
        # network problems", under that program's condition), and not a `RegkeyExists` of the
        # applet's own NameSpace key, which `applet_when` reads in the right view.
        classic = (capture.get("classic") or {}).get(task["id"]) or {}
        conditions = list(task["conditions"])
        if classic.get("condition") and classic_opens_task(classic.get("context") or "", task):
            if owner is None or not own_namespace(classic["condition"], owner):
                conditions.append(classic["condition"])
        more, failed = resolve_conditions(conditions, handlings)
        if more is None:
            leave(f"condition {failed}", task["id"])
            continue
        when += [m for m in more if m not in when]
        icon = icon_file(owner["icon"]) if owner and owner.get("icon") else None
        if icon is None and "program" in opened:
            icon = opened["program"]
        rows.append(
            {
                "kind": "task",
                "key": task["id"],
                "source": "control-panel",
                "title": task["name"],
                "area": (owner or {}).get("name") or "",
                "open": opened,
                "scopes": ["control-panel"],
                "words": keywords_of(task["keywords"]),
                "when": when,
                "icon": icon or CONTROL,
            }
        )

    # Consoles no Windows Tools shortcut, no task and no same-titled row covers (M5).
    tools = set(capture["tools"])
    task_opens = {norm_command(open_text(r["open"])) for r in rows if r["kind"] == "task"}
    titles = {fold(r["title"]) for r in rows}
    for ident, record in sorted(today.items()):
        command = (record.get("command") or "").strip()
        if not command.lower().endswith(".msc") or " " in command:
            continue
        console = command.lower()
        if console in tools or console in task_opens:
            continue
        title = names.get("console:" + console) or capture["consoles"].get(console)
        if not title:
            proposals.setdefault("names", {})["console:" + console] = humanize_title(record)
            leave("a console with no title", console)
            continue
        if fold(title) in titles:
            continue
        rows.append(
            {
                "kind": "console",
                "key": "console:" + console,
                "source": "control-panel",
                "title": title,
                "area": "",
                "open": {"program": MMC, "parameters": in32(console)},
                "scopes": ["control-panel"],
                "words": [],
                "when": [{"file": in32(console)}],
                "icon": MMC,
            }
        )

    # Settings home: today's `ms-settings:` row, titled "Settings".
    rows.append(
        {
            "kind": "home",
            "key": "home",
            "source": "settings",
            "title": "Settings",
            "area": "",
            "open": {"url": "ms-settings:"},
            "scopes": ["home", "settings"],
            "words": [],
            "when": [],
            "icon": SETTINGS_APP,
        }
    )

    # Across kinds: one folded title and one open are one row, an applet over a task over a
    # console over a Settings row, when one of them shows wherever the other would (m1): equal
    # `when` checks, or one row's checks a part of the other's, whose row is the one kept. Rows
    # whose checks differ otherwise both ship ("Change mouse click settings" in Mouse and in
    # Mobility Center, the zh-Hant and zh-Hans IME tasks).
    rows.sort(key=lambda r: (KIND_ORDER[r["kind"]], r["key"]))
    seen, collapsed = {}, []

    def within(inner, outer):
        return all(check in outer for check in inner)

    for row in rows:
        same = (fold(row["title"]), norm_command(open_text(row["open"])))
        merged = False
        for at, held in enumerate(seen.get(same, [])):
            if within(held["when"], row["when"]):
                keep, drop = held, row
            elif within(row["when"], held["when"]):
                keep, drop = row, held
            else:
                continue
            keep["words"] = keywords_of([";".join(keep["words"]), ";".join(drop["words"])])
            leave(f"the same as a row of kind {keep['kind']}", drop["key"])
            if keep is row:
                seen[same][at] = row
                collapsed[collapsed.index(held)] = row
            merged = True
            break
        if merged:
            continue
        seen.setdefault(same, []).append(row)
        collapsed.append(row)
    rows = collapsed

    # Ids (5.2, 5.3): a row keeps the id of the previous list's row with its key, else of the
    # previous row with its folded title and open; then every id in the history is placed.
    prev_rows = (previous or {}).get("rows", [])
    prev_by_key = {r["key"]: r for r in prev_rows}
    prev_by_same = {(fold(r["title"]), norm_command(open_text(r["open"]))): r for r in prev_rows}
    for row in rows:
        row["id"], row["formerly"] = None, []
        held = prev_by_key.get(row["key"])
        if held is not None:
            row["id"], row["formerly"] = held["id"], list(held.get("formerly", []))
    taken = {r["id"] for r in rows if r["id"]}
    for row in rows:
        if row["id"] is None:
            held = prev_by_same.get((fold(row["title"]), norm_command(open_text(row["open"]))))
            if held is not None and held["id"] not in taken:
                row["id"], row["formerly"] = held["id"], list(held.get("formerly", []))
                taken.add(held["id"])
    accounted = {r["id"] for r in rows if r["id"]} | {f for r in rows for f in r["formerly"]}
    successors = decisions.get("successors", {})
    retired_decided = decisions.get("retired", {})
    by_key = {r["key"]: r for r in rows}
    retired = []
    new_rows = []

    def give(row, ident):
        if row["id"] is None:
            row["id"] = ident
        elif ident != row["id"] and ident not in row["formerly"]:
            row["formerly"].append(ident)
        accounted.add(ident)

    stops = []
    for ident in sorted(today):
        if ident in accounted:
            continue
        record = today[ident]
        command = record.get("command") or open_text((record.get("last") or {}).get("open", {"url": ""}))
        if ident in retired_decided:
            retired.append((ident, record, retired_decided[ident]))
            accounted.add(ident)
            continue
        if ident in successors:
            row = by_key.get(successors[ident])
            if row is None:
                stops.append(f"the successor {successors[ident]} of {ident} is not a row")
                continue
            # A successor's id goes to the row's formerly, or is its own when it has none yet.
            give(row, ident)
            continue
        # 1. The same command.
        same = [r for r in rows if norm_command(open_text(r["open"])) == norm_command(command)]
        if len(same) > 1:
            page = next((r["page"] for r in same if r.get("page")), None)
            own = [r for r in same if page and r["key"] == "AAA_" + page]
            titled = [r for r in same if fold(r["title"]) == fold(humanize_title(record))]
            same = own or titled or same
        if len(same) > 1:
            same.sort(key=lambda r: (KIND_ORDER[r["kind"]], r["key"]))
            if same[0]["kind"] != same[1]["kind"] or same[0].get("page") != same[1].get("page"):
                same = same[:1]
        if len(same) == 1:
            give(same[0], ident)
            continue
        if len(same) > 1:
            stops.append(
                f"rule 8: {ident} could be taken by {', '.join(r['key'] for r in same)}; name one in successors"
            )
            continue
        # 2. The same page and title: proposed as an entry target, which makes it step 1.
        if command.startswith("ms-settings:"):
            alias = command[len("ms-settings:") :]
            pages_of = [p for p, aliases in pairing.items() if alias in aliases]
            match = [
                r for r in rows if r.get("page") in pages_of and fold(r["title"]) == fold(humanize_title(record))
            ]
            if len(match) == 1:
                proposals.setdefault("entryTargets", {})[match[0]["key"]] = alias
                stops.append(f"{ident} is the page and title of {match[0]['key']}: its entry target is proposed")
                continue
            # 3. Kept: an address in the DLL no row took, named by a person.
            if command in addresses and not is_action(alias):
                title = names.get("kept:" + command)
                if title is None:
                    proposals.setdefault("names", {})["kept:" + command] = sentence(humanize_title(record))
                    stops.append(f"{ident} can be kept at {command}: it needs a name")
                    continue
                page = next((p for p in pages_of if p in pages_decided), None)
                group = pages_decided[page]["group"] if page else None
                row = {
                    "kind": "kept",
                    "key": "kept:" + command,
                    "source": "settings",
                    "title": title,
                    "group": group,
                    "area": group_name(group) if group else "",
                    "open": {"url": command},
                    "scopes": ["settings"] + sorted({"page:" + a for a in (pairing.get(page) or [])} | {"page:" + alias}),
                    "words": [],
                    "when": [],
                    "icon": page_mark(command, group),
                    "id": ident,
                    "formerly": [],
                }
                if page:
                    row["page"] = page
                new_rows.append(row)
                accounted.add(ident)
                continue
        proposals.setdefault("retired", {})[ident] = "?"
        stops.append(f"rule 6: {ident} ({humanize_title(record)}, {command}) would leave with no row, successor or reason")
    rows += new_rows
    # Settings home is today's `ms-settings:` row, titled "Settings".
    for row in rows:
        if row["id"] is None:
            row["id"] = natural_id(row)
    if stops:
        raise Refused("the build stopped:\n  " + "\n  ".join(stops))

    # Tuning: Windows' keywords; `kept`: the names of every today's id the row holds (M6, m2).
    for row in rows:
        kept = []
        for ident in [row["id"]] + row["formerly"]:
            record = today.get(ident)
            if not record:
                continue
            title = record.get("title")
            if title and fold(title) != fold(row["title"]):
                kept.append(title)
            kept += record.get("altNames", [])
        row["tuning"] = ";".join(row.pop("words"))
        row["kept"] = ";".join(keywords_of([";".join(kept)]))

    retired_rows = []
    for ident, record, reason in retired:
        command = record.get("command") or ""
        opened = working_open(command) if command else (record.get("last") or {}).get("open")
        source = "settings" if record.get("kind") == "Windows Settings" or command.startswith("ms-settings") else "control-panel"
        scopes = [source] if source == "control-panel" else ["settings"]
        if "url" in opened and opened["url"].startswith("ms-settings:"):
            alias = opened["url"][len("ms-settings:") :]
            scopes += sorted({"page:" + alias})
        retired_rows.append(
            {
                "id": ident,
                "key": "retired:" + ident,
                "source": source,
                "title": humanize_title(record),
                "area": record.get("area", ""),
                "open": opened,
                "scopes": scopes,
                "tuning": "",
                "kept": ";".join(keywords_of([";".join(record.get("altNames", []))])),
                "formerly": [],
                "when": [],
                "icon": SETTINGS_APP if source == "settings" else CONTROL,
                "reason": reason,
            }
        )

    out_rows = []
    for row in rows:
        shaped = {
            "id": row["id"],
            "key": row["key"],
            "source": row["source"],
            "title": row["title"],
            "area": row["area"],
            "open": row["open"],
            "scopes": row["scopes"],
            "tuning": row["tuning"],
            "kept": row["kept"],
            "formerly": row["formerly"],
            "when": row["when"],
            "icon": row["icon"],
        }
        if row.get("page"):
            shaped["page"] = row["page"]
        out_rows.append(shaped)
    out_rows.sort(key=lambda r: (r["source"], r["area"], r["title"], r["id"]))
    retired_rows.sort(key=lambda r: r["id"])

    pages_out = {}
    for page, decided in sorted(pages_decided.items()):
        pages_out[page] = {
            "address": decided["address"],
            "group": decided["group"],
            "needs": decided.get("needs", "none"),
            "icon": page_mark(decided["address"], decided["group"]),
            "aliases": page_aliases(page),
        }
    listed = {
        "version": 1,
        "builtFrom": {
            "windows": capture["windows"]["build"],
            "language": capture["windows"]["language"],
            "capture": "sha256:" + capture.get("_sha256", ""),
            "decisions": "sha256:" + decisions.get("_sha256", ""),
        },
        "groups": {g: n for g, n in sorted(groups.items())},
        "pages": pages_out,
        "rows": out_rows,
        "retired": retired_rows,
        # The pages this capture's Windows pairs that the build did not take (a header showed
        # Settings' front page, or no address or decision was confirmed): the live reader never
        # lays a row back on one of them (CHECK-DELTA-DIFF-CS2 M1).
        "withheld": sorted(page for page in pairing if page not in pages_decided),
    }
    check_rules(listed, capture, decisions, history, pending)

    # The history: every id ever shipped, with its last-shipped record.
    ids = {k: dict(v) for k, v in today.items()}
    for row in out_rows:
        record = ids.setdefault(row["id"], {})
        record["last"] = {"title": row["title"], "area": row["area"], "open": row["open"], "source": row["source"]}
    history_out = {"version": 1, "ids": {k: ids[k] for k in sorted(ids)}}

    to_confirm = unconfirmed(listed, capture, decisions)
    report.append(f"{len(out_rows)} rows, {len(retired_rows)} retired")
    for kind in ("settings", "security", "control", "applet", "task", "console", "kept"):
        report.append(f"  {kind}: {sum(1 for r in rows if r['kind'] == kind)}")
    for reason, what in sorted(left.items()):
        report.append(f"left out, {reason}: {len(what)}")
    before = {r["id"] for r in prev_rows}
    after = {r["id"] for r in out_rows}
    report.append(f"added {len(after - before)}, removed {len(before - after)}")
    return listed, history_out, to_confirm, report


def sentence(title):
    """A title in sentence case: the first word as it is, later words lower case unless they are
    all capitals or hold a capital after their first letter (VPN, Wi-Fi, OneDrive)."""
    words = title.split(" ")
    out = [words[0]]
    for word in words[1:]:
        if word.isupper() or any(ch.isupper() for ch in word[1:]) or not word[:1].isalpha():
            out.append(word)
        else:
            out.append(word.lower())
    return " ".join(out)


def natural_id(row):
    """A row's id when it took no older one (5.2, R6 M3)."""
    kind = row["kind"]
    # A Windows entry's id is its Windows id, whatever it opens (R6 M3): two Windows Security
    # entries share one address (account protection and dynamic lock status).
    if kind in ("settings", "security"):
        return "setting:entry:" + row["key"]
    if kind == "applet":
        return "setting:control /name " + row["open"]["parameters"][len("/name ") :]
    if kind == "task":
        return "setting:task:" + row["key"]
    if kind == "console":
        return "setting:" + row["key"][len("console:") :]
    return "setting:" + open_text(row["open"])


def propose_page(page, capture, history):
    """A page's proposed address, group and hardware kind (2.7, 2.9)."""
    aliases = capture["pairing"].get(page) or []
    today = {(r.get("command") or ""): r for r in history.get("ids", {}).values()}
    usable = [a for a in aliases if not is_action(a) and not extends_another(a, aliases)]
    in_today = [a for a in usable if "ms-settings:" + a in today]
    address = in_today[0] if len(in_today) == 1 else (usable[0] if usable else None)
    needs = "none"
    for part, kind in (("PowerAndBattery", "battery"), ("DevicesTouchpad", "touchpad"), ("DevicesPen", "pen"), ("DevicesTouch", "touch")):
        if part in page:
            needs = kind
            break
    return {"address": "ms-settings:" + address if address else None, "group": None, "needs": needs}


def unconfirmed(listed, capture, decisions):
    """The addresses rows open through pages, entry targets, Windows Security and kept rows with
    no recorded header, each with the header it should read."""
    headers = decisions.get("headers", {})
    wanted = expected_headers(listed, capture, decisions)
    return [
        {"address": address, "expect": expect}
        for address, expect in sorted(wanted.items())
        if address not in headers
    ]


def expected_headers(listed, capture, decisions):
    """Each confirmed address and the header it should read: its page's name, its Windows
    Security entry's name, or a kept row's page name or title."""
    wanted = {}
    for page, decided in decisions.get("pages", {}).items():
        wanted[decided["address"]] = capture["pageNames"].get(page) or capture["groups"].get(page.replace("_Home", "")) or page
    targets = decisions.get("entryTargets", {})
    entries = {e["id"]: e for e in capture["settings"]}
    for ident, alias in targets.items():
        entry = entries.get(ident)
        page = next((p for p in (entry or {}).get("pages", []) if p in decisions.get("pages", {})), None)
        if page:
            wanted.setdefault("ms-settings:" + alias, capture["pageNames"].get(page) or page)
    for row in listed["rows"]:
        if row["area"] == "Windows Security":
            wanted[row["open"]["url"]] = row["title"]
    # A kept row opens today's own address, which no page decision confirmed (m4): its page's
    # name, or its own title where the DLL pairs it with no page.
    for row in listed["rows"]:
        if row["key"].startswith("kept:"):
            page = row.get("page")
            named = capture["pageNames"].get(page) if page else None
            wanted.setdefault(row["open"]["url"], named or row["title"])
    return wanted


def check_rules(listed, capture, decisions, history, pending=None):
    """2.6's rules over a built list; the first that fails is raised, named. With `pending`, an
    address with no recorded header is listed there rather than raised."""
    rows, retired = listed["rows"], listed["retired"]
    addresses = set(capture["addresses"])
    for row in rows + retired:
        opened = row["open"]
        if "url" in opened:
            if not url_ok(opened["url"]):
                raise Refused(f"rule 1: {row['id']} opens {opened['url']}")
        elif not program_ok(opened):
            raise Refused(f"rule 1: {row['id']} runs {opened['program']} {opened['parameters']}")
        if not row["title"] or row["title"].startswith("@"):
            raise Refused(f"rule 7: {row['id']} has the title {row['title']!r}")
    chosen = set(decisions.get("entryTargets", {}).values())
    for row in rows:
        url = row["open"].get("url", "")
        if url.startswith("ms-settings:") and url != "ms-settings:":
            alias = url[len("ms-settings:") :]
            if is_action(alias):
                raise Refused(f"rule 2: {row['id']} opens the action address {url}")
            if url not in addresses and url != "ms-settings:":
                raise Refused(f"rule 2: {row['id']} opens {url}, which this capture's Windows does not have")
            # A kept row opens today's own address, which no proposal picked.
            page = None if row["key"].startswith("kept:") else row.get("page")
            if page and alias not in chosen and extends_another(alias, capture["pairing"].get(page) or []):
                raise Refused(f"rule 2: {row['id']} opens {url}, which extends another alias of its page")
    # Rule 3: every address opened through pages, entry targets, Windows Security or a kept row
    # has a recorded header that matches, or `notHere` on a page with a hardware kind.
    headers = decisions.get("headers", {})
    header_as = decisions.get("headerAs", {})
    needs_of = {d["address"]: d.get("needs", "none") for d in decisions.get("pages", {}).values()}
    for address, expect in sorted(expected_headers(listed, capture, decisions).items()):
        record = headers.get(address)
        if record is None:
            if pending is not None:
                pending.append(address)
                continue
            raise Refused(f"rule 3: {address} has no recorded header (expected {expect!r})")
        if record.get("notHere"):
            if needs_of.get(address, "none") == "none":
                raise Refused(f"rule 3: {address} is not here, and its page needs no hardware")
            continue
        header = record.get("header")
        if header != expect and header_as.get(address) != header:
            raise Refused(f"rule 3: {address} reads {header!r}, not {expect!r}")
    # Rule 5: ids distinct across rows, formerly and retired.
    seen = {}
    for row in rows + retired:
        for ident in [row["id"]] + row["formerly"]:
            if ident in seen:
                raise Refused(f"rule 5: {ident} is held by {seen[ident]} and {row['key']}")
            seen[ident] = row["key"]
    # Rule 6: every id in the history is a row's, in a formerly, or retired with a reason.
    for ident in history.get("ids", {}):
        if ident not in seen:
            raise Refused(f"rule 6: {ident} would leave with no row, successor or reason")
    for row in retired:
        if not row.get("reason") or row["reason"] == "?":
            raise Refused(f"rule 6: {row['id']} is retired with no reason")
    # Rule 7: no `;` inside a keyword; rule 9 is the sort above.
    for row in rows:
        if any(not word.strip() for word in row["tuning"].split(";") if row["tuning"]):
            raise Refused(f"rule 7: {row['id']}'s tuning holds an empty keyword")


def dump_list(listed):
    """`list.json` with each row and each page on a line of its own, keys sorted, LF."""
    one = lambda value: json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    lines = ["{"]
    lines.append(f'"builtFrom":{one(listed["builtFrom"])},')
    lines.append(f'"groups":{one(listed["groups"])},')
    lines.append('"pages":{')
    pages = list(listed["pages"].items())
    for k, (page, value) in enumerate(pages):
        lines.append(f"{one(page)}:{one(value)}" + ("," if k < len(pages) - 1 else ""))
    lines.append("},")
    for name in ("retired", "rows"):
        lines.append(f'"{name}":[')
        items = listed[name]
        for k, value in enumerate(items):
            lines.append(one(value) + ("," if k < len(items) - 1 else ""))
        lines.append("],")
    lines.append(f'"version":{listed["version"]},')
    lines.append(f'"withheld":{one(listed["withheld"])}')
    lines.append("}")
    return "\n".join(lines) + "\n"


def load_inputs():
    capture_bytes = (HERE / "capture.json").read_bytes() if (HERE / "capture.json").is_file() else None
    capture_data = read_json(HERE / "capture.json")
    capture_data["_sha256"] = hashlib.sha256(capture_bytes).hexdigest()
    decisions = read_json(HERE / "flashrail.json")
    decisions["_sha256"] = hashlib.sha256((HERE / "flashrail.json").read_bytes()).hexdigest()
    history = read_json(HERE / "history.json")
    previous = read_json(HERE / "list.json") if (HERE / "list.json").is_file() else None
    return capture_data, decisions, history, previous


def here_holds(check):
    """Whether one `when` check holds on this PC, read as the Windows loader reads it: for the
    build's report only, which compares the list with the shell's own lists (M2)."""
    import ctypes
    import os
    import winreg

    def key_of(path, view):
        hive, _, rest = path.partition("\\")
        hives = {
            "HKEY_LOCAL_MACHINE": winreg.HKEY_LOCAL_MACHINE,
            "HKEY_CURRENT_USER": winreg.HKEY_CURRENT_USER,
            "HKEY_CLASSES_ROOT": winreg.HKEY_CLASSES_ROOT,
        }
        flag = winreg.KEY_WOW64_32KEY if view == 32 else winreg.KEY_WOW64_64KEY
        return winreg.OpenKey(hives[hive.upper()], rest, 0, winreg.KEY_READ | flag)

    yes = True
    view = check.get("view", 64)
    if "file" in check:
        yes = os.path.exists(os.path.expandvars(check["file"].replace("%SystemRoot%", os.environ["SystemRoot"])))
    elif "is" in check:
        user32 = ctypes.windll.user32
        digitizer = user32.GetSystemMetrics(94)
        kind = check["is"]
        if kind == "mobile":
            yes = ctypes.windll.powrprof.PowerDeterminePlatformRoleEx(2) in (2, 8)
        elif kind == "pen":
            yes = digitizer & 0x0C != 0
        elif kind == "touch":
            yes = digitizer & 0x03 != 0
        elif kind == "digitizer":
            yes = digitizer & 0x0F != 0
        elif kind == "battery":
            status = (ctypes.c_ubyte * 12)()
            yes = not ctypes.windll.kernel32.GetSystemPowerStatus(status) or status[1] not in (128, 255)
        elif kind == "touchpad":
            parameters = (ctypes.c_uint32 * 11)(1)
            ok = user32.SystemParametersInfoW(0xAE, ctypes.sizeof(parameters), parameters, 0)
            yes = not ok or parameters[3] & 1 != 0
        elif kind == "domain":
            buffer = ctypes.create_unicode_buffer(256)
            size = ctypes.c_uint32(256)
            yes = bool(ctypes.windll.kernel32.GetComputerNameExW(2, buffer, ctypes.byref(size))) and size.value > 0
    elif "edition" in check:
        with key_of(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion", 64) as key:
            have = winreg.QueryValueEx(key, "EditionID")[0]
        want = check["edition"]
        yes = have.lower().startswith("core") if want == "home" else have.lower() == want.lower()
    elif "key" in check:
        try:
            with key_of(check["key"], view) as key:
                if "value" in check:
                    have = str(winreg.QueryValueEx(key, check["value"])[0])
                    yes = "equals" not in check or have.lower() == check["equals"].lower()
        except OSError:
            yes = False
    return yes != check.get("not", False)


def shell_report(listed, capture_data):
    """Control Panel's rows this PC's checks show, against what its shell lists (M2 3): each
    name one shows and the other does not."""
    shell = capture_data.get("shell")
    if not shell:
        return ["the capture holds no shell lists: rerun --capture"]
    listed_here = {
        r["title"]
        for r in listed["rows"]
        if r["source"] == "control-panel" and not r["key"].startswith("console:") and all(map(here_holds, r["when"]))
    }
    theirs = set(shell["tasks"]) | set(shell["items"])
    lines = []
    for label, names in (
        ("the list shows here and the shell does not", listed_here - theirs),
        ("the shell shows and the list does not here", theirs - listed_here),
    ):
        lines.append(f"{label}: {len(names)}")
        lines += [f"  {name}" for name in sorted(names)]
    return lines


def run_build():
    """The build: writes the list and the history only when every rule holds, and always the
    proposals and the addresses still to confirm."""
    capture_data, decisions, history, previous = load_inputs()
    write_pairing_fixture()
    proposals, pending = {}, []
    try:
        listed, history_out, to_confirm, report = build(capture_data, decisions, history, previous, proposals, pending)
    finally:
        write_json(TARGET / "proposals.json", proposals)
    write_json(TARGET / "to-confirm.json", to_confirm)
    print("\n".join(report))
    if sys.platform == "win32":
        print("\n".join(shell_report(listed, capture_data)))
    if pending:
        raise Refused(
            f"rule 3: {len(pending)} addresses have no recorded header; the header probe reads "
            "them from target/windows-settings/to-confirm.json, then --take-headers"
        )
    (HERE / "list.json").write_bytes(dump_list(listed).encode("utf-8"))
    write_json(HERE / "history.json", history_out)
    print("list.json and history.json written")


def verify(here):
    """`--check` over the files in `here`: a rebuild from the committed inputs must give the
    committed `list.json`, `history.json` and pairing fixture byte for byte, and the fixture
    must pair to the table `flashrail.json` declares."""
    def read_bytes(name):
        path = here / name
        if not path.is_file():
            raise Refused(f"{name} is missing")
        return path.read_bytes()

    def parse(name):
        try:
            return json.loads(read_bytes(name).decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as err:
            raise Refused(f"{name} does not parse: {err}") from err

    capture_data, decisions, history = parse("capture.json"), parse("flashrail.json"), parse("history.json")
    committed_list = read_bytes("list.json")
    committed_history = read_bytes("history.json")
    capture_data["_sha256"] = hashlib.sha256(read_bytes("capture.json")).hexdigest()
    decisions["_sha256"] = hashlib.sha256(read_bytes("flashrail.json")).hexdigest()
    previous = parse("list.json")
    # The history the list was built from is the one before this build added its records: the
    # committed history holds them already, and a rebuild over it adds the same ones again.
    listed, history_out, _, _ = build(capture_data, decisions, history, previous)
    if dump_list(listed).encode("utf-8") != committed_list:
        raise Refused("list.json differs from what its inputs build")
    if dumps(history_out).encode("utf-8") != committed_history:
        raise Refused("history.json differs from what its inputs build")
    if read_bytes("pairing-fixture.bin") != pairing_fixture():
        raise Refused("pairing-fixture.bin differs from its declared table")
    declared = decisions.get("pairingFixture")
    addresses, pages = pair_pages(pairing_fixture(), least=0)
    if declared != {"addresses": addresses, "pages": pages}:
        raise Refused("the pairing fixture does not pair to the table flashrail.json declares")


def take_headers(path):
    """Merges the header probe's output into `flashrail.json`'s `headers`."""
    taken = read_json(Path(path))
    decisions_path = HERE / "flashrail.json"
    decisions = read_json(decisions_path)
    headers = decisions.setdefault("headers", {})
    for record in taken:
        address = record["address"]
        if record.get("notHere"):
            headers[address] = {"notHere": True, "read": record["read"]}
        else:
            headers[address] = {"header": record.get("header"), "read": record["read"]}
    write_json(decisions_path, decisions)
    print(f"{len(taken)} headers taken into flashrail.json")


# ---------------------------------------------------------------------------------------------
# The pairing fixture (CHECK-DELTA-CS2-R6-DESIGN M4): a synthetic x64 image built from a
# declared table, paired by this script and by the Rust reader to the same table.
# ---------------------------------------------------------------------------------------------

FIXTURE_TEXT_RVA, FIXTURE_TEXT_RAW = 0x1000, 0x200
FIXTURE_RDATA_RVA, FIXTURE_RDATA_RAW = 0x2000, 0x400
FIXTURE_SIZE = 0x400
# What the code references, in order: a string it leads with (`lea` by `48 8D`, or `4C 8D`
# where marked), or a run of NOPs.
FIXTURE_CODE = [
    ("SettingsPageAlpha",),
    ("ms-settings:alpha",),
    ("ms-settings:shared",),
    ("nop", 16),
    ("SettingsPageBeta",),
    ("nop", 73),
    ("ms-settings:beta",),
    ("nop", 16),
    ("SettingsPageGamma",),
    ("ms-settings:gamma-one",),
    ("ms-settings:gamma-two",),
    ("ms-settings:gamma-three",),
    ("ms-settings:gamma",),
    ("nop", 16),
    ("SettingsPageDelta",),
    ("ms-settings:delta-r12", "4c"),
    ("ms-settings:shared",),
    ("ms-settings:nonul",),
    ("nop", 100),
    ("ms-settings:lonely",),
]
FIXTURE_UNTERMINATED = {"ms-settings:nonul"}
FIXTURE_EXPECTED = {
    "addresses": [
        "ms-settings:alpha",
        "ms-settings:beta",
        "ms-settings:delta-r12",
        "ms-settings:gamma",
        "ms-settings:gamma-one",
        "ms-settings:gamma-three",
        "ms-settings:gamma-two",
        "ms-settings:lonely",
        "ms-settings:shared",
    ],
    "pages": {
        "SettingsPageAlpha": ["alpha", "shared"],
        "SettingsPageDelta": ["delta-r12", "shared"],
        "SettingsPageGamma": ["gamma-one", "gamma-two"],
    },
}


def pairing_fixture():
    """The fixture image's bytes, from `FIXTURE_CODE`."""
    rdata = bytearray()
    where = {}
    for item in FIXTURE_CODE:
        name = item[0]
        if name == "nop" or name in where:
            continue
        where[name] = FIXTURE_RDATA_RVA + len(rdata)
        rdata += name.encode("utf-16le")
        # A run with no NUL after it is no string: a control character ends it instead.
        rdata += b"\x01\x00" if name in FIXTURE_UNTERMINATED else b"\x00\x00"
        while len(rdata) % 8:
            rdata += b"\x00"
    text = bytearray()
    for item in FIXTURE_CODE:
        if item[0] == "nop":
            text += b"\x90" * item[1]
            continue
        prefix = b"\x4c" if len(item) > 1 and item[1] == "4c" else b"\x48"
        rip = FIXTURE_TEXT_RVA + len(text) + 7
        text += prefix + b"\x8d\x05" + struct.pack("<i", where[item[0]] - rip)
    if len(text) > FIXTURE_SIZE or len(rdata) > FIXTURE_SIZE:
        raise Refused("the pairing fixture outgrew its sections")
    image = bytearray(FIXTURE_RDATA_RAW + FIXTURE_SIZE)
    image[0:2] = b"MZ"
    struct.pack_into("<I", image, 0x3C, 0x80)
    image[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HH", image, 0x84, 0x8664, 2)
    struct.pack_into("<H", image, 0x80 + 20, 0xF0)
    table = 0x80 + 24 + 0xF0
    for k, (name, rva, raw) in enumerate(
        ((b".text", FIXTURE_TEXT_RVA, FIXTURE_TEXT_RAW), (b".rdata", FIXTURE_RDATA_RVA, FIXTURE_RDATA_RAW))
    ):
        struct.pack_into("<8sIIII", image, table + 40 * k, name, FIXTURE_SIZE, rva, FIXTURE_SIZE, raw)
    image[FIXTURE_TEXT_RAW : FIXTURE_TEXT_RAW + len(text)] = text
    image[FIXTURE_RDATA_RAW : FIXTURE_RDATA_RAW + len(rdata)] = rdata
    return bytes(image)


def write_pairing_fixture():
    (HERE / "pairing-fixture.bin").write_bytes(pairing_fixture())


# ---------------------------------------------------------------------------------------------
# The generator's own cases (11.1), on small fixtures; `--check` runs them after the bytes.
# ---------------------------------------------------------------------------------------------

POWER = "{025A5937-A6BE-4686-A844-36FE4BEC8B6D}"


def fixture():
    """A capture, decisions and history small enough to read whole."""
    entry = lambda ident, name, page, keywords="": {
        "id": ident, "name": name, "keywords": keywords, "pages": [page], "host": None, "context": None,
    }
    task = lambda ident, applet, name, program, conditions: {
        "id": ident, "applet": applet, "name": name, "keywords": [], "needsElevation": False,
        "command": "%windir%\\system32\\" + program, "conditions": conditions,
    }
    capture_data = {
        "windows": {"build": "1.1", "language": "en-US", "edition": "Professional"},
        "settings": [
            entry("AAA_SettingsPageDisplay", "Display", "SettingsPageDisplay", "monitor;screen;tv"),
            entry("AAA_Display_NightLight", "Night light", "SettingsPageDisplay", "blue light"),
            entry("AAA_Display_Scale", "Scale", "SettingsPageDisplay", "zoom"),
            entry("AAA_Display_ScaleTwin", "Scale", "SettingsPageDisplay", "bigger"),
            entry("AAA_SettingsPageSound", "Sound", "SettingsPageSound", "volume"),
            {"id": "Defender_Threat", "name": "Virus & threat protection", "keywords": "virus", "pages": [],
             "host": SECURITY_HOST, "context": "Threat"},
            {"id": "ControlPanel", "name": "Control Panel", "keywords": "", "pages": [], "host": COMMAND_HOST,
             "context": None},
        ],
        "classic": {
            # Windows' search shows the task only where IrDA is: a condition the task file lacks.
            "{IRDA}": {"condition": {"kind": "IsIrDASupported", "invert": False},
                       "context": "%windir%\\system32\\irftp.exe", "name": "Send a file"},
            # Windows' search opens another program for this one, under that program's condition.
            "{HELPME}": {"condition": {"kind": "RegKeyExists", "invert": False,
                                       "params": {"Regkey": "HKEY_CURRENT_USER\\SOFTWARE\\Classes\\ms-help"}},
                         "context": "ms-help://network", "name": "Fix the network"},
            # A task's Classic check of its applet's own NameSpace key, which is registered only in
            # the 32-bit view.
            "{PENTASK}": {"condition": {"kind": "RegkeyExists", "invert": False,
                                        "params": {"Regkey": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{{PEN}}"}},
                          "context": "Microsoft.PenAndTouch", "name": "Change pen settings"},
        },
        "addresses": sorted([
            "ms-settings:display", "ms-settings:nightlight", "ms-settings:display-advanced", "ms-settings:sound",
            "ms-settings:windowsupdate-action", "ms-settings:signinoptions-launchfaceenrollment",
            "ms-settings:windowsinsider-optin", "ms-settings:refused",
        ]),
        "pairing": {
            "SettingsPageDisplay": ["display", "nightlight", "display-advanced"],
            "SettingsPageSound": ["sound"],
            # Paired, and no decision took it (its header showed Settings' front page).
            "SettingsPageRefused": ["refused"],
        },
        "groups": {"SettingsPageGroupPCSystem": "System"},
        "pageNames": {"SettingsPageDisplay": "Display", "SettingsPageSound": "Sound"},
        "applets": [
            {"clsid": POWER, "canonical": "Microsoft.PowerOptions", "name": "Power Options", "where": ["HKLM64"],
             "icon": "%SystemRoot%\\System32\\powercpl.dll,-1", "module": None, "condition": None},
            {"clsid": "{THIRD}", "canonical": "Vendor.Panel", "name": "Vendor panel", "where": ["HKLM64"],
             "icon": None, "module": None, "condition": None},
            # Registered only in the 32-bit view, its Classic condition its own NameSpace key.
            {"clsid": "{PEN}", "canonical": "Microsoft.PenAndTouch", "name": "Pen and Touch", "where": ["HKLM32"],
             "icon": None, "module": None,
             "condition": {"kind": "RegkeyExists", "invert": False,
                           "params": {"Regkey": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{{PEN}}"}}},
            {"clsid": "{SEARCH}", "canonical": "Microsoft.Search", "name": "Search", "where": ["HKLM32"],
             "icon": None, "module": None,
             "condition": {"kind": "RegkeyExists", "invert": False, "params": {"Regkey": "HKEY_LOCAL_MACHINE\\SOFTWARE\\Search"}}},
            {"clsid": "{LOCKER}", "canonical": "Microsoft.Locker", "name": "Locker", "where": ["HKLM64"],
             "icon": None, "module": None,
             "condition": {"kind": "COMCondition", "invert": False, "params": {"CLSID": "{class-a}"}}},
        ],
        "tasks": [
            {"id": "{LID}", "applet": POWER, "name": "Change what closing the lid does", "keywords": ["lid;close"],
             "needsElevation": False, "controlpanel": {"name": "Microsoft.PowerOptions", "page": "pageGlobalSettings"},
             "conditions": [{"kind": "IsMobilePC", "invert": False}]},
            {"id": "{MSDT}", "applet": POWER, "name": "Find and fix power problems", "keywords": [],
             "needsElevation": False, "command": "%windir%\\system32\\msdt.exe -id PowerDiagnostic", "conditions": []},
            {"id": "{HELP}", "applet": POWER, "name": "Learn about power", "keywords": [], "needsElevation": False,
             "command": "mshelp://windows/?id=1", "conditions": []},
            {"id": "{HOME}", "applet": POWER, "name": "Get more features", "keywords": [], "needsElevation": False,
             "command": "%windir%\\system32\\upgrade.exe",
             "conditions": [{"kind": "SkuEquals", "invert": False, "params": {"Sku": "anyhome"}}]},
            {"id": "{SIDESHOW}", "applet": POWER, "name": "Change SideShow settings", "keywords": [],
             "needsElevation": False, "command": "%windir%\\system32\\sideshow.exe",
             "conditions": [{"kind": "IsAuxDisplayConnected", "invert": False}]},
            {"id": "{DISK}", "applet": POWER, "name": "Create and format hard disk partitions",
             "keywords": ["partition;format"], "needsElevation": True,
             "command": "%windir%\\system32\\mmc.exe %windir%\\system32\\diskmgmt.msc", "conditions": []},
            task("{FLICKS}", "{PEN}", "Change flicks", "pen.exe", []),
            {"id": "{PENTASK}", "applet": "{PEN}", "name": "Change pen settings", "keywords": [], "needsElevation": False,
             "controlpanel": {"name": "Microsoft.PenAndTouch", "page": None}, "conditions": []},
            task("{IRDA}", "{GONE}", "Send a file", "irftp.exe", []),
            task("{HELPME}", "{GONE}", "Fix the network", "ndf.exe", []),
            {"id": "{LOCK}", "applet": "{LOCKER}", "name": "Manage the locker", "keywords": [], "needsElevation": False,
             "controlpanel": {"name": "Microsoft.Locker", "page": None},
             "conditions": [{"kind": "COMCondition", "invert": False, "params": {"CLSID": "{CLASS-B}"}}]},
            task("{UNLOCK}", POWER, "Open the locker", "unlock.exe",
                 [{"kind": "COMCondition", "invert": True, "params": {"CLSID": "{class-b}"}}]),
            # One title and one open under conditions that exclude each other, and under a part of
            # another's.
            task("{CLICK1}", POWER, "Change clicks", "click.exe", [{"kind": "IsMobilePC", "invert": False}]),
            task("{CLICK2}", POWER, "Change clicks", "click.exe", [{"kind": "IsMobilePC", "invert": True}]),
            task("{NARROW}", POWER, "Wide", "wide.exe", [{"kind": "IsMobilePC", "invert": False}]),
            task("{WIDE}", POWER, "Wide", "wide.exe", []),
        ],
        "consoles": {"fsmgmt.msc": "Shared Folders", "compmgmt.msc": "Computer Management"},
        "tools": ["compmgmt.msc"],
        "pageNamesUnused": None,
    }
    record = lambda title, command, kind="Windows Settings", alt=(): {
        "title": title, "area": "", "command": command, "kind": kind, "altNames": list(alt),
    }
    history = {
        "version": 1,
        "ids": {
            "setting:ms-settings:": record("Open Settings App", "ms-settings:"),
            "setting:ms-settings:display": record("Display", "ms-settings:display"),
            "setting:ms-settings:nightlight": record("Night Light Settings", "ms-settings:nightlight"),
            "setting:ms-settings:sound": record("Sound", "ms-settings:sound"),
            "setting:control /name Microsoft.PowerOptions": record(
                "Power Options", "control /name Microsoft.PowerOptions", "Control Panel"
            ),
            "setting:fsmgmt.msc": record("Shared Folders", "fsmgmt.msc", "Windows Tools"),
            "setting:compmgmt.msc": record("Computer Management", "compmgmt.msc", "Windows Tools"),
            "setting:diskmgmt.msc": record("Disk Management", "diskmgmt.msc", "Windows Tools", ("GPT", "MBR")),
            # An address no entry opens: kept as its own row.
            "setting:ms-settings:display-advanced": record("Advanced display", "ms-settings:display-advanced"),
        },
    }
    header = lambda text: {"header": text, "read": "2026-11-26"}
    decisions = {
        "applets": {"Microsoft.PenAndTouch": {"when": [{"is": "pen"}]}},
        "conditions": {
            "IsMobilePC": "check", "SkuEquals": "check", "IsAuxDisplayConnected": "fails", "IsIrDASupported": "fails",
            "RegKeyExists": "check",
            "COMCondition": {"{CLASS-A}": {"edition": "home", "not": True}, "{class-b}": {"edition": "home", "not": True}},
        },
        "pages": {
            "SettingsPageDisplay": {"address": "ms-settings:display", "group": "SettingsPageGroupPCSystem", "needs": "none"},
            "SettingsPageSound": {"address": "ms-settings:sound", "group": "SettingsPageGroupPCSystem", "needs": "none"},
        },
        "entryTargets": {"AAA_Display_NightLight": "nightlight"},
        "headers": {
            "ms-settings:display": header("Display"),
            "ms-settings:nightlight": header("Display"),
            "ms-settings:sound": header("Sound"),
            "windowsdefender://Threat": header("Virus & threat protection"),
            "ms-settings:display-advanced": header("Display"),
        },
        "names": {"kept:ms-settings:display-advanced": "Advanced display"},
        "retired": {"setting:compmgmt.msc": "Windows Tools opens it"},
    }
    return capture_data, decisions, history


def run_cases():
    """G1 to G13. Each raises AssertionError naming what it found."""
    import copy
    import tempfile

    def built(capture_data=None, decisions=None, history=None, previous=None):
        c, d, h = fixture()
        return build(capture_data or c, decisions or d, history or h, previous)

    def refused(label, *args, **kwargs):
        try:
            built(*args, **kwargs)
        except Refused as why:
            return str(why)
        raise AssertionError(f"{label}: the build did not stop")

    listed, history_out, _, _ = built()
    rows = {r["key"]: r for r in listed["rows"]}

    def files_cases():
        """G1 a changed byte fails the check; G2 a missing input fails it. After G7, whose
        rebuild over a previous list this check repeats on every run."""
        with tempfile.TemporaryDirectory() as folder:
            here = Path(folder)
            c, d, h = fixture()
            d["pairingFixture"] = dict(zip(("addresses", "pages"), pair_pages(pairing_fixture(), least=0)))
            for name, value in (("capture.json", c), ("flashrail.json", d), ("history.json", h)):
                write_json(here / name, value)
            c["_sha256"] = hashlib.sha256((here / "capture.json").read_bytes()).hexdigest()
            d["_sha256"] = hashlib.sha256((here / "flashrail.json").read_bytes()).hexdigest()
            first, first_history, _, _ = build(c, d, h, None)
            (here / "list.json").write_bytes(dump_list(first).encode("utf-8"))
            write_json(here / "history.json", first_history)
            (here / "pairing-fixture.bin").write_bytes(pairing_fixture())
            verify(here)
            text = (here / "list.json").read_text(encoding="utf-8")
            (here / "list.json").write_text(
                text.replace('"title":"Scale"', '"title":"Scalf"', 1), encoding="utf-8", newline="\n"
            )
            try:
                verify(here)
                raise AssertionError("G1: a changed title passed the check")
            except Refused as why:
                assert "list.json" in str(why), f"G1: {why}"
            (here / "capture.json").unlink()
            try:
                verify(here)
                raise AssertionError("G2: a missing capture passed the check")
            except Refused as why:
                assert "capture.json is missing" in str(why), f"G2: {why}"

    # G3 an address without its header, a wrong header, and notHere on a page needing nothing.
    for change, said in (
        (lambda d: d["headers"].pop("ms-settings:sound"), "rule 3: ms-settings:sound has no recorded header"),
        (lambda d: d["headers"].__setitem__("ms-settings:display", {"header": "Sound", "read": "x"}),
         "rule 3: ms-settings:display reads 'Sound'"),
        (lambda d: d["headers"].__setitem__("ms-settings:display", {"notHere": True, "read": "x"}),
         "rule 3: ms-settings:display is not here"),
    ):
        c, d, h = fixture()
        change(d)
        why = refused("G3", c, d, h)
        assert said in why, f"G3: {why}"

    # G4 an action address is never a target; Display's proposal is `display`.
    for alias in ("windowsupdate-action", "signinoptions-launchfaceenrollment", "windowsinsider-optin"):
        assert is_action(alias), f"G4: {alias} passed as a page"
    c, d, h = fixture()
    assert propose_page("SettingsPageDisplay", c, h)["address"] == "ms-settings:display", "G4: display-advanced proposed"
    d["entryTargets"]["AAA_Display_Scale"] = "windowsupdate-action"
    why = refused("G4", c, d, h)
    assert "rule 2" in why and "windowsupdate-action" in why, f"G4: {why}"

    # G5 an unknown condition stops the build, named.
    c, d, h = fixture()
    c["tasks"][0]["conditions"] = [{"kind": "IsFooAvailable", "invert": False}]
    why = refused("G5", c, d, h)
    assert "IsFooAvailable" in why and "rule 4" in why, f"G5: {why}"

    # G6 a history id cannot leave undecided.
    c, d, h = fixture()
    # A page Windows dropped: its decision and its address gone.
    del d["pages"]["SettingsPageSound"]
    c["addresses"].remove("ms-settings:sound")
    why = refused("G6", c, d, h)
    assert "setting:ms-settings:sound" in why and "rule 6" in why, f"G6: {why}"

    # G10 which row of a page takes today's id.
    assert rows["AAA_SettingsPageDisplay"]["id"] == "setting:ms-settings:display", "G10: the page's own entry"
    c, d, h = fixture()
    c["settings"] = [e for e in c["settings"] if e["id"] != "AAA_SettingsPageDisplay"]
    c["settings"].append({"id": "AAA_Display_Main", "name": "Display", "keywords": "", "pages": ["SettingsPageDisplay"],
                          "host": None, "context": None})
    titled, _, _, _ = build(c, d, h, None)
    assert next(r["id"] for r in titled["rows"] if r["key"] == "AAA_Display_Main") == "setting:ms-settings:display", "G10"
    c["settings"] = [e for e in c["settings"] if e["id"] != "AAA_Display_Main"]
    c["settings"].append({"id": "AAA_Display_Other", "name": "Brightness", "keywords": "",
                          "pages": ["SettingsPageDisplay"], "host": None, "context": None})
    why = refused("G10", c, d, h)
    assert "rule 8" in why and "setting:ms-settings:display" in why, f"G10: {why}"

    # G7 ids stay put across rebuilds: entries reversed and one Windows id renamed; the same
    # Windows id with another target keeps its id (R6 M3).
    def rebuilt(*args):
        try:
            return build(*args)[0]
        except Refused as why:
            raise AssertionError(f"G7: the rebuild stopped: {why}") from why

    c, d, h = fixture()
    first = rebuilt(c, d, h, None)
    c2 = copy.deepcopy(c)
    c2["settings"].reverse()
    for e in c2["settings"]:
        if e["id"] == "AAA_Display_Scale":
            e["id"] = "AAA_Display_ScaleRenamed"
    again = rebuilt(c2, d, h, first)
    by_title = lambda lst: {(r["title"], open_text(r["open"])): r["id"] for r in lst["rows"]}
    assert by_title(first) == by_title(again), "G7: an id moved"
    d2 = copy.deepcopy(d)
    d2["entryTargets"]["AAA_Display_Scale"] = "display-advanced"
    d2["headers"]["ms-settings:display-advanced"] = {"header": "Display", "read": "x"}
    moved = rebuilt(c, d2, h, first)
    scale = lambda lst: next(r["id"] for r in lst["rows"] if r["key"] == "AAA_Display_Scale")
    assert scale(moved) == scale(first) == "setting:entry:AAA_Display_Scale", f"G7: {scale(moved)}"

    files_cases()

    # G8 the rows follow 3.1.
    settings, classic = split_cache([
        {"System.ParsingName": "Classic_{X}", "System.Setting.SettingID": "{X}", "System.Comment": "Old"},
        {"System.ParsingName": "AAA_New", "System.Comment": "New", "SettingPaths": [{"System.Setting.PageID": "P"}]},
    ])
    assert [s["id"] for s in settings] == ["AAA_New"] and list(classic) == ["{X}"], "G8: a Classic entry is a row"
    assert "{MSDT}" not in rows and "{HELP}" not in rows and "{SIDESHOW}" not in rows, "G8: a task left out shipped"
    power_key = {"key": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{POWER}"}
    home = rows["{HOME}"]["when"]
    assert home[0] == {"file": "%SystemRoot%\\system32\\upgrade.exe"} and home[-1] == {"edition": "home"}, f"G8: {home}"
    assert rows["{LID}"]["when"] == [
        {"key": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{POWER}"}, {"is": "mobile"}], f"G8: {rows['{LID}']['when']}"
    assert rows["{LID}"]["area"] == "Power Options", "G8: the task's area"
    assert "{THIRD}" not in rows, "G8: a third-party applet shipped"
    assert "AAA_Display_ScaleTwin" not in rows and "bigger" in rows["AAA_Display_Scale"]["tuning"], "G8: twins"

    # G9 both cache shapes read alike, and the newer cache wins.
    wrapped = json.dumps([{"System.ParsingName": {"Type": 12, "Value": "AAA_A.settingcontent-ms"},
                           "System.Comment": {"Type": 12, "Value": "A"},
                           "SettingPaths": [{"System.Setting.PageID": {"Type": 12, "Value": "P"}}]}])
    flat = json.dumps(["{STRAY}", {"System.ParsingName": "AAA_A", "System.Comment": "A",
                                   "SettingPaths": [{"System.Setting.PageID": "P"}]}])
    assert split_cache(cache_entries(wrapped)) == split_cache(cache_entries(flat)), "G9: the shapes differ"
    assert newest([("older", 1), ("newer", 2)]) == "newer", "G9: the older cache won"

    # G11 a today's name still finds its row.
    disk = rows["{DISK}"]
    assert disk["id"] == "setting:diskmgmt.msc", f"G11: {disk['id']}"
    for word in ("Disk Management", "GPT", "MBR"):
        assert word in disk["kept"].split(";"), f"G11: {word} not in {disk['kept']}"

    # G12 a sub-page entry opens its own alias and takes today's id: with no decision, its alias
    # is proposed (today's "Night Light Settings" folds equal to "Night light"), and with it the
    # row opens the alias under today's id.
    c, d, h = fixture()
    del d["entryTargets"]["AAA_Display_NightLight"]
    proposed = {}
    try:
        build(c, d, h, None, proposed)
    except Refused:
        pass
    assert proposed.get("entryTargets", {}).get("AAA_Display_NightLight") == "nightlight", f"G12: {proposed}"
    night = rows["AAA_Display_NightLight"]
    assert night["open"] == {"url": "ms-settings:nightlight"}, f"G12: {night['open']}"
    assert night["id"] == "setting:ms-settings:nightlight", f"G12: {night['id']}"

    # G13 the pairing fixture pairs to its declared table.
    addresses, pages = pair_pages(pairing_fixture(), least=0)
    assert {"addresses": addresses, "pages": pages} == FIXTURE_EXPECTED, f"G13: {pages}"

    # G14 the list names the pages the capture pairs and the build did not take (M1).
    assert listed["withheld"] == ["SettingsPageRefused"], f"G14: withheld {listed['withheld']}"
    assert '"withheld":["SettingsPageRefused"]' in dump_list(listed), "G14: list.json does not carry withheld"

    # G15 each COM class has its own decision, inverted where Windows inverts it; an undecided
    # class, or COMCondition handled as one kind, stops the build (M2).
    locker = {"key": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{{LOCKER}}"}
    not_home = {"edition": "home", "not": True}
    assert rows["{LOCKER}"]["when"] == [locker, not_home], f"G15: the applet {rows['{LOCKER}']['when']}"
    assert rows["{LOCK}"]["when"] == [locker, not_home], f"G15: its task {rows['{LOCK}']['when']}"
    assert {"edition": "home"} in rows["{UNLOCK}"]["when"], f"G15: the inverted class {rows['{UNLOCK}']['when']}"
    c, d, h = fixture()
    del d["conditions"]["COMCondition"]["{class-b}"]
    why = refused("G15", c, d, h)
    assert "rule 4: the COM class {CLASS-B}" in why, f"G15: {why}"
    c, d, h = fixture()
    d["conditions"]["COMCondition"] = "check"
    why = refused("G15", c, d, h)
    assert "one decision per COM class" in why, f"G15: {why}"

    # G16 an applet registered only in the 32-bit view is checked there, its Classic check of its
    # own NameSpace key with it, and a person's check for it joins (M2, m2).
    pen_key = {"key": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{{PEN}}", "view": 32}
    assert rows["{PEN}"]["when"] == [pen_key, {"is": "pen"}], f"G16: {rows['{PEN}']['when']}"
    search = [{"key": f"HKEY_LOCAL_MACHINE\\{NAMESPACE}\\{{SEARCH}}", "view": 32},
              {"key": "HKEY_LOCAL_MACHINE\\SOFTWARE\\Search", "view": 32}]
    assert rows["{SEARCH}"]["when"] == search, f"G16: a 32-bit applet's condition {rows['{SEARCH}']['when']}"

    # G17 one title and one open collapse only where one row shows wherever the other would:
    # the row with fewer checks is kept; checks that exclude each other ship both (m1).
    assert "{CLICK1}" in rows and "{CLICK2}" in rows, "G17: a row under one condition was collapsed into another"
    assert "{WIDE}" in rows and "{NARROW}" not in rows, "G17: the row with more checks was kept"
    assert {"is": "mobile"} not in rows["{WIDE}"]["when"], f"G17: the kept row's checks {rows['{WIDE}']['when']}"

    # G18 a task opening a program needs what its applet needs, and its Classic entry's
    # condition where that entry opens the same program (m2).
    flicks = rows["{FLICKS}"]["when"]
    assert flicks == [{"file": "%SystemRoot%\\system32\\pen.exe"}, pen_key, {"is": "pen"}], f"G18: {flicks}"
    assert "{IRDA}" not in rows, "G18: a task its Classic condition hides shipped"
    assert rows["{HELPME}"]["when"] == [{"file": "%SystemRoot%\\system32\\ndf.exe"}], f"G18: {rows['{HELPME}']['when']}"
    pen_task = rows["{PENTASK}"]["when"]
    assert pen_task == [pen_key, {"is": "pen"}], f"G18: a task's Classic check of its applet's key {pen_task}"

    # G19 a kept row's address is confirmed by its header like any other, and waits for the
    # header probe until it is (m4).
    assert "kept:ms-settings:display-advanced" in rows, "G19: the fixture's kept row"
    c, d, h = fixture()
    d["headers"].pop("ms-settings:display-advanced")
    why = refused("G19", c, d, h)
    assert "rule 3: ms-settings:display-advanced has no recorded header" in why, f"G19: {why}"
    waiting = unconfirmed(listed, c, d)
    assert waiting == [{"address": "ms-settings:display-advanced", "expect": "Display"}], f"G19: {waiting}"
    print("windows-settings: G1 to G19 passed")


# ---------------------------------------------------------------------------------------------
# Files.
# ---------------------------------------------------------------------------------------------


def dumps(value):
    """The one JSON form every file here is written in: keys sorted, one space indent, LF."""
    return json.dumps(value, ensure_ascii=False, sort_keys=True, indent=1) + "\n"


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(dumps(value).encode("utf-8"))


def read_json(path):
    if not path.is_file():
        raise Refused(f"{path.relative_to(ROOT).as_posix()} is missing")
    try:
        return json.loads(path.read_bytes().decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as err:
        raise Refused(f"{path.relative_to(ROOT).as_posix()} does not parse: {err}") from err


def main():
    args = sys.argv[1:]
    try:
        if args == ["--capture"]:
            capture()
        elif args == []:
            run_build()
        elif len(args) == 2 and args[0] == "--take-headers":
            take_headers(args[1])
        elif args == ["--check"]:
            verify(HERE)
            print("windows-settings: the list is what its inputs build")
            run_cases()
        elif args == ["--cases"]:
            run_cases()
        else:
            raise Refused(f"unknown arguments {args}")
    except Refused as why:
        print(f"windows-settings: {why}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
