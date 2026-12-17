//! Pure-`std` cryptographic hashes, checksums, constant-time comparison,
//! OS-backed randomness, non-secret unique ids, and UUIDv7.
//!
//! Implements FIPS 180-4 SHA-256 and SHA-1, Castagnoli CRC32C (`0x82F63B78`),
//! constant-time byte slice equality, OS-only cryptographic random bytes
//! (`random_bytes`, `random_hex`), non-secret unique identifiers (`id_bytes`,
//! `id_hex`, `uuid_v7`), and lowercase hexadecimal encoding/decoding with zero
//! external dependencies and zero `unsafe` code.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[rustfmt::skip]
const SHA256_INIT: [u32; 8] = [
    0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
    0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
];

#[rustfmt::skip]
const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

macro_rules! r1 {
    ($a:ident,$b:ident,$c:ident,$d:ident,$e:ident,$f:ident,$g:ident,$h:ident,$kw:expr) => {{
        let s1 = $e.rotate_right(6) ^ $e.rotate_right(11) ^ $e.rotate_right(25);
        let ch = ($e & $f) ^ ((!$e) & $g);
        let t1 = $h.wrapping_add(s1).wrapping_add(ch).wrapping_add($kw);
        let s0 = $a.rotate_right(2) ^ $a.rotate_right(13) ^ $a.rotate_right(22);
        let maj = ($a & $b) ^ ($a & $c) ^ ($b & $c);
        $d = $d.wrapping_add(t1);
        $h = t1.wrapping_add(s0.wrapping_add(maj));
    }};
}

#[rustfmt::skip]
macro_rules! r8 {
    ($a:ident,$b:ident,$c:ident,$d:ident,$e:ident,$f:ident,$g:ident,$h:ident,$w:ident,$i:literal) => {{
        r1!($a,$b,$c,$d,$e,$f,$g,$h, SHA256_K[$i].wrapping_add($w[$i]));
        r1!($h,$a,$b,$c,$d,$e,$f,$g, SHA256_K[$i + 1].wrapping_add($w[$i + 1]));
        r1!($g,$h,$a,$b,$c,$d,$e,$f, SHA256_K[$i + 2].wrapping_add($w[$i + 2]));
        r1!($f,$g,$h,$a,$b,$c,$d,$e, SHA256_K[$i + 3].wrapping_add($w[$i + 3]));
        r1!($e,$f,$g,$h,$a,$b,$c,$d, SHA256_K[$i + 4].wrapping_add($w[$i + 4]));
        r1!($d,$e,$f,$g,$h,$a,$b,$c, SHA256_K[$i + 5].wrapping_add($w[$i + 5]));
        r1!($c,$d,$e,$f,$g,$h,$a,$b, SHA256_K[$i + 6].wrapping_add($w[$i + 6]));
        r1!($b,$c,$d,$e,$f,$g,$h,$a, SHA256_K[$i + 7].wrapping_add($w[$i + 7]));
    }};
}

#[inline(always)]
fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (dst, chunk) in w[..16].iter_mut().zip(block.chunks_exact(4)) {
        *dst = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    r8!(a, b, c, d, e, f, g, h, w, 0);
    r8!(a, b, c, d, e, f, g, h, w, 8);
    r8!(a, b, c, d, e, f, g, h, w, 16);
    r8!(a, b, c, d, e, f, g, h, w, 24);
    r8!(a, b, c, d, e, f, g, h, w, 32);
    r8!(a, b, c, d, e, f, g, h, w, 40);
    r8!(a, b, c, d, e, f, g, h, w, 48);
    r8!(a, b, c, d, e, f, g, h, w, 56);

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

fn sha256_compress_blocks(state: &mut [u32; 8], data: &[u8]) {
    let mut s = *state;
    for block in data.chunks_exact(64) {
        if let Ok(arr) = <&[u8; 64]>::try_from(block) {
            sha256_compress(&mut s, arr);
        }
    }
    *state = s;
}

#[inline]
fn sha256_state_to_bytes(state: [u32; 8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, &word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Debug, Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    /// Create a new SHA-256 hasher.
    pub fn new() -> Self {
        Self {
            state: SHA256_INIT,
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    /// Feed input bytes into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = data.len().min(need);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len < 64 {
                return;
            }
            let block = self.buf;
            sha256_compress(&mut self.state, &block);
            self.buf_len = 0;
        }

        let full_len = data.len() & !63;
        if full_len > 0 {
            sha256_compress_blocks(&mut self.state, &data[..full_len]);
        }

        let rest = &data[full_len..];
        if !rest.is_empty() {
            self.buf[..rest.len()].copy_from_slice(rest);
            self.buf_len = rest.len();
        }
    }

    /// Consume the hasher and return the 32-byte digest.
    pub fn finalize(mut self) -> [u8; 32] {
        let total_bits = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            sha256_compress(&mut self.state, &block);
            self.buf_len = 0;
        }

        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buf;
        sha256_compress(&mut self.state, &block);
        sha256_state_to_bytes(self.state)
    }

    /// Alias for [`Sha256::finalize`] (matches `sigillum_core::sha256::Sha256::finish`).
    pub fn finish(self) -> [u8; 32] {
        self.finalize()
    }

    /// Consume the hasher and return the 64-character lowercase hex digest.
    pub fn finalize_hex(self) -> String {
        hex_encode(&self.finalize())
    }
}

/// Compute one-shot SHA-256 digest without intermediate heap allocation.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_INIT;
    let full_len = data.len() & !63;
    if full_len > 0 {
        sha256_compress_blocks(&mut state, &data[..full_len]);
    }
    let rest = &data[full_len..];
    let mut buf = [0u8; 64];
    buf[..rest.len()].copy_from_slice(rest);
    buf[rest.len()] = 0x80;
    if rest.len() >= 56 {
        sha256_compress_blocks(&mut state, &buf);
        buf = [0u8; 64];
    }
    let total_bits = (data.len() as u64).wrapping_mul(8);
    buf[56..64].copy_from_slice(&total_bits.to_be_bytes());
    sha256_compress_blocks(&mut state, &buf);
    sha256_state_to_bytes(state)
}

/// Compute one-shot lowercase hex SHA-256 digest (64 hex chars).
pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

/// Compute the first `chars` lowercase hex characters of `sha256(data)` (clamped to 64).
pub fn sha256_hex_prefix(data: &[u8], chars: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256(data);
    let want = chars.min(64);
    let mut out = String::with_capacity(want);
    for b in digest {
        if out.len() >= want {
            break;
        }
        out.push(HEX[(b >> 4) as usize] as char);
        if out.len() >= want {
            break;
        }
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[rustfmt::skip]
const SHA1_INIT: [u32; 5] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];

/// Streaming FIPS 180-4 / RFC 3174 SHA-1 hasher (for compatibility fingerprints, not security).
#[derive(Debug, Clone)]
pub struct Sha1 {
    state: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Default for Sha1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha1 {
    /// Create a new SHA-1 hasher.
    pub fn new() -> Self {
        Self {
            state: SHA1_INIT,
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    /// Feed input bytes into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = data.len().min(need);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }

        let mut chunks = data.chunks_exact(64);
        for block in &mut chunks {
            if let Ok(arr) = <&[u8; 64]>::try_from(block) {
                self.compress(arr);
            }
        }

        let rest = chunks.remainder();
        if !rest.is_empty() {
            self.buf[..rest.len()].copy_from_slice(rest);
            self.buf_len = rest.len();
        }
    }

    /// Consume the hasher and return the 20-byte digest.
    pub fn finalize(mut self) -> [u8; 20] {
        let total_bits = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }

        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 20];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc_u32),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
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

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
    }
}

/// Compute one-shot lowercase hex SHA-1 digest.
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(data);
    hex_encode(&h.finalize())
}

const CRC32C_POLY: u32 = 0x82f6_3b78;

const fn build_crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ CRC32C_POLY;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32C_TABLE: [u32; 256] = build_crc32c_table();

/// Update a running Castagnoli CRC32C checksum (pass `0` for initial chunk).
pub fn crc32c_update(crc: u32, data: &[u8]) -> u32 {
    let mut state = !crc;
    for &byte in data {
        let idx = ((state ^ u32::from(byte)) & 0xff) as usize;
        state = (state >> 8) ^ CRC32C_TABLE[idx];
    }
    !state
}

/// Compute one-shot Castagnoli CRC32C (`0x82F63B78`) checksum.
pub fn crc32c(data: &[u8]) -> u32 {
    crc32c_update(0, data)
}

/// Constant-time byte-slice equality check (no early exit on mismatched bytes).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= std::hint::black_box(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generate `len` bytes that are unique, not secret: for ids and temporary names.
///
/// Mixes a process-local counter, PID, system clock, monotonic instant, and
/// `std::collections::hash_map::RandomState` through SHA-256. Works on every
/// platform without external crates or `unsafe`, and must NOT be used for keys,
/// passwords, or authentication secrets (use [`random_bytes`] for those).
pub fn id_bytes(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut block_idx: u64 = 0;
    while out.len() < len {
        let mut hasher = Sha256::new();
        let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        hasher.update(&seq.to_le_bytes());
        hasher.update(&block_idx.to_le_bytes());
        hasher.update(&std::process::id().to_le_bytes());
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.update(&now_ns.to_le_bytes());
        for salt in 0u64..4 {
            let rs = RandomState::new();
            let mut sh = rs.build_hasher();
            sh.write_u64(seq ^ salt ^ block_idx);
            let instant_hash = format!("{:?}", Instant::now());
            sh.write(instant_hash.as_bytes());
            hasher.update(&sh.finish().to_le_bytes());
        }
        let digest = hasher.finalize();
        let remaining = len - out.len();
        let take = remaining.min(digest.len());
        out.extend_from_slice(&digest[..take]);
        block_idx = block_idx.wrapping_add(1);
    }
    out
}

/// Generate `bytes` non-secret unique bytes encoded as lowercase hex (`2 * bytes` chars).
///
/// Backed by [`id_bytes`]: unique, not secret — for ids and temporary names.
pub fn id_hex(bytes: usize) -> String {
    hex_encode(&id_bytes(bytes))
}

/// Generate `len` cryptographic random bytes from the operating system's generator only.
///
/// Reads `/dev/urandom` on Unix targets. On platforms where Rust `std` exposes no
/// operating system cryptographic random source without `unsafe` FFI (such as Windows),
/// returns an `io::ErrorKind::Unsupported` error instead of silently falling back to a
/// non-secret generator. For ids and temporary names, call [`id_bytes`].
pub fn random_bytes(len: usize) -> Result<Vec<u8>, io::Error> {
    #[cfg(unix)]
    {
        if len == 0 {
            return Ok(Vec::new());
        }
        use std::fs::File;
        use std::io::Read;
        let mut f = File::open("/dev/urandom")?;
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf)?;
        Ok(buf)
    }
    #[cfg(not(unix))]
    {
        let _ = len;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no operating system cryptographic random source is available through std on this platform; use id_bytes for non-secret ids and temporary names",
        ))
    }
}

/// Generate `bytes` OS cryptographic random bytes as lowercase hex (`2 * bytes` chars).
///
/// Backed strictly by [`random_bytes`]: returns an error on platforms without an OS
/// source in `std` (such as Windows) rather than falling back to [`id_bytes`].
/// For ids and temporary names, call [`id_hex`].
pub fn random_hex(bytes: usize) -> Result<String, io::Error> {
    Ok(hex_encode(&random_bytes(bytes)?))
}

static UUID_V7_STATE: AtomicU64 = AtomicU64::new(0);

/// Generate a monotonically increasing RFC 9562 UUIDv7 string.
///
/// Backed by [`id_bytes`]: unique and time-ordered, not secret — for record ids
/// and temporary names.
pub fn uuid_v7() -> String {
    let rand_raw = id_bytes(10);
    let rand_a_init = ((u16::from(rand_raw[0]) << 8) | u16::from(rand_raw[1])) & 0x07ff;

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
        & 0x0000_ffff_ffff_ffff;

    let packed = loop {
        let prev = UUID_V7_STATE.load(Ordering::Relaxed);
        let prev_ms = prev >> 12;
        let next = if now_ms > prev_ms {
            (now_ms << 12) | u64::from(rand_a_init)
        } else {
            prev.wrapping_add(1)
        };
        if UUID_V7_STATE
            .compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            break next;
        }
    };

    let final_ms = packed >> 12;
    let rand_a = (packed & 0x0fff) as u16;
    let ms_bytes = final_ms.to_be_bytes();

    let mut bytes = [0u8; 16];
    bytes[0..6].copy_from_slice(&ms_bytes[2..8]);
    bytes[6] = 0x70 | ((rand_a >> 8) as u8 & 0x0f);
    bytes[7] = (rand_a & 0xff) as u8;
    bytes[8] = 0x80 | (rand_raw[2] & 0x3f);
    bytes[9..16].copy_from_slice(&rand_raw[3..10]);

    let hex = hex_encode(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Encode bytes into a lowercase hexadecimal string.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decode a hexadecimal string (uppercase or lowercase) into bytes.
pub fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
