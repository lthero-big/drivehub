//! Versioned data structures & strict validation for one-click film templates,
//! music beat tables, photo regions, and persisted render plans.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use utoipa::ToSchema;

pub const FILM_SCHEMA_VERSION: u32 = 1;
pub const FILM_WIDTH: u32 = 1080;
pub const FILM_HEIGHT: u32 = 1920;
pub const FILM_FPS: u32 = 30;
pub const MIN_PHOTOS_REQUIRED: usize = 20;
pub const MIN_DURATION_SECS: f64 = 28.0;
pub const MAX_DURATION_SECS: f64 = 33.0;
pub const MAX_CAPTION_SLOTS: usize = 32;
pub const MAX_CAPTION_CHARS: usize = 40;
pub const MAX_PHOTO_BOXES_ENTRIES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Single,
    Stack3,
    Frame,
    Duo,
}

impl LayoutKind {
    pub fn required_photos(self) -> usize {
        match self {
            LayoutKind::Single | LayoutKind::Frame => 1,
            LayoutKind::Duo => 2,
            LayoutKind::Stack3 => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub enum TransitionKind {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "punch")]
    Punch,
    #[serde(rename = "whipL")]
    WhipL,
    #[serde(rename = "whipR")]
    WhipR,
    #[serde(rename = "whipU")]
    WhipU,
    #[serde(rename = "zoom")]
    Zoom,
    #[serde(rename = "flash")]
    Flash,
    #[serde(rename = "fade")]
    Fade,
    #[serde(rename = "glitch")]
    Glitch,
    #[serde(rename = "spin")]
    Spin,
}

impl TransitionKind {
    pub fn is_whip(self) -> bool {
        matches!(self, Self::WhipL | Self::WhipR | Self::WhipU)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MotionKind {
    Push,
    Pull,
    Up,
    Down,
    Pan,
    Still,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GradeKind {
    Neutral,
    VividPop,
    WarmFilm,
    CinematicTealOrange,
    CleanDaylight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    Vignette,
    Grain,
    LightLeak,
    DateStamp,
    Letterbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Serif,
    Cute,
    Pop,
    Brush,
    Hand,
    Bubble,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextColor {
    White,
    Yellow,
    Coral,
    Mint,
    Sky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DecoKind {
    None,
    Sparkle,
    Heart,
    Wave,
    Sun,
    Moon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    Intro,
    Verse,
    Day,
    Build,
    Quick,
    Hero,
    Tri,
    Climax,
    City,
    Calm,
    Again,
    Rewind,
    Ending,
}

/// Normalized bounding box `[ymin, xmin, ymax, xmax]` in `0..=1000` coordinates
/// (matching the vision schema in `ref/see.py`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NormBox(pub [f32; 4]);

impl NormBox {
    pub fn new(ymin: f32, xmin: f32, ymax: f32, xmax: f32) -> Self {
        Self([ymin, xmin, ymax, xmax])
    }

    pub fn ymin(self) -> f32 {
        self.0[0]
    }
    pub fn xmin(self) -> f32 {
        self.0[1]
    }
    pub fn ymax(self) -> f32 {
        self.0[2]
    }
    pub fn xmax(self) -> f32 {
        self.0[3]
    }

    pub fn is_valid(self) -> bool {
        let [y0, x0, y1, x1] = self.0;
        self.0
            .iter()
            .all(|v| v.is_finite() && (0.0..=1000.0).contains(v))
            && y1 > y0 + 1.0
            && x1 > x0 + 1.0
    }

    pub fn sanitized(self) -> Option<Self> {
        if !self.0.iter().all(|v| v.is_finite()) {
            return None;
        }
        let y0 = self.0[0].clamp(0.0, 1000.0);
        let x0 = self.0[1].clamp(0.0, 1000.0);
        let y1 = self.0[2].clamp(0.0, 1000.0);
        let x1 = self.0[3].clamp(0.0, 1000.0);
        if y1 > y0 + 2.0 && x1 > x0 + 2.0 {
            Some(Self([y0, x0, y1, x1]))
        } else {
            None
        }
    }

    pub fn center_norm(self) -> (f32, f32) {
        (
            (self.xmin() + self.xmax()) * 0.5 / 1000.0,
            (self.ymin() + self.ymax()) * 0.5 / 1000.0,
        )
    }
}

/// Semantic subject category returned by AI vision (`see`) so cropping strictly preserves
/// people and intact text while allowing normal crops on large architecture/landscape boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    Person,
    Text,
    Architecture,
    Landscape,
    Object,
}

impl SubjectKind {
    /// Only `Person` and `Text` require strict full-box protection (never clipped / auto-frame).
    pub fn is_strict(self) -> bool {
        matches!(self, Self::Person | Self::Text)
    }

    pub fn from_loose_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "person" | "people" | "portrait" | "human" | "人物" | "人像" | "人" => {
                Some(Self::Person)
            }
            "text" | "sign" | "poster" | "文字" | "招牌" | "海报" => Some(Self::Text),
            "architecture" | "building" | "street" | "建筑" | "街景" => {
                Some(Self::Architecture)
            }
            "landscape" | "scenery" | "nature" | "sky" | "sea" | "风景" | "自然" => {
                Some(Self::Landscape)
            }
            "object" | "food" | "item" | "animal" | "pet" | "物品" | "食物" | "静物" => {
                Some(Self::Object)
            }
            _ => None,
        }
    }
}

/// Optional semantic boxes for smart cropping & caption avoidance.
/// Backward-compatible with Stage 1 payloads (`subject`, `text`, `empty`); Stage 2 extends
/// with `subject_type` and `what`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PhotoBoxes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<NormBox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_type: Option<SubjectKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<NormBox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<NormBox>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateSection {
    pub name: SectionKind,
    pub beats: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateShot {
    pub section: SectionKind,
    pub layout: LayoutKind,
    pub photos: usize,
    pub beats: f64,
    pub transition: TransitionKind,
    pub motion: MotionKind,
    #[serde(default)]
    pub beat_pulse: bool,
    /// Intentional rewind flashback shot (reuses earlier selected photos by design;
    /// does not count as pool-shortage photo reuse).
    #[serde(default)]
    pub rewind: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    #[serde(default)]
    pub caption: bool,
}

fn default_stagger_speed() -> f32 {
    1.0
}

fn default_max_width() -> f32 {
    930.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptionSlotSpec {
    pub id: String,
    pub start_beat: f64,
    pub end_beat: f64,
    pub max_chars: usize,
    pub default_text: String,
    pub style: TextStyle,
    pub color: TextColor,
    #[serde(default = "default_deco_none")]
    pub deco: DecoKind,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub font_size: f32,
    #[serde(default)]
    pub tilt_deg: f32,
    #[serde(default = "default_max_width")]
    pub max_width: f32,
    #[serde(default = "default_stagger_speed")]
    pub stagger_speed: f32,
    #[serde(default)]
    pub is_side_note: bool,
}

fn default_deco_none() -> DecoKind {
    DecoKind::None
}

fn default_schema_version() -> u32 {
    FILM_SCHEMA_VERSION
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmTemplate {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub bpm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music_prompt: Option<String>,
    pub grade: GradeKind,
    #[serde(default)]
    pub overlay: Vec<OverlayKind>,
    pub text_styles: Vec<TextStyle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<TemplateSection>,
    pub shots: Vec<TemplateShot>,
    #[serde(default)]
    pub caption_slots: Vec<CaptionSlotSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// True when this template was generated via AI template design (`POST /api/films/templates/design`),
    /// persisted across save / reuse / rerender so provenance stays `ai`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ai_designed: bool,
}

impl FilmTemplate {
    pub fn total_beats(&self) -> f64 {
        self.shots.iter().map(|s| s.beats).sum()
    }

    /// Number of unique non-rewind photo slots required by this template.
    pub fn unique_photo_slots(&self) -> usize {
        self.shots
            .iter()
            .filter(|s| !s.rewind)
            .map(|s| s.photos)
            .sum()
    }

    /// Nominal duration at the template's own BPM.
    pub fn nominal_duration_secs(&self) -> f64 {
        self.total_beats() * 60.0 / self.bpm
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MusicSection {
    pub name: String,
    pub start_secs: f64,
    pub end_secs: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MusicTrack {
    pub id: String,
    pub title: String,
    pub description: String,
    pub bpm: f64,
    pub duration_secs: f64,
    /// True for synthesized Stage 1 test audio tracks; false for official/composed tracks.
    pub is_test: bool,
    /// Suggested template ID (`fast_beat` | `daily_film` | `travel_epic` | custom).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_template: Option<String>,
    /// Human-readable origin label (e.g. `AI 生成（Google lyria-4）`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// True when generated by an AI music model (used for provenance badge).
    #[serde(default)]
    pub is_ai_generated: bool,
    /// True when C2PA Content Credentials were detected in the raw source audio file.
    #[serde(default)]
    pub has_c2pa: bool,
    /// True when the audio carries an imperceptible SynthID watermark.
    #[serde(default)]
    pub synthid_watermarked: bool,
    /// Strictly increasing beat timestamps (seconds) from beat 0 onward.
    pub beats: Vec<f64>,
    pub sections: Vec<MusicSection>,
}

impl MusicTrack {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("音乐 ID 不能为空".into());
        }
        if !self.bpm.is_finite() || !(40.0..=220.0).contains(&self.bpm) {
            return Err(format!("音乐 BPM 超出允许范围 (40..220): {}", self.bpm));
        }
        if !self.duration_secs.is_finite() || self.duration_secs < 10.0 {
            return Err(format!("音乐时长无效: {}s", self.duration_secs));
        }
        if self.beats.len() < 4 {
            return Err("音乐节拍表至少需要 4 个节拍点".into());
        }
        for (idx, w) in self.beats.windows(2).enumerate() {
            if !w[0].is_finite() || !w[1].is_finite() || w[0] < 0.0 || w[1] <= w[0] {
                return Err(format!(
                    "音乐节拍表第 {idx} 项未严格递增 ({} -> {})",
                    w[0], w[1]
                ));
            }
        }
        Ok(())
    }

    /// Maps a fractional beat index onto the track's beat timeline using piecewise linear
    /// interpolation so tracks with variable tempo or non-zero downbeat offset stay aligned.
    pub fn time_at_beat(&self, beat: f64) -> f64 {
        if self.beats.is_empty() {
            return (beat * 60.0 / self.bpm.max(1.0)).max(0.0);
        }
        if beat <= 0.0 {
            return self.beats[0];
        }
        let max_idx = self.beats.len() - 1;
        let idx = beat.floor() as usize;
        let frac = beat - beat.floor();
        if idx < max_idx {
            let t0 = self.beats[idx];
            let t1 = self.beats[idx + 1];
            t0 + (t1 - t0) * frac
        } else {
            let last_step = if self.beats.len() >= 2 {
                self.beats[max_idx] - self.beats[max_idx - 1]
            } else {
                60.0 / self.bpm.max(1.0)
            };
            self.beats[max_idx] + (beat - max_idx as f64) * last_step
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TemplateValidationSummary {
    pub valid: bool,
    pub total_beats: f64,
    pub unique_photo_slots: usize,
    pub estimated_duration_secs: f64,
    pub errors: Vec<String>,
}

/// Strictly validates a parsed template against all structural, building-block,
/// photo-count, and duration constraints.
pub fn validate_template(
    tpl: &FilmTemplate,
    music: Option<&MusicTrack>,
) -> TemplateValidationSummary {
    let mut errors = Vec::new();
    if tpl.schema_version != FILM_SCHEMA_VERSION {
        errors.push(format!(
            "不支持的模板版本号 {}，当前仅支持 schema_version = {}",
            tpl.schema_version, FILM_SCHEMA_VERSION
        ));
    }
    if tpl.id.trim().is_empty() || tpl.id.len() > 64 {
        errors.push("模板 id 长度必须为 1–64 字符".into());
    }
    if tpl.name.trim().is_empty() || tpl.name.chars().count() > 64 {
        errors.push("模板名称不能为空且不超过 64 字".into());
    }
    if !tpl.bpm.is_finite() || !(50.0..=180.0).contains(&tpl.bpm) {
        errors.push(format!("模板 bpm 必须在 50–180 之间，当前为 {}", tpl.bpm));
    }
    if tpl.text_styles.is_empty() {
        errors.push("模板 text_styles 至少需要声明 1 种花字风格".into());
    }
    if tpl.shots.is_empty() {
        errors.push("模板 shots 不能为空".into());
    }
    if tpl.shots.len() > 80 {
        errors.push(format!("模板镜头数过多（{} > 80）", tpl.shots.len()));
    }

    let mut total_beats = 0.0f64;
    let mut unique_photo_slots = 0usize;
    let mut rewind_seen_before_base = false;

    for (idx, shot) in tpl.shots.iter().enumerate() {
        let want_photos = shot.layout.required_photos();
        if shot.photos != want_photos {
            errors.push(format!(
                "shots[{idx}] 布局 {:?} 需要 {} 张照片，但声明了 {} 张",
                shot.layout, want_photos, shot.photos
            ));
        }
        if !shot.beats.is_finite() || !(0.25..=16.0).contains(&shot.beats) {
            errors.push(format!(
                "shots[{idx}] 拍数必须在 0.25–16.0 之间，当前为 {}",
                shot.beats
            ));
        } else {
            total_beats += shot.beats;
        }
        if idx == 0 && (shot.transition.is_whip() || shot.transition == TransitionKind::Fade) {
            errors.push(format!(
                "shots[0] 是首个镜头，不能使用依赖前一镜头的转场 {:?}",
                shot.transition
            ));
        }
        if shot.rewind {
            if unique_photo_slots == 0 {
                rewind_seen_before_base = true;
            }
            if shot.layout != LayoutKind::Single {
                errors.push(format!("shots[{idx}] 倒带镜头仅支持 single 布局"));
            }
        } else {
            unique_photo_slots += shot.photos;
        }
    }

    if rewind_seen_before_base {
        errors.push("倒带镜头不能出现在首个普通镜头之前".into());
    }
    if !(6..=40).contains(&unique_photo_slots) {
        errors.push(format!(
            "模板非倒带照片槽位总数必须在 6–40 之间，当前为 {unique_photo_slots}"
        ));
    }

    // Validate declared section beat sums when present.
    if !tpl.sections.is_empty() {
        let sec_sum: f64 = tpl.sections.iter().map(|s| s.beats).sum();
        if (sec_sum - total_beats).abs() > 1e-3 {
            errors.push(format!(
                "sections 总拍数（{sec_sum:.2}）与 shots 总拍数（{total_beats:.2}）不一致"
            ));
        }
        for (i, sec) in tpl.sections.iter().enumerate() {
            if !sec.beats.is_finite() || sec.beats <= 0.0 {
                errors.push(format!("sections[{i}] 拍数必须为正数"));
            }
        }
    }

    let estimated_duration_secs = if let Some(track) = music {
        if let Err(e) = track.validate() {
            errors.push(e);
        }
        let start = track.time_at_beat(0.0);
        let end = track.time_at_beat(total_beats);
        (end - start).max(0.0)
    } else if tpl.bpm.is_finite() && tpl.bpm > 0.0 {
        total_beats * 60.0 / tpl.bpm
    } else {
        0.0
    };

    if !(MIN_DURATION_SECS..=MAX_DURATION_SECS).contains(&estimated_duration_secs) {
        errors.push(format!(
            "模板总时长为 {estimated_duration_secs:.2}s，不在允许范围 {MIN_DURATION_SECS:.0}–{MAX_DURATION_SECS:.0}s 内"
        ));
    }

    // Validate caption slots.
    if tpl.caption_slots.len() > MAX_CAPTION_SLOTS {
        errors.push(format!(
            "caption_slots 数量过多（{} > {}）",
            tpl.caption_slots.len(),
            MAX_CAPTION_SLOTS
        ));
    }
    let mut slot_ids = HashSet::new();
    for (idx, slot) in tpl.caption_slots.iter().enumerate() {
        if slot.id.trim().is_empty() || slot.id.len() > 32 {
            errors.push(format!("caption_slots[{idx}] id 长度必须为 1–32 字符"));
        } else if !slot_ids.insert(slot.id.clone()) {
            errors.push(format!("caption_slots 存在重复 id: {}", slot.id));
        }
        if !slot.start_beat.is_finite()
            || !slot.end_beat.is_finite()
            || slot.start_beat < 0.0
            || slot.end_beat <= slot.start_beat
            || slot.end_beat > total_beats + 0.01
        {
            errors.push(format!(
                "caption_slots[{}] ({}) 节拍区间 [{}, {}] 超出模板总拍数 {}",
                idx, slot.id, slot.start_beat, slot.end_beat, total_beats
            ));
        }
        if slot.max_chars == 0 || slot.max_chars > MAX_CAPTION_CHARS {
            errors.push(format!(
                "caption_slots[{}] ({}) max_chars 必须在 1–{} 之间",
                idx, slot.id, MAX_CAPTION_CHARS
            ));
        }
        if slot.default_text != "{DATE}" {
            let dlen = slot.default_text.chars().count();
            let eff_max = slot.max_chars.min(MAX_CAPTION_CHARS);
            if dlen > eff_max {
                errors.push(format!(
                    "caption_slots[{}] ({}) 默认文案长度为 {} 字，超过上限 {} 字",
                    idx, slot.id, dlen, eff_max
                ));
            }
            if slot.default_text.chars().any(|c| c.is_control()) {
                errors.push(format!(
                    "caption_slots[{}] ({}) 默认文案不能包含控制字符或换行",
                    idx, slot.id
                ));
            }
        }
        if !slot.font_size.is_finite() || !(24.0..=400.0).contains(&slot.font_size) {
            errors.push(format!(
                "caption_slots[{}] ({}) font_size 必须在 24–400 之间",
                idx, slot.id
            ));
        }
        if !slot.anchor_x.is_finite()
            || !slot.anchor_y.is_finite()
            || !(0.0..=FILM_WIDTH as f32).contains(&slot.anchor_x)
            || !(0.0..=FILM_HEIGHT as f32).contains(&slot.anchor_y)
        {
            errors.push(format!(
                "caption_slots[{}] ({}) 锚点 ({}, {}) 超出画幅",
                idx, slot.id, slot.anchor_x, slot.anchor_y
            ));
        }
        if !slot.max_width.is_finite() || !(120.0..=1040.0).contains(&slot.max_width) {
            errors.push(format!(
                "caption_slots[{}] ({}) max_width 必须在 120–1040 之间",
                idx, slot.id
            ));
        }
    }

    TemplateValidationSummary {
        valid: errors.is_empty(),
        total_beats,
        unique_photo_slots,
        estimated_duration_secs,
        errors,
    }
}

/// Deserializes untrusted JSON into a `FilmTemplate` (rejecting unknown fields / unknown
/// enum variants with a readable error) and runs full structural validation.
pub fn parse_and_validate_template(
    raw: &serde_json::Value,
    music: Option<&MusicTrack>,
) -> Result<(FilmTemplate, TemplateValidationSummary), Vec<String>> {
    let tpl: FilmTemplate = serde_json::from_value(raw.clone())
        .map_err(|e| vec![format!("模板格式或积木名称不合法: {e}")])?;
    let summary = validate_template(&tpl, music);
    if summary.valid {
        Ok((tpl, summary))
    } else {
        Err(summary.errors)
    }
}

// =========================================================================
// Persisted Film Plan (saved per job for deterministic editing & re-render)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanPhoto {
    /// Real normalized VFS path (`/<mount>/...`).
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<i64>,
    pub width: u32,
    pub height: u32,
    pub quality_score: f32,
    #[serde(default)]
    pub boxes: PhotoBoxes,
    #[serde(default)]
    pub force_frame: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanShot {
    pub index: usize,
    pub section: SectionKind,
    pub layout: LayoutKind,
    /// Indices into `FilmPlan::photos`.
    pub photo_indices: Vec<usize>,
    pub start_beat: f64,
    pub end_beat: f64,
    pub start_secs: f64,
    pub end_secs: f64,
    pub start_frame: u32,
    pub end_frame: u32,
    pub transition: TransitionKind,
    pub motion: MotionKind,
    pub beat_pulse: bool,
    pub rewind: bool,
    /// Effective framed rendering (true when layout == Frame OR auto-switched for intact text_box).
    pub framed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanCaption {
    pub id: String,
    pub text: String,
    pub style: TextStyle,
    pub color: TextColor,
    pub deco: DecoKind,
    pub start_beat: f64,
    pub end_beat: f64,
    pub start_secs: f64,
    pub end_secs: f64,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub font_size: f32,
    pub tilt_deg: f32,
    pub max_width: f32,
    pub stagger_speed: f32,
    pub is_side_note: bool,
}

/// Records non-adjacent photo reuse triggered only when `20 <= valid_photos < template.unique_photo_slots()`.
/// Intentional `rewind` shots are never listed here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ReusedPhotoNote {
    pub photo_path: String,
    pub shot_index: usize,
    pub reason: String,
}

/// Rerender mode for `POST /api/films/{id}/rerender` ("换一版").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RerenderMode {
    /// Default Stage 1 behavior: apply explicit caption/photo/music/template/seed patches.
    #[default]
    Patch,
    /// Keep selected photos, template, and music; regenerate captions & fancy styles only.
    CopyOnly,
    /// Keep template and captions (when compatible); re-pick photos & optionally rotate music.
    SelectionOnly,
    /// Re-run full selection, vision, copywriting, and optionally rotate library music.
    All,
}

/// Per-stage AI provenance recorded on a film job for UI badges & auditability.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiStageSource {
    #[default]
    RuleOnly,
    Ai,
    PartialFallback,
    RuleFallback,
    Manual,
    Builtin,
    Custom,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MusicProvenance {
    /// `library_ai` | `composed_ai` | `library` | `test_synth`
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub is_ai_generated: bool,
    #[serde(default)]
    pub synthid_watermarked: bool,
    /// Whether the original audio asset contained C2PA Content Credentials.
    #[serde(default)]
    pub c2pa_in_source: bool,
    /// Mixing/loudnorm + AAC re-encoding into MP4 invalidates/strips source ID3/C2PA; reported honestly.
    #[serde(default)]
    pub c2pa_preserved_in_mp4: bool,
}

/// Structured AI provenance & fallback metadata persisted in `FilmPlan::ai_meta`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct FilmAiMeta {
    pub used_ai: bool,
    pub director: AiStageSource,
    pub vision: AiStageSource,
    pub copy: AiStageSource,
    pub template: AiStageSource,
    pub music: MusicProvenance,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models_used: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ai_components: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    #[serde(default)]
    pub total_estimated_cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct FilmPlan {
    pub schema_version: u32,
    pub seed: u64,
    pub template_id: String,
    pub template: FilmTemplate,
    pub music_id: String,
    pub music_bpm: f64,
    pub music_is_test: bool,
    /// Audio timestamp (seconds) corresponding to beat 0 (`track.beats[0]`).
    #[serde(default)]
    pub music_beat0_secs: f64,
    pub total_frames: u32,
    pub duration_secs: f64,
    pub date_label: String,
    pub photos: Vec<PlanPhoto>,
    /// Original candidate pool saved so rerender with a new template or seed can re-pick cleanly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_paths: Vec<String>,
    /// Semantic boxes for ALL candidate photos (including those not chosen in this render),
    /// preserved so rerendering with a new template or seed retains boxes on newly picked photos.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub candidate_boxes: HashMap<String, PhotoBoxes>,
    /// Whether this job was created with `explicit_order = true` (preserved on template/seed rerender).
    #[serde(default)]
    pub explicit_order: bool,
    pub shots: Vec<PlanShot>,
    pub captions: Vec<PlanCaption>,
    #[serde(default)]
    pub reused_photos: Vec<ReusedPhotoNote>,
    #[serde(default)]
    pub skipped_corrupt_photos: Vec<String>,
    /// Reserved for Stage 2 AI provenance metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_meta: Option<serde_json::Value>,
}
