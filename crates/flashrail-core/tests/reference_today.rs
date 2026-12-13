//! The reference model and the git rule inputs, each held equal to today's code on trees
//! written to disk (card F1.1).
//!
//! - `model_equals_today`: the model's answers against today's `Catalog::search_at` on 20
//!   fixture trees, 200 queries each, at limits 1, 20, 30 and 200, with ignore files,
//!   repositories, a worktree, a `.jj` repository, a global excludes file found through the
//!   fixture home's `.gitconfig`, hidden entries, noise, system folders, an exclusion and a
//!   sub-root.
//! - `rule_inputs_match_ignore`: `flashrail_match::rules::inputs` against what changes today's
//!   walk when it changes, on fixture homes with `.gitconfig`, `XDG_CONFIG_HOME`, a worktree
//!   `.git` file and `info\exclude`.
//!
//! Both set the git environment of this process (`USERPROFILE`, `XDG_CONFIG_HOME`,
//! `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`) to the fixture's, one at a time under a lock, so
//! nothing of this machine's own git configuration is read. Fixtures live in the system temp
//! folder, outside every repository, and go when the test ends.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use flashrail_core::catalog::{Catalog, Scope as CatalogScope};
use flashrail_core::threads::Stop;
use flashrail_match::reference::generator::Rng;
use flashrail_match::reference::model::{self, Kind, Model, Node, Scope, Source, Unit};
use flashrail_match::reference::names::Name;
use flashrail_match::reference::queries::{queries, LIMITS};
use flashrail_match::rules::{self, Env, Reader};

static ENVIRONMENT: Mutex<()> = Mutex::new(());

/// Sets this process's git environment for one fixture.
fn set_environment(home: &Path, xdg: Option<&Path>, global: Option<&Path>, system: &Path) {
    // SAFETY (edition 2021: these are safe calls): every test of this binary takes
    // `ENVIRONMENT` first, and nothing else in it reads these variables on another thread.
    std::env::set_var("USERPROFILE", home);
    match xdg {
        Some(path) => std::env::set_var("XDG_CONFIG_HOME", path),
        None => std::env::remove_var("XDG_CONFIG_HOME"),
    }
    match global {
        Some(path) => std::env::set_var("GIT_CONFIG_GLOBAL", path),
        None => std::env::remove_var("GIT_CONFIG_GLOBAL"),
    }
    std::env::set_var("GIT_CONFIG_SYSTEM", system);
}

/// The folder's whole name: the temp folder may be spelled with an 8.3 name, which git rules
/// read from the disk never are.
fn whole(folder: &Path) -> PathBuf {
    let named = std::fs::canonicalize(folder).expect("the folder's whole name");
    PathBuf::from(named.to_str().expect("a name in Unicode").trim_start_matches(r"\\?\"))
}

// ------------------------------------------------------------------ fixtures

fn file(name: &str, kib: u32) -> Node {
    Node::file(Name::new(name), kib, 0)
}

fn rule(name: &str, text: &str) -> Node {
    let mut node = Node::file(Name::new(name), 1, 0);
    node.content = text.as_bytes().to_vec();
    node
}

fn folder(name: &str, children: Vec<Node>) -> Node {
    let mut node = Node::folder(Name::new(name), 0, 0);
    node.children = children;
    node
}

const PATTERNS: &[&str] = &[
    "*.log",
    "out/",
    "*.tmp",
    "!keep.log",
    "secret*",
    "/anchored.txt",
    "docs/*.md",
    "**/deep",
    "Temp*",
    "*.bak",
    "notes",
];
const WORDS: &[&str] = &[
    "report",
    "Report Final",
    "notes",
    "keep",
    "secret",
    "anchored",
    "deep",
    "Temp",
    "build",
    "readme",
    "Octo",
    "Octo-wt",
    "octo x",
    "\u{212A}elvin",
    "stra\u{00DF}e",
    "ByteCode",
    "wi-fi",
    "e-mail",
    "2024-08-28",
    "data",
    "x",
];
const EXTENSIONS: &[&str] = &["", ".txt", ".md", ".log", ".tmp", ".rs", ".pdf", ".bak"];

fn random_name(rng: &mut Rng) -> String {
    let word = WORDS[rng.below(WORDS.len())];
    let ext = EXTENSIONS[rng.below(EXTENSIONS.len())];
    format!("{word}{}{ext}", rng.below(30))
}

fn patterns(rng: &mut Rng) -> String {
    let mut text = String::new();
    for _ in 0..1 + rng.below(3) {
        text.push_str(PATTERNS[rng.below(PATTERNS.len())]);
        text.push('\n');
    }
    text
}

/// A random folder of files and folders, `depth` deep.
fn random_folder(rng: &mut Rng, name: &str, depth: usize) -> Node {
    let mut children: Vec<Node> = Vec::new();
    let mut taken = BTreeSet::new();
    for _ in 0..2 + rng.below(5) {
        let text = random_name(rng);
        if !taken.insert(text.to_uppercase()) {
            continue;
        }
        let mut node = if depth > 0 && rng.chance(30) {
            random_folder(rng, &text, depth - 1)
        } else {
            file(&text, 1 + rng.below(40) as u32)
        };
        node.hidden = rng.chance(8);
        children.push(node);
    }
    if rng.chance(30) {
        children.push(rule(".gitignore", &patterns(rng)));
    }
    if rng.chance(20) {
        children.push(rule(".ignore", &patterns(rng)));
    }
    if rng.chance(15) {
        children.push(file(".dotfile", 1));
    }
    if rng.chance(15) {
        children.push(folder("node_modules", vec![file("dep.js", 1)]));
    }
    folder(name, children)
}

/// One fixture tree, from a seed: a home with `.gitconfig` and a global excludes file, a
/// repository with `info\exclude` and a worktree, a `.jj` repository, a submodule-like `.git`
/// file, folders outside any repository, system folder names at the root, a hidden folder, an
/// excluded folder, and a sub-root inside a noise folder.
fn fixture(seed: u64, at: &Path) -> Node {
    let mut rng = Rng::new(seed);
    let repo_git = folder(
        ".git",
        vec![
            folder("info", vec![rule("exclude", &patterns(&mut rng))]),
            folder(
                "worktrees",
                vec![folder("wt", vec![rule("commondir", "../..\n")])],
            ),
            file("HEAD", 1),
        ],
    );
    let mut repo = random_folder(&mut rng, "repo", 2);
    repo.children.push(repo_git);
    repo.children.push(rule(".gitignore", &patterns(&mut rng)));
    let mut worktree = random_folder(&mut rng, "wt", 1);
    worktree.children.push(rule(
        ".git",
        &format!(
            "gitdir: {}\n",
            at.join("repo")
                .join(".git")
                .join("worktrees")
                .join("wt")
                .display()
        ),
    ));
    let mut jj = random_folder(&mut rng, "jjrepo", 1);
    jj.children.push(folder(".jj", vec![file("repo", 1)]));
    let mut submodule = random_folder(&mut rng, "sub", 1);
    submodule
        .children
        .push(rule(".git", "gitdir: ../repo/.git/modules/sub\n"));
    let mut home = folder("home", vec![]);
    let excludes = if rng.chance(50) {
        "~/global-ignore"
    } else {
        "~/.config/git/ignore"
    };
    if rng.chance(80) {
        home.children.push(rule(
            ".gitconfig",
            &format!("[core]\n\texcludesFile = {excludes}\n"),
        ));
    }
    home.children
        .push(rule("global-ignore", &patterns(&mut rng)));
    home.children.push(folder(
        ".config",
        vec![folder("git", vec![rule("ignore", &patterns(&mut rng))])],
    ));
    let mut hidden = random_folder(&mut rng, "Private", 1);
    hidden.hidden = true;
    let mut root = folder(
        "",
        vec![
            repo,
            worktree,
            jj,
            submodule,
            home,
            random_folder(&mut rng, "plain", 2),
            random_folder(&mut rng, "Windows", 1),
            random_folder(&mut rng, "Program Files", 0),
            hidden,
            random_folder(&mut rng, "excluded", 1),
            folder(
                "AppData",
                vec![folder("Local", vec![random_folder(&mut rng, "work", 1)])],
            ),
        ],
    );
    for _ in 0..3 {
        let name = random_name(&mut rng);
        if root.child(&Name::new(&name)).is_none() {
            root.children.push(file(&name, 2));
        }
    }
    root
}

/// Writes a tree under `at`, then reads every entry's size and write time back into it, so
/// the model holds the facts the disk holds.
fn materialise(node: &mut Node, at: &Path) {
    for child in &mut node.children {
        let name = child.name.to_str().expect("fixture names are text");
        let path = at.join(&name);
        match child.kind {
            Kind::File => {
                let mut bytes = child.content.clone();
                if bytes.is_empty() {
                    bytes = vec![b'x'; (child.kib as usize * 1024).saturating_sub(100)];
                }
                std::fs::write(&path, &bytes).expect("a fixture file");
                child.content = bytes;
            }
            Kind::Folder => {
                std::fs::create_dir_all(&path).expect("a fixture folder");
                materialise(child, &path);
            }
        }
        if child.hidden {
            hide(&path);
        }
    }
    // Facts after every child is written, since writing a child moves its folder's time.
    for child in &mut node.children {
        let path = at.join(child.name.to_str().expect("text"));
        let metadata = std::fs::symlink_metadata(&path).expect("metadata");
        child.kib = if child.kind == Kind::File {
            u32::try_from(metadata.len().div_ceil(1024)).unwrap_or(u32::MAX)
        } else {
            0
        };
        child.time = metadata
            .modified()
            .ok()
            .and_then(|when| when.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs() as u32);
        if child.kind == Kind::File {
            child.content = if is_rule(child) {
                child.content.clone()
            } else {
                Vec::new()
            };
        }
    }
}

fn is_rule(node: &Node) -> bool {
    matches!(
        node.name.lossy().as_str(),
        ".gitignore"
            | ".ignore"
            | ".git"
            | "exclude"
            | "commondir"
            | ".gitconfig"
            | "global-ignore"
            | "ignore"
            | "config"
    )
}

#[cfg(windows)]
fn hide(path: &Path) {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES,
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: the buffer outlives both calls.
    unsafe {
        let now = GetFileAttributesW(PCWSTR(wide.as_ptr()));
        SetFileAttributesW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(now) | FILE_ATTRIBUTE_HIDDEN,
        )
        .expect("hidden");
    }
}

#[cfg(not(windows))]
fn hide(_: &Path) {}

/// A fixture's model and the scope both read.
fn fixture_model(seed: u64, at: &Path) -> (Model, Vec<String>, Vec<String>) {
    let mut root = fixture(seed, at);
    materialise(&mut root, at);
    let mount = at.to_str().expect("a text path").to_string();
    let roots = vec![
        mount.clone(),
        at.join("AppData")
            .join("Local")
            .join("work")
            .display()
            .to_string(),
    ];
    let excluded = vec![at.join("excluded").display().to_string()];
    let env = Env {
        home: Some(at.join("home")),
        xdg_config_home: None,
        git_config_global: None,
        git_config_system: Some(at.join("system-gitconfig").into_os_string()),
    };
    let scope = Scope::today(
        roots.clone(),
        excluded.clone(),
        env,
        std::env::current_dir().expect("a current folder"),
    );
    let model = Model::new(
        vec![Unit {
            id: 0,
            mount,
            source: Source::Journal,
            present: true,
            time_bias: 0,
            root,
        }],
        scope,
    );
    (model, roots, excluded)
}

fn today(roots: &[String], excluded: &[String]) -> Catalog {
    Catalog::build_within(
        &CatalogScope {
            roots: roots.iter().map(PathBuf::from).collect(),
            excluded: excluded.iter().map(PathBuf::from).collect(),
            ..Default::default()
        },
        &Stop::default(),
    )
}

/// The model's answers equal today's catalog's on 20 fixture trees, 200 queries each, at
/// every limit.
#[test]
fn model_equals_today() {
    let _held = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut compared = 0;
    let mut answered = 0;
    for seed in 0..20u64 {
        let dir = tempfile::tempdir().expect("a temp folder");
        let at = whole(dir.path());
        let (model, roots, excluded) = fixture_model(seed, &at);
        set_environment(&at.join("home"), None, None, &at.join("system-gitconfig"));
        let catalog = today(&roots, &excluded);
        let rows = model.entries();
        assert!(rows.len() > 20, "seed {seed}: only {} entries", rows.len());
        if catalog.len() != rows.len() {
            // Which of the model's rows today does not hold, found by asking for each by name.
            let missing: Vec<&str> = rows
                .iter()
                .filter(|row| {
                    let name = row.name();
                    !catalog
                        .search_at(name, 100_000, &[], flashrail_match::filters::now())
                        .iter()
                        .any(|hit| hit.path == row.path)
                })
                .map(|row| row.path.as_str())
                .collect();
            panic!("seed {seed}: today indexes {} entries, the model {}; the model's rows today does not answer: {missing:#?}", catalog.len(), rows.len());
        }
        assert_eq!(
            catalog.len(),
            rows.len(),
            "seed {seed}: today indexes {} entries, the model {}",
            catalog.len(),
            rows.len()
        );
        let now = flashrail_match::filters::now();
        let mut rng = Rng::new(seed ^ 0x5EED);
        let mut all = Vec::new();
        while all.len() < 200 {
            all.extend(queries(&mut rng, &rows, &[], None, now));
        }
        all.truncate(200);
        // The model's answer may not lean on the order its rows come in (they come sorted, and
        // a tie broken by that order would look like today's tie by path): it is asked over
        // the rows shuffled.
        let mut shuffled = rows.clone();
        for at in (1..shuffled.len()).rev() {
            let other = rng.below(at + 1);
            shuffled.swap(at, other);
        }
        for query in &all {
            for limit in LIMITS {
                let want: Vec<(String, bool)> =
                    model::answer(&shuffled, &query.text, limit, &query.only_in, now, true)
                        .into_iter()
                        .map(|row| (row.path, row.is_dir))
                        .collect();
                let got: Vec<(String, bool)> = catalog
                    .search_at(&query.text, limit, &query.only_in, now)
                    .into_iter()
                    .map(|hit| (hit.path, hit.is_dir))
                    .collect();
                assert_eq!(got, want, "seed {seed}: {query:?} at limit {limit}");
                compared += 1;
                answered += got.len();
            }
        }
    }
    assert_eq!(compared, 20 * 200 * 4);
    assert!(answered > 20_000, "only {answered} rows compared");
}

// ------------------------------------------------------------------ rule inputs

/// The rules' reader over the disk.
struct Disk;

impl Reader for Disk {
    fn kind(&self, path: &Path) -> Option<rules::Kind> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(if metadata.is_dir() {
            rules::Kind::Folder
        } else {
            rules::Kind::File
        })
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }
}

const SENTINEL: &str = "zqsent";

/// How many sentinels today's walk admits.
fn sentinels(roots: &[String], excluded: &[String]) -> BTreeSet<String> {
    today(roots, excluded)
        .search(SENTINEL, 10_000, &[])
        .into_iter()
        .filter(|hit| hit.name == SENTINEL)
        .map(|hit| hit.path)
        .collect()
}

fn every_folder(at: &Path, out: &mut Vec<PathBuf>) {
    out.push(at.to_path_buf());
    if let Ok(entries) = std::fs::read_dir(at) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                every_folder(&entry.path(), out);
            }
        }
    }
}

fn every_file(at: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(at) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                every_file(&path, out);
            } else {
                out.push(path);
            }
        }
    }
}

/// Changes a candidate the way that makes it change the walk if the walk reads it, runs the
/// walk, and puts it back.
fn changes_the_walk(
    candidate: &Path,
    alt: &Path,
    roots: &[String],
    excluded: &[String],
    before: &BTreeSet<String>,
) -> bool {
    let name = candidate
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let old = std::fs::read(candidate).ok();
    let new: Vec<u8> = match name.as_str() {
        ".gitconfig" | "config" | "system-gitconfig" | "global-gitconfig" => format!(
            "[core]\n\texcludesFile = {}\n",
            alt.join("alt-excludes").display()
        )
        .into_bytes(),
        "commondir" => format!("{}\n", alt.join("altcommon").display()).into_bytes(),
        ".git" => format!("gitdir: {}\n", alt.join("altgit").display()).into_bytes(),
        _ => {
            let mut bytes = old.clone().unwrap_or_default();
            bytes.extend(format!("\n{SENTINEL}\n").as_bytes());
            bytes
        }
    };
    if let Some(parent) = candidate.parent() {
        std::fs::create_dir_all(parent).expect("the candidate's folder");
    }
    std::fs::write(candidate, &new).expect("the perturbation");
    let after = sentinels(roots, excluded);
    match old {
        Some(bytes) => std::fs::write(candidate, bytes).expect("put back"),
        None => std::fs::remove_file(candidate).expect("put back"),
    }
    after != *before
}

/// The rule inputs `rules::inputs` names are exactly the files whose change changes today's
/// walk, on fixture homes in every arrangement of the global configs.
#[test]
fn rule_inputs_match_ignore() {
    let _held = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut judged = 0;
    let mut inputs_found = 0;
    for seed in 0..8u64 {
        let dir = tempfile::tempdir().expect("a temp folder");
        let at = whole(dir.path());
        let (model, roots, excluded) = fixture_model(seed + 100, &at);
        drop(model);
        // A sentinel in every folder, so every rule a folder's entries consult has one to hide.
        let mut folders = Vec::new();
        every_folder(&at, &mut folders);
        for folder in &folders {
            if !folder.components().any(|part| part.as_os_str() == ".git") {
                std::fs::write(folder.join(SENTINEL), b"s").expect("a sentinel");
            }
        }
        // The alternatives the pointer files are pointed at, each excluding the sentinel.
        let alt = at.join("alt");
        std::fs::create_dir_all(alt.join("altcommon").join("info")).expect("alt");
        std::fs::write(
            alt.join("altcommon").join("info").join("exclude"),
            format!("{SENTINEL}\n"),
        )
        .expect("alt");
        std::fs::create_dir_all(alt.join("altgit")).expect("alt");
        std::fs::write(
            alt.join("altgit").join("commondir"),
            format!("{}\n", alt.join("altcommon").display()),
        )
        .expect("alt");
        std::fs::write(alt.join("alt-excludes"), format!("{SENTINEL}\n")).expect("alt");
        let alt_ignored = alt.join(".ignore");
        std::fs::write(&alt_ignored, "*\n").expect("alt");
        // Every arrangement of the global configs: XDG set or not, GIT_CONFIG_GLOBAL set or not.
        let xdg = (seed % 2 == 1).then(|| at.join("xdg"));
        let global = (seed % 4 >= 2).then(|| at.join("home").join("global-gitconfig"));
        if let Some(xdg) = &xdg {
            std::fs::create_dir_all(xdg.join("git")).expect("xdg");
            std::fs::write(xdg.join("git").join("ignore"), "*.log\n").expect("xdg");
        }
        if let Some(global) = &global {
            std::fs::write(global, "[user]\n\tname = me\n").expect("global");
        }
        let system = at.join("system-gitconfig");
        set_environment(&at.join("home"), xdg.as_deref(), global.as_deref(), &system);
        let env = Env::of_process();

        // What the walk enters, and every folder above the roots.
        let scope = CatalogScope {
            roots: roots.iter().map(PathBuf::from).collect(),
            excluded: excluded.iter().map(PathBuf::from).collect(),
            ..Default::default()
        };
        let walked: Vec<PathBuf> = folders
            .iter()
            .filter(|folder| !folder.starts_with(&alt))
            .filter(|folder| flashrail_core::catalog::walk_enters(&scope, folder))
            .cloned()
            .collect();
        let mut chain = walked.clone();
        for root in &roots {
            chain.extend(Path::new(root).ancestors().skip(1).map(Path::to_path_buf));
        }
        chain.sort();
        chain.dedup();
        let named: BTreeSet<PathBuf> = rules::inputs(&chain, &walked, &env, &Disk)
            .into_iter()
            .filter(|path| path.starts_with(&at))
            .filter(|path| {
                !path.ends_with(".git") && !path.ends_with(".jj")
                    || Disk.kind(path) == Some(rules::Kind::File)
            })
            .collect();

        // The candidates: every rule-shaped file in the fixture, and every global config path.
        let mut files = Vec::new();
        every_file(&at, &mut files);
        let mut candidates: BTreeSet<PathBuf> = files
            .into_iter()
            .filter(|path| !path.starts_with(&alt))
            .filter(|path| {
                matches!(
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .as_deref(),
                    Some(
                        ".gitignore"
                            | ".ignore"
                            | ".git"
                            | "exclude"
                            | "commondir"
                            | ".gitconfig"
                            | "global-ignore"
                            | "ignore"
                            | "config"
                            | "global-gitconfig"
                    )
                )
            })
            .collect();
        candidates.extend(
            env.configs()
                .into_iter()
                .filter(|path| path.starts_with(&at)),
        );
        candidates.extend(env.default_excludes().filter(|path| path.starts_with(&at)));
        candidates.extend(
            rules::global(&env, &Disk)
                .excludes
                .filter(|path| path.starts_with(&at)),
        );

        let before = sentinels(&roots, &excluded);
        let mut truth = BTreeSet::new();
        for candidate in &candidates {
            if changes_the_walk(candidate, &alt, &roots, &excluded, &before) {
                truth.insert(candidate.clone());
            }
            judged += 1;
        }
        let missing: Vec<&PathBuf> = truth.difference(&named).collect();
        let extra: Vec<&PathBuf> = named
            .difference(&truth)
            .filter(|path| candidates.contains(*path))
            .collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "seed {seed}: rules::inputs leaves out {missing:#?} and names {extra:#?} that change nothing"
        );
        inputs_found += truth.len();
        drop(dir);
    }
    assert!(judged > 80, "only {judged} candidates judged");
    assert!(inputs_found > 40, "only {inputs_found} inputs found");
}
