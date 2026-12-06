"""Runs `colab ssh --proxy-mode` with `Client.assign` disabled so tunnels never allocate a runtime.

Stdout is the ssh byte stream; diagnostics go to stderr.
"""

import os
import sys

REFUSED = "[colab-playground] refused to create a runtime"
UNSUPPORTED = "[colab-playground] unsupported colab CLI"


def refuse(*_args, **_kwargs):
    sys.stderr.write(REFUSED + ": the session is not recorded, and a tunnel never creates one\n")
    sys.stderr.flush()
    # An exception could be caught by the CLI; exit immediately.
    os._exit(3)


def main():
    try:
        from colab_cli.client import Client  # noqa: PLC0415
    except Exception as exc:  # noqa: BLE001
        sys.stderr.write("%s: colab_cli.client (%s)\n" % (UNSUPPORTED, type(exc).__name__))
        return 3
    if not callable(getattr(Client, "assign", None)):
        sys.stderr.write(UNSUPPORTED + ": no Client.assign\n")
        return 3
    # Patch before importing the CLI so nothing captures the original method.
    Client.assign = refuse
    try:
        from colab_cli.cli import main as colab  # noqa: PLC0415
    except Exception as exc:  # noqa: BLE001
        sys.stderr.write("%s: colab_cli.cli (%s)\n" % (UNSUPPORTED, type(exc).__name__))
        return 3
    sys.argv[0] = "colab"
    return colab()


if __name__ == "__main__":
    sys.exit(main())
