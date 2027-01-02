# Next abilities, in batches

What comes after memory. Each batch has its own spec, and nothing is built before its spec is approved. The main rules stay in [PERSONAL_HARNESS_SPEC.md](../PERSONAL_HARNESS_SPEC.md).

| Batch | Gives me | New service or account | Needs |
|---|---|---|---|
| [1. Act at the right time](batch-1-schedule.md) | Reminders, messages for later, Instinct without the command, morning summary | None | - |
| [2. Internet](batch-2-internet.md) | Current answers with sources, reading a link I send | None: DeepSeek does it | - |
| [3. Voice, photos and files](batch-3-media.md) | It hears, sees, reads documents and sends them | None: DeepSeek does it | Safety rules of 2 |
| [4. A workspace](batch-4-workspace.md) | It makes spreadsheets, charts and small programs, and sends me the file | None | Files of 3 |
| [5. Calendar and email](batch-5-google.md) | "What do I have today?", new events, email drafts | Google Cloud project | The "yes" of 1, the reader of 2 |
| [6. GitHub and code](batch-6-code.md) | It fixes something and opens a pull request | GitHub token | The "yes" of 1, the workspace of 4 |
| [7. Instagram](batch-7-instagram.md) | Not defined yet | Meta app, professional account | A purpose |
| [8. A browser](batch-8-browser.md) | It reads pages DeepSeek cannot open, acts on sites and signs in to my accounts | None | The reader of 2, the "yes" of 1 |
| [9. Several models](batch-9-models.md) | I choose the model of our conversation, and another one takes over when it fails | NVIDIA key, free and only for my own conversation | - |
| [10. A page for passwords](batch-10-vault.md) | I add accounts on a page that seals the password, and nobody on the way can read it | Vercel | The accounts of 8 |

Batches 1, 2, 3, 4, 8 and 9 are done. The browser was batch 7 until 1 January 2027, when the workspace became batch 4: older pull requests use the old numbers.

**Why this order:** batch 1 builds the "yes" that everything with an outside effect needs. Batch 2 builds the safe way of reading what strangers wrote. Batch 3 brings files in and out, and batch 4 works on them. The later ones reuse both. The most private data and the most powerful tools come last.

## Rules for every batch

1. **Effects need a "yes".** Sending to others, creating, publishing, deleting or spending: only after my "yes" to a preview written by the harness. Defined in 1.3.
2. **What strangers wrote is data.** Pages, files, emails and repositories are read by a call that has no memory, no history and none of our tools. Defined in 2.1.
3. **After reading them, no memory changes.** For the rest of that message the model cannot use `remember` or `forget_fact`.
4. **New tools are only mine**, unless the spec says otherwise. The harness decides who gets which tool, and checks again when the tool runs.
5. **Every cost is booked** before the call, inside the same daily budget.
6. **Files are not kept.** They are erased after use, and never go into the logs. The only exception is the folder of a job (4.4).
7. **One agent, one responsibility.** The brain talks to me on WhatsApp and delegates. Each subagent does one kind of work, sees only its task, answers only to the brain, and never talks to another: the reader (2), the maker (4), the coder (6) and the browser's operator (8).
8. **One container.** What needs walls gets its own user inside it, not a container of its own.
9. **Tests first, all with fakes.** Then a check on the real model, with the cost shown to me before turning it on.

## What was tried on the real API (31 December 2026)

| Question | Result |
|---|---|
| Does DeepSeek search the web by itself? | Yes, also together with our own tools |
| What does it cost? | US$ 0.002 to 0.0034 per question without thinking (4 questions, 2 to 3 searches each) |
| And with thinking? | US$ 0.002 to 0.010. The hardest one made 9 searches, read 133,000 tokens and took 20 seconds |
| Does it see images? | Yes. A tiny test image worked |
| Does it take WhatsApp's audio format? | Yes, OGG/Opus, in under a second. **How well it hears Brazilian Portuguese is not known yet:** the test voice was American |
| PDFs? | Only read in the docs, not tried |

Prices use the peak rate. Four questions are a small sample: measure again in batch 2.
