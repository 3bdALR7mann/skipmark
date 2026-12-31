"""The engine for emby_e2e.py, jf_e2e.py and library_check.py: the programs that installer/build.py has put together, on a free port, with
a cache of their own. The text model comes from engine/get_model.py, or EAST_MODEL names another file.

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

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "out", "payload", "app", "engine")
MODEL = os.environ.get("EAST_MODEL") or os.path.join(ROOT, "engine", "east_public.pb")
PROBE = "no-such-file.mkv"
_direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _same(a, b):
    return bool(a) and os.path.normcase(os.path.abspath(a)) == os.path.normcase(os.path.abspath(b))


def ask(port, path, body=None, timeout=10):
    data = None if body is None else json.dumps(body).encode()
    with _direct.open(urllib.request.Request(f"http://127.0.0.1:{port}{path}", data, {"Content-Type": "application/json"}), timeout=timeout) as r:
        return json.load(r)


def preflight(port, media):
    """Stops the test when the engine on this port would not find the files that the container calls /media."""
    health = ask(port, "/health")
    if not _same(health.get("home"), ENGINE):
        raise SystemExit(f"preflight: port {port} is the engine in {health.get('home')}, not the one in {ENGINE}")
    if not health.get("refine"):
        raise SystemExit("preflight: the engine runs without --refine, but truth.json holds the times of that mode")
    if health.get("problem"):
        raise SystemExit("preflight: " + health["problem"])
    try:
        raise SystemExit(f"preflight: the engine answered {ask(port, '/analyze', {'path': '/media/' + PROBE})} for a file that does not exist")
    except urllib.error.HTTPError as e:
        seen = json.loads(e.read()).get("path")
    if not seen or not _same(seen, os.path.join(media, PROBE)):
        raise SystemExit(f"preflight: the engine looks for /media/{PROBE} in {seen}, it should be in {media}. Wrong --map? "
                         "Git Bash changes it unless MSYS_NO_PATHCONV=1 is set")


def launch(*options):
    """Port of a new engine with these options. It is stopped when the test ends."""
    program = os.path.join(ENGINE, "skipmark-server.exe")
    for path, what in ((program, "build it first, see installer/build.py"), (MODEL, "first: python engine/get_model.py")):
        if not os.path.isfile(path):
            raise SystemExit(f"{path} is missing, {what}")
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    home = tempfile.TemporaryDirectory(prefix="skipmark-e2e-", ignore_cleanup_errors=True)       # no folders.txt and no old answers
    log = os.path.join(home.name, "engine.log")
    with open(log, "wb") as out:
        engine = subprocess.Popen([program, "--port", str(port), *options], stdout=out, stderr=out, env={
            **os.environ, "EAST_MODEL": MODEL, "LOCALAPPDATA": home.name, "SKIPMARK_CACHE": os.path.join(home.name, "cache")})

    def stop():
        try:
            ask(port, "/stop", {})
            engine.wait(10)
        except (OSError, subprocess.TimeoutExpired):
            engine.kill()
            engine.wait(10)
        home.cleanup()
    atexit.register(stop)
    end = time.time() + 90
    while True:
        try:
            ask(port, "/health")
            return port
        except OSError:
            if engine.poll() is not None or time.time() > end:
                raise SystemExit("the engine did not start:\n" + open(log, encoding="utf-8", errors="replace").read()[-1500:])
            time.sleep(0.1)


def start(media):
    """Port of an engine that sees `media` as /media."""
    port = int(os.environ.get("SKIPMARK_ENGINE_PORT") or 0) or launch("--refine", "--map", f"/media={media}")
    preflight(port, media)
    print(f"engine on port {port} sees {media} as /media", flush=True)
    return port


if __name__ == "__main__":                    # only the check: python tests/e2e_engine.py <demo folder>
    start(os.path.abspath(sys.argv[1]).replace("\\", "/"))
    print("ok    preflight")
