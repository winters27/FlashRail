//! Whether a folder is synced by a cloud or sync client: Windows Cloud Files
//! sync roots (OneDrive, Dropbox and every client built on them), OneDrive and
//! Dropbox's own registrations, Nextcloud and ownCloud folder lists, and a
//! Syncthing or Resilio marker in the folder or above.
//!
//! `CfGetSyncRootInfoByPath` is queried only after confirming via `SyncRootManager`
//! that `folder` lies beneath a registered root, avoiding the Windows 11 26300
//! process-handle leak when querying arbitrary local paths.

use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::CloudFilters::{
    CfGetSyncRootInfoByPath, CF_SYNC_ROOT_INFO_PROVIDER, CF_SYNC_ROOT_PROVIDER_INFO,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_RoamingAppData, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG,
};

/// Human-readable name of a cloud or sync client holding a destination folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudClient(pub String);

/// What cloud detection found for a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudSeen {
    /// `client` syncs the folder; `root` is the top of what it syncs.
    Synced { client: CloudClient, root: PathBuf },
    /// A client's own list of folders exists but could not be read, so the
    /// folder may be one of them.
    Unreadable { client: CloudClient },
}

/// The roots the clients' own lists name, and the clients whose list
/// could not be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientRoots {
    pub roots: Vec<(PathBuf, CloudClient)>,
    pub unreadable: Vec<CloudClient>,
}

/// An open read-only Windows registry key closed on drop.
struct Key(HKEY);

impl Key {
    fn open(root: HKEY, sub: &str) -> Option<Key> {
        let sub: Vec<u16> = sub.encode_utf16().chain([0]).collect();
        let mut key = HKEY::default();
        // SAFETY: `sub` is NUL-terminated and `key` receives the opened handle.
        let opened = unsafe { RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut key) };
        (opened == ERROR_SUCCESS).then_some(Key(key))
    }

    fn string(&self, name: &str) -> Option<String> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `len` bytes and receives the wide string.
        let read = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len as *mut u32),
            )
        };
        if read != ERROR_SUCCESS {
            return None;
        }
        let units = (len as usize / 2).min(buf.len());
        let text = &buf[..units];
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        Some(String::from_utf16_lossy(&text[..end]))
    }

    fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` holds `len` UTF-16 code units.
            let read = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if read != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }

    fn value_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0.. {
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` holds `len` UTF-16 code units.
            let read = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if read != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: `self.0` was opened via `RegOpenKeyExW`.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn known_folder(id: &GUID) -> Result<PathBuf, String> {
    // SAFETY: `id` is a valid known-folder GUID; returned pointer is freed with `CoTaskMemFree`.
    let raw =
        unsafe { SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None) }.map_err(|e| e.message())?;
    let path = unsafe { raw.to_string() }.map_err(|e| e.to_string());
    unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
    path.map(PathBuf::from)
}

fn plain(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text
            .strip_prefix(r"\\?\")
            .map(str::to_owned)
            .unwrap_or(text),
    };
    text.trim_end_matches('\\').to_lowercase()
}

/// Whether `folder` equals `root` or lies inside it (case-insensitive on Windows).
pub fn under_root(folder: &Path, root: &Path) -> bool {
    let (folder, root) = (plain(folder), plain(root));
    !root.is_empty()
        && (folder == root
            || folder
                .strip_prefix(&root)
                .is_some_and(|rest| rest.starts_with('\\')))
}

/// Cloud detection for `folder`.
pub fn cloud_of(folder: &Path) -> Option<CloudSeen> {
    if let Some(seen) = sync_root(folder) {
        return Some(seen);
    }
    judge(folder, &client_roots(), marker(folder))
}

/// Classifies `folder` given parsed client roots and any marker ancestor.
pub fn judge(
    folder: &Path,
    clients: &ClientRoots,
    marker: Option<(PathBuf, CloudClient)>,
) -> Option<CloudSeen> {
    let listed = clients
        .roots
        .iter()
        .find(|(root, _)| under_root(folder, root));
    if let Some((root, client)) = listed {
        return Some(CloudSeen::Synced {
            client: client.clone(),
            root: root.clone(),
        });
    }
    if let Some((root, client)) = marker {
        return Some(CloudSeen::Synced { client, root });
    }
    clients
        .unreadable
        .first()
        .map(|client| CloudSeen::Unreadable {
            client: client.clone(),
        })
}

const SYNC_ROOT_MANAGER: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";

fn registered_roots() -> Vec<PathBuf> {
    let Some(manager) = Key::open(HKEY_LOCAL_MACHINE, SYNC_ROOT_MANAGER) else {
        return Vec::new();
    };
    manager
        .subkeys()
        .iter()
        .filter_map(|id| {
            Key::open(
                HKEY_LOCAL_MACHINE,
                &format!(r"{SYNC_ROOT_MANAGER}\{id}\UserSyncRoots"),
            )
        })
        .flat_map(|users| {
            users
                .value_names()
                .into_iter()
                .filter_map(move |sid| users.string(&sid))
        })
        .filter(|folder| !folder.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn root_of(folder: &Path, roots: Vec<PathBuf>) -> Option<PathBuf> {
    roots
        .into_iter()
        .filter(|root| under_root(folder, root))
        .max_by_key(|root| root.as_os_str().len())
}

/// Returns the Cloud Files sync root holding `folder`, guarded by `SyncRootManager` lookup
/// first so `CfGetSyncRootInfoByPath` is never called for unsynced directories.
fn sync_root(folder: &Path) -> Option<CloudSeen> {
    let root = root_of(folder, registered_roots())?;
    let wide = wide(folder);
    let mut info = CF_SYNC_ROOT_PROVIDER_INFO::default();
    // SAFETY: `info` is an initialized output buffer matching the given byte length.
    unsafe {
        CfGetSyncRootInfoByPath(
            PCWSTR(wide.as_ptr()),
            CF_SYNC_ROOT_INFO_PROVIDER,
            (&mut info as *mut CF_SYNC_ROOT_PROVIDER_INFO).cast(),
            std::mem::size_of::<CF_SYNC_ROOT_PROVIDER_INFO>() as u32,
            None,
        )
    }
    .ok()?;
    let end = info
        .ProviderName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.ProviderName.len());
    let name = String::from_utf16_lossy(&info.ProviderName[..end]);
    let client = CloudClient(if name.is_empty() {
        "a cloud sync app".to_owned()
    } else {
        name
    });
    Some(CloudSeen::Synced { client, root })
}

fn client_roots() -> ClientRoots {
    let mut found = ClientRoots::default();
    if let Some(accounts) = Key::open(HKEY_CURRENT_USER, r"Software\Microsoft\OneDrive\Accounts") {
        for account in accounts.subkeys() {
            let folder = Key::open(
                HKEY_CURRENT_USER,
                &format!(r"Software\Microsoft\OneDrive\Accounts\{account}"),
            )
            .and_then(|key| key.string("UserFolder"));
            if let Some(folder) = folder.filter(|f| !f.is_empty()) {
                found
                    .roots
                    .push((PathBuf::from(folder), CloudClient("OneDrive".to_owned())));
            }
        }
    }
    let roaming = known_folder(&FOLDERID_RoamingAppData).ok();
    let local = known_folder(&FOLDERID_LocalAppData).ok();
    let dropbox = CloudClient("Dropbox".to_owned());
    for base in [&roaming, &local].into_iter().flatten() {
        match read_list(&base.join("Dropbox").join("info.json")) {
            Ok(Some(text)) => match dropbox_roots(&text) {
                Some(roots) => found
                    .roots
                    .extend(roots.into_iter().map(|r| (r, dropbox.clone()))),
                None => found.unreadable.push(dropbox.clone()),
            },
            Ok(None) => {}
            Err(_) => found.unreadable.push(dropbox.clone()),
        }
    }
    if let Some(roaming) = &roaming {
        for (folder, file, name) in [
            ("Nextcloud", "nextcloud.cfg", "Nextcloud"),
            ("ownCloud", "owncloud.cfg", "ownCloud"),
        ] {
            let client = CloudClient(name.to_owned());
            match read_list(&roaming.join(folder).join(file)) {
                Ok(Some(text)) => found
                    .roots
                    .extend(cfg_roots(&text).into_iter().map(|r| (r, client.clone()))),
                Ok(None) => {}
                Err(_) => found.unreadable.push(client),
            }
        }
    }
    found
}

fn read_list(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Extracts account root paths from Dropbox `info.json`.
pub fn dropbox_roots(text: &str) -> Option<Vec<PathBuf>> {
    let accounts = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let accounts = accounts.as_object()?;
    Some(
        accounts
            .values()
            .filter_map(|a| a.get("path")?.as_str())
            .map(PathBuf::from)
            .collect(),
    )
}

/// Extracts `localPath=` folders from Nextcloud/ownCloud `.cfg` text.
pub fn cfg_roots(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, value)| key.trim().ends_with("localPath") && !value.trim().is_empty())
        .map(|(_, value)| PathBuf::from(value.trim()))
        .collect()
}

fn marker(folder: &Path) -> Option<(PathBuf, CloudClient)> {
    folder.ancestors().find_map(|at| {
        let client = if at.join(".stfolder").exists() {
            "Syncthing"
        } else if at.join(".sync").is_dir() {
            "Resilio Sync"
        } else {
            return None;
        };
        Some((at.to_owned(), CloudClient(client.to_owned())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(name: &str) -> CloudClient {
        CloudClient(name.to_owned())
    }

    #[test]
    fn a_folder_inside_a_listed_root_is_synced_by_that_client() {
        let clients = ClientRoots {
            roots: vec![(PathBuf::from(r"C:\Users\me\OneDrive"), client("OneDrive"))],
            unreadable: Vec::new(),
        };
        let seen = judge(
            Path::new(r"c:\users\ME\OneDrive\Pictures\Screenshots"),
            &clients,
            None,
        );
        assert_eq!(
            seen,
            Some(CloudSeen::Synced {
                client: client("OneDrive"),
                root: PathBuf::from(r"C:\Users\me\OneDrive"),
            })
        );
        assert_eq!(
            judge(
                Path::new(r"C:\Users\me\OneDriveOld\Pictures"),
                &clients,
                None
            ),
            None,
            "a sibling with the root prefix"
        );
        assert_eq!(
            judge(Path::new(r"C:\Users\me\Pictures"), &clients, None),
            None
        );
    }

    #[test]
    fn a_marker_or_an_unreadable_list_decide_what_the_roots_do_not() {
        let mut clients = ClientRoots::default();
        let marker = (PathBuf::from(r"D:\Sync"), client("Syncthing"));
        assert!(matches!(
            judge(Path::new(r"D:\Sync\shots"), &clients, Some(marker)),
            Some(CloudSeen::Synced { .. })
        ));
        clients.unreadable.push(client("Nextcloud"));
        assert_eq!(
            judge(Path::new(r"D:\shots"), &clients, None),
            Some(CloudSeen::Unreadable {
                client: client("Nextcloud"),
            })
        );
    }

    #[test]
    fn the_clients_list_files_are_read_as_they_write_them() {
        let info = r#"{"personal": {"path": "C:\\Users\\me\\Dropbox", "host": 1}, "business": {"path": "C:\\Users\\me\\Dropbox (Work)"}}"#;
        let mut roots = dropbox_roots(info).unwrap();
        roots.sort();
        assert_eq!(
            roots,
            [
                PathBuf::from(r"C:\Users\me\Dropbox"),
                PathBuf::from(r"C:\Users\me\Dropbox (Work)"),
            ]
        );
        assert_eq!(dropbox_roots("{ broken"), None);
        let cfg = "[General]\nlaunchOnSystemStartup=true\n\n[Accounts]\n0\\Folders\\1\\localPath=C:/Users/me/Nextcloud/\n0\\Folders\\1\\paused=false\n";
        assert_eq!(cfg_roots(cfg), [PathBuf::from("C:/Users/me/Nextcloud/")]);
        assert!(under_root(
            Path::new(r"C:\Users\me\Nextcloud\Shots"),
            &cfg_roots(cfg)[0]
        ));
    }

    #[test]
    fn the_innermost_registered_root_holds_a_folder() {
        let roots = || {
            vec![
                PathBuf::from(r"C:\Users\me\Drive"),
                PathBuf::from(r"C:\Users\me\Drive\Team"),
                PathBuf::from(r"C:\Users\me\Other"),
            ]
        };
        assert_eq!(
            root_of(Path::new(r"c:\users\ME\Drive\Team\Shots"), roots()),
            Some(PathBuf::from(r"C:\Users\me\Drive\Team"))
        );
        assert_eq!(
            root_of(Path::new(r"C:\Users\me\Drive\Shots"), roots()),
            Some(PathBuf::from(r"C:\Users\me\Drive"))
        );
        assert_eq!(
            root_of(Path::new(r"C:\Users\me\Drivers"), roots()),
            None,
            "a name that only starts the same"
        );
        assert_eq!(root_of(Path::new(r"C:\Users\me\Pictures"), roots()), None);
    }

    fn self_handles() -> usize {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::GetProcessId;
        let me = std::process::id();
        // SAFETY: `GetProcessId` safely validates arbitrary handle numeric slots and returns 0 on miss.
        (1..0x4000usize)
            .filter(|v| unsafe { GetProcessId(HANDLE((v * 4) as *mut _)) } == me)
            .count()
    }

    #[test]
    fn detection_outside_every_sync_root_leaves_no_handle_to_this_process() {
        let folder = std::env::temp_dir();
        if root_of(&folder, registered_roots()).is_some() {
            return;
        }
        let before = self_handles();
        for _ in 0..10 {
            let _ = cloud_of(&folder);
        }
        assert_eq!(self_handles(), before);
    }
}
