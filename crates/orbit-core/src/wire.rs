//! Orbit v1 framing. The application sees an authenticated byte stream, never TLS internals.
use crate::{Error, Result, ShareId};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::io::{Read, Write};
use uuid::Uuid;

pub(crate) const MAX_FRAME: usize = 512 * 1024;
pub(crate) const MAX_REQUEST: usize = 8192;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Message<T> {
    pub v: u8,
    pub seq: u32,
    pub body: T,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Finish {
        id: Uuid,
    },
    Hello {
        pairing: String,
        versions: Vec<u8>,
        capabilities: Vec<String>,
    },
    Ping,
    Transfer {
        command: crate::TransferCommand,
    },
    SmallFiles {
        request: crate::jobs::origin::SmallFiles,
    },
    Source {
        query: crate::jobs::origin::Query,
    },
    Shares,
    Browse {
        share: ShareId,
        path: String,
        offset: usize,
        limit: usize,
    },
    Stat {
        share: ShareId,
        path: String,
    },
    Download {
        share: ShareId,
        path: String,
    },
    Close,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Fault {
    Denied,
    Missing,
    Unavailable,
    InvalidPath,
    Limit,
    Changed,
    Conflict,
    Unsupported,
    Protocol,
    Invitation,
}

impl Fault {
    fn redacted(error: Error) -> Self {
        match error {
            Error::Denied => Self::Denied,
            Error::InvalidPath => Self::InvalidPath,
            Error::Limit => Self::Limit,
            Error::Conflict => Self::Conflict,
            Error::Unsupported => Self::Unsupported,
            Error::Changed => Self::Changed,
            Error::Missing => Self::Missing,
            Error::Protocol => Self::Protocol,
            Error::Invitation => Self::Invitation,
            _ => Self::Unavailable,
        }
    }
    fn error(self) -> Error {
        match self {
            Self::Denied => Error::Denied,
            Self::InvalidPath => Error::InvalidPath,
            Self::Limit => Error::Limit,
            Self::Conflict => Error::Conflict,
            Self::Unsupported => Error::Unsupported,
            Self::Changed => Error::Changed,
            Self::Missing => Error::Missing,
            Self::Protocol => Error::Protocol,
            Self::Invitation => Error::Invitation,
            Self::Unavailable => Error::Unavailable,
        }
    }
}

pub(crate) fn frame(mut stream: impl Write, bytes: &[u8], max: usize) -> Result<()> {
    if bytes.len() > max {
        return Err(Error::Limit);
    }
    stream
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .map_err(|_| Error::Network)?;
    stream.write_all(bytes).map_err(|_| Error::Network)?;
    stream.flush().map_err(|_| Error::Network)
}

fn frame_len(mut stream: impl Read, max: usize) -> Result<usize> {
    let mut header = [0; 4];
    stream.read_exact(&mut header).map_err(|_| Error::Network)?;
    let n = u32::from_be_bytes(header) as usize;
    if n > max {
        return Err(Error::Limit);
    }
    Ok(n)
}

pub(crate) fn read_frame_into(mut stream: impl Read, buf: &mut [u8]) -> Result<usize> {
    let n = frame_len(&mut stream, buf.len())?;
    stream
        .read_exact(&mut buf[..n])
        .map_err(|_| Error::Network)?;
    Ok(n)
}

pub(crate) fn read_frame(mut stream: impl Read, max: usize) -> Result<Vec<u8>> {
    let n = frame_len(&mut stream, max)?;
    let mut body = vec![0; n];
    stream.read_exact(&mut body).map_err(|_| Error::Network)?;
    Ok(body)
}

fn send(stream: impl Write, seq: u32, body: impl Serialize, max: usize) -> Result<()> {
    let bytes = serde_json::to_vec(&Message { v: 1, seq, body }).map_err(|_| Error::Protocol)?;
    frame(stream, &bytes, max)
}

fn receive<T: DeserializeOwned>(stream: impl Read, seq: u32, max: usize) -> Result<T> {
    let message: Message<T> =
        serde_json::from_slice(&read_frame(stream, max)?).map_err(|_| Error::Protocol)?;
    if message.v != 1 || message.seq != seq {
        return Err(Error::Protocol);
    }
    Ok(message.body)
}

pub(crate) fn request(stream: impl Read, seq: u32) -> Result<Request> {
    receive(stream, seq, MAX_REQUEST)
}
pub(crate) fn reply(stream: impl Write, seq: u32, body: Result<Value>) -> Result<()> {
    send(stream, seq, body.map_err(Fault::redacted), MAX_FRAME)
}
pub(crate) fn response(stream: impl Read, seq: u32) -> Result<Value> {
    receive::<std::result::Result<Value, Fault>>(stream, seq, MAX_FRAME)?.map_err(Fault::error)
}
pub(crate) fn call(mut stream: impl Read + Write, seq: u32, request: Request) -> Result<Value> {
    send(&mut stream, seq, request, MAX_REQUEST)?;
    response(stream, seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn borrowed_frame_checks_length_before_body_and_preserves_terminator() -> Result<()> {
        let mut bytes = Vec::new();
        frame(&mut bytes, b"abc", 3)?;
        frame(&mut bytes, b"", 3)?;
        let mut stream = bytes.as_slice();
        let mut dst = [0; 3];
        assert_eq!(read_frame_into(&mut stream, &mut dst)?, 3);
        assert_eq!(&dst, b"abc");
        assert_eq!(read_frame_into(&mut stream, &mut dst)?, 0);
        assert!(matches!(
            read_frame_into(bytes.as_slice(), &mut dst[..2]),
            Err(Error::Limit)
        ));
        assert!(matches!(
            read_frame_into(&bytes[..5], &mut dst),
            Err(Error::Network)
        ));
        Ok(())
    }

    #[test]
    fn framing_checks_size_sequence_and_version_before_dispatch() -> Result<()> {
        assert!(matches!(
            request(u32::MAX.to_be_bytes().as_slice(), 1),
            Err(Error::Limit)
        ));
        let mut bytes = Vec::new();
        send(&mut bytes, 1, Request::Ping, MAX_REQUEST)?;
        assert!(matches!(request(bytes.as_slice(), 2), Err(Error::Protocol)));
        let mut bytes = Vec::new();
        frame(
            &mut bytes,
            br#"{"v":7,"seq":1,"body":{"op":"ping"}}"#,
            MAX_REQUEST,
        )?;
        assert!(matches!(request(bytes.as_slice(), 1), Err(Error::Protocol)));
        Ok(())
    }
}
