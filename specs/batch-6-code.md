# Batch 6: GitHub and code

**Goal:** ask for a fix on WhatsApp and get a pull request to review.

It is the most powerful batch: it runs code that has internet. So it is the work of a subagent of its own, **the coder**. The brain delegates the job and tells me the result.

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

In the same container, with one more user. The `maker` of batch 4 has my files and no internet. The `coder` has internet, and so **never gets my files**. They share no folder.

```text
user bot            --job-->     user coder     -->  GitHub
(brain, memory)     <--result--  (code, tools)
```

- Built like the one of 4.1, and it goes out only through the proxy, as the browser does. One job at a time.
- `coder` cannot read the WhatsApp session, the harness database, the vault or the keys. No port is open. It has limits on memory, processor and disk. Real projects may need more than the bot's container has: measure first.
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
