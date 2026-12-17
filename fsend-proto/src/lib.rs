pub mod code;
pub mod pairing;
pub mod peer;
pub mod relay;
pub mod stats;

#[cfg(test)]
mod testing {
    use std::iter;

    use serde::{Deserialize, Serialize};

    const NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

    /// `message` serializes to exactly `json` and parses back.
    pub fn pinned<T>(message: T, json: &str)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        assert_eq!(serde_json::to_string(&message).unwrap(), json);
        assert_eq!(serde_json::from_str::<T>(json).unwrap(), message);
    }

    /// `u32 BE length | flags | payload`, built apart from the encoders.
    pub fn raw_frame(flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
        frame.push(flags);
        frame.extend_from_slice(payload);

        frame
    }

    /// `len` xorshift bytes, the same on every call, which do not compress.
    pub fn noise(len: usize) -> Vec<u8> {
        let mut state = NOISE_SEED;
        iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        })
        .flatten()
        .take(len)
        .collect()
    }
}
