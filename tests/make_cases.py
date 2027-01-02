"""The media and the inputs of the recorded cases in rust/app-cases: what the engine is asked, and on which files.

Usage: python make_cases.py <plain demo> <quote demo> <output folder>      (the demos come from make_demo.py, the second one with --quote)
Writes <output>/media (the files, handed to `rust-anything app record --fresh`) and <output>/cli.jsonl. <output> is tests/cases.

The recorded answers are those of the first engine. To ask the new one the same 68 questions, with https://github.com/erkamyaman/rust-anything:
    rust-anything app replay . --build rust/target/release/skipmark.exe
"""
import json
import os
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "engine"))
from media import FFMPEG, FFPROBE  # noqa: E402

SEASON = os.path.join("Sand City", "Season 01")
NAME = "Sand City S01E{:02d}.mkv"
MEDIA = "tests/cases/media"                   # where the recorder puts them, seen from the folder a case runs in
NOTHING = "nothing " * 19 + "at all.mp4"      # the engine shows the end of a message: no word before this name, so the folder does not matter


def cut(source, target, *options):
    os.makedirs(os.path.dirname(target), exist_ok=True)
    subprocess.run([FFMPEG, "-v", "error", "-y", *options[:options.index("--")], "-i", source, *options[options.index("--") + 1:], "-c", "copy", target], check=True)


def smaller(job):
    """The recorder copies all the files for every case."""
    subprocess.run([FFMPEG, "-v", "error", "-y", "-i", job[0], "-c:v", "libx264", "-preset", "veryfast", "-crf", "36", "-g", "20", "-c:a", "aac", "-b:a", "48k", job[1]], check=True)


# Seasons in other containers and codecs, as old collections have them: options of ffmpeg for every episode.
X264 = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "32"]
MIXED = {
    "Old Show S01E01.ts": [*X264, "-g", "60", "-c:a", "ac3", "-b:a", "96k"],
    "Old Show S01E02.avi": ["-c:v", "libxvid", "-q:v", "8", "-bf", "2", "-g", "120", "-tag:v", "XVID", "-c:a", "libmp3lame", "-b:a", "64k"],
    "Old Show S01E03.mp4": ["-vf", "transpose=2", *X264, "-g", "250", "-bf", "3", "-af", "atrim=end=419.9", "-c:a", "aac", "-b:a", "64k"],  # a phone held upright, see
                            # below. The sound ends first: FFmpeg 5 rounds the length of a longer one up to a thousandth, and FFmpeg 7 does not
    "Old Show S01E04.mpg": ["-vf", "scale=720:576,setsar=16/15,fps=25", "-c:v", "mpeg2video", "-q:v", "8", "-flags", "+ildct+ilme", "-top", "1", "-bf", "2", "-g", "15",
                            "-c:a", "mp2", "-b:a", "96k"],
    "New Show S02E01.webm": ["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "45", "-deadline", "realtime", "-cpu-used", "8", "-row-mt", "1", "-c:a", "libopus", "-b:a", "48k"],
    "New Show S02E02.mkv": ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "34", "-pix_fmt", "yuv420p10le", "-x265-params", "log-level=error", "-c:a", "eac3", "-b:a", "96k"],
    "New Show S02E03.wmv": ["-c:v", "wmv2", "-q:v", "8", "-g", "100", "-c:a", "wmav2", "-b:a", "64k"],
    "New Show S02E04.mov": [*X264, "-g", "48", "-field_order", "tt", "-flags", "+ildct+ilme", "-c:a", "aac", "-b:a", "64k"],
    "مسلسل é 100% S03E01.mkv": ["-c:v", "libaom-av1", "-usage", "realtime", "-cpu-used", "8", "-crf", "45", "-b:v", "0", "-row-mt", "1", "-c:a", "libopus", "-b:a", "48k"],
    "مسلسل é 100% S03E02.mkv": ["-vf", "select='mod(n,7)-3'", "-vsync", "vfr", *X264, "-c:a", "aac", "-b:a", "64k"],                      # pictures are missing
    "مسلسل é 100% S03E03.mkv": ["-filter_complex", "[0:a]asplit[x][y];[x]pan=mono|c0=c0[a];[y]asetpts=PTS+1.5/TB[b]", "-map", "0:v", "-map", "[a]", "-map", "[b]",
                                *X264, "-c:a", "aac", "-b:a", "64k", "-disposition:a:0", "0", "-disposition:a:1", "default"],       # two sounds, one of them late
}


# Recordings that begin in the middle of a scene: the first pictures lean on others that are not in the file.
OPEN = "keyint=60:min-keyint=60:scenecut=0:open-gop=1:bframes=4"
HEVC = ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "34", "-x265-params", "log-level=error:" + OPEN]
LATE = {                                                         # how it is made, and how it is cut
    "Late Show S04E01.mkv": ([*HEVC, "-c:a", "aac", "-b:a", "64k"], ["-copyts"]),                                    # the times of the whole recording are kept
    "Late Show S04E02.mkv": ([*X264, "-x264-params", OPEN, "-c:a", "aac", "-b:a", "64k"], ["-avoid_negative_ts", "make_zero"]),       # some are crowded together
    "Late Show S04E03.ts": ([*X264, "-x264-params", OPEN, "-c:a", "ac3", "-b:a", "96k"], []),
    "Late Show S04E04.mkv": ([*HEVC, "-c:a", "aac", "-b:a", "64k"], []),                                             # pictures without a time
}


def late(job):
    source, target, (options, how) = job
    whole = os.path.join(os.path.dirname(target), "whole " + os.path.basename(target))
    subprocess.run([FFMPEG, "-v", "error", "-y", "-i", source, *options, whole], check=True)
    if target.endswith(".ts"):                                   # switched on at any moment
        with open(whole, "rb") as f, open(target, "wb") as g:
            f.seek(os.path.getsize(whole) // 188 // 20 * 188)
            shutil.copyfileobj(f, g)
    else:                                                        # at a key picture that others shown before it lean on
        asked = [FFPROBE, "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,flags", "-read_intervals", "5%+60", "-of", "csv=p=0", whole]
        rows = [line.split(",") for line in subprocess.run(asked, check=True, capture_output=True, text=True).stdout.split()]
        at = next(float(a[0]) for a, b in zip(rows, rows[1:]) if a[1].startswith("K") and float(b[0]) < float(a[0]) and float(a[0]) > 5)
        cut(whole, target, "-ss", f"{at + 0.2:.3f}", "--", "-map", "0", "-copypriorss", "1", *how)
    os.remove(whole)


def other(job):
    source, target, options = job
    made = target + ".mkv" if "transpose=2" in options else target
    subprocess.run([FFMPEG, "-v", "error", "-y", "-i", source, *options, made], check=True)
    if made != target:                                           # the picture lies on its side, and the file says so
        subprocess.run([FFMPEG, "-v", "error", "-y", "-i", made, "-c", "copy", "-metadata:s:v:0", "rotate=270", target], check=True)
        os.remove(made)


def media(plain, quote, out):
    shutil.rmtree(out, ignore_errors=True)
    jobs = []
    for name, root in (("plain", plain), ("quote", quote)):
        os.makedirs(os.path.join(out, name, SEASON))
        jobs += [(os.path.join(root, SEASON, NAME.format(n)), os.path.join(out, name, SEASON, NAME.format(n))) for n in range(1, 5)]
    os.makedirs(os.path.join(out, "mixed"))
    others = [(os.path.join(plain, SEASON, NAME.format(k % 4 + 1)), os.path.join(out, "mixed", name), options) for k, (name, options) in enumerate(MIXED.items())]
    recorded = [(os.path.join(plain, SEASON, NAME.format(k + 1)), os.path.join(out, "mixed", name), options) for k, (name, options) in enumerate(LATE.items())]
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(smaller, jobs))
        list(pool.map(other, others))
        list(pool.map(late, recorded))
    one = lambda n: os.path.join(out, "plain", SEASON, NAME.format(n))  # noqa: E731
    for n in (1, 2):                                             # one neighbour only: no opening can be proved
        os.makedirs(os.path.join(out, "pair"), exist_ok=True)
        shutil.copy(one(n), os.path.join(out, "pair", f"Dune 1x{n:02d}.mkv"))
    for n in (1, 2, 3):                                          # no sound track at all
        cut(one(n), os.path.join(out, "silent", f"Quiet S02E{n:02d}.mkv"), "--", "-an")
    cut(one(1), os.path.join(out, "Film (2020).mkv"), "-ss", "200", "--", "-map", "0")
    for n in (1, 2, 3):                                          # so short that every length is rounded to nothing
        cut(one(n), os.path.join(out, "short", f"Wink S01E{n:02d}.mkv"), "-ss", "60", "--", "-map", "0", "-t", "2")
    cut(one(1), os.path.join(out, "sound only.mkv"), "--", "-vn")
    cover = os.path.join(out, "cover.jpg")                       # the picture of the case counts as a video, too
    subprocess.run([FFMPEG, "-v", "error", "-y", "-ss", "50", "-i", one(1), "-frames:v", "1", cover], check=True)
    cut(one(1), os.path.join(out, "with cover.mkv"), "--", "-map", "0", "-attach", cover, "-metadata:s:t", "mimetype=image/jpeg")
    os.remove(cover)
    with open(one(1), "rb") as f:
        data = f.read()
    with open(os.path.join(out, "cut short.mkv"), "wb") as f:    # a download that stopped in the middle
        f.write(data[:len(data) // 3])
    with open(os.path.join(out, "broken.mkv"), "wb") as f:
        f.write(bytes(range(256)) * 400)
    open(os.path.join(out, NOTHING), "wb").close()
    with open(os.path.join(out, "notes.txt"), "w", encoding="utf-8") as f:
        f.write("not a video\n")
    os.makedirs(os.path.join(out, "no videos"))
    shutil.copy(os.path.join(out, "notes.txt"), os.path.join(out, "no videos", "notes.txt"))
    with open(os.path.join(out, "quote", SEASON, NAME.format(4)[:-4] + ".edl"), "w", encoding="ascii") as f:
        f.write("1.000\t2.000\t3\n")                             # never written again


def cli():
    season = lambda kind: f"{MEDIA}/{kind}/Sand City/Season 01"  # noqa: E731
    one = lambda kind, n: f"{season(kind)}/{NAME.format(n)}"  # noqa: E731
    return {
        "help": ["--help"], "no arguments": [], "two targets": ["a.mkv", "b.mkv"], "unknown option": ["a.mkv", "--bogus"], "option with a value": ["a.mkv", "--json=1"],
        "help and more": ["-hx"], "help with a value": ["-h=3"],
        "missing file json": ["no-such-file.mkv", "--json"], "missing file text": ["no-such-file.mkv"], "folder without videos": [f"{MEDIA}/no videos", "--json"],
        "not a video": [f"{MEDIA}/notes.txt"], "broken file": [f"{MEDIA}/broken.mkv", "--json"], "empty file": [f"{MEDIA}/{NOTHING}", "--json"],
        "cut short": [f"{MEDIA}/cut short.mkv", "--json"], "cut short refine": [f"{MEDIA}/cut short.mkv", "--json", "--refine"],
        "episode text": [one("plain", 2)], "episode json": [one("plain", 2), "--json"], "episode abbreviated option": [one("plain", 1), "--js", "--fo"],
        "episode refine json": [one("plain", 2), "--json", "--refine"], "episode refine text": [one("plain", 3), "--refine"],
        "quote json": [one("quote", 2), "--json"], "quote refine json": [one("quote", 2), "--json", "--refine"],
        "quote refine skip card": [one("quote", 3), "--json", "--refine", "--skip-card"], "quote skip card text": [one("quote", 1), "--skip-card"],
        "season edl": [season("plain"), "--edl"], "season refine json": [season("plain"), "--json", "--refine"],
        "quote season edl refine": [f"{MEDIA}/quote", "--edl", "--refine", "--skip-card"],
        "two episodes": [f"{MEDIA}/pair", "--json", "--refine"], "two episodes plex": [f"{MEDIA}/pair/Dune 1x01.mkv"],
        "no sound": [f"{MEDIA}/silent/Quiet S02E02.mkv", "--json", "--refine"], "no sound plex": [f"{MEDIA}/silent", "--json"],
        **{f"{ {'O': 'old', 'N': 'new'}.get(name[0], 'third') } show {name[-10:].strip().replace('.', ' ')}{more}": [f"{MEDIA}/mixed/{name}", "--json", *options]
           for name in MIXED for more, options in (("", []), (" refine", ["--refine"]))},
        "third show text": [f"{MEDIA}/mixed/مسلسل é 100% S03E02.mkv", "--edl", "--refine"],
        **{f"late show {name[-10:].replace('.', ' ')}{more}": [f"{MEDIA}/mixed/{name}", "--json", *options]
           for name in LATE for more, options in (("", []), (" refine", ["--refine"]))},
        "short": [f"{MEDIA}/short/Wink S01E02.mkv", "--json"], "short refine": [f"{MEDIA}/short/Wink S01E02.mkv", "--json", "--refine"],
        "sound only": [f"{MEDIA}/sound only.mkv", "--json"], "with cover": [f"{MEDIA}/with cover.mkv", "--json", "--refine"],
        "film": [f"{MEDIA}/Film (2020).mkv", "--json"], "film refine": [f"{MEDIA}/Film (2020).mkv", "--json", "--refine", "--edl"],
    }


if __name__ == "__main__":
    plain_demo, quote_demo, target = sys.argv[1:]
    media(plain_demo, quote_demo, os.path.join(target, "media"))
    with open(os.path.join(target, "cli.jsonl"), "w", encoding="utf-8", newline="\n") as f:
        f.writelines(json.dumps({"name": name.replace(" ", "-"), "args": args}, ensure_ascii=False) + "\n" for name, args in cli().items())
    print(len(cli()), "cases")
