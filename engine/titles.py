"""Short title cards: the name of the series on black between two scenes, 12 seconds or more, at another time in every episode and too
short (or with too little sound) for the audio comparison. Only asked when that comparison found no opening.

The key pictures of the file show where it is dark for a while. Those places are read closely, and the one whose lettering the
neighbours show too, frame by frame, is the title. What only this episode has (a date, a letter, a dark scene) finds no partner.
"""
import functools
import os
from concurrent.futures import ThreadPoolExecutor

import cv2
import numpy as np

import media
from refine import FPS as FINE, LETTERING, fade_in
from shared import FLAT, FPS, alike, grab

HEAD = 900                       # seconds searched at the start of the file
LOGOS = 14.0                     # a dark stretch that begins earlier belongs to the logos of the studio
LEAST, MOST = 12.0, 40.0         # seconds a title may take
PLACES = 10                      # dark places read closely in one file
PARTNERS = 4                     # neighbours asked
SAME = 2.0                       # seconds of lettering that must be the same
PLAIN = 3                        # grey levels between the quarters of a frame with nothing but lettering on it
BLACK = 34                       # brightest point a black frame may have, noise included


def dark_places(at, pictures):
    """[(from, to)] in seconds: at least two dark key pictures running, or one that stands for a long time."""
    dark = np.percentile(pictures.reshape(len(pictures), -1), 90, axis=1) < 28 if len(pictures) else np.zeros(0, bool)
    out, k = [], 0
    while k < len(at):
        n = k
        while n < len(at) and dark[n]:
            n += 1
        if n > k and n < len(at) and at[k] >= LOGOS and 6 <= at[n] - at[k] <= MOST + 10:
            out.append((float(at[max(0, k - 1)]), float(at[n])))
        k = max(n, k + 1)
    return out[:PLACES]


def lettering_on_black(a):
    """Enough frames with lettering on a plain dark background? A little looser than what plain_around() asks for in the end, so a
    place without them could never become a title, and the neighbours need not be read for it."""
    if not len(a):
        return False
    x = a.reshape(len(a), -1)
    low, high = np.percentile(x, (25, 75), axis=1)
    return int(((high - low <= PLAIN + 2) & (high < 32) & (x.std(1) >= FLAT)).sum()) >= 0.8 * SAME * FPS


@functools.lru_cache(maxsize=16)
def _clips(path, stamp):
    found = [(lo, grab(path, lo, hi - lo, FPS)) for lo, hi in dark_places(*media.key_frames(path, HEAD, 64, 36))]
    return [(lo, a) for lo, a in found if lettering_on_black(a)]


def clips(path):
    """[(second, small pictures)] of the dark places. Remembered, because the next episodes of the season ask for the same files."""
    st = os.stat(path)
    return _clips(path, (st.st_size, st.st_mtime_ns))


def matched(a, b):
    """(the frames in a whose lettering b shows in step with it, how many frames later b shows it), or None."""
    need, best = int(SAME * FPS), None
    if len(a) < need or len(b) < need:
        return None
    lit_a, lit_b = (x.reshape(len(x), -1).std(1) >= FLAT for x in (a, b))
    for shift in range(need - len(a), len(b) - need + 1):
        lo, hi = max(0, -shift), min(len(a), len(b) - shift)
        both = lit_a[lo:hi] & lit_b[lo + shift:hi + shift]
        if both.sum() < need:
            continue
        hit = np.nonzero(alike(a[lo:hi], b[lo + shift:hi + shift]) & both)[0]
        if len(hit) >= need and hit[-1] - hit[0] <= 2 * len(hit) and (best is None or len(hit) > best[0]):
            best = len(hit), lo + hit, shift
    return best and best[1:]


def same_lettering(a, b):
    found = matched(a, b)
    return found and found[0]


def next_card(path, t, fps=4):
    """Seconds after `t`, the last moment of the shared lettering, at which other lettering on black begins and stays for a second, or
    None: the name of the episode, or a date in the story."""
    fs = [np.asarray(f, np.float32) for f in media.frames(path, max(0.0, t - 0.25), 12, fps, 160, 90, gray=True, bars=True)]
    if not fs:
        return None
    a = fs[0] - fs[0].mean()

    def card(f):
        b = f - f.mean()
        low, high, top = np.percentile(f, (25, 75, 90))
        return (f >= LETTERING).sum() >= 3 and top < 28 and high - low <= PLAIN and (a * b).mean() < 0.5 * max(float(a.std() * b.std()), 1e-6)
    cards = [card(f) for f in fs]
    return next((k / fps for k in range(len(cards) - fps + 1) if all(cards[k:k + fps])), None)


def still(fs):
    """Lettering stands still; a scene in the dark moves."""
    a, b = (f.astype(np.float32) - f.mean() for f in (fs[len(fs) // 3], fs[2 * len(fs) // 3]))
    return float((a * b).mean()) >= 0.95 * max(float(a.std() * b.std()), 1e-6)


def settled(fs):
    """Lettering stays in its place. It can grow letter by letter, fade, or come in with a movement and then stand, but a light or a
    figure goes somewhere else. Nothing may move behind it: a lit window stands still too."""
    fs = [np.asarray(x, np.float32) for x in fs]
    lit = [f > np.median(f) + 20 for f in fs]
    lag = min(FINE, len(fs) // 2)
    behind = []
    for f, g, a, b in zip(fs, fs[lag:], lit, lit[lag:]):
        near = cv2.dilate((a | b).astype(np.uint8), np.ones((9, 9), np.uint8)) > 0
        change = cv2.blur(g, (5, 5)) - cv2.blur(f, (5, 5))
        behind.append(np.abs(change - np.median(change))[~near].max(initial=0) > 6)
    if np.mean(behind or [True]) > 0.3:
        return False
    pairs = [(a & b).sum() >= 0.8 * min(a.sum(), b.sum()) if min(a.sum(), b.sum()) >= 3 else None for a, b in zip(lit, lit[lag:])]
    known = [p for p in pairs if p is not None]
    if len(known) >= 3 and np.mean(known) >= 0.9:
        return True
    at = len(lit) * 3 // 4                                 # it came in with a short movement and then stands until it goes

    def stands(k):
        return min(lit[k].sum(), lit[at].sum()) >= 3 and (lit[k] & lit[at]).sum() >= 0.8 * min(lit[k].sum(), lit[at].sum())
    first = last = at
    while first > 0 and stands(first - 1):
        first -= 1
    while last < len(lit) - 1 and stands(last + 1):
        last += 1
    place = cv2.dilate(lit[at].astype(np.uint8), np.ones((5, 5), np.uint8)) > 0
    # A longer movement, or one after it, can be a scene in the dark next to a caption. Then there is no marker: better none than story lost.
    return first <= 1.5 * FINE <= last - first + 1 and all((x & ~place).sum() < 3 for x in lit[last + 1:])


def edges_of(fs, a, b, cards=True):
    """fs: grey frames, FINE per second. a, b: first and last frame of the shared lettering. Return (first black frame before it, first
    frame of the story after it), or None. Only real black is followed: a night scene is nearly as dark as a title, but it has lights.
    After the shared lettering one more card on black may follow, the name of the episode. cards: the neighbours have one there too.
    Without that it can be a date, which is story."""
    plain = [np.percentile(f, 75) - np.percentile(f, 25) <= PLAIN and np.percentile(f, 75) < 28 for f in fs]
    if not 0 <= a <= b < len(fs) or np.mean(plain[a:b + 1]) < 0.9:
        return None
    top = np.array([float(cv2.blur(np.asarray(f, np.float32), (3, 3)).max()) for f in fs])      # single bright points are noise
    low = top[max(0, a - 5 * FINE):b + 5 * FINE].min()
    if low > BLACK:                                        # no black near the title: its edges are unknown
        return None
    # Bars around the picture are the edges that stay black in every frame. An edge that is dark only for a while is a door or a figure.
    most = np.max([np.asarray(f) for f in fs], axis=0) > 4
    rows, columns = np.nonzero(most.any(1))[0], np.nonzero(most.any(0))[0]
    if not len(rows):
        return None
    picture = np.s_[rows[0]:rows[-1] + 1, columns[0]:columns[-1] + 1]
    even = [np.median(f) - cv2.blur(f, (3, 3)).min() <= 8 for f in (np.ascontiguousarray(x[picture], np.float32) for x in fs)]
    black = np.array(plain) & np.array(even) & (top <= min(low + 6, BLACK))

    def other(p, q, ref):
        """The frames between p and q with something else on them than the lettering of frame `ref`, [] when it is only a moment."""
        a = np.asarray(fs[ref], np.float32) - np.mean(fs[ref])
        odd = [k for k in range(p, q) if (a * (fs[k] - np.mean(fs[k]))).mean() < 0.5 * max(float(a.std() * np.std(fs[k])), 1e-6)]
        return odd if len(odd) >= FINE // 2 else []
    start = a
    while start > 0 and plain[start - 1] and not black[start - 1]:      # the lettering fades in
        start -= 1
    if start == 0 or not black[start - 1] or other(start, a, a):
        start = a                                          # no black in front of it: nothing says where the story stopped
    lead = start
    while start > 0 and black[start - 1]:
        start -= 1

    def over(k, ref=None):
        """The black after the lettering at k: (its first frame, the first frame that is not black any more, was there a second card in
        between), or None. ref: a frame of the lettering, else the clearest one: the first is still fading in and is like nothing."""
        begin = k
        while k < len(fs) and plain[k] and not black[k]:
            k += 1
        odd = other(begin, k, max(range(begin, k), key=lambda j: (fs[j] >= LETTERING).sum()) if ref is None else ref) if k > begin else []
        if k == len(fs) or not black[k] or (odd and not (cards and settled(fs[odd[0]:odd[-1] + 1]))):
            return None
        n = k
        while n < len(fs) and black[n]:
            n += 1
        return None if n == len(fs) else (k, n, bool(odd))
    gap = over(b, b)
    if gap is None or start == 0:
        return None
    rest = [float(np.max(f)) for f in fs[start:lead]]      # the last lights of a scene that fades out are still story
    if rest:
        start += next(k for k, v in enumerate(rest) if v <= np.percentile(rest, 25) + 6)
    card = over(gap[1]) if cards and not gap[2] else None
    if card and not card[2] and FINE <= card[0] - gap[1] <= 8 * FINE and still(fs[gap[1]:card[0]]):
        gap = card
    return start, gap[1]


def plain_around(path, first, last, cards=True):
    """Where the story stops before the lettering and where it comes back, in seconds, or None."""
    lo = max(0.0, first - 15)
    fs = list(media.frames(path, lo, last + 20 - lo, FINE, 160, 90, gray=True, bars=True))
    found = edges_of(fs, int((first - lo) * FINE), int((last - lo) * FINE), cards)
    return found and (lo + found[0] / FINE, lo + found[1] / FINE)


def together(per_partner):
    """per_partner: for every neighbour a list of the frames whose lettering it shares. [(votes, first, last)], most votes first, then the
    longest: stretches in which at least two neighbours share the very same frames, not a card here and another card there."""
    masks = [set(int(k) for hit in hits for k in hit) for hits in per_partner]
    every = sorted(set().union(*masks)) if masks else []
    joint = np.array([k for k in every if sum(k in m for m in masks) >= 2], dtype=int)
    out = []
    for part in np.split(joint, np.nonzero(np.diff(joint) > 3 * FPS)[0] + 1):
        if len(part) >= SAME * FPS:
            votes = sum(sum(int(k) in m for k in part) >= SAME * FPS for m in masks)
            if votes >= 2:
                out.append((votes, float(part[0]), float(part[-1])))
    return sorted(out, key=lambda r: (-r[0], r[1] - r[2]))


def find_title(path, near, report=None):
    """The same form as find_intro(), or None. report: called with the error of a neighbour that cannot be read."""
    near = near[:PARTNERS]
    if len(near) < 2:
        return None

    def read(f):
        try:
            return clips(f)
        except Exception as exc:                           # a neighbour that cannot be read has no vote
            if report:
                report(exc)
            return []
    mine = clips(path)
    if not mine:
        return None
    with ThreadPoolExecutor(2) as pool:
        others = list(pool.map(read, near))
    found = []
    for lo, a in mine:
        hits = [[(m[0], lo_b - lo + m[1] / FPS) for lo_b, m in ((lo_b, matched(a, b)) for lo_b, b in o) if m] for o in others]
        for votes, first, last in together([[h for h, _ in o] for o in hits]):
            partners = []                                  # (neighbour, how many seconds later the same lettering stands there)
            for f, o in zip(near, hits):
                n, later = max(((int(((h >= first) & (h <= last)).sum()), later) for h, later in o), default=(0, 0.0))
                if n >= SAME * FPS:
                    partners.append((f, later))
            found.append((votes, lo + first / FPS, lo + last / FPS, partners))

    def follows(f, t):
        try:
            return next_card(f, t)
        except Exception as exc:
            if report:
                report(exc)
            return None
    for votes, first, last, partners in sorted(found, key=lambda r: (-r[0], r[1] - r[2]))[:PLACES]:
        own = next_card(path, last)
        cards = own is not None and sum(c is not None and abs(c - own) <= 3 for c in (follows(f, last + later) for f, later in partners)) >= 2
        edges = plain_around(path, first, last, cards)
        if edges is None:
            continue
        start, end = edges[0], fade_in(path, edges[1])
        if LEAST <= end - start <= MOST:
            title = plain_around(path, first, last, False) if cards else None      # the end in front of the name of the episode
            stop = title[1] if title and title[1] < end - 1 and title[1] - start >= LEAST else None
            return {"start": round(start, 3), "end": round(stop or end, 3), "confidence": "medium",
                    "method": f"title card {votes}/{len(near)}{'+card' if stop else ''}", **({"card_end": round(end, 3)} if stop else {})}
    return None
