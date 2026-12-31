# Batch 1: act at the right time

**Goal:** the bot warns me, and does small things later, instead of only answering.

Examples:

- "Remind me to call the dentist tomorrow at 9."
- "Tomorrow at 10, tell Marcela I will be late."
- "Every Monday at 8, ask Instinct for the week's bills."
- "Ask Instinct to check this", without typing `/instinct`.

## Steps

Each step ends working and tested. Each one can be its own pull request.

| Step | What | Depends on |
|---|---|---|
| 1.1 | Say when a send to someone else fails | - |
| 1.2 | Reminders to me, `/tasks` | - |
| 1.3 | The "yes", and messages to contacts | 1.2 |
| 1.4 | Tasks for Instinct, now or later | 1.3 |
| 1.5 | Morning summary | 1.2 |

## 1.1 Failed sends

Today a failed send to Instinct only shows up in the log.

- When a send to a third person fails, the bot tells whoever asked, once: "This may not have reached Instinct: ...". It says "may" because the result is unknown.
- It never sends the task again by itself: that could order or pay twice.
- If the notice fails too, it stays in the log.

## 1.2 Reminders

**Table `tasks`** (new file `src/tasks.rs`):

| Column | Meaning |
|---|---|
| `id` | Never reused (`AUTOINCREMENT`), so an old number cannot cancel something new |
| `kind` | `remind`, `send` or `instinct` |
| `chat`, `name` | Where it goes. For `remind`, always my chat |
| `text` | What is sent, exactly |
| `due_at` | Unix time, UTC |
| `repeat` | `none`, `daily`, `weekdays`, `weekly` or `monthly` |
| `state` | `proposed`, `active`, `sending`, `done`, `failed`, `missed`, `cancelled` |

**Tools**, given to the model only when it talks to me:

- `schedule(kind, when, text, to?, repeat?)`. `when` is local time, `YYYY-MM-DD HH:MM`. Refused: the past, more than a year ahead, dates that do not exist, more than 300 characters, more than 50 active tasks.
- `cancel_task(id)`.
- Active tasks are shown in the prompt, like facts, so no tool is needed to list them.

**Clock:** the worker already runs alone. It now wakes up for a message **or** for the next task. It sleeps 60 seconds at most and then looks at the real time again, because a suspended PC stops long timers.

- Due tasks go before new messages. They obey the send limits and the pause between sends.
- A reminder can be a minute or two late when the bot is in the middle of an answer.
- Firing does not call the model, so it costs nothing and works with the budget used up.

**When the bot was off:**

| Kind | Up to this late | Later than that |
|---|---|---|
| Reminder to me | Any delay: sent with "late, it was for 10:00" | - |
| Message or Instinct task | 15 minutes: sent | Not sent. I am told, and it becomes `missed` |

- A repeating task runs once at most after a long stop, then moves to its next future time.
- `monthly` on the 31st uses the last day of shorter months, and goes back to the 31st after that.
- A crash in the middle of a send: `failed`, I am told, no repeat. This is the rule the inbox already has.

**Commands**, only mine and without the model: `/tasks` lists, `/tasks cancel 3` cancels.

## 1.3 The "yes"

Later batches reuse this for everything that has an effect outside.

1. The model calls `schedule` with `kind: send`. The harness saves it as `proposed` and does nothing else.
2. The **harness**, not the model, writes the preview at the end of the answer: who, when, and the exact text.
3. My next message decides. `yes`, `sim`, `ok` or `pode` confirms, compared by the harness after removing case, accents and punctuation. **Anything else cancels** and is answered as usual.

Rules:

- Only my number can confirm. A "yes" inside a page, a file or a contact's message is worth nothing.
- The "yes" must have arrived **after** the preview was sent. One that was already on its way was an answer to something else.
- One open proposal at a time. It dies after 10 minutes and on a restart.
- The "yes" is handled alone, like a command, even when I write more right after it.
- Reminders to myself need no "yes": the answer repeats the date and time.

**Messages to contacts:**

- Only to people saved on the bot's phone. The harness finds them by name. No match or more than one: the model gets the list and asks me.
- They go out from the bot's number. The text starts with who it is from, using a new setting, `OWNER_NAME`. The preview shows it as it will be sent.
- No lists of people: one person per task.
- This changes one accepted risk in the main spec, "never starting a conversation with other people". It stays rare, confirmed and inside the send limits.

## 1.4 Instinct without the command

- `schedule` with `kind: instinct`. Without `when`, it goes right after the "yes".
- `/instinct` stays as it is, with no "yes": typing the command is already an order.
- Instinct's reply still goes straight to me and never to the model.
- Only for me. Trusted contacts keep only the command.

## 1.5 Morning summary

- `SUMMARY_TIME=07:30` turns it on. Empty means off, the default.
- Lists today's tasks and the events the memory has for today and tomorrow. No model call.
- Nothing to say, nothing sent. More than two hours late, skipped.

## Must be tested

- A proposal is never sent without a "yes"; "yes, but at 11" cancels it.
- A "yes" from a contact, or from before the preview, confirms nothing.
- Contacts neither see these tools nor can call them, even if the model tries.
- A task fires once, also with a restart before, during and after the send.
- Each row of the "bot was off" table, and the monthly 31st.
- A full send limit delays the task and does not lose it.
- On the real model, 15 requests in Portuguese and English get the right date and kind ("next Friday", "in 20 minutes", "every weekday"), with the cost per message measured.

## Left out

Reminders for contacts, tasks that think or search when they fire, and finer repeats ("every 15 days"). Time zone changes too: `UTC_OFFSET` is fixed, which is right for Brazil today.

## To decide

1. May Marcela and other trusted people have reminders of their own? **Suggested: not now.**
2. How should messages to contacts start? **Suggested:** "Message from \<OWNER_NAME\>:".
