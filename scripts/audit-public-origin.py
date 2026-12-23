#!/usr/bin/env python3
"""List private files and inline test code present on origin/main history and tags."""
import fnmatch, subprocess, sys

PUBLIC_ALLOW = open("scripts/public-allowlist.txt").read().splitlines()
PRIVATE = [
    "*/tests/*", "tests/*", "*/test_*", "*/tests.rs", "*/_tests.rs", "*_test.rs", "*_tests.rs",
    "native-ui/src/runtime/golden/*", "native-ui/proptest-regressions/*", "scripts/*", ".github/*",
    "docs/*", "skills/*", "verification/*", "replacement/*", ".clang-format", "deny.toml",
]
def allowed(p):
    return any(fnmatch.fnmatch(p, a) or (a.endswith("/**") and p.startswith(a[:-3] + "/")) for a in PUBLIC_ALLOW) and not any(fnmatch.fnmatch(p, x) for x in PRIVATE)

def git(*args):
    return subprocess.check_output(["git", *args], text=True, errors="replace")

refs = ["origin/main"] + [t for t in git("tag").splitlines() if t]
seen = {}
for ref in refs:
    commits = git("rev-list", ref).splitlines()
    for c in commits:
        for p in git("ls-tree", "-r", "--name-only", c).splitlines():
            if p not in seen: seen[p] = set()
            if ref != "origin/main" and ref not in seen[p]: seen[p].add(ref)
        # inline test code in files that otherwise look public
        for p in git("ls-tree", "-r", "--name-only", c).splitlines():
            if not p.endswith((".rs", ".cpp", ".hpp", ".h", ".c")) or not allowed(p):
                continue
            blob = subprocess.check_output(["git", "show", f"{c}:{p}"], stderr=subprocess.DEVNULL)
            if any(m in blob for m in (b"#[cfg(test)]", b"#[test]", b"TEST(", b"--self-test")):
                seen.setdefault(p + " [inline test code]", set())
print(f"# Private inventory: origin/main history + tags {', '.join(refs[1:])}")
print(f"# Unique paths/items: {len([k for k in seen if not k.endswith('[inline test code]')])} private paths, {len([k for k in seen if k.endswith('[inline test code]')])} files with inline test code")
for p in sorted(seen):
    if not allowed(p) or p.endswith("[inline test code]"):
        tags = (" (" + ",".join(sorted(seen[p])) + ")") if seen[p] else ""
        print(p + tags)
