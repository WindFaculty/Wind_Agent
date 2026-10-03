#!/usr/bin/env python3
"""G8.1 / G8.2 — measure what a single router request costs, and where it goes.

Plan: docs/bench-remediation-plan.md §G8 (line ~738) and §3.9 (line ~294).

WHAT IS TIMED
-------------
Client-observed round trip of ONE HTTP request against a running
`wind-router`, over ONE persistent keep-alive TCP connection, issued strictly
one at a time. No parallel workload, no concurrent writer, no other client.

Deliberately NOT included: TCP connect, process spawn, interpreter start-up.
Those are per-process costs, not per-request costs; adding them would swamp the
signal by orders of magnitude. What remains is "HTTP hop + handler", which is
exactly the "hop HTTP" component the plan asks G8 to separate out.

Every sample is one `conn.request()/resp.read()` pair on a warm connection.
Warmup samples are taken and DISCARDED so the reported percentiles describe
steady state, not the first-touch of a cold SQLite page cache or a cold JIT.

PERCENTILE DEFINITION
---------------------
Nearest-rank on the sorted sample vector: p(q) = v[ceil(q * n) - 1].
No interpolation. Stated here because p90 of a different definition is a
different number and this report is only useful if the definition travels with
it.

THE FOUR ENDPOINTS (G8.1)
--------------------------
  /health/live                 0 DB queries  (http.rs:452 — returns StatusCode::OK)
  /v1/meta                     0 DB queries  (http.rs:479)
  /health/ready                1 DB query   (http.rs:459 -> active_count ->
                               persistence.rs:200 count_non_terminal, one COUNT)
  /v1/model-requests/{id}      4 DB queries (http.rs:305 -> state.rs:572 status
                               -> persistence.rs:190 get_request, then
                               state.rs:751 attempts_for, :755 last_seq,
                               :757 policy_revision — four separate
                               RequestStore::lock() acquisitions, one each)

WHY THE ROWS ARE SEEDED DIRECTLY
--------------------------------
`POST /v1/model-requests` rejects a payload whose `payload_hash` does not match
`CreateRequest::canonical_hash` (state.rs:192), and that digest is a SHA-256
over the exact serde_json byte layout of CreateRequest's nested types
(protocol.rs:200-225). Reproducing it in Python would be a second, unverifiable
implementation of the wire format. The rows are therefore inserted with the
stdlib `sqlite3` module instead, which keeps the store under test byte-for-byte
the store the router would have written, and makes the row count an explicit,
reproducible knob.

`attempts_json` is left NULL on purpose: `attempts_for` short-circuits on a
non-NULL `attempts_json` (state.rs:762) and would skip its DB query, turning the
four-query endpoint into a three-query one.

USAGE
-----
  python router_latency.py endpoints --db <path> --rows N --samples N --out f.json
  python router_latency.py ready-sweep --samples N --out f.json
  python router_latency.py disk-contrast --rows N --samples N --out f.json

Stdlib only. No network beyond 127.0.0.1. No credentials, no provider calls.
"""

from __future__ import annotations

import argparse
import http.client
import json
import math
import os
import socket
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# --- schema facts quoted from the source, not invented ------------------------
# persistence/schema.rs REQUEST_SCHEMA, terminal vocabulary from
# protocol.rs:133 TERMINAL_STATES_SQL. A seeded row must be terminal so the
# router's recovery sweep does not try to resume it.
TERMINAL_STATES = ("Succeeded", "Failed", "Cancelled", "Expired")
STATE_LIST_SQL = "(" + ",".join("'%s'" % s for s in TERMINAL_STATES) + ")"
TS = "2026-09-27T00:00:00.000Z"

ROUTER_BIN = Path("target/debug/wind-router.exe")


# ---------------------------------------------------------------- statistics


def percentile(sorted_vals, q):
    """Nearest-rank percentile. p(q) = v[ceil(q*n) - 1]. No interpolation."""
    if not sorted_vals:
        return None
    rank = max(1, math.ceil(q * len(sorted_vals)))
    return sorted_vals[min(rank, len(sorted_vals)) - 1]


def summarize(samples_us, warmup):
    s = sorted(samples_us)
    return {
        "n_samples": len(s),
        "n_warmup_discarded": warmup,
        "min_us": round(s[0], 1),
        "p50_us": round(percentile(s, 0.50), 1),
        "p90_us": round(percentile(s, 0.90), 1),
        "p99_us": round(percentile(s, 0.99), 1),
        "max_us": round(s[-1], 1),
        "mean_us": round(statistics.fmean(s), 1),
        "stdev_us": round(statistics.pstdev(s), 1) if len(s) > 1 else 0.0,
    }


# ------------------------------------------------------------------ seeding


def seed_db(db_path: Path, rows: int):
    """Insert `rows` terminal requests; row 0 is the probe used by G8.1.

    `probe_id` gets attempts, events and a policy row so the four-query
    endpoint walks the same branches a real request would.
    """
    if db_path.exists():
        db_path.unlink()
    for suffix in ("-wal", "-shm", ".writer.lock"):
        side = Path(str(db_path) + suffix)
        if side.exists():
            side.unlink()
    db_path.parent.mkdir(parents=True, exist_ok=True)

    conn = sqlite3.connect(str(db_path))
    conn.execute("PRAGMA journal_mode = WAL")
    conn.execute("PRAGMA synchronous = NORMAL")
    conn.executescript(
        """
        CREATE TABLE IF NOT EXISTS router_requests (
            request_id           TEXT PRIMARY KEY,
            idempotency_key      TEXT NOT NULL,
            payload_hash         TEXT NOT NULL,
            payload_json         TEXT NOT NULL,
            state                TEXT NOT NULL,
            created_at_utc       TEXT NOT NULL,
            updated_at_utc       TEXT NOT NULL,
            deadline_utc         TEXT NOT NULL,
            next_eligible_at_utc TEXT,
            committed            INTEGER NOT NULL DEFAULT 0,
            attempts_count       INTEGER NOT NULL DEFAULT 0,
            owner_generation     INTEGER NOT NULL DEFAULT 1,
            final_response_json  TEXT,
            error_json           TEXT,
            commitment_reason    TEXT,
            instance_id          TEXT,
            attempts_json        TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_router_requests_state
            ON router_requests(state, request_id);
        CREATE TABLE IF NOT EXISTS router_attempts (
            attempt_id       TEXT PRIMARY KEY,
            request_id       TEXT NOT NULL REFERENCES router_requests(request_id),
            attempt_number   INTEGER NOT NULL,
            generation       INTEGER NOT NULL,
            provider_id      TEXT NOT NULL,
            model_id         TEXT NOT NULL,
            credential_ref   TEXT NOT NULL,
            started_at_utc   TEXT NOT NULL,
            finished_at_utc  TEXT,
            outcome          TEXT NOT NULL,
            error_kind       TEXT,
            usage_json       TEXT
        );
        CREATE TABLE IF NOT EXISTS router_events (
            request_id     TEXT NOT NULL REFERENCES router_requests(request_id),
            seq            INTEGER NOT NULL,
            event_type     TEXT NOT NULL,
            event_json     TEXT NOT NULL,
            created_at_utc TEXT NOT NULL,
            PRIMARY KEY (request_id, seq)
        );
        CREATE TABLE IF NOT EXISTS router_request_policy (
            request_id       TEXT PRIMARY KEY,
            policy_revision  INTEGER NOT NULL,
            pinned_at_utc    TEXT NOT NULL
        );
        """
    )

    # `final_response_json` stays NULL: status_of() parses it into a
    # wind_model::domain::ModelResponse, whose required fields (finish_reason,
    # provider, commitment, started_at, finished_at) are Rust enums and a
    # Timestamp newtype. Hand-writing that JSON here would be a second,
    # unverifiable copy of the wire format, and a mismatch surfaces as a 500.
    # NULL parses cleanly (`None` arm, state.rs:737) and costs zero DB queries,
    # so the four-query path is unaffected.
    #
    # `commitment_reason` must be one of the two CommitmentReason variants
    # (wind-model/src/domain/response.rs:207).
    payload = json.dumps({"model_id": "scripted/main", "messages": ["m" * 512]})

    probe_id = "g8-probe-request"
    requests = []
    for i in range(rows):
        rid = probe_id if i == 0 else "g8-seed-%07d" % i
        requests.append(
            (
                rid,
                "idem-" + rid,
                "0" * 64,
                payload,
                "Succeeded",
                TS,
                TS,
                TS,
                None,
                1,
                1,
                1,
                None,   # final_response_json
                None,   # error_json
                "UserVisibleContent",
                "scripted-main",
                None,   # attempts_json NULL on purpose -> the 4th query is issued
            )
        )
    conn.executemany(
        "INSERT INTO router_requests (request_id, idempotency_key, payload_hash, "
        "payload_json, state, created_at_utc, updated_at_utc, deadline_utc, "
        "next_eligible_at_utc, committed, attempts_count, owner_generation, "
        "final_response_json, error_json, commitment_reason, instance_id, attempts_json) "
        "VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        requests,
    )
    conn.execute(
        "INSERT INTO router_attempts (attempt_id, request_id, attempt_number, generation, "
        "provider_id, model_id, credential_ref, started_at_utc, finished_at_utc, outcome, "
        "error_kind, usage_json) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
        ("g8-attempt-1", probe_id, 1, 1, "scripted", "scripted/main", "none",
         TS, TS, "Completed", None, json.dumps({"output_tokens": 1500})),
    )
    conn.executemany(
        "INSERT INTO router_events (request_id, seq, event_type, event_json, created_at_utc) "
        "VALUES (?,?,?,?,?)",
        [(probe_id, s, "text_delta", json.dumps({"t": "x" * 64}), TS)
         for s in range(1, 25)],
    )
    conn.execute(
        "INSERT INTO router_request_policy (request_id, policy_revision, pinned_at_utc) "
        "VALUES (?,?,?)",
        (probe_id, 1, TS),
    )
    conn.commit()
    conn.close()
    return probe_id


# -------------------------------------------------------------- router proc


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Router:
    """A wind-router process bound to loopback, with its stderr captured."""

    def __init__(self, db_spec: str, workdir: Path, rust_log: str | None = None):
        self.port = free_port()
        self.workdir = workdir
        self.stderr_path = workdir / ("router-stderr-%d.log" % self.port)
        self._err = open(self.stderr_path, "wb")
        env = dict(os.environ)
        env["WIND_ROUTER_ADDR"] = "127.0.0.1:%d" % self.port
        # The child runs with cwd=workdir, so a relative path here would resolve
        # against workdir and silently open a *different* database than the one
        # that was seeded. Force absolute (except the in-memory spec, which is
        # not a path).
        env["WIND_ROUTER_DB"] = (db_spec if db_spec == ":memory:"
                                 else str(Path(db_spec).resolve()))
        env.pop("WIND_ROUTER_CONFIG", None)  # scripted backend: no provider, no key
        env.pop("WIND_ROUTER_TOKEN", None)
        if rust_log is None:
            env.pop("RUST_LOG", None)
        else:
            env["RUST_LOG"] = rust_log
        self.env = env
        self.proc = subprocess.Popen(
            [str(ROUTER_BIN)], env=env, cwd=str(workdir),
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=self._err,
        )

    def wait_healthy(self, timeout=20.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(
                    "router exited rc=%s; stderr:\n%s"
                    % (self.proc.returncode, self.stderr_tail())
                )
            try:
                conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=2)
                conn.request("GET", "/health/ready")
                if conn.getresponse().status == 200:
                    conn.close()
                    return
                conn.close()
            except OSError:
                pass
            time.sleep(0.02)
        raise RuntimeError("router never became healthy; stderr:\n%s" % self.stderr_tail())

    def stderr_tail(self, n=2000):
        try:
            return self.stderr_path.read_text("utf-8", errors="replace")[-n:]
        except OSError:
            return "<none>"

    def stderr_bytes(self):
        try:
            return self.stderr_path.stat().st_size
        except OSError:
            return -1

    def close(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
        self._err.close()


# ------------------------------------------------------------------ measuring


def measure_on_one_connection(port, method, path, samples, warmup, expect_status,
                              body=None, headers=None):
    """Time `samples` requests on a SINGLE persistent connection, one at a time.

    A fresh connection per sample would fold a TCP handshake into every data
    point; on loopback that handshake is a large fraction of a sub-millisecond
    handler and would make the numbers a measurement of the connect path.
    """
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    conn.connect()
    try:
        for _ in range(warmup):
            conn.request(method, path, body=body, headers=headers or {})
            r = conn.getresponse()
            r.read()
            if r.status != expect_status:
                raise RuntimeError(
                    "warmup %s %s -> %d (expected %d)" % (method, path, r.status, expect_status)
                )
        out = []
        statuses = set()
        sizes = set()
        for _ in range(samples):
            t0 = time.perf_counter_ns()
            conn.request(method, path, body=body, headers=headers or {})
            resp = conn.getresponse()
            payload = resp.read()
            t1 = time.perf_counter_ns()
            statuses.add(resp.status)
            sizes.add(len(payload))
            out.append((t1 - t0) / 1000.0)
        if statuses != {expect_status}:
            raise RuntimeError("%s %s returned %s, expected only %d"
                               % (method, path, sorted(statuses), expect_status))
        return out, sorted(sizes)[0]
    finally:
        conn.close()


ENDPOINTS = [
    ("GET", "/health/live", 0, "0 DB queries (http.rs:452)"),
    ("GET", "/v1/meta", 0, "0 DB queries (http.rs:479)"),
    ("GET", "/health/ready", 1, "1 COUNT (http.rs:459 -> persistence.rs:200)"),
    ("GET", "/v1/model-requests/{id}", 4,
     "4 queries (state.rs:572/751/755/757, four separate lock() calls)"),
]


# ------------------------------------------------------------- subcommands


def cmd_endpoints(args):
    """G8.1 — all four endpoints against one file-backed router."""
    workdir = Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    db = workdir / "g8-endpoints.db"
    probe_id = seed_db(db, args.rows)

    # Primary arm is the production default: no RUST_LOG, so no subscriber and
    # no stderr writes. The secondary arm turns the G8.0 subscriber on, which
    # is the only way to tell whether enabling logs perturbs what is measured.
    rust_log = None if args.rust_log in (None, "none", "") else args.rust_log
    router = Router(str(db), workdir, rust_log=rust_log)
    result = {"command": "endpoints", "db": str(db), "rows": args.rows,
              "rust_log": rust_log or "<unset>",
              "samples": args.samples, "warmup": args.warmup,
              "percentile_definition": "nearest-rank: p(q)=v[ceil(q*n)-1], no interpolation"}
    try:
        router.wait_healthy()
        result["stderr_bytes_with_rust_log"] = router.stderr_bytes()
        result["endpoints"] = {}
        for method, tmpl, nqueries, note in ENDPOINTS:
            path = tmpl.replace("{id}", probe_id)
            samples, nbytes = measure_on_one_connection(
                router.port, method, path, args.samples, args.warmup, 200)
            entry = summarize(samples, args.warmup)
            entry["path"] = path
            entry["db_queries_per_request"] = nqueries
            entry["response_bytes"] = nbytes
            entry["note"] = note
            result["endpoints"][tmpl] = entry
            print("%-30s n=%d p50=%8.1f us  p90=%8.1f us  p99=%8.1f us  max=%9.1f us"
                  % (tmpl, entry["n_samples"], entry["p50_us"], entry["p90_us"],
                     entry["p99_us"], entry["max_us"]))
    finally:
        router.close()

    if args.out:
        Path(args.out).write_text(json.dumps(result, indent=2), encoding="utf-8")
        print("wrote", args.out)
    return result


def cmd_ready_sweep(args):
    """How /health/ready's single COUNT scales with the terminal-row count.

    `count_non_terminal` filters on `state NOT IN (...)`, which the schema.rs H1
    comment says cannot be answered by index seeks — SQLite reports a covering
    index SCAN. So the one query is O(terminal rows), and the plan's "1 COUNT"
    is only cheap while the store is small.
    """
    workdir = Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    result = {"command": "ready-sweep", "samples": args.samples,
              "warmup": args.warmup, "points": []}
    print("%10s  %10s  %10s  %10s" % ("rows", "p50_us", "p90_us", "p99_us"))
    for rows in args.rows_list:
        db = workdir / ("g8-sweep-%d.db" % rows)
        seed_db(db, rows)
        router = Router(str(db), workdir)
        try:
            router.wait_healthy()
            samples, _ = measure_on_one_connection(
                router.port, "GET", "/health/ready", args.samples, args.warmup, 200)
            st = summarize(samples, args.warmup)
            st["rows"] = rows
            result["points"].append(st)
            print("%10d  %10.1f  %10.1f  %10.1f"
                  % (rows, st["p50_us"], st["p90_us"], st["p99_us"]))
        finally:
            router.close()
        for suffix in ("", "-wal", "-shm", ".writer.lock"):
            p = Path(str(db) + suffix)
            if p.exists():
                p.unlink()
    if args.out:
        Path(args.out).write_text(json.dumps(result, indent=2), encoding="utf-8")
        print("wrote", args.out)
    return result


# --- G8.2: the disk question, decided without the router in the way ----------


def _four_queries(conn, request_id):
    """The exact statement sequence persistence.rs runs for status_of().

    1. persistence.rs:192  SELECT <REQUEST_COLUMNS> ... WHERE request_id = ?1
    2. persistence.rs:836 SELECT ... FROM router_attempts WHERE request_id = ?1
    3. persistence.rs:384 SELECT COALESCE(MAX(seq),0) FROM router_events ...
    4. persistence.rs:182 SELECT policy_revision FROM router_request_policy ...
    """
    conn.execute(
        "SELECT request_id, idempotency_key, payload_hash, payload_json, state, "
        "created_at_utc, updated_at_utc, deadline_utc, next_eligible_at_utc, committed, "
        "attempts_count, owner_generation, final_response_json, error_json, "
        "commitment_reason, instance_id, attempts_json FROM router_requests "
        "WHERE request_id = ?1", (request_id,)).fetchone()
    conn.execute(
        "SELECT attempt_id, attempt_number, generation, provider_id, model_id, "
        "started_at_utc, finished_at_utc, outcome, error_kind, usage_json "
        "FROM router_attempts WHERE request_id = ?1 ORDER BY attempt_number ASC",
        (request_id,)).fetchall()
    conn.execute(
        "SELECT COALESCE(MAX(seq), 0) FROM router_events WHERE request_id = ?1",
        (request_id,)).fetchone()
    conn.execute(
        "SELECT policy_revision FROM router_request_policy WHERE request_id = ?1",
        (request_id,)).fetchone()


def _count_non_terminal(conn):
    """persistence.rs:204 — the one query behind /health/ready."""
    return conn.execute(
        "SELECT COUNT(*) FROM router_requests WHERE state NOT IN " + STATE_LIST_SQL
    ).fetchone()[0]


def cmd_disk_contrast(args):
    """G8.2 — the same SQL, file-backed vs purely in-memory, same row count.

    A tmpfs arm is not reachable on stock Windows 11 (no tmpfs filesystem
    exists; a RAM disk needs a third-party driver). The in-memory arm is the
    stronger form of the same contrast: it removes the filesystem from the path
    entirely rather than moving it to RAM, so "does the file live on a platter
    or in RAM" is answered with a lower bound on what the filesystem could
    possibly be costing.

    Both arms run the identical statement sequence against the identical data,
    with the router process absent, so the number is the database's cost and not
    an HTTP or tokio cost.
    """
    workdir = Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    file_db = workdir / "g8-disk.db"
    seed_db(file_db, args.rows)
    probe_id = "g8-probe-request"

    result = {"command": "disk-contrast", "rows": args.rows, "samples": args.samples,
              "warmup": args.warmup, "arms": {}}

    for label, target in (("file_ntfs", str(file_db)), ("memory_ram", ":memory:")):
        conn = sqlite3.connect(target, isolation_level=None)
        if label == "file_ntfs":
            # Same pragmas persistence.rs:94-95 sets on every open.
            conn.execute("PRAGMA journal_mode = WAL")
            conn.execute("PRAGMA synchronous = NORMAL")
        if label == "memory_ram":
            # `:memory:` starts empty, so mirror the file store into it: both
            # arms must hold the same data, not merely the same row count.
            _copy_into_memory(conn, file_db, probe_id)
        for _ in range(args.warmup):
            _four_queries(conn, probe_id)
            _count_non_terminal(conn)
        q_samples, c_samples = [], []
        for _ in range(args.samples):
            t0 = time.perf_counter_ns()
            _four_queries(conn, probe_id)
            t1 = time.perf_counter_ns()
            q_samples.append((t1 - t0) / 1000.0)
            t0 = time.perf_counter_ns()
            _count_non_terminal(conn)
            t1 = time.perf_counter_ns()
            c_samples.append((t1 - t0) / 1000.0)
        n_rows = conn.execute("SELECT COUNT(*) FROM router_requests").fetchone()[0]
        result["arms"][label] = {
            "rows_in_db": n_rows,
            "four_queries": summarize(q_samples, args.warmup),
            "count_non_terminal": summarize(c_samples, args.warmup),
        }
        a = result["arms"][label]
        print("%-12s rows=%-7d 4q: p50=%8.1f p90=%8.1f us | COUNT: p50=%8.1f p90=%8.1f us"
              % (label, n_rows, a["four_queries"]["p50_us"], a["four_queries"]["p90_us"],
                 a["count_non_terminal"]["p50_us"], a["count_non_terminal"]["p90_us"]))
        conn.close()

    f = result["arms"]["file_ntfs"]
    m = result["arms"]["memory_ram"]
    result["delta_p50_us"] = {
        "four_queries": round(f["four_queries"]["p50_us"] - m["four_queries"]["p50_us"], 1),
        "count_non_terminal": round(
            f["count_non_terminal"]["p50_us"] - m["count_non_terminal"]["p50_us"], 1),
    }
    print("delta (file - memory) p50:",
          json.dumps(result["delta_p50_us"]))
    if args.out:
        Path(args.out).write_text(json.dumps(result, indent=2), encoding="utf-8")
        print("wrote", args.out)
    return result


def _copy_into_memory(dest, file_db, probe_id):
    """Mirror the file store into a fresh :memory: database."""
    src = sqlite3.connect(str(file_db))
    dest.executescript(src.execute(
        "SELECT group_concat(sql, ';\n') FROM sqlite_master WHERE sql IS NOT NULL"
    ).fetchone()[0])
    for table in ("router_requests", "router_attempts", "router_events",
                  "router_request_policy"):
        rows = src.execute("SELECT * FROM " + table).fetchall()
        if rows:
            marks = ",".join("?" * len(rows[0]))
            dest.executemany("INSERT INTO %s VALUES (%s)" % (table, marks), rows)
    src.commit()
    src.close()


# --- the write path, which is where the 2,5 s actually has to live -----------


def _append_event(conn, request_id, generation, event_json, now):
    """persistence.rs:329-377 `append_event` — BEGIN, 3 SELECT, INSERT, COMMIT.

    rusqlite's `Connection::transaction()` opens with BEGIN DEFERRED, and the
    store holds `self.lock()` across the whole block, so this is one mutex
    acquisition and one transaction per streamed event.
    """
    conn.execute("BEGIN")
    row = conn.execute(
        "SELECT owner_generation FROM router_requests WHERE request_id = ?1",
        (request_id,)).fetchone()
    if row is None:
        conn.execute("ROLLBACK")
        return None
    if int(row[0]) != generation:
        conn.execute("ROLLBACK")
        return None
    terminal = conn.execute(
        "SELECT state IN " + STATE_LIST_SQL + " FROM router_requests WHERE request_id = ?1",
        (request_id,)).fetchone()[0]
    if terminal:
        conn.execute("ROLLBACK")
        return None
    seq = conn.execute(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM router_events WHERE request_id = ?1",
        (request_id,)).fetchone()[0]
    conn.execute(
        "INSERT INTO router_events (request_id, seq, event_type, event_json, created_at_utc) "
        "VALUES (?,?,?,?,?)", (request_id, seq, "text_delta", event_json, now))
    conn.execute("COMMIT")
    return seq


def _insert_request_bounded(conn, new_id, now, max_active):
    """persistence.rs:121-159 `insert_request_bounded`.

    The COUNT is not an incidental read here: it runs INSIDE
    `BEGIN IMMEDIATE`, so every admitted request takes SQLite's write lock and
    then scans the whole `state` covering index. Every other writer in the
    process — including the per-event append at persistence.rs:329 — blocks
    behind it for the length of the scan.
    """
    conn.execute("BEGIN IMMEDIATE")
    if max_active is not None:
        count = conn.execute(
            "SELECT COUNT(*) FROM router_requests WHERE state NOT IN " + STATE_LIST_SQL
        ).fetchone()[0]
        if count >= max_active:
            conn.execute("ROLLBACK")
            return False
    conn.execute(
        "INSERT INTO router_requests (request_id, idempotency_key, payload_hash, "
        "payload_json, state, created_at_utc, updated_at_utc, deadline_utc, "
        "next_eligible_at_utc, committed, attempts_count, owner_generation, "
        "final_response_json, error_json, commitment_reason, instance_id, attempts_json) "
        "VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (new_id, "idem-" + new_id, "0" * 64, "{}", "Queued", now, now, now,
         None, 0, 0, 1, None, None, None, None, None))
    conn.execute("COMMIT")
    return True


def cmd_submit_cost(args):
    """Cost of admitting one request, at several store sizes.

    max_active is passed as the production ceiling the registry uses, so the
    COUNT is always executed rather than short-circuited.
    """
    workdir = Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    result = {"command": "submit-cost", "samples": args.samples,
              "warmup": args.warmup, "max_active": args.max_active, "points": []}
    print("%10s  %10s  %10s  %10s  %10s" % ("rows", "p50_us", "p90_us", "p99_us", "admitted"))
    for rows in args.rows_list:
        db = workdir / ("g8-submit-%d.db" % rows)
        seed_db(db, rows)
        conn = sqlite3.connect(str(db), isolation_level=None)
        conn.execute("PRAGMA journal_mode = WAL")
        conn.execute("PRAGMA synchronous = NORMAL")
        n = 0
        for _ in range(args.warmup):
            _insert_request_bounded(conn, "warm-%d" % n, TS, args.max_active)
            n += 1
        samples, admitted = [], 0
        for _ in range(args.samples):
            t0 = time.perf_counter_ns()
            ok = _insert_request_bounded(conn, "m-%d" % n, TS, args.max_active)
            t1 = time.perf_counter_ns()
            samples.append((t1 - t0) / 1000.0)
            admitted += 1 if ok else 0
            n += 1
        st = summarize(samples, args.warmup)
        st["rows"] = rows
        st["admitted"] = admitted
        result["points"].append(st)
        print("%10d  %10.1f  %10.1f  %10.1f  %10d"
              % (rows, st["p50_us"], st["p90_us"], st["p99_us"], admitted))
        conn.close()
        for suffix in ("", "-wal", "-shm", ".writer.lock"):
            p = Path(str(db) + suffix)
            if p.exists():
                p.unlink()
    if args.out:
        Path(args.out).write_text(json.dumps(result, indent=2), encoding="utf-8")
        print("wrote", args.out)
    return result


def cmd_write_cost(args):
    """Per-event commit cost on the write path, file vs in-memory.

    G8.1 and G8.2 as written only ever touch reads: /health/live, /v1/meta and
    /health/ready are one COUNT, and /v1/model-requests/{id} is four point
    lookups. None of them opens a transaction. The 2,5 s being explained is a
    request's worth of streamed events, each of which is a separate transaction
    (persistence.rs:329-377), so the number that decides the question is the
    per-event commit cost — measured here with the router absent, so it is the
    database's cost and not an HTTP or tokio cost.
    """
    workdir = Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    file_db = workdir / "g8-write.db"
    seed_db(file_db, 1)
    probe_id = "g8-probe-request"
    body = json.dumps({"t": "x" * args.event_bytes})

    result = {"command": "write-cost", "event_json_bytes": args.event_bytes,
              "samples": args.samples, "warmup": args.warmup, "arms": {}}
    for label, target in (("file_ntfs", str(file_db)), ("memory_ram", ":memory:")):
        conn = sqlite3.connect(target, isolation_level=None)
        if label == "file_ntfs":
            conn.execute("PRAGMA journal_mode = WAL")
            conn.execute("PRAGMA synchronous = NORMAL")
        else:
            _copy_into_memory(conn, file_db, probe_id)
            conn.execute("DELETE FROM router_events")
        for _ in range(args.warmup):
            _append_event(conn, probe_id, 1, body, TS)
        conn.execute("DELETE FROM router_events")
        samples = []
        for _ in range(args.samples):
            t0 = time.perf_counter_ns()
            _append_event(conn, probe_id, 1, body, TS)
            t1 = time.perf_counter_ns()
            samples.append((t1 - t0) / 1000.0)
        st = summarize(samples, args.warmup)
        result["arms"][label] = st
        print("%-12s append_event: p50=%8.1f p90=%8.1f p99=%8.1f max=%9.1f us"
              % (label, st["p50_us"], st["p90_us"], st["p99_us"], st["max_us"]))
        conn.close()

    f = result["arms"]["file_ntfs"]["p50_us"]
    m = result["arms"]["memory_ram"]["p50_us"]
    result["delta_p50_us"] = round(f - m, 1)
    print("delta (file - memory) p50: %.1f us" % result["delta_p50_us"])
    for n in (100, 1000, 2500, 5000):
        result.setdefault("projection", {})[str(n)] = round(f * n / 1000.0, 2)
        print("  %5d events -> %8.1f ms of pure commit time" % (n, f * n / 1000.0))
    if args.out:
        Path(args.out).write_text(json.dumps(result, indent=2), encoding="utf-8")
        print("wrote", args.out)
    return result


# ---------------------------------------------------------------------- main


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--workdir", default="benchmark_runs/harness/g8-work")
    sub = ap.add_subparsers(dest="cmd", required=True)

    def common(p, samples, warmup):
        p.add_argument("--samples", type=int, default=samples)
        p.add_argument("--warmup", type=int, default=warmup)
        p.add_argument("--out", default=None)

    p = sub.add_parser("endpoints")
    common(p, 3000, 200)
    p.add_argument("--db", default=None)
    p.add_argument("--rows", type=int, default=1000)
    p.add_argument("--rust-log", default="none",
                   help="'none' (default) = production default, subscriber off; "
                        "or an EnvFilter string such as wind_router=info")
    p.set_defaults(func=cmd_endpoints)

    p = sub.add_parser("ready-sweep")
    common(p, 1000, 100)
    p.add_argument("--rows-list", type=int, nargs="+",
                   default=[0, 100, 1000, 10000, 50000])
    p.set_defaults(func=cmd_ready_sweep)

    p = sub.add_parser("disk-contrast")
    common(p, 3000, 200)
    p.add_argument("--rows", type=int, default=1000)
    p.set_defaults(func=cmd_disk_contrast)

    p = sub.add_parser("write-cost")
    common(p, 2000, 200)
    p.add_argument("--event-bytes", type=int, default=256,
                   help="size of one event_json payload, to model a text delta")
    p.set_defaults(func=cmd_write_cost)

    p = sub.add_parser("submit-cost")
    common(p, 400, 50)
    p.add_argument("--rows-list", type=int, nargs="+",
                   default=[0, 1000, 10000, 50000])
    p.add_argument("--max-active", type=int, default=1000)
    p.set_defaults(func=cmd_submit_cost)

    args = ap.parse_args()
    if not ROUTER_BIN.exists():
        sys.exit("router binary not found at %s (run: cargo build -p wind-router)"
                 % ROUTER_BIN)
    args.func(args)


if __name__ == "__main__":
    main()
