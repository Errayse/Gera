//! Аутентифицированный и зашифрованный транспорт поверх любого NetTransport (Этап 16).
//!
//! * Рукопожатие по общему секрету сеанса (PSK, выдаётся матчмейкингом и в файлах не хранится):
//!   клиент шлёт GSH1 = peer | nonce_c (16 Б) | тег Poly1305 под ключом рукопожатия,
//!   сервер отвечает GSW1 = nonce_s | тег под ключом s2c. Ключи направлений выводятся
//!   HChaCha20(HChaCha20(HChaCha20(psk, nonce_c), nonce_s), метка) — свежие на каждый сеанс.
//! * Данные GSE1 = seq (u64) | ChaCha20-Poly1305(seq, aad = заголовок). Nonce = направление | seq,
//!   поэтому пара (ключ, nonce) не повторяется. Окно анти-повтора REPLAY_WINDOW пакетов.
//! * Пакеты с неверным тегом, без сеанса и повторы отбрасываются и считаются в статистике.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::NetError;
use crate::crypto::{self, Key};
use crate::transport::{NetTransport, PeerId};

pub const HELLO_MAGIC: &[u8; 4] = b"GSH1";
pub const WELCOME_MAGIC: &[u8; 4] = b"GSW1";
pub const SEALED_MAGIC: &[u8; 4] = b"GSE1";
/// Накладные расходы на пакет данных: сигнатура 4 + seq 8 + тег 16.
pub const SEALED_OVERHEAD: usize = 28;
/// Окно анти-повтора, пакетов. Должно перекрывать всплеск фрагментов снимка (~50 пакетов за
/// тик) с учётом джиттера: окно в 64 пакета теряло переупорядоченные фрагменты.
pub const REPLAY_WINDOW: u64 = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecureStats {
    pub handshakes: u64,
    pub hellos_sent: u64,
    pub packets_sealed: u64,
    pub packets_opened: u64,
    pub auth_failures: u64,
    pub replays_dropped: u64,
    pub no_session_dropped: u64,
    pub overhead_bytes: u64,
}

struct Session {
    tx: Key,
    rx: Key,
    tx_dir: u8,
    rx_dir: u8,
    tx_seq: u64,
    rx_top: u64,
    rx_seen: BTreeSet<u64>,
    client_nonce: [u8; 16],
    welcome: Vec<u8>,
}

impl Session {
    fn new(psk: &Key, cn: &[u8; 16], sn: &[u8; 16], client: bool) -> Self {
        let session = crypto::hchacha20(&crypto::hchacha20(psk, cn), sn);
        let c2s = crypto::hchacha20(&session, &label(b"gera c2s v1"));
        let s2c = crypto::hchacha20(&session, &label(b"gera s2c v1"));
        let (tx, rx, tx_dir, rx_dir) = if client { (c2s, s2c, 1, 2) } else { (s2c, c2s, 2, 1) };
        Self { tx, rx, tx_dir, rx_dir, tx_seq: 0, rx_top: 0, rx_seen: BTreeSet::new(), client_nonce: *cn, welcome: Vec::new() }
    }

    /// Проверка окна анти-повтора (без изменения состояния).
    fn fresh(&self, seq: u64) -> bool {
        seq > 0 && seq + REPLAY_WINDOW > self.rx_top && !self.rx_seen.contains(&seq)
    }

    fn mark(&mut self, seq: u64) {
        self.rx_seen.insert(seq);
        if seq > self.rx_top {
            self.rx_top = seq;
            let lo = seq.saturating_sub(REPLAY_WINDOW);
            while self.rx_seen.first().is_some_and(|&s| s <= lo) {
                self.rx_seen.pop_first();
            }
        }
    }
}

fn label(s: &[u8]) -> [u8; 16] {
    let mut l = [0u8; 16];
    let n = s.len().min(16);
    l[..n].copy_from_slice(&s[..n]);
    l
}

fn nonce(dir: u8, seq: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[0] = dir;
    n[4..].copy_from_slice(&seq.to_le_bytes());
    n
}

fn arr16(b: &[u8]) -> [u8; 16] {
    let mut a = [0u8; 16];
    a.copy_from_slice(&b[..16]);
    a
}

enum Role {
    Client { nonce: [u8; 16], hello: Vec<u8> },
    Server { seen_hellos: BTreeSet<[u8; 16]> },
}

/// Обёртка-шифратор. Клиент вызывает poll_handshake() до установления сеанса.
pub struct SecureTransport<T: NetTransport> {
    inner: T,
    psk: Key,
    role: Role,
    sessions: BTreeMap<PeerId, Session>,
    rng_key: Key,
    rng_ctr: u32,
    stats: SecureStats,
}

impl<T: NetTransport> SecureTransport<T> {
    fn make(inner: T, psk: Key, nonce_seed: u64, client: bool) -> Self {
        let mut l = [0u8; 16];
        l[..8].copy_from_slice(&nonce_seed.to_le_bytes());
        l[8..12].copy_from_slice(&inner.local_peer().0.to_le_bytes());
        l[12..].copy_from_slice(b"rng1");
        let rng_key = crypto::hchacha20(&psk, &l);
        let mut s = Self {
            inner,
            psk,
            role: Role::Server { seen_hellos: BTreeSet::new() },
            sessions: BTreeMap::new(),
            rng_key,
            rng_ctr: 0,
            stats: SecureStats::default(),
        };
        if client {
            let cn = s.fresh_nonce();
            let mut hello = HELLO_MAGIC.to_vec();
            hello.extend_from_slice(&s.inner.local_peer().0.to_le_bytes());
            hello.extend_from_slice(&cn);
            let hk = crypto::hchacha20(&psk, &label(b"gera handshake1"));
            let mut n12 = [0u8; 12];
            n12.copy_from_slice(&cn[..12]);
            let tag = crypto::seal(&hk, &n12, &hello, &[]);
            hello.extend_from_slice(&tag);
            s.role = Role::Client { nonce: cn, hello };
        }
        s
    }

    /// Клиентская сторона. nonce_seed должен быть уникален для каждого сеанса
    /// (в продакшене — энтропия ОС; в тестах — фиксированный для детерминизма).
    pub fn client(inner: T, psk: Key, nonce_seed: u64) -> Self {
        Self::make(inner, psk, nonce_seed, true)
    }

    pub fn server(inner: T, psk: Key, nonce_seed: u64) -> Self {
        Self::make(inner, psk, nonce_seed, false)
    }

    fn fresh_nonce(&mut self) -> [u8; 16] {
        let b = crypto::chacha20_block(&self.rng_key, self.rng_ctr, &[0u8; 12]);
        self.rng_ctr = self.rng_ctr.wrapping_add(1);
        arr16(&b)
    }

    pub fn stats(&self) -> SecureStats {
        self.stats
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    pub fn is_established(&self, peer: PeerId) -> bool {
        self.sessions.contains_key(&peer)
    }

    pub fn established_peers(&self) -> Vec<PeerId> {
        self.sessions.keys().copied().collect()
    }

    /// Клиент: (пере)отправить приветствие, пока сервер не ответил. Возвращает true, если сеанс есть.
    pub fn poll_handshake(&mut self, server: PeerId) -> Result<bool, NetError> {
        if self.sessions.contains_key(&server) {
            return Ok(true);
        }
        if let Role::Client { hello, .. } = &self.role {
            let h = hello.clone();
            self.stats.hellos_sent += 1;
            self.inner.send(server, h)?;
        }
        Ok(false)
    }

    fn on_hello(&mut self, from: PeerId, b: &[u8]) -> Result<(), NetError> {
        if b.len() != 40 {
            self.stats.auth_failures += 1;
            return Ok(());
        }
        let cn = arr16(&b[8..24]);
        let hk = crypto::hchacha20(&self.psk, &label(b"gera handshake1"));
        let mut n12 = [0u8; 12];
        n12.copy_from_slice(&cn[..12]);
        let claimed = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        let ok = crypto::open(&hk, &n12, &b[..24], &b[24..]).is_some();
        if !ok || claimed != from.0 {
            self.stats.auth_failures += 1;
            return Ok(());
        }
        if let Some(s) = self.sessions.get(&from)
            && s.client_nonce == cn
        {
            let w = s.welcome.clone();
            return self.inner.send(from, w);
        }
        let Role::Server { seen_hellos } = &mut self.role else {
            return Ok(());
        };
        if !seen_hellos.insert(cn) {
            self.stats.replays_dropped += 1;
            return Ok(());
        }
        let sn = self.fresh_nonce();
        let mut s = Session::new(&self.psk, &cn, &sn, false);
        let mut w = WELCOME_MAGIC.to_vec();
        w.extend_from_slice(&sn);
        let mut aad = w.clone();
        aad.extend_from_slice(&cn);
        let tag = crypto::seal(&s.tx, &[0xff; 12], &aad, &[]);
        w.extend_from_slice(&tag);
        s.welcome = w.clone();
        self.sessions.insert(from, s);
        self.stats.handshakes += 1;
        self.inner.send(from, w)
    }

    fn on_welcome(&mut self, from: PeerId, b: &[u8]) {
        let Role::Client { nonce: cn, .. } = &self.role else {
            self.stats.auth_failures += 1;
            return;
        };
        if b.len() != 36 || self.sessions.contains_key(&from) {
            return;
        }
        let sn = arr16(&b[4..20]);
        let s = Session::new(&self.psk, cn, &sn, true);
        let mut aad = b[..20].to_vec();
        aad.extend_from_slice(cn);
        if crypto::open(&s.rx, &[0xff; 12], &aad, &b[20..]).is_none() {
            self.stats.auth_failures += 1;
            return;
        }
        self.sessions.insert(from, s);
        self.stats.handshakes += 1;
    }

    fn on_sealed(&mut self, from: PeerId, b: &[u8]) -> Option<Vec<u8>> {
        let Some(s) = self.sessions.get_mut(&from) else {
            self.stats.no_session_dropped += 1;
            return None;
        };
        if b.len() < SEALED_OVERHEAD {
            self.stats.auth_failures += 1;
            return None;
        }
        let mut sb = [0u8; 8];
        sb.copy_from_slice(&b[4..12]);
        let seq = u64::from_le_bytes(sb);
        if !s.fresh(seq) {
            self.stats.replays_dropped += 1;
            return None;
        }
        match crypto::open(&s.rx, &nonce(s.rx_dir, seq), &b[..12], &b[12..]) {
            Some(p) => {
                s.mark(seq);
                self.stats.packets_opened += 1;
                Some(p)
            }
            None => {
                self.stats.auth_failures += 1;
                None
            }
        }
    }
}

impl<T: NetTransport> NetTransport for SecureTransport<T> {
    fn local_peer(&self) -> PeerId {
        self.inner.local_peer()
    }

    fn send(&mut self, to: PeerId, payload: Vec<u8>) -> Result<(), NetError> {
        let Some(s) = self.sessions.get_mut(&to) else {
            return Err(NetError::MalformedPacket(format!("защищённый сеанс с {} не установлен", to.0)));
        };
        s.tx_seq += 1;
        let seq = s.tx_seq;
        let mut out = SEALED_MAGIC.to_vec();
        out.extend_from_slice(&seq.to_le_bytes());
        let sealed = crypto::seal(&s.tx, &nonce(s.tx_dir, seq), &out, &payload);
        out.extend_from_slice(&sealed);
        self.stats.packets_sealed += 1;
        self.stats.overhead_bytes += SEALED_OVERHEAD as u64;
        self.inner.send(to, out)
    }

    fn recv(&mut self) -> Result<Vec<(PeerId, Vec<u8>)>, NetError> {
        let mut out = Vec::new();
        for (from, b) in self.inner.recv()? {
            if b.len() < 4 {
                self.stats.auth_failures += 1;
                continue;
            }
            match &b[..4] {
                m if m == HELLO_MAGIC => self.on_hello(from, &b)?,
                m if m == WELCOME_MAGIC => self.on_welcome(from, &b),
                m if m == SEALED_MAGIC => {
                    if let Some(p) = self.on_sealed(from, &b) {
                        out.push((from, p));
                    }
                }
                _ => self.stats.auth_failures += 1,
            }
        }
        Ok(out)
    }
}
