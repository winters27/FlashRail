//! Where things are on the machine that built this binary, and on the one running it.

use std::path::{Path, PathBuf};

pub use flashrail_supervisor::{Identity, Install};

/// Flashrail's identifier: its data folder's name and the prefix of its mutex and window names.
///
/// The same one v0.4.8 used, so the native app and an installed v0.4.8 share
/// one data folder and exclude each other.
pub const IDENTIFIER: &str = flashrail_supervisor::IDENTIFIER;

/// The repository this binary was built from, as `.cargo/config.toml` sets it.
///
/// A development path and nothing else: an installed copy runs somewhere
/// else, where this folder almost certainly does not exist. Every path into
/// the repository starts here rather than at a crate's own folder, so moving a
/// crate moves nothing it reads. Cargo finds `.cargo/config.toml` from the
/// working directory, so a build started outside the repository stops at this
/// line rather than reading the wrong place.
pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("FLASHRAIL_WORKSPACE_ROOT"))
}

/// A file or folder shipped beside the program, and where a development build finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resource {
    /// Its place under the program's folder in an install. A trailing `/` is a folder.
    pub name: &'static str,
    /// Its place in the repository, for a development build.
    pub source: &'static str,
}

/// Everything shipped beside the program.
///
/// The same set the v0.4.8 installer ships, so an install lays out the same
/// folder; a test holds it to `bundle.resources` for as long as that file is
/// in the repository.
pub const RESOURCES: &[Resource] = &[
    Resource {
        name: "resources/sounds/",
        source: "resources/sounds/",
    },
    Resource {
        name: "host/host.js",
        source: "host/dist/host.js",
    },
    Resource {
        name: "host/package.json",
        source: "host/dist/package.json",
    },
    Resource {
        name: "esbuild/esbuild.exe",
        source: "host/node_modules/@esbuild/win32-x64/esbuild.exe",
    },
    Resource {
        name: "node/node.exe",
        source: "resources/node/node.exe",
    },
    Resource {
        name: "node/LICENSE",
        source: "resources/node/LICENSE",
    },
    Resource {
        name: "node/node_modules/",
        source: "resources/node/node_modules/",
    },
];

/// Where shipped files are read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceRoot {
    /// An installed program: beside itself.
    BesideExe(PathBuf),
    /// A development build inside its repository: the repository's sources.
    Workspace(PathBuf),
    /// A development build copied somewhere with no repository: beside itself,
    /// where nothing is likely to be. Raised as a trouble at start.
    Stray(PathBuf),
}

/// Decides where shipped files come from, by where the program is and nothing else.
///
/// Never by `debug_assertions`: a release build in `target` is a development
/// build, and a debug build copied to the install folder is an installed one.
pub fn resource_root(install: Install, exe_dir: &Path, workspace: &Path) -> ResourceRoot {
    if install.installed() {
        return ResourceRoot::BesideExe(exe_dir.to_path_buf());
    }
    if is_workspace(workspace) {
        ResourceRoot::Workspace(workspace.to_path_buf())
    } else {
        ResourceRoot::Stray(exe_dir.to_path_buf())
    }
}

/// Whether `dir` holds a Cargo workspace manifest.
pub fn is_workspace(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("Cargo.toml"))
        .is_ok_and(|text| text.lines().any(|line| line.trim() == "[workspace]"))
}

/// The folders the brain reads and writes.
#[derive(Clone, Debug)]
pub struct Paths {
    data_dir: PathBuf,
    install: Install,
    resources: ResourceRoot,
}

impl Paths {
    /// The running program's folders, from its identity.
    pub fn from_identity(identity: &Identity) -> Paths {
        let exe_dir = flashrail_supervisor::program()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        Paths::new(identity.data_dir.clone(), identity.install, &exe_dir, &workspace_root())
    }

    /// Folders given outright, for tests and for [`Paths::from_identity`].
    pub fn new(data_dir: PathBuf, install: Install, exe_dir: &Path, workspace: &Path) -> Paths {
        Paths {
            data_dir,
            install,
            resources: resource_root(install, exe_dir, workspace),
        }
    }

    /// The data folder: settings, history, caches, logs.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Persistent recent captures folder (`<data_dir>/recent`).
    pub fn recent_dir(&self) -> PathBuf {
        self.data_dir.join("recent")
    }

    pub fn install(&self) -> Install {
        self.install
    }

    /// Whether this program is the installed one, or the developer's install copy.
    pub fn installed(&self) -> bool {
        self.install.installed()
    }

    pub fn resource_root(&self) -> &ResourceRoot {
        &self.resources
    }

    /// Whether shipped files are being looked for beside a program that has none.
    pub fn resources_stray(&self) -> bool {
        matches!(self.resources, ResourceRoot::Stray(_))
    }

    /// Where the shipped file `name` (a [`Resource::name`], or a path inside a folder one) is.
    ///
    /// `None` for a name no resource covers, which is a mistake in the caller.
    pub fn resource(&self, name: &str) -> Option<PathBuf> {
        let entry = RESOURCES.iter().find(|r| {
            r.name == name || (r.name.ends_with('/') && name.starts_with(r.name))
        })?;
        Some(match &self.resources {
            ResourceRoot::BesideExe(dir) | ResourceRoot::Stray(dir) => dir.join(name),
            ResourceRoot::Workspace(root) => {
                let rest = &name[entry.name.len().min(name.len())..];
                if entry.name == name {
                    root.join(entry.source)
                } else {
                    root.join(entry.source).join(rest)
                }
            }
        })
    }
}
