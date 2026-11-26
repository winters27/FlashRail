//! The operating system's own settings pages as rows of the index, in a shape every platform
//! shares (SECTION-CS2 8, D264).
//!
//! A platform answers [`crate::platform::Platform::settings_list`] with a [`SettingsList`]: its
//! rows, the rows it retired (kept only for the person's state on them), and the policy that
//! hides some of them. This module makes the index's records from that list, carries the
//! person's aliases, hotkeys, pins and frecency over to a row that took an older id, and opens a
//! row by its [`OpenCommand`]. How the list is made, and every check of the machine behind it,
//! is the platform's; nothing here names one.

use std::collections::HashSet;

use crate::registry::CommandRecord;

/// The most the index's settings records may hold, in bytes: the figure measured on the
/// shipped list with every check holding, plus 10 %, rounded up to 4 KiB (SECTION-CS2 9, case
/// M1 in `tests/memory.rs`).
/// Measured 2026-11-26: 1,162 records of the 26300 list hold 898,266 bytes.
pub const SETTINGS_ROWS_CEILING: usize = 991_232;

/// How a row opens: an address the shell opens, or a program started with its parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenCommand {
    Url(Box<str>),
    Program {
        program: Box<str>,
        parameters: Box<str>,
    },
}

/// What an entrypoint of a program row starts with.
const RUN: &str = "run:";

impl OpenCommand {
    /// The record's entrypoint and command: an address as itself, a program as
    /// `run:<program>\t<parameters>` (a tab, which no parameter text the list ships holds).
    pub fn entrypoint(&self) -> String {
        match self {
            OpenCommand::Url(url) => url.to_string(),
            OpenCommand::Program {
                program,
                parameters,
            } => format!("{RUN}{program}\t{parameters}"),
        }
    }

    /// An entrypoint back as the command it names; `None` for text that is neither form.
    pub fn parse(entrypoint: &str) -> Option<OpenCommand> {
        if let Some(rest) = entrypoint.strip_prefix(RUN) {
            let (program, parameters) = rest.split_once('\t')?;
            if program.is_empty() || parameters.contains('\t') {
                return None;
            }
            return Some(OpenCommand::Program {
                program: program.into(),
                parameters: parameters.into(),
            });
        }
        crate::reach::scheme_of(entrypoint)?;
        Some(OpenCommand::Url(entrypoint.into()))
    }
}

/// One settings row, as the platform hands it over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsRow {
    pub id: Box<str>,
    /// The kind label the row wears ("Windows Settings", "Control Panel"); another system its own.
    pub source: Box<str>,
    pub title: Box<str>,
    /// Where it lives: its group, or the program it belongs to.
    pub area: Box<str>,
    /// `;`-separated words that find the row, matched below every name.
    pub tuning: Box<str>,
    pub open: OpenCommand,
    /// What a policy can hide it by.
    pub scopes: Vec<Box<str>>,
    /// Ids the row held before, in the list's order: the first with the person's state on it
    /// is the row's id for this build.
    pub formerly: Vec<Box<str>>,
    /// An absolute file to draw its icon from, `file,index` for one icon of several in it, or
    /// none.
    pub icon: Option<Box<str>>,
}

/// What a policy hides: every row carrying a scope of `hide`; with `only`, within scope `.0`
/// every row but those carrying one of `.1`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsPolicy {
    pub hide: Vec<Box<str>>,
    pub only: Option<(Box<str>, Vec<Box<str>>)>,
}

impl SettingsPolicy {
    /// Whether a row with `scopes` is shown under this policy.
    pub fn allows(&self, scopes: &[Box<str>]) -> bool {
        let has = |scope: &str| scopes.iter().any(|one| &**one == scope);
        if self.hide.iter().any(|scope| has(scope)) {
            return false;
        }
        match &self.only {
            Some((within, kept)) if has(within) => kept.iter().any(|scope| has(scope)),
            _ => true,
        }
    }
}

/// A platform's settings rows, the rows it retired, and its policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsList {
    pub rows: Vec<SettingsRow>,
    pub retired: Vec<SettingsRow>,
    pub policy: SettingsPolicy,
}

/// The ids the person's state names (SECTION-CS2 5.1): an alias's command, a binding on a
/// command, a hidden or pinned row, and every id their use reached (launched, or learned for a
/// query). Read fresh for each index build.
pub fn state_ids(
    aliases: &[crate::registry::Alias],
    bindings: &[crate::bindings::Binding],
    hidden: &[String],
    pinned: &[String],
    frecency: &crate::registry::Frecency,
) -> HashSet<String> {
    let mut ids: HashSet<String> = aliases.iter().map(|a| a.command.clone()).collect();
    ids.extend(bindings.iter().filter_map(|b| match &b.source {
        crate::bindings::Source::Command { id } => Some(id.clone()),
        _ => None,
    }));
    ids.extend(hidden.iter().cloned());
    ids.extend(pinned.iter().cloned());
    ids.extend(frecency.ids_in_use().map(str::to_string));
    ids
}

/// The index's records of `list` (SECTION-CS2 5.4), for a person whose aliases, bindings,
/// hidden and pinned rows and frecency name the ids in `state`:
///
/// 1. a row whose own id has state keeps it;
/// 2. else a row takes the first of its former ids that has state, for this build;
/// 3. a retired row is produced only when its id has state;
/// 4. the policy hides what it hides, retired rows included.
pub fn records(list: SettingsList, state: &HashSet<String>) -> Vec<CommandRecord> {
    let SettingsList {
        rows,
        retired,
        policy,
    } = list;
    let mut out = Vec::with_capacity(rows.len());
    let mut seen: HashSet<Box<str>> = HashSet::with_capacity(rows.len());
    let kept = retired.into_iter().filter(|row| state.contains(&*row.id));
    for row in rows.into_iter().chain(kept) {
        if !policy.allows(&row.scopes) {
            continue;
        }
        let id = if state.contains(&*row.id) {
            row.id.clone()
        } else {
            row.formerly
                .iter()
                .find(|older| state.contains(&***older))
                .cloned()
                .unwrap_or_else(|| row.id.clone())
        };
        let fresh = seen.insert(id.clone());
        debug_assert!(fresh, "two settings rows hold {id}");
        if !fresh {
            continue;
        }
        out.push(record(row, id));
    }
    out
}

fn record(row: SettingsRow, id: Box<str>) -> CommandRecord {
    let entrypoint = row.open.entrypoint();
    CommandRecord {
        id: id.into(),
        extension: "setting".to_string(),
        extension_title: row.source.into(),
        command: entrypoint.clone(),
        title: row.title.into(),
        subtitle: row.area.into(),
        description: String::new(),
        mode: "setting".to_string(),
        entrypoint,
        keywords: Vec::new(),
        icon: row.icon.map(Into::into),
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
        tuning: row.tuning,
    }
}

/// Opens the settings row whose entrypoint is `entrypoint`: an address through the platform's
/// opener once its scheme and shape are the platform's own (and, for a scheme the browser opener
/// allows, `reach::url` too); a program through the platform's `start`, on the blocking pool,
/// since starting it may wait while the person answers a prompt for administrator rights.
pub async fn open(core: &crate::core::Core, entrypoint: &str) -> Result<(), String> {
    match OpenCommand::parse(entrypoint) {
        Some(OpenCommand::Url(url)) => {
            let scheme = settings_scheme(core.platform.as_ref(), &url)?;
            let url = if crate::reach::is_openable(&scheme) {
                crate::reach::url(&url)?
            } else {
                url.to_string()
            };
            core.platform.open(&url, None).map_err(|e| e.to_string())
        }
        Some(OpenCommand::Program {
            program,
            parameters,
        }) => {
            let platform = core.platform.clone();
            tokio::task::spawn_blocking(move || platform.start(&program, &parameters))
                .await
                .map_err(|e| format!("could not start {entrypoint}: {e}"))?
                .map_err(|e| e.to_string())
        }
        None => Err(format!("{entrypoint} is not a settings page")),
    }
}

/// The scheme of `url`, when the platform opens addresses of that scheme and shape as settings
/// pages.
pub fn settings_scheme(
    platform: &dyn crate::platform::Platform,
    url: &str,
) -> Result<String, String> {
    let scheme = crate::reach::scheme_of(url).ok_or_else(|| format!("{url} is not an address"))?;
    if !platform.settings_schemes().contains(&scheme.as_str()) || !platform.settings_url_ok(url) {
        return Err(format!("{url} is not a settings page"));
    }
    Ok(scheme)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, scopes: &[&str]) -> SettingsRow {
        SettingsRow {
            id: id.into(),
            source: "Settings".into(),
            title: id.into(),
            area: "".into(),
            tuning: "".into(),
            open: OpenCommand::Url(format!("x-page:{id}").into()),
            scopes: scopes.iter().map(|s| (*s).into()).collect(),
            formerly: Vec::new(),
            icon: None,
        }
    }

    fn ids(records: &[CommandRecord]) -> Vec<&str> {
        records.iter().map(|r| r.id.as_str()).collect()
    }

    /// P1: a policy hiding the settings and control-panel scopes hides those rows, retired ones
    /// too, and keeps the security scope.
    #[test]
    fn no_control_panel_hides_settings_and_control_panel() {
        let list = SettingsList {
            rows: vec![
                row("a", &["settings"]),
                row("b", &["control-panel"]),
                row("c", &["security"]),
            ],
            retired: vec![row("d", &["settings"])],
            policy: SettingsPolicy {
                hide: vec!["settings".into(), "control-panel".into()],
                only: None,
            },
        };
        let state: HashSet<String> = ["d".to_string()].into();
        assert_eq!(ids(&records(list, &state)), ["c"]);
    }

    /// U2: a retired row is produced only for the person's state on its id, and opens its command.
    #[test]
    fn a_retired_row_shows_only_for_its_user_state() {
        let list = || SettingsList {
            retired: vec![row("old", &["settings"])],
            ..SettingsList::default()
        };
        assert!(records(list(), &HashSet::new()).is_empty());
        let pinned: HashSet<String> = ["old".to_string()].into();
        let shown = records(list(), &pinned);
        assert_eq!(ids(&shown), ["old"]);
        assert_eq!(shown[0].entrypoint, "x-page:old");
        assert_eq!(
            OpenCommand::parse(&shown[0].entrypoint),
            Some(OpenCommand::Url("x-page:old".into()))
        );
    }

    /// U3: state on both the row's own id and a former id: the own id; with state on a former id
    /// only, the first such in the list's order.
    #[test]
    fn a_rows_own_id_with_state_wins() {
        let mut one = row("new", &["settings"]);
        one.formerly = vec!["older".into(), "old".into()];
        let list = || SettingsList {
            rows: vec![one.clone()],
            ..SettingsList::default()
        };
        let both: HashSet<String> = ["new".to_string(), "old".to_string()].into();
        assert_eq!(ids(&records(list(), &both)), ["new"]);
        let former: HashSet<String> = ["old".to_string(), "older".to_string()].into();
        assert_eq!(ids(&records(list(), &former)), ["older"]);
    }

    /// A program row's entrypoint reads back whole; a tab in its parameters is refused.
    #[test]
    fn an_entrypoint_reads_back_as_its_command() {
        let program = OpenCommand::Program {
            program: r"C:\x\tool.exe".into(),
            parameters: "/name A /page B".into(),
        };
        assert_eq!(OpenCommand::parse(&program.entrypoint()), Some(program));
        assert_eq!(OpenCommand::parse("run:C:\\x.exe\ta\tb"), None);
    }
}
