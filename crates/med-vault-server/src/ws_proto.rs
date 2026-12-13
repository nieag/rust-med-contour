use std::io;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Decoded RFC 6455 WebSocket frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` header value for `sec_ws_key`.
pub fn compute_accept_key(sec_ws_key: &str) -> String {
    let mut input = Vec::with_capacity(sec_ws_key.trim().len() + WS_GUID.len());
    input.extend_from_slice(sec_ws_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&input);
    STANDARD.encode(digest)
}

/// Reads one complete WebSocket message (handling continuation fragments).
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<WsFrame>> {
    let mut fragmented_opcode: Option<u8> = None;
    let mut fragmented_buf: Vec<u8> = Vec::new();

    loop {
        let mut head = [0u8; 2];
        match reader.read_exact(&mut head).await {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }

        let fin = (head[0] & 0x80) != 0;
        let opcode = head[0] & 0x0f;
        let masked = (head[1] & 0x80) != 0;
        let len_code = head[1] & 0x7f;

        let payload_len: usize = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                reader.read_exact(&mut ext).await?;
                u16::from_be_bytes(ext) as usize
            }
            _ => {
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext).await?;
                u64::from_be_bytes(ext) as usize
            }
        };

        if payload_len > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("WebSocket frame exceeds {MAX_FRAME_BYTES} bytes"),
            ));
        }

        let mask_key = if masked {
            let mut key = [0u8; 4];
            reader.read_exact(&mut key).await?;
            Some(key)
        } else {
            None
        };

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            reader.read_exact(&mut payload).await?;
        }
        if let Some(key) = mask_key {
            for (idx, b) in payload.iter_mut().enumerate() {
                *b ^= key[idx % 4];
            }
        }

        match opcode {
            0x8 => return Ok(Some(WsFrame::Close)),
            0x9 => return Ok(Some(WsFrame::Ping(payload))),
            0xA => return Ok(Some(WsFrame::Pong(payload))),
            0x1 | 0x2 => {
                if fin {
                    return decode_data_frame(opcode, payload).map(Some);
                }
                fragmented_opcode = Some(opcode);
                fragmented_buf.clear();
                fragmented_buf.extend_from_slice(&payload);
            }
            0x0 => {
                let Some(orig) = fragmented_opcode else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected WebSocket continuation frame",
                    ));
                };
                if fragmented_buf.len() + payload.len() > MAX_FRAME_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "fragmented WebSocket message too large",
                    ));
                }
                fragmented_buf.extend_from_slice(&payload);
                if fin {
                    let full = std::mem::take(&mut fragmented_buf);
                    return decode_data_frame(orig, full).map(Some);
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported WebSocket opcode 0x{other:02x}"),
                ));
            }
        }
    }
}

/// Writes one RFC 6455 WebSocket frame (`masked = false` for server, `true` for client).
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &WsFrame,
    masked: bool,
) -> io::Result<()> {
    let (opcode, data): (u8, &[u8]) = match frame {
        WsFrame::Text(s) => (0x1, s.as_bytes()),
        WsFrame::Binary(b) => (0x2, b),
        WsFrame::Close => (0x8, &[]),
        WsFrame::Ping(b) => (0x9, b),
        WsFrame::Pong(b) => (0xA, b),
    };

    let mut header = Vec::with_capacity(14);
    header.push(0x80 | opcode);
    let mask_bit = if masked { 0x80u8 } else { 0x00u8 };
    let len = data.len();
    if len <= 125 {
        header.push(mask_bit | (len as u8));
    } else if len <= u16::MAX as usize {
        header.push(mask_bit | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(mask_bit | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }

    writer.write_all(&header).await?;
    if masked {
        let key = [0x37u8, 0xFA, 0x21, 0x3D];
        writer.write_all(&key).await?;
        let mut masked_data = data.to_vec();
        for (idx, b) in masked_data.iter_mut().enumerate() {
            *b ^= key[idx % 4];
        }
        writer.write_all(&masked_data).await?;
    } else if !data.is_empty() {
        writer.write_all(data).await?;
    }
    writer.flush().await
}

fn decode_data_frame(opcode: u8, payload: Vec<u8>) -> io::Result<WsFrame> {
    if opcode == 0x1 {
        let text = String::from_utf8(payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(WsFrame::Text(text))
    } else {
        Ok(WsFrame::Binary(payload))
    }
}

/// Pure-Rust RFC 3174 SHA-1 digest used solely for RFC 6455 `Sec-WebSocket-Accept`.
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word_bytes) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word_bytes[0], word_bytes[1], word_bytes[2], word_bytes[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;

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

#[cfg(test)]
mod tests {
    use super::compute_accept_key;

    #[test]
    fn rfc6455_accept_key_vector() {
        let accept = compute_accept_key("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }
}
