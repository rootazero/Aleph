"""Inventory tracked agent instructions and Markdown at a specific Git revision."""

import argparse
import csv
import json
import re
import subprocess
from collections import Counter, defaultdict
from pathlib import Path, PurePosixPath


ENTRY_NAMES = {"agents.md", "claude.md", "gemini.md", ".cursorrules", "copilot-instructions.md"}
MARKUP = {".md", ".markdown", ".mdc", ".rst", ".adoc"}
AGENT_DIRS = (".agent/", ".agents/", ".claude/", ".cursor/", ".pi/", ".github/instructions/", ".github/prompts/")
ARCHIVE_DIRS = (
    ".claude/plans/", ".review/", "archive/", "docs/archive/", "docs/audits/", "docs/brainstorms/", "docs/engineering-reports/",
    "docs/implementation/", "docs/plans/", "docs/reports/", "docs/research/", "docs/superpowers/",
    "review-results/", ".superpowers/", ".pi-scratch/",
)
ARCHITECTURE_DIRS = ("docs/reference/", "docs/designs/", "docs/specs/")
EXPLICIT_RULE = re.compile(r"\bmust\b|\bnever\b|\balways\b|\bonly\b|\brequired\b|必须|禁止|严禁|不得|唯一|仅允许|只允许|不可|红线", re.I)
CODE_LINK = re.compile(r"(?:\.(?:rs|tsx?|mjs|py|sh|toml|ya?ml)\b|\b[A-Z][a-z]+(?:[A-Z][a-z]*)+::\w+)")
BLOCK_START = re.compile(r"^\s*(?:#{1,6}\s|[-*+]\s|\d+[.)]\s|\| |>)")


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args])


def role(path):
    lower = path.lower()
    name = PurePosixPath(lower).name
    if lower.startswith(("tests/fixtures/", "scripts/validate-harness/fixtures/", "vendor/")):
        return "fixture_or_vendor"
    if lower.startswith(ARCHIVE_DIRS) or lower == "docs/logic_review_agents.md":
        return "historical_record"
    if lower.startswith(("src/agents/prompts/", "src/providers/model_behaviors/", "src/thinker/soul_archetypes/templates/")):
        return "runtime_prompt"
    if lower.startswith("docs/guides/"):
        return "product_guide"
    suffix = PurePosixPath(name).suffix
    if name == "skill.md" or lower.startswith((".claude/skills/", ".agents/skills/", ".pi/skills/", ".cursor/skills/")):
        return "skill" if suffix in MARKUP else "skill_mechanism"
    if name in ENTRY_NAMES or lower.startswith((".cursor/rules/", ".github/instructions/", ".github/prompts/")):
        return "entry_or_rule"
    if lower.startswith(AGENT_DIRS) or lower.startswith("docs/agents/") or name.endswith(".agent.md") or lower in {"phase2_prompt.md", ".github/copilot-instructions.md"}:
        return "agent_workflow"
    if lower.startswith(ARCHITECTURE_DIRS) or name in {"architecture.md", "design.md", "spec.md"}:
        return "architecture_or_spec"
    return "other_documentation"


def inventory(root, revision):
    for item in git(root, "ls-tree", "-rlz", revision).split(b"\0"):
        if not item:
            continue
        header, file_path = item.split(b"\t", 1)
        _, kind, oid, size = header.split()
        path = file_path.decode()
        group = role(path)
        if kind != b"blob":
            continue
        if (PurePosixPath(path).suffix.lower() in MARKUP or PurePosixPath(path).name.lower() in ENTRY_NAMES
            or group in {"entry_or_rule", "skill", "skill_mechanism", "agent_workflow"}):
            yield {"path": path, "bytes": int(size), "blob": oid.decode(), "role": group}


def blocks(source):
    """Yield Markdown blocks by line range, keeping fenced examples with their source."""
    start, block, fence = 0, [], None
    for line_number, line in enumerate(source.splitlines(), 1):
        marker = re.match(r"^\s*(`{3,}|~{3,})", line)
        if fence:
            block.append(line)
            if marker and marker[1][0] == fence[0] and len(marker[1]) >= len(fence):
                yield start, line_number, "\n".join(block)
                block, fence = [], None
            continue
        if (not line.strip() or BLOCK_START.match(line) or marker) and block:
            yield start, line_number - 1, "\n".join(block)
            block = []
        if line.strip():
            if not block:
                start = line_number
            block.append(line)
            if marker:
                fence = marker[1]
    if block:
        yield start, line_number, "\n".join(block)


def assess(text, group):
    if group in {"historical_record", "fixture_or_vendor"}:
        return "evidence_or_fixture", "Document role. Preserve history and test inputs."
    if group in {"runtime_prompt", "product_guide"}:
        return "product_content", "Shipped application content. The authoring-instruction ablation does not estimate its value."
    if group == "skill_mechanism":
        return "executable", "Skill helper code. Preserve independently of the prompting text."
    if text.startswith("#") or not any(char.isalnum() for char in text):
        return "structure", "Heading or formatting."
    if EXPLICIT_RULE.search(text):
        if CODE_LINK.search(text):
            return "enforcement_candidate", "Normative language with a source reference. Verify the rule and its coverage."
        return "judgment_candidate", "Normative prose. Review whether a behavioral test or type could express it."
    if CODE_LINK.search(text):
        return "code_restating_candidate", "Source or type reference. Confirm the prose duplicates its implementation before removal."
    return "judgment_candidate", "Prose or example. Review audience and whether it expresses a requirement."


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    parser.add_argument("--revision", default="HEAD")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    revision = git(args.root, "rev-parse", args.revision).decode().strip()
    documents = list(inventory(args.root, revision))
    args.output.mkdir(parents=True, exist_ok=True)
    with (args.output / "documents.tsv").open("w", encoding="utf-8", newline="") as stream:
        writer = csv.DictWriter(stream, ("path", "bytes", "blob", "role"), delimiter="\t")
        writer.writeheader()
        writer.writerows(documents)
    paths_by_blob = defaultdict(list)
    agent_text_roles = {"entry_or_rule", "agent_workflow", "skill", "architecture_or_spec"}
    for document in documents:
        if document["role"] in agent_text_roles:
            paths_by_blob[document["blob"]].append(document["path"])
    with (args.output / "identical-agent-files.tsv").open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream, delimiter="\t")
        writer.writerow(("blob", "path"))
        for blob, paths in paths_by_blob.items():
            if len(paths) > 1:
                writer.writerows((blob, path) for path in paths)
    kinds = Counter()
    with subprocess.Popen(["git", "-C", str(args.root), "cat-file", "--batch"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as reader, (args.output / "statements.tsv").open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream, delimiter="\t")
        writer.writerow(("path", "start", "end", "classification", "basis"))
        for document in documents:
            reader.stdin.write((document["blob"] + "\n").encode())
            reader.stdin.flush()
            _, _, size = reader.stdout.readline().split()
            body = reader.stdout.read(int(size)).decode("utf-8", errors="replace")
            if reader.stdout.read(1) != b"\n" or int(size) != document["bytes"]:
                raise RuntimeError(f"Invalid Git object for {document['path']}")
            for start, end, text in blocks(body):
                classification, basis = assess(text, document["role"])
                kinds[classification] += 1
                writer.writerow((document["path"], start, end, classification, basis))
        reader.stdin.close()
        if reader.wait():
            raise RuntimeError("git cat-file failed")
    counts = {}
    for document in documents:
        entry = counts.setdefault(document["role"], {"files": 0, "bytes": 0})
        entry["files"] += 1
        entry["bytes"] += document["bytes"]
    result = {"revision": revision, "roles": counts, "classifications": dict(kinds),
              "identical_agent_file_groups": sum(len(paths) > 1 for paths in paths_by_blob.values())}
    (args.output / "summary.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
