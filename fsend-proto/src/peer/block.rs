use thiserror::Error;
use zstd::bulk::Decompressor;

use super::frame::{self, Deframer, FrameError, RAW, ZSTD};
use super::limits::MAX_BLOCK_BYTES;

/// Ahead of a compressed payload: the `u32 BE` count of file bytes in it.
const RAW_LEN_BYTES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a block holds 1 to {MAX_BLOCK_BYTES} bytes")]
pub struct BlockSizeError;

/// 1 to [`MAX_BLOCK_BYTES`] file bytes, framed like a control message.
/// Compressed if `compress` and that helps.
pub fn try_encode(data: &[u8], compress: bool) -> Result<Vec<u8>, BlockSizeError> {
    if !(1..=MAX_BLOCK_BYTES).contains(&data.len()) {
        return Err(BlockSizeError);
    }

    Ok(if compress {
        frame::compact(&(data.len() as u32).to_be_bytes(), data)
    } else {
        frame::frame(RAW, &[data])
    })
}

/// [`try_encode`] for data known to fit.
///
/// # PANICS: if `data` is empty or over [`MAX_BLOCK_BYTES`].
pub fn encode(data: &[u8], compress: bool) -> Vec<u8> {
    try_encode(data, compress).unwrap_or_else(|error| panic!("{error}"))
}

/// Reassembles the file bytes of blocks from data stream bytes split anywhere.
pub struct BlockDecoder {
    deframer: Deframer,
    decompressor: Option<Decompressor<'static>>,
}

impl Default for BlockDecoder {
    fn default() -> Self {
        Self {
            // A compressed payload is smaller than the bytes it holds.
            deframer: Deframer::new(MAX_BLOCK_BYTES + 1),
            decompressor: None,
        }
    }
}

impl BlockDecoder {
    pub fn push(&mut self, data: &[u8]) {
        self.deframer.push(data);
    }

    /// Whether no partial block is buffered.
    pub fn is_empty(&self) -> bool {
        self.deframer.is_empty()
    }

    /// The file bytes of the first buffered block, in proportion to how much of it arrived.
    pub fn partial(&self) -> u64 {
        let Some((len, arrived)) = self.deframer.first() else {
            return 0;
        };
        let raw = match arrived {
            [ZSTD, raw_len @ ..] => match raw_len.first_chunk::<RAW_LEN_BYTES>() {
                Some(raw_len) => u32::from_be_bytes(*raw_len) as usize,
                None => return 0,
            },
            _ => len.saturating_sub(1),
        };
        let raw = raw.min(MAX_BLOCK_BYTES) as u64;

        raw * arrived.len() as u64 / len.max(1) as u64
    }

    /// The file bytes of the next complete block. After an error the stream is unusable.
    pub fn next_block(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        let Some((flags, payload)) = self.deframer.next()? else {
            return Ok(None);
        };
        let data = match flags {
            RAW => payload,
            ZSTD => {
                let (raw_len, compressed) = payload
                    .split_first_chunk::<RAW_LEN_BYTES>()
                    .ok_or(FrameError::Compression)?;
                let raw_len = u32::from_be_bytes(*raw_len) as usize;
                if raw_len > MAX_BLOCK_BYTES {
                    return Err(FrameError::TooLarge(raw_len));
                }

                let data = self.decompress(compressed, raw_len)?;
                if data.len() != raw_len {
                    return Err(FrameError::Compression);
                }

                data
            }
            other => return Err(FrameError::Flags(other)),
        };
        if data.is_empty() {
            return Err(FrameError::Empty);
        }

        Ok(Some(data))
    }

    /// Fails on more than `capacity` bytes, whatever the payload claims.
    fn decompress(&mut self, payload: &[u8], capacity: usize) -> Result<Vec<u8>, FrameError> {
        let decompressor = match &mut self.decompressor {
            Some(decompressor) => decompressor,
            slot => slot.insert(Decompressor::new().map_err(|_| FrameError::Compression)?),
        };

        decompressor
            .decompress(payload, capacity)
            .map_err(|_| FrameError::Compression)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::frame::HEADER_BYTES;
    use crate::testing::{noise, raw_frame};

    fn decode_all(bytes: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        let mut decoder = BlockDecoder::default();
        decoder.push(bytes);
        let mut out = Vec::new();
        while let Some(block) = decoder.next_block()? {
            out.push(block);
        }

        assert!(decoder.is_empty());

        Ok(out)
    }

    #[test]
    fn blocks_are_compressed_exactly_when_that_saves_bytes() {
        // Noise after a run of zeros, so compression saves anything from nothing to a few bytes.
        let mut outcomes = [false; 2];
        for zeros in 0..64 {
            let mut data = vec![0; zeros];
            data.extend(noise(1000));
            let compressed = zstd::bulk::compress(&data, 1).unwrap();
            let helps = RAW_LEN_BYTES + compressed.len() < data.len();
            let block = encode(&data, true);
            assert_eq!(block[HEADER_BYTES] == ZSTD, helps, "{zeros} zeros");
            assert_eq!(decode_all(&block).unwrap(), [data]);
            outcomes[usize::from(helps)] = true;
        }

        assert_eq!(outcomes, [true; 2], "both sides of the boundary");
    }

    #[test]
    fn compressible_blocks_shrink_and_noise_goes_raw() {
        let text = b"fsend ".repeat(MAX_BLOCK_BYTES / 6);
        let packed = encode(&text, true);
        assert_eq!(packed[HEADER_BYTES], ZSTD);
        assert_eq!(
            packed[HEADER_BYTES + 1..][..RAW_LEN_BYTES],
            (text.len() as u32).to_be_bytes()
        );
        assert!(packed.len() < text.len() / 10);

        let random = noise(MAX_BLOCK_BYTES);
        let stored = encode(&random, true);
        assert_eq!(stored, raw_frame(RAW, &random));
        assert_eq!(encode(&text, false), raw_frame(RAW, &text));

        assert_eq!(
            decode_all(&[packed, stored].concat()),
            Ok(vec![text, random])
        );
    }

    #[test]
    fn blocks_split_anywhere_reassemble() {
        let blocks = [b"abc".repeat(1000), noise(5000), vec![7]];
        let bytes: Vec<u8> = blocks.iter().flat_map(|b| encode(b, true)).collect();
        let mut decoder = BlockDecoder::default();
        let mut out = Vec::new();
        for chunk in bytes.chunks(333) {
            decoder.push(chunk);
            while let Some(block) = decoder.next_block().unwrap() {
                out.push(block);
            }
        }

        assert_eq!(out, blocks);
        assert!(decoder.is_empty());
    }

    #[test]
    fn a_partial_block_counts_in_proportion() {
        for (data, flags) in [(b"fsend ".repeat(100_000), ZSTD), (noise(600_000), RAW)] {
            let block = encode(&data, true);
            assert_eq!(block[HEADER_BYTES], flags);
            let raw = data.len() as u64;
            let mut decoder = BlockDecoder::default();
            assert_eq!(decoder.partial(), 0);

            let half = block.len() / 2;
            decoder.push(&block[..half]);
            let expected = raw * (half - HEADER_BYTES) as u64 / (block.len() - HEADER_BYTES) as u64;
            assert_eq!(decoder.partial(), expected);
            decoder.push(&block[half..]);
            assert_eq!(decoder.partial(), raw);
            assert!(decoder.next_block().unwrap().is_some());
            assert_eq!(decoder.partial(), 0);
        }
    }

    #[test]
    fn blocks_of_no_bytes_or_too_many_are_refused() {
        assert_eq!(try_encode(&[], true), Err(BlockSizeError));
        assert_eq!(
            try_encode(&vec![0; MAX_BLOCK_BYTES + 1], false),
            Err(BlockSizeError)
        );
    }

    #[test]
    fn hostile_blocks_are_rejected() {
        assert_eq!(decode_all(&raw_frame(RAW, b"")), Err(FrameError::Empty));
        assert_eq!(decode_all(&raw_frame(2, b"x")), Err(FrameError::Flags(2)));
        assert_eq!(
            decode_all(&raw_frame(ZSTD, b"\0\0\0\x08not zstd")),
            Err(FrameError::Compression)
        );
        let too_large = (MAX_BLOCK_BYTES as u32 + 2).to_be_bytes();
        assert_eq!(
            decode_all(&too_large),
            Err(FrameError::TooLarge(MAX_BLOCK_BYTES + 2))
        );

        let compressed = |raw_len: u32, data: &[u8]| {
            let mut payload = raw_len.to_be_bytes().to_vec();
            payload.extend(zstd::bulk::compress(data, 1).unwrap());
            raw_frame(ZSTD, &payload)
        };
        // More than it says once decompressed, less, or more than a block may hold.
        let zeros = vec![0; 1000];
        assert_eq!(
            decode_all(&compressed(999, &zeros)),
            Err(FrameError::Compression)
        );
        assert_eq!(
            decode_all(&compressed(1001, &zeros)),
            Err(FrameError::Compression)
        );
        let bomb = vec![0; MAX_BLOCK_BYTES + 1];
        assert_eq!(
            decode_all(&compressed(bomb.len() as u32, &bomb)),
            Err(FrameError::TooLarge(MAX_BLOCK_BYTES + 1))
        );
        // Too short for the length of its file bytes.
        assert_eq!(
            decode_all(&raw_frame(ZSTD, &[0, 0])),
            Err(FrameError::Compression)
        );
    }
}

#[cfg(test)]
mod speed {
    use std::time::Instant;

    use super::*;
    use crate::testing::noise;

    const MIB: f64 = 1024.0 * 1024.0;
    const SAMPLE_BYTES: usize = 256 << 20;
    /// On one core, more than browsers send over WebRTC. The CLI compresses
    /// on four, which beats iroh on a 2.5 Gbit/s link.
    const MIN_MIB_PER_SEC: f64 = 150.0;
    const TEXT_SEED: u32 = 0x2545_F491;
    const WORDS: &str = "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore magna aliqua enim ad minim veniam quis nostrud exercitation ullamco laboris nisi aliquip ex ea commodo consequat duis aute irure in reprehenderit voluptate velit esse cillum fugiat nulla pariatur excepteur sint occaecat cupidatat non proident sunt culpa qui officia deserunt mollit anim id est laborum";

    /// Lorem ipsum in random order, which zstd shrinks a few times.
    fn text(len: usize) -> Vec<u8> {
        let words: Vec<_> = WORDS.split(' ').collect();
        let mut state = TEXT_SEED;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            out.extend_from_slice(words[state as usize % words.len()].as_bytes());
            out.push(b' ');
        }

        out.truncate(len);

        out
    }

    /// MiB/s of encoding, then of decoding, `data` a block at a time, and the compression ratio.
    fn rates(data: &[u8]) -> (f64, f64, f64) {
        let start = Instant::now();
        let blocks: Vec<_> = data
            .chunks(MAX_BLOCK_BYTES)
            .map(|block| encode(block, true))
            .collect();

        let encode_rate = data.len() as f64 / MIB / start.elapsed().as_secs_f64();
        let wire: usize = blocks.iter().map(Vec::len).sum();

        let start = Instant::now();
        let mut decoder = BlockDecoder::default();
        let mut out = 0;
        for block in &blocks {
            decoder.push(block);
            out += decoder.next_block().unwrap().unwrap().len();
        }

        let decode_rate = data.len() as f64 / MIB / start.elapsed().as_secs_f64();
        assert_eq!(out, data.len());

        (encode_rate, decode_rate, data.len() as f64 / wire as f64)
    }

    #[test]
    #[ignore = "timing: cargo test --release -p fsend-proto -- --ignored"]
    fn compression_keeps_up_with_fast_links() {
        for (name, data) in [("text", text(SAMPLE_BYTES)), ("noise", noise(SAMPLE_BYTES))] {
            let (encode, decode, ratio) = rates(&data);
            println!(
                "{name}: encode {encode:.0} MiB/s, decode {decode:.0} MiB/s, ratio {ratio:.2}"
            );
            assert!(
                encode >= MIN_MIB_PER_SEC,
                "{name}: encode {encode:.0} MiB/s"
            );
            assert!(
                decode >= MIN_MIB_PER_SEC,
                "{name}: decode {decode:.0} MiB/s"
            );
        }
    }
}
