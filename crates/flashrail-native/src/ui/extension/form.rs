//! Native GPUI renderer for Raycast `<Form>` (2-column aligned field layout
//! supporting all 11 `Form.*` elements, controlled `value` + `onBlur` for
//! `@raycast/utils` `useForm`, full `Tab`/`Shift+Tab` keyboard traversal,
//! `storeValue` persistence, native `Form.FilePicker`, and `Ctrl+Enter` submit).

use std::collections::HashSet;
use std::path::Path;

use flashrail_core::exthost::view::{
    form_fields_of, seed_form_values, FormField, FormFieldKind, FormOption, NodeId,
};
use gpui_kit::base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{
    div, hsla, point, prelude::*, px, rgb, AnyElement, BoxShadow, ClickEvent, Context, Focusable,
    FontWeight, Hsla, SharedString, Window,
};
use serde_json::{json, Value};

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{LauncherMode, LauncherView, RowColours};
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
        let (fields, form_scroll, form_focus, focused_key, controlled_changed) = {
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
            if ext
                .form_open_dropdown
                .as_ref()
                .is_some_and(|k| !active_keys.contains(k))
            {
                ext.form_open_dropdown = None;
            }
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
            )
        };

        self.ensure_form_widgets(&fields, &controlled_changed, window, cx);

        let tokens = SettingsTokens::of(&self.look, false);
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
        window: &Window,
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
                    if let LauncherMode::Extension(ext) = &mut self.mode {
                        ext.form_open_dropdown = if is_open {
                            None
                        } else {
                            Some(field.key.clone())
                        };
                    }
                    cx.notify();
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
                if !ext.form_autofocused && !ext.actions_open && !ext.dropdown_open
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
                                colours.accent
                            } else {
                                tokens.control_bg
                            })
                            .border_1()
                            .border_color(if checked {
                                colours.accent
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

        let mut list_els: Vec<AnyElement> = Vec::new();
        if is_open {
            let mut last_section: Option<&str> = None;
            for (idx, opt) in options.iter().enumerate() {
                if opt.section.as_deref() != last_section {
                    last_section = opt.section.as_deref();
                    if let Some(sec) = last_section {
                        list_els.push(
                            div()
                                .w_full()
                                .flex_none()
                                .px(px(10.0))
                                .pt(px(6.0))
                                .pb(px(2.0))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colours.meta)
                                .child(sec.to_string())
                                .into_any_element(),
                        );
                    }
                }
                let active = opt.value == current_val;
                let key_pick = field.key.clone();
                let val_pick = opt.value.clone();
                list_els.push(
                    div()
                        .id(SharedString::from(format!("ext-fdd-{}-{idx}", field.key)))
                        .w_full()
                        .flex_none()
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            colours.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                            guard("pick extension form dropdown option", || {
                                let k = key_pick.clone();
                                let v = val_pick.clone();
                                if let LauncherMode::Extension(ext) = &mut view.mode {
                                    ext.form_open_dropdown = None;
                                }
                                view.form_set_field_value(&k, Value::String(v), cx);
                            })
                        }))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(colours.text)
                                .truncate()
                                .child(opt.title.clone()),
                        )
                        .when(active, |d| {
                            d.child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(colours.accent)
                                    .child("✓"),
                            )
                        })
                        .into_any_element(),
                );
            }
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .id(SharedString::from(format!("ext-fdd-trigger-{}", field.key)))
                    .w_full()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(if is_open { colours.accent } else { border_color })
                    .when_some(focus_ring, |d, s| d.shadow(s))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("toggle extension form dropdown", || {
                            let k = key_toggle.clone();
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                ext.form_focus_index = interactive_idx;
                                if ext.form_open_dropdown.as_deref() == Some(k.as_str()) {
                                    ext.form_open_dropdown = None;
                                } else {
                                    ext.form_open_dropdown = Some(k);
                                }
                                cx.notify();
                            }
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
                    ),
            )
            .when(is_open, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("ext-fdd-menu-{}", field.key)))
                        .w_full()
                        .max_h(px(180.0))
                        .overflow_y_scroll()
                        .rounded(px(7.0))
                        .bg(colours.menu_fill)
                        .border_1()
                        .border_color(colours.hairline_strong)
                        .shadow(crate::ui::launcher::popover_shadow(colours))
                        .child(
                            div()
                                .w_full()
                                .p(px(4.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .children(list_els),
                        ),
                )
            })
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
