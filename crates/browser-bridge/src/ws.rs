//! A small RFC 6455 WebSocket implementation: just what the bridge needs.
//!
//! The server reads masked client frames (text, binary, continuation, ping, pong, close)
//! and writes unmasked frames. The client half (masking) exists for tests and the probe.

use base64::Engine as _;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// `Sec-WebSocket-Accept` for a client's `Sec-WebSocket-Key`.
pub fn accept_key(client_key: &str) -> String {
    let mut h = Sha1::new();
    h.update(client_key.trim().as_bytes());
    h.update(GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            0x0 => Self::Continuation,
            0x1 => Self::Text,
            0x2 => Self::Binary,
            0x8 => Self::Close,
            0x9 => Self::Ping,
            0xA => Self::Pong,
            _ => return None,
        })
    }
    fn as_u8(self) -> u8 {
        match self {
            Self::Continuation => 0x0,
            Self::Text => 0x1,
            Self::Binary => 0x2,
            Self::Close => 0x8,
            Self::Ping => 0x9,
            Self::Pong => 0xA,
        }
    }
    fn is_control(self) -> bool {
        matches!(self, Self::Close | Self::Ping | Self::Pong)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    /// Close code (if any) and reason.
    Close(Option<u16>, String),
}

#[derive(Debug, thiserror::Error)]
pub enum WsError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Protocol(&'static str),
    #[error("message too large")]
    TooLarge,
}

impl WsError {
    /// Close code to send back for this error.
    pub fn close_code(&self) -> u16 {
        match self {
            WsError::Io(_) => 1006,
            WsError::Protocol(_) => 1002,
            WsError::TooLarge => 1009,
        }
    }
}

/// Reads whole messages from a stream, reassembling fragments.
pub struct Reader<R> {
    inner: R,
    max_message: usize,
    /// Client→server frames must be masked; server→client must not.
    expect_masked: bool,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(inner: R, max_message: usize, expect_masked: bool) -> Self {
        Self { inner, max_message, expect_masked }
    }

    async fn read_frame(&mut self) -> Result<(bool, Opcode, Vec<u8>), WsError> {
        let mut h = [0u8; 2];
        self.inner.read_exact(&mut h).await?;
        let fin = h[0] & 0x80 != 0;
        if h[0] & 0x70 != 0 {
            return Err(WsError::Protocol("reserved bits set"));
        }
        let op = Opcode::from_u8(h[0] & 0x0F).ok_or(WsError::Protocol("unknown opcode"))?;
        let masked = h[1] & 0x80 != 0;
        if masked != self.expect_masked {
            return Err(WsError::Protocol("bad masking"));
        }
        let len = match h[1] & 0x7F {
            126 => {
                let mut b = [0u8; 2];
                self.inner.read_exact(&mut b).await?;
                u16::from_be_bytes(b) as u64
            }
            127 => {
                let mut b = [0u8; 8];
                self.inner.read_exact(&mut b).await?;
                u64::from_be_bytes(b)
            }
            n => n as u64,
        };
        if op.is_control() && (len > 125 || !fin) {
            return Err(WsError::Protocol("bad control frame"));
        }
        if len > self.max_message as u64 {
            return Err(WsError::TooLarge);
        }
        let mut mask = [0u8; 4];
        if masked {
            self.inner.read_exact(&mut mask).await?;
        }
        let mut payload = vec![0u8; len as usize];
        self.inner.read_exact(&mut payload).await?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        Ok((fin, op, payload))
    }

    /// The next complete message. Control frames that arrive between fragments are returned
    /// on their own (the partial data message is kept and continued on the next call).
    pub async fn next(&mut self, partial: &mut Option<(Opcode, Vec<u8>)>) -> Result<Message, WsError> {
        loop {
            let (fin, op, payload) = self.read_frame().await?;
            match op {
                Opcode::Ping => return Ok(Message::Ping(payload)),
                Opcode::Pong => return Ok(Message::Pong(payload)),
                Opcode::Close => {
                    let (code, reason) = if payload.len() >= 2 {
                        let code = u16::from_be_bytes([payload[0], payload[1]]);
                        (Some(code), String::from_utf8_lossy(&payload[2..]).into_owned())
                    } else {
                        (None, String::new())
                    };
                    return Ok(Message::Close(code, reason));
                }
                Opcode::Text | Opcode::Binary => {
                    if partial.is_some() {
                        return Err(WsError::Protocol("new message inside a fragmented one"));
                    }
                    if fin {
                        return finish(op, payload);
                    }
                    *partial = Some((op, payload));
                }
                Opcode::Continuation => {
                    let Some((first, mut buf)) = partial.take() else {
                        return Err(WsError::Protocol("continuation without a start"));
                    };
                    if buf.len() + payload.len() > self.max_message {
                        return Err(WsError::TooLarge);
                    }
                    buf.extend_from_slice(&payload);
                    if fin {
                        return finish(first, buf);
                    }
                    *partial = Some((first, buf));
                }
            }
        }
    }
}

fn finish(op: Opcode, payload: Vec<u8>) -> Result<Message, WsError> {
    if op == Opcode::Text {
        String::from_utf8(payload).map(Message::Text).map_err(|_| WsError::Protocol("text is not UTF-8"))
    } else {
        Ok(Message::Binary(payload))
    }
}

/// Encode one frame. `mask` is `Some` only for the client side.
pub fn encode_frame(op: Opcode, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | op.as_u8());
    let mbit = if mask.is_some() { 0x80 } else { 0 };
    let len = payload.len();
    if len < 126 {
        out.push(mbit | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(mbit | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(mbit | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    match mask {
        Some(m) => {
            out.extend_from_slice(&m);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ m[i % 4]));
        }
        None => out.extend_from_slice(payload),
    }
    out
}

pub fn encode_message(msg: &Message, mask: Option<[u8; 4]>) -> Vec<u8> {
    match msg {
        Message::Text(t) => encode_frame(Opcode::Text, t.as_bytes(), mask),
        Message::Binary(b) => encode_frame(Opcode::Binary, b, mask),
        Message::Ping(b) => encode_frame(Opcode::Ping, &b[..b.len().min(125)], mask),
        Message::Pong(b) => encode_frame(Opcode::Pong, &b[..b.len().min(125)], mask),
        Message::Close(code, reason) => {
            let mut p = Vec::new();
            if let Some(c) = code {
                p.extend_from_slice(&c.to_be_bytes());
                let r = reason.as_bytes();
                p.extend_from_slice(&r[..r.len().min(123)]);
            }
            encode_frame(Opcode::Close, &p, mask)
        }
    }
}

pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, msg: &Message, mask: Option<[u8; 4]>) -> std::io::Result<()> {
    w.write_all(&encode_message(msg, mask)).await?;
    w.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_matches_rfc_example() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[tokio::test]
    async fn masked_roundtrip_all_sizes() {
        for len in [0usize, 5, 125, 126, 1000, 65535, 65536, 200_000] {
            let text: String = std::iter::repeat_n('x', len).collect();
            let bytes = encode_message(&Message::Text(text.clone()), Some([1, 2, 3, 4]));
            let mut r = Reader::new(&bytes[..], 1 << 20, true);
            let mut partial = None;
            assert_eq!(r.next(&mut partial).await.unwrap(), Message::Text(text));
        }
    }

    #[tokio::test]
    async fn fragments_with_interleaved_ping() {
        let m = Some([9, 8, 7, 6]);
        let mut bytes = Vec::new();
        let mut first = encode_frame(Opcode::Text, b"hel", m);
        first[0] &= 0x7F; // not FIN
        bytes.extend(first);
        bytes.extend(encode_frame(Opcode::Ping, b"p", m));
        bytes.extend(encode_frame(Opcode::Continuation, b"lo", m));
        let mut r = Reader::new(&bytes[..], 1024, true);
        let mut partial = None;
        assert_eq!(r.next(&mut partial).await.unwrap(), Message::Ping(b"p".to_vec()));
        assert_eq!(r.next(&mut partial).await.unwrap(), Message::Text("hello".into()));
    }

    #[tokio::test]
    async fn rejects_unmasked_client_frames_and_oversize() {
        let bytes = encode_message(&Message::Text("hi".into()), None);
        let mut r = Reader::new(&bytes[..], 1024, true);
        assert!(matches!(r.next(&mut None).await, Err(WsError::Protocol(_))));
        let bytes = encode_message(&Message::Text("x".repeat(2000)), Some([0; 4]));
        let mut r = Reader::new(&bytes[..], 1024, true);
        assert!(matches!(r.next(&mut None).await, Err(WsError::TooLarge)));
    }

    #[tokio::test]
    async fn close_frame_parses_code() {
        let bytes = encode_message(&Message::Close(Some(4001), "replaced".into()), Some([5; 4]));
        let mut r = Reader::new(&bytes[..], 1024, true);
        assert_eq!(r.next(&mut None).await.unwrap(), Message::Close(Some(4001), "replaced".into()));
    }
}
