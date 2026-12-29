#!/usr/bin/env python3
"""Every file in crates/*/tests/it/ must be a `mod` of its main.rs, or cargo never compiles it."""
import glob, os, re, sys

bad = []
for main in glob.glob("crates/*/tests/it/main.rs") + glob.glob("vendor/*/tests/it/main.rs"):
    d = os.path.dirname(main)
    mods = set(re.findall(r"^\s*(?:pub\s+)?mod\s+(\w+)", open(main).read(), re.M))
    for e in sorted(os.listdir(d)):
        p = os.path.join(d, e)
        if e.endswith(".rs") and e != "main.rs" and e[:-3] not in mods:
            bad.append(p)
        elif os.path.isdir(p) and e not in mods and glob.glob(os.path.join(p, "*.rs")):
            bad.append(p)
for p in bad:
    print(f"test file not compiled (add `mod` to main.rs): {p}")
sys.exit(1 if bad else 0)
