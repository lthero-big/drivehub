//! Three built-in templates (`fast_beat`, `daily_film`, `travel_epic`) with distinctly
//! different rhythms, transitions, grading, overlays, and fancy text styles, plus
//! SQLite persistence for user-saved custom templates.
use crate::auth::now;
use crate::error::ApiResult;
use crate::film::schema::*;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use utoipa::ToSchema;

pub const TEMPLATE_FAST_BEAT: &str = "fast_beat";
pub const TEMPLATE_DAILY_FILM: &str = "daily_film";
pub const TEMPLATE_TRAVEL_EPIC: &str = "travel_epic";

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TemplateListItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub builtin: bool,
    pub bpm: f64,
    pub total_beats: f64,
    pub unique_photo_slots: usize,
    pub estimated_duration_secs: f64,
    pub grade: GradeKind,
    pub overlay: Vec<OverlayKind>,
    pub text_styles: Vec<TextStyle>,
    pub definition: FilmTemplate,
}

#[allow(clippy::too_many_arguments)]
fn shot(
    section: SectionKind,
    layout: LayoutKind,
    beats: f64,
    transition: TransitionKind,
    motion: MotionKind,
    beat_pulse: bool,
    rewind: bool,
    caption: bool,
) -> TemplateShot {
    TemplateShot {
        section,
        layout,
        photos: layout.required_photos(),
        beats,
        transition,
        motion,
        beat_pulse,
        rewind,
        pick: None,
        caption,
    }
}

#[allow(clippy::too_many_arguments)]
fn cap(
    id: &str,
    start_beat: f64,
    end_beat: f64,
    max_chars: usize,
    default_text: &str,
    style: TextStyle,
    color: TextColor,
    deco: DecoKind,
    anchor_x: f32,
    anchor_y: f32,
    font_size: f32,
    tilt_deg: f32,
    max_width: f32,
    stagger_speed: f32,
    is_side_note: bool,
) -> CaptionSlotSpec {
    CaptionSlotSpec {
        id: id.into(),
        start_beat,
        end_beat,
        max_chars,
        default_text: default_text.into(),
        style,
        color,
        deco,
        anchor_x,
        anchor_y,
        font_size,
        tilt_deg,
        max_width,
        stagger_speed,
        is_side_note,
    }
}

/// 1. 快节奏卡点 — follows `ref/render3.py` & `ref/script2-medium.json` structure:
///    120 BPM, 62 beats = 31.0s, 27 unique photo slots + 8 intentional rewind shots.
pub fn fast_beat_template() -> FilmTemplate {
    use LayoutKind::*;
    use MotionKind::*;
    use SectionKind::*;
    use TextColor::*;
    use TextStyle::*;
    use TransitionKind::*;

    let mut shots = vec![
        // open: 4 beats (0..4)
        shot(Intro, Single, 4.0, None, Push, false, false, true),
    ];

    // day: 8 x 2 beats (4..20)
    let day_tr = [Fade, Punch, Punch, WhipL, Punch, Punch, WhipR, Punch];
    let day_mo = [Pull, Up, Down, Pan, Push, Pull, Up, Down];
    for (tr, mo) in day_tr.into_iter().zip(day_mo) {
        shots.push(shot(Day, Single, 2.0, tr, mo, false, false, false));
    }

    // quick: 4 x 1 beat (20..24)
    let quick_tr = [Punch, WhipU, Punch, Zoom];
    let quick_mo = [Push, Pull, Push, Up];
    for (tr, mo) in quick_tr.into_iter().zip(quick_mo) {
        shots.push(shot(Quick, Single, 1.0, tr, mo, false, false, true));
    }

    // hero: 4 beats (24..28)
    shots.push(shot(Hero, Single, 4.0, Flash, Push, true, false, true));
    // tri: 4 beats (28..32)
    shots.push(shot(Tri, Stack3, 4.0, WhipU, Still, false, false, true));

    // city: 4 x 2 beats (32..40)
    let city_tr = [Flash, Glitch, Spin, Punch];
    let city_mo = [Push, Pan, Pull, Up];
    for (tr, mo) in city_tr.into_iter().zip(city_mo) {
        shots.push(shot(City, Single, 2.0, tr, mo, true, false, false));
    }

    // calm: 2 + 2 + 4 beats (40..48)
    shots.push(shot(Calm, Single, 2.0, Fade, Down, false, false, false));
    shots.push(shot(Calm, Single, 2.0, Punch, Still, false, false, false));
    shots.push(shot(Calm, Single, 4.0, Fade, Push, false, false, true));

    // again: 2 x 2 beats (48..52)
    shots.push(shot(Again, Single, 2.0, Punch, Push, true, false, false));
    shots.push(shot(Again, Single, 2.0, Punch, Pull, true, false, false));

    // rewind: 8 x 0.5 beats (52..56) — intentional rewind flashback
    for k in 0..8 {
        let mo = if k % 2 == 0 { Push } else { Pull };
        shots.push(shot(Rewind, Single, 0.5, Punch, mo, false, true, false));
    }

    // final: 6 beats (56..62)
    shots.push(shot(Ending, Single, 6.0, Flash, Pull, false, false, true));

    // Captions matching `ref/render3.py` timings (converted from seconds @120BPM to beats = secs * 2).
    let caption_slots = vec![
        cap(
            "title",
            0.6,
            3.88,
            8,
            "一路好风景",
            Brush,
            White,
            DecoKind::Sun,
            540.0,
            330.0,
            172.0,
            3.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "date",
            1.2,
            3.88,
            16,
            "{DATE}",
            Cute,
            White,
            DecoKind::None,
            540.0,
            520.0,
            54.0,
            0.0,
            860.0,
            0.3,
            false,
        ),
        cap(
            "l1",
            4.16,
            7.88,
            10,
            "出门吹吹风",
            Cute,
            Yellow,
            DecoKind::None,
            540.0,
            1530.0,
            96.0,
            3.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "l2",
            8.16,
            11.88,
            10,
            "边走边按快门",
            Hand,
            White,
            DecoKind::None,
            540.0,
            1540.0,
            96.0,
            -3.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "l3",
            12.16,
            15.88,
            10,
            "每一格都算数",
            Serif,
            Mint,
            DecoKind::Wave,
            540.0,
            1545.0,
            92.0,
            0.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "l4",
            16.16,
            19.88,
            10,
            "节奏快起来了",
            Cute,
            Sky,
            DecoKind::None,
            540.0,
            1530.0,
            96.0,
            -3.0,
            930.0,
            1.0,
            false,
        ),
        // 4 beat-synced burst words
        cap(
            "q0",
            20.0,
            21.0,
            3,
            "定格",
            Pop,
            Yellow,
            DecoKind::None,
            540.0,
            1000.0,
            310.0,
            -6.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "q1",
            21.0,
            22.0,
            3,
            "切换",
            Pop,
            Yellow,
            DecoKind::None,
            540.0,
            1000.0,
            310.0,
            5.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "q2",
            22.0,
            23.0,
            3,
            "加速",
            Pop,
            Yellow,
            DecoKind::None,
            540.0,
            1000.0,
            310.0,
            -4.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "q3",
            23.0,
            24.0,
            3,
            "开场",
            Pop,
            Yellow,
            DecoKind::None,
            540.0,
            1000.0,
            310.0,
            6.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "hero",
            24.2,
            27.88,
            10,
            "高光时刻登场",
            Brush,
            Coral,
            DecoKind::None,
            540.0,
            1500.0,
            120.0,
            4.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "tri",
            28.2,
            31.88,
            10,
            "三格拼出好心情",
            Pop,
            Sky,
            DecoKind::Sparkle,
            540.0,
            1262.0,
            98.0,
            0.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "c1",
            32.16,
            35.88,
            10,
            "灯亮起来的瞬间",
            Cute,
            Yellow,
            DecoKind::None,
            540.0,
            1545.0,
            96.0,
            3.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "c2",
            36.16,
            39.88,
            10,
            "这一幕不想错过",
            Bubble,
            White,
            DecoKind::Moon,
            540.0,
            1500.0,
            90.0,
            -2.0,
            900.0,
            1.0,
            false,
        ),
        cap(
            "s1",
            40.3,
            43.88,
            10,
            "慢下来看看周围",
            Hand,
            White,
            DecoKind::None,
            540.0,
            1545.0,
            92.0,
            0.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "s2",
            44.4,
            47.88,
            12,
            "最喜欢这样松弛的片刻",
            Serif,
            Yellow,
            DecoKind::Heart,
            540.0,
            1560.0,
            88.0,
            0.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "a1",
            48.16,
            51.88,
            10,
            "鼓点回来继续走",
            Pop,
            Coral,
            DecoKind::Wave,
            540.0,
            1530.0,
            96.0,
            -3.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "re",
            52.1,
            55.88,
            10,
            "快速倒带回看",
            Cute,
            Sky,
            DecoKind::None,
            540.0,
            1000.0,
            116.0,
            4.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "end",
            56.6,
            61.9,
            10,
            "下次再一起出发",
            Brush,
            White,
            DecoKind::Wave,
            540.0,
            800.0,
            132.0,
            2.0,
            930.0,
            1.0,
            false,
        ),
        cap(
            "ps",
            58.4,
            61.9,
            14,
            "今天的照片都很值",
            Bubble,
            Mint,
            DecoKind::None,
            540.0,
            1050.0,
            72.0,
            -2.0,
            860.0,
            1.0,
            false,
        ),
        // 4 playful side notes
        cap(
            "n1",
            8.2,
            9.94,
            8,
            "抓拍刚刚好",
            Cute,
            White,
            DecoKind::None,
            330.0,
            420.0,
            76.0,
            7.0,
            640.0,
            0.3,
            true,
        ),
        cap(
            "n2",
            14.2,
            15.94,
            8,
            "这个角度很赞",
            Hand,
            Yellow,
            DecoKind::Sun,
            380.0,
            400.0,
            76.0,
            -5.0,
            640.0,
            0.3,
            true,
        ),
        cap(
            "n3",
            34.2,
            35.94,
            8,
            "颜色真好看",
            Cute,
            Coral,
            DecoKind::Sparkle,
            680.0,
            400.0,
            76.0,
            6.0,
            640.0,
            0.3,
            true,
        ),
        cap(
            "n4",
            42.2,
            43.94,
            8,
            "留一张纪念",
            Serif,
            Yellow,
            DecoKind::None,
            380.0,
            430.0,
            76.0,
            -5.0,
            640.0,
            0.3,
            true,
        ),
    ];

    FilmTemplate {
        schema_version: FILM_SCHEMA_VERSION,
        id: TEMPLATE_FAST_BEAT.into(),
        name: "快节奏卡点".into(),
        description: "120 BPM 强鼓点卡点剪辑，涵盖快切大字、三格拼图、动态模糊、故障/旋转转场与倒带闪回。".into(),
        bpm: 120.0,
        music_prompt: Some("Upbeat modern pop-electronic travel track, 120 BPM, punchy kick and crisp snare, clear build-up at 10s, drop at 12s, calm bridge at 20s, energetic return at 24s, warm outro at 28-31s.".into()),
        grade: GradeKind::VividPop,
        overlay: vec![OverlayKind::Vignette, OverlayKind::LightLeak, OverlayKind::Grain],
        text_styles: vec![Serif, Cute, Pop, Brush, Hand, Bubble],
        sections: vec![
            TemplateSection { name: Intro, beats: 4.0 },
            TemplateSection { name: Day, beats: 16.0 },
            TemplateSection { name: Quick, beats: 4.0 },
            TemplateSection { name: Hero, beats: 4.0 },
            TemplateSection { name: Tri, beats: 4.0 },
            TemplateSection { name: City, beats: 8.0 },
            TemplateSection { name: Calm, beats: 8.0 },
            TemplateSection { name: Again, beats: 4.0 },
            TemplateSection { name: Rewind, beats: 4.0 },
            TemplateSection { name: Ending, beats: 6.0 },
        ],
        shots,
        caption_slots,
        why: Some("严格沿用已确认原型的 120 BPM 62 拍（31.0 秒）卡点结构，包含 27 个主镜头槽位与 8 格倒带闪回。".into()),
        ai_designed: false,
    }
}

/// 2. 日常胶片 — follows `ref/template.json`:
///    75 BPM, 39 beats = 31.2s, 16 photos, warm analog look, fade + 1 shutter flash, serif + hand + bubble.
pub fn daily_film_template() -> FilmTemplate {
    use LayoutKind::*;
    use MotionKind::*;
    use SectionKind::*;
    use TextColor::*;
    use TextStyle::*;
    use TransitionKind::*;

    let shots = vec![
        shot(Intro, Frame, 4.0, None, Still, false, false, true),
        shot(Intro, Single, 3.5, Fade, Push, false, false, false),
        shot(Verse, Duo, 4.5, Fade, Up, false, false, false),
        shot(Verse, Single, 3.5, Fade, Pan, false, false, true),
        shot(Verse, Stack3, 4.5, Fade, Down, false, false, false),
        shot(Hero, Frame, 4.0, Flash, Push, false, false, true),
        shot(Hero, Duo, 4.0, Fade, Pull, false, false, false),
        shot(Calm, Single, 3.5, Fade, Still, false, false, false),
        shot(Calm, Stack3, 4.0, Fade, Pan, false, false, false),
        shot(Ending, Frame, 3.5, Fade, Pull, false, false, true),
    ];

    let caption_slots = vec![
        cap(
            "title",
            0.4,
            3.8,
            10,
            "慢下来的这一天",
            Serif,
            White,
            DecoKind::Sun,
            540.0,
            260.0,
            128.0,
            0.0,
            900.0,
            1.0,
            false,
        ),
        cap(
            "date",
            0.9,
            3.8,
            16,
            "{DATE}",
            Hand,
            Yellow,
            DecoKind::None,
            540.0,
            400.0,
            56.0,
            -1.0,
            820.0,
            0.4,
            false,
        ),
        cap(
            "v1",
            12.3,
            15.3,
            12,
            "随手记下身边的细节",
            Hand,
            White,
            DecoKind::None,
            540.0,
            1560.0,
            86.0,
            -2.0,
            900.0,
            1.0,
            false,
        ),
        cap(
            "hero",
            20.3,
            23.8,
            10,
            "这一格最像胶片",
            Serif,
            Yellow,
            DecoKind::Sparkle,
            540.0,
            1640.0,
            96.0,
            0.0,
            900.0,
            1.0,
            false,
        ),
        cap(
            "note",
            28.3,
            31.2,
            10,
            "放慢一点也挺好",
            Bubble,
            White,
            DecoKind::Heart,
            400.0,
            420.0,
            72.0,
            -2.0,
            680.0,
            0.5,
            true,
        ),
        cap(
            "end",
            35.8,
            38.9,
            12,
            "把平凡的一天存进相册",
            Hand,
            White,
            DecoKind::Moon,
            540.0,
            1630.0,
            92.0,
            1.0,
            900.0,
            1.0,
            false,
        ),
    ];

    FilmTemplate {
        schema_version: FILM_SCHEMA_VERSION,
        id: TEMPLATE_DAILY_FILM.into(),
        name: "日常胶片".into(),
        description: "75 BPM 舒缓复古胶片节奏，以相框、上下拼图、三格拼图、暖色颗粒、漏光与日期戳串联日常片段。".into(),
        bpm: 75.0,
        music_prompt: Some("Warm lo-fi analog film soundtrack, 75 BPM, relaxed and nostalgic mood, soft Rhodes electric piano chords, gentle acoustic guitar fingerpicking, subtle vinyl crackle and tape hiss.".into()),
        grade: GradeKind::WarmFilm,
        overlay: vec![OverlayKind::Vignette, OverlayKind::Grain, OverlayKind::LightLeak, OverlayKind::DateStamp],
        text_styles: vec![Serif, Hand, Bubble],
        sections: vec![
            TemplateSection { name: Intro, beats: 7.5 },
            TemplateSection { name: Verse, beats: 12.5 },
            TemplateSection { name: Hero, beats: 8.0 },
            TemplateSection { name: Calm, beats: 7.5 },
            TemplateSection { name: Ending, beats: 3.5 },
        ],
        shots,
        caption_slots,
        why: Some("75 BPM 慢节奏 39 拍（31.2 秒）、16 张照片，淡入淡出与轻缓运镜营造呼吸感十足的胶片叙事。".into()),
        ai_designed: false,
    }
}

/// 3. 旅行大片 — 96 BPM, 48 beats = 30.0s, 19 photos, sweeping cinematic pacing,
///    teal-orange grading, letterbox accent, brush + serif + pop titles.
pub fn travel_epic_template() -> FilmTemplate {
    use LayoutKind::*;
    use MotionKind::*;
    use SectionKind::*;
    use TextColor::*;
    use TextStyle::*;
    use TransitionKind::*;

    let shots = vec![
        // intro: 6 beats (0..6)
        shot(Intro, Single, 6.0, None, Push, false, false, true),
        // verse / journey: 4 + 3 + 3 + 4 = 14 beats (6..20), 6 photos
        shot(Verse, Single, 4.0, Fade, Pan, false, false, true),
        shot(Verse, Duo, 3.0, WhipR, Up, false, false, false),
        shot(Verse, Single, 3.0, Zoom, Pull, false, false, false),
        shot(Verse, Frame, 4.0, Fade, Push, false, false, true),
        // hero: 4 + 4 = 8 beats (20..28), 4 photos
        shot(Hero, Single, 4.0, Flash, Push, true, false, true),
        shot(Hero, Stack3, 4.0, WhipU, Still, false, false, true),
        // climax: 3 + 3 + 4 = 10 beats (28..38), 5 photos
        shot(Climax, Single, 3.0, WhipL, Pan, true, false, false),
        shot(Climax, Duo, 3.0, Zoom, Down, true, false, true),
        shot(Climax, Single, 4.0, Punch, Pull, true, false, false),
        // calm + ending: 4 + 6 = 10 beats (38..48), 3 photos (duo + single)
        shot(Calm, Duo, 4.0, Fade, Push, false, false, true),
        shot(Ending, Single, 6.0, Fade, Pull, false, false, true),
    ];

    let caption_slots = vec![
        cap(
            "title",
            0.8,
            5.6,
            8,
            "向着远方出发",
            Brush,
            White,
            DecoKind::Sun,
            540.0,
            340.0,
            164.0,
            0.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "date",
            1.6,
            5.6,
            16,
            "{DATE}",
            Serif,
            Yellow,
            DecoKind::None,
            540.0,
            500.0,
            52.0,
            0.0,
            840.0,
            0.4,
            false,
        ),
        cap(
            "j1",
            6.3,
            9.7,
            10,
            "沿途风景慢慢展开",
            Serif,
            White,
            DecoKind::Wave,
            540.0,
            1520.0,
            92.0,
            0.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "j2",
            16.3,
            19.7,
            10,
            "把这一站装进画框",
            Hand,
            Yellow,
            DecoKind::None,
            540.0,
            1620.0,
            86.0,
            -2.0,
            900.0,
            1.0,
            false,
        ),
        cap(
            "hero",
            20.3,
            23.7,
            8,
            "山海皆在眼前",
            Brush,
            Yellow,
            DecoKind::Sparkle,
            540.0,
            1480.0,
            132.0,
            2.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "tri",
            24.3,
            27.7,
            10,
            "三段旅途同框",
            Pop,
            Sky,
            DecoKind::None,
            540.0,
            1260.0,
            96.0,
            0.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "climax",
            31.3,
            34.0,
            10,
            "每一程都值得出发",
            Pop,
            Coral,
            DecoKind::Wave,
            540.0,
            1520.0,
            92.0,
            -2.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "calm",
            38.4,
            41.7,
            10,
            "日落前最后一眼",
            Serif,
            Mint,
            DecoKind::None,
            540.0,
            1540.0,
            88.0,
            0.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "end",
            42.6,
            47.7,
            10,
            "下一站继续在路上",
            Brush,
            White,
            DecoKind::Wave,
            540.0,
            840.0,
            130.0,
            0.0,
            920.0,
            1.0,
            false,
        ),
        cap(
            "ps",
            44.2,
            47.7,
            12,
            "旅途未完待续",
            Serif,
            Yellow,
            DecoKind::None,
            540.0,
            1060.0,
            66.0,
            0.0,
            860.0,
            0.5,
            false,
        ),
    ];

    FilmTemplate {
        schema_version: FILM_SCHEMA_VERSION,
        id: TEMPLATE_TRAVEL_EPIC.into(),
        name: "旅行大片".into(),
        description: "96 BPM 电影感中速叙事，青橙影调、宽银幕微黑边、大气毛笔与宋体标题，适合风景与远行记录。".into(),
        bpm: 96.0,
        music_prompt: Some("Cinematic uplifting travel score, 96 BPM, wide strings and warm piano intro, rhythmic percussive build, soaring triumphant drop at 12.5s, gentle acoustic sunset outro.".into()),
        grade: GradeKind::CinematicTealOrange,
        overlay: vec![OverlayKind::Vignette, OverlayKind::LightLeak, OverlayKind::Letterbox],
        text_styles: vec![Brush, Serif, Pop, Hand],
        sections: vec![
            TemplateSection { name: Intro, beats: 6.0 },
            TemplateSection { name: Verse, beats: 14.0 },
            TemplateSection { name: Hero, beats: 8.0 },
            TemplateSection { name: Climax, beats: 10.0 },
            TemplateSection { name: Calm, beats: 4.0 },
            TemplateSection { name: Ending, beats: 6.0 },
        ],
        shots,
        caption_slots,
        why: Some("96 BPM 48 拍（30.0 秒）、19 张照片，宽阔舒展的开场与收尾搭配高潮快推与青橙调色。".into()),
        ai_designed: false,
    }
}

pub fn builtin_templates() -> Vec<FilmTemplate> {
    vec![
        fast_beat_template(),
        daily_film_template(),
        travel_epic_template(),
    ]
}

pub fn find_builtin_template(id: &str) -> Option<FilmTemplate> {
    builtin_templates().into_iter().find(|t| t.id == id)
}

pub fn to_list_item(tpl: FilmTemplate, builtin: bool) -> TemplateListItem {
    TemplateListItem {
        id: tpl.id.clone(),
        name: tpl.name.clone(),
        description: tpl.description.clone(),
        builtin,
        bpm: tpl.bpm,
        total_beats: tpl.total_beats(),
        unique_photo_slots: tpl.unique_photo_slots(),
        estimated_duration_secs: tpl.nominal_duration_secs(),
        grade: tpl.grade,
        overlay: tpl.overlay.clone(),
        text_styles: tpl.text_styles.clone(),
        definition: tpl,
    }
}

pub async fn list_templates_for_user(
    db: &SqlitePool,
    owner_id: i64,
    is_admin: bool,
) -> ApiResult<Vec<TemplateListItem>> {
    let mut out: Vec<TemplateListItem> = builtin_templates()
        .into_iter()
        .map(|t| to_list_item(t, true))
        .collect();

    let rows: Vec<(String,)> = if is_admin {
        sqlx::query_as("SELECT definition_json FROM film_templates ORDER BY updated_at DESC")
            .fetch_all(db)
            .await?
    } else {
        sqlx::query_as(
            "SELECT definition_json FROM film_templates WHERE owner_id = ? ORDER BY updated_at DESC",
        )
        .bind(owner_id)
        .fetch_all(db)
        .await?
    };

    for (raw,) in rows {
        if let Ok(tpl) = serde_json::from_str::<FilmTemplate>(&raw) {
            out.push(to_list_item(tpl, false));
        }
    }
    Ok(out)
}

pub async fn load_template_for_user(
    db: &SqlitePool,
    owner_id: i64,
    is_admin: bool,
    template_id: &str,
) -> ApiResult<Option<FilmTemplate>> {
    if let Some(b) = find_builtin_template(template_id) {
        return Ok(Some(b));
    }
    let row: Option<(String,)> = if is_admin {
        sqlx::query_as("SELECT definition_json FROM film_templates WHERE id = ?")
            .bind(template_id)
            .fetch_optional(db)
            .await?
    } else {
        sqlx::query_as("SELECT definition_json FROM film_templates WHERE id = ? AND owner_id = ?")
            .bind(template_id)
            .bind(owner_id)
            .fetch_optional(db)
            .await?
    };
    Ok(row.and_then(|(s,)| serde_json::from_str::<FilmTemplate>(&s).ok()))
}

pub async fn save_custom_template(
    db: &SqlitePool,
    owner_id: i64,
    tpl: &FilmTemplate,
) -> ApiResult<()> {
    let ts = now();
    let json = serde_json::to_string(tpl).unwrap_or_default();
    sqlx::query(
        "INSERT INTO film_templates (id, owner_id, name, schema_version, definition_json, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, schema_version=excluded.schema_version, definition_json=excluded.definition_json, updated_at=excluded.updated_at",
    )
    .bind(&tpl.id)
    .bind(owner_id)
    .bind(&tpl.name)
    .bind(tpl.schema_version as i64)
    .bind(json)
    .bind(ts)
    .bind(ts)
    .execute(db)
    .await?;
    Ok(())
}

/// Returns `(owner_id, definition_json)` for a saved custom template.
pub async fn get_custom_template_row(
    db: &SqlitePool,
    template_id: &str,
) -> ApiResult<Option<(i64, String)>> {
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT owner_id, definition_json FROM film_templates WHERE id = ?")
            .bind(template_id)
            .fetch_optional(db)
            .await?;
    Ok(row)
}

/// Deletes a user-owned custom template by ID.
pub async fn delete_custom_template(db: &SqlitePool, template_id: &str) -> ApiResult<bool> {
    let res = sqlx::query("DELETE FROM film_templates WHERE id = ?")
        .bind(template_id)
        .execute(db)
        .await?;
    Ok(res.rows_affected() > 0)
}
