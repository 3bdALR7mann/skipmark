"""Made up seasons for port_check.py. A library of pictures, and for every film which of them stands where, what it sounds like and where
its text is. Both engines get the same, so no video is needed, and a hundred seasons take a minute."""
import os
import tempfile
import types

import cv2
import numpy as np

import credits
import media
import plex_credits
import skipmark
import slides
import titles
from intro import LAG, STEP

STEPS = 24                       # steps of the time line in a second
H, W = 90, 160


def ring(ids, n, step=2):
    """The pictures of a shot, to and fro."""
    if len(ids) == 1:
        return ids * n
    both = ids + ids[-2:0:-1]
    return [both[k // step % len(both)] for k in range(n)]


class Library:
    """Pictures in every size, with their text map and what the first detector measures in them."""

    def __init__(self, rng):
        self.rng = rng
        self.small, self.tiny, self.bars, self.sight, self.ent, self.maps, self.readings = [], [], [], [], [], [], []
        self.black = [self.shot(np.full((H, W), level, np.float32), int(rng.integers(1, 4)), noise=noise, ent=rng.uniform(0, 0.12))
                      for level, noise in [(0, 0), (0, 0), (2, 0.4), (5, 0), (12, 1), (16, 0), (16, 1.5), (20, 0.5), (24, 1), (30, 2)]]
        self.flat = [self.shot(np.full((H, W), level, np.float32), 1, ent=rng.uniform(0, 0.4)) for level in (60, 120, 250)]
        self.scenes = [self.scene(contrast=rng.uniform(40, 220)) for _ in range(34)]
        self.still = [self.scene(contrast=rng.uniform(60, 220), n=1) for _ in range(16)]
        self.dark = [self.scene(contrast=rng.uniform(6, 34)) for _ in range(10)]
        self.barred = [self.scene(contrast=rng.uniform(60, 220), bar=int(rng.integers(8, 14))) for _ in range(14)]
        self.cards = [self.card() for _ in range(34)]
        self.little = [self.card([(int(rng.integers(20, 60)), int(rng.integers(20, 120)), 2, int(rng.integers(4, 9)))]) for _ in range(6)]
        self.named = [self.scene(contrast=rng.uniform(40, 200), words=self.words()) for _ in range(16)]
        self.signs = [self.scene(contrast=rng.uniform(40, 200), words=self.words(1), weak=rng.uniform(0.02, 1)) for _ in range(8)]
        self.logo = self.words(1)
        self.marked = [self.scene(contrast=rng.uniform(40, 200), words=self.logo) for _ in range(10)]
        self.melts = {}
        for name in ("small", "tiny", "bars", "sight", "maps", "readings"):
            setattr(self, name, np.stack(getattr(self, name)))
        self.ent = np.array(self.ent)

    def words(self, n=None):
        rng, out = self.rng, []
        for _ in range(n or int(rng.integers(1, 12))):
            h, w = int(rng.integers(2, 6)), int(rng.integers(6, 50))
            out.append((int(rng.integers(8, 70)), int(rng.integers(4, W - w - 4)), h, w))
        return out

    def add(self, a, cells, ent):
        rng = self.rng
        a = np.clip(np.rint(a), 0, 255).astype(np.uint8)
        rows, columns = np.nonzero(a.max(1) > 26)[0], np.nonzero(a.max(0) > 26)[0]
        inner = a[rows[0]:rows[-1] + 1, columns[0]:columns[-1] + 1] if len(rows) and len(rows) * len(columns) > 0.7 * a.size else a
        bars = cv2.resize(a, (64, 36), interpolation=cv2.INTER_AREA)
        cells = cells.copy()
        cells[66:] = False
        ys, xs = np.nonzero(cells)
        n = int(len(xs) * rng.uniform(0.2, 0.6))
        self.small.append(a)
        self.bars.append(bars)
        self.tiny.append(cv2.resize(np.ascontiguousarray(inner), (64, 36), interpolation=cv2.INTER_AREA))
        self.sight.append(bars)
        self.ent.append(float(ent))
        self.maps.append(cells)
        self.readings.append((float(ent) + rng.uniform(-0.03, 0.03) * (ent > 0.05), rng.uniform(0.02, 0.95), n,
                              float(xs.mean() / W) if n else 0.0, float(ys.mean() / H) if n else 0.0))
        return len(self.small) - 1

    def shot(self, a, n, noise=0.0, ent=0.0, cells=None):
        cells = np.zeros((88, W), bool) if cells is None else cells
        return [self.add(a + self.rng.normal(0, noise, a.shape) if noise else a, cells, ent) for _ in range(n)]

    def scene(self, contrast, n=6, bar=0, words=(), weak=1.0):
        rng = self.rng
        cell = int(rng.integers(6, 40))
        big = cv2.resize(rng.uniform(0, 1, (H // cell + 3, 2 * W // cell + 3)).astype(np.float32), (2 * W, H), interpolation=cv2.INTER_CUBIC)
        level, speed, ids = rng.uniform(0, 40) * (contrast > 36), int(rng.integers(0, 7)), []
        ent = rng.uniform(0.3, 0.6) if rng.random() < 0.15 else rng.uniform(0.62, 0.97)
        for k in range(n):
            a = level + contrast * np.clip(big[:, k * speed:k * speed + W], 0, 1) + rng.normal(0, 0.7, (H, W))
            cells = np.zeros((88, W), bool)
            for y, x, h, w in words:
                a[y:y + h, x:x + w] = np.where(rng.random((h, w)) < 0.7, 240, a[y:y + h, x:x + w])
                cells[y:y + h, x:x + w] = rng.random((h, w))[:max(0, 88 - y)] < weak
            if bar:
                a[:bar] = a[H - bar:] = 16
            ids.append(self.add(a, cells, ent))
        return ids

    def card(self, words=None):
        """Lettering on black: [the frames of its fading in], the last one is the whole card."""
        rng = self.rng
        words, level, ent = words or self.words(), float(rng.choice([0, 0, 3, 8, 12])), rng.uniform(0.02, 0.46)
        ink, light = [rng.random((h, w)) < 0.75 for _, _, h, w in words], rng.uniform(60, 250)
        weak, grows, ids = rng.choice([1.0, 1.0, 0.5, 0.1]), rng.random() < 0.25, []
        for share in (0.1, 0.25, 0.4, 0.55, 0.7, 0.85, 1.0):
            a, cells = np.full((H, W), level, np.float32), np.zeros((88, W), bool)
            for k, ((y, x, h, w), on) in enumerate(zip(words, ink)):
                if grows and k > share * len(words):
                    continue
                bright = light if grows else light * share
                a[y:y + h, x:x + w] = np.where(on, np.maximum(level, bright), level)
                if bright > 50:
                    cells[y:y + h, x:x + w] = rng.random((h, w)) < weak
            ids.append(self.add(a, cells, ent * (0.5 + share / 2)))
        return ids


class Film:
    def __init__(self, lib, rng):
        self.lib, self.rng, self.line, self.cuts, self.marks = lib, rng, [], [0], []

    @property
    def now(self):
        return len(self.line) / STEPS

    def put(self, ids):
        self.cuts.append(len(self.line))
        self.line += ids

    def mark(self):
        self.marks.append(self.now)
        return self.now

    def black(self, seconds):
        if seconds > 0:
            self.put(ring(self.pick(self.lib.black[:7]), int(seconds * STEPS), 1))

    def pick(self, some):
        return some[self.rng.integers(len(some))]

    def card(self, ids, seconds):
        self.put(faded(ids, int(seconds * STEPS), int(self.rng.choice([0, 0, 6, 14, 30, 80]))))

    def story(self, seconds, some=None):
        """Shots of the story, some of them in the dark or with a sign."""
        rng, end = self.rng, self.now + seconds
        while self.now < end - 0.2:
            kind = rng.random()
            shots = some or (self.lib.scenes if kind < 0.8 else self.lib.dark if kind < 0.87 else self.lib.signs if kind < 0.93 else self.lib.still)
            self.put(ring(self.pick(shots), int(min(end - self.now, rng.choice([0.6, 1.5, 3, 6, 9]) * rng.uniform(0.7, 1.3)) * STEPS) + 1, int(rng.integers(1, 4))))


def faded(ids, n, fade):
    """A card that fades in and out."""
    fade = min(fade, n // 3)
    edge = [ids[k * len(ids) // max(fade, 1)] for k in range(fade)]
    return edge + [ids[-1]] * (n - 2 * fade) + edge[::-1]


def sequence(rng, lib, seconds, texts=0.5):
    """An opening or a closing sequence that every episode shows."""
    f = Film(lib, rng)
    while f.now < seconds:
        kind = rng.random()
        if kind < texts:
            f.put(faded(f.pick(lib.cards), int(rng.uniform(0.8, 5) * STEPS), int(rng.choice([0, 6, 12]))))
        elif kind < texts + 0.15:
            f.put(ring(f.pick(lib.named), int(rng.uniform(0.5, 5) * STEPS)))
        elif kind < 0.95:
            f.put(ring(f.pick(lib.scenes), int(rng.uniform(0.4, 4) * STEPS)))
        else:
            f.black(rng.uniform(0.2, 2))
    return f.line[:int(seconds * STEPS)]


def noise(rng, n):
    return rng.integers(0, 2 ** 32, max(0, int(n)), dtype=np.uint32)


def heard_again(rng, song):
    """The same music in another episode: some bits differ, and parts of it can be other sound."""
    flips = rng.random((len(song), 32)) < rng.choice([0, 0.03, 0.08, 0.14])
    out = song ^ (flips * (np.uint32(1) << np.arange(32, dtype=np.uint32))).sum(1, dtype=np.uint32)
    for _ in range(int(rng.choice([0, 0, 1, 2]))):
        n = int(rng.uniform(1, 12) / STEP)
        k = int(rng.integers(0, max(1, len(out) - n)))
        out[k:k + n] = noise(rng, len(out[k:k + n]))
    return out


def lay(sound, song, at):
    at = int(round(at))
    lo, hi = max(0, at), min(len(sound), at + len(song))
    if hi > lo:
        sound[lo:hi] = song[lo - at:hi - at]


def melted(lib, a, b, n):
    """From one picture to another one: the frames between them are made when they are needed."""
    key = (a, b)
    if key not in lib.melts:
        lib.melts[key] = [("melt", a, b, k / 9) for k in range(1, 9)]
    return lib.melts[key]


def montage(rng, lib, film, soft, first=None):
    """A row of still pictures. first: how many seconds the first one stays."""
    count, pace = int(rng.integers(4, 13)), rng.uniform(1.6, 4.4)
    last = None
    for k in range(count):
        ids = film.pick(lib.still if rng.random() < 0.9 else lib.scenes)
        n = int(max(1.2, first if k == 0 and first else pace + rng.normal(0, 0.12) + (rng.uniform(-1.5, 1.5) if k == 0 else 0)) * STEPS)
        if soft and last is not None:
            fade = lib.fade(last, ids[0])
            film.put([fade[j * len(fade) // 18] for j in range(18)] + ring(ids, n - 18))
        else:
            film.put(ring(ids, n))
        last = ids[0]


class Season:
    """One file and its neighbours."""

    def __init__(self, rng, lib):
        self.rng, self.lib = rng, lib
        n = int(rng.integers(3, 9))
        self.opening = rng.choice(["music", "music", "music", "card", "none"])
        length = float(rng.choice([rng.uniform(11, 20), rng.uniform(16, 45), rng.uniform(40, 80)]))
        self.title = sequence(rng, lib, length, rng.choice([0.1, 0.5, 0.8]))
        self.other_title = sequence(rng, lib, length, 0.5)
        self.song = noise(rng, (length + rng.choice([0, 0, -2, 3, 9])) / STEP)
        self.late = float(rng.choice([0, 0, 0.4, -0.6, 1.5, -2.5]))
        self.after = rng.choice(["cut", "black", "own card", "shared card", "date", "own picture", "fade"])
        self.next = lib.cards[rng.integers(len(lib.cards))]
        self.close = rng.choice(["roll", "roll", "names", "shared", "shared", "none"])
        self.end_length = float(rng.choice([rng.uniform(6, 20), rng.uniform(20, 50), rng.uniform(40, 100)]))
        self.end_title = sequence(rng, lib, self.end_length, 0.8)
        self.tune = noise(rng, (self.end_length + rng.choice([0, 0, -4, 6])) / STEP) if rng.random() < 0.75 else noise(rng, 0)
        self.end_late = float(rng.choice([0, 0, 1.5, -2.5, 8, 25, 60]))
        self.row = rng.choice(["", "", "", "soft", "hard"])
        self.crew = rng.random() < 0.08
        self.last = rng.choice(["", "", "scene", "preview", "black"])
        self.films = [self.film(k) for k in range(n)]
        if rng.random() < 0.12:
            f = self.films[rng.integers(n)]
            at = f.marks[rng.integers(len(f.marks))] + rng.uniform(-30, 10)
            f.broken = int(at * 1e6), int((at + rng.uniform(1, 60)) * 1e6)

    def film(self, k):
        rng, lib = self.rng, self.lib
        f = Film(lib, rng)
        f.broken = 0, 0
        story = lib.barred if self.crew else lib.marked + lib.scenes[:4] if rng.random() < 0.15 else None
        whole = rng.uniform(280, 900)
        has_opening = self.opening != "none" and rng.random() < (1 if k == 0 else 0.85)
        # The start of the file and the opening.
        if rng.random() < 0.3:
            f.black(rng.uniform(0, 4))
            f.card(f.pick(lib.cards), rng.uniform(1, 5))
        if rng.random() < 0.85 or self.opening == "card":
            f.story(rng.uniform(16 if self.opening == "card" else 0, 110), story)
        f.black(float(rng.choice([0, 0, 0.3, 1, 2.5, 5.5])))
        t0 = f.mark()
        if has_opening and self.opening == "music":
            f.line += self.title if k == 0 or rng.random() < 0.8 else self.other_title
        elif has_opening:
            f.black(rng.uniform(0.6, 4))
            f.card(self.next, rng.uniform(5, 14))
            f.black(rng.uniform(0.3, 4))
            if self.after == "own card":
                f.card(f.pick(lib.cards), rng.uniform(1.5, 6))
                f.black(rng.uniform(0.5, 4))
        f.mark()
        self.follow(f, k)
        f.mark()
        # The story, with a black gap or a date in it.
        while f.now < 0.8 * whole:
            f.story(rng.uniform(20, 90), story)
            if rng.random() < 0.3:
                f.black(rng.uniform(0.3, 3))
                if rng.random() < 0.3:
                    f.card(f.pick(lib.cards), rng.uniform(1, 4))
        f.story(max(0.0, 0.93 * whole - f.now), story)
        # The end.
        if self.crew and rng.random() < 0.9:
            f.mark()
            f.black(rng.choice([0, 0.5]))
            until = f.now + rng.uniform(38, 60)
            while f.now < until:
                f.put(ring(f.pick(lib.scenes + lib.still), int(rng.uniform(0.35, 1.2) * STEPS)))
        if self.row and rng.random() < 0.85:
            f.black(float(rng.choice([0, 0, 0.4, 1, 2.5])))
            f.mark()
            montage(rng, lib, f, self.row == "soft")
            if rng.random() < 0.3:
                f.story(rng.uniform(0.5, 6))
        f.black(float(rng.choice([0, 0, 0.5, 1.5, 4])))
        t1 = f.mark()
        self.credits(f)
        f.mark()
        if self.last == "scene":
            f.story(rng.uniform(3, 30))
        elif self.last == "preview":
            f.black(0.5)
            f.story(rng.uniform(10, 40))
        elif self.last == "black":
            f.black(rng.uniform(1, 8))
        f.line = lib.numbers(f.line)
        f.duration = round(f.now + float(rng.choice([0, 0.02, 0.3])), int(rng.choice([2, 3, 6])))
        cuts = sorted({c for c in f.cuts if c < len(f.line)} | set(range(0, len(f.line), int(rng.integers(20, 200)))))
        f.key_times = np.array([round(c / STEPS, 3) for c in cuts])
        f.key_ids = f.line[cuts]
        # The sound.
        f.sound = f.tail = None
        if rng.random() < 0.95:
            f.sound = noise(rng, (min(f.duration * 0.4, 1500) - 2.6) / STEP)
            if rng.random() < 0.3:
                s = int(rng.integers(0, len(f.sound)))
                f.sound[s:s + int(rng.integers(10, 80))] = 627964279
            if has_opening and self.opening == "music":
                lay(f.sound, heard_again(rng, self.song), (t0 + self.late - LAG) / STEP)
            n = min(600, f.duration * 0.2)
            off = int(f.duration - n)
            f.tail = off, noise(rng, (min(n + 5, f.duration - off) - 2.6) / STEP)
            if len(self.tune) and rng.random() < 0.9:
                lay(f.tail[1], heard_again(rng, self.tune), (t1 + self.end_late - off - LAG) / STEP)
        return f

    def follow(self, f, k):
        """What comes between the opening and the story."""
        rng, lib = self.rng, self.lib
        if self.after == "black":
            f.black(rng.uniform(0.2, 6))
        elif self.after in ("own card", "shared card") or (self.after == "date" and k == 0):
            f.black(rng.uniform(0, 2.5))
            f.card(self.next if self.after == "shared card" else f.pick(lib.cards), rng.uniform(1, 9))
            f.black(rng.uniform(0, 4))
        elif self.after == "own picture":
            f.put(ring(f.pick(lib.named if rng.random() < 0.7 else lib.scenes), int(rng.uniform(1, 5) * STEPS)))
            f.black(float(rng.choice([0, 0.5, 1.5])))
        elif self.after == "fade":
            f.black(rng.uniform(0.3, 2))
            f.put(ring(f.pick(lib.dark), int(rng.uniform(0.5, 2) * STEPS)))

    def credits(self, f):
        rng, lib, end = self.rng, self.lib, f.now + self.end_length
        if self.close == "shared":
            if rng.random() < 0.3:                      # names of its own in front of the shared ones
                f.card(f.pick(lib.cards), rng.uniform(1, 8))
            f.line += self.end_title
            return
        while self.close != "none" and f.now < end:
            if self.close == "roll" or rng.random() < 0.2:
                f.put(faded(f.pick(lib.cards), int(rng.uniform(1, 6) * STEPS), int(rng.choice([0, 6]))))
            else:
                f.put(ring(f.pick(lib.named), int(rng.uniform(1, 6) * STEPS)))
            if rng.random() < 0.12:
                f.black(rng.uniform(0.2, 4))
            if rng.random() < 0.05:
                f.story(rng.uniform(2, 12))


def _fade(self, a, b):
    """Pictures between two others."""
    return [("melt", a, b, k / 9) for k in range(1, 9)]


def _numbers(self, line):
    """The line with all pictures as numbers. Those between two others are added to the library."""
    new, out = {}, np.zeros(len(line), np.uint32)
    for k, v in enumerate(line):
        if isinstance(v, tuple):
            if v not in self.known:
                self.known[v] = len(self.small) + len(self.extra)
                self.extra.append(v)
            v = self.known[v]
        out[k] = v
    return out


def _settle(self):
    """Makes the pictures that were asked for. Returns whether there are new ones."""
    if not self.extra:
        return False
    for name in ("small", "tiny", "bars", "sight"):
        a = getattr(self, name)
        more = [np.rint(a[p] * (1 - s) + a[q] * s).astype(np.uint8) for _, p, q, s in self.extra]
        setattr(self, name, np.concatenate([a, np.stack(more)]))
    self.ent = np.concatenate([self.ent, [max(self.ent[p], self.ent[q]) for _, p, q, _ in self.extra]])
    self.maps = np.concatenate([self.maps, np.stack([self.maps[p] if s < 0.5 else self.maps[q] for _, p, q, s in self.extra])])
    self.readings = np.concatenate([self.readings, np.stack([self.readings[p if s < 0.5 else q] for _, p, q, s in self.extra])])
    self.extra = []
    return True


Library.fade, Library.numbers, Library.settle, Library.known, Library.extra = _fade, _numbers, _settle, None, None


def library(rng):
    lib = Library(rng)
    lib.known, lib.extra = {}, []
    return lib


class Colour:
    """A colour picture that is only a number: entropy, text and small copy are known."""
    __slots__ = ("k",)

    def __init__(self, k):
        self.k = k

    def copy(self):
        return self


class World:
    """Stands in for the videos of the Python engine."""

    def __init__(self):
        self.folder = tempfile.mkdtemp(prefix="port-")
        self.paths = []
        for k in range(10):
            self.paths.append(os.path.join(self.folder, f"{k}.mkv"))
            open(self.paths[-1], "wb").close()
        self.number = {p: k for k, p in enumerate(self.paths)}
        media.frames, media.key_frames = self.frames, self.key_frames
        slides.duration_of = plex_credits.duration_of = skipmark.duration_of = lambda path: self.films[self.number[path]].duration
        plex_credits.extract, plex_credits.measure = self.extract, self.measure
        plex_credits.tempfile = types.SimpleNamespace(mkdtemp=lambda **_: "nowhere")
        credits.entropy = lambda f: float(self.lib.ent[f.k])
        credits.text_map = skipmark.text_map = lambda f: self.lib.maps[f.k].copy()
        near = types.SimpleNamespace(**{name: getattr(cv2, name) for name in ("dilate", "COLOR_BGR2GRAY", "INTER_AREA")})
        near.cvtColor, near.resize = lambda f, _: f, lambda f, *_, **__: self.lib.sight[f.k]
        credits.cv2 = near

    def load(self, port, season):
        self.lib, self.films = season.lib, season.films
        if self.lib.settle() or getattr(port, "library", None) is not self.lib:
            lib = self.lib
            port("library", lib.tiny, lib.bars, lib.small, lib.sight, lib.ent, lib.maps.astype(np.uint8), lib.readings.astype(np.float64))
            port.library = lib
        port("season", *[[f.duration, f.line, f.key_times, f.key_ids, *f.broken, f.sound, f.tail and list(f.tail)] for f in self.films])
        self.forget()

    def forget(self):
        slides._late_rows.cache_clear()
        titles._clips.cache_clear()

    def numbers(self, path, start, length, num, den):
        film = self.films[self.number[path]]
        whole = len(film.line) * 1000000 // STEPS
        end = whole if length is None else min(whole, start + length)
        if (length is not None and length < 0) or (start < film.broken[1] and film.broken[0] < end):
            raise RuntimeError(f"film {self.number[path]} cannot be read")
        step = 1000000 * den
        return [film.line[(start + k * step // num) * STEPS // 1000000] for k in range(max(0, -((start - end) * num // step)) + 1) if start + k * step // num < end]

    def frames(self, path, start, length, fps, width, height, gray=False, bars=False):
        micro = int(round(float(f"{max(0.0, start):.3f}") * 1e6))
        long = int(round(float(f"{length:.3f}") * 1e6))
        num, den = (int(fps), 1) if fps >= 1 else (1, int(round(1 / fps)))
        ids = self.numbers(path, micro, long or None, num, den)
        if not gray:
            yield from (Colour(k) for k in ids)
            return
        store = self.lib.small if width == 160 else self.lib.bars if bars else self.lib.tiny
        yield from (store[k] for k in ids)

    def key_frames(self, path, seconds, width, height):
        self.numbers(path, 0, seconds * 1000000, 1, 1)
        film = self.films[self.number[path]]
        keep = film.key_times < seconds
        return film.key_times[keep], self.lib.bars[film.key_ids[keep]]

    def extract(self, path, start, tmp):
        try:
            return [int(k) for k in self.numbers(path, start * 1000000, None, 1, 2)]
        except RuntimeError:
            return []

    def measure(self, k):
        ent, peak, n, x, y = self.lib.readings[k]
        return float(ent), float(peak), int(n), float(x), float(y)


class Looks(Library):
    """Pictures made for the numbers credits.py reads from them: every mixture of text cells, entropy and brightness, also the values
    right at a limit."""

    KINDS = {"black": ((0, 0), (0, 0.1)), "raised": ((0, 5), (0.1, 0.2)), "plain": ((0, 5), (0.2, 0.45)), "faint card": ((6, 23), (0.05, 0.45)),
             "card": ((24, 90), (0.1, 0.45)), "full card": ((90, 900), (0.2, 0.45)), "story": ((0, 5), (0.46, 0.97)), "faint": ((6, 23), (0.46, 0.97)),
             "sign": ((24, 300), (0.46, 0.97))}

    def __init__(self, rng):
        self.rng, self.known, self.extra = rng, {}, []
        self.small, self.tiny, self.bars, self.sight, self.ent, self.maps, self.readings = [], [], [], [], [], [], []
        self.kinds = {name: [self.look(name, *limits) for _ in range(14)] for name, limits in self.KINDS.items()}
        for name in ("small", "tiny", "bars", "sight", "maps", "readings"):
            setattr(self, name, np.stack(getattr(self, name)))
        self.ent = np.array(self.ent)

    def look(self, name, cells, ent):
        rng = self.rng
        n = int(rng.choice([cells[0], cells[1], rng.integers(cells[0], cells[1] + 1)]))
        ent = float(rng.choice([rng.uniform(*ent), rng.uniform(*ent), ent[1]])) if name != "story" else rng.uniform(*ent)
        level, words = float(rng.choice([0, 0, 1, 2, 3, 10, 14, 15, 16, 20, 36, 40, 60, 100])), np.zeros((88, W), bool)
        if name in ("black", "raised"):
            level = float(rng.choice([0, 0, 1, 2, 3, 12]))
        y, x = [(6, 10), (6, 90), (40, 10), (40, 90)][rng.integers(4)]
        if n:                                            # in one of four places, so other films can have text in the same one
            wide = int(np.ceil(np.sqrt(4 * n)))
            ys, xs = np.divmod(np.arange(n), wide)
            words[np.minimum(y + ys, 65), x + xs] = True
            n = int(words.sum())
        a = np.full((H, W), level, np.float32)
        if ent > 0.45:
            a += cv2.resize(rng.uniform(0, 150, (9, 16)).astype(np.float32), (W, H), interpolation=cv2.INTER_CUBIC)
        a[:88][words] = 230
        return self.add(a, words, ent)


def strip(rng, lib, seconds):
    """Runs of seconds of one kind, the way an end or a beginning is told apart."""
    names, line = list(lib.KINDS), []
    calm, share = rng.random() < 0.5, rng.dirichlet(np.full(len(names), 0.6))
    while len(line) < seconds:
        name = str(rng.choice(names, p=share))
        ids, n = lib.kinds[name], int(rng.choice([1, 1, 2, 3, 5, 8, 13, 20]))
        one = ids[rng.integers(len(ids))]
        line += [one if calm or rng.random() < 0.6 else ids[rng.integers(len(ids))] for _ in range(n)]
    return line[:seconds]


def story_line(rng, lib, seconds):
    ids, line = lib.kinds["story"] + lib.kinds["faint"][:2] + lib.kinds["sign"][:1], []
    while len(line) < seconds:
        line += [ids[rng.integers(len(ids))]] * int(rng.integers(1, 9))
    return line[:seconds]


class Strips(Season):
    """Films with one picture for every second. They are quick to compare, so rare turns of the story of the credits come up too."""

    def __init__(self, rng, lib):
        self.rng, self.lib = rng, lib
        common, shift = strip(rng, lib, int(rng.integers(20, 90))), float(rng.choice([0, 0, 1.4, -2.2, 6]))
        tune, self.films = noise(rng, (len(common) + rng.choice([0, 5, -5])) / STEP), []
        shared = rng.random() < 0.7
        for _ in range(int(rng.integers(3, 6))):
            f = Film(lib, rng)
            body = story_line(rng, lib, int(rng.integers(230, 500)))
            middle = strip(rng, lib, int(rng.integers(0, 60)))
            last = strip(rng, lib, int(rng.choice([0, 0, 5, 30])))
            if rng.random() < 0.3:                      # lights that look like names for a while, and then names
                middle += [lib.kinds["sign"][0]] * int(rng.integers(9, 30)) + story_line(rng, lib, int(rng.integers(4, 9)))
            ids = body + middle + (common if shared and rng.random() < 0.9 else strip(rng, lib, len(common))) + last
            f.line = np.repeat(np.array(ids, np.uint32), STEPS)
            for at in rng.integers(len(body), len(ids), int(rng.choice([0, 0, 1, 3]))):      # text that is there for a moment only
                part = f.line[at * STEPS:(at + int(rng.integers(3, 34))) * STEPS]
                some = np.array(lib.kinds["sign"] + lib.kinds["faint"] + lib.kinds["story"], np.uint32)
                part[:] = np.repeat(some[rng.integers(0, len(some), len(part) // 6)], 6)
                part[::STEPS] = some[rng.integers(0, len(lib.kinds["sign"]), len(part) // STEPS)]
            f.line = f.line[int(rng.choice([0, 0, rng.integers(0, STEPS)])):]
            f.at = len(body) + len(middle)
            f.duration = round(len(f.line) / STEPS + float(rng.choice([0, 0.02, 0.6, 3])), 3)
            f.broken = 0, 0
            if rng.random() < 0.08:
                at = f.at + rng.uniform(-80, 60)
                f.broken = int(at * 1e6), int((at + rng.uniform(1, 30)) * 1e6)
            f.key_times, f.key_ids = np.zeros(1), f.line[:1]
            f.sound = None
            n = min(600, f.duration * 0.2)
            off = int(f.duration - n)
            f.tail = off, noise(rng, (min(n + 5, f.duration - off) - 2.6) / STEP)
            lay(f.tail[1], heard_again(rng, tune), (f.at + shift - off - LAG) / STEP)
            self.films.append(f)


class Openings(Season):
    """Short films with an opening: music and picture that begin and end at different moments, and all that can follow them."""

    def __init__(self, rng, lib):
        self.rng, self.lib = rng, lib
        some = float(rng.choice([0, 0, 0.55, 0.7]))          # so many episodes have other sound for some seconds, at the same place
        length = float(rng.uniform(34, 60) if some else rng.uniform(11, 48))
        self.title = sequence(rng, lib, length, rng.choice([0.1, 0.5, 0.8]))
        self.after = rng.choice(["cut", "black", "own card", "shared card", "date", "own picture", "last shot", "last shot", "dark", "dark", "fade", "small card"])
        late, last = float(rng.choice([0, 0, 0.6, -0.8, 3, -4])), rng.uniform(1, 7)
        longer = float(rng.choice([0, 0, -3, -9, 3, 7, 20]))
        if self.after == "last shot" and rng.random() < 0.7:
            late, longer = 0.0, last + rng.normal(0, 0.2)      # the music ends with it
        self.next, self.song = lib.cards[rng.integers(len(lib.cards))], noise(rng, (length + longer) / STEP)
        hole, self.films = (int(len(self.song) * rng.uniform(0.2, 0.7)), int(rng.uniform(4, 14) / STEP)), []
        for k in range(int(rng.integers(7, 10) if some else rng.integers(2, 9))):
            f = Film(lib, rng)
            f.broken = 0, 0
            if rng.random() < 0.3:
                f.card(f.pick(lib.cards), rng.uniform(0.5, 6))
            f.story(float(rng.choice([0, rng.uniform(0, 5), rng.uniform(5, 40)])))
            f.black(float(rng.choice([0, 0, 0.3, 1, 2.5])))
            f.mark()
            there = rng.random() < (1 if k == 0 else 0.9)
            f.line += self.title[:len(self.title) - int(rng.choice([0, 0, 0, 40]))] if there else sequence(rng, lib, length)
            at = f.marks[0] + late
            f.mark()
            if self.after == "last shot":                # a picture of its own up to the last beat
                f.put(ring(f.pick(lib.named if rng.random() < 0.8 else lib.scenes), int(last * STEPS)))
                f.black(float(rng.choice([0, 0.4, 1])))
            elif self.after == "small card":             # so small that it looks like black in a small picture
                f.black(rng.uniform(0, 1))
                f.card(f.pick(lib.little), rng.uniform(1, 6))
                f.black(rng.uniform(0, 2))
            elif self.after == "dark":
                f.black(float(rng.choice([0, rng.uniform(0, 1)])))
                f.story(rng.uniform(1, 6), lib.dark)
            else:
                self.follow(f, k)
            f.mark()
            f.story(rng.uniform(30, 60))
            f.line = lib.numbers(f.line)
            f.duration = round(f.now, 3)
            f.key_times, f.key_ids = np.zeros(1), f.line[:1]
            f.tail, f.sound = None, noise(rng, (f.duration - 2.6) / STEP)
            if there or rng.random() < 0.5:
                song = heard_again(rng, self.song)
                if k and rng.random() < some:
                    song[hole[0]:sum(hole)] = noise(rng, len(song[hole[0]:sum(hole)]))
                lay(f.sound, song, (at - LAG) / STEP)
            self.films.append(f)
        if rng.random() < 0.08:
            f = self.films[rng.integers(len(self.films))]
            at = f.marks[rng.integers(3)] + rng.uniform(-9, 9)
            f.broken = int(at * 1e6), int((at + rng.uniform(1, 9)) * 1e6)


def lettering(rng):
    """Where the points of some lines of text are."""
    mask = np.zeros((H, W), bool)
    for _ in range(int(rng.integers(1, 4))):
        h, w = int(rng.integers(1, 9)), int(rng.integers(2, 90))
        y, x = int(rng.integers(2, H - h - 2)), int(rng.integers(2, W - w - 2))
        mask[y:y + h, x:x + w] |= rng.random((h, w)) < 0.7
    return mask


class Stage:
    """Frames of 160 x 90 around a title on black, 12 per second."""

    def __init__(self, rng):
        self.rng, self.frames = rng, []
        self.level, self.noise = float(rng.choice([0, 0, 0, 3, 8, 16, 24])), float(rng.choice([0, 0, 0.6, 1.5]))
        self.bar = int(rng.choice([0, 0, 0, 11]))
        self.drift = cv2.resize(rng.uniform(-1, 1, (6, 40)).astype(np.float32), (4 * W, H), interpolation=cv2.INTER_CUBIC)

    def show(self, a):
        if self.noise:
            a = a + self.rng.normal(0, self.noise, a.shape)
        a = np.clip(np.rint(a), 0, 255).astype(np.uint8)
        if self.bar:
            a[:self.bar] = a[H - self.bar:] = 0
        self.frames.append(a)

    def black(self, n):
        for _ in range(n):
            self.show(np.full((H, W), self.level))

    def scene(self, n, light=None):
        """A picture that moves. Dark ones look nearly like a card."""
        rng, light = self.rng, light or float(self.rng.choice([6, 14, 30, 120]))
        speed, x = int(rng.integers(0, 4)), int(rng.integers(0, 2 * W))
        for k in range(n):
            self.show(self.level + light * (0.6 + self.drift[:, x + k * speed % W:][:, :W]))

    def card(self, n, mask=None, light=None):
        """Lettering that comes up, grows, moves in or simply stands there."""
        rng = self.rng
        mask, light = lettering(rng) if mask is None else mask, light or float(rng.uniform(30, 235))
        how, turn = rng.choice(["stand", "stand", "fade", "grow", "move", "leave", "wander"]), max(1, int(rng.choice([4, 9, 14, 20, 40])))
        behind = float(rng.choice([0, 0, 0, 5, 12]))
        for k in range(n):
            m, share = mask, 1.0
            if how == "fade":
                share = min(1.0, (k + 1) / turn, (n - k) / turn)
            elif how == "grow":
                m = mask & (np.arange(W) <= W * (k + 1) / turn)
            elif how == "move" and k < turn:
                m = np.roll(mask, 3 * (turn - k), 1)
            elif how == "leave" and k > n - turn:
                m = np.roll(mask, 3 * (k - n + turn), 1)
            elif how == "wander":
                m = np.roll(mask, k // 2, 1)
            a = np.where(m, max(self.level, light * share), self.level).astype(np.float32)
            if behind:
                a += behind * self.drift[:, 2 * k % (2 * W):][:, :W]
            self.show(a)

    def clip(self):
        return np.stack(self.frames) if self.frames else np.zeros((0, H, W), np.uint8)
