//! Finding the API key in pasted text and naming the service it belongs to.

use sha2::{Digest, Sha256};

use super::plans::KEY_PREFIXES;
use super::{words, Service};

/// What pasted text holds: a key, its service when the prefix names one, and any warning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub key: Option<String>,
    pub service: Option<Service>,
    pub warning: Option<String>,
    pub not_a_key: Option<String>,
}

/// Reduces pasted text to the one key in it (4.1).
pub fn recognize(text: &str) -> Found {
    let tokens: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '=' | ':' | ','))
        .map(bare_token)
        .filter(|token| !token.is_empty() && *token != "Bearer")
        .collect();

    let mut prefixed: Vec<(&str, Service)> = Vec::new();
    for token in &tokens {
        if let Some(service) = service_of(token) {
            if !prefixed.iter().any(|(seen, _)| seen == token) {
                prefixed.push((token, service));
            }
        }
    }

    let (key, service) = match prefixed.as_slice() {
        [(key, service)] => (key.to_string(), Some(*service)),
        [] => match tokens.as_slice() {
            [only] if only.chars().count() >= 20 => (only.to_string(), None),
            _ => return refused(words::not_a_key()),
        },
        _ => return refused(words::several_keys()),
    };

    let warning = if key.starts_with("AIza") && key.chars().count() != 39 {
        Some(words::looks_cut_off())
    } else if key.chars().count() < 20 {
        Some(words::too_short())
    } else {
        None
    };

    Found { key: Some(key), service, warning, not_a_key: None }
}

fn bare_token(token: &str) -> &str {
    token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ';' | '.' | ','))
}

fn refused(sentence: String) -> Found {
    Found { not_a_key: Some(sentence), ..Found::default() }
}

fn service_of(token: &str) -> Option<Service> {
    KEY_PREFIXES
        .iter()
        .find(|(prefix, _)| token.starts_with(prefix))
        .map(|(_, service)| *service)
}

fn full_shape(token: &str) -> Option<Service> {
    let length = token.chars().count();
    let service = service_of(token)?;
    let enough = if token.starts_with("AIza") {
        length == 39
    } else if token.starts_with("AQ.") {
        length >= 30
    } else {
        length >= 40
    };
    enough.then_some(service)
}

/// A message about to be sent that holds a key, and the words saying it was held back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screened {
    pub service: Service,
    pub key: String,
    pub words: String,
    pub several: bool,
    /// Every full-shape key found, with its service, in the order they appear.
    pub keys: Vec<(Service, String)>,
}

/// Every full-shape key of a named service anywhere in `text` (R3, R24).
pub fn screen(text: &str) -> Option<Screened> {
    let mut found: Vec<(String, Service)> = Vec::new();
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '=' | ':' | ',')) {
        let token = bare_token(token);
        if let Some(service) = full_shape(token) {
            if !found.iter().any(|(seen, _)| seen == token) {
                found.push((token.to_string(), service));
            }
        }
    }

    let several = found.len() > 1;
    let (key, service) = found.first().cloned()?;
    let words = if several { words::pasted_keys() } else { words::pasted_key(service) };
    let keys = found.into_iter().map(|(key, service)| (service, key)).collect();
    Some(Screened { service, key, words, several, keys })
}

/// The first 16 lowercase hex characters of the key's SHA-256.
pub fn fingerprint(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

/// The key's last 4 characters.
pub fn tail(key: &str) -> String {
    let count = key.chars().count();
    key.chars().skip(count.saturating_sub(4)).collect()
}

/// `text` with every occurrence of `key` replaced by `···` and its tail.
pub fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        return text.to_string();
    }
    text.replace(key, &format!("···{}", tail(key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn google() -> String {
        format!("AIza{}", "x".repeat(35))
    }

    fn openai() -> String {
        format!("sk-proj-{}", "y".repeat(40))
    }

    fn anthropic() -> String {
        format!("sk-ant-api03-{}", "z".repeat(40))
    }

    #[test]
    fn a_key_is_found_in_an_env_line() {
        let key = google();
        let found = recognize(&format!("GEMINI_API_KEY={key}\n"));
        assert_eq!(found.key.as_deref(), Some(key.as_str()));
        assert_eq!(found.service, Some(Service::Google));
        assert_eq!(found.warning, None);
        assert_eq!(found.not_a_key, None);
    }

    #[test]
    fn quotes_and_bearer_are_not_the_key() {
        let key = openai();
        for pasted in [format!("\"{key}\""), format!("Authorization: Bearer {key}"), format!("`{key}`"), format!("'{key}',")] {
            let found = recognize(&pasted);
            assert_eq!(found.key.as_deref(), Some(key.as_str()), "{pasted}");
            assert_eq!(found.service, Some(Service::OpenAi));
        }

        let bare = "q".repeat(32);
        let found = recognize(&format!("Bearer {bare}"));
        assert_eq!(found.key.as_deref(), Some(bare.as_str()));
        assert_eq!(found.service, None);
    }

    #[test]
    fn a_key_in_a_sentence_is_found() {
        let key = google();
        let found = recognize(&format!("here is my key {key} from AI Studio, thanks"));
        assert_eq!(found.key.as_deref(), Some(key.as_str()));
        assert_eq!(found.service, Some(Service::Google));

        let found = recognize("this is just a sentence about keys");
        assert_eq!(found.key, None);
        assert_eq!(found.not_a_key.as_deref(), Some("That doesn't look like an API key."));
    }

    #[test]
    fn anthropic_is_not_openai() {
        let found = recognize(&anthropic());
        assert_eq!(found.service, Some(Service::Anthropic));

        let found = recognize(&format!("sk-or-v1-{}", "0".repeat(40)));
        assert_eq!(found.service, Some(Service::OpenRouter));

        let found = recognize(&format!("xai-{}", "k".repeat(40)));
        assert_eq!(found.service, Some(Service::Xai));
    }

    #[test]
    fn an_aq_key_is_google() {
        let key = format!("AQ.{}", "A".repeat(40));
        let found = recognize(&key);
        assert_eq!(found.service, Some(Service::Google));
        assert_eq!(found.warning, None);
    }

    #[test]
    fn two_keys_are_refused() {
        let found = recognize(&format!("{} {}", google(), openai()));
        assert_eq!(found.key, None);
        assert_eq!(found.not_a_key.as_deref(), Some("That looks like more than one key. Paste one at a time."));

        let key = google();
        let found = recognize(&format!("{key} {key}"));
        assert_eq!(found.key.as_deref(), Some(key.as_str()));
    }

    #[test]
    fn a_short_google_key_warns_but_is_checked() {
        let key = format!("AIza{}", "x".repeat(30));
        let found = recognize(&key);
        assert_eq!(found.key.as_deref(), Some(key.as_str()));
        assert_eq!(found.service, Some(Service::Google));
        assert_eq!(
            found.warning.as_deref(),
            Some("This looks shorter than a Google key usually is. If it's refused, copy it again.")
        );
        assert_eq!(found.not_a_key, None);

        let found = recognize("sk-short");
        assert_eq!(found.key.as_deref(), Some("sk-short"));
        assert!(found.warning.is_some());
    }

    #[test]
    fn screen_catches_a_key_anywhere_but_not_a_short_token() {
        let key = google();
        let screened = screen(&format!("can you check why {key}. fails?")).expect("screened");
        assert_eq!(screened.key, key);
        assert_eq!(screened.service, Service::Google);
        assert!(!screened.several);
        assert_eq!(screened.words, "That message holds what looks like a Google Gemini API key, so FlashRail didn't send it.");

        let screened = screen(&format!("try {}", openai())).expect("screened");
        assert_eq!(screened.words, "That message holds what looks like an OpenAI API key, so FlashRail didn't send it.");

        assert_eq!(screen("what does sk-learn do with AIzaSmall"), None);
        assert_eq!(screen(&format!("AIza{}", "x".repeat(30))), None);
        assert_eq!(screen("explain the AQ. prefix"), None);
    }

    #[test]
    fn screen_catches_every_key_in_an_env_paste() {
        let paste = format!(
            "GEMINI_API_KEY={}\nOPENAI_API_KEY=\"{}\"\nkeys = [{}]\nexport XAI={};",
            google(),
            openai(),
            anthropic(),
            format!("xai-{}", "k".repeat(40))
        );
        let screened = screen(&paste).expect("screened");
        assert!(screened.several);
        let services: Vec<Service> = screened.keys.iter().map(|(service, _)| *service).collect();
        assert_eq!(services, [Service::Google, Service::OpenAi, Service::Anthropic, Service::Xai]);
        assert_eq!(screened.keys[0].1, google());
        assert_eq!(screened.words, "That message holds what look like API keys, so FlashRail didn't send it.");

        let bracketed = screen(&format!("({})", anthropic())).expect("screened");
        assert_eq!(bracketed.key, anthropic());
        assert_eq!(bracketed.service, Service::Anthropic);

        let before_semicolon = screen(&format!("key {};", google())).expect("screened");
        assert_eq!(before_semicolon.key, google());
    }

    #[test]
    fn redact_leaves_only_the_tail() {
        let key = format!("AIza{}wxyz", "x".repeat(31));
        let said = redact(&format!("API key {key} is not valid; {key}"), &key);
        assert_eq!(said, "API key ···wxyz is not valid; ···wxyz");
        assert!(!said.contains(&key));
        assert_eq!(tail(&key), "wxyz");
        assert_eq!(fingerprint(&key).len(), 16);
        assert!(fingerprint(&key).chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(redact("nothing here", ""), "nothing here");
    }
}
