#!/usr/bin/env python3
# Made by Anthony Kuzub — MIT Licence.
"""Checks every crate that LAB/manager/Cargo.lock names: its licence is a permissive one, and the public OSV (Open Source
Vulnerabilities) database, which carries the RustSec advisories, knows no fault in that version.

    python3 LAB/check-dependencies.py              licences and advisories (asks api.osv.dev, sends crate names only)
    python3 LAB/check-dependencies.py --no-network  licences only
"""
import json
import pathlib
import re
import subprocess
import sys
import urllib.request

MANIFEST = pathlib.Path(__file__).resolve().parent / "manager" / "Cargo.toml"
PERMISSIVE = {"MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "ISC", "BSD-2-Clause", "BSD-3-Clause", "Zlib", "Unicode-3.0", "Unlicense", "0BSD"}
QUESTIONS = "https://api.osv.dev/v1/querybatch"


def permitted(licence):
    """Tells if a licence expression can be met with permissive licences only: one side of each OR, all sides of each AND."""
    text = licence.replace("/", " OR ")
    if "(" in text:
        inner = re.sub(r"\(([^()]*)\)", lambda group: "MIT" if permitted(group.group(1)) else "refused", text)
        return permitted(inner)
    return any(all(part.strip() in PERMISSIVE for part in side.split(" AND ")) for side in text.split(" OR "))


def packages():
    """The crates of the lock file that come from elsewhere, as cargo describes them."""
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--manifest-path", str(MANIFEST)]
    listed = json.loads(subprocess.run(command, check=True, capture_output=True, text=True).stdout)
    return [package for package in listed["packages"] if package["source"]]


def advisories(crates):
    """The advisories known for each crate's version, by crate."""
    questions = [{"package": {"ecosystem": "crates.io", "name": crate["name"]}, "version": crate["version"]} for crate in crates]
    request = urllib.request.Request(QUESTIONS, json.dumps({"queries": questions}).encode(), {"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=30) as answer:
        results = json.load(answer)["results"]
    if len(results) != len(crates):
        raise SystemExit("the advisory database did not answer for every crate")
    return {crate["name"]: [entry["id"] for entry in result.get("vulns", [])] for crate, result in zip(crates, results)}


def main():
    crates = packages()
    known = {} if "--no-network" in sys.argv[1:] else advisories(crates)
    faults = 0
    for crate in crates:
        licence = crate["license"] or "none declared"
        problems = known.get(crate["name"], []) + ([] if permitted(licence) else ["licence not permitted"])
        faults += len(problems)
        print(f"{crate['name']} {crate['version']}: {licence}{' ✘ ' + ', '.join(problems) if problems else ''}")
    asked = "advisories not asked" if "--no-network" in sys.argv[1:] else "advisories asked"
    print(f"{len(crates)} crates, {faults} faults, {asked}")
    return 1 if faults or not crates else 0


if __name__ == "__main__":
    sys.exit(main())
