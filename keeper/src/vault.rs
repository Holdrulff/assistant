use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as B64};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use p256::ecdsa::SigningKey;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

/// Starts the file, and is checked with the rest of it.
const HEADER: &[u8] = b"keeper-vault-1\n";
const NONCE_SIZE: usize = 24;

/// Has no `Debug` on purpose, so that it cannot be written in a log by mistake.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub name: String,
    pub site: String,
    pub user: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents {
    signer: Zeroizing<String>,
    accounts: Vec<Account>,
}

/// The `VAULT_KEY` of `.env`.
pub struct Key(Zeroizing<[u8; 32]>);

impl Key {
    pub fn from_hex(text: &str) -> Result<Self> {
        ensure!(
            text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()),
            "VAULT_KEY has to be 64 characters from 0 to 9 and a to f"
        );
        let mut key = Zeroizing::new([0; 32]);
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16)?;
        }
        Ok(Self(key))
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random numbers: {e}"))?;
    Ok(bytes)
}

/// The accounts, in one encrypted file that is written whole at each change.
pub struct Vault {
    path: PathBuf,
    cipher: XChaCha20Poly1305,
    signer: SigningKey,
    accounts: Vec<Account>,
}

impl Vault {
    /// Opens the file, or makes it if there is none. One that does not open is left as it is.
    pub fn open(path: &Path, key: Key) -> Result<Self> {
        let cipher = XChaCha20Poly1305::new((&*key.0).into());
        match fs::read(path) {
            Ok(file) => {
                let contents = decrypt(&cipher, &file)?;
                let signer = Zeroizing::new(B64.decode(&*contents.signer)?);
                Ok(Self {
                    path: path.into(),
                    cipher,
                    signer: SigningKey::from_slice(&signer)?,
                    accounts: contents.accounts,
                })
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let signer = Zeroizing::new(random::<32>()?);
                let vault = Self {
                    path: path.into(),
                    cipher,
                    signer: SigningKey::from_slice(&*signer)?,
                    accounts: Vec::new(),
                };
                vault.save()?;
                Ok(vault)
            }
            Err(e) => Err(e).context("could not read the vault"),
        }
    }

    /// Signs the links. Its public half is written in the page.
    pub fn signer(&self) -> &SigningKey {
        &self.signer
    }

    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    /// Says `false`, and changes nothing, if the name is already saved.
    pub fn add(&mut self, account: Account) -> Result<bool> {
        if self.accounts.iter().any(|a| a.name == account.name) {
            return Ok(false);
        }
        self.accounts.push(account);
        if let Err(e) = self.save() {
            self.accounts.pop();
            return Err(e);
        }
        Ok(true)
    }

    /// Says `false` if there is no account with this name.
    pub fn remove(&mut self, name: &str) -> Result<bool> {
        let Some(place) = self.accounts.iter().position(|a| a.name == name) else {
            return Ok(false);
        };
        let removed = self.accounts.remove(place);
        if let Err(e) = self.save() {
            self.accounts.insert(place, removed);
            return Err(e);
        }
        Ok(true)
    }

    /// A stop at any moment leaves the old file or the new one, never half.
    fn save(&self) -> Result<()> {
        let bytes = self.encrypt()?;
        let temporary = self.path.with_extension("new");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary).context("could not save")?;
        file.write_all(&bytes).context("could not save")?;
        file.sync_all().context("could not save")?;
        drop(file);
        fs::rename(&temporary, &self.path).context("could not save")?;
        // Windows cannot open a folder like this. There it is only for the tests.
        if cfg!(unix) {
            let folder = self.path.parent().context("the vault has no folder")?;
            File::open(folder)?.sync_all()?;
        }
        Ok(())
    }

    fn encrypt(&self) -> Result<Vec<u8>> {
        let contents = Contents {
            signer: B64.encode(Zeroizing::new(self.signer.to_bytes())).into(),
            accounts: self.accounts.clone(),
        };
        let secrets: usize = self
            .accounts
            .iter()
            .map(|a| a.name.len() + a.site.len() + a.user.len() + a.password.len())
            .sum();
        // Big enough from the start (JSON writes a byte with up to 6): growing leaves a copy behind.
        let size = 200 + 6 * secrets + 100 * self.accounts.len();
        let mut json = Zeroizing::new(Vec::with_capacity(size));
        serde_json::to_writer(&mut *json, &contents)?;

        let nonce = random::<NONCE_SIZE>()?;
        let sealed = self
            .cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: &json,
                    aad: HEADER,
                },
            )
            .map_err(|_| anyhow!("could not encrypt the vault"))?;
        Ok([HEADER, &nonce, &sealed].concat())
    }
}

fn decrypt(cipher: &XChaCha20Poly1305, file: &[u8]) -> Result<Contents> {
    let (nonce, sealed) = file
        .strip_prefix(HEADER)
        .and_then(|rest| rest.split_first_chunk::<NONCE_SIZE>())
        .context("the vault's file is not one of ours, or is broken")?;
    let json = cipher
        .decrypt(
            nonce.into(),
            Payload {
                msg: sealed,
                aad: HEADER,
            },
        )
        .map_err(|_| anyhow!("the vault does not open: another VAULT_KEY, or a broken file"))?;
    Ok(serde_json::from_slice(&Zeroizing::new(json))?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    /// A folder of its own for each test, erased at the end.
    pub(crate) struct Folder(pub(crate) PathBuf);

    impl Folder {
        pub(crate) fn new(test: &str) -> Self {
            let path = std::env::temp_dir().join(format!("keeper-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        pub(crate) fn file(&self) -> PathBuf {
            self.0.join("vault")
        }
        pub(crate) fn open(&self) -> Vault {
            Vault::open(&self.file(), Key::from_hex(KEY).unwrap()).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn account(name: &str) -> Account {
        Account {
            name: name.into(),
            site: "https://example.com".into(),
            user: "made-up user".to_string().into(),
            password: " made-up \"pássword\"\n".to_string().into(),
        }
    }

    fn names(vault: &Vault) -> Vec<&str> {
        vault.accounts().iter().map(|a| a.name.as_str()).collect()
    }

    #[test]
    fn accounts_and_the_signing_key_are_there_after_a_restart() {
        let folder = Folder::new("restart");
        let mut vault = folder.open();
        let signer = vault.signer().to_bytes();
        assert!(vault.add(account("one")).unwrap());
        assert!(vault.add(account("two")).unwrap());
        drop(vault);

        let vault = folder.open();
        assert_eq!(names(&vault), ["one", "two"]);
        assert_eq!(vault.signer().to_bytes(), signer);
        let saved = &vault.accounts()[0];
        assert_eq!(saved.site, "https://example.com");
        assert_eq!(saved.user.as_str(), "made-up user");
        assert_eq!(saved.password.as_str(), " made-up \"pássword\"\n");
    }

    #[test]
    fn a_saved_name_is_never_replaced() {
        let folder = Folder::new("replace");
        let mut vault = folder.open();
        vault.add(account("one")).unwrap();
        let other = Account {
            password: "other".to_string().into(),
            ..account("one")
        };
        assert!(!vault.add(other).unwrap());
        assert_ne!(folder.open().accounts()[0].password.as_str(), "other");
    }

    #[test]
    fn a_removed_account_is_gone_from_the_file() {
        let folder = Folder::new("remove");
        let mut vault = folder.open();
        vault.add(account("one")).unwrap();
        vault.add(account("two")).unwrap();
        assert!(vault.remove("one").unwrap());
        assert!(!vault.remove("one").unwrap());
        assert_eq!(names(&folder.open()), ["two"]);
    }

    #[test]
    fn the_file_shows_nothing_and_is_never_the_same_twice() {
        let folder = Folder::new("hidden");
        let mut vault = folder.open();
        vault.add(account("one")).unwrap();
        let first = fs::read(folder.file()).unwrap();
        for text in ["made-up", "example.com", "one"] {
            assert!(!first.windows(text.len()).any(|w| w == text.as_bytes()));
        }
        vault.add(account("two")).unwrap();
        vault.remove("two").unwrap();
        let second = fs::read(folder.file()).unwrap();
        assert_eq!(first.len(), second.len());
        assert_ne!(first, second);
    }

    #[test]
    fn a_file_that_does_not_open_is_left_as_it_is() {
        let folder = Folder::new("broken");
        folder.open().add(account("one")).unwrap();
        let good = fs::read(folder.file()).unwrap();

        let wrong = Key::from_hex(&KEY.replace("00", "ff")).unwrap();
        assert!(Vault::open(&folder.file(), wrong).is_err());
        assert_eq!(fs::read(folder.file()).unwrap(), good);

        let mut broken: Vec<Vec<u8>> = vec![vec![], good[..good.len() - 1].to_vec()];
        for place in [0, 10, good.len() / 2, good.len() - 1] {
            let mut changed = good.clone();
            changed[place] ^= 1;
            broken.push(changed);
        }
        for bytes in broken {
            fs::write(folder.file(), &bytes).unwrap();
            let opened = Vault::open(&folder.file(), Key::from_hex(KEY).unwrap());
            assert!(opened.is_err());
            assert_eq!(fs::read(folder.file()).unwrap(), bytes);
        }
    }

    #[test]
    fn what_could_not_be_saved_is_not_shown_as_saved() {
        let folder = Folder::new("full");
        let mut vault = folder.open();
        vault.add(account("one")).unwrap();
        // A folder in the place of the temporary file: nothing can be written there.
        fs::create_dir(folder.0.join("vault.new")).unwrap();
        assert!(vault.add(account("two")).is_err());
        assert!(vault.remove("one").is_err());
        assert_eq!(names(&vault), ["one"]);
        assert_eq!(names(&folder.open()), ["one"]);
    }

    #[test]
    fn what_was_left_by_a_stop_while_saving_does_not_matter() {
        let folder = Folder::new("half");
        folder.open().add(account("one")).unwrap();
        fs::write(folder.0.join("vault.new"), b"half").unwrap();
        let mut vault = folder.open();
        assert_eq!(names(&vault), ["one"]);
        vault.add(account("two")).unwrap();
        assert_eq!(names(&folder.open()), ["one", "two"]);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("mode");
        folder.open();
        let mode = fs::metadata(folder.file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_key_is_64_hex_characters() {
        assert!(Key::from_hex(&KEY.to_uppercase()).is_ok());
        let plus = format!("+0{}", &KEY[2..]);
        for key in [
            "",
            &KEY[1..],
            &format!("{KEY}00"),
            &KEY.replace('a', "g"),
            &plus,
            &"é".repeat(32),
        ] {
            assert!(Key::from_hex(key).is_err(), "{key}");
        }
    }
}
