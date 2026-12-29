use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};

/// Deterministic, cross-platform, bit-reproducible PRNG backed by ChaCha8.
#[derive(Debug, Clone)]
pub struct WorldRng {
    seed: u64,
    inner: ChaCha8Rng,
    words: u64,
}

impl WorldRng {
    pub fn new(seed: u64) -> Self {
        let bytes = expand_seed_u64(seed);
        Self {
            seed,
            inner: ChaCha8Rng::from_seed(bytes),
            words: 0,
        }
    }

    /// Number of 32-bit words consumed from the ChaCha stream.
    pub fn word_pos(&self) -> u64 {
        self.words
    }

    /// Restore a generator at a previously saved stream position.
    pub fn restore(seed: u64, words: u64) -> Self {
        let mut rng = Self::new(seed);
        rng.inner.set_word_pos(u128::from(words));
        rng.words = words;
        rng
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn next_u64(&mut self) -> u64 {
        self.words += 2;
        self.inner.next_u64()
    }

    /// Uniformly distributed `f32` in `[0.0, 1.0)` using 24-bit mantissa precision.
    pub fn next_f32(&mut self) -> f32 {
        self.words += 1;
        let bits = self.inner.next_u32() >> 8;
        (bits as f32) * (1.0_f32 / ((1u32 << 24) as f32))
    }

    /// Uniformly distributed `f32` in `[min, max)`. If `min >= max`, returns `min`.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        if !matches!(min.partial_cmp(&max), Some(std::cmp::Ordering::Less)) {
            return min;
        }
        min + (max - min) * self.next_f32()
    }

    /// Derive an independent deterministic RNG stream from this RNG's seed and a domain label.
    pub fn fork(&self, label: &str) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ self.seed;
        for byte in label.as_bytes() {
            h ^= u64::from(*byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self::new(splitmix64(h))
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn expand_seed_u64(seed: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut state = seed;
    let (chunks, _) = out.as_chunks_mut::<8>();
    for chunk in chunks {
        state = splitmix64(state);
        *chunk = state.to_le_bytes();
    }
    out
}
