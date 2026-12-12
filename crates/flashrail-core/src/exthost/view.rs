//! Pure-Rust Raycast extension view engine: incremental `ViewTree`, search/filtering,
//! typed presentation models (`List`, `Grid`, `Detail`, `Form`, `ActionPanel`), and
//! keyboard shortcut matching.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::launcher::keys::KeyInput;
use crate::launcher::marks::is_glyph;

pub type NodeId = u64;

pub const ROOT_ID: NodeId = 0;
pub const THROTTLE_MS: u64 = 200;

pub const BUILTIN_ACTIONS: &[&str] = &[
    "Action.CopyToClipboard",
    "Action.Paste",
    "Action.OpenInBrowser",
    "Action.Open",
    "Action.ShowInFinder",
    "Action.Trash",
];

#[derive(Debug, Clone)]
pub struct ElementNode {
    pub id: NodeId,
    pub tag: String,
    pub props: Map<String, Value>,
    pub children: Vec<NodeId>,
}

#[derive(Debug, Clone)]
pub struct TextNode {
    pub id: NodeId,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum TreeNode {
    Element(ElementNode),
    Text(TextNode),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    Create {
        id: NodeId,
        #[serde(rename = "$t")]
        tag: String,
        #[serde(default)]
        props: Option<Map<String, Value>>,
    },
    CreateText {
        id: NodeId,
        text: String,
    },
    UpdateProps {
        id: NodeId,
        #[serde(default)]
        props: Option<Map<String, Value>>,
    },
    UpdateText {
        id: NodeId,
        text: String,
    },
    Append {
        parent: NodeId,
        child: NodeId,
    },
    InsertBefore {
        parent: NodeId,
        child: NodeId,
        before: NodeId,
    },
    Remove {
        parent: NodeId,
        child: NodeId,
    },
    Clear {
        id: NodeId,
    },
}

pub fn handler_ref(value: Option<&Value>) -> Option<String> {
    value?
        .as_object()?
        .get("$handler")?
        .as_str()
        .map(str::to_string)
}

#[derive(Debug, Clone)]
pub struct ViewTree {
    nodes: HashMap<NodeId, TreeNode>,
    parents: HashMap<NodeId, NodeId>,
    detached: HashSet<NodeId>,
}

impl Default for ViewTree {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewTree {
    pub fn new() -> Self {
        let mut tree = Self {
            nodes: HashMap::new(),
            parents: HashMap::new(),
            detached: HashSet::new(),
        };
        tree.reset();
        tree
    }

    pub fn reset(&mut self) {
        self.nodes.clear();
        self.parents.clear();
        self.detached.clear();
        self.nodes.insert(
            ROOT_ID,
            TreeNode::Element(ElementNode {
                id: ROOT_ID,
                tag: "$root".to_string(),
                props: Map::new(),
                children: Vec::new(),
            }),
        );
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn get(&self, id: NodeId) -> Option<&TreeNode> {
        self.nodes.get(&id)
    }

    pub fn element(&self, id: NodeId) -> Option<&ElementNode> {
        match self.nodes.get(&id)? {
            TreeNode::Element(el) => Some(el),
            TreeNode::Text(_) => None,
        }
    }

    pub fn root(&self) -> Option<&ElementNode> {
        self.element(ROOT_ID)
    }

    pub fn top(&self) -> Option<&ElementNode> {
        let first = *self.root()?.children.first()?;
        self.element(first)
    }

    pub fn children<'a>(&'a self, node: &ElementNode) -> Vec<&'a TreeNode> {
        node.children
            .iter()
            .filter_map(|id| self.nodes.get(id))
            .collect()
    }

    pub fn element_children<'a>(&'a self, node: &ElementNode) -> Vec<&'a ElementNode> {
        node.children
            .iter()
            .filter_map(|id| self.element(*id))
            .filter(|el| el.tag != "$slot")
            .collect()
    }

    pub fn slot<'a>(&'a self, node: &ElementNode, name: &str) -> Option<&'a ElementNode> {
        for id in &node.children {
            let Some(slot_el) = self.element(*id) else {
                continue;
            };
            if slot_el.tag != "$slot" {
                continue;
            }
            if slot_el.props.get("name").and_then(Value::as_str) != Some(name) {
                continue;
            }
            for inner_id in &slot_el.children {
                if let Some(el) = self.element(*inner_id) {
                    return Some(el);
                }
            }
        }
        None
    }

    pub fn text(&self, node: &ElementNode) -> String {
        let mut out = String::new();
        for id in &node.children {
            if let Some(TreeNode::Text(t)) = self.nodes.get(id) {
                out.push_str(&t.text);
            }
        }
        out
    }

    /// The ops that build this tree from an empty one: each node created, then appended under
    /// its parent, parents before children, children in order.
    pub fn to_ops(&self) -> Value {
        let mut ops = Vec::new();
        let mut stack: Vec<(NodeId, NodeId)> = self
            .root()
            .map(|root| root.children.iter().rev().map(|c| (ROOT_ID, *c)).collect())
            .unwrap_or_default();
        while let Some((parent, id)) = stack.pop() {
            match self.nodes.get(&id) {
                Some(TreeNode::Element(el)) => {
                    ops.push(serde_json::json!({
                        "op": "create", "id": id, "$t": el.tag, "props": el.props
                    }));
                    stack.extend(el.children.iter().rev().map(|c| (id, *c)));
                }
                Some(TreeNode::Text(text)) => {
                    ops.push(serde_json::json!({ "op": "createText", "id": id, "text": text.text }));
                }
                None => continue,
            }
            ops.push(serde_json::json!({ "op": "append", "parent": parent, "child": id }));
        }
        Value::Array(ops)
    }

    pub fn apply_value(&mut self, ops: &Value) -> Result<(), String> {
        let parsed: Vec<Op> =
            serde_json::from_value(ops.clone()).map_err(|e| format!("invalid render ops: {e}"))?;
        self.apply(&parsed);
        Ok(())
    }

    pub fn apply(&mut self, ops: &[Op]) {
        for op in ops {
            match op {
                Op::Create { id, tag, props } => {
                    if *id == ROOT_ID {
                        continue;
                    }
                    self.nodes.insert(
                        *id,
                        TreeNode::Element(ElementNode {
                            id: *id,
                            tag: tag.clone(),
                            props: props.clone().unwrap_or_default(),
                            children: Vec::new(),
                        }),
                    );
                }
                Op::CreateText { id, text } => {
                    if *id == ROOT_ID {
                        continue;
                    }
                    self.nodes.insert(
                        *id,
                        TreeNode::Text(TextNode {
                            id: *id,
                            text: text.clone(),
                        }),
                    );
                }
                Op::UpdateProps { id, props } => {
                    if let Some(TreeNode::Element(el)) = self.nodes.get_mut(id) {
                        el.props = props.clone().unwrap_or_default();
                    }
                }
                Op::UpdateText { id, text } => {
                    if let Some(TreeNode::Text(t)) = self.nodes.get_mut(id) {
                        t.text = text.clone();
                    }
                }
                Op::Append { parent, child } => {
                    if *child == ROOT_ID || self.would_cycle(*parent, *child) {
                        continue;
                    }
                    if !matches!(self.nodes.get(parent), Some(TreeNode::Element(_))) {
                        continue;
                    }
                    self.detach_from_previous_parent(*parent, *child);
                    if let Some(TreeNode::Element(el)) = self.nodes.get_mut(parent) {
                        if let Some(pos) = el.children.iter().position(|c| c == child) {
                            el.children.remove(pos);
                        }
                        el.children.push(*child);
                        self.adopt(*parent, *child);
                    }
                }
                Op::InsertBefore {
                    parent,
                    child,
                    before,
                } => {
                    if *child == ROOT_ID || self.would_cycle(*parent, *child) {
                        continue;
                    }
                    if !matches!(self.nodes.get(parent), Some(TreeNode::Element(_))) {
                        continue;
                    }
                    self.detach_from_previous_parent(*parent, *child);
                    if let Some(TreeNode::Element(el)) = self.nodes.get_mut(parent) {
                        if let Some(pos) = el.children.iter().position(|c| c == child) {
                            el.children.remove(pos);
                        }
                        if let Some(at) = el.children.iter().position(|c| c == before) {
                            el.children.insert(at, *child);
                        } else {
                            el.children.push(*child);
                        }
                        self.adopt(*parent, *child);
                    }
                }
                Op::Remove { parent, child } => {
                    if let Some(TreeNode::Element(el)) = self.nodes.get_mut(parent) {
                        if let Some(pos) = el.children.iter().position(|c| c == child) {
                            el.children.remove(pos);
                        }
                        self.disown(*parent, *child);
                    }
                }
                Op::Clear { id } => {
                    let existing: Vec<NodeId> = match self.nodes.get_mut(id) {
                        Some(TreeNode::Element(el)) => std::mem::take(&mut el.children),
                        _ => Vec::new(),
                    };
                    for child in existing {
                        self.disown(*id, child);
                    }
                }
            }
        }
        self.sweep();
    }

    fn would_cycle(&self, parent: NodeId, child: NodeId) -> bool {
        if parent == child {
            return true;
        }
        let mut cur = parent;
        let mut hops = 0usize;
        while let Some(&p) = self.parents.get(&cur) {
            if p == child {
                return true;
            }
            cur = p;
            hops += 1;
            if hops > self.nodes.len() {
                return true;
            }
        }
        false
    }

    fn detach_from_previous_parent(&mut self, new_parent: NodeId, child: NodeId) {
        if let Some(&old_parent) = self.parents.get(&child) {
            if old_parent != new_parent {
                if let Some(TreeNode::Element(el)) = self.nodes.get_mut(&old_parent) {
                    if let Some(pos) = el.children.iter().position(|c| *c == child) {
                        el.children.remove(pos);
                    }
                }
            }
        }
    }

    fn adopt(&mut self, parent: NodeId, child: NodeId) {
        self.parents.insert(child, parent);
        self.detached.remove(&child);
    }

    fn disown(&mut self, parent: NodeId, child: NodeId) {
        if self.parents.get(&child) == Some(&parent) {
            self.parents.remove(&child);
        }
        self.detached.insert(child);
    }

    fn sweep(&mut self) {
        if self.detached.is_empty() {
            return;
        }
        let candidates: Vec<NodeId> = self.detached.drain().collect();
        for id in candidates {
            if self.parents.contains_key(&id) {
                continue;
            }
            self.drop_subtree(id);
        }
    }

    fn drop_subtree(&mut self, id: NodeId) {
        let Some(node) = self.nodes.remove(&id) else {
            return;
        };
        let TreeNode::Element(el) = node else {
            return;
        };
        for child in el.children {
            if self.parents.get(&child) != Some(&id) {
                continue;
            }
            self.parents.remove(&child);
            self.drop_subtree(child);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootKind {
    List,
    Grid,
    Detail,
    Form,
    Unknown(String),
}

pub fn root_kind(node: &ElementNode) -> RootKind {
    match node.tag.as_str() {
        "List" => RootKind::List,
        "Grid" => RootKind::Grid,
        "Detail" => RootKind::Detail,
        "Form" => RootKind::Form,
        other => RootKind::Unknown(other.to_string()),
    }
}

pub fn prop_str(node: &ElementNode, key: &str) -> String {
    match node.props.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Object(map)) => map
            .get("value")
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

pub fn prop_bool(node: &ElementNode, key: &str) -> bool {
    node.props.get(key).and_then(Value::as_bool).unwrap_or(false)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchProps {
    pub filtering: bool,
    pub throttle: bool,
    pub loading: bool,
    pub on_change: Option<String>,
    pub placeholder: String,
}

pub fn search_props(node: Option<&ElementNode>) -> SearchProps {
    let Some(node) = node else {
        return SearchProps::default();
    };
    let on_change = handler_ref(node.props.get("onSearchTextChange"));
    let filtering = match node.props.get("filtering") {
        None | Some(Value::Null) => on_change.is_none(),
        Some(Value::Bool(b)) => *b,
        Some(Value::Object(_)) => true,
        Some(_) => false,
    };
    SearchProps {
        filtering,
        throttle: prop_bool(node, "throttle"),
        loading: prop_bool(node, "isLoading"),
        on_change,
        placeholder: prop_str(node, "searchBarPlaceholder"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatRow {
    Section(NodeId),
    Item { id: NodeId, index: usize },
}

fn collect_words(value: Option<&Value>, out: &mut Vec<String>) {
    let Some(value) = value else {
        return;
    };
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => {
            for item in items {
                collect_words(Some(item), out);
            }
        }
        Value::Object(map) => collect_words(map.get("value"), out),
        _ => {}
    }
}

pub fn matches_item(node: &ElementNode, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let wanted = needle.to_lowercase();
    let mut haystack = Vec::new();
    collect_words(node.props.get("title"), &mut haystack);
    collect_words(node.props.get("subtitle"), &mut haystack);
    collect_words(node.props.get("keywords"), &mut haystack);
    haystack
        .iter()
        .any(|word| word.to_lowercase().contains(&wanted))
}

pub fn rows_of(tree: &ViewTree, node: &ElementNode, narrow: &str) -> Vec<FlatRow> {
    let (item_tag, section_tag) = if node.tag == "Grid" {
        ("Grid.Item", "Grid.Section")
    } else {
        ("List.Item", "List.Section")
    };
    let mut out = Vec::new();
    let mut index = 0usize;

    for child in tree.element_children(node) {
        if child.tag == section_tag {
            let kept: Vec<&ElementNode> = tree
                .element_children(child)
                .into_iter()
                .filter(|one| one.tag == item_tag && matches_item(one, narrow))
                .collect();
            if kept.is_empty() {
                continue;
            }
            out.push(FlatRow::Section(child.id));
            for one in kept {
                out.push(FlatRow::Item { id: one.id, index });
                index += 1;
            }
        } else if child.tag == item_tag && matches_item(child, narrow) {
            out.push(FlatRow::Item {
                id: child.id,
                index,
            });
            index += 1;
        }
    }
    out
}

pub fn items_of(rows: &[FlatRow]) -> Vec<NodeId> {
    rows.iter()
        .filter_map(|r| match r {
            FlatRow::Item { id, .. } => Some(*id),
            FlatRow::Section(_) => None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtColor {
    Blue,
    Green,
    Red,
    Yellow,
    Orange,
    Magenta,
    Purple,
    PrimaryText,
    SecondaryText,
    Literal(String),
}

pub fn color_of(value: Option<&Value>, light: bool) -> Option<ExtColor> {
    let value = value?;
    if let Some(map) = value.as_object() {
        let picked = if light {
            map.get("light").or_else(|| map.get("dark"))
        } else {
            map.get("dark").or_else(|| map.get("light"))
        };
        return color_of(picked, light);
    }
    let s = value.as_str()?;
    match s {
        "raycast-blue" => Some(ExtColor::Blue),
        "raycast-green" => Some(ExtColor::Green),
        "raycast-red" => Some(ExtColor::Red),
        "raycast-yellow" => Some(ExtColor::Yellow),
        "raycast-orange" => Some(ExtColor::Orange),
        "raycast-magenta" => Some(ExtColor::Magenta),
        "raycast-purple" => Some(ExtColor::Purple),
        "raycast-primary-text" => Some(ExtColor::PrimaryText),
        "raycast-secondary-text" => Some(ExtColor::SecondaryText),
        _ => parse_literal_color(s).map(ExtColor::Literal),
    }
}

fn parse_literal_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(trimmed.to_string());
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with("rgb(") || lower.starts_with("rgba(")) && trimmed.ends_with(')') {
        return Some(trimmed.to_string());
    }
    None
}

pub fn parse_literal_rgba(raw: &str) -> Option<(u8, u8, u8, u8)> {
    let trimmed = raw.trim();
    if trimmed.starts_with('#') {
        return parse_hex_rgba(trimmed);
    }
    let lower = trimmed.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let parse_chan = |s: &str| -> Option<u8> {
        let v: f32 = s.parse().ok()?;
        Some(v.round().clamp(0.0, 255.0) as u8)
    };
    let r = parse_chan(parts[0])?;
    let g = parse_chan(parts[1])?;
    let b = parse_chan(parts[2])?;
    let a = if let Some(alpha_s) = parts.get(3) {
        let af: f32 = alpha_s.parse().ok()?;
        (af.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        255
    };
    Some((r, g, b, a))
}

pub fn parse_hex_rgba(raw: &str) -> Option<(u8, u8, u8, u8)> {
    let hex = raw.trim().strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some((r, g, b, 255))
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some((r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b, 255))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some((r, g, b, a))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IconMask {
    #[default]
    None,
    Circle,
    RoundedRectangle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtIconKind {
    Image(String),
    Asset(String),
    Glyph(String),
    Mark(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtIcon {
    pub kind: ExtIconKind,
    pub tint: Option<ExtColor>,
    pub mask: IconMask,
    pub fallback: Option<Box<ExtIcon>>,
}

fn drawable_url(src: &str) -> bool {
    let lower = src.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("data:")
}

fn asset_like(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if value.starts_with('/') || value.starts_with('\\') {
        return false;
    }
    if value.contains('/') || value.contains('\\') {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp", ".ico", ".bmp",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub fn sanitize_svg_data_uri(src: &str) -> String {
    let lower = src.to_ascii_lowercase();
    if !lower.starts_with("data:image/svg+xml") {
        return src.to_string();
    }
    let Some(comma) = src.find(',') else {
        return src.to_string();
    };
    let head = &lower[..comma];
    if head.contains(";base64") {
        return src.to_string();
    }
    format!("{}{}", &src[..=comma], src[comma + 1..].replace('#', "%23"))
}

pub fn icon_of(value: Option<&Value>, light: bool) -> Option<ExtIcon> {
    icon_of_inner(value?, None, IconMask::None, light, 0)
}

fn icon_of_inner(
    value: &Value,
    tint: Option<ExtColor>,
    mask: IconMask,
    light: bool,
    depth: u8,
) -> Option<ExtIcon> {
    if depth > 4 {
        return None;
    }
    if let Some(s) = value.as_str() {
        if s.is_empty() {
            return None;
        }
        let kind = if drawable_url(s) {
            ExtIconKind::Image(sanitize_svg_data_uri(s))
        } else if is_glyph(s) {
            ExtIconKind::Glyph(s.to_string())
        } else if asset_like(s) {
            ExtIconKind::Asset(s.to_string())
        } else {
            ExtIconKind::Mark(s.to_string())
        };
        return Some(ExtIcon {
            kind,
            tint,
            mask,
            fallback: None,
        });
    }
    let map = value.as_object()?;
    if let Some(source) = map.get("source") {
        let next_tint = color_of(map.get("tintColor"), light).or(tint);
        let next_mask = match map.get("mask").and_then(Value::as_str) {
            Some("circle") => IconMask::Circle,
            Some("roundedRectangle") => IconMask::RoundedRectangle,
            _ => mask,
        };
        let mut icon = icon_of_inner(source, next_tint.clone(), next_mask, light, depth + 1)?;
        if depth == 0 {
            if let Some(fb_val) = map.get("fallback") {
                if let Some(fb) = icon_of_inner(fb_val, next_tint, next_mask, light, depth + 1) {
                    icon.fallback = Some(Box::new(fb));
                }
            }
        }
        return Some(icon);
    }
    if map.contains_key("dark") || map.contains_key("light") {
        let picked = if light {
            map.get("light").or_else(|| map.get("dark"))
        } else {
            map.get("dark").or_else(|| map.get("light"))
        }?;
        return icon_of_inner(picked, tint, mask, light, depth + 1);
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridContent {
    Image {
        source: String,
        fallback: Option<Box<ExtIcon>>,
    },
    Icon(ExtIcon),
    Swatch(ExtColor),
    Letters(String),
}

pub fn grid_content_of(content: Option<&Value>, title: &str, light: bool) -> GridContent {
    let letters = || {
        let s: String = title.trim().chars().take(2).collect();
        GridContent::Letters(if s.is_empty() { "?".to_string() } else { s })
    };
    let Some(content) = content else {
        return letters();
    };
    if let Some(map) = content.as_object() {
        if let Some(inner) = map.get("value") {
            return grid_content_of(Some(inner), title, light);
        }
        if let Some(raw_color) = map.get("color") {
            if let Some(c) = color_of(Some(raw_color), light) {
                return GridContent::Swatch(c);
            }
            return letters();
        }
    }
    match icon_of(Some(content), light) {
        Some(ExtIcon {
            kind: ExtIconKind::Image(source),
            fallback,
            ..
        }) => GridContent::Image { source, fallback },
        Some(icon) => GridContent::Icon(icon),
        None => letters(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accessory {
    pub text: Option<String>,
    pub tag: Option<String>,
    pub tint: Option<ExtColor>,
    pub icon: Option<ExtIcon>,
    pub tooltip: Option<String>,
}

fn label_of(value: Option<&Value>, light: bool) -> (Option<String>, Option<ExtColor>) {
    let Some(value) = value else {
        return (None, None);
    };
    match value {
        Value::String(s) if !s.is_empty() => (Some(s.clone()), None),
        Value::Number(n) => (Some(n.to_string()), None),
        Value::Object(map) => {
            if let Some(inner) = map.get("value") {
                let (text, inner_tint) = label_of(Some(inner), light);
                let tint = color_of(map.get("color"), light).or(inner_tint);
                (text, tint)
            } else {
                (None, None)
            }
        }
        _ => (None, None),
    }
}

pub fn accessories_of(node: &ElementNode, light: bool) -> Vec<Accessory> {
    let Some(entries) = node.props.get("accessories").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let Some(map) = entry.as_object() else {
            continue;
        };
        let (text, text_tint) = label_of(map.get("text"), light);
        let (tag, tag_tint) = label_of(map.get("tag"), light);
        let (date, date_tint) = label_of(map.get("date"), light);
        let icon = icon_of(map.get("icon"), light);
        let tooltip = map
            .get("tooltip")
            .and_then(Value::as_str)
            .map(str::to_string);
        if text.is_none() && tag.is_none() && date.is_none() && icon.is_none() {
            continue;
        }
        out.push(Accessory {
            text: text.or(date),
            tag,
            tint: tag_tint.or(text_tint).or(date_tint),
            icon,
            tooltip,
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyView {
    pub headline: String,
    pub hint: String,
    pub icon: Option<ExtIcon>,
}

pub fn empty_view_node_of<'a>(tree: &'a ViewTree, node: &ElementNode) -> Option<&'a ElementNode> {
    let tag = if node.tag == "Grid" {
        "Grid.EmptyView"
    } else {
        "List.EmptyView"
    };
    tree.element_children(node)
        .into_iter()
        .find(|child| child.tag == tag)
}

pub fn empty_view_of(tree: &ViewTree, node: &ElementNode, light: bool) -> Option<EmptyView> {
    let view = empty_view_node_of(tree, node)?;
    Some(EmptyView {
        headline: prop_str(view, "title"),
        hint: prop_str(view, "description"),
        icon: icon_of(view.props.get("icon"), light),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaTag {
    pub text: String,
    pub tint: Option<ExtColor>,
    pub icon: Option<ExtIcon>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaRow {
    Label {
        title: String,
        text: String,
        icon: Option<ExtIcon>,
        tint: Option<ExtColor>,
    },
    Link {
        title: String,
        text: String,
        url: String,
    },
    Tags {
        title: String,
        tags: Vec<MetaTag>,
    },
    Separator,
}

pub fn metadata_of(tree: &ViewTree, panel: &ElementNode, light: bool) -> Vec<MetaRow> {
    let mut out = Vec::new();
    for child in tree.element_children(panel) {
        let kind = child.tag.rsplit('.').next().unwrap_or("");
        let title = prop_str(child, "title");
        match kind {
            "Separator" => out.push(MetaRow::Separator),
            "Link" => {
                let target = prop_str(child, "target");
                let text = prop_str(child, "text");
                out.push(MetaRow::Link {
                    title,
                    text: if text.is_empty() { target.clone() } else { text },
                    url: target,
                });
            }
            "TagList" => {
                let tags = tree
                    .element_children(child)
                    .into_iter()
                    .map(|item| {
                        let text = prop_str(item, "text");
                        let text = if text.is_empty() {
                            tree.text(item)
                        } else {
                            text
                        };
                        MetaTag {
                            text,
                            tint: color_of(item.props.get("color"), light),
                            icon: icon_of(item.props.get("icon"), light),
                        }
                    })
                    .collect();
                out.push(MetaRow::Tags { title, tags });
            }
            "Label" => {
                let (text_val, text_tint) = label_of(child.props.get("text"), light);
                out.push(MetaRow::Label {
                    title,
                    text: text_val.unwrap_or_default(),
                    icon: icon_of(child.props.get("icon"), light),
                    tint: text_tint,
                });
            }
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropdownOption {
    pub value: String,
    pub title: String,
    pub section: Option<String>,
    pub icon: Option<ExtIcon>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropdownSpec {
    pub id: NodeId,
    pub name: Option<String>,
    pub store_value: bool,
    pub tooltip: String,
    pub on_change: Option<String>,
    pub value: Option<String>,
    pub initial: Option<String>,
    pub options: Vec<DropdownOption>,
}

pub fn dropdown_of(tree: &ViewTree, node: &ElementNode, light: bool) -> Option<DropdownSpec> {
    if !matches!(node.tag.as_str(), "List" | "Grid") {
        return None;
    }
    let picker = tree.slot(node, "searchBarAccessory")?;
    if !matches!(picker.tag.as_str(), "List.Dropdown" | "Grid.Dropdown") {
        return None;
    }
    let mut options = Vec::new();
    let mut visited = HashSet::new();
    collect_dropdown_options(tree, picker, None, light, &mut options, &mut visited, 0);
    let name = prop_str(picker, "id");
    let tooltip = prop_str(picker, "tooltip");
    let placeholder = prop_str(picker, "placeholder");
    Some(DropdownSpec {
        id: picker.id,
        name: (!name.is_empty()).then_some(name),
        store_value: prop_bool(picker, "storeValue"),
        tooltip: if tooltip.is_empty() {
            placeholder
        } else {
            tooltip
        },
        on_change: handler_ref(picker.props.get("onChange")),
        value: picker
            .props
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        initial: picker
            .props
            .get("defaultValue")
            .and_then(Value::as_str)
            .map(str::to_string),
        options,
    })
}

fn collect_dropdown_options(
    tree: &ViewTree,
    parent: &ElementNode,
    section: Option<&str>,
    light: bool,
    out: &mut Vec<DropdownOption>,
    visited: &mut HashSet<NodeId>,
    depth: usize,
) {
    if depth >= 64 || !visited.insert(parent.id) {
        return;
    }
    for child in tree.element_children(parent) {
        if child.tag.ends_with(".Section") {
            let title = prop_str(child, "title");
            let next_sec = if title.is_empty() {
                section.map(str::to_string)
            } else {
                Some(title)
            };
            collect_dropdown_options(
                tree,
                child,
                next_sec.as_deref(),
                light,
                out,
                visited,
                depth + 1,
            );
            continue;
        }
        if !child.tag.ends_with(".Item") {
            continue;
        }
        let value = prop_str(child, "value");
        let title = prop_str(child, "title");
        out.push(DropdownOption {
            title: if title.is_empty() {
                value.clone()
            } else {
                title
            },
            value,
            section: section.map(str::to_string),
            icon: icon_of(child.props.get("icon"), light),
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginationSpec {
    pub has_more: bool,
    pub page_size: usize,
    pub on_load_more: Option<String>,
}

pub fn pagination_of(node: &ElementNode) -> Option<PaginationSpec> {
    let map = node.props.get("pagination")?.as_object()?;
    Some(PaginationSpec {
        has_more: map
            .get("hasMore")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        page_size: map
            .get("pageSize")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        on_load_more: handler_ref(map.get("onLoadMore")),
    })
}

pub fn shows_detail(node: &ElementNode) -> bool {
    prop_bool(node, "isShowingDetail")
}

pub fn detail_of<'a>(tree: &'a ViewTree, item: &ElementNode) -> Option<&'a ElementNode> {
    let slot = tree.slot(item, "detail")?;
    (slot.tag == "List.Item.Detail").then_some(slot)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtShortcut {
    pub modifiers: Vec<String>,
    pub key: String,
}

#[derive(Debug, Clone)]
pub struct ActionEntry {
    pub id: i64,
    pub title: String,
    pub handler: Option<String>,
    pub section: Option<String>,
    pub destructive: bool,
    pub shortcut: Option<ExtShortcut>,
    pub tag: String,
    pub props: Map<String, Value>,
    pub submenu: Vec<ActionEntry>,
}

impl ActionEntry {
    pub fn is_runnable(&self) -> bool {
        !self.submenu.is_empty()
            || self.handler.is_some()
            || BUILTIN_ACTIONS.contains(&self.tag.as_str())
            || self.tag == "Action.SubmitForm"
    }

    pub fn icon(&self, light: bool) -> Option<ExtIcon> {
        icon_of(self.props.get("icon"), light)
    }
}

fn read_shortcut(value: Option<&Value>) -> Option<ExtShortcut> {
    let map = value?.as_object()?;
    let key = map.get("key")?.as_str()?.to_string();
    if key.is_empty() {
        return None;
    }
    let modifiers = map
        .get("modifiers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(ExtShortcut { modifiers, key })
}

fn fallback_action_title(tag: &str) -> String {
    let stripped = tag.strip_prefix("Action.").unwrap_or(tag);
    if stripped.is_empty() || stripped == "Action" {
        return "Action".to_string();
    }
    let mut out = String::new();
    let mut prev_lower = false;
    for ch in stripped.chars() {
        if prev_lower && ch.is_ascii_uppercase() {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase();
    }
    out
}

pub fn collect_actions(tree: &ViewTree, node: &ElementNode) -> Vec<ActionEntry> {
    let Some(panel) = tree.slot(node, "actions") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    walk_actions(tree, panel, None, &mut out, &mut visited, 0);
    out
}

fn walk_actions(
    tree: &ViewTree,
    parent: &ElementNode,
    section: Option<&str>,
    out: &mut Vec<ActionEntry>,
    visited: &mut HashSet<NodeId>,
    depth: usize,
) {
    if depth >= 64 || !visited.insert(parent.id) {
        return;
    }
    for child in tree.element_children(parent) {
        if child.tag == "ActionPanel.Submenu" {
            let mut sub = Vec::new();
            walk_actions(tree, child, None, &mut sub, visited, depth + 1);
            if !sub.is_empty() {
                let title = prop_str(child, "title");
                out.push(ActionEntry {
                    id: child.id as i64,
                    title: if title.is_empty() {
                        "More Actions".to_string()
                    } else {
                        title
                    },
                    handler: None,
                    section: section.map(str::to_string),
                    destructive: false,
                    shortcut: read_shortcut(child.props.get("shortcut")),
                    tag: child.tag.clone(),
                    props: child.props.clone(),
                    submenu: sub,
                });
            }
            continue;
        }
        if matches!(child.tag.as_str(), "ActionPanel" | "ActionPanel.Section") {
            let title = prop_str(child, "title");
            let next_sec = if title.is_empty() {
                section.map(str::to_string)
            } else {
                Some(title)
            };
            walk_actions(tree, child, next_sec.as_deref(), out, visited, depth + 1);
            continue;
        }
        if !child.tag.starts_with("Action") {
            continue;
        }
        let handler = match child.tag.as_str() {
            "Action.CopyToClipboard" => handler_ref(child.props.get("onCopy")),
            "Action.Paste" => handler_ref(child.props.get("onPaste")),
            "Action.OpenInBrowser" | "Action.Open" => handler_ref(child.props.get("onOpen")),
            "Action.ShowInFinder" => handler_ref(child.props.get("onShow")),
            "Action.Trash" => handler_ref(child.props.get("onTrash")),
            _ => None,
        }
        .or_else(|| handler_ref(child.props.get("onAction")))
        .or_else(|| handler_ref(child.props.get("onSubmit")));
        let title = prop_str(child, "title");
        let title = if title.is_empty() {
            fallback_action_title(&child.tag)
        } else {
            title
        };
        let destructive = child
            .props
            .get("style")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("destructive"));
        out.push(ActionEntry {
            id: child.id as i64,
            title,
            handler,
            section: section.map(str::to_string),
            destructive,
            shortcut: read_shortcut(child.props.get("shortcut")),
            tag: child.tag.clone(),
            props: child.props.clone(),
            submenu: Vec::new(),
        });
    }
}

pub fn toast_actions(actions: &Value) -> Vec<ActionEntry> {
    let Some(arr) = actions.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let Some(map) = item.as_object() else {
            continue;
        };
        let Some(title) = map.get("title").and_then(Value::as_str) else {
            continue;
        };
        let Some(handler) = map.get("handler").and_then(Value::as_str) else {
            continue;
        };
        out.push(ActionEntry {
            id: -1 - idx as i64,
            title: title.to_string(),
            handler: Some(handler.to_string()),
            section: None,
            destructive: false,
            shortcut: read_shortcut(map.get("shortcut")),
            tag: "Toast.Action".to_string(),
            props: Map::new(),
            submenu: Vec::new(),
        });
    }
    out
}

pub fn shortcut_keys(shortcut: &ExtShortcut) -> Vec<String> {
    let mut keys: Vec<String> = shortcut
        .modifiers
        .iter()
        .map(|m| match m.to_ascii_lowercase().as_str() {
            "cmd" | "ctrl" | "cmdorctrl" => "Ctrl".to_string(),
            "opt" | "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            other => other.to_string(),
        })
        .collect();
    let key = match shortcut.key.as_str() {
        "arrowUp" => "↑".to_string(),
        "arrowDown" => "↓".to_string(),
        "arrowLeft" => "←".to_string(),
        "arrowRight" => "→".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "delete" => "Del".to_string(),
        "backspace" => "Backspace".to_string(),
        "escape" => "Esc".to_string(),
        "space" => "Space".to_string(),
        "tab" => "Tab".to_string(),
        other => other.to_ascii_uppercase(),
    };
    keys.push(key);
    keys
}

fn normalize_key_name(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "return" | "enter" => "enter".to_string(),
        "esc" | "escape" => "escape".to_string(),
        "space" | " " => "space".to_string(),
        "del" | "delete" => "delete".to_string(),
        "arrowup" | "up" => "up".to_string(),
        "arrowdown" | "down" => "down".to_string(),
        "arrowleft" | "left" => "left".to_string(),
        "arrowright" | "right" => "right".to_string(),
        other => other.to_string(),
    }
}

pub fn matches_shortcut(shortcut: &ExtShortcut, input: &KeyInput) -> bool {
    let mut want_ctrl = false;
    let mut want_alt = false;
    let mut want_shift = false;
    for m in &shortcut.modifiers {
        match m.to_ascii_lowercase().as_str() {
            "cmd" | "ctrl" | "cmdorctrl" => want_ctrl = true,
            "opt" | "alt" => want_alt = true,
            "shift" => want_shift = true,
            _ => {}
        }
    }
    if want_ctrl != (input.ctrl || input.meta) || want_alt != input.alt || want_shift != input.shift
    {
        return false;
    }
    normalize_key_name(&input.key) == normalize_key_name(&shortcut.key)
}

pub fn action_for(input: &KeyInput, actions: &[ActionEntry]) -> Option<usize> {
    actions.iter().position(|action| {
        action
            .shortcut
            .as_ref()
            .is_some_and(|sc| matches_shortcut(sc, input))
    })
}

pub fn find_action_for<'a>(input: &KeyInput, actions: &'a [ActionEntry]) -> Option<&'a ActionEntry> {
    for action in actions {
        if action
            .shortcut
            .as_ref()
            .is_some_and(|sc| matches_shortcut(sc, input))
        {
            return Some(action);
        }
        if !action.submenu.is_empty() {
            if let Some(found) = find_action_for(input, &action.submenu) {
                return Some(found);
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormOption {
    pub value: String,
    pub title: String,
    pub section: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormFieldKind {
    TextField {
        placeholder: String,
    },
    PasswordField {
        placeholder: String,
    },
    TextArea {
        placeholder: String,
    },
    Checkbox {
        label: String,
    },
    Dropdown {
        options: Vec<FormOption>,
    },
    TagPicker {
        options: Vec<FormOption>,
    },
    FilePicker {
        can_choose_files: bool,
        can_choose_directories: bool,
        allow_multiple: bool,
    },
    DatePicker {
        include_time: bool,
    },
    Description {
        text: String,
    },
    Separator,
    LinkAccessory {
        text: String,
        target: String,
    },
}

#[derive(Debug, Clone)]
pub struct FormField {
    pub node_id: NodeId,
    pub key: String,
    pub explicit_id: Option<String>,
    pub title: String,
    pub info: Option<String>,
    pub error: Option<String>,
    pub store_value: bool,
    pub value: Option<Value>,
    pub default_value: Option<Value>,
    pub on_change: Option<String>,
    pub on_blur: Option<String>,
    pub kind: FormFieldKind,
}

pub fn form_link_accessory_of(tree: &ViewTree, form: &ElementNode) -> Option<(String, String)> {
    if form.tag != "Form" {
        return None;
    }
    if let Some(acc) = tree.slot(form, "searchBarAccessory") {
        if acc.tag == "Form.LinkAccessory" {
            let text = prop_str(acc, "text");
            let target = prop_str(acc, "target");
            if !target.is_empty() {
                return Some((text, target));
            }
        }
    }
    for child in tree.element_children(form) {
        if child.tag == "Form.LinkAccessory" {
            let text = prop_str(child, "text");
            let target = prop_str(child, "target");
            if !target.is_empty() {
                return Some((text, target));
            }
        }
    }
    None
}

pub fn form_fields_of(tree: &ViewTree, form: &ElementNode) -> Vec<FormField> {
    let mut out = Vec::new();
    for child in tree.element_children(form) {
        let explicit = prop_str(child, "id");
        let explicit_id = (!explicit.is_empty()).then_some(explicit.clone());
        let key = if explicit.is_empty() {
            format!("field-{}", child.id)
        } else {
            explicit
        };
        let title = prop_str(child, "title");
        let info_s = prop_str(child, "info");
        let info = (!info_s.is_empty()).then_some(info_s);
        let err_s = prop_str(child, "error");
        let error = (!err_s.is_empty()).then_some(err_s);
        let store_value = prop_bool(child, "storeValue");
        let value = child.props.get("value").filter(|v| !v.is_null()).cloned();
        let default_value = child.props.get("defaultValue").cloned();
        let on_change = handler_ref(child.props.get("onChange"));
        let on_blur = handler_ref(child.props.get("onBlur"));

        let kind = match child.tag.as_str() {
            "Form.TextField" => FormFieldKind::TextField {
                placeholder: prop_str(child, "placeholder"),
            },
            "Form.PasswordField" => FormFieldKind::PasswordField {
                placeholder: prop_str(child, "placeholder"),
            },
            "Form.TextArea" => FormFieldKind::TextArea {
                placeholder: prop_str(child, "placeholder"),
            },
            "Form.Checkbox" => FormFieldKind::Checkbox {
                label: prop_str(child, "label"),
            },
            "Form.Dropdown" => {
                let mut options = Vec::new();
                let mut visited = HashSet::new();
                collect_form_options(tree, child, None, &mut options, &mut visited, 0);
                FormFieldKind::Dropdown { options }
            }
            "Form.TagPicker" => {
                let options = tree
                    .element_children(child)
                    .into_iter()
                    .filter(|c| c.tag == "Form.TagPicker.Item")
                    .map(|c| {
                        let value = prop_str(c, "value");
                        let t = prop_str(c, "title");
                        FormOption {
                            title: if t.is_empty() { value.clone() } else { t },
                            value,
                            section: None,
                        }
                    })
                    .collect();
                FormFieldKind::TagPicker { options }
            }
            "Form.FilePicker" => FormFieldKind::FilePicker {
                can_choose_files: child
                    .props
                    .get("canChooseFiles")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                can_choose_directories: prop_bool(child, "canChooseDirectories"),
                allow_multiple: child
                    .props
                    .get("allowMultipleSelection")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            },
            "Form.DatePicker" => FormFieldKind::DatePicker {
                include_time: child
                    .props
                    .get("type")
                    .and_then(Value::as_str)
                    != Some("date"),
            },
            "Form.Description" => FormFieldKind::Description {
                text: prop_str(child, "text"),
            },
            "Form.Separator" => FormFieldKind::Separator,
            "Form.LinkAccessory" => FormFieldKind::LinkAccessory {
                text: prop_str(child, "text"),
                target: prop_str(child, "target"),
            },
            _ => continue,
        };

        out.push(FormField {
            node_id: child.id,
            key,
            explicit_id,
            title,
            info,
            error,
            store_value,
            value,
            default_value,
            on_change,
            on_blur,
            kind,
        });
    }
    out
}

fn collect_form_options(
    tree: &ViewTree,
    parent: &ElementNode,
    section: Option<&str>,
    out: &mut Vec<FormOption>,
    visited: &mut HashSet<NodeId>,
    depth: usize,
) {
    if depth >= 64 || !visited.insert(parent.id) {
        return;
    }
    for child in tree.element_children(parent) {
        if child.tag == "Form.Dropdown.Section" {
            let title = prop_str(child, "title");
            let next_sec = if title.is_empty() {
                section.map(str::to_string)
            } else {
                Some(title)
            };
            collect_form_options(tree, child, next_sec.as_deref(), out, visited, depth + 1);
        } else if child.tag == "Form.Dropdown.Item" {
            let value = prop_str(child, "value");
            let title = prop_str(child, "title");
            out.push(FormOption {
                title: if title.is_empty() {
                    value.clone()
                } else {
                    title
                },
                value,
                section: section.map(str::to_string),
            });
        }
    }
}

pub fn seed_form_values(
    fields: &[FormField],
    stored: &Map<String, Value>,
    values: &mut Map<String, Value>,
    synced_controlled: &mut HashMap<String, Value>,
) -> HashSet<String> {
    let mut controlled_changed = HashSet::new();
    for field in fields {
        if let Some(controlled) = field.value.as_ref() {
            if synced_controlled.get(&field.key) != Some(controlled) {
                synced_controlled.insert(field.key.clone(), controlled.clone());
                values.insert(field.key.clone(), controlled.clone());
                controlled_changed.insert(field.key.clone());
            } else if !values.contains_key(&field.key) {
                values.insert(field.key.clone(), controlled.clone());
            }
            continue;
        }
        synced_controlled.remove(&field.key);
        if let Some(existing) = values.get(&field.key) {
            if let FormFieldKind::Dropdown { options } = &field.kind {
                if existing.as_str() == Some("") {
                    if let Some(first) = options.first() {
                        values.insert(field.key.clone(), Value::String(first.value.clone()));
                    }
                }
            }
            continue;
        }
        let opening: Option<&Value> = if field.store_value {
            field
                .explicit_id
                .as_deref()
                .and_then(|id| stored.get(id))
                .or(field.default_value.as_ref())
        } else {
            field.default_value.as_ref()
        };
        let initial = match &field.kind {
            FormFieldKind::Checkbox { .. } => {
                Value::Bool(opening.and_then(Value::as_bool).unwrap_or(false))
            }
            FormFieldKind::DatePicker { .. }
            | FormFieldKind::TextField { .. }
            | FormFieldKind::PasswordField { .. }
            | FormFieldKind::TextArea { .. } => Value::String(
                opening
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
            FormFieldKind::TagPicker { .. } | FormFieldKind::FilePicker { .. } => {
                match opening.and_then(Value::as_array) {
                    Some(arr) => Value::Array(arr.clone()),
                    None => Value::Array(Vec::new()),
                }
            }
            FormFieldKind::Dropdown { options } => {
                let val = opening
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| options.first().map(|o| o.value.clone()))
                    .unwrap_or_default();
                Value::String(val)
            }
            FormFieldKind::Description { .. }
            | FormFieldKind::Separator
            | FormFieldKind::LinkAccessory { .. } => continue,
        };
        values.insert(field.key.clone(), initial);
    }
    controlled_changed
}

pub fn grid_columns(node: &ElementNode) -> usize {
    node.props
        .get("columns")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 8))
        .unwrap_or(5)
}

pub fn grid_aspect_ratio(node: &ElementNode) -> f32 {
    match node.props.get("aspectRatio").and_then(Value::as_str) {
        Some("3/2") => 1.5,
        Some("2/3") => 2.0 / 3.0,
        Some("4/3") => 4.0 / 3.0,
        Some("3/4") => 0.75,
        Some("16/9") => 16.0 / 9.0,
        Some("9/16") => 9.0 / 16.0,
        _ => 1.0,
    }
}

pub fn grid_inset_px(node: &ElementNode) -> f32 {
    match node.props.get("inset").and_then(Value::as_str) {
        Some("small") => 8.0,
        Some("medium") => 14.0,
        Some("large") => 20.0,
        _ => 4.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn view_tree_applies_ops_survives_reorder_and_sweeps_orphans() {
        let mut tree = ViewTree::new();
        tree.apply_value(&json!([
            { "op": "create", "id": 1, "$t": "List", "props": {} },
            { "op": "create", "id": 2, "$t": "List.Item", "props": { "title": "First" } },
            { "op": "create", "id": 3, "$t": "List.Item", "props": { "title": "Second" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 1, "child": 3 }
        ]))
        .unwrap();
        assert_eq!(tree.len(), 4);
        assert_eq!(tree.top().unwrap().id, 1);

        tree.apply_value(&json!([
            { "op": "remove", "parent": 1, "child": 3 },
            { "op": "insertBefore", "parent": 1, "child": 3, "before": 2 },
            { "op": "remove", "parent": 1, "child": 2 }
        ]))
        .unwrap();
        assert_eq!(tree.len(), 3);
        assert!(tree.get(2).is_none());
        assert_eq!(tree.element_children(tree.top().unwrap())[0].id, 3);
    }

    #[test]
    fn search_props_and_rows_of_filter_sections_and_object_titles() {
        let mut tree = ViewTree::new();
        tree.apply_value(&json!([
            { "op": "create", "id": 1, "$t": "List", "props": { "searchBarPlaceholder": "Find" } },
            { "op": "create", "id": 2, "$t": "List.Section", "props": { "title": "Alpha" } },
            { "op": "create", "id": 3, "$t": "List.Item", "props": { "title": { "value": "Rust Book" }, "keywords": ["cargo"] } },
            { "op": "create", "id": 4, "$t": "List.Section", "props": { "title": "Empty" } },
            { "op": "create", "id": 5, "$t": "List.Item", "props": { "title": "Other" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 2, "child": 3 },
            { "op": "append", "parent": 1, "child": 4 },
            { "op": "append", "parent": 4, "child": 5 }
        ]))
        .unwrap();
        let top = tree.top().unwrap();
        let sp = search_props(Some(top));
        assert!(sp.filtering);
        assert_eq!(sp.placeholder, "Find");

        let rows = rows_of(&tree, top, "cargo");
        assert_eq!(
            rows,
            vec![FlatRow::Section(2), FlatRow::Item { id: 3, index: 0 }]
        );
    }

    #[test]
    fn icon_and_svg_data_uri_and_shortcuts_parse_faithfully() {
        let uri = sanitize_svg_data_uri("data:image/svg+xml,<svg fill=\"#DD7949\"/>");
        assert_eq!(uri, "data:image/svg+xml,<svg fill=\"%23DD7949\"/>");

        let icon = icon_of(
            Some(&json!({
                "source": { "dark": "icons/logo.png", "light": "icons/logo-light.png" },
                "tintColor": "raycast-blue",
                "mask": "circle"
            })),
            false,
        )
        .unwrap();
        assert_eq!(icon.kind, ExtIconKind::Asset("icons/logo.png".into()));
        assert_eq!(icon.tint, Some(ExtColor::Blue));
        assert_eq!(icon.mask, IconMask::Circle);

        let sc = ExtShortcut {
            modifiers: vec!["cmd".into(), "shift".into()],
            key: "return".into(),
        };
        let input = KeyInput {
            chord: "Ctrl+Shift+Enter".into(),
            key: "Enter".into(),
            produced: None,
            ctrl: true,
            alt: false,
            shift: true,
            meta: false,
            composing: false,
            dead: false,
            repeat: false,
            dom_key: "Enter".into(),
            base_chord: None,
        };
        assert!(matches_shortcut(&sc, &input));
    }

    #[test]
    fn form_seeding_respects_store_value_and_defaults() {
        let mut tree = ViewTree::new();
        tree.apply_value(&json!([
            { "op": "create", "id": 1, "$t": "Form", "props": {} },
            { "op": "create", "id": 2, "$t": "Form.TextField", "props": { "id": "repo", "title": "Repo", "storeValue": true, "defaultValue": "fallback" } },
            { "op": "create", "id": 3, "$t": "Form.Checkbox", "props": { "id": "draft", "label": "Draft", "defaultValue": true } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 1, "child": 3 }
        ]))
        .unwrap();
        let fields = form_fields_of(&tree, tree.top().unwrap());
        let mut stored = Map::new();
        stored.insert("repo".into(), json!("winters27/Sill"));
        let mut values = Map::new();
        let mut synced = HashMap::new();
        seed_form_values(&fields, &stored, &mut values, &mut synced);
        assert_eq!(values.get("repo"), Some(&json!("winters27/Sill")));
        assert_eq!(values.get("draft"), Some(&json!(true)));
    }

    #[test]
    fn view_tree_rejects_root_overwrite_and_cycles_without_overflow() {
        let mut tree = ViewTree::new();
        tree.apply_value(&json!([
            { "op": "create", "id": 0, "$t": "EvilRoot", "props": {} },
            { "op": "create", "id": 1, "$t": "List", "props": {} },
            { "op": "create", "id": 2, "$t": "$slot", "props": { "name": "actions" } },
            { "op": "create", "id": 3, "$t": "ActionPanel", "props": {} },
            { "op": "create", "id": 4, "$t": "ActionPanel.Section", "props": { "title": "Loop" } },
            { "op": "create", "id": 5, "$t": "Action", "props": { "title": "Safe" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 2, "child": 3 },
            { "op": "append", "parent": 3, "child": 4 },
            { "op": "append", "parent": 4, "child": 5 },
            { "op": "append", "parent": 4, "child": 3 },
            { "op": "append", "parent": 3, "child": 3 }
        ]))
        .unwrap();
        assert_eq!(tree.root().unwrap().tag, "$root");
        let actions = collect_actions(&tree, tree.top().unwrap());
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].title, "Safe");
    }

    #[test]
    fn controlled_form_field_does_not_overwrite_pending_local_edit() {
        let mut tree = ViewTree::new();
        tree.apply_value(&json!([
            { "op": "create", "id": 1, "$t": "Form", "props": {} },
            { "op": "create", "id": 2, "$t": "Form.TextField", "props": { "id": "title", "value": "Hello" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 }
        ]))
        .unwrap();
        let fields = form_fields_of(&tree, tree.top().unwrap());
        let mut values = Map::new();
        let mut synced = HashMap::new();
        let changed1 = seed_form_values(&fields, &Map::new(), &mut values, &mut synced);
        assert!(changed1.contains("title"));
        assert_eq!(values.get("title"), Some(&json!("Hello")));

        values.insert("title".into(), json!("Hello!"));
        let changed2 = seed_form_values(&fields, &Map::new(), &mut values, &mut synced);
        assert!(changed2.is_empty());
        assert_eq!(values.get("title"), Some(&json!("Hello!")));

        tree.apply_value(&json!([
            { "op": "updateProps", "id": 2, "props": { "id": "title", "value": "" } }
        ]))
        .unwrap();
        let fields2 = form_fields_of(&tree, tree.top().unwrap());
        let changed3 = seed_form_values(&fields2, &Map::new(), &mut values, &mut synced);
        assert!(changed3.contains("title"));
        assert_eq!(values.get("title"), Some(&json!("")));
    }

    #[test]
    fn parse_hex_rgba_rejects_non_ascii_without_panicking() {
        assert_eq!(parse_hex_rgba("#\u{2728}"), None);
        assert_eq!(parse_hex_rgba("#\u{1f680}"), None);
        assert_eq!(parse_hex_rgba("#\u{4e2d}\u{6587}"), None);
        assert_eq!(parse_literal_rgba("#\u{1f680}"), None);
        assert_eq!(parse_literal_rgba("#\u{4e2d}\u{6587}"), None);
        assert_eq!(parse_hex_rgba("#abc"), Some((0xaa, 0xbb, 0xcc, 0xff)));
    }
}
