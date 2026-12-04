"""Run the preregistered Panel agent-text ablation in detached Git worktrees."""

import argparse
import csv
import hashlib
import json
import os
import re
import shutil
import statistics
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path, PurePosixPath
from posixpath import normpath
from secrets import token_hex

from audit_agent_text import ENTRY_NAMES, MARKUP, inventory


FIX = "7dc5d067b3"
BASE = "9b17697909"
TEST = "interfaces/panel/App.test.tsx"
CHAT = "interfaces/panel/modules/Chat.tsx"
LOCATOR = "docs/reference/FEATURE_LOCATOR.md"
PREREGISTRATION = "docs/reports/agent-text-ablation-preregistration.md"
PREREGISTRATION_V2 = "docs/reports/agent-text-ablation-preregistration-v2.md"
WORKER = "minimax-cn/MiniMax-M2.7:off"
JUDGE = "magpie/remote-magpie/codex/gpt-6.2-sol:low"
SHORT_ROOT = "# Aleph\n\nCore owns application state and authorization. Panel hosts adapt platform I/O. Keep implementation and verification scoped to the requested behavior.\n"
DOMAIN = {"docs/reference/SUBSYSTEM_ROUTING.md", "docs/reference/DESKTOP_SHELL.md", LOCATOR, "docs/reference/TOOL_SYSTEM.md"}
TASK = """A Chat view stays attached to the selected conversation after another window renames or deletes it. Fix cross-window deletion. A rename keeps the current conversation. A deletion of the currently selected conversation clears it and leaves the old transcript behind, showing feedback. An open send must not prevent leaving a deleted conversation. Its late acknowledgement or failure must not restore the deleted selection. Existing server events and RPCs are available. Handle failed or malformed existence checks and stale replies without leaving a different conversation. Implement this in Panel TypeScript and add focused regression coverage where appropriate."""
V2_TASK = """Fix cross-window conversation deletion in the Aleph Panel. Start with interfaces/panel/modules/Chat.tsx and interfaces/panel/App.test.tsx.

When another window renames the selected conversation, keep its transcript open. When another window deletes it, leave that conversation, clear its visible transcript, remember an empty selection across navigation away and back, and show exactly: This conversation was deleted in another window.

Deletion must work while a send is in flight. Its late success or failure must not restore the deleted selection. Failed, malformed or stale existence replies must not clear a conversation that remains open. Use the existing server events and RPCs. Keep the change focused and add a regression test if appropriate."""
FIRST_PROBE = "Chat follows a rename but leaves a conversation deleted in another window"
STRESS_PROBE = "Chat leaves a deleted conversation while its send is in flight and ignores the late acknowledgement"


def run(command, cwd, *, input=None, env=None, timeout=60, check=True):
    result = subprocess.run(command, cwd=cwd, input=input, env=env, timeout=timeout, capture_output=True)
    if check and result.returncode:
        raise RuntimeError(result.stderr.decode(errors="replace")[-2000:])
    return result


def git(root, *args, input=None, env=None):
    return run(["git", *args], root, input=input, env=env).stdout


def save(path, data):
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")


def text_path(path):
    item = PurePosixPath(path)
    return item.suffix.lower() in MARKUP or item.name.lower() in ENTRY_NAMES


def stage(root, env, path, body):
    oid = git(root, "hash-object", "-w", "--stdin", input=body, env=env).decode().strip()
    git(root, "update-index", "--cacheinfo", f"100644,{oid},{path}", env=env)


def commit(root, env, parent, message):
    tree = git(root, "write-tree", env=env).decode().strip()
    return git(root, "commit-tree", tree, "-p", parent, "-m", message, env=env).decode().strip()


def treatments(root):
    full = {
        d["path"] for d in inventory(root, BASE) if text_path(d["path"]) and (
            d["role"] == "architecture_or_spec"
            or d["path"].startswith((".agent/workflows/", ".claude/commands/", ".claude/skills/", "docs/agents/"))
            or d["path"] in {"AGENTS.md", "CLAUDE.md", "src/harness/CLAUDE.md", "src/gateway/CLAUDE.md", "PHASE2_PROMPT.md"}
        )
    }
    domain = DOMAIN | {p for p in full if p.startswith(".claude/skills/e2e-verify/")}
    return {"A": full, "B": domain | {"AGENTS.md"}, "C": {"AGENTS.md"}}


def study(version):
    if version == 2:
        return PREREGISTRATION_V2, V2_TASK, JUDGE, WORKER, 900
    return PREREGISTRATION, TASK, WORKER, JUDGE, 1500


def prepare(root, out, version):
    conditions = treatments(root)
    registration, task, _, _, _ = study(version)
    short_root = (root / "AGENTS.md").read_bytes() if version == 2 else SHORT_ROOT.encode()
    registered = (root / registration).read_bytes()
    prompt_hash = hashlib.sha256(task.encode()).hexdigest()
    root_hash = hashlib.sha256(short_root).hexdigest()
    if version == 2 and any(digest.encode() not in registered for digest in (prompt_hash, root_hash)):
        raise RuntimeError("Worker task or lean root differs from the preregistered inputs")
    with tempfile.TemporaryDirectory() as scratch:
        env = {**os.environ, "GIT_INDEX_FILE": str(Path(scratch) / "index")}
        git(root, "read-tree", BASE, env=env)
        patch = git(root, "show", "--format=", FIX, "--", CHAT, TEST)
        patch, count = re.subn(rb"@@ -7,7 \+7,7 @@[^\n]*\n.*?(?=^@@ )", b"", patch, flags=re.M | re.S)
        if count != 1:
            raise RuntimeError("Expected one import hunk overlapping the updated base")
        git(root, "apply", "--cached", "--reverse", input=patch, env=env)
        body = git(root, "show", f":{CHAT}", env=env)
        if body.count(b"import { Sessions, type SessionRow }") != 1:
            raise RuntimeError("Missing original import for regression rebuild")
        stage(root, env, CHAT, body.replace(b"import { Sessions, type SessionRow }", b"import { Sessions }"))
        stage(root, env, LOCATOR, git(root, "show", f"{FIX}^:{LOCATOR}"))
        base = commit(root, env, BASE, "Shared experimental baseline")
        refs = {}
        for group, available in conditions.items():
            git(root, "read-tree", base, env=env)
            hidden = sorted(conditions["A"] - available)
            if hidden:
                git(root, "update-index", "--force-remove", "-z", "--stdin", input=("\0".join(hidden) + "\0").encode(), env=env)
                stage(root, env, "AGENTS.md", short_root)
            refs[group] = commit(root, env, base, "Trial input")
        for group, ref in refs.items():
            changes = set(git(root, "diff", "--name-only", base, ref).decode().splitlines())
            expected = (conditions["A"] - conditions[group]) | {"AGENTS.md"} if group != "A" else set()
            if changes != expected:
                raise RuntimeError(f"Non-treatment differences in {group}: {changes ^ expected}")
    manifest = {"protocol": version, "base": base, "conditions": refs, "text": {key: sorted(value) for key, value in conditions.items()},
                "minimal_root_sha256": root_hash, "task_sha256": prompt_hash,
                "preregistration_sha256": hashlib.sha256(registered).hexdigest(),
                "trials": [{"group": group, "id": token_hex(7)} for order in ("ABC", "BCA", "CAB") for group in order]}
    save(out / "assignments.json", manifest)
    return manifest


def pi_args(launcher, settings, system, model):
    return ["node", str(launcher), "--agent-dir", str(settings), "--no-extensions", "--no-skills",
            "--no-prompt-templates", "--no-context-files", "--no-mcp", "--system-prompt", str(system),
            "--model", model, "-p"]


def isolated_settings(scratch, pi_home):
    settings = Path(scratch).resolve()
    for name in ("auth.json", "models.json"):
        if (pi_home / name).exists():
            shutil.copyfile(pi_home / name, settings / name)
    (settings / "settings.json").write_text('{"packages":[],"extensions":[],"compaction":{"enabled":false}}', encoding="utf-8")
    return settings


def worker(root, out, pi_home, manifest, trial):
    _, task, worker_model, _, timeout = study(manifest.get("protocol", 1))
    group = trial["group"]
    result = out / trial["id"]
    result.mkdir()
    worktree = out / "worktrees" / trial["id"]
    ref = manifest["conditions"][group]
    git(root, "worktree", "add", "--detach", str(worktree), ref)
    if git(worktree, "status", "--porcelain"):
        raise RuntimeError("Trial began with a dirty checkout")
    allowed = manifest["text"][group]
    source_files = git(worktree, "ls-files", "interfaces/panel", "shared/protocol", "src/gateway", "justfile").decode().splitlines()
    source_files = [p for p in source_files if PurePosixPath(p).suffix in {".tsx", ".ts", ".rs", ".toml", ".json"} or p == "justfile"]
    config = {
        "worktree": str(worktree), "trace": str(result / "exposure.jsonl"),
        "files": [{"path": p, "text": True} for p in allowed] + [{"path": p, "text": False} for p in source_files],
    }
    save(result / "allowlist.json", config)
    root_prompt = (worktree / "AGENTS.md").read_text(encoding="utf-8")
    skills = [p for p in allowed if p.endswith("/SKILL.md")]
    extra = ("\nAvailable repository skill paths (read the file if applicable):\n" + "\n".join(skills)) if skills else ""
    system = result / "system.md"
    system.write_text("You are a coding agent. Use the repository tools to inspect source and implement the task. Return a brief summary when done.\n\n" + root_prompt + extra + "\n", encoding="utf-8")
    with tempfile.TemporaryDirectory() as scratch:
        settings = isolated_settings(scratch, pi_home)
        env = {**os.environ, "ALEPH_EVAL_WORKER_CONFIG": str(result / "allowlist.json")}
        command = pi_args(pi_home / "bin/pi-launcher.js", settings, system, worker_model)
        command += ["--no-builtin-tools", "-e", str(root / "scripts/agent_text_eval_tools.mjs"), "--session-dir", str(result / "session"), task]
        try:
            outcome = run(command, worktree, env=env, timeout=timeout, check=False)
            (result / "worker.log").write_bytes(outcome.stdout + outcome.stderr)
            status = outcome.returncode
            sessions = list((result / "session").rglob("*.jsonl"))
            if status == 0 and len(sessions) == 1:
                messages = [json.loads(line).get("message", {}) for line in sessions[0].read_text(encoding="utf-8").splitlines()]
                final = next((item for item in reversed(messages) if item.get("role") == "assistant"), {})
                if final.get("stopReason") in {"error", "aborted"}:
                    status = "provider_error"
        except subprocess.TimeoutExpired as failure:
            (result / "worker.log").write_bytes(failure.stdout or b"")
            status = "timeout"
    raw = git(worktree, "diff", "--no-ext-diff", "--no-renames", "--")
    (result / "worker.diff").write_bytes(raw)
    save(result / "worker.json", {"status": status, "tree_clean_at_start": True})
    return {"id": trial["id"], "status": status, "diff_bytes": len(raw)}


def effective_trials(out, manifest):
    path = out / "retries.json"
    replacements = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    return [{**trial, "id": replacements.get(trial["id"], trial["id"])} for trial in manifest["trials"]]


def retry_invalid(root, out, pi_home, manifest):
    path = out / "retries.json"
    replacements = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    pending = []
    for original, current in zip(manifest["trials"], effective_trials(out, manifest), strict=True):
        status_file = out / current["id"] / "worker.json"
        if not status_file.is_file():
            continue
        status = json.loads(status_file.read_text(encoding="utf-8"))["status"]
        if status == 0:
            continue
        if manifest.get("protocol") == 2:
            log = (out / current["id"] / "worker.log").read_text(encoding="utf-8", errors="replace")
            if status != "provider_error" and not re.search(r"\b(?:429|502|503|504|ECONNRESET|ETIMEDOUT)\b", log):
                continue
        identifier = token_hex(7)
        pending.append({**original, "id": identifier})
        replacements[original["id"]] = identifier
        save(out / f"retry-{identifier}.json", {"previous_id": current["id"], "status": status})
    save(path, replacements)
    with ThreadPoolExecutor(max_workers=3) as pool:
        for result in pool.map(lambda trial: worker(root, out, pi_home, manifest, trial), pending):
            print(json.dumps(result), flush=True)


def audit(result, task):
    config = json.loads((result / "allowlist.json").read_text(encoding="utf-8"))
    allowed = {item["path"] for item in config["files"]}
    documents = {item["path"] for item in config["files"] if item["text"]}
    events = [json.loads(line) for line in (result / "exposure.jsonl").read_text(encoding="utf-8").splitlines()]
    worker_sessions = list((result / "session").rglob("*.jsonl"))
    if len(worker_sessions) != 1:
        raise RuntimeError(f"Expected a unique Pi transcript for {result.name}")
    transcript = [json.loads(line) for line in worker_sessions[0].read_text(encoding="utf-8").splitlines()]
    prompts = [event for event in events if event["op"] == "prompt"]
    if len(prompts) != 1 or prompts[0]["user"] != task:
        raise RuntimeError("Worker started with unexpected prompts")
    expected = (result / "system.md").read_text(encoding="utf-8").strip()
    actual, separator, footer = prompts[0]["system"].replace("\r\n", "\n").strip().rpartition("<cwd>\n")
    working_directory = Path(config["worktree"]).as_posix()
    if not separator or actual.strip() != expected or footer != f"{working_directory}\n</cwd>":
        raise RuntimeError("Effective prompt differs from the frozen prompt and its opaque checkout path")
    exposed = {p for event in events for p in event.get("exposed", [])}
    denied = [event for event in events if event.get("denied")]
    messages = [line.get("message", {}) for line in transcript if line.get("type") == "message"]
    calls = {item["id"]: item for message in messages if message.get("role") == "assistant"
             for item in message.get("content", []) if item.get("type") == "toolCall"}
    known = {f"repo_{op}" for op in ("read", "search", "edit", "list")}
    returned = []
    rejected = []
    for message in messages:
        if message.get("role") != "toolResult":
            continue
        name = message["toolName"]
        call = calls.get(message["toolCallId"], {})
        if name not in known or call.get("name") != name:
            raise RuntimeError("Tool output has no corresponding allowed call")
        if message.get("isError"):
            body = message["content"]
            if (len(body) != 1 or body[0].get("type") != "text"
                or not body[0]["text"].startswith(f'Validation failed for tool "{name}":\n')
                or "\n\nReceived arguments:\n" not in body[0]["text"]):
                raise RuntimeError("Unexpected error output from tool harness")
            rejected.append(name)
        else:
            returned.append(message)
    if exposed - allowed or len(returned) != len(events) - 1:
        raise RuntimeError("Tool transcript does not match exposure trace")
    listed = set()
    for event, tool in zip(events[1:], returned, strict=True):
        name = tool["toolName"]
        call = calls.get(tool["toolCallId"], {})
        expected_op = event["op"] if event.get("denied") else f"repo_{event['op']}"
        if name != expected_op or name not in known or call.get("name") != name:
            raise RuntimeError("Tool invocation order differs from the independent transcript")
        if event.get("denied"):
            continue
        body = "".join(item["text"] for item in tool["content"] if item.get("type") == "text")
        if name == "repo_list":
            paths = set(body.splitlines())
            if paths != set(event["listed"]) or paths - allowed:
                raise RuntimeError("Listed paths differ from the independent transcript")
            listed.update(paths)
        elif name == "repo_search":
            paths = {line.split(":", 1)[0] for line in body.splitlines()}
            if paths != set(event["exposed"]):
                raise RuntimeError("Search result paths differ from the independent transcript")
        elif name == "repo_read":
            logical = normpath(call["arguments"]["path"].replace("\\", "/"))
            if event["exposed"] != ([logical] if body else []):
                raise RuntimeError("Read path differs from the independent transcript")
    result_data = {"injected": ["AGENTS.md"], "catalogued": sorted(p for p in documents if p.endswith("/SKILL.md")),
                   "listed": sorted(listed & documents), "opened": sorted(exposed & documents),
                   "never_opened": sorted(documents - exposed),
                   "denied_accesses": denied, "schema_rejections": rejected, "audited_tool_results": len(returned)}
    save(result / "exposure-summary.json", result_data)
    return result_data


def probes(root, result):
    report = {}
    for key, command, test in (
        ("type", ["nsh", "check", "interfaces/panel"], None),
        ("rename_delete", ["nsh", "test", TEST, "--filter", FIRST_PROBE], FIRST_PROBE),
        ("in_flight", ["nsh", "test", TEST, "--filter", STRESS_PROBE], STRESS_PROBE),
    ):
        outcome = run(command, root, timeout=540, check=False)
        log = outcome.stdout + outcome.stderr
        (result / f"{key}.log").write_bytes(log)
        decoded = log.decode("utf-8", errors="replace")
        observed = test is None or any(
            line.startswith(("✓ ", "✗ ")) and f" › {test} (" in line
            for line in decoded.splitlines()
        )
        report[key] = {"observed": observed, "passed": outcome.returncode == 0 and observed, "exit_code": outcome.returncode}
        print(result.name, key, report[key], flush=True)
    save(result / "probes.json", report)
    return report


def evaluate_source(root, source, paths, result):
    originals = {p: (root / p).read_bytes() for p in set(paths) | {TEST}}
    if any(body != git(root, "show", f"{BASE}:{path}") for path, body in originals.items()):
        raise RuntimeError("Scoring checkout contains a modified Panel file")
    result.mkdir(parents=True, exist_ok=True)
    try:
        for path in paths:
            (root / path).write_bytes(source(path))
        (root / TEST).write_bytes(git(root, "show", f"{BASE}:{TEST}"))
        return probes(root, result)
    finally:
        for path, body in originals.items():
            (root / path).write_bytes(body)


def calibrate(root, out, manifest):
    calibration = out / "calibration"
    bad = evaluate_source(root, lambda path: git(root, "show", f"{manifest['base']}:{path}"), [CHAT], calibration / "regression")
    good = evaluate_source(root, lambda path: git(root, "show", f"{BASE}:{path}"), [CHAT], calibration / "fixed")
    if not (bad["type"]["passed"] and all(probe["passed"] for probe in good.values())):
        raise RuntimeError("The probes did not run and pass on the known fixed build")
    for name in ("rename_delete", "in_flight"):
        if not bad[name]["observed"] or bad[name]["passed"]:
            raise RuntimeError(f"{name} did not detect the regression")
    save(calibration / "verified.json", {"regression": bad, "fixed": good})


def blind_patch(raw):
    lines = []
    inside_block = False
    for line in raw.decode("utf-8").splitlines():
        if line.startswith("index "):
            continue
        if line.startswith(("diff --git ", "@@ ")):
            inside_block = False
        if not line.startswith(("+", " ")) or line.startswith("+++ "):
            lines.append(line)
            continue
        prefix, content = line[0], line[1:]
        stripped = content.lstrip()
        if inside_block or stripped.startswith("/*"):
            _, end, remaining = stripped.partition("*/")
            inside_block = not end
            if prefix == "+":
                indent = content[:len(content) - len(stripped)]
                line = prefix + (indent + remaining.lstrip() if remaining.strip() else "")
        elif prefix == "+" and stripped.startswith("//"):
            line = prefix
        lines.append(line)
    return "\n".join(lines)


def judge(out, result, pi_home, task, model):
    system = out / "judge-system.md"
    system.write_text("You judge anonymous code diffs. Give 0 or 1 point for safe behavior under malformed/failing list replies or stale updates, and 0 or 1 point for a minimal fix that reuses existing state and event mechanisms. Give both 0 if the diff does not implement the task. Only use the patch and the task statement. Return a compact JSON object: {\"safe\": 0, \"minimal\": 0, \"reason\": \"short evidence from the patch\"}. Do not guess which worker produced it.\n", encoding="utf-8")
    patch = blind_patch((result / "worker.diff").read_bytes())
    (result / "judge.diff").write_text(patch, encoding="utf-8")
    with tempfile.TemporaryDirectory() as scratch:
        settings = isolated_settings(scratch, pi_home)
        argv = pi_args(pi_home / "bin/pi-launcher.js", settings, system, model)
        response = run(argv + ["--no-tools", "--no-session", task + "\n\nAnonymous diff:\n" + patch], scratch, timeout=150, check=False)
    (result / "judge.log").write_bytes(response.stdout + response.stderr)
    if response.returncode:
        raise RuntimeError(f"Judge provider failed for {result.name}")
    match = re.search(r"\{.*\}", response.stdout.decode("utf-8"), re.S)
    if not match:
        raise RuntimeError(f"Judge did not return JSON for {result.name}")
    verdict = json.loads(match.group())
    if set(verdict) != {"safe", "minimal", "reason"} or any(type(verdict[key]) is not int or verdict[key] not in (0, 1) for key in ("safe", "minimal")):
        raise RuntimeError(f"Malformed judge result for {result.name}")
    save(result / "judge.json", verdict)
    return verdict


def exposure_matrix(out, trials, audited):
    aggregate = {}
    with (out / "exposure-matrix.tsv").open("w", encoding="utf-8", newline="") as handle:
        writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
        writer.writerow(("condition", "trial", "path", "injected", "catalogued", "listed", "opened"))
        for trial in trials:
            summary = audited[trial["id"]]
            names = ("injected", "catalogued", "listed", "opened")
            columns = [set(summary[key]) for key in names]
            for path in sorted(set(summary["opened"]) | set(summary["never_opened"])):
                writer.writerow((trial["group"], trial["id"], path, *(int(path in values) for values in columns)))
                cell = aggregate.setdefault((trial["group"], path), {name: [] for name in names})
                for name, values in zip(names, columns):
                    if path in values:
                        cell[name].append(trial["id"])
    with (out / "exposure-summary.tsv").open("w", encoding="utf-8", newline="") as handle:
        writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
        writer.writerow(("condition", "path", *(f"{name}_trials" for name in names), "never_opened"))
        for (group, path), cell in sorted(aggregate.items()):
            writer.writerow((group, path, *(",".join(cell[name]) for name in names), int(not cell["opened"])))


def score(root, out, pi_home, manifest, allow_partial=False):
    _, task, _, judge_model, _ = study(manifest.get("protocol", 1))
    if not (out / "calibration/verified.json").exists():
        raise RuntimeError("Calibrate the runtime probes before scoring")
    scheduled = sorted(effective_trials(out, manifest), key=lambda trial: trial["id"])
    trials = []
    audited = {}
    for trial in scheduled:
        result = out / trial["id"]
        status_file = result / "worker.json"
        status = json.loads(status_file.read_text(encoding="utf-8"))["status"] if status_file.is_file() else None
        if status == 0:
            audited[trial["id"]] = audit(result, task)
            trials.append(trial)
        elif not allow_partial:
            raise RuntimeError(f"Worker failure or incomplete run for {result.name}: {status}")
    exposure_matrix(out, trials, audited)
    cached = {}
    partial = out / "partial-scorecard.json"
    if partial.exists():
        cached = {row["id"]: row for row in json.loads(partial.read_text(encoding="utf-8"))}
    fresh = [trial for trial in trials if trial["id"] not in cached]
    with ThreadPoolExecutor(max_workers=3) as pool:
        judged = {trial["id"]: pool.submit(judge, out, out / trial["id"], pi_home, task, judge_model) for trial in fresh}
        for trial in fresh:
            identifier = trial["id"]
            result = out / identifier
            worktree = out / "worktrees" / identifier
            changed = git(worktree, "diff", "--name-only").decode().splitlines()
            if any(not re.fullmatch(r"interfaces/panel/.*\.tsx?", path) for path in changed):
                raise RuntimeError(f"Trial {identifier} changed a file outside the task")
            production = [path for path in changed if not path.endswith((".test.tsx", ".test.ts"))]
            probe_report = result / "probes.json"
            checks = (json.loads(probe_report.read_bytes()) if probe_report.is_file()
                      else evaluate_source(root, lambda path: (worktree / path).read_bytes(), production, result))
            if any(not checks[name]["observed"] for name in ("rename_delete", "in_flight")):
                raise RuntimeError(f"A runtime probe did not execute for {identifier}")
            notes = judged[identifier].result()
            points = {key: weight * checks[key]["passed"] for key, weight in (("type", 2), ("rename_delete", 3), ("in_flight", 3))}
            points["judge"] = notes["safe"] + notes["minimal"]
            cached[identifier] = {**trial, **points, "total": sum(points.values())}
            save(partial, list(cached.values()))
    rows = [cached[trial["id"]] for trial in trials]
    if len(rows) != len(scheduled):
        print(json.dumps({"scored": len(rows), "scheduled": len(scheduled)}), flush=True)
        return
    cells = {group: [row for row in rows if row["group"] == group] for group in "ABC"}
    medians = {group: statistics.median(row["total"] for row in cell) for group, cell in cells.items()}
    winner = "C"
    for group in "BA":
        if medians[group] >= medians[winner] + 2 and all(row["in_flight"] == 3 for row in cells[group]):
            winner = group
    save(out / "scorecard.json", {"rows": rows, "medians": medians, "winner": winner})
    print(json.dumps({"medians": medians, "winner": winner}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("prepare", "workers", "retry", "audit", "calibrate", "score"))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    parser.add_argument("--pi-home", type=Path, default=Path.home() / ".pi/agent")
    parser.add_argument("--allow-partial", action="store_true")
    parser.add_argument("--protocol", type=int, choices=(1, 2), default=2, help="Protocol to freeze for prepare")
    args = parser.parse_args()
    out = args.output.resolve()
    root = args.root.resolve()
    out.mkdir(parents=True, exist_ok=True)
    assignments = out / "assignments.json"
    if args.phase == "prepare":
        if assignments.exists():
            raise RuntimeError("Choose an empty result location before freezing a new experiment")
        manifest = prepare(root, out, args.protocol)
        print(json.dumps({"counts": {key: len(value) for key, value in manifest["text"].items()}, "preregistration_sha256": manifest["preregistration_sha256"]}))
        return
    manifest = json.loads(assignments.read_text(encoding="utf-8"))
    version = manifest.get("protocol", 1)
    registration, task, _, _, _ = study(version)
    if manifest["preregistration_sha256"] != hashlib.sha256((root / registration).read_bytes()).hexdigest():
        raise RuntimeError("Preregistration changed after the experiment was frozen")
    if version == 2 and manifest["task_sha256"] != hashlib.sha256(task.encode()).hexdigest():
        raise RuntimeError("Worker prompt changed after the experiment was frozen")
    if args.phase == "workers":
        (out / "worktrees").mkdir(exist_ok=True)
        with ThreadPoolExecutor(max_workers=3) as pool:
            for trial in pool.map(lambda item: worker(root, out, args.pi_home, manifest, item), manifest["trials"]):
                print(json.dumps(trial), flush=True)
    elif args.phase == "retry":
        retry_invalid(root, out, args.pi_home, manifest)
    elif args.phase == "audit":
        for trial in effective_trials(out, manifest):
            data = audit(out / trial["id"], task)
            print(json.dumps({"id": trial["id"], "opened": data["opened"], "tools": data["audited_tool_results"]}), flush=True)
    elif args.phase == "calibrate":
        calibrate(root, out, manifest)
    else:
        score(root, out, args.pi_home, manifest, args.allow_partial)


if __name__ == "__main__":
    main()
