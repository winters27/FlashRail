//! Native GPUI renderer for Raycast `<Form>` (2-column aligned field layout
//! supporting all 11 `Form.*` elements, controlled `value` + `onBlur` for
//! `@raycast/utils` `useForm`, full `Tab`/`Shift+Tab` keyboard traversal,
//! `storeValue` persistence, native `Form.FilePicker`, and `Ctrl+Enter` submit).

use std::collections::HashSet;
use std::path::Path;

use flashrail_core::exthost::view::{
    form_fields_of, seed_form_values, FormField, FormFieldKind, FormOption, NodeId,
};
use flashrail_core::launcher::keys::KeyInput;
use gpui_kit::base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{
    div, hsla, point, prelude::*, px, rgb, AnyElement, BoxShadow, ClickEvent, Context, Focusable,
    FontWeight, Hsla, MouseButton, MouseDownEvent, SharedString, Window,
};
use serde_json::{json, Value};

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::foot;
use crate::ui::glaze;
use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{
    popover_shadow, LauncherMode, LauncherView, RowColours, SEARCH_HEIGHT,
};
use crate::ui::settings::tokens::SettingsTokens;

struct FormControlCtx<'a> {
    interactive_idx: usize,
    is_focused: bool,
    focus_ring: Option<Vec<BoxShadow>>,
    tokens: &'a SettingsTokens,
    border_color: Hsla,
    colours: &'a RowColours,
}

const LABEL_WIDTH: f32 = 148.0;

fn local_date_string(include_time: bool) -> String {
    #[cfg(windows)]
    {
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        if include_time {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
            )
        } else {
            format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
        }
    }
    #[cfg(not(windows))]
    {
        if include_time {
            "2026-01-01T09:00".to_string()
        } else {
            "2026-01-01".to_string()
        }
    }
}

fn leaf_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

pub(crate) fn is_interactive_field(kind: &FormFieldKind) -> bool {
    !matches!(
        kind,
        FormFieldKind::Description { .. }
            | FormFieldKind::Separator
            | FormFieldKind::LinkAccessory { .. }
    )
}

fn label_top_offset(kind: &FormFieldKind) -> f32 {
    match kind {
        FormFieldKind::TagPicker { .. } => 9.0,
        FormFieldKind::FilePicker { .. } => 10.5,
        FormFieldKind::TextArea { .. } => 8.5,
        _ => 6.0,
    }
}

impl LauncherView {
    pub(crate) fn render_extension_form(
        &mut self,
        root_id: NodeId,
        viewport: f32,
        colours: &RowColours,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (fields, form_scroll, form_focus, focused_key, controlled_changed, dropdown_invalidated) = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return div().into_any_element();
            };
            let Some(root) = ext.tree.element(root_id) else {
                return div().into_any_element();
            };
            let fields = form_fields_of(&ext.tree, root);
            let active_keys: HashSet<String> = fields.iter().map(|f| f.key.clone()).collect();
            ext.form_inputs.retain(|k, _| active_keys.contains(k));
            ext.form_areas.retain(|k, _| active_keys.contains(k));
            ext.form_subs.retain(|k, _| active_keys.contains(k));
            ext.form_values.retain(|k, _| active_keys.contains(k));
            ext.form_synced_controlled
                .retain(|k, _| active_keys.contains(k));
            ext.form_tag_cursor.retain(|k, _| active_keys.contains(k));
            let dropdown_invalidated = if ext.form_open_dropdown.as_deref().is_some_and(|k| {
                !fields
                    .iter()
                    .any(|f| f.key == k && matches!(f.kind, FormFieldKind::Dropdown { .. }))
            }) {
                ext.form_open_dropdown = None;
                ext.form_dropdown_filter.clear();
                ext.form_dropdown_selected = 0;
                ext.hovered_form_dropdown = None;
                ext.form_dropdown_reveal_pending = false;
                true
            } else {
                false
            };
            let controlled_changed = seed_form_values(
                &fields,
                &ext.stored_fields,
                &mut ext.form_values,
                &mut ext.form_synced_controlled,
            );
            let interactive: Vec<&FormField> = fields
                .iter()
                .filter(|f| is_interactive_field(&f.kind))
                .collect();
            if !interactive.is_empty() && ext.form_focus_index >= interactive.len() {
                ext.form_focus_index = interactive.len() - 1;
            }
            let focused_key = interactive
                .get(ext.form_focus_index)
                .map(|f| f.key.clone());
            (
                fields,
                ext.form_scroll.clone(),
                ext.form_focus.clone(),
                focused_key,
                controlled_changed,
                dropdown_invalidated,
            )
        };

        if dropdown_invalidated {
            self.form_focus_current_widget(window, cx);
            cx.notify();
        }
        self.ensure_form_widgets(&fields, &controlled_changed, window, cx);

        let mut tokens = SettingsTokens::of(&self.look, false);
        if !colours.light && colours.spectral.is_some() {
            tokens.control_bg = rgb(0x1b1b20).into();
            tokens.control_border = hsla(0.0, 0.0, 1.0, 0.09);
        }
        let mut row_els: Vec<AnyElement> = Vec::with_capacity(fields.len());
        let mut interactive_idx = 0usize;
        for field in &fields {
            match &field.kind {
                FormFieldKind::LinkAccessory { .. } => continue,
                FormFieldKind::Separator => {
                    row_els.push(
                        div()
                            .w_full()
                            .flex_none()
                            .h(px(1.0))
                            .my(px(4.0))
                            .bg(colours.hairline)
                            .into_any_element(),
                    );
                }
                FormFieldKind::Description { text } => {
                    row_els.push(
                        div()
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_start()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(LABEL_WIDTH))
                                    .text_right()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.meta)
                                    .child(field.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .line_height(px(19.0))
                                    .text_color(colours.meta)
                                    .child(text.clone()),
                            )
                            .into_any_element(),
                    );
                }
                _ => {
                    let is_focused = focused_key.as_deref() == Some(field.key.as_str());
                    let idx_for_field = interactive_idx;
                    interactive_idx += 1;
                    row_els.push(self.render_form_field_row(
                        field,
                        idx_for_field,
                        is_focused,
                        &tokens,
                        colours,
                        cx,
                    ));
                }
            }
        }

        div()
            .id("ext-form-scroll")
            .track_focus(&form_focus)
            .w_full()
            .h(px(viewport))
            .overflow_y_scroll()
            .track_scroll(&form_scroll)
            .child(
                div()
                    .w_full()
                    .px(px(22.0))
                    .py(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    .children(row_els),
            )
            .into_any_element()
    }

    pub(crate) fn form_focus_current_widget(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = match &self.mode {
            LauncherMode::Extension(ext) => {
                let Some(root) = ext.tree.top() else {
                    return;
                };
                let interactive: Vec<FormField> = form_fields_of(&ext.tree, root)
                    .into_iter()
                    .filter(|f| is_interactive_field(&f.kind))
                    .collect();
                let Some(field) = interactive
                    .get(ext.form_focus_index)
                    .or_else(|| interactive.first())
                else {
                    return;
                };
                let key = field.key.clone();
                (
                    ext.form_inputs.get(&key).cloned(),
                    ext.form_areas.get(&key).cloned(),
                    ext.form_focus.clone(),
                )
            }
            _ => return,
        };
        if let Some(input) = target.0 {
            input.update(cx, |i, cx| i.focus(window, cx));
        } else if let Some(area) = target.1 {
            area.update(cx, |a, cx| a.focus(window, cx));
        } else if !target.2.is_focused(window) {
            window.focus(&target.2, cx);
        }
    }

    pub(crate) fn form_step_focus(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (count, prev_non_input) = match &self.mode {
            LauncherMode::Extension(ext) => {
                let interactive: Vec<FormField> = ext
                    .tree
                    .top()
                    .map(|root| {
                        form_fields_of(&ext.tree, root)
                            .into_iter()
                            .filter(|f| is_interactive_field(&f.kind))
                            .collect()
                    })
                    .unwrap_or_default();
                let prev = interactive
                    .get(ext.form_focus_index)
                    .filter(|f| {
                        let focused_input = ext
                            .form_inputs
                            .get(&f.key)
                            .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
                            || ext
                                .form_areas
                                .get(&f.key)
                                .is_some_and(|a| a.read(cx).focus_handle(cx).is_focused(window));
                        !focused_input
                    })
                    .map(|f| {
                        let val = ext.form_values.get(&f.key).cloned().unwrap_or(Value::Null);
                        (f.key.clone(), val)
                    });
                (interactive.len(), prev)
            }
            _ => return,
        };
        if count == 0 {
            return;
        }
        if let Some((prev_key, prev_val)) = prev_non_input {
            self.form_fire_blur(&prev_key, prev_val, cx);
        }
        let next = match &mut self.mode {
            LauncherMode::Extension(ext) => {
                ext.form_open_dropdown = None;
                ext.form_dropdown_filter.clear();
                ext.form_dropdown_selected = 0;
                ext.hovered_form_dropdown = None;
                let cur = ext.form_focus_index as isize;
                let wrapped = (cur + delta).rem_euclid(count as isize) as usize;
                ext.form_focus_index = wrapped;
                let est_y = (wrapped as f32) * 52.0;
                let max_y = f32::from(ext.form_scroll.max_offset().y).max(0.0);
                let cur_y = -f32::from(ext.form_scroll.offset().y);
                let vp = ext.viewport.max(160.0);
                if est_y < cur_y || est_y + 52.0 > cur_y + vp {
                    let target_y = (est_y - 24.0).clamp(0.0, max_y);
                    ext.form_scroll.set_offset(point(px(0.0), px(-target_y)));
                }
                wrapped
            }
            _ => return,
        };
        let _ = next;
        self.form_focus_current_widget(window, cx);
        cx.notify();
    }

    pub(crate) fn form_activate_focused_control(
        &mut self,
        key_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let field = match &self.mode {
            LauncherMode::Extension(ext) => {
                let text_input_focused = ext
                    .form_inputs
                    .values()
                    .any(|i| i.read(cx).focus_handle(cx).is_focused(window))
                    || ext
                        .form_areas
                        .values()
                        .any(|a| a.read(cx).focus_handle(cx).is_focused(window));
                if text_input_focused {
                    return false;
                }
                let Some(root) = ext.tree.top() else {
                    return false;
                };
                let interactive: Vec<FormField> = form_fields_of(&ext.tree, root)
                    .into_iter()
                    .filter(|f| is_interactive_field(&f.kind))
                    .collect();
                interactive.get(ext.form_focus_index).cloned()
            }
            _ => return false,
        };
        let Some(field) = field else {
            return false;
        };
        match field.kind {
            FormFieldKind::Checkbox { .. } if matches!(key_name, "Space" | " " | "Enter") => {
                let next = !matches!(
                    &self.mode,
                    LauncherMode::Extension(ext)
                        if ext.form_values.get(&field.key).and_then(Value::as_bool).unwrap_or(false)
                );
                self.form_set_field_value(&field.key, Value::Bool(next), cx);
                true
            }
            FormFieldKind::Dropdown { ref options } => {
                let is_open = matches!(
                    &self.mode,
                    LauncherMode::Extension(ext)
                        if ext.form_open_dropdown.as_deref() == Some(field.key.as_str())
                );
                if matches!(key_name, "Space" | " " | "Enter") {
                    if is_open {
                        self.form_close_dropdown_popover(window, cx);
                    } else {
                        self.form_open_dropdown_popover(field.key.clone(), window, cx);
                    }
                    return true;
                }
                if matches!(key_name, "Down" | "ArrowDown" | "Up" | "ArrowUp") && !options.is_empty()
                {
                    let cur = match &self.mode {
                        LauncherMode::Extension(ext) => ext
                            .form_values
                            .get(&field.key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        _ => String::new(),
                    };
                    let idx = options
                        .iter()
                        .position(|o| o.value == cur)
                        .unwrap_or(0);
                    let next_idx = if matches!(key_name, "Down" | "ArrowDown") {
                        (idx + 1) % options.len()
                    } else if idx == 0 {
                        options.len() - 1
                    } else {
                        idx - 1
                    };
                    self.form_set_field_value(
                        &field.key,
                        Value::String(options[next_idx].value.clone()),
                        cx,
                    );
                    return true;
                }
                false
            }
            FormFieldKind::FilePicker {
                can_choose_files,
                can_choose_directories,
                allow_multiple,
            } if matches!(key_name, "Space" | " " | "Enter") => {
                self.form_pick_files(
                    field.key,
                    can_choose_directories && !can_choose_files,
                    allow_multiple,
                    cx,
                );
                true
            }
            FormFieldKind::TagPicker { ref options } if !options.is_empty() => {
                if matches!(key_name, "Left" | "ArrowLeft" | "Right" | "ArrowRight") {
                    if let LauncherMode::Extension(ext) = &mut self.mode {
                        let cur = ext
                            .form_tag_cursor
                            .get(&field.key)
                            .copied()
                            .unwrap_or(0)
                            .min(options.len() - 1);
                        let next_idx = if matches!(key_name, "Right" | "ArrowRight") {
                            (cur + 1) % options.len()
                        } else if cur == 0 {
                            options.len() - 1
                        } else {
                            cur - 1
                        };
                        ext.form_tag_cursor.insert(field.key.clone(), next_idx);
                    }
                    cx.notify();
                    return true;
                }
                if !matches!(key_name, "Space" | " " | "Enter") {
                    return false;
                }
                let cursor = match &self.mode {
                    LauncherMode::Extension(ext) => ext
                        .form_tag_cursor
                        .get(&field.key)
                        .copied()
                        .unwrap_or(0)
                        .min(options.len() - 1),
                    _ => 0,
                };
                let target_val = options[cursor].value.clone();
                let mut next: Vec<String> = match &self.mode {
                    LauncherMode::Extension(ext) => ext
                        .form_values
                        .get(&field.key)
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                if let Some(pos) = next.iter().position(|s| s == &target_val) {
                    next.remove(pos);
                } else {
                    next.push(target_val);
                }
                self.form_set_field_value(
                    &field.key,
                    Value::Array(next.into_iter().map(Value::String).collect()),
                    cx,
                );
                true
            }
            _ => false,
        }
    }

    fn sync_form_focus_for_key(&mut self, key: &str) {
        let LauncherMode::Extension(ext) = &mut self.mode else {
            return;
        };
        let Some(root) = ext.tree.top() else {
            return;
        };
        let interactive_pos = form_fields_of(&ext.tree, root)
            .into_iter()
            .filter(|f| is_interactive_field(&f.kind))
            .position(|f| f.key == key);
        if let Some(idx) = interactive_pos {
            ext.form_focus_index = idx;
            ext.form_open_dropdown = None;
            ext.form_dropdown_filter.clear();
            ext.form_dropdown_selected = 0;
            ext.hovered_form_dropdown = None;
        }
    }

    fn ensure_form_widgets(
        &mut self,
        fields: &[FormField],
        controlled_changed: &HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut first_input_key: Option<(String, bool, usize)> = None;
        let mut interactive_idx = 0usize;
        for field in fields {
            let cur_interactive_idx = if is_interactive_field(&field.kind) {
                let idx = interactive_idx;
                interactive_idx += 1;
                Some(idx)
            } else {
                None
            };
            match &field.kind {
                FormFieldKind::TextField { .. }
                | FormFieldKind::PasswordField { .. }
                | FormFieldKind::DatePicker { .. } => {
                    let is_password = matches!(field.kind, FormFieldKind::PasswordField { .. });
                    let ph = match &field.kind {
                        FormFieldKind::TextField { placeholder }
                        | FormFieldKind::PasswordField { placeholder } => placeholder.clone(),
                        FormFieldKind::DatePicker { include_time } => {
                            if *include_time {
                                "YYYY-MM-DDTHH:MM".to_string()
                            } else {
                                "YYYY-MM-DD".to_string()
                            }
                        }
                        _ => String::new(),
                    };
                    if first_input_key.is_none() {
                        if let Some(idx) = cur_interactive_idx {
                            first_input_key = Some((field.key.clone(), false, idx));
                        }
                    }
                    let existing = match &self.mode {
                        LauncherMode::Extension(ext) => ext.form_inputs.get(&field.key).cloned(),
                        _ => None,
                    };
                    if let Some(ent) = existing {
                        if controlled_changed.contains(&field.key) {
                            if let Some(controlled) = field.value.as_ref().and_then(Value::as_str) {
                                let cur = ent.read(cx).value().to_string();
                                if cur != controlled {
                                    if let LauncherMode::Extension(ext) = &mut self.mode {
                                        ext.form_suppress_change = true;
                                    }
                                    ent.update(cx, |i, cx| {
                                        i.set_value(controlled.to_string(), window, cx);
                                    });
                                    if let LauncherMode::Extension(ext) = &mut self.mode {
                                        ext.form_suppress_change = false;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    let initial = match &self.mode {
                        LauncherMode::Extension(ext) => ext
                            .form_values
                            .get(&field.key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        _ => String::new(),
                    };
                    let shown = matches!(
                        &self.mode,
                        LauncherMode::Extension(ext) if ext.form_password_shown.contains(&field.key)
                    );
                    let input = cx.new(|cx| {
                        let mut st = InputState::new(window, cx).placeholder(ph);
                        if !initial.is_empty() {
                            st.set_value(initial, window, cx);
                        }
                        if is_password && !shown {
                            st.set_masked(true, window, cx);
                        }
                        st
                    });
                    let key_clone = field.key.clone();
                    let sub = cx.subscribe_in(
                        &input,
                        window,
                        move |view: &mut LauncherView, entity, event: &InputEvent, window, cx| {
                            guard("extension form input event", || match event {
                                InputEvent::Focus => {
                                    if entity.read(cx).focus_handle(cx).is_focused(window) {
                                        view.sync_form_focus_for_key(&key_clone);
                                        cx.notify();
                                    }
                                }
                                InputEvent::Change => {
                                    if matches!(
                                        &view.mode,
                                        LauncherMode::Extension(ext) if ext.form_suppress_change
                                    ) {
                                        return;
                                    }
                                    let val = entity.read(cx).value().to_string();
                                    view.form_set_field_value(&key_clone, Value::String(val), cx);
                                }
                                InputEvent::Blur => {
                                    let val = entity.read(cx).value().to_string();
                                    view.form_fire_blur(&key_clone, Value::String(val), cx);
                                }
                                _ => {}
                            })
                        },
                    );
                    if let LauncherMode::Extension(ext) = &mut self.mode {
                        ext.form_inputs.insert(field.key.clone(), input);
                        ext.form_subs.insert(field.key.clone(), sub);
                    }
                }
                FormFieldKind::TextArea { placeholder } => {
                    if first_input_key.is_none() {
                        if let Some(idx) = cur_interactive_idx {
                            first_input_key = Some((field.key.clone(), true, idx));
                        }
                    }
                    let existing = match &self.mode {
                        LauncherMode::Extension(ext) => ext.form_areas.get(&field.key).cloned(),
                        _ => None,
                    };
                    if let Some(ent) = existing {
                        if controlled_changed.contains(&field.key) {
                            if let Some(controlled) = field.value.as_ref().and_then(Value::as_str) {
                                let cur = ent.read(cx).value().to_string();
                                if cur != controlled {
                                    if let LauncherMode::Extension(ext) = &mut self.mode {
                                        ext.form_suppress_change = true;
                                    }
                                    ent.update(cx, |a, cx| {
                                        a.set_value(controlled.to_string(), window, cx);
                                    });
                                    if let LauncherMode::Extension(ext) = &mut self.mode {
                                        ext.form_suppress_change = false;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    let initial = match &self.mode {
                        LauncherMode::Extension(ext) => ext
                            .form_values
                            .get(&field.key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        _ => String::new(),
                    };
                    let ph = placeholder.clone();
                    let area = cx.new(|cx| {
                        let mut st = TextareaState::new(window, cx)
                            .soft_wrap(true)
                            .placeholder(ph);
                        if !initial.is_empty() {
                            st.set_value(initial, window, cx);
                        }
                        st
                    });
                    let key_clone = field.key.clone();
                    let sub = cx.subscribe_in(
                        &area,
                        window,
                        move |view: &mut LauncherView, entity, event: &InputEvent, window, cx| {
                            guard("extension form textarea event", || match event {
                                InputEvent::Focus => {
                                    if entity.read(cx).focus_handle(cx).is_focused(window) {
                                        view.sync_form_focus_for_key(&key_clone);
                                        cx.notify();
                                    }
                                }
                                InputEvent::Change => {
                                    if matches!(
                                        &view.mode,
                                        LauncherMode::Extension(ext) if ext.form_suppress_change
                                    ) {
                                        return;
                                    }
                                    let val = entity.read(cx).value().to_string();
                                    view.form_set_field_value(&key_clone, Value::String(val), cx);
                                }
                                InputEvent::Blur => {
                                    let val = entity.read(cx).value().to_string();
                                    view.form_fire_blur(&key_clone, Value::String(val), cx);
                                }
                                _ => {}
                            })
                        },
                    );
                    if let LauncherMode::Extension(ext) = &mut self.mode {
                        ext.form_areas.insert(field.key.clone(), area);
                        ext.form_subs.insert(field.key.clone(), sub);
                    }
                }
                _ => {}
            }
        }

        let should_focus = matches!(
            &self.mode,
            LauncherMode::Extension(ext)
                if !ext.form_autofocused
                    && !ext.actions_open
                    && !ext.dropdown_open
                    && ext.form_open_dropdown.is_none()
        ) && self.permission_ask.is_none();
        if should_focus {
            if let Some((key, is_area, idx)) = first_input_key {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.form_autofocused = true;
                    ext.form_focus_index = idx;
                    if is_area {
                        if let Some(area) = ext.form_areas.get(&key).cloned() {
                            area.update(cx, |a, cx| a.focus(window, cx));
                        }
                    } else if let Some(input) = ext.form_inputs.get(&key).cloned() {
                        input.update(cx, |i, cx| i.focus(window, cx));
                    }
                }
            }
        }
    }

    fn render_form_field_row(
        &mut self,
        field: &FormField,
        interactive_idx: usize,
        is_focused: bool,
        tokens: &SettingsTokens,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let error_ink: Hsla = if colours.light {
            rgb(0x991B1B).into()
        } else {
            colours.danger_text
        };
        let has_error = field.error.is_some();
        let border_color = if has_error {
            error_ink
        } else {
            tokens.control_border
        };
        let non_text_ring = is_focused.then(|| {
            vec![BoxShadow::new(px(0.0), px(0.0), tokens.focus_ring).spread_radius(px(1.0))]
        });

        let control_el = match &field.kind {
            FormFieldKind::TextField { .. } => {
                let input = match &self.mode {
                    LauncherMode::Extension(ext) => ext.form_inputs.get(&field.key).cloned(),
                    _ => None,
                };
                div()
                    .w_full()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .text_color(colours.text)
                    .when_some(input, |d, ent| d.child(Input::new(&ent)))
                    .into_any_element()
            }
            FormFieldKind::PasswordField { .. } => {
                let (input, revealed) = match &self.mode {
                    LauncherMode::Extension(ext) => (
                        ext.form_inputs.get(&field.key).cloned(),
                        ext.form_password_shown.contains(&field.key),
                    ),
                    _ => (None, false),
                };
                let key_toggle = field.key.clone();
                div()
                    .w_full()
                    .h(px(32.0))
                    .pl(px(10.0))
                    .pr(px(5.0))
                    .rounded(px(7.0))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(colours.text)
                            .when_some(input, |d, ent| d.child(Input::new(&ent))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("ext-pw-toggle-{}", field.key)))
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(if colours.light {
                                hsla(0.0, 0.0, 0.0, 0.05)
                            } else {
                                hsla(0.0, 0.0, 1.0, 0.07)
                            })
                            .border_1()
                            .border_color(colours.hairline)
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("toggle extension password mask", || {
                                    let k = key_toggle.clone();
                                    if let LauncherMode::Extension(ext) = &mut view.mode {
                                        let now_shown = if ext.form_password_shown.contains(&k) {
                                            ext.form_password_shown.remove(&k);
                                            false
                                        } else {
                                            ext.form_password_shown.insert(k.clone());
                                            true
                                        };
                                        if let Some(ent) = ext.form_inputs.get(&k).cloned() {
                                            ent.update(cx, |i, cx| {
                                                i.set_masked(!now_shown, window, cx);
                                            });
                                        }
                                        cx.notify();
                                    }
                                })
                            }))
                            .child(if revealed { "Hide" } else { "Show" }),
                    )
                    .into_any_element()
            }
            FormFieldKind::TextArea { .. } => {
                let area = match &self.mode {
                    LauncherMode::Extension(ext) => ext.form_areas.get(&field.key).cloned(),
                    _ => None,
                };
                div()
                    .w_full()
                    .min_h(px(86.0))
                    .max_h(px(176.0))
                    .p(px(8.0))
                    .rounded(px(7.0))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(border_color)
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(colours.text)
                    .when_some(area, |d, ent| d.child(Textarea::new(&ent)))
                    .into_any_element()
            }
            FormFieldKind::Checkbox { label } => {
                let checked = match &self.mode {
                    LauncherMode::Extension(ext) => ext
                        .form_values
                        .get(&field.key)
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    _ => false,
                };
                let key_cb = field.key.clone();
                div()
                    .id(SharedString::from(format!("ext-cb-{}", field.key)))
                    .min_h(px(32.0))
                    .px(px(2.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("toggle extension form checkbox", || {
                            let k = key_cb.clone();
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                ext.form_focus_index = interactive_idx;
                            }
                            let next = !matches!(
                                &view.mode,
                                LauncherMode::Extension(ext)
                                    if ext.form_values.get(&k).and_then(Value::as_bool).unwrap_or(false)
                            );
                            view.form_set_field_value(&k, Value::Bool(next), cx);
                        })
                    }))
                    .child(
                        div()
                            .size(px(16.0))
                            .flex_none()
                            .rounded(px(4.5))
                            .bg(if checked {
                                tokens.accent
                            } else {
                                tokens.control_bg
                            })
                            .border_1()
                            .border_color(if checked {
                                tokens.accent
                            } else {
                                border_color
                            })
                            .when_some(non_text_ring, |d, s| d.shadow(s))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(tokens.accent_text)
                            .when(checked, |d| d.child("✓")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(colours.text)
                            .child(label.clone()),
                    )
                    .into_any_element()
            }
            FormFieldKind::Dropdown { options } => {
                let control_ctx = FormControlCtx {
                    interactive_idx,
                    is_focused,
                    focus_ring: non_text_ring,
                    tokens,
                    border_color,
                    colours,
                };
                self.render_form_dropdown(field, options, control_ctx, cx)
            }
            FormFieldKind::TagPicker { options } => {
                let control_ctx = FormControlCtx {
                    interactive_idx,
                    is_focused,
                    focus_ring: non_text_ring,
                    tokens,
                    border_color,
                    colours,
                };
                self.render_form_tag_picker(field, options, control_ctx, cx)
            }
            FormFieldKind::FilePicker {
                can_choose_files,
                can_choose_directories,
                allow_multiple,
            } => {
                let control_ctx = FormControlCtx {
                    interactive_idx,
                    is_focused,
                    focus_ring: non_text_ring,
                    tokens,
                    border_color,
                    colours,
                };
                self.render_form_file_picker(
                    field,
                    (*can_choose_files, *can_choose_directories, *allow_multiple),
                    control_ctx,
                    cx,
                )
            }
            FormFieldKind::DatePicker { include_time } => {
                let input = match &self.mode {
                    LauncherMode::Extension(ext) => ext.form_inputs.get(&field.key).cloned(),
                    _ => None,
                };
                let key_today = field.key.clone();
                let inc_time = *include_time;
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(tokens.control_bg)
                            .border_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .text_size(px(12.5))
                            .text_color(colours.text)
                            .when_some(input, |d, ent| d.child(Input::new(&ent))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("ext-date-today-{}", field.key)))
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(tokens.control_bg)
                            .border_1()
                            .border_color(tokens.control_border)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("fill today date", || {
                                    let k = key_today.clone();
                                    let now = local_date_string(inc_time);
                                    if let LauncherMode::Extension(ext) = &mut view.mode {
                                        if let Some(ent) = ext.form_inputs.get(&k).cloned() {
                                            ext.form_suppress_change = true;
                                            ent.update(cx, |i, cx| {
                                                i.set_value(now.clone(), window, cx);
                                            });
                                            ext.form_suppress_change = false;
                                        }
                                    }
                                    view.form_set_field_value(&k, Value::String(now), cx);
                                })
                            }))
                            .child("Today"),
                    )
                    .into_any_element()
            }
            FormFieldKind::Description { .. }
            | FormFieldKind::Separator
            | FormFieldKind::LinkAccessory { .. } => div().into_any_element(),
        };

        div()
            .w_full()
            .flex_none()
            .flex()
            .items_start()
            .gap(px(14.0))
            .child(
                div()
                    .flex_none()
                    .w(px(LABEL_WIDTH))
                    .pt(px(label_top_offset(&field.kind)))
                    .text_right()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colours.meta)
                    .child(field.title.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(control_el)
                    .when_some(field.error.clone(), |d, err| {
                        d.child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(error_ink)
                                .child(err),
                        )
                    })
                    .when_some(field.info.clone(), |d, info| {
                        d.child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .text_color(colours.meta)
                                .child(info),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_form_dropdown(
        &mut self,
        field: &FormField,
        options: &[FormOption],
        control_ctx: FormControlCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let FormControlCtx {
            interactive_idx,
            focus_ring,
            tokens,
            border_color,
            colours,
            ..
        } = control_ctx;
        let (current_val, is_open) = match &self.mode {
            LauncherMode::Extension(ext) => (
                ext.form_values
                    .get(&field.key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                ext.form_open_dropdown.as_deref() == Some(field.key.as_str()),
            ),
            _ => (String::new(), false),
        };
        let current_label = options
            .iter()
            .find(|o| o.value == current_val)
            .map(|o| o.title.clone())
            .unwrap_or_else(|| {
                if current_val.is_empty() {
                    "Select an option...".to_string()
                } else {
                    current_val.clone()
                }
            });
        let key_toggle = field.key.clone();
        let caret = render_phosphor_mark(
            if is_open { "caret-up" } else { "caret-down" },
            12.0,
            colours.meta,
            colours.light,
            &mut self.icons,
        );

        div()
            .id(SharedString::from(format!("ext-fdd-trigger-{}", field.key)))
            .w_full()
            .h(px(32.0))
            .px(px(10.0))
            .rounded(px(7.0))
            .bg(tokens.control_bg)
            .border_1()
            .border_color(if is_open {
                colours.accent
            } else {
                border_color
            })
            .when_some(focus_ring, |d, s| d.shadow(s))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                guard("toggle extension form dropdown", || {
                    view.form_toggle_dropdown_popover(key_toggle.clone(), interactive_idx, window, cx);
                })
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(colours.text)
                    .truncate()
                    .child(current_label),
            )
            .child(
                caret.unwrap_or_else(|| {
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(colours.meta)
                        .child(if is_open { "▴" } else { "▾" })
                        .into_any_element()
                }),
            )
            .into_any_element()
    }

    fn open_form_dropdown_spec(&self) -> Option<(String, String, f32, f32, Vec<FormOption>)> {
        let LauncherMode::Extension(ext) = &self.mode else {
            return None;
        };
        let key = ext.form_open_dropdown.as_ref()?;
        let root = ext.tree.top()?;
        let fields = form_fields_of(&ext.tree, root);
        let scroll_y = -f32::from(ext.form_scroll.offset().y);
        let mut cursor_y = SEARCH_HEIGHT + 16.0 - scroll_y;
        let mut first = true;
        for field in fields {
            if matches!(field.kind, FormFieldKind::LinkAccessory { .. }) {
                continue;
            }
            if !first {
                cursor_y += 13.0;
            }
            first = false;
            let base_h = match &field.kind {
                FormFieldKind::Separator => 9.0,
                FormFieldKind::Description { text } => {
                    let lines = ((text.len() as f32 / 64.0).ceil()).max(1.0);
                    lines * 19.0
                }
                FormFieldKind::TextArea { .. } => 86.0,
                FormFieldKind::FilePicker { .. } => 44.0,
                FormFieldKind::TagPicker { .. } => 34.0,
                _ => 32.0,
            };
            let extra_h = if field.error.is_some() { 20.0 } else { 0.0 }
                + if field.info.is_some() { 20.0 } else { 0.0 };
            if field.key == *key {
                if let FormFieldKind::Dropdown { options } = field.kind {
                    return Some((field.key, field.title, cursor_y, cursor_y + base_h, options));
                }
                return None;
            }
            cursor_y += base_h + extra_h;
        }
        None
    }

    fn filtered_form_dropdown_options(
        options: &[FormOption],
        filter: &str,
    ) -> Vec<FormOption> {
        let needle = filter.trim().to_lowercase();
        if needle.is_empty() {
            options.to_vec()
        } else {
            options
                .iter()
                .filter(|o| {
                    o.title.to_lowercase().contains(&needle)
                        || o.section
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(&needle))
                })
                .cloned()
                .collect()
        }
    }

    fn measure_form_dropdown_content_h(options: &[FormOption]) -> f32 {
        let mut h = 10.0_f32;
        let mut last_section: Option<&str> = None;
        let mut pushed_any = false;
        for opt in options {
            if opt.section.as_deref() != last_section {
                if last_section.is_some() || pushed_any {
                    h += 9.0;
                }
                last_section = opt.section.as_deref();
                if last_section.is_some() {
                    h += 22.0;
                }
            }
            h += 31.0;
            pushed_any = true;
        }
        h
    }

    pub(crate) fn form_open_dropdown_popover(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seed_idx = match &self.mode {
            LauncherMode::Extension(ext) => {
                let active = ext
                    .form_values
                    .get(&key)
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                ext.tree
                    .top()
                    .and_then(|root| {
                        form_fields_of(&ext.tree, root)
                            .into_iter()
                            .find(|f| f.key == key)
                            .and_then(|f| match f.kind {
                                FormFieldKind::Dropdown { options } => {
                                    options.iter().position(|o| o.value == active)
                                }
                                _ => None,
                            })
                    })
                    .unwrap_or(0)
            }
            _ => return,
        };
        if let LauncherMode::Extension(ext) = &mut self.mode {
            ext.actions_open = false;
            ext.dropdown_open = false;
            ext.form_open_dropdown = Some(key);
            ext.form_dropdown_filter.clear();
            ext.form_dropdown_selected = seed_idx;
            ext.hovered_form_dropdown = None;
            ext.form_dropdown_reveal_pending = true;
            ext.form_dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        window.focus(&self.card_focus, cx);
        cx.notify();
    }

    pub(crate) fn form_close_dropdown_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LauncherMode::Extension(ext) = &mut self.mode {
            ext.form_open_dropdown = None;
            ext.form_dropdown_filter.clear();
            ext.form_dropdown_selected = 0;
            ext.hovered_form_dropdown = None;
            ext.form_dropdown_reveal_pending = false;
        }
        self.form_focus_current_widget(window, cx);
        cx.notify();
    }

    fn form_toggle_dropdown_popover(
        &mut self,
        key: String,
        interactive_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_open = matches!(
            &self.mode,
            LauncherMode::Extension(ext)
                if ext.form_open_dropdown.as_deref() == Some(key.as_str())
        );
        if let LauncherMode::Extension(ext) = &mut self.mode {
            ext.form_focus_index = interactive_idx;
        }
        if already_open {
            self.form_close_dropdown_popover(window, cx);
        } else {
            self.form_open_dropdown_popover(key, window, cx);
        }
    }

    pub(crate) fn extension_form_dropdown_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((key, _, _, _, all_options)) = self.open_form_dropdown_spec() else {
            self.form_close_dropdown_popover(window, cx);
            return true;
        };
        let filter = match &self.mode {
            LauncherMode::Extension(ext) => ext.form_dropdown_filter.clone(),
            _ => return true,
        };
        let filtered = Self::filtered_form_dropdown_options(&all_options, &filter);
        let len = filtered.len();

        if input.key == "Escape" {
            if !filter.is_empty() {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.form_dropdown_filter.clear();
                    ext.form_dropdown_selected = 0;
                    ext.form_dropdown_reveal_pending = true;
                    ext.form_dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
                }
                cx.notify();
            } else {
                self.form_close_dropdown_popover(window, cx);
            }
            return true;
        }

        if input.key == "Tab" && !input.ctrl && !input.alt && !input.meta {
            self.form_close_dropdown_popover(window, cx);
            self.form_step_focus(if input.shift { -1 } else { 1 }, window, cx);
            return true;
        }

        if matches!(input.key.as_str(), "Down" | "ArrowDown")
            || (input.ctrl && !input.alt && !input.shift && input.key.eq_ignore_ascii_case("n"))
        {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    let cur = ext.form_dropdown_selected.min(len - 1);
                    ext.form_dropdown_selected = (cur + 1) % len;
                    ext.form_dropdown_reveal_pending = true;
                }
            }
            cx.notify();
            return true;
        }

        if matches!(input.key.as_str(), "Up" | "ArrowUp")
            || (input.ctrl && !input.alt && !input.shift && input.key.eq_ignore_ascii_case("p"))
        {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    let cur = ext.form_dropdown_selected.min(len - 1);
                    ext.form_dropdown_selected = if cur == 0 { len - 1 } else { cur - 1 };
                    ext.form_dropdown_reveal_pending = true;
                }
            }
            cx.notify();
            return true;
        }

        if input.key == "PageDown" && !input.ctrl && !input.alt && !input.meta {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    let cur = ext.form_dropdown_selected.min(len - 1);
                    ext.form_dropdown_selected = (cur + 6).min(len - 1);
                    ext.form_dropdown_reveal_pending = true;
                }
            }
            cx.notify();
            return true;
        }

        if input.key == "PageUp" && !input.ctrl && !input.alt && !input.meta {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    let cur = ext.form_dropdown_selected.min(len - 1);
                    ext.form_dropdown_selected = cur.saturating_sub(6);
                    ext.form_dropdown_reveal_pending = true;
                }
            }
            cx.notify();
            return true;
        }

        if input.key == "Home" && !input.ctrl && !input.alt && !input.meta {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                ext.form_dropdown_selected = 0;
                ext.form_dropdown_reveal_pending = true;
            }
            cx.notify();
            return true;
        }

        if input.key == "End" && !input.ctrl && !input.alt && !input.meta {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    ext.form_dropdown_selected = len - 1;
                    ext.form_dropdown_reveal_pending = true;
                }
            }
            cx.notify();
            return true;
        }

        if input.key == "Enter" {
            let pick = match &self.mode {
                LauncherMode::Extension(ext) => {
                    let clamped = ext.form_dropdown_selected.min(len.saturating_sub(1));
                    filtered.get(clamped).map(|o| o.value.clone())
                }
                _ => None,
            };
            if let Some(val) = pick {
                self.form_close_dropdown_popover(window, cx);
                self.form_set_field_value(&key, Value::String(val), cx);
            }
            return true;
        }

        if input.key == "Backspace" {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if input.ctrl {
                    ext.form_dropdown_filter.clear();
                } else {
                    ext.form_dropdown_filter.pop();
                }
                ext.form_dropdown_selected = 0;
                ext.form_dropdown_reveal_pending = true;
                ext.form_dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
            return true;
        }

        if (input.ctrl || input.meta)
            && !input.alt
            && !input.shift
            && input.key.eq_ignore_ascii_case("v")
        {
            if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let first_line = pasted.lines().next().unwrap_or("").trim();
                if !first_line.is_empty() {
                    if let LauncherMode::Extension(ext) = &mut self.mode {
                        ext.form_dropdown_filter.push_str(first_line);
                        ext.form_dropdown_selected = 0;
                        ext.form_dropdown_reveal_pending = true;
                        ext.form_dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                    cx.notify();
                }
            }
            return true;
        }

        let printable_mods =
            ((!input.ctrl && !input.alt) || (input.ctrl && input.alt)) && !input.meta;
        if printable_mods && !input.composing && !input.dead {
            if let Some(ch) = input
                .produced
                .as_deref()
                .filter(|s| !s.is_empty() && !s.chars().all(char::is_control))
            {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    if !(ext.form_dropdown_filter.is_empty() && ch.trim().is_empty()) {
                        ext.form_dropdown_filter.push_str(ch);
                        ext.form_dropdown_selected = 0;
                        ext.form_dropdown_reveal_pending = true;
                        ext.form_dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                }
                cx.notify();
            }
        }
        true
    }

    pub(crate) fn render_form_dropdown_popover(
        &mut self,
        frame_height: f32,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((field_key, field_title, trigger_top, trigger_bottom, all_options)) =
            self.open_form_dropdown_spec()
        else {
            return div().into_any_element();
        };
        let (current_val, selected, hovered, filter, scroll, across, reveal_pending) =
            match &mut self.mode {
                LauncherMode::Extension(ext) => {
                    let current_val = ext
                        .form_values
                        .get(&field_key)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let reveal = std::mem::take(&mut ext.form_dropdown_reveal_pending);
                    (
                        current_val,
                        ext.form_dropdown_selected,
                        ext.hovered_form_dropdown,
                        ext.form_dropdown_filter.clone(),
                        ext.form_dropdown_scroll.clone(),
                        ext.across,
                        reveal,
                    )
                }
                _ => return div().into_any_element(),
            };

        let filtered = Self::filtered_form_dropdown_options(&all_options, &filter);
        let clamped_selected = selected.min(filtered.len().saturating_sub(1));
        let show_filter = all_options.len() > 6 || !filter.is_empty();
        let total_count = all_options.len();
        let shown_count = filtered.len();
        let check_ink = if colours.light {
            colours.accent_bright
        } else {
            colours.accent
        };

        let left_x = 22.0 + LABEL_WIDTH + 14.0;
        let popover_w = (across - left_x - 22.0).clamp(280.0, 540.0);
        let header_h = 34.0;
        let footer_h = if show_filter { 32.0 } else { 0.0 };
        let min_top = SEARCH_HEIGHT + 10.0;
        let space_below = (frame_height - foot::FOOT_ROOM - trigger_bottom - 14.0).max(0.0);
        let space_above = (trigger_top - 6.0 - min_top).max(0.0);
        let open_below = space_below >= 180.0 || space_below >= space_above;
        let side_cap = (viewport - 24.0).clamp(150.0, 296.0);
        let side_max_h = if open_below { space_below } else { space_above }.clamp(140.0, side_cap);
        let full_content_h = Self::measure_form_dropdown_content_h(&all_options);
        let fixed_body_h = full_content_h.clamp(54.0, (side_max_h - header_h - footer_h).max(60.0));
        let fixed_h = (header_h + fixed_body_h + footer_h).min(side_max_h);
        let list_viewport = (fixed_h - header_h - footer_h).max(48.0);
        let filtered_content_h = Self::measure_form_dropdown_content_h(&filtered);
        let overflows = filtered_content_h > list_viewport + 1.0;

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut cursor_y = 5.0_f32;
        let mut sel_span: Option<(f32, f32)> = None;
        let mut last_section: Option<&str> = None;
        for (idx, opt) in filtered.iter().enumerate() {
            if opt.section.as_deref() != last_section {
                if last_section.is_some() || !rows.is_empty() {
                    cursor_y += 10.0;
                    rows.push(
                        div()
                            .flex_none()
                            .h(px(1.0))
                            .mx(px(10.0))
                            .my(px(4.0))
                            .bg(colours.hairline)
                            .into_any_element(),
                    );
                }
                last_section = opt.section.as_deref();
                if let Some(sec) = last_section {
                    cursor_y += 23.0;
                    rows.push(
                        div()
                            .w_full()
                            .flex_none()
                            .px(px(10.0))
                            .pt(px(4.0))
                            .pb(px(2.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.meta)
                            .child(sec.to_string())
                            .into_any_element(),
                    );
                }
            }
            let is_sel = idx == clamped_selected;
            let row_top = cursor_y;
            let row_bottom = cursor_y + 30.0;
            if is_sel {
                sel_span = Some((row_top, row_bottom));
            }
            cursor_y += 31.0;
            let is_hov = hovered == Some(idx);
            let is_active = opt.value == current_val;
            let key_pick = field_key.clone();
            let val_pick = opt.value.clone();
            let check_el = is_active.then(|| {
                render_phosphor_mark("check", 12.0, check_ink, colours.light, &mut self.icons)
                    .unwrap_or_else(|| {
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(check_ink)
                            .child("✓")
                            .into_any_element()
                    })
            });
            rows.push(
                div()
                    .id(SharedString::from(format!("ext-fdd-opt-{idx}")))
                    .w_full()
                    .flex_none()
                    .h(px(30.0))
                    .pl(px(10.0))
                    .pr(px(if overflows { 5.0 } else { 10.0 }))
                    .rounded(px(6.0))
                    .bg(if is_sel {
                        colours.selected
                    } else if is_hov {
                        colours.hover
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover extension form dropdown option", || {
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                if *over {
                                    ext.hovered_form_dropdown = Some(idx);
                                } else if ext.hovered_form_dropdown == Some(idx) {
                                    ext.hovered_form_dropdown = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        guard("pick extension form dropdown option", || {
                            let k = key_pick.clone();
                            let v = val_pick.clone();
                            view.form_close_dropdown_popover(window, cx);
                            view.form_set_field_value(&k, Value::String(v), cx);
                        })
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else if is_sel {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(colours.text)
                            .truncate()
                            .child(opt.title.clone()),
                    )
                    .children(check_el)
                    .into_any_element(),
            );
        }

        let total_scroll_h = cursor_y + if overflows { 16.0 } else { 5.0 };
        let max_scroll = (total_scroll_h - list_viewport).max(0.0);
        if reveal_pending {
            if let Some((sel_top, sel_bottom)) = sel_span {
                let cur_y = (-f32::from(scroll.offset().y)).clamp(0.0, max_scroll);
                let fade_clearance = if overflows { 22.0 } else { 4.0 };
                let next_y = if clamped_selected == 0 {
                    0.0
                } else if clamped_selected + 1 == filtered.len() && overflows {
                    max_scroll
                } else if sel_top < cur_y + 4.0 {
                    (sel_top - 4.0).clamp(0.0, max_scroll)
                } else if sel_bottom > cur_y + list_viewport - fade_clearance {
                    (sel_bottom - list_viewport + fade_clearance).clamp(0.0, max_scroll)
                } else {
                    cur_y
                };
                scroll.set_offset(point(px(0.0), px(-next_y)));
            }
        }

        let top_y = if open_below {
            (trigger_bottom + 6.0)
                .min(frame_height - foot::FOOT_ROOM - fixed_h - 10.0)
                .max(min_top)
        } else {
            (trigger_top - 6.0 - fixed_h).max(min_top)
        };
        let radius = self.menu_radius();
        let header_label = if field_title.is_empty() {
            "Select option".to_string()
        } else {
            field_title
        };
        let count_hint = if !filter.is_empty() {
            format!("{shown_count} of {total_count}")
        } else {
            format!("{total_count} options")
        };

        let fade_base: Hsla = if colours.light {
            rgb(0xfafafa).into()
        } else {
            rgb(0x24242b).into()
        };
        let scroll_thumb = overflows.then(|| {
            let max_off = f32::from(scroll.max_offset().y).max(max_scroll).max(1.0);
            let cur_off = (-f32::from(scroll.offset().y)).clamp(0.0, max_off);
            let track_h = (list_viewport - 12.0).max(24.0);
            let thumb_h = ((list_viewport / total_scroll_h) * track_h).clamp(22.0, track_h);
            let thumb_top = 6.0 + (cur_off / max_off) * (track_h - thumb_h);
            div()
                .absolute()
                .top(px(thumb_top))
                .right(px(3.0))
                .w(px(3.5))
                .h(px(thumb_h))
                .rounded_full()
                .bg(colours.thumb)
        });
        let search_glyph = render_phosphor_mark(
            "magnifying-glass",
            13.0,
            colours.meta,
            colours.light,
            &mut self.icons,
        );

        let shell_base = div()
            .absolute()
            .top(px(top_y))
            .left(px(left_x))
            .w(px(popover_w))
            .h(px(fixed_h))
            .overflow_hidden()
            .rounded(px(radius))
            .flex()
            .flex_col();

        let popover_shell = if colours.light {
            let lights = self.popover_light(popover_w, fixed_h);
            glaze::face(
                colours.glaze.menu,
                radius,
                shell_base.shadow(popover_shadow(colours)),
            )
            .children(lights)
        } else {
            shell_base
                .bg(rgb(0x24242b))
                .border_1()
                .border_color(rgb(0x383842))
                .shadow(vec![
                    BoxShadow::new(px(0.0), px(12.0), hsla(0.0, 0.0, 0.0, 0.68))
                        .blur_radius(px(28.0))
                        .spread_radius(px(-4.0)),
                    BoxShadow::new(px(0.0), px(2.0), hsla(0.0, 0.0, 0.0, 0.45))
                        .blur_radius(px(6.0)),
                ])
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(10.0))
                        .right(px(10.0))
                        .h(px(1.0))
                        .bg(hsla(0.0, 0.0, 1.0, 0.12)),
                )
        };

        let popover = popover_shell
            .id("ext-fdd-popover")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    guard("keep extension form dropdown open", || cx.stop_propagation())
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _, _, cx| {
                    guard("keep extension form dropdown open on right click", || {
                        cx.stop_propagation()
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _, _, cx| {
                    guard("keep extension form dropdown open on middle click", || {
                        cx.stop_propagation()
                    })
                }),
            )
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .h(px(header_h))
                    .px(px(15.0))
                    .border_b_1()
                    .border_color(colours.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.text)
                            .truncate()
                            .child(header_label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(colours.meta)
                            .child(count_hint),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("ext-fdd-list")
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .p(px(5.0))
                            .when(overflows, |d| d.pr(px(10.0)).pb(px(16.0)))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .when(rows.is_empty(), |d| {
                                d.child(
                                    div()
                                        .py(px(16.0))
                                        .text_center()
                                        .text_size(px(12.0))
                                        .text_color(colours.meta)
                                        .child("No matching options"),
                                )
                            })
                            .children(rows),
                    )
                    .when(overflows, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(2.0))
                                .left_0()
                                .right_0()
                                .h(px(18.0))
                                .bg(gpui_kit::linear_gradient(
                                    180.,
                                    gpui_kit::linear_color_stop(fade_base.opacity(0.0), 0.),
                                    gpui_kit::linear_color_stop(fade_base.opacity(0.98), 1.),
                                )),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(2.0))
                                .bg(fade_base),
                        )
                    })
                    .children(scroll_thumb),
            )
            .when(show_filter, |d| {
                d.child(
                    div()
                        .w_full()
                        .flex_none()
                        .h(px(footer_h))
                        .px(px(15.0))
                        .border_t_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .children(search_glyph)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(1.0))
                                .text_size(px(12.0))
                                .text_color(if filter.is_empty() {
                                    colours.meta
                                } else {
                                    colours.text
                                })
                                .child(if filter.is_empty() {
                                    "Type to filter...".to_string()
                                } else {
                                    filter.clone()
                                })
                                .when(!filter.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .w(px(1.5))
                                            .h(px(14.0))
                                            .rounded_full()
                                            .bg(check_ink),
                                    )
                                }),
                        )
                        .when(!filter.is_empty(), |row| {
                            row.child(
                                div()
                                    .id("ext-fdd-clear-filter")
                                    .flex_none()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(colours.chip)
                                    .cursor_pointer()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.meta)
                                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                        guard("clear form dropdown filter", || {
                                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                                ext.form_dropdown_filter.clear();
                                                ext.form_dropdown_selected = 0;
                                                ext.form_dropdown_reveal_pending = true;
                                                ext.form_dropdown_scroll
                                                    .set_offset(point(px(0.0), px(0.0)));
                                            }
                                            cx.notify();
                                        })
                                    }))
                                    .child("Clear"),
                            )
                        }),
                )
            });

        div()
            .id("ext-fdd-scrim")
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(frame_height))
            .bg(hsla(0.0, 0.0, 0.0, if colours.light { 0.06 } else { 0.22 }))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, window, cx| {
                    guard("close extension form dropdown on scrim click", || {
                        cx.stop_propagation();
                        view.form_close_dropdown_popover(window, cx);
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _: &MouseDownEvent, window, cx| {
                    guard("close extension form dropdown on scrim right click", || {
                        cx.stop_propagation();
                        view.form_close_dropdown_popover(window, cx);
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|view, _: &MouseDownEvent, window, cx| {
                    guard("close extension form dropdown on scrim middle click", || {
                        cx.stop_propagation();
                        view.form_close_dropdown_popover(window, cx);
                    })
                }),
            )
            .child(popover)
            .into_any_element()
    }

    fn render_form_tag_picker(
        &mut self,
        field: &FormField,
        options: &[FormOption],
        control_ctx: FormControlCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let FormControlCtx {
            interactive_idx,
            is_focused,
            focus_ring,
            tokens,
            border_color,
            colours,
        } = control_ctx;
        let selected: Vec<String> = match &self.mode {
            LauncherMode::Extension(ext) => ext
                .form_values
                .get(&field.key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };

        let cursor_idx = match &self.mode {
            LauncherMode::Extension(ext) => ext
                .form_tag_cursor
                .get(&field.key)
                .copied()
                .unwrap_or(0)
                .min(options.len().saturating_sub(1)),
            _ => 0,
        };
        let mut pills: Vec<AnyElement> = Vec::with_capacity(options.len());
        for (idx, opt) in options.iter().enumerate() {
            let is_on = selected.iter().any(|s| s == &opt.value);
            let is_cursor = is_focused && idx == cursor_idx;
            let key_tag = field.key.clone();
            let val_tag = opt.value.clone();
            pills.push(
                div()
                    .id(SharedString::from(format!("ext-tag-{}-{idx}", field.key)))
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(if is_on {
                        colours.accent.opacity(0.18)
                    } else {
                        tokens.control_bg
                    })
                    .border_1()
                    .border_color(if is_cursor {
                        colours.accent
                    } else if is_on {
                        colours.accent.opacity(0.55)
                    } else {
                        tokens.control_border
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("toggle extension tag picker option", || {
                            let k = key_tag.clone();
                            let v = val_tag.clone();
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                ext.form_focus_index = interactive_idx;
                                ext.form_tag_cursor.insert(k.clone(), idx);
                            }
                            let mut next: Vec<String> = match &view.mode {
                                LauncherMode::Extension(ext) => ext
                                    .form_values
                                    .get(&k)
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(Value::as_str)
                                            .map(str::to_string)
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                _ => Vec::new(),
                            };
                            if let Some(pos) = next.iter().position(|s| s == &v) {
                                next.remove(pos);
                            } else {
                                next.push(v);
                            }
                            let arr = Value::Array(next.into_iter().map(Value::String).collect());
                            view.form_set_field_value(&k, arr, cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(if is_on {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_on { colours.text } else { colours.meta })
                            .child(opt.title.clone()),
                    )
                    .when(is_on, |d| {
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(colours.accent)
                                .child("×"),
                        )
                    })
                    .into_any_element(),
            );
        }

        div()
            .w_full()
            .min_h(px(34.0))
            .p(px(6.0))
            .rounded(px(7.0))
            .bg(tokens.control_bg)
            .border_1()
            .border_color(border_color)
            .when_some(focus_ring, |d, s| d.shadow(s))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(5.0))
            .when(pills.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(4.0))
                        .text_size(px(11.5))
                        .text_color(colours.meta)
                        .child("No options available"),
                )
            })
            .children(pills)
            .into_any_element()
    }

    fn render_form_file_picker(
        &mut self,
        field: &FormField,
        caps: (bool, bool, bool),
        control_ctx: FormControlCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (can_choose_files, can_choose_directories, allow_multiple) = caps;
        let FormControlCtx {
            interactive_idx,
            focus_ring,
            tokens,
            border_color,
            colours,
            ..
        } = control_ctx;
        let (paths, picking) = match &self.mode {
            LauncherMode::Extension(ext) => (
                ext.form_values
                    .get(&field.key)
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                ext.picking_files,
            ),
            _ => (Vec::new(), false),
        };
        let btn_bg = if colours.light {
            hsla(0.0, 0.0, 0.0, 0.06)
        } else {
            hsla(0.0, 0.0, 1.0, 0.09)
        };
        let quiet_bg = if colours.light {
            hsla(0.0, 0.0, 0.0, 0.03)
        } else {
            hsla(0.0, 0.0, 1.0, 0.04)
        };

        let chips: Vec<AnyElement> = paths
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let key_rm = field.key.clone();
                let path_rm = p.clone();
                div()
                    .id(SharedString::from(format!("ext-fp-rm-{}-{idx}", field.key)))
                    .h(px(23.0))
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .bg(colours.accent.opacity(0.14))
                    .border_1()
                    .border_color(colours.accent.opacity(0.32))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("remove extension picked file", || {
                            let k = key_rm.clone();
                            let rm = path_rm.clone();
                            let mut next: Vec<String> = match &view.mode {
                                LauncherMode::Extension(ext) => ext
                                    .form_values
                                    .get(&k)
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(Value::as_str)
                                            .map(str::to_string)
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                _ => Vec::new(),
                            };
                            next.retain(|s| s != &rm);
                            view.form_set_field_value(
                                &k,
                                Value::Array(next.into_iter().map(Value::String).collect()),
                                cx,
                            );
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child(leaf_name(p)),
                    )
                    .child(div().text_size(px(10.5)).text_color(colours.meta).child("×"))
                    .into_any_element()
            })
            .collect();

        let both = can_choose_files && can_choose_directories;
        let primary_dirs = can_choose_directories && !can_choose_files;
        let primary_label = if picking {
            "Waiting for picker..."
        } else if primary_dirs {
            if allow_multiple {
                "Choose Folders..."
            } else {
                "Choose Folder..."
            }
        } else if allow_multiple {
            "Choose Files..."
        } else {
            "Choose File..."
        };
        let key_choose = field.key.clone();
        let key_choose_dir = field.key.clone();
        let key_clear = field.key.clone();

        div()
            .w_full()
            .p(px(8.0))
            .rounded(px(7.0))
            .bg(tokens.control_bg)
            .border_1()
            .border_color(border_color)
            .when_some(focus_ring, |d, s| d.shadow(s))
            .flex()
            .flex_col()
            .gap(px(7.0))
            .when(!chips.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(5.0))
                        .children(chips),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("ext-fp-pick-{}", field.key)))
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(btn_bg)
                            .border_1()
                            .border_color(tokens.control_border)
                            .when(!picking, |d| d.cursor_pointer())
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if picking { colours.meta } else { colours.text })
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("open extension file picker", || {
                                    let k = key_choose.clone();
                                    if let LauncherMode::Extension(ext) = &mut view.mode {
                                        ext.form_focus_index = interactive_idx;
                                    }
                                    view.form_pick_files(k, primary_dirs, allow_multiple, cx);
                                })
                            }))
                            .child(primary_label),
                    )
                    .when(both && !picking, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("ext-fp-pick-dir-{}", field.key)))
                                .h(px(26.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .bg(btn_bg)
                                .border_1()
                                .border_color(tokens.control_border)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("open extension folder picker", || {
                                        let k = key_choose_dir.clone();
                                        view.form_pick_files(k, true, allow_multiple, cx);
                                    })
                                }))
                                .child("Choose Folder..."),
                        )
                    })
                    .when(!paths.is_empty(), |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("ext-fp-clear-{}", field.key)))
                                .h(px(26.0))
                                .px(px(9.0))
                                .rounded(px(6.0))
                                .bg(quiet_bg)
                                .border_1()
                                .border_color(colours.hairline)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(11.5))
                                .text_color(colours.meta)
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("clear extension picked files", || {
                                        let k = key_clear.clone();
                                        view.form_set_field_value(&k, Value::Array(Vec::new()), cx);
                                    })
                                }))
                                .child("Clear"),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn form_set_field_value(
        &mut self,
        key: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let on_change = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return;
            };
            ext.form_values.insert(key.to_string(), value.clone());
            let handler = ext.tree.top().and_then(|root| {
                form_fields_of(&ext.tree, root)
                    .into_iter()
                    .find(|f| f.key == key)
                    .and_then(|f| f.on_change)
            });
            handler.map(|h| (ext.session.clone(), h))
        };
        if let Some((session, handler)) = on_change {
            self.extension_fire_handler(session, handler, Some(json!([value])), cx);
        }
        cx.notify();
    }

    fn form_fire_blur(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let on_blur = match &self.mode {
            LauncherMode::Extension(ext) => ext
                .tree
                .top()
                .and_then(|root| {
                    form_fields_of(&ext.tree, root)
                        .into_iter()
                        .find(|f| f.key == key)
                        .and_then(|f| f.on_blur)
                })
                .map(|h| (ext.session.clone(), h)),
            _ => None,
        };
        if let Some((session, handler)) = on_blur {
            self.extension_fire_handler(
                session,
                handler,
                Some(json!([{ "target": { "id": key, "value": value } }])),
                cx,
            );
        }
    }

    pub(crate) fn form_pick_files(
        &mut self,
        key: String,
        directories: bool,
        multiple: bool,
        cx: &mut Context<Self>,
    ) {
        let session = match &mut self.mode {
            LauncherMode::Extension(ext) => {
                if ext.picking_files {
                    return;
                }
                ext.picking_files = true;
                ext.preserve_across_picker_summon = true;
                ext.session.clone()
            }
            _ => return,
        };
        cx.notify();
        let brain = self.brain.clone();
        let ans = brain.pick_files(session.clone(), directories, multiple);
        cx.spawn(async move |weak, cx| {
            polled("extension form pick files", async move {
                let res = ans.await;
                let _ = weak.update(cx, |view, cx| {
                    let still_same = matches!(
                        &view.mode,
                        LauncherMode::Extension(ext) if ext.session == session
                    );
                    if !still_same {
                        return;
                    }
                    if let LauncherMode::Extension(ext) = &mut view.mode {
                        ext.picking_files = false;
                    }
                    match res {
                        Ok(chosen) if !chosen.is_empty() => {
                            let merged = if multiple {
                                let mut cur: Vec<String> = match &view.mode {
                                    LauncherMode::Extension(ext) => ext
                                        .form_values
                                        .get(&key)
                                        .and_then(Value::as_array)
                                        .map(|arr| {
                                            arr.iter()
                                                .filter_map(Value::as_str)
                                                .map(str::to_string)
                                                .collect()
                                        })
                                        .unwrap_or_default(),
                                    _ => Vec::new(),
                                };
                                for p in chosen {
                                    if !cur.iter().any(|existing| existing == &p) {
                                        cur.push(p);
                                    }
                                }
                                cur
                            } else {
                                chosen
                            };
                            let arr = Value::Array(merged.into_iter().map(Value::String).collect());
                            view.form_set_field_value(&key, arr, cx);
                        }
                        Ok(_) => cx.notify(),
                        Err(err) => {
                            if view.up {
                                if let LauncherMode::Extension(ext) = &mut view.mode {
                                    ext.preserve_across_picker_summon = false;
                                }
                            }
                            view.extension_set_notice(err, cx);
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn form_persist_stored_fields(&self) {
        let LauncherMode::Extension(ext) = &self.mode else {
            return;
        };
        let Some(root) = ext.tree.top() else {
            return;
        };
        let fields = form_fields_of(&ext.tree, root);
        if fields.iter().any(|f| f.error.is_some()) {
            return;
        }
        for field in fields {
            if !field.store_value {
                continue;
            }
            let Some(explicit_id) = field.explicit_id else {
                continue;
            };
            if let Some(val) = ext.form_values.get(&field.key).cloned() {
                self.brain.remember_extension_field(
                    ext.extension.clone(),
                    ext.command.clone(),
                    explicit_id,
                    val,
                );
            }
        }
    }
}
