//! What FlashRail learned about each key, kept in `ai-keys.json`: its fingerprint and tail, its
//! last verdict and listing, the Google plan, and what each model refused. Never the key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::listing::{Quota, Refusal};
use super::{model_key, plans, words, KeyFacts, Listing, Plan, PlanChoice, PlanSource, Refused, Service, Verdict};

const FILE: &str = "ai-keys.json";

const TROUBLE: &str = "ai-keys";

const SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Around,
    layout: crate::json_store::Layout::Readable,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "AI keys",
};

/// Every key's facts by provider id, as state on `Core` (field `keys`).
#[derive(Default)]
pub struct Facts {
    held: Mutex<BTreeMap<String, KeyFacts>>,
    dir: Mutex<Option<PathBuf>>,
    read_the_file: AtomicBool,
}

impl Facts {
    /// Empty and unread; nothing is written before `load`.
    pub fn new() -> Self {
        Self::default()
    }

    fn held(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, KeyFacts>> {
        self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads what was learned before FlashRail was last closed.
    pub fn load(&self, dir: &Path) {
        let read: BTreeMap<String, KeyFacts> = crate::json_store::load(&dir.join(FILE), &SCHEMA);
        *self.held() = read;
        *self.dir.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir.to_path_buf());
        self.read_the_file.store(true, Ordering::Relaxed);
    }

    fn write_to(&self, dir: &Path) -> Result<(), String> {
        if !self.read_the_file.load(Ordering::Relaxed) {
            crate::say!("not saving AI keys: they were never loaded");
            return Ok(());
        }
        let held = self.held().clone();
        crate::json_store::save_atomic(&dir.join(FILE), &held, &SCHEMA).map_err(|err| err.to_string())
    }

    fn write_loaded(&self) {
        let dir = self.dir.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(dir) = dir {
            if let Err(why) = self.write_to(&dir) {
                crate::log::write(&format!("[ai] could not save what FlashRail learned about the AI keys: {why}"));
            }
        }
    }

    /// Writes them out and reports it when that does not work.
    pub fn save(&self, core: &'static crate::core::Core) {
        match self.write_to(&crate::state::data_dir(core)) {
            Ok(()) => crate::status::resolved(core, TROUBLE),
            Err(err) => crate::status::report(
                core,
                TROUBLE,
                format!("FlashRail could not save what it learned about your AI keys: {err}"),
                Some("ai"),
            ),
        }
    }

    /// One provider's facts.
    pub fn get(&self, provider_id: &str) -> Option<KeyFacts> {
        self.held().get(provider_id).cloned()
    }

    /// Every provider's facts.
    pub fn all(&self) -> BTreeMap<String, KeyFacts> {
        self.held().clone()
    }

    /// Starts a provider's facts over for a new key.
    pub fn reset(&self, provider_id: &str, fingerprint: &str, tail: &str, verdict: Verdict, listing: Option<Listing>, now: i64) {
        self.held().insert(
            provider_id.to_string(),
            KeyFacts {
                fingerprint: fingerprint.to_string(),
                tail: tail.to_string(),
                verdict: Some(verdict),
                verdict_at: now,
                listing,
                ..KeyFacts::default()
            },
        );
    }

    /// Drops a provider's facts.
    pub fn forget(&self, provider_id: &str) {
        self.held().remove(provider_id);
    }

    /// Moves `from`'s facts over `to`'s, for a key that took another key's place; with nothing to
    /// move, `to`'s are dropped, since they describe a key it no longer holds.
    pub fn rename(&self, from: &str, to: &str) {
        let mut held = self.held();
        match held.remove(from) {
            Some(moved) => {
                held.insert(to.to_string(), moved);
            }
            None => {
                held.remove(to);
            }
        }
    }

    /// The plan the person said; true when it changed anything.
    pub fn set_plan(&self, provider_id: &str, plan: PlanChoice, now: i64) -> bool {
        let mut held = self.held();
        let facts = held.entry(provider_id.to_string()).or_default();
        let before = facts.clone();
        facts.plan = match plan {
            PlanChoice::Free => Plan::Free { since: now, source: PlanSource::Said },
            PlanChoice::Billed => Plan::Paid { since: now, source: PlanSource::Said },
            PlanChoice::Unknown => Plan::Unknown,
        };
        facts.conflict = false;
        *facts != before
    }

    /// Changes one provider's facts when `fingerprint` is still its key's; saves and answers true
    /// when the change changed anything.
    pub fn apply(&self, provider_id: &str, fingerprint: &str, change: impl FnOnce(&mut KeyFacts) -> bool) -> bool {
        let changed = {
            let mut held = self.held();
            let facts = held.entry(provider_id.to_string()).or_default();
            if facts.fingerprint.is_empty() {
                facts.fingerprint = fingerprint.to_string();
            }
            if facts.fingerprint != fingerprint {
                return false;
            }
            change(facts)
        };
        if changed {
            self.write_loaded();
        }
        changed
    }
}

fn free_tier(refusal: &Refusal) -> bool {
    let lower = refusal.message.to_ascii_lowercase();
    lower.contains("free_tier") || lower.contains("freetier") || refusal.quotas.iter().any(|quota| quota.id.contains("FreeTier"))
}

fn retry_in_hours(lower: &str) -> bool {
    lower.split("retry in ").skip(1).any(|rest| {
        let number: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let unit = rest[number.len()..].trim_start();
        number.parse::<f64>().is_ok_and(|hours| hours >= 1.0) && unit.starts_with('h')
    })
}

fn limit_in(lower: &str) -> Option<u64> {
    lower.split("limit: ").skip(1).find_map(|rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
}

fn daily_limit_in_message(refusal: &Refusal) -> bool {
    let lower = refusal.message.to_ascii_lowercase();
    lower.contains("free_tier")
        && (lower.contains("perday") || refusal.retry_seconds.is_some_and(|seconds| seconds >= 3_600) || retry_in_hours(&lower))
}

fn names_model(quota: &Quota, key: &str) -> bool {
    quota.model.as_deref().is_none_or(|model| model_key(model) == key)
}

fn set_verdict(facts: &mut KeyFacts, verdict: Verdict, now: i64) {
    if facts.verdict != Some(verdict) {
        facts.verdict = Some(verdict);
        facts.verdict_at = now;
    }
}

fn refuse(facts: &mut KeyFacts, key: &str, kind: Refused, now: i64) {
    if facts.refused.get(key).map(|(held, _)| *held) != Some(kind) {
        facts.refused.insert(key.to_string(), (kind, now));
    }
}

fn paid_seen(facts: &mut KeyFacts, now: i64) {
    if !matches!(facts.plan, Plan::Paid { source: PlanSource::Seen, .. }) {
        facts.plan = Plan::Paid { since: now, source: PlanSource::Seen };
    }
    facts.conflict = false;
    facts.refused.retain(|_, (kind, _)| *kind != Refused::NotOnPlan);
}

/// What a refused request teaches about the key and the model (R7, R27, R44); true when anything
/// changed. `verdict` is `listing::verdict_of` for the same refusal.
pub fn learn_refusal(facts: &mut KeyFacts, service: Service, model: &str, refusal: &Refusal, verdict: Verdict, now: i64) -> bool {
    let before = facts.clone();
    let key = model_key(model);
    let lower = refusal.message.to_ascii_lowercase();
    let names_this_model = !key.is_empty() && lower.contains(&key);

    if service == Service::Google {
        match refusal.status {
            429 if free_tier(refusal) => {
                match facts.plan {
                    Plan::Unknown | Plan::Free { source: PlanSource::Said, .. } => {
                        facts.plan = Plan::Free { since: now, source: PlanSource::Seen };
                    }
                    Plan::Paid { source: PlanSource::Said, .. } => facts.conflict = true,
                    Plan::Free { source: PlanSource::Seen, .. }
                    | Plan::Paid { source: PlanSource::Seen, .. }
                    | Plan::NotOffered { .. } => {}
                }
                let none_left = refusal.quotas.iter().any(|quota| {
                    quota.id.contains("FreeTier") && names_model(quota, &key) && quota.value.is_none_or(|value| value == 0)
                }) || refusal.message.contains("limit: 0");
                if none_left {
                    refuse(facts, &key, Refused::NotOnPlan, now);
                }
                let from_quota = refusal
                    .quotas
                    .iter()
                    .filter(|quota| quota.id.contains("PerDay"))
                    .find_map(|quota| quota.value.filter(|value| *value > 0));
                let from_message = !none_left && daily_limit_in_message(refusal);
                if from_quota.is_some() || from_message {
                    let until = words::next_pacific_midnight(now);
                    if facts.limited_until.get(&key) != Some(&until) {
                        facts.limited_until.insert(key.clone(), until);
                        facts.limited_at.insert(key.clone(), now);
                    }
                    let per_day = from_quota.or_else(|| limit_in(&refusal.message.to_ascii_lowercase()).filter(|limit| *limit > 0));
                    if let Some(per_day) = per_day {
                        facts.daily.insert(key.clone(), u32::try_from(per_day).unwrap_or(u32::MAX));
                    }
                }
            }
            429 if refusal.quotas.iter().any(|quota| quota.id.contains("PerProjectPerModel")) => paid_seen(facts, now),
            402 => paid_seen(facts, now),
            400 if refusal.status_word.as_deref() == Some("FAILED_PRECONDITION") => {
                if !matches!(facts.plan, Plan::NotOffered { .. }) {
                    facts.plan = Plan::NotOffered { since: now };
                }
            }
            _ => {}
        }
    }

    if refusal.status == 404 && names_this_model {
        refuse(facts, &key, Refused::NotFound, now);
    }
    if refusal.status == 403 && names_this_model {
        refuse(facts, &key, Refused::NoAccess, now);
    }
    if matches!(verdict, Verdict::NotAccepted | Verdict::NoCredit | Verdict::SpendLimit) {
        set_verdict(facts, verdict, now);
    }

    *facts != before
}

/// What an answer teaches (R7, R27, R44); true when anything changed.
pub fn learn_answer(facts: &mut KeyFacts, service: Service, model: &str, now: i64) -> bool {
    let before = facts.clone();
    let key = model_key(model);

    if !matches!(facts.verdict, Some(Verdict::Accepted | Verdict::AcceptedUnlisted)) {
        set_verdict(facts, Verdict::Accepted, now);
    }
    if service == Service::Google && plans::google_tier(&key) == plans::GoogleTier::PaidOnly {
        paid_seen(facts, now);
    }
    facts.refused.remove(&key);
    facts.limited_until.remove(&key);
    facts.limited_at.remove(&key);

    *facts != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::catalog::listing::refusal_of;
    use crate::ai::catalog::recognize::fingerprint;

    const NOW: i64 = 1_797_400_000;

    const FREE_TIER: &str = r#"{"error":{"code":429,"message":"Quota exceeded for metric: generate_content_free_tier_requests, limit: 0","status":"RESOURCE_EXHAUSTED"}}"#;

    const BAD_KEY: &str = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#;

    #[test]
    fn apply_with_another_keys_fingerprint_changes_nothing() {
        let held = Facts::new();
        let key_a = format!("AIza{}", "a".repeat(35));
        let key_b = format!("AIza{}", "b".repeat(35));
        held.reset("google", &fingerprint(&key_b), "bbbb", Verdict::Accepted, None, NOW);
        let before = held.get("google");

        let refused = refusal_of(400, BAD_KEY, "");
        let changed = held.apply("google", &fingerprint(&key_a), |facts| {
            learn_refusal(facts, Service::Google, "gemini-3.8-flash", &refused, Verdict::NotAccepted, NOW + 60)
        });

        assert!(!changed);
        assert_eq!(held.get("google"), before);
    }

    #[test]
    fn paid_proof_clears_the_conflict() {
        let mut facts = KeyFacts { plan: Plan::Paid { since: NOW, source: PlanSource::Said }, ..KeyFacts::default() };
        let free = refusal_of(429, FREE_TIER, "");

        assert!(learn_refusal(&mut facts, Service::Google, "gemini-3.8-flash", &free, Verdict::Unexpected, NOW));
        assert!(facts.conflict, "free evidence against a said paid plan is a conflict");

        assert!(learn_answer(&mut facts, Service::Google, "gemini-4-neon", NOW + 60));
        assert!(!facts.conflict);
        assert!(matches!(facts.plan, Plan::Paid { source: PlanSource::Seen, .. }), "{:?}", facts.plan);

        learn_refusal(&mut facts, Service::Google, "gemini-3.8-flash", &free, Verdict::Unexpected, NOW + 120);
        assert!(!facts.conflict, "free evidence leaves a seen paid plan alone");
        assert!(matches!(facts.plan, Plan::Paid { source: PlanSource::Seen, .. }), "{:?}", facts.plan);
    }
}
