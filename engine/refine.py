"""Snap an approximate intro boundary to the picture: a hard cut, or the edge of a black gap.

Audio matching is good to a second or two; the eye notices the cut. Reads a few seconds of video around the boundary.
"""
import cv2
import numpy as np

import media

FPS, W, H = 12, 64, 36
LONG_BLACK = 4 * FPS         # a first scene can fade in from black for many seconds: never skip more empty black than this
LETTERING = 48               # brightest point of a frame with a title on it, however small; black and faint stars stay below


def frames(path, start, length):
    fs = list(media.frames(path, start, length, FPS, W, H, gray=True))
    return np.stack(fs).astype(np.int16) if fs else np.zeros((0, H, W), np.int16)


def lettered(path, start, length, fps=FPS):
    """Per frame: 0 nothing as bright as a title, 1 lettering on black, 2 a picture.
    Read larger than the rest: small credits on black vanish at 64 x 36."""
    return np.array([written(f) for f in media.frames(path, start, length, fps, 160, 90, gray=True, bars=True)], dtype=np.int8)


def dark_scene(path, start, end):
    """Second at which a scene in the dark follows a card on black, or None. start: the last second known to belong to the card.
    lettered() takes such a scene for lettering on black. But the black behind a card stays as it is, and behind a scene it is brighter."""
    lo = max(0.0, start - 2)
    base = np.array([float(np.median(f)) for f in media.frames(path, lo, end - lo, FPS, 160, 90, gray=True, bars=True)])
    known = int((start - lo) * FPS) - FPS // 2
    if known < FPS // 2 or len(base) < known + FPS:
        return None
    card = float(np.median(base[:known]))
    if card > 8:
        return None
    up = base >= card + 4
    return next((lo + k / FPS for k in range(known, len(up) - FPS + 1) if up[k:k + FPS].all()), None)


def after_cards(lit, others, ref, end):
    """(last frame of the opening, first frame that must not be skipped) inside a black stretch that ends at `end`.

    The name of the episode on black belongs to the opening: the neighbours show a card at the same moment. Lettering that only
    this episode has ("July 1945") belongs to the story, and so does whatever comes well after the last such card."""
    hit = np.nonzero(lit[:end])[0]
    hit = hit[hit > ref]
    votes = np.zeros(len(lit), dtype=int)
    for o in others:
        if len(o):
            card = np.convolve(o == 1, np.ones(2 * (FPS // 4) + 1), "same") > 0        # a quarter of a second of play
            n = min(len(card), len(votes))
            votes[:n] += card[:n]
    last = None
    for g in np.split(hit, np.nonzero(np.diff(hit) > FPS // 3)[0] + 1):
        if not len(g):
            continue
        if last is None and g[-1] <= ref + FPS / 2:            # the last title fades out
            ref = int(g[-1])
        elif last is not None and g[0] - last > 1.5 * FPS:
            return last, int(g[0])
        elif len(g) >= 3:
            good = votes[g] >= max(2, len(others) / 2)
            if good.mean() < 0.5:
                return ref if last is None else last, int(g[0])
            hold, first = FPS * 3 // 4, int(good.argmax())
            alone = np.convolve(~good[first:], np.ones(hold), "valid") > hold - 0.5 if len(g) - first >= hold else np.zeros(1, bool)
            if alone.any():                                    # a date that follows the name without a gap
                at = int(g[first + int(alone.argmax())])
                return at, at
            last = int(g[-1])
    return ref if last is None else last, end


def inside(f):
    """The frame without the black bars around the picture, or the one bar on one side of it. They only show around a picture whose own
    black is raised: in any other frame the dark rows can be part of the scene, so it stays as it is."""
    whole = f = np.asarray(f, np.float32)
    for _ in range(2):
        used = np.nonzero(f.max(1) > 4)[0]
        if len(used):
            f = f[used[0]:used[-1] + 1]
        f = f.T
    return np.ascontiguousarray(f) if np.median(f) > 4 and f.size >= whole.size / 2 else whole


def events(f):
    """Return (cut indexes, black runs as (first black, first non-black))."""
    if not len(f):
        return [], []
    diff = np.concatenate([[0.0], np.abs(np.diff(f, axis=0)).mean(axis=(1, 2))])
    cuts = []
    for i in range(1, len(f)):
        near = np.concatenate([diff[max(1, i - 6):i], diff[i + 1:i + 7]])
        if diff[i] >= 6 and len(near) and diff[i] >= 3 * (np.median(near) + 0.5) and diff[i] == diff[max(1, i - 2):i + 3].max():
            cuts.append(i)
    black = np.percentile(f.reshape(len(f), -1), 98, axis=1) < 28
    edges = np.nonzero(np.diff(np.concatenate([[False], black, [False]]).astype(np.int8)))[0]
    return cuts, [(int(a), int(b)) for a, b in zip(edges[::2], edges[1::2]) if b - a >= 3]


def same_moment(path, since, at, why, pairs, until):
    """Does the picture go away at the same moment in the neighbours too? Then what this episode shows alone between `since` and that
    moment is the card with its name, made to the length of the music. The first scene of a story does not end at the same moment in
    several episodes. Two neighbours and two thirds of them must agree.
    why: "black" (a black gap ends at `at`) or "cut". Of a black gap the beginning counts: the first scene can start in the dark, so
    its end differs. pairs: (file, shift) of the neighbours. until: the card must be gone by then, because the music is over."""
    if len(pairs) < 2 or why not in ("black", "cut") or not 1 <= at - since <= 8:
        return False
    ref, play = (at - since) * FPS, (0.35 if why == "black" else 0.2) * FPS

    def look(f, shift):
        """(first, last) frame of every black gap or cut from a second after `since` on; nothing when several shots come before `at`."""
        if since + shift < 0:
            return []
        cuts, blacks = events(frames(f, since + shift, at - since + 2))
        if why == "cut":
            blacks = [] if any(1.2 * FPS < c < ref - FPS / 2 for c in cuts) else [(c, c) for c in cuts]
        return [(a, b) for a, b in blacks if a >= FPS]
    moment = next((a for a, b in look(path, 0.0) if a - play <= ref <= b + play), None)
    if moment is None or since + moment / FPS > until:
        return False
    votes = sum(any(abs(a - moment) <= play for a, _ in look(f, shift)) for f, shift in pairs)
    return votes >= 2 and 3 * votes >= 2 * len(pairs)


def written(f):
    """What a frame of 160 x 90 shows: 0 nothing as bright as a title, 1 lettering on black, 2 a picture."""
    return 0 if (f >= LETTERING).sum() < 3 else 1 if np.percentile(f, 90) < 28 else 2


def same_card(f, g):
    a, b = f - f.mean(), g - g.mean()
    return (a * b).mean() >= 0.8 * max(float(a.std() * b.std()), 1e-6)


def part_of(f, card):
    """Is all the lettering of this frame also on the card? It can be fainter or not complete yet."""
    lit = f >= LETTERING
    return lit.sum() >= 3 and (lit & (card >= 0.7 * LETTERING)).sum() >= 0.8 * lit.sum()


def card_start(path, t, back=2.0, longest=32, fps=4):
    """`t` can lie inside a card on black, because it fades in, or because black with a few small words looks the same in every episode:
    the second at which its lettering comes up. Anything else stays."""
    for reach, rate in ((back, FPS), (longest, fps)):
        lo = max(0.0, t - reach)
        fs = [f.astype(np.float32) for f in media.frames(path, lo, t - lo + 0.3, rate, 160, 90, gray=True, bars=True)] if reach else []
        at = k = min(int(round((t - lo) * rate)), len(fs) - 1)
        if at < 0 or written(fs[at]) != 1:
            return t
        while k >= 0 and written(fs[k]) == 1 and part_of(fs[k], fs[at]):
            k -= 1
        if k >= 0:
            first = min(t, lo + (k + 1) / rate)
            return first if rate == FPS else card_start(path, first, longest=0)
    return t


def shared_card(path, t, pairs, fps=4, longest=32, inside=True):
    """The titles end at `t`. When a card with lettering on black follows at once, in the neighbours too, return (the second at which it
    comes, the second at which this episode has read it out, is it the same lettering there), else None. The same lettering in every
    episode is one more title of the opening; the name of the episode or a quotation is another one each time.
    How long it stays differs with the length of the text, so the card is followed here as long as it does not change. Other lettering
    after it (a date) is story. inside: `t` can lie inside the card."""
    if len(pairs) < 2:
        return None
    t = card_start(path, t) if inside else t
    fs = [f.astype(np.float32) for f in media.frames(path, t, longest, fps, 160, 90, gray=True, bars=True)]
    kinds = [written(f) for f in fs]
    first = next((k for k, v in enumerate(kinds[:2 * fps]) if v), None)
    if first is None or first + 2 * fps >= len(fs) or kinds[first] != 1:
        return None
    card = fs[first + fps]

    def plain(f):
        """A scene in the dark has a background that is not plain."""
        return np.percentile(f, 75) - np.percentile(f, 25) <= 3
    if not plain(card):
        return None

    def grown(f):
        """The same lettering with more letters: a title can build up one letter after the other."""
        lit = card >= LETTERING
        return (lit & (f >= LETTERING)).sum() >= 0.8 * lit.sum()
    quiet = cv2.dilate((card >= LETTERING).astype(np.uint8), np.ones((9, 9), np.uint8)) == 0
    still, raised = cv2.blur(card, (5, 5)), float(np.median(card)) >= 8

    def moves(f):
        """Something darker than the background passes: a scene with a light in it, not a card."""
        gone = still - cv2.blur(f, (5, 5))
        return raised and float((quiet & (gone - np.median(gone) > 6)).mean()) > 0.01

    def holds(k):
        return k < len(fs) and kinds[k] == 1 and plain(fs[k])
    end = first + fps
    while end < len(fs) and kinds[end] == 1 and (holds(end) or holds(end + 1)) and not moves(fs[end]):      # one bad reading is no end
        if not same_card(card, fs[end]):
            if end - first > 3 * fps or not grown(fs[end]):
                break
            card = fs[end]
        end += 1
    if end >= len(fs) or end - first < 1.5 * fps:                  # it never goes, or it is only a flash
        return None
    votes, alike, fine = 0, 0, 3 * fps                                       # the black before the card can be a second or two longer there, or
    hold = fine * 5 // 4                                           # so short that only a close reading sees it
    for f, shift in pairs:
        if t + shift >= 1:                                         # their card must come up here too: one that was already there is
            near = [x.astype(np.float32) for x in media.frames(f, t + shift - 1, 7, fine, 160, 90, gray=True, bars=True)]
            theirs = np.array([written(x) for x in near]) == 1     # the longer name of their episode, and says nothing about this card
            k = next((k for k in range(2, len(theirs) - hold + 1)
                      if theirs[k:k + hold].all() and not theirs[k - 2:k].any() and -3 <= k / 3 - fps - first <= 10), None)
            votes += k is not None
            alike += k is not None and same_card(card, near[k + hold - 1])
    if votes < 2 or 3 * votes < 2 * len(pairs):
        return None
    black = end
    while black < len(fs) and kinds[black] == 0 and black - end < LONG_BLACK // FPS * fps:
        black += 1
    return t, t + black / fps, bool(2 * alike > votes)


def opening_edge(path, t, kind, duration, exact=False, pairs=()):
    """Edge of the opening. t: where the sound shared with the other episodes starts or ends. Return (time, reason).

    A black gap that touches the shared sound belongs to the opening, so the marker sits where the story stops (or comes back).
    Without one it is the nearest hard cut. The search is short on the story side: a marker inside the story is the worse mistake.
    exact: t comes from the shared picture and is already right to a fraction of a second.
    pairs: (file, shift) of the neighbours, to tell the name of the episode from lettering in the story."""
    plain = "picture" if exact else "audio"
    if kind == "start" and t < 2.7:
        return 0.0, "file start"
    before, after = (7.0, 3.0) if kind == "start" else (3.0, 16.0)
    lo = max(0.0, t - before)
    f = frames(path, lo, min(duration, t + after) - lo)
    if len(f) < FPS:
        return t, plain
    cuts, blacks = events(f)
    ref = (t - lo) * FPS
    reach = (-0.7, 0.7) if exact else (-3.0, 2.5) if kind == "start" else (-2.5, 4.5)
    level = np.percentile(f.reshape(len(f), -1), 98, axis=1)
    lit, others = np.zeros(0, dtype=bool), []
    if kind == "end" and blacks:
        length = min(duration, t + after) - lo
        lit = lettered(path, lo, length)
        others = [lettered(p, lo + shift, length) for p, shift in pairs if lo + shift >= 0]
    near = []
    for a, b in blacks:
        # A dark scene is not black: keep only the part around the darkest frame, on the side of the story.
        low = a + int(level[a:b].argmin())
        if kind == "end":
            b = next((i for i in range(low, b) if level[i] > level[low] + 5), b)
        else:
            a = next((i + 1 for i in range(low, a - 1, -1) if level[i] > level[low] + 5), a)
        if a <= ref <= b:
            off = 0.0
        elif kind == "start" or ref > b:       # end: the music may still fade out while the story is back
            off = (b - ref) / FPS
        else:
            off = (a - ref) / FPS
            if off > 0.7 and any(ref - (0.7 if off < 2 else 2.5) * FPS <= c < a - FPS / 2 for c in cuts):
                continue                       # the opening ended with that cut, the black gap comes later in the story
        other = a
        if kind == "end":                      # the name of the episode on black still belongs to the opening
            done, stop = after_cards(lit, others, max(a, ref), b)
            other = min(b, stop, int(done) + LONG_BLACK)
        if reach[0] <= off <= reach[1] and (0 < other < len(f) or (kind == "start" and lo == 0)):
            near.append((abs(off), other))
    if near:
        return lo + min(near)[1] / FPS, "black"
    first, last = (-0.5, 0.5) if exact else (-2.5, 1.5) if kind == "start" else (-2.2, 2.5)
    near = [(abs(c - ref), c) for c in cuts if first <= (c - ref) / FPS <= last]
    return (lo + min(near)[1] / FPS, "cut") if near else (t, plain)


def dim_scene(fs):
    """A scene in the dark, not black: its brighter parts stand out from the rest. Real black is the same all over, at any level."""
    return len(fs) > 0 and float(np.median([np.percentile(f, 98) - np.median(f) for f in fs])) > 10


def before_card(f, a, b):
    """The part of a black stretch in front of the lettering that comes up in it. Small names on black are part of the stretch, and
    they stand out like the brighter parts of a dark scene."""
    level = np.percentile(f[a:b].reshape(b - a, -1), 98, axis=1)
    low = int(level.argmin())
    up = next((k for k in range(low, b - a) if level[k] > level[low] + 5), b - a)
    return f[a:a + up]


def faded_out(f, a, b):
    """The last picture goes on fading for a moment after it counts as black: the frame at which nothing of it is left."""
    level = np.percentile(f[a:b].reshape(b - a, -1), 98, axis=1)
    return a + next(k for k in range(b - a) if level[k] <= level.min() + 2)


def fade_in(path, t, back=1.5):
    """`t` is where a black gap ends. A first scene that comes up slowly is already there a little earlier, too dark to count: go back
    to the last frame that is still plain. Without a plain frame close by it stays."""
    lo = max(0.0, t - back)
    uneven = [float(np.percentile(x, 75) - np.percentile(x, 25)) >= 2
              for x in media.frames(path, lo, t - lo, FPS, 160, 90, gray=True, bars=True)]
    k = len(uneven)
    while k > 0 and uneven[k - 1]:
        k -= 1
    return lo + k / FPS if 0 < k < len(uneven) else t


def snap(path, t, kind, duration):
    """kind: 'start' or 'end'. Return (time, reason)."""
    before, after = (3.0, 4.0) if kind == "start" else (2.5, 6.0)
    lo = max(0.0, t - before)
    if kind == "start" and t < 1.5:
        return 0.0, "file start"
    f = frames(path, lo, min(duration, t + after) - lo)
    if len(f) < FPS:
        return t, "audio"
    cuts, blacks = events(f)
    blacks = [(faded_out(f, a, b), b) for a, b in blacks if not dim_scene(before_card(f, a, b))]
    ref = (t - lo) * FPS
    options = []
    for a, b in blacks:
        i = a if kind == "start" else b
        if 0 < i < len(f):                      # an edge outside the clip is unknown, not a boundary
            options.append((abs(i - ref) * 0.6, i, "black"))
    for c in cuts:
        if not any(a - 2 <= c <= b + 2 for a, b in blacks):
            options.append((abs(c - ref), c, "cut"))
    options = [o for o in options if o[0] <= 3.0 * FPS]
    if not options:
        return t, "audio"
    _, i, why = min(options)
    return lo + i / FPS, why
