"""Checks the engine against a real library before a release: the programs that installer/build.py has put together. Reads the videos only;
what it writes stays in tests/ and out of git.

  python tests/library_check.py names <folder>...   episodes that have nothing to be compared with although their season is there (seconds)
      --accept                                      the ones found now are known, report only new ones
  python tests/library_check.py times [--all]       times of real episodes against library_set.json (minutes)
  python tests/library_check.py gate                names, and whether this very engine passed `times`. hooks/pre-push asks before a v* tag

library_set.json: [{"file": ..., "credits": seconds or null, "intro": [start, end] or null, "quick": true}], from another program or checked by eye.
"""
import collections
import hashlib
import json
import os
import subprocess
import sys
import time
import urllib.error

import e2e_engine

HERE = os.path.dirname(os.path.abspath(__file__))
SET, TIMES, LIBRARY = (os.path.join(HERE, f"library_{n}.json") for n in ("set", "times", "names"))
CLOSE, ENOUGH = 1.0, 20                       # seconds; episodes that make a run count
RUST = os.path.join(e2e_engine.ROOT, "rust")
sys.path.insert(0, os.path.join(e2e_engine.ROOT, "engine"))


def engine_id():
    """Changes with every change to the engine."""
    h = hashlib.sha1()
    for name in sorted(os.listdir(e2e_engine.ENGINE)):
        with open(os.path.join(e2e_engine.ENGINE, name), "rb") as f:
            h.update(name.encode() + b"\0" + hashlib.file_digest(f, "sha1").digest())
    return h.hexdigest()


def newer():
    """What was changed since the programs were built."""
    built = os.path.getmtime(os.path.join(e2e_engine.ENGINE, "skipmark-server.exe"))
    files = [os.path.join(RUST, f) for f in ("Cargo.toml", "Cargo.lock", "build.rs")]
    files += [os.path.join(RUST, d, f) for d in ("src", "programs", "native") for f in os.listdir(os.path.join(RUST, d))]
    return [f for f in files if os.path.isfile(f) and os.path.getmtime(f) > built]


def load(path):
    if not os.path.isfile(path):
        return None
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def save(path, what):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(what, f, ensure_ascii=False, indent=1)


def near(files):
    """How many neighbours the engine finds for each file. Cargo builds what it asks from the code that is here now."""
    ask = ["cargo", "run", "--quiet", "--profile", "quick", "--manifest-path", os.path.join(RUST, "Cargo.toml"), "--example", "neighbours"]
    return [int(n) for n in subprocess.run(ask, input="\n".join(files), stdout=subprocess.PIPE, encoding="utf-8", check=True).stdout.split()]


def alone(folders):
    """(number of videos, those with fewer than two neighbours in a folder that holds three episodes of the season or more)"""
    import skipmark
    files = [os.path.join(d, f) for top in folders for d, _, names in os.walk(top) for f in names if os.path.splitext(f)[1].lower() in skipmark.VIDEO]
    keys, seasons = {f: skipmark.episode_key(f) for f in files}, collections.defaultdict(set)
    for f, key in keys.items():
        if key:
            seasons[os.path.dirname(f), key[0]].add(key[1])
    some = sorted(f for f, key in keys.items() if key and len(seasons[os.path.dirname(f), key[0]]) >= 3)
    return len(files), [f for f, n in zip(some, near(some), strict=True) if n < 2]


def names(folders=(), accept=False):
    """What is wrong, as lines."""
    kept = load(LIBRARY) or {"folders": [], "known": []}
    folders = [os.path.abspath(f) for f in folders] or kept["folders"]
    if not folders:
        return ["names: no library yet, run: python tests/library_check.py names <folder>..."]
    gone = [f for f in folders if not os.path.isdir(f)]
    if gone:
        return [f"names: {f} is not there" for f in gone]
    count, found = alone(folders)
    if not count:
        return ["names: no videos in " + ", ".join(folders)]
    known = found if accept else kept["known"]
    new = [f for f in found if f not in known]
    print(f"names: {count} videos, {len(found)} alone in their season, {len(new)} of them new")
    save(LIBRARY, {"folders": folders, "known": known})
    return [f"names: nothing to compare with any more: {f}" for f in new]


def tried(row, port):
    t, out = time.time(), {"file": row["file"], "off": {}}
    want, got = {}, {}
    try:
        r = e2e_engine.ask(port, "/analyze", {"path": row["file"], "credits": row.get("credits") is not None, "intros": bool(row.get("intro"))}, 3600)
        if row.get("credits") is not None:
            want["credits"], got["credits"] = row["credits"], r["credits"] and r["credits"]["start"]
        if row.get("intro"):
            want.update(intro_start=row["intro"][0], intro_end=row["intro"][1])
            got.update(intro_start=r["intro"] and r["intro"]["start"], intro_end=r["intro"] and r["intro"]["end"])
        out["off"] = {k: None if got[k] is None else round(got[k] - want[k], 3) for k in want}
        if r.get("failed"):
            out["error"] = "; ".join(r["notes"])[:200]
    except urllib.error.HTTPError as e:
        out["error"] = json.loads(e.read()).get("error", str(e))[:200]
    return {**out, "secs": round(time.time() - t, 1)}


def chosen(everything):
    rows = load(SET) or []
    return rows if everything else [r for r in rows if r.get("quick")]


def wrong(row):
    if row.get("error"):
        return "could not be read: " + row["error"]
    bad = [f"{k} {'was not found' if v is None else f'is {v:+.2f} s off'}" for k, v in row["off"].items() if v is None or abs(v) > CLOSE]
    return ", ".join(bad)


def times(everything=False):
    if not chosen(everything):
        return ["times: library_set.json has no episodes"]
    port, before, rows = e2e_engine.launch(), engine_id(), []
    for row in chosen(everything):
        rows.append(tried(row, port))
        print(f"{len(rows):4d}  {rows[-1]['secs']:6.1f} s  {os.path.basename(row['file'])}  {wrong(rows[-1]) or 'ok'}", flush=True)
    if engine_id() != before:
        return ["times: the engine was changed during the run"]
    save(TIMES, {"engine": before, "rows": rows})
    return measured()


def measured():
    """What is wrong with the last run of `times`."""
    if not os.path.isfile(os.path.join(e2e_engine.ENGINE, "skipmark-server.exe")):
        return ["times: the programs are not built, see installer/build.py"]
    if newer():
        return ["times: the programs are older than " + os.path.relpath(newer()[0], e2e_engine.ROOT) + ", build them again"]
    last = load(TIMES)
    if not last or last["engine"] != engine_id():
        return ["times: this engine was never tried on real episodes, run: python tests/library_check.py times"]
    if len(last["rows"]) < ENOUGH:
        return [f"times: only {len(last['rows'])} episodes were tried, {ENOUGH} are needed"]
    bad = [f"times: {os.path.basename(r['file'])}: {wrong(r)}" for r in last["rows"] if wrong(r)]
    print(f"times: {len(last['rows'])} real episodes, {len(bad)} more than {CLOSE:g} s off")
    return bad


def main(args):
    flags, rest = {a for a in args if a.startswith("--")}, [a for a in args if not a.startswith("--")]
    what = rest.pop(0) if rest else ""
    if what == "names":
        bad = names(rest, "--accept" in flags)
    elif what == "times":
        bad = times("--all" in flags)
    elif what == "gate":
        bad = names() + measured()
    else:
        raise SystemExit(__doc__)
    print("\n".join(["FAILED " + b for b in bad] or ["ok"]))
    return 1 if bad else 0


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.exit(main(sys.argv[1:]))
