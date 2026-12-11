//! Python snippets executed on the VM with `colab exec`.
//!
//! Each snippet prints one `__CPG_RESULT__ <json>` line. Values reach the
//! snippets through `--env` (quoted by the CLI); only base64 text and crate
//! constants are interpolated into code. Snippets pop their `CPG_*` and
//! `PLUGIN_*` variables from the kernel environment so that inputs (secrets in
//! particular) do not linger in the long-lived kernel process.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use crate::error::{Error, ErrorKind, Result};
use crate::provision::Hardware;
use crate::watchdog::VM_BASE;

/// Probes the GPU name and total memory with `nvidia-smi`.
pub const PROBE_HARDWARE: &str = r#"import json, subprocess
_r = {"gpu": None, "vram_mib": None}
try:
    _o = subprocess.run(["nvidia-smi", "--query-gpu=name,memory.total", "--format=csv,noheader,nounits"],
                        capture_output=True, text=True, timeout=60).stdout.strip().splitlines()
    if _o:
        _n, _m = [x.strip() for x in _o[0].split(",")[:2]]
        _r = {"gpu": _n, "vram_mib": int(float(_m))}
except Exception as _e:
    _r["error"] = type(_e).__name__
print("__CPG_RESULT__ " + json.dumps(_r))
"#;

pub fn parse_hardware(v: &serde_json::Value) -> Hardware {
    Hardware {
        gpu: v.get("gpu").and_then(|g| g.as_str()).map(str::to_owned),
        vram_mib: v
            .get("vram_mib")
            .and_then(|m| m.as_u64())
            .map(|m| m.min(u64::from(u32::MAX)) as u32),
    }
}

pub const ENV_RUN_ID: &str = "CPG_RUN_ID";
/// Env var with the output byte offset for [`code_poll_snippet`].
pub const ENV_LOG_OFFSET: &str = "CPG_LOG_OFFSET";

// ---- code run on a runtime ([`crate::backend::Backend::start_code`])
//
// The code runs as a process of its own, never in the kernel: `colab exec` cells run one at a
// time in one kernel, so code in a cell would hold up every snippet after it (the watchdog's,
// a plugin run's polls), and a cell that times out keeps running with nothing left to stop it.
// A wrapper around the code keeps the process group alive until background children exit and
// writes its exit code to a file, so it is known after the fact, even when the kernel is gone.

/// The folder of code started on the VM: the code, its output and its exit code.
pub fn code_dir(run_id: &str) -> String {
    format!("{VM_BASE}/code/{run_id}")
}

/// The code's output in its folder: standard output and error together, as written.
pub const CODE_OUTPUT: &str = "output.log";

/// Where code runs, when the folder is there: Colab's own, as for notebook cells.
pub const CODE_WORKDIR: &str = "/content";

/// Output bytes one poll returns at most: it comes back through one `colab exec` and is
/// recorded in the CLI's history.
const CODE_CHUNK: u64 = 16 * 1024;
/// The furthest a poll lets the output it returns be behind the file: code that writes faster
/// than it is read is shown from this far back, so its last output is always within reach.
pub const CODE_BACKLOG: u64 = 4 * CODE_CHUNK;

/// Python functions over `/proc`: whether process `pid` still runs, and is the one that started
/// at `start` (field 22 of its `stat`) rather than a later process given the same number.
const PROC_HELPERS: &str = r#"def _cpg_stat(pid):
    try:
        with open("/proc/%d/stat" % pid) as fh:
            return fh.read().rsplit(")", 1)[1].split()
    except Exception:
        return None
def _cpg_alive(pid, start):
    f = _cpg_stat(pid)
    return f is not None and f[0] not in ("Z", "X") and (not start or f[19] == start)
def _cpg_pid(d):
    try:
        with open(d + "/pid") as fh:
            pid, start = (fh.read().split() + [""])[:2]
        return int(pid), start
    except Exception:
        return None, ""
"#;

/// Keeps the session/group leader alive until every other member of its process group exits,
/// pinning the `(pid, start_time)` identity so [`crate::backend::Backend::poll_code`] and
/// [`crate::backend::Backend::stop_code`] stay immune to PID reuse while tracking background
/// children. The group counts as empty only once two scans in a row find no member: a member
/// that forks and exits while one scan runs hides its child from that scan alone.
const CODE_WRAPPER: &str = r#"import os, signal, subprocess, sys, time
_sig = [False]
def _on_term(*_):
    _sig[0] = True
signal.signal(signal.SIGTERM, _on_term)
_d, _cmd = sys.argv[1], sys.argv[2:]
_me = os.getpid()
_rc = -signal.SIGTERM
if not _sig[0]:
    _c = subprocess.Popen(_cmd)
    if _sig[0]:
        try:
            os.killpg(_me, signal.SIGTERM)
        except OSError:
            pass
    _rc = _c.wait()
_pg = b"%d" % _me
if os.path.isdir("/proc"):
    _quiet = 0
    while _quiet < 2:
        _left = False
        for _n in os.listdir("/proc"):
            if not _n.isdigit() or int(_n) == _me:
                continue
            try:
                with open("/proc/%s/stat" % _n, "rb") as _fh:
                    _f = _fh.read().rsplit(b")", 1)[1].split()
                if len(_f) > 2 and _f[2] == _pg and _f[0] not in (b"Z", b"X"):
                    _left = True
                    break
            except Exception:
                pass
        _quiet = 0 if _left else _quiet + 1
        if _quiet < 2:
            time.sleep(0.2)
if not _sig[0]:
    _code = _rc if _rc >= 0 else 128 - _rc
    with open(_d + "/exit.tmp", "w") as _fh:
        _fh.write("%d\n" % _code)
    os.replace(_d + "/exit.tmp", _d + "/exit")
"#;

/// Code that writes `code` into its own folder and starts it detached, in a session of its
/// own (so that stopping it reaches what it started too), under [`CODE_WRAPPER`]. It gets the
/// kernel's environment, without the `CPG_*` variables.
pub fn code_launch_snippet(language: crate::backend::CodeLanguage, code: &[u8]) -> String {
    use crate::backend::CodeLanguage;
    let b64 = B64.encode(code);
    let (file, command) = match language {
        CodeLanguage::Python => ("code.py", r#"[sys.executable, "-u", _path]"#),
        CodeLanguage::Bash => ("code.sh", r#"["bash", _path]"#),
    };
    format!(
        r#"import base64, json, os, subprocess, sys
_d = "{VM_BASE}/code/" + os.environ.pop("{ENV_RUN_ID}")
os.makedirs(_d, exist_ok=True)
_path = _d + "/{file}"
with open(_path, "wb") as _fh:
    _fh.write(base64.b64decode("{b64}"))
_wrap = r'''{CODE_WRAPPER}'''
_env = {{k: v for k, v in os.environ.items() if not k.startswith("CPG_")}}
_env["PYTHONUNBUFFERED"] = "1"
_cwd = "{CODE_WORKDIR}" if os.path.isdir("{CODE_WORKDIR}") else _d
with open(_d + "/{CODE_OUTPUT}", "ab") as _log:
    _p = subprocess.Popen([sys.executable, "-I", "-S", "-c", _wrap, _d] + {command}, cwd=_cwd, env=_env,
                          stdin=subprocess.DEVNULL, stdout=_log, stderr=subprocess.STDOUT,
                          start_new_session=True, close_fds=True)
del _env
try:
    with open("/proc/%d/stat" % _p.pid) as _fh:
        _start = _fh.read().rsplit(")", 1)[1].split()[19]
except Exception:
    _start = ""
with open(_d + "/pid", "w") as _fh:
    _fh.write("%d %s" % (_p.pid, _start))
print("__CPG_RESULT__ " + json.dumps({{"dir": _d, "pid": _p.pid}}))
"#
    )
}

/// Code that tells whether the code still runs, its exit code once it has exited, and its
/// output from byte offset `CPG_LOG_OFFSET`. The output stops short of a character that is not
/// whole yet, unless the file ends there once the code has ended.
pub fn code_poll_snippet() -> String {
    format!(
        r#"import json, os
_d = "{VM_BASE}/code/" + os.environ.pop("{ENV_RUN_ID}")
_off = int(os.environ.pop("{ENV_LOG_OFFSET}", "0") or 0)
{PROC_HELPERS}
_found = os.path.isdir(_d)
_pid, _start = _cpg_pid(_d)
_running = _pid is not None and _cpg_alive(_pid, _start)
_code = None
if not _running:
    try:
        with open(_d + "/exit") as _fh:
            _code = int(_fh.read().strip())
    except Exception:
        _code = None
_out, _new, _size, _skip = "", _off, 0, 0
try:
    with open(_d + "/{CODE_OUTPUT}", "rb") as _fh:
        _size = os.fstat(_fh.fileno()).st_size
        if _off > _size:
            _off = 0
        if _size - _off > {CODE_BACKLOG}:
            _skip = _size - {CODE_BACKLOG} - _off
        _fh.seek(_off + _skip)
        _chunk = _fh.read({CODE_CHUNK})
        _size = max(_size, os.fstat(_fh.fileno()).st_size)
        _new = _off + _skip + len(_chunk)
        # Whole lines only where the chunk is cut out of the middle of the output, and whole
        # characters where a line is longer than the chunk.
        if _skip:
            _head = _chunk.find(b"\n") + 1
            if not _head:
                while _head < min(3, len(_chunk)) and _chunk[_head] & 0xC0 == 0x80:
                    _head += 1
            _skip += _head
            _chunk = _chunk[_head:]
        _tail = _chunk.rfind(b"\n") + 1
        if _new < _size and _tail:
            _new -= len(_chunk) - _tail
            _chunk = _chunk[:_tail]
        elif _new < _size or _running:
            _cut = len(_chunk)
            for _i in range(1, min(4, len(_chunk)) + 1):
                _b = _chunk[-_i]
                if _b & 0xC0 != 0x80:
                    if (1 if _b < 0x80 else 2 if _b < 0xE0 else 3 if _b < 0xF0 else 4) > _i:
                        _cut -= _i
                    break
            _new -= len(_chunk) - _cut
            _chunk = _chunk[:_cut]
        _out = _chunk.decode("utf-8", "replace")
except FileNotFoundError:
    pass
print("__CPG_RESULT__ " + json.dumps({{"found": _found, "running": _running, "exit_code": _code, "output": _out, "offset": _new, "size": _size, "skipped": _skip}}))
"#
    )
}

/// How long stopping code waits after `SIGTERM` before it sends `SIGKILL` to what is left.
pub const CODE_STOP_GRACE_SECS: u32 = 5;

/// Code that ends the code, if it still runs, and what it started in its process group:
/// `SIGTERM`, then `SIGKILL` for what is left after [`CODE_STOP_GRACE_SECS`]. A process that
/// left the group (a daemon) is not reached. The wait holds the kernel, and so every other
/// snippet on that runtime, for at most that long.
pub fn code_stop_snippet() -> String {
    format!(
        r#"import json, os, signal, time
_d = "{VM_BASE}/code/" + os.environ.pop("{ENV_RUN_ID}")
{PROC_HELPERS}
def _cpg_group_left(pgid):
    for n in os.listdir("/proc"):
        f = _cpg_stat(int(n)) if n.isdigit() else None
        if f is not None and f[2] == str(pgid) and f[0] not in ("Z", "X"):
            return True
    return False
_signalled = False
_pid, _start = _cpg_pid(_d)
if _pid is not None and _cpg_alive(_pid, _start):
    try:
        os.killpg(_pid, signal.SIGTERM)
        _signalled = True
        _end = time.time() + {CODE_STOP_GRACE_SECS}
        while _cpg_group_left(_pid) and time.time() < _end:
            time.sleep(0.2)
        if _cpg_group_left(_pid):
            os.killpg(_pid, signal.SIGKILL)
    except OSError:
        pass
print("__CPG_RESULT__ " + json.dumps({{"signalled": _signalled}}))
"#
    )
}

/// The folder [`code_launch_snippet`] reports.
pub fn parse_code_launch(v: &serde_json::Value) -> Result<String> {
    v.get("dir")
        .and_then(|dir| dir.as_str())
        .map(str::to_owned)
        .ok_or_else(|| Error::new(ErrorKind::Parse).detail("the code's start named no folder"))
}

/// What [`code_poll_snippet`] reports. A folder that is gone is an error: nothing is left to
/// read, and whatever ran there is not known.
pub fn parse_code_poll(v: &serde_json::Value) -> Result<crate::backend::CodePoll> {
    if v.get("found").and_then(|found| found.as_bool()) == Some(false) {
        return Err(Error::new(ErrorKind::CodeFailed).detail("its folder on the runtime is gone"));
    }
    let number = |key: &str| v.get(key).and_then(|n| n.as_u64()).unwrap_or(0);
    Ok(crate::backend::CodePoll {
        output: v
            .get("output")
            .and_then(|output| output.as_str())
            .unwrap_or_default()
            .to_owned(),
        offset: number("offset"),
        size: number("size"),
        skipped: number("skipped"),
        running: v.get("running").and_then(|r| r.as_bool()).unwrap_or(false),
        exit_code: v
            .get("exit_code")
            .and_then(|code| code.as_i64())
            .and_then(|code| i32::try_from(code).ok()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_parsing() {
        let hw =
            parse_hardware(&serde_json::json!({"gpu": "NVIDIA A100-SXM4-80GB", "vram_mib": 81920}));
        assert_eq!(hw.vram_mib, Some(81920));
        assert_eq!(
            parse_hardware(&serde_json::json!({"gpu": null, "vram_mib": null})),
            Hardware::default()
        );
    }

    #[test]
    fn code_runs_apart_from_the_kernel_and_is_never_pasted_into_a_snippet() {
        use crate::backend::CodeLanguage;
        let launch = code_launch_snippet(
            CodeLanguage::Python,
            b"print('\"; import os; os.system(\"x\")')",
        );
        assert!(!launch.contains("os.system"), "only base64 is interpolated");
        assert!(launch.contains("start_new_session=True") && launch.contains("code.py"));
        assert!(launch.contains("/exit"), "the exit code is kept in a file");
        assert!(
            launch.contains("_wrap = r'''")
                && launch.contains("\"-I\", \"-S\", \"-c\", _wrap")
                && launch.contains("signal.SIGTERM")
                && launch.contains("os.listdir(\"/proc\")"),
            "wrapper uses isolated raw Python and keeps the group owner alive until children exit"
        );
        assert!(code_launch_snippet(CodeLanguage::Bash, b"ls").contains("code.sh"));
        assert!(code_poll_snippet().contains(ENV_LOG_OFFSET));
        let stop = code_stop_snippet();
        assert!(stop.contains("SIGTERM") && stop.contains("SIGKILL"));
        assert_eq!(code_dir("code-1"), format!("{VM_BASE}/code/code-1"));
    }

    #[test]
    fn code_poll_parsing() {
        let v = serde_json::json!({"found": true, "running": false, "exit_code": 2,
                                   "output": "x\n", "offset": 9, "size": 12, "skipped": 3});
        let p = parse_code_poll(&v).unwrap();
        assert_eq!(
            (p.output.as_str(), p.offset, p.size, p.skipped),
            ("x\n", 9, 12, 3)
        );
        assert!(!p.running);
        assert_eq!(p.exit_code, Some(2));
        let p = parse_code_poll(&serde_json::json!({"found": true, "running": true,
                                                    "exit_code": null}))
        .unwrap();
        assert!(p.running && p.exit_code.is_none());
        let gone = parse_code_poll(&serde_json::json!({"found": false})).unwrap_err();
        assert_eq!(gone.kind, ErrorKind::CodeFailed);
        assert_eq!(
            parse_code_launch(&serde_json::json!({"dir": "/d"})).unwrap(),
            "/d"
        );
        assert!(parse_code_launch(&serde_json::json!({})).is_err());
    }
}
