# Agents in GitCraft: design

Status: draft for discussion. Nothing here is implemented yet. The build spec for phase 1 is in [`agent-phase1-spec.md`](agent-phase1-spec.md). Where it differs from this document (for example JSON settings instead of the TOML shown in examples here, and polled run events instead of a callback), the spec wins.

This document covers one shared **agent foundation** (finding the user's installed agent CLIs, checking they work, running them safely) and two features built on it: **AI code review** of branches and **AI commit message generation**. The file name is kept for link stability.

## Problem

Developers increasingly get code from AI agents, and reviewing it is now the bottleneck. A web PR page is a poor place to review ten agent-written branches at once. GitCraft already understands the commit graph and linked worktrees locally, so it can act as a control room for reviewing code that agents (or people) have already written: launch review agents, watch them work, triage what they find, and move branches through review to merge. The agents GitCraft launches only review (and draft commit messages). They never write code.

The same foundation also powers a much smaller feature that many Git clients now offer: drafting a commit message from the staged changes. It is built first because it is the smallest consumer of the foundation and proves it.

## Goals

- Review several branches at once, from one interface.
- Launch review agents against selected branches, several at a time. Code is written elsewhere, by people or by the user's own coding agents.
- Capture review output as structured, triageable findings shown in the diff view.
- Close the loop without writing code: export accepted findings in a form the user can hand to their own coding agent or act on themselves, then re-review only what changed.
- Manage the PR flow, local-first, with an optional GitHub link.
- Review any branch diff with no setup, the way Copilot reviews a PR: pick a branch and a base, and get findings. No git service connection, ticket, or written intent is required.
- Infer context from the branch itself, and let users enrich it with links to related tickets when they have them.
- Build one agent foundation (discovery, accounts, profiles, a supervisor, adapters) that review and commit message generation both use, and that later features can reuse.
- Generate commit messages from staged changes with the user's own agent, the way Tower does.

## Non-goals

- GitCraft does not hold, proxy, or extract agent subscription credentials.
- No auto-merge by default. A human always clicks merge.
- No git hosts beyond GitHub for now. The interface is designed so that another can be added later.
- No embedded model API clients.
- **No code-writing agents.** GitCraft does not launch agents that edit files, commit, or push. It reviews branches that already exist. Fixing findings happens outside GitCraft, in the user's editor or coding agent. Agents return only text or structured data (findings, a commit message draft). GitCraft, not an agent, places any result in the app, and the user confirms it.

## Principles

1. **Local first.** Everything works with no network login. Connecting a git service is never mandatory: it is an optional sync target and an optional source of extra context.
2. **Findings are data.** Review output is structured records pinned to a commit, not a chat transcript.
3. **Bring your own agent.** Users supply agent CLIs that already carry their own login.
4. **Rust core owns the logic.** The Swift side reaches git, worktrees, processes, and GitHub only through the Rust core (see `AGENTS.md`). The logic stays testable on Linux.
5. **Read-only, least privilege.** Every agent GitCraft launches is read-only and returns text or structured data. Agents never see service tokens, and never apply their own results.
6. **You steer, the agent proposes.** The user decides what is accepted, what is posted, and the verdict. An agent's changes to its own output arrive as proposals the user accepts, never as silent edits.
7. **One foundation.** Features add a task kind on top of shared agent definitions, discovery, profiles, and the supervisor. They do not add their own way of finding or authenticating agents.

## Concepts

| Concept | Meaning |
|---|---|
| **Agent definition** | A user-configured way to run an agent CLI: command template, environment allowlist, output adapter, capabilities. |
| **Agent task** | What a run is for. Today `review` (a branch diff, in a read-only worktree) and `commit_message` (staged changes, in an empty directory). Each task kind defines its input, prompt, and output format. |
| **Agent run** | One execution of an agent definition for a task, with a model and effort, a prompt, an event stream, and a result. |
| **Finding** | One structured review observation from an agent, pinned to a commit SHA, file, and line range. A finding is a kind of review comment. |
| **Review comment** | A finding or a comment the user wrote, with a status and an optional thread. Comments are what get triaged, exported, and posted. See *Review flow*. |
| **Review conversation** | The thread between the user and the review agent for one review: pasted context, steering messages, questions, and the agent's answers and proposals. |
| **Standing instruction** | A durable rule the user gives the reviewer (for example "don't flag formatting"), kept with the review and optionally promoted to the whole repository. |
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
- **Changes requested:** at least one accepted finding has not been resolved. The user addresses the findings outside GitCraft (see *Review flow*). When the branch gains new commits it returns to *Needs review*, and the next reviewer run covers only the incremental diff.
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
model_args     = ["--model", "{model}"]                 # omitted when the user picks "Agent default"
effort_args    = ["--effort", "{effort}"]               # omitted when no effort is chosen
model_presets  = ["sonnet", "opus", "haiku"]            # shortcuts shown in the picker, not an exhaustive list
effort_levels  = ["low", "medium", "high", "xhigh", "max"]
```

- **Presets** for common CLIs, plus a fully custom command.
- **Read-only is required.** An agent definition must declare a way to run read-only (`read_only_mode`). GitCraft always applies it and refuses to launch a definition that has none. There is no setting to run a reviewer with write access.
- **Placeholders** the supervisor fills in: `{prompt}`, `{worktree}`, `{schema_path}`.
- **"Test agent"** runs a dry run and checks that the adapter can parse the output.
- **Environment:** only variables on `env_allow`, plus the variables of the selected profile (see *Proxies and custom endpoints*), are passed. Service tokens (GitHub and others) are never passed to an agent, whatever the allowlist says.
- Exact flags per CLI must be verified against each tool's current documentation when the presets are written. The values above are illustrative.

### Subscriptions and credentials

GitCraft runs the user's installed agent CLI as a subprocess. The CLI uses its own login (a subscription or an API key). GitCraft never reads, stores, or forwards a subscription's OAuth tokens, and it does not extract them from any tool or proxy requests through a subscription. Using the official CLIs as intended keeps GitCraft on the right side of provider terms.

Users still set up and manage this from GitCraft's own Settings page. GitCraft helps with the login but does not hold the result. See *Agent accounts in Settings*.

### Discovering installed agents

Users should not have to sign in to anything in GitCraft to use an agent they already have working. The first step is to discover what is installed and already signed in, and to use it as is.

1. **Find the binary.** A GUI app on macOS does not get the shell's `PATH`, so a plain `which` misses tools installed under the user's profile. Look in the known install locations (`~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, the npm global bin directory, and common version-manager directories), and also ask the user's login shell once (`$SHELL -l -c 'command -v <name>'`). Let the user point at a custom path.
2. **Check the version** with the CLI's own version command, and record it.
3. **Check sign-in without prompting,** using the agent's documented non-interactive status command where one exists, and the result's exit code and output. Never start an interactive session to find out, and never read the agent's credential files or Keychain items. GitCraft only asks the CLI.
4. **Decide the row's state:** *Ready* (installed and signed in, or configured with a key or gateway), *Signed out* (installed, status says not signed in), *Can't tell* (no status command, so **Test agent** decides), or *Not installed*.

Because the CLI is launched by the same macOS user, it finds its own stored login exactly as it does in a terminal. A user who already uses the agent never sees a sign-in screen in GitCraft. Sign-in (below) is only offered for the *Signed out* state.

### Agent reference

What each vendor's documentation says, as read for this design. Details change between versions, so each preset must be re-checked against current docs when written. Some pages were only available as summaries, and gaps are marked.

| | Claude Code | Codex CLI | Gemini CLI |
|---|---|---|---|
| **Version check** | `claude --version` | Not documented | `gemini --version` |
| **Status command** | `claude auth status`: JSON, exit 0 if signed in and 1 if not. `authMethod` is one of `none`, `claude.ai`, `oauth_token`, `api_key`, `api_key_helper`, `third_party` | `codex login status`: prints the auth mode, exits 0 when signed in. Logged-out output and exit code not documented | None documented. A headless run with no cached login exits with an error instead of opening a browser |
| **Headless run** | `claude -p "<prompt>"`, diff can be piped on stdin | `codex exec "<prompt>"`, and a dedicated `codex review` | `gemini -p "<prompt>"`, stdin supported |
| **Structured output** | `--output-format json` with `--json-schema` returns a `structured_output` field. `--output-format stream-json` streams events | `--json` streams JSONL events. `--output-schema <file>` and `-o <file>` for the final message | `--output-format json` returns `response`, `stats`, and `error`. No streaming format found |
| **Read-only** | `--permission-mode plan`, or `dontAsk` with an allowlist, and `--tools` to restrict tools | `--sandbox read-only` (the documented default for `exec`) | No read-only mode found. Tool allow and deny lists (`tools.core`, `tools.exclude`) exist but are not documented as making it read-only |
| **Gateway or proxy** | `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN` (Bearer) or `ANTHROPIC_API_KEY`, `ANTHROPIC_CUSTOM_HEADERS`, and an `apiKeyHelper` setting. May be set in `~/.claude/settings.json` under `env`. LiteLLM is not named in the docs read | `[model_providers.<id>]` in `~/.codex/config.toml` with `base_url` and `env_key`. `wire_api` accepts only `responses`, so a gateway must speak the Responses API. Project-level config ignores provider settings | No base-URL variable found. `--proxy` and `CODE_ASSIST_ENDPOINT` (described as a development setting) exist |
| **Sign-in** | `claude auth login`, `claude auth logout`. Credentials in the macOS Keychain | `codex login` (browser), `codex login --device-auth` (headless, beta), `--with-api-key`, `codex logout`. Credentials in `~/.codex/auth.json` or the OS store | Interactive only: Login with Google (browser), Gemini API key, or Vertex AI |
| **Other interfaces** | Agent SDK. ACP not found in docs | `codex app-server` (JSON-RPC over stdio, used by the VS Code extension). ACP not found | ACP not found in pages read |

Consequences:

- **Gateway users:** Claude Code works with a LiteLLM-style gateway through documented variables. Codex works only if the gateway implements the Responses API. Gemini CLI has no documented way to point at a gateway, so treat it as unsupported for gateway profiles until that is verified.
- **Structured findings:** Claude and Codex can enforce a JSON schema on the final output, so the schema-in-prompt approach can be replaced by native schema output for them. Gemini needs schema-in-prompt with parsing.
- **Read-only:** Claude and Codex have documented read-only options. Gemini CLI does not, so under the rule that every agent must declare a read-only mode, it stays unavailable for review runs until a verified read-only configuration is found.
- **Codex has its own review command** (`codex review` takes a base branch, commit, or uncommitted changes). Whether it supports structured output was not documented, so the first Codex adapter uses `codex exec` and revisits `codex review` later.

### Model and effort

The start sheet lets the user choose which model reviews and how much reasoning effort it spends, because a quick look at a small change and a careful look at an auth rewrite should not cost the same.

**What the agents document** (checked against each vendor's docs for this design. Some pages were only available as summaries, and gaps are marked):

| | Claude Code | Codex CLI | Gemini CLI |
|---|---|---|---|
| **Choose a model (headless)** | `--model <alias or full ID>`. Aliases include `sonnet`, `opus`, `haiku`, `fable`, with `[1m]` variants. `ANTHROPIC_MODEL` and a settings key also work | `--model` / `-m`, or the `model` config key. `-c key=value` overrides any config key for a run (documented only in a summary) | `--model` / `-m`, `GEMINI_MODEL`, or `model.name` in settings |
| **Choose effort** | `--effort low`, `medium`, `high`, `xhigh`, `max` (the available levels depend on the model). `CLAUDE_CODE_EFFORT_LEVEL` overrides the flag | Config key `model_reasoning_effort` (examples `low` to `xhigh` and above, depends on the model). No `exec` flag is documented, so it would go through `-c`, which is not verified for `exec` | No effort flag. Thinking is set through `thinkingConfig` in settings (`thinkingBudget` or `thinkingLevel`), not per run |
| **List models** | No command. The model that ran appears in the JSON output (`modelUsage`) | `codex debug models` (marked experimental, schema undocumented), or the app-server `model/list`, which returns each model's supported reasoning levels | None documented. `/model` is an interactive dialog |
| **Behind a gateway** | The base URL does not choose the model. `ANTHROPIC_DEFAULT_*_MODEL` maps aliases to gateway model names, and a mistyped name fails only on the first request | `model_catalog_url` on a provider supplies the gateway's model list | Not applicable (no documented gateway setting) |

**Design:**

- **"Agent default" is the default choice.** GitCraft passes nothing, so the user's own CLI configuration decides (their configured model, their effort). This respects users who have tuned their setup, and it works with gateways and subscriptions where model names differ.
- **A picker with presets and a custom field.** The agent definition lists preset model names (`model_presets`) to show as shortcuts, and a **Custom…** field accepts any string, which is required for gateway-specific names. The model value is passed as its own argument, never through a shell, and checked against a conservative character set.
- **Live lists only where cheap and documented.** For Codex, GitCraft may read the model catalog (`codex debug models`, or the app-server's `model/list`) to fill the picker and to know which effort levels each model supports. Both are experimental or summary-level in the docs, so presets plus Custom must work without them. Claude and Gemini have no listing mechanism, so they use presets plus Custom.
- **Effort control.** A small control (Default, Low, Medium, High, Max) shown only when the agent definition declares `effort_args`. When the selected model's supported levels are known (Codex's catalog, or Claude's documented per-model support), unsupported levels are disabled. Otherwise all levels are offered and the CLI rejects an unsupported one, which the run reports clearly. Gemini has no per-run effort control, so the sheet shows none for it.
- **Depth shortcuts.** *Quick* (a fast model at low effort), *Standard* (the agent default), and *Thorough* (the strongest model at high effort). Each agent definition maps the three to concrete settings, and the user can edit the mapping in the Agents pane. One click gives a sensible pair for users who do not want to think about it.
- **Defaults per task kind.** Settings keep a default model and effort for each agent and task kind, so commit message generation can use a fast, cheap setting while reviews use a stronger one. The sheet pre-fills from these and from the last choice for the repository.
- **Cost hint.** Higher effort and larger models use more of the user's subscription or gateway budget. The sheet shows a short note and the diff size, but no dollar figure, because GitCraft cannot know the user's plan.
- **Recorded on the run.** The requested model and effort are stored with each run and shown in the review header and in the reviews list, so a past review says how it was produced. Where the agent reports the model that actually ran (Claude's JSON output does), that is recorded too, since a fallback or alias can make it differ from what was requested.
- **Follow-ups.** Follow-up turns in the conversation use the same model and effort by default, with a per-message override in the composer.

### Agent accounts in Settings

A new **Agents** pane in Settings (`Settings/SettingsView.swift` today) is where users bring their subscriptions. **The first release follows Tower's model:** [Tower's AI Commits](https://www.git-tower.com/help/guides/working-copy/committing-with-ai/mac) supports Claude Code and Codex, finds the CLI, and expects the user to have signed in with the CLI beforehand. It has a provider picker, an enable switch, and custom prompts, and no sign-in screen of its own (none is described in its docs). GitCraft starts the same way, so the first release has discovery, status, instructions, keys and gateways, and Test agent, and leaves in-app sign-in to a later phase (see *In-app sign-in*). It improves on Tower in one respect: Tower requires the CLI to be on the `PATH`, and GitCraft's discovery also finds CLIs installed under the user's profile (see *Discovering installed agents*). For each agent definition the pane shows:

- **Installed:** whether the CLI is found, and its version. If missing, show the install instructions or link for that CLI, and a field to point at a custom path.
- **Signed in:** whether the CLI reports an authenticated session, and as which account or plan where the CLI says so. GitCraft finds this out by running the CLI's own status command (or a cheap no-op call where there is no status command) and reading the result. It does not look inside the CLI's credential storage.
- **Actions:**
  - **How to sign in** (when signed out): shows the exact command to run in a terminal (for example `claude auth login` or `codex login`) with a **Copy command** button, and **Re-check** to refresh the status once the user has done it. The login itself happens in the CLI, outside GitCraft.
  - **Re-check:** runs discovery and the status command again.
  - **Test agent:** a small read-only run that confirms the agent can authenticate, start, and produce output the adapter can parse.
- **Usage and limits,** where the CLI exposes them, shown as informational text next to the concurrency cap.

For users who pay through an API key instead of a subscription:

- The pane has a field to enter the key, or a full profile for gateway setups (see *Proxies and custom endpoints*). It is saved to the **macOS Keychain**, never to config files, the repository, or logs.
- GitCraft passes the key to that one agent's process as the environment variable the CLI expects, for the length of the run, and to no other process. Service tokens such as GitHub's stay excluded from every agent environment.
- Entering a key is optional. Users who already have a key in their shell environment can list it on the agent's environment allowlist and store nothing in GitCraft.

What the pane deliberately does not do:

- It does not ask for a subscription password or session cookie.
- It does not copy a CLI's stored OAuth tokens into the Keychain or anywhere else, and does not reuse them for direct API calls or for other tools. A subscription only ever authenticates the CLI it was issued to.
- It does not log in on the user's behalf in the first release. The login happens in the CLI's own flow, in the user's terminal.

#### Proxies and custom endpoints

Many users, especially at work, reach models through a gateway such as LiteLLM instead of a personal subscription. They set a base URL and a key (and sometimes extra headers) for their agent CLI. This is a first-class setup, not an edge case, and it needs no login at all.

- **Profiles per agent.** An agent can have several named profiles, for example "Work proxy" and "Personal subscription". A profile is a set of environment variables plus an auth mode (`login`, `api_key`, or `custom_endpoint`). The user picks a default per agent, and can override it per repository or per review.
- **Environment table.** The Agents pane has a table of name and value pairs for each profile. Each row has a **secret** toggle. Secret values (API keys, tokens, auth headers) are saved to the macOS Keychain and shown masked. Non-secret values (a base URL, a model name) are stored in the agent configuration. Nothing secret is ever written to config files, the repository, or logs.
- **Typical rows** for a gateway are a base URL, an API key or auth token, any custom header the gateway requires, and, behind a corporate network, a CA bundle path or HTTP proxy setting. The exact variable names belong to each agent CLI, so each preset documents its own and the user can add any others.
- **Import from shell.** GUI apps on macOS do not inherit variables exported in a shell profile such as `~/.zshrc`, so a proxy configured there is invisible to GitCraft. The pane offers **Import from my shell**, which runs the user's login shell once to read its environment, then shows the variables found and lets the user pick which to bring in. Nothing is imported silently, and values that look like secrets go to the Keychain.
- **The agent's own config still applies.** If the CLI reads its own settings file or a key-helper script (many do, in the user's home directory), a user who already configured their proxy there needs to do nothing. GitCraft passes the home directory and the CLI behaves as it does in a terminal. The pane detects this case when it can and says so.
- **Corporate network settings** such as proxy, certificate, and CA variables are passed only when the user has put them in the profile or approved them, matching the rule for terminal sign-in.
- **No sign-in state.** With an API key or custom endpoint there is no login, so a status command may report "not signed in". For these profiles the row shows "Using API key" or "Using custom endpoint" and **Test agent** is the real check: it makes a small read-only run through the profile and reports success, an authentication error, or an unreachable endpoint.
- **Same safety rules.** Gateway keys go only to the agent they belong to, only for the length of a run, and never to a reviewer's other tools. GitHub and other service tokens stay excluded. Because a gateway key is a credential someone else issued, **Test agent** and error messages redact it.
- **Cost and limits** for gateway users come from the gateway, so GitCraft shows run usage only if the agent reports it and does not assume subscription limits when a profile is a custom endpoint.

#### In-app sign-in (later phase)

Not part of the first release. If it is built later, GitCraft should follow how existing agent clients do it rather than inventing a flow:

- **Zed** runs external agents (Claude, Codex, Gemini CLI) and leaves sign-in and billing to each agent. A key stored in Zed's own provider settings is not carried over to an agent. GitCraft does the same: a key entered in the Agents pane goes only to the agent it was entered for.
- **The Claude Code VS Code extension** shows a Sign in button, opens the browser, and completes there. No terminal is involved in the normal path. Its public issue reports also show where this goes wrong: the browser step finishes but the extension never receives the result, the button does nothing, and localhost redirects fail in remote environments such as Codespaces. GitCraft needs a graceful fallback for each of those.
- **The Agent Client Protocol (ACP)** standardizes this for clients. At startup an agent lists its `authMethods`, and the client either calls `authenticate` (an agent-driven method, where the agent handles the whole login itself, including opening the browser) or, for a `terminal` method, runs a separate interactive process and reconnects when it exits successfully. Terminal methods are used only when the agent actually needs an interactive session, and the client must not call `authenticate` for them. ACP also defines `logout` for agents that support it, and a client capability for terminal auth that a client should advertise only if it can really run the agent interactively.

One constraint comes before the flow: Anthropic's Agent SDK documentation says third-party developers may not offer claude.ai login or its rate limits in their products. Discovering and using the user's own already-signed-in `claude` does not offer a login, but a GitCraft button that starts a claude.ai sign-in might be read as doing so. Until Anthropic's terms are confirmed to allow it, **GitCraft does not start a claude.ai login for Claude Code.** For a signed-out Claude Code it shows the state, how to sign in themselves with the CLI (`claude auth login`), and the API key and gateway profiles, which are the documented route for third-party apps. The flow below applies to agents whose terms allow it, and to Claude Code if that is confirmed.

From that, GitCraft's sign-in order, per agent, from least to most visible:

1. **Agent-driven login (no terminal).** GitCraft starts the agent's login (for ACP agents, an `authenticate` call with the chosen method) and the agent opens the browser. GitCraft shows a sheet: "Waiting for sign-in in your browser…", the method name, a Cancel button, and **Open link again** and **Copy link** if the agent reports a URL. When login finishes, the sheet closes and the row updates.
2. **Background CLI login (no terminal).** For a CLI without ACP, GitCraft runs its login subcommand as a background process in a pseudo-terminal, so the CLI behaves as it would interactively. It looks for a sign-in URL or a one-time code in the output and shows them in the same native sheet, with a **Paste code** field if the flow wants one. The user sees the sheet, not the CLI's output.
3. **Terminal (only when needed).** When the agent declares it needs an interactive session (an ACP `terminal` method), or a CLI login prompts for something GitCraft cannot recognize, the sheet shows an embedded terminal running exactly that command. The user types into it as they would in any terminal. Rules from ACP's terminal method apply: pass arguments as separate arguments, never a shell string, show the arguments and environment before launching, do not apply environment variables such as `PATH` or proxy and certificate settings without the user's approval, treat exit status zero as success and anything else as failure, then reconnect and re-check status.
4. **API key.** For users who pay by key, a field in the pane stores it in the Keychain, as described above. No browser or terminal is involved.

A **Show terminal** link is always available on the sign-in sheet as a last resort for flows that fail in the earlier steps, but it is not the starting point.

Failure handling, based on the problems seen in other clients:

- **Sign-in never completes:** a timeout with a clear message, Retry, Copy link, and Show terminal. GitCraft never leaves a spinner running indefinitely.
- **Browser doesn't open or the redirect can't reach the app (remote sessions, no default browser):** Copy link, plus Paste code where the flow supports it.
- **Login finished but status still says signed out:** the row shows "Signed in, not confirmed" and offers **Test agent**.
- **Cancel** ends the login process and leaves the previous state unchanged.

Each agent's definition says which of these it supports, next to its run command. `status_cmd` is used from the first release. The login and logout commands are used only if in-app sign-in is built:

```toml
[agent.claude.auth]
method      = "acp"                       # "acp" | "cli" | "terminal"
status_cmd  = ["claude", "auth", "status"]# used for "cli" agents; ACP agents report auth_required instead
login_cmd   = ["claude", "auth", "login"] # used for "cli" agents
logout_cmd  = ["claude", "auth", "logout"]
api_key_env = "ANTHROPIC_API_KEY"         # set from the Keychain when the user stores a key
```

These command names are illustrative. Check each agent's current documentation when writing its preset, since login commands and status output differ between agents and change between versions. If an agent has no scriptable status command, the pane shows "can't tell" and relies on **Test agent**.

Tasks wait for a ready agent: **launching a review or generating a commit message with an agent that is not signed in opens the Agents pane** to the right row, with the sign-in instructions, instead of failing mid-run.

### Output adapters

An adapter turns an agent's stdout/stderr into normalized run events. The first adapter targets one agent's streaming JSON mode. Adding agents means adding adapters, not changing the pipeline. If an adapter cannot parse an agent's output, the run still completes and shows raw output with "no structured findings parsed". A broken adapter must never break the pipeline.

Two ways to get findings back, in order:

1. **Schema in the prompt (first adapters).** The prompt includes the finding JSON schema, and the supervisor parses and validates the final output. Invalid items are dropped and counted, not guessed at.
2. **Local MCP server (later).** GitCraft exposes a `report_finding` tool on a local MCP server so findings stream in live and are structured by construction. This is optional because it needs agent support for MCP.

The Agent Client Protocol (ACP) standardizes sign-in and sessions for editors and clients (see *In-app sign-in*). None of the vendor documentation read for Claude Code, Codex, or Gemini CLI mentions ACP, so it cannot be the primary adapter on the strength of those docs. It may still be available through third-party ACP wrappers around these agents, which this design has not checked. The primary adapters therefore target each CLI's documented headless interface (see *Agent reference*), and ACP stays an optional adapter for agents that implement it. ACP exists in two protocol versions (v1, and a v2 with renamed methods such as `auth/login` and `auth/logout`), so pick the version the target agent implements.

### Concurrency and cost

Subscriptions have usage limits, and parallel runs burn them quickly.

- Default concurrency cap of 2, configurable.
- "Review N branches" shows an estimate before launching, using whatever usage the agent reports.
- Per-run and per-branch usage is shown where the adapter can read it, and is marked unknown otherwise.

### Safety

- **Every run is read-only.** Pass the strictest permission mode the CLI offers. Treat this as defense in depth: it is only as strong as the agent's own enforcement.
- **Verify, don't trust.** After each run, GitCraft checks that the worktree and the repository's refs are unchanged (`git status` clean, no new commits or ref moves). If a run changed anything, the run is marked failed, the changes are discarded in the throwaway worktree, and the user is told. The user's own checkout is never the target of a run.
- **Diff content is untrusted input.** It can contain prompt injection. Reviewer runs get no write tools, no tokens, and a minimal environment.
- **Strip agent project configuration from the review worktree.** Reviewing a branch means opening code that may not be trusted, and agents load configuration from the project folder: Claude Code's docs state that `claude -p` runs a project's `.claude/settings.json` hooks and `.mcp.json` servers even in a folder the user never trusted, unless `--bare` is used; Gemini CLI reads project `.gemini/settings.json` and loads a project `.env` file; Codex loads project `.codex/config.toml` for trusted projects. A hostile branch could use these to run commands or redirect traffic. The Claude docs also say `--bare` never reads OAuth or Keychain credentials, so subscription users cannot use it. So GitCraft removes agent configuration from the throwaway worktree before the run (`.claude/`, `.mcp.json`, `.gemini/`, `.codex/`, and `.env` files), and passes repository guidance such as `AGENTS.md` and `CLAUDE.md` as labeled data in the context bundle instead of letting the agent load it. Users keep their own user-level configuration, which is theirs and trusted.
- **Runs happen in a throwaway detached worktree,** never in the user's checkout, so even a misbehaving agent cannot touch their working files.
- **Destructive operations** (discard, hard reset, force push, amend on pushed commits) keep the existing confirmation flow and are never run by an agent on the user's behalf.

## Commit message generation

A **✨ Generate** action in the commit composer drafts a summary and description from the staged changes, using the user's own agent. It is the first feature built on the foundation, and it deliberately mirrors Tower, which sends the staged diff to the user's Claude Code or Codex CLI and states that it operates no AI service of its own.

- **Where.** A Generate button in the commit composer (the summary and description fields in `Inspector/InspectorView.swift`), next to the expand button, with a small preset menu. It is disabled with a hint pointing to the Agents pane when no agent is ready, and when nothing is staged.
- **Input.** The staged diff (stats and patch, produced by the Rust core), the current branch name, and the last few commit subjects so the message matches the repository's style. Repository guidance such as `AGENTS.md` and `CONTRIBUTING` is included as labeled data. Staged changes only at first. Amend and the squash sheet's message fields are natural follow-ups on the same task kind.
- **Output.** A small structured result, `{ summary, description }`. If the agent returns plain text, the first line becomes the summary and the rest the description. GitCraft keeps the summary to one line and warns when it is long.
- **Never automatic.** Generating fills the composer fields and nothing else. It never commits. If the fields already contain text, ask whether to replace it. The existing undo in the description editor still applies, so a bad draft is one ⌘Z away.
- **How it runs.** The agent runs in an empty temporary directory, not in the repository, with the diff passed as data and tools disabled where the CLI allows it. This keeps repository-level agent configuration from loading (see *Safety*, the strip rule) and means no worktree is needed. Short timeout, cancel button, and the same concurrency cap as reviews.
- **Size.** Large diffs are truncated with a visible notice, and lockfiles, binary files, and generated files are left out.
- **Prompts.** Presets (for example a short imperative subject, conventional commits, and a longer explanation) plus user-defined custom prompts, managed in Settings. The default matches this repository's own convention of a short imperative subject. A preset can be set per repository.
- **Agent, model, and effort choice.** A default agent, model, and effort per task kind (see *Model and effort*), so a user can use a fast, cheap setting for commit messages and a stronger one for reviews. Commit messages default to a low-effort setting.
- **Privacy.** The staged diff goes to the user's agent and, from there, to that agent's provider or gateway. GitCraft sends it nowhere else. A one-time notice names the agent that will receive diffs when the user turns the feature on. Staged changes can contain secrets, so files that look secret (`.env` files, key and certificate files) are excluded by default and the exclusions are shown. The feature has an off switch in Settings, and while it is off the Generate button is not shown and nothing is sent.
- **Identifiers for UI tests.** For example `generate-commit-message` and `commit-message-preset`.

## Review flow

A run returns findings. This section covers everything after that: how the user triages them, steers the agent, and decides where the result goes. The rule throughout: **the user is the reviewer, and the agent is an assistant.** Every comment that leaves GitCraft has been accepted by the user, and the verdict is always theirs.

### Two endings, one pipeline

Whether or not GitHub is connected, the review is the same set of review comments. The user curates the comments, then sends them somewhere. The send step is the only part that depends on a git service.

```
agent findings + user comments -> triage -> (conversation: steer and clarify) -> accepted comments -> ending
                                                                                   ending: copy / export, or post to GitHub
```

### Triage

Triage is fast and keyboard-driven, in the diff view with a comment list beside it.

- **Accept** a suggested comment, **dismiss** it with an optional reason, or **edit** its wording. The user's wording is stored next to the agent's original.
- **Add your own comment** on any line or range. It is a first-class comment and goes through the same endings.
- **Dismissal reasons are steering.** They are saved and passed to later runs on this review (and to follow-up turns), so the agent does not raise the same point again.
- **The reviewer focus map** (see *Findings*) orders files so the user looks at the riskiest first.
- **Suggested keys:** J and K to move between comments, A to accept, D to dismiss, E to edit, C to add a comment, and a key to ask the reviewer about the current comment. Match the app's existing shortcut conventions when implementing.
- **Verdict.** The agent may include a suggested verdict in its summary. It never sets one.

### Review conversation (steering)

Each review has one **review conversation**, a thread between the user and the review agent, with the diff and a read-only worktree behind it. Everything the user pastes or says lives in the thread, and every run and follow-up turn reads it. The Context field described in *Review context* is the thread's first message, not a separate mechanism.

**Three places to steer:**

1. **Before the first run.** The Context field (the expanding text area), plus quick focus toggles such as security, tests, API changes, and scope. Each toggle adds a line to the prompt.
2. **After a run.** The main loop. The user sends a message ("this endpoint is intentionally public", "check how this migration interacts with the cache", a pasted ticket) and the agent takes a **follow-up turn** to answer or revise.
3. **During a run.** The headless modes of these CLIs are mostly one-shot, and no mid-run input has been verified for any of them. So a message sent while a run is active is **queued** and delivered as the next turn when the run ends. A "stop and restart with this" action covers the case where the user sees the agent going the wrong way. Revisit if an agent proves to accept input mid-run.

**What the user can send:**

- Free text and **pasted text**: ticket content, design notes, a teammate's review comments. The composer reuses the expanding text-area pattern from *Context input*, including keeping line breaks on paste.
- **A pointer:** a comment, a file, or a selected range in the diff, so "look at this more carefully" has a target.
- **Standing instructions:** durable rules such as "don't flag formatting" or "this repo targets Swift 6". They are saved with the review and can be promoted to a per-repository list that applies to every future review there, so the user does not repeat them.
- **Dismissal reasons** (see *Triage*).

**What the agent sends back:**

- **Answers,** shown in the thread.
- **Proposed changes to its own comments:** revise (new text or severity), add, or withdraw. Each appears as a suggestion the user accepts or rejects. A chat message never silently changes the comment list. The user's own comments and edited wording are never changed by the agent.

**Mechanics:**

- **Session continuity.** Where a CLI can resume a session, follow-up turns resume it, which keeps context cheap. The definition's `resume` capability records this, and the resume command for each agent must be verified against its documentation. Where an agent cannot resume, GitCraft replays the diff, the standing instructions, the thread so far, and the current comments in a fresh run. That costs more but works for any agent.
- **Worktree.** The throwaway read-only worktree is kept while the conversation is open and recreated at the reviewed commit if it was cleaned up. All of the safety rules for runs still apply, including stripping agent configuration from the worktree.
- **Untrusted text.** Pasted content is delimited as data in every prompt, even when the user pasted it themselves, because tickets and comments can carry prompt injection.
- **Cost.** Every follow-up is a run against the user's subscription or gateway. The thread shows running usage where the agent reports it, and follow-ups count toward the concurrency cap.
- **Storage.** The conversation, standing instructions, and proposals are stored with the review under `.git/gitcraft/` and never leave the machine unless the user exports them. Per-repository standing instructions are stored there too and are not committed.

### Ending one: copy and export (no connection needed)

For users without GitHub, or whose review lives elsewhere:

- **Copy as Markdown:** accepted comments, one or all, with file and line references, for pasting into any PR system, chat message, or ticket.
- **Copy as prompt:** accepted comments formatted as instructions for the author's coding agent (file, line, problem, suggestion), ready to paste. This is the equivalent of posting a review when the author is an agent.
- **Open at location:** jump from a comment to the file and line in the user's editor.
- **Suggested patches** are shown as text in the comment. Nothing applies them automatically. Whether a click may apply one as an ordinary working-tree change is an open question below.
- **State:** the branch moves to *Changes requested* locally and returns to *Needs review* when new commits arrive.

### Ending two: post to GitHub (when connected)

Available when GitHub is connected and the branch has a change request. It uses the `GitHost` interface, and nothing about it changes the local flow.

- **A pending review, not instant comments.** Accepted comments become a **pending review** with inline comments. Nothing is public until the user submits it and chooses comment, request changes, or approve. Posting appears under the user's name and is outward-facing, so it is always an explicit step with a preview, and the agent never posts anything itself.
- **Diff positions.** GitHub accepts inline comments only on lines inside the diff. Comments about unchanged code go into the review body or become file-level comments, and the preview shows which.
- **Head check.** Before posting, confirm the change request's head is still the commit that was reviewed. If it moved, offer to re-map comments or re-review first, so comments do not land on the wrong lines.
- **Duplicates.** Skip comments that repeat an existing thread, and show which were skipped.
- **Disclosure.** An optional "AI-assisted" label on posted comments, as a setting. Some teams want it and some do not. The default is a decision for the user, listed under open questions.
- **Round trip.** After posting, pull in replies and resolved status. When the author pushes new commits, run an incremental re-review. Comments GitHub marks outdated become `stale` locally. Local state stays authoritative when the two disagree.

### After either ending

When the branch gains new commits, the next review covers only the incremental diff. Comments the new commits resolved are marked `fixed`, and comments that can no longer be mapped are marked `stale`, never dropped.

## UX

### Where review lives

Review lives **in place, in a new Review tab in the bottom pane.** The bottom pane already has a tab strip (the Commit and Changes tabs in `BottomPaneBar`, `Inspector/CommitInspectorView.swift`), a draggable divider, collapse, and a maximize toggle, all provided by `PersistentVSplit`. A third tab reuses all of that and keeps the graph visible above.

- **The tab stays bound to its review.** Selecting other commits in the graph keeps changing the Commit and Changes tabs as usual, but the Review tab keeps showing the review that was opened, much as compare mode keeps its state until closed. The user can browse the graph while reviewing.
- **Opening a review expands the pane.** Review needs more room than a commit view, so opening it maximizes the bottom pane (the existing maximize mode, as clicking Working Changes already expands it). The user can drag it back down to see the graph.
- **Several reviews, one tab.** A switcher at the left of the tab's header lists the reviews in this repository with their status, past ones included (see *Past reviews*). With nothing selected, the tab shows the **reviews list** (the multi-branch board in its simplest form), so the board is the tab's landing view rather than a separate place.
- **When the tab appears and goes away.** Before the first review in a repository the tab strip is unchanged. Starting a review (from the sheet below) creates it and shows the tab, and cancelling the sheet creates nothing. **From then on the tab stays until the user closes it.** It does not disappear when reviews finish, when branches are merged or deleted, or when the app restarts, so users can come back to past reviews. The Review tab has a close button, unlike Commit and Changes. Closing it only hides the tab: no review is deleted. It comes back when the user starts a review or chooses **Show Reviews** from the menu bar. Whether the tab is open is remembered per repository.

### Entry points

The **toolbar button** is reserved for the *Review Conductor* (see below), which is a later phase. The first versions have no toolbar button, but they are built so the Conductor can be added without rework (see *Designing the first phases for the Conductor*).

1. **Graph context menu.** Right-clicking a commit row that carries a branch head adds `Review 'feature-x'…`. The graph menu is built per commit row (`menuNeedsUpdate` in `Graph/CommitTableView.swift`), and a row can carry several branches, so when there is more than one head the entries go in a submenu, the same pattern the menu already uses for "Remove Worktree…". Remote-tracking branches (`origin/feature-x`) are included, since reviewing someone else's fetched work is a main use. Tags are not.
2. **Sidebar branch rows.** The same entry on local and remote branches in the sidebar's context menu. If the sidebar supports multi-selecting branches, `Review N Branches…` queues them with a shared context and agent.
3. **A menu bar command** (in `App/RepositoryCommands.swift`) for the selected branch, for discoverability and a keyboard shortcut. In the current code ⌘R, ⌘B, ⌘G-family, and most ⇧⌘ letters are already taken. ⇧⌘R does not appear in the app's shortcut definitions and is the candidate, to be re-checked when implementing, including shortcuts defined in menus rather than `.keyboardShortcut`.

A refinement for later: make the branch chip itself right-clickable, so a specific chip on a multi-branch row can be targeted directly.

### Starting a review

Choosing "Review…" never starts an agent immediately, because a run uses the user's subscription or gateway. It opens a **sheet**, like the app's other operations, built from the existing sheet components (`Sheets/`, for example the field label and input box helpers used by the squash sheet). Starting from the sheet creates the review and opens the Review tab. Cancelling creates nothing.

The sheet contains:

- **Branch and base.** The base is picked automatically (the upstream, else the default branch) and can be changed from a picker. Show the merge-base and the commit count.
- **Diff size,** for example "12 files, +340 −90", with a warning when it is very large.
- **Agent and profile,** with its status from discovery. A signed-out or missing agent shows the fix (the sign-in instructions, or a link to the Agents pane) right there, so a run never fails because setup was skipped. The start button stays disabled until the chosen agent is ready.
- **Model and effort,** with a depth shortcut (Quick, Standard, Thorough). See *Model and effort*. The defaults come from Settings and the last choice for this repository, so most reviews need no changes here.
- **Context field and the focus toggles.** The field is shown at a larger size directly in the sheet, without its expand button, so the sheet never opens a second sheet. In the Review tab's conversation composer the expand button works as described in *Context input*, since no sheet is open there.
- A one-line note that the review runs in a separate worktree and does not touch the working copy or the checked-out branch.
- **Start Review.** Holding ⌥ while choosing the menu entry, or a setting, skips the sheet and starts immediately with the last-used settings.

First use with no agent configured: the sheet leads with "Set up an agent" and opens the Agents pane.

### The Review tab

The tab has three areas, all inside the maximized bottom pane:

```
┌ header: [feature-x ▾]  base main · 12 files +340 -90 · ● Reviewing…  [Start/Re-review] ┐
├ files (riskiest first) ┬ diff with comment annotations ┬ comments and conversation ────┤
│ ● auth/token.swift  ⚠  │                               │ ⚠ 2 high · 3 suggested         │
│ ○ db/migrate.sql    ⚠  │  (the existing diff view)     │ ──────────────────────────── │
│ ○ tests/...            │                               │ comment cards: accept /        │
│                        │                               │ dismiss / edit / ask           │
│ [All changes | By commit]                              │ ──────────────────────────── │
│                        │                               │ conversation + composer        │
└────────────────────────┴───────────────────────────────┴──────────────────────────────┘
```

- **Files** are ordered by the reviewer focus map. A toggle switches between the whole diff (merge base to head) and per-commit views.
- **The diff** reuses the existing diff table, with changes described in *Diff view changes* below.
- **Comments and conversation** share the right column: the comment list on top and the conversation below it with its composer (the expanding text area from *Context input*).
- **Footer or header actions** for the endings: Copy as Markdown, Copy as prompt, and Post to GitHub when connected (see *Review flow*).
- Narrow windows: the right column collapses to a drawer.

### Past reviews

Reviews are records the user can come back to, for example to see what was flagged on a branch last month, why a comment was dismissed, or what an agent said in the conversation.

- **States.** A review is *active* (open work: running, needs triage, changes requested) or *archived* (finished). A review is archived when the user archives it, or automatically when its branch is merged (the head is reachable from the base) or deleted. Nothing is deleted automatically.
- **The reviews list** shows active reviews first and has an *Active* / *All* filter and a search over branch names, comment text, and conversation text. Each row shows the branch, base, when it was last reviewed, the agent used, and counts of comments by status.
- **Reading an archived review.** It opens read-only with its comments, their final status (accepted, dismissed with reason, posted, fixed), the conversation, and the diff as it was reviewed. The endings still work on it, so the user can copy it as Markdown again or copy accepted comments as a prompt.
- **Reopening.** A **Reopen** action makes an archived review active again, for follow-up questions or a new run. If the branch has since moved on, the next review is incremental from the last reviewed commit.
- **The diff of a past review must not depend on the branch still existing.** After a merge or branch deletion the reviewed commits can become unreachable and be removed by Git's garbage collection, which would leave comments with no code to point at. So each review stores a compressed **snapshot of the diff it reviewed** for every reviewed head, and archived reviews render from that. A hidden ref that pins the reviewed commits is an alternative (see the open questions).
- **Deleting.** Deleting a review is explicit and asks for confirmation, because it removes comments and conversation that cannot be recreated. Closing the tab never deletes anything.
- **Size.** Snapshots and conversations take disk space. Show per-review size in the list, and offer an optional retention setting, off by default, to delete archived reviews after a chosen time.

### Diff view changes

The current diff view (`Inspector/DiffTableView.swift`) was checked for review use. It is an `NSTableView` over the core's `DiffRow` list (kinds `header`, `hunk`, `addition`, `deletion`, `context`, with old and new line numbers). Rows have a fixed height by kind, a single cell type with one layout for file headers and one for code lines, selection highlighting turned off, no hover or click handling, and no per-row file path (only header rows carry the file name). It is used in one place today (`Inspector/InspectorView.swift`).

So inline comment cards are **possible but not a drop-in change**. It needs:

- A Swift-side item type (a diff line, or a comment card) in place of the plain row list, so cards sit between lines. Existing callers pass no comments and see no change.
- Variable row heights for cards (the table's height callback already exists), measured against the table's width and recomputed when the width changes or a comment is edited.
- A second cell type for comment cards, with the same horizontal-scroll behavior as the code cells.
- Mouse handling on the gutter, to add a comment on a line and to select a marker.
- A mapping from each row to its file path and new-side line number, derived by scanning back to the nearest `header` row, because the anchoring in *Findings* needs a path and a line.

So it is built in two stages:

1. **First release of review (phase 2): gutter markers and a side column.** A small marker in the gutter of any line that has a comment, comments listed in the right column, clicking a marker selects its comment, and clicking a comment scrolls the diff to its line (scrolling to a row is straightforward in the table). Adding your own comment starts from a gutter click or a menu item on the selected line. This needs only the row-to-file mapping, a marker in the gutter, and click handling, and leaves row heights alone.
2. **Later: inline cards** between the lines, with the variable-height rows and second cell type above, once the first stage is in use and the comment UI has settled.

### Background status

Reviews keep running when the user leaves the tab or selects other commits.

- **Badges** on branch rows in the sidebar and branch chips in the graph: a spinner while running, a count when comments are waiting, a check when done.
- The Review tab label shows a dot or count when something needs attention.
- A macOS notification fires when a run finishes while GitCraft is not frontmost.

### Multiple branches

Multi-select in the sidebar leads to one shared start form (agent, context, focus) and creates a review per branch, with the reviews list as the landing view. The concurrency cap decides how many run at once, and the rest wait in the queue with visible status.

### UI testing

Elements get accessibility identifiers following the existing convention (for example `review-tab`, `review-start`, `review-context`, `review-comment-accept`). UI tests for this run only on macOS and under the `run-ui-tests` label, so they must not be claimed as passing from a Linux session.

## Review Conductor

A later phase adds a **toolbar button that opens the Review Conductor**: a control-room view across all reviews and agent runs. It is the zoomed-out counterpart of the Review tab. The tab is where one review is read and triaged. The Conductor is where the user watches many reviews at once, starts and stops them, and decides which to open next.

### What it shows

- **A board of reviews grouped by lifecycle state:** Needs review, Reviewing, Findings to triage, Changes requested, Ready, and a collapsed Archived group. States are set by the app and the user's actions, so cards are not dragged between columns.
- **A card per review:** branch and base, who authored the commits, diff size, the agent with its model and effort, status with elapsed time, a one-line **current activity** while running (for example "Reading auth/token.swift"), comment counts by status, usage where the agent reports it, and a warning icon if the branch overlaps another branch (see below).
- **The queue:** the concurrency cap as a control, queued runs in order with reorder, cancel, and retry, and a pause-all switch.
- **Live activity:** selecting a card shows a readable stream of what its run is doing, with the raw output collapsed beneath it. This is a monitor, not a terminal.
- **Steering from the board:** a quick reply on a card queues a message for that review's conversation (see *Review conversation*) without opening it.
- **Batch actions:** "Review all branches without a review", with filters such as branches ahead of the base or recently updated, and multi-select into the shared start sheet.
- **Conflict radar:** pairwise overlap between the active branches using `git merge-tree`, so the user can order merges before reviewing.
- **Totals:** how many reviews need attention, and usage across today's runs where it is reported. No cost figure unless the agent reports one.
- **Open a review:** selecting a card's open action shows that review in the Review tab.

### Where it appears

The button sits in the toolbar's centre cluster (`ToolbarActionsView`) and shows a badge with the number of reviews needing attention. Where the view renders is undecided (see the open questions). The leading option is its own window, so it can sit on a second display while the user works in the main window. Rendering in place of the graph, as compare mode does, is the alternative.

### Designing the first phases for the Conductor

The Conductor is built later, but the earlier phases make choices that decide whether it is cheap or a rewrite. These are requirements on phases 1 to 3:

1. **State lives in the core, not in views.** Reviews, runs, and queue state are owned by the Rust core and exposed through an observable store in the app. The Review tab is one consumer of it. The Conductor, badges, and notifications are others.
2. **Cheap summaries.** The core exposes a summary query for reviews (id, branch, base, state, comment counts by status, agent, model, effort, timestamps, usage, last activity) that does not load comments, conversations, or diff snapshots. The reviews list in phase 3 uses it, and so does the Conductor.
3. **A real queue from the start.** The supervisor has a queue with positions, a concurrency cap, cancel, and retry from the first release, even if the first UI shows little of it.
4. **Lifecycle in the core.** The review states and the rules for moving between them are defined in Rust. The UI only displays them.
5. **Run events carry activity and usage.** Run events are task-agnostic (see *UniFFI interface*) and include a short "current activity" line and usage fields where the agent reports them. Adapters fill these in from phase 1, so the Conductor does not need new adapter work.
6. **Run records are complete from day one:** model, effort, agent, profile, start and end times, status, and usage are stored with every run, so totals never need a backfill.
7. **Operations take lists.** The interface for starting, cancelling, and messaging accepts several reviews at once, even if the first screens use one at a time.
8. **Attention is computed once.** The "needs attention" count behind tab dots, sidebar badges, and notifications comes from one place that the toolbar badge can reuse later.
9. **Scope across repositories is open.** GitCraft can have several repositories open (`WorkspaceState`), and review data is stored per repository. If the Conductor spans repositories, it needs a small app-level index of repositories that have reviews. Phase 1 keeps storage per repository and adds no index. The summary query is per repository so an index can be added on top later.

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

Pasted ticket text, PR descriptions, and commit messages are untrusted input and can contain prompt injection. They are placed in clearly delimited sections of the prompt, labeled as data, and the same applies to everything the user pastes into the review conversation. Reviewer runs stay read-only with no tokens, so injected text cannot cause a write or a credential leak.

### Intent

The reviewer works out intent from the context bundle: commit messages, branch name, notes, and any ticket text. If the user wrote a task or prompt in the Context field, that explicit intent takes priority over the inferred one. The intent-vs-diff pass reports what intent it used, so the user can see and correct a wrong inference.

## Findings

A finding is one kind of **review comment**. User-written comments share the same record (`origin = human`), and everything below about anchoring and status applies to both. See *Review flow* for what happens to comments after a run.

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
  origin:        agent | human     // a user-written comment has no run_id or confidence
  status:        suggested | accepted | dismissed | posted | resolved | fixed | stale
  edited_body:   Option<string>    // the user's wording, kept next to the agent's original
  dismissal_reason: Option<string> // sent back to the agent as steering
  confidence:    Option<f32>
}
```

- **Anchoring.** Findings are pinned to `commit_oid` and a line range. When the branch gains commits or is rebased, the core re-maps each finding through the diff between the two heads. A finding that cannot be mapped becomes `stale` and is shown as such, never silently dropped.
- **Noise control.** Reviewer prompts ask for few, high-confidence findings. Dismissal is one keystroke. Dismissal and acceptance are recorded per agent and category so users can see which reviewers earn their cost.
- **Intent vs. diff.** A dedicated reviewer pass compares the intent (see *Review context*) with the diff and reports scope creep or missing pieces as findings in the `scope` category. It works on inferred intent when no task was recorded. This is the first review type to ship because existing tools do not cover it.
- **Reviewer focus map.** Files are ordered by where a human should look first (new public APIs, auth, migrations, deleted tests, dependency changes). This is computed locally from the diff, without an agent.

## Storage

Review state lives under `.git/gitcraft/` in the repository: reviews, runs, comments, the review conversation, standing instructions, and event logs, in a format chosen during phase 2 (SQLite or JSON files). Rules:

- Never committed, and never contains credentials.
- **Snapshots of reviewed diffs** are stored with each review (compressed), so past reviews can be read after the branch is merged, deleted, or garbage collected.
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

### Layers

There are two stacks, the Rust core and the Swift app, joined by the UniFFI interface. Each layer calls only the layers beneath it.

```
┌───────────────────────────────────────────────────────────────────────┐
│ 8  UI                                                                 │
│    Agents pane · Generate button · Review tab · Conductor · menus     │
├───────────────────────────────────────────────────────────────────────┤
│ 7  App state (Swift)                                                  │
│    AgentModel (app-level) · RepoTab+CommitMessage · review store      │
├───────────────────────────────────────────────────────────────────────┤
│ 6  Platform services (Swift)                                          │
│    Keychain · agents.json · UserDefaults · notifications              │
╞═══════════════════════════ UniFFI (UDL) ══════════════════════════════╡
│ 5  Git host (GitHub)            phase 6    ← only posts/syncs reviews │
├───────────────────────────────────────────────────────────────────────┤
│ 4  Review domain                phase 2+                              │
│    reviews · comments · conversation · lifecycle · storage · summaries│
├───────────────────────────────────────────────────────────────────────┤
│ 3  Tasks                                                              │
│    commit_message (phase 1) · review (phase 2)                        │
├──────────────────────────────┬────────────────────────────────────────┤
│ 2  Agent runtime             │ 1  Git layer (exists today)            │
│    adapters · discovery ·    │    RepoSession · graph · diff · ops ·  │
│    status · supervisor ·     │    worktrees · watcher                 │
│    runner · env              │                                        │
├──────────────────────────────┴────────────────────────────────────────┤
│ 0  Foundation: process helpers (git_cli), validation, errors, paths   │
└───────────────────────────────────────────────────────────────────────┘
```

| Layer | Owns | Depends on | Must not know about |
|---|---|---|---|
| **0 Foundation** | Spawning and timeouts for processes, input validation, the error type, the shared `PATH` helper | Standard library | Everything above |
| **1 Git** | Repository access: history, diffs, branches, worktrees, status, file watching | 0 | Agents, reviews, hosts |
| **2 Agent runtime** | Finding agent CLIs, checking sign-in, building the child environment, the queue, process groups, timeouts, the event log, per-agent adapters | 0 | Repositories, tasks, UI |
| **3 Tasks** | What a run is for: how to build its input, its prompt and output schema, how to parse its result | 1 (to read the repository), 2 (to run it) | UI, storage, hosts |
| **4 Review domain** | Reviews, comments, the conversation, lifecycle rules, diff snapshots, summary queries | 3, and 1 (worktrees, diff snapshots) | Any specific agent, any specific host |
| **5 Git host** | Posting and syncing comments with GitHub | The data types of 4 | Agents, tasks |
| **6 Platform services** | Keychain secrets, the settings file, preferences, macOS notifications | The operating system only | Core internals |
| **7 App state** | Observable state, polling the core for run events, wiring user actions to calls | 6, the UniFFI interface | Process details, adapters |
| **8 UI** | Views and menus | 7 | The core directly |

**Rules that follow from this:**

- **The agent runtime is repository-free.** It knows nothing about Git or repositories, only "run this agent with this request". That is why runs survive switching tabs and why the Conductor can list every run from one place.
- **Tasks are the only place repositories and agents meet.** Task code reads staged or branch changes from layer 1, builds a run request, hands it to layer 2, and parses the result.
- **Agents never reach the host layer.** Posting to GitHub happens in layer 5, driven by the user. This is how "the agent never posts anything" is enforced by structure and not only by policy.
- **Secrets cross the boundary in one direction.** Swift (layer 6) reads them from the Keychain and passes them in each request. The core uses them for one run and never stores them.
- **Swift never runs git or agents itself.** Everything goes through the core, as `AGENTS.md` requires.
- **Only layers 6 to 8 need macOS.** Layers 0 to 5 are Rust and testable on Linux, with fake agent scripts standing in for layer 2's real agents.

**Example, pressing Generate for a commit message:** the button (8) calls `RepoTab.generateCommitMessage()` (7), which reads the selected profile from `AgentModel` and its secrets from the Keychain (6). The core builds the filtered staged patch (1), the task layer turns it into a run request (3), and the supervisor queues and runs it in its own process group (2). Swift polls the event log (7) until the run ends, the task layer parses the result into a summary and description (3), and the composer fields are filled after asking about existing text (8).

**How later phases add layers:**

- **Phase 2** adds layer 4 and the `review` task in layer 3. Layers 1 and 2 are reused unchanged, and run worktrees reuse existing layer 1 code.
- **Phase 4 (Conductor)** is a new view in layer 8 over layer 4's summary queries and layer 2's run list, which is why earlier phases carry the Conductor requirements.
- **Phase 6 (GitHub)** adds layer 5. Nothing below it changes.

### Rust core (`rust-core/`)

New modules, alongside the existing `ops/` and `graph/`:

```
src/agents/    mod.rs, definition.rs, discovery.rs, profiles.rs, supervisor.rs (spawn, limits, cancel), adapter/*.rs
src/agents/tasks/  review.rs, commit_message.rs (input building, prompts, output parsing)
src/review/    mod.rs, model.rs (review, finding), store.rs, anchor.rs (finding re-mapping), focus.rs
src/host/      mod.rs (trait, models, registry), github.rs
```

- The supervisor spawns processes through a wrapper modeled on `git_cli.rs` (timeouts, output limits, clean cancellation, no zombie children).
- Worktree creation and removal reuse `ops/worktrees.rs`.
- Merge, squash, and rebase for local merges reuse the existing operations.

### UniFFI interface

- New dictionaries and enums for `AgentDefinition`, `AgentStatus`, `AgentTask`, `AgentRun`, `RunEvent`, `Review`, `ReviewComment`, `ConversationMessage`, `StandingInstruction`, and the host models, in `gitcraft_core.udl`. Agent status and run events are task-agnostic, so the commit composer and the review board share them. A `ReviewSummary` record and a summary query serve lists and the Conductor without loading full reviews.
- A **callback interface** for run events, so Swift receives output and status changes without polling. This should be reconciled with however the existing file watcher currently reports changes to Swift, so there is one pattern for push-style updates.
- A callback interface for credential lookup, so the core can request a token without storing one.
- Regenerate bindings with `make bindings`. Never edit `Sources/Generated/`.

### macOS app (`macos-app/Sources/`)

- Commit composer: the Generate button and preset menu in the existing commit fields, reusing the commit draft state.
- A new `Review/` feature folder: the Review tab (reviews list, draft form, files, comments, conversation) and its state. The tab is added to the bottom pane's tab strip (`BottomPaneBar` and the `CommitPaneTab` enum), and the entry points are added to the graph and sidebar context menus and the menu bar commands.
- Review comments appear as annotations in the existing diff view, with accept, dismiss, edit, add-comment, and ask-the-reviewer actions, and a conversation panel beneath the comment list (see *Review flow*).
- The Context field described in *Review context* reuses the expanding-editor pattern from the commit description (`ExpandedDescriptionSheet`, generalized with a title parameter) but not its line-joining inline editor.
- State follows the existing `RepoTab` pattern, with review state in its own extension file.
- The **Agents** settings pane goes under `Settings/` (see *Agent accounts in Settings*). Keychain access and GitHub login UI live in the Swift layer, and embedded-terminal sign-in does too if it is built later. The Rust core runs the status and test commands and reports the results through the UDL.

## Phases

Each phase should ship and be useful on its own.

1. **Agent foundation and AI commit messages.** Built to the Conductor requirements (see *Designing the first phases for the Conductor*), in particular the queue, run records, and activity and usage fields. Agent definitions with presets for Claude Code and Codex, discovery (known locations plus the login shell, custom path), version and status checks, the Agents settings pane at the Tower baseline (state, how-to-sign-in instructions, Re-check, Test agent, API key and gateway profiles in the Keychain), the supervisor, and the first adapters. Commit message generation is the first consumer: the Generate button, presets and custom prompts, the off switch, and the privacy notice. No review UI yet. This phase is the smallest useful thing that proves discovery, status, supervision, and parsing end to end.
2. **Single-branch AI review.** Pick a branch and a base (graph or sidebar context menu, or the menu bar command) and get a review in the new Review tab, with no connection or ticket needed. Worktree per run with agent config stripped, schema-in-prompt findings (or native schema output where the agent supports it), annotations in the diff view, the inferred context bundle (diff, commit messages, branch name, conventions), the Context text area for pasted ticket text, links, and notes, the intent-vs-diff check, and local storage. Comments show as gutter markers and a side column, not inline cards (see *Diff view changes*). The first slice of the review flow: triage (accept, dismiss with reason, edit, add your own comments), a review conversation with post-run follow-up turns and agent proposals, Copy as Markdown, and Copy as prompt. No GitHub.
3. **Multi-branch reviews.** Built to the Conductor requirements (see *Designing the first phases for the Conductor*). Sidebar multi-select, the reviews list as the tab's landing view, background badges and notifications, review queue with concurrency cap, cost estimates, cancel and retry, the reviewer focus map, and cross-branch conflict warnings using `git merge-tree`.
4. **Review Conductor.** The toolbar button and the Conductor view (see *Review Conductor*): the board, queue controls, live activity, steering from the board, batch review, the conflict radar, and totals. It reads the state and summary queries built in earlier phases.
5. **Incremental re-review, steering, and inline cards.** Inline comment cards in the diff (see *Diff view changes*). Re-review only what changed since the last reviewed commit, with comment re-mapping across new commits and rebases. Steering gets fuller here: queued messages while a run is active, stop and restart with a new message, session resume where agents support it, and standing instructions promoted to a per-repository list.
6. **GitHub.** The `GitHost` interface and GitHub implementation, login flows, post accepted comments as a pending review, pull in existing threads and replies, check status, and open a change request. Also: ticket-link detection in PR text and fetching linked GitHub issues as review context.
7. **Polish.** In-app sign-in for agents whose terms allow it (see *In-app sign-in*), the local MCP `report_finding` server, reviewer scorecards, commit message generation for amend and squash, and more adapters.

The `GitHost` interface and contract tests are defined in phase 2's design work, even though the implementation lands in phase 6, so nothing in the pipeline hard-codes GitHub.

## Testing

- Rust integration tests (`rust-core/tests/`, runs on Linux) cover discovery against a fake `PATH` and fake CLIs, status parsing, the supervisor with a fake agent script, commit message input building and output parsing, the adapters with recorded output, finding anchoring across rebases, storage, and the host contract suite against a mock server.
- Follow-up turns are tested with a fake agent: queued messages, resume versus replay, proposals accepted and rejected, and dismissal reasons reaching the next run.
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
| Scope creep into a second product | Each phase must stand alone. Later phases are separately decidable |
| A CLI changes its login or status commands | Per-agent auth commands in the definition, "can't tell" state, Test agent as the fallback check |
| Browser sign-in finishes but GitCraft never sees it, or can't redirect (remote sessions) | Timeout, Copy link, Paste code, "Signed in, not confirmed" state, Show terminal last resort |
| Reviewing an untrusted branch runs its agent hooks, MCP servers, or env files | Strip agent config from the review worktree, pass guidance as data, user-level config only |
| Provider terms restrict third-party sign-in (Claude) | Discover and use the user's existing sign-in, no GitCraft-initiated claude.ai login, API key and gateway profiles |
| Staged diffs sent to a provider contain secrets | Secret-looking files excluded by default and shown, one-time notice naming the agent, off switch, empty-directory run |
| Chat silently changes the user's review | Agent edits arrive as proposals the user accepts. The user's own comments and wording are never changed by the agent |
| Pasted text in the conversation carries prompt injection | Delimited as data in every prompt, read-only runs, no tokens |
| A comment posted to GitHub is wrong, misplaced, or posted by mistake | Pending review with a preview, explicit submit, head check before posting, the agent never posts |
| Credential leakage | Keychain only, never persisted in Rust, excluded from agent environments, secret scanning |
| Findings drift after rebases | Anchoring with explicit `stale` state, never silent loss |
| A review agent writes to the repo despite read-only flags | Read-only flags required, throwaway detached worktree, post-run check that nothing changed |

## Open questions

1. Whether a suggested patch can be applied with one click as an ordinary working-tree change that the user reviews and commits. It would keep agents read-only, since GitCraft and not an agent applies it, but it is a form of code writing the user may not want in a review tool. Default to no.
2. Findings storage format: SQLite or JSON files. Decide in phase 2 based on query needs for the board.
3. How much surrounding-code context GitCraft assembles itself versus leaving to the agent to explore in the worktree. Start minimal and measure finding quality.
4. Whether to support fetching from non-GitHub trackers (Jira, Linear) later, and if so through what credential model, given that GitCraft does not collect third-party credentials today.
5. Whether the Context field stays one free-form text area or grows into several labeled items (for example "Ticket", "Design notes") that can be toggled on and off per run. Start with one field.
6. Which agent gets the first adapter. Claude Code and Codex are the plan for the first release, matching Tower, and Gemini CLI waits on a verified read-only mode.
7. Whether any of the three agents is reachable over ACP through a maintained wrapper, and if so which protocol version (v1 or v2) to target. Until then, the primary adapters use each CLI's documented headless interface.
8. Whether Anthropic's terms allow GitCraft to start `claude auth login` on the user's behalf. Confirm before building that button for Claude Code.
9. A verified read-only configuration for Gemini CLI, and whether Codex's `codex review` supports structured output.
10. Whether any of the three agents accepts input mid-run, and each agent's resume command. The review conversation is designed to work without either, so this only improves it.
11. Whether per-repository standing instructions can be shared with a team (for example through a committed file), and if so where it lives. For now they are local and never committed.
12. How the model picker learns available models: Codex's `codex debug models` is marked experimental and its schema is undocumented, and the app-server `model/list` is only described in a summary. Presets plus a custom field work without either, so this is an enhancement. Also unverified: whether Codex's `-c model_reasoning_effort=…` works on `codex exec`, and whether Claude's `--model` accepts the `[1m]` suffix.
13. Gemini CLI's own docs say it was replaced by a different CLI for unpaid-tier and Google One users in June 2026, and that it is not optimized for newer Gemini models. Check this before investing in a Gemini adapter, and re-verify its model and thinking settings against the current docs.
14. Whether to also pin reviewed commits with a hidden ref (for example under `refs/gitcraft/`) so they survive garbage collection and incremental re-review works after a branch is deleted, or to rely on the stored diff snapshot alone. A ref is a visible change inside the repository, while a snapshot is not. This design starts with snapshots.
15. What retention default and limits to use for archived reviews, if any.
16. Where the Review Conductor renders (its own window, as leaned toward, or in place of the graph) and whether it spans all open repositories or only the current one. Spanning repositories needs the app-level index described in *Designing the first phases for the Conductor*.
17. Whether posted comments carry an "AI-assisted" label by default, off by default, or ask each time.
18. How findings should be shared with teammates who do not use GitCraft, beyond Markdown export.
