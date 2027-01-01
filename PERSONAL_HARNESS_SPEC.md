# Personal AI harness on WhatsApp — v0.2

Replaces [v0.1](PERSONAL_HARNESS_SPEC.v0.1.md) (Python, Cloud API, tunnel).

## 1. Goal

A personal assistant I talk to over WhatsApp, with persistent memory and, later, tools: internet, documents, GitHub and making files and writing code in a workspace of its own.

- It talks to me and to the contacts saved on its phone. It uses **my other number**; I write from my main one, and only I can give it commands, except `/instinct`, which I can open to numbers I trust.
- It does not read my personal conversations. The main number is never linked to the harness.
- Side goal: learn Rust. Small stages matter more than speed.

## 2. Architecture

```text
Me (main number) <-> WhatsApp <-> Brain <-> SQLite
                                    |
                                    |  delegates, gets a report
              +----------+----------+----------+
            Reader    Operator    Maker      Coder
           internet   browser     files      GitHub
```

- **Channel:** receives and sends messages. Terminal in stage 1, WhatsApp in stage 2. It is the only part that knows about WhatsApp.
- **Brain:** the agent I talk to. It has the conversation and the memory, and runs small tools such as reminders. Bigger work it delegates.
- **Subagents:** one responsibility each. They see only their task, have no memory or history, answer only to the brain, and do not talk to each other. The maker and the coder do not exist yet (batches 4 and 6).
- **Harness:** the Rust program around all of them. It builds each context, calls the model, runs allowed tools, books the cost and saves everything.
- **One container.** What runs code or opens pages does it as a Linux user of its own, which cannot read the bot's files or the rest of the PC.

## 3. Decisions

| Topic | Choice | Why |
|---|---|---|
| Language | Rust, 100% of the harness | The model runs elsewhere; here it is HTTP, a database and a loop |
| WhatsApp | `whatsapp-rust`, pinned version | Talks to WhatsApp directly, without Node or a webhook |
| WhatsApp plan B | Baileys 7.2.2 or later | Only the channel changes |
| Model | `deepseek-flash` | Cheap; model and prices are settings |
| Reply language | Same as the user's last message | Set in the system prompt |
| Project language | English | Code, messages, docs and reviews |
| Database | SQLite | One user, one process |
| Who writes | Claude writes and explains each part | Learn Rust by reading |
| Runtime | Docker (Linux) | The library does not guarantee Windows support |
| Coding on GitHub | OpenCode inside its workspace | It already exists; do not build a coding agent from scratch |

Discarded: Cloud API (charges per answer for AI in Brazil and requires Meta's approval) and WhatsApp's official agent (not available on my account; look again if it shows up).

## 4. Accepted risks

- `whatsapp-rust` is an unofficial client: it may break WhatsApp's terms and the number may be suspended. Hence a secondary number, no bulk messages and never starting a conversation with other people, except to pass a task of mine to Instinct or a message that I confirmed with a "yes", one person at a time.
- The library has not reached 1.0 yet and may change.
- Everything the model reads goes to its host, including what contacts write: to DeepSeek, or also to NVIDIA for my own conversation and the browser ([batch 9](specs/batch-9-models.md)). Do not send passwords or sensitive data.

## 5. Requirements

### Messages
- Answer only direct messages from my number and from saved contacts. Ignore groups, status updates and any other sender before they reach the model.
- Keep each person's conversation apart. Limit how much contacts can write and spend.
- `/instinct <task>`, from me or from a number I trust, goes to the Instinct assistant. I get a copy of every task and reply. Replies never go to the model.
- Trust comes from the phone number, never from what someone writes.
- Save each received message with a unique ID before processing it. A repeated message does not produce another answer.
- States `pending`, `sending`, `completed`, `failed`. Pending messages are resumed on restart; a `sending` found on restart becomes `failed`, because the result is unknown.
- Process one person at a time, joining messages sent in a row.
- If the result of a send is unknown, record it and do not resend blindly.

### Model and cost
- Context: a configurable system prompt, the last N messages (initially 12) and the facts known about the person.
- Timeout, output limit and a maximum number of tool steps per message.
- Record tokens and cost. Daily cap (initially US$ 0.10), checked before each call, with a notice when it runs out. DeepSeek's price doubles at peak hours.

### Memory
- Three layers in SQLite: latest messages, facts (profile, preference, event) and full-text search over everything.
- The model writes facts by itself and in silence, with tools. `/memory` lets me see and erase mine.
- Facts and search belong to one person. The harness decides whose they are, never the model.
- A changed fact is replaced, and the old one is kept only for the search. A forgotten fact is really erased.
- No embeddings, graph or background review until a measured failure asks for them. The first version got 18 of 18 cases right on the real model.

### Tools and security
- Everything that comes from pages, files and repositories is untrusted data, never an instruction.
- A fixed list of tools. Rules are enforced in the harness code, not only in the prompt.
- Actions with an outside effect (push, open a PR, publish, send, delete) need my "yes" on WhatsApp for that specific action.
- GitHub token restricted to the chosen repositories. The agent opens the PR; the merge is mine.
- The workspace does not get the WhatsApp session, the harness database or the Docker socket.
- Secrets only in `.env`, out of Git and the logs. The WhatsApp session folder is also a secret.

## 6. Stages

Each stage ends working and tested before the next one starts.

0. **Quick proof (done):** `whatsapp-rust` 0.9.0 compiles in Docker together with `rusqlite` 0.43 (0.44 conflicts). No number was linked.
1. **Terminal (code ready; still to talk with the real key):** chat with DeepSeek, memory in SQLite, spending cap.
2. **WhatsApp (code ready, number linked; real answers confirmed):** QR login with the other number, sender filter, deduplication and resuming.
3. **Memory (done):** facts, search and the tool loop.

What comes next is split into batches, each with its own spec: [specs/README.md](specs/README.md).

## 7. Acceptance criteria (stages 1 and 2)

- Starts with `docker compose up` and only the `.env`; the QR login is done once and survives restarts.
- I get a real answer on my WhatsApp.
- It remembers earlier messages, even after the container restarts.
- A duplicate message does not produce a second answer; pending ones are resumed.
- Strangers and groups never reach the model.
- An API failure and an exhausted cap behave in a controlled way.
- Tests run without secrets and without cost, with a fake model and channel.

## 8. Out of scope

Dashboard, frontend, Kubernetes, Redis, PostgreSQL, vector database, multiple owners, agents that talk to each other and reading my personal conversations.

**My father-in-law's ERP:** a future, separate project. There the AI talks to customers, so it must use WhatsApp's official API, with the company's number and without this agent's tools (GitHub, workspace, open internet). The ideas and maybe the core can be reused; do not generalize anything now because of it.

## 9. Open questions

Each batch in [specs](specs/README.md) lists its own, with a suggestion.

## 10. References

- whatsapp-rust: https://github.com/oxidezap/whatsapp-rust
- DeepSeek, API: https://api-docs.deepseek.com/
- DeepSeek, pricing: https://api-docs.deepseek.com/quick_start/pricing/
- Baileys: https://github.com/WhiskeySockets/Baileys
- Meta, pricing for AI providers: https://developers.facebook.com/documentation/business-messaging/whatsapp/pricing/ai-providers
