//! The only writers of `ai.providers` and `ai.provider`: adding, checking, replacing and removing
//! keys and choosing who answers new chats, plus the key cards and model choices read from them.

use std::collections::{BTreeMap, BTreeSet};

use super::effort::{self, Levels};
use super::health::{self, HealthInputs};
use super::listing::{self, FetchError, Refusal};
use super::naming::{self, KeyName};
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
    Done(Outcome),
    Superseded,
    Failed(String),
}

/// Where an accepted key is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// The service's first key.
    New,
    /// A provider of the service saved without a key (v0.4.8), filled in place.
    Fill(String),
    /// The service's only key, unnamed, which the service refused just now: the new key takes its place.
    Refill { id: String, fingerprint: String },
    /// A further key of the service, under its own id.
    Beside,
}

/// What the save did, read inside the preferences closure.
struct Outcome {
    id: String,
    place: Place,
    default_before: Option<(String, String)>,
    default_after: Option<(String, String)>,
}

fn now() -> i64 {
    crate::state::now_seconds()
}

/// Every id a key may not be given: the configured ones, and for a keyed or custom service every id
/// a conversation or a spending account still names, so a new key never inherits another's chats.
fn used_ids(core: &'static Core, providers: &[Provider], service: Service) -> BTreeSet<String> {
    let mut used: BTreeSet<String> = providers.iter().map(|provider| provider.id.clone()).collect();
    if Service::KEYED.contains(&service) || service == Service::Custom {
        used.extend(core.chat.answerer_ids());
        used.extend(core.ledger.report(crate::dates::today()).into_iter().map(|usage| usage.provider));
    }
    used
}

/// A new key's id: the bare preset id for a service's first key while nothing names it, else
/// `<preset>-<n>` from the clock, past every id in `used`; Custom is always numbered.
fn mint_id(service: Service, used: &BTreeSet<String>, now: i64, first: bool) -> String {
    let bare = service.preset_id();
    if let Some(bare) = bare.filter(|bare| first && !used.contains(*bare)) {
        return bare.to_string();
    }
    let prefix = bare.unwrap_or("custom");
    let mut n = now.max(1);
    while used.contains(&format!("{prefix}-{n}")) {
        n += 1;
    }
    format!("{prefix}-{n}")
}

fn preset(service: Service) -> Provider {
    service
        .preset_id()
        .and_then(|id| provider::KNOWN.iter().find(|known| known.id == id))
        .map(|known| known.provider())
        .unwrap_or_default()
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
        Verdict::Accepted | Verdict::AcceptedUnlisted => vec![KeyButton::OpenChat],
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

/// Settles a placement on the live providers: a target gone or holding another key by now goes
/// beside, and beside with no key of the service left is the service's first.
fn settle(providers: &[Provider], service: Service, place: Place) -> Place {
    let held = |id: &str| providers.iter().find(|held| held.id == id);
    match place {
        Place::Fill(id) if held(&id).is_some_and(|slot| slot.api_key.trim().is_empty()) => Place::Fill(id),
        Place::Refill { id, fingerprint } if held(&id).is_some_and(|slot| fingerprint_of(slot) == fingerprint) => {
            Place::Refill { id, fingerprint }
        }
        _ if providers.iter().any(|held| Service::of(held) == service) => Place::Beside,
        _ => Place::New,
    }
}

/// The model a saved key starts with. Checked (`offers` given): a slot's own model while the key
/// offers it, else the suggestion, else `fallback`. Unchecked: the slot's model, else `fallback`.
fn starting_model(offers: Option<&[ModelOffer]>, service: Service, slot: Option<&Provider>, fallback: &str) -> String {
    match offers {
        Some(offers) => chosen_model(offers, service, slot, fallback),
        None => slot
            .map(|slot| slot.model.trim())
            .filter(|model| !model.is_empty())
            .map_or_else(|| fallback.to_string(), str::to_string),
    }
}

struct Placing<'a> {
    service: Service,
    generation: u64,
    candidate: Provider,
    place: Place,
    take_default: bool,
    offers: Option<&'a [ModelOffer]>,
    facts: Option<&'a KeyFacts>,
    fallback: String,
}

/// Saves a key where `place` says, settled on the live providers inside the preferences lock: a
/// filled or refilled slot takes the key, its address and its model and keeps its id and name; a
/// new or beside key gets a minted id.
async fn save_placed(core: &'static Core, placing: Placing<'_>) -> Saved {
    let Placing { service, generation, candidate, place, take_default, offers, facts, fallback } = placing;
    let mut stale = false;
    let mut outcome = None;
    let saved = crate::commands::settings::change_preferences(core, |prefs| {
        if !core.catalogs.is_newest(service, generation) {
            stale = true;
            return;
        }
        let before = chosen(&prefs.ai);
        let default_before = before.as_ref().map(|held| (held.id.clone(), held.model.clone()));
        let ai = &mut prefs.ai;
        let place = settle(&ai.providers, service, place);
        let takes = take_default || before.is_none();
        let id = match &place {
            Place::Fill(id) | Place::Refill { id, .. } => {
                let model = starting_model(offers, service, ai.providers.iter().find(|held| held.id == *id), &fallback);
                if let Some(slot) = ai.providers.iter_mut().find(|held| held.id == *id) {
                    let old = if takes { before.as_ref().and_then(|before| before.effort) } else { slot.effort };
                    slot.api_key = candidate.api_key.clone();
                    slot.base_url = candidate.base_url.clone();
                    slot.model = model;
                    slot.effort = effort::carry(old, effort::levels_here(slot, &slot.model, facts).as_ref());
                }
                id.clone()
            }
            Place::New | Place::Beside => {
                let used = used_ids(core, &ai.providers, service);
                let mut new = candidate.clone();
                new.id = mint_id(service, &used, now(), place == Place::New);
                new.model = starting_model(offers, service, None, &fallback);
                let old = if takes { before.as_ref().and_then(|before| before.effort) } else { new.effort };
                new.effort = effort::carry(old, effort::levels_here(&new, &new.model, facts).as_ref());
                ai.providers.push(new.clone());
                new.id
            }
        };
        match before {
            _ if takes => ai.provider = id.clone(),
            Some(before) => ai.provider = before.id,
            None => {}
        }
        let default_after = chosen(&prefs.ai).map(|held| (held.id, held.model));
        outcome = Some(Outcome { id, place, default_before, default_after });
    })
    .await;
    match (saved, outcome) {
        (Err(why), _) => Saved::Failed(why),
        (Ok(_), Some(outcome)) if !stale => Saved::Done(outcome),
        (Ok(_), _) => Saved::Superseded,
    }
}

/// A key's model as sentences name it: "Gemini 3.8 Flash", or "Gemini 3.8 Flash on Work" when
/// another key of its service is configured.
fn model_on_its_key(provider: &Provider, facts: Option<&KeyFacts>, names: &BTreeMap<String, KeyName>) -> String {
    words::model_on_key(&model_name(provider, facts), names.get(&provider.id).and_then(|name| name.qualifier.as_ref()))
}

async fn default_model_words(core: &'static Core) -> String {
    let ai = core.prefs.inner.lock().await.ai.clone();
    let names = naming::key_names(&ai.providers);
    chosen(&ai)
        .map(|default| model_on_its_key(&default, core.keys.get(&default.id).as_ref(), &names))
        .unwrap_or_default()
}

/// The model a key keeps: the one the person chose while the key can still ask it, else the
/// suggestion, else `fallback`.
fn chosen_model(offers: &[ModelOffer], service: Service, existing: Option<&Provider>, fallback: &str) -> String {
    if let Some(existing) = existing {
        let key = model_key(&existing.model);
        if !key.is_empty() && offers.iter().any(|offer| offer.pickable && offer.key_working && model_key(&offer.id) == key) {
            return existing.model.clone();
        }
    }
    offers::suggest(offers, service).map_or_else(|| fallback.to_string(), |offer| offer.id.clone())
}

struct Saving {
    service: Service,
    generation: u64,
    candidate: Provider,
    place: Place,
    checked: Checked,
    fallback_model: String,
    /// Each other key of the service, as a check made just now found it.
    fresh: BTreeMap<String, Verdict>,
}

/// Where the key went, said after the verdict: the beside or refilled sentence, for a keyed
/// service only; `None` keeps the first key's words.
fn placement_words(
    service: Service,
    outcome: &Outcome,
    siblings: &[&Provider],
    names: &BTreeMap<String, KeyName>,
    fresh: &BTreeMap<String, Verdict>,
    refilled_mention: Option<&str>,
) -> Option<String> {
    if !Service::KEYED.contains(&service) {
        return None;
    }
    let mention = |id: &str| names.get(id).map(|name| name.mention.clone()).unwrap_or_default();
    match (&outcome.place, siblings) {
        (Place::Refill { .. }, _) => refilled_mention.map(|old| words::refilled(service, old)),
        (Place::Beside, []) => None,
        (Place::Beside, _) => Some(match replace_target(siblings, fresh) {
            Some(target) if fresh.get(&target.id) == Some(&Verdict::NotAccepted) => {
                words::beside_refused(service, &mention(&target.id))
            }
            _ if siblings.len() == 1 => words::beside(service, &mention(&siblings[0].id)),
            _ => words::beside_many(service),
        }),
        _ => None,
    }
}

/// The key Replace … instead offers to take the place of: the only other key of the service,
/// else the only one of them refused just now.
fn replace_target<'a>(siblings: &[&'a Provider], fresh: &BTreeMap<String, Verdict>) -> Option<&'a Provider> {
    if let [only] = siblings {
        return Some(*only);
    }
    let mut refused = siblings.iter().copied().filter(|held| fresh.get(&held.id) == Some(&Verdict::NotAccepted));
    match (refused.next(), refused.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

async fn save_checked(core: &'static Core, check: KeyCheck, saving: Saving) -> KeyCheck {
    let Saving { service, generation, candidate, place, checked, fallback_model, fresh } = saving;
    let at = now();
    let fingerprint = fingerprint_of(&candidate);
    let tail = tail_of(&candidate);
    let fresh_facts = KeyFacts {
        fingerprint: fingerprint.clone(),
        tail: tail.clone(),
        verdict: Some(checked.verdict),
        verdict_at: at,
        listing: checked.listing.clone(),
        ..KeyFacts::default()
    };
    let usage = core.ledger.report(crate::dates::today());
    let listing = checked.listing.clone().unwrap_or_default();
    let offers = offers_for(&candidate, Some(&fresh_facts), &listing, &usage);
    let accepted = matches!(checked.verdict, Verdict::Accepted | Verdict::AcceptedUnlisted);
    let suggested = offers::suggest(&offers, service)
        .filter(|_| accepted)
        .map(|offer| (offer.id.clone(), offer.name.clone()));
    let default = default_health(core).await;
    let take_default = suggested.is_some() && default.as_ref().is_some_and(|(_, health)| FAILING_DEFAULT.contains(health));
    let held_before = core.prefs.inner.lock().await.ai.providers.clone();
    let refilled_mention = match &place {
        Place::Refill { id, .. } => held_before
            .iter()
            .find(|held| held.id == *id)
            .map(|old| naming::key_name(old, &held_before).mention),
        _ => None,
    };

    let placing = Placing {
        service,
        generation,
        candidate: candidate.clone(),
        place,
        take_default,
        offers: Some(&offers),
        facts: Some(&fresh_facts),
        fallback: fallback_model,
    };
    let outcome = match save_placed(core, placing).await {
        Saved::Superseded => return superseded(check),
        Saved::Failed(why) => return KeyCheck { verdict: Verdict::Unexpected, words: why, ..check },
        Saved::Done(outcome) => outcome,
    };

    core.keys.reset(&outcome.id, &fingerprint, &tail, checked.verdict, checked.listing.clone(), at);
    core.keys.save(core);
    core.catalogs.publish(core);

    let providers = core.prefs.inner.lock().await.ai.providers.clone();
    let names = naming::key_names(&providers);
    let saved = providers.iter().find(|held| held.id == outcome.id).cloned().unwrap_or_else(|| candidate.clone());
    let offers = offers_for(&saved, core.keys.get(&outcome.id).as_ref(), &listing, &usage);
    let siblings: Vec<&Provider> = providers.iter().filter(|held| naming::are_siblings(&saved, held)).collect();
    let default_words = default_model_words(core).await;
    let now_default = outcome.default_before != outcome.default_after
        && outcome.default_after.as_ref().is_some_and(|(id, _)| *id == outcome.id);

    let said = match placement_words(service, &outcome, &siblings, &names, &fresh, refilled_mention.as_deref()) {
        Some(placement) => {
            let said = match checked.verdict {
                Verdict::Accepted => placement,
                verdict => words::after_verdict(&refused_words(service, verdict, checked.refusal.as_ref()), &placement, service),
            };
            if now_default {
                format!("{said} {}", words::new_chats_now_use(&default_words))
            } else {
                said
            }
        }
        None => match (checked.verdict, service) {
            (verdict, _) if take_default && now_default => {
                words::accepted_now_default(service, verdict == Verdict::AcceptedUnlisted, &default_words)
            }
            (Verdict::Accepted, Service::Local | Service::ClaudeCode) => words::new_chats_now_use(&default_words),
            (Verdict::Accepted, _) => words::accepted(service, &default_words),
            (verdict, _) => refused_words(service, verdict, checked.refusal.as_ref()),
        },
    };

    let beside = outcome.place == Place::Beside && Service::KEYED.contains(&service) && !siblings.is_empty();
    let another_default = outcome.default_after.as_ref().is_some_and(|(id, _)| *id != outcome.id);
    let use_for_new_chats = match &suggested {
        Some((model, name)) if another_default => Some(KeyButton::UseForNewChats {
            provider_id: outcome.id.clone(),
            model: model.clone(),
            name: if beside { words::this_key() } else { name.clone() },
            model_name: name.clone(),
        }),
        _ => None,
    };
    let offered = if beside {
        let mut offered = vec![KeyButton::NameKey { provider_id: outcome.id.clone() }];
        offered.extend(use_for_new_chats);
        if let Some(target) = replace_target(&siblings, &fresh) {
            let old = names.get(&target.id).map(|name| name.key.clone()).unwrap_or_default();
            offered.push(KeyButton::ReplaceInstead { provider_id: outcome.id.clone(), old_id: target.id.clone(), old });
        }
        offered
    } else {
        let mut offered = buttons(checked.verdict, service, false);
        offered.extend(use_for_new_chats);
        offered
    };
    KeyCheck {
        verdict: checked.verdict,
        words: said,
        saved: true,
        provider_id: Some(outcome.id),
        offers,
        buttons: offered,
        ..check
    }
}

const FAILING_DEFAULT: [Health; 6] = [
    Health::KeyRejected,
    Health::NoCredit,
    Health::SpendLimit,
    Health::KeyRemoved,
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

/// What a check made just now changes in a key's facts: its listing, and its verdict unless the
/// service could not say (unreachable, an unexpected answer, a key not active yet).
fn learn_check(facts: &mut KeyFacts, checked: &Checked, tail: String, at: i64) -> bool {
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
    *facts != before
}

/// Lists each other key of the service again now, in order, at its own address, and keeps what
/// each answer says in that key's facts while it is still held with the key it was listed with.
/// A key that was accepted before and is now "not active yet" is refused: only a new key waits
/// to be switched on. Answers each key's fresh verdict.
async fn recheck(
    core: &'static Core,
    service: Service,
    generation: u64,
    siblings: &[Provider],
) -> BTreeMap<String, Verdict> {
    let mut fresh = BTreeMap::new();
    for sibling in siblings {
        if !core.catalogs.is_newest(service, generation) {
            break;
        }
        let mut probe = sibling.clone();
        probe.base_url = core
            .catalogs
            .stand_in(service)
            .or_else(|| Some(sibling.base_url.trim().to_string()).filter(|url| !url.is_empty()))
            .unwrap_or_else(|| core.catalogs.base_url(service));
        let mut checked = listed(&probe, service).await;
        let fingerprint = fingerprint_of(sibling);
        let was_accepted = own_facts(sibling, core.keys.get(&sibling.id).as_ref())
            .is_some_and(|facts| matches!(facts.verdict, Some(Verdict::Accepted | Verdict::AcceptedUnlisted)));
        if checked.verdict == Verdict::NotActiveYet && was_accepted {
            checked.verdict = Verdict::NotAccepted;
        }
        let changed = {
            let prefs = core.prefs.inner.lock().await;
            let held = prefs.ai.providers.iter().any(|held| held.id == sibling.id && fingerprint_of(held) == fingerprint);
            held && core.keys.apply(&sibling.id, &fingerprint, |facts| learn_check(facts, &checked, tail_of(sibling), now()))
        };
        if changed {
            core.catalogs.publish(core);
        }
        fresh.insert(sibling.id.clone(), checked.verdict);
    }
    fresh
}

/// Where a key the service accepted goes among the keys held for it (4.3): an empty v0.4.8 slot
/// is filled; the only key of a keyed service, unnamed and refused by a check made now, is
/// refilled; any other key of a keyed service stays and the new one sits beside it.
async fn placement(
    core: &'static Core,
    service: Service,
    generation: u64,
    providers: &[Provider],
) -> (Place, BTreeMap<String, Verdict>) {
    let slots: Vec<Provider> = providers.iter().filter(|held| Service::of(held) == service).cloned().collect();
    if let Some(empty) = slots.iter().find(|held| held.api_key.trim().is_empty()) {
        return (Place::Fill(empty.id.clone()), BTreeMap::new());
    }
    let Some(first) = slots.first() else {
        return (Place::New, BTreeMap::new());
    };
    if !Service::KEYED.contains(&service) {
        return (Place::Fill(first.id.clone()), BTreeMap::new());
    }
    let fresh = recheck(core, service, generation, &slots).await;
    let place = match slots.as_slice() {
        [only] if !naming::is_named(only) && fresh.get(&only.id) == Some(&Verdict::NotAccepted) => {
            Place::Refill { id: only.id.clone(), fingerprint: fingerprint_of(only) }
        }
        _ => Place::Beside,
    };
    (place, fresh)
}

/// Checks a pasted key with its service and saves it when the service accepts it: as the
/// service's first key, in an empty slot, in place of its only key when that key is refused now,
/// else beside the keys already held (4.3).
pub async fn add_key(core: &'static Core, text: String, service: Option<Service>) -> KeyCheck {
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

    let mut candidate = preset(service);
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

    let providers = core.prefs.inner.lock().await.ai.providers.clone();
    let (place, fresh) = placement(core, service, generation, &providers).await;
    let fallback_model = preset(service).model;
    save_checked(core, check, Saving { service, generation, candidate, place, checked, fallback_model, fresh }).await
}

/// Checks every full-shape key in pasted text in turn, each placed as `add_key` places it; when
/// the paste holds two keys of one service, each of their lines leads with the key's end.
pub async fn add_keys(core: &'static Core, text: String) -> Vec<KeyCheck> {
    let Some(screened) = recognize::screen(&text) else {
        return Vec::new();
    };
    let mut checks = Vec::new();
    for (service, key) in &screened.keys {
        let mut check = add_key(core, key.clone(), Some(*service)).await;
        if check.verdict == Verdict::Superseded {
            checks.push(check);
            break;
        }
        let several = screened.keys.iter().filter(|(other, _)| other == service).count() > 1;
        if several && !check.words.is_empty() {
            check.words = format!("{}{}", words::key_ending_lead(&check.tail), check.words);
        }
        checks.push(check);
    }
    checks
}

/// Saves a pasted key without checking it, after the service could not be reached: in an empty
/// slot, else beside the service's keys, else as its first.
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
    let slots: Vec<&Provider> = ai.providers.iter().filter(|held| Service::of(held) == service).collect();
    let place = match slots.iter().find(|held| held.api_key.trim().is_empty()) {
        Some(empty) => Place::Fill(empty.id.clone()),
        None if slots.is_empty() => Place::New,
        None => Place::Beside,
    };

    let mut candidate = preset(service);
    candidate.base_url = core.catalogs.base_url(service);
    candidate.api_key = key;
    let fallback = candidate.model.clone();
    let placing = Placing { service, generation, candidate, place, take_default: false, offers: None, facts: None, fallback };
    let provider_id = match save_placed(core, placing).await {
        Saved::Superseded => return superseded(check),
        Saved::Failed(why) => return KeyCheck { verdict: Verdict::Unexpected, words: why, ..check },
        Saved::Done(outcome) => outcome.id,
    };
    core.keys.reset(&provider_id, &fingerprint, &tail, Verdict::NotCheckedYet, None, now());
    core.keys.save(core);
    core.catalogs.publish(core);

    KeyCheck {
        verdict: Verdict::NotCheckedYet,
        words: words::status(Some(Verdict::NotCheckedYet)),
        saved: true,
        provider_id: Some(provider_id),
        buttons: vec![KeyButton::CheckAgain],
        ..check
    }
}

/// Checks and saves a service at an address of the person's own (R17), under a `custom-<n>` id
/// no conversation or spending account names.
pub async fn add_custom(core: &'static Core, name: String, address: String, key: Option<String>) -> KeyCheck {
    let service = Service::Custom;
    let generation = core.catalogs.next_generation(service);
    let key = key.map(|key| key.trim().to_string()).unwrap_or_default();
    let check = KeyCheck { service: Some(service), tail: recognize::tail(&key), ..KeyCheck::default() };

    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if recognize::screen(&name).is_some() {
        core.catalogs.cancel_all();
        return KeyCheck { verdict: Verdict::NotAKey, words: words::name_looks_like_a_key(), ..check };
    }

    let ai = core.prefs.inner.lock().await.ai.clone();
    if !key.is_empty() {
        if let Some(held) = already_added(&ai.providers, &recognize::fingerprint(&key)) {
            return KeyCheck { verdict: Verdict::AlreadyAdded, words: words::already_added(), provider_id: Some(held), ..check };
        }
    }

    let candidate = Provider {
        id: mint_id(service, &used_ids(core, &ai.providers, service), now(), false),
        name: if name.is_empty() { service.name().to_string() } else { name },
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
    let saving = Saving { service, generation, candidate, place: Place::New, checked, fallback_model, fresh: BTreeMap::new() };
    save_checked(core, check, saving).await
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
    let place = existing.map_or(Place::New, |existing| Place::Fill(existing.id));
    let saving = Saving { service, generation, candidate, place, checked, fallback_model, fresh: BTreeMap::new() };
    save_checked(core, check, saving).await
}

/// Removes a key; when it answered new chats, new chats carry on as a chat on a removed key
/// would (its model on another key of its service first, then the suggestion), else with the
/// first other key with its own model. Answers "New chats now use <model>." or nothing.
pub async fn remove_key(core: &'static Core, provider_id: &str) -> Result<String, String> {
    let facts = core.keys.all();
    let mut found = false;
    let mut said = String::new();
    crate::commands::settings::change_preferences(core, |prefs| {
        let default = chosen(&prefs.ai).filter(|default| default.id == provider_id);
        let before = prefs.ai.providers.len();
        prefs.ai.providers.retain(|held| held.id != provider_id);
        found = prefs.ai.providers.len() != before;
        let Some(removed) = default.filter(|_| found) else {
            return;
        };
        let old = removed.effort;
        let carried = |held: &mut Provider| {
            held.effort = effort::carry(old, effort::levels_here(held, &held.model, facts.get(&held.id)).as_ref());
        };
        let remaining = prefs.ai.providers.clone();
        let names = naming::key_names(&remaining);
        let among: Vec<&Provider> = remaining.iter().collect();
        let inputs = HealthInputs {
            answerer: None,
            default: None,
            providers: &remaining,
            facts: &facts,
            today: crate::dates::today(),
            now: now(),
            scoped_to_default: true,
            offers: None,
        };
        match health::continuation(&inputs, &removed.model, Some(Service::of(&removed)), &among) {
            Some((id, offer)) => {
                if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == id) {
                    held.model = offer.id.clone();
                    carried(held);
                }
                let qualifier = names.get(&id).and_then(|name| name.qualifier.as_ref());
                said = words::new_chats_now_use(&words::model_on_key(&offer.name, qualifier));
                prefs.ai.provider = id;
            }
            None => match among.first() {
                Some(first) => {
                    let name = model_on_its_key(first, facts.get(&first.id), &names);
                    if !name.trim().is_empty() {
                        said = words::new_chats_now_use(&name);
                    }
                    if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == first.id) {
                        carried(held);
                    }
                    prefs.ai.provider = first.id.clone();
                }
                None => prefs.ai.provider = String::new(),
            },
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

/// Makes one key's model the one new chats and Quick AI use; answers "New chats now use
/// Gemini 3.8 Flash on Work."
pub async fn set_default(core: &'static Core, provider_id: &str, model: &str) -> Result<String, String> {
    let facts = core.keys.all();
    let mut answer = Err(GONE.to_string());
    crate::commands::settings::change_preferences(core, |prefs| {
        let old = chosen(&prefs.ai).and_then(|default| default.effort);
        match prefs.ai.providers.iter_mut().find(|held| held.id == provider_id) {
            None => {}
            Some(held) => {
                if !model.trim().is_empty() {
                    held.model = model.trim().to_string();
                }
                held.effort = effort::carry(old, effort::levels_here(held, &held.model, facts.get(&held.id)).as_ref());
                let held = held.clone();
                prefs.ai.provider = provider_id.to_string();
                let names = naming::key_names(&prefs.ai.providers);
                answer = Ok(words::new_chats_now_use(&model_on_its_key(&held, facts.get(&held.id), &names)));
            }
        }
    })
    .await?;
    answer
}

/// Names a key, or with an empty name gives it back its service's name (4.5).
pub async fn rename(core: &'static Core, provider_id: &str, name: &str) -> Result<String, String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if recognize::screen(&name).is_some() {
        return Err(words::name_looks_like_a_key());
    }
    if name.chars().count() > 40 {
        return Err(words::name_too_long());
    }
    let mut answer = Err(GONE.to_string());
    crate::commands::settings::change_preferences(core, |prefs| {
        let providers = &mut prefs.ai.providers;
        let Some(index) = providers.iter().position(|held| held.id == provider_id) else {
            return;
        };
        let mut renamed = providers[index].clone();
        renamed.name = if name.is_empty() { naming::default_name(Service::of(&renamed)) } else { name.clone() };
        if !naming::is_named(&renamed) {
            renamed.name = naming::default_name(Service::of(&renamed));
        }
        let taken = naming::is_named(&renamed)
            && providers
                .iter()
                .any(|other| naming::are_siblings(&renamed, other) && naming::title_of(other).eq_ignore_ascii_case(&name));
        if taken {
            answer = Err(words::name_taken(&name));
            return;
        }
        providers[index] = renamed;
        let names = naming::key_names(providers);
        let own = names.get(provider_id);
        answer = Ok(match own {
            _ if naming::is_named(&providers[index]) => words::named(&name),
            Some(own) if own.qualifier.is_some() => words::unnamed(&own.key),
            _ => String::new(),
        });
    })
    .await?;
    answer
}

/// Moves a key just added into another key's place (4.4): the old entry keeps its id, name and
/// chats and takes the new key, its address and a model it can ask; the new entry goes. Refused
/// once the new key has answered, is answering, or has spending of its own.
pub async fn replace_with(core: &'static Core, new_id: &str, old_id: &str) -> Result<String, String> {
    if new_id == old_id {
        return Err(GONE.to_string());
    }
    let ai = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let usage = core.ledger.report(crate::dates::today());
    let (Some(new), Some(_old)) = (
        ai.providers.iter().find(|held| held.id == new_id),
        ai.providers.iter().find(|held| held.id == old_id),
    ) else {
        return Err(GONE.to_string());
    };
    let offers = listing_for(new, facts.get(new_id))
        .map(|listing| offers_for(new, facts.get(new_id), &listing, &usage))
        .unwrap_or_default();

    let mut answer = Err(GONE.to_string());
    crate::commands::settings::change_preferences(core, |prefs| {
        let ai = &mut prefs.ai;
        let (Some(new), Some(old)) = (
            ai.providers.iter().find(|held| held.id == new_id).cloned(),
            ai.providers.iter().find(|held| held.id == old_id).cloned(),
        ) else {
            return;
        };
        let mention = naming::key_name(&old, &ai.providers).mention;
        let service = Service::of(&new);
        if service != Service::of(&old) {
            answer = Err(words::cant_replace_other_service());
            return;
        }
        let spent = core.ledger.report(crate::dates::today()).iter().any(|used| used.provider == new_id);
        if core.chat.busy_with(new_id) || spent {
            answer = Err(words::cant_replace_answered());
            return;
        }
        let new_is_default = ai.provider == new_id;
        let model = if new_is_default { new.model.clone() } else { chosen_model(&offers, service, Some(&old), &new.model) };
        if let Some(slot) = ai.providers.iter_mut().find(|held| held.id == old_id) {
            slot.api_key = new.api_key.clone();
            slot.base_url = new.base_url.clone();
            slot.model = model;
        }
        ai.providers.retain(|held| held.id != new_id);
        if new_is_default {
            ai.provider = old_id.to_string();
        }
        answer = Ok(words::replaced(&mention));
    })
    .await?;
    if answer.is_ok() {
        core.chat.repoint(new_id, old_id);
        core.chat.save(core);
        core.keys.rename(new_id, old_id);
        core.keys.save(core);
        core.catalogs.forget(new_id);
        core.catalogs.forget(old_id);
        core.catalogs.publish(core);
    }
    answer
}

/// Records the Google plan the person said.
pub async fn set_plan(core: &'static Core, provider_id: &str, plan: PlanChoice) {
    if core.keys.set_plan(provider_id, plan, now()) {
        core.keys.save(core);
        core.catalogs.publish(core);
    }
}

/// The plan one key's spending is priced on; unknown when the key is gone or has none.
pub fn plan_of(providers: &[Provider], facts: &BTreeMap<String, KeyFacts>, provider_id: &str) -> PlanChoice {
    providers
        .iter()
        .find(|provider| provider.id == provider_id)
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

fn card_of(
    provider: &Provider,
    providers: &[Provider],
    facts: Option<&KeyFacts>,
    usage: &[Usage],
    verdict_words: String,
    is_default: bool,
) -> KeyCard {
    let service = Service::of(provider);
    let own = own_facts(provider, facts);
    let verdict = own.and_then(|facts| facts.verdict);
    let name = naming::key_name(provider, providers);
    let named = naming::is_named(provider);
    let place = match service {
        Service::ClaudeCode => words::place_claude_code(),
        Service::Local => words::place_local(on_this_pc(&provider.base_url)),
        _ if named && Service::KEYED.contains(&service) => {
            words::service_and_key(&naming::default_name(service), &tail_of(provider))
        }
        _ => words::key_ending(&tail_of(provider)),
    };
    let status_tone = if matches!(verdict, Some(Verdict::NotAccepted | Verdict::NoCredit | Verdict::SpendLimit)) {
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
        name: name.title,
        place,
        status: words::status(verdict),
        status_tone,
        verdict_words,
        plan: (service == Service::Google)
            .then(|| words::plan_line(own.map(|facts| facts.plan).unwrap_or_default(), own.is_some_and(|facts| facts.conflict))),
        default_model: (!provider.model.trim().is_empty()).then(|| model_name(provider, facts)),
        notice: retired.then(words::default_retired_notice),
        offers,
        effort,
        label: name.label,
        nameable: named || name.qualifier.is_some(),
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
            label: String::new(),
            nameable: false,
        };
    };
    let service = Service::of(&held);
    let mut probe = held.clone();
    if Service::KEYED.contains(&service) {
        probe.base_url = core.catalogs.base_url(service);
    }
    let checked = listed(&probe, service).await;
    let changed = core.keys.apply(&held.id, &fingerprint_of(&held), |facts| {
        let updated = learn_check(facts, &checked, tail_of(&held), now());
        let cleared = !facts.effort_refused.is_empty();
        facts.effort_refused.clear();
        updated || cleared
    });
    if changed {
        core.catalogs.publish(core);
    }
    let said = match checked.verdict {
        Verdict::Accepted => String::new(),
        verdict => refused_words(service, verdict, checked.refusal.as_ref()),
    };
    let is_default = chosen(&ai).is_some_and(|default| default.id == held.id);
    card_of(&held, &ai.providers, core.keys.get(&held.id).as_ref(), &usage, said, is_default)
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
            card_of(provider, &ai.providers, facts.get(&provider.id), &usage, String::new(), is_default)
        })
        .collect()
}

/// The models the picker offers, by key, with the recent ones first.
pub async fn choices(core: &'static Core, conversation: Option<String>) -> Choices {
    let ai = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let usage = core.ledger.report(crate::dates::today());
    let footer = match conversation.as_deref() {
        Some(id) if core.chat.has_answers(id) => words::footer_this_chat(),
        _ => words::footer_new_chat(),
    };
    if ai.providers.is_empty() {
        return Choices { footer, empty: Some(words::add_key_to_start()), ..Choices::default() };
    }

    let mut names = naming::key_names(&ai.providers);
    let groups: Vec<ChoiceGroup> = ai
        .providers
        .iter()
        .map(|provider| {
            let held = facts.get(&provider.id);
            let name = names.remove(&provider.id).unwrap_or_else(|| naming::key_name(provider, &ai.providers));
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
                name: name.title,
                tail: if Service::of(provider).takes_key() { tail_of(provider) } else { String::new() },
                status: words::status(own_facts(provider, held).and_then(|facts| facts.verdict)),
                offers,
                label: name.label,
                key: name.key,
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
            Some(Choice { provider_id: answerer.provider.clone(), offer: offer.clone(), key: group.key.clone() })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn used(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    #[test]
    fn ids_are_minted_once() {
        const NOW: i64 = 1_797_400_000;
        assert_eq!(mint_id(Service::Google, &used(&[]), NOW, true), "google");
        assert_eq!(mint_id(Service::Google, &used(&["google"]), NOW, true), "google-1797400000");
        assert_eq!(mint_id(Service::Google, &used(&["google", "google-1797400000"]), NOW, true), "google-1797400001");
        assert_eq!(mint_id(Service::Google, &used(&[]), NOW, false), "google-1797400000", "a key beside another is never bare");
        assert_eq!(mint_id(Service::Custom, &used(&["custom-5"]), 5, true), "custom-6");
    }
}
