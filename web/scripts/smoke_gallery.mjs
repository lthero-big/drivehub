#!/usr/bin/env node
/**
 * RHEA-326 end-to-end real-server + real-Chrome verification for DriveHub Public Creative Photo Gallery:
 *   - Real DriveHub Rust binary serving built `web/dist` + multi-chapter test photo directory with EXIF/GPS
 *   - DriveHub admin flow: publish folder as gallery from FileBrowser, manage on #/galleries, live thumbnail warmup progress
 *   - Admin in-place WYSIWYG editing inside /g/{slug} (title, location, caption, featured, cover)
 *   - Strict anonymous visitor isolation on /g/ and /g/{slug} (0 auth/admin API requests, 0 login redirects, GPS stripped)
 *   - Spatial Wall (1440px): chapter districts + streets, in-place district-locked expansion (neighboring districts stationary),
 *     25% overview toggle, chapter quick-fly, Esc collapse
 *   - Photo Deck (1440px): two-digit odometer, dominant-color ambient backdrop, drag-and-fling advance, short-drag spring-back,
 *     ArrowLeft fly-in, Darkroom dark theme, prefers-reduced-motion check
 *   - Password-protected gallery gate (/g/secret-film): 401 gate, wrong password error, unlock into deck
 *   - Mobile (390x844): vertical chapter collage feed, bottom narrative drawer, mobile Photo Deck, zero horizontal overflow
 *
 * Usage:
 *   SHOTS=/tmp/rhea326-shots node scripts/smoke_gallery.mjs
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
from PIL.TiffImagePlugin import IFDRational

root = sys.argv[1]

scenes = [
    # Chapter 1: 01-清水秋枫 (5 photos, 2026-11, including genuine 9:16 Nikon Z 30, 3:2 Fujifilm, 1:1 Leica, no-EXIF fallback)
    ("Photos/Kyoto/01-清水秋枫/kiyomizu_sunset.jpg", 1200, 800, [(186, 62, 34), (242, 160, 72), (56, 32, 30)], "hills", "FUJIFILM", "X-T5", "XF35mmF1.4 R", "2026:11:14 16:48:12", 400),
    ("Photos/Kyoto/01-清水秋枫/maple_alley.jpg", 720, 1280, [(148, 38, 28), (224, 114, 52), (40, 24, 22)], "arches", "NIKON CORPORATION", "NIKON Z 30", "NIKKOR Z DX 24mm f/1.7", "2026:11:14 15:22:05", 100),
    ("Photos/Kyoto/01-清水秋枫/temple_eaves.jpg", 1080, 1080, [(92, 68, 48), (218, 178, 128), (38, 30, 26)], "roof", "LEICA", "Q3", "Summilux 28mm", "2026:11:14 14:10:30", 160),
    ("Photos/Kyoto/01-清水秋枫/stone_lantern.jpg", 860, 1160, [(84, 96, 68), (192, 166, 118), (34, 42, 32)], "lantern", "", "", "", "2026:11:14 13:05:11", 0),
    ("Photos/Kyoto/01-清水秋枫/red_leaves_water.jpg", 1280, 780, [(168, 46, 36), (78, 92, 86), (228, 146, 82)], "water", "SONY", "A7C II", "FE 40mm F2.5 G", "2026:11:14 11:42:00", 100),

    # Chapter 2: 02-岚山晨雾 (4 photos, 2026-10, cool misty greens & gold dawn)
    ("Photos/Kyoto/02-岚山晨雾/bamboo_mist.jpg", 720, 1280, [(44, 88, 66), (176, 204, 182), (24, 48, 38)], "bamboo", "NIKON CORPORATION", "NIKON Z 30", "NIKKOR Z DX 24mm f/1.7", "2026:10:15 06:34:20", 800),
    ("Photos/Kyoto/02-岚山晨雾/togetsukyo_dawn.jpg", 1280, 820, [(96, 124, 142), (236, 198, 148), (44, 58, 72)], "hills", "LEICA", "Q3", "Summilux 28mm", "2026:10:15 06:58:44", 200),
    ("Photos/Kyoto/02-岚山晨雾/river_boat.jpg", 1120, 920, [(62, 102, 108), (204, 212, 206), (32, 52, 58)], "water", "SONY", "A7C II", "FE 40mm F2.5 G", "2026:10:15 07:45:10", 125),
    ("Photos/Kyoto/02-岚山晨雾/moss_garden.jpg", 1000, 1000, [(58, 108, 62), (168, 194, 134), (28, 52, 30)], "lantern", "FUJIFILM", "X-T5", "XF23mmF2 R WR", "2026:10:15 08:20:00", 250),

    # Chapter 3: 03-鸭川暮色 (3 photos, 2026-12, twilight blues & warm dusk amber)
    ("Photos/Kyoto/03-鸭川暮色/kamogawa_bluehour.jpg", 1280, 800, [(34, 54, 96), (222, 132, 84), (18, 26, 48)], "water", "LEICA", "Q3", "Summilux 28mm", "2026:12:02 17:38:15", 1600),
    ("Photos/Kyoto/03-鸭川暮色/pontocho_glow.jpg", 820, 1160, [(42, 34, 48), (242, 174, 88), (164, 62, 42)], "lantern", "FUJIFILM", "X-T5", "XF35mmF1.4 R", "2026:12:02 18:45:02", 3200),
    ("Photos/Kyoto/03-鸭川暮色/rainy_bridge.jpg", 1180, 820, [(48, 66, 88), (186, 152, 116), (22, 30, 42)], "arches", "SONY", "A7C II", "FE 40mm F2.5 G", "2026:12:02 19:30:40", 1600),

    # Password gallery: Photos/SecretFilm (3 moody film frames)
    ("Photos/SecretFilm/midnight_cafe.jpg", 1200, 820, [(46, 36, 30), (218, 158, 86), (24, 18, 16)], "lantern", "CONTAX", "T3", "Sonnar 35mm", "2026:10:21 22:15:00", 800),
    ("Photos/SecretFilm/harbor_fog.jpg", 840, 1160, [(58, 76, 92), (192, 202, 210), (28, 38, 48)], "water", "CONTAX", "T3", "Sonnar 35mm", "2026:10:22 05:50:12", 400),
    ("Photos/SecretFilm/quiet_window.jpg", 1160, 840, [(134, 118, 102), (236, 224, 206), (62, 54, 48)], "roof", "CONTAX", "T3", "Sonnar 35mm", "2026:10:22 10:12:40", 200),
]

def lerp(a, b, t):
    return int(a + (b - a) * t)

for rel, w, h, pal, motif, make, model, lens, dt, iso in scenes:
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
    # Paint atmospheric photographic-like silhouettes and light orbs
    sun_x, sun_y = int(w * 0.68), int(h * 0.30)
    for rad in range(min(w, h) // 3, 20, -18):
        alpha = int(18 + (1 - rad / (min(w, h) / 3)) * 55)
        draw.ellipse((sun_x - rad, sun_y - rad, sun_x + rad, sun_y + rad), fill=(255, 240, 210, alpha))

    if motif == "hills":
        pts1 = [(0, int(h * 0.62))] + [(x, int(h * (0.58 + 0.08 * math.sin(x / w * 5.2)))) for x in range(0, w + 40, 40)] + [(w, h), (0, h)]
        pts2 = [(0, int(h * 0.76))] + [(x, int(h * (0.74 + 0.06 * math.cos(x / w * 4.4 + 1.2)))) for x in range(0, w + 40, 40)] + [(w, h), (0, h)]
        draw.polygon(pts1, fill=(c2[0], c2[1], c2[2], 145))
        draw.polygon(pts2, fill=(max(10, c2[0] - 18), max(10, c2[1] - 18), max(10, c2[2] - 18), 215))
    elif motif == "bamboo":
        for i in range(11):
            bx = int((i + 0.4) * w / 11)
            bw = 14 + (i % 3) * 7
            draw.rectangle((bx, 0, bx + bw, h), fill=(c2[0], c2[1], c2[2], 130 + (i % 4) * 25))
            for ny in range(80, h, 140):
                draw.line((bx - 2, ny, bx + bw + 2, ny), fill=(210, 230, 210, 90), width=3)
    elif motif == "water":
        hor = int(h * 0.56)
        draw.rectangle((0, hor, w, h), fill=(c2[0], c2[1], c2[2], 150))
        for ry in range(hor + 14, h, 22):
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
        for rad in range(170, 24, -18):
            draw.ellipse((cx - rad, cy - rad, cx + rad, cy + rad), fill=(255, 198, 118, 22))
        draw.rounded_rectangle((cx - 46, cy - 64, cx + 46, cy + 64), radius=24, fill=(255, 214, 138, 225))
        draw.rectangle((cx - 56, cy - 76, cx + 56, cy - 58), fill=(36, 26, 22, 235))
        draw.rectangle((cx - 56, cy + 58, cx + 56, cy + 74), fill=(36, 26, 22, 235))
    else:
        draw.polygon([(0, int(h * 0.42)), (int(w * 0.68), int(h * 0.18)), (w, int(h * 0.34)), (w, h), (0, h)], fill=(c2[0], c2[1], c2[2], 160))
        draw.rectangle((int(w * 0.18), int(h * 0.46), int(w * 0.82), int(h * 0.84)), fill=(255, 244, 224, 58))

    img = img.filter(ImageFilter.GaussianBlur(radius=0.8))

    # Write genuine EXIF metadata (skip when make/model/iso empty to test graceful no-EXIF fallback)
    if make or model:
        exif = Image.Exif()
        exif[0x010F] = make         # Make
        exif[0x0110] = model        # Model
        exif[0x0132] = dt           # DateTime (IFD0)
        exif_ifd = exif.get_ifd(0x8769)
        exif_ifd[0x9003] = dt       # DateTimeOriginal
        exif_ifd[0x8827] = iso      # ISOSpeedRatings
        exif_ifd[0xA434] = lens     # LensModel
        if "NIKON" in make.upper():
            exif_ifd[0x920A] = IFDRational(24, 1)  # FocalLength 24mm
            exif_ifd[0x829D] = IFDRational(17, 10) # FNumber f/1.7
            exif_ifd[0x829A] = IFDRational(1, 250) # ExposureTime 1/250s
        else:
            exif_ifd[0x920A] = IFDRational(35, 1)  # FocalLength 35mm
            exif_ifd[0x829D] = IFDRational(20, 10) # FNumber f/2.0
            exif_ifd[0x829A] = IFDRational(1, 250) # ExposureTime 1/250s
        img.save(full, "JPEG", quality=88, exif=exif.tobytes())
    else:
        img.save(full, "JPEG", quality=88)
    import datetime as _dt
    ts = _dt.datetime.strptime(dt, "%Y:%m:%d %H:%M:%S").timestamp()
    os.utime(full, (ts, ts))

os.makedirs(os.path.join(root, "PrivateDocs"), exist_ok=True)
with open(os.path.join(root, "PrivateDocs/secret.txt"), "w") as f:
    f.write("top secret private document — must never be exposed via /api/g/*")
print("generated", len(scenes), "photos")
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
    this.responses = [];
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
      } else if (msg.method === "Network.responseReceived") {
        this.responses.push({ url: msg.params.response.url, status: msg.params.response.status });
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
    this.responses = [];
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
    await sleep(150);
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
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x: box.x, y: box.y, button: "left", clickCount: 1 });
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: box.x, y: box.y, button: "left", clickCount: 1 });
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
  async key(keyName, code = keyName) {
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", key: keyName, code });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", key: keyName, code });
  }
  async drag(x0, y0, x1, y1, steps = 12, stepDelay = 12) {
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x: x0, y: y0, button: "left", clickCount: 1 });
    for (let i = 1; i <= steps; i++) {
      const x = x0 + ((x1 - x0) * i) / steps;
      const y = y0 + ((y1 - y0) * i) / steps;
      await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, buttons: 1 });
      await sleep(stepDelay);
    }
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: x1, y: y1, button: "left", clickCount: 1 });
  }
  async waitImagesLoaded(selector = "img", timeout = 10000) {
    await this.waitFor(
      `(() => {
        const imgs = Array.from(document.querySelectorAll(${JSON.stringify(selector)}));
        const active = imgs.filter((img) => {
          if (img.getAttribute('loading') !== 'lazy') return true;
          const r = img.getBoundingClientRect();
          return r.width > 0 && r.height > 0 && r.right > 0 && r.left < window.innerWidth && r.bottom > 0 && r.top < window.innerHeight;
        });
        return active.length > 0 && active.every((img) => img.complete && img.naturalWidth > 0);
      })()`,
      timeout,
    );
  }
  async shot(name) {
    if (!SHOTS) return;
    await sleep(220);
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(path.join(SHOTS, `${name}.png`), Buffer.from(data, "base64"));
    console.log(`SHOT ${name}.png`);
  }
}

const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "dh-rhea326-"));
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

  // Bootstrap admin user + mount local photo directory
  const clientHeaders = { "content-type": "application/json", "x-drivehub-client": "web/0.1.2", "x-drivehub-api": "1" };
  const initResp = await fetch(`${baseUrl}/api/auth/init`, {
    method: "POST",
    headers: clientHeaders,
    body: JSON.stringify({ username: "admin", email: "admin@example.com", password: "Password123!" }),
  });
  assert(initResp.ok, "bootstrap admin user", `status=${initResp.status}`);
  const adminTokens = await initResp.json();

  const mountResp = await fetch(`${baseUrl}/api/mounts`, {
    method: "POST",
    headers: { ...clientHeaders, authorization: `Bearer ${adminTokens.access_token}` },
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

  // Launch real headless Google Chrome with CDP
  const cdpPort = await getFreePort();
  chromeProc = spawn(
    chromePath,
    [
      "--headless=new",
      "--no-sandbox",
      "--disable-gpu",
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
  assert(Boolean(wsUrl), "connect to headless Chrome CDP");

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
  // FLOW A: DriveHub Admin — Publish folder from FileBrowser & Manage on #/galleries
  // =========================================================================
  await cdp.navigate(`${baseUrl}/`);
  await cdp.waitFor(`document.readyState === 'complete'`);
  await cdp.eval(`localStorage.setItem("dh_tokens", ${JSON.stringify(JSON.stringify(adminTokens))})`);
  await cdp.eval(`location.hash = "#/files/local/Photos/Kyoto"; location.reload();`);
  await cdp.waitFor(`document.querySelector('[data-publish-current-gallery]')`);
  assert(true, "FileBrowser shows publish-as-gallery action for logged-in admin");

  // Click toolbar "发布此文件夹为公开相册"
  await cdp.click('[data-publish-current-gallery]');
  await cdp.waitFor(`document.querySelector('[data-gallery-form]')`);
  const prefilled = await cdp.eval(`({
    rootPath: document.querySelector('[data-gallery-rootpath-input]')?.value,
    slug: document.querySelector('[data-gallery-slug-input]')?.value,
    title: document.querySelector('[data-gallery-title-input]')?.value,
  })`);
  assert(prefilled.rootPath === "/local/Photos/Kyoto", "publish modal prefills root_path", prefilled.rootPath);
  assert(prefilled.slug === "kyoto", "publish modal suggests clean slug", prefilled.slug);

  // Customize title, slug, subtitle and enable original download, then publish
  await cdp.setInput('[data-gallery-title-input]', "京都秋日胶片志");
  await cdp.setInput('[data-gallery-slug-input]', "kyoto-autumn");
  await cdp.setInput('[data-gallery-subtitle-input]', "清水秋枫 · 岚山晨雾 · 鸭川暮色");
  await cdp.eval(`(() => {
    const sw = Array.from(document.querySelectorAll('[data-gallery-form] [role="switch"]')).find((el) => el.getAttribute('aria-label')?.includes('下载原图'));
    if (sw) sw.click();
  })()`);
  await cdp.click('[data-gallery-form-submit]');
  await cdp.waitFor(`document.querySelector('[data-gallery-created]')`);
  assert(true, "published public gallery /g/kyoto-autumn from FileBrowser");

  // Also create a password-protected gallery via admin API for Gate testing
  const pwGalResp = await fetch(`${baseUrl}/api/galleries`, {
    method: "POST",
    headers: { ...clientHeaders, authorization: `Bearer ${adminTokens.access_token}` },
    body: JSON.stringify({
      slug: "secret-film",
      title: "深夜胶片暗房",
      subtitle: "凭密码入场的 35mm 私藏底片",
      root_path: "/local/Photos/SecretFilm",
      default_view: "deck",
      theme: "dark",
      visibility: "password",
      password: "film2026",
      allow_download: false,
      strip_gps: true,
      show_exif: true,
      recursive: true,
    }),
  });
  assert(pwGalResp.ok, "created password gallery /g/secret-film");

  // Navigate to #/galleries sidebar route & test live thumbnail warmup progress
  await cdp.navigate(`${baseUrl}/#/galleries`);
  await cdp.waitFor(`document.querySelector('[data-gallery-admin-card="kyoto-autumn"]')`);
  await cdp.waitFor(`document.querySelector('[data-gallery-admin-card="secret-film"]')`);
  assert(true, "#/galleries displays both published galleries");

  // Trigger warmup on kyoto-autumn and wait until 100% done
  await sleep(300);
  await cdp.click('[data-warmup-gallery="kyoto-autumn"]');
  await cdp.waitFor(`document.querySelector('[data-warmup-progress="kyoto-autumn"]')?.textContent?.includes('100%')`, 45000);
  const warmupText = await cdp.eval(`document.querySelector('[data-warmup-progress="kyoto-autumn"]')?.textContent`);
  assert(warmupText.includes("12 / 12"), "live thumbnail warmup completed 12 / 12", warmupText.trim());
  await cdp.shot("07_admin_galleries_1440");

  // =========================================================================
  // FLOW B: Admin In-Place WYSIWYG Editing inside /g/kyoto-autumn
  // =========================================================================
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn`);
  await cdp.waitFor(`document.querySelector('[data-gallery-exhibit="kyoto-autumn"]')`);
  await cdp.waitFor(`document.querySelector('[data-gallery-edit-toggle]')`);
  assert(true, "admin sees Edit Mode toggle on /g/kyoto-autumn");

  // Enable edit mode, expand first photo, wait for 420ms expansion settle, then write handwritten story + set featured + set as cover
  await cdp.click('[data-gallery-edit-toggle]');
  await sleep(300);
  const firstRel = await cdp.eval(`document.querySelector('[data-key="c:0,0:0"]')?.getAttribute('data-wall-card') || document.querySelector('[data-wall-card]')?.getAttribute('data-wall-card')`);
  assert(Boolean(firstRel), "found first wall card to edit", firstRel);
  await cdp.click(`[data-key="c:0,0:0"]`);
  await cdp.waitFor(`document.querySelector('[data-photo-edit-panel]')`);
  await sleep(540); // wait for 420ms CSS expansion + camera fly to settle completely

  await cdp.setInput('[data-edit-title]', "清水舞台的最后一缕暖红");
  await cdp.setInput('[data-edit-location]', "京都 · 清水寺");
  await cdp.setInput(
    '[data-edit-caption]',
    "四点四十分的晚霞斜切过木构舞台，整片枫林像被暗房安全灯点亮，风吹过廊檐时只剩下木地板和快门的声音。",
  );
  await cdp.click('[data-edit-featured]');
  await cdp.waitFor(`document.querySelector('[data-edit-featured]')?.getAttribute('aria-pressed') === 'true'`);
  await cdp.waitFor(`document.querySelector('[data-edit-featured]')?.textContent?.includes('已精选')`);
  assert(true, "featured toggle saved cleanly (已精选)");

  await cdp.click('[data-edit-cover]');
  await cdp.waitFor(`document.querySelector('[data-edit-cover]')?.textContent?.includes('当前封面')`);
  assert(true, "cover toggle saved cleanly (当前封面)");
  await cdp.shot("08_admin_inline_edit_1440");

  // Regression #2: Editing a photo after panning must NOT snap camera back to origin
  await cdp.click('[data-wall-collapse]');
  await sleep(300);
  await cdp.drag(920, 460, 520, 340, 10, 14);
  await sleep(450);
  const secondRel = await cdp.eval(`(() => {
    const cards = Array.from(document.querySelectorAll('[data-wall-card]'));
    const pick = cards.find((c) => {
      const r = c.getBoundingClientRect();
      return c.getAttribute('data-wall-card') !== ${JSON.stringify(firstRel)} && r.left > 80 && r.right < 1360 && r.top > 90 && r.bottom < 780;
    }) || cards[0];
    return pick?.getAttribute('data-wall-card') || '';
  })()`);
  assert(Boolean(secondRel), "found second card for camera-stability regression", secondRel);
  await cdp.click(`[data-wall-card="${secondRel}"]`);
  await cdp.waitFor(`document.querySelector('[data-wall-card="${secondRel}"][data-expanded="true"]')`);
  await sleep(550);

  const camBeforeEdit = await cdp.eval(`window.__dhFoliaWallDebug()?.camera || null`);
  await cdp.setInput('[data-edit-title]', "岚山晨雾与静水");
  await cdp.click('[data-edit-save]');
  await sleep(500);
  const camAfterEdit = await cdp.eval(`window.__dhFoliaWallDebug()?.camera || null`);
  assert(
    camBeforeEdit && camAfterEdit && Math.abs(camAfterEdit.x - camBeforeEdit.x) < 12 && Math.abs(camAfterEdit.y - camBeforeEdit.y) < 12,
    "editing keeps Folia Wall camera anchored (no jump back to origin)",
    `before=${JSON.stringify(camBeforeEdit)} after=${JSON.stringify(camAfterEdit)}`,
  );

  // Regression #3: Handing off from Splicing Wall -> Photo Deck, flipping to next card, then editing must NOT snap back to initialRel
  await cdp.click('[data-open-in-deck]');
  await cdp.waitFor(`document.querySelector('[data-photo-deck]')`);
  await sleep(300);
  const handedOffRel = await cdp.eval(`document.querySelector('[data-deck-depth="0"]')?.getAttribute('data-deck-card')`);
  assert(handedOffRel === secondRel, "Splicing Wall handed off exact photo into Photo Deck", handedOffRel);

  await cdp.click('[data-deck-next]');
  await sleep(520);
  const flippedState = await cdp.eval(`({
    rel: document.querySelector('[data-deck-depth="0"]')?.getAttribute('data-deck-card'),
    odo: document.querySelector('[data-deck-odometer] [aria-label]')?.getAttribute('aria-label'),
  })`);
  assert(flippedState.rel && flippedState.rel !== secondRel, "Photo Deck flipped to next photo after handoff", `${flippedState.odo}:${flippedState.rel}`);

  await cdp.setInput('[data-edit-caption]', "翻页后在相纸叠卡原地补充的说明，保存后不应弹回首张。");
  await cdp.click('[data-edit-save]');
  await sleep(500);
  const afterDeckEditState = await cdp.eval(`({
    rel: document.querySelector('[data-deck-depth="0"]')?.getAttribute('data-deck-card'),
    odo: document.querySelector('[data-deck-odometer] [aria-label]')?.getAttribute('aria-label'),
  })`);
  assert(
    afterDeckEditState.rel === flippedState.rel && afterDeckEditState.odo === flippedState.odo,
    "editing after flipping in Photo Deck does not snap back to initialRel",
    `${afterDeckEditState.odo}:${afterDeckEditState.rel}`,
  );

  // Reload to prove persistence of title, location, caption, AND featured state from SQLite photo_meta
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn`);
  await cdp.waitFor(`document.querySelector('[data-wall-card="${firstRel}"]')`);
  const hasStarOnWall = await cdp.eval(`Boolean(document.querySelector('[data-wall-card="${firstRel}"] [title="精选作品"]'))`);
  assert(hasStarOnWall, "featured star indicator persisted on Spatial Wall after reload");
  await cdp.click(`[data-wall-card="${firstRel}"]`);
  await cdp.waitFor(`document.querySelector('[data-wall-card="${firstRel}"][data-expanded="true"]')`);
  const persisted = await cdp.eval(`document.querySelector('[data-wall-card="${firstRel}"]')?.textContent || ''`);
  assert(
    persisted.includes("清水舞台的最后一缕暖红") && persisted.includes("京都 · 清水寺") && persisted.includes("手写说明"),
    "handwritten title, location, caption persisted after reload",
  );

  // =========================================================================
  // FLOW C: Pure Anonymous Visitor Verification (Zero Auth/Admin Leakage)
  // =========================================================================
  await cdp.eval(`localStorage.clear(); sessionStorage.clear();`);
  cdp.resetNet();

  // 1. Visit /g/ Overview anonymously
  await cdp.navigate(`${baseUrl}/g/`);
  await cdp.waitFor(`document.querySelector('[data-gallery-card="kyoto-autumn"]')`);
  await cdp.waitImagesLoaded('[data-gallery-card="kyoto-autumn"] img');

  const overviewState = await cdp.eval(`({
    pathname: location.pathname,
    hasAdminLink: Boolean(document.querySelector('[data-gallery-admin-link]')),
    hasPublicCard: Boolean(document.querySelector('[data-gallery-card="kyoto-autumn"]')),
    hasLockedCard: Boolean(document.querySelector('[data-gallery-card="secret-film"]')),
    lockedHasImg: Boolean(document.querySelector('[data-gallery-card="secret-film"] img')),
    lockedHasBadge: Boolean(document.querySelector('[data-gallery-card="secret-film"] [data-gallery-lock-badge]')),
  })`);
  assert(overviewState.pathname === "/g/", "anonymous /g/ does not redirect to login", overviewState.pathname);
  assert(!overviewState.hasAdminLink, "anonymous /g/ hides admin return link");
  assert(overviewState.hasPublicCard && overviewState.hasLockedCard, "overview lists public and password galleries");
  assert(!overviewState.lockedHasImg && overviewState.lockedHasBadge, "password gallery leaks no cover and displays lock badge");

  // Verify zero auth/admin/fs requests during anonymous visit
  const leakedReqs = cdp.requests.filter((r) =>
    /\/api\/(auth|admin|galleries|fs|shares|tasks|search)/.test(new URL(r.url).pathname),
  );
  assert(leakedReqs.length === 0, "anonymous /g/ sends ZERO auth/admin/fs API requests", JSON.stringify(leakedReqs));
  await cdp.shot("01_overview_1440");

  // 2. Click into /g/kyoto-autumn -> Spatial Wall (Regression #1a: strictly 1 GET /api/g/kyoto-autumn)
  const countDetailGets = () =>
    cdp.requests.filter((r) => r.method === "GET" && new URL(r.url).pathname === "/api/g/kyoto-autumn").length;
  const detailGetsBeforeEnter = countDetailGets();

  await cdp.click('[data-gallery-card="kyoto-autumn"]');
  await cdp.waitFor(`document.querySelector('[data-spatial-wall="desktop"]')`);
  await cdp.waitImagesLoaded('[data-spatial-wall="desktop"] img');
  await sleep(300);

  const detailGetsAfterEnter = countDetailGets() - detailGetsBeforeEnter;
  assert(
    detailGetsAfterEnter === 1,
    "first visit to /g/kyoto-autumn issues strictly 1 GET /api/g/kyoto-autumn (no duplicate fetch)",
    `count=${detailGetsAfterEnter}`,
  );

  const wallInit = await cdp.eval(`({
    debug: window.__dhFoliaWallDebug ? window.__dhFoliaWallDebug() : null,
    wallTabText: document.querySelector('[data-view-tab="wall"]')?.textContent?.trim() || '',
    hasEditBtn: Boolean(document.querySelector('[data-gallery-edit-toggle]')),
    monthPills: Array.from(document.querySelectorAll('[data-fw-dock] [data-month-pill]')).map((b) => b.getAttribute('data-month-pill')),
  })`);
  assert(wallInit.wallTabText === "拼接墙", "default wall tab label is unified as 拼接墙", wallInit.wallTabText);
  assert(
    wallInit.debug?.layoutMode === "continuous" && wallInit.debug?.infinite === true,
    "Folia wall boots in 360° infinite continuous mode for >= 6 photos",
    JSON.stringify({ mode: wallInit.debug?.layoutMode, infinite: wallInit.debug?.infinite, mounted: wallInit.debug?.mountedCards }),
  );
  assert(
    wallInit.debug?.seam?.visible === true && wallInit.debug?.seam?.width >= 120,
    "132px middle seam pillar renders open on initial load",
    JSON.stringify(wallInit.debug?.seam),
  );
  assert(
    wallInit.monthPills.includes("2026-12") && wallInit.monthPills.includes("2026-11") && wallInit.monthPills.includes("2026-10"),
    "bottom Dock displays sorted month filter capsules",
    JSON.stringify(wallInit.monthPills),
  );
  assert(!wallInit.hasEditBtn, "anonymous visitor sees zero edit controls");
  await cdp.shot("02_wall_light_1440");

  // 2b. Verify P2 60fps performance: zero resting will-change, zero card backdrop-filter, fast-path panning, DOM pool recycling, fetchpriority
  const p2RestCheck = await cdp.eval(`(() => {
    const restingCards = Array.from(document.querySelectorAll('.fw-card:not(.fw-expanded):not(.fw-springing):not(.fw-flipping)'));
    const anyRestingWillChange = restingCards.some((el) => getComputedStyle(el).willChange !== 'auto');
    const starBadge = document.querySelector('.fw-badge-star');
    const starBackdrop = starBadge ? getComputedStyle(starBadge).backdropFilter : 'none';
    const highPri = document.querySelectorAll('.fw-poster[fetchpriority="high"]').length;
    const lowPri = document.querySelectorAll('.fw-poster[fetchpriority="low"]').length;
    return { restingCount: restingCards.length, anyRestingWillChange, starBackdrop, highPri, lowPri };
  })()`);
  assert(
    p2RestCheck.restingCount >= 12 && !p2RestCheck.anyRestingWillChange,
    "P2: resting .fw-card elements have NO permanent will-change GPU layer explosion",
    JSON.stringify(p2RestCheck),
  );
  assert(
    p2RestCheck.starBackdrop === "none",
    "P2: resting card corner badge removes expensive backdrop-filter",
    p2RestCheck.starBackdrop,
  );
  assert(
    p2RestCheck.highPri > 0 && p2RestCheck.lowPri > 0,
    "P2: viewport center cards use fetchpriority=high while overscan cards use fetchpriority=low",
    `high=${p2RestCheck.highPri} low=${p2RestCheck.lowPri}`,
  );

  // Verify 360° infinite roaming drag + wheel + fast-path pan hits + node pool recycling + in-place seam recall preserving Y
  const camOrigin = await cdp.eval(`window.__dhFoliaWallDebug().camera`);
  await cdp.drag(1100, 450, 220, 210, 16, 10);
  await sleep(550);
  await cdp.drag(300, 300, 900, 480, 14, 10);
  await sleep(450);
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 720, y: 450, deltaX: 280, deltaY: 220 });
  await sleep(450);
  const afterRoam = await cdp.eval(`window.__dhFoliaWallDebug()`);
  assert(
    afterRoam.perf?.panFastPathHits > 0 && afterRoam.perf?.poolRecycled > 0,
    "P2: panning hits pure-pan fast path and recycles DOM card pool cleanly",
    JSON.stringify({ perf: afterRoam.perf, poolSize: afterRoam.poolSize }),
  );
  assert(
    Math.hypot(afterRoam.camera.x - camOrigin.x, afterRoam.camera.y - camOrigin.y) > 250 && afterRoam.mountedCards >= 12,
    "360° infinite roaming pans freely across blocks with continuous virtualization",
    `cam=${JSON.stringify(afterRoam.camera)} mounted=${afterRoam.mountedCards}`,
  );
  assert(afterRoam.seam.tabVisible === true, "edge seam recall tab appears when seam scrolls off-screen", JSON.stringify(afterRoam.seam));

  const camYBeforeRecall = afterRoam.camera.y;
  await cdp.click('[data-fw-seam-tab]');
  await sleep(480);
  const afterRecall = await cdp.eval(`window.__dhFoliaWallDebug()`);
  assert(
    afterRecall.seam.visible === true && Math.abs(afterRecall.camera.y - camYBeforeRecall) <= 2,
    "in-place seam recall opens seam at nearest block boundary without resetting camera Y",
    `yBefore=${camYBeforeRecall} yAfter=${afterRecall.camera.y} seam=${JSON.stringify(afterRecall.seam)}`,
  );

  // Manual collapse & goHome
  await cdp.click('[data-fw-collapse]');
  await sleep(400);
  const afterCollapse = await cdp.eval(`window.__dhFoliaWallDebug().seam`);
  assert(afterCollapse.userCollapsed === true && afterCollapse.tabVisible === true, "seam pillar manual collapse works", JSON.stringify(afterCollapse));
  await cdp.click('[data-fw-tilt-pill] [data-fw-home]');
  await sleep(520);

  // 2c. Verify -10° tilted perspective + tilted screen-axis drag + zero edge exposure
  await cdp.click('[data-fw-tilt-pill] [data-fw-tilt="-10"]');
  await sleep(600);
  const tiltState = await cdp.eval(`window.__dhFoliaWallDebug()`);
  assert(tiltState.tiltDeg === -10, "-10° tilted view activates smoothly", `tiltDeg=${tiltState.tiltDeg}`);
  const camBeforeTiltDrag = tiltState.camera;
  await cdp.drag(900, 450, 620, 450, 10, 14);
  await sleep(420);
  const camAfterTiltDrag = await cdp.eval(`window.__dhFoliaWallDebug().camera`);
  const dtx = camAfterTiltDrag.x - camBeforeTiltDrag.x;
  const dty = camAfterTiltDrag.y - camBeforeTiltDrag.y;
  assert(
    dtx > 150 && dty > 15,
    "horizontal drag at -10° inverse-rotates into tilted world space (1:1 screen axis)",
    `dx=${dtx} dy=${dty}`,
  );
  await cdp.shot("02b_wall_tilt_1440");

  // Return to 0° flat view and goHome before expansion check
  await cdp.click('[data-fw-tilt-pill] [data-fw-tilt="0"]');
  await sleep(560);
  await cdp.click('[data-fw-tilt-pill] [data-fw-home]');
  await sleep(520);

  // 2d. Verify Aspect-Adaptive Large Expansion + Camera EXIF Watermark Frame (3:2, 9:16, 1:1, no-EXIF)
  const expandAndMeasure = async (relMatch) => {
    const key = await cdp.eval(`(() => {
      const cards = Array.from(document.querySelectorAll('[data-wall-card]')).filter((c) =>
        (c.getAttribute('data-wall-card') || '').includes(${JSON.stringify(relMatch)})
      );
      const vis = cards.find((c) => {
        const r = c.getBoundingClientRect();
        const cx = r.left + r.width / 2;
        const cy = r.top + r.height / 2;
        return cx > 80 && cx < 1360 && cy > 90 && cy < 780;
      }) || cards[0];
      return vis?.getAttribute('data-key') || '';
    })()`);
    if (!key) throw new Error(`Could not locate card matching ${relMatch}`);
    await cdp.click(`[data-key="${key}"]`);
    await cdp.waitFor(`document.querySelector('[data-key="${key}"][data-expanded="true"]')`);
    await sleep(620);
    await cdp.waitImagesLoaded(`[data-key="${key}"] img`);
    return cdp.eval(`(() => {
      const el = document.querySelector('[data-key="${key}"]');
      const img = el?.querySelector('.fw-exp-media img');
      const media = el?.querySelector('.fw-exp-media');
      const frame = el?.querySelector('[data-watermark-frame]');
      const brand = el?.querySelector('[data-camera-brand]');
      const er = el.getBoundingClientRect();
      const mr = media ? media.getBoundingClientRect() : er;
      const ir = img ? img.getBoundingClientRect() : er;
      const topBar = document.querySelector('.dh-gal-topbar')?.getBoundingClientRect();
      const dock = document.querySelector('[data-fw-dock]')?.getBoundingClientRect();
      const blockPrefix = ${JSON.stringify(key)}.split(':').slice(0, 2).join(':') + ':';
      const siblings = Array.from(document.querySelectorAll('.fw-card')).filter(
        (c) => c !== el && (c.getAttribute('data-key') || '').startsWith(blockPrefix)
      );
      let siblingOverlapCount = 0;
      for (let i = 0; i < siblings.length; i++) {
        const a = siblings[i].getBoundingClientRect();
        for (let j = i + 1; j < siblings.length; j++) {
          const b = siblings[j].getBoundingClientRect();
          const ox = Math.min(a.right, b.right) - Math.max(a.left, b.left);
          const oy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
          if (ox > 2 && oy > 2) siblingOverlapCount++;
        }
      }
      const sideWhitespaceLeft = Math.round(ir.left - mr.left);
      const sideWhitespaceRight = Math.round(mr.right - ir.right);
      const availH = (dock ? dock.top : 900) - (topBar ? topBar.bottom : 0);
      return {
        key: ${JSON.stringify(key)},
        src: img?.getAttribute('src') || '',
        hasOriginalBtn: Boolean(el?.querySelector('[data-download-original]')),
        hasDeckBtn: Boolean(el?.querySelector('[data-open-in-deck]')),
        hasSimilarBtn: Boolean(el?.querySelector('[data-wall-similar-btn]')),
        hasEditBtn: Boolean(el?.querySelector('[data-wall-edit-btn]')),
        hasFrameToggle: Boolean(el?.querySelector('[data-wall-frame-toggle]')),
        frameStyle: frame?.getAttribute('data-watermark-frame') || '',
        brandId: brand?.getAttribute('data-camera-brand') || '',
        text: el?.textContent || '',
        siblingCount: siblings.length,
        siblingOverlapCount,
        clearTop: !topBar || er.top >= topBar.bottom - 2,
        clearBottom: !dock || er.bottom <= dock.top + 2,
        availH: Math.round(availH),
        heightRatio: Number((er.height / Math.max(1, availH)).toFixed(3)),
        sideWhitespaceLeft,
        sideWhitespaceRight,
        sideWhitespaceTotal: Math.round(mr.width - ir.width),
        rect: { top: Math.round(er.top), bottom: Math.round(er.bottom), w: Math.round(er.width), h: Math.round(er.height) },
        imgRect: { w: Math.round(ir.width), h: Math.round(ir.height) },
        topBarBottom: topBar ? Math.round(topBar.bottom) : 0,
        dockTop: dock ? Math.round(dock.top) : 900,
      };
    })()`);
  };

  // (1) Expand 9:16 vertical Nikon Z 30 portrait (`maple_alley.jpg` 720x1280)
  const portraitCheck = await expandAndMeasure("maple_alley.jpg");
  assert(
    portraitCheck.heightRatio >= 0.75,
    "9:16 vertical portrait expands to tall high-presence frame (>= 75% available height)",
    `h=${portraitCheck.rect.h} availH=${portraitCheck.availH} ratio=${portraitCheck.heightRatio}`,
  );
  assert(
    portraitCheck.sideWhitespaceLeft < 24 && portraitCheck.sideWhitespaceRight < 24 && portraitCheck.sideWhitespaceTotal <= 24,
    "9:16 vertical portrait eliminates side whitespace (< 24px total equal frame borders)",
    `left=${portraitCheck.sideWhitespaceLeft}px right=${portraitCheck.sideWhitespaceRight}px total=${portraitCheck.sideWhitespaceTotal}px`,
  );
  assert(
    portraitCheck.clearTop && portraitCheck.clearBottom,
    "9:16 expanded card sits cleanly inside [safeTop, safeBottom]",
    JSON.stringify({ rect: portraitCheck.rect, topBarBottom: portraitCheck.topBarBottom, dockTop: portraitCheck.dockTop }),
  );
  assert(
    portraitCheck.frameStyle === "classic" && portraitCheck.brandId === "nikon" && portraitCheck.text.includes("NIKON Z 30"),
    "9:16 Nikon Z 30 renders classic camera watermark frame with Nikon Z brand mark & EXIF",
    `style=${portraitCheck.frameStyle} brand=${portraitCheck.brandId}`,
  );
  await cdp.shot("rhea351_01_wall_9x16_nikon_classic_1440");

  // Collapse portrait
  await cdp.key("Escape");
  await sleep(320);

  // (2) Expand 3:2 landscape (`kiyomizu_sunset.jpg` 1200x800, Fujifilm X-T5 + handwritten story)
  const expandedCheck = await expandAndMeasure("kiyomizu_sunset.jpg");
  assert(expandedCheck.src.includes("size=lg"), "expanded card upgrades to thumb_lg_url", expandedCheck.src);
  assert(
    expandedCheck.hasOriginalBtn && expandedCheck.hasDeckBtn && expandedCheck.hasSimilarBtn && expandedCheck.hasFrameToggle && !expandedCheck.hasEditBtn,
    "expanded card actions match anonymous allow_download=1 + frame toggle",
  );
  assert(
    expandedCheck.siblingCount === 11 && expandedCheck.siblingOverlapCount === 0,
    "in-place expansion yields all 11 siblings with ZERO sibling-to-sibling overlaps",
    `siblings=${expandedCheck.siblingCount} overlaps=${expandedCheck.siblingOverlapCount}`,
  );
  assert(
    expandedCheck.clearTop && expandedCheck.clearBottom,
    "expanded 3:2 landscape card centers cleanly between top bar and bottom dock",
    JSON.stringify({ rect: expandedCheck.rect, topBarBottom: expandedCheck.topBarBottom, dockTop: expandedCheck.dockTop }),
  );
  assert(
    expandedCheck.rect.w * expandedCheck.rect.h > 636 * 636 * 1.25 && expandedCheck.rect.w > 760,
    "3:2 landscape expanded area is significantly larger than old 6x6",
    `${expandedCheck.rect.w}x${expandedCheck.rect.h} (img ${expandedCheck.imgRect.w}x${expandedCheck.imgRect.h})`,
  );
  assert(
    expandedCheck.frameStyle === "classic" && expandedCheck.brandId === "fujifilm",
    "3:2 Fujifilm X-T5 renders classic watermark frame & Fujifilm vector emblem",
    `style=${expandedCheck.frameStyle} brand=${expandedCheck.brandId}`,
  );
  await cdp.shot("03_wall_expanded_1440");
  await cdp.shot("rhea351_02_wall_3x2_classic_1440");

  // (3) Cycle frame style to `gallery` (画廊装裱) -> verify persistence & screenshot
  await cdp.click('[data-wall-frame-toggle]');
  await sleep(480);
  const galleryStyleCheck = await cdp.eval(`({
    frame: document.querySelector('[data-expanded="true"] [data-watermark-frame]')?.getAttribute('data-watermark-frame'),
    stored: sessionStorage.getItem('dh_gallery_frame_style'),
  })`);
  assert(
    galleryStyleCheck.frame === "gallery" && galleryStyleCheck.stored === "gallery",
    "toggling frame switches to gallery mat mount & persists in sessionStorage",
    JSON.stringify(galleryStyleCheck),
  );
  await cdp.shot("rhea351_03_wall_gallery_mat_1440");

  // Cycle to `none` and back to `classic`
  await cdp.click('[data-wall-frame-toggle]');
  await sleep(320);
  const noneStyle = await cdp.eval(`document.querySelector('[data-expanded="true"] [data-watermark-frame]')?.getAttribute('data-watermark-frame')`);
  assert(noneStyle === "none", "toggling frame again switches cleanly to borderless none style", noneStyle);
  await cdp.click('[data-wall-frame-toggle]');
  await sleep(380);

  // (4) Open Fullscreen Lightbox from expanded card -> verify watermark frame + Canvas Framed Export
  await cdp.click('[data-wall-lightbox-btn]');
  await cdp.waitFor(`document.querySelector('[data-gallery-lightbox] [data-watermark-frame="classic"]')`);
  await cdp.waitImagesLoaded('[data-gallery-lightbox] img');
  await sleep(320);
  await cdp.shot("rhea351_04_lightbox_watermark_1440");

  await cdp.click('[data-lightbox-export-frame]');
  await cdp.waitFor(`document.querySelector('[data-lightbox-export-frame]')?.getAttribute('data-export-status') === 'done'`, 10000);
  const exportMeta = await cdp.eval(`window.__dhLastFramedExport || null`);
  assert(
    exportMeta && exportMeta.size > 15000 && exportMeta.width > 1200 && exportMeta.height > 800 && exportMeta.styleUsed === "classic",
    "Lightbox Canvas framed watermark export succeeds with zero CORS taint",
    JSON.stringify(exportMeta),
  );

  // Toggle frame inside Lightbox and verify sessionStorage sync
  await cdp.click('[data-lightbox-frame-toggle]');
  await sleep(220);
  const lbStyle = await cdp.eval(`document.querySelector('[data-gallery-lightbox] [data-watermark-frame]')?.getAttribute('data-watermark-frame')`);
  assert(lbStyle === "gallery", "Lightbox switches watermark frame style live", lbStyle);
  // Cycle back to classic so default remains classic
  await cdp.click('[data-lightbox-frame-toggle]');
  await sleep(120);
  await cdp.click('[data-lightbox-frame-toggle]');
  await sleep(160);

  await cdp.click('[data-lightbox-close]');
  await cdp.waitFor(`!document.querySelector('[data-gallery-lightbox]')`);
  await sleep(200);

  // Verify Esc collapses expanded card
  await cdp.key("Escape");
  await sleep(260);
  const afterEsc = await cdp.eval(`Boolean(document.querySelector('[data-wall-card][data-expanded="true"]'))`);
  assert(!afterEsc, "Escape key collapses expanded Folia card");

  // (5) Verify 1:1 square Leica Q3 + graceful no-EXIF photo expansion
  const squareCheck = await expandAndMeasure("temple_eaves.jpg");
  assert(
    squareCheck.brandId === "leica" && squareCheck.clearTop && squareCheck.clearBottom && squareCheck.sideWhitespaceTotal <= 36,
    "1:1 square Leica Q3 expands cleanly with Leica red-dot mark and tight borders",
    JSON.stringify({ brand: squareCheck.brandId, rect: squareCheck.rect, sideTotal: squareCheck.sideWhitespaceTotal }),
  );
  await cdp.key("Escape");
  await sleep(260);

  const noExifCheck = await expandAndMeasure("stone_lantern.jpg");
  assert(
    noExifCheck.frameStyle === "classic" && !noExifCheck.text.includes("undefined") && noExifCheck.clearTop && noExifCheck.clearBottom,
    "no-EXIF photo degrades gracefully to clean gallery colophon with zero errors",
    JSON.stringify({ rect: noExifCheck.rect }),
  );
  await cdp.key("Escape");
  await sleep(260);

  // 2e. Verify 按月份 (Monthly Cover Cards) + Click-to-enter month + ?month=YYYY-MM URL sync & reload
  await cdp.click('[data-fw-dock] [data-fw-mode="months"]');
  await sleep(420);
  await cdp.waitImagesLoaded('[data-month-card] img');
  const monthCards = await cdp.eval(`Array.from(document.querySelectorAll('[data-month-card]')).map((el) => el.getAttribute('data-month-card'))`);
  assert(
    monthCards.length === 3 && monthCards.includes("2026-12") && monthCards.includes("2026-11") && monthCards.includes("2026-10"),
    "按月份 mode renders 3 monthly cover cards",
    JSON.stringify(monthCards),
  );
  await cdp.shot("03b_wall_months_1440");

  // Click 2026-11 monthly cover card -> enters 2026-11 filtered splicing wall (5 unique cards, finite mode, ?month=2026-11)
  await cdp.click('[data-month-card="2026-11"]');
  await sleep(450);
  const filteredState = await cdp.eval(`({
    search: location.search,
    debug: window.__dhFoliaWallDebug(),
    cardCount: document.querySelectorAll('[data-wall-card]').length,
  })`);
  assert(
    filteredState.search.includes("month=2026-11") && filteredState.debug.layoutMode === "finite" && filteredState.cardCount === 5,
    "clicking monthly cover card filters splicing wall to 2026-11 (5 unique cards, finite mode, URL synced)",
    JSON.stringify({ search: filteredState.search, mode: filteredState.debug.layoutMode, cards: filteredState.cardCount }),
  );
  await cdp.shot("03c_wall_month_filtered_1440");

  // Reload with ?month=2026-11 to verify URL query param persistence & hydration
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn?month=2026-11`);
  await cdp.waitFor(`document.querySelector('[data-spatial-wall="desktop"][data-month-filter="2026-11"]')`);
  await sleep(320);
  const hydratedMonth = await cdp.eval(`({
    selectedMonth: window.__dhFoliaWallDebug()?.selectedMonth,
    cards: document.querySelectorAll('[data-wall-card]').length,
  })`);
  assert(
    hydratedMonth.selectedMonth === "2026-11" && hydratedMonth.cards === 5,
    "reloading /g/kyoto-autumn?month=2026-11 restores exact month filter",
    JSON.stringify(hydratedMonth),
  );

  // Clear month filter via Dock 全部 pill
  await cdp.click('[data-fw-dock] [data-month-pill=""]');
  await sleep(420);
  const clearedState = await cdp.eval(`({
    search: location.search,
    debug: window.__dhFoliaWallDebug(),
  })`);
  assert(
    !clearedState.search.includes("month=") && clearedState.debug.infinite === true,
    "clearing month filter restores infinite roaming & removes ?month= param",
    JSON.stringify({ search: clearedState.search, infinite: clearedState.debug.infinite }),
  );

  // 2f. Verify 按章节 (Grouped Chapter Districts) mode
  await cdp.click('[data-fw-dock] [data-fw-mode="grouped"]');
  await sleep(420);
  const groupedDistricts = await cdp.eval(`Array.from(document.querySelectorAll('[data-wall-district]')).map((d) => d.getAttribute('data-wall-district'))`);
  assert(groupedDistricts.length >= 2, "按章节 mode renders chapter district header bands", JSON.stringify(groupedDistricts));

  // Switch back to 按时间 and verify Darkroom dark theme on Folia Splicing Wall
  await cdp.click('[data-fw-dock] [data-fw-mode="continuous"]');
  await sleep(360);
  const detailGetsBeforeWallDark = countDetailGets();
  await cdp.click('[data-gallery-theme-toggle]');
  await sleep(320);
  const wallDarkTheme = await cdp.eval(`document.querySelector('.dh-gal-root')?.getAttribute('data-gallery-theme')`);
  assert(wallDarkTheme === "dark", "Darkroom dark theme activates cleanly on Splicing Wall");
  assert(countDetailGets() === detailGetsBeforeWallDark, "theme toggle triggers ZERO extra GET /api/g/kyoto-autumn requests");
  await cdp.shot("03d_wall_dark_1440");
  // Capture Darkroom expanded watermark frame screenshot on 9:16 Nikon Z 30
  await expandAndMeasure("maple_alley.jpg");
  await cdp.shot("rhea351_05_wall_dark_watermark_1440");
  await cdp.key("Escape");
  await sleep(240);
  // Restore Paper light theme for Photo Deck checks
  await cdp.click('[data-gallery-theme-toggle]');
  await sleep(200);

  // 3. Switch to Photo Deck view (`deck`)
  await cdp.click('[data-view-tab="deck"]');
  await cdp.waitFor(`document.querySelector('[data-photo-deck]')`);
  await cdp.waitImagesLoaded('[data-deck-card] img');
  await sleep(300);

  const deckInit = await cdp.eval(`({
    search: location.search,
    odo: document.querySelector('[data-deck-odometer]')?.textContent?.replace(/\\s+/g, ' ').trim(),
    ambient: document.querySelector('[data-deck-ambient]')?.getAttribute('data-dominant-color'),
    cards: document.querySelectorAll('[data-deck-card]').length,
    hasFeaturedBadge: document.querySelector('[data-photo-deck]')?.textContent?.includes('精选') || false,
  })`);
  assert(deckInit.search.includes("view=deck"), "view switcher syncs ?view=deck URL param", deckInit.search);
  assert(deckInit.odo.includes("01") && deckInit.odo.includes("/ 12"), "Photo Deck renders two-digit odometer 01 / 12", deckInit.odo);
  assert(deckInit.cards === 4, "Photo Deck renders 4 stacked physical prints", `cards=${deckInit.cards}`);
  assert(/^#[0-9a-f]{6}$/i.test(deckInit.ambient || ""), "Photo Deck applies dominant_color ambient backdrop", deckInit.ambient);
  assert(deckInit.hasFeaturedBadge, "Photo Deck displays persisted featured (精选) badge on first photo");
  await cdp.shot("04_deck_light_1440");

  // Test Photo Deck drag-and-fling physics (> 120px advances to 02 / 12)
  const topBox = await cdp.eval(`document.querySelector('[data-deck-depth="0"]')?.getBoundingClientRect().toJSON()`);
  const cx = topBox.left + topBox.width / 2;
  const cy = topBox.top + topBox.height / 2;
  await cdp.drag(cx, cy, cx + 210, cy - 10, 10, 10);
  await sleep(450);
  const afterFling = await cdp.eval(`document.querySelector('[data-deck-odometer]')?.getAttribute('data-dummy') || document.querySelector('[data-deck-odometer] [aria-label]')?.getAttribute('aria-label')`);
  assert(afterFling === "02", "Photo Deck horizontal drag > 120px flings print & advances odometer to 02", afterFling);

  // Test Photo Deck short drag (< 120px) springs back without advancing
  await cdp.drag(cx, cy, cx + 52, cy, 10, 22);
  await sleep(450);
  const afterSpringBack = await cdp.eval(`document.querySelector('[data-deck-odometer] [aria-label]')?.getAttribute('aria-label')`);
  assert(afterSpringBack === "02", "Photo Deck short drag springs back cleanly without skipping photo", afterSpringBack);

  // Test keyboard ArrowLeft brings previous photo back onto stack -> 01
  await cdp.key("ArrowLeft");
  await sleep(480);
  const afterArrowLeft = await cdp.eval(`document.querySelector('[data-deck-odometer] [aria-label]')?.getAttribute('aria-label')`);
  assert(afterArrowLeft === "01", "ArrowLeft flies previous print back to top (01)", afterArrowLeft);

  // Switch to Darkroom dark theme and capture (Regression #1b: first theme toggle must NOT refetch GET /api/g/kyoto-autumn)
  const detailGetsBeforeTheme = countDetailGets();
  await cdp.click('[data-gallery-theme-toggle]');
  await sleep(320);
  const darkTheme = await cdp.eval(`document.querySelector('.dh-gal-root')?.getAttribute('data-gallery-theme')`);
  assert(darkTheme === "dark", "Darkroom dark gallery theme activates cleanly");
  const detailGetsAfterTheme = countDetailGets();
  assert(
    detailGetsAfterTheme === detailGetsBeforeTheme,
    "first light/dark theme toggle triggers ZERO extra GET /api/g/kyoto-autumn requests",
    `before=${detailGetsBeforeTheme} after=${detailGetsAfterTheme}`,
  );
  await cdp.shot("05_deck_dark_1440");

  // Verify prefers-reduced-motion media query works with zero errors
  await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await cdp.click('[data-deck-next]');
  await sleep(120);
  const reducedNext = await cdp.eval(`document.querySelector('[data-deck-odometer] [aria-label]')?.getAttribute('aria-label')`);
  assert(reducedNext === "02", "prefers-reduced-motion swaps cards cleanly without long spring");
  await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "no-preference" }] });

  // Switch back to Paper light theme for password gate & mobile
  await cdp.click('[data-gallery-theme-toggle]');
  await sleep(160);

  // Check zero unauthorized requests or server errors on public gallery routes
  const badPublicRes = cdp.responses.filter((r) => r.status >= 400);
  assert(badPublicRes.length === 0, "anonymous public gallery browse had ZERO >=400 responses", JSON.stringify(badPublicRes));
  const leaked2 = cdp.requests.filter((r) =>
    /\/api\/(auth|admin|galleries|fs|shares|tasks|search)/.test(new URL(r.url).pathname),
  );
  assert(leaked2.length === 0, "anonymous gallery browse made ZERO protected DriveHub API requests", JSON.stringify(leaked2));

  // Verify GPS stripped in public API response
  const publicApiCheck = await (await fetch(`${baseUrl}/api/g/kyoto-autumn`)).json();
  const anyGps = publicApiCheck.items.some((i) => i.exif && (i.exif.gps_lat != null || i.exif.gps_lon != null));
  assert(!anyGps, "public gallery API strips GPS coordinates (strip_gps=1)");

  // 4. Visit Password-Protected Gallery `/g/secret-film` anonymously
  await cdp.navigate(`${baseUrl}/g/secret-film`);
  await cdp.waitFor(`document.querySelector('[data-gallery-password-gate="secret-film"]')`);
  assert(true, "password-protected gallery intercepts anonymous visitor with minimalist unlock card");
  await cdp.shot("06_password_gate_1440");

  // Wrong password rejected
  await cdp.setInput('[data-gallery-password-input]', "wrong-pass");
  await cdp.click('[data-gallery-password-submit]');
  await cdp.waitFor(`document.querySelector('[data-gallery-password-error]')`);
  assert(true, "wrong gallery password shows clear error message");

  // Correct password unlocks smoothly into Photo Deck (default_view=deck)
  await cdp.setInput('[data-gallery-password-input]', "film2026");
  await cdp.click('[data-gallery-password-submit]');
  await cdp.waitFor(`document.querySelector('[data-photo-deck]')`);
  await cdp.waitImagesLoaded('[data-deck-card] img');
  const unlockedNoDl = await cdp.eval(`!document.querySelector('[data-download-original]')`);
  assert(unlockedNoDl, "unlocked password gallery respects allow_download=0 (no original download button)");

  // =========================================================================
  // FLOW D: Mobile (390x844) Graceful Degradation & Zero Horizontal Overflow
  // =========================================================================
  await cdp.setViewport(390, 844, true);
  await cdp.navigate(`${baseUrl}/g/kyoto-autumn?view=wall`);
  await cdp.waitFor(`document.querySelector('[data-spatial-wall="mobile"]')`);
  await cdp.waitImagesLoaded('[data-spatial-wall="mobile"] img');

  const mobileWallMetrics = await cdp.eval(`({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  })`);
  assert(
    mobileWallMetrics.scrollWidth <= mobileWallMetrics.innerWidth,
    "390px mobile Spatial Wall degrades to vertical collage with zero horizontal overflow",
    `${mobileWallMetrics.scrollWidth} <= ${mobileWallMetrics.innerWidth}`,
  );
  await cdp.shot("09_mobile_wall_390");

  // Tap first photo -> bottom narrative drawer opens
  await cdp.click(`[data-wall-card="${firstRel}"]`);
  await cdp.waitFor(`document.querySelector('[data-wall-mobile-drawer]')`);
  await cdp.waitImagesLoaded('[data-wall-mobile-drawer] img');
  await cdp.shot("10_mobile_drawer_390");

  // Switch from drawer directly into Photo Deck on mobile
  await cdp.click('[data-open-in-deck]');
  await cdp.waitFor(`document.querySelector('[data-photo-deck]')`);
  await cdp.waitImagesLoaded('[data-deck-card] img');
  await sleep(300);

  const mobileDeckMetrics = await cdp.eval(`({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  })`);
  assert(
    mobileDeckMetrics.scrollWidth <= mobileDeckMetrics.innerWidth,
    "390px mobile Photo Deck renders with zero horizontal overflow",
    `${mobileDeckMetrics.scrollWidth} <= ${mobileDeckMetrics.innerWidth}`,
  );
  await cdp.shot("11_mobile_deck_390");

  // Final check: ZERO uncaught runtime/page errors across entire E2E run
  // (Filter out expected 401 console log from password gate probe)
  const realErrors = cdp.errors.filter((e) => !e.includes("401"));
  assert(realErrors.length === 0, "ZERO uncaught console/page errors across all flows", JSON.stringify(realErrors));

  ws.close();
  console.log("\nALL RHEA-326 GALLERY E2E CHECKS PASSED!");
} finally {
  try {
    chromeProc?.kill("SIGTERM");
  } catch {}
  try {
    dhProc?.kill("SIGTERM");
  } catch {}
  try {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  } catch {}
}
