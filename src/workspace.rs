//! The room where scripts run: see container/workspace. Another user lives there, and whatever
//! comes from it may be forged by a script.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::timeout;

const DOOR: &str = "UNIX-CONNECT:/run/maker/door,retry=25,interval=0.2";

/// The door gives up after 40, and may first have to finish a script that nobody waits for.
const WAIT: Duration = Duration::from_secs(100);
const MAX_ANSWER: u64 = 21 * 1024 * 1024;

/// How a script ended.
#[derive(Clone, Debug, Default)]
pub struct Ran {
    pub exit: i32,
    /// Stopped for taking too long.
    pub late: bool,
    pub output: String,
    /// What is in the folder now, with sizes.
    pub files: Vec<(String, u64)>,
}

#[async_trait(?Send)]
pub trait Workspace {
    async fn clear(&self) -> Result<()>;
    async fn put(&self, name: &str, bytes: &[u8]) -> Result<()>;
    async fn run(&self, script: &str) -> Result<Ran>;
    /// Saves a spreadsheet with the result of each formula. Returns some of its rows.
    async fn recalculate(&self, name: &str) -> Result<String>;
    async fn get(&self, name: &str) -> Result<Vec<u8>>;
}

#[derive(Deserialize)]
struct Answer {
    ok: bool,
    #[serde(default)]
    why: String,
    #[serde(default)]
    exit: i32,
    #[serde(default)]
    late: bool,
    #[serde(default)]
    files: Vec<(String, u64)>,
    size: usize,
}

pub struct Room;

impl Room {
    async fn ask(&self, what: &str, name: &str, body: &[u8]) -> Result<(Answer, Vec<u8>)> {
        let done = timeout(WAIT, talk(what, name, body)).await;
        let bytes = done.context("the workspace does not answer")??;
        read_answer(&bytes)
    }
}

async fn talk(what: &str, name: &str, body: &[u8]) -> Result<Vec<u8>> {
    let mut door = Command::new("socat")
        .args(["-t", "100", "-", DOOR])
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("the workspace only works in the container")?;
    let head = json!({ "do": what, "name": name, "size": body.len() });
    let mut stdin = door.stdin.take().context("no input")?;
    stdin.write_all(format!("{head}\n").as_bytes()).await?;
    stdin.write_all(body).await?;
    drop(stdin);
    let mut answer = Vec::new();
    // A script could answer in its place, and never stop.
    let stdout = door.stdout.take().context("no output")?;
    stdout.take(MAX_ANSWER).read_to_end(&mut answer).await?;
    Ok(answer)
}

fn read_answer(bytes: &[u8]) -> Result<(Answer, Vec<u8>)> {
    let line = bytes.iter().position(|byte| *byte == b'\n');
    let (head, body) = bytes.split_at(line.context("the workspace stopped")?);
    let answer: Answer = serde_json::from_slice(head).context("the workspace answered wrong")?;
    if !answer.ok {
        bail!("{}", answer.why.chars().take(300).collect::<String>());
    }
    let body = &body[1..];
    if body.len() != answer.size {
        bail!("the workspace stopped in the middle");
    }
    Ok((answer, body.to_vec()))
}

#[async_trait(?Send)]
impl Workspace for Room {
    async fn clear(&self) -> Result<()> {
        self.ask("clear", "", b"").await.map(|_| ())
    }

    async fn put(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.ask("put", name, bytes).await.map(|_| ())
    }

    async fn run(&self, script: &str) -> Result<Ran> {
        let (answer, output) = self.ask("run", "", script.as_bytes()).await?;
        Ok(Ran {
            exit: answer.exit,
            late: answer.late,
            output: String::from_utf8_lossy(&output).into_owned(),
            files: answer.files,
        })
    }

    async fn recalculate(&self, name: &str) -> Result<String> {
        let (_, rows) = self.ask("recalculate", name, b"").await?;
        Ok(String::from_utf8_lossy(&rows).into_owned())
    }

    async fn get(&self, name: &str) -> Result<Vec<u8>> {
        Ok(self.ask("get", name, b"").await?.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_room_answers() {
        let good = b"{\"ok\": true, \"exit\": 1, \"files\": [[\"a.csv\", 3]], \"size\": 3}\na\nb";
        let (answer, body) = read_answer(good).unwrap();
        assert_eq!((answer.exit, body.as_slice()), (1, &b"a\nb"[..]));
        assert_eq!(answer.files, [("a.csv".to_string(), 3)]);
    }

    #[test]
    fn a_strange_answer_is_an_error() {
        for bad in [
            &b""[..],
            b"{}",
            b"{}\n",
            b"hi\n",
            b"{\"ok\": true, \"size\": 9}\nshort",
            b"{\"ok\": false, \"why\": \"too big\", \"size\": 0}\n",
        ] {
            assert!(read_answer(bad).is_err());
        }
    }
}
