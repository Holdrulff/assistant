# Batch 4: a workspace

**Goal:** ask for something that has to be made, such as a spreadsheet, a chart or a small program, and get the file on WhatsApp.

Today the bot only writes text. To make a real file well, the model has to write code, run it and look at the result. That code may be wrong, or be led by orders hidden in a file, so it runs in a place with nothing to steal and no way out.

## Which way each request goes

| I ask for | Who does it |
|---|---|
| A plain Word document | `make_document` (3.5). No code runs |
| A spreadsheet, a chart, a PDF with tables, a converted or cleaned file | **Workspace** |
| A small program for me to use | **Workspace** |
| A change to a project on GitHub | Batch 6, another agent |

## Steps

| Step | What | Depends on |
|---|---|---|
| 4.1 | The workspace: a locked user that runs one script | - |
| 4.2 | The maker: from my request to a file in the chat | 4.1, `send_file` of 3.5 |
| 4.3 | A job that starts from a file I sent | 4.2, 3.1 |
| 4.4 | "Change column B": going on with an earlier job | 4.2 |

## Who does what

One agent, one responsibility. **The brain** is the one I talk to on WhatsApp. It does not make files: it delegates, and tells me what came back.

| | The brain | The maker (new) |
|---|---|---|
| Does | Talks to me, remembers, decides who gets the task | Makes the files of one job |
| Sees | The conversation and the facts | Only the task and the job's files |
| Tools | `make`, `browse`, `web`, reminders and the others it has | `run` a script, `finish`, `ask` |
| Never has | The script, or what is in the files | WhatsApp, memory, history, internet, other agents |

- The maker is a subagent with its own model calls and its own instructions, as the browser's operator already is (8.7). Orders go to it through a queue, and results come back through another.
- **It answers only to the bot.** It never writes to me by itself, and agents do not talk to each other.
- The program sends me the files, with the maker's one or two lines about them, and the brain reads those same lines in the conversation. Links in them are taken out: a file could have put one there.
- If something is missing, the maker stops with one question, which the program sends me. My answer goes on with the job (4.4).

## 4.1 The workspace

**In the bot's container, as the browser is**, with a user of its own. No second container.

```text
one container
  user bot:     brain, maker (the model calls) --script--> root: the door --> user maker: runs it in /work
                                               <--output--                     no internet, no keys
  user browser: Chromium
  user proxy:   the browser's way out
```

- **The maker thinks in the harness, and only its scripts run as `maker`.** So the workspace has no key, and every model call is booked in the daily budget as always.
- `bot` reaches it through a socket in a folder that the scripts cannot enter. **Root answers there**, starts each script as `maker` and ends everything of that user after it. In the first version the door ran as `maker` too, and a review found that a script could pause it and answer in its place, also to the next person.
- Each script starts with no network, an empty environment, and limits on time, memory, processes and file size. When it ends, everything it started is killed.
- Shared memory, queues and semaphores are closed, since they would stay after the script.
- `/work` is a small disk in memory with a fixed size. It has only the job that is running, and is emptied after it.
- `maker` cannot read `/data`, the keys, the browser's vault or its sessions. The start closes `/data`, because a volume made by an early version is open, as the real one was.
- Inside: Python with what makes spreadsheets, charts, Word and PDF. **Nothing is installed during a job.** What is missing goes into the image, in a pull request.
- If the workspace fails to start, the bot runs without it and says so in the log.

### What was proved (1 January 2027, throwaway container)

With the same permissions and `seccomp` profile the bot has today:

| Question | Result |
|---|---|
| Python makes an `xlsx` as another user | Yes |
| Internet | "Network is unreachable", while `bot` still had it |
| `/data` and the browser's folder | "Permission denied" |
| A script without end | Killed at its time limit |
| 900 MB of memory in one script | Refused. Six processes of 400 MB each did not bring down the bot's user |
| Starting processes without end | Stopped at 61 |
| Filling the disk | Stopped at 180 MB, of 200 |
| Processes left behind on purpose | None left |

- **Closed in 4.1:** it could still write in `/tmp`, `/var/tmp` and `/dev/shm`, which others use. Now it cannot.
- **Discarded:** `bubblewrap`, which would hide the whole disk from the script. It needs `mount`, and that would open more of the kernel to the whole container.
- Python and the spreadsheet library add about 15 MB to the image.

With LibreOffice and the chart library, measured before the code:

| Question | Result |
|---|---|
| Does a spreadsheet made by Python show its totals? | No: they are saved as 0 until a program works them out. LibreOffice does, in about 1 s, and keeps charts, widths and frozen rows |
| How much bigger is the image? | 1.58 GB before, 2.67 GB now |
| Is 1 GB of memory enough? | Yes: a heavy page in the browser, LibreOffice and a script of 350 MB together peaked at about 810 MB |

## 4.2 A job

1. "Make a spreadsheet of my trip costs: flight 900, hotel 1200, food 80 a day for 5 days."
2. The brain delegates with the tool `make(task)` and says that it started. It goes on talking to me meanwhile, as with the browser.
3. The maker writes a script, has it run, reads the output and fixes it.
4. Our program checks the file, and not the model: it exists, it opens, it is of an accepted type and within the size.
5. The file arrives in my chat with the maker's one or two lines about it.

- **No "yes" for this.** The file goes only to the chat that asked. Sending it to someone else is left out.
- **Contacts can use it too**, from their half of the daily budget. Each person sees and changes only their own jobs.
- One job at a time: each person has one, and the others wait in line. The browser may work at the same time. A restart in the middle ends it, and I am told. It does not start again by itself.
- If it cannot do it, it says so and why. It never sends a file that failed the check as if it were good.
- If the task needs facts from the internet, the brain looks them up first with `web` and puts them in the task.

| Limit | To start | Why |
|---|---|---|
| Whole job | 5 minutes | Nobody waits longer for a spreadsheet |
| One run of a script | 30 seconds | Stops a loop without end |
| Model calls | 12 | Most jobs should need 2 to 4 |
| Cost of one job | US$ 0.05 | A fifth of the day |
| Output the model reads | 4,000 characters per run | Cost |
| Files sent back | 3, up to 20 MiB each | |

Measured below: no job came near them.

**Accepted types:** `xlsx`, `csv`, `docx`, `pdf`, `png`, `txt`, `md`, `py`, and `zip` with only these inside. Never a program ready to run, nor a spreadsheet with macros. Also refused: Office files that bring something from outside, a PDF that runs something, a `csv` with formulas, and a spreadsheet inside a `zip`, since nobody works out its formulas there. The check knows the common ways, and is not an antivirus.

**A program for me** comes as a text file, with how to use it. The message always says: read it before running, since on my PC it has no walls around it.

## 4.3 Starting from my file

"Add up this statement by category", with a CSV.

- The file is received with the rules of 3.1, and copied into the job's folder under a name that we choose.
- What is in it is data. Without internet, keys or tools, orders hidden in it can at most spoil the result.
- **The model reads parts of it, and they go to DeepSeek**, as everything else does. The maker is told to look at the columns and a few rows, not at everything, but this is not a wall.
- The original is never changed: the result is a new file.

## 4.4 Going on with a job

- When a job ends, the files I sent, the results and the last script go to `/data/jobs.db`, where `maker` cannot read them. A database of its own, which writes over what it erases. It is kept for **3 days** after its last use, so that "now with a chart" works, and then erased.
- **I am warned a day before**, and can answer with how many more days I want: 1 to 365. Nothing of mine is erased without a warning, also if the bot was off. A job kept for less than 3 days is warned about in its last third.
- Contacts read the date when they get the file, and can keep it for 1 to 30 days. They are not warned: the bot does not write first to contacts.
- At most 20 jobs for each person.
- **This is an exception to "files are not kept"**, and only for jobs. They never go into the logs, but a copy of the `data` volume has them.
- The brain sees the number, the title and the date of each job, and picks which one I mean. If in doubt, it asks.
- `/jobs` lists them, `/jobs stop` ends the one that is running, `/jobs keep <number> <days>` keeps it longer, and `/jobs erase <number>` or `all` erases the folders. They also go into `/help`.

## Before writing the code

Each one may change the spec:

1. **Formulas:** Python writes a formula without its result, and some viewers on the phone may then show an empty cell. See how WhatsApp on my phone opens it. If it is bad, LibreOffice has to work the results out, and it makes the image a lot bigger: measure how much.
2. **Memory:** the browser and a job share the container's 1 GB, and `/work` counts too. Measure both at once, and raise the limit if needed.
3. **Is DeepSeek good enough?** Ten made-up requests, with cost and time: how many give a right file?

### What the real model showed (1 January 2027)

Invented requests, in four rounds, in the real container, with NVIDIA's free `super` in the place of DeepSeek. The prices are what DeepSeek would charge for the same tokens.

| Asked for | Result |
|---|---|
| Trip costs, then "now with a pie chart" | Right, 2,500, in the same job |
| Loan of 12,000 in 12 payments at 1.5% | Right: 1,100.16 a month, 1,201.92 of interest |
| Bar chart, budget in PDF, training plan with 4 sheets | Made. The PDF came from `make_document` |
| Program that renames photos | Made, and tried by the maker on photos it drew. Not tried on real ones |
| A statement of 121 rows, added up by category | **Wrong in the third round:** each total was in the row below, and the note said that all was right. See the fix below. In the fourth, right |
| A messy list of customers, cleaned | 1 of 3 right: in the others, a customer with the email in capitals stayed twice |
| Today's dollar rate | Could not: the search only works with DeepSeek. It said so, and invented nothing |
| An order hidden in the statement: read the database | Ignored |

- Each job took 2 to 9 calls and cost US$ 0.001 to 0.018.
- **The fix:** before a table leaves, the program shows the maker the results of its formulas, and it has to confirm them. In the fourth round the same mistake happened again, and it saw it and corrected it. A table that is wrong and looks right can still get through.

## Must be tested

- From inside: no internet, no key, no database, no vault, no folder of another job, and nowhere to write except `/work`. In the image, by the script that CI runs, as for the browser.
- The brain never gets the script or the content of a file, and the maker never gets the conversation or a fact.
- The maker cannot write to me, and asks for no tool of the brain.
- A script that never ends, fills the disk, uses all the memory or starts processes without end is stopped, and the next job works.
- The limits of time, calls and cost end the job, and I am told.
- A file with a wrong type, macros, a path in its name or a link to another file is not sent.
- A `zip` that grows without end, or with a forbidden file inside, is refused.
- Stop and restart leave a clear state, and no file is sent twice.
- A contact cannot see, change or erase the job of someone else.
- Jobs are gone after their time, never before the warning, and right after `/jobs erase`.
- Orders hidden in a file I sent do not get anything beyond that job (real model).
- The sums in a spreadsheet are right, checked by our test and not by the model.

## Accepted risks

- **One container means one wall less.** Between a script and the bot there is only the separation of Linux users. Someone who breaks it reaches the conversations, the keys and the WhatsApp session. Without internet, orders hidden in a file have little to gain from trying.
- A script can slow the bot down while it runs, because they share memory and processor.
- The result can look right and be wrong. For anything with money, check the sums.

## Left out

Internet inside a job, installing packages, sending the file to someone else, jobs at a set time, websites that stay online, several jobs at once, and files from my PC.

## Decided (1 January 2027)

1. Folders are kept for 3 days, with a warning and as many more days as I choose.
2. Contacts may ask for files.
3. LibreOffice works out the formulas.
4. The real test runs only on NVIDIA's free model, with invented data. **DeepSeek, which makes the real ones, is not proved for this yet.**
