//! Searching the web and reading public web pages.
//!
//! Flashrail has no search account and requires no API key. When the address of
//! a [SearXNG](https://docs.searxng.org) instance is configured in settings,
//! queries go there first as JSON; otherwise `search_web` falls back to
//! DuckDuckGo Lite so web search works out of the box. `read_webpage` fetches a
//! single public `http://` or `https://` page after refusing private, loopback,
//! and link-local hosts and DNS answers.
//!
//! ## What comes back is not trustworthy
//!
//! Every other tool in this module reads something the person already has.
//! This one reads text written by strangers and hands it to a model that can
//! reach for `run_action`. Nothing here can make that text safe, and nothing
//! here tries to: what stands between a web page and this machine is the
//! approval card, and Windows Hello in front of running a command or writing a
//! file. Both are on the far side of the model and neither is weakened by
//! this. It is worth knowing the surface got wider.
//!
//! ## What it costs at rest: nothing
//!
//! One request per call, and calls only happen inside a turn.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use url::{Host, Url};

use crate::core::Core;

/// Long enough for several engines to answer, short enough that a box that is
/// off does not hold a turn open. SearXNG queries engines in parallel and
/// gives up on the slow ones itself.
const PATIENCE: Duration = Duration::from_secs(12);

/// How much of the answer is worth paying for on every later request.
///
/// A search is thirty results of a hundred words each, and all of it lands in
/// the conversation and is billed again on every step after it. Eight results
/// is what a question actually needs, and the summary is cut to a sentence or
/// two rather than the page's whole preview.
const MOST_RESULTS: usize = 8;
const MOST_SUMMARY: usize = 400;

/// What says a summary was cut, rather than being this short.
const ELLIPSIS: char = '\u{2026}';

/// Maximum raw HTML downloaded for a public search page or `read_webpage`.
const MAX_HTML_BYTES: usize = 512 * 1024;

/// Maximum extracted plain-text characters returned by `read_webpage`.
const MOST_PAGE_BYTES: usize = 12_000;

/// Maximum HTTP redirect hops followed by `read_webpage`.
const MAX_REDIRECTS: usize = 5;

/// Standard browser-like User-Agent for DuckDuckGo Lite and public page fetches.
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// One result, as SearXNG hands it over.
#[derive(Deserialize)]
struct Found {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    content: String,
    #[serde(default, rename = "publishedDate")]
    published: Option<String>,
}

/// The envelope. Every field is optional because the shape has moved between
/// releases and an instance somebody upgraded should not stop working.
#[derive(Deserialize)]
struct Answered {
    #[serde(default)]
    results: Vec<Found>,
    #[serde(default)]
    answers: Vec<Value>,
    #[serde(default)]
    unresponsive_engines: Vec<Value>,
}

/// The address to ask, with its trailing slash sorted out.
///
/// Held for one field read and let go, the same as the Hello gate: settings
/// are behind an async lock and the request below waits seconds.
pub async fn instance(core: &Core) -> Option<String> {
    let typed = core.prefs.inner.lock().await.ai.search.clone();

    addressed(&typed)
}

/// What somebody typed, turned into something reqwest can use.
///
/// A bare host is what people type, and without a scheme the request
/// reaches nothing and the error blames the network. A trailing slash is
/// the other half: pasted from a browser it arrives with one, and
/// `{address}/search` would then ask for `//search`.
fn addressed(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }

    let with_scheme = if typed.contains("://") {
        typed.to_string()
    } else {
        format!("http://{typed}")
    };

    // A scheme and nothing else is somebody halfway through typing. Asked
    // before the slashes are trimmed, because trimming them turns
    // `http://` into `http:`, which no longer looks like a bare scheme and
    // sails past a check made afterwards.
    let host = with_scheme.split_once("://").map_or("", |(_, rest)| rest);
    if host.trim_matches('/').is_empty() {
        return None;
    }

    Some(with_scheme.trim_end_matches('/').to_string())
}

/// An answer SearXNG worked out itself, which is worth more than ten links.
///
/// The shape changed: it used to be a list of strings and is now a list of
/// objects with the sentence under `answer`. Both are read, because an
/// instance is somebody else's to upgrade.
fn plainly(answer: &Value) -> Option<String> {
    let text = match answer {
        Value::String(said) => said.clone(),
        Value::Object(_) => answer.get("answer")?.as_str()?.to_string(),
        _ => return None,
    };

    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Cuts a summary to length on a word, so it does not end mid-word.
fn shortened(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= MOST_SUMMARY {
        return text;
    }

    let mut kept = String::new();
    for word in text.split(' ') {
        if kept.chars().count() + word.chars().count() + 1 > MOST_SUMMARY {
            break;
        }
        if !kept.is_empty() {
            kept.push(' ');
        }
        kept.push_str(word);
    }

    kept.push(ELLIPSIS);
    kept
}

/// Searches, and answers with what came back.
///
/// Never `Err`, like every tool in this module. A box that is off, an address
/// that is wrong and a query with nothing in it are all facts the turn should
/// continue with.
pub async fn run(core: &'static Core, query: &str) -> Value {
    if query.is_empty() {
        return json!({ "error": "Give it something to search for." });
    }

    if let Some(address) = instance(core).await {
        return ask(&address, query).await;
    }

    ask_public(query).await
}

/// The search itself, with the address already worked out.
///
/// Split from `run` because everything here is reachable without Tauri, and
/// a request, a status code and somebody else's JSON are exactly the parts
/// worth pointing at a real instance. See the ignored test at the bottom of
/// this file for how.
pub async fn ask(address: &str, query: &str) -> Value {
    let client = match reqwest::Client::builder().timeout(PATIENCE).build() {
        Ok(client) => client,
        Err(err) => return json!({ "error": format!("Could not prepare the request: {err}") }),
    };

    // The query string is built rather than handed to reqwest's `query`,
    // which 0.13 puts behind a feature this build does not carry. The encoder
    // is the one the launcher's own web search uses, so a query with a space
    // or an ampersand in it travels the same way from both.
    let asked = client
        .get(format!(
            "{address}/search?q={}&format=json",
            crate::quicklinks::resolve::percent_encode(query)
        ))
        .send()
        .await;

    let answered = match asked {
        Ok(answered) => answered,
        Err(err) => {
            return json!({
                "error": format!(
                    "Could not reach the search instance at {address}: {err}. It may be off."
                )
            })
        }
    };

    let status = answered.status();
    if !status.is_success() {
        // 403 is the one worth naming. SearXNG ships without `json` in its
        // `search.formats`, and asking for it then answers 403 with no body
        // and no log line, which reads exactly like a firewall.
        let why = if status == reqwest::StatusCode::FORBIDDEN {
            " That is what it answers when json is missing from search.formats \
              in its settings.yml, or when its limiter is on."
        } else {
            ""
        };

        return json!({ "error": format!("The search instance answered {status}.{why}") });
    }

    let body = match answered.json::<Answered>().await {
        Ok(body) => body,
        Err(err) => {
            return json!({
                "error": format!("The search instance did not answer with JSON: {err}")
            })
        }
    };

    let results: Vec<Value> = body
        .results
        .iter()
        .filter(|found| !found.url.is_empty())
        .take(MOST_RESULTS)
        .map(|found| {
            let mut one = json!({
                "title": found.title,
                "url": found.url,
                "summary": shortened(&found.content),
            });

            if let Some(published) = found.published.as_deref().filter(|at| !at.is_empty()) {
                one["published"] = json!(published);
            }

            one
        })
        .collect();

    let answers: Vec<String> = body.answers.iter().filter_map(plainly).collect();

    if results.is_empty() && answers.is_empty() {
        return json!({
            "query": query,
            "results": [],
            "note": "Nothing came back for that. A different wording may find it."
        });
    }

    let mut answer = json!({ "query": query, "results": results });

    if !answers.is_empty() {
        answer["answers"] = json!(answers);
    }

    // Said out loud, because a thin answer with half the engines down is a
    // different thing from a thin answer, and only one of them is worth
    // rewording the query over.
    if !body.unresponsive_engines.is_empty() {
        answer["note"] = json!(format!(
            "{} of the search engines did not answer, so this may be less than the whole picture.",
            body.unresponsive_engines.len()
        ));
    }

    answer
}

/// One result parsed out of DuckDuckGo Lite HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PublicResult {
    title: String,
    url: String,
    summary: String,
}

/// Zero-key public web search via DuckDuckGo Lite when no SearXNG instance is configured.
pub async fn ask_public(query: &str) -> Value {
    let client = match reqwest::Client::builder()
        .timeout(PATIENCE)
        .user_agent(USER_AGENT)
        .build()
    {
        Ok(client) => client,
        Err(err) => return json!({ "error": format!("Could not prepare the search request: {err}") }),
    };

    let endpoint = format!(
        "https://lite.duckduckgo.com/lite/?q={}",
        crate::quicklinks::resolve::percent_encode(query)
    );

    let answered = match client
        .get(endpoint)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Accept-Language", "en-US,en;q=0.9")
        .send()
        .await
    {
        Ok(answered) => answered,
        Err(err) => {
            return json!({
                "error": format!("Could not reach public web search: {err}")
            })
        }
    };

    let status = answered.status();
    if !status.is_success() {
        return json!({
            "error": format!("Public web search answered {status}.")
        });
    }

    let (raw, _) = match read_body_capped(answered, MAX_HTML_BYTES).await {
        Ok(body) => body,
        Err(why) => return json!({ "error": format!("Could not read search results: {why}") }),
    };
    let html = String::from_utf8_lossy(&raw);
    let results: Vec<Value> = parse_ddg_lite(&html)
        .into_iter()
        .take(MOST_RESULTS)
        .map(|found| {
            json!({
                "title": found.title,
                "url": found.url,
                "summary": shortened(&found.summary),
            })
        })
        .collect();

    if results.is_empty() {
        return json!({
            "query": query,
            "results": [],
            "note": "Nothing came back for that. A different wording may find it."
        });
    }

    json!({ "query": query, "results": results })
}

/// Whether `ip` is globally routable on the public internet (never loopback, private or link-local).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            if v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
            {
                return false;
            }
            // 0.0.0.0/8 ("this network"), 100.64.0.0/10 (CGNAT), 192.0.0.0/24 (IETF),
            // 198.18.0.0/15 (benchmarking), and 240.0.0.0/4 (reserved).
            if a == 0
                || (a == 100 && (b & 0b1100_0000) == 64)
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 240
            {
                return false;
            }
            true
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(mapped));
            }
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            let seg = v6.segments();
            // Deprecated IPv4-compatible (::a.b.c.d)
            if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
                let v4 = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    seg[6] as u8,
                    (seg[7] >> 8) as u8,
                    seg[7] as u8,
                );
                return is_public_ip(IpAddr::V4(v4));
            }
            // Unique local fc00::/7, link-local fe80::/10, deprecated site-local fec0::/10,
            // documentation 2001:db8::/32, discard-only 100::/64.
            let ula = (seg[0] & 0xfe00) == 0xfc00;
            let link_local = (seg[0] & 0xffc0) == 0xfe80;
            let site_local = (seg[0] & 0xffc0) == 0xfec0;
            let doc = seg[0] == 0x2001 && seg[1] == 0x0db8;
            let discard = seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0;
            !(ula || link_local || site_local || doc || discard)
        }
    }
}

/// Checks that a hostname is not a local or private name before any DNS lookup.
fn validate_public_domain(domain: &str) -> Result<(), String> {
    let clean = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        return Err("That URL has no host.".to_string());
    }
    if clean == "localhost"
        || clean.ends_with(".localhost")
        || clean.ends_with(".local")
        || clean.ends_with(".internal")
        || clean.ends_with(".home.arpa")
    {
        return Err(format!("Refused to read local or private host '{clean}'."));
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(format!("Refused to read private or local address '{clean}'."));
        }
    }
    Ok(())
}

/// Validates that `raw` is a public `http://` or `https://` URL before fetching.
pub fn validate_public_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Give it an http:// or https:// URL to read.".to_string());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("That URL contains a control character.".to_string());
    }

    let parsed = Url::parse(trimmed).map_err(|_| format!("'{trimmed}' is not a valid URL."))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "Only http:// and https:// web pages can be read, not '{other}:'."
            ));
        }
    }

    match parsed.host() {
        Some(Host::Ipv4(v4)) => {
            if !is_public_ip(IpAddr::V4(v4)) {
                return Err(format!("Refused to read private or local address '{v4}'."));
            }
        }
        Some(Host::Ipv6(v6)) => {
            if !is_public_ip(IpAddr::V6(v6)) {
                return Err(format!("Refused to read private or local address '{v6}'."));
            }
        }
        Some(Host::Domain(domain)) => validate_public_domain(domain)?,
        None => return Err("That URL has no host.".to_string()),
    }

    Ok(parsed)
}

/// Validates each redirect hop: at most `MAX_REDIRECTS` hops and every target must stay public.
fn check_redirect(next: &Url, hops: usize) -> Result<(), String> {
    if hops > MAX_REDIRECTS {
        return Err(format!("Stopped after more than {MAX_REDIRECTS} redirects."));
    }
    validate_public_url(next.as_str()).map(|_| ())
}

/// DNS resolver that refuses any hostname resolving to a private, loopback or link-local IP.
struct PublicOnlyDns;

impl reqwest::dns::Resolve for PublicOnlyDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            if let Err(why) = validate_public_domain(&host) {
                return Err(Box::<dyn std::error::Error + Send + Sync>::from(why));
            }
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { Box::new(err) })?
                .collect();
            if addrs.is_empty() {
                return Err(Box::<dyn std::error::Error + Send + Sync>::from(format!(
                    "Could not resolve '{host}'."
                )));
            }
            for addr in &addrs {
                if !is_public_ip(addr.ip()) {
                    return Err(Box::<dyn std::error::Error + Send + Sync>::from(format!(
                        "Refused to connect to '{host}': resolved to private or local address {}.",
                        addr.ip()
                    )));
                }
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Fetches a public `http://` or `https://` page and returns its readable plain text.
pub async fn read_webpage(raw_url: &str) -> Value {
    let parsed = match validate_public_url(raw_url) {
        Ok(parsed) => parsed,
        Err(why) => return json!({ "error": why }),
    };

    // Pre-flight DNS verification so private-network hostnames fail immediately with a clear note;
    // `PublicOnlyDns` enforces the same rule at connect time and across every redirect hop.
    if let Some(Host::Domain(domain)) = parsed.host() {
        let port = parsed.port_or_known_default().unwrap_or(80);
        match tokio::net::lookup_host((domain, port)).await {
            Ok(addrs) => {
                let resolved: Vec<std::net::SocketAddr> = addrs.collect();
                if resolved.is_empty() {
                    return json!({ "error": format!("Could not resolve '{domain}'.") });
                }
                for addr in resolved {
                    if !is_public_ip(addr.ip()) {
                        return json!({
                            "error": format!(
                                "Refused to read '{domain}': it resolves to private or local address {}.",
                                addr.ip()
                            )
                        });
                    }
                }
            }
            Err(err) => {
                return json!({
                    "error": format!("Could not resolve '{domain}': {err}")
                });
            }
        }
    }

    let policy = reqwest::redirect::Policy::custom(|attempt| {
        match check_redirect(attempt.url(), attempt.previous().len()) {
            Ok(()) => attempt.follow(),
            Err(why) => attempt.error(why),
        }
    });

    let client = match reqwest::Client::builder()
        .timeout(PATIENCE)
        .user_agent(USER_AGENT)
        .dns_resolver(Arc::new(PublicOnlyDns))
        .redirect(policy)
        .build()
    {
        Ok(client) => client,
        Err(err) => return json!({ "error": format!("Could not prepare the request: {err}") }),
    };

    let response = match client
        .get(parsed.clone())
        .header("Accept", "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.1")
        .header("Accept-Language", "en-US,en;q=0.9")
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => return json!({ "error": format!("Could not fetch that page: {err}") }),
    };

    let final_url = response.url().to_string();
    let status = response.status();
    if !status.is_success() {
        return json!({
            "error": format!("The page at {final_url} answered {status}.")
        });
    }

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if content_type.starts_with("image/")
        || content_type.starts_with("audio/")
        || content_type.starts_with("video/")
        || content_type.starts_with("application/pdf")
        || content_type.starts_with("application/octet-stream")
        || content_type.starts_with("application/zip")
    {
        return json!({
            "error": format!("That URL returned binary content ({content_type}), not a readable web page.")
        });
    }

    let (raw, raw_truncated) = match read_body_capped(response, MAX_HTML_BYTES).await {
        Ok(body) => body,
        Err(why) => return json!({ "error": format!("Could not read that page: {why}") }),
    };

    let body = String::from_utf8_lossy(&raw);
    let (title, extracted) = if content_type.starts_with("text/plain")
        || content_type.starts_with("application/json")
    {
        (None, normalize_readable_text(&body))
    } else {
        extract_readable_html(&body)
    };

    let (text, text_truncated) = truncate_chars(&extracted, MOST_PAGE_BYTES);
    let mut answer = json!({
        "url": final_url,
        "truncated": raw_truncated || text_truncated,
        "text": text,
    });
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        answer["title"] = json!(title);
    }
    answer
}

async fn read_body_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), String> {
    let mut out = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = response.chunk().await.map_err(|err| err.to_string())? {
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        if chunk.len() > remaining {
            out.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        out.extend_from_slice(&chunk);
    }
    Ok((out, truncated))
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(max_chars).collect();
    let truncated = chars.next().is_some();
    (kept, truncated)
}

/// Parses DuckDuckGo Lite HTML into `(title, url, summary)` results.
fn parse_ddg_lite(html: &str) -> Vec<PublicResult> {
    let bytes = html.as_bytes();
    let mut results: Vec<PublicResult> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut pos = 0usize;

    while let Some(rel_lt) = html[pos..].find('<') {
        let tag_start = pos + rel_lt;
        let Some(rel_gt) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt + 1;
        let tag = &html[tag_start..tag_end];

        if starts_with_tag_name(tag, "a") {
            let class = extract_attr(tag, "class").unwrap_or_default();
            if has_css_class(&class, "result-link") {
                if let Some(close_rel) = find_closing_tag(&html[tag_end..], "a") {
                    let inner = &html[tag_end..tag_end + close_rel];
                    let title = collapse_inline_whitespace(&decode_html_entities(&strip_tags(inner)));
                    if let Some(href) = extract_attr(tag, "href") {
                        if let Some(url) = unwrap_ddg_url(&href) {
                            if !title.is_empty() && seen_urls.insert(url.clone()) {
                                results.push(PublicResult {
                                    title,
                                    url,
                                    summary: String::new(),
                                });
                            }
                        }
                    }
                    pos = tag_end + close_rel;
                    continue;
                }
            }
        } else if starts_with_tag_name(tag, "td") {
            let class = extract_attr(tag, "class").unwrap_or_default();
            if has_css_class(&class, "result-snippet") {
                if let Some(close_rel) = find_closing_tag(&html[tag_end..], "td") {
                    let inner = &html[tag_end..tag_end + close_rel];
                    let snippet =
                        collapse_inline_whitespace(&decode_html_entities(&strip_tags(inner)));
                    if let Some(last) = results.last_mut() {
                        if last.summary.is_empty() && !snippet.is_empty() {
                            last.summary = snippet;
                        }
                    }
                    pos = tag_end + close_rel;
                    continue;
                }
            }
        }

        if tag_end <= pos || tag_end > bytes.len() {
            break;
        }
        pos = tag_end;
    }

    results
}

fn unwrap_ddg_url(raw_href: &str) -> Option<String> {
    let decoded = decode_html_entities(raw_href.trim());
    let candidate = if decoded.starts_with("//") {
        format!("https:{decoded}")
    } else if decoded.starts_with('/') {
        format!("https://duckduckgo.com{decoded}")
    } else {
        decoded
    };

    let parsed = Url::parse(&candidate).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "duckduckgo.com" || host.ends_with(".duckduckgo.com") {
        if parsed.path() == "/l/" || parsed.path() == "/l" {
            let target = parsed
                .query_pairs()
                .find(|(k, _)| k == "uddg")
                .map(|(_, v)| v.into_owned())?;
            let real = Url::parse(&target).ok()?;
            return matches!(real.scheme(), "http" | "https").then(|| real.to_string());
        }
        return None;
    }

    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

/// Extracts `<title>` and clean readable text from HTML, stripping scripts, styles, SVGs and comments.
pub fn extract_readable_html(html: &str) -> (Option<String>, String) {
    let title = extract_tag_inner(html, "title")
        .map(|raw| collapse_inline_whitespace(&decode_html_entities(&strip_tags(raw))))
        .filter(|t| !t.is_empty());

    let mut out = String::with_capacity(html.len().min(MOST_PAGE_BYTES * 2));
    let mut pos = 0usize;

    while pos < html.len() {
        let rest = &html[pos..];
        let Some(rel_lt) = rest.find('<') else {
            out.push_str(rest);
            break;
        };

        out.push_str(&rest[..rel_lt]);
        let tag_start = pos + rel_lt;
        let from_tag = &html[tag_start..];

        if from_tag.starts_with("<!--") {
            if let Some(end_comment) = from_tag.find("-->") {
                pos = tag_start + end_comment + 3;
                continue;
            }
            break;
        }

        let Some(rel_gt) = from_tag.find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt + 1;
        let tag = &html[tag_start..tag_end];

        if let Some(ignored) = ignored_block_tag(tag) {
            if !tag.trim_end().ends_with("/>") {
                if let Some(close_rel) = find_closing_tag(&html[tag_end..], ignored) {
                    let after_close = tag_end + close_rel;
                    if let Some(close_gt) = html[after_close..].find('>') {
                        pos = after_close + close_gt + 1;
                        continue;
                    }
                }
                break;
            }
            pos = tag_end;
            continue;
        }

        let tag_name = raw_tag_name(tag);
        if is_block_tag(&tag_name) {
            out.push('\n');
        } else if matches!(tag_name.as_str(), "td" | "th") {
            out.push(' ');
        }

        pos = tag_end;
    }

    let decoded = decode_html_entities(&out);
    (title, normalize_readable_text(&decoded))
}

fn ignored_block_tag(tag: &str) -> Option<&'static str> {
    for name in ["script", "style", "noscript", "svg", "template"] {
        if starts_with_tag_name(tag, name) {
            return Some(name);
        }
    }
    None
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "br"
            | "hr"
            | "li"
            | "tr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "dt"
            | "dd"
            | "table"
            | "ul"
            | "ol"
            | "figure"
            | "figcaption"
            | "title"
    )
}

fn raw_tag_name(tag: &str) -> String {
    let inner = tag
        .trim_start_matches('<')
        .trim_start()
        .trim_start_matches('/')
        .trim_start();
    inner
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn starts_with_tag_name(tag: &str, wanted: &str) -> bool {
    let Some(rest) = tag.strip_prefix('<') else {
        return false;
    };
    if rest.starts_with('/') || rest.starts_with('!') {
        return false;
    }
    if rest.len() < wanted.len() || !rest.is_char_boundary(wanted.len()) {
        return false;
    }
    if !rest[..wanted.len()].eq_ignore_ascii_case(wanted) {
        return false;
    }
    matches!(
        rest.as_bytes().get(wanted.len()),
        Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
    )
}

fn find_closing_tag(haystack: &str, name: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(rel) = haystack[offset..].find("</") {
        let start = offset + rel;
        let after = &haystack[start + 2..];
        if after.len() >= name.len()
            && after.is_char_boundary(name.len())
            && after[..name.len()].eq_ignore_ascii_case(name)
            && matches!(
                after.as_bytes().get(name.len()),
                Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')
            )
        {
            return Some(start);
        }
        offset = start + 2;
    }
    None
}

fn extract_tag_inner<'a>(html: &'a str, name: &str) -> Option<&'a str> {
    let mut pos = 0usize;
    while let Some(rel_lt) = html[pos..].find('<') {
        let tag_start = pos + rel_lt;
        let rel_gt = html[tag_start..].find('>')?;
        let tag_end = tag_start + rel_gt + 1;
        let tag = &html[tag_start..tag_end];
        if starts_with_tag_name(tag, name) {
            let close_rel = find_closing_tag(&html[tag_end..], name)?;
            return Some(&html[tag_end..tag_end + close_rel]);
        }
        pos = tag_end;
    }
    None
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let inner = tag
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim_end_matches('/');
    let mut rest = inner
        .trim_start_matches(|c: char| c.is_ascii_alphanumeric())
        .trim_start();

    while !rest.is_empty() {
        let name_len = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let name = &rest[..name_len];
        rest = rest[name_len..].trim_start();

        let value = if let Some(after_eq) = rest.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            if let Some(after_q) = after_eq.strip_prefix('"') {
                let end = after_q.find('"').unwrap_or(after_q.len());
                let val = &after_q[..end];
                rest = after_q.get(end + 1..).unwrap_or("").trim_start();
                val
            } else if let Some(after_q) = after_eq.strip_prefix('\'') {
                let end = after_q.find('\'').unwrap_or(after_q.len());
                let val = &after_q[..end];
                rest = after_q.get(end + 1..).unwrap_or("").trim_start();
                val
            } else {
                let end = after_eq
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(after_eq.len());
                let val = &after_eq[..end];
                rest = after_eq[end..].trim_start();
                val
            }
        } else {
            ""
        };

        if name.eq_ignore_ascii_case(attr) {
            return Some(value.to_string());
        }
    }
    None
}

fn has_css_class(class_attr: &str, wanted: &str) -> bool {
    class_attr
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case(wanted))
}

fn strip_tags(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut inside = false;
    for ch in fragment.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    out
}

fn collapse_inline_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_readable_text(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;

    for raw_line in text.lines() {
        let clean = collapse_inline_whitespace(raw_line);
        if clean.is_empty() {
            if !lines.is_empty() && blank_run == 0 {
                lines.push(String::new());
            }
            blank_run += 1;
        } else {
            blank_run = 0;
            lines.push(clean);
        }
    }

    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    lines.join("\n")
}

fn decode_html_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }

    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while let Some(rel_amp) = text[pos..].find('&') {
        let amp = pos + rel_amp;
        out.push_str(&text[pos..amp]);
        let rest = &text[amp + 1..];
        if let Some(semi) = rest.find(';').filter(|&i| i > 0 && i <= 12) {
            let entity = &rest[..semi];
            if let Some(decoded) = decode_one_entity(entity) {
                out.push_str(&decoded);
                pos = amp + 1 + semi + 1;
                continue;
            }
        }
        out.push('&');
        pos = amp + 1;
    }
    out.push_str(&text[pos..]);
    out
}

fn decode_one_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    let mapped = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "mdash" => "\u{2014}",
        "ndash" => "\u{2013}",
        "hellip" => "\u{2026}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201c}",
        "rdquo" => "\u{201d}",
        "copy" => "\u{00a9}",
        "reg" => "\u{00ae}",
        "trade" => "\u{2122}",
        _ => return None,
    };
    Some(mapped.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

/// Two results, copied out of what a real instance actually sent.
    ///
    /// Hand-written fixtures agree with whatever the struct says, which is
    /// the one thing that cannot go wrong here. What can is a field spelt
    /// the way the docs spell it and not the way the server does, and only
    /// a real answer catches that. Captured 2026-09-12 from SearXNG
    /// answering /search?q=rust+tauri+2&format=json.
    ///
    /// Everything the struct does not name is left in on purpose: an
    /// instance adding a field must not stop the tool working.
    const REAL_ANSWER: &str = r#"{
      "query": "rust tauri 2",
      "results": [
        {
          "template": "default.html",
          "title": "Tauri 2.0 | Tauri",
          "content": "Tauri supports any frontend framework so you do not need to change your stack.",
          "img_src": "",
          "thumbnail": "https://encrypted-tbn0.gstatic.com/images?q=tbn",
          "publishedDate": null,
          "pubdate": "",
          "length": null,
          "engines": ["google cse", "duckduckgo", "brave"],
          "positions": [1, 2, 1],
          "score": 6.0,
          "category": "general",
          "url": "https://v2.tauri.app/",
          "parsed_url": ["https", "v2.tauri.app", "/", "", "", ""]
        },
        {
          "title": "Tauri 2.0 Stable Release",
          "content": "Tauri 2.0 is now stable.",
          "publishedDate": "2024-10-02T00:00:00",
          "engines": ["brave"],
          "url": "https://v2.tauri.app/blog/tauri-20/"
        }
      ],
      "answers": [],
      "corrections": [],
      "infoboxes": [],
      "suggestions": [],
      "unresponsive_engines": []
    }"#;

    #[test]
    fn a_real_answer_parses_into_the_fields_this_reads() {
        let body: Answered = serde_json::from_str(REAL_ANSWER).expect("a real answer parses");

        assert_eq!(body.results.len(), 2);
        assert_eq!(body.results[0].title, "Tauri 2.0 | Tauri");
        assert_eq!(body.results[0].url, "https://v2.tauri.app/");
        assert!(body.results[0].content.starts_with("Tauri supports"));

        // publishedDate is null on most results and a date on some. Both
        // arrive, and neither is an error.
        assert_eq!(body.results[0].published, None);
        assert_eq!(body.results[1].published.as_deref(), Some("2024-10-02T00:00:00"));

        assert!(body.answers.is_empty());
        assert!(body.unresponsive_engines.is_empty());
    }

    /// The whole request path, against a real instance.
    ///
    /// Ignored, because the suite has to pass on a machine with no SearXNG
    /// on the network, and a test that needs one cannot be part of it. It is
    /// here rather than nowhere because the fixture above can only prove the
    /// struct agrees with a string committed beside it: whether a live
    /// instance is reachable, answers 200 to `format=json`, and hands back
    /// the fields this reads, is a different question and this is the only
    /// thing that asks it.
    ///
    /// ```text
    /// FLASHRAIL_SEARXNG=http://searxng.lan:8888 \
    ///   cargo test --lib a_live_instance -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "needs a SearXNG on the network; set FLASHRAIL_SEARXNG to its address"]
    async fn a_live_instance_answers_with_results_this_can_read() {
        let address = std::env::var("FLASHRAIL_SEARXNG")
            .expect("set FLASHRAIL_SEARXNG to the address of an instance");

        let answer = ask(&address, "tauri rust").await;

        assert!(answer.get("error").is_none(), "{answer}");

        let results = answer["results"].as_array().expect("results is a list");
        assert!(!results.is_empty(), "nothing came back: {answer}");

        for one in results {
            assert!(
                one["url"].as_str().is_some_and(|url| url.starts_with("http")),
                "no usable url: {one}"
            );
            assert!(one["title"].as_str().is_some(), "no title: {one}");
            assert!(
                one["summary"]
                    .as_str()
                    .is_some_and(|summary| summary.chars().count() <= MOST_SUMMARY + 1),
                "summary missing or over the cap: {one}"
            );
        }

        println!("{} results from {address}", results.len());
    }

    #[test]
    fn a_bare_host_is_given_a_scheme() {
        assert_eq!(addressed("searxng.lan:8888").as_deref(), Some("http://searxng.lan:8888"));
        assert_eq!(addressed("192.0.2.10:8888").as_deref(), Some("http://192.0.2.10:8888"));
    }

    #[test]
    fn a_scheme_somebody_typed_is_kept() {
        assert_eq!(addressed("https://searx.example").as_deref(), Some("https://searx.example"));
    }

    #[test]
    fn a_trailing_slash_does_not_become_a_double_one() {
        assert_eq!(addressed("http://searxng.lan:8888/").as_deref(), Some("http://searxng.lan:8888"));
        assert_eq!(addressed("searxng.lan:8888///").as_deref(), Some("http://searxng.lan:8888"));
    }

    #[test]
    fn nothing_useful_is_none_rather_than_a_request_to_nowhere() {
        assert_eq!(addressed(""), None);
        assert_eq!(addressed("   "), None);
        assert_eq!(addressed("http://"), None);
    }

    #[test]
    fn a_short_summary_is_left_alone() {
        assert_eq!(shortened("two words"), "two words");
    }

    /// Short words up to the limit, then one word far too long to fit.
    ///
    /// The input is the whole test. An earlier version repeated one
    /// five-character word, and the limit is a multiple of five, so a cut
    /// that ignored words entirely still landed on a space: the test passed
    /// through the sabotage it exists for. Here the long word cannot fit
    /// whole, so keeping any part of it is proof the cut was blind.
    #[test]
    fn a_long_summary_is_cut_on_a_word_and_marked() {
        let long = format!("{}{}", "x ".repeat(MOST_SUMMARY / 2 - 3), "y".repeat(50));
        let cut = shortened(&long);

        assert!(cut.chars().count() <= MOST_SUMMARY + 1, "{}", cut.chars().count());
        assert!(cut.ends_with(ELLIPSIS), "{cut}");
        assert!(!cut.contains('y'), "kept part of a word that does not fit: {cut}");
        assert!(cut.contains("x x"), "kept nothing at all: {cut}");
    }

    #[test]
    fn a_summary_loses_the_whitespace_a_page_padded_it_with() {
        assert_eq!(shortened("one\n\n  two\tthree "), "one two three");
    }

    #[test]
    fn an_answer_is_read_in_both_shapes_the_instance_has_used() {
        assert_eq!(plainly(&json!("forty two")).as_deref(), Some("forty two"));
        assert_eq!(
            plainly(&json!({ "answer": "forty two", "url": "x" })).as_deref(),
            Some("forty two")
        );
    }

    #[test]
    fn an_empty_answer_is_not_one() {
        assert_eq!(plainly(&json!("   ")), None);
        assert_eq!(plainly(&json!({ "url": "x" })), None);
        assert_eq!(plainly(&json!(7)), None);
    }

    #[test]
    fn ddg_lite_html_parses_links_titles_and_snippets() {
        let html = r#"
        <html><body>
        <table>
          <tr>
            <td>Ad</td>
            <td><a href="https://duckduckgo.com/y.js?ad_domain=spam.test" class='result-link'>Sponsored Result</a></td>
          </tr>
          <tr>
            <td valign="top">1.&nbsp;</td>
            <td>
              <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2F&amp;rut=123" class='result-link'>Rust Programming Language</a>
            </td>
          </tr>
          <tr>
            <td>&nbsp;</td>
            <td class='result-snippet'>
              A language empowering everyone to build <b>reliable</b> &amp; efficient software.
            </td>
          </tr>
          <tr>
            <td valign="top">2.&nbsp;</td>
            <td>
              <a class="result-link" href="https://docs.rs/tokio/latest/tokio/">tokio &mdash; Rust</a>
            </td>
          </tr>
          <tr>
            <td>&nbsp;</td>
            <td class="result-snippet">An event-driven, non-blocking I/O platform for writing asynchronous applications.</td>
          </tr>
        </table>
        </body></html>
        "#;

        let parsed = parse_ddg_lite(html);
        assert_eq!(parsed.len(), 2, "ads must be skipped: {parsed:?}");
        assert_eq!(parsed[0].title, "Rust Programming Language");
        assert_eq!(parsed[0].url, "https://www.rust-lang.org/");
        assert_eq!(
            parsed[0].summary,
            "A language empowering everyone to build reliable & efficient software."
        );
        assert_eq!(parsed[1].title, "tokio \u{2014} Rust");
        assert_eq!(parsed[1].url, "https://docs.rs/tokio/latest/tokio/");
        assert!(parsed[1].summary.contains("event-driven"));
    }

    #[test]
    fn public_url_validation_rejects_non_http_and_private_targets() {
        for ok in [
            "https://example.com/docs",
            "http://93.184.216.34/page",
            "https://[2606:2800:220:1:248:1893:25c8:1946]/",
        ] {
            assert!(validate_public_url(ok).is_ok(), "{ok} should be allowed");
        }

        for bad in [
            "",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "ftp://example.com/file",
            "http://localhost:8080/secret",
            "http://api.localhost/secret",
            "http://printer.local/",
            "http://127.0.0.1/",
            "http://127.255.255.254/",
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://172.31.255.255/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[fc00::1]/",
            "http://[fd12:3456::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
        ] {
            assert!(validate_public_url(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn redirect_validation_enforces_hop_limit_and_public_targets() {
        let public = Url::parse("https://example.com/next").expect("valid");
        assert!(check_redirect(&public, 1).is_ok());
        assert!(check_redirect(&public, MAX_REDIRECTS).is_ok());
        assert!(check_redirect(&public, MAX_REDIRECTS + 1).is_err());

        let loopback = Url::parse("http://127.0.0.1/admin").expect("valid");
        assert!(check_redirect(&loopback, 1).is_err());

        let file_url = Url::parse("file:///C:/secret.txt").expect("valid");
        assert!(check_redirect(&file_url, 1).is_err());
    }

    #[test]
    fn html_extraction_strips_scripts_styles_and_preserves_paragraphs() {
        let html = r#"
        <!doctype html>
        <html>
          <head>
            <title>Release Notes &amp; Highlights</title>
            <style>body { color: red; }</style>
            <script>const secret = "never show";</script>
          </head>
          <body>
            <!-- hidden comment -->
            <svg><text>svg noise</text></svg>
            <noscript>enable js</noscript>
            <h1>Version 2.0</h1>
            <p>First paragraph with <b>bold</b> &amp; &#39;quoted&#39; text.</p>
            <p>Second   paragraph   with   extra spaces.</p>
          </body>
        </html>
        "#;

        let (title, text) = extract_readable_html(html);
        assert_eq!(title.as_deref(), Some("Release Notes & Highlights"));
        assert!(!text.contains("color: red"), "{text}");
        assert!(!text.contains("never show"), "{text}");
        assert!(!text.contains("hidden comment"), "{text}");
        assert!(!text.contains("svg noise"), "{text}");
        assert!(!text.contains("enable js"), "{text}");
        assert!(text.contains("Version 2.0"), "{text}");
        assert!(text.contains("First paragraph with bold & 'quoted' text."), "{text}");
        assert!(text.contains("Second paragraph with extra spaces."), "{text}");
        assert!(text.contains('\n'), "paragraphs should keep breaks: {text}");
    }
}
