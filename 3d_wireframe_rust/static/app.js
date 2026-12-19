"use strict";

// Fixed POC parameters (no runtime controls, no persistence).
const params = {
  enabled: true,
  lineWidth: 1.0,
  lineAlpha: 0.85,
  background: "#0b0d10",
  minDepth: 300,
  maxDepth: 5000,
  gridCols: 96,
  gridRows: 54,
  discontinuity: 100,
  maxLink: 600,
  fov: 55,
  renderFpsCap: 15,
};

const MAGIC = "W3D1";
const GRID_COLS = 160;
const GRID_ROWS = 90;
const DEPTH_LEN = GRID_COLS * GRID_ROWS * 2;
const RGB_LEN = GRID_COLS * GRID_ROWS * 3;
const textDecoder = new TextDecoder();

function clamp(value, lo, hi) {
  return Math.max(lo, Math.min(hi, value));
}

function clamp01(value) {
  return clamp(value, 0, 1);
}

// ---------------------------------------------------------------------------
// Turbo colormap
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

const TURBO = buildTurbo();

function turboCss(t) {
  const rgb = TURBO[Math.round(clamp01(t) * 255)];
  return "rgb(" + rgb[0] + "," + rgb[1] + "," + rgb[2] + ")";
}

// ---------------------------------------------------------------------------
// Elements and state
// ---------------------------------------------------------------------------

const els = {
  view: document.getElementById("view"),
  enable: document.getElementById("enable"),
  reconnect: document.getElementById("reconnect"),
  badge: document.getElementById("state-badge"),
  statusError: document.getElementById("status-error"),
  statusFrameError: document.getElementById("status-frame-error"),
  statusMessage: document.getElementById("status-message"),
  hudRecv: document.getElementById("hud-recv"),
  hudSeq: document.getElementById("hud-seq"),
  hudVertices: document.getElementById("hud-vertices"),
  hudLinks: document.getElementById("hud-links"),
  hudCoverage: document.getElementById("hud-coverage"),
  hudDropped: document.getElementById("hud-dropped"),
  esp32Summary: document.getElementById("esp32-summary"),
  devName: document.getElementById("dev-name"),
  devMxid: document.getElementById("dev-mxid"),
  devCameras: document.getElementById("dev-cameras"),
  devGrid: document.getElementById("dev-grid"),
  devIntrinsics: document.getElementById("dev-intrinsics"),
  colorPreview: document.getElementById("color-preview"),
  depthPreview: document.getElementById("depth-preview"),
};

const ctx = els.view.getContext("2d");
const thumbCanvas = document.createElement("canvas");
thumbCanvas.width = GRID_COLS;
thumbCanvas.height = GRID_ROWS;
const thumbCtx = thumbCanvas.getContext("2d");
const thumbImage = thumbCtx.createImageData(GRID_COLS, GRID_ROWS);
const depthPrevCtx = els.depthPreview.getContext("2d");
depthPrevCtx.imageSmoothingEnabled = false;

const state = {
  ws: null,
  wsBackoff: 500,
  helloIntrinsics: false,
  resyncedForRun: false,
  packet: null,
  intrinsics: null,
  grid: { cols: 160, rows: 90, stride: 4, src_w: 640, src_h: 360 },
  recvTimes: [],
  geometry: null,
  geometryDirty: false,
  drawDirty: true,
  lastBuild: -1e9,
  lastHud: 0,
  messageTimer: null,
  previewRetryTimer: null,
  view: {
    target: [0, 0, 2],
    distance: 3,
    yaw: 0,
    pitch: 0.35,
    needsReset: true,
  },
};

// ---------------------------------------------------------------------------
// Packet parsing
// ---------------------------------------------------------------------------

function parsePacket(buffer) {
  if (!buffer || buffer.byteLength < 8) return null;
  if (textDecoder.decode(new Uint8Array(buffer, 0, 4)) !== MAGIC) return null;
  const headerStart = new DataView(buffer, 0, 8);
  const headerLen = headerStart.getUint32(4, true);
  if (headerLen < 2 || 8 + headerLen > buffer.byteLength) return null;
  let header;
  try {
    header = JSON.parse(textDecoder.decode(new Uint8Array(buffer, 8, headerLen)));
  } catch (err) {
    return null;
  }
  if (!header || typeof header !== "object" || Array.isArray(header)) return null;
  if (header.cols !== GRID_COLS || header.rows !== GRID_ROWS) return null;
  if (header.depth_len !== DEPTH_LEN || header.rgb_len !== RGB_LEN) return null;
  const depthOffset = 8 + headerLen;
  if (depthOffset % 2 !== 0) return null;
  if (buffer.byteLength !== depthOffset + DEPTH_LEN + RGB_LEN) return null;
  return {
    header,
    depth: new DataView(buffer, depthOffset, DEPTH_LEN),
    rgb: new Uint8Array(buffer, depthOffset + DEPTH_LEN, RGB_LEN),
  };
}

// ---------------------------------------------------------------------------
// Geometry and view
// ---------------------------------------------------------------------------

function emptyGeometry(cols, rows) {
  return {
    cols,
    rows,
    validCount: 0,
    verts: new Float32Array(0),
    valid: new Uint8Array(0),
    zmm: new Float32Array(0),
    links: { a: new Int32Array(0), b: new Int32Array(0), z: new Float32Array(0) },
    mean: [0, 0, 2],
    medianZ: 2,
  };
}

function rebuildGeometry() {
  const packet = state.packet;
  const cols = params.gridCols;
  const rows = params.gridRows;
  state.geometryDirty = false;

  if (!packet || !state.intrinsics || !state.intrinsics.fx || !state.intrinsics.fy) {
    state.geometry = emptyGeometry(cols, rows);
    return;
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
  const zmm = new Float32Array(count);
  let validCount = 0;

  for (let j = 0; j < rows; j += 1) {
    const sy = rowIdx[j];
    const v = sy * 4;
    for (let i = 0; i < cols; i += 1) {
      const sx = colIdx[i];
      const idx = j * cols + i;
      const z = packet.depth.getUint16((sy * GRID_COLS + sx) * 2, true);
      if (!(z !== 0 && z >= params.minDepth && z <= params.maxDepth)) continue;
      valid[idx] = 1;
      zmm[idx] = z;
      verts[idx * 3] = ((sx * 4 - cx) * z) / fx / 1000;
      verts[idx * 3 + 1] = ((v - cy) * z) / fy / 1000;
      verts[idx * 3 + 2] = z / 1000;
      validCount += 1;
    }
  }

  const la = [];
  const lb = [];
  const lz = [];
  const addLink = (a, b) => {
    if (Math.abs(zmm[a] - zmm[b]) > params.discontinuity) return;
    const ax = verts[a * 3];
    const ay = verts[a * 3 + 1];
    const az = verts[a * 3 + 2];
    const bx = verts[b * 3];
    const by = verts[b * 3 + 1];
    const bz = verts[b * 3 + 2];
    const dx = bx - ax;
    const dy = by - ay;
    const dz = bz - az;
    if (Math.sqrt(dx * dx + dy * dy + dz * dz) * 1000 > params.maxLink) return;
    la.push(a);
    lb.push(b);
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

  state.geometry = {
    cols,
    rows,
    validCount,
    verts,
    valid,
    zmm,
    links: {
      a: Int32Array.from(la),
      b: Int32Array.from(lb),
      z: Float32Array.from(lz),
    },
    mean,
    medianZ,
  };

  if (state.view.needsReset) applyViewFromGeometry();
  drawDepthThumb();
  state.drawDirty = true;
}

function applyViewFromGeometry() {
  const geo = state.geometry;
  if (!geo || geo.validCount <= 0) return;
  state.view.target = [geo.mean[0], geo.mean[1], geo.mean[2]];
  state.view.distance = clamp(2.2 * geo.medianZ, 0.5, 20);
  state.view.yaw = 0;
  state.view.pitch = 0.35;
  state.view.needsReset = false;
}

function normalize3(v) {
  const len = Math.hypot(v[0], v[1], v[2]);
  if (!len) return [0, 0, 0];
  return [v[0] / len, v[1] / len, v[2] / len];
}

function cross3(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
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

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

function drawDepthThumb() {
  if (!params.enabled || !state.packet) return;
  const zmin = Math.min(params.minDepth, params.maxDepth);
  const zmax = Math.max(params.minDepth, params.maxDepth);
  const span = Math.max(1, zmax - zmin);
  const data = thumbImage.data;
  for (let idx = 0; idx < GRID_COLS * GRID_ROWS; idx += 1) {
    const z = state.packet.depth.getUint16(idx * 2, true);
    const offset = idx * 4;
    if (z === 0) {
      data[offset] = 0;
      data[offset + 1] = 0;
      data[offset + 2] = 0;
      data[offset + 3] = 255;
      continue;
    }
    const t = 1 - clamp01((z - zmin) / span);
    const rgb = TURBO[Math.round(t * 255)];
    data[offset] = rgb[0];
    data[offset + 1] = rgb[1];
    data[offset + 2] = rgb[2];
    data[offset + 3] = 255;
  }
  thumbCtx.putImageData(thumbImage, 0, 0);
  depthPrevCtx.imageSmoothingEnabled = false;
  depthPrevCtx.drawImage(
    thumbCanvas,
    0,
    0,
    els.depthPreview.width,
    els.depthPreview.height
  );
}

function draw() {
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

  const zmin = Math.min(params.minDepth, params.maxDepth) / 1000;
  const zmax = Math.max(params.minDepth, params.maxDepth) / 1000;
  const zspan = Math.max(1e-6, zmax - zmin);
  const links = geo.links;
  const linkCount = links.a.length;

  ctx.lineWidth = params.lineWidth;
  ctx.lineCap = "round";
  ctx.globalAlpha = params.lineAlpha;

  // View depth orders paint (farthest first); metric depth picks the color so
  // the fixed-depth palette stays identical to the depth thumbnail.
  const buckets = Array.from({ length: 32 }, () => new Map());
  for (let l = 0; l < linkCount; l += 1) {
    const a = links.a[l];
    const b = links.b[l];
    if (!visible[a] || !visible[b]) continue;
    const vb = clamp(
      Math.floor((((zc[a] + zc[b]) / 2 - zmin) / zspan) * 32),
      0,
      31
    );
    const cb = clamp(Math.floor(((links.z[l] - zmin) / zspan) * 32), 0, 31);
    const group = buckets[vb];
    let list = group.get(cb);
    if (!list) {
      list = [];
      group.set(cb, list);
    }
    list.push(l);
  }
  for (let vb = 31; vb >= 0; vb -= 1) {
    const group = buckets[vb];
    if (!group.size) continue;
    for (const [cb, list] of group) {
      ctx.strokeStyle = turboCss(1 - (cb + 0.5) / 32);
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
  ctx.globalAlpha = 1;
}

// ---------------------------------------------------------------------------
// HUD, status, device, and ESP32 summary
// ---------------------------------------------------------------------------

function pruneTimes(times, now, windowMs) {
  while (times.length && times[0] < now - windowMs) times.shift();
}

function updateHud(now) {
  pruneTimes(state.recvTimes, now, 1000);
  els.hudRecv.textContent = state.recvTimes.length.toFixed(1);
  const geo = state.geometry;
  if (geo) {
    els.hudVertices.textContent = String(geo.validCount);
    els.hudLinks.textContent = String(geo.links.a.length);
    const coverage = geo.cols * geo.rows > 0 ? geo.validCount / (geo.cols * geo.rows) : 0;
    els.hudCoverage.textContent = (coverage * 100).toFixed(1) + "%";
  }
  const packet = state.packet;
  els.hudSeq.textContent = packet ? String(packet.header.seq) : "-";
  els.hudDropped.textContent = packet ? String(packet.header.dropped) : "0";
}

const BADGE_STATES = new Set(["starting", "running", "error", "reconnecting", "offline"]);

function setBadge(name, overrideText) {
  const text = overrideText || (BADGE_STATES.has(name) ? name : "offline");
  els.badge.textContent = text;
  els.badge.className = "badge " + (BADGE_STATES.has(name) ? name : "offline");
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
  els.devCameras.textContent = device && device.cameras.length ? device.cameras.join(", ") : "-";
  const grid = (info && info.grid) || state.grid;
  els.devGrid.textContent = grid
    ? grid.cols + "x" + grid.rows + " stride " + grid.stride
    : "-";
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

function adoptIntrinsics(next) {
  if (!next) return;
  const current = state.intrinsics;
  if (
    current &&
    current.fx === next.fx &&
    current.fy === next.fy &&
    current.cx === next.cx &&
    current.cy === next.cy
  ) {
    return;
  }
  state.intrinsics = next;
  state.geometryDirty = true;
}

// ---------------------------------------------------------------------------
// WebSocket and MJPEG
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
  els.colorPreview.src = "/preview.mjpg?t=" + Date.now();
}

function schedulePreviewRetry() {
  if (state.previewRetryTimer) return;
  state.previewRetryTimer = setTimeout(() => {
    state.previewRetryTimer = null;
    refreshPreview();
  }, 1000);
}

function handleHello(text) {
  let hello;
  try {
    hello = JSON.parse(text);
  } catch (err) {
    setMessage("invalid hello message");
    return;
  }
  if (!hello || hello.protocol !== 1) {
    setMessage("protocol mismatch: server says " + (hello && hello.protocol));
    return;
  }
  state.helloIntrinsics = Boolean(hello.intrinsics);
  state.intrinsics = hello.intrinsics || null;
  state.grid = hello.grid || state.grid;
  setBadge(hello.state);
  setErrors(hello.error, hello.frame_error);
  renderDevice(hello);
  state.geometryDirty = true;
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
    if (params.enabled) drawDepthThumb();
  };

  ws.onclose = () => {
    if (state.ws === ws) state.ws = null;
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

async function pollHealth() {
  try {
    const resp = await fetch("/healthz", { cache: "no-store" });
    if (!resp.ok) throw new Error("HTTP " + resp.status);
    const health = await resp.json();
    setBadge(health.state);
    setErrors(health.error, health.frame_error);
    renderDevice(health);
    renderEsp32(health.esp32);
    if (health.grid) state.grid = health.grid;
    adoptIntrinsics(health.intrinsics);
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
// Orbit and zoom
// ---------------------------------------------------------------------------

let dragPointer = null;

els.view.addEventListener("pointerdown", (event) => {
  els.view.setPointerCapture(event.pointerId);
  dragPointer = { id: event.pointerId, x: event.clientX, y: event.clientY };
});

els.view.addEventListener("pointermove", (event) => {
  if (!dragPointer || dragPointer.id !== event.pointerId) return;
  const dx = event.clientX - dragPointer.x;
  const dy = event.clientY - dragPointer.y;
  dragPointer.x = event.clientX;
  dragPointer.y = event.clientY;
  state.view.yaw -= dx * 0.005;
  state.view.pitch = clamp(state.view.pitch + dy * 0.005, -1.45, 1.45);
  state.drawDirty = true;
});

function endPointer(event) {
  if (dragPointer && dragPointer.id === event.pointerId) dragPointer = null;
}

els.view.addEventListener("pointerup", endPointer);
els.view.addEventListener("pointercancel", endPointer);

els.view.addEventListener(
  "wheel",
  (event) => {
    event.preventDefault();
    state.view.distance = clamp(
      state.view.distance * Math.exp(event.deltaY * 0.001),
      0.3,
      50
    );
    state.drawDirty = true;
  },
  { passive: false }
);

window.addEventListener("resize", () => {
  state.drawDirty = true;
});

// ---------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------

els.enable.addEventListener("change", () => {
  params.enabled = els.enable.checked;
  sendEnable();
  state.drawDirty = true;
  if (params.enabled) {
    state.geometryDirty = true;
    if (state.packet) drawDepthThumb();
  }
});

els.reconnect.addEventListener("click", () => {
  sendJSON({ type: "reconnect" });
  setMessage("reconnect requested");
});

els.colorPreview.addEventListener("error", () => {
  schedulePreviewRetry();
});

// ---------------------------------------------------------------------------
// Frame loop
// ---------------------------------------------------------------------------

function frame(now) {
  requestAnimationFrame(frame);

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
  }

  if (now - state.lastHud >= 250) {
    state.lastHud = now;
    updateHud(now);
  }
}

els.enable.checked = params.enabled;
setBadge("starting");
pollHealth();
setInterval(pollHealth, 1000);
connectWS();
requestAnimationFrame(frame);
