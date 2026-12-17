//! One door for asking over HTTP. The chat's loop and the one-shot ask here, and the provider's
//! wire decides which module speaks: Anthropic's own shape, or the shape everybody else copied.

use serde_json::Value;

use super::approval::Halt;
use super::catalog::effort::Effort;
use super::catalog::Service;
use super::openai::{AskFailure, Heard, Message, Said};
use super::provider::{Provider, Wire};

/// What one request offers of FlashRail's tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The tools, for the model to call as it sees fit.
    Tools,
    /// The same tools, but this answer must be words: the last round of a turn. Anthropic keeps
    /// the tools and refuses calls; the common shape sends none, as it always has.
    Withheld,
    /// No tools at all: a one-shot, which must never read anything on the way.
    Nothing,
}

/// The tools a request in the common shape carries for `offer`: the whole list only when they
/// are offered.
pub fn openai_tools(offer: Offer) -> Option<Value> {
    (offer == Offer::Tools).then(super::tools::as_request)
}

/// Asks once in the provider's shape, keeping a refusal's status and body for whoever learns
/// from them. Nothing is sent once `stop` moves past its mark.
pub async fn ask_heard(
    client: &reqwest::Client,
    provider: &Provider,
    messages: &[Message],
    offer: Offer,
    effort: Option<(Service, Effort)>,
    stop: (&Halt, u64),
    on_heard: impl FnMut(Heard),
) -> Result<Said, AskFailure> {
    if stop.0.stopped(stop.1) {
        return Ok(Said { stopped: true, ..Said::default() });
    }
    match provider.wire {
        Wire::Anthropic => {
            super::anthropic::ask_heard(client, provider, messages, offer, effort.map(|(_, level)| level), stop, on_heard).await
        }
        Wire::OpenAi | Wire::ClaudeCode => {
            let tools = openai_tools(offer);
            super::openai::ask_heard(client, provider, messages, tools.as_ref(), effort, stop, on_heard).await
        }
    }
}

/// [`ask_heard`], with a refusal said as its sentence.
pub async fn ask(
    client: &reqwest::Client,
    provider: &Provider,
    messages: &[Message],
    offer: Offer,
    effort: Option<(Service, Effort)>,
    stop: (&Halt, u64),
    on_heard: impl FnMut(Heard),
) -> Result<Said, String> {
    ask_heard(client, provider, messages, offer, effort, stop, on_heard).await.map_err(|failure| match failure {
        AskFailure::Refused(refused) => refused.sentence,
        AskFailure::Declined(said) | AskFailure::Other(said) => said,
    })
}

/// Whole lines out of a byte stream, each decoded once it is complete, so a character split
/// between two network reads arrives whole.
#[derive(Debug, Default)]
pub struct Lines {
    pending: Vec<u8>,
}

impl Lines {
    /// Every line `bytes` completes, without its line ending.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(at) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=at).collect();
            lines.push(decoded(&line));
        }
        lines
    }

    /// What is left once the stream has ended: a last line that had no line ending.
    pub fn rest(&mut self) -> Vec<String> {
        let line = decoded(&std::mem::take(&mut self.pending));
        if line.is_empty() {
            Vec::new()
        } else {
            vec![line]
        }
    }
}

fn decoded(line: &[u8]) -> String {
    String::from_utf8_lossy(line).trim_end_matches(['\r', '\n']).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_common_shape_carries_tools_only_when_they_are_offered() {
        assert_eq!(openai_tools(Offer::Tools), Some(super::super::tools::as_request()));
        assert_eq!(openai_tools(Offer::Withheld), None);
        assert_eq!(openai_tools(Offer::Nothing), None);
    }

    #[test]
    fn a_character_split_between_reads_arrives_whole() {
        let mut lines = Lines::default();
        let times = "data: 3 \u{d7} 4\r\n".as_bytes();
        let split = times.iter().position(|byte| *byte == 0xc3).expect("the first byte of \u{d7}") + 1;
        assert!(lines.push(&times[..split]).is_empty());
        assert_eq!(lines.push(&times[split..]), vec!["data: 3 \u{d7} 4".to_string()]);

        assert_eq!(lines.push(b"one\ntwo\n\nthr"), vec!["one".to_string(), "two".to_string(), String::new()]);
        assert_eq!(lines.rest(), vec!["thr".to_string()]);
        assert!(lines.rest().is_empty());
    }

    #[test]
    fn nothing_is_sent_once_the_question_is_stopped() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        let provider = Provider {
            id: "anthropic".into(),
            name: "Anthropic".into(),
            wire: Wire::Anthropic,
            base_url: "http://127.0.0.1:9".into(),
            api_key: String::new(),
            model: "claude-opus-5-5".into(),
            effort: None,
        };
        let client = reqwest::Client::new();
        let halt = Halt::new();
        let since = halt.mark();
        halt.stop();
        for wire in [Wire::Anthropic, Wire::OpenAi] {
            let provider = Provider { wire, ..provider.clone() };
            let said = runtime
                .block_on(ask_heard(&client, &provider, &[Message::user("hi")], Offer::Tools, None, (&halt, since), |_| {}))
                .expect("a stopped answer, not a failed send");
            assert!(said.stopped && said.text.is_empty(), "{wire:?}");
        }
    }
}
