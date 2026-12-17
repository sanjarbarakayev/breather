<img src="docs/brand/icon.svg" width="96" alt="">

# Breather

Give your Mac a breather while Claude Code works.

Run three or four Claude Code sessions at once and sooner or later they all start a build, a full
test suite and a typecheck in the same minute. Memory runs out, swap takes over, and the whole Mac
freezes until something finishes. Breather stops that from happening, and keeps the disk from filling up
with worktrees that agents leave behind.

![Breather showing running and queued jobs](docs/screenshots/machine.png)

## What it does

- **Queues heavy commands.** When a Claude session runs a build, a full test suite or `tsc` through the
  Bash tool, Breather holds it until there is memory for it. Light commands (git, ls, reads, quick
  scripts) never wait.
- **Watches memory in three zones.** Green: heavy work starts at once. Yellow (under 3 GB free): the
  reserve doubles and heavy work waits more often. Red: new heavy work waits, and heavy work that started
  outside the queue can be paused until memory recovers (off by default). Red means the Mac is really
  struggling: under 1.5 GB free, macOS reporting critical memory pressure, or memory being read back from
  swap at a high rate. Swap that merely sits there does not count, and the app always says which reason
  set the zone.
- **Learns what each job costs.** Breather records the peak memory and duration of each kind of job per
  project, so a build that needs 5 GB waits for 5 GB, and a typecheck that needs 1 GB does not.
- **Cleans the disk safely.** It finds agent worktrees whose work is already merged, archives what they
  hold and removes them, and clears caches that rebuild themselves. Anything it cannot prove is safe is
  listed for you to decide.
- **Shows it all in a menu bar app.** Live memory and CPU, what runs, what waits and why, with Stop,
  Allow and Resume for each job. A second page shows the disk.

Breather never rewrites a command, never moves it to the background and never kills work on its own.
A queued command simply starts later, in the same shell, through Claude's normal permission flow.

## Requirements

- macOS 13 or later. Built and tested on Apple silicon; on Intel the CPU chart shows no
  performance/efficiency split.
- Claude Code
- Xcode Command Line Tools (`xcode-select --install`) and Rust. `rust-toolchain.toml` pins the version,
  so rustup picks it up on its own.

The memory reserves below are absolute, not a share of RAM. They suit a 16 GB Mac. On 8 GB, heavy jobs
mostly run one at a time.

## Install

```sh
git clone https://github.com/sanjarbarakayev/breather.git
cd breather
bash install.sh
```

The script builds a release, installs `breatherd` as a launch agent, links the `breather` command into
`~/.local/bin`, and installs `Breather.app` into `~/Applications` with its own login item. The first build
takes about ten minutes and needs a few GB of free disk. If `~/.local/bin` is not on your PATH, the script
tells you the line to add.

Then add the Claude Code plugin. The script prints these two commands and never runs them for you:

```sh
claude plugin marketplace add ~/.breather/claude-plugin
claude plugin install breather@breather-local
```

Restart your Claude sessions. Each new session starts with a short note on the Mac's state.

### Update

The plugin is now 0.3.1: the hook before a tool runs covers every tool, not only Bash. If you have 0.3.0
or older, pull the new code, run `bash install.sh` again, then:

```sh
claude plugin update breather@breather-local
```

Restart your Claude sessions afterwards.

### Uninstall

```sh
bash install.sh --uninstall
claude plugin uninstall breather@breather-local
claude plugin marketplace remove breather-local
```

Uninstalling stops both agents and removes the app, the launch agents and the `breather` link. Everything
under `~/.breather` stays: the binaries, the job history and the cleanup archive. Delete that folder to
remove them too. Your settings stay in `~/Library/Application Support/Breather`.

## How the queue decides

A Bash call counts as heavy when it runs a known heavy tool directly or through a wrapper: a package
script (`pnpm check`, `npm run build`), `bash script.sh`, or `./script` with a shell shebang. Breather reads
those scripts, read-only, to see what they run.

A heavy call starts when the memory it is expected to use, plus a reserve, fits in what is free. The
reserve is 3 GB in green and 6 GB in yellow. While a call waits, the Claude session simply has not started
it yet. The wait is capped: 8 minutes for subagents and `claude -p` runs, 20 minutes for the main agent.
After the cap the command starts anyway.

A job that hangs, say a build waiting on a network that never answers, is marked **stalled** after 10
minutes with no CPU, disk, output or child-process activity, and only once it runs well past its usual
time. A stalled job gives up its queue slot so the rest of the queue moves on. The session is told on its
next command and the app shows it with a notification, but Breather never kills it: you stop it with
`breather stop <id>` or Ctrl-C. Sleep and clock jumps reset the tracking, so waking the Mac flags nothing.

Heavy commands that do not go through the Bash tool, such as those an MCP server, a hook or the status
line runs, cannot be queued. Breather notices them, flags them, and tells the session to use the Bash tool
next time.

## The app

The app has two pages: Mac, where it opens (Cmd-1), and Disk (Cmd-2). Cmd-K opens a palette with commands
and themes.

The Mac page:

- A hero with the current zone, the memory in use and the reason for the zone.
- The queue, with rough estimates from how long each kind of job usually takes: "~4 s left" for a
  running job, "starts in ~4 s" for a waiting one. A job past its usual time shows "longer than usual".
- Jobs that need attention, recent runs, charts and the freeze switch.

The Settings window (Cmd-,) has three tabs:

- **Appearance:** six themes (Graphite and lime, Cobalt, Mono and orange, Pastel, Teal and night blue,
  Terracotta), light, dark or system mode, a glass slider, and whether the sidebar opens wide or
  collapsed.
- **Language:** English (the default) or Uzbek.
- **Notifications:** turn each one on or off: the Mac is in the red zone, a job stalls or waits more than
  10 minutes, free disk drops below 20 GB. Notifications are sent only between 10:00 and 19:00.

Settings also shows the version. A build whose commit is not on main adds `+commit` to it. The app's build
number is the commit count.

## How the cleanup decides

![The Disk page, with worktrees that need a decision](docs/screenshots/disk.png)

`breather storage scan` judges every worktree it finds and changes nothing. It looks at git repos up to
three levels under `~/dev`, `~/code`, `~/Projects`, `~/src`, `~/Developer` and `~/work`, plus Codex's and
GitButler's worktree folders. To scan other places, list them in `~/.breather/config.toml`:

```toml
[storage]
roots = ["~/dev", "~/clients"]
```

If that file cannot be read, or a folder is `/`, your home folder or one that contains it, Breather scans
none of these folders until you fix it, so a mistake can only make it find less.

Each worktree gets one of four verdicts:

- **Delete**: an agent worktree (Claude Code or Codex) whose commits are all merged into the main branch,
  with no uncommitted or untracked files and nothing running in it.
- **Decide**: unmerged commits, local files that cannot be rebuilt, or anything Breather could not read.
  Never deleted automatically. When free disk runs low, its `node_modules` and build output may be cleared,
  and your files and commits stay.
- **Lighten**: only `node_modules` and build output go; the worktree stays.
- **Keep**: worktrees you made yourself, main checkouts, locked worktrees, worktrees created under an
  hour ago, and anything a live session still uses.

Only folders that really rebuild themselves count as disposable: `node_modules`, framework build output,
and `bin`/`obj` only next to a .NET project file. Anything else that is ignored by git, such as `.tmp`, is
treated as your work.

Before a worktree is deleted, Breather checks every condition again on the spot and writes an archive under
`~/.breather/storage/archive`. For a worktree you delete yourself from the app, the archive holds a git
bundle of commits that exist nowhere else, staged changes as patches, and local files. An automatic delete
only ever removes a merged, clean worktree, so its archive is a short summary. HEAD is read again just before
an automatic delete, and a squash-merged worktree gets a bundle of its commits first. If the archive cannot
be written, nothing is deleted. Breather never runs `git worktree prune`.

A real clean, by hand or automatic, is refused until you have read a dry run and approved it, either on
the Disk page or with `breather storage reviewed on` at a terminal. Only you can approve: the Claude Code
hook refuses an agent's attempt.

A cargo `target/` folder over 10 GB can also be trimmed: old incremental data and superseded builds. This
removes only what the dry run you approved listed, never the `target/` folder or your binaries, and an approval lasts 7 days from that dry run.
Until then they are only listed.

Automatic cleanup is also off until you turn it on. When on, it runs daily at 13:00 and whenever free disk
drops below 30 GB. Merged worktrees go on every run. Caches (`pnpm store prune`, the npm and uv caches, Docker
build cache and dangling images, Xcode DerivedData, Playwright browser versions no project uses, Next.js and
Vite caches, the Stremio cache) are cleared only while free disk is under 40 GB.

```sh
breather storage                  # the last report
breather storage clean --dry-run  # what would go; changes nothing
breather storage reviewed         # what is approved and what waits (on approves, off takes it back)
breather storage clean            # clean now
breather storage auto on          # turn automatic cleanup on (off turns it back off)
breather storage remove --kind build-output <paths>  # or library-caches, derived-data
```

### On the Disk page

- While a cleanup or removal runs, the top card shows a moving bar, the time so far and Stop. Then it
  shows the result for ten minutes, with a link to that run's history page.
- Each cache has its own page. Pages with a folder list can be sorted by name, time untouched or size, and
  each folder has Show in Finder.
- Build folders, app caches and Xcode DerivedData entries can be removed one at a time, after you confirm.
- One button removes everything untouched for 14 days or more in that category, at most 100 folders at
  once, the largest first. It also asks first, needs a scan from the last 24 hours, and skips a folder
  used since.
- Removed cache folders are not archived, because they can be rebuilt or downloaded again. Each one is
  checked again right before it is deleted, and is left alone if it is in use.
- `breather storage remove` does the same from the terminal. It takes at most 100 full paths and does not
  ask you to confirm.

## Commands

```sh
breather status           # zone, memory, CPU, disk, running and waiting jobs
breather jobs             # the queue, jobs outside it and the last 20 runs
breather costs            # what each kind of job costs, per project
breather zones [--days N] # how long the Mac spent in each zone, and why (7 days by default)
breather run -- <cmd>     # run any command through the queue
breather allow <id>       # start a waiting job now
breather stop <id>        # cancel a job, or pid:<n> for an outside process
breather resume --all     # resume everything paused
breather freeze on|off    # pause outside heavy work in red, or only flag it
```

## Privacy

Breather runs on your Mac, has no telemetry and needs no account. It makes no network requests of its own.
It reads process lists, memory statistics, git state, Claude Code's local session files and Claude
Desktop's worktree records. For cleanup it runs your local `git`, `pnpm`, `npm`, `uv` and `docker`. It keeps
its history in a SQLite file under `~/.breather`, and your settings in
`~/Library/Application Support/Breather`.

## Development

```sh
bash check.sh   # fmt, clippy and the tests
```

## License

Apache License 2.0. See [LICENSE](LICENSE).
