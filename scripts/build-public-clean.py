#!/usr/bin/env python3
"""Export an allowlisted, test-free public tree from HEAD, audit it, and build from a fresh clone."""
import fnmatch, pathlib, re, shutil, subprocess, sys, tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
ALLOW = [l.strip() for l in (ROOT / "scripts/public-allowlist.txt").read_text().splitlines() if l.strip() and not l.startswith("#")]
PRIVATE = [
    "*/tests/*", "tests/*", "*/test_*", "*/tests.rs", "*/_tests.rs", "*_test.rs", "*_tests.rs",
    "native-ui/src/runtime/golden/*", "native-ui/proptest-regressions/*", "scripts/*", ".github/*",
    "docs/*", "skills/*", "verification/*", "replacement/*", ".clang-format", "deny.toml",
]
def allowed(path):
    return any(fnmatch.fnmatch(path, p) or (p.endswith("/**") and path.startswith(p[:-3] + "/")) for p in ALLOW) and not any(fnmatch.fnmatch(path, p) for p in PRIVATE)

def tracked():
    return subprocess.check_output(["git", "-C", str(ROOT), "ls-files", "-z"]).decode().split("\0")[:-1]

def skip_ws_comments(b, i):
    while i < len(b):
        if b[i] in b" \t\r\n": i += 1
        elif b.startswith(b"//", i):
            j = b.find(b"\n", i); i = len(b) if j < 0 else j + 1
        elif b.startswith(b"/*", i):
            j = b.find(b"*/", i + 2); i = len(b) if j < 0 else j + 2
        else: break
    return i

def skip_string(b, i):
    q = b[i]; i += 1
    while i < len(b):
        if b[i] == 92: i += 2; continue
        if b[i] == q: return i + 1
        i += 1
    return i

def scan_delim(b, i, stop_chars):
    depth = 0; ins = None
    while i < len(b):
        c = b[i]
        if ins is not None:
            if c == 92: i += 2; continue
            if c == ins: ins = None
            i += 1; continue
        if b.startswith(b"//", i):
            j = b.find(b"\n", i); i = len(b) if j < 0 else j + 1; continue
        if b.startswith(b"/*", i):
            j = b.find(b"*/", i + 2); i = len(b) if j < 0 else j + 2; continue
        if c == 39 and not ((i+2 < len(b) and b[i+2] == 39) or (i+1 < len(b) and b[i+1] == 92)): i += 1; continue
        if c in (34, 39, 96): ins = c; i += 1; continue
        if c in b"([": depth += 1
        elif c in b")]": depth = max(0, depth - 1)
        elif depth == 0:
            if c == 123 and "{" in stop_chars:
                return i, "{"
            if chr(c) in stop_chars and c not in (123,125): return i, chr(c)
        i += 1
    return i, ""

def consume_braced(b, i):
    depth = 0; ins = None
    while i < len(b):
        c = b[i]
        if ins is not None:
            if c == 92: i += 2; continue
            if c == ins: ins = None
            i += 1; continue
        if b.startswith(b"//", i):
            j = b.find(b"\n", i); i = len(b) if j < 0 else j + 1; continue
        if b.startswith(b"/*", i):
            j = b.find(b"*/", i + 2); i = len(b) if j < 0 else j + 2; continue
        rm = re.match(rb'(?:br|rb|r)(#*)"', b[i:])
        if rm:
            end = b.find(b'"' + rm.group(1), i + rm.end()); i = len(b) if end < 0 else end + 1 + len(rm.group(1)); continue
        if c == 39 and not ((i+2 < len(b) and b[i+2] == 39) or (i+1 < len(b) and b[i+1] == 92)): i += 1; continue
        if c in (34, 39, 96): ins = c; i += 1; continue
        if c == 123: depth += 1
        elif c == 125:
            depth -= 1
            if depth == 0: return i + 1
        i += 1
    return i

def strip_rust(text):
    b = text.encode(); out = bytearray(); i = 0
    pat = re.compile(rb"#\[cfg\(test\)\]")
    keywords = (b"use", b"mod", b"fn", b"struct", b"enum", b"impl", b"const", b"static", b"type", b"trait", b"let", b"return", b"if", b"for", b"while", b"match", b"extern", b"unsafe")
    def is_field_start(k):
        m = re.match(rb"(?:pub(?:\([^)]*\))?\s+)?([A-Za-z_][A-Za-z0-9_]*)", b[k:])
        if not m: return False
        w = m.group(1)
        if w in keywords: return False
        q = k + m.end()
        while q < len(b) and b[q] in b" \t\r\n": q += 1
        return q < len(b) and b[q] == 58 and not b.startswith(b"::", q)
    while True:
        m = pat.search(b, i)
        if not m:
            out += b[i:]; break
        out += b[i:m.start()]; k = skip_ws_comments(b, m.end())
        while b.startswith(b"#[", k):
            depth = 1; j = k + 2
            while j < len(b) and depth:
                if b.startswith(b"//", j):
                    q = b.find(b"\n", j); j = len(b) if q < 0 else q + 1; continue
                if b[j] == 91: depth += 1
                elif b[j] == 93: depth -= 1
                j += 1
            k = skip_ws_comments(b, j)
        if is_field_start(k):
            q = k; depth = 0; ins = None
            while q < len(b):
                c = b[q]
                if ins is not None:
                    if c == 92: q += 2; continue
                    if c == ins: ins = None
                    q += 1; continue
                if b.startswith(b"//", q):
                    z = b.find(b"\n", q); q = len(b) if z < 0 else z + 1; continue
                if c == 39 and not ((q+2 < len(b) and b[q+2] == 39) or (q+1 < len(b) and b[q+1] == 92)): q += 1; continue
                if c in (34, 39, 96): ins = c; q += 1; continue
                if c in b"([{": depth += 1
                elif c in b")]}": depth = max(0, depth - 1)
                elif c == 44 and depth == 0: q += 1; break
                q += 1
            i = q
        else:
            # items ending in ';' (const/static/let/use/type) vs braced items
            mw = re.match(rb"(?:pub(?:\([^)]*\))?\s+)?([A-Za-z_][A-Za-z0-9_]*)", b[k:])
            first = mw.group(1) if mw else b""
            semicolon_item = first in (b"const", b"static", b"let", b"use", b"type")
            q = k; depth = 0; braces = 0; ins = None; hit = None
            while q < len(b):
                c = b[q]
                if ins is not None:
                    if c == 92: q += 2; continue
                    if c == ins: ins = None
                    q += 1; continue
                if b.startswith(b"//", q):
                    z = b.find(b"\n", q); q = len(b) if z < 0 else z + 1; continue
                if b.startswith(b"/*", q):
                    z = b.find(b"*/", q + 2); q = len(b) if z < 0 else z + 2; continue
                rm = re.match(rb'(?:br|rb|r)(#*)"', b[q:])
                if rm:
                    end = b.find(b'"' + rm.group(1), q + rm.end()); q = len(b) if end < 0 else end + 1 + len(rm.group(1)); continue
                if c == 39 and not ((q+2 < len(b) and b[q+2] == 39) or (q+1 < len(b) and b[q+1] == 92)): q += 1; continue
                if c in (34, 39, 96): ins = c; q += 1; continue
                if c in b"([": depth += 1
                elif c in b")]": depth = max(0, depth - 1)
                elif depth == 0 and c == 123:
                    if semicolon_item: braces += 1
                    else: hit = "{"; break
                elif depth == 0 and c == 125 and braces > 0: braces -= 1
                elif depth == 0 and braces == 0 and c == 59: hit = ";"; break
                q += 1
            if hit == "{":
                i = consume_braced(b, q)
            elif hit == ";":
                i = q + 1
            else:
                i = q
        while i < len(b) and b[i] in b" \t\r\n": i += 1
    return out.decode()

def export(dest):
    n = 0
    for p in tracked():
        if not allowed(p): continue
        data = subprocess.check_output(["git", "-C", str(ROOT), "show", f"HEAD:{p}"])
        if p.endswith(".rs"):
            data = strip_rust(data.decode()).encode()
        elif p == "native-ui/Cargo.toml":
            t = data.decode()
            t = re.sub(r"\n\[dev-dependencies\].*?(?=\n\[|\Z)", "\n", t, flags=re.S)
            data = t.encode()
        f = dest / p
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_bytes(data)
        n += 1
    subprocess.check_call(["cargo", "generate-lockfile", "--offline", "--manifest-path", str(dest / "native-ui/Cargo.toml")])
    return n

def audit(dest):
    bad = []
    for f in dest.rglob("*"):
        if not f.is_file(): continue
        p = f.relative_to(dest).as_posix()
        if not allowed(p): bad.append(p)
        if p.endswith(".rs") and "#[cfg(test)]" in f.read_text(errors="ignore"):
            bad.append(p + " (inline cfg(test))")
    if bad: raise SystemExit("public-clean audit failed:\n" + "\n".join(bad))

def main():
    work = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix="katwalk-public-"))
    if work.exists(): shutil.rmtree(work)
    work.mkdir(parents=True)
    n = export(work); audit(work)
    print(f"exported {n} files to {work}")
    src = work.parent / (work.name + "-src")
    fresh = work.parent / (work.name + "-fresh")
    for d in (src, fresh):
        if d.exists(): shutil.rmtree(d)
    shutil.copytree(work, src)
    subprocess.check_call(["git", "-C", str(src), "init", "-q"])
    subprocess.check_call(["git", "-C", str(src), "add", "."])
    subprocess.check_call(["git", "-C", str(src), "-c", "user.email=a@b", "-c", "user.name=a", "commit", "-qm", "public"])
    subprocess.check_call(["git", "clone", "-q", str(src), str(fresh)])
    subprocess.check_call(["cargo", "build", "--locked", "--release", "--offline", "--manifest-path", str(fresh / "native-ui/Cargo.toml")])
    subprocess.check_call(["make", "-C", str(fresh / "cpp-native"), "-j4", "all"])
    subprocess.check_call(["make", "-C", str(fresh / "openvr-driver")])
    if pathlib.Path("/tmp/vulkan-headers/include").exists():
        subprocess.check_call(["make", "-C", str(fresh / "openxr-driver"), "VULKAN=/tmp/vulkan-headers/include"])
    print(f"fresh clone build PASS: {fresh}")

if __name__ == "__main__": main()
