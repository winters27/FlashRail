//! What each key is called and how it is told apart from another key of the same service: the
//! name the person gave it, else the end of the key, else where it is reached.

use std::collections::BTreeMap;

use super::{recognize, Service};
use crate::ai::provider::{Provider, KNOWN};

/// How a key is told apart from another key of its service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Qualifier {
    /// The name the person gave it: "Work".
    Named(String),
    /// The last four characters of the key: "x7Qa".
    Tail(String),
    /// The host of a key-less service's address: "ai.example.com".
    Host(String),
}

/// One key's names, as every surface shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyName {
    /// The card's and the picker group's title: the provider's own name, else the service's default.
    pub title: String,
    /// The name the person gave it, "" when it has none.
    pub label: String,
    /// Set only when another key of the same service is configured.
    pub qualifier: Option<Qualifier>,
    /// For a list with no mark: "Work (Google Gemini)", "Google Gemini (key ending x7Qa)", else the title.
    pub full: String,
    /// Inside a sentence: "Work", "your key ending x7Qa".
    pub mention: String,
    /// Drawn after a model: "Work", "key ending x7Qa", "ai.example.com"; "" without a qualifier.
    pub key: String,
}

/// The name a service's key is saved with: the preset's ("Google Gemini", "xAI Grok"), else the
/// service's own.
pub fn default_name(service: Service) -> String {
    service
        .preset_id()
        .and_then(|id| KNOWN.iter().find(|known| known.id == id))
        .map_or_else(|| service.name().to_string(), |known| known.name.to_string())
}

/// Whether the person gave this key a name of their own.
pub fn is_named(provider: &Provider) -> bool {
    let name = provider.name.trim();
    let service = Service::of(provider);
    !name.is_empty() && !name.eq_ignore_ascii_case(&default_name(service)) && !name.eq_ignore_ascii_case(service.name())
}

/// A key's title: its own name, else its service's default name.
pub fn title_of(provider: &Provider) -> String {
    let name = provider.name.trim();
    if name.is_empty() {
        default_name(Service::of(provider))
    } else {
        name.to_string()
    }
}

fn host_of(base_url: &str) -> String {
    let lower = base_url.trim();
    let rest = lower.split_once("://").map_or(lower, |(_, rest)| rest);
    rest.split('/').next().unwrap_or("").rsplit('@').next().unwrap_or("").to_string()
}

/// Whether `a` and `b` are two keys of one service that must be told apart.
pub fn are_siblings(a: &Provider, b: &Provider) -> bool {
    if a.id == b.id {
        return false;
    }
    let service = Service::of(a);
    if service != Service::of(b) {
        return false;
    }
    match service {
        Service::Custom => title_of(a).eq_ignore_ascii_case(&title_of(b)),
        Service::Local | Service::ClaudeCode => false,
        _ => true,
    }
}

fn qualifier_of(provider: &Provider, siblings: &[&Provider]) -> Option<Qualifier> {
    if siblings.is_empty() {
        return None;
    }
    let title = title_of(provider);
    let shared = siblings.iter().any(|sibling| title_of(sibling).eq_ignore_ascii_case(&title));
    if is_named(provider) && !shared {
        return Some(Qualifier::Named(provider.name.trim().to_string()));
    }
    let key = provider.api_key.trim();
    if key.is_empty() {
        Some(Qualifier::Host(host_of(&provider.base_url)))
    } else {
        Some(Qualifier::Tail(recognize::tail(key)))
    }
}

fn name_of(provider: &Provider, providers: &[Provider]) -> KeyName {
    let service = Service::of(provider);
    let siblings: Vec<&Provider> = providers.iter().filter(|other| are_siblings(provider, other)).collect();
    let qualifier = qualifier_of(provider, &siblings);
    let title = title_of(provider);
    let named = is_named(provider);
    let keyed = Service::KEYED.contains(&service);
    let full = match &qualifier {
        Some(Qualifier::Tail(tail)) if named && keyed => format!("{title} ({}, key ending {tail})", service.name()),
        _ if named && keyed => format!("{title} ({})", service.name()),
        Some(Qualifier::Tail(tail)) => format!("{title} (key ending {tail})"),
        Some(Qualifier::Host(host)) => format!("{title} ({host})"),
        _ => title.clone(),
    };
    let tail = recognize::tail(provider.api_key.trim());
    let mention = match &qualifier {
        Some(Qualifier::Named(name)) => name.clone(),
        Some(Qualifier::Tail(tail)) => format!("your key ending {tail}"),
        Some(Qualifier::Host(host)) => format!("your key at {host}"),
        _ if named => provider.name.trim().to_string(),
        _ if tail.is_empty() => title.clone(),
        _ => format!("your key ending {tail}"),
    };
    let key = match &qualifier {
        Some(Qualifier::Named(name)) => name.clone(),
        Some(Qualifier::Tail(tail)) => format!("key ending {tail}"),
        Some(Qualifier::Host(host)) => host.clone(),
        None => String::new(),
    };
    KeyName {
        label: if named { provider.name.trim().to_string() } else { String::new() },
        title,
        qualifier,
        full,
        mention,
        key,
    }
}

/// What a key no longer configured is called: its preset's name, else its service's default
/// name, else "AI service".
pub fn name_of_id(id: &str) -> String {
    if let Some(known) = KNOWN.iter().find(|known| known.id == id) {
        return known.name.to_string();
    }
    Service::of_id(id).map_or_else(|| "AI service".to_string(), default_name)
}

/// Every configured key's names, by provider id.
pub fn key_names(providers: &[Provider]) -> BTreeMap<String, KeyName> {
    providers
        .iter()
        .map(|provider| (provider.id.clone(), name_of(provider, providers)))
        .collect()
}

/// One key's names among `providers`; the provider alone when it is not among them.
pub fn key_name(provider: &Provider, providers: &[Provider]) -> KeyName {
    name_of(provider, providers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::provider::Wire;

    fn key(id: &str, name: &str, api_key: &str, base_url: &str) -> Provider {
        Provider {
            id: id.to_string(),
            name: name.to_string(),
            wire: Wire::OpenAi,
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            model: String::new(),
            effort: None,
        }
    }

    const GOOGLE: &str = "https://generativelanguage.googleapis.com/v1beta/openai";

    #[test]
    fn keys_are_told_apart() {
        let personal = key("google", "Google Gemini", "AIzaPERSONALxxxxxxxxxxxxxxxxxxxxxxx7Qa", GOOGLE);
        let work = key("google-1797400000", "Work", "AIzaWORKyyyyyyyyyyyyyyyyyyyyyyyyyy9fZk", GOOGLE);
        let xai = key("xai", "xAI Grok", "xai-zzzz", "https://api.x.ai/v1");
        let names = key_names(&[personal.clone(), work.clone(), xai.clone()]);

        let personal = &names["google"];
        assert_eq!(personal.title, "Google Gemini");
        assert_eq!(personal.label, "");
        assert_eq!(personal.qualifier, Some(Qualifier::Tail("x7Qa".into())));
        assert_eq!(personal.full, "Google Gemini (key ending x7Qa)");
        assert_eq!(personal.mention, "your key ending x7Qa");
        assert_eq!(personal.key, "key ending x7Qa");

        let work = &names["google-1797400000"];
        assert_eq!(work.title, "Work");
        assert_eq!(work.label, "Work");
        assert_eq!(work.qualifier, Some(Qualifier::Named("Work".into())));
        assert_eq!(work.full, "Work (Google Gemini)");
        assert_eq!(work.mention, "Work");
        assert_eq!(work.key, "Work");

        let xai = &names["xai"];
        assert_eq!((xai.title.as_str(), xai.qualifier.clone(), xai.full.as_str(), xai.key.as_str()), ("xAI Grok", None, "xAI Grok", ""));

        let twins = key_names(&[
            key("google", "Work", "AIzaAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAaaaa", GOOGLE),
            key("google-1", "work", "AIzaBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBbbbb", GOOGLE),
        ]);
        assert_eq!(twins["google"].qualifier, Some(Qualifier::Tail("aaaa".into())), "a shared name falls back to the tail");

        let home = key("custom-1", "Home server", "", "http://192.168.1.9:1234/v1");
        let names = key_names(&[home]);
        assert_eq!(names["custom-1"].full, "Home server", "a named local server keeps its own name");

        let a = key("custom-1", "Gateway", "", "https://a.example.com/v1");
        let b = key("custom-2", "gateway", "", "https://b.example.com/v1");
        let names = key_names(&[a, b]);
        assert_eq!(names["custom-1"].qualifier, Some(Qualifier::Host("a.example.com".into())));
        assert_eq!(names["custom-1"].key, "a.example.com");

        let keyless = key("custom-3", "", "", "https://c.example.com/v1");
        let name = key_name(&keyless, &[keyless.clone()]);
        assert_eq!(name.mention, name.title, "a keyless key with nothing to tell apart is mentioned by its title");

        assert_eq!(name_of_id("google-1797400000"), "Google Gemini");
        assert_eq!(name_of_id("custom-5"), "AI service");
    }
}
