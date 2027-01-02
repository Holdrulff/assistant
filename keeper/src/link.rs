use crate::{
    sites,
    vault::{Account, random},
};
use anyhow::{Result, ensure};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as B64};
use hpke::{
    Deserializable, Kem as _, OpModeR, Serializable, aead::AesGcm256, kdf::HkdfSha256,
    kem::DhP256HkdfSha256 as Kem, single_shot_open,
};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use serde::Serialize;
use zeroize::Zeroizing;

type PrivateKey = <Kem as hpke::Kem>::PrivateKey;
type EncappedKey = <Kem as hpke::Kem>::EncappedKey;

const LIFE: u64 = 10 * 60;
const ENC_SIZE: usize = 65;
const INSIDE_SIZE: usize = 1024;

/// Why a packet was refused. Says nothing of what was inside.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    /// No link is waiting for it: used, ended by a newer one, or from before a restart.
    NoLink,
    Late,
    /// Changed, cut, or sealed for another link.
    Unreadable,
    Contents,
    Site,
    /// An account with this name is already saved.
    Taken,
}

/// What the page reads. The order of the fields is the one of the contract.
#[derive(Serialize)]
struct Payload<'a> {
    id: &'a str,
    exp: u64,
    key: String,
    to: &'a str,
}

/// A link that waits for its packet. Its key is only here, and is erased with it.
struct Link {
    id: String,
    exp: u64,
    key: PrivateKey,
    payload: String,
}

impl Link {
    fn new(id: [u8; 16], key: PrivateKey, exp: u64, to: &str) -> Result<Self> {
        ensure!(
            (8..=15).contains(&to.len()) && to.bytes().all(|b| b.is_ascii_digit()),
            "the number of the bot is not valid"
        );
        let id = B64.encode(id);
        let payload = B64.encode(serde_json::to_vec(&Payload {
            id: &id,
            exp,
            key: B64.encode(Kem::sk_to_pk(&key).to_bytes()),
            to,
        })?);
        Ok(Self {
            id,
            exp,
            key,
            payload,
        })
    }

    /// What goes after the address of the page.
    fn signed(&self, signer: &SigningKey) -> String {
        let signature: Signature = signer.sign(format!("vault-link-1.{}", self.payload).as_bytes());
        format!("#1.{}.{}", self.payload, B64.encode(signature.to_bytes()))
    }
}

/// At most one link waits at a time.
#[derive(Default)]
pub struct Links {
    waiting: Option<Link>,
}

impl Links {
    /// Makes a link and ends the one before. `now` is in seconds since 1970.
    pub fn make(&mut self, signer: &SigningKey, to: &str, now: u64) -> Result<String> {
        self.waiting = None;
        let (key, _) = Kem::gen_keypair();
        let link = Link::new(random()?, key, now + LIFE, to)?;
        let signed = link.signed(signer);
        self.waiting = Some(link);
        Ok(signed)
    }

    /// Erases the key of a link whose time is over.
    pub fn expire(&mut self, now: u64) {
        self.waiting.take_if(|link| now >= link.exp);
    }

    /// Opens a packet. Who could open it used the link up, even if what is inside is refused.
    pub fn open(&mut self, packet: &str, now: u64) -> Result<Account, Refused> {
        let parts: Vec<_> = packet.split('.').collect();
        let ["vault1", id, sealed] = parts[..] else {
            return Err(Refused::NoLink);
        };
        let link = self.waiting.as_ref().filter(|link| link.id == id);
        let link = link.ok_or(Refused::NoLink)?;
        if now >= link.exp {
            self.waiting = None;
            return Err(Refused::Late);
        }
        let sealed = B64.decode(sealed).map_err(|_| Refused::Unreadable)?;
        let info = format!("vault-packet-1.{}", link.payload);
        let inside = unseal(&link.key, &sealed, info.as_bytes(), b"").ok_or(Refused::Unreadable)?;
        self.waiting = None;
        read(&inside)
    }
}

fn unseal(key: &PrivateKey, sealed: &[u8], info: &[u8], aad: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (enc, text) = sealed.split_at_checked(ENC_SIZE)?;
    let enc = EncappedKey::from_bytes(enc).ok()?;
    single_shot_open::<AesGcm256, HkdfSha256, Kem>(&OpModeR::Base, key, &enc, info, text, aad)
        .ok()
        .map(Zeroizing::new)
}

/// Two bytes with the length, the JSON, and zeros to the end.
fn read(inside: &[u8]) -> Result<Account, Refused> {
    let (length, rest) = inside.split_first_chunk().ok_or(Refused::Contents)?;
    let (json, padding) = rest
        .split_at_checked(u16::from_be_bytes(*length).into())
        .ok_or(Refused::Contents)?;
    // serde also reads a struct from a list, which the contract does not have.
    if inside.len() != INSIDE_SIZE || padding.iter().any(|b| *b != 0) || !json.starts_with(b"{") {
        return Err(Refused::Contents);
    }
    let account: Account = serde_json::from_slice(json).map_err(|_| Refused::Contents)?;
    if !sites::is_name(&account.name) || account.user.is_empty() || account.password.is_empty() {
        return Err(Refused::Contents);
    }
    let site = account.site.as_str();
    if !sites::is_origin(site)
        || sites::is_never(site)
        || sites::known(&account.name).is_some_and(|known| known != site)
    {
        return Err(Refused::Site);
    }
    Ok(account)
}

#[cfg(test)]
impl Links {
    fn with(link: Link) -> Self {
        Self {
            waiting: Some(link),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as B64};
    use hpke::Deserializable;
    use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
    use serde_json::Value;

    const BOT: &str = "5500000000000";

    pub(crate) fn vectors() -> Value {
        serde_json::from_str(include_str!("../contract-vectors.json")).unwrap()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        B64.decode(value.as_str().unwrap()).unwrap()
    }

    pub(crate) fn now(v: &Value) -> u64 {
        v["now"].as_u64().unwrap()
    }

    fn signer(v: &Value) -> SigningKey {
        SigningKey::from_slice(&bytes(&v["signer"]["private"])).unwrap()
    }

    /// The link of the contract, as if the keeper had just made it.
    fn contract_link(v: &Value) -> Link {
        let payload = v["link"].as_str().unwrap().split('.').nth(1).unwrap();
        let payload: Value = serde_json::from_slice(&B64.decode(payload).unwrap()).unwrap();
        let id = bytes(&payload["id"]).try_into().unwrap();
        let key = PrivateKey::from_bytes(&bytes(&v["one_time"]["private"])).unwrap();
        Link::new(id, key, payload["exp"].as_u64().unwrap(), BOT).unwrap()
    }

    pub(crate) fn contract_links(v: &Value) -> Links {
        Links::with(contract_link(v))
    }

    pub(crate) fn assert_signed(link: &str, key: &VerifyingKey) {
        let (payload, signature) = link.strip_prefix("#1.").unwrap().split_once('.').unwrap();
        let signature = Signature::from_slice(&B64.decode(signature).unwrap()).unwrap();
        let signed = format!("vault-link-1.{payload}");
        key.verify(signed.as_bytes(), &signature).unwrap();
    }

    #[test]
    fn opens_the_test_values_of_the_authors_of_the_standard() {
        let v: Value = serde_json::from_str(include_str!("../hpke-cfrg.json")).unwrap();
        let hex = |name: &str| -> Vec<u8> {
            let text = v[name].as_str().unwrap();
            (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect()
        };
        let key = PrivateKey::from_bytes(&hex("skRm")).unwrap();
        let sealed = [hex("enc"), hex("ct")].concat();
        let opened = unseal(&key, &sealed, &hex("info"), &hex("aad"));
        assert_eq!(opened.map(|o| o.to_vec()), Some(hex("pt")));
    }

    #[test]
    fn writes_the_link_exactly_as_the_contract() {
        let v = vectors();
        let payload = v["link"].as_str().unwrap().split('.').nth(1).unwrap();
        assert_eq!(contract_link(&v).payload, payload);
    }

    #[test]
    fn opens_the_packet_of_the_contract_once() {
        let v = vectors();
        let mut links = contract_links(&v);
        let packet = v["packet"].as_str().unwrap();
        let account = links.open(packet, now(&v)).ok().unwrap();
        assert_eq!(account.name, v["account"]["name"]);
        assert_eq!(account.site, v["account"]["site"]);
        assert_eq!(account.user.as_str(), v["account"]["user"]);
        assert_eq!(account.password.as_str(), v["account"]["password"]);
        assert_eq!(links.open(packet, now(&v)).err(), Some(Refused::NoLink));
    }

    #[test]
    fn refuses_every_bad_packet_of_the_contract() {
        let v = vectors();
        for (why, packet) in v["bad_packets"].as_object().unwrap() {
            let expected = match why.as_str() {
                "other version" | "other id" => Refused::NoLink,
                "sealed for another link"
                | "one byte of the key changed"
                | "one byte changed"
                | "cut" => Refused::Unreadable,
                "known name with another site" | "bad site" | "site never accepted" => {
                    Refused::Site
                }
                _ => Refused::Contents,
            };
            // What opened used the key up. What did not open leaves it for the real packet.
            let used_up = matches!(expected, Refused::Site | Refused::Contents);
            let mut links = contract_links(&v);
            let refused = links.open(packet.as_str().unwrap(), now(&v)).err();
            assert_eq!(refused, Some(expected), "{why}");
            let good = links.open(v["packet"].as_str().unwrap(), now(&v));
            assert_eq!(good.is_err(), used_up, "{why}");
        }
    }

    #[test]
    fn a_link_ends_at_its_time() {
        let v = vectors();
        let packet = v["packet"].as_str().unwrap();
        let end = now(&v) + 600;
        assert!(contract_links(&v).open(packet, end - 1).is_ok());
        let mut links = contract_links(&v);
        assert_eq!(links.open(packet, end).err(), Some(Refused::Late));
        assert_eq!(links.open(packet, now(&v)).err(), Some(Refused::NoLink));
        let mut links = contract_links(&v);
        links.expire(end - 1);
        assert!(links.open(packet, now(&v)).is_ok());
        let mut links = contract_links(&v);
        links.expire(end);
        assert_eq!(links.open(packet, now(&v)).err(), Some(Refused::NoLink));
    }

    #[test]
    fn each_link_is_new_signed_and_ends_the_one_before() {
        let v = vectors();
        let signer = signer(&v);
        let mut links = contract_links(&v);
        let first = links.make(&signer, BOT, now(&v)).unwrap();
        assert_signed(&first, signer.verifying_key());
        let packet = v["packet"].as_str().unwrap();
        assert_eq!(links.open(packet, now(&v)).err(), Some(Refused::NoLink));

        let second = links.make(&signer, BOT, now(&v)).unwrap();
        let fields = |link: &str| -> Value {
            let payload = link.split('.').nth(1).unwrap();
            serde_json::from_slice(&B64.decode(payload).unwrap()).unwrap()
        };
        let (first, second) = (fields(&first), fields(&second));
        assert_eq!(second["exp"], now(&v) + 600);
        assert_eq!(second["to"], BOT);
        assert_ne!(first["id"], second["id"]);
        assert_ne!(first["key"], second["key"]);
    }

    #[test]
    fn makes_no_link_to_a_bad_number() {
        let v = vectors();
        for to in ["", "1234567", "+5500000000000", "1234567890123456"] {
            let made = Links::default().make(&signer(&v), to, now(&v));
            assert!(made.is_err(), "{to}");
        }
    }
}
