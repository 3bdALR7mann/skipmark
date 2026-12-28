"""ffmpeg access: locate the programs, read durations, decode small frames."""
import os
import re
import shutil
import subprocess

import numpy as np


def _has_chromaprint(exe):
    try:
        r = subprocess.run([exe, "-hide_banner", "-muxers"], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60, **QUIET)
        return r.returncode == 0 and bool(re.search(r"\bchromaprint\b", r.stdout))
    except (OSError, subprocess.SubprocessError):
        return False


def _find_ffmpeg():
    """FFMPEG variable, then the copy shipped with Emby or Jellyfin, then PATH."""
    explicit = os.environ.get("FFMPEG")
    if explicit and os.path.isfile(explicit):
        return explicit
    places = ([os.path.expandvars(r"%APPDATA%\Emby-Server\system\ffmpeg.exe"),
               os.path.expandvars(r"%ProgramFiles%\Jellyfin\Server\ffmpeg.exe")]
              if os.name == "nt" else ["/usr/lib/jellyfin-ffmpeg/ffmpeg"])
    places.append(shutil.which("ffmpeg"))
    found, seen = [], set()
    for p in places:
        if p and os.path.isfile(p):
            key = os.path.normcase(os.path.realpath(p))
            if key not in seen:
                seen.add(key)
                found.append(p)
    if not found:
        return "ffmpeg"
    if len(found) == 1:
        return found[0]
    return next((p for p in found if _has_chromaprint(p)), found[0])


QUIET = {"creationflags": getattr(subprocess, "CREATE_NO_WINDOW", 0)}      # no console window per call on Windows
FFMPEG = _find_ffmpeg()
_beside = os.path.join(os.path.dirname(FFMPEG), "ffprobe" + (".exe" if os.name == "nt" else ""))
FFPROBE = os.environ.get("FFPROBE") or (_beside if os.path.isfile(_beside) else shutil.which("ffprobe") or "ffprobe")


def ffmpeg_problem():
    """What is wrong with ffmpeg on this computer: "missing", "no chromaprint" (cannot find intros), or None."""
    try:
        probe = subprocess.run([FFPROBE, "-hide_banner", "-version"], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60, **QUIET)
        r = subprocess.run([FFMPEG, "-hide_banner", "-muxers"], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60, **QUIET)
    except (OSError, subprocess.SubprocessError):
        return "missing"
    if probe.returncode or r.returncode:
        return "missing"
    return None if re.search(r"\bchromaprint\b", r.stdout) else "no chromaprint"


def duration_of(path):
    try:
        return _duration(path)
    except FileNotFoundError:
        raise RuntimeError("ffmpeg was not found: install it (or Emby or Jellyfin) and start the engine again") from None


def _duration(path):
    r = subprocess.run([FFPROBE, "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path],
                       capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120, **QUIET)
    try:
        return float(r.stdout.strip())
    except ValueError:
        raise RuntimeError("cannot read duration: " + (r.stderr.strip()[-200:] or "ffprobe gave no answer")) from None


def key_frames(path, seconds, width, height):
    """(times, grey pictures) of the key pictures in the first `seconds`: quick, because nothing between them is decoded.
    GPU decoding first, then CPU."""
    fit = f"scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2"
    r = None
    for hw in (["-hwaccel", "auto"], []):
        try:
            r = subprocess.run([FFMPEG, "-nostdin", "-hide_banner", "-nostats", *hw, "-skip_frame", "nokey", "-t", str(seconds), "-i", path,
                                "-map", "0:v:0", "-an", "-sn", "-vf", f"showinfo,{fit}", "-pix_fmt", "gray", "-fps_mode", "passthrough",
                                "-f", "rawvideo", "-"], capture_output=True, timeout=300, **QUIET)
        except subprocess.TimeoutExpired:
            raise RuntimeError("reading the video took too long") from None
        if r.stdout and not r.returncode:
            break
    if r.returncode and b"fps_mode" in r.stderr:         # FFmpeg 4.x uses -vsync instead of -fps_mode
        try:
            r = subprocess.run([FFMPEG, "-nostdin", "-hide_banner", "-nostats", "-skip_frame", "nokey", "-t", str(seconds), "-i", path,
                                "-map", "0:v:0", "-an", "-sn", "-vf", f"showinfo,{fit}", "-pix_fmt", "gray", "-vsync", "passthrough",
                                "-f", "rawvideo", "-"], capture_output=True, timeout=300, **QUIET)
        except subprocess.TimeoutExpired:
            raise RuntimeError("reading the video took too long") from None
    if r.returncode:
        raise RuntimeError("the video cannot be read, the file may be damaged")
    raw = re.findall(rb"pts_time:\s*(NOPTS|N/A|-?[\d.]+)", r.stderr)
    n = min(len(raw), len(r.stdout) // (width * height))
    pics = np.frombuffer(r.stdout, np.uint8, n * width * height).reshape(n, height, width)
    keep = [i for i in range(n) if raw[i] not in (b"NOPTS", b"N/A")]
    return np.array([float(raw[i]) for i in keep]), pics[keep]


def frames(path, start, length, fps, width, height, gray=False, bars=False):
    """Yield frames (height x width [x 3 BGR]) one at a time. GPU decoding first, then CPU.
    bars: keep the shape of the picture and fill up with black, so a cropped file looks like one with black bars."""
    size = width * height * (1 if gray else 3)
    shape = (height, width) if gray else (height, width, 3)
    fit = (f"scale={width}:{height}" if gray and not bars else
           f"scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2")
    for hw in (["-hwaccel", "auto"], []):
        try:                                   # a network drive that went away must not hold the engine forever
            r = subprocess.run([FFMPEG, "-nostdin", "-v", "error", *hw, "-ss", f"{max(0.0, start):.3f}", "-t", f"{length:.3f}",
                                "-i", path, "-map", "0:v:0", "-an", "-sn", "-vf", f"fps={fps},{fit}",
                                "-pix_fmt", "gray" if gray else "bgr24", "-f", "rawvideo", "-"],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=120 + 3 * length, **QUIET)
        except subprocess.TimeoutExpired:
            raise RuntimeError("reading the video took too long") from None
        n = len(r.stdout) // size
        if n and not r.returncode:
            break
    if r.returncode:
        raise RuntimeError("the video cannot be read, the file may be damaged")
    for k in range(n):
        yield np.frombuffer(r.stdout, np.uint8, size, k * size).reshape(shape)
