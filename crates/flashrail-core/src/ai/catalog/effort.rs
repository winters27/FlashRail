//! How long a model thinks before it answers: the levels each model takes, which one a turn sends, and how it is sent.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{model_key, plans, words, Access, EffortBand, EffortLevel, KeyFacts, ListedModel, Plan, Service};
use crate::ai::provider::Provider;

/// The table below was read from OpenAI's reasoning guide (developers.openai.com/api/docs/guides/reasoning),
/// Google AI Studio's thinking guide (aistudio.google.com/docs/thinking), xAI's reasoning guide
/// (docs.grok.com/docs/guides/reasoning) and OpenRouter's reasoning tokens guide
/// (openrouter.ai/docs/guides/best-practices/reasoning-tokens) on this date.
pub const EFFORT_CHECKED: &str = "2026-12-16";

/// One level of thinking, sent as its wire name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effort {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    ExtraHigh,
    Max,
}

impl Effort {
    /// `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`.
    pub fn wire(self) -> &'static str {
        match self {
            Effort::Off => "none",
            Effort::Minimal => "minimal",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::ExtraHigh => "xhigh",
            Effort::Max => "max",
        }
    }

    /// The level a wire name names; `None` for a name this build does not know.
    pub fn from_wire(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Effort::Off),
            "minimal" => Some(Effort::Minimal),
            "low" => Some(Effort::Low),
            "medium" => Some(Effort::Medium),
            "high" => Some(Effort::High),
            "xhigh" => Some(Effort::ExtraHigh),
            "max" => Some(Effort::Max),
            _ => None,
        }
    }
}

impl Serialize for Effort {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire())
    }
}

impl<'de> Deserialize<'de> for Effort {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Effort::from_wire(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("{text} is not an effort level this build knows")))
    }
}

/// A stored level this build does not know reads as no level, so one field never fails a whole file.
pub fn lenient<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Effort>, D::Error> {
    crate::json_store::forgiving::<D, Option<Effort>>(deserializer)
}

/// A stored list of levels, keeping the ones this build knows.
pub fn known<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Effort>, D::Error> {
    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(values.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect())
}

/// Stored levels by model key, keeping the ones this build knows.
pub fn known_by_model<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<std::collections::BTreeMap<String, Vec<Effort>>, D::Error> {
    let values = std::collections::BTreeMap::<String, Vec<serde_json::Value>>::deserialize(deserializer)?;
    Ok(values
        .into_iter()
        .map(|(model, levels)| (model, levels.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect()))
        .collect())
}

/// The levels one model offers, ascending, and the one it uses when sent none.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Levels {
    pub offered: Vec<Effort>,
    pub usual: Option<Effort>,
}

use Effort::{ExtraHigh, High, Low, Max, Medium, Minimal, Off};

const LOW_TO_MAX: &[Effort] = &[Low, Medium, High, ExtraHigh, Max];
const LOW_TO_HIGH: &[Effort] = &[Low, Medium, High];
const OFF_TO_HIGH: &[Effort] = &[Off, Low, Medium, High];
const MINIMAL_TO_HIGH: &[Effort] = &[Minimal, Low, Medium, High];
const LOW_TO_EXTRA_HIGH: &[Effort] = &[Low, Medium, High, ExtraHigh];

const TABLE: &[(Service, &str, &[Effort], Option<Effort>)] = &[
    (Service::OpenAi, "gpt-6.3-astra", LOW_TO_MAX, Some(Medium)),
    (Service::OpenAi, "gpt-6.2-sol", LOW_TO_MAX, Some(Medium)),
    (Service::OpenAi, "gpt-6.2-astra", LOW_TO_MAX, Some(Medium)),
    (Service::OpenAi, "gpt-6.1-sol", LOW_TO_HIGH, Some(Medium)),
    (Service::OpenAi, "gpt-6.1-terra", OFF_TO_HIGH, Some(Medium)),
    (Service::OpenAi, "gpt-6-luna", OFF_TO_HIGH, Some(Medium)),
    (Service::OpenAi, "gpt-6-astra", LOW_TO_HIGH, Some(Medium)),
    (Service::OpenAi, "gpt-6-sol", LOW_TO_HIGH, Some(Medium)),
    (Service::Google, "gemini-4-neon", LOW_TO_EXTRA_HIGH, Some(High)),
    (Service::Google, "gemini-4-hydrogen", LOW_TO_EXTRA_HIGH, Some(High)),
    (Service::Google, "gemini-4-carbon", LOW_TO_HIGH, Some(Medium)),
    (Service::Google, "gemini-3.8-flash", LOW_TO_HIGH, Some(Medium)),
    (Service::Google, "gemini-3.6-flash", MINIMAL_TO_HIGH, Some(Medium)),
    (Service::Google, "gemini-3.5-flash-lite", MINIMAL_TO_HIGH, Some(Minimal)),
    (Service::Google, "gemini-3.1-flash-lite", MINIMAL_TO_HIGH, Some(Minimal)),
    (Service::Google, "gemini-3.1-flash-lite-preview", MINIMAL_TO_HIGH, Some(Minimal)),
    (Service::Google, "gemini-3.1-pro-preview", LOW_TO_HIGH, Some(High)),
    (Service::Google, "gemini-3-flash-preview", MINIMAL_TO_HIGH, Some(High)),
    (Service::Google, "gemini-3-pro-preview", &[Low, High], Some(High)),
    (Service::Google, "gemini-2.5-flash", OFF_TO_HIGH, None),
    (Service::Google, "gemini-2.5-flash-lite", OFF_TO_HIGH, Some(Off)),
    (Service::Google, "gemini-2.5-pro", LOW_TO_HIGH, None),
    (Service::Xai, "grok-4.7", LOW_TO_EXTRA_HIGH, Some(High)),
    (Service::Xai, "grok-4.6", LOW_TO_EXTRA_HIGH, Some(High)),
    (Service::Xai, "grok-4.5", LOW_TO_HIGH, Some(High)),
    (Service::Xai, "grok-4.3", OFF_TO_HIGH, Some(Low)),
];

const FAMILIES: &[(Service, &str, &[Effort], Option<Effort>)] = &[
    (Service::OpenAi, "gpt-6", LOW_TO_HIGH, None),
    (Service::OpenAi, "gpt-5", LOW_TO_HIGH, None),
    (Service::Google, "gemini-3", LOW_TO_HIGH, None),
    (Service::Google, "gemini-4", LOW_TO_HIGH, None),
];

fn from_table(service: Service, key: &str) -> Option<(Vec<Effort>, Option<Effort>)> {
    if let Some((_, _, offered, usual)) = TABLE.iter().find(|(of, id, _, _)| *of == service && *id == key) {
        return Some((offered.to_vec(), *usual));
    }
    if key.contains("-chat") || (service == Service::Google && !plans::google_chats(key)) {
        return None;
    }
    FAMILIES
        .iter()
        .find(|(of, family, _, _)| *of == service && key.starts_with(family))
        .map(|(_, _, offered, usual)| (offered.to_vec(), *usual))
}

/// The levels `model` offers on `service` (B4 step 1): OpenRouter's from its listing, OpenAI's,
/// Google's and xAI's from the table, nobody else's; less every level in `refused`.
pub fn levels_for(service: Service, model: &str, listed: Option<&ListedModel>, refused: &[Effort]) -> Option<Levels> {
    let key = model_key(model);
    let (mut offered, usual) = match service {
        Service::OpenRouter => {
            let reasoning = listed?.reasoning.as_ref().filter(|reasoning| !reasoning.efforts.is_empty())?;
            (reasoning.efforts.clone(), reasoning.default)
        }
        Service::OpenAi | Service::Google | Service::Xai => from_table(service, &key)?,
        _ => return None,
    };
    offered.sort();
    offered.dedup();
    offered.retain(|level| !refused.contains(level));
    if offered.is_empty() {
        return None;
    }
    let usual = usual.filter(|level| offered.contains(level));
    Some(Levels { offered, usual })
}

/// The levels `model` offers through `provider`, read from this key's own listing and refusals.
pub fn levels_here(provider: &Provider, model: &str, facts: Option<&KeyFacts>) -> Option<Levels> {
    let key = provider.api_key.trim();
    let own = facts.filter(|facts| {
        facts.fingerprint.is_empty() || key.is_empty() || facts.fingerprint == super::recognize::fingerprint(key)
    });
    let wanted = model_key(model);
    let listed = own
        .and_then(|facts| facts.listing.as_ref())
        .and_then(|listing| listing.models.iter().find(|listed| model_key(&listed.id) == wanted));
    let refused = own.and_then(|facts| facts.effort_refused.get(&wanted)).map(Vec::as_slice).unwrap_or(&[]);
    levels_for(Service::of(provider), model, listed, refused)
}

/// The level a person reads: the chosen one when it is offered, else the model's usual one.
pub fn shown(levels: Option<&Levels>, chosen: Option<Effort>) -> Option<Effort> {
    let levels = levels?;
    chosen.filter(|level| levels.offered.contains(level)).or(levels.usual)
}

/// The level a request carries: the chosen one, only when it is offered.
pub fn sent(levels: Option<&Levels>, chosen: Option<Effort>) -> Option<Effort> {
    let levels = levels?;
    chosen.filter(|level| levels.offered.contains(level))
}

/// What a choice becomes when the model changes: kept when the new model offers it.
pub fn carry(old: Option<Effort>, new: Option<&Levels>) -> Option<Effort> {
    sent(new, old)
}

/// The request field and its value: `reasoning.effort` for OpenRouter, `reasoning_effort` elsewhere.
pub fn param(service: Service, effort: Effort) -> (&'static str, serde_json::Value) {
    match service {
        Service::OpenRouter => ("reasoning", serde_json::json!({ "effort": effort.wire() })),
        _ => ("reasoning_effort", serde_json::Value::String(effort.wire().to_string())),
    }
}

/// The band a picker or a card draws for `model` through `provider`, with `chosen` stored for it;
/// `None` when the model has no known levels. `access` is the model's offer, when one was built.
pub fn band_for(
    provider: &Provider,
    model: &str,
    chosen: Option<Effort>,
    facts: Option<&KeyFacts>,
    access: Option<&Access>,
) -> Option<EffortBand> {
    let levels = levels_here(provider, model, facts)?;
    let service = Service::of(provider);
    let plan = facts.map(|facts| facts.plan).unwrap_or(Plan::Unknown);
    let openrouter_free = service == Service::OpenRouter && model_key(model).ends_with(":free");
    let cost = words::effort_cost(access.cloned().unwrap_or(Access::Unchecked), plan, openrouter_free);
    Some(EffortBand {
        levels: levels
            .offered
            .iter()
            .map(|level| EffortLevel {
                effort: *level,
                word: words::effort_word(*level),
                meaning: if levels.usual == Some(*level) {
                    format!("{}{}", words::usual_prefix(), words::effort_meaning(*level))
                } else {
                    words::effort_meaning(*level)
                },
            })
            .collect(),
        shown: shown(Some(&levels), chosen),
        usual: levels.usual,
        cost: cost.to_string(),
        none_chosen: words::effort_none_chosen(service.short()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(service: Service, model: &str) -> Option<Levels> {
        levels_for(service, model, None, &[])
    }

    fn levels(offered: &[Effort], usual: Option<Effort>) -> Levels {
        Levels { offered: offered.to_vec(), usual }
    }

    #[test]
    fn every_row_of_the_table() {
        let rows: Vec<(Service, &str, &[Effort], Option<Effort>)> = vec![
            (Service::OpenAi, "gpt-6.3-astra", &[Low, Medium, High, ExtraHigh, Max], Some(Medium)),
            (Service::OpenAi, "gpt-6.2-sol", &[Low, Medium, High, ExtraHigh, Max], Some(Medium)),
            (Service::OpenAi, "gpt-6.2-astra", &[Low, Medium, High, ExtraHigh, Max], Some(Medium)),
            (Service::OpenAi, "gpt-6.1-sol", &[Low, Medium, High], Some(Medium)),
            (Service::OpenAi, "gpt-6.1-terra", &[Off, Low, Medium, High], Some(Medium)),
            (Service::OpenAi, "gpt-6-luna", &[Off, Low, Medium, High], Some(Medium)),
            (Service::OpenAi, "gpt-6-astra", &[Low, Medium, High], Some(Medium)),
            (Service::OpenAi, "gpt-6-sol", &[Low, Medium, High], Some(Medium)),
            (Service::Google, "gemini-4-neon", &[Low, Medium, High, ExtraHigh], Some(High)),
            (Service::Google, "gemini-4-hydrogen", &[Low, Medium, High, ExtraHigh], Some(High)),
            (Service::Google, "gemini-4-carbon", &[Low, Medium, High], Some(Medium)),
            (Service::Google, "gemini-3.8-flash", &[Low, Medium, High], Some(Medium)),
            (Service::Google, "gemini-3.6-flash", &[Minimal, Low, Medium, High], Some(Medium)),
            (Service::Google, "gemini-3.5-flash-lite", &[Minimal, Low, Medium, High], Some(Minimal)),
            (Service::Google, "gemini-3.1-flash-lite", &[Minimal, Low, Medium, High], Some(Minimal)),
            (Service::Google, "gemini-3.1-flash-lite-preview", &[Minimal, Low, Medium, High], Some(Minimal)),
            (Service::Google, "gemini-3.1-pro-preview", &[Low, Medium, High], Some(High)),
            (Service::Google, "gemini-3-flash-preview", &[Minimal, Low, Medium, High], Some(High)),
            (Service::Google, "gemini-3-pro-preview", &[Low, High], Some(High)),
            (Service::Google, "gemini-2.5-flash", &[Off, Low, Medium, High], None),
            (Service::Google, "gemini-2.5-flash-lite", &[Off, Low, Medium, High], Some(Off)),
            (Service::Google, "gemini-2.5-pro", &[Low, Medium, High], None),
            (Service::Xai, "grok-4.7", &[Low, Medium, High, ExtraHigh], Some(High)),
            (Service::Xai, "grok-4.6", &[Low, Medium, High, ExtraHigh], Some(High)),
            (Service::Xai, "grok-4.5", &[Low, Medium, High], Some(High)),
            (Service::Xai, "grok-4.3", &[Off, Low, Medium, High], Some(Low)),
        ];
        for (service, model, want, usual) in rows {
            assert_eq!(offered(service, model), Some(levels(want, usual)), "{service:?} {model}");
        }
        assert_eq!(offered(Service::Google, "models/Gemini-3.8-Flash"), Some(levels(&[Low, Medium, High], Some(Medium))));
        assert!(!offered(Service::OpenAi, "gpt-6.3-astra").expect("levels").offered.contains(&Off));
        assert_eq!(offered(Service::Xai, "grok-4.20-multi-agent"), None);
        assert_eq!(offered(Service::Xai, "grok-4"), None);
        assert_eq!(offered(Service::OpenAi, "o9-unknown"), None);
        assert_eq!(offered(Service::Anthropic, "claude-opus-5-5"), None);
        assert_eq!(offered(Service::Local, "gpt-6-luna"), None);
        assert_eq!(offered(Service::Custom, "gemini-3.8-flash"), None);
    }

    #[test]
    fn families_cover_unlisted_models_without_a_usual_level() {
        assert_eq!(offered(Service::Google, "gemini-3.9-flash"), Some(levels(&[Low, Medium, High], None)));
        assert_eq!(offered(Service::Google, "gemini-4-argon"), Some(levels(&[Low, Medium, High], None)));
        assert_eq!(offered(Service::OpenAi, "gpt-6.4-nova"), Some(levels(&[Low, Medium, High], None)));
        assert_eq!(offered(Service::OpenAi, "gpt-5.5"), Some(levels(&[Low, Medium, High], None)));
        assert_eq!(offered(Service::Xai, "grok-5"), None);
    }

    #[test]
    fn a_chat_id_and_a_google_model_that_cannot_chat_are_skipped() {
        assert_eq!(offered(Service::OpenAi, "gpt-5-chat-latest"), None);
        assert_eq!(offered(Service::OpenAi, "gpt-6-chat"), None);
        assert!(!plans::google_chats("gemini-3-pro-image-preview"));
        assert_eq!(offered(Service::Google, "gemini-3-pro-image-preview"), None);
    }

    #[test]
    fn a_refused_level_is_removed_and_all_refused_is_none() {
        let refused = levels_for(Service::Google, "gemini-3.8-flash", None, &[High]).expect("levels");
        assert_eq!(refused, levels(&[Low, Medium], Some(Medium)));
        let usual_gone = levels_for(Service::Google, "gemini-3.8-flash", None, &[Medium]).expect("levels");
        assert_eq!(usual_gone, levels(&[Low, High], None));
        assert_eq!(levels_for(Service::Google, "gemini-3.8-flash", None, &[Low, Medium, High]), None);
    }

    #[test]
    fn openrouter_reads_its_listing() {
        let listed = ListedModel {
            id: "deepseek/deepseek-v4.1-flash-1214".into(),
            reasoning: Some(super::super::Reasoning { efforts: vec![Off, Low, High, Max], default: Some(High), mandatory: false }),
            ..ListedModel::default()
        };
        assert_eq!(
            levels_for(Service::OpenRouter, &listed.id, Some(&listed), &[]),
            Some(levels(&[Off, Low, High, Max], Some(High)))
        );
        assert_eq!(levels_for(Service::OpenRouter, "qwen/qwen3", Some(&ListedModel::default()), &[]), None);
        assert_eq!(levels_for(Service::OpenRouter, "qwen/qwen3", None, &[]), None);
    }

    #[test]
    fn shown_sent_and_carried() {
        let flash = levels(&[Low, Medium, High], Some(Medium));
        assert_eq!(shown(Some(&flash), Some(High)), Some(High));
        assert_eq!(shown(Some(&flash), Some(Max)), Some(Medium));
        assert_eq!(shown(Some(&flash), None), Some(Medium));
        assert_eq!(shown(None, Some(High)), None);
        assert_eq!(sent(Some(&flash), Some(High)), Some(High));
        assert_eq!(sent(Some(&flash), Some(Max)), None);
        assert_eq!(sent(Some(&flash), None), None);
        assert_eq!(sent(None, Some(High)), None);
        let astra = levels(&[Low, Medium, High, ExtraHigh, Max], Some(Medium));
        assert_eq!(carry(Some(Max), Some(&astra)), Some(Max));
        assert_eq!(carry(Some(Max), Some(&flash)), None);
        assert_eq!(carry(Some(High), None), None);
        assert_eq!(carry(None, Some(&flash)), None);
    }

    #[test]
    fn the_field_each_service_takes() {
        assert_eq!(param(Service::OpenRouter, High), ("reasoning", serde_json::json!({ "effort": "high" })));
        assert_eq!(param(Service::OpenAi, ExtraHigh), ("reasoning_effort", serde_json::json!("xhigh")));
        assert_eq!(param(Service::Google, Off), ("reasoning_effort", serde_json::json!("none")));
    }

    #[test]
    fn wire_names_round_trip_and_an_unknown_one_reads_as_none() {
        for level in [Off, Minimal, Low, Medium, High, ExtraHigh, Max] {
            assert_eq!(Effort::from_wire(level.wire()), Some(level));
            assert_eq!(serde_json::to_value(level).expect("JSON"), serde_json::json!(level.wire()));
        }
        assert!(serde_json::from_str::<Effort>("\"ultra\"").is_err());

        #[derive(Deserialize)]
        struct Held {
            #[serde(default, deserialize_with = "lenient")]
            effort: Option<Effort>,
            other: u32,
        }
        let held: Held = serde_json::from_str(r#"{"effort":"ultra","other":3}"#).expect("the rest reads");
        assert_eq!((held.effort, held.other), (None, 3));
        let held: Held = serde_json::from_str(r#"{"effort":"high","other":4}"#).expect("reads");
        assert_eq!(held.effort, Some(High));
    }

    #[test]
    fn a_default_provider_and_answerer_write_no_effort() {
        let provider = serde_json::to_value(Provider::default()).expect("JSON");
        assert!(provider.get("effort").is_none(), "{provider}");
        let answerer = crate::ai::chat::Answerer { provider: "google".into(), model: "gemini-3.8-flash".into(), effort: None };
        let written = serde_json::to_value(&answerer).expect("JSON");
        assert!(written.get("effort").is_none(), "{written}");
        let chosen = crate::ai::chat::Answerer { effort: Some(High), ..answerer };
        assert_eq!(serde_json::to_value(&chosen).expect("JSON")["effort"], "high");
    }
}
