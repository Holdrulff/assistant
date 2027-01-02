//! Two Unix sockets, one for the bot and one for the browser. Linux says who is on each side.

use crate::service::Service;
use anyhow::{Context, Result, ensure};
use rustix::net::sockopt::socket_peercred;
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

/// A packet has about 1,500 bytes, and a password has at most 1,000.
const MOST: u64 = 16 * 1024;
const PATIENCE: Duration = Duration::from_secs(5);

/// Lets in only one Linux user.
pub struct Door {
    listener: UnixListener,
    guest: u32,
}

impl Door {
    pub fn open(path: &Path, guest: u32) -> Result<Self> {
        match fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e).context("an old door"),
            _ => {}
        }
        let listener = UnixListener::bind(path).context("could not open a door")?;
        // The folder keeps the others out, and each guest is checked.
        fs::set_permissions(path, fs::Permissions::from_mode(0o666))?;
        Ok(Self { listener, guest })
    }

    fn answer_one(&self, act: impl FnOnce(&[u8]) -> Zeroizing<Vec<u8>>) -> Result<()> {
        let (mut stream, _) = self.listener.accept()?;
        check(&stream, self.guest)?;
        let request = read(&mut stream)?;
        stream.write_all(&act(&request))?;
        Ok(())
    }

    fn answer_all(&self, mut act: impl FnMut(&[u8]) -> Zeroizing<Vec<u8>>) -> ! {
        loop {
            if let Err(e) = self.answer_one(&mut act) {
                eprintln!("The keeper did not answer: {e:#}");
                // So that an error that repeats does not take the whole processor.
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn check(stream: &UnixStream, expected: u32) -> Result<()> {
    let user = socket_peercred(stream)?.uid.as_raw();
    ensure!(user == expected, "user {user} is on the other side");
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    Ok(())
}

/// Reads until the other side says that it ended.
fn read(stream: &mut UnixStream) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(MOST as usize + 1));
    stream.take(MOST + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MOST, "too long");
    Ok(bytes)
}

/// Asks the keeper, after checking that `keeper` is really who answers.
pub fn ask(door: &Path, keeper: u32, request: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let mut stream = UnixStream::connect(door).context("the keeper is not there")?;
    check(&stream, keeper)?;
    stream.write_all(request)?;
    stream.shutdown(Shutdown::Write)?;
    read(&mut stream)
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.expect("the clock is before 1970").as_secs()
}

/// Answers at both doors, and erases what ends.
pub fn serve(service: Service, bot: Door, browser: Door) -> ! {
    let service = Arc::new(Mutex::new(service));
    let ours = service.clone();
    thread::spawn(move || {
        bot.answer_all(|request| ours.lock().unwrap().bot(request, now()).into())
    });
    let ours = service.clone();
    thread::spawn(move || {
        browser.answer_all(|request| ours.lock().unwrap().browser(request, now()))
    });
    loop {
        thread::sleep(Duration::from_secs(1));
        service.lock().unwrap().expire(now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::Folder;
    use rustix::process::geteuid;

    fn me() -> u32 {
        geteuid().as_raw()
    }

    #[test]
    fn both_doors_answer_and_each_knows_only_its_requests() {
        let folder = Folder::new("doors");
        let (bot, browser) = (folder.0.join("bot"), folder.0.join("browser"));
        // As after a restart, when the old ones are still there.
        drop(Door::open(&bot, me()).unwrap());
        let doors = [&bot, &browser].map(|path| Door::open(path, me()).unwrap());
        let service = Service::new(folder.open());
        let [first, second] = doors;
        thread::spawn(move || serve(service, first, second));

        let list = br#"{"do":"list"}"#;
        let answer = ask(&bot, me(), list).unwrap();
        assert_eq!(&**answer, br#"{"answer":"accounts","accounts":[]}"#);
        let answer = ask(&browser, me(), list).unwrap();
        assert!(String::from_utf8_lossy(&answer).contains(r#""success":false"#));
    }

    #[test]
    fn a_request_that_is_too_long_is_not_even_read_by_the_keeper() {
        let folder = Folder::new("long");
        let path = folder.0.join("door");
        let door = Door::open(&path, me()).unwrap();
        for (size, answered) in [(MOST, true), (MOST + 1, false)] {
            let path = path.clone();
            let asking = thread::spawn(move || ask(&path, me(), &vec![b' '; size as usize]));
            let mut acted = false;
            let _ = door.answer_one(|_| {
                acted = true;
                Vec::new().into()
            });
            let _ = asking.join().unwrap();
            assert_eq!(acted, answered);
        }
    }

    #[test]
    fn another_user_gets_nothing() {
        let folder = Folder::new("guest");
        let path = folder.0.join("door");
        let door = Door::open(&path, me() + 1).unwrap();
        let asking = thread::spawn(move || ask(&path, me(), b"{}"));
        let mut acted = false;
        let answered = door.answer_one(|_| {
            acted = true;
            b"secret".to_vec().into()
        });
        assert!(answered.is_err() && !acted);
        assert!(
            !asking
                .join()
                .unwrap()
                .is_ok_and(|answer| !answer.is_empty())
        );
    }

    #[test]
    fn asks_nothing_of_who_is_not_the_keeper() {
        let folder = Folder::new("false-keeper");
        let path = folder.0.join("door");
        let door = Door::open(&path, me()).unwrap();
        let asked = ask(&path, me() + 1, b"a sealed packet");
        assert!(asked.is_err());
        let mut heard = Vec::new();
        let _ = door.answer_one(|request| {
            heard = request.to_vec();
            Vec::new().into()
        });
        assert!(heard.is_empty());
    }

    #[test]
    fn who_says_nothing_does_not_hold_the_door() {
        let folder = Folder::new("silent");
        let path = folder.0.join("door");
        let door = Door::open(&path, me()).unwrap();
        let _silent = UnixStream::connect(&path).unwrap();
        assert!(door.answer_one(|_| Vec::new().into()).is_err());
    }
}
