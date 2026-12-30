//! Сжатие страниц геометрии GVGZ (Этап 16).
//!
//! Формат: `GVGZ` | u32 длина исходной страницы | u8 шаг перестановки | поток LZ.
//! 1. Байты исходной страницы GVGP переставляются по плоскостям (шаг 4): старшие байты
//!    float (знак/экспонента) оказываются рядом и хорошо сжимаются.
//! 2. Плоскости кодируются дельтой по байтам (`b[i] - b[i-1]`).
//! 3. Поток сжимается простым LZ77 в стиле LZ4 (токен 4+4 бита, смещение u16).
//!
//! Без внешних зависимостей, детерминированно; распакованная страница побитно равна
//! исходной, её FNV-хэш проверяет обычный `decode_page`.

pub const GVGZ_MAGIC: [u8; 4] = *b"GVGZ";
const STRIDE: u8 = 4;
const MIN_MATCH: usize = 4;
const HASH_BITS: u32 = 14;
const MAX_OFFSET: usize = 65_535;

pub fn is_compressed(bytes: &[u8]) -> bool {
    bytes.len() >= 9 && bytes[..4] == GVGZ_MAGIC
}

fn shuffle(raw: &[u8], stride: usize) -> Vec<u8> {
    let n = raw.len() / stride;
    let mut out = Vec::with_capacity(raw.len());
    for k in 0..stride {
        for i in 0..n {
            out.push(raw[i * stride + k]);
        }
    }
    out.extend_from_slice(&raw[n * stride..]);
    out
}

fn unshuffle(sh: &[u8], stride: usize) -> Vec<u8> {
    let n = sh.len() / stride;
    let mut out = vec![0u8; sh.len()];
    for k in 0..stride {
        for i in 0..n {
            out[i * stride + k] = sh[k * n + i];
        }
    }
    out[n * stride..].copy_from_slice(&sh[n * stride..]);
    out
}

fn put_len(out: &mut Vec<u8>, mut v: usize) {
    while v >= 255 {
        out.push(255);
        v -= 255;
    }
    out.push(v as u8);
}

fn hash4(b: &[u8]) -> usize {
    let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    (v.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize
}

fn emit(out: &mut Vec<u8>, lit: &[u8], m: Option<(usize, usize)>) {
    let ll = lit.len();
    let ml = m.map_or(0, |(_, l)| l - MIN_MATCH);
    out.push(((ll.min(15) as u8) << 4) | ml.min(15) as u8);
    if ll >= 15 {
        put_len(out, ll - 15);
    }
    out.extend_from_slice(lit);
    if let Some((off, _)) = m {
        out.extend_from_slice(&(off as u16).to_le_bytes());
        if ml >= 15 {
            put_len(out, ml - 15);
        }
    }
}

/// LZ77 в стиле LZ4. Последняя последовательность — только литералы.
pub fn lz_compress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 2 + 16);
    let mut table = vec![u32::MAX; 1 << HASH_BITS];
    let mut anchor = 0;
    let mut i = 0;
    while i + MIN_MATCH <= src.len() {
        let h = hash4(&src[i..]);
        let cand = table[h];
        table[h] = i as u32;
        if cand != u32::MAX {
            let c = cand as usize;
            if i - c <= MAX_OFFSET && src[c..c + MIN_MATCH] == src[i..i + MIN_MATCH] {
                let mut len = MIN_MATCH;
                while i + len < src.len() && src[c + len] == src[i + len] {
                    len += 1;
                }
                emit(&mut out, &src[anchor..i], Some((i - c, len)));
                // Обновить хэши внутри совпадения (кроме последних байтов).
                let end = i + len;
                let mut k = i + 1;
                while k < end && k + MIN_MATCH <= src.len() {
                    table[hash4(&src[k..])] = k as u32;
                    k += 1;
                }
                i = end;
                anchor = i;
                continue;
            }
        }
        i += 1;
    }
    emit(&mut out, &src[anchor..], None);
    out
}

fn read_len(src: &[u8], at: &mut usize, base: usize) -> Result<usize, String> {
    let mut v = base;
    if base == 15 {
        loop {
            let b = *src.get(*at).ok_or("обрезанная длина LZ")?;
            *at += 1;
            v += usize::from(b);
            if b != 255 {
                break;
            }
        }
    }
    Ok(v)
}

pub fn lz_decompress(src: &[u8], raw_len: usize) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::with_capacity(raw_len);
    let mut at = 0;
    while at < src.len() {
        let token = src[at];
        at += 1;
        let ll = read_len(src, &mut at, usize::from(token >> 4))?;
        let lit = src.get(at..at + ll).ok_or("обрезанные литералы LZ")?;
        out.extend_from_slice(lit);
        at += ll;
        if at >= src.len() {
            break;
        }
        let off = usize::from(u16::from_le_bytes([
            *src.get(at).ok_or("обрезанное смещение")?,
            *src.get(at + 1).ok_or("обрезанное смещение")?,
        ]));
        at += 2;
        let ml = read_len(src, &mut at, usize::from(token & 15))? + MIN_MATCH;
        if off == 0 || off > out.len() || out.len() + ml > raw_len {
            return Err("некорректное совпадение LZ".into());
        }
        let start = out.len() - off;
        for k in 0..ml {
            let b = out[start + k];
            out.push(b);
        }
    }
    if out.len() != raw_len {
        return Err(format!("длина распаковки {} ≠ {raw_len}", out.len()));
    }
    Ok(out)
}

/// Сжать страницу GVGP. Возвращает исходные байты, если сжатие не выгодно.
pub fn compress_page(raw: &[u8]) -> Vec<u8> {
    let mut sh = shuffle(raw, STRIDE as usize);
    for i in (1..sh.len()).rev() {
        sh[i] = sh[i].wrapping_sub(sh[i - 1]);
    }
    let lz = lz_compress(&sh);
    if lz.len() + 9 >= raw.len() {
        return raw.to_vec();
    }
    let mut out = Vec::with_capacity(lz.len() + 9);
    out.extend_from_slice(&GVGZ_MAGIC);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.push(STRIDE);
    out.extend_from_slice(&lz);
    out
}

/// Распаковать GVGZ; несжатые страницы возвращаются как есть.
pub fn decompress_page(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if !is_compressed(bytes) {
        return Ok(bytes.to_vec());
    }
    let raw_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let stride = usize::from(bytes[8]);
    if stride == 0 || raw_len > (1 << 30) {
        return Err("некорректный заголовок GVGZ".into());
    }
    let mut sh = lz_decompress(&bytes[9..], raw_len)?;
    for i in 1..sh.len() {
        sh[i] = sh[i].wrapping_add(sh[i - 1]);
    }
    Ok(unshuffle(&sh, stride))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_various() {
        let mut v: Vec<u8> = Vec::new();
        for i in 0..5000u32 {
            v.extend_from_slice(&((i as f32) * 0.01).to_le_bytes());
            v.push((i % 7) as u8);
        }
        for data in [vec![], vec![1u8, 2, 3], vec![0u8; 10_000], v] {
            let c = compress_page(&data);
            assert_eq!(decompress_page(&c).unwrap_or_default(), data);
            let lz = lz_compress(&data);
            assert_eq!(lz_decompress(&lz, data.len()).unwrap_or_default(), data);
        }
    }
}
