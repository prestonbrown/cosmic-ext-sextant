//! The Secret Service's encrypted session, `dh-ietf1024-sha256-aes128-cbc-pkcs7`:
//! a Diffie-Hellman exchange on the 1024-bit Oakley group 2, the shared secret
//! run through HKDF-SHA256 into an AES-128 key, secrets sent as AES-CBC with
//! PKCS#7 padding. It keeps a key from crossing the session bus in the clear.
//! The exchange is on this computer's own bus and uses a fresh private value
//! per session, so a simple (not constant-time) big-number routine is enough.

use aws_lc_rs::cipher::{
    AES_128, DecryptionContext, PaddedBlockDecryptingKey, PaddedBlockEncryptingKey,
    UnboundCipherKey,
};
use aws_lc_rs::hkdf;
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rand;

pub const ALGORITHM: &str = "dh-ietf1024-sha256-aes128-cbc-pkcs7";
const LIMBS: usize = 16;
const BYTES: usize = LIMBS * 8;

/// RFC 2409 section 6.2, most significant byte first.
const PRIME_HEX: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437\
4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";

/// A 1024-bit number, least significant limb first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Num([u64; LIMBS]);

impl Num {
    const ZERO: Num = Num([0; LIMBS]);

    fn from_be(bytes: &[u8]) -> Option<Num> {
        if bytes.len() > BYTES {
            return None;
        }
        let mut padded = [0u8; BYTES];
        padded[BYTES - bytes.len()..].copy_from_slice(bytes);
        let mut n = [0u64; LIMBS];
        for (i, chunk) in padded.rchunks(8).enumerate() {
            n[i] = u64::from_be_bytes(chunk.try_into().unwrap());
        }
        Some(Num(n))
    }

    fn to_be(self) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        for (i, chunk) in out.rchunks_mut(8).enumerate() {
            chunk.copy_from_slice(&self.0[i].to_be_bytes());
        }
        out
    }

    fn bit(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 == 1
    }

    fn at_least(&self, other: &Num) -> bool {
        for i in (0..LIMBS).rev() {
            if self.0[i] != other.0[i] {
                return self.0[i] > other.0[i];
            }
        }
        true
    }

    /// `self + other`, and whether it overflowed 1024 bits.
    fn add(&self, other: &Num) -> (Num, bool) {
        let mut out = [0u64; LIMBS];
        let mut carry = false;
        for (o, (x, y)) in out.iter_mut().zip(self.0.iter().zip(&other.0)) {
            let (a, c1) = x.overflowing_add(*y);
            let (b, c2) = a.overflowing_add(carry as u64);
            *o = b;
            carry = c1 || c2;
        }
        (Num(out), carry)
    }

    /// `self - other`, wrapping.
    fn sub(&self, other: &Num) -> Num {
        let mut out = [0u64; LIMBS];
        let mut borrow = false;
        for (o, (x, y)) in out.iter_mut().zip(self.0.iter().zip(&other.0)) {
            let (a, b1) = x.overflowing_sub(*y);
            let (b, b2) = a.overflowing_sub(borrow as u64);
            *o = b;
            borrow = b1 || b2;
        }
        Num(out)
    }
}

fn add_mod(a: &Num, b: &Num, p: &Num) -> Num {
    let (s, carry) = a.add(b);
    if carry || s.at_least(p) { s.sub(p) } else { s }
}

fn mul_mod(a: &Num, b: &Num, p: &Num) -> Num {
    let mut r = Num::ZERO;
    for i in (0..BYTES * 8).rev() {
        r = add_mod(&r, &r, p);
        if b.bit(i) {
            r = add_mod(&r, a, p);
        }
    }
    r
}

fn pow_mod(base: &Num, exp: &Num, p: &Num) -> Num {
    let mut r = Num::from_be(&[1]).unwrap();
    for i in (0..BYTES * 8).rev() {
        r = mul_mod(&r, &r, p);
        if exp.bit(i) {
            r = mul_mod(&r, base, p);
        }
    }
    r
}

fn prime() -> Num {
    let bytes: Vec<u8> = (0..PRIME_HEX.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&PRIME_HEX[i..i + 2], 16).unwrap())
        .collect();
    Num::from_be(&bytes).unwrap()
}

/// This side's half of the exchange.
pub struct Exchange {
    private: Num,
    public: Num,
}

impl Exchange {
    pub fn new() -> Option<Exchange> {
        let p = prime();
        let mut bytes = [0u8; BYTES];
        rand::fill(&mut bytes).ok()?;
        // Below the prime, and never 0 or 1.
        bytes[0] &= 0x7f;
        bytes[BYTES - 1] |= 2;
        let private = Num::from_be(&bytes)?;
        let public = pow_mod(&Num::from_be(&[2])?, &private, &p);
        Some(Exchange { private, public })
    }

    /// The public value to send, most significant byte first.
    pub fn public(&self) -> Vec<u8> {
        self.public.to_be().to_vec()
    }

    /// The cipher for the service's public value, or None when that value is
    /// not a valid one.
    pub fn finish(&self, theirs: &[u8]) -> Option<Cipher> {
        let p = prime();
        let theirs = Num::from_be(theirs)?;
        let one = Num::from_be(&[1])?;
        let top = p.sub(&one);
        if theirs == Num::ZERO || theirs == one || theirs.at_least(&top) {
            return None;
        }
        let shared = pow_mod(&theirs, &self.private, &p).to_be();
        Cipher::from_shared(&shared)
    }
}

/// The AES key an exchange produced.
pub struct Cipher {
    key: [u8; 16],
}

struct Len16;
impl hkdf::KeyType for Len16 {
    fn len(&self) -> usize {
        16
    }
}

impl Cipher {
    fn from_shared(shared: &[u8]) -> Option<Cipher> {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &[]).extract(shared);
        let mut key = [0u8; 16];
        prk.expand(&[&[]], Len16).ok()?.fill(&mut key).ok()?;
        Some(Cipher { key })
    }

    /// `(iv, ciphertext)` for `secret`.
    pub fn encrypt(&self, secret: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
        let key = UnboundCipherKey::new(&AES_128, &self.key).ok()?;
        let enc = PaddedBlockEncryptingKey::cbc_pkcs7(key).ok()?;
        let mut buf = secret.to_vec();
        let ctx = enc.encrypt(&mut buf).ok()?;
        let iv: &[u8] = (&ctx).try_into().ok()?;
        Some((iv.to_vec(), buf))
    }

    pub fn decrypt(&self, iv: &[u8], ciphertext: &[u8]) -> Option<Vec<u8>> {
        let key = UnboundCipherKey::new(&AES_128, &self.key).ok()?;
        let dec = PaddedBlockDecryptingKey::cbc_pkcs7(key).ok()?;
        let iv: [u8; 16] = iv.try_into().ok()?;
        let mut buf = ciphertext.to_vec();
        let plain = dec
            .decrypt(&mut buf, DecryptionContext::Iv128(FixedLength::from(iv)))
            .ok()?;
        Some(plain.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: u8) -> Num {
        Num::from_be(&[v]).unwrap()
    }

    #[test]
    fn small_powers_are_computed_by_hand_values() {
        let p = prime();
        assert_eq!(
            pow_mod(&n(2), &n(10), &p),
            Num::from_be(&[0x04, 0x00]).unwrap()
        );
        assert_eq!(pow_mod(&n(3), &n(5), &p), n(243));
        assert_eq!(pow_mod(&n(7), &Num::ZERO, &p), n(1));
    }

    #[test]
    fn the_modulus_is_a_prime_so_fermat_holds_at_full_size() {
        let p = prime();
        let p_minus_1 = p.sub(&n(1));
        for base in [2u8, 3, 5] {
            assert_eq!(pow_mod(&n(base), &p_minus_1, &p), n(1), "base {base}");
        }
    }

    #[test]
    fn the_prime_has_the_published_ends() {
        let be = prime().to_be();
        assert_eq!(&be[..8], &[0xff; 8]);
        assert_eq!(&be[120..], &[0xff; 8]);
        assert_eq!(&be[8..12], &[0xc9, 0x0f, 0xda, 0xa2]);
    }

    #[test]
    fn two_sides_reach_the_same_key_and_secrets_round_trip() {
        let (a, b) = (Exchange::new().unwrap(), Exchange::new().unwrap());
        let ca = a.finish(&b.public()).unwrap();
        let cb = b.finish(&a.public()).unwrap();
        assert_eq!(ca.key, cb.key);
        let (iv, ct) = ca.encrypt(b"sk-test-secret").unwrap();
        assert_eq!(iv.len(), 16);
        assert_eq!(ct.len(), 16, "14 bytes pad to one block");
        assert_ne!(&ct[..], b"sk-test-secret");
        assert_eq!(cb.decrypt(&iv, &ct).unwrap(), b"sk-test-secret");
        assert!(cb.decrypt(&iv[..8], &ct).is_none());
    }

    #[test]
    fn invalid_public_values_are_refused() {
        let a = Exchange::new().unwrap();
        assert!(a.finish(&[]).is_none(), "zero");
        assert!(a.finish(&[1]).is_none());
        assert!(a.finish(&prime().sub(&n(1)).to_be()).is_none());
        assert!(a.finish(&prime().to_be()).is_none());
        assert!(a.finish(&[1; 129]).is_none(), "too long");
    }

    #[test]
    fn keys_derive_from_the_shared_secret_by_hkdf_sha256() {
        // RFC 5869 test case 3 (empty salt and info): 22 bytes of 0x0b.
        // First 16 bytes of its 42-byte output, OKM = 8da4e775a563c18f715f802a063c5a31...
        let ikm = [0x0bu8; 22];
        let c = Cipher::from_shared(&ikm).unwrap();
        assert_eq!(
            c.key,
            [
                0x8d, 0xa4, 0xe7, 0x75, 0xa5, 0x63, 0xc1, 0x8f, 0x71, 0x5f, 0x80, 0x2a, 0x06, 0x3c,
                0x5a, 0x31
            ]
        );
    }
}
