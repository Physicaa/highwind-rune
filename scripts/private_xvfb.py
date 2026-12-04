"""Start an Xvfb fixture on an explicit high display."""

import os
from pathlib import Path
import select
import subprocess
import time

FIRST_DISPLAY = 99
LAST_DISPLAY = 999
MAX_ATTEMPTS = 8
READY_TIMEOUT = 10
X11_TMP = Path("/tmp")


def _occupied(number):
    return (os.path.lexists(X11_TMP / f".X{number}-lock")
            or os.path.lexists(X11_TMP / ".X11-unix" / f"X{number}"))


def _reports_display(read_fd, display, failure):
    expected = f"{display[1:]}\n".encode("ascii")
    deadline = time.monotonic() + READY_TIMEOUT
    reply = b""
    while expected.startswith(reply) and reply != expected:
        readable, _, _ = select.select([read_fd], [], [], max(0, deadline - time.monotonic()))
        if not readable:
            raise AssertionError(f"{failure}: timed out waiting for {display}")
        chunk = os.read(read_fd, len(expected) + 1 - len(reply))
        if not chunk:
            break
        reply += chunk
    return reply == expected


def _stop(process):
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def start_xvfb(size, *, failure="Xvfb did not start", **popen_options):
    """Return (process, DISPLAY) on readiness; the caller owns only that process."""
    attempts = 0
    for number in range(FIRST_DISPLAY, LAST_DISPLAY + 1):
        if attempts == MAX_ATTEMPTS:
            break
        if _occupied(number):
            continue
        attempts += 1
        display = f":{number}"
        read_fd, write_fd = os.pipe()
        process = None
        ready = False
        try:
            try:
                # Without an explicit number Xvfb can scan from :0 and replace an XWayland socket.
                process = subprocess.Popen(
                    ["Xvfb", display, "-displayfd", str(write_fd),
                     "-screen", "0", size, "-nolisten", "tcp"],
                    pass_fds=(write_fd,), **popen_options)
            finally:
                os.close(write_fd)
            ready = _reports_display(read_fd, display, failure) and process.poll() is None
            if ready:
                return process, display
        finally:
            os.close(read_fd)
            if process is not None and not ready:
                _stop(process)

    raise AssertionError(f"{failure}: no ready display in :{FIRST_DISPLAY}..:{LAST_DISPLAY}"
                         f" (launch attempts: {attempts})")
