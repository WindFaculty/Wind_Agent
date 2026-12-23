"""Run one model-written program in a Windows Job Object with time, memory and output limits.

This limits resources and kills the whole process tree; it does not block file or network access.
The child gets a minimal environment (no secrets) and an empty working directory.
"""
from __future__ import annotations

import ctypes
import ctypes.wintypes as w
import os
import subprocess
import threading

MEMORY_LIMIT = 1 << 30
# The largest legal answer seen (lcb-dev abc382_d) is 11 MB with Windows line ends.
OUTPUT_LIMIT = 64 * 1024 * 1024
MAX_PROCESSES = 32

CREATE_SUSPENDED = 0x00000004
CREATE_NO_WINDOW = 0x08000000
LIMIT_ACTIVE_PROCESS = 0x00000008
LIMIT_JOB_MEMORY = 0x00000200
LIMIT_DIE_ON_UNHANDLED_EXCEPTION = 0x00000400
LIMIT_KILL_ON_JOB_CLOSE = 0x00002000


class _BASIC(ctypes.Structure):
    _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", w.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", w.DWORD),
                ("Affinity", ctypes.c_size_t), ("PriorityClass", w.DWORD), ("SchedulingClass", w.DWORD)]


class _EXTENDED(ctypes.Structure):
    _fields_ = [("BasicLimitInformation", _BASIC), ("IoInfo", ctypes.c_uint64 * 6),
                ("ProcessMemoryLimit", ctypes.c_size_t), ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t), ("PeakJobMemoryUsed", ctypes.c_size_t)]


_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.CreateJobObjectW.restype = w.HANDLE
_k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, w.LPCWSTR]
_k32.SetInformationJobObject.argtypes = [w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD]
_k32.AssignProcessToJobObject.argtypes = [w.HANDLE, w.HANDLE]
_k32.TerminateJobObject.argtypes = [w.HANDLE, w.UINT]
_k32.CloseHandle.argtypes = [w.HANDLE]
_ntdll = ctypes.WinDLL("ntdll")
_ntdll.NtResumeProcess.argtypes = [w.HANDLE]


def _new_job():
    job = _k32.CreateJobObjectW(None, None)
    if not job:
        raise ctypes.WinError(ctypes.get_last_error())
    info = _EXTENDED()
    info.BasicLimitInformation.LimitFlags = (LIMIT_ACTIVE_PROCESS | LIMIT_JOB_MEMORY | LIMIT_KILL_ON_JOB_CLOSE
                                             | LIMIT_DIE_ON_UNHANDLED_EXCEPTION)
    info.BasicLimitInformation.ActiveProcessLimit = MAX_PROCESSES
    info.JobMemoryLimit = MEMORY_LIMIT
    if not _k32.SetInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info)):
        raise ctypes.WinError(ctypes.get_last_error())
    return job


def run(argv: list[str], cwd: str, stdin: bytes, timeout: float) -> dict:
    """Returns {"end": "exit"|"timeout"|"output_limit", "code", "stdout", "stderr"}."""
    env = {k: os.environ[k] for k in ("SystemRoot", "windir", "SystemDrive") if k in os.environ}
    env.update(TEMP=cwd, TMP=cwd, OMP_NUM_THREADS="1", OPENBLAS_NUM_THREADS="1")
    job = _new_job()
    proc = None
    end = ["exit"]
    try:
        proc = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, creationflags=CREATE_SUSPENDED | CREATE_NO_WINDOW)
        handle = int(proc._handle)
        if not _k32.AssignProcessToJobObject(job, handle):
            raise ctypes.WinError(ctypes.get_last_error())
        out, err = bytearray(), bytearray()

        def feed():
            try:
                proc.stdin.write(stdin)
                proc.stdin.close()
            except OSError:
                pass

        def drain(pipe, buf, limit, kill):
            while chunk := pipe.read1(65536):
                if len(buf) + len(chunk) > limit:
                    if kill:
                        end[0] = "output_limit"
                        _k32.TerminateJobObject(job, 1)
                        return
                    continue
                buf.extend(chunk)

        threads = [threading.Thread(target=feed, daemon=True),
                   threading.Thread(target=drain, args=(proc.stdout, out, OUTPUT_LIMIT, True), daemon=True),
                   threading.Thread(target=drain, args=(proc.stderr, err, 1 << 16, False), daemon=True)]
        _ntdll.NtResumeProcess(handle)
        for t in threads:
            t.start()
        try:
            proc.wait(timeout)
        except subprocess.TimeoutExpired:
            end[0] = "timeout"
        _k32.TerminateJobObject(job, 1)  # also kills anything the program left behind
        proc.wait(10)
        for t in threads:
            t.join(10)
        return {"end": end[0], "code": proc.returncode, "stdout": bytes(out), "stderr": bytes(err)}
    finally:
        _k32.CloseHandle(job)  # kill-on-close
        if proc is not None:
            if proc.poll() is None:
                proc.kill()
            for pipe in (proc.stdin, proc.stdout, proc.stderr):
                try:
                    pipe.close()
                except OSError:
                    pass
