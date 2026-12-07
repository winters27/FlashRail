//! Sources (Applications) Settings panel: all 8 application scan switches
//! plus custom folders list via native folder picker.

use gpui_kit::{div, prelude::*, px, AnyElement, Context, Div};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{editable_list, section, toggle, ROW_PAD_X};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Renders the Sources (Applications) panel with all 9 `RowAnchor`s painted cleanly.
pub fn render(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let src = &view.prefs.sources;

    let make_toggle = |anchor: RowAnchor,
                       id: &'static str,
                       title: &'static str,
                       hint: &'static str,
                       checked: bool,
                       mutate: fn(&mut flashrail_core::preferences::Sources, bool)|
     -> AnyElement {
        let entity = cx.entity().downgrade();
        view.row_anchor(
            anchor,
            title,
            Some(hint.into()),
            toggle(id, checked, false, &t, move |next, _, cx| {
                if let Some(v) = entity.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| mutate(&mut p.sources, next), cx);
                    });
                }
            })
            .into_any_element(),
            narrow,
            false,
        )
        .into_any_element()
    };

    let sources_section = section(
        "Application sources",
        Some("Choose which Windows locations Flashrail scans for launchable programs.".into()),
        vec![
            make_toggle(
                RowAnchor::SourcesShortcuts,
                "sources-shortcuts",
                "Start Menu, Desktop and taskbar",
                "Shortcuts pinned to your Start Menu, Desktop, and taskbar.",
                src.shortcuts,
                |s, v| s.shortcuts = v,
            ),
            make_toggle(
                RowAnchor::SourcesPackagedApps,
                "sources-packaged-apps",
                "Store and packaged applications",
                "Microsoft Store and MSIX apps registered in Windows.",
                src.packaged_apps,
                |s, v| s.packaged_apps = v,
            ),
            make_toggle(
                RowAnchor::SourcesAppPaths,
                "sources-app-paths",
                "Registered executables",
                "Programs registered under Windows App Paths in the registry.",
                src.app_paths,
                |s, v| s.app_paths = v,
            ),
            make_toggle(
                RowAnchor::SourcesInstalledPrograms,
                "sources-installed-programs",
                "Installed programs",
                "Desktop apps listed in Windows Installed Apps / Uninstall entries.",
                src.installed_programs,
                |s, v| s.installed_programs = v,
            ),
            make_toggle(
                RowAnchor::SourcesWingetLinks,
                "sources-winget-links",
                "WinGet command-line tools",
                "Portable CLI tools installed through WinGet (opens in a terminal).",
                src.winget_links,
                |s, v| s.winget_links = v,
            ),
            make_toggle(
                RowAnchor::SourcesPathExecutables,
                "sources-path-executables",
                "Executables on PATH",
                "Every executable on your system PATH (off by default to keep CLI tools from drowning apps).",
                src.path_executables,
                |s, v| s.path_executables = v,
            ),
            make_toggle(
                RowAnchor::SourcesWindowsSettings,
                "sources-windows-settings",
                "Windows settings pages",
                "Jump straight to Windows Settings panels and Control Panel applets.",
                src.windows_settings,
                |s, v| s.windows_settings = v,
            ),
            make_toggle(
                RowAnchor::SourcesGames,
                "sources-games",
                "Installed games",
                "Games discovered from local Steam and Epic libraries.",
                src.games,
                |s, v| s.games = v,
            ),
        ],
        &t,
    );

    let e_add = cx.entity().downgrade();
    let e_rm = cx.entity().downgrade();
    let folders_header = view.row_anchor(
        RowAnchor::SourcesFolders,
        "Folders of your own",
        Some("Extra folders walked for portable applications and shortcuts.".into()),
        div().into_any_element(),
        true,
        false,
    );
    let folders_list =
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(14.0))
            .child(editable_list(
                "sources-custom-folders",
                &src.folders,
                "No custom application folders added yet.",
                "Add folder...",
                &t,
                move |_, cx| {
                    if let Some(v) = e_add.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings sources pick folder", async move {
                                    if let Some(folder) = brain
                                        .pick_folder("Choose a folder of applications".to_string())
                                        .await
                                    {
                                        let _ =
                                            weak.update(cx, |view, cx| {
                                                view.update_prefs(
                                                    |p| {
                                                        if !p.sources.folders.iter().any(|f| {
                                                            f.eq_ignore_ascii_case(&folder)
                                                        }) {
                                                            p.sources.folders.push(folder);
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                    }
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                },
                move |idx, _, cx| {
                    if let Some(v) = e_rm.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(
                                |p| {
                                    if idx < p.sources.folders.len() {
                                        p.sources.folders.remove(idx);
                                    }
                                },
                                cx,
                            );
                        });
                    }
                },
            ));

    let folders_section = section(
        "Custom folders",
        Some("Portable apps and tools stored outside standard Windows locations.".into()),
        vec![div()
            .w_full()
            .flex()
            .flex_col()
            .child(folders_header)
            .child(folders_list)
            .into_any_element()],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(sources_section)
        .child(folders_section)
}
