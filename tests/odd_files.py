"""Do both engines see the same in files that a recorder, a cut or a strange program left behind?

    python tests/odd_files.py <folder> [name of a file ...]

Makes the files in <folder> when they are not there, asks both engines for the same pictures and sounds, and compares them to the last bit.
"any size" is a name too: short films of any size with any kind of colours, others for every PORT_SEED.
The Rust engine follows ffmpeg 5.1, which comes with Emby (FFMPEG): 7.1, which comes with Jellyfin, has other rules for some of them.
MAKER: an ffmpeg with libx264, libx265, libvpx and libsvtav1, when FFMPEG has none. PORT_EXE and PORT_SEED: as for port_check.py.
ODD_WINDOWS: so many windows for every file. ODD_CARDS: let the graphics card decode for the Python engine too. Every card makes
something else of damaged files and of old formats, so it usually does not.
"""
import hashlib
import os
import random
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [HERE, os.path.join(HERE, "..", "engine")]
import cv2  # noqa: E402
import intro  # noqa: E402
import media  # noqa: E402
import plex_credits  # noqa: E402
from port_check import Port  # noqa: E402

MAKER = os.environ.get("MAKER") or media.FFMPEG
SOUND = "aevalsrc=0.4*sin(2*PI*t*(300+40*mod(floor(3*t)\\,23)))+0.2*sin(2*PI*t*(700+90*mod(floor(5*t)\\,17))):s={}"
X264 = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-pix_fmt", "yuv420p"]
AC3, AAC = ["-c:a", "ac3", "-b:a", "128k"], ["-c:a", "aac", "-b:a", "96k"]


def run(*options):
    subprocess.run([MAKER, "-v", "error", "-y", *map(str, options)], check=True, env={**os.environ, "SVT_LOG": "1"})


def film(target, seconds, *options, size="640x360", rate="24000/1001", late=0, hz=48000, turn=0):
    """No picture is like another one, and the sound changes all the time. late: the pictures begin so much later."""
    run("-f", "lavfi", "-t", seconds + late, "-i", SOUND.format(hz), *(["-itsoffset", late] if late else []),
        "-f", "lavfi", "-t", seconds, "-i", f"testsrc2=size={size}:rate={rate},hue=h={turn}", "-map", "1:v", "-map", "0:a", *options, target)


def joined(target, *pieces):
    """The bytes of several recordings in one file, as a recorder leaves them. A piece: seconds, the time its clock begins with, options."""
    with open(target, "wb") as out:
        for k, (seconds, clock, options, more) in enumerate(pieces):
            part = f"{target}.{k}.ts"
            film(part, seconds, *(options or X264 + ["-g", "48", *AC3]), "-output_ts_offset", clock, turn=90 * k, **more)
            with open(part, "rb") as f:
                out.write(f.read())
            os.remove(part)


def in_a_row(target, *pieces):
    """The packets of several films in one file. A piece: options, and more for film()."""
    parts, list_ = [f"{target}.{k}.mkv" for k in range(len(pieces))], target + ".txt"
    for k, (options, more) in enumerate(pieces):
        film(parts[k], 40, *options, turn=90 * k, **more)
    with open(list_, "w", encoding="utf-8") as f:
        f.writelines(f"file '{os.path.basename(p)}'\n" for p in parts)
    run("-f", "concat", "-safe", 0, "-i", list_, "-map", "0", "-c", "copy", target)
    for p in [*parts, list_]:
        os.remove(p)


# ---------------------------------------------------------------------------------------------------------------------- Matroska by hand

INSIDE = {0x18538067, 0x1F43B675, 0x1549A966, 0x1654AE6B, 0xAE, 0xE0, 0xA0}     # Segment, Cluster, Info, Tracks, TrackEntry, Video, BlockGroup
CLUSTER, TIME, SIMPLE, GROUP, BLOCK, DURATION = 0x1F43B675, 0xE7, 0xA3, 0xA0, 0xA1, 0x4489


def number(b, at, is_id):
    n = 9 - b[at].bit_length()
    v = int.from_bytes(b[at:at + n], "big")
    return (v if is_id else v & (1 << 7 * n) - 1), at + n


def tree(b, at=0, end=None):
    out, end = [], len(b) if end is None else end
    while at < end:
        name, at = number(b, at, True)
        size, at = number(b, at, False)
        out.append([name, tree(b, at, at + size) if name in INSIDE else b[at:at + size]])
        at += size
    return out


def flat(all_):
    out = b""
    for name, inside in all_:
        body = flat(inside) if isinstance(inside, list) else bytes(inside)
        out += name.to_bytes((name.bit_length() + 7) // 8, "big") + (len(body) | 1 << 56).to_bytes(8, "big") + body
    return out


def rewritten(source, target, change):
    """change gets the elements of the segment. The index and the table of contents go: their places are wrong now."""
    with open(source, "rb") as f:
        top = tree(f.read())
    for name, inside in top:
        if name == 0x18538067:
            inside[:] = [e for e in inside if e[0] not in (0x114D9B74, 0x1C53BB6B, 0xEC)]
            change(inside)
    with open(target, "wb") as f:
        f.write(flat(top))
    os.remove(source)


def move_entries(path):
    """The index of a file with a key picture every five seconds: some entries lead to a picture two seconds later, others in between."""
    with open(path, "r+b") as f:
        b = bytearray(f.read())
        size, at = number(b, b.rindex(b"\x1c\x53\xbb\x6b") + 4, False)
        end, entries = at + size, 0
        while at < end:
            size, inside = number(b, at + 1, False)
            if b[at] == 0xBB:
                long, begin = number(b, inside + 1, False)       # its time is the first thing in it
                later = int.from_bytes(b[begin:begin + long], "big") + {1: 2002, 2: 2010}.get(entries % 4, 0)
                b[begin:begin + long] = later.to_bytes(long, "big")
                entries += 1
            at = inside + size
        f.seek(0)
        f.write(b)


def last_cluster(later):
    def change(segment):
        time_ = next(e for e in [c for c in segment if c[0] == CLUSTER][-1][1] if e[0] == TIME)
        time_[1] = later(int.from_bytes(time_[1], "big")).to_bytes(8, "big")
    return change


def set_duration(seconds):
    def change(segment):
        info = next(e for e in segment if e[0] == 0x1549A966)[1]
        next(e for e in info if e[0] == DURATION)[1] = struct.pack(">d", seconds * 1000)
    return change


def more_keys(*times):
    """Calls the first picture after each of these milliseconds a key picture, which it is not."""
    def change(inside):
        left = sorted(times)
        for cluster in (e[1] for e in inside if e[0] == CLUSTER):
            begin = next(int.from_bytes(v, "big") for name, v in cluster if name == TIME)
            for block in (e for e in cluster if e[0] == SIMPLE and e[1][0] == 0x81):
                track, later, flags = struct.unpack(">BhB", block[1][:4])
                if left and begin + later >= left[0] and not flags & 0x80:
                    block[1] = struct.pack(">BhB", track, later, flags | 0x80) + block[1][4:]
                    left.pop(0)
    return change


def end_of_sequence(at):
    """In front of the key picture that is shown after `at` milliseconds: the encoder has said that its stream ends here."""
    def change(segment):
        last = None
        for _, inside in (c for c in segment if c[0] == CLUSTER):
            begin = next(int.from_bytes(e[1], "big") for e in inside if e[0] == TIME)
            for e in inside:
                block = next(x for x in e[1] if x[0] == BLOCK) if e[0] == GROUP else e
                if block[0] in (SIMPLE, BLOCK) and block[1][0] == 0x81:
                    if begin + struct.unpack(">h", block[1][1:3])[0] >= at:
                        last[1] += b"\0\0\0\2\x48\1"
                        return
                    last = block
    return change


# ------------------------------------------------------------------------------------------------------------------------- the files

def x264(how):
    return [*X264, "-x264-params", how]


HEVC = ["-c:v", "libx265", "-preset", "ultrafast", "-crf", "32", "-pix_fmt", "yuv420p"]
AV1 = ["-c:v", "libsvtav1", "-preset", "10", "-crf", "45"]
VP9 = ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-row-mt", "1", "-b:v", "0", "-crf", "45"]
OPEN = "log-level=error:keyint=48:min-keyint=48:scenecut=0:open-gop=1:bframes=4:b-adapt=0"
GROUPS = "keyint=48:min-keyint=48:scenecut=0:bframes=3"
DISC = "bluray-compat=1:open-gop=1:keyint=24:min-keyint=1:bframes=3:b-pyramid=1:scenecut=0:vbv-maxrate=20000:vbv-bufsize=20000:slices=4"
IN_MP4 = [*X264, "-g", "48", "-keyint_min", "48", "-bf", "3", *AAC]
FILES = {}


def odd(name, seconds, *places, endless=False):
    """places: seconds around which something happens. endless: the Python engine would write tens of thousands of JPEG files."""
    return lambda f: FILES.setdefault(name, (f, seconds, places, endless))


@odd("clock jumps ahead.ts", 80, 40, 130, 220)
def _(t):
    joined(t, (40, 0, None, {}), (40, 220, None, {}))


@odd("clock begins again.ts", 80, 30)
def _(t):
    joined(t, (30, 10000, None, {}), (50, 0, None, {}))


@odd("two recordings.ts", 80, 40)
def _(t):
    joined(t, (40, 0, None, {}), (40, 0, None, {}))


@odd("clock runs over.ts", 60, 20)
def _(t):
    film(t, 60, *X264, "-g", "48", *AC3, "-output_ts_offset", 95420)


@odd("late pictures.ts", 50, 0)
def _(t):
    film(t, 50, *X264, "-g", "48", *AC3, late=0.6)


@odd("late pictures.mpg", 50, 0)
def _(t):
    film(t, 50, "-c:v", "mpeg2video", "-q:v", "6", "-g", "15", "-bf", "2", "-c:a", "mp2", late=0.6, rate="25", size="720x576")


@odd("late sound.ts", 50, 0)
def _(t):
    run("-f", "lavfi", "-t", 50, "-i", "testsrc2=size=640x360:rate=24000/1001", "-itsoffset", 0.7, "-f", "lavfi", "-t", 49, "-i", SOUND.format(48000),
        "-map", "0:v", "-map", "1:a", *X264, "-g", "48", *AC3, t)


@odd("late sound.mkv", 50, 0)
def _(t):
    run("-f", "lavfi", "-t", 50, "-i", "testsrc2=size=640x360:rate=25", "-itsoffset", 1.3, "-f", "lavfi", "-t", 48, "-i", SOUND.format(48000),
        "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast", "-bf", 0, "-g", 96, *AC3, t)


@odd("new size.ts", 80, 40)
def _(t):
    joined(t, (40, 0, None, {"size": "720x576"}), (40, 40, None, {"size": "1024x576"}))


@odd("new size.mkv", 80, 40)
def _(t):
    FILES["new size.ts"][0](t + ".ts")
    run("-i", t + ".ts", "-map", "0", "-c", "copy", t)
    os.remove(t + ".ts")


@odd("new size.mp4", 80, 40)
def _(t):
    FILES["new size.ts"][0](t + ".ts")
    run("-i", t + ".ts", "-map", "0", "-c", "copy", t)
    os.remove(t + ".ts")


@odd("new size hevc.mkv", 80, 40)
def _(t):
    how = [*HEVC, "-x265-params", "log-level=error:keyint=48:min-keyint=48:repeat-headers=1", *AC3]
    joined(t + ".ts", (40, 0, how, {"size": "640x480"}), (40, 40, how, {"size": "1280x720"}))
    run("-i", t + ".ts", "-map", "0", "-c", "copy", t)
    os.remove(t + ".ts")


@odd("new size vp9.mkv", 80, 40)
def _(t):
    in_a_row(t, ([*VP9, "-g", "48", *AAC], {"size": "640x480"}), ([*VP9, "-g", "48", *AAC], {"size": "1280x720"}))


@odd("new size av1.mkv", 80, 40)
def _(t):
    in_a_row(t, ([*AV1, "-g", "48", *AAC], {"size": "640x480"}), ([*AV1, "-g", "48", *AAC], {"size": "1280x720"}))


@odd("new size and a hole.ts", 80, 40)
def _(t):
    joined(t, (40, 0, None, {"size": "720x576"}), (39, 40.7, None, {"size": "1024x576"}))


@odd("new colours.mkv", 80, 40)
def _(t):
    more = ["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]
    joined(t + ".ts", (40, 0, None, {}), (40, 40, [*X264, *more, "-g", "48", *AC3], {}))
    run("-i", t + ".ts", "-map", "0", "-c", "copy", t)
    os.remove(t + ".ts")


def told_and_not(target, form):
    """What the colours mean: the first piece says it, the second one says nothing, and the third one has the full range."""
    how = lambda more: [*HEVC, "-pix_fmt", form, "-x265-params", "log-level=error:keyint=48:min-keyint=48:repeat-headers=1" + more, *AC3]  # noqa: E731
    first, last = ":colormatrix=bt709:colorprim=bt709:transfer=bt709", ":colormatrix=bt2020nc:colorprim=bt2020:transfer=bt2020-10:range=full"
    joined(target + ".ts", (30, 0, how(first), {}), (30, 30, how(""), {}), (30, 60, how(last), {}))
    run("-i", target + ".ts", "-map", "0", "-c", "copy", target)
    os.remove(target + ".ts")


@odd("colours told and not hevc.mkv", 90, 30, 60)
def _(t):
    told_and_not(t, "yuv420p")


@odd("colours told and not hevc 10.mkv", 90, 30, 60)
def _(t):
    told_and_not(t, "yuv420p10le")


@odd("new sound.ts", 80, 40)
def _(t):
    how = [*X264, "-g", "48", "-c:a", "mp2", "-b:a", "128k"]
    joined(t, (40, 0, how, {}), (40, 40, how, {"hz": 44100}))


@odd("rare key pictures.ts", 90, 15, 30, 45, 60)
def _(t):
    film(t, 90, *X264, "-g", "360", "-keyint_min", "360", "-sc_threshold", "0", *AC3)


@odd("open groups.mp4", 90, *range(1, 90))
def _(t):
    film(t, 90, *HEVC, "-x265-params", OPEN, *AAC)


@odd("open groups.mkv", 90, *range(1, 90))
def _(t):
    film(t, 90, *HEVC, "-x265-params", OPEN, *AAC)


@odd("no list of edits.mp4", 90, *range(2, 90, 2))
def _(t):
    film(t, 90, *IN_MP4, "-use_editlist", "0")


@odd("list of edits.mp4", 90, *range(2, 90, 2))
def _(t):
    film(t, 90, *IN_MP4)


@odd("times before zero.mp4", 90, *range(2, 90, 2))
def _(t):
    film(t, 90, *IN_MP4, "-movflags", "negative_cts_offsets")


@odd("in pieces.mp4", 90, *range(2, 90, 2))
def _(t):
    film(t, 90, *IN_MP4, "-movflags", "frag_keyframe+empty_moov+default_base_moof")


@odd("delayed.mp4", 60, 0, 2)
def _(t):
    film(t, 60, *IN_MP4, late=2.5)


@odd("pictures nobody needs av1.mkv", 90)
def _(t):
    film(t, 90, *AV1, "-g", "120", *AAC)


@odd("end in the middle.mkv", 80, 40)
def _(t):
    film(t + ".1.mkv", 80, *HEVC, "-x265-params", OPEN, *AAC)
    rewritten(t + ".1.mkv", t + ".2.mkv", end_of_sequence(40040))
    run("-i", t + ".2.mkv", "-map", "0", "-c", "copy", t)
    os.remove(t + ".2.mkv")


@odd("last pictures far away.mkv", 60, 55)
def _(t):
    film(t + ".1.mkv", 60, *X264, "-g", "48", *AAC)
    rewritten(t + ".1.mkv", t, last_cluster(lambda _: 1 << 40))


@odd("last pictures far away hevc.mkv", 60, 55)
def _(t):
    film(t + ".1.mkv", 60, *HEVC, "-x265-params", "log-level=error:keyint=48", *AAC)
    rewritten(t + ".1.mkv", t, last_cluster(lambda _: 1 << 40))


@odd("last pictures a day later.mkv", 60, 55, endless=True)
def _(t):
    film(t + ".1.mkv", 60, *X264, "-g", "48", *AAC)
    rewritten(t + ".1.mkv", t, last_cluster(lambda ms: ms + 29 * 3600 * 1000))


@odd("wrong length.mkv", 60, 55)
def _(t):
    film(t + ".1.mkv", 60, *X264, "-g", "48", *AAC)
    rewritten(t + ".1.mkv", t, set_duration(9e9))                # FFmpeg 7.1.6 believes no more than 292 years


@odd("wrong index.mkv", 60, 7, 12, 27, 32, 47, 52)
def _(t):
    film(t, 60, *X264, "-g", "120", "-keyint_min", "120", "-sc_threshold", "0", *AAC)
    move_entries(t)


@odd("wrong index hevc.mkv", 60, 7, 12, 27, 32, 47, 52)
def _(t):
    film(t, 60, *HEVC, "-x265-params", "log-level=error:keyint=120:min-keyint=120:scenecut=0", *AAC)
    move_entries(t)


FAKES = [1500, 7000, 12000, 12500, 27000, 31000, 31500, 32000, 47000, 56000, 58000]


@odd("fake keys no index.mkv", 60, 7, 12, 27, 31, 47, 57)
def _(t):
    film(t + ".1.mkv", 60, *X264, "-g", "120", "-keyint_min", "120", "-sc_threshold", "0", *AAC)
    rewritten(t + ".1.mkv", t, more_keys(*FAKES))


@odd("fake keys hevc.mkv", 60, 7, 12, 27, 31, 47, 57)
def _(t):
    film(t + ".1.mkv", 60, *HEVC, "-x265-params", "log-level=error:keyint=120:min-keyint=120:scenecut=0:open-gop=1", *AAC)
    rewritten(t + ".1.mkv", t + ".2.mkv", more_keys(*FAKES))
    run("-i", t + ".2.mkv", "-map", "0", "-c", "copy", t)     # now they are in the index too
    os.remove(t + ".2.mkv")


@odd("cut a little on the left.mkv", 50)
def _(t):
    film(t, 50, *X264, "-g", "48", *AAC, "-bsf:v", "h264_metadata=crop_left=8")


@odd("cut a lot on the left.mkv", 50)
def _(t):
    film(t, 50, *X264, "-g", "48", *AAC, "-bsf:v", "h264_metadata=crop_left=64:crop_top=8")


@odd("as x265 makes them.mkv", 90)
def _(t):
    film(t, 90, *HEVC, "-x265-params", "log-level=error", *AC3)


@odd("as x265 makes them.ts", 90)
def _(t):
    film(t, 90, *HEVC, "-x265-params", "log-level=error:repeat-headers=1", *AC3)


@odd("as on a disc.mkv", 90)
def _(t):
    film(t, 90, *x264(DISC), *AC3)


@odd("open groups h264.mkv", 90)
def _(t):
    film(t, 90, *x264("open-gop=1:scenecut=0"), *AC3)


def cut_out(target, begin, end, how, part=".mkv"):
    """What programs do that take something out of a film without encoding it again: two copies in a row."""
    whole, before, after, list_ = (target + x + part for x in (".whole", ".before", ".after", ".list"))
    film(whole, 90, *how)
    run("-ss", 0, "-i", whole, "-t", begin, "-map", "0", "-c", "copy", "-avoid_negative_ts", "make_zero", before)
    run("-ss", end, "-i", whole, "-map", "0", "-c", "copy", "-avoid_negative_ts", "make_zero", after)
    with open(list_, "w", encoding="utf-8") as f:
        f.writelines(f"file '{os.path.basename(p)}'\n" for p in (before, after))
    run("-f", "concat", "-safe", 0, "-i", list_, "-map", "0", "-c", "copy", target)
    for p in (whole, before, after, list_):
        os.remove(p)


@odd("cut out.mkv", 80, 26, 29, 30, 31, 33)
def _(t):
    cut_out(t, 30, 39, [*x264(GROUPS + ":open-gop=1:b-pyramid=0"), *AC3])


@odd("cut out.mp4", 80, 26, 29, 30, 31, 33)
def _(t):
    cut_out(t, 30, 39, [*x264(GROUPS + ":open-gop=1:b-pyramid=0"), *AAC], ".mp4")


@odd("cut out of a disc.mkv", 80, 26, 29, 30, 31, 33)
def _(t):
    cut_out(t, 30, 39, [*x264(DISC), *AC3])


@odd("cut out hevc.mkv", 80, 26, 29, 30, 31, 33)
def _(t):
    cut_out(t, 30, 39, [*HEVC, "-x265-params", OPEN, *AC3])


@odd("cut out hevc.mp4", 80, 26, 29, 30, 31, 33)
def _(t):
    cut_out(t, 30, 39, [*HEVC, "-x265-params", OPEN, *AAC], ".mp4")


def empty(path):
    """A download that is not complete: nothing but zeros in the middle."""
    size = os.path.getsize(path)
    with open(path, "r+b") as f:
        f.seek(size // 3)
        f.write(bytes(size // 12))


@odd("a piece is empty.mkv", 80, 26, 28, 30, 33)
def _(t):
    film(t, 80, *X264, "-g", "48", *AC3)
    empty(t)


@odd("a piece is empty on a disc.mkv", 80, 26, 28, 30, 33)
def _(t):
    film(t, 80, *x264(DISC), *AC3)
    empty(t)


@odd("a piece is empty hevc.mkv", 80, 26, 28, 30, 33)
def _(t):
    film(t, 80, *HEVC, "-x265-params", OPEN, *AC3)
    empty(t)


def glued(target, one, two):
    """The packets of a second film after those of the first one. The header knows only what the first one looks like, the packets of the second
    one say it themselves."""
    parts = [target + ".1.mkv", target + ".2.ts", target + ".3.mkv", target + ".4.mkv"]
    film(parts[0], 40, *one, *AC3)
    film(parts[1], 50, *two, *AC3, turn=90)
    run("-i", parts[1], "-map", "0", "-c", "copy", parts[2])
    with open(parts[2], "rb") as f:
        more = [e for name, inside in tree(f.read()) if name == 0x18538067 for e in inside if e[0] == CLUSTER]
    for cluster in more:
        time_ = next(e for e in cluster[1] if e[0] == TIME)
        time_[1] = (int.from_bytes(time_[1], "big") + 40000).to_bytes(8, "big")

    def change(segment):
        segment += more
        set_duration(90)(segment)
    rewritten(parts[0], parts[3], change)
    run("-i", parts[3], "-map", "0", "-c", "copy", target)
    for p in parts[1:]:
        os.remove(p)


@odd("glued.mkv", 90, 5, 15, 40, 60)
def _(t):
    glued(t, x264(GROUPS + ":crf=28:chroma-qp-offset=0:psy=0"), x264(GROUPS + ":crf=28:chroma-qp-offset=12:psy=0"))


@odd("glued other form.mkv", 90, 5, 15, 40, 60)
def _(t):
    glued(t, x264(GROUPS + ":cabac=0:8x8dct=0:crf=20:ref=1"), x264(GROUPS + ":cabac=0:8x8dct=0:crf=38:ref=4"))


@odd("glued hevc.mkv", 90, 5, 15, 40, 60)
def _(t):
    how = "log-level=error:keyint=48:min-keyint=48:scenecut=0:bframes=3"
    glued(t, [*HEVC, "-x265-params", how + ":no-sao=1"], [*HEVC, "-x265-params", how + ":sao=1:cbqpoffs=6"])


@odd("fields apart.mkv", 40)
def _(t):
    """As a recorder keeps television: every half of a picture is a packet of its own. Only the encoder of Intel makes that."""
    run("-f", "lavfi", "-t", 40, "-i", "testsrc2=size=720x576:rate=50", "-f", "lavfi", "-t", 40, "-i", SOUND.format(48000), "-vf",
        "tinterlace=interleave_top,setfield=tff,format=nv12", "-c:v", "h264_qsv", "-flags", "+ildct+ilme", "-g", "25", "-bf", "2", "-b:v", "3M", *AC3, t + ".ts")
    run("-fflags", "+genpts", "-i", t + ".ts", "-map", "0", "-c", "copy", t)
    os.remove(t + ".ts")


@odd("no container.mpg", 50)
def _(t):
    run("-f", "lavfi", "-t", 50, "-i", "testsrc2=size=720x576:rate=25", "-c:v", "mpeg2video", "-q:v", "6", "-g", "15", "-bf", "2", "-f", "mpeg2video", t)


# ------------------------------------------------------------------------------------------------------------------- the comparison

SHAPES = {"tiny": (64, 36, True, False), "bars": (64, 36, True, True), "small": (160, 90, True, True), "colour": (640, 360, False, True)}


class Processor:
    """subprocess for the Python engine, without what asks for a graphics card. An answer of more than a gibibyte is none: with a hole of a
    day in the times of a file ffmpeg repeats a picture a million times, which the engine would wait for until its time is up."""
    PIPE, DEVNULL, TimeoutExpired = subprocess.PIPE, subprocess.DEVNULL, subprocess.TimeoutExpired

    @staticmethod
    def run(command, timeout=None, capture_output=False, stdout=None, stderr=None, **more):
        if not os.environ.get("ODD_CARDS"):
            command = [a for k, a in enumerate(command) if "-hwaccel" not in command[max(0, k - 1):k + 1]]
        # ffmpeg 5.1.0 fits a picture twice as soon as a file says how its colours are meant: once more into the size that came out. A
        # picture of 1920x818 becomes 63 points wide then instead of 64, next to a column of rubbish. Later ones do not, nor does this.
        command = [a.replace("=decrease,", "=decrease:eval=frame,") for a in command]
        if more.get("text"):
            return subprocess.run(command, timeout=timeout, capture_output=capture_output, **more)
        parts, size = [], 0
        with tempfile.TemporaryFile() as said, subprocess.Popen(command, stdout=subprocess.PIPE, stderr=said, **more) as process:
            late = threading.Timer(timeout, process.kill)
            late.start()
            while size <= 1 << 30 and (part := process.stdout.read(1 << 20)):
                parts.append(part)
                size += len(part)
            if size > 1 << 30:
                process.kill()
            process.wait()
            if size > 1 << 30 or not late.is_alive():
                raise subprocess.TimeoutExpired(command, timeout)
            late.cancel()
            said.seek(0)
            return subprocess.CompletedProcess(command, process.returncode, b"".join(parts), said.read())


media.subprocess = plex_credits.subprocess = Processor


def digest(b):
    return hashlib.sha1(b).hexdigest()[:16]


def told(f):
    """The answer, or that there is none: the words are compared elsewhere."""
    try:
        return f()
    except RuntimeError:
        return "trouble"


def by_python(path, ask):
    kind, *a = ask
    if kind == "duration":
        return told(lambda: media.duration_of(path))
    if kind == "window":
        start, length, fps, shape = a
        return told(lambda: [digest(f.tobytes()) for f in media.frames(path, start, length, fps, *SHAPES[shape][:2], gray=SHAPES[shape][2], bars=SHAPES[shape][3])])
    if kind == "jpeg":
        with tempfile.TemporaryDirectory() as folder:
            return told(lambda: [digest(cv2.imread(f).tobytes()) for f in plex_credits.extract(path, a[0], folder)])
    if kind == "keys":
        return told(lambda: [x for t, p in zip(*media.key_frames(path, a[0], 64, 36)) for x in (float(t), digest(p.tobytes()))])
    r = intro._listen(path, a[1], a[0])                          # without its cache
    return "trouble" if r.returncode or len(r.stdout) < 4 else list(struct.unpack(f"<{len(r.stdout) // 4}I", r.stdout[:len(r.stdout) // 4 * 4]))


def questions(seconds, places, endless, count, rng):
    near = lambda: max(0.0, round((rng.choice(places) if places and rng.random() < 0.7 else rng.uniform(0, seconds)) + rng.uniform(-9, 1.5), 3))  # noqa: E731
    asks = [("duration",), ("keys", 900), ("keys", 30), ("jpeg", 0), ("sound", 0, 1500), ("sound", 0, 30), ("window", 0.0, 10.0, 12, "tiny"), ("window", 0.0, 6.0, 5, "small")]
    asks += [("jpeg", int(near())) for _ in range(count // 10)] + [("sound", int(near()), rng.choice([8, 15, 40])) for _ in range(count // 10)]
    for _ in range(count):
        shape = rng.choice(["tiny", "tiny", "bars", "small", "colour"])
        fps = {"tiny": [12], "bars": [1, 5, 10], "small": [4, 5, 12], "colour": [0.5, 1, 2, 4]}[shape]
        asks.append(("window", near(), rng.choice([0.7, 1.0, 3.0, 9.0, 12.0, 20.0]), rng.choice(fps), shape))
    return [a for a in asks if not (endless and a[0] == "jpeg")]


def alike(path, ask, theirs, ours):
    """Equal, or one of the few things that are meant to be different."""
    if ours == theirs:
        return True
    if ours == "trouble" or theirs == "trouble":
        return ask[0] == "jpeg" and not theirs                   # the first detector takes a file it cannot read for one without pictures
    name, pairs = os.path.basename(path), lambda v: list(zip(v[::2], v[1::2]))
    if ask[0] == "sound":                                        # the decoders of 5.1 and 7.1 do not round alike: now and then a single bit turns
        turned = [bin(a ^ b).count("1") for a, b in zip(ours, theirs) if a != b]
        return len(ours) == len(theirs) and set(turned) == {1} and len(turned) <= 1 + len(ours) // 50
    if ask[0] == "keys" and "av1" in name:                       # with AV1 ffmpeg 5.1 gives all pictures instead, 7.1 the right ones
        return ours[:1] == theirs[:1] and set(pairs(ours)) <= set(pairs(theirs))
    if ask[0] == "keys" and name.startswith("cut out hevc"):     # 5.1 shows the first one after the joint before the last two: they come too late
        return ours[:-2] == theirs
    if ask[0] == "window" and name.startswith("a piece is empty hevc"):
        # One picture is made of one that is not there. What ffmpeg then takes is chance: with other threads always another one.
        return len(ours) == len(theirs) and len({(a, b) for a, b in zip(ours, theirs) if a != b}) == 1
    if "colours" in name and ask[-1] == "colour":                # 7.1 gives the last two pictures before the joint the meaning of the next
        return len(ours) == len(theirs) and sum(a != b for a, b in zip(ours, theirs)) <= 2
    if "av1" not in name or ask[0] not in ("window", "jpeg"):
        return False
    # It also gets several pictures at once then, and those after the end of a window count too: one is put out twice, or the next film
    # begins a window of its own.
    joint = name.startswith("new size") and ask[0] == "window" and 0 <= 40.05 - ask[1] - ask[2] < 0.4
    return theirs[:-1] == ours or joint and (theirs[:len(ours)] == ours or ours[:len(theirs)] == theirs)


def check(port, path, asks, theirs, tell=True):
    bad = 0
    for way in ("quick", "long"):
        # The answers must not depend on what was asked before.
        order = random.Random(len(asks)).sample(range(len(asks)), len(asks))
        port("film_open", path, way)
        before = port("film_ways")
        for at in range(0, len(order), 7):
            some = [asks[k] for k in order[at:at + 7]]
            port("film_expect", [list(a) for a in some if a[0] in ("window", "jpeg")])
            for k in order[at:at + 7]:
                ours = port("film_ask", *asks[k])
                if not alike(path, asks[k], theirs[k], ours):
                    bad += 1
                    if bad <= 6:
                        a, b = theirs[k], ours
                        where = next((n for n, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b))) if isinstance(a, list) and isinstance(b, list) else "-"
                        size = lambda v: len(v) if isinstance(v, list) else v  # noqa: E731
                        print(f"    {way}: {asks[k]}: Python {size(a)}, Rust {size(b)}, the first difference at {where}", flush=True)
        ways = [b - a for a, b in zip(before, port("film_ways"))]
        if tell:
            print(f"    {way}: {ways[0]} windows the quick way, {ways[1]} the long way", flush=True)
    return bad


COLOURS = [[*X264, "-pix_fmt", p] for p in ("yuv420p", "yuvj420p", "yuv420p10le", "yuv422p", "yuv444p")]
COLOURS += [[*HEVC, "-x265-params", "log-level=error", "-pix_fmt", p] for p in ("yuv420p", "yuv420p10le", "yuv420p12le", "yuv444p10le")]
COLOURS += [["-c:v", "mpeg4", "-q:v", "4"], VP9, AV1, [*AV1, "-pix_fmt", "yuv420p10le"]]


def any_size(pool, count, rng):
    """The Rust engine makes most small pictures with a scaler of its own, which has to give what the one of FFmpeg gives."""
    asks = [("window", 0.0, 1.0, 12, "tiny"), ("window", 0.0, 1.0, 5, "bars"), ("window", 0.0, 1.0, 5, "small"), ("window", 0.0, 1.0, 2, "colour"), ("jpeg", 0)]
    films = []
    for _ in range(count):
        how, wide = rng.choice(COLOURS), rng.choice([1920, 1920, 3840, 1280, 720, rng.randrange(66, 1400), rng.randrange(66, 1400)])
        high = max(66, int(wide / rng.choice([rng.uniform(1.3, 2.8), rng.uniform(0.4, 4)])))
        step = 1 if "444" in how[-1] else 2
        films.append((how, f"{wide // step * step}x{high // step * step}"))
    port, bad = Port(), 0
    with tempfile.TemporaryDirectory() as folder:
        def make(k):
            path = os.path.join(folder, f"{k} {films[k][0][1]}.mkv")
            film(path, 1, *films[k][0], *AAC, size=films[k][1], rate="24")
            return path, [by_python(path, a) for a in asks]
        for (how, size), (path, theirs) in zip(films, pool.map(make, range(count))):
            wrong = check(port, path, asks, theirs, tell=False)
            if wrong:
                print("   ", size, *how, flush=True)
            bad += wrong
        port.close()
    return bad


def main():
    folder, names = sys.argv[1], sys.argv[2:]
    os.makedirs(folder, exist_ok=True)
    count, seed = int(os.environ.get("ODD_WINDOWS", "40")), int(os.environ.get("PORT_SEED", "1"))
    wanted = [n for n in FILES if not names or any(x in n for x in names)]

    def make(name):
        path = os.path.join(folder, name)
        if not os.path.exists(path):
            stem, end = os.path.splitext(path)
            try:
                FILES[name][0](stem + ".part" + end)
            except subprocess.CalledProcessError:
                if not name.startswith("fields"):
                    raise
                print(f"{name}: cannot be made here", flush=True)
                return False
            os.replace(stem + ".part" + end, path)
        return True
    with ThreadPoolExecutor(4) as pool:
        wanted = [name for name, there in zip(wanted, pool.map(make, wanted)) if there]
    bad = {}
    with ThreadPoolExecutor(int(os.environ.get("ODD_THREADS", "10"))) as pool:
        for name in wanted:
            path, (_, *about), begin = os.path.join(folder, name), FILES[name], time.time()
            asks = questions(*about, count, random.Random(f"{name} {seed}"))
            theirs = list(pool.map(lambda a: by_python(path, a), asks))
            print(f"{name}: {len(asks)} questions, {time.time() - begin:.1f} s", flush=True)
            port = Port()
            bad[name] = check(port, path, asks, theirs)
            port.close()                                         # it holds half a gigabyte or more
        if not names or "any size" in names:
            bad["any size"] = any_size(pool, count, random.Random(f"any size {seed}"))
    print("\n" + "\n".join(f"{'the same' if not n else str(n) + ' differ'}: {name}" for name, n in bad.items()))
    return 1 if any(bad.values()) else 0


if __name__ == "__main__":
    sys.exit(main())
