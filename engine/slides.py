"""Closing montage: a row of still pictures after the story, before the preview of the next episode. Common in Korean series.

The names over it are too small for the text model and the pictures are other ones in every episode, so neither text nor the shared
picture finds it. What it always has is its form: pictures of a few seconds each, one after the other, either completely still
("frozen") or melting into each other ("dissolve"). A story can have such a row too, so it only counts near the end of the file and
when the neighbours have one of the same kind there.
"""
import functools
import math
import os

import cv2
import numpy as np

from media import duration_of
from refine import inside
from shared import grab

FPS = 10
WINDOW = 220                     # seconds read at the end of the file
REACH = 160                      # the row must end this close to the end of the file
SHORT, LONG = 14, 48             # frames one picture stays
UNEVEN = 5                       # frames the time between two soft changes may vary (standard deviation)
MOVES = 0.05                     # change within 0.4 s that a picture between two soft changes may show
MOVING = 0.06                    # more change than this within 0.4 s: a shot of the story. First pictures of real rows stay below 0.05
BURST = 6                        # frames running with that much change
PACE = 5                         # frames a still first picture may stay longer or shorter than the ones after it
AS_LONG = 0.65                   # seconds the first picture may be longer or shorter than in a neighbour
PARTNERS = 4                     # neighbours asked
GAP = 15                         # frames of black in front of the first picture that count as part of the row. Real series have up
                                 # to 1.3 s; more could be a last shot in the dark, which no brightness tells from black for sure


def black_frames(a):
    """Per frame: black, at any level and with some noise. A scene in the dark has parts that are brighter or darker than the rest."""
    def black(f):
        f = cv2.blur(inside(f), (3, 3))
        bottom, middle, top = np.percentile(f, (2, 50, 98))
        return top < 28 and top - middle <= 6 and middle - bottom <= 6 and f.max() - middle <= 12 and middle - f.min() <= 8
    return np.array([black(f) for f in a], dtype=bool)


def unlike(x, lag):
    """How different the frames `lag` apart are, 0 = the same picture, centred between them."""
    d = np.zeros(len(x))
    d[lag // 2:lag // 2 + len(x) - lag] = 1 - (x[lag:] * x[:-lag]).mean(1)
    return d


def frozen_rows(near, spread):
    """Five or more pictures in a row that do not move at all. A quiet last shot of the story can be as still as they are, but the
    pictures keep a pace and it does not: a first one of another length is left out."""
    edge = [i for i in range(4, len(near) - 4) if near[i] >= 0.08 and near[i] == near[i - 4:i + 5].max()]
    edge = [e for k, e in enumerate(edge) if k == 0 or e - edge[k - 1] > 4]
    still = []
    for p, q in zip(edge, edge[1:]):
        inner = near[p + 4:q - 3]
        still.append(SHORT <= q - p <= LONG and len(inner) > 3 and np.percentile(inner, 80) <= 0.006 and spread[p + 4:q - 3].mean() >= 8)
    out, k = [], 0
    while k < len(still):
        n = k
        while n < len(still) and still[n]:
            n += 1
        if n - k >= 5:
            first = k
            while n - first >= 4 and abs(edge[first + 1] - edge[first] - np.median(np.diff(edge[first + 1:n + 1]))) > PACE:
                first += 1
            if n - first >= 4:
                out.append((edge[first], edge[n]))
        k = max(n, k + 1)
    return out


def story_shot(moved):
    """Does somebody move in this shot, all the time or for more than half a second? He can walk in and then stand still. A closing
    picture can open with a flash or shake a little, but in real rows never for more than 4 frames running."""
    run = longest = 0
    for v in moved:
        run = run + 1 if v > MOVING else 0
        longest = max(longest, run)
    return len(moved) > 0 and bool(np.median(moved) > MOVING or longest >= BURST)


def dissolve_rows(x, near):
    """Five or more soft changes in a row without a hard cut between them, at an even pace and with pictures that hardly move.
    Soft shots inside a story come at any pace, and people and camera move in them."""
    step = np.concatenate([[0.0], 1 - (x[1:] * x[:-1]).mean(1)])
    wide = unlike(x, 12)
    hard = [i for i in range(1, len(x)) if step[i] >= 0.25 and step[i] == step[max(0, i - 3):i + 4].max()]
    soft = []
    for i in range(10, len(x) - 10):         # much changes over a second, but no single frame carries it
        if wide[i] >= 0.2 and wide[i] == wide[i - 8:i + 9].max() and step[i - 7:i + 8].max() <= 0.45 * wide[i]:
            if not soft or i - soft[-1] > 8:
                soft.append(i)
    out, run = [], []
    for i in soft + [None]:
        if run and (i is None or not SHORT <= i - run[-1] <= LONG or any(run[-1] < h < i for h in hard)):
            while len(run) > 1 and story_shot(near[run[0] + 6:run[1] - 5]):      # soft shots of the story in front of the row
                run.pop(0)
            if len(run) >= 5 and np.std(np.diff(run)) <= UNEVEN and \
                    np.median([np.median(near[p + 6:q - 5]) for p, q in zip(run, run[1:])]) <= MOVES:
                out.append(tuple(run))
            run = []
        run.append(i)
    return out


def opens_at_once(x, dark, at):
    """Does a picture begin here with a hard cut or after black? The first picture of every real row does. Somebody who walks through a
    shot changes the picture as much, but little by little."""
    if dark[max(0, at - 16):at + 5].any():
        return True
    lo, hi = max(1, at - 5), min(len(x) - 1, at + 6)
    if hi <= lo:
        return False
    step = 1 - (x[lo:hi] * x[lo - 1:hi - 1]).mean(1)
    k = lo + int(np.argmax(step))
    whole = 1 - float((x[max(0, k - 4)] * x[min(len(x) - 1, k + 4)]).mean())
    return bool(step.max() >= 0.28 and step.max() >= 0.6 * whole)


def first_picture(x, near, dark, p):
    """The row is noticed at its first soft change. Its first picture opened with the last clear change 1 to 7 seconds before that,
    and the black gap in front of it belongs to it. A change inside a dark shot is not that place: go on to where the picture comes."""
    peaks = [i for i in range(max(5, p - 70), p - 9) if near[i] >= 0.3 and near[i] == near[max(0, i - 4):i + 5].max()]
    at = peaks[-1] if peaks else p
    if peaks and not opens_at_once(x, dark, at):
        return p                                           # movement inside a shot of the story
    if dark[min(at + 4, p)]:
        at = next((i for i in range(at, p) if not dark[i:i + 3].any()), p)
    clear = next((i for i in range(at, p) if not dark[i:i + 3].any()), at)
    inner = near[clear + 6:p - 5]
    if len(inner) >= 3 and story_shot(inner):
        return p                                           # that is the last shot of the story, and it melts into the first picture
    k = next((i for i in range(at, max(0, at - 16), -1) if dark[i]), None)
    after = x[min(at + 4, len(x) - 1)]
    if k is not None and any((x[i] * after).mean() < 0.3 for i in range(k + 1, at - 2)):
        return at                                          # another picture stands between the black and the row
    while k is not None and k > 0 and dark[k - 1] and at - k < GAP:
        k -= 1
    return at if k is None else k


def rows_of(a, detail=False):
    """a: small grey pictures, FPS per second. {kind: [(first frame, last frame)]}
    detail: dissolve rows also get the frame at which their first picture is there and the frame of the first soft change."""
    if len(a) < 30:
        return {"frozen": [], "dissolve": []}
    x = a.reshape(len(a), -1).astype(np.float32)
    low, high = np.percentile(x, (25, 75), axis=1)
    dark = black_frames(a)
    card = high - low <= 2                   # names on a plain background stand still too, but they are credits and no pictures
    x -= x.mean(1, keepdims=True)
    spread = x.std(1)
    x /= np.maximum(spread, 1.0)[:, None]
    near = unlike(x, 4)
    melting, runs = [], dissolve_rows(x, near)
    for run in runs:
        p, q = run[0], run[-1]
        at = first_picture(x, near, dark, p)
        there = next((i for i in range(at, p) if not dark[i:i + 3].any()), at)
        melting.append((at, q, there, p) if detail else (at, q))
    # Quiet pictures that melt into each other look frozen as well. They are judged as melting ones only, also when that refuses them.
    frozen = [(p, q) for p, q in frozen_rows(near, np.where(card, 0.0, spread)) if not any(p < m[1] and m[0] < q for m in melting)]
    return {"frozen": frozen, "dissolve": melting}


@functools.lru_cache(maxsize=64)
def _late_rows(path, stamp):
    dur = duration_of(path)
    lo = max(0.0, dur - WINDOW)
    return {kind: [tuple(lo + k / FPS for k in row) for row in rows if dur - (lo + row[1] / FPS) <= REACH]
            for kind, rows in rows_of(grab(path, lo, dur - lo, FPS), detail=True).items()}


def late_rows(path):
    """Rows near the end of the file, in seconds. Remembered, because the next episodes of the season ask for the same files."""
    st = os.stat(path)
    return _late_rows(path, (st.st_size, st.st_mtime_ns))


def quick_cuts(a):
    """Frames at which the picture changes at once. From one plain frame to the next nothing changes, whatever the numbers say."""
    if not len(a):
        return []
    x = a.reshape(len(a), -1).astype(np.float32)
    x -= x.mean(1, keepdims=True)
    spread = x.std(1)
    x /= np.maximum(spread, 1.0)[:, None]
    flat = (spread < 3) | black_frames(a)
    step = np.concatenate([[0.0], np.where(flat[1:] & flat[:-1], 0.0, 1 - (x[1:] * x[:-1]).mean(1))])
    return [i for i in range(1, len(x)) if step[i] >= 0.25 and step[i] == step[max(0, i - 3):i + 4].max()]


def barred(a):
    """Per frame: black bars above and below a picture."""
    lit = np.percentile(a, 90, axis=2) >= 24
    return ~lit[:, 0] & ~lit[:, -1] & lit[:, 6:-6].any(axis=1)


def behind_the_scenes(path, start):
    """The last episode can show pictures of the crew before the names. Return the second at which they begin, or None.
    A fast scene has quick cuts too, so two things are needed: far more of them than a scene has, and another shape of the
    picture, bars in the story and none in these."""
    a = grab(path, max(0.0, start - 20), min(20.0, start), FPS)
    if len(a) < 15 * FPS or len(quick_cuts(a)) < 12 or barred(a).mean() > 0.1:
        return None
    lo = max(0.0, start - WINDOW)
    if not barred(grab(path, lo, 20.0, 1)).any():          # no bars in the story either: spares the long reading
        return None
    a = grab(path, lo, start - lo, FPS)
    cuts, bars = quick_cuts(a), barred(a)
    k = len(cuts) - 1
    if k < 0 or len(a) - cuts[-1] > 10 * FPS:
        return None
    while k > 0 and cuts[k] - cuts[k - 1] <= 3 * FPS:
        k -= 1
    # The quick cuts can touch the last scene: the change of shape is the exact place.
    at = next((c for c in cuts[k:] if bars[max(0, c - 2 * FPS):c].mean() >= 0.9 and bars[c:c + 2 * FPS].mean() <= 0.1
               and bars[c:].mean() <= 0.1), None)
    if at is None or len([c for c in cuts if c >= at]) < 40 or len(a) - at < 40 * FPS or bars[:at].mean() < 0.8:
        return None
    return lo + at / FPS


def scene_between(path, a, b):
    """Is there story between the last change of the row and the names? The last picture of the row may stand there, black, or a plain
    card. Anything that moves, or another picture after a cut, may be a last shot of the story."""
    clip = grab(path, a, b - a, FPS)
    if len(clip) < FPS:
        return b - a >= 1                                  # nothing could be read there: unknown, so it may be story
    black = black_frames(clip)
    x = clip.reshape(len(clip), -1).astype(np.float32)
    low, high = np.percentile(x, (25, 75), axis=1)
    x -= x.mean(1, keepdims=True)
    x /= np.maximum(x.std(1), 1.0)[:, None]
    cuts = quick_cuts(clip)
    picture = ~black & (high - low > 2)
    if sum(bool(picture[c - 1] and picture[min(c + 1, len(clip) - 1)]) for c in cuts) > 2:
        return True                                        # quick shots
    for p, q in zip([0] + cuts, cuts + [len(clip)]):
        if q - p < (4 if p else 6) or np.median(high[p:q] - low[p:q]) <= 2 or black[p:q].mean() >= 0.8:
            continue
        if p > 0:
            return True
        settled = x[min(p + 8, q - 5):q]                   # the picture may still be melting in
        if np.percentile(1 - (settled[4:] * settled[:-4]).mean(1), 80) > 0.01:
            return True
    return False


def montage(path, dur, files, before=None, report=None):
    """(start, end) of the closing montage, or None. files: the neighbours, closest first.
    report: called with the error of a neighbour that cannot be read.
    before: the start of the credits found so far; only a row that begins earlier is of interest."""
    if len(files) < 2 or (before is not None and before <= dur - WINDOW):
        return None
    mine = {}
    for kind, rows in late_rows(path).items():
        row = next((r for r in rows if before is None or r[0] < before - 1), None)
        if row:
            mine[kind] = row
    for kind, row in sorted(mine.items(), key=lambda kr: kr[1]):
        asked = min(PARTNERS, len(files))
        need, have, miss, alike = max(2, math.ceil(asked / 2)), 0, 0, 0
        # A last shot of the story that melts into the row looks like its first picture, and somebody who walks in it can look like a
        # soft change. No measure of the picture tells them apart for sure. But the first picture stays about as long in every episode,
        # and a last shot does not. Unless two neighbours and most of those with a row say so, nobody knows where the story ends, and
        # the credits found by their names stay as they are.
        melts = len(row) > 2
        stays = row[3] - row[2] if melts else 0
        # Black in front of the first picture ends the story. After a mere cut that picture can still be a last shot in which nothing
        # moves, so the marker waits until it melts into the next one: some seconds of pictures stay, but no story is lost.
        begin = row[3] if melts and row[2] <= row[0] else row[0]
        if before is not None and begin >= before - 1:
            continue
        for f in files:
            try:
                rows = late_rows(f)[kind]
                found = bool(rows)
            except Exception as exc:             # a neighbour that cannot be read has no vote
                if report:
                    report(exc)
                continue
            have, miss = have + found, miss + (not found)
            alike += stays > 0 and any(len(r) > 2 and abs(r[3] - r[2] - stays) <= AS_LONG for r in rows)
            if have >= need and (not melts or (alike >= 2 and 2 * alike >= len(files))):      # the others cannot change it
                return begin, row[1]
            if have < need and miss > asked - need:
                break
            if melts and not alike and have + miss >= PARTNERS:      # none of the closest says so: the far ones could by chance
                break
        if melts and have >= need and alike >= 2 and 2 * alike >= have:
            return begin, row[1]
    return None
