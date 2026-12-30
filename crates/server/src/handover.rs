//! How a connected app hands a Google sign-in to its server, also over plain `http` on the home
//! network. See docs/calendars.md.
//!
//! The server makes a key pair for one upload, the app makes its own, and the sign-in is sealed
//! with what only those two can compute (X25519, HKDF-SHA256, AES-256-GCM). Both also compute a
//! short code from the two public keys. The person types the app's code into the server's page:
//! someone in between, who swapped a key, makes the codes differ.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::agreement::{EphemeralPrivateKey, UnparsedPublicKey, X25519, agree_ephemeral};
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::hkdf::{HKDF_SHA256, Salt};
use aws_lc_rs::rand::{SystemRandom, fill};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};

const PURPOSE: &[u8] = b"todo-hub google handover v1";
/// The characters of a code: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LENGTH: usize = 12;

/// The server's half, for one upload.
#[derive(Serialize, Deserialize)]
pub struct Offer {
    pub id: String,
    pub key: String,
}

/// The app's half and the sealed sign-in.
#[derive(Serialize, Deserialize)]
pub struct Upload {
    pub id: String,
    pub key: String,
    pub nonce: String,
    pub sealed: String,
}

/// The code of two public keys, as `XXXX-XXXX-XXXX`.
fn code(server: &[u8], app: &[u8]) -> String {
    let all = [PURPOSE, server, app].concat();
    let hash = digest(&SHA256, &all);
    let letters: Vec<char> = hash.as_ref()[..CODE_LENGTH]
        .iter()
        .map(|byte| char::from(ALPHABET[usize::from(byte % 32)]))
        .collect();
    letters
        .chunks(4)
        .map(|group| group.iter().collect())
        .collect::<Vec<String>>()
        .join("-")
}

/// What a person typed, as a code is written.
pub(crate) fn typed_code(typed: &str) -> String {
    typed
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

struct Pair {
    private: EphemeralPrivateKey,
    public: Vec<u8>,
}

fn pair() -> Option<Pair> {
    let private = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).ok()?;
    let public = private.compute_public_key().ok()?.as_ref().to_vec();
    Some(Pair { private, public })
}

/// The key both sides reach, bound to both public keys.
fn shared(
    private: EphemeralPrivateKey,
    peer: &[u8],
    server: &[u8],
    app: &[u8],
) -> Option<LessSafeKey> {
    let peer = UnparsedPublicKey::new(&X25519, peer);
    agree_ephemeral(private, peer, (), |secret| {
        let extracted = Salt::new(HKDF_SHA256, PURPOSE).extract(secret);
        let info = [server, app];
        let expanded = extracted.expand(&info, &AES_256_GCM).map_err(drop)?;
        Ok(LessSafeKey::new(UnboundKey::from(expanded)))
    })
    .ok()
}

/// The app's side: seals `secret` for the server's offer. Returns what to send and the code.
pub fn seal(offer: &Offer, secret: &[u8]) -> Option<(Upload, String)> {
    let server = BASE64.decode(offer.key.as_bytes()).ok()?;
    let mine = pair()?;
    let key = shared(mine.private, &server, &server, &mine.public)?;
    let mut nonce = [0; NONCE_LEN];
    fill(&mut nonce).ok()?;
    let mut sealed = secret.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut sealed,
    )
    .ok()?;
    let upload = Upload {
        id: offer.id.clone(),
        key: BASE64.encode(&mine.public),
        nonce: BASE64.encode(&nonce),
        sealed: BASE64.encode(&sealed),
    };
    Some((upload, code(&server, &mine.public)))
}

/// The server's side of one upload. It opens one message.
pub struct ServerKey(Pair);

impl ServerKey {
    pub fn new() -> Option<Self> {
        pair().map(Self)
    }

    pub fn public(&self) -> String {
        BASE64.encode(&self.0.public)
    }

    /// The sealed bytes opened, and the code to compare.
    pub fn open(self, upload: &Upload) -> Option<(Vec<u8>, String)> {
        let app = BASE64.decode(upload.key.as_bytes()).ok()?;
        let nonce = BASE64.decode(upload.nonce.as_bytes()).ok()?;
        let mut sealed = BASE64.decode(upload.sealed.as_bytes()).ok()?;
        let key = shared(self.0.private, &app, &self.0.public, &app)?;
        let nonce = Nonce::try_assume_unique_for_key(&nonce).ok()?;
        let open = key.open_in_place(nonce, Aad::empty(), &mut sealed).ok()?;
        Some((open.to_vec(), code(&self.0.public, &app)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(key: &ServerKey) -> Offer {
        Offer {
            id: "1".to_owned(),
            key: key.public(),
        }
    }

    #[test]
    fn only_the_server_opens_it_and_a_swapped_key_changes_the_code() {
        let secret = todo_hub_calendars::fake::password();
        let server = ServerKey::new().unwrap();
        let (upload, shown) = seal(&offer(&server), secret.as_bytes()).unwrap();
        assert!(!upload.sealed.contains(&secret));
        assert_eq!(shown.len(), 14);

        let other = ServerKey::new().unwrap();
        assert!(other.open(&upload).is_none(), "another key opened it");

        let server = ServerKey::new().unwrap();
        let (upload, shown) = seal(&offer(&server), secret.as_bytes()).unwrap();
        let (open, there) = server.open(&upload).unwrap();
        assert_eq!(open, secret.as_bytes());
        assert_eq!(shown, there);

        // Someone in between gives the app a key of its own and seals again for the server:
        // the server's code is not the app's.
        let server = ServerKey::new().unwrap();
        let between = ServerKey::new().unwrap();
        let (to_between, app_code) = seal(&offer(&between), secret.as_bytes()).unwrap();
        let (stolen, _) = between.open(&to_between).unwrap();
        let (again, _) = seal(&offer(&server), &stolen).unwrap();
        let (_, server_code) = server.open(&again).unwrap();
        assert_ne!(app_code, server_code);
    }

    #[test]
    fn a_key_that_gives_a_known_secret_is_refused() {
        // A point of low order: the shared secret would be all zeroes, so anyone would know it.
        let weak = BASE64.encode(&[0; 32]);
        let offer = Offer {
            id: "1".to_owned(),
            key: weak.clone(),
        };
        assert!(seal(&offer, b"words").is_none());
        let server = ServerKey::new().unwrap();
        let (mut upload, _) = seal(&self::offer(&server), b"words").unwrap();
        upload.key = weak;
        assert!(server.open(&upload).is_none());
    }

    #[test]
    fn a_changed_message_does_not_open() {
        let server = ServerKey::new().unwrap();
        let (mut upload, _) = seal(&offer(&server), b"words").unwrap();
        upload.sealed = BASE64.encode(b"something else entirely, long enough");
        assert!(server.open(&upload).is_none());
    }

    #[test]
    fn a_code_is_read_however_it_is_typed() {
        assert_eq!(typed_code(" ab12-cd34 ef56"), "AB12CD34EF56");
    }
}
