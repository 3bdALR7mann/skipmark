"""Does the Rust engine compute the same as the Python one? The same input goes to both, and the answers must be equal to the last bit.

    python tests/port_check.py [seconds for each part] [name of a part ...]

PORT_SEED: the first seed. PORT_LINES: a file for the lines of the Python engine that no comparison has reached.
PORT_STOP: end at the first difference.
"""
import argparse
import contextlib
import functools
import importlib
import io
import json
import os
import struct
import subprocess
import sys
import tempfile
import time

import cv2
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "engine"))
EXE = os.environ.get("PORT_EXE") or os.path.join(ROOT, "rust", "target", "quick", "examples", "port.exe" if os.name == "nt" else "port")


def pack(v):
    if v is None:
        return b"n"
    if isinstance(v, (bool, np.bool_)):
        return b"i" + struct.pack("<q", int(v))
    if isinstance(v, (int, np.integer)):
        return b"i" + struct.pack("<q", int(v))
    if isinstance(v, (float, np.floating)):
        return b"f" + struct.pack("<d", float(v))
    if isinstance(v, str):
        b = v.encode("utf-8")
        return b"s" + struct.pack("<I", len(b)) + b
    if isinstance(v, np.ndarray):
        b = np.ascontiguousarray(v).tobytes()
        return b"a" + v.dtype.char.encode() + struct.pack(f"<I{v.ndim}I", v.ndim, *v.shape) + struct.pack("<I", len(b)) + b
    return b"l" + struct.pack("<I", len(v)) + b"".join(pack(x) for x in v)


def unpack(b, at=0):
    kind = b[at:at + 1]
    at += 1
    if kind == b"n":
        return None, at
    if kind == b"i":
        return struct.unpack_from("<q", b, at)[0], at + 8
    if kind == b"f":
        return struct.unpack_from("<d", b, at)[0], at + 8
    if kind == b"s":
        n = struct.unpack_from("<I", b, at)[0]
        return b[at + 4:at + 4 + n].decode("utf-8"), at + 4 + n
    if kind == b"a":
        char = b[at:at + 1].decode()
        dims = struct.unpack_from("<I", b, at + 1)[0]
        shape = struct.unpack_from(f"<{dims}I", b, at + 5)
        at += 5 + 4 * dims
        n = struct.unpack_from("<I", b, at)[0]
        return np.frombuffer(b, np.dtype(char), n // np.dtype(char).itemsize, at + 4).reshape(shape), at + 4 + n
    n = struct.unpack_from("<I", b, at)[0]
    at, out = at + 4, []
    for _ in range(n):
        v, at = unpack(b, at)
        out.append(v)
    return out, at


class Port:
    def __init__(self):
        self.p = subprocess.Popen([EXE], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def __call__(self, name, *args):
        b = pack([name, *args])
        self.p.stdin.write(struct.pack("<I", len(b)) + b)
        self.p.stdin.flush()
        head = self.p.stdout.read(4)
        if len(head) < 4:
            raise RuntimeError(f"the Rust side ended at {name}")
        return unpack(self.p.stdout.read(struct.unpack("<I", head)[0]))[0]

    def close(self):
        self.p.stdin.close()
        self.p.wait()


def equal(a, b):
    """The same to the last bit; lists and tuples, True and 1, numpy and plain numbers count as the same."""
    if a is None or b is None:
        return a is None and b is None
    if isinstance(a, np.ndarray) and a.ndim or isinstance(b, np.ndarray) and b.ndim:
        a, b = np.asarray(a), np.asarray(b)
        return a.shape == b.shape and bool((a == b).all())
    if isinstance(a, (list, tuple)):
        b = b.tolist() if isinstance(b, np.ndarray) else b
        return isinstance(b, (list, tuple)) and len(a) == len(b) and all(equal(x, y) for x, y in zip(a, b))
    if isinstance(a, str) or isinstance(b, str):
        return a == b
    return float(a) == float(b)


PARTS = {}


def part(f):
    PARTS[f.__name__] = f
    return f


def short(v):
    if isinstance(v, np.ndarray):
        return f"<{v.dtype} {v.shape}>"
    return repr(v)[:200]


class Checker:
    def __init__(self, port):
        self.port, self.n, self.bad, self.seed = port, 0, 0, 0

    def __call__(self, name, want, *args):
        got = self.port(name, *args)
        self.n += 1
        if not equal(want, got):
            self.bad += 1
            if self.bad <= 5:
                print(f"    {name} (seed {self.seed}): Python {short(want)} Rust {short(got)} input {[short(a)[:90] for a in args]}")
        return got


def picture(rng, h, w, channels=0):
    """Something like a frame: plain, noise, a smooth scene, lettering on black, bars."""
    shape = (h, w, channels) if channels else (h, w)
    kind = rng.integers(7)
    if kind == 0:
        return np.full(shape, rng.integers(256), np.uint8)
    if kind == 1:
        return rng.integers(0, 256, shape, np.uint8)
    if kind == 2:
        return rng.integers(0, int(rng.integers(2, 40)), shape, np.uint8)
    y, x = np.mgrid[:h, :w]
    a = 127 + 120 * np.sin(x / rng.uniform(3, 30) + rng.uniform(0, 6)) * np.cos(y / rng.uniform(3, 30))
    if kind == 3:
        a = a * rng.uniform(0.05, 1)
    if kind >= 4:
        a = np.where(rng.random((h // 4 + 1, w // 4 + 1)).repeat(4, 0).repeat(4, 1)[:h, :w] > rng.uniform(0.5, 0.99), rng.integers(40, 256), rng.integers(0, 20))
    if channels:
        a = np.stack([a * rng.uniform(0.3, 1) for _ in range(channels)], -1)
    a = np.clip(a + rng.integers(-3, 4, shape) * (kind != 5), 0, 255).astype(np.uint8)
    if rng.random() < 0.4:
        bar = int(rng.integers(1, max(2, h // 3)))
        a[:bar] = a[h - bar:] = int(rng.integers(0, 6))
    return a


@part
def numbers(check, rng):
    n = int(rng.choice([1, 2, 7, 8, 9, 63, 127, 128, 129, 200, 576, 2304, 8192, 8193, 14400, 20000]))
    a = (rng.normal(0, rng.uniform(0.1, 90), n)).astype(np.float32)
    check("sum32", a.sum(), a)
    two = np.stack([a, a[::-1]])
    check("sum32", two.sum(1)[0], a)
    check("spread32", [a.mean(), a.std()], a)
    check("spread32", [two.mean(1)[1], two.std(1)[1]], a[::-1].copy())
    d = rng.normal(0, 1, n)
    check("sum64", d.sum(), d)
    check("percentile", np.percentile(d, 25), d, 25)
    check("percentile", np.percentile(d, 98), d, 98)
    check("median", np.median(d), d)
    u = rng.integers(0, int(rng.integers(1, 256)), n, np.uint8)
    if n == 14400:
        check("std_of", u.reshape(90, 160).std(), u)
    check("std_of", np.stack([u, u]).std(1)[1], u)
    f = u.astype(np.float32)
    for q in (2, 25, 50, 75, 80, 90, 98):
        check("percentile_u8", np.percentile(u, q), u, q)
        check("percentile_u8", np.percentile(u.astype(np.int16)[None], q, axis=1)[0], u, q)
        check("percentile_u8", np.percentile(f, (q, 50))[0], u, q)
        check("percentile_u8_single", np.percentile(f, q), u, q)
    check("median_u8", np.median(u), u)
    check("median_u8", np.median(f), u)
    x = float(rng.choice([rng.uniform(0, 5000), rng.integers(0, 80000) / 16, rng.integers(0, 80000) / 12, rng.uniform(0, 0.01), -rng.uniform(0, 1)]))
    check("round3", round(x, 3), x)
    check("thousandths", int(f"{x:.3f}".replace(".", "")), x)


@part
def logs(check, rng):
    """Every share a level can have in a picture of the sizes that occur."""
    total = int(rng.choice([640 * 360 * 3, 320 * 569, 320 * 320, 320 * 426, 320 * 768, 320 * 592, 480 * 320, 320 * 853]))
    n = np.arange(1, total + 1, dtype=np.float64) / float(total)
    check("logs", np.log(n), n)


@part
def pictures(check, rng):
    h, w = (90, 160) if rng.random() < 0.5 else (int(rng.integers(1, 37)), int(rng.integers(1, 65)))
    a = picture(rng, max(h, 4), max(w, 4))
    for side in (3, 5):
        check("blur", cv2.blur(a.astype(np.float32), (side, side)), a, side)
    mask = a > int(rng.integers(0, 256))
    for by in (2, 3, 4):
        check("grow", cv2.dilate(mask.astype(np.uint8), np.ones((2 * by + 1, 2 * by + 1), np.uint8)), mask.astype(np.uint8), by)


@part
def colours(check, rng):
    import credits
    a = picture(rng, 360, 640, 3)
    check("entropy", credits.entropy(a), a)
    check("tenth", cv2.resize(cv2.cvtColor(a, cv2.COLOR_BGR2GRAY), (64, 36), interpolation=cv2.INTER_AREA), a)
    check("blob", cv2.dnn.blobFromImage(a, 1.0, (640, 352), (123.68, 116.78, 103.94), True, False), a, 640, 352, 123.68, 116.78, 103.94)
    w, h = [(569, 320), (320, 320), (427, 320), (768, 320), (320, 569), (764, 320), (512, 320), (571, 322)][rng.integers(8)]
    b = picture(rng, h, w, 3)
    check("blob", cv2.dnn.blobFromImage(b, 1.0, (320, 320), (100, 40, 0), True, False), b, 320, 320, 100, 40, 0)


def lines_seen():
    """Notes which lines of the Python engine run. Returns a function that gives those that never did."""
    seen, folder, watch = set(), os.path.join(ROOT, "engine"), sys.monitoring

    def line(code, n):
        if code.co_filename.startswith(folder):
            seen.add((os.path.basename(code.co_filename), n))
        return watch.DISABLE
    watch.use_tool_id(3, "port_check")
    watch.register_callback(3, watch.events.LINE, line)
    watch.set_events(3, watch.events.LINE)

    def missing():
        out = {}
        for name in ("intro", "refine", "shared", "slides", "titles", "credits", "plex_credits", "skipmark"):
            path = os.path.join(folder, name + ".py")
            with open(path, encoding="utf-8") as f:
                todo, every = [compile(f.read(), path, "exec")], set()
            while todo:
                code = todo.pop()
                todo += [c for c in code.co_consts if hasattr(c, "co_lines")]
                every |= {n for _, _, n in code.co_lines() if n and n != code.co_firstlineno}
            out[name] = sorted(n for n in every if (name + ".py", n) not in seen)
        return out
    return missing


def world():
    """The made up films, one world for all parts."""
    global WORLD
    if WORLD is None:
        import port_world
        WORLD = port_world.World()
    return WORLD


WORLD = None


def tried(work):
    try:
        return work()
    except RuntimeError as exc:
        return ["error", str(exc)]


def found(r):
    if r is None:
        return None
    return [r["start"], r["end"], r["confidence"], r["method"], r["card_end"] if "card_end" in r else r["segments"] if "segments" in r else r.get("plex_style")]


def noted(work):
    notes = []
    got = tried(lambda: work(lambda exc: notes.append(str(exc))))
    return [got if isinstance(got, list) else found(got), notes]


@part
def small(check, rng):
    import intro
    import refine
    import shared
    n = int(rng.integers(1, 40))
    a = rng.uniform(0, 1, n) * 10.0 ** rng.integers(-3, 4)
    check("total", sum(a.tolist()), a)
    f = a.astype(np.float32)
    for q in (25, 80):
        check("percentile32", np.percentile(f, q), f, q)
    on = rng.random(n) < rng.random()
    for width in (5, 7):
        check("near", np.convolve(on, np.ones(width), "same") > 0, on.astype(np.uint8), width)
    same = np.repeat(rng.random(int(rng.integers(1, 14))) < 0.6, rng.integers(1, 60)) ^ (rng.random() < 0.3)
    same = same ^ (rng.random(len(same)) < rng.choice([0, 0.05, 0.2]))
    fps, near = int(rng.choice([5, 10])), float(rng.uniform(-5, len(same) + 5))
    check("last_equal", [shared.first_equal(same, fps), shared.last_equal(same, fps, near)], same.astype(np.uint8), fps, near)
    votes = np.round(rng.uniform(0, rng.choice([1, 3, 9]), int(rng.integers(0, 7))), 1)
    asked = int(rng.integers(0, 9))
    check("agreed", shared.agreed(votes.tolist(), asked), votes, asked)
    k = int(rng.integers(20, 200))
    each = [[tuple(sorted(int(v) for v in rng.integers(0, 2000, 2))) for _ in range(rng.integers(0, 4))] for _ in range(rng.integers(0, 8))]
    for bridge in (True, False):
        check("consensus", intro.consensus(each, 2000 + k, bridge), each, 2000 + k, bridge)


@part
def sounds(check, rng):
    import intro
    import skipmark
    from port_world import heard_again, lay, noise
    songs = [noise(rng, rng.integers(20, 700)) for _ in range(2)]
    all_ = []
    for _ in range(int(rng.integers(3, 8))):
        a = noise(rng, rng.integers(1, 3000))
        for song in songs:
            if rng.random() < 0.8:
                piece = heard_again(rng, song)
                if rng.random() < 0.4:           # two pieces of it with something else between them
                    k, gap = int(rng.integers(0, len(piece))), int(rng.integers(20, 140))
                    piece[k:k + gap] = noise(rng, len(piece[k:k + gap]))
                lay(a, piece, rng.integers(-60, max(1, len(a))))
        if rng.random() < 0.3:
            k = int(rng.integers(0, len(a)))
            a[k:k + int(rng.integers(1, 90))] = 7
        all_.append(a)
    me, others = all_[0], all_[1:]
    each = []
    for b in others:
        check("candidate_shifts", intro.candidate_shifts(me, b), me, b)
        check("compare", intro.compare(me, b), me, b)
        each.append(intro.exact_runs(me, b))
        check("exact_runs", each[-1], me, b)
    for bridge in (True, False):
        check("consensus", intro.consensus(each, len(me), bridge), each, len(me), bridge)
    for few in (others, others[:int(rng.integers(0, len(others) + 1))]):
        check("tail_runs", skipmark.tail_runs(me, few), me, few)


@part
def readings(check, rng):
    """The first detector on rows of readings, and what it measures in a picture."""
    import plex_credits
    rows = []
    for _ in range(int(rng.integers(1, 12))):
        kind, ent, n, x, y = rng.integers(4), rng.uniform(0.1, 1), int(rng.integers(0, 90)), rng.uniform(0, 1), rng.uniform(0, 1)
        for _ in range(int(rng.integers(1, 40))):
            if kind == 0:
                rows.append((rng.uniform(0, 0.25), rng.uniform(0, 1), int(rng.integers(0, 60)), rng.uniform(0, 1), rng.uniform(0, 1)))
            elif kind == 1:
                rows.append((ent, rng.uniform(0, 1), n, x, y))
            elif kind == 2:
                rows.append((rng.uniform(0.2, 1), rng.uniform(0, 0.7), int(rng.integers(0, 14)), rng.uniform(0, 1), rng.uniform(0, 1)))
            else:
                rows.append((rng.uniform(0.4, 0.9), rng.uniform(0, 1), int(rng.integers(5, 120)), rng.uniform(0.2, 0.8), rng.uniform(0.2, 0.8)))
    frames = [{"i": k + 1, "t": k * 2000, "ent": r[0], "peak": r[1], "n": r[2], "x": r[3], "y": r[4]} for k, r in enumerate(rows)]
    check("segment", plex_credits.segment(frames), np.array(rows, np.float64))
    if rng.random() < 0.05:
        a = picture(rng, 320, int(rng.choice([320, 427, 569])), 3)
        got = np.where(rng.random((80, 80)) < rng.choice([0, 0.01, 0.4]), 0.9995, 0.5).astype(np.float32)
        before = plex_credits.scores, plex_credits.cv2, plex_credits.np
        try:
            import types
            plex_credits.scores = lambda blob: got
            plex_credits.cv2 = types.SimpleNamespace(imdecode=lambda *_: a, IMREAD_COLOR=1, dnn=types.SimpleNamespace(blobFromImage=lambda *_: None))
            plex_credits.np = types.SimpleNamespace(fromfile=lambda *_, **__: None, bincount=np.bincount, log=np.log, nonzero=np.nonzero, uint8=np.uint8, float64=np.float64)
            check("measure", PLEX_MEASURE("x"), a, got)
        finally:
            plex_credits.scores, plex_credits.cv2, plex_credits.np = before


@part
def rows(check, rng):
    """Clips of the library, as slides.py and refine.py look at them."""
    import port_world
    import refine
    import shared
    import slides
    if not rows.__dict__ or rng.random() < 0.02:
        rows.library = port_world.library(rng)
    lib = rows.library
    film = port_world.Film(lib, rng)
    kind = rng.integers(4)
    if kind == 0:
        film.story(rng.uniform(1, 30))
    if kind == 1 or rng.random() < 0.3:
        film.black(rng.uniform(0, 2))
        port_world.montage(rng, lib, film, rng.random() < 0.6)
    if kind == 2:
        while film.now < 30:
            film.put(port_world.ring(film.pick(lib.scenes + lib.barred), int(rng.uniform(0.3, 2) * 24)))
    if kind == 3 or not film.line:
        film.line += port_world.sequence(rng, lib, rng.uniform(1, 20))
    line = lib.numbers(film.line)
    lib.settle()
    fps = 10
    a = lib.bars[line[np.arange(int(film.now * fps)) * 24 // fps]]
    got = slides.rows_of(a, detail=True)
    check("rows_of", [got["frozen"], got["dissolve"]], a)
    check("quick_cuts", slides.quick_cuts(a), a)
    check("black_frames", slides.black_frames(a), a)
    check("barred", slides.barred(a) if len(a) else [], a)
    t = lib.tiny[line[np.arange(int(film.now * 12)) * 2]]
    check("events", refine.events(t.astype(np.int16)), t)
    n = len(a) - 3
    few = a[:int(rng.integers(0, 40))]
    got = slides.rows_of(few, detail=True)
    check("rows_of", [got["frozen"], got["dissolve"]], few)
    check("quick_cuts", slides.quick_cuts(few), few)
    if n > 0:
        check("alike", shared.alike(a[:n], a[3:]), a[:n], a[3:].copy(), 0)
        check("alike", shared.alike(shared.soften(a[:n]), shared.soften(a[3:]), any_tone=True), a[:n], a[3:].copy(), 1)


def steps(check, rng, w, season, times=6):
    """Single steps near the places that matter."""
    import refine
    import shared
    import slides
    import titles
    me, near, path, dur = season.films[0], list(range(1, len(season.films))), w.paths[0], season.films[0].duration
    tails = [(w.paths[k], *season.films[k].tail) for k in near if season.films[k].tail is not None]
    for _ in range(times):
        t = float(rng.choice([*me.marks, *me.marks, rng.uniform(0, 5)])) + float(rng.choice([0, rng.normal(0, 0.5), rng.normal(0, 4)]))
        t = max(0.0, t) if rng.random() < 0.97 else dur + 1
        u = t + float(rng.choice([rng.uniform(0.5, 9), rng.uniform(5, 60)]))
        pairs = [(k, float(rng.choice(season.films[k].marks)) - float(rng.choice(me.marks)) if rng.random() < 0.2 else
                  season.films[k].marks[min(me.marks.index(min(me.marks, key=lambda m: abs(m - t))), len(season.films[k].marks) - 1)] - min(me.marks, key=lambda m: abs(m - t)) + rng.uniform(-0.1, 0.1))
                 for k in near[:int(rng.integers(1, len(near) + 1))]]
        there = [(w.paths[k], shift) for k, shift in pairs]
        side, exact = str(rng.choice(["start", "end"])), bool(rng.random() < 0.5)
        check("opening_edge", tried(lambda: refine.opening_edge(path, t, side, dur, exact, there)), 0, t, side, dur, exact, pairs)
        check("snap", tried(lambda: refine.snap(path, t, side, dur)), 0, t, side, dur)
        check("fade_in", tried(lambda: refine.fade_in(path, t)), 0, t)
        check("card_start", tried(lambda: refine.card_start(path, t)), 0, t)
        check("dark_scene", tried(lambda: refine.dark_scene(path, t, u)), 0, t, u)
        inside = bool(rng.random() < 0.7)
        check("shared_card", tried(lambda: refine.shared_card(path, t, there, inside=inside)), 0, t, pairs, inside)
        why, until = str(rng.choice(["black", "cut", "audio"])), u + float(rng.uniform(-1, 3))
        v = t + float(rng.uniform(0.8, 8.2))
        check("same_moment", tried(lambda: refine.same_moment(path, t, v, why, there, until)), 0, t, v, why, pairs, until)
        check("opening_start", tried(lambda: shared.opening_start(path, t, there)), 0, t, pairs)
        check("opening_last", tried(lambda: shared.opening_last(path, t, there)), 0, t, pairs)
        asked = len(there) + int(rng.integers(0, 2))
        check("same_opening", tried(lambda: [w.number[f] for f in shared.same_opening(path, t, u, there, asked)]), 0, t, u, pairs, asked)
        check("own_picture", tried(lambda: shared.own_picture(path, t, u)), 0, t, u)
        check("black_until", tried(lambda: shared.black_until(path, t, u)), 0, t, u)
        check("shared_cut", tried(lambda: shared.shared_cut(path, t, there)), 0, t, pairs)
        check("behind_the_scenes", tried(lambda: slides.behind_the_scenes(path, t)), 0, t)
        check("scene_between", tried(lambda: slides.scene_between(path, t, v)), 0, t, v)
        if me.tail:
            def start():
                got = shared.shared_start(path, dur, me.tail, tails, t)
                return got and [got[0], [(w.number[f], shift) for f, shift in got[1]]]
            check("shared_start", tried(start), 0, near, t)
        check("next_card", tried(lambda: titles.next_card(path, t)), 0, t)
        with_card = bool(rng.random() < 0.5)
        check("plain_around", tried(lambda: titles.plain_around(path, t, min(u, t + 9), with_card)), 0, t, min(u, t + 9), with_card)


@part
def stories(check, rng, only_whole=False):
    """Whole seasons: every answer and every note, and single steps near the places that matter."""
    import intro
    import port_world
    import refine
    import shared
    import skipmark
    import slides
    import titles
    w = world()
    if not stories.__dict__ or rng.random() < 0.04:
        stories.library = port_world.library(rng)
    season = port_world.Season(rng, stories.library)
    w.load(check.port, season)
    me, near = season.films[0], list(range(1, len(season.films)))
    path, others = w.paths[0], [w.paths[k] for k in near]
    dur = me.duration
    heads = [(w.paths[k], season.films[k].sound) for k in near if season.films[k].sound is not None]
    tails = [(w.paths[k], *season.films[k].tail) for k in near if season.films[k].tail is not None]
    runs = [(me.tail[0] + s, me.tail[0] + e, share) for s, e, share in skipmark.tail_runs(me.tail[1], [b for *_, b in tails])] if me.tail else []
    tell = lambda name, want, *args: check(name, want, *args)
    tell("find_opening", noted(lambda report: skipmark.find_opening(path, dur, me.sound, heads, others, report)), 0, near)
    tell("refined_credits", noted(lambda report: skipmark.refined_credits(path, dur, runs, me.tail, tails, others, report)), 0, near, runs)
    tell("find_credits", tried(lambda: found(skipmark.find_credits(path, dur))), 0)
    if only_whole:
        return
    w.forget()
    check.port("forget")
    tell("find_title", noted(lambda report: titles.find_title(path, others, report)), 0, near)
    tell("late_rows", tried(lambda: [slides.late_rows(path)[kind] for kind in ("frozen", "dissolve")]), 0)
    steps(check, rng, w, season)


@part
def openings(check, rng):
    """Openings of short films, and the single steps around them."""
    import port_world
    import skipmark
    w = world()
    if not openings.__dict__ or rng.random() < 0.03:
        openings.library = port_world.library(rng)
    season = port_world.Openings(rng, openings.library)
    w.load(check.port, season)
    me, near = season.films[0], list(range(1, len(season.films)))
    heads, others = [(w.paths[k], season.films[k].sound) for k in near], [w.paths[k] for k in near]
    check("find_opening", noted(lambda report: skipmark.find_opening(w.paths[0], me.duration, me.sound, heads, others, report)), 0, near)
    steps(check, rng, w, season, 2)


@part
def strips(check, rng):
    """The search for the first name and the last one, second by second."""
    import credits
    import port_world
    w = world()
    if not strips.__dict__ or rng.random() < 0.02:
        strips.library = port_world.Looks(rng)
    season = port_world.Strips(rng, strips.library)
    w.load(check.port, season)
    me, near = season.films[0], list(range(1, len(season.films)))
    path, dur = w.paths[0], me.duration
    place = lambda: float(rng.choice([me.at, me.at, rng.uniform(me.at - 60, dur + 3), rng.uniform(0, 20)])) + float(rng.choice([0, rng.integers(-15, 16), rng.normal(0, 6)]))
    runs = []
    for _ in range(int(rng.integers(0, 4))):
        a = max(0.0, place() + float(rng.choice([0, 25, 45, 90])))
        runs.append((a, a + rng.uniform(3, 80), float(rng.choice([1, 0.6, 0.5]))))
    runs.sort()
    logo = np.zeros((88, 160), bool)
    if rng.random() < 0.3:
        logo[6:9, 10:60] = True
    # A row of questions to one tape, so that what it has read already must not change an answer.
    asked, tape = [], credits.Tape(path, dur, logo)
    for _ in range(12):
        t, name = max(0.0, place()), str(rng.choice(["first_card", "first_card", "follow_music", "has_card", "names_before", "only_cards", "next_card",
                                                      "first_scene", "first_scene", "past_last_scene", "shot_start", "brief_sign", "still_black"]))
        u = t + float(rng.uniform(1, 60))
        asked.append([name, *{"first_card": (t, int(rng.choice([40, 90])), int(rng.choice([2, 0]))), "follow_music": (t, runs), "has_card": (t, u, int(rng.choice([3, 6]))),
                              "names_before": (t,), "only_cards": (t, t + rng.uniform(0, 12)), "next_card": (t, u), "first_scene": (t, float(rng.choice([u, dur])), int(rng.integers(0, 2))),
                              "past_last_scene": (int(t), int(t) + 40), "shot_start": (int(t),), "brief_sign": (int(t), int(rng.choice([11, 30]))), "still_black": (int(t),)}[name]])

    def answer(name, *args):
        if name == "first_scene":
            return credits.first_scene(tape, args[0], args[1], dur, args[2])
        return getattr(credits, name)(tape, *args)
    check("tape", [tried(lambda: answer(*q)) for q in asked], 0, logo, asked)
    for _ in range(3):
        t = max(0.0, place())
        check("walk_back", tried(lambda: credits.walk_back(path, t)), 0, t)
        u = t + float(rng.uniform(1, 40))
        check("flickers", tried(lambda: credits.flickers(path, t, u, logo)), 0, t, u, logo)
        pairs = [(k, season.films[k].at - me.at + float(rng.choice([0, 0, 0.3, -7]))) for k in near]
        check("same_text", tried(lambda: credits.same_text(path, t, [(w.paths[k], shift) for k, shift in pairs], logo)), 0, t, pairs, logo)
    check("logo_mask", tried(lambda: credits.logo_mask(path, dur).ravel()), 0)
    tails = [(w.paths[k], *season.films[k].tail) for k in near]
    if rng.random() < 0.3:
        near, tails = near[:1], tails[:1]
    check("find_credits", tried(lambda: found(credits.find_credits(path, dur))), 0)

    def whole(report):
        return credits.refined_credits(path, dur, runs, me.tail, tails, [w.paths[k] for k in near][:len(near) if quick else 0], report)
    quick = rng.random() < 0.1
    # Without neighbours for the closing montage: that one takes long, and other parts look at it.
    got = noted(whole)
    check("refined_credits", got, 0, near, runs, quick)


@part
def cards(check, rng):
    """Short titles on black: where the lettering begins, stands and goes."""
    import titles
    from port_world import Stage, lettering
    for _ in range(3):
        s = Stage(rng)
        s.card(int(rng.integers(2, 60)))
        a = s.clip()
        check("settled", titles.settled(a), a)
        if len(a) > 2:
            check("still", titles.still(a), a)
    dark = [np.full((90, 160), rng.integers(0, 6), np.uint8)] * int(rng.integers(1, 90))
    p = int(rng.integers(0, len(dark)))
    check("edges_of", titles.edges_of(dark, p, min(p + 20, len(dark) - 1), True), np.stack(dark), p, min(p + 20, len(dark) - 1), True)
    check("lettering_on_black", titles.lettering_on_black(np.zeros((0, 36, 64), np.uint8)), np.zeros((0, 36, 64), np.uint8))
    s, masks = Stage(rng), [lettering(rng) for _ in range(2)]
    s.scene(int(rng.choice([0, 20, 40, 70])))
    s.black(int(rng.choice([0, 1, 4, 12, 40])))
    a = len(s.frames)
    s.card(int(rng.integers(12, 60)), masks[0])
    b = len(s.frames) - 1
    s.black(int(rng.choice([0, 1, 6, 30])))
    if rng.random() < 0.6:
        s.card(int(rng.choice([3, 11, 30, 60, 100])), masks[rng.integers(2)])
        s.black(int(rng.choice([0, 2, 12, 30])))
    s.scene(int(rng.choice([0, 1, 20, 40])))
    fs = list(s.clip())
    for _ in range(3):
        p, q = a + int(rng.choice([0, 0, rng.integers(-15, 16)])), b + int(rng.choice([0, 0, rng.integers(-15, 16)]))
        with_card = bool(rng.random() < 0.6)
        check("edges_of", titles.edges_of(fs, p, q, with_card), s.clip(), p, q, with_card)
    small_ones = [cv2.resize(f, (64, 36), interpolation=cv2.INTER_AREA) for f in fs[::2]]
    x = np.stack(small_ones)
    check("lettering_on_black", titles.lettering_on_black(x), x)
    other = Stage(rng)
    other.black(int(rng.integers(0, 40)))
    other.card(int(rng.integers(8, 80)), masks[rng.integers(2)])
    other.black(int(rng.integers(0, 40)))
    y = np.stack([cv2.resize(f, (64, 36), interpolation=cv2.INTER_AREA) for f in other.frames][::2])
    got = titles.matched(x, y)
    check("matched", got and [got[0], got[1]], x, y)
    sets = [np.unique(np.concatenate([np.arange(int(p), int(p) + int(rng.integers(1, 40))) for p in rng.choice([0, 30, 60, 100], int(rng.integers(1, 4)))]
                                     + [rng.integers(0, 140, int(rng.integers(0, 9)))])).astype(np.uint32) for _ in range(int(rng.integers(1, 5)))]
    check("together", titles.together([[k] for k in sets]), sets)
    n = int(rng.integers(0, 60))
    at = np.cumsum(rng.uniform(0.1, 9, n)).round(3)
    pictures = np.where(np.repeat(rng.random(n // 3 + 1) < 0.5, 3)[:n, None, None], 10, rng.integers(20, 200, (n, 1, 1))).astype(np.uint8) * np.ones((1, 36, 64), np.uint8)
    pictures[:, :, :int(rng.integers(0, 14))] = 200
    check("dark_places", titles.dark_places(at, pictures), at, pictures)


@part
def gaps(check, rng):
    """Rows of what every frame shows, and black in front of a picture."""
    import refine
    import shared
    n, end = int(rng.integers(20, 230)), 0

    def row(like=None):
        out = np.zeros(0, np.uint8)
        while len(out) < n:
            out = np.concatenate([out, np.full(int(rng.integers(1, 40)), rng.choice([0, 0, 1, 1, 2]), np.uint8)])
        out = out[:n]
        if like is not None and len(like) == n and rng.random() < 0.7:
            k = int(rng.integers(-3, 4))
            out = np.where(rng.random(n) < 0.97, np.roll(like, k), out).astype(np.uint8)
        return out[:int(rng.choice([n, n, n - 5, 0, 5]))]
    lit = row()
    if len(lit):
        others = [row(lit) for _ in range(int(rng.integers(0, 5)))]
        end, ref = int(rng.integers(1, len(lit) + 1)), float(rng.choice([rng.uniform(0, n), rng.integers(0, n)]))
        got = refine.after_cards(lit, others, ref, end)
        check("after_cards", got, lit, others, ref, end)
    level = np.clip(np.cumsum(rng.choice([-9, -4, -1, 0, 0, 1, 4, 9], int(rng.integers(0, 40)))) + rng.integers(0, 40), 0, 255)
    clip = (level[:, None, None] + rng.integers(0, int(rng.choice([1, 3, 16])), (len(level), 36, 64))).clip(0, 255).astype(np.uint8)
    k = int(rng.integers(0, len(clip) + 1))
    check("black_before", shared.black_before(clip[:k], after=clip[k:]), clip[:k], clip[k:].copy())
    parts = [np.full(int(rng.choice([2, 8, 20, 35, 60])), bool(v)) for v in rng.random(int(rng.integers(2, 9))) < 0.6]
    same = np.concatenate(parts) ^ (rng.random(sum(map(len, parts))) < rng.choice([0, 0.1, 0.2]))
    for fps in (5, 10):
        near = float(rng.uniform(-30, len(same)))
        check("last_equal", [shared.first_equal(same, fps), shared.last_equal(same, fps, near)], same.astype(np.uint8), fps, near)


@part
def closings(check, rng):
    """Rows of still pictures at the end, in a file and its neighbours, and pictures of the crew."""
    import port_world
    import slides
    w = world()
    if not closings.__dict__ or rng.random() < 0.03:
        closings.library = port_world.library(rng)
    lib, films = closings.library, []
    crew = rng.random() < 0.25
    kind, count, pace = str(rng.choice(["soft", "soft", "hard"])), int(rng.integers(3, 7)), rng.uniform(1.6, 4.4)
    first = float(rng.uniform(1.6, 6))
    for k in range(1 if crew else count):
        f = port_world.Film(lib, rng)
        f.story(rng.uniform(44, 60) if crew else rng.uniform(8, 20), lib.barred if crew else None)
        f.mark()
        if crew:
            f.black(float(rng.choice([0, 0.4])))
            while f.now < 105:
                f.put(port_world.ring(f.pick(lib.scenes + lib.still), int(rng.uniform(0.35, 1.2) * port_world.STEPS)))
        elif rng.random() < 0.85:
            f.black(float(rng.choice([0, 0, 0.4, 1, 2.5])))
            if rng.random() < 0.15:
                f.put(port_world.ring(f.pick(lib.scenes), int(rng.integers(8, 30))))
            port_world.montage(rng, lib, f, kind == "soft", first + rng.normal(0, 0.2) if rng.random() < 0.8 else None)
        f.mark()
        if rng.random() < 0.3:                          # another picture between the story and the names
            f.put(port_world.ring(f.pick(lib.scenes), int(rng.integers(6, 40))))
        if rng.random() < 0.7:
            f.black(float(rng.choice([0, 0, rng.uniform(0, 3)])))
            for _ in range(int(rng.integers(1, 6))):
                f.card(f.pick(lib.cards), rng.uniform(1, 6))
        if rng.random() < 0.4:
            f.story(rng.uniform(1, 12))
        f.line = lib.numbers(f.line)
        f.duration, f.broken, f.sound, f.tail = round(f.now, 3), (0, 0), None, None
        f.key_times, f.key_ids = np.zeros(1), f.line[:1]
        films.append(f)
    if rng.random() < 0.1:
        films[-1].broken = 0, 9000000
    w.load(check.port, type("Row", (), {"lib": lib, "films": films}))
    me, near = films[0], list(range(1, len(films)))
    check("late_rows", tried(lambda: [slides.late_rows(w.paths[0])[kind] for kind in ("frozen", "dissolve")]), 0)
    import skipmark
    check("refined_credits", noted(lambda report: skipmark.refined_credits(w.paths[0], me.duration, [], None, [], [w.paths[k] for k in near], report)), 0, near, [])
    for before in [None, *[max(0.0, m + rng.normal(0, 2)) for m in me.marks]]:
        def row(report):
            return slides.montage(w.paths[0], me.duration, [w.paths[k] for k in near], before, report)
        notes = []
        got = tried(lambda: row(lambda exc: notes.append(str(exc))))
        check("montage", [got, notes], 0, near, before)
        if before is not None:
            check("behind_the_scenes", tried(lambda: slides.behind_the_scenes(w.paths[0], before)), 0, before)
            after = before + float(rng.choice([rng.uniform(0, 1.2), rng.uniform(1, 8)]))
            check("scene_between", tried(lambda: slides.scene_between(w.paths[0], before, after)), 0, before, after)


@part
def seasons(check, rng):
    """Only the whole answers, for many more seasons."""
    stories(check, rng, only_whole=True)


WORDS = ["Show", "Dark", "Dark Matter", "the", "Harbor", "Harbor P D", "S01E02", "s1", "S", "E", "e", "E05", "Ep", "EP", "Episode", "episode 3", "1x02", "12x7",
         "3x07", "2008", "1999", "2003", "1923", "1080p", "720p", "1080i", "2160P", "4k", "8K", "الحلقة", "حلقة", "الموسم 3", "موسم", "الموسم", "٠٧", "٣", "९", "９",
         "الحلقه", "حلقه", "مسلسل", "رُكن", "WALL-E", "é", "É", "e\u0301", "İ", "ı", "ſ", "\u212a", "ß", "Σ", "ΑΣ", "日本", "½", "²", "Ⅳ", "(2010)", "[x]", "E1080p", "E720İ", "x264",
         "S123E01", "S01E12345", "S1 - e12", "E2010", "Season 2", "season", "Seasons1", "S04", "05", "7", "123", "12345", "1", "&", "'", "!", "\u200f", "\u00a0", "ـ"]


def a_name(rng, most=7):
    gaps = str(rng.choice([" ", ".", "_", "-", " - ", ""]))
    out = ""
    for _ in range(int(rng.integers(1, most))):
        out += str(rng.choice(WORDS)) + (gaps if rng.random() < 0.8 else str(rng.choice([" ", ".", "_", "-", "", "  ", "x", "p", "i"])))
    return out if rng.random() < 0.3 else out.strip(" ._-")


@part
def letters(check, rng):
    """Every character there is: is it a letter or a number, what is it worth, and what is its small form?"""
    import re
    import sys
    if check.seed % 40 == 0:
        first = check.seed // 40 % 17 * 0x10000
        text = "".join(map(chr, (c for c in range(first, first + 0x10000) if not 0xd800 <= c < 0xe000 and c <= sys.maxunicode)))
        word, digit = re.compile(r"[^\W_]"), re.compile(r"\d")
        check("letters", np.array([10 + int(c) if digit.match(c) else bool(word.match(c)) for c in text], np.uint8), text)
    text = "".join(rng.choice(WORDS, 6))
    check("small", text.lower(), text)
    text = "".join(rng.choice([*"ab'\"\\\n\r\t\x00\x1f\x7f\x85\xa0\xad", "\u200f", "\u202b", "\u2066", "\u3000", "\ufeff", "\U000e0001", "\u064e", "\u0301", "مقدمة", "😀"], 6))
    check("quoted", repr(text), text)


@functools.cache
def parser(name):
    """The parser that main() of this file of the engine makes."""
    class Made(Exception):
        pass

    def stop(self, *_):
        raise Made(self)
    real, argparse.ArgumentParser.parse_args = argparse.ArgumentParser.parse_args, stop
    try:
        importlib.import_module(name).main()
    except Made as made:
        return made.args[0]
    finally:
        argparse.ArgumentParser.parse_args = real


@part
def commands(check, rng):
    """Lines of words for the two programs: what they understand, or what they say about it."""
    os.environ["COLUMNS"] = "80"
    server = bool(rng.random() < 0.5)
    options = ["--port", "--map", "--refine", "--log", "--stop"] if server else ["--json", "--edl", "--force", "--refine", "--skip-card"]
    others = ["-h", "--help", "--", "-", "", "-=", "-=x", "-5", "-.5", "-5.", "-1e5", "-٣", "-x", "-hx", "-h=", "-h-", "a b", "-a b", "--a b", "C:\\a.mkv", "مسلسل", "it's",
              "8765", " 87 ", "٨٧٦٥", "8_7", "8__7", "+5", "0x5", "/media=C:/a=b", "=b", "a=", "--=", "--x=5", "--no"]
    words = []
    for _ in range(int(rng.integers(0, 6))):
        word = str(rng.choice(options if rng.random() < 0.6 else others))
        if word in options and rng.random() < 0.3:
            word = word[:int(rng.integers(2, len(word) + 1))]
        if word.startswith("--") and rng.random() < 0.3:
            word += "=" + str(rng.choice(["", "5", "٥", "a=b", "x", "it's"]))
        words.append(word)
    program = "skipmark-server.exe" if server else "skipmark.exe"
    p, said = parser("server" if server else "skipmark"), io.StringIO()
    p.prog = program
    try:
        with contextlib.redirect_stdout(said), contextlib.redirect_stderr(said):
            a = p.parse_args(words)
        want = [a.port, [list(m) for m in a.map], a.refine, a.log, a.stop] if server else [a.json, a.edl, a.force, a.refine, a.skip_card, a.target]
        want = [int(w) if isinstance(w, bool) else w for w in want]
    except SystemExit:
        want = said.getvalue()
    check("command", want, program, words)


@part
def paths(check, rng):
    parts = ["C:", "c:", "\\", "/", "\\\\", "//", "..", ".", "...", "a", "B", " b ", "c.mkv", ".hidden", "..x", "a.b.", "a.MKV", ".ts", "x.M2TS", "?", "UNC", "unc", "pc", "é", "مجلد"]
    path = "".join(rng.choice(parts, int(rng.integers(0, 9))))
    if rng.random() < 0.2:
        path = str(rng.choice(["\\\\pc\\films", "//pc/films", "\\\\?\\C:\\", "\\\\?\\UNC\\pc\\films", "//?/unc/pc/films"])) + path
    check("split", os.path.split(path), path)
    check("extension", os.path.splitext(path), path)
    check("is_video", os.path.splitext(path)[1].lower() in skipmark().VIDEO, path)
    name = str(rng.choice(["a", "b.mkv", "é.ts"]))
    check("join", os.path.join(path, name), path, name)
    whole = str(rng.choice(["C:/", "c:\\" if os.name == "nt" else "/"])) + path
    check("absolute", os.path.abspath(whole), whole)
    text = "".join(rng.choice(["%", "$", "{", "}", "'", "PATH", "%Path%", "$PATH", "${PATH}", "$$", "%%", "nothing", "a", "-", "_", " ", "\\", "é"], int(rng.integers(0, 12))))
    check("expanded", os.path.expandvars(text), text)


@part
def folders_txt(check, rng):
    """The folders of a media server in a container, as people may write them down."""
    parts = ["=", "=", "/media", "H:/series", "a", " ", "\t", "#", "\r\n", "\n", "\n", "\r", "\x0b", "\x0c", "\x1c", "\x85", "\u2028", "é", "مجلد", "\ufeff"]
    text = "".join(rng.choice(parts, int(rng.integers(0, 16))))
    data = [text.encode(), text.encode("utf-8-sig"), b"\xff\xfe" + text.encode("utf-16-le"), b"\xfe\xff" + text.encode("utf-16-be")][rng.integers(4)]
    if rng.random() < 0.2:
        at = int(rng.integers(0, len(data) + 1))
        data = data[:at] + bytes(rng.integers(0, 256, int(rng.integers(0, 2)), np.uint8)) + data[at + 1:]
    import server
    server.FOLDERS = os.path.join(tempfile.gettempdir(), f"skipmark-folders-{os.getpid()}.txt")
    with open(server.FOLDERS, "wb") as f:
        f.write(data)
    with contextlib.redirect_stderr(io.StringIO()):
        try:
            want = server.folders()
        except UnicodeError:                            # neither UTF-8 nor marked as UTF-16: both can do nothing with it
            want = []
    check("folders_in", want, np.frombuffer(data, np.uint8))
    os.remove(server.FOLDERS)


def skipmark():
    import skipmark as engine
    return engine


@part
def names(check, rng):
    engine = skipmark()
    path = a_name(rng) + str(rng.choice([".mkv", ".mp4", "", ".x"]))
    if rng.random() < 0.5:
        path = a_name(rng, 4) + str(rng.choice(["/", "\\", "\n/"])) + path
    check("episode_key", engine.episode_key(path), path)
    title = engine.show_title(path)
    check("show_title", title, path)
    check("plain_title", engine.plain_title(title), title)


@part
def folders(check, rng):
    """Real folders with the files of a few shows whose names are alike. Every file is asked for its neighbours."""
    import shutil
    engine = skipmark()
    top = tempfile.mkdtemp(prefix="skipmark-names-")
    try:
        titles = [str(rng.choice(["Show", "Dark", "Harbor", "1923", "مسلسل", "", "Episode", "Show 1999", "Show 2003", "Harbor P D", "Show New York", "Show New"]))
                  for _ in range(int(rng.integers(1, 4)))]
        ways = ["{} S01E{:02}", "{} S1E{}", "{} 1x{:02}", "{} E{:02}", "{}.Episode.{}", "{} الحلقة {}", "{} الحلقه {}", "{} S02E{:02}", "{} {}", "{} - {} -"]
        single = rng.random() < 0.3                 # every episode in a folder of its own
        folder = str(rng.choice(["", "Season 1", "S02", "Show", "الموسم 1", "x"]))
        files = []
        for _ in range(int(rng.integers(1, 14))):
            title, way = str(rng.choice(titles)), str(rng.choice(ways[:4] if rng.random() < 0.8 else ways))
            number = int(rng.integers(1, 12))
            tail = str(rng.choice(["", "", "", " 1080p", ".x264", " a part", " 1999", " Pilot"]))
            name = title + str(rng.choice(["", "", "", " 1999", " 2003", " 1080p"]))
            name = way.format(name, number).strip() + tail
            name = name.replace(" ", str(rng.choice([" ", " ", "."])))
            inside = os.path.join(top, folder, name) if single else os.path.join(top, folder)
            os.makedirs(inside, exist_ok=True)
            file = os.path.join(inside, name + str(rng.choice([".mkv", ".mkv", ".MP4", ".srt"])))
            open(file, "wb").close()
            files.append(file)
        for file in files:
            trouble = []
            near = engine.neighbours(file, trouble)
            check("neighbours", [near, trouble], file)
        trouble = []
        lost = os.path.join(top, "no such folder", "Show S01E01.mkv")
        near = engine.neighbours(lost, trouble)
        check("neighbours", [near, trouble], lost)
    finally:
        shutil.rmtree(top)


@part
def texts(check, rng):
    """JSON: what is read, what is written, and what is said about mistakes."""
    def value(depth):
        kind = int(rng.integers(5 if depth > 3 else 7))
        if kind == 0:
            return [None, True, False, float("inf"), float("-inf")][int(rng.integers(5))]
        if kind == 1:
            return int(rng.integers(-10 ** 6, 10 ** 6)) * int(rng.choice([1, 1, 10 ** 6])) * (10 ** 20 if rng.random() < 0.05 else 1)
        if kind == 2:
            x = float(rng.normal()) * 10.0 ** int(rng.integers(-12, 24))
            return round(x, int(rng.integers(0, 6))) if rng.random() < 0.5 else x
        if kind < 5:
            return "".join(rng.choice([*"ab \"\\/\n\r\t\b\f\x00\x1f\x7f", "é", "مقدمة", "\u2028", "😀", "日本"], int(rng.integers(0, 8))))
        if kind == 5:
            return [value(depth + 1) for _ in range(int(rng.integers(0, 5)))]
        return {f"{k}{value(9) if rng.random() < 0.2 else ''}": value(depth + 1) for k in range(int(rng.integers(0, 5)))}

    def outcome(text):
        try:
            v = json.loads(text)
            return [json.dumps(v, ensure_ascii=False), json.dumps(v, ensure_ascii=False, indent=1)]
        except json.JSONDecodeError as exc:
            return str(exc)
    made = value(0)
    text = json.dumps(made, ensure_ascii=bool(rng.random() < 0.5), indent=[None, 1][int(rng.integers(2))])
    check("json", outcome(text), text)
    for _ in range(4):
        letters_ = list(text)
        for _ in range(int(rng.integers(1, 4))):
            at = int(rng.integers(0, len(letters_) + 1))
            if rng.random() < 0.5 and at < len(letters_):
                del letters_[at]
            else:
                letters_.insert(at, str(rng.choice([*'{}[]",:-+.0129eEnulltrue \\\n\tx\ufeff'])))
        broken = "".join(letters_)
        want = outcome(broken)
        if "\\ud" not in broken.lower() and not twice(broken):       # halves of characters and names that come twice are never written
            check("json", want, broken)


def twice(text):
    found = []

    def look(pairs):
        found.extend([1] * (len(pairs) - len(dict(pairs))))
        return dict(pairs)
    try:
        json.loads(text, object_pairs_hook=look)
    except ValueError:
        return False
    return bool(found)


def main():
    global PLEX_MEASURE
    seconds = float(sys.argv[1]) if len(sys.argv) > 1 else 5
    seed_from = int(os.environ.get("PORT_SEED", 0))
    missing = lines_seen() if os.environ.get("PORT_LINES") else None
    import plex_credits
    PLEX_MEASURE = plex_credits.measure
    port, bad = Port(), 0
    for name in sys.argv[2:] or PARTS:
        check, seed, end = Checker(port), seed_from, time.time() + seconds
        while time.time() < end and not (check.bad and os.environ.get("PORT_STOP")):
            check.seed = seed
            PARTS[name](check, np.random.default_rng(seed))
            seed += 1
        print(f"{name}: {check.n} comparisons in {seed - seed_from} rounds, {check.bad} differences", flush=True)
        bad += check.bad
    if missing:
        with open(os.environ["PORT_LINES"], "w", encoding="utf-8") as f:
            json.dump(missing(), f)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
