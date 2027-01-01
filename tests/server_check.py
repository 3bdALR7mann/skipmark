"""Asks the server in Python and the one in Rust the same things and compares every answer. Then the one in Rust starts again,
says what it remembers, and falls twice.

Usage: python server_check.py <skipmark-server.exe> <scratch folder> <folder with media>
The media is what make_cases.py makes. Both servers get a cache and folders.txt of their own in the scratch folder, and ports that nobody uses.
"""
import difflib
import json
import os
import re
import signal
import socket
import subprocess
import sys
import time

exe, scratch, media = (os.path.abspath(a) for a in sys.argv[1:])
HERE = os.path.dirname(os.path.abspath(__file__))
PORTS = {"python": 18765, "rust": 18766}


def talk(port, raw):
    with socket.create_connection(("127.0.0.1", port), timeout=300) as s:
        s.sendall(raw)
        parts = []
        while True:
            try:
                part = s.recv(65536)
            except ConnectionError as exc:
                return type(exc).__name__
            if not part:
                return b"".join(parts)
            parts.append(part)


def request(method, path, body=None, host="127.0.0.1:{port}", length=None, more=""):
    head = f"{method} {path} HTTP/1.1\r\n" + (f"Host: {host}\r\n" if host else "") + more
    if body is not None or length is not None:
        head += f"Content-Length: {len(body) if length is None else length}\r\n"
    return head.encode() + b"\r\n" + (body or b"")


def send(body=None, length=None):
    return request("POST", "/analyze", body, length=length)


def analyze(*path, **wish):
    return send(json.dumps({"path": os.path.join(*path), **wish}, ensure_ascii=False).encode())


FILM = os.path.join(media, "Film (2020).mkv")
EPISODE = os.path.join(media, "quote", "Sand City", "Season 01", "Sand City S01E02.mkv")
ASKS = {
    "health": request("GET", "/health"),
    "page": request("GET", "/"),
    "nothing there": request("GET", "/x"),
    "health with a question": request("GET", "/health?x=1"),
    "another host": request("GET", "/health", host="example.com"),
    "no host": request("GET", "/health", host=""),
    "host in capitals": request("GET", "/health", host="LOCALHOST:1"),
    "host of Docker": request("GET", "/health", host="host.docker.internal:8765"),
    "from a web page": request("GET", "/health", more="Origin: http://a\r\n"),
    "empty origin": request("GET", "/health", more="Origin:\r\n"),
    "host with IPv6": request("GET", "/health", host="[::1]:80"),
    "stop from Docker": request("POST", "/stop", b"", host="host.docker.internal"),
    "stop from a web page": request("POST", "/stop", b"", more="Origin: null\r\n"),
    "stop with GET": request("GET", "/stop"),
    "post to nothing": request("POST", "/x", b"{}"),
    "post to nothing at another host": request("POST", "/x", b"{}", host="a"),
    "unknown method": request("PUT", "/health"),
    "unknown method for analyze": request("DELETE", "/analyze"),
    "no length": send(),
    "length zero": send(b""),
    "length too large": send(b"", length=65537),
    "length below zero": send(b"", length=-1),
    "length that is no number": send(b"", length="abc"),
    "no JSON": send(b"hello"),
    "half of it": send(b'{"path": "a'),
    "comma too many": send(b'{"path": "a",}'),
    "more after it": send(b'{"path": "a"} x'),
    "control character": send(b'{"path": "a\x01"}'),
    "byte order mark": send(b'\xef\xbb\xbf{"path": "a"}'),
    "wrong byte": send(b'\xff{"path": "a"}'),
    "wrong byte in a string": send(b'{"path": "a\xe2\x82"}'),
    "cut in a character": send(b'{"path": "\xe2\x82'),
    "no path": send(b"{}"),
    "list": send(b"[1]"),
    "string": send(b'"abc"'),
    "number": send(b"5"),
    "fraction": send(b"5.5"),
    "null": send(b"null"),
    "true": send(b"true"),
    "path is a number": send(b'{"path": 5}'),
    "path is null": send(b'{"path": null}'),
    "path is a list": send(b'{"path": []}'),
    "no video": analyze("C:/a.txt"),
    "not there": analyze("C:/nowhere/a.mkv"),
    "not there, in Arabic": analyze("C:/\u0645\u062c\u0644\u062f/\u062d\u0644\u0642\u0629.MKV"),
    "folder": analyze(media),
    "nothing wanted": analyze("a.mkv", intros=False, credits=False),
    "zero is not false": analyze("a.mkv", intros=0, credits=False),
    "path of the media server": analyze("/media/Film (2020).mkv"),
    "path of the media server, not there": analyze("/media/x/y.mkv"),
    "film": analyze(FILM),
    "film from the cache": analyze(FILM),
    "film once more": analyze(FILM, force=True),
    "opening only": analyze(EPISODE, credits=False),
    "credits only": analyze(EPISODE, intros=False),
    "episode": analyze(EPISODE),
    "episode with the card": analyze(EPISODE, skip_card=True),
    "one is not true": analyze(EPISODE, skip_card=1),
    "cut short": analyze(media, "cut short.mkv"),
    "cut short, once more": analyze(media, "cut short.mkv"),
    "broken": analyze(media, "broken.mkv"),
    "without sound": analyze(media, "silent", "Quiet S02E02.mkv"),
    "page after the work": request("GET", "/"),
}
# The server of Python answers these with a page of its own. No program asks for it.
ACCEPTED = {"unknown method", "unknown method for analyze"}


def tidy(text, side):
    """Takes out what has to be different: ports, folders, process numbers, times and places in the memory."""
    own = os.path.join(scratch, side)
    text = text.replace(str(PORTS[side]), "PORT").replace(own.replace("\\", "\\\\"), "OWN").replace(own, "OWN")
    text = re.sub(r'"pid": \d+', '"pid": N', text)
    text = re.sub(r'"home": "[^"]*"', '"home": H', text)
    text = re.sub(r"@ [0-9a-f]{8,16}\]", "@ X]", text)
    return re.sub(r"\d\d/\w\w\w/\d{4} \d\d:\d\d:\d\d", "TIME", text)


def split(raw, side):
    if isinstance(raw, str):
        return raw
    head, _, body = raw.partition(b"\r\n\r\n")
    status, *headers = head.decode("latin-1").split("\r\n")
    headers = sorted(h for h in headers if not h.startswith(("Server:", "Date:", "Connection:")))
    # the folders in it are not equally long
    headers = [h.replace(str(len(body)), "right") if h.startswith("Content-Length:") else h for h in headers]
    return tidy(status, side), headers, tidy(body.decode("utf-8", "backslashreplace"), side)


def start(side):
    own = os.path.join(scratch, side)
    os.makedirs(os.path.join(own, "skipmark"), exist_ok=True)
    with open(os.path.join(own, "skipmark", "folders.txt"), "w", encoding="utf-8") as f:
        f.write(f"# folders\n/other = C:/x\n/media={media}\n")
    env = dict(os.environ, SKIPMARK_CACHE=os.path.join(own, "cache"), LOCALAPPDATA=own, PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
    command = [sys.executable, os.path.join(HERE, "as_exe.py"), "skipmark-server"] if side == "python" else [exe]
    with open(os.path.join(own, "output.txt"), "wb") as log:
        return subprocess.Popen([*command, "--port", str(PORTS[side]), "--refine", "--map", "/films=C:/nowhere"], env=env, stdout=log, stderr=log)


def wait(side):
    begin = time.time()
    while time.time() - begin < 60:
        try:
            socket.create_connection(("127.0.0.1", PORTS[side]), 1).close()
            break
        except OSError:
            time.sleep(0.1)
    print(f"{side} is there after {time.time() - begin:.1f} s", flush=True)


def knows():
    """Only the server in Rust: which videos it would answer at once, and whose neighbours it has not heard. What is refused takes no time either."""
    other = os.path.join(os.path.dirname(EPISODE), "Sand City S01E03.mkv")
    asked = [({"path": FILM}, True), ({"path": FILM, "force": True}, False), ({"path": EPISODE, "skip_card": True}, True), ({"path": other}, False),
             ({"path": "/media/Film (2020).mkv"}, True), ({"path": "C:/nowhere/a.mkv"}, True), ({"path": "C:/a.txt"}, True), (5, True)]
    head, _, body = talk(PORTS["rust"], request("POST", "/known", json.dumps([a for a, _ in asked]).encode())).partition(b"\r\n\r\n")
    many = talk(PORTS["rust"], request("POST", "/known", json.dumps([{"path": "C:/nowhere/a.mkv"}] * 9000).encode()))      # more than /analyze takes
    said = json.loads(body)
    good = said["known"] == [k for _, k in asked] and len(said["near"]) == len(asked) and many.count(b"true") == 9000
    good = good and not any(near for near, (_, known) in zip(said["near"], asked) if known)
    good = good and b"\r\nConnection: close" in head               # or the plugins send the next question into a connection that ends
    if not good:
        print("DIFFERENT: what it remembers:", head, body, many[:200])
    return good


def hangs_up(host):
    """Does the server close the connection, or does it wait for the caller to do so?"""
    with socket.create_connection(("127.0.0.1", PORTS["rust"]), 0.5) as s:
        s.sendall(request("GET", "/health", host=host))
        try:
            while s.recv(65536):
                pass
        except TimeoutError:
            return False
        return True


def falls():
    """Only the server in Rust: it comes back and knows what it knew, and it ends when told to while it is not there to hear it."""
    port, server = PORTS["rust"], start("rust")

    def here(before=None):
        end = time.time() + 60
        while time.time() < end:
            try:
                answer = talk(port, request("GET", "/health"))
                number = json.loads(answer.partition(b"\r\n\r\n")[2])["pid"] if isinstance(answer, bytes) else before
                if number != before:
                    return number
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        raise SystemExit("DIFFERENT: the server does not come back")

    def fall(number):
        os.kill(number, 3 if os.name == "nt" else signal.SIGABRT)    # as the C library ends a program that has gone wrong
        return time.time()

    first = here()
    remembers = knows()
    polite = hangs_up("127.0.0.1") and not hangs_up("host.docker.internal")
    answer = split(talk(port, analyze(FILM)), "rust")
    begin = fall(first)
    second = here(first)
    print(f"it is back {time.time() - begin:.1f} s after a fall", flush=True)
    same = split(talk(port, analyze(FILM)), "rust") == answer
    fall(second)
    time.sleep(0.5)                                                  # after the second fall in a minute the next one starts two seconds later
    begin = time.time()
    told = subprocess.run([exe, "--port", str(port), "--stop"], capture_output=True, text=True)
    code = server.wait(20)
    print(f"it ends {time.time() - begin:.1f} s after --stop", flush=True)
    good = remembers and polite and same and answer[0] == "HTTP/1.0 200 OK" and (told.returncode, told.stdout.strip(), code) == (0, "engine stopped", 0)
    if not good:
        print("DIFFERENT: a server that falls:", remembers, polite, same, answer[0], told, code)
    return good


def main():
    started = {side: start(side) for side in PORTS}
    for side in PORTS:
        wait(side)
    wrong, accepted, spent = 0, 0, dict.fromkeys(PORTS, 0.0)
    for name, raw in ASKS.items():
        got = {}
        for side, port in PORTS.items():
            begin = time.time()
            got[side] = split(talk(port, raw.replace(b"{port}", str(port).encode())), side)
            spent[side] += time.time() - begin
        if got["python"] != got["rust"]:
            accepted += name in ACCEPTED
            if name not in ACCEPTED:
                wrong += 1
                print("DIFFERENT:", name, *(f"\n   {side}: {str(got[side])[:900]}" for side in PORTS), flush=True)
    print(f"{len(ASKS)} questions, {wrong} answers differ, {accepted} differ as they may;", ", ".join(f"{side} {s:.1f} s" for side, s in spent.items()))
    for side, port in PORTS.items():
        answer, code = split(talk(port, request("POST", "/stop", b"")), side), started[side].wait(20)
        if answer[0] != "HTTP/1.0 200 OK" or code:
            wrong += 1
            print("DIFFERENT: the end of", side, answer, code)
    logs = {}
    for side in PORTS:
        with open(os.path.join(scratch, side, "output.txt"), encoding="utf-8") as f:
            logs[side] = tidy(f.read(), side).splitlines()
    print("what they wrote down:", "the same" if logs["python"] == logs["rust"] else "different, where Python shows its own calls")
    print("\n".join(list(difflib.unified_diff(logs["python"], logs["rust"], "python", "rust", lineterm="", n=0))[:60]))
    return 0 if falls() and not wrong else 1


if __name__ == "__main__":
    sys.exit(main())
