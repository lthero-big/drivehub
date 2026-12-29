import test from "node:test";
import assert from "node:assert/strict";
import { extractExt, FILE_ICON_SPECS, resolveFileIcon, supportedExtensionsByType } from "../src/lib/fileIcons.ts";
import { ext, kindOf } from "../src/lib/util.ts";

test("directories always resolve to folder regardless of name or mime", () => {
  const r1 = resolveFileIcon({ name: "releases.apk", isDir: true, mime: "application/zip" });
  assert.equal(r1.type, "folder");
  assert.equal(r1.label, "文件夹");
  assert.equal(r1.badge, "");

  const r2 = resolveFileIcon({ name: "Photos", isDir: true });
  assert.equal(r2.type, "folder");
});

test("explicitly requested common formats: apk, zip/archives, images, videos, audio", () => {
  assert.deepEqual(
    [
      resolveFileIcon({ name: "DriveHub-v1.2.apk" }).type,
      resolveFileIcon({ name: "game.xapk" }).type,
      resolveFileIcon({ name: "bundle.aab" }).type,
    ],
    ["apk", "apk", "apk"],
  );
  assert.equal(resolveFileIcon({ name: "DriveHub.apk" }).badge, "APK");

  for (const f of ["backup.zip", "photos.rar", "logs.7z", "pkg.tar.gz", "src.tar.xz", "data.zst", "dump.tar.bz2"]) {
    const m = resolveFileIcon({ name: f });
    assert.equal(m.type, "archive", `expected archive for ${f}`);
  }
  assert.equal(resolveFileIcon({ name: "pkg.tar.gz" }).badge, "TGZ");
  assert.equal(resolveFileIcon({ name: "pkg.tar.xz" }).badge, "TXZ");

  for (const f of ["pic.jpg", "pic.jpeg", "pic.png", "anim.gif", "hero.webp", "iphone.heic", "logo.svg", "shot.raw"]) {
    assert.equal(resolveFileIcon({ name: f }).type, "image", `expected image for ${f}`);
  }
  assert.equal(resolveFileIcon({ name: "pic.jpeg" }).badge, "JPG");

  for (const f of ["movie.mp4", "clip.mkv", "demo.mov", "web.webm", "old.avi", "stream.m3u8"]) {
    assert.equal(resolveFileIcon({ name: f }).type, "video", `expected video for ${f}`);
  }

  for (const f of ["song.mp3", "master.flac", "voice.wav", "podcast.m4a", "track.ogg", "note.opus", "synth.mid"]) {
    assert.equal(resolveFileIcon({ name: f }).type, "audio", `expected audio for ${f}`);
  }
});

test("case-insensitive extension matching and whitespace/path normalization", () => {
  assert.equal(resolveFileIcon({ name: "APP.APK" }).type, "apk");
  assert.equal(resolveFileIcon({ name: "Archive.ZiP" }).type, "archive");
  assert.equal(resolveFileIcon({ name: "BACKUP.TAR.GZ" }).type, "archive");
  assert.equal(resolveFileIcon({ name: "IMG_0001.JPG" }).type, "image");
  assert.equal(resolveFileIcon({ name: "CLIP.MP4 " }).type, "video");
  assert.equal(resolveFileIcon({ name: "/local/music/SONG.FLAC" }).type, "audio");
  assert.equal(resolveFileIcon({ name: "REPORT.PDF" }).type, "pdf");
  assert.equal(resolveFileIcon({ name: "Budget.XLSX" }).type, "sheet");
  assert.equal(extractExt("  /a/b/File.PNG  "), "png");
  assert.equal(ext("  Release.APK  "), "apk");
});

test("documents, spreadsheets, slides, markdown, code, config, shell, text", () => {
  assert.equal(resolveFileIcon({ name: "contract.pdf" }).type, "pdf");
  assert.equal(resolveFileIcon({ name: "spec.docx" }).type, "word");
  assert.equal(resolveFileIcon({ name: "legacy.doc" }).type, "word");
  assert.equal(resolveFileIcon({ name: "sheet.xlsx" }).type, "sheet");
  assert.equal(resolveFileIcon({ name: "data.csv" }).type, "sheet");
  assert.equal(resolveFileIcon({ name: "deck.pptx" }).type, "slide");
  assert.equal(resolveFileIcon({ name: "README.md" }).type, "markdown");
  assert.equal(resolveFileIcon({ name: "App.tsx" }).type, "code");
  assert.equal(resolveFileIcon({ name: "types.d.ts" }).type, "code");
  assert.equal(resolveFileIcon({ name: "types.d.ts" }).badge, "TS");
  assert.equal(resolveFileIcon({ name: "main.rs" }).type, "code");
  assert.equal(resolveFileIcon({ name: "config.json" }).type, "config");
  assert.equal(resolveFileIcon({ name: "compose.yaml" }).type, "config");
  assert.equal(resolveFileIcon({ name: ".env.local" }).type, "config");
  assert.equal(resolveFileIcon({ name: ".gitignore" }).type, "config");
  assert.equal(resolveFileIcon({ name: "deploy.sh" }).type, "shell");
  assert.equal(resolveFileIcon({ name: "Dockerfile" }).type, "shell");
  assert.equal(resolveFileIcon({ name: "Makefile" }).type, "shell");
  assert.equal(resolveFileIcon({ name: "notes.txt" }).type, "text");
  assert.equal(resolveFileIcon({ name: "LICENSE" }).type, "text");
  assert.equal(resolveFileIcon({ name: "movie.srt" }).type, "text");
});

test("installers, disk images, ebooks, databases, fonts, design, security, torrent", () => {
  assert.equal(resolveFileIcon({ name: "setup.exe" }).type, "app");
  assert.equal(resolveFileIcon({ name: "installer.dmg" }).type, "app");
  assert.equal(resolveFileIcon({ name: "package.deb" }).type, "app");
  assert.equal(resolveFileIcon({ name: "ubuntu.iso" }).type, "disk");
  assert.equal(resolveFileIcon({ name: "novel.epub" }).type, "ebook");
  assert.equal(resolveFileIcon({ name: "drivehub.sqlite3" }).type, "database");
  assert.equal(resolveFileIcon({ name: "Inter.woff2" }).type, "font");
  assert.equal(resolveFileIcon({ name: "banner.psd" }).type, "design");
  assert.equal(resolveFileIcon({ name: "cert.pem" }).type, "security");
  assert.equal(resolveFileIcon({ name: "linux.torrent" }).type, "torrent");
});

test("MIME fallback resolves extensionless and unknown-extension files", () => {
  assert.equal(
    resolveFileIcon({ name: "download", mime: "application/vnd.android.package-archive" }).type,
    "apk",
  );
  assert.equal(
    resolveFileIcon({ name: "archive_blob", mime: "application/zip; charset=binary" }).type,
    "archive",
  );
  assert.equal(resolveFileIcon({ name: "camera_upload", mime: "image/webp" }).type, "image");
  assert.equal(resolveFileIcon({ name: "camera_upload", mime: "image/webp" }).badge, "WEBP");
  assert.equal(resolveFileIcon({ name: "clip", mime: "video/mp4" }).type, "video");
  assert.equal(resolveFileIcon({ name: "recording", mime: "audio/mpeg" }).type, "audio");
  assert.equal(resolveFileIcon({ name: "recording", mime: "audio/mpeg" }).badge, "MP3");
  assert.equal(resolveFileIcon({ name: "doc", mime: "application/pdf" }).type, "pdf");
  assert.equal(
    resolveFileIcon({
      name: "report.unknown",
      mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    }).type,
    "word",
  );
  assert.equal(resolveFileIcon({ name: "snippet", mime: "application/json" }).type, "config");
  assert.equal(resolveFileIcon({ name: "readme_blob", mime: "text/plain; charset=utf-8" }).type, "text");
});

test("extension takes precedence over generic or conflicting MIME, and unknown files fall back safely", () => {
  assert.equal(
    resolveFileIcon({ name: "app.apk", mime: "application/octet-stream" }).type,
    "apk",
  );
  const unknownWithExt = resolveFileIcon({ name: "mystery.qzx", mime: "application/octet-stream" });
  assert.equal(unknownWithExt.type, "other");
  assert.equal(unknownWithExt.badge, "QZX");

  const unknownNoExt = resolveFileIcon({ name: "mystery_blob" });
  assert.equal(unknownNoExt.type, "other");
  assert.equal(unknownNoExt.badge, "");

  const trailingDot = resolveFileIcon({ name: "weird." });
  assert.equal(trailingDot.type, "other");
  assert.equal(trailingDot.badge, "");
});

test("all badges stay within 4 chars, no duplicate extensions, and every type has a spec & color token", () => {
  const groups = supportedExtensionsByType();
  const seen = new Map<string, string>();
  for (const [type, exts] of Object.entries(groups)) {
    assert.ok(FILE_ICON_SPECS[type as keyof typeof FILE_ICON_SPECS], `missing spec for ${type}`);
    for (const e of exts) {
      assert.ok(!seen.has(e), `duplicate extension .${e} in ${seen.get(e)} and ${type}`);
      seen.set(e, type);
      const meta = resolveFileIcon({ name: `sample.${e}` });
      assert.equal(meta.type, type, `extension .${e} resolved to ${meta.type} instead of ${type}`);
      assert.ok(meta.badge.length <= 4, `badge "${meta.badge}" for .${e} exceeds 4 chars`);
      assert.ok(meta.colorVar.startsWith("--"), `invalid colorVar "${meta.colorVar}"`);
    }
  }
});

test("util kindOf stays consistent with app & common formats", () => {
  assert.equal(kindOf("DriveHub.APK"), "app");
  assert.equal(kindOf("backup.ZIP"), "archive");
  assert.equal(kindOf("photo.PNG"), "image");
  assert.equal(kindOf("clip.MP4"), "video");
  assert.equal(kindOf("song.MP3"), "audio");
  assert.equal(kindOf("folder", true), "folder");
  assert.equal(kindOf("unknown.xyz"), "other");
});
