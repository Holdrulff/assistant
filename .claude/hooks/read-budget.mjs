// PreToolUse(Read) hook for bulk-reader: denies reads past a per-agent byte budget,
// so the agent reports what is left instead of having its context summarized midway.
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BUDGET = 400_000; // ~180k tokens of logs; auto-summary was seen at ~347k tokens
const PAGE = 120_000; // about what one Read returns at most
// shortcut: Grep output is not counted, add it if agents start grepping large volumes

const { tool_input: t, agent_id, session_id } = JSON.parse(readFileSync(0, "utf8"));

let size;
try {
  const start = Math.max((t.offset ?? 1) - 1, 0);
  const lines = readFileSync(t.file_path, "utf8").split("\n").slice(start, t.limit ? start + t.limit : undefined);
  size = Math.min(Buffer.byteLength(lines.join("\n")), PAGE);
} catch {
  process.exit(0); // missing or unreadable: let Read report its own error
}

const dir = join(tmpdir(), "bulk-reader-budget");
mkdirSync(dir, { recursive: true });
const ledger = join(dir, String(agent_id ?? session_id).replace(/[^\w-]/g, "_"));
// Append before summing, so parallel reads cannot all slip under the limit.
appendFileSync(ledger, `${size}\n`);
const used = readFileSync(ledger, "utf8").trim().split("\n").reduce((sum, n) => sum + Number(n), 0);

if (used > BUDGET) {
  console.log(JSON.stringify({
    hookSpecificOutput: {
      hookEventName: "PreToolUse",
      permissionDecision: "deny",
      permissionDecisionReason:
        "Read budget reached. This read did NOT happen. Do not try other reads or use Grep to work around it. " +
        "Answer now from what you already read, and list every unread file and line range under `Coverage:` as `NOT READ: path:start-end` so the caller can send them to another agent.",
    },
  }));
}
