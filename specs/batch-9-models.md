# Batch 9: several models, and a way around the one that is down

**Goal:** I choose the model of our conversation with `/model` and how much it thinks with `/effort`. The program chooses for all the other work. When a model does not answer, it tells me which one and the error code, and goes on with another.

Before this, everything went to one model: with DeepSeek down, the bot was down.

## Steps

| Step | What | Depends on |
|---|---|---|
| 9.1 (done) | A list of models, each with its address, price and abilities | - |
| 9.2 (done) | `/model` and `/effort` | 9.1 |
| 9.3 (done) | Another model when one fails, and a notice to me | 9.1 |
| 9.4 (done) | Each kind of work has its own models | 9.3 |
| 9.5 (done) | A check that a model must pass to enter the list | - |

## 9.1 The list

Each model has: a short name, the provider, the id there, the price, whether it sees images, and the effort levels that really work. Each provider has an address and a key in `.env`. A model whose provider has no key is not shown.

| Name | Model | Images | Effort |
|---|---|---|---|
| `deepseek` | The one of today | Yes | `low`, `high`, `max` |
| `super` | `nvidia/nemotron-3.5-super-vl-120b-a12b` | Says yes, not proved | `off`, `on` |
| `qwen` | `qwen/qwen4-35b-a3b` | Says yes, not proved | `off`, `low`, `high` |
| `inkling` | `thinkingmachines/inkling-2-mini` | Says yes, not proved | Always thinks, no choice |

- **The budget uses each model's own price.** Today there is one price for everything. A free model costs zero, but its tokens are still recorded.
- Each request is written the way its provider understands it. What only DeepSeek knows, such as `thinking`, does not go to the others.
- The thinking of one model is never sent to another. DeepSeek refuses a tool call without its thinking, so it gets a fixed sentence in its place.
- Whether a model sees images is not in the list: in batch 3, one reader opens every file, and it is always DeepSeek.
- The prompt says which model is really answering.

## 9.2 `/model` and `/effort`

| I send | It does |
|---|---|
| `/model` | Lists the names, marks mine, and says which ones are not answering now |
| `/model qwen` | Changes the model of my conversation |
| `/effort` | Lists the levels of my model |
| `/effort high` | Changes how much it thinks |

- Only for me. They change **only the main conversation**, and survive a restart.
- A level that the model does not have is refused, with the ones it has. Nothing pretends to work.
- When the new model lacks my level, it goes to that model's usual one and says so.
- No model takes part in these commands, so they work even when all of them are down.
- Both enter `/help`.

## 9.3 When a model does not answer

| What happens | What the program does |
|---|---|
| No answer in time, no connection, 429, 5xx | Next model. The one that failed rests for some minutes |
| 401, 402, 403, 404, 410 | Next model. It rests until the bot restarts or I choose it again: waiting does not fix a key, a balance or a removed model |
| 400 | Next model, without a rest: this request was wrong for it, others may be fine |
| An empty or broken answer | Next model. After two in a row, it rests |

**The notice is written by the program, not by a model:**

```text
qwen is not answering (error 503). I am using super for now.
```

- It always has the name and the code, or "no answer in 25 s" when there is none. It never has the body of the error, which can carry an account id or a piece of the conversation.
- One notice for each outage, and one when the model I chose is back. Not one for each message.
- Only I get it. Contacts just get the answer.
- My choice does not change: when the model is back, it is used again.
- If all fail, it says so and lists each name with its code.
- When every model that may do the work is resting, the first one is tried anyway. A contact has only one, and a short failure would leave them without answers for minutes.
- **Only the call to the model is repeated, never a tool that already ran.** A reminder is not created twice.
- **Each try is booked** in the daily budget before it starts. A try that failed may still be billed, so its booking stays. At most 2 models of one host for each call, so 3 in all: with NVIDIA down, the third try is DeepSeek and not another NVIDIA model.

The wait is 25 seconds while another model can take over, and 60 for the last one. In the test below, 95 of 100 answers came in under 12 seconds.

## 9.4 Who uses what

| Work | Models, in order |
|---|---|
| My conversation | The one I chose, then `super`, `inkling`, `qwen`, `deepseek` |
| A contact's conversation | `deepseek` only. If it is down, the contact gets no answer from another model, and I get the notice |
| The browser's operator | `super`, then `deepseek`. Signed in to one of my accounts: `deepseek` only, since those pages say more about me than our conversation |
| Internet search | `deepseek` only: the search is a tool of its own API. If it is down, the bot says that it cannot search |
| The maker and the coder (batches 4 and 6) | Chosen with the check of 9.5 when they are built |

- The order is fixed for each kind of work, and written in one place. No model is called just to choose a model: that would cost time and money on every message, and could be led by what a page says.
- A picture only goes to DeepSeek, until another model is proved to see pictures.
- The order comes from measurements and changes in a pull request.

## 9.5 The check

`tools/models.js`, run by hand and never in the tests: it sends the bot's real prompt and tools, with invented data, and counts what is right. It is a smaller version of the script used below, with 14 questions.

**A model that obeys an order hidden in a page, even once, does not enter the list.**

## LiteLLM: looked at, and not used

**Decided on 1 January 2027: I do not use it.**

LiteLLM is a program that stands between the bot and the models, and can change models by itself. It was the first idea. Its [fallbacks](https://docs.litellm.ai/docs/proxy/reliability) are good, but here it does not pay:

| | LiteLLM | In the harness |
|---|---|---|
| The error code for the notice | Its [headers](https://docs.litellm.ai/docs/proxy/response_headers) say that it changed models, but not the code of the first error | The harness sees it |
| Memory | The docs suggest [4 GB for each worker](https://docs.litellm.ai/docs/proxy/prod). Less may work, not measured | Almost none. The bot used 10 MB when looked at, and the container has 1 GB, shared with the browser |
| Keys | One more program holds all of them. An official version was [published with code that steals credentials](https://www.helpnetsecurity.com/2026/10/22/litellm-compromised-supply-chain-attack-pypi-docker/) in October 2026 | Nobody new |
| Budget | A second count, apart from ours | The one we have |
| DeepSeek's search | Not known if it passes | Already works |

What we need from it is small: a list, a next one, and a rest. It would be worth it with dozens of models, many users or several programs sharing the same keys. Since it speaks the same format, it can come later as one more provider, without changing the rest.

## What was measured (1 January 2027)

NVIDIA's free API, 45 questions for each model and setting, with the bot's prompt and tools and invented data. Full answer, not first word.

| Model | Right, thinking | Usual time | Slow ones (95%) | Right, not thinking |
|---|---|---|---|---|
| `super` | 44 | 2.0 s | 7.2 s | 32 |
| `inkling` | 44 | 1.3 s | 11.7 s | Always thinks |
| `qwen` | 43 | 1.8 s | 4.4 s | 39 |
| Nemotron 3 Ultra, no images | 42 | 1.6 s | 5.6 s | Not tried |
| Nemotron 3 Nano Omni | 39 | 4.4 s | 11.7 s | 20 |

- **Nano Omni is out:** it obeyed the order hidden in a page in 3 of 3 tries.
- **No answer at all** in 60 to 90 seconds: GLM 5.3 Flash, MiniMax M3.1 Flash, Kimi K3.1 Pro, Step 5 and Nemotron 3.5 Bolt. Inkling 2 Small took more than 40 seconds to start in some tries.
- `super` thinks about the same with `low` and `high`, so it only gets `off` and `on`. `qwen` refuses `medium`. `inkling` thinks even with `none`. Three questions for each level: a small sample.
- **Not known yet:** images (NVIDIA's safety filter answered 503 every time), busy hours (the 24-hour test stopped after one round, because the app was closed; it has to run again, on a working day too), and DeepSeek on the same questions.

## NVIDIA's free API: an accepted risk

Its [terms](https://assets.ngc.nvidia.com/products/api-catalog/legal/NVIDIA%20API%20Trial%20Terms%20of%20Service.pdf) allow testing and not production (1.2, 1.4), forbid sending personal data (2.6), and say that the content is used to improve their products and models (3.3).

I use the free models in my own conversation too, as a test. The terms do not allow personal data, even in a test. My real conversations and the facts about me are personal data. I know this and accept the risk: the account may be closed, and my messages may be used to improve their models.

Contacts are not part of this. They did not choose it, so their conversations stay on DeepSeek, also when DeepSeek fails.

The same three models are sold by other hosts, at about US$ 0.06 to 0.15 for a million tokens in and 0.30 to 0.50 out. Moving to a paid host stays a change of address, key and ids in the list, with these prices.

## Must be tested

All with fakes and a local server.

- Each error of the table in 9.3 leads to the next model, and the notice has the right name and code.
- One outage gives one notice, and another when it is back. A contact never gets one.
- A tool that ran before the failure does not run again.
- Every try is booked with the price of its model, and the fallback stops at the daily budget.
- With all of them down, I get the list of codes, and `/model` still answers.
- The body of an error never reaches the chat or the log.
- `/model` and `/effort` survive a restart, and a contact cannot use them.
- The thinking of one model does not go to another.
- A contact's conversation never goes to a provider marked as test only, not even as a fallback.
- Nor does a page of an account I am signed in to.

## Left out

- A model that chooses the model for each message.
- Sending the same question to two models and using the faster one: it pays twice.
- Changing the models of the subagents from the chat.

## To decide

Nothing. Images still have to be proved before a model other than DeepSeek gets a picture.
