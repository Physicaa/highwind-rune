#!/usr/bin/env python3
"""Run after `cargo build --locked --example restart_after_update`.

Requires xvfb-run, xauth and Mesa software rendering. It uses a private X11
display and settings, seeds an already completed update, then clicks Restart
to finish in Rune's native loop. Nothing installs or runs the returned binary.
REX_BIN can override the path to the native test entry point.
"""

import os
import subprocess
import tempfile
from pathlib import Path


def main():
    root = Path(__file__).resolve().parent.parent
    binary = Path(os.environ.get("REX_BIN", root / "target/debug/examples/restart_after_update"))
    with tempfile.TemporaryDirectory(prefix="rex-update-restart-") as scratch:
        private = Path(scratch)
        script = private / "restart.json"
        # Rune times the click from the first drawn frame, after Settings opens.
        script.write_text('[{"t": 1, "key": "updates-restart"}]')
        env = {
            "PATH": os.environ["PATH"],
            "HOME": scratch,
            "XDG_RUNTIME_DIR": scratch,
            "TMPDIR": scratch,
            "LANG": "C.UTF-8",
            "DBUS_SESSION_BUS_ADDRESS": f"unix:path={private / 'unused-bus'}",
            "REX_RUNE_NO_UPDATE_CHECK": "1",
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "RUNE_CPU_FIRST": "0",
        }
        result = subprocess.run(
            [
                "xvfb-run", "-a", "timeout", "--kill-after=5s", "30s", str(binary.resolve()),
                "--config", str(private / "workspace.json"),
                "--endpoint", f"unix://{private / 'unused-rex.sock'}",
                "--window-size", "1024x700", "--", "--window-script", str(script),
            ],
            cwd=private,
            env=env,
            capture_output=True,
            text=True,
        )
        # Fast exit also returns process status 0, but skips everything after app::run().
        if (
            result.returncode != 0
            or "app::run returned the restart binary" not in result.stdout.splitlines()
        ):
            raise SystemExit(
                f"Restart did not return the binary (exit {result.returncode}):\n"
                f"{result.stdout}{result.stderr}"
            )
        print("PASS: app::run returned the restart binary")


if __name__ == "__main__":
    main()
