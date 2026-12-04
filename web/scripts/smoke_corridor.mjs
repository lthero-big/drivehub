#!/usr/bin/env node
/**
 * RHEA-327 end-to-end real-server + real-Chrome verification for DriveHub 3D Curved Print Gallery (`corridor`):
 *   - Real DriveHub Rust binary serving built `web/dist` + multi-chapter photo sets (12-photo & 24-photo)
 *   - Admin creation/editing with `default_view: "corridor"` on #/galleries
 *   - Anonymous `/g/{slug}?view=corridor` (1440x900): WebGL engine active, 1400ms intro push-in,
 *     wheel / drag / keyboard strolling, click-to-focus (950ms) + nameplate, second-click/Enter detail
 *     narrative overlay (300ms fly-in, EXIF, caption, download), prev/next, Esc return
 *   - Live Light <-> Darkroom theme switching without WebGL context loss
 *   - Large album (>18 photos, 24 frames) exhibition hall partitioning (`01 厅 / 02 厅` / chapters)
 *   - Rapid 3-view switching (`wall <-> deck <-> corridor`) with strict WebGL context & texture leak check
 *   - Graceful `webglcontextlost` -> 2D Canvas fallback + banner check
 *   - Admin in-place WYSIWYG editing inside 3D Corridor detail overlay (no WebGL reset)
 *   - Mobile (390x844): 3-tab top bar zero horizontal overflow, touch drag, focus, responsive detail
 *   - `prefers-reduced-motion: reduce` verification
 *
 * Usage:
 *   SHOTS=/tmp/rhea327-shots node scripts/smoke_corridor.mjs
 */
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_DIR = path.resolve(__dirname, "..");
const REPO_ROOT = path.resolve(WEB_DIR, "..");
const DIST_DIR = path.join(WEB_DIR, "dist");
const SHOTS = process.env.SHOTS ? path.resolve(process.env.SHOTS) : "";
if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });

if (!fs.existsSync(path.join(DIST_DIR, "index.html"))) {
  console.error("web/dist/index.html not found. Run `npm run build` first.");
  process.exit(1);
}

const chromePath = ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser"].find((p) =>
  fs.existsSync(p),
);
if (!chromePath) {
  console.error("No Chrome/Chromium binary found.");
  process.exit(1);
}

const serverBin =
  process.env.DRIVEHUB_BIN ||
  [path.join(REPO_ROOT, "target/debug/drivehub"), path.join(REPO_ROOT, "target/release/drivehub")].find((p) =>
    fs.existsSync(p),
  );
if (!serverBin) {
  console.error("DriveHub server binary not found. Run `cargo build --bin drivehub` first.");
  process.exit(1);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function assert(cond, label, detail = "") {
  if (!cond) {
    console.error(`FAIL ${label}${detail ? ` — ${detail}` : ""}`);
    throw new Error(`Assertion failed: ${label}`);
  }
  console.log(`PASS ${label}${detail ? ` — ${detail}` : ""}`);
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.listen(0, "127.0.0.1", () => {
      const addr = s.address();
      s.close(() => resolve(addr.port));
    });
    s.on("error", reject);
  });
}

function generateTestPhotos(photoRoot) {
  const py = `
import os, math, sys
from PIL import Image, ImageDraw, ImageFilter

root = sys.argv[1]

# 12 curated photos for Kyoto gallery (varied portrait/landscape/square aspect ratios)
kyoto = [
    ("Photos/Kyoto/01-清水秋枫/kiyomizu_sunset.jpg", 1200, 820, [(188, 66, 36), (244, 166, 78), (58, 34, 30)], "hills", "FUJIFILM", "X-T5", "XF35mmF1.4 R", "2026:11:14 16:48:12", 400),
    ("Photos/Kyoto/01-清水秋枫/maple_alley.jpg", 820, 1180, [(154, 42, 32), (228, 122, 58), (44, 24, 22)], "arches", "FUJIFILM", "X-T5", "XF23mmF2 R WR", "2026:11:14 15:22:05", 200),
    ("Photos/Kyoto/01-清水秋枫/temple_eaves.jpg", 1040, 1040, [(96, 72, 52), (224, 184, 134), (40, 30, 26)], "roof", "LEICA", "Q3", "Summilux 28mm", "2026:11:14 14:10:30", 160),
    ("Photos/Kyoto/01-清水秋枫/stone_lantern.jpg", 860, 1160, [(82, 102, 70), (196, 174, 124), (34, 44, 32)], "lantern", "FUJIFILM", "X-T5", "XF56mmF1.2 R", "2026:11:14 13:05:11", 320),
    ("Photos/Kyoto/01-清水秋枫/red_leaves_water.jpg", 1260, 800, [(172, 52, 38), (78, 96, 90), (232, 152, 86)], "water", "SONY", "A7C II", "FE 40mm F2.5 G", "2026:11:14 11:42:00", 100),
    ("Photos/Kyoto/02-岚山晨雾/bamboo_mist.jpg", 840, 1180, [(44, 92, 68), (182, 208, 186), (24, 48, 38)], "bamboo", "FUJIFILM", "X-T5", "XF35mmF1.4 R", "2026:11:15 06:34:20", 800),
    ("Photos/Kyoto/02-岚山晨雾/togetsukyo_dawn.jpg", 1280, 820, [(96, 126, 146), (238, 202, 154), (44, 58, 72)], "hills", "LEICA", "Q3", "Summilux 28mm", "2026:11:15 06:58:44", 200),
    ("Photos/Kyoto/02-岚山晨雾/river_boat.jpg", 1120, 920, [(62, 106, 112), (206, 214, 208), (32, 52, 58)], "water", "SONY", "A7C II", "FE 40mm F2.5 G", "2026:11:15 07:45:10", 125),
    ("Photos/Kyoto/02-岚山晨雾/moss_garden.jpg", 980, 980, [(58, 112, 66), (172, 198, 138), (28, 52, 30)], "lantern", "FUJIFILM", "X-T5", "XF23mmF2 R WR", "2026:11:15 08:20:00", 250),
    ("Photos/Kyoto/03-鸭川暮色/kamogawa_bluehour.jpg", 1260, 820, [(36, 58, 104), (226, 138, 88), (18, 28, 52)], "water", "LEICA", "Q3", "Summilux 28mm", "2026:11:15 17:38:15", 1600),
    ("Photos/Kyoto/03-鸭川暮色/pontocho_glow.jpg", 820, 1160, [(48, 36, 54), (244, 178, 92), (168, 66, 44)], "lantern", "FUJIFILM", "X-T5", "XF35mmF1.4 R", "2026:11:15 18:45:02", 3200),
    ("Photos/Kyoto/03-鸭川暮色/rainy_bridge.jpg", 1180, 820, [(52, 70, 94), (190, 158, 122), (24, 32, 46)], "arches", "SONY", "A7C II", "FE 40mm F2.5 G", "2026:11:15 19:30:40", 1600),
]

# 60 photos across 5 monthly sub-directories (simulating z30 multi-month large album > 48 LRU cap)
big_palettes = [
    [(216, 112, 64), (248, 206, 126), (52, 42, 46)],
    [(54, 104, 146), (206, 224, 238), (24, 42, 66)],
    [(66, 116, 84), (208, 224, 186), (30, 52, 38)],
    [(156, 68, 86), (240, 192, 186), (48, 26, 36)],
    [(118, 84, 58), (234, 208, 168), (44, 34, 26)],
    [(42, 64, 108), (236, 168, 110), (22, 30, 52)],
]
motifs = ["hills", "arches", "water", "lantern", "bamboo", "roof"]
month_specs = [
    ("2026-02", "2026:02", 10),
    ("2026-01", "2026:01", 12),
    ("2025-11", "2025:11", 14),
    ("2025-08", "2025:08", 12),
    ("2024-02", "2024:02", 12),
]
big = []
idx_counter = 0
for folder, ym_exif, count in month_specs:
    for j in range(count):
        idx_counter += 1
        w, h = (600, 800) if idx_counter % 2 == 0 else (800, 560)
        pal = big_palettes[idx_counter % len(big_palettes)]
        motif = motifs[idx_counter % len(motifs)]
        day = max(1, min(28, 28 - j))
        big.append((
            f"Photos/BigExhibit/{folder}/frame_{idx_counter:02d}.jpg",
            w, h, pal, motif, "LEICA", "M11", "Summicron 50mm", f"{ym_exif}:{day:02d} 14:{(j*3)%60:02d}:00", 200
        ))

def lerp(a, b, t):
    return int(a + (b - a) * t)

for rel, w, h, pal, motif, make, model, lens, dt, iso in kyoto + big:
    full = os.path.join(root, rel)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    img = Image.new("RGB", (w, h))
    px = img.load()
    c0, c1, c2 = pal
    for y in range(h):
        ty = y / max(1, h - 1)
        for x in range(w):
            tx = x / max(1, w - 1)
            t = min(1.0, max(0.0, ty * 0.72 + tx * 0.28))
            if t < 0.55:
                k = t / 0.55
                r, g, b = lerp(c0[0], c1[0], k), lerp(c0[1], c1[1], k), lerp(c0[2], c1[2], k)
            else:
                k = (t - 0.55) / 0.45
                r, g, b = lerp(c1[0], c2[0], k), lerp(c1[1], c2[1], k), lerp(c1[2], c2[2], k)
            px[x, y] = (r, g, b)

    draw = ImageDraw.Draw(img, "RGBA")
    sun_x, sun_y = int(w * 0.66), int(h * 0.30)
    for rad in range(min(w, h) // 3, 20, -22):
        alpha = int(18 + (1 - rad / (min(w, h) / 3)) * 55)
        draw.ellipse((sun_x - rad, sun_y - rad, sun_x + rad, sun_y + rad), fill=(255, 240, 210, alpha))

    if motif == "hills":
        pts1 = [(0, int(h * 0.62))] + [(x, int(h * (0.58 + 0.08 * math.sin(x / w * 5.2)))) for x in range(0, w + 40, 40)] + [(w, h), (0, h)]
        pts2 = [(0, int(h * 0.76))] + [(x, int(h * (0.74 + 0.06 * math.cos(x / w * 4.4 + 1.2)))) for x in range(0, w + 40, 40)] + [(w, h), (0, h)]
        draw.polygon(pts1, fill=(c2[0], c2[1], c2[2], 145))
        draw.polygon(pts2, fill=(max(10, c2[0] - 18), max(10, c2[1] - 18), max(10, c2[2] - 18), 215))
    elif motif == "bamboo":
        for i in range(10):
            bx = int((i + 0.4) * w / 10)
            bw = 14 + (i % 3) * 7
            draw.rectangle((bx, 0, bx + bw, h), fill=(c2[0], c2[1], c2[2], 130 + (i % 4) * 25))
    elif motif == "water":
        hor = int(h * 0.56)
        draw.rectangle((0, hor, w, h), fill=(c2[0], c2[1], c2[2], 150))
        for ry in range(hor + 14, h, 24):
            rw = int(w * (0.12 + 0.25 * math.sin(ry * 0.17) ** 2))
            draw.rounded_rectangle((sun_x - rw // 2, ry, sun_x + rw // 2, ry + 5), radius=3, fill=(255, 226, 178, 95))
    elif motif == "arches":
        for i in range(4):
            inset = 40 + i * 52
            draw.rectangle((inset, int(h * 0.28) + i * 16, inset + 26, h), fill=(c2[0], c2[1], c2[2], 165))
            draw.rectangle((w - inset - 26, int(h * 0.28) + i * 16, w - inset, h), fill=(c2[0], c2[1], c2[2], 165))
            draw.rectangle((inset - 18, int(h * 0.26) + i * 16, w - inset + 18, int(h * 0.30) + i * 16), fill=(c0[0], c0[1], c0[2], 190))
    elif motif == "lantern":
        cx, cy = int(w * 0.46), int(h * 0.44)
        for rad in range(160, 24, -22):
            draw.ellipse((cx - rad, cy - rad, cx + rad, cy + rad), fill=(255, 198, 118, 24))
        draw.rounded_rectangle((cx - 46, cy - 64, cx + 46, cy + 64), radius=24, fill=(255, 214, 138, 225))
    else:
        draw.polygon([(0, int(h * 0.42)), (int(w * 0.68), int(h * 0.18)), (w, int(h * 0.34)), (w, h), (0, h)], fill=(c2[0], c2[1], c2[2], 160))

    img = img.filter(ImageFilter.GaussianBlur(radius=0.6))
    exif = Image.Exif()
    exif[0x010F] = make
    exif[0x0110] = model
    exif[0x0132] = dt
    exif_ifd = exif.get_ifd(0x8769)
    exif_ifd[0x9003] = dt
    exif_ifd[0x8827] = iso
    exif_ifd[0xA434] = lens
    exif_ifd[0x920A] = (35, 1)
    exif_ifd[0x829D] = (20, 10)
    exif_ifd[0x829A] = (1, 250)
    img.save(full, "JPEG", quality=86, exif=exif.tobytes())
    import datetime as _dt
    ts = _dt.datetime.strptime(dt, "%Y:%m:%d %H:%M:%S").timestamp()
    os.utime(full, (ts, ts))

print("generated", len(kyoto) + len(big), "photos")
`;
  execFileSync("python3", ["-c", py, photoRoot], { stdio: "inherit" });
}

class CDP {
  constructor(ws) {
    this.ws = ws;
    this.id = 0;
    this.pending = new Map();
    this.errors = [];
    this.requests = [];
    ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      } else if (msg.method === "Runtime.exceptionThrown") {
        this.errors.push(`pageerror: ${msg.params.exceptionDetails.text}`);
      } else if (msg.method === "Log.entryAdded" && msg.params.entry.level === "error") {
        this.errors.push(`console: ${msg.params.entry.text || ""}`);
      } else if (msg.method === "Network.requestWillBeSent") {
        this.requests.push({ url: msg.params.request.url, method: msg.params.request.method });
      }
    });
  }
  send(method, params = {}) {
    const id = ++this.id;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  resetNet() {
    this.requests = [];
    this.errors = [];
  }
  async eval(expr) {
    const r = await this.send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) {
      const desc = r.exceptionDetails.exception?.description || r.exceptionDetails.text || "eval error";
      throw new Error(desc);
    }
    return r.result.value;
  }
  async waitFor(fnExpr, timeout = 12000) {
    const t0 = Date.now();
    while (Date.now() - t0 < timeout) {
      const v = await this.eval(`Boolean(${fnExpr})`);
      if (v) return;
      await sleep(80);
    }
    throw new Error(`Timeout waiting for: ${fnExpr}`);
  }
  async navigate(url) {
    await this.send("Page.navigate", { url });
    await sleep(300);
  }
  async setViewport(width, height, mobile = false) {
    await this.send("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: mobile ? 2 : 1,
      mobile,
    });
    await sleep(180);
  }
  async click(selector) {
    const box = await this.eval(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return null;
      el.scrollIntoView({ block: 'center', inline: 'center' });
      const r = el.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
    if (!box) throw new Error(`Element not found: ${selector}`);
    await this.clickAt(box.x, box.y);
  }
  async clickAt(x, y) {
    await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await sleep(30);
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
  }
  async drag(x0, y0, x1, y1, steps = 10, stepDelay = 16) {
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x: x0, y: y0, button: "left", clickCount: 1 });
    for (let i = 1; i <= steps; i++) {
      const x = x0 + ((x1 - x0) * i) / steps;
      const y = y0 + ((y1 - y0) * i) / steps;
      await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, buttons: 1 });
      await sleep(stepDelay);
    }
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: x1, y: y1, button: "left", clickCount: 1 });
  }
  async wheel(x, y, deltaY) {
    await this.send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY });
  }
  async key(keyName, code = keyName) {
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", key: keyName, code });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", key: keyName, code });
  }
  async setInput(selector, value) {
    await this.eval(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) throw new Error("Input not found: " + ${JSON.stringify(selector)});
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
      setter.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
    })()`);
  }
  async shot(name) {
    if (!SHOTS) return;
    await sleep(320);
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(path.join(SHOTS, `${name}.png`), Buffer.from(data, "base64"));
    console.log(`SHOT ${name}.png`);
  }
}

const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "dh-rhea327-"));
const dataDir = path.join(tmpRoot, "data");
const photoRoot = path.join(tmpRoot, "storage");
const chromeDir = path.join(tmpRoot, "chrome");
fs.mkdirSync(dataDir, { recursive: true });
fs.mkdirSync(photoRoot, { recursive: true });

let dhProc = null;
let chromeProc = null;

async function waitServerReady(baseUrl) {
  for (let i = 0; i < 60; i++) {
    try {
      const r = await fetch(`${baseUrl}/api/version`);
      if (r.ok) return;
    } catch {
      // retry
    }
    await sleep(200);
  }
  throw new Error("DriveHub server failed to become ready");
}

try {
  generateTestPhotos(photoRoot);

  const serverPort = await getFreePort();
  const baseUrl = `http://127.0.0.1:${serverPort}`;
  dhProc = spawn(serverBin, [], {
    env: {
      ...process.env,
      DRIVEHUB_BIND: `127.0.0.1:${serverPort}`,
      DRIVEHUB_DATA_DIR: dataDir,
      DRIVEHUB_WEB_DIR: DIST_DIR,
      DRIVEHUB_URL: baseUrl,
      RUST_LOG: "warn",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  dhProc.stderr.on("data", (d) => {
    const s = d.toString();
    if (s.includes("ERROR") || s.includes("panic")) process.stderr.write(`[server] ${s}`);
  });

  await waitServerReady(baseUrl);
  console.log(`Server ready at ${baseUrl}`);

  const clientHeaders = { "content-type": "application/json", "x-drivehub-client": "web/0.1.2", "x-drivehub-api": "1" };
  const initResp = await fetch(`${baseUrl}/api/auth/init`, {
    method: "POST",
    headers: clientHeaders,
    body: JSON.stringify({ username: "admin", email: "admin@example.com", password: "Password123!" }),
  });
  assert(initResp.ok, "bootstrap admin user", `status=${initResp.status}`);
  const adminTokens = await initResp.json();
  const authHeaders = { ...clientHeaders, authorization: `Bearer ${adminTokens.access_token}` };

  const mountResp = await fetch(`${baseUrl}/api/mounts`, {
    method: "POST",
    headers: authHeaders,
    body: JSON.stringify({
      name: "local",
      kind: "fs",
      options: { root: photoRoot },
      read_only: false,
      hidden: false,
      enabled: true,
    }),
  });
  assert(mountResp.ok, "mount local photo storage", `status=${mountResp.status}`);

  // Create Kyoto gallery (default wall, 12 photos) + seed rich handwritten caption on first photo
  const kyotoResp = await fetch(`${baseUrl}/api/galleries`, {
    method: "POST",
    headers: authHeaders,
    body: JSON.stringify({
      slug: "kyoto-autumn",
      title: "京都秋日胶片志",
      subtitle: "清水秋枫 · 岚山晨雾 · 鸭川暮色",
      root_path: "/local/Photos/Kyoto",
      default_view: "wall",
      theme: "light",
      visibility: "public",
      allow_download: true,
      strip_gps: true,
      show_exif: true,
      recursive: true,
    }),
  });
  assert(kyotoResp.ok, "created /g/kyoto-autumn");
  const kyotoGal = await kyotoResp.json();

  const seedMeta = [
    {
      rel: "01-清水秋枫/kiyomizu_sunset.jpg",
      user_title: "清水舞台的最后一缕暖红",
      location_label: "京都 · 清水寺",
      user_caption: "四点四十分的晚霞斜切过木构舞台，整片枫林像被暗房安全灯点亮，风吹过廊檐时只剩下木地板和快门的声音。",
      featured: true,
    },
    {
      rel: "02-岚山晨雾/togetsukyo_dawn.jpg",
      user_title: "渡月桥拂晓薄雾",
      location_label: "京都 · 岚山",
      user_caption: "天色刚透出暖杏与浅靛的交界，桂川水面的薄雾顺着山脊缓缓散开，桥头只有早起骑车的行人掠过。",
      featured: true,
    },
    {
      rel: "01-清水秋枫/stone_lantern.jpg",
      user_title: "苔阶石灯笼的微光",
      location_label: "京都 · 东山小径",
      user_caption: "雨后的苔藓吸饱了潮气，一盏点亮的石灯笼在林荫深处浮出柔软的琥珀光晕，像一页未干的水粉底片。",
      featured: false,
    },
  ];
  for (const m of seedMeta) {
    await fetch(`${baseUrl}/api/galleries/${kyotoGal.id}/photo-meta`, {
      method: "PATCH",
      headers: authHeaders,
      body: JSON.stringify(m),
    });
  }

  // Warm up thumbnails & EXIF deterministically so WebGL textures and EXIF metadata are ready even on debug server builds
  await fetch(`${baseUrl}/api/galleries/${kyotoGal.id}/warmup`, { method: "POST", headers: authHeaders });
  for (let i = 0; i < 80; i++) {
    const st = await (await fetch(`${baseUrl}/api/galleries/${kyotoGal.id}/warmup`, { headers: authHeaders })).json();
    if (!st.running && st.done >= st.total && st.total > 0) break;
    await sleep(250);
  }

  // Create 60-photo Multi-Month Large Album with default_view = "corridor" (simulates z30)
  const bigResp = await fetch(`${baseUrl}/api/galleries`, {
    method: "POST",
    headers: authHeaders,
    body: JSON.stringify({
      slug: "big-corridor",
      title: "山海四季 · 弯曲版画展",
      subtitle: "跨多月全量日期虚拟滑窗环廊验证（60 帧 · 5 个月份目录）",
      root_path: "/local/Photos/BigExhibit",
      default_view: "corridor",
      theme: "light",
      visibility: "public",
      allow_download: false,
      strip_gps: true,
      show_exif: true,
      recursive: true,
    }),
  });
  assert(bigResp.ok, "created /g/big-corridor (default_view=corridor, 60 multi-month photos)");
  const bigGal = await bigResp.json();
  await fetch(`${baseUrl}/api/galleries/${bigGal.id}/warmup`, { method: "POST", headers: authHeaders });
  await sleep(1500);

  // Launch headless Chrome with SwiftShader WebGL enabled!
  const cdpPort = await getFreePort();
  chromeProc = spawn(
    chromePath,
    [
      "--headless=new",
      "--no-sandbox",
      "--use-gl=angle",
      "--use-angle=swiftshader",
      "--enable-webgl",
      "--ignore-gpu-blocklist",
      "--enable-unsafe-swiftshader",
      "--disable-dev-shm-usage",
      `--remote-debugging-port=${cdpPort}`,
      `--user-data-dir=${chromeDir}`,
      "--window-size=1440,900",
      "about:blank",
    ],
    { stdio: "ignore" },
  );

  let wsUrl = "";
  for (let i = 0; i < 40; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json();
      const page = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl);
      if (page) {
        wsUrl = page.webSocketDebuggerUrl;
        break;
      }
    } catch {
      // retry
    }
    await sleep(150);
  }
  assert(Boolean(wsUrl), "connect to headless Chrome CDP (WebGL enabled)");

  const ws = new WebSocket(wsUrl);
  await new Promise((res, rej) => {
    ws.addEventListener("open", res);
    ws.addEventListener("error", rej);
  });

  const cdp = new CDP(ws);
  await cdp.send("Page.enable");
  await cdp.send("Runtime.enable");
  await cdp.send("Log.enable");
  await cdp.send("Network.enable");
  await cdp.setViewport(1440, 900, false);

  // =========================================================================
  // 1. Admin Form Check (#/galleries): corridor default_view option clean
  // =========================================================================
  await cdp.navigate(`${baseUrl}/`);
  await cdp.waitFor(`document.readyState === 'complete'`);
  await cdp.eval(`localStorage.setItem("dh_tokens", ${JSON.stringify(JSON.stringify(adminTokens))})`);
  await cdp.eval(`location.hash = "#/galleries"; location.reload();`);
  await cdp.waitFor(`document.querySelector('[data-gallery-admin-card="big-corridor"]')`, 20000);
  await sleep(300);
  await cdp.click('[data-edit-gallery="big-corridor"]');
  await cdp.waitFor(`document.querySelector('[data-gallery-slug-input]')?.value === 'big-corridor'`);
  const corridorOptText = await cdp.eval(`
    document.querySelector('[data-gallery-form]')?.textContent || ""
  `);
  assert(
    corridorOptText.includes("3D 弯曲版画廊（corridor）") && !corridorOptText.includes("Stage 3"),
    "GalleryFormModal default_view supports corridor cleanly",
    corridorOptText.includes("3D 弯曲版画廊（corridor）") ? "3D 弯曲版画廊（corridor）" : corridorOptText.slice(0, 120),
  );
  // Clear admin session so subsequent visits are strictly anonymous
  await cdp.eval(`localStorage.clear(); sessionStorage.clear();`);

  // =========================================================================
  // 2. Anonymous Visitor: /g/kyoto-autumn?view=corridor (1440x900)
  // =========================================================================
  cdp.resetNet();
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn?view=corridor`);
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')`);
  await sleep(1800); // wait for 1400ms intro push-in + WebGL textures decode

  const authReqs = cdp.requests.filter((r) => r.url.includes("/api/auth") || r.url.includes("/api/galleries"));
  assert(authReqs.length === 0, "anonymous /g/kyoto-autumn?view=corridor makes 0 auth/admin API requests");

  const stageInfo = await cdp.eval(`(() => {
    const st = document.querySelector('[data-corridor-stage]');
    const cv = document.querySelector('[data-corridor-canvas]');
    return {
      engine: st?.getAttribute('data-corridor-engine'),
      camTh: parseFloat(st?.getAttribute('data-corridor-cam-th') || 'NaN'),
      camR: parseFloat(st?.getAttribute('data-corridor-cam-r') || 'NaN'),
      texActive: parseInt(st?.getAttribute('data-webgl-textures-active') || '0', 10),
      canvasW: cv?.width || 0,
      canvasH: cv?.height || 0,
      health: window.__dhCorridorHealth ? window.__dhCorridorHealth() : null,
    };
  })()`);
  assert(stageInfo.engine === "webgl", "3D corridor boots native WebGL engine", JSON.stringify(stageInfo));
  assert(stageInfo.canvasW >= 1400 && stageInfo.canvasH >= 850, "WebGL canvas sized to viewport", `${stageInfo.canvasW}x${stageInfo.canvasH}`);
  assert(Math.abs(stageInfo.camR - 15.6) < 0.2, "1400ms intro push-in settled at WALK_POSE r=15.6", `r=${stageInfo.camR}`);
  assert(stageInfo.health?.activeContexts === 1, "exactly 1 active WebGL context", JSON.stringify(stageInfo.health));

  await cdp.shot("01_corridor_light_1440");

  // Stroll via mouse wheel + drag + keyboard ArrowRight
  const thBefore = stageInfo.camTh;
  await cdp.wheel(720, 450, 320);
  await sleep(450);
  const thAfterWheel = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamTh)`);
  assert(Math.abs(thAfterWheel - thBefore) > 0.08, "wheel scrolls along curved corridor", `${thBefore} -> ${thAfterWheel}`);

  await cdp.drag(900, 450, 580, 450, 8, 18);
  await sleep(450);
  const thAfterDrag = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamTh)`);
  assert(Math.abs(thAfterDrag - thAfterWheel) > 0.08, "horizontal drag strolls along corridor", `${thAfterWheel} -> ${thAfterDrag}`);

  await cdp.key("ArrowRight", "ArrowRight");
  await sleep(500);
  const thAfterKey = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamTh)`);
  assert(Math.abs(thAfterKey - thAfterDrag) > 0.05, "ArrowRight keyboard steps along corridor", `${thAfterDrag} -> ${thAfterKey}`);

  // Probe screen points across outer/inner curved wall until ray-pick hits a painting, then click to focus
  let hitPt = null;
  const probePoints = [
    [980, 430], [880, 430], [720, 430], [520, 430], [1120, 430],
    [360, 430], [640, 410], [820, 410], [1040, 440], [440, 440],
  ];
  for (const [px, py] of probePoints) {
    await cdp.clickAt(px, py);
    await sleep(160);
    const focusedRel = await cdp.eval(`document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-focused-rel') || ""`);
    if (focusedRel) {
      hitPt = [px, py, focusedRel];
      break;
    }
  }
  assert(Boolean(hitPt), "clicking a painting on curved wall triggers focus glide", JSON.stringify(hitPt));
  await sleep(1100); // let 950ms focus glide settle

  const focusInfo = await cdp.eval(`(() => {
    const st = document.querySelector('[data-corridor-stage]');
    const plate = document.querySelector('[data-corridor-nameplate]');
    return {
      rel: st?.getAttribute('data-corridor-focused-rel'),
      camR: parseFloat(st?.getAttribute('data-corridor-cam-r') || 'NaN'),
      plateText: plate?.textContent?.trim() || '',
    };
  })()`);
  assert(Boolean(focusInfo.plateText), "focused nameplate HUD appears below artwork", focusInfo.plateText.slice(0, 80));
  await cdp.shot("02_corridor_focus_1440");

  // Second click at viewport center (now directly facing the focused artwork!) -> opens narrative detail page
  await cdp.clickAt(720, 420);
  await cdp.waitFor(`document.querySelector('[data-corridor-detail]')`);
  await sleep(450); // let 300ms flyer + fade complete

  const detailInfo = await cdp.eval(`(() => {
    const d = document.querySelector('[data-corridor-detail]');
    const img = d?.querySelector('img');
    const dl = d?.querySelector('[data-corridor-download]');
    return {
      open: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-detail-open'),
      text: d?.textContent?.trim() || '',
      imgLoaded: Boolean(img && img.complete && img.naturalWidth > 0),
      hasDownload: Boolean(dl),
    };
  })()`);
  assert(detailInfo.open === "true" && detailInfo.imgLoaded, "second click flies into detail narrative view with loaded lg image");
  assert(detailInfo.hasDownload, "allow_download=true gallery exposes original download button");
  assert(detailInfo.text.includes("EXIF"), "detail narrative view displays camera EXIF strip");
  await cdp.shot("03_corridor_detail_1440");

  // ArrowRight inside detail switches to next photo, Esc returns to corridor
  const titleBeforeNext = await cdp.eval(`document.querySelector('[data-corridor-detail] h2')?.textContent || ""`);
  await cdp.key("ArrowRight", "ArrowRight");
  await sleep(250);
  const titleAfterNext = await cdp.eval(`document.querySelector('[data-corridor-detail] h2')?.textContent || ""`);
  assert(titleAfterNext !== titleBeforeNext, "ArrowRight switches to next artwork inside detail view", `${titleBeforeNext} -> ${titleAfterNext}`);

  await cdp.key("Escape", "Escape");
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-detail-open') === 'false'`);
  await sleep(500);
  assert(true, "Esc cleanly returns from detail overlay back to 3D corridor");

  // Esc again steps back from focused artwork to walking pose
  await cdp.key("Escape", "Escape");
  await sleep(1050);
  const afterStepBack = await cdp.eval(`document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-focused-rel') || ""`);
  assert(afterStepBack === "", "second Esc steps back from focused artwork into walking pose");

  // =========================================================================
  // 3. Live Darkroom Theme Switching (no WebGL context loss)
  // =========================================================================
  const createdBeforeTheme = await cdp.eval(`window.__dhCorridorHealth().totalCreated`);
  await cdp.click('[data-gallery-theme-toggle]');
  await sleep(450);
  const darkCheck = await cdp.eval(`({
    theme: document.querySelector('.dh-gal-root')?.getAttribute('data-gallery-theme'),
    engine: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-engine'),
    created: window.__dhCorridorHealth().totalCreated,
  })`);
  assert(darkCheck.theme === "dark" && darkCheck.engine === "webgl", "theme switches live to Darkroom");
  assert(darkCheck.created === createdBeforeTheme, "theme switch updates textures in-place without recreating WebGL context");
  await cdp.shot("04_corridor_dark_1440");

  // Switch back to light for subsequent tests
  await cdp.click('[data-gallery-theme-toggle]');
  await sleep(250);

  // =========================================================================
  // 4. Multi-Month Large Album (60 photos, 5 monthly dirs): Default "All Dates"
  //    Virtual Sliding Ring + >1 Lap Cross-Month Stroll + LRU Eviction + Month Filter/Jump
  // =========================================================================
  await cdp.navigate(`${baseUrl}/g/big-corridor`);
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')`);
  await sleep(1700);

  const bigInit = await cdp.eval(`(() => {
    const st = document.querySelector('[data-corridor-stage]');
    const statusText = document.querySelector('[data-corridor-status]')?.textContent?.trim() || '';
    const monthTrigger = document.querySelector('[data-corridor-month-trigger]')?.textContent?.trim() || '';
    return {
      activeView: document.querySelector('[data-gallery-exhibit]')?.getAttribute('data-active-view'),
      virtualMode: st?.getAttribute('data-corridor-virtual'),
      scope: st?.getAttribute('data-corridor-scope'),
      totalPhotos: parseInt(st?.getAttribute('data-corridor-total-photos') || '0', 10),
      monthCount: parseInt(st?.getAttribute('data-corridor-month-count') || '0', 10),
      cursorIndex: parseInt(st?.getAttribute('data-corridor-cursor-index') || '-1', 10),
      cursorMonth: st?.getAttribute('data-corridor-cursor-month') || '',
      texActive: parseInt(st?.getAttribute('data-webgl-textures-active') || '0', 10),
      photoTexActive: parseInt(st?.getAttribute('data-webgl-photo-textures-active') || '0', 10),
      plaqueTexActive: parseInt(st?.getAttribute('data-webgl-plaque-textures-active') || '0', 10),
      statusText,
      monthTrigger,
      oldRoomSwitcherExists: Boolean(document.querySelector('[data-corridor-room-switcher]')),
    };
  })()`);
  assert(bigInit.activeView === "corridor", "default_view=corridor lands directly in 3D corridor");
  assert(
    bigInit.scope === "all" && bigInit.virtualMode === "true" && bigInit.totalPhotos === 60 && bigInit.monthCount === 5,
    "multi-month 60-photo gallery defaults to All Dates virtual sliding ring (all 60 photos, 5 months)",
    JSON.stringify(bigInit),
  );
  assert(!bigInit.oldRoomSwitcherExists, "legacy multi-hall top room switcher is removed");
  assert(
    bigInit.statusText.includes("全部日期") && bigInit.statusText.includes("/ 60 帧"),
    "bottom status shows All Dates + live month + total 60 frames",
    bigInit.statusText,
  );
  assert(
    bigInit.photoTexActive <= 48 && bigInit.plaqueTexActive <= 48,
    "initial virtual ring GPU textures stay within LRU cap (<=48 photos, <=48 plaques)",
    `photo=${bigInit.photoTexActive}, plaque=${bigInit.plaqueTexActive}, total=${bigInit.texActive}`,
  );
  await cdp.shot("05_corridor_all_dates_1440");

  // Continuously scroll > 1.35 full laps (~48+ frames forward) across multiple months!
  const seenMonths = new Set([bigInit.cursorMonth]);
  const thStartLap = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamTh)`);
  for (let step = 0; step < 18; step++) {
    await cdp.wheel(720, 450, 340);
    await sleep(160);
    const cm = await cdp.eval(`document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-cursor-month') || ''`);
    if (cm) seenMonths.add(cm);
  }
  await sleep(900);

  const afterLap = await cdp.eval(`(() => {
    const st = document.querySelector('[data-corridor-stage]');
    return {
      camTh: parseFloat(st?.getAttribute('data-corridor-cam-th') || 'NaN'),
      cursorIndex: parseInt(st?.getAttribute('data-corridor-cursor-index') || '-1', 10),
      cursorMonth: st?.getAttribute('data-corridor-cursor-month') || '',
      statusText: document.querySelector('[data-corridor-status]')?.textContent?.trim() || '',
      photoTexActive: parseInt(st?.getAttribute('data-webgl-photo-textures-active') || '0', 10),
      plaqueTexActive: parseInt(st?.getAttribute('data-webgl-plaque-textures-active') || '0', 10),
      texturesEvicted: parseInt(st?.getAttribute('data-webgl-textures-evicted') || '0', 10),
      texActive: parseInt(st?.getAttribute('data-webgl-textures-active') || '0', 10),
      health: window.__dhCorridorHealth(),
    };
  })()`);
  const deltaTh = Math.abs(afterLap.camTh - thStartLap);
  assert(
    deltaTh > Math.PI * 2.0,
    "strolled continuously > 1 full lap (> 2π rad) through virtual sliding corridor",
    `deltaTh=${deltaTh.toFixed(2)} rad, cursor=${afterLap.cursorIndex}, status=${afterLap.statusText}`,
  );
  assert(
    seenMonths.size >= 3,
    "continuous strolling seamlessly traversed >= 3 distinct months",
    `seenMonths=${Array.from(seenMonths).join(" -> ")}`,
  );
  assert(
    afterLap.photoTexActive <= 48 && afterLap.plaqueTexActive <= 48 && afterLap.texturesEvicted > 0,
    "LRU cache strictly enforces <=48 cap and actively evicts old WebGL textures via gl.deleteTexture",
    JSON.stringify({
      photoTexActive: afterLap.photoTexActive,
      plaqueTexActive: afterLap.plaqueTexActive,
      texturesEvicted: afterLap.texturesEvicted,
      texActive: afterLap.texActive,
    }),
  );
  assert(afterLap.health.activeContexts === 1, "activeContexts stays 1 during >1 lap virtual streaming");
  await cdp.shot("05b_corridor_stroll_cross_month_1440");

  // Focus & open detail inside 60-photo All Dates corridor -> verify detail counter spans full 60 frames
  let bigHit = false;
  for (const [px, py] of probePoints) {
    await cdp.clickAt(px, py);
    await sleep(160);
    if (await cdp.eval(`Boolean(document.querySelector('[data-corridor-enter-detail]'))`)) {
      bigHit = true;
      break;
    }
  }
  assert(bigHit, "clicking artwork after >1 lap virtual rebinding still focuses cleanly");
  await sleep(950);
  await cdp.click('[data-corridor-enter-detail]');
  await cdp.waitFor(`document.querySelector('[data-corridor-detail]')`);
  await sleep(400);
  const bigDetailCounter = await cdp.eval(`document.querySelector('[data-corridor-detail-counter]')?.textContent?.trim() || ''`);
  assert(bigDetailCounter.endsWith("/ 60"), "detail overlay pages across full 60-photo list", bigDetailCounter);
  await cdp.key("ArrowRight", "ArrowRight");
  await sleep(180);
  await cdp.key("Escape", "Escape");
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-detail-open') === 'false'`);
  await sleep(400);
  await cdp.key("Escape", "Escape"); // step back to walking pose
  await sleep(800);

  // Quick-jump to a specific month while staying in All Dates mode
  await cdp.click('[data-corridor-month-trigger]');
  await cdp.waitFor(`document.querySelector('[data-corridor-month-menu]')`);
  await cdp.click('[data-corridor-month-jump="2024-02"]');
  await sleep(900);
  const afterJump = await cdp.eval(`({
    scope: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-scope'),
    cursorMonth: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-cursor-month'),
    cursorIndex: parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-cursor-index') || '-1', 10),
    statusText: document.querySelector('[data-corridor-status]')?.textContent?.trim() || '',
  })`);
  assert(
    afterJump.scope === "all" && afterJump.cursorMonth === "2024-02" && afterJump.cursorIndex >= 40,
    "quick-jump glides directly to 2024-02 inside All Dates continuous corridor",
    JSON.stringify(afterJump),
  );

  // One-click "Only View Month" filter -> 2025-11 (14 photos)
  await cdp.click('[data-corridor-month-trigger]');
  await cdp.waitFor(`document.querySelector('[data-corridor-month-menu]')`);
  await cdp.click('[data-corridor-month-option="2025-11"]');
  await sleep(1100);
  const filteredMonth = await cdp.eval(`({
    scope: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-scope'),
    totalPhotos: parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-total-photos') || '0', 10),
    virtualMode: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-virtual'),
    statusText: document.querySelector('[data-corridor-status]')?.textContent?.trim() || '',
    hasResetBtn: Boolean(document.querySelector('[data-corridor-month-reset]')),
    health: window.__dhCorridorHealth(),
  })`);
  assert(
    filteredMonth.scope === "2025-11" &&
      filteredMonth.totalPhotos === 14 &&
      filteredMonth.virtualMode === "false" &&
      filteredMonth.hasResetBtn &&
      filteredMonth.health.activeContexts === 1,
    "selecting a month filters corridor to that month (14 frames) with zero WebGL context leaks",
    JSON.stringify(filteredMonth),
  );
  await cdp.shot("05c_corridor_month_filtered_1440");

  // One-click reset back to "All Dates"
  await cdp.click('[data-corridor-month-reset]');
  await sleep(1000);
  const backToAll = await cdp.eval(`({
    scope: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-scope'),
    totalPhotos: parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-total-photos') || '0', 10),
    virtualMode: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-virtual'),
    health: window.__dhCorridorHealth(),
  })`);
  assert(
    backToAll.scope === "all" && backToAll.totalPhotos === 60 && backToAll.virtualMode === "true" && backToAll.health.activeContexts === 1,
    "one-click reset restores All Dates 60-photo virtual corridor cleanly",
    JSON.stringify(backToAll),
  );

  // =========================================================================
  // 5. Rapid 3-View Stress Switching (wall <-> deck <-> corridor) + WebGL Leak Check
  // =========================================================================
  const views = ["wall", "deck", "corridor", "wall", "corridor", "deck", "wall", "corridor"];
  for (const v of views) {
    await cdp.click(`[data-view-tab="${v}"]`);
    await sleep(220);
    const curView = await cdp.eval(`document.querySelector('[data-gallery-exhibit]')?.getAttribute('data-active-view')`);
    assert(curView === v, `view switch -> ${v}`);
    const h = await cdp.eval(`window.__dhCorridorHealth()`);
    const expectedCtx = v === "corridor" ? 1 : 0;
    assert(
      h.activeContexts === expectedCtx && h.totalCreated - h.totalDisposed === expectedCtx,
      `WebGL context health on ${v} (expected active=${expectedCtx})`,
      JSON.stringify(h),
    );
  }

  // =========================================================================
  // 6. Graceful WebGL Context Lost -> 2D Canvas Fallback + Full 60-Photo Stroll
  // =========================================================================
  await cdp.eval(`(() => {
    const cv = document.querySelector('[data-corridor-canvas="webgl"]');
    if (!cv) throw new Error('missing webgl canvas');
    cv.dispatchEvent(new Event('webglcontextlost', { cancelable: true }));
  })()`);
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-engine') === 'fallback2d'`);
  await cdp.waitFor(`document.querySelector('[data-corridor-fallback-banner]')`);
  const fbBefore = await cdp.eval(`({
    total: parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-total-photos') || '0', 10),
    cursor: parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-cursor-index') || '0', 10),
  })`);
  for (let s = 0; s < 12; s++) {
    await cdp.wheel(720, 450, 340);
    await sleep(80);
  }
  await sleep(450);
  const fbAfter = await cdp.eval(`parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-cursor-index') || '0', 10)`);
  assert(
    fbBefore.total === 60 && fbAfter > 18,
    "webglcontextlost degrades to 2D Canvas fallback with full 60-photo virtual strolling (>18 frames)",
    `total=${fbBefore.total}, cursor=${fbBefore.cursor} -> ${fbAfter}`,
  );

  // =========================================================================
  // 7. Admin In-Place WYSIWYG Edit inside 3D Corridor Detail (no WebGL reset)
  // =========================================================================
  await cdp.eval(`localStorage.setItem("dh_tokens", ${JSON.stringify(JSON.stringify(adminTokens))})`);
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn?view=corridor`);
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')`);
  await sleep(1600);
  const createdBeforeAdminEdit = await cdp.eval(`window.__dhCorridorHealth().totalCreated`);

  // Focus first hittable artwork then open detail via nameplate button
  for (const [px, py] of probePoints) {
    await cdp.clickAt(px, py);
    await sleep(140);
    if (await cdp.eval(`Boolean(document.querySelector('[data-corridor-nameplate]'))`)) break;
  }
  await cdp.waitFor(`document.querySelector('[data-corridor-enter-detail]')`);
  await cdp.click('[data-corridor-enter-detail]');
  await cdp.waitFor(`document.querySelector('[data-corridor-edit-btn]')`);
  await cdp.click('[data-corridor-edit-btn]');
  await cdp.waitFor(`document.querySelector('[data-photo-edit-panel]')`);
  await cdp.setInput('[data-edit-title]', "环廊原地编辑验证标题");
  await cdp.click('[data-edit-save]');
  await sleep(450);
  const updatedTitle = await cdp.eval(`document.querySelector('[data-corridor-detail] h2')?.textContent || ""`);
  const createdAfterAdminEdit = await cdp.eval(`window.__dhCorridorHealth().totalCreated`);
  assert(updatedTitle === "环廊原地编辑验证标题", "admin in-place edit updates corridor detail immediately", updatedTitle);
  assert(createdAfterAdminEdit === createdBeforeAdminEdit, "metadata edit does not recreate WebGL context");
  await cdp.eval(`localStorage.clear(); sessionStorage.clear();`);

  // =========================================================================
  // 8. Mobile (390x844): 3-Tab Top Bar, Multi-Month Bottom Dock, Touch Drag & Detail
  // =========================================================================
  await cdp.setViewport(390, 844, true);
  await cdp.navigate(`${baseUrl}/g/big-corridor`);
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')`);
  await sleep(1600);

  const mobileLayout = await cdp.eval(`(() => {
    const tabs = ['wall', 'deck', 'corridor'].map((k) => {
      const el = document.querySelector('[data-view-tab="' + k + '"]');
      const r = el?.getBoundingClientRect();
      return { k, visible: Boolean(r && r.width > 20 && r.height > 20) };
    });
    const mBtn = document.querySelector('[data-corridor-month-trigger]')?.getBoundingClientRect();
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      scrollW: document.documentElement.scrollWidth,
      innerW: window.innerWidth,
      tabs,
      monthTriggerVisible: Boolean(mBtn && mBtn.width > 40 && mBtn.right <= window.innerWidth + 1),
      engine: document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-engine'),
      totalPhotos: parseInt(document.querySelector('[data-corridor-stage]')?.getAttribute('data-corridor-total-photos') || '0', 10),
    };
  })()`);
  assert(!mobileLayout.overflowX, "mobile 390px 3D corridor has zero horizontal overflow", `${mobileLayout.scrollW}/${mobileLayout.innerW}`);
  assert(mobileLayout.tabs.every((t) => t.visible), "all 3 view tabs visible on 390px mobile", JSON.stringify(mobileLayout.tabs));
  assert(mobileLayout.monthTriggerVisible && mobileLayout.totalPhotos === 60, "mobile 390px shows All Dates month picker with 60 frames", JSON.stringify(mobileLayout));
  await cdp.shot("06_corridor_mobile_390");

  // Single-finger drag on mobile
  const mobTh0 = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamTh)`);
  await cdp.drag(300, 420, 100, 420, 8, 16);
  await sleep(450);
  const mobTh1 = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamTh)`);
  assert(Math.abs(mobTh1 - mobTh0) > 0.08, "mobile single-finger drag moves along curved corridor", `${mobTh0} -> ${mobTh1}`);

  // Tap a painting on mobile -> focus -> open detail -> check zero overflow
  const mobProbes = [[220, 420], [195, 420], [280, 420], [110, 420], [250, 380], [150, 380]];
  for (const [px, py] of mobProbes) {
    await cdp.clickAt(px, py);
    await sleep(150);
    if (await cdp.eval(`Boolean(document.querySelector('[data-corridor-enter-detail]'))`)) break;
  }
  await cdp.waitFor(`document.querySelector('[data-corridor-enter-detail]')`);
  await sleep(950);
  await cdp.click('[data-corridor-enter-detail]');
  await cdp.waitFor(`document.querySelector('[data-corridor-detail]')`);
  await sleep(450);
  const mobDetailOverflow = await cdp.eval(`document.documentElement.scrollWidth > window.innerWidth`);
  assert(!mobDetailOverflow, "mobile 390px detail narrative panel has zero horizontal overflow");
  await cdp.shot("07_corridor_detail_mobile_390");

  // =========================================================================
  // 9. Reduced Motion (`prefers-reduced-motion: reduce`) Check
  // =========================================================================
  await cdp.send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-reduced-motion", value: "reduce" }],
  });
  await cdp.setViewport(1440, 900, false);
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn?view=corridor`);
  await cdp.waitFor(`document.querySelector('[data-corridor-stage]')`);
  await sleep(260);
  const rmR = await cdp.eval(`parseFloat(document.querySelector('[data-corridor-stage]').dataset.corridorCamR)`);
  assert(Math.abs(rmR - 15.6) < 0.05, "prefers-reduced-motion skips 1400ms intro glide immediately", `r=${rmR}`);

  assert(cdp.errors.length === 0, "zero console/page errors across entire 3D Corridor E2E suite", cdp.errors.join("; "));
  console.log("\nALL RHEA-327 / RHEA-349 3D CORRIDOR E2E CHECKS PASSED!");
  ws.close();
} catch (err) {
  console.error(err);
  process.exitCode = 1;
} finally {
  if (chromeProc) chromeProc.kill("SIGKILL");
  if (dhProc) dhProc.kill("SIGTERM");
  await sleep(250);
  try {
    fs.rmSync(tmpRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  } catch {
    // ignore late chrome profile lock cleanup
  }
}
