#!/usr/bin/env python3
"""Check public Markdown relative links, anchors and private markers."""
from __future__ import annotations

import re
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parent.parent
COMMUNITY = [
    ROOT / "README.md",
    ROOT / "INSTALL.md",
    ROOT / "CONTRIBUTING.md",
    ROOT / "CODE_OF_CONDUCT.md",
    ROOT / "SECURITY.md",
    ROOT / "SUPPORT.md",
    ROOT / "CHANGELOG.md",
    ROOT / "NOTICE.md",
]
CANDIDATES = sorted(
    COMMUNITY
    + list((ROOT / "docs").rglob("*.md"))
    + list((ROOT / ".github").rglob("*.md"))
)

# The literals are split so this file does not trip the repository privacy
# grep itself; the policy grep runs over every tracked file.
FORBIDDEN = [
    "/home/" "pedro",
    "/tmp/" "opencode",
    "rs-" "tint2",
    "Ha" "ila",
    "ha" "ila",
    "pedrodombrowski" "@gmail.com",
    "gh" "o_",
    "gh" "p_",
    "BEGIN OPENSSH " "PRIVATE KEY",
    "BEGIN RSA " "PRIVATE KEY",
    "TO" "DO",
    "T" "BD",
    "FIX" "ME",
]

LINK = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
HTML_REF = re.compile(r'(?:href|src)="([^"]+)"', re.IGNORECASE)
HEADING = re.compile(r"^#{1,6}\s+(.+?)\s*#*\s*$", re.MULTILINE)
EXPLICIT_ANCHOR = re.compile(r'<a\s+[^>]*(?:name|id)="([^"]+)"', re.IGNORECASE)
FENCE = re.compile(r"^[ \t]*(```|~~~).*?^[ \t]*\1[ \t]*$", re.MULTILINE | re.DOTALL)


def ignored_dirs() -> tuple[Path, ...]:
    """Directories kept out of the public tree by .gitignore."""
    ignore = ROOT / ".gitignore"
    if not ignore.is_file():
        return ()
    lines = (line.strip() for line in ignore.read_text(encoding="utf-8").splitlines())
    return tuple(
        ROOT / line.strip("/")
        for line in lines
        if line.startswith("/") and line.endswith("/")
    )


IGNORED_DIRS = ignored_dirs()


def is_ignored(path: Path) -> bool:
    return any(path.is_relative_to(directory) for directory in IGNORED_DIRS)


FILES = [path for path in CANDIDATES if not is_ignored(path)]
ANCHORS: dict[Path, set[str]] = {}


def body(text: str) -> str:
    return FENCE.sub("", text)


def slugify(heading: str) -> str:
    text = re.sub(r"<[^>]+>", "", heading)
    text = re.sub(r"[`*]", "", text).strip().lower()
    text = re.sub(r"[^\w\s-]", "", text, flags=re.UNICODE)
    return text.replace(" ", "-")


def anchors(path: Path) -> set[str]:
    if path not in ANCHORS:
        text = body(path.read_text(encoding="utf-8"))
        found: set[str] = set()
        counts: dict[str, int] = {}
        for heading in HEADING.findall(text):
            slug = slugify(heading)
            number = counts.get(slug, 0)
            counts[slug] = number + 1
            found.add(slug if number == 0 else f"{slug}-{number}")
        found.update(EXPLICIT_ANCHOR.findall(text))
        ANCHORS[path] = found
    return ANCHORS[path]


errors: list[str] = []

for path in FILES:
    raw = path.read_text(encoding="utf-8")
    text = body(raw)
    relative = path.relative_to(ROOT)
    for marker in FORBIDDEN:
        if marker in raw:
            errors.append(f"{relative}: forbidden marker {marker!r}")
    for link in LINK.findall(text) + HTML_REF.findall(text):
        target = link.strip().split()[0].strip("<>")
        if not target or target.startswith(("http://", "https://", "mailto:")):
            continue
        split = urlsplit(target)
        fragment = unquote(split.fragment)
        if target.startswith("#"):
            candidate = path
        else:
            relative_target = unquote(split.path)
            if not relative_target:
                continue
            candidate = (path.parent / relative_target).resolve()
            if not candidate.exists():
                errors.append(f"{relative}: missing link target {target!r}")
                continue
            if not candidate.is_relative_to(ROOT):
                errors.append(f"{relative}: link escapes repository: {target!r}")
                continue
        if fragment and candidate.is_file() and candidate.suffix.lower() == ".md":
            if fragment not in anchors(candidate):
                errors.append(f"{relative}: missing anchor {target!r}")

if errors:
    print("\n".join(errors), file=sys.stderr)
    print(f"check-docs: {len(errors)} error(s)", file=sys.stderr)
    sys.exit(1)
print(f"check-docs: {len(FILES)} files ok")
