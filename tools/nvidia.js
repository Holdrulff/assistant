// Only for checks by hand: takes what the bot sends to DeepSeek and asks a NVIDIA model instead.
// Usage: node tools/nvidia.js <port> [trace file]
const fs = require("fs");
const http = require("http");
const path = require("path");

const URL = "https://integrate.api.nvidia.com/v1/chat/completions";
const MODEL = process.env.TEST_MODEL || "nvidia/nemotron-3-ultra-550b-a55b";
const TRIES = 4;
const [port, trace] = process.argv.slice(2);

const env = fs.readFileSync(path.join(__dirname, "..", ".env"), "utf8");
const key = env.match(/^TEST_MODEL_API_KEY=(.+)$/m)?.[1].trim().replace(/^["']|["']$/g, "");
if (!port || !key) {
  console.error("Needs a port, and TEST_MODEL_API_KEY in .env.");
  process.exit(1);
}

function note(text) {
  if (trace) fs.appendFileSync(trace, text + "\n");
}

// Takes out what only DeepSeek understands.
function translate(request) {
  const { thinking, reasoning_effort, ...rest } = request;
  if (rest.tool_choice === "none") {
    delete rest.tools;
    delete rest.tool_choice;
  }
  const messages = rest.messages.map(({ reasoning_content, ...message }) => message);
  return { ...rest, model: MODEL, messages };
}

async function ask(request) {
  for (let i = 1; ; i++) {
    const response = await fetch(URL, {
      method: "POST",
      headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
      body: JSON.stringify(request),
      signal: AbortSignal.timeout(60_000),
    });
    const busy = response.status === 429 || response.status >= 500;
    if (!busy || i === TRIES) return { status: response.status, text: await response.text() };
    await new Promise((done) => setTimeout(done, 3_000 * i));
  }
}

async function answer(body) {
  const request = JSON.parse(body);
  if (request.tools?.some((tool) => tool.type.startsWith("deepseek_"))) {
    return { status: 503, text: '{"error":{"message":"no internet search in this check"}}' };
  }
  const reply = await ask(translate(request));
  note(`${reply.status} ${reply.text.slice(0, 500)}`);
  return reply;
}

http
  .createServer(async (request, response) => {
    let reply;
    try {
      let body = "";
      for await (const part of request) body += part;
      reply = await answer(body);
    } catch (error) {
      note(`failed: ${error.message}`);
      reply = { status: 500, text: "{}" };
    }
    response.writeHead(reply.status, { "content-type": "application/json" }).end(reply.text);
  })
  .listen(Number(port), "127.0.0.1", () => console.log(`Ready. DEEPSEEK_BASE_URL=http://127.0.0.1:${port}`));
