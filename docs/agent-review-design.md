# Agent review: design

Status: draft for discussion. Nothing here is implemented yet.

## Problem

Developers increasingly get code from AI agents, and reviewing it is now the bottleneck. A web PR page is a poor place to review ten agent-written branches at once. GitCraft already understands the commit graph and linked worktrees locally, so it can act as a control room for agent output: launch agents, watch them work, triage what they find, and move branches through review to merge.

## Goals

- Review several branches at once, from one interface.
- Launch agents that write code (authors) and agents that review it (reviewers).
- Capture review output as structured, triageable findings shown in the diff view.
- Close the loop: send accepted findings back to an authoring agent and re-review only what changed.
- Manage the PR flow, local-first, with an optional GitHub link.

## Non-goals

- GitCraft does not hold, proxy, or extract agent subscription credentials.
- No auto-merge by default. A human always clicks merge.
- No git hosts beyond GitHub for now. The interface is designed so that another can be added later.
- No embedded model API clients.

## Principles

1. **Local first.** Everything works with no network login. A git service is an optional sync target.
2. **Findings are data.** Review output is structured records pinned to a commit, not a chat transcript.
3. **Bring your own agent.** Users supply agent CLIs that already carry their own login.
4. **Rust core owns the logic.** The Swift side reaches git, worktrees, processes, and GitHub only through the Rust core (see `AGENTS.md`). The logic stays testable on Linux.
5. **Least privilege.** Reviewers are read-only, and agents never see service tokens.

## Concepts

| Concept | Meaning |
|---|---|
| **Agent definition** | A user-configured way to run an agent CLI: command template, environment allowlist, output adapter, capabilities. |
| **Agent run** | One execution of an agent definition against a worktree, with a role, a prompt, an event stream, and a result. |
| **Role** | `author` (may write and commit), `reviewer` (read-only, emits findings), `fix` (an author run seeded with accepted findings). |
| **Finding** | One structured review observation, pinned to a commit SHA, file, and line range. |
| **Review** | The local review object for a branch: head and base, status, findings, run history, optional remote link. This is GitCraft's local "PR". |
| **Change request** | The host-neutral name for a GitHub pull request, used in the host interface. |

## Review lifecycle

A branch is a work item that moves through these states:

```
Agent working -> Needs review -> AI reviewing -> Findings to triage
      ^                                              |
      |                                              v
      +------------- Changes requested <-------------+
                                |
                                v
                    Ready -> Change request open -> Merged
```

- **Agent working:** an author run is active on the branch's worktree.
- **Needs review:** the branch has commits no reviewer has seen at its current head.
- **AI reviewing:** a reviewer run is active.
- **Findings to triage:** the run finished and has undecided findings.
- **Changes requested:** at least one accepted finding has not been resolved. A `fix` run can be launched from here, and its new commit sends the branch back to *Needs review*, where the next reviewer run covers only the incremental diff.
- **Ready:** no open accepted findings, and the user has marked it ready.
- **Change request open / Merged:** only with a host link. A local-only review goes straight from *Ready* to a local merge.

## Agents

### Agent definition

```toml
# stored in the app's support directory, never in the repository
[agent.claude]
display_name = "Claude Code"
command      = "claude"
args         = ["-p", "{prompt}", "--output-format", "stream-json"]
env_allow    = ["PATH", "HOME", "ANTHROPIC_API_KEY"]   # allowlist, not inherit-all
adapter      = "claude-stream-json"
capabilities = ["read_only_mode", "structured_output", "resume"]
read_only_args = ["--permission-mode", "plan"]          # appended for reviewer runs
```

- **Presets** for common CLIs, plus a fully custom command.
- **Placeholders** the supervisor fills in: `{prompt}`, `{worktree}`, `{schema_path}`.
- **"Test agent"** runs a dry run and checks that the adapter can parse the output.
- **Environment:** only variables on `env_allow` are passed. Service tokens (GitHub and others) are never passed to an agent, whatever the allowlist says.
- Exact flags per CLI must be verified against each tool's current documentation when the presets are written. The values above are illustrative.

### Subscriptions and credentials

GitCraft runs the user's installed agent CLI as a subprocess. The CLI uses its own login (a subscription or an API key already in the user's environment). GitCraft never reads, stores, or forwards those credentials, and it does not extract OAuth tokens from any tool. Using the official CLIs as intended keeps GitCraft on the right side of provider terms.

### Output adapters

An adapter turns an agent's stdout/stderr into normalized run events. The first adapter targets one agent's streaming JSON mode. Adding agents means adding adapters, not changing the pipeline. If an adapter cannot parse an agent's output, the run still completes and shows raw output with "no structured findings parsed". A broken adapter must never break the pipeline.

Two ways to get findings back, in order:

1. **Schema in the prompt (phase 1).** The prompt includes the finding JSON schema, and the supervisor parses and validates the final output. Invalid items are dropped and counted, not guessed at.
2. **Local MCP server (later).** GitCraft exposes a `report_finding` tool on a local MCP server so findings stream in live and are structured by construction. This is optional because it needs agent support for MCP.

The Agent Client Protocol is worth evaluating as a single adapter covering many agents. Check its current state before committing to it.

### Concurrency and cost

Subscriptions have usage limits, and parallel runs burn them quickly.

- Default concurrency cap of 2, configurable.
- "Review N branches" shows an estimate before launching, using whatever usage the agent reports.
- Per-run and per-branch usage is shown where the adapter can read it, and is marked unknown otherwise.

### Safety

- **Reviewer runs are read-only.** Pass the strictest permission mode the CLI offers. Treat this as defense in depth: it is only as strong as the agent's own enforcement.
- **Diff content is untrusted input.** It can contain prompt injection. Reviewer runs get no write tools, no tokens, and a minimal environment.
- **Author runs** are confined to their own worktree and a branch GitCraft created for them. They cannot touch the user's main checkout.
- **Destructive operations** (discard, hard reset, force push, amend on pushed commits) keep the existing confirmation flow and are never run by an agent on the user's behalf.

## Worktrees

Each run gets its own linked worktree, which gives isolation and lets runs execute in parallel. The Rust core already lists and manages worktrees (`worktree.rs`, `ops/worktrees.rs`), so the run supervisor builds on those.

- Worktrees for runs live under a GitCraft-managed directory, named by run ID, and are labeled so they are distinguishable from user worktrees in the sidebar.
- A reviewer run uses a detached worktree at the exact commit under review, so findings always match a SHA.
- Cleanup: remove the worktree when a run finishes and its branch is merged or abandoned. Orphans from a crash are found and offered for pruning at startup.

## Findings

```
Finding {
  id:            string        // stable within a review
  review_id:     string
  run_id:        string        // which run produced it
  commit_oid:    string        // the head the run reviewed
  path:          string
  line_start:    u32
  line_end:      u32
  severity:      info | low | medium | high
  category:      string        // free text, e.g. "correctness", "security", "scope"
  title:         string
  rationale:     string
  suggested_patch: Option<string>   // unified diff, never applied automatically
  status:        open | accepted | dismissed | fixed | stale
  confidence:    Option<f32>
}
```

- **Anchoring.** Findings are pinned to `commit_oid` and a line range. When the branch gains commits or is rebased, the core re-maps each finding through the diff between the two heads. A finding that cannot be mapped becomes `stale` and is shown as such, never silently dropped.
- **Noise control.** Reviewer prompts ask for few, high-confidence findings. Dismissal is one keystroke. Dismissal and acceptance are recorded per agent and category so users can see which reviewers earn their cost.
- **Intent vs. diff.** A review may record the original task or prompt. A dedicated reviewer pass compares intent with the diff and reports scope creep or missing pieces as findings in the `scope` category. This is the first review type to ship because existing tools do not cover it.
- **Reviewer focus map.** Files are ordered by where a human should look first (new public APIs, auth, migrations, deleted tests, dependency changes). This is computed locally from the diff, without an agent.

## Storage

Review state lives under `.git/gitcraft/` in the repository: reviews, runs, findings, and event logs, in a format chosen during phase 1 (SQLite or JSON files). Rules:

- Never committed, and never contains credentials.
- Per repository, so it follows the repo and not the app.
- Agent definitions live in the app's support directory, not in the repository, because they hold command lines and environment names that are personal.
- "Copy review as Markdown" exports a review for sharing with people who do not use GitCraft.

## Git host interface

The review pipeline depends on a host-neutral interface. GitHub is the only implementation for now. The interface is designed around what the pipeline needs, not around GitHub's API surface.

```rust
trait GitHost {
    fn current_user(&self) -> Result<HostUser>;

    fn find_change_request(&self, repo: &RemoteRepo, head: &str) -> Result<Option<ChangeRequest>>;
    fn create_change_request(&self, repo: &RemoteRepo, req: NewChangeRequest) -> Result<ChangeRequest>;
    fn update_change_request(&self, id: &ChangeRequestId, patch: ChangeRequestPatch) -> Result<ChangeRequest>;

    fn list_review_threads(&self, id: &ChangeRequestId) -> Result<Vec<ReviewThread>>;
    fn post_review(&self, id: &ChangeRequestId, review: NewReview) -> Result<()>;
    fn set_thread_resolved(&self, thread: &ThreadId, resolved: bool) -> Result<()>;

    fn check_status(&self, id: &ChangeRequestId) -> Result<CheckSummary>;

    fn capabilities(&self) -> HostCapabilities;
}
```

Rules for keeping the interface honest:

- **Neutral vocabulary.** `ChangeRequest`, not `PullRequest`, in the trait and models. The GitHub module maps its own terms.
- **Capabilities, not assumptions.** `HostCapabilities` reports support for thread resolution, atomic multi-comment reviews, draft requests, and so on. The UI hides what is unsupported.
- **Auth stays outside the trait.** Login flows are provider-specific. The trait receives a ready-to-use credential per call.
- **Remote detection.** A `HostRegistry` maps a remote URL to a provider. Today it knows `github.com` only. An unknown host means a local-only review.
- **Contract tests.** A shared suite runs against any implementation using a mock HTTP server. A second provider must pass the same suite.
- Do not add provider-specific options to the trait until the pipeline needs them.

### GitHub implementation

- REST for change requests and checks. GraphQL for review threads and multi-comment reviews, which are cleaner there.
- The Rust core makes the calls. It needs an HTTP client dependency (to be chosen when the module is written).
- A local review links to `owner/repo#number` plus the last-synced head SHA. When the branch gains commits and GitHub marks comments outdated, the local review marks the matching findings stale. Local state stays authoritative when the two disagree.
- GitHub Enterprise Server is out of scope. Keep the API base URL configurable internally so it is a small addition later.

### Authentication and credentials

Login is optional. Without it, everything local works.

Ways to sign in, least to most friction:

1. **Reuse an existing login:** `git credential fill` for the remote's host, or `gh auth token` if `gh` is installed.
2. **Device flow** with a registered GitHub OAuth App. The user approves in a browser and GitCraft polls for the token. It needs no client secret, so only the public client ID appears in the code.
3. **Pasted fine-grained token** as a fallback, for organizations that restrict OAuth apps.

Request the minimum scopes (pull requests and checks) and show the user which ones.

Credential rules:

- **macOS Keychain only,** accessed from the Swift side. Never in `.git/gitcraft/`, UserDefaults, config files, logs, or the repository.
- **The Rust core never persists tokens.** Swift passes the token per call, or the core asks for it through a callback interface. It lives in memory for the length of the request.
- **Agents never see it.** Service tokens are excluded from agent environments, and GitCraft itself posts review comments.
- **Redact** tokens from logs, errors, and diagnostics output.
- **Repository hygiene:** tests use mock servers and obviously fake tokens, with no recorded responses containing auth headers. Add a secret-scanning step to CI and to `.githooks/pre-commit`. Document in `AGENTS.md` that tokens never go in fixtures, logs, or config.

## Architecture

### Rust core (`rust-core/`)

New modules, alongside the existing `ops/` and `graph/`:

```
src/review/    mod.rs, model.rs (review, finding), store.rs, anchor.rs (finding re-mapping), focus.rs
src/agents/    mod.rs, definition.rs, supervisor.rs (spawn, limits, cancel), adapter/*.rs, prompts.rs
src/host/      mod.rs (trait, models, registry), github.rs
```

- The supervisor spawns processes through a wrapper modeled on `git_cli.rs` (timeouts, output limits, clean cancellation, no zombie children).
- Worktree creation and removal reuse `ops/worktrees.rs`.
- Merge, squash, and rebase for local merges reuse the existing operations.

### UniFFI interface

- New dictionaries and enums for `Review`, `Finding`, `AgentRun`, `RunEvent`, and the host models, in `gitcraft_core.udl`.
- A **callback interface** for run events, so Swift receives output and status changes without polling. This should be reconciled with however the existing file watcher currently reports changes to Swift, so there is one pattern for push-style updates.
- A callback interface for credential lookup, so the core can request a token without storing one.
- Regenerate bindings with `make bindings`. Never edit `Sources/Generated/`.

### macOS app (`macos-app/Sources/`)

- A new `Review/` feature folder: the multi-branch board, the run detail view, and the findings triage UI.
- Findings appear as annotations in the existing diff view, with accept, dismiss, and "send to fix run" actions.
- State follows the existing `RepoTab` pattern, with review state in its own extension file.
- Agent settings go under `Settings/`. GitHub login UI and Keychain access live in the Swift layer.

## Phases

Each phase should ship and be useful on its own.

1. **Single-branch AI review.** Worktree per run, the supervisor, one adapter, schema-in-prompt findings, annotations in the diff view, the intent-vs-diff check, and local storage. No GitHub.
2. **Multi-branch board.** Review queue with concurrency cap, cost estimates, cancel and retry, the reviewer focus map, and cross-branch conflict warnings using `git merge-tree`.
3. **Authoring and fix loop.** Author runs, `fix` runs seeded with accepted findings, incremental re-review, and finding re-mapping across new commits.
4. **GitHub.** The `GitHost` interface and GitHub implementation, login flows, push findings as review comments, pull in existing threads, check status, and open a change request.
5. **Polish.** The local MCP `report_finding` server, reviewer scorecards, Markdown export, and more adapters.

The `GitHost` interface and contract tests are defined in phase 1's design work, even though the implementation lands in phase 4, so nothing in the pipeline hard-codes GitHub.

## Testing

- Rust integration tests (`rust-core/tests/`, runs on Linux) cover the supervisor with a fake agent script, the adapters with recorded output, finding anchoring across rebases, storage, and the host contract suite against a mock server.
- The supervisor must be tested for timeouts, cancellation, large outputs, and children that ignore signals.
- Swift unit tests cover state and view models. UI tests cover the board and triage flows.
- Swift and UI tests only run on macOS. They must not be claimed as passing from a Linux session.
- CI: the `rust-core/` changes run in the Linux job. UI changes need the `run-ui-tests` label.

## Risks

| Risk | Mitigation |
|---|---|
| Review noise causes fatigue | Few high-confidence findings, one-keystroke dismissal, per-reviewer acceptance stats |
| AI reviewing AI shares blind spots | Position as triage, not replacement. No auto-merge by default |
| Prompt injection through diffs | Read-only reviewers, no tokens, minimal environment, untrusted-input handling |
| Subscription limits exhausted by parallel runs | Low default concurrency, estimates before launch, visible usage |
| Agent CLIs change flags or output | Adapters isolated per agent, "Test agent" dry run, raw output fallback |
| Scope creep into a second product | Phase 1 must stand alone. Later phases are separately decidable |
| Credential leakage | Keychain only, never persisted in Rust, excluded from agent environments, secret scanning |
| Findings drift after rebases | Anchoring with explicit `stale` state, never silent loss |

## Open questions

1. Findings storage format: SQLite or JSON files. Decide in phase 1 based on query needs for the board.
2. Whether to build the intent capture into author-run launch (the prompt becomes the intent) or ask separately for reviews of branches GitCraft did not launch.
3. Which agent gets the first adapter.
4. Whether to evaluate the Agent Client Protocol before writing the first adapter.
5. How findings should be shared with teammates who do not use GitCraft, beyond Markdown export.
