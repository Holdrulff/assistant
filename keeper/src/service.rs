use crate::{
    link::{Links, Refused},
    vault::{Account, Vault},
};
use anyhow::Result;
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// What agent-browser calls its way of asking another program for a password.
const PLUGIN: &str = "agent-browser.plugin.v1";
const PERMISSION_LIFE: u64 = 60;
/// A sign-in of two pages asks once for the user name and once for the password.
const PERMISSION_ANSWERS: u8 = 2;

/// What the bot may ask. None of these reads a password or a user name.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// The public half of the key that signs the links.
    Key,
    Link {
        to: String,
    },
    Packet {
        packet: String,
    },
    List,
    Remove {
        name: String,
    },
    /// The browser may use this account, for one sign-in.
    Allow {
        name: String,
    },
    /// The sign-in ended.
    End,
}

#[derive(Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum Answer {
    Key { key: String },
    Link { link: String },
    Saved(Shown),
    Accounts { accounts: Vec<Shown> },
    Done,
    NoAccount,
    Refused { why: Refused },
    BadRequest,
    Failed,
}

/// What the bot may know of an account.
#[derive(Serialize)]
struct Shown {
    name: String,
    site: String,
}

impl From<&Account> for Shown {
    fn from(account: &Account) -> Self {
        Self {
            name: account.name.clone(),
            site: account.site.clone(),
        }
    }
}

#[derive(Deserialize)]
struct PluginRequest {
    protocol: String,
    #[serde(rename = "type")]
    kind: String,
    capability: String,
    request: PluginItem,
}

#[derive(Deserialize)]
struct PluginItem {
    #[serde(rename = "itemRef")]
    name: String,
}

#[derive(Serialize)]
struct PluginAnswer<'a> {
    protocol: &'static str,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<Credential<'a>>,
    #[serde(rename = "userMessage", skip_serializing_if = "Option::is_none")]
    message: Option<&'static str>,
}

/// agent-browser types it only on a page of `url`.
#[derive(Serialize)]
struct Credential<'a> {
    username: &'a str,
    password: &'a str,
    url: &'a str,
}

struct Permission {
    name: String,
    until: u64,
    answers: u8,
}

/// What the keeper does, without the doors. `now` is always in seconds since 1970.
pub struct Service {
    vault: Vault,
    links: Links,
    permission: Option<Permission>,
}

impl Service {
    pub fn new(vault: Vault) -> Self {
        Self {
            vault,
            links: Links::default(),
            permission: None,
        }
    }

    /// Erases what has ended, even if nobody asks for anything.
    pub fn expire(&mut self, now: u64) {
        self.links.expire(now);
        self.permission.take_if(|p| now >= p.until);
    }

    /// Answers the bot.
    pub fn bot(&mut self, request: &[u8], now: u64) -> Vec<u8> {
        let answer = match serde_json::from_slice(request) {
            Err(_) => Answer::BadRequest,
            Ok(request) => self.act(request, now).unwrap_or_else(|e| {
                eprintln!("The keeper could not do it: {e:#}");
                Answer::Failed
            }),
        };
        serde_json::to_vec(&answer).expect("only text")
    }

    fn act(&mut self, request: Request, now: u64) -> Result<Answer> {
        Ok(match request {
            Request::Key => Answer::Key {
                key: B64.encode(self.vault.signer().verifying_key().to_sec1_point(false)),
            },
            Request::Link { to } => Answer::Link {
                link: self.links.make(self.vault.signer(), &to, now)?,
            },
            Request::Packet { packet } => match self.links.open(&packet, now) {
                Err(why) => Answer::Refused { why },
                Ok(account) => {
                    let shown = Shown::from(&account);
                    if self.vault.add(account)? {
                        Answer::Saved(shown)
                    } else {
                        Answer::Refused {
                            why: Refused::Taken,
                        }
                    }
                }
            },
            Request::List => Answer::Accounts {
                accounts: self.vault.accounts().iter().map(Shown::from).collect(),
            },
            Request::Remove { name } => {
                self.permission = None;
                found(self.vault.remove(&name)?)
            }
            Request::Allow { name } => {
                let known = self.vault.accounts().iter().any(|a| a.name == name);
                self.permission = known.then_some(Permission {
                    name,
                    until: now + PERMISSION_LIFE,
                    answers: PERMISSION_ANSWERS,
                });
                found(known)
            }
            Request::End => {
                self.permission = None;
                Answer::Done
            }
        })
    }

    /// Answers the browser: one password, if the bot allowed it just before.
    pub fn browser(&mut self, request: &[u8], now: u64) -> Zeroizing<Vec<u8>> {
        let credential = self.credential(request, now);
        let answer = PluginAnswer {
            protocol: PLUGIN,
            success: credential.is_ok(),
            message: credential.as_ref().err().copied(),
            credential: credential.ok(),
        };
        // Big enough from the start: growing leaves a copy behind.
        let mut json = Zeroizing::new(Vec::with_capacity(8 * 1024));
        serde_json::to_writer(&mut *json, &answer).expect("only text");
        json
    }

    fn credential(&mut self, request: &[u8], now: u64) -> Result<Credential<'_>, &'static str> {
        let asked = serde_json::from_slice::<PluginRequest>(request)
            .ok()
            .filter(|r| {
                r.protocol == PLUGIN
                    && r.kind == "credential.resolve"
                    && r.capability == "credential.read"
            })
            .ok_or("the keeper does not know this request")?;
        self.expire(now);
        let name = asked.request.name;
        let account = self.vault.accounts().iter().find(|a| a.name == name);
        let permission = self.permission.as_mut().filter(|p| p.name == name);
        let (Some(account), Some(permission)) = (account, permission) else {
            return Err("the keeper has no permission for this account");
        };
        permission.answers -= 1;
        if permission.answers == 0 {
            self.permission = None;
        }
        Ok(Credential {
            username: &account.user,
            password: &account.password,
            url: &account.site,
        })
    }
}

fn found(found: bool) -> Answer {
    if found {
        Answer::Done
    } else {
        Answer::NoAccount
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        link::tests::{assert_signed, contract_links, now, vectors},
        vault::tests::Folder,
    };
    use serde_json::{Value, json};

    const SECRETS: [&str; 2] = ["made-up user", "pássword"];

    /// The keeper right after making the link of the contract.
    fn service(folder: &Folder) -> Service {
        let mut service = Service::new(folder.open());
        service.links = contract_links(&vectors());
        service
    }

    fn bot(service: &mut Service, request: Value, now: u64) -> Value {
        let answer = service.bot(request.to_string().as_bytes(), now);
        let text = String::from_utf8(answer).unwrap();
        assert!(!SECRETS.iter().any(|s| text.contains(s)), "{text}");
        serde_json::from_str(&text).unwrap()
    }

    fn save_github(service: &mut Service) -> Value {
        let v = vectors();
        bot(
            service,
            json!({"do": "packet", "packet": v["packet"]}),
            now(&v),
        )
    }

    fn ask(name: &str) -> Value {
        json!({
            "protocol": "agent-browser.plugin.v1",
            "type": "credential.resolve",
            "capability": "credential.read",
            "request": {"itemRef": name, "profileName": "any", "url": null},
        })
    }

    fn browser(service: &mut Service, request: Value, now: u64) -> Value {
        serde_json::from_slice(&service.browser(request.to_string().as_bytes(), now)).unwrap()
    }

    fn gives(service: &mut Service, name: &str, now: u64) -> bool {
        let answer = browser(service, ask(name), now);
        assert_eq!(
            answer.get("credential").is_some(),
            answer["success"] == true
        );
        answer["success"] == true
    }

    #[test]
    fn a_packet_becomes_an_account_that_the_bot_sees_without_its_secrets() {
        let folder = Folder::new("service-save");
        let mut service = service(&folder);
        let github = json!({"name": "github", "site": "https://github.com"});
        let saved = json!({"answer": "saved", "name": "github", "site": "https://github.com"});
        assert_eq!(save_github(&mut service), saved);
        let listed = bot(&mut service, json!({"do": "list"}), 0);
        assert_eq!(listed, json!({"answer": "accounts", "accounts": [github]}));

        let again = json!({"answer": "refused", "why": "no_link"});
        assert_eq!(save_github(&mut service), again);
        service.links = contract_links(&vectors());
        let taken = json!({"answer": "refused", "why": "taken"});
        assert_eq!(save_github(&mut service), taken);

        let remove = json!({"do": "remove", "name": "github"});
        assert_eq!(
            bot(&mut service, remove.clone(), 0),
            json!({"answer": "done"})
        );
        assert_eq!(
            bot(&mut service, remove, 0),
            json!({"answer": "no_account"})
        );
    }

    #[test]
    fn makes_links_signed_with_the_key_that_it_shows() {
        let folder = Folder::new("service-link");
        let mut service = Service::new(folder.open());
        let key = bot(&mut service, json!({"do": "key"}), 0)["key"].clone();
        let key = B64.decode(key.as_str().unwrap()).unwrap();
        assert_eq!(key.len(), 65);
        let link = bot(
            &mut service,
            json!({"do": "link", "to": "5500000000000"}),
            100,
        );
        assert_eq!(link["answer"], "link");
        let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&key).unwrap();
        assert_signed(link["link"].as_str().unwrap(), &key);
        let bad = bot(&mut service, json!({"do": "link", "to": "x"}), 100);
        assert_eq!(bad, json!({"answer": "failed"}));
    }

    #[test]
    fn says_when_it_could_not_save() {
        let folder = Folder::new("service-full");
        let mut service = service(&folder);
        std::fs::create_dir(folder.0.join("vault.new")).unwrap();
        assert_eq!(save_github(&mut service), json!({"answer": "failed"}));
    }

    #[test]
    fn other_requests_are_refused() {
        let folder = Folder::new("service-bad");
        let mut service = service(&folder);
        save_github(&mut service);
        for request in [
            json!({"do": "read", "name": "github"}),
            json!({"do": "allow"}),
            json!({"do": "remove", "name": "github", "also": "x"}),
            json!([]),
            ask("github"),
        ] {
            assert_eq!(
                bot(&mut service, request, 0),
                json!({"answer": "bad_request"})
            );
        }
        assert_eq!(service.bot(b"\xff", 0), br#"{"answer":"bad_request"}"#);
    }

    #[test]
    fn the_browser_gets_a_password_only_with_permission_and_twice_at_most() {
        let folder = Folder::new("service-allow");
        let mut service = service(&folder);
        save_github(&mut service);
        assert!(!gives(&mut service, "github", 100));

        let allow = json!({"do": "allow", "name": "github"});
        assert_eq!(
            bot(&mut service, allow.clone(), 100),
            json!({"answer": "done"})
        );
        let answer = browser(&mut service, ask("github"), 100);
        let account = &vectors()["account"];
        let credential = json!({
            "username": account["user"],
            "password": account["password"],
            "url": "https://github.com",
        });
        assert_eq!(answer["credential"], credential);
        assert_eq!(answer["protocol"], "agent-browser.plugin.v1");
        assert!(gives(&mut service, "github", 159));
        assert!(!gives(&mut service, "github", 159));

        // For a minute, and not after the sign-in ended.
        bot(&mut service, allow.clone(), 100);
        assert!(!gives(&mut service, "github", 160));
        bot(&mut service, allow.clone(), 100);
        bot(&mut service, json!({"do": "end"}), 100);
        assert!(!gives(&mut service, "github", 100));
        bot(&mut service, allow, 100);
        service.expire(160);
        assert!(!gives(&mut service, "github", 100));
    }

    #[test]
    fn a_permission_is_for_one_account() {
        let folder = Folder::new("service-one");
        let mut service = service(&folder);
        save_github(&mut service);
        let unknown = bot(&mut service, json!({"do": "allow", "name": "gmail"}), 100);
        assert_eq!(unknown, json!({"answer": "no_account"}));
        let allow = json!({"do": "allow", "name": "github"});
        bot(&mut service, allow.clone(), 100);
        assert!(!gives(&mut service, "gmail", 100));
        // Asking for another one does not use the permission, and one that failed ends it.
        bot(&mut service, json!({"do": "allow", "name": "gmail"}), 100);
        assert!(!gives(&mut service, "github", 100));
        // Nor does it pass to a new account with the name of the one removed.
        bot(&mut service, allow, 100);
        bot(&mut service, json!({"do": "remove", "name": "github"}), 100);
        service.links = contract_links(&vectors());
        save_github(&mut service);
        assert!(!gives(&mut service, "github", 100));
    }

    #[test]
    fn answers_only_what_the_browser_asks_for_a_sign_in() {
        let folder = Folder::new("service-kind");
        let mut service = service(&folder);
        save_github(&mut service);
        bot(&mut service, json!({"do": "allow", "name": "github"}), 100);
        for (field, value) in [
            ("protocol", "agent-browser.plugin.v2"),
            ("type", "credential.list"),
            ("capability", "credential.write"),
        ] {
            let mut request = ask("github");
            request[field] = value.into();
            assert_eq!(browser(&mut service, request, 100)["success"], false);
        }
        assert_eq!(
            browser(&mut service, json!({"do": "list"}), 100)["success"],
            false
        );
        assert!(gives(&mut service, "github", 100));
    }
}
