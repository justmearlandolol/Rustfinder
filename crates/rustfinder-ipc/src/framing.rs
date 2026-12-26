//! Length-prefixed postcard framing over any byte stream.
//!
//! Frame: `len: u32 LE` + `len` payload bytes. The synchronous helpers here serve
//! the CLI client; the daemon implements the same format asynchronously on top of
//! tokio (both sides share [`encode_request`]/[`decode_response`], so the codec
//! can be swapped for Cap'n Proto in exactly one place).

use std::io::{Read, Write};

use crate::protocol::{Request, Response};

/// Hard ceiling on a single frame (thumbnails included). Anything larger is a
/// protocol error, not an allocation request.
pub const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("codec: {0}")]
    Codec(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame too large: {0} bytes (max {MAX_FRAME_BYTES})")]
    TooLarge(u32),
}

pub type Result<T> = std::result::Result<T, Error>;

fn codec_err(e: postcard::Error) -> Error {
    Error::Codec(e.to_string())
}

// ── payload codec ──────────────────────────────────────────────────────────────

pub fn encode_request(req: &Request) -> Result<Vec<u8>> {
    postcard::to_allocvec(req).map_err(codec_err)
}

pub fn decode_request(bytes: &[u8]) -> Result<Request> {
    postcard::from_bytes(bytes).map_err(codec_err)
}

pub fn encode_response(resp: &Response) -> Result<Vec<u8>> {
    postcard::to_allocvec(resp).map_err(codec_err)
}

pub fn decode_response(bytes: &[u8]) -> Result<Response> {
    postcard::from_bytes(bytes).map_err(codec_err)
}

// ── synchronous framing (CLI client side) ──────────────────────────────────────

pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> Result<()> {
    let len = payload.len() as u32;
    if len > MAX_FRAME_BYTES {
        return Err(Error::TooLarge(len));
    }
    w.write_all(&len.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

/// Read one frame. Returns `None` on clean EOF at a frame boundary.
pub fn read_frame(r: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut hdr = [0u8; 4];
    match r.read_exact(&mut hdr) {
        Ok(()) => {}
        // EOF (clean or mid-header) ends the session; a truncated header cannot
        // be resynchronized anyway.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(Error::Io(e)),
    }
    let len = u32::from_le_bytes(hdr);
    if len > MAX_FRAME_BYTES {
        return Err(Error::TooLarge(len));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn write_request(w: &mut impl Write, req: &Request) -> Result<()> {
    write_frame(w, &encode_request(req)?)
}

pub fn read_response(r: &mut impl Read) -> Result<Option<Response>> {
    match read_frame(r)? {
        Some(bytes) => Ok(Some(decode_response(&bytes)?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{EntryDto, PROTOCOL_VERSION};
    use std::io::Cursor;

    #[test]
    fn request_roundtrip() {
        let req = Request::Search { query: "kind:image cat".into(), limit: 25 };
        let bytes = encode_request(&req).unwrap();
        assert_eq!(decode_request(&bytes).unwrap(), req);
    }

    #[test]
    fn response_roundtrip_over_stream() {
        let resp = Response::Entries(vec![EntryDto {
            path: "/tmp/a.txt".into(),
            name: "a.txt".into(),
            size: 1,
            mtime_ns: 2,
            kind: 5,
            tags: 0,
        }]);
        let mut buf: Vec<u8> = Vec::new();
        write_frame(&mut buf, &encode_response(&resp).unwrap()).unwrap();

        let mut cur = Cursor::new(buf);
        let got = read_response(&mut cur).unwrap().unwrap();
        assert_eq!(got, resp);
        // Clean EOF at frame boundary -> None.
        assert!(read_response(&mut cur).unwrap().is_none());
    }

    #[test]
    fn oversized_frame_rejected() {
        let mut cur = Cursor::new((MAX_FRAME_BYTES + 1).to_le_bytes().to_vec());
        assert!(matches!(read_frame(&mut cur), Err(Error::TooLarge(_))));
    }

    #[test]
    fn pong_carries_protocol_version() {
        assert_eq!(PROTOCOL_VERSION, 1);
        let resp = Response::Pong { protocol: PROTOCOL_VERSION, version: "0.1.0".into() };
        let back = decode_response(&encode_response(&resp).unwrap()).unwrap();
        assert_eq!(back, resp);
    }
}
