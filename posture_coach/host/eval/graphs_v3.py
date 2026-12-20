"""DepthAI 3.7.1 arm graphs for the Script-removal memory evaluation.

v3 removes explicit XLinkIn/XLinkOut nodes; host-visible queues create bridges
implicitly during pipeline.build(). The host_manager arm must shrink the
auto-created host-to-device input bridges before pipeline.start().
"""
import re
import sys
from pathlib import Path
from string import Template

HOST_DIR = Path(__file__).resolve().parent.parent
EVAL_DIR = Path(__file__).resolve().parent
for _path in (str(HOST_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import depthai as dai

import pipeline as production_pipeline

LM_INPUT_LENGTH = production_pipeline.LM_INPUT_LENGTH
DIVIDE_BY_255_MODEL = production_pipeline.DIVIDE_BY_255_MODEL
LANDMARK_MODELS = production_pipeline.LANDMARK_MODELS
TEMPLATE_MANAGER_SCRIPT_V3 = str(EVAL_DIR / "manager_script_v3.py")


class BuiltGraph:
    def __init__(self, arm, pipeline, nodes, streams=None, notes=None):
        self.sdk = "v3"
        self.arm = arm
        self.pipeline = pipeline
        self.nodes = nodes
        self.streams = streams or {}
        self.links = []
        self.notes = notes or []
        self.queues = {}
        self.bridges = {}
        self.built = False
        self.started = False


def build_manager_script_v3(img_w, img_h, pad_h, roi_size):
    with open(TEMPLATE_MANAGER_SCRIPT_V3, "r") as file:
        template = Template(file.read())
    code = template.substitute(
        _TRACE="#",
        _lm_score_thresh=production_pipeline.LM_SCORE_THRESH,
        _pad_h=pad_h,
        _img_h=img_h,
        _frame_size=img_w,
        _rect_transf_scale=production_pipeline.RECT_TRANSF_SCALE,
        _visibility_threshold=production_pipeline.VISIBILITY_THRESHOLD,
        _roi_center_x=0.5,
        _roi_center_y=0.5,
        _roi_size=roi_size,
    )
    code = re.sub(r"#.*", "", code)
    code = re.sub(r"\n\s*\n", "\n", code)
    return code


def _link(graph, output, input_, label):
    output.link(input_)
    graph.links.append(label)


def _camera(pipeline, scale_nd, img_w, img_h, fps):
    cam = pipeline.create(dai.node.ColorCamera)
    cam.setBoardSocket(dai.CameraBoardSocket.CAM_A)
    cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    cam.setInterleaved(False)
    cam.setIspScale(scale_nd[0], scale_nd[1])
    cam.setFps(fps)
    cam.setPreviewSize(img_w, img_h)
    return cam


def _landmark_branch(graph, cam, model):
    pipeline = graph.pipeline
    pre_lm_manip = pipeline.create(dai.node.ImageManip)
    pre_lm_manip.setMaxOutputFrameSize(LM_INPUT_LENGTH * LM_INPUT_LENGTH * 3)
    pre_lm_manip.inputImage.setMaxSize(1)
    pre_lm_manip.inputImage.setBlocking(False)
    _link(graph, cam.preview, pre_lm_manip.inputImage,
          "cam.preview -> pre_lm_manip.inputImage")

    divide_nn = pipeline.create(dai.node.NeuralNetwork)
    divide_nn.setBlobPath(DIVIDE_BY_255_MODEL)
    _link(graph, pre_lm_manip.out, divide_nn.input,
          "pre_lm_manip.out -> divide_nn.input")

    lm_nn = pipeline.create(dai.node.NeuralNetwork)
    lm_nn.setBlobPath(LANDMARK_MODELS[model])
    _link(graph, divide_nn.out, lm_nn.input,
          "divide_nn.out -> lm_nn.input")
    return pre_lm_manip, divide_nn, lm_nn


def _spi_out(pipeline):
    spi_out = pipeline.create(dai.node.SPIOut)
    spi_out.setStreamName("pose")
    spi_out.setBusId(0)
    spi_out.input.setMaxSize(1)
    spi_out.input.setBlocking(False)
    return spi_out


def _system_logger(graph):
    syslog = graph.pipeline.create(dai.node.SystemLogger)
    syslog.setRate(1.0)
    graph.queues["sysinfo"] = syslog.out.createOutputQueue(maxSize=4, blocking=False)
    graph.streams["sysinfo"] = "sysinfo"
    return syslog


def build_graph(arm, model="full", fps=20.0, frame_height=640.0, roi_size=None):
    if arm not in ("script", "control", "host_manager"):
        raise ValueError(f"unknown graph arm: {arm}")

    scale_nd, img_w, img_h, pad_h = production_pipeline.frame_geometry(frame_height)
    roi = img_h / img_w if roi_size is None else roi_size

    pipeline = dai.Pipeline()
    cam = _camera(pipeline, scale_nd, img_w, img_h, fps)
    graph = BuiltGraph(arm, pipeline, {"cam": cam})
    pre_lm_manip, divide_nn, lm_nn = _landmark_branch(graph, cam, model)
    syslog = _system_logger(graph)
    graph.nodes.update({
        "pre_lm_manip": pre_lm_manip,
        "divide_nn": divide_nn,
        "lm_nn": lm_nn,
        "syslog": syslog,
    })

    if arm == "script":
        manager_script = pipeline.create(dai.node.Script)
        manager_script.setScript(
            build_manager_script_v3(img_w, img_h, pad_h, roi))
        pre_lm_manip.inputConfig.setWaitForMessage(True)
        spi_out = _spi_out(pipeline)
        _link(graph, manager_script.outputs["pre_lm_manip_cfg"],
              pre_lm_manip.inputConfig,
              "manager_script.pre_lm_manip_cfg -> pre_lm_manip.inputConfig")
        _link(graph, lm_nn.out, manager_script.inputs["from_lm_nn"],
              "lm_nn.out -> manager_script.from_lm_nn")
        _link(graph, manager_script.outputs["host"], spi_out.input,
              "manager_script.host -> spi_out.input")
        graph.nodes.update({
            "manager_script": manager_script,
            "spi_out": spi_out,
        })
        graph.streams["sysinfo"] = "sysinfo"
        graph.notes.append(
            "v3 Script node using manager_script_v3.py; no explicit XLink nodes")
        return graph

    if arm == "control":
        pre_lm_manip.inputConfig.setWaitForMessage(False)
        side_px = min(int(round(roi * img_w)), img_w, img_h)
        x0 = int(round((img_w - side_px) / 2))
        y0 = int(round((img_h - side_px) / 2))
        pre_lm_manip.initialConfig.addCrop(x0, y0, side_px, side_px)
        pre_lm_manip.initialConfig.setOutputSize(
            LM_INPUT_LENGTH, LM_INPUT_LENGTH,
            dai.ImageManipConfig.ResizeMode.STRETCH)
        graph.queues["lm"] = lm_nn.out.createOutputQueue(maxSize=1, blocking=False)
        graph.streams["lm"] = "lm"
        graph.notes.append(
            "no Script, no SPIOut; initialConfig centered acquisition square "
            f"crop=({x0},{y0},{side_px},{side_px}) resize=256x256 STRETCH")
        return graph

    # host_manager
    pre_lm_manip.inputConfig.setWaitForMessage(True)
    spi_out = _spi_out(pipeline)
    graph.nodes["spi_out"] = spi_out

    graph.queues["lm"] = lm_nn.out.createOutputQueue(maxSize=1, blocking=False)
    graph.queues["cfg"] = pre_lm_manip.inputConfig.createInputQueue(
        maxSize=1, blocking=False)
    graph.queues["pose_cmd"] = spi_out.input.createInputQueue(
        maxSize=1, blocking=False)
    graph.streams.update({"lm": "lm", "cfg": "cfg", "pose_cmd": "pose_cmd"})
    graph.notes.append(
        "host-manager queues lm/cfg/pose_cmd/sysinfo; input bridges configured "
        "after build (cfg maxDataSize=1 numFrames=2; pose_cmd maxDataSize=816 numFrames=2)")
    return graph


def _configure_input_bridge(graph, input_obj, stream_name, max_data_size, num_frames):
    bridge = input_obj.getXLinkBridge()
    if bridge is None:
        raise RuntimeError(
            f"v3 {stream_name} input getXLinkBridge() returned None; refusing to run "
            "with the default host bridge pool")
    xlink_in = getattr(bridge, "xLinkIn", None)
    if xlink_in is None:
        raise RuntimeError(
            f"v3 {stream_name} bridge has no xLinkIn; refusing to run with the "
            "default host bridge pool")
    for method in ("setMaxDataSize", "setNumFrames", "getMaxDataSize",
                   "getNumFrames", "getStreamName"):
        if not callable(getattr(xlink_in, method, None)):
            raise RuntimeError(
                f"v3 {stream_name} bridge xLinkIn lacks {method}(); refusing to "
                "run with the default host bridge pool")
    current_size = xlink_in.getMaxDataSize()
    current_frames = xlink_in.getNumFrames()
    xlink_in.setMaxDataSize(max_data_size)
    xlink_in.setNumFrames(num_frames)
    applied_size = xlink_in.getMaxDataSize()
    applied_frames = xlink_in.getNumFrames()
    if applied_size != max_data_size or applied_frames != num_frames:
        raise RuntimeError(
            f"v3 {stream_name} bridge config did not stick: "
            f"maxDataSize {current_size}->{applied_size} (wanted {max_data_size}), "
            f"numFrames {current_frames}->{applied_frames} (wanted {num_frames})")
    return {
        "stream": xlink_in.getStreamName(),
        "before": {"maxDataSize": current_size, "numFrames": current_frames},
        "maxDataSize": applied_size,
        "numFrames": applied_frames,
    }


def prepare(graph):
    """Build the pipeline and, for host_manager, shrink input bridges."""
    graph.pipeline.build()
    graph.built = True
    if graph.arm == "host_manager":
        graph.bridges["cfg"] = _configure_input_bridge(
            graph, graph.nodes["pre_lm_manip"].inputConfig, "cfg", 1, 2)
        graph.bridges["pose_cmd"] = _configure_input_bridge(
            graph, graph.nodes["spi_out"].input, "pose_cmd", 816, 2)
        graph.notes.append(
            f"bridges={graph.bridges}")
    return graph


def describe(graph):
    nodes = list(graph.pipeline.getAllNodes())
    lines = ["nodes:"]
    for node in sorted(nodes, key=lambda n: n.id):
        lines.append(f"  id={node.id} name={node.getName()} type={type(node).__name__}")
    lines.append("links:")
    for link in graph.links:
        lines.append(f"  {link}")
    lines.append("queues:")
    for name, queue in graph.queues.items():
        if hasattr(queue, "getMaxSize") and hasattr(queue, "getBlocking"):
            lines.append(
                f"  {name}: maxSize={queue.getMaxSize()} blocking={queue.getBlocking()}")
        else:
            lines.append(f"  {name}: type={type(queue).__name__} (send-only)")
    if graph.bridges:
        lines.append("input_bridges:")
        for name, bridge in graph.bridges.items():
            lines.append(
                f"  {name}: stream={bridge['stream']} "
                f"maxDataSize={bridge['maxDataSize']} numFrames={bridge['numFrames']} "
                f"(before maxDataSize={bridge['before']['maxDataSize']} "
                f"numFrames={bridge['before']['numFrames']})")
    for note in graph.notes:
        lines.append(f"note: {note}")
    return "\n".join(lines)
