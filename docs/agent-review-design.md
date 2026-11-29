# Agent review: design

Status: draft for discussion. Nothing here is implemented yet.

## Problem

Developers increasingly get code from AI agents, and reviewing it is now the bottleneck. A web PR page is a poor place to review ten agent-written branches at once. GitCraft already understands the commit graph and linked worktrees locally, so it can act as a control room for reviewing code that agents (or people) have already written: launch review agents, watch them work, triage what they find, and move branches through review to merge. The agents GitCraft launches only review. They never write code.

## Goals

- Review several branches at once, from one interface.
- Launch review agents against selected branches, several at a time. Code is written elsewhere, by people or by the user's own coding agents.
- Capture review output as structured, triageable findings shown in the diff view.
- Close the loop without writing code: export accepted findings in a form the user can hand to their own coding agent or act on themselves, then re-review only what changed.
- Manage the PR flow, local-first, with an optional GitHub link.
- Review any branch diff with no setup, the way Copilot reviews a PR: pick a branch and a base, and get findings. No git service connection, ticket, or written intent is required.
- Infer context from the branch itself, and let users enrich it with links to related tickets when they have them.

## Non-goals

- GitCraft does not hold, proxy, or extract agent subscription credentials.
- No auto-merge by default. A human always clicks merge.
- No git hosts beyond GitHub for now. The interface is designed so that another can be added later.
- No embedded model API clients.
- **No code-writing agents.** GitCraft does not launch agents that edit files, commit, or push. It reviews branches that already exist. Fixing findings happens outside GitCraft, in the user's editor or coding agent.

## Principles

1. **Local first.** Everything works with no network login. Connecting a git service is never mandatory: it is an optional sync target and an optional source of extra context.
2. **Findings are data.** Review output is structured records pinned to a commit, not a chat transcript.
3. **Bring your own agent.** Users supply agent CLIs that already carry their own login.
4. **Rust core owns the logic.** The Swift side reaches git, worktrees, processes, and GitHub only through the Rust core (see `AGENTS.md`). The logic stays testable on Linux.
5. **Review only, least privilege.** Every agent GitCraft launches is a read-only reviewer, and agents never see service tokens.

## Concepts

| Concept | Meaning |
|---|---|
| **Agent definition** | A user-configured way to run an agent CLI: command template, environment allowlist, output adapter, capabilities. |
| **Agent run** | One review execution of an agent definition against a read-only worktree, with a prompt, an event stream, and a result. |
| **Finding** | One structured review observation, pinned to a commit SHA, file, and line range. |
| **Context bundle** | Everything a reviewer run is given besides the diff: inferred context, user-supplied notes and links, and optional ticket content. See *Review context*. |
| **Review** | The local review object for a branch: head and base, status, findings, run history, optional remote link. This is GitCraft's local "PR". |
| **Change request** | The host-neutral name for a GitHub pull request, used in the host interface. |

## Review lifecycle

A branch is a work item that moves through these states:

```
Needs review -> AI reviewing -> Findings to triage
      ^                                |
      |                                v
      +---------- Changes requested <--+
                       |
                       v
           Ready -> Change request open -> Merged
```

- **Needs review:** the branch has commits no reviewer has seen at its current head. New commits pushed by anyone, including the user's own coding agents, send a branch back here.
- **AI reviewing:** a reviewer run is active.
- **Findings to triage:** the run finished and has undecided findings.
- **Changes requested:** at least one accepted finding has not been resolved. The user addresses the findings outside GitCraft (see *Acting on findings*). When the branch gains new commits it returns to *Needs review*, and the next reviewer run covers only the incremental diff.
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
read_only_args = ["--permission-mode", "plan"]          # always appended: every run is a review
```

- **Presets** for common CLIs, plus a fully custom command.
- **Read-only is required.** An agent definition must declare a way to run read-only (`read_only_mode`). GitCraft always applies it and refuses to launch a definition that has none. There is no setting to run a reviewer with write access.
- **Placeholders** the supervisor fills in: `{prompt}`, `{worktree}`, `{schema_path}`.
- **"Test agent"** runs a dry run and checks that the adapter can parse the output.
- **Environment:** only variables on `env_allow` are passed. Service tokens (GitHub and others) are never passed to an agent, whatever the allowlist says.
- Exact flags per CLI must be verified against each tool's current documentation when the presets are written. The values above are illustrative.

### Subscriptions and credentials

GitCraft runs the user's installed agent CLI as a subprocess. The CLI uses its own login (a subscription or an API key). GitCraft never reads, stores, or forwards a subscription's OAuth tokens, and it does not extract them from any tool or proxy requests through a subscription. Using the official CLIs as intended keeps GitCraft on the right side of provider terms.

Users still set up and manage this from GitCraft's own Settings page. GitCraft helps with the login but does not hold the result. See *Agent accounts in Settings*.

### Agent accounts in Settings

A new **Agents** pane in Settings (`Settings/SettingsView.swift` today) is where users bring their subscriptions. For each agent definition it shows:

- **Installed:** whether the CLI is found, and its version. If missing, show the install instructions or link for that CLI, and a field to point at a custom path.
- **Signed in:** whether the CLI reports an authenticated session, and as which account or plan where the CLI says so. GitCraft finds this out by running the CLI's own status command (or a cheap no-op call where there is no status command) and reading the result. It does not look inside the CLI's credential storage.
- **Actions:**
  - **Sign in:** runs the CLI's own login flow. Most CLIs open a browser for the subscription login, and GitCraft launches that command in an embedded terminal view (or the user's terminal app) so the CLI handles the whole exchange. When it finishes, GitCraft re-checks the status. The login result lives where the CLI keeps it.
  - **Sign out:** runs the CLI's own sign-out command.
  - **Test agent:** a small read-only run that confirms the agent can authenticate, start, and produce output the adapter can parse.
- **Usage and limits,** where the CLI exposes them, shown as informational text next to the concurrency cap.

For users who pay through an API key instead of a subscription:

- The pane has a field to enter the key. It is saved to the **macOS Keychain**, never to config files, the repository, or logs.
- GitCraft passes the key to that one agent's process as the environment variable the CLI expects, for the length of the run, and to no other process. Service tokens such as GitHub's stay excluded from every agent environment.
- Entering a key is optional. Users who already have a key in their shell environment can list it on the agent's environment allowlist and store nothing in GitCraft.

What the pane deliberately does not do:

- It does not ask for a subscription password or session cookie.
- It does not copy a CLI's stored OAuth tokens into the Keychain or anywhere else, and does not reuse them for direct API calls or for other tools. A subscription only ever authenticates the CLI it was issued to.
- It does not log in on the user's behalf. The login happens in the CLI's own flow.

Each agent's sign-in, status, and test commands are part of its definition, next to its run command, so adding an agent includes saying how to check and start its login:

```toml
[agent.claude.auth]
status_cmd  = ["claude", "auth", "status"]     # exit code and output say whether signed in
login_cmd   = ["claude", "auth", "login"]
logout_cmd  = ["claude", "auth", "logout"]
api_key_env = "ANTHROPIC_API_KEY"              # set from the Keychain when the user stores a key
```

These command names are illustrative. Check each CLI's current documentation when writing its preset, since login commands and status output differ between CLIs and change between versions. If a CLI has no scriptable status command, the pane shows "can't tell" and relies on **Test agent**.

Reviewers wait for a signed-in agent: **launching a review with an agent that is not signed in opens the Agents pane** to the right row, instead of failing mid-run.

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

- **Every run is read-only.** Pass the strictest permission mode the CLI offers. Treat this as defense in depth: it is only as strong as the agent's own enforcement.
- **Verify, don't trust.** After each run, GitCraft checks that the worktree and the repository's refs are unchanged (`git status` clean, no new commits or ref moves). If a run changed anything, the run is marked failed, the changes are discarded in the throwaway worktree, and the user is told. The user's own checkout is never the target of a run.
- **Diff content is untrusted input.** It can contain prompt injection. Reviewer runs get no write tools, no tokens, and a minimal environment.
- **Runs happen in a throwaway detached worktree,** never in the user's checkout, so even a misbehaving agent cannot touch their working files.
- **Destructive operations** (discard, hard reset, force push, amend on pushed commits) keep the existing confirmation flow and are never run by an agent on the user's behalf.

## Acting on findings

GitCraft does not fix anything. Once the user accepts findings, they act on them outside the app:

- **Copy as prompt:** accepted findings formatted as instructions for a coding agent (file, line, problem, suggestion), ready to paste into the user's own agent.
- **Copy as Markdown:** the same findings as a readable report, for a PR description, a ticket, or a teammate.
- **Open at location:** jump from a finding to the file and line in the user's editor.
- **Suggested patches** are shown as text in the finding. Nothing applies them automatically. Whether the user can apply one with a click, as a normal working-tree change they then review and commit themselves, is an open question below.

When the branch gains new commits, the next review covers only the incremental diff, and findings the new commits resolved are marked `fixed`.

## Worktrees

Each review run gets its own detached linked worktree, which gives isolation and lets runs execute in parallel. The Rust core already lists and manages worktrees (`worktree.rs`, `ops/worktrees.rs`), so the run supervisor builds on those.

- Worktrees for runs live under a GitCraft-managed directory, named by run ID, and are labeled so they are distinguishable from user worktrees in the sidebar.
- A reviewer run uses a detached worktree at the exact commit under review, so findings always match a SHA.
- Cleanup: remove the worktree when the run finishes, since nothing in it is worth keeping. Orphans from a crash are found and offered for pruning at startup.

## Review context

A review needs only a head branch and a base. The default base is the branch's upstream or the repository's default branch, and the user can change it. From there GitCraft builds a **context bundle** for the reviewer run, from the most to the least automatic source.

### Inferred from the branch (always, no setup)

- **The diff** between the merge base and the head, with per-file stats.
- **Commit messages** on the branch, in order. They are often the best statement of intent.
- **Branch name**, which often carries a ticket key or a task description.
- **Surrounding code:** for each changed file, enough of the unchanged file to understand the change, plus callers and callees of changed symbols where they can be found cheaply.
- **Related files:** tests that correspond to changed files, and files that historically change together with them (from `git log` co-change counts).
- **Repository conventions:** `AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING`, and lint or format config, so findings match the project's own rules.
- **Shape of the change:** deleted tests, new dependencies, migrations, public API changes. The reviewer focus map (see *Findings*) uses the same signals.

The reviewer agent runs in a worktree at the head commit, so it can read the surrounding code itself. GitCraft supplies the starting context and the agent explores from there.

### Context input

Where the user starts a review (the branch review sheet or the review's detail pane), there is an optional **Context** text area. The user can paste ticket text, acceptance criteria, design notes, links, or anything else that helps the reviewer, and it is sent with the run as user-supplied context.

- **Reuse the existing expanding editor pattern.** The commit description field in the inspector is a compact inline editor with an expand button that opens `ExpandedDescriptionSheet`, a larger `TextEditor` in a sheet that edits the same binding. The Context field follows the same pattern: a compact field with a placeholder ("Paste ticket text, links, or notes to help the review (optional)…") and an expand button.
- **Generalize the sheet instead of copying it.** `ExpandedDescriptionSheet` currently hard-codes its title ("Extended description"). Give it a title parameter and use it for both. The sheet lives in `Inspector/InspectorView.swift` today, so move it to `Components/` when it gets a second user.
- **Do not reuse the inline editor as-is.** `CommitBodyTextEditor` uses a `LineJoiningTextView` that flattens pasted text onto one line, which suits commit messages and would wreck pasted tickets. The Context field must preserve line breaks and formatting on paste. Use the plain `TextEditor` used by the expanded sheet, or a generalized AppKit editor with the line-joining behavior made optional.
- **Edits are kept.** The text is saved with the review, so closing the sheet or the app keeps it and later runs on the same review reuse it. It is cleared or edited by the user, never by GitCraft.
- **Links inside the text** are detected like links elsewhere (see below) and listed as chips the user can remove from what is sent. The text itself is sent as written.
- **Size.** Show a character count and warn when the text is large enough to crowd out the diff. GitCraft truncates from the end only after telling the user, and never silently.
- **Preview.** A "What will be sent" view shows the full context bundle (inferred items, detected links, and this text) before launching, so the user can see exactly what the agent receives.
- **Accessibility identifiers** follow the existing convention (for example `review-context` and `expand-review-context`) so the UI tests can drive it.

### Optional links and tickets

Users can attach context to a review, and none of it is required:

- **Pasted text and links** in the Context field: ticket text, acceptance criteria, links to tickets, docs, or design notes, and free-text notes.
- **Detected references:** ticket keys and URLs found in the branch name and commit messages (for example `ABC-123`, `#456`, or a full link).
- **GitHub pull request text, only when GitHub is connected and the branch has a change request:** the PR title and description, linked issues, and the issue text. GitCraft searches these for links to related tickets and offers them as context.

How links are used:

- A link is always shown to the agent as a link plus its surrounding text, so detection alone adds useful context even when nothing can be fetched.
- **GitCraft fetches content only where it can do so safely.** GitHub issues and pull requests are fetched through the GitHub login, if there is one. For other trackers (Jira, Linear, and so on) there is no built-in fetching: GitCraft does not collect credentials for them. Users can paste the ticket text into the review, or the agent can read the page itself if the user's agent CLI has its own tool for that.
- Detected references are suggestions. The user sees what will be sent and can remove any item before the run starts.

### Safety of context

Pasted ticket text, PR descriptions, and commit messages are untrusted input and can contain prompt injection. They are placed in clearly delimited sections of the prompt, labeled as data. Reviewer runs stay read-only with no tokens, so injected text cannot cause a write or a credential leak.

### Intent

The reviewer works out intent from the context bundle: commit messages, branch name, notes, and any ticket text. If the user wrote a task or prompt in the Context field, that explicit intent takes priority over the inferred one. The intent-vs-diff pass reports what intent it used, so the user can see and correct a wrong inference.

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
  suggested_patch: Option<string>   // shown as text only; no agent or GitCraft step applies it
  status:        open | accepted | dismissed | fixed | stale
  confidence:    Option<f32>
}
```

- **Anchoring.** Findings are pinned to `commit_oid` and a line range. When the branch gains commits or is rebased, the core re-maps each finding through the diff between the two heads. A finding that cannot be mapped becomes `stale` and is shown as such, never silently dropped.
- **Noise control.** Reviewer prompts ask for few, high-confidence findings. Dismissal is one keystroke. Dismissal and acceptance are recorded per agent and category so users can see which reviewers earn their cost.
- **Intent vs. diff.** A dedicated reviewer pass compares the intent (see *Review context*) with the diff and reports scope creep or missing pieces as findings in the `scope` category. It works on inferred intent when no task was recorded. This is the first review type to ship because existing tools do not cover it.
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
- Findings appear as annotations in the existing diff view, with accept, dismiss, and copy actions (see *Acting on findings*).
- The Context field described in *Review context* reuses the expanding-editor pattern from the commit description (`ExpandedDescriptionSheet`, generalized with a title parameter) but not its line-joining inline editor.
- State follows the existing `RepoTab` pattern, with review state in its own extension file.
- The **Agents** settings pane goes under `Settings/` (see *Agent accounts in Settings*). Keychain access, embedded-terminal sign-in, and GitHub login UI live in the Swift layer. The Rust core runs the status and test commands and reports the results through the UDL.

## Phases

Each phase should ship and be useful on its own.

1. **Single-branch AI review.** Pick a branch and a base and get a review, with no connection or ticket needed. Includes the Agents settings pane for one agent: install check, sign-in status, sign in and out through the CLI's own flow, API key in the Keychain, and Test agent. Worktree per run, the supervisor, one adapter, schema-in-prompt findings, annotations in the diff view, the inferred context bundle (diff, commit messages, branch name, conventions), the Context text area for pasted ticket text, links, and notes, the intent-vs-diff check, and local storage. No GitHub.
2. **Multi-branch board.** Review queue with concurrency cap, cost estimates, cancel and retry, the reviewer focus map, and cross-branch conflict warnings using `git merge-tree`.
3. **Incremental re-review.** Re-review only what changed since the last reviewed commit, with finding re-mapping across new commits and rebases, and export of accepted findings (see *Acting on findings*).
4. **GitHub.** The `GitHost` interface and GitHub implementation, login flows, push findings as review comments, pull in existing threads, check status, and open a change request. Also: ticket-link detection in PR text and fetching linked GitHub issues as review context.
5. **Polish.** The local MCP `report_finding` server, reviewer scorecards and more adapters.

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
| A CLI changes its login or status commands | Per-agent auth commands in the definition, "can't tell" state, Test agent as the fallback check |
| Credential leakage | Keychain only, never persisted in Rust, excluded from agent environments, secret scanning |
| Findings drift after rebases | Anchoring with explicit `stale` state, never silent loss |
| A review agent writes to the repo despite read-only flags | Read-only flags required, throwaway detached worktree, post-run check that nothing changed |

## Open questions

1. Whether a suggested patch can be applied with one click as an ordinary working-tree change that the user reviews and commits. It would keep agents read-only, since GitCraft and not an agent applies it, but it is a form of code writing the user may not want in a review tool. Default to no.
2. Findings storage format: SQLite or JSON files. Decide in phase 1 based on query needs for the board.
3. How much surrounding-code context GitCraft assembles itself versus leaving to the agent to explore in the worktree. Start minimal and measure finding quality.
4. Whether to support fetching from non-GitHub trackers (Jira, Linear) later, and if so through what credential model, given that GitCraft does not collect third-party credentials today.
5. Whether the Context field stays one free-form text area or grows into several labeled items (for example "Ticket", "Design notes") that can be toggled on and off per run. Start with one field.
6. Which agent gets the first adapter.
7. Whether to evaluate the Agent Client Protocol before writing the first adapter.
8. How findings should be shared with teammates who do not use GitCraft, beyond Markdown export.
