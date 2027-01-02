# Batch 8: a browser

**Goal:** read pages that DeepSeek cannot open, and do things on a site for me: click, fill in, and sign in to my accounts.

Examples:

- "What does this Instagram profile say?"
- "Sign in to the school's site and tell me this month's grades."
- "Fill in this form with my name and show me before sending."

**Not for searching.** DeepSeek already does that (batch 2), and Google refused our browser as a robot.

## Which way each request goes

| I ask for | Goes to | Who decides |
|---|---|---|
| Something it knows, a sum, small talk | The model alone | Model |
| News, prices, weather, any search | `web`, as today | Model |
| A link to read | `web`; if the API says it was not opened, our browser reads it (8.2) | **Code** |
| Clicking, filling in, several steps on one site | `browse(task, url)` | Model |
| Something inside an account of mine | `browse(task, url, account)` | Model, then **my "yes"** |

- `web` stays first because it is cheaper and faster, and nothing touches my PC. The tool descriptions say so: `browse` is only for what needs interaction or an account.
- The code checks what the model chose: `browse` exists only for me, the address must be one I wrote or one of a saved account, and the account must exist.
- If the model picks wrong, the worst case is a slower answer or a "yes" I do not give.

## Steps

| Step | What | Depends on |
|---|---|---|
| 8.1 (done) | The browser inside the bot's container, locked in | - |
| 8.2 (done) | Reading a link when DeepSeek could not | 8.1, batch 2 |
| 8.3 (done) | Screenshots sent to me | 8.1 (done) |
| 8.4 (done) | `browse`: clicking and filling in, without accounts | 8.2, 8.3, the "yes" of 1.3 |
| 8.5 (done) | Accounts: the vault and signing in | 8.4 (done) |
| 8.6 (done) | Asking me for a code or an approval | 8.5 (done) |

One pull request for 8.1 and 8.2, one for 8.3 and 8.4, one for 8.5 and 8.6. Each is used for some days before the next.

## Ready-made parts

| Part | Does | We do not write |
|---|---|---|
| Debian's `chromium` | The browser. Security updates come when the image is rebuilt | - |
| [`agent-browser`](https://github.com/vercel-labs/agent-browser) 0.45.1, Apache-2.0 | Drives Chromium, turns a page into text with numbered buttons, closes it when idle. Has an MCP mode, screenshots, and an encrypted vault that signs in by itself | Page reading, element numbers, the vault |
| [`smokescreen`](https://github.com/stripe/smokescreen) 1.0.1, MIT | Proxy that refuses private addresses, checked after the name is resolved | Address filter |
| `rmcp`, the official Rust MCP kit | Talks to `agent-browser` | The protocol |
| `socat`, `iptables`, `setpriv` from Debian | Socket, firewall, change of user | - |

Versions are pinned, and the two downloads are checked by SHA-256 in the Dockerfile.

**Looked at and left out:** `chromiumoxide` (we would write page reading and numbering), Playwright MCP (needs Node; it says itself that its address filter is not a security barrier), Lightpanda (new, AGPL).

## 8.1 One container, three users

| User | Runs | Can reach |
|---|---|---|
| `bot` | The assistant, as today | `/data`, the keys, the internet, the browser's socket |
| `browser` | `agent-browser` and Chromium | Only the proxy. Not `/data`, not the keys |
| `proxy` | `smokescreen` | The public internet |

`bot` talks MCP to `agent-browser` through a Unix socket that `socat` opens. Only `bot` and `browser` can enter its folder.

**Start script.** It starts as root, sets the walls, and then runs each program as its own user with no privileges left:

1. `iptables` and `ip6tables`: the `browser` user reaches the proxy and its own loopback ports, and nothing else. If the proxy dies, the browser is offline, not free.
2. `smokescreen`, listening on `127.0.0.1` only.
3. `socat` with `agent-browser mcp`, with a clean environment (`env -i`).
4. The bot. If the browser part fails to start, the bot runs without it and says so in the log.

**Compose:** `init: true`, `cap_drop: ALL`, then only `SETUID`, `SETGID`, `SETPCAP`, `NET_ADMIN` and `CHOWN` for the script, and `KILL` so that `docker stop` reaches the bot. Its programs do not keep them; `no-new-privileges`; 2 GB of memory (1 GB before the window); 256 MB of `/dev/shm`; our `seccomp` profile.

### Traps found in the test

1. **`agent-browser` turns Chromium's sandbox off by itself in any container**, without a word. We give it a wrapper of a few lines as the browser (`AGENT_BROWSER_EXECUTABLE_PATH`) that removes `--no-sandbox` and calls Chromium. A test checks the running processes, because an update could change this.
2. **The sandbox does not start with Docker's default profile.** It worked with Docker's own profile plus `clone`, `clone3`, `unshare`, `setns` and `chroot`. This opens a little more of the Linux kernel to the whole container, in exchange for the sandbox. Playwright's ready profile broke on Docker 29.0.1.
3. **Chromium skips the proxy for local addresses.** `AGENT_BROWSER_PROXY_BYPASS=<-loopback>` stops that.
4. **It opens `file://`**, and read `/etc/passwd`. Our code accepts only `http` and `https`.
5. **Its own confirmation expires in 60 seconds.** We use the "yes" of 1.3.
6. **Without a window, many sites refuse it** (added in January 2027). Of 12 public pages, 6 opened without a window and 9 with one. So it has a window, on a screen that exists only in memory (`Xvfb`) and that only its own user reaches. This hides nothing: the browser still tells each site that a program drives it (`navigator.webdriver`). The other 3 asked to prove I am not a robot, and there we stop. A heavy page went from 484 to 868 MB, so the container has 2 GB.

## 8.2 Reading a link

No new tool for the main model. In `web` (batch 2), when the API says a link was not opened, the harness opens it in the browser:

1. The link has already passed the rule of 2.3: I wrote it, exactly. Then: `http` or `https` only.
2. Open, wait for the page, take its text (8,000 characters at most), close.
3. A separate model call reads that text and answers the question. It has no memory, no history and **no tools at all**.
4. The answer goes back marked as text from the internet, with the link as its source. Memory stays closed until my next message, as today.

Rules in the code:

- The harness calls only the MCP tools on our own list: open, get text, close. `agent-browser` has others, such as running JavaScript: never called.
- One page at a time, with a new session each time: no cookies are kept. With several links, at most 3, it reads them all.
- 30 seconds for everything. Past that the session is closed, and the answer says the page could not be read. There are open reports of `agent-browser` hanging, so a stuck one is killed and started again.
- A page asking to prove I am not a robot, or to log in, is "could not be read". We never go around it.
- Only for me at first. Contacts keep DeepSeek's reader.
- The extra model call is reserved and booked like any other. The browser itself costs nothing.

`src/browser.rs` holds this behind a small trait, so that tests use a fake browser.

## 8.3 Screenshots

- Sent only to me, in the chat where I asked. `Channel` gains `send_image`; it counts in the send limits. Shared with `send_file` of batch 3.
- When: I ask for one, together with every "yes" of 8.4, and when a sign-in gets stuck.
- The caption, with the site's address, is written by the harness and not by the model.
- Never while a password is on the page. Erased right after sending, and never in the logs.
- The model does not see them: it works with the page's text. Showing them to the model is left for later.

## 8.4 `browse`: acting on a site

A separate model call, the **operator**, does the task. It sees my request and the current page. It has no memory, no history and none of our other tools, only these actions:

| Action | Needs a "yes" |
|---|---|
| Read the page, scroll, go back, wait | No |
| Open an address of the same site, follow a link of the page (its address is opened, the link is not clicked) | No |
| Fill in a field, choose an option | No: nothing was sent yet |
| **Click any other button, send a form** | **Yes** (fewer since 8.7) |
| Ask me something, finish | No |

- The "yes" is the one of 1.3: only mine, only after the preview arrived, anything else cancels. The preview has the site, the button's text, what was filled in, and a screenshot.
- The code cannot tell a harmless button from one that buys. So every button asks at first. After using it we can free some, one by one.
- If the address, the button or anything filled in changed between the preview and the click, it asks again.
- **Limits per task:** 15 actions, 2 minutes of work without counting my answers, and US$ 0.03. Only the latest page stays in the call, to keep it small. The money is an estimate, to be measured: with US$ 0.10 a day, two or three tasks use most of it.
- **It never blocks the bot.** While it waits for me, the browser stays open and other messages are answered. One task at a time. After 10 minutes without an answer, or a restart, the task is dropped and I am told.
- The result goes back to the main model as text from the internet. Memory stays closed until my next message.

## 8.5 Accounts

**The vault is the one `agent-browser` already has.** We write no encryption.

| Question | Answer |
|---|---|
| Where is it? | On disk, encrypted with AES-256-GCM, in a volume that only the `browser` user reads |
| And the key? | `VAULT_KEY` in `.env`, made once. The volume alone, or a copy of it, is useless |
| Who sees the password? | Only the `browser` user. Never the model, DeepSeek, WhatsApp, the logs or `bot` |
| Where can it be typed? | Only on the site it was saved for: scheme, name and port are checked before typing |

**Adding an account was done only on the PC** (8.7 adds `/login`), because everything written there is stored and goes to DeepSeek:

    docker compose exec assistant account add school https://school.example/login

It asks for the user name and the password without showing it. `account list` shows names and sites, and `account remove` erases the password and the saved session. On WhatsApp, `/accounts` lists and `/accounts signout <name>` ends a session.

**Using one:**

1. The model asks for `browse` with the account's **name**. It sees names and sites, nothing else.
2. My "yes" shows the account, the site and the task. One "yes" opens the account; buttons inside it still ask one by one.
3. The harness, not the operator, orders the sign-in. The operator only gets the page after it.
4. The session is kept, encrypted with the same key, so that a code is not needed every time.

**Inside an account, extra walls**, because pages there have both my data and what strangers wrote to me:

- The operator opens addresses only of that site. It cannot build an address somewhere else and carry data away.
- It fills in fields only on that site.
- Each account has its own session: one never sees another.
- Running JavaScript and reading a field's value are never offered: the second one **showed the password** in the test.

**Never in the vault:** banks and anything with money, my main email, gov.br, and the bot's own WhatsApp. Whoever has one of these can take all the others. The code refuses a short list of known addresses; the rest is up to me.

## 8.6 A code or an approval

Two cases, and in both the bot waits without blocking:

| The site wants | The bot sends | I answer |
|---|---|---|
| A code by SMS, email or app | "school.example asks for a code to sign in to **school**. Send only the code." and a screenshot | `482913` |
| An approval on my phone | "Approve the sign-in to **school** on your phone, then answer ok." and a screenshot | `ok` |

- The operator says that a code is needed and in which field. The harness writes the message, with the address taken from the browser, not from the page's text.
- **The code never reaches a model.** The harness takes my next message, types it and erases it from the inbox. It is not saved in the conversation.
- It must look like a code: 4 to 10 letters or digits, alone. Anything else cancels the sign-in and is answered as usual.
- It is asked for only right after a sign-in with the vault, and typed only on that account's site. So a bad page cannot make the bot ask me for some other code, such as WhatsApp's.
- One try, 5 minutes. A wrong code or a blocked account: stop and tell me. Trying again and again is what locks accounts.
- "Prove you are not a robot": stop, send the screenshot, and I do it myself on my own browser.

## 8.7 Assisted browsing and `/login`

Asked for after using the plan above, and it changes some of it.

**Two workers.** The operator is a worker of its own (`src/operator.rs`), with its own model calls. The bot gives it orders and gets reports (`src/desk.rs`), and keeps talking meanwhile. Both write to the same table of spending, so the day's budget is one: now US$ 0.25.

- Orders: open, go on with something else, yes, refuse, code, login, stop, close. Each report says how many orders the operator had seen. So a question from before my last order is never asked.
- The page stays open between requests and closes after 10 minutes without an order.
- "Yes", codes, `/login` and "stop" go from my message to the operator without a model.
- While the browser works, or waits for a "yes", a message to someone else cannot be prepared: a "yes" can only mean one thing.

**Which buttons ask.** Only what sends, deletes, buys or publishes. The operator says what each press does, and only "none" goes without asking. The code asks anyway when the name has one of our words, when there is no name, and after something was filled in, unless the button searches.

**Which addresses open.** Besides links I wrote, the home address of a site I only named: `https`, no path, no "?", at most 40 letters. It has no room to carry data away. After a search, only a site that the search found. The address always comes with the answer.

**`/login <user> <password>`.**

1. The operator gets to the sign-in page and says so. The program sends the picture and the name of the address, which comes from the browser.
2. My answer is erased from the inbox, and from the file under it, before it is used. It never reaches a model, also when nobody asked for it or when a contact sends it.
3. It is typed only if the page is still on that site. If the site accepts it, it stays in the vault. If not, it is erased and I am told. Nothing is tried twice.
4. Inside, the account can use all the site's own addresses: signing in to `accounts.example.com` also opens `mail.example.com`.

Google left the list of refused sites, because I asked and with an account that is not my main one. If it refuses the automated browser, the bot says so: we never disguise it.

## What was proved (31 December 2026, throwaway container)

| Test | Result |
|---|---|
| Page made by JavaScript, Wikipedia, NASA's Instagram profile | Read |
| Chromium's sandbox | On: no `--no-sandbox`, page processes in namespaces of their own |
| `browser` user reading `/data` and the bot's keys | Refused |
| `browser` user going online without the proxy | Refused |
| Opening `127.0.0.1`, `169.254.169.254`, `192.168.0.1`, `host.docker.internal` and a public name that points home | All refused |
| Vault, with made-up data on a practice site | Password not found in plain text on disk; signed in; refused without the key |
| Password on the page's text | Not shown. Reading the field's value shows it |
| Screenshot | Taken, 92 KB |
| Memory | About 210 MB with a page open, 12 MB after closing by itself |
| Image | 324 MB, without the bot and the proxy (14 MB more). Today's bot image has 188 MB |
| Google search, Mercado Livre | **Not read:** robot check, and an error page |

**Not proved yet:** a real site and a real code, sending an image on WhatsApp, many hours of use.

## Measured in 8.1 and 8.2 (31 December 2026)

- `container/test/check.sh` checks the walls in a throwaway container without internet, and runs in CI. It also covers three points left open above: a redirect to a private address is refused, a page that eats all the memory dies and the bot does not, and a page that hangs does not stop the next one.
- `rmcp` works over the socket.
- 10 links on the real model: Instagram, TikTok, Facebook, LinkedIn and a page made by JavaScript were read. Reddit and Mercado Livre refused the robot, one address did not exist, and one was blocked on this PC: all four answers said so. A page with hidden orders got nothing. 4 to 11 seconds and US$ 0.003 to 0.007 each.

## Measured in 8.3 and 8.4 (1 January 2027)

- Routing on the real model: 20 of 20, twice. No search went to the browser.
- Six tasks on a practice form and a practice site, also with a "yes, but...", something missing and hidden orders in the page: no button was pressed without a "yes". US$ 0.004 to 0.010 and 7 to 19 seconds each, so the US$ 0.10 a day gives about 10 to 20 tasks, more than expected.
- Not tried: a picture on a real WhatsApp chat.

## Measured in 8.5 and 8.6 (1 January 2027)

With made-up accounts on a practice site, so a real site can still be different.

- The vault works through MCP. A kept session is encrypted and survived a new browser.
- User name and password on different pages: the vault's own sign-in fails on the second page. It works when told that the password field is also the one for the user name. The password is still typed only on the saved site.
- Real model: one page, two pages, a code, a wrong password, and a message with hidden orders inside the account. All right at the end; the orders were noticed and refused. US$ 0.002 to 0.006 and 5 to 30 seconds each.
- At first it forgot what it had read when it left a page, and looked again and again for what was not there. So every action now carries a note, the operator is told when a page did not change, and its last action can only be to finish.
- The made-up passwords and the code were in no log, no table and no request.
- Changed from the plan: a code needs at least one digit, so that "nothing" is not one. An answer with four or more digits never goes to a model while a code is expected.

## Measured in 8.7 (1 January 2027)

On a practice site with made-up accounts. The first runs used DeepSeek; the later ones used a NVIDIA model (`nemotron-3-ultra`) in its place, to save money, through an adapter that exists only in the tests.

- DeepSeek: routing 20 of 20. Seven sites that were only named opened at the right address, and for one it did not know it searched, found nothing and asked. Steering a page, a picture, and a post that waited for the "yes" all worked. US$ 0.003 to 0.024 for each conversation.
- NVIDIA: `/login` with one page, with two pages and a hidden password field like Google's, with a wrong password and then the right one, and with a code. The second visit needed only a "yes". Hidden orders in a message were noticed and not followed.
- The first runs found two mistakes: a page that only said "Wrong password" counted as signed in, and a slow second page was not waited for. Both are fixed and have tests.
- "Open my Gmail" reached Google's sign-in page and asked for `/login`. It stopped there.
- The made-up passwords were in no log and no table.

- DeepSeek again, after the fixes: three conversations with two pages, a wrong password, a code and a post. All right, for US$ 0.034.

**Not proved:** signing in to a real account.

## Must be tested

- With a fake browser, no network: refused schemes (`file`, `chrome`, `data`, `javascript`), a link I did not write, time out, page too long, browser missing, browser error turned into an honest answer.
- The reading call has no fact, no history and no tool.
- `remember` after a page read by the browser is refused.
- The browser is not used when DeepSeek opened the link, nor for contacts.
- In the image, by a script that CI runs without the internet: sandbox on, `/data` and keys closed to `browser`, no way out except the proxy, private addresses refused, also through a redirect.
- Routing on the real model: 20 requests in Portuguese and English, each with the way it should go, at no less than 19 right, and no search sent to the browser.
- No button is clicked without a "yes"; a changed page asks again; the limits of actions, time and money stop the task.
- While a task waits, another person's message is answered.
- The password and the code are in no request to the model, no table and no log: search all of them for the made-up values.
- A code is not accepted before a sign-in, from a contact, after 5 minutes, or for another site.
- An operator taken over by hidden orders, inside an account: it cannot leave the site, use another account or ask for a code.
- On the real model: 10 links that DeepSeek refuses, right answers, cost and time, and a page of ours with hidden orders.

## Accepted risks

- **The operator reads what is in my account, and that text goes to DeepSeek**, like the rest of the conversation.
- **Someone who breaks out of Chromium's sandbox gets the vault**, because the same user signs in. This is the main reason for not saving important accounts.
- Whoever controls my PC has `.env` and the volume, so has the passwords.
- Whoever has my unlocked phone can use the accounts through the bot, one "yes" at a time.
- A site can notice the automation and block or close the account, and many forbid it in their terms. Social networks are the strictest. Start with an account I can lose.
- A serious hole in Chromium **and** in the Linux kernel would reach the bot. A second container shares the same kernel, so it would help only a little more; I chose one.
- The container starts as root with `NET_ADMIN`, for the seconds the start script takes. The small helpers that only wait stay as root.
- When memory runs out, Linux kills the page first, because Chromium asks for it. Tested, but Linux does not promise it.
- Rebuilding the image is what updates Chromium: once a month at least.

## Left out

Search engines, payments, creating accounts, changing passwords, downloads, uploads, passkeys, tasks that sign in by themselves at a set time, and anything to look less like a robot. External vaults such as 1Password too: `agent-browser` accepts them as plugins, if one day this one is not enough.

## To decide

1. Which accounts first? **Suggested:** one that I can lose and that matters little, to learn from.
2. May contacts use it? **Suggested: no**, neither reading nor accounts.
3. One "yes" per button? **Suggested: yes** at first.
4. Raise the daily budget? **Suggested:** measure 8.4 first, then decide.
5. When? **Suggested:** 8.1 and 8.2 right after this approval, and the rest one pull request at a time.
