---
name: breather
description: Use before running builds, full test suites, typechecks or several heavy steps in one session, and whenever breather queued, froze or flagged a command or sent a "breather machine:" notice. Explains the memory zones, the queue and what to do about each.
---

# breather

This Mac runs several Claude sessions at once. `breatherd` watches memory and keeps heavy
commands (builds, full test suites, `tsc`, and similar) from piling up. The `breather` plugin hooks
into Bash and tells you what it does.

## Zones

`breather status` shows the current zone. Each one changes what new work is welcome.

- green: plenty of memory. Heavy commands start at once.
- yellow: memory is getting tight. A slot is harder to get, so heavy commands wait more often; do not
  start extra heavy work.
- red: memory is short. New heavy commands wait, and heavy work that started outside the queue may be
  frozen until memory recovers.

## What happens to a heavy Bash command

A heavy command may wait in breather's queue for a memory slot. While it waits, the Bash call simply has not
started: nothing is moved to the background and the command is not rewritten. The wait is capped, and after
the cap the command starts anyway. The cap is 8 minutes for subagents and `claude -p` runs, and 20 minutes
for the main agent. When a slot frees, the original command runs as usual in your own shell, through the
normal permission flow. A short note such as "waited N min for memory; running now" may arrive in context.

- Only the Bash tool is queued. A heavy command run by an MCP server (a code-execution or
  process-launching tool, and similar), a hook or the status line never
  waits for a slot: it runs at once, outside the queue, and breather flags it. Run builds, full
  suites and typechecks with the Bash tool so they wait in breather's queue; MCP tools stay fine for light
  commands.
- A command the user types with `!` in a Claude CLI session skips the hook and is never queued. It is their
  own command. breather cannot tell it from a Bash call, so it may be flagged like one, or frozen in red.
- Light commands (reads, git, ls, quick scripts) never wait. A wrapper counts by what it runs:
  `bash check.sh`, `./scripts/x.sh` or `npm run check` waits when the script inside runs heavy tools.
- A queued command can be released early with `breather allow <id>`, or cancelled with `breather stop <id>`. Both are
  the user's controls. Never run them on jobs you did not start.
- If a command was cancelled by `breather stop`, it is denied with a reason that names breather. Do not retry it and do
  not look for a way around it. Tell the user what was cancelled and ask how to continue.

## Working with the queue

- Run scoped checks first: a single test file, a lint of the changed files, a typecheck of one package.
- Run the full suite (or the project's full check script) once, at the end, not after every edit.
- Batch heavy steps one after another; do not fire several in parallel.
- Do not let several subagents each run full builds or suites. Give one of them the heavy step, or run it
  yourself at the end.
- Before a plan with several heavy steps, check `breather jobs` (what runs and waits) and `breather status` (zone and
  memory) and size the plan to match.
- Need disk space? `breather storage clean --dry-run` shows what would go.

## Notices

Notices may arrive in context after a tool call. Session start, wait and "breatherd is down" notes begin with
"breather machine:"; frozen, flagged and resumed notices begin with "breather:".

- frozen: a heavy job that started outside the queue while memory was red was paused. It resumes when
  memory is green (or after about 15 minutes), or when the user resumes or stops it. Do not kill it and do not
  start a replacement. Do other work and check again later.
- flagged: heavy work started outside the queue, but freezing is off, so it was only noted. Treat it as a
  warning and avoid adding more heavy work.
- flagged as run outside the Bash tool: a heavy command ran outside the queue because an MCP tool, a hook
  or the status line started it. It is never frozen, only flagged. Run the next heavy command with the
  Bash tool so it waits in the queue.
- resumed: breatherd released a frozen job after about 15 minutes although memory was not green yet; it now
  runs outside the queue. Do not start more heavy work.

Stop, Allow, Resume and the freeze switch (`breather freeze`) belong to the user. Report what you see and let them
decide.

## When breatherd is not running

The SessionStart note says so ("breatherd is not running"), and commands run without a slot. Work continues as
normal, only unqueued, so apply the habits above yourself: scoped checks first, one heavy step at a time.
Do not try to start `breatherd`; tell the user if it matters.
