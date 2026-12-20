"use strict";

// ---------------------------------------------------------------------------
// Parameter schema and persistence
// ---------------------------------------------------------------------------

const STORAGE_PARAMS = "oak3d.params";
const STORAGE_PRESETS = "oak3d.presets";

const INVALID_SEARCH_RADIUS = 6;
const INVALID_MARK_HALF = 3;
const INVALID_COLOR = "#d946ef";
const INVALID_ALPHA = 0.55;

const DEFAULTS = {
  enabled: true,
  colormap: "turbo",
  lineWidth: 1.0,
  lineAlpha: 0.85,
  showPoints: false,
  pointSize: 1.5,
  showInvalid: true,
  background: "#0b0d10",
  minDepth: 300,
  maxDepth: 5000,
  gridCols: 96,
  discontinuity: 100,
  maxLink: 600,
  smoothing: 0,
  fov: 55,
  autoRotate: false,
  autoRotateSpeed: 0.35,
  renderFpsCap: 15,
  previews: true,
  confidence: 200,
  median: "KERNEL_7x7",
  speckle: true,
  temporalEnabled: true,
  temporalPersistency: "VALID_2_IN_LAST_4",
  temporalAlpha: 0.4,
  temporalDelta: 0,
  spatialEnabled: false,
  spatialHoleFillingRadius: 2,
  spatialAlpha: 0.5,
  spatialDelta: 0,
  spatialNumIterations: 1,
};

const ENUMS = {
  colormap: ["turbo", "viridis", "gray"],
  median: ["MEDIAN_OFF", "KERNEL_3x3", "KERNEL_5x5", "KERNEL_7x7"],
  temporalPersistency: [
    "PERSISTENCY_OFF",
    "VALID_8_OUT_OF_8",
    "VALID_2_IN_LAST_3",
    "VALID_2_IN_LAST_4",
    "VALID_2_OUT_OF_8",
    "VALID_1_IN_LAST_2",
    "VALID_1_IN_LAST_5",
    "VALID_1_IN_LAST_8",
  ],
};

const NUMERIC = {
  lineWidth: [0.25, 4, 0.25],
  lineAlpha: [0.1, 1, 0.05],
  pointSize: [1, 4, 0.5],
  minDepth: [0, 10000, 10],
  maxDepth: [100, 15000, 10],
  gridCols: [32, 160, 1],
  discontinuity: [0, 2000, 5],
  maxLink: [0, 5000, 10],
  smoothing: [0, 0.9, 0.05],
  fov: [20, 90, 1],
  autoRotateSpeed: [0.05, 1.5, 0.05],
  renderFpsCap: [1, 30, 1],
  confidence: [0, 255, 1],
  temporalAlpha: [0.1, 1, 0.05],
  temporalDelta: [0, 100, 1],
  spatialHoleFillingRadius: [0, 5, 1],
  spatialAlpha: [0.1, 1, 0.05],
  spatialDelta: [0, 100, 1],
  spatialNumIterations: [1, 5, 1],
};

const BOOLS = [
  "enabled",
  "showPoints",
  "autoRotate",
  "previews",
  "speckle",
  "showInvalid",
  "temporalEnabled",
  "spatialEnabled",
];
const GEOMETRY_KEYS = new Set([
  "gridCols",
  "minDepth",
  "maxDepth",
  "discontinuity",
  "maxLink",
  "smoothing",
]);
const DEPTH_KEYS = new Set([
  "confidence",
  "median",
  "speckle",
  "temporalEnabled",
  "temporalPersistency",
  "temporalAlpha",
  "temporalDelta",
  "spatialEnabled",
  "spatialHoleFillingRadius",
  "spatialAlpha",
  "spatialDelta",
  "spatialNumIterations",
]);

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function clamp(value, lo, hi) {
  return value < lo ? lo : value > hi ? hi : value;
}

function clamp01(value) {
  return clamp(value, 0, 1);
}

function enforceDepthOrder(target, keep) {
  if (target.minDepth <= target.maxDepth) return;
  if (keep === "max") target.minDepth = target.maxDepth;
  else target.maxDepth = target.minDepth;
}

function clampParams(input) {
  const source = input && typeof input === "object" ? input : {};
  const out = {};
  for (const key of Object.keys(DEFAULTS)) {
    out[key] = key in source ? source[key] : DEFAULTS[key];
  }
  for (const [key, spec] of Object.entries(NUMERIC)) {
    const [lo, hi, step] = spec;
    let value = Number(out[key]);
    if (!Number.isFinite(value)) value = DEFAULTS[key];
    value = clamp(value, lo, hi);
    value = Math.round(value / step) * step;
    value = clamp(Number(value.toFixed(4)), lo, hi);
    out[key] = value;
  }
  for (const [key, values] of Object.entries(ENUMS)) {
    if (!values.includes(out[key])) out[key] = DEFAULTS[key];
  }
  for (const key of BOOLS) {
    if (typeof out[key] !== "boolean") out[key] = DEFAULTS[key];
  }
  if (!/^#[0-9a-f]{6}$/i.test(String(out.background))) out.background = DEFAULTS.background;
  enforceDepthOrder(out, "min");
  return out;
}

function normalizeInto(target, input) {
  Object.assign(target, clampParams(input));
  return target;
}

function readJSON(key) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : null;
  } catch (err) {
    return null;
  }
}

function writeJSON(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch (err) {
    /* storage unavailable: parameters stay in memory */
  }
}

function loadParams() {
  return clampParams(readJSON(STORAGE_PARAMS));
}

function saveParams() {
  writeJSON(STORAGE_PARAMS, state.params);
}

function loadPresets() {
  const stored = readJSON(STORAGE_PRESETS);
  const presets = {};
  if (stored && typeof stored === "object" && !Array.isArray(stored)) {
    for (const [name, value] of Object.entries(stored)) {
      if (typeof name === "string" && name.trim()) presets[name] = clampParams(value);
    }
  }
  return presets;
}

function savePresets() {
  writeJSON(STORAGE_PRESETS, state.presets);
}

// ---------------------------------------------------------------------------
// DOM and state
// ---------------------------------------------------------------------------

const els = {
  view: document.getElementById("view"),
  viewOff: document.getElementById("view-off"),
  stage: document.getElementById("stage"),
  panel: document.getElementById("panel"),
  badge: document.getElementById("state-badge"),
  runtimeRenderer: document.getElementById("runtime-renderer"),
  runtimeGeometry: document.getElementById("runtime-geometry"),
  runtimeBuild: document.getElementById("runtime-build"),
  inputs: Array.from(document.querySelectorAll("[data-param]")),
  stabilizationInputs: Array.from(document.querySelectorAll("[data-stabilization]")),
  hudState: document.getElementById("hud-state"),
  hudRecv: document.getElementById("hud-recv"),
  hudSeq: document.getElementById("hud-seq"),
  hudRender: document.getElementById("hud-render"),
  hudVertices: document.getElementById("hud-vertices"),
  hudLinks: document.getElementById("hud-links"),
  hudCoverage: document.getElementById("hud-coverage"),
  hudInvalid: document.getElementById("hud-invalid"),
  hudDropped: document.getElementById("hud-dropped"),
  hudSync: document.getElementById("hud-sync"),
  hudHeld: document.getElementById("hud-held"),
  esp32Summary: document.getElementById("esp32-summary"),
  previews: document.getElementById("previews"),
  colorPreview: document.getElementById("color-preview"),
  depthPreview: document.getElementById("depth-preview"),
  presetSelect: document.getElementById("preset-select"),
  presetName: document.getElementById("preset-name"),
  statusError: document.getElementById("status-error"),
  statusFrameError: document.getElementById("status-frame-error"),
  statusMessage: document.getElementById("status-message"),
  devName: document.getElementById("dev-name"),
  devMxid: document.getElementById("dev-mxid"),
  devUsb: document.getElementById("dev-usb"),
  devDepthai: document.getElementById("dev-depthai"),
  devCameras: document.getElementById("dev-cameras"),
  devGrid: document.getElementById("dev-grid"),
  devIntrinsics: document.getElementById("dev-intrinsics"),
};

const state = {
  params: loadParams(),
  presets: loadPresets(),
  ws: null,
  wsBackoff: 500,
  packet: null,
  intrinsics: null,
  grid: null,
  device: null,
  helloIntrinsics: false,
  resyncedForRun: false,
  recvTimes: [],
  drawTimes: [],
  geometryDirty: true,
  drawDirty: true,
  geometry: null,
  smooth: null,
  smoothValid: null,
  smoothCols: 0,
  smoothPacket: null,
  stabilization: { validity_hold: 2 },
  stabilizationEditedAt: -1e9,
  depthEditedAt: -1e9,
  depthTimer: null,
  lastBuild: -1e9,
  lastHud: 0,
  view: { yaw: 0, pitch: 0.35, distance: 2.0, target: [0, 0, 2], needsReset: true },
  messageTimer: null,
  previewRetryTimer: null,
};

const params = state.params;
let ctx = null;
let renderer = null;
let wasmGeometry = null;
const thumbCanvas = document.createElement("canvas");
thumbCanvas.width = 160;
thumbCanvas.height = 90;
const thumbCtx = thumbCanvas.getContext("2d");
const thumbImage = thumbCtx.createImageData(160, 90);
const depthPrevCtx = els.depthPreview.getContext("2d");
depthPrevCtx.imageSmoothingEnabled = false;

// ---------------------------------------------------------------------------
// Colormaps
// ---------------------------------------------------------------------------

function buildTurbo() {
  const lut = new Array(256);
  for (let i = 0; i < 256; i += 1) {
    const t = i / 255;
    const t2 = t * t;
    const t3 = t2 * t;
    const t4 = t3 * t;
    const t5 = t4 * t;
    const r =
      0.13572138 + 4.6153926 * t - 42.66032258 * t2 + 132.13108234 * t3 -
      152.94239396 * t4 + 59.28637943 * t5;
    const g =
      0.09140261 + 2.19418839 * t + 4.84296658 * t2 - 14.18503333 * t3 +
      4.27729857 * t4 + 2.82956604 * t5;
    const b =
      0.1066733 + 12.64194608 * t - 60.58204836 * t2 + 110.36276771 * t3 -
      89.90310912 * t4 + 27.34824973 * t5;
    lut[i] = [
      Math.round(clamp01(r) * 255),
      Math.round(clamp01(g) * 255),
      Math.round(clamp01(b) * 255),
    ];
  }
  return lut;
}

const VIRIDIS_ANCHORS = [
  [68, 1, 84],
  [72, 26, 108],
  [64, 58, 135],
  [52, 94, 141],
  [41, 124, 142],
  [32, 144, 140],
  [34, 167, 132],
  [68, 190, 112],
  [121, 209, 81],
  [189, 222, 38],
  [253, 231, 37],
];

function buildViridis() {
  const lut = new Array(256);
  const last = VIRIDIS_ANCHORS.length - 1;
  for (let i = 0; i < 256; i += 1) {
    const t = (i / 255) * last;
    const i0 = Math.floor(t);
    const i1 = Math.min(last, i0 + 1);
    const f = t - i0;
    const a = VIRIDIS_ANCHORS[i0];
    const b = VIRIDIS_ANCHORS[i1];
    lut[i] = [
      Math.round(a[0] + (b[0] - a[0]) * f),
      Math.round(a[1] + (b[1] - a[1]) * f),
      Math.round(a[2] + (b[2] - a[2]) * f),
    ];
  }
  return lut;
}

function buildGray() {
  const lut = new Array(256);
  for (let i = 0; i < 256; i += 1) lut[i] = [i, i, i];
  return lut;
}

const LUTS = { turbo: buildTurbo(), viridis: buildViridis(), gray: buildGray() };

function cssColor(rgb) {
  return "rgb(" + rgb[0] + "," + rgb[1] + "," + rgb[2] + ")";
}

function colormapCss(name, t) {
  const lut = LUTS[name] || LUTS.turbo;
  return cssColor(lut[Math.round(clamp01(t) * 255)]);
}

// ---------------------------------------------------------------------------
// Packet parsing
// ---------------------------------------------------------------------------

const MAGIC = "W3D2";
const GRID_COLS = 160;
const GRID_ROWS = 90;
const MAX_COUNT = GRID_COLS * GRID_ROWS;
const MAX_LINKS = (GRID_COLS - 1) * GRID_ROWS + (GRID_ROWS - 1) * GRID_COLS;
const DEPTH_LEN = MAX_COUNT * 2;
const RGB_LEN = MAX_COUNT * 3;
const PACKET_META_FIELDS = [
  "sync_skew_us",
  "fresh_cells",
  "held_cells",
  "edge_rejected_cells",
  "sparse_cells",
];
const textDecoder = new TextDecoder();

function parsePacket(buffer) {
  if (buffer.byteLength < 8) return null;
  const headerStart = new DataView(buffer, 0, 8);
  if (textDecoder.decode(new Uint8Array(buffer, 0, 4)) !== MAGIC) return null;
  const headerLen = headerStart.getUint32(4, true);
  if (headerLen < 2 || headerLen % 4 !== 0 || 8 + headerLen > buffer.byteLength) return null;
  let header;
  try {
    header = JSON.parse(textDecoder.decode(new Uint8Array(buffer, 8, headerLen)));
  } catch (err) {
    return null;
  }
  if (!header || typeof header !== "object" || Array.isArray(header)) return null;
  if (header.cols !== GRID_COLS || header.rows !== GRID_ROWS) return null;
  if (header.depth_len !== DEPTH_LEN || header.rgb_len !== RGB_LEN) return null;
  for (const field of PACKET_META_FIELDS) {
    const value = header[field];
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return null;
  }
  const depthOffset = 8 + headerLen;
  if (depthOffset % 2 !== 0) return null;
  if (buffer.byteLength !== depthOffset + DEPTH_LEN + RGB_LEN) return null;
  return {
    header,
    depth: new DataView(buffer, depthOffset, DEPTH_LEN),
    rgb: new Uint8Array(buffer, depthOffset + DEPTH_LEN, RGB_LEN),
  };
}

function clearPacketView() {
  state.packet = null;
  state.geometryDirty = true;
  state.drawDirty = true;
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

function rebuildGeometry() {
  const packet = state.packet;
  const cols = Math.round(clamp(params.gridCols, 32, 160));
  const rows = Math.max(2, Math.round((cols * 90) / 160));
  const empty = {
    cols,
    rows,
    validCount: 0,
    verts: new Float32Array(0),
    valid: new Uint8Array(0),
    colors: new Uint8Array(0),
    zmm: new Float32Array(0),
    invalidVerts: new Float32Array(0),
    invalidCount: 0,
    links: { a: new Int32Array(0), b: new Int32Array(0), z: new Float32Array(0) },
    mean: [0, 0, 2],
    medianZ: 2,
  };

  if (!packet || !state.intrinsics || !state.intrinsics.fx || !state.intrinsics.fy) {
    state.geometry = empty;
    state.geometryDirty = false;
    if (renderer) renderer.setGeometry(empty);
    drawDepthThumb();
    return;
  }

  if (wasmGeometry) {
    try {
      const geo = rebuildGeometryWasm(packet, cols, rows);
      state.geometry = geo;
      state.geometryDirty = false;
      if (renderer) renderer.setGeometry(geo);
      if (state.view.needsReset) applyViewFromGeometry();
      drawDepthThumb();
      return;
    } catch (err) {
      wasmGeometry = null;
      state.smooth = null;
      state.smoothValid = null;
      state.smoothCols = 0;
      state.smoothPacket = null;
    }
  }

  const { fx, fy, cx, cy } = state.intrinsics;
  const colIdx = new Int32Array(cols);
  const rowIdx = new Int32Array(rows);
  for (let i = 0; i < cols; i += 1) {
    colIdx[i] = cols > 1 ? Math.round((i * (GRID_COLS - 1)) / (cols - 1)) : 0;
  }
  for (let j = 0; j < rows; j += 1) {
    rowIdx[j] = rows > 1 ? Math.round((j * (GRID_ROWS - 1)) / (rows - 1)) : 0;
  }

  const count = cols * rows;
  const verts = new Float32Array(count * 3);
  const valid = new Uint8Array(count);
  const colors = new Uint8Array(count * 3);
  const zmm = new Float32Array(count);

  const alpha = clamp(params.smoothing, 0, 0.9);
  const newFrame = state.smoothPacket !== packet;
  if (alpha <= 0) {
    state.smooth = null;
    state.smoothValid = null;
    state.smoothCols = 0;
    state.smoothPacket = null;
  } else if (!state.smooth || state.smoothCols !== cols || state.smooth.length !== count) {
    state.smooth = new Float32Array(count);
    state.smoothValid = new Uint8Array(count);
    state.smoothCols = cols;
    state.smoothPacket = null;
  }
  const smooth = alpha > 0 ? state.smooth : null;
  const prevValid = alpha > 0 ? state.smoothValid : null;

  let validCount = 0;
  for (let j = 0; j < rows; j += 1) {
    const sy = rowIdx[j];
    const v = sy * 4;
    for (let i = 0; i < cols; i += 1) {
      const sx = colIdx[i];
      const idx = j * cols + i;
      const srcCell = sy * GRID_COLS + sx;
      let z = packet.depth.getUint16(srcCell * 2, true);
      const ok = z !== 0 && z >= params.minDepth && z <= params.maxDepth;
      if (ok && smooth && prevValid[idx]) {
        z = newFrame ? alpha * smooth[idx] + (1 - alpha) * z : smooth[idx];
      }
      if (smooth && newFrame) {
        smooth[idx] = ok ? z : 0;
        prevValid[idx] = ok ? 1 : 0;
      }
      if (!ok) continue;
      valid[idx] = 1;
      zmm[idx] = z;
      verts[idx * 3] = ((sx * 4 - cx) * z) / fx / 1000;
      verts[idx * 3 + 1] = ((v - cy) * z) / fy / 1000;
      verts[idx * 3 + 2] = z / 1000;
      const src = (sy * GRID_COLS + sx) * 3;
      colors[idx * 3] = packet.rgb[src];
      colors[idx * 3 + 1] = packet.rgb[src + 1];
      colors[idx * 3 + 2] = packet.rgb[src + 2];
      validCount += 1;
    }
  }

  const provisionalZ = (i, j) => {
    for (let r = 1; r <= INVALID_SEARCH_RADIUS; r += 1) {
      const y0 = Math.max(0, j - r);
      const y1 = Math.min(rows - 1, j + r);
      const x0 = Math.max(0, i - r);
      const x1 = Math.min(cols - 1, i + r);
      for (let yy = y0; yy <= y1; yy += 1) {
        for (let xx = x0; xx <= x1; xx += 1) {
          if (Math.abs(yy - j) !== r && Math.abs(xx - i) !== r) continue;
          if (valid[yy * cols + xx]) return zmm[yy * cols + xx];
        }
      }
    }
    return 0;
  };

  const invalidVerts = new Float32Array(count * 3);
  let invalidCount = 0;
  for (let j = 0; j < rows; j += 1) {
    const rowV = rowIdx[j] * 4;
    for (let i = 0; i < cols; i += 1) {
      if (valid[j * cols + i]) continue;
      const pz = provisionalZ(i, j);
      if (pz <= 0) continue;
      const colX = colIdx[i];
      invalidVerts[invalidCount * 3] = ((colX * 4 - cx) * pz) / fx / 1000;
      invalidVerts[invalidCount * 3 + 1] = ((rowV - cy) * pz) / fy / 1000;
      invalidVerts[invalidCount * 3 + 2] = pz / 1000;
      invalidCount += 1;
    }
  }

  const la = [];
  const lb = [];
  const lz = [];
  const maxDiscontinuity = params.discontinuity;
  const maxLinkLength = params.maxLink;
  const addLink = (i0, i1) => {
    if (Math.abs(zmm[i0] - zmm[i1]) > maxDiscontinuity) return;
    const ax = verts[i0 * 3];
    const ay = verts[i0 * 3 + 1];
    const az = verts[i0 * 3 + 2];
    const bx = verts[i1 * 3];
    const by = verts[i1 * 3 + 1];
    const bz = verts[i1 * 3 + 2];
    const dx = bx - ax;
    const dy = by - ay;
    const dz = bz - az;
    if (Math.sqrt(dx * dx + dy * dy + dz * dz) * 1000 > maxLinkLength) return;
    la.push(i0);
    lb.push(i1);
    lz.push((az + bz) / 2);
  };
  for (let j = 0; j < rows; j += 1) {
    for (let i = 0; i < cols; i += 1) {
      const idx = j * cols + i;
      if (!valid[idx]) continue;
      if (i + 1 < cols && valid[idx + 1]) addLink(idx, idx + 1);
      if (j + 1 < rows && valid[idx + cols]) addLink(idx, idx + cols);
    }
  }

  let meanX = 0;
  let meanY = 0;
  let meanZ = 0;
  const zsamples = [];
  for (let idx = 0; idx < count; idx += 1) {
    if (!valid[idx]) continue;
    meanX += verts[idx * 3];
    meanY += verts[idx * 3 + 1];
    meanZ += verts[idx * 3 + 2];
    zsamples.push(zmm[idx]);
  }
  let mean = [0, 0, 2];
  let medianZ = 2;
  if (validCount > 0) {
    mean = [meanX / validCount, meanY / validCount, meanZ / validCount];
    zsamples.sort((a, b) => a - b);
    medianZ = zsamples[Math.floor(zsamples.length / 2)] / 1000;
  }

  if (smooth) state.smoothPacket = packet;
  state.geometry = {
    cols,
    rows,
    validCount,
    verts,
    valid,
    colors,
    zmm,
    invalidVerts,
    invalidCount,
    links: {
      a: Int32Array.from(la),
      b: Int32Array.from(lb),
      z: Float32Array.from(lz),
    },
    mean,
    medianZ,
  };
  state.geometryDirty = false;
  if (renderer) renderer.setGeometry(state.geometry);

  if (state.view.needsReset) applyViewFromGeometry();
  drawDepthThumb();
}

function refreshWasmViews(w) {
  if (w.views && w.buf === w.memory.buffer) return w.views;
  const buf = w.memory.buffer;
  const ex = w.exports;
  w.views = {
    depth: new Uint8Array(buf, ex.depth_ptr(), DEPTH_LEN),
    rgb: new Uint8Array(buf, ex.rgb_ptr(), RGB_LEN),
    verts: new Float32Array(buf, ex.verts_ptr(), MAX_COUNT * 3),
    valid: new Uint8Array(buf, ex.valid_ptr(), MAX_COUNT),
    colors: new Uint8Array(buf, ex.colors_ptr(), MAX_COUNT * 3),
    zmm: new Float32Array(buf, ex.zmm_ptr(), MAX_COUNT),
    invalidVerts: new Float32Array(buf, ex.invalid_verts_ptr(), MAX_COUNT * 3),
    linksA: new Int32Array(buf, ex.links_a_ptr(), MAX_LINKS),
    linksB: new Int32Array(buf, ex.links_b_ptr(), MAX_LINKS),
    linksZ: new Float32Array(buf, ex.links_z_ptr(), MAX_LINKS),
    mean: new Float64Array(buf, ex.mean_ptr(), 3),
  };
  w.buf = buf;
  return w.views;
}

function rebuildGeometryWasm(packet, cols, rows) {
  const w = wasmGeometry;
  let views = refreshWasmViews(w);
  views.depth.set(
    new Uint8Array(packet.depth.buffer, packet.depth.byteOffset, DEPTH_LEN)
  );
  if (w.packet !== packet) {
    views.rgb.set(packet.rgb);
    w.packet = packet;
  }
  const intr = state.intrinsics;
  const count = cols * rows;
  const alpha = clamp(params.smoothing, 0, 0.9);
  const newFrame = state.smoothPacket !== packet;
  let smoothReset = false;
  if (alpha <= 0) {
    state.smooth = null;
    state.smoothValid = null;
    state.smoothCols = 0;
    state.smoothPacket = null;
  } else if (!state.smooth || state.smoothCols !== cols || state.smooth.length !== count) {
    state.smooth = new Float32Array(count);
    state.smoothValid = new Uint8Array(count);
    state.smoothCols = cols;
    state.smoothPacket = null;
    smoothReset = true;
  }
  const linkCount = w.exports.build(
    cols,
    rows,
    intr.fx,
    intr.fy,
    intr.cx,
    intr.cy,
    params.minDepth,
    params.maxDepth,
    params.discontinuity,
    params.maxLink,
    alpha,
    newFrame ? 1 : 0,
    smoothReset ? 1 : 0,
  );
  views = refreshWasmViews(w);
  const validCount = w.exports.valid_count();
  const invalidCount = w.exports.invalid_count();
  const medianZ = w.exports.median_z();
  const mean = [views.mean[0], views.mean[1], views.mean[2]];
  if (alpha > 0) state.smoothPacket = packet;
  return {
    cols,
    rows,
    validCount,
    verts: views.verts.subarray(0, count * 3),
    valid: views.valid.subarray(0, count),
    colors: views.colors.subarray(0, count * 3),
    zmm: views.zmm.subarray(0, count),
    invalidVerts: views.invalidVerts.subarray(0, invalidCount * 3),
    invalidCount,
    links: {
      a: views.linksA.subarray(0, linkCount),
      b: views.linksB.subarray(0, linkCount),
      z: views.linksZ.subarray(0, linkCount),
    },
    mean,
    medianZ,
  };
}

function loadWasmGeometry() {
  if (typeof WebAssembly === "undefined" || typeof fetch !== "function") {
    els.runtimeGeometry.textContent = "js";
    return;
  }
  fetch("/geom.wasm", { cache: "no-store" })
    .then((resp) => {
      if (!resp.ok) throw new Error("HTTP " + resp.status);
      return resp.arrayBuffer();
    })
    .then((bytes) => WebAssembly.instantiate(bytes, {}))
    .then((result) => {
      const ex = result.instance.exports;
      if (!ex.memory) throw new Error("missing memory export");
      const w = { exports: ex, memory: ex.memory, views: null, buf: null, packet: null };
      refreshWasmViews(w);
      wasmGeometry = w;
      state.smooth = null;
      state.smoothValid = null;
      state.smoothCols = 0;
      state.smoothPacket = null;
      state.geometryDirty = true;
      state.drawDirty = true;
      els.runtimeGeometry.textContent = "wasm";
    })
    .catch(() => {
      wasmGeometry = null;
      els.runtimeGeometry.textContent = "js";
    });
}

// ---------------------------------------------------------------------------
// View and draw
// ---------------------------------------------------------------------------

function applyViewFromGeometry() {
  const geo = state.geometry;
  if (!geo || geo.validCount <= 0) return;
  state.view.target = [geo.mean[0], geo.mean[1], geo.mean[2]];
  state.view.distance = clamp(2.2 * geo.medianZ, 0.5, 20);
  state.view.yaw = 0;
  state.view.pitch = 0.35;
  state.view.needsReset = false;
}

function resetView() {
  state.view.needsReset = true;
  applyViewFromGeometry();
  state.drawDirty = true;
}

function normalize3(v) {
  const len = Math.hypot(v[0], v[1], v[2]);
  if (!len) return [0, 0, 0];
  return [v[0] / len, v[1] / len, v[2] / len];
}

function cross3(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}

function dot3(a, b) {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function cameraBasis() {
  const view = state.view;
  const cp = Math.cos(view.pitch);
  const sp = Math.sin(view.pitch);
  const cy = Math.cos(view.yaw);
  const sy = Math.sin(view.yaw);
  const dir = [sy * cp, -sp, -cy * cp];
  const eye = [
    view.target[0] + view.distance * dir[0],
    view.target[1] + view.distance * dir[1],
    view.target[2] + view.distance * dir[2],
  ];
  const forward = [-dir[0], -dir[1], -dir[2]];
  let right = cross3(forward, [0, -1, 0]);
  if (Math.hypot(right[0], right[1], right[2]) < 1e-6) right = [1, 0, 0];
  right = normalize3(right);
  const up = cross3(right, forward);
  return { eye, forward, right, up };
}

function draw() {
  if (renderer && renderer.kind === "webgl2") {
    renderer.draw();
    return;
  }
  drawCanvas2D();
}

function drawCanvas2D() {
  const canvas = els.view;
  const rect = canvas.getBoundingClientRect();
  const cssW = Math.max(1, rect.width);
  const cssH = Math.max(1, rect.height);
  const dpr = window.devicePixelRatio || 1;
  const bw = Math.round(cssW * dpr);
  const bh = Math.round(cssH * dpr);
  if (canvas.width !== bw || canvas.height !== bh) {
    canvas.width = bw;
    canvas.height = bh;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.globalAlpha = 1;
  ctx.fillStyle = params.background;
  ctx.fillRect(0, 0, cssW, cssH);

  if (!params.enabled) {
    ctx.fillStyle = "rgba(221, 227, 234, 0.7)";
    ctx.font = "600 20px system-ui, sans-serif";
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText("Wireframe off", cssW / 2, cssH / 2);
    return;
  }

  const geo = state.geometry;
  if (!geo || !geo.validCount) return;

  const { eye, forward, right, up } = cameraBasis();
  const count = geo.cols * geo.rows;
  const sx = new Float32Array(count);
  const sy2 = new Float32Array(count);
  const zc = new Float32Array(count);
  const visible = new Uint8Array(count);
  const f = (0.5 * cssW) / Math.tan((params.fov * Math.PI) / 360);
  const halfW = cssW / 2;
  const halfH = cssH / 2;

  for (let idx = 0; idx < count; idx += 1) {
    if (!geo.valid[idx]) continue;
    const px = geo.verts[idx * 3] - eye[0];
    const py = geo.verts[idx * 3 + 1] - eye[1];
    const pz = geo.verts[idx * 3 + 2] - eye[2];
    const z = px * forward[0] + py * forward[1] + pz * forward[2];
    if (z <= 0.05) continue;
    const x = px * right[0] + py * right[1] + pz * right[2];
    const y = px * up[0] + py * up[1] + pz * up[2];
    sx[idx] = halfW + (f * x) / z;
    sy2[idx] = halfH - (f * y) / z;
    zc[idx] = z;
    visible[idx] = 1;
  }

  if (params.showInvalid && geo.invalidCount) {
    const half = INVALID_MARK_HALF;
    ctx.globalAlpha = INVALID_ALPHA;
    ctx.strokeStyle = INVALID_COLOR;
    ctx.lineWidth = 1;
    ctx.beginPath();
    let marks = 0;
    for (let k = 0; k < geo.invalidCount; k += 1) {
      const px = geo.invalidVerts[k * 3] - eye[0];
      const py = geo.invalidVerts[k * 3 + 1] - eye[1];
      const pz = geo.invalidVerts[k * 3 + 2] - eye[2];
      const z = px * forward[0] + py * forward[1] + pz * forward[2];
      if (z <= 0.05) continue;
      const x = px * right[0] + py * right[1] + pz * right[2];
      const y = px * up[0] + py * up[1] + pz * up[2];
      const mx = halfW + (f * x) / z;
      const my = halfH - (f * y) / z;
      ctx.moveTo(mx - half, my - half);
      ctx.lineTo(mx + half, my + half);
      ctx.moveTo(mx + half, my - half);
      ctx.lineTo(mx - half, my + half);
      marks += 1;
    }
    if (marks) ctx.stroke();
  }

  const zmin = Math.min(params.minDepth, params.maxDepth) / 1000;
  const zmax = Math.max(params.minDepth, params.maxDepth) / 1000;
  const zspan = Math.max(1e-6, zmax - zmin);
  const links = geo.links;
  const linkCount = links.a.length;

  ctx.lineWidth = params.lineWidth;
  ctx.lineCap = "round";
  ctx.globalAlpha = params.lineAlpha;

  // Two independent keys: view depth orders the paint (farthest first), metric
  // depth picks the color, so the wireframe matches drawDepthThumb().
  const buckets = Array.from({ length: 32 }, () => null);
  for (let l = 0; l < linkCount; l += 1) {
    const a = links.a[l];
    const b = links.b[l];
    if (!visible[a] || !visible[b]) continue;
    const vb = clamp(Math.floor((((zc[a] + zc[b]) / 2 - zmin) / zspan) * 32), 0, 31);
    const cb = clamp(Math.floor(((links.z[l] - zmin) / zspan) * 32), 0, 31);
    let group = buckets[vb];
    if (!group) {
      group = new Map();
      buckets[vb] = group;
    }
    let list = group.get(cb);
    if (!list) {
      list = [];
      group.set(cb, list);
    }
    list.push(l);
  }
  for (let vb = 31; vb >= 0; vb -= 1) {
    const group = buckets[vb];
    if (!group) continue;
    for (const [cb, list] of group) {
      const t = 1 - (cb + 0.5) / 32;
      ctx.strokeStyle = colormapCss(params.colormap, t);
      ctx.beginPath();
      for (const l of list) {
        const a = links.a[l];
        const b = links.b[l];
        ctx.moveTo(sx[a], sy2[a]);
        ctx.lineTo(sx[b], sy2[b]);
      }
      ctx.stroke();
    }
  }

  if (params.showPoints) drawPoints(geo, sx, sy2, zc, visible, count, zmin, zspan);
  ctx.globalAlpha = 1;
}

function drawPoints(geo, sx, sy2, zc, visible, count, zmin, zspan) {
  const size = clamp(params.pointSize, 1, 4);
  const half = size / 2;
  ctx.globalAlpha = 1;
  const buckets = Array.from({ length: 32 }, () => null);
  for (let idx = 0; idx < count; idx += 1) {
    if (!visible[idx]) continue;
    const vb = clamp(Math.floor(((zc[idx] - zmin) / zspan) * 32), 0, 31);
    const cb = clamp(Math.floor((((geo.zmm[idx] / 1000) - zmin) / zspan) * 32), 0, 31);
    let group = buckets[vb];
    if (!group) {
      group = new Map();
      buckets[vb] = group;
    }
    let list = group.get(cb);
    if (!list) {
      list = [];
      group.set(cb, list);
    }
    list.push(idx);
  }
  for (let vb = 31; vb >= 0; vb -= 1) {
    const group = buckets[vb];
    if (!group) continue;
    for (const [cb, list] of group) {
      ctx.fillStyle = colormapCss(params.colormap, 1 - (cb + 0.5) / 32);
      for (const idx of list) {
        ctx.fillRect(sx[idx] - half, sy2[idx] - half, size, size);
      }
    }
  }
}

function drawDepthThumb() {
  if (!params.previews) return;
  const zmin = Math.min(params.minDepth, params.maxDepth);
  const zmax = Math.max(params.minDepth, params.maxDepth);
  const span = Math.max(1, zmax - zmin);
  const data = thumbImage.data;
  if (!params.enabled || !state.packet) {
    for (let o = 0; o < data.length; o += 4) {
      data[o] = 0;
      data[o + 1] = 0;
      data[o + 2] = 0;
      data[o + 3] = 255;
    }
  } else {
    const depth = state.packet.depth;
    for (let idx = 0; idx < GRID_COLS * GRID_ROWS; idx += 1) {
      const z = depth.getUint16(idx * 2, true);
      const o = idx * 4;
      if (z === 0) {
        data[o] = 0;
        data[o + 1] = 0;
        data[o + 2] = 0;
        data[o + 3] = 255;
        continue;
      }
      const t = 1 - clamp01((z - zmin) / span);
      const rgb = LUTS.turbo[Math.round(t * 255)];
      data[o] = rgb[0];
      data[o + 1] = rgb[1];
      data[o + 2] = rgb[2];
      data[o + 3] = 255;
    }
  }
  thumbCtx.putImageData(thumbImage, 0, 0);
  depthPrevCtx.imageSmoothingEnabled = false;
  depthPrevCtx.drawImage(thumbCanvas, 0, 0, els.depthPreview.width, els.depthPreview.height);
}

// ---------------------------------------------------------------------------
// WebGL2 renderer
// ---------------------------------------------------------------------------

const LINE_VS = `#version 300 es
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 bPos;
layout(location=2) in float aZ;
uniform vec3 uEye, uFwd, uRight, uUp;
uniform vec4 uView;
uniform vec2 uDepthRange;
uniform vec4 uLut[32];
out vec4 vColor;
void main(){
  vec3 ra = aPos - uEye;
  vec3 rb = bPos - uEye;
  float za = dot(ra, uFwd);
  float zb = dot(rb, uFwd);
  if (za <= 0.05 || zb <= 0.05) {
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    vColor = vec4(0.0);
    return;
  }
  float hw = uView.x * 0.5;
  float hh = uView.y * 0.5;
  float f = uView.z;
  float lw = uView.w;
  vec2 pa = vec2(hw + f * dot(ra, uRight) / za, hh - f * dot(ra, uUp) / za);
  vec2 pb = vec2(hw + f * dot(rb, uRight) / zb, hh - f * dot(rb, uUp) / zb);
  vec2 d = pb - pa;
  float dl = length(d);
  vec2 dir = dl > 0.0001 ? d / dl : vec2(1.0, 0.0);
  vec2 n = vec2(-dir.y, dir.x);
  pa -= dir * (lw * 0.5);
  pb += dir * (lw * 0.5);
  float t = (gl_VertexID == 0 || gl_VertexID == 1 || gl_VertexID == 4) ? 0.0 : 1.0;
  float s = (gl_VertexID == 0 || gl_VertexID == 2 || gl_VertexID == 3) ? -1.0 : 1.0;
  vec2 p = mix(pa, pb, t) + n * (s * lw * 0.5);
  gl_Position = vec4(p.x / hw - 1.0, 1.0 - p.y / hh, 0.0, 1.0);
  float zmin = uDepthRange.x;
  float zspan = max(1e-6, uDepthRange.y - uDepthRange.x);
  int cb = int(clamp(floor((aZ - zmin) / zspan * 32.0), 0.0, 31.0));
  vColor = uLut[cb];
}`;

const LINE_FS = `#version 300 es
precision mediump float;
in vec4 vColor;
uniform float uAlpha;
out vec4 outColor;
void main(){ outColor = vec4(vColor.rgb, uAlpha); }`;

const POINT_VS = `#version 300 es
layout(location=0) in vec3 aPos;
uniform vec3 uEye, uFwd, uRight, uUp;
uniform vec4 uView;
uniform vec2 uDepthRange;
uniform vec4 uLut[32];
out vec3 vColor;
void main(){
  vec3 r = aPos - uEye;
  float z = dot(r, uFwd);
  if (z <= 0.05) {
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    vColor = vec3(0.0);
    return;
  }
  float hw = uView.x * 0.5;
  float hh = uView.y * 0.5;
  float f = uView.z;
  float ps = uView.w;
  vec2 c = vec2(hw + f * dot(r, uRight) / z, hh - f * dot(r, uUp) / z);
  int vi = gl_VertexID;
  vec2 corner = vec2(
    (vi == 2 || vi == 3 || vi == 5) ? 1.0 : -1.0,
    (vi == 1 || vi == 3 || vi == 4) ? 1.0 : -1.0
  );
  vec2 p = c + corner * (ps * 0.5);
  gl_Position = vec4(p.x / hw - 1.0, 1.0 - p.y / hh, 0.0, 1.0);
  float zmin = uDepthRange.x;
  float zspan = max(1e-6, uDepthRange.y - uDepthRange.x);
  int cb = int(clamp(floor((aPos.z - zmin) / zspan * 32.0), 0.0, 31.0));
  vColor = uLut[cb].rgb;
}`;

const POINT_FS = `#version 300 es
precision mediump float;
in vec3 vColor;
out vec4 outColor;
void main(){ outColor = vec4(vColor, 1.0); }`;

const INVALID_VS = `#version 300 es
layout(location=0) in vec3 aPos;
uniform vec3 uEye, uFwd, uRight, uUp;
uniform vec4 uView;
uniform float uMarkSize;
out vec2 vUv;
void main(){
  vec3 r = aPos - uEye;
  float z = dot(r, uFwd);
  if (z <= 0.05) {
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    vUv = vec2(0.0);
    return;
  }
  float hw = uView.x * 0.5;
  float hh = uView.y * 0.5;
  float f = uView.z;
  vec2 c = vec2(hw + f * dot(r, uRight) / z, hh - f * dot(r, uUp) / z);
  int vi = gl_VertexID;
  vec2 corner = vec2(
    (vi == 2 || vi == 3 || vi == 5) ? 1.0 : -1.0,
    (vi == 1 || vi == 3 || vi == 4) ? 1.0 : -1.0
  );
  vec2 p = c + corner * (uMarkSize * 0.5);
  gl_Position = vec4(p.x / hw - 1.0, 1.0 - p.y / hh, 0.0, 1.0);
  vUv = (corner + 1.0) * 0.5;
}`;

const INVALID_FS = `#version 300 es
precision mediump float;
in vec2 vUv;
uniform float uAlpha;
out vec4 outColor;
void main(){
  vec2 p = (vUv - 0.5) * 7.0;
  float d = min(abs(p.y - p.x), abs(p.y + p.x)) * 0.70710678;
  if (d > 0.5) discard;
  outColor = vec4(0.8509804, 0.2745098, 0.9372549, uAlpha);
}`;

function compileShader(gl, type, source) {
  const shader = gl.createShader(type);
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    const info = gl.getShaderInfoLog(shader);
    gl.deleteShader(shader);
    throw new Error("shader compile failed: " + info);
  }
  return shader;
}

function createProgram(gl, vsSource, fsSource) {
  const vs = compileShader(gl, gl.VERTEX_SHADER, vsSource);
  const fs = compileShader(gl, gl.FRAGMENT_SHADER, fsSource);
  const program = gl.createProgram();
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    const info = gl.getProgramInfoLog(program);
    gl.deleteProgram(program);
    throw new Error("program link failed: " + info);
  }
  return program;
}

function hexToRgb(hex) {
  const value = parseInt(String(hex || "#0b0d10").slice(1), 16);
  return [((value >> 16) & 255) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255];
}

function createWebGLRenderer(canvas) {
  const gl = canvas.getContext("webgl2", {
    antialias: false,
    alpha: false,
    depth: false,
    stencil: false,
    preserveDrawingBuffer: false,
    powerPreference: "high-performance",
  });
  if (!gl) return null;

  let lineProgram;
  let pointProgram;
  let invalidProgram;
  try {
    lineProgram = createProgram(gl, LINE_VS, LINE_FS);
    pointProgram = createProgram(gl, POINT_VS, POINT_FS);
    invalidProgram = createProgram(gl, INVALID_VS, INVALID_FS);
  } catch (err) {
    return null;
  }

  const lu = {
    eye: gl.getUniformLocation(lineProgram, "uEye"),
    fwd: gl.getUniformLocation(lineProgram, "uFwd"),
    right: gl.getUniformLocation(lineProgram, "uRight"),
    up: gl.getUniformLocation(lineProgram, "uUp"),
    view: gl.getUniformLocation(lineProgram, "uView"),
    depthRange: gl.getUniformLocation(lineProgram, "uDepthRange"),
    alpha: gl.getUniformLocation(lineProgram, "uAlpha"),
    lut: gl.getUniformLocation(lineProgram, "uLut"),
  };
  const pu = {
    eye: gl.getUniformLocation(pointProgram, "uEye"),
    fwd: gl.getUniformLocation(pointProgram, "uFwd"),
    right: gl.getUniformLocation(pointProgram, "uRight"),
    up: gl.getUniformLocation(pointProgram, "uUp"),
    view: gl.getUniformLocation(pointProgram, "uView"),
    depthRange: gl.getUniformLocation(pointProgram, "uDepthRange"),
    lut: gl.getUniformLocation(pointProgram, "uLut"),
  };
  const iu = {
    eye: gl.getUniformLocation(invalidProgram, "uEye"),
    fwd: gl.getUniformLocation(invalidProgram, "uFwd"),
    right: gl.getUniformLocation(invalidProgram, "uRight"),
    up: gl.getUniformLocation(invalidProgram, "uUp"),
    view: gl.getUniformLocation(invalidProgram, "uView"),
    markSize: gl.getUniformLocation(invalidProgram, "uMarkSize"),
    alpha: gl.getUniformLocation(invalidProgram, "uAlpha"),
  };

  const lineVao = gl.createVertexArray();
  const lineVbo = gl.createBuffer();
  gl.bindVertexArray(lineVao);
  gl.bindBuffer(gl.ARRAY_BUFFER, lineVbo);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 28, 0);
  gl.vertexAttribDivisor(0, 1);
  gl.enableVertexAttribArray(1);
  gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 28, 12);
  gl.vertexAttribDivisor(1, 1);
  gl.enableVertexAttribArray(2);
  gl.vertexAttribPointer(2, 1, gl.FLOAT, false, 28, 24);
  gl.vertexAttribDivisor(2, 1);

  const pointVao = gl.createVertexArray();
  const pointVbo = gl.createBuffer();
  gl.bindVertexArray(pointVao);
  gl.bindBuffer(gl.ARRAY_BUFFER, pointVbo);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 12, 0);
  gl.vertexAttribDivisor(0, 1);

  const invalidVao = gl.createVertexArray();
  const invalidVbo = gl.createBuffer();
  gl.bindVertexArray(invalidVao);
  gl.bindBuffer(gl.ARRAY_BUFFER, invalidVbo);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 12, 0);
  gl.vertexAttribDivisor(0, 1);
  gl.bindVertexArray(null);

  const lineScratch = new Float32Array(MAX_LINKS * 7);
  const pointScratch = new Float32Array(MAX_COUNT * 3);
  const lutScratch = new Float32Array(32 * 4);
  const emptyFloats = lineScratch.subarray(0, 0);
  let lineCount = 0;
  let pointCount = 0;
  let invalidCount = 0;

  function setGeometry(geo) {
    gl.bindBuffer(gl.ARRAY_BUFFER, lineVbo);
    if (geo && geo.links && geo.links.a.length) {
      const links = geo.links;
      const verts = geo.verts;
      const count = links.a.length;
      for (let l = 0; l < count; l += 1) {
        const a = links.a[l] * 3;
        const b = links.b[l] * 3;
        const o = l * 7;
        lineScratch[o] = verts[a];
        lineScratch[o + 1] = verts[a + 1];
        lineScratch[o + 2] = verts[a + 2];
        lineScratch[o + 3] = verts[b];
        lineScratch[o + 4] = verts[b + 1];
        lineScratch[o + 5] = verts[b + 2];
        lineScratch[o + 6] = links.z[l];
      }
      lineCount = count;
      gl.bufferData(gl.ARRAY_BUFFER, lineScratch.subarray(0, count * 7), gl.DYNAMIC_DRAW);
    } else {
      lineCount = 0;
      gl.bufferData(gl.ARRAY_BUFFER, emptyFloats, gl.DYNAMIC_DRAW);
    }

    gl.bindBuffer(gl.ARRAY_BUFFER, pointVbo);
    if (geo && geo.valid && geo.validCount > 0) {
      const count = geo.cols * geo.rows;
      const verts = geo.verts;
      const valid = geo.valid;
      let pi = 0;
      for (let idx = 0; idx < count; idx += 1) {
        if (!valid[idx]) continue;
        const o = idx * 3;
        const d = pi * 3;
        pointScratch[d] = verts[o];
        pointScratch[d + 1] = verts[o + 1];
        pointScratch[d + 2] = verts[o + 2];
        pi += 1;
      }
      pointCount = pi;
      gl.bufferData(gl.ARRAY_BUFFER, pointScratch.subarray(0, pi * 3), gl.DYNAMIC_DRAW);
    } else {
      pointCount = 0;
      gl.bufferData(gl.ARRAY_BUFFER, emptyFloats, gl.DYNAMIC_DRAW);
    }

    gl.bindBuffer(gl.ARRAY_BUFFER, invalidVbo);
    if (geo && geo.invalidCount > 0) {
      invalidCount = geo.invalidCount;
      gl.bufferData(
        gl.ARRAY_BUFFER,
        geo.invalidVerts.subarray(0, invalidCount * 3),
        gl.DYNAMIC_DRAW,
      );
    } else {
      invalidCount = 0;
      gl.bufferData(gl.ARRAY_BUFFER, emptyFloats, gl.DYNAMIC_DRAW);
    }
  }

  function draw() {
    const rect = canvas.getBoundingClientRect();
    const cssW = Math.max(1, rect.width);
    const cssH = Math.max(1, rect.height);
    const dpr = window.devicePixelRatio || 1;
    const bw = Math.round(cssW * dpr);
    const bh = Math.round(cssH * dpr);
    if (canvas.width !== bw || canvas.height !== bh) {
      canvas.width = bw;
      canvas.height = bh;
    }
    gl.viewport(0, 0, bw, bh);
    const bg = hexToRgb(params.background);
    gl.clearColor(bg[0], bg[1], bg[2], 1);
    gl.clear(gl.COLOR_BUFFER_BIT);

    if (!params.enabled) {
      if (els.viewOff) els.viewOff.hidden = false;
      return;
    }
    if (els.viewOff) els.viewOff.hidden = true;

    const geo = state.geometry;
    if (!geo) return;

    const { eye, forward, right, up } = cameraBasis();
    const f = (0.5 * bw) / Math.tan((params.fov * Math.PI) / 360);
    const dmin = Math.min(params.minDepth, params.maxDepth) / 1000;
    const dmax = Math.max(params.minDepth, params.maxDepth) / 1000;
    const lut = LUTS[params.colormap] || LUTS.turbo;
    for (let cb = 0; cb < 32; cb += 1) {
      const t = 1 - (cb + 0.5) / 32;
      const rgb = lut[Math.round(clamp01(t) * 255)];
      const o = cb * 4;
      lutScratch[o] = rgb[0] / 255;
      lutScratch[o + 1] = rgb[1] / 255;
      lutScratch[o + 2] = rgb[2] / 255;
      lutScratch[o + 3] = 1;
    }

    gl.disable(gl.DEPTH_TEST);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);

    if (params.showInvalid && invalidCount > 0) {
      gl.useProgram(invalidProgram);
      gl.uniform3f(iu.eye, eye[0], eye[1], eye[2]);
      gl.uniform3f(iu.fwd, forward[0], forward[1], forward[2]);
      gl.uniform3f(iu.right, right[0], right[1], right[2]);
      gl.uniform3f(iu.up, up[0], up[1], up[2]);
      gl.uniform4f(iu.view, bw, bh, f, 0);
      gl.uniform1f(iu.markSize, (2 * INVALID_MARK_HALF + 1) * dpr);
      gl.uniform1f(iu.alpha, INVALID_ALPHA);
      gl.bindVertexArray(invalidVao);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, invalidCount);
    }

    if (lineCount > 0) {
      gl.useProgram(lineProgram);
      gl.uniform3f(lu.eye, eye[0], eye[1], eye[2]);
      gl.uniform3f(lu.fwd, forward[0], forward[1], forward[2]);
      gl.uniform3f(lu.right, right[0], right[1], right[2]);
      gl.uniform3f(lu.up, up[0], up[1], up[2]);
      gl.uniform4f(lu.view, bw, bh, f, params.lineWidth * dpr);
      gl.uniform2f(lu.depthRange, dmin, dmax);
      gl.uniform1f(lu.alpha, params.lineAlpha);
      gl.uniform4fv(lu.lut, lutScratch);
      gl.bindVertexArray(lineVao);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, lineCount);
    }

    if (params.showPoints && pointCount > 0) {
      gl.useProgram(pointProgram);
      gl.uniform3f(pu.eye, eye[0], eye[1], eye[2]);
      gl.uniform3f(pu.fwd, forward[0], forward[1], forward[2]);
      gl.uniform3f(pu.right, right[0], right[1], right[2]);
      gl.uniform3f(pu.up, up[0], up[1], up[2]);
      gl.uniform4f(pu.view, bw, bh, f, clamp(params.pointSize, 1, 4) * dpr);
      gl.uniform2f(pu.depthRange, dmin, dmax);
      gl.uniform4fv(pu.lut, lutScratch);
      gl.bindVertexArray(pointVao);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, pointCount);
    }
    gl.bindVertexArray(null);
  }

  function snapshot(callback) {
    const w = canvas.width;
    const h = canvas.height;
    const pixels = new Uint8Array(w * h * 4);
    gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    const flipped = new Uint8ClampedArray(w * h * 4);
    const rowBytes = w * 4;
    for (let y = 0; y < h; y += 1) {
      const src = (h - 1 - y) * rowBytes;
      flipped.set(pixels.subarray(src, src + rowBytes), y * rowBytes);
    }
    const out = document.createElement("canvas");
    out.width = w;
    out.height = h;
    const octx = out.getContext("2d");
    octx.putImageData(new ImageData(flipped, w, h), 0, 0);
    if (!params.enabled) {
      const dpr = window.devicePixelRatio || 1;
      octx.fillStyle = "rgba(221, 227, 234, 0.7)";
      octx.font = "600 " + 20 * dpr + "px system-ui, sans-serif";
      octx.textAlign = "center";
      octx.textBaseline = "middle";
      octx.fillText("Wireframe off", w / 2, h / 2);
    }
    out.toBlob(callback, "image/png");
  }

  return { kind: "webgl2", setGeometry, draw, snapshot };
}

function initRenderer() {
  const forced = new URLSearchParams(location.search).get("renderer");
  if (forced !== "canvas2d" && typeof WebGL2RenderingContext !== "undefined") {
    const glr = createWebGLRenderer(els.view);
    if (glr) {
      renderer = glr;
      els.runtimeRenderer.textContent = renderer.kind;
      return;
    }
    const fresh = els.view.cloneNode(false);
    els.view.replaceWith(fresh);
    els.view = fresh;
  }
  ctx = els.view.getContext("2d");
  renderer = {
    kind: "canvas2d",
    setGeometry() {},
    draw() {
      drawCanvas2D();
    },
  };
  els.runtimeRenderer.textContent = renderer.kind;
}

function renderBuild(info) {
  const commit = info && info.build && info.build.commit;
  els.runtimeBuild.textContent = commit || "unknown";
}

// ---------------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------------

function sendJSON(message) {
  const ws = state.ws;
  if (ws && ws.readyState === WebSocket.OPEN) {
    try {
      ws.send(JSON.stringify(message));
    } catch (err) {
      /* socket closing */
    }
  }
}

function sendEnable() {
  sendJSON({ type: "enable", value: params.enabled });
}

function refreshPreview() {
  if (state.previewRetryTimer) {
    clearTimeout(state.previewRetryTimer);
    state.previewRetryTimer = null;
  }
  if (!params.previews) return;
  els.colorPreview.src = "/preview.mjpg?t=" + Date.now();
}

function schedulePreviewRetry() {
  if (state.previewRetryTimer) return;
  state.previewRetryTimer = setTimeout(() => {
    state.previewRetryTimer = null;
    refreshPreview();
  }, 1000);
}

function sendDepthConfig() {
  sendJSON({
    type: "depth_config",
    confidence: params.confidence,
    median: params.median,
    speckle: params.speckle,
    temporal: {
      enabled: params.temporalEnabled,
      persistency: params.temporalPersistency,
      alpha: params.temporalAlpha,
      delta: params.temporalDelta,
    },
    spatial: {
      enabled: params.spatialEnabled,
      hole_filling_radius: params.spatialHoleFillingRadius,
      alpha: params.spatialAlpha,
      delta: params.spatialDelta,
      num_iterations: params.spatialNumIterations,
    },
  });
}

function scheduleDepthSend() {
  state.depthEditedAt = performance.now();
  clearTimeout(state.depthTimer);
  state.depthTimer = setTimeout(() => {
    state.depthTimer = null;
    sendDepthConfig();
  }, 150);
}

function sendStabilizationConfig() {
  sendJSON({
    type: "stabilization_config",
    validity_hold: state.stabilization.validity_hold,
  });
}

function connectWS() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  let ws;
  try {
    ws = new WebSocket(proto + "//" + location.host + "/ws");
  } catch (err) {
    setTimeout(connectWS, state.wsBackoff);
    return;
  }
  ws.binaryType = "arraybuffer";
  state.ws = ws;

  ws.onopen = () => {
    state.wsBackoff = 500;
    clearPacketView();
    sendEnable();
    refreshPreview();
  };

  ws.onmessage = (event) => {
    if (typeof event.data === "string") {
      handleHello(event.data);
      return;
    }
    const packet = parsePacket(event.data);
    if (!packet) {
      setMessage("invalid packet received");
      return;
    }
    state.packet = packet;
    state.recvTimes.push(performance.now());
    state.geometryDirty = true;
  };

  ws.onclose = () => {
    if (state.ws === ws) state.ws = null;
    clearPacketView();
    const delay = state.wsBackoff;
    state.wsBackoff = Math.min(5000, state.wsBackoff * 2);
    setTimeout(connectWS, delay);
  };

  ws.onerror = () => {
    try {
      ws.close();
    } catch (err) {
      /* already closed */
    }
  };
}

function handleHello(text) {
  let hello;
  try {
    hello = JSON.parse(text);
  } catch (err) {
    setMessage("invalid hello message");
    return;
  }
  if (!hello || hello.protocol !== 2) {
    setMessage("protocol mismatch: server says " + (hello && hello.protocol));
    return;
  }
  state.helloIntrinsics = Boolean(hello.intrinsics);
  state.intrinsics = hello.intrinsics || null;
  state.grid = hello.grid || null;
  state.device = hello.device || null;
  setBadge(hello.state);
  setErrors(hello.error, hello.frame_error);
  renderBuild(hello);
  renderDevice(hello);
  adoptDepthConfig(hello.depth_config);
  adoptStabilization(hello.stabilization);
  state.geometryDirty = true;
}

function adoptDepthConfig(cfg) {
  if (!cfg || typeof cfg !== "object") return;
  if (performance.now() - state.depthEditedAt < 500) return;
  if ("confidence" in cfg) params.confidence = cfg.confidence;
  if ("median" in cfg) params.median = cfg.median;
  if ("speckle" in cfg) params.speckle = cfg.speckle;
  const temporal = cfg.temporal;
  if (temporal && typeof temporal === "object") {
    if ("enabled" in temporal) params.temporalEnabled = temporal.enabled;
    if ("persistency" in temporal) params.temporalPersistency = temporal.persistency;
    if ("alpha" in temporal) params.temporalAlpha = temporal.alpha;
    if ("delta" in temporal) params.temporalDelta = temporal.delta;
  }
  const spatial = cfg.spatial;
  if (spatial && typeof spatial === "object") {
    if ("enabled" in spatial) params.spatialEnabled = spatial.enabled;
    if ("hole_filling_radius" in spatial) {
      params.spatialHoleFillingRadius = spatial.hole_filling_radius;
    }
    if ("alpha" in spatial) params.spatialAlpha = spatial.alpha;
    if ("delta" in spatial) params.spatialDelta = spatial.delta;
    if ("num_iterations" in spatial) params.spatialNumIterations = spatial.num_iterations;
  }
  normalizeInto(params, params);
  syncUI();
  saveParams();
}

function adoptStabilization(cfg) {
  if (!cfg || typeof cfg !== "object") return;
  if (performance.now() - state.stabilizationEditedAt < 500) return;
  if ("validity_hold" in cfg) {
    const value = Number(cfg.validity_hold);
    if (Number.isFinite(value)) {
      state.stabilization.validity_hold = clamp(Math.round(value), 0, 5);
    }
  }
  syncUI();
}

async function pollHealth() {
  try {
    const resp = await fetch("/healthz", { cache: "no-store" });
    if (!resp.ok) throw new Error("HTTP " + resp.status);
    const health = await resp.json();
    setBadge(health.state);
    setErrors(health.error, health.frame_error);
    if (health.device) state.device = health.device;
    if (health.grid) state.grid = health.grid;
    renderBuild(health);
    renderDevice(health);
    renderEsp32(health.esp32);
    adoptDepthConfig(health.depth_config);
    adoptStabilization(health.stabilization);
    if (health.state === "running" && !state.helloIntrinsics && !state.resyncedForRun) {
      state.resyncedForRun = true;
      if (state.ws) {
        try {
          state.ws.close();
        } catch (err) {
          /* ignore */
        }
      }
    }
    if (health.state !== "running") state.resyncedForRun = false;
  } catch (err) {
    setBadge("offline", "server unreachable");
    els.esp32Summary.textContent = "ESP32 offline";
  }
}

// ---------------------------------------------------------------------------
// UI
// ---------------------------------------------------------------------------

const BADGE_STATES = new Set(["starting", "running", "error", "reconnecting", "offline"]);

function setBadge(name, overrideText) {
  const text = overrideText || (BADGE_STATES.has(name) ? name : "offline");
  els.badge.textContent = text;
  els.badge.className = "badge " + (BADGE_STATES.has(name) ? name : "offline");
  els.hudState.textContent = text;
}

function setErrors(error, frameError) {
  els.statusError.textContent = error || "";
  els.statusFrameError.textContent = frameError ? "frame: " + frameError : "";
}

function setMessage(text) {
  els.statusMessage.textContent = text || "";
  if (state.messageTimer) clearTimeout(state.messageTimer);
  state.messageTimer = null;
  if (text) {
    state.messageTimer = setTimeout(() => {
      els.statusMessage.textContent = "";
      state.messageTimer = null;
    }, 4000);
  }
}

function renderDevice(info) {
  const device = (info && info.device) || null;
  els.devName.textContent = device ? device.name : "-";
  els.devMxid.textContent = device ? device.mxid : "-";
  els.devUsb.textContent = device ? device.usb : "-";
  els.devDepthai.textContent = device ? device.depthai : "-";
  els.devCameras.textContent = device && device.cameras.length ? device.cameras.join(", ") : "-";
  const grid = (info && info.grid) || state.grid;
  els.devGrid.textContent = grid ? grid.cols + "x" + grid.rows + " stride " + grid.stride : "-";
  const intr = (info && info.intrinsics) || (device && device.intrinsics) || state.intrinsics;
  els.devIntrinsics.textContent = intr
    ? "fx " +
      Number(intr.fx).toFixed(1) +
      " · fy " +
      Number(intr.fy).toFixed(1) +
      " · cx " +
      Number(intr.cx).toFixed(1) +
      " · cy " +
      Number(intr.cy).toFixed(1)
    : "-";
}

function renderEsp32(esp32) {
  if (!esp32 || !esp32.state || esp32.state === "offline") {
    els.esp32Summary.textContent = "ESP32 offline";
    return;
  }
  els.esp32Summary.textContent =
    "ESP32 " +
    esp32.state +
    " · " +
    Number(esp32.fps).toFixed(1) +
    " fps · " +
    String(esp32.frames) +
    " frames · crc " +
    String(esp32.crc_errors);
}

function syncUI() {
  for (const input of els.inputs) {
    const key = input.dataset.param;
    if (!(key in params)) continue;
    const value = params[key];
    if (input.type === "checkbox") {
      input.checked = Boolean(value);
    } else {
      input.value = String(value);
    }
    const label = document.getElementById("value-" + key);
    if (label) label.textContent = String(value);
  }
  for (const input of els.stabilizationInputs) {
    const key = input.dataset.stabilization;
    if (!(key in state.stabilization)) continue;
    const value = state.stabilization[key];
    input.value = String(value);
    const label = document.getElementById("value-" + key);
    if (label) label.textContent = String(value);
  }
}

function applyPreviews() {
  if (params.previews) {
    els.previews.hidden = false;
    if (!els.colorPreview.getAttribute("src")) {
      refreshPreview();
    }
  } else {
    if (state.previewRetryTimer) {
      clearTimeout(state.previewRetryTimer);
      state.previewRetryTimer = null;
    }
    els.colorPreview.removeAttribute("src");
    els.previews.hidden = true;
  }
}

function applyEnabled(userInitiated) {
  if (!userInitiated) return;
  state.geometryDirty = true;
  state.drawDirty = true;
  sendEnable();
}

function handleControl(input) {
  const key = input.dataset.param;
  if (!(key in params)) return;
  let value;
  if (input.type === "checkbox") {
    value = input.checked;
  } else if (input.type === "range" || input.type === "number") {
    value = Number(input.value);
  } else {
    value = input.value;
  }
  params[key] = value;
  enforceDepthOrder(params, key === "maxDepth" ? "max" : "min");
  normalizeInto(params, params);

  if (DEPTH_KEYS.has(key)) scheduleDepthSend();
  if (GEOMETRY_KEYS.has(key)) state.geometryDirty = true;
  if (key === "previews") applyPreviews();
  if (key === "enabled") {
    applyEnabled(true);
    setMessage(params.enabled ? "" : "wireframe off");
  }
  state.drawDirty = true;

  syncUI();
  saveParams();
}

function handleStabilizationControl(input) {
  const key = input.dataset.stabilization;
  if (key !== "validity_hold") return;
  const raw = Number(input.value);
  if (!Number.isFinite(raw)) return;
  const value = clamp(Math.round(raw), 0, 5);
  state.stabilization.validity_hold = value;
  state.stabilizationEditedAt = performance.now();
  input.value = String(value);
  const label = document.getElementById("value-" + key);
  if (label) label.textContent = String(value);
  sendStabilizationConfig();
}

function refreshPresetSelect(selected) {
  els.presetSelect.textContent = "";
  const names = Object.keys(state.presets).sort();
  if (!names.length) {
    const option = document.createElement("option");
    option.value = "";
    option.textContent = "no presets";
    els.presetSelect.appendChild(option);
    return;
  }
  for (const name of names) {
    const option = document.createElement("option");
    option.value = name;
    option.textContent = name;
    els.presetSelect.appendChild(option);
  }
  if (selected && names.includes(selected)) els.presetSelect.value = selected;
}

function presetSave() {
  const name = els.presetName.value.trim();
  if (!name) {
    setMessage("preset name is empty");
    return;
  }
  state.presets[name] = clone(params);
  savePresets();
  refreshPresetSelect(name);
  setMessage('saved preset "' + name + '"');
}

function presetLoad() {
  const name = els.presetSelect.value;
  if (!name || !state.presets[name]) {
    setMessage("select a preset to load");
    return;
  }
  normalizeInto(params, state.presets[name]);
  state.depthEditedAt = performance.now();
  clearTimeout(state.depthTimer);
  state.depthTimer = null;
  saveParams();
  syncUI();
  applyPreviews();
  state.geometryDirty = true;
  state.drawDirty = true;
  sendEnable();
  sendDepthConfig();
  setMessage('loaded preset "' + name + '"');
}

function presetDelete() {
  const name = els.presetSelect.value;
  if (!name || !state.presets[name]) {
    setMessage("select a preset to delete");
    return;
  }
  delete state.presets[name];
  savePresets();
  refreshPresetSelect();
  setMessage('deleted preset "' + name + '"');
}

function presetReset() {
  normalizeInto(params, DEFAULTS);
  params.enabled = true;
  state.depthEditedAt = performance.now();
  saveParams();
  syncUI();
  applyPreviews();
  state.geometryDirty = true;
  state.drawDirty = true;
  clearTimeout(state.depthTimer);
  state.depthTimer = null;
  sendEnable();
  sendDepthConfig();
  setMessage("reset to defaults");
}

function isoStamp() {
  return new Date().toISOString().replace(/[:.]/g, "-");
}

function downloadBlob(blob, filename) {
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function savePng() {
  draw();
  state.drawTimes.push(performance.now());
  const handleBlob = (blob) => {
    if (!blob) {
      setMessage("PNG export failed");
      return;
    }
    downloadBlob(blob, "wireframe-" + isoStamp() + ".png");
    setMessage("saved PNG");
  };
  if (renderer && renderer.kind === "webgl2") renderer.snapshot(handleBlob);
  else els.view.toBlob(handleBlob, "image/png");
}

function exportPly() {
  const geo = state.geometry;
  if (!geo || !geo.validCount) {
    setMessage("Export PLY: no valid vertices");
    return;
  }
  const lines = [
    "ply",
    "format ascii 1.0",
    "element vertex " + geo.validCount,
    "property float x",
    "property float y",
    "property float z",
    "property uchar red",
    "property uchar green",
    "property uchar blue",
    "end_header",
  ];
  for (let idx = 0; idx < geo.cols * geo.rows; idx += 1) {
    if (!geo.valid[idx]) continue;
    lines.push(
      geo.verts[idx * 3].toFixed(6) +
        " " +
        geo.verts[idx * 3 + 1].toFixed(6) +
        " " +
        geo.verts[idx * 3 + 2].toFixed(6) +
        " " +
        geo.colors[idx * 3] +
        " " +
        geo.colors[idx * 3 + 1] +
        " " +
        geo.colors[idx * 3 + 2]
    );
  }
  downloadBlob(new Blob([lines.join("\n") + "\n"], { type: "application/octet-stream" }), "pointcloud-" + isoStamp() + ".ply");
  setMessage("saved PLY with " + geo.validCount + " vertices");
}

function toggleFullscreen() {
  if (document.fullscreenElement) {
    document.exitFullscreen().catch(() => {});
  } else {
    els.stage.requestFullscreen().catch(() => {});
  }
}

function toggleEnabled() {
  params.enabled = !params.enabled;
  syncUI();
  saveParams();
  applyEnabled(true);
}

// ---------------------------------------------------------------------------
// Render loop and HUD
// ---------------------------------------------------------------------------

function pruneTimes(times, now, windowMs) {
  while (times.length && times[0] < now - windowMs) times.shift();
}

function updateHud(now) {
  pruneTimes(state.recvTimes, now, 1000);
  pruneTimes(state.drawTimes, now, 1000);
  els.hudRecv.textContent = state.recvTimes.length.toFixed(1);
  els.hudRender.textContent = state.drawTimes.length.toFixed(1);
  const geo = state.geometry;
  if (geo) {
    els.hudVertices.textContent = String(geo.validCount);
    els.hudLinks.textContent = String(geo.links.a.length);
    const coverage = geo.validCount / (geo.cols * geo.rows);
    els.hudCoverage.textContent = (coverage * 100).toFixed(1) + "%";
    els.hudInvalid.textContent = String(geo.invalidCount);
  }
  const packet = state.packet;
  els.hudSeq.textContent = packet ? String(packet.header.seq) : "-";
  els.hudDropped.textContent = packet ? String(packet.header.dropped) : "0";
  els.hudSync.textContent = packet ? String(packet.header.sync_skew_us) + " µs" : "-";
  els.hudHeld.textContent = packet ? String(packet.header.held_cells) : "0";
}

let lastFrameTime = performance.now();
function frame(now) {
  requestAnimationFrame(frame);
  const dt = Math.min(0.1, Math.max(0, (now - lastFrameTime) / 1000));
  lastFrameTime = now;

  if (params.autoRotate && params.enabled) {
    state.view.yaw += params.autoRotateSpeed * dt;
    state.drawDirty = true;
  }

  if (state.geometryDirty) {
    const minInterval = 1000 / Math.max(1, params.renderFpsCap);
    if (now - state.lastBuild >= minInterval) {
      state.lastBuild = now;
      rebuildGeometry();
      state.drawDirty = true;
    }
  }

  if (state.drawDirty) {
    state.drawDirty = false;
    draw();
    state.drawTimes.push(now);
  }

  if (now - state.lastHud >= 250) {
    state.lastHud = now;
    updateHud(now);
  }
}

// ---------------------------------------------------------------------------
// Pointer and keyboard input
// ---------------------------------------------------------------------------

const pointers = new Map();
let dragPointer = null;
let pinchDistance = null;

function pointerSpread() {
  const values = Array.from(pointers.values());
  if (values.length < 2) return null;
  return Math.hypot(values[0].x - values[1].x, values[0].y - values[1].y);
}

initRenderer();

els.view.addEventListener("pointerdown", (event) => {
  els.view.setPointerCapture(event.pointerId);
  pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
  if (pointers.size === 1) {
    dragPointer = { id: event.pointerId, x: event.clientX, y: event.clientY };
  } else {
    dragPointer = null;
    pinchDistance = pointerSpread();
  }
});

els.view.addEventListener("pointermove", (event) => {
  const pointer = pointers.get(event.pointerId);
  if (!pointer) return;
  pointer.x = event.clientX;
  pointer.y = event.clientY;
  if (pointers.size >= 2) {
    const spread = pointerSpread();
    if (spread && pinchDistance) {
      state.view.distance = clamp(state.view.distance * (pinchDistance / spread), 0.3, 50);
      state.drawDirty = true;
    }
    pinchDistance = spread;
    return;
  }
  if (dragPointer && dragPointer.id === event.pointerId) {
    const dx = event.clientX - dragPointer.x;
    const dy = event.clientY - dragPointer.y;
    dragPointer.x = event.clientX;
    dragPointer.y = event.clientY;
    state.view.yaw -= dx * 0.005;
    state.view.pitch = clamp(state.view.pitch + dy * 0.005, -1.45, 1.45);
    state.drawDirty = true;
  }
});

function endPointer(event) {
  pointers.delete(event.pointerId);
  if (pointers.size < 2) pinchDistance = null;
  if (pointers.size === 0) dragPointer = null;
}

els.view.addEventListener("pointerup", endPointer);
els.view.addEventListener("pointercancel", endPointer);

els.view.addEventListener(
  "wheel",
  (event) => {
    event.preventDefault();
    state.view.distance = clamp(state.view.distance * Math.exp(event.deltaY * 0.001), 0.3, 50);
    state.drawDirty = true;
  },
  { passive: false }
);

window.addEventListener("resize", () => {
  state.drawDirty = true;
});

window.addEventListener("keydown", (event) => {
  if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
  const target = event.target;
  if (target instanceof Element && target.closest("input, select, textarea, button, [contenteditable]")) {
    return;
  }
  if (event.code === "KeyR") {
    resetView();
    event.preventDefault();
  } else if (event.code === "Space") {
    toggleEnabled();
    event.preventDefault();
  } else if (event.code === "KeyF") {
    toggleFullscreen();
    event.preventDefault();
  }
});

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

for (const input of els.inputs) {
  input.addEventListener("input", () => handleControl(input));
}
for (const input of els.stabilizationInputs) {
  input.addEventListener("input", () => handleStabilizationControl(input));
}

document.getElementById("btn-controls").addEventListener("click", () => {
  els.panel.classList.toggle("collapsed");
});

document.getElementById("btn-fullscreen").addEventListener("click", toggleFullscreen);
document.getElementById("btn-reconnect").addEventListener("click", () => {
  clearPacketView();
  sendJSON({ type: "reconnect" });
  setMessage("reconnect requested");
});

els.colorPreview.addEventListener("error", () => {
  schedulePreviewRetry();
});

document.getElementById("preset-save").addEventListener("click", presetSave);
document.getElementById("preset-load").addEventListener("click", presetLoad);
document.getElementById("preset-delete").addEventListener("click", presetDelete);
document.getElementById("preset-reset").addEventListener("click", presetReset);
document.getElementById("snapshot-png").addEventListener("click", savePng);
document.getElementById("ply-export").addEventListener("click", exportPly);

window.addEventListener("beforeunload", () => {
  if (state.ws) {
    try {
      state.ws.close();
    } catch (err) {
      /* ignore */
    }
  }
});

if (window.matchMedia("(max-width: 800px)").matches) els.panel.classList.add("collapsed");

syncUI();
applyPreviews();
refreshPresetSelect();
setBadge("starting");
pollHealth();
setInterval(pollHealth, 1000);
loadWasmGeometry();
connectWS();
requestAnimationFrame(frame);
