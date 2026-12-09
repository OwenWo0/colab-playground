"""Stand-in for google-colab-cli's `colab_cli.commands.automation`, for the drive wrapper.

Only `drivemount` is here, built like the real one: its hook reads `show_drive_auth_url`, `open`
and `sys.stdin` from this module when it runs, which is what the wrapper replaces, and its runtime
gets no kernel, which the wrapper fills in. A simulated kernel stands in for `drive.mount`: it asks
for the consent and mounts once it gets it, or ends with the error it was answered. Whether the
user allowed access is the server knob `drive_consent`; what the kernel was answered, and which
kernel it was (`null` for one the CLI would start), is kept with the runtime in the fake state.
Models google-colab-cli 0.8.1 by default (reporting propagation failure and sending an empty reply);
set `drive_legacy_no_reply` for 0.8.0's silent no-reply behavior.
"""

import sys
import time
import types

import fake_common as fc

CONSENT_URL = "https://accounts.google.com/o/oauth2/auth?client_id=fake-drive&scope=drive"
REQUEST_HEADER = {"msg_id": "request-1", "msg_type": "colab_request"}
REQUEST_ID = 7


def _note(key):
    s = fc.server()
    s[key] = True
    fc.save_server(s)


def _wait_knob(name):
    end = time.time() + 60
    while fc.knob(name) and time.time() < end:
        time.sleep(0.05)


def show_drive_auth_url(uri):
    sys.stdout.write("\n[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\n\n%s\n\n" % uri)
    sys.stdout.flush()
    return False


class ColabRuntime:
    def __init__(self, url, token, session_name=None, history=None, kernel_id=None, session_id=None,
                 on_kernel_started=None, on_session_started=None, drive=None):
        self.session_name, self.kernel_id, self.drive = session_name, kernel_id, drive
        self.colab_request_hook = None

    def execute_code(self, code, allow_stdin=False, timeout=None):
        sent = []
        client = types.SimpleNamespace(
            session=types.SimpleNamespace(msg=lambda t, c: {"header": {"msg_type": t}, "content": c}),
            stdin_channel=types.SimpleNamespace(send=sent.append),
        )
        request = {"msg_type": "colab_request", "header": REQUEST_HEADER,
                   "metadata": {"colab_msg_id": REQUEST_ID},
                   "content": {"request": {"authType": "dfs_ephemeral"}}}
        if self.colab_request_hook:
            try:
                self.colab_request_hook(request, client)
            except Exception:  # noqa: BLE001
                # The real client logs a failing hook and goes on.
                pass
        answers = [m["content"]["value"] for m in sent
                   if m.get("parent_header") == REQUEST_HEADER
                   and m["content"]["value"].get("colab_msg_id") == REQUEST_ID]
        answer = answers[0] if answers else None
        self.drive.setdefault("answers", []).append(
            None if answer is None else ("error" if "error" in answer else "ok"))
        self.drive.setdefault("kernels", []).append(self.kernel_id)
        if answer is not None and "error" in answer:
            return [{"output_type": "error", "ename": "MessageError", "evalue": answer["error"],
                     "traceback": ["MessageError: %s" % answer["error"]]}]
        if self.drive.get("mounted"):
            return [{"text": 'Drive already mounted at /content/drive; to attempt to forcibly remount, '
                             'call drive.mount("/content/drive", force_remount=True).\n'}]
        if answer is None:
            # Unanswered, the real kernel waits two minutes and mounts without the consent.
            return [{"output_type": "error", "ename": "ValueError", "evalue": "mount failed",
                     "traceback": ["ValueError: mount failed"]}]
        # Mounting takes a while; `drive_mount_hold` stretches that time for a test.
        _wait_knob("drive_mount_hold")
        self.drive["mounted"] = True
        return [{"text": "Mounted at /content/drive\n"}]


def _send_colab_reply(wsclient, deserialize_msg, msg_id):
    reply = wsclient.session.msg(
        "input_reply", {"value": {"type": "colab_reply", "colab_msg_id": msg_id}})
    if "header" in deserialize_msg:
        reply["parent_header"] = deserialize_msg["header"]
    wsclient.stdin_channel.send(reply)


def _report_propagation_failure(history, session_name, status, body, data=None):
    sys.stdout.write("[colab] Error propagating: %s %s\n" % (status, body))


def run_automation(name, op, code, allow_stdin=False, path=None, timeout=None, drive=None):
    runtime = ColabRuntime("https://proxy.invalid", "proxy-token", session_name=name, drive=drive)

    def drivefs_hook(deserialize_msg, wsclient):
        if deserialize_msg.get("content", {}).get("request", {}).get("authType") != "dfs_ephemeral":
            return False
        msg_id = deserialize_msg.get("metadata", {}).get("colab_msg_id")
        if not fc.knob("drive_consent"):
            show_drive_auth_url(CONSENT_URL)
            sys.stdout.write("Press Enter after you have granted access... ")
            sys.stdout.flush()
            try:
                with open("/dev/tty") as tty:
                    tty.readline()
            except OSError:
                try:
                    sys.stdin.readline()
                except Exception:  # noqa: BLE001
                    try:
                        input()
                    except Exception:  # noqa: BLE001
                        pass
        # `drive_handover_hold` stops here for a test, which sees it held and let go.
        if fc.knob("drive_handover_hold"):
            _note("drive_handover_held")
            _wait_knob("drive_handover_hold")
            _note("drive_handover_resumed")
        sys.stdout.write("[colab] Authorizing VM...\n")
        if fc.knob("drive_consent"):
            sys.stdout.write("[colab] Credentials propagated. Resuming mount...\n")
            _send_colab_reply(wsclient, deserialize_msg, msg_id)
        else:
            if fc.knob("drive_legacy_no_reply"):
                sys.stdout.write('[colab] Error propagating: 403 {"success": false}\n')
            else:
                _report_propagation_failure(None, name, 403, '{"success": false}')
                _send_colab_reply(wsclient, deserialize_msg, msg_id)
        return True

    runtime.colab_request_hook = drivefs_hook
    for out in runtime.execute_code(code, allow_stdin=allow_stdin, timeout=timeout):
        (sys.stdout if "text" in out else sys.stderr).write(
            out["text"] if "text" in out else "".join(out["traceback"]) + "\n")
    sys.stdout.flush()


def drivemount(session, drive):
    code = "from google.colab import drive\ndrive.mount('/content/drive')"
    sys.stdout.write("[colab] Mounting Google Drive to '/content/drive' on %s...\n" % session)
    run_automation(session, "drivemount", code, allow_stdin=True, path="/content/drive",
                   timeout=600, drive=drive)
