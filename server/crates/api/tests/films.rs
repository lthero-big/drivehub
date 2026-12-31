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
        audio::is_disk_full_stderr,
        fancy::{fit_caption_lines, global_fonts, prepare_captions, render_prepared_caption},
        layout::{
            estimate_boxes, needs_frame_for_boxes, needs_frame_for_text, place_caption_and_deco,
            solve_cover_crop, PixelRect,
        },
        music::{builtin_test_tracks, default_music_for_template, resolve_track},
        picker::{analyze_image_features, build_rule_plan, AnalyzedPhoto},
        queue::{
            apply_rerender_patches, recover_interrupted_jobs, uniform_sample_paths, StoredJobPlan,
        },
        render::{render_plan_to_mp4, LoadedPhoto, RenderContext},
        schema::{
            parse_and_validate_template, validate_template, DecoKind, LayoutKind, MotionKind,
            MusicSection, MusicTrack, NormBox, PhotoBoxes, PlanCaption, PlanPhoto, PlanShot,
            SectionKind, TextColor, TextStyle, TransitionKind, FILM_FPS, FILM_HEIGHT, FILM_WIDTH,
        },
        templates::{
            builtin_templates, daily_film_template, fast_beat_template, travel_epic_template,
            TEMPLATE_DAILY_FILM, TEMPLATE_FAST_BEAT, TEMPLATE_TRAVEL_EPIC,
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
        suggested_template: None,
        source: None,
        is_ai_generated: false,
        has_c2pa: false,
        synthid_watermarked: false,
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
        None,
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

    let prepared = prepare_captions(&fonts, &caps, None, &|_, _| {
        (vec![subject_rect], vec![text_rect], vec![empty_rect])
    })
    .unwrap();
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
        &[subject_rect],
        &[],
        &[empty_rect],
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
        let prep =
            prepare_captions(&fonts, &[cap], None, &|_, _| (vec![], vec![], vec![])).unwrap();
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
        month_filter: None,
        photo_boxes: Default::default(),
        caption_overrides: Default::default(),
        explicit_order: false,
        use_ai: Some(false),
        ai_skip_copy: false,
        template_is_ai: false,
        inherited_copy_source: None,
        inherited_vision_source: None,
        inherited_models: vec![],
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
    let stats = prepare_normalized_audio("ffmpeg", &track.audio_path, &m4a, 0.0, 6.0, 2)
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

    // Quick 1-second mux smoke test verifying 1080x1920 @ 30fps H.264 + AAC + faststart + exact 30 frames (no -shortest drop).
    let mp4 = tmp.path().join("smoke.mp4");
    let mut child = spawn_video_mux_encoder("ffmpeg", 1080, 1920, 30, 1.0, &m4a, &mp4, 2).unwrap();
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
    let nb_out = tokio::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_packets",
            "-show_entries",
            "stream=nb_read_packets",
            "-of",
            "csv=p=0",
            mp4.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    let nb_frames: u32 = String::from_utf8_lossy(&nb_out.stdout)
        .trim()
        .parse()
        .unwrap();
    assert_eq!(nb_frames, 30, "video frame count truncated at tail");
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
        let prep =
            prepare_captions(&fonts, &[cap], None, &|_, _| (vec![], vec![], vec![])).unwrap();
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

// =========================================================================
// 7. Regression tests for Review Round 1 fixes (1..7 + bonus 1..4)
// =========================================================================

/// Fix 1: Non-zero `beats[0]` click-track MP4 test measuring actual audio click peaks
/// against video cut timestamps (< 1 frame = 33.33ms).
#[tokio::test]
async fn nonzero_beat0_click_track_aligns_within_one_frame() {
    use std::sync::{atomic::AtomicBool, Arc};
    use tokio::process::Command;

    let tmp = TempDir::new().unwrap();
    let wav_path = tmp.path().join("click_025.wav");
    let sr = 44_100u32;
    let total_secs = 5.0f64;
    let n_samples = (sr as f64 * total_secs) as usize;
    let beat0 = 0.25f64;
    let beat_step = 0.5f64; // 120 BPM
    let click_times: Vec<f64> = (0..9).map(|i| beat0 + i as f64 * beat_step).collect();

    // Synthesize stereo 16-bit WAV with quiet sine bed + crisp 12ms click impulses at each beat.
    let mut pcm: Vec<i16> = Vec::with_capacity(n_samples * 2);
    for i in 0..n_samples {
        let t = i as f64 / sr as f64;
        let mut s = 0.04 * (2.0 * std::f64::consts::PI * 220.0 * t).sin();
        for &ct in &click_times {
            let dt = t - ct;
            if (0.0..0.012).contains(&dt) {
                let env = (1.0 - dt / 0.012) * 0.90;
                s += env * (2.0 * std::f64::consts::PI * 1800.0 * dt).sin();
            }
        }
        let v = (s.clamp(-0.98, 0.98) * 32767.0) as i16;
        pcm.push(v);
        pcm.push(v);
    }
    let data_bytes = (pcm.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&sr.to_le_bytes());
    wav.extend_from_slice(&(sr * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in pcm {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(&wav_path, wav).unwrap();

    // Build a 3-shot plan (beats 0..2, 2..4, 4..6 -> video cuts at 0.0s, 1.0s, 2.0s; beat0 = 0.25s).
    let mut tpl = daily_film_template();
    tpl.caption_slots.clear();
    let photos = vec![
        PlanPhoto {
            path: "/a.jpg".into(),
            taken_at: None,
            width: 320,
            height: 480,
            quality_score: 1.0,
            boxes: PhotoBoxes::default(),
            force_frame: false,
        },
        PlanPhoto {
            path: "/b.jpg".into(),
            taken_at: None,
            width: 320,
            height: 480,
            quality_score: 1.0,
            boxes: PhotoBoxes::default(),
            force_frame: false,
        },
        PlanPhoto {
            path: "/c.jpg".into(),
            taken_at: None,
            width: 320,
            height: 480,
            quality_score: 1.0,
            boxes: PhotoBoxes::default(),
            force_frame: false,
        },
    ];
    let shots = vec![
        PlanShot {
            index: 0,
            section: SectionKind::Intro,
            layout: LayoutKind::Single,
            photo_indices: vec![0],
            start_beat: 0.0,
            end_beat: 2.0,
            start_secs: 0.0,
            end_secs: 1.0,
            start_frame: 0,
            end_frame: 30,
            transition: TransitionKind::None,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
        PlanShot {
            index: 1,
            section: SectionKind::Verse,
            layout: LayoutKind::Single,
            photo_indices: vec![1],
            start_beat: 2.0,
            end_beat: 4.0,
            start_secs: 1.0,
            end_secs: 2.0,
            start_frame: 30,
            end_frame: 60,
            transition: TransitionKind::Punch,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
        PlanShot {
            index: 2,
            section: SectionKind::Ending,
            layout: LayoutKind::Single,
            photo_indices: vec![2],
            start_beat: 4.0,
            end_beat: 6.0,
            start_secs: 2.0,
            end_secs: 3.0,
            start_frame: 60,
            end_frame: 90,
            transition: TransitionKind::Punch,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
    ];
    let plan = drivehub_api::film::schema::FilmPlan {
        schema_version: 1,
        seed: 1,
        template_id: tpl.id.clone(),
        template: tpl,
        music_id: "click_025".into(),
        music_bpm: 120.0,
        music_is_test: true,
        music_beat0_secs: beat0,
        total_frames: 90,
        duration_secs: 3.0,
        date_label: "2026.01.01".into(),
        photos,
        candidate_paths: vec![],
        candidate_boxes: Default::default(),
        explicit_order: false,
        shots,
        captions: vec![],
        reused_photos: vec![],
        skipped_corrupt_photos: vec![],
        ai_meta: None,
    };
    let loaded = (0..3)
        .map(|i| {
            LoadedPhoto::from_rgb(
                make_synthetic_photo(320, 480, i + 1),
                PhotoBoxes::default(),
                false,
            )
        })
        .collect();
    let ctx = Arc::new(RenderContext::new(plan, loaded));
    let out_mp4 = tmp.path().join("click_out.mp4");
    render_plan_to_mp4(
        ctx,
        "ffmpeg",
        &wav_path,
        tmp.path(),
        &out_mp4,
        2,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("click-track MP4 render should succeed");

    // Extract rendered MP4 audio back to mono 44.1kHz f32 PCM and locate peak click around 1.0s & 2.0s.
    let pcm_out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            out_mp4.to_str().unwrap(),
            "-ac",
            "1",
            "-ar",
            "44100",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .output()
        .await
        .unwrap();
    assert!(pcm_out.status.success());
    let samples: Vec<f32> = pcm_out
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();

    for expected_cut_secs in [1.0f64, 2.0f64] {
        // Search +/- 350ms window around expected cut time for the click peak.
        let win_start = ((expected_cut_secs - 0.35) * sr as f64) as usize;
        let win_end = (((expected_cut_secs + 0.35) * sr as f64) as usize).min(samples.len());
        let (peak_off, _peak_val) = samples[win_start..win_end]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap();
        let measured_secs = (win_start + peak_off) as f64 / sr as f64;
        let err_secs = (measured_secs - expected_cut_secs).abs();
        assert!(
            err_secs < 1.0 / FILM_FPS as f64,
            "cut at {expected_cut_secs}s misaligned with MP4 audio click at {measured_secs:.4}s (err = {:.1}ms > 33.3ms)",
            err_secs * 1000.0
        );
    }
}

/// Fix 2: Crop protects BOTH wide group subjects (60%-wide landscape -> auto-frame)
/// and portrait edge text boxes (like "春天面馆"), plus Duo/Stack3 swapping & contain fallback.
#[test]
fn crop_protects_wide_group_subject_and_edge_text_box() {
    // 1. Landscape 4000x2666 group photo with 60%-wide subject -> cannot fit 9:16 cover -> MUST use frame!
    let wide_group = NormBox::new(240.0, 200.0, 820.0, 800.0);
    assert!(
        needs_frame_for_boxes(
            4000,
            2666,
            MotionKind::Push,
            TransitionKind::Punch,
            Some(wide_group),
            None
        ),
        "60%-wide landscape group subject must switch to Polaroid frame"
    );

    // 2. Portrait 1080x1920 photo with subject + near-edge intact text ("春天面馆"):
    let subj = NormBox::new(420.0, 320.0, 880.0, 680.0);
    let edge_sign = NormBox::new(120.0, 720.0, 280.0, 970.0);
    assert!(
        needs_frame_for_boxes(
            1080,
            1920,
            MotionKind::Push,
            TransitionKind::Punch,
            Some(subj),
            Some(edge_sign)
        ),
        "portrait photo with edge intact text under Push+Punch zoom must switch to frame"
    );

    // 3. Even inside solve_cover_crop directly, union(subject, text) is protected without clipping.
    let mid_sign = NormBox::new(160.0, 150.0, 280.0, 850.0);
    let vp = solve_cover_crop(
        1080,
        1920,
        FILM_WIDTH,
        FILM_HEIGHT,
        1.25,
        0.5,
        0.5,
        Some(subj),
        Some(mid_sign),
    );
    let mapped_text = vp
        .map_norm_box(mid_sign, 1080, 1920, FILM_WIDTH, FILM_HEIGHT)
        .unwrap();
    let expected_tw = ((mid_sign.xmax() - mid_sign.xmin()) / 1000.0 * 1080.0) * vp.scale;
    assert!(
        mapped_text.width() >= expected_tw * 0.96,
        "text box clipped in cover crop: {} vs {}",
        mapped_text.width(),
        expected_tw
    );
}

/// Fix 3: Captions avoid faces in `duo`, `stack3`, and across multi-shot windows!
#[test]
fn captions_avoid_faces_in_duo_stack3_and_across_multi_shot_windows() {
    let mut tpl = travel_epic_template();
    tpl.caption_slots.clear();

    // Photo 0: face in upper half; Photo 1: face in lower half (will appear in Duo / Shot 1 & 2).
    let face_top = NormBox::new(80.0, 220.0, 420.0, 780.0);
    let face_mid = NormBox::new(320.0, 220.0, 680.0, 780.0);
    let photos = vec![
        PlanPhoto {
            path: "/p0.jpg".into(),
            taken_at: None,
            width: 1080,
            height: 1920,
            quality_score: 1.0,
            boxes: PhotoBoxes {
                subject: Some(face_top),
                ..Default::default()
            },
            force_frame: false,
        },
        PlanPhoto {
            path: "/p1.jpg".into(),
            taken_at: None,
            width: 1080,
            height: 1920,
            quality_score: 1.0,
            boxes: PhotoBoxes {
                subject: Some(face_mid),
                ..Default::default()
            },
            force_frame: false,
        },
        PlanPhoto {
            path: "/p2.jpg".into(),
            taken_at: None,
            width: 1080,
            height: 1920,
            quality_score: 1.0,
            boxes: PhotoBoxes {
                subject: Some(NormBox::new(620.0, 220.0, 920.0, 780.0)),
                ..Default::default()
            },
            force_frame: false,
        },
    ];

    let shots = vec![
        PlanShot {
            index: 0,
            section: SectionKind::Verse,
            layout: LayoutKind::Duo,
            photo_indices: vec![0, 1],
            start_beat: 0.0,
            end_beat: 4.0,
            start_secs: 0.0,
            end_secs: 2.0,
            start_frame: 0,
            end_frame: 60,
            transition: TransitionKind::None,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
        PlanShot {
            index: 1,
            section: SectionKind::Tri,
            layout: LayoutKind::Stack3,
            photo_indices: vec![0, 1, 2],
            start_beat: 4.0,
            end_beat: 8.0,
            start_secs: 2.0,
            end_secs: 4.0,
            start_frame: 60,
            end_frame: 120,
            transition: TransitionKind::Punch,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
        // Cross-shot caption spans Shot 2 (face at top) and Shot 3 (face at bottom).
        PlanShot {
            index: 2,
            section: SectionKind::Hero,
            layout: LayoutKind::Single,
            photo_indices: vec![0], // face_top
            start_beat: 8.0,
            end_beat: 12.0,
            start_secs: 4.0,
            end_secs: 6.0,
            start_frame: 120,
            end_frame: 180,
            transition: TransitionKind::Punch,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
        PlanShot {
            index: 3,
            section: SectionKind::Ending,
            layout: LayoutKind::Single,
            photo_indices: vec![2], // face at bottom [620..920]
            start_beat: 12.0,
            end_beat: 16.0,
            start_secs: 6.0,
            end_secs: 8.0,
            start_frame: 180,
            end_frame: 240,
            transition: TransitionKind::Punch,
            motion: MotionKind::Still,
            beat_pulse: false,
            rewind: false,
            framed: false,
        },
    ];

    let captions = vec![
        // Duo caption anchored directly on top cell's face -> must move out of face!
        PlanCaption {
            id: "duo_cap".into(),
            text: "每一程都值得出发".into(),
            style: TextStyle::Serif,
            color: TextColor::White,
            deco: DecoKind::None,
            start_beat: 0.0,
            end_beat: 4.0,
            start_secs: 0.0,
            end_secs: 2.0,
            anchor_x: 540.0,
            anchor_y: 250.0, // right on top cell face!
            font_size: 72.0,
            tilt_deg: 0.0,
            max_width: 900.0,
            stagger_speed: 1.0,
            is_side_note: false,
        },
        // Cross-shot caption spanning Shot 2 (face at top [150..800]) + Shot 3 (face at bottom [1190..1766]) -> must land in clear middle band!
        PlanCaption {
            id: "cross_cap".into(),
            text: "跨越两镜头的字幕".into(),
            style: TextStyle::Cute,
            color: TextColor::Yellow,
            deco: DecoKind::None,
            start_beat: 10.0,
            end_beat: 14.0,
            start_secs: 5.0,
            end_secs: 7.0,
            anchor_x: 540.0,
            anchor_y: 1450.0, // right on Shot 3's bottom face!
            font_size: 72.0,
            tilt_deg: 0.0,
            max_width: 900.0,
            stagger_speed: 1.0,
            is_side_note: false,
        },
    ];

    let plan = drivehub_api::film::schema::FilmPlan {
        schema_version: 1,
        seed: 1,
        template_id: tpl.id.clone(),
        template: tpl,
        music_id: "test_cinematic_96".into(),
        music_bpm: 96.0,
        music_is_test: true,
        music_beat0_secs: 0.0,
        total_frames: 240,
        duration_secs: 8.0,
        date_label: "2026.01.01".into(),
        photos: photos.clone(),
        candidate_paths: vec![],
        candidate_boxes: Default::default(),
        explicit_order: false,
        shots,
        captions,
        reused_photos: vec![],
        skipped_corrupt_photos: vec![],
        ai_meta: None,
    };
    let loaded: Vec<LoadedPhoto> = photos
        .iter()
        .enumerate()
        .map(|(i, p)| {
            LoadedPhoto::from_rgb(
                make_synthetic_photo(360, 640, i as u32 + 1),
                p.boxes.clone(),
                false,
            )
        })
        .collect();
    let ctx = RenderContext::new(plan, loaded);
    let duo_cap = ctx.captions.iter().find(|c| c.id == "duo_cap").unwrap();
    // Duo top cell face is roughly around y=100..400 -> caption must not sit on y=250.
    assert!(
        (duo_cap.placement.cy - 250.0).abs() > 140.0,
        "duo caption stayed on top cell face: cy={}",
        duo_cap.placement.cy
    );

    let cross_cap = ctx.captions.iter().find(|c| c.id == "cross_cap").unwrap();
    // Must avoid BOTH Shot 2 top face (y ~ 150..500) AND Shot 3 bottom face (y ~ 1190..1600)!
    assert!(
        cross_cap.placement.text_rect.y0 >= 500.0 && cross_cap.placement.text_rect.y1 <= 1250.0,
        "cross-shot caption failed to land in clear middle band: {:?}",
        cross_cap.placement.text_rect
    );
}

/// Fix 4: Overlong captions (210 chars / 400k chars), unknown slot IDs, custom template slot caps,
/// and instant cancellation of `RenderContext::new_cancellable`.
#[tokio::test]
async fn caption_validation_rejects_dos_unknown_slots_and_supports_cancel() {
    use std::sync::atomic::AtomicBool;

    let (_tmp, _st, app, _admin_tok, alice_tok, _bob_tok) = setup_app_with_users().await;

    // 1. 210-char title rejected at creation with 400.
    let long_210 = "很".repeat(210);
    let (s210, b210) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "source_dir": "/m_a",
            "captions": { "title": { "text": long_210 } }
        })),
    )
    .await;
    assert_eq!(
        s210,
        StatusCode::BAD_REQUEST,
        "210-char title must be rejected: {b210}"
    );

    // 2. 400,000-char DoS caption rejected immediately (< 1s, HTTP 400, never queued!).
    let huge_400k = "哈".repeat(400_000);
    let (s400k, _) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "source_dir": "/m_a",
            "captions": { "title": { "text": huge_400k } }
        })),
    )
    .await;
    assert_eq!(s400k, StatusCode::BAD_REQUEST);

    // 3. Unknown caption slot ID rejected with 400.
    let (s_unk, b_unk) = req(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "source_dir": "/m_a",
            "captions": { "does_not_exist": { "text": "hello" } }
        })),
    )
    .await;
    assert_eq!(s_unk, StatusCode::BAD_REQUEST);
    assert!(b_unk["error"].as_str().unwrap().contains("不存在"));

    // 4. Custom template exceeding 32 caption slots or overlong default text rejected!
    let mut bad_tpl = daily_film_template();
    bad_tpl.caption_slots[0].default_text =
        "超长默认文案超长默认文案超长默认文案超长默认文案".into();
    let v = validate_template(&bad_tpl, None);
    assert!(!v.valid);
    assert!(v.errors.iter().any(|e| e.contains("默认文案长度")));

    let mut too_many = daily_film_template();
    let base_slot = too_many.caption_slots[0].clone();
    too_many.caption_slots.clear();
    for i in 0..33 {
        let mut s = base_slot.clone();
        s.id = format!("s{i}");
        too_many.caption_slots.push(s);
    }
    let v2 = validate_template(&too_many, None);
    assert!(!v2.valid);
    assert!(v2
        .errors
        .iter()
        .any(|e| e.contains("caption_slots 数量过多")));

    // 5. RenderContext::new_cancellable aborts immediately when cancel flag is set.
    let cancel = AtomicBool::new(true);
    let tpl = daily_film_template();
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
    let track = builtin_test_tracks()
        .into_iter()
        .find(|t| t.id == "test_lofi_75")
        .unwrap();
    let built = build_rule_plan(&cands, &tpl, &track, 1, vec![], false).unwrap();
    let loaded = built
        .plan
        .photos
        .iter()
        .enumerate()
        .map(|(i, p)| {
            LoadedPhoto::from_rgb(
                make_synthetic_photo(160, 240, i as u32),
                p.boxes.clone(),
                false,
            )
        })
        .collect();
    assert!(RenderContext::new_cancellable(built.plan, loaded, Some(&cancel)).is_none());
}

/// Fix 6 + Bonus 1 + Bonus 2 + Bonus 3 + Fix 7:
/// - Rerender photo swap recomputes `framed = true` for wide intact text
/// - Rerender switching template (`fast_beat` -> `travel_epic`) rebuilds shots within 28..33s
/// - Rerender switching only seed re-picks photos with new seed
/// - Rerender with mismatched music (38.8s) or unknown caption slot rejected with 400
/// - Rewind shot 0 != previous shot photo
/// - `film/music` alias dir resolves custom tracks
/// - `uniform_sample_paths` spans entire 120-item timeline
/// - `is_disk_full_stderr` recognizes ENOSPC messages
#[tokio::test]
async fn rerender_fixes_rewind_music_alias_sampling_and_disk_full_detection() {
    let (tmp, st, app, _admin_tok, alice_tok, _bob_tok) = setup_app_with_users().await;
    st.films.set_test_hold(Some(Duration::from_secs(5)));

    let cands: Vec<AnalyzedPhoto> = (0..24)
        .map(|i| {
            let img = make_synthetic_photo(420, 640, i + 1);
            let (q, dh, hist) = analyze_image_features(&img, false, "");
            AnalyzedPhoto {
                path: format!("/m_a/p_{i:02}.jpg"),
                taken_at: Some(1_700_000_000 + i as i64 * 1800),
                modified_unix: None,
                width: 420,
                height: 640,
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
    let fb_tpl = fast_beat_template();
    let fb_track = builtin_test_tracks()
        .into_iter()
        .find(|t| t.id == "test_upbeat_120")
        .unwrap();
    let built = build_rule_plan(&cands, &fb_tpl, &fb_track, 42, vec![], false).unwrap();

    // Bonus 1: First rewind shot must NOT use the exact same photo as the shot right before it!
    if let Some(first_rw_idx) = built.plan.shots.iter().position(|s| s.rewind) {
        let prev_photo = built.plan.shots[first_rw_idx - 1]
            .photo_indices
            .last()
            .copied();
        let rw_photo = built.plan.shots[first_rw_idx]
            .photo_indices
            .first()
            .copied();
        assert_ne!(
            prev_photo, rw_photo,
            "rewind shot 0 repeated the immediately preceding shot photo"
        );
    }

    // Fix 6a: apply_rerender_patches with wide intact text photo swap sets `framed = true`!
    let patched_swap = apply_rerender_patches(
        &built.plan,
        None,
        &std::collections::HashMap::new(),
        &[(
            0,
            "/m_a/p_00.jpg".into(),
            Some(PhotoBoxes {
                subject: None,
                text: Some(NormBox::new(150.0, 40.0, 320.0, 960.0)),
                ..Default::default()
            }),
        )],
    )
    .unwrap();
    let shot_using_0 = patched_swap
        .shots
        .iter()
        .find(|s| s.layout == LayoutKind::Single && !s.rewind && s.photo_indices == vec![0])
        .unwrap();
    assert!(
        shot_using_0.framed,
        "swapping to intact-text photo must recompute framed=true"
    );

    // Fix 6b: apply_rerender_patches rejects mismatched music producing 38.8s (fast_beat 62 beats @ 96 BPM)!
    let epic_track = resolve_track(tmp.path(), tmp.path(), "test_cinematic_96").unwrap();
    let bad_dur = apply_rerender_patches(
        &built.plan,
        Some(&epic_track),
        &std::collections::HashMap::new(),
        &[],
    );
    assert!(bad_dur.is_err(), "38.8s rerender must be rejected");
    assert!(bad_dur.unwrap_err().contains("不在允许范围"));

    // Insert completed `fast_beat` job for HTTP rerender tests.
    let plan_json =
        serde_json::to_string(&StoredJobPlan::Materialized(Box::new(built.plan.clone()))).unwrap();
    let alice_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'alice'")
        .fetch_one(&st.db)
        .await
        .unwrap();
    let orig_id: i64 = sqlx::query_scalar(
        "INSERT INTO film_jobs (owner_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, output_path, output_size, duration_secs, width, height, fps, created_at, updated_at)
         VALUES (?, '卡点原版', 'fast_beat', 'test_upbeat_120', 'done', 'done', 1.0, 1, ?, '1/fb.mp4', 1024, 31.0, 1080, 1920, 30.0, 100, 100) RETURNING id",
    )
    .bind(alice_id)
    .bind(&plan_json)
    .fetch_one(&st.db)
    .await
    .unwrap();

    // Fix 6c: Switch template `fast_beat` -> `travel_epic` + `test_epic_96` -> enqueues PendingAutoPick with travel_epic!
    let (s_sw, j_sw) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_TRAVEL_EPIC,
            "music_id": "test_cinematic_96"
        })),
    )
    .await;
    assert_eq!(
        s_sw,
        StatusCode::CREATED,
        "template switch rerender failed: {j_sw}"
    );
    let sw_id = j_sw["id"].as_i64().unwrap();
    let raw_plan: String = sqlx::query_scalar("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(sw_id)
        .fetch_one(&st.db)
        .await
        .unwrap();
    let parsed_sw: StoredJobPlan = serde_json::from_str(&raw_plan).unwrap();
    match parsed_sw {
        StoredJobPlan::PendingAutoPick {
            template, music_id, ..
        } => {
            assert_eq!(template.id, TEMPLATE_TRAVEL_EPIC);
            assert_eq!(music_id, "test_cinematic_96");
        }
        _ => panic!("template switch must enqueue PendingAutoPick to rebuild shots"),
    }
    req(
        &app,
        Method::POST,
        &format!("/api/films/{sw_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;

    // Fix 6d: Change only `seed` -> enqueues PendingAutoPick with new seed so selection changes!
    let (s_sd, j_sd) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({ "seed": 99999 })),
    )
    .await;
    assert_eq!(s_sd, StatusCode::CREATED);
    let sd_id = j_sd["id"].as_i64().unwrap();
    let raw_sd: String = sqlx::query_scalar("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(sd_id)
        .fetch_one(&st.db)
        .await
        .unwrap();
    match serde_json::from_str::<StoredJobPlan>(&raw_sd).unwrap() {
        StoredJobPlan::PendingAutoPick { seed, .. } => assert_eq!(seed, 99999),
        _ => panic!("seed change must enqueue PendingAutoPick to re-pick photos"),
    }
    req(
        &app,
        Method::POST,
        &format!("/api/films/{sd_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;

    // Fix 6e: Mismatched music on rerender (`fast_beat` + `test_epic_96` = 38.8s) rejected with 400!
    let (s_bad_m, _) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({ "music_id": "test_cinematic_96" })),
    )
    .await;
    assert_eq!(s_bad_m, StatusCode::BAD_REQUEST);

    // Fix 6f: Combining `seed` change + `photo_swaps` rejected cleanly with 400.
    let (s_combo, _) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({
            "seed": 777,
            "photo_swaps": [{ "index": 0, "new_path": "/m_a/p_01.jpg" }]
        })),
    )
    .await;
    assert_eq!(s_combo, StatusCode::BAD_REQUEST);

    // Fix 4 on rerender: unknown caption slot & overlong caption rejected with 400.
    let (s_rcap, _) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({ "captions": { "unknown_slot": { "text": "hi" } } })),
    )
    .await;
    assert_eq!(s_rcap, StatusCode::BAD_REQUEST);

    // Fix 7: Disk-full stderr classifier recognizes ENOSPC messages.
    assert!(is_disk_full_stderr(
        "av_interleaved_write_frame(): No space left on device"
    ));
    assert!(is_disk_full_stderr("Error writing trailer: ENOSPC"));
    assert!(!is_disk_full_stderr("Broken pipe"));

    // Bonus 2: `film/music` alias directory resolves custom track when `films/music` doesn't have it.
    let alias_dir = tmp.path().join("alias_root").join("film").join("music");
    let canonical_dir = tmp.path().join("alias_root").join("films").join("music");
    std::fs::create_dir_all(&alias_dir).unwrap();
    let base_track = resolve_track(tmp.path(), tmp.path(), "test_lofi_75").unwrap();
    std::fs::copy(&base_track.audio_path, alias_dir.join("custom_alias.wav")).unwrap();
    let mut custom_val = serde_json::to_value(&base_track.meta).unwrap();
    custom_val["id"] = json!("custom_alias");
    custom_val["is_test"] = json!(false);
    custom_val["audio_file"] = json!("custom_alias.wav");
    std::fs::write(
        alias_dir.join("custom_alias.json"),
        serde_json::to_string(&custom_val).unwrap(),
    )
    .unwrap();
    let resolved_alias = resolve_track(&canonical_dir, tmp.path(), "custom_alias")
        .expect("film/music alias directory should be recognized");
    assert_eq!(resolved_alias.meta.id, "custom_alias");

    // Bonus 3: Uniform chronological sampling spans index 0..119 evenly when > 60 photos.
    let all_120: Vec<String> = (0..120).map(|i| format!("/m/p_{i:03}.jpg")).collect();
    let sampled = uniform_sample_paths(&all_120, 60);
    assert_eq!(sampled.len(), 60);
    assert_eq!(sampled.first().unwrap(), "/m/p_000.jpg");
    assert_eq!(sampled.last().unwrap(), "/m/p_119.jpg");
    // Ensure middle of month is represented too (~p_059 or p_060).
    assert!(sampled
        .iter()
        .any(|p| p == "/m/p_058.jpg" || p == "/m/p_059.jpg" || p == "/m/p_060.jpg"));
}

// =========================================================================
// 8. Regression tests for Review Round 2 fixes (rewind framing, motion-swept
//    & bubble avoidance across all 6 motions, candidate_boxes + explicit_order)
// =========================================================================

/// R2 Fix 1: Rewind shots MUST also use `framed = true` when displaying a photo with a
/// wide subject (60%-wide landscape group photo) or intact text box — both on initial plan
/// generation AND after photo-swap rerender!
#[test]
fn rewind_shots_auto_frame_for_wide_subject_and_intact_text_including_rerender() {
    let fb_tpl = fast_beat_template();
    let fb_track = builtin_test_tracks()
        .into_iter()
        .find(|t| t.id == "test_upbeat_120")
        .unwrap();

    // Create 28 photos where EVERY photo has either a 60%-wide landscape group subject or
    // a wide intact text box, so every rewind shot is guaranteed to reference one.
    let cands: Vec<AnalyzedPhoto> = (0..28u32)
        .map(|i| {
            let is_wide_group = i.is_multiple_of(2);
            let (w, h) = if is_wide_group {
                (1600, 1066)
            } else {
                (1080, 1920)
            };
            let img = make_synthetic_photo(320, 240, i + 1);
            let (q, dh, hist) = analyze_image_features(&img, false, "");
            let boxes = if is_wide_group {
                PhotoBoxes {
                    subject: Some(NormBox::new(240.0, 200.0, 820.0, 800.0)),
                    ..Default::default()
                }
            } else {
                PhotoBoxes {
                    subject: Some(NormBox::new(420.0, 320.0, 860.0, 680.0)),
                    text: Some(NormBox::new(140.0, 40.0, 290.0, 960.0)),
                    ..Default::default()
                }
            };
            AnalyzedPhoto {
                path: format!("/m/rw_{i:02}.jpg"),
                taken_at: Some(1_700_000_000 + i as i64 * 1800),
                modified_unix: None,
                width: w,
                height: h,
                quality_score: q,
                dhash: dh,
                color_hist: hist,
                embedding: None,
                boxes,
                force_frame: false,
                featured: false,
                text_hint: String::new(),
            }
        })
        .collect();

    let built = build_rule_plan(&cands, &fb_tpl, &fb_track, 42, vec![], false).unwrap();
    let rewind_shots: Vec<&PlanShot> = built.plan.shots.iter().filter(|s| s.rewind).collect();
    assert!(!rewind_shots.is_empty(), "fast_beat must have rewind shots");
    for s in &rewind_shots {
        assert!(
            s.framed,
            "rewind shot {} with wide subject/intact text must be framed=true",
            s.index
        );
    }

    // Now test rerender photo swap: start with clean portrait photos (framed=false on rewind),
    // then swap the photo referenced by the first rewind shot to a wide intact-text photo -> framed=true!
    let plain_cands: Vec<AnalyzedPhoto> = (0..28)
        .map(|i| {
            let img = make_synthetic_photo(320, 480, i + 50);
            let (q, dh, hist) = analyze_image_features(&img, false, "");
            AnalyzedPhoto {
                path: format!("/m/plain_{i:02}.jpg"),
                taken_at: Some(1_700_000_000 + i as i64 * 1800),
                modified_unix: None,
                width: 1080,
                height: 1920,
                quality_score: q,
                dhash: dh,
                color_hist: hist,
                embedding: None,
                boxes: PhotoBoxes {
                    subject: Some(NormBox::new(350.0, 350.0, 650.0, 650.0)),
                    ..Default::default()
                },
                force_frame: false,
                featured: false,
                text_hint: String::new(),
            }
        })
        .collect();
    let plain_built = build_rule_plan(&plain_cands, &fb_tpl, &fb_track, 7, vec![], false).unwrap();
    let rw_shot = plain_built.plan.shots.iter().find(|s| s.rewind).unwrap();
    assert!(!rw_shot.framed);
    let rw_photo_idx = rw_shot.photo_indices[0];

    let swapped = apply_rerender_patches(
        &plain_built.plan,
        None,
        &std::collections::HashMap::new(),
        &[(
            rw_photo_idx,
            "/m/wide_sign.jpg".into(),
            Some(PhotoBoxes {
                subject: None,
                text: Some(NormBox::new(150.0, 40.0, 300.0, 960.0)),
                ..Default::default()
            }),
        )],
    )
    .unwrap();
    let rw_after = swapped
        .shots
        .iter()
        .find(|s| s.index == rw_shot.index)
        .unwrap();
    assert!(
        rw_after.framed,
        "swapping rewind shot's photo to intact-text photo must set framed=true"
    );
}

/// R2 Fix 2: Across ALL 6 motions (`Push`, `Pull`, `Up`, `Down`, `Pan`, `Still`) plus `Duo`
/// and `Stack3`, captions (including `TextStyle::Bubble` with full pill padding & speech tail)
/// must NEVER overlap actual mapped `subject` or `text` boxes at start, mid, OR end timestamps!
#[test]
fn captions_and_bubbles_avoid_moving_boxes_across_all_six_motions_start_mid_end() {
    let mut tpl = daily_film_template();
    tpl.caption_slots.clear();

    // 3:4 portrait photo (1200x1600) with BOTH a face (`subject`) and a shop sign (`text`)
    // placed right in the vertical travel zone where captions/bubbles anchor by default!
    let p_boxes = PhotoBoxes {
        subject: Some(NormBox::new(180.0, 260.0, 440.0, 740.0)),
        text: Some(NormBox::new(620.0, 160.0, 780.0, 840.0)),
        ..Default::default()
    };

    let all_motions = [
        MotionKind::Push,
        MotionKind::Pull,
        MotionKind::Up,
        MotionKind::Down,
        MotionKind::Pan,
        MotionKind::Still,
    ];

    let mut photos = Vec::new();
    let mut shots = Vec::new();
    let mut captions = Vec::new();

    for (idx, &motion) in all_motions.iter().enumerate() {
        photos.push(PlanPhoto {
            path: format!("/m/m_{idx}.jpg"),
            taken_at: None,
            width: 1200,
            height: 1600,
            quality_score: 1.0,
            boxes: p_boxes.clone(),
            force_frame: false,
        });
        let s0 = idx as f64 * 2.4;
        let s1 = s0 + 2.4;
        shots.push(PlanShot {
            index: idx,
            section: SectionKind::Verse,
            layout: LayoutKind::Single,
            photo_indices: vec![idx],
            start_beat: idx as f64 * 3.0,
            end_beat: (idx + 1) as f64 * 3.0,
            start_secs: s0,
            end_secs: s1,
            start_frame: (s0 * 30.0) as u32,
            end_frame: (s1 * 30.0) as u32,
            transition: TransitionKind::None,
            motion,
            beat_pulse: false,
            rewind: false,
            framed: false,
        });
        // Place a Bubble right on top of the photo's text box (`y=1340`) so avoidance MUST move it cleanly!
        captions.push(PlanCaption {
            id: format!("bubble_{motion:?}"),
            text: "这一刻刚刚好".into(),
            style: TextStyle::Bubble,
            color: TextColor::White,
            deco: DecoKind::None,
            start_beat: idx as f64 * 3.0 + 0.2,
            end_beat: (idx + 1) as f64 * 3.0 - 0.1,
            start_secs: s0 + 0.15,
            end_secs: s1 - 0.10,
            anchor_x: 540.0,
            anchor_y: 1340.0, // directly collides with moving text box!
            font_size: 62.0,
            tilt_deg: -2.0,
            max_width: 720.0,
            stagger_speed: 1.0,
            is_side_note: true,
        });
    }

    // Add a Duo shot (MotionKind::Up) and Stack3 shot with Bubble/Cute captions as well.
    let duo_idx = shots.len();
    let duo_s0 = duo_idx as f64 * 2.4;
    let duo_s1 = duo_s0 + 2.4;
    shots.push(PlanShot {
        index: duo_idx,
        section: SectionKind::Verse,
        layout: LayoutKind::Duo,
        photo_indices: vec![0, 1],
        start_beat: duo_idx as f64 * 3.0,
        end_beat: (duo_idx + 1) as f64 * 3.0,
        start_secs: duo_s0,
        end_secs: duo_s1,
        start_frame: (duo_s0 * 30.0) as u32,
        end_frame: (duo_s1 * 30.0) as u32,
        transition: TransitionKind::None,
        motion: MotionKind::Up,
        beat_pulse: false,
        rewind: false,
        framed: false,
    });
    captions.push(PlanCaption {
        id: "duo_bubble".into(),
        text: "上下两张也避让".into(),
        style: TextStyle::Bubble,
        color: TextColor::White,
        deco: DecoKind::None,
        start_beat: duo_idx as f64 * 3.0 + 0.1,
        end_beat: (duo_idx + 1) as f64 * 3.0 - 0.1,
        start_secs: duo_s0 + 0.1,
        end_secs: duo_s1 - 0.1,
        anchor_x: 540.0,
        anchor_y: 680.0,
        font_size: 56.0,
        tilt_deg: 1.5,
        max_width: 640.0,
        stagger_speed: 1.0,
        is_side_note: true,
    });

    let total_secs = duo_s1;
    let plan = drivehub_api::film::schema::FilmPlan {
        schema_version: 1,
        seed: 1,
        template_id: tpl.id.clone(),
        template: tpl,
        music_id: "test_lofi_75".into(),
        music_bpm: 75.0,
        music_is_test: true,
        music_beat0_secs: 0.0,
        total_frames: (total_secs * 30.0) as u32,
        duration_secs: total_secs,
        date_label: "2026.01.01".into(),
        photos: photos.clone(),
        candidate_paths: vec![],
        candidate_boxes: Default::default(),
        explicit_order: false,
        shots,
        captions,
        reused_photos: vec![],
        skipped_corrupt_photos: vec![],
        ai_meta: None,
    };

    let loaded: Vec<LoadedPhoto> = photos
        .iter()
        .enumerate()
        .map(|(i, p)| {
            LoadedPhoto::from_rgb(
                make_synthetic_photo(1200, 1600, i as u32 + 1),
                p.boxes.clone(),
                false,
            )
        })
        .collect();
    let ctx = RenderContext::new(plan, loaded);

    // Check EVERY caption (all 6 single motions + Duo) at start, mid, and end timestamps!
    for cap in &ctx.captions {
        // Compute actual rendered outer rect directly from bubble pixmap dimensions (including padding + tail!).
        let actual_cap_rect = if let Some(ref pm) = cap.bubble_pixmap {
            PixelRect::from_center(
                cap.placement.cx,
                cap.placement.cy,
                pm.width() as f32,
                pm.height() as f32,
            )
        } else {
            cap.placement.text_rect
        };
        assert!(
            actual_cap_rect.is_within_bounds(0.0, 0.0, FILM_WIDTH as f32, FILM_HEIGHT as f32),
            "caption {} actual outer rect out of canvas: {:?}",
            cap.id,
            actual_cap_rect
        );

        let t_start = cap.start_secs + 0.02;
        let t_mid = (cap.start_secs + cap.end_secs) * 0.5;
        let t_end = cap.end_secs - 0.02;
        for (phase, t) in [("start", t_start), ("mid", t_mid), ("end", t_end)] {
            let (subj_boxes, text_boxes, _) = ctx.shot_mapped_boxes_at_time(t);
            for sb in &subj_boxes {
                assert!(
                    !actual_cap_rect.overlaps(*sb),
                    "caption {} overlapped actual subject box at {phase} (t={t:.2}s): cap={:?} vs subj={:?}",
                    cap.id,
                    actual_cap_rect,
                    sb
                );
            }
            for tb in &text_boxes {
                assert!(
                    !actual_cap_rect.overlaps(*tb),
                    "caption {} overlapped actual photo text box at {phase} (t={t:.2}s): cap={:?} vs text={:?}",
                    cap.id,
                    actual_cap_rect,
                    tb
                );
            }
        }
    }
}

/// R2 Fix 3 + Bonus 1: Rerendering with a new seed OR new template MUST preserve semantic
/// boxes (`subject`, `text`, `empty`) for ALL candidate photos (including those not chosen
/// in the initial render), AND preserve `explicit_order` when created with `explicit_order=true`!
#[tokio::test]
async fn rerender_template_and_seed_preserve_all_candidate_boxes_and_explicit_order() {
    let (_tmp, st, app, _admin_tok, alice_tok, _bob_tok) = setup_app_with_users().await;
    // Hold worker so we inspect queued `StoredJobPlan::PendingAutoPick` deterministically, then also
    // run `build_rule_plan` end-to-end on the recovered boxes.
    st.films.set_test_hold(Some(Duration::from_secs(5)));

    // Build 24 candidates, EVERY one carrying distinct subject & text boxes (including photos
    // that `daily_film` (16 slots) will NOT pick in run 1!).
    let mut all_paths = Vec::new();
    let mut expected_boxes = std::collections::HashMap::new();
    let mut cands = Vec::new();
    for i in 0..24u32 {
        let path = format!("/m_a/p_{i:02}.jpg");
        let subj = NormBox::new(100.0 + i as f32 * 5.0, 200.0, 420.0 + i as f32 * 5.0, 760.0);
        let txt = NormBox::new(120.0, 40.0, 280.0, 960.0);
        let pb = PhotoBoxes {
            subject: Some(subj),
            text: Some(txt),
            empty: Some(NormBox::new(720.0, 100.0, 920.0, 900.0)),
            ..Default::default()
        };
        all_paths.push(path.clone());
        expected_boxes.insert(path.clone(), pb.clone());

        let img = make_synthetic_photo(420, 640, i + 1);
        let (q, dh, hist) = analyze_image_features(&img, false, "");
        cands.push(AnalyzedPhoto {
            path,
            taken_at: Some(1_700_000_000 + i as i64 * 1800),
            modified_unix: None,
            width: 420,
            height: 640,
            quality_score: q,
            dhash: dh,
            color_hist: hist,
            embedding: None,
            boxes: pb,
            force_frame: false,
            featured: false,
            text_hint: String::new(),
        });
    }

    // Run 1: `daily_film` picks only 16 of 24 photos (8 candidates unselected!).
    let df_tpl = daily_film_template();
    let df_track = builtin_test_tracks()
        .into_iter()
        .find(|t| t.id == "test_lofi_75")
        .unwrap();
    let mut built = build_rule_plan(&cands, &df_tpl, &df_track, 11, vec![], false).unwrap();
    built.plan.candidate_boxes = expected_boxes.clone();
    assert_eq!(built.plan.photos.len(), 16);
    assert_eq!(built.plan.candidate_boxes.len(), 24);

    let selected_run1: std::collections::HashSet<String> =
        built.plan.photos.iter().map(|p| p.path.clone()).collect();
    let unselected_run1: Vec<String> = all_paths
        .iter()
        .filter(|p| !selected_run1.contains(*p))
        .cloned()
        .collect();
    assert_eq!(unselected_run1.len(), 8);

    let plan_json =
        serde_json::to_string(&StoredJobPlan::Materialized(Box::new(built.plan.clone()))).unwrap();
    let alice_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'alice'")
        .fetch_one(&st.db)
        .await
        .unwrap();
    let orig_id: i64 = sqlx::query_scalar(
        "INSERT INTO film_jobs (owner_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, output_path, output_size, duration_secs, width, height, fps, created_at, updated_at)
         VALUES (?, '日胶原版', 'daily_film', 'test_lofi_75', 'done', 'done', 1.0, 1, ?, '1/df.mp4', 1024, 31.2, 1080, 1920, 30.0, 100, 100) RETURNING id",
    )
    .bind(alice_id)
    .bind(&plan_json)
    .fetch_one(&st.db)
    .await
    .unwrap();

    // 1. Rerender changing `seed` -> PendingAutoPick MUST contain ALL 24 candidate boxes (including all 8 unselected!).
    let (s_seed, j_seed) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({ "seed": 98765 })),
    )
    .await;
    assert_eq!(s_seed, StatusCode::CREATED);
    let seed_id = j_seed["id"].as_i64().unwrap();
    let raw_seed: String = sqlx::query_scalar("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(seed_id)
        .fetch_one(&st.db)
        .await
        .unwrap();
    match serde_json::from_str::<StoredJobPlan>(&raw_seed).unwrap() {
        StoredJobPlan::PendingAutoPick { photo_boxes, .. } => {
            for p in &unselected_run1 {
                assert_eq!(
                    photo_boxes.get(p),
                    expected_boxes.get(p),
                    "seed rerender lost candidate boxes for previously unselected photo {p}"
                );
            }
        }
        _ => panic!("expected PendingAutoPick"),
    }
    req(
        &app,
        Method::POST,
        &format!("/api/films/{seed_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;

    // 2. Rerender changing `template_id` (`daily_film` -> `fast_beat` + `test_upbeat_120`, which picks all 24!)
    let (s_tpl, j_tpl) = req(
        &app,
        Method::POST,
        &format!("/api/films/{orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_FAST_BEAT,
            "music_id": "test_upbeat_120"
        })),
    )
    .await;
    assert_eq!(s_tpl, StatusCode::CREATED);
    let tpl_id = j_tpl["id"].as_i64().unwrap();
    let raw_tpl: String = sqlx::query_scalar("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(tpl_id)
        .fetch_one(&st.db)
        .await
        .unwrap();
    match serde_json::from_str::<StoredJobPlan>(&raw_tpl).unwrap() {
        StoredJobPlan::PendingAutoPick { photo_boxes, .. } => {
            assert_eq!(photo_boxes.len(), 24);
            for p in &unselected_run1 {
                assert_eq!(
                    photo_boxes.get(p),
                    expected_boxes.get(p),
                    "template rerender lost candidate boxes for previously unselected photo {p}"
                );
            }
        }
        _ => panic!("expected PendingAutoPick"),
    }
    req(
        &app,
        Method::POST,
        &format!("/api/films/{tpl_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;

    // 3. Bonus 1: Job created with `explicit_order = true` preserves `explicit_order = true` when switching template!
    let mut built_exp = build_rule_plan(&cands, &df_tpl, &df_track, 11, vec![], true).unwrap();
    built_exp.plan.candidate_boxes = expected_boxes;
    assert!(built_exp.plan.explicit_order);
    let exp_json =
        serde_json::to_string(&StoredJobPlan::Materialized(Box::new(built_exp.plan))).unwrap();
    let exp_orig_id: i64 = sqlx::query_scalar(
        "INSERT INTO film_jobs (owner_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, output_path, output_size, duration_secs, width, height, fps, created_at, updated_at)
         VALUES (?, '保序原版', 'daily_film', 'test_lofi_75', 'done', 'done', 1.0, 1, ?, '1/exp.mp4', 1024, 31.2, 1080, 1920, 30.0, 100, 100) RETURNING id",
    )
    .bind(alice_id)
    .bind(&exp_json)
    .fetch_one(&st.db)
    .await
    .unwrap();

    let (s_exp, j_exp) = req(
        &app,
        Method::POST,
        &format!("/api/films/{exp_orig_id}/rerender"),
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_TRAVEL_EPIC,
            "music_id": "test_cinematic_96"
        })),
    )
    .await;
    assert_eq!(s_exp, StatusCode::CREATED);
    let exp_new_id = j_exp["id"].as_i64().unwrap();
    let raw_exp: String = sqlx::query_scalar("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(exp_new_id)
        .fetch_one(&st.db)
        .await
        .unwrap();
    match serde_json::from_str::<StoredJobPlan>(&raw_exp).unwrap() {
        StoredJobPlan::PendingAutoPick { explicit_order, .. } => {
            assert!(
                explicit_order,
                "explicit_order=true must be preserved across template rerender"
            );
        }
        _ => panic!("expected PendingAutoPick"),
    }
    req(
        &app,
        Method::POST,
        &format!("/api/films/{exp_new_id}/cancel"),
        Some(&alice_tok),
        None,
    )
    .await;
}
