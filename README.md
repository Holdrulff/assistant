# Personal assistant

[![CI](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml/badge.svg)](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml)

A Rust harness that talks to me and my saved contacts over WhatsApp using DeepSeek, with memory. Current stage: **2, WhatsApp**. The full plan is in [PERSONAL_HARNESS_SPEC.md](PERSONAL_HARNESS_SPEC.md).

> It uses an unofficial client. This may break WhatsApp's terms and the number may be suspended. Link a secondary number, never your main one.

## Use

1. Copy `.env.example` to `.env` and fill in:
   - `DEEPSEEK_API_KEY`
   - `ALLOWED_WHATSAPP_NUMBER`: your main number, the one you write from. Only this number can give the bot commands.
2. Start it and wait for the QR code:

```powershell
docker compose up --build
```

3. On the **bot number's** phone: WhatsApp > Linked devices > Link a device. Scan the QR code. You only need to do this once.
4. From your main number, send a text message to the bot's number.

If you send several messages in a row, the bot waits for you to stop and answers them together. It replies in the language you write in. To change how it behaves, set `SYSTEM_PROMPT` in `.env`.

### Who gets answers

The bot answers you and **every contact saved on the bot's phone**. It ignores everyone else, groups and status updates. Saving or deleting a contact on that phone is how you let someone in or out.

- Each person has a separate conversation and memory. A contact never sees yours, and the bot tells the model not to speak for you.
- What contacts write also goes to DeepSeek, and the bot keeps facts about them. Let them know they are talking to an AI that remembers.
- One contact can send 20 messages per hour; the rest is ignored. All contacts together can use half of the daily budget.

### Memory

The bot remembers in three ways, all in its own SQLite database:

- **Conversation:** the latest 12 messages go to the model every time.
- **Facts:** short notes about the person, such as work, family, appointments and how they like to be answered. The model saves them by itself, without saying so, and sees them in every conversation. When something changes, the new fact takes the place of the old one.
- **Search:** the model can look through every older message. It matches words, not meaning.

Use `/memory` now and then to see what it saved about you: it can get things wrong. It is told never to save passwords, codes or card numbers, but **do not send them**: the messages themselves are kept and go to DeepSeek. To be warned about a date, ask for a reminder.

### Reminders

Ask in your own words: "remind me tomorrow at 9 to call the dentist", "every weekday at 7...". Only you can, not your contacts.

- It can repeat every day, every weekday, every week or every month.
- It may arrive a few minutes late, because the bot does one thing at a time and respects the send limits.
- If the bot was off, it sends the reminder when it comes back and says for when it was.
- If a send fails or is cut, it tries once more and says you may have received it before.
- Sending one does not call the model, so it costs nothing.

### Commands

Only you can use them, and only as a message of their own. Contacts listed in `TRUSTED_NUMBERS` (`.env`) can use `/instinct`, and nothing else; they must also be saved on the bot's phone.

| Command | Does |
|---|---|
| `/cost` | Shows what was spent today |
| `/forget` | Erases your conversation with the bot, but not the facts (this cannot be undone) |
| `/memory` | Lists the facts the bot knows about you |
| `/memory forget <number>` | Erases one fact. `all` erases every fact (this cannot be undone) |
| `/tasks` | Lists the reminders to come |
| `/tasks cancel <number>` | Cancels one |
| `/instinct <task>` | Sends the task to Instinct and brings its replies back to you |

`/instinct` needs Instinct's number in `INSTINCT_NUMBER` (`.env`), or a contact saved as "Instinct" on the bot's phone. The number is safer: WhatsApp shows a business's name even when it is not saved, and does not always send such contacts to linked devices. Its replies never reach our model, so the two assistants cannot talk to each other forever. Everything Instinct sends reaches you, also when you asked for nothing, such as scheduled tasks. To answer a question from it, use `/instinct` again. **Instinct can act for you, including paying**, and it acts on the account linked to the bot's number.

When a trusted contact uses `/instinct`, you get a copy of the task and of every reply. Replies also go to that contact, but only for 30 minutes after their task and until someone else gives a new one. Instinct has a single conversation with the bot, so tasks given at the same time can get mixed up, and something meant for you may reach them within those 30 minutes.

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

- It answers only you and saved contacts, and ignores groups and status updates. The one message it sends first is a task you give to Instinct.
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

`main` only changes through a pull request. On each one, a NVIDIA model reads the diff and the source, checks its own report in a second pass, and leaves a comment (`.github/review.sh`). It needs the `NVIDIA_API_KEY` secret, can be wrong, and does not block the merge.

## How the code is split

| File | Does |
|---|---|
| `src/main.rs` | Puts the parts together and picks WhatsApp or terminal |
| `src/whatsapp.rs` | Connection, QR code, sender filter and stopping on a ban |
| `src/inbox.rs` | Inbox: each received message and its state |
| `src/worker.rs` | Answers the inbox, one person at a time, and talks to Instinct |
| `src/pacer.rs` | Send limits per hour and per day |
| `src/terminal.rs` | Chat without WhatsApp |
| `src/contacts.rs` | Copy of the phone's address book: who may get answers |
| `src/instinct.rs` | Turns anything Instinct sends into text for the owner |
| `src/harness.rs` | Joins memory, model, commands and spending cap |
| `src/llm.rs` | Talks to DeepSeek |
| `src/memory.rs` | Messages and spending in SQLite |
| `src/memory/facts.rs` | Facts about each person, and search |
| `src/tasks.rs` | Reminders and when they are due |
| `src/tools.rs` | What the model may ask the program to do |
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

- To change your time zone, set `UTC_OFFSET` in `.env` (default `-03:00`). It has no daylight saving time.
- Text messages only. Audio, images and files are ignored, except from Instinct: you get their text and a notice to open the chat on the bot's phone.
- The model's only tools are memory and reminders: it does not decide by itself to call Instinct.
- The model sees the last 12 messages. Older ones stay in the database, but it does not read them.
- It does not come back by itself when the PC restarts: run `docker compose up -d`.
- The database and the WhatsApp link are stored unencrypted in the Docker volume.
