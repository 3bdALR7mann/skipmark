"""Build SkipMark-Setup.exe on Windows.

Usage: python installer/build.py --version 0.7.1 --plugins <folder with both SkipMark DLLs>
The engine comes first: bash rust/native/build.sh, then cargo build --release --manifest-path rust/Cargo.toml (--engine and --licenses if
that was done elsewhere). Downloads ONNX Runtime, DirectML, the Visual C++ runtime and the Inno Setup compiler once, and checks them by
fingerprint.
"""
import argparse
import hashlib
import os
import shutil
import subprocess
import urllib.request
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
NUGET = "https://api.nuget.org/v3-flatcontainer/"
ONNX = ("onnxruntime.zip", NUGET + "microsoft.ml.onnxruntime.directml/1.24.4/microsoft.ml.onnxruntime.directml.1.24.4.nupkg",
        "57e9f11b73437bef7a309496135d4c1f96b1a8e9ddba60013fa27bfc1d788681")
DIRECTML = ("directml.zip", NUGET + "microsoft.ai.directml/1.15.4/microsoft.ai.directml.1.15.4.nupkg",
            "4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9")
RUNTIME = ("runtime.zip", "https://download.visualstudio.microsoft.com/download/pr/45d3b8dd-bced-4b37-9974-142f748d710c/"
           "4aaf54db0bfc9435f7c3660e1a00237a4b556042bfeea64bde44c2e0194e6ee5/Microsoft.VC.14.44.17.14.CRT.Redist.X64.base.vsix",
           "4aaf54db0bfc9435f7c3660e1a00237a4b556042bfeea64bde44c2e0194e6ee5")
INNO = ("inno.zip", NUGET + "tools.innosetup/6.7.3/tools.innosetup.6.7.3.nupkg", "f780898e402ff80612cc8d9fcb8c6e02932bd1cb4c900ffdaa31f9341cfb49f4")
PROGRAMS = ("skipmark.exe", "skipmark-server.exe")
PLUGINS = ("SkipMark.Emby.dll", "SkipMark.Jellyfin.dll")
# what reads the text model: the file inside the download, and its place in the program's folder
PARTS = ((ONNX, "runtimes/win-x64/native/onnxruntime.dll", "engine/onnxruntime.dll"),
         (ONNX, "LICENSE", "licenses/onnxruntime.txt"),
         (ONNX, "ThirdPartyNotices.txt", "licenses/onnxruntime-others.txt"),
         (DIRECTML, "bin/x64-win/DirectML.dll", "engine/DirectML.dll"),
         (DIRECTML, "LICENSE.txt", "licenses/directml.txt"),
         (DIRECTML, "ThirdPartyNotices.txt", "licenses/directml-others.txt"),
         # onnxruntime.dll needs them: many computers have none, and it crashes with those of 2022
         *((RUNTIME, f"Contents/VC/Redist/MSVC/14.44.35112/x64/Microsoft.VC143.CRT/{name}.dll", f"engine/{name}.dll")
           for name in ("msvcp140", "msvcp140_1", "vcruntime140", "vcruntime140_1")))
# what every Windows has, beside api-ms-win-*
WINDOWS = {f"{name}.dll" for name in "advapi32 bcrypt bcryptprimitives d3d12 dbghelp dxgi kernel32 msvcrt ntdll ole32 setupapi userenv ws2_32".split()}


def fetch(item, folder):
    name, url, sha = item
    path = os.path.join(folder, name)
    if not os.path.isfile(path):
        os.makedirs(folder, exist_ok=True)
        with urllib.request.urlopen(url, timeout=120) as r, open(path + ".part", "wb") as f:
            shutil.copyfileobj(r, f)
        os.replace(path + ".part", path)
    with open(path, "rb") as f:
        got = hashlib.file_digest(f, "sha256").hexdigest()
    if got != sha:
        raise SystemExit(f"{name}: wrong fingerprint {got}")
    return path


def needs(path):
    """The DLLs that a program or a DLL cannot start without."""
    with open(path, "rb") as f:
        b = f.read()

    def number(at, size=4):
        return int.from_bytes(b[at:at + size], "little")

    pe = number(60)
    parts = [pe + 24 + number(pe + 20, 2) + 40 * k for k in range(number(pe + 6, 2))]

    def place(address):
        return next(address - number(p + 12) + number(p + 20) for p in parts if 0 <= address - number(p + 12) < number(p + 16))

    at = place(number(pe + 144))
    while number(at + 12):
        name = place(number(at + 12))
        yield b[name:b.index(0, name)].decode().lower()
        at += 20


def check(folder):
    """Everything has to start on a Windows that has nothing else installed."""
    here = {name.lower() for name in os.listdir(folder)}
    for name in here:
        for dll in needs(os.path.join(folder, name)):
            if dll not in here | WINDOWS and not dll.startswith("api-ms-win-"):
                raise SystemExit(f"{name} needs {dll}")


def payload(out, downloads, engine, licenses, plugins):
    for path, how in ((licenses, "bash rust/native/build.sh"), *((os.path.join(engine, name), "cargo build --release") for name in PROGRAMS),
                      *((os.path.join(plugins, name), "dotnet build") for name in PLUGINS)):
        if not os.path.exists(path):
            raise SystemExit(f"{path} is not there: {how} makes it")
    shutil.rmtree(out, ignore_errors=True)
    app = os.path.join(out, "app")
    shutil.copytree(licenses, os.path.join(app, "licenses"))
    os.makedirs(os.path.join(app, "engine"))
    if not os.path.isfile(os.path.join(app, "licenses", "rust.html")):
        rust = subprocess.run(["rustc", "--print", "sysroot"], check=True, capture_output=True, text=True).stdout.strip()
        shutil.copy(os.path.join(rust, "share", "doc", "rust", "COPYRIGHT-library.html"), os.path.join(app, "licenses", "rust.html"))
    for name in PROGRAMS:                     # with their dates: tests/library_check.py wants to know whether the code is newer
        shutil.copy2(os.path.join(engine, name), os.path.join(app, "engine"))
    archives = {item: fetch(item, downloads) for item in (ONNX, DIRECTML, RUNTIME)}
    for item, inside, name in PARTS:
        with zipfile.ZipFile(archives[item]) as z, z.open(inside) as r, open(os.path.join(app, name), "wb") as f:
            shutil.copyfileobj(r, f)
    check(os.path.join(app, "engine"))
    shutil.copy(os.path.join(ROOT, "LICENSE"), app)
    shutil.copy(os.path.join(HERE, "visual-cpp.txt"), os.path.join(app, "licenses"))
    for name in PLUGINS:
        shutil.copy(os.path.join(plugins, name), out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True)
    ap.add_argument("--plugins", required=True)
    ap.add_argument("--engine", default=os.path.join(ROOT, "rust", "target", "release"))
    ap.add_argument("--licenses", default=os.path.join(ROOT, "rust", "native", "out", "licenses"))
    ap.add_argument("--out", default=os.path.join(ROOT, "out"))
    ap.add_argument("--downloads", default=os.path.join(ROOT, "out", "downloads"))
    a = ap.parse_args()
    out = os.path.abspath(a.out)
    payload(os.path.join(out, "payload"), a.downloads, a.engine, a.licenses, a.plugins)
    inno = os.path.join(out, "inno")
    if not os.path.isdir(inno):
        with zipfile.ZipFile(fetch(INNO, a.downloads)) as z:
            z.extractall(inno)
    subprocess.run([os.path.join(inno, "tools", "ISCC.exe"), "/Qp", f"/DAppVer={a.version}", f"/DPayload={os.path.join(out, 'payload')}",
                    f"/O{out}", os.path.join(HERE, "skipmark.iss")], check=True)
    exe = os.path.join(out, "SkipMark-Setup.exe")
    print(exe, os.path.getsize(exe) >> 20, "MB")


if __name__ == "__main__":
    main()
