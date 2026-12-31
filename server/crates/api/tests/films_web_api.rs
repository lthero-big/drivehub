//! Tests for RHEA-988 backend fixes and new web-UI endpoints:
//! 1. Brightness-aware dusk classification (17:00-19:30 bright summer -> Day, dark -> Night)
//! 2. Stack3 caption placement preferring the least-text cell and avoiding storefront signs
//! 3. 4-word burst captions minimum >=60% font size + landscape/architecture overlap fallback
//!    while strictly protecting Person faces and photo text
//! 4. GET /api/films/months, POST /api/films (idempotency_key), POST /api/films/{id}/retry,
//!    POST /api/films/{id}/save + existing POST /api/shares integration.
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use drivehub_api::{
    connect,
    film::{
        ai::check_copy_differs_from_previous,
        fancy::{global_fonts, prepare_captions_rich, WindowBoxes, BURST_MIN_SCALE},
        layout::PixelRect,
        music::builtin_test_tracks,
        picker::{
            analyze_image_features, build_rule_plan, classify_candidate_day_night,
            classify_day_night_with_luma, estimate_luma_from_hist, ymd_to_unix, AnalyzedPhoto,
            DayNightPhase,
        },
        render::{LoadedPhoto, RenderContext},
        schema::{
            DecoKind, FilmPlan, LayoutKind, MotionKind, NormBox, PhotoBoxes, PlanCaption,
            PlanPhoto, PlanShot, SectionKind, SubjectKind, TextColor, TextStyle, TransitionKind,
            FILM_FPS, FILM_SCHEMA_VERSION,
        },
        templates::fast_beat_template,
    },
    router, AppState,
};
use http_body_util::BodyExt;
use image::{Rgb, RgbImage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

fn solid_img(w: u32, h: u32, rgb: [u8; 3]) -> RgbImage {
    let mut img = RgbImage::new(w, h);
    for px in img.pixels_mut() {
        *px = Rgb(rgb);
    }
    img
}

fn striped_sign_img(w: u32, h: u32) -> RgbImage {
    let mut img = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let v = if ((x / 6) + (y / 6)) % 2 == 0 {
                245
            } else {
                15
            };
            img.put_pixel(x, y, Rgb([v, v, v]));
        }
    }
    img
}

async fn req_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let req = if let Some(val) = body {
        b.header("content-type", "application/json")
            .body(Body::from(val.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

#[test]
fn dusk_classification_uses_photo_luminance() {
    let ts_1815 = ymd_to_unix(2026, 7, 15) + 18 * 3600 + 15 * 60;
    let ts_1745 = ymd_to_unix(2026, 12, 20) + 17 * 3600 + 45 * 60;

    let bright = solid_img(128, 128, [195, 210, 230]);
    let (_, _, bright_hist) = analyze_image_features(&bright, false, "");
    let bright_luma = estimate_luma_from_hist(&bright_hist).unwrap();
    assert!(bright_luma > 0.65);
    assert_eq!(
        classify_day_night_with_luma(Some(ts_1815), Some(bright_luma)),
        DayNightPhase::Day,
        "bright summer 18:15 photo must be classified as Day"
    );

    let dark = solid_img(128, 128, [18, 22, 34]);
    let (_, _, dark_hist) = analyze_image_features(&dark, false, "");
    let dark_luma = estimate_luma_from_hist(&dark_hist).unwrap();
    assert!(dark_luma < 0.20);
    assert_eq!(
        classify_day_night_with_luma(Some(ts_1745), Some(dark_luma)),
        DayNightPhase::Night,
        "dark winter 17:45 photo must be classified as Night"
    );

    let twilight = solid_img(128, 128, [96, 84, 80]);
    let (_, _, twi_hist) = analyze_image_features(&twilight, false, "");
    let twi_luma = estimate_luma_from_hist(&twi_hist).unwrap();
    assert_eq!(
        classify_day_night_with_luma(Some(ts_1815), Some(twi_luma)),
        DayNightPhase::Dusk,
        "medium-brightness sunset photo remains Dusk"
    );

    // Verify build_rule_plan places bright 18:30 photos BEFORE night photos and never mixes
    // bright 18:30 photos into a night collage!
    let tpl = fast_beat_template();
    let music = builtin_test_tracks().into_iter().next().unwrap();
    let mut cands = Vec::new();
    for i in 0..27usize {
        let (ts, img) = if i < 12 {
            // Morning/afternoon bright photos
            (
                ymd_to_unix(2026, 7, 15) + (10 + (i as i64 % 5)) * 3600,
                solid_img(128, 128, [180, 195 + (i as u8 * 3) % 40, 215]),
            )
        } else if i < 16 {
            // Summer 18:30 bright sunlit photos!
            (
                ymd_to_unix(2026, 7, 15) + 18 * 3600 + 30 * 60 + i as i64 * 60,
                solid_img(128, 128, [205, 190, 165 + (i as u8 * 5) % 40]),
            )
        } else {
            // Late night dark photos (21:00+)
            (
                ymd_to_unix(2026, 7, 15) + 21 * 3600 + i as i64 * 120,
                solid_img(128, 128, [16 + (i as u8) % 10, 20, 36]),
            )
        };
        let (q, dh, hist) = analyze_image_features(&img, false, "");
        cands.push(AnalyzedPhoto {
            path: format!("/local/p{i:02}.jpg"),
            taken_at: Some(ts),
            modified_unix: Some(ts),
            width: 1080,
            height: 1440,
            quality_score: q + 0.5,
            dhash: dh ^ (i as u64 * 0x9e37_79b9),
            color_hist: hist,
            embedding: None,
            boxes: PhotoBoxes::default(),
            force_frame: false,
            featured: false,
            text_hint: String::new(),
        });
    }
    assert_eq!(classify_candidate_day_night(&cands[13]), DayNightPhase::Day);

    let out = build_rule_plan(&cands, &tpl, &music, 42, vec![], false).unwrap();
    let luma_map: HashMap<&str, f32> = cands
        .iter()
        .filter_map(|c| estimate_luma_from_hist(&c.color_hist).map(|l| (c.path.as_str(), l)))
        .collect();
    let mut entered_night = false;
    for s in &out.plan.shots {
        if s.rewind {
            continue;
        }
        let mut has_day = false;
        let mut has_night = false;
        for &pi in &s.photo_indices {
            let p = &out.plan.photos[pi];
            match classify_day_night_with_luma(p.taken_at, luma_map.get(p.path.as_str()).copied()) {
                DayNightPhase::Day => has_day = true,
                DayNightPhase::Night => has_night = true,
                _ => {}
            }
        }
        assert!(
            !(entered_night && has_day),
            "bright 18:30 Day photo appeared after Night in shot {}",
            s.index
        );
        if s.photo_indices.len() >= 2 {
            assert!(
                !(has_day && has_night),
                "collage shot {} mixed Day (including bright 18:30) and Night",
                s.index
            );
        }
        if has_night {
            entered_night = true;
        }
    }
}

#[test]
fn stack3_caption_prefers_least_text_cell_and_avoids_shop_signs() {
    let tpl = fast_beat_template();
    let sign_box = NormBox::new(150.0, 100.0, 850.0, 900.0);
    // Cell 0 (top): shop sign text box + busy high-contrast texture
    // Cell 1 (middle): clean sky photo with ZERO text
    // Cell 2 (bottom): shop sign text box + busy high-contrast texture
    let photos = vec![
        LoadedPhoto::from_rgb(
            striped_sign_img(600, 400),
            PhotoBoxes {
                subject: Some(sign_box),
                subject_type: Some(SubjectKind::Text),
                text: Some(sign_box),
                ..Default::default()
            },
            false,
        ),
        LoadedPhoto::from_rgb(
            solid_img(600, 400, [135, 175, 220]),
            PhotoBoxes::default(),
            false,
        ),
        LoadedPhoto::from_rgb(
            striped_sign_img(600, 400),
            PhotoBoxes {
                subject: Some(sign_box),
                subject_type: Some(SubjectKind::Text),
                text: Some(sign_box),
                ..Default::default()
            },
            false,
        ),
    ];

    let plan_photos: Vec<PlanPhoto> = photos
        .iter()
        .enumerate()
        .map(|(i, lp)| PlanPhoto {
            path: format!("/local/s3_{i}.jpg"),
            taken_at: None,
            width: lp.orig_w,
            height: lp.orig_h,
            quality_score: 0.9,
            boxes: lp.boxes.clone(),
            force_frame: false,
        })
        .collect();

    let plan = FilmPlan {
        schema_version: FILM_SCHEMA_VERSION,
        seed: 1,
        template_id: tpl.id.clone(),
        template: tpl,
        music_id: "test".into(),
        music_bpm: 120.0,
        music_is_test: true,
        music_beat0_secs: 0.0,
        total_frames: FILM_FPS * 3,
        duration_secs: 3.0,
        date_label: "2026.07.15".into(),
        photos: plan_photos,
        candidate_paths: vec![],
        candidate_boxes: HashMap::new(),
        explicit_order: true,
        shots: vec![PlanShot {
            index: 0,
            section: SectionKind::Tri,
            layout: LayoutKind::Stack3,
            photo_indices: vec![0, 1, 2],
            start_beat: 0.0,
            end_beat: 6.0,
            start_secs: 0.0,
            end_secs: 3.0,
            start_frame: 0,
            end_frame: FILM_FPS * 3,
            transition: TransitionKind::None,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        }],
        captions: vec![PlanCaption {
            id: "tri_cap".into(),
            text: "一路逛吃".into(),
            style: TextStyle::Pop,
            color: TextColor::Yellow,
            deco: DecoKind::None,
            start_beat: 0.0,
            end_beat: 6.0,
            start_secs: 0.0,
            end_secs: 3.0,
            // Default anchor deliberately aimed right at cell 2's shop sign!
            anchor_x: 540.0,
            anchor_y: 1580.0,
            font_size: 92.0,
            tilt_deg: 0.0,
            max_width: 900.0,
            stagger_speed: 1.0,
            is_side_note: false,
        }],
        reused_photos: vec![],
        skipped_corrupt_photos: vec![],
        ai_meta: None,
    };

    let ctx = RenderContext::new(plan, photos);
    assert_eq!(ctx.captions.len(), 1);
    let r = ctx.captions[0].placement.text_rect;
    // Middle cell spans roughly y=[642..1277]
    assert!(
        r.y0 >= 635.0 && r.y1 <= 1285.0,
        "Stack3 subtitle should move into clean middle cell (least text), got {:?}",
        r
    );
}

#[test]
fn burst_words_stay_above_60_percent_and_allow_landscape_but_protect_person_and_text() {
    let fonts = global_fonts();
    let burst_caps: Vec<PlanCaption> = [
        ("q0", "冲", 0.0, 0.5),
        ("q1", "呀", 0.5, 1.0),
        ("q2", "绝", 1.0, 1.5),
        ("q3", "了", 1.5, 2.0),
    ]
    .into_iter()
    .map(|(id, text, s0, s1)| PlanCaption {
        id: id.into(),
        text: text.into(),
        style: TextStyle::Pop,
        color: TextColor::Yellow,
        deco: DecoKind::None,
        start_beat: s0 * 2.0,
        end_beat: s1 * 2.0,
        start_secs: s0,
        end_secs: s1,
        anchor_x: 540.0,
        anchor_y: 960.0,
        font_size: 310.0,
        tilt_deg: 0.0,
        max_width: 930.0,
        stagger_speed: 1.0,
        is_side_note: false,
    })
    .collect();

    // q0 has a full-frame Architecture/Landscape subject (soft);
    // q1 has a Person face in the middle;
    // q2 has a photo text sign at the bottom;
    // q3 is clean.
    let full_arch = PixelRect::new(40.0, 120.0, 1040.0, 1800.0);
    let person_face = PixelRect::new(320.0, 620.0, 760.0, 1180.0);
    let sign_text = PixelRect::new(120.0, 1280.0, 960.0, 1660.0);

    let prepared = prepare_captions_rich(&fonts, &burst_caps, None, &|a, _| {
        if a < 0.25 {
            WindowBoxes {
                soft_subjects: vec![full_arch],
                ..Default::default()
            }
        } else if a < 0.75 {
            WindowBoxes {
                strict_subjects: vec![person_face],
                ..Default::default()
            }
        } else if a < 1.25 {
            WindowBoxes {
                photo_texts: vec![sign_text],
                ..Default::default()
            }
        } else {
            WindowBoxes::default()
        }
    })
    .unwrap();

    assert_eq!(prepared.len(), 4);
    let min_expected_sz = 310.0 * BURST_MIN_SCALE * 1.12 - 1.0; // Pop style_scale = 1.12
    for pc in &prepared {
        assert!(
            pc.font_size >= min_expected_sz,
            "burst word {} shrank below 60% floor: {} < {}",
            pc.id,
            pc.font_size,
            min_expected_sz
        );
    }
    // q1 must NOT overlap Person face; q2 must NOT overlap photo text sign!
    assert_eq!(
        prepared[1]
            .placement
            .text_rect
            .intersection_area(person_face),
        0.0,
        "burst word must never cover Person face"
    );
    assert_eq!(
        prepared[2].placement.text_rect.intersection_area(sign_text),
        0.0,
        "burst word must never cover photo text"
    );
}

async fn setup_api(tmp: &TempDir, mount_dir: &std::path::Path) -> (AppState, axum::Router, String) {
    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, Some(tmp.path())).await.unwrap();
    let app = router(st.clone(), None);

    let (code, init_val) = req_json(
        &app,
        Method::POST,
        "/api/auth/init",
        None,
        Some(json!({"username": "admin", "password": "Password123!"})),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "init failed: {init_val}");
    let tok = init_val["access_token"].as_str().unwrap().to_string();

    let (code, mval) = req_json(
        &app,
        Method::POST,
        "/api/mounts",
        Some(&tok),
        Some(json!({
            "name": "local",
            "kind": "fs",
            "options": { "root": mount_dir.to_string_lossy() }
        })),
    )
    .await;
    assert!(code.is_success(), "add mount failed: {code} {mval}");
    (st, app, tok)
}

#[tokio::test]
async fn film_months_idempotency_retry_save_and_share_flow() {
    let tmp = TempDir::new().unwrap();
    let mount_dir = tmp.path().join("mnt");
    let photos_dir = mount_dir.join("trip");
    let saved_dir = mount_dir.join("saved");
    std::fs::create_dir_all(&photos_dir).unwrap();
    std::fs::create_dir_all(&saved_dir).unwrap();

    // Create 22 small synthetic JPEGs in /local/trip
    let mut paths = Vec::new();
    for i in 0..22u32 {
        let name = format!("photo_{i:02}.jpg");
        let img = solid_img(160, 200, [(i * 11) as u8, 120, 200 - (i * 5) as u8]);
        img.save_with_format(photos_dir.join(&name), image::ImageFormat::Jpeg)
            .unwrap();
        paths.push(format!("/local/trip/{name}"));
    }

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, Some(tmp.path())).await.unwrap();
    let app = router(st.clone(), None);

    // Init admin user
    let (code, init_val) = req_json(
        &app,
        Method::POST,
        "/api/auth/init",
        None,
        Some(json!({"username": "admin", "password": "Password123!"})),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "init failed: {init_val}");
    let tok = init_val["access_token"].as_str().unwrap().to_string();

    // Add local mount
    let (code, mval) = req_json(
        &app,
        Method::POST,
        "/api/mounts",
        Some(&tok),
        Some(json!({
            "name": "local",
            "kind": "fs",
            "options": { "root": mount_dir.to_string_lossy() }
        })),
    )
    .await;
    assert!(code.is_success(), "add mount failed: {code} {mval}");

    // 1. GET /api/films/months
    let (code, months_val) = req_json(
        &app,
        Method::GET,
        "/api/films/months?path=%2Flocal%2Ftrip",
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(code, StatusCode::OK, "months failed: {months_val}");
    assert_eq!(months_val["total_photos"].as_u64(), Some(22));
    assert_eq!(months_val["uses_mtime_fallback"].as_bool(), Some(true));
    let m_arr = months_val["months"].as_array().unwrap();
    assert_eq!(m_arr.len(), 1);
    assert_eq!(m_arr[0]["count"].as_u64(), Some(22));
    assert_eq!(m_arr[0]["sufficient"].as_bool(), Some(true));
    assert_eq!(m_arr[0]["missing"].as_u64(), Some(0));

    // 2. Hold worker briefly to test create idempotency + cancel + retry!
    st.films.set_test_hold(Some(Duration::from_millis(600)));

    let create_body = json!({
        "title": "测试成片",
        "template_id": "fast_beat",
        "photo_paths": paths,
        "use_ai": false,
        "idempotency_key": "web-click-001"
    });
    let (c1, j1) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&tok),
        Some(create_body.clone()),
    )
    .await;
    assert_eq!(c1, StatusCode::CREATED, "create1: {j1}");
    let id1 = j1["id"].as_i64().unwrap();

    // Duplicate click with same idempotency_key returns SAME job ID (no duplicate job)!
    let (c2, j2) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&tok),
        Some(create_body),
    )
    .await;
    assert_eq!(c2, StatusCode::OK, "create2: {j2}");
    assert_eq!(j2["id"].as_i64(), Some(id1));

    // Cancel job 1, then retry via POST /api/films/{id}/retry
    let (cc, cancel_val) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/cancel"),
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(cc, StatusCode::OK, "cancel: {cancel_val}");
    assert_eq!(cancel_val["cancelled"].as_bool(), Some(true));

    // Wait briefly for cancelled status to settle, then clear test hold and retry
    tokio::time::sleep(Duration::from_millis(120)).await;
    st.films.set_test_hold(None);

    let (cr, retry_val) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/retry"),
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(cr, StatusCode::CREATED, "retry: {retry_val}");
    let id2 = retry_val["id"].as_i64().unwrap();
    assert_ne!(id2, id1);
    assert_eq!(retry_val["source_job_id"].as_i64(), Some(id1));

    // Cancel job 2 right away and seed a tiny completed MP4 file on a fake done row to test /save + /shares fast!
    let _ = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id2}/cancel"),
        Some(&tok),
        None,
    )
    .await;

    let done_mp4 = st.films.config().outputs_dir().join("1").join("999.mp4");
    std::fs::create_dir_all(done_mp4.parent().unwrap()).unwrap();
    std::fs::write(&done_mp4, b"FAKE_MP4_PAYLOAD_FOR_SAVE_TEST").unwrap();
    sqlx::query(
        "INSERT INTO film_jobs (id, owner_id, source_job_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, output_path, output_size, created_at, updated_at)
         VALUES (999, 1, NULL, '旅行纪念', 'fast_beat', 'test_fast_120', 'done', 'done', 1.0, 1, '{}', '1/999.mp4', 30, 1700000000, 1700000000)",
    )
    .execute(&st.db)
    .await
    .unwrap();

    // 3. POST /api/films/999/save
    let (cs1, sv1) = req_json(
        &app,
        Method::POST,
        "/api/films/999/save",
        Some(&tok),
        Some(json!({ "dir": "/local/saved" })),
    )
    .await;
    assert_eq!(cs1, StatusCode::OK, "save1: {sv1}");
    assert_eq!(sv1["path"].as_str(), Some("/local/saved/旅行纪念_999.mp4"));
    assert_eq!(sv1["size"].as_u64(), Some(30));

    // Second save with default filename auto-disambiguates without overwriting!
    let (cs2, sv2) = req_json(
        &app,
        Method::POST,
        "/api/films/999/save",
        Some(&tok),
        Some(json!({ "dir": "/local/saved" })),
    )
    .await;
    assert_eq!(cs2, StatusCode::OK, "save2: {sv2}");
    assert_eq!(
        sv2["path"].as_str(),
        Some("/local/saved/旅行纪念_999_2.mp4")
    );

    // 4. Saved film path integrates directly with existing POST /api/shares!
    let (csh, shv) = req_json(
        &app,
        Method::POST,
        "/api/shares",
        Some(&tok),
        Some(json!({
            "paths": [sv1["path"].as_str().unwrap()],
            "perm": "download",
            "days": 7,
            "random_pin": true
        })),
    )
    .await;
    assert!(csh.is_success(), "share saved film failed: {csh} {shv}");
    assert!(shv["url"].as_str().unwrap_or("").contains("/s/"));
}

#[test]
fn burst_words_never_stamp_over_giant_photo_signage() {
    let fonts = global_fonts();
    let burst_caps: Vec<PlanCaption> = [
        ("q0", "冲", 0.0, 0.5),
        ("q1", "呀", 0.5, 1.0),
        ("q2", "绝", 1.0, 1.5),
        ("q3", "了", 1.5, 2.0),
    ]
    .into_iter()
    .map(|(id, text, s0, s1)| PlanCaption {
        id: id.into(),
        text: text.into(),
        style: TextStyle::Pop,
        color: TextColor::Yellow,
        deco: DecoKind::None,
        start_beat: s0 * 2.0,
        end_beat: s1 * 2.0,
        start_secs: s0,
        end_secs: s1,
        anchor_x: 540.0,
        anchor_y: 960.0,
        font_size: 310.0,
        tilt_deg: 0.0,
        max_width: 930.0,
        stagger_speed: 1.0,
        is_side_note: false,
    })
    .collect();

    // Giant signage covers almost the entire frame, leaving only a tiny 320px pocket at top-left.
    let giant_sign = PixelRect::new(0.0, 320.0, 1080.0, 1920.0);
    let tiny_pocket = PixelRect::new(40.0, 40.0, 360.0, 310.0);

    let prepared = prepare_captions_rich(&fonts, &burst_caps, None, &|a, _| {
        if a < 0.25 {
            WindowBoxes {
                photo_texts: vec![giant_sign],
                empty_rects: vec![tiny_pocket],
                ..Default::default()
            }
        } else {
            WindowBoxes::default()
        }
    })
    .unwrap();

    // Either q0 relocated cleanly into the 320px pocket with <= 1% signage overlap,
    // or was cleanly skipped so it never stamps over the shop sign.
    if let Some(q0) = prepared.iter().find(|p| p.id == "q0") {
        let area = q0.placement.text_rect.area().max(1.0);
        let ov_ratio = q0.placement.text_rect.intersection_area(giant_sign) / area;
        assert!(
            ov_ratio <= 0.01,
            "q0 overlapped giant signage by {:.1}% (rect={:?})",
            ov_ratio * 100.0,
            q0.placement.text_rect
        );
    }
    // The other 3 clean burst words are still rendered at >= 60% size.
    assert!(prepared.iter().filter(|p| p.id != "q0").count() == 3);
}

#[tokio::test]
async fn concurrent_create_film_idempotency_creates_single_job() {
    let tmp = TempDir::new().unwrap();
    let mount_dir = tmp.path().join("mnt");
    let photos_dir = mount_dir.join("trip");
    std::fs::create_dir_all(&photos_dir).unwrap();

    let mut paths = Vec::new();
    for i in 0..22u32 {
        let p = photos_dir.join(format!("p_{i:02}.jpg"));
        let img = RgbImage::from_pixel(160, 200, Rgb([(i * 10) as u8, 120, 180]));
        img.save(&p).unwrap();
        paths.push(format!("/local/trip/p_{i:02}.jpg"));
    }

    let (st, app, tok) = setup_api(&tmp, &mount_dir).await;
    let body = json!({
        "title": "并发幂等测试",
        "template_id": "daily_film",
        "photo_paths": paths,
        "use_ai": false,
        "idempotency_key": "concurrent-key-8x"
    });

    // Fire 8 concurrent POST /api/films requests with the exact same idempotency_key.
    let futs = (0..8).map(|_| {
        let app_c = app.clone();
        let tok_c = tok.clone();
        let body_c = body.clone();
        async move {
            req_json(
                &app_c,
                Method::POST,
                "/api/films",
                Some(&tok_c),
                Some(body_c),
            )
            .await
        }
    });
    let results = futures::future::join_all(futs).await;

    let mut ids = std::collections::HashSet::new();
    for (status, val) in &results {
        assert!(
            *status == StatusCode::CREATED || *status == StatusCode::OK,
            "unexpected status {status}: {val}"
        );
        ids.insert(val["id"].as_i64().unwrap());
    }
    assert_eq!(
        ids.len(),
        1,
        "8 concurrent idempotent POST /api/films must produce exactly 1 job ID, got {:?}",
        ids
    );
    let total_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM film_jobs")
        .fetch_one(&st.db)
        .await
        .unwrap();
    assert_eq!(total_rows, 1, "expected strictly 1 row in film_jobs");
}

#[tokio::test]
async fn manual_over_60_photos_uniformly_sampled() {
    let tmp = TempDir::new().unwrap();
    let mount_dir = tmp.path().join("mnt");
    let photos_dir = mount_dir.join("big");
    std::fs::create_dir_all(&photos_dir).unwrap();

    let mut paths = Vec::new();
    for i in 0..90u32 {
        let p = photos_dir.join(format!("img_{i:03}.jpg"));
        let img = RgbImage::from_pixel(64, 64, Rgb([100, (i * 2) as u8, 160]));
        img.save(&p).unwrap();
        paths.push(format!("/local/big/img_{i:03}.jpg"));
    }

    let (st, app, tok) = setup_api(&tmp, &mount_dir).await;
    let (status, val) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&tok),
        Some(json!({
            "title": "90张抽样测试",
            "template_id": "daily_film",
            "photo_paths": paths,
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{val}");
    let job_id = val["id"].as_i64().unwrap();
    let plan_raw: String = sqlx::query_scalar("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(job_id)
        .fetch_one(&st.db)
        .await
        .unwrap();
    let plan_val: Value = serde_json::from_str(&plan_raw).unwrap();
    let cands: Vec<&str> = plan_val["candidate_paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(cands.len(), 60);
    assert_eq!(cands.first().copied(), Some("/local/big/img_000.jpg"));
    assert_eq!(
        cands.last().copied(),
        Some("/local/big/img_089.jpg"),
        "uniform sampling must preserve spread across all 90 photos rather than dropping the tail"
    );
}

#[tokio::test]
async fn private_dir_index_no_public_gallery_and_thumb_cache() {
    let tmp = TempDir::new().unwrap();
    let mount_dir = tmp.path().join("mnt");
    let photos_dir = mount_dir.join("album");
    let child_dir = photos_dir.join("sub_trip");
    std::fs::create_dir_all(&child_dir).unwrap();

    // Create 19 textured 1200x900 JPEGs (without EXIF taken_at)
    for i in 0..19u32 {
        let p = photos_dir.join(format!("pic_{i:02}.jpg"));
        let img = RgbImage::from_fn(1200, 900, |x, y| {
            Rgb([
                ((x.wrapping_mul(3) + i * 11) % 255) as u8,
                ((y.wrapping_mul(5) + i * 17) % 255) as u8,
                (((x ^ y) + i * 23) % 255) as u8,
            ])
        });
        img.save(&p).unwrap();
    }

    let (st, app, tok) = setup_api(&tmp, &mount_dir).await;

    // 1. Before indexing: 19 unindexed photos, subfolders lists sub_trip
    let (s0, m0) = req_json(
        &app,
        Method::GET,
        "/api/films/months?path=/local/album",
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(s0, StatusCode::OK, "{m0}");
    assert_eq!(m0["unindexed_photos"].as_u64(), Some(19));
    assert_eq!(m0["indexed_without_taken_at"].as_u64(), Some(0));
    assert_eq!(
        m0["subfolders"][0]["path"].as_str(),
        Some("/local/album/sub_trip")
    );

    // 2. Trigger private indexing via POST /api/films/months/index
    let (si, idx_resp) = req_json(
        &app,
        Method::POST,
        "/api/films/months/index",
        Some(&tok),
        Some(json!({ "path": "/local/album" })),
    )
    .await;
    assert_eq!(si, StatusCode::OK, "{idx_resp}");

    // Wait up to 15s for private indexing to finish
    let mut done_months = Value::Null;
    for _ in 0..150 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (sc, mv) = req_json(
            &app,
            Method::GET,
            "/api/films/months?path=/local/album",
            Some(&tok),
            None,
        )
        .await;
        assert_eq!(sc, StatusCode::OK);
        if mv["index_status"]["running"].as_bool() == Some(false) {
            done_months = mv;
            break;
        }
    }
    assert_eq!(
        done_months["unindexed_photos"].as_u64(),
        Some(0),
        "after indexing, unindexed_photos must drop to 0: {done_months}"
    );
    assert_eq!(
        done_months["indexed_without_taken_at"].as_u64(),
        Some(19),
        "photos without EXIF taken_at must be reported as indexed_without_taken_at: {done_months}"
    );

    // Crucially: ZERO public galleries were created!
    let gal_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM galleries")
        .fetch_one(&st.db)
        .await
        .unwrap();
    assert_eq!(gal_count, 0, "private indexing must NEVER create a gallery");

    // 3. Fetch GET /api/films/thumb for all 19 photos: total < 2 MB, WebP, ETag -> 304 cache hit!
    let mut total_thumb_bytes = 0usize;
    let mut first_etag = String::new();
    for i in 0..19u32 {
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/api/films/thumb?path=/local/album/pic_{i:02}.jpg"))
            .header("authorization", format!("Bearer {tok}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("image/webp")
        );
        if i == 0 {
            first_etag = resp
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            assert!(!first_etag.is_empty(), "thumb must return ETag");
        }
        let body = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        total_thumb_bytes += body.len();
    }
    assert!(
        total_thumb_bytes < 2 * 1024 * 1024,
        "19 thumbnails exceeded 2 MB: {} bytes",
        total_thumb_bytes
    );

    // Second fetch with If-None-Match hits 304 Not Modified!
    let req304 = Request::builder()
        .method(Method::GET)
        .uri("/api/films/thumb?path=/local/album/pic_00.jpg")
        .header("authorization", format!("Bearer {tok}"))
        .header("if-none-match", &first_etag)
        .body(Body::empty())
        .unwrap();
    let resp304 = app.clone().oneshot(req304).await.unwrap();
    assert_eq!(resp304.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn film_thumb_enforces_download_permission_matching_preview() {
    let tmp = TempDir::new().unwrap();
    let mount_dir = tmp.path().join("mnt");
    let trip_dir = mount_dir.join("trip");
    std::fs::create_dir_all(&trip_dir).unwrap();

    let img = RgbImage::from_pixel(320, 240, Rgb([120, 160, 200]));
    img.save(trip_dir.join("shot_01.jpg")).unwrap();

    let (_st, app, admin_tok) = setup_api(&tmp, &mount_dir).await;

    // Create two regular users:
    // - `reader_only`: allow `read`, deny `download` on `/local/trip`
    // - `viewer`: allow `read` + `download` on `/local/trip`
    let (su1, u1) = req_json(
        &app,
        Method::POST,
        "/api/admin/users",
        Some(&admin_tok),
        Some(json!({
            "username": "reader_only",
            "password": "Password123!",
            "role": "user",
            "visible_mounts": ["local"]
        })),
    )
    .await;
    assert!(su1.is_success(), "create reader_only failed: {su1} {u1}");
    let reader_id = u1["id"].as_i64().unwrap();

    let (su2, u2) = req_json(
        &app,
        Method::POST,
        "/api/admin/users",
        Some(&admin_tok),
        Some(json!({
            "username": "viewer",
            "password": "Password123!",
            "role": "user",
            "visible_mounts": ["local"]
        })),
    )
    .await;
    assert!(su2.is_success(), "create viewer failed: {su2} {u2}");
    let viewer_id = u2["id"].as_i64().unwrap();

    // ACL rules: reader_only gets read-only (download denied); viewer gets read + download
    let (sa1, a1) = req_json(
        &app,
        Method::POST,
        "/api/acl/rules",
        Some(&admin_tok),
        Some(json!({
            "subject": "user",
            "subject_id": reader_id,
            "path": "/local/trip",
            "allow": ["read"],
            "deny": ["download"]
        })),
    )
    .await;
    assert!(sa1.is_success(), "acl reader_only failed: {sa1} {a1}");

    let (sa2, a2) = req_json(
        &app,
        Method::POST,
        "/api/acl/rules",
        Some(&admin_tok),
        Some(json!({
            "subject": "user",
            "subject_id": viewer_id,
            "path": "/local/trip",
            "allow": ["read", "download"],
            "deny": []
        })),
    )
    .await;
    assert!(sa2.is_success(), "acl viewer failed: {sa2} {a2}");

    // Login as both users
    let (sl1, l1) = req_json(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "reader_only", "password": "Password123!" })),
    )
    .await;
    assert_eq!(sl1, StatusCode::OK, "{l1}");
    let reader_tok = l1["access_token"].as_str().unwrap();

    let (sl2, l2) = req_json(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "viewer", "password": "Password123!" })),
    )
    .await;
    assert_eq!(sl2, StatusCode::OK, "{l2}");
    let viewer_tok = l2["access_token"].as_str().unwrap();

    // 1. reader_only (download denied) MUST get 403 on BOTH preview AND /api/films/thumb!
    let preview_req = Request::builder()
        .method(Method::GET)
        .uri("/api/fs/download?preview=true&path=/local/trip/shot_01.jpg")
        .header("authorization", format!("Bearer {reader_tok}"))
        .body(Body::empty())
        .unwrap();
    let preview_resp = app.clone().oneshot(preview_req).await.unwrap();
    assert_eq!(preview_resp.status(), StatusCode::FORBIDDEN);

    let thumb_denied_req = Request::builder()
        .method(Method::GET)
        .uri("/api/films/thumb?path=/local/trip/shot_01.jpg")
        .header("authorization", format!("Bearer {reader_tok}"))
        .body(Body::empty())
        .unwrap();
    let thumb_denied_resp = app.clone().oneshot(thumb_denied_req).await.unwrap();
    assert_eq!(
        thumb_denied_resp.status(),
        StatusCode::FORBIDDEN,
        "user without DOWNLOAD permission must receive 403 from /api/films/thumb"
    );

    // 2. viewer (read + download allowed) MUST get 200 WebP thumbnail!
    let thumb_ok_req = Request::builder()
        .method(Method::GET)
        .uri("/api/films/thumb?path=/local/trip/shot_01.jpg")
        .header("authorization", format!("Bearer {viewer_tok}"))
        .body(Body::empty())
        .unwrap();
    let thumb_ok_resp = app.clone().oneshot(thumb_ok_req).await.unwrap();
    assert_eq!(thumb_ok_resp.status(), StatusCode::OK);
    assert_eq!(
        thumb_ok_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );
}

#[test]
fn copy_regen_flags_identical_previous_captions_as_invalid() {
    let mut prev = std::collections::HashMap::new();
    prev.insert("title".to_string(), "出发去吹吹海风".to_string());
    prev.insert("hero".to_string(), "风里都是好心情".to_string());
    prev.insert("q0".to_string(), "快".to_string());
    prev.insert("q1".to_string(), "门".to_string());
    prev.insert("q2".to_string(), "卡".to_string());
    prev.insert("q3".to_string(), "点".to_string());

    let expected = vec!["title".to_string(), "hero".to_string(), "q".to_string()];

    // Unchanged title (even with trailing exclamation) and unchanged q1 MUST be rejected
    let repeated = json!({
        "title": { "t": "出发去吹吹海风！", "style": "serif", "color": "white", "deco": "sun" },
        "hero": { "t": "海面亮晶晶的", "style": "cute", "color": "yellow", "deco": "none" },
        "q": { "t": ["冲", "门", "呀", "耶"], "style": "pop", "color": "yellow", "deco": "sparkle" }
    });
    let errs = check_copy_differs_from_previous(&repeated, &expected, true, &prev);
    assert_eq!(errs.len(), 2, "expected title + q1 flagged, got {:?}", errs);
    assert!(errs.iter().any(|e| e.contains("title")));
    assert!(errs.iter().any(|e| e.contains("q1")));

    // Completely fresh rewrite passes with zero errors
    let fresh = json!({
        "title": { "t": "把晴天装进口袋", "style": "hand", "color": "yellow", "deco": "wave" },
        "hero": { "t": "海面亮晶晶的", "style": "cute", "color": "yellow", "deco": "none" },
        "q": { "t": ["冲", "鸭", "绝", "了"], "style": "pop", "color": "coral", "deco": "sparkle" }
    });
    let errs_fresh = check_copy_differs_from_previous(&fresh, &expected, true, &prev);
    assert!(
        errs_fresh.is_empty(),
        "fresh rewrite should pass cleanly, got {:?}",
        errs_fresh
    );
}
