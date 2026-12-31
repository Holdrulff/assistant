# Personal WhatsApp AI Harness — MVP v0.1

## 1. Goal

Implement a personal AI assistant I can talk to from my private WhatsApp. The harness must run locally on my PC (Windows 11 with WSL2 and Docker), use the DeepSeek Flash API and keep persistent conversational memory.

The priority is a real end-to-end conversation as soon as possible. Do not turn this MVP into a SaaS or a distributed system.

## 2. Architecture and decisions

```text
My personal WhatsApp <-> WhatsApp Cloud API
                               |
                        HTTPS webhook
                               |
                       Cloudflare Tunnel
                               |
                  Local harness (FastAPI/Docker)
                       |                |
                  SQLite          DeepSeek Flash API
```

- **Python + FastAPI:** HTTP server and harness orchestration.
- **SQLite:** history, basic deduplication and usage records.
- **DeepSeek Flash:** remote inference through an OpenAI-compatible API; base URL `https://api.deepseek.com`, model `deepseek-flash`. Do not download or run the model weights locally.
- **Meta WhatsApp Cloud API:** use the test number provided by Meta as the bot's sender. My private number will be the authorized recipient.
- **Cloudflare Tunnel:** temporarily publish the local HTTPS endpoint the webhooks need; do not publish the database port.
- **Docker Compose:** start the harness and keep the database in a persistent volume. The tunnel may run separately to make the first setup easier.

## 3. Functional flow

1. I send a text message from my personal WhatsApp to Meta's test number.
2. Meta delivers an event to the `POST /webhook` endpoint.
3. The harness checks the signature of the raw payload, validates the authorized sender, extracts the messages and records each event in SQLite by Meta's unique ID (`wamid`).
4. The webhook quickly answers HTTP 200 after saving; inference happens outside the request, in a simple worker inside the service itself.
5. The worker loads the context of that conversation and builds the prompt from the configurable system prompt and the last N messages (initial suggestion: 12).
6. It queries DeepSeek Flash once per attempt, with configurable timeout, output limit and budget.
7. It records the answer and the token usage. It sends the message through the official Graph API endpoint.
8. It records the result of the send. If an attempt fails, it applies a limited retry policy, and it recovers pending messages when the container restarts.

Implement the webhook check `GET /webhook`: compare `hub.verify_token` with the configured token, check `hub.mode` and return `hub.challenge`.

## 4. Minimum requirements

- Accept only text messages received from the authorized number; ignore status notifications and unsupported types.
- Verify `X-Hub-Signature-256` with HMAC-SHA256 and a constant-time comparison.
- Persist messages per conversation, identifying the sender and the bot's number. Do not mix contexts.
- Use a UNIQUE index for the received message ID and keep processing states (`pending`, `processing`, `completed`, `failed`); do not mark a message as completed before it is processed.
- Process one message at a time in the MVP, without Redis, SQS or distributed locks.
- Send one answer per message under normal conditions. Do not promise exactly-once delivery on the external API: a failure after the send may leave its result unknown; record that case for inspection instead of resending blindly.
- Limit the size of the context and the answer; record input tokens, output tokens and estimated cost with configurable prices.
- Set an initial daily inference cap and a fallback without AI when the limit is exceeded. Count attempts and reserve a margin before each inference.
- Never log access tokens, keys, signatures or full sensitive payloads. Do not commit secrets.
- Provide `GET /health` and structured logs.
- Treat message content as untrusted data. In this version, the assistant does not run commands on the PC or access files, accounts or external tools.

## 5. Suggested layout

```text
personal-harness/
├── app/
│   ├── main.py         # FastAPI, webhook and health check
│   ├── harness.py      # processing and context building
│   ├── whatsapp.py     # validation and sending through Meta
│   ├── llm.py          # DeepSeek client and limits
│   ├── memory.py       # SQLite and persistence
│   └── config.py       # configuration from the environment
├── tests/
├── data/               # local volume; do not commit
├── .env.example
├── .gitignore
├── Dockerfile
├── docker-compose.yml
├── requirements.txt
└── README.md
```

Variables expected in `.env.example` (without secret values):

```dotenv
DEEPSEEK_API_KEY=
DEEPSEEK_BASE_URL=https://api.deepseek.com
DEEPSEEK_MODEL=deepseek-flash
META_ACCESS_TOKEN=
META_PHONE_NUMBER_ID=
META_APP_SECRET=
META_VERIFY_TOKEN=
META_GRAPH_API_VERSION=
ALLOWED_WHATSAPP_NUMBER=
SQLITE_PATH=/data/harness.db
MAX_HISTORY_MESSAGES=12
MAX_OUTPUT_TOKENS=512
DAILY_BUDGET_USD=0.10
```

The budget and limits above are suggested, editable starting values. Check the supported Graph API version, the current format of the sender's identity and the model prices in the documentation before coding.

## 6. Implementation order (do not skip steps)

1. Create the repository, environment, Dockerfile and Compose file.
2. Implement SQLite and the DeepSeek client; test a local conversation, optionally with the real provider.
3. Implement the webhook and tests with synthetic payloads, using mocked models and sender.
4. Create an app on Meta for Developers, add WhatsApp and register my number as a test recipient. Get the test environment credentials and fill in `.env` locally.
5. Run `docker compose up --build` and open a local tunnel, for example `cloudflared tunnel --url http://localhost:8000`.
6. Set the tunnel's HTTPS URL plus `/webhook` on Meta; validate the token and subscribe to message events. A Quick Tunnel URL may change on every restart.
7. Send a real message to the test number and confirm the answer on my WhatsApp. Document the steps and the need to renew temporary credentials.

## 7. Acceptance criteria

- I can start the project with Docker Compose and only the credentials in `.env`.
- I get a real DeepSeek answer on my personal WhatsApp.
- The assistant remembers information from earlier messages, even after the container restarts.
- A duplicate webhook does not create another persisted answer; pending events are recoverable.
- Messages from unauthorized senders do not reach the model.
- API failures and an exhausted budget produce controlled behavior.
- The README explains setup, running, tests, cost and current limitations.

## 8. Out of scope

Do not implement a dashboard, frontend, Kubernetes, Terraform, SQS, Redis, PostgreSQL, RAG, vector database, multiple agents, computer automation or unofficial integration with personal WhatsApp sessions.

Once the MVP works, we can move on to layered memory (recent, summary, durable facts), tools with explicit authorization, better cost controls, observability, queues and resilience evaluations.

## 9. Instruction to Claude Code

Inspect the workspace and implement the smallest working system that meets the criteria above. Do not just describe the plan: create the files, run the tests locally and document the commands. Use mocks to test without secrets or costs; leave the real Meta and DeepSeek settings for me to fill in. Do not invent credentials, do not ask me to expose secrets in the chat and do not add unnecessary dependencies or infrastructure. If a decision is not specified, choose the simplest option and record it in the README.

## 10. Official references

- DeepSeek — API: https://api-docs.deepseek.com/
- DeepSeek — models and pricing: https://api-docs.deepseek.com/quick_start/pricing/
- Meta — WhatsApp Cloud API, Get Started: https://developers.facebook.com/documentation/business-messaging/whatsapp/get-started/
- Meta — test webhook: https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/set-up-whatsapp-echo-bot
- Cloudflare — Quick Tunnels: https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/
