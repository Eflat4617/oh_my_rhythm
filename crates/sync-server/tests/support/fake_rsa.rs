//! A fake RSA key made in the test (2048 bits, e = 65537), for a fake
//! Firebase service account: never a real key, never written to the repo.
//! The primes come from the OS's random source and Miller–Rabin; the key is
//! assembled as PKCS#8 DER by hand and ring checks it as the server will.

use std::sync::OnceLock;

use base64::Engine as _;
use num_bigint::BigUint;

/// A test key: its PKCS#8 PEM and its public key (RSAPublicKey DER), which
/// the fake OAuth server checks signatures with.
pub struct TestKey {
    pub pem: String,
    pub public_der: Vec<u8>,
}

fn small_primes() -> Vec<u32> {
    let limit = 2000_usize;
    let mut composite = vec![false; limit];
    let mut primes = Vec::new();
    for n in 2..limit {
        if !composite[n] {
            primes.push(u32::try_from(n).unwrap());
            let mut multiple = n * n;
            while multiple < limit {
                composite[multiple] = true;
                multiple += n;
            }
        }
    }
    primes
}

fn residue(n: &BigUint, divisor: u32) -> u32 {
    (n % BigUint::from(divisor))
        .to_u32_digits()
        .first()
        .copied()
        .unwrap_or(0)
}

fn probably_prime(n: &BigUint) -> bool {
    let one = BigUint::from(1_u32);
    let n_minus_one = n - &one;
    let shift = n_minus_one.trailing_zeros().unwrap();
    let odd = &n_minus_one >> shift;
    'bases: for base in [2_u32, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37] {
        let mut x = BigUint::from(base).modpow(&odd, n);
        if x == one || x == n_minus_one {
            continue;
        }
        for _ in 1..shift {
            x = (&x * &x) % n;
            if x == n_minus_one {
                continue 'bases;
            }
        }
        return false;
    }
    true
}

/// A random prime of exactly `bits` bits with its top two bits set, so two
/// of them multiply to exactly twice as many.
fn random_prime(bits: usize, primes: &[u32]) -> BigUint {
    loop {
        let mut bytes = vec![0_u8; bits / 8];
        getrandom::fill(&mut bytes).unwrap();
        bytes[0] |= 0xc0;
        *bytes.last_mut().unwrap() |= 1;
        let start = BigUint::from_bytes_be(&bytes);
        let residues: Vec<u32> = primes.iter().map(|prime| residue(&start, *prime)).collect();
        for step in (0..4096_u32).step_by(2) {
            if primes
                .iter()
                .zip(&residues)
                .any(|(prime, rest)| (rest + step % prime) % prime == 0)
            {
                continue;
            }
            let candidate = &start + BigUint::from(step);
            if candidate.bits() != bits as u64 {
                break;
            }
            if probably_prime(&candidate) {
                return candidate;
            }
        }
    }
}

fn length(len: usize) -> Vec<u8> {
    if len < 0x80 {
        return vec![u8::try_from(len).unwrap()];
    }
    let bytes: Vec<u8> = len
        .to_be_bytes()
        .into_iter()
        .skip_while(|byte| *byte == 0)
        .collect();
    let mut out = vec![0x80 | u8::try_from(bytes.len()).unwrap()];
    out.extend(bytes);
    out
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(length(content.len()));
    out.extend_from_slice(content);
    out
}

fn integer(value: &BigUint) -> Vec<u8> {
    let mut bytes = value.to_bytes_be();
    if bytes[0] & 0x80 != 0 {
        bytes.insert(0, 0);
    }
    tlv(0x02, &bytes)
}

fn make() -> TestKey {
    let primes = small_primes();
    let e = BigUint::from(65_537_u32);
    let one = BigUint::from(1_u32);
    loop {
        let first = random_prime(1024, &primes);
        let second = random_prime(1024, &primes);
        if first == second {
            continue;
        }
        let (p, q) = if first > second {
            (first, second)
        } else {
            (second, first)
        };
        let p1 = &p - &one;
        let q1 = &q - &one;
        let Some(d) = e.modinv(&(&p1 * &q1)) else {
            continue;
        };
        let Some(q_inverse) = q.modinv(&p) else {
            continue;
        };
        let n = &p * &q;
        if n.bits() != 2048 {
            continue;
        }
        let rsa = tlv(
            0x30,
            &[
                integer(&BigUint::from(0_u32)),
                integer(&n),
                integer(&e),
                integer(&d),
                integer(&p),
                integer(&q),
                integer(&(&d % &p1)),
                integer(&(&d % &q1)),
                integer(&q_inverse),
            ]
            .concat(),
        );
        // rsaEncryption (1.2.840.113549.1.1.1) with NULL parameters.
        let algorithm = tlv(
            0x30,
            &[
                tlv(
                    0x06,
                    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
                ),
                vec![0x05, 0x00],
            ]
            .concat(),
        );
        let pkcs8 = tlv(
            0x30,
            &[integer(&BigUint::from(0_u32)), algorithm, tlv(0x04, &rsa)].concat(),
        );
        let pair = ring::signature::RsaKeyPair::from_pkcs8(&pkcs8)
            .unwrap_or_else(|refused| panic!("ring refused the test key: {refused}"));
        let encoded = base64::engine::general_purpose::STANDARD.encode(&pkcs8);
        let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
        for line in encoded.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).unwrap());
            pem.push('\n');
        }
        pem.push_str("-----END PRIVATE KEY-----\n");
        return TestKey {
            pem,
            public_der: ring::signature::KeyPair::public_key(&pair)
                .as_ref()
                .to_vec(),
        };
    }
}

/// The test binary's key, made once.
pub fn test_key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();
    KEY.get_or_init(make)
}

/// A fake service account's JSON key around the test key.
pub fn service_account_json(project: &str, email: &str) -> String {
    serde_json::json!({
        "type": "service_account",
        "project_id": project,
        "private_key_id": "0123456789abcdef0123456789abcdef01234567",
        "private_key": test_key().pem,
        "client_email": email,
        "client_id": "100000000000000000000",
        "auth_uri": "https://accounts.google.com/o/oauth2/auth",
        "token_uri": "https://oauth2.googleapis.com/token",
        "universe_domain": "googleapis.com",
    })
    .to_string()
}
