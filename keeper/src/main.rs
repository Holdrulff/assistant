//! Only runs in the container. `container/start-keeper` puts the walls up first.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("The keeper only runs in the container.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod linux {
    use anyhow::{Context, Result, bail};
    use keeper::{
        doors::{Door, ask, serve},
        service::Service,
        vault::{Key, Vault},
    };
    use rustix::process::{DumpableBehavior, Resource, Rlimit, set_dumpable_behavior, setrlimit};
    use std::{
        io::{Read, Write, stdin, stdout},
        path::Path,
    };
    use zeroize::Zeroizing;

    // The same as in the Dockerfile.
    const BOT: u32 = 10001;
    const BROWSER: u32 = 10002;
    const KEEPER: u32 = 10004;
    const BOT_DOOR: &str = "/run/keeper/bot/door";
    const BROWSER_DOOR: &str = "/run/keeper/browser/door";
    const VAULT: &str = "/var/lib/keeper/vault";

    pub fn main() -> Result<()> {
        match std::env::args().nth(1).as_deref() {
            Some("serve") => start(),
            Some("key") => show_key(),
            Some("plugin") => plugin(),
            _ => bail!("use: keeper serve | key | plugin"),
        }
    }

    /// Reads `VAULT_KEY` from its input, so that it is in no argument or environment.
    fn start() -> Result<()> {
        hide_memory()?;
        // With one door stopped and the other open it would only look alive.
        std::panic::set_hook(Box::new(|panic| {
            eprintln!("The keeper stopped: {:?}", panic.location());
            std::process::exit(1);
        }));
        let mut key = Zeroizing::new(String::with_capacity(128));
        stdin().take(65).read_to_string(&mut key)?;
        let vault = Vault::open(Path::new(VAULT), Key::from_hex(&key)?)?;
        let bot = Door::open(Path::new(BOT_DOOR), BOT)?;
        let browser = Door::open(Path::new(BROWSER_DOOR), BROWSER)?;
        serve(Service::new(vault), bot, browser)
    }

    /// No copy of the memory on the disk, and nobody else reads it through `/proc`.
    fn hide_memory() -> Result<()> {
        let none = Rlimit {
            current: Some(0),
            maximum: Some(0),
        };
        setrlimit(Resource::Core, none)?;
        set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
        Ok(())
    }

    /// For the page: `docker compose exec -u bot assistant keeper key`.
    fn show_key() -> Result<()> {
        let answer = ask(Path::new(BOT_DOOR), KEEPER, br#"{"do":"key"}"#)?;
        let answer: serde_json::Value = serde_json::from_slice(&answer)?;
        println!("{}", answer["key"].as_str().context("no key")?);
        Ok(())
    }

    /// What agent-browser runs to ask for a password.
    fn plugin() -> Result<()> {
        let mut request = Vec::new();
        stdin().take(16 * 1024).read_to_end(&mut request)?;
        let answer = ask(Path::new(BROWSER_DOOR), KEEPER, &request)?;
        stdout().write_all(&answer)?;
        Ok(())
    }
}
