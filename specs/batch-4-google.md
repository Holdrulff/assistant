# Batch 4: calendar and email

**Goal:** know my day and help with email, without being able to do damage.

This is the most private data so far, and what the bot reads goes to DeepSeek. Each step is worth it alone: we can stop after the calendar.

## Steps

| Step | What | Google permission |
|---|---|---|
| 4.1 | Sign in, and read the calendar | `calendar.events` |
| 4.2 | Create an event, with my "yes" | Same |
| 4.3 | Read email | `gmail.readonly` |
| 4.4 | Write a draft, with my "yes" | `gmail.compose` |

## 4.1 Sign in and calendar

**What I do once:** create a Google Cloud project, turn on the Calendar API and create a "desktop app" key. The bot has a command that opens Google's page on my PC and saves the permission. A step-by-step guide comes with the code.

- The bot's phone and WhatsApp have no part in this. I sign in on my own browser.
- The permission is as secret as the WhatsApp session: only in the data volume, never in the logs.
- With the project in "testing", Google ends the permission after **7 days**. It has to be published as "in production", without verification. Google then shows a warning page, which is expected for a personal app. **Confirm this first**, before writing the rest.
- Permission ended or removed: the bot tells me how to sign in again.

Tool `calendar(from, to)`: up to 31 days and 50 events. Google already sorts out repeated events and time zones, which is why the simpler secret iCal address was discarded; that one also cannot create anything.

- An invitation is written by someone else, so its text is data. Only title, time and place go to the model, never the description.
- The morning summary of batch 1 gains the day's events. That still does not call the model.

## 4.2 Creating events

- Preview with title, day, time and calendar. It warns when there is already something at that time.
- **No guests:** inviting people sends them email. No changing or deleting either.
- "I have the dentist on Friday at 3" keeps going to memory. It goes to the calendar only when I ask, so nothing is doubled.

## 4.3 Reading email

- Only when I ask. Nothing reads my mail in the background.
- **Only messages with the label `Assistant`**, checked by the harness. I choose what gets it, and Gmail filters can do that by themselves. This keeps password resets and login codes out.
- Lists sender, subject and date, 20 at most. One message at a time is opened, by the reader from batch 2.
- No attachments and no opening of links.

## 4.4 Drafts

- The bot writes and leaves it in Gmail's drafts. **I press send, in Gmail.**
- Google's permission for drafts also allows sending. The code has no function that sends, and a test guards that.

## Must be tested

- Without a "yes", nothing is created.
- Contacts cannot reach any of it, even by asking the bot about my day.
- A message without the label is never opened, even with its exact number.
- An email or an invitation with orders in it changes nothing (real model).
- An ended permission gives a clear notice, without repeated tries.

## Left out

Sending email, deleting, archiving, other people's calendars, Outlook.

## To decide

1. Is the calendar enough, or do I want email as well? **Suggested: calendar first, then use it for two weeks.**
2. May a trusted contact ask "is he free on Friday?"? **Suggested: no.**

## References

- [When Google's permission ends](https://developers.google.com/identity/protocols/oauth2#expiration), [signing in from a desktop app](https://developers.google.com/identity/protocols/oauth2/native-app), [Gmail permissions](https://developers.google.com/workspace/gmail/api/auth/scopes)
