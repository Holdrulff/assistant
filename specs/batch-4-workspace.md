# Batch 4: a workspace

**Goal:** ask for something that has to be made, such as a spreadsheet, a chart or a small program, and get the file on WhatsApp.

Today the bot only writes text. To make a real file well, the model has to write code, run it and look at the result. That code may be wrong, or be led by orders hidden in a file, so it runs in a place with nothing to steal and no way out.

## Which way each request goes

| I ask for | Who does it |
|---|---|
| A plain Word document | `make_document` (3.5). No code runs |
| A spreadsheet, a chart, a PDF with tables, a converted or cleaned file | **Workspace** |
| A small program for me to use | **Workspace** |
| A change to a project on GitHub | Batch 6, in a place of its own |

## Steps

| Step | What | Depends on |
|---|---|---|
| 4.1 | The container, locked, that runs one script | - |
| 4.2 | A job: from my request to a file in the chat | 4.1, `send_file` of 3.5 |
| 4.3 | A job that starts from a file I sent | 4.2, 3.1 |
| 4.4 | "Change column B": going on with an earlier job | 4.2 |

## 4.1 The container

```text
harness container  --script-->  workspace container
(WhatsApp, memory,  <--output--  (Python, the job's folder,
 keys, model calls)   socket      no internet, no keys)
```

- A second service in `docker-compose.yml`, with an image of its own. It starts the same program in another way (`assistant workspace`).
- **No network at all** (`network_mode: none`). The two talk through a socket in a small shared volume, and nothing else is shared. No port is open, and the harness never needs the Docker socket.
- **It only runs scripts.** The model is called by the harness, so the workspace has no key, and every call is booked in the daily budget as always.
- It has no WhatsApp session, no database, no memory, no `.env` and no folder of my PC.
- No special permissions, read-only system, and limits on memory, processor, number of processes and disk.
- Two users: one keeps the folders of all jobs, and the other runs the script and sees only the folder of its own job.
- Inside: Python with what makes spreadsheets, charts, Word and PDF. **Nothing is installed during a job.** What is missing goes into the image, in a pull request.

## 4.2 A job

1. "Make a spreadsheet of my trip costs: flight 900, hotel 1200, food 80 a day for 5 days."
2. The bot passes the task on with the tool `make(task)` and says that it started. It goes on answering meanwhile, as with the browser.
3. A separate worker writes a script, has it run, reads the output and fixes it. **It sees only the task and the job's files**: no memory, no history and none of our tools.
4. Our program checks the file, and not the model: it exists, it opens, it is of an accepted type and within the size.
5. The file arrives in my chat with one or two lines about what it has.

- **No "yes" for this.** The file goes only to the chat that asked. Sending it to someone else is left out.
- Only I can use it. Contacts do not get the tool.
- One job at a time. A restart in the middle ends it, and I am told. It does not start again by itself.
- If it cannot do it, it says so and why. It never sends a file that failed the check as if it were good.
- If the task needs facts from the internet, the bot looks them up first with `web` and puts them in the task.

| Limit | To start | Why |
|---|---|---|
| Whole job | 5 minutes | Nobody waits longer for a spreadsheet |
| One run of a script | 30 seconds | Stops a loop without end |
| Model calls | 12 | Most jobs should need 2 to 4 |
| Cost of one job | US$ 0.05 | A fifth of the day |
| Output the model reads | 4,000 characters per run | Cost |
| Files sent back | 3, up to 20 MiB each | |

These are guesses, to be measured in 4.2.

**Accepted types:** `xlsx`, `csv`, `docx`, `pdf`, `png`, `txt`, `md`, `py`, and `zip` with only these inside. Never a program ready to run, nor a spreadsheet with macros.

**A program for me** comes as a text file, with how to use it. The message always says: read it before running, since on my PC it has no walls around it.

## 4.3 Starting from my file

"Add up this statement by category", with a CSV.

- The file is received with the rules of 3.1, and copied into the job's folder under a name that we choose.
- What is in it is data. Without internet, keys or tools, orders hidden in it can at most spoil the result.
- **The model reads parts of it, and they go to DeepSeek**, as everything else does. The worker is told to look at the columns and a few rows, not at everything, but this is not a wall.
- The original is never changed: the result is a new file.

## 4.4 Going on with a job

- A job's folder is kept for **7 days** after its last use, so that "now with a chart" works. Then it is erased.
- **This is an exception to "files are not kept"**, and only for jobs: the folder stays in the workspace, and never goes into the logs or the backup of the conversations.
- The bot sees the number, the title and the date of each job, and picks which one I mean. If in doubt, it asks.
- `/jobs` lists them, `/jobs stop` ends the one that is running, and `/jobs erase <number>` or `all` erases the folders. They also go into `/help`.

## Before writing the code

Each one may change the spec:

1. **The walls:** a container without network, talking through a socket in a shared volume, on Docker for Windows.
2. **Formulas:** Python writes a formula without its result, and some viewers on the phone may then show an empty cell. See how WhatsApp on my phone opens it. If it is bad, LibreOffice has to work the results out, and it makes the image a lot bigger: measure how much.
3. **The disk limit:** Docker's volumes have none of their own. Find one that really stops a script.
4. **Is DeepSeek good enough?** Ten made-up requests, with cost and time: how many give a right file?

## Must be tested

- From inside: no internet, no other container, no key, no database, and no folder of another job.
- A script that never ends, fills the disk, uses all the memory or starts processes without end is stopped, and the next job works.
- The limits of time, calls and cost end the job, and I am told.
- A file with a wrong type, macros, a path in its name or a link to another file is not sent.
- A `zip` that grows without end, or with a forbidden file inside, is refused.
- Stop and restart leave a clear state, and no file is sent twice.
- A contact cannot start, see or erase a job.
- Folders are gone after 7 days, and right after `/jobs erase`.
- Orders hidden in a file I sent do not get anything beyond that job (real model).
- The sums in a spreadsheet are right, checked by our test and not by the model.

## Accepted risks

- A container shares the Linux kernel with the others. Someone who breaks out of it reaches the rest of Docker. A virtual machine would be safer, and heavier than this is worth.
- The result can look right and be wrong. For anything with money, check the sums.

## Left out

Internet inside a job, installing packages, sending the file to someone else, jobs at a set time, websites that stay online, several jobs at once, and files from my PC.

## To decide

1. Keep the folders for 7 days? **Suggested: yes.** Without it, each change starts from zero.
2. May contacts ask for files? **Suggested: no.** It costs more than an answer, and runs code.
3. LibreOffice, if the formulas need it? **Suggested:** decide after seeing it on the phone.
