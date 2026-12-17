//! Dated tables: key prefixes, what Google's free plan covers, retired and routed models, which
//! models cannot chat, and the models suggested first.

use super::{model_key, Service};
use crate::ai::pricing::{on_or_after, same_model};
use crate::dates::Civil;

/// Key prefixes, longest first: https://aistudio.google.com/docs/api-key
pub const KEY_PREFIXES_CHECKED: &str = "2026-12-16";
/// Each service's key prefix, longest first so `sk-ant-` is never read as `sk-`.
pub const KEY_PREFIXES: &[(&str, Service)] = &[
    ("sk-ant-", Service::Anthropic),
    ("sk-or-", Service::OpenRouter),
    ("xai-", Service::Xai),
    ("AIza", Service::Google),
    ("AQ.", Service::Google),
    ("sk-", Service::OpenAi),
];

/// "Free of charge" on the free plan: https://aistudio.google.com/docs/pricing
pub const GOOGLE_FREE_CHECKED: &str = "2026-12-16";
/// Models Google's free plan covers.
pub const GOOGLE_FREE: &[&str] = &[
    "gemini-4-hydrogen",
    "gemini-3.8-flash",
    "gemini-3.6-flash",
    "gemini-3.5-flash-lite",
    "gemini-3.1-flash-lite",
    "gemini-3-flash-preview",
    "gemini-2.5-flash-lite",
    "gemma-4",
];

/// "Not available" on the free plan: https://aistudio.google.com/docs/pricing
pub const GOOGLE_PAID_ONLY_CHECKED: &str = "2026-12-16";
/// Models only a billed Google account can use.
pub const GOOGLE_PAID_ONLY: &[&str] = &["gemini-4-carbon", "gemini-4-neon", "gemini-3.1-pro-preview"];

/// Shutdown dates: https://aistudio.google.com/docs/deprecations
pub const GOOGLE_RETIRED_CHECKED: &str = "2026-12-16";
/// Model id, the day Google retired it, and the model to use instead.
pub const GOOGLE_RETIRED: &[(&str, &str, &str)] = &[
    ("gemini-4-argon", "2026-12-15", "gemini-4-carbon"),
    ("gemini-3.1-flash-lite-preview", "2026-05-25", "gemini-3.1-flash-lite"),
    ("gemini-2.5-pro", "2026-12-01", "gemini-3.8-flash"),
    ("gemini-2.5-flash", "2026-12-01", "gemini-3.5-flash-lite"),
];

/// Ids Google answers with another model: https://aistudio.google.com/docs/models
pub const GOOGLE_ROUTED_CHECKED: &str = "2026-12-16";
/// Model id and the model that answers for it.
pub const GOOGLE_ROUTED: &[(&str, &str)] = &[
    ("gemini-3.5-flash", "gemini-3.6-flash"),
    ("gemini-3.7-flash", "gemini-3.8-flash"),
];

/// Families on Google's list that do not chat: https://aistudio.google.com/docs/models
pub const GOOGLE_NOT_CHAT_CHECKED: &str = "2026-12-16";
/// Markers in a Google model id that mean it is not a chat model.
pub const GOOGLE_NOT_CHAT: &[&str] = &[
    "tts",
    "image",
    "banana",
    "lyria",
    "transcribe",
    "embedding",
    "live",
    "audio",
    "robotics",
    "computer-use",
    "antigravity",
    "deep-research",
    "genie",
    "decision",
    "aqa",
    "imagen",
    "veo",
    "omni",
];

/// Families on OpenAI's list that do not chat: https://developers.openai.com/api/docs/models
pub const OPENAI_NOT_CHAT_CHECKED: &str = "2026-12-16";
/// Markers in an OpenAI model id that mean it is not a chat model; an id ending `-pro` is not one either.
pub const OPENAI_NOT_CHAT: &[&str] = &[
    "embedding",
    "tts",
    "whisper",
    "transcribe",
    "audio",
    "realtime",
    "image",
    "dall-e",
    "sora",
    "moderation",
    "search",
    "computer-use",
    "deep-research",
    "codex",
];

/// Suggested first, per service: https://aistudio.google.com/docs/models, https://platform.claude.com/docs/en/about-claude/models/overview
pub const RECOMMENDED_CHECKED: &str = "2026-12-16";
/// The models suggested first, in order, per service.
pub const RECOMMENDED: &[(Service, &[&str])] = &[
    (Service::Google, &["gemini-3.8-flash", "gemini-3.6-flash", "gemini-3.5-flash-lite", "gemini-4-hydrogen"]),
    (Service::Anthropic, &["claude-sonnet-5-5", "claude-haiku-5-5"]),
    (Service::OpenAi, &["gpt-6.1-terra", "gpt-6-luna", "gpt-5.4-mini"]),
    (Service::Xai, &["grok-4.3", "grok-4.7"]),
    (Service::OpenRouter, &["google/gemma-4-31b-it:free", "google/gemini-3.8-flash"]),
];

/// No free use: https://platform.claude.com/docs/en/about-claude/pricing
pub const PAID_ONLY_SERVICES_CHECKED: &str = "2026-12-16";
/// Services that charge for every question.
pub const PAID_ONLY_SERVICES: [Service; 3] = [Service::OpenAi, Service::Anthropic, Service::Xai];

/// Every `_CHECKED` date in this file.
pub const CHECKED: &[&str] = &[
    KEY_PREFIXES_CHECKED,
    GOOGLE_FREE_CHECKED,
    GOOGLE_PAID_ONLY_CHECKED,
    GOOGLE_RETIRED_CHECKED,
    GOOGLE_ROUTED_CHECKED,
    GOOGLE_NOT_CHAT_CHECKED,
    OPENAI_NOT_CHAT_CHECKED,
    RECOMMENDED_CHECKED,
    PAID_ONLY_SERVICES_CHECKED,
];

/// Where a Google model sits on the plans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleTier {
    Free,
    PaidOnly,
    Gemma,
    Unknown,
}

/// A Google model's tier: Gemma by its family, else the tables exactly or with a snapshot suffix.
pub fn google_tier(id: &str) -> GoogleTier {
    let id = model_key(id);
    if id.starts_with("gemma-") {
        return GoogleTier::Gemma;
    }
    if GOOGLE_FREE.iter().any(|row| same_model(&id, row)) {
        return GoogleTier::Free;
    }
    if GOOGLE_PAID_ONLY.iter().any(|row| same_model(&id, row)) {
        return GoogleTier::PaidOnly;
    }
    GoogleTier::Unknown
}

/// The retirement date and replacement of a model retired by `today`; exact ids only.
pub fn retired(id: &str, today: Civil) -> Option<(&'static str, &'static str)> {
    let id = model_key(id);
    GOOGLE_RETIRED
        .iter()
        .find(|(retired, since, _)| *retired == id && on_or_after(today, since))
        .map(|(_, since, instead)| (*since, *instead))
}

/// The model Google answers with in place of `id`.
pub fn routed(id: &str) -> Option<&'static str> {
    let id = model_key(id);
    GOOGLE_ROUTED.iter().find(|(from, _)| *from == id).map(|(_, to)| *to)
}

/// Whether a Google model id is a chat model.
pub fn google_chats(id: &str) -> bool {
    let id = model_key(id);
    !GOOGLE_NOT_CHAT.iter().any(|marker| id.contains(marker))
}

/// Whether an OpenAI model id is a chat model.
pub fn openai_chats(id: &str) -> bool {
    let id = model_key(id);
    !id.ends_with("-pro") && !OPENAI_NOT_CHAT.iter().any(|marker| id.contains(marker))
}

/// The suggested models for `service`, in order.
pub fn recommended(service: Service) -> &'static [&'static str] {
    RECOMMENDED.iter().find(|(of, _)| *of == service).map(|(_, ids)| *ids).unwrap_or(&[])
}

/// The oldest date among this file's tables and the published price blocks.
pub fn oldest_checked() -> &'static str {
    CHECKED
        .iter()
        .copied()
        .chain(std::iter::once(crate::ai::pricing::oldest_checked()))
        .min()
        .unwrap_or(KEY_PREFIXES_CHECKED)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Civil = Civil { year: 2026, month: 12, day: 16 };

    #[test]
    fn retired_is_exact_so_flash_lite_lives() {
        assert_eq!(retired("gemini-2.5-flash", DAY), Some(("2026-12-01", "gemini-3.5-flash-lite")));
        assert_eq!(retired("models/gemini-2.5-flash", DAY), Some(("2026-12-01", "gemini-3.5-flash-lite")));
        assert_eq!(retired("gemini-2.5-flash-lite", DAY), None);
        assert_eq!(retired("gemini-3.1-flash-lite", DAY), None);
        assert_eq!(retired("gemini-2.5-pro-preview-tts", DAY), None);
    }

    #[test]
    fn argon_is_retired_from_its_date() {
        let day_before = Civil { year: 2026, month: 12, day: 14 };
        let day_of = Civil { year: 2026, month: 12, day: 15 };
        assert_eq!(retired("gemini-4-argon", day_before), None);
        assert_eq!(retired("gemini-4-argon", day_of), Some(("2026-12-15", "gemini-4-carbon")));
    }

    #[test]
    fn every_s1_id_has_one_google_tier() {
        let body: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/catalog/google-openai-route.json")).expect("fixture");
        let ids: Vec<String> = body["data"]
            .as_array()
            .expect("data")
            .iter()
            .map(|row| model_key(row["id"].as_str().expect("id")))
            .collect();
        assert_eq!(ids.len(), 71);

        for id in &ids {
            let free = GOOGLE_FREE.iter().any(|row| same_model(id, row));
            let paid_only = GOOGLE_PAID_ONLY.iter().any(|row| same_model(id, row));
            assert!(!(free && paid_only), "{id} is in both tables");
            if id.starts_with("gemma-") {
                assert_eq!(google_tier(id), GoogleTier::Gemma, "{id}");
            }
        }

        for (id, tier) in [
            ("gemini-3.8-flash", GoogleTier::Free),
            ("gemini-3-flash-preview", GoogleTier::Free),
            ("gemini-2.5-flash-lite", GoogleTier::Free),
            ("gemini-4-neon", GoogleTier::PaidOnly),
            ("gemini-3.1-pro-preview-customtools", GoogleTier::PaidOnly),
            ("gemma-4-31b-it", GoogleTier::Gemma),
            ("gemini-2.5-pro", GoogleTier::Unknown),
            ("gemini-flash-latest", GoogleTier::Unknown),
        ] {
            assert!(ids.iter().any(|listed| listed == id), "{id} is not in S1");
            assert_eq!(google_tier(id), tier, "{id}");
        }

        assert!(GOOGLE_FREE.iter().chain(GOOGLE_PAID_ONLY).all(|row| ids.iter().any(|id| id.starts_with(row))));
    }
}
