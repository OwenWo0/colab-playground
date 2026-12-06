#!/usr/bin/env python3
"""Fake CLI Python interpreter for integration tests (installs fake modules, never system packages)."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fake_common  # noqa: E402

fake_common.install_fake_modules()

args = sys.argv[1:]
if args[:1] == ["-P"]:
    args = args[1:]
if len(args) < 2 or args[0] != "-c":
    sys.stderr.write("fake python: only `[-P] -c CODE` is supported\n")
    sys.exit(2)

code = args[1]
if "account_helper.py" in code and len(args) > 2:
    if args[2] == "serve":
        sys._cpg_helper_op = fake_common.helper_op
    else:
        fake_common.helper_op(args[2], args[3:])
sys.argv = ["-c"] + args[2:]
exec(compile(code, "<string>", "exec"), {"__name__": "__main__"})
