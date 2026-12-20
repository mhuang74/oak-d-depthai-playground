"""Summarize memory-evaluation CSV/meta artifacts and apply the Phase 1 gate."""
import argparse
import csv
import datetime
import json
import statistics
import sys
from pathlib import Path

STEADY_MIN_S = 60.0
STEADY_MAX_S = 300.0
SLOPE_MIN_S = 60.0
SLOPE_MAX_S = 1800.0
LEAK_SLOPE_THRESHOLD = 0.05
LEAK_R2_THRESHOLD = 0.5
MIGRATION_DDR_SAVING_MIB = 4.0

FORMULAS = {
    "steady_state": "median of rows with 60 <= elapsed_s <= 300",
    "slope": "ordinary least-squares slope of y vs elapsed_s/60 over rows with 60 <= elapsed_s <= 1800",
    "r2": "1 - SS_res / SS_tot for the same OLS fit",
    "leak": "slope_leon_mss_mib_per_min >= 0.05 and r2_leon_mss >= 0.5",
    "saving_ddr": "steady_ddr(script) - steady_ddr(host_manager)",
    "trigger_phase2": "saving_ddr_v2 >= 4.0 or leak(v2 script)",
}


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dir", default=".", help="directory with *.csv and *.meta.json")
    args = parser.parse_args(argv)
    return args


def load_csv(path):
    rows = []
    with open(path, newline="") as file:
        reader = csv.DictReader(file)
        for raw in reader:
            try:
                row = {
                    "elapsed_s": float(raw["elapsed_s"]),
                    "ddr_used_mib": float(raw["ddr_used_mib"]),
                    "cmx_used_mib": float(raw["cmx_used_mib"]),
                    "leon_css_used_mib": float(raw["leon_css_used_mib"]),
                    "leon_mss_used_mib": float(raw["leon_mss_used_mib"]),
                }
            except (KeyError, TypeError, ValueError):
                continue
            rows.append(row)
    return rows


def median_or_none(rows, key):
    values = [row[key] for row in rows]
    if not values:
        return None
    return statistics.median(values)


def ols_slope_r2(rows, key):
    points = [(row["elapsed_s"] / 60.0, row[key]) for row in rows]
    if len(points) < 2:
        return None, None
    n = len(points)
    x_mean = sum(x for x, _ in points) / n
    y_mean = sum(y for _, y in points) / n
    sxx = sum((x - x_mean) ** 2 for x, _ in points)
    if sxx == 0:
        return None, None
    sxy = sum((x - x_mean) * (y - y_mean) for x, y in points)
    slope = sxy / sxx
    intercept = y_mean - slope * x_mean
    ss_tot = sum((y - y_mean) ** 2 for _, y in points)
    ss_res = sum((y - (slope * x + intercept)) ** 2 for x, y in points)
    r2 = 1.0 if ss_tot == 0 else 1.0 - ss_res / ss_tot
    return slope, r2


def infer_sdk_graph(csv_path, meta):
    stem = csv_path.stem
    sdk = meta.get("sdk")
    graph = meta.get("graph")
    if (not sdk or not graph) and "-" in stem:
        prefix, rest = stem.split("-", 1)
        if prefix in ("v2", "v3"):
            sdk = sdk or prefix
            graph = graph or rest
    return sdk, graph


def summarize_arm(csv_path, meta_path):
    meta = {}
    if meta_path.exists():
        with open(meta_path) as file:
            meta = json.load(file)
    sdk, graph = infer_sdk_graph(csv_path, meta)
    if not sdk or not graph:
        raise ValueError(f"cannot determine sdk/graph for {csv_path.name}")

    rows = load_csv(csv_path)
    steady_rows = [row for row in rows
                   if STEADY_MIN_S <= row["elapsed_s"] <= STEADY_MAX_S]
    slope_rows = [row for row in rows
                  if SLOPE_MIN_S <= row["elapsed_s"] <= SLOPE_MAX_S]

    steady_ddr = median_or_none(steady_rows, "ddr_used_mib")
    steady_cmx = median_or_none(steady_rows, "cmx_used_mib")
    steady_css = median_or_none(steady_rows, "leon_css_used_mib")
    steady_mss = median_or_none(steady_rows, "leon_mss_used_mib")
    slope_mss, r2_mss = ols_slope_r2(slope_rows, "leon_mss_used_mib")
    slope_ddr, _ = ols_slope_r2(slope_rows, "ddr_used_mib")
    leak = (slope_mss is not None and r2_mss is not None
            and slope_mss >= LEAK_SLOPE_THRESHOLD
            and r2_mss >= LEAK_R2_THRESHOLD)

    arm = {
        "sdk": sdk,
        "graph": graph,
        "steady_ddr_mib": steady_ddr,
        "steady_cmx_mib": steady_cmx,
        "steady_leon_css_mib": steady_css,
        "steady_leon_mss_mib": steady_mss,
        "slope_leon_mss_mib_per_min": slope_mss,
        "r2_leon_mss": r2_mss,
        "slope_ddr_mib_per_min": slope_ddr,
        "leak": bool(leak),
        "samples": len(rows),
        "meta": {
            "sdk_version": meta.get("sdk_version"),
            "started_at": meta.get("started_at"),
            "duration_s": meta.get("duration_s"),
            "model": meta.get("model"),
            "model_sha256": meta.get("model_sha256"),
            "device_mxid": meta.get("device_mxid"),
        },
    }
    return f"{sdk}-{graph}", arm


def saving(arms, sdk):
    script = arms.get(f"{sdk}-script")
    host = arms.get(f"{sdk}-host_manager")
    if not script or not host:
        return None
    a = script.get("steady_ddr_mib")
    b = host.get("steady_ddr_mib")
    if a is None or b is None:
        return None
    return a - b


def resulting_decision(arms, saving_v2, saving_v3):
    leak_v2_script = bool(arms.get("v2-script", {}).get("leak", False))
    leak_v3_script = bool(arms.get("v3-script", {}).get("leak", False))
    leak_v3_host = bool(arms.get("v3-host_manager", {}).get("leak", False))
    if ((saving_v2 is not None and saving_v2 >= MIGRATION_DDR_SAVING_MIB)
            or (saving_v3 is not None and saving_v3 >= MIGRATION_DDR_SAVING_MIB)):
        return "host_manager migration justified by memory"
    if leak_v2_script and not leak_v3_script:
        return "upgrade DepthAI to >=3.7.1 is the remedy; no host_manager migration for memory"
    if leak_v2_script and leak_v3_script:
        if not leak_v3_host:
            return "host_manager migration justified to remove leaking Script"
        return "Script removal does not fix leak"
    return "keep Script; no migration"


def fmt(value, digits):
    if value is None:
        return "n/a"
    return f"{value:.{digits}f}"


def render_markdown(summary):
    order = {"script": 0, "control": 1, "host_manager": 2}
    arms = sorted(
        summary["arms"].items(),
        key=lambda item: (item[1]["sdk"], order.get(item[1]["graph"], 9)))
    lines = [
        "| Arm | SDK | Graph | Steady DDR (MiB) | Steady CMX (MiB) | "
        "Steady LeonCSS (MiB) | Steady LeonMSS (MiB) | "
        "LeonMSS slope (MiB/min) | R² | DDR slope (MiB/min) | Samples | Leak |",
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for name, arm in arms:
        lines.append(
            "| {name} | {sdk} | {graph} | {ddr} | {cmx} | {css} | {mss} | "
            "{slope_mss} | {r2} | {slope_ddr} | {samples} | {leak} |".format(
                name=name,
                sdk=arm["sdk"],
                graph=arm["graph"],
                ddr=fmt(arm["steady_ddr_mib"], 3),
                cmx=fmt(arm["steady_cmx_mib"], 3),
                css=fmt(arm["steady_leon_css_mib"], 3),
                mss=fmt(arm["steady_leon_mss_mib"], 3),
                slope_mss=fmt(arm["slope_leon_mss_mib_per_min"], 4),
                r2=fmt(arm["r2_leon_mss"], 4),
                slope_ddr=fmt(arm["slope_ddr_mib_per_min"], 4),
                samples=arm["samples"],
                leak="yes" if arm["leak"] else "no",
            ))
    lines.extend([
        "",
        f"- `saving_ddr_v2` = {fmt(summary['saving_ddr_v2'], 3)} MiB "
        f"(steady DDR v2 script minus v2 host_manager)",
        f"- `saving_ddr_v3` = {fmt(summary['saving_ddr_v3'], 3)} MiB "
        f"(steady DDR v3 script minus v3 host_manager)",
        f"- `trigger_phase2` = {str(summary['trigger_phase2']).lower()}",
        f"- `decision` = {summary['decision']}",
        "",
        "Formulas:",
        f"- steady state: {FORMULAS['steady_state']}",
        f"- slope: {FORMULAS['slope']}",
        f"- R²: {FORMULAS['r2']}",
        f"- leak: {FORMULAS['leak']}",
        f"- saving DDR: {FORMULAS['saving_ddr']}",
        f"- phase 2 trigger: {FORMULAS['trigger_phase2']}",
    ])
    return "\n".join(lines) + "\n"


def main(argv=None):
    args = parse_args(argv)
    directory = Path(args.dir)
    csv_paths = sorted(directory.glob("*.csv"))
    arms = {}
    for csv_path in csv_paths:
        meta_path = csv_path.with_suffix(".meta.json")
        try:
            key, arm = summarize_arm(csv_path, meta_path)
        except Exception as exc:
            print(f"skipping {csv_path.name}: {exc}", file=sys.stderr)
            continue
        arms[key] = arm

    saving_v2 = saving(arms, "v2")
    saving_v3 = saving(arms, "v3")
    leak_v2_script = bool(arms.get("v2-script", {}).get("leak", False))
    leak_v3_script = bool(arms.get("v3-script", {}).get("leak", False))
    leak_v3_host = bool(arms.get("v3-host_manager", {}).get("leak", False))
    trigger_phase2 = bool(
        (saving_v2 is not None and saving_v2 >= MIGRATION_DDR_SAVING_MIB)
        or leak_v2_script)
    decision = resulting_decision(arms, saving_v2, saving_v3)
    phase2_pending = bool(
        trigger_phase2 and ("v3-script" not in arms
                            or (leak_v2_script and "v3-host_manager" not in arms)))

    summary = {
        "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "dir": str(directory),
        "arms": arms,
        "saving_ddr_v2": saving_v2,
        "saving_ddr_v3": saving_v3,
        "leak_v2_script": leak_v2_script,
        "leak_v3_script": leak_v3_script,
        "leak_v3_host_manager": leak_v3_host,
        "trigger_phase2": trigger_phase2,
        "phase2_pending": phase2_pending,
        "decision": decision,
        "formulas": FORMULAS,
    }
    with open(directory / "summary.json", "w") as file:
        json.dump(summary, file, indent=2, sort_keys=True)
        file.write("\n")
    markdown = render_markdown(summary)
    with open(directory / "summary.md", "w") as file:
        file.write(markdown)
    print(markdown, end="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
