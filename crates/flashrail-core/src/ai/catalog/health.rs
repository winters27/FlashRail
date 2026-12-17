//! Whether a conversation's model still works with the keys configured now, and the ways forward.

use std::collections::BTreeMap;

use chrono::TimeZone;

use super::effort;
use super::naming::{self, KeyName};
use super::offers::{self, OfferInputs};
use super::{
    listing, model_key, plans, recognize, settings_key, words, Access, Fix, FixAction, Health, KeyFacts, ModelOffer,
    Plan, PlanChoice, PlanSource, Refused, Service, Standing, Verdict, Who, SETTINGS_KEYS,
};
use crate::ai::chat::Answerer;
use crate::ai::provider::{short_model, Provider};
use crate::dates::Civil;

const LISTING_FRESH_FOR: i64 = 7 * 86_400;

/// Everything a standing is worked out from.
pub struct HealthInputs<'a> {
    pub answerer: Option<&'a Answerer>,
    pub default: Option<&'a Provider>,
    pub providers: &'a [Provider],
    pub facts: &'a BTreeMap<String, KeyFacts>,
    pub today: Civil,
    pub now: i64,
    pub scoped_to_default: bool,
    /// Each provider's offers from `all_offers`, so many standings share one build; built here when absent.
    pub offers: Option<&'a BTreeMap<String, Vec<ModelOffer>>>,
}

struct Target<'a> {
    provider_id: String,
    model: String,
    provider: Option<&'a Provider>,
}

fn target<'a>(inputs: &HealthInputs<'a>) -> Option<Target<'a>> {
    match inputs.answerer {
        Some(answerer) => Some(Target {
            provider_id: answerer.provider.clone(),
            model: answerer.model.clone(),
            provider: inputs.providers.iter().find(|provider| provider.id == answerer.provider),
        }),
        None => inputs.default.map(|default| Target {
            provider_id: default.id.clone(),
            model: default.model.clone(),
            provider: inputs.providers.iter().find(|provider| provider.id == default.id).or(Some(default)),
        }),
    }
}

fn facts_for<'a>(inputs: &HealthInputs<'a>, provider: &Provider) -> Option<&'a KeyFacts> {
    let facts = inputs.facts.get(&provider.id)?;
    let key = provider.api_key.trim();
    let foreign = !key.is_empty() && !facts.fingerprint.is_empty() && facts.fingerprint != recognize::fingerprint(key);
    (!foreign).then_some(facts)
}

fn health_of(inputs: &HealthInputs, target: Option<&Target>) -> (Health, Option<i64>) {
    if inputs.providers.is_empty() {
        return (Health::NoKey, None);
    }
    let Some(target) = target else {
        return (Health::NoKey, None);
    };
    let Some(provider) = target.provider else {
        return (Health::KeyRemoved, None);
    };
    let service = Service::of(provider);

    let key = model_key(&target.model);
    let facts = facts_for(inputs, provider);
    let refused = |kind: Refused| {
        facts.and_then(|facts| facts.refused.get(&key)).filter(|(refused, _)| *refused == kind).map(|(_, at)| *at)
    };

    if let Some(facts) = facts {
        match facts.verdict {
            Some(Verdict::NotAccepted) => return (Health::KeyRejected, Some(facts.verdict_at)),
            Some(Verdict::NoCredit) => return (Health::NoCredit, Some(facts.verdict_at)),
            Some(Verdict::SpendLimit) => return (Health::SpendLimit, Some(facts.verdict_at)),
            _ => {}
        }
    }

    if let Some(at) = refused(Refused::NotOnPlan) {
        return (Health::NotOnPlan, Some(at));
    }
    if service == Service::Google && plans::google_tier(&key) == plans::GoogleTier::PaidOnly {
        if let Some(Plan::Free { since, source }) = facts.map(|facts| facts.plan) {
            return (Health::NotOnPlan, (source == PlanSource::Seen).then_some(since));
        }
    }

    if let Some(facts) = facts.filter(|facts| facts.limited_until.get(&key).is_some_and(|until| *until > inputs.now)) {
        return (Health::DailyLimit, facts.limited_at.get(&key).copied());
    }

    if service == Service::Google && plans::retired(&key, inputs.today).is_some() {
        return (Health::Retired, refused(Refused::NotFound));
    }

    if let Some(at) = refused(Refused::NotFound) {
        return (Health::NotFound, Some(at));
    }

    if let Some(facts) = facts {
        if let Some(listing) = &facts.listing {
            let fresh = inputs.now - listing.at < LISTING_FRESH_FOR;
            let unlisted = listing.unlisted || facts.verdict == Some(Verdict::AcceptedUnlisted);
            let missing = !listing.models.iter().any(|model| model_key(&model.id) == key);
            if fresh && !unlisted && !key.is_empty() && missing {
                return (Health::NotListed, None);
            }
        }
    }

    (Health::Works, None)
}

fn listing_of(inputs: &HealthInputs, provider: &Provider) -> Option<super::Listing> {
    if Service::of(provider) == Service::ClaudeCode {
        return Some(listing::claude_code_listing());
    }
    facts_for(inputs, provider).and_then(|facts| facts.listing.clone())
}

fn model_name(inputs: &HealthInputs, target: &Target) -> String {
    let key = model_key(&target.model);
    let listed = target
        .provider
        .and_then(|provider| listing_of(inputs, provider))
        .and_then(|listing| listing.models.into_iter().find(|model| model_key(&model.id) == key))
        .map(|model| model.name)
        .filter(|name| !name.trim().is_empty());
    if let Some(name) = listed {
        return name;
    }
    let google = target.provider.is_some_and(|provider| Service::of(provider) == Service::Google);
    if google && !target.model.trim().is_empty() {
        return words::google_model_name(&target.model);
    }
    let wire = target.provider.map(|provider| provider.wire).unwrap_or_default();
    let short = short_model(wire, &target.model);
    if !short.is_empty() {
        return short;
    }
    provider_name(target)
}

fn provider_name(target: &Target) -> String {
    match target.provider {
        Some(provider) if !provider.name.trim().is_empty() => provider.name.clone(),
        Some(provider) => Service::of(provider).name().to_string(),
        None => naming::name_of_id(&target.provider_id),
    }
}

fn built_offers(inputs: &HealthInputs, provider: &Provider) -> Option<Vec<ModelOffer>> {
    let listing = listing_of(inputs, provider)?;
    Some(offers::build(&OfferInputs {
        service: Service::of(provider),
        provider,
        listing: &listing,
        facts: facts_for(inputs, provider),
        usage: None,
        today: inputs.today,
    }))
}

/// Every provider's offers, built once to hand to many standings as `HealthInputs::offers`.
pub fn all_offers(inputs: &HealthInputs) -> BTreeMap<String, Vec<ModelOffer>> {
    inputs
        .providers
        .iter()
        .filter_map(|provider| built_offers(inputs, provider).map(|built| (provider.id.clone(), built)))
        .collect()
}

fn is_free(access: &Access) -> bool {
    matches!(access, Access::Free { .. } | Access::Local | Access::Included | Access::FreeOrPaid)
}

/// The key can no longer ask this model: a limit not yet over, or a refusal learned for it.
fn held_back(inputs: &HealthInputs, provider: &Provider, offer: &ModelOffer) -> bool {
    let key = model_key(&offer.id);
    facts_for(inputs, provider).is_some_and(|facts| {
        facts.refused.contains_key(&key) || facts.limited_until.get(&key).is_some_and(|until| *until > inputs.now)
    })
}

fn offers_of(inputs: &HealthInputs, provider: &Provider) -> Vec<ModelOffer> {
    let built = match inputs.offers {
        Some(all) => all.get(&provider.id).cloned(),
        None => built_offers(inputs, provider),
    };
    built
        .unwrap_or_default()
        .into_iter()
        .filter(|offer| !held_back(inputs, provider, offer))
        .collect()
}

fn suggestion(
    inputs: &HealthInputs,
    providers: &[&Provider],
    skip: Option<(&str, &str)>,
    free_only: bool,
) -> Option<(String, ModelOffer)> {
    for provider in providers {
        let kept: Vec<ModelOffer> = offers_of(inputs, provider)
            .into_iter()
            .filter(|offer| skip.is_none_or(|(id, model)| !(provider.id == id && model_key(&offer.id) == model)))
            .filter(|offer| !free_only || is_free(&offer.access))
            .collect();
        if let Some(offer) = offers::suggest(&kept, Service::of(provider)) {
            return Some((provider.id.clone(), offer.clone()));
        }
    }
    None
}

/// Where a chat, or new chats, carry on once their key can no longer answer at all (removed,
/// refused, or unable to chat): the same model on another key of the same keyed service first,
/// then the suggestion over that service's keys, then over the rest of `among`, each in order.
/// Any other service takes the suggestion over `among`.
pub fn continuation(
    inputs: &HealthInputs,
    chat_model: &str,
    service: Option<Service>,
    among: &[&Provider],
) -> Option<(String, ModelOffer)> {
    let Some(service) = service.filter(|service| Service::KEYED.contains(service)) else {
        return suggestion(inputs, among, None, false);
    };
    let (same, rest): (Vec<&Provider>, Vec<&Provider>) =
        among.iter().copied().partition(|provider| Service::of(provider) == service);
    let own = model_key(chat_model);
    if !own.is_empty() {
        for provider in &same {
            if let Some(offer) = offers_of(inputs, provider)
                .into_iter()
                .find(|offer| model_key(&offer.id) == own && offers::qualifies(offer))
            {
                return Some((provider.id.clone(), offer));
            }
        }
    }
    suggestion(inputs, &same, None, false).or_else(|| suggestion(inputs, &rest, None, false))
}

fn continue_fix(found: Option<(String, ModelOffer)>, scoped: bool, names: &BTreeMap<String, KeyName>) -> Option<Fix> {
    let (provider, offer) = found?;
    let cost = offer.rate.map(|rate| offers::question_cost(rate, None));
    let model = offer.id.clone();
    let name = words::model_on_key(&offer.name, names.get(&provider).and_then(|name| name.qualifier.as_ref()));
    Some(if scoped {
        let note = words::access_note(&offer.access, cost);
        Fix { label: words::use_for_new_chats(&name, note.as_deref()), action: FixAction::SetDefault { provider, model } }
    } else {
        let note = words::continue_note(&offer.access, cost);
        Fix { label: words::continue_with(&name, note.as_deref()), action: FixAction::Switch { provider, model } }
    })
}

/// The service a target's key belongs to: its configured key's, else the one its id names.
fn target_service(target: &Target) -> Option<Service> {
    target.provider.map(Service::of).or_else(|| Service::of_id(&target.provider_id))
}

fn fixes(inputs: &HealthInputs, health: Health, target: Option<&Target>, scoped: bool) -> Vec<Fix> {
    let add_a_key = || Fix { label: words::add_a_key(), action: FixAction::OpenSettings { section: SETTINGS_KEYS.to_string() } };
    let choose = || Fix { label: words::choose_another_model(), action: FixAction::OpenPicker };
    let names = naming::key_names(inputs.providers);
    let continuing = |found: Option<(String, ModelOffer)>| continue_fix(found, scoped, &names);
    let own_id = target.map(|target| target.provider_id.as_str()).unwrap_or_default();
    let own_model = target.map(|target| model_key(&target.model)).unwrap_or_default();
    let chat_model = target.map(|target| target.model.as_str()).unwrap_or_default();
    let own_service = target.and_then(target_service);
    let service = target.and_then(|target| target.provider).map(Service::of);
    let everyone: Vec<&Provider> = inputs.providers.iter().collect();
    let others: Vec<&Provider> = inputs.providers.iter().filter(|provider| provider.id != own_id).collect();
    let own_first: Vec<&Provider> = inputs
        .providers
        .iter()
        .filter(|provider| provider.id == own_id)
        .chain(inputs.providers.iter().filter(|provider| provider.id != own_id))
        .collect();
    let skip_own = Some((own_id, own_model.as_str()));
    let billing = |label: String| {
        service.and_then(Service::billing_page).map(|url| Fix { label, action: FixAction::OpenUrl { url: url.to_string() } })
    };

    let list: Vec<Option<Fix>> = match health {
        Health::Works => Vec::new(),
        Health::NoKey => vec![
            Service::Google.key_page().map(|url| Fix {
                label: words::get_a_gemini_key(),
                action: FixAction::OpenUrl { url: url.to_string() },
            }),
            Some(add_a_key()),
        ],
        Health::KeyRemoved => vec![continuing(continuation(inputs, chat_model, own_service, &everyone)), Some(add_a_key())],
        Health::KeyRejected => vec![
            Some(Fix { label: words::check_key(), action: FixAction::OpenSettings { section: settings_key(own_id) } }),
            continuing(continuation(inputs, chat_model, own_service, &others)),
        ],
        Health::NoCredit => vec![billing(words::add_credit()), continuing(suggestion(inputs, &everyone, None, true))],
        Health::SpendLimit => vec![billing(words::change_limit()), continuing(suggestion(inputs, &everyone, None, true))],
        Health::NotOnPlan | Health::DailyLimit => {
            vec![continuing(suggestion(inputs, &own_first, skip_own, true)), Some(choose())]
        }
        Health::Retired | Health::NotFound => {
            vec![continuing(suggestion(inputs, &own_first, skip_own, false)), Some(choose())]
        }
        Health::NotListed => vec![Some(choose())],
    };
    list.into_iter().flatten().collect()
}

fn local_offset(at: i64) -> i32 {
    chrono::Local
        .timestamp_opt(at, 0)
        .single()
        .map_or(0, |moment| moment.offset().local_minus_utc())
}

fn standing_of(inputs: &HealthInputs, target: Option<&Target>) -> Standing {
    let scoped = inputs.scoped_to_default || inputs.answerer.is_none();
    let (health, learned_at) = health_of(inputs, target);
    let name = target.map(|target| model_name(inputs, target)).unwrap_or_default();
    let names = naming::key_names(inputs.providers);
    let on_key = match (health, target) {
        (Health::Retired, _) | (_, None) => name.clone(),
        (_, Some(target)) => {
            words::model_on_key(&name, names.get(&target.provider_id).and_then(|name| name.qualifier.as_ref()))
        }
    };
    let service = target.and_then(|target| target.provider).map_or(Service::Custom, Service::of);
    let back_at = target
        .and_then(|target| {
            let provider = target.provider?;
            facts_for(inputs, provider)?.limited_until.get(&model_key(&target.model)).copied()
        })
        .map(|until| words::clock_words(until, local_offset(until)))
        .unwrap_or_default();

    Standing {
        health,
        word: words::health_word(health, &name),
        sentence: words::health_sentence(health, service, &on_key, &back_at, scoped),
        fixes: fixes(inputs, health, target, scoped),
        blocks_send: matches!(health, Health::NoKey | Health::KeyRemoved),
        learned_at,
    }
}

/// Whether whoever answers next can (4.8, R10, R27, R30, R36, R37).
pub fn standing(inputs: &HealthInputs) -> Standing {
    standing_of(inputs, target(inputs).as_ref())
}

/// The name a person reads for the model that answers: the key's listing name, a readable
/// Google name, or the id without its publisher; `None` with no answerer and no default.
pub fn model_name_of(inputs: &HealthInputs) -> Option<String> {
    target(inputs).map(|target| model_name(inputs, &target))
}

/// Who answers a conversation and how that stands; `None` with no answerer and no default.
pub fn who(inputs: &HealthInputs) -> Option<Who> {
    let target = target(inputs)?;
    let model_name = model_name(inputs, &target);
    let follows_default = inputs.answerer.is_none();
    let mut standing = standing_of(inputs, Some(&target));
    if follows_default && standing.health == Health::Retired {
        standing.sentence = words::retired_here_and_new(&model_name);
    }
    let service = target.provider.map(Service::of);
    let on_this_pc = target.provider.is_some_and(|provider| offers::on_this_pc(&provider.base_url));
    let plan = target
        .provider
        .and_then(|provider| facts_for(inputs, provider))
        .map_or(PlanChoice::Unknown, |facts| facts.plan.choice());
    let chosen = match inputs.answerer {
        Some(answerer) => answerer.effort,
        None => target.provider.and_then(|provider| provider.effort),
    };
    let band = target.provider.and_then(|provider| {
        let key = model_key(&target.model);
        let built = match inputs.offers {
            Some(all) => all.get(&provider.id).cloned(),
            None => built_offers(inputs, provider),
        };
        let access = built
            .as_ref()
            .and_then(|built| built.iter().find(|offer| model_key(&offer.id) == key))
            .map(|offer| offer.access.clone());
        effort::band_for(provider, &target.model, chosen, facts_for(inputs, provider), access.as_ref())
    });
    let effort = band.as_ref().and_then(|band| band.shown).map(words::effort_word).unwrap_or_default();
    Some(Who {
        provider_id: target.provider_id.clone(),
        provider_name: provider_name(&target),
        model: target.model.clone(),
        line: if follows_default { format!("Next answer: {model_name}") } else { model_name.clone() },
        model_name,
        standing,
        follows_default,
        plan,
        place: service.map(|service| words::answer_place(service, on_this_pc)).unwrap_or_default(),
        local: service == Some(Service::Local),
        effort,
        band,
        key: naming::key_names(inputs.providers)
            .remove(&target.provider_id)
            .map(|name| name.key)
            .unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::catalog::{ListedModel, Listing};

    const DAY: Civil = Civil { year: 2026, month: 12, day: 16 };
    const NOW: i64 = 1_797_400_000;

    fn listed(id: &str, name: &str) -> ListedModel {
        ListedModel { id: id.into(), name: name.into(), chat: true, ..ListedModel::default() }
    }

    fn google() -> Provider {
        let mut provider = crate::ai::provider::KNOWN.iter().find(|known| known.id == "google").expect("google").provider();
        provider.api_key = format!("AIza{}", "x".repeat(35));
        provider.model = "gemini-3.8-flash".into();
        provider
    }

    fn openai() -> Provider {
        let mut provider = crate::ai::provider::KNOWN.iter().find(|known| known.id == "openai").expect("openai").provider();
        provider.api_key = format!("sk-proj-{}", "y".repeat(40));
        provider.model = "gpt-6-luna".into();
        provider
    }

    fn anthropic() -> Provider {
        let mut provider = crate::ai::provider::KNOWN.iter().find(|known| known.id == "anthropic").expect("anthropic").provider();
        provider.api_key = format!("sk-ant-{}", "z".repeat(40));
        provider
    }

    fn google_facts() -> KeyFacts {
        KeyFacts {
            listing: Some(Listing {
                at: NOW - 3_600,
                models: vec![
                    listed("gemini-2.5-pro", "Gemini 2.5 Pro"),
                    listed("gemini-3.6-flash", "Gemini 3.6 Flash"),
                    listed("gemini-3.8-flash", "Gemini 3.8 Flash"),
                    listed("gemini-4-neon", "Gemini 4 Neon"),
                ],
                ..Listing::default()
            }),
            ..KeyFacts::default()
        }
    }

    fn openai_facts() -> KeyFacts {
        KeyFacts {
            listing: Some(Listing { at: NOW - 3_600, models: vec![listed("gpt-6-luna", "GPT-6 Luna")], ..Listing::default() }),
            ..KeyFacts::default()
        }
    }

    struct Case {
        providers: Vec<Provider>,
        facts: BTreeMap<String, KeyFacts>,
        answerer: Option<Answerer>,
    }

    impl Case {
        fn new(answerer: Option<(&str, &str)>) -> Self {
            let mut facts = BTreeMap::new();
            facts.insert("google".to_string(), google_facts());
            facts.insert("openai".to_string(), openai_facts());
            Case {
                providers: vec![google(), openai()],
                facts,
                answerer: answerer.map(|(provider, model)| Answerer { provider: provider.into(), model: model.into(), effort: None }),
            }
        }

        fn facts(mut self, id: &str, change: impl FnOnce(&mut KeyFacts)) -> Self {
            change(self.facts.entry(id.to_string()).or_default());
            self
        }

        fn inputs(&self) -> HealthInputs<'_> {
            HealthInputs {
                answerer: self.answerer.as_ref(),
                default: self.providers.first(),
                providers: &self.providers,
                facts: &self.facts,
                today: DAY,
                now: NOW,
                scoped_to_default: false,
                offers: None,
            }
        }

        fn standing(&self) -> Standing {
            standing(&self.inputs())
        }
    }

    fn switch(provider: &str, model: &str) -> FixAction {
        FixAction::Switch { provider: provider.into(), model: model.into() }
    }

    #[test]
    fn each_health_row_and_its_fixes() {
        let mut empty = Case::new(None);
        empty.providers.clear();
        let said = empty.standing();
        assert_eq!(said.health, Health::NoKey);
        assert_eq!(said.word, "No AI key yet");
        assert_eq!(
            said.sentence,
            "Add an API key to start chatting. Google AI Studio gives one with a free plan in most countries."
        );
        assert_eq!(
            said.fixes,
            vec![
                Fix {
                    label: "Get a Gemini key".into(),
                    action: FixAction::OpenUrl { url: "https://aistudio.google.com/apikey".into() }
                },
                Fix { label: "Add a key".into(), action: FixAction::OpenSettings { section: "ai:keys".into() } },
            ]
        );

        let said = Case::new(Some(("gone", "gemini-3.8-flash"))).standing();
        assert_eq!((said.health, said.word.as_str()), (Health::KeyRemoved, "Key removed"));
        assert_eq!(said.fixes.len(), 2);
        assert_eq!(said.fixes[0].action, switch("google", "gemini-3.8-flash"));
        assert_eq!(said.fixes[1].label, "Add a key");

        let mut claude = Case::new(Some(("anthropic", "claude-opus-5-5")));
        claude.providers.push(anthropic());
        let said = claude.standing();
        assert_eq!(said.health, Health::Works);
        assert!(said.fixes.is_empty() && !said.blocks_send);

        let said = Case::new(Some(("google", "gemini-3.8-flash")))
            .facts("google", |facts| facts.verdict = Some(Verdict::NotAccepted))
            .standing();
        assert_eq!((said.health, said.word.as_str()), (Health::KeyRejected, "Key not accepted"));
        assert_eq!(said.fixes[0], Fix { label: "Check key".into(), action: FixAction::OpenSettings { section: "ai:key:google".into() } });
        assert_eq!(said.fixes[1].action, switch("openai", "gpt-6-luna"));

        let said = Case::new(Some(("openai", "gpt-6-luna")))
            .facts("openai", |facts| facts.verdict = Some(Verdict::NoCredit))
            .standing();
        assert_eq!((said.health, said.word.as_str()), (Health::NoCredit, "Out of credit"));
        assert_eq!(
            said.sentence,
            "OpenAI says this account is out of credit. Add credit, or continue this chat on a free model."
        );
        assert_eq!(
            said.fixes[0].action,
            FixAction::OpenUrl { url: "https://platform.openai.com/settings/organization/billing".into() }
        );
        assert_eq!(said.fixes[1].label, "Continue with Gemini 3.8 Flash · free plan");
        assert_eq!(said.fixes[1].action, switch("google", "gemini-3.8-flash"));

        let said = Case::new(Some(("openai", "gpt-6-luna")))
            .facts("openai", |facts| facts.verdict = Some(Verdict::SpendLimit))
            .standing();
        assert_eq!((said.health, said.word.as_str()), (Health::SpendLimit, "Spend limit reached"));
        assert_eq!(said.fixes[0].label, "Change limit");
        assert_eq!(said.fixes[1].action, switch("google", "gemini-3.8-flash"));

        let said = Case::new(Some(("google", "gemini-4-neon")))
            .facts("google", |facts| facts.plan = Plan::Free { since: NOW, source: PlanSource::Said })
            .standing();
        assert_eq!((said.health, said.word.as_str()), (Health::NotOnPlan, "Not on free plan"));
        assert_eq!(said.fixes[0].label, "Continue with Gemini 3.8 Flash · free plan");
        assert_eq!(said.fixes[1].action, FixAction::OpenPicker);

        let said = Case::new(Some(("google", "gemini-3.8-flash")))
            .facts("google", |facts| {
                facts.limited_until.insert("gemini-3.8-flash".into(), NOW + 3_600);
            })
            .standing();
        assert_eq!((said.health, said.word.as_str()), (Health::DailyLimit, "Free limit reached"));
        assert!(said.sentence.starts_with("You've used today's free questions for Gemini 3.8 Flash. They come back at "));
        assert_eq!(said.fixes[0].action, switch("google", "gemini-3.6-flash"));
        assert_eq!(said.fixes[1].action, FixAction::OpenPicker);

        let said = Case::new(Some(("google", "gemini-2.5-pro"))).standing();
        assert_eq!((said.health, said.word.as_str()), (Health::Retired, "Model retired"));
        assert_eq!(said.sentence, "Google retired Gemini 2.5 Pro. Your next message may fail or be answered by a different model.");
        assert_eq!(said.fixes[0].action, switch("google", "gemini-3.8-flash"));
        assert_eq!(said.fixes[1].label, "Choose another model");

        let said = Case::new(Some(("google", "gemini-3.6-flash")))
            .facts("google", |facts| {
                facts.refused.insert("gemini-3.6-flash".into(), (Refused::NotFound, NOW - 60));
            })
            .standing();
        assert_eq!((said.health, said.word.as_str()), (Health::NotFound, "Not found"));
        assert_eq!(said.learned_at, Some(NOW - 60));
        assert_eq!(said.fixes[0].action, switch("google", "gemini-3.8-flash"));

        let said = Case::new(Some(("google", "gemini-0-gone"))).standing();
        assert_eq!((said.health, said.word.as_str()), (Health::NotListed, "No longer listed"));
        assert_eq!(said.fixes, vec![Fix { label: "Choose another model".into(), action: FixAction::OpenPicker }]);

        let said = Case::new(Some(("google", "gemini-0-gone")))
            .facts("google", |facts| facts.verdict = Some(Verdict::AcceptedUnlisted))
            .standing();
        assert_eq!(said.health, Health::Works);

        let said = Case::new(Some(("google", "gemini-3.8-flash"))).standing();
        assert_eq!((said.health, said.word.as_str()), (Health::Works, "Gemini 3.8 Flash"));
        assert!(said.fixes.is_empty());
        assert_eq!(said.sentence, "");
    }

    const WORK: &str = "google-1797400000";

    fn with_work_key(mut case: Case) -> Case {
        let mut work = google();
        work.id = WORK.into();
        work.name = "Work".into();
        work.api_key = format!("AIza{}", "w".repeat(35));
        case.providers.push(work);
        case.facts.insert(WORK.to_string(), google_facts());
        case
    }

    #[test]
    fn a_dead_keys_chat_continues_on_its_own_service() {
        let mut removed = with_work_key(Case::new(Some(("google", "gemini-3.6-flash"))));
        removed.providers.retain(|provider| provider.id != "google");
        let said = removed.standing();
        assert_eq!(said.health, Health::KeyRemoved);
        assert_eq!(said.fixes[0].action, switch(WORK, "gemini-3.6-flash"), "a removed key's chat keeps its model on the other Google key");

        let rejected = with_work_key(Case::new(Some(("google", "gemini-3.6-flash"))))
            .facts("google", |facts| facts.verdict = Some(Verdict::NotAccepted));
        let said = rejected.standing();
        assert_eq!(said.health, Health::KeyRejected);
        assert_eq!(said.fixes[1].action, switch(WORK, "gemini-3.6-flash"));
        assert_eq!(said.fixes[1].label, "Continue with Gemini 3.6 Flash on Work · free plan", "the fix names the key it continues on");

        let free_work = with_work_key(Case::new(Some(("google", "gemini-4-neon"))))
            .facts("google", |facts| facts.verdict = Some(Verdict::NotAccepted))
            .facts(WORK, |facts| facts.plan = Plan::Free { since: NOW, source: PlanSource::Said });
        let said = free_work.standing();
        assert_eq!(said.fixes[1].action, switch(WORK, "gemini-3.8-flash"), "a paid-only model is not carried to a free-plan key");

        let both_limited = with_work_key(Case::new(Some(("google", "gemini-3.8-flash"))))
            .facts("google", |facts| facts.verdict = Some(Verdict::NotAccepted))
            .facts(WORK, |facts| {
                facts.limited_until.insert("gemini-3.8-flash".into(), NOW + 3_600);
            });
        let said = both_limited.standing();
        let FixAction::Switch { provider, model } = &said.fixes[1].action else {
            panic!("a switch: {:?}", said.fixes);
        };
        assert_eq!(provider, WORK);
        assert_ne!(model, "gemini-3.8-flash", "a model the other key has hit its limit on is not offered");

        let limited = with_work_key(Case::new(Some(("google", "gemini-3.8-flash")))).facts("google", |facts| {
            facts.limited_until.insert("gemini-3.8-flash".into(), NOW + 3_600);
        });
        let said = limited.standing();
        assert_eq!(said.health, Health::DailyLimit);
        assert!(
            said.sentence.starts_with("You've used today's free questions for Gemini 3.8 Flash on your key ending xxxx."),
            "the sentence names the key: {}",
            said.sentence
        );
        assert_eq!(
            said.fixes[0].action,
            switch("google", "gemini-3.6-flash"),
            "a daily limit stays on the same free key instead of moving to another account"
        );
    }

    #[test]
    fn only_no_key_or_a_removed_key_blocks() {
        let mut empty = Case::new(None);
        empty.providers.clear();
        let mut claude = Case::new(Some(("anthropic", "claude-opus-5-5")));
        claude.providers.push(anthropic());
        let cases = vec![
            empty,
            Case::new(Some(("gone", "gemini-3.8-flash"))),
            claude,
            Case::new(Some(("google", "gemini-3.8-flash"))).facts("google", |facts| facts.verdict = Some(Verdict::NotAccepted)),
            Case::new(Some(("google", "gemini-3.8-flash"))).facts("google", |facts| facts.verdict = Some(Verdict::NoCredit)),
            Case::new(Some(("google", "gemini-3.8-flash"))).facts("google", |facts| facts.verdict = Some(Verdict::SpendLimit)),
            Case::new(Some(("google", "gemini-2.5-pro"))),
            Case::new(Some(("google", "gemini-0-gone"))),
            Case::new(Some(("google", "gemini-3.8-flash"))),
        ];
        for case in cases {
            let said = case.standing();
            let blocks = matches!(said.health, Health::NoKey | Health::KeyRemoved);
            assert_eq!(said.blocks_send, blocks, "{:?}", said.health);
        }
    }

    #[test]
    fn the_key_comes_before_the_model_in_standing_order() {
        let said = Case::new(Some(("google", "gemini-2.5-pro")))
            .facts("google", |facts| {
                facts.verdict = Some(Verdict::NotAccepted);
                facts.refused.insert("gemini-2.5-pro".into(), (Refused::NotFound, NOW));
            })
            .standing();
        assert_eq!(said.health, Health::KeyRejected);

        let said = Case::new(Some(("google", "gemini-4-neon")))
            .facts("google", |facts| {
                facts.verdict = Some(Verdict::NoCredit);
                facts.refused.insert("gemini-4-neon".into(), (Refused::NotOnPlan, NOW));
            })
            .standing();
        assert_eq!(said.health, Health::NoCredit);

        let said = Case::new(Some(("google", "gemini-2.5-pro")))
            .facts("google", |facts| {
                facts.limited_until.insert("gemini-2.5-pro".into(), NOW + 60);
            })
            .standing();
        assert_eq!(said.health, Health::DailyLimit);

        let said = Case::new(Some(("google", "gemini-4-neon")))
            .facts("google", |facts| {
                facts.refused.insert("gemini-4-neon".into(), (Refused::NotOnPlan, NOW));
                facts.limited_until.insert("gemini-4-neon".into(), NOW + 60);
            })
            .standing();
        assert_eq!(said.health, Health::NotOnPlan);
    }

    #[test]
    fn a_retired_model_with_a_learned_404_carries_its_time() {
        let said = Case::new(Some(("google", "gemini-2.5-pro")))
            .facts("google", |facts| {
                facts.refused.insert("gemini-2.5-pro".into(), (Refused::NotFound, 1_234));
            })
            .standing();
        assert_eq!(said.health, Health::Retired);
        assert_eq!(said.learned_at, Some(1_234));

        let said = Case::new(Some(("google", "gemini-2.5-pro"))).standing();
        assert_eq!(said.learned_at, None);
    }

    #[test]
    fn anthropics_openai_endpoint_on_the_openai_wire_still_chats() {
        let compatible = Provider {
            id: "custom-1".into(),
            name: "Claude via OpenAI SDK".into(),
            wire: crate::ai::provider::Wire::OpenAi,
            base_url: "https://api.anthropic.com/v1/".into(),
            api_key: format!("sk-ant-{}", "z".repeat(40)),
            model: "claude-opus-5-5".into(),
            effort: None,
        };
        assert_eq!(Service::of(&compatible), Service::Anthropic);

        let mut case = Case::new(Some(("custom-1", "claude-opus-5-5")));
        case.providers.push(compatible.clone());
        let said = case.standing();
        assert_eq!(said.health, Health::Works);
        assert!(!said.blocks_send);

        let listing = Listing { models: vec![listed("claude-opus-5-5", "Claude Opus 5.5")], ..Listing::default() };
        let built = offers::build(&OfferInputs {
            service: Service::Anthropic,
            provider: &compatible,
            listing: &listing,
            facts: None,
            usage: None,
            today: DAY,
        });
        assert_eq!(built[0].access, Access::Paid);
        assert!(built[0].pickable);

        let mut claude = Case::new(Some(("anthropic", "claude-opus-5-5")));
        claude.providers.push(anthropic());
        assert_eq!(claude.standing().health, Health::Works);
    }

    #[test]
    fn a_prefixed_model_id_still_works() {
        assert_eq!(model_key("models/gemini-3.8-flash"), "gemini-3.8-flash");
        let case = Case::new(Some(("google", "models/gemini-3.8-flash")));
        let said = case.standing();
        assert_eq!(said.health, Health::Works);
        assert_eq!(said.word, "Gemini 3.8 Flash");

        let said = Case::new(Some(("google", "models/gemini-2.5-pro"))).standing();
        assert_eq!(said.health, Health::Retired);
    }

    #[test]
    fn a_conversation_without_an_answerer_reads_next_answer_and_follows_the_default() {
        let case = Case::new(None);
        let who = who(&case.inputs()).expect("who");
        assert!(who.follows_default);
        assert_eq!(who.provider_id, "google");
        assert_eq!(who.model_name, "Gemini 3.8 Flash");
        assert_eq!(who.line, "Next answer: Gemini 3.8 Flash");
        assert_eq!(who.standing.health, Health::Works);

        let mut retired = Case::new(None);
        retired.providers[0].model = "gemini-2.5-pro".into();
        let who = super::who(&retired.inputs()).expect("who");
        assert_eq!(who.standing.health, Health::Retired);
        assert_eq!(
            who.standing.sentence,
            "This chat and new chats use Gemini 2.5 Pro, which Google retired. Your next message may fail or be answered by a different model."
        );
        assert_eq!(standing(&retired.inputs()).sentence, "Google retired Gemini 2.5 Pro, your default for new chats.");
        assert_eq!((who.place.as_str(), who.local, who.plan), ("", false, PlanChoice::Unknown));
        assert_eq!(who.standing.fixes[0].action, FixAction::SetDefault { provider: "google".into(), model: "gemini-3.8-flash".into() });
        assert!(who.standing.fixes[0].label.starts_with("Use Gemini 3.8 Flash for new chats ("));

        let answered = Case::new(Some(("openai", "gpt-6-luna")));
        let who = super::who(&answered.inputs()).expect("who");
        assert!(!who.follows_default);
        assert_eq!(who.line, "GPT-6 Luna");

        let planned = Case::new(Some(("google", "gemini-3.8-flash")))
            .facts("google", |facts| facts.plan = Plan::Free { since: NOW, source: PlanSource::Said });
        assert_eq!(super::who(&planned.inputs()).expect("who").plan, PlanChoice::Free);
    }
}
