//! Minimal pure-Rust RFC 6455 WebSocket server helpers (zero extra dependencies).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// RFC 6455 GUID appended to `Sec-WebSocket-Key` before SHA-1 hashing.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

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

/// Perform the server-side RFC 6455 HTTP/1.1 Upgrade handshake on `stream`.
///
/// Returns `Ok(reader)` wrapping the cloned stream, or an error if the request is not a valid upgrade.
pub fn server_handshake(stream: &mut TcpStream) -> io::Result<BufReader<TcpStream>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line)?;
    if n == 0 {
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

    let mut ws_key: Option<String> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated HTTP headers",
            ));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = Some(value.trim().to_string());
            }
        }
    }

    let Some(key) = ws_key else {
        let _ = write!(
            stream,
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing Sec-WebSocket-Key header",
        ));
    };

    let accept = compute_accept_key(&key);
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    stream.flush()?;
    Ok(reader)
}

/// Read a single RFC 6455 frame from `reader`.
pub fn read_frame(reader: &mut impl Read) -> io::Result<WsMessage> {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr)?;
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    let mut len = u64::from(hdr[1] & 0x7f);

    if len == 126 {
        let mut ext = [0u8; 2];
        reader.read_exact(&mut ext)?;
        len = u64::from(u16::from_be_bytes(ext));
    } else if len == 127 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext)?;
        len = u64::from_be_bytes(ext);
    }

    if len > 16 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebSocket frame exceeds 16 MiB limit",
        ));
    }

    let mask_key = if masked {
        let mut k = [0u8; 4];
        reader.read_exact(&mut k)?;
        Some(k)
    } else {
        None
    };

    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload)?;
    if let Some(k) = mask_key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= k[i & 3];
        }
    }

    match opcode {
        0x1 => {
            let text = String::from_utf8(payload)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            Ok(WsMessage::Text(text))
        }
        0x2 => Ok(WsMessage::Binary(payload)),
        0x8 => Ok(WsMessage::Close),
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

/// Minimal FIPS 180-4 SHA-1 implementation used solely for RFC 6455 `Sec-WebSocket-Accept`.
#[allow(clippy::many_single_char_names)]
fn sha1_digest(data: &[u8]) -> [u8; 20] {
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
fn base64_encode(input: &[u8]) -> String {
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

    #[test]
    fn rfc6455_accept_key_matches_spec_vector() {
        // RFC 6455 §1.3 test vector
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
