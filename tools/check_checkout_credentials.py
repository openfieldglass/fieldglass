#!/usr/bin/env python3
"""Fail if a workflow checkout leaves the job's token in the checkout.

    python3 tools/check_checkout_credentials.py [workflow.yml ...]

`actions/checkout` writes the job's token into the checkout's git config unless
`persist-credentials: false` is set, and every later step in the job (a build
script, `npm install`, test code) can read it from there. No workflow here runs
`git push`, and `gh` steps take `GH_TOKEN` from their own `env:`, so no job needs
the stored token. This checks every `actions/checkout` step under
`.github/workflows/` sets `persist-credentials: false` (a boolean or the string
`false`).

A step that does need the token says why, in a comment inside the step or in the
comment block directly above it, at the step's own indentation:

    # checkout-token: <why this step needs the stored token>

With no file arguments it checks every `*.yml` / `*.yaml` under
`.github/workflows/`. The workflows are parsed as YAML, not matched by regex, so
`with:` blocks, `uses:` pins and quoting do not matter. Comments are not part of
the parsed data, so the reason is found by line number from the parsed nodes.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"

# `uses: actions/checkout@<ref>`; the ref is a tag, branch or commit SHA.
CHECKOUT = re.compile(r"^actions/checkout(@\S*)?$", re.IGNORECASE)
# A reason needs some words after the marker, not just the marker.
REASON = re.compile(r"#\s*checkout-token:\s*\S+(\s+\S+){2,}")


def scalar(node: yaml.Node | None) -> str | None:
    return node.value if isinstance(node, yaml.ScalarNode) else None


def get(mapping: yaml.Node | None, key: str) -> list[yaml.Node]:
    """Every value under `key` (a duplicate key counts each time)."""
    if not isinstance(mapping, yaml.MappingNode):
        return []
    return [v for k, v in mapping.value if scalar(k) == key]


def last_line(node: yaml.Node) -> int:
    """The last source line (0-based) a scalar under `node` occupies.

    A collection's own end mark is the start of the next token, which can be
    the next step, so only scalars are measured.
    """
    if isinstance(node, yaml.MappingNode):
        return max([node.start_mark.line] + [last_line(c) for kv in node.value for c in kv])
    if isinstance(node, yaml.SequenceNode):
        return max([node.start_mark.line] + [last_line(c) for c in node.value])
    end = node.end_mark.line
    if node.end_mark.column == 0 and end > node.start_mark.line:
        end -= 1  # a block scalar ends at the start of the line after it
    return end


def indent(line: str) -> int:
    return len(line) - len(line.lstrip())


def has_reason(lines: list[str], step: yaml.MappingNode) -> bool:
    """Whether a `# checkout-token:` reason belongs to this step.

    Inside the step it can sit on any line. Above it, the comment block must
    start at the step's own list-item column, so a marker that ends the previous
    step (a trailing comment, or a line inside its `run: |` block) is indented
    deeper and does not count.
    """
    first, last = step.start_mark.line, last_line(step)
    column = indent(lines[first])
    above = first - 1
    while above >= 0 and lines[above].lstrip().startswith("#") and indent(lines[above]) == column:
        above -= 1
    span = lines[above + 1 : last + 1]
    return any(REASON.search(line) for line in span)


def is_false(node: yaml.Node) -> bool:
    return isinstance(node, yaml.ScalarNode) and node.value.strip().lower() == "false"


def check_text(text: str, name: str) -> list[str]:
    try:
        doc = yaml.compose(text, Loader=yaml.SafeLoader)
    except yaml.YAMLError as err:
        return [f"{name}: not valid YAML: {err}"]
    lines = text.splitlines()
    problems = []
    for jobs in get(doc, "jobs"):
        if not isinstance(jobs, yaml.MappingNode):
            continue
        for job_key, job in jobs.value:
            for steps in get(job, "steps"):
                if not isinstance(steps, yaml.SequenceNode):
                    continue
                for step in steps.value:
                    uses = [scalar(u) for u in get(step, "uses")]
                    if not any(u and CHECKOUT.match(u.strip()) for u in uses):
                        continue
                    values = [
                        v for w in get(step, "with") for v in get(w, "persist-credentials")
                    ]
                    if values and all(is_false(v) for v in values):
                        continue
                    if has_reason(lines, step):
                        continue
                    where = f"{name}:{step.start_mark.line + 1}"
                    problems.append(
                        f"{where}: job `{scalar(job_key)}`: `actions/checkout` does not set "
                        f"`persist-credentials: false`, so the job token stays in .git/config "
                        f"for every later step. Set it, or add a comment "
                        f"`# checkout-token: <why this step needs the token>` to the step"
                    )
    return problems


def main(argv: list[str]) -> int:
    if argv:
        paths = [Path(a) for a in argv]
    else:
        paths = sorted(p for ext in ("yml", "yaml") for p in WORKFLOWS.glob(f"*.{ext}"))
        if not paths:
            print(f"no workflows found under {WORKFLOWS}", file=sys.stderr)
            return 1
    problems = []
    for path in paths:
        problems += check_text(path.read_text(encoding="utf-8"), str(path.relative_to(ROOT) if path.is_relative_to(ROOT) else path))
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
