#!/usr/bin/env python3
"""Colab Playground account helper.

Runs with the Colab CLI's own interpreter (it needs that interpreter's
``keyring`` and ``google-auth``) and is fed on stdin:

    <cli python> - <op> [args...]

It is started through a fixed loader (``python -c <loader> <op> [args...]``)
that reads ``<length>\n<source>`` from stdin; the rest of stdin is available
to operations that take a value (``secret-set``).

It manages the CLI's single OAuth credential slot (keyring service
``google-colab-cli``, user ``oauth_token``) and a vault of saved credentials in
the same keyring (service ``colab-playground``, users ``account:<id>`` plus the
``pending-add`` backup).

Contract: exactly one line ``__CPG_RESULT__ <json>`` on stdout. Google tokens
never leave this process: no token, refresh token or exception text that could
contain one is ever printed. Error details carry only exception type names and
HTTP status codes. App secrets (``secret:<name>``, e.g. a Hugging Face token)
are the one exception: ``secret-get`` returns the value so the app can pass it
to ``colab exec --env``; it is never logged or written to disk.

Mechanism adapted from github.com/mizorewww/colab-account-changer (MIT).
"""

import base64
import concurrent.futures
import datetime
import json
import math
import os
import re
import sys
import threading
import urllib.parse

COLAB_SERVICE = "google-colab-cli"
COLAB_USER = "oauth_token"
VAULT_SERVICE = "colab-playground"
PENDING_USER = "pending-add"
NO_TOKEN_SENTINEL = '{"colab_playground_no_token": true}'
TOKENINFO_URL = "https://oauth2.googleapis.com/tokeninfo"
CCU_INFO_URL = "https://colab.research.google.com/tun/m/ccu-info"
XSSI_PREFIX = ")]}'\n"
LEGACY_TOKEN_PATH = os.path.expanduser("~/.config/colab-cli/token.json")
PROXY_METRICS_TIMEOUT_S = 4.0
PROXY_HOST_SUFFIX = ".prod.r.colab.dev"
# Where the Colab CLI appends every executed cell (its HistoryLogger default;
# independent of --config). Expanded with the same HOME as the CLI.
CLI_HISTORY_DIR = "~/.config/colab-cli/history"
# The CLI's state file when no --config is given: the sessions a user started with the CLI
# themselves. The app passes a --config of its own to every call, so none of its sessions are here.
CLI_STATE_PATH = "~/.config/colab-cli/sessions.json"
READ_TIMEOUT_S = 30.0
MARKER = "__CPG_RESULT__ "
ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]{0,31}$")
ENDPOINT_RE = re.compile(r"^[A-Za-z0-9._:-]{1,256}$")
SECRET_RE = re.compile(r"^[a-z][a-z0-9_]{0,31}$")
SESSION_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$")
MAX_SECRET_BYTES = 16384
MIN_REDACT_LEN = 4

_KR_LOCK = threading.Lock()  # serializes OS keyring calls during parallel fetches
_SERVE_INPUT = None  # per-request stdin payload in persistent `serve` mode


class Fail(Exception):
    def __init__(self, kind, detail="", field=None):
        super().__init__(kind)
        self.kind, self.detail, self.field = kind, detail, field


def emit(obj):
    sys.stdout.write(MARKER + json.dumps(obj) + "\n")
    sys.stdout.flush()


def _read_op_input(max_bytes):
    return _SERVE_INPUT[:max_bytes] if _SERVE_INPUT is not None else sys.stdin.buffer.read(max_bytes)


def _keyring():
    try:
        import keyring  # noqa: PLC0415
    except Exception as exc:  # noqa: BLE001
        raise Fail("keyring_unavailable", "import keyring failed (%s)" % type(exc).__name__)
    try:
        backend = keyring.get_keyring()
    except Exception as exc:  # noqa: BLE001
        raise Fail("keyring_unavailable", "no keyring backend (%s)" % type(exc).__name__)
    if (type(backend).__module__ or "").endswith(".fail") or type(backend).__name__ == "FailKeyring":
        raise Fail("keyring_unavailable", "no usable keyring backend")
    return keyring


def kr_get(service, user):
    with _KR_LOCK:
        keyring = _keyring()
        result, errors = [], []

        def run():
            try:
                result.append(keyring.get_password(service, user))
            except BaseException as exc:  # noqa: BLE001
                errors.append(exc)

        thread = threading.Thread(target=run, daemon=True)
        thread.start()
        thread.join(READ_TIMEOUT_S)
        if thread.is_alive():
            raise Fail("keyring_unavailable", "keyring read timed out (locked?)")
        if errors:
            raise Fail("keyring_unavailable", "keyring read failed (%s)" % type(errors[0]).__name__)
        return result[0]


def kr_set(service, user, value):
    # Synchronous: a timed-out write could land after a rollback.
    with _KR_LOCK:
        keyring = _keyring()
        try:
            keyring.set_password(service, user, value)
        except Exception as exc:  # noqa: BLE001
            raise Fail("keyring_unavailable", "keyring write failed (%s)" % type(exc).__name__)


def kr_delete(service, user):
    with _KR_LOCK:
        keyring = _keyring()
        try:
            from keyring.errors import PasswordDeleteError  # noqa: PLC0415
            ignorable = (PasswordDeleteError,)
        except Exception:  # noqa: BLE001
            ignorable = ()
        try:
            keyring.delete_password(service, user)
        except ignorable:
            pass
        except Exception as exc:  # noqa: BLE001
            raise Fail("keyring_unavailable", "keyring delete failed (%s)" % type(exc).__name__)


def kr_set_verified(service, user, value):
    kr_set(service, user, value)
    if kr_get(service, user) != value:
        raise Fail("keyring_unavailable", "keyring write could not be verified")


def account_user(account_id):
    if not ID_RE.match(account_id or ""):
        raise Fail("invalid_input", "invalid account id", field="account")
    return "account:" + account_id


def read_slot():
    return kr_get(COLAB_SERVICE, COLAB_USER)


def read_account(account_id):
    return kr_get(VAULT_SERVICE, account_user(account_id))


def pending_backup():
    return kr_get(VAULT_SERVICE, PENDING_USER)


def parse_token(raw):
    try:
        value = json.loads(raw)
    except Exception:  # noqa: BLE001
        raise Fail("login_verification_failed", "credential is not JSON")
    if not isinstance(value, dict):
        raise Fail("login_verification_failed", "credential is not an object")
    for field in ("refresh_token", "client_id", "client_secret", "token_uri"):
        if not isinstance(value.get(field), str) or not value[field]:
            raise Fail("login_verification_failed", "credential has no %s" % field)
    return value


def same_identity(a_raw, b_raw):
    try:
        a, b = json.loads(a_raw), json.loads(b_raw)
    except Exception:  # noqa: BLE001
        return False
    if not isinstance(a, dict) or not isinstance(b, dict):
        return False
    rt = a.get("refresh_token")
    return isinstance(rt, str) and bool(rt) and rt == b.get("refresh_token") and a.get("client_id") == b.get("client_id")


def refreshed(raw):
    from google.oauth2.credentials import Credentials  # noqa: PLC0415

    creds = Credentials.from_authorized_user_info(parse_token(raw))
    if not creds.valid:
        from google.auth.transport.requests import Request  # noqa: PLC0415
        try:
            creds.refresh(Request())
        except Exception as exc:  # noqa: BLE001
            raise Fail("login_verification_failed", "token refresh failed (%s)" % type(exc).__name__)
        return creds, creds.to_json()
    return creds, raw


def inspect(raw):
    import requests  # noqa: PLC0415

    creds, token_json = refreshed(raw)
    if not creds.token:
        raise Fail("login_verification_failed", "no access token after refresh")
    try:
        response = requests.get(TOKENINFO_URL, params={"access_token": creds.token}, timeout=10)
    except Exception as exc:  # noqa: BLE001
        raise Fail("http", "tokeninfo request failed (%s)" % type(exc).__name__)
    if response.status_code != 200:
        raise Fail("login_verification_failed", "tokeninfo returned HTTP %d" % response.status_code)
    try:
        email = response.json().get("email")
    except Exception:  # noqa: BLE001
        raise Fail("login_verification_failed", "tokeninfo returned invalid JSON")
    if not isinstance(email, str) or not email:
        raise Fail("login_verification_failed", "token has no verified email")
    return token_json, email


def match_known(raw, known):
    if not raw:
        return None
    for account_id in known:
        saved = read_account(account_id)
        if saved and (saved == raw or same_identity(saved, raw)):
            return account_id
    return None


def _save_slot(user, raw):
    token_json, email = inspect(raw)
    kr_set_verified(VAULT_SERVICE, user, token_json)
    if token_json != raw:
        kr_set_verified(COLAB_SERVICE, COLAB_USER, token_json)
    return email


def _per_account(args, usage, fn):
    if not args:
        raise Fail("invalid_input", usage, field="account")
    slot_raw = read_slot()

    def run_one(account_id):
        try:
            item = fn(account_id, slot_raw)
            item["ok"] = True
        except Fail as exc:
            item = {"ok": False, "error": {"kind": exc.kind, "detail": exc.detail}}
        except Exception as exc:  # noqa: BLE001
            item = {"ok": False, "error": {"kind": "other", "detail": type(exc).__name__}}
        item["id"] = account_id
        return item

    unique = list(dict.fromkeys(args))
    if len(unique) == 1:
        by_id = {unique[0]: run_one(unique[0])}
    else:
        with concurrent.futures.ThreadPoolExecutor(max_workers=min(len(unique), 8)) as pool:
            by_id = dict(zip(unique, pool.map(run_one, unique)))
    return {"accounts": [by_id[a] for a in args]}


def credential_for(account_id, slot_raw):
    user = account_user(account_id)
    saved = read_account(account_id)
    use_slot = bool(slot_raw and saved and (saved == slot_raw or same_identity(saved, slot_raw)))
    source = slot_raw if use_slot else saved
    if not source:
        raise Fail("account_not_found", "no saved credential", field="account")
    creds, token_json = refreshed(source)
    if token_json != source:
        # A switch, an add or a removal can land while the refresh is on the
        # wire: write back only over the same account.
        if use_slot and same_identity(read_slot(), source):
            kr_set_verified(COLAB_SERVICE, COLAB_USER, token_json)
        if same_identity(read_account(account_id), source):
            kr_set_verified(VAULT_SERVICE, user, token_json)
    return creds


def colab_client(creds):
    """The CLI's own API client. Its internals are not a public API: any
    missing import or attribute surfaces as unsupported_cli_version."""
    try:
        from colab_cli.client import Client, Prod  # noqa: PLC0415
        from google.auth.transport.requests import AuthorizedSession  # noqa: PLC0415
        return Client(Prod(), AuthorizedSession(creds))
    except Exception as exc:  # noqa: BLE001
        raise Fail("unsupported_cli_version", "colab_cli.client unavailable (%s)" % type(exc).__name__)


def _status_of(exc):
    return getattr(getattr(exc, "response", None), "status_code", None) or getattr(exc, "status_code", None)


def _name(value):
    for attr in ("name", "value"):
        v = getattr(value, attr, None)
        if isinstance(v, str):
            return v
    return str(value)


def _proxy_host(assignment):
    """The host of the runtime's proxy URL, which names its region. Only the host leaves:
    the proxy info also carries a token. Any surprise leaves the region unknown instead of
    failing the listing."""
    try:
        host = urllib.parse.urlsplit(assignment.runtime_proxy_info.url).hostname
    except Exception:  # noqa: BLE001
        return None
    return host if isinstance(host, str) else None


def op_status(args):
    raw = read_slot()
    result = {
        "has_token": bool(raw),
        "email": None,
        "matches": match_known(raw, args),
        "pending_add": pending_backup() is not None,
        "legacy_token": os.path.exists(LEGACY_TOKEN_PATH),
    }
    if raw:
        try:
            _, result["email"] = inspect(raw)
        except Fail as exc:
            result["email_error"] = exc.kind
    return result


def op_list(args):
    return {"accounts": [{"id": a, "stored": read_account(a) is not None} for a in args]}


def op_adopt(args):
    if len(args) != 1:
        raise Fail("invalid_input", "adopt <id>", field="account")
    user = account_user(args[0])
    raw = read_slot()
    if not raw:
        raise Fail("auth_required", "the CLI has no credential")
    return {"email": _save_slot(user, raw)}


def op_use(args):
    if not args:
        raise Fail("invalid_input", "use <id> [known...]", field="account")
    target_id, known = args[0], args[1:]
    target_user = account_user(target_id)
    if pending_backup() is not None:
        raise Fail("add_in_progress", "an add-account flow is pending")
    target_raw = read_account(target_id)
    if not target_raw:
        raise Fail("account_not_found", "no saved credential", field="account")
    original = read_slot()
    current_id = match_known(original, known) if original else None
    if original and current_id is None:
        raise Fail("active_account_not_adopted", "save the current credential first")
    if current_id == target_id:
        token_json, email = inspect(original)
        kr_set_verified(VAULT_SERVICE, target_user, token_json)
        return {"email": email}
    token_json, email = inspect(target_raw)
    if token_json != target_raw:
        kr_set_verified(VAULT_SERVICE, target_user, token_json)
    if original and current_id:
        # Keep the outgoing account's (possibly refreshed) credential.
        kr_set_verified(VAULT_SERVICE, account_user(current_id), original)
    try:
        kr_set_verified(COLAB_SERVICE, COLAB_USER, token_json)
    except BaseException:
        if original:
            kr_set(COLAB_SERVICE, COLAB_USER, original)
        raise
    return {"email": email}


def op_remove(args):
    if not args:
        raise Fail("invalid_input", "remove <id> [known...]", field="account")
    user = account_user(args[0])
    raw, saved = read_slot(), read_account(args[0])
    if raw and saved and (raw == saved or same_identity(raw, saved)):
        # Removing a duplicate of the active credential is fine as long as
        # another saved account still holds it.
        if match_known(raw, [k for k in args[1:] if k != args[0]]) is None:
            raise Fail("invalid_input", "cannot remove the active account", field="account")
    kr_delete(VAULT_SERVICE, user)
    return {}


def _usage_of(account_id, slot_raw):
    creds = credential_for(account_id, slot_raw)
    from google.auth.transport.requests import AuthorizedSession  # noqa: PLC0415

    try:
        response = AuthorizedSession(creds).get(
            CCU_INFO_URL,
            headers={"Accept": "application/json", "X-Colab-Client-Agent": "colab-cli"},
            params={"authuser": "0"},
            timeout=15,
        )
    except Exception as exc:  # noqa: BLE001
        raise Fail("http", "usage request failed (%s)" % type(exc).__name__)
    if response.status_code != 200:
        raise Fail("http", "usage request returned HTTP %d" % response.status_code)
    text = response.text[len(XSSI_PREFIX):] if response.text.startswith(XSSI_PREFIX) else response.text
    try:
        v = json.loads(text)
        return {
            "balance": float(v.get("currentBalance", v.get("paidComputeUnitsBalance"))),
            "rate": float(v["consumptionRateHourly"]),
            "assignments": int(v["assignmentsCount"]),
        }
    except Exception:  # noqa: BLE001
        raise Fail("parse", "unexpected usage response")


def op_usage(args):
    return _per_account(args, "usage <id>...", _usage_of)


def _safe_proxy_base(url):
    """Returns a normalized `https://<host>` base URL only for legitimate Colab runtime
    proxy hosts on default HTTPS port 443, preventing SSRF or leaking the proxy token."""
    if not isinstance(url, str) or not url:
        return None
    try:
        parts = urllib.parse.urlsplit(url)
    except Exception:  # noqa: BLE001
        return None
    if parts.scheme != "https" or parts.username is not None or parts.password is not None:
        return None
    host = (parts.hostname or "").lower()
    if len(host) <= len(PROXY_HOST_SUFFIX) or not host.endswith(PROXY_HOST_SUFFIX):
        return None
    prefix = host[: -len(PROXY_HOST_SUFFIX)]
    if not prefix or prefix.startswith(".") or prefix.endswith(".") or ".." in prefix:
        return None
    try:
        port = parts.port
    except ValueError:
        return None
    if port not in (None, 443):
        return None
    return "https://%s" % host


def _strip_xssi(text):
    if text.startswith(")]}'\r\n"):
        return text[6:]
    if text.startswith(XSSI_PREFIX):
        return text[len(XSSI_PREFIX):]
    return text


def _non_neg_int(value):
    if isinstance(value, bool) or value is None:
        return None
    if isinstance(value, int):
        return value if value >= 0 else None
    if isinstance(value, float):
        return int(value) if math.isfinite(value) and value >= 0 else None
    if isinstance(value, str):
        s = value.strip()
        if s.isdigit():
            return int(s)
    return None


def _parse_utilization_pct(value):
    if isinstance(value, bool) or value is None:
        return None
    try:
        num = float(value)
    except (TypeError, ValueError):
        return None
    if not math.isfinite(num) or num < 0:
        return None
    if 0 < num <= 1.0:
        num *= 100.0
    return max(0, min(100, int(round(num))))


def _parse_iso_epoch(value):
    if not isinstance(value, str) or not value.strip():
        return None
    text = value.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    try:
        dt = datetime.datetime.fromisoformat(text)
    except ValueError:
        return None
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=datetime.timezone.utc)
    epoch = dt.timestamp()
    return epoch if math.isfinite(epoch) and epoch >= 0 else None


def _parse_resources_payload(text):
    try:
        data = json.loads(_strip_xssi(text))
    except Exception:  # noqa: BLE001
        return {}
    if not isinstance(data, dict):
        return {}
    out = {}
    memory = data.get("memory")
    if isinstance(memory, dict):
        total = _non_neg_int(memory.get("totalBytes"))
        free = _non_neg_int(memory.get("freeBytes"))
        used = _non_neg_int(memory.get("usedBytes"))
        if total is not None and total > 0:
            out["ram_total_bytes"] = total
            if free is not None:
                out["ram_used_bytes"] = max(0, total - free)
            elif used is not None:
                out["ram_used_bytes"] = used
    gpus = data.get("gpus")
    if isinstance(gpus, list) and gpus and isinstance(gpus[0], dict):
        gpu = gpus[0]
        name = gpu.get("name")
        if isinstance(name, str) and name.strip():
            out["gpu_name"] = name.strip()
        used = _non_neg_int(gpu.get("memoryUsedBytes"))
        total = _non_neg_int(gpu.get("memoryTotalBytes"))
        if used is not None:
            out["gpu_used_bytes"] = used
        if total is not None and total > 0:
            out["gpu_total_bytes"] = total
        util = _parse_utilization_pct(gpu.get("gpuUtilization"))
        if util is not None:
            out["gpu_utilization_pct"] = util
    disks = data.get("disks")
    if isinstance(disks, list) and disks and isinstance(disks[0], dict):
        disk = disks[0]
        fs = disk.get("filesystem") if isinstance(disk.get("filesystem"), dict) else disk
        used = _non_neg_int(fs.get("usedBytes"))
        total = _non_neg_int(fs.get("totalBytes"))
        if used is not None:
            out["disk_used_bytes"] = used
        if total is not None and total > 0:
            out["disk_total_bytes"] = total
    return out


def _parse_status_payload(text):
    try:
        data = json.loads(_strip_xssi(text))
    except Exception:  # noqa: BLE001
        return {}
    if not isinstance(data, dict):
        return {}
    out = {}
    epoch = _parse_iso_epoch(data.get("last_activity"))
    if epoch is not None:
        out["last_activity_epoch"] = epoch
    kernels = _non_neg_int(data.get("kernels"))
    if kernels is not None:
        out["kernels"] = kernels
    connections = _non_neg_int(data.get("connections"))
    if connections is not None:
        out["connections"] = connections
    return out


def _proxy_get_text(requests_mod, url, token):
    headers = {
        "Accept": "application/json",
        "X-Colab-Client-Agent": "colab-cli",
        "X-Colab-Runtime-Proxy-Token": token,
    }
    # Prefer the token header; retry once with the query parameter used by colab-cli's
    # ContentsClient only when the proxy refuses header-only authentication.
    for params in ({"authuser": "0"}, {"authuser": "0", "colab-runtime-proxy-token": token}):
        try:
            response = requests_mod.get(
                url,
                headers=headers,
                params=params,
                timeout=PROXY_METRICS_TIMEOUT_S,
                allow_redirects=False,
            )
        except Exception:  # noqa: BLE001
            return None
        status = getattr(response, "status_code", None)
        if status == 200:
            text = getattr(response, "text", None)
            return text if isinstance(text, str) else None
        if status not in (401, 403):
            return None
    return None


def _runtime_metrics(assignment):
    """Best-effort resource & status snapshot from the runtime proxy. Token never leaves here."""
    info = getattr(assignment, "runtime_proxy_info", None)
    base = _safe_proxy_base(getattr(info, "url", None))
    token = getattr(info, "token", None)
    if not base or not isinstance(token, str) or not token:
        return None
    try:
        import requests  # noqa: PLC0415
    except Exception:  # noqa: BLE001
        return None
    metrics = {}
    res_text = _proxy_get_text(requests, base + "/api/colab/resources", token)
    if res_text:
        metrics.update(_parse_resources_payload(res_text))
    st_text = _proxy_get_text(requests, base + "/api/status", token)
    if st_text:
        metrics.update(_parse_status_payload(st_text))
    return metrics or None


def _assignments_of(account_id, slot_raw):
    client = colab_client(credential_for(account_id, slot_raw))
    try:
        listed = client.list_assignments()
    except Exception as exc:  # noqa: BLE001
        status = _status_of(exc)
        if status is not None:
            raise Fail("http", "listing runtimes returned HTTP %s" % status)
        if type(exc).__name__ in ("ValidationError", "AttributeError", "TypeError"):
            raise Fail("unsupported_cli_version", "unexpected assignment shape (%s)" % type(exc).__name__)
        raise Fail("http", "listing runtimes failed (%s)" % type(exc).__name__)
    listed = list(listed)
    try:
        out = [{
            "endpoint": str(a.endpoint),
            "accelerator": _name(a.accelerator),
            "variant": _name(a.variant),
            "shape": _name(a.machine_shape),
            "proxy_host": _proxy_host(a),
        } for a in listed]
    except Exception as exc:  # noqa: BLE001
        raise Fail("unsupported_cli_version", "unexpected assignment shape (%s)" % type(exc).__name__)
    if len(listed) == 1:
        metrics = _runtime_metrics(listed[0])
        if metrics:
            out[0]["metrics"] = metrics
    elif listed:
        with concurrent.futures.ThreadPoolExecutor(max_workers=min(len(listed), 6)) as pool:
            for item, metrics in zip(out, pool.map(_runtime_metrics, listed)):
                if metrics:
                    item["metrics"] = metrics
    return {"assignments": out}


def op_assignments(args):
    return _per_account(args, "assignments <id>...", _assignments_of)


def op_unassign(args):
    if len(args) != 2:
        raise Fail("invalid_input", "unassign <id> <endpoint>", field="endpoint")
    account_id, endpoint = args
    if not ENDPOINT_RE.match(endpoint):
        raise Fail("invalid_input", "invalid endpoint", field="endpoint")
    client = colab_client(credential_for(account_id, read_slot()))
    unassign = getattr(client, "unassign", None)
    if unassign is None:
        raise Fail("unsupported_cli_version", "Client.unassign missing")
    try:
        unassign(endpoint)
    except Exception as exc:  # noqa: BLE001
        status = _status_of(exc)
        if status == 404:
            raise Fail("session_gone", "runtime not found")
        if status is not None:
            raise Fail("http", "unassign returned HTTP %s" % status)
        raise Fail("http", "unassign failed (%s)" % type(exc).__name__)
    return {"endpoint": endpoint}


def _secret_user(args, usage):
    if len(args) != 1:
        raise Fail("invalid_input", usage, field="secret")
    if not SECRET_RE.match(args[0] or ""):
        raise Fail("invalid_input", "invalid secret name", field="secret")
    return "secret:" + args[0]


def op_secret_set(args):
    user = _secret_user(args, "secret-set <name> (value on stdin)")
    value = _read_op_input(MAX_SECRET_BYTES + 1)
    if len(value) > MAX_SECRET_BYTES:
        raise Fail("invalid_input", "secret too long", field="secret")
    try:
        text = value.decode("utf-8").strip()
    except UnicodeDecodeError:
        raise Fail("invalid_input", "secret is not UTF-8", field="secret")
    if not text:
        raise Fail("invalid_input", "empty secret", field="secret")
    kr_set_verified(VAULT_SERVICE, user, text)
    return {}


def op_secret_get(args):
    return {"value": kr_get(VAULT_SERVICE, _secret_user(args, "secret-get <name>"))}


def op_secret_has(args):
    return {"present": kr_get(VAULT_SERVICE, _secret_user(args, "secret-has <name>")) is not None}


def op_secret_delete(args):
    kr_delete(VAULT_SERVICE, _secret_user(args, "secret-delete <name>"))
    return {}


def _replace_all(text, needles):
    for needle in needles:
        text = text.replace(needle, "***")
    return text


def _redact_json(value, needles):
    if isinstance(value, str):
        return _replace_all(value, needles)
    if isinstance(value, list):
        return [_redact_json(v, needles) for v in value]
    if isinstance(value, dict):
        return {k: _redact_json(v, needles) for k, v in value.items()}
    return value


def op_history_redact(args):
    """history-redact <session>: replace secret values (a JSON list on stdin)
    with *** in the CLI's history file for that session. The CLI records each
    executed cell, including the os.environ prelude it builds from --env."""
    if len(args) != 1 or not SESSION_RE.match(args[0]):
        raise Fail("invalid_input", "history-redact <session>", field="session")
    try:
        secrets = json.loads(_read_op_input(1 << 20).decode("utf-8") or "[]")
    except (UnicodeDecodeError, ValueError):
        raise Fail("invalid_input", "secrets must be a JSON list of strings", field="secrets")
    if not isinstance(secrets, list) or not all(isinstance(s, str) for s in secrets):
        raise Fail("invalid_input", "secrets must be a JSON list of strings", field="secrets")
    # Forms a value can take inside a decoded history string: as printed, as
    # repr() wrote it into the env prelude, and JSON-escaped inside printed
    # JSON (the __CPG_RESULT__ line of a poll). Undecodable lines may hold any
    # of these JSON-escaped once more.
    decoded = set()
    for s in secrets:
        if len(s) >= MIN_REDACT_LEN:
            r = repr(s)[1:-1]
            decoded.update((s, r, json.dumps(s)[1:-1], json.dumps(r)[1:-1]))
    escaped = sorted(decoded | {json.dumps(s)[1:-1] for s in decoded}, key=len, reverse=True)
    decoded = sorted(decoded, key=len, reverse=True)
    path = os.path.join(os.path.expanduser(CLI_HISTORY_DIR), args[0] + ".jsonl")
    try:
        with open(path, "rb") as fh:
            lines = fh.read().split(b"\n")
    except FileNotFoundError:
        return {"present": False, "redacted_lines": 0}
    except OSError as exc:
        raise Fail("io", "cannot read the CLI history (%s)" % type(exc).__name__)
    changed = 0
    for i, line in enumerate(lines):
        if not line.strip():
            continue
        text = line.decode("utf-8", "surrogateescape")
        try:
            event = json.loads(text)
            redacted = _redact_json(event, decoded)
            new = json.dumps(redacted) if redacted != event else text
        except ValueError:
            new = _replace_all(text, escaped)
        if new != text:
            lines[i] = new.encode("utf-8", "surrogateescape")
            changed += 1
    if changed:
        tmp = os.path.join(os.path.dirname(path), ".%s.cpg.%d" % (os.path.basename(path), os.getpid()))
        try:
            fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "wb") as fh:
                fh.write(b"\n".join(lines))
                fh.flush()
                os.fsync(fh.fileno())
            os.chmod(tmp, 0o600)
            os.replace(tmp, path)
        except OSError as exc:
            try:
                os.remove(tmp)
            except OSError:
                pass
            raise Fail("io", "cannot rewrite the CLI history (%s)" % type(exc).__name__)
    return {"present": True, "redacted_lines": changed}


def _created_epoch(name, endpoint):
    """When the CLI reported `endpoint` ready under `name`: the latest `session_created` for it
    in that session's history, which `colab new` writes once the runtime is ready."""
    path = os.path.join(os.path.expanduser(CLI_HISTORY_DIR), name + ".jsonl")
    created = None
    try:
        with open(path, encoding="utf-8", errors="replace") as fh:
            for line in fh:
                # Most lines are executed cells with their output: skip them unparsed.
                if '"session_created"' not in line:
                    continue
                try:
                    ev = json.loads(line)
                    if ev.get("event_type") == "session_created" and ev.get("endpoint") == endpoint:
                        created = datetime.datetime.fromisoformat(ev["timestamp"]).timestamp()
                except (ValueError, TypeError, KeyError, AttributeError, OverflowError):
                    continue
    except OSError:
        return None
    return created


def _history_sessions(wanted):
    """Fallback lookup in the CLI's fixed history folder for sessions started under a custom
    --config state file or overwritten in the default sessions.json."""
    if not wanted:
        return []
    history_dir = os.path.expanduser(CLI_HISTORY_DIR)
    try:
        entries = os.listdir(history_dir)
    except OSError:
        return []
    best = {}
    for filename in sorted(entries):
        if not filename.endswith(".jsonl") or filename.startswith("."):
            continue
        name = filename[:-6]
        if not name or "/" in name or "\0" in name:
            continue
        path = os.path.join(history_dir, filename)
        if os.path.islink(path) or not os.path.isfile(path):
            continue
        try:
            with open(path, encoding="utf-8", errors="replace") as fh:
                for line in fh:
                    if '"session_created"' not in line:
                        continue
                    try:
                        ev = json.loads(line)
                    except ValueError:
                        continue
                    if not isinstance(ev, dict):
                        continue
                    ep = ev.get("endpoint")
                    if ev.get("event_type") != "session_created" or ep not in wanted:
                        continue
                    created = _parse_iso_epoch(ev.get("timestamp"))
                    if created is None or created <= 0:
                        continue
                    prev = best.get(ep)
                    if prev is None or created >= prev[0]:
                        best[ep] = (created, name)
        except OSError:
            continue
    return [
        {"endpoint": ep, "name": name, "created_epoch": created}
        for ep, (created, name) in best.items()
    ]


def op_cli_sessions(args):
    wanted = {e for e in args if ENDPOINT_RE.match(e)}
    try:
        with open(os.path.expanduser(CLI_STATE_PATH), encoding="utf-8") as fh:
            records = json.load(fh)
    except (OSError, ValueError):
        records = None
    sessions = []
    for name, record in records.items() if isinstance(records, dict) else ():
        endpoint = record.get("endpoint") if isinstance(record, dict) else None
        # The CLI takes any string as a name and keeps its history in <name>.jsonl: a name that
        # would leave the history folder, or that no file can have, is not read.
        if not isinstance(endpoint, str) or endpoint not in wanted or not name or "/" in name or "\0" in name:
            continue
        wanted.discard(endpoint)
        item = {"endpoint": endpoint, "name": name}
        created = _created_epoch(name, endpoint)
        if created is not None:
            item["created_epoch"] = created
        sessions.append(item)
    if wanted:
        sessions.extend(_history_sessions(wanted))
    return {"sessions": sessions}


def op_begin_add(args):
    if pending_backup() is not None:
        raise Fail("add_in_progress", "an add-account flow is already pending")
    if os.path.exists(LEGACY_TOKEN_PATH):
        raise Fail("legacy_token_present", "~/.config/colab-cli/token.json exists")
    original = read_slot()
    if original:
        current_id = match_known(original, args)
        if current_id is None:
            raise Fail("active_account_not_adopted", "save the current credential first")
        kr_set_verified(VAULT_SERVICE, account_user(current_id), original)
        kr_set_verified(VAULT_SERVICE, PENDING_USER, original)
    else:
        kr_set_verified(VAULT_SERVICE, PENDING_USER, NO_TOKEN_SENTINEL)
    kr_delete(COLAB_SERVICE, COLAB_USER)
    if read_slot() is not None:
        # Could not clear the slot: undo the backup so nothing is pending.
        kr_delete(VAULT_SERVICE, PENDING_USER)
        raise Fail("keyring_unavailable", "could not clear the CLI credential")
    return {"had_token": bool(original)}


def op_finish_add(args):
    if len(args) != 1:
        raise Fail("invalid_input", "finish-add <id>", field="account")
    user = account_user(args[0])
    if pending_backup() is None:
        raise Fail("invalid_input", "no add-account flow is pending", field="state")
    raw = read_slot()
    if not raw:
        raise Fail("login_cancelled", "login did not create a credential")
    email = _save_slot(user, raw)
    kr_delete(VAULT_SERVICE, PENDING_USER)
    return {"email": email}


def op_rollback_add(_args):
    backup = pending_backup()
    if backup is None:
        return {"restored": False}
    if backup == NO_TOKEN_SENTINEL:
        kr_delete(COLAB_SERVICE, COLAB_USER)
        if read_slot() is not None:
            raise Fail("keyring_unavailable", "could not clear the CLI credential")
    else:
        kr_set_verified(COLAB_SERVICE, COLAB_USER, backup)
    kr_delete(VAULT_SERVICE, PENDING_USER)
    return {"restored": True}


OPS = {
    "status": op_status,
    "list": op_list,
    "adopt": op_adopt,
    "use": op_use,
    "remove": op_remove,
    "usage": op_usage,
    "assignments": op_assignments,
    "unassign": op_unassign,
    "secret-set": op_secret_set,
    "secret-get": op_secret_get,
    "secret-has": op_secret_has,
    "secret-delete": op_secret_delete,
    "history-redact": op_history_redact,
    "cli-sessions": op_cli_sessions,
    "begin-add": op_begin_add,
    "finish-add": op_finish_add,
    "rollback-add": op_rollback_add,
}


def _dispatch(op, args, payload=None):
    global _SERVE_INPUT  # noqa: PLW0603
    handler = OPS.get(op)
    _SERVE_INPUT = payload
    try:
        if handler is None:
            raise Fail("invalid_input", "unknown operation", field="op")
        result = handler(list(args))
        result["ok"] = True
        emit(result)
    except Fail as exc:
        error = {"kind": exc.kind, "detail": exc.detail}
        if exc.field:
            error["field"] = exc.field
        emit({"ok": False, "error": error})
    except Exception as exc:  # noqa: BLE001
        # Never str(exc): third-party messages can embed credentials.
        emit({"ok": False, "error": {"kind": "other", "detail": type(exc).__name__}})
    finally:
        _SERVE_INPUT = None


def serve_loop():
    """Persistent mode: one JSON request per line on stdin, one MARKER line on stdout."""
    hook = getattr(sys, "_cpg_helper_op", None)
    while True:
        raw = sys.stdin.buffer.readline()
        if not raw:
            return 0
        try:
            req = json.loads(raw.decode("utf-8"))
            if not isinstance(req, dict):
                raise ValueError("request must be an object")
            op, args = req.get("op", ""), req.get("args", [])
            if not isinstance(op, str) or not isinstance(args, list) or not all(isinstance(a, str) for a in args):
                raise ValueError("invalid op or args")
            inp = req.get("input_b64")
            payload = base64.b64decode(inp) if inp else b""
        except Exception as exc:  # noqa: BLE001
            emit({"ok": False, "error": {"kind": "invalid_input", "detail": type(exc).__name__}})
            continue
        if hook is not None:
            hook(op, args)
        _dispatch(op, args, payload)


def main(argv):
    op = argv[0] if argv else ""
    if op == "serve":
        return serve_loop()
    _dispatch(op, argv[1:], None)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
