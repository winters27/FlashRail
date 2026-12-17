//! Every sentence the AI setup shows: keys, verdicts, costs, plans, spending and health.

use super::effort::Effort;
use super::naming::Qualifier;
use super::{Access, FreeScope, Health, KeyButton, Plan, PlanButton, PlanChoice, PlanLine, PlanSource, Service, SpentWords};
use crate::ai::chat::Spent;
use crate::ai::pricing::Rate;
use crate::dates::Civil;
use crate::timers::{civil_from_days, days_from_civil, weekday};

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_lowercase().chain(chars).collect())
}

fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn two_figures(count: f64) -> u64 {
    if count < 10.0 {
        return count.round() as u64;
    }
    let scale = 10f64.powi(count.log10().floor() as i32 - 1);
    ((count / scale).round() * scale) as u64
}

fn answers(count: u32) -> String {
    if count == 1 {
        "1 answer".to_string()
    } else {
        format!("{} answers", grouped(u64::from(count)))
    }
}

/// One question's cost in lowercase words: "under 0.1¢", "about 0.5¢", "about 3¢", "about $1.50".
pub fn per_question(cost: f64) -> String {
    if cost < 0.001 {
        "under 0.1¢".to_string()
    } else if cost < 0.0095 {
        format!("about 0.{}¢", ((cost * 1000.0).round() as u64).clamp(1, 9))
    } else if cost < 0.995 {
        format!("about {}¢", (cost * 100.0).round() as u64)
    } else {
        format!("about ${cost:.2}")
    }
}

/// What a question costs, with how many a dollar buys under 10¢ (D17).
pub fn question(cost: f64) -> String {
    let mut said = format!("{} a question", upper_first(&per_question(cost)));
    if cost > 0.0 && cost < 0.10 {
        said.push_str(&format!(" (about {} for $1)", grouped(two_figures(1.0 / cost))));
    }
    said
}

/// A total in lowercase words: "under 1¢", "about 3¢", "about $1.24".
pub fn about_money(cost: f64) -> String {
    if (cost * 100.0).round() < 1.0 {
        "under 1¢".to_string()
    } else if cost < 0.995 {
        format!("about {}¢", (cost * 100.0).round() as u64)
    } else {
        format!("about ${cost:.2}")
    }
}

/// A total as the tally shows it: "Under 1¢", "About 3¢", "$1.24".
pub fn money(cost: f64) -> String {
    if cost >= 0.995 {
        format!("${cost:.2}")
    } else {
        upper_first(&about_money(cost))
    }
}

/// What a conversation or a month cost, short and long (R13, R26), with the Google plan unknown.
pub fn spent(spent: &Spent) -> SpentWords {
    spent_on(spent, PlanChoice::Unknown)
}

/// A count settled on the key's current plan: on the free plan what would be billed counts as
/// free, on a billed account it is added to the cost; unknown leaves it as it is.
pub fn settled(spent: &Spent, plan: PlanChoice) -> Spent {
    let mut settled = *spent;
    match plan {
        PlanChoice::Free => {
            if settled.maybe.take().is_some() {
                settled.free_plan = settled.answers.saturating_sub(settled.free + settled.included);
            }
        }
        PlanChoice::Billed => {
            if let Some(maybe) = settled.maybe.take() {
                settled.cost = Some(settled.cost.unwrap_or(0.0) + maybe);
            }
        }
        PlanChoice::Unknown => {}
    }
    settled
}

/// What a conversation or a month cost on the key's current plan (see `settled`).
pub fn spent_on(spent: &Spent, plan: PlanChoice) -> SpentWords {
    spent_words(&settled(spent, plan))
}

fn spent_words(spent: &Spent) -> SpentWords {
    let cost = spent.cost.filter(|cost| *cost > 0.0);
    let words = |short: String, long: String| SpentWords { short, long };

    if spent.answers == 0 {
        return SpentWords::default();
    }
    if spent.included == spent.answers {
        let long = match spent.worth.filter(|worth| *worth > 0.0) {
            Some(worth) => format!("Included in your Claude plan (worth {} at API prices)", about_money(worth)),
            None => "Included in your Claude plan".to_string(),
        };
        return words("In your Claude plan".to_string(), long);
    }
    if spent.unpriced > 0 {
        return match cost {
            None => words(
                "Cost unknown".to_string(),
                format!(
                    "FlashRail has no price for this model, so it can't say what {} cost.",
                    these(spent.unpriced)
                ),
            ),
            Some(cost) => words(
                format!("{}+", money(cost)),
                format!(
                    "{} so far, plus {} FlashRail couldn't price.",
                    upper_first(&about_money(cost)),
                    answers(spent.unpriced)
                ),
            ),
        };
    }
    if spent.free + spent.free_plan + spent.included == spent.answers && cost.is_none() && spent.maybe.is_none() {
        let long = if spent.free_plan > 0 { "Free so far on Google's free plan" } else { "Free so far" };
        return words("Free".to_string(), long.to_string());
    }
    if let (Some(maybe), None) = (spent.maybe, cost) {
        return words(
            format!("Free plan or {}", about_money(maybe)),
            format!(
                "Free on Google's free plan. If your Google account is billed, {} so far.",
                about_money(maybe)
            ),
        );
    }
    let Some(cost) = cost else {
        return words(
            "Cost unknown".to_string(),
            format!(
                "This service didn't report its use, so FlashRail can't say what {} cost.",
                these(spent.answers)
            ),
        );
    };
    let mut long = format!("{} so far", upper_first(&about_money(cost)));
    if let Some(maybe) = spent.maybe {
        long.push_str(&format!(", plus {} if your Google account is billed", about_money(maybe)));
    }
    words(money(cost), long)
}

fn these(count: u32) -> String {
    if count == 1 {
        "this answer".to_string()
    } else {
        format!("these {}", answers(count))
    }
}

/// The rail foot: "This month: about 42¢"; empty when nothing was answered.
pub fn this_month(spent: &Spent) -> String {
    this_month_on(spent, PlanChoice::Unknown)
}

/// The rail foot on the key's current plan, as `spent_on` words it.
pub fn this_month_on(spent: &Spent, plan: PlanChoice) -> String {
    let short = spent_on(spent, plan).short;
    if short.is_empty() {
        return String::new();
    }
    format!("This month: {}", lower_first(&short))
}

/// The prices footer: the checked date, or the stale form after 120 days.
pub fn checked(oldest: &str, today: Civil) -> String {
    let Some(date) = crate::ai::pricing::civil_of(oldest) else {
        return "Prices may have changed since FlashRail last checked them.".to_string();
    };
    let month = MONTHS[(date.month.clamp(1, 12) - 1) as usize];
    let age = days_from_civil(today.year, today.month, today.day) - days_from_civil(date.year, date.month, date.day);
    if age > 120 {
        return format!("Prices last checked {month} {} and may have changed.", date.year);
    }
    format!(
        "Prices checked {month} {}, {}. FlashRail works costs out from published prices; your provider's bill is the final word.",
        date.day, date.year
    )
}

/// Totals titles in Settings.
pub fn ai_chat_this_month() -> String {
    "AI Chat this month".to_string()
}

/// Totals titles in Settings.
pub fn ai_chat_all_time() -> String {
    "AI Chat, all time".to_string()
}

/// "Checking with Google…".
pub fn checking(service: Service) -> String {
    format!("Checking with {}…", service.short())
}

/// Said after 4 s of checking.
pub fn checking_long(service: Service) -> String {
    match service {
        Service::Google => "Still checking. Google can take up to a minute to switch on a new key.".to_string(),
        other => format!("Still checking with {}…", other.short()),
    }
}

/// What Quick AI says when no key is set up: one line, pointing at Settings.
pub fn no_key_in_settings() -> String {
    "No AI key yet. Add one in Settings: Google AI Studio gives one with a free plan in most countries.".to_string()
}

/// The label of a button a key check offers, the same in Settings and AI Chat.
pub fn key_button(button: &KeyButton) -> String {
    match button {
        KeyButton::CheckAgain => "Check again",
        KeyButton::SaveAnyway => "Save anyway",
        KeyButton::ChooseService => "Choose the service",
        KeyButton::OpenChat => "Open Chat",
        KeyButton::NameKey { .. } => "Name this key",
        KeyButton::UseForNewChats { name, .. } => return use_for_new_chats(name, None),
        KeyButton::ReplaceInstead { old, .. } => return format!("Replace {old} instead"),
    }
    .to_string()
}

/// The armed label of Replace ... instead.
pub fn confirm_replace(old: &str) -> String {
    format!("Replace {old}?")
}

/// What the buttons of a key added beside another key of its service call it.
pub fn this_key() -> String {
    "this key".to_string()
}

/// AI Chat's button for a pasted key: "Continue this chat with this key".
pub fn continue_this_chat(name: &str) -> String {
    format!("Continue this chat with {name}")
}

/// Said after Continue this chat with ... was pressed.
pub fn this_chat_uses_this_key() -> String {
    "This chat now uses this key.".to_string()
}

/// The name field's placeholder.
pub fn name_placeholder() -> String {
    "Name, like Work or Personal".to_string()
}

/// Said after a key was named.
pub fn named(name: &str) -> String {
    format!("This key is called {name} now.")
}

/// Said after a key's name was cleared while another key of its service is configured.
pub fn unnamed(key: &str) -> String {
    format!("This key goes by {key} again.")
}

/// A name refused because it holds a key.
pub fn name_looks_like_a_key() -> String {
    "That looks like an API key. Give the key a name like Work instead.".to_string()
}

/// A name refused for its length.
pub fn name_too_long() -> String {
    "Keep the name to 40 characters or fewer.".to_string()
}

/// A name refused because another key of the service has it.
pub fn name_taken(name: &str) -> String {
    format!("You already have a key called {name}.")
}

/// A model on one of several keys of its service, inside a sentence or a button.
pub fn model_on_key(model: &str, qualifier: Option<&Qualifier>) -> String {
    match qualifier {
        None => model.to_string(),
        Some(Qualifier::Named(name)) => format!("{model} on {name}"),
        Some(Qualifier::Tail(tail)) => format!("{model} on your key ending {tail}"),
        Some(Qualifier::Host(host)) => format!("{model} on {host}"),
    }
}

/// A key saved beside one other key of its service.
pub fn beside(service: Service, mention: &str) -> String {
    format!(
        "{} accepted this key. It sits beside {mention}, and each chat keeps the key it started with.",
        subject(service)
    )
}

/// A key saved beside one other key of its service that the service no longer accepts.
pub fn beside_refused(service: Service, mention: &str) -> String {
    format!(
        "{} accepted this key. {} no longer accepts {mention}; replacing it moves its chats to this key.",
        subject(service),
        subject(service)
    )
}

/// A key saved beside two or more keys of its service.
pub fn beside_many(service: Service) -> String {
    format!(
        "{} accepted this key. It sits beside your other {} keys, and each chat keeps the key it started with.",
        subject(service),
        service.short()
    )
}

/// A key that took the place of the service's only key, which the service no longer accepts.
pub fn refilled(service: Service, mention: &str) -> String {
    format!(
        "{} accepted this key. It replaces {mention}, which {} no longer accepts, and that key's chats carry on with this one.",
        subject(service),
        subject(service)
    )
}

/// Said after Replace ... instead.
pub fn replaced(old_mention: &str) -> String {
    format!("This key takes the place of {old_mention}, and its chats carry on with it.")
}

/// Replace ... instead refused: the new key already answered.
pub fn cant_replace_answered() -> String {
    "This key has already answered chats, so it can't take another key's place. Remove the key you don't want instead."
        .to_string()
}

/// Replace ... instead refused: the keys belong to different services.
pub fn cant_replace_other_service() -> String {
    "Only a key of the same service can take its place.".to_string()
}

/// A placement sentence after a verdict's own sentence, without its "<Service> accepted this key."
/// opening: "Google says this account has no API credit. … It sits beside Work, …".
pub fn after_verdict(verdict_words: &str, placement: &str, service: Service) -> String {
    let opening = format!("{} accepted this key. ", subject(service));
    let rest = placement.strip_prefix(&opening).unwrap_or(placement);
    format!("{verdict_words} {rest}")
}

/// The lead of a `.env` line when the paste held two keys of one service.
pub fn key_ending_lead(tail: &str) -> String {
    format!("Key ending {tail}: ")
}

/// A Spending row for keys no longer configured.
pub fn removed_keys(name: &str, count: usize) -> String {
    if count == 1 {
        format!("{name} (removed key)")
    } else {
        format!("{name} (removed keys)")
    }
}

fn first_sunday(year: i64, month: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    first + (7 - weekday(first)).rem_euclid(7)
}

fn pacific_offset(now: i64) -> i64 {
    let (year, _, _) = civil_from_days(now.div_euclid(86_400));
    let starts = (first_sunday(year, 3) + 7) * 86_400 + 10 * 3_600;
    let ends = first_sunday(year, 11) * 86_400 + 9 * 3_600;
    if (starts..ends).contains(&now) {
        -7 * 3_600
    } else {
        -8 * 3_600
    }
}

/// The next midnight in US Pacific time, in seconds; daylight time runs from the second Sunday
/// of March to the first Sunday of November.
pub fn next_pacific_midnight(now: i64) -> i64 {
    let local = now + pacific_offset(now);
    let next_day = local.div_euclid(86_400) + 1;
    let (year, month, day) = civil_from_days(next_day);
    let date = days_from_civil(year, month, day);
    let summer = date > first_sunday(year, 3) + 7 && date <= first_sunday(year, 11);
    let offset = if summer { -7 * 3_600 } else { -8 * 3_600 };
    next_day * 86_400 - offset
}

/// A clock time at `offset_seconds` from UTC: "4 PM", "4:30 PM".
pub fn clock_words(at: i64, offset_seconds: i32) -> String {
    let seconds = (at + i64::from(offset_seconds)).rem_euclid(86_400);
    let (hour, minute) = (seconds / 3_600, seconds % 3_600 / 60);
    let half = if hour < 12 { "AM" } else { "PM" };
    let hour = match hour % 12 {
        0 => 12,
        other => other,
    };
    if minute == 0 {
        format!("{hour} {half}")
    } else {
        format!("{hour}:{minute:02} {half}")
    }
}

fn short_date(at: i64) -> String {
    let (_, month, day) = civil_from_days(at.div_euclid(86_400));
    format!("{} {day}", &MONTHS[(month.clamp(1, 12) - 1) as usize][..3])
}

/// "That doesn't look like an API key."
pub fn not_a_key() -> String {
    "That doesn't look like an API key.".to_string()
}

/// "That looks like more than one key. Paste one at a time."
pub fn several_keys() -> String {
    "That looks like more than one key. Paste one at a time.".to_string()
}

/// A Google key that is not 39 characters.
pub fn looks_cut_off() -> String {
    "This looks shorter than a Google key usually is. If it's refused, copy it again.".to_string()
}

/// A key under 20 characters.
pub fn too_short() -> String {
    "This looks shorter than an API key usually is. If it's refused, copy it again.".to_string()
}

fn subject(service: Service) -> &'static str {
    match service {
        Service::Custom => "That service",
        other => other.short(),
    }
}

fn article(service: Service) -> &'static str {
    match service {
        Service::Google | Service::Custom => "a",
        _ => "an",
    }
}

/// A message held back because it holds a key (R3).
pub fn pasted_key(service: Service) -> String {
    format!(
        "That message holds what looks like {} {} API key, so FlashRail didn't send it.",
        article(service),
        service.name()
    )
}

/// A message held back because it holds several keys (R24).
pub fn pasted_keys() -> String {
    "That message holds what look like API keys, so FlashRail didn't send it.".to_string()
}

/// A message that holds nothing but a key: "That's a Google Gemini API key. Add it to start chatting?"
pub fn pasted_key_offer(service: Service) -> String {
    format!("That's {} {} API key. Add it to start chatting?", article(service), service.name())
}

/// "Which service gave you this key?"
pub fn need_service() -> String {
    "Which service gave you this key?".to_string()
}

/// The `sk-` guess refused by OpenAI (R17).
pub fn not_an_openai_key() -> String {
    "Not an OpenAI key? Choose the service".to_string()
}

/// Ollama not answering on this PC (R17).
pub fn ollama_not_running() -> String {
    "Ollama isn't running on this PC. Start it, then press Check again.".to_string()
}

/// The accepted verdict (R18).
pub fn accepted(service: Service, model: &str) -> String {
    let short = service.short();
    match service {
        Service::OpenAi => format!(
            "{short} accepted this key. {short} charges for every question and needs credit on the account; a ChatGPT subscription doesn't count."
        ),
        Service::Anthropic => format!(
            "{short} accepted this key. {short} charges for every question and needs credit on the account; a Claude subscription doesn't pay for it, but Max, Ultra and Team plans include monthly API credits to claim."
        ),
        Service::Xai => format!(
            "{short} accepted this key. {short} charges for every question and needs credit on the account; a SuperGrok subscription doesn't count."
        ),
        _ => format!("{} accepted this key. New chats use {model}.", subject(service)),
    }
}

/// The accepted verdict when the new key's model replaced a default that was failing (A2).
pub fn accepted_now_default(service: Service, unlisted: bool, model: &str) -> String {
    let now = new_chats_now_use(model);
    match service {
        _ if unlisted => format!("{} {now}", accepted_unlisted()),
        Service::Local | Service::ClaudeCode => now,
        Service::OpenAi | Service::Anthropic | Service::Xai => format!("{} {now}", accepted(service, model)),
        _ => format!("{} accepted this key. {now}", subject(service)),
    }
}

/// An OpenAI key that cannot list models (R18).
pub fn accepted_unlisted() -> String {
    "OpenAI accepted this key, but it can't list models, so FlashRail shows the ones it knows.".to_string()
}

/// Shown above the models an unlisted OpenAI key is offered (4.3).
pub fn unlisted_note() -> String {
    "This key can't list OpenAI's models, so FlashRail shows the ones it knows.".to_string()
}

/// A refused key (R18).
pub fn not_accepted(service: Service) -> String {
    format!(
        "{} didn't accept this key. Check that you copied all of it, or make a new one.",
        subject(service)
    )
}

/// A new Google key still refused after the waits (R2).
pub fn not_accepted_after_waiting() -> String {
    "Google didn't accept this key. If you just made it, wait a minute and paste it again.".to_string()
}

/// No API credit (R18).
pub fn no_credit(service: Service) -> String {
    let short = subject(service);
    format!("{short} says this account has no API credit. Add credit on {}'s billing page.", service.short())
}

/// A spend limit reached (R18).
pub fn spend_limit() -> String {
    "This account reached the spending limit you set.".to_string()
}

/// Google's free plan not offered where the person is (R18).
pub fn not_offered() -> String {
    "Google's free plan isn't offered where you are. Set up billing in Google AI Studio to use this key.".to_string()
}

/// A 403 on listing (R18).
pub fn blocked(service: Service, message: &str) -> String {
    format!("{} refused this key: {message}", subject(service))
}

/// No answer at all (R18).
pub fn unreachable(service: Service) -> String {
    format!("Couldn't reach {}. Check your internet connection.", service.short())
}

/// Any other answer (R18).
pub fn unexpected(service: Service, status: u16, message: &str) -> String {
    format!("{} answered with an error ({status}): {message}", subject(service))
}

/// The service too busy to answer, after FlashRail tried again.
pub fn overloaded(service: Service) -> String {
    format!("{} is busy right now. Try again in a minute.", subject(service))
}

/// Too many questions too quickly for this key, or a wait longer than FlashRail sits through.
pub fn rate_limited(service: Service) -> String {
    format!("{} is limiting how often this key can ask. Wait a moment, then try again.", subject(service))
}

/// The model declined to answer; `category` is the reason the service gave, when it gave one.
pub fn declined(category: Option<&str>) -> String {
    match category {
        Some("cyber") => "Claude declined to answer this. Its safety check flags some security questions; rewording it or choosing another model can help.",
        Some("bio") => "Claude declined to answer this. Its safety check flags some biology questions; choosing another model can help.",
        _ => "Claude declined to answer this. Rewording it or choosing another model can help.",
    }
    .to_string()
}

/// The line under an answer that ended early: `why` is the service's stop reason, nothing when
/// the answer simply stopped arriving.
pub fn cut_short(why: Option<&str>) -> String {
    match why {
        Some("model_context_window_exceeded") => {
            "This conversation is now too long for the model, so the answer stops here. Start a new chat to keep going."
        }
        Some(_) => "The answer stops here: it reached the longest answer one question can have.",
        None => "The answer stopped arriving part way, so it may be incomplete.",
    }
    .to_string()
}

/// The service closed its answer before saying anything.
pub fn stopped_answering(service: Service) -> String {
    format!("{} stopped answering before it said anything. Try again.", subject(service))
}

/// The same key pasted twice.
pub fn already_added() -> String {
    "This key is already added.".to_string()
}

/// After the default changed: "New chats now use <model>."
pub fn new_chats_now_use(model: &str) -> String {
    format!("New chats now use {model}.")
}

/// "key ending x7Qa".
pub fn key_ending(tail: &str) -> String {
    format!("key ending {tail}")
}

/// A named key card's place: "Google Gemini · key ending x7Qa".
pub fn service_and_key(service_name: &str, tail: &str) -> String {
    format!("{service_name} · {}", key_ending(tail))
}

/// Where a key card's model runs.
pub fn place_local(on_this_pc: bool) -> String {
    if on_this_pc {
        "On your computer".to_string()
    } else {
        "On a computer on your network".to_string()
    }
}

/// Claude Code's key card place.
pub fn place_claude_code() -> String {
    "Uses Claude Code on this PC".to_string()
}

/// Where an answer comes from, after the model's name: nothing for a key.
pub fn answer_place(service: Service, on_this_pc: bool) -> String {
    match service {
        Service::Local if on_this_pc => "on this PC",
        Service::Local => "on a computer on your network",
        Service::ClaudeCode => "through Claude Code",
        _ => "",
    }
    .to_string()
}

/// A key card's status word for a key's verdict.
pub fn status(verdict: Option<super::Verdict>) -> String {
    use super::Verdict;
    match verdict {
        Some(Verdict::NotAccepted) => "Not accepted",
        Some(Verdict::NoCredit) => "Out of credit",
        Some(Verdict::SpendLimit) => "Spend limit reached",
        Some(Verdict::Blocked) => "Refused",
        Some(Verdict::NotOffered) => "Needs billing",
        Some(Verdict::Unexpected) => "Couldn't check",
        Some(Verdict::Unreachable) => "Couldn't reach",
        None | Some(Verdict::NotCheckedYet) => "Not checked yet",
        Some(_) => "Works",
    }
    .to_string()
}

/// A key card whose default model was retired.
pub fn default_retired_notice() -> String {
    "Your default model was retired. Pick one below for new chats.".to_string()
}

/// The empty keys card's title.
pub fn empty_title() -> String {
    "Paste an API key to start".to_string()
}

/// The empty keys card's line.
pub fn empty_line() -> String {
    "An API key lets FlashRail ask an AI service for you. Google AI Studio gives one with a free plan in most countries.".to_string()
}

/// The paste field's placeholder.
pub fn paste_placeholder() -> String {
    "Paste an API key".to_string()
}

/// One line per service under "Other services".
pub fn service_note(service: Service) -> String {
    match service {
        Service::Google => "Google Gemini: a key from Google AI Studio, with a free plan in most countries.",
        Service::OpenAi => "OpenAI: a developer key. Every question is charged; a ChatGPT subscription doesn't count.",
        Service::Anthropic => "Anthropic: a console key. Every question is charged; Max, Ultra and Team plans include monthly API credits.",
        Service::Xai => "xAI: a console key. Every question is charged; a SuperGrok subscription doesn't count.",
        Service::OpenRouter => "OpenRouter: one key for many models, some of them free.",
        Service::Local => "Ollama: models that run on this PC, free and private.",
        Service::ClaudeCode => "Claude Code: uses the Claude Code already signed in on this PC.",
        Service::Custom => "Another service: any address that speaks OpenAI's format.",
    }
    .to_string()
}

/// The "How costs work" disclosure.
pub fn how_costs_work() -> String {
    "What a question costs depends on how much text the AI reads and writes. Services count text in tokens, about three quarters of a word each. FlashRail counts every answer and prices it from each service's published prices. Free plans may use what you send to improve the service.".to_string()
}

/// Onboarding's AI card.
pub fn onboarding() -> String {
    "Paste a key from Google AI Studio (free in most countries), or use a model on this PC.".to_string()
}

/// The default's mark on a model row.
pub fn default_mark() -> String {
    "Default for new chats and Quick AI".to_string()
}

/// The picker footer in a chat with no answers yet.
pub fn footer_new_chat() -> String {
    "Also used for new chats and Quick AI".to_string()
}

/// The picker footer in a chat with answers.
pub fn footer_this_chat() -> String {
    "Changes only this chat".to_string()
}

/// The picker's link to Settings.
pub fn manage_keys() -> String {
    "Manage keys in Settings".to_string()
}

/// The picker with no keys at all.
pub fn add_key_to_start() -> String {
    "Add an API key to start chatting.".to_string()
}

/// The picker with nothing pickable.
pub fn nothing_pickable() -> String {
    "No model your keys can use right now.".to_string()
}

/// Switching refused while an answer is coming (R12).
pub fn wait_to_switch() -> String {
    "Wait for the answer, then switch.".to_string()
}

/// The chip's tooltip.
pub fn chip_tooltip() -> String {
    "Change model  Ctrl+M".to_string()
}

/// The tally hover card's token line.
pub fn tokens_explained(tokens: u64) -> String {
    format!(
        "Services count text in tokens, about three quarters of a word each. This chat used {}.",
        grouped(tokens)
    )
}

/// The tally hover card's price line.
pub fn rate_line(model: &str, rate: Rate) -> String {
    format!(
        "{model} costs ${} per million tokens read and ${} per million written.",
        dollars(rate.input),
        dollars(rate.output)
    )
}

/// The tally hover card's price line on the free plan (R19).
pub fn free_plan_rate(rate: Rate) -> String {
    format!(
        "Free on the free plan (billed rate ${} / ${} per million tokens)",
        dollars(rate.input),
        dollars(rate.output)
    )
}

/// The tally hover card's speed line (R19).
pub fn speed(tokens_a_second: f64) -> String {
    format!("Answered at about {} tokens a second.", tokens_a_second.round() as u64)
}

fn dollars(amount: f64) -> String {
    format!("{amount:.2}")
}

/// Label for a Google model the free plan covers, plan Free (R9).
pub fn free_on_plan() -> String {
    "Free on Google's free plan".to_string()
}

/// Label for a free-plan model while the plan is unknown; the detail says what it costs if billed.
pub fn free_or_paid() -> String {
    "Free on the free plan".to_string()
}

/// Label for a model whose listing says it cannot chat.
pub fn not_a_chat_model() -> String {
    "Not a chat model".to_string()
}

/// Detail for a free-plan model while the plan is unknown.
pub fn if_billed(cost: f64) -> String {
    format!("If billed, {} a question", per_question(cost))
}

/// Label for a model only a billed account can use, plan unknown (R9).
pub fn paid_only(cost: Option<f64>) -> String {
    match cost {
        Some(cost) => format!("Only if billed · {} a question", per_question(cost)),
        None => "Only if billed".to_string(),
    }
}

/// Label for a paid-only model on the free plan.
pub fn not_on_plan() -> String {
    "Not on Google's free plan".to_string()
}

/// Label for Gemma on a billed account.
pub fn gemma_paid() -> String {
    "Google lists no paid price for Gemma".to_string()
}

/// Label for a model with no known price.
pub fn unchecked() -> String {
    "Price not checked yet".to_string()
}

/// A readable name for a Google model id that no listing names any more: "gemini-2.5-pro" reads
/// "Gemini 2.5 Pro", "gemini-3.1-flash-lite-preview" reads "Gemini 3.1 Flash-Lite Preview".
pub fn google_model_name(id: &str) -> String {
    let id = id.trim().trim_start_matches("models/");
    let words: Vec<String> = id
        .split('-')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut letters = word.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect(),
                None => String::new(),
            }
        })
        .collect();
    words.join(" ").replace("Flash Lite", "Flash-Lite")
}

/// Label for a retired Google model.
pub fn retired() -> String {
    "Google retired this model".to_string()
}

/// Label for a routed Google model.
pub fn routed(to: &str) -> String {
    format!("Google now answers this with {to}")
}

/// Label for a local model.
pub fn local(on_this_pc: bool) -> String {
    if on_this_pc {
        "Runs on your computer, free".to_string()
    } else {
        "Runs on a computer on your network, free".to_string()
    }
}

/// Label for a Claude Code model.
pub fn included() -> String {
    "Included in your Claude plan".to_string()
}

/// Label for a zero-priced OpenRouter model.
pub fn openrouter_free(per_day: Option<u32>) -> String {
    match per_day {
        Some(limit) => format!("Free · up to {} a day across all free models", grouped(u64::from(limit))),
        None => "Free".to_string(),
    }
}

/// Label after Google refused a model on this plan.
pub fn refused_on_plan() -> String {
    "Google refused it on your plan".to_string()
}

/// Label after a 403 on a model.
pub fn no_access() -> String {
    "This key couldn't use it".to_string()
}

/// Label on every model of a key that is not working (R9).
pub fn key_not_working() -> String {
    "This key isn't working right now".to_string()
}

/// What a suggestion costs, inside a fix's parentheses.
pub fn access_note(access: &Access, cost: Option<f64>) -> Option<String> {
    match access {
        Access::Free { scope: FreeScope::Model, .. } => Some("free on Google's free plan".to_string()),
        Access::Free { scope: FreeScope::Account, .. } | Access::Local => Some("free".to_string()),
        Access::Included => Some("in your Claude plan".to_string()),
        Access::FreeOrPaid => Some(match cost {
            Some(cost) => format!("free on the free plan, {} if billed", per_question(cost)),
            None => "free on the free plan".to_string(),
        }),
        Access::Paid => cost.map(|cost| format!("{} a question", per_question(cost))),
        _ => None,
    }
}

/// What a "Continue with" model costs, after the dot: "free plan", "about 0.1¢ a question".
pub fn continue_note(access: &Access, cost: Option<f64>) -> Option<String> {
    match access {
        Access::Free { scope: FreeScope::Model, .. } | Access::FreeOrPaid => Some("free plan".to_string()),
        Access::Free { scope: FreeScope::Account, .. } | Access::Local => Some("free".to_string()),
        Access::Included => Some("in your Claude plan".to_string()),
        Access::Paid => cost.map(|cost| format!("{} a question", per_question(cost))),
        _ => None,
    }
}

/// "Continue with Gemini 3.8 Flash · free plan", "Continue with GPT-6 Luna · about 0.1¢ a question".
pub fn continue_with(model: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("Continue with {model} · {note}"),
        None => format!("Continue with {model}"),
    }
}

/// The default-scoped form: "Use Gemini 3.8 Flash for new chats (…)".
pub fn use_for_new_chats(model: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("Use {model} for new chats ({note})"),
        None => format!("Use {model} for new chats"),
    }
}

/// Fix labels.
pub fn add_a_key() -> String {
    "Add a key".to_string()
}

/// Fix labels.
pub fn get_a_gemini_key() -> String {
    "Get a Gemini key".to_string()
}

/// Fix labels.
pub fn choose_another_model() -> String {
    "Choose another model".to_string()
}

/// Fix labels.
pub fn check_key() -> String {
    "Check key".to_string()
}

/// Fix labels.
pub fn add_credit() -> String {
    "Add credit".to_string()
}

/// Fix labels.
pub fn change_limit() -> String {
    "Change limit".to_string()
}

/// The row word for a standing (4.8, R10, R30).
pub fn health_word(health: Health, model: &str) -> String {
    match health {
        Health::Works => model,
        Health::NoKey => "No AI key yet",
        Health::KeyRemoved => "Key removed",
        Health::Retired => "Model retired",
        Health::NotFound => "Not found",
        Health::KeyRejected => "Key not accepted",
        Health::NoCredit => "Out of credit",
        Health::SpendLimit => "Spend limit reached",
        Health::NotOnPlan => "Not on free plan",
        Health::DailyLimit => "Free limit reached",
        Health::NotListed => "No longer listed",
    }
    .to_string()
}

/// The banner sentence for a standing; `default` words it for new chats rather than this chat.
pub fn health_sentence(health: Health, service: Service, model: &str, back_at: &str, default: bool) -> String {
    let short = subject(service);
    match (health, default) {
        (Health::Works, _) => String::new(),
        (Health::NoKey, _) => {
            "Add an API key to start chatting. Google AI Studio gives one with a free plan in most countries.".to_string()
        }
        (Health::KeyRemoved, false) => format!("The key this chat used was removed, so it can't continue on {model}."),
        (Health::KeyRemoved, true) => {
            "The key your default model used was removed. Choose another to start a chat.".to_string()
        }
        (Health::Retired, false) => {
            format!("Google retired {model}. Your next message may fail or be answered by a different model.")
        }
        (Health::Retired, true) => format!("Google retired {model}, your default for new chats."),
        (Health::NotFound, false) => {
            format!("{short} couldn't find {model} the last time this chat used it. Your next message may fail.")
        }
        (Health::NotFound, true) => {
            format!("{short} couldn't find your default model, {model}. New chats may fail.")
        }
        (Health::KeyRejected, false) => {
            format!("{short} didn't accept the key this chat uses. Check the key, or continue on another model.")
        }
        (Health::KeyRejected, true) => {
            format!("{short} didn't accept the key your default model uses. Check the key, or choose another model.")
        }
        (Health::NoCredit, false) => {
            format!("{short} says this account is out of credit. Add credit, or continue this chat on a free model.")
        }
        (Health::NoCredit, true) => {
            format!("{short} says this account is out of credit. Add credit, or use a free model for new chats.")
        }
        (Health::SpendLimit, false) => {
            "This account reached the spending limit you set. Change the limit, or continue this chat on a free model.".to_string()
        }
        (Health::SpendLimit, true) => {
            "This account reached the spending limit you set. Change the limit, or use a free model for new chats.".to_string()
        }
        (Health::NotOnPlan, false) => {
            format!("{model} isn't on Google's free plan. Continue this chat on a free model, or choose another.")
        }
        (Health::NotOnPlan, true) => {
            format!("Your default model, {model}, isn't on Google's free plan. Choose a free model for new chats.")
        }
        (Health::DailyLimit, _) => {
            format!("You've used today's free questions for {model}. They come back at {back_at}.")
        }
        (Health::NotListed, false) => format!("{short} no longer lists {model}. Your next message may fail."),
        (Health::NotListed, true) => {
            format!("{short} no longer lists your default model, {model}. New chats may fail.")
        }
    }
}

/// The Retired sentence of a conversation that follows the default, so new chats use its model too.
pub fn retired_here_and_new(model: &str) -> String {
    format!(
        "This chat and new chats use {model}, which Google retired. Your next message may fail or be answered by a different model."
    )
}

/// A Google key card's plan line (R8).
pub fn plan_line(plan: Plan, conflict: bool) -> PlanLine {
    let privacy = "On the free plan, Google may use what you send to improve its products.".to_string();
    let source_words = |source: PlanSource, since: i64| match source {
        PlanSource::Said => format!("you said so on {}", short_date(since)),
        PlanSource::Seen => format!("Google's answer on {} showed it", short_date(since)),
    };
    let line = |text: String, privacy: String| PlanLine { text, note: String::new(), privacy, buttons: vec![PlanButton::Change] };

    match plan {
        Plan::Unknown => PlanLine {
            text: "Have you added a payment method in Google AI Studio? If you haven't, you're on the free plan.".to_string(),
            note: "On AI Studio's Billing page, a 'Set up billing' button means you're on the free plan.".to_string(),
            privacy,
            buttons: vec![PlanButton::FreePlan, PlanButton::Billed, PlanButton::CheckInStudio],
        },
        Plan::Free { since, source } => line(format!("Google's free plan ({})", source_words(source, since)), privacy),
        Plan::Paid { since, .. } if conflict => line(
            format!(
                "You said it's billed, but Google answered as if this key were on the free plan on {}.",
                short_date(since)
            ),
            String::new(),
        ),
        Plan::Paid { since, source } => {
            line(format!("Your Google account is billed for use ({})", source_words(source, since)), String::new())
        }
        Plan::NotOffered { .. } => line(
            "Google's free plan isn't offered where you are, so your project needs billing.".to_string(),
            String::new(),
        ),
    }
}

/// The plan line's buttons, as their words.
pub fn plan_button(button: PlanButton) -> String {
    match button {
        PlanButton::FreePlan => "No, free plan",
        PlanButton::Billed => "Yes, it's billed",
        PlanButton::CheckInStudio => "Check in AI Studio",
        PlanButton::Change => "Change",
    }
    .to_string()
}

/// "Off", "Minimal", "Low", "Medium", "High", "Extra high", "Max".
pub fn effort_word(effort: Effort) -> String {
    match effort {
        Effort::Off => "Off",
        Effort::Minimal => "Minimal",
        Effort::Low => "Low",
        Effort::Medium => "Medium",
        Effort::High => "High",
        Effort::ExtraHigh => "Extra high",
        Effort::Max => "Max",
    }
    .to_string()
}

/// What a level does, in at most 34 characters.
pub fn effort_meaning(effort: Effort) -> String {
    match effort {
        Effort::Off => "Answers without thinking first.",
        Effort::Minimal => "Thinks only a moment.",
        Effort::Low => "Thinks briefly. Quicker.",
        Effort::Medium => "Thinks some. Fits most questions.",
        Effort::High => "Thinks longer, for hard problems.",
        Effort::ExtraHigh => "Thinks much longer. Slower.",
        Effort::Max => "Thinks as long as it needs.",
    }
    .to_string()
}

/// "Usual for this model. ", before the usual level's meaning.
pub fn usual_prefix() -> String {
    "Usual for this model. ".to_string()
}

/// What more thinking costs this model on this key, in at most 52 characters.
pub fn effort_cost(access: Access, plan: Plan, openrouter_free: bool) -> &'static str {
    if openrouter_free {
        return "This model is free; more thinking only takes longer.";
    }
    match (access, plan) {
        (Access::Free { .. }, _) | (_, Plan::Free { .. }) => "On the free plan, more thinking only takes longer.",
        (Access::FreeOrPaid, Plan::Unknown) => "Free on the free plan; if billed, it costs more.",
        _ => "Billed like the answer, so more thinking costs more.",
    }
}

/// "Applies from your next message."
pub fn effort_pending() -> String {
    "Applies from your next message.".to_string()
}

/// "Google decides until you choose."
pub fn effort_none_chosen(service: &str) -> String {
    format!("{service} decides until you choose.")
}

/// "Gemini 3.8 Flash doesn't take High effort, so it answered at its usual effort." and, when new
/// chats' effort was cleared too, " New chats now use its usual effort too."
pub fn effort_refused(model: &str, word: &str, default_cleared: bool) -> String {
    let said = format!("{model} doesn't take {word} effort, so it answered at its usual effort.");
    if default_cleared {
        format!("{said} {}", new_chats_usual_effort())
    } else {
        said
    }
}

/// "New chats now use its usual effort too."
pub fn new_chats_usual_effort() -> String {
    "New chats now use its usual effort too.".to_string()
}

/// "Gemini 3 Pro can't turn thinking off, so it answered with its usual thinking."
pub fn effort_off_refused(model: &str) -> String {
    format!("{model} can't turn thinking off, so it answered with its usual thinking.")
}

/// "That level isn't offered for this model."
pub fn effort_not_offered() -> String {
    "That level isn't offered for this model.".to_string()
}

/// "Thought for 3.4 s".
pub fn thought_for(ms: u64) -> String {
    format!("Thought for {:.1} s", ms as f64 / 1000.0)
}

/// The system message every request starts with when the person wrote instructions.
pub fn instructions_message(text: &str) -> String {
    format!("The person you're helping asked you to keep this in mind:\n\n{text}")
}

/// "2,000 of 2,000. The rest was cut."
pub fn instructions_too_long() -> String {
    "2,000 of 2,000. The rest was cut.".to_string()
}

/// "1,850 of 2,000".
pub fn instructions_count(count: usize) -> String {
    format!("{} of 2,000", grouped(count as u64))
}

/// Said under an Again or Edit that was stopped before its answer replaced the old one.
pub fn stopped_kept() -> String {
    "Stopped, so the earlier answer was kept.".to_string()
}

/// Said under an Again or Edit whose new answer came back empty.
pub fn empty_kept() -> String {
    "The new answer came back empty, so the earlier one was kept.".to_string()
}

/// Said under an answer stopped by a question asked somewhere else.
pub fn stopped_asked() -> String {
    "Stopped because another question was asked.".to_string()
}

/// Said under an answer stopped by another chat being opened or deleted.
pub fn stopped_opened() -> String {
    "Stopped because another chat was opened.".to_string()
}

/// A turn named a chat that is no longer there.
pub fn chat_deleted() -> String {
    "That chat was deleted.".to_string()
}

/// An Edit or Again whose message moved before it ran.
pub fn chat_changed() -> String {
    "This chat changed. Open it again and retry.".to_string()
}

/// "notes.txt can't be sent again, so it's left out."
pub fn edit_drops_attachment(name: &str) -> String {
    format!("{name} can't be sent again, so it's left out.")
}

/// The editor's helper line when sending replaces more than one answer.
pub fn edit_replaces() -> String {
    "Sending replaces this message and everything after it.".to_string()
}

/// Again's tooltip.
pub fn again_tooltip() -> String {
    "Answer again. Replaces this answer.".to_string()
}

/// A rename left empty.
pub fn name_needed() -> String {
    "A chat needs a name.".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_words_fit_their_lines() {
        let all = [Effort::Off, Effort::Minimal, Effort::Low, Effort::Medium, Effort::High, Effort::ExtraHigh, Effort::Max];
        for effort in all {
            let meaning = effort_meaning(effort);
            assert!(meaning.chars().count() <= 34, "{meaning} is {} characters", meaning.chars().count());
        }
        assert_eq!(effort_word(Effort::ExtraHigh), "Extra high");
        let plans = [Plan::Unknown, Plan::Free { since: 1, source: PlanSource::Said }, Plan::Paid { since: 1, source: PlanSource::Seen }];
        let accesses = [Access::Paid, Access::FreeOrPaid, Access::Free { per_day: None, scope: FreeScope::Model }];
        for plan in plans {
            for access in accesses.clone() {
                for free in [false, true] {
                    let cost = effort_cost(access.clone(), plan, free);
                    assert!(cost.chars().count() <= 52, "{cost} is {} characters", cost.chars().count());
                }
            }
        }
        assert_eq!(effort_cost(Access::Paid, Plan::Unknown, true), "This model is free; more thinking only takes longer.");
        assert_eq!(effort_cost(Access::Paid, Plan::Free { since: 1, source: PlanSource::Said }, false), "On the free plan, more thinking only takes longer.");
        assert_eq!(effort_cost(Access::FreeOrPaid, Plan::Unknown, false), "Free on the free plan; if billed, it costs more.");
        assert_eq!(effort_cost(Access::Paid, Plan::Unknown, false), "Billed like the answer, so more thinking costs more.");
        assert_eq!(
            effort_refused("Gemini 3.8 Flash", "High", true),
            "Gemini 3.8 Flash doesn't take High effort, so it answered at its usual effort. New chats now use its usual effort too."
        );
        assert_eq!(thought_for(3_400), "Thought for 3.4 s");
        assert_eq!(instructions_count(1_850), "1,850 of 2,000");
        assert_eq!(effort_none_chosen("Google"), "Google decides until you choose.");
    }

    #[test]
    fn nothing_says_an_anthropic_key_cannot_chat() {
        for words in [accepted(Service::Anthropic, "Claude Sonnet 5.5"), service_note(Service::Anthropic)] {
            assert!(!words.to_lowercase().contains("can't chat"), "{words}");
            assert!(words.contains("Max, Ultra and Team plans include monthly API credits"), "{words}");
        }
    }

    #[test]
    fn a_busy_declining_or_cut_short_answer_reads_plainly() {
        assert_eq!(overloaded(Service::Anthropic), "Anthropic is busy right now. Try again in a minute.");
        assert_eq!(
            rate_limited(Service::Anthropic),
            "Anthropic is limiting how often this key can ask. Wait a moment, then try again."
        );
        assert_eq!(stopped_answering(Service::Anthropic), "Anthropic stopped answering before it said anything. Try again.");
        assert!(declined(Some("cyber")).contains("security"));
        assert!(declined(Some("bio")).contains("biology"));
        assert_eq!(declined(None), declined(Some("something_new")));
        assert_ne!(cut_short(Some("max_tokens")), cut_short(None));
        assert!(cut_short(Some("model_context_window_exceeded")).contains("Start a new chat"));
    }

    #[test]
    fn a_google_id_no_listing_names_reads_as_a_name() {
        assert_eq!(google_model_name("gemini-2.5-pro"), "Gemini 2.5 Pro");
        assert_eq!(google_model_name("models/gemini-3.1-flash-lite-preview"), "Gemini 3.1 Flash-Lite Preview");
        assert_eq!(google_model_name("gemma-4"), "Gemma 4");
    }

    #[test]
    fn status_words_never_say_works_for_a_refused_key() {
        use super::super::Verdict;
        for (verdict, said) in [
            (Some(Verdict::Accepted), "Works"),
            (Some(Verdict::AcceptedUnlisted), "Works"),
            (Some(Verdict::NotAccepted), "Not accepted"),
            (Some(Verdict::NoCredit), "Out of credit"),
            (Some(Verdict::SpendLimit), "Spend limit reached"),
            (Some(Verdict::Blocked), "Refused"),
            (Some(Verdict::NotOffered), "Needs billing"),
            (Some(Verdict::Unexpected), "Couldn't check"),
            (Some(Verdict::Unreachable), "Couldn't reach"),
            (Some(Verdict::NotCheckedYet), "Not checked yet"),
            (None, "Not checked yet"),
        ] {
            assert_eq!(status(verdict), said, "{verdict:?}");
        }
    }

    #[test]
    fn question_cost_bounds() {
        assert_eq!(question(0.0009), "Under 0.1¢ a question (about 1,100 for $1)");
        assert_eq!(question(0.0053), "About 0.5¢ a question (about 190 for $1)");
        assert_eq!(question(0.0096), "About 1¢ a question (about 100 for $1)");
        assert_eq!(question(0.03), "About 3¢ a question (about 33 for $1)");
        assert_eq!(question(0.996), "About $1.00 a question");
        assert_eq!(question(1.5), "About $1.50 a question");
        assert_eq!(question(0.00525), "About 0.5¢ a question (about 190 for $1)");
    }

    fn spent_with(answers: u32, set: impl FnOnce(&mut Spent)) -> Spent {
        let mut spent = Spent { answers, ..Spent::default() };
        set(&mut spent);
        spent
    }

    #[test]
    fn spent_rows_in_order() {
        let rows: Vec<(Spent, &str, &str)> = vec![
            (Spent::default(), "", ""),
            (
                spent_with(2, |s| {
                    s.included = 2;
                    s.worth = Some(0.03);
                }),
                "In your Claude plan",
                "Included in your Claude plan (worth about 3¢ at API prices)",
            ),
            (
                spent_with(3, |s| s.unpriced = 3),
                "Cost unknown",
                "FlashRail has no price for this model, so it can't say what these 3 answers cost.",
            ),
            (
                spent_with(3, |s| {
                    s.unpriced = 2;
                    s.cost = Some(0.03);
                }),
                "About 3¢+",
                "About 3¢ so far, plus 2 answers FlashRail couldn't price.",
            ),
            (
                spent_with(2, |s| {
                    s.free = 1;
                    s.free_plan = 1;
                }),
                "Free",
                "Free so far on Google's free plan",
            ),
            (spent_with(1, |s| s.free = 1), "Free", "Free so far"),
            (
                spent_with(2, |s| s.maybe = Some(0.01)),
                "Free plan or about 1¢",
                "Free on Google's free plan. If your Google account is billed, about 1¢ so far.",
            ),
            (spent_with(4, |s| s.cost = Some(0.03)), "About 3¢", "About 3¢ so far"),
            (
                spent_with(4, |s| {
                    s.cost = Some(0.03);
                    s.maybe = Some(0.01);
                }),
                "About 3¢",
                "About 3¢ so far, plus about 1¢ if your Google account is billed",
            ),
            (spent_with(9, |s| s.cost = Some(1.24)), "$1.24", "About $1.24 so far"),
            (spent_with(1, |s| s.cost = Some(0.002)), "Under 1¢", "Under 1¢ so far"),
            (
                spent_with(2, |_| {}),
                "Cost unknown",
                "This service didn't report its use, so FlashRail can't say what these 2 answers cost.",
            ),
        ];

        for (spent, short, long) in rows {
            let said = self::spent(&spent);
            assert_eq!((said.short.as_str(), said.long.as_str()), (short, long), "{spent:?}");
        }

        assert_eq!(this_month(&spent_with(4, |s| s.cost = Some(0.42))), "This month: about 42¢");
        assert_eq!(this_month(&spent_with(1, |s| s.free = 1)), "This month: free");
        assert_eq!(this_month(&spent_with(1, |s| s.included = 1)), "This month: in your Claude plan");
        assert_eq!(this_month(&spent_with(1, |s| s.maybe = Some(0.01))), "This month: free plan or about 1¢");
        assert_eq!(this_month(&spent_with(1, |s| s.unpriced = 1)), "This month: cost unknown");
        assert_eq!(this_month(&Spent::default()), "");
    }

    #[test]
    fn pacific_midnight_in_both_seasons() {
        let at = |year: i64, month: i64, day: i64, hour: i64| days_from_civil(year, month, day) * 86_400 + hour * 3_600;

        assert_eq!(next_pacific_midnight(at(2026, 12, 16, 12)), at(2026, 12, 17, 8));
        assert_eq!(next_pacific_midnight(at(2026, 12, 17, 7)), at(2026, 12, 17, 8));
        assert_eq!(next_pacific_midnight(at(2026, 7, 1, 12)), at(2026, 7, 2, 7));
        assert_eq!(next_pacific_midnight(at(2026, 7, 2, 6)), at(2026, 7, 2, 7));
        assert_eq!(next_pacific_midnight(at(2026, 3, 7, 12)), at(2026, 3, 8, 8));
        assert_eq!(next_pacific_midnight(at(2026, 3, 8, 12)), at(2026, 3, 9, 7));
        assert_eq!(next_pacific_midnight(at(2026, 10, 31, 12)), at(2026, 11, 1, 7));
        assert_eq!(next_pacific_midnight(at(2026, 11, 1, 12)), at(2026, 11, 2, 8));
    }

    #[test]
    fn clock_words_with_fixed_offsets() {
        let midnight_utc = days_from_civil(2026, 12, 17) * 86_400;
        assert_eq!(clock_words(midnight_utc, -8 * 3_600), "4 PM");
        assert_eq!(clock_words(midnight_utc, -5 * 3_600), "7 PM");
        assert_eq!(clock_words(midnight_utc, 5 * 3_600 + 1_800), "5:30 AM");
        assert_eq!(clock_words(midnight_utc, 0), "12 AM");
        assert_eq!(clock_words(midnight_utc + 12 * 3_600, 0), "12 PM");
        assert_eq!(clock_words(midnight_utc + 16 * 3_600 + 30 * 60, 0), "4:30 PM");
    }
}
