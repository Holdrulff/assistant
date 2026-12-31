# Batch 6: Instagram

**Not approved and not ready to build.** It has no purpose yet, and the purpose decides whether it is possible.

## What the official way allows

| I want to | Official API |
|---|---|
| Answer people who write to me | Yes. Only within 24 hours of their last message |
| Publish posts | Yes |
| Start conversations with people | No |
| Read my feed, stories and friends' posts | Not found in the docs |
| Use it with a normal personal account | No: it must be a professional account |

For an account of my own, Meta's messaging page says the basic access level is enough. Messages arrive by webhook, so this needs a public address, which the project does not have today.

**Unofficial way:** discarded. Meta forbids automated collection without permission, and here there is no spare account to lose: it would be my real one. WhatsApp uses a second number for exactly this reason.

## To decide, before any spec

1. What should it do there? One real example is enough.
2. Is the account professional, or may it become one?
3. Could Instinct already do it, with `/instinct`? **Try this first: it costs nothing.**

If the answer is "publish something I approve", it becomes a small batch: preview, "yes", publish. If it is "answer customers", it belongs to the separate project described in the main spec, not to this assistant.

## References

- [Instagram messaging API](https://developers.facebook.com/docs/instagram-platform/instagram-api-with-instagram-login/messaging-api)
- [Meta, automated data collection](https://www.facebook.com/legal/automated_data_collection_terms)
