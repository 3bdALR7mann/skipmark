"""The engine for emby_e2e.py and jf_e2e.py: this copy, on a free port, with a cache of its own.

preflight() asks it about a file that does not exist and looks at the path in the answer, so a wrong --map, an engine from another folder
or one without --refine is reported within seconds instead of after a whole run with containers. It is a list of arguments and not a line
for a shell: Git Bash turns --map "/media=C:/demo" into "C:/Program Files/Git/media=C:/demo".

To use an engine that already runs: SKIPMARK_ENGINE_PORT=8765. It goes through the same preflight.
"""
import atexit
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ENGINE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "engine")
PROBE = "no-such-file.mkv"
_direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _same(a, b):
    return bool(a) and os.path.normcase(os.path.abspath(a)) == os.path.normcase(os.path.abspath(b))


def preflight(port, media):
    """Stops the test when the engine on this port would not find the files that the container calls /media."""
    base = f"http://127.0.0.1:{port}"
    with _direct.open(base + "/health", timeout=10) as r:
        health = json.load(r)
    if not _same(health.get("home"), ENGINE):
        raise SystemExit(f"preflight: port {port} is the engine in {health.get('home')}, not the one in {ENGINE}")
    if not health.get("refine"):
        raise SystemExit("preflight: the engine runs without --refine, but truth.json holds the times of that mode")
    if health.get("problem"):
        raise SystemExit("preflight: " + health["problem"])
    ask = urllib.request.Request(base + "/analyze", json.dumps({"path": "/media/" + PROBE}).encode(), {"Content-Type": "application/json"})
    try:
        with _direct.open(ask, timeout=10) as r:
            raise SystemExit(f"preflight: the engine answered {r.status} for a file that does not exist")
    except urllib.error.HTTPError as e:
        seen = json.loads(e.read()).get("path")
    if not seen or not _same(seen, os.path.join(media, PROBE)):
        raise SystemExit(f"preflight: the engine looks for /media/{PROBE} in {seen}, it should be in {media}. Wrong --map? "
                         "Git Bash changes it unless MSYS_NO_PATHCONV=1 is set")


def start(media):
    """Port of an engine that sees `media` as /media. It is stopped when the test ends."""
    port = int(os.environ.get("SKIPMARK_ENGINE_PORT") or 0)
    if port:
        preflight(port, media)
        return port
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    home = tempfile.TemporaryDirectory(prefix="skipmark-e2e-", ignore_cleanup_errors=True)       # no folders.txt and no old answers
    log = os.path.join(home.name, "engine.log")
    with open(log, "wb") as out:
        engine = subprocess.Popen([sys.executable, os.path.join(ENGINE, "server.py"), "--port", str(port), "--refine", "--map", f"/media={media}"],
                                  stdout=out, stderr=out, env={**os.environ, "LOCALAPPDATA": home.name, "SKIPMARK_CACHE": os.path.join(home.name, "cache")})

    def stop():
        try:
            _direct.open(urllib.request.Request(f"http://127.0.0.1:{port}/stop", b"{}"), timeout=5).close()
            engine.wait(10)
        except (OSError, subprocess.TimeoutExpired):
            engine.kill()
            engine.wait(10)
        home.cleanup()
    atexit.register(stop)
    end = time.time() + 90
    while True:
        try:
            _direct.open(f"http://127.0.0.1:{port}/health", timeout=5).close()
            break
        except OSError:
            if engine.poll() is not None or time.time() > end:
                raise SystemExit("the engine did not start:\n" + open(log, encoding="utf-8", errors="replace").read()[-1500:])
            time.sleep(0.5)
    preflight(port, media)
    print(f"engine on port {port} sees {media} as /media", flush=True)
    return port


if __name__ == "__main__":                    # only the check: python tests/e2e_engine.py <demo folder>
    start(os.path.abspath(sys.argv[1]).replace("\\", "/"))
    print("ok    preflight")
