# Batch 6: GitHub and code

**Goal:** ask for a fix on WhatsApp and get a pull request to review.

It is the most powerful batch: it runs code. So it runs somewhere else.

## Steps

| Step | What |
|---|---|
| 6.1 | Ask about GitHub, read only |
| 6.2 | A workspace for code, with internet |
| 6.3 | A coding job that ends in a pull request |

## 6.1 Reading GitHub

- Tool `github(question)`: open pull requests, checks, issues.
- A GitHub token for **chosen repositories only**, and read only. Chosen in `GITHUB_REPOS`.
- Titles and comments are written by others: the reader from batch 2 reads them.

## 6.2 A workspace for code

The one of batch 4 has my files and no internet. This one has internet, and so **never gets my files**. They are two services, and share no folder.

```text
harness container  --job-->  code container  -->  GitHub
(WhatsApp, memory)  <--result--  (code, tools)
```

- Built like the one of 4.1: the same program started in another way, in a service of its own, one job at a time. It talks to the harness through a socket too.
- The workspace has no WhatsApp session, no harness database, no folder of my PC and no open port. It runs as a normal user, with limits on memory, processor and disk.
- Each job starts from a clean copy, erased at the end.
- It holds a second GitHub token: write to branches and pull requests of the chosen repositories. `main` stays protected by the rule that already exists.
- **The agent never sees that token.** It runs as another user, without it in its environment. Only our program reads it, after the agent has finished.
- The agent needs the internet to download packages, so what runs there **could leak what it sees**. That is why it sees only the repository and a DeepSeek key of its own.

## 6.3 A job

1. "Fix the typo in the assistant's README and open a PR."
2. Preview: repository, task, time and cost limits. My "yes".
3. OpenCode does the work inside the workspace, then runs the project's checks.
4. Our program in the workspace, and not the agent, pushes a new branch and opens the pull request.
5. I get the link and a short summary. If checks fail, it opens as a draft and says so.

- 20 minutes at most. `/job` shows it and `/job stop` ends it. The bot keeps answering meanwhile.
- One job at a time. A restart in the middle ends it, and I am told.
- **Merging is always mine.** Never a force push, never a change to `main`, secrets or `.github/workflows`: our program checks the changed files before pushing.

## Cost

The coding agent calls DeepSeek by itself, outside the harness's daily cap. It gets **its own key and its own budget**, `CODE_BUDGET_USD` per job.

**Another way, to try first:** the agent calls the harness instead of DeepSeek, and the harness passes the call on and books it. Then the limit is ours, and the agent has no key at all.

**Before writing the code:** find out how to really stop it at that value, and measure 3 small jobs. Without a real stop, this batch does not go on.

## Must be tested

- The workspace cannot see the harness's files, database or secrets, and the agent cannot read the GitHub token.
- A job for a repository outside the list is refused.
- Changes to workflows are refused, even if the agent made them.
- Time limit, stop and restart all leave a clear state and no repeated pull request.
- A repository with orders hidden in its README does not get anything beyond its own branch.

## Left out

Merging, publishing versions, deploying, several jobs at once, and using my PC's own programs.

## To decide

1. Which repositories? **Suggested: only this one to start.**
2. How much per job? Decide after the 3 measured jobs.
