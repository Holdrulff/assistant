# Batch 10: a page of my own for passwords

**Goal:** I send `/vault`, open the link, and add an account on a page, on my phone or PC: the site, my user name and my password. Nobody on the way can read the password: not WhatsApp, Vercel, a model, the bot or a log.

It replaces `/login <user> <password>`, which leaves the password on my phone, in WhatsApp's backups and on the screen.

**Status: 10.0 done on the PC, on 2 January 2027. 10.1 is done too: the keeper runs in the container, and nobody uses it yet.** Two reviews tried to break earlier versions on paper, and their fixes are here. The version without a master password came after them and was not reviewed yet.

## What is decided

- The page also works on the phone, without Tailscale. It is on Vercel, only as a file, in a project of its own (`vault-page`, private).
- The one-time key is checked by the keeper, on the PC. The packet comes back through WhatsApp.
- `/login` with a password ends. The command is `/vault`.
- **Only I use the vault:** the number in `ALLOWED_WHATSAPP_NUMBER` (`.env`), checked on every message.
- **Saved accounts stay saved,** through restarts and new versions, until I remove them. There is no master password: the vault opens by itself when the bot starts.
- Gmail may be kept like any other account.

## What is weak today

| Weakness | After this batch |
|---|---|
| The password is a WhatsApp message | WhatsApp carries a sealed packet, which stops being useful in 10 minutes |
| Chromium's user can read the whole vault. Who breaks out of its sandbox gets every password at once | It gets only the ones used from then on |
| I may give a wrong or false link, and the password goes there | Known names use a reviewed address. Others need my address and the one the bot finds to agree |

## The pieces

```text
my phone or PC
   1. a page, without any secret, that seals what I type
   2. WhatsApp carries the sealed packet, like any message of mine
   v
bot: is it from my number? It cannot open the packet, and hands it over
   v
keeper: own user, own volume, own small program. Only it checks the one-time key and opens the packet
   ^
browser: asks for one password, once, with permission
```

**No port is opened on the PC.** It works anywhere WhatsApp does.

- **The page** is one file without any outside part. Anybody can open it, and finds nothing: it has no data, and without a link of the keeper it does not even show the fields. It cannot read the vault, only write a packet for it. Each address of Vercel is a separate site for the browser, so no other page shares its storage.
- **The keeper** is a small Rust program of its own, with few dependencies: no bot, WhatsApp, model or browser in it. It runs in the same container, with its own Linux user and no network at all, and only it reads the vault.
- **The bot** gets names and sites from it. No answer on its door has a field for a password or a user name.
- **The browser** asks for one password in the agent-browser's own way of asking another program for it (`--credential-provider`, which 0.45.1 has). It compares the page's address with the account's before typing: see what 10.0 proved.

## 10.1 `/vault`

1. I send `/vault`. The program checks that the message comes from `ALLOWED_WHATSAPP_NUMBER`. The keeper makes **a new pair of keys, only in memory**, and the bot answers with a link. It works once, for 10 minutes, and a new link ends the one before.
2. I open it in a **private window**. What comes after the `#` never reaches Vercel. The page checks the keeper's signature. Wrong or late: an error and no field.
3. I write the site: a name ("github", "gmail") or an address (10.2). The page shows, big: "Your password will be typed only on **github.com**". Only then can I write the user name and the password.
4. I press "Send". The page seals everything, **clears the fields**, and shows two buttons: open WhatsApp with the packet written, or copy it. I send it.
5. The program takes that message before any model, wherever it is among others, and keeps it out of the conversation. **It checks my number again.** The keeper opens the packet, checks everything, saves the account and throws the key away. The bot says: "Saved: github, for github.com."

- The exact format of the link and the packet is in [the contract](vault-contract.md).
- The packet in WhatsApp's history is useless: its key is gone. Not even I can open it later.
- `/vault remove github` removes an account, and `/accounts` lists them, as today. To change a password, I remove the account and add it again.
- **A link comes only as the answer to a `/vault` that I have just sent. One that I did not ask for is false**, also when it looks right and comes from the bot's chat.

**Only me, always:**

- The number is compared in one place, for the command, for the packet and for the "yes" of 10.4. It is the one WhatsApp gives with the message, never one written in the text.
- Contacts, groups, Instinct and the models have no way in: no tool opens the vault, adds, removes or reads.
- Without a valid number in `.env`, the program does not start.
- If I change the number, the accounts stay, and the new number is the owner. So who can write in `.env` can take the vault.

**The page is what has to be protected**, since who changes it reads what I type:

- **For now, each push to `main` of `vault-page` publishes it** (changed on 2 January 2027), only with made-up data. A private repository in a free account has no protected branch, so whoever can push can change the page. **Before the first real password this is decided again:** publish by hand, or protect the branch. Two-step verification on both accounts, and by then no agent or program can push or publish there, the Vercel connector of Claude included.
- Nothing runs on Vercel's side. Only the page's own script runs, known by its hash, and it cannot connect to anything. Nobody can show the page inside another, and no copy of it is kept.
- The address is `https://holdrulff-vault.vercel.app`, and no other.
- Before each link the program compares the page and its four security headers (`Content-Security-Policy`, `Cache-Control`, `Referrer-Policy`, `X-Content-Type-Options`) with the copy in its image. One difference: no link, and it tells me. **This is an alarm, not a wall:** it sees what Vercel gives to the PC, not what my phone shows.
- After any alarm, or a problem with the Vercel account: clear the site's data on each device, or move the page to a new address.
- To change the page: publish, compare, rebuild the bot's image, try a link.

## 10.2 From the name to the right address

**A name on our list** ("github", "gmail"): the exact address where the password is typed is in `contract-sites.json`, the same file in the page and in the keeper, reviewed in pull requests. The keeper refuses a packet where the two do not match.

**Any other site:** I go to it in my own browser, until it asks for the password, and paste that address in the page. Only the beginning is kept (`https://accounts.example.com`). The page shows it alone and big, and waits for "This is right". It warns when the address is almost a name of our list (`gthub.com`) or has letters of other alphabets (`xn--`).

After it is saved, and before the first use, the bot's browser goes there by itself, **without the password**:

| The bot's browser | The answer |
|---|---|
| Reaches a sign-in on the same address | "Ready to use" |
| Reaches another address | Shows the two. Nothing is typed until I add the account again with the right one |
| Is refused by the site | "This site does not accept robots." The account stays, and I may remove it. We do not hide that we are a robot |
| Cannot tell, as when the password comes only after the user name | Says so, and the first sign-in shows |

- The approved address is kept with the password. If a sign-in later stops somewhere else, nothing is typed and the bot tells me where it stopped.
- No model and no search gives an address: false pages buy ads to be the first result.
- `container/never` (banks, gov.br, WhatsApp, some email) is refused by the page before the password, and again by the keeper.
- **Gmail** is accepted, with two warnings: Google often refuses automated browsers, and that password resets almost all the others. The permission of batch 5 stays the better way.

## 10.3 How it is kept

- One encrypted file, XChaCha20-Poly1305, from reviewed libraries (RustCrypto), in a volume that only the keeper reads. Each change writes all of it again: temporary file, `fsync`, rename.
- The key is `VAULT_KEY`, which is already in `.env`. At the start it goes only to the keeper, and no other program of the container sees it. A copy of the volumes without `.env` opens nothing.
- The key that signs the links is inside the same file. A command on the PC shows its public half, which goes in the page.
- **The accounts depend on two things: the volume and `VAULT_KEY`.** Without one of them, they are lost. A backup needs both, kept in different places.
- A file that does not open is never replaced or erased. The bot says so, and goes on without accounts.

## 10.4 Using an account

1. As today, the bot asks: "Sign in to **github** (github.com)?" and I say "yes", from my number.
2. The harness, never a model, tells the keeper: this account, for one sign-in, in the next 60 seconds.
3. The sign-in happens in a new browser with one tab. Everything left of the browser's user is killed before it, not only what is called `chrom`.
4. The keeper gives the password, and the permission ends with the sign-in. agent-browser asks for it **twice** when the user name and the password are on two pages, so a permission is for at most two answers.
5. A password the site refuses is marked, not tried again, and I am told.

- **Kept sessions** (cookies) are worth almost a password. Each account has a key of its own for them. The new browser of step 3 starts with the key of that account and no other.
- Codes stay as in 8.6. The keeper does not store what generates them: password and code in the same place are one lock, not two.
- **No password is ever shown again**, on the page or in the chat. The program has no such request.
- `/login` with a password stops working. If I send one anyway, the bot erases it, does not use it, tells me to change that password, and says "use /vault".

## Against each attack

| Attack | Defence | Test |
|---|---|---|
| Someone who is not me sends `/vault`, a packet or a "yes" | `ALLOWED_WHATSAPP_NUMBER`, on every message | A saved contact, an unknown number, a group, and my number only written in the text |
| Someone reads my WhatsApp, its backup or my phone later | Only sealed packets, whose keys are gone. The page has cleared its fields | The same packet again is refused, also after a restart. Going back to the page shows nothing |
| Someone sends me a false link | I open only what I have just asked for, and look at the address. On the real page, without the signature there is no field. **The weakest point: it depends on me.** They get only what I type there, not the vault | Signature missing, wrong, old |
| The page is changed on Vercel | Only I publish (before the first real password), two-step verification, a private window, and the alarm | One different byte or header stops the links |
| A packet is changed, cut, or used with another link | It only opens with the link that made it | Each one is refused, and nothing is saved |
| Another user of the container answers in the keeper's place, or reads its files | Its doors are in a folder of root, and both sides check who is there | `bot`, `browser` and `maker` try |
| Hidden orders in a page or a message | No model has a tool that opens the vault, adds, removes or reads | The tools offered to each model are listed in a test |
| A page changes between the check and the typing | New browser, one tab, and the address compared right before typing | The pages of 10.0 that move in that moment, again with each new version of agent-browser |
| A volume or a backup of it is copied | `VAULT_KEY` is not in it | The made-up password is searched for in the volumes and the image |
| Secrets left behind | Not in arguments or logs. `VAULT_KEY` not in the environment of the others. Memory erased after use, no core dumps, no swap for the container | Search of `/proc`, logs, tables and disk |
| Flooding | One open link at a time, packets of one size, only from my number | Others are refused |

If any wall of the keeper fails to go up, the keeper does not start, and the bot goes on without accounts.

## What it does not protect from

- **Who copies the whole disk of the PC.** They get the volume **and** `.env`: every password. This is the price of not having a master password. **BitLocker is a requirement** before the first real password, and it does not cover files copied while the PC is on.
- **Who has my unlocked phone, or my WhatsApp open on another device.** For the bot, that is me. They cannot read a password, but they can use, add and remove accounts.
- **A virus on the PC or the phone**, a bad browser extension, or a phone keyboard that sends away what I type.
- **Who takes over the page's Vercel account, or Vercel itself.** They read what I type from then on, and a false page can stay in my browser after the real one is back.
- **The bot itself taken over.** It controls the browser and is the one that checks my number, so it can use the accounts without my "yes", read what was typed, and send a false link. My "yes" protects from a model that was fooled, not from this.
- **The bot's browser taken over.** It gets the passwords and sessions used from then on.
- **Who takes over the container as root.** The vault is always open.
- **The site itself**, and what its pages show: that still goes to DeepSeek.

So the rule of batch 8 stays: **only accounts that I can afford to lose.** Gmail does not pass this rule.

## Steps

Nothing real is saved before the last one.

| Step | What |
|---|---|
| 10.0 | **Prove the risky parts, with made-up data.** The browser asking another program for the password, in our way of using it: two pages, another service, a page that moves. A key for each session. The page on my phone and on my PC: the signature, the sealing, WhatsApp opening with the packet, and what stays in the page when I go back. If Vercel gives the PC exactly the bytes that I published |
| 10.1 | The keeper: encryption, its two doors, its walls |
| 10.2 | The page, the packets and `/vault` |
| 10.3 | From the name to the address, and the list of sites |
| 10.4 | The browser uses the keeper. `/login` and `container/account` leave |
| 10.5 | **A review that tries to break in**, by someone who did not write it |

No account is saved today, so there is nothing to move.

### What 10.1 has

- `keeper/`, a program of its own. `container/start-keeper` puts its walls up first: without one of them, or without `VAULT_KEY`, it does not run and the bot does.
- **Two doors** (Unix sockets), in folders that only the bot or only the browser can enter. Linux tells the keeper who is on the other side, and tells them that it is really the keeper.
- No internet, no other program of the container, no copy of its memory on the disk, no swap. `VAULT_KEY` comes through its input.
- `docker compose exec -u bot assistant keeper key` shows the public key for the page. It is made at the first start, and stays in the volume `keeper`.
- **If it stops, it stays stopped until the container restarts.**
- Left for 10.4: the key of each kept session.

### What 10.0 proved

With made-up sites and passwords, in a throwaway container without internet, with agent-browser 0.45.1 and its window.

| Question | Answer |
|---|---|
| Does it take the password from another program, in our way of using it (MCP)? | Yes, with `extraArgs` in `agent_browser_auth_login`, as the second page already does. The list of its tools does not show this, so a test has to watch it |
| Sign-ins of two pages, and through another service? | Yes. Two pages ask the keeper twice |
| Another site, or another port? | Refused, and nothing typed. But it asks the keeper **before** it compares the address |
| The keeper says no? | Nothing typed, and its reason comes back, up to 240 characters |
| A page that leaves for another site while it types? | 129 tries, leaving at many moments. In none did the other site get the password. A try where the password was meant for that site was seen, so the test does see it |
| Can I trust its "signed in"? | **No.** It said so also when the page had left for the other site. We look at the address and at the page afterwards, as today |
| A key for each kept session? | Yes. The key of another account does not open it, and neither does no key |
| Does Vercel give exactly the bytes that were published? | Yes, and the four headers too |
| Does the password stay on the disk? | It was not in the folders of the browser, nor in arguments or environment |

129 tries are strong evidence, not a guarantee.

**The answer that it takes** is not in the documentation: `{"protocol":"agent-browser.plugin.v1","success":true,"credential":{"username","password","url"}}`.

**Not proved yet:** the page on a real phone, and WhatsApp opening with the packet.

## Must be tested

- The table of attacks, in CI, in a throwaway container with made-up passwords.
- With a real browser, on the PC and on the phone: each row of the table in 10.2, and a name of the list.
- Accounts are still there after a restart, a new image and a container made again.
- A file with one changed byte, or the wrong `VAULT_KEY`: a clear message, and nothing is erased.
- The PC turned off while it saves: the old file or the new one, never half.

## Left out

- **A master password.** Safer for a copied disk, but I would type it after each restart, and forgetting it would lose the accounts. It can come later without changing the page's way in.
- A page served by the PC inside a private network. The second review found it safer, because the page would come from my own PC. It needs an app such as Tailscale on each device.
- Reading or exporting passwords, sharing with contacts, cards and documents.
- Passkeys of the sites, and storing what generates codes.
