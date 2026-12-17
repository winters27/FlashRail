//! One listing request and one parser per service, and what each refusal means for a key.

use std::time::Duration;

use serde_json::Value;

use super::effort::Effort;
use super::recognize::redact;
use super::{model_key, plans, ListedModel, Listing, Reasoning, Service, Verdict};
use crate::ai::provider::{short_model, Provider, Wire};

/// How long a listing may take to connect.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a listing may take in all.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
const MOST_PAGES: usize = 5;

/// One quota a refusal names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quota {
    pub id: String,
    pub value: Option<u64>,
    pub model: Option<String>,
}

/// A refusal, read out of whatever body the service sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
    pub code: Option<String>,
    pub status_word: Option<String>,
    pub reasons: Vec<String>,
    pub detail_code: Option<String>,
    pub quotas: Vec<Quota>,
    /// Whole seconds from a `RetryInfo` detail's `retryDelay` ("3600s").
    pub retry_seconds: Option<u64>,
}

/// Why a listing could not be had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Refused(Refusal),
    Unreachable(String),
}

/// A client with the listing timeouts.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TOTAL_TIMEOUT)
        .build()
        .unwrap_or_default()
}

/// Reads an error body (R6); the key never survives into `message`.
pub fn refusal_of(status: u16, body: &str, key: &str) -> Refusal {
    let parsed: Value = serde_json::from_str(body.trim()).unwrap_or(Value::Null);
    let value = match &parsed {
        Value::Array(items) if items.len() == 1 => &items[0],
        _ => &parsed,
    };
    let error = value.get("error");

    let message = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .or_else(|| error.and_then(Value::as_str))
        .or_else(|| value.get("message").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| if parsed.is_null() { body.trim().chars().take(300).collect() } else { String::new() });

    let code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .or_else(|| value.get("code").and_then(Value::as_str))
        .map(str::to_string);

    let status_word = error
        .and_then(|error| error.get("status"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let details = error.and_then(|error| error.get("details"));
    let listed = details.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);

    let reasons = listed
        .iter()
        .filter_map(|detail| detail.get("reason").and_then(Value::as_str))
        .map(str::to_string)
        .collect();

    let detail_code = details
        .filter(|details| details.is_object())
        .and_then(|details| details.get("error_code"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let quotas = listed
        .iter()
        .filter_map(|detail| detail.get("violations").and_then(Value::as_array))
        .flatten()
        .map(|violation| Quota {
            id: violation.get("quotaId").and_then(Value::as_str).unwrap_or_default().to_string(),
            value: violation.get("quotaValue").and_then(|value| {
                value.as_u64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
            }),
            model: violation
                .pointer("/quotaDimensions/model")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
        .collect();

    let retry_seconds = listed
        .iter()
        .filter_map(|detail| detail.get("retryDelay").and_then(Value::as_str))
        .find_map(|delay| delay.trim().strip_suffix('s').and_then(|seconds| seconds.trim().parse::<f64>().ok()))
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| seconds as u64);

    Refusal { status, message: redact(&message, key), code, status_word, reasons, detail_code, quotas, retry_seconds }
}

/// What a listing's answer says about the key (4.3, R6, R27).
pub fn verdict_of(service: Service, key: &str, refusal: &Refusal) -> Verdict {
    let status = refusal.status;
    let message = refusal.message.as_str();
    let lower = message.to_ascii_lowercase();
    let code = refusal.code.as_deref().unwrap_or("");

    if (200..300).contains(&status) {
        return Verdict::Accepted;
    }

    if service == Service::Google {
        if status == 401 {
            return Verdict::NotActiveYet;
        }
        if status == 400 {
            if key.starts_with("AQ.") && message.contains("Invalid Auth key") {
                return Verdict::NotActiveYet;
            }
            let bad_key = ["API key not valid", "valid API key", "Invalid Auth key"].iter().any(|said| message.contains(said))
                || refusal.reasons.iter().any(|reason| reason == "API_KEY_INVALID" || reason == "API_KEY_EXPIRED");
            if bad_key {
                return Verdict::NotAccepted;
            }
            if refusal.status_word.as_deref() == Some("FAILED_PRECONDITION") {
                return Verdict::NotOffered;
            }
        }
    }

    if service == Service::Xai && status == 400 && message.contains("Incorrect API key") {
        return Verdict::NotAccepted;
    }

    if service == Service::OpenAi
        && (status == 401 || status == 403)
        && (message.contains("api.model.read") || message.contains("Missing scopes"))
    {
        return Verdict::AcceptedUnlisted;
    }

    if status == 401 {
        return Verdict::NotAccepted;
    }

    if service == Service::OpenAi && status == 429 && code.ends_with("_spend_limit_exceeded") {
        return Verdict::SpendLimit;
    }

    if service == Service::Anthropic && status == 429 && refusal.detail_code.as_deref() == Some("enforced_spend_limit_reached") {
        return Verdict::SpendLimit;
    }

    if service == Service::Anthropic && status == 400 && lower.contains("credit balance is too low") {
        return Verdict::NoCredit;
    }

    if status == 402
        || (service == Service::OpenAi && status == 429 && matches!(code, "credit_balance_exhausted" | "insufficient_quota"))
        || (service == Service::Xai && status == 403 && lower.contains("credit"))
    {
        return Verdict::NoCredit;
    }

    if status == 403 {
        return Verdict::Blocked;
    }

    Verdict::Unexpected
}

fn rows(body: &Value, field: &str) -> Vec<Value> {
    body.get(field)
        .and_then(Value::as_array)
        .or_else(|| body.as_array())
        .cloned()
        .unwrap_or_default()
}

fn text(row: &Value, field: &str) -> String {
    row.get(field).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    value.as_f64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn named(id: String, name: String, chat: bool) -> ListedModel {
    let name = if name.trim().is_empty() { short_model(Wire::OpenAi, &id) } else { name };
    ListedModel { id, name, chat, ..ListedModel::default() }
}

/// Claude Code's own aliases as a listing.
pub fn claude_code_listing() -> Listing {
    Listing {
        models: crate::ai::claude_code::MODELS
            .iter()
            .map(|(id, label)| ListedModel { id: (*id).to_string(), name: (*label).to_string(), chat: true, ..ListedModel::default() })
            .collect(),
        ..Listing::default()
    }
}

/// One service's models body as a listing (4.3).
pub fn parse(service: Service, body: &Value) -> Listing {
    let models = match service {
        Service::Google => rows(body, "data")
            .iter()
            .map(|row| {
                let id = model_key(&text(row, "id"));
                let chat = plans::google_chats(&id);
                named(id, text(row, "display_name"), chat)
            })
            .collect(),
        Service::OpenAi => rows(body, "data")
            .iter()
            .map(|row| {
                let id = text(row, "id");
                let chat = plans::openai_chats(&id);
                ListedModel {
                    created: row.get("created").and_then(Value::as_i64),
                    ..named(id, String::new(), chat)
                }
            })
            .collect(),
        Service::Anthropic => rows(body, "data")
            .iter()
            .filter(|row| row.get("lifecycle").and_then(Value::as_str) != Some("retired"))
            .map(|row| named(text(row, "id"), text(row, "display_name"), true))
            .collect(),
        Service::Xai => rows(body, "models")
            .iter()
            .map(|row| ListedModel {
                input: number(row.get("prompt_text_token_price")).map(|cents| cents / 10_000.0),
                output: number(row.get("completion_text_token_price")).map(|cents| cents / 10_000.0),
                created: row.get("created").and_then(Value::as_i64),
                ..named(text(row, "id"), String::new(), true)
            })
            .collect(),
        Service::OpenRouter => rows(body, "data")
            .iter()
            .map(|row| {
                let prompt = number(row.pointer("/pricing/prompt")).map(|per_token| per_token * 1_000_000.0);
                let completion = number(row.pointer("/pricing/completion")).map(|per_token| per_token * 1_000_000.0);
                let request_fee = number(row.pointer("/pricing/request")).is_some_and(|fee| fee > 0.0);
                let priced = !request_fee || prompt.is_some_and(|p| p > 0.0) || completion.is_some_and(|c| c > 0.0);
                let chat = row
                    .pointer("/architecture/output_modalities")
                    .and_then(Value::as_array)
                    .is_some_and(|modalities| modalities.len() == 1 && modalities[0].as_str() == Some("text"));
                ListedModel {
                    input: prompt.filter(|_| priced),
                    output: completion.filter(|_| priced),
                    created: row.get("created").and_then(Value::as_i64),
                    reasoning: reasoning_of(row),
                    ..named(text(row, "id"), text(row, "name"), chat)
                }
            })
            .collect(),
        Service::Local | Service::Custom => rows(body, "data")
            .iter()
            .filter_map(|row| row.get("id").and_then(Value::as_str).or_else(|| row.as_str()).map(str::to_string))
            .filter(|id| !id.is_empty())
            .map(|id| named(id, String::new(), true))
            .collect(),
        Service::ClaudeCode => return claude_code_listing(),
    };
    Listing { models, ..Listing::default() }
}

fn reasoning_of(row: &Value) -> Option<Reasoning> {
    let reasoning = row.get("reasoning")?;
    let listed = reasoning.get("supported_efforts")?.as_array()?;
    let mandatory = reasoning.get("mandatory").and_then(Value::as_bool).unwrap_or(false);
    let mut efforts: Vec<Effort> = listed
        .iter()
        .filter_map(Value::as_str)
        .filter_map(Effort::from_wire)
        .filter(|effort| !(mandatory && *effort == Effort::Off))
        .collect();
    efforts.sort();
    efforts.dedup();
    let default = reasoning.get("default_effort").and_then(Value::as_str).and_then(Effort::from_wire);
    Some(Reasoning { efforts, default, mandatory })
}

/// OpenRouter's key body: whether the account never bought credit, and its free requests a day.
pub fn parse_openrouter_key(body: &Value) -> (Option<bool>, Option<u32>) {
    let free_tier = body.pointer("/data/is_free_tier").and_then(Value::as_bool);
    let per_day = body
        .pointer("/data/free_model_daily_requests/limit")
        .and_then(Value::as_u64)
        .and_then(|limit| u32::try_from(limit).ok());
    (free_tier, per_day)
}

async fn get(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    key: &str,
) -> Result<Result<Value, Refusal>, FetchError> {
    let mut request = client.get(url).timeout(TOTAL_TIMEOUT);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|err| FetchError::Unreachable(redact(&err.to_string(), key)))?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .await
        .map_err(|err| FetchError::Unreachable(redact(&err.to_string(), key)))?;
    if !(200..300).contains(&status) {
        return Ok(Err(refusal_of(status, &body, key)));
    }
    serde_json::from_str(&body)
        .map(Ok)
        .map_err(|err| FetchError::Unreachable(format!("the list could not be read: {err}")))
}

async fn get_ok(client: &reqwest::Client, url: &str, headers: &[(String, String)], key: &str) -> Result<Value, FetchError> {
    get(client, url, headers, key).await?.map_err(FetchError::Refused)
}

/// Lists the models `provider`'s key can see (4.3, R28).
pub async fn fetch(client: &reqwest::Client, provider: &Provider, now: i64) -> Result<Listing, FetchError> {
    let service = Service::of(provider);
    if service == Service::ClaudeCode {
        return Ok(Listing { at: now, ..claude_code_listing() });
    }

    crate::ai::provider::check(&provider.base_url).map_err(|why| FetchError::Unreachable(why.message().to_string()))?;

    let key = provider.api_key.trim();
    let base = provider.base_url.trim().trim_end_matches('/');
    let bearer = crate::ai::openai::headers(provider);

    let mut listing = match service {
        Service::Anthropic => {
            let headers = vec![
                ("x-api-key".to_string(), key.to_string()),
                ("anthropic-version".to_string(), crate::ai::anthropic::VERSION.to_string()),
            ];
            let mut models = Vec::new();
            let mut after: Option<String> = None;
            for _ in 0..MOST_PAGES {
                let url = match &after {
                    Some(last) => crate::ai::anthropic::endpoint(base, &format!("models?limit=1000&after_id={last}")),
                    None => crate::ai::anthropic::endpoint(base, "models?limit=1000"),
                };
                let body = get_ok(client, &url, &headers, key).await?;
                models.extend(parse(Service::Anthropic, &body).models);
                let more = body.get("has_more").and_then(Value::as_bool).unwrap_or(false);
                after = body.get("last_id").and_then(Value::as_str).map(str::to_string);
                if !more || after.is_none() {
                    break;
                }
            }
            Listing { models, ..Listing::default() }
        }
        Service::Xai => parse(service, &get_ok(client, &format!("{base}/language-models"), &bearer, key).await?),
        Service::OpenRouter => {
            let account = get_ok(client, &format!("{base}/key"), &bearer, key).await?;
            let (free_tier_account, free_per_day) = parse_openrouter_key(&account);
            let body = match get(client, &format!("{base}/models/user"), &bearer, key).await? {
                Ok(body) => body,
                Err(refusal) if refusal.status == 404 => get_ok(client, &format!("{base}/models"), &bearer, key).await?,
                Err(refusal) => return Err(FetchError::Refused(refusal)),
            };
            Listing { free_tier_account, free_per_day, ..parse(service, &body) }
        }
        Service::Google | Service::OpenAi | Service::Local | Service::Custom | Service::ClaudeCode => {
            parse(service, &get_ok(client, &format!("{base}/models"), &bearer, key).await?)
        }
    };

    listing.at = now;
    Ok(listing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> &'static str {
        match name {
            "google-openai-route" => include_str!("../../../tests/fixtures/catalog/google-openai-route.json"),
            "google-bad-key" => include_str!("../../../tests/fixtures/catalog/google-bad-key.json"),
            "google-openai-route-bad-key" => include_str!("../../../tests/fixtures/catalog/google-openai-route-bad-key.json"),
            "google-aq-invalid" => include_str!("../../../tests/fixtures/catalog/google-aq-invalid.json"),
            "google-429-free-tier-no-quota-value" => include_str!("../../../tests/fixtures/catalog/google-429-free-tier-no-quota-value.json"),
            "openai-bad-key" => include_str!("../../../tests/fixtures/catalog/openai-bad-key.json"),
            "anthropic-bad-key" => include_str!("../../../tests/fixtures/catalog/anthropic-bad-key.json"),
            "anthropic-spend-limit" => include_str!("../../../tests/fixtures/catalog/anthropic-spend-limit.json"),
            "xai-bad-key" => include_str!("../../../tests/fixtures/catalog/xai-bad-key.json"),
            "openrouter-no-auth" => include_str!("../../../tests/fixtures/catalog/openrouter-no-auth.json"),
            "openrouter-user-not-found" => include_str!("../../../tests/fixtures/catalog/openrouter-user-not-found.json"),
            "openrouter-no-credit" => include_str!("../../../tests/fixtures/catalog/openrouter-no-credit.json"),
            other => panic!("no fixture {other}"),
        }
    }

    fn classic() -> String {
        format!("AIza{}", "x".repeat(35))
    }

    fn verdict(service: Service, key: &str, status: u16, body: &str) -> Verdict {
        verdict_of(service, key, &refusal_of(status, body, key))
    }

    #[test]
    fn xai_invalid_argument_alone_is_unexpected() {
        let key = format!("xai-{}", "k".repeat(40));
        assert_eq!(verdict(Service::Xai, &key, 400, r#"{"code":"invalid-argument","error":"model name is not valid"}"#), Verdict::Unexpected);
        assert_eq!(verdict(Service::Xai, &key, 400, fixture("xai-bad-key")), Verdict::NotAccepted);
    }

    #[test]
    fn google_route_fixture_has_22_chat_models_and_no_prefix() {
        let body: Value = serde_json::from_str(fixture("google-openai-route")).expect("fixture");
        let listing = parse(Service::Google, &body);
        assert_eq!(listing.models.len(), 71);
        assert_eq!(listing.models.iter().filter(|model| model.chat).count(), 22);
        assert_eq!(listing.models.iter().filter(|model| !model.chat).count(), 49);
        assert!(listing.models.iter().all(|model| !model.id.starts_with("models/")));
        let flash = listing.models.iter().find(|model| model.id == "gemini-3.8-flash").expect("3.8 flash");
        assert_eq!(flash.name, "Gemini 3.8 Flash");
        assert!(flash.chat);
    }

    #[test]
    fn each_research_body_maps_to_its_verdict() {
        let google = classic();
        let aq = format!("AQ.{}", "A".repeat(40));
        let openai = format!("sk-proj-{}", "y".repeat(40));
        let anthropic = format!("sk-ant-api03-{}", "z".repeat(40));
        let xai = format!("xai-{}", "k".repeat(40));
        let openrouter = format!("sk-or-v1-{}", "0".repeat(40));

        let table: Vec<(Service, &str, u16, &str, Verdict)> = vec![
            (Service::Google, google.as_str(), 200, "{}", Verdict::Accepted),
            (Service::Google, google.as_str(), 401, r#"{"error":{"code":401,"status":"UNAUTHENTICATED","message":"wait"}}"#, Verdict::NotActiveYet),
            (Service::Google, google.as_str(), 400, fixture("google-bad-key"), Verdict::NotAccepted),
            (Service::Google, google.as_str(), 400, fixture("google-openai-route-bad-key"), Verdict::NotAccepted),
            (Service::Google, google.as_str(), 400, fixture("google-aq-invalid"), Verdict::NotAccepted),
            (Service::Google, aq.as_str(), 400, fixture("google-aq-invalid"), Verdict::NotActiveYet),
            (Service::Google, google.as_str(), 400, r#"{"error":{"code":400,"message":"expired","status":"INVALID_ARGUMENT","details":[{"reason":"API_KEY_EXPIRED"}]}}"#, Verdict::NotAccepted),
            (Service::Google, google.as_str(), 400, r#"{"error":{"code":400,"message":"User location is not supported for the API use without a billing account linked.","status":"FAILED_PRECONDITION"}}"#, Verdict::NotOffered),
            (Service::Google, google.as_str(), 402, r#"{"error":{"code":402,"message":"prepay credits used up","status":"RESOURCE_EXHAUSTED"}}"#, Verdict::NoCredit),
            (Service::Google, google.as_str(), 403, r#"{"error":{"code":403,"message":"Your project has been denied access.","status":"PERMISSION_DENIED"}}"#, Verdict::Blocked),
            (Service::Google, google.as_str(), 429, fixture("google-429-free-tier-no-quota-value"), Verdict::Unexpected),
            (Service::Xai, xai.as_str(), 400, fixture("xai-bad-key"), Verdict::NotAccepted),
            (Service::Xai, xai.as_str(), 403, r#"{"code":"permission-denied","error":"Your team has no credits left."}"#, Verdict::NoCredit),
            (Service::OpenAi, openai.as_str(), 401, fixture("openai-bad-key"), Verdict::NotAccepted),
            (Service::OpenAi, openai.as_str(), 403, r#"{"error":{"message":"Missing scopes: api.model.read","code":null}}"#, Verdict::AcceptedUnlisted),
            (Service::OpenAi, openai.as_str(), 429, r#"{"error":{"message":"no credit","type":"insufficient_quota","code":"credit_balance_exhausted"}}"#, Verdict::NoCredit),
            (Service::OpenAi, openai.as_str(), 429, r#"{"error":{"message":"quota","type":"insufficient_quota","code":"insufficient_quota"}}"#, Verdict::NoCredit),
            (Service::OpenAi, openai.as_str(), 429, r#"{"error":{"message":"limit","type":"insufficient_quota","code":"organization_spend_limit_exceeded"}}"#, Verdict::SpendLimit),
            (Service::OpenAi, openai.as_str(), 500, r#"{"error":{"message":"server"}}"#, Verdict::Unexpected),
            (Service::Anthropic, anthropic.as_str(), 401, fixture("anthropic-bad-key"), Verdict::NotAccepted),
            (Service::Anthropic, anthropic.as_str(), 429, fixture("anthropic-spend-limit"), Verdict::SpendLimit),
            (Service::Anthropic, anthropic.as_str(), 402, r#"{"type":"error","error":{"type":"billing_error","message":"billing"}}"#, Verdict::NoCredit),
            (Service::OpenRouter, openrouter.as_str(), 401, fixture("openrouter-no-auth"), Verdict::NotAccepted),
            (Service::OpenRouter, openrouter.as_str(), 401, fixture("openrouter-user-not-found"), Verdict::NotAccepted),
            (Service::OpenRouter, openrouter.as_str(), 402, fixture("openrouter-no-credit"), Verdict::NoCredit),
        ];

        for (service, key, status, body, expected) in table {
            assert_eq!(verdict(service, key, status, body), expected, "{service:?} {status} {body}");
        }

        let refusal = refusal_of(401, fixture("openai-bad-key"), &openai);
        assert_eq!(refusal.code.as_deref(), Some("invalid_api_key"));
        assert!(refusal.message.starts_with("Incorrect API key provided"));
        let refusal = refusal_of(400, fixture("google-bad-key"), &google);
        assert_eq!(refusal.reasons, vec!["API_KEY_INVALID".to_string()]);
        assert_eq!(refusal.status_word.as_deref(), Some("INVALID_ARGUMENT"));
        let refusal = refusal_of(429, fixture("anthropic-spend-limit"), &anthropic);
        assert_eq!(refusal.detail_code.as_deref(), Some("enforced_spend_limit_reached"));
        let refusal = refusal_of(400, &format!(r#"[{{"error":{{"code":400,"message":"API key not valid: {google}"}}}}]"#), &google);
        assert!(!refusal.message.contains(&google));
        assert!(refusal.message.ends_with(&format!("···{}", &google[google.len() - 4..])));
    }

    #[test]
    fn a_google_401_and_an_aq_invalid_auth_key_are_not_active_yet() {
        let aq = format!("AQ.{}", "B".repeat(40));
        let unauthenticated = r#"{"error":{"code":401,"message":"Request had invalid authentication credentials.","status":"UNAUTHENTICATED"}}"#;
        assert_eq!(verdict(Service::Google, &aq, 401, unauthenticated), Verdict::NotActiveYet);
        assert_eq!(verdict(Service::Google, &classic(), 401, unauthenticated), Verdict::NotActiveYet);
        assert_eq!(verdict(Service::Google, &aq, 400, fixture("google-aq-invalid")), Verdict::NotActiveYet);
        assert_eq!(verdict(Service::Google, &classic(), 400, fixture("google-aq-invalid")), Verdict::NotAccepted);
    }

    #[test]
    fn an_openai_key_without_list_scope_is_accepted_unlisted() {
        let key = format!("sk-proj-{}", "y".repeat(40));
        let body = r#"{"error":{"message":"You have insufficient permissions for this operation. Missing scopes: api.model.read. Check that you have the correct role in your organization.","type":"invalid_request_error","param":null,"code":null}}"#;
        assert_eq!(verdict(Service::OpenAi, &key, 403, body), Verdict::AcceptedUnlisted);
        assert_eq!(verdict(Service::OpenAi, &key, 401, body), Verdict::AcceptedUnlisted);
        assert_eq!(verdict(Service::Xai, &key, 403, body), Verdict::Blocked);
    }

    #[test]
    fn xai_prices_are_cents_per_hundred_million() {
        let body = serde_json::json!({"models": [
            {"id": "grok-4.3", "created": 1776556800, "prompt_text_token_price": 12500, "completion_text_token_price": 25000},
            {"id": "grok-4.7", "prompt_text_token_price": 20000, "completion_text_token_price": 60000}
        ]});
        let listing = parse(Service::Xai, &body);
        assert_eq!(listing.models.len(), 2);
        assert_eq!(listing.models[0].input, Some(1.25));
        assert_eq!(listing.models[0].output, Some(2.5));
        assert_eq!(listing.models[0].created, Some(1776556800));
        assert_eq!(listing.models[1].input, Some(2.0));
        assert_eq!(listing.models[1].output, Some(6.0));
    }

    #[test]
    fn openrouter_zero_price_is_free_and_a_request_fee_is_not() {
        let body = serde_json::json!({"data": [
            {"id": "google/gemma-4-31b-it:free", "name": "Gemma 4 31B (free)", "created": 2,
             "architecture": {"output_modalities": ["text"]}, "pricing": {"prompt": "0", "completion": "0"}},
            {"id": "google/lyria-3", "name": "Lyria 3", "created": 1,
             "architecture": {"output_modalities": ["audio"]}, "pricing": {"prompt": "0", "completion": "0", "request": "0.1"}},
            {"id": "google/gemini-4-neon", "name": "Gemini 4 Neon", "created": 3,
             "architecture": {"output_modalities": ["text"]}, "pricing": {"prompt": "0.000003", "completion": "0.000015", "request": "0"}}
        ]});
        let listing = parse(Service::OpenRouter, &body);
        let free = &listing.models[0];
        assert_eq!((free.input, free.output), (Some(0.0), Some(0.0)));
        assert!(free.chat);
        let fee = &listing.models[1];
        assert_eq!((fee.input, fee.output), (None, None));
        assert!(!fee.chat);
        let neon = &listing.models[2];
        assert!((neon.input.expect("input") - 3.0).abs() < 1e-9);
        assert!((neon.output.expect("output") - 15.0).abs() < 1e-9);

        let bare = parse(Service::OpenRouter, &serde_json::json!([{"id": "a/b", "pricing": {"prompt": "0", "completion": "0"}}]));
        assert_eq!(bare.models.len(), 1);

        let key = serde_json::json!({"data": {"is_free_tier": true, "free_model_daily_requests": {"limit": 50, "used": 3, "remaining": 47}}});
        assert_eq!(parse_openrouter_key(&key), (Some(true), Some(50)));
    }

    #[test]
    fn openrouter_reasoning_levels_come_from_its_listing() {
        use Effort::{ExtraHigh, High, Low, Max, Medium, Off};

        let body: Value =
            serde_json::from_str(include_str!("../../../tests/core/fixtures/catalog/openrouter-reasoning.json")).expect("fixture");
        let listing = parse(Service::OpenRouter, &body);
        let model = |id: &str| listing.models.iter().find(|model| model.id == id).expect(id).clone();

        let deepseek = model("deepseek/deepseek-v4.1-flash-1214").reasoning.expect("deepseek reasons");
        assert_eq!(deepseek.efforts, vec![Off, Low, High, Max]);
        assert_eq!(deepseek.default, Some(High));
        assert!(!deepseek.mandatory);

        assert_eq!(model("qwen/qwen3.8-flash-next").reasoning, None);

        let astra = model("openai/gpt-6.3-astra").reasoning.expect("astra reasons");
        assert_eq!(astra.efforts, vec![Low, Medium, High, ExtraHigh, Max]);
        assert!(astra.mandatory);

        assert_eq!(model("google/lyria-4").reasoning, None);

        let mandatory = parse(
            Service::OpenRouter,
            &serde_json::json!({"data": [{"id": "a/b", "reasoning": {"mandatory": true, "supported_efforts": ["high", "none", "ultra"]}}]}),
        );
        assert_eq!(mandatory.models[0].reasoning.as_ref().expect("levels").efforts, vec![High]);
    }

    #[test]
    fn quotas_are_read_from_details_with_absent_values() {
        let refusal = refusal_of(429, fixture("google-429-free-tier-no-quota-value"), &classic());
        assert_eq!(refusal.status_word.as_deref(), Some("RESOURCE_EXHAUSTED"));
        assert_eq!(refusal.quotas.len(), 3);
        assert!(refusal.quotas.iter().all(|quota| quota.value.is_none()));
        assert!(refusal.quotas.iter().all(|quota| quota.model.as_deref() == Some("gemini-2.5-flash-preview-image")));
        assert_eq!(refusal.quotas[2].id, "GenerateRequestsPerDayPerProjectPerModel-FreeTier");

        let body = r#"{"error":{"code":429,"details":[{"violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier","quotaValue":"250"},{"quotaId":"X","quotaValue":0}]}]}}"#;
        let refusal = refusal_of(429, body, "");
        assert_eq!(refusal.quotas[0].value, Some(250));
        assert_eq!(refusal.quotas[1].value, Some(0));
        assert_eq!(refusal.quotas[0].model, None);
    }
}
