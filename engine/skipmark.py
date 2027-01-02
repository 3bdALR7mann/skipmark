"""SkipMark engine: intro and end-credits times for any local video file.

Episodes: compares the file with its neighbours in the same folder/season (repeated audio) and reads the picture.
Single videos and films: end credits only, from the picture.

CLI:  python skipmark.py <video or folder> [--json] [--edl] [--force] [--refine] [--skip-card]
"""
import argparse
import contextlib
import hashlib
import json
import os
import re
import sys
import threading
from concurrent.futures import ThreadPoolExecutor

import numpy as np

import media
import plex_credits
from credits import CARD, H, W, find_credits, logo_mask, refined_credits, text_map
from intro import CACHE, LAG, STEP, NoChromaprint, NoSound, compare, consensus, exact_runs, fingerprint
from media import duration_of
from refine import dark_scene, fade_in, opening_edge, same_moment, shared_card
from shared import FPS as PICS, black_until, equal_frames, opening_last, opening_pairs, opening_start, own_picture, same_opening
from titles import find_title

VERSION = 49                   # part of the cache key: raise it when results can change
VIDEO = {".mkv", ".mp4", ".m4v", ".avi", ".mov", ".ts", ".m2ts", ".webm", ".wmv", ".mpg", ".mpeg"}
EPISODE = re.compile(r"[Ss](\d{1,2})[ ._-]*[Ee](\d{1,4})(?!\d)|(?<!\d)(\d{1,2})x(\d{2,4})(?!\d)")
# "E01", "Ep 01", "Episode 1": no season in the name, so it comes from the folder ("Season 01", "S1").
# Resolutions (1080p/720p/1080i) and separated years (WALL-E.2008, Episode.2023) are excluded.
# The Arabic word is often written with a plain "ه" at its end.
EPISODE_ONLY = re.compile(r"(?<![^\W\d_])(?:episode|ep|e|(?:ال)?حلق[ةه])([ ._-]*)(\d{1,4})(?!\d|[pi](?:[^a-zA-Z]|$))", re.IGNORECASE)
SEASON_DIR = re.compile(r"(?<![^\W\d_])(?:season|s|الموسم|موسم)[ ._-]*(\d{1,2})$", re.IGNORECASE)
NEIGHBOURS = 7
RESOLUTION = re.compile(r"\d{3,4}[pi]|[48]k")
LOCK = threading.Lock()       # one heavy analysis at a time


REPLACED = "the file was replaced while it was read, try again"


class Replaced(RuntimeError):
    """The file is not the one that was read any more: the times found belong to the old one."""


def stamp(path):
    """Changes whenever the file is replaced or still being written. None = not there."""
    try:
        st = os.stat(path)
        return st.st_size, st.st_mtime_ns
    except OSError:
        return None


def _episode_only(name):
    for m in EPISODE_ONLY.finditer(name):
        if m[1] and 1900 <= int(m[2]) <= 2099:
            continue
        return m
    return None


def episode_key(path):
    """(season, episode) or None. Season 0 = not written anywhere."""
    name = os.path.splitext(os.path.basename(path))[0]
    m = EPISODE.search(name)
    if m:
        return (int(m[1]), int(m[2])) if m[1] else (int(m[3]), int(m[4]))
    m = _episode_only(name)
    if not m:
        return None
    season = SEASON_DIR.search(os.path.basename(os.path.dirname(path)))
    return (int(season[1]) if season else 0, int(m[2]))


def show_title(path):
    """The part of the file name before the episode number, for comparing two files."""
    name = os.path.splitext(os.path.basename(path))[0]
    m = EPISODE.search(name) or _episode_only(name)
    return re.sub(r"[\W_]+", " ", name[:m.start()] if m else name).strip().lower()


def plain_title(title):
    """(show_title() without year and resolution at its end, the year or None). A show may be called "1923"."""
    words, year = title.split(), None
    while len(words) > 1:
        if year is None and re.fullmatch(r"\d{4}", words[-1]) and 1900 <= int(words[-1]) <= 2099:
            year = int(words[-1])
        elif not RESOLUTION.fullmatch(words[-1]):
            break
        words.pop()
    return " ".join(words), year


def longer_names(scan, folder, name, years, taken):
    """{number: file} of the names that go on where this one ends, or the other way round. years: of the files with this name.
    Nothing when it can be several shows: a number comes twice, there is more than one year, or two names go on in different ways."""
    names, years, found = set(), set(years), {}

    def related(other):
        theirs, when = plain_title(other)
        if theirs != name and theirs and (theirs.startswith(name + " ") or name.startswith(theirs + " ")):
            names.add(theirs)
            years.update({when} - {None})
            return True
        return False
    scan([folder], related, own=True)
    chain = sorted(names, key=len)
    if len(years) > 1 or not all(b.startswith(a + " ") for a, b in zip(chain, chain[1:])):
        return found
    for one in chain:
        part = scan([folder], lambda other: related(other) and plain_title(other)[0] == one, own=True)
        if part.keys() & {*taken, *found}:
            return {}
        found.update(part)
    return found


def neighbours(path, trouble=None):
    """Closest episodes of the same season, one file per episode: same folder, else sibling folders (one per episode)."""
    me = episode_key(path)
    if not me:
        return []
    folder = os.path.dirname(os.path.abspath(path))

    def scan(folders, fits=lambda other: True, own=False):
        """{number: file}. own: the number of this episode too."""
        best = {}
        for d in folders:
            try:
                names = sorted(os.listdir(d))
            except OSError as exc:
                if trouble is not None and d == folder:
                    trouble.append(f"the folder could not be read: {exc}"[:160])
                continue
            for name in names:
                if os.path.splitext(name)[1].lower() in VIDEO:
                    key = episode_key(os.path.join(d, name))
                    if key and key[0] == me[0] and (own or key[1] != me[1]) and fits(show_title(name)):
                        best.setdefault(key[1], os.path.join(d, name))
        return best

    mine = show_title(path)                   # several shows in one folder: take this one, "Dark" without "Dark Matter"
    name, year = plain_title(mine)

    def same(other):                          # "Ep01.mkv" says nothing about the show
        return not mine or not other or plain_title(other) == (name, year)

    years = set()                             # of all the files with this name

    def undated(other):                       # one of the two has no year: "Show" and "Show 1999"
        theirs = plain_title(other)
        if theirs[0] == name and theirs[1]:
            years.add(theirs[1])
        return not same(other) and theirs[0] == name and None in (year, theirs[1])
    best = {**scan([folder], same), **scan([folder], lambda other: other == mine)}
    alike = scan([folder], undated, own=True)
    # The same number twice, or "Show 1999" and "Show 2003": several shows, and nobody knows whose the file without a year is.
    several = len(years) > 1 or bool(alike.keys() & {me[1], *best})
    if not several:
        best = {**alike, **best}
        if mine and SEASON_DIR.search(os.path.basename(folder)):     # the folder is one season: "Harbor S05E01" belongs to "Harbor P D S05E02"
            best = {**longer_names(scan, folder, name, years | {year} - {None}, {me[1], *best}), **best}
    if len(best) < 2:
        try:
            titles = [show_title(n) for n in os.listdir(folder) if os.path.splitext(n)[1].lower() in VIDEO]
            if len(set(titles)) == len(titles) and not several:   # no title comes twice: the words before the number name the episode, not the show
                best = scan([folder])
            up = os.path.dirname(folder)
            # Only when this folder holds a single episode, so unrelated shows are never mixed in.
            if len(best) < 2 and up != folder and len(titles) <= 2:
                if not mine:                      # "Ep01.mkv" says nothing about the show
                    return []
                subs = sorted(e.path for e in os.scandir(up) if e.is_dir())[:200]
                best = scan([up] + subs, lambda other: other == mine)
        except OSError:                           # a folder that may not be listed: nothing to compare with
            pass
    return [best[e] for e in sorted(best, key=lambda e: abs(e - me[1]))[:NEIGHBOURS]]


def head(path, dur):
    return fingerprint(path, min(dur * 0.4, 1500))


def tail(path, dur):
    n = min(600, dur * 0.2)
    off = int(dur - n)
    return off, fingerprint(path, n + 5, off)


def tail_runs(a, others):
    """Stretches of end audio shared with at least 40 % of the neighbours: [(start_s, end_s, share)]."""
    if len(others) < 2:
        return []
    cover = np.zeros(len(a) + 1, dtype=np.int32)
    for b in others:
        mask = np.zeros(len(a) + 1, dtype=bool)
        for s, e in compare(a, b)[0]:
            mask[s:e] = True
        cover += mask
    need = max(2, int(np.ceil(len(others) * 0.4)))
    edges = np.nonzero(np.diff(np.concatenate([[False], cover >= need, [False]]).astype(np.int8)))[0]
    out = []
    for s, e in zip(edges[::2], edges[1::2]):
        share = float(np.median(cover[s:e])) / len(others)
        if out and (s * STEP - out[-1][1]) <= 10:
            out[-1] = (out[-1][0], e * STEP, max(share, out[-1][2]))
        else:
            out.append((s * STEP, e * STEP, share))
    return [r for r in out if r[1] - r[0] >= 12]


def runs_along(path, lo, hi, edge, pairs):
    """The neighbours whose picture is the same through this part of the opening, without a scene in it and up to its outer edge.
    edge: "start" or "end", the side on which the story is."""
    out = []
    for k in range(0, len(pairs), 3):
        part = pairs[k:k + 3]
        for (f, _), same in zip(part, equal_frames(path, part, lo, hi - lo, soft=True)):
            if len(same) < 0.8 * (hi - lo) * PICS:
                continue
            last = same[:5 * PICS] if edge == "start" else same[-5 * PICS:]
            hole = max(np.diff(np.concatenate([[-1], np.nonzero(same)[0], [len(same)]]))) - 1
            if same.mean() >= 0.5 and last.mean() >= 0.4 and hole <= 5 * PICS:
                out.append(f)
        if len(out) >= 2:
            break
    return out


def only_partner(path, start, end, pairs, along, asked):
    """A version of the opening that only two episodes have: the neighbour that carries the added part must show the same picture for
    half of the time, and nearly all neighbours must share half a minute of sound."""
    if end - start < 30 or len(pairs) < max(5, 0.8 * asked):
        return False
    half = min(end - start, 40.0) / 2
    same = equal_frames(path, [p for p in pairs if p[0] in along], (start + end) / 2 - half, 2 * half, soft=True)
    return any(x.sum() >= half * PICS for x in same)


def shared_sound(path, a, others, report=None):
    """(start, end, support) of the sound most neighbours share, or None. Two pieces of it are taken as one only when the picture is
    the same in the added part too: music of the opening that plays under a scene before it is story."""
    each = [exact_runs(a, b) for _, b in others]
    whole, safe = consensus(each, len(a)), consensus(each, len(a), bridge=False)
    if not whole or whole == safe:
        return whole
    s, e, _ = whole
    inside = safe and s - 1 <= safe[0] and safe[1] <= e + 1
    left, right = safe[:2] if inside else ((s + e) / 2, (s + e) / 2)
    try:
        for lo, hi, edge in ((s, left, "start"), (right, e, "end")):
            if hi - lo <= 1:
                continue
            along = runs_along(path, lo + LAG, hi + LAG, edge, opening_pairs(a, others, (lo + hi) / 2, most=len(others)))
            if len(along) < 2:
                pairs = opening_pairs(a, others, (s + e) / 2, most=len(others))
                if not along or not only_partner(path, s + LAG, e + LAG, pairs, along, len(others)):
                    return safe
    except Exception as exc:                               # the picture cannot be read now: only what the sound proves by itself
        if report:
            report(exc)
        return safe
    return whole


def lettering(path, start, end, dur):
    """Is there text that stays in its place on what this episode shows alone, and no channel logo? Without it that is the first shot of
    the story, cut on the last beat of the music."""
    logo = logo_mask(path, dur)
    maps = [text_map(f) & ~logo for f in media.frames(path, start + 0.3, max(0.5, end - start - 0.5), 2, W, H)]
    size = [int(m.sum()) for m in maps]
    stays = any(min(p, q) >= CARD and (m & n).sum() >= 0.5 * min(p, q) for p, q, m, n in zip(size, size[1:], maps, maps[1:]))
    return stays and sum(s >= CARD for s in size) >= max(2, len(size) / 3)


def find_intro(path, dur, a, others, report=None):
    """others: (file, fingerprint) of the neighbours. report: called with the error of a check that is not needed for an answer."""
    if len(others) < 2:
        return None
    got = shared_sound(path, a, others, report)

    def named(start, end):
        try:
            return lettering(path, start, end, dur)
        except Exception as exc:
            if report:
                report(exc)
            return False
    if not got:
        return None
    s, e, support = got
    share = support / len(others)
    s, e = s + LAG, e + LAG
    # Two neighbours are enough even in a season where most episodes have no opening, because the picture must agree as well.
    same = same_opening(path, s, e, opening_pairs(a, others, (s + e) / 2, most=len(others)), len(others)) if support >= 2 else []
    if not same:
        return None
    others = sorted(others, key=lambda o: o[0] not in same)      # the edges are compared with neighbours that have this version first
    t0, w0 = opening_edge(path, s, "start", dur)
    if w0 != "file start":
        seen = opening_start(path, s, opening_pairs(a, others, s))
        if seen is not None:
            t0, w0 = opening_edge(path, seen, "start", dur, exact=True)
            w0 = "shared " + w0
    pairs = opening_pairs(a, others, e)
    t1, w1 = opening_edge(path, e, "end", dur, pairs=pairs)
    at = e, False                                  # what the end was looked for with
    seen = opening_last(path, e, pairs)
    if seen is not None and t1 < seen - 0.4:      # the titles are still on screen there
        t1, w1 = opening_edge(path, seen, "end", dur, exact=True, pairs=pairs)
        w1, at = "shared " + w1, (seen, True)
    elif seen is not None and seen >= e - 0.5 and t1 > seen + 0.7:
        # Sound and picture both end here, so a black gap further on belongs to the story.
        t2, w2 = opening_edge(path, seen, "end", dur, exact=True, pairs=pairs)
        if w2 != "picture":
            t1, w1, at = t2, "shared " + w2, (seen, True)
        else:
            dark = dark_scene(path, seen, t1)
            if dark is not None and dark < t1 - 0.4:
                t1, w1 = dark, "dark scene"
    elif seen is not None and t1 > seen + 0.7 and own_picture(path, seen, t1):
        # The music goes on over the first scene, or the opening has a last shot of its own. The second one ends with the music.
        clear = w1 in ("cut", "black") and abs(t1 - e) <= 0.7
        t2, w2 = opening_edge(path, seen, "end", dur, exact=True, pairs=pairs)
        if same_moment(path, seen, t1, w1, pairs, e + 1.5) and named(seen, t1):
            w1 = "own card " + w1
        elif t2 - t0 >= 12 and (seen >= e - 10 or not clear):
            t1, w1, at = t2, "own picture " + w2, (seen, True)
        elif not clear and not (w1 == "black" and t1 > e and black_until(path, e, t1)):
            return None
    if t1 - t0 < 12:
        return None
    black_end, card = "black" in w1, None

    def read_out(t):
        """The end of a card to the exact picture."""
        t2, why = opening_edge(path, t, "end", dur, exact=True)
        snapped = abs(t2 - t) <= 0.5
        return (t2, why == "black") if snapped else (t, True)
    if black_end:                                          # small lettering counts as black: look in front of it, not behind it
        bare = opening_edge(path, at[0], "end", dur, exact=at[1])[0]
        card = shared_card(path, bare, pairs) if t0 + 12 <= bare < t1 - 0.5 else None
    card = card or shared_card(path, t1, pairs)
    if card and card[2]:                                   # one more title of the opening
        t2, black = read_out(card[1])
        if t2 > t1:
            t1, black_end = t2, black
        card = shared_card(path, t1, pairs, inside=False)
        card = None if card and card[2] else card
    if card and card[0] - t0 >= 12:                        # something to read: the opening ends in front of it, past_card() goes behind it
        t1, w1 = card[0], w1 + "+card"
        read, black = read_out(card[1])
        faded = fade_in(path, read) if black_end or black else read
        card = faded if faded > t1 + 1 else read
    else:
        card = None
        t1 = fade_in(path, t1) if black_end else t1
    return {"start": round(float(t0), 3), "end": round(float(t1), 3), "confidence": "high" if share >= 0.6 else "medium",
            "method": f"audio {support}/{len(others)}+{w0}/{w1}", **({"card_end": round(float(card), 3)} if card else {})}


def past_card(result):
    """The same answer with an opening that also covers the quotation or the name of the episode on black that follows it."""
    intro = result.get("intro")
    return {**result, "intro": {**intro, "end": intro["card_end"]}} if intro and intro.get("card_end") else result


def find_opening(path, dur, a, heads, films, report):
    """a: the sound of this file or None. heads: the neighbours with sound. films: all whose picture can be read."""
    return (find_intro(path, dur, a, heads, report) if a is not None else None) or find_title(path, films, report)


def cache_file(path, near, refine=False, part="", audio=True):
    def named(f):                         # a neighbour that was replaced or finished downloading asks for a new answer
        return "|".join(map(str, (f, *(stamp(f) or ()))))
    key = "|".join([f"{VERSION}{'r' if refine else ''}{'' if audio else 'n'}{part}"] + [named(f) for f in [os.path.abspath(path)] + near])
    return os.path.join(CACHE, "result-" + hashlib.sha1(key.encode()).hexdigest() + ".json")


def lasting(problem):
    """A damaged file stays damaged. Anything else (busy, network, not finished) may be gone at the next try."""
    return any(w in str(problem) for w in ("Invalid data", "moov atom not found", "EBML header parsing failed", "ended prematurely"))


def remembered(names):
    for name in names:
        try:
            with open(name, encoding="utf-8") as f:
                return json.load(f)
        except (OSError, ValueError):         # not analysed yet, or a damaged cache file
            pass
    return None


def analyze(path, force=False, credits=True, refine=False, intros=True, audio=True):
    """refine: move the credits start to the first card instead of keeping the Plex-style answer.
    Raises Replaced when the file changed while it was read."""
    path = os.path.abspath(path)
    ends = refine and credits                 # the closing music is wanted
    trouble = []

    def slots(near_list, with_audio):
        full, first, last = (cache_file(path, near_list, refine, part, with_audio) for part in ("", "i", "c"))
        store = full if intros and credits else first if intros else last
        return full, store, (first, last) if store == full else (full,) if force else ()

    def places(with_audio=audio):
        """(neighbours to compare with, name of the full answer, name of this one, names of older answers it replaces)"""
        wanted = intros or ends
        near = neighbours(path, trouble if wanted else None)
        full, store, older = slots(near, with_audio)
        return near if wanted else [], full, store, older, near

    near, full, store, _, _ = places()
    answer = None if force else remembered((full, store))
    if answer:
        return answer
    with LOCK:
        trouble.clear()
        near, full, store, older, all_near = places()   # the wait can be long: a file may have changed, or was asked for twice
        _, no_audio_store, no_audio_older = slots(all_near, False) if audio else (full, store, older)
        answer = None if force else remembered((full, store))
        if answer:
            return answer
        read = stamp(path)
        try:
            dur = duration_of(path)
        except Exception as exc:
            if stamp(path) != read:
                raise Replaced(REPLACED) from exc
            raise
        notes, sure, has_audio = list(trouble), not trouble, audio
        compared = tuple(part for part, wanted in (("intro", intros), ("credits", ends)) if wanted)     # these need the neighbours
        shaky = set(compared if trouble else ())       # parts of the answer that a passing fault may have cost
        note_lock = threading.Lock()

        def report(exc, label="", part=None):
            nonlocal sure, has_audio
            note = label + str(exc)[:160]
            with note_lock:
                if isinstance(exc, NoChromaprint):
                    has_audio = False
                elif not isinstance(exc, NoSound) and not lasting(exc):
                    sure = False
                    shaky.update([part] if isinstance(part, str) else part or ())
                if note not in notes:
                    notes.append(note)

        def attempt(label, work, part=None):
            """work(), or None and a note. One broken file or track must not stop the rest."""
            try:
                return work()
            except Exception as exc:
                report(exc, label, part)
                return None

        heads, tails, films = [], [], []
        for f in near:
            label = os.path.basename(f) + ": "
            d = attempt(label, lambda: duration_of(f), compared)
            if d is None:
                continue
            films.append(f)
            a = attempt(label, lambda: head(f, d), "intro") if intros and has_audio else None
            if a is not None:
                heads.append((f, a))
            b = attempt(label, lambda: tail(f, d), "credits") if ends and has_audio else None
            if b is not None:
                tails.append((f, *b))
        intro, runs, me, opening, found, broken = None, [], None, None, None, None
        with ThreadPoolExecutor(1) as side:                # the opening is worked out while the credits are
            if near and intros:
                sound = attempt("", lambda: head(path, dur), "intro") if has_audio else None
                opening = side.submit(find_opening, path, dur, sound, heads, films, lambda exc: report(exc, part="intro"))
            if near and ends and has_audio:
                me = attempt("", lambda: tail(path, dur), "credits")
                if me is not None:
                    off, a = me
                    runs = [(off + s, off + e, share) for s, e, share in tail_runs(a, [b for _, _, b in tails])]
            if credits:
                try:
                    found = refined_credits(path, dur, runs, me, tails, films, lambda exc: report(exc, part="credits")) if refine else find_credits(path, dur)
                except Exception as exc:
                    broken = exc
            if opening:
                try:
                    intro = opening.result()
                except Exception as exc:
                    report(exc, part="intro")
        if stamp(path) != read:                            # also explains a failure on the way
            raise Replaced(REPLACED)
        if broken:                                         # an opening that was found is still worth an answer
            if intro is None:
                raise broken
            report(broken, part="credits")
        result = {"file": path, "duration": round(dur, 3), "neighbours": len(near), "intro": intro,
                  "credits": found, "device": plex_credits.DEVICE, "notes": notes}
        if len(near) < 2 and not trouble:     # with one neighbour there is no opening to lose
            shaky.discard("intro")
        failed = [part for part, got in (("intro", intro), ("credits", found)) if got is None and part in shaky]
        if failed:                            # not the same as "there is none": worth another try. A damaged file keeps what was found
            result["failed"] = failed
        if has_audio != audio:
            store, older = no_audio_store, no_audio_older
        if sure and places(has_audio)[2] == store:     # not when a file was replaced in the meantime
            tmp = f"{store}.{os.getpid()}.tmp"
            try:
                os.makedirs(CACHE, exist_ok=True)
                with open(tmp, "w", encoding="utf-8") as f:
                    json.dump(result, f, ensure_ascii=False, indent=1)
                os.replace(tmp, store)
                for old in older:             # older answers must not come back
                    if os.path.exists(old):
                        os.remove(old)
            except OSError as exc:            # full disk or locked folder: the answer is still good
                with contextlib.suppress(OSError):
                    os.remove(tmp)
                notes.append(f"result not remembered: {exc}"[:160])
        return result


def write_edl(result):
    """Kodi/MPlayer style sidecar; action 3 = commercial break (skippable)."""
    out = os.path.splitext(result["file"])[0] + ".edl"
    if os.path.exists(out):
        return None                       # never overwrite an existing one
    lines = [f"{s['start']:.3f}\t{s['end']:.3f}\t3" for s in (result["intro"], result["credits"]) if s]
    if lines:
        with open(out, "x", encoding="ascii") as f:
            f.write("\n".join(lines) + "\n")
        return out
    return None


def main():
    ap = argparse.ArgumentParser(description="Find intro and end credits in local video files.")
    ap.add_argument("target")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--edl", action="store_true", help="write a .edl file next to each video")
    ap.add_argument("--force", action="store_true", help="ignore cached results")
    ap.add_argument("--refine", action="store_true", help="go further than Plex: move the start to the first card, use the closing music")
    ap.add_argument("--skip-card", action="store_true", help="the opening also covers a quotation on black that follows it")
    a = ap.parse_args()
    for stream in (sys.stdout, sys.stderr):      # file names in any language, also into a pipe on Windows
        stream.reconfigure(encoding="utf-8", errors="replace")
    files = [a.target]
    if os.path.isdir(a.target):
        files = sorted(os.path.join(d, f) for d, _, fs in os.walk(a.target) for f in fs
                       if os.path.splitext(f)[1].lower() in VIDEO)
    bad = 0
    for f in files:
        try:
            r = analyze(f, a.force, refine=a.refine)
            if a.skip_card:
                r = past_card(r)
        except Exception as exc:
            bad += 1
            print(f"FAILED {f}: {exc}", file=sys.stderr, flush=True)
            continue
        if r.get("failed"):                   # no .edl with half of the answer: an existing one is never written again
            bad += 1
            print(f"FAILED {f}: {' and '.join(r['failed'])}: {'; '.join(r['notes'])}", file=sys.stderr, flush=True)
        elif a.edl:
            try:
                write_edl(r)
            except OSError as exc:
                bad += 1
                print(f"FAILED {f}: cannot write the .edl file: {exc}", file=sys.stderr, flush=True)
        if a.json:
            print(json.dumps(r, ensure_ascii=False), flush=True)
        else:
            def show(s):
                return "-" if not s else f"{s['start']:.1f} -> {s['end']:.1f} ({s['confidence']}, {s['method']})"
            print(f"{os.path.basename(f)}\n  intro   {show(r['intro'])}\n  credits {show(r['credits'])}", flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    plex_credits.leave(main())
