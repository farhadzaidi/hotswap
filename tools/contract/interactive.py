"""An interactive Claude Code session in a pseudo-terminal. The user sends one prompt, the fake API
answers it with a usage limit, and the hook that the limit runs exits 2 a few seconds later, after the
API has recovered. Exits 0 when the session sent the wake message to the API, which means it continued.

usage: interactive.py <wake text>
"""
import os
import pty
import select
import sys
import time

wake = sys.argv[1]
state = os.environ["STATE"]
bodies = os.path.join(state, "bodies")


def write(name, text):
    with open(os.path.join(state, name), "w") as f:
        f.write(text)


def woke():
    for name in os.listdir(bodies) if os.path.isdir(bodies) else []:
        with open(os.path.join(bodies, name)) as f:
            if wake in f.read():
                return True
    return False


pid, fd = pty.fork()
if pid == 0:
    os.chdir(os.path.join(os.environ["HOME"], "work"))
    os.environ["TERM"] = "xterm-256color"
    os.execvp("claude", ["claude"])


def pump(seconds, until=None):
    end = time.time() + seconds
    while time.time() < end:
        if until and until():
            return
        ready, _, _ = select.select([fd], [], [], 0.2)
        if ready:
            try:
                os.read(fd, 65536)
            except OSError:
                return


try:
    pump(8)
    os.write(fd, b"say hi")
    pump(1)
    os.write(fd, b"\r")
    pump(3)
    write("mode", "ok")
    pump(30, until=woke)
    sys.exit(0 if woke() else 1)
finally:
    os.kill(pid, 9)
