"""Measure RVC2 device memory for one evaluation arm.

Run from host/ with depthai 2.30.0 (sdk=v2) or 3.7.1 (sdk=v3) installed.
"""
import argparse
import csv
import datetime
import hashlib
import json
import math
import platform
import signal
import sys
import time
from pathlib import Path

HOST_DIR = Path(__file__).resolve().parent.parent
EVAL_DIR = Path(__file__).resolve().parent
for _path in (str(HOST_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import depthai as dai

import manager_logic
import pipeline as production_pipeline

CSV_HEADER = [
    "elapsed_s",
    "ddr_used_mib",
    "ddr_total_mib",
    "cmx_used_mib",
    "cmx_total_mib",
    "leon_css_used_mib",
    "leon_css_total_mib",
    "leon_mss_used_mib",
    "leon_mss_total_mib",
    "leon_css_cpu",
    "leon_mss_cpu",
    "temp_avg",
    "lm_count",
    "cfg_count",
    "pose_count",
]

MIB = 1048576.0


def default_meta_path(output_path):
    path = Path(output_path)
    if path.suffix == ".csv":
        return path.with_suffix(".meta.json")
    return Path(str(path) + ".meta.json")


def file_sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def device_info_id(info):
    for name in ("getMxId", "getDeviceId"):
        fn = getattr(info, name, None)
        if callable(fn):
            try:
                value = fn()
            except Exception:
                continue
            if value:
                return str(value)
    for name in ("mxid", "deviceId"):
        value = getattr(info, name, None)
        if value:
            return str(value)
    return "?"


def available_device_id():
    try:
        infos = dai.Device.getAllAvailableDevices()
    except Exception as exc:
        return f"unavailable ({type(exc).__name__}: {exc})"
    if not infos:
        return "none"
    return ",".join(device_info_id(info) for info in infos)


def device_mxid(device):
    if device is None:
        return None
    for name in ("getMxId", "getDeviceId"):
        fn = getattr(device, name, None)
        if callable(fn):
            try:
                value = fn()
            except Exception:
                continue
            if value:
                return str(value)
    return None


def bootloader_version(device):
    if device is None:
        return None
    fn = getattr(device, "getBootloaderVersion", None)
    if not callable(fn):
        return None
    try:
        value = fn()
    except Exception:
        return None
    return None if value is None else str(value)


def queue_drain(queue):
    messages = []
    while queue.has():
        message = queue.tryGet()
        if message is None:
            break
        messages.append(message)
    return messages


def _memory_pair(memory_info):
    return memory_info.used / MIB, memory_info.total / MIB


def sysinfo_values(system_info):
    ddr_used, ddr_total = _memory_pair(system_info.ddrMemoryUsage)
    cmx_used, cmx_total = _memory_pair(system_info.cmxMemoryUsage)
    css_used, css_total = _memory_pair(system_info.leonCssMemoryUsage)
    mss_used, mss_total = _memory_pair(system_info.leonMssMemoryUsage)
    css_cpu = float(getattr(system_info.leonCssCpuUsage, "average", 0.0))
    mss_cpu = float(getattr(system_info.leonMssCpuUsage, "average", 0.0))
    temp_avg = float(getattr(system_info.chipTemperature, "average", 0.0))
    return (ddr_used, ddr_total, cmx_used, cmx_total,
            css_used, css_total, mss_used, mss_total,
            css_cpu, mss_cpu, temp_avg)


def make_config_v2(tracker):
    cfg = dai.ImageManipConfig()
    rr = dai.RotatedRect()
    center_x, center_y, size_width, size_height = manager_logic.rotated_rect(tracker)
    rr.center.x = center_x
    rr.center.y = center_y
    rr.size.width = size_width
    rr.size.height = size_height
    rr.angle = math.degrees(tracker.rotation)
    cfg.setCropRotatedRect(rr, True)
    cfg.setResize(256, 256)
    return cfg


def make_config_v3(tracker):
    cfg = dai.ImageManipConfig()
    cfg.clearOps()
    rr = dai.RotatedRect()
    center_x, center_y, size_width, size_height = manager_logic.rotated_rect(tracker)
    rr.center.x = center_x
    rr.center.y = center_y
    rr.size.width = size_width
    rr.size.height = size_height
    rr.angle = math.degrees(tracker.rotation)
    cfg.addCropRotatedRect(rr, True)
    cfg.setOutputSize(256, 256, dai.ImageManipConfig.ResizeMode.STRETCH)
    return cfg


def make_pose_buffer_v2(record):
    buf = dai.Buffer()
    buf.setData(list(record))
    return buf


def make_pose_buffer_v3(record):
    buf = dai.Buffer(len(record))
    buf.setData(record)
    return buf


def decode_landmark_result_v2(lm_result):
    lm_score = lm_result.getLayerFp16("Identity_1")[0]
    lms = lm_result.getLayerFp16("Identity")
    lms_world = lm_result.getLayerFp16("Identity_4")[:99]
    return lm_score, lms, lms_world


def decode_landmark_result_v3(lm_result):
    lm_score = float(lm_result.getTensor("Identity_1").flatten()[0])
    lms = lm_result.getTensor("Identity").flatten().tolist()
    lms_world = lm_result.getTensor("Identity_4").flatten().tolist()[:99]
    return lm_score, lms, lms_world


def device_is_closed(device):
    if device is None:
        return True
    fn = getattr(device, "isClosed", None)
    if callable(fn):
        return bool(fn())
    return False


def write_metadata(path, metadata):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w") as file:
        json.dump(metadata, file, indent=2, sort_keys=True)
        file.write("\n")


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", choices=("v2", "v3"), required=True)
    parser.add_argument("--graph", choices=("script", "control", "host_manager"),
                        required=True)
    parser.add_argument("--seconds", type=float, default=1800.0)
    parser.add_argument("--warmup", type=float, default=60.0)
    parser.add_argument("--model", choices=sorted(production_pipeline.LANDMARK_MODELS),
                        default="full")
    parser.add_argument("--fps", type=float, default=20.0)
    parser.add_argument("--frame-height", type=float, default=640.0)
    parser.add_argument("--roi-size", type=float, default=None)
    parser.add_argument("--output", default=None)
    parser.add_argument("--meta", default=None)
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    if args.seconds <= 0:
        parser.error("--seconds must be positive")
    if args.warmup < 0:
        parser.error("--warmup must be non-negative")
    if args.fps <= 0:
        parser.error("--fps must be positive")
    if args.roi_size is not None and not 0 < args.roi_size <= 1.0:
        parser.error("--roi-size must be in (0, 1]")
    if not args.dry_run and not args.output:
        parser.error("--output is required unless --dry-run")
    return args


def main(argv=None):
    args = parse_args(argv)
    import importlib
    graphs = importlib.import_module(f"graphs_{args.sdk}")

    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    signal.signal(signal.SIGINT, lambda *_: sys.exit(0))

    scale_nd, img_w, img_h, pad_h = production_pipeline.frame_geometry(
        args.frame_height)
    roi = img_h / img_w if args.roi_size is None else args.roi_size
    model_path = production_pipeline.LANDMARK_MODELS[args.model]

    print(
        f"sdk={args.sdk} sdk_version={dai.__version__} graph={args.graph} "
        f"model={args.model} fps={args.fps:g} frame={img_w}x{img_h} "
        f"isp={scale_nd[0]}/{scale_nd[1]} pad_h={pad_h} roi={roi:.4f} "
        f"seconds={args.seconds:g} warmup={args.warmup:g} "
        f"dry_run={args.dry_run}",
        flush=True)
    print(f"device_available={available_device_id()}", flush=True)

    if args.dry_run:
        graph = None
        try:
            graph = graphs.build_graph(
                args.graph, model=args.model, fps=args.fps,
                frame_height=args.frame_height, roi_size=args.roi_size)
            if args.sdk == "v3":
                print("v3 dry-run opened the implicit pipeline device", flush=True)
                graphs.prepare(graph)
                device = graph.pipeline.getDefaultDevice()
                print(f"dry_run_device={device_mxid(device)}", flush=True)
            else:
                _validate_v2_graph(graph)
            print(graphs.describe(graph), flush=True)
        except Exception as exc:
            print(f"dry-run failed: {type(exc).__name__}: {exc}", file=sys.stderr,
                  flush=True)
            return 2
        finally:
            if args.sdk == "v3" and graph is not None:
                _cleanup_v3(graph)
        return 0

    output_path = Path(args.output)
    meta_path = Path(args.meta) if args.meta else default_meta_path(output_path)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    meta_path.parent.mkdir(parents=True, exist_ok=True)

    graph = None
    device = None
    started_at = datetime.datetime.now(datetime.timezone.utc).isoformat()
    meta_notes = []
    completed = False
    error_note = None
    rows_written = 0
    lm_count = 0
    cfg_count = 0
    pose_count = 0
    started_monotonic = time.monotonic()
    mxid = None
    bootloader = None
    csv_file = None
    csv_writer = None

    try:
        graph = graphs.build_graph(
            args.graph, model=args.model, fps=args.fps,
            frame_height=args.frame_height, roi_size=args.roi_size)
        meta_notes.extend(graph.notes)

        if args.sdk == "v2":
            device = dai.Device(graph.pipeline)
            print(
                f"Connected: {device.getDeviceName()} | {device.getMxId()} | "
                f"sdk={dai.__version__}",
                flush=True)
            graphs.create_queues(device, graph)
        else:
            device = graph.pipeline.getDefaultDevice()
            graphs.prepare(graph)
            print(
                f"Connected: {device_mxid(device)} | sdk={dai.__version__} | "
                f"bridges={graph.bridges}",
                flush=True)
            graph.pipeline.start()
            graph.started = True
            meta_notes.append(f"bridges={graph.bridges}")
        mxid = device_mxid(device)
        bootloader = bootloader_version(device)

        tracker = manager_logic.CropTracker(
            img_w=img_w, img_h=img_h, pad_h=pad_h, roi_size=roi)
        queues = graph.queues
        q_sys = queues["sysinfo"]

        csv_file = open(output_path, "w", newline="")
        csv_writer = csv.writer(csv_file)
        csv_writer.writerow(CSV_HEADER)
        csv_file.flush()

        start = time.monotonic()
        started_monotonic = start
        last_sysinfo = start
        if args.graph == "host_manager":
            if args.sdk == "v2":
                queues["cfg"].send(make_config_v2(tracker))
            else:
                queues["cfg"].send(make_config_v3(tracker))
            cfg_count += 1

        seq = 0
        while True:
            now = time.monotonic()
            elapsed = now - start
            if elapsed >= args.seconds:
                break
            if device_is_closed(device):
                raise RuntimeError("device reports closed")
            if hasattr(q_sys, "isClosed") and q_sys.isClosed():
                raise RuntimeError("sysinfo queue closed")

            for message in queue_drain(q_sys):
                last_sysinfo = time.monotonic()
                row = [f"{last_sysinfo - start:.3f}"]
                values = sysinfo_values(message)
                row.extend(f"{value:.6f}" for value in values[:8])
                row.extend(f"{value:.4f}" for value in values[8:])
                row.extend([lm_count, cfg_count, pose_count])
                csv_writer.writerow(row)
                rows_written += 1
            if rows_written and csv_file:
                csv_file.flush()

            if args.graph == "control":
                for _ in queue_drain(queues["lm"]):
                    lm_count += 1
            elif args.graph == "host_manager":
                for lm_result in queue_drain(queues["lm"]):
                    if args.sdk == "v2":
                        lm_score, lms, lms_world = decode_landmark_result_v2(
                            lm_result)
                    else:
                        lm_score, lms, lms_world = decode_landmark_result_v3(
                            lm_result)
                    record = manager_logic.handle_result(
                        tracker, seq, lm_score, lms, lms_world)
                    if args.sdk == "v2":
                        queues["pose_cmd"].send(make_pose_buffer_v2(record))
                    else:
                        queues["pose_cmd"].send(make_pose_buffer_v3(record))
                    pose_count += 1
                    if args.sdk == "v2":
                        queues["cfg"].send(make_config_v2(tracker))
                    else:
                        queues["cfg"].send(make_config_v3(tracker))
                    cfg_count += 1
                    lm_count += 1
                    seq += 1

            if time.monotonic() - last_sysinfo > 5.0:
                raise RuntimeError(
                    f"no sysinfo message for >5 s at elapsed {elapsed:.1f} s")
            time.sleep(0.001)

        completed = True
    except BaseException as exc:
        if isinstance(exc, SystemExit):
            error_note = f"terminated with SystemExit({exc.code})"
            raise
        error_note = f"{type(exc).__name__}: {exc}"
        raise
    finally:
        if csv_file is not None:
            try:
                csv_file.flush()
                csv_file.close()
            except Exception:
                pass
        if args.sdk == "v2":
            if device is not None:
                try:
                    device.close()
                except Exception:
                    pass
        else:
            if graph is not None:
                if graph.built:
                    try:
                        graph.pipeline.stop()
                    except Exception:
                        pass
                    try:
                        graph.pipeline.wait()
                    except Exception:
                        pass
                try:
                    dev = graph.pipeline.getDefaultDevice()
                    if dev is not None:
                        dev.close()
                except Exception:
                    pass
        duration = time.monotonic() - started_monotonic
        metadata = {
            "sdk": args.sdk,
            "sdk_version": dai.__version__,
            "bootloader": bootloader,
            "device_mxid": mxid,
            "graph": args.graph,
            "model": args.model,
            "model_path": model_path,
            "model_sha256": file_sha256(model_path),
            "fps": args.fps,
            "frame_height": args.frame_height,
            "roi_size": roi,
            "started_at": started_at,
            "duration_s": duration,
            "seconds_requested": args.seconds,
            "warmup_s": args.warmup,
            "python": platform.python_version(),
            "notes": "; ".join(meta_notes + [
                f"warmup {args.warmup:g}s excluded from steady/slope analysis",
                f"completed={completed}",
                f"samples={rows_written}",
                f"final_counts=lm:{lm_count},cfg:{cfg_count},pose:{pose_count}",
            ] + ([f"error={error_note}"] if error_note else [])),
            "completed": completed,
            "samples": rows_written,
            "output_csv": str(output_path),
        }
        try:
            write_metadata(meta_path, metadata)
        except Exception as exc:
            print(f"failed to write metadata: {exc}", file=sys.stderr, flush=True)
        print(
            f"done graph={args.graph} sdk={args.sdk} completed={completed} "
            f"rows={rows_written} lm={lm_count} cfg={cfg_count} "
            f"pose={pose_count} duration={duration:.2f}s "
            f"output={output_path} meta={meta_path}",
            flush=True)
    return 0


def _validate_v2_graph(graph):
    nodes = list(graph.pipeline.getAllNodes())
    if graph.arm in ("control", "host_manager"):
        if any(type(node).__name__ == "Script" for node in nodes):
            raise RuntimeError(f"{graph.arm} graph unexpectedly contains a Script node")
    if graph.arm == "host_manager":
        if graph.nodes["cfg_in"].getMaxDataSize() != 1 or \
                graph.nodes["cfg_in"].getNumFrames() != 2:
            raise RuntimeError("cfg XLinkIn pool is not maxDataSize=1 numFrames=2")
        if graph.nodes["pose_cmd_in"].getMaxDataSize() != 816 or \
                graph.nodes["pose_cmd_in"].getNumFrames() != 2:
            raise RuntimeError("pose_cmd XLinkIn pool is not maxDataSize=816 numFrames=2")


def _cleanup_v3(graph):
    try:
        graph.pipeline.stop()
    except Exception:
        pass
    try:
        graph.pipeline.wait()
    except Exception:
        pass
    try:
        dev = graph.pipeline.getDefaultDevice()
        if dev is not None:
            dev.close()
    except Exception:
        pass


if __name__ == "__main__":
    sys.exit(main())
