#!/usr/bin/env python3
"""Every Cargo package must have a README.md declaring `Status: implemented|partial|stub`.

This mechanizes the project's honesty rule (docs/08): nothing may look finished by omission.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
bad = []
crates = [p.parent for p in ROOT.rglob("Cargo.toml") if "target" not in p.parts and "[package]" in p.read_text()]
for c in sorted(crates):
    readme = c / "README.md"
    rel = c.relative_to(ROOT)
    if not readme.exists():
        bad.append(f"{rel}: missing README.md")
    elif not re.search(r"^\*\*Status:\*\* (implemented|partial|stub)\b", readme.read_text(), re.M):
        bad.append(f"{rel}: README.md lacks a '**Status:** implemented|partial|stub' line")
    else:
        status = re.search(r"^\*\*Status:\*\* (\w+)", readme.read_text(), re.M).group(1)
        print(f"  {str(rel):20s} {status}")
if bad:
    print("\n".join("x " + b for b in bad))
    sys.exit(1)
print(f"OK: {len(crates)} crates declare status")
