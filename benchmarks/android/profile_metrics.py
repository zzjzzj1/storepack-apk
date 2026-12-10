"""Measure decoder CPU occupancy from Perfetto scheduler slices and read its kernel peak RSS."""
import argparse
import csv
import gzip
import io
import json
import re
import subprocess
from bisect import bisect_right
from collections import defaultdict
from pathlib import Path
from statistics import median

WINDOW_NS = 20_000_000


def require(ok, message):
    if not ok:
        raise ValueError(message)


def query(tool, trace, sql):
    cmd = [str(tool), "-Q", sql, str(trace)]
    result = subprocess.run(cmd, check=True, capture_output=True, text=True)
    return list(csv.DictReader(io.StringIO(result.stdout)))


def parse_log(path):
    rows = []
    thermal = []
    row = None
    lines = path.read_text().splitlines()
    require(lines[0].startswith("environment arch=aarch64 ") and lines[-1] == "complete", f"Incomplete {path}")
    for line in lines[1:-1]:
        if line.startswith("state "):
            m = re.fullmatch(r"state round=(\w+)\s+temperature:\s*(\d+)\s+Thermal Status:\s*(\d+)", line)
            require(m, line)
            thermal.append(dict(when=m[1], battery_c=int(m[2]) / 10, thermal_status=int(m[3])))
        elif line.startswith("trial "):
            require(row is None, line)
            _, round_number, cache, codec, threads = line.split()
            row = dict(round=int(round_number), cache=cache, codec=codec, threads=int(threads))
        elif line.startswith("{"):
            event = json.loads(line)
            if event["kind"] == "cache":
                require(event["cache"] == row["cache"], line)
                row.update(resident_pages=event["resident_pages"], total_pages=event["total_pages"])
            else:
                require(event["kind"] == "run" and event["mode"] == row["codec"] and
                        event["threads"] == row["threads"] and event["arch"] == "aarch64" and
                        event["zstd_version"] == "1.5.7", line)
                row.update({k:v for k,v in event.items() if k not in {"kind", "mode", "threads"}})
        elif line == "verified":
            require(row["rss_kib"] > 0 and row["total_pages"] > 0, str(row))
            expected = 0 if row["cache"] == "cold" else row["total_pages"]
            require(row["resident_pages"] == expected, f"Input page cache mismatch: {row}")
            require(0 < row["first_write_ms"] <= row["restore_ms"] <= row["synced_ms"], str(row))
            require(abs(row["boot_end_ns"] - row["boot_start_ns"] - row["restore_ms"] * 1e6) <
                    30_000 + 2 * row["max_boundary_read_ns"], "Clock domain duration mismatch")
            row["byte_compared"] = True
            rows.append(row)
            row = None
        else:
            raise ValueError(line)
    require(row is None and len(rows) == 28 and len(thermal) == 2, "Wrong run or temperature count")
    for cache in ("cold", "warm"):
        for codec, threads in (("zstd", 1), ("v4", 4)):
            require([r["round"] for r in rows if (r["cache"],r["codec"],r["threads"]) ==
                     (cache,codec,threads)] == list(range(7)), "Incomplete rotated trials")
    return rows, thermal


def sched_slices(tool, trace, runs):
    # Only return rows belonging to the named decoder PIDs within their exact time intervals.
    clauses = ",".join(f"({i},{int(r['pid'])},{int(r['boot_start_ns'])},{int(r['boot_end_ns'])})"
                       for i,r in enumerate(runs))
    sql = f"""
       WITH targets(n,pid,a,b) AS (VALUES {clauses})
       SELECT w.n AS n, t.tid AS tid, s.cpu AS cpu, max(s.ts,w.a)-w.a AS start_ns,
              min(s.ts+s.dur,w.b)-max(s.ts,w.a) AS dur_ns
       FROM targets w JOIN process p ON p.pid=w.pid JOIN thread t ON t.upid=p.upid
       JOIN sched_slice s ON s.utid=t.utid
       WHERE s.dur>0 AND s.ts<w.b AND s.ts+s.dur>w.a
       ORDER BY w.n, start_ns, cpu, tid
    """
    errors = query(tool, trace, """SELECT name,idx,value,severity FROM stats
                       WHERE value != 0 AND severity IN ('error','data_loss')""")
    require(not errors, f"Perfetto trace reports data loss or errors: {errors}")
    bounds = query(tool, trace, "SELECT start_ts,end_ts FROM trace_bounds")[0]
    lo,hi = int(bounds["start_ts"]),int(bounds["end_ts"])
    require(all(lo <= r["boot_start_ns"] < r["boot_end_ns"] <= hi for r in runs),
            "A decoder ran outside the scheduler trace")
    groups = [[] for _ in runs]
    for row in query(tool,trace,sql):
        groups[int(row["n"])].append(tuple(int(row[key]) for key in ("tid","cpu","start_ns","dur_ns")))
    return groups


def occupancy(slices, duration, window=WINDOW_NS):
    """Maximum of the integral of occupied CPUs over every complete sliding window."""
    require(duration >= window and len(slices) > 0, "Too short for a complete window or missing slices")
    events = defaultdict(int, {0:0, duration:0})
    last_tid, last_core = {}, {}
    for tid,core,start,length in slices:
        end = start + length
        require(0 <= start < end <= duration, "Out-of-range scheduler interval")
        require(start >= last_tid.get(tid,0) and start >= last_core.get(core,0),
                "Overlapping intervals on one thread or CPU")
        last_tid[tid] = last_core[core] = end
        events[start] += 1
        events[end] -= 1
    times = sorted(events)
    area, active = [], []
    total, count, previous = 0, 0, 0
    for ts in times:
        total += (ts - previous) * count
        count += events[ts]
        require(count >= 0, "Invalid concurrency")
        area.append(total)
        active.append(count)
        previous = ts
    require(count == 0 and total == sum(row[3] for row in slices), "CPU accounting mismatch")

    def integral_at(ts):
        i = bisect_right(times,ts) - 1
        return area[i] + (ts-times[i])*active[i]

    # The moving integral is piecewise linear. Its slope can only change when
    # either window edge crosses a switch. Checking those edges gives the exact peak.
    ends = {t for t in times if t >= window}
    ends.update(t+window for t in times if t+window <= duration)
    best_area, negative_end = max((integral_at(t) - integral_at(t-window), -t) for t in ends)
    return dict(peak_cpu_pct_20ms=100*best_area/window, peak_window_start_ns=-negative_end-window,
                peak_window_cpu_ns=best_area, mean_cpu_pct=100*total/duration,
                sched_cpu_ns=total, max_simultaneous_cpus=max(active), threads_observed=len(last_tid))


def describe(values):
    return dict(min=min(values),median=median(values),max=max(values))


def analyze(tool, trace, log, meta, output):
    runs,thermal = parse_log(log)
    groups = sched_slices(tool,trace,runs)
    records = []
    for r,slices in zip(runs,groups):
        duration = r["boot_end_ns"]-r["boot_start_ns"]
        require(r["input_bytes"] == meta[r["codec"]+"_bytes"] and r["output_bytes"] == meta["original_bytes"],
                "Input or reconstructed bytes differ from the main benchmark")
        require(any(tid==r["pid"] and start==0 for tid,_,start,_ in slices) and
                any(tid==r["pid"] and start+n==duration for tid,_,start,n in slices),
                "Caller thread missing at a measurement boundary")
        values = occupancy(slices,duration)
        r.update(values)
        require(0 < values["peak_cpu_pct_20ms"] <= 100*values["max_simultaneous_cpus"] <= 800,
                "Peak exceeds scheduled concurrency")
        if r["codec"] == "zstd":
            require(values["threads_observed"] == 1, "Expected a single-threaded Zstd decoder")
        r["cpu_clock_difference_ns"] = values["sched_cpu_ns"]-r["process_cpu_ns"]
        records.append({"pid":r["pid"], "round":r["round"], "cache":r["cache"], "codec":r["codec"],
                        "duration_ns":duration, "slices":slices})
    summary={}
    for c in ("cold","warm"):
        summary[c]={}
        for m in ("zstd","v4"):
            selected=[r for r in runs if r["cache"]==c and r["codec"]==m and r["round"]>0]
            summary[c][m]={k:describe([r[k] for r in selected]) for k in
                           ("peak_cpu_pct_20ms","rss_kib","mean_cpu_pct","sched_cpu_ns","process_cpu_ns",
                            "restore_ms","synced_ms","max_simultaneous_cpus")}
    output.mkdir(parents=True,exist_ok=True)
    with gzip.open(output/"resource-slices.json.gz","wt") as stream:
        json.dump(records,stream,separators=(",",":"))
    tmp=output/"resource-profile.tmp"
    tmp.write_text(json.dumps({"package":meta["package"],"version":meta["version"],"index":meta["index"],
                               "thermal":thermal,"summary":summary,"trials":runs},ensure_ascii=False,indent=2)+"\n")
    tmp.replace(output/"resource-profile.json")
    return summary


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("processor",type=Path)
    parser.add_argument("trace",type=Path)
    parser.add_argument("log",type=Path)
    parser.add_argument("baseline_app",type=Path,help="Source app measured.json from the previous suite")
    parser.add_argument("output",type=Path)
    args=parser.parse_args()
    result=analyze(args.processor,args.trace,args.log,json.loads(args.baseline_app.read_text()),args.output)
    for codec in ("zstd","v4"):
        row=result["cold"][codec]
        print(codec, "cold median peak",f"{row['peak_cpu_pct_20ms']['median']:.2f}%",
              f"{row['rss_kib']['median']/1024:.2f} MiB")
