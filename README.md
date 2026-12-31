# Personal assistant

[![CI](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml/badge.svg)](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml)

A Rust harness that talks to me over WhatsApp using DeepSeek, with memory. Current stage: **2, WhatsApp**. The full plan is in [PERSONAL_HARNESS_SPEC.md](PERSONAL_HARNESS_SPEC.md).

> It uses an unofficial client. This may break WhatsApp's terms and the number may be suspended. Link a secondary number, never your main one.

## Use

1. Copy `.env.example` to `.env` and fill in:
   - `DEEPSEEK_API_KEY`
   - `ALLOWED_WHATSAPP_NUMBER`: your main number, the one you write from. The bot answers only to it.
2. Start it and wait for the QR code:

```powershell
docker compose up --build
```

3. On the **bot number's** phone: WhatsApp > Linked devices > Link a device. Scan the QR code. You only need to do this once.
4. From your main number, send a text message to the bot's number.

The bot replies in the language you write in. To change how it behaves, set `SYSTEM_PROMPT` in `.env`.

Ctrl+C stops it. To run it in the background, use `docker compose up -d`; to see what is going on, `docker compose logs -f`.

To chat without WhatsApp (`/quit` leaves):

```powershell
docker compose run --rm assistant terminal
```

To erase the memory **and the WhatsApp link** (this cannot be undone):

```powershell
docker compose down -v
```

## Ban protection

Nothing guarantees the number will not be banned: the library is not official. The bot lowers the risk like this:

- It answers only you, never starts a conversation, and ignores groups and status updates.
- It waits 10 to 15 s before each answer, up to 60 per hour and 300 per day (`MAX_SENDS_PER_HOUR`, `MAX_SENDS_PER_DAY`). Past that, the answer waits; it is not lost. These numbers are our choice: WhatsApp does not publish its own.
- It does not repeat a failed send, and stops after 3 failures in a row.
- It stops at once if WhatsApp reports a ban, a restriction, a 463 refusal or a duplicate session. **Do not start it again before checking WhatsApp on the bot's phone**: insisting makes it worse.

Docker does not restart the bot by itself, on purpose. Do not add `restart: always`.

## Test

No key and no cost, with a fake model and server. GitHub runs the same on every pull request, plus formatting and `clippy`.

```powershell
docker build --target test --progress plain .
```

## Pull requests

`main` only changes through a pull request. On each one, a NVIDIA model reads the diff and leaves a comment (`.github/workflows/review.yml`). It needs the `NVIDIA_API_KEY` secret, can be wrong, and does not block the merge.

## How the code is split

| File | Does |
|---|---|
| `src/main.rs` | Puts the parts together and picks WhatsApp or terminal |
| `src/whatsapp.rs` | Connection, QR code, sender filter and stopping on a ban |
| `src/inbox.rs` | Inbox: each received message and its state |
| `src/worker.rs` | Answers the inbox, one message at a time |
| `src/pacer.rs` | Send limits per hour and per day |
| `src/terminal.rs` | Chat without WhatsApp |
| `src/harness.rs` | Joins memory, model and spending cap |
| `src/llm.rs` | Talks to DeepSeek |
| `src/memory.rs` | Messages and spending in SQLite |
| `src/config.rs` | Reads the settings from the environment |

Tests are at the end of each file. The memory tests are in `harness.rs`, which uses it for real.

## Cost

- Default cap: US$ 0.10 per day. The day turns at midnight UTC (9 pm in Brasilia).
- Before each call, the worst possible cost is reserved; afterwards, it is replaced by the real one. If the call fails, the reservation stays, because DeepSeek may have charged for it.
- The default prices are the peak ones and ignore the cache discount, so real spending tends to be lower. Check the [current prices](https://api-docs.deepseek.com/quick_start/pricing/).

## What happens when something fails

- **Repeated message:** it enters only once.
- **The program died before answering:** the message is saved and gets answered when it comes back.
- **The program died while sending:** there is no way to know if it arrived. It is marked `failed` and not sent again, so it never arrives twice.
- **DeepSeek failed:** you get a short notice, always in English; the details are in the log.

## Current limits

- Text messages only. Audio, images and files are ignored.
- No tools yet.
- The model sees the last 12 messages. Older ones stay in the database, but it does not read them.
- It does not come back by itself when the PC restarts: run `docker compose up -d`.
- The database and the WhatsApp link are stored unencrypted in the Docker volume.
