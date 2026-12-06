"""Wraps `colab drivemount` so the app shows the consent URL, answers via stdin,
reuses the session's recorded kernel, and never leaves a kernel consent request unanswered."""

import builtins
import errno
import inspect
import sys

# Matched by crates/core/src/drive.rs.
CONSENT = "[colab-playground] drive consent:"
REQUESTED = "[colab-playground] drive consent requested"
HANDED_OVER = "[colab-playground] drive consent handed over"
NOT_HANDED_OVER = "[colab-playground] drive consent not handed over"
CANCELLED = "[colab-playground] drive mount cancelled"
FAILED = "[colab-playground] drive consent failed:"
UNSUPPORTED = "[colab-playground] unsupported colab CLI"
REFUSAL = "Google Drive access was not given"  # surfaced by drive.mount as MessageError


def say(line):
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


class Cancelled(BaseException):
    """BaseException so the CLI's `except Exception` blocks cannot swallow it."""


class Answers:
    def readline(self, *_args):
        line = sys.__stdin__.readline()
        say("")  # ends the CLI's prompt line
        if line.strip() == "continue":
            return "\n"
        raise Cancelled()

    def __getattr__(self, name):
        return getattr(sys.__stdin__, name)


def show_consent(uri):
    say("%s %s" % (CONSENT, uri))
    return False


def no_terminal(file, *args, **kwargs):
    if file == "/dev/tty":
        raise OSError(errno.ENXIO, "the app answers on stdin")
    return builtins.open(file, *args, **kwargs)


class _WatchedChannel:
    def __init__(self, channel):
        self._channel = channel
        self.answered = False

    def send(self, message):
        self.answered = True
        return self._channel.send(message)

    def __getattr__(self, name):
        return getattr(self._channel, name)


class _WatchedClient:
    def __init__(self, client):
        self._client = client
        self.stdin_channel = _WatchedChannel(client.stdin_channel)

    def __getattr__(self, name):
        return getattr(self._client, name)


def refuse(message, client):
    value = {
        "type": "colab_reply",
        "colab_msg_id": message.get("metadata", {}).get("colab_msg_id"),
        "error": REFUSAL,
    }
    reply = client.session.msg("input_reply", {"value": value})
    if "header" in message:
        reply["parent_header"] = message["header"]
    client.stdin_channel.send(reply)


def answering(hook):
    def run(message, client):
        watched = _WatchedClient(client)
        if message.get("content", {}).get("request", {}).get("authType") == "dfs_ephemeral":
            say(REQUESTED)
        try:
            handled = hook(message, watched)
        except Cancelled:
            refuse(message, client)
            say(CANCELLED)
            return True
        except Exception as exc:  # noqa: BLE001
            refuse(message, client)
            say("%s %s: %s" % (FAILED, type(exc).__name__, exc))
            return True
        if handled and not watched.stdin_channel.answered:
            refuse(message, client)
            say(NOT_HANDED_OVER)
        elif handled:
            say(HANDED_OVER)
        return handled

    return run


def guarded(runtime_class, state_mod):
    class Runtime(runtime_class):
        def __init__(self, *args, **kwargs):
            session = kwargs.get("session_name")
            if kwargs.get("kernel_id") is None and session:
                kwargs["kernel_id"] = getattr(state_mod.store.get(session), "kernel_id", None)
            super().__init__(*args, **kwargs)

        @property
        def colab_request_hook(self):
            return self.__dict__.get("_cpg_hook")

        @colab_request_hook.setter
        def colab_request_hook(self, hook):
            self.__dict__["_cpg_hook"] = answering(hook) if callable(hook) else hook

    return Runtime


def main():
    try:
        from colab_cli.commands import automation  # noqa: PLC0415
    except Exception as exc:  # noqa: BLE001
        say("%s: colab_cli.commands.automation (%s)" % (UNSUPPORTED, type(exc).__name__))
        return 3
    missing = [n for n in ("show_drive_auth_url", "ColabRuntime", "run_automation")
               if not callable(getattr(automation, n, None))]
    if missing:
        say("%s: no automation.%s" % (UNSUPPORTED, ", automation.".join(missing)))
        return 3
    params = inspect.signature(automation.ColabRuntime).parameters
    unknown = [n for n in ("session_name", "kernel_id") if n not in params]
    if unknown:
        say("%s: automation.ColabRuntime takes no %s" % (UNSUPPORTED, ", ".join(unknown)))
        return 3
    try:
        from colab_cli.common import state  # noqa: PLC0415
    except Exception as exc:  # noqa: BLE001
        say("%s: colab_cli.common.state (%s)" % (UNSUPPORTED, type(exc).__name__))
        return 3
    automation.show_drive_auth_url = show_consent
    automation.open = no_terminal
    automation.ColabRuntime = guarded(automation.ColabRuntime, state)
    sys.stdin = Answers()
    try:
        from colab_cli.cli import main as colab  # noqa: PLC0415
    except Exception as exc:  # noqa: BLE001
        say("%s: colab_cli.cli (%s)" % (UNSUPPORTED, type(exc).__name__))
        return 3
    sys.argv[0] = "colab"
    return colab()


if __name__ == "__main__":
    sys.exit(main())
