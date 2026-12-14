# AUTOMATION — rules for scheduled / unattended runs

Scheduled runs (and manual "run the PC-PORT task now" runs) follow this file together with `CLAUDE.md`.
The plan itself lives in `docs/NEXT.md`, `docs/ROADMAP.md`, `docs/DECISIONS.md` — never in the task prompt.

## 1. Each run
1. Read `CLAUDE.md`, then `docs/STATUS.md`, `docs/NEXT.md`, `docs/LESSONS.md`, `docs/ROADMAP.md`;
   other docs only where the task needs them.
2. Do the **first open items in `docs/NEXT.md`** that fit the budget (§3: 2–3 small ones). Implement them with tests.
3. `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check` must pass.
4. **Rewrite the plan every run:** update `docs/STATUS.md`, rewrite `docs/NEXT.md` (next concrete tasks), update
   `docs/ROADMAP.md` when a milestone or the plan changed, add lessons to `docs/LESSONS.md`, decisions to
   `docs/DECISIONS.md`, and the roadmap table on the website `docs/index.html` when the status changed.
5. Ship it (§2), then write the owner summary (§5).

## 2. Branch, PR, merge (owner decision 2026-12-01: the AI moves finished work to main itself)
- Work on branch `ccr-53e56fba-4px09l`: `git fetch origin main ccr-53e56fba-4px09l`, check it out, merge `origin/main`.
- Commit locally; push at most once or twice per run. Commit messages end with the `Co-Authored-By:` line only.
- Ensure one PR `ccr-53e56fba-4px09l` → `main` is open (open it if needed: short title, what changed, test results).
- Wait for CI **only with `scripts/ci-wait.sh <sha>`** (run it in the background; never hand-write a polling loop —
  owner, 2026-12-01: hand-written loops waited 10–20 min for non-required packaging jobs). It watches only the 5
  required checks (lint, test ubuntu/windows/macos/fedora), exits as soon as the answer is known, max 30 min.
  Exit 0 = merge; 1 = a check failed (fix it); 2 = cancelled (usually no runner was assigned → re-run failed jobs once:
  `gh api -X POST repos/engineer948/pc-port/actions/runs/<run_id>/rerun-failed-jobs`, then wait again);
  3 = timeout; 4 = no check run appeared within 5 min (CI not triggered, usually docs-only → merge). Packaging jobs (flatpak, msi, deb, macOS tar.gz) are not required; a hung one may be cancelled.
  If every required check succeeded — or CI was skipped because only docs changed — merge it:
  `gh api -X PUT repos/engineer948/pc-port/pulls/<n>/merge -f merge_method=merge`. A failed check: fix it if small,
  otherwise do not merge and report it. "skipped" release jobs are normal.
- Never force-push, never push directly to `main`, never create tags/releases (the session proxy refuses it).

## 3. Budget
- Each run should use only about half of a 5-hour usage window. **Batch 2–3 small tasks into one PR** (owner,
  2026-12-01: one task per PR is too little); take the next items from `docs/NEXT.md` in order and stop early if a task
  turns out large. A single big task that cannot be split sensibly is also fine (owner, 2026-12-01).
- Subagents (owner, 2026-12-03): **unless a task is very small, always use subagents.** The orchestrator (Opus) writes
  the design (DECISIONS) and the semantic core that is easy to get wrong itself, then splits the rest into **separate
  pieces for Sonnet subagents** — at most 2 in parallel (owner 2026-12-04: usage budget),
  each on non-overlapping crates/files in its own worktree (`isolation: worktree`; tell it the exact commit to start
  from). Opus subagents only for tricky CPU semantics, failing differential tests or security review. The orchestrator
  re-runs every test itself and mutation-checks at least one agent's test before committing.
  If the task grows, stop at a clean, tested intermediate step and put the rest into `docs/NEXT.md`.

## 4. Reusing external code (owner decision 2026-12-01)
Allowed **without asking** if ALL hold: (1) license read from the project's own LICENSE file / headers is
GPL-3.0-compatible (MIT, BSD-2/3, Apache-2.0, ISC, zlib, 0BSD, GPL-3.0(-or-later), GPL-2.0-or-later,
LGPL-2.1/3.0-or-later); (2) downloaded into `.quarantine/` and `pc-port scan-injection` is clean; (3) code and every
install/build script read and understood before running; (4) adapted to our design and passing our tests;
(5) `CREDITS.md` entry + header comment in each derived file. Never: GPL-2.0-only (e.g. RPCS3), non-commercial,
no-derivatives, unclear licenses, closed-source or leaked material (CLAUDE.md rules 3, 7, 8). Suspicious → skip and ask.
Extra safeguards (owner question 2026-12-01, "what if a project mislabels its license?"):
- **Check every file you copy from**: its own header must state a compatible license (projects can mix licenses, e.g.
  QEMU-based code contains some GPL-2.0-only files). "GPL-2.0-or-later" is fine; "GPL-2.0" without "or later" is not.
- **Record provenance** in `CREDITS.md`: project, URL, license, **source file path and commit hash**, what was taken,
  where it lives — so any problem can be traced and the code removed or rewritten quickly.
- **Prefer permissive sources** (MIT/BSD/Apache) when several projects solve the same problem; adapt, don't paste.

## 4b. Day-by-day big tasks (owner, 2026-12-03)
The plan is `docs/SCHEDULE.md` (big tasks split into day-sized parts). One-shot scheduled tasks fire once a day; each
does **the first item there that is not `done`** — unfinished parts are continued, so the plan slips but keeps its
order — and marks it `done (PR #n)` or `partial: …` before finishing. If an open PR from the work
branch exists, finish it (green CI, merged) before starting new work. If PR creation or merge is refused by the
session's permission system, push the branch, do not work around it, and say so under "ONAY GEREKİYOR".

## 5. Releases and the owner summary
- After a meaningful milestone (at most once per week of progress): bump `version` in the root `Cargo.toml` and the
  Flatpak metainfo `<release>`, update `Cargo.lock`, write `packaging/release-notes/vX.Y.Z.md` (honest scope).
- End every run with a short summary **in Turkish**. At the very top, under **"ONAY GEREKİYOR"**: a prepared release
  (`https://github.com/engineer948/pc-port/releases/new?tag=vX.Y.Z&target=main&prerelease=1` — "Publish release'e bas"),
  a PR that could not be merged (with the reason), anything suspicious or legally unclear that was not done.
  Then: what was done (incl. reused code + license), test results, whether it was merged, what is next.
- **End the summary with "Fedora'da nasıl denerim"** (owner, 2026-12-14): the owner plays on Fedora with
  `scripts/tyracraft-fedora.sh` (installs into `~/pcport`). Always give the update + build + run commands below, and
  add any new flag/setting of this run (e.g. `--renderer vulkan`, a `pc-port-settings.txt` line) to the run line or
  as a separate line. If a run needs a new Fedora package, add it to the script's `dnf install` line too.
  ```
  cd ~/pcport/PC-PORT && git checkout main && git pull origin main
  cargo build --release --locked -p pc-port --features gamepad,audio
  ./target/release/pc-port run ~/pcport/tyracraft/tyracraft.elf --window --max-steps 100000000000
  ```
  Shortcut (does all three; lead with it): `bash ~/pcport/PC-PORT/scripts/tyracraft-fedora.sh [extra run flags]`.
  Before the PR is merged: `PCPORT_BRANCH=ccr-53e56fba-4px09l bash ~/pcport/PC-PORT/scripts/tyracraft-fedora.sh …`.
