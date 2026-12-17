//! The only writers of `ai.providers` and `ai.provider`: adding, checking, replacing and removing
//! keys and choosing who answers new chats, plus the key cards and model choices read from them.

use std::collections::{BTreeMap, BTreeSet};

use super::effort::{self, Levels};
use super::health::{self, HealthInputs};
use super::listing::{self, FetchError, Refusal};
use super::offers::{self, OfferInputs};
use super::recognize::{self, recognize};
use super::{
    model_key, plans, words, Choice, ChoiceGroup, Choices, Group, Health, KeyButton, KeyCard, KeyCheck, KeyFacts,
    ListedModel, Listing, ModelOffer, PlanChoice, Service, Surface, Tone, Verdict,
};
use crate::ai::ledger::Usage;
use crate::ai::pricing;
use crate::ai::provider::{self, chosen, short_model, Provider, Wire};
use crate::core::Core;

const GONE: &str = "That key is no longer here.";

struct Checked {
    verdict: Verdict,
    listing: Option<Listing>,
    refusal: Option<Refusal>,
}

enum Saved {
    Done,
    Superseded,
    Failed(String),
}

fn now() -> i64 {
    crate::state::now_seconds()
}

fn preset(service: Service) -> Provider {
    service
        .preset_id()
        .and_then(|id| provider::KNOWN.iter().find(|known| known.id == id))
        .map(|known| known.provider())
        .unwrap_or_default()
}

fn can_chat(provider: &Provider) -> bool {
    provider.wire != Wire::Anthropic
}

fn fingerprint_of(provider: &Provider) -> String {
    let key = provider.api_key.trim();
    if key.is_empty() {
        String::new()
    } else {
        recognize::fingerprint(key)
    }
}

fn tail_of(provider: &Provider) -> String {
    recognize::tail(provider.api_key.trim())
}

fn on_this_pc(base_url: &str) -> bool {
    let lower = base_url.to_ascii_lowercase();
    lower.contains("://localhost") || lower.contains("://127.") || lower.contains("://[::1]")
}

fn own_facts<'a>(provider: &Provider, facts: Option<&'a KeyFacts>) -> Option<&'a KeyFacts> {
    let fingerprint = fingerprint_of(provider);
    facts.filter(|facts| facts.fingerprint.is_empty() || fingerprint.is_empty() || facts.fingerprint == fingerprint)
}

fn listing_for(provider: &Provider, facts: Option<&KeyFacts>) -> Option<Listing> {
    if Service::of(provider) == Service::ClaudeCode {
        return Some(listing::claude_code_listing());
    }
    own_facts(provider, facts).and_then(|facts| facts.listing.clone())
}

fn offers_for(provider: &Provider, facts: Option<&KeyFacts>, listing: &Listing, usage: &[Usage]) -> Vec<ModelOffer> {
    offers::build(&OfferInputs {
        service: Service::of(provider),
        provider,
        listing,
        facts: own_facts(provider, facts),
        usage: usage.iter().find(|used| used.provider == provider.id),
        today: crate::dates::today(),
    })
}

fn model_name(provider: &Provider, facts: Option<&KeyFacts>) -> String {
    let key = model_key(&provider.model);
    listing_for(provider, facts)
        .and_then(|listing| listing.models.into_iter().find(|model| model_key(&model.id) == key))
        .map(|model| model.name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| short_model(provider.wire, &provider.model))
}

fn known_openai(now: i64) -> Listing {
    Listing {
        at: now,
        unlisted: true,
        models: pricing::BLOCKS
            .iter()
            .filter(|block| block.listed && block.name == "OPENAI")
            .flat_map(pricing::Block::ids)
            .filter(|id| plans::openai_chats(id))
            .map(|id| ListedModel {
                id: (*id).to_string(),
                name: short_model(Wire::OpenAi, id),
                chat: true,
                ..ListedModel::default()
            })
            .collect(),
        ..Listing::default()
    }
}

async fn listed(provider: &Provider, service: Service) -> Checked {
    if service == Service::ClaudeCode {
        return Checked {
            verdict: Verdict::Accepted,
            listing: Some(Listing { at: now(), ..listing::claude_code_listing() }),
            refusal: None,
        };
    }
    let key = provider.api_key.trim().to_string();
    match listing::fetch(&listing::client(), provider, now()).await {
        Ok(listing) => Checked { verdict: Verdict::Accepted, listing: Some(listing), refusal: None },
        Err(FetchError::Refused(refusal)) => {
            let verdict = listing::verdict_of(service, &key, &refusal);
            let listing = (verdict == Verdict::AcceptedUnlisted).then(|| known_openai(now()));
            Checked { verdict, listing, refusal: Some(refusal) }
        }
        Err(FetchError::Unreachable(_)) => Checked { verdict: Verdict::Unreachable, listing: None, refusal: None },
    }
}

fn refused_words(service: Service, verdict: Verdict, refusal: Option<&Refusal>) -> String {
    let message = refusal.map(|refusal| refusal.message.as_str()).unwrap_or_default();
    let status = refusal.map(|refusal| refusal.status).unwrap_or_default();
    match verdict {
        Verdict::AcceptedUnlisted => words::accepted_unlisted(),
        Verdict::NotAccepted => words::not_accepted(service),
        Verdict::NotActiveYet => words::not_accepted_after_waiting(),
        Verdict::NoCredit => words::no_credit(service),
        Verdict::SpendLimit => words::spend_limit(),
        Verdict::NotOffered => words::not_offered(),
        Verdict::Blocked => words::blocked(service, message),
        Verdict::Unreachable if service == Service::Local => words::ollama_not_running(),
        Verdict::Unreachable => words::unreachable(service),
        Verdict::Unexpected => words::unexpected(service, status, message),
        _ => String::new(),
    }
}

fn buttons(verdict: Verdict, service: Service, guessed_openai: bool) -> Vec<KeyButton> {
    match verdict {
        Verdict::Accepted | Verdict::AcceptedUnlisted if service.can_chat() => vec![KeyButton::OpenChat],
        Verdict::Unreachable if service.takes_key() => vec![KeyButton::CheckAgain, KeyButton::SaveAnyway],
        Verdict::NotAccepted if guessed_openai => vec![KeyButton::CheckAgain, KeyButton::ChooseService],
        Verdict::NotAccepted
        | Verdict::NotActiveYet
        | Verdict::NoCredit
        | Verdict::SpendLimit
        | Verdict::NotOffered
        | Verdict::Blocked
        | Verdict::Unreachable
        | Verdict::Unexpected => vec![KeyButton::CheckAgain],
        _ => Vec::new(),
    }
}

fn is_valid(verdict: Verdict) -> bool {
    matches!(verdict, Verdict::Accepted | Verdict::AcceptedUnlisted | Verdict::NoCredit | Verdict::SpendLimit)
}

fn found_key(
    core: &'static Core,
    text: &str,
    given: Option<Service>,
) -> Result<(String, Service, bool, Option<String>), KeyCheck> {
    let found = recognize(text);
    if let Some(sentence) = found.not_a_key {
        core.catalogs.cancel_all();
        return Err(KeyCheck { verdict: Verdict::NotAKey, words: sentence, ..KeyCheck::default() });
    }
    let key = found.key.unwrap_or_default();
    let guessed_openai = given.is_none() && found.service == Some(Service::OpenAi);
    match given.or(found.service) {
        Some(service) => Ok((key, service, guessed_openai, found.warning)),
        None => {
            core.catalogs.cancel_all();
            Err(KeyCheck {
                verdict: Verdict::NeedService,
                words: words::need_service(),
                tail: recognize::tail(&key),
                ..KeyCheck::default()
            })
        }
    }
}

fn already_added(providers: &[Provider], fingerprint: &str) -> Option<String> {
    providers
        .iter()
        .find(|provider| !provider.api_key.trim().is_empty() && fingerprint_of(provider) == fingerprint)
        .map(|provider| provider.id.clone())
}

fn superseded(check: KeyCheck) -> KeyCheck {
    KeyCheck { verdict: Verdict::Superseded, ..check }
}

async fn save_provider(
    core: &'static Core,
    service: Service,
    generation: u64,
    new: Provider,
    take_default: bool,
    levels: Option<Levels>,
) -> Saved {
    let mut stale = false;
    let saved = crate::commands::settings::change_preferences(core, |prefs| {
        if !core.catalogs.is_newest(service, generation) {
            stale = true;
            return;
        }
        let before = chosen(&prefs.ai).filter(can_chat);
        let ai = &mut prefs.ai;
        let takes = can_chat(&new) && (take_default || before.is_none());
        let replaced = ai.providers.iter().find(|held| held.id == new.id).and_then(|held| held.effort);
        let old = if takes { before.as_ref().and_then(|before| before.effort) } else { replaced };
        let new = Provider { effort: effort::carry(old, levels.as_ref()), ..new };
        match ai.providers.iter_mut().find(|held| held.id == new.id) {
            Some(held) => *held = new.clone(),
            None => ai.providers.push(new.clone()),
        }
        match before {
            _ if takes => ai.provider = new.id.clone(),
            Some(before) => ai.provider = before.id,
            None => {}
        }
    })
    .await;
    match saved {
        Err(why) => Saved::Failed(why),
        Ok(_) if stale => Saved::Superseded,
        Ok(_) => Saved::Done,
    }
}

async fn default_model_name(core: &'static Core) -> String {
    let ai = core.prefs.inner.lock().await.ai.clone();
    chosen(&ai)
        .map(|default| model_name(&default, core.keys.get(&default.id).as_ref()))
        .unwrap_or_default()
}

fn chosen_model(offers: &[ModelOffer], service: Service, existing: Option<&Provider>, fallback: &str) -> String {
    if let Some(existing) = existing {
        let key = model_key(&existing.model);
        if !key.is_empty() && offers.iter().any(|offer| offer.pickable && model_key(&offer.id) == key) {
            return existing.model.clone();
        }
    }
    offers::suggest(offers, service).map_or_else(|| fallback.to_string(), |offer| offer.id.clone())
}

struct Saving {
    service: Service,
    generation: u64,
    candidate: Provider,
    existing: Option<Provider>,
    checked: Checked,
    fallback_model: String,
}

async fn save_checked(core: &'static Core, check: KeyCheck, saving: Saving) -> KeyCheck {
    let Saving { service, generation, mut candidate, existing, checked, fallback_model } = saving;
    let at = now();
    let fingerprint = fingerprint_of(&candidate);
    let tail = tail_of(&candidate);
    let fresh = KeyFacts {
        fingerprint: fingerprint.clone(),
        tail: tail.clone(),
        verdict: Some(checked.verdict),
        verdict_at: at,
        listing: checked.listing.clone(),
        ..KeyFacts::default()
    };
    let usage = core.ledger.report(crate::dates::today());
    let listing = checked.listing.clone().unwrap_or_default();
    let offers = offers_for(&candidate, Some(&fresh), &listing, &usage);
    let accepted = matches!(checked.verdict, Verdict::Accepted | Verdict::AcceptedUnlisted);
    let suggested = offers::suggest(&offers, service)
        .filter(|_| accepted)
        .map(|offer| (offer.id.clone(), offer.name.clone()));
    let default = default_health(core).await;
    let take_default = suggested.is_some() && default.as_ref().is_some_and(|(_, health)| FAILING_DEFAULT.contains(health));
    candidate.model = match &suggested {
        Some((model, _)) if take_default => model.clone(),
        _ => chosen_model(&offers, service, existing.as_ref(), &fallback_model),
    };
    let offers = offers_for(&candidate, Some(&fresh), &listing, &usage);
    let provider_id = candidate.id.clone();
    let use_for_new_chats = match (&suggested, &default) {
        (Some((model, name)), Some((default_id, Health::Works))) if *default_id != provider_id => {
            Some(KeyButton::UseForNewChats { provider_id: provider_id.clone(), model: model.clone(), name: name.clone() })
        }
        _ => None,
    };

    let levels = effort::levels_here(&candidate, &candidate.model, Some(&fresh));
    match save_provider(core, service, generation, candidate, take_default, levels).await {
        Saved::Superseded => return superseded(check),
        Saved::Failed(why) => return KeyCheck { verdict: Verdict::Unexpected, words: why, ..check },
        Saved::Done => {}
    }

    core.keys.reset(&provider_id, &fingerprint, &tail, checked.verdict, checked.listing.clone(), at);
    core.keys.save(core);
    core.catalogs.publish(core);

    let said = match (checked.verdict, service, &suggested) {
        (verdict, _, Some((_, name))) if take_default => {
            words::accepted_now_default(service, verdict == Verdict::AcceptedUnlisted, name)
        }
        (Verdict::Accepted, Service::Local | Service::ClaudeCode, _) => {
            words::new_chats_now_use(&default_model_name(core).await)
        }
        (Verdict::Accepted, _, _) => words::accepted(service, &default_model_name(core).await),
        (verdict, _, _) => refused_words(service, verdict, checked.refusal.as_ref()),
    };
    let mut offered = buttons(checked.verdict, service, false);
    offered.extend(use_for_new_chats);
    KeyCheck {
        verdict: checked.verdict,
        words: said,
        saved: true,
        provider_id: Some(provider_id),
        offers,
        buttons: offered,
        ..check
    }
}

const FAILING_DEFAULT: [Health; 7] = [
    Health::KeyRejected,
    Health::NoCredit,
    Health::SpendLimit,
    Health::KeyRemoved,
    Health::CantChat,
    Health::Retired,
    Health::NotFound,
];

async fn default_health(core: &'static Core) -> Option<(String, Health)> {
    let ai = core.prefs.inner.lock().await.ai.clone();
    let default = chosen(&ai)?;
    let facts = core.keys.all();
    let standing = health::standing(&HealthInputs {
        answerer: None,
        default: Some(&default),
        providers: &ai.providers,
        facts: &facts,
        today: crate::dates::today(),
        now: now(),
        scoped_to_default: true,
        offers: None,
    });
    Some((default.id, standing.health))
}

/// Checks a pasted key with its service and saves it when the service accepts it (4.2, R2, R4,
/// R17, R18, R29).
pub async fn add_key(core: &'static Core, text: String, service: Option<Service>, replace: bool) -> KeyCheck {
    let (key, service, guessed_openai, warning) = match found_key(core, &text, service) {
        Ok(found) => found,
        Err(check) => return check,
    };
    let generation = core.catalogs.next_generation(service);
    let fingerprint = recognize::fingerprint(&key);
    let check = KeyCheck { service: Some(service), tail: recognize::tail(&key), ..KeyCheck::default() };

    let ai = core.prefs.inner.lock().await.ai.clone();
    if let Some(held) = already_added(&ai.providers, &fingerprint) {
        return KeyCheck { verdict: Verdict::AlreadyAdded, words: words::already_added(), provider_id: Some(held), ..check };
    }
    let existing = ai.providers.iter().find(|held| Service::of(held) == service).cloned();

    let mut candidate = preset(service);
    if let Some(existing) = &existing {
        candidate.id = existing.id.clone();
        candidate.name = existing.name.clone();
    }
    candidate.base_url = core.catalogs.base_url(service);
    candidate.api_key = key;

    let started = std::time::Instant::now();
    let mut offsets = core.catalogs.retry_offsets().into_iter();
    let checked = loop {
        let checked = listed(&candidate, service).await;
        if checked.verdict != Verdict::NotActiveYet {
            break checked;
        }
        match offsets.next() {
            Some(offset) => {
                let delay = offset.saturating_sub(started.elapsed());
                if !core.catalogs.wait_or_superseded(service, generation, delay).await {
                    return superseded(check);
                }
            }
            None => break checked,
        }
    };

    if !is_valid(checked.verdict) {
        if !core.catalogs.is_newest(service, generation) {
            return superseded(check);
        }
        let verdict = if checked.verdict == Verdict::NotActiveYet { Verdict::NotAccepted } else { checked.verdict };
        let said = refused_words(service, checked.verdict, checked.refusal.as_ref());
        let words = match warning.filter(|_| checked.refusal.is_some()) {
            Some(warning) => format!("{said} {warning}"),
            None => said,
        };
        return KeyCheck {
            verdict,
            words,
            buttons: buttons(verdict, service, guessed_openai),
            ..check
        };
    }

    if let Some(existing) = &existing {
        let old_refused = core
            .keys
            .get(&existing.id)
            .is_some_and(|facts| facts.verdict == Some(Verdict::NotAccepted) && facts.fingerprint == fingerprint_of(existing));
        if !replace && !existing.api_key.trim().is_empty() && !old_refused {
            if !core.catalogs.is_newest(service, generation) {
                return superseded(check);
            }
            return KeyCheck {
                verdict: Verdict::AskReplace,
                words: words::ask_replace(service, &tail_of(existing)),
                buttons: vec![KeyButton::Replace, KeyButton::KeepOld],
                ..check
            };
        }
    }

    let fallback_model = preset(service).model;
    save_checked(core, check, Saving { service, generation, candidate, existing, checked, fallback_model }).await
}

/// Checks every full-shape key in pasted text in turn, never replacing a key already held (A3).
pub async fn add_keys(core: &'static Core, text: String) -> Vec<KeyCheck> {
    let Some(screened) = recognize::screen(&text) else {
        return Vec::new();
    };
    let mut checks = Vec::new();
    for (service, key) in screened.keys {
        let check = add_key(core, key, Some(service), false).await;
        if check.verdict != Verdict::AskReplace {
            checks.push(check);
            continue;
        }
        let ai = core.prefs.inner.lock().await.ai.clone();
        let old_tail = ai.providers.iter().find(|held| Service::of(held) == service).map(tail_of).unwrap_or_default();
        checks.push(KeyCheck { words: words::add_on_its_own(service, &old_tail), buttons: Vec::new(), ..check });
    }
    checks
}

/// Saves a pasted key without checking it, after the service could not be reached.
pub async fn add_key_unchecked(core: &'static Core, text: String, service: Option<Service>) -> KeyCheck {
    let (key, service, _, _) = match found_key(core, &text, service) {
        Ok(found) => found,
        Err(check) => return check,
    };
    let generation = core.catalogs.next_generation(service);
    let fingerprint = recognize::fingerprint(&key);
    let tail = recognize::tail(&key);
    let check = KeyCheck { service: Some(service), tail: tail.clone(), ..KeyCheck::default() };

    let ai = core.prefs.inner.lock().await.ai.clone();
    if let Some(held) = already_added(&ai.providers, &fingerprint) {
        return KeyCheck { verdict: Verdict::AlreadyAdded, words: words::already_added(), provider_id: Some(held), ..check };
    }
    let existing = ai.providers.iter().find(|held| Service::of(held) == service).cloned();

    let mut candidate = preset(service);
    if let Some(existing) = &existing {
        candidate.id = existing.id.clone();
        candidate.name = existing.name.clone();
        if !existing.model.trim().is_empty() {
            candidate.model = existing.model.clone();
        }
    }
    candidate.base_url = core.catalogs.base_url(service);
    candidate.api_key = key;
    let provider_id = candidate.id.clone();

    let levels = effort::levels_here(&candidate, &candidate.model, None);
    match save_provider(core, service, generation, candidate, false, levels).await {
        Saved::Superseded => return superseded(check),
        Saved::Failed(why) => return KeyCheck { verdict: Verdict::Unexpected, words: why, ..check },
        Saved::Done => {}
    }
    core.keys.reset(&provider_id, &fingerprint, &tail, Verdict::NotCheckedYet, None, now());
    core.keys.save(core);
    core.catalogs.publish(core);

    KeyCheck {
        verdict: Verdict::NotCheckedYet,
        words: words::status(Some(Verdict::NotCheckedYet), service.can_chat()),
        saved: true,
        provider_id: Some(provider_id),
        buttons: vec![KeyButton::CheckAgain],
        ..check
    }
}

/// Checks and saves a service at an address of the person's own (R17).
pub async fn add_custom(core: &'static Core, name: String, address: String, key: Option<String>) -> KeyCheck {
    let service = Service::Custom;
    let generation = core.catalogs.next_generation(service);
    let key = key.map(|key| key.trim().to_string()).unwrap_or_default();
    let check = KeyCheck { service: Some(service), tail: recognize::tail(&key), ..KeyCheck::default() };

    let ai = core.prefs.inner.lock().await.ai.clone();
    if !key.is_empty() {
        if let Some(held) = already_added(&ai.providers, &recognize::fingerprint(&key)) {
            return KeyCheck { verdict: Verdict::AlreadyAdded, words: words::already_added(), provider_id: Some(held), ..check };
        }
    }

    let mut minted = now();
    while ai.providers.iter().any(|held| held.id == format!("custom-{minted}")) {
        minted += 1;
    }
    let name = name.trim();
    let candidate = Provider {
        id: format!("custom-{minted}"),
        name: if name.is_empty() { service.name().to_string() } else { name.to_string() },
        wire: Wire::OpenAi,
        base_url: address.trim().to_string(),
        api_key: key,
        model: String::new(),
        effort: None,
    };

    let checked = listed(&candidate, service).await;
    if !is_valid(checked.verdict) {
        if !core.catalogs.is_newest(service, generation) {
            return superseded(check);
        }
        return KeyCheck {
            verdict: checked.verdict,
            words: refused_words(service, checked.verdict, checked.refusal.as_ref()),
            buttons: buttons(checked.verdict, service, false),
            ..check
        };
    }

    let fallback_model = first_chat_model(checked.listing.as_ref());
    save_checked(core, check, Saving { service, generation, candidate, existing: None, checked, fallback_model }).await
}

fn first_chat_model(listing: Option<&Listing>) -> String {
    listing
        .and_then(|listing| listing.models.iter().find(|model| model.chat))
        .map(|model| model.id.clone())
        .unwrap_or_default()
}

/// Adds a model on this PC: Ollama (`Local`) or Claude Code.
pub async fn add_local(core: &'static Core, service: Service) -> KeyCheck {
    if !matches!(service, Service::Local | Service::ClaudeCode) {
        return KeyCheck { verdict: Verdict::NeedService, words: words::need_service(), ..KeyCheck::default() };
    }
    let generation = core.catalogs.next_generation(service);
    let check = KeyCheck { service: Some(service), ..KeyCheck::default() };

    let ai = core.prefs.inner.lock().await.ai.clone();
    let existing = ai.providers.iter().find(|held| Service::of(held) == service).cloned();
    let mut candidate = preset(service);
    if let Some(existing) = &existing {
        candidate.id = existing.id.clone();
        candidate.name = existing.name.clone();
    }
    if service == Service::Local {
        candidate.base_url = core.catalogs.base_url(service);
    }

    if service == Service::ClaudeCode && crate::ai::claude_code::locate().is_none() {
        return KeyCheck {
            verdict: Verdict::Unreachable,
            words: provider::what_is_missing(&candidate).unwrap_or_default(),
            buttons: vec![KeyButton::CheckAgain],
            ..check
        };
    }

    let checked = listed(&candidate, service).await;
    if !is_valid(checked.verdict) {
        if !core.catalogs.is_newest(service, generation) {
            return superseded(check);
        }
        return KeyCheck {
            verdict: checked.verdict,
            words: refused_words(service, checked.verdict, checked.refusal.as_ref()),
            buttons: buttons(checked.verdict, service, false),
            ..check
        };
    }

    let fallback_model = match service {
        Service::Local => first_chat_model(checked.listing.as_ref()),
        _ => candidate.model.clone(),
    };
    save_checked(core, check, Saving { service, generation, candidate, existing, checked, fallback_model }).await
}

fn suggestion(providers: &[Provider], facts: &BTreeMap<String, KeyFacts>, usage: &[Usage]) -> Option<(String, ModelOffer)> {
    providers.iter().filter(|provider| can_chat(provider)).find_map(|provider| {
        let held = facts.get(&provider.id);
        let listing = listing_for(provider, held)?;
        let offers = offers_for(provider, held, &listing, usage);
        offers::suggest(&offers, Service::of(provider)).map(|offer| (provider.id.clone(), offer.clone()))
    })
}

/// Removes a key; when it answered new chats, the suggestion across the other keys does now, else
/// the first other key that can chat with its own model. Answers "New chats now use <model>." or nothing.
pub async fn remove_key(core: &'static Core, provider_id: &str) -> Result<String, String> {
    let facts = core.keys.all();
    let usage = core.ledger.report(crate::dates::today());
    let mut found = false;
    let mut said = String::new();
    crate::commands::settings::change_preferences(core, |prefs| {
        let removed = chosen(&prefs.ai).filter(|default| default.id == provider_id);
        let was_default = removed.is_some();
        let before = prefs.ai.providers.len();
        prefs.ai.providers.retain(|held| held.id != provider_id);
        found = prefs.ai.providers.len() != before;
        if !found || !was_default {
            return;
        }
        let old = removed.and_then(|removed| removed.effort);
        let carried = |held: &mut Provider| {
            held.effort = effort::carry(old, effort::levels_here(held, &held.model, facts.get(&held.id)).as_ref());
        };
        match suggestion(&prefs.ai.providers, &facts, &usage) {
            Some((id, offer)) => {
                if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == id) {
                    held.model = offer.id.clone();
                    carried(held);
                }
                prefs.ai.provider = id;
                said = words::new_chats_now_use(&offer.name);
            }
            None => {
                let first = prefs
                    .ai
                    .providers
                    .iter()
                    .find(|held| can_chat(held))
                    .map(|held| (held.id.clone(), model_name(held, facts.get(&held.id))));
                match first {
                    Some((id, name)) => {
                        if !name.trim().is_empty() {
                            said = words::new_chats_now_use(&name);
                        }
                        if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == id) {
                            carried(held);
                        }
                        prefs.ai.provider = id;
                    }
                    None => prefs.ai.provider = String::new(),
                }
            }
        }
    })
    .await?;
    if !found {
        return Err(GONE.to_string());
    }
    core.keys.forget(provider_id);
    core.catalogs.forget(provider_id);
    core.keys.save(core);
    Ok(said)
}

/// Makes one key's model the one new chats and Quick AI use.
pub async fn set_default(core: &'static Core, provider_id: &str, model: &str) -> Result<(), String> {
    let mut refused = None;
    let facts = core.keys.get(provider_id);
    crate::commands::settings::change_preferences(core, |prefs| {
        let old = chosen(&prefs.ai).and_then(|default| default.effort);
        match prefs.ai.providers.iter_mut().find(|held| held.id == provider_id) {
            None => refused = Some(GONE.to_string()),
            Some(held) if !can_chat(&*held) => refused = Some(words::cant_chat()),
            Some(held) => {
                if !model.trim().is_empty() {
                    held.model = model.trim().to_string();
                }
                held.effort = effort::carry(old, effort::levels_here(held, &held.model, facts.as_ref()).as_ref());
                prefs.ai.provider = provider_id.to_string();
            }
        }
    })
    .await?;
    refused.map_or(Ok(()), Err)
}

/// Records the Google plan the person said.
pub async fn set_plan(core: &'static Core, provider_id: &str, plan: PlanChoice) {
    if core.keys.set_plan(provider_id, plan, now()) {
        core.keys.save(core);
        core.catalogs.publish(core);
    }
}

/// The Google key's plan, as spending words read it; unknown without a Google key.
pub fn google_plan(core: &'static Core, providers: &[Provider]) -> PlanChoice {
    let facts = core.keys.all();
    providers
        .iter()
        .find(|provider| Service::of(provider) == Service::Google)
        .and_then(|provider| own_facts(provider, facts.get(&provider.id)))
        .map_or(PlanChoice::Unknown, |facts| facts.plan.choice())
}

async fn change_provider(core: &'static Core, provider_id: &str, change: impl FnOnce(&mut Provider) + Send) -> Result<(), String> {
    let mut found = false;
    crate::commands::settings::change_preferences(core, |prefs| {
        if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == provider_id) {
            found = true;
            change(held);
        }
    })
    .await?;
    if found {
        Ok(())
    } else {
        Err(GONE.to_string())
    }
}

/// Changes where a key's requests go.
pub async fn set_address(core: &'static Core, provider_id: &str, url: &str) -> Result<(), String> {
    provider::check(url).map_err(|why| why.message().to_string())?;
    let url = url.trim().to_string();
    change_provider(core, provider_id, move |held| held.base_url = url).await
}

/// Changes the model id a key asks for, as typed.
pub async fn set_model_id(core: &'static Core, provider_id: &str, id: &str) -> Result<(), String> {
    let id = id.trim().to_string();
    let facts = core.keys.get(provider_id);
    change_provider(core, provider_id, move |held| {
        held.model = id;
        held.effort = effort::carry(held.effort, effort::levels_here(held, &held.model, facts.as_ref()).as_ref());
    })
    .await
}

fn card_of(provider: &Provider, facts: Option<&KeyFacts>, usage: &[Usage], verdict_words: String, is_default: bool) -> KeyCard {
    let service = Service::of(provider);
    let own = own_facts(provider, facts);
    let verdict = own.and_then(|facts| facts.verdict);
    let chats = can_chat(provider);
    let place = match service {
        Service::ClaudeCode => words::place_claude_code(),
        Service::Local => words::place_local(on_this_pc(&provider.base_url)),
        _ => words::key_ending(&tail_of(provider)),
    };
    let status_tone = if !chats {
        Tone::Unavailable
    } else if matches!(verdict, Some(Verdict::NotAccepted | Verdict::NoCredit | Verdict::SpendLimit)) {
        Tone::Caution
    } else {
        Tone::Neutral
    };
    let verdict_words = if verdict_words.is_empty() {
        match verdict {
            Some(refused @ (Verdict::NotAccepted | Verdict::NoCredit | Verdict::SpendLimit | Verdict::NotOffered)) => {
                refused_words(service, refused, None)
            }
            _ => String::new(),
        }
    } else {
        verdict_words
    };
    let offers = listing_for(provider, facts)
        .map(|listing| offers_for(provider, facts, &listing, usage))
        .unwrap_or_default();
    let retired = service == Service::Google && plans::retired(&model_key(&provider.model), crate::dates::today()).is_some();
    let effort = is_default
        .then(|| {
            let key = model_key(&provider.model);
            let access = offers.iter().find(|offer| model_key(&offer.id) == key).map(|offer| &offer.access);
            effort::band_for(provider, &provider.model, provider.effort, own, access)
        })
        .flatten();
    KeyCard {
        provider_id: provider.id.clone(),
        service,
        name: if provider.name.trim().is_empty() { service.name().to_string() } else { provider.name.clone() },
        place,
        status: words::status(verdict, chats),
        status_tone,
        verdict_words,
        plan: (service == Service::Google)
            .then(|| words::plan_line(own.map(|facts| facts.plan).unwrap_or_default(), own.is_some_and(|facts| facts.conflict))),
        default_model: (!provider.model.trim().is_empty()).then(|| model_name(provider, facts)),
        notice: retired.then(words::default_retired_notice),
        offers,
        effort,
    }
}

/// Lists a key's models again now and answers with its card.
pub async fn check_again(core: &'static Core, provider_id: &str) -> KeyCard {
    let ai = core.prefs.inner.lock().await.ai.clone();
    let usage = core.ledger.report(crate::dates::today());
    let Some(held) = ai.providers.iter().find(|held| held.id == provider_id).cloned() else {
        return KeyCard {
            provider_id: provider_id.to_string(),
            service: Service::Custom,
            name: String::new(),
            place: String::new(),
            status: words::health_word(Health::KeyRemoved, ""),
            status_tone: Tone::Unavailable,
            verdict_words: GONE.to_string(),
            plan: None,
            default_model: None,
            notice: None,
            offers: Vec::new(),
            effort: None,
        };
    };
    let service = Service::of(&held);
    let mut probe = held.clone();
    if Service::KEYED.contains(&service) {
        probe.base_url = core.catalogs.base_url(service);
    }
    let checked = listed(&probe, service).await;
    let at = now();
    let tail = tail_of(&held);
    let changed = core.keys.apply(&held.id, &fingerprint_of(&held), |facts| {
        let before = facts.clone();
        facts.tail = tail;
        if !matches!(checked.verdict, Verdict::Unreachable | Verdict::Unexpected | Verdict::NotActiveYet)
            && facts.verdict != Some(checked.verdict)
        {
            facts.verdict = Some(checked.verdict);
            facts.verdict_at = at;
        }
        if let Some(listing) = &checked.listing {
            facts.listing = Some(listing.clone());
        }
        facts.effort_refused.clear();
        *facts != before
    });
    if changed {
        core.catalogs.publish(core);
    }
    let said = match checked.verdict {
        Verdict::Accepted => String::new(),
        verdict => refused_words(service, verdict, checked.refusal.as_ref()),
    };
    let is_default = chosen(&ai).is_some_and(|default| default.id == held.id);
    card_of(&held, core.keys.get(&held.id).as_ref(), &usage, said, is_default)
}

/// Every key's card, in the order they were added.
pub async fn cards(core: &'static Core) -> Vec<KeyCard> {
    let ai = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let usage = core.ledger.report(crate::dates::today());
    let default_id = chosen(&ai).map(|default| default.id);
    ai.providers
        .iter()
        .map(|provider| {
            let is_default = default_id.as_deref() == Some(provider.id.as_str());
            card_of(provider, facts.get(&provider.id), &usage, String::new(), is_default)
        })
        .collect()
}

/// The models the picker offers, by key, with the recent ones first.
pub async fn choices(core: &'static Core, conversation: Option<String>) -> Choices {
    let ai = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let usage = core.ledger.report(crate::dates::today());
    let footer = match conversation.as_deref() {
        Some(id) if core.chat.in_flight(id) => words::wait_to_switch(),
        Some(id) if core.chat.has_answers(id) => words::footer_this_chat(),
        _ => words::footer_new_chat(),
    };
    if ai.providers.is_empty() {
        return Choices { footer, empty: Some(words::add_key_to_start()), ..Choices::default() };
    }

    let groups: Vec<ChoiceGroup> = ai
        .providers
        .iter()
        .map(|provider| {
            let held = facts.get(&provider.id);
            let new_chats_use_it = provider.id == ai.provider;
            let offers = listing_for(provider, held)
                .map(|listing| offers_for(provider, held, &listing, &usage))
                .unwrap_or_default()
                .into_iter()
                .filter(|offer| offer.group != Group::NotForChat)
                .map(|mut offer| {
                    offer.default &= new_chats_use_it;
                    offer
                })
                .collect();
            ChoiceGroup {
                provider_id: provider.id.clone(),
                name: if provider.name.trim().is_empty() { Service::of(provider).name().to_string() } else { provider.name.clone() },
                tail: if Service::of(provider).takes_key() { tail_of(provider) } else { String::new() },
                status: words::status(own_facts(provider, held).and_then(|facts| facts.verdict), can_chat(provider)),
                offers,
            }
        })
        .collect();

    let mut seen = BTreeSet::new();
    let recent: Vec<Choice> = core
        .chat
        .summaries(now())
        .iter()
        .take(5)
        .filter_map(|summary| core.chat.answerer_of(&summary.id))
        .filter(|answerer| seen.insert((answerer.provider.clone(), model_key(&answerer.model))))
        .filter_map(|answerer| {
            let group = groups.iter().find(|group| group.provider_id == answerer.provider)?;
            let key = model_key(&answerer.model);
            let offer = group.offers.iter().find(|offer| model_key(&offer.id) == key)?;
            Some(Choice { provider_id: answerer.provider.clone(), offer: offer.clone() })
        })
        .collect();

    let empty = (!groups.iter().any(|group| group.offers.iter().any(|offer| offer.pickable))).then(words::nothing_pickable);
    let opened_on = match conversation.as_deref().and_then(|id| core.chat.answerer_of(id)) {
        Some(answerer) => ai
            .providers
            .iter()
            .find(|held| held.id == answerer.provider)
            .map(|held| (held, answerer.model.clone(), answerer.effort)),
        None => chosen(&ai)
            .and_then(|default| ai.providers.iter().find(|held| held.id == default.id))
            .map(|held| (held, held.model.clone(), held.effort)),
    };
    let effort = opened_on.and_then(|(provider, model, picked)| {
        let key = model_key(&model);
        let access = groups
            .iter()
            .find(|group| group.provider_id == provider.id)
            .and_then(|group| group.offers.iter().find(|offer| model_key(&offer.id) == key))
            .map(|offer| &offer.access);
        effort::band_for(provider, &model, picked, facts.get(&provider.id), access)
    });
    Choices { recent, groups, footer, empty, effort }
}

async fn refresh(core: &'static Core, provider: Provider) {
    let service = Service::of(&provider);
    let fingerprint = fingerprint_of(&provider);
    let checked = listed(&provider, service).await;
    core.catalogs.refreshed(&provider.id);
    if checked.verdict == Verdict::Unreachable {
        return;
    }
    let at = now();
    let ids = |listing: &Listing| -> BTreeSet<String> { listing.models.iter().map(|model| model_key(&model.id)).collect() };
    let changed = core.keys.apply(&provider.id, &fingerprint, |facts| {
        let mut changed = false;
        if is_valid(checked.verdict) || checked.verdict == Verdict::NotAccepted {
            if facts.verdict != Some(checked.verdict) {
                facts.verdict = Some(checked.verdict);
                facts.verdict_at = at;
                changed = true;
            }
        }
        if let Some(listing) = &checked.listing {
            if facts.listing.as_ref().is_none_or(|held| ids(held) != ids(listing)) {
                facts.listing = Some(listing.clone());
                changed = true;
            }
        }
        changed
    });
    if changed {
        core.catalogs.publish(core);
    }
}

/// A surface showing models opened: lists again, in the background, each key not tried in the
/// last 30 minutes (R5).
pub fn surface_opened(core: &'static Core, surface: Surface) {
    let _ = surface;
    drop(core.run(async move {
        let providers = core.prefs.inner.lock().await.ai.providers.clone();
        for provider in providers {
            let service = Service::of(&provider);
            if service == Service::ClaudeCode || (Service::KEYED.contains(&service) && provider.api_key.trim().is_empty()) {
                continue;
            }
            if core.catalogs.should_refresh(&provider.id, std::time::Instant::now()) {
                drop(core.run(refresh(core, provider)));
            }
        }
    }));
}

/// Supersedes every key check still waiting.
pub fn cancel(core: &'static Core) {
    core.catalogs.cancel_all();
}
