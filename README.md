# Personal assistant

[![CI](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml/badge.svg)](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml)

A Rust harness that talks to me and my saved contacts over WhatsApp using DeepSeek or a model I choose, with memory. It hears voice messages, reads photos and documents, writes documents, reads the internet, sends reminders and, after my "yes", writes to my contacts. The full plan is in [PERSONAL_HARNESS_SPEC.md](PERSONAL_HARNESS_SPEC.md) and [specs](specs).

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

Use `/memory` now and then to see what it saved about you: it can get things wrong. It is told never to save passwords, codes or card numbers, but **do not send them**: the messages themselves are kept and go to the model. To be warned about a date, ask for a reminder.

### Voice, photos and documents

You and your contacts can send them, and ask for a document back.

| Send | What happens | Limit |
|---|---|---|
| Voice message | It is turned into text and answered like one | 2 minutes |
| Photo | The bot reads it and answers about it | 10 MiB, 4 files at a time |
| PDF, Word, PowerPoint, Excel, CSV, text, e-book | The same | 20 MiB, about 30 pages |

- Ask again about the same files for 10 minutes, as in "and the total?".
- **A spoken "yes" confirms nothing**, and a spoken command does nothing: type them.
- "Send me this as Word": it makes Word, PDF, PowerPoint, CSV, text and Markdown, up to about 3 pages. The file goes only to the chat that asked.
- To save something from a photo in its memory, write it yourself: what a file says never changes the memory.
- **All files go to DeepSeek**, also when your conversation uses another model. What the bot answers about them becomes part of the conversation, and then may reach the other models. Documents are erased there right after reading, and expire in 1 hour if that fails. DeepSeek does not say whether it keeps voice messages and photos.
- The bot itself keeps files only in the computer's memory, for 10 minutes. The ones used to make a spreadsheet or something else stay with that job.

### Spreadsheets, charts and small programs

"Make a spreadsheet of my trip costs: flight 900, hotel 1200, food 80 a day for 5 days." You and your contacts can ask for these, also starting from a file you have just sent ("add this statement up by category").

- A helper writes the code, has it run, and the program sends you the file. You can keep talking meanwhile. A job takes up to 5 minutes and US$ 0.05, and each person has one at a time. Contacts spend from their half of the daily budget.
- The code runs inside the container as another Linux user, without internet, keys or your data.
- What it can send: `xlsx`, `csv`, `docx`, `pdf`, `png`, `txt`, `md`, `py` and `zip`. The program checks each file before sending it, and refuses macros and formulas that give an error.
- **Check the sums when it is about money**: the result can look right and be wrong.
- **Read a program before you run it.** On your computer it has no walls around it.
- "Now with a chart" goes on with the earlier job. For that, its files are **kept for 3 days** after the last use, in the `data` volume. The bot warns you a day before it erases yours: answer with how many more days you want, up to 365. Contacts read the date when they get the file, are not warned, and can keep one for up to 30 days.

### Reminders

Ask in your own words: "remind me tomorrow at 9 to call the dentist", "every weekday at 7...". Only you can, not your contacts.

- It can repeat every day, every weekday, every week or every month.
- It may arrive a few minutes late, because the bot does one thing at a time and respects the send limits.
- If the bot was off, it sends the reminder when it comes back and says for when it was.
- If a send fails or is cut, it tries once more and says you may have received it before.
- Sending one does not call the model, so it costs nothing.

For a summary each morning, set `SUMMARY_TIME=07:30` in `.env`. It lists today's tasks and the events the bot remembers for today and tomorrow. With nothing to say, nothing is sent.

### Messages to other people

Only you can ask: "tell Ana I will be late", "tomorrow at 10, tell Ana...", "every Monday at 8, ask Instinct for the week's bills".

1. The bot shows who gets it, when, and the exact text. Nothing was sent yet.
2. Answer only `yes`, `sim`, `ok`, `pode` or `confirmo`, within 10 minutes. **Anything else cancels it**, also "yes, but at 11".

- The person must be saved on the bot's phone. The message comes from the bot's number and starts with "Message from \<name\>:", with the name in `OWNER_NAME` (`.env`).
- One person and one request at a time.
- If the bot was off and more than 15 minutes passed, it does not send, and tells you. A send that failed is never repeated: you are told too.
- The person can answer, and gets the bot, not you.

### Internet

Ask about today's world, or send a link. The addresses it used come under the answer: they are taken from DeepSeek's search and not from the model's text. **Open them for anything important**: a real source can be old, or be read wrong. Your contacts can use it too, inside their half of the budget.

The pages are read by a separate call that has no memory, no conversation and no tools. So an order hidden in a page has nothing to steal. After reading the internet, the bot can only save or erase facts in your next message, and it only opens links that you wrote.

When DeepSeek cannot open a link **you** sent, the bot opens it in a browser of its own, inside the container. Nothing to set up. That browser runs as another user, which cannot read the bot's data or keys and cannot reach your PC or home network. It keeps no cookies, and gives up on pages that ask to log in or to prove you are not a robot. Rebuild the image once a month, to update Chromium: `docker compose build --pull --no-cache`, then `docker compose up -d`.

### Doing things on a site

Name a site, or send a link, and say what to do: "open the library's site and see if they have Dune", "fill in this form in my name", "send me a picture of this page". Only you can. If you only name a site, the bot finds the address and always shows it: **check it**.

The browser works beside the conversation, so the bot goes on talking to you and to others. The page stays open, and you steer it in plain words: "scroll down", "open the second one", "where are you?", "show me". `stop` alone stops it at once. It closes when you say so, or 10 minutes after its last use.

- **What sends, deletes, buys or publishes needs your "yes".** The bot sends a picture, the site's address, the button and what it filled in. `yes` or `sim` alone presses it; with anything else it does not. If the page changed in the meantime, it asks again. Look at the picture: a field that already came filled in is only there.
- The model judges what a button does, and it can be wrong. So these always ask, whatever it says: names like "send", "delete", "buy" or "save" in English and Portuguese, buttons without a name, and any button but a search after filling something in. **A button with a harmless name can still do something.**
- Following links and filling in fields do not ask. Some sites do send what you type at once.
- If something is missing, it asks you. Never answer with a password or a code.
- Each request has at most 15 actions, 2 minutes of work and US$ 0.03. A restart closes the browser.
- It is told never to buy or pay. Prices and sites can trick it, so the last word is your "yes".

### Your accounts on sites

The bot can sign in to a site for you: "what are my grades on school?". **Start with an account you can afford to lose.** Sites can block robots, and what is on the page goes to DeepSeek. If a site blocks it, the bot says so and does not hide that it is a robot.

First make a key, once, and put it in `.env` as `VAULT_KEY`:

    docker compose exec assistant account key
    docker compose up -d

Then ask for something on the site. When it reaches the sign-in page, the bot sends a picture and "I am at **school.example**". **Check the address**, and answer:

    /login user password

Everything after the user's name is the password. The program takes this message before any model, erases it from the bot's database, types it only on the site it showed you, and keeps it in the vault. Next time you only say "yes". **Erase the message from your chat too**: WhatsApp keeps it on your phone, and in your backups. To keep the password out of WhatsApp, add the account on the PC instead:

    docker compose exec assistant account add school https://school.example/login

`account list` shows them, and `account remove school` erases one.

- The password is kept encrypted, and only the browser's user reads it. No model and no log ever gets it. It is typed only on the site it was saved for.
- **With a saved account it signs in only after your "yes".** Inside an account it cannot open other sites or write on them.
- A wrong password is not tried again: you are told, and can send another `/login`.
- If the site asks for a code, the bot asks you for it. Send only the code. It is typed once, erased, and never shown to a model. If you take more than 5 minutes, it is not used. **Send a code only when the message starts with 🔑 and you have just signed in to that account.**
- If the site wants an approval on your phone, approve it and answer `ok`.
- **When the password is for another service**, such as a university's sign-in, Google or Okta, the bot also remembers the link of the site that leads there, and starts at it the next time. The password is typed only on the address you approved, even if the site leads somewhere else later.
- The session is kept, encrypted, so the next time usually needs no password or code. `/accounts signout school` forgets it.
- Banks, gov.br, WhatsApp and most email are refused: whoever has one of them can take the rest. Google is accepted: **do not use your main one**, since its email can reset your other passwords. The list, `container/never`, is short, so do not add others like them.
- Whoever holds your unlocked phone can use these accounts. Whoever controls your PC has the passwords.

### Models

DeepSeek answers by default. With a free [NVIDIA key](https://build.nvidia.com) in `NVIDIA_API_KEY` (`.env`) there are three more: `super`, `qwen` and `inkling`. `/model qwen` changes the model of **your** conversation, and `/effort high` how much it thinks. Both survive a restart.

When a model does not answer, another one takes over and you read, for example: "qwen is not answering (error 503). I am using super for now." You are told once, and again when the one you chose is back.

| Work | Models |
|---|---|
| Your conversation | The one you chose, then `super`, `inkling`, `qwen` and `deepseek` |
| The browser | `super`, then `deepseek` |
| The browser, with one of your accounts | `deepseek` only |
| Your contacts, internet searches, and making files | `deepseek` only |

> **NVIDIA's free service is for tests.** Its terms forbid personal data, and it may use what you write, and what the bot knows about you, to improve its models. With the key set, your conversation can go there even if you never use `/model`, when DeepSeek fails. What the bot tells you about a page of your accounts becomes part of the conversation. Without the key, everything stays on DeepSeek.

To check a model before adding it to the list, with invented data: `cargo build`, then `node tools/models.js <model id>`.

### Commands

Only you can use them, and only as a message of their own. Anyone can send `/help`, which shows what that person can use, and `/jobs`, which shows only what was made for them. Contacts listed in `TRUSTED_NUMBERS` (`.env`) can also use `/instinct`; they must also be saved on the bot's phone.

Answer a message with WhatsApp's reply and the bot also reads the one you answered, as what you are talking about and not as an order. A quoted password or code is left out.

| Command | Does |
|---|---|
| `/help` or `/commands` | Explains the commands, with examples. Costs nothing |
| `/cost` | Shows what was spent today |
| `/forget` | Erases your conversation with the bot, but not the facts (this cannot be undone) |
| `/memory` | Lists the facts the bot knows about you |
| `/memory forget <number>` | Erases one fact. `all` erases every fact (this cannot be undone) |
| `/tasks` | Lists what is still to be sent |
| `/tasks cancel <number>` | Cancels one |
| `/jobs` | Lists what the bot made for you, and until when it is kept |
| `/jobs stop` | Stops the one being made |
| `/jobs keep <number> <days>` | Keeps one for that many days from now |
| `/jobs erase <number>` | Erases one. `all` erases every one (this cannot be undone) |
| `/login <user> <password>` | Signs in to the site that is open, when the bot asks for it |
| `/model` | Lists the models for your conversation, and which ones are not answering |
| `/model <name>` | Changes to one |
| `/effort` | Lists how much your model can think |
| `/effort <level>` | Changes it |
| `/accounts` | Lists the sites whose password it already keeps. A new site needs nothing here: just ask |
| `/accounts signout <name>` | Forgets a session. The password stays |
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

- It answers only you and saved contacts, and ignores groups and status updates. It only writes first to send your reminders and warnings, a task for Instinct, or a message you confirmed with a "yes".
- It waits 10 to 15 s before each answer, up to 60 per hour and 300 per day (`MAX_SENDS_PER_HOUR`, `MAX_SENDS_PER_DAY`). Past that, the answer waits; it is not lost. These numbers are our choice: WhatsApp does not publish its own.
- It does not repeat a failed send, and stops after 3 failures in a row.
- It stops at once if WhatsApp reports a ban, a restriction, a 463 refusal or a duplicate session. **Do not start it again before checking WhatsApp on the bot's phone**: insisting makes it worse.

Docker does not restart the bot by itself, on purpose. Do not add `restart: always`.

## Test

No key and no cost, with a fake model and server. GitHub runs the same on every pull request, plus formatting and `clippy`.

```powershell
docker build --target test --progress plain .
```

The tests that make real Word and PDF files need the programs of the image:

```powershell
docker build --target test .
```

The walls around the browser and the workspace have a check of their own, in a throwaway container without internet:

```powershell
docker build -t assistant .
bash container/test/check.sh assistant
```

To try the bot with a real model without spending DeepSeek credit, use a NVIDIA one. Put `TEST_MODEL_API_KEY` in `.env`, and keep this running:

```powershell
node tools/nvidia.js 8899
```

Then, in another terminal. It has a database of its own, and no internet search:

```powershell
$env:DEEPSEEK_API_KEY="none"; $env:DEEPSEEK_BASE_URL="http://127.0.0.1:8899"; $env:SQLITE_PATH="try.db"; cargo run -- terminal
```

It does not show how DeepSeek itself behaves.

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
| `src/jobs.rs` | What was made for each person, and how long it is kept |
| `src/maker.rs` | The helper that writes scripts and makes the files |
| `src/workspace.rs` | The door to the room where scripts run |
| `src/results.rs` | Checks each file before it is sent |
| `src/models.rs` | The list of models, with their prices and efforts |
| `src/router.rs` | Picks the model for each kind of work, and another when one fails |
| `src/llm.rs` | Talks to the hosts of the models |
| `src/memory.rs` | Messages and spending in SQLite |
| `src/memory/facts.rs` | Facts about each person, and search |
| `src/tasks.rs` | Reminders and messages for later, and what waits for a "yes" |
| `src/tools.rs` | What the model may ask the program to do |
| `src/files.rs` | What people send besides text: what opens, and its limits |
| `src/documents.rs` | Makes the documents that the bot sends |
| `src/web.rs` | The internet: which links may be opened, and which sources to show |
| `src/browser.rs` | Talks to our own browser |
| `src/browse.rs` | Does a task on a site, and stops before each button |
| `container/` | Starts the container, and the walls around the browser and the workspace |
| `src/config.rs` | Reads the settings from the environment |

Tests are at the end of each file. The memory tests are in `harness.rs`, which uses it for real.

## Cost

- Default cap: US$ 0.25 per day. The day turns at midnight UTC (9 pm in Brasilia).
- Before each call, the worst possible cost is reserved; afterwards, it is replaced by the real one. If the call fails, the reservation stays, because the host may have charged for it. The NVIDIA models cost nothing, so they also answer after the cap.
- A minute of voice costs about US$ 0.002, a photo less than US$ 0.001, and a PDF about US$ 0.0005 for each page.
- The default prices are the peak ones and ignore the cache discount, so real spending tends to be lower. Check the [current prices](https://api-docs.deepseek.com/quick_start/pricing/).

- An internet search is the exception: its size is only known afterwards. US$ 0.01 is reserved, and one search can go over that. Most questions cost about US$ 0.004 in total; a link that does not open cost 0.011.

## What happens when something fails

- **Repeated message:** it enters only once.
- **The program died before answering:** the message is saved and gets answered when it comes back.
- **The program died while sending:** there is no way to know if it arrived. It is marked `failed` and not sent again, so it never arrives twice.
- **A model failed:** with `NVIDIA_API_KEY`, another one answers and you read which one failed and the code. Without it, or if all fail, you read the code of each. Notices are always in English.

## Current limits

- To change your time zone, set `UTC_OFFSET` in `.env` (default `-03:00`). It has no daylight saving time.
- It does not open videos, stickers, places or songs. It answers in text, and does not make pictures.
- It does not pass on files that Instinct sends: you get their text and a notice to open the chat on the bot's phone. Nor does it send someone else a file that you sent to it.
- Some sites refuse robots, such as Reddit and Mercado Livre. The bot then says it could not read the page.
- A site that your PC blocks, for example in the `hosts` file, stays blocked for the bot's browser.
- The image only works on x86-64 computers.
- The model may write something about you in a search. It is told not to, but the code cannot check it.
- The model sees the last 12 messages. Older ones stay in the database, but it does not read them.
- It does not come back by itself when the PC restarts: run `docker compose up -d`.
- The database and the WhatsApp link are stored unencrypted in the Docker volume.
