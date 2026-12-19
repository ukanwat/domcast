#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES.md: the licence texts of everything the shipped binaries and packages
contain. Reads `cargo metadata` and the licence files in the local cargo registry, offline.

    python3 tools/notices.py            # write the file
    python3 tools/notices.py --check    # fail if it is out of date

Only what ends up in a build counts: normal dependencies of the CLI (all features, all platforms)
and of the two WASM crates. The npm packages have no dependencies outside this repo; the check
below fails if one gains any."""
import collections, glob, json, os, re, subprocess, sys

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
out = os.path.join(root, "THIRD_PARTY_NOTICES.md")
ROOTS = {"domcast-cli", "domcast-wasm", "domcast-cdp-wasm"}
NAMES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")
# A crate under several licences is used under the first of these it offers.
PREFER = ["MIT", "Apache-2.0", "BSD-3-Clause", "BSD-2-Clause", "ISC", "Zlib", "0BSD", "BSL-1.0", "Unicode-3.0", "MPL-2.0", "CC0-1.0", "Unlicense"]

meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--offline", "--all-features"], cwd=root, check=True, capture_output=True).stdout)
pkgs = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
members = set(meta["workspace_members"])
seen, todo = set(), [i for i in members if pkgs[i]["name"] in ROOTS]
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
crates = sorted((pkgs[i] for i in seen - members), key=lambda p: (p["name"], p["version"]))


def text(path):
    t = open(path, encoding="utf-8", errors="replace").read().replace("\r\n", "\n")
    return "\n".join(line.rstrip() for line in t.strip().split("\n"))


def files(d):
    return sorted(f for f in glob.glob(os.path.join(glob.escape(d), "*")) if os.path.isfile(f) and os.path.basename(f).upper().startswith(NAMES))


def chosen(p):
    """The licence files that apply: the preferred one of an OR, and every NOTICE."""
    fs, expr = files(os.path.dirname(p["manifest_path"])), (p["license"] or "").replace("/", " OR ")
    if " OR " in expr and " AND " not in expr:
        for want in PREFER:
            if want in expr:
                key = want.split("-")[0].upper()
                hit = [f for f in fs if key in os.path.basename(f).upper()]
                if hit:
                    return hit + [f for f in fs if os.path.basename(f).upper().startswith("NOTICE")]
    return fs


texts, bare = collections.OrderedDict(), []
def add(t, who):
    texts.setdefault(t, []).append(who)

for p in crates:
    fs = chosen(p)
    if not fs:
        bare.append(p)
    for f in fs:
        add(text(f), f'{p["name"]} {p["version"]}')

# C and C++ code built into the binaries
hb = os.path.join(root, "crates/domcast-opt/vendor/harfbuzz")
add(text(os.path.join(hb, "COPYING")), "HarfBuzz (crates/domcast-opt/vendor/harfbuzz)")
for f in glob.glob(os.path.join(hb, "**/ms-use/COPYING"), recursive=True):
    add(text(f), "HarfBuzz, Microsoft USE data")
for p in crates + [p for p in pkgs.values() if p["name"] == "vp9-src"]:  # sources bundled in crates (vp9-src: a build dependency)
    d = os.path.dirname(p["manifest_path"])
    for f in glob.glob(os.path.join(glob.escape(d), "*/**/*"), recursive=True):
        if "/test/" in f or "googletest" in f or "libwebm" in f:
            continue
        if os.path.isfile(f) and re.fullmatch(r"(LICEN[SC]E|COPYING|PATENTS)([.\-].*)?", os.path.basename(f), re.I) and re.search(r"vpx|vp9|opus", p["name"]):
            add(text(f), f'{os.path.relpath(f, d)} in {p["name"]} {p["version"]}')

# npm packages: nothing from outside
for f in glob.glob(os.path.join(root, "packages/*/package.json")):
    j = json.load(open(f))
    outside = [n for n in j.get("dependencies", {}) if not n.startswith("@domcast/")]
    if outside:
        sys.exit(f"{j['name']} depends on {outside}: add their notices here")

s = ["# Third-party notices", "", "domcast is MIT licensed (see LICENSE). Its binaries and WASM packages also contain the work below.", "Made by `tools/notices.py`; don't edit by hand.", "",
     f"The npm packages have no dependencies outside this repository. The WASM packages contain a subset of the crates listed here.", "", f"## Crates ({len(crates)})", "", "| Crate | Version | Licence |", "|---|---|---|"]
s += [f'| [{p["name"]}](https://crates.io/crates/{p["name"]}) | {p["version"]} | {p["license"] or "see its files"} |' for p in crates]
if bare:
    s += ["", "## Crates that ship no licence file", "", "Their packages name a licence but don't include its text. Authors are as stated in each package; the standard texts of these licences appear below for other crates.", ""]
    s += [f'- {p["name"]} {p["version"]}: {p["license"]}. {", ".join(re.sub(r" *<[^>]*>", "", a) for a in p["authors"]) or "The " + p["name"] + " authors"}. {p["repository"] or ""}'.rstrip() for p in bare]
mpl = [p["name"] for p in crates if p["license"] and "MPL-2.0" in p["license"] and " OR " not in p["license"].replace("/", " OR ")]
if mpl:
    s += ["", "## Source of MPL-2.0 crates", "", f'{", ".join(mpl)} are used unmodified. Their source is on crates.io under the name and version above.']
s += ["", "## Licence texts", ""]
for t, who in texts.items():
    fence = "````" if "```" in t else "```"
    s += [f'### {", ".join(sorted(set(who)))}', "", fence + "text", t, fence, ""]
new = "\n".join(s).rstrip() + "\n"
if "--check" in sys.argv:
    if not os.path.exists(out) or open(out, encoding="utf-8").read() != new:
        sys.exit("THIRD_PARTY_NOTICES.md is out of date: run python3 tools/notices.py")
    print("THIRD_PARTY_NOTICES.md is up to date")
else:
    open(out, "w", encoding="utf-8").write(new)
    print(f"{len(crates)} crates, {len(texts)} licence texts, {len(bare)} without a file, {len(new) // 1024} KB")
