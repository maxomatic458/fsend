use std::{
    borrow::Cow,
    cell::RefCell,
    io::{Cursor, Read},
};

use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;
use zstd::bulk::Compressor;

use super::{
    Message,
    limits::{COMPRESS_ABOVE, MAX_FRAME_BYTES, MAX_MESSAGE_BYTES},
};

/// The `u32 BE` length ahead of each frame.
pub(super) const HEADER_BYTES: usize = 4;
/// Frame flags: the payload as is, or compressed.
pub(super) const RAW: u8 = 0;
pub(super) const ZSTD: u8 = 1;
const ZSTD_LEVEL: i32 = 1;
/// Room zstd needs beyond the bytes it writes.
const ZSTD_SLACK: usize = 16;

thread_local! {
    static COMPRESSOR: RefCell<Option<Compressor<'static>>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("a frame has length zero")]
    Empty,
    #[error("a frame of {0} bytes is over the limit")]
    TooLarge(usize),
    #[error("unknown frame flags {0:#04x}")]
    Flags(u8),
    #[error("a message is over the size limit")]
    MessageTooLarge,
    #[error("a compressed payload is corrupt")]
    Compression,
    #[error("malformed message: {0}")]
    Json(String),
}

/// `u32 BE length | u8 flags | payload`, the length counting flags and payload.
///
/// # PANICS: if `message` fails to serialize.
pub fn encode(message: &impl Serialize) -> Result<Vec<u8>, FrameError> {
    let json = serde_json::to_vec(message).expect("messages serialize");
    if json.len() > MAX_MESSAGE_BYTES {
        return Err(FrameError::MessageTooLarge);
    }

    let frame = if json.len() > COMPRESS_ABOVE {
        compact(&[], &json)
    } else {
        frame(RAW, &[&json])
    };
    let len = frame.len() - HEADER_BYTES;
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(len));
    }

    Ok(frame)
}

/// A frame of `message` without its length, as sealed pairing messages carry it.
///
/// # PANICS: if `message` fails to serialize.
pub fn encode_body(message: &impl Serialize) -> Result<Vec<u8>, FrameError> {
    let mut frame = encode(message)?;
    frame.drain(..HEADER_BYTES);

    Ok(frame)
}

pub fn decode_body<M: DeserializeOwned>(body: &[u8]) -> Result<M, FrameError> {
    let (&flags, payload) = body.split_first().ok_or(FrameError::Empty)?;
    decode(flags, payload)
}

/// The frame of `head` and the compressed `payload`, or the raw frame of `payload` if that is smaller.
pub(super) fn compact(head: &[u8], payload: &[u8]) -> Vec<u8> {
    // The compressed frame must beat the raw one.
    let raw_len = HEADER_BYTES + 1 + payload.len();
    let mut frame = Vec::with_capacity(raw_len + ZSTD_SLACK);
    frame.extend_from_slice(&[0; HEADER_BYTES]);
    frame.push(ZSTD);
    frame.extend_from_slice(head);
    if compress_into(payload, &mut frame) && frame.len() < raw_len {
        let len = (frame.len() - HEADER_BYTES) as u32;
        frame[..HEADER_BYTES].copy_from_slice(&len.to_be_bytes());

        return frame;
    }

    frame.clear();
    push_frame(&mut frame, RAW, &[payload]);

    frame
}

/// Appends `payload` compressed to `out` within its spare room, false if it does not fit.
fn compress_into(payload: &[u8], out: &mut Vec<u8>) -> bool {
    let start = out.len();
    COMPRESSOR.with_borrow_mut(|compressor| {
        if compressor.is_none() {
            *compressor = Compressor::new(ZSTD_LEVEL).ok();
        }

        let Some(compressor) = compressor.as_mut() else {
            return false;
        };
        let mut cursor = Cursor::new(&mut *out);
        cursor.set_position(start as u64);
        let fits = compressor.compress_to_buffer(payload, &mut cursor).is_ok();
        if !fits {
            out.truncate(start);
        }

        fits
    })
}

pub(super) fn frame(flags: u8, payload: &[&[u8]]) -> Vec<u8> {
    let len = payload.iter().map(|part| part.len()).sum::<usize>();
    let mut frame = Vec::with_capacity(HEADER_BYTES + 1 + len);
    push_frame(&mut frame, flags, payload);

    frame
}

fn push_frame(out: &mut Vec<u8>, flags: u8, payload: &[&[u8]]) {
    let len = payload.iter().map(|part| part.len()).sum::<usize>() + 1;
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.push(flags);

    for part in payload {
        out.extend_from_slice(part);
    }
}

/// Splits frames of at most `max_len` bytes off a stream split anywhere.
#[derive(Debug)]
pub(super) struct Deframer {
    buffer: Vec<u8>,
    /// Where the bytes not taken yet start. Taken ones go on the next push.
    start: usize,
    max_len: usize,
}

impl Deframer {
    pub(super) fn new(max_len: usize) -> Self {
        Self {
            buffer: Vec::new(),
            start: 0,
            max_len,
        }
    }

    pub(super) fn push(&mut self, data: &[u8]) {
        self.buffer.drain(..self.start);
        self.start = 0;
        self.buffer.extend_from_slice(data);
    }

    fn rest(&self) -> &[u8] {
        &self.buffer[self.start..]
    }

    /// The length the first buffered frame claims, once its header is in.
    fn first_len(&self) -> Option<usize> {
        let header = self.rest().first_chunk::<HEADER_BYTES>()?;

        Some(u32::from_be_bytes(*header) as usize)
    }

    /// Whether no partial frame is buffered.
    pub(super) fn is_empty(&self) -> bool {
        self.rest().is_empty()
    }

    /// The length of the first buffered frame, once its header is in, and its bytes so far.
    pub(super) fn first(&self) -> Option<(usize, &[u8])> {
        let len = self.first_len()?;
        let rest = self.rest();
        let end = rest.len().min(HEADER_BYTES + len);

        Some((len, &rest[HEADER_BYTES..end]))
    }

    /// The flags and payload of the next complete frame.
    pub(super) fn next(&mut self) -> Result<Option<(u8, Vec<u8>)>, FrameError> {
        let Some(len) = self.first_len() else {
            return Ok(None);
        };
        if len == 0 {
            return Err(FrameError::Empty);
        }

        if len > self.max_len {
            return Err(FrameError::TooLarge(len));
        }

        let rest = self.rest();
        let Some(payload) = rest.get(HEADER_BYTES + 1..HEADER_BYTES + len) else {
            return Ok(None);
        };
        let next = (rest[HEADER_BYTES], payload.to_vec());
        self.start += HEADER_BYTES + len;

        Ok(Some(next))
    }
}

/// Reassembles messages from control stream bytes split anywhere.
#[derive(Debug)]
pub struct FrameDecoder(Deframer);

impl Default for FrameDecoder {
    fn default() -> Self {
        Self(Deframer::new(MAX_FRAME_BYTES))
    }
}

impl FrameDecoder {
    pub fn push(&mut self, data: &[u8]) {
        self.0.push(data);
    }

    /// The next complete message. After an error the stream is unusable.
    pub fn next_message<M: Message>(&mut self) -> Result<Option<M>, FrameError> {
        match self.0.next()? {
            Some((flags, payload)) => decode(flags, &payload).map(Some),
            None => Ok(None),
        }
    }
}

fn decode<M: DeserializeOwned>(flags: u8, payload: &[u8]) -> Result<M, FrameError> {
    let json = match flags {
        RAW => Cow::Borrowed(payload),
        ZSTD => Cow::Owned(decompress(payload)?),
        other => return Err(FrameError::Flags(other)),
    };

    serde_json::from_slice(&json).map_err(|e| FrameError::Json(e.to_string()))
}

/// Never allocates more than the message limit, whatever the frame claims.
fn decompress(payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    let decoder =
        zstd::stream::read::Decoder::with_buffer(payload).map_err(|_| FrameError::Compression)?;
    let mut json = Vec::new();
    decoder
        .take(MAX_MESSAGE_BYTES as u64 + 1)
        .read_to_end(&mut json)
        .map_err(|_| FrameError::Compression)?;
    if json.len() > MAX_MESSAGE_BYTES {
        return Err(FrameError::MessageTooLarge);
    }

    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::{AcceptedFile, ErrorCode, ErrorReport, ReceiverMessage, SenderMessage};
    use crate::testing::raw_frame;

    fn decode_all<M: Message>(bytes: &[u8]) -> Result<Vec<M>, FrameError> {
        let mut decoder = FrameDecoder::default();
        decoder.push(bytes);
        let mut out = Vec::new();
        while let Some(message) = decoder.next_message()? {
            out.push(message);
        }

        Ok(out)
    }

    fn from_receiver(bytes: &[u8]) -> Result<Vec<ReceiverMessage>, FrameError> {
        decode_all(bytes)
    }

    fn big_accept(files: u32) -> ReceiverMessage {
        ReceiverMessage::Accept {
            files: (0..files)
                .map(|id| AcceptedFile {
                    id,
                    offset: id as u64 * 7,
                })
                .collect(),
            window: 1 << 20,
        }
    }

    #[test]
    fn small_messages_go_uncompressed() {
        let frame = encode(&ReceiverMessage::Done).unwrap();
        assert_eq!(frame, raw_frame(RAW, br#"{"type":"done"}"#));
    }

    #[test]
    fn large_messages_are_compressed_and_round_trip() {
        let accept = big_accept(5000);
        let frame = encode(&accept).unwrap();
        assert_eq!(frame[HEADER_BYTES], ZSTD);
        assert!(frame.len() < serde_json::to_vec(&accept).unwrap().len() / 2);
        assert_eq!(decode_all(&frame), Ok(vec![accept]));
    }

    #[test]
    fn bodies_are_frames_without_the_length() {
        for message in [ReceiverMessage::Done, big_accept(5000)] {
            let frame = encode(&message).unwrap();
            let body = encode_body(&message).unwrap();
            assert_eq!(body, frame[HEADER_BYTES..]);
            assert_eq!(decode_body(&body), Ok(message));
        }
        assert_eq!(decode_body::<ReceiverMessage>(&[]), Err(FrameError::Empty));
        assert_eq!(
            decode_body::<ReceiverMessage>(&[2, b'{', b'}']),
            Err(FrameError::Flags(2))
        );
    }

    #[test]
    fn frames_split_anywhere_reassemble() {
        let messages = [
            ReceiverMessage::Done,
            big_accept(300),
            ReceiverMessage::Ack { bytes: 7 },
        ];
        let bytes: Vec<u8> = messages.iter().flat_map(|m| encode(m).unwrap()).collect();
        let mut decoder = FrameDecoder::default();
        let mut out = Vec::<ReceiverMessage>::new();
        for byte in bytes {
            decoder.push(&[byte]);
            while let Some(message) = decoder.next_message().unwrap() {
                out.push(message);
            }
        }
        assert_eq!(out, messages);
    }

    #[test]
    fn hostile_frames_are_rejected() {
        assert_eq!(from_receiver(&[0, 0, 0, 0]), Err(FrameError::Empty));
        let too_large = (MAX_FRAME_BYTES as u32 + 1).to_be_bytes();
        assert_eq!(
            from_receiver(&too_large),
            Err(FrameError::TooLarge(MAX_FRAME_BYTES + 1))
        );
        for flags in [2, 0x81] {
            assert_eq!(
                from_receiver(&raw_frame(flags, b"{}")),
                Err(FrameError::Flags(flags))
            );
        }
        assert_eq!(
            from_receiver(&raw_frame(ZSTD, b"not zstd")),
            Err(FrameError::Compression)
        );
        for payload in [
            &b"not json"[..],
            // A message type without its fields.
            br#"{"type":"ack"}"#,
            // An unknown type, and one only the sender sends.
            br#"{"type":"later","x":[1]}"#,
            br#"{"type":"hashes","hashes":[]}"#,
            // Flags without a payload.
            b"",
        ] {
            assert!(
                matches!(
                    from_receiver(&raw_frame(RAW, payload)),
                    Err(FrameError::Json(_))
                ),
                "{payload:?}"
            );
        }
    }

    #[test]
    fn small_payloads_may_be_compressed_too() {
        let small = zstd::bulk::compress(br#"{"type":"done"}"#, 1).unwrap();
        assert_eq!(
            from_receiver(&raw_frame(ZSTD, &small)),
            Ok(vec![ReceiverMessage::Done])
        );
    }

    #[test]
    fn a_compression_bomb_is_capped() {
        let bomb = zstd::bulk::compress(&vec![b' '; MAX_MESSAGE_BYTES + 1], 1).unwrap();
        assert!(bomb.len() < MAX_FRAME_BYTES);
        assert_eq!(
            from_receiver(&raw_frame(ZSTD, &bomb)),
            Err(FrameError::MessageTooLarge)
        );
    }

    #[test]
    fn oversized_messages_are_not_encoded() {
        let huge = SenderMessage::Error(ErrorReport {
            code: ErrorCode::Internal,
            message: "x".repeat(MAX_MESSAGE_BYTES),
        });
        assert_eq!(encode(&huge), Err(FrameError::MessageTooLarge));
    }
}
