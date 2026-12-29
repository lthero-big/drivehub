#!/usr/bin/env node
/**
 * RHEA-335 end-to-end real-server + real-Chrome verification for DriveHub Creative Gallery AI Experience:
 *   - Real DriveHub Rust binary + local mock Gemini Vision & Multimodal Embedding server (`gemini_base_url`)
 *   - Admin AI settings (`#/admin/settings/ai`): masked key source, leave-blank preserves key, OpenAI collapsible,
 *     connectivity probe (Vision + Embedding 768d + latency ms)
 *   - Admin batch management (`#/galleries`): unconfigured guidance link, AI coverage badges (x/N, y/N),
 *     batch AI captioning + batch vector embedding with live progress bars
 *   - Admin inline AI tools (`PhotoEditPanel`): multi-style single-photo AI caption + adopt AI draft to handwritten
 *   - Anonymous `/g/{slug}` (1440px): `/` & Cmd+K search popover, semantic+keyword hybrid search, filter Wall/Deck/Corridor,
 *     "用相纸叠卡翻看结果", empty-hit friendly state, clickable `ai_tags` search, `AI 解读` badge
 *   - All 3 views "找相似" (Spatial Wall / Photo Deck / 3D Corridor): similarity percentages, jump-to-photo,
 *     "将这组相似照片切入相纸叠卡"
 *   - Password gallery (`/g/secret-film`): unauthenticated search/similar blocked (401), guest-token search
 *     (keyword fallback) & similar (`color_fallback`)
 *   - Strict anonymous network isolation (0 admin/auth/AI-write requests, 0 console errors)
 *   - Mobile (390x844): zero horizontal overflow on search popover, results bar, and similar drawer
 *
 * Usage:
 *   SHOTS=/tmp/rhea335-shots node scripts/smoke_gallery_ai.mjs
 */
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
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

/** Deterministic 768-dim unit vector for semantic clustering in mock Gemini server. */
function makeTopicVector(topicWeights, dim = 768) {
  const vec = new Array(dim).fill(0);
  // 4 orthogonal semantic bands: 0=warm-autumn-sunset, 1=mist-bamboo-green, 2=blue-twilight-lantern, 3=unrelated-space
  const bands = [
    [0, 192],
    [192, 384],
    [384, 576],
    [576, dim],
  ];
  for (let b = 0; b < 4; b++) {
    const w = topicWeights[b] ?? 0;
    const [start, end] = bands[b];
    for (let i = start; i < end; i++) {
      vec[i] = w * (0.85 + 0.15 * Math.sin(i * 0.37));
    }
  }
  const norm = Math.hypot(...vec) || 1;
  return vec.map((v) => Number((v / norm).toFixed(6)));
}

/** Local mock Gemini HTTP server supporting generateContent & embedContent. */
async function startMockGeminiServer() {
  const port = await getFreePort();
  let captionCallCount = 0;
  let embedCallCount = 0;

  const captionCatalog = [
    { title: "清水寺日落红叶", caption: "斜阳穿过朱红枫林，暮色把古寺飞檐染成温柔的暖金色。", tags: ["红叶日落", "京都秋色", "暖调光影"] },
    { title: "石阶枫巷暮光", caption: "层叠的红枫掩映着深邃石板小径，空气里浮着微凉秋意。", tags: ["红叶日落", "古巷", "胶片质感"] },
    { title: "岚山清晨竹雾", caption: "晨雾在翠绿竹林间缓缓流淌，清冷的微光勾勒出宁静轮廓。", tags: ["岚山晨雾", "竹林", "清冷绿调"] },
    { title: "渡月桥晓色", caption: "黎明薄雾笼罩远山与桥影，水面泛起柔和的银灰波纹。", tags: ["岚山晨雾", "晨光", "山水倒影"] },
    { title: "鸭川蓝调雨夜", caption: "蓝调时分的细雨打湿河岸，岸边暖灯在微暗水面上拉出长影。", tags: ["雨夜暖灯", "蓝调时刻", "鸭川"] },
    { title: "先斗町暖灯巷", caption: "木格窗里透出琥珀色灯光，夜色里的古老街巷显得格外温暖。", tags: ["雨夜暖灯", "夜景", "人文街拍"] },
  ];

  const server = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const ch of req) chunks.push(ch);
    const rawBody = Buffer.concat(chunks).toString("utf8");
    const urlPath = req.url || "";

    let parsed = {};
    try {
      parsed = rawBody ? JSON.parse(rawBody) : {};
    } catch {
      parsed = {};
    }

    res.setHeader("content-type", "application/json; charset=utf-8");

    if (urlPath.includes(":generateContent")) {
      captionCallCount++;
      const parts = parsed?.contents?.[0]?.parts ?? [];
      const textPart = parts.map((p) => p.text || "").join(" ");
      const imgPart = parts.find((p) => p.inline_data?.data || p.inlineData?.data);
      const b64 = imgPart?.inline_data?.data || imgPart?.inlineData?.data || "";
      const hash = crypto.createHash("sha256").update(b64).digest();
      const idx = hash[0] % captionCatalog.length;
      const base = captionCatalog[idx];

      // Distinguish style when admin switches style in PhotoEditPanel
      const isDiary = textPart.includes("温柔") || textPart.includes("随笔") || textPart.includes("diary");
      const isConcise = textPart.includes("极简") || textPart.includes("concise");
      const payload = {
        title: isDiary ? `${base.title} · 随笔` : isConcise ? `${base.title} · 纪实` : base.title,
        caption: isDiary
          ? `那一刻的风很轻，${base.caption}`
          : isConcise
            ? base.caption
            : base.caption,
        tags: base.tags,
      };
      await sleep(30);
      res.end(
        JSON.stringify({
          candidates: [
            {
              content: {
                parts: [{ text: JSON.stringify(payload) }],
              },
            },
          ],
        }),
      );
      return;
    }

    if (urlPath.includes(":embedContent")) {
      embedCallCount++;
      const dim = Number(parsed?.outputDimensionality || parsed?.output_dimensionality || 768);
      const parts = parsed?.content?.parts ?? [];
      const text = parts.map((p) => p.text || "").join(" ").trim();
      const imgPart = parts.find((p) => p.inline_data?.data || p.inlineData?.data);

      let weights = [0.0, 0.0, 0.0, 1.0];
      if (imgPart) {
        const b64 = imgPart.inline_data?.data || imgPart.inlineData?.data || "";
        const h = crypto.createHash("sha256").update(b64).digest();
        const bucket = h[0] % 3;
        const fine = 0.04 + (h[1] / 255) * 0.06; // 0.04..0.10 cross-topic bleed -> realistic cosine ~0.88-0.96 intra, ~0.08-0.13 inter
        if (bucket === 0) weights = [0.96, fine, fine * 0.7, 0.0];
        else if (bucket === 1) weights = [fine * 0.7, 0.96, fine, 0.0];
        else weights = [fine, fine * 0.7, 0.96, 0.0];
      } else if (text.includes("火星") || text.includes("外星") || text.includes("飞船")) {
        weights = [0.0, 0.0, 0.0, 1.0];
      } else if (text.includes("红叶") || text.includes("日落") || text.includes("秋")) {
        weights = [1.0, 0.0, 0.0, 0.0];
      } else if (text.includes("竹") || text.includes("雾") || text.includes("岚山")) {
        weights = [0.0, 1.0, 0.0, 0.0];
      } else if (text.includes("雨夜") || text.includes("暖灯") || text.includes("蓝调")) {
        weights = [0.0, 0.0, 1.0, 0.0];
      }

      await sleep(20);
      res.end(
        JSON.stringify({
          embedding: {
            values: makeTopicVector(weights, dim),
          },
        }),
      );
      return;
    }

    res.statusCode = 404;
    res.end(JSON.stringify({ error: { message: "unknown mock gemini route" } }));
  });

  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return {
    baseUrl: `http://127.0.0.1:${port}`,
    stats: () => ({ captionCallCount, embedCallCount }),
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

function generateTestPhotos(photoRoot) {
  const py = `
import os, math, sys
from PIL import Image, ImageDraw, ImageFilter

root = sys.argv[1]

scenes = [
    ("Photos/KyotoAI/01-清水秋枫/kiyomizu_sunset.jpg", 1200, 800, [(186, 62, 34), (242, 160, 72), (56, 32, 30)], "hills"),
    ("Photos/KyotoAI/01-清水秋枫/maple_alley.jpg", 820, 1180, [(148, 38, 28), (224, 114, 52), (40, 24, 22)], "arches"),
    ("Photos/KyotoAI/01-清水秋枫/temple_eaves.jpg", 1080, 1080, [(92, 68, 48), (218, 178, 128), (38, 30, 26)], "roof"),
    ("Photos/KyotoAI/02-岚山晨雾/bamboo_mist.jpg", 840, 1180, [(44, 88, 66), (176, 204, 182), (24, 48, 38)], "bamboo"),
    ("Photos/KyotoAI/02-岚山晨雾/togetsukyo_dawn.jpg", 1280, 820, [(96, 124, 142), (236, 198, 148), (44, 58, 72)], "hills"),
    ("Photos/KyotoAI/02-岚山晨雾/river_boat.jpg", 1120, 920, [(62, 102, 108), (204, 212, 206), (32, 52, 58)], "water"),
    ("Photos/KyotoAI/03-鸭川暮色/kamogawa_bluehour.jpg", 1280, 800, [(34, 54, 96), (222, 132, 84), (18, 26, 48)], "water"),
    ("Photos/KyotoAI/03-鸭川暮色/pontocho_glow.jpg", 820, 1160, [(42, 34, 48), (242, 174, 88), (164, 62, 42)], "lantern"),
    ("Photos/KyotoAI/03-鸭川暮色/rainy_bridge.jpg", 1180, 820, [(48, 66, 88), (186, 152, 116), (22, 30, 42)], "arches"),

    ("Photos/SecretFilm/midnight_cafe.jpg", 1200, 820, [(46, 36, 30), (218, 158, 86), (24, 18, 16)], "lantern"),
    ("Photos/SecretFilm/harbor_fog.jpg", 840, 1160, [(58, 76, 92), (192, 202, 210), (28, 38, 48)], "water"),
    ("Photos/SecretFilm/quiet_window.jpg", 1160, 840, [(134, 118, 102), (236, 224, 206), (62, 54, 48)], "roof"),
]

def lerp(a, b, t):
    return int(a + (b - a) * t)

for idx, (rel, w, h, pal, motif) in enumerate(scenes):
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
    sun_x, sun_y = int(w * (0.60 + (idx % 3) * 0.08)), int(h * 0.30)
    for rad in range(min(w, h) // 3, 20, -24):
        alpha = int(18 + (1 - rad / (min(w, h) / 3)) * 55)
        draw.ellipse((sun_x - rad, sun_y - rad, sun_x + rad, sun_y + rad), fill=(255, 240, 210, alpha))
    if motif == "hills":
        pts = [(0, int(h * 0.65))] + [(x, int(h * (0.60 + 0.08 * math.sin(x / w * 5.0 + idx)))) for x in range(0, w + 40, 40)] + [(w, h), (0, h)]
        draw.polygon(pts, fill=(c2[0], c2[1], c2[2], 190))
    elif motif == "bamboo":
        for i in range(9):
            bx = int((i + 0.4) * w / 9)
            draw.rectangle((bx, 0, bx + 18, h), fill=(c2[0], c2[1], c2[2], 160))
    elif motif == "water":
        hor = int(h * 0.56)
        draw.rectangle((0, hor, w, h), fill=(c2[0], c2[1], c2[2], 160))
    elif motif == "lantern":
        cx, cy = int(w * 0.48), int(h * 0.45)
        draw.rounded_rectangle((cx - 46, cy - 64, cx + 46, cy + 64), radius=24, fill=(255, 214, 138, 225))
    else:
        draw.polygon([(0, int(h * 0.45)), (int(w * 0.7), int(h * 0.2)), (w, int(h * 0.36)), (w, h), (0, h)], fill=(c2[0], c2[1], c2[2], 170))
    img = img.filter(ImageFilter.GaussianBlur(radius=0.6))
    img.save(full, "JPEG", quality=86)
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
  async waitFor(fnExpr, timeout = 15000) {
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
    await sleep(350);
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
  async shot(name) {
    if (!SHOTS) return;
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    const out = path.join(SHOTS, name);
    fs.writeFileSync(out, Buffer.from(data, "base64"));
    console.log(`SHOT ${out}`);
  }
  async setInputValue(selector, val) {
    await this.eval(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) throw new Error("Missing input: " + ${JSON.stringify(selector)});
      const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, "value").set;
      setter.call(el, ${JSON.stringify(val)});
      el.dispatchEvent(new Event("input", { bubbles: true }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);
  }
  async pressKey(key, modifiers = 0) {
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", key, modifiers });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", key, modifiers });
  }
  async click(selector) {
    await this.eval(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) throw new Error("Missing element: " + ${JSON.stringify(selector)});
      el.click();
    })()`);
  }
}

async function main() {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "drivehub-rhea335-"));
  const photoRoot = path.join(tmpDir, "files");
  const dataDir = path.join(tmpDir, "data");
  const chromeProfile = path.join(tmpDir, "chrome");
  fs.mkdirSync(photoRoot, { recursive: true });
  fs.mkdirSync(dataDir, { recursive: true });
  fs.mkdirSync(chromeProfile, { recursive: true });

  generateTestPhotos(photoRoot);

  const mockGemini = await startMockGeminiServer();
  const apiPort = await getFreePort();
  const baseUrl = `http://127.0.0.1:${apiPort}`;

  const server = spawn(serverBin, [], {
    env: {
      ...process.env,
      DRIVEHUB_BIND: `127.0.0.1:${apiPort}`,
      DRIVEHUB_DATA_DIR: dataDir,
      DRIVEHUB_WEB_DIR: DIST_DIR,
      DRIVEHUB_URL: baseUrl,
      GEMINI_API_KEY: "",
      DRIVEHUB_GEMINI_API_KEY: "",
      DRIVEHUB_GEMINI_BASE_URL: "",
      OPENAI_API_KEY: "",
      DRIVEHUB_OPENAI_API_KEY: "",
      RUST_LOG: "warn",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let serverLogs = "";
  server.stdout.on("data", (d) => (serverLogs += d.toString()));
  server.stderr.on("data", (d) => (serverLogs += d.toString()));

  let chrome = null;
  let ws = null;

  try {
    // Wait for DriveHub server ready
    for (let i = 0; i < 60; i++) {
      try {
        const r = await fetch(`${baseUrl}/api/version`);
        if (r.ok) break;
      } catch {
        // retry
      }
      await sleep(150);
    }
    const stCheck = await fetch(`${baseUrl}/api/version`);
    assert(stCheck.ok, "DriveHub server booted", baseUrl);

    // Bootstrap admin account & local mount
    const clientHeaders = {
      "content-type": "application/json",
      "x-drivehub-client": "web/0.1.3",
      "x-drivehub-api": "1",
    };
    const setupRes = await fetch(`${baseUrl}/api/auth/init`, {
      method: "POST",
      headers: clientHeaders,
      body: JSON.stringify({ username: "admin", email: "admin@example.com", password: "AdminPassword123!" }),
    });
    assert(setupRes.ok, "Admin setup succeeded", `HTTP ${setupRes.status}`);
    const authData = await setupRes.json();
    const adminToken = authData.access_token;
    const adminHeaders = {
      ...clientHeaders,
      authorization: `Bearer ${adminToken}`,
    };

    const mountRes = await fetch(`${baseUrl}/api/mounts`, {
      method: "POST",
      headers: adminHeaders,
      body: JSON.stringify({
        name: "local",
        kind: "fs",
        options: { root: photoRoot },
        read_only: false,
        hidden: false,
        enabled: true,
      }),
    });
    assert(mountRes.ok, "Local photo mount created", photoRoot);

    // Create two galleries: public `kyoto-ai` and password `secret-film`
    const g1Res = await fetch(`${baseUrl}/api/galleries`, {
      method: "POST",
      headers: adminHeaders,
      body: JSON.stringify({
        slug: "kyoto-ai",
        title: "京都秋影 AI 展厅",
        subtitle: "多模态文搜图 · 相似记忆 · AI 策展解读",
        root_path: "/local/Photos/KyotoAI",
        default_view: "wall",
        theme: "light",
        visibility: "public",
      }),
    });
    assert(g1Res.ok, "Created public gallery kyoto-ai");

    const g2Res = await fetch(`${baseUrl}/api/galleries`, {
      method: "POST",
      headers: adminHeaders,
      body: JSON.stringify({
        slug: "secret-film",
        title: "私密胶片暗房",
        subtitle: "密码访问与色彩兜底测试",
        root_path: "/local/Photos/SecretFilm",
        default_view: "deck",
        theme: "dark",
        visibility: "password",
        password: "leica-ai",
      }),
    });
    assert(g2Res.ok, "Created password gallery secret-film");

    // Verify unauthenticated access to password gallery search & similar is strictly blocked (401)
    const unauthSearch = await fetch(`${baseUrl}/api/g/secret-film/search?q=midnight`);
    assert(unauthSearch.status === 401, "Unauthenticated password gallery search blocked", `HTTP ${unauthSearch.status}`);
    const unauthSimilar = await fetch(`${baseUrl}/api/g/secret-film/similar?rel=midnight_cafe.jpg`);
    assert(unauthSimilar.status === 401, "Unauthenticated password gallery similar blocked", `HTTP ${unauthSimilar.status}`);

    // Launch real headless Chrome with CDP
    const cdpPort = await getFreePort();
    chrome = spawn(
      chromePath,
      [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu-sandbox",
        "--use-gl=angle",
        "--use-angle=swiftshader",
        "--enable-unsafe-swiftshader",
        `--remote-debugging-port=${cdpPort}`,
        `--user-data-dir=${chromeProfile}`,
        "--window-size=1440,900",
        "about:blank",
      ],
      { stdio: ["ignore", "pipe", "pipe"] },
    );

    let wsUrl = "";
    for (let i = 0; i < 60; i++) {
      try {
        const list = await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json();
        const page = list.find((t) => t.type === "page");
        if (page?.webSocketDebuggerUrl) {
          wsUrl = page.webSocketDebuggerUrl;
          break;
        }
      } catch {
        // retry
      }
      await sleep(150);
    }
    assert(Boolean(wsUrl), "Chrome CDP ready");

    ws = new WebSocket(wsUrl);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", reject, { once: true });
    });
    const cdp = new CDP(ws);
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Log.enable");
    await cdp.send("Network.enable");
    await cdp.setViewport(1440, 900, false);

    // =========================================================================
    // 1. Admin: Galleries unconfigured prompt -> Settings AI config + test -> Batch AI caption & embed
    // =========================================================================
    await cdp.navigate(`${baseUrl}/`);
    await cdp.eval(`localStorage.setItem("dh_tokens", ${JSON.stringify(JSON.stringify(authData))})`);
    await cdp.eval(`window.location.hash = "#/galleries"; window.location.reload();`);
    await sleep(500);
    await cdp.waitFor(`document.querySelector('[data-gallery-ai-coverage="kyoto-ai"]')`);
    const initCov = await cdp.eval(`document.querySelector('[data-gallery-ai-coverage="kyoto-ai"]').textContent`);
    assert(initCov.includes("AI 说明 0/9") && initCov.includes("向量索引 0/9"), "Initial AI coverage shown on #/galleries", initCov);

    // Clicking batch AI before config shows guidance link to #/admin/settings/ai
    await cdp.click('[data-ai-caption-batch="kyoto-ai"]');
    await cdp.waitFor(`document.querySelector('[data-ai-setup-banner="kyoto-ai"] [data-ai-setup-link]')`);
    assert(true, "Unconfigured AI batch click guides admin to #/admin/settings/ai");

    await cdp.click('[data-ai-setup-banner="kyoto-ai"] [data-ai-setup-link]');
    await cdp.waitFor(`document.querySelector('[data-ai-settings-panel]')`);
    const initKeySrc = await cdp.eval(`document.querySelector('[data-ai-key-source]').getAttribute('data-ai-key-source')`);
    assert(initKeySrc === "none", "Initial AI key source is none");

    // Verify switching to OpenAI-compatible provider exposes its base URL input, then switch back to Gemini
    await cdp.click('[data-vision-provider="openai_compatible"]');
    await cdp.waitFor(`document.querySelector('[data-ai-openai-base-url]')`);
    assert(true, "OpenAI-compatible provider panel opens cleanly");
    await cdp.click('[data-vision-provider="gemini"]');
    await cdp.waitFor(`document.querySelector('[data-ai-gemini-key]')`);

    // Configure Gemini API key + mock base URL + models, save
    await cdp.setInputValue('[data-ai-gemini-key]', "AIzaMockSecretKeyForRhea335Test9876");
    await cdp.setInputValue('[data-ai-gemini-base-url]', mockGemini.baseUrl);
    await cdp.click('[data-ai-save-btn]');
    await cdp.waitFor(`document.querySelector('[data-ai-key-source]')?.getAttribute('data-ai-key-source') === 'db'`);
    const maskedPlaceholder = await cdp.eval(`document.querySelector('[data-ai-gemini-key]').placeholder`);
    assert(maskedPlaceholder.includes("9876") && !maskedPlaceholder.includes("AIzaMock"), "API key masked in placeholder", maskedPlaceholder);

    // Save again with empty key input -> must preserve stored key
    await cdp.click('[data-ai-save-btn]');
    await sleep(350);
    const keySrcAfterBlank = await cdp.eval(`document.querySelector('[data-ai-key-source]').getAttribute('data-ai-key-source')`);
    assert(keySrcAfterBlank === "db", "Blank key save preserves existing DB key");

    // Test connectivity probe
    await cdp.click('[data-ai-test-btn]');
    await cdp.waitFor(`document.querySelector('[data-ai-test-result]')`);
    const testProbe = await cdp.eval(`({
      vision: document.querySelector('[data-ai-test-vision]')?.getAttribute('data-ai-test-vision'),
      embed: document.querySelector('[data-ai-test-embed]')?.getAttribute('data-ai-test-embed'),
      text: document.querySelector('[data-ai-test-result]')?.textContent || ""
    })`);
    assert(testProbe.vision === "ok" && testProbe.embed === "ok" && testProbe.text.includes("768 维"), "AI connectivity test reports Vision OK & Embedding 768d OK", `${testProbe.vision}/${testProbe.embed}`);
    await cdp.eval(`document.querySelector('[data-ai-test-result]')?.scrollIntoView({ behavior: "instant", block: "end" })`);
    await sleep(200);
    await cdp.shot("01_admin_ai_settings_1440.png");

    // Return to #/galleries -> trigger batch AI captioning & batch embedding via estimate confirmation modal
    await cdp.eval(`window.location.hash = "#/galleries"`);
    await cdp.waitFor(`document.querySelector('[data-ai-caption-batch="kyoto-ai"]')`);
    await cdp.click('[data-ai-caption-batch="kyoto-ai"]');
    await cdp.waitFor(`document.querySelector('[data-ai-estimate-confirm]') && !document.querySelector('[data-ai-estimate-confirm]').disabled`);
    await cdp.click('[data-ai-estimate-confirm]');
    await cdp.waitFor(`!document.querySelector('[data-ai-estimate-modal]')`);

    await cdp.click('[data-ai-embed-batch="kyoto-ai"]');
    await cdp.waitFor(`document.querySelector('[data-ai-estimate-confirm]') && !document.querySelector('[data-ai-estimate-confirm]').disabled`);
    await cdp.click('[data-ai-estimate-confirm]');
    await cdp.waitFor(`!document.querySelector('[data-ai-estimate-modal]')`);

    await cdp.waitFor(`(() => {
      const cov = document.querySelector('[data-gallery-ai-coverage="kyoto-ai"]')?.textContent || "";
      return cov.includes("AI 说明 9/9") && cov.includes("向量索引 9/9");
    })()`, 20000);
    const finalCov = await cdp.eval(`document.querySelector('[data-gallery-ai-coverage="kyoto-ai"]').textContent`);
    assert(finalCov.includes("AI 说明 9/9") && finalCov.includes("向量索引 9/9"), "Batch AI caption & embedding jobs completed with live progress", finalCov);
    await cdp.shot("02_admin_galleries_batch_1440.png");

    // =========================================================================
    // 2. Admin Inline AI Caption (style switch + adopt to handwritten) on /g/kyoto-ai
    // =========================================================================
    await cdp.navigate(`${baseUrl}/g/kyoto-ai`);
    await cdp.waitFor(`document.querySelector('[data-gallery-edit-toggle]')`);
    await cdp.click('[data-gallery-edit-toggle]');
    await cdp.waitFor(`document.querySelector('[data-wall-card]')`);
    const editedRel = await cdp.eval(`document.querySelector('[data-wall-card]').getAttribute('data-wall-card')`);
    await cdp.click('[data-wall-card]');
    await cdp.waitFor(`document.querySelector('[data-photo-edit-panel] [data-ai-caption-btn]')`);

    // Switch style to diary & run single-photo AI caption
    await cdp.click('[data-ai-style="diary"]');
    await cdp.click('[data-ai-caption-btn]');
    await cdp.waitFor(`(document.querySelector('[data-ai-draft-box]')?.textContent || "").includes("随笔")`, 10000);
    assert(true, "Admin single-photo AI caption updates live with chosen style (diary)");

    // Click adopt AI draft to handwritten & save
    await cdp.click('[data-ai-adopt-btn]');
    const adoptedVal = await cdp.eval(`({
      title: document.querySelector('[data-edit-title]')?.value || "",
      caption: document.querySelector('[data-edit-caption]')?.value || ""
    })`);
    assert(adoptedVal.title.includes("随笔") && adoptedVal.caption.length > 5, "Adopt AI draft populates handwritten inputs", adoptedVal.title);
    await cdp.shot("03_admin_inline_ai_caption_1440.png");

    await cdp.click('[data-edit-save]');
    await cdp.waitFor(`document.querySelector('[data-caption-source="user"]')`);
    const tagsStillPresent = await cdp.eval(`document.querySelectorAll('[data-ai-tag]').length > 0`);
    assert(tagsStillPresent, "Handwritten caption takes priority while AI tags remain visible");

    // =========================================================================
    // 3. Anonymous Visitor Full AI Flow (1440x900) — Strict Zero-Auth Isolation
    // =========================================================================
    await cdp.eval(`localStorage.clear(); sessionStorage.clear();`);
    cdp.resetNet();

    await cdp.navigate(`${baseUrl}/g/kyoto-ai`);
    await cdp.waitFor(`document.querySelector('[data-gallery-exhibit="kyoto-ai"]')`);
    await sleep(450);

    // Open search with '/' shortcut
    await cdp.pressKey("/");
    await cdp.waitFor(`document.querySelector('[data-gallery-search-panel]')`);
    const searchMeta = await cdp.eval(`({
      hasSemanticBadge: Boolean(document.querySelector('[data-search-semantic-badge]')),
      placeholder: document.querySelector('[data-gallery-search-input]')?.placeholder || ""
    })`);
    assert(
      searchMeta.hasSemanticBadge &&
        (searchMeta.placeholder.includes("描述你想找的画面") || searchMeta.placeholder.includes("自然语言")),
      "Semantic search popover opens via '/' with natural-language prompt",
      searchMeta.placeholder,
    );

    // Run natural-language hybrid search
    await cdp.setInputValue('[data-gallery-search-input]', "红叶日落");
    await cdp.click('[data-gallery-search-submit]');
    await cdp.waitFor(`document.querySelectorAll('[data-seam-results-panel="search"] [data-seam-result-item]').length > 0`);
    await sleep(350);
    await cdp.click('[data-seam-filter-toggle]');
    await cdp.waitFor(`document.querySelector('[data-seam-filter-toggle]')?.getAttribute('data-active') === 'true'`);
    await sleep(250);
    const searchBarInfo = await cdp.eval(`({
      hits: document.querySelectorAll('[data-seam-results-panel="search"] [data-seam-result-item]').length,
      wallCards: document.querySelectorAll('[data-wall-card]').length
    })`);
    assert(searchBarInfo.hits > 0 && searchBarInfo.hits < 9 && searchBarInfo.wallCards > 0 && searchBarInfo.wallCards <= searchBarInfo.hits, "Hybrid search filters Spatial Wall live", JSON.stringify(searchBarInfo));
    await cdp.shot("04_search_wall_hybrid_1440.png");

    // Switch to Photo Deck with active search results preserved in persistent filmstrip
    await cdp.click('[data-view-tab="deck"]');
    await cdp.waitFor(`document.querySelector('[data-photo-deck]') && document.querySelector('[data-result-filmstrip="search"]')`);
    await cdp.waitFor(`Array.from(document.querySelectorAll('[data-deck-card] img')).every((i) => i.complete && i.naturalWidth > 0)`);
    await sleep(300);
    const deckSearchMeta = await cdp.eval(`({
      odo: document.querySelector('[data-deck-odometer]')?.textContent?.trim() || "",
      filmstripText: document.querySelector('[data-result-filmstrip="search"]')?.textContent || ""
    })`);
    assert(
      deckSearchMeta.odo.includes(String(searchBarInfo.hits).padStart(2, "0")) && deckSearchMeta.filmstripText.includes("语义+关键词"),
      "Hybrid search results open directly in Photo Deck with persistent filmstrip",
      JSON.stringify(deckSearchMeta),
    );
    await cdp.shot("05_search_deck_results_1440.png");

    // Clear search and test empty search state
    await cdp.click('[data-filmstrip-clear]');
    await cdp.waitFor(`!document.querySelector('[data-result-filmstrip]')`);
    await cdp.click('[data-gallery-search-trigger]');
    await cdp.waitFor(`document.querySelector('[data-gallery-search-input]')`);
    await cdp.setInputValue('[data-gallery-search-input]', "火星陨石坑外星飞船");
    await cdp.click('[data-gallery-search-submit]');
    await cdp.waitFor(`document.querySelector('[data-gallery-search-empty]')`);
    assert(true, "Empty search result renders friendly state cleanly");
    await cdp.eval(`(() => {
      const btn = Array.from(document.querySelectorAll('[data-gallery-search-empty] button')).find((b) => (b.textContent || '').includes('清除'));
      if (!btn) throw new Error('missing clear button in empty search state');
      btn.click();
    })()`);
    await cdp.waitFor(`document.querySelector('[data-photo-deck]')`);

    // Test Similar Photos in Photo Deck persistent filmstrip
    await cdp.click('[data-deck-similar-btn]');
    await cdp.waitFor(`document.querySelectorAll('[data-result-filmstrip="similar"] [data-filmstrip-rel]').length > 1`);
    await sleep(250);
    const deckSim = await cdp.eval(`({
      text: document.querySelector('[data-result-filmstrip="similar"]')?.textContent || "",
      count: document.querySelectorAll('[data-result-filmstrip="similar"] [data-filmstrip-rel]').length,
      secondBadge: document.querySelectorAll('[data-result-filmstrip="similar"] .dh-filmstrip-badge')[1]?.textContent || ""
    })`);
    assert(
      deckSim.text.includes("视觉语义相似") && deckSim.count > 1 && deckSim.secondBadge.includes("%"),
      "Photo Deck similar filmstrip shows embedding matches & percentages",
      JSON.stringify(deckSim),
    );
    await cdp.click('[data-filmstrip-clear]');
    await cdp.waitFor(`!document.querySelector('[data-result-filmstrip]')`);

    // Switch to Spatial Wall -> verify AI caption badge + clickable AI tag + Similar jump
    await cdp.click('[data-view-tab="wall"]');
    await cdp.waitFor(`document.querySelector('[data-wall-card]')`);
    const aiCardRel = await cdp.eval(`(() => {
      const cards = Array.from(document.querySelectorAll('[data-wall-card]'));
      const pick = cards.find((c) => c.getAttribute('data-wall-card') !== ${JSON.stringify(editedRel)}) || cards[0];
      return pick.getAttribute('data-wall-card');
    })()`);
    await cdp.click(`[data-wall-card="${aiCardRel}"]`);
    await cdp.waitFor(`document.querySelector('[data-wall-similar-btn]')`);
    const aiBadgeOnWall = await cdp.eval(`Boolean(document.querySelector('[data-caption-source="ai"]'))`);
    assert(aiBadgeOnWall, "Spatial Wall shows AI 解读 badge on AI-captioned photo");

    await cdp.click('[data-wall-similar-btn]');
    await cdp.waitFor(`document.querySelectorAll('[data-seam-results-panel="similar"] [data-seam-result-item]').length > 1`);
    await cdp.shot("06_similar_wall_1440.png");
    const targetHitRel = await cdp.eval(`(() => {
      const items = Array.from(document.querySelectorAll('[data-seam-results-panel="similar"] [data-seam-result-item]'));
      const hit = items.find((el) => el.getAttribute('data-seam-result-item') !== ${JSON.stringify(aiCardRel)}) || items[0];
      return hit.getAttribute('data-seam-result-item');
    })()`);
    await cdp.click(`[data-seam-result-item="${targetHitRel}"]`);
    await cdp.waitFor(`document.querySelector('[data-seam-result-item=' + JSON.stringify(${JSON.stringify(targetHitRel)}) + ']')?.getAttribute('data-active') === 'true'`);
    assert(true, "Clicking seam similar result focuses & expands photo on Spatial Wall", targetHitRel);
    await cdp.click('[data-seam-results-clear]');
    await cdp.waitFor(`!document.querySelector('[data-seam-results-panel]')`);

    // Click an AI tag to trigger search
    const firstTag = await cdp.eval(`document.querySelector('[data-ai-tag]')?.getAttribute('data-ai-tag') || ""`);
    assert(Boolean(firstTag), "AI tag pill rendered on Spatial Wall", firstTag);
    await cdp.click('[data-ai-tag]');
    await cdp.waitFor(`document.querySelector('[data-seam-results-panel="search"]')`);
    assert(true, "Clicking AI tag triggers search", firstTag);
    await cdp.click('[data-seam-results-clear]');
    await cdp.waitFor(`!document.querySelector('[data-seam-results-panel]')`);

    // Switch to 3D Corridor -> focus & open detail -> verify Similar filmstrip over 3D Corridor
    await cdp.click('[data-view-tab="corridor"]');
    await cdp.waitFor(`document.querySelector('[data-corridor-stage]')`);
    await sleep(500);
    await cdp.click('[data-corridor-next]');
    await sleep(250);
    // Click center canvas to focus an artwork or use viewport click
    await cdp.eval(`(() => {
      const vp = document.querySelector('[data-corridor-viewport]');
      const r = vp.getBoundingClientRect();
      vp.dispatchEvent(new PointerEvent("pointerdown", { clientX: r.left + r.width * 0.5, clientY: r.top + r.height * 0.5, button: 0, pointerId: 1, bubbles: true }));
      vp.dispatchEvent(new PointerEvent("pointerup", { clientX: r.left + r.width * 0.5, clientY: r.top + r.height * 0.5, button: 0, pointerId: 1, bubbles: true }));
    })()`);
    // If center missed between frames, sweep horizontally until nameplate appears
    const focused = await cdp.eval(`(async () => {
      const vp = document.querySelector('[data-corridor-viewport]');
      const r = vp.getBoundingClientRect();
      for (const fx of [0.5, 0.35, 0.65, 0.25, 0.75, 0.42, 0.58]) {
        if (document.querySelector('[data-corridor-enter-detail]')) return true;
        vp.dispatchEvent(new PointerEvent("pointerdown", { clientX: r.left + r.width * fx, clientY: r.top + r.height * 0.5, button: 0, pointerId: 2, bubbles: true }));
        vp.dispatchEvent(new PointerEvent("pointerup", { clientX: r.left + r.width * fx, clientY: r.top + r.height * 0.5, button: 0, pointerId: 2, bubbles: true }));
        await new Promise((res) => setTimeout(res, 120));
      }
      return Boolean(document.querySelector('[data-corridor-enter-detail]'));
    })()`);
    assert(focused, "Focused artwork in 3D Corridor");
    await cdp.click('[data-corridor-enter-detail]');
    await cdp.waitFor(`document.querySelector('[data-corridor-similar-btn]')`);
    await cdp.waitFor(`Array.from(document.querySelectorAll('[data-corridor-detail] img')).every((i) => i.complete && i.naturalWidth > 0)`);
    await sleep(380);
    await cdp.click('[data-corridor-similar-btn]');
    await cdp.waitFor(`document.querySelectorAll('[data-result-filmstrip="similar"] [data-filmstrip-rel]').length > 1`);
    await sleep(220);
    await cdp.shot("07_similar_corridor_1440.png");
    const corridorTargetRel = await cdp.eval(`document.querySelectorAll('[data-result-filmstrip="similar"] [data-filmstrip-rel]')[1].getAttribute('data-filmstrip-rel')`);
    await cdp.click(`[data-filmstrip-rel="${corridorTargetRel}"]`);
    await cdp.waitFor(`document.querySelector('[data-corridor-detail]') && document.querySelector('[data-filmstrip-rel=' + JSON.stringify(${JSON.stringify(corridorTargetRel)}) + ']')?.getAttribute('data-active') === 'true'`);
    assert(true, "3D Corridor similar filmstrip opens and jumps directly to clicked similar photo", corridorTargetRel);

    // Verify strict anonymous network isolation
    const forbiddenReqs = cdp.requests.filter((r) => {
      try {
        const p = new URL(r.url).pathname;
        return p.startsWith("/api/auth/") || p.startsWith("/api/admin/") || p.startsWith("/api/galleries");
      } catch {
        return false;
      }
    });
    assert(forbiddenReqs.length === 0, "Anonymous visitor made ZERO admin/auth/AI-write requests", JSON.stringify(forbiddenReqs));
    assert(cdp.errors.length === 0, "Zero console/page errors during anonymous 1440px AI flow", JSON.stringify(cdp.errors));

    // =========================================================================
    // 4. Password-Protected Gallery Guest Token Search & Color Fallback Similar
    // =========================================================================
    await cdp.navigate(`${baseUrl}/g/secret-film`);
    await cdp.waitFor(`document.querySelector('[data-gallery-password-gate="secret-film"]')`);
    await cdp.setInputValue('[data-gallery-password-input]', "leica-ai");
    await cdp.click('[data-gallery-password-submit]');
    await cdp.waitFor(`document.querySelector('[data-gallery-exhibit="secret-film"]')`);

    // Open search -> keyword fallback (0 embeddings on secret-film, default_view is deck)
    await cdp.click('[data-gallery-search-trigger]');
    await cdp.waitFor(`document.querySelector('[data-search-keyword-badge]')`);
    await cdp.setInputValue('[data-gallery-search-input]', "midnight");
    await cdp.click('[data-gallery-search-submit]');
    await cdp.waitFor(`document.querySelectorAll('[data-result-filmstrip="search"] [data-filmstrip-rel]').length >= 1`);
    const secretSearch = await cdp.eval(`({
      text: document.querySelector('[data-result-filmstrip="search"]')?.textContent || "",
      hits: document.querySelectorAll('[data-result-filmstrip="search"] [data-filmstrip-rel]').length
    })`);
    assert(secretSearch.text.includes("关键词") && secretSearch.hits >= 1, "Password gallery search works with guest token & keyword fallback", JSON.stringify(secretSearch));
    await cdp.click('[data-filmstrip-clear]');
    await cdp.waitFor(`!document.querySelector('[data-result-filmstrip]')`);

    // Open similar -> color_fallback works with guest token
    await cdp.click('[data-deck-similar-btn]');
    await cdp.waitFor(`document.querySelectorAll('[data-result-filmstrip="similar"] [data-filmstrip-rel]').length > 1`);
    const secretSimText = await cdp.eval(`document.querySelector('[data-result-filmstrip="similar"]')?.textContent || ""`);
    assert(secretSimText.includes("色调相近"), "Un-embedded password gallery similar uses color_fallback with guest token", secretSimText);
    await cdp.click('[data-filmstrip-clear]');

    // =========================================================================
    // 5. Mobile Viewport (390x844) — Zero Horizontal Overflow + Search & Similar
    // =========================================================================
    cdp.resetNet();
    await cdp.setViewport(390, 844, true);
    await cdp.navigate(`${baseUrl}/g/kyoto-ai`);
    await cdp.waitFor(`document.querySelector('[data-spatial-wall="mobile"]')`);
    await sleep(300);

    const mobileBaseOverflow = await cdp.eval(`document.documentElement.scrollWidth - window.innerWidth`);
    assert(mobileBaseOverflow <= 1, "Mobile 390px topbar & Spatial Wall zero horizontal overflow", `diff=${mobileBaseOverflow}px`);

    await cdp.click('[data-gallery-search-trigger]');
    await cdp.waitFor(`document.querySelector('[data-gallery-search-panel]')`);
    await cdp.setInputValue('[data-gallery-search-input]', "红叶日落");
    await sleep(180);
    const mobileSearchOpenOverflow = await cdp.eval(`document.documentElement.scrollWidth - window.innerWidth`);
    assert(mobileSearchOpenOverflow <= 1, "Mobile 390px search popover zero horizontal overflow", `diff=${mobileSearchOpenOverflow}px`);
    await cdp.shot("08_mobile_search_390.png");

    await cdp.click('[data-gallery-search-submit]');
    await cdp.waitFor(`document.querySelector('[data-result-filmstrip="search"]')`);
    const mobileBarOverflow = await cdp.eval(`document.documentElement.scrollWidth - window.innerWidth`);
    assert(mobileBarOverflow <= 1, "Mobile 390px search results filmstrip zero horizontal overflow", `diff=${mobileBarOverflow}px`);
    await cdp.click('[data-filmstrip-clear]');

    // Switch to Deck on 390px & open Similar bottom filmstrip
    await cdp.click('[data-view-tab="deck"]');
    await cdp.waitFor(`document.querySelector('[data-deck-similar-btn]')`);
    await cdp.click('[data-deck-similar-btn]');
    await cdp.waitFor(`document.querySelectorAll('[data-result-filmstrip="similar"] [data-filmstrip-rel]').length > 1`);
    await sleep(250);
    const mobileSimOverflow = await cdp.eval(`document.documentElement.scrollWidth - window.innerWidth`);
    assert(mobileSimOverflow <= 1, "Mobile 390px Similar filmstrip zero horizontal overflow", `diff=${mobileSimOverflow}px`);
    await cdp.shot("09_mobile_similar_390.png");
    assert(cdp.errors.length === 0, "Zero console/page errors on mobile 390px", JSON.stringify(cdp.errors));

    console.log("\nALL RHEA-335 AI GALLERY CHECKS PASSED!", mockGemini.stats());
  } catch (err) {
    console.error("\nTEST FAILED:", err);
    if (serverLogs) console.error("Server logs:\n", serverLogs);
    process.exitCode = 1;
  } finally {
    try { ws?.close(); } catch {}
    try { chrome?.kill("SIGKILL"); } catch {}
    try { server.kill("SIGTERM"); } catch {}
    await mockGemini.close().catch(() => {});
    await sleep(250);
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {}
  }
}

main();
