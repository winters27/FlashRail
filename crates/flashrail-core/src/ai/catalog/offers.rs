//! A key's listing, marked with what each model costs this key, ordered, and the one to suggest.

use std::cmp::Ordering;

use super::plans::{self, GoogleTier};
use super::{model_key, words, Access, FreeScope, Group, KeyFacts, Listing, ModelOffer, Plan, Refused, Service, Tone, Verdict};
use crate::ai::chat::Spent;
use crate::ai::pricing::{self, Rate};
use crate::ai::provider::Provider;

/// Everything `build` reads; `today` is handed in, never read from the clock here.
pub struct OfferInputs<'a> {
    pub service: Service,
    pub provider: &'a Provider,
    pub listing: &'a Listing,
    pub facts: Option<&'a KeyFacts>,
    pub usage: Option<&'a crate::ai::ledger::Usage>,
    pub today: crate::dates::Civil,
}

/// Dollars for one everyday question: the person's own mean after 5 answers, else 3,000 tokens
/// read and 800 written (D17).
pub fn question_cost(rate: Rate, usage: Option<&Spent>) -> f64 {
    let (input, output) = match usage {
        Some(spent) if spent.answers >= 5 => (
            spent.input as f64 / f64::from(spent.answers),
            spent.output as f64 / f64::from(spent.answers),
        ),
        _ => (3_000.0, 800.0),
    };
    (input * rate.input + output * rate.output) / 1_000_000.0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Billing {
    Free,
    Paid,
    Unknown,
}

fn billing(plan: Plan) -> Billing {
    match plan {
        Plan::Unknown => Billing::Unknown,
        Plan::Free { .. } => Billing::Free,
        Plan::Paid { .. } | Plan::NotOffered { .. } => Billing::Paid,
    }
}

pub(super) fn on_this_pc(base_url: &str) -> bool {
    let lower = base_url.to_ascii_lowercase();
    lower.contains("://localhost") || lower.contains("://127.") || lower.contains("://[::1]")
}

fn paid_or_unchecked(cost: Option<f64>) -> (Access, String, Tone, String) {
    match cost {
        Some(cost) => (Access::Paid, words::question(cost), Tone::Paid, String::new()),
        None => (Access::Unchecked, words::unchecked(), Tone::Neutral, String::new()),
    }
}

fn google_access(tier: GoogleTier, billing: Billing, per_day: Option<u32>, cost: Option<f64>) -> (Access, String, Tone, String) {
    match (tier, billing) {
        (GoogleTier::Gemma, Billing::Paid) => (Access::Unchecked, words::gemma_paid(), Tone::Neutral, String::new()),
        (GoogleTier::Free | GoogleTier::Gemma, Billing::Free) => (
            Access::Free { per_day, scope: FreeScope::Model },
            words::free_on_plan(),
            Tone::Free,
            String::new(),
        ),
        (GoogleTier::Free | GoogleTier::Gemma, Billing::Unknown) => (
            Access::FreeOrPaid,
            words::free_or_paid(),
            Tone::Neutral,
            cost.map(words::if_billed).unwrap_or_default(),
        ),
        (GoogleTier::PaidOnly, Billing::Free) => (Access::NotOnPlan, words::not_on_plan(), Tone::Paid, String::new()),
        (GoogleTier::PaidOnly, Billing::Unknown) => (Access::PaidOnly, words::paid_only(cost), Tone::Paid, String::new()),
        (GoogleTier::Free | GoogleTier::PaidOnly, Billing::Paid) => paid_or_unchecked(cost),
        (GoogleTier::Unknown, _) => (Access::Unchecked, words::unchecked(), Tone::Neutral, String::new()),
    }
}

fn rank(access: &Access) -> u8 {
    match access {
        Access::Free { .. } | Access::Local | Access::Included => 0,
        Access::FreeOrPaid => 1,
        Access::Paid => 2,
        Access::PaidOnly => 3,
        Access::NotOnPlan => 4,
        Access::Unchecked => 5,
        Access::Routed { .. } => 6,
        Access::Retired { .. } => 8,
    }
}

struct Placed {
    offer: ModelOffer,
    index: usize,
    created: Option<i64>,
    cost: f64,
    recommended: usize,
}

fn primary(a: &Placed, b: &Placed) -> Ordering {
    (!a.offer.pickable)
        .cmp(&!b.offer.pickable)
        .then(rank(&a.offer.access).cmp(&rank(&b.offer.access)))
        .then(a.cost.total_cmp(&b.cost))
        .then(a.recommended.cmp(&b.recommended))
}

/// The key's listing as marked offers, in display order (4.4, R9, R23, R33).
pub fn build(inputs: &OfferInputs) -> Vec<ModelOffer> {
    let service = inputs.service;
    let facts = inputs.facts;
    let billing = billing(facts.map(|facts| facts.plan).unwrap_or_default());
    let key_working = !matches!(
        facts.and_then(|facts| facts.verdict),
        Some(Verdict::NotAccepted | Verdict::NoCredit | Verdict::SpendLimit)
    );
    let default_key = model_key(&inputs.provider.model);
    let recommended = plans::recommended(service);

    let mut placed: Vec<Placed> = inputs
        .listing
        .models
        .iter()
        .enumerate()
        .map(|(index, model)| {
            let key = model_key(&model.id);
            let name = if model.name.trim().is_empty() { model.id.clone() } else { model.name.clone() };
            let routed_to = (service == Service::Google).then(|| plans::routed(&key)).flatten();
            let live = match (model.input, model.output) {
                (Some(input), Some(output)) => Some(Rate { input, output }),
                _ => None,
            };
            let rate = match service {
                Service::Local | Service::Custom | Service::ClaudeCode => None,
                _ => live.or_else(|| pricing::rate_on(routed_to.unwrap_or(&key), inputs.today)),
            };
            let own = inputs
                .usage
                .and_then(|usage| usage.models.iter().find(|used| model_key(&used.model) == key))
                .map(|used| &used.window.spent);
            let cost = rate.map(|rate| question_cost(rate, own));

            let retired = (service == Service::Google).then(|| plans::retired(&key, inputs.today)).flatten();
            let (access, mut label, mut tone, mut detail) = if let Some((since, _)) = retired {
                (Access::Retired { since: since.to_string() }, words::retired(), Tone::Unavailable, String::new())
            } else if let Some(to) = routed_to {
                let to_name = inputs
                    .listing
                    .models
                    .iter()
                    .find(|other| model_key(&other.id) == to && !other.name.trim().is_empty())
                    .map_or(to.to_string(), |other| other.name.clone());
                (Access::Routed { to: to.to_string() }, words::routed(&to_name), Tone::Neutral, String::new())
            } else {
                match service {
                    Service::Local => (Access::Local, words::local(on_this_pc(&inputs.provider.base_url)), Tone::Free, String::new()),
                    Service::ClaudeCode => (Access::Included, words::included(), Tone::Free, String::new()),
                    Service::OpenRouter if live.is_some_and(|rate| rate.input == 0.0 && rate.output == 0.0) => (
                        Access::Free { per_day: inputs.listing.free_per_day, scope: FreeScope::Account },
                        words::openrouter_free(inputs.listing.free_per_day),
                        Tone::Free,
                        String::new(),
                    ),
                    Service::Google => google_access(
                        plans::google_tier(&key),
                        billing,
                        facts.and_then(|facts| facts.daily.get(&key).copied()),
                        cost,
                    ),
                    Service::Custom => (Access::Unchecked, words::unchecked(), Tone::Neutral, String::new()),
                    Service::OpenAi | Service::Xai | Service::OpenRouter | Service::Anthropic => paid_or_unchecked(cost),
                }
            };

            if let Some((refused, _)) = facts.and_then(|facts| facts.refused.get(&key)) {
                let said = match refused {
                    Refused::NotOnPlan => Some(words::refused_on_plan()),
                    Refused::NoAccess => Some(words::no_access()),
                    Refused::NotFound => None,
                };
                if let Some(said) = said {
                    detail = std::mem::replace(&mut label, said);
                    tone = Tone::Caution;
                }
            }

            if !key_working {
                detail = std::mem::replace(&mut label, words::key_not_working());
                tone = Tone::Caution;
            }

            let chat = model.chat;
            if !chat {
                label = words::not_a_chat_model();
                tone = Tone::Unavailable;
                detail = String::new();
            }
            let group = if !chat {
                Group::NotForChat
            } else if matches!(access, Access::Retired { .. }) {
                Group::Gone
            } else if routed_to.is_some() || key.ends_with("-latest") || key.contains("-customtools") {
                Group::MoreVersions
            } else {
                Group::Main
            };
            let pickable = chat && !matches!(access, Access::Retired { .. });
            let ordered_cost = if matches!(access, Access::Paid) { cost.unwrap_or(f64::MAX) } else { 0.0 };

            Placed {
                index,
                created: model.created,
                cost: ordered_cost,
                recommended: recommended.iter().position(|id| model_key(id) == key).unwrap_or(usize::MAX),
                offer: ModelOffer {
                    id: model.id.clone(),
                    name,
                    label,
                    detail,
                    tone,
                    access,
                    chat,
                    key_working,
                    group,
                    pickable,
                    default: key == default_key,
                    rate,
                },
            }
        })
        .collect();

    placed.sort_by(|a, b| primary(a, b).then(a.index.cmp(&b.index)));

    let mut start = 0;
    while start < placed.len() {
        let mut end = start + 1;
        while end < placed.len() && primary(&placed[start], &placed[end]) == Ordering::Equal {
            end += 1;
        }
        let run = &mut placed[start..end];
        if run.iter().all(|placed| placed.created.is_some()) {
            run.sort_by(|a, b| b.created.cmp(&a.created).then(a.index.cmp(&b.index)));
        } else if service == Service::Google {
            run.sort_by(|a, b| b.index.cmp(&a.index));
        }
        start = end;
    }

    placed.into_iter().map(|placed| placed.offer).collect()
}

/// Whether a chat can carry on with this offer: pickable, a chat model, on a working key, and
/// answering on the key's plan.
pub fn qualifies(offer: &ModelOffer) -> bool {
    offer.pickable
        && offer.chat
        && offer.key_working
        && matches!(
            offer.access,
            Access::Free { .. } | Access::Local | Access::Included | Access::FreeOrPaid | Access::Paid
        )
}

/// The offer to start with: a recommended one first, else the first qualifying `Main` offer.
pub fn suggest(offers: &[ModelOffer], service: Service) -> Option<&ModelOffer> {
    for id in plans::recommended(service) {
        let id = model_key(id);
        if let Some(offer) = offers.iter().filter(|offer| qualifies(offer)).find(|offer| model_key(&offer.id) == id) {
            return Some(offer);
        }
    }
    offers.iter().filter(|offer| offer.group == Group::Main).find(|offer| qualifies(offer))
}

/// What AI Chat's button for a pasted key continues the open chat with: the chat's own model when
/// the new key offers it, else the suggestion (V4-3). Answers the model and the button's label.
pub fn continue_label(offers: &[ModelOffer], chat_model: &str, suggested_model: &str, suggested_name: &str) -> (String, String) {
    let own = model_key(chat_model);
    if !own.is_empty() && offers.iter().any(|offer| qualifies(offer) && model_key(&offer.id) == own) {
        return (chat_model.to_string(), super::words::continue_this_chat(&super::words::this_key()));
    }
    (
        suggested_model.to_string(),
        super::words::continue_this_chat(&format!("{suggested_name} on {}", super::words::this_key())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::catalog::ListedModel;
    use crate::dates::Civil;

    const DAY: Civil = Civil { year: 2026, month: 12, day: 16 };

    fn google() -> Provider {
        crate::ai::provider::KNOWN.iter().find(|known| known.id == "google").expect("google").provider()
    }

    fn chat(id: &str) -> ListedModel {
        ListedModel { id: id.into(), name: String::new(), chat: true, ..ListedModel::default() }
    }

    fn offers(service: Service, provider: &Provider, listing: &Listing, facts: Option<&KeyFacts>) -> Vec<ModelOffer> {
        build(&OfferInputs { service, provider, listing, facts, usage: None, today: DAY })
    }

    fn with_plan(plan: Plan) -> KeyFacts {
        KeyFacts { plan, ..KeyFacts::default() }
    }

    #[test]
    fn an_anthropic_key_offers_every_claude_model_and_suggests_sonnet_first() {
        let provider = crate::ai::provider::KNOWN.iter().find(|known| known.id == "anthropic").expect("anthropic").provider();
        let listing = Listing {
            models: ["claude-haiku-5-5", "claude-opus-5-5", "claude-sonnet-5-5"].into_iter().map(chat).collect(),
            ..Listing::default()
        };
        let offers = offers(Service::Anthropic, &provider, &listing, None);
        assert_eq!(offers.len(), 3);
        for offer in &offers {
            assert!(offer.pickable, "{}", offer.id);
            assert_eq!(offer.access, Access::Paid, "{}", offer.id);
        }
        assert_eq!(suggest(&offers, Service::Anthropic).map(|offer| offer.id.as_str()), Some("claude-sonnet-5-5"));
    }

    #[test]
    fn s1_with_plan_unknown_suggests_gemini_3_8_flash() {
        let body: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/catalog/google-openai-route.json")).expect("fixture");
        let listing = super::super::listing::parse(Service::Google, &body);
        let provider = google();
        let offers = offers(Service::Google, &provider, &listing, None);

        let suggested = suggest(&offers, Service::Google).expect("suggested");
        assert_eq!(suggested.id, "gemini-3.8-flash");
        assert_eq!(suggested.label, "Free on the free plan");
        assert_eq!(suggested.detail, "If billed, about 0.5¢ a question");
        assert_eq!(suggested.tone, Tone::Neutral);

        let main: Vec<&ModelOffer> = offers.iter().filter(|offer| offer.group == Group::Main).collect();
        assert_eq!(main[0].id, "gemini-3.8-flash");

        let find = |id: &str| offers.iter().find(|offer| offer.id == id).expect(id);
        assert_eq!(find("gemini-4-neon").label, "Only if billed · about 2¢ a question");
        assert_eq!(find("gemini-4-neon").tone, Tone::Paid);
        let not_chat = offers.iter().find(|offer| offer.group == Group::NotForChat).expect("a model that cannot chat");
        assert_eq!((not_chat.label.as_str(), not_chat.tone, not_chat.detail.as_str()), ("Not a chat model", Tone::Unavailable, ""));
        assert!(!not_chat.pickable);
        assert_eq!(find("gemini-2.5-pro").label, "Google retired this model");
        assert_eq!(find("gemini-2.5-pro").group, Group::Gone);
        assert!(!find("gemini-2.5-pro").pickable);
        assert_eq!(find("gemini-2.5-flash-lite").access, Access::FreeOrPaid);
        assert_eq!(find("gemini-3.7-flash").access, Access::Routed { to: "gemini-3.8-flash".into() });
        assert_eq!(find("gemini-3.7-flash").group, Group::MoreVersions);
        assert_eq!(offers.iter().filter(|offer| offer.group == Group::NotForChat).count(), 49);
    }

    #[test]
    fn plan_decides_each_google_mark() {
        let listing = Listing {
            models: ["gemini-3.8-flash", "gemini-4-neon", "gemma-4-31b-it", "gemini-9-mystery"].map(chat).to_vec(),
            ..Listing::default()
        };
        let provider = google();
        let free = Access::Free { per_day: None, scope: FreeScope::Model };
        let table = [
            (Plan::Unknown, [Access::FreeOrPaid, Access::PaidOnly, Access::FreeOrPaid, Access::Unchecked]),
            (
                Plan::Free { since: 0, source: super::super::PlanSource::Said },
                [free.clone(), Access::NotOnPlan, free.clone(), Access::Unchecked],
            ),
            (
                Plan::Paid { since: 0, source: super::super::PlanSource::Seen },
                [Access::Paid, Access::Paid, Access::Unchecked, Access::Unchecked],
            ),
        ];

        for (plan, expected) in table {
            let facts = with_plan(plan);
            let offers = offers(Service::Google, &provider, &listing, Some(&facts));
            for (id, access) in ["gemini-3.8-flash", "gemini-4-neon", "gemma-4-31b-it", "gemini-9-mystery"].iter().zip(expected) {
                let offer = offers.iter().find(|offer| offer.id == *id).expect(id);
                assert_eq!(offer.access, access, "{plan:?} {id}");
            }
        }

        let facts = with_plan(Plan::Paid { since: 0, source: super::super::PlanSource::Said });
        let offers = offers(Service::Google, &provider, &listing, Some(&facts));
        let gemma = offers.iter().find(|offer| offer.id == "gemma-4-31b-it").expect("gemma");
        assert_eq!(gemma.label, "Google lists no paid price for Gemma");
    }

    #[test]
    fn a_failing_key_is_never_suggested() {
        let listing = Listing { models: vec![chat("gemini-3.8-flash"), chat("gemini-3.6-flash")], ..Listing::default() };
        let provider = google();
        for verdict in [Verdict::NotAccepted, Verdict::NoCredit, Verdict::SpendLimit] {
            let facts = KeyFacts { verdict: Some(verdict), ..KeyFacts::default() };
            let offers = offers(Service::Google, &provider, &listing, Some(&facts));
            assert_eq!(suggest(&offers, Service::Google), None, "{verdict:?}");
            assert!(offers.iter().all(|offer| offer.label == "This key isn't working right now" && offer.pickable));
            assert_eq!(offers[0].access, Access::FreeOrPaid);
        }
    }

    #[test]
    fn own_average_replaces_the_standard_question_after_five_answers() {
        let rate = Rate { input: 1.0, output: 10.0 };
        let standard = (3_000.0 * 1.0 + 800.0 * 10.0) / 1_000_000.0;
        assert!((question_cost(rate, None) - standard).abs() < 1e-12);

        let four = Spent { answers: 4, input: 40_000, output: 4_000, ..Spent::default() };
        assert!((question_cost(rate, Some(&four)) - standard).abs() < 1e-12);

        let five = Spent { answers: 5, input: 50_000, output: 5_000, ..Spent::default() };
        let own = (10_000.0 * 1.0 + 1_000.0 * 10.0) / 1_000_000.0;
        assert!((question_cost(rate, Some(&five)) - own).abs() < 1e-12);

        let window = crate::ai::ledger::Window::from(five);
        let usage = crate::ai::ledger::Usage {
            provider: "openai".into(),
            all: window,
            today: window,
            month: window,
            month_to_date: window,
            models: vec![crate::ai::ledger::ModelUsage { model: "gpt-6-luna".into(), label: "gpt-6-luna".into(), window }],
            first: 0,
            last: 0,
        };
        let provider = Provider { id: "openai".into(), base_url: "https://api.openai.com/v1".into(), ..Provider::default() };
        let listing = Listing { models: vec![chat("gpt-6-luna")], ..Listing::default() };
        let offers = build(&OfferInputs {
            service: Service::OpenAi,
            provider: &provider,
            listing: &listing,
            facts: None,
            usage: Some(&usage),
            today: DAY,
        });
        let luna = Rate { input: 0.1, output: 0.5 };
        assert_eq!(offers[0].label, words::question(question_cost(luna, Some(&five))));
        assert_ne!(offers[0].label, words::question(question_cost(luna, None)));
    }

    #[test]
    fn unchecked_and_paid_only_are_never_suggested() {
        let listing = Listing {
            models: vec![chat("gemini-4-neon"), chat("gemini-9-mystery"), chat("gemini-3.7-flash"), chat("gemini-2.5-pro")],
            ..Listing::default()
        };
        let provider = google();
        let offers = offers(Service::Google, &provider, &listing, None);
        assert_eq!(suggest(&offers, Service::Google), None);

        let facts = with_plan(Plan::Free { since: 0, source: super::super::PlanSource::Seen });
        let offers = self::offers(Service::Google, &provider, &listing, Some(&facts));
        assert_eq!(suggest(&offers, Service::Google), None);
    }

    #[test]
    fn google_ties_go_newest_first() {
        let listing = Listing {
            models: vec![chat("gemini-9-older"), chat("gemini-9-newer"), chat("gemini-3.6-flash"), chat("gemini-3.8-flash")],
            ..Listing::default()
        };
        let provider = google();
        let ids: Vec<String> = offers(Service::Google, &provider, &listing, None).into_iter().map(|offer| offer.id).collect();
        assert_eq!(ids, ["gemini-3.8-flash", "gemini-3.6-flash", "gemini-9-newer", "gemini-9-older"]);

        let provider = Provider { id: "openai".into(), base_url: "https://api.openai.com/v1".into(), ..Provider::default() };
        let dated = Listing {
            models: vec![
                ListedModel { created: Some(1), ..chat("gpt-x-one") },
                ListedModel { created: Some(2), ..chat("gpt-x-two") },
            ],
            ..Listing::default()
        };
        let ids: Vec<String> = offers(Service::OpenAi, &provider, &dated, None).into_iter().map(|offer| offer.id).collect();
        assert_eq!(ids, ["gpt-x-two", "gpt-x-one"]);

        let undated = Listing { models: vec![chat("gpt-x-one"), chat("gpt-x-two")], ..Listing::default() };
        let ids: Vec<String> = offers(Service::OpenAi, &provider, &undated, None).into_iter().map(|offer| offer.id).collect();
        assert_eq!(ids, ["gpt-x-one", "gpt-x-two"]);
    }
}
