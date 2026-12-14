#!/usr/bin/env python3
"""Scan release candidates for sensitive values, not schema/setting names."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
# Login (including POST authentication), read requests, generic outbox
# interfaces, and pure record mapping are deliberately not prohibited.
RULES = {
    "activity endpoint": rb"(?i)(?:/api/v[0-9]+/game/data[Rr]eporting|/game/data[Rr]eporting)\b",
    "activity transport module": rb"(?i)\bmod\s+cloud[_]sink\b|\bcloud[_]sink[.]rs\b",
    "activity configuration": rb"(?i)\breporting[.]json\b",
    "credential or private key": rb"(?i)(?:ghp_|github_pat_|AKIA|sk-live-)[A-Za-z0-9_-]{12,}|-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----",
    "bearer credential value": rb"(?i)\bBearer[ \t]+[A-Za-z0-9_.~+/=-]{16,}",
    "cookie credential value": rb"(?i)\b(?:set-cookie|cookie)[ \t]*:[ \t]*[A-Za-z0-9_.-]+=[A-Za-z0-9_.~+/=-]{16,}",
    "credential literal": rb"""(?i)\b(?:access[_-]?token|refresh[_-]?token|api[_-]?key|password|token|cookie)\s*["']?\s*[:=]\s*["']([A-Za-z0-9_.~+/=-]{12,})["']""",
}
COMPILED = {name: re.compile(pattern) for name, pattern in RULES.items()}
ACTIVITY_CODE = re.compile(rb"(?i)\b(?:(?:upload|submit|report)_(?:activity|steps|walk|session|game_record)|(?:activity|step|walk|session|game_record)_(?:upload|submit|report))(?:_[a-z0-9]+)*\b")
NETWORK_CODE = re.compile(rb'(?i)\b(?:curl|reqwest|ureq|http_client|TcpStream)\b|[.]post\s*[(]|"--request"\s*,\s*"POST"')
FIXTURE_VALUE = re.compile(rb"(?i)(?:fixture|synthetic|test-only|example|placeholder|dummy|fake|not-a-real|not-for-use)(?:[-_][a-z0-9_-]+)?$")


def findings(data, path=""):
    name = Path(path).name.lower()
    if name == "reporting" + ".json":
        yield "activity configuration", 1
    if name == "cloud" + "_sink.rs":
        yield "activity transport module", 1
    for label, pattern in COMPILED.items():
        for hit in pattern.finditer(data):
            if label == "credential literal" and FIXTURE_VALUE.fullmatch(hit.group(1)):
                continue
            yield label, data.count(b"\n", 0, hit.start()) + 1
    # Match a network operation with an activity-specific code identifier,
    # not arbitrary POSTs (login is a POST) or generic delivery mocks.
    if NETWORK_CODE.search(data):
        for hit in ACTIVITY_CODE.finditer(data):
            yield "activity transport code", data.count(b"\n", 0, hit.start()) + 1


def paths():
    if (ROOT / ".git").exists():
        result = subprocess.run(
            ["git", "-C", str(ROOT), "ls-files", "-co", "--exclude-standard", "-z"],
            check=True, stdout=subprocess.PIPE,
        )
        return sorted({ROOT / os.fsdecode(p) for p in result.stdout.split(b"\0") if p})
    # Source archive: inspect the files that are actually present.
    return sorted(p for p in ROOT.rglob("*") if p.is_file() or p.is_symlink())


def self_test():
    host = b"https://gatewayservice.katvr.com"
    # Every banned category is tested independently, including path-only
    # violations. The credential samples are fictional.
    banned = (
        ("endpoint", host + b"/api/v2/game/" + b"dataReporting", "", "activity endpoint"),
        ("transport", b'fn upload_' + b'activity() { Command::new("curl"); }', "", "activity transport code"),
        ("transport module", b"", "src/cloud" + "_sink.rs", "activity transport module"),
        ("config file", b"{}", "config/reporting" + ".json", "activity configuration"),
        ("config reference", b'path.join("reporting' + b'.json")', "", "activity configuration"),
        ("credential", b"Bearer " + b"z" * 24, "", "bearer credential value"),
        ("cookie", b"Cookie: fixture=" + b"z" * 24, "", "cookie credential value"),
        ("token", b'{"access_token":"' + b"z" * 24 + b'"}', "", "credential literal"),
        ("key", b"ghp_" + b"z" * 24, "", "credential or private key"),
    )
    for name, sample, path, expected in banned:
        assert expected in {label for label, _ in findings(sample, path)}, name
    allowed = (
        ("login POST", host + b'/api/v2/user/login; command.args(["--request", "POST", "--data-binary", "@-"]);'),
        ("own-account read", host + b'/api/v2/gateway/fitnessRankingBord?userId=fixture-user'),
        ("guest catalogue", host + b"/api/v1/game/categoryLists"),
        ("guest help", host + b"/api/v1/gateway/installationInstructions"),
        ("guest notification", host + b"/api/v1/gateway/deviceMessages"),
        ("vendor art", b"https://download.katvr.com/IOBusiness/gameIcon/fixture.png"),
        ("schema", b'{"userId":"fixture-user","deviceId":"fixture-device","receiverSn":"fixture-receiver","walkingSteps":3}'),
        ("test token", b'{"token":"fixture-only-value"}'),
        ("known digest test", b"900150983cd24fb0d6963f7d28e17f72"),
        ("generic trait", b"impl OutboxTransport for Mock { fn deliver(&mut self) {} }"),
        ("generic release checker", b"https://api.github.com/repos/example/example/releases/latest"),
    )
    for name, sample in allowed:
        assert not list(findings(sample)), name
    print(f"Boundary guard self-test: PASS ({len(allowed)} allowed, {len(banned)} banned fixtures)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    count = 0
    violations = 0
    for path in paths():
        if path.is_symlink():
            print(f"{path.relative_to(ROOT)}: symlink requires review", file=sys.stderr)
            violations += 1
            continue
        if not path.exists():
            continue  # scheduled deletion
        if not path.is_file():
            continue
        try:
            data = path.read_bytes()
        except OSError:
            print(f"{path.relative_to(ROOT)}: unreadable release candidate", file=sys.stderr)
            violations += 1
            continue
        count += 1
        for label, line in findings(data, str(path.relative_to(ROOT))):
            # Never echo a sensitive value.
            print(f"{path.relative_to(ROOT)}:{line}: {label}", file=sys.stderr)
            violations += 1
    print(f"Public boundary: {count} files, {violations} findings")
    return bool(violations)


if __name__ == "__main__":
    sys.exit(main())
