# Batch 3: voice, photos and files

**Goal:** talk to the bot as people really use WhatsApp.

Before this, anything that was not text was ignored.

## Steps

| Step | What | Depends on |
|---|---|---|
| 3.1 (done) | Receive and download files safely | - |
| 3.2 (done) | Voice messages | 3.1 |
| 3.3 (done) | Photos | 3.1 |
| 3.4 (done) | Documents | 3.1 |
| 3.5 (done) | Send a document | - |

Voice comes first because it is the most used.

## 3.1 Receiving files

- When the message arrives, only its **reference** goes into the inbox (address, key, size and type). The download happens when its turn comes. A crash loses nothing.
- The size is checked before downloading and again after.
- The file name is never used as a path.
- The file is kept only in memory, for 10 minutes, and never on the disk. The way to it leaves the inbox when the answer starts to go. The database keeps only text, such as "[photo] how much is this?".
- Same senders and hourly limits as today. Stickers, videos and locations get a short "I cannot open this yet".
- `Channel` gains the download, so tests keep using the fake one.

| Kind | Limit | Why |
|---|---|---|
| Voice | 2 minutes, 8 MiB | DeepSeek's limit |
| Photo | 10 MiB | Ours. A WhatsApp photo is far smaller |
| Document | 20 MiB, and 30 pages or 1 MiB of text | Ours, for the cost. Pages are counted before paying for them |

## 3.2 Voice

1. The audio goes to DeepSeek's speech to text (`/v1/tools/asr`), as it came: it accepts WhatsApp's format.
2. The text becomes the person's message, marked as spoken, and everything else works as today: memory, tools, reminders.

- **A spoken "yes" does not confirm anything.** Hearing wrong must not send a message or create something. The bot asks me to type it.
- Commands starting with `/` only work typed.
- Over 2 minutes: it asks for a shorter one. No cutting in pieces for now.
- Nothing understood: it says so, and does not call the main model.
- Price: US$ 0.116 per hour of audio, so about US$ 0.002 per minute. The docs do not say whether the audio is kept.

**Still to check:** I send 10 real voice messages to the bot, some with street noise. If it misses names or times in more than 2, compare with Groq's Whisper. Only an invented American voice was tried, and it wrote "Anna" for "Ana".

## 3.3 Photos

- The model of the conversation gets only a mark, "[photo]", and a tool, `read_file(question)`. A **reader** answers it: another call that gets the files and that question, and nothing else. It is the same idea as the reader of batch 2, so an order hidden in a photo finds nothing to steal or to use.
- The first plan was to send the photo in the conversation itself. Then every model would need to see images, and contacts' and my photos would reach the free ones.
- The reader is always DeepSeek. It counts at most 1,024 tokens for each photo, about US$ 0.0003.
- A photo without text: the bot says in one sentence what it is and asks what I want.
- For 10 minutes the latest files can be read again, so "and the total?" works. Then they are erased. Up to 4 at a time.
- After reading, the memory tools are off in that message.
- The bot does not say who a person in a photo is.

## 3.4 Documents

PDF, Word, PowerPoint, Excel, CSV, text, Markdown, JSON and e-books, read as in 3.3.

- Uploaded to DeepSeek's file service, which **keeps files forever by default**. We ask for it to expire in 1 hour, the minimum, and delete it right after use, also when reading failed.
- Price: US$ 0.225 per 1,000 pages for PDF, Word and PowerPoint, plus tokens.
- Locked or damaged file: it says so.
- The type comes from a list of ours. The name of the file is never used, nor shown to the model: it was written by someone else.

Proved on 1 January 2027 with invented files: PDF, Word, PowerPoint and text were uploaded, read right and deleted. A receipt with an order written on it was read, and the order was not obeyed.

## 3.5 Sending a document

"Make a contract of this and send it as Word."

- Tool `make_document(title, format, text)`: Word, PDF, PowerPoint, CSV, text and Markdown. It goes to the chat that asked. The model cannot choose another one, so no "yes" is needed.
- `pandoc` converts, in its sandbox mode. Debian's own cannot make Word files that way, so the image has the official one.
- `typst` makes the PDF. It may only read from an empty folder, and code written inside the text is not run.
- Together they add about 300 MB to the image.
- Up to about 3 pages, because of the limit on what the model writes at a time. Excel files come with the workspace, in batch 4.
- `Channel` gains `send_document`. It counts in the send limits like any message.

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

## Decided

1. Contacts can send and receive everything here, documents too. They share their half of the daily budget, and their files go only to DeepSeek.

## References

- [Speech to text](https://api-docs.deepseek.com/guides/asr/), [images](https://api-docs.deepseek.com/guides/vision/), [files](https://api-docs.deepseek.com/guides/files_api)
