"""Local numeric telemetry. Never store command arguments or conversation data."""

import asyncio
import logging
import math
import os
import sqlite3
import time
from pathlib import Path

import psutil

log = logging.getLogger(__name__)
MIB = 1024**2


def record(manager, **values):
    try:
        now = time.time()
        rows = [(now, key, value) for key, value in values.items() if value is not None]
        if rows:
            manager.db.execute(
                "INSERT INTO metrics VALUES " + ",".join(["(?,?,?)"] * len(rows)),
                [v for row in rows for v in row],
            )
    except sqlite3.Error as exc:
        log.warning("Metric write failed (%s)", type(exc).__name__)


def gpu_sample(pids):
    """Busiest single process/engine and summed dedicated allocations on Windows."""
    if os.name != "nt":
        return None, None
    import win32pdh as pdh

    query = pdh.OpenQuery()
    try:
        groups = []
        for obj, metric in (("GPU Engine", "Utilization Percentage"),
                            ("GPU Process Memory", "Dedicated Usage")):
            counters = []
            _, instances = pdh.EnumObjectItems(None, None, obj, pdh.PERF_DETAIL_WIZARD)
            for name in set(instances):
                if name.partition("_")[2].partition("_")[0] in pids:
                    path = pdh.MakeCounterPath((None, obj, name, None, -1, metric))
                    counters.append(pdh.AddCounter(query, path))
            groups.append(counters)
        if not any(groups):
            return 0, 0
        pdh.CollectQueryData(query)
        time.sleep(0.25)
        pdh.CollectQueryData(query)

        def read(counter):
            return pdh.GetFormattedCounterValue(counter, pdh.PDH_FMT_DOUBLE)[1]

        return max(map(read, groups[0]), default=0), sum(map(read, groups[1])) / MIB
    finally:
        pdh.CloseQuery(query)


def sample(previous):
    worker = psutil.Process()
    processes = [(worker, "nw")]
    for parent in worker.parents():
        try:
            if not any(Path(arg).name in {"windows_watch.py", "winjob.py", "supervisor.py"}
                       or arg == "nightwire" for arg in parent.cmdline()):
                break
            processes.append((parent, "nw"))
        except psutil.Error:
            break
    for child in worker.children(recursive=True):
        processes.append((child, "child"))
    now = time.monotonic()
    baseline = {}
    result = {}
    for proc, group in processes:
        try:
            with proc.oneshot():
                key = (proc.pid, proc.create_time())
                mem = proc.memory_info()
                cpu = proc.cpu_times()
        except psutil.Error:
            continue
        total = cpu.user + cpu.system
        baseline[key] = (now, total)
        for field, value in (("rss", mem.rss / MIB), ("private", getattr(mem, "private", 0) / MIB)):
            name = group + "_" + field
            result[name] = result.get(name, 0) + value
        if key in previous:
            stamp, old = previous[key]
            if now > stamp:
                name = group + "_cpu"
                result[name] = result.get(name, 0) + 100 * max(0, total - old) / (now - stamp) / (os.cpu_count() or 1)
    host = psutil.virtual_memory()
    result.update(host_used=(host.total - host.available) / MIB, host_total=host.total / MIB)
    try:
        result["gpu"], result["vram"] = gpu_sample({str(pid) for pid, _ in baseline})
    except Exception:
        # Localized or absent Windows performance counters.
        result["gpu"] = result["vram"] = None
    return baseline, result


async def monitor(client):
    await client.maintenance.booted.wait()
    manager = client.manager
    previous = {}
    while True:
        try:
            previous, values = await asyncio.to_thread(sample, previous)
            record(manager, **values)
            manager.db.execute("DELETE FROM metrics WHERE stamp < ?", (time.time() - 86400,))
        except Exception as exc:
            log.warning("Resource sampling failed (%s)", type(exc).__name__)
        lag = 0
        for _ in range(30):
            start = time.monotonic()
            await asyncio.sleep(1)
            lag = max(lag, time.monotonic() - start - 1)
        record(manager, loop=lag)


def summary(client):
    try:
        return _summary(client)
    except sqlite3.Error:
        return "System metrics unavailable."


def _summary(client):
    m = client.manager
    db = m.db
    now = time.time()
    rows = db.execute(
        "SELECT stamp,name,value FROM metrics WHERE stamp>=? ORDER BY stamp DESC LIMIT 20000",
        (now - 3600,),
    )
    series = {}
    latest = {}
    for stamp, name, value in rows:
        series.setdefault(name, []).append(value)
        latest.setdefault(name, stamp)
    lines = [f"**System health** · {len(m.tasks)} active · {m.pending_count()} queued"]
    if "nw_rss" in latest and now - latest["nw_rss"] < 90:
        stamp = latest["nw_rss"]

        def current(key, suffix):
            return f"{series[key][0]:.2f}{suffix}" if latest.get(key) == stamp else "—"

        for prefix, label in (("nw", "Nightwire"), ("child", "Worker children")):
            if latest.get(prefix + "_rss") != stamp:
                continue
            rss = series[prefix + "_rss"]
            line = f"{label} · {rss[0]:.1f} MiB RSS (1h high {max(rss):.1f})"
            if os.name == "nt":
                line += " · " + current(prefix + "_private", " MiB private")
            lines.append(line + " · CPU " + current(prefix + "_cpu", "%"))
        lines.append(f"Host RAM · {series['host_used'][0]/1024:.1f}/{series['host_total'][0]/1024:.1f} GiB")
        if os.name == "nt":
            lines.append("Tree GPU · busiest engine " + current("gpu", "%") + " · " + current("vram", " MiB dedicated"))
    else:
        lines.append("Waiting for a fresh resource sample.")
    if math.isfinite(client.latency):
        lines.append(f"Gateway heartbeat · {client.latency*1000:.0f} ms")
    timings = []
    for key, label in (("intake", "Message intake"), ("ack", "Slash ACK"),
                       ("turn", "Agent turn"), ("delivery", "Final delivery")):
        if key in series:
            data = sorted(series[key])
            n = len(data)
            timings.append(f"{label} {data[(n-1)//2]*1000:.0f}/{data[math.ceil(.95*n)-1]*1000:.0f} ({n})")
    if timings:
        lines.append("**1h p50/p95 ms (count)**\n" + " · ".join(timings))
    if "loop" in series:
        lines.append(f"Loop lag · 1h max {max(series['loop'])*1000:.0f} ms")
    update = db.execute(
        "SELECT value FROM metrics WHERE name='update_ready' AND stamp>=? ORDER BY stamp DESC LIMIT 1",
        (now - 86400,),
    ).fetchone()
    if update:
        lines.append(f"Latest update request → online (24h) · {update[0]:.1f}s")
    return "\n".join(lines)


def online(manager):
    try:
        pending = manager.db.execute(
            "DELETE FROM metrics WHERE name='update_pending' RETURNING value"
        ).fetchall()
        if pending:
            elapsed = time.time() - max(row[0] for row in pending)
            if elapsed >= 0:
                record(manager, update_ready=elapsed)
    except sqlite3.Error as exc:
        log.warning("Update measurement unavailable (%s)", type(exc).__name__)
