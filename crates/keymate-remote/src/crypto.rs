//! Pairing and the encrypted channel.
//!
//! Both sides run symmetric SPAKE2 (Ed25519 group) with the 6-digit invite code as the password. A
//! passive eavesdropper learns nothing about the code, and an active attacker gets exactly one guess
//! per connection attempt (the host revokes an invite after a few failures), so a short code is safe.
//! The SPAKE2 key is expanded with HKDF-SHA256, salted with the hash of both handshake messages, into
//! one ChaCha20-Poly1305 key per direction. Nonces are an implicit per-direction counter, so a
//! dropped, replayed, reordered or modified record fails authentication and ends the session.
//!
//! The first encrypted record in each direction is the key confirmation: the client's `Hello` and the
//! host's `Welcome`/`Denied`. A wrong code makes the very first record fail to decrypt.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::io::{Read, Write};

use crate::{Error, Result};

/// Largest record accepted (a full-resolution JPEG frame fits easily).
pub const MAX_RECORD: usize = 8 * 1024 * 1024;
const IDENTITY: &[u8] = b"KeyMate remote seat v1";
const MAGIC: &[u8; 4] = b"KMR1";
const SPAKE_MSG_LEN: usize = 33;

/// Which end of the connection we are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Host,
    Client,
}

/// Generates a random 6-digit invite code (uniform, no modulo bias).
pub fn new_code() -> String {
    loop {
        let mut b = [0u8; 4];
        if getrandom::getrandom(&mut b).is_err() {
            // getrandom never fails on Windows (BCryptGenRandom); fall back to time-based entropy.
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u32)
                .unwrap_or(0);
            b = t.to_le_bytes();
        }
        let v = u32::from_le_bytes(b);
        // 4_294_000_000 is a multiple of 1_000_000.
        if v < 4_294_000_000 {
            return format!("{:06}", v % 1_000_000);
        }
    }
}

/// Normalises a typed code: digits only.
pub fn normalize_code(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Sealing half of a channel (one direction).
pub struct Sealer {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

/// Opening half of a channel (the other direction).
pub struct Opener {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_le_bytes());
    Nonce::from(n)
}

impl Sealer {
    /// Encrypts one record. The record number is bound as associated data and as the nonce.
    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        let n = nonce(self.counter);
        let aad = self.counter.to_le_bytes();
        let out = self
            .cipher
            .encrypt(
                &n,
                Payload {
                    msg: plain,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Crypto)?;
        self.counter = self.counter.checked_add(1).ok_or(Error::Crypto)?;
        Ok(out)
    }

    /// Encrypts and writes one length-prefixed record.
    pub fn send<W: Write>(&mut self, w: &mut W, plain: &[u8]) -> Result<()> {
        let rec = self.seal(plain)?;
        write_raw(w, &rec)
    }
}

impl Opener {
    /// Decrypts the next record; fails for anything but the exact next record of this direction.
    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>> {
        let n = nonce(self.counter);
        let aad = self.counter.to_le_bytes();
        let out = self
            .cipher
            .decrypt(
                &n,
                Payload {
                    msg: sealed,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Crypto)?;
        self.counter = self.counter.checked_add(1).ok_or(Error::Crypto)?;
        Ok(out)
    }

    /// Reads and decrypts one record.
    pub fn recv<R: Read>(&mut self, r: &mut R) -> Result<Vec<u8>> {
        let rec = read_raw(r)?;
        self.open(&rec)
    }
}

/// Writes one length-prefixed record (u32 little-endian length).
pub fn write_raw<W: Write>(w: &mut W, data: &[u8]) -> Result<()> {
    if data.len() > MAX_RECORD {
        return Err(Error::Protocol("record too large".into()));
    }
    let mut buf = Vec::with_capacity(4 + data.len());
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(data);
    w.write_all(&buf)?;
    w.flush()?;
    Ok(())
}

/// Reads one length-prefixed record, refusing anything over [`MAX_RECORD`].
pub fn read_raw<R: Read>(r: &mut R) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_RECORD {
        return Err(Error::Protocol(format!("record of {len} bytes refused")));
    }
    let mut data = vec![0u8; len];
    r.read_exact(&mut data)?;
    Ok(data)
}

/// Derives the two directional ciphers from the SPAKE2 key and the handshake transcript.
pub fn derive(
    role: Role,
    spake_key: &[u8],
    host_msg: &[u8],
    client_msg: &[u8],
) -> (Sealer, Opener) {
    let mut h = Sha256::new();
    h.update(MAGIC);
    h.update(host_msg);
    h.update(client_msg);
    let salt = h.finalize();
    let hk = Hkdf::<Sha256>::new(Some(&salt), spake_key);
    let mut h2c = [0u8; 32];
    let mut c2h = [0u8; 32];
    // 32-byte outputs are far below HKDF's 255*32 limit, so expand cannot fail.
    let _ = hk.expand(b"keymate remote host->client", &mut h2c);
    let _ = hk.expand(b"keymate remote client->host", &mut c2h);
    let mk = |k: &[u8; 32]| ChaCha20Poly1305::new(Key::from_slice(k));
    let (send, recv) = match role {
        Role::Host => (mk(&h2c), mk(&c2h)),
        Role::Client => (mk(&c2h), mk(&h2c)),
    };
    (
        Sealer {
            cipher: send,
            counter: 0,
        },
        Opener {
            cipher: recv,
            counter: 0,
        },
    )
}

/// Runs the SPAKE2 exchange over `stream` and returns the channel halves. The caller must then send
/// or verify the key-confirmation record (see module docs).
pub fn handshake<S: Read + Write>(
    stream: &mut S,
    role: Role,
    code: &str,
) -> Result<(Sealer, Opener)> {
    let code = normalize_code(code);
    if code.len() != 6 {
        return Err(Error::Pairing("the code must have 6 digits"));
    }
    let (state, mine) = Spake2::<Ed25519Group>::start_symmetric(
        &Password::new(code.as_bytes()),
        &Identity::new(IDENTITY),
    );
    let mut hello = Vec::with_capacity(4 + mine.len());
    hello.extend_from_slice(MAGIC);
    hello.extend_from_slice(&mine);
    write_raw(stream, &hello)?;
    let theirs = read_raw(stream)?;
    if theirs.len() != 4 + SPAKE_MSG_LEN || &theirs[..4] != MAGIC {
        return Err(Error::Pairing(
            "the other side is not a KeyMate remote endpoint",
        ));
    }
    let theirs = &theirs[4..];
    let key = state
        .finish(theirs)
        .map_err(|_| Error::Pairing("invalid handshake message"))?;
    let (host_msg, client_msg) = match role {
        Role::Host => (&mine[..], theirs),
        Role::Client => (theirs, &mine[..]),
    };
    Ok(derive(role, &key, host_msg, client_msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    type Side = Result<(Sealer, Opener)>;

    fn pair(host_code: &str, client_code: &str) -> (Side, Side) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let hc = host_code.to_string();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            handshake(&mut s, Role::Host, &hc)
        });
        let mut c = TcpStream::connect(addr).unwrap();
        let cr = handshake(&mut c, Role::Client, client_code);
        (t.join().unwrap(), cr)
    }

    #[test]
    fn codes_are_six_digits() {
        for _ in 0..200 {
            let c = new_code();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|c| c.is_ascii_digit()));
        }
        assert_eq!(normalize_code("123 456"), "123456");
    }

    #[test]
    fn same_code_gives_working_channel() {
        let (h, c) = pair("123456", "123-456");
        let (mut hs, mut ho) = h.unwrap();
        let (mut cs, mut co) = c.unwrap();
        let r = cs.seal(b"hello host").unwrap();
        assert_eq!(ho.open(&r).unwrap(), b"hello host");
        let r = hs.seal(b"hello client").unwrap();
        assert_eq!(co.open(&r).unwrap(), b"hello client");
    }

    #[test]
    fn wrong_code_is_rejected() {
        let (h, c) = pair("123456", "654321");
        let (_, mut ho) = h.unwrap();
        let (mut cs, _) = c.unwrap();
        let r = cs.seal(b"hello").unwrap();
        assert!(matches!(ho.open(&r), Err(Error::Crypto)));
    }

    #[test]
    fn tampered_replayed_and_reordered_records_are_rejected() {
        let (h, c) = pair("000042", "000042");
        let (_, mut ho) = h.unwrap();
        let (mut cs, _) = c.unwrap();
        let a = cs.seal(b"first").unwrap();
        let b = cs.seal(b"second").unwrap();
        let mut bad = a.clone();
        bad[0] ^= 1;
        assert!(ho.open(&bad).is_err(), "tampered");
        // A failed open does not advance the counter, so the genuine record still opens.
        assert_eq!(ho.open(&a).unwrap(), b"first");
        assert!(ho.open(&a).is_err(), "replay");
        assert_eq!(ho.open(&b).unwrap(), b"second");
        let c2 = cs.seal(b"third").unwrap();
        let d = cs.seal(b"fourth").unwrap();
        assert!(ho.open(&d).is_err(), "reordered");
        assert_eq!(ho.open(&c2).unwrap(), b"third");
    }

    #[test]
    fn non_keymate_peer_and_bad_code_length_are_rejected() {
        let mut junk = std::io::Cursor::new(Vec::new());
        assert!(matches!(
            handshake(&mut junk, Role::Host, "12345"),
            Err(Error::Pairing(_))
        ));
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = read_raw(&mut s);
            write_raw(&mut s, b"HTTP/1.1 400 nope").unwrap();
        });
        let mut c = TcpStream::connect(addr).unwrap();
        assert!(matches!(
            handshake(&mut c, Role::Client, "111111"),
            Err(Error::Pairing(_))
        ));
        t.join().unwrap();
    }

    #[test]
    fn oversized_records_are_refused() {
        let mut data = Vec::new();
        data.extend_from_slice(&((MAX_RECORD as u32) + 1).to_le_bytes());
        assert!(matches!(
            read_raw(&mut std::io::Cursor::new(data)),
            Err(Error::Protocol(_))
        ));
    }
}
