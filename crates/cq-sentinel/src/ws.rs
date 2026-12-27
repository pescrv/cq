//! Minimal pure-Rust RFC 6455 WebSocket server helpers (zero extra dependencies).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// RFC 6455 GUID appended to `Sec-WebSocket-Key` before SHA-1 hashing.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Maximum accepted WebSocket payload length (16 MiB).
pub const MAX_FRAME_PAYLOAD_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum accepted control frame payload length per RFC 6455 §5.5 (125 bytes).
const MAX_CONTROL_PAYLOAD_BYTES: u64 = 125;

/// Maximum HTTP upgrade handshake header line length (8 KiB).
const MAX_HANDSHAKE_LINE_BYTES: usize = 8 * 1024;

/// Maximum number of HTTP upgrade handshake header lines.
const MAX_HANDSHAKE_HEADERS: usize = 64;

/// Decoded inbound WebSocket message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

/// Compute `Sec-WebSocket-Accept` per RFC 6455 §4.2.2.
pub fn compute_accept_key(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&input);
    base64_encode(&digest)
}

pub(crate) fn read_bounded_line(reader: &mut impl BufRead, max_bytes: usize) -> io::Result<String> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take(max_bytes as u64 + 1)
        .read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(String::new());
    }
    if buf.len() > max_bytes && !buf.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP header line exceeds maximum length",
        ));
    }
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The parts of an upgrade request that decide whether and how to answer it.
#[derive(Default)]
pub struct Upgrade {
    pub key: Option<String>,
    pub origins: Vec<String>,
    pub hosts: Vec<String>,
    /// Offered subprotocols. May carry a credential: never log them.
    pub protocols: Vec<String>,
    /// May carry a credential: never log it.
    pub authorization: Option<String>,
}

/// Read a client's RFC 6455 HTTP/1.1 Upgrade request from `stream` without answering it.
///
/// Returns a reader wrapping the cloned stream, or an error if the request is not a valid upgrade.
pub fn read_upgrade(stream: &mut TcpStream) -> io::Result<(BufReader<TcpStream>, Upgrade)> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let request_line = read_bounded_line(&mut reader, MAX_HANDSHAKE_LINE_BYTES)?;
    if request_line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "empty HTTP request",
        ));
    }
    if !request_line.starts_with("GET ") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebSocket upgrade requires GET",
        ));
    }

    let mut upgrade = Upgrade::default();
    let mut header_count = 0usize;
    loop {
        let line = read_bounded_line(&mut reader, MAX_HANDSHAKE_LINE_BYTES)?;
        if line.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated HTTP headers",
            ));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HANDSHAKE_HEADERS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many HTTP upgrade headers",
            ));
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let (name, value) = (name.trim(), value.trim());
            if name.eq_ignore_ascii_case("sec-websocket-key") && !value.is_empty() {
                upgrade.key = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("origin") {
                upgrade.origins.push(value.to_string());
            } else if name.eq_ignore_ascii_case("host") {
                upgrade.hosts.push(value.to_string());
            } else if name.eq_ignore_ascii_case("sec-websocket-protocol") {
                let offered = value.split(',').map(|p| p.trim().to_string());
                upgrade.protocols.extend(offered);
            } else if name.eq_ignore_ascii_case("authorization") {
                upgrade.authorization = Some(value.to_string());
            }
        }
    }

    if upgrade.key.is_none() {
        let _ = reject(stream, "400 Bad Request");
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing Sec-WebSocket-Key header",
        ));
    }
    Ok((reader, upgrade))
}

/// Refuse an upgrade with `status`, for example `403 Forbidden`.
pub fn reject(stream: &mut TcpStream, status: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()
}

/// Complete the handshake, selecting `protocol` if the client offered it.
pub fn accept(stream: &mut TcpStream, upgrade: &Upgrade, protocol: &str) -> io::Result<()> {
    let accept = compute_accept_key(upgrade.key.as_deref().unwrap_or_default());
    let protocol = if upgrade.protocols.iter().any(|p| p == protocol) {
        format!("Sec-WebSocket-Protocol: {protocol}\r\n")
    } else {
        String::new()
    };
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n{protocol}\r\n"
    )?;
    stream.flush()
}

/// Read a single RFC 6455 frame from `reader`.
pub fn read_frame(reader: &mut impl Read) -> io::Result<WsMessage> {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr)?;
    let fin = (hdr[0] & 0x80) != 0;
    let rsv = hdr[0] & 0x70;
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    let raw_len = u64::from(hdr[1] & 0x7f);

    if rsv != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("non-zero WebSocket RSV bits: {rsv:#x}"),
        ));
    }
    if !fin {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fragmented WebSocket frames are not supported",
        ));
    }
    if !masked {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unmasked client-to-server WebSocket frame",
        ));
    }

    let is_control = opcode >= 0x8;
    let len = if raw_len == 126 {
        let mut ext = [0u8; 2];
        reader.read_exact(&mut ext)?;
        let v = u64::from(u16::from_be_bytes(ext));
        if v < 126 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "non-minimal 16-bit WebSocket payload length",
            ));
        }
        v
    } else if raw_len == 127 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext)?;
        let v = u64::from_be_bytes(ext);
        if (v & (1 << 63)) != 0 || v <= 65_535 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or non-minimal 64-bit WebSocket payload length",
            ));
        }
        v
    } else {
        raw_len
    };

    if is_control && len > MAX_CONTROL_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebSocket control frame exceeds 125-byte limit",
        ));
    }
    if len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebSocket frame exceeds 16 MiB limit",
        ));
    }

    let mut mask_key = [0u8; 4];
    reader.read_exact(&mut mask_key)?;

    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload)?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask_key[i & 3];
    }

    match opcode {
        0x1 => {
            let text = String::from_utf8(payload)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            Ok(WsMessage::Text(text))
        }
        0x2 => Ok(WsMessage::Binary(payload)),
        0x8 => {
            if payload.len() == 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid 1-byte WebSocket close payload",
                ));
            }
            Ok(WsMessage::Close)
        }
        0x9 => Ok(WsMessage::Ping(payload)),
        0xA => Ok(WsMessage::Pong(payload)),
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported WebSocket opcode: {other:#x}"),
        )),
    }
}

/// Write an unmasked server-to-client RFC 6455 frame.
pub fn write_frame(writer: &mut impl Write, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let first = 0x80 | (opcode & 0x0f);
    let len = payload.len();
    if len <= 125 {
        writer.write_all(&[first, len as u8])?;
    } else if len <= 65_535 {
        let ext = (len as u16).to_be_bytes();
        writer.write_all(&[first, 126, ext[0], ext[1]])?;
    } else {
        let ext = (len as u64).to_be_bytes();
        writer.write_all(&[first, 127])?;
        writer.write_all(&ext)?;
    }
    writer.write_all(payload)?;
    writer.flush()
}

pub fn write_text(writer: &mut impl Write, text: &str) -> io::Result<()> {
    write_frame(writer, 0x1, text.as_bytes())
}

pub fn write_binary(writer: &mut impl Write, data: &[u8]) -> io::Result<()> {
    write_frame(writer, 0x2, data)
}

pub fn write_pong(writer: &mut impl Write, data: &[u8]) -> io::Result<()> {
    write_frame(writer, 0xA, data)
}

pub fn write_close(writer: &mut impl Write) -> io::Result<()> {
    write_frame(writer, 0x8, &[])
}

/// Minimal FIPS 180-4 SHA-1: RFC 6455 `Sec-WebSocket-Accept` and fixed-length token digests.
#[allow(clippy::many_single_char_names)]
pub(crate) fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Standard RFC 4648 base64 encoding.
pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn build_client_frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [0x11u8, 0x22, 0x33, 0x44];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(first);
        if payload.len() <= 125 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= 65_535 {
            frame.push(0x80 | 0x7e);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 0x7f);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        frame
    }

    #[test]
    fn rfc6455_accept_key_matches_spec_vector() {
        // RFC 6455 §1.3 test vector
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn read_frame_accepts_valid_masked_text_binary_and_control_frames() {
        let f = build_client_frame(0x81, b"hello");
        assert_eq!(
            read_frame(&mut Cursor::new(&f)).expect("valid text"),
            WsMessage::Text("hello".to_string())
        );

        let b = build_client_frame(0x82, &[1, 2, 3, 4]);
        assert_eq!(
            read_frame(&mut Cursor::new(&b)).expect("valid binary"),
            WsMessage::Binary(vec![1, 2, 3, 4])
        );

        let ping = build_client_frame(0x89, b"ok");
        assert_eq!(
            read_frame(&mut Cursor::new(&ping)).expect("valid ping"),
            WsMessage::Ping(b"ok".to_vec())
        );

        let close_empty = build_client_frame(0x88, &[]);
        assert_eq!(
            read_frame(&mut Cursor::new(&close_empty)).expect("valid empty close"),
            WsMessage::Close
        );

        let close_code = build_client_frame(0x88, &1000u16.to_be_bytes());
        assert_eq!(
            read_frame(&mut Cursor::new(&close_code)).expect("valid close code"),
            WsMessage::Close
        );
    }

    #[test]
    fn read_frame_rejects_malformed_and_oversized_frames() {
        // Truncated header / abrupt EOF
        assert!(read_frame(&mut Cursor::new(&[])).is_err());
        assert!(read_frame(&mut Cursor::new(&[0x81])).is_err());

        // Non-zero RSV bits (RSV1, RSV2, RSV3)
        for bad_first in [0x91u8, 0xA1, 0xC1] {
            let f = build_client_frame(bad_first, b"x");
            assert!(
                read_frame(&mut Cursor::new(&f)).is_err(),
                "expected error for RSV byte {bad_first:#x}"
            );
        }

        // Fragmented frames (FIN == 0) and continuation opcode (0x0)
        assert!(read_frame(&mut Cursor::new(build_client_frame(0x01, b"part"))).is_err());
        assert!(read_frame(&mut Cursor::new(build_client_frame(0x80, b"cont"))).is_err());

        // Unmasked client-to-server frame
        assert!(read_frame(&mut Cursor::new(&[0x81, 0x01, b'a'])).is_err());

        // Non-minimal extended payload lengths
        let mut non_min_16 = vec![0x82, 0x80 | 0x7e, 0x00, 0x10, 0, 0, 0, 0];
        non_min_16.extend_from_slice(&[0u8; 16]);
        assert!(read_frame(&mut Cursor::new(&non_min_16)).is_err());

        let mut non_min_64 = vec![0x82, 0x80 | 0x7f];
        non_min_64.extend_from_slice(&200u64.to_be_bytes());
        assert!(read_frame(&mut Cursor::new(&non_min_64)).is_err());

        // Oversized 64-bit length with MSB set and > 16 MiB
        let mut msb_set = vec![0x82, 0x80 | 0x7f];
        msb_set.extend_from_slice(&(1u64 << 63).to_be_bytes());
        assert!(read_frame(&mut Cursor::new(&msb_set)).is_err());

        let mut huge = vec![0x82, 0x80 | 0x7f];
        huge.extend_from_slice(&(MAX_FRAME_PAYLOAD_BYTES + 1).to_be_bytes());
        assert!(read_frame(&mut Cursor::new(&huge)).is_err());

        // Control frame payload > 125 bytes
        let big_ping = build_client_frame(0x89, &[0u8; 126]);
        assert!(read_frame(&mut Cursor::new(&big_ping)).is_err());

        // Invalid 1-byte close frame payload
        let bad_close = build_client_frame(0x88, &[0x03]);
        assert!(read_frame(&mut Cursor::new(&bad_close)).is_err());

        // Invalid UTF-8 in text frame
        let bad_utf8 = build_client_frame(0x81, &[0xff, 0xfe]);
        assert!(read_frame(&mut Cursor::new(&bad_utf8)).is_err());

        // Truncated payload
        let mut trunc = build_client_frame(0x81, b"hello");
        trunc.pop();
        assert!(read_frame(&mut Cursor::new(&trunc)).is_err());
    }
}
