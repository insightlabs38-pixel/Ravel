#!/usr/bin/env python3
"""Render the public command reference from a specific Ravel executable."""

import argparse
import difflib
import os
from pathlib import Path
import re
import subprocess
import tempfile


COMMAND = re.compile(r"^ {2}([a-z][a-z0-9-]*)(?:\s{2,}.*)?$")


def help_text(binary, path, cwd):
    env = os.environ.copy()
    env.update(NO_COLOR="1", CLICOLOR="0", TERM="dumb", COLUMNS="100")
    result = subprocess.run(
        [str(binary), *path, "--help"],
        cwd=cwd,
        env=env,
        check=True,
        encoding="utf-8",
        capture_output=True,
        timeout=20,
    )
    content = result.stdout
    # Cargo-built and unpacked binaries can have different file names.
    content = re.sub(r"(?m)^(Usage: )\S+", r"\1ravel", content)
    if not re.search(r"(?m)^Usage: ravel\b", content):
        raise ValueError(f"Unexpected help format for {path!r}")
    return content.rstrip()


def children(content):
    lines = content.splitlines()
    if "Commands:" not in lines:
        return
    for line in lines[lines.index("Commands:") + 1 :]:
        if not line.startswith("  "):
            break
        match = COMMAND.match(line)
        if not match:
            raise ValueError(f"Unexpected subcommand line: {line!r}")
        if match[1] != "help":
            yield match[1]


def tree(binary, path, cwd):
    content = help_text(binary, path, cwd)
    yield path, content
    for name in children(content):
        yield from tree(binary, (*path, name), cwd)


def code(content):
    fence = "`" * (1 + max([2, *map(len, re.findall(r"`+", content))]))
    return f"{fence}text\n{content}\n{fence}\n"


def reference(binary, profile, cwd):
    title = "# Command-line reference"
    metadata = (
        f"These pages reflect the {profile} executable used to generate them. "
        "Build features and the host can change the available commands and flags. "
        "Check `ravel build-info` and the installed command's `--help` before "
        "using an option that depends on networking, signing, or a task runner."
    )
    root = help_text(binary, (), cwd)
    index = [title, metadata, "## Global options and command families", code(root)]
    pages = {}
    for name in children(root):
        commands = list(tree(binary, (name,), cwd))
        link = f"{name}.md"
        index.append(f"- [`ravel {name}`]({link})")
        header = [f"# `ravel {name}`", "[Command index](index.md)", metadata]
        base_path, base_help = commands[0]
        assert base_path == (name,)
        header.append(code(base_help))
        sections = [f"## `ravel {' '.join(path)}`\n\n{code(content)}"
                    for path, content in commands[1:]]
        if sum(len(item.encode("utf-8")) for item in sections) <= 28_000:
            pages[link] = "\n\n".join(header + sections) + "\n"
            continue
        groups = []
        for (path, _), section in zip(commands[1:], sections):
            size = len(section.encode("utf-8"))
            if not groups or groups[-1][2] + size > 28_000:
                groups.append((path, [], 0))
            first, group, total = groups[-1]
            group.append(section)
            groups[-1] = first, group, total + size
        navigation = []
        for number, (first, group, _) in enumerate(groups, 1):
            child = f"{name}-{number}.md"
            navigation.append(f"- [Part {number}: `ravel {' '.join(first)}` onward]({child})")
            pages[child] = "\n\n".join([
                f"# `ravel {name}`, part {number}",
                f"[All `{name}` reference sections]({link})",
                *group,
            ]) + "\n"
        pages[link] = "\n\n".join(header) + "\n" + "\n".join(navigation) + "\n"
    pages["index.md"] = "\n\n".join(index[:4]) + "\n" + "\n".join(index[4:]) + "\n"
    return pages


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--profile", default="full Linux x86-64")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="ravel-cli-reference-") as cwd:
        pages = reference(binary, args.profile, cwd)
    args.output.mkdir(parents=True, exist_ok=True)
    if args.check:
        extra = sorted(p.name for p in args.output.glob("*.md") if p.name not in pages)
        if extra:
            raise SystemExit(f"Obsolete command pages: {', '.join(extra)}")
    changed = False
    for name, content in pages.items():
        path = args.output / name
        if args.check:
            old = path.read_text(encoding="utf-8") if path.exists() else ""
            if content != old:
                print("".join(difflib.unified_diff(old.splitlines(True),
                      content.splitlines(True), fromfile=name, tofile="generated")))
                changed = True
        else:
            path.write_text(content, encoding="utf-8", newline="\n")
    if changed:
        raise SystemExit("The checked-in command reference is out of date.")
    print(f"{len(pages) - 1} command families; {sum(s.count('Usage: ravel') for s in pages.values())} help pages")


if __name__ == "__main__":
    main()
