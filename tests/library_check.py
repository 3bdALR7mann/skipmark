"""Checks the engine against a real library before a release. Reads the videos only; what it writes stays in tests/ and out of git.

  python tests/library_check.py names <folder>...   episodes that have nothing to be compared with although their season is there (seconds)
      --accept                                      the ones found now are known, report only new ones
  python tests/library_check.py times [--all]       times of real episodes against library_set.json (minutes)
  python tests/library_check.py gate                names, and whether this very engine passed `times`. hooks/pre-push asks before a v* tag

library_set.json: [{"file": ..., "credits": seconds or null, "intro": [start, end] or null, "quick": true}], from another program or checked by eye.
"""
import collections
import glob
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
ENGINE = os.path.join(os.path.dirname(HERE), "engine")
SET, TIMES, LIBRARY = (os.path.join(HERE, f"library_{n}.json") for n in ("set", "times", "names"))
CLOSE, PARTS, ENOUGH = 1.0, 2, 20             # seconds; analyses side by side; episodes that make a run count
sys.path.insert(0, ENGINE)


def engine_id():
    """Changes with every change to the engine."""
    h = hashlib.sha1()
    for f in sorted(glob.glob(os.path.join(ENGINE, "*.py"))):
        with open(f, "rb") as code:
            h.update(os.path.basename(f).encode() + b"\0" + code.read().replace(b"\r\n", b"\n"))
    return h.hexdigest()


def load(path):
    if not os.path.isfile(path):
        return None
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def save(path, what):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(what, f, ensure_ascii=False, indent=1)


def alone(folders):
    """(number of videos, those with fewer than two neighbours in a folder that holds three episodes of the season or more)"""
    import skipmark
    real, listed = os.listdir, {}

    def once(d="."):                          # every folder is asked for again and again
        if d not in listed:
            listed[d] = real(d)
        return listed[d]
    files = [os.path.join(d, f) for top in folders for d, _, names in os.walk(top) for f in names if os.path.splitext(f)[1].lower() in skipmark.VIDEO]
    seasons = collections.defaultdict(set)
    for f in files:
        key = skipmark.episode_key(f)
        if key:
            seasons[os.path.dirname(f), key[0]].add(key[1])
    os.listdir = once
    try:
        return len(files), sorted(f for f in files if (key := skipmark.episode_key(f)) and len(seasons[os.path.dirname(f), key[0]]) >= 3
                                  and len(skipmark.neighbours(f)) < 2)
    finally:
        os.listdir = real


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


def worker(part, everything):
    import plex_credits
    from skipmark import analyze
    for row in chosen(everything)[part::PARTS]:
        t, out = time.time(), {"file": row["file"], "off": {}}
        try:
            r = analyze(row["file"], credits=row.get("credits") is not None, intros=bool(row.get("intro")))
            want = {"credits": row["credits"]} if row.get("credits") is not None else {}
            got = {"credits": r["credits"] and r["credits"]["start"]}
            if row.get("intro"):
                want.update(intro_start=row["intro"][0], intro_end=row["intro"][1])
                got.update(intro_start=r["intro"] and r["intro"]["start"], intro_end=r["intro"] and r["intro"]["end"])
            out["off"] = {k: None if got[k] is None else round(got[k] - want[k], 3) for k in want}
        except Exception as exc:
            out["error"] = str(exc)[:200]
        print(json.dumps({**out, "secs": round(time.time() - t, 1)}), flush=True)
    sys.stdout.flush()
    plex_credits.leave(0)


def chosen(everything):
    rows = load(SET) or []
    return rows if everything else [r for r in rows if r.get("quick")]


def wrong(row):
    if row.get("error"):
        return "could not be read: " + row["error"]
    bad = [f"{k} {'was not found' if v is None else f'is {v:+.2f} s off'}" for k, v in row["off"].items() if v is None or abs(v) > CLOSE]
    return ", ".join(bad)


def times(everything=False):
    before = engine_id()
    if not chosen(everything):
        return ["times: library_set.json has no episodes"]
    with tempfile.TemporaryDirectory(prefix="skipmark-times-", ignore_cleanup_errors=True) as cache:      # nothing from an older engine
        env = {**os.environ, "SKIPMARK_CACHE": cache, "PYTHONUTF8": "1"}
        parts = [subprocess.Popen([sys.executable, os.path.abspath(__file__), "worker", str(i), str(int(everything))], stdout=subprocess.PIPE,
                                  env=env, text=True, encoding="utf-8") for i in range(PARTS)]
        with ThreadPoolExecutor(PARTS) as readers:       # a pipe that nobody reads stops its worker
            rows = [json.loads(line) for out in readers.map(lambda p: p.communicate()[0], parts) for line in out.splitlines()]
    if len(rows) != len(chosen(everything)):
        return [f"times: only {len(rows)} of {len(chosen(everything))} episodes were answered"]
    if engine_id() != before:
        return ["times: the engine was changed during the run"]
    save(TIMES, {"engine": before, "rows": rows})
    return measured()


def measured():
    """What is wrong with the last run of `times`."""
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
    if what == "worker":
        return worker(int(rest[0]), rest[1] == "1")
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
