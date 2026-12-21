#!/usr/bin/env python3
"""Check committed relative links and Markdown heading fragments, not network uptime."""
from functools import lru_cache
from pathlib import Path
import html
import re
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parent.parent


def outside_fences(page):
    fence = None
    for number, line in enumerate(page.read_text(encoding="utf-8").splitlines(), 1):
        mark = re.match(r"^[ \t]{0,3}(`{3,}|~{3,})(.*)$", line)
        if mark:
            width, trailing = mark.groups()
            if fence is None:
                fence = width
            elif width[0] == fence[0] and len(width) >= len(fence) and not trailing.strip():
                fence = None
            continue
        if fence is None:
            yield number, line


def slug(title):
    title = re.sub(r"!?\[([^\]]+)\]\([^)]+\)", r"\1", title)
    title = html.unescape(re.sub(r"<[^>]*>", "", title))
    # Public docs use GitHub's ordinary ATX headings and explicit HTML IDs.
    return "".join("-" if char == " " else char for char in title.strip().lower()
                   if char.isalnum() or char in "_- ")


@lru_cache(maxsize=None)
def anchors(page):
    names = set()
    for _, line in outside_fences(page):
        headings = re.match(r"^[ \t]{0,3}#{1,6}\s+(.+?)(?:\s+#+\s*)?$", line)
        if headings:
            stem = slug(headings[1])
            label, n = stem, 1
            while label in names:
                label = f"{stem}-{n}"
                n += 1
            names.add(label)
        for explicit in re.finditer(r"""<a\s+[^>]*(?:id|name)=['"]([^'"]+)['"]""", line):
            names.add(explicit[1])
    return names


def main():
    pages = [ROOT / "README.md", ROOT / "CONTRIBUTING.md", ROOT / "docs/README.md"]
    pages += sorted((ROOT / "docs/guides").glob("*.md"))
    pages += sorted((ROOT / "docs/reference").rglob("*.md"))
    links, fragments = 0, 0
    errors = []
    for page in pages:
        for number, line in outside_fences(page):
            for match in re.finditer(r"\]\(([^\s)]+)\)", line):
                link = urlsplit(match[1])
                if link.scheme or link.netloc:
                    continue
                path = (page.parent / unquote(link.path)).resolve() if link.path else page
                links += 1
                if not path.is_relative_to(ROOT) or not path.exists():
                    errors.append(f"{page.relative_to(ROOT)}:{number}: {match[1]}")
                elif link.fragment and path.is_file() and path.suffix.lower() == ".md":
                    fragments += 1
                    if unquote(link.fragment) not in anchors(path):
                        errors.append(f"{page.relative_to(ROOT)}:{number}: missing heading fragment in {match[1]}")
    if errors:
        raise SystemExit("Broken relative documentation links:\n" + "\n".join(errors))
    print(f"{len(pages)} public Markdown pages, {links} relative links, {fragments} Markdown fragments verified.")


if __name__ == "__main__":
    main()
