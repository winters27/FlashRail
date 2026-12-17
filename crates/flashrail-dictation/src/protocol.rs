//! Stdin/stdout binary-framed protocol between `flashrail-core` and
//! `flashrail-dictation.exe`.
//!
//! Request frame:
//! - 4-byte little-endian `u32` JSON header length
//! - UTF-8 JSON header (`Preload`, `Transcribe`, or `Quit`)
//! - If `Transcribe`, `samples * 4` raw little-endian `f32` PCM bytes
//!
//! Response frame:
//! - 4-byte little-endian `u32` JSON length
//! - UTF-8 JSON (`Response`)

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Guard against corrupt framing lengths on JSON headers.
const MAX_HEADER_BYTES: usize = 1024 * 1024;
/// Guard against corrupt sample counts (up to 1 hour at 16 kHz).
const MAX_SAMPLES: usize = 16_000 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkerEngine {
    Cohere,
    Parakeet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Request {
    Preload {
        engine: WorkerEngine,
        id: String,
        dir: String,
    },
    Transcribe {
        engine: WorkerEngine,
        id: String,
        dir: String,
        language: Option<String>,
        samples: usize,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(text: Option<String>, loaded_ms: Option<u64>) -> Self {
        Self {
            ok: true,
            text,
            loaded_ms,
            error: None,
        }
    }

    pub fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            text: None,
            loaded_ms: None,
            error: Some(error.into()),
        }
    }
}

/// Writes one framed request (and raw little-endian f32 PCM samples for
/// `Transcribe`) then flushes.
pub fn write_request<W: Write>(
    writer: &mut W,
    request: &Request,
    samples: &[f32],
) -> io::Result<()> {
    if let Request::Transcribe {
        samples: declared, ..
    } = request
    {
        if *declared != samples.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "declared {declared} samples but provided {}",
                    samples.len()
                ),
            ));
        }
    }
    let header = serde_json::to_vec(request)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let len = u32::try_from(header.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "request header too large"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&header)?;
    if matches!(request, Request::Transcribe { .. }) && !samples.is_empty() {
        let mut raw = Vec::with_capacity(samples.len() * 4);
        for &sample in samples {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        writer.write_all(&raw)?;
    }
    writer.flush()
}

/// Reads one framed request. Returns `Ok(None)` on a clean EOF before any
/// header byte is read.
pub fn read_request<R: Read>(reader: &mut R) -> io::Result<Option<(Request, Vec<f32>)>> {
    let mut len_buf = [0u8; 4];
    let mut read = 0usize;
    while read < 4 {
        match reader.read(&mut len_buf[read..]) {
            Ok(0) if read == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated request header length",
                ));
            }
            Ok(n) => read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    let header_len = u32::from_le_bytes(len_buf) as usize;
    if header_len == 0 || header_len > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid request header length {header_len}"),
        ));
    }
    let mut header_bytes = vec![0u8; header_len];
    reader.read_exact(&mut header_bytes)?;
    let request: Request = serde_json::from_slice(&header_bytes)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    let samples = match request {
        Request::Transcribe { samples: count, .. } => {
            if count > MAX_SAMPLES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("sample count {count} exceeds limit"),
                ));
            }
            let mut raw = vec![0u8; count * 4];
            reader.read_exact(&mut raw)?;
            raw.chunks_exact(4)
                .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .collect()
        }
        Request::Preload { .. } | Request::Quit => Vec::new(),
    };

    Ok(Some((request, samples)))
}

/// Writes one framed response and flushes.
pub fn write_response<W: Write>(writer: &mut W, response: &Response) -> io::Result<()> {
    let body = serde_json::to_vec(response)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let len = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "response too large"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&body)?;
    writer.flush()
}

/// Reads one framed response.
pub fn read_response<R: Read>(reader: &mut R) -> io::Result<Response> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let body_len = u32::from_le_bytes(len_buf) as usize;
    if body_len == 0 || body_len > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid response length {body_len}"),
        ));
    }
    let mut body = vec![0u8; body_len];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn request_and_response_frames_round_trip() {
        let mut wire = Vec::new();
        let preload = Request::Preload {
            engine: WorkerEngine::Cohere,
            id: "cohere-transcribe-2-nano".to_string(),
            dir: r"C:\models\nano".to_string(),
        };
        let pcm = vec![0.0f32, 0.25, -0.5, 1.0, -1.0];
        let transcribe = Request::Transcribe {
            engine: WorkerEngine::Parakeet,
            id: "parakeet-v3".to_string(),
            dir: r"C:\models\parakeet".to_string(),
            language: Some("en".to_string()),
            samples: pcm.len(),
        };
        write_request(&mut wire, &preload, &[]).expect("write preload");
        write_request(&mut wire, &transcribe, &pcm).expect("write transcribe");
        write_request(&mut wire, &Request::Quit, &[]).expect("write quit");

        let mut reader = Cursor::new(wire);
        assert_eq!(
            read_request(&mut reader).expect("read preload"),
            Some((preload, Vec::new()))
        );
        assert_eq!(
            read_request(&mut reader).expect("read transcribe"),
            Some((transcribe, pcm))
        );
        assert_eq!(
            read_request(&mut reader).expect("read quit"),
            Some((Request::Quit, Vec::new()))
        );
        assert_eq!(read_request(&mut reader).expect("clean eof"), None);

        let mut out = Vec::new();
        let ok = Response::ok(Some("hello world".to_string()), Some(412));
        let err = Response::err("model failed");
        write_response(&mut out, &ok).expect("write ok");
        write_response(&mut out, &err).expect("write err");

        let mut resp_reader = Cursor::new(out);
        assert_eq!(read_response(&mut resp_reader).expect("read ok"), ok);
        assert_eq!(read_response(&mut resp_reader).expect("read err"), err);
    }

    #[test]
    fn mismatched_sample_count_is_refused() {
        let mut wire = Vec::new();
        let req = Request::Transcribe {
            engine: WorkerEngine::Cohere,
            id: "cohere-transcribe-2-nano".to_string(),
            dir: "dir".to_string(),
            language: None,
            samples: 4,
        };
        let err = write_request(&mut wire, &req, &[0.1, 0.2]).expect_err("mismatch");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
