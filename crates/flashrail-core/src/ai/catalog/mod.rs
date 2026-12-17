//! What an API key can do: which service it belongs to, which models it can use and what each
//! costs, what a Google account pays, and whether a conversation's model still works.

use serde::{Deserialize, Serialize};

use crate::ai::pricing::Rate;
use crate::ai::provider::Provider;

pub mod effort;
pub mod facts;
pub mod health;
pub mod keys;
pub mod listing;
pub mod naming;
pub mod offers;
pub mod plans;
pub mod recognize;
pub mod words;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Service { Google, OpenAi, Anthropic, Xai, OpenRouter, Local, ClaudeCode, Custom }

impl Service {
    pub const KEYED: [Service; 5] = [Service::Google, Service::OpenAi, Service::Anthropic, Service::Xai, Service::OpenRouter];

    /// The keyed service an id names: a preset id (google, openai, anthropic, xai, openrouter), or
    /// one of them followed by a hyphen and digits, the id of a further key of that service.
    pub fn of_id(id: &str) -> Option<Service> {
        Service::KEYED.into_iter().find(|service| {
            let Some(preset) = service.preset_id() else {
                return false;
            };
            match id.strip_prefix(preset) {
                Some("") => true,
                Some(rest) => rest
                    .strip_prefix('-')
                    .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())),
                None => false,
            }
        })
    }

    /// By wire (ClaudeCode); then the provider id when `of_id` names a service; then the address:
    /// `is_on_this_network` -> Local; host generativelanguage.googleapis.com -> Google,
    /// api.openai.com -> OpenAi, api.anthropic.com -> Anthropic, api.x.ai -> Xai, openrouter.ai ->
    /// OpenRouter; else Custom.
    pub fn of(provider: &Provider) -> Service {
        if provider.wire == crate::ai::provider::Wire::ClaudeCode {
            return Service::ClaudeCode;
        }
        if let Some(service) = Service::of_id(&provider.id) {
            return service;
        }
        if crate::ai::provider::is_on_this_network(&provider.base_url) {
            return Service::Local;
        }
        match host_of(&provider.base_url).as_str() {
            "generativelanguage.googleapis.com" => Service::Google,
            "api.openai.com" => Service::OpenAi,
            "api.anthropic.com" => Service::Anthropic,
            "api.x.ai" => Service::Xai,
            "openrouter.ai" => Service::OpenRouter,
            _ => Service::Custom,
        }
    }

    /// The `provider::KNOWN` id: google, openai, anthropic, xai, openrouter, ollama (Local), claudeCode; Custom None.
    pub fn preset_id(self) -> Option<&'static str> {
        match self {
            Service::Google => Some("google"),
            Service::OpenAi => Some("openai"),
            Service::Anthropic => Some("anthropic"),
            Service::Xai => Some("xai"),
            Service::OpenRouter => Some("openrouter"),
            Service::Local => Some("ollama"),
            Service::ClaudeCode => Some("claudeCode"),
            Service::Custom => None,
        }
    }

    /// "Google Gemini", "OpenAI", "Anthropic", "xAI", "OpenRouter", "Ollama", "Claude Code", "Custom service".
    pub fn name(self) -> &'static str {
        match self {
            Service::Google => "Google Gemini",
            Service::OpenAi => "OpenAI",
            Service::Anthropic => "Anthropic",
            Service::Xai => "xAI",
            Service::OpenRouter => "OpenRouter",
            Service::Local => "Ollama",
            Service::ClaudeCode => "Claude Code",
            Service::Custom => "Custom service",
        }
    }

    /// Short form used inside sentences: "Google", "OpenAI", "Anthropic", "xAI", "OpenRouter", "Ollama", "Claude Code", "that service".
    pub fn short(self) -> &'static str {
        match self {
            Service::Google => "Google",
            Service::OpenAi => "OpenAI",
            Service::Anthropic => "Anthropic",
            Service::Xai => "xAI",
            Service::OpenRouter => "OpenRouter",
            Service::Local => "Ollama",
            Service::ClaudeCode => "Claude Code",
            Service::Custom => "that service",
        }
    }

    /// Google, OpenAi, Anthropic, Xai, OpenRouter, Custom.
    pub fn takes_key(self) -> bool {
        !matches!(self, Service::Local | Service::ClaudeCode)
    }

    /// Google https://aistudio.google.com/apikey, OpenAI https://platform.openai.com/api-keys,
    /// Anthropic https://console.anthropic.com/settings/keys, xAI https://console.x.ai,
    /// OpenRouter https://openrouter.ai/settings/keys.
    pub fn key_page(self) -> Option<&'static str> {
        match self {
            Service::Google => Some("https://aistudio.google.com/apikey"),
            Service::OpenAi => Some("https://platform.openai.com/api-keys"),
            Service::Anthropic => Some("https://console.anthropic.com/settings/keys"),
            Service::Xai => Some("https://console.x.ai"),
            Service::OpenRouter => Some("https://openrouter.ai/settings/keys"),
            Service::Local | Service::ClaudeCode | Service::Custom => None,
        }
    }

    /// Google https://aistudio.google.com/billing, OpenAI https://platform.openai.com/settings/organization/billing,
    /// Anthropic https://console.anthropic.com/settings/billing, xAI https://console.x.ai,
    /// OpenRouter https://openrouter.ai/settings/credits.
    pub fn billing_page(self) -> Option<&'static str> {
        match self {
            Service::Google => Some("https://aistudio.google.com/billing"),
            Service::OpenAi => Some("https://platform.openai.com/settings/organization/billing"),
            Service::Anthropic => Some("https://console.anthropic.com/settings/billing"),
            Service::Xai => Some("https://console.x.ai"),
            Service::OpenRouter => Some("https://openrouter.ai/settings/credits"),
            Service::Local | Service::ClaudeCode | Service::Custom => None,
        }
    }
}

fn host_of(base_url: &str) -> String {
    let lower = base_url.trim().to_ascii_lowercase();
    let rest = lower.split_once("://").map_or(lower.as_str(), |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or("");
    host.split(':').next().unwrap_or("").to_string()
}

/// Trimmed, without a leading `models/`, lowercased: the one form every comparison uses.
pub fn model_key(id: &str) -> String {
    let id = id.trim();
    id.strip_prefix("models/").unwrap_or(id).to_ascii_lowercase()
}

/// Settings sections a fix or the rail foot opens (R41).
pub const SETTINGS_KEYS: &str = "ai:keys";
pub const SETTINGS_SPENDING: &str = "ai:spending";

/// `ai:key:<provider_id>`.
pub fn settings_key(provider_id: &str) -> String {
    format!("ai:key:{provider_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone { Free, Paid, Caution, Unavailable, Neutral }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Group { Main, MoreVersions, NotForChat, Gone }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FreeScope { Account, Model }

/// What using a model costs this key, in 4.4's rule order (R23).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Access {
    Retired { since: String },
    Routed { to: String },
    Local,
    Included,
    Free { per_day: Option<u32>, scope: FreeScope },
    FreeOrPaid,
    PaidOnly,
    NotOnPlan,
    Paid,
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOffer {
    pub id: String,
    pub name: String,
    pub label: String,
    pub detail: String,
    pub tone: Tone,
    pub access: Access,
    pub chat: bool,
    /// False when this key's verdict is NotAccepted, NoCredit or SpendLimit (R9).
    pub key_working: bool,
    pub group: Group,
    pub pickable: bool,
    pub default: bool,
    pub rate: Option<Rate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Accepted, AcceptedUnlisted, NotActiveYet, NotAccepted, NoCredit, SpendLimit, NotOffered,
    Blocked, Unreachable, Unexpected, NotAKey, NeedService, AlreadyAdded,
    #[default]
    NotCheckedYet,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyButton {
    CheckAgain,
    SaveAnyway,
    ChooseService,
    OpenChat,
    /// Makes the new key's suggestion the model new chats use (`ai_set_default`). `name` is what the
    /// button calls it ("Gemini 3.8 Flash", or "this key" beside another key of the service);
    /// `model_name` is the suggestion's own name.
    UseForNewChats { provider_id: String, model: String, name: String, model_name: String },
    /// Opens the name field for the key just added.
    NameKey { provider_id: String },
    /// Moves the key just added into `old_id`'s place; `old` is how that key is called
    /// ("key ending x7Qa", "Personal").
    ReplaceInstead { provider_id: String, old_id: String, old: String },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCheck {
    pub service: Option<Service>,
    pub verdict: Verdict,
    pub words: String,
    pub saved: bool,
    pub provider_id: Option<String>,
    pub tail: String,
    pub offers: Vec<ModelOffer>,
    pub buttons: Vec<KeyButton>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanChoice { Free, Billed, Unknown }

impl Plan {
    /// What the plan means for costs: free, billed (paid or the free plan not offered), or unknown.
    pub fn choice(self) -> PlanChoice {
        match self {
            Plan::Unknown => PlanChoice::Unknown,
            Plan::Free { .. } => PlanChoice::Free,
            Plan::Paid { .. } | Plan::NotOffered { .. } => PlanChoice::Billed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanSource { Said, Seen }

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Plan {
    #[default]
    Unknown,
    Free { since: i64, source: PlanSource },
    Paid { since: i64, source: PlanSource },
    NotOffered { since: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanButton { FreePlan, Billed, CheckInStudio, Change }

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLine { pub text: String, pub note: String, pub privacy: String, pub buttons: Vec<PlanButton> }

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCard {
    pub provider_id: String,
    pub service: Service,
    pub name: String,
    /// "key ending x7Qa", "On your computer", "On a computer on your network", "Uses Claude Code on this PC".
    pub place: String,
    /// "Works", "Not accepted", "Out of credit", "Spend limit reached", "Refused", "Needs billing",
    /// "Couldn't check", "Couldn't reach", "Not checked yet".
    pub status: String,
    pub status_tone: Tone,
    pub verdict_words: String,
    pub plan: Option<PlanLine>,
    pub default_model: Option<String>,
    /// "Your default model was retired. Pick one below for new chats." when it applies.
    pub notice: Option<String>,
    pub offers: Vec<ModelOffer>,
    /// The default model's levels, on the card of the key new chats use; `None` elsewhere.
    pub effort: Option<EffortBand>,
    /// The name the person gave this key, "" when it has none (what the rename field starts with).
    pub label: String,
    /// Whether the card offers Rename: another key of its service is configured, or it is named.
    pub nameable: bool,
}

/// One level a band offers, with its words.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffortLevel {
    pub effort: effort::Effort,
    pub word: String,
    /// What it does, starting "Usual for this model. " on the model's usual level.
    pub meaning: String,
}

/// The levels a model offers, which one a turn would send, and what more thinking costs.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffortBand {
    pub levels: Vec<EffortLevel>,
    /// The chosen level when offered, else the usual one.
    pub shown: Option<effort::Effort>,
    pub usual: Option<effort::Effort>,
    pub cost: String,
    /// "Google decides until you choose.", for the meaning line with nothing shown.
    pub none_chosen: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Health { Works, NoKey, KeyRemoved, Retired, NotFound, KeyRejected, NoCredit, SpendLimit, NotOnPlan, DailyLimit, NotListed }

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum FixAction {
    Switch { provider: String, model: String },
    SetDefault { provider: String, model: String },
    OpenPicker,
    OpenSettings { section: String },
    OpenUrl { url: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fix { pub label: String, pub action: FixAction }

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Standing {
    pub health: Health,
    pub word: String,
    pub sentence: String,
    pub fixes: Vec<Fix>,
    pub blocks_send: bool,
    pub learned_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Who {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub model_name: String,
    /// The rail's second line when it works: the model name, or "Next answer: <model>" for a
    /// conversation with no answerer recorded.
    pub line: String,
    pub standing: Standing,
    /// No answerer recorded: the conversation follows the default, so its banner is default-scoped.
    pub follows_default: bool,
    /// The answering key's Google plan, for the chat tally's cost words.
    pub plan: PlanChoice,
    /// Where the answer comes from: "" for a key, "on this PC", "on a computer on your network", "through Claude Code".
    pub place: String,
    /// The answering model runs on this PC or the network, so its speed is worth showing.
    pub local: bool,
    /// The shown level's word, "" when the model has no known levels.
    pub effort: String,
    pub band: Option<EffortBand>,
    /// Which key answers, drawn after the model when another key of its service is configured:
    /// "Work", "key ending x7Qa"; "" otherwise.
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceGroup {
    pub provider_id: String,
    pub name: String,
    pub tail: String,
    pub status: String,
    pub offers: Vec<ModelOffer>,
    /// The name the person gave the key, "" when it has none; the picker's search matches it.
    pub label: String,
    /// How the group's rows name their key when another key of its service is configured:
    /// "Work", "key ending x7Qa"; "" otherwise.
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice { pub provider_id: String, pub offer: ModelOffer, pub key: String }

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choices {
    pub recent: Vec<Choice>,
    pub groups: Vec<ChoiceGroup>,
    /// "Also used for new chats and Quick AI" / "Changes only this chat".
    pub footer: String,
    /// "Add an API key to start chatting." / "No model your keys can use right now." when nothing is pickable.
    pub empty: Option<String>,
    /// The band for the model the picker opened on.
    pub effort: Option<EffortBand>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpentWords { pub short: String, pub long: String }

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSpend {
    pub provider_id: String,
    pub name: String,
    pub this_month: SpentWords,
    pub answers_this_month: u32,
    /// Further removed keys' accounts counted on this row; Reset resets them too.
    pub also: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spending {
    pub this_month: SpentWords,
    pub all_time: SpentWords,
    /// `words::this_month`, empty when nothing was answered this month.
    pub rail_foot: String,
    pub by_service: Vec<ServiceSpend>,
    /// "Prices checked December 16, 2026. FlashRail works costs out from published prices; your provider's bill is the final word." or the stale form.
    pub checked: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Surface { Settings, Picker, Chat }

/// A key, its listing, a learned fact or the providers changed; read again what you show.
pub struct AiCatalogChanged;

impl crate::bus::Event for AiCatalogChanged {
    const NAME: &'static str = "flashrail://ai-catalog-changed";
    type Payload = u64;
}

#[derive(Default)]
struct Tried {
    at: Option<std::time::Instant>,
    in_flight: bool,
}

struct Held {
    generations: std::collections::BTreeMap<Service, u64>,
    tried: std::collections::BTreeMap<String, Tried>,
    base_urls: std::collections::BTreeMap<Service, String>,
    retry_offsets: Vec<std::time::Duration>,
}

/// In-memory state on `Core` (field `catalogs`). Fields private; methods below.
pub struct Catalogs {
    held: std::sync::Mutex<Held>,
    version: std::sync::atomic::AtomicU64,
    superseded: tokio::sync::Notify,
}

const REFRESH_AFTER: std::time::Duration = std::time::Duration::from_secs(30 * 60);

impl Default for Catalogs {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalogs {
    /// Retry offsets [10 s, 25 s, 45 s].
    pub fn new() -> Self {
        Self {
            held: std::sync::Mutex::new(Held {
                generations: std::collections::BTreeMap::new(),
                tried: std::collections::BTreeMap::new(),
                base_urls: std::collections::BTreeMap::new(),
                retry_offsets: [10, 25, 45].into_iter().map(std::time::Duration::from_secs).collect(),
            }),
            version: std::sync::atomic::AtomicU64::new(0),
            superseded: tokio::sync::Notify::new(),
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Tests set these in milliseconds.
    pub fn set_retry_offsets(&self, offsets: Vec<std::time::Duration>) {
        self.held().retry_offsets = offsets;
    }

    /// The waits before each re-check of a key that is not on yet.
    pub fn retry_offsets(&self) -> Vec<std::time::Duration> {
        self.held().retry_offsets.clone()
    }

    /// A new generation for `service`, superseding any check still waiting.
    pub fn next_generation(&self, service: Service) -> u64 {
        let generation = {
            let mut held = self.held();
            let generation = held.generations.entry(service).or_insert(0);
            *generation += 1;
            *generation
        };
        self.superseded.notify_waiters();
        generation
    }

    /// Whether `generation` is still the newest for `service`.
    pub fn is_newest(&self, service: Service, generation: u64) -> bool {
        self.held().generations.get(&service).copied().unwrap_or(0) == generation
    }

    /// Bumps every service's generation.
    pub fn cancel_all(&self) {
        {
            let mut held = self.held();
            for service in [
                Service::Google,
                Service::OpenAi,
                Service::Anthropic,
                Service::Xai,
                Service::OpenRouter,
                Service::Local,
                Service::ClaudeCode,
                Service::Custom,
            ] {
                *held.generations.entry(service).or_insert(0) += 1;
            }
        }
        self.superseded.notify_waiters();
    }

    /// Bumped on every publish; the `AiCatalogChanged` payload.
    pub fn version(&self) -> u64 {
        self.version.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Bumps the version and publishes `AiCatalogChanged`.
    pub fn publish(&self, core: &'static crate::core::Core) {
        let version = self.version.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        core.bus.publish::<AiCatalogChanged>(version);
    }

    /// Tried over 30 min ago and not in flight; marks in flight and tried.
    pub fn should_refresh(&self, provider_id: &str, now: std::time::Instant) -> bool {
        let mut held = self.held();
        let tried = held.tried.entry(provider_id.to_string()).or_default();
        let due = tried.at.is_none_or(|at| now.saturating_duration_since(at) > REFRESH_AFTER);
        if tried.in_flight || !due {
            return false;
        }
        tried.in_flight = true;
        tried.at = Some(now);
        true
    }

    /// Clears in flight.
    pub fn refreshed(&self, provider_id: &str) {
        if let Some(tried) = self.held().tried.get_mut(provider_id) {
            tried.in_flight = false;
        }
    }

    /// Drops what is held about a removed provider's listing.
    pub fn forget(&self, provider_id: &str) {
        self.held().tried.remove(provider_id);
    }

    /// Tests point a service at a stand-in (R22).
    pub fn set_base_url(&self, service: Service, url: &str) {
        self.held().base_urls.insert(service, url.to_string());
    }

    /// The stand-in a test set for `service`, if any.
    pub fn stand_in(&self, service: Service) -> Option<String> {
        self.held().base_urls.get(&service).cloned()
    }

    /// The preset's address when unset.
    pub fn base_url(&self, service: Service) -> String {
        if let Some(url) = self.stand_in(service) {
            return url;
        }
        service
            .preset_id()
            .and_then(|id| crate::ai::provider::KNOWN.iter().find(|known| known.id == id))
            .map(|known| known.base_url.to_string())
            .unwrap_or_default()
    }

    /// Sleeps `delay` unless a newer generation for `service` or `cancel_all` comes first; true when
    /// `generation` is still the newest afterwards (R29).
    pub async fn wait_or_superseded(&self, service: Service, generation: u64, delay: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + delay;
        loop {
            let notified = self.superseded.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_newest(service, generation) {
                return false;
            }
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => return self.is_newest(service, generation),
                _ = &mut notified => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ListedModel {
    pub id: String,
    pub name: String,
    pub chat: bool,
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub created: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
}

/// The thinking levels a listing says a model takes (OpenRouter), ascending.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Reasoning {
    #[serde(deserialize_with = "effort::known")]
    pub efforts: Vec<effort::Effort>,
    #[serde(deserialize_with = "effort::lenient")]
    pub default: Option<effort::Effort>,
    pub mandatory: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Listing { pub at: i64, pub unlisted: bool, pub models: Vec<ListedModel>, pub free_per_day: Option<u32>, pub free_tier_account: Option<bool> }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refused { NotFound, NoAccess, NotOnPlan }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyFacts {
    pub fingerprint: String,
    pub tail: String,
    pub verdict: Option<Verdict>,
    pub verdict_at: i64,
    pub plan: Plan,
    pub conflict: bool,
    pub refused: std::collections::BTreeMap<String, (Refused, i64)>,
    pub daily: std::collections::BTreeMap<String, u32>,
    /// Model key -> the moment its daily allowance comes back (seconds).
    pub limited_until: std::collections::BTreeMap<String, i64>,
    /// Model key -> when its daily limit was learned (seconds), written and cleared with `limited_until`.
    pub limited_at: std::collections::BTreeMap<String, i64>,
    pub listing: Option<Listing>,
    /// Model key -> the levels its service refused for this key, cleared when the key is checked again.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty", deserialize_with = "effort::known_by_model")]
    pub effort_refused: std::collections::BTreeMap<String, Vec<effort::Effort>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_name_their_service() {
        for (id, service) in [
            ("google", Some(Service::Google)),
            ("google-1797400000", Some(Service::Google)),
            ("openrouter-5", Some(Service::OpenRouter)),
            ("openai", Some(Service::OpenAi)),
            ("xai-12", Some(Service::Xai)),
            ("google-", None),
            ("google-12a", None),
            ("custom-5", None),
            ("ollama-3", None),
            ("Google-5", None),
            ("googlex", None),
        ] {
            assert_eq!(Service::of_id(id), service, "{id}");
        }
        let second = Provider {
            id: "google-1797400000".to_string(),
            base_url: "http://127.0.0.1:9/v1".to_string(),
            ..Provider::default()
        };
        assert_eq!(Service::of(&second), Service::Google, "a second key at a stand-in's address");
        let local = Provider { id: "ollama".to_string(), base_url: "http://127.0.0.1:9/v1".to_string(), ..Provider::default() };
        assert_eq!(Service::of(&local), Service::Local);
    }
}
