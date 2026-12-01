# Agent features: open items

Everything the agent pull requests and specs left open, kept in one place so it can be picked up later. Collected on 2026-12-01 from the merged pull requests #83 to #101 and from `agent-phase1-spec.md` and `agent-phase2-spec.md`, at `feature/agent-review` commit `1b4e5f7`. #102 is separate work and is not covered.

**How to keep it.** When a pull request fixes or settles an item, delete its row in that pull request. When one defers something new, add a row here.

**Checked** says how sure the row is: **yes** means it was confirmed in the code on 2026-12-01, **no** means it is carried over from the pull request or spec as written and may be out of date.

## 1. Correctness

| ID | Item | From | Checked |
|---|---|---|---|
| C1 | Creating a review confirms the head and base commits but not the merge base shown in the sheet. Deepening a shallow clone can change the diff and skip a newly needed size confirmation. Unresolved review thread. | #99 | yes |
| C2 | A reply saved as queued by the core (a run was on record) is shown in the thread but is not given to the reviewer if a later reply on the comment is asked about first. The app now queues its own replies, so this needs another GitCraft or a stranded run. | P9a | no |
| C3 | At most 500 earlier comments can be reported on in one run. | #96 | yes |
| C4 | A collapsed or same-commit comment's placement can fall back to an old place. | #96 | no |
| C6 | A run missing from its record leaves its worktree to the leftover list. | #97 | no |
| C7 | If recording a failed preparation also fails, the run stays running until the app quits. | #97 | no |
| C8 | One unreadable review stops the leftover-worktree list from loading. | #97 | no |
| C9 | A worktree can briefly be listed as left over while its run is saved, and the notice can flash as a run ends. | #97, #98, #101 | no |
| C10 | A second running copy of the app shows a change only when its Review tab is next selected, and keeps showing an earlier failure after the other copy's later run ended. | #101 | no |
| C11 | A comment written by a person would be labelled "Reviewer". The app cannot create one yet. | #101 | no |
| C12 | A lone carriage return in a quoted reply or explanation is not split into quoted lines in *Copy as Prompt*. | P9a | no |

## 2. Review screens

| ID | Item | From | Checked |
|---|---|---|---|
| U1 | An agent that is installed but fails its version check or has a bad profile is described as "can't tell if signed in" instead of showing the real problem. | #99 (Copilot) | yes |
| U2 | A remembered base with no changes or no shared history is still preselected. | #99 | yes |
| U3 | With AI features off, the Request Review sheet has no button to open Settings. | #99 | yes |
| U4 | The base list cannot be chosen from with the keyboard. | #99 | yes |
| U5 | A base can be remembered under a worktree's path if chosen before the worktree list loads. | #99 | no |
| U6 | The existing-review check matches a branch by name, not by local or remote, and two reviews of one branch look the same in the switcher. | #99, #100 | no |
| U7 | The privacy notice is shown once, not once per agent. Needs a decision. | #99 | no |
| U8 | Option-click to skip the sheet was never built. | #99 | yes |
| U9 | Once there are comments, a file without any cannot be opened, while the header still counts it. | #101 | no |
| U10 | The file tree is in folder order, not the focus-map order. | #101 | no |
| U11 | A file whose changes are left out shows as modified, even if new. | #101 | no |
| U12 | Opened cards, folder state, and scroll position reset after switching bottom tabs. | #100, #101 | no |
| U13 | The Commit/Changes choice carries over instead of resetting to Changes. | #100 | no |
| U14 | The tab keeps spinning if the review list cannot be read. | #100 | no |
| U15 | Delete Review stays enabled during a run and is then refused. | #101 | no |
| U17 | Delete Review has no accessibility identifier of its own. | #100 | no |
| U18 | The Test agent result stays on screen after the path or profile changes. | Phase 1 | no |
| U19 | A generated commit message clears the description's undo history, unlike the phase 1 spec. | #88 | no |
| U20 | A resolved or reopened comment's card and counts change only once the whole review is read again, which is slow on a large one (see F1). | P8 | no |
| U21 | A card opened by hand may show for one frame as resolved and still open before it collapses. | P8 | no |
| U22 | The header shifts while *Copy as Prompt* reads *Copied*. | P8 | no |
| U23 | A reply box loses the keyboard, keeping its text, when the diff is laid out again: a refresh that changes the file, or lines opened. | P9a | no |
| U24 | Why a reply failed is forgotten when the app quits. | P9a | no |
| U25 | A reply under way shows only on its card, so it is out of sight on another file. The quit question calls it a review. | P9a | no |
| U26 | *Not answered* and **Ask again** can show for a frame after **Comment**, before the run is set. | P9a | no |
| U27 | A decided proposal is not remembered on the card: a rejected one leaves no trace. | P9b | no |
| U28 | Queued replies are lost at quit and become *Not answered*. | P9b | no |
| U29 | Accept or Reject on a proposal collapses a resolved card the person had opened. | P9b | no |
| U30 | The person resolving a comment and then accepting its withdrawal changes it to *Resolved by reviewer*. A pending proposal has no sign on a collapsed card. | P9b | no |
| U31 | *Sent when the reviewer is free.* shows under every open card while a run goes, with nothing typed. | P9b | no |
| U32 | A review run that could not be ended makes each queued reply fail in turn with the raw error, about a different run. | P9b | no |
| U33 | The header holds up to five buttons in a narrow window. | P9c | no |
| U34 | Finishing a review adds a decision each time and never removes one: the history of decisions is kept, only the latest shows. | P9c | no |
| U35 | The decision line and the status chip can say different things once the branch has new commits or a later run failed: the line still names the earlier decision. | P9c | no |
| U36 | Finishing during a run is undone, without a word, when that run succeeds. | P9c | no |
| U37 | Copy as Prompt shows, disabled, with *Every comment is resolved.* when a decision exists and there are no comments. | P9c | no |
| U38 | The pane's Finish sheet flag and the model's `isFinishing` share a name; the decision picker has no spoken label; a long summary shows cut to three lines on the decision line. | P9c | no |
| U39 | Only the first 8 KiB of instructions are sent, oldest first, and one over that drops the rest; the sheet lists them all as in force and does not say so. | P9d | no |
| U40 | A failure to save an instruction is lost if the sheet closes meanwhile (another review shows). | P9d | no |
| U41 | What is typed while an instruction is being added is erased when that add succeeds. | P9d | no |
| U42 | The changes since the last review show no comments. A comment on a line changed since could be shown on it. | P9e | no |
| U43 | The header now holds up to six buttons (see U33). | P9e | no |
| U44 | Header counts and status chip still describe the whole review while the changes are shown. | P9e | no |
| U45 | Back to review does not restore lines opened in the review's diff, or *Show full diff*. | P9e | no |
| U46 | The changes button shows enabled when no review has succeeded, and a thrown error disables it until something reloads. | P9e | no |
| U47 | The folder collapse state is shared by the review and the changes view, and comparing the changes on every update costs on large diffs. | P9e | no |
| U48 | Cancel on one comment's card drops the whole review's queue, so replies waiting on other comments say *Not answered*. | P9 | no |
| U49 | One failure field is shared by resolve, proposals, replies, copies, delete, and leftovers; a later action clears an earlier one's message. | P9 | no |

## 3. Performance and cleanup

| ID | Item | From | Checked |
|---|---|---|---|
| F1 | `review_view` reads and highlights every file's rows in one call. | #98 | no |
| F2 | Every comment card is measured again on each width change. | #101 | no |
| F3 | The leftover-worktree scan runs on every refresh. | #101 | no |
| F4 | The diff header-line rule is written twice (`shownRows` and `displayRows`). | #101 | no |
| F5 | Expanding a file is limited to the lines saved in the diff. | #101 | no |
| F6 | Lock files left in `gitcraft/owners/` by ended processes are not removed. | P4a | no |

## 4. Never checked

| ID | What | Needs |
|---|---|---|
| T1 | Quit question, hiding, reopening, log out, and removal of review copies in the running app | A hand check |
| T2 | Request Review sheet: context menus, base search, menu bar item. File tree, focused diff, and open comments clicked through | A hand check |
| T3 | UI tests for phase 2; the `run-ui-tests` label has not been used for it | macOS |
| T4 | UI tests for the profile editor, Browse, the custom prompt, and the agent controls | macOS |
| T5 | Linux and git 2.39 for the later phase 2 work. CI does not run for pull requests into the feature branch | CI, before merging to `main` |
| T6 | Profile editor controls clicked through; Return in the custom path field | A hand check |
| T7 | Agent screens by hand on macOS 15 | macOS 15 |
| T8 | fish in the login-shell lookup | fish |
| T9 | Wording of the Keychain permission prompt after an update; deleting a Keychain item with prompts allowed | Ad-hoc build |
| T11 | Real gateway through `ANTHROPIC_BASE_URL` (deferred) | A gateway account |
| T12 | Claude on Bedrock or Vertex, admin-managed settings, MCP servers set by an administrator | Those accounts |
| T13 | Codex review with a profile's API key or a custom provider (`--ignore-user-config` drops providers) | A key or gateway |
| T14 | Earliest versions with `--safe-mode`, `--strict-mcp-config`, `--restricted`, and Codex permission profiles | Older releases |
| T15 | Codex older than 0.171.0: every commit message run would be refused | Older Codex |
| T16 | Whether the Codex sandbox can reach a local socket, the clipboard, or a Keychain item | Targeted tests |
| T17 | Cost of Quick and Thorough depth, and of a follow-up by replay | More runs |
| T18 | A very large repository (worktree time and size), and a repository on an external volume | Such a setup |
| T19 | In the running app: resolve, unresolve, *Copy as Prompt* and paste, click into a reply box and type, send, cancel, and ask again | A hand check |
| T20 | git 2.39 to 2.44 with `safe.bareRepository=explicit`: review runs now read refs with Git run inside the shared `.git`, which those versions may refuse. Passing `--git-dir` would avoid it | An old git |
| T21 | A real agent asked for a proposal: only stand-in agents have made them | Real agents |
| T22 | The Finish sheet, the decision line, and the header buttons seen in the running app: the off-screen drawing leaves out the summary and decision line | A hand check |
| T23 | A real agent obeys a standing instruction, now that the prompts name it. Return in the instructions field adds the text and does not close the sheet | Real agents, a hand check |

## 5. Known limits

Accepted so far. Listed so they are not rediscovered as bugs.

| ID | Limit | From |
|---|---|---|
| L1 | git 2.39: the "marked generated" rule silently does not apply (`check-attr --source` needs 2.40). | #92 |
| L2 | The ref check does not catch an agent that clears its environment, or a ref that was only deleted. The sandbox is what prevents both. | P3 |
| L3 | Files kept by Git LFS stay as pointers in a review worktree. | P3 |
| L4 | A change to MCP configuration between the listing and the run is not caught. Listing can take about 5 s. | #94 |
| L5 | The limits under "Codex could act" in the phase 1 spec, section 12. | Phase 1 |

## 6. Open questions

| ID | Question | From |
|---|---|---|
| Q1 | Custom endpoints in reviews: is pointing at agent profiles enough? | Phase 2 §17 |
| Q2 | Very large repositories: full checkout against sparse checkout, which would stop the agent reading callers. | Phase 2 §17 |
| Q3 | Follow-ups by replay or by resume, once replay cost on long threads is measured. | Phase 2 §17 |
| Q4 | Does the ref-change check hold on a repository being fetched into during a run? | Phase 2 §17 |
| Q5 | The 400 KiB diff limit against the agent's own reading of the worktree. | Phase 2 §17 |
| Q6 | The retention setting: defined for P9, default off. | Phase 2 §17 |
| Q7 | Notifications and badges (phase 3). | Phase 2 §17 |
| Q8 | The phase 3 callback decision (D1), before the phase 3 spec. | Phase 2 §17 |
| Q9 | Passing the commit message input as `stream-json`. | Phase 1 |

## 7. Work still to build

| Milestone | Left |
|---|---|
| P8 | Stacked files, *Viewed*, and the J, K, and R keys. Resolve and unresolve are built. |
| Later | *Open at location* (needs an open-in-editor setting first), retention (needs archiving back), keeping the worktree while a conversation is open. |
| P10 | README note, `AGENTS.md` note on review state and worktrees, spec status. |
| Later | A person's own comments, in the Changes tab. |
| Release | Merge `feature/agent-review` into `main`. |
