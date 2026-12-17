use std::{fmt, str::FromStr};

use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

use crate::peer::checksum::Digest;

pub const ALPHABET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
pub const NAMEPLATE_LEN: usize = 4;
pub const PASSWORD_LEN: usize = 6;
pub const CODE_LEN: usize = NAMEPLATE_LEN + PASSWORD_LEN;
/// Long enough that nobody finds another key with the same nameplate.
pub const SERVED_NAMEPLATE_LEN: usize = 16;
/// Only ever guessed through the server, which limits how often.
pub const SERVED_PASSWORD_LEN: usize = 8;
pub const SERVED_CODE_LEN: usize = SERVED_NAMEPLATE_LEN + SERVED_PASSWORD_LEN;
/// 129 bits.
pub const SERVE_KEY_LEN: usize = 25;
/// Bytes of each value derived from a [`ServeKey`].
const DERIVED_LEN: usize = 32;
/// Random bytes drawn at a time for [`random_symbols`].
const RANDOM_BATCH: usize = 32;
/// The largest multiple of the alphabet's size a byte holds: bytes from here up are dropped.
const UNBIASED_BYTES: usize = 256 / ALPHABET.len() * ALPHABET.len();
/// Where a share link leads, followed by `#` and the code.
const RECEIVE_PATH: &str = "/receive";
/// Keep the values derived from a key apart.
const OWNER_LABEL: &str = "fsend owner";
const PASSWORD_LABEL: &str = "fsend password";
const NAMEPLATE_LABEL: &str = "fsend nameplate";

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "type", content = "value")]
pub enum CodeError {
    #[error("the code is empty")]
    Empty,
    #[error("a code has {CODE_LEN} or {SERVED_CODE_LEN} characters, this one has {0}")]
    WrongLength(usize),
    #[error("'{0}' is not a valid code character")]
    InvalidChar(char),
}

/// The relay's part of a code: [`NAMEPLATE_LEN`] symbols of [`ALPHABET`], or
/// [`SERVED_NAMEPLATE_LEN`] for a served code.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(try_from = "String", into = "String")]
pub struct Nameplate(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a nameplate is {NAMEPLATE_LEN} or {SERVED_NAMEPLATE_LEN} characters of 0-9 and A-Z")]
pub struct InvalidNameplate;

impl Nameplate {
    /// A one-time nameplate.
    pub fn random() -> Self {
        Self(random_symbols(NAMEPLATE_LEN))
    }

    pub fn is_served(&self) -> bool {
        self.0.len() == SERVED_NAMEPLATE_LEN
    }
}

impl fmt::Display for Nameplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Nameplate {
    type Err = InvalidNameplate;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        (is_canonical(input, NAMEPLATE_LEN) || is_canonical(input, SERVED_NAMEPLATE_LEN))
            .then(|| Self(input.to_owned()))
            .ok_or(InvalidNameplate)
    }
}

impl TryFrom<String> for Nameplate {
    type Error = InvalidNameplate;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Nameplate> for String {
    fn from(nameplate: Nameplate) -> Self {
        nameplate.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Code(String);

impl Code {
    /// Joins a nameplate and a password of its kind, if the password is canonical.
    pub fn new(nameplate: &Nameplate, password: &str) -> Option<Self> {
        let len = match nameplate.is_served() {
            true => SERVED_PASSWORD_LEN,
            false => PASSWORD_LEN,
        };
        is_canonical(password, len).then(|| Self(format!("{nameplate}{password}")))
    }

    /// A fresh one-time code for the nameplate the relay assigned, unless it is a served one.
    pub fn with_random_password(nameplate: &Nameplate) -> Option<Self> {
        (!nameplate.is_served())
            .then(|| Self(format!("{nameplate}{}", random_symbols(PASSWORD_LEN))))
    }

    /// Whether a server keeps it for any number of receivers, rather than one.
    pub fn is_served(&self) -> bool {
        self.0.len() == SERVED_CODE_LEN
    }

    pub fn nameplate(&self) -> Nameplate {
        Nameplate(self.0[..self.nameplate_len()].to_owned())
    }

    pub fn password(&self) -> &str {
        &self.0[self.nameplate_len()..]
    }

    fn nameplate_len(&self) -> usize {
        match self.is_served() {
            true => SERVED_NAMEPLATE_LEN,
            false => NAMEPLATE_LEN,
        }
    }

    /// The share link, e.g. `https://fsend.sh/receive#K7Q29XMV4P`.
    pub fn link(&self, site: &str) -> String {
        format!("{}{RECEIVE_PATH}#{self}", site.trim_end_matches('/'))
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Code {
    type Err = CodeError;

    /// Parses [`CODE_LEN`] or [`SERVED_CODE_LEN`] symbols of [`ALPHABET`],
    /// upper-casing lowercase letters.
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let code = upper_symbols(input).map_err(CodeError::InvalidChar)?;
        match code.len() {
            0 => Err(CodeError::Empty),
            CODE_LEN | SERVED_CODE_LEN => Ok(Self(code)),
            n => Err(CodeError::WrongLength(n)),
        }
    }
}

impl TryFrom<String> for Code {
    type Error = CodeError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Code> for String {
    fn from(code: Code) -> Self {
        code.0
    }
}

/// The secret behind a served code: whoever holds it can serve under the
/// code, and nobody else can.
#[derive(Clone, PartialEq, Eq)]
pub struct ServeKey(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a key is {SERVE_KEY_LEN} characters of 0-9 and A-Z")]
pub struct InvalidServeKey;

impl ServeKey {
    pub fn random() -> Self {
        Self(random_symbols(SERVE_KEY_LEN))
    }

    /// For the relay, which can tell the nameplate from it but not the password.
    pub fn owner(&self) -> Owner {
        Owner(self.derive(OWNER_LABEL))
    }

    pub fn code(&self) -> Code {
        let password = symbols(&self.derive(PASSWORD_LABEL), SERVED_PASSWORD_LEN);
        Code(format!("{}{password}", self.owner().nameplate()))
    }

    fn derive(&self, label: &str) -> [u8; DERIVED_LEN] {
        let mut out = [0; DERIVED_LEN];
        Hkdf::<Sha256>::new(None, self.0.as_bytes())
            .expand(label.as_bytes(), &mut out)
            .expect("HKDF-SHA256 gives this many bytes");

        out
    }
}

/// Kept out of logs.
impl fmt::Debug for ServeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServeKey(..)")
    }
}

impl fmt::Display for ServeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ServeKey {
    type Err = InvalidServeKey;

    /// Lowercase letters are upper-cased, as in codes.
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        match upper_symbols(input) {
            Ok(key) if key.len() == SERVE_KEY_LEN => Ok(Self(key)),
            _ => Err(InvalidServeKey),
        }
    }
}

/// Shows the relay that a server holds a [`ServeKey`]: hashed, it is the
/// served code's nameplate. On the wire, lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(try_from = "String", into = "String")]
pub struct Owner([u8; DERIVED_LEN]);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("an owner is {DERIVED_LEN} bytes as lowercase hex")]
pub struct InvalidOwner;

impl Owner {
    pub fn nameplate(&self) -> Nameplate {
        let hash = Sha256::new()
            .chain_update(NAMEPLATE_LABEL)
            .chain_update(self.0)
            .finalize();

        Nameplate(symbols(hash.as_slice(), SERVED_NAMEPLATE_LEN))
    }
}

impl fmt::Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Digest::from(&self.0[..]).fmt(f)
    }
}

impl FromStr for Owner {
    type Err = InvalidOwner;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Digest::parse_exact(input).map(Self).ok_or(InvalidOwner)
    }
}

impl TryFrom<String> for Owner {
    type Error = InvalidOwner;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Owner> for String {
    fn from(owner: Owner) -> Self {
        owner.to_string()
    }
}

/// `input` upper-cased, or the first character that is no symbol.
fn upper_symbols(input: &str) -> Result<String, char> {
    let upper = input.to_ascii_uppercase();
    match upper
        .chars()
        .find(|c| !c.is_ascii() || !ALPHABET.contains(&(*c as u8)))
    {
        Some(c) => Err(c),
        None => Ok(upper),
    }
}

/// `len` symbols read off the start of `bytes` as a number. For up to 16
/// symbols, each is uniform to within 2^-45.
///
/// # PANICS: if `bytes` is shorter than a `u128`.
fn symbols(bytes: &[u8], len: usize) -> String {
    let start = bytes.first_chunk().expect("enough bytes for a u128");
    let mut n = u128::from_be_bytes(*start);
    let base = ALPHABET.len() as u128;

    (0..len)
        .map(|_| {
            let symbol = ALPHABET[(n % base) as usize] as char;
            n /= base;
            symbol
        })
        .collect()
}

/// `len` symbols from the operating system's CSPRNG.
///
/// # PANICS: if the system random number generator is unavailable.
fn random_symbols(len: usize) -> String {
    let mut out = String::with_capacity(len);
    let mut bytes = [0u8; RANDOM_BATCH];

    while out.len() < len {
        getrandom::fill(&mut bytes).expect("the system random number generator is unavailable");
        out.extend(
            bytes
                .iter()
                .map(|&b| usize::from(b))
                .filter(|&b| b < UNBIASED_BYTES)
                .map(|b| ALPHABET[b % ALPHABET.len()] as char)
                .take(len - out.len()),
        );
    }

    out
}

fn is_canonical(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| ALPHABET.contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> Result<String, CodeError> {
        input.parse::<Code>().map(|c| c.to_string())
    }

    #[test]
    fn parses_codes_in_either_case() {
        assert_eq!(parse("K7Q29XMV4P").unwrap(), "K7Q29XMV4P");
        assert_eq!(parse("ILO29XMV4P").unwrap(), "ILO29XMV4P");
        assert_eq!(parse("k7q29xmv4p").unwrap(), "K7Q29XMV4P");
        assert_eq!(parse("k7Q29xMV4p").unwrap(), "K7Q29XMV4P");
    }

    #[test]
    fn rejects_other_lengths_and_characters() {
        assert_eq!(parse(""), Err(CodeError::Empty));
        assert_eq!(parse("K7Q29XMV4"), Err(CodeError::WrongLength(9)));
        assert_eq!(parse("K7Q29XMV4PP"), Err(CodeError::WrongLength(11)));
        // Between a one-time and a served code.
        assert_eq!(parse("K7Q29XMV4PK7Q29X"), Err(CodeError::WrongLength(16)));
        assert_eq!(parse(" K7Q29XMV4P"), Err(CodeError::InvalidChar(' ')));
        assert_eq!(parse("K7Q2-9XMV4P"), Err(CodeError::InvalidChar('-')));
        assert_eq!(
            parse("K7Q29XMV4\u{e9}"),
            Err(CodeError::InvalidChar('\u{e9}'))
        );
        assert_eq!(parse("K7Q2#9XMV4P"), Err(CodeError::InvalidChar('#')));
        assert_eq!(
            parse("https://fsend.sh/receive#K7Q29XMV4P"),
            Err(CodeError::InvalidChar(':'))
        );
    }

    fn nameplate(s: &str) -> Nameplate {
        s.parse().unwrap()
    }

    #[test]
    fn splits_into_nameplate_and_password() {
        let code = Code::new(&nameplate("K7Q2"), "9XMV4P").unwrap();
        assert_eq!(code.nameplate(), nameplate("K7Q2"));
        assert_eq!(code.password(), "9XMV4P");
        assert_eq!(
            code.link("https://fsend.sh/"),
            "https://fsend.sh/receive#K7Q29XMV4P"
        );
        assert_eq!(Code::new(&nameplate("K7Q2"), "9xmv4p"), None);
        assert_eq!(Code::new(&nameplate("K7Q2"), "9XMV4"), None);

        let fresh = Code::with_random_password(&nameplate("K7Q2")).unwrap();
        assert_eq!(fresh.nameplate(), nameplate("K7Q2"));
        assert!(is_canonical(fresh.password(), PASSWORD_LEN));
        assert!(!fresh.is_served());
    }

    #[test]
    fn served_codes_split_after_sixteen_symbols() {
        let served = nameplate("K7Q29XMV4PAB12CD");
        let code = parse("k7q29xmv4pab12cd7y3qmn8r").unwrap();
        let code = code.parse::<Code>().unwrap();
        assert!(code.is_served());
        assert_eq!(code.nameplate(), served);
        assert_eq!(code.password(), "7Y3QMN8R");
        assert_eq!(Code::new(&served, "7Y3QMN8R"), Some(code));
        assert_eq!(Code::new(&served, "9XMV4P"), None);
        // The relay assigns only one-time nameplates.
        assert_eq!(Code::with_random_password(&served), None);
    }

    #[test]
    fn nameplates_are_four_or_sixteen_canonical_symbols() {
        for bad in ["", "K7Q", "K7Q2X", "k7q2", "K7-2", "K7Q29XMV4PAB12C"] {
            assert_eq!(bad.parse::<Nameplate>(), Err(InvalidNameplate), "{bad}");
        }
        assert!(nameplate("K7Q29XMV4PAB12CD").is_served());
        assert!(!nameplate("K7Q2").is_served());
        assert!(is_canonical(
            &Nameplate::random().to_string(),
            NAMEPLATE_LEN
        ));
        assert_eq!(
            serde_json::to_string(&nameplate("K7Q2")).unwrap(),
            r#""K7Q2""#
        );
        assert!(serde_json::from_str::<Nameplate>(r#""k7q2""#).is_err());
    }

    #[test]
    fn random_symbols_come_from_the_alphabet() {
        assert!(is_canonical(&random_symbols(64), 64));
    }

    #[test]
    fn serializes_as_a_string() {
        let code = Code::new(&nameplate("K7Q2"), "9XMV4P").unwrap();
        assert_eq!(serde_json::to_string(&code).unwrap(), r#""K7Q29XMV4P""#);
        assert_eq!(
            serde_json::from_str::<Code>(r#""k7q29xmv4p""#).unwrap(),
            code
        );
        assert!(serde_json::from_str::<Code>(r#""K7Q2""#).is_err());
    }

    fn key(s: &str) -> ServeKey {
        s.parse().unwrap()
    }

    #[test]
    fn serve_keys_parse_like_codes() {
        let key = key("0123456789abcdefghijklmno");
        assert_eq!(key.to_string(), "0123456789ABCDEFGHIJKLMNO");
        assert_eq!(format!("{key:?}"), "ServeKey(..)");
        for bad in [
            "",
            "0123456789ABCDEFGHIJKLMN",
            "0123456789ABCDEFGHIJKLMNOP",
            "0123456789ABCDEFGHIJKL-NO",
        ] {
            assert_eq!(bad.parse::<ServeKey>(), Err(InvalidServeKey), "{bad}");
        }
        let fresh = ServeKey::random();
        assert!(is_canonical(&fresh.to_string(), SERVE_KEY_LEN));
        assert_ne!(fresh, ServeKey::random());
    }

    #[test]
    fn a_key_always_gives_the_same_code() {
        let key = key("0123456789ABCDEFGHIJKLMNO");
        let code = key.code();
        assert!(code.is_served());
        // Served codes must never change: people keep them.
        assert_eq!(code.to_string(), GOLDEN_CODE);
        assert_eq!(key.owner().to_string(), GOLDEN_OWNER);
        assert_eq!(key.owner().nameplate(), code.nameplate());

        let other = ServeKey::random();
        assert_ne!(other.code().nameplate(), code.nameplate());
        assert_ne!(other.code().password(), code.password());
    }

    /// From HKDF-SHA256 and SHA-256 as the protocol describes, computed apart from this code.
    const GOLDEN_CODE: &str = "MCOWEOEAC3JZ7V10D38IM7UX";
    const GOLDEN_OWNER: &str = "511718b279a541d6c48008ee5ababf2c88e5743b41752fa81c91a1d48afb2e5c";

    #[test]
    fn owners_are_32_bytes_of_lowercase_hex() {
        let owner = ServeKey::random().owner();
        assert_eq!(owner.to_string().parse(), Ok(owner.clone()));
        let hex = owner.to_string();
        for bad in [&hex[2..], &hex.to_uppercase(), &format!("{hex}00"), ""] {
            assert_eq!(bad.parse::<Owner>(), Err(InvalidOwner), "{bad}");
        }
    }
}
