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
            if math.isfinite(client.latency):
                values["gateway"] = client.latency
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


def bar(percent):
    if percent is None:
        return "─" * 10
    full = max(0, min(10, round(percent / 10)))
    if percent > 0 and not full:
        return "▏" + "░" * 9
    return "█" * full + "░" * (10 - full)


def duration(seconds):
    if seconds < 1:
        return f"{seconds*1000:.0f}ms"
    if seconds < 60:
        return f"{seconds:.1f}s"
    return f"{seconds/60:.1f}m"


def summary(client, hours=1):
    try:
        return _summary(client, hours)
    except sqlite3.Error:
        return "System metrics unavailable."


def _summary(client, hours):
    m = client.manager
    db = m.db
    now = time.time()
    rows = db.execute(
        "SELECT stamp,name,value FROM metrics WHERE stamp>=? ORDER BY stamp DESC",
        (now - hours * 3600,),
    )
    series = {}
    latest = {}
    for stamp, name, value in rows:
        series.setdefault(name, []).append(value)
        latest.setdefault(name, stamp)
    uptime = int(time.monotonic() - client.maintenance.started)
    status = "🟡" if m.draining or client.reconnecting else "🟢"
    lines = ["```", f"{status} Nightwire · System health",
             f"Uptime    {uptime//86400}d {uptime//3600%24}h {uptime//60%60}m",
             "", "Resources"]
    stamp = latest.get("nw_rss", 0)

    def current(key):
        return series[key][0] if latest.get(key) == stamp else None

    def meter(label, value, total=100, unit="%"):
        text = "—" if value is None else (f"{value:.2f}%" if unit == "%" else f"{value:.1f} {unit}")
        percent = 100 * value / total if value is not None and total else None
        lines.append(f"{label:<10}{bar(percent)}  {text}")

    if now - stamp < 90:
        total = current("host_total")
        meter("CPU", current("nw_cpu"))
        meter("Memory", current("nw_rss"), total, "MiB")
        if os.name == "nt":
            meter("GPU", current("gpu"))
        if current("child_rss") is not None:
            meter("Child CPU", current("child_cpu"))
            meter("Child RAM", current("child_rss"), total, "MiB")
        if total and current("host_used") is not None:
            meter("Host RAM", current("host_used")/1024, total/1024, "GiB")
            lines.append(f"RAM bars scaled to {total/1024:.1f} GiB")
        if current("vram") is not None:
            lines.append(f"VRAM      {current('vram'):.1f} MiB dedicated")
        lines.extend(["", f"Memory · MiB       RSS   Peak {hours}h   Private"])
        for key, name in (("nw", "Nightwire"), ("child", "Children")):
            if key + "_rss" in series:
                rss = current(key + "_rss")
                private = current(key + "_private")
                def amount(value):
                    return "—" if value is None else f"{value:.1f}"
                lines.append(f"{name:<12}{amount(rss):>10}{max(series[key+'_rss']):>10.1f}{amount(private):>10}")
    else:
        lines.append("Waiting for a fresh resource sample.")
    lines.append(f"Agents    {len(m.tasks)} active · {m.pending_count()} queued")
    lines.extend(["", f"{'Latency · '+str(hours)+'h':<18}{'p50':>9}{'p95':>9}{'n':>6}"])
    for key, label in (("gateway", "Discord gateway"), ("intake", "Message intake"),
                       ("ack", "Slash ACK"), ("dispatch", "Agent dispatch"),
                       ("first_text", "First Codex text"), ("steer", "Steering ACK"), ("turn", "Agent turn"),
                       ("delivery", "Final delivery"), ("loop", "Loop lag")):
        data = sorted(series.get(key, ()))
        n = len(data)
        median = duration(data[(n-1)//2]) if n else "—"
        high = duration(data[math.ceil(.95*n)-1]) if n else "—"
        lines.append(f"{label:<18}{median:>9}{high:>9}{n:>6}")
    if math.isfinite(client.latency):
        lines.append(f"Gateway now       {duration(client.latency):>9}")
    if "loop" in series:
        lines.append(f"Loop lag max      {duration(max(series['loop'])):>9}")
    outcomes = dict(db.execute(
        "SELECT outcome,count(*) FROM events JOIN threads ON threads.id=events.tid "
        "WHERE owner=? AND stamp>=? GROUP BY outcome", (str(m.config.owner_id), now - 86400)))
    lines.extend(["", "Reliability · 24h",
                  f"Completed   {outcomes.get('Done', 0):>5}   Failed   {outcomes.get('Failed', 0):>5}",
                  f"Stopped     {outcomes.get('Stopped', 0):>5}",
                  "", "Since startup",
                  f"Recovered   {client.inbox.recovered:>5}   Disconnects {client.disconnects:>4}",
                  f"Expired ACK {client.missed_commands:>5}"])
    update = db.execute(
        "SELECT value FROM metrics WHERE name='update_ready' AND stamp>=? ORDER BY stamp DESC LIMIT 1",
        (now - 86400,),
    ).fetchone()
    if update:
        lines.append(f"Latest update request → online  {update[0]:.1f}s")
    return "\n".join(lines + ["```"])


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
