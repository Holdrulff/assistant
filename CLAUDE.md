# Bulk reading: Haiku subagent

By default, delegate bulk reading (large files, logs, many files at once, long docs) to the `bulk-reader` subagent (Agent tool, `subagent_type: "bulk-reader"`) instead of reading it into your own context.

- Give it the exact paths and a specific question. Check sizes first (`du -b`). Split anything over about 300 KB in total into independent sets of up to 300 KB (split one huge file by line ranges) and launch one agent per set in parallel: a single agent's context gets summarized midway and it loses detail.
- Read directly instead when it is a small file or a known snippet, or when you are about to edit the code. Semble/Serena still come first for locating code.
- A hook blocks each agent after about 400 KB of reads. If the report lists `NOT READ:` ranges, send them to a new `bulk-reader` (not the same one, its budget is spent) before answering.
- Its answer is a lead, not proof: check the cited lines before editing or concluding from them, and check its `Coverage:` line for files it did not finish.
