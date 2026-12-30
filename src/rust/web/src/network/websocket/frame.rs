//! RFC 6455 wire framing and fragmented message assembly.
use super::MAX_MESSAGE_SIZE;
const MAX_CONTROL_PAYLOAD: usize = 125;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Opcode {
    Continuation = 0,
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

/// Encode a single FIN=1, MASK=1 client frame.
pub fn encode_client_frame(opcode: Opcode, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let len = payload.len();
    let header_len = if len < 126 {
        6
    } else if len <= u16::MAX as usize {
        8
    } else {
        14
    };
    let mut out = Vec::with_capacity(header_len + len);
    out.push(0x80 | (opcode as u8));
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, &b)| b ^ mask[i & 3]));
    out
}

pub fn encode_close_payload(code: Option<u16>, reason: &str) -> Vec<u8> {
    let Some(code) = code else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(2 + reason.len());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(reason.as_bytes());
    out
}

pub fn parse_close_payload(payload: &[u8]) -> Result<(u16, String), DecodeError> {
    if payload.is_empty() {
        return Ok((1005, String::new()));
    }
    if payload.len() == 1 {
        return Err(DecodeError::Protocol);
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    if code < 1000
        || matches!(code, 1004 | 1005 | 1006 | 1015)
        || (1016..=2999).contains(&code)
        || code >= 5000
    {
        return Err(DecodeError::Protocol);
    }
    let reason = std::str::from_utf8(&payload[2..])
        .map_err(|_| DecodeError::InvalidUtf8)?
        .to_owned();
    Ok((code, reason))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodedEvent {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(u16, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Protocol,
    InvalidUtf8,
    TooLarge,
}

#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    start: usize,
    frag_opcode: Option<Opcode>,
    frag_buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, data: &[u8]) {
        if self.start != 0 {
            // Compact an incomplete suffix once per read, never once per frame.
            self.buf.copy_within(self.start.., 0);
            self.buf.truncate(self.buf.len() - self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(data);
    }

    pub fn next_event(&mut self) -> Result<Option<DecodedEvent>, DecodeError> {
        loop {
            let buf = &self.buf[self.start..];
            if buf.len() < 2 {
                return Ok(None);
            }
            let b0 = buf[0];
            let b1 = buf[1];
            let fin = b0 & 0x80 != 0;
            let rsv = b0 & 0x70;
            let op_raw = b0 & 0x0F;
            let masked = b1 & 0x80 != 0;
            let len7 = b1 & 0x7F;

            if rsv != 0 || masked {
                return Err(DecodeError::Protocol);
            }
            let opcode = match op_raw {
                0 => Opcode::Continuation,
                1 => Opcode::Text,
                2 => Opcode::Binary,
                8 => Opcode::Close,
                9 => Opcode::Ping,
                10 => Opcode::Pong,
                _ => return Err(DecodeError::Protocol),
            };
            let is_control = matches!(opcode, Opcode::Close | Opcode::Ping | Opcode::Pong);
            if (is_control && (!fin || usize::from(len7) > MAX_CONTROL_PAYLOAD))
                || (!is_control && (opcode == Opcode::Continuation) != self.frag_opcode.is_some())
            {
                return Err(DecodeError::Protocol);
            }

            let (header_len, payload_len) = match len7 {
                0..=125 => (2usize, usize::from(len7)),
                126 => {
                    if buf.len() < 4 {
                        return Ok(None);
                    }
                    let n = u16::from_be_bytes([buf[2], buf[3]]);
                    if n < 126 {
                        return Err(DecodeError::Protocol);
                    }
                    (4, usize::from(n))
                }
                127 => {
                    if buf.len() < 10 {
                        return Ok(None);
                    }
                    let n = u64::from_be_bytes(buf[2..10].try_into().unwrap());
                    if n & (1 << 63) != 0 || n <= u16::MAX as u64 {
                        return Err(DecodeError::Protocol);
                    }
                    let Ok(len) = usize::try_from(n) else {
                        return Err(DecodeError::TooLarge);
                    };
                    (10, len)
                }
                _ => unreachable!(),
            };

            if !is_control && payload_len > MAX_MESSAGE_SIZE - self.frag_buf.len() {
                return Err(DecodeError::TooLarge);
            }
            let Some(total) = header_len.checked_add(payload_len) else {
                return Err(DecodeError::TooLarge);
            };
            if buf.len() < total {
                return Ok(None);
            }
            let payload = &buf[header_len..total];
            self.start += total;
            match opcode {
                Opcode::Ping => return Ok(Some(DecodedEvent::Ping(payload.to_vec()))),
                Opcode::Pong => return Ok(Some(DecodedEvent::Pong(payload.to_vec()))),
                Opcode::Close => {
                    let (code, reason) = parse_close_payload(payload)?;
                    return Ok(Some(DecodedEvent::Close(code, reason)));
                }
                Opcode::Text | Opcode::Binary => {
                    if fin {
                        // Transfer a large standalone allocation instead of retaining
                        // the peak buffer while also allocating a full message copy.
                        let bytes = if payload_len >= 8192 && self.start == self.buf.len() {
                            let mut bytes = std::mem::take(&mut self.buf);
                            bytes.copy_within(self.start - payload_len.., 0);
                            bytes.truncate(payload_len);
                            self.start = 0;
                            bytes
                        } else {
                            payload.to_vec()
                        };
                        return Self::finish_data(opcode, bytes).map(Some);
                    }
                    self.frag_opcode = Some(opcode);
                    self.frag_buf.extend_from_slice(payload);
                }
                Opcode::Continuation => {
                    let active = self.frag_opcode.ok_or(DecodeError::Protocol)?;
                    self.frag_buf.extend_from_slice(payload);
                    if fin {
                        self.frag_opcode = None;
                        let full = std::mem::take(&mut self.frag_buf);
                        return Ok(Some(Self::finish_data(active, full)?));
                    }
                }
            }
        }
    }

    fn finish_data(opcode: Opcode, bytes: Vec<u8>) -> Result<DecodedEvent, DecodeError> {
        match opcode {
            Opcode::Text => {
                let text = String::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8)?;
                Ok(DecodedEvent::Text(text))
            }
            Opcode::Binary => Ok(DecodedEvent::Binary(bytes)),
            _ => unreachable!(),
        }
    }
}
