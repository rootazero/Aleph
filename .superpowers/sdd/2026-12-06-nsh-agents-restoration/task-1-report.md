# Task 1 report — Agent workflow links (NSH Agents restoration)

Base: `46f2101278`. Worktree: `/Volumes/TBU/Workspace/Aleph/.worktrees/nsh-agents`.
Status: **DONE_WITH_CONCERNS** (all brief steps implemented and verified; concerns are listed in §6).

## 1. Scope

Production edits stayed inside the paths named by
`.superpowers/sdd/2026-12-06-nsh-agents-restoration/task-1-brief.md`:

| File | Change |
| --- | --- |
| `interfaces/panel/modules/Agents.tsx` | three workflow buttons on the Agent detail Overview page |
| `interfaces/panel/shell/Shell.tsx` | wide-Chat landing intent merge; ephemeral filter strip; `navigateSection` no longer leaves a landing intent |
| `interfaces/panel/modules/Sessions.tsx` | `filterAgentId?: () => string \| null`, scoped `sessions.list` argument |
| `interfaces/panel/modules/Chat.tsx` | filter handed to the existing `sessionWorkspace`; one-shot sidebar open |
| `interfaces/panel/modules/Overview.tsx` | landing intent read even with a route accessor; agent context handed to the active destination only |
| `interfaces/panel/modules/ScheduledJobs.tsx` | `initialAgentId?: string \| null`, consumed by the first new Cron editor |
| `interfaces/panel/modules/ScheduledJobEditor.tsx` | `initialAgentId?: string`, Core roster verification before prefill |
| `interfaces/panel/modules/AgentTrace.tsx` | `contextAgentId?: string`, agent context + live-feed scope + replay guidance |
| `interfaces/panel/App.test.tsx` | full regression `Agent workflow links scope Sessions and consume Dashboard landing` |

No new Core API, no scheduling schema change, no Capability grant change. `PanelSdk.navigate(key, intent)` /
`PanelSdk.intent()` signatures are unchanged. Chat session identity (`session_key` handoff) and the
authoritative Core scope of `sessions.list` are preserved — the agent filter is only an extra RPC argument.

## 2. Behaviour implemented

* **Agents → Sessions / Chat.** `openSessions(agent)` picks the destination with `horizontalSizeClass()`:
  `aleph:sessions` on a compact screen, `aleph:chat` on a wide screen, always with
  `{ filter_agent_id: agent.id }`. A refused navigation (`sdk.navigate` returning `false`) is surfaced in the
  page status through the `linkError` signal (`The sessions workspace is unavailable.`).
* **Agents → Dashboard.** `openDashboard(agent, "jobs" | "trace")` navigates to `aleph:overview` with
  `{ section, agent_id }`; failure text `The Dashboard workspace is unavailable.`
* **Shell.** For `aleph:chat` a landing intent carrying `filter_agent_id` is merged over the retained chat
  intent (`{ ...intents.get(CHAT), ...intent }`), so the open conversation survives. On read, only
  `filter_agent_id` is stripped; the retained `session_key` (and anything else) stays for the next read.
  `aleph:overview` / `aleph:sessions` / `aleph:projects` still consume their intent once.
* **Sessions.** `filterAgentId` takes precedence over the caller's own agent choice
  (`filterAgentId() ?? (props.workspace ? props.teamAgent?.() : null)`), is passed to `sessions.list` as
  `{ agent_id }`, and never replaces a handed-over `session_key`. The landing intent is read only outside
  workspace mode, exactly as before.
* **Chat.** The filter goes to the existing `sessionWorkspace` (`<Sessions … filterAgentId={…} />`). If the
  native workbench sidebar is closed it is opened once at mount; composer, draft and conversation state are
  untouched.
* **Overview.** The landing intent is now read even when a route accessor exists. A validated landing section
  wins over the route the workspace was already on: the route effect skips its first run
  (`routeApplied`) so the stale route cannot overwrite the requested section. `openSection` / `closeSection`
  clear the landing agent, so it only reaches the destination that asked for it (`Tasks` → `ScheduledJobs`,
  `AgentTrace`).
* **Scheduled jobs.** `ScheduledJobs` keeps `landingAgent` in a plain binding and hands it to the **first**
  new Cron editor only; later editors start clean.
* **Cron editor.** With `initialAgentId` the Agent ID field starts blank and `agents.list` is invoked. A
  present agent prefills the field; a missing or refused agent leaves it blank and shows
  `Agent <id> is no longer in the Core roster. Enter an Agent ID.` (or `… could not be verified. …`).
  Save is disabled while verification is in flight (`disabled={locked() || verifying()}` and the same guard
  at the top of `save()`).
* **Agent trace.** With `contextAgentId` the page shows `Agent · <id>`, the scope line
  `Live trace covers every agent.` and `Enter a task ID to replay recorded steps for <id>.`, next to the
  existing `Trace task ID` input, `trace.get` replay and live `stream.agent_trace` subscription.

## 3. RED / GREEN

RED (before any production edit, with the full regression test in place):

```
$ nsh test interfaces/panel/App.test.tsx --filter 'Agent workflow links' --jobs 2
✗ interfaces/panel/App.test.tsx › Agent workflow links scope Sessions and consume Dashboard landing (282ms)
    no pressable view matches `Agent sessions`; on screen: ["O", "S", "C", "C", "A", "M", "◐", "S",
    "Agents", "All agents", "Release reviewer", "Overview", "Files", "Skills", "Channels", "Teams",
    "Rename Agent", "Set default", "Delete Agent", "quality", "Model · System default",
    "Workspace files · 0", "Edit Agent settings"]
error 1 test: 0 passed, 1 failed (634ms)
```

GREEN (after the production edits):

```
$ nsh test interfaces/panel/App.test.tsx --filter 'Agent workflow links' --jobs 2
✓ interfaces/panel/App.test.tsx › Agent workflow links scope Sessions and consume Dashboard landing (909ms)
✓ 1 test: 1 passed, 0 failed (1.6s)
```

## 4. Verification run

```
$ nsh check interfaces/panel
✓ checked aleph-panel-ui (361ms)
✓ built the Rust crate aleph-panel-ui (320ms)

$ nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2
✓ 6 tests: 6 passed, 0 failed (9.2s)

$ nsh test interfaces/panel/App.test.tsx --filter Scheduled --jobs 2
✓ 3 tests: 3 passed, 0 failed (1.6s)

$ nsh test interfaces/panel/App.test.tsx --filter Dashboard --jobs 2
✓ 14 tests: 14 passed, 0 failed (1.6s)

$ nsh test interfaces/panel/App.test.tsx --filter Sessions --jobs 2
✓ 8 tests: 8 passed, 0 failed (1.7s)

$ nsh test interfaces/panel --jobs 4
✓ 370 tests: 370 passed, 0 failed (3m 35s)
```

## 5. Regression test coverage (`Agent workflow links scope Sessions and consume Dashboard landing`)

Shared `gateway` handlers: `panel.capabilities.snapshot` → `nebulaSnapshot([Agents tab])`,
`agents.list` → mutable `roster`, `agents.get`, `sessions.list` (records every params object),
`chat.history` (records every `session_key`), `cron.list` → `{ jobs: [] }`.

1. **Compact (390 px)** — open `Release reviewer`, press `Agent sessions`, wait for the standalone
   `Sessions` workspace, assert some `sessions.list` call carried `agent_id: "quality"`.
2. **Wide (1320 px)** — open `Sessions`, open the chat `Release notes`, then reach Agents through
   `label:Chat tools and pages` → `label:More: Agents` (the module sidebar is replaced by the chat sidebar
   while Chat is active), press `Agent sessions`, assert a scoped `sessions.list` **and** that every
   `chat.history` call made after the navigation still targets `session_key: "s-1"` (the conversation was
   not replaced).
3. **Native Shell mount (macOS, 1024 px)** — `Agent scheduled jobs` → `New scheduled job` → Agent ID is
   `quality` and `agents.list` was called more than once (verification read on top of the directory read).
   Then `Return to scheduled jobs` + `New scheduled job` again → the field is `main`, proving the landing
   agent is consumed **once**.
4. **Removed agent** — open the reviewer, open scheduled jobs, empty the Core roster, press
   `New scheduled job` → the field is `""` and the page shows `no longer in the Core roster`.
5. **Plain Dashboard revisit** — `label:Open Agents` then `label:Open Overview` → `Open runtimes` is on
   screen and `New scheduled job` is not: no stale landing.
6. **Non-null Web route** — `platform: "web"`, `width: 1320`, host handler
   `aleph.initialRoute: () => ({ section: "overview" })` → `Agent trace` → `Live trace covers every agent.`,
   `Agent · quality` and `label:Trace task ID`.

## 6. Concerns and gaps

1. **One behaviour change outside the literal brief, required to keep the suite green.**
   `Overview` now reads the landing intent even when a route accessor exists (brief requirement). Because
   `Shell` always passes `route={webRoute}`, the previous code never read the Overview intent at all, and
   `navigateSection` used to leave `{ section }` in the intent map. With the new read, that self-navigation
   intent leaked into the next Overview mount and broke
   `Dashboard subagents name a conversation renamed in Sessions by its new title` (it landed on Subagents
   instead of Overview). `Shell.navigateSection` therefore now calls `access.navigate(OVERVIEW)` without an
   intent on the non-Web path; Overview already holds the section in its own signal. This is a deliberate,
   reviewed change in `interfaces/panel/shell/Shell.tsx` — worth a second look in review.
2. **Wide-screen module navigation while Chat is active** goes through the chat sidebar's
   `Chat tools and pages` popover (`More: Agents`). The test encodes that path; if the product later exposes
   the module sidebar alongside Chat, the test helper `openReviewer` needs updating.
3. **`agents.bindings` is unavailable in the fixture** (unknown method), so the directory falls back to the
   `All` category. Unrelated to this task, noted because it shaped the fixture.
4. **Not covered by an automated assertion:** a refused `agents.list` during Cron-editor verification (the
   `could not be verified` branch) and a refused `sdk.navigate` from the Agents page (`linkError`). Both
   paths are implemented; only the "agent missing from the roster" branch is asserted.
5. **Only the first new Cron editor** receives the landing agent. Editors opened for an existing job, or
   opened after the first new one, start from the job's own Agent ID / `main`. This matches the brief, but
   it is a product decision worth confirming.
6. **No live-Gateway run.** Verification is the headless NSH test runner plus `nsh check`; no real Core
   process or real `sessions.list` scope was exercised. Parent QA owns that.

---

# Fix round 1 (baseline 62a98992a3)

Independent review findings and their resolution. All seven findings, including the
low-severity wording fix, are addressed.

## High — wide Chat lost the composer draft

`Shell` keeps the Chat composer per live connection and session. `ShellAccess`/`PanelSdk`
gained `chatComposer(sessionKey)` and `rememberChatComposer(sessionKey, state)`; the shell
stores entries in a `chatComposers` map keyed by `${generation()}#${sessionKey ?? ""}` and
clears it in `clearContinuity()`, so a reconnect or a generation change never restores a
stale draft. `Chat.tsx` restores the retained text and files once at setup and mirrors the
current draft back into the shell through an `effect`. `draftAttachments.replace` now raises
`nextId` above every restored id, so a later pick cannot reuse an attachment id.

Verified on the real path: the wide scenario types `Unsent release note` into
`label:Message`, goes Chat → Agents → `Agent sessions`, and asserts the composer text after
the round trip.

RED (temporarily forcing `retainedComposer` to `null` in `Chat.tsx`):

```
✗ interfaces/panel/App.test.tsx › Agent workflow links scope Sessions and consume Dashboard landing (336ms)
    expected "" to be "Unsent release note"
```

GREEN after restoring the production code: `✓ 1 test: 1 passed, 0 failed`.

## High — a Web route change could send the landing agent to the wrong section

`Overview` now derives `activeLandingAgent()` as `section() === landingSection ? landingAgent() : null`,
so the agent only exists inside the section that requested it. The route effect also clears
`landingAgent` when the resolved section differs from the landing section, which covers
browser history events. The regression sends `aleph.route.changed` with `{ section: "jobs" }`
after a Trace landing and asserts a fresh Cron editor shows `main`.

## Medium — scheduled-jobs action stopped at the list; prefill could be reused

`ScheduledJobs` opens the new editor directly when a landing agent is present. The intent is
consumed in `Tasks` (the Dashboard section owner, which survives Cron subtab switches) and
handed to `ScheduledJobs` as a one-shot getter, so a remount of the Cron list cannot recreate
the prefill. The regression now waits for the editor immediately after `Agent scheduled jobs`,
then cancels, switches `Session wakeups` → `Cron`, opens `New scheduled job` and asserts `main`.

## Medium — native `navigateSection` dropped the section for external callers

`access.navigateSection(section, from)` now receives the caller key. An in-place Overview
action calls `access.navigate(OVERVIEW)` with no intent, while any external caller
(Aleph Hub, Browser Settings) queues `{ section }`. A landing intent for Overview is also
dropped when Overview is already the active module, because a mounted Overview cannot consume
a mount intent.

## Medium — a delayed roster response could overwrite an explicit Agent ID

The Agent ID input is `disabled={locked() || verifying()}`, so no input can be entered while
the roster lookup is pending and the reply cannot overwrite user intent.

## Medium — the regression missed two required conditions

The wide scenario records `sessionQueries.length` before the wide click and asserts with
`scopedSince(queriesBeforeWide)`, so an earlier compact RPC cannot satisfy it. The Web
scenario enters Agents through `aleph.route.changed` with `{ module: "aleph:agents" }`, which
keeps the route non-null until the Trace action.

## Low — Trace copy overstated live visibility

`AgentTrace` now reads `Live trace shows every agent event visible to this connection.`

## Commands and output

```
$ nsh check interfaces/panel
✓ checked aleph-panel-ui (357ms)
✓ built the Rust crate aleph-panel-ui (270ms)

$ nsh test interfaces/panel/App.test.tsx --filter 'Agent workflow links' --jobs 2
✓ interfaces/panel/App.test.tsx › Agent workflow links scope Sessions and consume Dashboard landing (506ms)
✓ 1 test: 1 passed, 0 failed (1.0s)

$ nsh test interfaces/panel --filter Agent --jobs 2
✓ 6 tests: 6 passed, 0 failed (7.4s)
$ nsh test interfaces/panel --filter Scheduled --jobs 2
✓ 3 tests: 3 passed, 0 failed (996ms)
$ nsh test interfaces/panel --filter Dashboard --jobs 2
✓ 14 tests: 14 passed, 0 failed (1.8s)
$ nsh test interfaces/panel --filter Sessions --jobs 2
✓ 8 tests: 8 passed, 0 failed (1.5s)

$ nsh test interfaces/panel --jobs 4
✓ 370 tests: 370 passed, 0 failed (3m 22s)
```

## Residual risks

- No live-Gateway run; verification is the headless panel harness.
- An external `navigateSection` issued while Overview is already the active module queues no
  intent (base behaviour: no remount occurs, so nothing can consume a queued mount intent).
  Section changes in that state still arrive through the route accessor on Web.

## Fix round 2 — attachment lifecycle and native Browser Settings navigation

Committed `927103d4c7c7d2a7faa53b7c455476394bfc0c15` (`fix(panel): scope chat attachments and browser settings navigation`).
Only the six panel implementation/test files were staged for that commit; parent-owned `qa/nsh_s2_shell/` changes remain unstaged.

* Chat composer snapshots are explicitly written under the outgoing and target session keys during conversation switches, before changing session state. Submitted attachment IDs are removed from the draft snapshot at send handoff; a normal send failure restores only that submitted snapshot if the same generation and session still own the draft, preserving newly added files/text. A changed connection generation clears composer snapshots even when the connection identity resolves to the same target.
* Native section navigation queues its one-shot Overview intent when Overview is obscured by Settings, then closes Settings so Overview mounts and consumes the intent. In-place Overview routing remains intent-free.
* The `Agent workflow links…` mounted regression now retains an attachment across Chat → Agents → Chat and verifies it is absent from a new conversation. `Native Browser Settings opens Runtimes from Overview and dismisses Settings` covers the reported native navigation.

Commands and output:

```
nsh check interfaces/panel
✓ checked aleph-panel-ui; built the Rust crate aleph-panel-ui

nsh test interfaces/panel/App.test.tsx --filter 'Agent workflow links' --jobs 2
✓ 1 test: 1 passed, 0 failed

nsh test interfaces/panel/App.test.tsx --filter 'Native Browser Settings' --jobs 2
✓ 1 test: 1 passed, 0 failed

nsh test interfaces/panel --jobs 4
✓ 371 tests: 371 passed, 0 failed (3m 22s)

git diff --cached --check
passed
```
