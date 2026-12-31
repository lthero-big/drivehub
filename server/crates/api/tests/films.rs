//! Comprehensive tests for RHEA-986 (one-click film engine, templates, layout avoidance,
//! fancy text & Noto fallback, rule-based selection, queue, cancellation, restart recovery,
//! disk/ffmpeg/deleted-photo/revoked-permission/115-ratelimit/quota/cross-user isolation).
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use drivehub_api::{
    connect,
    film::{
        fancy::{fit_caption_lines, global_fonts, prepare_captions, render_prepared_caption},
        layout::{
            estimate_boxes, needs_frame_for_text, place_caption_and_deco, solve_cover_crop,
            PixelRect,
        },
        music::{builtin_test_tracks, default_music_for_template},
        picker::{analyze_image_features, build_rule_plan, AnalyzedPhoto},
        queue::{recover_interrupted_jobs, StoredJobPlan},
        schema::{
            parse_and_validate_template, validate_template, DecoKind, MusicSection, MusicTrack,
            NormBox, PhotoBoxes, PlanCaption, TextColor, TextStyle, FILM_FPS, FILM_HEIGHT,
            FILM_WIDTH,
        },
        templates::{
            builtin_templates, daily_film_template, fast_beat_template, travel_epic_template,
            TEMPLATE_DAILY_FILM, TEMPLATE_FAST_BEAT,
        },
    },
    router, AppState,
};
use http_body_util::BodyExt;
use image::{Rgb, RgbImage};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

/// Generates a rich synthetic photo (distinct color palette, geometric features, sharp edges)
/// without using any real personal photos.
fn make_synthetic_photo(w: u32, h: u32, seed: u32) -> RgbImage {
    let mut img = RgbImage::new(w, h);
    let r0 = ((seed * 53 + 40) % 200) as f32;
    let g0 = ((seed * 97 + 60) % 200) as f32;
    let b0 = ((seed * 131 + 80) % 200) as f32;
    let cx = ((seed * 73) % 60 + 20) as f32 / 100.0 * w as f32;
    let cy = ((seed * 41) % 60 + 20) as f32 / 100.0 * h as f32;
    let rad = (w.min(h) as f32) * 0.22;

    for y in 0..h {
        let ny = y as f32 / h as f32;
        for x in 0..w {
            let nx = x as f32 / w as f32;
            let mut r = (r0 * (1.0 - ny) + (240.0 - r0) * ny) as u8;
            let mut g = (g0 * (1.0 - nx) + (220.0 - g0) * nx) as u8;
            let mut b = (b0 * 0.5 + 120.0 * ny) as u8;
            let d = (x as f32 - cx).hypot(y as f32 - cy);
            if d < rad {
                r = 255u8.saturating_sub(r / 2);
                g = (g / 2).saturating_add(110);
                b = (b / 3).saturating_add(60);
            } else if (x / 24 + y / 24 + seed).is_multiple_of(7) {
                r = r.saturating_add(45);
                g = g.saturating_add(30);
            }
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }
    img
}

fn write_jpeg(path: &Path, img: &RgbImage) {
    img.save_with_format(path, image::ImageFormat::Jpeg)
        .unwrap();
}

/// Writes a JPEG with an EXIF Orientation tag (e.g. 6 = rotate 90° CW) prepended as APP1.
fn write_jpeg_with_exif_orientation(path: &Path, img: &RgbImage, orientation: u16) {
    let mut raw = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut raw);
    img.write_to(&mut cursor, image::ImageFormat::Jpeg).unwrap();
    // Minimal TIFF EXIF APP1 header with Orientation tag (0x0112).
    let mut app1 = Vec::new();
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend_from_slice(b"II"); // little-endian
    app1.extend_from_slice(&42u16.to_le_bytes());
    app1.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
    app1.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
    app1.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
    app1.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    app1.extend_from_slice(&1u32.to_le_bytes()); // count
    app1.extend_from_slice(&orientation.to_le_bytes());
    app1.extend_from_slice(&0u16.to_le_bytes());
    app1.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    let mut out = Vec::with_capacity(raw.len() + app1.len() + 4);
    out.extend_from_slice(&raw[..2]); // SOI 0xFFD8
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&app1);
    out.extend_from_slice(&raw[2..]);
    std::fs::write(path, out).unwrap();
}

async fn req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    tok: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = tok {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, json)
}

async fn setup_app_with_users() -> (TempDir, AppState, axum::Router, String, String, String) {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_a = tmp.path().join("mount_a");
    let mount_b = tmp.path().join("mount_b");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&mount_a).unwrap();
    std::fs::create_dir_all(&mount_b).unwrap();

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, Some(&data_dir)).await.unwrap();
    let app = router(st.clone(), None);

    // Initialize admin account.
    let (s, _) = req(
        &app,
        Method::POST,
        "/api/auth/init",
        None,
        Some(json!({ "username": "admin", "password": "AdminPassword123!" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, login_admin) = req(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "admin", "password": "AdminPassword123!" })),
    )
    .await;
    let admin_tok = login_admin["access_token"].as_str().unwrap().to_string();

    // Add two local mounts: `m_a` and `m_b`.
    for (name, dir) in [("m_a", &mount_a), ("m_b", &mount_b)] {
        let (ms, _) = req(
            &app,
            Method::POST,
            "/api/mounts",
            Some(&admin_tok),
            Some(json!({
                "name": name,
                "kind": "fs",
                "options": { "root": dir.to_string_lossy() }
            })),
        )
        .await;
        assert!(ms.is_success(), "mount {name} create failed: {ms}");
    }

    // Create User A (can only see `m_a`) and User B (can only see `m_b`).
    let (sa, ua) = req(
        &app,
        Method::POST,
        "/api/admin/users",
        Some(&admin_tok),
        Some(json!({
            "username": "alice",
            "password": "AlicePassword123!",
            "role": "user",
            "visible_mounts": ["m_a"]
        })),
    )
    .await;
    assert!(sa.is_success(), "create alice failed: {ua}");
    let alice_id = ua["id"].as_i64().unwrap();

    let (sb, ub) = req(
        &app,
        Method::POST,
        "/api/admin/users",
        Some(&admin_tok),
        Some(json!({
            "username": "bob",
            "password": "BobPassword123!",
            "role": "user",
            "visible_mounts": ["m_b"]
        })),
    )
    .await;
    assert!(sb.is_success(), "create bob failed: {ub}");
    let bob_id = ub["id"].as_i64().unwrap();

    // Grant alice READ+DOWNLOAD on m_a and bob READ+DOWNLOAD on m_b (and deny cross-mount).
    for (uid, allow_path, deny_path) in [(alice_id, "m_a", "m_b"), (bob_id, "m_b", "m_a")] {
        let (rs, body) = req(
            &app,
            Method::POST,
            "/api/acl/rules",
            Some(&admin_tok),
            Some(json!({
                "subject": "user",
                "subject_id": uid,
                "path": allow_path,
                "allow": ["read", "download"],
                "deny": []
            })),
        )
        .await;
        assert!(rs.is_success(), "acl allow rule failed: {rs} {body}");
        let (rd, body_d) = req(
            &app,
            Method::POST,
            "/api/acl/rules",
            Some(&admin_tok),
            Some(json!({
                "subject": "user",
                "subject_id": uid,
                "path": deny_path,
                "allow": [],
                "deny": ["read", "download"]
            })),
        )
        .await;
        assert!(rd.is_success(), "acl deny rule failed: {rd} {body_d}");
    }

    let (_, la) = req(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "alice", "password": "AlicePassword123!" })),
    )
    .await;
    let alice_tok = la["access_token"].as_str().unwrap().to_string();

    let (_, lb) = req(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "bob", "password": "BobPassword123!" })),
    )
    .await;
    let bob_tok = lb["access_token"].as_str().unwrap().to_string();

    // Seed 24 synthetic photos in m_a (mixed landscape/portrait + EXIF rotated) and 22 in m_b.
    for i in 0..24u32 {
        let (w, h) = if i % 3 == 0 { (640, 420) } else { (420, 640) };
        let img = make_synthetic_photo(w, h, i + 1);
        let p = mount_a.join(format!("p_{i:02}.jpg"));
        if i == 2 {
            write_jpeg_with_exif_orientation(&p, &img, 6);
        } else {
            write_jpeg(&p, &img);
        }
    }
    for i in 0..22u32 {
        let img = make_synthetic_photo(420, 640, i + 100);
        write_jpeg(&mount_b.join(format!("b_{i:02}.jpg")), &img);
    }

    (tmp, st, app, admin_tok, alice_tok, bob_tok)
}

// =========================================================================
// 1. Template validation & built-in templates tests
// =========================================================================

#[test]
fn builtin_templates_valid_and_distinct() {
    let templates = builtin_templates();
    assert_eq!(templates.len(), 3);
    let tracks = builtin_test_tracks();

    for tpl in &templates {
        let mid = default_music_for_template(&tpl.id);
        let track = tracks.iter().find(|t| t.id == mid).unwrap();
        let sum = validate_template(tpl, Some(track));
        assert!(
            sum.valid,
            "builtin template {} failed validation: {:?}",
            tpl.id, sum.errors
        );
        assert!((28.0..=33.0).contains(&sum.estimated_duration_secs));
    }

    let fb = fast_beat_template();
    let df = daily_film_template();
    let te = travel_epic_template();
    assert_ne!(fb.bpm, df.bpm);
    assert_ne!(df.bpm, te.bpm);
    assert_ne!(fb.grade, df.grade);
    assert_ne!(df.grade, te.grade);
}

#[test]
fn template_validation_rejects_unknown_blocks_bad_counts_and_bad_duration() {
    // Unknown transition building block.
    let mut bad_tr = serde_json::to_value(daily_film_template()).unwrap();
    bad_tr["shots"][1]["transition"] = json!("teleport_magic");
    let err = parse_and_validate_template(&bad_tr, None).unwrap_err();
    assert!(!err.is_empty());

    // Unknown top-level field rejected (`deny_unknown_fields`).
    let mut bad_field = serde_json::to_value(daily_film_template()).unwrap();
    bad_field["invented_effect"] = json!(true);
    assert!(parse_and_validate_template(&bad_field, None).is_err());

    // Photo count mismatch (`stack3` needs 3, given 2).
    let mut bad_cnt = daily_film_template();
    bad_cnt.shots[4].photos = 2;
    let sum = validate_template(&bad_cnt, None);
    assert!(!sum.valid);
    assert!(sum.errors.iter().any(|e| e.contains("需要 3 张照片")));

    // Duration too short (< 28s).
    let mut short_tpl = daily_film_template();
    short_tpl.shots.truncate(3);
    short_tpl.sections.clear();
    short_tpl.caption_slots.clear();
    let sum_short = validate_template(&short_tpl, None);
    assert!(!sum_short.valid);
    assert!(sum_short.errors.iter().any(|e| e.contains("不在允许范围")));

    // Unsupported schema version.
    let mut bad_ver = daily_film_template();
    bad_ver.schema_version = 99;
    let sum_ver = validate_template(&bad_ver, None);
    assert!(!sum_ver.valid);
    assert!(sum_ver.errors.iter().any(|e| e.contains("schema_version")));
}

// =========================================================================
// 2. Variable-tempo beat table alignment (< 1 frame error)
// =========================================================================

#[test]
fn beat_alignment_tracks_variable_tempo_within_one_frame() {
    // Construct a variable-tempo beat table (starts around 95 BPM, accelerates slightly to 105 BPM).
    let mut beats = vec![0.12f64];
    let mut t = 0.12f64;
    for i in 0..55 {
        let bpm = 95.0 + (i as f64 / 55.0) * 10.0;
        t += 60.0 / bpm;
        beats.push(t);
    }
    let track = MusicTrack {
        id: "var_tempo".into(),
        title: "变速测试".into(),
        description: "variable tempo".into(),
        bpm: 100.0,
        duration_secs: t,
        is_test: true,
        beats,
        sections: vec![MusicSection {
            name: "all".into(),
            start_secs: 0.0,
            end_secs: t,
        }],
    };
    let tpl = travel_epic_template();
    let cands: Vec<AnalyzedPhoto> = (0..22)
        .map(|i| {
            let img = make_synthetic_photo(320, 480, i + 10);
            let (q, dh, hist) = analyze_image_features(&img, false, "");
            AnalyzedPhoto {
                path: format!("/m/p{i}.jpg"),
                taken_at: Some(1_700_000_000 + i as i64 * 3600),
                modified_unix: None,
                width: 320,
                height: 480,
                quality_score: q,
                dhash: dh,
                color_hist: hist,
                embedding: None,
                boxes: PhotoBoxes::default(),
                force_frame: false,
                featured: false,
                text_hint: String::new(),
            }
        })
        .collect();

    let out = build_rule_plan(&cands, &tpl, &track, 42, vec![], false).unwrap();
    let beat0 = track.time_at_beat(0.0);
    let max_err_secs = out
        .plan
        .shots
        .iter()
        .map(|s| {
            let expected = track.time_at_beat(s.start_beat) - beat0;
            let actual = s.start_frame as f64 / FILM_FPS as f64;
            (actual - expected).abs()
        })
        .fold(0.0f64, f64::max);

    assert!(
        max_err_secs < (1.0 / FILM_FPS as f64),
        "cut alignment error {max_err_secs:.4}s exceeded 1 frame"
    );
}

// =========================================================================
// 3. Subject box, intact text box, and caption/decoration avoidance tests
// =========================================================================

#[test]
fn subject_box_never_cropped_and_wide_text_switches_to_frame() {
    // Landscape photo 2000x1000 with subject near the far right edge [200, 760, 800, 940].
    let subj = NormBox::new(200.0, 760.0, 800.0, 940.0);
    let vp = solve_cover_crop(
        2000,
        1000,
        FILM_WIDTH,
        FILM_HEIGHT,
        1.15,
        -0.8,
        0.0,
        Some(subj),
    );
    let mapped = vp
        .map_norm_box(subj, 2000, 1000, FILM_WIDTH, FILM_HEIGHT)
        .expect("subject must map inside output frame");

    // Check that the mapped subject keeps >= 95% of its expected projected width inside [0, 1080].
    let expected_w = ((subj.xmax() - subj.xmin()) / 1000.0 * 2000.0) * vp.scale;
    assert!(
        mapped.width() >= expected_w * 0.95,
        "subject clipped: mapped width {} vs expected {}",
        mapped.width(),
        expected_w
    );

    // Wide storefront sign across 80% of landscape width cannot fit inside 9:16 cover crop -> frame!
    let wide_sign = NormBox::new(250.0, 100.0, 420.0, 900.0);
    assert!(needs_frame_for_text(
        2000,
        1000,
        Some(subj),
        Some(wide_sign)
    ));

    // Small centered text on a vertical photo fits fine inside cover crop -> no forced frame.
    let small_txt = NormBox::new(400.0, 350.0, 520.0, 650.0);
    assert!(!needs_frame_for_text(1080, 1920, None, Some(small_txt)));
}

#[test]
fn captions_and_decorations_avoid_face_text_bounds_and_each_other() {
    let fonts = global_fonts();
    // Subject occupies bottom-center [1350..1750] where caption would normally sit!
    let subject_rect = PixelRect::new(260.0, 1380.0, 820.0, 1780.0);
    let text_rect = PixelRect::new(120.0, 240.0, 960.0, 420.0);
    let empty_rect = PixelRect::new(120.0, 620.0, 960.0, 1020.0);

    let caps = vec![
        PlanCaption {
            id: "main".into(),
            text: "这一幕真的很值得记住".into(),
            style: TextStyle::Cute,
            color: TextColor::Yellow,
            deco: DecoKind::Sparkle,
            start_beat: 0.0,
            end_beat: 4.0,
            start_secs: 0.0,
            end_secs: 2.0,
            anchor_x: 540.0,
            anchor_y: 1540.0, // collides with subject_rect!
            font_size: 96.0,
            tilt_deg: 2.0,
            max_width: 930.0,
            stagger_speed: 1.0,
            is_side_note: false,
        },
        PlanCaption {
            id: "side".into(),
            text: "旁白也不能重叠".into(),
            style: TextStyle::Bubble,
            color: TextColor::White,
            deco: DecoKind::Heart,
            start_beat: 0.5,
            end_beat: 3.5,
            start_secs: 0.25,
            end_secs: 1.75,
            anchor_x: 540.0,
            anchor_y: 820.0, // same empty band as main!
            font_size: 76.0,
            tilt_deg: -2.0,
            max_width: 640.0,
            stagger_speed: 0.4,
            is_side_note: true,
        },
    ];

    let prepared = prepare_captions(&fonts, &caps, &|_| {
        (Some(subject_rect), Some(text_rect), Some(empty_rect))
    });
    assert_eq!(prepared.len(), 2);

    let face_zone = PixelRect::new(
        subject_rect.x0,
        subject_rect.y0,
        subject_rect.x1,
        subject_rect.y0 + subject_rect.height() * 0.45,
    );

    for p in &prepared {
        assert!(
            p.placement
                .text_rect
                .is_within_bounds(0.0, 0.0, FILM_WIDTH as f32, FILM_HEIGHT as f32),
            "caption {} out of bounds: {:?}",
            p.id,
            p.placement.text_rect
        );
        assert!(
            !p.placement.text_rect.overlaps(face_zone),
            "caption {} overlapped face zone: {:?}",
            p.id,
            p.placement.text_rect
        );
        assert!(
            !p.placement.text_rect.overlaps(text_rect),
            "caption {} overlapped photo text_box: {:?}",
            p.id,
            p.placement.text_rect
        );
        if let Some(dr) = p.placement.deco_rect {
            assert!(
                dr.is_within_bounds(0.0, 0.0, FILM_WIDTH as f32, FILM_HEIGHT as f32),
                "deco {} out of bounds",
                p.id
            );
        }
    }

    // Concurrent captions must not overlap each other.
    assert!(
        !prepared[0]
            .placement
            .text_rect
            .overlaps(prepared[1].placement.text_rect),
        "concurrent captions overlapped: {:?} vs {:?}",
        prepared[0].placement.text_rect,
        prepared[1].placement.text_rect
    );

    // Heuristic estimator on a photo without boxes returns valid subject & empty boxes.
    let synth = make_synthetic_photo(400, 600, 7);
    let est = estimate_boxes(&synth);
    assert!(est.subject.unwrap().is_valid());
    assert!(est.empty.unwrap().is_valid());

    // Direct single-placement sanity check.
    let single = place_caption_and_deco(
        540.0,
        1500.0,
        500.0,
        110.0,
        Some(90.0),
        Some(subject_rect),
        None,
        Some(empty_rect),
        &[],
    );
    assert!(!single.text_rect.overlaps(face_zone));
}

// =========================================================================
// 4. Fancy text 6 styles + Noto CJK fallback for rare characters & wrapping
// =========================================================================

#[test]
fn all_six_fancy_styles_render_and_fallback_rare_chars_without_tofu() {
    let fonts = global_fonts();
    let sample = "长文案测试：Hello 2026! 龘靐饕餮躞蹀，标点与英文数字都不会出画。";

    for style in [
        TextStyle::Serif,
        TextStyle::Cute,
        TextStyle::Pop,
        TextStyle::Brush,
        TextStyle::Hand,
        TextStyle::Bubble,
    ] {
        for ch in sample.chars() {
            assert!(
                fonts.can_render_char(style, ch),
                "missing glyph for '{ch}' under style {style:?} even after Noto fallback"
            );
        }
        let (lines, sz, w, h) = fit_caption_lines(&fonts, sample, style, 96.0, 930.0);
        assert!(!lines.is_empty());
        assert!(w <= FILM_WIDTH as f32 - 80.0, "line width {w} overflowed");
        assert!(h > 0.0 && sz >= 24.0);

        // Render onto a blank dark frame and verify non-zero pixels are painted.
        let mut frame = vec![20u8; (FILM_WIDTH * FILM_HEIGHT * 3) as usize];
        let cap = PlanCaption {
            id: format!("{style:?}"),
            text: sample.into(),
            style,
            color: TextColor::Yellow,
            deco: DecoKind::Sparkle,
            start_beat: 0.0,
            end_beat: 4.0,
            start_secs: 0.0,
            end_secs: 2.0,
            anchor_x: 540.0,
            anchor_y: 960.0,
            font_size: 96.0,
            tilt_deg: 2.0,
            max_width: 930.0,
            stagger_speed: 1.0,
            is_side_note: false,
        };
        let prep = prepare_captions(&fonts, &[cap], &|_| (None, None, None));
        render_prepared_caption(&fonts, &mut frame, &prep[0], 1.2);
        let painted = frame.iter().filter(|&&b| b != 20).count();
        assert!(
            painted > 5_000,
            "style {style:?} painted too few pixels ({painted})"
        );
    }
}

// =========================================================================
// 5. Rule-based selection: <20 rejected, 20..26 non-adjacent reuse, >=27 zero reuse, seed diff
// =========================================================================

#[test]
fn rule_picker_reuse_policy_and_seed_variation() {
    let make_pool = |count: usize| -> Vec<AnalyzedPhoto> {
        (0..count)
            .map(|i| {
                let img = make_synthetic_photo(320, 480, i as u32 + 1);
                let (q, dh, hist) = analyze_image_features(&img, i % 7 == 0, "");
                AnalyzedPhoto {
                    path: format!("/m/photo_{i:02}.jpg"),
                    taken_at: Some(1_700_000_000 + i as i64 * 1800),
                    modified_unix: None,
                    width: 320,
                    height: 480,
                    quality_score: q,
                    dhash: dh,
                    color_hist: hist,
                    embedding: None,
                    boxes: PhotoBoxes::default(),
                    force_frame: false,
                    featured: i % 7 == 0,
                    text_hint: String::new(),
                }
            })
            .collect()
    };

    let fb = fast_beat_template(); // 27 unique slots + 8 rewind
    let df = daily_film_template(); // 16 unique slots
    let tracks = builtin_test_tracks();
    let t_fb = tracks.iter().find(|t| t.id == "test_upbeat_120").unwrap();
    let t_df = tracks.iter().find(|t| t.id == "test_lofi_75").unwrap();

    // < 20 rejected with exact missing count.
    let err = build_rule_plan(&make_pool(17), &df, t_df, 1, vec![], false)
        .err()
        .unwrap();
    assert!(err.contains("还差 3 张"), "unexpected error: {err}");

    // 22 photos on fast_beat (needs 27): succeeds, records 5 reuses, none adjacent, rewind excluded.
    let out22 = build_rule_plan(&make_pool(22), &fb, t_fb, 100, vec![], false).unwrap();
    assert_eq!(out22.plan.reused_photos.len(), 27 - 22);
    // Verify no rewind shot is listed in reused_photos.
    for note in &out22.plan.reused_photos {
        assert!(!out22.plan.shots[note.shot_index].rewind);
    }
    // Verify no adjacent non-rewind single shots reuse the exact same photo index.
    let non_rewind_seq: Vec<usize> = out22
        .plan
        .shots
        .iter()
        .filter(|s| !s.rewind)
        .flat_map(|s| s.photo_indices.iter().copied())
        .collect();
    for w in non_rewind_seq.windows(2) {
        assert_ne!(w[0], w[1], "adjacent shots reused the same photo");
    }

    // 22 photos on daily_film (needs 16): ZERO reuse!
    let out_df = build_rule_plan(&make_pool(22), &df, t_df, 100, vec![], false).unwrap();
    assert!(out_df.plan.reused_photos.is_empty());

    // 30 photos on fast_beat (needs 27): ZERO reuse!
    let pool30 = make_pool(30);
    let out30_a = build_rule_plan(&pool30, &fb, t_fb, 111, vec![], false).unwrap();
    let out30_b = build_rule_plan(&pool30, &fb, t_fb, 999, vec![], false).unwrap();
    assert!(out30_a.plan.reused_photos.is_empty());
    let paths_a: Vec<&str> = out30_a
        .plan
        .photos
        .iter()
        .map(|p| p.path.as_str())
        .collect();
    let paths_b: Vec<&str> = out30_b
        .plan
        .photos
        .iter()
        .map(|p| p.path.as_str())
        .collect();
    assert_ne!(
        paths_a, paths_b,
        "different seeds should produce different versions"
    );
}

// =========================================================================
// 6. Full HTTP API, AuthZ isolation, Queue, Cancel, Failure modes, Recovery
// =========================================================================

#[tokio::test]
async fn film_api_authz_isolation_and_less_than_20_rejected() {
    let (_tmp, _st, app, admin_tok, alice_tok, bob_tok) = setup_app_with_users().await;

    // Listing templates & music works for authenticated users, rejected for anonymous.
    let (s_unauth, _) = req(&app, Method::GET, "/api/films/templates", None, None).await;
    assert_eq!(s_unauth, StatusCode::UNAUTHORIZED);
    let (s_tpl, tpl_body) = req(
        &app,
        Method::GET,
        "/api/films/templates",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(s_tpl, StatusCode::OK);
    assert_eq!(tpl_body["templates"].as_array().unwrap().len(), 3);

    // < 20 photos rejected cleanly.
    let few: Vec<String> = (0..12).map(|i| format!("/m_a/p_{i:02}.jpg")).collect();
    let (s_few, b_few) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "photo_paths": few })),
    )
    .await;
    assert_eq!(s_few, StatusCode::BAD_REQUEST);
    assert!(b_few["error"].as_str().unwrap().contains("还差 8 张"));

    // Bob CANNOT use Alice's photos!
    let alice_photos: Vec<String> = (0..22).map(|i| format!("/m_a/p_{i:02}.jpg")).collect();
    let (s_steal, _) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&bob_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "photo_paths": alice_photos })),
    )
    .await;
    assert_eq!(s_steal, StatusCode::FORBIDDEN);

    // Hold worker briefly so Alice's job stays predictable while testing cross-user access.
    let (s_ok, job_a) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_a" })),
    )
    .await;
    assert_eq!(s_ok, StatusCode::CREATED);
    let job_id = job_a["id"].as_i64().unwrap();

    // Bob cannot view, video-stream, cancel, rerender, or delete Alice's job.
    assert_eq!(
        req(
            &app,
            Method::GET,
            &format!("/api/films/{job_id}"),
            Some(&bob_tok),
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        req(
            &app,
            Method::GET,
            &format!("/api/films/{job_id}/video"),
            Some(&bob_tok),
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        req(
            &app,
            Method::POST,
            &format!("/api/films/{job_id}/cancel"),
            Some(&bob_tok),
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        req(
            &app,
            Method::DELETE,
            &format!("/api/films/{job_id}"),
            Some(&bob_tok),
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // Bob's list does not contain Alice's job.
    let (_, bob_list) = req(&app, Method::GET, "/api/films", Some(&bob_tok), None).await;
    assert!(bob_list["items"].as_array().unwrap().is_empty());

    // Admin CAN see Alice's job via `?all=true`.
    let (_, admin_list) = req(
        &app,
        Method::GET,
        "/api/films?all=true",
        Some(&admin_tok),
        None,
    )
    .await;
    assert_eq!(admin_list["items"].as_array().unwrap().len(), 1);

    // Cleanly cancel Alice's job so test finishes immediately.
    let (sc, _) = req(
        &app,
        Method::POST,
        &format!("/api/films/{job_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(sc, StatusCode::OK);
}

#[tokio::test]
async fn film_queue_ordering_cancel_quota_and_failure_modes() {
    let (tmp, st, app, admin_tok, alice_tok, bob_tok) = setup_app_with_users().await;

    // 1. Concurrent creation by Alice and Bob with worker hold -> verify global single-render + queue_position.
    st.films.set_test_hold(Some(Duration::from_secs(3)));

    let (s1, j1) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_a" })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);
    let id1 = j1["id"].as_i64().unwrap();

    // Wait briefly until worker claims j1 into `running`.
    for _ in 0..40 {
        let (_, d) = req(
            &app,
            Method::GET,
            &format!("/api/films/{id1}"),
            Some(&alice_tok),
            None,
        )
        .await;
        if d["status"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Bob creates job 2, Alice creates job 3 -> queue_position must be 1 and 2!
    let (_, j2) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&bob_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_b" })),
    )
    .await;
    let id2 = j2["id"].as_i64().unwrap();
    assert_eq!(j2["status"], "queued");
    assert_eq!(j2["queue_position"], 1);

    let (_, j3) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_FAST_BEAT, "source_dir": "/m_a" })),
    )
    .await;
    let id3 = j3["id"].as_i64().unwrap();
    assert_eq!(j3["status"], "queued");
    assert_eq!(j3["queue_position"], 2);

    // Cancel queued job 2 -> job 3 moves up to queue_position == 1!
    let (_, c2) = req(
        &app,
        Method::POST,
        &format!("/api/films/{id2}/cancel"),
        Some(&bob_tok),
        None,
    )
    .await;
    assert_eq!(c2["status"], "cancelled");

    let (_, d3) = req(
        &app,
        Method::GET,
        &format!("/api/films/{id3}"),
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(d3["queue_position"], 1);

    // Cancel running job 1 and queued job 3.
    req(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;
    req(
        &app,
        Method::POST,
        &format!("/api/films/{id3}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;

    // 2. Non-destructive per-user retention limit (max_films_per_user = 1): rejects 2nd without deleting 1st!
    let mut cfg = st.films.config();
    cfg.max_films_per_user = 1;
    st.films.set_config(cfg.clone());

    let (sq1, jq1) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&bob_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_b" })),
    )
    .await;
    assert_eq!(sq1, StatusCode::CREATED);
    let qid1 = jq1["id"].as_i64().unwrap();

    let (sq2, bq2) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&bob_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_b" })),
    )
    .await;
    assert_eq!(sq2, StatusCode::INSUFFICIENT_STORAGE);
    assert!(bq2["error"].as_str().unwrap().contains("请先删除"));
    // First job still intact (NOT auto-deleted).
    let (sg1, _) = req(
        &app,
        Method::GET,
        &format!("/api/films/{qid1}"),
        Some(&bob_tok),
        None,
    )
    .await;
    assert_eq!(sg1, StatusCode::OK);
    req(
        &app,
        Method::POST,
        &format!("/api/films/{qid1}/cancel"),
        Some(&bob_tok),
        None,
    )
    .await;

    // Restore per-user cap & remove hold for deterministic failure-mode tests.
    cfg.max_films_per_user = 20;
    st.films.set_config(cfg.clone());
    st.films.set_test_hold(None);

    // 3. Missing ffmpeg -> fails cleanly with `ffmpeg_missing`.
    let mut no_ff = cfg.clone();
    no_ff.ffmpeg_bin = "/nonexistent/drivehub-no-ffmpeg-bin".into();
    st.films.set_config(no_ff);
    let (_, jf) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_a" })),
    )
    .await;
    let fid = jf["id"].as_i64().unwrap();
    let final_f = wait_for_terminal(&app, &alice_tok, fid).await;
    assert_eq!(final_f["status"], "failed");
    assert_eq!(final_f["error_code"], "ffmpeg_missing");

    // 4. Insufficient disk space -> fails cleanly with `disk_full`.
    let mut low_disk = cfg.clone();
    low_disk.min_free_disk_bytes = u64::MAX / 2;
    st.films.set_config(low_disk);
    let (_, jd) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_a" })),
    )
    .await;
    let did = jd["id"].as_i64().unwrap();
    let final_d = wait_for_terminal(&app, &alice_tok, did).await;
    assert_eq!(final_d["status"], "failed");
    assert_eq!(final_d["error_code"], "disk_full");

    // 5. Permission revoked mid-queue -> render fails cleanly with `permission_denied`!
    st.films.set_config(cfg.clone());
    st.films.set_test_hold(Some(Duration::from_millis(600)));
    let (_, jp) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&bob_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "source_dir": "/m_b" })),
    )
    .await;
    let pid = jp["id"].as_i64().unwrap();

    // Admin revokes bob's read permission on m_b via explicit deny rule while job is held before fetch.
    let bob_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'bob'")
        .fetch_one(&st.db)
        .await
        .unwrap();
    let (sr_deny, bd) = req(
        &app,
        Method::POST,
        "/api/acl/rules",
        Some(&admin_tok),
        Some(json!({
            "subject": "user",
            "subject_id": bob_id,
            "path": "m_b",
            "allow": [],
            "deny": ["read", "download"]
        })),
    )
    .await;
    assert!(sr_deny.is_success(), "deny rule failed: {bd}");
    st.films.set_test_hold(None);
    let final_p = wait_for_terminal(&app, &bob_tok, pid).await;
    assert_eq!(final_p["status"], "failed");
    assert_eq!(final_p["error_code"], "permission_denied");

    // 6. Photo deleted mid-queue -> fails cleanly with `insufficient_photos` / `photo_not_found`.
    st.films.set_test_hold(Some(Duration::from_millis(600)));
    let alice_20: Vec<String> = (0..20).map(|i| format!("/m_a/p_{i:02}.jpg")).collect();
    let (_, jdel) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "photo_paths": alice_20 })),
    )
    .await;
    let del_id = jdel["id"].as_i64().unwrap();
    // Delete 3 photos right after creation while job is waiting.
    for i in 0..3 {
        std::fs::remove_file(tmp.path().join("mount_a").join(format!("p_{i:02}.jpg"))).unwrap();
    }
    st.films.set_test_hold(None);
    let final_del = wait_for_terminal(&app, &alice_tok, del_id).await;
    assert_eq!(final_del["status"], "failed");
    assert_eq!(final_del["error_code"], "insufficient_photos");

    // 7. 115 / mount cooldown triggers immediate stop without retry (`rate_limited`).
    let m_a = st.vfs.get("m_a").unwrap();
    m_a.runtime
        .record_rate_limited("p115_rate_limited", "115 访问受限，请稍后再试", 120);
    // Restore 3 deleted files first via fs so 20 photos exist.
    let (s_rl, j_rl) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({ "template_id": TEMPLATE_DAILY_FILM, "photo_paths": (3..23).map(|i| format!("/m_a/p_{i:02}.jpg")).collect::<Vec<_>>() })),
    )
    .await;
    assert_eq!(s_rl, StatusCode::CREATED);
    let rl_id = j_rl["id"].as_i64().unwrap();
    let final_rl = wait_for_terminal(&app, &alice_tok, rl_id).await;
    assert_eq!(final_rl["status"], "failed");
    assert_eq!(final_rl["error_code"], "rate_limited");
    assert!(final_rl["error_message"].as_str().unwrap().contains("115"));

    // Verify zero leftover temp dirs after all failures/cancellations!
    let tmp_entries = std::fs::read_dir(cfg.tmp_dir())
        .map(|rd| rd.count())
        .unwrap_or(0);
    assert_eq!(tmp_entries, 0, "temp dir was not cleaned up after failures");
}

#[tokio::test]
async fn film_restart_recovery_requeues_or_fails_running_jobs() {
    let db = connect("sqlite::memory:").await.unwrap();
    let plan = serde_json::to_string(&StoredJobPlan::PendingAutoPick {
        seed: 1,
        template: daily_film_template(),
        music_id: "test_lofi_75".into(),
        candidate_paths: vec![],
        photo_boxes: Default::default(),
        caption_overrides: Default::default(),
        explicit_order: false,
    })
    .unwrap();

    // Job A: stuck in `running` on first attempt -> should be re-queued!
    let id_a: i64 = sqlx::query_scalar(
        "INSERT INTO film_jobs (owner_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, created_at, updated_at)
         VALUES (1, 'A', 'daily_film', 'test_lofi_75', 'running', 'rendering', 0.4, 1, ?, 100, 100) RETURNING id",
    )
    .bind(&plan)
    .fetch_one(&db)
    .await
    .unwrap();

    // Job B: stuck in `running` on second attempt -> should be marked `failed` (`restart_interrupted`)!
    let id_b: i64 = sqlx::query_scalar(
        "INSERT INTO film_jobs (owner_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, created_at, updated_at)
         VALUES (1, 'B', 'daily_film', 'test_lofi_75', 'running', 'rendering', 0.5, 2, ?, 100, 100) RETURNING id",
    )
    .bind(&plan)
    .fetch_one(&db)
    .await
    .unwrap();

    let recovered = recover_interrupted_jobs(&db).await.unwrap();
    assert_eq!(recovered, 2);

    let st_a: (String, String) = sqlx::query_as("SELECT status, stage FROM film_jobs WHERE id = ?")
        .bind(id_a)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(st_a, ("queued".into(), "queued".into()));

    let st_b: (String, Option<String>) =
        sqlx::query_as("SELECT status, error_code FROM film_jobs WHERE id = ?")
            .bind(id_b)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(st_b, ("failed".into(), Some("restart_interrupted".into())));
}

#[tokio::test]
async fn film_rerender_edits_caption_swaps_photo_and_preserves_original() {
    let (_tmp, st, app, _admin_tok, alice_tok, _bob_tok) = setup_app_with_users().await;
    // Pause worker so we can verify plan mutation & source_job_id linkage deterministically.
    st.films.set_test_hold(Some(Duration::from_secs(5)));

    let cands: Vec<AnalyzedPhoto> = (0..22)
        .map(|i| {
            let img = make_synthetic_photo(320, 480, i + 1);
            let (q, dh, hist) = analyze_image_features(&img, false, "");
            AnalyzedPhoto {
                path: format!("/m_a/p_{i:02}.jpg"),
                taken_at: Some(1_700_000_000 + i as i64 * 1800),
                modified_unix: None,
                width: 320,
                height: 480,
                quality_score: q,
                dhash: dh,
                color_hist: hist,
                embedding: None,
                boxes: PhotoBoxes::default(),
                force_frame: false,
                featured: false,
                text_hint: String::new(),
            }
        })
        .collect();
    let tpl = daily_film_template();
    let track = builtin_test_tracks()
        .into_iter()
        .find(|t| t.id == "test_lofi_75")
        .unwrap();
    let built = build_rule_plan(&cands, &tpl, &track, 42, vec![], false).unwrap();
    let plan_json =
        serde_json::to_string(&StoredJobPlan::Materialized(Box::new(built.plan))).unwrap();

    // Lookup alice's user id.
    let alice_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'alice'")
        .fetch_one(&st.db)
        .await
        .unwrap();

    // Insert a completed original job with materialized plan.
    let orig_id: i64 = sqlx::query_scalar(
        "INSERT INTO film_jobs (owner_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, output_path, output_size, duration_secs, width, height, fps, created_at, updated_at)
         VALUES (?, '原版成片', 'daily_film', 'test_lofi_75', 'done', 'done', 1.0, 1, ?, '1/orig.mp4', 1024, 31.2, 1080, 1920, 30.0, 100, 100) RETURNING id",
    )
    .bind(alice_id)
    .bind(&plan_json)
    .fetch_one(&st.db)
    .await
    .unwrap();

    // Rerender: change `title` caption and swap photo[0] to `/m_a/p_23.jpg`.
    let (sr, jr) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({
            "title": "修改后版本",
            "captions": {
                "title": { "text": "改过的新标题", "style": "brush", "color": "coral" }
            },
            "photo_swaps": [
                { "index": 0, "new_path": "/m_a/p_23.jpg" }
            ]
        })),
    )
    .await;
    assert_eq!(sr, StatusCode::CREATED, "rerender failed: {jr}");
    let new_id = jr["id"].as_i64().unwrap();
    assert_eq!(jr["source_job_id"], orig_id);

    let (_, detail) = req(
        &app,
        Method::GET,
        &format!("/api/films/{new_id}"),
        Some(&alice_tok),
        None,
    )
    .await;
    let plan = &detail["plan"];
    assert_eq!(plan["photos"][0]["path"], "/m_a/p_23.jpg");
    let title_cap = plan["captions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "title")
        .unwrap();
    assert_eq!(title_cap["text"], "改过的新标题");
    assert_eq!(title_cap["style"], "brush");
    assert_eq!(title_cap["color"], "coral");

    // Original job is still preserved!
    let (so, _) = req(
        &app,
        Method::GET,
        &format!("/api/films/{orig_id}"),
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(so, StatusCode::OK);

    // Cleanup active rerender job.
    req(
        &app,
        Method::POST,
        &format!("/api/films/{new_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;
}

#[tokio::test]
async fn audio_two_pass_loudnorm_hits_spec_window() {
    use drivehub_api::film::audio::{
        measure_mp4_loudness, prepare_normalized_audio, probe_rendered_video,
        spawn_video_mux_encoder,
    };
    use drivehub_api::film::music::resolve_track;
    use tokio::io::AsyncWriteExt;

    let tmp = TempDir::new().unwrap();
    let track = resolve_track(tmp.path(), tmp.path(), "test_upbeat_120").unwrap();
    let m4a = tmp.path().join("norm.m4a");
    let stats = prepare_normalized_audio("ffmpeg", &track.audio_path, &m4a, 6.0, 2)
        .await
        .expect("two-pass loudnorm should succeed");
    assert!(
        (-16.5..=-13.5).contains(&stats.integrated_lufs),
        "integrated loudness out of window: {}",
        stats.integrated_lufs
    );
    assert!(
        stats.true_peak_dbtp <= -1.0,
        "true peak exceeded -1 dBTP: {}",
        stats.true_peak_dbtp
    );

    // Quick 1-second mux smoke test verifying 1080x1920 @ 30fps H.264 + AAC + faststart.
    let mp4 = tmp.path().join("smoke.mp4");
    let mut child = spawn_video_mux_encoder("ffmpeg", 1080, 1920, 30, &m4a, &mp4, 2).unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let frame = vec![96u8; 1080 * 1920 * 3];
    for _ in 0..30 {
        stdin.write_all(&frame).await.unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().await.unwrap();
    assert!(out.status.success());

    let probed = probe_rendered_video("ffmpeg", &mp4).await.unwrap();
    assert_eq!(probed.width, 1080);
    assert_eq!(probed.height, 1920);
    assert!((probed.fps - 30.0).abs() < 0.1);
    assert!(probed.has_audio);
    let measured = measure_mp4_loudness("ffmpeg", &mp4).await.unwrap();
    assert!(measured.true_peak_dbtp <= -0.8);
}

#[test]
#[ignore = "generates visual proof image when DRIVEHUB_FANCY_SHEET_OUT is set"]
fn generate_six_fancy_styles_showcase() {
    let out_path = std::env::var("DRIVEHUB_FANCY_SHEET_OUT")
        .unwrap_or_else(|_| "/tmp/fancy_styles.png".into());
    let fonts = global_fonts();
    let cases = [
        (
            TextStyle::Serif,
            TextColor::White,
            DecoKind::Wave,
            "文艺宋体：2026年秋·Hello! 饕餮龘靐不缺字，长句自动换行也不出画",
            "serif (文艺宋体)",
        ),
        (
            TextStyle::Cute,
            TextColor::Yellow,
            DecoKind::Sparkle,
            "Q版花字！Day 01-24，笑声与微风都装进来，标点数字全覆盖",
            "cute (Q版花字)",
        ),
        (
            TextStyle::Pop,
            TextColor::Coral,
            DecoKind::Sun,
            "综艺花字 TOP 100%！高能卡点瞬间，躞蹀靐龘一样清晰",
            "pop (综艺花字)",
        ),
        (
            TextStyle::Brush,
            TextColor::White,
            DecoKind::Sun,
            "毛笔大字：山海远行 2026，豪迈落笔·长文案稳稳居中",
            "brush (毛笔)",
        ),
        (
            TextStyle::Hand,
            TextColor::Mint,
            DecoKind::Heart,
            "手写小字 (08:30) 随手记下这一刻，英数 ABC-123 & 生僻字 鬱羼",
            "hand (手写)",
        ),
        (
            TextStyle::Bubble,
            TextColor::White,
            DecoKind::Moon,
            "对话气泡：心里话也要说出来！100分满分，龘靐不显示方框",
            "bubble (气泡)",
        ),
    ];

    let tile_w = 540u32;
    let tile_h = 360u32;
    let mut sheet = RgbImage::new(tile_w * 2, tile_h * 3);

    for (idx, (style, color, deco, text, _label)) in cases.iter().enumerate() {
        let mut frame = vec![0u8; (FILM_WIDTH * FILM_HEIGHT * 3) as usize];
        // Pleasant dark gradient backdrop for clear inspection of strokes, shadows & edges.
        for y in 0..FILM_HEIGHT {
            let ny = y as f32 / FILM_HEIGHT as f32;
            for x in 0..FILM_WIDTH {
                let nx = x as f32 / FILM_WIDTH as f32;
                let off = ((y * FILM_WIDTH + x) * 3) as usize;
                frame[off] = (28.0 + 38.0 * ny + (idx as f32) * 6.0) as u8;
                frame[off + 1] = (36.0 + 26.0 * nx + (5 - idx) as f32 * 5.0) as u8;
                frame[off + 2] = (54.0 + 34.0 * (1.0 - ny)) as u8;
            }
        }

        let cap = PlanCaption {
            id: format!("demo_{idx}"),
            text: (*text).into(),
            style: *style,
            color: *color,
            deco: *deco,
            start_beat: 0.0,
            end_beat: 6.0,
            start_secs: 0.0,
            end_secs: 3.0,
            anchor_x: 540.0,
            anchor_y: 960.0,
            font_size: 92.0,
            tilt_deg: if idx % 2 == 0 { 1.5 } else { -1.5 },
            max_width: 930.0,
            stagger_speed: 0.5,
            is_side_note: false,
        };
        let prep = prepare_captions(&fonts, &[cap], &|_| (None, None, None));
        render_prepared_caption(&fonts, &mut frame, &prep[0], 1.6);

        let full = RgbImage::from_raw(FILM_WIDTH, FILM_HEIGHT, frame).unwrap();
        // Crop central 1080x720 band around the caption and scale cleanly to 540x360.
        let crop = image::imageops::crop_imm(&full, 0, 600, 1080, 720).to_image();
        let tile =
            image::imageops::resize(&crop, tile_w, tile_h, image::imageops::FilterType::Triangle);
        let gx = (idx as u32 % 2) * tile_w;
        let gy = (idx as u32 / 2) * tile_h;
        image::imageops::overlay(&mut sheet, &tile, gx as i64, gy as i64);
    }

    sheet.save(&out_path).unwrap();
    println!("saved 6-style fancy text showcase to {out_path}");
}

async fn wait_for_terminal(app: &axum::Router, tok: &str, job_id: i64) -> Value {
    for _ in 0..200 {
        let (_, d) = req(
            app,
            Method::GET,
            &format!("/api/films/{job_id}"),
            Some(tok),
            None,
        )
        .await;
        let st = d["status"].as_str().unwrap_or("");
        if matches!(st, "done" | "failed" | "cancelled") {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {job_id} did not reach terminal state in time");
}
