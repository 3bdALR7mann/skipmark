"""Runs the engine in Python under the names of the programs, so that even their usage texts can be compared letter by letter.

Usage: python as_exe.py skipmark|skipmark-server [its arguments]
"""
import os
import sys

ENGINE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "engine")
SCRIPTS = {"skipmark": "skipmark.py", "skipmark-server": "server.py"}

name = sys.argv.pop(1)
sys.argv[0] = name + ".exe"
sys.path[0] = ENGINE
script = os.path.join(ENGINE, SCRIPTS[name])
with open(script, "rb") as f:
    code = compile(f.read(), script, "exec")
exec(code, {"__name__": "__main__", "__file__": script})
