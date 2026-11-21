//! The frames on the two pipes between the supervisor and the app.
//!
//! Supervisor to app: `Hello`, then `Forward`s. App to supervisor: `Ack`s and one `Quitting`. Each
//! frame is a 4-byte little-endian body length, then the body: one tag byte and the fields. A
//! string is a 4-byte length and UTF-8 bytes; a bool is one byte, 0 or 1; an optional string is a
//! byte, 0 for none or 1 followed by the string. Every frame is built whole and written with one
//! write, so a thread restarted after a caught panic never leaves half a frame.

use std::io::{self, Read};

/// The largest body a reader accepts: a whole forward plus its header (the 256 KiB bound).
pub const MAX_BODY: usize = crate::MAX_PAYLOAD + 1024;

const TAG_HELLO: u8 = 1;
const TAG_FORWARD: u8 = 2;
const TAG_ACK: u8 = 3;
const TAG_QUITTING: u8 = 4;

/// Where a forward came from: the supervisor's own first launch, or a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Start,
    Peer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// The first frame on the forward pipe of every app.
    Hello {
        build: String,
        /// The identity's id the supervisor runs as; the app compares its own.
        identity: String,
        /// False when the forward window could not be created.
        forwards_enabled: bool,
        /// The previous app's exit, or the last stop's record, for the `crashed` trouble.
        previous_exit: Option<String>,
        /// The session job's name, which the app writes into `app.pid`.
        session_job: String,
    },
    /// A launch: `payload` is `"{cwd}|{argv0}|{args...}"` without the terminator.
    Forward {
        id: u64,
        origin: Origin,
        payload: String,
    },
    /// The app handled forward `id` (after `outside::arrived` returns).
    Ack { id: u64 },
    /// The app began quitting, once; `restart` is a restart wish, `session_ending` that the quit
    /// came from end-session.
    Quitting { restart: bool, session_ending: bool },
}

#[derive(Debug)]
pub enum ReadError {
    /// The pipe ended between frames.
    End,
    TooLong(usize),
    Malformed(&'static str),
    Io(io::Error),
}

impl Frame {
    /// The whole frame, length prefix included, ready for one write.
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        match self {
            Frame::Hello {
                build,
                identity,
                forwards_enabled,
                previous_exit,
                session_job,
            } => {
                b.push(TAG_HELLO);
                put_str(&mut b, build);
                put_str(&mut b, identity);
                b.push(*forwards_enabled as u8);
                match previous_exit {
                    Some(p) => {
                        b.push(1);
                        put_str(&mut b, p);
                    }
                    None => b.push(0),
                }
                put_str(&mut b, session_job);
            }
            Frame::Forward {
                id,
                origin,
                payload,
            } => {
                b.push(TAG_FORWARD);
                b.extend_from_slice(&id.to_le_bytes());
                b.push(match origin {
                    Origin::Start => 0,
                    Origin::Peer => 1,
                });
                put_str(&mut b, payload);
            }
            Frame::Ack { id } => {
                b.push(TAG_ACK);
                b.extend_from_slice(&id.to_le_bytes());
            }
            Frame::Quitting {
                restart,
                session_ending,
            } => {
                b.push(TAG_QUITTING);
                b.push(*restart as u8);
                b.push(*session_ending as u8);
            }
        }
        let n = (b.len() - 4) as u32;
        b[..4].copy_from_slice(&n.to_le_bytes());
        b
    }
}

fn put_str(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(&(s.len() as u32).to_le_bytes());
    b.extend_from_slice(s.as_bytes());
}

struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReadError> {
        if self.b.len() - self.at < n {
            return Err(ReadError::Malformed("a field runs past the frame"));
        }
        let s = &self.b[self.at..self.at + n];
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, ReadError> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, ReadError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ReadError::Malformed("a bool that is neither 0 nor 1")),
        }
    }
    fn u64(&mut self) -> Result<u64, ReadError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String, ReadError> {
        let n = u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize;
        let s = self.take(n)?;
        String::from_utf8(s.to_vec())
            .map_err(|_| ReadError::Malformed("a string that is not UTF-8"))
    }
}

/// One frame's body (the bytes after the length prefix).
pub fn decode(body: &[u8]) -> Result<Frame, ReadError> {
    let mut c = Cursor { b: body, at: 0 };
    let f = match c.u8()? {
        TAG_HELLO => {
            let build = c.str()?;
            let identity = c.str()?;
            let forwards_enabled = c.bool()?;
            let previous_exit = match c.u8()? {
                0 => None,
                1 => Some(c.str()?),
                _ => return Err(ReadError::Malformed("an optional that is neither 0 nor 1")),
            };
            let session_job = c.str()?;
            Frame::Hello {
                build,
                identity,
                forwards_enabled,
                previous_exit,
                session_job,
            }
        }
        TAG_FORWARD => {
            let id = c.u64()?;
            let origin = match c.u8()? {
                0 => Origin::Start,
                1 => Origin::Peer,
                _ => return Err(ReadError::Malformed("an unknown origin")),
            };
            Frame::Forward {
                id,
                origin,
                payload: c.str()?,
            }
        }
        TAG_ACK => Frame::Ack { id: c.u64()? },
        TAG_QUITTING => Frame::Quitting {
            restart: c.bool()?,
            session_ending: c.bool()?,
        },
        _ => return Err(ReadError::Malformed("an unknown tag")),
    };
    if c.at != body.len() {
        return Err(ReadError::Malformed("bytes after the last field"));
    }
    Ok(f)
}

/// Reads exactly one frame. A pipe that ends between frames is `End`; one that ends inside a frame
/// is `Malformed`. std reads a broken pipe as end of file, which is how the app's exit arrives.
pub fn read_frame<R: Read>(r: &mut R) -> Result<Frame, ReadError> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Err(ReadError::End),
            Ok(0) => return Err(ReadError::Malformed("the pipe ended inside a length")),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe && got == 0 => {
                return Err(ReadError::End)
            }
            Err(e) => return Err(ReadError::Io(e)),
        }
    }
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 {
        return Err(ReadError::Malformed("an empty frame"));
    }
    if n > MAX_BODY {
        return Err(ReadError::TooLong(n));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe => {
            ReadError::Malformed("the pipe ended inside a frame")
        }
        _ => ReadError::Io(e),
    })?;
    decode(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Frame> {
        vec![
            Frame::Hello {
                build: "0.4.8-1".into(),
                identity: "app.winters.flashrail".into(),
                forwards_enabled: true,
                previous_exit: Some("code=0xc0000005; uptime_ms=5".into()),
                session_job: "app.winters.flashrail-sij-1-ff".into(),
            },
            Frame::Hello {
                build: String::new(),
                identity: "x".into(),
                forwards_enabled: false,
                previous_exit: None,
                session_job: String::new(),
            },
            Frame::Forward {
                id: 7,
                origin: Origin::Start,
                payload: "C:\\|C:\\flashrail.exe".into(),
            },
            Frame::Forward {
                id: u64::MAX,
                origin: Origin::Peer,
                payload: "\u{1F600}|a|b".into(),
            },
            Frame::Ack { id: 3 },
            Frame::Quitting {
                restart: true,
                session_ending: false,
            },
            Frame::Quitting {
                restart: false,
                session_ending: true,
            },
        ]
    }

    #[test]
    fn every_frame_round_trips_through_a_stream() {
        let mut stream = Vec::new();
        for f in all() {
            stream.extend(f.encode());
        }
        let mut r = &stream[..];
        for f in all() {
            assert_eq!(read_frame(&mut r).unwrap(), f);
        }
        assert!(matches!(read_frame(&mut r), Err(ReadError::End)));
    }

    #[test]
    fn a_cut_frame_is_malformed_not_an_end() {
        let whole = Frame::Ack { id: 1 }.encode();
        for cut in 1..whole.len() {
            let mut r = &whole[..cut];
            assert!(
                matches!(read_frame(&mut r), Err(ReadError::Malformed(_))),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn junk_is_refused() {
        assert!(matches!(decode(&[9]), Err(ReadError::Malformed(_))));
        assert!(matches!(
            decode(&[TAG_QUITTING, 2, 0]),
            Err(ReadError::Malformed(_))
        ));
        assert!(matches!(
            decode(&[TAG_ACK, 1, 0, 0, 0, 0, 0, 0, 0, 9]),
            Err(ReadError::Malformed(_))
        ));
        let mut bad_utf8 = vec![TAG_FORWARD];
        bad_utf8.extend_from_slice(&1u64.to_le_bytes());
        bad_utf8.push(1);
        bad_utf8.extend_from_slice(&2u32.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        assert!(matches!(decode(&bad_utf8), Err(ReadError::Malformed(_))));
        let mut r = &[0u8, 0, 0, 0][..];
        assert!(matches!(read_frame(&mut r), Err(ReadError::Malformed(_))));
    }

    #[test]
    fn a_frame_over_the_cap_is_refused_before_it_is_read() {
        let n = (MAX_BODY as u32 + 1).to_le_bytes();
        let mut r = &n[..];
        assert!(matches!(read_frame(&mut r), Err(ReadError::TooLong(_))));
        let big = Frame::Forward {
            id: 1,
            origin: Origin::Peer,
            payload: "x".repeat(crate::MAX_PAYLOAD),
        };
        let bytes = big.encode();
        assert!(bytes.len() - 4 <= MAX_BODY);
        assert_eq!(read_frame(&mut &bytes[..]).unwrap(), big);
    }
}
