//! ChaCha20-Poly1305 AEAD (RFC 8439) и HChaCha20 без внешних зависимостей (Этап 16).
//!
//! Реализация прямолинейная и читаемая (без SIMD), сверяется с тест-векторами RFC 8439
//! и draft-irtf-cfrg-xchacha. Сравнение тегов — за постоянное время.

/// Ключ 256 бит.
pub type Key = [u8; 32];
/// Тег Poly1305.
pub type Tag = [u8; 16];

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn rounds(s: &mut [u32; 16]) {
    for _ in 0..10 {
        quarter(s, 0, 4, 8, 12);
        quarter(s, 1, 5, 9, 13);
        quarter(s, 2, 6, 10, 14);
        quarter(s, 3, 7, 11, 15);
        quarter(s, 0, 5, 10, 15);
        quarter(s, 1, 6, 11, 12);
        quarter(s, 2, 7, 8, 13);
        quarter(s, 3, 4, 9, 14);
    }
}

fn le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn init(key: &Key, words: [u32; 4]) -> [u32; 16] {
    let mut s = [0u32; 16];
    s[0] = 0x6170_7865;
    s[1] = 0x3320_646e;
    s[2] = 0x7962_2d32;
    s[3] = 0x6b20_6574;
    for i in 0..8 {
        s[4 + i] = le(&key[4 * i..]);
    }
    s[12..16].copy_from_slice(&words);
    s
}

/// Блок ChaCha20 (RFC 8439 §2.3).
pub fn chacha20_block(key: &Key, counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let input = init(key, [counter, le(&nonce[0..]), le(&nonce[4..]), le(&nonce[8..])]);
    let mut s = input;
    rounds(&mut s);
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&s[i].wrapping_add(input[i]).to_le_bytes());
    }
    out
}

/// Шифрование/расшифрование потоком ChaCha20 начиная с блока counter (§2.4).
pub fn chacha20_xor(key: &Key, counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    for (k, chunk) in data.chunks_mut(64).enumerate() {
        let ks = chacha20_block(key, counter.wrapping_add(k as u32), nonce);
        for (b, x) in chunk.iter_mut().zip(ks) {
            *b ^= x;
        }
    }
}

/// HChaCha20: вывод подключа из ключа и 16-байтного nonce (для KDF сеанса).
pub fn hchacha20(key: &Key, nonce: &[u8; 16]) -> Key {
    let mut s = init(key, [le(&nonce[0..]), le(&nonce[4..]), le(&nonce[8..]), le(&nonce[12..])]);
    rounds(&mut s);
    let mut out = [0u8; 32];
    for (i, w) in [s[0], s[1], s[2], s[3], s[12], s[13], s[14], s[15]].iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    out
}

/// Poly1305 (§2.5), 26-битные конечности.
pub fn poly1305(key: &Key, msg: &[u8]) -> Tag {
    let r0 = le(&key[0..]) & 0x03ff_ffff;
    let r1 = (le(&key[3..]) >> 2) & 0x03ff_ff03;
    let r2 = (le(&key[6..]) >> 4) & 0x03ff_c0ff;
    let r3 = (le(&key[9..]) >> 6) & 0x03f0_3fff;
    let r4 = (le(&key[12..]) >> 8) & 0x000f_ffff;
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u32, 0u32, 0u32, 0u32, 0u32);
    for chunk in msg.chunks(16) {
        let mut b = [0u8; 17];
        b[..chunk.len()].copy_from_slice(chunk);
        b[chunk.len()] = 1;
        h0 = h0.wrapping_add(le(&b[0..]) & 0x03ff_ffff);
        h1 = h1.wrapping_add((le(&b[3..]) >> 2) & 0x03ff_ffff);
        h2 = h2.wrapping_add((le(&b[6..]) >> 4) & 0x03ff_ffff);
        h3 = h3.wrapping_add((le(&b[9..]) >> 6) & 0x03ff_ffff);
        h4 = h4.wrapping_add((le(&b[12..]) >> 8) | (u32::from(b[16]) << 24));
        let m = |a: u32, b: u32| u64::from(a) * u64::from(b);
        let d0 = m(h0, r0) + m(h1, s4) + m(h2, s3) + m(h3, s2) + m(h4, s1);
        let mut d1 = m(h0, r1) + m(h1, r0) + m(h2, s4) + m(h3, s3) + m(h4, s2);
        let mut d2 = m(h0, r2) + m(h1, r1) + m(h2, r0) + m(h3, s4) + m(h4, s3);
        let mut d3 = m(h0, r3) + m(h1, r2) + m(h2, r1) + m(h3, r0) + m(h4, s4);
        let mut d4 = m(h0, r4) + m(h1, r3) + m(h2, r2) + m(h3, r1) + m(h4, r0);
        let mut c = (d0 >> 26) as u32;
        h0 = (d0 as u32) & 0x03ff_ffff;
        d1 += u64::from(c);
        c = (d1 >> 26) as u32;
        h1 = (d1 as u32) & 0x03ff_ffff;
        d2 += u64::from(c);
        c = (d2 >> 26) as u32;
        h2 = (d2 as u32) & 0x03ff_ffff;
        d3 += u64::from(c);
        c = (d3 >> 26) as u32;
        h3 = (d3 as u32) & 0x03ff_ffff;
        d4 += u64::from(c);
        c = (d4 >> 26) as u32;
        h4 = (d4 as u32) & 0x03ff_ffff;
        h0 = h0.wrapping_add(c * 5);
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 = h1.wrapping_add(c);
    }
    // Полная редукция по модулю 2^130 − 5.
    let mut c = h1 >> 26;
    h1 &= 0x03ff_ffff;
    h2 = h2.wrapping_add(c);
    c = h2 >> 26;
    h2 &= 0x03ff_ffff;
    h3 = h3.wrapping_add(c);
    c = h3 >> 26;
    h3 &= 0x03ff_ffff;
    h4 = h4.wrapping_add(c);
    c = h4 >> 26;
    h4 &= 0x03ff_ffff;
    h0 = h0.wrapping_add(c * 5);
    c = h0 >> 26;
    h0 &= 0x03ff_ffff;
    h1 = h1.wrapping_add(c);
    let mut g0 = h0.wrapping_add(5);
    c = g0 >> 26;
    g0 &= 0x03ff_ffff;
    let mut g1 = h1.wrapping_add(c);
    c = g1 >> 26;
    g1 &= 0x03ff_ffff;
    let mut g2 = h2.wrapping_add(c);
    c = g2 >> 26;
    g2 &= 0x03ff_ffff;
    let mut g3 = h3.wrapping_add(c);
    c = g3 >> 26;
    g3 &= 0x03ff_ffff;
    let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);
    let mask = (g4 >> 31).wrapping_sub(1);
    g0 &= mask;
    g1 &= mask;
    g2 &= mask;
    g3 &= mask;
    let g4 = g4 & mask;
    let nm = !mask;
    h0 = (h0 & nm) | g0;
    h1 = (h1 & nm) | g1;
    h2 = (h2 & nm) | g2;
    h3 = (h3 & nm) | g3;
    h4 = (h4 & nm) | g4;
    let h0 = h0 | (h1 << 26);
    let h1 = (h1 >> 6) | (h2 << 20);
    let h2 = (h2 >> 12) | (h3 << 14);
    let h3 = (h3 >> 18) | (h4 << 8);
    let mut f = u64::from(h0) + u64::from(le(&key[16..]));
    let o0 = f as u32;
    f = u64::from(h1) + u64::from(le(&key[20..])) + (f >> 32);
    let o1 = f as u32;
    f = u64::from(h2) + u64::from(le(&key[24..])) + (f >> 32);
    let o2 = f as u32;
    f = u64::from(h3) + u64::from(le(&key[28..])) + (f >> 32);
    let o3 = f as u32;
    let mut tag = [0u8; 16];
    for (i, w) in [o0, o1, o2, o3].iter().enumerate() {
        tag[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    tag
}

fn aead_tag(key: &Key, nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> Tag {
    let block = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block[..32]);
    let pad = |v: &mut Vec<u8>| {
        while !v.len().is_multiple_of(16) {
            v.push(0);
        }
    };
    let mut mac = Vec::with_capacity(aad.len() + ct.len() + 48);
    mac.extend_from_slice(aad);
    pad(&mut mac);
    mac.extend_from_slice(ct);
    pad(&mut mac);
    mac.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305(&otk, &mac)
}

/// Зашифровать и аутентифицировать (§2.8). Возвращает шифртекст || тег.
pub fn seal(key: &Key, nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let mut out = plaintext.to_vec();
    chacha20_xor(key, 1, nonce, &mut out);
    let tag = aead_tag(key, nonce, aad, &out);
    out.extend_from_slice(&tag);
    out
}

/// Сравнение за постоянное время.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    d == 0
}

/// Проверить тег и расшифровать. None — подделка или повреждение.
pub fn open(key: &Key, nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < 16 {
        return None;
    }
    let (ct, tag) = sealed.split_at(sealed.len() - 16);
    if !ct_eq(&aead_tag(key, nonce, aad, ct), tag) {
        return None;
    }
    let mut out = ct.to_vec();
    chacha20_xor(key, 1, nonce, &mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or(0)).collect()
    }

    fn arr<const N: usize>(v: &[u8]) -> [u8; N] {
        let mut a = [0u8; N];
        a.copy_from_slice(v);
        a
    }

    #[test]
    fn rfc8439_chacha20_block() {
        let key: Key = arr(&hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"));
        let nonce: [u8; 12] = arr(&hex("000000090000004a00000000"));
        let b = chacha20_block(&key, 1, &nonce);
        assert_eq!(&b[..16], &hex("10f1e7e4d13b5915500fdd1fa32071c4")[..]);
    }

    #[test]
    fn rfc8439_poly1305() {
        let key: Key = arr(&hex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b"));
        let tag = poly1305(&key, b"Cryptographic Forum Research Group");
        assert_eq!(tag.to_vec(), hex("a8061dc1305136c6c22b8baf0c0127a9"));
    }

    #[test]
    fn rfc8439_aead() {
        let key: Key = arr(&hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f"));
        let nonce: [u8; 12] = arr(&hex("070000004041424344454647"));
        let aad = hex("50515253c0c1c2c3c4c5c6c7");
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let sealed = seal(&key, &nonce, &aad, pt);
        assert_eq!(&sealed[..16], &hex("d31a8d34648e60db7b86afbc53ef7ec2")[..]);
        assert_eq!(&sealed[sealed.len() - 16..], &hex("1ae10b594f09e26a7e902ecbd0600691")[..]);
        assert_eq!(open(&key, &nonce, &aad, &sealed).as_deref(), Some(&pt[..]));
        let mut bad = sealed.clone();
        bad[3] ^= 1;
        assert!(open(&key, &nonce, &aad, &bad).is_none());
    }

    #[test]
    fn xchacha_hchacha20() {
        let key: Key = arr(&hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"));
        let nonce: [u8; 16] = arr(&hex("000000090000004a0000000031415927"));
        assert_eq!(
            hchacha20(&key, &nonce).to_vec(),
            hex("82413b4227b27bfed30e42508a877d73a0f9e4d58a74a853c12ec41326d3ecdc")
        );
    }
}
