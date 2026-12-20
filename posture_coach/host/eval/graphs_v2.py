"""DepthAI 2.30.0 arm graphs for the Script-removal memory evaluation.

Graphs mirror the production camera/ImageManip/NeuralNetwork workload and add
only the host-drained queues needed by each measurement arm.
"""
import sys
from pathlib import Path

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


class BuiltGraph:
    def __init__(self, arm, pipeline, nodes, streams=None, links=None, notes=None):
        self.sdk = "v2"
        self.arm = arm
        self.pipeline = pipeline
        self.nodes = nodes
        self.streams = streams or {}
        self.links = links or []
        self.notes = notes or []
        self.queues = {}


def _camera(pipeline, scale_nd, img_w, img_h, fps):
    cam = pipeline.create(dai.node.ColorCamera)
    cam.setBoardSocket(dai.CameraBoardSocket.CAM_A)
    cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    cam.setInterleaved(False)
    cam.setIspScale(scale_nd[0], scale_nd[1])
    cam.setFps(fps)
    cam.setPreviewSize(img_w, img_h)
    return cam


def _landmark_branch(pipeline, cam, model):
    pre_lm_manip = pipeline.create(dai.node.ImageManip)
    pre_lm_manip.setMaxOutputFrameSize(LM_INPUT_LENGTH * LM_INPUT_LENGTH * 3)
    pre_lm_manip.inputImage.setQueueSize(1)
    pre_lm_manip.inputImage.setBlocking(False)
    cam.preview.link(pre_lm_manip.inputImage)

    divide_nn = pipeline.create(dai.node.NeuralNetwork)
    divide_nn.setBlobPath(DIVIDE_BY_255_MODEL)
    pre_lm_manip.out.link(divide_nn.input)

    lm_nn = pipeline.create(dai.node.NeuralNetwork)
    lm_nn.setBlobPath(LANDMARK_MODELS[model])
    divide_nn.out.link(lm_nn.input)
    return pre_lm_manip, divide_nn, lm_nn


def _system_logger(pipeline):
    syslog = pipeline.create(dai.node.SystemLogger)
    syslog.setRate(1.0)
    sysout = pipeline.create(dai.node.XLinkOut)
    sysout.setStreamName("sysinfo")
    syslog.out.link(sysout.input)
    return syslog, sysout


def build_graph(arm, model="full", fps=20.0, frame_height=640.0, roi_size=None):
    if arm not in ("script", "control", "host_manager"):
        raise ValueError(f"unknown graph arm: {arm}")

    scale_nd, img_w, img_h, pad_h = production_pipeline.frame_geometry(frame_height)
    roi = img_h / img_w if roi_size is None else roi_size

    if arm == "script":
        pipeline = production_pipeline.build_pipeline(
            model=model, fps=fps, frame_height=frame_height, roi_size=roi_size)
        syslog, sysout = _system_logger(pipeline)
        nodes = {}
        for node in pipeline.getAllNodes():
            kind = type(node).__name__
            if kind == "ColorCamera":
                nodes["cam"] = node
            elif kind == "ImageManip":
                nodes["pre_lm_manip"] = node
            elif kind == "Script":
                nodes["manager_script"] = node
            elif kind == "SPIOut":
                nodes["spi_out"] = node
        nodes["syslog"] = syslog
        nodes["sysout"] = sysout
        return BuiltGraph(
            arm, pipeline, nodes,
            streams={"sysinfo": "sysinfo"},
            notes=["production build_pipeline() + SystemLogger stream 'sysinfo'"],
        )

    pipeline = dai.Pipeline()
    pipeline.setOpenVINOVersion(dai.OpenVINO.Version.VERSION_2021_4)
    cam = _camera(pipeline, scale_nd, img_w, img_h, fps)
    pre_lm_manip, divide_nn, lm_nn = _landmark_branch(pipeline, cam, model)
    syslog, sysout = _system_logger(pipeline)
    nodes = {
        "cam": cam,
        "pre_lm_manip": pre_lm_manip,
        "divide_nn": divide_nn,
        "lm_nn": lm_nn,
        "syslog": syslog,
        "sysout": sysout,
    }

    if arm == "control":
        pre_lm_manip.setWaitForConfigInput(False)
        side = roi
        height_frac = side * img_w / img_h
        x0 = 0.5 - side / 2
        x1 = 0.5 + side / 2
        y0 = 0.5 - height_frac / 2
        y1 = 0.5 + height_frac / 2
        pre_lm_manip.initialConfig.setCropRect(x0, y0, x1, y1)
        pre_lm_manip.initialConfig.setResize(LM_INPUT_LENGTH, LM_INPUT_LENGTH)

        lm_out = pipeline.create(dai.node.XLinkOut)
        lm_out.setStreamName("lm")
        lm_nn.out.link(lm_out.input)
        nodes["lm_out"] = lm_out
        return BuiltGraph(
            arm, pipeline, nodes,
            streams={"lm": "lm", "sysinfo": "sysinfo"},
            notes=[
                "no Script, no SPIOut; initialConfig centered acquisition square "
                f"crop=({x0:.6f},{y0:.6f},{x1:.6f},{y1:.6f}) resize=256x256",
            ],
        )

    # host_manager: host supplies ImageManipConfig on 'cfg' and Pose records on
    # 'pose_cmd'; host drains landmark NNData on 'lm' and sysinfo.
    pre_lm_manip.setWaitForConfigInput(True)
    lm_out = pipeline.create(dai.node.XLinkOut)
    lm_out.setStreamName("lm")
    lm_nn.out.link(lm_out.input)

    cfg_in = pipeline.create(dai.node.XLinkIn)
    cfg_in.setStreamName("cfg")
    cfg_in.setMaxDataSize(1)
    cfg_in.setNumFrames(2)
    cfg_in.out.link(pre_lm_manip.inputConfig)

    spi_out = pipeline.create(dai.node.SPIOut)
    spi_out.setStreamName("pose")
    spi_out.setBusId(0)
    spi_out.input.setQueueSize(1)
    spi_out.input.setBlocking(False)

    pose_cmd_in = pipeline.create(dai.node.XLinkIn)
    pose_cmd_in.setStreamName("pose_cmd")
    pose_cmd_in.setMaxDataSize(816)
    pose_cmd_in.setNumFrames(2)
    pose_cmd_in.out.link(spi_out.input)

    nodes.update({
        "lm_out": lm_out,
        "cfg_in": cfg_in,
        "spi_out": spi_out,
        "pose_cmd_in": pose_cmd_in,
    })
    return BuiltGraph(
        arm, pipeline, nodes,
        streams={"lm": "lm", "cfg": "cfg", "pose_cmd": "pose_cmd", "sysinfo": "sysinfo"},
        notes=[
            "XLinkIn('cfg') maxDataSize=1 numFrames=2; "
            "XLinkIn('pose_cmd') maxDataSize=816 numFrames=2; "
            "SPIOut('pose') bus 0 input queue 1 non-blocking",
        ],
    )


def create_queues(device, graph):
    if graph.arm == "script":
        graph.queues = {
            "sysinfo": device.getOutputQueue("sysinfo", 4, False),
        }
    elif graph.arm == "control":
        graph.queues = {
            "sysinfo": device.getOutputQueue("sysinfo", 4, False),
            "lm": device.getOutputQueue("lm", 1, False),
        }
    elif graph.arm == "host_manager":
        graph.queues = {
            "sysinfo": device.getOutputQueue("sysinfo", 4, False),
            "lm": device.getOutputQueue("lm", 1, False),
            "cfg": device.getInputQueue("cfg", 1, False),
            "pose_cmd": device.getInputQueue("pose_cmd", 1, False),
        }
    return graph.queues


def describe(graph):
    pipeline = graph.pipeline
    nodes = list(pipeline.getAllNodes())
    by_id = {node.id: node for node in nodes}
    lines = ["nodes:"]
    for node in sorted(nodes, key=lambda n: n.id):
        lines.append(f"  id={node.id} name={node.getName()} type={type(node).__name__}")
    lines.append("links:")
    for connection in pipeline.getConnections():
        src = by_id.get(connection.outputId)
        dst = by_id.get(connection.inputId)
        src_name = f"{src.getName()}[{src.id}]" if src else f"id{connection.outputId}"
        dst_name = f"{dst.getName()}[{dst.id}]" if dst else f"id{connection.inputId}"
        lines.append(
            f"  {src_name}.{connection.outputName} -> {dst_name}.{connection.inputName}")
    lines.append("settings:")
    for node in sorted(nodes, key=lambda n: n.id):
        kind = type(node).__name__
        if kind == "XLinkIn":
            lines.append(
                f"  XLinkIn[{node.id}] stream={node.getStreamName()} "
                f"maxDataSize={node.getMaxDataSize()} numFrames={node.getNumFrames()}")
        elif kind == "ImageManip":
            lines.append(
                f"  ImageManip[{node.id}] waitForConfigInput={node.getWaitForConfigInput()}")
        elif kind == "SPIOut":
            lines.append(
                f"  SPIOut[{node.id}] inputQueueSize={node.input.getQueueSize()} "
                f"inputBlocking={node.input.getBlocking()}")
    for note in graph.notes:
        lines.append(f"note: {note}")
    return "\n".join(lines)
