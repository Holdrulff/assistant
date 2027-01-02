# The contract between the keeper and the page

Two projects that never share code: the **keeper** (Rust, in `assistant`) makes the link and opens the packet, and the **page** (`vault-page`, on Vercel) checks the link and seals the packet. Both have a copy of this file. A change here changes both, and the version goes up.

**Status: draft 3.** It is fixed when both sides pass the same test values. Since draft 2: exact rules for a site and a name, when the page warns, and the link's JSON without spaces.

Text is UTF-8. `b64` is base64url without `=`, and only its exact form: one text for each value.

## The link

```text
https://<address of the page>/#1.<b64(payload)>.<b64(signature)>
```

The payload is JSON without spaces, with exactly these fields, none twice:

| Field | What | Example |
|---|---|---|
| `id` | 16 random bytes, `b64`. New for each link | |
| `exp` | When it ends, seconds since 1970. 10 minutes after it is made | `1798934400` |
| `key` | The keeper's one-time public key: P-256, uncompressed, 65 bytes, `b64` | |
| `to` | The bot's number, 8 to 15 digits | `5500000000000` |

- **Signature:** ECDSA, P-256, SHA-256, 64 bytes (`r` then `s`), over the text `vault-link-1.` followed by `b64(payload)`, exactly as it is in the link.
- The page checks the signature **before** it reads the JSON. The public key for that is written in the page.
- Any other version, field, size or value is an error. No field is shown and nothing is guessed.
- The page refuses a link from `exp` on, or more than 12 minutes before it: 10, and 2 for a phone whose clock is late. It looks again on "Send", before it clears the fields.
- The page takes the link out of the address bar after reading it.

## The packet

```text
vault1.<id>.<b64(enc + ciphertext)>
```

- **HPKE, RFC 9180, base mode, one message:** DHKEM(P-256, HKDF-SHA256), HKDF-SHA256, AES-256-GCM. No other choice.
- `info` is the text `vault-packet-1.` followed by the `b64(payload)` of the link. So a packet only opens for the link that made it. `aad` is empty.
- `enc` has 65 bytes.
- **Inside:** 2 bytes with the length (big-endian), the JSON of up to 1022 bytes, and zeros up to 1024. All packets have the same size.

The JSON has exactly these fields, none twice and none empty:

| Field | What | Example |
|---|---|---|
| `name` | 1 to 32 of `a-z`, `0-9` and `-` | `github` |
| `site` | Where the password is typed: an origin that follows the rules below | `https://github.com` |
| `user` | As I typed it, spaces included | |
| `password` | As I typed it, spaces included | |

What does not fit is refused on the page, with a message. Nothing is cut.

The page shows two buttons at the end: open `https://wa.me/<to>?text=<packet>`, and copy. A private window on a PC has no WhatsApp signed in, so copying has to work alone.

## The sites

`contract-sites.json`, the same file in both projects:

- `known`: name and `site`. With one of these names, `site` has to be that one. Another name may use the same site, for a second account (`github-work`).
- `never`: domains that are refused, with everything under them and on any port. The same as `container/never`.

The page carries a copy inside it, because it cannot fetch a file. So a change in the list means publishing the page again.

**A good `site`**, for both sides:

- `https://`, the host, and a port only if it is not 443. Nothing else, and written as the browser writes an origin: small letters, `xn--` for other alphabets.
- The host has at most 253 characters and two or more parts, joined by dots. Each part has 1 to 63 of `a-z`, `0-9` and `-`, and does not start or end with `-`. The last one has at least 2 and starts with a letter.
- So there is no IP address, no `localhost`, and no dot at the end, which would escape the list `never`.

**On the page:**

- For an address that is not `known`, the page shows the site whole and waits for "This is right". The user name and password fields appear only after that. If the site changes, they are cleared and it has to be approved again.
- It suggests a name taken from the address, which can be changed.
- It warns when the host has `xn--`, when a known name is inside the host of another domain (`github.com.evil.net`), or when a part of the host is one letter away from it (`gthub.com`). It is only a warning.

## Who decides

The page helps me. **The keeper decides**, and trusts nothing that the page checked: `id`, its own clock without the 2 minutes, sizes, fields, the site's rules, both lists. A name that is already saved is refused, never replaced. The bot hands over a packet only if it came from `ALLOWED_WHATSAPP_NUMBER`.

The key of an `id` is erased when a packet opens with it, even if what is inside is refused; when a newer link is made; after 10 minutes; and at each restart.

## Test values

`contract-vectors.json`, the same in both projects, with a fixed time and keys made only for tests: a good link and its packet, and bad ones (signature, version, late, other link, repeated field, one byte changed), and good and bad addresses. Besides it, the test values that the authors of the standard (CFRG) publish for this exact suite, because the RFC has none for it.

The test keys are never in the real page. Tries on the phone use another Vercel project, with a key that is thrown away.
