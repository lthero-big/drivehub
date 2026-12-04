import type { CSSProperties } from "react";

export type CameraBrandId =
  | "nikon"
  | "leica"
  | "fujifilm"
  | "sony"
  | "canon"
  | "hasselblad"
  | "ricoh"
  | "apple"
  | "dji"
  | "lumix"
  | "olympus"
  | "contax"
  | "generic";

export interface DetectedCameraBrand {
  id: CameraBrandId;
  label: string;
  isNikonZ?: boolean;
}

/**
 * Detect camera manufacturer / system brand from EXIF make & model strings.
 * Pure local matching, zero external network assets.
 */
export function detectCameraBrand(
  make?: string | null,
  model?: string | null,
): DetectedCameraBrand {
  const mk = (make ?? "").trim();
  const md = (model ?? "").trim();
  const combined = `${mk} ${md}`.toLowerCase();

  if (!combined.trim()) {
    return { id: "generic", label: "" };
  }

  if (/nikon/.test(combined) || /\bz\s?(?:30|50|fc|f|5|6|7|8|9)\b/.test(combined)) {
    const isNikonZ = /\bz\s?(?:30|50|fc|f|5|6|7|8|9)\b|\bnikon\s+z/.test(combined);
    return { id: "nikon", label: "Nikon", isNikonZ };
  }
  if (/leica/.test(combined) || /\b(?:q2|q3|m10|m11|sl2|sl3|d-lux)\b/.test(combined)) {
    return { id: "leica", label: "Leica" };
  }
  if (/fujifilm|\bfuji\b|\bgfx\b|\bx-?(?:t[1-5]|pro|100|h[12]|s[12]0|e[1-4]|m5)\b/.test(combined)) {
    return { id: "fujifilm", label: "FUJIFILM" };
  }
  if (/sony|\bilce|\bdsc-rx|\ba7|\ba9|\ba1\b|\bzv-/.test(combined)) {
    return { id: "sony", label: "SONY" };
  }
  if (/canon|\beos\b/.test(combined)) {
    return { id: "canon", label: "Canon" };
  }
  if (/hasselblad|\bx[12]d\b|\b907x\b/.test(combined)) {
    return { id: "hasselblad", label: "HASSELBLAD" };
  }
  if (/ricoh|\bgr\s?(?:ii|iii|3|2)\b/.test(combined)) {
    return { id: "ricoh", label: "RICOH GR" };
  }
  if (/apple|iphone|ipad/.test(combined)) {
    return { id: "apple", label: "Apple" };
  }
  if (/\bdji\b|mavic|osmo|pocket\s?[23]|mini\s?[234]\s?pro/.test(combined)) {
    return { id: "dji", label: "DJI" };
  }
  if (/panasonic|lumix|\bdmc-|\bdc-[sg]/.test(combined)) {
    return { id: "lumix", label: "LUMIX" };
  }
  if (/olympus|om\s?(?:system|digital)|\bom-?[15]\b|\be-m[1510]/.test(combined)) {
    return { id: "olympus", label: "OM SYSTEM" };
  }
  if (/contax/.test(combined)) {
    return { id: "contax", label: "CONTAX" };
  }

  return { id: "generic", label: mk || "" };
}

/**
 * Clean camera model display string (deduplicates make prefix, preserves official styling).
 * e.g. ("NIKON CORPORATION", "NIKON Z 30") -> "NIKON Z 30"
 *      ("FUJIFILM", "X-T5") -> "FUJIFILM X-T5"
 */
export function formatCameraDisplayModel(
  make?: string | null,
  model?: string | null,
): string {
  const mk = (make ?? "").trim().replace(/\s+(?:corporation|corp\.?|co\.?,?\s*ltd\.?|inc\.?|imaging|optical)$/i, "").trim();
  const md = (model ?? "").trim();
  if (!md) return mk;
  if (!mk) return md;
  const firstWord = mk.split(/\s+/)[0]?.toLowerCase() ?? "";
  if (firstWord && md.toLowerCase().includes(firstWord)) {
    return md;
  }
  return `${mk} ${md}`;
}

/**
 * Pure inline SVG vector brand marks inspired by picseal & semi-utils photography frames.
 * Zero external image dependencies; adapts cleanly to light and dark frame surfaces.
 */
export function CameraBrandMark({
  brand,
  height = 20,
  tone = "light",
  className = "",
  style,
}: {
  brand: DetectedCameraBrand;
  height?: number;
  tone?: "light" | "dark";
  className?: string;
  style?: CSSProperties;
}) {
  const ink = tone === "dark" ? "#f2ede5" : "#181715";
  const sub = tone === "dark" ? "#a8a196" : "#6c655c";

  switch (brand.id) {
    case "nikon": {
      const w = Math.round(height * (brand.isNikonZ ? 3.4 : 2.65));
      return (
        <svg
          width={w}
          height={height}
          viewBox={brand.isNikonZ ? "0 0 112 32" : "0 0 88 32"}
          fill="none"
          aria-label={brand.isNikonZ ? "Nikon Z" : "Nikon"}
          data-camera-brand="nikon"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          {/* Signature Nikon yellow studio accent strip */}
          <rect x="0" y="5" width="4.5" height="22" rx="1.2" fill="#F2C811" />
          <text
            x="10"
            y="22.5"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="800"
            fontStyle="italic"
            fontSize="20"
            letterSpacing="-0.03em"
          >
            Nikon
          </text>
          {brand.isNikonZ && (
            <>
              <rect x="78" y="6" width="28" height="20" rx="3.5" fill={ink} />
              <text
                x="92"
                y="21"
                textAnchor="middle"
                fill="#F2C811"
                fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
                fontWeight="800"
                fontStyle="italic"
                fontSize="14.5"
              >
                Z
              </text>
            </>
          )}
        </svg>
      );
    }

    case "leica": {
      return (
        <svg
          width={height}
          height={height}
          viewBox="0 0 32 32"
          fill="none"
          aria-label="Leica"
          data-camera-brand="leica"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <circle cx="16" cy="16" r="15" fill="#D62828" />
          <circle cx="16" cy="16" r="14.2" stroke="rgba(255,255,255,0.22)" strokeWidth="0.8" />
          <text
            x="16"
            y="19.8"
            textAnchor="middle"
            fill="#FFFFFF"
            fontFamily="Georgia, 'Times New Roman', serif"
            fontStyle="italic"
            fontWeight="700"
            fontSize="10.2"
            letterSpacing="-0.02em"
          >
            Leica
          </text>
        </svg>
      );
    }

    case "fujifilm": {
      const w = Math.round(height * 3.8);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 120 32"
          fill="none"
          aria-label="FUJIFILM"
          data-camera-brand="fujifilm"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <text
            x="2"
            y="21.5"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="800"
            fontSize="16.5"
            letterSpacing="0.06em"
          >
            FUJIFILM
          </text>
          {/* Classic subtle Fujifilm red accent notch under I */}
          <rect x="44" y="25" width="12" height="2.2" rx="1" fill="#D92D20" />
        </svg>
      );
    }

    case "sony": {
      const w = Math.round(height * 3.45);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 112 32"
          fill="none"
          aria-label="Sony Alpha"
          data-camera-brand="sony"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          {/* Sony Alpha emblem */}
          <text
            x="2"
            y="22"
            fill="#D95F27"
            fontFamily="Georgia, 'Times New Roman', serif"
            fontStyle="italic"
            fontWeight="700"
            fontSize="21"
          >
            α
          </text>
          <text
            x="23"
            y="21.5"
            fill={ink}
            fontFamily="Georgia, 'Times New Roman', serif"
            fontWeight="700"
            fontSize="16.5"
            letterSpacing="0.16em"
          >
            SONY
          </text>
        </svg>
      );
    }

    case "canon": {
      const w = Math.round(height * 3.0);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 96 32"
          fill="none"
          aria-label="Canon"
          data-camera-brand="canon"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <text
            x="2"
            y="22.5"
            fill="#C81E25"
            fontFamily="Georgia, 'Times New Roman', serif"
            fontWeight="800"
            fontSize="20.5"
            letterSpacing="0.02em"
          >
            Canon
          </text>
        </svg>
      );
    }

    case "hasselblad": {
      const w = Math.round(height * 4.3);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 138 32"
          fill="none"
          aria-label="HASSELBLAD"
          data-camera-brand="hasselblad"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <path
            d="M4 7H9V14H17V7H22V25H17V18H9V25H4V7Z"
            fill={ink}
          />
          <rect x="27" y="9" width="1.2" height="14" fill={sub} opacity="0.5" />
          <text
            x="33"
            y="20.5"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="700"
            fontSize="11.5"
            letterSpacing="0.14em"
          >
            HASSELBLAD
          </text>
        </svg>
      );
    }

    case "ricoh": {
      const w = Math.round(height * 2.1);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 68 32"
          fill="none"
          aria-label="RICOH GR"
          data-camera-brand="ricoh"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <rect x="2" y="4" width="40" height="24" rx="4" stroke={ink} strokeWidth="2.2" />
          <text
            x="22"
            y="21.5"
            textAnchor="middle"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="800"
            fontSize="15.5"
            letterSpacing="0.06em"
          >
            GR
          </text>
        </svg>
      );
    }

    case "apple": {
      return (
        <svg
          width={height}
          height={height}
          viewBox="0 0 32 32"
          fill="none"
          aria-label="Apple"
          data-camera-brand="apple"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <path
            d="M21.4 16.9c0-2.6 2.1-3.9 2.2-4-1.2-1.8-3.1-2-3.8-2.1-1.6-.2-3.1.9-3.9.9-.8 0-2.1-.9-3.4-.9-1.8 0-3.4 1-4.3 2.6-1.9 3.2-.5 7.9 1.3 10.5.9 1.3 1.9 2.7 3.3 2.6 1.3-.1 1.8-.9 3.4-.9 1.6 0 2.1.9 3.5.8 1.4 0 2.3-1.3 3.2-2.6 1-1.5 1.4-2.9 1.5-3-.1-.1-3-1.1-3-3.9ZM18.8 9.2c.7-.9 1.2-2.1 1.1-3.4-1.1.1-2.4.7-3.1 1.6-.7.8-1.3 2-1.1 3.3 1.2.1 2.4-.6 3.1-1.5Z"
            fill={ink}
          />
        </svg>
      );
    }

    case "dji": {
      const w = Math.round(height * 2.15);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 68 32"
          fill="none"
          aria-label="DJI"
          data-camera-brand="dji"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <text
            x="4"
            y="23"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="900"
            fontStyle="italic"
            fontSize="22"
            letterSpacing="0.06em"
          >
            DJI
          </text>
        </svg>
      );
    }

    case "lumix": {
      const w = Math.round(height * 3.15);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 100 32"
          fill="none"
          aria-label="LUMIX"
          data-camera-brand="lumix"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <text
            x="2"
            y="21.5"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="800"
            fontSize="17"
            letterSpacing="0.14em"
          >
            LUMIX
          </text>
          <circle cx="91" cy="11" r="2.6" fill="#C81E25" />
        </svg>
      );
    }

    case "olympus": {
      const w = Math.round(height * 3.9);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 126 32"
          fill="none"
          aria-label="OM SYSTEM"
          data-camera-brand="olympus"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <text
            x="2"
            y="20.5"
            fill={ink}
            fontFamily="system-ui, -apple-system, 'Helvetica Neue', Arial, sans-serif"
            fontWeight="800"
            fontSize="13.5"
            letterSpacing="0.12em"
          >
            OM SYSTEM
          </text>
          <rect x="2" y="24" width="38" height="2" rx="1" fill="#D4A017" />
        </svg>
      );
    }

    case "contax": {
      const w = Math.round(height * 3.3);
      return (
        <svg
          width={w}
          height={height}
          viewBox="0 0 108 32"
          fill="none"
          aria-label="CONTAX"
          data-camera-brand="contax"
          className={className}
          style={{ display: "block", flexShrink: 0, ...style }}
        >
          <text
            x="2"
            y="21.5"
            fill={ink}
            fontFamily="Georgia, 'Times New Roman', serif"
            fontWeight="700"
            fontSize="16"
            letterSpacing="0.16em"
          >
            CONTAX
          </text>
        </svg>
      );
    }

    default:
      return null;
  }
}

/**
 * Draw the matching crisp vector brand emblem onto a 2D Canvas for zero-CORS client-side framed photo export.
 * Returns the drawn width in canvas pixels so the caller can position the vertical divider and EXIF parameters.
 */
export function drawBrandMarkOnCanvas(
  ctx: CanvasRenderingContext2D,
  brand: DetectedCameraBrand,
  x: number,
  centerY: number,
  height: number,
  ink: string,
): number {
  ctx.save();
  ctx.textBaseline = "middle";
  ctx.textAlign = "left";

  const drawText = (
    text: string,
    font: string,
    color: string,
    tx: number,
    ty: number,
  ): number => {
    ctx.font = font;
    ctx.fillStyle = color;
    ctx.fillText(text, tx, ty);
    return ctx.measureText(text).width;
  };

  let drawnW = 0;

  switch (brand.id) {
    case "nikon": {
      const barW = Math.max(3, height * 0.16);
      const barH = height * 0.8;
      ctx.fillStyle = "#F2C811";
      ctx.fillRect(x, centerY - barH / 2, barW, barH);
      const textX = x + barW + height * 0.22;
      const w1 = drawText(
        "Nikon",
        `italic 800 ${Math.round(height * 0.78)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        textX,
        centerY + height * 0.03,
      );
      drawnW = barW + height * 0.22 + w1;
      if (brand.isNikonZ) {
        const gap = height * 0.24;
        const badgeW = height * 0.96;
        const badgeH = height * 0.76;
        const bx = x + drawnW + gap;
        const by = centerY - badgeH / 2;
        ctx.fillStyle = ink;
        ctx.beginPath();
        ctx.roundRect(bx, by, badgeW, badgeH, Math.max(2, height * 0.14));
        ctx.fill();
        ctx.font = `italic 800 ${Math.round(height * 0.56)}px -apple-system, "Helvetica Neue", Arial, sans-serif`;
        ctx.fillStyle = "#F2C811";
        ctx.textAlign = "center";
        ctx.fillText("Z", bx + badgeW / 2, centerY + height * 0.03);
        drawnW += gap + badgeW;
      }
      break;
    }

    case "leica": {
      const r = height * 0.52;
      ctx.fillStyle = "#D62828";
      ctx.beginPath();
      ctx.arc(x + r, centerY, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.font = `italic 700 ${Math.round(height * 0.36)}px Georgia, "Times New Roman", serif`;
      ctx.fillStyle = "#FFFFFF";
      ctx.textAlign = "center";
      ctx.fillText("Leica", x + r, centerY + height * 0.03);
      drawnW = r * 2;
      break;
    }

    case "fujifilm": {
      drawnW = drawText(
        "FUJIFILM",
        `800 ${Math.round(height * 0.64)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        x,
        centerY,
      );
      ctx.fillStyle = "#D92D20";
      ctx.fillRect(x + drawnW * 0.36, centerY + height * 0.34, drawnW * 0.12, Math.max(2, height * 0.08));
      break;
    }

    case "sony": {
      const wAlpha = drawText(
        "α",
        `italic 700 ${Math.round(height * 0.82)}px Georgia, serif`,
        "#D95F27",
        x,
        centerY,
      );
      const wSony = drawText(
        "SONY",
        `700 ${Math.round(height * 0.64)}px Georgia, serif`,
        ink,
        x + wAlpha + height * 0.22,
        centerY + height * 0.02,
      );
      drawnW = wAlpha + height * 0.22 + wSony;
      break;
    }

    case "canon": {
      drawnW = drawText(
        "Canon",
        `800 ${Math.round(height * 0.78)}px Georgia, serif`,
        "#C81E25",
        x,
        centerY + height * 0.02,
      );
      break;
    }

    case "hasselblad": {
      drawnW = drawText(
        "H  HASSELBLAD",
        `700 ${Math.round(height * 0.52)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        x,
        centerY,
      );
      break;
    }

    case "ricoh": {
      const boxW = height * 1.45;
      const boxH = height * 0.84;
      ctx.strokeStyle = ink;
      ctx.lineWidth = Math.max(1.5, height * 0.08);
      ctx.beginPath();
      ctx.roundRect(x, centerY - boxH / 2, boxW, boxH, Math.max(2, height * 0.14));
      ctx.stroke();
      ctx.font = `800 ${Math.round(height * 0.56)}px -apple-system, "Helvetica Neue", Arial, sans-serif`;
      ctx.fillStyle = ink;
      ctx.textAlign = "center";
      ctx.fillText("GR", x + boxW / 2, centerY + height * 0.03);
      drawnW = boxW;
      break;
    }

    case "apple": {
      drawnW = drawText(
        "",
        `600 ${Math.round(height * 0.82)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        x,
        centerY,
      );
      break;
    }

    case "dji": {
      drawnW = drawText(
        "DJI",
        `italic 900 ${Math.round(height * 0.82)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        x,
        centerY + height * 0.02,
      );
      break;
    }

    case "lumix": {
      drawnW = drawText(
        "LUMIX",
        `800 ${Math.round(height * 0.66)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        x,
        centerY,
      );
      ctx.fillStyle = "#C81E25";
      ctx.beginPath();
      ctx.arc(x + drawnW + height * 0.16, centerY - height * 0.18, Math.max(2, height * 0.1), 0, Math.PI * 2);
      ctx.fill();
      drawnW += height * 0.3;
      break;
    }

    case "olympus": {
      drawnW = drawText(
        "OM SYSTEM",
        `800 ${Math.round(height * 0.54)}px -apple-system, "Helvetica Neue", Arial, sans-serif`,
        ink,
        x,
        centerY,
      );
      ctx.fillStyle = "#D4A017";
      ctx.fillRect(x, centerY + height * 0.32, drawnW * 0.34, Math.max(2, height * 0.08));
      break;
    }

    case "contax": {
      drawnW = drawText(
        "CONTAX",
        `700 ${Math.round(height * 0.62)}px Georgia, serif`,
        ink,
        x,
        centerY,
      );
      break;
    }

    default:
      drawnW = 0;
  }

  ctx.restore();
  return drawnW;
}
