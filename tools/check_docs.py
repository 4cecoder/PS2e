#!/usr/bin/env python3
"""Check that every relative link in the Markdown files has a target, and that
docs/README.md lists every page."""
import glob
import os
import re
import sys

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))


def text(path):
    with open(path, encoding="utf-8") as f:
        return re.sub(r"^```.*?^```", "", f.read(), flags=re.S | re.M)


def anchors(path):
    heads = re.findall(r"^#+ (.*)$", text(path), re.M)
    return {re.sub(r"[^\w\- ]", "", h.lower()).strip().replace(" ", "-") for h in heads}


bad = []
pages = ["README.md", "AGENTS.md"] + sorted(glob.glob("docs/*.md"))
for page in pages:
    for link in re.findall(r"\]\(([^)\s]+)\)", text(page)):
        if re.match(r"[a-z]+:", link):
            continue
        path, _, anchor = link.partition("#")
        target = os.path.normpath(os.path.join(os.path.dirname(page), path)) if path else page
        if not os.path.exists(target):
            bad.append(f"{page}: {link}: no such file")
        elif anchor and anchor not in anchors(target):
            bad.append(f"{page}: {link}: no such heading")

index = text("docs/README.md")
for page in pages:
    name = os.path.basename(page)
    if page.startswith("docs/") and name != "README.md" and f"]({name})" not in index:
        bad.append(f"docs/README.md: {name} is not listed")

print("\n".join(bad) or f"{len(pages)} pages ok")
sys.exit(bool(bad))
