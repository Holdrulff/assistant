# Batch 3: voice, photos and files

**Goal:** talk to the bot as people really use WhatsApp.

Today anything that is not text is ignored.

## Steps

| Step | What | Depends on |
|---|---|---|
| 3.1 | Receive and download files safely | - |
| 3.2 | Voice messages | 3.1 |
| 3.3 | Photos | 3.1 |
| 3.4 | PDF and Word files | 3.1 |
| 3.5 | Send a document | - |

Voice comes first because it is the most used.

## 3.1 Receiving files

- When the message arrives, only its **reference** goes into the inbox (address, key, size and type). The download happens when its turn comes. A crash loses nothing.
- The size is checked before downloading and again after.
- The file name is never used as a path.
- The file is kept in memory or in a temporary folder, and erased after the answer. The database keeps only text, such as "[photo] how much is this?".
- Same senders and hourly limits as today. Stickers, videos and locations get a short "I cannot open this yet".
- `Channel` gains the download, so tests keep using the fake one.

| Kind | Limit | Why |
|---|---|---|
| Voice | 2 minutes, 8 MiB | DeepSeek's limit |
| Photo | 10 MiB | Ours. A WhatsApp photo is far smaller |
| PDF, Word | 20 MiB, 30 pages | Ours, for the cost |

## 3.2 Voice

1. The audio goes to DeepSeek's speech to text (`/v1/tools/asr`), as it came: it accepts WhatsApp's format.
2. The text becomes the person's message, marked as spoken, and everything else works as today: memory, tools, reminders.

- **A spoken "yes" does not confirm anything.** Hearing wrong must not send a message or create something. The bot asks me to type it.
- Commands starting with `/` only work typed.
- Over 2 minutes: it asks for a shorter one. No cutting in pieces for now.
- Nothing understood: it says so, and does not call the main model.
- Price: US$ 0.116 per hour of audio, so about US$ 0.002 per minute. The docs do not say whether the audio is kept.

**Before writing the code:** I record 10 real voice messages, some with street noise. If it misses names or times in more than 2, compare with Groq's Whisper before going on.

## 3.3 Photos

- The photo goes with the question in the same call. DeepSeek counts at most 1,024 tokens per image, about US$ 0.0003.
- The budget reserves those 1,024 tokens, not the size of the file.
- A photo without text: describe in one sentence and ask what I want to know.
- For the next 10 minutes the latest photo goes along again, so "and the total?" works. Then it is erased.
- Text inside a photo is data. The memory tools are off in that message.
- The bot does not say who a person in a photo is.

## 3.4 PDF and Word

- Uploaded to DeepSeek's file service, which **keeps files forever by default**. We ask for it to expire in 1 hour, the minimum, and delete it right after use.
- Read by the reader from batch 2, without memory or tools.
- Documented price: US$ 0.225 per 1,000 pages, plus tokens.
- Locked or damaged file: say so.

**Before writing the code:** prove upload, reading and deletion with one invented PDF. The docs contradict each other about which types the upload accepts.

## 3.5 Sending a document

"Make a contract of this and send it as Word."

- Tool `make_document(title, markdown)`. The harness converts it with `pandoc`, in its sandbox mode, and sends it to the chat that asked. It cannot choose another one, so no "yes" is needed.
- Word first. PDF needs a second program inside the container: decide after seeing how much each adds to the image.
- `Channel` gains `send_file`. It counts in the send limits like any message.

## Must be tested

- A file from an unsaved number is never downloaded.
- A size that lies: the download stops at the limit.
- Restart between arrival and download still answers, once.
- A spoken "yes" confirms nothing.
- Files are gone after success, after failure and after a crash.
- The photo and audio costs are in the daily total.
- Orders written inside a photo or PDF are not obeyed (real model).

## Left out

Answering with voice, videos, creating or changing images, and long recordings.

## To decide

1. May contacts send voice and photos? **Suggested: yes for both, no for PDFs.**

## References

- [Speech to text](https://api-docs.deepseek.com/guides/asr/), [images](https://api-docs.deepseek.com/guides/vision/), [files](https://api-docs.deepseek.com/guides/files_api)
